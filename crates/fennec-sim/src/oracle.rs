//! The oracle (docs/design/simulation.md, section 4): what a run is held
//! to after each event and at its end, the documented windows a violation
//! inside is counted in rather than failed, and the run's log -- its hash,
//! its last lines and, with `TRACE=1`, every line -- which outlives a
//! panic, so a step that panics (S-step-1) is reported with what led to it.
//!
//! The sync subject's checks are methods of its world, below.

use crate::plan::Plan;
use crate::Key;
use std::cell::RefCell;
use std::collections::VecDeque;

/// An event hands back at most this many actions (S-step-2): a busy loop
/// at the network's speed shows as one that does not stop.
pub const ACTIONS_AN_EVENT: usize = 64;
/// The queue never holds more events than this (S-step-2).
pub const QUEUED: usize = 200_000;
/// How many of a run's last lines a failure prints.
pub const TAIL: usize = 80;

/// What failed, by the check that failed it: a shrinker keeps a candidate
/// only if it fails the same `what`, as model.rs keys a divergence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    pub what: String,
    pub message: String,
}

impl Failure {
    pub fn new(what: &str, message: impl Into<String>) -> Failure {
        Failure {
            what: what.into(),
            message: message.into(),
        }
    }
}

/// A run's end: its hash, its verdict and what it did.
#[derive(Debug, Default)]
pub struct Outcome {
    pub hash: u64,
    pub verdict: Option<Failure>,
    pub events: u64,
    /// Counts for the run's line: crashes, writes, writes in doubt,
    /// violations inside a documented window.
    pub stats: String,
    /// The seed's fault set (its swarm draw).
    pub faults: String,
    /// The plan as it ran, the time its fault phase ended at included.
    pub plan: Plan,
    /// The faults that happened, keyed: what a shrinker turns off.
    pub fired: Vec<Key>,
    /// The slowest step and its kind, in real milliseconds: a wait shorter
    /// than the watchdog's shows here first.
    pub slowest: String,
    /// The scenario skeleton of what the core met, where asked.
    pub skeleton: Option<String>,
    /// Each disk's own hash at the end: which one two runs part on, where
    /// their traces agree.
    pub disks: Vec<(&'static str, u64)>,
}

struct Log {
    hash: crate::Hash,
    tail: VecDeque<String>,
    trace: bool,
}

thread_local! {
    static LOG: RefCell<Log> = RefCell::new(Log {
        hash: crate::Hash::default(),
        tail: VecDeque::new(),
        trace: false,
    });
}

/// A run starts its log: `trace` prints every line as it is said.
pub fn start(trace: bool) {
    LOG.with(|l| {
        let mut l = l.borrow_mut();
        l.hash = crate::Hash::default();
        l.tail.clear();
        l.trace = trace;
    });
}

/// A line of the run's trace: hashed, kept among the last [`TAIL`], and
/// printed under `TRACE=1`.
pub fn say(line: String) {
    LOG.with(|l| {
        let mut l = l.borrow_mut();
        l.hash.line(&line);
        if l.trace {
            println!("trace {line}");
        }
        if l.tail.len() == TAIL {
            l.tail.pop_front();
        }
        l.tail.push_back(line);
    });
}

/// Bytes hashed into the run's identity and said nowhere: a disk's.
pub fn hash_bytes(bytes: &[u8]) {
    LOG.with(|l| l.borrow_mut().hash.bytes(bytes));
}

/// A child says how far it is every [`crate::run::PROGRESS`] events: the
/// runner's watchdog hears it, and a step that blocks says nothing.
pub fn progress(events: u64, at: u64) {
    if events.is_multiple_of(crate::run::PROGRESS) {
        use std::io::Write;
        let mut o = std::io::stdout().lock();
        let _ = writeln!(o, "progress {events} {at}");
        let _ = o.flush();
    }
}

pub fn hash() -> u64 {
    LOG.with(|l| l.borrow().hash.0)
}

pub fn tail() -> Vec<String> {
    LOG.with(|l| l.borrow().tail.iter().cloned().collect())
}

/// The sync subject's checks.
pub(crate) mod sync_checks {
    use super::Failure;
    use crate::sync::{rows_of, Land, World};
    use fennec_abi::sync::{shape::member, TEMP_BASE};
    use fennec_core::declared;
    use fennec_core::json;
    use fennec_core::prelude::*;

    fn fail(what: &str, message: impl Into<String>) -> std::result::Result<(), Failure> {
        Err(Failure::new(what, message))
    }

    /// The statements that make `db`'s `tasks` as it is, a `@unique` as the
    /// `@hash` a replica holds in its place.
    pub(crate) fn made(db: &Database) -> String {
        let c = db.collection("tasks");
        let made = c.map(|c| declared::create(&c.schema)).unwrap_or_default();
        made.join("; ").replace("@unique", "@hash")
    }

    impl World {
        /// S-step-3, the file is the replica: what a process killed now
        /// would open holds what the live one does -- the rows, and as
        /// many writes queued as the sync says are pending. The sync writes
        /// its state in the blocks it describes.
        pub(crate) fn same_as_its_file(&mut self) {
            let bytes = self.disk.file().bytes.clone();
            let mut db = Database::new();
            if bytes.len() > fennec_core::engine::MAGIC.len() {
                if let Err(e) = db.load(&bytes) {
                    return self.violation(
                        "file differs",
                        format!("the replica's file does not open: {e}"),
                    );
                }
            }
            let rows = |d: &Database| {
                rows_of(d, "get tasks")
                    .iter()
                    .map(|r| format!("{} {:?}", r.id, r.values))
                    .collect::<Vec<_>>()
            };
            if rows(&self.client) != rows(&db) {
                self.violation(
                    "file differs",
                    "the file's rows differ from the live replica's".into(),
                );
            }
            let (pending, queued) = (
                self.pending(),
                rows_of(&db, "get _sync_queue select key").len() as i64,
            );
            if pending != queued {
                self.violation(
                    "file differs",
                    format!("{pending} writes pending, the file's queue holds {queued}"),
                );
            }
        }

        /// What must hold once the run has settled (S-end-1 to S-end-5).
        pub(crate) fn check_end(&mut self) -> std::result::Result<(), Failure> {
            if let Some(v) = self.violations.first() {
                let mut v = v.clone();
                v.message = format!(
                    "{} (one of {} step checks failed)",
                    v.message,
                    self.violations.len()
                );
                return Err(v);
            }
            // S-end-1: liveness.
            let status = self.sync.status();
            let pending = self.pending();
            if pending != 0 {
                let stuck = if self.stuck {
                    ", ten minutes without progress"
                } else {
                    ""
                };
                return fail(
                    "liveness",
                    format!(
                        "{pending} writes pending at {}{stuck}: {status}",
                        self.settled_at
                    ),
                );
            }
            if let Some(f) = self.client.failure() {
                return fail("liveness", format!("the replica stays failed: {f}"));
            }
            let head = self.server.read().change_seq();
            let open: Vec<_> = self
                .server
                .streams
                .iter()
                .filter(|s| s.open && s.inc == self.inc)
                .collect();
            if open.is_empty() || open.iter().any(|s| s.cursor != head) {
                return fail(
                    "liveness",
                    format!(
                        "no stream is open and caught up to the server's change {head}: {status}"
                    ),
                );
            }
            if let Ok(st) = json::parse_json(&status) {
                if let Some(Value::List(shapes)) = member(&st, "shapes") {
                    if shapes
                        .iter()
                        .any(|s| member(s, "connected") != Some(&Value::Bool(true)))
                    {
                        return fail("liveness", format!("a shape is not connected: {status}"));
                    }
                }
            }
            let temps: Vec<u64> = rows_of(&self.client, "get tasks")
                .iter()
                .map(|r| r.id)
                .filter(|&id| id >= TEMP_BASE as u64)
                .collect();
            if !temps.is_empty() {
                return fail(
                    "liveness",
                    format!("rows under temporary ids remain: {temps:?}"),
                );
            }
            if !rows_of(&self.client, "get _sync_seed").is_empty() {
                return fail("liveness", "a seed's parts remain in _sync_seed");
            }
            // Answered, a write leaves the file as it leaves the queue:
            // the next start would send it again.
            let left = rows_of(&self.client, "get _sync_queue select label");
            if !left.is_empty() {
                let left: Vec<_> = left.iter().map(|r| &r.values).collect();
                return fail(
                    "liveness",
                    format!("answered writes remain in _sync_queue: {left:?}"),
                );
            }
            // S-end-2: convergence, the shape's rows projected to its
            // fields.
            let q = r#"get tasks where status = "open" select key, title, status, priority"#;
            let proj = |rows: Vec<Row>| {
                let mut v: Vec<String> = rows.iter().map(|r| format!("{:?}", r.values)).collect();
                v.sort();
                v
            };
            let (ours, theirs) = (
                proj(rows_of(&self.client, q)),
                proj(rows_of(&self.server.read(), q)),
            );
            if ours != theirs {
                return fail("convergence", format!("the replica differs from the server's shape:\n  replica {ours:?}\n  server  {theirs:?}"));
            }
            // S-end-3: every acknowledged write reached the server once, and
            // each row the app alone writes is as its last acknowledged
            // write left it. A write in doubt may have landed or not, never
            // twice; one resent past its key's lifetime is a documented
            // window. A row the other client wrote too ends at the last
            // write the server ran, whoever made it: its writes folded in
            // that order, the app's last one over it among them.
            for (n, e) in &self.expect {
                let rows = rows_of(
                    &self.server.read(),
                    &format!("get tasks where priority = {n} select title"),
                );
                if e.window {
                    continue;
                }
                if rows.len() > 1 {
                    return fail("twice", format!("write n={n} landed {} times", rows.len()));
                }
                if self.shared.contains(n) {
                    let last = self.last_key.get(n);
                    if let (false, Some(key)) = (e.doubt, last) {
                        if !self.landed.contains_key(key) {
                            return fail(
                                "lost write",
                                format!("the app's last write over n={n}, {key}, never ran: {e:?}"),
                            );
                        }
                    }
                    let ran = self.ran.get(n).map(Vec::as_slice).unwrap_or_default();
                    let end = Land::fold(ran.iter().map(|(_, l, _)| l));
                    let held = rows.first().map(|r| match r.values.first() {
                        Some(Value::Text(t)) => t.clone(),
                        v => format!("{v:?}"),
                    });
                    if held != end {
                        return fail(
                            "shared row",
                            format!(
                                "n={n}, written by the app and the other client: the server \
                                 holds {held:?}, the last write it ran left {end:?} \
                                 (its writes, by change: {ran:?})"
                            ),
                        );
                    }
                    continue;
                }
                if e.doubt {
                    continue;
                }
                match (e.present, rows.first()) {
                    (true, None) => {
                        return fail(
                            "lost write",
                            format!("an acknowledged write is lost: n={n} {e:?}"),
                        )
                    }
                    (false, Some(r)) => {
                        return fail(
                            "undone delete",
                            format!("an acknowledged delete is undone: n={n} {:?}", r.values),
                        )
                    }
                    (true, Some(r)) if r.values[0] != Value::Text(e.title.clone()) => {
                        return fail(
                            "stale write",
                            format!(
                                "n={n}: the server holds {:?}, the last acknowledged write {:?}",
                                r.values[0], e.title
                            ),
                        )
                    }
                    _ => {}
                }
            }
            // S-end-4: the app's writes are valid by construction.
            if !self.refused.is_empty() {
                return fail(
                    "refused",
                    format!(
                        "the server refused a write the app made: {:?}",
                        self.refused
                    ),
                );
            }
            // S-end-5: the replica's collection is made as the server's is
            // now, whatever changed that while no stream stood to say so.
            let (ours, theirs) = (made(&self.client), made(&self.server.read()));
            if ours != theirs {
                if self.unseen {
                    self.window("the server's schema changed as the app's first rows came");
                    return Ok(());
                }
                return fail(
                    "schema",
                    format!(
                        "the replica's collection is not the server's:\n  replica {ours}\n  server  {theirs}"
                    ),
                );
            }
            Ok(())
        }
    }
}
