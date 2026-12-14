//! fennecdb's deterministic simulator (docs/design/simulation.md): the real
//! code -- the sync's state machine, the server's request path, the engine
//! -- on one thread under a discrete-event scheduler that owns the
//! network, the clocks and the disks. A seed draws a plan and the faults it
//! runs with; every choice the network makes is a keyed draw of the seed;
//! every run's events, actions and disks are hashed, and every seed runs
//! twice, each run a process of its own, the two hashes held equal.
//!
//! Built under `--cfg fennec_sim` alone (`make sim`), which every crate
//! that ships refuses: without it this library is empty, and the binary
//! says how to build it.

#![cfg(fennec_sim)]
#![forbid(unsafe_code)]

pub mod clock;
pub mod compare;
pub mod disk;
pub mod follow;
pub mod model;
pub mod net;
pub mod oracle;
pub mod plan;
pub mod run;
pub mod shrink;
pub mod sync;

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};

/// The subjects a run may take, by name: what `--subject` and
/// `seeds/<subject>.txt` name -- the sync, and replication's primary,
/// stream and copy (`follow`) and their comparison (`compare`).
pub const SUBJECTS: &[&str] = &["sync", "follow", "compare"];

/// What one run is asked: the seed, how many events its fault phase runs,
/// whether it makes the dearest checks (S-step-3, a seed's first run
/// alone), whether it keeps every line of its trace, and the plan it
/// replays in place of the seed's own.
#[derive(Clone, Debug, Default)]
pub struct Ask {
    pub subject: String,
    pub seed: u64,
    pub steps: u64,
    pub check: bool,
    pub trace: bool,
    pub plan: Option<plan::Plan>,
    /// The scenario skeleton of what the core met, printed at the end.
    pub skeleton: bool,
}

/// One run, by the subject named.
pub fn run_one(ask: &Ask) -> oracle::Outcome {
    match ask.subject.as_str() {
        "sync" => sync::run(ask),
        "follow" => follow::run(ask),
        "compare" => compare::run(ask),
        other => panic!("no subject `{other}`: {SUBJECTS:?}"),
    }
}

/// The plan a seed of the subject named draws: what a shrinker deletes
/// from.
pub fn plan_of(subject: &str, seed: u64, steps: u64) -> plan::Plan {
    match subject {
        "sync" => sync::draw_plan(seed, steps),
        "follow" | "compare" => follow::draw_plan(subject, seed, steps),
        other => panic!("no subject `{other}`: {SUBJECTS:?}"),
    }
}

/// splitmix64's finaliser: every draw is one of a seed and a key.
pub fn mix(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// What a keyed draw decides. Its name is the plan file's word for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Choice {
    /// A request lost on its way: the binding times it out.
    RequestLost,
    /// An answer lost after the server ran the request.
    AnswerLost,
    /// A request run twice, as a proxy's retry does, answered once.
    Twice,
    /// A delay of milliseconds.
    Delay,
    /// A delay of seconds in place of milliseconds.
    LongDelay,
    /// The token issuer's answer: its latency, a failure
    /// (`token_failed`), a token the server refuses.
    Token,
    /// A stream cut part way through what it was sending.
    StreamCut,
    /// An fsync of the app's write that fails.
    FsyncFails,
    /// Where a power loss cuts a file, and how.
    PowerCut,
}

const CHOICES: &[(Choice, &str)] = &[
    (Choice::RequestLost, "request-lost"),
    (Choice::AnswerLost, "answer-lost"),
    (Choice::Twice, "twice"),
    (Choice::Delay, "delay"),
    (Choice::LongDelay, "long-delay"),
    (Choice::Token, "token"),
    (Choice::StreamCut, "stream-cut"),
    (Choice::FsyncFails, "fsync-fails"),
    (Choice::PowerCut, "power-cut"),
];

impl Choice {
    pub fn word(self) -> &'static str {
        CHOICES
            .iter()
            .find(|(c, _)| *c == self)
            .map_or("?", |(_, w)| w)
    }
    pub fn from_word(w: &str) -> Option<Choice> {
        CHOICES.iter().find(|(_, x)| *x == w).map(|(c, _)| *c)
    }
}

/// A keyed draw's key: what is decided, and of which message. A request's
/// is its incarnation (`a`), its id (`b`) and the leg or copy (`c`); a
/// stream's sends are numbered in `c`; a plan entry's faults carry its id
/// in `a`. Removing an entry from a plan renumbers only the messages after
/// it on the connections it used, never every draw after it (section 3,
/// *Shrinking*).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Key {
    pub choice: Choice,
    pub a: u64,
    pub b: u64,
    pub c: u64,
}

impl Key {
    pub fn new(choice: Choice, a: u64, b: u64, c: u64) -> Key {
        Key { choice, a, b, c }
    }
    pub fn text(&self) -> String {
        format!("{} {} {} {}", self.choice.word(), self.a, self.b, self.c)
    }
    pub fn parse(words: &[&str]) -> Option<Key> {
        match words {
            [w, a, b, c] => Some(Key::new(
                Choice::from_word(w)?,
                a.parse().ok()?,
                b.parse().ok()?,
                c.parse().ok()?,
            )),
            _ => None,
        }
    }
}

/// The network's and the disks' choices, each a keyed draw of the seed,
/// with the overrides a shrinker turned off: a fault an override names
/// does not happen.
#[derive(Debug, Default)]
pub struct Draws {
    seed: u64,
    off: BTreeSet<Key>,
    /// Each fault that happened, in order: what the shrinker tries to turn
    /// off.
    pub fired: Vec<Key>,
}

impl Draws {
    pub fn new(seed: u64, off: &[Key]) -> Draws {
        Draws {
            seed,
            off: off.iter().copied().collect(),
            fired: Vec::new(),
        }
    }

    /// The draw for `k`: the same for the same seed and key, whatever was
    /// drawn before it.
    pub fn value(&self, k: Key) -> u64 {
        let mut h = mix(self.seed ^ 0x5EED);
        for x in [k.choice as u64, k.a, k.b, k.c] {
            h = mix(h ^ x);
        }
        h
    }

    /// A number below `n`, keyed.
    pub fn below(&self, k: Key, n: u64) -> u64 {
        self.value(k) % n.max(1)
    }

    /// Whether the fault `k` happens, `per_mille` times in 1 000, unless an
    /// override turned it off.
    pub fn fault(&mut self, k: Key, per_mille: u64) -> bool {
        if per_mille == 0 || self.off.contains(&k) {
            return false;
        }
        let hit = self.value(k) % 1000 < per_mille;
        if hit {
            self.fired.push(k);
        }
        hit
    }
}

/// The stream a seed's fault set and plan are drawn from: xorshift64*,
/// seeded by splitmix64. Never the network's: its choices are keyed.
pub struct Rng(u64);

impl Rng {
    pub fn seeded(seed: u64, stream: u64) -> Rng {
        Rng(mix(seed ^ mix(stream)) | 1)
    }
    pub fn draw(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    pub fn below(&mut self, n: u64) -> u64 {
        self.draw() % n.max(1)
    }
    /// True `p` times in 1 000.
    pub fn per_mille(&mut self, p: u64) -> bool {
        self.below(1000) < p
    }
    pub fn pick<T: Copy>(&mut self, xs: &[T]) -> T {
        xs[self.below(xs.len() as u64) as usize]
    }
}

/// The scheduler's queue: events by (virtual time, insertion number), a
/// total order, so two events due at one instant run in the order they
/// were scheduled.
pub struct Queue<E> {
    pub now: u64,
    next: u64,
    heap: BinaryHeap<Reverse<(u64, u64)>>,
    slab: BTreeMap<u64, E>,
}

impl<E> Default for Queue<E> {
    fn default() -> Self {
        Queue {
            now: 0,
            next: 0,
            heap: BinaryHeap::new(),
            slab: BTreeMap::new(),
        }
    }
}

impl<E> Queue<E> {
    /// `e`, due `after` milliseconds from now.
    pub fn after(&mut self, after: u64, e: E) {
        self.at(self.now.saturating_add(after), e);
    }
    /// `e`, due at `at` (never before now).
    pub fn at(&mut self, at: u64, e: E) {
        self.next += 1;
        self.heap.push(Reverse((at.max(self.now), self.next)));
        self.slab.insert(self.next, e);
    }
    /// The next event, the clock moved to its time.
    pub fn pop(&mut self) -> Option<E> {
        let Reverse((t, k)) = self.heap.pop()?;
        self.now = t;
        self.slab.remove(&k)
    }
    /// When the next event is due.
    pub fn peek(&self) -> Option<u64> {
        self.heap.peek().map(|Reverse((t, _))| *t)
    }
    pub fn len(&self) -> usize {
        self.slab.len()
    }
    pub fn is_empty(&self) -> bool {
        self.slab.is_empty()
    }
    /// Drops every event `keep` says no to.
    pub fn retain(&mut self, mut keep: impl FnMut(&E) -> bool) {
        self.slab.retain(|_, e| keep(e));
        let slab = &self.slab;
        self.heap.retain(|Reverse((_, k))| slab.contains_key(k));
    }
    /// Whether any event left is one `f` says yes to.
    pub fn any(&self, f: impl FnMut(&E) -> bool) -> bool {
        self.slab.values().any(f)
    }
}

/// FNV-1a, 64 bits, over everything a run said and every disk's bytes at
/// its end: a run's identity, which its second run must repeat.
#[derive(Clone, Copy, Debug)]
pub struct Hash(pub u64);

impl Default for Hash {
    fn default() -> Self {
        Hash(0xcbf2_9ce4_8422_2325)
    }
}

impl Hash {
    pub fn bytes(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.0 ^= u64::from(*b);
            self.0 = self.0.wrapping_mul(0x100_0000_01b3);
        }
    }
    pub fn line(&mut self, s: &str) {
        self.bytes(s.as_bytes());
        self.bytes(b"\n");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A keyed draw is the seed's and the key's alone: drawing others
    /// before it moves nothing, and an override turns its fault off.
    #[test]
    fn a_keyed_draw_ignores_what_was_drawn_before() {
        let k = Key::new(Choice::RequestLost, 1, 7, 0);
        let mut a = Draws::new(42, &[]);
        let first = a.value(k);
        for i in 0..100 {
            a.fault(Key::new(Choice::Delay, 1, i, 0), 500);
        }
        assert_eq!(a.value(k), first);
        assert_eq!(Draws::new(42, &[]).value(k), first);
        assert_ne!(Draws::new(43, &[]).value(k), first);
        let mut on = Draws::new(42, &[]);
        let mut off = Draws::new(42, &[k]);
        assert!(on.fault(k, 1000));
        assert!(!off.fault(k, 1000));
        assert_eq!(
            Key::parse(&k.text().split(' ').collect::<Vec<_>>()),
            Some(k)
        );
    }

    /// Events due at one instant run in the order they were scheduled.
    #[test]
    fn the_queue_orders_ties_by_insertion() {
        let mut q = Queue::default();
        q.after(5, "b");
        q.after(5, "c");
        q.after(1, "a");
        q.retain(|e| *e != "c");
        assert_eq!((q.pop(), q.now), (Some("a"), 1));
        assert_eq!((q.pop(), q.now), (Some("b"), 5));
        assert_eq!(q.pop(), None);
    }
}
