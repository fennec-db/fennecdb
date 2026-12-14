//! The comparison subject: the follow subject's primary, stream and copy
//! (`follow.rs`), the copy comparing itself with its primary as
//! `--replica-compare` does (docs/design/replication.md, *A replica
//! compares itself*), each comparison the real `compare::once`.
//!
//! Every `compare_every` of virtual time the primary's answer is made --
//! `digest::json`, what `GET /_replication/digest` answers, at its change S
//! -- and its head reaches the copy a message's delay later, the copy
//! landing writes meanwhile, past S among them: `Follower::wait_for(S)`, as
//! `ask_digest` calls it there. Once the copy stands at or past S, or its
//! wait is over, `compare::once` takes the answer with no time to wait
//! (`Duration::ZERO`), the follower having pinned the copy at S where a
//! record it landed ended there.
//!
//! The oracle is R-end-3: the outcome is `Differs` exactly when a full scan
//! of the primary at S and of the copy at S differ, `Equal` exactly when
//! they agree, and `Skipped` where the copy never stood at S -- past it at
//! the head, a record or an image taking it from below S to past it, or
//! the wait over. Two injections make them differ. The twin: the copy
//! follows a primary that runs the statements of the one the comparison
//! asks, with another value now and then (the spike's `replica.rs`). The
//! lost row: a record's bytes taken from the copy's file before it opens
//! again, as a compact that dropped a row would leave it, so that it
//! stands one change short and takes the next record again over it. The
//! copy's scan at S is its own where it stands there at the head, else
//! the engine's -- its image with the records through S applied
//! (`records_through`, `apply`) -- never the follower's pin.

use crate::follow::{read, scan, World};
use crate::oracle::{Failure, Outcome};
use crate::plan::Node;
use crate::Ask;
use fennec_core::prelude::*;
use fennec_http::replication::{compare, Outcome as Compared};
use std::sync::{Arc, RwLock};
use std::time::Duration;

/// How long a comparison waits for its copy to reach the change its
/// primary's answer named: past it, `once` finds the copy short and skips.
const WAIT: u64 = 30_000;

/// Where the copy stood at S, as the comparison saw it.
#[derive(Clone, Debug)]
enum Stand {
    /// The answer on its way: its head has not reached the copy.
    Asked,
    /// At S: its rows there.
    At(Vec<String>),
    /// Below S: the follower waits to pin it.
    Waiting,
    /// Past S at the answer's head.
    Past,
    /// From below S to past it in one record or an image: never at S.
    Missed,
}

/// A comparison asked and not yet made.
struct Pending {
    /// Its number, which its head's event names.
    n: u64,
    s: u64,
    body: String,
    theirs: Vec<String>,
    stand: Stand,
    started: u64,
    /// Where the `W` being taken would leave the copy's stand, taken once
    /// the follower has landed it.
    would: Option<Stand>,
}

/// The comparisons of a run.
#[derive(Default)]
pub struct Comparing {
    pending: Option<Pending>,
    asked: u64,
    /// Equal, differs, skipped.
    counts: [u64; 3],
    /// Comparisons whose copy stood past S at the answer's head.
    past: u64,
    lost: u64,
}

impl Comparing {
    pub(crate) fn idle(&self) -> bool {
        self.pending.is_none()
    }

    /// The copy's process ended: its comparison went with it, as the
    /// comparison's thread asks the follower it is given next.
    pub(crate) fn copy_gone(&mut self) {
        self.pending = None;
    }

    pub(crate) fn lost_a_record(&mut self) {
        self.lost += 1;
    }

    /// A session ended: the comparison waits on, the copy reaching S on
    /// the next.
    pub(crate) fn session_ended(&mut self) {
        if let Some(p) = &mut self.pending {
            p.would = None;
        }
    }

    /// An image took the copy to `at`: never at S from below it, but
    /// where it came to S itself, which the follower pins only as a
    /// record lands.
    pub(crate) fn image_at(&mut self, at: u64) {
        if let Some(p) = &mut self.pending {
            if matches!(p.stand, Stand::Waiting) && at >= p.s {
                p.stand = Stand::Missed;
            }
        }
    }

    /// The copy is about to take writes `first` to `last`: where they
    /// would leave its stand at S, and its rows there, from the engine's
    /// own image of the copy and the records through S.
    pub(crate) fn before_writes(
        &mut self,
        cdb: &RwLock<Database>,
        first: u64,
        last: u64,
        records: &[u8],
    ) {
        let Some(p) = &mut self.pending else { return };
        if !matches!(p.stand, Stand::Waiting) || first > p.s || last < p.s {
            return;
        }
        let g = read(cdb);
        if g.change_seq() + 1 != first {
            // Out of turn: refused, the stand as it was.
            return;
        }
        p.would = Some(
            match fennec_core::engine::records_through(records, first, p.s) {
                Ok(Some(end)) => {
                    let mut at = Database::new();
                    let image = g.pin_image(false).and_then(|i| {
                        at.load(&i.to_vec())?;
                        at.apply(&records[..end])
                    });
                    match image {
                        Ok(_) if at.change_seq() == p.s => Stand::At(scan(&at)),
                        _ => Stand::Missed,
                    }
                }
                _ => Stand::Missed,
            },
        );
    }

    pub(crate) fn landed_writes(&mut self) {
        if let Some(p) = &mut self.pending {
            if let Some(st) = p.would.take() {
                p.stand = st;
            }
        }
    }

    pub(crate) fn refused_writes(&mut self) {
        if let Some(p) = &mut self.pending {
            p.would = None;
        }
    }

    pub(crate) fn stats(&self, twin_diffs: u64) -> String {
        match self.counts == [0; 3] && twin_diffs == 0 && self.lost == 0 {
            true => String::new(),
            false => format!(
                " equal={} differs={} skipped={} past={} twin_diffs={twin_diffs} lost_rows={}",
                self.counts[0], self.counts[1], self.counts[2], self.past, self.lost
            ),
        }
    }
}

impl World {
    /// The copy asks its primary's digest: the answer made at S, its head
    /// reaching the copy a message's delay later (`head`). Drawn as each
    /// message's is, the copy landing the writes it is sent meanwhile: with
    /// the head at once, the copy never stood past S there, the twin
    /// keeping step with the primary it follows, and a follower settling a
    /// comparison as passed over at the head was never run.
    pub(crate) fn compare_now(&mut self) {
        if self.comparing.pending.is_some() {
            return;
        }
        let Some(n) = self.ask_digest() else { return };
        let delay = crate::net::Net::delay(&mut self.draws, self.faults.long_delay, 0, n, 3);
        self.q.after(delay, crate::follow::Ev::Head { n });
    }

    /// The primary's answer, made at its change S: the comparison's number.
    fn ask_digest(&mut self) -> Option<u64> {
        let asked = self.asked.as_ref()?;
        self.hand(Node::Server);
        let s = read(asked).change_seq();
        let body = match fennec_http::digest::json(asked) {
            Ok(b) => b,
            Err((status, e)) => {
                self.violation("harness", format!("the primary answered {status}: {e}"));
                return None;
            }
        };
        let theirs = scan(&read(asked));
        self.hand(Node::App);
        self.comparing.asked += 1;
        let n = self.comparing.asked;
        self.say(Node::App, &format!("asked the digest {n} at {s}"));
        self.comparing.pending = Some(Pending {
            n,
            s,
            body,
            theirs,
            stand: Stand::Asked,
            started: self.q.now,
            would: None,
        });
        Some(n)
    }

    /// The head of answer `n` reaches the copy, whose follower waits for S
    /// (`Follower::wait_for`) -- or, the copy past S already, settles the
    /// comparison as passed over.
    pub(crate) fn head(&mut self, n: u64) {
        let Some(p) = &self.comparing.pending else {
            return;
        };
        if p.n != n || !matches!(p.stand, Stand::Asked) {
            return;
        }
        let s = p.s;
        self.f.wait_for(s);
        let c = read(&self.cdb).change_seq();
        let stand = match c.cmp(&s) {
            std::cmp::Ordering::Equal => Stand::At(scan(&read(&self.cdb))),
            std::cmp::Ordering::Greater => Stand::Past,
            std::cmp::Ordering::Less => Stand::Waiting,
        };
        self.say(
            Node::App,
            &format!("the head of digest {n} at {s}, the copy at {c}"),
        );
        if let Some(p) = &mut self.comparing.pending {
            p.stand = stand;
            p.started = self.q.now;
        }
        self.q.after(WAIT, crate::follow::Ev::Compared);
        self.comparing_landed();
    }

    /// The copy moved: a comparison whose head is in and whose copy stands
    /// at or past S is made.
    pub(crate) fn comparing_landed(&mut self) {
        let Some(p) = &self.comparing.pending else {
            return;
        };
        if !matches!(p.stand, Stand::Asked) && read(&self.cdb).change_seq() >= p.s {
            self.judge();
        }
    }

    /// A comparison's wait is over: made, the copy short of S.
    pub(crate) fn compare_due(&mut self) {
        let Some(p) = &self.comparing.pending else {
            return;
        };
        if !matches!(p.stand, Stand::Asked) && self.q.now >= p.started + WAIT {
            self.judge();
        }
    }

    /// `compare::once`, the answer in hand and no time to wait, held to
    /// R-end-3.
    fn judge(&mut self) {
        let Some(p) = self.comparing.pending.take() else {
            return;
        };
        self.hand(Node::App);
        let body = p.body.into_bytes();
        let f = Arc::clone(&self.f);
        let outcome = compare::once("", &f, Duration::ZERO, || Ok((200, body)));
        let expected = match &p.stand {
            Stand::At(ours) if *ours == p.theirs => Compared::Equal,
            Stand::At(_) => Compared::Differs,
            Stand::Asked | Stand::Waiting | Stand::Past | Stand::Missed => Compared::Skipped,
        };
        if matches!(p.stand, Stand::Past) {
            self.comparing.past += 1;
        }
        self.say(
            Node::App,
            &format!(
                "compared at {}: {outcome:?}, stood {:?}",
                p.s,
                stand_word(&p.stand)
            ),
        );
        match outcome {
            Some(Compared::Equal) => self.comparing.counts[0] += 1,
            Some(Compared::Differs) => self.comparing.counts[1] += 1,
            Some(Compared::Skipped) => self.comparing.counts[2] += 1,
            _ => {}
        }
        if outcome != Some(expected) {
            let rows = match &p.stand {
                Stand::At(ours) => format!(
                    "the copy's scan at S {} the primary's",
                    if *ours == p.theirs {
                        "equals"
                    } else {
                        "differs from"
                    }
                ),
                _ => "the copy never stood at S".into(),
            };
            self.violation(
                "comparison",
                format!(
                    "at change {}: compare::once said {outcome:?} where {expected:?} is owed: {rows}",
                    p.s
                ),
            );
        }
    }

    /// The end, settled: a last comparison, the copy at its primary's
    /// change, held to R-end-3 as every one before it.
    pub(crate) fn compare_end(&mut self) -> std::result::Result<(), Failure> {
        self.comparing.pending = None;
        if let Some(n) = self.ask_digest() {
            // Settled, nothing moves while the head is on its way.
            self.head(n);
        }
        if self.comparing.pending.is_some() {
            self.judge();
        }
        match self.violations.first() {
            Some(v) => Err(v.clone()),
            None => Ok(()),
        }
    }
}

fn stand_word(s: &Stand) -> &'static str {
    match s {
        Stand::Asked => "asked",
        Stand::At(_) => "at",
        Stand::Waiting => "below",
        Stand::Past => "past",
        Stand::Missed => "across",
    }
}

/// One run of the comparison subject.
pub fn run(ask: &Ask) -> Outcome {
    crate::follow::run_as(ask, true)
}
