//! The dead bytes a file holds, and when a compact is due to give them back.
//!
//! Every write appends its record at the file's end, and the version it
//! replaced -- or the document it deleted -- stays where it was, dead, until
//! a `compact` writes the live records into a new file. Nothing compacted on
//! its own: under YCSB's updates, 1 000 000 records of about 1 KB left a
//! buffered file at 4.7 to 6.5 GB on an 8 GB machine, a live record a few to
//! a page among dead ones, and one read in five waited for the disk -- 30.1k
//! reads a second at one thread, where the same file freshly loaded read
//! 443k. So a host looks every few seconds ([`compact_when_due`]) and runs
//! the compact beside the database once [`CompactPolicy::due`] says so: one
//! rule, here, for the server, the native library and an embedding app.
//!
//! What is dead is counted, not estimated, and the write path adds no more
//! than a head's length for it: every store already counts the bytes of
//! the records it holds and of the versions it no longer reads, each its
//! whole frame, the head's length worked out from the id and the payload's
//! (`Store::total_bytes`, `dead_bytes`, kept as a write lands and carried
//! in an image's index), and the database the bytes of its file as written
//! (`appended`). The file less the live records is what a compact gives
//! back -- the dead versions, a record's head a write, the graph records a
//! server appended in the tail and the spills of a block put back -- less
//! what the last compact left that is no document: the schemas, the
//! counters, the graphs.

use super::*;
use std::sync::RwLock;

/// What a database's file holds against what it reads: [`Database::garbage`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Garbage {
    /// The file's bytes as this database has written them.
    pub file: u64,
    /// The live records' bytes: what a compact would write of the documents.
    pub live: u64,
    /// What the last compact left besides the documents -- schemas,
    /// counters, the graphs -- which the next one would write again.
    pub kept: u64,
}

/// The words a compact refused for want of room on its volume begins with
/// ([`Database::compact_room`]): a server answers it 507, and its
/// compacter counts and logs it as every refusal it meets, logged once
/// while one stands whatever its numbers.
pub const NO_ROOM: &str = "no room to compact";

/// The room a compact leaves free beyond its new file, at least: 16 MiB,
/// a few seconds of steady writes, where an eighth of a small file is
/// less -- or the new file's own size, where that is less still: a 1 MiB
/// file on a phone's last 10 MiB is compacted, its copy about 2 ms at 2.1 s
/// a gigabyte ([`Database::compact_room`]).
#[cfg(not(target_arch = "wasm32"))]
const ROOM_LEAST: u64 = 16 << 20;

/// The most a record's frame takes beyond its body: its kind, its
/// collection's id and its length as varints, a checked record's width
/// byte and its sum.
#[cfg(not(target_arch = "wasm32"))]
const RECORD_MOST: u64 = 1 + 5 + 10 + 1 + 4;

impl Garbage {
    /// The bytes a compact would give back now.
    pub fn dead(&self) -> u64 {
        self.file.saturating_sub(self.live + self.kept)
    }

    /// The share of the file that is dead, 0 to 1.
    pub fn ratio(&self) -> f64 {
        match self.file {
            0 => 0.0,
            f => self.dead() as f64 / f as f64,
        }
    }
}

/// When a compact is due: once the dead bytes are at least `ratio` of the
/// file and at least `floor` bytes. At the default half, the file stays
/// under twice what the last compact left it at -- each compact writing the
/// live records once for as many bytes of updates -- and the floor keeps a
/// small database from being rewritten for a few megabytes.
///
/// With `memory`, also once the file nears what the page cache can hold of
/// it ([`ROOM_SHARE`] of [`crate::cache::room`]) or the process waits for
/// the disk ([`crate::cache::faulting`]), where its live records fit there
/// and a third of what the compact writes is dead
/// ([`CompactPolicy::due_in`]).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CompactPolicy {
    pub ratio: f64,
    pub floor: u64,
    pub memory: bool,
}

/// What the system says of the memory a file's pages have: the bytes the
/// page cache could hold of it ([`crate::cache::room`]), and whether the
/// process is waiting for the disk ([`crate::cache::faulting`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Memory {
    pub room: Option<u64>,
    pub faulting: bool,
}

/// The share of the file [`CompactPolicy::default`] lets be dead.
pub const AUTO_COMPACT_RATIO: f64 = 0.5;

/// The dead bytes under which [`CompactPolicy::default`] compacts nothing.
pub const AUTO_COMPACT_FLOOR: u64 = 64 << 20;

/// How often a host looks: the server's keeper and the native library's
/// thread. A look is a sum over the collections, and a file grows by at
/// most a few seconds' writes past the point it was due.
pub const AUTO_COMPACT_EVERY: std::time::Duration = std::time::Duration::from_secs(5);

/// The share of the page cache's room for a file ([`crate::cache::room`])
/// at which [`CompactPolicy::due_in`] compacts it: the rest is what the
/// file grows by while the compact runs, which writes the new file past the
/// cache where the two do not fit together.
pub const ROOM_SHARE: f64 = 0.75;

impl Default for CompactPolicy {
    fn default() -> Self {
        CompactPolicy {
            ratio: AUTO_COMPACT_RATIO,
            floor: AUTO_COMPACT_FLOOR,
            memory: true,
        }
    }
}

impl CompactPolicy {
    /// A policy at `ratio`, the default floor: what `--auto-compact <ratio>`
    /// sets. A ratio outside (0, 1) is refused, since none would ever be
    /// due or every look would be.
    pub fn at(ratio: f64) -> Result<CompactPolicy> {
        if !(ratio > 0.0 && ratio < 1.0) {
            return Err(Error::Query(format!(
                "an auto-compact ratio is a share of the file between 0 and 1, not {ratio}"
            )));
        }
        Ok(CompactPolicy {
            ratio,
            ..CompactPolicy::default()
        })
    }

    /// Whether a compact is due for a file holding `g`, by its dead bytes
    /// alone.
    pub fn due(&self, g: Garbage) -> bool {
        self.due_in(g, Memory::default())
    }

    /// Whether a compact is due for a file holding `g` beside the memory
    /// `m` says its pages have: by its dead bytes, or with `memory` once
    /// the file stands at [`ROOM_SHARE`] of the room or the process waits
    /// for the disk, its live records fit in the room, and a third of what
    /// the compact would write is dead.
    ///
    /// Every page holding a live record is one the reads need, and under
    /// updates at uniform keys that is every page of the file until a
    /// compact: a million 1 KB records updated until the file stood at 1.5
    /// GB left a live record on every 16 KB page and 99.6% of 4 KB ones, at
    /// 2.1 GB on 100% and 93.6%. So once the file outgrows the room every
    /// read and update waits for the disk in turn, whatever is dead: in a
    /// container held to 2 GB, at half the file dead, the file stood at
    /// 2.1 to 2.3 GB for 70% of the run and the updates ran at 3 to 4k a
    /// second through it, 14k on average against 79k while it fitted.
    ///
    /// The room is where Linux says it, a cgroup's limit and what it holds
    /// counted exactly; the faults are where macOS does not, which keeps
    /// the apps' memory before the file's and, under the pressure,
    /// compresses it and reports the room grown -- 2.4 to 2.9 GB while a
    /// file of 1.5 GB and more was read from the disk.
    ///
    /// The third bounds what this costs: a compact writes the live records
    /// for at least a third as many bytes of updates, four bytes written a
    /// byte updated at the most where half the file dead writes two. Past
    /// the room, the live records alone do not fit and a file kept smaller
    /// is still read from the disk; the rule leaves it to the dead bytes.
    pub fn due_in(&self, g: Garbage, m: Memory) -> bool {
        let dead = g.dead();
        if dead < self.floor {
            return false;
        }
        if dead as f64 >= self.ratio * g.file as f64 {
            return true;
        }
        let writes = g.live + g.kept;
        match m.room {
            Some(room) if self.memory => {
                writes <= room
                    && (m.faulting || g.file as f64 >= ROOM_SHARE * room as f64)
                    && dead.saturating_mul(3) >= writes
            }
            _ => false,
        }
    }
}

impl Database {
    /// What the file holds against what the database reads: a sum over the
    /// collections, no document read.
    pub fn garbage(&self) -> Garbage {
        let live = self
            .collections
            .values()
            .map(|c| c.store.live_bytes() as u64)
            .sum();
        Garbage {
            file: self.appended.load(Relaxed),
            live,
            kept: self.kept,
        }
    }

    /// Notes what a compact left besides the documents, once its file is in
    /// place: the next one is due only once as many dead bytes as the policy
    /// asks for have come on top.
    ///
    /// What the stores hold, dead or alive, is no part of it: the versions
    /// a compact beside the writes copied and then saw written over, and a
    /// collection it did not compact, are dead in the new file and counted
    /// so. Taken as kept, they raised the bar for the next compact by as
    /// much -- a compact that ran beside a burst of updates of 100 rows left
    /// 101 KB of them, and the file at 307 KB, six times its 53 KB of rows,
    /// was not due again.
    pub(super) fn compacted_to(&mut self, len: u64) {
        let held: u64 = self
            .collections
            .values()
            .map(|c| c.store.total_bytes() as u64)
            .sum();
        self.kept = len.saturating_sub(held);
        self.compactions += 1;
    }

    /// The compacts that rewrote this database's file since it was opened.
    pub fn compactions(&self) -> u64 {
        self.compactions
    }

    /// How long the last compact held the write lock: beside the database,
    /// the writes made meanwhile added and the file put in place; under
    /// the lock, the whole of it.
    pub fn last_compact_held(&self) -> std::time::Duration {
        self.swap_held
    }

    /// What a compact of `which` -- every collection where `None` -- asks
    /// of the volume before it writes: its new file at most, and the room
    /// kept free beyond it, an eighth of it and [`ROOM_LEAST`] at least.
    /// `(file, kept free)`.
    ///
    /// The file is what `image_into` writes, bounded from the counts the
    /// database keeps, no record read: the collections compacted their
    /// live records, every other one each of its records, dead or alive --
    /// a `compact small` copied all of a `big` written over twice -- each
    /// with the index of its records' places behind its counter
    /// ([`crate::store::Store::image_bound`]) and its graphs' records
    /// (`VectorIndex::record_bound`), and the schemas, statements and
    /// frames. Not what the last compact kept beside the documents
    /// ([`Garbage::kept`]): none after an open, where the index alone was
    /// 18 of a new file's 80.8 MB at 6 000 000 ints, and the compact met
    /// `ENOSPC` with the room its documents asked for.
    ///
    /// The old file stands until the new one is in place, and the writes
    /// made meanwhile land in both: in the old file as they come, in the
    /// new one as the compact catches up with them. A compact takes about
    /// 2.1 s a gigabyte, so the eighth holds writes at a steady 30 MB/s
    /// through it, and it grows with the file as the compact's time does,
    /// where `fs::release`'s fixed gigabyte is the room between two looks.
    /// With none, a compact that fits to the byte left the database's own
    /// appends the volume's last bytes, and one of them refused is a
    /// storage error, which stops every write until the file is opened
    /// again.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn compact_room(&self, which: Option<&str>) -> (u64, u64) {
        let mut file = (MAGIC.len() + image_head(0).len()) as u64;
        if self.history.following || !self.history.lineage.is_empty() {
            file += RECORD_MOST + self.history.encode().len() as u64;
        }
        for name in &self.order {
            let c = &self.collections[name];
            let compacted = !matches!(which, Some(w) if w != name);
            // Its schema, its counter and its data record.
            file += 3 * RECORD_MOST + c.schema.encode().len() as u64 + 10;
            file = file.saturating_add(c.store.image_bound(compacted));
            for (field, ix) in &c.vectors {
                if !ix.is_empty() {
                    let named = 10 + field.len() as u64;
                    file = file.saturating_add(RECORD_MOST + named + ix.record_bound());
                }
            }
        }
        for st in self.statements.iter() {
            #[cfg(feature = "statements")]
            let mark = self.mark_record(st).map_or(0, |m| m.len());
            #[cfg(not(feature = "statements"))]
            let mark = st.last.as_deref().map_or(0, |m| m.len());
            file += 2 * RECORD_MOST + (st.encode().len() + mark) as u64;
        }
        (file, (file / 8).max(ROOM_LEAST.min(file)))
    }

    /// Refuses a compact of `which` whose new file the volume has no room
    /// for ([`Self::compact_room`]): asked before its graph phase, again
    /// before its rewrite beside the database begins, and under the lock
    /// before any store changes -- one `statvfs` each. Where the sink
    /// cannot say ([`Sink::free_bytes`]: the browser module, a sink in
    /// memory, a file system that does not answer), the compact goes on as
    /// it always did.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn room_to_compact(&self, which: Option<&str>) -> Result<()> {
        match self.disk_free() {
            Some(free) => self.room_in(which, free),
            None => Ok(()),
        }
    }

    /// Whether the room [`Self::compact_room`] asks for is in `free`
    /// bytes: refused otherwise as an [`Error::Io`] naming both, before
    /// anything is written, the database as it was.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn room_in(&self, which: Option<&str>, free: u64) -> Result<()> {
        let (file, kept) = self.compact_room(which);
        let need = file.saturating_add(kept);
        if free >= need {
            return Ok(());
        }
        Err(Error::Io(format!(
            "{NO_ROOM}: its new file takes up to {file} bytes beside the old one and {kept} more \
             are kept free for the writes meanwhile, {need} in all, and the volume has {free} free"
        )))
    }

    /// The bytes free on the volume holding the database's file, as a
    /// compact asks them ([`Sink::free_bytes`]): a server's
    /// `fennec_disk_free_bytes`. `None` where there is no file, or the
    /// volume does not say.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn disk_free(&self) -> Option<u64> {
        self.sink
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .free_bytes()
    }

    /// Whether a `create index` or a `compact` is running beside the
    /// database: a host's compact waits for the next look.
    pub fn maintaining(&self) -> bool {
        #[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
        if self.beside.load(Relaxed) {
            return true;
        }
        self.watched.load(Relaxed)
    }

    /// Whether `policy` asks for a compact of this database now: dead bytes
    /// enough, a file to write, no maintenance running and no storage error.
    pub fn compact_due(&self, policy: &CompactPolicy) -> bool {
        self.compact_due_in(policy, memory(policy))
    }

    /// [`Self::compact_due`] beside the memory `m` says the file's pages
    /// have: what a host looking at many files asks the system once a pass
    /// ([`memory`]).
    pub fn compact_due_in(&self, policy: &CompactPolicy, m: Memory) -> bool {
        self.failed.is_none()
            && !self.maintaining()
            && self
                .sink
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .side()
                .is_some()
            && policy.due_in(self.garbage(), m)
    }
}

/// What the system says of the memory a file's pages have, where the
/// policy asks ([`crate::cache`]); nothing where it does not, or the
/// system does not say.
pub fn memory(policy: &CompactPolicy) -> Memory {
    #[cfg(feature = "std-fs")]
    if policy.memory {
        return Memory {
            room: crate::cache::room(),
            faulting: crate::cache::faulting(),
        };
    }
    let _ = policy;
    Memory::default()
}

/// Runs a compact of `db` beside it if `policy` says one is due: looked at
/// under the read lock and run as `compact` runs on a server, the live
/// records written into a side file with no lock held and the write lock
/// taken only to add the writes made meanwhile and put the file in place
/// ([`Database::maintain`]). `None` when nothing was due.
///
/// The look waits for a write under way. Passed over while the lock was
/// taken (`try_read`), a due compact waited for the next look, 5 s later:
/// under one writer updating a million 1 KB records, 10 looks in 12 runs
/// of `make compact-bench` found the lock taken, each putting a compact
/// off while the file grew 100 to 160 MB a second -- the runs that had
/// them began compacts at up to 3.0 GB, the others at up to 2.7.
///
/// A host that embeds the engine calls this from a thread of its own every
/// few seconds, or starts a [`Compactor`]; the browser module has neither
/// threads nor a file to write beside, and compacts when its page says so.
pub fn compact_when_due(db: &RwLock<Database>, policy: &CompactPolicy) -> Option<Result<Response>> {
    compact_when_due_in(db, policy, memory(policy)).map(|(r, _)| r)
}

/// [`compact_when_due`] beside the memory `m` says the file's pages have
/// ([`memory`]), and how long the compact held the lock, each hold at its
/// longest ([`Database::maintain_held`]): what a server's log names.
pub fn compact_when_due_in(
    db: &RwLock<Database>,
    policy: &CompactPolicy,
    m: Memory,
) -> Option<(Result<Response>, super::Holds)> {
    compact_when_due_until(db, policy, m, &|| false)
}

/// [`compact_when_due_in`], the compact giving up in its graph phase once
/// `stop` says so -- asked as [`Database::rebuild_worn_until`] asks it,
/// and what it said held for the rest -- with nothing written and no graph
/// placed: `None` then, as when nothing was due. Its graph phase rebuilds
/// every graph with a tombstone, worn or not, each as long as a rebuild
/// takes, which a close let go of a host's compact would otherwise wait
/// out; a rewrite begun runs to its end, its file in place or none, but
/// for an image a replica adopts meanwhile, which ends it at its next look
/// (`ended_by_image`). What the [`Compactor`] runs, and a server's
/// compacter, told by what lets a tenant go.
pub fn compact_when_due_until(
    db: &RwLock<Database>,
    policy: &CompactPolicy,
    m: Memory,
    stop: &dyn Fn() -> bool,
) -> Option<(Result<Response>, super::Holds)> {
    let due = db
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .compact_due_in(policy, m);
    if !due {
        return None;
    }
    Database::compact_beside_until(db, stop)
}

/// A thread that compacts one database when it is due, looking every
/// [`AUTO_COMPACT_EVERY`], and builds again each graph of it whose
/// tombstones outnumber its live nodes ([`Database::rebuild_worn`]): what
/// the native library starts for each file it opens, and what an app
/// embedding the engine may start for its own. It holds the database only
/// while it looks, and stops when dropped or once the database is: a
/// rebuild under way, and a compact still rebuilding its graphs, give up
/// at their next step, the graphs and the file as they stood, and a
/// compact rewriting the file finishes first, its file in place, unless an
/// image adopted meanwhile ended it -- the drop is a close's, on an app's
/// UI thread as it goes to the background, and a rebuild of 20 000 x 768
/// takes seconds on a phone.
pub struct Compactor {
    stop: Arc<(Mutex<bool>, std::sync::Condvar)>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Compactor {
    pub fn start(db: &Arc<RwLock<Database>>, policy: CompactPolicy) -> std::io::Result<Compactor> {
        Self::start_every(db, policy, AUTO_COMPACT_EVERY)
    }

    /// [`Self::start`], looking every `every`.
    pub fn start_every(
        db: &Arc<RwLock<Database>>,
        policy: CompactPolicy,
        every: std::time::Duration,
    ) -> std::io::Result<Compactor> {
        let stop = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let (s, db) = (Arc::clone(&stop), Arc::downgrade(db));
        let thread = std::thread::Builder::new()
            .name("fennec-compact".into())
            .spawn(move || loop {
                {
                    let (lock, cv) = &*s;
                    let held = lock.lock().unwrap_or_else(|e| e.into_inner());
                    let (held, _) = cv
                        .wait_timeout_while(held, every, |stop| !*stop)
                        .unwrap_or_else(|e| e.into_inner());
                    if *held {
                        return;
                    }
                }
                let Some(db) = db.upgrade() else {
                    return;
                };
                // An error leaves the database as it was -- a compact that
                // fails is put back, a rebuild refused places no graph --
                // and the next look tries again; a storage error stops the
                // looks, since `compact_due` and the rebuild's look ask.
                // A compact due first: it rebuilds every worn graph itself,
                // and a rebuild before it built a graph the compact then
                // built again. Each gives up once the drop says to stop.
                let stopped = || *s.0.lock().unwrap_or_else(|e| e.into_inner());
                if compact_when_due_until(&db, &policy, memory(&policy), &stopped).is_none() {
                    let _ = Database::rebuild_worn_until(&db, &stopped);
                }
            })?;
        Ok(Compactor {
            stop,
            thread: Some(thread),
        })
    }
}

impl Compactor {
    /// Tells the thread to stop -- a rebuild under way, and a compact in
    /// its graph phase, give up at their next step; a compact rewriting
    /// the file finishes -- without waiting for it: the drop waits.
    pub(crate) fn stop_looking(&self) {
        let (lock, cv) = &*self.stop;
        *lock.lock().unwrap_or_else(|e| e.into_inner()) = true;
        cv.notify_all();
    }
}

impl Drop for Compactor {
    fn drop(&mut self) {
        self.stop_looking();
        if let Some(t) = self.thread.take() {
            // Dropped on the thread itself -- its last strong reference to
            // the database let go there -- it cannot join itself.
            if t.thread().id() != std::thread::current().id() {
                let _ = t.join();
            }
        }
    }
}

/// A compact asks its volume for its room ([`Database::room_to_compact`])
/// before it writes: a volume as full as each test needs, said by
/// `fs::FREE` on the test's thread, never one filled.
#[cfg(all(
    test,
    feature = "std-fs",
    any(unix, windows),
    target_pointer_width = "64"
))]
mod room_tests {
    use super::*;
    use crate::engine::unwinding::Scratch;
    use crate::schema::{Field, Schema};
    use crate::value::DataType;
    use std::path::Path;

    /// What `dir` holds, by name, and the file's bytes.
    fn beside(dir: &Path, file: &Path) -> (Vec<String>, Vec<u8>) {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .expect("read")
            .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        (names, std::fs::read(file).expect("the file"))
    }

    /// The volume as `fs::free_in` says it, until the guard goes.
    struct Free;
    impl Free {
        fn says(n: u64) -> Free {
            crate::fs::FREE.with(|f| f.set(Some(n)));
            Free
        }
    }
    impl Drop for Free {
        fn drop(&mut self) {
            crate::fs::FREE.with(|f| f.set(None));
        }
    }

    fn put(db: &mut Database, id: i64, body: &str) -> Result<Response> {
        db.execute(&Statement::Put {
            collection: "docs".into(),
            docs: vec![vec![
                ("id".into(), Expr::Lit(Value::Int(id))),
                ("body".into(), Expr::Lit(Value::Text(body.into()))),
            ]],
            docs_param: None,
            insert: false,
            if_absent: false,
            else_set: None,
            require: None,
            pick: None,
        })
    }

    /// A file of `rows` rows, each written twice: half of it dead.
    fn written(path: &Path, rows: i64) -> Database {
        let mut db = crate::fs::open(path).expect("open");
        let schema = Schema::new("docs", vec![Field::new("body", DataType::Text)]).expect("schema");
        db.execute(&Statement::CreateCollection {
            schema,
            if_not_exists: false,
        })
        .expect("made");
        for round in 0..2 {
            for id in 1..=rows {
                put(&mut db, id, &format!("{round}{}", "x".repeat(300))).expect("put");
            }
        }
        db.sync().expect("sync");
        db
    }

    /// The refusal's words, for the room a compact of every collection of
    /// `db` asks and `free` bytes.
    fn refusal(db: &Database, free: u64) -> String {
        let (file, kept) = db.compact_room(None);
        assert_eq!(kept, file.min(ROOM_LEAST), "a small file keeps the least");
        format!(
            "{NO_ROOM}: its new file takes up to {file} bytes beside the old one and {kept} more \
             are kept free for the writes meanwhile, {} in all, and the volume has {free} free",
            file + kept
        )
    }

    /// The bytes of the file at `path`.
    fn len(path: &Path) -> u64 {
        std::fs::metadata(path).expect("the file").len()
    }

    /// `rows` documents into `collection`, made with `fields` where it is
    /// not yet, each from its id, ten thousand a statement.
    fn many(
        db: &mut Database,
        collection: &str,
        fields: Vec<Field>,
        rows: std::ops::RangeInclusive<i64>,
        doc: impl Fn(i64) -> Vec<(String, Expr)>,
    ) {
        if db.collection(collection).is_err() {
            let schema = Schema::new(collection, fields).expect("schema");
            db.execute(&Statement::CreateCollection {
                schema,
                if_not_exists: false,
            })
            .expect("made");
        }
        let ids: Vec<i64> = rows.collect();
        for part in ids.chunks(10_000) {
            db.execute(&Statement::Put {
                collection: collection.into(),
                docs: part
                    .iter()
                    .map(|&id| {
                        let mut d = vec![("id".to_string(), Expr::Lit(Value::Int(id)))];
                        d.extend(doc(id));
                        d
                    })
                    .collect(),
                docs_param: None,
                insert: false,
                if_absent: false,
                else_set: None,
                require: None,
                pick: None,
            })
            .expect("put");
        }
    }

    /// The room a compact asks holds the file it writes -- each
    /// collection's index behind its counter and its graphs' records
    /// counted, none of which the last compact's `kept` holds after an
    /// open, 0 then -- and stays near it where the documents are many and
    /// small: 150 000 ints, and a graph of 3 000 vectors, each compacted
    /// after an open. With the live bytes and `kept` alone, the first
    /// asked 1.33 MB for a file of 1.78 -- here 1.84 -- and the second
    /// 0.07 MB for one of 0.27, its graph never in the file before.
    #[test]
    fn the_room_a_compact_asks_after_an_open_holds_its_index_and_graphs() {
        use crate::schema::{IndexKind, VectorIndexSpec};
        use crate::value::VecPrec;
        let scratch = Scratch::new("fennecdb-room-open");
        let int = |id: i64| vec![("n".to_string(), Expr::Lit(Value::Int(id * 7)))];
        let point = |id: i64| {
            let v = vec![(id % 97) as f32, (id % 89) as f32, (id % 13) as f32, 1.0];
            vec![("v".to_string(), Expr::Lit(Value::Vector(v)))]
        };
        type Fill<'a> = &'a dyn Fn(&mut Database);
        let shapes: [(&str, Fill); 2] = [
            ("ints", &|db| {
                let n = vec![Field::new("n", DataType::Int)];
                many(db, "ints", n.clone(), 1..=150_000, int);
                many(db, "ints", n, 1..=75_000, int);
            }),
            ("graph", &|db| {
                let v = vec![Field::new("v", DataType::Vector(4, VecPrec::F32))
                    .indexed(IndexKind::Vector(VectorIndexSpec::default().resolved()))];
                many(db, "graph", v.clone(), 1..=3_000, point);
                many(db, "graph", v, 1..=1_000, point);
            }),
        ];
        for (shape, fill) in shapes {
            let path = scratch.0.join(format!("{shape}.fennec"));
            {
                let mut db = crate::fs::open(&path).expect("open");
                fill(&mut db);
                db.sync().expect("sync");
            }
            let mut db = crate::fs::open(&path).expect("open again");
            assert_eq!(db.garbage().kept, 0, "{shape}: an open keeps none");
            let (file, _) = db.compact_room(None);
            db.execute(&Statement::Compact(None)).expect("compacted");
            let wrote = len(&path);
            assert!(file >= wrote, "{shape}: {file} asked for a file of {wrote}");
            if shape == "ints" {
                assert!(file - wrote < wrote / 20, "{shape}: {file} for {wrote}");
            }
        }
    }

    /// A compact naming one collection copies every other whole, dead
    /// records and all, and asks room for them: `big`, written over twice,
    /// beside a `small` of ten rows. Counted live, `compact small` asked
    /// 1.03 MB and wrote 3.09, and on a volume between the two met
    /// `ENOSPC` under the lock, which fails the database.
    #[test]
    fn a_compact_naming_one_collection_asks_room_for_the_others_whole() {
        let scratch = Scratch::new("fennecdb-room-named");
        let path = scratch.0.join("g.fennec");
        let body = |round: i64| {
            move |id: i64| {
                let text = format!("{round}{id}{}", "x".repeat(500));
                vec![("body".to_string(), Expr::Lit(Value::Text(text)))]
            }
        };
        let fields = || vec![Field::new("body", DataType::Text)];
        let mut db = crate::fs::open(&path).expect("open");
        for round in 0..3 {
            many(&mut db, "big", fields(), 1..=2_000, body(round));
        }
        many(&mut db, "small", fields(), 1..=10, body(0));
        db.sync().expect("sync");
        let big = db.collection("big").expect("big").store.total_bytes() as u64;
        let (file, _) = db.compact_room(Some("small"));
        assert!(file >= big, "{file} asked, {big} of `big` copied");
        db.execute(&Statement::Compact(Some("small".into())))
            .expect("compacted");
        let wrote = len(&path);
        assert!(file >= wrote, "{file} asked for a file of {wrote}");
        // Every collection compacted asks the live bytes alone.
        assert!(db.compact_room(None).0 < big / 2);
    }

    /// A `compact` under the lock -- the shell's, an embedding `execute`'s
    /// -- with a byte less than its room is refused naming the room asked
    /// and the room free, before any store changes: nothing written
    /// beside the file, the file as it was, no compaction counted, and the
    /// database taking writes. With the room to the byte, it runs.
    #[test]
    fn a_compact_under_the_lock_is_refused_where_its_file_would_not_fit() {
        let scratch = Scratch::new("fennecdb-room-lock");
        let path = scratch.0.join("g.fennec");
        let mut db = written(&path, 200);
        let g = db.garbage();
        let (file, kept) = db.compact_room(None);
        assert!(g.dead() > 0 && file > 0, "{g:?}");
        let stood = beside(&scratch.0, &path);
        let short = file + kept - 1;
        let free = Free::says(short);
        match db.execute(&Statement::Compact(None)) {
            Err(Error::Io(m)) => assert_eq!(m, refusal(&db, short)),
            other => panic!("{other:?}"),
        }
        assert_eq!(
            beside(&scratch.0, &path),
            stood,
            "nothing written beside it"
        );
        assert_eq!((db.compactions(), db.garbage()), (0, g));
        assert!(db.failure().is_none(), "{:?}", db.failure());
        drop(free);
        let _free = Free::says(file + kept);
        db.execute(&Statement::Compact(None))
            .expect("room to the byte");
        assert_eq!(db.compactions(), 1);
        assert!(db.garbage().file < g.file, "{:?}", db.garbage());
        put(&mut db, 1, "after").expect("writes go on");
    }

    /// A `compact` beside the database -- a server's statement -- is
    /// refused before its graph phase where its file would not fit, and
    /// asked again as its side file is made: room taken by the writes
    /// during the graph phase refuses it there, no side file left.
    #[test]
    fn a_compact_beside_the_database_asks_before_its_graphs_and_its_file() {
        let scratch = Scratch::new("fennecdb-room-beside");
        let path = scratch.0.join("g.fennec");
        let db = std::sync::RwLock::new(written(&path, 200));
        let (file, kept) = db.read().expect("lock").compact_room(None);
        let words = |free| refusal(&db.read().expect("lock"), free);
        let stood = beside(&scratch.0, &path);
        let short = file + kept - 1;
        {
            let _free = Free::says(short);
            let mut graphs = 0;
            let r = Database::maintain_with(&db, &Statement::Compact(None), &mut || graphs += 1);
            match r {
                Some(Err(Error::Io(m))) => assert_eq!(m, words(short)),
                other => panic!("{other:?}"),
            }
            assert_eq!(graphs, 0, "refused before its graph phase");
        }
        assert_eq!(
            beside(&scratch.0, &path),
            stood,
            "nothing written beside it"
        );
        // Room at the first look, none as the side file is made.
        let _free = Free::says(file + kept);
        let mut looked = 0;
        let r = Database::maintain_with(&db, &Statement::Compact(None), &mut || {
            looked += 1;
            crate::fs::FREE.with(|f| f.set(Some(short)));
        });
        assert_eq!(looked, 1, "refused before its rewrite's `during`");
        match r {
            Some(Err(Error::Io(m))) => assert_eq!(m, words(short)),
            other => panic!("{other:?}"),
        }
        assert_eq!(beside(&scratch.0, &path), stood, "no side file left");
        let mut g2 = db.write().expect("lock");
        assert_eq!((g2.compactions(), g2.failure()), (0, None));
        put(&mut g2, 1, "after").expect("writes go on");
    }

    /// A host's compact on its own (`compact_when_due`, the native
    /// library's `Compactor`, a server's compacter) meets the same refusal,
    /// and the database stays due: the next look asks again, and once the
    /// volume has the room the compact runs. A volume that cannot be asked
    /// compacts as before.
    #[test]
    fn a_compact_on_its_own_is_refused_and_runs_once_there_is_room() {
        let scratch = Scratch::new("fennecdb-room-due");
        let path = scratch.0.join("g.fennec");
        let db = std::sync::RwLock::new(written(&path, 200));
        let (file, kept) = db.read().expect("lock").compact_room(None);
        let words = refusal(&db.read().expect("lock"), 0);
        let policy = CompactPolicy {
            ratio: 0.4,
            floor: 1,
            memory: false,
        };
        let stood = beside(&scratch.0, &path);
        {
            let _free = Free::says(0);
            for _ in 0..2 {
                match compact_when_due(&db, &policy) {
                    Some(Err(Error::Io(m))) => assert_eq!(m, words),
                    other => panic!("{other:?}"),
                }
            }
            assert_eq!(beside(&scratch.0, &path), stood);
            let g2 = db.read().expect("lock");
            assert!(g2.compact_due(&policy), "still due");
            assert_eq!((g2.compactions(), g2.failure()), (0, None));
        }
        {
            let _free = Free::says(file + kept);
            assert!(matches!(compact_when_due(&db, &policy), Some(Ok(_))));
        }
        assert_eq!(db.read().expect("lock").compactions(), 1);
        assert!(crate::fs::FREE.with(|f| f.get()).is_none());
    }
}
