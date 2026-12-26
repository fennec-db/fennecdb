//! `create index` and `compact` beside the database rather than in its way.
//!
//! Both are builds from the documents: an index from one field of each, a
//! compacted collection from the live ones and every index over them. Run
//! by [`Database::execute`], the whole build holds the write lock, and every
//! reader and writer waits it out -- ~10 s for an HNSW index over 100 000 x
//! 128. [`Database::maintain`] takes under the read lock only what the build
//! reads from -- each store as it stands, taken as a pinned read takes it -- reads
//! the documents and builds with no lock held, catches up with the writes
//! made meanwhile in rounds beside the database, and takes the write lock
//! only for the last few -- a graph's at most [`GRAPH_HELD`] -- and to put
//! the result in place. Read under the read lock, a compact's graphs'
//! vectors held it for seconds past the page cache, and every writer with
//! it -- and, a writer waiting, every reader.
//!
//! Those writes are known exactly, not guessed from the change ring (which
//! a long build would overflow): every write passes through
//! `Database::note`, which hands the id to the [`Tail`] of each maintenance
//! running on that collection. A schema change there -- another index, a
//! drop -- leaves what was built not fitting, and the maintenance says so
//! rather than putting it in place.
//!
//! A compact's graph phase runs on its own too, without the file's rewrite
//! ([`Database::rebuild_worn`]): a graph whose tombstones outnumber its
//! live nodes is built again without them, so a collection whose vectors
//! are written over keeps its graph's heap, and its record, bounded.

use super::*;
use crate::schema::VectorIndexSpec;
use std::sync::RwLock;
use std::time::Duration;

#[cfg(all(
    test,
    feature = "std-fs",
    any(unix, windows),
    target_pointer_width = "64"
))]
mod compact_model_tests;

/// How long a maintenance beside the database held the database's lock,
/// each kind of hold at its longest: what a writer waited out at most, and
/// -- `RwLock` making a reader wait behind a waiting writer -- every reader
/// after it. Its build is a compact's graphs or a `create index`'s index;
/// its file a compact's rewrite. One `Instant` a hold, handed back by the
/// maintenance that held them ([`Database::maintain_held`]), never read
/// off the database after it: another may have run between. And the
/// graphs a compact kept as they stood. More kinds may come, so a caller
/// reads the fields and never builds one.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Holds {
    /// The read lock the build's stores were taken under, the longest of
    /// a compact's, which takes each graph's on its own.
    pub copy: Duration,
    /// The longest read hold of the build's catch-up rounds.
    pub rounds: Duration,
    /// The write lock the build was put in place under, with the writes
    /// the last round left.
    pub put: Duration,
    /// The read lock the rewrite's stores were taken under, each graph's
    /// record written there.
    pub file_copy: Duration,
    /// The longest read hold of the rewrite's catch-up rounds.
    pub file_rounds: Duration,
    /// The write lock the rewrite took the file's place under.
    pub swap: Duration,
    /// The graphs a compact kept as they stood, tombstones and all, for
    /// the next: what a server's log names beside the holds.
    pub kept: Vec<KeptGraph>,
}

/// A graph a compact kept as it stood rather than put its rebuilt one in
/// place: its writes outran the rounds that link them beside the database
/// -- one core linking about 1 000 a second at 768 dimensions, a sustained
/// ingest of vectors may leave every compact so, its tombstones growing
/// until a quieter one -- a document of it did not read, or its vectors
/// would pass the nodes a graph holds.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct KeptGraph {
    pub collection: String,
    pub field: String,
    pub why: KeptFor,
}

/// Why a compact kept a graph as it stood ([`KeptGraph`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum KeptFor {
    /// The documents written during its last round, more than the write
    /// lock had left to link once the graphs before it took theirs
    /// ([`GRAPH_HELD`]).
    Behind(usize),
    /// A document of it did not read, or could not be looked up.
    Unread,
    /// Rebuilt, its live vectors and the writes made meanwhile would pass
    /// [`crate::vector::MAX_NODES`] -- each write counted as a node, which
    /// it may be -- refused before any of them is linked: as a round looks
    /// up a chunk of them, and under the write lock for the last.
    Full,
}

/// ``graph `docs.v` kept, 412 behind``, ``graph `docs.v` kept, a document
/// unread`` or ``graph `docs.v` kept, its writes would pass 4294967295
/// nodes``.
impl std::fmt::Display for KeptGraph {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "graph `{}.{}` kept, ", self.collection, self.field)?;
        match self.why {
            KeptFor::Behind(n) => write!(f, "{n} behind"),
            KeptFor::Unread => f.write_str("a document unread"),
            KeptFor::Full => write!(
                f,
                "its writes would pass {} nodes",
                crate::vector::MAX_NODES
            ),
        }
    }
}

/// Which graphs a maintenance builds again beside the database
/// ([`Database::graphs_rebuilt`]).
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Copy)]
enum Rebuild<'a> {
    /// A compact's, of the collection it names or of every one: those of
    /// its collections holding tombstones, and every worn one whichever
    /// collection holds it -- its rewrite writes every graph's record
    /// anyway, and a worn one's tombstones are most of it.
    Compact(Option<&'a str>),
    /// [`Database::rebuild_worn`]'s: the worn graphs alone.
    Worn,
}

/// What [`Database::finish_graphs`] did: the graphs it put in place and
/// the tombstones they dropped, and the graphs it kept as they stood.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
struct Placed {
    graphs: usize,
    dropped: usize,
    kept: Vec<KeptGraph>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Placed {
    /// `2 graphs rebuilt, 490000 tombstones dropped`: a rebuild's answer.
    fn said(&self) -> Response {
        Response::Ok(rebuilt_said(self.graphs, self.dropped))
    }
}

/// The answer of a rebuild of `graphs` graphs that dropped `dropped`
/// tombstones.
fn rebuilt_said(graphs: usize, dropped: usize) -> String {
    format!(
        "{graphs} graph{} rebuilt, {dropped} tombstones dropped",
        if graphs == 1 { "" } else { "s" }
    )
}

impl Holds {
    /// The longest of them.
    pub fn longest(&self) -> Duration {
        [
            self.copy,
            self.rounds,
            self.put,
            self.file_copy,
            self.file_rounds,
            self.swap,
        ]
        .into_iter()
        .max()
        .unwrap_or_default()
    }
}

/// `the build's copy 1.2ms, rounds 0.4ms, put in place 0.9ms; the file's
/// copy 2.1ms, rounds 3.0ms, swap 6.2ms`, the file's half where there was
/// one: what a server's log line says of a maintenance.
impl std::fmt::Display for Holds {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the build's copy {:.1?}, rounds {:.1?}, put in place {:.1?}",
            self.copy, self.rounds, self.put
        )?;
        if self.swap > Duration::ZERO {
            write!(
                f,
                "; the file's copy {:.1?}, rounds {:.1?}, swap {:.1?}",
                self.file_copy, self.file_rounds, self.swap
            )?;
        }
        Ok(())
    }
}

/// When a hold of the lock began, to say how long it was. The browser
/// module has no clock (`Instant::now` panics there) and maintains nothing
/// beside a page: there it is nothing, and every hold none.
#[derive(Clone, Copy)]
struct Began {
    #[cfg(not(target_arch = "wasm32"))]
    at: std::time::Instant,
}

impl Began {
    #[inline]
    fn now() -> Began {
        Began {
            #[cfg(not(target_arch = "wasm32"))]
            at: std::time::Instant::now(),
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[inline]
    fn held(self) -> Duration {
        self.at.elapsed()
    }

    #[cfg(target_arch = "wasm32")]
    #[inline]
    fn held(self) -> Duration {
        Duration::ZERO
    }
}

/// What a test runs where a maintenance holds no lock ([`SEAM`]).
#[cfg(test)]
type Seam = Box<dyn FnMut(&str)>;

#[cfg(test)]
thread_local! {
    /// What a test runs where a maintenance holds no lock: `read` once the
    /// first value of a copy is read from its store ([`IndexCopy::read`]),
    /// `round` once a graph's round has looked its documents up and before
    /// it links them ([`graph_round`]), and a rebuild's `finish` once its
    /// rounds are done, before it takes the write lock ([`graphs_online`]).
    /// A writer gets through there, and its writes reach what is built. A
    /// compact's every look at [`Replaced`] is one too, named by it, and so
    /// are the points just before a look that a test adopts an image at to
    /// see that look end the compact (`begin`, `rewriting`, `mapped`,
    /// `written`, `handed over`, `swapped`) -- but for the looks taken
    /// under a lock, where a test's adoption finds the lock taken: `copy`
    /// under the read lock ([`Database::begin_beside`]), and under the write
    /// lock `swap` and the `framed` and `copied` of the last writes
    /// [`Database::finish_beside`] copies.
    static SEAM: std::cell::RefCell<Option<Seam>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn seam(at: &str) {
    let f = SEAM.with(|s| s.borrow_mut().take());
    if let Some(mut f) = f {
        f(at);
        SEAM.with(|s| *s.borrow_mut() = Some(f));
    }
}

/// `run`, `at` called at each point a maintenance holds no lock ([`SEAM`])
/// with the point, how many times it was met before, and the database;
/// the seam taken off however `run` ends. Out of `tests`, which needs the
/// graphs: the compact's model (`compact_model_tests`) runs in every
/// build with a file.
#[cfg(all(
    test,
    any(
        feature = "vector",
        all(feature = "std-fs", any(unix, windows), target_pointer_width = "64")
    )
))]
fn seamed<R>(
    lock: &Arc<RwLock<Database>>,
    mut at: impl FnMut(&str, usize, &RwLock<Database>) + 'static,
    run: impl FnOnce() -> R,
) -> R {
    struct Off;
    impl Drop for Off {
        fn drop(&mut self) {
            SEAM.with(|s| s.borrow_mut().take());
        }
    }
    let l = Arc::clone(lock);
    let mut met: Vec<(String, usize)> = Vec::new();
    let seen = SEAM.with(|s| {
        s.borrow_mut().replace(Box::new(move |point: &str| {
            let before = match met.iter_mut().find(|(p, _)| p == point) {
                Some((_, n)) => {
                    *n += 1;
                    *n - 1
                }
                None => {
                    met.push((point.to_string(), 1));
                    0
                }
            };
            at(point, before, &l);
        }))
    });
    assert!(seen.is_none());
    let _off = Off;
    run()
}

/// The writes a maintenance has to catch up with.
pub(super) struct Tail {
    token: u64,
    cid: u32,
    ids: Vec<DocId>,
    /// The collection's schema changed, or it was dropped.
    schema: bool,
}

#[derive(Default)]
pub(super) struct Tails {
    next: u64,
    pub(super) list: Vec<Tail>,
    /// The images adopted since a compact beside the database first asked
    /// ([`Database::replaced`]): what it reads with no lock held as it
    /// copies, to end where it stands once one replaced the database it
    /// copies ([`Replaced`]). Made then, so a database no compact runs
    /// beside allocates none.
    #[cfg(not(target_arch = "wasm32"))]
    images: Option<Arc<std::sync::atomic::AtomicU64>>,
}

impl Tails {
    /// The ids written under the maintenance `token` since it was watched or
    /// last drained, taken out of its tail; `None` once its collection's
    /// schema changed or it is gone, which the maintenance will refuse.
    #[cfg(not(target_arch = "wasm32"))]
    fn drain(&mut self, token: u64) -> Option<Vec<DocId>> {
        let t = self.list.iter_mut().find(|t| t.token == token)?;
        (!t.schema).then(|| std::mem::take(&mut t.ids))
    }

    /// Every collection changed under the maintenances: an image adopted.
    /// A compact beside the database reads that as its copies are made
    /// and ends at its next look ([`Replaced`]); a drained tail alone told
    /// it only once its new file was written, a replica's compact of 2 GB
    /// running on 20 and 34 s past its primary's image at two restarts of
    /// the P6 soak (docs/design/storage.md#an-image-ends-a-compact).
    pub(super) fn all_changed(&mut self) {
        for t in &mut self.list {
            t.schema = true;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(images) = &self.images {
            images.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }

    pub(super) fn note(&mut self, cid: u32, id: DocId) {
        for t in self.list.iter_mut().filter(|t| t.cid == cid) {
            if id == SCHEMA_MARK {
                t.schema = true;
            } else {
                t.ids.push(id);
            }
        }
    }
}

/// Whether an image replaced the database since a compact beside it began
/// ([`Database::replaced`]): the count of images [`Tails::all_changed`]
/// moves, read with no lock held. Asked where the compact asks its stop in
/// its graph phase, as its rewrite begins under the read lock
/// ([`Database::begin_beside`]), before each collection and every
/// [`ASK_EVERY`] bytes it copies or writes into its side file ([`Asked`]),
/// before each round and each chunk of one, and under the write lock
/// before the swap: once it moved, the compact ends there, with
/// [`replaced_while_compacted`], its side file removed and the stores it
/// took of the old file let go of. Ended only at its last round, it held
/// the replaced file's mapping, and wrote a side file as large as the
/// compacted one, for nothing. An atomic read rather than the tails' drain
/// under the read lock: the graph phase asks it under the write lock too.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone)]
pub(super) struct Replaced {
    images: Arc<std::sync::atomic::AtomicU64>,
    at: u64,
}

#[cfg(not(target_arch = "wasm32"))]
impl Replaced {
    /// Whether an image was adopted since.
    #[inline]
    fn yes(&self) -> bool {
        self.images.load(std::sync::atomic::Ordering::Relaxed) != self.at
    }

    /// [`replaced_while_compacted`] once an image was adopted since.
    fn check(&self) -> Result<()> {
        match self.yes() {
            true => Err(replaced_while_compacted()),
            false => Ok(()),
        }
    }

    /// [`Self::check`] at the look `at` names to a test's seam, which runs
    /// just before it: an image the test adopts there is met by this look,
    /// and a look taken out lets it run on to the next. Every look is a
    /// compact's beside the database.
    #[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
    #[inline]
    fn look(&self, at: &str) -> Result<()> {
        #[cfg(test)]
        seam(at);
        let _ = at;
        self.check()
    }
}

/// How many bytes a compact's rewrite copies or writes between two looks
/// at [`Replaced`]: a few hundredths of a second of a copy past the page
/// cache, an atomic read each ([`ask_every`]).
#[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
const ASK_EVERY: u64 = 1 << 20;

/// [`ASK_EVERY`] -- in a unit test 4 KiB, a few of its records, so that its
/// looks are met, unless it holds the shipped value to its promise
/// (`store::ship_looks`).
#[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
#[inline]
fn ask_every() -> u64 {
    #[cfg(test)]
    if !crate::store::looks_shipped() {
        return 4 << 10;
    }
    ASK_EVERY
}

#[cfg(all(
    test,
    feature = "std-fs",
    any(unix, windows),
    target_pointer_width = "64"
))]
thread_local! {
    /// Each look an [`Asked`] took on this thread: its name, where in the
    /// side file, and how many bytes of the records under that name were
    /// written by then -- how a test sees how far apart a rewrite's looks
    /// are, and how much of a record the one that ended it let through.
    static ASKED: std::cell::RefCell<Vec<(&'static str, u64, u64)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// The looks [`Asked`] took on this thread since this was last called
/// ([`ASKED`]), for the tests, which need the graphs.
#[cfg(all(
    test,
    feature = "vector",
    feature = "std-fs",
    any(unix, windows),
    target_pointer_width = "64"
))]
fn asked() -> Vec<(&'static str, u64, u64)> {
    ASKED.with(|a| a.take())
}

/// A compact's side file as it is written, asking every [`ASK_EVERY`]
/// bytes -- and a copy in turn every megabyte of the old file it walks,
/// writing nothing here while it deals the records into its scratch file
/// ([`ImageOut::go_on`]) -- whether an image replaced the database
/// ([`Replaced`]); `look` names its look to a test's seam.
#[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
struct Asked<'a> {
    out: &'a mut crate::fs::SideFile,
    replaced: &'a Replaced,
    next: u64,
    look: &'static str,
    /// Where the records under `look` began ([`ASKED`]).
    #[cfg(test)]
    from: u64,
}

#[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
impl<'a> Asked<'a> {
    fn new(
        out: &'a mut crate::fs::SideFile,
        replaced: &'a Replaced,
        look: &'static str,
    ) -> Asked<'a> {
        let at = out.at();
        Asked {
            out,
            replaced,
            next: at + ask_every(),
            look,
            #[cfg(test)]
            from: at,
        }
    }

    /// Its looks named `look` from the next byte on, the next record's, as
    /// often as before: a look every [`ASK_EVERY`] bytes whichever record
    /// they fall in. Made anew for each record, a look came as much as
    /// twice that apart, the rest of one record's stretch and the next
    /// one's first.
    fn named(&mut self, look: &'static str) {
        self.look = look;
        #[cfg(test)]
        {
            self.from = self.out.at();
        }
    }
}

#[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
impl ImageOut for Asked<'_> {
    /// Written in pieces up to each look: a graph's record, a stretch of a
    /// collection not compacted or a bucket of a copy in turn is one write,
    /// and the P6 soak's worn graph wrote 75 MB in it past the look before.
    fn write(&mut self, mut bytes: &[u8]) -> Result<()> {
        loop {
            let at = self.out.at();
            if at >= self.next {
                self.next = at + ask_every();
                #[cfg(test)]
                ASKED.with(|a| a.borrow_mut().push((self.look, at, at - self.from)));
                self.replaced.look(self.look)?;
            }
            let (piece, rest) = bytes.split_at(bytes.len().min((self.next - at) as usize));
            self.out.write(piece)?;
            if rest.is_empty() {
                return Ok(());
            }
            bytes = rest;
        }
    }
    fn at(&self) -> u64 {
        self.out.at()
    }
    fn patch(&mut self, at: u64, bytes: &[u8]) -> Result<()> {
        self.out.patch(at, bytes)
    }
    fn in_turn(&self, file: u64, live: u64) -> Option<crate::store::InTurn> {
        self.out.in_turn(file, live)
    }
    fn settle(&mut self) -> Result<()> {
        self.out.settle()
    }
    fn go_on(&self, at: &'static str) -> Result<()> {
        self.replaced.look(at)
    }
}

/// An index's field, copied: `(id, value)` in id order.
struct IndexCopy {
    token: u64,
    cid: u32,
    collection: String,
    field: String,
    pos: usize,
    kind: IndexKind,
    ty: DataType,
    /// How the field's text compares: the collation a `@sorted` index
    /// orders its text in, and the fold a `nocase` field's keys are.
    order: TextOrder,
    values: Vec<(DocId, Option<Value>)>,
    /// The collection's store as it stood when the copy was taken, as a
    /// pin takes it ([`Taken`]): `values` is read from it with no lock held
    /// ([`Self::read`]), and it is let go of then, its charge with it --
    /// before the build, and before any other graph's store is taken.
    from: Option<Taken>,
    /// Where the field is in a payload, past the dropped places before it:
    /// what a catch-up round reads of a document looked up under the lock
    /// and read after it ([`crate::store::field_at`]).
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    place: usize,
}

/// An index over several fields' keys, copied: each row's in id order, and
/// the empty index they go into.
#[cfg(feature = "composite")]
struct CompositeCopy {
    token: u64,
    cid: u32,
    collection: String,
    index: Composite,
    keys: Vec<(DocId, crate::composite::RowKey)>,
    /// What the keys were made by: the empty index over the parts.
    keyed: CompositeIndex,
    /// The store, as a pin takes it, and its schema as they stood when the
    /// copy was taken: `keys` is read from them with no lock held, as an
    /// [`IndexCopy`]'s values are.
    from: Option<(Taken, SchemaCell)>,
}

/// A collection's store as a pinned read takes it ([`Store::pinned`]): the
/// id index copied, 12 bytes a row, the segments and the mapped file
/// shared, and the stretches of the file an image writes from left out --
/// a read by id never asks for them, and a mapped tail of single writes
/// holds 16 bytes of them a write. Its id index is charged to the pins'
/// budget while it is held, as a pin's is ([`Database::pin`]): a long read
/// that would take the budget past it runs under the lock meanwhile. A
/// maintenance never declines for it -- reading under the lock instead is
/// what held a server 5-6 s -- and holds it only while it reads: a
/// compact takes each graph's just before that graph's read. Taken for
/// every graph at once, a collection's was held through the builds of
/// the graphs before its own, minutes of them, and past 5.6 to 11 million
/// rows -- its id index, 12 to 24 bytes a row, held and a pin's copy of it
/// past the 256 MiB budget -- every long read of it was declined
/// meanwhile, and ran under the lock.
struct Taken {
    store: Store,
    #[cfg(not(target_arch = "wasm32"))]
    charged: (Arc<std::sync::atomic::AtomicUsize>, usize),
}

impl std::ops::Deref for Taken {
    type Target = Store;

    fn deref(&self) -> &Store {
        &self.store
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for Taken {
    fn drop(&mut self) {
        let (pins, bytes) = &self.charged;
        pins.fetch_sub(*bytes, std::sync::atomic::Ordering::Relaxed);
    }
}

#[cfg(feature = "composite")]
impl CompositeCopy {
    /// Reads every document's key from the store as it stood, with no lock
    /// held.
    fn read(&mut self) -> Result<()> {
        let Some((store, schema)) = self.from.take() else {
            return Ok(());
        };
        self.keys.reserve_exact(store.len());
        let keys = &mut self.keys;
        super::composite_keys(&store, &schema, &self.index, &self.keyed, &mut |id, k| {
            keys.push((id, k))
        })
    }
}

/// One of these is made a maintenance and moved into place once, so the
/// graph's size beside the other variants' costs nothing worth a box.
#[allow(clippy::large_enum_variant)]
enum Built {
    Vector(VectorIndex),
    Hash(HashIndex),
    Text(TextIndex),
    #[cfg_attr(not(feature = "sorted"), allow(dead_code))]
    Sorted(SortedIndex),
    Sparse(SparseIndex),
    #[cfg_attr(not(all(feature = "sorted", feature = "geo")), allow(dead_code))]
    Geo(GeoIndex),
    /// A graph whose vectors pass the bound as the graph places them
    /// (`VectorIndex::insert_held`), refused once the build is done: the
    /// copy holds every vector, and only placing them counts their nodes.
    #[cfg_attr(not(target_pointer_width = "64"), allow(dead_code))]
    Refused(Error),
}

/// The index built from the copy, and the copy: taking a write back out of
/// a hash, text or ordered index needs the value it went in with.
struct BuiltIndex {
    copy: IndexCopy,
    index: Built,
    /// A document the copy or a catch-up round could not read: `create
    /// index` is refused for it, and a compact keeps the graph as it stood.
    broken: Option<Error>,
}

/// Takes the maintenances' tails off the list however the run ends: on an
/// error or a panic in the build, the write path would otherwise go on
/// collecting ids for nobody.
struct Watching<'a> {
    db: &'a RwLock<Database>,
    tokens: Vec<u64>,
}

impl Drop for Watching<'_> {
    fn drop(&mut self) {
        if self.tokens.is_empty() {
            return;
        }
        let mut g = self.db.write().unwrap_or_else(|e| e.into_inner());
        for t in &self.tokens {
            g.unwatch(*t);
        }
    }
}

/// A compact's rewrite beside the database: every collection as it stood
/// when it was taken, its image written into a side file with no lock held,
/// and under the write lock only the writes made meanwhile added to it
/// before it takes the file's place. Written under the lock, 2.1 s of a
/// 1 GB file's compact held every writer out.
#[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
struct Beside {
    side: crate::fs::SideFile,
    /// Whether the stores read their records from the mapped file, and are
    /// pointed at the new one; a database read into memory keeps its live
    /// records in fresh segments instead.
    mapped: bool,
    parts: Vec<BesidePart>,
    history: Option<Vec<u8>>,
    /// The named statements as they stood, written after the collections:
    /// a table defining others at the swap -- a definition or a drop
    /// meanwhile -- leaves the image not fitting. A slot's mark meanwhile
    /// does not: the swap writes each schedule's last mark as it stands
    /// then, so a schedule at a minute's cadence never fails a compact.
    statements: Arc<super::Statements>,
    reclaimed: usize,
    /// Where the counter's header is in the side file, and where the body
    /// it measures begins.
    head_at: u64,
    body_at: u64,
    /// Where the records of the writes made meanwhile hold each store's
    /// frames, as they are copied in: what the database hands over to its
    /// file once the side file is.
    landed: Vec<super::handover::Landed>,
    landed_bytes: u64,
    /// Whether the new file would not fit in memory beside the old one --
    /// or the old one does not fit already, the process waiting for the
    /// disk: written past the page cache, and its pages read in once it is
    /// the database's file rather than before ([`Beside::write`]). The
    /// file it becomes, to read in then.
    past: bool,
    after: Option<crate::store::Base>,
    /// Whether an image replaced the database since the compact began:
    /// asked as the rewrite goes, which ends at the first look that finds
    /// one ([`Asked`]).
    replaced: Replaced,
    /// A round met a change the compact cannot carry -- a collection it
    /// began with altered or dropped, an image adopted -- and copied
    /// nothing more, what it drained from every tail lost: the finish
    /// refuses the compact whatever it finds then. That collection's tail
    /// says so as well, and for good; this holds the refusal where nothing
    /// is left to say it.
    changed: bool,
}

/// One collection of a [`Beside`], as it stood.
#[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
struct BesidePart {
    token: u64,
    cid: u32,
    name: String,
    schema: Vec<u8>,
    next_id: DocId,
    /// The store as it stood: its records in the old file shared, the ones
    /// in memory copied. Pointed at the side file once its image is
    /// written, and handed the writes made meanwhile.
    store: Store,
    /// Whether its dead records are left out.
    compact: bool,
    graphs: Vec<BesideGraph>,
    /// Made while the rewrite ran: not in its image, its documents copied
    /// in as the writes made meanwhile are ([`Database::made_beside`]).
    made: bool,
}

#[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
impl BesidePart {
    /// Whether `db` holds its collection still. By its name, one probe: a
    /// collection is never renamed, and one made again under its name has
    /// another id where this database handed it out. A replica takes its
    /// primary's, and a primary that compacted the dropped collection away
    /// and opened its file again hands that id out once more: dropped and
    /// made again between two looks, the collection is back under the same
    /// name and the same id, and this says held. The part's tail, which
    /// the drop marked for good, then reads as an alter does and the
    /// compact is refused: no write lost, and the next one begins with the
    /// collection as it stands. Asked by id, a walk of the order for each
    /// part, the swap of a file of 3 000 collections held the write lock
    /// 140-183 ms; by name 16-32, as before a collection made meanwhile
    /// was carried.
    fn held_by(&self, db: &Database) -> bool {
        db.collections
            .get(&self.name)
            .is_some_and(|c| c.id == self.cid)
    }
}

/// One graph of a [`BesidePart`], its record taken under the read lock.
#[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
struct BesideGraph {
    field: String,
    /// The graph's record as it stood, held until it is in the side file
    /// ([`Beside::write`]), and its length after.
    record: Vec<u8>,
    len: usize,
    /// The graph's changes when the record was taken.
    changes: u64,
    /// The bytes its record took in the side file once it is.
    written: u64,
}

/// Lets the next rewrite beside the database go ahead however this one
/// ends.
#[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
struct Rewriting<'a>(&'a RwLock<Database>);

#[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
impl Drop for Rewriting<'_> {
    fn drop(&mut self) {
        read(self.0)
            .beside
            .store(false, std::sync::atomic::Ordering::Release);
    }
}

/// The database to copy what the maintenance builds from. A block is open
/// only under the write lock its owner holds, so whatever a read lock
/// finds has landed.
fn read(db: &RwLock<Database>) -> std::sync::RwLockReadGuard<'_, Database> {
    db.read().unwrap_or_else(|e| e.into_inner())
}

/// The database to put the maintenance's result in.
fn write(db: &RwLock<Database>) -> std::sync::RwLockWriteGuard<'_, Database> {
    db.write().unwrap_or_else(|e| e.into_inner())
}

impl Database {
    /// Runs a `create index` or a `compact` beside the database: the build
    /// holds no lock, and the write lock is taken only to catch up with the
    /// writes made during it and put the result in place. `None` for any
    /// other statement.
    pub fn maintain(db: &RwLock<Database>, stmt: &Statement) -> Option<Result<Response>> {
        Self::maintain_with(db, stmt, &mut || {})
    }

    /// [`Self::maintain`], calling `during` once each copy is taken and
    /// before what is built from it, with no lock held: how a test makes
    /// its writes land while a build runs, every time rather than when the
    /// timing happens to allow. A compact of a mapped file takes two, its
    /// graphs' and then its file's.
    #[doc(hidden)]
    pub fn maintain_with(
        db: &RwLock<Database>,
        stmt: &Statement,
        during: &mut dyn FnMut(),
    ) -> Option<Result<Response>> {
        Self::maintained(db, stmt, during).map(|(r, _)| r)
    }

    /// [`Self::maintain`], and how long it held the lock, each hold at its
    /// longest: what a server's log says of a compact or a `create index`,
    /// whoever ran it. Handed back rather than kept on the database, where
    /// a second maintenance finishing first would have its holds read for
    /// this one's.
    pub fn maintain_held(
        db: &RwLock<Database>,
        stmt: &Statement,
    ) -> Option<(Result<Response>, Holds)> {
        Self::maintained(db, stmt, &mut || {})
    }

    fn maintained(
        db: &RwLock<Database>,
        stmt: &Statement,
        during: &mut dyn FnMut(),
    ) -> Option<(Result<Response>, Holds)> {
        let mut holds = Holds::default();
        // What runs under the write lock throughout, its hold its put.
        let mut held = |run: &dyn Fn(&mut Database) -> Result<Response>| {
            let mut g = write(db);
            let began = Began::now();
            let r = run(&mut g);
            holds.put = began.held();
            r
        };
        let r = match stmt {
            // A path's index -- a hash or an ordered one, a value a row, 11
            // and 21 ms over 100 000 documents -- is built under the write
            // lock, as `execute` builds it.
            Statement::CreateIndex { field, .. } if field.contains('.') => {
                held(&|g| g.execute_with(stmt, &[]))
            }
            Statement::CreateIndex {
                collection,
                field,
                kind,
                if_not_exists,
            } => index_online(
                db,
                collection,
                field,
                kind,
                *if_not_exists,
                during,
                &mut holds,
            ),
            #[cfg(feature = "composite")]
            Statement::CreateComposite {
                collection,
                index,
                if_not_exists,
            } => composite_online(db, collection, index, *if_not_exists, during, &mut holds),
            // Refused, the feature named, as `execute` refuses it.
            #[cfg(not(feature = "composite"))]
            Statement::CreateComposite { .. } => held(&|g| g.execute_with(stmt, &[])),
            Statement::Compact(which) => {
                match compact_online(db, which.as_deref(), during, &mut holds, &|| false) {
                    Ok(Some(done)) => Ok(done),
                    Ok(None) => unreachable!("a compact never told to stop gives up"),
                    Err(e) => Err(e),
                }
            }
            _ => return None,
        };
        Some((r, holds))
    }

    /// `store` as a pinned read takes it, charged to the pins' budget until
    /// it is let go of ([`Taken`]).
    fn taken(&self, store: &Store) -> Taken {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let bytes = store.pinned_bytes();
            self.pins
                .fetch_add(bytes, std::sync::atomic::Ordering::Relaxed);
            Taken {
                store: store.pinned(),
                charged: (Arc::clone(&self.pins), bytes),
            }
        }
        // The browser module has no pins, and maintains nothing beside a
        // page (fennec-wasm calls no `maintain`).
        #[cfg(target_arch = "wasm32")]
        Taken {
            store: store.clone(),
        }
    }

    fn watch(&self, cid: u32) -> u64 {
        let mut t = self.tails.lock().unwrap_or_else(|e| e.into_inner());
        t.next += 1;
        let token = t.next;
        t.list.push(Tail {
            token,
            cid,
            ids: Vec::new(),
            schema: false,
        });
        // Set under the read lock, read under the write lock: the lock
        // orders the two, so no stronger ordering is needed.
        self.watched
            .store(true, std::sync::atomic::Ordering::Relaxed);
        token
    }

    /// What a compact beside the database asks to know an image replaced
    /// it since this was taken ([`Replaced`]).
    #[cfg(not(target_arch = "wasm32"))]
    fn replaced(&self) -> Replaced {
        let mut t = self.tails.lock().unwrap_or_else(|e| e.into_inner());
        let images = Arc::clone(t.images.get_or_insert_with(Default::default));
        let at = images.load(std::sync::atomic::Ordering::Relaxed);
        Replaced { images, at }
    }

    fn unwatch(&mut self, token: u64) -> Option<Tail> {
        let t = self.tails.get_mut().unwrap_or_else(|e| e.into_inner());
        let at = t.list.iter().position(|x| x.token == token)?;
        let tail = t.list.swap_remove(at);
        *self.watched.get_mut() = !t.list.is_empty();
        Some(tail)
    }

    /// Checks a `create index`: `Some` answers it without building anything.
    pub(super) fn check_index(
        &self,
        collection: &str,
        field: &str,
        kind: &IndexKind,
        if_not_exists: bool,
    ) -> Result<Option<Response>> {
        let c = self
            .collections
            .get(collection)
            .ok_or_else(|| Error::NotFound(format!("collection `{collection}`")))?;
        // A path into a json field takes an index of its own, beside the
        // field's.
        let path = c
            .schema
            .path_of(field)?
            .map(|_| crate::schema::Field::new(field, DataType::Json));
        let f = match c.schema.path(field).or(path.as_ref()) {
            Some(f) => f,
            None => c
                .schema
                .field(field)
                .ok_or_else(|| Error::NotFound(format!("field `{field}` in `{collection}`")))?,
        };
        // One of its own, or `@text` beside a `@hash`, `@unique` or
        // `@sorted` of its own (`Field::add_index`); a path keeps one.
        let mut with = f.clone();
        if (path.is_some() && f.index != IndexKind::None) || with.add_index(kind.clone()).is_err() {
            let at = format!("an index on field `{field}`");
            if if_not_exists {
                let text = f.text_index().map(IndexKind::Text);
                let have = match (kind, &text) {
                    (IndexKind::Text(_), Some(text)) => text,
                    _ => f.own_index(),
                };
                crate::schema::rule_kept(&at, have, kind)?;
                return Ok(Some(Response::Ok(format!("`{field}` is already indexed"))));
            }
            return Err(Error::Exists(at));
        }
        kind.check(field, &f.ty)?;
        if kind.ttl().is_some() {
            let other = crate::schema::Field::new(field, f.ty.clone()).indexed(kind.clone());
            crate::schema::one_expiry(collection, c.schema.fields.iter().chain([&other]))?;
            #[cfg(feature = "statements")]
            self.expiry_held(collection)?;
        }
        Ok(None)
    }

    /// What a write is refused for before it runs: a storage error, a
    /// replica's -- whose writes come from its primary -- or a lapsed lease.
    /// A compact changes no document, so the last two let it run.
    pub(super) fn may_write(&self, stmt_is_compact: bool) -> Result<()> {
        self.refuse_if_failed()?;
        if stmt_is_compact {
            return Ok(());
        }
        if self.history.following {
            return Err(Error::ReadOnly(
                "this database is a replica: its writes come from its primary".into(),
            ));
        }
        self.fenced()
    }

    /// [`Self::may_write`] for a write that lands as a block: the lease is
    /// asked as the block lands ([`Database::commit`]), where a write it no
    /// longer allows is put back. Asked here as well, it was asked twice a
    /// write: a lone `put` took 898 ns against 827 without a fence, and
    /// asked once takes 846 against 822.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn may_start(&self) -> Result<()> {
        self.refuse_if_failed()?;
        if self.history.following {
            return Err(Error::ReadOnly(
                "this database is a replica: its writes come from its primary".into(),
            ));
        }
        Ok(())
    }

    /// A page has no fence, so the two are one, and this is inlined: a
    /// function of its own was 130 bytes of the browser module, and one
    /// calling the other 14.
    #[cfg(target_arch = "wasm32")]
    #[inline(always)]
    pub(super) fn may_start(&self) -> Result<()> {
        self.may_write(false)
    }

    fn begin_index(
        &self,
        collection: &str,
        field: &str,
        kind: &IndexKind,
        if_not_exists: bool,
    ) -> Result<std::result::Result<IndexCopy, Response>> {
        self.may_write(false)?;
        if let Some(feature) = super::missing_feature(kind) {
            return Err(super::not_built("the index", feature));
        }
        if let Some(done) = self.check_index(collection, field, kind, if_not_exists)? {
            return Ok(Err(done));
        }
        // The documents are read once the lock is let go
        // ([`IndexCopy::read`]): past the page cache each may wait for the
        // disk.
        let c = &self.collections[collection];
        let pos = c.schema.field_pos(field).unwrap();
        Ok(Ok(IndexCopy {
            token: self.watch(c.id),
            cid: c.id,
            collection: collection.to_string(),
            field: field.to_string(),
            pos,
            kind: kind.resolved(),
            ty: c.schema.fields[pos].ty.clone(),
            order: c.schema.fields[pos].text_order(),
            values: Vec::new(),
            from: Some(self.taken(&c.store)),
            place: c.schema.place(pos),
        }))
    }

    fn finish_index(&mut self, b: BuiltIndex) -> Result<Response> {
        let BuiltIndex {
            copy,
            index,
            broken,
        } = b;
        let tail = self.unwatch(copy.token);
        self.refuse_if_failed()?;
        // A long build outlives a lease: the index lands only if it still holds.
        self.fenced()?;
        let changed = || {
            Error::Query(format!(
                "`{}` changed while the index was built; run `create index` again",
                copy.collection
            ))
        };
        let tail = tail.ok_or_else(changed)?;
        if tail.schema || self.named(copy.cid).as_deref() != Some(&copy.collection) {
            return Err(changed());
        }
        // A document a catch-up round could not read, as one read below.
        if let Some(e) = broken {
            return Err(e);
        }
        // A statement bound after `del` meanwhile -- a definition notes no
        // collection's tail -- refuses a `@ttl` here as at the start: this
        // lands outside `commit`, where a block's schema change is held.
        #[cfg(feature = "statements")]
        if copy.kind.ttl().is_some() {
            self.expiry_held(&copy.collection)?;
        }
        let c = self.collections.get_mut(&copy.collection).unwrap();
        let pos = copy.pos;
        let mut ids = tail.ids;
        ids.sort_unstable();
        ids.dedup();
        let old = |id: DocId| {
            copy.values
                .binary_search_by_key(&id, |v| v.0)
                .ok()
                .and_then(|k| copy.values[k].1.as_ref())
        };
        // Beside its other where it has one, as `check_index` found it
        // could be: the schema is the one it was then (`tail.schema`).
        // Asked of a copy before any index goes into its map, and put in
        // place only once one has: a refusal here or a failed read below
        // leaves the maps and the schema both as they were.
        let mut field = c.schema.fields[pos].clone();
        field.add_index(copy.kind.clone())?;
        // The writes made during the build, applied as the write path would
        // have: out with the value the build saw, in with the one there now.
        match index {
            Built::Refused(e) => return Err(e),
            Built::Vector(mut ix) => {
                // Each write may place a node: past the bound, refused here,
                // where nothing has changed yet -- placed, the last would
                // meet `alloc_links`' assert under the write lock. Asked
                // first: run again, it would be refused as surely.
                if past_nodes(&ix, ids.len()) {
                    return Err(crate::vector::graph_full(&copy.field));
                }
                // Each a link under the write lock: past the bound the
                // rounds fell behind the vectors written, and the index is
                // refused rather than every writer held while it catches up.
                let spec = copy.spec();
                if ids.len() > held_links(copy.dim(), &spec) {
                    let left = ids.len();
                    return Err(fell_behind(
                        &copy.collection,
                        &copy.field,
                        left,
                        copy.dim(),
                        &spec,
                    ));
                }
                // `insert` keeps a node that holds the vector already, and
                // retires it otherwise.
                for id in ids {
                    match c.store.read_field(id, pos)? {
                        Some(Value::Vector(v)) => ix.insert(id, &v),
                        _ => ix.remove(id),
                    }
                }
                c.vectors.insert(copy.field.clone(), ix);
            }
            Built::Hash(mut ix) => {
                for id in ids {
                    if let Some(v) = old(id) {
                        ix.remove(&ix.key(v), id);
                    }
                    if let Some(v) = c.store.read_field(id, pos)? {
                        ix.add(ix.key(&v), id);
                    }
                }
                // Asked of the index as it stands once the writes made
                // meanwhile are in: one of them may be the second holder,
                // named as it wrote the value -- a `nocase` key is a fold,
                // and a key files a time, a list's too, as its int.
                if let (true, Some((v, a, b))) = (copy.kind.is_unique(), ix.shared()) {
                    let v = c.store.read_field(a, pos)?.unwrap_or(v);
                    return Err(Error::Duplicate(format!(
                        "`{}.{}` cannot be unique: documents {a} and {b} both hold {}",
                        copy.collection,
                        copy.field,
                        crate::json::named(&v)
                    )));
                }
                c.hashes.insert(copy.field.clone(), Derived::new(ix));
            }
            Built::Text(mut ix) => {
                for id in ids {
                    if let Some(Value::Text(t)) = old(id) {
                        ix.remove(id, t);
                    }
                    if let Some(Value::Text(t)) = c.store.read_field(id, pos)? {
                        ix.insert(id, &t);
                    }
                }
                c.texts.insert(copy.field.clone(), Derived::new(ix));
            }
            Built::Sorted(mut ix) => {
                for id in ids {
                    ix.remove(id, old(id));
                    if let Some(v) = c.store.read_field(id, pos)? {
                        ix.insert(id, Some(&v));
                    }
                }
                c.sorted.push((copy.field.clone(), Derived::new(ix)));
            }
            Built::Sparse(mut ix) => {
                for id in ids {
                    if let Some(Value::Sparse(_, e)) = old(id) {
                        ix.remove(id, e);
                    }
                    if let Some(Value::Sparse(_, e)) = c.store.read_field(id, pos)? {
                        ix.insert(id, &e);
                    }
                }
                c.sparse.push((copy.field.clone(), Derived::new(ix)));
            }
            Built::Geo(mut ix) => {
                for id in ids {
                    ix.remove(id, old(id));
                    if let Some(v) = c.store.read_field(id, pos)? {
                        ix.insert(id, Some(&v));
                    }
                }
                c.geo.push((copy.field.clone(), Derived::new(ix)));
            }
        }
        crate::schema::SchemaCell::make_mut(&mut c.schema).fields[pos] = field;
        let (cid, encoded) = (c.id, c.schema.encode());
        self.wal(REC_ALTER, cid, &encoded)?;
        self.note(cid, SCHEMA_MARK);
        // A schema change landed outside `commit`: the named statements'
        // marks worked out again, as a replica applying this record works
        // them out -- the index a broken statement probes may be back.
        #[cfg(feature = "statements")]
        self.read_statements();
        if let Some(w) = &self.watcher {
            w.notify(self.changes.seq());
        }
        Ok(Response::Ok(format!(
            "index built on `{}.{}`",
            copy.collection, copy.field
        )))
    }

    /// What the keys of an index over several fields are read from with no
    /// lock held, as [`Self::begin_index`] takes a field's.
    #[cfg(feature = "composite")]
    fn begin_composite(
        &self,
        collection: &str,
        comp: &Composite,
        if_not_exists: bool,
    ) -> Result<std::result::Result<CompositeCopy, Response>> {
        self.may_write(false)?;
        if let Some(done) = self.check_composite(collection, comp, if_not_exists)? {
            return Ok(Err(done));
        }
        let c = &self.collections[collection];
        let keyed = super::empty_composite(&c.schema, comp)
            .ok_or_else(|| super::not_built("the index", "composite"))?;
        Ok(Ok(CompositeCopy {
            token: self.watch(c.id),
            cid: c.id,
            collection: collection.to_string(),
            index: comp.clone(),
            keys: Vec::new(),
            keyed,
            from: Some((self.taken(&c.store), c.schema.clone())),
        }))
    }

    /// The index built beside the database put in place under the write
    /// lock, once the writes made meanwhile are in it: each out with the
    /// key the copy saw, in with the one its row holds now.
    #[cfg(feature = "composite")]
    fn finish_composite(
        &mut self,
        copy: CompositeCopy,
        mut built: CompositeIndex,
    ) -> Result<Response> {
        let CompositeCopy {
            token,
            cid,
            collection,
            index,
            keys,
            ..
        } = copy;
        let tail = self.unwatch(token);
        self.refuse_if_failed()?;
        self.fenced()?;
        let changed = || {
            Error::Query(format!(
                "`{collection}` changed while the index was built; run `create index` again"
            ))
        };
        let tail = tail.ok_or_else(changed)?;
        if tail.schema || self.named(cid).as_deref() != Some(&collection) {
            return Err(changed());
        }
        let c = self.collections.get_mut(&collection).unwrap();
        let mut ids = tail.ids;
        ids.sort_unstable();
        ids.dedup();
        for id in ids {
            if let Ok(k) = keys.binary_search_by_key(&id, |e| e.0) {
                built.remove(id, keys[k].1.clone());
            }
            if let Some(doc) = c.store.read(&c.schema, id)? {
                built.insert(id, super::composite_key(&built, &index, &doc));
            }
        }
        // Asked of the index as it stands once the writes made meanwhile
        // are in: one of them may be the second holder.
        if let (true, Some((a, b))) = (index.unique, built.shared()) {
            return Err(super::composite_shared(c, &index, a, b));
        }
        let text = index.keys_text();
        crate::schema::SchemaCell::make_mut(&mut c.schema)
            .composites
            .push(index.clone());
        c.composites.push((index, Derived::new(built)));
        let encoded = c.schema.encode();
        self.wal(REC_ALTER, cid, &encoded)?;
        self.note(cid, SCHEMA_MARK);
        // As `finish_index` does: the marks worked out again.
        #[cfg(feature = "statements")]
        self.read_statements();
        if let Some(w) = &self.watcher {
            w.notify(self.changes.seq());
        }
        Ok(Response::Ok(format!(
            "index built on `{collection}` ({text})"
        )))
    }

    /// The graphs a maintenance builds again beside the database, each by
    /// its collection and field, for [`Self::begin_graph`] to take one at
    /// a time: a compact's, those of `which` holding tombstones and every
    /// worn one whatever `which` names ([`VectorIndex::worn`]); a
    /// rebuild's, the worn ones alone that no rebuild put off
    /// ([`VectorIndex::worn_due`]). Nothing else is: a compact's records
    /// stay in the file until the rewrite streams the live ones into the
    /// new one. A compact naming one collection rebuilt no other's graph,
    /// and wrote it into the new file tombstones and all: the P6 soak's
    /// `compact usertable` every 20 minutes carried the `docs` graph's
    /// 490 000 tombstones, a record of about 75 MB, through each.
    #[cfg(not(target_arch = "wasm32"))]
    fn graphs_rebuilt(&self, which: Rebuild<'_>) -> Result<Vec<(String, u32, String)>> {
        self.may_write(true)?;
        let named = match which {
            Rebuild::Compact(Some(n)) => {
                self.collection(n)?;
                Some(n)
            }
            _ => None,
        };
        // A compact the volume has no room for is refused before its graph
        // phase: past it, each graph with a tombstone was rebuilt for a
        // rewrite that could not be written, at every look of a server's.
        if matches!(which, Rebuild::Compact(_)) {
            self.room_to_compact(named)?;
        }
        let every = matches!(which, Rebuild::Compact(None));
        let (floor, seq) = (self.worn_floor, self.changes.seq());
        let mut due = Vec::new();
        for name in &self.order {
            let c = &self.collections[name];
            let target = every || named == Some(name.as_str());
            for (field, ix) in &c.vectors {
                let rebuilt = match which {
                    Rebuild::Compact(_) => (target && ix.dead() > 0) || ix.worn(floor),
                    Rebuild::Worn => ix.worn_due(floor, seq),
                };
                if rebuilt {
                    due.push((name.clone(), c.id, field.clone()));
                }
            }
        }
        Ok(due)
    }

    /// Whether a graph is worn: its tombstones outnumber its live nodes,
    /// and number at least [`super::GRAPH_WORN_FLOOR`] or what
    /// [`Self::set_worn_floor`] set ([`VectorIndex::worn`]). Two counts a
    /// graph, kept as the writes land: no node is read.
    pub fn graphs_worn(&self) -> bool {
        let floor = self.worn_floor;
        self.collections
            .values()
            .any(|c| c.vectors.values().any(|ix| ix.worn(floor)))
    }

    /// Whether [`Self::rebuild_worn`] would build a graph again now: no
    /// maintenance runs beside the database -- a compact rebuilds every
    /// worn graph, and the next look finds it done -- no storage error
    /// stopped the writes, and a graph is worn that no rebuild kept as it
    /// stood in the last as many writes as its tombstones
    /// ([`VectorIndex::worn_due`]). Two counts and a change a graph: no
    /// node is read.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn rebuild_due(&self) -> bool {
        let (floor, seq) = (self.worn_floor, self.changes.seq());
        self.failed.is_none()
            && !self.maintaining()
            && self
                .collections
                .values()
                .any(|c| c.vectors.values().any(|ix| ix.worn_due(floor, seq)))
    }

    /// One of the graphs [`Self::graphs_rebuilt`] named, with its collection's
    /// store as it stands, to read its vectors from once the lock is let go
    /// ([`IndexCopy::read`]) as `create index` reads them, and its tail's
    /// token: taken just before that read, the store's charge to the pins'
    /// budget held only through it ([`Taken`]). The vectors read under this
    /// lock held it -- and every writer, and every reader behind a waiting
    /// writer -- 5 to 6 s in the P6 soak's dry run 5, a page fault each past
    /// the page cache (20 000 documents of a 2 GB file mapped in a
    /// container of 512 MB). `None` where the collection was dropped or
    /// made again, or the field's graph is gone, since it was named.
    #[cfg(not(target_arch = "wasm32"))]
    fn begin_graph(&self, name: &str, cid: u32, field: &str) -> Option<IndexCopy> {
        let c = self.collections.get(name).filter(|c| c.id == cid)?;
        c.vectors.get(field)?;
        let pos = c.schema.field_pos(field)?;
        Some(IndexCopy {
            token: self.watch(c.id),
            cid: c.id,
            collection: name.to_string(),
            field: field.to_string(),
            pos,
            kind: c.schema.fields[pos].index.clone(),
            ty: c.schema.fields[pos].ty.clone(),
            order: TextOrder::BYTES,
            values: Vec::new(),
            from: Some(self.taken(&c.store)),
            place: c.schema.place(pos),
        })
    }

    /// Puts the rebuilt graphs in place, each caught up with the writes
    /// the rounds left ([`catch_up_graphs`]), and names those it kept as
    /// they stood. A compact's rewrite follows ([`rewrite_beside`]); a
    /// rebuild's graphs reach the file as a server's keeper writes them
    /// (`Database::save_graphs`).
    ///
    /// `refused` words the refusal where a collection changed meanwhile: a
    /// compact's says to run it again, a rebuild's that the next one tries.
    #[cfg(not(target_arch = "wasm32"))]
    fn finish_graphs(
        &mut self,
        built: Vec<BuiltIndex>,
        refused: fn(&str) -> Error,
    ) -> Result<Placed> {
        let tails: Vec<Option<Tail>> = built.iter().map(|b| self.unwatch(b.copy.token)).collect();
        self.refuse_if_failed()?;
        // Every collection asked before any graph is placed: a refusal
        // places none. Asked as each was placed, a compact of two whose
        // second was altered meanwhile put the first's graph in place and
        // then refused -- with the ids a round drained for it lost, so it
        // held a document's old vector and the graph keeper would have
        // saved it so.
        for (b, t) in built.iter().zip(&tails) {
            let moved = t.as_ref().is_none_or(|t| t.schema);
            if moved || self.named(b.copy.cid).as_deref() != Some(&b.copy.collection) {
                return Err(refused(&b.copy.collection));
            }
        }
        // What the write lock's links may cost, the graphs' together.
        let mut room = held_cost();
        let mut placed = Placed::default();
        let kept = &mut placed.kept;
        for (b, t) in built.into_iter().zip(tails) {
            let keep = |why| KeptGraph {
                collection: b.copy.collection.clone(),
                field: b.copy.field.clone(),
                why,
            };
            // A document it cannot read leaves the graph as it stands,
            // tombstones and all, and answering as it did: one built
            // without it would not, and the compact is never refused for
            // what a document holds.
            if b.broken.is_some() {
                kept.push(keep(KeptFor::Unread));
                continue;
            }
            let Some(Tail { mut ids, .. }) = t else {
                unreachable!("every tail was asked for above")
            };
            ids.sort_unstable();
            ids.dedup();
            let mut ix = match b.index {
                Built::Vector(ix) => ix,
                // Its live vectors past the bound, or a round's writes with
                // them (`graph_round`): the graph they are in stays, as one
                // a document it cannot read leaves.
                Built::Refused(_) => {
                    kept.push(keep(KeptFor::Full));
                    continue;
                }
                _ => unreachable!("only graphs are rebuilt beside a mapped compact"),
            };
            // Each write made meanwhile places a node at most, one its own
            // write may not have -- a row whose other field it wrote is
            // taken out and put in again: past the bound, the graph stays
            // as it stood, as where a document does not read, rather than
            // meet `alloc_links`' assert under the write lock. Asked before
            // the links' cost, which it spends none of.
            if past_nodes(&ix, ids.len()) {
                kept.push(keep(KeptFor::Full));
                continue;
            }
            // The rounds fell behind the vectors written: the graph stays as
            // it stands, as where a document does not read, for the next
            // compact, rather than every writer held while it catches up.
            let cost = links_cost(ids.len(), b.copy.link_cost());
            if cost > room {
                kept.push(keep(KeptFor::Behind(ids.len())));
                continue;
            }
            room -= cost;
            let c = self.collections.get_mut(&b.copy.collection).unwrap();
            let caught: Result<()> = ids.into_iter().try_for_each(|id| {
                ix.remove(id);
                if let Some(Value::Vector(v)) = c.store.read_field(id, b.copy.pos)? {
                    ix.insert(id, &v);
                }
                Ok(())
            });
            // As where the copy was taken: a document it cannot read leaves
            // the graph as it stands.
            match caught {
                Ok(()) => {
                    // The tombstones it drops are changes its record leaves
                    // out: a rebuild drops at least as many as a record
                    // waits for (`GRAPH_WORN_FLOOR`), so the keeper writes
                    // the new graph at its next look, where an open after a
                    // crash would restore the old one's record, tombstones
                    // and all. The record a compact wrote of the graph it
                    // replaces describes a graph that is no more: dead, as
                    // a record the keeper appended is, for the file's own
                    // compaction to count (`Garbage`). Kept, it held the
                    // tombstones' vectors and links out of the dead bytes
                    // until the next compact.
                    let (dropped, record) = c.vectors.get(&b.copy.field).map_or((0, 0), |old| {
                        (
                            old.dead().saturating_sub(ix.dead()),
                            old.persisted().kept.load(Relaxed),
                        )
                    });
                    ix.changed_by(dropped as u64);
                    // A panic here leaves the graph the writes kept up to
                    // date in place, whole, and the database as it was: a
                    // rebuild writes nothing, and opens no block.
                    #[cfg(test)]
                    super::unwinding::panic_at("placing");
                    c.vectors.insert(b.copy.field, ix);
                    self.kept = self.kept.saturating_sub(record);
                    placed.dropped += dropped;
                    placed.graphs += 1;
                }
                Err(_) => kept.push(KeptGraph {
                    collection: b.copy.collection,
                    field: b.copy.field,
                    why: KeptFor::Unread,
                }),
            }
        }
        // A graph kept as it stood is tried again by a rebuild only once as
        // many writes as its tombstones have landed (`worn_due`): one
        // behind its writes would be built again at every look -- 5 s
        // apart -- every core spent on a graph the rounds could not catch
        // up with. That many writes linked that many nodes, so a try kept
        // costs no more than one placed. Each graph waits on its own: put
        // off for the database, every other worn graph waited out the kept
        // one's tombstones, which doubled between its tries where a
        // document stayed unread.
        let seq = self.changes.seq();
        for k in &placed.kept {
            let ix = self
                .collections
                .get_mut(&k.collection)
                .and_then(|c| c.vectors.get_mut(&k.field));
            if let Some(ix) = ix {
                let wait = ix.dead().max(self.worn_floor);
                ix.put_off(seq.saturating_add(wait as u64));
            }
        }
        // The writes made meanwhile may have left the new graphs a tombstone
        // or two; those wait for the next rebuild rather than having the
        // graph rebuilt again under the lock.
        Ok(placed)
    }

    /// What a rewrite beside the database copies under the read lock: each
    /// collection's schema, counter and store as they stand -- its records
    /// in the mapped file shared, the ones in memory copied -- and its
    /// graphs' records, written here, as `save_graphs` writes them, with
    /// the writers held off. `None` where the sink has no file to write
    /// beside, and the rewrite holds the write lock instead.
    #[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
    fn begin_beside(&self, which: Option<&str>, replaced: &Replaced) -> Result<Option<Beside>> {
        self.may_write(true)?;
        let (path, free) = {
            let sink = self.sink.lock().unwrap_or_else(|e| e.into_inner());
            (sink.side(), sink.free_bytes())
        };
        let Some(path) = path else {
            return Ok(None);
        };
        // An image adopted since the graph phase -- an adoption waiting on
        // the write lock its last graph was placed under gets it first --
        // ends the compact here, before every graph of the image's database
        // is serialized below under this lock, 75 MB of the P6 soak's. Under
        // the read lock no image comes after it.
        replaced.look("copy")?;
        let targets: Vec<&str> = match which {
            Some(n) => {
                self.collection(n)?;
                vec![n]
            }
            None => self.order.iter().map(String::as_str).collect(),
        };
        // Asked again as the side file is made: the writes made during the
        // graph phase, 50 s at 100 000 x 768, took the room it found.
        if let Some(free) = free {
            self.room_in(which, free)?;
        }
        let side = crate::fs::SideFile::create(&path)?;
        let mut parts = Vec::with_capacity(self.order.len());
        for name in &self.order {
            let c = &self.collections[name];
            let graphs = c
                .vectors
                .iter()
                .filter(|(_, ix)| !ix.is_empty())
                .map(|(f, ix)| BesideGraph {
                    field: f.clone(),
                    record: ix.serialize_graph(),
                    len: 0,
                    changes: ix.changes(),
                    written: 0,
                })
                .collect();
            parts.push(BesidePart {
                token: 0,
                cid: c.id,
                name: name.clone(),
                schema: c.schema.encode(),
                next_id: c.store.next_id(),
                store: c.store.clone(),
                compact: targets.contains(&name.as_str()),
                graphs,
                made: false,
            });
        }
        let reclaimed = targets
            .iter()
            .map(|n| self.collections[*n].store.dead_bytes())
            .sum();
        let history = (self.history.following || !self.history.lineage.is_empty())
            .then(|| self.history.record());
        for p in &mut parts {
            p.token = self.watch(p.cid);
        }
        Ok(Some(Beside {
            side,
            mapped: self.mapped,
            parts,
            history,
            statements: self.statements.clone(),
            reclaimed,
            head_at: 0,
            body_at: 0,
            landed: Vec::new(),
            landed_bytes: 0,
            past: false,
            after: None,
            replaced: replaced.clone(),
            changed: false,
        }))
    }

    /// The collections made since a rewrite beside the database last looked:
    /// those none of its parts is, by the ids of the parts it holds, each
    /// a collection the database holds. Each is a part of the rewrite from
    /// here, taken as a fresh store with the counter and the dropped places
    /// its collection has, and every id it holds. Its records go into the
    /// side file after the image's, as they went into the file after the
    /// records before them ([`made_into`]), and its documents as the writes
    /// made meanwhile do: every one of them was. Watched from here where
    /// `watching` holds the rewrite's tokens; under the write lock, at the
    /// finish, nothing is written after it. A compare where none was made:
    /// as many parts as collections. Not by the ids handed out since: a
    /// replica's next id is the highest it applied, and a primary that
    /// compacted a dropped collection away and opened its file again hands
    /// that id out again, below it.
    #[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
    fn made_beside(
        &self,
        mut held: Vec<u32>,
        mut watching: Option<&mut Vec<u64>>,
    ) -> Vec<(BesidePart, Vec<DocId>)> {
        if self.order.len() == held.len() {
            return Vec::new();
        }
        held.sort_unstable();
        let mut made = Vec::new();
        for name in &self.order {
            let c = &self.collections[name];
            if held.binary_search(&c.id).is_ok() {
                continue;
            }
            let token = match watching.as_deref_mut() {
                Some(tokens) => {
                    let token = self.watch(c.id);
                    tokens.push(token);
                    token
                }
                None => 0,
            };
            let mut store = Store::new();
            store.set_dropped(&c.schema.dropped);
            store.raise_next_id(c.store.next_id());
            let part = BesidePart {
                token,
                cid: c.id,
                name: name.clone(),
                schema: c.schema.encode(),
                next_id: c.store.next_id(),
                store,
                compact: false,
                graphs: Vec::new(),
                made: true,
            };
            made.push((part, c.store.ids()));
        }
        made
    }

    /// Adds to a rewrite written beside the database the writes made while
    /// it was, and puts it in place: under the write lock, the side file
    /// takes the file's place and each collection the store pointed at it.
    /// A collection made meanwhile is carried, as its records went into the
    /// file after the image's ([`Database::made_beside`]). One the image
    /// holds altered, dropped or made again meanwhile -- or one made
    /// meanwhile, altered once a round took it, and not dropped since --
    /// leaves the image not fitting, as a named statement defined or
    /// dropped does, and so does a round that stopped at such a change
    /// ([`Beside::changed`]): the compact says so rather than put it in
    /// place.
    #[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
    fn finish_beside(&mut self, mut b: Beside) -> Result<(Response, Vec<Store>)> {
        let began = std::time::Instant::now();
        let tails: Vec<Option<Tail>> = b.parts.iter().map(|p| self.unwatch(p.token)).collect();
        self.refuse_if_failed()?;
        // Its tails say the collections changed, and the image is why. The
        // seam here runs under the write lock: a test's adopts nothing.
        b.replaced.look("swap")?;
        let history = (self.history.following || !self.history.lineage.is_empty())
            .then(|| self.history.record());
        let same = !b.changed
            && history == b.history
            && (Arc::ptr_eq(&self.statements, &b.statements)
                || self.statements.defines_as(&b.statements))
            && b.parts
                .iter()
                .zip(&tails)
                .all(|(p, t)| match p.held_by(self) {
                    true => t.as_ref().is_some_and(|t| !t.schema),
                    // Made meanwhile and dropped since: let go of below.
                    false => p.made,
                });
        if !same {
            return Err(changed_beside());
        }
        // What was written since the last round of catching up: the rest of
        // the image, in no step past the cache -- the sync below puts it on
        // disk at once, where each step past the first would wait for the
        // one before it under the lock (`SideFile::unstepped`).
        b.side.unstepped();
        // A collection made meanwhile and dropped since the last round: its
        // drop goes in after its records. Then those made since the last
        // round, after any drop of a name they took again.
        let mut written = Vec::with_capacity(b.parts.len());
        for (p, t) in std::mem::take(&mut b.parts).into_iter().zip(tails) {
            match t {
                Some(t) if p.held_by(self) => {
                    written.push(t.ids);
                    b.parts.push(p);
                }
                _ => b.let_go_of(&p)?,
            }
        }
        let held = b.parts.iter().map(|p| p.cid).collect();
        for (p, ids) in self.made_beside(held, None) {
            made_into(&mut b.side, &p)?;
            written.push(ids);
            b.parts.push(p);
        }
        // Every collection a part: one that was not would be gone from the
        // new file.
        if self.order.len() != b.parts.len() {
            return Err(changed_beside());
        }
        let mut docs = crate::store::Snapshot::default();
        for (p, mut ids) in b.parts.iter_mut().zip(written) {
            let live = &self.collections[&p.name];
            ids.sort_unstable();
            ids.dedup();
            live.store.snapshot(&ids, &mut docs)?;
            // Its looks find what the one above found: no image is adopted
            // while this lock is held.
            copy_writes(
                p,
                &docs,
                &mut b.side,
                &b.replaced,
                &mut b.landed,
                &mut b.landed_bytes,
            )?;
            // An id handed out and deleted meanwhile left no record; it must
            // not come back.
            let next = live.store.next_id();
            if next > p.store.next_id() {
                p.store.raise_next_id(next);
                let mut counter = Vec::with_capacity(9);
                put_uvarint(&mut counter, next);
                put_record(&mut b.side, REC_NEXTID, p.cid, &counter)?;
            }
        }
        // Each schedule's last mark as it stands at the swap, after the
        // definitions the image holds: one landed meanwhile, or pending.
        let side = &mut b.side;
        self.last_marks(&mut |body| put_record(side, super::REC_STATEMENT, 0, body))?;
        let imaged = b.side.at();
        // A server's run noted after the image, as a rewrite under the
        // lock notes it (`Database::note_run`): before the patches, which
        // flush what is buffered, so its bytes go with the image's last
        // and the compact makes no write more (the I/O gate's `io-compact`
        // counted one).
        self.note_after_image(&mut b.side)?;
        let len = b.side.at();
        // In place, in bytes a mapping covers (`Beside::write`'s), which a
        // `&[u8]` must never see change: its stores are this compact's
        // alone until the swap below, on this thread, and no slice of it
        // outlives the read that took it (`fs::Mapping`).
        b.side
            .patch(b.head_at + 1, &self.changes.seq().to_le_bytes())?;
        b.side
            .patch(b.head_at + 9, &(imaged - b.body_at).to_le_bytes())?;
        b.side.sync()?;
        let r = self.sink_mut().adopt(b.side.path(), b.side.file());
        self.storage(r)?;
        b.side.adopted();
        // The file is the new one now: a panic before every store points
        // at it fails the database, as one in a compact under the lock does.
        self.unwinding(
            |db| Ok(db.adopted_beside(b, len, began)),
            Self::compact_unwound,
        )
    }

    /// [`Self::finish_beside`] once the side file took the file's place:
    /// each store pointed at it, and the stores they replace handed back.
    #[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
    fn adopted_beside(
        &mut self,
        mut b: Beside,
        len: u64,
        began: std::time::Instant,
    ) -> (Response, Vec<Store>) {
        #[cfg(test)]
        super::unwinding::panic_at("adopted");
        *self.appended.get_mut() = len;
        // A database read into memory hands nothing over to its file.
        match b.mapped {
            true => {
                self.landed = std::mem::take(&mut b.landed);
                self.landed_bytes = b.landed_bytes;
            }
            false => self.forget_landed(),
        }
        // The stores they replace go back to the caller, to be let go of
        // once the lock is: their index, their segments and the old file's
        // mapping, the last of which unmapped the file -- 10 to 15 ms of a
        // 19 to 31 ms swap over a 1 GB file.
        let mut retired = Vec::with_capacity(b.parts.len());
        for p in b.parts {
            let c = self.collections.get_mut(&p.name).unwrap();
            retired.push(std::mem::replace(&mut c.store, p.store));
            // Each graph is as its record left it, and changed by the
            // writes after it; its record is what the file keeps of it
            // (`compacted_to`), and one it holds no record of keeps none.
            for ix in c.vectors.values() {
                ix.persisted().kept.store(0, Relaxed);
            }
            for g in &p.graphs {
                if let Some(ix) = c.vectors.get(&g.field) {
                    let saved = ix.persisted();
                    saved.changes.store(g.changes, Relaxed);
                    saved.at.store(len, Relaxed);
                    saved
                        .node_bytes
                        .store((g.len / ix.len().max(1)) as u64, Relaxed);
                    saved.kept.store(g.written, Relaxed);
                }
            }
        }
        self.dirty = false;
        self.compacted_to(len);
        self.swap_held = began.elapsed();
        let done = Response::Ok(format!("compaction done, {} bytes reclaimed", b.reclaimed));
        (done, retired)
    }
}

/// Copies into a rewrite written beside the database the writes made since
/// it was taken, or since the last round: the ids drained from the tails at
/// once, and their documents a few thousand at a time -- looked up under the
/// read lock and copied after it ([`Store::snapshot`]). Copied under it, a
/// round held the writers out for as long as its reads of the file took:
/// one of 408 708 ids held it 592 ms, and with the pages first brought in
/// outside it a writer at 170k updates a second still ran at 910 through
/// the worst 100 ms of a 1 GB file's first round. A document written again
/// after its copy is in the tail again, for the next round. How many ids it
/// copied; the next round takes those written meanwhile, and the write lock
/// only the last few. `longest` is the longest hold of the read lock so
/// far.
///
/// What bounds the last is the rounds' pace against the writers', and
/// nothing else. A round copies a write with no lock held for less than its
/// writer paid under the write lock: appended, put in the id index and
/// noted there, and a `put` of a few documents built and encoded there too.
/// A server builds and encodes a block's `put`s of [`PREPARE_AT`] documents
/// or more before the lock -- a `POST /<name>`'s, `/query`'s, `/batch`'s
/// ([`Database::prepare`], fennec-http's `early_put`) -- and still, beside
/// 1 000-row bulk puts into a collection with no index, each round copied a
/// third of the one before or less. The write lock copies what was written
/// during the last round and during the handover after it
/// ([`Beside::hand_over`]) of every row the rounds copied: at 30 000 rows a
/// second that took 48 ms and left 2 000-4 000 rows to a swap of 10-29 ms,
/// but beside a writer as fast as three CPUs went, 43 000-50 000 rows a
/// second, it took 9-11 s, and the swap copied the 550 000-620 000 written
/// meanwhile, every writer held 3.8-6.4 s (docs/design/storage.md). A
/// bound needs a design of its own: a compact cannot keep the old file as
/// it keeps a graph, and one refused past a bound would be refused at every
/// try beside a steady ingest; handing the copies over round by round,
/// which would bound the memory they hold till then as well, is the
/// likelier way. A graph's rounds have no margin at all -- a link costs as
/// much as the one the write that made it paid, and a block's puts link on
/// every core -- so the write lock links what costs [`GRAPH_HELD`] at
/// most. A document the store cannot look up fails the compact: the new
/// file would be without it.
#[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
fn catch_up(
    db: &RwLock<Database>,
    b: &mut Beside,
    longest: &mut Duration,
    watching: &mut Vec<u64>,
) -> Result<usize> {
    b.replaced.look("catch up")?;
    let Drained {
        ids: mut drained,
        gone,
        refused,
        made,
    } = drain_beside(db, b, longest, watching)?;
    // A collection made meanwhile and dropped since: its drop goes in after
    // its records, before any made again under its name below.
    for &i in gone.iter().rev() {
        let p = b.parts.remove(i);
        drained.remove(i);
        b.let_go_of(&p)?;
    }
    // A collection it began with changed: the finish refuses the rewrite,
    // and copies nothing more -- what this round drained is lost, so
    // nothing may let the finish take it.
    if refused {
        b.changed = true;
        return Ok(0);
    }
    // One made since the last look: its schema and counter, and every
    // document it holds copied in this round, as the writes made meanwhile
    // are -- every one of them was.
    for (p, ids) in made {
        made_into(&mut b.side, &p)?;
        b.parts.push(p);
        drained.push(Some(ids));
    }
    let mut copied = 0;
    let mut docs = crate::store::Snapshot::default();
    'parts: for (p, ids) in b.parts.iter_mut().zip(drained) {
        // Made meanwhile and altered since a look took it: its records in
        // the side file read as the schema before, so nothing more of it is
        // copied, and the finish refuses the compact unless it is dropped
        // by then. The round goes on with the others: what it drained of
        // theirs is copied here or nowhere.
        let Some(mut ids) = ids else {
            continue;
        };
        ids.sort_unstable();
        ids.dedup();
        copied += ids.len();
        // Asked before each chunk and as it is copied: a replica's first
        // round holds every change applied while the side file was
        // written, 10^5 at the P6 soak's pace, each copied from the file
        // the image replaced and then synced.
        for chunk in ids.chunks(CATCH_UP_CHUNK) {
            b.replaced.look("chunk")?;
            if !looked_up(db, &p.name, p.cid, chunk, &mut docs, longest)? {
                // Gone: one made meanwhile has its drop written at the next
                // look, and the rest of the round is copied; any other
                // refuses the compact at its finish.
                match p.made {
                    true => continue 'parts,
                    false => {
                        b.changed = true;
                        return Ok(0);
                    }
                }
            }
            copy_writes(
                p,
                &docs,
                &mut b.side,
                &b.replaced,
                &mut b.landed,
                &mut b.landed_bytes,
            )?;
        }
    }
    Ok(copied)
}

/// What a round of a rewrite beside the database found under one hold of
/// the read lock ([`drain_beside`]).
#[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
struct Drained {
    /// Each part's ids written since the last round, as [`drain`] has them:
    /// `None` where its collection's schema changed or it is gone.
    ids: Vec<Option<Vec<DocId>>>,
    /// The parts made meanwhile whose collection was dropped since, in
    /// order, their tails let go of.
    gone: Vec<usize>,
    /// A collection the rewrite began with changed or is gone: the finish
    /// refuses it.
    refused: bool,
    /// The collections made since the rewrite last looked, each a part from
    /// here with every id it holds ([`Database::made_beside`]); none where
    /// a change refuses the compact.
    made: Vec<(BesidePart, Vec<DocId>)>,
}

/// [`drain`] for a rewrite beside the database, under the one hold: the
/// parts made meanwhile and dropped since, whether one it began with
/// changed, and the collections made since it last looked, each watched
/// from here -- its token in `watching`, so that however the compact ends
/// its tail goes. A part made meanwhile and altered since a look took it
/// is none of these: still held, it is copied no more ([`catch_up`]).
#[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
fn drain_beside(
    db: &RwLock<Database>,
    b: &mut Beside,
    longest: &mut Duration,
    watching: &mut Vec<u64>,
) -> Result<Drained> {
    let g = read(db);
    let began = Began::now();
    g.refuse_if_failed()?;
    let mut tails = g.tails.lock().unwrap_or_else(|e| e.into_inner());
    let ids: Vec<_> = b.parts.iter().map(|p| tails.drain(p.token)).collect();
    let (mut gone, mut refused) = (Vec::new(), false);
    for (i, p) in b.parts.iter().enumerate() {
        if ids[i].is_some() {
            continue;
        }
        match (p.made, p.held_by(&g)) {
            (true, false) => gone.push(i),
            // Altered: copied no more.
            (true, true) => {}
            (false, _) => refused = true,
        }
    }
    // Its tail goes here: nothing will write under its id again.
    if !gone.is_empty() {
        tails
            .list
            .retain(|t| !gone.iter().any(|&i| b.parts[i].token == t.token));
        g.watched
            .store(!tails.list.is_empty(), std::sync::atomic::Ordering::Relaxed);
    }
    drop(tails);
    // Every part but those gone is a collection the database holds: one
    // dropped or altered is noted on its tail, and its drain says so.
    let made = match refused {
        true => Vec::new(),
        false => {
            let held = (b.parts.iter().enumerate())
                .filter(|(i, _)| !gone.contains(i))
                .map(|(_, p)| p.cid)
                .collect();
            g.made_beside(held, Some(watching))
        }
    };
    *longest = (*longest).max(began.held());
    Ok(Drained {
        ids,
        gone,
        refused,
        made,
    })
}

/// The ids written under each of `tokens` since the last round, drained
/// under one hold of the read lock, every tail's: `None` where a
/// collection's schema changed or it is gone, which the finish refuses.
#[cfg(not(target_arch = "wasm32"))]
fn drain(
    db: &RwLock<Database>,
    tokens: &[u64],
    longest: &mut Duration,
) -> Result<Vec<Option<Vec<DocId>>>> {
    let g = read(db);
    let began = Began::now();
    g.refuse_if_failed()?;
    let mut tails = g.tails.lock().unwrap_or_else(|e| e.into_inner());
    let drained = tokens.iter().map(|t| tails.drain(*t)).collect();
    drop(tails);
    *longest = (*longest).max(began.held());
    Ok(drained)
}

/// `ids` of the collection `name` looked up under one hold of the read lock
/// into `docs` ([`Store::snapshot`]), to be read once it is let go; `false`
/// where the collection is gone, which the finish refuses.
#[cfg(not(target_arch = "wasm32"))]
fn looked_up(
    db: &RwLock<Database>,
    name: &str,
    cid: u32,
    ids: &[DocId],
    docs: &mut crate::store::Snapshot,
    longest: &mut Duration,
) -> Result<bool> {
    let g = read(db);
    let began = Began::now();
    let r = match g.collections.get(name).filter(|c| c.id == cid) {
        Some(live) => live.store.snapshot(ids, docs).map(|()| true),
        None => Ok(false),
    };
    *longest = (*longest).max(began.held());
    r
}

/// Catches the graphs built beside the database up with the writes made
/// while they were, in rounds: each round's ids drained from the tails at
/// once, their documents looked up under the read lock a few thousand at a
/// time and read after it, as the rewrite's rounds copy theirs
/// ([`catch_up`]), and each vector linked into its graph with no lock held
/// -- under the write lock, a link at 768 dimensions takes about a
/// millisecond ([`GRAPH_HELD`]), and a build of seconds meets thousands of
/// writes. A round whose links cost less than [`GRAPH_DONE`] at
/// [`HELD_DIM`] dimensions ends them, and the write lock takes the few
/// written during it, costing [`GRAPH_HELD`] at most. `retire`: a write is
/// taken out of the graph before it goes in again, as a compact's rebuilt
/// graph always took the writes made meanwhile (`finish_graphs`); else a
/// node holding the vector already is kept, as `create index` keeps it
/// (`finish_index`). `stop` is asked before each round and as a round
/// links ([`graph_round`]): `false` once it said to give up, the graphs
/// let go of.
#[cfg(not(target_arch = "wasm32"))]
fn catch_up_graphs(
    db: &RwLock<Database>,
    built: &mut [BuiltIndex],
    retire: bool,
    longest: &mut Duration,
    stop: &dyn Fn() -> bool,
) -> Result<bool> {
    for _ in 0..CATCH_UP_ROUNDS {
        if stop() {
            return Ok(false);
        }
        let done = GRAPH_DONE * link_cost(HELD_DIM, &VectorIndexSpec::default());
        if graph_round(db, built, retire, longest, stop)? < done {
            break;
        }
    }
    Ok(!stop())
}

/// A round of [`catch_up_graphs`]: what the links it made cost
/// ([`link_cost`]), 0 once a collection changed, which the finish refuses
/// whole. A chunk that cannot
/// be looked up or read leaves its graph as it stood (`broken`), as one the
/// copy cannot read does: a compact keeps it, and `create index` is
/// refused. A chunk that may take its graph past the nodes a graph holds
/// ([`past_nodes`]) is linked into it by none: the graph is refused
/// (`Built::Refused`) -- a compact keeps it, and says so, and `create
/// index` is refused naming the field -- where linked, the last node met
/// `alloc_links`' assert with no lock held, the maintenance a panic.
#[cfg(not(target_arch = "wasm32"))]
fn graph_round(
    db: &RwLock<Database>,
    built: &mut [BuiltIndex],
    retire: bool,
    longest: &mut Duration,
    stop: &dyn Fn() -> bool,
) -> Result<u64> {
    let tokens: Vec<u64> = built.iter().map(|b| b.copy.token).collect();
    let drained = drain(db, &tokens, longest)?;
    if drained.iter().any(Option::is_none) {
        return Ok(0);
    }
    let mut caught: u64 = 0;
    let mut docs = crate::store::Snapshot::default();
    for (b, mut ids) in built.iter_mut().zip(drained.into_iter().flatten()) {
        // A graph left as it stood takes nothing more.
        let (Built::Vector(ix), None) = (&mut b.index, &b.broken) else {
            continue;
        };
        ids.sort_unstable();
        ids.dedup();
        caught = caught.saturating_add(links_cost(ids.len(), b.copy.link_cost()));
        let mut full = false;
        for chunk in ids.chunks(CATCH_UP_CHUNK) {
            // Given up: what is left is linked by none, the graph let go of
            // (`catch_up_graphs`).
            if stop() {
                return Ok(0);
            }
            if past_nodes(ix, chunk.len()) {
                full = true;
                break;
            }
            let linked = match looked_up(
                db,
                &b.copy.collection,
                b.copy.cid,
                chunk,
                &mut docs,
                longest,
            ) {
                Ok(true) => link_looked_up(ix, &docs, b.copy.place, retire, stop),
                Ok(false) => return Ok(0),
                Err(e) => Err(e),
            };
            if let Err(e) = linked {
                b.broken = Some(e);
                break;
            }
        }
        if full {
            b.index = Built::Refused(crate::vector::graph_full(&b.copy.field));
        }
    }
    Ok(caught)
}

/// Whether `writes` written to the rows of `ix` may take it past
/// [`crate::vector::MAX_NODES`], each counted as the node it may place:
/// one a compact's graph takes out and puts in again, `create index`'s
/// one its row's node does not hold. Asked before any of them is linked,
/// by a round of a chunk and by the write lock of the last round's writes.
#[cfg(target_pointer_width = "64")]
#[inline]
fn past_nodes(ix: &VectorIndex, writes: usize) -> bool {
    ix.nodes() + writes > crate::vector::MAX_NODES
}

/// [`past_nodes`] where no graph can pass the bound: a 32-bit build's
/// memory stops far short of it.
#[cfg(not(target_pointer_width = "64"))]
#[inline(always)]
fn past_nodes(_: &VectorIndex, _: usize) -> bool {
    false
}

/// Links the documents a round looked up into `ix`, with no lock held: each
/// vector at `place` in its payload, and each document without one taken
/// out. `retire` as [`catch_up_graphs`] says. Once `stop` says to give up,
/// asked every [`STOP_EVERY`] documents, the rest are linked by none: a
/// chunk at 768 dimensions links for seconds on one thread.
#[cfg(not(target_arch = "wasm32"))]
fn link_looked_up(
    ix: &mut VectorIndex,
    docs: &crate::store::Snapshot,
    place: usize,
    retire: bool,
    stop: &dyn Fn() -> bool,
) -> Result<()> {
    #[cfg(test)]
    seam("round");
    let (mut met, mut stopped) = (0usize, false);
    docs.each(|id, payload| {
        met += 1;
        stopped = stopped || (met.is_multiple_of(STOP_EVERY) && stop());
        if stopped {
            return Ok(());
        }
        match payload
            .map(|p| crate::store::field_at(p, place))
            .transpose()?
        {
            Some(Value::Vector(v)) => {
                if retire {
                    ix.remove(id);
                }
                ix.insert(id, &v);
            }
            _ => ix.remove(id),
        }
        Ok(())
    })
}

/// Writes into a rewrite's side file a collection made while it ran, as
/// the file has it: its schema and then its counter, as `image_into` lays
/// a collection out -- the counter alone, its documents copied in after as
/// writes are ([`copy_writes`]).
#[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
fn made_into(side: &mut crate::fs::SideFile, p: &BesidePart) -> Result<()> {
    put_record(side, REC_CREATE, p.cid, &p.schema)?;
    let mut counter = Vec::with_capacity(9);
    put_uvarint(&mut counter, p.next_id);
    put_record(side, REC_NEXTID, p.cid, &counter)
}

/// Each of `docs` (ascending, once each) takes the state it had when they
/// were looked up, over the one the image holds, in a data record appended
/// to the side file: inside the image, where the counter's header says it
/// stands. The store holds those frames alone in memory, and hands them
/// over as the ones of a record appended later ([`Database::hand_over`]).
/// [`Replaced`] is asked every [`ASK_EVERY`] bytes copied and written: a
/// chunk of documents may be megabytes.
#[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
fn copy_writes(
    p: &mut BesidePart,
    docs: &crate::store::Snapshot,
    side: &mut crate::fs::SideFile,
    replaced: &Replaced,
    landed: &mut Vec<super::handover::Landed>,
    landed_bytes: &mut u64,
) -> Result<()> {
    let mut frames = Vec::new();
    let mut next = ask_every() as usize;
    docs.each(|id, payload| {
        if frames.len() >= next {
            next = frames.len() + ask_every() as usize;
            replaced.look("framed")?;
        }
        match payload {
            Some(payload) => frames.extend(p.store.append(OP_PUT, id, payload)),
            None if p.store.contains(id) => frames.extend(p.store.append(OP_DEL, id, &[])),
            None => {}
        }
        Ok(())
    })?;
    if !frames.is_empty() {
        let mut asked = Asked::new(side, replaced, "copied");
        let mut data = Summed::begin(&mut asked, REC_DATA, p.cid, frames.len())?;
        let at = data.at();
        super::handover::note(landed, landed_bytes, p.cid, frames.len(), at);
        data.write(&frames)?;
        data.end()?;
    }
    Ok(())
}

#[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
impl Beside {
    /// Leaves out a part made meanwhile whose collection was dropped since:
    /// its records stand in the side file, so a drop goes in after them, as
    /// it did into the file -- and before a collection made again under its
    /// name, which an open would otherwise take the drop for. Its frames'
    /// runs go too, the store they were for with it.
    fn let_go_of(&mut self, p: &BesidePart) -> Result<()> {
        put_record(&mut self.side, REC_DROP, p.cid, &[])?;
        self.landed.retain(|l| l.run().0 != p.cid);
        self.landed_bytes = self.landed.iter().map(|l| l.run().1).sum();
        Ok(())
    }

    /// Hands the frames the catch-up copied into each store over to the
    /// side file, as the database hands its own over to its file, with no
    /// lock held. Left to the database, the first write after the swap
    /// handed over the 400 MB the rounds had copied, under the write lock:
    /// readers waited 158 ms.
    fn hand_over(&mut self) -> Result<()> {
        if !self.mapped || self.landed.is_empty() {
            return Ok(());
        }
        let base = self.side.map()?;
        let mut runs = Vec::new();
        for p in &mut self.parts {
            runs.clear();
            runs.extend(
                self.landed
                    .iter()
                    .map(|l| l.run())
                    .filter(|r| r.0 == p.cid)
                    .map(|(_, len, at)| (len, at)),
            );
            // A store that refuses keeps its frames, and its runs stay noted
            // for the database's next handover.
            if !runs.is_empty() && p.store.hand_over(&base, &runs) {
                let cid = p.cid;
                self.landed.retain(|l| l.run().0 != cid);
            }
        }
        self.landed_bytes = self.landed.iter().map(|l| l.run().1).sum();
        Ok(())
    }

    /// Writes the image into the side file, with no lock held, in the
    /// layout `Database::image_into` writes, and points each store at it.
    fn write(&mut self) -> Result<()> {
        let side = &mut self.side;
        self.head_at = MAGIC.len() as u64;
        // The counter and the body's length, both put in under the lock.
        side.write(&image_head(0))?;
        self.body_at = side.at();
        if let Some(h) = &self.history {
            side.write(h)?;
        }
        // Read into memory, the live records are copied into fresh segments
        // here, with no lock held, and stay there: the database keeps them
        // in memory, as it was opened to. Over a mapped file the documents
        // holding a dropped field's value are written again into the copy's
        // segments, until it is pointed at the new file below. Either way a
        // dropped place's value becomes a `null` and the place stays. Each
        // reads the collection whole, so it asks as it goes.
        for p in self.parts.iter_mut().filter(|p| p.compact) {
            self.replaced.look("reclaim")?;
            let mut next = ask_every();
            let ask = |read: u64| match read >= next {
                true => {
                    next = read + ask_every();
                    self.replaced.look("reclaimed")
                }
                false => Ok(()),
            };
            match self.mapped {
                false => p.store = p.store.compacted(ask)?,
                true => p.store.reclaim(ask)?,
            }
        }
        let mut placed = Vec::with_capacity(self.parts.len());
        for p in &mut self.parts {
            self.replaced.look("part")?;
            // The collection's records written through one `Asked`, which
            // looks every `ASK_EVERY` bytes whichever record they fall in:
            // the index of its frames is one record of about 4 bytes a
            // document, 40 MB at 10 million, written once its walk in
            // memory is done, and a graph's was 75 MB in the P6 soak.
            let mut asked = Asked::new(side, &self.replaced, "index");
            put_record(&mut asked, REC_CREATE, p.cid, &p.schema)?;
            let bytes = match p.compact {
                true => p.store.live_len(),
                false => p.store.image_len(),
            };
            // As `Database::image_into` writes it, the frames' index behind
            // the counter.
            let mut counter = Vec::with_capacity(9);
            put_uvarint(&mut counter, p.next_id);
            if bytes > 0 {
                p.store.image_index(p.compact, &mut counter);
            }
            put_record(&mut asked, REC_NEXTID, p.cid, &counter)?;
            if bytes > 0 {
                asked.named("asked");
                let mut data = Summed::begin(&mut asked, REC_DATA, p.cid, bytes)?;
                placed.push(Some(data.at()));
                match p.compact {
                    true => p.store.compact_live(&mut data)?,
                    false => p.store.write_image(&mut data)?,
                }
                data.end()?;
            } else {
                placed.push(None);
            }
            for g in &mut p.graphs {
                // The field's name, then the graph, streamed into one
                // record: the bytes `put_record` writes of the two laid end
                // to end. Copied into one payload first, the graph was held
                // twice while it was written -- 75 MB more of the P6 soak's
                // worn graph. Let go of once it is in the side file, its
                // length kept for the swap.
                let mut name = Vec::with_capacity(g.field.len() + 9);
                crate::codec::encode_str(&mut name, &g.field);
                let at = asked.at();
                asked.named("graph");
                let mut record =
                    Summed::begin(&mut asked, REC_GRAPH, p.cid, name.len() + g.record.len())?;
                record.write(&name)?;
                record.write(&g.record)?;
                record.end()?;
                g.written = asked.at() - at;
                g.len = g.record.len();
                g.record = Vec::new();
            }
        }
        // A named statement's record is its text: asked at the sync below.
        for st in self.statements.iter() {
            put_record(side, super::REC_STATEMENT, 0, &st.encode())?;
        }
        // The image on disk now, so that the fsync under the lock covers
        // only what is added there -- unless the database it holds is gone.
        self.replaced.look("sync")?;
        side.sync()?;
        // Asked again past the sync, seconds of it past the page cache: an
        // image adopted meanwhile left a compact of 600 MB to read every
        // page of its side file in below for nothing, 0.37 s and 30 000
        // faults that read the disk.
        self.replaced.look("synced")?;
        if !self.mapped {
            return Ok(());
        }
        let base = side.map()?;
        // Where a test adopts an image the touch's own stop meets.
        #[cfg(test)]
        seam("mapped");
        // Every page of the new file is touched here, with no lock held: left
        // to the readers, the first read of each after the swap waited on its
        // fault, the read p50 went from 2 to 100 us for two seconds and the
        // updates from 150k to 4k a second. Touched here a fault at a time,
        // 1.2 GB took 3 s; asked for ahead ([`crate::fs::touch`]), 0.7.
        //
        // Unless the two files do not fit in memory together: read in now,
        // the new file's pages push out the old one's, which the reads and
        // the writes need until the swap -- so they are read in after it,
        // the old file's pages gone with it. In a container held to 2 GB,
        // compacting at 1.4-1.9 GB into 1.1, read in before the swap the
        // writer ran at 6.2k updates a second through a compact and the
        // swap held the lock 24-60 ms, its last writes' pages pushed out;
        // after it, 18.6k and 6-14 ms, 5M updates in 85 s against 170.
        match self.past {
            false => crate::fs::touch(&base, &|| self.replaced.yes()),
            true => self.after = Some(base.clone()),
        }
        self.replaced.look("touched")?;
        for (p, at) in self.parts.iter_mut().zip(placed) {
            match at {
                Some(at) if p.compact => p.store.relocate_live(&base, at),
                Some(at) => p.store.relocate_image(&base, at),
                None => p.store.let_go(),
            }
        }
        Ok(())
    }
}

impl IndexCopy {
    /// The dimensions of the vectors a graph's copy holds.
    fn dim(&self) -> usize {
        match self.ty {
            DataType::Vector(dim, _) => dim,
            _ => 0,
        }
    }

    /// The settings of the graph built from this copy: its field's.
    fn spec(&self) -> VectorIndexSpec {
        match &self.kind {
            IndexKind::Vector(spec) => *spec,
            _ => VectorIndexSpec::default(),
        }
    }

    /// What a link into the graph built from this copy costs the lock
    /// ([`link_cost`]).
    #[cfg(not(target_arch = "wasm32"))]
    fn link_cost(&self) -> u64 {
        link_cost(self.dim(), &self.spec())
    }

    /// Reads the field of every document of the store as it stood when the
    /// copy was taken, with no lock held, and lets the store go: a record
    /// there never moves -- the file is only appended to, and a store
    /// cloned shares nothing a write changes in place (`Arc::make_mut`), as
    /// a pinned read's does -- so what it reads is what the read lock would
    /// have read then. The writes made since are each in the copy's tail.
    /// `stop` is asked every [`STOP_EVERY`] documents, and once it says so
    /// the rest are read by none: whether every one was read.
    fn read(&mut self, stop: &dyn Fn() -> bool) -> Result<bool> {
        let Some(store) = self.from.take() else {
            return Ok(true);
        };
        self.values.reserve_exact(store.len());
        for id in store.iter_ids() {
            if self.values.len().is_multiple_of(STOP_EVERY) && stop() {
                return Ok(false);
            }
            self.values.push((id, store.read_field(id, self.pos)?));
            #[cfg(test)]
            if self.values.len() == 1 {
                seam("read");
            }
        }
        Ok(true)
    }

    /// A compact's graph built from the copy -- or, where a document of it
    /// does not read, from nothing and marked so, for `finish_graphs` to
    /// keep the graph as it stood. `None` once `stop` said to give up, as
    /// the copy was read or the graph built ([`VectorIndex::insert_held_until`]).
    #[cfg(not(target_arch = "wasm32"))]
    fn rebuilt(mut self, stop: &dyn Fn() -> bool) -> Option<BuiltIndex> {
        match self.read(stop) {
            Ok(true) => {}
            Ok(false) => return None,
            Err(e) => {
                self.values.clear();
                return Some(BuiltIndex {
                    broken: Some(e),
                    ..self.build()
                });
            }
        }
        let (IndexKind::Vector(spec), DataType::Vector(dim, prec)) = (&self.kind, &self.ty) else {
            unreachable!("only graphs are rebuilt")
        };
        let mut ix = VectorIndex::with_precision(*dim, *spec, *prec);
        let items = self.vectors();
        ix.reserve(items.len());
        let index = match ix.insert_held_until(&items, false, &self.field, stop) {
            Ok(true) => Built::Vector(ix),
            Ok(false) => return None,
            Err(e) => Built::Refused(e),
        };
        Some(BuiltIndex {
            copy: self,
            index,
            broken: None,
        })
    }

    /// The copy's vectors, given up by it: a vector comes out of the graph
    /// by its id alone, so the copy holds no second set.
    fn vectors(&mut self) -> Vec<(DocId, Vec<f32>)> {
        self.values
            .iter_mut()
            .filter_map(|(id, v)| match v.take() {
                Some(Value::Vector(v)) => Some((*id, v)),
                _ => None,
            })
            .collect()
    }

    fn build(mut self) -> BuiltIndex {
        let index = match &self.kind {
            IndexKind::Vector(spec) => {
                let DataType::Vector(dim, prec) = self.ty else {
                    unreachable!("checked when the copy was taken")
                };
                let mut ix = VectorIndex::with_precision(dim, *spec, prec);
                let items = self.vectors();
                ix.reserve(items.len());
                match ix.insert_held(&items, false, &self.field) {
                    Ok(()) => Built::Vector(ix),
                    Err(e) => Built::Refused(e),
                }
            }
            IndexKind::Hash { .. } => {
                let mut ix = HashIndex::folding(self.order.fold);
                for (id, v) in &self.values {
                    if let Some(v) = v {
                        ix.add(ix.key(v), *id);
                    }
                }
                Built::Hash(ix)
            }
            IndexKind::Text(spec) => {
                let mut ix = TextIndex::new(*spec);
                for (id, v) in &self.values {
                    if let Some(Value::Text(t)) = v {
                        ix.insert(*id, t);
                    }
                }
                ix.shrink_to_fit();
                Built::Text(ix)
            }
            #[cfg(not(feature = "sorted"))]
            IndexKind::Sorted { .. } => unreachable!("`create index` refuses what the build lacks"),
            #[cfg(feature = "sorted")]
            IndexKind::Sorted { .. } => match SortedIndex::build(
                &self.ty,
                self.order,
                &mut self.values.iter().map(|(id, v)| (*id, v.clone())),
            ) {
                Ok(ix) => Built::Sorted(ix),
                Err(e) => Built::Refused(e),
            },
            IndexKind::Inverted => {
                let mut ix = SparseIndex::new();
                for (id, v) in &self.values {
                    if let Some(Value::Sparse(_, e)) = v {
                        ix.insert(*id, e);
                    }
                }
                ix.shrink_to_fit();
                Built::Sparse(ix)
            }
            #[cfg(not(all(feature = "sorted", feature = "geo")))]
            IndexKind::Geo => unreachable!("`create index` refuses what the build lacks"),
            #[cfg(all(feature = "sorted", feature = "geo"))]
            IndexKind::Geo => match GeoIndex::build(
                &mut self
                    .values
                    .iter()
                    .filter_map(|(id, v)| Some((*id, crate::geo::point_in(v.as_ref()?)?))),
            ) {
                Ok(ix) => Built::Geo(ix),
                Err(e) => Built::Refused(e),
            },
            IndexKind::None => unreachable!("a create index names its kind"),
        };
        BuiltIndex {
            copy: self,
            index,
            broken: None,
        }
    }
}

fn index_online(
    db: &RwLock<Database>,
    collection: &str,
    field: &str,
    kind: &IndexKind,
    if_not_exists: bool,
    during: &mut dyn FnMut(),
    holds: &mut Holds,
) -> Result<Response> {
    let mut copy = {
        let g = read(db);
        let began = Began::now();
        let copy = g.begin_index(collection, field, kind, if_not_exists);
        holds.copy = began.held();
        match copy? {
            Ok(copy) => copy,
            Err(done) => return Ok(done),
        }
    };
    let mut watching = Watching {
        db,
        tokens: vec![copy.token],
    };
    during();
    copy.read(&|| false)?;
    #[cfg_attr(target_arch = "wasm32", allow(unused_mut))]
    let mut built = copy.build();
    // A graph's build takes seconds, and the writes made meanwhile are
    // linked into it beside the database too. The other indexes' builds
    // take milliseconds -- 11 to 21 ms over 100 000 documents -- and catch
    // up under the write lock.
    #[cfg(not(target_arch = "wasm32"))]
    if matches!(built.index, Built::Vector(_)) {
        catch_up_graphs(
            db,
            std::slice::from_mut(&mut built),
            false,
            &mut holds.rounds,
            &|| false,
        )?;
    }
    let r = {
        let mut g = write(db);
        let began = Began::now();
        let r = g.finish_index(built);
        holds.put = began.held();
        r
    };
    watching.tokens.clear();
    r
}

/// `create index` over several fields beside the database: the keys read
/// from the store as it stood and put in order with no lock held -- the
/// inserts are the build -- and the writes made meanwhile caught up with
/// under the write lock.
#[cfg(feature = "composite")]
fn composite_online(
    db: &RwLock<Database>,
    collection: &str,
    comp: &Composite,
    if_not_exists: bool,
    during: &mut dyn FnMut(),
    holds: &mut Holds,
) -> Result<Response> {
    let mut copy = {
        let g = read(db);
        let began = Began::now();
        let copy = g.begin_composite(collection, comp, if_not_exists);
        holds.copy = began.held();
        match copy? {
            Ok(copy) => copy,
            Err(done) => return Ok(done),
        }
    };
    let mut watching = Watching {
        db,
        tokens: vec![copy.token],
    };
    during();
    copy.read()?;
    let built = CompositeIndex::build(copy.keyed.parts().to_vec(), copy.keys.clone())?;
    let r = {
        let mut g = write(db);
        let began = Began::now();
        let r = g.finish_composite(copy, built);
        holds.put = began.held();
        r
    };
    watching.tokens.clear();
    r
}

/// `stop` as [`graphs_online`] asks it: told during the graph phase, the
/// compact ends there, `None`, and its rewrite never begins.
fn compact_online(
    db: &RwLock<Database>,
    which: Option<&str>,
    during: &mut dyn FnMut(),
    holds: &mut Holds,
    stop: &dyn Fn() -> bool,
) -> Result<Option<Response>> {
    // No record is copied under a lock: the graphs holding tombstones are
    // rebuilt here, beside the database, and the rewrite -- the live records
    // streamed into a new file, 2.1 s for 1 GB, a dropped field's values
    // reclaimed on the way and its places kept -- is written beside it too.
    // Copying every record into a fresh store under the read lock and
    // building every index again, as a database read into memory once did,
    // took a 427 MB file to +899 MB of heap; the indexes are keyed by id, and
    // the documents are the same ones. A collection holding a dropped place
    // was compacted under the write lock, its places taken out, until a
    // compact kept them (docs/design/storage.md#dropped-places).
    #[cfg(not(target_arch = "wasm32"))]
    {
        // Told to stop in its graph phase, the compact ends there rather
        // than go on to its rewrite: nothing is written before the rewrite
        // -- the side file is its own -- and no graph placed, so the file
        // and the graphs stand as the writes left them, as a rebuild
        // stopped leaves them. Gone on to the rewrite, the graphs kept as
        // they stood, a close waited the rewrite out, 2.1 s a gigabyte,
        // and the rewrite wrote each worn graph's record, tombstones and
        // all, which the graph phase is there to drop.
        //
        // An image adopted meanwhile -- a replica's, its primary's -- ends
        // it wherever it is, the graph phase at its stop's next look and
        // the rewrite at its own ([`Replaced`]), said rather than `None`:
        // the compact was of a database that is gone.
        let replaced = read(db).replaced();
        let ended = || stop() || replaced.yes();
        if graphs_online(db, Rebuild::Compact(which), during, holds, &ended)?.is_none() {
            replaced.check()?;
            return Ok(None);
        }
        rewrite_beside(db, which, during, holds, &replaced).map(Some)
    }
    // The browser module has no thread to build beside the page and no
    // file to write beside its own, and maintains nothing (fennec-wasm
    // calls no `maintain`): its compact is `execute`'s, under the lock.
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (during, holds, stop);
        let mut g = write(db);
        g.may_write(true)?;
        g.compact(which, true).map(Some)
    }
}

#[cfg(target_arch = "wasm32")]
impl Database {
    /// [`Database::rebuild_worn`] where there is no thread to build beside
    /// the page: every worn graph built again under the lock, as a
    /// compact's are. The browser module's `compact` rebuilds them too,
    /// whatever it names, and a page compacts when it says so.
    pub fn rebuild_worn(db: &RwLock<Database>) -> Option<(Result<Response>, Holds)> {
        let mut g = write(db);
        if g.may_write(true).is_err() || !g.graphs_worn() {
            return None;
        }
        let (graphs, dropped) = g.rebuild_graphs_here(&[]);
        Some((
            Ok(Response::Ok(rebuilt_said(graphs, dropped))),
            Holds::default(),
        ))
    }
}

/// The graphs `which` names built again beside the database: each graph's
/// vectors read from its store with no lock held, the writes made meanwhile
/// caught up with in rounds, and the graphs put in place under the write
/// lock ([`Database::finish_graphs`]), the last round's links bounded by
/// [`GRAPH_HELD`]. A compact's graph phase, before its rewrite, and a
/// rebuild's whole ([`Database::rebuild_worn`]): what it put in place,
/// `holds` holding its holds of the lock and the graphs it kept as they
/// stood. Refused -- the database failed, a collection changed meanwhile --
/// it places none: each graph stands as the writes left it.
///
/// `stop` is a rebuild's, and a host's compact's (a statement's never says
/// so): asked before each graph, as its vectors are read and linked,
/// before each round and under the write lock before any graph is placed,
/// and once it says to give up, `None`, every graph standing as the writes
/// left it. Asked under that lock last, a holder letting the database go
/// under its own -- a close, a release, a shutdown -- finds no graph placed
/// after it.
#[cfg(not(target_arch = "wasm32"))]
fn graphs_online(
    db: &RwLock<Database>,
    which: Rebuild<'_>,
    during: &mut dyn FnMut(),
    holds: &mut Holds,
    stop: &dyn Fn() -> bool,
) -> Result<Option<Placed>> {
    let refused: fn(&str) -> Error = match which {
        Rebuild::Compact(_) => changed_while_compacted,
        Rebuild::Worn => changed_while_rebuilt,
    };
    // Once said, said for the rest of it, whatever `stop` says after: a
    // release refused takes its word back (`held::taken_back`), and a round
    // told to give up -- between its chunks (`graph_round`) or within one
    // (`link_looked_up`) -- left the rest of its writes unlinked, a graph
    // missing them that must never be placed: a yes at one look alone, the
    // last round's chunk, placed one holding a row's old vector.
    let said = std::cell::Cell::new(false);
    let latched = || {
        said.set(said.get() || stop());
        said.get()
    };
    let stop: &dyn Fn() -> bool = &latched;
    let due = {
        let g = read(db);
        let began = Began::now();
        let due = g.graphs_rebuilt(which);
        holds.copy = began.held();
        due?
    };
    let mut watching = Watching {
        db,
        tokens: Vec::with_capacity(due.len()),
    };
    // Each graph's store taken just before its vectors are read, and
    // let go once they are: its charge to the pins' budget held
    // through that read alone, never through another graph's build.
    let mut built = Vec::with_capacity(due.len());
    for (name, cid, field) in &due {
        if stop() {
            return Ok(None);
        }
        #[cfg(test)]
        seam("begin");
        let copy = {
            let g = read(db);
            let began = Began::now();
            let copy = g.begin_graph(name, *cid, field);
            holds.copy = holds.copy.max(began.held());
            copy
        };
        // A collection gone since the look above may be gone with the
        // database, an image adopted meanwhile: that ends it as the image's,
        // not as a collection that changed.
        let Some(copy) = copy else {
            return match stop() {
                true => Ok(None),
                false => Err(refused(name)),
            };
        };
        watching.tokens.push(copy.token);
        if built.is_empty() {
            during();
        }
        let Some(b) = copy.rebuilt(stop) else {
            return Ok(None);
        };
        built.push(b);
    }
    if due.is_empty() {
        during();
    }
    if !catch_up_graphs(db, &mut built, true, &mut holds.rounds, stop)? {
        return Ok(None);
    }
    // A rebuild's last point with no lock held, past its rounds' looks.
    #[cfg(test)]
    if matches!(which, Rebuild::Worn) {
        seam("finish");
    }
    let r = {
        let mut g = write(db);
        if stop() {
            for t in watching.tokens.drain(..) {
                g.unwatch(t);
            }
            return Ok(None);
        }
        let began = Began::now();
        let r = g.finish_graphs(built, refused);
        holds.put = began.held();
        r
    };
    watching.tokens.clear();
    let mut placed = r?;
    holds.kept = std::mem::take(&mut placed.kept);
    Ok(Some(placed))
}

#[cfg(not(target_arch = "wasm32"))]
impl Database {
    /// Builds again, beside the database, every graph whose tombstones
    /// outnumber its live nodes ([`Self::graphs_worn`]), without them: a
    /// compact's graph phase without the file's rewrite. A tombstone keeps
    /// its vector and its lists -- about 230 bytes of heap at 16
    /// dimensions -- and its vector and links in the graph's record, so a
    /// collection whose vectors are written over grew both without end
    /// until a compact that rebuilt its graph: in the P6 soak 20 000 live
    /// nodes carried 490 000 tombstones by its fifth hour, 113 MB of heap
    /// and a 75 MB record. The vectors are read and linked with no lock
    /// held, the writes made meanwhile caught up with in rounds, and the
    /// write lock taken for the last round's links -- [`GRAPH_HELD`] at
    /// most -- and to put each graph in place; one that falls behind its
    /// writes, holds a document it cannot read or would pass its nodes is
    /// kept as it stood and named in the holds ([`Holds::kept`]), tried
    /// again once as many writes as its own tombstones have landed. The
    /// record a compact beside the database wrote of a graph it replaces
    /// counts as dead from then ([`Garbage`]). It writes nothing: the
    /// rebuilt graph reaches the file as a server's keeper writes it
    /// (`Database::save_graphs`), or at the next checkpoint or compact.
    ///
    /// While it runs the heap holds the old graph, the live vectors copied
    /// out of the documents and the new graph at once: the old graph and
    /// half again at most, since a worn graph's live nodes are fewer than
    /// half its nodes, and the copies on top.
    ///
    /// `None` where nothing is due -- no graph worn, a maintenance running
    /// beside the database, the writes stopped by a storage error, or a
    /// rebuild kept each worn graph too few writes ago. A server runs it
    /// beside its compacts, on the thread they run on, every 5 s
    /// (`fennec_http::link::keep`), a replica's too -- its graphs are its
    /// own and it is sent none -- and the native library's [`Compactor`]
    /// where no compact is due; an app embedding the engine calls it from
    /// a thread of its own, or starts a `Compactor`.
    pub fn rebuild_worn(db: &RwLock<Database>) -> Option<(Result<Response>, Holds)> {
        Self::rebuild_worn_until(db, &|| false)
    }

    /// [`Self::rebuild_worn`], giving up once `stop` says so: asked before
    /// each graph, every [`STOP_EVERY`] documents it reads and links, between
    /// the graph's batches -- a few hundred nodes, a quarter of a second at
    /// 100 000 x 768 -- before each round, and under the write lock before
    /// a graph is placed. Given up, it places none, puts off no graph's
    /// next rebuild, and answers `None`: what a close, a release or a
    /// shutdown asks of a rebuild under way, which would otherwise hold the
    /// database, and its file's lock, for the whole build -- 50 s at
    /// 100 000 x 768, several on a phone's 20 000 x 768.
    pub fn rebuild_worn_until(
        db: &RwLock<Database>,
        stop: &dyn Fn() -> bool,
    ) -> Option<(Result<Response>, Holds)> {
        // What it says from here on holds for the rest of the rebuild
        // (`graphs_online`'s latch).
        if stop() || !read(db).rebuild_due() {
            return None;
        }
        let mut holds = Holds::default();
        match graphs_online(db, Rebuild::Worn, &mut || {}, &mut holds, stop) {
            Ok(Some(placed)) => Some((Ok(placed.said()), holds)),
            Ok(None) => None,
            Err(e) => Some((Err(e), holds)),
        }
    }

    /// A `compact` of every collection beside the database, as
    /// [`Self::maintain_held`] runs one, giving up in its graph phase once
    /// `stop` says so, where [`Self::rebuild_worn_until`] asks it: then it
    /// has written nothing and placed no graph, and answers `None`. What a
    /// host's compact runs ([`super::compact_when_due_until`]): the
    /// graph phase rebuilds every graph with a tombstone, worn or not,
    /// each as long as a rebuild takes -- 50 s at 100 000 x 768 -- which a
    /// close, a release or a shutdown would otherwise wait out. A rewrite
    /// begun runs to its end, its file in place or none, but for an image
    /// adopted meanwhile, which ends it at its next look ([`Replaced`]).
    pub(crate) fn compact_beside_until(
        db: &RwLock<Database>,
        stop: &dyn Fn() -> bool,
    ) -> Option<(Result<Response>, Holds)> {
        let mut holds = Holds::default();
        match compact_online(db, None, &mut || {}, &mut holds, stop) {
            Ok(Some(done)) => Some((Ok(done), holds)),
            Ok(None) => None,
            Err(e) => Some((Err(e), holds)),
        }
    }
}

/// Rounds of catching up with the writes made meanwhile before the write
/// lock is taken for the rest; each takes those written during the one
/// before, and a round under `CATCH_UP_DONE` ids ends them -- a graph's
/// rounds, under [`GRAPH_DONE`].
#[cfg(not(target_arch = "wasm32"))]
const CATCH_UP_ROUNDS: usize = 16;
#[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
const CATCH_UP_DONE: usize = 1_000;
/// A graph's round whose links cost less than this many at [`HELD_DIM`]
/// dimensions ends its rounds ([`catch_up_graphs`]): each is a link into
/// the graph under the write lock that follows, where a rewrite's is a
/// copy of the record.
#[cfg(not(target_arch = "wasm32"))]
const GRAPH_DONE: u64 = 64;
/// What the write lock's links cost at most once a graph's rounds end, its
/// graphs' together -- what was written during the last round -- counted
/// as this many links into graphs of [`HELD_DIM`] dimensions at the default
/// `m` and `ef_construction`: a link costs about its dimensions and 64
/// more, times its beam and its neighbours past the defaults
/// ([`link_cost`]), so the write lock links 128 at 768 dimensions, 66 at
/// 1 536, 33 at 3 072 and 1 331 at 16, and at 768 dimensions 64 at
/// `ef_construction` 400, 32 at `m` 32 with it and 10 at `m` 48 with 800
/// ([`held_links`]). A single link took at the median, into a graph of
/// 20 000 vectors on one core of an M-series Mac, 0.08 ms at 16
/// dimensions, 0.15 at 128, 0.38 at 384, 0.82-0.89 at 768, 1.80 at 1 536
/// and 3.7 at 3 072, and 1.14 ms into one of 100 000 x 768: the bound
/// holds every writer 85-125 ms into 20 000 vectors at any of those
/// dimensions and about a third more into 100 000, under the 0.19-0.31 s
/// the rewrite's copy holds the soak's file -- and 75-117 ms at the `m`
/// and `ef_construction` timed past the defaults. Counted in links alone,
/// 128 held it 230 ms at 1 536 dimensions and 470 at 3 072, and 10 at 16;
/// at dimensions alone, 1.0 s at `m` 48 and `ef_construction` 800.
/// Twice [`GRAPH_DONE`]: a round ends costing less than 64, and where the
/// links keep up with the vectors written the round after it costs less
/// again, so only a burst or writes that outran 16 rounds pass it. Past it
/// a compact keeps the graph as it stood, for the next, and says so
/// ([`KeptGraph`]), and `create index` is refused ([`fell_behind`]); with no
/// bound the last hold linked whatever the 16th round left, without end
/// where the writes outran the links. A graph whose one link costs more
/// than the whole bound -- at 768 dimensions `m` times `ef_construction`
/// past 409 600, each at its default at least: `m` 16 with an
/// `ef_construction` past 25 600 -- links none under the lock, and any
/// vector written during its last round keeps it or refuses its
/// `create index`.
const GRAPH_HELD: u64 = 128;
/// The dimensions [`GRAPH_HELD`] counts its links at.
const HELD_DIM: usize = 768;

/// What a link into a graph of `dim` dimensions built by `spec` costs the
/// lock, in dimensions at the default `m` and `ef_construction`: each
/// distance it measures reads them all, and the walk itself costs about
/// 64 more ([`GRAPH_HELD`]), each layer searched with a beam of
/// `ef_construction` whose every node's neighbours, up to `m` of them, are
/// measured (`VectorIndex::link_node`). The links timed at 16 to 3 072
/// dimensions fit the dimensions within a fifth: over at 128 and 384, under
/// at 1 536 and 3 072, where each dimension costs a little more. Into
/// 20 000 x 768 a link took 0.91 ms at the defaults, 1.47 at
/// `ef_construction` 400, 2.34 at 800, 3.65 at `m` 32 with 400 and 7.87 at
/// `m` 48 with 800: 1.6, 2.6, 4.0 and 8.6 times the default's, which the
/// product of the two ratios puts at 2, 4, 4 and 12 -- a hair under at
/// `m` 32 (4.0 against 4.01), over the rest by 24-56%. Below the defaults
/// a link is counted at theirs, never less, as nothing was timed there.
/// In `u64`, saturating: on a 32-bit target the products of a large
/// graph's settings, or of a round's millions of ids ([`links_cost`]),
/// wrapped `usize`.
fn link_cost(dim: usize, spec: &VectorIndexSpec) -> u64 {
    let base = VectorIndexSpec::default();
    let beam = spec.ef_construction.max(base.ef_construction) as u64;
    let m = spec.m.max(base.m) as u64;
    (dim as u64)
        .saturating_add(64)
        .saturating_mul(beam)
        .saturating_mul(m)
        .div_ceil((base.ef_construction * base.m) as u64)
}

/// What `links` links of `each` cost, saturating rather than wrapping a
/// 32-bit `usize` (5.2 million at 768 dimensions wrapped it).
#[cfg(not(target_arch = "wasm32"))]
fn links_cost(links: usize, each: u64) -> u64 {
    (links as u64).saturating_mul(each)
}

/// What the write lock's links cost at most, a compact's graphs' together
/// ([`GRAPH_HELD`]).
fn held_cost() -> u64 {
    GRAPH_HELD * link_cost(HELD_DIM, &VectorIndexSpec::default())
}

/// The links into a graph of `dim` dimensions built by `spec` that cost
/// the write lock what [`GRAPH_HELD`] links of [`HELD_DIM`] do at the
/// defaults: 0 where one costs more.
fn held_links(dim: usize, spec: &VectorIndexSpec) -> usize {
    usize::try_from(held_cost() / link_cost(dim, spec)).unwrap_or(usize::MAX)
}

/// `create index`'s refusal where the writes left more for the write lock
/// to link than it links into a graph of `dim` dimensions built by `spec`
/// ([`held_links`]).
fn fell_behind(
    collection: &str,
    field: &str,
    left: usize,
    dim: usize,
    spec: &VectorIndexSpec,
) -> Error {
    Error::Query(format!(
        "the graph of `{collection}.{field}` fell behind its writes: {left} documents were \
         written during its last round of catching up, and the write lock links {} at most \
         at {dim} dimensions, m {} and ef_construction {}; run `create index` again when \
         fewer vectors are being written",
        held_links(dim, spec),
        spec.m,
        spec.ef_construction
    ))
}

/// A compact's refusal where what its rewrite wrote beside the database
/// changed meanwhile -- a collection it holds altered, dropped or made
/// again, a named statement defined or dropped, the history moved -- in
/// the words a client runs it again by, a server's 400.
#[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
fn changed_beside() -> Error {
    Error::Query("the collections changed while they were compacted; run `compact` again".into())
}

/// A compact's refusal where `collection` was dropped, altered or made
/// again while its graphs were built.
#[cfg(not(target_arch = "wasm32"))]
fn changed_while_compacted(collection: &str) -> Error {
    Error::Query(format!(
        "`{collection}` changed while it was compacted; run `compact` again"
    ))
}

/// A compact's end where an image replaced the database meanwhile
/// ([`Replaced`]): nothing of it placed or kept, and the database it
/// copied gone.
#[cfg(not(target_arch = "wasm32"))]
fn replaced_while_compacted() -> Error {
    Error::Query(REPLACED.into())
}

#[cfg(not(target_arch = "wasm32"))]
const REPLACED: &str = "an image replaced the database while it was compacted; nothing of the \
                        compact was kept, run `compact` again";

/// Whether a compact ended because an image replaced its database
/// meanwhile ([`Replaced`]), told by what it returned: a server's
/// compacter logs that as given up, no refusal. Never by an image adopted
/// since it began, which is no more than a count: a side file the disk
/// refused during one -- the volume at its fullest then, the old file, the
/// image coming in and the side file on it at once -- is the disk's.
#[cfg(not(target_arch = "wasm32"))]
pub fn ended_by_image(e: &Error) -> bool {
    matches!(e, Error::Query(m) if m == REPLACED)
}

/// A rebuild's refusal where a collection changed meanwhile: no graph is
/// placed, and the next rebuild tries again -- nobody runs it again by
/// hand, as a `compact` is.
#[cfg(not(target_arch = "wasm32"))]
fn changed_while_rebuilt(collection: &str) -> Error {
    Error::Query(format!(
        "`{collection}` changed while its graph was rebuilt; no graph was placed, and the next \
         rebuild tries again"
    ))
}

/// The documents a copy reads, and the ids a round links, between two
/// looks at a rebuild's stop: 1 024 read from a file past the page cache
/// took about 0.3 s in the P6 soak's dry run (20 000 in 5 to 6 s).
const STOP_EVERY: usize = 1_024;
/// The documents a catch-up looks up under one hold of the read lock, and
/// copies after it: 4 096, held 95 to 245 us at the median and 3.1 ms at
/// the most, where copied under it they held it about 6 ms, and up to 291
/// with their pages read from the disk.
#[cfg(not(target_arch = "wasm32"))]
const CATCH_UP_CHUNK: usize = 4_096;

/// The rewrite a compact of a mapped file ends with: the live records
/// written into a side file beside the database, the writes made meanwhile
/// added under the write lock, and the side file put in the file's place.
/// Where the sink has no file to write beside, the rewrite holds the lock.
/// An image adopted since `replaced` was taken ends it at its next look,
/// nothing of it kept: its side file removed, and its stores, which map
/// the file the image replaced, let go of.
#[cfg(not(target_arch = "wasm32"))]
fn rewrite_beside(
    db: &RwLock<Database>,
    which: Option<&str>,
    during: &mut dyn FnMut(),
    holds: &mut Holds,
    replaced: &Replaced,
) -> Result<Response> {
    #[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
    {
        use std::sync::atomic::Ordering::AcqRel;
        if read(db).beside.swap(true, AcqRel) {
            return Err(Error::Query(
                "a compact is writing its file beside the database already".into(),
            ));
        }
        let _rewriting = Rewriting(db);
        // Where a test adopts an image the copy's own look meets.
        #[cfg(test)]
        seam("rewriting");
        let (begun, need) = {
            let g = read(db);
            let began = Began::now();
            let need = g.garbage();
            let begun = g.begin_beside(which, replaced);
            holds.file_copy = began.held();
            (begun?, need.file + need.live + need.kept)
        };
        if let Some(mut b) = begun {
            let room = crate::cache::room();
            // The old file and the new one, both read in before the swap --
            // or the old file alone, where the process waits for the disk.
            if b.mapped && room.is_some_and(|r| need > r || crate::cache::faulting()) {
                b.past = true;
                b.side.past_cache(room);
            }
            // Past the room, the old file read from its start to its end
            // rather than at random by id (`store::InTurn`).
            if b.mapped {
                b.side.copies_in_turn();
            }
            let mut watching = Watching {
                db,
                tokens: b.parts.iter().map(|p| p.token).collect(),
            };
            during();
            b.write()?;
            #[cfg(test)]
            seam("written");
            // The writes made while the image was written are copied in a
            // round at a time -- looked up under the read lock, copied after
            // it -- and the side file synced with no lock held, until a round
            // finds few: taken under the write lock all at once, the 200 000
            // updates a 4 s compact of a 1 GB file met held every reader 409
            // to 811 ms.
            for _ in 0..CATCH_UP_ROUNDS {
                let copied = catch_up(db, &mut b, &mut holds.file_rounds, &mut watching.tokens)?;
                b.replaced.look("caught up")?;
                b.side.sync()?;
                if copied < CATCH_UP_DONE {
                    break;
                }
            }
            b.replaced.look("hand over")?;
            b.hand_over()?;
            // Where a test adopts an image the swap's own look meets.
            #[cfg(test)]
            seam("handed over");
            let after = b.after.take();
            // The guard goes at the end of the block, and the stores it
            // handed back after it.
            let r = {
                let mut g = write(db);
                let began = Began::now();
                let r = g.finish_beside(b);
                holds.swap = began.held();
                r
            };
            watching.tokens.clear();
            let done = r.map(|(done, _retired)| done)?;
            #[cfg(test)]
            seam("swapped");
            // Read in where it fits on its own; past the room it would push
            // out its own pages as it went -- and not once an image adopted
            // since the swap replaced it: the compact's file is gone.
            if let Some(base) =
                after.filter(|b| room.is_some_and(|r| (**b).as_ref().len() as u64 <= r))
            {
                crate::fs::touch(&base, &|| replaced.yes());
            }
            crate::cache::forget_faults();
            return Ok(done);
        }
    }
    let _ = (during, replaced);
    let mut g = write(db);
    let began = Began::now();
    let r = g.compact(which, false);
    holds.swap = began.held();
    r
}

#[cfg(all(test, feature = "vector"))]
mod tests {
    use super::*;
    use crate::codec::{TAG_LIST, TAG_NULL};
    use crate::schema::{Field, VectorIndexSpec};
    use crate::value::VecPrec;

    fn put(db: &mut Database, id: i64, v: [f32; 2]) {
        put_to(db, "g", id, v)
    }

    fn put_to(db: &mut Database, collection: &str, id: i64, v: [f32; 2]) {
        db.execute(&Statement::Put {
            collection: collection.into(),
            docs: vec![vec![
                ("id".into(), Expr::Lit(Value::Int(id))),
                ("meta".into(), Expr::Lit(Value::Text("m".into()))),
                ("v".into(), Expr::Lit(Value::Vector(v.to_vec()))),
            ]],
            docs_param: None,
            insert: false,
            if_absent: false,
            else_set: None,
            require: None,
            pick: None,
        })
        .expect("put");
    }

    /// limits.html's "vector index node count" where `create index` makes
    /// a graph: under the write lock (`build_graph`), beside the database as
    /// it is built (`IndexCopy::build`), and as it catches up with the
    /// writes made during the build -- a round's chunk (`graph_round`) and
    /// the last round's writes under the write lock (`finish_index`), where
    /// a placed node past the bound met `alloc_links`' assert. Each
    /// refuses a graph past `MAX_NODES` naming the field, the collection
    /// left unindexed, and takes one at it -- its nodes counted as the
    /// graph places them, so four rows sharing three vectors are taken
    /// where three nodes fit, which counted by rows were refused. Counted
    /// past the graph's own nodes ([`crate::vector::NODES_BESIDE`]): no
    /// test makes 2^32 vectors.
    #[test]
    fn create_index_refuses_a_graph_past_its_nodes() {
        use crate::vector::{MAX_NODES, NODES_BESIDE};
        struct Beside;
        impl Beside {
            fn counted(n: usize) -> Beside {
                NODES_BESIDE.with(|b| b.set(n));
                Beside
            }
        }
        impl Drop for Beside {
            fn drop(&mut self) {
                NODES_BESIDE.with(|b| b.set(0));
            }
        }
        let made = || {
            let mut db = Database::new();
            let schema = Schema::new(
                "g",
                vec![
                    Field::new("meta", DataType::Json),
                    Field::new("v", DataType::Vector(2, VecPrec::F32)),
                ],
            )
            .expect("schema");
            db.execute(&Statement::CreateCollection {
                schema,
                if_not_exists: false,
            })
            .expect("create");
            for id in 1..=3 {
                put(&mut db, id, [id as f32, 1.0]);
            }
            RwLock::new(db)
        };
        let index = Statement::CreateIndex {
            collection: "g".into(),
            field: "v".into(),
            kind: IndexKind::Vector(VectorIndexSpec::default().resolved()),
            if_not_exists: false,
        };
        let says = "field `v`: a vector index holds at most 4294967295 nodes";
        let refused = |r: Result<Response>, db: &RwLock<Database>, tag: &str| {
            assert!(
                matches!(&r, Err(Error::Query(m)) if m.starts_with(says)),
                "{tag}: {r:?}"
            );
            let db = db.read().unwrap();
            let g = &db.collections["g"];
            assert!(g.vectors.is_empty(), "{tag}: a graph");
            assert!(matches!(g.schema.fields[1].index, IndexKind::None), "{tag}");
        };
        // Three vectors: one node past the bound, then at it -- and so with
        // a fourth row holding the first's vector, which places no node.
        for (online, shared) in [(false, false), (true, false), (false, true), (true, true)] {
            let tag = format!(
                "{}{}",
                if online { "beside" } else { "under the lock" },
                if shared { ", shared" } else { "" }
            );
            let run = |db: &RwLock<Database>| match online {
                true => Database::maintain(db, &index).expect("maintained"),
                false => db.write().unwrap().execute(&index),
            };
            let made = || {
                let db = made();
                if shared {
                    put(&mut db.write().unwrap(), 4, [1.0, 1.0]);
                }
                db
            };
            let db = made();
            let r = {
                let _b = Beside::counted(MAX_NODES - 2);
                run(&db)
            };
            refused(r, &db, &tag);
            let _b = Beside::counted(MAX_NODES - 3);
            run(&db).expect("at the bound");
            let nodes = db.read().unwrap().collections["g"]
                .vectors
                .get("v")
                .map(|ix| ix.nodes());
            assert_eq!(nodes, Some(MAX_NODES), "{tag}");
        }
        // A write made during the build would place the node past it: met
        // by the round that catches up with it, before it links any, or,
        // written during the last round, by the write lock -- one past the
        // bound refused, and one at it taken.
        for (last, short) in [(false, 3), (false, 4), (true, 4), (true, 5)] {
            let tag = match last {
                false => "a round",
                true => "the last round's writes",
            };
            let lock = Arc::new(made());
            let rounds = std::rc::Rc::new(std::cell::Cell::new(0));
            let met = std::rc::Rc::clone(&rounds);
            let (r, _) = {
                let _b = Beside::counted(MAX_NODES - short);
                beside(&lock, &index, move |point, n, l| match (point, n) {
                    ("read", 0) => put(&mut writer(l), 4, [4.0, 1.0]),
                    ("round", 0) => {
                        met.set(met.get() + 1);
                        if last {
                            put(&mut writer(l), 5, [5.0, 1.0]);
                        }
                    }
                    _ => {}
                })
            };
            let past = short == if last { 4 } else { 3 };
            // A round refusing its chunk links none of it.
            assert_eq!(rounds.get(), usize::from(last || !past), "{tag}");
            if past {
                refused(r, &lock, tag);
                continue;
            }
            r.expect(tag);
            // Its own nodes, the rows' -- the count beside it let go of.
            let rows = if last { 5 } else { 4 };
            let nodes = lock.read().unwrap().collections["g"]
                .vectors
                .get("v")
                .map(|ix| (ix.len(), ix.nodes()));
            assert_eq!(nodes, Some((rows, rows)), "{tag}");
        }
    }

    /// A compact beside the database at a graph's bound: the graph built
    /// again without its tombstones catches up with the writes made during
    /// the build, each taken out and put in again -- a node each, though a
    /// write of another field placed none in the graph it wrote. Past the
    /// bound the graph stays as it stood, tombstone and all, as where a
    /// document does not read, and the compact says so (`KeptFor::Full`),
    /// where the last met `alloc_links`' assert: refused by the round
    /// catching up with the writes before it links any, or by the write
    /// lock for those written during the last round. At the bound the
    /// rebuilt graph is put in place.
    #[test]
    fn a_compact_whose_catch_up_would_pass_the_bound_keeps_its_graph() {
        use crate::vector::{MAX_NODES, NODES_BESIDE};
        let graph = |db: &Database| {
            let ix = &db.collection("g").expect("g").vectors["v"];
            (ix.len(), ix.dead(), ix.nodes())
        };
        for (last, short) in [(false, 3), (false, 4), (true, 3), (true, 4)] {
            let tag = match last {
                false => "a round",
                true => "the last round's writes",
            };
            let mut db = Database::new();
            let schema = Schema::new(
                "g",
                vec![
                    Field::new("meta", DataType::Json),
                    Field::new("v", DataType::Vector(2, VecPrec::F32))
                        .indexed(IndexKind::Vector(VectorIndexSpec::default().resolved())),
                ],
            )
            .expect("schema");
            db.execute(&Statement::CreateCollection {
                schema,
                if_not_exists: false,
            })
            .expect("create");
            put(&mut db, 1, [1.0, 0.0]);
            put(&mut db, 2, [0.0, 1.0]);
            put(&mut db, 1, [1.0, 0.2]);
            assert_eq!(graph(&db), (2, 1, 3));
            let lock = Arc::new(RwLock::new(db));
            let rounds = std::rc::Rc::new(std::cell::Cell::new(0));
            let met = std::rc::Rc::clone(&rounds);
            NODES_BESIDE.with(|b| b.set(MAX_NODES - short));
            // Each row's own vector again: no node in the graph written. Both
            // before the first round, or the second during it.
            let writes = move |point: &str, n: usize, l: &RwLock<Database>| match (point, n) {
                ("read", 0) => {
                    put(&mut writer(l), 1, [1.0, 0.2]);
                    if !last {
                        put(&mut writer(l), 2, [0.0, 1.0]);
                    }
                }
                ("round", 0) => {
                    met.set(met.get() + 1);
                    if last {
                        put(&mut writer(l), 2, [0.0, 1.0]);
                    }
                }
                _ => {}
            };
            let (r, holds) = beside(&lock, &Statement::Compact(None), writes);
            let stood = graph(&lock.read().unwrap());
            NODES_BESIDE.with(|b| b.set(0));
            r.expect(tag);
            let past = short == 3;
            // A round refusing its chunk links none of it.
            assert_eq!(rounds.get(), usize::from(last || !past), "{tag}");
            match past {
                true => {
                    assert_eq!(stood, (2, 1, MAX_NODES), "{tag}: the graph as it stood");
                    let kept = KeptGraph {
                        collection: "g".into(),
                        field: "v".into(),
                        why: KeptFor::Full,
                    };
                    assert_eq!(
                        kept.to_string(),
                        "graph `g.v` kept, its writes would pass 4294967295 nodes"
                    );
                    assert_eq!(holds.kept, [kept], "{tag}");
                }
                // Rebuilt without its tombstone, a tombstone each write.
                false => {
                    assert_eq!(stood, (2, 2, MAX_NODES), "{tag}: rebuilt");
                    assert!(holds.kept.is_empty(), "{tag}");
                }
            }
        }
    }

    /// A compact builds a graph holding tombstones again from every
    /// document's vector: one it cannot read leaves the graph as it stood,
    /// tombstones and all -- answering as it did, where one built without
    /// the document would not -- and the compact goes on, under the lock
    /// and beside the database. No file brings such a document to it (an
    /// open, `create index`, a write and a replica's apply each read the
    /// vector first and refuse it: `tests/compact_places.rs`), so it is put
    /// in the store here as an open would have held it.
    #[test]
    fn a_graph_a_compact_cannot_rebuild_stays_as_it_stood() {
        for beside in [false, true] {
            let mut db = Database::new();
            let schema = Schema::new(
                "g",
                vec![
                    Field::new("meta", DataType::Json),
                    Field::new("v", DataType::Vector(2, VecPrec::F32))
                        .indexed(IndexKind::Vector(VectorIndexSpec::default().resolved())),
                ],
            )
            .expect("schema");
            db.execute(&Statement::CreateCollection {
                schema,
                if_not_exists: false,
            })
            .expect("create");
            put(&mut db, 1, [1.0, 0.0]);
            put(&mut db, 2, [0.0, 1.0]);
            // Written over: a tombstone, which a compact takes out by
            // building the graph again.
            put(&mut db, 1, [1.0, 0.2]);
            // `meta` 100 lists deep, then the vector.
            let mut deep = Vec::new();
            for _ in 0..100 {
                deep.extend_from_slice(&[TAG_LIST, 1]);
            }
            deep.push(TAG_NULL);
            crate::codec::encode_value(&mut deep, &Value::Vector(vec![0.6, 0.8]));
            let c = db.collections.get_mut("g").expect("g");
            c.store.append(OP_PUT, 3, &deep);
            assert!(c.store.read_field(3, 1).is_err());
            let graph = |db: &Database| {
                let ix = &db.collection("g").expect("g").vectors["v"];
                (ix.len(), ix.dead())
            };
            let stood = graph(&db);
            assert_eq!(stood.1, 1);
            let db = match beside {
                false => {
                    db.execute(&Statement::Compact(None)).expect("compact");
                    db
                }
                true => {
                    let lock = RwLock::new(db);
                    Database::maintain(&lock, &Statement::Compact(None))
                        .expect("a maintenance")
                        .expect("compact");
                    lock.into_inner().expect("lock")
                }
            };
            assert_eq!(graph(&db), stood, "beside: {beside}");
            assert_eq!(
                db.collection("g").expect("g").store.len(),
                3,
                "beside: {beside}"
            );
        }
    }

    /// `id`'s vector, the `gen`th it was written: no two alike once a
    /// cosine graph makes them units, so none is another's alias ("a vector
    /// written again is one node").
    fn vec_of(id: i64, gen: i64) -> [f32; 2] {
        [1.0, (gen * 100_000 + id) as f32]
    }

    fn del(db: &mut Database, id: i64) {
        db.execute(&Statement::Delete {
            collection: "g".into(),
            filter: Some(Expr::Cmp(
                CmpOp::Eq,
                Box::new(Expr::Field("id".into())),
                Box::new(Expr::Lit(Value::Int(id))),
            )),
            require: None,
            pick: None,
        })
        .expect("del");
    }

    /// `g` of `n` documents, each with a vector, every tenth written over:
    /// a graph of tombstones a compact rebuilds -- or, `indexed` false, no
    /// graph, for `create index` to build.
    fn graphed(n: i64, indexed: bool) -> Database {
        graphed_by(n, indexed, VectorIndexSpec::default())
    }

    /// [`graphed`], its graph built by `spec`.
    fn graphed_by(n: i64, indexed: bool, spec: VectorIndexSpec) -> Database {
        let mut db = Database::new();
        made_by(&mut db, "g", indexed, spec);
        filled(&mut db, "g", n);
        written_over(&mut db, "g", n);
        db
    }

    /// The collection `name`: `meta`, a vector `v` with its graph where
    /// `indexed` says, and a `tag` a second `create index` takes.
    fn made(db: &mut Database, name: &str, indexed: bool) {
        made_by(db, name, indexed, VectorIndexSpec::default())
    }

    /// [`made`], its graph built by `spec`.
    fn made_by(db: &mut Database, name: &str, indexed: bool, spec: VectorIndexSpec) {
        let v = Field::new("v", DataType::Vector(2, VecPrec::F32));
        let v = match indexed {
            true => v.indexed(IndexKind::Vector(spec.resolved())),
            false => v,
        };
        let fields = vec![
            Field::new("meta", DataType::Json),
            v,
            Field::new("tag", DataType::Text),
        ];
        db.execute(&Statement::CreateCollection {
            schema: Schema::new(name, fields).expect("schema"),
            if_not_exists: false,
        })
        .expect("create");
    }

    /// `n` documents in `name`, each with its vector.
    fn filled(db: &mut Database, name: &str, n: i64) {
        for id in 1..=n {
            put_to(db, name, id, vec_of(id, 0));
        }
    }

    /// Every tenth of `name`'s `n` documents written over: a tombstone each.
    fn written_over(db: &mut Database, name: &str, n: i64) {
        for id in (1..=n).step_by(10) {
            put_to(db, name, id, vec_of(id, 1));
        }
    }

    /// Every document's vector, in id order.
    fn vectors(db: &Database) -> Vec<(DocId, Vec<f32>)> {
        vectors_of(db, "g")
    }

    fn vectors_of(db: &Database, name: &str) -> Vec<(DocId, Vec<f32>)> {
        let c = db.collection(name).expect("the collection");
        c.store
            .ids()
            .into_iter()
            .filter_map(|id| match c.store.read_field(id, 1).expect("read") {
                Some(Value::Vector(v)) => Some((id, v)),
                _ => None,
            })
            .collect()
    }

    fn spec(db: &Database) -> VectorIndexSpec {
        match db.collection("g").expect("g").schema.fields[1].index {
            IndexKind::Vector(spec) => spec,
            ref other => panic!("no graph: {other:?}"),
        }
    }

    /// The graph the read lock built, as every release before this change
    /// built it: the vectors as they stood when the copy was taken linked
    /// as a batch, then each document written meanwhile, in id order, taken
    /// out and put back in -- or, for `create index`, a node holding its
    /// vector already kept (`retire` false).
    fn locked(
        db: &Database,
        before: &[(DocId, Vec<f32>)],
        written: &[DocId],
        retire: bool,
    ) -> VectorIndex {
        let mut ix = VectorIndex::with_precision(2, spec(db), VecPrec::F32);
        ix.insert_batch(before);
        let now = vectors(db);
        let mut written = written.to_vec();
        written.sort_unstable();
        written.dedup();
        for id in written {
            match now.iter().find(|(d, _)| *d == id) {
                Some((_, v)) => {
                    if retire {
                        ix.remove(id);
                    }
                    ix.insert(id, v);
                }
                None => ix.remove(id),
            }
        }
        ix
    }

    /// Runs `stmt` beside the database, `at` called where it holds no lock
    /// -- `read` once a copy's first value is read, `round` once a round's
    /// documents are looked up -- with the point, how many times it was met
    /// before, and the database. A write there takes the lock with
    /// [`writer`], which fails while this thread holds the read lock. Its
    /// answer, and how long it held the lock.
    fn beside(
        lock: &Arc<RwLock<Database>>,
        stmt: &Statement,
        at: impl FnMut(&str, usize, &RwLock<Database>) + 'static,
    ) -> (Result<Response>, Holds) {
        seamed(lock, at, || {
            Database::maintain_held(lock, stmt).expect("a maintenance")
        })
    }

    /// [`beside`] for a rebuild of the worn graphs
    /// ([`Database::rebuild_worn`]), which must be due.
    fn rebuilt_beside(
        lock: &Arc<RwLock<Database>>,
        at: impl FnMut(&str, usize, &RwLock<Database>) + 'static,
    ) -> (Result<Response>, Holds) {
        seamed(lock, at, || {
            Database::rebuild_worn(lock).expect("a rebuild due")
        })
    }

    /// The write lock, taken where a maintenance holds none: `try_write`
    /// fails while this thread holds the read lock.
    fn writer(l: &RwLock<Database>) -> std::sync::RwLockWriteGuard<'_, Database> {
        l.try_write().expect("a writer got through, no lock held")
    }

    /// Runs `stmt` beside the database, a writer getting through where it
    /// holds no lock: a hundred documents written over once the copy's first
    /// vector is read -- past `GRAPH_DONE`, so a second round runs -- and,
    /// once the first round has looked its documents up, one deleted and
    /// one made, each past every id the first round holds. The ids written,
    /// and how long it held the lock.
    fn written_beside(lock: &Arc<RwLock<Database>>, stmt: &Statement) -> (Vec<DocId>, Holds) {
        let (written, (r, holds)) = writing_beside(|at| beside(lock, stmt, at));
        r.expect("it ran");
        (written, holds)
    }

    /// [`written_beside`]'s writes beside `run`, handed the seam to run
    /// beside: the ids written, and what `run` answered.
    fn writing_beside<R>(
        run: impl FnOnce(Box<dyn FnMut(&str, usize, &RwLock<Database>)>) -> R,
    ) -> (Vec<DocId>, R) {
        let written = Arc::new(std::sync::Mutex::new(Vec::new()));
        let w = Arc::clone(&written);
        let r = run(Box::new(move |point, met, l| {
            let mut w = w.lock().expect("written");
            match (point, met) {
                ("read", 0) => {
                    let mut g = writer(l);
                    for id in 1..=100 {
                        put(&mut g, id, vec_of(id, 2));
                        w.push(id as DocId);
                    }
                }
                ("round", 0) => {
                    let mut g = writer(l);
                    del(&mut g, 150);
                    put(&mut g, 400, vec_of(400, 0));
                    w.extend([150, 400]);
                }
                _ => {}
            }
        }));
        let written = written.lock().expect("written").clone();
        assert_eq!(written.len(), 102, "both seams were passed");
        (written, r)
    }

    /// A compact reads its graphs' vectors with no lock held, catches up
    /// with the writes made meanwhile in rounds beside the database, and
    /// keeps the graph the read lock built, link for link -- the same
    /// documents a rebuild at its end would hold, each with its vector.
    #[test]
    fn a_compact_reads_its_graphs_with_no_lock_held() {
        let db = graphed(300, true);
        assert_eq!(db.collection("g").expect("g").vectors["v"].dead(), 30);
        let before = vectors(&db);
        compacted_beside(db, before);
    }

    /// [`a_compact_reads_its_graphs_with_no_lock_held`] of `db`: the graph
    /// it keeps is the one the read lock built, and every live document's
    /// vector is in it.
    fn compacted_beside(db: Database, before: Vec<(DocId, Vec<f32>)>) {
        let lock = Arc::new(RwLock::new(db));
        let (written, holds) = written_beside(&lock, &Statement::Compact(None));
        let db = lock.read().expect("lock");
        let ix = &db.collection("g").expect("g").vectors["v"];
        assert_eq!(
            ix.serialize_graph(),
            locked(&db, &before, &written, true).serialize_graph()
        );
        assert_eq!(ix.dump(1..=400), rebuilt(&db).dump(1..=400));
        assert_eq!(ix.len(), 300);
        // Each write meanwhile a tombstone, for the next compact.
        assert_eq!(ix.dead(), 101);
        assert!(holds.swap > Duration::ZERO && holds.longest() >= holds.swap);
    }

    /// The graph a rebuild at the end holds: every live document's vector.
    fn rebuilt(db: &Database) -> VectorIndex {
        let mut ix = VectorIndex::with_precision(2, spec(db), VecPrec::F32);
        ix.insert_batch(&vectors(db));
        ix
    }

    /// `create index` reads its field with no lock held too, and links the
    /// writes made meanwhile into its graph in rounds, keeping the node a
    /// document holds already.
    #[test]
    fn create_index_reads_its_field_with_no_lock_held() {
        let db = graphed(300, false);
        let before = vectors(&db);
        let lock = Arc::new(RwLock::new(db));
        let (written, holds) = written_beside(&lock, &create_index("v"));
        let db = lock.read().expect("lock");
        let ix = &db.collection("g").expect("g").vectors["v"];
        assert_eq!(
            ix.serialize_graph(),
            locked(&db, &before, &written, false).serialize_graph()
        );
        assert_eq!(ix.len(), 300);
        assert!(holds.put > Duration::ZERO);
    }

    /// `create index` on `g`'s `field`: a graph on `v`, a hash on `tag`.
    fn create_index(field: &str) -> Statement {
        let kind = match field {
            "v" => IndexKind::Vector(VectorIndexSpec::default().resolved()),
            _ => IndexKind::Hash { unique: false },
        };
        create_index_of(field, kind)
    }

    /// `create index` on `g`'s `v`, its graph built by `spec`.
    fn create_index_by(spec: VectorIndexSpec) -> Statement {
        create_index_of("v", IndexKind::Vector(spec.resolved()))
    }

    fn create_index_of(field: &str, kind: IndexKind) -> Statement {
        Statement::CreateIndex {
            collection: "g".into(),
            field: field.into(),
            kind,
            if_not_exists: false,
        }
    }

    /// With no write beside it, a compact beside the database rebuilds the
    /// graph the one under the write lock does, byte for byte.
    #[test]
    fn a_graph_rebuilt_beside_is_the_one_the_lock_rebuilds() {
        let lock = RwLock::new(graphed(300, true));
        Database::maintain(&lock, &Statement::Compact(None))
            .expect("a maintenance")
            .expect("compact");
        let beside = lock.into_inner().expect("lock");
        let mut under = graphed(300, true);
        under.execute(&Statement::Compact(None)).expect("compact");
        let graph = |db: &Database| db.collection("g").expect("g").vectors["v"].serialize_graph();
        assert_eq!(graph(&beside), graph(&under));
        assert_eq!(beside.collection("g").expect("g").vectors["v"].dead(), 0);
    }

    /// A document a round cannot read leaves the graph as it stood, as one
    /// the copy cannot read does, and the compact goes on.
    #[test]
    fn a_document_a_round_cannot_read_keeps_the_graph() {
        let db = graphed(300, true);
        let stood = {
            let ix = &db.collection("g").expect("g").vectors["v"];
            (ix.len(), ix.dead(), ix.serialize_graph())
        };
        let lock = Arc::new(RwLock::new(db));
        let l = Arc::clone(&lock);
        let seen = SEAM.with(|s| {
            s.borrow_mut().replace(Box::new(move |at: &str| {
                if at != "read" {
                    return;
                }
                // `meta` 100 lists deep, as the test above writes it, and
                // noted as a write is.
                let mut deep = Vec::new();
                for _ in 0..100 {
                    deep.extend_from_slice(&[TAG_LIST, 1]);
                }
                deep.push(TAG_NULL);
                crate::codec::encode_value(&mut deep, &Value::Vector(vec![0.6, 0.8]));
                let mut g = l.try_write().expect("no lock held");
                let c = g.collections.get_mut("g").expect("g");
                c.store.append(OP_PUT, 5, &deep);
                let cid = c.id;
                g.note(cid, 5);
            }))
        });
        assert!(seen.is_none());
        let r = Database::maintain(&lock, &Statement::Compact(None)).expect("a maintenance");
        SEAM.with(|s| s.borrow_mut().take());
        r.expect("compact");
        let db = lock.read().expect("lock");
        let ix = &db.collection("g").expect("g").vectors["v"];
        assert_eq!((ix.len(), ix.dead(), ix.serialize_graph()), stood);
    }

    /// [`a_compact_reads_its_graphs_with_no_lock_held`] over a mapped file:
    /// the documents the copy reads in the file, every tenth written over
    /// since and held in memory, and the rewrite written beside it.
    #[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
    #[test]
    fn a_compact_of_a_mapped_file_reads_its_graphs_with_no_lock_held() {
        let scratch = crate::engine::unwinding::Scratch::new("fennecdb-graphs-beside");
        let path = scratch.0.join("g.fennec");
        {
            let mut db = crate::fs::open(&path).expect("open");
            made(&mut db, "g", true);
            filled(&mut db, "g", 300);
            db.sync().expect("sync");
        }
        let mut db = crate::fs::open(&path).expect("open again");
        assert!(db.mapped, "a mapped file");
        written_over(&mut db, "g", 300);
        assert_eq!(db.collection("g").expect("g").vectors["v"].dead(), 30);
        let before = vectors(&db);
        compacted_beside(db, before);
    }

    /// A compact of several collections, one of them changed while its
    /// graphs were built -- dropped, altered, or given another index by a
    /// second `create index` beside it, once its graph's store was taken --
    /// is refused, and places no graph: each stands as the writes left it.
    /// Asked one at a time, the first's rebuilt graph went in place before
    /// the second's change refused the compact, without the write a round
    /// had drained for it -- document 200's old vector, which the graph
    /// keeper would then have saved. Dropped before its store was taken, it
    /// is refused as it is taken. Changed so before, its graph is built
    /// from it as it stands then.
    #[test]
    fn a_compact_of_several_collections_places_no_graph_where_one_changed() {
        for (change, at) in [
            ("drop", 0),
            ("drop", 1),
            ("alter", 0),
            ("alter", 1),
            ("index", 1),
        ] {
            let twin = || {
                let mut db = graphed(300, true);
                made(&mut db, "h", true);
                filled(&mut db, "h", 50);
                written_over(&mut db, "h", 50);
                db
            };
            let changed = move |g: &mut Database| match change {
                "drop" => g.execute(&Statement::DropCollection {
                    name: "h".into(),
                    if_exists: false,
                }),
                "alter" => g.execute(&Statement::AlterCollection {
                    collection: "h".into(),
                    change: crate::query::Alter::AddField(Field::new("more", DataType::Text)),
                }),
                _ => unreachable!("beside"),
            };
            let lock = Arc::new(RwLock::new(twin()));
            // `g`'s graph read at the first, `h`'s at the second.
            let (r, _) = beside(&lock, &Statement::Compact(None), move |point, met, l| {
                if (point, met) != ("read", at) {
                    return;
                }
                put(&mut writer(l), 200, vec_of(200, 2));
                match change {
                    "index" => {
                        let mut index = create_index("tag");
                        if let Statement::CreateIndex { collection, .. } = &mut index {
                            *collection = "h".into();
                        }
                        Database::maintain(l, &index)
                            .expect("a maintenance")
                            .expect("the second index");
                    }
                    _ => {
                        changed(&mut writer(l)).expect("the change");
                    }
                }
            });
            let graph = |db: &Database, name: &str| {
                let ix = &db.collection(name).expect("the collection").vectors["v"];
                (ix.dead(), ix.serialize_graph())
            };
            // Altered before its store was taken: both rebuilt, `g`'s with
            // the write's tombstone.
            if (change, at) == ("alter", 0) {
                r.expect("the compact");
                let db = lock.read().expect("lock");
                assert_eq!((graph(&db, "g").0, graph(&db, "h").0), (1, 0));
                continue;
            }
            assert!(
                matches!(&r, Err(Error::Query(m)) if m.starts_with("`h` changed while it was compacted")),
                "{change} at {at}: {r:?}"
            );
            let mut want = twin();
            put(&mut want, 200, vec_of(200, 2));
            let db = lock.read().expect("lock");
            assert_eq!(graph(&db, "g"), graph(&want, "g"), "{change} at {at}");
            assert_eq!(graph(&db, "g").0, 31, "{change} at {at}: no graph placed");
            if change != "drop" {
                assert_eq!(graph(&db, "h"), graph(&want, "h"), "{change} at {at}");
            }
        }
    }

    /// A compact takes each graph's store as a pin takes it just before it
    /// reads that graph's vectors, and lets it go once they are read, its
    /// charge to the pins' budget with it: a long read beside the build is
    /// pinned while the budget holds the read and one collection's charge.
    /// Taken all at once, each collection's store was held through the
    /// builds of the graphs before its own, and past a few million rows
    /// every long read ran under the lock for that while -- the stall a pin
    /// is there to prevent.
    #[test]
    fn a_long_read_is_pinned_while_a_compact_builds_its_graphs() {
        use std::sync::atomic::Ordering::Relaxed;
        let mut db = Database::new();
        for name in ["a", "b", "c"] {
            made(&mut db, name, true);
            filled(&mut db, name, 300);
            written_over(&mut db, name, 300);
        }
        let charge = db.collection("a").expect("a").store.pinned_bytes();
        for name in ["b", "c"] {
            let c = db.collection(name).expect("the collection");
            assert_eq!(c.store.pinned_bytes(), charge);
        }
        // Room for the read's and one collection's charge, not for three.
        db.set_pin_at(0);
        db.set_pin_budget(charge * 5 / 2);
        let read = Statement::Select(Select {
            collection: "a".into(),
            ..Select::default()
        });
        let lock = Arc::new(RwLock::new(db));
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let s = Arc::clone(&seen);
        let (r, _) = beside(&lock, &Statement::Compact(None), move |point, met, l| {
            // Where each graph's copy is about to be taken, and where the
            // rewrite is about to begin: nothing held, and no pin to see.
            if matches!(point, "begin" | "rewriting") {
                return;
            }
            {
                let g = l.try_read().expect("no lock held");
                let held = g.pins.load(Relaxed);
                let none: &[Value] = &[];
                let pinned = g.pin(&[(&read, none)]).is_some();
                let mut s = s.lock().expect("seen");
                s.push((point.to_string(), met, held, pinned));
            }
            // A write for a round to link once `c`'s store is taken, every
            // charge let go by then.
            if (point, met) == ("read", 2) {
                put_to(&mut writer(l), "c", 7, vec_of(7, 2));
            }
        });
        r.expect("the compact");
        let at = |point: &str, met: usize, held: usize| (point.to_string(), met, held, true);
        assert_eq!(
            *seen.lock().expect("seen"),
            [
                at("read", 0, charge),
                at("read", 1, charge),
                at("read", 2, charge),
                at("round", 0, 0),
            ]
        );
        assert_eq!(lock.read().expect("lock").pins.load(Relaxed), 0);
    }

    /// A document written in one round and again in the next is caught up
    /// with twice, and the graph holds its last vector: every live
    /// document's, as a rebuild at the end does -- for a compact, a
    /// tombstone more than the read lock would have left, for the next.
    #[test]
    fn a_document_written_across_rounds_holds_its_last_vector() {
        for stmt in [Statement::Compact(None), create_index("v")] {
            let indexed = matches!(stmt, Statement::Compact(_));
            let lock = Arc::new(RwLock::new(graphed(300, indexed)));
            let (r, _) = beside(&lock, &stmt, |point, met, l| match (point, met) {
                // A round of 100, then one of the second write alone.
                ("read", 0) => {
                    for id in 1..=100 {
                        put(&mut writer(l), id, vec_of(id, 2));
                    }
                }
                ("round", 0) => put(&mut writer(l), 7, vec_of(7, 3)),
                _ => {}
            });
            r.expect("it ran");
            let db = lock.read().expect("lock");
            let ix = &db.collection("g").expect("g").vectors["v"];
            assert_eq!(ix.dump(1..=300), rebuilt(&db).dump(1..=300), "{stmt:?}");
            // Each of the 100 a tombstone, and the 7th's node of the first
            // round another.
            assert_eq!(ix.dead(), 101, "{stmt:?}");
        }
    }

    /// A vector written again unchanged, and one another document's node
    /// holds, are each one node ("a vector written again is one node"):
    /// the graph is the one the read lock built, node for node, and holds
    /// what a rebuild at the end holds.
    #[test]
    fn a_vector_written_unchanged_or_another_s_is_one_node() {
        for stmt in [Statement::Compact(None), create_index("v")] {
            let compact = matches!(stmt, Statement::Compact(_));
            let db = graphed(300, compact);
            let before = vectors(&db);
            let lock = Arc::new(RwLock::new(db));
            let (r, _) = beside(&lock, &stmt, |point, met, l| {
                if (point, met) == ("read", 0) {
                    let mut g = writer(l);
                    // As it stands, and document 5's.
                    put(&mut g, 3, vec_of(3, 0));
                    put(&mut g, 4, vec_of(5, 0));
                }
            });
            r.expect("it ran");
            let db = lock.read().expect("lock");
            let ix = &db.collection("g").expect("g").vectors["v"];
            assert_eq!(
                ix.serialize_graph(),
                locked(&db, &before, &[3, 4], compact).serialize_graph(),
                "{stmt:?}"
            );
            assert_eq!(ix.dump(1..=300), rebuilt(&db).dump(1..=300), "{stmt:?}");
            assert_eq!(ix.len(), 300, "{stmt:?}");
        }
    }

    /// A block put back while the graph is built leaves nothing to catch up
    /// with: its writes are noted only as it lands. The graph holds the
    /// document as it stood, and the write landed beside it.
    #[test]
    fn a_block_put_back_during_the_build_reaches_no_graph() {
        for stmt in [Statement::Compact(None), create_index("v")] {
            let compact = matches!(stmt, Statement::Compact(_));
            let db = graphed(300, compact);
            let before = vectors(&db);
            let lock = Arc::new(RwLock::new(db));
            let (r, _) = beside(&lock, &stmt, |point, met, l| {
                if (point, met) == ("read", 0) {
                    let mut g = writer(l);
                    g.begin().expect("begin");
                    put(&mut g, 8, vec_of(8, 5));
                    del(&mut g, 12);
                    g.rollback();
                    put(&mut g, 9, vec_of(9, 2));
                }
            });
            r.expect("it ran");
            let db = lock.read().expect("lock");
            let ix = &db.collection("g").expect("g").vectors["v"];
            assert_eq!(
                ix.serialize_graph(),
                locked(&db, &before, &[9], compact).serialize_graph(),
                "{stmt:?}"
            );
            assert_eq!(ix.dump(1..=300), rebuilt(&db).dump(1..=300), "{stmt:?}");
            assert_eq!(ix.len(), 300, "{stmt:?}");
        }
    }

    /// A second `create index` on the collection while a first builds its
    /// graph beside it: the second lands, and the first is refused, placing
    /// nothing.
    #[test]
    fn a_second_create_index_during_the_build_refuses_the_first() {
        let lock = Arc::new(RwLock::new(graphed(300, false)));
        let (r, _) = beside(&lock, &create_index("v"), |point, met, l| {
            if (point, met) == ("read", 0) {
                Database::maintain(l, &create_index("tag"))
                    .expect("a maintenance")
                    .expect("the second index");
            }
        });
        assert!(
            matches!(&r, Err(Error::Query(m)) if m.starts_with("`g` changed while the index was built")),
            "{r:?}"
        );
        let db = lock.read().expect("lock");
        let g = db.collection("g").expect("g");
        assert!(g.vectors.is_empty());
        assert!(matches!(g.schema.fields[1].index, IndexKind::None));
        assert!(matches!(
            g.schema.fields[2].index,
            IndexKind::Hash { unique: false }
        ));
    }

    /// What the last round leaves is linked under the write lock up to what
    /// costs `GRAPH_HELD` -- at 2 dimensions, 1 613 links, and as many
    /// fewer as `ef_construction` and `m` widen past the defaults each link's
    /// search: 201 at `ef_construction` 1 600, 100 at `m` 32 with it. Past it
    /// a compact keeps the graph the writes left, and says so, and
    /// `create index` is refused saying why, rather than every writer held
    /// out while it links them.
    #[test]
    fn past_the_last_hold_a_compact_keeps_its_graph_and_create_index_is_refused() {
        let at = |m, ef_construction| VectorIndexSpec {
            m,
            ef_construction,
            ..VectorIndexSpec::default()
        };
        for (spec, held) in [
            (at(16, 200), 1_613),
            (at(16, 1_600), 201),
            (at(32, 1_600), 100),
        ] {
            assert_eq!(held_links(2, &spec), held);
            past_the_last_hold(spec, held);
        }
    }

    /// [`past_the_last_hold_a_compact_keeps_its_graph_and_create_index_is_refused`]
    /// of a graph built by `spec`, whose last hold links `held`.
    fn past_the_last_hold(spec: VectorIndexSpec, held: usize) {
        let (m, efc) = (spec.m, spec.ef_construction);
        for left in [held, held + 1] {
            let all = 1..=(10 + left) as DocId;
            // Ten in the first round, which ends the rounds, and `left`
            // written during it, for the write lock.
            let writes = move |point: &str, met: usize, l: &RwLock<Database>| match (point, met) {
                ("read", 0) => {
                    for id in 1..=10 {
                        put(&mut writer(l), id, vec_of(id, 2));
                    }
                }
                ("round", 0) => {
                    for id in 11..11 + left as i64 {
                        put(&mut writer(l), id, vec_of(id, 3));
                    }
                }
                _ => {}
            };
            let lock = Arc::new(RwLock::new(graphed_by(300, true, spec)));
            let (r, holds) = beside(&lock, &Statement::Compact(None), writes);
            r.expect("the compact");
            let mut want = graphed_by(300, true, spec);
            for id in 1..=10 {
                put(&mut want, id, vec_of(id, 2));
            }
            for id in 11..11 + left as i64 {
                put(&mut want, id, vec_of(id, 3));
            }
            let db = lock.read().expect("lock");
            let ix = &db.collection("g").expect("g").vectors["v"];
            let stood = &want.collection("g").expect("g").vectors["v"];
            assert_eq!(ix.dump(all.clone()), stood.dump(all.clone()), "{left}");
            match left > held {
                // As the writes left it: 30 tombstones, and one each.
                true => {
                    assert_eq!(ix.serialize_graph(), stood.serialize_graph(), "{left}");
                    let kept = KeptGraph {
                        collection: "g".into(),
                        field: "v".into(),
                        why: KeptFor::Behind(left),
                    };
                    assert_eq!(kept.to_string(), format!("graph `g.v` kept, {left} behind"));
                    assert_eq!(holds.kept, [kept]);
                }
                // Rebuilt, a tombstone each write meanwhile to a document
                // it held.
                false => {
                    assert_eq!(ix.dead(), 10 + left.min(290), "{left}");
                    assert!(holds.kept.is_empty(), "{left}");
                }
            }
            assert!(holds.put > Duration::ZERO);
            drop(db);

            let lock = Arc::new(RwLock::new(graphed(300, false)));
            let (r, _) = beside(&lock, &create_index_by(spec), writes);
            let db = lock.read().expect("lock");
            let g = db.collection("g").expect("g");
            match left > held {
                true => {
                    let says = format!(
                        "the graph of `g.v` fell behind its writes: {left} documents were written \
                         during its last round of catching up, and the write lock links {held} at \
                         most at 2 dimensions, m {m} and ef_construction {efc}"
                    );
                    assert!(
                        matches!(&r, Err(Error::Query(m)) if m.starts_with(&says)),
                        "{r:?}"
                    );
                    assert!(g.vectors.is_empty());
                    assert!(matches!(g.schema.fields[1].index, IndexKind::None));
                }
                false => {
                    r.expect("the index");
                    let ix = &g.vectors["v"];
                    assert_eq!(ix.dump(all.clone()), rebuilt(&db).dump(all.clone()));
                }
            }
        }
    }

    /// A link's cost grows with the beam its search walks and the
    /// neighbours it measures, past the defaults: at the settings timed into
    /// 20 000 x 768 the last hold links as many fewer as each link costs
    /// more, every one near the default's 116 ms, and below the defaults
    /// as many as at them. One link costing past the whole bound leaves none
    /// held, and the widest settings a schema takes saturate, never wrap.
    #[test]
    fn a_link_costs_by_its_beam_and_its_neighbours() {
        let at = |m, ef_construction| VectorIndexSpec {
            m,
            ef_construction,
            ..VectorIndexSpec::default()
        };
        for (m, efc, held) in [
            (16, 200, 128),
            (16, 400, 64),
            (16, 800, 32),
            (32, 400, 32),
            (48, 800, 10),
            (2, 4, 128),
            (8, 100, 128),
            (16, 25_600, 1),
            (16, 25_601, 0),
            (100, 4_097, 0),
        ] {
            assert_eq!(
                held_links(768, &at(m, efc)),
                held,
                "m {m}, ef_construction {efc}"
            );
        }
        assert_eq!(held_links(3_072, &at(16, 200)), 33);
        let widest = at(crate::schema::MAX_M, u32::MAX as usize);
        let max_dim = crate::schema::MAX_DIM;
        assert_eq!(link_cost(max_dim, &widest), u64::MAX.div_ceil(3_200));
        assert_eq!(held_links(max_dim, &widest), 0);
    }

    /// What a round's links cost is a `u64`, saturating: on a 32-bit
    /// target the `usize` product of 5.2 million links at 768 dimensions
    /// wrapped, and a round past it read as one costing less than
    /// `GRAPH_DONE`, or a last hold past the bound as one under it.
    #[test]
    fn a_cost_of_links_never_wraps() {
        let each = link_cost(768, &VectorIndexSpec::default());
        assert_eq!(each, 832);
        assert_eq!(links_cost(5_200_000, each), 4_326_400_000);
        let most = links_cost(usize::MAX, each);
        assert!(most >= usize::MAX as u64 && most > held_cost(), "{most}");
        if usize::BITS == 64 {
            assert_eq!(most, u64::MAX);
        }
        assert_eq!(links_cost(2, u64::MAX), u64::MAX);
    }

    /// The write lock's links are bounded across a compact's graphs, not
    /// each graph's: of two collections each left 900 links at 2
    /// dimensions, together past the 1 613 the bound holds, the first's
    /// graph is put in place and the second's kept as its writes left it.
    #[test]
    fn the_last_hold_is_bounded_across_a_compact_s_graphs() {
        let twin = || {
            let mut db = graphed(300, true);
            made(&mut db, "h", true);
            filled(&mut db, "h", 300);
            written_over(&mut db, "h", 300);
            db
        };
        // Ten each once both are copied, which ends the rounds after the
        // first, and 900 each during it, for the write lock.
        let writes =
            |point: &str, met: usize, put: &mut dyn FnMut(&str, i64, i64)| match (point, met) {
                ("read", 1) => {
                    for name in ["g", "h"] {
                        (1..=10).for_each(|id| put(name, id, 2));
                    }
                }
                ("round", 0) => {
                    for name in ["g", "h"] {
                        (11..=910).for_each(|id| put(name, id, 3));
                    }
                }
                _ => {}
            };
        let lock = Arc::new(RwLock::new(twin()));
        let (r, holds) = beside(&lock, &Statement::Compact(None), move |point, met, l| {
            writes(point, met, &mut |name, id, gen| {
                put_to(&mut writer(l), name, id, vec_of(id, gen))
            })
        });
        r.expect("the compact");
        let mut want = twin();
        for (point, met) in [("read", 1), ("round", 0)] {
            writes(point, met, &mut |name, id, gen| {
                put_to(&mut want, name, id, vec_of(id, gen))
            });
        }
        let db = lock.read().expect("lock");
        let graph = |db: &Database, name: &str| {
            let ix = &db.collection(name).expect("the collection").vectors["v"];
            (ix.dump(1..=910), ix.serialize_graph())
        };
        let (g, h) = (graph(&db, "g"), graph(&db, "h"));
        // The first rebuilt, every live document's vector in it.
        assert_eq!(g.0, graph(&want, "g").0);
        assert_ne!(g.1, graph(&want, "g").1);
        // The second as its writes left it.
        assert_eq!(h, graph(&want, "h"));
        let kept = KeptGraph {
            collection: "h".into(),
            field: "v".into(),
            why: KeptFor::Behind(900),
        };
        assert_eq!(holds.kept, [kept]);
    }

    /// A document a round cannot look up -- `Store::snapshot` refusing it,
    /// not the read after -- leaves its graph as it stood, as one the copy
    /// cannot read does, and the compact goes on, the other collection's
    /// graph put in place.
    #[test]
    fn a_document_a_round_cannot_look_up_keeps_the_graph() {
        let mut db = graphed(300, true);
        made(&mut db, "h", true);
        filled(&mut db, "h", 50);
        written_over(&mut db, "h", 50);
        let stood = |db: &Database| {
            let ix = &db.collection("g").expect("g").vectors["v"];
            (ix.len(), ix.dead(), ix.serialize_graph())
        };
        let before = stood(&db);
        let lock = Arc::new(RwLock::new(db));
        let real = Arc::new(std::sync::Mutex::new(None));
        let r2 = Arc::clone(&real);
        let (r, holds) = beside(&lock, &Statement::Compact(None), move |point, met, l| {
            let mut g = writer(l);
            let c = g.collections.get_mut("g").expect("g");
            match (point, met) {
                // `g`'s 5th pointed past every segment, and noted as a
                // write is; `h` written once its copy is taken, for the
                // round to look up after `g`'s chunk.
                ("read", 1) => {
                    *r2.lock().expect("real") = c.store.loc(5);
                    let nowhere = crate::store::Loc {
                        seg: 9_999,
                        off: 0,
                        len: 8,
                    };
                    c.store.point(5, Some(nowhere));
                    let cid = c.id;
                    g.note(cid, 5);
                    put_to(&mut g, "h", 3, vec_of(3, 2));
                }
                // The round met it: put back, for the rewrite to copy.
                ("round", 0) => {
                    let at = r2.lock().expect("real").take();
                    assert!(at.is_some(), "the 5th was pointed away");
                    c.store.point(5, at);
                }
                _ => {}
            }
        });
        r.expect("the compact");
        assert!(real.lock().expect("real").is_none(), "the round met it");
        let db = lock.read().expect("lock");
        assert_eq!(stood(&db), before);
        let kept = KeptGraph {
            collection: "g".into(),
            field: "v".into(),
            why: KeptFor::Unread,
        };
        assert_eq!(kept.to_string(), "graph `g.v` kept, a document unread");
        assert_eq!(holds.kept, [kept]);
        // `h`'s rebuilt: its five tombstones gone, the write's one made.
        assert_eq!(db.collection("h").expect("h").vectors["v"].dead(), 1);
    }

    /// `g` of `n` documents, each written over twice since it was made and
    /// every tenth a third time: twice as many tombstones as live nodes and
    /// more, a worn graph at the floor of 10 it is given.
    fn worn(n: i64) -> Database {
        let mut db = graphed(n, true);
        db.set_worn_floor(10);
        for gen in [10, 11] {
            for id in 1..=n {
                put(&mut db, id, vec_of(id, gen));
            }
        }
        db
    }

    /// `id`'s vector of 8 dimensions, the `gen`th it was written: spread
    /// over the sphere by a hash of the two, no two alike.
    fn spread(id: i64, gen: i64) -> Vec<f32> {
        let mut x = (id as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
            ^ (gen as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
        (0..8)
            .map(|_| {
                x ^= x >> 33;
                x = x.wrapping_mul(0xFF51_AFD7_ED55_8CCD);
                x ^= x >> 33;
                (x >> 40) as f32 / (1u64 << 24) as f32 * 2.0 - 1.0
            })
            .collect()
    }

    /// Updates take a graph past the ratio -- its tombstones outnumber its
    /// live nodes, as many as the floor at least -- and a rebuild beside the
    /// database drops them all: a node a live row, what each row's own
    /// vector found before found again, the recall against the exact
    /// answer as it was, and the heap a third of what it was. Then nothing
    /// is due.
    #[test]
    fn a_worn_graph_is_rebuilt_without_its_tombstones() {
        const N: i64 = 1_000;
        let mut db = Database::new();
        db.set_worn_floor(100);
        let v = Field::new("v", DataType::Vector(8, VecPrec::F32))
            .indexed(IndexKind::Vector(VectorIndexSpec::default().resolved()));
        db.execute(&Statement::CreateCollection {
            schema: Schema::new("w", vec![v]).expect("schema"),
            if_not_exists: false,
        })
        .expect("create");
        let put_w = |db: &mut Database, id: i64, gen: i64| {
            db.execute(&Statement::Put {
                collection: "w".into(),
                docs: vec![vec![
                    ("id".into(), Expr::Lit(Value::Int(id))),
                    ("v".into(), Expr::Lit(Value::Vector(spread(id, gen)))),
                ]],
                docs_param: None,
                insert: false,
                if_absent: false,
                else_set: None,
                require: None,
                pick: None,
            })
            .expect("put");
        };
        let graph = |db: &Database| {
            let ix = &db.collection("w").expect("w").vectors["v"];
            (ix.len(), ix.dead(), ix.nodes())
        };
        for gen in [0, 1] {
            for id in 1..=N {
                put_w(&mut db, id, gen);
            }
        }
        // As many tombstones as live nodes: not worn yet; one more is.
        assert_eq!(graph(&db), (1_000, 1_000, 2_000));
        assert!(!db.graphs_worn());
        put_w(&mut db, 1, 2);
        assert!(db.graphs_worn());
        // Under the floor, no graph is worn whatever its ratio.
        db.set_worn_floor(1_002);
        assert!(!db.graphs_worn());
        db.set_worn_floor(100);
        for id in 2..=N {
            put_w(&mut db, id, 2);
        }
        assert_eq!(graph(&db), (1_000, 2_000, 3_000));
        // Each row's own vector, and the exact ten nearest of it.
        let queries: Vec<Vec<f32>> = (1..=N).map(|id| spread(id, 2)).collect();
        let unit = |v: &[f32]| {
            let n = v.iter().map(|x| x * x).sum::<f32>().sqrt();
            v.iter().map(|x| x / n).collect::<Vec<f32>>()
        };
        let units: Vec<Vec<f32>> = queries.iter().map(|q| unit(q)).collect();
        let exact: Vec<Vec<DocId>> = units
            .iter()
            .map(|q| {
                let mut d: Vec<(f32, DocId)> = units
                    .iter()
                    .enumerate()
                    .map(|(i, u)| {
                        let dot: f32 = q.iter().zip(u).map(|(a, b)| a * b).sum();
                        (1.0 - dot, i as DocId + 1)
                    })
                    .collect();
                d.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
                d.into_iter().take(10).map(|(_, id)| id).collect()
            })
            .collect();
        let answers = |db: &Database| -> Vec<Vec<DocId>> {
            let ix = &db.collection("w").expect("w").vectors["v"];
            queries
                .iter()
                .map(|q| {
                    let found = ix.search(q, 10, None, |_| true);
                    found.into_iter().map(|(id, _)| id).collect()
                })
                .collect()
        };
        let recall = |got: &[Vec<DocId>]| {
            let found: usize = got
                .iter()
                .zip(&exact)
                .map(|(g, e)| g.iter().filter(|id| e.contains(id)).count())
                .sum();
            found as f64 / (10 * N) as f64
        };
        let heap = |db: &Database| {
            let ix = &db.collection("w").expect("w").vectors["v"];
            ix.graph_bytes() + ix.arena_bytes()
        };
        let before = answers(&db);
        let (recall_before, heap_before) = (recall(&before), heap(&db));
        let lock = RwLock::new(db);
        let (r, holds) = Database::rebuild_worn(&lock).expect("a rebuild due");
        assert_eq!(
            r.expect("rebuilt"),
            Response::Ok("1 graph rebuilt, 2000 tombstones dropped".into())
        );
        assert!(holds.kept.is_empty() && holds.put > Duration::ZERO);
        assert_eq!(holds.swap, Duration::ZERO, "no file written");
        let db = lock.into_inner().expect("lock");
        assert_eq!(graph(&db), (1_000, 0, 1_000));
        let after = answers(&db);
        for (id, (a, b)) in (1..).zip(after.iter().zip(&before)) {
            assert_eq!(a[0], id, "row {id} finds itself");
            assert_eq!(a, b, "row {id}'s near");
        }
        assert!(recall(&after) >= recall_before && recall_before > 0.99);
        assert!(
            heap(&db) * 2 < heap_before,
            "{} of {heap_before}",
            heap(&db)
        );
        assert!(!db.graphs_worn());
        let lock = RwLock::new(db);
        assert!(Database::rebuild_worn(&lock).is_none());
    }

    /// A rebuild reads its graphs' vectors with no lock held and catches up
    /// with the writes made meanwhile in rounds, as a compact's graph
    /// phase does, link for link: the graph the read lock would have
    /// built, each write meanwhile a tombstone in it for the next.
    #[test]
    fn a_rebuild_catches_up_with_the_writes_made_during_it() {
        let db = worn(300);
        assert_eq!(db.collection("g").expect("g").vectors["v"].dead(), 630);
        let before = vectors(&db);
        let lock = Arc::new(RwLock::new(db));
        let (written, (r, holds)) = writing_beside(|at| rebuilt_beside(&lock, at));
        // The 630 it found and the 101 written meanwhile, those made again
        // in the new graph left out.
        assert_eq!(
            r.expect("rebuilt"),
            Response::Ok("1 graph rebuilt, 630 tombstones dropped".into())
        );
        let db = lock.read().expect("lock");
        let ix = &db.collection("g").expect("g").vectors["v"];
        assert_eq!(
            ix.serialize_graph(),
            locked(&db, &before, &written, true).serialize_graph()
        );
        assert_eq!(ix.dump(1..=400), rebuilt(&db).dump(1..=400));
        assert_eq!((ix.len(), ix.dead()), (300, 101));
        assert!(holds.kept.is_empty() && holds.put > Duration::ZERO);
        assert_eq!(holds.swap, Duration::ZERO);
    }

    /// `ids` of `g` given their `gen`th vectors in one statement: a block,
    /// its vectors linked together as a batch is, where a `put` at a time
    /// links each alone -- about 3 ms a row in a debug build.
    fn put_rows(db: &mut Database, ids: impl IntoIterator<Item = i64>, gen: i64) {
        put_rows_to(db, "g", ids, gen)
    }

    /// [`put_rows`] into `collection`.
    fn put_rows_to(
        db: &mut Database,
        collection: &str,
        ids: impl IntoIterator<Item = i64>,
        gen: i64,
    ) {
        let docs: Vec<Vec<(String, Expr)>> = ids
            .into_iter()
            .map(|id| {
                vec![
                    ("id".into(), Expr::Lit(Value::Int(id))),
                    ("meta".into(), Expr::Lit(Value::Text("m".into()))),
                    (
                        "v".into(),
                        Expr::Lit(Value::Vector(vec_of(id, gen).to_vec())),
                    ),
                ]
            })
            .collect();
        db.execute(&Statement::Put {
            collection: collection.into(),
            docs,
            docs_param: None,
            insert: false,
            if_absent: false,
            else_set: None,
            require: None,
            pick: None,
        })
        .expect("put");
    }

    /// `g` of `n` rows, each written three times, a statement a time: `n`
    /// live nodes and `2n` tombstones, a graph worn at the floor of 10 it
    /// is given, made in a fraction of [`worn`]'s time.
    fn worn_in_blocks(n: i64) -> Database {
        let mut db = Database::new();
        db.set_worn_floor(10);
        made(&mut db, "g", true);
        for gen in [0, 10, 11] {
            put_rows(&mut db, 1..=n, gen);
        }
        db
    }

    /// A rebuild whose last round leaves more for the write lock than
    /// `GRAPH_HELD` keeps the graph as the writes left it and names it, as
    /// a compact does; it is not tried again until as many writes as its
    /// tombstones have landed -- one behind its writes would be built again
    /// at every look -- and then it is. The writes go a statement of rows
    /// at a time into a graph of a narrow beam: a row at a time, at the
    /// default's, it took 64 s in a debug build.
    #[test]
    fn a_rebuild_behind_its_writes_keeps_the_graph_until_as_many_writes_again() {
        // A link costs the write lock by the default's beam and neighbours
        // at the least (`link_cost`), so a graph built with fewer -- each
        // node linked in a tenth of the time -- is kept as soon.
        let cheap = VectorIndexSpec {
            m: 4,
            ef_construction: 16,
            ..VectorIndexSpec::default()
        };
        let held = held_links(2, &cheap.resolved());
        assert_eq!(held, held_links(2, &VectorIndexSpec::default().resolved()));
        let left = held + 1;
        let writes = move |point: &str, met: usize, l: &RwLock<Database>| match (point, met) {
            ("read", 0) => put_rows(&mut writer(l), 1..=10, 2),
            ("round", 0) => put_rows(&mut writer(l), 11..11 + left as i64, 3),
            _ => {}
        };
        // Rows enough that the writes of the last round write them over,
        // and the graph stays worn: each written twice, a twentieth three
        // times -- just worn, so the writes it then waits for are few --
        // the one rebuilt and the one it is held to made side by side.
        const ROWS: i64 = 2_000;
        let just_worn = || {
            let mut db = Database::new();
            db.set_worn_floor(10);
            made_by(&mut db, "g", true, cheap);
            put_rows(&mut db, 1..=ROWS, 0);
            put_rows(&mut db, 1..=ROWS, 10);
            put_rows(&mut db, 1..=ROWS / 20, 11);
            db
        };
        let (db, mut want) = std::thread::scope(|s| {
            let want = s.spawn(just_worn);
            (just_worn(), want.join().expect("made"))
        });
        let lock = Arc::new(RwLock::new(db));
        let (r, holds) = rebuilt_beside(&lock, writes);
        assert_eq!(
            r.expect("ran"),
            Response::Ok("0 graphs rebuilt, 0 tombstones dropped".into())
        );
        let kept = KeptGraph {
            collection: "g".into(),
            field: "v".into(),
            why: KeptFor::Behind(left),
        };
        assert_eq!(holds.kept, [kept]);
        put_rows(&mut want, 1..=10, 2);
        put_rows(&mut want, 11..11 + left as i64, 3);
        let graph = |db: &Database| db.collection("g").expect("g").vectors["v"].serialize_graph();
        let due_at = {
            let db = lock.read().expect("lock");
            assert_eq!(graph(&db), graph(&want), "as the writes left it");
            let ix = &db.collection("g").expect("g").vectors["v"];
            assert_eq!(ix.worn_after(), db.change_seq() + ix.dead() as u64);
            assert!(db.graphs_worn() && !db.rebuild_due());
            ix.worn_after()
        };
        assert!(Database::rebuild_worn(&lock).is_none());
        // Every write but the last of as many as its tombstones, a
        // statement of rows at a time: not due yet; the last makes it.
        let write_to = |seq: u64| {
            let mut g = lock.write().expect("lock");
            let mut gen = 30;
            while g.change_seq() < seq {
                let rows = (seq - g.change_seq()).min(ROWS as u64) as i64;
                put_rows(&mut g, 1..=rows, gen);
                gen += 1;
            }
            assert_eq!(g.change_seq(), seq, "a write a row");
        };
        write_to(due_at - 1);
        assert!(!lock.read().expect("lock").rebuild_due());
        write_to(due_at);
        assert!(lock.read().expect("lock").rebuild_due());
        let (r, _) = Database::rebuild_worn(&lock).expect("due again");
        r.expect("rebuilt");
        let db = lock.read().expect("lock");
        assert_eq!(db.collection("g").expect("g").vectors["v"].dead(), 0);
    }

    /// A graph a rebuild keeps puts off its own next rebuild alone: `g`,
    /// kept for a document it cannot read, waits out as many writes as its
    /// tombstones, while `h`, worn in fewer, is rebuilt at the next look.
    /// Put off for the whole database, `h` waited out `g`'s wait, and `g`'s
    /// tombstones doubled before each try and `h`'s with them.
    #[test]
    fn a_kept_graph_puts_off_its_own_rebuild_alone() {
        let mut db = worn_in_blocks(300);
        // A document of `g` no copy reads -- `meta` 100 lists deep -- put
        // in the store as an open would hold it (no write brings one:
        // `a_graph_a_compact_cannot_rebuild_stays_as_it_stood`).
        let mut deep = Vec::new();
        for _ in 0..100 {
            deep.extend_from_slice(&[TAG_LIST, 1]);
        }
        deep.push(TAG_NULL);
        crate::codec::encode_value(&mut deep, &Value::Vector(vec![0.6, 0.8]));
        deep.push(TAG_NULL);
        let c = db.collections.get_mut("g").expect("g");
        c.store.append(OP_PUT, 301, &deep);
        assert!(c.store.read_field(301, 1).is_err());
        made(&mut db, "h", true);
        put_rows_to(&mut db, "h", 1..=200, 0);
        let lock = RwLock::new(db);
        let (r, holds) = Database::rebuild_worn(&lock).expect("`g` due");
        assert_eq!(
            r.expect("ran"),
            Response::Ok("0 graphs rebuilt, 0 tombstones dropped".into())
        );
        let unread = KeptGraph {
            collection: "g".into(),
            field: "v".into(),
            why: KeptFor::Unread,
        };
        assert_eq!(holds.kept, [unread]);
        let g_after = {
            let db = lock.read().expect("lock");
            let ix = &db.collection("g").expect("g").vectors["v"];
            assert_eq!(ix.worn_after(), db.change_seq() + 600);
            ix.worn_after()
        };
        // `h` worn by 400 writes, short of the 600 `g` waits for: due
        // alone.
        {
            let mut db = lock.write().expect("lock");
            for gen in [10, 11] {
                put_rows_to(&mut db, "h", 1..=200, gen);
            }
            assert_eq!(db.change_seq(), g_after - 200);
            assert!(db.collection("h").expect("h").vectors["v"].worn(10));
            assert!(db.rebuild_due());
        }
        let (r, holds) = Database::rebuild_worn(&lock).expect("`h` due");
        assert_eq!(
            r.expect("rebuilt"),
            Response::Ok("1 graph rebuilt, 400 tombstones dropped".into())
        );
        assert!(holds.kept.is_empty(), "`g` not tried: {:?}", holds.kept);
        let db = lock.read().expect("lock");
        let dead = |name: &str| db.collection(name).expect("the collection").vectors["v"].dead();
        assert_eq!((dead("g"), dead("h")), (600, 0));
        let g = &db.collection("g").expect("g").vectors["v"];
        assert_eq!(g.worn_after(), g_after, "`g`'s wait as it was");
        assert!(!db.rebuild_due());
    }

    /// A block put back while the graph is rebuilt leaves nothing to catch
    /// up with, and one put back after the rebuilt graph is in place gives
    /// each row the node it had there, its links with it.
    #[test]
    fn a_block_put_back_around_a_rebuild_leaves_its_graph_whole() {
        let db = worn(300);
        let before = vectors(&db);
        let lock = Arc::new(RwLock::new(db));
        let (r, _) = rebuilt_beside(&lock, |point, met, l| {
            if (point, met) == ("read", 0) {
                let mut g = writer(l);
                g.begin().expect("begin");
                put(&mut g, 8, vec_of(8, 5));
                del(&mut g, 12);
                g.rollback();
                put(&mut g, 9, vec_of(9, 6));
            }
        });
        r.expect("rebuilt");
        let stood = {
            let db = lock.read().expect("lock");
            let ix = &db.collection("g").expect("g").vectors["v"];
            assert_eq!(
                ix.serialize_graph(),
                locked(&db, &before, &[9], true).serialize_graph()
            );
            assert_eq!(ix.dump(1..=300), rebuilt(&db).dump(1..=300));
            assert_eq!((ix.len(), ix.dead()), (300, 1));
            ix.dump(1..=300)
        };
        let mut g = lock.write().expect("lock");
        g.begin().expect("begin");
        put(&mut g, 20, vec_of(20, 7));
        del(&mut g, 21);
        g.rollback();
        let ix = &g.collection("g").expect("g").vectors["v"];
        assert_eq!(ix.dump(1..=300), stood);
        // The node the block placed for row 20 a tombstone beside the one
        // before.
        assert_eq!((ix.len(), ix.dead()), (300, 2));
    }

    /// A compact rebuilds every worn graph whatever collection it names --
    /// its rewrite writes every graph's record, a worn one's mostly
    /// tombstones -- under the lock and beside the database; a graph of
    /// another collection holding fewer tombstones than live nodes keeps
    /// them.
    #[test]
    fn a_compact_rebuilds_every_worn_graph_whatever_it_names() {
        for beside in [false, true] {
            let mut db = worn(300);
            made(&mut db, "h", true);
            filled(&mut db, "h", 50);
            written_over(&mut db, "h", 50);
            made(&mut db, "u", false);
            filled(&mut db, "u", 5);
            let compact = Statement::Compact(Some("u".into()));
            let db = match beside {
                false => {
                    db.execute(&compact).expect("compact");
                    db
                }
                true => {
                    let lock = RwLock::new(db);
                    Database::maintain(&lock, &compact)
                        .expect("a maintenance")
                        .expect("compact");
                    lock.into_inner().expect("lock")
                }
            };
            let dead =
                |name: &str| db.collection(name).expect("the collection").vectors["v"].dead();
            assert_eq!((dead("g"), dead("h")), (0, 5), "beside {beside}");
            assert_eq!(db.collection("g").expect("g").vectors["v"].len(), 300);
        }
    }

    /// A primary's sink in memory, keeping each write's record as its feed
    /// sends it to a replica.
    #[derive(Clone, Default)]
    struct Fed(Arc<std::sync::Mutex<Vec<u8>>>);

    impl Sink for Fed {
        fn append(&mut self, _: &[u8]) -> Result<()> {
            Ok(())
        }
        fn record(&mut self, _: u64, bytes: &[u8]) -> Result<()> {
            self.0.lock().expect("fed").extend_from_slice(bytes);
            Ok(())
        }
        fn rewrite(&mut self, _: &[u8]) -> Result<()> {
            Ok(())
        }
    }

    impl Fed {
        /// The records fed since the last take.
        fn take(&self) -> Vec<u8> {
            std::mem::take(&mut *self.0.lock().expect("fed"))
        }
    }

    /// How far a replica's follower, on a thread of its own, may apply its
    /// primary's messages, and how far it has: a rebuild's seams let it go
    /// on and wait for what it must have landed by then, never for less,
    /// so the rest lands while the rebuild links.
    #[derive(Default)]
    struct Paced {
        at: std::sync::Mutex<(usize, usize)>,
        moved: std::sync::Condvar,
    }

    impl Paced {
        /// Lets the follower apply up to `allowed` messages, and waits until
        /// it applied `landed` of them.
        fn let_on(&self, allowed: usize, landed: usize) {
            let mut at = self.at.lock().expect("paced");
            at.0 = at.0.max(allowed);
            self.moved.notify_all();
            let (at, waited) = self
                .moved
                .wait_timeout_while(at, Duration::from_secs(60), |at| at.1 < landed)
                .expect("paced");
            assert!(
                !waited.timed_out(),
                "the follower applied {} of {landed}",
                at.1
            );
        }

        /// The follower's wait to apply its `n`th message.
        fn may_apply(&self, n: usize) {
            let at = self.at.lock().expect("paced");
            let (at, waited) = self
                .moved
                .wait_timeout_while(at, Duration::from_secs(60), |at| at.0 < n)
                .expect("paced");
            drop(at);
            assert!(!waited.timed_out(), "never let apply message {n}");
        }

        fn applied(&self, n: usize) {
            self.at.lock().expect("paced").1 = n;
            self.moved.notify_all();
        }
    }

    /// A replica rebuilds its own worn graphs beside the records its
    /// primary sends, applied on a thread of their own as its follower
    /// applies them, while the rebuild reads its copy, links its rounds and
    /// places its graph -- some landing as the build links, some as a round
    /// does, some before the last round under the write lock -- one message
    /// among them refused, its third record failing its sum, and put back
    /// whole with the two before it that waited on the graph's batch, then
    /// sent again whole. The graph placed holds every row with the vector
    /// its primary wrote last, as a build of the rows at its end would, and
    /// the rebuild writes nothing and moves no change, as its compact.
    #[test]
    fn a_replica_rebuilds_its_own_worn_graphs() {
        let fed = Fed::default();
        let mut primary = Database::with_sink(Box::new(fed.clone()));
        made(&mut primary, "g", true);
        for gen in [0, 10, 11] {
            put_rows(&mut primary, 1..=300, gen);
        }
        let mut replica = Database::new();
        replica.set_worn_floor(10);
        replica.follow(vec![(7, 0)]).expect("follow");
        replica.apply(&fed.take()).expect("the primary's records");
        assert_eq!(replica.change_seq(), primary.change_seq());
        // Its primary's writes during the rebuild, a message a row: rows 1
        // to 20, then 31 to 33 in one message -- refused, 33's record
        // damaged on the way, and sent again whole -- then 21 to 30.
        let mut row = |id: i64| {
            put(&mut primary, id, vec_of(id, 2));
            fed.take()
        };
        let mut sent: Vec<(Vec<u8>, bool)> = (1..=20).map(|id| (row(id), false)).collect();
        let three: Vec<Vec<u8>> = (31..=33).map(&mut row).collect();
        let mut damaged = three.concat();
        let mid = damaged.len() - three[2].len() / 2;
        damaged[mid] ^= 0x40;
        sent.push((damaged, true));
        sent.push((three.concat(), false));
        sent.extend((21..=30).map(|id| (row(id), false)));
        let all = sent.len();
        let lock = Arc::new(RwLock::new(replica));
        let paced = Arc::new(Paced::default());
        let follower = {
            let (l, paced) = (Arc::clone(&lock), Arc::clone(&paced));
            std::thread::spawn(move || {
                for (n, (message, refused)) in (1..).zip(sent) {
                    paced.may_apply(n);
                    let mut g = l.write().expect("lock");
                    let seq = g.change_seq();
                    match refused {
                        true => {
                            let e = g.apply(&message).expect_err("a damaged record");
                            assert!(e.to_string().contains("checksum"), "{e}");
                            assert_eq!(g.change_seq(), seq, "a record of it landed");
                        }
                        false => {
                            g.apply(&message).expect("applied");
                        }
                    }
                    drop(g);
                    paced.applied(n);
                }
            })
        };
        let (p, met) = (
            Arc::clone(&paced),
            Arc::new(std::sync::Mutex::new(Vec::new())),
        );
        let m = Arc::clone(&met);
        let (r, _) = rebuilt_beside(&lock, move |point, at, _| {
            let mut m = m.lock().expect("met");
            match (point, at) {
                // As the copy is read, and the build links: ten landed,
                // five more let land meanwhile.
                ("read", 0) => p.let_on(15, 10),
                // As the first round links: the refused message and the
                // one sent again landed, four more let land meanwhile.
                ("round", 0) => p.let_on(26, 22),
                // Past the rounds: the rest landed, for the write lock's
                // last.
                ("finish", 0) => p.let_on(all, all),
                _ => return,
            }
            m.push(point.to_string());
        });
        follower.join().expect("the follower");
        assert_eq!(*met.lock().expect("met"), ["read", "round", "finish"]);
        let done = r.expect("rebuilt");
        assert!(
            matches!(&done, Response::Ok(m) if m.starts_with("1 graph rebuilt, ")),
            "{done:?}"
        );
        let db = lock.read().expect("lock");
        assert!(db.history().following);
        assert_eq!(db.change_seq(), primary.change_seq(), "no change its own");
        assert_eq!(vectors(&db), vectors(&primary));
        let ix = &db.collection("g").expect("g").vectors["v"];
        assert_eq!(ix.dump(1..=300), rebuilt(&db).dump(1..=300));
        assert_eq!(ix.len(), 300);
        // Its 600 tombstones dropped, those left the writes' meanwhile.
        assert!(ix.dead() < 600, "{}", ix.dead());
    }

    /// A rebuild told to stop gives up wherever it is -- before it looks,
    /// before a graph, as its vectors are read and linked, before a round,
    /// under the write lock before it places a graph -- and answers `None`:
    /// the graph stands as the writes left it, no maintenance is left
    /// watching, nothing puts off its next rebuild, and that one places
    /// it. `stop_at` counts the looks: the last of a rebuild that runs
    /// through is under the write lock, the one before after its rounds;
    /// and told only once its rounds are done (`finish`), it sees the stop
    /// under the write lock alone, and places nothing.
    #[test]
    fn a_rebuild_told_to_stop_leaves_its_graph_as_the_writes_left_it() {
        use std::cell::Cell;
        use std::rc::Rc;
        let wrote = Rc::new(Cell::new(false));
        let run = |stop_at: usize| {
            wrote.set(false);
            let lock = Arc::new(RwLock::new(worn_in_blocks(100)));
            let looks = Rc::new(Cell::new(0));
            let (w, l2) = (Rc::clone(&wrote), Rc::clone(&looks));
            let r = seamed(
                &lock,
                move |point, met, l| match (point, met) {
                    ("read", 0) => {
                        put(&mut writer(l), 5, vec_of(5, 4));
                        w.set(true);
                    }
                    ("finish", 0) if stop_at == usize::MAX - 1 => l2.set(usize::MAX - 2),
                    _ => {}
                },
                || {
                    Database::rebuild_worn_until(&lock, &|| {
                        looks.set(looks.get().saturating_add(1));
                        looks.get() >= stop_at
                    })
                },
            );
            (r, looks.get(), lock)
        };
        let (r, looks, _) = run(usize::MAX);
        r.expect("due").0.expect("rebuilt");
        let graph = |db: &Database| db.collection("g").expect("g").vectors["v"].serialize_graph();
        // `usize::MAX - 1`: told once the rounds are done, where it takes the
        // write lock -- the stop asked under it alone sees it.
        for stop_at in [1, 2, 3, 4, looks / 2, looks - 1, looks, usize::MAX - 1] {
            let (r, _, lock) = run(stop_at);
            let tag = format!("stopped at look {stop_at} of {looks}");
            assert!(r.is_none(), "{tag}: {:?}", r.map(|r| r.0));
            let mut want = worn_in_blocks(100);
            if wrote.get() {
                put(&mut want, 5, vec_of(5, 4));
            }
            {
                let db = lock.read().expect("lock");
                assert_eq!(graph(&db), graph(&want), "{tag}");
                assert!(!db.maintaining(), "{tag}: a tail left");
                assert_eq!(db.collection("g").expect("g").vectors["v"].worn_after(), 0);
            }
            let (r, _) = Database::rebuild_worn(&lock).expect("due");
            r.expect("rebuilt");
            let db = lock.read().expect("lock");
            assert_eq!(
                db.collection("g").expect("g").vectors["v"].dead(),
                0,
                "{tag}"
            );
        }
    }

    /// A stop that says so at one look alone -- as a release refused takes
    /// its word back (`held::taken_back`) -- holds for the rest of the
    /// rebuild, whichever look it is: each gives up, the graph as the
    /// writes left it. Unlatched, a yes at the look before a round's chunk
    /// (`graph_round`), the look after it no, left the chunk unlinked and
    /// placed a graph missing a write made during the rebuild, row 1
    /// holding its old vector. 40 rows of a narrow beam, every look of
    /// theirs in a few seconds of a debug build: at 100 of the default's,
    /// 108 looks took a minute.
    #[test]
    fn a_stop_said_at_one_look_holds_for_the_rest_of_the_rebuild() {
        use std::cell::Cell;
        use std::rc::Rc;
        let worn = || {
            let mut db = Database::new();
            db.set_worn_floor(10);
            let narrow = VectorIndexSpec {
                m: 4,
                ef_construction: 16,
                ..VectorIndexSpec::default()
            };
            made_by(&mut db, "g", true, narrow);
            for gen in [0, 10, 11] {
                put_rows(&mut db, 1..=40, gen);
            }
            db
        };
        // The graph as the writes left it, by how many there were.
        let graph = |db: &Database| db.collection("g").expect("g").vectors["v"].serialize_graph();
        let wants: Vec<Vec<u8>> = (0..=2)
            .map(|wrote| {
                let mut want = worn();
                for id in 1..=wrote {
                    put(&mut want, id, vec_of(id, 4));
                }
                graph(&want)
            })
            .collect();
        let run = |said_at: usize| {
            let lock = Arc::new(RwLock::new(worn()));
            let (looks, wrote) = (Cell::new(0), Rc::new(Cell::new(0)));
            let w = Rc::clone(&wrote);
            let r = seamed(
                &lock,
                move |point, met, l| match (point, met) {
                    // Each a round's: the first as the copy is read, the
                    // second as the first round links.
                    ("read", 0) | ("round", 0) => {
                        w.set(w.get() + 1);
                        put(&mut writer(l), w.get(), vec_of(w.get(), 4));
                    }
                    _ => {}
                },
                || {
                    Database::rebuild_worn_until(&lock, &|| {
                        looks.set(looks.get() + 1);
                        looks.get() == said_at
                    })
                },
            );
            (r, looks.get(), wrote.get(), lock)
        };
        let (r, looks, wrote, _) = run(0);
        r.expect("due").0.expect("rebuilt");
        assert_eq!(wrote, 2, "both rounds' writes");
        for said_at in 1..=looks {
            let (r, _, wrote, lock) = run(said_at);
            let tag = format!("said at look {said_at} of {looks}");
            assert!(r.is_none(), "{tag}: {:?}", r.map(|r| r.0));
            let db = lock.read().expect("lock");
            assert_eq!(graph(&db), wants[wrote as usize], "{tag}");
            assert!(!db.maintaining(), "{tag}: a tail left");
            assert_eq!(db.collection("g").expect("g").vectors["v"].worn_after(), 0);
        }
    }

    /// A host's compact told to stop in its graph phase -- the
    /// `Compactor`'s drop, a release, a shutdown -- ends there wherever it
    /// is told, as a rebuild does: `None`, no graph placed and nothing
    /// written, its dead records where they were and no tail left; never
    /// told, it compacts. Gone on to its rewrite, a close waited out the
    /// rebuild of every worn graph the graph phase makes, and then the
    /// rewrite.
    #[test]
    fn a_compact_told_to_stop_in_its_graph_phase_ends_there() {
        use std::cell::Cell;
        use std::rc::Rc;
        let run = |stop_at: usize| {
            let lock = Arc::new(RwLock::new(worn_in_blocks(100)));
            let (looks, wrote) = (Cell::new(0), Rc::new(Cell::new(false)));
            let w = Rc::clone(&wrote);
            let r = seamed(
                &lock,
                move |point, met, l| {
                    if (point, met) == ("read", 0) {
                        put(&mut writer(l), 5, vec_of(5, 4));
                        w.set(true);
                    }
                },
                || {
                    Database::compact_beside_until(&lock, &|| {
                        looks.set(looks.get() + 1);
                        looks.get() >= stop_at
                    })
                },
            );
            (r, looks.get(), wrote.get(), lock)
        };
        let stored = |db: &Database| db.collection("g").expect("g").store.total_bytes();
        let held = stored(&worn_in_blocks(100));
        let (r, looks, _, lock) = run(usize::MAX);
        assert!(looks > 3, "its stop asked {looks} times");
        let done = r.expect("ran").0.expect("compacted");
        assert!(
            matches!(&done, Response::Ok(m) if m.starts_with("compaction done")),
            "{done:?}"
        );
        {
            let db = lock.read().expect("lock");
            assert!(stored(&db) < held, "no dead record dropped");
            assert_eq!(db.collection("g").expect("g").vectors["v"].dead(), 1);
        }
        let graph = |db: &Database| db.collection("g").expect("g").vectors["v"].serialize_graph();
        // The first look, before the first graph; at its read; at its build;
        // the look after its rounds; and under the write lock, its last.
        for stop_at in [1, 2, 3, looks / 2, looks - 1, looks] {
            let (r, _, wrote, lock) = run(stop_at);
            let tag = format!("stopped at look {stop_at} of {looks}");
            assert!(r.is_none(), "{tag}: {:?}", r.map(|r| r.0));
            let mut want = worn_in_blocks(100);
            if wrote {
                put(&mut want, 5, vec_of(5, 4));
            }
            let db = lock.read().expect("lock");
            assert_eq!(graph(&db), graph(&want), "{tag}");
            assert_eq!(stored(&db), stored(&want), "{tag}: dead records dropped");
            assert!(!db.maintaining(), "{tag}: a tail left");
        }
    }

    /// A rebuild refused where its collection changed meanwhile says so in
    /// its own words -- no graph placed, and the next rebuild tries again:
    /// no "run `compact` again", which nobody runs for it -- puts off no
    /// rebuild, and the next one places the graph.
    #[test]
    fn a_rebuild_refused_for_a_change_says_the_next_one_tries_again() {
        let lock = Arc::new(RwLock::new(worn_in_blocks(300)));
        let (r, holds) = rebuilt_beside(&lock, |point, met, l| {
            if (point, met) == ("read", 0) {
                writer(l)
                    .execute(&Statement::AlterCollection {
                        collection: "g".into(),
                        change: crate::query::Alter::AddField(Field::new("more", DataType::Text)),
                    })
                    .expect("altered");
            }
        });
        let words = "`g` changed while its graph was rebuilt; no graph was placed, and the next \
                     rebuild tries again";
        assert!(matches!(&r, Err(Error::Query(m)) if m == words), "{r:?}");
        assert!(holds.kept.is_empty());
        {
            let db = lock.read().expect("lock");
            let ix = &db.collection("g").expect("g").vectors["v"];
            assert_eq!((ix.len(), ix.dead(), ix.worn_after()), (300, 600, 0));
            assert!(db.rebuild_due() && !db.maintaining());
        }
        let (r, _) = Database::rebuild_worn(&lock).expect("due");
        r.expect("rebuilt");
        let db = lock.read().expect("lock");
        assert_eq!(db.collection("g").expect("g").vectors["v"].dead(), 0);
    }

    /// The native library's thread rebuilds a worn graph where no compact
    /// is due, at a look of its own.
    #[test]
    fn a_compactor_rebuilds_a_worn_graph() {
        let db = Arc::new(RwLock::new(worn_in_blocks(300)));
        let every = Duration::from_millis(1);
        let c = Compactor::start_every(&db, CompactPolicy::default(), every).expect("started");
        let dead = || db.read().expect("lock").collection("g").expect("g").vectors["v"].dead();
        let until = std::time::Instant::now() + Duration::from_secs(60);
        while dead() > 0 {
            assert!(std::time::Instant::now() < until, "never rebuilt");
            std::thread::sleep(every);
        }
        drop(c);
        let db = db.read().expect("lock");
        assert_eq!(db.collection("g").expect("g").vectors["v"].len(), 300);
    }

    /// Dropped while its rebuild runs -- an app's close, on its UI thread
    /// as it goes to the background -- the thread gives up rather than
    /// build on: the drop returns with the graph as it stood, no tail left.
    /// The read lock is held from before the look until the stop is said,
    /// so the rebuild, which takes the write lock only to place its graph,
    /// is under way and has placed none when it is: a drop that waited the
    /// rebuild out would find the graph placed.
    #[test]
    fn a_compactor_dropped_during_its_rebuild_leaves_the_graph() {
        let db = Arc::new(RwLock::new(worn_in_blocks(300)));
        let graph = |db: &Database| db.collection("g").expect("g").vectors["v"].serialize_graph();
        let before = graph(&db.read().expect("lock"));
        let held = db.read().expect("lock");
        let every = Duration::from_millis(1);
        let c = Compactor::start_every(&db, CompactPolicy::default(), every).expect("started");
        let until = std::time::Instant::now() + Duration::from_secs(60);
        while !held.maintaining() {
            assert!(std::time::Instant::now() < until, "no rebuild began");
            std::thread::sleep(every);
        }
        c.stop_looking();
        drop(held);
        drop(c);
        let db = db.read().expect("lock");
        assert_eq!(graph(&db), before, "as it stood");
        assert!(!db.maintaining(), "a tail left");
        let ix = &db.collection("g").expect("g").vectors["v"];
        assert_eq!((ix.len(), ix.dead(), ix.worn_after()), (300, 600, 0));
    }

    /// Dropped while its compact rebuilds the graphs -- every one with a
    /// tombstone, each as long as a rebuild takes -- the `Compactor` gives
    /// up there rather than build on: the drop returns with the graph as
    /// it stood and the file not rewritten, its dead records where they
    /// were, no tail left. The read lock is held from before the look
    /// until the stop is said, so the compact, which takes the write lock
    /// only to place its graphs and then for its rewrite, is in its graph
    /// phase when it is told. A drop that waited the compact out would
    /// find the graph placed and the file compacted.
    #[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
    #[test]
    fn a_compactor_dropped_in_its_compacts_graph_phase_leaves_file_and_graph() {
        let scratch = crate::engine::unwinding::Scratch::new("fennecdb-compact-stopped");
        let mut db = crate::fs::open(scratch.0.join("g.fennec")).expect("open");
        db.set_worn_floor(10);
        made(&mut db, "g", true);
        for gen in [0, 10, 11] {
            put_rows(&mut db, 1..=300, gen);
        }
        db.sync().expect("sync");
        let policy = CompactPolicy {
            ratio: 0.5,
            floor: 0,
            memory: false,
        };
        let db = Arc::new(RwLock::new(db));
        let graph = |db: &Database| db.collection("g").expect("g").vectors["v"].serialize_graph();
        let held = db.read().expect("lock");
        assert!(held.compact_due(&policy));
        let (before, garbage) = (graph(&held), held.garbage());
        let every = Duration::from_millis(1);
        let c = Compactor::start_every(&db, policy, every).expect("started");
        let until = std::time::Instant::now() + Duration::from_secs(60);
        while !held.maintaining() {
            assert!(std::time::Instant::now() < until, "no compact began");
            std::thread::sleep(every);
        }
        c.stop_looking();
        drop(held);
        drop(c);
        let db = db.read().expect("lock");
        assert_eq!(graph(&db), before, "as it stood");
        assert_eq!(db.compactions(), 0, "the file rewritten");
        let now = db.garbage();
        assert_eq!((now.file, now.live), (garbage.file, garbage.live));
        assert!(!db.maintaining(), "a tail left");
        let ix = &db.collection("g").expect("g").vectors["v"];
        assert_eq!((ix.len(), ix.dead(), ix.worn_after()), (300, 600, 0));
    }

    /// A rebuild stopped -- a panic in a round, with no lock held, or under
    /// the write lock as it places its graph, or a storage error meanwhile
    /// -- places no graph: the one the writes kept up to date stands,
    /// tombstones and all, no maintenance is left watching, the database
    /// takes writes but where the storage error stopped them, and a
    /// rebuild after a panic places the graph.
    #[test]
    fn a_rebuild_stopped_leaves_the_graph_as_the_writes_left_it() {
        use std::panic::{catch_unwind, AssertUnwindSafe};
        for at in ["round", "placing", "storage"] {
            let lock = Arc::new(RwLock::new(worn(300)));
            let ran = catch_unwind(AssertUnwindSafe(|| {
                rebuilt_beside(&lock, move |point, met, l| match (point, met) {
                    ("read", 0) => {
                        let mut g = writer(l);
                        put(&mut g, 5, vec_of(5, 4));
                        match at {
                            "placing" => crate::engine::unwinding::arm("placing", 0),
                            "storage" => g.fail(&Error::Io("a test's disk".into())),
                            _ => {}
                        }
                    }
                    ("round", 0) if at == "round" => panic!("a test's panic in a round"),
                    _ => {}
                })
            }));
            let mut want = worn(300);
            put(&mut want, 5, vec_of(5, 4));
            let graph =
                |db: &Database| db.collection("g").expect("g").vectors["v"].serialize_graph();
            let db = lock.read().unwrap_or_else(|e| e.into_inner());
            match at {
                "storage" => {
                    let (r, _) = ran.expect("no panic");
                    assert!(matches!(r, Err(Error::Io(_))), "{r:?}");
                }
                _ => assert!(ran.is_err(), "{at}: no panic"),
            }
            assert_eq!(graph(&db), graph(&want), "{at}");
            assert!(!db.maintaining(), "{at}: a tail left");
            assert_eq!(db.failure().is_some(), at == "storage", "{at}");
            drop(db);
            if at == "storage" {
                assert!(Database::rebuild_worn(&lock).is_none());
                continue;
            }
            put(
                &mut lock.write().unwrap_or_else(|e| e.into_inner()),
                6,
                vec_of(6, 4),
            );
            let (r, _) = Database::rebuild_worn(&lock).expect("due");
            r.expect("rebuilt");
            let db = lock.read().unwrap_or_else(|e| e.into_inner());
            assert_eq!(
                db.collection("g").expect("g").vectors["v"].dead(),
                0,
                "{at}"
            );
        }
    }

    /// The record a compact beside the database wrote of a graph counts as
    /// kept -- what the next compact writes again -- until a rebuild drops
    /// the graph it holds: then it is dead, every byte of it, for the
    /// file's own compaction to see. Kept, a compact naming another
    /// collection carried a worn graph's record through every compact, and
    /// the file never reached half dead.
    #[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
    #[test]
    fn a_rebuild_makes_the_record_a_compact_kept_dead() {
        let scratch = crate::engine::unwinding::Scratch::new("fennecdb-worn-kept");
        let path = scratch.0.join("g.fennec");
        let mut db = crate::fs::open(&path).expect("open");
        db.set_worn_floor(10);
        made(&mut db, "g", true);
        filled(&mut db, "g", 300);
        written_over(&mut db, "g", 300);
        made(&mut db, "u", false);
        filled(&mut db, "u", 10);
        written_over(&mut db, "u", 10);
        db.sync().expect("sync");
        let lock = Arc::new(RwLock::new(db));
        // `g` holds 30 tombstones beside 300 live nodes: not worn, and the
        // compact naming `u` writes its graph as it stands.
        Database::maintain(&lock, &Statement::Compact(Some("u".into())))
            .expect("a maintenance")
            .expect("compact");
        let record = {
            let db = lock.read().expect("lock");
            let c = db.collection("g").expect("g");
            let ix = &c.vectors["v"];
            assert_eq!(ix.dead(), 30);
            // The record as the compact framed it.
            let mut payload = Vec::new();
            crate::codec::encode_str(&mut payload, "v");
            payload.extend_from_slice(&ix.serialize_graph());
            let mut framed = Vec::new();
            put_record(&mut framed, REC_GRAPH, c.id, &payload).expect("framed");
            assert_eq!(ix.persisted().kept.load(Relaxed), framed.len() as u64);
            framed.len() as u64
        };
        for gen in [2, 3] {
            for id in 1..=300 {
                put(&mut lock.write().expect("lock"), id, vec_of(id, gen));
            }
        }
        let worn = lock.read().expect("lock").garbage();
        let (r, _) = Database::rebuild_worn(&lock).expect("a rebuild due");
        r.expect("rebuilt");
        let db = lock.read().expect("lock");
        let rebuilt = db.garbage();
        assert_eq!(rebuilt.kept, worn.kept - record);
        assert_eq!((rebuilt.file, rebuilt.live), (worn.file, worn.live));
        assert_eq!(rebuilt.dead(), worn.dead() + record);
        // The rebuilt graph is no compact's record: the next compact
        // counts what it writes of it.
        let ix = &db.collection("g").expect("g").vectors["v"];
        assert_eq!((ix.dead(), ix.persisted().kept.load(Relaxed)), (0, 0));
        drop(db);
        Database::maintain(&lock, &Statement::Compact(None))
            .expect("a maintenance")
            .expect("compact");
        let db = lock.read().expect("lock");
        let ix = &db.collection("g").expect("g").vectors["v"];
        assert!(ix.persisted().kept.load(Relaxed) > 0);
    }

    /// A compact beside the database tells each graph what a node took in
    /// the record it wrote (`Persisted::node_bytes`), as a keeper's save
    /// and an open do: the keeper's next save of the graph is due by it
    /// (`graph_due`), where 0 left it to `GRAPH_NODE_BYTES`' guess. The
    /// record's length is kept as the record is let go of in the side file
    /// (`Beside::write`); read after, it was 0.
    #[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
    #[test]
    fn a_compact_beside_tells_each_graph_what_a_node_took() {
        let scratch = crate::engine::unwinding::Scratch::new("fennecdb-beside-node-bytes");
        let path = scratch.0.join("g.fennec");
        let mut db = crate::fs::open(&path).expect("open");
        made(&mut db, "g", true);
        filled(&mut db, "g", 300);
        db.sync().expect("sync");
        let node_bytes = |db: &Database| {
            db.collection("g").expect("g").vectors["v"]
                .persisted()
                .node_bytes
                .load(Relaxed)
        };
        // No record of the graph written yet.
        assert_eq!(node_bytes(&db), 0);
        let lock = RwLock::new(db);
        Database::maintain(&lock, &Statement::Compact(None))
            .expect("a maintenance")
            .expect("compact");
        let db = lock.read().expect("lock");
        let ix = &db.collection("g").expect("g").vectors["v"];
        // Beside the database: one under the lock counts nothing kept.
        assert!(ix.persisted().kept.load(Relaxed) > 0);
        // No write since: the graph is the one its record holds.
        let took = (ix.serialize_graph().len() / ix.len()) as u64;
        assert!(took > 0);
        assert_eq!(node_bytes(&db), took);
    }

    /// How a replica's file is opened and what it holds before its compact
    /// ([`replica`]).
    #[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
    #[derive(Clone, Copy, Default)]
    struct Held {
        /// A graph over `v`.
        indexed: bool,
        /// Read into memory rather than mapped (`fs::open_in_memory`).
        in_memory: bool,
        /// `tag` dropped, which the compact reclaims reading each document.
        dropped: bool,
        /// Taking writes of its own rather than following a primary, whose
        /// writes a test cannot land beside a compact: an image is adopted
        /// alike.
        writes: bool,
    }

    /// A replica's file, `g`'s 2 000 documents, mapped unless `held` says
    /// otherwise -- about 70 KB of records, the rewrite's look at
    /// [`Replaced`] met a few dozen times at the tests' 4 KiB
    /// ([`ask_every`]) -- following its primary unless it takes writes, and
    /// an image of another database of `g`'s 20, to adopt.
    #[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
    fn replica(path: &std::path::Path, held: Held) -> (Database, Database, Vec<u8>) {
        {
            let mut db = crate::fs::open(path).expect("open");
            made(&mut db, "g", held.indexed);
            filled(&mut db, "g", 2_000);
            db.sync().expect("sync");
        }
        // Its records where the file maps them.
        let mut db = match held.in_memory {
            false => crate::fs::open(path).expect("open again"),
            true => crate::fs::open_in_memory(path).expect("open again"),
        };
        written_over(&mut db, "g", 2_000);
        if held.dropped {
            db.execute(&Statement::AlterCollection {
                collection: "g".into(),
                change: crate::query::Alter::DropField("tag".into()),
            })
            .expect("dropped");
        }
        if !held.writes {
            db.follow(vec![(7 << 32, 0)]).expect("following");
        }
        assert_eq!(db.mapped, !held.in_memory, "mapped");
        let mut primary = Database::new();
        made(&mut primary, "g", held.indexed);
        filled(&mut primary, "g", 20);
        let image = primary.snapshot();
        (db, primary, image)
    }

    /// [`replica`] with a graph where `indexed` says.
    #[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
    fn replica_and_image(path: &std::path::Path, indexed: bool) -> (Database, Database, Vec<u8>) {
        replica(
            path,
            Held {
                indexed,
                ..Held::default()
            },
        )
    }

    /// `image` adopted by the database `l` holds as a replica adopts its
    /// primary's: written into the file beside its own, loaded from there
    /// and renamed in (`Database::adopt_side`).
    #[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
    fn adopted(l: &RwLock<Database>, image: &[u8]) {
        let mut g = writer(l);
        let mut side = crate::fs::SideFile::create(&g.image_side().expect("a file")).expect("side");
        ImageOut::write(&mut side, image).expect("written");
        side.sync().expect("synced");
        let fresh = Database::from_side(&mut side, g.is_mapped()).expect("loaded");
        g.adopt_side(fresh, side).expect("adopted");
    }

    /// What a compact met once an image was adopted beside it
    /// ([`adopted_at`]).
    #[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
    struct Met {
        r: Result<Response>,
        holds: Holds,
        /// The points met after the adoption, in order.
        after: Vec<String>,
        /// The steps of its side file it read in after it ([`crate::fs::touch`]).
        touched: usize,
    }

    /// `lock`'s compact, `image` adopted where it meets `point` for the
    /// time `nth` counts from 0 -- `before` run at each point until then,
    /// a writer beside it -- and what it met after.
    #[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
    fn adopted_at(
        lock: &Arc<RwLock<Database>>,
        image: Vec<u8>,
        (point, nth): (&'static str, usize),
        mut before: impl FnMut(&str, usize, &RwLock<Database>) + 'static,
    ) -> Met {
        use std::cell::RefCell;
        use std::rc::Rc;
        // The points met since the image, and the steps read in by then.
        type Since = Option<(Vec<String>, usize)>;
        let after: Rc<RefCell<Since>> = Rc::default();
        let seen = Rc::clone(&after);
        let (r, holds) = seamed(
            lock,
            move |p, met, l| {
                if let Some((points, _)) = &mut *seen.borrow_mut() {
                    points.push(p.to_string());
                    return;
                }
                before(p, met, l);
                if (p, met) == (point, nth) {
                    adopted(l, &image);
                    *seen.borrow_mut() = Some((Vec::new(), crate::fs::touched()));
                }
            },
            || Database::maintain_held(lock, &Statement::Compact(None)).expect("a compact"),
        );
        let (after, at) = after
            .take()
            .unwrap_or_else(|| panic!("{point} {nth} never met"));
        Met {
            r,
            holds,
            after,
            touched: crate::fs::touched() - at,
        }
    }

    /// A replica that takes its primary's image while its own compact
    /// rewrites its file ends the compact at the rewrite's next look,
    /// wherever it was: as the rewrite begins under the read lock, before a
    /// collection, as the stores' records are reclaimed or copied into its
    /// side file, the index of their frames before them -- by id, and in
    /// turn before its scratch file is made and the side file settled, as
    /// the deal walks the old file, before its scratch file's sync and
    /// before each bucket, a deal ended so never taken for a scratch file
    /// that failed -- around the side file's sync, as it is read in, at each
    /// round of catching up and each chunk, before its handover and under
    /// the write lock before the swap. The look after the image is the one
    /// that ends it, the points before each look among them, at which the
    /// next look must. Its side file is gone, the stores it took of the
    /// old file let go of and with them its mapping, nothing of its side
    /// file read in after the image, the database not failed and holding
    /// the image, no tail left; and the next compact runs as any. Ended
    /// only at its last round, it went on copying the file the image
    /// replaced to its end, its mapping held.
    #[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
    #[test]
    fn an_image_adopted_while_a_replica_compacts_ends_the_compact_at_its_next_look() {
        let mapped = Held::default();
        let in_memory = Held {
            in_memory: true,
            dropped: true,
            ..Held::default()
        };
        let dropped = Held {
            dropped: true,
            ..Held::default()
        };
        // Where the image is adopted -- the point and the time it is met --
        // and the points met after it: none where its own look ends it.
        // In turn, a deal ended is asked once more, to tell it from a
        // scratch file that failed. `true`: the writes of every document
        // land as the side file is written, for its rounds to copy.
        let by_id = None;
        let in_turn = Some(4_096);
        // Buckets of four reads each, their read back asked between, three
        // times a bucket.
        let wide = Some(16 << 10);
        type Case = (
            Held,
            Option<usize>,
            bool,
            (&'static str, usize),
            &'static [&'static str],
        );
        #[rustfmt::skip]
        let cases: &[Case] = &[
            (mapped, by_id, false, ("rewriting", 0), &["copy"]),
            (mapped, by_id, false, ("part", 0), &[]),
            (mapped, by_id, false, ("index", 0), &[]),
            (mapped, by_id, false, ("asked", 1), &[]),
            (dropped, by_id, false, ("reclaim", 0), &[]),
            (dropped, by_id, false, ("reclaimed", 1), &[]),
            (in_memory, by_id, false, ("reclaimed", 1), &[]),
            (mapped, in_turn, false, ("scratch", 0), &[]),
            (mapped, in_turn, false, ("dealt", 1), &["deal failed"]),
            (mapped, in_turn, false, ("settle", 0), &["deal failed"]),
            (mapped, in_turn, false, ("bucket", 0), &[]),
            (mapped, in_turn, false, ("bucket", 1), &[]),
            (mapped, wide, false, ("read back", 0), &["read failed"]),
            // A bucket past the first: what fails there fails the copy.
            (mapped, wide, false, ("read back", 4), &[]),
            (mapped, in_turn, false, ("asked", 0), &[]),
            (mapped, by_id, false, ("sync", 0), &[]),
            (mapped, by_id, false, ("synced", 0), &[]),
            (mapped, by_id, false, ("mapped", 0), &["touched"]),
            (mapped, by_id, false, ("written", 0), &["catch up"]),
            (mapped, by_id, false, ("catch up", 0), &[]),
            (mapped, by_id, true, ("catch up", 0), &[]),
            (mapped, by_id, true, ("chunk", 0), &[]),
            (mapped, by_id, true, ("framed", 1), &[]),
            (mapped, by_id, true, ("copied", 1), &[]),
            (mapped, by_id, true, ("caught up", 0), &[]),
            (mapped, by_id, true, ("catch up", 1), &[]),
            (mapped, by_id, false, ("hand over", 0), &[]),
            (mapped, by_id, true, ("hand over", 0), &[]),
            (mapped, by_id, false, ("handed over", 0), &["swap"]),
        ];
        for (n, &(held, budget, writes, at, after)) in cases.iter().enumerate() {
            let how = format!(
                "{at:?} {}{}{}",
                match budget {
                    None => "by id",
                    Some(_) => "in turn",
                },
                match held.in_memory {
                    true => ", in memory",
                    false => "",
                },
                match writes {
                    true => ", writes beside",
                    false => "",
                }
            );
            let scratch = crate::engine::unwinding::Scratch::new(&format!("fennecdb-replaced-{n}"));
            let path = scratch.0.join("copy.fennec");
            let (db, mut primary, image) = replica(&path, Held { writes, ..held });
            #[cfg(unix)]
            let old = (!held.in_memory).then(|| {
                Arc::downgrade(
                    db.collection("g")
                        .expect("g")
                        .store
                        .mapped_base()
                        .expect("mapped"),
                )
            });
            let lock = Arc::new(RwLock::new(db));
            let (was, fell) = (crate::store::copied(), crate::store::fell_back());
            crate::store::assume_in_turn(Some(budget));
            let met = adopted_at(&lock, image, at, move |p, met, l| {
                if writes && (p, met) == ("written", 0) {
                    let mut g = writer(l);
                    for id in 1..=2_000 {
                        put_to(&mut g, "g", id, vec_of(id, 2));
                    }
                }
            });
            crate::store::assume_in_turn(None);
            assert_eq!(
                met.r.expect_err(&how),
                replaced_while_compacted(),
                "{how}: {:?}",
                met.holds
            );
            // The look after the image ended it, and no other was met.
            assert_eq!(met.after, after, "{how}: met after the image");
            assert_eq!(met.touched, 0, "{how}: read in after the image");
            // Ended under the swap's lock, its hold is timed all the same.
            if after != ["swap"] {
                assert_eq!(met.holds.swap, Duration::ZERO, "{how}: swapped");
            }
            assert_eq!(crate::store::fell_back(), fell, "{how}: walked by id");
            assert_eq!(crate::store::copied(), was, "{how}: copied whole");
            assert!(
                !crate::fs::beside(&path, "beside").exists(),
                "{how}: a side file left"
            );
            #[cfg(unix)]
            if let Some(old) = old {
                assert!(old.upgrade().is_none(), "{how}: the old file still mapped");
            }
            {
                let db = lock.read().expect("lock");
                assert_eq!(db.failure(), None, "{how}");
                assert!(!db.maintaining(), "{how}: a tail left");
                assert_eq!(db.adoptions(), 1);
                assert_eq!(vectors(&db), vectors(&primary), "{how}");
            }
            // The next compact, of the image and the writes after it, runs
            // as any.
            written_over(&mut writer(&lock), "g", 20);
            written_over(&mut primary, "g", 20);
            let done = Database::maintain(&lock, &Statement::Compact(None))
                .expect("a compact")
                .expect("compacted");
            assert!(
                matches!(&done, Response::Ok(m) if m.starts_with("compaction done")),
                "{how}: {done:?}"
            );
            let db = lock.read().expect("lock");
            assert_eq!(db.compactions(), 1, "{how}");
            assert_eq!(vectors(&db), vectors(&primary), "{how}");
        }
    }

    /// An image adopted once the compact swapped its file in, before it
    /// read the file in -- past the page cache, after the swap -- leaves
    /// it unread: the compact's file is gone with the database it held.
    #[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
    #[test]
    fn an_image_adopted_after_the_swap_leaves_the_new_file_unread() {
        // Room for the new file alone: read in after the swap, as a twin
        // compacted with no image beside it is.
        let room = |db: &Database| {
            let g = db.garbage();
            Some(Some(g.file + g.live + g.kept - 1))
        };
        let scratch = crate::engine::unwinding::Scratch::new("fennecdb-replaced-unswapped");
        let (twin, _, _) = replica_and_image(&scratch.0.join("copy.fennec"), false);
        crate::cache::assume(room(&twin));
        let twin = RwLock::new(twin);
        let before = crate::fs::touched();
        Database::maintain(&twin, &Statement::Compact(None))
            .expect("a compact")
            .expect("compacted");
        assert!(crate::fs::touched() > before, "the twin's file read in");
        let scratch = crate::engine::unwinding::Scratch::new("fennecdb-replaced-swapped");
        let path = scratch.0.join("copy.fennec");
        let (db, primary, image) = replica_and_image(&path, false);
        crate::cache::assume(room(&db));
        let lock = Arc::new(RwLock::new(db));
        let met = adopted_at(&lock, image, ("swapped", 0), |_, _, _| {});
        crate::cache::assume(None);
        let done = met.r.expect("compacted");
        assert!(
            matches!(&done, Response::Ok(m) if m.starts_with("compaction done")),
            "{done:?}"
        );
        assert!(met.holds.swap > Duration::ZERO);
        assert_eq!(met.touched, 0, "read in after the image");
        let db = lock.read().expect("lock");
        assert_eq!(db.failure(), None);
        assert_eq!(vectors(&db), vectors(&primary));
    }

    /// An image adopted while the compact rebuilds its graphs ends it
    /// there, at its stop's next look: its rewrite never begun, and said
    /// as the image's end, not as a collection that changed -- which
    /// alone, it learned only once the graph was built and a round drained
    /// its tail. So too where the image holds no such collection, adopted
    /// as the graph's copy is taken. Begun, the rewrite asks as it writes
    /// each graph's record, one write of the whole record before: the look
    /// that ends it comes `ASK_EVERY` after the one before it, the record
    /// written that far at most.
    #[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
    #[test]
    fn an_image_adopted_while_a_compact_rebuilds_its_graphs_ends_it_there() {
        let scratch = crate::engine::unwinding::Scratch::new("fennecdb-replaced-graphs");
        let path = scratch.0.join("copy.fennec");
        let (db, primary, image) = replica_and_image(&path, true);
        assert!(db.collection("g").expect("g").vectors["v"].dead() > 0);
        let lock = Arc::new(RwLock::new(db));
        let (r, holds) = beside(&lock, &Statement::Compact(None), move |point, met, l| {
            assert_ne!(point, "part", "the rewrite began");
            if (point, met) == ("read", 0) {
                adopted(l, &image);
            }
        });
        assert_eq!(r.expect_err("ended"), replaced_while_compacted());
        assert_eq!(holds.file_copy, Duration::ZERO, "the rewrite began");
        assert!(!crate::fs::beside(&path, "beside").exists());
        {
            let db = lock.read().expect("lock");
            assert_eq!(db.failure(), None);
            assert!(!db.maintaining(), "a tail left");
            assert_eq!(vectors(&db), vectors(&primary));
        }
        // An image of another collection, adopted between the graph's look
        // and its copy.
        let scratch = crate::engine::unwinding::Scratch::new("fennecdb-replaced-begin");
        let path = scratch.0.join("copy.fennec");
        let (db, _, _) = replica_and_image(&path, true);
        let mut other = Database::new();
        made(&mut other, "h", true);
        filled(&mut other, "h", 20);
        let lock = Arc::new(RwLock::new(db));
        let met = adopted_at(&lock, other.snapshot(), ("begin", 0), |_, _, _| {});
        assert_eq!(met.r.expect_err("ended"), replaced_while_compacted());
        assert_eq!(met.after, Vec::<String>::new());
        assert!(lock.read().expect("lock").collection("g").is_err());
        // Adopted as the rewrite writes the graph's record: the look that
        // ended it came a whole `ASK_EVERY` after the one before, inside the
        // record, no more of which was written. Written whole, the graph of
        // 2 000 nodes went out before the look at the record's end met it.
        let scratch = crate::engine::unwinding::Scratch::new("fennecdb-replaced-record");
        let path = scratch.0.join("copy.fennec");
        let (db, primary, image) = replica_and_image(&path, true);
        let lock = Arc::new(RwLock::new(db));
        asked();
        let met = adopted_at(&lock, image, ("graph", 0), |_, _, _| {});
        let looks = asked();
        assert_eq!(met.r.expect_err("ended"), replaced_while_compacted());
        assert_eq!(met.after, Vec::<String>::new());
        let [.., (_, before, _), (look, at, of_record)] = looks[..] else {
            panic!("{looks:?}")
        };
        assert_eq!(look, "graph", "{looks:?}");
        assert_eq!(at - before, ask_every(), "{looks:?}");
        assert!(
            of_record <= ask_every(),
            "{of_record} bytes of the record written"
        );
        assert!(!crate::fs::beside(&path, "beside").exists());
        assert_eq!(vectors(&lock.read().expect("lock")), vectors(&primary));
    }

    /// As shipped, a rewrite looks at its image every mebibyte it writes
    /// into its side file, whichever record the bytes fall in, the index of
    /// the frames among them: an image adopted anywhere in a file of 4 MiB
    /// is met a mebibyte after at most. The unit tests look every 4 KiB, a
    /// few of their records; this one holds the shipped `ASK_EVERY` to what
    /// the docs say of it (`store::ship_looks`).
    #[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
    #[test]
    fn a_rewrite_looks_every_mebibyte_it_writes_as_shipped() {
        const MIB: u64 = 1 << 20;
        let scratch = crate::engine::unwinding::Scratch::new("fennecdb-replaced-shipped");
        let path = scratch.0.join("copy.fennec");
        {
            let mut db = crate::fs::open(&path).expect("open");
            made(&mut db, "g", false);
            // 4 200 documents of a kibibyte and a little more: 4.2 MiB.
            let meta = Value::Text("m".repeat(1 << 10));
            for id in 1..=4_200 {
                db.execute(&Statement::Put {
                    collection: "g".into(),
                    docs: vec![vec![
                        ("id".into(), Expr::Lit(Value::Int(id))),
                        ("meta".into(), Expr::Lit(meta.clone())),
                    ]],
                    docs_param: None,
                    insert: false,
                    if_absent: false,
                    else_set: None,
                    require: None,
                    pick: None,
                })
                .expect("put");
            }
            db.sync().expect("sync");
        }
        let db = crate::fs::open(&path).expect("open again");
        assert!(db.mapped, "mapped");
        let lock = RwLock::new(db);
        crate::store::assume_in_turn(Some(None));
        crate::store::ship_looks(true);
        asked();
        let r = Database::maintain(&lock, &Statement::Compact(None));
        let looks = asked();
        crate::store::ship_looks(false);
        crate::store::assume_in_turn(None);
        r.expect("a compact").expect("compacted");
        let end = std::fs::metadata(&path).expect("the file").len();
        assert!(end > 4 * MIB, "{end} bytes");
        assert!(looks.len() >= 3, "{looks:?}");
        // From the image's head -- a few bytes -- to the first look, between
        // each two, and from the last to the file's end.
        assert!(looks[0].1 <= MIB + 1024, "{looks:?}");
        for w in looks.windows(2) {
            assert_eq!(w[1].1 - w[0].1, MIB, "{looks:?}");
        }
        assert!(end - looks[looks.len() - 1].1 <= MIB, "{end}: {looks:?}");
    }

    /// `g`'s 300 documents in a file, every tenth written over, opened
    /// again mapped: what a compact rewrites beside it.
    #[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
    fn compacted_file(path: &std::path::Path) -> Arc<RwLock<Database>> {
        {
            let mut db = crate::fs::open(path).expect("open");
            made(&mut db, "g", false);
            filled(&mut db, "g", 300);
            written_over(&mut db, "g", 300);
            db.sync().expect("sync");
        }
        let db = crate::fs::open(path).expect("open again");
        assert!(db.mapped, "mapped");
        Arc::new(RwLock::new(db))
    }

    #[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
    fn dropped(db: &mut Database, name: &str) {
        db.execute(&Statement::DropCollection {
            name: name.into(),
            if_exists: false,
        })
        .expect("dropped");
    }

    /// Writes enough over `g` that a compact's first round copies past
    /// `CATCH_UP_DONE` and a second follows it.
    #[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
    fn rounds_go_on(db: &mut Database) {
        for id in 1..=CATCH_UP_DONE as i64 + 200 {
            put(db, id, vec_of(id, 3));
        }
    }

    /// A collection made while a compact runs beside the database -- as
    /// its image is written, between two rounds, or once the rounds are
    /// done -- is carried into the new file with every document written to
    /// it and its counter, where it refused the compact: taken at the
    /// rewrite's next look, its documents copied by the round with no lock
    /// held, and under the write lock only those written since the last
    /// round -- the copy there looks every `ASK_EVERY` bytes, and the
    /// collection's 600 documents meet a few of its looks only where the
    /// finish takes it.
    #[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
    #[test]
    fn a_collection_made_while_a_compact_runs_beside_is_carried_from_its_next_look() {
        use std::cell::Cell;
        use std::rc::Rc;
        type Case = (&'static str, usize, bool);
        // Where it is made, and whether the rounds go on past the first.
        let cases: [Case; 3] = [
            ("written", 0, false),
            ("caught up", 0, true),
            ("handed over", 0, false),
        ];
        for (point, nth, more) in cases {
            let scratch = crate::engine::unwinding::Scratch::new("fennecdb-made-beside");
            let path = scratch.0.join("made.fennec");
            let lock = compacted_file(&path);
            // The finish's copy looks once the rounds are done.
            let (swapping, framed) = (Rc::new(Cell::new(false)), Rc::new(Cell::new(0)));
            let (s, f) = (Rc::clone(&swapping), Rc::clone(&framed));
            let r = seamed(
                &lock,
                move |p, met, l| {
                    if (p, met) == ("written", 0) && more {
                        rounds_go_on(&mut writer(l));
                    }
                    if (p, met) == (point, nth) {
                        let mut w = writer(l);
                        made(&mut w, "m", false);
                        filled(&mut w, "m", 600);
                        put(&mut w, 2, vec_of(2, 4));
                    }
                    match p {
                        "handed over" => s.set(true),
                        "framed" if s.get() => f.set(f.get() + 1),
                        _ => {}
                    }
                },
                || Database::maintain(&lock, &Statement::Compact(None)).expect("a compact"),
            );
            r.unwrap_or_else(|e| panic!("{point}: {e}"));
            assert!(swapping.get(), "{point}");
            match point {
                "handed over" => assert!(framed.get() > 0, "{point}: {}", framed.get()),
                _ => assert_eq!(framed.get(), 0, "{point}: copied under the write lock"),
            }
            let (g, m, next, names) = {
                let db = lock.read().expect("lock");
                assert_eq!(db.compactions(), 1);
                (
                    vectors_of(&db, "g"),
                    vectors_of(&db, "m"),
                    db.collection("m").expect("m").store.next_id(),
                    db.collection_names(),
                )
            };
            assert_eq!(m.len(), 600, "{point}");
            assert_eq!(names, ["g", "m"]);
            drop(lock);
            let back = crate::fs::open(&path).expect("the compacted file");
            assert_eq!(vectors_of(&back, "g"), g, "{point}");
            assert_eq!(vectors_of(&back, "m"), m, "{point}");
            assert_eq!(back.collection("m").expect("m").store.next_id(), next);
            assert_eq!(back.collection_names(), names);
        }
    }

    /// A collection made while a compact runs and dropped before it ends
    /// has its drop written into the new file after its records -- where
    /// the compact learns of it, a round's look or the finish's -- and
    /// before a collection made again under its name: an open takes a drop
    /// by its collection's name, so one written after the second's records
    /// dropped the second. The file opened again holds what the database
    /// does. Dropped between two rounds, it is let go of by the second,
    /// which takes the collection made again under its name and copies its
    /// documents: none is left to the write lock.
    #[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
    #[test]
    fn a_collection_made_and_dropped_while_a_compact_runs_is_dropped_in_its_file() {
        use std::cell::Cell;
        use std::rc::Rc;
        // Where it is dropped -- made as the image is written, and taken by
        // the first round -- whether the rounds go on past the first, and
        // whether it is made again.
        type Case = (&'static str, bool, bool);
        let cases: [Case; 4] = [
            ("handed over", false, false),
            ("handed over", false, true),
            ("caught up", true, false),
            ("caught up", true, true),
        ];
        for (point, more, again) in cases {
            let how = format!("{point}, made again {again}");
            let scratch = crate::engine::unwinding::Scratch::new("fennecdb-made-dropped");
            let path = scratch.0.join("made.fennec");
            let lock = compacted_file(&path);
            // The finish's copy looks once the rounds are done.
            let (swapping, framed) = (Rc::new(Cell::new(false)), Rc::new(Cell::new(0)));
            let (s, f) = (Rc::clone(&swapping), Rc::clone(&framed));
            let r = seamed(
                &lock,
                move |p, met, l| {
                    if (p, met) == ("written", 0) {
                        let mut w = writer(l);
                        made(&mut w, "m", false);
                        filled(&mut w, "m", 50);
                        if more {
                            rounds_go_on(&mut w);
                        }
                    }
                    if (p, met) == (point, 0) {
                        let mut w = writer(l);
                        dropped(&mut w, "m");
                        // Enough that the write lock's copy of them would
                        // look past `ask_every`'s bytes.
                        if again {
                            made(&mut w, "m", false);
                            for id in 1..=600 {
                                put_to(&mut w, "m", id, vec_of(id, 5));
                            }
                        }
                    }
                    match p {
                        "handed over" => s.set(true),
                        "framed" if s.get() => f.set(f.get() + 1),
                        _ => {}
                    }
                },
                || Database::maintain(&lock, &Statement::Compact(None)).expect("a compact"),
            );
            r.unwrap_or_else(|e| panic!("{how}: {e}"));
            assert!(swapping.get(), "{how}");
            if point == "caught up" {
                assert_eq!(framed.get(), 0, "{how}: copied under the write lock");
            }
            let (g, names, m) = {
                let db = lock.read().expect("lock");
                let m = db.collection("m").ok().map(|_| vectors_of(&db, "m"));
                (vectors_of(&db, "g"), db.collection_names(), m)
            };
            assert_eq!(names.len(), 1 + again as usize, "{how}");
            assert_eq!(m.as_ref().map(Vec::len), again.then_some(600), "{how}");
            drop(lock);
            let back = crate::fs::open(&path).expect("the compacted file");
            assert_eq!(back.collection_names(), names, "{how}");
            assert_eq!(vectors_of(&back, "g"), g, "{how}");
            let back_m = back.collection("m").ok().map(|_| vectors_of(&back, "m"));
            assert_eq!(back_m, m, "{how}");
        }
    }

    /// What a compact cannot carry of a collection made while it runs
    /// still refuses it, as before it carried any: one altered once a
    /// round took it, its records already written in the schema it had.
    /// The database stands, and the compact run again carries it.
    #[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
    #[test]
    fn a_collection_made_and_altered_once_taken_refuses_the_compact() {
        let scratch = crate::engine::unwinding::Scratch::new("fennecdb-made-altered");
        let path = scratch.0.join("made.fennec");
        let lock = compacted_file(&path);
        let r = seamed(
            &lock,
            move |p, met, l| {
                if (p, met) == ("written", 0) {
                    let mut w = writer(l);
                    made(&mut w, "m", false);
                    filled(&mut w, "m", 50);
                }
                if (p, met) == ("handed over", 0) {
                    writer(l)
                        .execute(&Statement::AlterCollection {
                            collection: "m".into(),
                            change: crate::query::Alter::DropField("tag".into()),
                        })
                        .expect("altered");
                }
            },
            || Database::maintain(&lock, &Statement::Compact(None)).expect("a compact"),
        );
        let e = r.expect_err("refused");
        assert!(
            matches!(&e, Error::Query(m) if m == "the collections changed while they were compacted; run `compact` again"),
            "{e}"
        );
        let m = vectors_of(&lock.read().expect("lock"), "m");
        assert_eq!(m.len(), 50);
        assert_eq!(lock.read().expect("lock").compactions(), 0);
        Database::maintain(&lock, &Statement::Compact(None))
            .expect("a compact")
            .expect("compacted");
        drop(lock);
        let back = crate::fs::open(&path).expect("the compacted file");
        assert_eq!(vectors_of(&back, "m"), m);
    }

    /// A collection made while a compact runs, altered once a round took it
    /// and dropped before the compact ends -- a staging collection made,
    /// loaded, indexed and dropped -- costs the others none of the writes
    /// made to them meanwhile: the round that finds it altered copies
    /// theirs and passes it by, and the compact holds every one. Stopped
    /// there for the finish to refuse, the round lost what it had drained,
    /// and the drop after it let the finish take the file without them.
    /// Altered and still there at the finish, it refuses the compact, the
    /// database standing as it was.
    #[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
    #[test]
    fn a_collection_made_altered_and_dropped_while_a_compact_runs_costs_the_others_nothing() {
        for dropped_after in [true, false] {
            let scratch = crate::engine::unwinding::Scratch::new("fennecdb-made-altered-dropped");
            let path = scratch.0.join("made.fennec");
            let lock = compacted_file(&path);
            let r = seamed(
                &lock,
                move |p, met, l| {
                    // Past `CATCH_UP_DONE`: the first round takes and copies
                    // them all, and a second runs.
                    if (p, met) == ("written", 0) {
                        let mut w = writer(l);
                        made(&mut w, "s", false);
                        filled(&mut w, "s", CATCH_UP_DONE as i64 + 200);
                    }
                    if (p, met) == ("caught up", 0) {
                        let mut w = writer(l);
                        w.execute(&Statement::AlterCollection {
                            collection: "s".into(),
                            change: crate::query::Alter::DropField("tag".into()),
                        })
                        .expect("altered");
                        for id in 301..=310 {
                            put(&mut w, id, vec_of(id, 0));
                        }
                    }
                    if (p, met) == ("handed over", 0) && dropped_after {
                        dropped(&mut writer(l), "s");
                    }
                },
                || Database::maintain(&lock, &Statement::Compact(None)).expect("a compact"),
            );
            let g = vectors_of(&lock.read().expect("lock"), "g");
            assert_eq!(g.len(), 310, "dropped {dropped_after}");
            match dropped_after {
                true => {
                    r.expect("compacted");
                    let db = lock.read().expect("lock");
                    assert_eq!(db.compactions(), 1);
                    assert_eq!(db.collection_names(), ["g"]);
                }
                false => {
                    let e = r.expect_err("refused");
                    assert!(
                        matches!(&e, Error::Query(m) if m == "the collections changed while they were compacted; run `compact` again"),
                        "{e}"
                    );
                    let db = lock.read().expect("lock");
                    assert_eq!(db.compactions(), 0);
                    assert_eq!(vectors_of(&db, "s").len(), CATCH_UP_DONE + 200);
                }
            }
            lock.write().expect("lock").sync().expect("sync");
            drop(lock);
            let back = crate::fs::open(&path).expect("the compacted file");
            assert_eq!(vectors_of(&back, "g"), g, "dropped {dropped_after}");
            assert_eq!(back.collection("s").is_ok(), !dropped_after);
        }
    }

    /// A collection made while a compact runs and dropped in the middle of
    /// the round copying it, between its ids drained and its documents
    /// looked up, is passed by there: the round goes on with the others,
    /// whose ids it drained with that one's, and its drop goes into the new
    /// file at the next look. Every document of the one made beside it is
    /// there.
    #[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
    #[test]
    fn a_collection_made_and_dropped_as_a_round_copies_it_leaves_the_rounds_other_copies() {
        let scratch = crate::engine::unwinding::Scratch::new("fennecdb-made-dropped-mid-round");
        let path = scratch.0.join("made.fennec");
        let lock = compacted_file(&path);
        let r = seamed(
            &lock,
            move |p, met, l| {
                if (p, met) == ("written", 0) {
                    let mut w = writer(l);
                    for name in ["m1", "m2"] {
                        made(&mut w, name, false);
                        filled(&mut w, name, 50);
                    }
                }
                // The first round's first chunk is `m1`'s: nothing was
                // written to `g` meanwhile.
                if (p, met) == ("chunk", 0) {
                    dropped(&mut writer(l), "m1");
                }
            },
            || Database::maintain(&lock, &Statement::Compact(None)).expect("a compact"),
        );
        r.expect("compacted");
        let (g, m2, names) = {
            let db = lock.read().expect("lock");
            assert_eq!(db.compactions(), 1);
            (
                vectors_of(&db, "g"),
                vectors_of(&db, "m2"),
                db.collection_names(),
            )
        };
        assert_eq!(names, ["g", "m2"]);
        assert_eq!(m2.len(), 50);
        drop(lock);
        let back = crate::fs::open(&path).expect("the compacted file");
        assert_eq!(back.collection_names(), names);
        assert_eq!(vectors_of(&back, "g"), g);
        assert_eq!(vectors_of(&back, "m2"), m2);
    }
}
