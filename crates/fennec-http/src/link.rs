//! Links what a server's open left out of the graphs, beside the queries.
//!
//! A server opens its file with `fs::open_serving`: the vectors written
//! after the last graph that reached the file -- every vector, when there
//! is none to restore -- go into the arena unlinked, and `near` measures
//! each of them until they are linked. Linked at the open instead, they kept
//! the port closed for as long as they took: 18.4 s at 100 000 x 768 never
//! checkpointed, which opens in 0.23 s this way and is linked 19.2 s later.
//!
//! And it keeps its graphs in the file ([`keep`]), since it checkpoints only
//! on its way down: without them a crash after a long run left every vector
//! written since the start to link again. The same databases are looked at
//! for dead records past the policy ([`auto_compact`]), and compacted
//! beside the queries, since nothing else ever gives them back -- and for
//! graphs whose tombstones outnumber their live nodes, built again without
//! them ([`rebuild`]), so a collection whose vectors are written over keeps
//! its graph's heap and record bounded.

use fennec_core::engine::{
    compact_when_due_until, ended_by_image, CompactPolicy, Holds, Memory, AUTO_COMPACT_FLOOR,
    AUTO_COMPACT_RATIO, NO_ROOM,
};
use fennec_core::prelude::{Database, Error, Response};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Once, RwLock, Weak};
use std::time::{Duration, Instant};

/// How long a slice holds the write lock. Every query and write waits a
/// slice out; at 100 000 x 768 a node takes about 0.19 ms of the eight
/// threads' time, so a slice is 50 or so, and the linking as a whole took
/// 19.2 s against the open's 18.4.
const SLICE: Duration = Duration::from_millis(10);

/// Links the database's unlinked vectors on a thread of its own, a slice
/// at a time under the write lock, until none are left; `what` names the
/// database in the log. The thread holds the database only for a slice, so
/// a tenant closed meanwhile is let go of rather than kept open by it.
pub fn beside(what: &str, db: &Arc<RwLock<Database>>) {
    let total = db.read().unwrap_or_else(|e| e.into_inner()).unlinked();
    if total == 0 {
        return;
    }
    let weak = Arc::downgrade(db);
    let name = what.to_string();
    let started = std::thread::Builder::new()
        .name("fennec-link".into())
        .spawn(move || {
            crate::log!("{name}: linking {total} vectors into the graph beside the queries");
            let t0 = Instant::now();
            let mut nodes = 16;
            loop {
                let Some(db) = crate::held::beside(&weak) else {
                    return;
                };
                let mut g = crate::held::write(&db);
                // The pace is the linking's alone, not the wait for the lock.
                let t = Instant::now();
                let left = g.link_pending(nodes);
                let took = t.elapsed();
                drop(g);
                drop(db);
                if left == 0 {
                    crate::log!("{name}: {total} vectors linked in {:.1?}", t0.elapsed());
                    return;
                }
                // As many nodes as fit the slice at the pace just measured,
                // and no more than twice as many as the last: a node costs
                // more as the graph grows, and a pace measured over a small
                // one had the next slice hold the lock for 112 ms.
                let pace = took.as_secs_f64() / nodes as f64;
                let fit = (SLICE.as_secs_f64() / pace.max(1e-6)) as usize;
                nodes = fit.clamp(1, (2 * nodes).min(512));
                std::thread::yield_now();
            }
        });
    if let Err(e) = started {
        crate::log!("could not start linking {what}'s vectors: {e}; near measures them one by one");
    }
}

/// How often the keeper looks at the databases it keeps. A graph is due a
/// record only after thousands of changes, so a look costs a pass over the
/// indexes, nothing more, and a crash between two looks leaves at most
/// what a few seconds wrote beyond the due point to link again.
const KEEP_EVERY: Duration = Duration::from_secs(5);

/// A database's byte quota as it stands, 0 for none: a tenant's
/// (`crate::quota`), read at each look since it may be set meanwhile.
pub type Bytes = Arc<dyn Fn() -> u64 + Send + Sync>;

/// The databases the keeper appends graphs for, each named for the log,
/// with its byte quota where it is held to one.
type Kept = (String, Weak<RwLock<Database>>, Option<Bytes>);
static KEPT: Mutex<Vec<Kept>> = Mutex::new(Vec::new());
static KEEPER: Once = Once::new();

/// Keeps the database's graphs in its file: every few seconds one thread,
/// for every database the process serves, appends each graph that changed
/// enough since it last reached the file (`Database::save_graphs`), under
/// the read lock. A crash then links only what was written after it. The
/// thread holds a database only while it looks, so a tenant closed
/// meanwhile is let go of. Another compacts each where the policy says
/// ([`auto_compact`]) and builds again each graph whose tombstones
/// outnumber its live nodes ([`rebuild`]), whose record the keeper's next
/// look appends.
pub fn keep(what: &str, db: &Arc<RwLock<Database>>) {
    keep_held(what, db, None);
}

/// [`keep`], for a database held to a byte quota: compacted once its file
/// nears the quota and an eighth of the quota is dead ([`quota_policy`]),
/// as well as by the policy every file is.
pub fn keep_held(what: &str, db: &Arc<RwLock<Database>>, bytes: Option<Bytes>) {
    KEPT.lock().unwrap_or_else(|e| e.into_inner()).push((
        what.to_string(),
        Arc::downgrade(db),
        bytes,
    ));
    COMPACTER.call_once(|| {
        let started = std::thread::Builder::new()
            .name("fennec-compact".into())
            .spawn(|| loop {
                std::thread::sleep(fennec_core::engine::AUTO_COMPACT_EVERY);
                let policy = *POLICY.lock().unwrap_or_else(|e| e.into_inner());
                let kept = KEPT.lock().unwrap_or_else(|e| e.into_inner()).clone();
                // Asked of the system once a pass: on Linux a few files of
                // /proc and the cgroup's read, for every database a node
                // serves.
                let memory = policy.map(|p| fennec_core::engine::memory(&p));
                let mut looked = Vec::with_capacity(kept.len());
                for (what, db, bytes) in kept {
                    // Marked before the pickup: a let-go from here on
                    // stops the compact and the rebuild below, taken back
                    // before their next look or not (`held::stops_since`).
                    let since = crate::held::mark();
                    if let Some(db) = crate::held::beside(&db) {
                        if let (Some(policy), Some(memory)) = (policy, memory) {
                            let quota = bytes.map_or(0, |b| b());
                            let policy = quota_policy(&db, quota).unwrap_or(policy);
                            compact(&what, &db, since, &policy, memory);
                        }
                        // After the compact, on its thread: a compact due
                        // rebuilds every worn graph itself, and a rebuild
                        // running beside it would hold off a quota's
                        // compact (`maintaining`) for its whole build.
                        rebuild(&what, &db, since);
                        looked.push(what);
                    }
                }
                // A database let go of -- a tenant deleted, or closed until
                // its next open -- takes its refusal with it.
                gone_refusals(
                    &mut REFUSED.lock().unwrap_or_else(|e| e.into_inner()),
                    &looked,
                );
            });
        if let Err(e) = started {
            crate::log!("could not start compacting the files: {e}");
        }
    });
    KEEPER.call_once(|| {
        let started = std::thread::Builder::new()
            .name("fennec-graphs".into())
            .spawn(|| loop {
                std::thread::sleep(KEEP_EVERY);
                let kept = {
                    let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
                    kept.retain(|(_, db, _)| db.strong_count() > 0);
                    kept.clone()
                };
                for (what, db, _) in kept {
                    if let Some(db) = crate::held::beside(&db) {
                        save(&what, &db);
                    }
                }
            });
        if let Err(e) = started {
            crate::log!("could not start keeping the graphs in the files: {e}");
        }
    });
}

/// Builds again beside the queries each graph of `db` whose tombstones
/// outnumber its live nodes, without them (`Database::rebuild_worn`), and
/// says so: on the compacter's thread, one database at a time as its
/// compacts are -- a rebuild takes as long as a graph's build, 50 s at
/// 100 000 x 768, and on the keeper's thread it held every other
/// database's graph saves back as long -- and on a replica as on its
/// primary: a replica applies every write its primary takes, each vector
/// written over a tombstone in its graph too, which is its own and sent to
/// none, as it compacts its own file. Looked at as `save` looks, a database
/// whose lock is taken passed over until the next look. It gives up at its
/// next step once the database is let go of -- a tenant released for a
/// delete or a follow, one closing, the shutdown -- rather than hold it,
/// and its file's lock, for the whole build: let go at any instant since
/// `since`, the compacter's pickup, even if taken back before that step
/// (`held::stops_since`); the graph stands as the writes left it, and
/// nothing is said.
pub(crate) fn rebuild(what: &str, db: &Arc<RwLock<Database>>, since: crate::held::Mark) {
    let due = match db.try_read() {
        Ok(g) => g.rebuild_due(),
        Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner().rebuild_due(),
        Err(std::sync::TryLockError::WouldBlock) => return,
    };
    if !due {
        return;
    }
    let t = Instant::now();
    let stop = || crate::held::stops_since(db, since);
    let Some((r, holds)) = Database::rebuild_worn_until(db, &stop) else {
        return;
    };
    match r {
        Ok(Response::Ok(done)) => said_beside(what, format_args!("{done}"), t.elapsed(), &holds),
        Ok(_) => {}
        // Refused -- a collection changed while its graph was built, a
        // storage error meanwhile -- it placed no graph: each stands as the
        // writes left it, and the next look tries again.
        Err(e) => crate::log!("{what}: could not rebuild the graphs: {e}"),
    }
}

/// Appends what of `db`'s graphs is due, and pushes it to disk once the
/// lock is let go.
fn save(what: &str, db: &RwLock<Database>) {
    // The graphs as they stand for what has landed: a block is open only
    // under the write lock, so a read lock finds none. A database whose
    // lock is taken is looked at again at the next look rather than waited
    // for: a block of 100 000 128-dim vectors loaded with the graph kept
    // held the keeper 3.0 to 4.3 s, and every other database it keeps
    // with it.
    let g = match db.try_read() {
        Ok(g) => g,
        Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => return,
    };
    if !g.graphs_due() {
        return;
    }
    let t = Instant::now();
    let saved = g.save_graphs();
    let held = t.elapsed();
    drop(g);
    let r = saved.and_then(|(n, durable)| {
        durable.map_or(Ok(()), |d| d())?;
        Ok(n)
    });
    match r {
        Ok(n) => crate::log!(
            "{what}: {n} graph{} written into the file, {held:.1?} under the read lock",
            if n == 1 { "" } else { "s" }
        ),
        Err(e) => {
            crate::log!("{what}: could not write the graphs into the file: {e}");
            db.write().unwrap_or_else(|e| e.into_inner()).fail(&e);
        }
    }
}

/// When a file the process serves is compacted on its own: `--auto-compact`,
/// half of it dead and 64 MB unless told, `None` for never.
static POLICY: Mutex<Option<CompactPolicy>> = Mutex::new(Some(CompactPolicy {
    ratio: AUTO_COMPACT_RATIO,
    floor: AUTO_COMPACT_FLOOR,
    memory: true,
}));
static COMPACTER: Once = Once::new();

/// The compacts the process ran on its own, for `/_metrics`.
pub static AUTO_COMPACTIONS: AtomicU64 = AtomicU64::new(0);

/// The compacts the process tried on its own and was refused, for
/// `/_metrics`: one the next look meets again -- dead records stay due --
/// is counted each time and logged once (`REFUSED`).
pub static AUTO_COMPACTIONS_REFUSED: AtomicU64 = AtomicU64::new(0);

/// Each database's last refusal logged, by what the log names it: a
/// refusal the next look meets again in the same words is not logged
/// again, five seconds after it, for as long as it stands. A compact that
/// runs takes its database's off, and a database let go of takes its own
/// ([`gone_refusals`]).
static REFUSED: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

/// `refused` holding only the refusals of databases a pass looked at
/// (`looked`): the entry of one let go of -- a tenant deleted while its
/// refusal stood -- was kept for the process's life. One closed and opened
/// again logs a refusal that stands once more, as news after an open.
fn gone_refusals(refused: &mut Vec<(String, String)>, looked: &[String]) {
    refused.retain(|(what, _)| looked.contains(what));
}

/// What of a refusal's words tells whether it is news: one for room on
/// the volume ([`NO_ROOM`]) by that alone, its numbers -- its new file's
/// bytes and the volume's free ones, which every write and every other
/// file moves -- left out. Compared whole, a server short of room under
/// 20 writes a second logged it again at every look, 5 s apart, and a
/// node as many lines as it had such tenants.
fn refusal_kind(why: &str) -> &str {
    match why.find(NO_ROOM) {
        Some(at) => &why[..at + NO_ROOM.len()],
        None => why,
    }
}

/// Whether `what`'s refusal `why` is news: not the one logged last for it.
/// `None` takes the one logged off, as a compact that ran does.
fn refusal_is_news(what: &str, why: Option<&str>) -> bool {
    let mut refused = REFUSED.lock().unwrap_or_else(|e| e.into_inner());
    let at = refused.iter().position(|(w, _)| w == what);
    match (at, why) {
        (Some(i), None) => {
            refused.swap_remove(i);
            false
        }
        (None, None) => false,
        (Some(i), Some(why)) if refused[i].1 == why => false,
        (Some(i), Some(why)) => {
            refused[i].1 = why.to_string();
            true
        }
        (None, Some(why)) => {
            refused.push((what.to_string(), why.to_string()));
            true
        }
    }
}

/// Sets when the files the process serves are compacted on their own, or
/// that they never are.
pub fn auto_compact(policy: Option<CompactPolicy>) {
    *POLICY.lock().unwrap_or_else(|e| e.into_inner()) = policy;
}

/// When a file held to a byte quota of `quota` is compacted, where it is
/// held to one: once it stands within a quarter of the quota and an eighth
/// of the quota is dead. The policy every file has waits for 64 MB dead,
/// and a tenant's writes refused at a 10 MB quota would have waited for a
/// compact that never came, however much it deleted; an eighth keeps a
/// compact from rewriting the file for a few bytes. `None` leaves the file
/// to the policy every file has.
pub fn quota_policy(db: &RwLock<Database>, quota: u64) -> Option<CompactPolicy> {
    if quota == 0 {
        return None;
    }
    let file = db.read().unwrap_or_else(|e| e.into_inner()).garbage().file;
    (file >= quota - quota / 4).then_some(CompactPolicy {
        ratio: f64::MIN_POSITIVE,
        floor: (quota / 8).max(1),
        memory: true,
    })
}

/// The line a compact or a `create index` run beside the database writes,
/// one shape whoever ran it: `<what>: <done> in <took>, the lock held
/// <longest> at most (<each hold>)` -- `--auto-compact`'s naming the file or
/// the tenant, a statement's naming itself (`compact`, `create index`) and
/// its request id after. The longest hold first, then each: every one held
/// every writer, and every reader behind a waiting writer. Where the line
/// said the swap's alone, a graph's rebuild under the read lock held a
/// soak's server 5-6 s and its log said 4 ms. The holds are the ones its
/// own maintenance handed back ([`fennec_core::prelude::Database::maintain_held`]).
/// Then each graph a compact kept as it stood, rather than its rebuilt one
/// -- ``; graph `docs.v` kept, 412 behind`` -- since a sustained ingest of
/// vectors may keep it every time, its tombstones growing until a quieter
/// compact, and nothing else says so.
pub(crate) fn said_beside(what: &str, done: std::fmt::Arguments, took: Duration, holds: &Holds) {
    let kept: String = holds.kept.iter().map(|k| format!("; {k}")).collect();
    crate::log!(
        "{what}: {done} in {took:.1?}, the lock held {:.1?} at most ({holds}){kept}",
        holds.longest()
    );
}

/// Compacts `db` beside the queries if its dead records are past the
/// policy: one database at a time, on a thread of its own rather than the
/// graph keeper's, since a compact of a gigabyte takes seconds and the
/// graphs of every other database would wait them out -- as a rebuild of
/// a worn graph would, which runs here too ([`rebuild`]). A replica and a
/// following tenant compact too -- a compact changes no document, and
/// their files grow with every update their primary sends -- and an image
/// a replica adopts meanwhile ends the compact at its next look rather
/// than be written over, logged as given up, no refusal ([`taken`]). Its
/// graph phase gives up at its next step once the database is let go of
/// at any instant since `since`, the compacter's pickup, as a rebuild does
/// (`held::stops_since`), and the compact ends there, nothing written and
/// nothing said: it rebuilds every graph with a tombstone, worn or not,
/// and a delete, a close or the shutdown otherwise waited the build out.
/// How it took the compact's end, `None` where none was due or it gave up
/// in its graph phase.
pub(crate) fn compact(
    what: &str,
    db: &Arc<RwLock<Database>>,
    since: crate::held::Mark,
    policy: &CompactPolicy,
    memory: Memory,
) -> Option<Taken> {
    let before = db.read().unwrap_or_else(|e| e.into_inner()).garbage().file;
    let t = Instant::now();
    let stop = || {
        // A test's hold at each of the compact's looks, between two of its
        // steps.
        #[cfg(test)]
        crate::tenants::held_at(&format!("{what}#stop"));
        crate::held::stops_since(db, since)
    };
    let (r, holds) = compact_when_due_until(db, policy, memory, &stop)?;
    Some(taken(what, db, r.map(|_| before), t.elapsed(), &holds))
}

/// How [`compact`] took a compact's end, handed back for a test to read:
/// what `/_metrics` counted it as, and the line it logged where it was not
/// a compaction's own ([`said_beside`]) -- `None` for a refusal logged
/// already.
#[derive(Debug, PartialEq)]
pub(crate) enum Taken {
    Compacted,
    GivenUp(String),
    Refused(Option<String>),
}

/// Counts and logs a compact's end: `r` the file's bytes before it, or
/// its refusal; `took` its time.
fn taken(
    what: &str,
    db: &RwLock<Database>,
    r: Result<u64, Error>,
    took: Duration,
    holds: &Holds,
) -> Taken {
    match r {
        // An image took the database's place meanwhile -- a replica's, its
        // primary's: the compact ended at its next look, nothing of it
        // kept, and the database it compacted is gone. No refusal that
        // stands: the next look asks of the image whether one is due.
        // Told by what the compact returned: any error after an image
        // adopted, as the count of them said it, took a side file the disk
        // refused during one for the image's, uncounted.
        Err(e) if ended_by_image(&e) => {
            let line = format!(
                "{what}: compaction given up after {took:.1?}: an image replaced the database \
                 while it ran, and nothing of the compaction was kept"
            );
            crate::log!("{line}");
            Taken::GivenUp(line)
        }
        Ok(before) => {
            AUTO_COMPACTIONS.fetch_add(1, Ordering::Relaxed);
            refusal_is_news(what, None);
            let after = db.read().unwrap_or_else(|e| e.into_inner()).garbage();
            said_beside(
                what,
                format_args!(
                    "compacted, {:.1} MB -> {:.1} MB",
                    before as f64 / 1e6,
                    after.file as f64 / 1e6
                ),
                took,
                holds,
            );
            Taken::Compacted
        }
        // Put back as it was: the next look tries again. A compact is
        // refused for nothing a document holds (a document it cannot read
        // is copied as it is), but a refusal that stands -- a location
        // outside the file it maps, a side file the disk will not take --
        // would be met every look: counted each time, and logged once in
        // its words until it changes or a compact runs -- one for room
        // until its kind does, whatever its numbers (`refusal_kind`).
        Err(e) => {
            AUTO_COMPACTIONS_REFUSED.fetch_add(1, Ordering::Relaxed);
            let why = e.to_string();
            let line = refusal_is_news(what, Some(refusal_kind(&why))).then(|| {
                format!(
                    "{what}: could not compact: {why} (tried again at every look, logged again \
                     once the refusal changes)"
                )
            });
            if let Some(line) = &line {
                crate::log!("{line}");
            }
            Taken::Refused(line)
        }
    }
}

#[cfg(test)]
mod tests {
    /// A refusal that stands is logged once, again only once its words
    /// change, and once more after a compact ran.
    #[test]
    fn a_refusal_that_stands_is_news_once() {
        let what = "a database no other test names";
        assert!(super::refusal_is_news(what, Some("damaged")));
        assert!(!super::refusal_is_news(what, Some("damaged")));
        assert!(super::refusal_is_news(what, Some("the disk is full")));
        assert!(!super::refusal_is_news(what, Some("the disk is full")));
        assert!(!super::refusal_is_news(what, None));
        assert!(super::refusal_is_news(what, Some("the disk is full")));
        super::refusal_is_news(what, None);
    }

    /// A pass keeps the refusals of the databases it looked at alone: a
    /// tenant deleted while its refusal stood leaves none behind.
    #[test]
    fn a_database_let_go_of_takes_its_refusal_with_it() {
        let entry = |w: &str| (w.to_string(), "damaged".to_string());
        let mut refused = vec![entry("tenant a"), entry("tenant b"), entry("db.fennec")];
        super::gone_refusals(&mut refused, &["db.fennec".into(), "tenant a".into()]);
        assert_eq!(refused, [entry("tenant a"), entry("db.fennec")]);
        super::gone_refusals(&mut refused, &[]);
        assert!(refused.is_empty());
    }

    /// A compact on its own whose new file the volume has no room for is
    /// refused before its graph phase -- nothing written beside the file --
    /// counted at every look and logged once in its words, which name the
    /// room asked and the room free, the database as it was: a sink whose
    /// volume says it has 64 bytes. Logged once though a write between two
    /// looks changed the room the next one asked.
    #[test]
    fn a_compact_with_no_room_is_refused_counted_and_logged_once() {
        use super::{compact, Taken, AUTO_COMPACTIONS_REFUSED, NO_ROOM};
        use fennec_core::engine::{CompactPolicy, Memory, Sink};
        use fennec_core::prelude::Database;
        use std::sync::atomic::Ordering::Relaxed;
        use std::sync::{Arc, RwLock};
        struct Full(std::path::PathBuf);
        impl Sink for Full {
            fn append(&mut self, _: &[u8]) -> fennec_core::error::Result<()> {
                Ok(())
            }
            fn rewrite(&mut self, _: &[u8]) -> fennec_core::error::Result<()> {
                panic!("a compact with no room wrote its file")
            }
            fn side(&self) -> Option<std::path::PathBuf> {
                Some(self.0.clone())
            }
            fn free_bytes(&self) -> Option<u64> {
                Some(64)
            }
        }
        let side = std::env::temp_dir().join(format!("fennec-link-full-{}", std::process::id()));
        let mut db = Database::with_sink(Box::new(Full(side.clone())));
        for q in [
            "create collection docs (n int)",
            "put docs {n: 1}",
            "put docs {id: 1, n: 2}",
        ] {
            db.execute(&fennec_ql::parse_one(q).expect("parsed"))
                .expect("ran");
        }
        let (file, kept) = db.compact_room(None);
        let db = Arc::new(RwLock::new(db));
        let policy = CompactPolicy {
            ratio: 0.0,
            floor: 0,
            memory: false,
        };
        let what = "a test's full volume";
        let refused = AUTO_COMPACTIONS_REFUSED.load(Relaxed);
        let first = compact(what, &db, crate::held::mark(), &policy, Memory::default());
        assert_eq!(
            first,
            Some(Taken::Refused(Some(format!(
                "{what}: could not compact: io error: {NO_ROOM}: its new file takes up to {file} \
                 bytes beside the old one and {kept} more are kept free for the writes meanwhile, \
                 {} in all, and the volume has 64 free (tried again at every look, logged again \
                 once the refusal changes)",
                file + kept
            ))))
        );
        assert!(AUTO_COMPACTIONS_REFUSED.load(Relaxed) > refused);
        let refused = AUTO_COMPACTIONS_REFUSED.load(Relaxed);
        // A write moves the room the next look asks, and the next look
        // meets the refusal again: counted, not logged.
        db.write()
            .expect("lock")
            .execute(&fennec_ql::parse_one("put docs {n: 3}").expect("parsed"))
            .expect("written");
        let asked = db.read().expect("lock").compact_room(None).0;
        assert_ne!(asked, file, "the room asked moved");
        assert_eq!(
            compact(what, &db, crate::held::mark(), &policy, Memory::default()),
            Some(Taken::Refused(None))
        );
        assert!(AUTO_COMPACTIONS_REFUSED.load(Relaxed) > refused);
        let g2 = db.read().expect("lock");
        assert_eq!((g2.compactions(), g2.failure()), (0, None));
        assert!(!side.exists(), "nothing written beside the file");
        drop(g2);
        super::refusal_is_news(what, None);
    }

    /// A compact an image ended is logged as given up and counted as no
    /// refusal, told by what the compact returned: a mapped replica's,
    /// its primary's image adopted as it ran. A storage error met once an
    /// image came in is the disk's, logged in its words and counted -- as
    /// the count of images adopted told them apart, it read as the
    /// image's, its cause lost and the refusal uncounted -- and so is
    /// every other query error a compact ends with: the image's is told by
    /// its words, not by its kind.
    #[test]
    fn an_image_s_end_is_given_up_and_a_storage_error_refused() {
        use super::{taken, Taken, AUTO_COMPACTIONS, AUTO_COMPACTIONS_REFUSED};
        use fennec_core::engine::{ended_by_image, Holds};
        use fennec_core::prelude::{Database, Error};
        use std::sync::atomic::Ordering::Relaxed;
        use std::sync::{Arc, RwLock};
        use std::time::Duration;
        struct Gone(std::path::PathBuf);
        impl Drop for Gone {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let dir =
            Gone(std::env::temp_dir().join(format!("fennec-link-image-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&dir.0);
        std::fs::create_dir_all(&dir.0).expect("a directory");
        let run = |db: &mut Database, q: &str| {
            db.execute(&fennec_ql::parse_one(q).expect("parsed"))
                .expect("ran");
        };
        let mut primary = Database::new();
        run(&mut primary, "create collection docs (n int)");
        run(&mut primary, "put docs {n: 1}");
        let image = primary.snapshot();
        let mut db = fennec_core::fs::open(dir.0.join("replica.fennec")).expect("opened");
        run(&mut db, "create collection docs (n int)");
        for n in 0..200 {
            run(&mut db, &format!("put docs {{n: {n}}}"));
        }
        let lock = Arc::new(RwLock::new(db));
        let compact = fennec_ql::parse_one("compact").expect("parsed");
        let mut adopted = false;
        let r = Database::maintain_with(&lock, &compact, &mut || {
            if !std::mem::replace(&mut adopted, true) {
                let mut fresh = Database::new();
                fresh.load(&image).expect("loaded");
                let mut g = lock.write().expect("no lock held");
                g.adopt(fresh, &image).expect("adopted");
            }
        })
        .expect("a compact");
        assert!(adopted);
        let e = r.expect_err("ended by the image");
        assert!(ended_by_image(&e), "{e}");
        let (what, took) = ("a test's replica", Duration::from_millis(12));
        let counts = || {
            (
                AUTO_COMPACTIONS.load(Relaxed),
                AUTO_COMPACTIONS_REFUSED.load(Relaxed),
            )
        };
        let before = counts();
        match taken(what, &lock, Err(e), took, &Holds::default()) {
            Taken::GivenUp(line) => assert_eq!(
                line,
                "a test's replica: compaction given up after 12.0ms: an image replaced the \
                 database while it ran, and nothing of the compaction was kept"
            ),
            other => panic!("{other:?}"),
        }
        assert_eq!(counts(), before, "counted: compacted, refused");
        // The disk full as an image came in: the disk's refusal.
        assert_eq!(lock.read().expect("lock").adoptions(), 1);
        let full = Error::Io("No space left on device (os error 28)".into());
        assert!(!ended_by_image(&full));
        let refused = AUTO_COMPACTIONS_REFUSED.load(Relaxed);
        let what = "a test's full replica";
        match taken(what, &lock, Err(full), took, &Holds::default()) {
            Taken::Refused(Some(line)) => assert!(
                line.starts_with(
                    "a test's full replica: could not compact: io error: No space left on device"
                ),
                "{line}"
            ),
            other => panic!("{other:?}"),
        }
        assert!(AUTO_COMPACTIONS_REFUSED.load(Relaxed) > refused);
        super::refusal_is_news(what, None);
        // A query error of the compact's own, not the image's: a refusal.
        let changed = Error::Query(
            "the collections changed while they were compacted; run `compact` again".into(),
        );
        assert!(!ended_by_image(&changed));
        let refused = AUTO_COMPACTIONS_REFUSED.load(Relaxed);
        let what = "a test's changed replica";
        match taken(what, &lock, Err(changed), took, &Holds::default()) {
            Taken::Refused(Some(line)) => assert_eq!(
                line,
                "a test's changed replica: could not compact: query error: the collections \
                 changed while they were compacted; run `compact` again (tried again at every \
                 look, logged again once the refusal changes)"
            ),
            other => panic!("{other:?}"),
        }
        assert!(AUTO_COMPACTIONS_REFUSED.load(Relaxed) > refused);
        super::refusal_is_news(what, None);
    }
}
