//! The engine held to a model of itself. A seeded generator -- xorshift64*,
//! as `num.rs`'s tests draw, no dependency -- makes random runs of what a
//! database meets: `put`, `insert`, `if absent` and upserts, `set` and
//! `del` picking their rows with `order` and `limit`, each with `require`
//! and `returning`; blocks that land, blocks that fail part way and blocks
//! rolled back; `alter`; `create index` and `drop index`; `compact` and
//! checkpoints; `@ttl` rows reaching their time as `Database::set_clock`
//! moves, and the sweep; the file opened again, and opened again after a
//! crash -- cut at a record boundary, a record torn, zeros after it or over
//! its last records. Every step is held to a model kept in `BTreeMap`s:
//! what the statement answered, what every row holds, the record it
//! appended and the change counter, and which rows a read finds -- every
//! index, `@hash`, `@sorted`, `@unique`, an index over several fields,
//! `@ttl`, `@text`, the graph -- over `f32`s, int8 and bit codes and
//! halves, and beside `@ttl` and `@unique` -- `@inverted` and `@geo`, held
//! to the plain scan of a twin field holding the same values, as
//! `tests/nan.rs` holds them, and to the model; `near` through the graph
//! and exactly, to a limit and over a filter's rows. Now and then a graph
//! run fills a collection of its own with `FENNEC_MODEL_GRAPH` vectors
//! (48), writes some again, searches each kind of graph and empties it,
//! in one block: the weekly run's 2 200 pass the 1 024 nodes past which a
//! batch links in parallel and the 2 048 a bit index codes from.
//!
//! `make test` runs 200 seeds of 1 000 steps, in the full build -- alone,
//! a binary of its own (`main.rs`) -- and in the one without the indexes
//! (`tests/features.rs`), and `.github/workflows/model.yml` 1 000 seeds of
//! 100 000 in both each week, seeds no run took before. A divergence is a
//! bug, the engine's -- fixed with a test of its own, beside the code's
//! others -- or the model's: never a step the generator stops drawing. A
//! write form or an index kind the engine gains is drawn here too. The
//! environment asks for more, or for one seed:
//!
//! ```text
//! FENNEC_MODEL_SEEDS=1000 FENNEC_MODEL_OPS=100000 cargo test -p fennec-core --release --test model
//! FENNEC_MODEL_SEED=17 FENNEC_MODEL_OPS=400 cargo test -p fennec-core --test model
//! ```
//!
//! `FENNEC_MODEL_FIRST` moves where the seeds start, `FENNEC_MODEL_THREADS`
//! says how many run at once, and `FENNEC_MODEL_PROGRESS=1` names each seed
//! as it starts and as it ends. A divergence prints its seed and step, the
//! command that runs it again as the weekly run built it, and the steps
//! shrunk to the fewest that still diverge the same way (within
//! `FENNEC_MODEL_SHRINK_SECS`, 120 by default), as FennecQL and the
//! operations around it. A run that passed appends its time to the file
//! `FENNEC_MODEL_TIMES` names, which CI's test job holds to a minute.
//!
//! Its files: `draw.rs`, the collections, the statements and the
//! generator, over fennec-core's public API alone -- nothing of the files
//! beside it, no `cfg!` -- so that a crate outside takes it by `#[path]`,
//! drawing against what it keeps (`draw::Known`, here the model);
//! `model.rs`, the model; `world.rs`, the database over a file in memory,
//! each step held to the model; `run.rs`, a seed's run, its shrink and its
//! report. The test is here, at the name `.github/workflows/model.yml` runs
//! it by (`model::the_engine`); `stands_alone` holds `draw.rs` to taking
//! nothing from its includer as it compiles, in every build.

mod draw;
// `model::model`: each file is named for what it holds, and this one holds
// the model.
#[allow(clippy::module_inception)]
mod model;
mod run;
mod world;

use run::{knob, run_seed};
use std::io::Write as _;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering as Atomic};
use std::sync::Mutex;
use std::time::Instant;

// A crate outside takes `draw.rs` by `#[path]`: a path into the files beside
// it would not be there, nor would fennec-core's dev-dependency, and a `cfg!`
// would read the features of that crate, not fennec-core's. Checked as this
// module compiles, so no run of the model changes.
const _: () = assert!(
    stands_alone(include_bytes!("draw.rs")),
    "draw.rs names `super::`, `crate::`, `fennec_ql` or a `cfg` outside a comment"
);

/// Whether `src` names none of `super::`, `crate::`, `fennec_ql`, `cfg!` or
/// `#[cfg` outside a `//` comment. A byte is looked at once, and a word
/// compared only from its first: comparing each word at each byte passed
/// rustc's bound on a constant's evaluation (`long_running_const_eval`).
const fn stands_alone(src: &[u8]) -> bool {
    let mut i = 0;
    let mut comment = false;
    while i < src.len() {
        let b = src[i];
        if b == b'\n' {
            comment = false;
        } else if !comment {
            if b == b'/' && at(src, i, b"//") {
                comment = true;
            } else if (b == b's' && at(src, i, b"super::"))
                || (b == b'c' && (at(src, i, b"crate::") || at(src, i, b"cfg!")))
                || (b == b'f' && at(src, i, b"fennec_ql"))
                || (b == b'#' && at(src, i, b"#[cfg"))
            {
                return false;
            }
        }
        i += 1;
    }
    true
}

/// Whether `src` holds `word` at `i`.
const fn at(src: &[u8], i: usize, word: &[u8]) -> bool {
    if i + word.len() > src.len() {
        return false;
    }
    let mut j = 0;
    while j < word.len() {
        if src[i + j] != word[j] {
            return false;
        }
        j += 1;
    }
    true
}

/// `FENNEC_MODEL_SEEDS` seeds from `FENNEC_MODEL_FIRST` -- or the one
/// `FENNEC_MODEL_SEED` names -- of `FENNEC_MODEL_OPS` steps each, a graph
/// run of `FENNEC_MODEL_GRAPH` vectors, run on `FENNEC_MODEL_THREADS`
/// threads, the first divergence shrunk and told.
#[test]
fn the_engine_answers_as_its_model() {
    fennec_ql::install();
    let ops = knob("FENNEC_MODEL_OPS", 1_000) as usize;
    // A few dozen, which `make test` builds a graph of in a blink; the
    // weekly run's 2 200 pass the 1 024 nodes past which a batch links in
    // parallel and the 2 048 a bit index learns its centres from.
    let graph = knob("FENNEC_MODEL_GRAPH", 48).max(1);
    let seeds: Vec<u64> = match std::env::var("FENNEC_MODEL_SEED") {
        Ok(s) => vec![s.trim().parse().expect("FENNEC_MODEL_SEED is a number")],
        Err(_) => {
            let first = knob("FENNEC_MODEL_FIRST", 0);
            (first..first + knob("FENNEC_MODEL_SEEDS", 200)).collect()
        }
    };
    let cores = std::thread::available_parallelism().map_or(1, |n| n.get()) as u64;
    let threads = knob("FENNEC_MODEL_THREADS", cores).clamp(1, seeds.len().max(1) as u64);
    let progress = knob("FENNEC_MODEL_PROGRESS", 0) == 1;
    let next = AtomicUsize::new(0);
    let done = AtomicUsize::new(0);
    let stop = AtomicBool::new(false);
    let failed: Mutex<Option<String>> = Mutex::new(None);
    let began = Instant::now();
    std::thread::scope(|s| {
        for _ in 0..threads {
            let work = || {
                while !stop.load(Atomic::Relaxed) {
                    let Some(&seed) = seeds.get(next.fetch_add(1, Atomic::Relaxed)) else {
                        break;
                    };
                    // Each seed named as it starts and as it ends: a job
                    // that hangs, or runs out of time, names the seeds it
                    // never finished.
                    let started = Instant::now();
                    if progress {
                        eprintln!(
                            "model: seed {seed} starts, {ops} steps, at {:.0} s",
                            began.elapsed().as_secs_f64()
                        );
                    }
                    if let Err(report) = run_seed(seed, ops, graph) {
                        stop.store(true, Atomic::Relaxed);
                        failed.lock().unwrap().get_or_insert(report);
                        break;
                    }
                    let n = done.fetch_add(1, Atomic::Relaxed) + 1;
                    if progress {
                        eprintln!(
                            "model: seed {seed} done in {:.1} s, {n} of {} seeds",
                            started.elapsed().as_secs_f64(),
                            seeds.len()
                        );
                    }
                }
            };
            std::thread::Builder::new()
                .stack_size(16 << 20)
                .spawn_scoped(s, work)
                .expect("a thread");
        }
    });
    if let Some(report) = failed.into_inner().unwrap() {
        panic!("{report}");
    }
    // The run's time, which CI's test job shows and holds to a minute: a
    // line appended to the file `FENNEC_MODEL_TIMES` names -- the build,
    // the seeds, the steps, the threads and the seconds.
    if let Ok(path) = std::env::var("FENNEC_MODEL_TIMES") {
        let build = match cfg!(feature = "vector") {
            true => "indexes",
            false => "scan",
        };
        let line = format!(
            "{build} {} {ops} {threads} {:.2}\n",
            seeds.len(),
            began.elapsed().as_secs_f64()
        );
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .and_then(|mut f| f.write_all(line.as_bytes()))
            .unwrap_or_else(|e| panic!("FENNEC_MODEL_TIMES={path}: {e}"));
    }
}
