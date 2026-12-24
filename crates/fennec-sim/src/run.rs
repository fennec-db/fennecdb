//! The runner (docs/design/simulation.md, section 5): `fennec-sim run`
//! starts itself once a run, two a seed, `--jobs` at a time; reads each
//! child's lines; kills one with no line for 5 s of real time, or past 50
//! times its expected time, as "blocked" (S-step-2's backstop for a wait no
//! seam lists); and compares each seed's two hashes, a difference failing
//! the seed as "not deterministic" with the first line where the two
//! traces part. A child, `fennec-sim one`, runs one seed on one thread and
//! prints its hash and verdict; nothing carries from one run to the next,
//! since every run is a process of its own.

use crate::oracle::{self, Outcome};
use crate::plan::Plan;
use crate::shrink;
use crate::{Ask, SUBJECTS};
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// No line from a child for this long is a blocked step.
const STEP: Duration = Duration::from_secs(5);
/// A run past this many times its expected time is blocked.
const SLOWER: u64 = 50;
/// Events a second a run is expected at, under the whole oracle on a
/// GitHub runner's core, with room: what a run's expected time is its
/// events over (section 5 measured 54 000 on a Mac with S-step-3).
const RATE: u64 = 20_000;
/// A child says how far it is this often, in events.
pub const PROGRESS: u64 = 1024;
/// So many progress lines at one simulated instant are a loop that never
/// lets the clock on, which no bound in simulated time meets.
const STILL: u32 = 64;

const USAGE: &str = "fennec-sim: a deterministic simulation (docs/design/simulation.md)
  run [--subject sync|follow|compare] [--first F] [--seeds N] [--steps S] [--jobs J] [--pinned FILE] [--plan FILE] [--progress]
      seeds F to F+N-1 and each pinned one, each run twice, a process a run
  one [--subject sync|follow|compare] --seed K [--steps S] [--check] [--trace] [--skeleton] [--plan FILE|-]
      one run, its trace with --trace; what `run` starts
  shrink [--subject sync|follow|compare] --seed K [--steps S]
      a failing seed's plan shrunk, within SIM_SHRINK_SECS (120)";

pub(crate) fn opt<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .map(String::as_str)
}

pub(crate) fn num(args: &[String], name: &str, default: u64) -> Result<u64, String> {
    match opt(args, name) {
        None => Ok(default),
        Some(v) => v
            .parse()
            .map_err(|_| format!("{name} takes a number, not `{v}`")),
    }
}

fn flag(args: &[String], name: &str) -> bool {
    args.iter().any(|a| a == name)
}

pub(crate) fn subject(args: &[String]) -> Result<String, String> {
    let s = opt(args, "--subject").unwrap_or("sync");
    match SUBJECTS.contains(&s) {
        true => Ok(s.to_string()),
        false => Err(format!("no subject `{s}`: {SUBJECTS:?}")),
    }
}

/// A plan read from a file, or from stdin for `-`.
fn read_plan(path: &str) -> Result<Plan, String> {
    let mut text = String::new();
    match path {
        "-" => std::io::stdin().read_to_string(&mut text).map(|_| ()),
        p => std::fs::read_to_string(p).map(|t| text = t),
    }
    .map_err(|e| format!("{path}: {e}"))?;
    Plan::parse(&text)
}

pub fn main(args: Vec<String>) -> i32 {
    let rest = args.get(1..).unwrap_or(&[]);
    let done = match args.first().map(String::as_str) {
        Some("run") => run(rest),
        Some("one") => one(rest),
        Some("shrink") => shrink::main(rest),
        _ => Err(USAGE.to_string()),
    };
    match done {
        Ok(code) => code,
        Err(e) => {
            eprintln!("{e}");
            2
        }
    }
}

thread_local! {
    static PANICKED: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// A child: one run on this thread, its lines on stdout.
fn one(args: &[String]) -> Result<i32, String> {
    // The engine's shares on one thread: what it would spread over others
    // gives the same answer by its own rule, and a thread is no run's.
    fennec_core::one_thread();
    let plan = opt(args, "--plan").map(read_plan).transpose()?;
    let mut ask = Ask {
        subject: subject(args)?,
        seed: num(args, "--seed", 1)?,
        steps: num(args, "--steps", 3000)?,
        check: flag(args, "--check"),
        trace: flag(args, "--trace"),
        plan,
        skeleton: flag(args, "--skeleton"),
    };
    if let Some(p) = &ask.plan {
        (ask.seed, ask.subject) = (p.seed, p.subject.clone());
    }
    // Where a panic was, which its payload does not say: kept by the hook
    // for the verdict's message.
    std::panic::set_hook(Box::new(|info| {
        let at = info
            .location()
            .map(|l| format!("{}:{}", l.file(), l.line()));
        PANICKED.with(|p| *p.borrow_mut() = at);
    }));
    let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| crate::run_one(&ask)));
    let out = match ran {
        Ok(o) => o,
        // S-step-1: a panic is a failure with its message, and what led
        // to it.
        Err(p) => {
            let m = p
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_default();
            let at = PANICKED.with(|p| p.borrow_mut().take()).unwrap_or_default();
            Outcome {
                hash: oracle::hash(),
                verdict: Some(oracle::Failure::new("panic", format!("{m}, at {at}"))),
                ..Outcome::default()
            }
        }
    };
    let mut o = std::io::stdout().lock();
    let failed = out.verdict.is_some();
    if failed {
        for l in oracle::tail() {
            let _ = writeln!(o, "tail {l}");
        }
        for k in &out.fired {
            let _ = writeln!(o, "fired {}", k.text());
        }
        let _ = writeln!(o, "faults {}", out.faults);
    }
    if let Some(u) = out.plan.until {
        let _ = writeln!(o, "until {u}");
    }
    for (name, h) in &out.disks {
        let _ = writeln!(o, "disk {name} {h:016x}");
    }
    if let Some(s) = &out.skeleton {
        let _ = writeln!(o, "skeleton {}", s.replace('\n', " "));
    }
    let (what, why) = match &out.verdict {
        Some(f) => (f.what.replace(' ', "-"), f.message.replace('\n', " | ")),
        None => ("ok".to_string(), String::new()),
    };
    let _ = writeln!(o, "why {why}");
    let _ = writeln!(
        o,
        "result {:016x} {what} events={} {} slowest={}",
        out.hash, out.events, out.stats, out.slowest
    );
    let _ = o.flush();
    Ok(i32::from(failed))
}

/// What a child said.
#[derive(Debug, Default, Clone)]
pub(crate) struct Ran {
    pub hash: Option<u64>,
    /// The check that failed it, `ok`, `blocked`, or `crashed`.
    pub what: String,
    pub why: String,
    pub line: String,
    pub tail: Vec<String>,
    pub fired: Vec<String>,
    pub faults: String,
    pub until: Option<u64>,
    pub skeleton: Option<String>,
    pub disks: Vec<String>,
    pub trace: Vec<String>,
    pub events: u64,
}

impl Ran {
    pub fn ok(&self) -> bool {
        self.what == "ok"
    }
}

/// A child to start: its arguments, what it is fed on stdin, and its
/// budget of real time.
pub(crate) struct Job {
    pub args: Vec<String>,
    pub stdin: Option<String>,
    pub budget: Duration,
}

/// What a run of `steps` events may take before it is blocked.
pub(crate) fn budget(steps: u64) -> Duration {
    // A run is its steps and its liveness phase, about as many again.
    let expected_ms = (steps.max(1000) * 2 + 4000) * 1000 / RATE;
    Duration::from_millis((expected_ms * SLOWER).max(10_000))
}

enum Said {
    Line(usize, String),
    End(usize),
}

/// Runs `jobs`, `parallel` at a time, each a process of its own, and
/// hands each one's result to `done` as it ends, by its place.
pub(crate) fn pool(jobs: Vec<Job>, parallel: usize, mut done: impl FnMut(usize, Ran)) {
    struct Running {
        child: std::process::Child,
        began: Instant,
        heard: Instant,
        budget: Duration,
        far: Far,
        ran: Ran,
        killed: Option<String>,
    }
    let exe = std::env::current_exe().expect("the runner knows its own binary");
    let (tx, rx) = mpsc::channel();
    let mut running: Vec<Option<Running>> = (0..jobs.len()).map(|_| None).collect();
    let (mut next, mut live) = (0, 0);
    let mut jobs: Vec<Option<Job>> = jobs.into_iter().map(Some).collect();
    while next < jobs.len() || live > 0 {
        while live < parallel.max(1) && next < jobs.len() {
            let job = jobs[next].take().expect("each job starts once");
            let mut child = Command::new(&exe)
                .args(&job.args)
                .stdin(if job.stdin.is_some() {
                    Stdio::piped()
                } else {
                    Stdio::null()
                })
                .stdout(Stdio::piped())
                // The server's own log lines (a compact's, a schema
                // change's): a run's verdict, a panic's message among it,
                // is on stdout.
                .stderr(Stdio::null())
                .spawn()
                .expect("the runner starts a run");
            if let (Some(text), Some(mut w)) = (job.stdin, child.stdin.take()) {
                let _ = w.write_all(text.as_bytes());
            }
            let out = child.stdout.take().expect("piped");
            let tx = tx.clone();
            let at = next;
            std::thread::spawn(move || {
                for line in BufReader::new(out).lines().map_while(Result::ok) {
                    if tx.send(Said::Line(at, line)).is_err() {
                        return;
                    }
                }
                let _ = tx.send(Said::End(at));
            });
            let now = Instant::now();
            running[next] = Some(Running {
                child,
                began: now,
                heard: now,
                budget: job.budget,
                far: Far::default(),
                ran: Ran::default(),
                killed: None,
            });
            next += 1;
            live += 1;
        }
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(Said::Line(at, line)) => {
                if let Some(r) = running[at].as_mut() {
                    r.heard = Instant::now();
                    r.far.said(&line);
                    take_line(&mut r.ran, line);
                }
            }
            Ok(Said::End(at)) => {
                if let Some(mut r) = running[at].take() {
                    let status = r.child.wait();
                    live -= 1;
                    if let Some(why) = r.killed {
                        r.ran.what = "blocked".into();
                        r.ran.why = why;
                        r.ran.hash = None;
                    } else if r.ran.hash.is_none() {
                        r.ran.what = "crashed".into();
                        r.ran.why = format!("the run ended with no verdict: {status:?}");
                    }
                    done(at, r.ran);
                }
            }
            Err(_) => {}
        }
        // The watchdog.
        for r in running.iter_mut().flatten() {
            if r.killed.is_some() {
                continue;
            }
            let last = r.ran.line.clone();
            let why = if r.heard.elapsed() > STEP {
                Some(format!(
                    "no line for {} s of real time, the last: {last}",
                    STEP.as_secs()
                ))
            } else {
                r.far.blocked(r.began.elapsed(), r.budget, &last)
            };
            if let Some(why) = why {
                let _ = r.child.kill();
                r.killed = Some(why);
            }
        }
    }
}

/// How far a run says it is, by its `progress <events> <simulated ms>`
/// lines.
#[derive(Default)]
struct Far {
    events: u64,
    now: u64,
    still: u32,
}

impl Far {
    fn said(&mut self, line: &str) {
        let mut w = line.split(' ');
        if w.next() != Some("progress") {
            return;
        }
        let mut n = || w.next().and_then(|n| n.parse().ok());
        if let (Some(events), Some(now)) = (n(), n()) {
            self.still = if now == self.now { self.still + 1 } else { 0 };
            (self.events, self.now) = (events, now);
        }
    }

    /// Why the run is blocked, `elapsed` into it, or `None`. What it may
    /// take is `budget`, or 50 times what the events it said it ran are
    /// expected at, whichever is more: a run settles by the simulated clock
    /// (48 hours of it, S-end-1), in as many events as that takes, and a
    /// seed whose caller is held to few requests a second takes 261 097
    /// where its 6 000 steps were expected to take 16 000. Held to its
    /// steps alone, 27 seeds of the first weekly run failed as blocked, each
    /// of which settles (run 50471825659).
    fn blocked(&self, elapsed: Duration, budget: Duration, last: &str) -> Option<String> {
        if self.still >= STILL {
            return Some(format!(
                "{} events at one simulated instant, the last line: {last}",
                u64::from(self.still) * PROGRESS
            ));
        }
        let may = budget.max(Duration::from_millis(self.events * SLOWER * 1000 / RATE));
        (elapsed > may).then(|| {
            format!(
                "past {} s, {SLOWER} times its expected time, the last line: {last}",
                may.as_secs()
            )
        })
    }
}

fn take_line(r: &mut Ran, line: String) {
    let (word, rest) = line.split_once(' ').unwrap_or((line.as_str(), ""));
    match word {
        "progress" => {}
        "tail" => r.tail.push(rest.to_string()),
        "fired" => r.fired.push(rest.to_string()),
        "faults" => r.faults = rest.to_string(),
        "until" => r.until = rest.parse().ok(),
        "skeleton" => r.skeleton = Some(rest.to_string()),
        "disk" => r.disks.push(rest.to_string()),
        "trace" => r.trace.push(rest.to_string()),
        "why" => r.why = rest.to_string(),
        "result" => {
            let mut w = rest.split(' ');
            r.hash = w.next().and_then(|h| u64::from_str_radix(h, 16).ok());
            r.what = w.next().unwrap_or("").to_string();
            r.events = w
                .next()
                .and_then(|e| e.strip_prefix("events="))
                .and_then(|e| e.parse().ok())
                .unwrap_or(0);
        }
        _ => {}
    }
    r.line = line;
}

/// The arguments of a child running `seed`.
pub(crate) fn one_args(subject: &str, seed: u64, steps: u64, more: &[&str]) -> Vec<String> {
    let mut a: Vec<String> = [
        "one",
        "--subject",
        subject,
        "--seed",
        &seed.to_string(),
        "--steps",
        &steps.to_string(),
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    a.extend(more.iter().map(|s| s.to_string()));
    a
}

/// What a seed is: its number and its events, or a plan.
#[derive(Clone)]
struct Seed {
    seed: u64,
    steps: u64,
    plan: Option<Plan>,
    pinned: Option<String>,
}

impl Seed {
    fn job(&self, subject: &str, more: &[&str]) -> Job {
        let mut more = more.to_vec();
        if self.plan.is_some() {
            more.extend(["--plan", "-"]);
        }
        Job {
            args: one_args(subject, self.seed, self.steps, &more),
            stdin: self.plan.as_ref().map(Plan::text),
            budget: budget(self.steps),
        }
    }
    /// The command that runs it again, with every line kept: of its
    /// subject, which `make sim` takes as sync where none is named -- a
    /// plan names its own.
    fn replay(&self, subject: &str) -> String {
        match &self.plan {
            Some(_) => "make sim PLAN=<the plan> TRACE=1".into(),
            None => format!(
                "make sim SEED={} STEPS={} SUBJECT={subject} TRACE=1",
                self.seed, self.steps
            ),
        }
    }

    /// How its verdict names it: its subject first, as `make sim` runs
    /// every subject's seeds one after another, and the weekly run reruns
    /// a failing one's of its own subject (`sim.yml`).
    fn named(&self, subject: &str) -> String {
        match &self.pinned {
            Some(why) => format!("{subject} seed {} (pinned: {why})", self.seed),
            None => format!("{subject} seed {}", self.seed),
        }
    }
}

/// The seeds a file pins: `<seed> <steps> <why>`, a line each.
fn pinned(path: &str) -> Result<Vec<Seed>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    let mut out = Vec::new();
    for line in text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
    {
        let mut w = line.splitn(3, ' ');
        let bad = || format!("{path}: `{line}` is no `<seed> <steps> <why>`");
        let seed = w.next().and_then(|s| s.parse().ok()).ok_or_else(bad)?;
        let steps = w.next().and_then(|s| s.parse().ok()).ok_or_else(bad)?;
        out.push(Seed {
            seed,
            steps,
            plan: None,
            pinned: Some(w.next().unwrap_or("").to_string()),
        });
    }
    Ok(out)
}

/// `fennec-sim run`: every seed twice, a process a run.
fn run(args: &[String]) -> Result<i32, String> {
    let subject = subject(args)?;
    let first = num(args, "--first", 1)?;
    let count = num(args, "--seeds", 1)?;
    let steps = num(args, "--steps", 3000)?;
    let jobs = num(args, "--jobs", 1)? as usize;
    let progress = flag(args, "--progress");
    let mut seeds: Vec<Seed> = match opt(args, "--plan") {
        Some(p) => {
            let plan = read_plan(p)?;
            vec![Seed {
                seed: plan.seed,
                steps,
                plan: Some(plan),
                pinned: None,
            }]
        }
        None => (first..first.saturating_add(count))
            .map(|seed| Seed {
                seed,
                steps,
                plan: None,
                pinned: None,
            })
            .collect(),
    };
    if let Some(p) = opt(args, "--pinned") {
        seeds.extend(pinned(p)?);
    }
    let mut runs = Vec::new();
    for s in &seeds {
        // The first run makes the dearest check; the second is there for
        // the hash, and the check changes nothing its trace sees.
        runs.push(s.job(&subject, &["--check"]));
        runs.push(s.job(&subject, &[]));
    }
    let began = Instant::now();
    let mut halves: Vec<Option<Ran>> = vec![None; runs.len()];
    let (mut failed, mut nondet, mut events) = (Vec::new(), 0, 0u64);
    let mut slowest = (0.0f64, String::new());
    let mut verdicts: Vec<(usize, Ran, Ran)> = Vec::new();
    pool(runs, jobs, |at, ran| {
        events += ran.events;
        if let Some(s) = ran.line.split(" slowest=").nth(1) {
            let ms = s
                .rsplit(':')
                .next()
                .and_then(|m| m.trim_end_matches("ms").parse::<f64>().ok())
                .unwrap_or(0.0);
            if ms > slowest.0 {
                slowest = (ms, s.to_string());
            }
        }
        halves[at] = Some(ran);
        let pair = at - at % 2;
        if progress && at % 2 == 0 {
            println!("{subject} seed {} ran once", seeds[pair / 2].seed);
        }
        if let (Some(a), Some(b)) = (&halves[pair], &halves[pair + 1]) {
            verdicts.push((pair / 2, a.clone(), b.clone()));
            halves[pair] = None;
            halves[pair + 1] = None;
        }
    });
    verdicts.sort_by_key(|v| v.0);
    for (i, a, b) in verdicts {
        let s = &seeds[i];
        let name = s.named(&subject);
        if progress {
            println!("{name}: {} / {}", a.what, b.what);
        }
        match judge(&a, &b) {
            Judged::Passed => {}
            Judged::NotDeterministic => {
                nondet += 1;
                println!(
                    "{name}: NOT DETERMINISTIC: {} {:?} then {} {:?}",
                    a.what, a.hash, b.what, b.hash
                );
                where_they_part(&subject, s);
                failed.push(s.seed);
            }
            Judged::Failed { first, how } => {
                let bad = if first { &a } else { &b };
                println!("{name}: FAILED ({}) {how}: {}", bad.what, bad.why);
                report(&subject, s, bad);
                failed.push(s.seed);
            }
        }
    }
    let secs = began.elapsed().as_secs_f64();
    println!(
        "fennec-sim {subject}: {} seeds of {steps} events, each run twice: {} failed, {nondet} not deterministic; {events} events in {secs:.1} s, {:.0} events/s on {jobs} jobs; the slowest step {}",
        seeds.len(),
        failed.len(),
        events as f64 / secs.max(1e-9),
        slowest.1
    );
    Ok(i32::from(!failed.is_empty()))
}

/// The checks a seed's first run alone makes (`--check`: S-step-3, the
/// dearest): the second cannot fail one, so the first failing it while the
/// second passes is the seed's failure, reported with its plan shrunk,
/// never two runs parting.
const CHECKED_ALONE: [&str; 1] = ["file-differs"];

/// A seed's two runs, judged.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Judged {
    Passed,
    /// The hashes differ, or one run failed what the other passed.
    NotDeterministic,
    /// A failure, the first run's or the second's, and in which runs.
    Failed {
        first: bool,
        how: &'static str,
    },
}

/// `a`, the run that checks its file, and `b` judged together.
pub(crate) fn judge(a: &Ran, b: &Ran) -> Judged {
    match (a.ok(), b.ok(), a.hash == b.hash) {
        (true, true, true) => Judged::Passed,
        (false, true, _) if CHECKED_ALONE.contains(&a.what.as_str()) => Judged::Failed {
            first: true,
            how: "in the first run, which alone makes the check",
        },
        (true, true, false) | (true, false, _) | (false, true, _)
            if a.what != "blocked" && b.what != "blocked" =>
        {
            Judged::NotDeterministic
        }
        _ => Judged::Failed {
            first: !a.ok(),
            how: if a.what == b.what {
                "in both runs"
            } else {
                "in one run"
            },
        },
    }
}

/// A failing seed as section 3 has it: the replay command, the commit and
/// platform, its fault set, the last events, and its plan shrunk.
fn report(subject: &str, s: &Seed, bad: &Ran) {
    println!("  replay: {}", s.replay(subject));
    println!(
        "  at {} on {}-{}",
        std::env::var("SIM_COMMIT").unwrap_or_else(|_| "an unnamed commit".into()),
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    println!("  faults: {}", bad.faults);
    println!("  the last {} lines:", bad.tail.len());
    for l in &bad.tail {
        println!("    {l}");
    }
    if s.plan.is_none() && bad.what != "blocked" && bad.what != "crashed" {
        shrink::shrink_and_say(subject, s.seed, s.steps, &bad.what, bad.until, None);
    }
}

/// A seed whose two runs differ, run twice more with every line kept:
/// the first line where the two traces part.
fn where_they_part(subject: &str, s: &Seed) {
    let runs = vec![
        s.job(subject, &["--trace", "--check"]),
        s.job(subject, &["--trace"]),
    ];
    let mut got: Vec<Option<Ran>> = vec![None, None];
    pool(runs, 2, |at, r| got[at] = Some(r));
    let (Some(a), Some(b)) = (&got[0], &got[1]) else {
        return;
    };
    match a.trace.iter().zip(&b.trace).position(|(x, y)| x != y) {
        Some(i) => {
            println!("  the traces part at line {}:", i + 1);
            println!("    first:  {}", a.trace[i]);
            println!("    second: {}", b.trace[i]);
        }
        None if a.trace.len() != b.trace.len() => {
            println!(
                "  one trace is {} lines, the other {}",
                a.trace.len(),
                b.trace.len()
            )
        }
        None => {
            let parted: Vec<String> = a
                .disks
                .iter()
                .zip(&b.disks)
                .filter(|(x, y)| x != y)
                .map(|(x, _)| x.split(' ').next().unwrap_or("").to_string())
                .collect();
            match parted.is_empty() {
                true => println!("  the two traced reruns agree, traces and disks alike: the difference did not come again"),
                false => println!("  the traces agree line for line: what differs reaches a disk and no event, the {parted:?} disk"),
            }
        }
    }
    println!("  replay: {}", s.replay(subject));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ran(what: &str, hash: u64) -> Ran {
        Ran {
            what: what.into(),
            hash: Some(hash),
            ..Ran::default()
        }
    }

    /// A run is held to the events it says it ran, not to its steps alone,
    /// and one whose clock stands still is blocked whatever it says.
    #[test]
    fn a_long_run_that_goes_on_is_not_blocked_and_one_standing_still_is() {
        let (secs, budget) = (Duration::from_secs, budget(6000));
        let mut far = Far::default();
        assert!(far.blocked(budget, budget, "").is_none());
        assert!(far.blocked(budget + secs(1), budget, "").is_some());
        // Seed 1002827's events, 1 024 a line, its clock on at each.
        for n in 1..=254 {
            far.said(&format!("progress {} {}", n * PROGRESS, n * 32_000));
        }
        assert!(far.blocked(secs(600), budget, "").is_none());
        assert!(far.blocked(secs(700), budget, "").is_some());
        let at = far.now;
        for n in 255..255 + u64::from(STILL) {
            assert!(far.blocked(secs(1), budget, "").is_none());
            far.said(&format!("progress {} {at}", n * PROGRESS));
        }
        assert!(far.blocked(secs(1), budget, "").is_some());
    }

    /// S-step-3 runs in a seed's first run alone, so its failure there
    /// with the second passing is the seed's failure, its plan shrunk and
    /// its tail printed; any other failure in one run of two is two runs
    /// parting.
    #[test]
    fn a_check_the_first_run_alone_makes_fails_the_seed() {
        let alone = Judged::Failed {
            first: true,
            how: "in the first run, which alone makes the check",
        };
        assert_eq!(judge(&ran("file-differs", 1), &ran("ok", 2)), alone);
        assert_eq!(
            judge(&ran("lost-write", 1), &ran("ok", 2)),
            Judged::NotDeterministic
        );
        assert_eq!(
            judge(&ran("ok", 1), &ran("file-differs", 2)),
            Judged::NotDeterministic
        );
        assert_eq!(
            judge(&ran("ok", 1), &ran("ok", 2)),
            Judged::NotDeterministic
        );
        assert_eq!(judge(&ran("ok", 3), &ran("ok", 3)), Judged::Passed);
        assert_eq!(
            judge(&ran("lost-write", 3), &ran("lost-write", 3)),
            Judged::Failed {
                first: true,
                how: "in both runs"
            }
        );
        assert_eq!(
            judge(&ran("ok", 3), &ran("blocked", 4)),
            Judged::Failed {
                first: false,
                how: "in one run"
            }
        );
    }

    /// A failing seed names its subject, and its replay runs that subject:
    /// `make sim SEED=k` alone runs sync's, so a follow seed's printed
    /// replay traced a sync run that passed, and the weekly run's trace
    /// of a follow or compare failure was sync's.
    #[test]
    fn a_failing_seed_names_its_subject_and_its_replay_runs_it() {
        let mut s = Seed {
            seed: 7,
            steps: 3000,
            plan: None,
            pinned: None,
        };
        assert_eq!(s.named("follow"), "follow seed 7");
        assert_eq!(
            s.replay("follow"),
            "make sim SEED=7 STEPS=3000 SUBJECT=follow TRACE=1"
        );
        s.pinned = Some("#864: why".into());
        assert_eq!(s.named("compare"), "compare seed 7 (pinned: #864: why)");
        s.plan = Some(Plan::default());
        assert_eq!(s.replay("compare"), "make sim PLAN=<the plan> TRACE=1");
    }
}
