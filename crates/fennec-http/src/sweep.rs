//! Deletes the rows past their time (`@ttl`) on a primary.
//!
//! A read leaves an expired row out at once (`Database::alive`), so the
//! sweep is not what makes expiry exact; it is what gives the space back.
//! Both judge a row's time by its database's clock (`Database::now_ms`:
//! `set_clock`'s time, else the system's), so a pass never deletes a row a
//! read still answers.
//! Once a minute one thread looks at every database the process serves and
//! deletes, a batch at a time, the rows of each collection whose rows
//! expire: found under the read lock (`Database::expired`, a range of the
//! field's ordered index), deleted under the write lock as one block of
//! ordinary deletes (`Database::sweep`), so a replica, `/_changes`, an
//! archive and a subscriber see each as any delete. A replica never
//! sweeps -- its writes come from its primary, whose sweep it applies --
//! and neither does a following tenant, nor the browser, which has no
//! server to sweep for it.
//!
//! A row is swept once it has been past its time for a sweep's period
//! ([`GRACE`]), not at the first pass after it: until then `expired()`
//! reads it, so a reaper that comes by once a minute sees every row past
//! its time before it goes -- a hold's money, a reservation's stock -- and
//! gives it back. Swept at the first pass, a row that lapsed a moment
//! before it was gone unseen whatever the reaper's period.
//!
//! A tenant is swept through its fence, a batch at a time, as a request
//! writes ([`crate::tenants::Fence`]): a frozen one -- a move's source --
//! is passed over, and a freeze waits for a batch under way, so no sweep
//! lands after the export its target was made from. Swept there, the
//! source stood a change past the copy a router compares it to before the
//! flip, and the move was undone (`fennec-shard`'s `Router::compared`).
//! And a database is first swept a period after it was given the sweeper
//! ([`due`]): a move's target is opened by that comparison's own digest,
//! its walk pinned a moment after the open.

use crate::tenants::Fence;
use fennec_core::prelude::Database;
use std::sync::{Arc, Mutex, Once, RwLock, Weak};
use std::time::{Duration, Instant};

/// How often the sweeper looks. A row past its time is out of every read
/// already; this is how long its bytes stay before they are deleted.
const SWEEP_EVERY: Duration = Duration::from_secs(60);

/// How many rows a batch deletes under the write lock: every read and write
/// waits a batch out. 100 000 expired rows of a session's size, out of a
/// file of 200 000, went in batches of 1 000 holding the lock 1.06 ms at
/// the median and 2.3 at most, 0.56 s in all with an fsync a batch; in
/// batches of 10 000, 13.9 ms at the median, and of 100, 0.16 ms but 6.0 s
/// in all, each batch finding its rows again (`make ttl-bench`).
pub const BATCH: usize = 1_000;

/// How long past its time a row stays for a reaper before the sweep
/// deletes it: a sweep's period, so a reaper as frequent finds every one.
pub const GRACE: Duration = SWEEP_EVERY;

/// A database the sweeper looks at: named for the log, held weakly, a
/// tenant's fence, and when it was given the sweeper.
#[derive(Clone)]
struct Watched {
    what: String,
    db: Weak<RwLock<Database>>,
    fence: Option<Arc<Fence>>,
    since: Instant,
}

/// The databases the sweeper looks at.
static SWEPT: Mutex<Vec<Watched>> = Mutex::new(Vec::new());
static SWEEPER: Once = Once::new();

/// Sweeps `db`, a file's, with every other database the process serves,
/// once a minute. The thread holds a database only while it sweeps it, so
/// a tenant closed meanwhile is let go of.
pub fn watch(what: &str, db: &Arc<RwLock<Database>>) {
    watched(what, db, None);
}

/// [`watch`] of a tenant's database, each batch swept through its
/// `fence` ([`pass_held`]).
pub(crate) fn watch_tenant(what: &str, db: &Arc<RwLock<Database>>, fence: &Arc<Fence>) {
    watched(what, db, Some(Arc::clone(fence)));
}

fn watched(what: &str, db: &Arc<RwLock<Database>>, fence: Option<Arc<Fence>>) {
    SWEPT
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(Watched {
            what: what.to_string(),
            db: Arc::downgrade(db),
            fence,
            since: Instant::now(),
        });
    SWEEPER.call_once(|| {
        let started = std::thread::Builder::new()
            .name("fennec-sweep".into())
            .spawn(|| loop {
                std::thread::sleep(SWEEP_EVERY);
                let swept = {
                    let mut swept = SWEPT.lock().unwrap_or_else(|e| e.into_inner());
                    swept.retain(|w| w.db.strong_count() > 0);
                    due(&swept, Instant::now())
                };
                for w in swept {
                    if let Some(db) = crate::held::beside(&w.db) {
                        pass_held(&w.what, &db, GRACE, w.fence.as_deref());
                    }
                }
            });
        if let Err(e) = started {
            crate::log!("could not start sweeping expired rows: {e}");
        }
    });
}

/// What a look at `now` sweeps: each database given the sweeper a period
/// before at least, so one is first swept between one period and two
/// after it opened. A tenant opens for whatever asks it first, and a
/// move's target for the digest its router compares to the frozen
/// source's (`fennec-shard`'s `Router::compared`), the walk pinned a
/// moment after the open: swept in that moment, the target stood a change
/// ahead of its source and the move was undone. A file's server is given
/// it as it starts, a period before the first look.
fn due(watched: &[Watched], now: Instant) -> Vec<Watched> {
    (watched.iter())
        .filter(|w| now.saturating_duration_since(w.since) >= SWEEP_EVERY)
        .cloned()
        .collect()
}

/// One sweep of `db`, now: every collection whose rows expire, a batch at
/// a time until none past its time is left. How many rows it deleted.
pub fn pass(what: &str, db: &RwLock<Database>) -> usize {
    pass_after(what, db, Duration::ZERO)
}

/// [`pass`] of the rows past their time by `grace` at least.
pub fn pass_after(what: &str, db: &RwLock<Database>, grace: Duration) -> usize {
    pass_held(what, db, grace, None)
}

/// [`pass_after`], each batch -- its find, its delete and its sync --
/// holding `fence` as a request holds its tenant's ([`Fence::enter`]): a
/// tenant frozen is passed over, and a freeze waits for a batch under way
/// to land, so none lands on a move's source after its export.
pub(crate) fn pass_held(
    what: &str,
    db: &RwLock<Database>,
    grace: Duration,
    fence: Option<&Fence>,
) -> usize {
    let collections = {
        let g = crate::held::read(db);
        // Its writes come from its primary, which sweeps.
        if g.history().following {
            return 0;
        }
        g.expiring()
    };
    let mut total = 0;
    for c in collections {
        loop {
            // A freeze sets the flag and then waits for the gate: a batch
            // holding it lands before the freeze returns, one after sees
            // the flag.
            let _gate = fence.map(Fence::enter);
            if fence.is_some_and(Fence::is_frozen) {
                return total;
            }
            // Past its time by its database's clock (`Database::now_ms`),
            // the one its reads leave the row out by. Read from the
            // system's while a moved clock -- `test-clock`'s, a
            // simulation's -- stood behind it, a pass deleted rows those
            // reads still answered: an idempotency key among them, kept by
            // that clock, so the resend it held ran again (#843's review).
            let (now, found) = {
                let g = crate::held::read(db);
                let now = g.now_ms().unwrap_or(0) - grace.as_millis() as i64;
                (now, g.expired(&c, now, BATCH))
            };
            let ids = match found {
                Ok(ids) => ids,
                Err(e) => {
                    crate::log!("{what}: could not find `{c}`'s expired rows: {e}");
                    break;
                }
            };
            if ids.is_empty() {
                break;
            }
            let t = Instant::now();
            let swept = {
                let mut g = crate::held::write(db);
                g.sweep(&c, now, &ids)
                    .and_then(|n| g.flush().map(|durable| (n, durable)))
            };
            let held = t.elapsed();
            match swept {
                Ok((n, durable)) => {
                    // The deletes reach a replica once an fsync covers them,
                    // as any write does: run once the lock is let go.
                    if let Some(d) = durable {
                        if let Err(e) = d() {
                            crate::log!("{what}: sync error after a sweep: {e}");
                            crate::held::write(db).fail(&e);
                            return total;
                        }
                    }
                    total += n;
                    if n > 0 && held > Duration::from_millis(50) {
                        crate::log!("{what}: {n} expired rows of `{c}` swept, {held:.1?} under the write lock");
                    }
                }
                // A lapsed lease, a storage error, a replica promoted away:
                // the next pass finds the rows again.
                Err(e) => {
                    crate::log!("{what}: could not sweep `{c}`: {e}");
                    break;
                }
            }
            if ids.len() < BATCH {
                break;
            }
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A database is swept a period after it was given the sweeper, never
    /// at the look that comes first: a move's target, opened by the digest
    /// its router compares, stands where its walk was pinned.
    #[test]
    fn a_database_is_first_swept_a_period_after_it_was_given() {
        let db = Arc::new(RwLock::new(Database::new()));
        let at = Instant::now();
        let given = |since| Watched {
            what: "test".into(),
            db: Arc::downgrade(&db),
            fence: None,
            since,
        };
        let watched = [given(at), given(at + SWEEP_EVERY / 2)];
        let swept = |now| {
            due(&watched, now)
                .iter()
                .map(|w| w.since)
                .collect::<Vec<_>>()
        };
        assert!(swept(at).is_empty());
        assert!(swept(at + SWEEP_EVERY - Duration::from_millis(1)).is_empty());
        assert_eq!(swept(at + SWEEP_EVERY), [at]);
        assert_eq!(swept(at + SWEEP_EVERY * 3 / 2), [at, at + SWEEP_EVERY / 2]);
    }

    /// A pass judges a row's time by its database's clock, the one a read
    /// leaves the row out by: set two days behind the system's, a row
    /// written at the database's time, which a read answers, stays; set two
    /// days ahead, a row of the system's time, which a read leaves out,
    /// goes. By the system's clock, the first went and the second stayed.
    #[test]
    fn a_pass_judges_a_row_by_its_databases_clock() {
        use fennec_core::value::Value;
        const DAY: i64 = 86_400_000;
        let system = fennec_core::time::now_ms().unwrap();
        for (shift, at, swept) in [(-2 * DAY, system - 2 * DAY, 0), (2 * DAY, system, 1)] {
            let db = RwLock::new(Database::new());
            let count = |db: &RwLock<Database>| {
                let stmt = fennec_ql::parse_one("get s count").unwrap();
                let r = db.read().unwrap().query(&stmt, &[]).unwrap();
                r.rows().unwrap().rows[0].values[0].clone()
            };
            {
                let mut g = db.write().unwrap();
                g.set_clock(Some(system + shift));
                for q in [
                    "create collection s (at timestamp @ttl(1d))".to_string(),
                    format!("put s {{at: {at}}}"),
                ] {
                    g.execute(&fennec_ql::parse_one(&q).unwrap()).unwrap();
                }
            }
            let read = count(&db);
            assert_eq!(read, Value::Int(1 - swept as i64), "shift {shift}");
            assert_eq!(pass("test", &db), swept, "shift {shift}");
            assert_eq!(count(&db), read, "shift {shift}: what a read answers");
        }
    }
}
