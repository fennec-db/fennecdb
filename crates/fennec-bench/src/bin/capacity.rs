//! What a connection and an open tenant cost fennec-server -- its memory,
//! threads and descriptors, and a request's p99 beside them: `make
//! capacity-bench` (`ycsb/run-capacity.sh`, which says how to run it).
//!
//! Everything runs in Docker's VM: the server in a container of its own,
//! from the image the script's pre-flight built from this tree, its clients
//! in another, on a network of their own made for the run -- never this
//! machine's loopback, where many clients' ports ran out on 2026-10-25 and
//! cut every program here off the network. This binary runs on both sides:
//! on the host it starts the containers and reads the server (`connections`,
//! `tenants`, `seed`), and in the client containers it is the clients
//! (`agent ...`), a static Linux build in the run's tools volume
//! (`ycsb/linux-tools.sh`).
//!
//!   connections  fennec-server over a file of 1 000 rows, a fresh one a
//!                cell, `--idle-timeout 0`; N connections opened from the
//!                client container, each answered once -- the server has
//!                made its thread for it then -- and held idle, or each
//!                sending a `get` by id once a second, its time counted
//!                from when it was due (open loop: a stall counts every
//!                request it held back), over `--seconds` after `--warmup`,
//!                a thread a connection so that no request waits behind
//!                another's. The server read before the clients connected
//!                (`base_*`) and with them: idle, `--settle` seconds after
//!                the last answered; at a request a second, in the middle
//!                of the measured window. After the reading each connection
//!                the clients hold asks once more (`held`, `held_errors`):
//!                one the server dropped while it sat idle counts.
//!   tenants      a `--dir` node of N tenants, each a copy of one made with
//!                `--rows` rows under one index kind (`empty`: no
//!                collection), installed as a router installs a tenant's
//!                image; the node started again over them and read, then
//!                each tenant opened by a read through its index, and read
//!                again. Then started under `--max-memory` a tenth of what
//!                the open tenants held (`/_admin/stats`), every tenant
//!                opened again in turn: an open over the ceiling closes
//!                idle tenants first, and the reading after says what the
//!                ceiling holds the node to (`capped_*`). Then started
//!                under an `--idle-close` longer than its opens take: every
//!                tenant opened and the node read (`held_*`), every tenant
//!                closed by the idle sweep -- the same close as
//!                `--max-memory`'s (`Tenants::close`) -- and read again
//!                (`closed_*`): what the closes gave back is one process's
//!                fall (`given_back_kb`), never two processes' difference.
//!   seed         fennec-server over a file of `--rows` rows, started again
//!                over it and read; a replica's stream (`GET
//!                /items/changes`, as `fennec_abi::sync` asks it) read to
//!                the end of its seed, which comes in parts of a mebibyte
//!                (`sse::SEED_PART`), while a shell in the server's process
//!                namespace reads it ten times a second: the peak of each.
//!
//! A reading (`Look`) is a shell in the server's process namespace
//! (`--pid=container:`): from /proc/1/status the resident set (`VmRSS`)
//! and its anonymous pages (`RssAnon`: the heap and the threads' stacks)
//! and file pages (`RssFile`: the binary and the mapped database's pages
//! read, none of them heap), the high-water mark (`VmHWM`) and threads;
//! from /proc/1/smaps_rollup the anonymous pages that are 2 MiB huge pages
//! (`AnonHugePages`), with the kernel's transparent huge page mode: under
//! `always` a thread's 8 MiB stack can take one whole, and the anonymous
//! set moves by them from run to run; the descriptors in /proc/1/fd; and
//! what the kernel charges the container's cgroup, memory.current and
//! memory.stat's `anon` (`anon_thp` the huge pages of it), `file` (the page
//! cache charged here -- a page is charged to the cgroup that first read
//! or wrote it, so a tenant's file another container installed is mapped
//! here and charged there), `kernel` (kernel stacks, page tables, slab --
//! a socket's structures among them) and `sock` (its sockets' buffers).
//! `cg_held` is the charge less its page cache: the same whichever
//! container touched a file first, the column a page quotes. Never `docker
//! stats`, which rounds and mixes them. The container is started with no
//! health check, whose process would join the cgroup's charge every ten
//! seconds.
//!
//! What a page quotes is a slope: KB a connection is (the reading at the
//! larger size - the reading at the smaller) / the sizes' difference,
//! between two sizes a run measured next to each other, a cell each pair
//! (`<part>:<kind>:slope:<a>-<b>`), so that a kind the VM cannot hold at
//! the largest size still has the pair below it. The line's intercept is
//! its value at none, which is not the server's own memory: the charge is
//! not linear in connections, and between 1 000 and 10 000 the idle line's
//! comes out below zero (2026-12-05). One size divided would count the
//! server's own memory into every connection. The same for a tenant, by
//! index kind. The figure is the median of the runs' slopes.
//!
//! A cell the machine cannot hold is skipped and says why: at a request a
//! second a connection is a thread on each side, past the VM's
//! `threads-max`; a tenants cell whose estimate from the size before it
//! passes four fifths of the VM's memory. A cell short of its bar -- every
//! connection or tenant it asked for, no error (`judged`) -- is written
//! whole with `failed` 1, which no median takes, and counts in no slope.
//! Each cell's lines go to `FENNECBENCH_RECORD` as measured (`record.rs`),
//! family `capacity`, which the script appends to results/capacity.tsv
//! through tools/bench_record.py; `capacity report <file>` prints the
//! medians as site/build.py takes them, and each figure a page quotes
//! (`QUOTED`).

// No unsafe code but where a module or an item allows it, saying what for.
#![deny(unsafe_code)]

#[path = "../record.rs"]
mod record;

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

/// The results' family: results/capacity.tsv.
const FAMILY: &str = "capacity";

/// The image the readings and the clients run in, by its digest: the one
/// `ycsb/env-check.sh` names (`ENV_ALPINE`), which the pre-flight checks
/// is here, so nothing is pulled. A test holds the two to one digest.
const ALPINE: &str =
    "alpine@sha256:f59abe656b692d901e184be3445e084786602108599d2a51d229c0f5a48c71bf";

/// The rows of the collection a connection's requests read.
const KV_ROWS: u64 = 1_000;

/// The sizes a part measures unless told others: the script's defaults
/// too (`CONNS`, `TENANTS`), which a test holds to these. 5 000 tenants is
/// the size every kind fits in Docker Desktop's 4 GiB VM: 10 000 under
/// `@text` or `@hnsw` does not, and without the size below it neither
/// kind would have a slope at all.
const CONN_SIZES: &str = "100,1000,10000";
const TENANT_SIZES: &str = "1000,5000,10000";

/// The figures the pages are to quote, each the median of its runs
/// (docs/design/benchmarks.md#capacity, whose patterns name the same):
/// KB an idle connection and KB an open tenant by kind, of the cgroup's
/// charge less its page cache, between two sizes the default grid
/// measures for every kind on this machine.
const QUOTED: [(&str, &str); 6] = [
    ("connections:idle:slope:1000-10000", "kb_cg_held"),
    ("tenants:empty:slope:1000-5000", "kb_cg_held"),
    ("tenants:hash:slope:1000-5000", "kb_cg_held"),
    ("tenants:sorted:slope:1000-5000", "kb_cg_held"),
    ("tenants:text:slope:1000-5000", "kb_cg_held"),
    ("tenants:hnsw:slope:1000-5000", "kb_cg_held"),
];

/// The connections a tenants or seed agent opens at once.
const PARALLEL: usize = 16;

/// What a client thread's stack is: a connection's thread sleeps, writes a
/// request and reads its answer, and ten thousand of them sit beside the
/// server's ten thousand in one VM.
const CLIENT_STACK: usize = 64 << 10;

/// A reading of the server: its process's resident set in KB (all of it,
/// anonymous, the huge pages of that, file-backed, the high-water mark),
/// threads and descriptors from /proc, what its cgroup is charged, in KB,
/// and the kernel's transparent huge page mode (`thp`: 0 never or none, 1
/// madvise, 2 always).
#[derive(Clone, Copy, Default, Debug, PartialEq)]
struct Look {
    rss: u64,
    anon: u64,
    anon_huge: u64,
    file: u64,
    hwm: u64,
    threads: u64,
    fds: u64,
    cg: u64,
    cg_anon: u64,
    cg_anon_thp: u64,
    cg_file: u64,
    cg_kernel: u64,
    cg_sock: u64,
    thp: u64,
}

/// The shell a reading runs beside the server, `Look::parse`'s lines.
const LOOK: &str = "cat /proc/1/status && grep '^AnonHugePages:' /proc/1/smaps_rollup && \
    echo thp: $(cat /sys/kernel/mm/transparent_hugepage/enabled 2>/dev/null) && \
    echo fds: $(ls /proc/1/fd | wc -l) && \
    cd /proc/1/root/sys/fs/cgroup && echo cg_current $(cat memory.current) && \
    sed 's/^/cg_/' memory.stat";

/// The mode `/sys/kernel/mm/transparent_hugepage/enabled` brackets
/// (`always [madvise] never`): 2 always, 1 madvise, 0 never or a kernel
/// with none.
fn thp_mode(text: &str) -> u64 {
    let line = text
        .lines()
        .find_map(|l| l.strip_prefix("thp:"))
        .unwrap_or("");
    match line.split_whitespace().find(|w| w.starts_with('[')) {
        Some("[always]") => 2,
        Some("[madvise]") => 1,
        _ => 0,
    }
}

/// `<key>:<spaces><number>`, /proc/<pid>/status's shape.
fn status_field(text: &str, key: &str) -> Option<u64> {
    text.lines().find_map(|l| {
        l.strip_prefix(key)?
            .strip_prefix(':')?
            .split_whitespace()
            .next()?
            .parse()
            .ok()
    })
}

/// `<key> <number>`, memory.stat's shape: `cg_file` is not `cg_file_mapped`.
fn stat_field(text: &str, key: &str) -> Option<u64> {
    text.lines()
        .find_map(|l| l.strip_prefix(key)?.strip_prefix(' ')?.trim().parse().ok())
}

impl Look {
    fn parse(text: &str) -> Option<Look> {
        // memory.stat's `kernel` is every kernel byte the cgroup is charged;
        // a kernel before it has the parts alone.
        let kernel = stat_field(text, "cg_kernel").unwrap_or_else(|| {
            ["cg_kernel_stack", "cg_pagetables", "cg_slab", "cg_percpu"]
                .iter()
                .filter_map(|k| stat_field(text, k))
                .sum()
        });
        Some(Look {
            rss: status_field(text, "VmRSS")?,
            anon: status_field(text, "RssAnon")?,
            anon_huge: status_field(text, "AnonHugePages")?,
            file: status_field(text, "RssFile")?,
            hwm: status_field(text, "VmHWM")?,
            threads: status_field(text, "Threads")?,
            fds: status_field(text, "fds")?,
            cg: stat_field(text, "cg_current")? / 1024,
            cg_anon: stat_field(text, "cg_anon")? / 1024,
            cg_anon_thp: stat_field(text, "cg_anon_thp").unwrap_or(0) / 1024,
            cg_file: stat_field(text, "cg_file")? / 1024,
            cg_kernel: kernel / 1024,
            cg_sock: stat_field(text, "cg_sock").unwrap_or(0) / 1024,
            thp: thp_mode(text),
        })
    }

    /// The cgroup's charge less its page cache: what the cgroup holds
    /// that the kernel cannot drop, whoever first touched a file's pages.
    fn cg_held(&self) -> u64 {
        self.cg.saturating_sub(self.cg_file)
    }

    /// Its metrics, each name after `prefix`; the huge page mode, the
    /// kernel's and not the reading's, once, unprefixed.
    fn values(&self, prefix: &str) -> Vec<(String, f64)> {
        let mut v: Vec<(String, f64)> = [
            ("rss_kb", self.rss),
            ("anon_kb", self.anon),
            ("anon_huge_kb", self.anon_huge),
            ("file_kb", self.file),
            ("hwm_kb", self.hwm),
            ("threads", self.threads),
            ("fds", self.fds),
            ("cg_kb", self.cg),
            ("cg_held_kb", self.cg_held()),
            ("cg_anon_kb", self.cg_anon),
            ("cg_anon_thp_kb", self.cg_anon_thp),
            ("cg_file_kb", self.cg_file),
            ("cg_kernel_kb", self.cg_kernel),
            ("cg_sock_kb", self.cg_sock),
        ]
        .iter()
        .map(|(k, v)| (format!("{prefix}{k}"), *v as f64))
        .collect();
        if prefix.is_empty() {
            v.push(("thp_mode".into(), self.thp as f64));
        }
        v
    }
}

/// The line through the readings at the two largest sizes: what one more
/// costs, `(y_b - y_a) / (b - a)`, and the line's value at none.
fn slope(points: &[(u64, f64)]) -> Option<(f64, f64)> {
    let mut p = points.to_vec();
    p.sort_by_key(|x| x.0);
    let [.., (a, ya), (b, yb)] = p[..] else {
        return None;
    };
    if a == b {
        return None;
    }
    let s = (yb - ya) / (b - a) as f64;
    Some((s, ya - s * a as f64))
}

/// A reading's column by its name in a slope's metric.
type Column = (&'static str, fn(&Look) -> u64);

/// Each two sizes measured next to each other, ascending.
fn pairs(points: &[(u64, Look)]) -> Vec<(u64, u64)> {
    let mut sizes: Vec<u64> = points.iter().map(|p| p.0).collect();
    sizes.sort_unstable();
    sizes.dedup();
    sizes.windows(2).map(|w| (w[0], w[1])).collect()
}

/// A run's slopes of a kind, a cell `<prefix>:<a>-<b>` for each two sizes
/// measured next to each other (`pairs`): KB one more holds by each
/// reading, and each line's intercept; threads and descriptors one more
/// takes. `engine` is the engine's own count where there is one
/// (`/_admin/stats`' memory, KB). What `slopes` writes.
fn slope_cells(
    prefix: &str,
    points: &[(u64, Look)],
    engine: &[(u64, f64)],
) -> Vec<(String, Vec<(String, f64)>)> {
    let by: [Column; 11] = [
        ("rss", |l| l.rss),
        ("anon", |l| l.anon),
        ("anon_huge", |l| l.anon_huge),
        ("file", |l| l.file),
        ("cg", |l| l.cg),
        ("cg_held", Look::cg_held),
        ("cg_anon", |l| l.cg_anon),
        ("cg_anon_thp", |l| l.cg_anon_thp),
        ("cg_file", |l| l.cg_file),
        ("cg_kernel", |l| l.cg_kernel),
        ("cg_sock", |l| l.cg_sock),
    ];
    let each: [Column; 2] = [("threads_each", |l| l.threads), ("fds_each", |l| l.fds)];
    let mut out = Vec::new();
    for (a, b) in pairs(points) {
        let two: Vec<&(u64, Look)> = points.iter().filter(|p| p.0 == a || p.0 == b).collect();
        let line = |f: fn(&Look) -> u64| -> Vec<(u64, f64)> {
            two.iter().map(|(n, l)| (*n, f(l) as f64)).collect()
        };
        let mut v = Vec::new();
        for (name, f) in by {
            if let Some((s, i)) = slope(&line(f)) {
                v.push((format!("kb_{name}"), s));
                v.push((format!("intercept_{name}_kb"), i));
            }
        }
        for (name, f) in each {
            if let Some((s, _)) = slope(&line(f)) {
                v.push((name.to_string(), s));
            }
        }
        let engine: Vec<(u64, f64)> = engine
            .iter()
            .copied()
            .filter(|p| p.0 == a || p.0 == b)
            .collect();
        if let Some((s, i)) = slope(&engine) {
            v.push(("kb_engine".into(), s));
            v.push(("intercept_engine_kb".into(), i));
        }
        out.push((format!("{prefix}:{a}-{b}"), v));
    }
    out
}

/// A run's slopes of a kind, written; a kind left with one size or none
/// said so, as no figure of it will be.
fn slopes(prefix: &str, points: &[(u64, Look)], engine: &[(u64, f64)]) {
    let cells = slope_cells(prefix, points, engine);
    if cells.is_empty() {
        eprintln!(
            "{prefix}: no slope: {} size(s) measured, a slope takes two",
            points.len()
        );
    }
    for (cell, v) in cells {
        put(&cell, &v);
    }
}

/// A cell's lines as measured, and whether it counts in a slope: each of
/// `want` (a metric and the value it must have) as it says. One short of
/// it is written whole with `failed` 1 -- which no median takes, the
/// report's or site/build.py's -- and counts in no slope.
fn judged(
    cell: &str,
    mut v: Vec<(String, f64)>,
    want: &[(&str, f64)],
) -> (Vec<(String, f64)>, bool) {
    let short = want.iter().find_map(
        |&(k, w)| match v.iter().find(|(m, _)| m == k).map(|p| p.1) {
            Some(got) if got == w => None,
            Some(got) => Some(format!("{k} {got}, not {w}")),
            None => Some(format!("no {k}")),
        },
    );
    match short {
        None => (v, true),
        Some(why) => {
            eprintln!("{cell}: failed: short of its bar: {why}");
            v.push(("failed".into(), 1.0));
            (v, false)
        }
    }
}

/// What `n` would hold, in KB of the cgroup's charge, from the largest
/// size read before it: its reading, and each one more at what each held
/// there over the reading before any -- an upper bound, since the server's
/// own memory is counted in each.
fn estimate(points: &[(u64, Look, Look)], n: u64) -> Option<u64> {
    let (m, look, base) = points.iter().max_by_key(|p| p.0)?;
    if *m == 0 {
        return None;
    }
    let each = look.cg.saturating_sub(base.cg) as f64 / *m as f64;
    Some(base.cg + (each * n as f64) as u64)
}

/// Whether an estimate of `kb` is past what a cell may take of a VM of
/// `vm` KB: four fifths of it, the rest the kernel's, the clients' and
/// the readings'.
fn too_big(kb: u64, vm: u64) -> bool {
    vm > 0 && kb > vm / 5 * 4
}

/// The cell's lines, as measured, and the same on stdout for the log.
fn put(cell: &str, values: &[(String, f64)]) {
    for (k, v) in values {
        println!("  {cell}\t{k}\t{v}");
    }
    let pairs: Vec<(&str, f64)> = values.iter().map(|(k, v)| (k.as_str(), *v)).collect();
    record::record(FAMILY, cell, &pairs);
}

fn failed(cell: &str, why: &str) {
    eprintln!("{cell}: failed: {why}");
    put(cell, &[("failed".into(), 1.0)]);
}

fn skipped(cell: &str, why: &str, values: &[(String, f64)]) {
    eprintln!("{cell}: skipped: {why}");
    let mut v = vec![("skipped".to_string(), 1.0)];
    v.extend_from_slice(values);
    put(cell, &v);
}

fn die(msg: &str) -> ! {
    eprintln!("capacity: {msg}");
    std::process::exit(2)
}

fn now() -> String {
    let s = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    format!("{:02}:{:02}:{:02}", s / 3600 % 24, s / 60 % 60, s % 60)
}

fn sleep(secs: u64) {
    std::thread::sleep(Duration::from_secs(secs));
}

// ------------------------------------------------------------ arguments

struct Args(BTreeMap<String, String>);

impl Args {
    fn parse(args: &[String]) -> Args {
        let mut m = BTreeMap::new();
        let mut it = args.iter();
        while let Some(a) = it.next() {
            let Some(k) = a.strip_prefix("--") else {
                die(&format!("unexpected `{a}`"))
            };
            let Some(v) = it.next() else {
                die(&format!("--{k} needs a value"))
            };
            m.insert(k.to_string(), v.clone());
        }
        Args(m)
    }

    fn text(&self, k: &str, default: &str) -> String {
        self.0
            .get(k)
            .cloned()
            .unwrap_or_else(|| default.to_string())
    }

    fn need(&self, k: &str) -> String {
        self.0
            .get(k)
            .cloned()
            .unwrap_or_else(|| die(&format!("--{k} is needed")))
    }

    fn num(&self, k: &str, default: u64) -> u64 {
        match self.0.get(k) {
            Some(v) => v
                .parse()
                .unwrap_or_else(|_| die(&format!("--{k} takes a number, not `{v}`"))),
            None => default,
        }
    }

    fn list(&self, k: &str, default: &str) -> Vec<String> {
        self.text(k, default)
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect()
    }

    /// Sizes, ascending, each once.
    fn sizes(&self, k: &str, default: &str) -> Vec<u64> {
        let mut v: Vec<u64> = self
            .list(k, default)
            .iter()
            .map(|s| {
                s.parse()
                    .unwrap_or_else(|_| die(&format!("--{k}: `{s}` is no size")))
            })
            .collect();
        v.sort_unstable();
        v.dedup();
        v
    }
}

// ------------------------------------------------------------ docker

fn drain<R: Read + Send + 'static>(r: Option<R>) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut v = Vec::new();
        if let Some(mut r) = r {
            let _ = r.read_to_end(&mut v);
        }
        v
    })
}

/// `docker <args>`, `env` in its environment (each passed by name, `-e
/// NAME`, never a value in an argument), stopped after `within`: whether
/// it exited 0, and what it printed. A container it named is removed when
/// it was stopped.
fn docker(within: Duration, env: &[(&str, &str)], args: &[&str]) -> (bool, String) {
    let spawned = Command::new("docker")
        .args(args)
        .envs(env.iter().copied())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut child = match spawned {
        Ok(c) => c,
        Err(e) => return (false, format!("docker: {e}")),
    };
    let out = drain(child.stdout.take());
    let err = drain(child.stderr.take());
    let until = Instant::now() + within;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) if Instant::now() < until => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let mut text = String::from_utf8_lossy(&out.join().unwrap_or_default()).into_owned();
    let err = String::from_utf8_lossy(&err.join().unwrap_or_default()).into_owned();
    match status {
        Some(s) => {
            if !s.success() {
                text.push_str(&err);
            }
            (s.success(), text)
        }
        None => {
            if let Some(i) = args.iter().position(|a| *a == "--name") {
                if let Some(&name) = args.get(i + 1) {
                    remove(&[name]);
                }
            }
            let what = args.first().unwrap_or(&"");
            (
                false,
                format!("docker {what}: no end within {} s", within.as_secs()),
            )
        }
    }
}

fn remove(names: &[&str]) {
    let mut a = vec!["rm", "-f"];
    a.extend_from_slice(names);
    let _ = docker(Duration::from_secs(60), &[], &a);
}

/// The numbers on the line of `out` that starts with `word`.
fn said(out: &str, word: &str) -> Result<Vec<u64>, String> {
    out.lines()
        .find_map(|l| {
            let mut w = l.split_whitespace();
            (w.next() == Some(word)).then(|| w.filter_map(|v| v.parse().ok()).collect())
        })
        .ok_or_else(|| format!("no `{word}` line in: {}", out.trim()))
}

/// A run's containers, volumes and network, each named after `--name` (the
/// script's `p7-<pid>`), and the tokens its server asks.
struct Kit {
    name: String,
    image: String,
    http: String,
    admin: String,
    nofile: u64,
}

/// 32 bytes of the system's randomness, as hex: a token a server reached
/// past loopback takes.
fn token() -> String {
    let mut b = [0u8; 32];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut b))
        .unwrap_or_else(|e| die(&format!("/dev/urandom: {e}")));
    b.iter().map(|x| format!("{x:02x}")).collect()
}

impl Kit {
    fn new(a: &Args, most: u64) -> Kit {
        Kit {
            name: a.need("name"),
            image: a.need("image"),
            http: token(),
            admin: token(),
            // A descriptor a connection on each side, and room for the rest.
            nofile: (most * 2 + 4096).max(65_536),
        }
    }

    fn of(&self, what: &str) -> String {
        format!("{}-{what}", self.name)
    }

    fn addr(&self) -> String {
        format!("{}:8080", self.of("server"))
    }

    fn env(&self) -> [(&str, &str); 2] {
        [
            ("FENNEC_HTTP_TOKEN", &self.http),
            ("FENNEC_ADMIN_TOKEN", &self.admin),
        ]
    }

    /// fennec-server in its container on the run's network, over the run's
    /// data volume, `args` after `--http`; once it answers `/_health`. The
    /// admin token only for a node: a file's server takes none.
    fn start(&self, args: &[&str], node: bool) -> Result<(), String> {
        let (server, net) = (self.of("server"), self.of("net"));
        let ulimit = format!("nofile={0}:{0}", self.nofile);
        let data = format!("{}:/data", self.of("data"));
        let mut a = vec![
            "run",
            "-d",
            "--pull",
            "never",
            "--no-healthcheck",
            "--name",
            &server,
            "--network",
            &net,
            "--ulimit",
            &ulimit,
            "-v",
            &data,
            "-e",
            "FENNEC_HTTP_TOKEN",
        ];
        if node {
            a.extend(["-e", "FENNEC_ADMIN_TOKEN"]);
        }
        a.extend([self.image.as_str(), "--http", "0.0.0.0:8080"]);
        a.extend_from_slice(args);
        let (ok, out) = docker(Duration::from_secs(120), &self.env(), &a);
        if !ok {
            return Err(format!("docker run {server}: {}", out.trim()));
        }
        let addr = self.addr();
        self.agent(&["wait", "--addr", &addr], Duration::from_secs(240))
            .map(|_| ())
    }

    /// The server stopped as a deploy stops it, its one shutdown -- a node
    /// syncs its tenants and checkpoints their graphs -- and removed.
    fn stop(&self) {
        let server = self.of("server");
        let _ = docker(
            Duration::from_secs(660),
            &[],
            &["stop", "-t", "600", &server],
        );
        remove(&[server.as_str()]);
    }

    /// Every container of a cell's and its data volume gone.
    fn wipe(&self) {
        let names = ["server", "client", "agent", "look", "watch"].map(|w| self.of(w));
        remove(&names.iter().map(String::as_str).collect::<Vec<_>>());
        let _ = docker(
            Duration::from_secs(120),
            &[],
            &["volume", "rm", "-f", &self.of("data")],
        );
    }

    /// `capacity agent <args>` in a container on the run's network: what it
    /// printed, or why it failed.
    fn agent(&self, args: &[&str], within: Duration) -> Result<String, String> {
        let (name, net) = (self.of("agent"), self.of("net"));
        let ulimit = format!("nofile={0}:{0}", self.nofile);
        let tools = format!("{}:/tools:ro", self.of("tools"));
        let mut a = vec![
            "run",
            "--rm",
            "--pull",
            "never",
            "--name",
            &name,
            "--network",
            &net,
            "--ulimit",
            &ulimit,
            "-v",
            &tools,
            "-e",
            "FENNEC_HTTP_TOKEN",
            "-e",
            "FENNEC_ADMIN_TOKEN",
            ALPINE,
            "/tools/capacity",
            "agent",
        ];
        a.extend_from_slice(args);
        let (ok, out) = docker(within, &self.env(), &a);
        if ok {
            Ok(out)
        } else {
            Err(format!("agent {}: {}", args[0], out.trim()))
        }
    }

    /// A shell in the server's process namespace, on no network.
    fn beside(&self, what: &str) -> Vec<String> {
        [
            "run",
            "--rm",
            "--pull",
            "never",
            "--network",
            "none",
            &format!("--pid=container:{}", self.of("server")),
            // Reading another user's /proc/<pid>/root and fd is a ptrace's right.
            "--cap-add",
            "SYS_PTRACE",
            "--name",
            &self.of(what),
            ALPINE,
            "sh",
            "-c",
        ]
        .map(String::from)
        .to_vec()
    }

    fn look(&self) -> Result<Look, String> {
        let mut a = self.beside("look");
        a.push(LOOK.into());
        let a: Vec<&str> = a.iter().map(String::as_str).collect();
        let (ok, out) = docker(Duration::from_secs(60), &[], &a);
        if !ok {
            return Err(format!("a reading of the server: {}", out.trim()));
        }
        Look::parse(&out).ok_or_else(|| format!("a reading that read nothing: {}", out.trim()))
    }

    /// The VM's memory, bytes, as Docker says it.
    fn vm_memory(&self) -> u64 {
        let (_, out) = docker(
            Duration::from_secs(60),
            &[],
            &["info", "--format", "{{.MemTotal}}"],
        );
        out.trim().parse().unwrap_or(0)
    }

    /// The VM's kernel's ceiling on threads, every container's together.
    fn threads_max(&self) -> u64 {
        let name = self.of("look");
        let (_, out) = docker(
            Duration::from_secs(60),
            &[],
            &[
                "run",
                "--rm",
                "--pull",
                "never",
                "--network",
                "none",
                "--name",
                &name,
                ALPINE,
                "cat",
                "/proc/sys/kernel/threads-max",
            ],
        );
        out.trim().parse().unwrap_or(0)
    }
}

/// The clients' container, its stdout read a line at a time: it says
/// `ready`, then `latency`, and ends its connections once its stdin ends.
struct Clients {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: mpsc::Receiver<String>,
    name: String,
}

impl Clients {
    fn start(kit: &Kit, args: &[&str]) -> Result<Clients, String> {
        let (name, net) = (kit.of("client"), kit.of("net"));
        let ulimit = format!("nofile={0}:{0}", kit.nofile);
        let tools = format!("{}:/tools:ro", kit.of("tools"));
        let mut child = Command::new("docker")
            .args(["run", "-i", "--rm", "--pull", "never", "--name", &name])
            .args(["--network", &net, "--ulimit", &ulimit, "-v", &tools])
            .args([
                "-e",
                "FENNEC_HTTP_TOKEN",
                ALPINE,
                "/tools/capacity",
                "agent",
            ])
            .args(args)
            .envs(kit.env())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| format!("docker run {name}: {e}"))?;
        let out = child.stdout.take().unwrap();
        let (tx, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for l in BufReader::new(out).lines().map_while(Result::ok) {
                if tx.send(l).is_err() {
                    break;
                }
            }
        });
        Ok(Clients {
            stdin: child.stdin.take(),
            child,
            lines,
            name,
        })
    }

    /// The numbers of the next line starting with `word`, `within` at most.
    fn expect(&mut self, word: &str, within: Duration) -> Result<Vec<u64>, String> {
        let until = Instant::now() + within;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            match self.lines.recv_timeout(left) {
                Ok(l) => match said(&l, word) {
                    Ok(v) => return Ok(v),
                    Err(_) if l.starts_with("error") => return Err(l),
                    Err(_) => println!("  clients: {l}"),
                },
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    return Err(format!(
                        "no `{word}` from the clients within {} s",
                        within.as_secs()
                    ))
                }
                Err(_) => return Err(format!("the clients ended before `{word}`")),
            }
        }
    }

    /// Their stdin ended: each connection they hold asks once more, and
    /// they close every one and say `done <held> <failed>`.
    fn finish(mut self) -> Result<Vec<u64>, String> {
        self.stdin.take();
        self.expect("done", Duration::from_secs(300))
    }
}

impl Drop for Clients {
    fn drop(&mut self) {
        self.stdin.take();
        let _ = self.child.kill();
        let _ = self.child.wait();
        remove(&[self.name.as_str()]);
    }
}

/// The server read ten times a second by a shell beside it (`WATCH`), the
/// most of each kept: one process for the whole seed, where a `docker run`
/// a reading takes half a second.
struct Watch {
    child: Child,
    name: String,
    peak: Arc<Mutex<Peak>>,
}

const WATCH: &str = "cd /proc/1/root/sys/fs/cgroup && while :; do \
    grep -E '^(VmRSS|RssAnon|RssFile):' /proc/1/status; \
    echo cg_current $(cat memory.current); echo; sleep 0.1; done";

/// The most each of a watch's readings came to, KB, and how many it took.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
struct Peak {
    rss: u64,
    anon: u64,
    file: u64,
    cg: u64,
    samples: u64,
}

impl Peak {
    fn take(&mut self, block: &str) {
        let (Some(rss), Some(anon), Some(file), Some(cg)) = (
            status_field(block, "VmRSS"),
            status_field(block, "RssAnon"),
            status_field(block, "RssFile"),
            stat_field(block, "cg_current"),
        ) else {
            return;
        };
        self.rss = self.rss.max(rss);
        self.anon = self.anon.max(anon);
        self.file = self.file.max(file);
        self.cg = self.cg.max(cg / 1024);
        self.samples += 1;
    }
}

impl Watch {
    fn start(kit: &Kit) -> Result<Watch, String> {
        let mut a = kit.beside("watch");
        a.push(WATCH.into());
        let mut child = Command::new("docker")
            .args(&a)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("the watch: {e}"))?;
        let out = child.stdout.take().unwrap();
        let peak = Arc::new(Mutex::new(Peak::default()));
        let keep = Arc::clone(&peak);
        std::thread::spawn(move || {
            let mut block = String::new();
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                if !line.is_empty() {
                    block.push_str(&line);
                    block.push('\n');
                    continue;
                }
                keep.lock().unwrap().take(&block);
                block.clear();
            }
        });
        let w = Watch {
            child,
            name: kit.of("watch"),
            peak,
        };
        // Its first reading before the seed begins.
        let until = Instant::now() + Duration::from_secs(60);
        while w.peak().samples == 0 {
            if Instant::now() > until {
                return Err("the watch read nothing in 60 s".into());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(w)
    }

    fn peak(&self) -> Peak {
        *self.peak.lock().unwrap()
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        remove(&[self.name.as_str()]);
    }
}

// ------------------------------------------------------------ the parts

fn connections(a: &Args) -> bool {
    let sizes = a.sizes("sizes", CONN_SIZES);
    let modes = a.list("modes", "idle,rate");
    let (warmup, seconds, settle) = (a.num("warmup", 5), a.num("seconds", 30), a.num("settle", 3));
    let most = sizes.last().copied().unwrap_or(0);
    let kit = Kit::new(a, most);
    let threads_max = kit.threads_max();
    let mut all = true;
    for mode in &modes {
        if mode != "idle" && mode != "rate" {
            die(&format!("--modes: `{mode}` is neither idle nor rate"));
        }
        let mut points = Vec::new();
        for &n in &sizes {
            let cell = format!("connections:{mode}:{n}");
            println!("{} {cell}", now());
            // A thread a connection on each side, the clients' and the
            // server's, beside every other container's.
            let threads = 2 * n + 2_000;
            if mode == "rate" && threads > threads_max {
                skipped(
                    &cell,
                    &format!("{threads} threads, past the VM's threads-max {threads_max}"),
                    &[("threads_max".into(), threads_max as f64)],
                );
                continue;
            }
            match connection_cell(&kit, mode, n, most, warmup, seconds, settle) {
                Ok((values, look)) => {
                    // Every connection asked for, open and still answered
                    // after the reading, and no error: the bar at 10 000.
                    let all_n = n as f64;
                    let want = [("connected", all_n), ("held", all_n), ("errors", 0.0)];
                    let (values, counts) = judged(&cell, values, &want);
                    put(&cell, &values);
                    if counts {
                        points.push((n, look));
                    } else {
                        all = false;
                    }
                }
                Err(e) => {
                    failed(&cell, &e);
                    all = false;
                }
            }
            kit.wipe();
        }
        slopes(&format!("connections:{mode}:slope"), &points, &[]);
    }
    all
}

fn connection_cell(
    kit: &Kit,
    mode: &str,
    n: u64,
    most: u64,
    warmup: u64,
    seconds: u64,
    settle: u64,
) -> Result<(Vec<(String, f64)>, Look), String> {
    kit.wipe();
    // Every cell under the same ceiling, the largest size's and spare.
    let ceiling = (most + 64).to_string();
    kit.start(
        &[
            "--file",
            "/data/kv.fennec",
            "--sync",
            "250",
            "--max-connections",
            &ceiling,
            "--idle-timeout",
            "0",
        ],
        false,
    )?;
    let addr = kit.addr();
    kit.agent(
        &["setup-kv", "--addr", &addr, "--rows", &KV_ROWS.to_string()],
        Duration::from_secs(120),
    )?;
    sleep(settle);
    let base = kit.look()?;
    let rate = if mode == "rate" { "1" } else { "0" };
    let (n_s, w_s, s_s) = (n.to_string(), warmup.to_string(), seconds.to_string());
    let mut c = Clients::start(
        kit,
        &[
            "clients",
            "--addr",
            &addr,
            "--conns",
            &n_s,
            "--rate",
            rate,
            "--warmup",
            &w_s,
            "--seconds",
            &s_s,
        ],
    )?;
    let ready = c.expect("ready", Duration::from_secs(900))?;
    let [ok, errors, open_ms] = ready[..] else {
        return Err(format!("`ready` said {ready:?}"));
    };
    let mut v: Vec<(String, f64)> = vec![
        ("connected".into(), ok as f64),
        ("connect_errors".into(), errors as f64),
        ("connect_ms".into(), open_ms as f64),
    ];
    let look;
    let mut req_errors = 0;
    if rate == "0" {
        sleep(settle);
        look = kit.look()?;
    } else {
        // In the middle of the measured window.
        sleep(warmup + seconds / 2);
        look = kit.look()?;
        let l = c.expect("latency", Duration::from_secs(warmup + seconds + 600))?;
        let [count, e, p50, p99, p999, max] = l[..] else {
            return Err(format!("`latency` said {l:?}"));
        };
        req_errors = e;
        v.extend(
            [
                ("requests", count),
                ("request_errors", e),
                ("p50_us", p50),
                ("p99_us", p99),
                ("p999_us", p999),
                ("max_us", max),
            ]
            .map(|(k, x)| (k.to_string(), x as f64)),
        );
    }
    // Each connection the clients still hold asks once more: an idle one
    // the server dropped is an error too, which its first answer hid.
    let done = c.finish()?;
    let [held, held_errors] = done[..] else {
        return Err(format!("`done` said {done:?}"));
    };
    v.extend(
        [
            ("held", held),
            ("held_errors", held_errors),
            ("errors", errors + req_errors + held_errors),
        ]
        .map(|(k, x)| (k.to_string(), x as f64)),
    );
    v.extend(look.values(""));
    v.extend(base.values("base_"));
    Ok((v, look))
}

fn tenants(a: &Args) -> bool {
    let sizes = a.sizes("sizes", TENANT_SIZES);
    let kinds = a.list("kinds", "empty,hash,sorted,text,hnsw");
    let (rows, dim, settle) = (a.num("rows", 1000), a.num("dim", 32), a.num("settle", 3));
    for k in &kinds {
        kind_schema(k, dim);
    }
    let kit = Kit::new(a, 512);
    let vm = kit.vm_memory() / 1024;
    let mut all = true;
    for kind in &kinds {
        let mut points: Vec<(u64, Look, Look)> = Vec::new();
        let mut engine = Vec::new();
        for &n in &sizes {
            let cell = format!("tenants:{kind}:{n}");
            println!("{} {cell}", now());
            if let Some(kb) = estimate(&points, n) {
                if too_big(kb, vm) {
                    skipped(
                        &cell,
                        &format!(
                            "an estimated {} MB, past four fifths of the VM's {} MB",
                            kb >> 10,
                            vm >> 10
                        ),
                        &[
                            ("estimate_mb".into(), (kb >> 10) as f64),
                            ("vm_mb".into(), (vm >> 10) as f64),
                        ],
                    );
                    continue;
                }
            }
            match tenant_cell(&kit, kind, n, rows, dim, settle) {
                Ok((values, look, base, mem)) => {
                    // Every tenant opened and open at once, every one
                    // closed by the idle sweep, and no error.
                    let all_n = n as f64;
                    let want = [
                        ("opened", all_n),
                        ("open", all_n),
                        ("held_open", all_n),
                        ("closed_open", 0.0),
                        ("errors", 0.0),
                    ];
                    let (values, counts) = judged(&cell, values, &want);
                    put(&cell, &values);
                    if counts {
                        points.push((n, look, base));
                        engine.push((n, mem));
                    } else {
                        all = false;
                    }
                }
                Err(e) => {
                    failed(&cell, &e);
                    all = false;
                }
            }
            kit.wipe();
        }
        let looks: Vec<(u64, Look)> = points.iter().map(|p| (p.0, p.1)).collect();
        slopes(&format!("tenants:{kind}:slope"), &looks, &engine);
    }
    all
}

#[allow(clippy::type_complexity)]
fn tenant_cell(
    kit: &Kit,
    kind: &str,
    n: u64,
    rows: u64,
    dim: u64,
    settle: u64,
) -> Result<(Vec<(String, f64)>, Look, Look, f64), String> {
    kit.wipe();
    let node = [
        "--dir",
        "/data/node",
        "--sync",
        "250",
        "--max-connections",
        "512",
    ];
    // No tenant closed for its idleness but in the pass that measures it.
    let open_node = [&node[..], &["--idle-close", "0"]].concat();
    let addr = kit.addr();
    let (n_s, rows_s, dim_s) = (n.to_string(), rows.to_string(), dim.to_string());
    let long = Duration::from_secs(3600);
    kit.start(&open_node, true)?;
    let t = Instant::now();
    kit.agent(
        &[
            "tenant-template",
            "--addr",
            &addr,
            "--kind",
            kind,
            "--rows",
            &rows_s,
            "--dim",
            &dim_s,
        ],
        long,
    )?;
    // Its shutdown checkpoints the graph into the file the copies are of.
    kit.stop();
    kit.start(&open_node, true)?;
    let made = kit.agent(&["tenant-copies", "--addr", &addr, "--count", &n_s], long)?;
    let file_bytes = said(&made, "copied")?.get(1).copied().unwrap_or(0);
    let setup_s = t.elapsed().as_secs();
    kit.stop();
    kit.start(&open_node, true)?;
    sleep(settle);
    let base = kit.look()?;
    let open_args = [
        "tenant-open",
        "--addr",
        &addr,
        "--count",
        &n_s,
        "--kind",
        kind,
        "--dim",
        &dim_s,
    ];
    let opened = kit.agent(&open_args, long)?;
    let o = said(&opened, "opened")?;
    let s = said(&opened, "stats")?;
    let (&[ok, errors, open_ms], &[_, disk, memory, open, _]) = (&o[..], &s[..]) else {
        return Err(format!("`opened` said {o:?}, `stats` {s:?}"));
    };
    sleep(settle);
    let look = kit.look()?;
    kit.stop();
    // Again under a ceiling of a tenth of what they held: each open over it
    // closes idle tenants, least recently used first. One open at a time:
    // opened sixteen at once, ten tenants' opens each found the others
    // holding nothing yet -- an index is built by the read after the open
    // -- or in flight, and none was closed (2026-12-05).
    let ceiling = ((memory / 10) >> 20).max(1);
    let c_s = ceiling.to_string();
    let capped_node = [&open_node[..], &["--max-memory", c_s.as_str()]].concat();
    kit.start(&capped_node, true)?;
    let mut in_turn = open_args.to_vec();
    in_turn.extend(["--parallel", "1"]);
    let again = kit.agent(&in_turn, long)?;
    let o2 = said(&again, "opened")?;
    let s2 = said(&again, "stats")?;
    let (&[_, errors2, _], &[_, _, memory2, open2, _]) = (&o2[..], &s2[..]) else {
        return Err(format!("`opened` said {o2:?}, `stats` {s2:?}"));
    };
    sleep(settle);
    let capped = kit.look()?;
    kit.stop();
    // What closing gives back, in one process: a node every tenant opens
    // in, read with all of them open, then read again once the idle sweep
    // closed every one -- the close `--max-memory`'s ceiling makes too
    // (`Tenants::close`). The capped node above never held them all, so
    // its set beside the first node's says what the ceiling saves, not
    // what a close gives back. The idleness outlasts the opens twice and
    // the reading after them, which the node's stats confirm: every tenant
    // still open after the reading (`held_open`).
    let idle = 2 * open_ms.div_ceil(1000) + settle + 15;
    let idle_s = idle.to_string();
    let closing_node = [&node[..], &["--idle-close", idle_s.as_str()]].concat();
    kit.start(&closing_node, true)?;
    sleep(settle);
    let before = kit.look()?;
    let opened3 = kit.agent(&open_args, long)?;
    let o3 = said(&opened3, "opened")?;
    let [_, errors3, _] = o3[..] else {
        return Err(format!("`opened` said {o3:?}"));
    };
    sleep(settle);
    let held = kit.look()?;
    let stats = |extra: &[&str], within: u64| -> Result<Vec<u64>, String> {
        let mut a = vec!["tenant-stats", "--addr", addr.as_str()];
        a.extend_from_slice(extra);
        let out = kit.agent(&a, Duration::from_secs(within + 120))?;
        said(&out, "stats")
    };
    let s3 = stats(&[], 0)?;
    let within = (idle + 120).to_string();
    let s4 = stats(&["--open", "0", "--within", &within], idle + 120)?;
    let (&[_, _, _, held_open, _], &[_, _, _, closed_open, close_ms]) = (&s3[..], &s4[..]) else {
        return Err(format!("`stats` said {s3:?}, then {s4:?}"));
    };
    sleep(settle);
    let closed = kit.look()?;
    kit.stop();
    let mut v: Vec<(String, f64)> = [
        ("opened", ok),
        ("open", open),
        ("errors", errors + errors2 + errors3),
        ("open_ms", open_ms),
        ("setup_s", setup_s),
        ("file_bytes", file_bytes),
        ("disk_bytes", disk),
        ("engine_kb", memory >> 10),
        ("max_memory_mib", ceiling),
        ("capped_open", open2),
        ("capped_engine_kb", memory2 >> 10),
        ("idle_close_s", idle),
        ("held_open", held_open),
        ("closed_open", closed_open),
        ("close_ms", close_ms),
    ]
    .map(|(k, x)| (k.to_string(), x as f64))
    .to_vec();
    // The fall, one process's: its set and its anonymous pages with every
    // tenant open less the same once every one closed; and what it would
    // be if every byte a tenant held went back to the system with it.
    let fall = |f: fn(&Look) -> u64, from: &Look, to: &Look| f(from) as f64 - f(to) as f64;
    v.extend([
        ("given_back_kb".to_string(), fall(|l| l.rss, &held, &closed)),
        (
            "given_back_anon_kb".to_string(),
            fall(|l| l.anon, &held, &closed),
        ),
        (
            "given_back_cg_held_kb".to_string(),
            fall(Look::cg_held, &held, &closed),
        ),
        ("would_give_kb".to_string(), fall(|l| l.rss, &held, &before)),
        (
            "would_give_anon_kb".to_string(),
            fall(|l| l.anon, &held, &before),
        ),
        (
            "would_give_cg_held_kb".to_string(),
            fall(Look::cg_held, &held, &before),
        ),
    ]);
    v.extend(look.values(""));
    v.extend(base.values("base_"));
    v.extend(capped.values("capped_"));
    v.extend(before.values("close_base_"));
    v.extend(held.values("held_"));
    v.extend(closed.values("closed_"));
    Ok((v, look, base, (memory >> 10) as f64))
}

fn seed(a: &Args) -> bool {
    let rows = a.num("rows", 1_000_000);
    let settle = a.num("settle", 3);
    let kit = Kit::new(a, 64);
    let cell = format!("seed:{rows}");
    println!("{} {cell}", now());
    let ok = match seed_cell(&kit, rows, settle) {
        Ok(v) => {
            put(&cell, &v);
            true
        }
        Err(e) => {
            failed(&cell, &e);
            false
        }
    };
    kit.wipe();
    ok
}

fn seed_cell(kit: &Kit, rows: u64, settle: u64) -> Result<Vec<(String, f64)>, String> {
    kit.wipe();
    let file = ["--file", "/data/seed.fennec", "--sync", "250"];
    let addr = kit.addr();
    kit.start(&file, false)?;
    let loaded = kit.agent(
        &["seed-load", "--addr", &addr, "--rows", &rows.to_string()],
        Duration::from_secs(rows / 1_000 + 900),
    )?;
    let load_ms = said(&loaded, "loaded")?.get(1).copied().unwrap_or(0);
    // Started again: what the seed takes, apart from what the load left.
    kit.stop();
    kit.start(&file, false)?;
    sleep(settle);
    let base = kit.look()?;
    let watch = Watch::start(kit)?;
    let read = kit.agent(
        &["seed-read", "--addr", &addr, "--collection", "items"],
        Duration::from_secs(3600),
    )?;
    let peak = watch.peak();
    drop(watch);
    let s = said(&read, "seed")?;
    let [parts, bytes, ms] = s[..] else {
        return Err(format!("`seed` said {s:?}"));
    };
    let after = kit.look()?;
    kit.stop();
    let mut v: Vec<(String, f64)> = [
        ("parts", parts),
        ("bytes", bytes),
        ("seed_ms", ms),
        ("load_ms", load_ms),
        ("peak_rss_kb", peak.rss),
        ("peak_anon_kb", peak.anon),
        ("peak_file_kb", peak.file),
        ("peak_cg_kb", peak.cg),
        ("samples", peak.samples),
    ]
    .map(|(k, x)| (k.to_string(), x as f64))
    .to_vec();
    v.extend(base.values("base_"));
    v.extend(after.values("after_"));
    Ok(v)
}

// ------------------------------------------------------------ the report

/// The entries of `superseded.tsv` that are this family's: a run and the
/// leading fields of the cells it no longer counts for.
fn superseded(text: &str) -> Vec<(String, String)> {
    text.lines()
        .skip(1)
        .filter_map(|l| {
            let mut f = l.split('\t');
            (f.next()? == FAMILY).then_some(())?;
            Some((f.next()?.to_string(), f.next()?.to_string()))
        })
        .collect()
}

/// The medians of each cell's metrics over the runs in a results file
/// (`run commit machine date family cell metric value`), as site/build.py
/// takes the figure a page quotes (`results_medians`): a run's metric
/// measured again counts once, as its last line; a run's cell whose last
/// `failed` or `env_failed` is 1 counts in none, nor one `superseded.tsv`
/// names by its leading fields; of an even number of runs the upper of the
/// two middle ones. With how many runs each rests on.
fn medians(text: &str, gone: &[(String, String)]) -> BTreeMap<(String, String), (f64, usize)> {
    let named = |run: &str, cell: &str| {
        gone.iter().any(|(r, c)| {
            r == run
                && cell
                    .strip_prefix(c.as_str())
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with(':'))
        })
    };
    // (cell, metric, run) -> its last value, as written.
    let mut latest: BTreeMap<(String, String, String), String> = BTreeMap::new();
    for l in text.lines().skip(1) {
        let f: Vec<&str> = l.split('\t').collect();
        if f.len() != 8 || f[4] != FAMILY || named(f[0], f[5]) {
            continue;
        }
        latest.insert((f[5].into(), f[6].into(), f[0].into()), f[7].into());
    }
    let failed: Vec<(String, String)> = latest
        .iter()
        .filter(|((_, m, _), v)| {
            (m == "failed" || m == "env_failed") && matches!(v.trim(), "1" | "1.0")
        })
        .map(|((c, _, r), _)| (c.clone(), r.clone()))
        .collect();
    let mut runs: BTreeMap<(String, String), Vec<f64>> = BTreeMap::new();
    for ((cell, metric, run), v) in latest {
        if failed.iter().any(|(c, r)| *c == cell && *r == run) {
            continue;
        }
        if let Ok(x) = v.trim().parse::<f64>() {
            runs.entry((cell, metric)).or_default().push(x);
        }
    }
    runs.into_iter()
        .map(|(k, mut v)| {
            v.sort_by(f64::total_cmp);
            (k, (v[v.len() / 2], v.len()))
        })
        .collect()
}

fn report(path: &str) {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| die(&format!("{path}: {e}")));
    let gone = std::path::Path::new(path).with_file_name("superseded.tsv");
    let gone = superseded(&std::fs::read_to_string(gone).unwrap_or_default());
    let m = medians(&text, &gone);
    println!("cell\tmetric\tmedian\truns");
    for ((cell, metric), (x, n)) in &m {
        println!("{cell}\t{metric}\t{x:.1}\t{n}");
    }
    println!("\nwhat a page would quote (medians of the runs' slopes):");
    for (cell, metric) in QUOTED {
        match m.get(&(cell.to_string(), metric.to_string())) {
            Some((x, n)) => println!("  {cell}  {metric} = {x:.1} KB each ({n} runs)"),
            None => println!("  {cell}  {metric}: no run measured it"),
        }
    }
}

// ------------------------------------------------------------ the agent

/// A kept-alive connection a request at a time, its answer read whole: its
/// head, then a body of the length it names, or chunks.
struct Conn {
    s: TcpStream,
    buf: Vec<u8>,
}

fn other(what: String) -> std::io::Error {
    std::io::Error::other(what)
}

fn resolve(addr: &str) -> SocketAddr {
    addr.to_socket_addrs()
        .ok()
        .and_then(|mut a| a.next())
        .unwrap_or_else(|| fail(&format!("{addr} resolves to nothing")))
}

impl Conn {
    fn open(to: SocketAddr, within: Duration) -> std::io::Result<Conn> {
        let s = TcpStream::connect_timeout(&to, within)?;
        s.set_nodelay(true)?;
        s.set_read_timeout(Some(within))?;
        s.set_write_timeout(Some(within))?;
        Ok(Conn { s, buf: Vec::new() })
    }

    fn call(
        &mut self,
        method: &str,
        path: &str,
        auth: &str,
        content_type: &str,
        body: &[u8],
    ) -> std::io::Result<(u16, Vec<u8>)> {
        let mut req = format!(
            "{method} {path} HTTP/1.1\r\nHost: capacity\r\n{auth}Content-Type: {content_type}\r\n\
             Content-Length: {}\r\n\r\n",
            body.len()
        )
        .into_bytes();
        req.extend_from_slice(body);
        self.s.write_all(&req)?;
        read_answer(&mut self.s, &mut self.buf)
    }

    /// `POST <path>` of a statement and its parameters' JSON.
    fn query(
        &mut self,
        path: &str,
        auth: &str,
        text: &str,
        params: &str,
    ) -> std::io::Result<(u16, Vec<u8>)> {
        let mut body = String::from("{\"query\":");
        json_string(text, &mut body);
        if !params.is_empty() {
            body.push_str(",\"params\":");
            body.push_str(params);
        }
        body.push('}');
        self.call("POST", path, auth, "application/json", body.as_bytes())
    }
}

fn json_string(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c => out.push(c),
        }
    }
    out.push('"');
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// A head's header, by name in any case.
fn header<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim().eq_ignore_ascii_case(name).then(|| v.trim())
    })
}

/// A chunked body whole: its bytes, and where it ended; none until it has.
fn dechunk(b: &[u8]) -> Option<(Vec<u8>, usize)> {
    let mut out = Vec::new();
    let mut at = 0;
    loop {
        let eol = at + find(&b[at..], b"\r\n")?;
        let size_text = std::str::from_utf8(&b[at..eol]).ok()?;
        let size = usize::from_str_radix(size_text.split(';').next()?.trim(), 16).ok()?;
        at = eol + 2;
        if size == 0 {
            // Trailers, then the empty line.
            let end = at + find(&b[at..], b"\r\n")?;
            return Some((out, end + 2));
        }
        if b.len() < at + size + 2 {
            return None;
        }
        out.extend_from_slice(&b[at..at + size]);
        at += size + 2;
    }
}

fn read_answer(s: &mut impl Read, buf: &mut Vec<u8>) -> std::io::Result<(u16, Vec<u8>)> {
    buf.clear();
    let mut chunk = [0u8; 4096];
    let mut more = |buf: &mut Vec<u8>| -> std::io::Result<()> {
        let n = s.read(&mut chunk)?;
        if n == 0 {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        buf.extend_from_slice(&chunk[..n]);
        Ok(())
    };
    let head_end = loop {
        if let Some(i) = find(buf, b"\r\n\r\n") {
            break i + 4;
        }
        more(buf)?;
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let status = head
        .get(9..12)
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| other(format!("no status in {head:?}")))?;
    if header(&head, "transfer-encoding").is_some_and(|v| v.eq_ignore_ascii_case("chunked")) {
        loop {
            if let Some((body, _)) = dechunk(&buf[head_end..]) {
                return Ok((status, body));
            }
            more(buf)?;
        }
    }
    let len: usize = header(&head, "content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    while buf.len() < head_end + len {
        more(buf)?;
    }
    Ok((status, buf[head_end..head_end + len].to_vec()))
}

/// An agent's failure: a line its host reads, and exit 1.
fn fail(msg: &str) -> ! {
    println!("error {msg}");
    std::process::exit(1)
}

/// The answer's body where its status is one of `want`, else the agent fails.
fn wanted(r: std::io::Result<(u16, Vec<u8>)>, want: &[u16], what: &str) -> Vec<u8> {
    match r {
        Ok((s, body)) if want.contains(&s) => body,
        Ok((s, body)) => fail(&format!(
            "{what}: {s} {}",
            String::from_utf8_lossy(&body[..body.len().min(300)])
        )),
        Err(e) => fail(&format!("{what}: {e}")),
    }
}

fn bearer(var: &str) -> String {
    std::env::var(var)
        .map(|t| format!("Authorization: Bearer {t}\r\n"))
        .unwrap_or_default()
}

/// A number after `"key":` in a JSON body.
fn json_num(body: &[u8], key: &str) -> u64 {
    let text = String::from_utf8_lossy(body);
    let pat = format!("\"{key}\":");
    text.find(&pat)
        .map(|i| &text[i + pat.len()..])
        .and_then(|r| r.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok())
        .unwrap_or(0)
}

/// The nearest-rank percentiles a latency line says: p50, p99, p99.9 and
/// the longest, of `v` sorted.
fn percentiles(v: &[u32]) -> [u64; 4] {
    if v.is_empty() {
        return [0; 4];
    }
    let at = |p: f64| {
        let rank = ((p * v.len() as f64).ceil() as usize).clamp(1, v.len());
        u64::from(v[rank - 1])
    };
    [at(0.50), at(0.99), at(0.999), u64::from(v[v.len() - 1])]
}

/// A small generator, the same draws every run.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// A kind's field and its index, none for `empty`; any other kind is no
/// kind and ends the run before it starts.
fn kind_schema(kind: &str, dim: u64) -> Option<String> {
    match kind {
        "empty" => None,
        "hash" => Some("k text @hash".into()),
        "sorted" => Some("at int @sorted".into()),
        "text" => Some("body text @text".into()),
        "hnsw" => Some(format!("v vector<{dim}> @hnsw(cosine)")),
        _ => die(&format!(
            "`{kind}` is no kind: empty, hash, sorted, text or hnsw"
        )),
    }
}

/// A kind's document, as ycsb's heap draws it: a 16-letter token, an
/// integer, eight words of a 10 000-word vocabulary drawn with a skew
/// toward the common ones, a vector of components in (-1, 1).
fn kind_doc(kind: &str, dim: u64, rng: &mut Rng, out: &mut String) {
    use std::fmt::Write as _;
    match kind {
        "hash" => {
            let token: String = (0..16)
                .map(|_| (b'a' + (rng.next() % 26) as u8) as char)
                .collect();
            let _ = write!(out, "{{\"k\":\"{token}\"}}");
        }
        "sorted" => {
            let _ = write!(out, "{{\"at\":{}}}", rng.next() % (1 << 40));
        }
        "text" => {
            let words: Vec<String> = (0..8)
                .map(|_| {
                    let u = rng.unit();
                    format!("w{}", (u * u * 10_000.0) as u64)
                })
                .collect();
            let _ = write!(out, "{{\"body\":\"{}\"}}", words.join(" "));
        }
        _ => {
            out.push_str("{\"v\":[");
            for i in 0..dim {
                if i > 0 {
                    out.push(',');
                }
                let _ = write!(out, "{:.4}", rng.unit() * 2.0 - 1.0);
            }
            out.push_str("]}");
        }
    }
}

/// The read that opens a tenant of a kind through its index.
fn kind_read(kind: &str, dim: u64) -> String {
    match kind {
        "empty" => "collections".into(),
        "hash" => "get items where k = 'none' limit 1".into(),
        "sorted" => "get items where at > 500 limit 1".into(),
        "text" => "get items match body 'w7' limit 1".into(),
        _ => {
            let v: Vec<&str> = (0..dim).map(|_| "0.1").collect();
            format!("get items near v [{}] limit 1", v.join(","))
        }
    }
}

/// Every `(i, conn)` of `0..n`, `threads` at a time, each opened and asked
/// `first` once; a connection that failed is none.
fn open_all(
    to: SocketAddr,
    n: usize,
    threads: usize,
    first: impl Fn(usize, &mut Conn) -> bool + Send + Sync,
) -> Vec<Option<Conn>> {
    let first = &first;
    let mut out: Vec<Option<Conn>> = (0..n).map(|_| None).collect();
    std::thread::scope(|s| {
        let hands: Vec<_> = (0..threads.min(n.max(1)))
            .map(|t| {
                s.spawn(move || {
                    (t..n)
                        .step_by(threads)
                        .map(|i| {
                            let c = Conn::open(to, Duration::from_secs(30))
                                .ok()
                                .and_then(|mut c| first(i, &mut c).then_some(c));
                            (i, c)
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        for h in hands {
            for (i, c) in h.join().unwrap() {
                out[i] = c;
            }
        }
    });
    out
}

fn get_by_id(c: &mut Conn, auth: &str, id: u64) -> bool {
    matches!(
        c.query("/query", auth, "get kv where id = $1", &format!("[{id}]")),
        Ok((200, _))
    )
}

/// What the clients do: `--conns` connections, each answered once, then
/// held idle (`--rate 0`) or sending a request every `1 / rate` seconds from
/// a thread of its own, the connections' starts spread over the first
/// period, each request timed from when it was due.
fn clients(a: &Args) {
    let to = resolve(&a.need("addr"));
    let n = a.num("conns", 100) as usize;
    let rate = a.num("rate", 0);
    let (warmup, seconds) = (a.num("warmup", 5), a.num("seconds", 30));
    let auth = bearer("FENNEC_HTTP_TOKEN");
    let t = Instant::now();
    let conns = open_all(to, n, 64, |i, c| {
        get_by_id(c, &auth, i as u64 % KV_ROWS + 1)
    });
    let ok = conns.iter().filter(|c| c.is_some()).count();
    println!("ready {ok} {} {}", n - ok, t.elapsed().as_millis());
    let mut held: Vec<Conn> = Vec::new();
    // Held idle at no rate: no period.
    if let Some(nanos) = 1_000_000_000u64.checked_div(rate) {
        let period = Duration::from_nanos(nanos);
        let start = Instant::now() + Duration::from_millis(500);
        let from = start + Duration::from_secs(warmup);
        let end = from + Duration::from_secs(seconds);
        let mut hands = Vec::new();
        for (i, c) in conns.into_iter().enumerate() {
            let Some(c) = c else { continue };
            let auth = auth.clone();
            let phase = Duration::from_nanos((period.as_nanos() * i as u128 / n as u128) as u64);
            let spawned = std::thread::Builder::new()
                .stack_size(CLIENT_STACK)
                .spawn(move || pace(c, to, &auth, i as u64, start + phase, period, from, end));
            match spawned {
                Ok(h) => hands.push(h),
                Err(e) => fail(&format!("a client's thread, the {i}th: {e}")),
            }
        }
        let mut lat = Vec::new();
        let mut errors = 0;
        for h in hands {
            let (c, l, e) = h.join().unwrap();
            held.extend(c);
            lat.extend(l);
            errors += e;
        }
        lat.sort_unstable();
        let [p50, p99, p999, max] = percentiles(&lat);
        println!("latency {} {errors} {p50} {p99} {p999} {max}", lat.len());
    } else {
        held.extend(conns.into_iter().flatten());
    }
    let _ = std::io::stdout().flush();
    // Held until the host has read the server: its stdin's end.
    let _ = std::io::stdin().read_to_end(&mut Vec::new());
    // Then each asks once more, 64 at a time: a connection the server
    // closed while it sat idle fails here, where nothing else would count
    // it.
    let count = held.len();
    let lost: usize = std::thread::scope(|s| {
        let auth = &auth;
        let hands: Vec<_> = held
            .chunks_mut(count.div_ceil(64).max(1))
            .map(|part| {
                s.spawn(move || {
                    part.iter_mut()
                        .enumerate()
                        .map(|(i, c)| usize::from(!get_by_id(c, auth, i as u64 % KV_ROWS + 1)))
                        .sum::<usize>()
                })
            })
            .collect();
        hands.into_iter().map(|h| h.join().unwrap()).sum()
    });
    drop(held);
    println!("done {count} {lost}");
}

/// A connection's requests, one a period from `first`: the time of each
/// counted from when it was due, those due in `[from, end)` kept; every
/// failure counted, the connection opened again after one.
#[allow(clippy::too_many_arguments)]
fn pace(
    c: Conn,
    to: SocketAddr,
    auth: &str,
    i: u64,
    first: Instant,
    period: Duration,
    from: Instant,
    end: Instant,
) -> (Option<Conn>, Vec<u32>, u64) {
    let mut conn = Some(c);
    let mut lat = Vec::new();
    let mut errors = 0;
    let mut k = 0u32;
    loop {
        let due = first + period * k;
        k += 1;
        if due >= end {
            break;
        }
        let now = Instant::now();
        if due > now {
            std::thread::sleep(due - now);
        }
        let ok = conn
            .as_mut()
            .is_some_and(|c| get_by_id(c, auth, (i + u64::from(k)) % KV_ROWS + 1));
        let took = due.elapsed();
        if !ok {
            errors += 1;
            conn = Conn::open(to, Duration::from_secs(10)).ok();
        } else if due >= from {
            lat.push(took.as_micros().min(u128::from(u32::MAX)) as u32);
        }
    }
    (conn, lat, errors)
}

/// A replica's stream, read: whether the seed has ended -- a `seed` event
/// whose data does not end `"more":true}` is its last part
/// (`sse::send_seed`) -- its parts and every byte the stream carried.
#[derive(Default)]
struct Sse {
    line: Vec<u8>,
    event: String,
    more: bool,
    parts: u64,
    bytes: u64,
}

impl Sse {
    fn push(&mut self, mut bytes: &[u8]) -> bool {
        self.bytes += bytes.len() as u64;
        while let Some(nl) = bytes.iter().position(|&b| b == b'\n') {
            self.line.extend_from_slice(&bytes[..nl]);
            bytes = &bytes[nl + 1..];
            if self.line.last() == Some(&b'\r') {
                self.line.pop();
            }
            if self.line.is_empty() {
                if self.event == "seed" {
                    self.parts += 1;
                    if !self.more {
                        return true;
                    }
                }
                self.event.clear();
                self.more = false;
            } else if let Some(v) = self.line.strip_prefix(b"event:") {
                self.event = String::from_utf8_lossy(v).trim().to_string();
            } else if let Some(v) = self.line.strip_prefix(b"data:") {
                self.more = v.ends_with(b",\"more\":true}");
            }
            self.line.clear();
        }
        self.line.extend_from_slice(bytes);
        false
    }
}

fn agent(args: &[String]) {
    let Some(sub) = args.first() else {
        fail("agent: which?")
    };
    let a = Args::parse(&args[1..]);
    let auth = bearer("FENNEC_HTTP_TOKEN");
    let admin = bearer("FENNEC_ADMIN_TOKEN");
    match sub.as_str() {
        "wait" => {
            let to = resolve(&a.need("addr"));
            let t = Instant::now();
            loop {
                let up = Conn::open(to, Duration::from_secs(5))
                    .and_then(|mut c| c.call("GET", "/_health", "", "text/plain", b""));
                if matches!(up, Ok((200, _))) {
                    break;
                }
                if t.elapsed() > Duration::from_secs(180) {
                    fail(&format!(
                        "{} not answering /_health in 180 s: {up:?}",
                        a.need("addr")
                    ));
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            println!("up {}", t.elapsed().as_millis());
        }
        "setup-kv" => {
            let mut c = Conn::open(resolve(&a.need("addr")), Duration::from_secs(60))
                .unwrap_or_else(|e| fail(&e.to_string()));
            let rows = a.num("rows", KV_ROWS);
            wanted(
                c.query("/query", &auth, "create collection kv (k int, v text)", ""),
                &[200],
                "create kv",
            );
            let docs: Vec<String> = (1..=rows)
                .map(|k| format!("{{\"k\":{k},\"v\":\"value {k}\"}}"))
                .collect();
            let params = format!("[[{}]]", docs.join(","));
            wanted(
                c.query("/query", &auth, "put kv $1", &params),
                &[200],
                "put kv",
            );
            println!("kv {rows}");
        }
        "clients" => clients(&a),
        "tenant-template" => tenant_template(&a, &auth, &admin),
        "tenant-copies" => tenant_copies(&a, &admin),
        "tenant-open" => tenant_open(&a, &auth, &admin),
        "tenant-stats" => tenant_stats(&a, &admin),
        "seed-load" => {
            let mut c = Conn::open(resolve(&a.need("addr")), Duration::from_secs(600))
                .unwrap_or_else(|e| fail(&e.to_string()));
            let rows = a.num("rows", 1_000_000);
            let t = Instant::now();
            wanted(
                c.query(
                    "/query",
                    &auth,
                    "create collection items (k int, title text, n int)",
                    "",
                ),
                &[200],
                "create items",
            );
            for start in (0..rows).step_by(10_000) {
                let docs: Vec<String> = (start..(start + 10_000).min(rows))
                    .map(|i| {
                        format!(
                            "{{\"k\":{i},\"title\":\"item number {i}\",\"n\":{}}}",
                            i % 97
                        )
                    })
                    .collect();
                let params = format!("[[{}]]", docs.join(","));
                wanted(
                    c.query("/query", &auth, "put items $1", &params),
                    &[200],
                    "put items",
                );
            }
            println!("loaded {rows} {}", t.elapsed().as_millis());
        }
        "seed-read" => seed_read(&a, &auth),
        other => fail(&format!("no agent `{other}`")),
    }
}

fn tenant_template(a: &Args, auth: &str, admin: &str) {
    let kind = a.need("kind");
    let (rows, dim) = (a.num("rows", 1000), a.num("dim", 32));
    let mut c = Conn::open(resolve(&a.need("addr")), Duration::from_secs(600))
        .unwrap_or_else(|e| fail(&e.to_string()));
    let name = tenant(0);
    wanted(
        c.call(
            "PUT",
            &format!("/_admin/tenants/{name}"),
            admin,
            "application/json",
            b"",
        ),
        &[201],
        "create the template",
    );
    let path = format!("/t/{name}/query");
    if let Some(schema) = kind_schema(&kind, dim) {
        wanted(
            c.query(
                &path,
                auth,
                &format!("create collection items ({schema})"),
                "",
            ),
            &[200],
            "create items",
        );
        let mut rng = Rng(0x4341_5041_4349_5459);
        let mut params = String::from("[[");
        for i in 0..rows {
            if i > 0 {
                params.push(',');
            }
            kind_doc(&kind, dim, &mut rng, &mut params);
        }
        params.push_str("]]");
        wanted(
            c.query(&path, auth, "put items $1", &params),
            &[200],
            "put items",
        );
    }
    if kind == "hnsw" {
        // Every vector linked before the shutdown checkpoints the graph.
        let t = Instant::now();
        loop {
            let page = wanted(
                c.call("GET", "/_metrics", auth, "text/plain", b""),
                &[200],
                "/_metrics",
            );
            let unlinked: f64 = String::from_utf8_lossy(&page)
                .lines()
                .filter(|l| l.starts_with("fennec_vectors_unlinked"))
                .filter_map(|l| l.rsplit(' ').next()?.parse::<f64>().ok())
                .sum();
            if unlinked == 0.0 {
                break;
            }
            if t.elapsed() > Duration::from_secs(600) {
                fail(&format!("{unlinked} vectors still unlinked after 600 s"));
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    println!("made {name} {rows}");
}

fn tenant(i: u64) -> String {
    format!("t{i:05}")
}

fn tenant_copies(a: &Args, admin: &str) {
    let to = resolve(&a.need("addr"));
    let n = a.num("count", 1000);
    let mut c = Conn::open(to, Duration::from_secs(600)).unwrap_or_else(|e| fail(&e.to_string()));
    let image = wanted(
        c.call(
            "GET",
            &format!("/_admin/tenants/{}/file", tenant(0)),
            admin,
            "application/octet-stream",
            b"",
        ),
        &[200],
        "the template's image",
    );
    let image = &image;
    let errors: u64 = std::thread::scope(|s| {
        let hands: Vec<_> = (0..PARALLEL as u64)
            .map(|t| {
                s.spawn(move || {
                    let mut errors = 0;
                    let mut c = Conn::open(to, Duration::from_secs(600)).ok();
                    for i in (1 + t..n).step_by(PARALLEL) {
                        let path = format!("/_admin/tenants/{}/file", tenant(i));
                        let r = c.as_mut().map(|c| {
                            c.call("PUT", &path, admin, "application/octet-stream", image)
                        });
                        if !matches!(r, Some(Ok((200 | 201, _)))) {
                            errors += 1;
                            if errors == 1 {
                                println!("  {path}: {r:?}");
                            }
                            c = Conn::open(to, Duration::from_secs(600)).ok();
                        }
                    }
                    errors
                })
            })
            .collect();
        hands.into_iter().map(|h| h.join().unwrap()).sum()
    });
    if errors > 0 {
        fail(&format!("{errors} of {} copies refused", n - 1));
    }
    println!("copied {n} {}", image.len());
}

fn tenant_open(a: &Args, auth: &str, admin: &str) {
    let to = resolve(&a.need("addr"));
    let n = a.num("count", 1000);
    let kind = a.need("kind");
    let read = kind_read(&kind, a.num("dim", 32));
    let read = &read;
    let parallel = a.num("parallel", PARALLEL as u64).max(1);
    let t = Instant::now();
    let (ok, errors) = std::thread::scope(|s| {
        let hands: Vec<_> = (0..parallel)
            .map(|th| {
                s.spawn(move || {
                    let (mut ok, mut errors) = (0u64, 0u64);
                    let mut c = Conn::open(to, Duration::from_secs(600)).ok();
                    for i in (th..n).step_by(parallel as usize) {
                        let path = format!("/t/{}/query", tenant(i));
                        let r = c.as_mut().map(|c| c.query(&path, auth, read, ""));
                        if matches!(r, Some(Ok((200, _)))) {
                            ok += 1;
                        } else {
                            errors += 1;
                            if errors == 1 {
                                println!("  {path}: {r:?}");
                            }
                            c = Conn::open(to, Duration::from_secs(600)).ok();
                        }
                    }
                    (ok, errors)
                })
            })
            .collect();
        hands
            .into_iter()
            .map(|h| h.join().unwrap())
            .fold((0, 0), |x, y| (x.0 + y.0, x.1 + y.1))
    });
    println!("opened {ok} {errors} {}", t.elapsed().as_millis());
    tenant_stats(a, admin);
}

/// The node's `/_admin/stats`, `stats <tenants> <disk> <memory> <open>
/// <ms>`: at once, or once `open` is `--open`, asked every 100 ms for
/// `--within` seconds at most -- the stats as they were then, whichever
/// came first, for the host to judge.
fn tenant_stats(a: &Args, admin: &str) {
    let to = resolve(&a.need("addr"));
    let until = a.0.get("open").map(|_| a.num("open", 0));
    let within = Duration::from_secs(a.num("within", 0));
    let mut c = Conn::open(to, Duration::from_secs(60)).unwrap_or_else(|e| fail(&e.to_string()));
    let t = Instant::now();
    loop {
        let stats = wanted(
            c.call("GET", "/_admin/stats", admin, "application/json", b""),
            &[200],
            "/_admin/stats",
        );
        let open = json_num(&stats, "open");
        if until.is_none_or(|k| k == open) || t.elapsed() >= within {
            println!(
                "stats {} {} {} {open} {}",
                json_num(&stats, "tenants"),
                json_num(&stats, "disk"),
                json_num(&stats, "memory"),
                t.elapsed().as_millis()
            );
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn seed_read(a: &Args, auth: &str) {
    let to = resolve(&a.need("addr"));
    let path = format!("/{}/changes", a.text("collection", "items"));
    let t = Instant::now();
    let mut s = TcpStream::connect_timeout(&to, Duration::from_secs(60))
        .unwrap_or_else(|e| fail(&e.to_string()));
    let _ = s.set_read_timeout(Some(Duration::from_secs(600)));
    let req =
        format!("GET {path} HTTP/1.1\r\nHost: capacity\r\n{auth}Accept: text/event-stream\r\n\r\n");
    s.write_all(req.as_bytes())
        .unwrap_or_else(|e| fail(&e.to_string()));
    let mut buf = Vec::new();
    let mut chunk = vec![0u8; 1 << 16];
    let head_end = loop {
        if let Some(i) = find(&buf, b"\r\n\r\n") {
            break i + 4;
        }
        match s.read(&mut chunk) {
            Ok(0) | Err(_) => fail("the stream ended before its head"),
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    if !head.starts_with("HTTP/1.1 200") {
        fail(&format!("{path}: {}", head.lines().next().unwrap_or("")));
    }
    if header(&head, "transfer-encoding").is_some() {
        fail(&format!(
            "{path}: a stream framed as {head:?}, not read to its close"
        ));
    }
    let mut sse = Sse::default();
    let mut done = sse.push(&buf[head_end..]);
    while !done {
        match s.read(&mut chunk) {
            Ok(0) => fail("the stream ended before its seed's last part"),
            Ok(n) => done = sse.push(&chunk[..n]),
            Err(e) => fail(&format!("the stream: {e}")),
        }
    }
    println!(
        "seed {} {} {}",
        sse.parts,
        sse.bytes,
        t.elapsed().as_millis()
    );
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let usage = "usage: capacity connections|tenants|seed --image <id> --name <prefix> [...] \
                 | capacity report <results.tsv> | capacity agent <what> [...]";
    let Some(cmd) = args.first() else { die(usage) };
    let ok = match cmd.as_str() {
        "connections" => connections(&Args::parse(&args[1..])),
        "tenants" => tenants(&Args::parse(&args[1..])),
        "seed" => seed(&Args::parse(&args[1..])),
        "report" => {
            report(args.get(1).map_or_else(|| die(usage), String::as_str));
            true
        }
        "agent" => {
            agent(&args[1..]);
            true
        }
        _ => die(usage),
    };
    if !ok {
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const STATUS: &str = "Name:\tfennec-server\nVmHWM:\t   52000 kB\nVmRSS:\t   41000 kB\n\
        RssAnon:\t   30000 kB\nRssFile:\t   11000 kB\nRssShmem:\t       0 kB\nThreads:\t105\n\
        AnonHugePages:\t   12288 kB\nthp: [always] madvise never\n\
        fds: 212\ncg_current 104857600\ncg_anon 52428800\ncg_file 31457280\n\
        cg_kernel 20971520\ncg_kernel_stack 1638400\ncg_sock 524288\n\
        cg_anon_thp 12582912\ncg_file_mapped 1048576\n";

    /// A reading's columns, each from its own line: mutated to read
    /// `RssFile` as the anonymous set, `cg_file_mapped` as the page cache,
    /// or no huge pages at all, it fails.
    #[test]
    fn a_reading_takes_each_column_from_its_own_line() {
        let l = Look::parse(STATUS).unwrap();
        assert_eq!(
            l,
            Look {
                rss: 41_000,
                anon: 30_000,
                anon_huge: 12_288,
                file: 11_000,
                hwm: 52_000,
                threads: 105,
                fds: 212,
                cg: 102_400,
                cg_anon: 51_200,
                cg_anon_thp: 12_288,
                cg_file: 30_720,
                cg_kernel: 20_480,
                cg_sock: 512,
                thp: 2,
            }
        );
        assert_eq!(l.cg_held(), 102_400 - 30_720);
        // A kernel whose memory.stat has no total: its parts summed.
        let older = STATUS.replace("cg_kernel 20971520\n", "cg_pagetables 1048576\n");
        assert_eq!(
            Look::parse(&older).unwrap().cg_kernel,
            (1_638_400 + 1_048_576) / 1024
        );
        assert!(Look::parse("cg_current 1\n").is_none());
        // A reading with no huge page line read nothing: the column is not
        // a zero it never measured.
        assert!(Look::parse(&STATUS.replace("AnonHugePages", "Anon")).is_none());
        // The mode the kernel brackets, and none where it has no file.
        assert_eq!(thp_mode("thp: always [madvise] never\n"), 1);
        assert_eq!(thp_mode("thp: always madvise [never]\n"), 0);
        assert_eq!(thp_mode("thp:\n"), 0);
        let v = l.values("held_");
        assert!(v
            .iter()
            .any(|(k, x)| k == "held_anon_huge_kb" && *x == 12_288.0));
        assert!(v
            .iter()
            .any(|(k, x)| k == "held_cg_held_kb" && *x == 71_680.0));
        assert!(!v.iter().any(|(k, _)| k.contains("thp_mode")));
        assert!(l.values("").contains(&("thp_mode".into(), 2.0)));
    }

    /// A slope is between the two largest sizes, its intercept the line at
    /// none: mutated to one size divided (10 000's reading / 10 000), the
    /// figure takes the server's own memory into each and fails.
    #[test]
    fn a_slope_is_between_the_two_largest_sizes() {
        let points = [(100, 6_000.0), (10_000, 366_000.0), (1_000, 42_000.0)];
        let (s, i) = slope(&points).unwrap();
        assert!((s - 36.0).abs() < 1e-9, "{s}");
        assert!((i - 6_000.0).abs() < 1e-9, "{i}");
        assert!(slope(&points[..1]).is_none());
        assert!(slope(&[(5, 1.0), (5, 2.0)]).is_none());
    }

    /// The estimate before a size is the largest size's charge over the
    /// base, each one more at that: mutated to the largest size's reading
    /// alone, ten times the tenants estimate the same and nothing is
    /// skipped.
    #[test]
    fn a_cell_is_estimated_from_the_size_before_it() {
        let base = Look {
            cg: 10_000,
            ..Look::default()
        };
        let at = Look {
            cg: 110_000,
            ..Look::default()
        };
        assert_eq!(estimate(&[(1_000, at, base)], 10_000), Some(1_010_000));
        assert_eq!(estimate(&[], 10_000), None);
    }

    /// Nearest rank: of 1..=1000, p50 is 500, p99 990, p99.9 999. Mutated
    /// to `len * p` rounded down as an index, each is one too far.
    #[test]
    fn percentiles_are_nearest_rank() {
        let v: Vec<u32> = (1..=1000).collect();
        assert_eq!(percentiles(&v), [500, 990, 999, 1000]);
        assert_eq!(percentiles(&[7]), [7, 7, 7, 7]);
        assert_eq!(percentiles(&[]), [0; 4]);
    }

    /// A seed ends at its part with no `more`, however the stream's bytes
    /// were cut: mutated to end at the first `seed` event, it stops after
    /// one part of three.
    #[test]
    fn a_seed_ends_at_its_part_without_more() {
        let stream = "event: hello\ndata: {}\n\n\
            event: seed\ndata: {\"seq\":4,\"rows\":[{\"more\":true}],\"more\":true}\n\n\
            event: seed\ndata: {\"seq\":4,\"part\":1,\"rows\":[],\"more\":true}\r\n\r\n\
            event: seed\ndata: {\"seq\":4,\"part\":2,\"rows\":[1]}\n\n\
            event: change\ndata: {}\n\n";
        for cut in [1, 7, 64, stream.len()] {
            let mut sse = Sse::default();
            let mut done = false;
            for piece in stream.as_bytes().chunks(cut) {
                if sse.push(piece) {
                    done = true;
                    break;
                }
            }
            assert!(done, "cut {cut}");
            assert_eq!(sse.parts, 3, "cut {cut}");
        }
    }

    /// An answer's body by its length, or by its chunks however they came.
    #[test]
    fn an_answer_is_read_by_its_length_or_its_chunks() {
        let mut buf = Vec::new();
        let plain = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello".to_vec();
        assert_eq!(
            read_answer(&mut &plain[..], &mut buf).unwrap(),
            (200, b"hello".to_vec())
        );
        let chunked =
            b"HTTP/1.1 201 Created\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2;x=1\r\nde\r\n0\r\n\r\n"
                .to_vec();
        assert_eq!(
            read_answer(&mut &chunked[..], &mut buf).unwrap(),
            (201, b"abcde".to_vec())
        );
        assert!(dechunk(b"3\r\nab").is_none());
        let cut = b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nhel".to_vec();
        assert!(read_answer(&mut &cut[..], &mut buf).is_err());
    }

    /// The report's medians are site/build.py's (`results_medians`): of
    /// two runs the upper middle, a run's metric measured again as its last
    /// line, a run's cell marked failed or superseded in none, another
    /// family's in none. Mutated to average the two middle runs, to keep
    /// every line of a run, or to keep a failed cell, it fails.
    #[test]
    fn the_report_takes_each_cells_median_as_the_site_does() {
        let head = "run\tcommit\tmachine\tdate\tfamily\tcell\tmetric\tvalue\n";
        let line = |run: &str, cell: &str, metric: &str, v: &str| {
            format!("{run}\tx\tm\td\tcapacity\t{cell}\t{metric}\t{v}\n")
        };
        let c = "connections:idle:slope:1000-10000";
        let key = (c.to_string(), "kb_cg".to_string());
        // Two runs, 40 and 50: the upper of the middle, as the site's.
        let two = format!(
            "{head}{}{}",
            line("c1", c, "kb_cg", "40"),
            line("c2", c, "kb_cg", "50")
        );
        assert_eq!(medians(&two, &[])[&key], (50.0, 2));
        // c2 measured again, 50 then 90: once, as its last.
        let again = format!("{two}{}", line("c2", c, "kb_cg", "90"));
        assert_eq!(medians(&again, &[])[&key], (90.0, 2));
        let three = format!("{again}{}", line("c3", c, "kb_cg", "36"));
        assert_eq!(medians(&three, &[])[&key], (40.0, 3));
        // c2's cell failed (its last `failed` 1): none of its metrics count.
        let failed = format!("{three}{}", line("c2", c, "failed", "1"));
        assert_eq!(medians(&failed, &[])[&key], (40.0, 2));
        assert!(!medians(&failed, &[]).contains_key(&(c.to_string(), "failed".to_string())));
        // An environment's failure of the cell; a run superseded by the
        // cell's leading fields, whole ones; another family's line.
        let env = format!("{three}{}", line("c3", c, "env_failed", "1.0"));
        assert_eq!(medians(&env, &[])[&key], (90.0, 2));
        let gone = superseded(
            "family\trun\tcell\twhy\ncapacity\tc1\tconnections:idle\tx\nycsb\tc2\tconnections\tx\n",
        );
        assert_eq!(gone, [("c1".to_string(), "connections:idle".to_string())]);
        assert_eq!(medians(&three, &gone)[&key], (90.0, 2));
        let near = [("c2".to_string(), "connections:id".to_string())];
        assert_eq!(medians(&three, &near)[&key], (40.0, 3));
        let other = format!("{two}c9\tx\tm\td\tycsb\t{c}\tkb_cg\t1\n");
        assert_eq!(medians(&other, &[]).len(), 1);
    }

    /// The default grid gives every kind a slope a page quotes on Docker
    /// Desktop's VM here (3 918 MB): a tenant's charge at 1 000 tenants, KB
    /// (2026-12-05: `@text` 456 and `@hnsw` 392 between 10 and 100, the
    /// larger of the two runs; `@hash` 263, `@sorted` 74, empty 62), grown
    /// size by size as the run estimates and skips. Mutated to the grid of
    /// 1 000 and 10 000 alone, `@text` and `@hnsw` skip their second size
    /// and have no slope at all.
    #[test]
    fn the_default_grid_writes_every_quoted_figure_on_this_vm() {
        let script = include_str!("../../ycsb/run-capacity.sh");
        assert!(script.contains(&format!("\nTENANTS=${{TENANTS:-{TENANT_SIZES}}}\n")));
        assert!(script.contains(&format!("\nCONNS=${{CONNS:-{CONN_SIZES}}}\n")));
        let vm = 3_918 << 10;
        let base = Look {
            cg: 688,
            ..Look::default()
        };
        let mut written: Vec<String> = Vec::new();
        for (kind, each) in [
            ("empty", 62),
            ("hash", 263),
            ("sorted", 74),
            ("text", 456),
            ("hnsw", 392),
        ] {
            let mut points: Vec<(u64, Look, Look)> = Vec::new();
            for n in TENANT_SIZES.split(',').map(|s| s.parse::<u64>().unwrap()) {
                if estimate(&points, n).is_some_and(|kb| too_big(kb, vm)) {
                    continue;
                }
                let at = Look {
                    cg: base.cg + each * n,
                    ..base
                };
                points.push((n, at, base));
            }
            let looks: Vec<(u64, Look)> = points.iter().map(|p| (p.0, p.1)).collect();
            let prefix = format!("tenants:{kind}:slope");
            written.extend(slope_cells(&prefix, &looks, &[]).into_iter().map(|c| c.0));
        }
        let conns: Vec<u64> = CONN_SIZES.split(',').map(|s| s.parse().unwrap()).collect();
        let looks: Vec<(u64, Look)> = conns.iter().map(|&n| (n, Look::default())).collect();
        written.extend(
            slope_cells("connections:idle:slope", &looks, &[])
                .into_iter()
                .map(|c| c.0),
        );
        for (cell, _) in QUOTED {
            assert!(
                written.iter().any(|w| w == cell),
                "{cell}: none of {written:?}"
            );
        }
    }

    /// A slope a cell for each two sizes next to each other, and the
    /// charge less its page cache the same whichever container first
    /// touched a file: at 5 000 this container read the files' pages
    /// first (`cg_file` 900 000), at 1 000 another had. Mutated to the
    /// two largest sizes alone, 1 000-5 000 is never written; to `cg` for
    /// `cg_held`, the page cache's circumstance is counted as tenants.
    #[test]
    fn a_slope_for_each_two_sizes_and_the_charge_less_its_page_cache() {
        let at = |n: u64, file: u64| Look {
            cg: 1_000 + 300 * n + file,
            cg_file: file,
            rss: 2_000 + 500 * n,
            ..Look::default()
        };
        let points = [
            (10_000, at(10_000, 1_800_000)),
            (1_000, at(1_000, 0)),
            (5_000, at(5_000, 900_000)),
        ];
        let cells = slope_cells("tenants:x:slope", &points, &[(1_000, 10.0), (5_000, 50.0)]);
        let names: Vec<&str> = cells.iter().map(|c| c.0.as_str()).collect();
        assert_eq!(
            names,
            ["tenants:x:slope:1000-5000", "tenants:x:slope:5000-10000"]
        );
        let get = |cell: usize, k: &str| cells[cell].1.iter().find(|(m, _)| m == k).map(|p| p.1);
        assert_eq!(get(0, "kb_cg_held"), Some(300.0));
        assert_eq!(get(0, "intercept_cg_held_kb"), Some(1_000.0));
        assert_eq!(get(0, "kb_cg"), Some(525.0));
        assert_eq!(get(1, "kb_cg_held"), Some(300.0));
        assert_eq!(get(0, "kb_rss"), Some(500.0));
        // The engine's count, of the pair it has both sizes of alone.
        assert_eq!(get(0, "kb_engine"), Some(0.01));
        assert_eq!(get(1, "kb_engine"), None);
        assert!(slope_cells("p", &points[..1], &[]).is_empty());
    }

    /// A cell short of its bar is written whole, `failed` 1, and counts in
    /// no slope; one that meets it is as measured. Mutated to pass every
    /// cell, a connection the server dropped would enter the figure.
    #[test]
    fn a_cell_short_of_its_bar_is_failed_and_in_no_slope() {
        let v = |held: f64, errors: f64| -> Vec<(String, f64)> {
            vec![
                ("connected".into(), 100.0),
                ("held".into(), held),
                ("errors".into(), errors),
            ]
        };
        let want = [("connected", 100.0), ("held", 100.0), ("errors", 0.0)];
        let (good, counts) = judged("c", v(100.0, 0.0), &want);
        assert!(counts);
        assert_eq!(good, v(100.0, 0.0));
        for bad in [v(99.0, 0.0), v(100.0, 1.0)] {
            let (out, counts) = judged("c", bad.clone(), &want);
            assert!(!counts);
            assert_eq!(out.len(), bad.len() + 1);
            assert_eq!(out.last(), Some(&("failed".to_string(), 1.0)));
        }
        let (_, counts) = judged("c", vec![("connected".into(), 100.0)], &want);
        assert!(!counts, "a metric the bar names and the cell lacks");
    }

    /// Every kind has its field, document and read; the documents are JSON
    /// a `put` takes.
    #[test]
    fn every_kind_writes_a_document_and_reads_through_its_index() {
        let mut rng = Rng(1);
        for kind in ["hash", "sorted", "text", "hnsw"] {
            let field = kind_schema(kind, 4).unwrap();
            let mut doc = String::new();
            kind_doc(kind, 4, &mut rng, &mut doc);
            let name = field.split(' ').next().unwrap();
            assert!(doc.starts_with(&format!("{{\"{name}\":")), "{doc}");
            assert!(kind_read(kind, 4).contains("items"));
        }
        assert!(kind_schema("empty", 4).is_none());
        assert_eq!(
            kind_read("hnsw", 3),
            "get items near v [0.1,0.1,0.1] limit 1"
        );
    }

    /// The image a reading runs in is the scripts' (`ENV_ALPINE`), which
    /// the pre-flight checks is on the machine.
    #[test]
    fn alpine_is_the_one_the_preflight_checks() {
        let env = include_str!("../../ycsb/env-check.sh");
        assert!(env.contains(&format!("\nENV_ALPINE={ALPINE}\n")));
    }
}
