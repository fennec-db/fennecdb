//! A seed's run, and what a divergence prints: the steps replayed from a
//! database just made, shrunk to the fewest that still diverge.

use super::draw::*;
use super::model::Model;
use super::world::*;
use std::cell::Cell;
use std::fmt::Write as _;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::time::{Duration, Instant};

// ------------------------------------------------------------ the runs

pub(crate) fn knob(name: &str, default: u64) -> u64 {
    match std::env::var(name) {
        Ok(v) => v
            .trim()
            .parse()
            .unwrap_or_else(|_| panic!("{name}={v}: not a number")),
        Err(_) => default,
    }
}

pub(crate) fn panic_text(p: &(dyn std::any::Any + Send)) -> String {
    match (p.downcast_ref::<&str>(), p.downcast_ref::<String>()) {
        (Some(s), _) => s.to_string(),
        (_, Some(s)) => s.clone(),
        _ => "a panic".to_string(),
    }
}

/// `steps` run from a database just made: where they diverged, a panic
/// among the ways.
pub(crate) fn replay(steps: &[Step]) -> Result<(), (usize, Halt)> {
    let at = Cell::new(0);
    let out = catch_unwind(AssertUnwindSafe(|| {
        let mut w = World::new();
        for (i, s) in steps.iter().enumerate() {
            at.set(i);
            w.step(s).map_err(|h| (i, h))?;
        }
        Ok(())
    }));
    out.unwrap_or_else(|p| {
        Err((
            at.get(),
            Halt::Diverged(Divergence {
                what: "panic",
                detail: panic_text(&*p),
            }),
        ))
    })
}

/// The fewest of `steps` that still diverge as `what` -- runs of them
/// taken out while it holds, then a block's statements one at a time --
/// as far as `budget` allows.
pub(crate) fn shrink(mut steps: Vec<Step>, what: &str, budget: Duration) -> Vec<Step> {
    let began = Instant::now();
    // Where a run diverges as `what`: everything after it goes too.
    let fails = |cand: &[Step]| match replay(cand) {
        Err((i, Halt::Diverged(d))) if d.what == what => Some(i),
        _ => None,
    };
    let mut chunk = (steps.len() / 2).max(1);
    loop {
        let mut i = 0;
        let mut shrank = false;
        while i < steps.len() {
            if began.elapsed() > budget {
                return steps;
            }
            let end = (i + chunk).min(steps.len());
            let mut cand: Vec<Step> = steps[..i].to_vec();
            cand.extend_from_slice(&steps[end..]);
            match fails(&cand) {
                Some(at) => {
                    cand.truncate(at + 1);
                    steps = cand;
                    shrank = true;
                }
                None => i = end,
            }
        }
        if chunk == 1 && !shrank {
            break;
        }
        if !shrank {
            chunk = (chunk / 2).max(1);
        }
    }
    let mut i = 0;
    while i < steps.len() {
        let len = match &steps[i] {
            Step::Block(sts) | Step::Begin(sts, _) => sts.len(),
            Step::Check(reads) => reads.len(),
            _ => 0,
        };
        let mut j = 0;
        let mut left = len;
        while j < left && left > 1 && began.elapsed() < budget {
            let mut cand = steps.clone();
            match &mut cand[i] {
                Step::Block(sts) | Step::Begin(sts, _) => {
                    sts.remove(j);
                }
                Step::Check(reads) => {
                    reads.remove(j);
                }
                _ => unreachable!(),
            }
            match fails(&cand) {
                Some(at) => {
                    cand.truncate(at + 1);
                    steps = cand;
                    left -= 1;
                }
                None => j += 1,
            }
        }
        i += 1;
    }
    steps
}

/// What a divergence prints: the seed and step that replay it whole, and
/// the steps shrunk.
pub(crate) fn report(seed: u64, graph: u64, steps: &[Step], d: &Divergence) -> String {
    let budget = Duration::from_secs(knob("FENNEC_MODEL_SHRINK_SECS", 120));
    let shrunk = shrink(steps.to_vec(), d.what, budget);
    let mut s = format!(
        "model: seed {seed} diverged at step {} ({}):\n  {}\n",
        steps.len() - 1,
        d.what,
        steps.last().map(Step::text).unwrap_or_default()
    );
    let _ = writeln!(s, "  {}", d.detail);
    // The build it ran in: every index, or none (`tests/features.rs`).
    let build = match cfg!(feature = "vector") {
        true => "--test model",
        false => "--no-default-features --features std-fs,language --test features",
    };
    // Built as the weekly run builds it: a release, with the checks a
    // debug build makes, whose panics -- an overflow, an assertion -- are
    // divergences a plain release passes over.
    let _ = writeln!(
        s,
        "  the whole run again: FENNEC_MODEL_SEED={seed} FENNEC_MODEL_OPS={} \
         FENNEC_MODEL_GRAPH={graph} CARGO_PROFILE_RELEASE_DEBUG_ASSERTIONS=true \
         CARGO_PROFILE_RELEASE_OVERFLOW_CHECKS=true cargo test -p fennec-core --release \
         {build} model::",
        steps.len()
    );
    let _ = writeln!(
        s,
        "  shrunk to {} of its {} steps, after the collections are made:",
        shrunk.len(),
        steps.len()
    );
    for coll in &Model::new().cs {
        let _ = writeln!(s, "    {}", create(coll));
    }
    for st in &shrunk {
        let _ = writeln!(s, "    {}", st.text());
    }
    if let Err((i, Halt::Diverged(d))) = replay(&shrunk) {
        let _ = writeln!(s, "  where step {i} diverges: {}", d.detail);
    }
    s
}

/// One seed's run of `n` steps, each drawn against the model as it stands,
/// a graph run's of `graph` vectors.
pub(crate) fn run_seed(seed: u64, n: usize, graph: u64) -> Result<(), String> {
    let mut r = Rng::seeded(seed);
    let mut steps: Vec<Step> = Vec::with_capacity(n);
    let at = Cell::new(0);
    let out = catch_unwind(AssertUnwindSafe(|| {
        let mut w = World::new();
        for i in 0..n {
            at.set(i);
            steps.push(step(&mut r, &w.m, graph));
            w.step(&steps[i]).map_err(|h| (i, h))?;
        }
        Ok(())
    }));
    let (i, halt) = match out {
        Ok(Ok(())) => return Ok(()),
        Ok(Err(e)) => e,
        Err(p) => (
            at.get(),
            Halt::Diverged(Divergence {
                what: "panic",
                detail: panic_text(&*p),
            }),
        ),
    };
    steps.truncate(i + 1);
    match halt {
        Halt::Unknown(why) => Err(format!(
            "model: seed {seed}, step {i}: the model cannot answer for a step the generator drew: \
             {why}\n  {}",
            steps.last().map(Step::text).unwrap_or_default()
        )),
        Halt::Diverged(d) => Err(report(seed, graph, &steps, &d)),
    }
}
