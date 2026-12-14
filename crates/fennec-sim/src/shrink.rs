//! Shrinking (docs/design/simulation.md, section 3): a failing seed's plan
//! cut down to what its failure needs, in two stages, within
//! `SIM_SHRINK_SECS` (120 by default). First the plan: its entries deleted
//! in halves, then quarters, down to single ones, a candidate kept only if
//! it fails the same check. Then the network's choices: each fault that
//! happened turned off by an override, those kept that still fail. Each
//! candidate is a run of its own process, as every run is. The plan comes
//! out as text `make sim PLAN=<file>` replays, and for the sync subject as
//! a scenario skeleton for `integrations/sync-scenarios.json`, so the
//! browser's `FennecSync` meets the failure too.

use crate::plan::Plan;
use crate::run::{budget, num, one_args, pool, subject, Job, Ran};
use crate::Key;
use std::time::{Duration, Instant};

/// `fennec-sim shrink --seed K`: the seed run once; shrunk if it fails.
pub fn main(args: &[String]) -> Result<i32, String> {
    let subject = subject(args)?;
    let seed = num(args, "--seed", 1)?;
    let steps = num(args, "--steps", 3000)?;
    let r = once(Job {
        args: one_args(&subject, seed, steps, &["--check"]),
        stdin: None,
        budget: budget(steps),
    });
    if r.ok() {
        println!("seed {seed} passes: nothing to shrink");
        return Ok(0);
    }
    println!("seed {seed} fails ({}): {}", r.what, r.why);
    shrink_and_say(&subject, seed, steps, &r.what, r.until, Some(secs()));
    Ok(1)
}

fn secs() -> u64 {
    std::env::var("SIM_SHRINK_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(120)
}

fn once(job: Job) -> Ran {
    let mut got = None;
    pool(vec![job], 1, |_, r| got = Some(r));
    got.unwrap_or_default()
}

/// A run of `plan`, its file check on, as a process of its own.
fn ran(plan: &Plan, more: &[&str]) -> Ran {
    let mut more = more.to_vec();
    more.extend(["--check", "--plan", "-"]);
    once(Job {
        args: one_args(&plan.subject, plan.seed, 0, &more),
        stdin: Some(plan.text()),
        budget: budget(plan.entries.len() as u64 * 8),
    })
}

/// Shrinks the plan of `seed`, which failed `what` with its fault phase
/// ended at `until`, and says what is left: the plan, and the scenario
/// skeleton of its run.
pub fn shrink_and_say(
    subject: &str,
    seed: u64,
    steps: u64,
    what: &str,
    until: Option<u64>,
    secs_given: Option<u64>,
) {
    let budget_secs = secs_given.unwrap_or_else(secs);
    if budget_secs == 0 {
        return;
    }
    let Some(until) = until else {
        println!("  not shrunk: the run named no end of its fault phase");
        return;
    };
    let mut plan = crate::plan_of(subject, seed, steps);
    plan.until = Some(until);
    plan.entries.retain(|e| e.at <= until);
    let entries = plan.entries.len();
    let began = Instant::now();
    let deadline = began + Duration::from_secs(budget_secs);
    if ran(&plan, &[]).what != what {
        println!("  not shrunk: its plan replayed does not fail as `{what}`");
        return;
    }
    // Stage 1: the plan's entries.
    let mut chunk = (plan.entries.len() / 2).max(1);
    loop {
        let mut i = 0;
        while i < plan.entries.len() && Instant::now() < deadline {
            let mut c = plan.clone();
            c.entries.drain(i..(i + chunk).min(plan.entries.len()));
            match ran(&c, &[]).what == what {
                true => plan = c,
                false => i += chunk,
            }
        }
        if chunk == 1 || Instant::now() >= deadline {
            break;
        }
        chunk /= 2;
    }
    // Stage 2: the faults that still happened, each turned off where the
    // failure stays without it.
    let mut fired: Vec<Key> = Vec::new();
    for k in ran(&plan, &[])
        .fired
        .iter()
        .filter_map(|k| Key::parse(&k.split(' ').collect::<Vec<_>>()))
    {
        if !fired.contains(&k) {
            fired.push(k);
        }
    }
    let faults = fired.len();
    let mut chunk = (fired.len() / 2).max(1);
    while !fired.is_empty() && Instant::now() < deadline {
        let mut i = 0;
        while i < fired.len() && Instant::now() < deadline {
            let mut c = plan.clone();
            c.off.extend(&fired[i..(i + chunk).min(fired.len())]);
            match ran(&c, &[]).what == what {
                true => {
                    plan = c;
                    fired.drain(i..(i + chunk).min(fired.len()));
                }
                false => i += chunk,
            }
        }
        if chunk == 1 {
            break;
        }
        chunk /= 2;
    }
    let done = if Instant::now() < deadline {
        "shrunk"
    } else {
        "shrunk as far as SIM_SHRINK_SECS let it"
    };
    println!(
        "  {done} in {:.0} s: {} of its {entries} entries left, {} of its {faults} faults turned off; `make sim PLAN=<file>` replays it:",
        began.elapsed().as_secs_f64(),
        plan.entries.len(),
        plan.off.len()
    );
    for l in plan.text().lines() {
        println!("    {l}");
    }
    if subject == "sync" {
        if let Some(s) = ran(&plan, &["--skeleton"]).skeleton {
            println!("  its scenario skeleton, for integrations/sync-scenarios.json (crates/fennec-sim/CLAUDE.md):");
            println!("    {s}");
        }
    }
}
