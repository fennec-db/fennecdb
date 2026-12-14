//! A replica compared with its primary at one change, every
//! `--replica-compare` seconds (`docs/design/replication.md`, *A replica
//! compares itself*). A copy is otherwise held by its position alone -- its
//! lineage, its change and each record's sum -- and one that holds other
//! rows there, an `apply` that landed a record wrong or a compact that
//! dropped one, says nothing.
//!
//! The primary is asked its digest (`GET /_replication/digest`, the
//! replication token), whose head names the change S it is made at before
//! the primary walks; the copy is pinned at exactly S by its follower, its
//! only writer, between two of its primary's records
//! (`Follower::stand_at`), and walked here, beside the follower, which
//! applies on meanwhile. A copy standing past S when the head comes is
//! passed over, counted, and asked again a period on. A mismatch is said
//! in an error line and counted, never repaired: what re-seeds a copy is
//! the operator's. A primary from before the route -- 0.2.0, whose 404
//! names the path -- is said once and asked no more until a restart; any
//! other 404 is asked again a period on.
//!
//! A node's copies of its tenants go through the same follower, compared
//! one after another a round, and so does a standby router's directory
//! (`fennec-shard --replica-of`): here, in the crate both binaries link,
//! rather than in `fennec-server`, which the router cannot reach. Its rule
//! is `crates/fennec-server/CLAUDE.md`'s.
//!
//! Every step is kept out of line (`#[inline(never)]`): an hourly path,
//! which inlined into the thread's closure took 7.5 KB more of the
//! server's text (arm64).

use super::{parse_lineage, peer_words, Compared, Follower, Outcome, Stood};
use fennec_core::json::parse;
use fennec_core::value::Value;
use std::fmt::Write as _;
use std::io;
use std::sync::Arc;
use std::time::Duration;

/// `--replica-compare`'s default: an hour.
pub const DEFAULT_EVERY: Duration = Duration::from_secs(3600);

/// The most differing collections an error line names one by one.
const NAMED: usize = 20;

/// 0.2.0's answer to `/_replication/digest`, a path under `/_replication`
/// it does not know, on a file, a tenant (its tenant's path is stripped)
/// and a router's directory alike, each through the same
/// `replication::handle`: the one 404 that says the primary is older than
/// the route. A node's 404 for a tenant it does not hold yet is asked again.
const OLDER: &[u8] = b"{\"error\":\"path `/_replication/digest`\"}";

/// The longest a round waits for a copy behind its primary to reach the
/// change named: one further behind is passed over, and the copies after
/// it in a node's round are not held up by it.
const REACH: Duration = Duration::from_secs(300);

/// The followers a round compares, each named for its lines: a file's
/// replica's or a standby router's directory's, unnamed, or a node's
/// copies, by tenant.
pub type Followers = Box<dyn Fn() -> Vec<(String, Arc<Follower>)> + Send>;

/// Starts the comparisons of one copy, `f`'s -- a file's replica's, a
/// standby router's directory's -- every `every`, marking it compared for
/// its scrape; none at 0. The one start both binaries make for one copy.
pub fn start_one(every: Duration, f: &Arc<Follower>) -> io::Result<()> {
    if !every.is_zero() {
        f.comparing();
    }
    let one = Arc::clone(f);
    start(
        every,
        Box::new(move || vec![(String::new(), Arc::clone(&one))]),
    )
}

/// Starts the comparisons on a thread of their own, a round every
/// `every`, each copy waited for a period at most, and `REACH`; none at 0.
pub fn start(every: Duration, followers: Followers) -> io::Result<()> {
    if every.is_zero() {
        return Ok(());
    }
    std::thread::Builder::new()
        .name("fennec-compare".into())
        .spawn(move || loop {
            std::thread::sleep(every);
            round(&followers(), every.min(REACH), |f| f.ask_digest());
        })?;
    Ok(())
}

/// A round: each copy of `followers` compared in turn, `ask` asking its
/// primary, unless the primary answered no digest before, or the copy
/// follows no more -- promoted, or refused its primary.
#[inline(never)]
pub fn round(
    followers: &[(String, Arc<Follower>)],
    within: Duration,
    ask: impl Fn(&Follower) -> io::Result<(u16, Vec<u8>)>,
) {
    for (who, f) in followers {
        if f.asks_digest() && f.running() {
            once(who, f, within, || ask(f));
        }
    }
}

/// A primary's answer: how it hashes a row, its lineage, the change it is
/// at, and each collection's rows and digest.
struct Answer {
    version: i64,
    lineage: Option<u32>,
    seq: u64,
    collections: Vec<(String, u64, u64)>,
}

/// One comparison of `f`'s copy with its primary, `ask` asking the
/// primary's digest, the copy waited for `within` at most to reach the
/// change it names. How it came out, and `None` where it could not be
/// made -- the primary unreachable, its answer unread -- said in the log.
#[inline(never)]
pub fn once(
    who: &str,
    f: &Follower,
    within: Duration,
    ask: impl FnOnce() -> io::Result<(u16, Vec<u8>)>,
) -> Option<Outcome> {
    let of = match who {
        "" => String::new(),
        t => format!("tenant `{t}`: "),
    };
    let primary = f.primary_url();
    // However it ends, the copy is let go: an answer's head has its
    // follower wait for it, or pin it (`Follower::ask_digest`).
    let _down = Down(f);
    let (status, body) = match ask() {
        Ok(a) => a,
        Err(e) => {
            crate::log!("{of}replica compare: could not ask {primary} for its digest: {e}");
            return None;
        }
    };
    let theirs = match status {
        200 => match read(&body) {
            Ok(a) => a,
            Err(why) => {
                crate::log!(
                    "{of}replica compare: {primary}'s digest does not read: {why}: {}",
                    peer_words(&body)
                );
                return None;
            }
        },
        404 if body == OLDER => {
            crate::log!(
                "{of}replica compare: {primary} answers no digest (404: older than this \
                 replica, 0.2.0 among them): this copy is compared with it no more until \
                 this server restarts"
            );
            return Some(told(f, 0, Outcome::Unanswered));
        }
        s => {
            crate::log!(
                "{of}replica compare: {primary} answered {s}: {}",
                peer_words(&body)
            );
            return None;
        }
    };
    if theirs.version != i64::from(crate::digest::VERSION) {
        crate::log!(
            "{of}replica compare: {primary} hashes a row by version {} and this replica by {}: \
             not compared",
            theirs.version,
            crate::digest::VERSION
        );
        return Some(told(f, theirs.seq, Outcome::Skipped));
    }
    let (pin, lineage) = match f.stand_at(theirs.seq, within) {
        Stood::At(pin, lineage) => (pin, lineage),
        Stood::Past(here) => return Some(told(f, here, Outcome::Skipped)),
        Stood::Unreached => return Some(told(f, theirs.seq, Outcome::Skipped)),
    };
    // One change of two lineages says nothing of their rows: the copy
    // follows a primary of its own lineage, refusing another's.
    if lineage != theirs.lineage {
        return Some(told(f, theirs.seq, Outcome::Skipped));
    }
    let ours: Vec<(String, u64, u64)> = match pin.digest() {
        Ok(d) => d.into_iter().map(|(n, d)| (n, d.rows, d.sum)).collect(),
        Err(e) => {
            crate::log!(
                "{of}replica compare: this copy does not read at change {}: {e}",
                theirs.seq
            );
            return None;
        }
    };
    drop(pin);
    let line = differences(&theirs.collections, &ours);
    if line.is_empty() {
        return Some(told(f, theirs.seq, Outcome::Equal));
    }
    let (rows_p, sum_p) = whole(&theirs.collections);
    let (rows_r, sum_r) = whole(&ours);
    crate::log!(
        "{of}error: this replica differs from its primary {primary} at change {}: the primary \
         holds {rows_p} rows, digest {sum_p:016x}, this replica {rows_r} rows, digest \
         {sum_r:016x}; {line}. Nothing is repaired: re-seed this replica from its primary",
        theirs.seq
    );
    Some(told(f, theirs.seq, Outcome::Differs))
}

/// Lets a comparison's copy go as it drops (`Follower::stand_down`).
struct Down<'a>(&'a Follower);

impl Drop for Down<'_> {
    fn drop(&mut self) {
        self.0.stand_down();
    }
}

/// `outcome` at change `seq`, told to `f`'s status and counts.
#[inline(never)]
fn told(f: &Follower, seq: u64, outcome: Outcome) -> Outcome {
    let at_ms = super::now_ms();
    f.compared(Compared {
        seq,
        at_ms,
        outcome,
    });
    outcome
}

/// The rows of `collections` and the wrapping sum of their digests: a whole
/// copy's, as the error line names it.
fn whole(collections: &[(String, u64, u64)]) -> (u64, u64) {
    collections.iter().fold((0, 0), |(rows, sum), c| {
        (rows.saturating_add(c.1), sum.wrapping_add(c.2))
    })
}

/// Each collection that differs between the primary's and the copy's, in
/// words, `NAMED` of them at most; empty where none does.
#[inline(never)]
fn differences(theirs: &[(String, u64, u64)], ours: &[(String, u64, u64)]) -> String {
    let (mut out, mut differ) = (String::new(), 0usize);
    // The primary's collections, then the copy's it does not hold: no
    // sort, which was 2.7 KB of the server's text (arm64).
    let others = ours.iter().filter(|c| !theirs.iter().any(|t| t.0 == c.0));
    for (name, p, r) in theirs
        .iter()
        .map(|t| (&t.0, Some(t), ours.iter().find(|c| c.0 == t.0)))
        .chain(others.map(|c| (&c.0, None, Some(c))))
    {
        if p.map(|c| (c.1, c.2)) == r.map(|c| (c.1, c.2)) {
            continue;
        }
        differ += 1;
        if differ > NAMED {
            continue;
        }
        if !out.is_empty() {
            out.push_str("; ");
        }
        fennec_core::json::escape_into(&mut out, name);
        out.push_str(": ");
        for (c, end) in [(p, " there, "), (r, " here")] {
            let _ = match c {
                Some(&(_, rows, sum)) => write!(out, "{rows} rows, digest {sum:016x}"),
                None => write!(out, "no such collection"),
            };
            out.push_str(end);
        }
    }
    if differ > NAMED {
        let _ = write!(out, "; and {} more", differ - NAMED);
    }
    out
}

/// A primary's answer read (`crate::digest`'s JSON).
#[inline(never)]
fn read(body: &[u8]) -> Result<Answer, String> {
    let text = std::str::from_utf8(body).map_err(|e| e.to_string())?;
    let Value::Object(members) = parse(text).map_err(|e| e.to_string())? else {
        return Err("not an object".into());
    };
    let get = |k: &str| members.iter().find(|(n, _)| n == k).map(|(_, v)| v);
    let count = |v: Option<&Value>, what: &str| match v {
        Some(&Value::Int(n)) if n >= 0 => Ok(n as u64),
        _ => Err(format!("no {what}")),
    };
    let version = match get("version") {
        Some(&Value::Int(n)) => n,
        _ => return Err("no version".into()),
    };
    let lineage = match get("lineage") {
        Some(Value::Text(t)) => Some(parse_lineage(t).ok_or("a lineage that does not read")?),
        Some(Value::Null) => None,
        _ => return Err("no lineage".into()),
    };
    let seq = count(get("seq"), "seq")?;
    let Some(Value::Object(cs)) = get("collections") else {
        return Err("no collections".into());
    };
    let mut collections = Vec::with_capacity(cs.len());
    for (name, c) in cs {
        let Value::Object(c) = c else {
            return Err(format!("collection `{name}` is no object"));
        };
        let field = |k: &str| c.iter().find(|(n, _)| n == k).map(|(_, v)| v);
        let rows = count(field("rows"), "rows")?;
        let sum = match field("digest") {
            Some(Value::Text(t)) if t.len() == 16 => {
                u64::from_str_radix(t, 16).map_err(|e| e.to_string())?
            }
            _ => return Err(format!("collection `{name}` has no digest")),
        };
        collections.push((name.clone(), rows, sum));
    }
    Ok(Answer {
        version,
        lineage,
        seq,
        collections,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replication::comparisons;
    use fennec_core::prelude::Database;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::RwLock;

    fn run(db: &mut Database, q: &str) {
        db.execute(&fennec_ql::parse_one(q).unwrap()).unwrap();
    }

    /// A copy holding rows, and a follower of it, not started: the copy
    /// stands where it is, its only writer the test.
    fn copy() -> (Arc<RwLock<Database>>, Arc<Follower>) {
        let mut db = Database::new();
        run(&mut db, "create collection notes (title text, n int)");
        run(&mut db, "create collection empty (x int)");
        for i in (1..=6).rev() {
            run(
                &mut db,
                &format!(r#"put notes {{id: {i}, title: "t{i}", n: {i}}}"#),
            );
        }
        let db = Arc::new(RwLock::new(db));
        let f = Follower::new(
            "http://127.0.0.1:9",
            "t".into(),
            Arc::clone(&db),
            None,
            false,
        )
        .unwrap();
        (db, f)
    }

    /// The answer a primary holding what `db` holds gives at `seq`, as
    /// `crate::digest` writes it, `change` made to its rows' sums.
    fn answer(db: &RwLock<Database>, seq: u64, change: impl Fn(&str, u64) -> u64) -> Vec<u8> {
        let g = db.read().unwrap();
        let mut out = format!(r#"{{"version":1,"lineage":null,"seq":{seq},"collections":{{"#);
        for (i, (name, d)) in g.digest().unwrap().iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            let sum = change(name, d.sum);
            let _ = write!(
                out,
                r#""{name}":{{"rows":{},"digest":"{sum:016x}"}}"#,
                d.rows
            );
        }
        out.push_str("}}");
        out.into_bytes()
    }

    /// The same rows at the same change compare equal; one collection's
    /// sum another, a difference, counted; an answer at a change the copy
    /// stands past, passed over and counted. Each kept as the last for the
    /// status, at its change.
    #[test]
    fn a_copy_is_equal_differs_or_passed_over_and_counted() {
        let (db, f) = copy();
        let at = db.read().unwrap().change_seq();
        let wait = Duration::from_secs(60);
        let [made, skipped, mismatched] = comparisons();

        let same = answer(&db, at, |_, s| s);
        assert_eq!(once("", &f, wait, || Ok((200, same))), Some(Outcome::Equal));
        assert_eq!(comparisons(), [made + 1, skipped, mismatched]);
        let last = f.last_compared().unwrap();
        assert_eq!((last.seq, last.outcome), (at, Outcome::Equal));

        let other = answer(&db, at, |c, s| if c == "notes" { s ^ 1 } else { s });
        assert_eq!(
            once("", &f, wait, || Ok((200, other))),
            Some(Outcome::Differs)
        );
        assert_eq!(comparisons(), [made + 2, skipped, mismatched + 1]);
        assert_eq!(f.last_compared().unwrap().outcome, Outcome::Differs);

        // The primary's change named, the copy past it: never pinned where
        // it stands, whose rows are not the primary's at that change.
        let behind = answer(&db, at - 1, |_, s| s);
        assert_eq!(
            once("", &f, wait, || Ok((200, behind))),
            Some(Outcome::Skipped)
        );
        assert_eq!(comparisons(), [made + 2, skipped + 1, mismatched + 1]);
        let last = f.last_compared().unwrap();
        assert_eq!((last.seq, last.outcome), (at, Outcome::Skipped));

        assert_eq!(
            differences(
                &[("a".into(), 1, 2)],
                &[("a".into(), 1, 3), ("b".into(), 0, 0)]
            ),
            "\"a\": 1 rows, digest 0000000000000002 there, 1 rows, digest 0000000000000003 here; \
             \"b\": no such collection there, 0 rows, digest 0000000000000000 here"
        );
    }

    /// A primary from before the route -- 0.2.0 answers a path under
    /// `/_replication` it does not know so -- is told once: the copy goes
    /// on following, and no round asks it again.
    #[test]
    fn a_primary_answering_no_digest_is_asked_once() {
        let (_db, f) = copy();
        // Following a primary nothing answers for: running, reconnecting.
        f.start("fennec-replica-test".into()).unwrap();
        let asked = AtomicUsize::new(0);
        let old = || {
            asked.fetch_add(1, Ordering::SeqCst);
            Ok((404, br#"{"error":"path `/_replication/digest`"}"#.to_vec()))
        };
        let followers = [(String::new(), Arc::clone(&f))];
        for _ in 0..3 {
            round(&followers, Duration::from_secs(60), |_| old());
        }
        assert_eq!(asked.load(Ordering::SeqCst), 1);
        assert!(!f.asks_digest());
        assert_eq!(f.last_compared().unwrap().outcome, Outcome::Unanswered);
        assert!(f.running(), "the copy stopped following");
        f.halt();
    }

    /// Any other 404 -- a node that does not hold the tenant yet, which it
    /// will once the tenant is made there -- is no older primary: said, and
    /// asked again the next round. Taken for one, the copy was compared no
    /// more until its server restarted.
    #[test]
    fn a_404_that_is_not_an_older_primarys_is_asked_again() {
        let (_db, f) = copy();
        f.start("fennec-replica-test".into()).unwrap();
        let asked = AtomicUsize::new(0);
        let missing = || {
            asked.fetch_add(1, Ordering::SeqCst);
            Ok((
                404,
                br#"{"error":"no tenant `beta` on this node"}"#.to_vec(),
            ))
        };
        let followers = [(String::new(), Arc::clone(&f))];
        for _ in 0..3 {
            round(&followers, Duration::from_secs(60), |_| missing());
        }
        assert_eq!(asked.load(Ordering::SeqCst), 3);
        assert!(f.asks_digest());
        assert!(f.last_compared().is_none(), "{:?}", f.last_compared());
        f.halt();
    }

    /// A comparison's end is stamped by the engine's clock, which a
    /// simulation hands the thread (`--cfg fennec_sim`, CI's `sim` job).
    #[cfg(fennec_sim)]
    mod simulation {
        use super::*;

        #[test]
        fn a_comparisons_end_is_the_runs_clock() {
            let (_db, f) = copy();
            fennec_core::time::sim::set(1_700_000_000_123, 0);
            // Unanswered, which nothing counts: the other tests count.
            assert_eq!(told(&f, 3, Outcome::Unanswered), Outcome::Unanswered);
            fennec_core::time::sim::clear();
            let last = f.last_compared().unwrap();
            assert_eq!((last.seq, last.at_ms), (3, 1_700_000_000_123));
        }
    }
}
