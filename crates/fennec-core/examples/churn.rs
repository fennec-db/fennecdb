//! A vector collection written over, and what its graph's tombstones cost:
//! `cargo run --release -p fennec-core --example churn -- [ROWS] [UPDATES] [DIM] [rebuild|none] [RATE] [LOOK_MS] [QUERIES] [LATENT]`
//!
//! ROWS documents of a DIM vector under HNSW -- 20 000 x 16 by default, the
//! P6 soak's `docs`, whose 20 000 rows carried 490 000 tombstones by its
//! fifth hour -- then UPDATES `put`s (500 000), each giving a row a new
//! vector, a row at a time in turn. Past LATENT (16) dimensions a vector is
//! LATENT hashed numbers spanning DIM ([`Space`]), as an embedding's
//! neighbours live in fewer dimensions than it has; at LATENT or fewer it
//! is DIM hashed numbers. With `rebuild` a thread beside the writer looks
//! every LOOK_MS (5 000, a server's keeper's pace) and runs
//! `Database::rebuild_worn` where one is due, as the keeper does, timing
//! each rebuild and its holds of the lock; with `none` nothing rebuilds, as
//! before it. The writer puts RATE updates a second (0: as fast as it can).
//! A rebuild that keeps the graph as it stood -- the writer outran it --
//! ends the run, exit status 3, its rows up to there standing. Said at the
//! end, and at the most during the run: the graph's nodes and tombstones,
//! its heap (`graph_bytes` and `arena_bytes`) and its record's length
//! (`serialize_graph`) -- never rebuilt, a graph only grows, and its record
//! is measured at the end alone: at 768 dimensions it reaches about 1.6 GB,
//! each tombstone's vector in it, allocated whole at each look beside the
//! arena and the documents' versions an in-memory store keeps; and of each
//! rebuild, the most the heap grew by while it ran -- the old graph, the
//! vectors copied out of the documents and the new graph held at once --
//! counted by the allocator below on every thread but the writer's, whose
//! writes grow the old graph and the store meanwhile.
//!
//! And what they cost a query: freshly loaded, at each look and at the end,
//! a row (a line starting `|`, a Markdown table's) of the updates done, the
//! tombstones' share of the nodes, the nodes, the heap, the recall@10 of
//! QUERIES (200) unfiltered `near ... limit 10` against the same queries
//! `exact`, and `near`'s p50 and p99 over them, each asked as a server
//! reads (`Database::query` under the read lock). The queries are drawn as
//! the rows are, by the same hash at a generation no update reaches, so
//! every run asks the same ones; a graph that answers under 0.9 of them
//! freshly loaded ends the run, exit status 2. A look stops the writer
//! between two puts for its sample: the sample reads one state of the
//! database, which the bench holds to (no update lands meanwhile, and every
//! `near` answers as many rows as its `exact`), and the time the writer
//! stood is left out of its rate, its pace and its slowest put.

use fennec_core::prelude::*;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::{Duration, Instant};

struct Counting;

/// The bytes the threads but the writer's allocated and did not free, and
/// the most of them since [`PEAK`] was last set.
static BESIDE: AtomicIsize = AtomicIsize::new(0);
static PEAK: AtomicIsize = AtomicIsize::new(0);

thread_local! {
    /// Whether this thread is the writer, left out of [`BESIDE`].
    static WRITER: Cell<bool> = const { Cell::new(false) };
}

fn counted() -> bool {
    !WRITER.try_with(Cell::get).unwrap_or(false)
}

fn grew(by: usize) {
    if counted() {
        let now = BESIDE.fetch_add(by as isize, Ordering::Relaxed) + by as isize;
        PEAK.fetch_max(now, Ordering::Relaxed);
    }
}

fn shrank(by: usize) {
    if counted() {
        BESIDE.fetch_sub(by as isize, Ordering::Relaxed);
    }
}

// SAFETY: each call is handed on to `System` with the arguments it was given,
// so every block is `System`'s and `GlobalAlloc`'s contract holds as `System`
// keeps it; the counting beside is atomics and a thread-local `Cell`,
// allocating nothing.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        // SAFETY: `l` is this call's layout, of a nonzero size as
        // `GlobalAlloc::alloc`'s caller guarantees.
        let p = unsafe { System.alloc(l) };
        if !p.is_null() {
            grew(l.size());
        }
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        // SAFETY: `p` is `System`'s, made with `l` -- `alloc` and `realloc`
        // hand on nothing else -- as `GlobalAlloc::dealloc`'s caller
        // guarantees.
        unsafe { System.dealloc(p, l) };
        shrank(l.size());
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, new: usize) -> *mut u8 {
        // SAFETY: `p` is `System`'s with layout `l`, as for `dealloc`, and
        // `new` is nonzero and fits `isize` once rounded to `l.align()`, as
        // `GlobalAlloc::realloc`'s caller guarantees.
        let q = unsafe { System.realloc(p, l, new) };
        if !q.is_null() {
            grew(new);
            shrank(l.size());
        }
        q
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// `dim` numbers in [-1, 1), a hash of `id` and `gen`.
fn hashed(id: u64, gen: u64, dim: usize) -> Vec<f32> {
    let mut x = id.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ gen.wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
    (0..dim)
        .map(|_| {
            x ^= x >> 33;
            x = x.wrapping_mul(0xFF51_AFD7_ED55_8CCD);
            x ^= x >> 33;
            (x >> 40) as f32 / (1u64 << 24) as f32 * 2.0 - 1.0
        })
        .collect()
}

/// The rows' space: DIM dimensions spanned by LATENT of them. Numbers
/// hashed uniformly at 128 or 768 dimensions are as far from each other as
/// from their nearest: a graph freshly loaded with 20 000 of them answered
/// 0.645 of `exact`'s rows at 128 and 0.285 at 768, rows that would measure
/// how hard the data is and not what tombstones cost. An embedding's
/// neighbours live in far fewer dimensions than it has, so a row is LATENT
/// hashed numbers taken through a fixed DIM x LATENT matrix of hashed ones:
/// each distance still reads DIM dimensions, and freshly loaded the graph
/// answers as it does LATENT's.
struct Space {
    dim: usize,
    /// LATENT rows of DIM, empty where DIM is at most LATENT: a row is then
    /// its hash, as before the matrix.
    basis: Vec<Vec<f32>>,
}

impl Space {
    fn new(dim: usize, latent: usize) -> Space {
        // At a generation no row or query hashes at: `1 + n / rows` for the
        // rows, `u64::MAX` for the queries.
        let basis = if dim > latent {
            (0..latent as u64)
                .map(|j| hashed(j, u64::MAX - 1, dim))
                .collect()
        } else {
            Vec::new()
        };
        Space { dim, basis }
    }

    /// A row's vector, the `gen`th written.
    fn vector(&self, id: u64, gen: u64) -> Vec<f32> {
        if self.basis.is_empty() {
            return hashed(id, gen, self.dim);
        }
        let z = hashed(id, gen, self.basis.len());
        let mut v = vec![0.0f32; self.dim];
        for (zj, b) in z.iter().zip(&self.basis) {
            for (vk, bk) in v.iter_mut().zip(b) {
                *vk += zj * bk;
            }
        }
        v
    }
}

/// The least recall@10 a freshly loaded graph is held to: under it, the
/// rows would measure how hard the data is, not what tombstones cost, and
/// the run ends before its first update.
const LOADED_RECALL: f64 = 0.9;

fn put(id: u64, v: Vec<f32>) -> Statement {
    Statement::Put {
        collection: "docs".into(),
        docs: vec![vec![
            ("id".into(), Expr::Lit(Value::Int(id as i64))),
            ("v".into(), Expr::Lit(Value::Vector(v))),
        ]],
        docs_param: None,
        insert: false,
        if_absent: false,
        else_set: None,
        require: None,
        pick: None,
    }
}

/// A query of the sample: `near` on the rows' field, `limit 10`, walked or
/// `exact`.
fn near(q: &[f32], exact: bool) -> Statement {
    Statement::Select(Select {
        collection: "docs".into(),
        project: Some(vec!["id".into()]),
        near: Some(Near {
            field: "v".into(),
            vector: Expr::Lit(Value::Vector(q.to_vec())),
            ef: None,
            exact,
            metric: None,
        }),
        limit: Some(Count::N(10)),
        ..Default::default()
    })
}

/// The graph as it stands: nodes, tombstones, heap bytes, record bytes.
#[derive(Clone, Copy, Default)]
struct Graph {
    nodes: usize,
    dead: usize,
    heap: usize,
    record: usize,
}

fn graph(db: &Database, record: bool) -> Graph {
    let ix = &db.collection("docs").expect("docs").vectors["v"];
    Graph {
        nodes: ix.nodes(),
        dead: ix.dead(),
        heap: ix.graph_bytes() + ix.arena_bytes(),
        record: if record {
            ix.serialize_graph().len()
        } else {
            0
        },
    }
}

fn said(g: Graph) -> String {
    format!(
        "{} nodes ({} tombstones), heap {:.1} MB, record {:.1} MB",
        g.nodes,
        g.dead,
        g.heap as f64 / 1e6,
        g.record as f64 / 1e6
    )
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1e3
}

/// What a look found: the graph, and its sample's recall@10 and `near`'s
/// p50 and p99 in milliseconds (none where it asked no query).
struct Look {
    updates: u64,
    graph: Graph,
    sample: Option<(f64, f64, f64)>,
}

/// The value `p` of the way up `sorted`, by nearest rank: p99 of 200 is
/// the 198th.
fn rank(sorted: &[f64], p: f64) -> f64 {
    let at = (p * sorted.len() as f64).ceil() as usize;
    sorted[at.clamp(1, sorted.len()) - 1]
}

fn ids(r: &Response) -> Vec<DocId> {
    r.rows().expect("rows").rows.iter().map(|r| r.id).collect()
}

/// The look at `db` after `updates`: its graph, its record's length with
/// it where `record`, and the sample -- every `near` first, timed, then every `exact`, so
/// that no walk is timed in a cache a scan of every vector just went
/// through.
fn look(db: &Database, updates: u64, asks: &[(Statement, Statement)], record: bool) -> Look {
    let graph = graph(db, record);
    if asks.is_empty() {
        return Look {
            updates,
            graph,
            sample: None,
        };
    }
    let mut took = Vec::with_capacity(asks.len());
    let mut walked = Vec::with_capacity(asks.len());
    for (near, _) in asks {
        let t = Instant::now();
        let r = db.query(near, &[]).expect("near");
        took.push(ms(t.elapsed()));
        walked.push(ids(&r));
    }
    let (mut hits, mut of) = (0, 0);
    for ((_, exact), walked) in asks.iter().zip(&walked) {
        let truth = ids(&db.query(exact, &[]).expect("exact"));
        // A walk the tombstones cut short is walked again wider, or
        // searched exactly (`past_tombstones`): a `limit 10` answers 10.
        assert_eq!(
            walked.len(),
            truth.len(),
            "near answered {} rows after {updates} updates, exact {}",
            walked.len(),
            truth.len()
        );
        hits += walked.iter().filter(|id| truth.contains(id)).count();
        of += truth.len();
    }
    took.sort_by(f64::total_cmp);
    Look {
        updates,
        graph,
        sample: Some((
            hits as f64 / of.max(1) as f64,
            rank(&took, 0.50),
            rank(&took, 0.99),
        )),
    }
}

const HEAD: &str =
    "| updates | tombstones | nodes | heap MB | recall@10 | near p50 ms | near p99 ms |\n\
                    |--:|--:|--:|--:|--:|--:|--:|";

fn row(l: &Look) {
    let g = l.graph;
    let share = g.dead as f64 / g.nodes.max(1) as f64 * 100.0;
    let sample = match l.sample {
        Some((recall, p50, p99)) => format!("{recall:.3} | {p50:.3} | {p99:.3}"),
        None => "- | - | -".into(),
    };
    println!(
        "| {} | {share:.1}% | {} | {:.1} | {sample} |",
        l.updates,
        g.nodes,
        g.heap as f64 / 1e6
    );
}

/// Held by the keeper: a panic of its -- a look's check failing -- ends
/// the run, which would otherwise wait for the writer the look stood.
struct EndsTheRun;

impl Drop for EndsTheRun {
    fn drop(&mut self) {
        if std::thread::panicking() {
            std::process::exit(101);
        }
    }
}

/// Where the writer is, as the looks see it.
#[derive(Clone, Copy, PartialEq)]
enum Turn {
    Writing,
    Asked,
    Stopped,
    Done,
}

/// A look's stop of the writer between two puts: [`Pause::stop`] and
/// [`Pause::go`] are the keeper's, [`Pause::between`] and [`Pause::done`]
/// the writer's.
struct Pause {
    /// Whether a look waits, read by the writer at each put without the
    /// mutex.
    asked: AtomicBool,
    turn: Mutex<Turn>,
    moved: Condvar,
}

impl Pause {
    fn new() -> Pause {
        Pause {
            asked: AtomicBool::new(false),
            turn: Mutex::new(Turn::Writing),
            moved: Condvar::new(),
        }
    }

    /// Stops the writer, waiting till it stands: false once it has put
    /// every update.
    fn stop(&self) -> bool {
        let mut t = self.turn.lock().expect("turn");
        if *t == Turn::Done {
            return false;
        }
        *t = Turn::Asked;
        self.asked.store(true, Ordering::Release);
        while *t == Turn::Asked {
            t = self.moved.wait(t).expect("turn");
        }
        *t == Turn::Stopped
    }

    /// Lets the writer a [`Pause::stop`] stood go on.
    fn go(&self) {
        let mut t = self.turn.lock().expect("turn");
        self.asked.store(false, Ordering::Release);
        if *t == Turn::Stopped {
            *t = Turn::Writing;
        }
        self.moved.notify_all();
    }

    /// Stands while a look asks it to: the time it stood.
    fn between(&self) -> Duration {
        if !self.asked.load(Ordering::Acquire) {
            return Duration::ZERO;
        }
        let from = Instant::now();
        let mut t = self.turn.lock().expect("turn");
        if *t == Turn::Asked {
            *t = Turn::Stopped;
            self.moved.notify_all();
            while *t == Turn::Stopped {
                t = self.moved.wait(t).expect("turn");
            }
        }
        from.elapsed()
    }

    /// Every update put: a look waiting for the writer, or after, stops none.
    fn done(&self) {
        *self.turn.lock().expect("turn") = Turn::Done;
        self.moved.notify_all();
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let arg = |i: usize, or: u64| args.get(i).and_then(|v| v.parse().ok()).unwrap_or(or);
    let rows = arg(1, 20_000);
    let updates = arg(2, 500_000);
    let dim = arg(3, 16) as usize;
    let rebuild = args.get(4).is_none_or(|m| m != "none");
    let rate = arg(5, 0);
    let every = Duration::from_millis(arg(6, 5_000));
    let queries = arg(7, 200);
    let latent = arg(8, 16) as usize;
    let space = Space::new(dim, latent);
    // At a generation no update reaches (`1 + n / rows`): the rows'
    // distribution, none of their vectors.
    let asks: Arc<Vec<(Statement, Statement)>> = Arc::new(
        (0..queries)
            .map(|q| {
                let v = space.vector(q, u64::MAX);
                (near(&v, false), near(&v, true))
            })
            .collect(),
    );

    let mut db = Database::new();
    db.execute(
        &fennec_ql::parse_one(&format!(
            "create collection docs (v vector<{dim}> @hnsw(cosine))"
        ))
        .expect("create"),
    )
    .expect("create");
    for id in 1..=rows {
        db.execute(&put(id, space.vector(id, 0))).expect("put");
    }
    println!(
        "{rows} x {dim} ({}), {updates} updates, {} at {}",
        match space.basis.len() {
            0 => "hashed".to_string(),
            n => format!("spanned by {n}"),
        },
        if rebuild { "rebuilt" } else { "never rebuilt" },
        match rate {
            0 => "full speed".to_string(),
            r => format!("{r} a second"),
        }
    );
    let loaded = look(&db, 0, &asks, true);
    println!("loaded: {}", said(loaded.graph));
    println!("{HEAD}");
    row(&loaded);
    if let Some((recall, ..)) = loaded.sample {
        if recall < LOADED_RECALL {
            println!(
                "freshly loaded, recall@10 is {recall:.3}, under {LOADED_RECALL}: the rows would \
                 measure how hard the data is, not what tombstones cost (a lower LATENT)"
            );
            std::process::exit(2);
        }
    }
    let db = Arc::new(RwLock::new(db));
    let pause = Arc::new(Pause::new());
    let wrote = Arc::new(AtomicU64::new(0));
    // Set by the keeper once a rebuild kept the graph as it stood: the
    // writer stops at its next put.
    let behind = Arc::new(AtomicBool::new(false));
    // The keeper beside the writer, the most the graph held at a look, and
    // the time the looks stood the writer for their samples.
    let rebuilds = Arc::new(Mutex::new(Vec::new()));
    let most = Arc::new(Mutex::new(Graph::default()));
    let sampled = Arc::new(Mutex::new((0usize, Duration::ZERO)));
    let keeper = {
        let (db, pause, wrote, behind, asks, rebuilds, most, sampled) = (
            Arc::clone(&db),
            Arc::clone(&pause),
            Arc::clone(&wrote),
            Arc::clone(&behind),
            Arc::clone(&asks),
            Arc::clone(&rebuilds),
            Arc::clone(&most),
            Arc::clone(&sampled),
        );
        std::thread::spawn(move || {
            let _ends = EndsTheRun;
            loop {
                std::thread::sleep(every);
                if !pause.stop() {
                    break;
                }
                let t = Instant::now();
                let at = wrote.load(Ordering::Relaxed);
                let seen = look(&db.read().expect("lock"), at, &asks, rebuild);
                assert_eq!(
                    wrote.load(Ordering::Relaxed),
                    at,
                    "an update landed while a look sampled"
                );
                pause.go();
                {
                    let mut s = sampled.lock().expect("sampled");
                    s.0 += 1;
                    s.1 += t.elapsed();
                }
                row(&seen);
                let now = seen.graph;
                {
                    let mut m = most.lock().expect("most");
                    if now.nodes > m.nodes {
                        *m = now;
                    }
                }
                if rebuild {
                    let t = Instant::now();
                    let began = BESIDE.load(Ordering::Relaxed);
                    PEAK.store(began, Ordering::Relaxed);
                    if let Some((r, holds)) = Database::rebuild_worn(&db) {
                        let took = t.elapsed();
                        let peak = PEAK.load(Ordering::Relaxed) - began;
                        let r = r.expect("rebuilt");
                        let after = graph(&db.read().expect("lock"), false);
                        let kept: String = holds.kept.iter().map(|k| format!("; {k}")).collect();
                        let held = ms(holds.longest());
                        println!(
                        "  {r:?} in {:.0} ms, the lock held {held:.2} ms at most ({holds}){kept}",
                        ms(took)
                    );
                        println!(
                        "    the heap {:.1} MB over its start at the most, the graph before {:.1} MB",
                        peak as f64 / 1e6,
                        now.heap as f64 / 1e6
                    );
                        println!("    now {}", said(after));
                        // Kept, the graph is put off for as many writes as
                        // its tombstones (`worn_due`) and grows as one never
                        // rebuilt -- at 768 dimensions and 2 000 a second,
                        // to 119 511 nodes from 20 000 rows, its record
                        // 314 MB at each look -- so the rows after it would
                        // be no rebuilt graph's: the run ends here.
                        let fell = !holds.kept.is_empty();
                        rebuilds.lock().expect("rebuilds").push((took, holds));
                        if fell {
                            behind.store(true, Ordering::Relaxed);
                            break;
                        }
                    }
                }
            }
        })
    };
    let t0 = Instant::now();
    let mut stood = Duration::ZERO;
    let mut slowest = Duration::ZERO;
    WRITER.with(|w| w.set(true));
    for n in 0..updates {
        if behind.load(Ordering::Relaxed) {
            break;
        }
        stood += pause.between();
        let id = 1 + n % rows;
        let stmt = put(id, space.vector(id, 1 + n / rows));
        let t = Instant::now();
        db.write().expect("lock").execute(&stmt).expect("put");
        slowest = slowest.max(t.elapsed());
        wrote.store(n + 1, Ordering::Relaxed);
        if rate > 0 {
            let due = t0 + stood + Duration::from_secs_f64((n + 1) as f64 / rate as f64);
            if let Some(wait) = due.checked_duration_since(Instant::now()) {
                std::thread::sleep(wait);
            }
        }
        if (n + 1) % 100_000 == 0 {
            println!(
                "{} updates in {:.1} s: {}",
                n + 1,
                t0.elapsed().saturating_sub(stood).as_secs_f64(),
                said(graph(&db.read().expect("lock"), false))
            );
        }
    }
    let writing = t0.elapsed().saturating_sub(stood);
    pause.done();
    keeper.join().expect("keeper");
    let done = wrote.load(Ordering::Relaxed);
    let end = look(&db.read().expect("lock"), done, &asks, true);
    let most = *most.lock().expect("most");
    let rebuilds = rebuilds.lock().expect("rebuilds");
    let (looks, sampling) = *sampled.lock().expect("sampled");
    println!(
        "{done} updates in {:.1} s, the slowest {:.2} ms; {looks} looks stood the writer {:.2} s more, {:.2} s of it sampling",
        writing.as_secs_f64(),
        ms(slowest),
        stood.as_secs_f64(),
        sampling.as_secs_f64()
    );
    println!("at the end: {}", said(end.graph));
    row(&end);
    if rebuild {
        println!("at the most a look found: {}", said(most));
    }
    if !rebuilds.is_empty() {
        let mut took: Vec<f64> = rebuilds.iter().map(|(t, _)| ms(*t)).collect();
        let mut held: Vec<f64> = rebuilds.iter().map(|(_, h)| ms(h.longest())).collect();
        took.sort_by(f64::total_cmp);
        held.sort_by(f64::total_cmp);
        let kept = rebuilds.iter().filter(|(_, h)| !h.kept.is_empty()).count();
        println!(
            "{} rebuilds ({kept} kept a graph): each {:.0} ms p50, {:.0} max;",
            rebuilds.len(),
            took[took.len() / 2],
            took[took.len() - 1],
        );
        println!(
            "  the lock held {:.2} ms p50, {:.2} max",
            held[held.len() / 2],
            held[held.len() - 1]
        );
    }
    if behind.load(Ordering::Relaxed) {
        println!(
            "the keeper fell behind the writer at {rate} a second after {done} of {updates} \
             updates: a rebuild kept the graph as it stood, so the run ended (a lower RATE)"
        );
        std::process::exit(3);
    }
}
