//! Append-only segment store -- *no buffer pool*.
//!
//! In classic databases disk pages are copied into a buffer pool in user
//! space; consistency, eviction policy and locking cost all come from
//! there. fennecdb skips that entirely:
//!
//! - Segments are *immutable*. A write only appends to the end of the
//!   active segment.
//! - The byte sequence on disk and the byte sequence in memory are in the
//!   same format. There is therefore no "caching" stage; a read decodes
//!   straight off the arena slice.
//! - The only auxiliary structure is the offset index from id to location.
//!
//! The result: no eviction policy, no dirty pages, no checkpoint.

use crate::codec::*;
use crate::engine::bucket::{Bucket, Ids};
use crate::error::{Error, Result};
use crate::maps::ById;
use crate::schema::Schema;
use crate::value::{DocId, Document, Value};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::Mutex;

#[cfg(test)]
mod doc_floor_tests;
#[cfg(test)]
mod id_floor_tests;
#[cfg(test)]
pub(crate) use id_floor_tests::peak;
#[cfg(all(test, feature = "vector"))]
pub(crate) use id_floor_tests::refused_past;
#[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
mod in_turn;
#[cfg(all(
    test,
    feature = "std-fs",
    any(unix, windows),
    target_pointer_width = "64"
))]
pub(crate) use in_turn::looks_shipped;
#[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
pub use in_turn::{assume as assume_in_turn, break_scratch, copied, fell_back, Broken, InTurn};
// Asked for by the engine's maintenance tests, which need the graphs.
#[cfg(all(
    test,
    feature = "vector",
    feature = "std-fs",
    any(unix, windows),
    target_pointer_width = "64"
))]
pub(crate) use in_turn::ship_looks;

pub const OP_PUT: u8 = 1;
pub const OP_DEL: u8 = 2;

/// Once the active segment passes this size it is sealed and a new one opens.
pub const SEGMENT_MAX: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Loc {
    pub seg: u32,
    /// Start of the payload inside the segment (past the frame header).
    pub off: u32,
    pub len: u32,
}

impl Loc {
    const EMPTY: Loc = Loc {
        seg: u32::MAX,
        off: 0,
        len: 0,
    };
    #[inline]
    fn is_empty(&self) -> bool {
        self.seg == u32::MAX
    }

    /// A payload left in the mapped file, at byte `at` of it: the top bit of
    /// `seg` says so, and its other 31 bits are the offset's high word, so a
    /// location stays 12 bytes however large the file.
    fn mapped(at: u64, len: u32) -> Loc {
        Loc {
            seg: MAPPED | (at >> 32) as u32,
            off: at as u32,
            len,
        }
    }
}

/// The bit of [`Loc::seg`] that marks a payload in the mapped file.
const MAPPED: u32 = 1 << 31;

/// Where a location lands in an image of its store's frames as they stand,
/// given where each stretch and segment starts in it
/// ([`Store::image_starts`]).
fn image_place(l: Loc, stretches: &[(u64, u64)], segments: &[u64]) -> u64 {
    match l.seg & MAPPED != 0 {
        true => {
            let from = ((l.seg & !MAPPED) as u64) << 32 | l.off as u64;
            let k = stretches.partition_point(|s| s.0 <= from) - 1;
            stretches[k].1 + (from - stretches[k].0)
        }
        false => segments[l.seg as usize] + l.off as u64,
    }
}

/// The head of a put's frame of `len` bytes to `id`: its op and two
/// varints, each as [`put_uvarint`] writes it, the shortest.
#[inline(always)]
fn head_len(id: DocId, len: u64) -> u64 {
    1 + varint_len(id) + varint_len(len)
}

/// The bytes [`put_uvarint`] writes `v` in, a byte for each 7 of its bits:
/// `(log2 * 9 + 73) / 64`, protobuf's `VarintSize64`, an add, a shift and
/// no divide -- 6 instructions on aarch64, where `bits.div_ceil(7)` took 10.
/// A put over a row, which counts its head into the version it leaves dead
/// ([`dead_frame`]), took 29 instructions more than one that counted the
/// payload alone with the divide, 14 with this (`make instr-compare
/// TRACE=fennec_http::handle`, the 530th put of `replays`).
#[inline(always)]
fn varint_len(v: u64) -> u64 {
    ((63 - (v | 1).leading_zeros() as u64) * 9 + 73) / 64
}

/// Where the payload of a put of `len` bytes to `id` starts, framed right
/// after `end`: past the frame's head.
#[cfg(not(target_arch = "wasm32"))]
fn after(end: u64, id: DocId, len: u64) -> u64 {
    end + head_len(id, len)
}

/// The bytes the version of `id` at `old` takes, head and payload: what a
/// write over it or a delete of it leaves dead ([`Store::dead_bytes`]).
/// Its payload's length alone, as was counted, left a head of 3 bytes or
/// more a version uncounted, so that `total_bytes - dead_bytes` -- the live
/// records `/_metrics` says, and those a compact is due against -- was the
/// live records and every dead version's head: 250 rows of 3 409 bytes,
/// 200 of them written over three times and 50 deleted, read as 5 628
/// (fennec-server's `the_data_bytes_are_the_live_records`). Natively in
/// the write's own code; the browser module holds it once, which grew it 91
/// bytes, where a copy in each of its three callers grew it 141.
#[cfg_attr(not(target_arch = "wasm32"), inline(always))]
#[cfg_attr(target_arch = "wasm32", inline(never))]
fn dead_frame(id: DocId, old: Loc) -> usize {
    (head_len(id, old.len as u64) + old.len as u64) as usize
}

/// The first byte of an image's index of a data record, after the id
/// counter in the counter record before it ([`Store::image_index`]). A
/// binary that does not know it reads the counter alone, as every reader
/// of the record did.
pub const FRAMES_MARK: u8 = 1;

/// The first byte of an image's index that says, behind its documents,
/// where each `INDEX_SHARE` of them starts ([`Store::image_index`]), for an
/// open to read the shares on every core. A binary that knows only
/// [`FRAMES_MARK`] walks the record, as one before either did.
pub const FRAMES_SPLIT: u8 = 2;

/// The bytes a store reads records from without having copied them: a file
/// the operating system maps in on native targets (`fs::open_mapped`), and
/// in the browser the image a load was handed (`fennec_load_owned`), kept
/// rather than copied a document at a time into segments -- 10 000 rows of
/// 768 dimensions restored held 97 MB that way, and hold 66. A concrete
/// `Vec` there: through `dyn AsRef` the module was 126 bytes larger.
#[cfg(not(target_arch = "wasm32"))]
pub type Base = std::sync::Arc<dyn AsRef<[u8]> + Send + Sync>;
#[cfg(target_arch = "wasm32")]
pub type Base = std::sync::Arc<Vec<u8>>;

/// Documents looked up under a lock and read after it
/// ([`Store::snapshot`]): each one's place in the mapped file, or its
/// payload copied out of memory, or nothing for one deleted.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
pub struct Snapshot {
    base: Option<Base>,
    held: Vec<u8>,
    docs: Vec<(DocId, Place)>,
}

#[cfg(not(target_arch = "wasm32"))]
enum Place {
    File(u64, u32),
    Held(usize, u32),
    Gone,
}

/// The value at `place` of a payload a [`Snapshot`] handed back, read as
/// [`Store::read_field`] reads it -- `null` where the payload ends before
/// it -- for a catch-up that looks its documents up under a lock and reads
/// them after it. `place` is past the dropped places before the field
/// (`Schema::place`), as the payload holds them.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn field_at(buf: &[u8], place: usize) -> Result<Value> {
    let mut pos = 0;
    for _ in 0..place {
        skip_field(buf, &mut pos)?;
    }
    match pos < buf.len() {
        true => decode_value(buf, &mut pos),
        false => Ok(Value::Null),
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Snapshot {
    /// Each document in the order it was asked for, its payload or `None`.
    pub fn each(&self, mut f: impl FnMut(DocId, Option<&[u8]>) -> Result<()>) -> Result<()> {
        let file: &[u8] = self.base.as_ref().map_or(&[], |b| (**b).as_ref());
        for (id, place) in &self.docs {
            let payload = match *place {
                Place::File(at, len) => Some(
                    file.get(at as usize..at as usize + len as usize)
                        .ok_or_else(|| Error::Corrupt("offset outside the mapped file".into()))?,
                ),
                Place::Held(from, len) => Some(&self.held[from..from + len as usize]),
                Place::Gone => None,
            };
            f(*id, payload)?;
        }
        Ok(())
    }
}

/// A varint of an image's index: a byte apiece for most of what one holds
/// -- an id's step, a place where the frame before put it -- so that byte
/// is read inline. Through `get_uvarint`, a call apiece, and an insert into
/// the id index asking its slot first, a million documents took 9.5 ms.
#[cfg(not(target_arch = "wasm32"))]
#[inline(always)]
#[deny(clippy::arithmetic_side_effects)]
fn uvarint(bytes: &[u8], p: &mut usize) -> Option<u64> {
    match bytes.get(*p) {
        Some(&b) if b < 0x80 => {
            // One past a byte the slice holds: at most its length.
            #[allow(clippy::arithmetic_side_effects)]
            {
                *p += 1;
            }
            Some(b as u64)
        }
        _ => get_uvarint(bytes, p).ok(),
    }
}

/// The next document of an image's index, from `p` -- its id moved on from
/// `id` and its payload's end from `end` -- as the place and length of its
/// payload in a record `len` bytes long; `None` where the index cannot
/// describe such a record.
#[cfg(not(target_arch = "wasm32"))]
#[inline(always)]
#[deny(clippy::arithmetic_side_effects)]
fn index_entry(
    docs: &[u8],
    p: &mut usize,
    id: &mut DocId,
    end: &mut u64,
    len: u64,
) -> Option<(u64, u64)> {
    let (step, n, off) = (uvarint(docs, p)?, uvarint(docs, p)?, uvarint(docs, p)?);
    // Ascending from 0 a step past 0 at a time, so no id is 0; `DocId::MAX`
    // is no write's either (`written_id`): taken, the store's next id was
    // one past it, which overflowed, where the walk the open goes on to
    // refuses the frame putting it.
    *id = id
        .checked_add(step)
        .filter(|&i| step > 0 && i != DocId::MAX && n <= u32::MAX as u64)?;
    let pos = (after(*end, *id, n) as i64)
        .checked_add(crate::codec::unzigzag(off))
        .filter(|&p| p > 0)? as u64;
    *end = pos.checked_add(n).filter(|&e| e <= len)?;
    Some((pos, n))
}

/// An image's index from `p` on, a document after another: the id index
/// it gives the record `len` bytes at `at`, and its last id.
#[cfg(not(target_arch = "wasm32"))]
#[deny(clippy::arithmetic_side_effects)]
fn adopt_in_turn(
    docs: &[u8],
    mut p: usize,
    count: u64,
    at: u64,
    len: u64,
) -> Option<(IdIndex, DocId)> {
    let mut fresh = IdIndex::default();
    // A frame is three bytes at the least: a count past that is not this
    // record's, and is not reserved for.
    fresh.reserve(count.min(len / 3) as usize);
    let (mut id, mut end) = (0, 0);
    for _ in 0..count {
        let (pos, n) = index_entry(docs, &mut p, &mut id, &mut end, len)?;
        // Within the record, which the file holds: `pos` is at most `len`.
        #[allow(clippy::arithmetic_side_effects)]
        let place = at + pos;
        fresh.push_above(id, Loc::mapped(place, n as u32));
    }
    (p == docs.len()).then_some((fresh, id))
}

/// Documents of an image's index an open reads at a time on a thread.
#[cfg(not(target_arch = "wasm32"))]
const INDEX_SHARE: usize = 16_384;

/// [`adopt_in_turn`] a share of [`INDEX_SHARE`] documents at a time by
/// whichever thread is free, each from where `ends` says the one before it
/// ended, into its own stretch of the dense array: `None` where the shares
/// do not read as `ends` says, or the ids would leave the dense array a
/// quarter empty or put one in the sparse map -- read in turn then, as
/// `insert` would place them. In turn a million documents took 4.8 ms.
// `set_len` over the slots every share wrote.
#[allow(unsafe_code)]
#[cfg(not(target_arch = "wasm32"))]
#[deny(clippy::arithmetic_side_effects)]
fn adopt_shares(
    docs: &[u8],
    from: usize,
    ends: &[u8],
    count: u64,
    at: u64,
    len: u64,
) -> Option<(IdIndex, DocId)> {
    let mut marks = vec![[from as u64, 0, 0]];
    for e in ends.as_chunks::<24>().0 {
        let (w, _) = e.as_chunks::<8>();
        marks.push([0, 1, 2].map(|i| u64::from_le_bytes(w[i])));
    }
    // `marks` holds the one it starts with.
    #[allow(clippy::arithmetic_side_effects)]
    let shares = marks.len() - 1;
    let [stop, top, _] = marks[shares];
    // `count` is held to a third of the documents' bytes before a quarter
    // is added to it.
    #[allow(clippy::arithmetic_side_effects)]
    if shares as u64 != count.div_ceil(INDEX_SHARE as u64)
        || count > docs.len() as u64 / 3
        || stop != docs.len() as u64
        || top > count + count / 4
        || marks
            .windows(2)
            .any(|w| w[1][0] <= w[0][0] || w[1][1] <= w[0][1])
    {
        return None;
    }
    let mut dense: Vec<Loc> = Vec::with_capacity(top as usize);
    let mut parts = Vec::with_capacity(shares);
    let mut rest = &mut dense.spare_capacity_mut()[..top as usize];
    for w in marks.windows(2) {
        // Each share's first id below the next one's, tested above.
        #[allow(clippy::arithmetic_side_effects)]
        let (part, after) = rest.split_at_mut((w[1][1] - w[0][1]) as usize);
        parts.push(Mutex::new(part));
        rest = after;
    }
    let threads = crate::threads();
    let mut states = vec![(); threads.min(shares)];
    let done = crate::vector::spread(shares, &mut states, |_, i| {
        let mut part = parts[i].lock().unwrap_or_else(|e| e.into_inner());
        // `i` is below `shares`, one less than the marks, and a share's
        // first document below `count`: `count.div_ceil(INDEX_SHARE)` shares.
        #[allow(clippy::arithmetic_side_effects)]
        let ([p, first, mut end], next) = (marks[i], marks[i + 1]);
        let (mut p, mut id, mut filled) = (p as usize, first, 0);
        #[allow(clippy::arithmetic_side_effects)]
        let docs_here = (count - (i * INDEX_SHARE) as u64).min(INDEX_SHARE as u64);
        for _ in 0..docs_here {
            let was = id;
            let (pos, n) = index_entry(docs, &mut p, &mut id, &mut end, len)?;
            // `index_entry` steps the id up, past `was` and the share's first.
            #[allow(clippy::arithmetic_side_effects)]
            if id - was > MAX_DENSE_GAP {
                return None;
            }
            #[allow(clippy::arithmetic_side_effects)]
            let slot = (id - first - 1) as usize;
            for gap in part.get_mut(filled..slot)? {
                gap.write(Loc::EMPTY);
            }
            // Within the record, which the file holds: `pos` is at most
            // `len`.
            #[allow(clippy::arithmetic_side_effects)]
            part.get_mut(slot)?.write(Loc::mapped(at + pos, n as u32));
            // Below the share's length: `get_mut` found it.
            #[allow(clippy::arithmetic_side_effects)]
            {
                filled = slot + 1;
            }
        }
        let whole = filled == part.len();
        (whole && [p as u64, id, end] == next).then_some(())
    });
    drop(parts);
    if done.len() != shares || done.contains(&None) {
        return None;
    }
    // SAFETY: every share wrote each of its slots -- its documents' and
    // the gaps between them -- or said it had not, which returned above.
    unsafe { dense.set_len(top as usize) };
    let fresh = IdIndex {
        dense,
        count: count as usize,
        ..IdIndex::default()
    };
    Some((fresh, top))
}

/// Document id -> location mapping.
///
/// Ids are produced consecutively by `allocate_id`, so a dense array is
/// enough in the overwhelming majority of cases: no hashing, a subtraction
/// and a compare. Ids supplied from outside that fall far beyond the range
/// land in the sparse map, so `put docs {id: 10_000_000, ...}` does not blow
/// up memory.
///
/// The array is a suffix of main's -- the array from id 1 to the highest
/// that the index held through 0.2.0 -- ending where main's ends, its first
/// id the floor ([`Self::cut`]): spanning id 1 to the highest, a collection
/// whose ids climb while its oldest rows go -- `@ttl` sessions, a queue, an
/// outbox -- held 12 bytes for every id it ever gave, 57 MB a day at 55 ids
/// a second for a few thousand live rows, until the process restarted. The
/// sparse map holds what main's holds. No write lowers the floor a step: an
/// id written below it goes to a map of its own (`under`) until a rebuild
/// ([`Self::rebuild`]) -- an open, a checkpoint, a compact -- lays the index
/// out as main's and cuts it again, or those ids cost more than the slots
/// the floor saved and it drops to 1 in one step ([`Self::dropped`]).
///
/// Invariant: every sparse id is past the end, and every id of `under`
/// below the floor. `get` looks only at the dense slot for an id in that
/// range, so a sparse entry the dense array grew over would vanish from
/// every lookup while `ids()` still listed it -- which is what happened
/// before [`IdIndex::insert`] moved them over.
struct IdIndex {
    /// `dense[i]` -> id `floor + i`
    dense: Vec<Loc>,
    /// The id of `dense[0]`: 1 until a cut raises it.
    floor: DocId,
    /// How many of the slots before `front_end` hold a location: once it
    /// reaches the array's first half, `half(len)`, none, and the empty run
    /// the array starts with is half of it or more -- a cut is due
    /// ([`Self::cut_due`]). Kept as writes into those slots land, and
    /// taken up to the first held slot when a cut is asked
    /// ([`Self::counted_empty`]), each slot looked at once between two
    /// cuts: a walk to the first held slot, asked after every delete of
    /// the first, walked the run behind it again each time a row written
    /// below it was deleted; the first half's middle slot looked at as
    /// each new row grew the array cost an open 11 instructions a row; and
    /// the first half counted whole after an open, 0.1 ms of a million
    /// rows' 1.07.
    front: usize,
    /// The end of the slots `front` counts, at most `half(len)`.
    front_end: usize,
    /// A `HashMap` rather than an ordered map: a `BTreeMap` here made the
    /// browser module 4.4 KB larger and its HNSW build 15% slower, the whole
    /// id index no longer inlining into the hot paths at `opt-level = "z"`.
    sparse: ById<Loc>,
    /// The sparse ids in order, from the first walk that reached them on
    /// ([`Order`]). Boxed: in line, a collection was larger.
    order: std::sync::OnceLock<Box<Order>>,
    /// The highest id main's array would reach, past which no id that a
    /// proportion kept out of this one lies ([`in_proportion`]): 0 until
    /// one is. The array takes back in what lies within it
    /// ([`Self::take_over`]), whatever rows deleted since leave between, as
    /// main's slots, there already, held it: with the gap asked alone, 18
    /// rows deleted just past the end left every row that came after in the
    /// map for good.
    reach: DocId,
    /// No sparse id is below this, so the dense array only has to look for
    /// ones to take over once it reaches it. A lower bound, not the minimum:
    /// a removal leaves it where it was, which costs at most one scan that
    /// finds nothing and sets it right.
    sparse_floor: DocId,
    /// The ids written below the floor, which every walk gives first: none
    /// but where a cut raised it. A map apart from the sparse one, so that
    /// its room is theirs alone: in the one map, 252 of them took a map of
    /// 649 far ids past its doubling, 2 048 buckets where main's held 1 024.
    /// Boxed while it holds one, none else: in line, its 48 bytes made a
    /// collection 488 bytes, and `Names::at` searched by a stride of 520,
    /// which LLVM multiplies by shifts and adds where it multiplied 440,
    /// three instructions a step: `http-put-keyed` 0.2% dearer than main.
    under: Option<Box<Under>>,
    count: usize,
    /// While the floor is above 1, the slots main's array has room for: its
    /// allocation, which grows as `Vec`'s does from the same writes
    /// ([`Self::grow`]). This array's room stays within main's past the
    /// floor, so the floor's slots are left for the ids of `under`
    /// ([`Self::over_floor`]): the index's bytes are at or under main's.
    /// Kept by this array's own growth: main's grows only where its end
    /// passes its room, and so past this array's room, which is asked
    /// first. At a floor of 1 the array is main's, room and all, and this
    /// is not read: the first cut takes it from the array.
    room: u64,
}

impl Default for IdIndex {
    /// Out of line, and the two maps of one hasher (`under` takes the
    /// sparse one's): one drawn for each, in each place an index is made,
    /// was 200 bytes there.
    #[inline(never)]
    fn default() -> Self {
        IdIndex {
            dense: Vec::new(),
            floor: 1,
            front: 0,
            front_end: 0,
            sparse: ById::default(),
            order: std::sync::OnceLock::new(),
            reach: 0,
            sparse_floor: 0,
            under: None,
            count: 0,
            room: 0,
        }
    }
}

/// The ids written below the floor ([`IdIndex::under`]): a map for their
/// lookups and a list of them for the walks, sorted once after each add,
/// at the first walk that reaches them, and kept until the next add; a
/// copy takes it as it stands. Sorted at every walk, they made each scan
/// pay for them again: a walk of 829 000 ids, 229 375 of them below a
/// floor of 600 001, took 8.2 ms where laid out from 1 it took 1.8, until
/// a rebuild or the drop. Adds and walks taking turns still sort them all
/// at each walk, about u^2 log u over u adds where main sorts nothing:
/// 4.6 ms a walk at the most the drop leaves below that floor, 114 688
/// ids. An ordered map in their place would pay a tree's code in every
/// binary for a path seldom taken (one for the sparse map made the
/// browser module 4.4 KB larger), and a lookup of one of them a walk down
/// the tree.
struct Under {
    map: ById<Loc>,
    /// The list, from the map, let go by an add alone. Its bytes stay
    /// within what the drop weighed against the floor's slots: it holds the
    /// ids the map held when it was sorted, never more than the map's
    /// buckets have room for, and the check at the map's last growth
    /// counted 20 bytes for each id those buckets have room for, their full
    /// capacity ([`IdIndex::over_floor`]). A delete since may leave a
    /// tombstone, which takes one off the map's `capacity()` and nothing
    /// off its buckets.
    sorted: std::sync::OnceLock<Sorted>,
}

/// [`Under`]'s ids ascending and each one's location beside it, read by a
/// walk in turn. The locations kept with the ids: looked up in the map, a
/// walk of 829 000 ids, 229 375 below the floor, took 6.4 ms where laid out
/// from 1 it took 1.8, a hash and a probe an id. A write over one of them
/// writes its location here too, and a delete empties it, the walk passing
/// over it: the list let go at each, the rest would be sorted again by the
/// scan after each of a queue's dead letters taken out.
#[derive(Clone)]
struct Sorted {
    ids: Box<[DocId]>,
    locs: Box<[Loc]>,
}

/// The ids of the sparse map ascending ([`IdIndex::order`]): made by the
/// first walk that reaches them, and kept through the writes after it. A
/// walk sorted them all before it gave the first, so a page of 20 of a
/// million rows a hundred ids apart took 5 to 9 ms, a queue's `set ...
/// limit 1` as long, and each scan of an app's snowflake ids: now 3 to 11
/// us, the first one apart. Ids come mostly in order, which an append
/// takes; one written or deleted among the others costs its place found and
/// a run moved, 0.07 us among 100 000, so the list is let go of once a
/// sixteenth of it has changed since a walk last read it: what a load in no
/// order paid by then is what sorting it again costs. The ids alone, a walk
/// looking each one's location up: kept beside them, every write over one
/// had them to find.
struct Order {
    ids: Bucket,
    /// The ids written or deleted among the others since a walk.
    idle: AtomicUsize,
}

impl Clone for Order {
    fn clone(&self) -> Self {
        Order {
            ids: self.ids.clone(),
            idle: AtomicUsize::new(0),
        }
    }
}

impl Under {
    /// The list, sorted now where an id was added since it last was:
    /// allocated to their number, as a walk's sort of them was, the ids
    /// sorted alone and their locations read after.
    fn sorted(&self) -> &Sorted {
        self.sorted.get_or_init(|| {
            let mut ids: Vec<DocId> = self.map.keys().copied().collect();
            ids.sort_unstable();
            let locs = ids.iter().map(|id| self.map[id]).collect();
            Sorted {
                ids: ids.into_boxed_slice(),
                locs,
            }
        })
    }

    /// `id`'s location in the list, where it is sorted: a write over the
    /// id, or `Loc::EMPTY` for its delete.
    fn noted(&mut self, id: DocId, loc: Loc) {
        if let Some(s) = self.sorted.get_mut() {
            let i = s.ids.partition_point(|&k| k < id);
            if let Some(l) = s.locs.get_mut(i).filter(|_| s.ids[i] == id) {
                *l = loc;
            }
        }
    }
}

impl Clone for Under {
    /// The map and the list as they stand: a pin's copy of the index
    /// (`Store::pinned`) and a compact's beside the database walk the list
    /// they were handed. Let go here, each long read a server pinned sorted
    /// the ids again in its copy, 8.2 ms of a walk whose read took 1.8. The
    /// copy's buckets are the map's and its list the list's length, so the
    /// copy is held to the bytes the index is.
    fn clone(&self) -> Self {
        Under {
            map: self.map.clone(),
            sorted: self.sorted.clone(),
        }
    }
}

impl Clone for IdIndex {
    /// A clone's array is allocated to its length, and so is main's, its
    /// room main's length: a room cloned as it was let the copy grow past
    /// main's.
    fn clone(&self) -> Self {
        IdIndex {
            dense: self.dense.clone(),
            sparse: self.sparse.clone(),
            order: self.order.clone(),
            under: self.under.clone(),
            room: self.floor - 1 + self.dense.len() as u64,
            ..*self
        }
    }
}

/// The largest gap still considered worth extending the dense array for.
const MAX_DENSE_GAP: u64 = 4096;

/// The slots a dense array may span an id it holds, once it spans more than
/// [`DENSE_FREE`]: at 12 bytes a slot, 768 bytes a row of the id index.
/// Under the gap alone a writer giving ids 4 096 apart had 48 KB of it a
/// row -- a `put` of 20 000 rows, 400 KB of JSON, was a gigabyte, and the
/// process gone.
const DENSE_A_ROW: u64 = 64;

/// The slots a dense array spans whatever it holds, 3 MB of the id index:
/// a small collection's ids lie as far apart as the gap lets them.
const DENSE_FREE: u64 = 1 << 18;

/// Whether an array that holds `held` ids may leave slots empty to reach
/// slot `at`: past it, an id goes into the map beside the array. Never asked
/// of the slot after the last, a new row's, which leaves none empty.
#[inline]
fn in_proportion(at: u64, held: usize) -> bool {
    at < DENSE_FREE || at / DENSE_A_ROW <= held as u64
}

/// The fewest slots of an array a cut is made of. A cut gives back 64
/// slots at least, 768 bytes, where an id written back below the floor
/// costs a map entry -- 116 bytes the map's first -- and a small table's
/// lowest ids are the ones written again: cut at two slots, a collection
/// of two rows whose first is deleted and put again kept it in the map.
const CUT_FROM: usize = 128;

/// The slots of an array of `len` that its first half is, the middle one
/// of an odd length among them: the empty run it starts with is half of it
/// or more once these hold nothing.
#[inline(always)]
fn half(len: usize) -> usize {
    len - len / 2
}

/// The bytes a map of the id index, or of a [`DocMap`], allocates for its
/// `capacity`: its buckets as hashbrown sizes them, a `(DocId, V)` and a
/// control byte each, and a group of control bytes past them.
fn map_bytes<V>(capacity: usize) -> usize {
    let buckets = match capacity {
        0 => return 0,
        1..=3 => 4,
        4..=7 => 8,
        c => (c * 8 / 7).next_power_of_two(),
    };
    buckets * (std::mem::size_of::<(DocId, V)>() + 1) + 16
}

/// What a load takes to make a graph's `map` of nodes again, beside the map
/// itself: its own size, the smaller ones it doubles through left in pieces
/// behind it. Less 16 bytes for each place no id is in: else a delete, which
/// gives none of a map back, made room for no write in a memory full of vectors
/// (`Database::lists_again`). The rows' own maps are counted whole
/// ([`Store::listed`]).
#[cfg(all(target_arch = "wasm32", feature = "statements"))]
fn map_again<V>(map: &ById<V>) -> usize {
    let bytes = map_bytes::<V>(map.capacity());
    let places = bytes / (std::mem::size_of::<(DocId, V)>() + 1) * 7 / 8;
    bytes - places.saturating_sub(map.len()) * 16
}

/// Room in `map` for `n` ids more, and for a sixty-fourth of those it holds
/// besides: hashbrown makes room before it looks, so a full map doubles at a
/// write over an id it holds; and rows deleted and put back, a statement
/// refused, take up to 0.7% of a map more places than they left free, its
/// tombstones none. `false` where a Durable Object's memory has none
/// (`engine/room.rs`), nothing grown.
///
/// `opens`: nor where an opening could not double it so, with everything stored
/// beside it and the smaller maps it doubled through in pieces behind it, which
/// come to its own size again (`Database::lists_again`). Asked here: granted
/// and refused as the block landed, the map had doubled, and every write after
/// it was refused too, whatever was deleted.
#[cfg(all(target_arch = "wasm32", feature = "statements"))]
#[inline(never)]
fn apart_holds<V>(map: &mut ById<V>, n: usize, opens: bool) -> bool {
    let (len, room) = (map.len(), map.capacity());
    let more = n + 1 + len / 64;
    if n == 0 || room - len >= more {
        return true;
    }
    let [now, then] = [room, (room + 1).max(len + more)].map(map_bytes::<V>);
    // What the landing block asks past the engine's own ask (`TO_OPEN`).
    let opened = !opens || crate::engine::spares(2 * then - now + (2 << 20));
    opened && map.try_reserve(more).is_ok()
}

#[cfg(all(target_arch = "wasm32", feature = "statements"))]
impl IdIndex {
    /// Room in the maps beside the array for those of `ids`, each written in
    /// turn, that it does not take ([`Self::insert`]), asked before the first
    /// is written. Ids a writer gives far apart, a random number's or a
    /// clock's, all go there, 25 bytes a bucket: doubled unasked, the map
    /// stopped a module of 64 MiB at 458 000 rows.
    fn room_for(&mut self, ids: impl Iterator<Item = DocId>) -> bool {
        let (mut len, mut below, mut past) = (self.dense.len() as u64, 0, 0);
        for id in ids {
            let at = id.wrapping_sub(self.floor);
            if at < len {
                continue;
            }
            if id < self.floor {
                below += 1;
                continue;
            }
            // As `insert` takes it, but where ids of the map lie below it: it
            // may go to them, or they to the array.
            let near = at - len < MAX_DENSE_GAP && (at == len || in_proportion(at, self.count));
            if near {
                len = at + 1;
            }
            let waits = at >= DENSE_FREE && !self.sparse.is_empty() && self.sparse_floor <= id;
            past += usize::from((!near || waits) && !self.sparse.contains_key(&id));
        }
        let under = self.under.as_mut();
        apart_holds(&mut self.sparse, past, true)
            && under.is_none_or(|u| apart_holds(&mut u.map, below, true))
    }
}

impl IdIndex {
    /// Allocated bytes. Approximate for `HashMap`: hashbrown also keeps one
    /// control byte per bucket.
    fn bytes(&self) -> usize {
        use std::mem::size_of;
        let (under, sorted) = self.under.as_ref().map_or((0, 0), |u| {
            (u.map.capacity(), u.sorted.get().map_or(0, |s| s.ids.len()))
        });
        let order = self.order.get().map_or(0, |o| o.ids.len());
        self.dense.capacity() * size_of::<Loc>()
            + (self.sparse.capacity() + under) * (size_of::<DocId>() + size_of::<Loc>() + 1)
            + sorted * (size_of::<DocId>() + size_of::<Loc>())
            + order * size_of::<DocId>()
    }

    /// The slot of `id`, where the array holds one: one subtraction and a
    /// compare. On the `u64` side: on WASM32 `usize` is 32 bits and
    /// `id as usize` truncates silently -- an id like 2^52 (the browser
    /// client's optimistic rows sit in exactly that range) wrapped to zero
    /// and went to `dense[0 - 1]`. An id below the floor wraps past every
    /// slot, as 0 does.
    #[inline(always)]
    fn slot(&self, id: DocId) -> Option<usize> {
        let at = id.wrapping_sub(self.floor);
        (at < self.dense.len() as u64).then_some(at as usize)
    }

    #[inline]
    fn get(&self, id: DocId) -> Option<Loc> {
        self.get_ref(id).copied()
    }

    /// [`Self::get`] by reference: a dense slot's and a map's location
    /// alike are one pointer, which the caller reads once. A `Loc` handed
    /// back by value out of line came back through memory, and every
    /// caller merged the dense slot's into it there, before the payload's
    /// read: 3 instructions a row of `Store::read_fields`, `core-group`
    /// 0.3% dearer than main.
    #[inline(always)]
    fn get_ref(&self, id: DocId) -> Option<&Loc> {
        if let Some(i) = self.slot(id) {
            let l = &self.dense[i];
            return (!l.is_empty()).then_some(l);
        }
        // Past the end and no map holding an id: a new row's id, asked
        // before each insert, which a call cost 21 instructions.
        if self.sparse.is_empty() && self.under.is_none() {
            return None;
        }
        self.get_apart(id)
    }

    /// [`Self::get`] of an id outside the array: in `under` below the
    /// floor, the sparse map past the end. Out of line, as
    /// [`Self::remove_apart`]: a map's probe in each of the many places a
    /// lookup is inlined, for one map or the other, grew the shell's code
    /// by more than the floor's own.
    #[inline(never)]
    fn get_apart(&self, id: DocId) -> Option<&Loc> {
        let map = match id < self.floor {
            true => &self.under.as_deref()?.map,
            false => &self.sparse,
        };
        map.get(&id)
    }

    /// `loc` into slot `i`, the first half's count kept, and what the slot
    /// held handed back.
    #[inline(always)]
    fn put_slot(&mut self, i: usize, loc: Loc) -> Option<Loc> {
        let front = i < self.front_end;
        let old = std::mem::replace(&mut self.dense[i], loc);
        if old.is_empty() {
            self.count += 1;
            self.front += front as usize;
            return None;
        }
        Some(old)
    }

    /// `id` pointed at `loc`, and where it pointed before handed back: a
    /// write's and an open's frame count the version it leaves dead from
    /// it, where each asked [`Self::get`] first -- a lookup in line before
    /// the call, which the floor made 2 instructions a row dearer than
    /// main's, one map more to ask past the end: `file-open` 0.13% over
    /// main. Never inlined, as main's, at 2 KB, never was: at half that
    /// size it went into a compact's and an open's loops, 1.4 KB more of
    /// the shell's code each.
    #[inline(never)]
    fn insert(&mut self, id: DocId, loc: Loc) -> Option<Loc> {
        let (at, len) = (id.wrapping_sub(self.floor), self.dense.len() as u64);
        if at < len {
            let i = at as usize;
            let old = std::mem::replace(&mut self.dense[i], loc);
            if old.is_empty() {
                self.count += 1;
                self.front += (i < self.front_end) as usize;
                return None;
            }
            return Some(old);
        }
        // Past the end within the gap. Below the floor `at` wraps, which
        // is asked first: an array ending within the gap of 2^64 -- laid
        // out from an id a file or a primary's frame holds there -- took an
        // id below its floor past its end, at `floor + at`, a wrap of its
        // own (a panic where overflows are checked).
        if id >= self.floor
            && at - len < MAX_DENSE_GAP
            && (at == len || in_proportion(at, self.count))
        {
            // Keep the invariant: the sparse ids the array now covers move
            // into it ([`Self::grow_over`]). Past the slots it spans
            // whatever it holds, `id` goes to them instead, until the map
            // doubles: those waiting for their proportion were looked
            // through at each write of a load in no order that fell just
            // past the end, 0.5 us a row of one.
            if self.sparse_floor <= id {
                if at < DENSE_FREE {
                    return self.grow_over(id, loc);
                }
                if self.waits(id) {
                    return self.apart(id, loc);
                }
            }
            // The slot just grown, past those `front` counts; apart where
            // the browser module's memory has no room to grow the array
            // ([`doubled_or_short`]).
            let to = at as usize + 1;
            if to > self.dense.capacity() && !self.grow(to) {
                return self.apart(id, loc);
            }
            self.dense.resize(to, Loc::EMPTY);
            self.dense[to - 1] = loc;
            self.count += 1;
            return None;
        }
        self.apart(id, loc)
    }

    /// Whether a sparse id lies at or below `id`, their floor set right
    /// first where the id at it is gone: left low by a delete, every new
    /// row past it went into the map, which may be empty and have room for
    /// a hundred thousand before it doubles.
    #[cold]
    #[inline(never)]
    fn waits(&mut self, id: DocId) -> bool {
        if !self.sparse.contains_key(&self.sparse_floor) {
            self.sparse_floor = self.order().ids.first().unwrap_or(DocId::MAX);
        }
        self.sparse_floor <= id
    }

    /// [`Self::insert`] of an id below the floor or past the gap from the
    /// end: into `under` below, the floor dropped once those cost more
    /// than it saves -- asked at a write over one of them too, as hashbrown
    /// makes room before it looks and grows a full map for it; into the
    /// sparse map past. Out of line, as [`Self::get_apart`].
    #[inline(never)]
    fn apart(&mut self, id: DocId, loc: Loc) -> Option<Loc> {
        if id < self.floor {
            let keys = &self.sparse;
            let under = self.under.get_or_insert_with(|| {
                Box::new(Under {
                    map: ById::with_hasher(keys.hasher().clone()),
                    sorted: std::sync::OnceLock::new(),
                })
            });
            let old = under.map.insert(id, loc);
            match old {
                // A new id, which the walks' list does not hold.
                None => {
                    under.sorted.take();
                    self.count += 1;
                }
                Some(_) => under.noted(id, loc),
            }
            if self.over_floor() {
                self.dropped();
            }
            return old;
        }
        if self.sparse.is_empty() || id < self.sparse_floor {
            self.sparse_floor = id;
        }
        let full = self.sparse.len() == self.sparse.capacity();
        let old = self.sparse.insert(id, loc);
        if old.is_some() {
            return old;
        }
        self.count += 1;
        self.ordered(id, true);
        let end = self.floor + self.dense.len() as u64 - 1;
        // Main's array would go on to it.
        let reach = self.reach.max(end);
        if id > reach && id - reach <= MAX_DENSE_GAP {
            self.reach = id;
        }
        // The rows since may have put a stretch of ids that was out of
        // proportion back in it: looked at as the map doubles, whose ids
        // pay for the look, and only where one lies within main's reach, or
        // the gap, that the proportion may have kept out. Else the rows a
        // collection gained after such a stretch stayed in the map for
        // good.
        let first = self.sparse_floor;
        if full
            && first - self.floor >= DENSE_FREE
            && (first <= self.reach || first - end <= MAX_DENSE_GAP)
            && in_proportion(first - self.floor, self.count)
        {
            self.take_over(end);
        }
        None
    }

    /// [`Self::insert`] past the end within the gap where a sparse id may
    /// lie at or below `id`: the array grown to it and the sparse entries
    /// it now covers moved in -- and with them every one it can reach
    /// under the same gap rule, growing further to do so; `id` itself
    /// among them where this writes over it. Moving them does not change
    /// the count. Every id in reach is taken in one pass, from the ids in
    /// order: taking only those at or below `id` meant one scan of the
    /// whole map per insert while the array grew through the run.
    #[inline(never)]
    fn grow_over(&mut self, id: DocId, loc: Loc) -> Option<Loc> {
        if !self.take_over(id) {
            return self.apart(id, loc);
        }
        self.put_slot((id - self.floor) as usize, loc)
    }

    /// The array grown to `id`, or left as it is where `id` is its last,
    /// and on over the sparse ids it can reach under the gap, or within
    /// main's reach, and in proportion ([`in_proportion`]), each it covers
    /// moved in: never past main's array. `false` where the browser
    /// module's memory has no room for it.
    fn take_over(&mut self, id: DocId) -> bool {
        let floor = self.floor;
        let (mut end, mut left) = (id, DocId::MAX);
        let mut taken = Vec::new();
        for k in self.order().ids.iter() {
            let near = k - end.min(k) <= MAX_DENSE_GAP || k <= self.reach;
            if k > end && !(near && in_proportion(k - floor, self.count)) {
                left = k;
                break;
            }
            end = end.max(k);
            taken.push(k);
        }
        // To `id`, then to the last id taken over: main's two steps, so
        // that the room grows as main's does. Where the browser module's
        // memory has no room for either, the array is left as it was and
        // `id` goes apart with the ids it would have taken over.
        let had = self.dense.len();
        for to in [id, end] {
            let to = (to + 1 - floor) as usize;
            if to > self.dense.len() {
                if to > self.dense.capacity() && !self.grow(to) {
                    self.dense.truncate(had);
                    return false;
                }
                self.dense.resize(to, Loc::EMPTY);
            }
        }
        // Each past the end the array had, so past those `front` counts.
        for k in taken {
            if let Some(l) = self.sparse.remove(&k) {
                self.dense[(k - floor) as usize] = l;
                self.ordered(k, false);
            }
        }
        self.sparse_floor = left;
        true
    }

    /// The array's allocation grown to hold `to` slots. At a floor of 1 the
    /// array is main's and grows as `Vec` grows it. Above it, main's room
    /// grows as `Vec`'s does where main's end passes it -- twice the room
    /// or the length asked, 4 at least -- and this array's as `Vec`'s does
    /// from its own room, but never past main's beyond the floor: grown
    /// from where a relay or a cut left it, an array of 1 000 slots after a
    /// drop doubled to 2 000 where main's 1 024 held the row, 24 000 bytes
    /// against 12 288. Out of line: the next id's insert asks only the
    /// compare `Vec` would.
    ///
    /// `false` where the browser module's memory has no room to grow it,
    /// nothing grown ([`doubled_or_short`]); natively `true`.
    #[cold]
    #[inline(never)]
    fn grow(&mut self, to: usize) -> bool {
        #[cfg(test)]
        if tests::NO_ROOM.with(std::cell::Cell::get) {
            return false;
        }
        let len = self.dense.len();
        let below = self.floor - 1;
        if below == 0 {
            #[cfg(target_arch = "wasm32")]
            {
                let want = (2 * self.dense.capacity()).max(to).max(4);
                return doubled_or_short(&mut self.dense, want - len);
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                self.dense.reserve(to - len);
                return true;
            }
        }
        let mains = below + to as u64;
        let room = match mains > self.room {
            true => mains.max(2 * self.room).max(4),
            false => self.room,
        };
        let cap = self.dense.capacity() as u64;
        let want = (2 * cap).max(to as u64).max(4).min(room - below);
        #[cfg(target_arch = "wasm32")]
        if !doubled_or_short(&mut self.dense, want as usize - len) {
            return false;
        }
        #[cfg(not(target_arch = "wasm32"))]
        self.dense.reserve_exact(want as usize - len);
        self.room = room;
        true
    }

    fn remove(&mut self, id: DocId) -> Option<Loc> {
        if let Some(i) = self.slot(id) {
            let front = i < self.front_end;
            let slot = &mut self.dense[i];
            if slot.is_empty() {
                return None;
            }
            let old = std::mem::replace(slot, Loc::EMPTY);
            self.count -= 1;
            self.front -= front as usize;
            return Some(old);
        }
        self.remove_apart(id)
    }

    /// [`Self::remove`] of an id outside the array, `under` let go once it
    /// holds none: a lookup of an id past the end asks no map while both
    /// are empty ([`Self::get_ref`]).
    #[inline(never)]
    fn remove_apart(&mut self, id: DocId) -> Option<Loc> {
        let old = match id < self.floor {
            true => {
                // The walks' list kept, the id emptied in it.
                let under = self.under.as_mut()?;
                let old = under.map.remove(&id);
                if old.is_some() {
                    under.noted(id, Loc::EMPTY);
                }
                if under.map.is_empty() {
                    self.under = None;
                }
                old
            }
            false => {
                let old = self.sparse.remove(&id);
                if old.is_some() {
                    self.ordered(id, false);
                }
                old
            }
        };
        self.count -= old.is_some() as usize;
        old
    }

    /// The sparse ids in order, put in it now where no walk left them so.
    #[inline(never)]
    fn order(&self) -> &Order {
        let o = self.order.get_or_init(|| {
            // In a page's module, room for the ids that come after:
            // [`Self::ordered`] never grows the list there.
            let more = match cfg!(all(target_arch = "wasm32", not(feature = "statements"))) {
                true => self.sparse.len() / 16 + 16,
                false => 0,
            };
            let idle = AtomicUsize::new(0);
            #[cfg(all(target_arch = "wasm32", feature = "statements"))]
            if let Some(ids) = self.in_pieces() {
                return Box::new(Order { ids, idle });
            }
            let mut ids = Vec::with_capacity(self.sparse.len() + more);
            ids.extend(self.sparse.keys().copied());
            ids.sort_unstable();
            let ids = Bucket::of(ids);
            Box::new(Order { ids, idle })
        });
        // Asked before it is written: walks on every core read it.
        if o.idle.load(Relaxed) != 0 {
            o.idle.store(0, Relaxed);
        }
        o
    }

    /// The sparse ids in order, put into their runs one at a time, where a
    /// Durable Object's memory has no room for a list of them all to sort: the
    /// read that walks them was given the last of it for its own, and `get t
    /// count` stopped a module full of 451 000 rows. Refused at what it asks
    /// for next, the reserve given up here.
    #[cfg(all(target_arch = "wasm32", feature = "statements"))]
    #[inline(never)]
    fn in_pieces(&self) -> Option<Bucket> {
        let mut list: Vec<DocId> = Vec::new();
        let held = list.try_reserve_exact(self.sparse.len()).is_ok();
        // Looked at, or the compiler makes none.
        std::hint::black_box(&list);
        drop(list);
        if held && !crate::engine::short() {
            return None;
        }
        let mut ids = Bucket::default();
        for &id in self.sparse.keys() {
            ids.add(id);
        }
        Some(ids)
    }

    /// `id` put among the sparse ids in order, or taken out, where a walk
    /// left them so ([`Order`]).
    #[inline(never)]
    fn ordered(&mut self, id: DocId, added: bool) {
        let Some(o) = self.order.get_mut() else {
            return;
        };
        let last = added && o.ids.last().is_none_or(|l| l < id);
        let idle = o.idle.get_mut();
        *idle += !last as usize;
        // A page's module has one list, all of it after `id` moved: a few
        // moves are its sort. And past its room, grown by doubling, the
        // module would trap where it has none.
        #[cfg(all(target_arch = "wasm32", not(feature = "statements")))]
        let keep = *idle <= (o.ids.len() / 16).min(16) && !(added && o.ids.full());
        #[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
        let keep = *idle <= o.ids.len() / 16;
        match (keep, added) {
            (false, _) => drop(self.order.take()),
            (true, true) => drop(o.ids.add(id)),
            (true, false) => drop(o.ids.remove(id)),
        }
    }

    /// Whether the array's first half holds nothing -- the empty run it
    /// starts with half of it or more -- in an array of [`CUT_FROM`] slots
    /// or more, and the next new id past the floor: what [`Self::cut`]
    /// cuts. A slot `front` counts held, and no more need be: counted to
    /// the first half each time, a block of one new row paid 18
    /// instructions a row for it. Else `front` is taken on to the first
    /// held slot, each slot looked at once between two cuts.
    #[inline]
    fn cut_due(&mut self, next_id: DocId) -> bool {
        self.front == 0
            && self.dense.len() >= CUT_FROM
            && self.floor < next_id
            && self.counted_empty()
    }

    /// `front`, which counts none held, taken on to the first held slot
    /// of the first half: whether there is none. The slots before
    /// `front_end` hold nothing, so the look starts there, and stops at
    /// the first it finds: counted to the end of the first half, an open
    /// of a million rows, all held, paid 0.1 ms for it at the first write.
    /// Out of line, as seldom asked: in line, a write's own code grew past
    /// where the compiler kept the collection's lookup in it.
    #[cold]
    #[inline(never)]
    fn counted_empty(&mut self) -> bool {
        let to = half(self.dense.len());
        let from = self.front_end.min(to);
        match self.dense[from..to].iter().position(|l| !l.is_empty()) {
            Some(p) => (self.front, self.front_end) = (1, from + p + 1),
            None => self.front_end = to,
        }
        self.front == 0
    }

    /// Cuts the empty run the array starts with, [`Self::cut_due`] asked
    /// first: the floor raised to the first id it holds, the rest of it
    /// moved down. Each slot is cut once, and no more are moved than are
    /// cut. Never past `next_id`, the next new id, which a block put back
    /// lowers below the ids its writes grew the array to: those slots are
    /// the next new rows'. Only where no write of an open block is in the
    /// store -- a block's first write to it (`Store::cut_ids_before`) -- so
    /// that a block put back points no id below the floor: its deletes are
    /// back before a cut sees them.
    ///
    /// The allocation is kept where it lies within main's past the new
    /// floor -- a queue's, room for twice its rows: shrunk at each cut, an
    /// array grown again past where the floor started doubled from less
    /// than main's had -- and laid again in main's room past the floor
    /// where it does not, so that the floor's slots are left for the ids
    /// written below it. Room of more than eight times what is left, which
    /// no queue's doubling leaves and a drop's array from 1 does
    /// ([`Self::dropped`]), is given back: kept, a queue cut after a drop
    /// held main's array until a rebuild.
    #[cold]
    #[inline(never)]
    fn cut(&mut self, next_id: DocId) {
        let (len, k, cap) = (self.dense.len(), self.lead(next_id), self.dense.capacity());
        if self.floor == 1 {
            self.room = cap as u64;
        }
        let rest = len - k;
        let mains = (self.room - (self.floor - 1) - k as u64) as usize;
        let keep = match cap.min(mains) {
            c if c > 8 * rest.max(CUT_FROM) => rest,
            c => c,
        };
        match keep == cap {
            true => {
                self.dense.drain(..k);
                self.floor += k as u64;
            }
            false => self.relay(0, k, keep),
        }
        self.uncounted();
    }

    /// The slots a cut drops, [`Self::cut_due`] asked first: the empty run
    /// the array starts with, up to the first held slot past its first
    /// half, which holds none, and never past `next_id`.
    fn lead(&self, next_id: DocId) -> usize {
        let (len, from) = (self.dense.len(), half(self.dense.len()));
        let first = match self.dense[from..].iter().position(|l| !l.is_empty()) {
            Some(p) => from + p,
            None => len,
        };
        (first as u64).min(next_id - self.floor) as usize
    }

    /// The array laid again in an allocation of `room` slots: `down` empty
    /// slots before it, its first `cut` slots dropped, the floor moved to
    /// match. The drop, a rebuild and a cut leaving main's room past the
    /// floor or room of eight times its length each lay it so, in one
    /// copy.
    fn relay(&mut self, down: usize, cut: usize, room: usize) {
        let mut fresh = Vec::with_capacity(room);
        fresh.resize(down, Loc::EMPTY);
        fresh.extend_from_slice(&self.dense[cut..]);
        self.dense = fresh;
        self.floor = self.floor + cut as u64 - down as u64;
    }

    /// Whether the ids below the floor cost more than the slots the floor
    /// saves: their box, their map's buckets, as many as its capacity takes
    /// ([`map_bytes`]), and the walks' list of them, an id and its location
    /// for each id the map has room for, past 12 bytes for each id below
    /// the floor.
    /// This array's room is main's less those slots at most
    /// ([`Self::grow`], [`Self::cut`]), so the index holds no more than
    /// main's while it holds them. The capacity is the buckets' whole
    /// where the map grows, the only write that adds to its bytes, which
    /// asks this at once: that check bounds the bytes until the next
    /// growth. A delete since may leave a tombstone, which hashbrown counts
    /// out of the capacity but not out of the buckets, and the list holds
    /// no more ids than those buckets have room for. The list is sorted at
    /// a walk, a read, so it is counted before it is there, at its most.
    /// The map and the list hold about 49 to 97 bytes an id -- 25 a bucket,
    /// 8/7 to 16/7 buckets an id, and the list's 20 for each id the
    /// buckets have room for, one to two an id -- so the floor drops once
    /// an eighth to a quarter of its ids are written below it; counted by
    /// the ids alone, a map half full and the rest tombstones could double
    /// past the slots.
    #[inline]
    fn over_floor(&self) -> bool {
        use std::mem::size_of;
        let room = self.under.as_ref().map_or(0, |u| u.map.capacity());
        let list = size_of::<DocId>() + size_of::<Loc>();
        let bytes = size_of::<Under>() + map_bytes::<Loc>(room) + room * list;
        bytes.div_ceil(size_of::<Loc>()) as u64 > self.floor - 1
    }

    /// The floor dropped to 1 in one step and every id below it put in:
    /// main's array, its room main's, from where the index grows as main's
    /// does. A write's alone, once the ids below the floor cost more than
    /// the slots it saved ([`Self::over_floor`]): F/8 to F/4 writes below
    /// a floor F, whatever the array's length, so a floor cut early and
    /// held by a live row lets 15 writes below 101 copy ten million slots,
    /// 11 ms, the old array held beside main's room meanwhile. Its copy is
    /// paid for as `Vec`'s doubling is, by the writes since the cut before
    /// it, and one at most a cut: the floor is above 1 only after a cut,
    /// which left it at half of main's array then at least, so the writes
    /// below it pay for those slots, and each slot the array gained since
    /// was a new row of main's too. Dropped to the lowest id below it
    /// instead, the next writes below dropped it again, each copying the
    /// array, as many times as an eighth fits into the floor. No write lowers
    /// the floor a step at a time: #696's layout did, and its reviews each
    /// found an order of writes that walked or copied the array again for
    /// it.
    #[cold]
    #[inline(never)]
    fn dropped(&mut self) {
        self.lower(1);
        self.uncounted();
    }

    /// The array laid out from `low`, at or below the lowest id of
    /// `under`, to the same end, and every id of `under` put in: from 1 in
    /// main's room, main's array whole, else in an allocation of its
    /// length. The map is let go.
    fn lower(&mut self, low: DocId) {
        let (down, len) = ((self.floor - low) as usize, self.dense.len());
        let room = match low {
            1 => self.room as usize,
            _ => down + len,
        };
        self.relay(down, 0, room);
        if let Some(under) = self.under.take() {
            for (&k, &l) in under.map.iter() {
                self.dense[(k - low) as usize] = l;
            }
        }
    }

    /// `front` begun again, counting nothing: the array laid out anew, its
    /// first half looked at when a cut is next asked, up to the first held
    /// slot ([`Self::counted_empty`]).
    fn uncounted(&mut self) {
        (self.front, self.front_end) = (0, 0);
    }

    /// The array laid out as main's would be -- from 1 -- and cut as a
    /// running cut cuts it, where main's first half holds no id: every id
    /// below the floor taken back in, the floor where that cut puts it
    /// (1 where none is due), never past `next_id`. An open, a checkpoint
    /// and a compact ask it, outside any block: never a write, which would
    /// lower the floor under a queue each time a row is written below it.
    /// With no id below the floor it is never lowered, and laid again only
    /// where it is raised, in an allocation of the array's length: an
    /// array whose first id was deleted is not copied for that slot, as a
    /// million rows' open was in 0.58 ms more than main's, and a floor
    /// raised to 2 by it was dropped to 1 by one write below it, the array
    /// copied again. Taken in from the floor down while each was within
    /// the gap of the one above, the ids below it left a floor of 2 the
    /// same way.
    #[inline(never)]
    fn rebuild(&mut self, next_id: DocId) {
        let len = self.dense.len();
        let mains = self.floor - 1 + len as u64;
        // Main's first half, ids 1 to `half`: the array's slots in it.
        let half = mains - mains / 2;
        let front = (half + 1).saturating_sub(self.floor).min(len as u64) as usize;
        let low = self
            .under
            .as_ref()
            .and_then(|u| u.map.keys().min().copied());
        let first = match low {
            Some(low) => low,
            None if self.dense[..front].iter().any(|l| !l.is_empty()) => return,
            None => {
                let p = self.dense[front..].iter().position(|l| !l.is_empty());
                self.floor + (front + p.unwrap_or(len - front)) as u64
            }
        };
        let to = match mains >= CUT_FROM as u64 && first > half {
            true => first.min(next_id).max(1),
            false => 1,
        };
        match low {
            // Left below the floor where the array would span ids out of
            // proportion to those it holds: a queue whose ids had climbed
            // to 10^9, one old row written again, was 12 GB at its next
            // checkpoint or compact.
            Some(_) if !in_proportion(self.floor - to + len as u64, self.count) => return,
            Some(_) => self.lower(to),
            None if to > self.floor => {
                if self.floor == 1 {
                    self.room = self.dense.capacity() as u64;
                }
                let k = (to - self.floor) as usize;
                self.relay(0, k, len - k);
            }
            None => return,
        }
        self.uncounted();
    }

    #[inline]
    fn contains(&self, id: DocId) -> bool {
        self.get(id).is_some()
    }

    /// How many ids lie below the floor, and their map's room.
    #[cfg(test)]
    fn below(&self) -> (usize, usize) {
        self.under
            .as_ref()
            .map_or((0, 0), |u| (u.map.len(), u.map.capacity()))
    }

    fn len(&self) -> usize {
        self.count
    }

    fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Room for `n` more slots, as `Vec::reserve` makes it: a fresh
    /// index's, before the ids of a compact's copy go in.
    fn reserve(&mut self, n: usize) {
        let to = self.dense.len() + n;
        if to > self.dense.capacity() {
            // Short of room in the browser module, each id grows it again
            // as it goes in, or goes apart.
            let _ = self.grow(to);
        }
    }

    /// [`Self::insert`] of an id above every one the index holds -- an
    /// image's index read in order: the next id pushed onto the dense
    /// array, with no slot to ask first, and any other inserted. An open's
    /// alone, whose fresh index's floor is 1.
    #[cfg(not(target_arch = "wasm32"))]
    #[inline(always)]
    fn push_above(&mut self, id: DocId, loc: Loc) {
        if id == self.dense.len() as u64 + 1 && self.sparse.is_empty() {
            self.dense.push(loc);
            self.count += 1;
        } else {
            self.insert(id, loc);
        }
    }

    /// Returns the ids in ascending order.
    fn ids(&self) -> Vec<DocId> {
        let mut out: Vec<DocId> = Vec::with_capacity(self.count);
        out.extend(self.iter());
        out
    }

    /// The ids in ascending order, lazily: [`Self::walk`]'s.
    #[inline]
    fn iter(&self) -> impl Iterator<Item = DocId> + '_ {
        self.walk(0).map(|(id, _)| id)
    }

    /// [`Self::iter`] from `from` on. Only a native scan starts from an id
    /// (`Expr::conjunct_id_floor`).
    #[inline]
    fn iter_from(&self, from: DocId) -> impl Iterator<Item = DocId> + '_ {
        self.walk(from).map(|(id, _)| id)
    }

    /// The ids from `from` on and their locations, ascending: the ids
    /// below the floor, the dense part from `from`'s slot, sorted by
    /// position, then the sparse ids past it (see the invariant). The ids
    /// below the floor come from their list, sorted once after each add
    /// ([`Under::sorted`]), from `from`'s place in it, found by halving, and
    /// so do the sparse ids, usually none ([`Self::order`]). One
    /// constructor out of line, and one `next` for every
    /// walk: where ids are below the floor, the walk's own loop is handed
    /// the dense slots once it has given them ([`Walk::next`]). Given by
    /// the sparse part after them, out of line a slot at a time, a walk of
    /// a million ids took 2.58 ms where it takes 2.20.
    #[inline(never)]
    fn walk(&self, from: DocId) -> Walk<'_> {
        let (mut at, mut below) = (0, 0);
        if let Some(under) = self.under.as_deref().filter(|_| from < self.floor) {
            let ids = &under.sorted().ids;
            (at, below) = (ids.partition_point(|&k| k < from), ids.len());
        }
        let ids = match self.sparse.is_empty() {
            true => Ids::NONE,
            false => self.order().ids.iter_from(from),
        };
        let skip = from.saturating_sub(self.floor).min(self.dense.len() as u64) as usize;
        let (dense, id) = (self.dense[skip..].iter(), self.floor + skip as u64);
        let (dense, id, after, after_id) = match below - at {
            0 => (dense, id, [].iter(), 0),
            _ => ([].iter(), 0, dense, id),
        };
        Walk {
            dense,
            id,
            apart: Apart {
                index: self,
                ids,
                at,
                below,
                dense: after,
                id: after_id,
            },
        }
    }

    /// Replaces every location with `f`'s, visiting the ids in `iter`'s
    /// order. An id is below the floor only where taking it into the array
    /// would leave that out of proportion: both callers, a checkpoint's
    /// (`Store::relocate_image`) and a compact's (`Store::relocate_live`),
    /// lay the index out first (`Store::rebuild_ids`).
    fn relocate(&mut self, mut f: impl FnMut(DocId, Loc) -> Loc) {
        let floor = self.floor;
        // Each map's part in line: `f` handed to a function of their own
        // lived in memory through the slots' loop, 4 instructions a row of
        // a compact.
        if let Some(under) = &mut self.under {
            under.sorted.take();
            for id in ascending(&under.map) {
                if let Some(l) = under.map.get_mut(&id) {
                    *l = f(id, *l);
                }
            }
        }
        for (i, l) in self.dense.iter_mut().enumerate() {
            if !l.is_empty() {
                *l = f(floor + i as u64, *l);
            }
        }
        for id in ascending(&self.sparse) {
            if let Some(l) = self.sparse.get_mut(&id) {
                *l = f(id, *l);
            }
        }
    }
}

/// The ids a map holds, in order.
#[inline(never)]
fn ascending(map: &ById<Loc>) -> Vec<DocId> {
    let mut ids: Vec<DocId> = map.keys().copied().collect();
    ids.sort_unstable();
    ids
}

/// [`IdIndex::walk`]: the dense slots that hold a location, then the
/// sparse ids, each id with its location. A `next` walks the dense slots
/// and nothing else while they last, and the sparse ids are asked for out
/// of line ([`Apart::next`]). The location comes with the id, so a walk
/// that reads it -- a compact's, an image's -- does not look the id up
/// again: `live_len` (asked twice), `image_index` and `write_live` each
/// asked `get` of every id `iter` gave, 64 instructions a row of the perf
/// gate's `file-compact` as CI counts it (x86_64 musl): 36 of them
/// `live_len`'s, 12 `image_index`'s and 16 `write_live`'s.
struct Walk<'a> {
    /// The dense slots not walked yet.
    dense: std::slice::Iter<'a, Loc>,
    /// The id of the next of them.
    id: DocId,
    apart: Apart<'a>,
}

/// The sparse ids a [`Walk`] gives once its dense slots are done -- and,
/// where ids are below the floor, those first, then the dense slots.
struct Apart<'a> {
    /// The index, whose maps and list hold the ids: one reference for all,
    /// so that the walk is the size it was before `under`, which a
    /// reference more made a walk of the ids an instruction an id dearer.
    index: &'a IdIndex,
    /// The ids of the sparse map the walk has not given yet, ascending.
    ids: Ids<'a>,
    /// The next to give: its place in the list of the ids below the floor
    /// (`under`'s [`Sorted`]) while under `below`, then `below` more than
    /// the sparse ids given.
    at: usize,
    /// The list's length: the ids below the floor, given before `dense`.
    below: usize,
    /// The dense slots, where ids below the floor come before them, until
    /// the walk takes them for its own loop; else none.
    dense: std::slice::Iter<'a, Loc>,
    /// The id of the first of them.
    id: DocId,
}

impl<'a> Apart<'a> {
    /// The next sparse id and its location. Each sparse id is a key of its
    /// map, which the walk borrows, so none goes missing; an id below the
    /// floor deleted since its list was sorted, its location emptied there,
    /// is passed over, and where
    /// the last of them was, the dense slots are given from here until the
    /// first held one, which hands the rest to the walk's loop
    /// ([`Walk::next`]). The location by
    /// reference: the pair comes back in registers, where a `Loc` by value
    /// came back through memory and a caller's loop stored each dense
    /// slot's there too, to give both from one place -- `file-compact` 7.10%
    /// under main where it is 8.27% (x86_64 musl, as CI counts it), 6.24%
    /// where it is 7.40% (aarch64). Handed the walk's parts by value rather
    /// than `&mut self`, the dense slots stayed in registers, and x86_64's
    /// loops paid for them in spills: 6.59%.
    #[inline(never)]
    fn next(&mut self) -> Option<(DocId, &'a Loc)> {
        while self.at < self.below {
            let (at, list) = (self.at, self.index.under.as_deref()?.sorted.get()?);
            self.at += 1;
            if !list.locs[at].is_empty() {
                return Some((list.ids[at], &list.locs[at]));
            }
        }
        for l in self.dense.by_ref() {
            let id = self.id;
            self.id += 1;
            if !l.is_empty() {
                return Some((id, l));
            }
        }
        let id = self.ids.next()?;
        self.at += 1;
        Some((id, self.index.sparse.get(&id)?))
    }
}

impl Iterator for Walk<'_> {
    type Item = (DocId, Loc);

    #[inline]
    fn next(&mut self) -> Option<(DocId, Loc)> {
        for &l in self.dense.by_ref() {
            let id = self.id;
            self.id += 1;
            if !l.is_empty() {
                return Some((id, l));
            }
        }
        let (id, l) = self.apart.next()?;
        // The last id below the floor given, or the first dense slot after
        // the deleted ones its list ends with: the dense slots, which come
        // next, are the loop's above, a slot at a time in line.
        if self.apart.at == self.apart.below {
            self.dense = std::mem::take(&mut self.apart.dense);
            self.id = self.apart.id;
        }
        Some((id, *l))
    }
}

/// Document id -> a number above zero, for the indexes that keep one a
/// document: the text index's lengths and the vector index's nodes, held
/// one up. Dense where the ids are and sparse where they are not, as
/// [`IdIndex`] is, under the same gap: a `HashMap` lookup was the largest
/// cost of a BM25 merge, and filling one with 100 000 nodes 2.1 of a 16.7
/// ms open. A sparse number the dense array grows over stays in the map --
/// read there while its slot is empty, moved into the slot when its id is
/// written again -- rather than be taken over as the id index takes its
/// locations: that was 1 KB of the browser module.
///
/// Its array has a floor, as the id index's has
/// (docs/design/storage.md#the-documents-maps): a suffix of main's -- the
/// array from id 1 that 0.2.0 kept, a slot for every id a collection whose
/// ids climb ever gave -- ending where it ends, or past [`DENSE_FREE`]
/// slots within it, the ids out of proportion in the sparse map
/// (docs/design/storage.md#ids-far-apart), from a floor a cut raises
/// once its first half holds no number ([`Self::cut_before`]), never past
/// the next new id, and never inside a block: the engine asks at a block's
/// first write to the collection, and a replica's first frame for it since
/// its records landed (`Collection::cut_doc_maps`), so that a block put
/// back writes no number below it. An id written below it -- one from
/// outside, or a graph's node linked after the cut -- waits in `under`
/// until that map costs more than the floor's slots, and then the floor
/// drops to 1 in one step, main's array in main's room ([`Self::dropped`]).
/// The sparse map is main's within those slots, the ids it holds and its
/// room: every insert and delete reaches it as main's did. Its bytes are at
/// or under main's for every order of writes, but past those slots for the
/// map's own (`store::doc_floor_tests`).
///
/// Simpler than the id index's floor where its owners let it be: nothing
/// walks it, so the ids below the floor need no sorted list; and nothing
/// lays it out again -- each index that keeps one is built again from the
/// documents or the graph's record at an open, and a compact keeps it or
/// builds its graph anew -- so the ids below the floor wait for the drop or
/// that build, and no rebuild of its own lowers the floor.
#[derive(Debug)]
#[cfg_attr(not(any(feature = "text", feature = "vector")), allow(dead_code))]
pub(crate) struct DocMap {
    /// `dense[i]` -> id `floor + i`; 0 is none.
    dense: Vec<u32>,
    /// The id of `dense[0]`: 1 until a cut raises it.
    floor: DocId,
    /// How many of the slots before `front_end` hold a number: once none,
    /// the first half is looked at on to the first held slot when a cut is
    /// asked ([`Self::counted_empty`]), each slot once between two cuts,
    /// as the id index's `front` is.
    front: usize,
    /// The end of the slots `front` counts, at most `half(len)`.
    front_end: usize,
    sparse: ById<u32>,
    /// The highest id main's array would reach, as [`IdIndex`]'s: what the
    /// array takes back in lies within it ([`Self::take_over`]).
    #[cfg(not(target_arch = "wasm32"))]
    reach: DocId,
    /// The ids written below the floor, in a map apart from the sparse one
    /// so that its room is theirs: in the sparse map they would grow it
    /// past main's doubling. `None` while it holds none, so that a lookup
    /// past the end asks no map ([`Self::get`]). In line, not boxed as the
    /// id index's is: a `DocMap` lies in its index, never in an array a
    /// search steps through, and the box's bytes would count against the
    /// floor's slots.
    under: Option<ById<u32>>,
    count: usize,
    /// While the floor is above 1, the slots main's array has room for: its
    /// allocation, which grows as `Vec`'s does from the same writes
    /// ([`Self::grow`]). This array's room stays within main's past the
    /// floor, so the floor's slots are left for the ids of `under`
    /// ([`Self::over_floor`]). At a floor of 1 the array is main's, room
    /// and all, and this is not read: the first cut takes it from the
    /// array.
    room: u64,
}

impl Default for DocMap {
    fn default() -> Self {
        DocMap {
            dense: Vec::new(),
            floor: 1,
            front: 0,
            front_end: 0,
            sparse: ById::default(),
            #[cfg(not(target_arch = "wasm32"))]
            reach: 0,
            under: None,
            count: 0,
            room: 0,
        }
    }
}

#[cfg_attr(not(any(feature = "text", feature = "vector")), allow(dead_code))]
impl DocMap {
    /// The slot of `id`, where the array holds one: one subtraction and a
    /// compare, on the `u64` side, as [`IdIndex::slot`]. An id below the
    /// floor wraps past every slot, as 0 does.
    #[inline(always)]
    fn slot(&self, id: DocId) -> Option<usize> {
        let at = id.wrapping_sub(self.floor);
        (at < self.dense.len() as u64).then_some(at as usize)
    }

    /// The number under `id`, 0 for none.
    #[inline]
    pub fn get(&self, id: DocId) -> u32 {
        match self.slot(id) {
            Some(i) => {
                let n = self.dense[i];
                if n != 0 || self.sparse.is_empty() {
                    return n;
                }
            }
            None if self.sparse.is_empty() && self.under.is_none() => return 0,
            None => {}
        }
        self.get_apart(id)
    }

    /// The greatest number held and how many hold it: a text index looking
    /// for its longest document (`TextIndex::longest`). Two passes over the
    /// array, each many numbers at a time, where one that kept both took
    /// eleven instructions a document.
    #[cfg(feature = "text")]
    pub fn greatest(&self) -> (u32, u64) {
        let under = self.under.iter().flat_map(|u| u.values());
        let all = self.dense.iter().chain(self.sparse.values()).chain(under);
        match all.clone().fold(0, |most, &n| most.max(n)) {
            // The array's 0 is an id it holds nothing for.
            0 => (0, 0),
            most => (most, all.filter(|n| **n == most).count() as u64),
        }
    }

    /// [`Self::get`] where a map may hold `id`: `under` below the floor,
    /// then the sparse map, as main read its slot and then the map. Out of
    /// line, so that the many places a lookup is inlined carry one call.
    #[inline(never)]
    fn get_apart(&self, id: DocId) -> u32 {
        if let Some(&n) = self.below(id).and_then(|u| u.get(&id)) {
            return n;
        }
        self.sparse.get(&id).copied().unwrap_or(0)
    }

    /// `under`, where `id` lies below the floor: 0 is none's, as main's
    /// array never held it.
    #[inline]
    fn below(&self, id: DocId) -> Option<&ById<u32>> {
        match id != 0 && id < self.floor {
            true => self.under.as_ref(),
            false => None,
        }
    }

    /// Puts `n`, above zero, under `id`, handing back the number it had.
    pub fn insert(&mut self, id: DocId, n: u32) -> Option<u32> {
        let (at, len) = (id.wrapping_sub(self.floor), self.dense.len() as u64);
        // In the array, or past its end within main's gap -- `id - main's
        // length <= MAX_DENSE_GAP` -- below the floor `at` wraps, asked
        // first: one write into a slot for both, as main's had.
        let old = 'old: {
            if at < len
                || (id >= self.floor
                    && at - len < MAX_DENSE_GAP
                    && (at == len || in_proportion(at, self.count)))
            {
                let i = at as usize;
                if i >= self.dense.len() {
                    // Apart where the browser module's memory has no room
                    // to grow the array to the slot ([`doubled_or_short`]):
                    // asked only once it must grow, as main's array was.
                    if i >= self.dense.capacity() && !self.grow(i + 1) {
                        break 'old self.put_apart(id, n);
                    }
                    self.dense.resize(i + 1, 0);
                }
                break 'old match std::mem::replace(&mut self.dense[i], n) {
                    0 => {
                        self.front += (i < self.front_end) as usize;
                        self.take_sparse(id)
                    }
                    old => old,
                };
            }
            self.put_apart(id, n)
        };
        if old != 0 {
            return Some(old);
        }
        self.count += 1;
        None
    }

    /// [`Self::insert`] of an id outside the array: below the floor into
    /// `under` -- the floor dropped once it costs more than the slots the
    /// floor saves, asked at a write over one of them too, as hashbrown
    /// makes room before it looks -- else, past the gap or 0, into the
    /// sparse map. Out of line, as [`Self::get_apart`].
    #[inline(never)]
    fn put_apart(&mut self, id: DocId, n: u32) -> u32 {
        if id == 0 || id >= self.floor {
            #[cfg(not(target_arch = "wasm32"))]
            let full = self.sparse.len() == self.sparse.capacity();
            let old = self.sparse.insert(id, n).unwrap_or(0);
            #[cfg(not(target_arch = "wasm32"))]
            if old == 0 {
                let reach = self.reach.max(self.last());
                if id > reach && id - reach <= MAX_DENSE_GAP {
                    self.reach = id;
                }
                if full {
                    self.take_over();
                }
            }
            return old;
        }
        let keys = &self.sparse;
        let under = self
            .under
            .get_or_insert_with(|| ById::with_hasher(keys.hasher().clone()));
        let old = match under.insert(id, n) {
            Some(old) => old,
            None => self.take_sparse(id),
        };
        if self.over_floor() {
            self.dropped();
        }
        old
    }

    /// The array grown over the sparse numbers past its end that only its
    /// proportion kept out of it ([`in_proportion`]) and no longer does,
    /// each moved in: asked as the map doubles, as [`IdIndex::apart`] asks
    /// it. Native alone: the browser module's stay in the map, a lookup
    /// slower.
    #[cfg(not(target_arch = "wasm32"))]
    #[inline(never)]
    fn take_over(&mut self) {
        let last = self.last();
        let near = |k: DocId, end: DocId| {
            (k - end <= MAX_DENSE_GAP || k <= self.reach)
                && in_proportion(k - self.floor, self.count + 1)
        };
        let past = || self.sparse.keys().copied().filter(|&k| k > last);
        let kept_out = |k: DocId| k - self.floor >= DENSE_FREE && near(k, last);
        if !past().min().is_some_and(kept_out) {
            return;
        }
        let mut keys: Vec<DocId> = past().collect();
        keys.sort_unstable();
        let mut end = last;
        for &k in &keys {
            if !near(k, end) {
                break;
            }
            end = k;
        }
        let to = (end + 1 - self.floor) as usize;
        if to > self.dense.capacity() && !self.grow(to) {
            return;
        }
        self.dense.resize(to, 0);
        for k in keys.into_iter().take_while(|&k| k <= end) {
            self.dense[(k - self.floor) as usize] = self.take_sparse(k);
        }
    }

    /// The id of the array's last slot.
    #[cfg(not(target_arch = "wasm32"))]
    #[inline]
    fn last(&self) -> DocId {
        self.floor + self.dense.len() as u64 - 1
    }

    pub fn remove(&mut self, id: DocId) -> Option<u32> {
        let old = match self.slot(id) {
            Some(i) => match std::mem::replace(&mut self.dense[i], 0) {
                0 => self.take_sparse(id),
                old => {
                    self.front -= (i < self.front_end) as usize;
                    old
                }
            },
            None => self.remove_apart(id),
        };
        if old == 0 {
            return None;
        }
        self.count -= 1;
        Some(old)
    }

    /// [`Self::remove`] of an id outside the array: `under`'s below the
    /// floor, let go once it holds none, else the sparse map's.
    #[inline(never)]
    fn remove_apart(&mut self, id: DocId) -> u32 {
        if id != 0 && id < self.floor {
            if let Some(under) = self.under.as_mut() {
                if let Some(old) = under.remove(&id) {
                    if under.is_empty() {
                        self.under = None;
                    }
                    return old;
                }
            }
        }
        self.take_sparse(id)
    }

    /// The sparse number under `id`, taken out; 0 for none.
    fn take_sparse(&mut self, id: DocId) -> u32 {
        match self.sparse.is_empty() {
            true => 0,
            false => self.sparse.remove(&id).unwrap_or(0),
        }
    }

    /// The array's allocation grown to hold `to` slots, as
    /// [`IdIndex::grow`]: at a floor of 1 as `Vec` grows it, above it
    /// main's room grown as `Vec`'s would be from the same writes -- twice
    /// the room or the length asked, 4 at least -- and this array's as
    /// `Vec`'s from its own room, but never past main's beyond the floor.
    ///
    /// `false` where the browser module's memory has no room to grow it,
    /// nothing grown ([`doubled_or_short`]); natively `true`.
    #[cold]
    #[inline(never)]
    fn grow(&mut self, to: usize) -> bool {
        #[cfg(test)]
        if tests::NO_ROOM.with(std::cell::Cell::get) {
            return false;
        }
        let len = self.dense.len();
        let below = self.floor - 1;
        if below == 0 {
            #[cfg(target_arch = "wasm32")]
            {
                let want = (2 * self.dense.capacity()).max(to).max(4);
                return doubled_or_short(&mut self.dense, want - len);
            }
            #[cfg(not(target_arch = "wasm32"))]
            {
                self.dense.reserve(to - len);
                return true;
            }
        }
        let mains = below + to as u64;
        let room = match mains > self.room {
            true => mains.max(2 * self.room).max(4),
            false => self.room,
        };
        let cap = self.dense.capacity() as u64;
        let want = (2 * cap).max(to as u64).max(4).min(room - below);
        #[cfg(target_arch = "wasm32")]
        if !doubled_or_short(&mut self.dense, want as usize - len) {
            return false;
        }
        #[cfg(not(target_arch = "wasm32"))]
        self.dense.reserve_exact(want as usize - len);
        self.room = room;
        true
    }

    /// Cuts the empty run the array starts with where its first half holds
    /// no number -- in an array of [`CUT_FROM`] slots or more, the next new
    /// id past the floor -- as [`IdIndex::cut`] cuts the id index's: the
    /// floor raised to the first id it holds past that half, never past
    /// `next_id`. Asked where no write that may yet be put back is in the
    /// index: a block's first write to its collection, a replica's first
    /// frame for it since its records landed (`Collection::cut_doc_maps`).
    /// A slot `front` counts held, and no more need be, so a block pays a
    /// compare for it.
    #[inline]
    pub fn cut_before(&mut self, next_id: DocId) {
        if self.front == 0
            && self.dense.len() >= CUT_FROM
            && self.floor < next_id
            && self.counted_empty()
        {
            self.cut(next_id);
        }
    }

    /// `front`, which counts none held, taken on to the first held slot of
    /// the first half: whether there is none ([`IdIndex::counted_empty`]).
    #[cold]
    #[inline(never)]
    fn counted_empty(&mut self) -> bool {
        let to = half(self.dense.len());
        let from = self.front_end.min(to);
        match self.dense[from..to].iter().position(|&n| n != 0) {
            Some(p) => (self.front, self.front_end) = (1, from + p + 1),
            None => self.front_end = to,
        }
        self.front == 0
    }

    /// The cut [`Self::cut_before`] found due: the empty run the array
    /// starts with dropped up to its first held slot past the first half,
    /// never past `next_id`, the rest moved down within the allocation
    /// where that lies within main's room past the new floor and is no
    /// more than eight times what is left, else laid again in an
    /// allocation of its length -- as [`IdIndex::cut`].
    #[cold]
    #[inline(never)]
    fn cut(&mut self, next_id: DocId) {
        let (len, cap) = (self.dense.len(), self.dense.capacity());
        let first = match self.dense[half(len)..].iter().position(|&n| n != 0) {
            Some(p) => half(len) + p,
            None => len,
        };
        let k = (first as u64).min(next_id - self.floor) as usize;
        if self.floor == 1 {
            self.room = cap as u64;
        }
        let rest = len - k;
        let mains = (self.room - (self.floor - 1) - k as u64) as usize;
        let keep = match cap.min(mains) {
            c if c > 8 * rest.max(CUT_FROM) => rest,
            c => c,
        };
        match keep == cap {
            true => {
                self.dense.drain(..k);
                self.floor += k as u64;
            }
            false => self.relay(0, k, keep),
        }
        (self.front, self.front_end) = (0, 0);
    }

    /// The array laid again in an allocation of `room` slots: `down` empty
    /// slots before it, its first `cut` slots dropped, the floor moved to
    /// match ([`IdIndex::relay`]).
    fn relay(&mut self, down: usize, cut: usize, room: usize) {
        let mut fresh = Vec::with_capacity(room);
        fresh.resize(down, 0);
        fresh.extend_from_slice(&self.dense[cut..]);
        self.dense = fresh;
        self.floor = self.floor + cut as u64 - down as u64;
    }

    /// Whether the ids below the floor cost more than the slots the floor
    /// saves: their map's buckets, as many as its capacity takes
    /// ([`map_bytes`]), past 4 bytes for each id below the floor.
    /// Asked at every write below it, so at the map's growth, the only
    /// write that adds to its bytes, where its capacity is its buckets'
    /// whole: a delete since may leave a tombstone, which hashbrown counts
    /// out of the capacity and not out of the buckets, but the check at its
    /// growth still holds their bytes. The map holds about 19 to 39 bytes an
    /// id, 17 a bucket at 8/7 to 16/7 buckets an id, so the floor drops once
    /// a tenth to a fifth of its ids are written below it.
    #[inline]
    fn over_floor(&self) -> bool {
        use std::mem::size_of;
        let room = self.under.as_ref().map_or(0, |u| u.capacity());
        map_bytes::<u32>(room).div_ceil(size_of::<u32>()) as u64 > self.floor - 1
    }

    /// The floor dropped to 1 in one step and every id below it put in:
    /// main's array in main's room, from where it grows as main's does
    /// ([`IdIndex::dropped`]). A write's alone, once the ids below the
    /// floor cost more than the slots it saved: a tenth to a fifth of the
    /// floor's ids written below it pay for the copy, as the writes since a
    /// `Vec`'s last doubling pay for its next, and one at most a cut, the
    /// floor above 1 only after one.
    #[cold]
    #[inline(never)]
    fn dropped(&mut self) {
        self.relay((self.floor - 1) as usize, 0, self.room as usize);
        if let Some(under) = self.under.take() {
            for (&k, &n) in under.iter() {
                self.dense[(k - 1) as usize] = n;
            }
        }
        (self.front, self.front_end) = (0, 0);
    }

    #[cfg_attr(not(feature = "text"), allow(dead_code))]
    pub fn len(&self) -> usize {
        self.count
    }

    #[cfg_attr(not(feature = "text"), allow(dead_code))]
    pub fn clear(&mut self) {
        *self = DocMap::default();
    }

    /// Room for `n` more slots, as `Vec::reserve` makes it
    /// ([`IdIndex::reserve`]).
    #[cfg_attr(not(feature = "vector"), allow(dead_code))]
    pub fn reserve(&mut self, n: usize) {
        let to = self.dense.len() + n;
        if to > self.dense.capacity() {
            // As [`IdIndex::reserve`].
            let _ = self.grow(to);
        }
    }

    /// [`Self::reserve`] in the browser module, asked of its memory:
    /// `false` where it has no room for the slots, nothing grown, the
    /// restore or the `put` that asks refused rather than the module
    /// trapped. Grown as `reserve` grows it, a graph's map restored whole --
    /// a slot a node -- was past the 4 MiB reserve from about a million
    /// nodes, and `Vec::reserve_exact` trapped once the doubling had given
    /// the reserve up.
    #[cfg(target_arch = "wasm32")]
    #[cfg_attr(not(feature = "vector"), allow(dead_code))]
    pub fn try_reserve(&mut self, n: usize) -> bool {
        let to = self.dense.len().saturating_add(n);
        to <= self.dense.capacity() || self.grow(to)
    }

    /// Room for `n` ids more in each map that holds some, as the id index asks
    /// it ([`IdIndex::room_for`]), whose ids these are. An opening makes no
    /// text's.
    #[cfg(all(target_arch = "wasm32", feature = "statements"))]
    pub fn room_apart(&mut self, n: usize) -> bool {
        let mut maps = std::iter::once(&mut self.sparse).chain(&mut self.under);
        maps.all(|m| m.is_empty() || apart_holds(m, n, false))
    }

    /// What a load takes to make its maps again, of ids far apart
    /// ([`map_again`]).
    #[cfg(all(target_arch = "wasm32", feature = "statements"))]
    pub fn apart(&self) -> usize {
        let maps = std::iter::once(&self.sparse).chain(&self.under);
        maps.map(map_again).sum()
    }

    /// Allocated bytes, approximate for the `HashMap`s as [`IdIndex::bytes`].
    pub fn bytes(&self) -> usize {
        let under = self.under.as_ref().map_or(0, |u| u.capacity());
        self.dense.capacity() * 4
            + (self.sparse.capacity() + under) * (std::mem::size_of::<DocId>() + 4 + 1)
    }

    /// The array allocated to its length, as main's: its room main's
    /// length past the floor.
    #[cfg_attr(not(feature = "text"), allow(dead_code))]
    pub fn shrink_to_fit(&mut self) {
        self.room = self.floor - 1 + self.dense.len() as u64;
        self.dense.shrink_to_fit();
        self.sparse.shrink_to_fit();
    }

    /// The floor, and how many ids lie below it.
    #[cfg(test)]
    pub(crate) fn floor(&self) -> (DocId, usize) {
        (self.floor, self.under.as_ref().map_or(0, |u| u.len()))
    }

    /// Every id and its number: the array's, then `under`'s and the
    /// sparse map's, each id once -- an id a slot holds is in no map.
    #[cfg(test)]
    pub(crate) fn entries(&self) -> Vec<(DocId, u32)> {
        let dense = (self.dense.iter().enumerate())
            .filter(|(_, &n)| n != 0)
            .map(|(i, &n)| (self.floor + i as u64, n));
        let maps = self.under.iter().flat_map(|u| u.iter()).chain(&self.sparse);
        let mut all: Vec<_> = dense.chain(maps.map(|(&k, &n)| (k, n))).collect();
        all.sort_unstable();
        all
    }
}

/// Two maps holding the same numbers under the same ids, however each was
/// laid out: a graph restored from its record against the one written.
#[cfg(test)]
impl PartialEq for DocMap {
    fn eq(&self, other: &DocMap) -> bool {
        self.count == other.count && self.entries() == other.entries()
    }
}

#[derive(Default, Clone)]
pub struct Segment {
    pub data: SegmentBytes,
    pub sealed: bool,
}

/// A segment's bytes: shared on native targets, so that a store cloned for
/// a rewrite beside the database (`compact` on a server) shares its sealed
/// segments rather than copying them -- a gigabyte written since the open
/// was a gigabyte copied under the read lock. The open one is copied the
/// first time it is written to while a clone holds it. In the browser an
/// image being taken holds them the same way ([`crate::engine::Kept`]),
/// rather than a copy of every one.
pub type SegmentBytes = std::sync::Arc<Vec<u8>>;

/// Whether a frame may put document `id`, refused where frames are read --
/// an open's replay, a replica's apply -- as damage, or a primary's record
/// no write made, where it is an id no write gives: 0, which `allocate_id`
/// starts past and a put naming is given another, or `DocId::MAX`, past
/// which `next_id` has nowhere to go. Taken, 0 went into the id index's
/// sparse map, and the dense array growing over it indexed slot -1, a
/// panic; `DocId::MAX` set `next_id` to 0 -- the id the next write was
/// given -- wrapping (the fuzzer's `image` target found both).
#[inline]
pub(crate) fn written_id(id: DocId) -> Result<()> {
    match id {
        0 | DocId::MAX => Err(unwritten_id(id)),
        _ => Ok(()),
    }
}

#[cold]
#[inline(never)]
fn unwritten_id(id: DocId) -> Error {
    Error::Corrupt(format!("a frame puts document {id}, an id no write gives"))
}

/// The bytes a document's payload holds at most: a [`Loc`] keeps its
/// length in a `u32`. Every release from 0.1.0 through 0.2.0 kept a longer
/// one's length cut to its low 32 bits (`Store::append`, later
/// `land_frame`), and an open read the frame's length again and cut it so
/// too: the row read back short, or not at all. A document of two
/// `vector<1000000000>` fields reaches it natively, as a `set` copying a
/// large text into many fields does, and an import of SQLite rows holding
/// several large values.
pub const MAX_PAYLOAD: usize = u32::MAX as usize;

/// [`MAX_PAYLOAD`], or what a test's thread holds payloads to instead
/// ([`PAYLOAD_MOST`]): a document of 4 GiB is more than a test's machine
/// holds twice over.
#[cfg(all(not(test), not(target_arch = "wasm32")))]
#[inline(always)]
pub(crate) fn payload_most() -> usize {
    MAX_PAYLOAD
}

#[cfg(all(test, not(target_arch = "wasm32")))]
pub(crate) fn payload_most() -> usize {
    PAYLOAD_MOST.with(std::cell::Cell::get)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
thread_local! {
    /// The bytes a test's thread holds a payload to ([`payload_most`]).
    pub(crate) static PAYLOAD_MOST: std::cell::Cell<usize> = const { std::cell::Cell::new(MAX_PAYLOAD) };
}

/// Whether a write's encoded document fits a frame ([`MAX_PAYLOAD`]):
/// asked where a `put`, a `set` and an upsert encode the document, before
/// the row written over leaves its indexes, so a refusal changes nothing
/// and the block is put back whole. A query error, as every limit is. A
/// 32-bit build has none: its `Vec` stops at `isize::MAX`, 2 GiB.
#[cfg(target_pointer_width = "64")]
#[inline(always)]
pub fn payload_fits(len: usize) -> Result<()> {
    match len > payload_most() {
        true => Err(payload_past(len)),
        false => Ok(()),
    }
}

#[cfg(target_pointer_width = "64")]
#[cold]
#[inline(never)]
fn payload_past(len: usize) -> Error {
    Error::Query(format!(
        "a document is at most {} bytes encoded, a u32's length, not {len}",
        payload_most()
    ))
}

/// Whether a frame read -- an open's replay, a replica's apply -- puts a
/// payload a write could have written ([`payload_fits`]): longer is damage,
/// or a primary's record no write made.
#[cfg(target_pointer_width = "64")]
#[inline(always)]
pub(crate) fn frame_fits(len: usize) -> Result<()> {
    match len > payload_most() {
        true => Err(frame_past(len)),
        false => Ok(()),
    }
}

/// Whether the frames of a record's body `bytes` put payloads a write could
/// have written ([`frame_fits`]), read before any of them lands. Asked only
/// of a body longer than a payload may be: a frame is held to what is left
/// of its body, so a shorter body's all fit. One compare a record, where
/// one a frame would be 100 000 instructions more an open of 100 000 rows.
/// A frame that does not read is left to the walk, which refuses it.
#[cfg(target_pointer_width = "64")]
#[cold]
#[inline(never)]
#[deny(clippy::arithmetic_side_effects)]
pub(crate) fn frames_fit(bytes: &[u8]) -> Result<()> {
    let mut pos = 0;
    while pos < bytes.len() {
        let op = bytes[pos];
        // Past the byte just read: at most the slice's length.
        #[allow(clippy::arithmetic_side_effects)]
        {
            pos += 1;
        }
        let (Ok(_), Ok(len)) = (get_uvarint(bytes, &mut pos), get_uvarint(bytes, &mut pos)) else {
            return Ok(());
        };
        let len = len as usize;
        // `pos` is at most the slice's length.
        #[allow(clippy::arithmetic_side_effects)]
        if len > bytes.len() - pos {
            return Ok(());
        }
        if op == OP_PUT {
            frame_fits(len)?;
        }
        // Held to what is left, just above.
        #[allow(clippy::arithmetic_side_effects)]
        {
            pos += len;
        }
    }
    Ok(())
}

#[cfg(target_pointer_width = "64")]
#[cold]
#[inline(never)]
fn frame_past(len: usize) -> Error {
    Error::Corrupt(format!(
        "a frame puts a payload of {len} bytes, past the {} a write takes",
        payload_most()
    ))
}

/// A frame running past the end of the data record holding it, refused as
/// a replica's apply refuses one. A record reaches a replay whole by its
/// length, and past the durable point by its sum: a crash's torn tail is
/// the record the open's walk cuts (`Database::load`), never a frame inside
/// one. Stopped there as at a torn tail -- what this replay did before
/// records had lengths -- the frames after it vanished with no word, and
/// the open went on as if the file held no more of them.
#[cold]
#[inline(never)]
fn cut_frame() -> Error {
    Error::Corrupt("a write record cut short".into())
}

/// A frame whose op is neither [`OP_PUT`] nor [`OP_DEL`], by its byte and
/// the frame's place in the file, as an unknown record kind is refused:
/// a later version's op, or damage below the durable point, which a load
/// reads unchecked. Taken as a frame that changed nothing, as every
/// release through 0.2.0 took it, the version before it was counted dead
/// while the index still pointed at it, the frame counted live, and the
/// next compact dropped it with no word.
#[cold]
#[inline(never)]
fn unknown_op(op: u8, at: u64) -> Error {
    Error::Corrupt(format!("unknown write op {op} at {at}"))
}

/// The segment's bytes to append to.
#[inline]
fn grow(b: &mut SegmentBytes) -> &mut Vec<u8> {
    std::sync::Arc::make_mut(b)
}

/// An array of the browser module grown by `more` slots, as it doubles, or
/// `false`, nothing grown and the module short (`engine/room.rs`), where its
/// memory has no room for that: the caller keeps the id apart, in the map
/// its ids past the array go to, or refuses what asked, and the write goes
/// on to where it is refused. Doubled past the memory it trapped. Grown
/// instead by the slots the write needed, `reserve_exact` copied the whole
/// array into the 4 MiB reserve the failed doubling gave up: past it -- an
/// id index of half a million ids, a documents' map of a million -- it
/// trapped there, and short of it the reserve went to the array, the next
/// call's first allocation past the few KiB left trapping instead (2^19
/// rows under 64 MiB, `web/fennec.test.js`). Every write that needs it to
/// grow is refused until the memory has room to double it.
#[cfg(target_arch = "wasm32")]
#[cold]
#[inline(never)]
fn doubled_or_short<T>(v: &mut Vec<T>, more: usize) -> bool {
    if v.try_reserve_exact(more).is_err() {
        crate::engine::set_short(true);
        return false;
    }
    true
}

/// Where a store stood before a block of writes, for [`Store::rewind`] to
/// take it back there.
#[derive(Clone, Copy)]
pub struct Mark {
    segments: usize,
    /// The last segment's length, and whether it was sealed: a block that
    /// filled it sealed it and opened another.
    len: usize,
    sealed: bool,
    /// The stretches of the mapped file the store read from: a block that
    /// spilled into the file took its frames in from there
    /// ([`Store::hand_over`]), and put back, it lets them go.
    stretches: usize,
    next_id: DocId,
    dead_bytes: usize,
    total_bytes: usize,
}

impl Mark {
    /// The next new id where the store stood: what a cut of the
    /// documents' maps never passes (`DocMap::cut_before`).
    pub fn next_id(&self) -> DocId {
        self.next_id
    }

    /// Where the store stood before a block that has since spilled its
    /// frames into the file, which the store took them in from with the
    /// records before them: the first `stretches` stretches, and nothing in
    /// memory.
    pub fn spilled(self, stretches: usize) -> Mark {
        Mark {
            segments: 1,
            len: 0,
            sealed: false,
            stretches,
            ..self
        }
    }
}

/// Where the frames a store held in memory went when it took them in from
/// the file ([`Store::hand_over`]): a place in the segments it let go of,
/// by where its segment started in them all, moved into the run that held
/// it. What a block that spilled remembers of where a document was before
/// it wrote one, to point it back there.
#[cfg(not(target_arch = "wasm32"))]
pub struct Moved {
    starts: Vec<u64>,
    runs: Vec<(u64, u64)>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Moved {
    /// `l`'s place in the file, where it was in memory; as it is otherwise.
    pub fn loc(&self, l: Loc) -> Loc {
        if l.seg & MAPPED != 0 || l.is_empty() {
            return l;
        }
        let Some(&start) = self.starts.get(l.seg as usize) else {
            return l;
        };
        let at = start + l.off as u64;
        // The run holding it: they tile the segments, in order.
        let mut from = 0;
        for &(len, run_at) in &self.runs {
            if at < from + len {
                return Loc::mapped(run_at + (at - from), l.len);
            }
            from += len;
        }
        l
    }
}

/// Cloned, a store is what it held at that moment: the records in the
/// mapped file shared, the ones in memory copied -- what a rewrite beside
/// the database writes from, with no lock held.
#[derive(Clone)]
pub struct Store {
    segments: Vec<Segment>,
    /// Records that stayed in a mapped file rather than being copied into a
    /// segment: the file as it stood when opened, and the stretches of it
    /// that are this collection's, in order -- the ones it held then, and
    /// those of the records written since that the store took in from it
    /// ([`Self::hand_over`]) -- what `image` writes back.
    base: Option<(Base, Vec<(u64, u64)>)>,
    index: IdIndex,
    next_id: DocId,
    /// The bytes of the frames written over or deleted, and of the deletes
    /// ([`Self::dead_bytes`]): what a compact is due against.
    dead_bytes: usize,
    total_bytes: usize,
    /// The collection's dropped places (`Schema::dropped`): a field's
    /// position, as every reader passes it, is a place further in the
    /// payload for each before it. Kept here, set wherever the schema
    /// changes, so that a read of one field takes no schema.
    dropped: Vec<usize>,
    /// The dropped places every payload here holds a `null` at, or ends
    /// before: those a compact reclaimed ([`Self::reclaims`]). No write
    /// fills one again -- a write puts a `null` there, and a block put back
    /// points its ids at payloads held before it -- so the compacts after
    /// the first walk no document for them, as none walked where a compact
    /// took the places out. Not in the file: an open walks them once more.
    cleared: Vec<usize>,
}

impl Default for Store {
    fn default() -> Self {
        Self::new()
    }
}

impl Store {
    pub fn new() -> Store {
        Store {
            segments: vec![Segment::default()],
            base: None,
            index: IdIndex::default(),
            next_id: 1,
            dead_bytes: 0,
            total_bytes: 0,
            dropped: Vec::new(),
            cleared: Vec::new(),
        }
    }

    /// The schema's dropped places, which every read by position passes
    /// over ([`Self::dropped`]).
    pub fn set_dropped(&mut self, dropped: &[usize]) {
        self.dropped.clear();
        self.dropped.extend_from_slice(dropped);
    }

    /// Whether a payload may hold a value at a dropped place: a drop no
    /// compact has reclaimed since the store was read in ([`Self::cleared`]).
    fn reclaims(&self) -> bool {
        self.dropped != self.cleared
    }

    /// Each document holding a value at a dropped place written again as a
    /// write after the drop writes it ([`crate::schema::reclaim`]),
    /// appended as a write is: what a compact of a mapped file does before
    /// the rewrite copies the live records into the new file and points the
    /// store at it ([`Self::relocate_live`]), so that only the documents
    /// written again are held in memory meanwhile, and only once a drop.
    /// Every place stays where it is, and the documents read as they did.
    /// `ask` is told before each document the payload bytes read so far,
    /// its error ending the walk where it stands: what a compact beside a
    /// database an image then replaced ends at (`maintenance::Replaced`).
    pub fn reclaim(&mut self, mut ask: impl FnMut(u64) -> Result<()>) -> Result<()> {
        if !self.reclaims() {
            return Ok(());
        }
        let mut out = Vec::new();
        let mut read = 0u64;
        for id in self.index.ids() {
            let Some(loc) = self.index.get(id) else {
                continue;
            };
            ask(read)?;
            read += loc.len as u64;
            let payload = self.payload(loc)?;
            if crate::schema::reclaims(&self.dropped, payload)
                && crate::schema::reclaim(&self.dropped, payload, &mut out)
            {
                self.append(OP_PUT, id, &out);
            }
        }
        self.cleared.clone_from(&self.dropped);
        Ok(())
    }

    /// Where the field at `pos` is in a payload.
    #[inline]
    fn place(&self, pos: usize) -> usize {
        match self.dropped.is_empty() {
            true => pos,
            false => crate::schema::place(&self.dropped, pos),
        }
    }

    /// The rows the index holds in its array, and what a load takes to make the
    /// maps again that it holds the others in, whose ids lie far apart: each
    /// map's own size, its free places with it. With those counted out, 64 MiB
    /// took 1 064 000 rows beside 58 000 of these, each write answered 200, and
    /// their journal no longer opened in it.
    #[cfg(all(target_arch = "wasm32", feature = "statements"))]
    pub fn listed(&self) -> (usize, usize) {
        let ix = &self.index;
        let whole = |map: &ById<Loc>| map_bytes::<Loc>(map.capacity());
        let (under, below) = (ix.under.as_ref()).map_or((0, 0), |u| (u.map.len(), whole(&u.map)));
        (
            ix.count - ix.sparse.len() - under,
            whole(&ix.sparse) + below,
        )
    }

    /// Room for rows of `ids` where the index keeps them, 0 for one handed out
    /// ([`Self::allocate_id`]): `false` where a Durable Object's memory has
    /// none ([`IdIndex::room_for`]).
    #[cfg(all(target_arch = "wasm32", feature = "statements"))]
    pub fn room_for(&mut self, ids: impl Iterator<Item = DocId>) -> bool {
        let mut next = self.next_id;
        self.index.room_for(ids.map(|id| {
            let id = if id == 0 { next } else { id };
            next = next.max(id.saturating_add(1));
            id
        }))
    }

    pub fn len(&self) -> usize {
        self.index.len()
    }
    pub fn is_empty(&self) -> bool {
        self.index.is_empty()
    }
    pub fn next_id(&self) -> DocId {
        self.next_id
    }
    /// The bytes of the frames no read reaches: every version written over
    /// or deleted, head and payload, and every delete's own frame -- what a
    /// compact gives back.
    pub fn dead_bytes(&self) -> usize {
        self.dead_bytes
    }
    /// The bytes of every frame the store holds, live and dead.
    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }
    /// The bytes of the live frames, kept as writes land and read in O(1):
    /// what a scrape of `/_metrics` says a collection holds. The same as
    /// [`Self::live_len`] wherever each frame's varints are the shortest,
    /// as every writer here makes them.
    pub fn live_bytes(&self) -> usize {
        self.total_bytes.saturating_sub(self.dead_bytes)
    }
    /// The record bytes held in memory: every one, unless some stayed in a
    /// mapped file, whose pages the operating system keeps or lets go of.
    pub fn heap_bytes(&self) -> usize {
        self.segments.iter().map(|s| s.data.len()).sum()
    }
    /// Bytes allocated by the offset index. Small next to the segment bytes,
    /// but a fixed per-document cost: in a collection of small documents it
    /// can reach a third of the total. A mapped store also keeps where each
    /// of its data records sits in the file, 16 bytes a record -- one a
    /// write for the tail since the last checkpoint: 16.7 of the 53.8 MB a
    /// mapped file of a million writes held, and uncounted before.
    pub fn index_bytes(&self) -> usize {
        if let Some((_, stretches)) = &self.base {
            return self.index.bytes() + stretches.capacity() * 16;
        }
        self.index.bytes()
    }
    pub fn segment_count(&self) -> usize {
        self.segments.len()
    }
    pub fn contains(&self, id: DocId) -> bool {
        self.index.contains(id)
    }
    /// Leaves in `ids` the ones the store holds. Natively whether any id
    /// lies outside the array is asked once, and out of line: in a plan's
    /// own code the loop read the array's place and the list's length off
    /// the stack for each id, 15 instructions where it takes 10.
    #[cfg_attr(not(target_arch = "wasm32"), inline(never))]
    pub fn keep_held(&self, ids: &mut Vec<DocId>) {
        let ix = &self.index;
        #[cfg(not(target_arch = "wasm32"))]
        if ix.sparse.is_empty() && ix.under.is_none() {
            let (dense, floor) = (&ix.dense[..], ix.floor);
            let held = |&id: &DocId| {
                let at = id.wrapping_sub(floor);
                at < dense.len() as u64 && !dense[at as usize].is_empty()
            };
            // Mostly all of them, which nothing is moved for.
            if !ids.iter().all(held) {
                ids.retain(held);
            }
            return;
        }
        ids.retain(|&id| ix.contains(id));
    }
    /// The slots of the id index's array, held or empty: what a walk of the
    /// ids looks at.
    #[cfg(feature = "statements")]
    pub(crate) fn id_slots(&self) -> usize {
        self.index.dense.len()
    }
    /// Document ids, **in ascending order**.
    pub fn ids(&self) -> Vec<DocId> {
        self.index.ids()
    }
    /// The same ids without collecting them: a scan that stops at its
    /// `limit` should not first build a list of every id in the collection.
    pub fn iter_ids(&self) -> impl Iterator<Item = DocId> + '_ {
        self.index.iter()
    }
    /// The ids from `from` on, ascending.
    pub fn iter_ids_from(&self, from: DocId) -> impl Iterator<Item = DocId> + '_ {
        self.index.iter_from(from)
    }
    /// Reserves room up front for a known record count.
    pub fn reserve(&mut self, n: usize) {
        self.index.reserve(n);
    }

    /// The next new document's id, `None` past the last an `id` holds: it
    /// is read and written as an `i64`, and handed out past that -- a
    /// collection given 2^63 - 1 by a writer -- came back as a negative
    /// number no statement could name the row by again.
    pub fn allocate_id(&mut self) -> Option<DocId> {
        let id = self.next_id;
        if id > i64::MAX as u64 {
            return None;
        }
        self.next_id += 1;
        Some(id)
    }

    /// Cuts the empty run the id index's array starts with where its first
    /// half holds nothing (`IdIndex::cut_due`), raising its floor: asked
    /// where no write that may yet be put back is in the store -- a replica's
    /// first frame for it since its records last landed -- so that a
    /// put-back points no id below the floor.
    #[inline]
    pub fn cut_ids(&mut self) {
        if self.index.cut_due(self.next_id) {
            self.index.cut(self.next_id);
        }
    }

    /// [`Self::cut_ids`] as a block first writes to the store, `mark` where
    /// the store stood before that write: never past the id the write may
    /// have been handed already, which a refusal hands out again.
    #[inline]
    pub fn cut_ids_before(&mut self, mark: &Mark) {
        if self.index.cut_due(mark.next_id) {
            self.index.cut(mark.next_id);
        }
    }

    /// The id index laid out again as main's would be -- the ids written
    /// below its floor taken back in -- and cut as a running cut cuts it
    /// (`IdIndex::rebuild`): what an open, a checkpoint and a compact ask,
    /// with no block open.
    pub fn rebuild_ids(&mut self) {
        self.index.rebuild(self.next_id);
    }

    /// Where the store stands: what [`Self::rewind`] takes it back to.
    pub fn mark(&self) -> Mark {
        let last = self.segments.last();
        Mark {
            segments: self.segments.len(),
            len: last.map_or(0, |s| s.data.len()),
            sealed: last.is_some_and(|s| s.sealed),
            stretches: self.base.as_ref().map_or(0, |(_, s)| s.len()),
            next_id: self.next_id,
            dead_bytes: self.dead_bytes,
            total_bytes: self.total_bytes,
        }
    }

    /// Where `id`'s record is, if it has one: what a block remembers of the
    /// ids it writes, to point them back.
    pub fn loc(&self, id: DocId) -> Option<Loc> {
        self.index.get(id)
    }

    /// Whether `id`'s record lies at or past `first`'s, which the running
    /// statement appended: appended since, as the segments are appended
    /// to in order. The records a statement has yet to link are all in
    /// memory -- a block spills, and a store hands over to the file, only
    /// between statements or once a `set` or an upsert has linked what came
    /// before -- so one in the mapped file is older.
    pub fn wrote_after(&self, first: DocId, id: DocId) -> bool {
        match (self.index.get(first), self.index.get(id)) {
            (Some(f), Some(l)) => {
                debug_assert!(f.seg & MAPPED == 0, "a statement's record is in memory");
                l.seg & MAPPED == 0 && (l.seg, l.off) >= (f.seg, f.off)
            }
            _ => false,
        }
    }

    /// Points `id` at `loc`, or at nothing: where it was before a write
    /// that is put back.
    pub fn point(&mut self, id: DocId, loc: Option<Loc>) {
        match loc {
            Some(l) => drop(self.index.insert(id, l)),
            None => drop(self.index.remove(id)),
        }
    }

    /// Takes the store back to `mark`, dropping every record appended since
    /// -- a block of writes that did not land, each id it wrote pointed
    /// back first ([`Self::point`]). A block appends to the segments, so
    /// they are cut back where they stood; one that spilled into the file
    /// had the store take those frames in from there, and the stretches are
    /// cut back as well ([`Mark::spilled`]).
    pub fn rewind(&mut self, mark: Mark) {
        if let Some((_, stretches)) = &mut self.base {
            stretches.truncate(mark.stretches);
        }
        self.segments.truncate(mark.segments.max(1));
        if let Some(last) = self.segments.last_mut() {
            if last.data.len() > mark.len {
                grow(&mut last.data).truncate(mark.len);
            }
            last.sealed = mark.sealed;
        }
        self.next_id = mark.next_id;
        self.dead_bytes = mark.dead_bytes;
        self.total_bytes = mark.total_bytes;
    }

    /// Raises the counter to at least `v`; never lowers it.
    ///
    /// The counter is normally derived from the records ([`Store::append`]),
    /// but since `compact` drops tombstones the highest deleted id vanishes
    /// from the image altogether. The persistence layer pushes that level
    /// through this gate. No lowering: handing out an id again silently
    /// binds everything holding it to the wrong row.
    pub fn raise_next_id(&mut self, v: DocId) {
        self.next_id = self.next_id.max(v);
    }

    fn active(&mut self) -> &mut Segment {
        if self.segments.last().map(|s| s.data.len()).unwrap_or(0) >= SEGMENT_MAX {
            if let Some(last) = self.segments.last_mut() {
                last.sealed = true;
                // A segment grows by doubling and is sealed just past 8 MiB,
                // so it held up to twice its records: a 1 GB file's took
                // 1.66 GB of heap. Sealed, it grows no more; one reallocation
                // per 8 MiB gives the rest back -- unless a clone holds it,
                // which a copy to give back the slack would not be worth.
                if let Some(data) = std::sync::Arc::get_mut(&mut last.data) {
                    data.shrink_to_fit();
                }
            }
            self.segments.push(Segment::default());
        }
        self.segments.last_mut().unwrap()
    }

    /// [`Self::land_frame`] in the browser module where the active segment,
    /// `ix`, cannot double for the frame: sealed short of [`SEGMENT_MAX`],
    /// and the frame landed in another begun after it. Doubled from 4 MiB
    /// past the memory, it trapped, the module's every database lost with
    /// it; a new segment grows from a frame, and a write past the memory
    /// meets the reserve and is refused (`engine/room.rs`). A [`Mark`] puts
    /// a block that sealed it back as one that filled it.
    #[cfg(target_arch = "wasm32")]
    #[cold]
    #[inline(never)]
    fn land_sealed(&mut self, ix: usize, op: u8, id: DocId, frame: &[u8], payload_len: usize) {
        self.segments[ix].sealed = true;
        self.segments.push(Segment::default());
        self.land_frame(op, id, frame, payload_len);
    }

    /// Encodes a document in schema field order, a dropped place a `null`.
    pub fn encode_doc(schema: &Schema, doc: &Document) -> Vec<u8> {
        let mut payload = Vec::with_capacity(64);
        Store::encode_doc_into(schema, doc, &mut payload);
        payload
    }

    /// [`Self::encode_doc`] onto the end of `payload`. Each value encoded
    /// where it is: copied first, a text's or a list's allocation and its
    /// freeing were 4% of a put's time in a block of 1 000.
    pub fn encode_doc_into(schema: &Schema, doc: &Document, payload: &mut Vec<u8>) {
        let mut at = 0;
        for (i, f) in schema.fields.iter().enumerate() {
            // The dropped places before this field's: none, most of the
            // time, and the loop not entered.
            while at < schema.place(i) {
                payload.push(crate::codec::TAG_NULL);
                at += 1;
            }
            let v = doc.get(&f.name).unwrap_or(&Value::Null);
            // The field type is passed along: `vector<N, f16>` halves in the record.
            encode_value_as(payload, v, Some(&f.ty));
            at += 1;
        }
    }

    /// Produces the frame (header + payload). The same byte sequence goes to
    /// the segment and to the persistent sink.
    pub fn frame(op: u8, id: DocId, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(payload.len() + 16);
        out.push(op);
        put_uvarint(&mut out, id);
        put_uvarint(&mut out, payload.len() as u64);
        out.extend_from_slice(payload);
        out
    }

    /// Appends the frame to the active segment and updates the index.
    /// Returns the full frame written to the segment (for the persistence layer).
    pub fn append(&mut self, op: u8, id: DocId, payload: &[u8]) -> Vec<u8> {
        let frame = Store::frame(op, id, payload);
        self.land_frame(op, id, &frame, payload.len());
        frame
    }

    /// [`Self::append`] for a block's write: the frame written onto the
    /// end of `out`, the block's frames, and copied from there into the
    /// segment -- made in a `Vec` of its own and copied twice, its
    /// allocation and its freeing were 6% of a put's time under the write
    /// lock in a block of 1 000.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn append_onto(&mut self, op: u8, id: DocId, payload: &[u8], out: &mut Vec<u8>) {
        let from = out.len();
        out.push(op);
        put_uvarint(out, id);
        put_uvarint(out, payload.len() as u64);
        out.extend_from_slice(payload);
        self.land_frame(op, id, &out[from..], payload.len());
    }

    /// [`Self::append`] of a frame as a record holds it, `payload_len` its
    /// payload's bytes at its end: a replica's apply takes its primary's
    /// frames as they came. Made again in a `Vec` of their own, allocated,
    /// copied and freed, they took 660 to 680 instructions a record, more
    /// than the record's put-back costs (`docs/design/engine.md`, *Blocks*).
    pub fn append_frame(&mut self, op: u8, id: DocId, frame: &[u8], payload_len: usize) {
        self.land_frame(op, id, frame, payload_len);
    }

    /// The frame put in the active segment and the index pointed at it.
    #[inline(always)]
    fn land_frame(&mut self, op: u8, id: DocId, frame: &[u8], payload_len: usize) {
        let seg_ix = {
            let _ = self.active();
            self.segments.len() - 1
        };
        let seg = &mut self.segments[seg_ix];
        let header_len = frame.len() - payload_len;
        let off = seg.data.len() + header_len;
        let data = grow(&mut seg.data);
        // Doubled as a `Vec` would be, but never past the record that
        // seals it: doubled past 8 MiB, a segment of 768-dim documents took
        // 12.7 MB beside the 6.3 it was copied out of, and the browser
        // module's memory never gives a peak back.
        let need = data.len() + frame.len();
        if data.capacity() < need {
            let to = (data.capacity() * 2)
                .min(SEGMENT_MAX + frame.len())
                .max(need);
            #[cfg(target_arch = "wasm32")]
            if data.try_reserve_exact(to - data.len()).is_err() && !data.is_empty() {
                return self.land_sealed(seg_ix, op, id, frame, payload_len);
            }
            #[cfg(not(target_arch = "wasm32"))]
            data.reserve_exact(to - data.len());
        }
        data.extend_from_slice(frame);
        self.total_bytes += frame.len();

        // Each arm counts the version it leaves dead: counted before the
        // match, a frame of neither op left its row's version counted dead
        // with the index still pointing at it.
        match op {
            OP_PUT => {
                let loc = Loc {
                    seg: seg_ix as u32,
                    off: off as u32,
                    len: payload_len as u32,
                };
                if let Some(old) = self.index.insert(id, loc) {
                    self.dead_bytes += dead_frame(id, old);
                }
                if id >= self.next_id {
                    self.next_id = id + 1;
                }
            }
            OP_DEL => {
                if let Some(old) = self.index.remove(id) {
                    self.dead_bytes += dead_frame(id, old);
                }
                self.dead_bytes += frame.len();
            }
            // Never another: the write path hands `append` and
            // `append_onto` one of the two, and a replica's apply hands
            // `append_frame` a primary's frame only once it read its op as
            // one of them (`Database::apply_frames` refuses any other before
            // the frame lands). A replay refuses one itself
            // ([`unknown_op`]).
            _ => debug_assert!(false, "a frame of op {op} landed"),
        }
    }

    #[inline]
    #[deny(clippy::arithmetic_side_effects)]
    fn payload(&self, loc: Loc) -> Result<&[u8]> {
        if loc.seg & MAPPED != 0 {
            // A store over a file has one, and in the browser one over the
            // image it was loaded from (`Database::load_mapped`).
            if let Some((b, _)) = &self.base {
                let at = (((loc.seg & !MAPPED) as u64) << 32 | loc.off as u64) as usize;
                let file: &[u8] = (**b).as_ref();
                // Made only where its payload stands in the file
                // (`replay_mapped`, `adopt_index`): at most its length.
                #[allow(clippy::arithmetic_side_effects)]
                let end = at + loc.len as usize;
                return file
                    .get(at..end)
                    .ok_or_else(|| Error::Corrupt("offset outside the mapped file".into()));
            }
        }
        let seg = self
            .segments
            .get(loc.seg as usize)
            .ok_or_else(|| Error::Corrupt("no such segment".into()))?;
        let s = loc.off as usize;
        // Made only where its payload stands in the segment (`land_frame`):
        // at most its length.
        #[allow(clippy::arithmetic_side_effects)]
        let e = s + loc.len as usize;
        seg.data
            .get(s..e)
            .ok_or_else(|| Error::Corrupt("offset outside the segment".into()))
    }

    /// The payload held for `id`, as it was written: what a rewrite copies
    /// without decoding it.
    pub fn raw(&self, id: DocId) -> Result<Option<&[u8]>> {
        match self.index.get(id) {
            Some(loc) => self.payload(loc).map(Some),
            None => Ok(None),
        }
    }

    /// The documents of `ids` as they stand, to be copied once the lock
    /// they were looked up under is let go: a payload in the mapped file by
    /// its place -- the file is only appended to, so the bytes there stay
    /// what they are -- and one held in memory copied out, since a write
    /// may change its segment. Copied under the read lock, a catch-up's
    /// page faults on the file held the writers out with it.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn snapshot(&self, ids: &[DocId], into: &mut Snapshot) -> Result<()> {
        into.docs.clear();
        into.held.clear();
        into.base = self.base.as_ref().map(|(b, _)| b.clone());
        for &id in ids {
            let place = match self.index.get(id) {
                None => Place::Gone,
                Some(l) if l.seg & MAPPED != 0 && into.base.is_some() => {
                    Place::File(((l.seg & !MAPPED) as u64) << 32 | l.off as u64, l.len)
                }
                Some(l) => {
                    let from = into.held.len();
                    into.held.extend_from_slice(self.payload(l)?);
                    Place::Held(from, l.len)
                }
            };
            into.docs.push((id, place));
        }
        Ok(())
    }

    /// Decodes the whole document: a dropped place passed over, and a
    /// field the payload ends before -- added after it was written -- read
    /// as `null` ([`Schema::read_doc`]).
    pub fn read(&self, schema: &Schema, id: DocId) -> Result<Option<Document>> {
        let Some(loc) = self.index.get(id) else {
            return Ok(None);
        };
        schema.read_doc(id, self.payload(loc)?).map(Some)
    }

    /// [`Self::read`] of `id`'s record where [`Self::loc`] found it: a
    /// replica's apply remembers the place before it reads the row.
    pub fn read_at(&self, schema: &Schema, id: DocId, loc: Loc) -> Result<Document> {
        schema.read_doc(id, self.payload(loc)?)
    }

    /// Decodes a single field; the fields before it are skipped without
    /// allocating. Filter evaluation and projection use this path. A
    /// payload that ends before it holds `null` there: the field was added
    /// after the document was written, which no document is rewritten for.
    pub fn read_field(&self, id: DocId, field_pos: usize) -> Result<Option<Value>> {
        self.read_field_in::<false>(id, field_pos)
    }

    /// Whether a read of the field at `field_pos` passes a dropped place:
    /// what picks the reader that passes its `null` by its byte
    /// ([`Self::read_field_in`]), once a query.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn passes(&self, field_pos: usize) -> bool {
        self.dropped
            .first()
            .is_some_and(|&d| d < self.place(field_pos))
    }

    /// [`Self::read_field`], each value it passes stepped over by
    /// [`crate::codec::skip_passing`] where `PASS` says: an order by a field
    /// past a dropped place paid a call into the skip, 44 instructions, a
    /// row. A second copy where a caller asks for one, as
    /// [`Self::read_fields_passing`] is, so that no other collection's read
    /// asks which.
    #[inline(always)]
    pub(crate) fn read_field_in<const PASS: bool>(
        &self,
        id: DocId,
        field_pos: usize,
    ) -> Result<Option<Value>> {
        let Some(loc) = self.index.get(id) else {
            return Ok(None);
        };
        let buf = self.payload(loc)?;
        let mut pos = 0;
        for _ in 0..self.place(field_pos) {
            match PASS {
                true => crate::codec::skip_passing(buf, &mut pos)?,
                false => crate::codec::skip_field(buf, &mut pos)?,
            }
        }
        match pos < buf.len() {
            true => Ok(Some(decode_value(buf, &mut pos)?)),
            false => Ok(Some(Value::Null)),
        }
    }

    /// The value at `keys` (`source.rank`) inside the `json` field at
    /// `field_pos`: `null` where the path leads nowhere or the document
    /// ends before the field, `None` when there is no such document.
    pub fn read_path(&self, id: DocId, field_pos: usize, keys: &str) -> Result<Option<Value>> {
        let mut v = [Value::Null];
        Ok(self
            .read_paths(id, &[(field_pos, keys)], &mut v)?
            .then(|| std::mem::replace(&mut v[0], Value::Null)))
    }

    /// The values at `paths` -- each a json field's position and the keys
    /// past it -- into `out`, from one look-up of the document: the fields
    /// before each skipped once, and two paths into one field reading it
    /// from where the first found it. A text lands in the text its slot
    /// held, as [`Self::read_fields`] has it. `false` when there is no such
    /// document.
    pub fn read_paths(
        &self,
        id: DocId,
        paths: &[(usize, &str)],
        out: &mut [Value],
    ) -> Result<bool> {
        let Some(loc) = self.index.get(id) else {
            return Ok(false);
        };
        let buf = self.payload(loc)?;
        let (mut at, mut pos) = (0usize, 0usize);
        for (slot, &(field, keys)) in out.iter_mut().zip(paths) {
            let want = self.place(field);
            if want < at {
                (at, pos) = (0, 0);
            }
            while at < want {
                crate::codec::skip_field(buf, &mut pos)?;
                at += 1;
            }
            match pos < buf.len() {
                true => crate::codec::decode_path_into(buf, pos, keys, slot)?,
                false => *slot = Value::Null,
            }
        }
        Ok(true)
    }

    /// [`Self::read_paths`] under a budget, told what each path takes
    /// ([`crate::engine::told`]): 18 ns, the members of its json before it,
    /// and the fields of the row where two paths' fields are read in turn. A
    /// filter reads its paths before it asks any test, so a thousand of them
    /// into an object of fifty keys, behind an equality no row held, were
    /// half a millisecond for a row charged. Under `few` units the budget is
    /// told nothing: they are the row's own.
    #[cfg(feature = "statements")]
    #[inline(never)]
    pub fn read_paths_told(
        &self,
        id: DocId,
        paths: &[(usize, &str)],
        out: &mut [Value],
        few: usize,
    ) -> Result<bool> {
        let Some(loc) = self.index.get(id) else {
            return Ok(false);
        };
        let buf = self.payload(loc)?;
        let (mut at, mut pos, mut units) = (0usize, 0usize, 0usize);
        for (slot, &(field, keys)) in out.iter_mut().zip(paths) {
            let want = self.place(field);
            units += 6;
            if want < at {
                (at, pos) = (0, 0);
                units += want;
            }
            while at < want {
                crate::codec::skip_field(buf, &mut pos)?;
                at += 1;
            }
            match pos < buf.len() {
                true => crate::codec::decode_path_told(buf, pos, keys, slot, &mut units)?,
                false => *slot = Value::Null,
            }
            if units >= 1 << 12 {
                crate::engine::told(id, std::mem::take(&mut units))?;
            }
        }
        if units >= few {
            crate::engine::told(id, units)?;
        }
        Ok(true)
    }

    /// Decodes the values at `places` -- ascending, each a field's place in
    /// the payload as [`Schema::place`] gives it -- into `out`, in one pass
    /// over the document that skips the others: an aggregate reads two or
    /// three fields of every row, and a `read_field` each would skip the
    /// fields before them once per field. A text lands in the text `out`
    /// held there, if it did. `false` when there is no such document.
    ///
    /// Places rather than positions: worked out once a query by the caller,
    /// not once a row here -- the compare that tells a collection with no
    /// dropped field took a scan of a million rows by one condition 21.2 ->
    /// 21.8 ms.
    pub fn read_fields(&self, id: DocId, places: &[usize], out: &mut Vec<Value>) -> Result<bool> {
        self.read_fields_in::<false>(id, places, out)
    }

    /// [`Self::read_fields`] of a collection holding a dropped place before
    /// one of `places`, every `null` it passes stepped over by its byte
    /// ([`crate::codec::skip_passing`]): every write after a drop, and
    /// every compact, makes a dropped place's value one, and a call into
    /// the skip for it was 44 instructions a row. A second copy of the
    /// reader rather than a test in the one every scan runs, which every
    /// other collection's rows would pay.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn read_fields_passing(
        &self,
        id: DocId,
        places: &[usize],
        out: &mut Vec<Value>,
    ) -> Result<bool> {
        self.read_fields_in::<true>(id, places, out)
    }

    /// [`Self::read_fields`], each value it passes stepped over by
    /// [`crate::codec::skip_passing`] where `PASS` says.
    #[inline(always)]
    #[deny(clippy::arithmetic_side_effects)]
    fn read_fields_in<const PASS: bool>(
        &self,
        id: DocId,
        places: &[usize],
        out: &mut Vec<Value>,
    ) -> Result<bool> {
        let Some(loc) = self.index.get(id) else {
            return Ok(false);
        };
        let buf = self.payload(loc)?;
        // Slots past the places are the caller's -- a filter keeps its
        // paths' values there -- and are left as they are.
        let mut pos = 0usize;
        let mut at = 0usize;
        for (i, &want) in places.iter().enumerate() {
            // Past the payload's end nothing is skipped: a field added
            // after the document was written is not in it, and reads as
            // `null` below.
            while at < want {
                match PASS {
                    true => crate::codec::skip_passing(buf, &mut pos)?,
                    false => crate::codec::skip_field(buf, &mut pos)?,
                }
                // Below `want`, a place asked for.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    at += 1;
                }
            }
            // A text into the text the slot held: a scan reads a field of
            // every row into the same slot, and a text decoded anew was a
            // malloc and a free a row. Anything else decoded as it was.
            match (buf.get(pos), out.get_mut(i)) {
                (Some(&crate::codec::TAG_TEXT), Some(Value::Text(s))) => {
                    // Past the tag `get` found: at most the slice's length.
                    #[allow(clippy::arithmetic_side_effects)]
                    {
                        pos += 1;
                    }
                    crate::codec::decode_text_into(buf, &mut pos, s)?;
                }
                // A point into the two floats its slot held, as a text:
                // decoded anew it was a list allocated and freed a row.
                (Some(&crate::codec::TAG_GEO), Some(Value::List(p))) if p.len() == 2 => {
                    // Past the tag `get` found: `pos` is below the length.
                    #[allow(clippy::arithmetic_side_effects)]
                    let raw = buf
                        .get(pos + 1..pos + 17)
                        .ok_or_else(|| Error::Corrupt("point outside the segment".into()))?;
                    let (lon, lat) = crate::codec::geo_at(raw);
                    (p[0], p[1]) = (Value::Float(lon), Value::Float(lat));
                    // Past the point `get` found.
                    #[allow(clippy::arithmetic_side_effects)]
                    {
                        pos += 17;
                    }
                }
                (None, Some(slot)) => *slot = Value::Null,
                (None, None) => out.push(Value::Null),
                (_, Some(slot)) => *slot = decode_value(buf, &mut pos)?,
                (_, None) => out.push(decode_value(buf, &mut pos)?),
            }
            // A place asked for: at most the last.
            #[allow(clippy::arithmetic_side_effects)]
            {
                at += 1;
            }
        }
        Ok(true)
    }

    /// The stored bytes of the values at `places` -- ascending, each a
    /// field's place as [`Schema::place`] gives it -- of `id`'s payload,
    /// appended to `out` one a place with no value decoded: a field the
    /// payload ends before, added after the document was written, as a
    /// `null`'s one byte, which a write of it now holds there (as
    /// `engine::digest::canonical_into` lays a row out). What a scoped
    /// stream digests a row by as its token is shown it, which it never
    /// sends (fennec-http's `access::Stored`): decoded, every text and
    /// vector a row shows was copied out to be hashed and dropped. `false`
    /// when there is no such document.
    #[cfg(not(target_arch = "wasm32"))]
    #[deny(clippy::arithmetic_side_effects)]
    pub fn field_bytes<'s>(
        &'s self,
        id: DocId,
        places: &[usize],
        out: &mut Vec<&'s [u8]>,
    ) -> Result<bool> {
        let Some(loc) = self.index.get(id) else {
            return Ok(false);
        };
        let buf = self.payload(loc)?;
        let (mut pos, mut at) = (0usize, 0usize);
        for &want in places {
            // Past the payload's end nothing is skipped.
            while at < want {
                crate::codec::skip_field(buf, &mut pos)?;
                // Below `want`, a place asked for.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    at += 1;
                }
            }
            let from = pos;
            crate::codec::skip_field(buf, &mut pos)?;
            out.push(match buf.get(from..pos) {
                Some(value) if !value.is_empty() => value,
                _ => &[crate::codec::TAG_NULL],
            });
            // A place asked for: at most the last.
            #[allow(clippy::arithmetic_side_effects)]
            {
                at += 1;
            }
        }
        Ok(true)
    }

    /// Decodes a vector field into the given buffer -- with no intermediate
    /// allocation.
    ///
    /// Allocating a `Vec<f32>` per node while restoring the graph was a
    /// noticeable part of the startup time; here a single buffer is reused.
    /// The stored document's bytes from the value at `field_pos` on, or
    /// `None` when there is no such document.
    fn field_at(&self, id: DocId, field_pos: usize) -> Result<Option<&[u8]>> {
        let Some(loc) = self.index.get(id) else {
            return Ok(None);
        };
        let buf = self.payload(loc)?;
        let mut pos = 0usize;
        for _ in 0..self.place(field_pos) {
            crate::codec::skip_field(buf, &mut pos)?;
        }
        Ok(Some(&buf[pos.min(buf.len())..]))
    }

    /// Whether the stored document holds a vector at `field_pos`, read off
    /// the value's tag without decoding it.
    pub fn has_vector(&self, id: DocId, field_pos: usize) -> Result<bool> {
        Ok(matches!(
            self.field_at(id, field_pos)?.and_then(|b| b.first()),
            Some(&(crate::codec::TAG_VECTOR | crate::codec::TAG_VECTOR_F16))
        ))
    }

    /// The point the stored document holds at `field_pos`, its 16 bytes read
    /// where they lie; `None` for a document that holds none there, or
    /// none at all.
    pub fn read_point(&self, id: DocId, field_pos: usize) -> Result<Option<(f64, f64)>> {
        let Some(buf) = self.field_at(id, field_pos)? else {
            return Ok(None);
        };
        match (buf.first(), buf.get(1..17)) {
            (Some(&crate::codec::TAG_GEO), Some(raw)) => Ok(Some(crate::codec::geo_at(raw))),
            (Some(&crate::codec::TAG_GEO), None) => {
                Err(Error::Corrupt("point outside the segment".into()))
            }
            _ => Ok(None),
        }
    }

    #[deny(clippy::arithmetic_side_effects)]
    pub fn read_vector_into(
        &self,
        id: DocId,
        field_pos: usize,
        out: &mut Vec<f32>,
    ) -> Result<bool> {
        let Some(buf) = self.field_at(id, field_pos)? else {
            return Ok(false);
        };
        let mut pos = 0usize;
        // A `vector<N, f16>` field is stored halved, under its own tag.
        // Reading only the f32 one, every such field looked empty: `rerank`
        // over it returned no rows, and a restore found no vector for any
        // node and rebuilt the graph on every open.
        let half = match buf.get(pos) {
            Some(&crate::codec::TAG_VECTOR) => false,
            Some(&crate::codec::TAG_VECTOR_F16) => true,
            _ => return Ok(false),
        };
        // Past the tag `get` found.
        #[allow(clippy::arithmetic_side_effects)]
        {
            pos += 1;
        }
        let n = crate::codec::len_at!(buf, &mut pos);
        // Its bytes counted without overflowing, as the codec counts them
        // (`codec::decode_value`): `n * 4` of a count near 2^62 overflowed
        // -- in a release build it wrapped to a few bytes, and the reserve
        // below asked for the count -- reached from an open restoring a
        // graph (the fuzzer's `image` target).
        let end = n
            .checked_mul(if half { 2 } else { 4 })
            .and_then(|b| b.checked_add(pos))
            .filter(|&end| end <= buf.len())
            .ok_or_else(|| Error::Corrupt("vector outside the segment".into()))?;
        out.clear();
        out.reserve(n);
        if half {
            // Widened as the arena widens, without a branch: the vectors read
            // here are for measuring, and through `codec::f32_from_f16`'s
            // subnormal branch the loop stayed scalar -- ordering a quantized
            // index's candidates took most of its query that way.
            let (words, _) = buf[pos..end].as_chunks::<2>();
            out.extend(
                words
                    .iter()
                    .map(|w| crate::vector::half(u16::from_le_bytes(*w))),
            );
        } else {
            let (words, _) = buf[pos..end].as_chunks::<4>();
            out.extend(words.iter().map(|w| f32::from_le_bytes(*w)));
        }
        Ok(true)
    }

    /// Replays every record from a file/byte image.
    pub fn replay(&mut self, bytes: &[u8]) -> Result<usize> {
        self.replay_noting(bytes, 0, &mut |_| {})
    }

    /// [`Self::replay`], handing each record's id to `note` -- how an open
    /// learns which documents the writes after a checkpoint touched. `at`
    /// is where `bytes` start in the file, for a refusal to say where.
    ///
    /// Each frame is copied as it stands into the segment `append` would
    /// have put it in, with the bookkeeping `append` does: framed afresh
    /// into a `Vec` of its own first, then copied again, a record at a time,
    /// it was 17 of a 25 ms load of 100 000 x 128 read into memory.
    #[deny(clippy::arithmetic_side_effects)]
    pub fn replay_noting(
        &mut self,
        bytes: &[u8],
        at: u64,
        note: &mut dyn FnMut(DocId),
    ) -> Result<usize> {
        #[cfg(target_pointer_width = "64")]
        if bytes.len() > payload_most() {
            frames_fit(bytes)?;
        }
        let mut pos = 0usize;
        let mut count = 0usize;
        while pos < bytes.len() {
            let start = pos;
            let op = bytes[pos];
            // Past the byte just read: at most the slice's length.
            #[allow(clippy::arithmetic_side_effects)]
            {
                pos += 1;
            }
            let id = get_uvarint(bytes, &mut pos)?;
            let len = len_at!(bytes, &mut pos);
            // Held to what is left rather than added: a length near 2^64
            // wrapped `pos + len` past the test, and the frame was sliced
            // backwards (the fuzzer's `image` target found it). `pos` is at
            // most the slice's length.
            #[allow(clippy::arithmetic_side_effects)]
            if len > bytes.len() - pos {
                return Err(cut_frame());
            }
            // Held to what is left, just above.
            #[allow(clippy::arithmetic_side_effects)]
            let frame = &bytes[start..pos + len];
            #[allow(clippy::arithmetic_side_effects)]
            {
                pos += len;
            }
            // `start` is at most `pos`.
            #[allow(clippy::arithmetic_side_effects)]
            let rest = bytes.len() - start;
            // The op matched before the frame changes anything, once: an op
            // of neither is refused with the store as it was, and each arm
            // counts the version it leaves dead.
            match op {
                OP_PUT => {
                    written_id(id)?;
                    let (seg, off) = self.copy_frame(frame, len, rest);
                    let loc = Loc {
                        seg,
                        off: off as u32,
                        len: len as u32,
                    };
                    if let Some(old) = self.index.insert(id, loc) {
                        // A tally of the store's bytes, at most `isize::MAX`.
                        #[allow(clippy::arithmetic_side_effects)]
                        {
                            self.dead_bytes += dead_frame(id, old);
                        }
                    }
                    if id >= self.next_id {
                        // Never `DocId::MAX`: `written_id` refused it above.
                        #[allow(clippy::arithmetic_side_effects)]
                        {
                            self.next_id = id + 1;
                        }
                    }
                }
                OP_DEL => {
                    if let Some(old) = self.index.remove(id) {
                        // A tally of the store's bytes, at most `isize::MAX`.
                        #[allow(clippy::arithmetic_side_effects)]
                        {
                            self.dead_bytes += dead_frame(id, old);
                        }
                    }
                    self.copy_frame(frame, len, rest);
                    // A tally of the store's bytes, at most `isize::MAX`.
                    #[allow(clippy::arithmetic_side_effects)]
                    {
                        self.dead_bytes += frame.len();
                    }
                }
                // A place in the record, which the file holds.
                #[allow(clippy::arithmetic_side_effects)]
                _ => return Err(unknown_op(op, at + start as u64)),
            }
            note(id);
            // A frame is a byte at least: at most the slice's length.
            #[allow(clippy::arithmetic_side_effects)]
            {
                count += 1;
            }
        }
        Ok(count)
    }

    /// A replayed frame, its payload `len` bytes at its end, copied into
    /// the active segment and counted: the segment and where the payload
    /// starts in it. `rest`: the bytes the load has left, this frame's
    /// first. Natively in each of `replay_noting`'s arms; the browser
    /// module holds it once, a call.
    #[cfg_attr(not(target_arch = "wasm32"), inline(always))]
    fn copy_frame(&mut self, frame: &[u8], len: usize, rest: usize) -> (u32, usize) {
        // `active`'s test here and its seal a call, once a segment: with
        // `active` in both arms, seal and all, it was a call every frame,
        // 16 instructions a frame more than the replay before, which
        // inlined it in one place (`fs::open_in_memory` of `file-open`'s
        // 100 000 rows, +1.3%); so, the same open counts 1.5% fewer. The
        // browser module calls `active` from its one copy: the test apart
        // grew it 122 bytes.
        #[cfg(not(target_arch = "wasm32"))]
        let seg = {
            let last = self.segments.len() - 1;
            match self.segments[last].data.len() < SEGMENT_MAX {
                true => &mut self.segments[last],
                false => self.active(),
            }
        };
        #[cfg(target_arch = "wasm32")]
        let seg = self.active();
        // A segment the load opens is sized for the records it will hold,
        // rather than grown by doubling past them.
        if seg.data.is_empty() {
            grow(&mut seg.data).reserve(rest.min(SEGMENT_MAX + len));
        }
        let off = seg.data.len() + (frame.len() - len);
        grow(&mut seg.data).extend_from_slice(frame);
        self.total_bytes += frame.len();
        (self.segments.len() as u32 - 1, off)
    }

    /// [`Self::replay_noting`] over records that stay where they are: the
    /// `len` bytes at `at` in `base`, the mapped file. The index points into
    /// the file and nothing is copied, so a record is read from pages the
    /// operating system brings in, and can drop again, rather than from
    /// memory the process holds.
    #[deny(clippy::arithmetic_side_effects)]
    pub fn replay_mapped(
        &mut self,
        base: &Base,
        at: u64,
        len: u64,
        note: &mut dyn FnMut(DocId),
    ) -> Result<usize> {
        let file: &[u8] = (**base).as_ref();
        // Checked: a record's place and length near 2^64 summed to an end
        // before its start, and a debug build panicked.
        let bytes = at
            .checked_add(len)
            .and_then(|end| file.get(usize::try_from(at).ok()?..usize::try_from(end).ok()?))
            .ok_or_else(|| Error::Corrupt("data record outside the mapped file".into()))?;
        // A frame's length held to a location's before one is cut to it.
        #[cfg(target_pointer_width = "64")]
        if bytes.len() > payload_most() {
            frames_fit(bytes)?;
        }
        let mut pos = 0usize;
        let mut count = 0usize;
        while pos < bytes.len() {
            let start = pos;
            let op = bytes[pos];
            // Past the byte just read: at most the slice's length.
            #[allow(clippy::arithmetic_side_effects)]
            {
                pos += 1;
            }
            let id = get_uvarint(bytes, &mut pos)?;
            let plen = len_at!(bytes, &mut pos);
            // Held to what is left, as in `replay_noting`.
            #[allow(clippy::arithmetic_side_effects)]
            if plen > bytes.len() - pos {
                return Err(cut_frame());
            }
            // The bookkeeping `append` does, with the payload left in place,
            // the op matched first as in `replay_noting`. The frame's length
            // is worked out in each arm: worked out before the match, beside
            // the start the refusal names, it took the register holding the
            // record's bytes, reloaded each frame -- an instruction a record
            // more, 100 000 an open of `file-open`'s 100 000 rows.
            match op {
                OP_PUT => {
                    written_id(id)?;
                    // The frame, held to what is left, in a tally of the
                    // store's bytes: at most `isize::MAX`.
                    #[allow(clippy::arithmetic_side_effects)]
                    {
                        self.total_bytes += pos + plen - start;
                    }
                    // A place in the record, which the file holds.
                    #[allow(clippy::arithmetic_side_effects)]
                    let loc = Loc::mapped(at + pos as u64, plen as u32);
                    if let Some(old) = self.index.insert(id, loc) {
                        // A tally of the store's bytes, at most `isize::MAX`.
                        #[allow(clippy::arithmetic_side_effects)]
                        {
                            self.dead_bytes += dead_frame(id, old);
                        }
                    }
                    if id >= self.next_id {
                        // Never `DocId::MAX`: `written_id` refused it above.
                        #[allow(clippy::arithmetic_side_effects)]
                        {
                            self.next_id = id + 1;
                        }
                    }
                }
                OP_DEL => {
                    if let Some(old) = self.index.remove(id) {
                        // A tally of the store's bytes, at most `isize::MAX`.
                        #[allow(clippy::arithmetic_side_effects)]
                        {
                            self.dead_bytes += dead_frame(id, old);
                        }
                    }
                    // The frame, held to what is left.
                    #[allow(clippy::arithmetic_side_effects)]
                    let frame_len = pos + plen - start;
                    // A tally of the store's bytes, at most `isize::MAX`.
                    #[allow(clippy::arithmetic_side_effects)]
                    {
                        self.total_bytes += frame_len;
                        self.dead_bytes += frame_len;
                    }
                }
                // A place in the record, which the file holds.
                #[allow(clippy::arithmetic_side_effects)]
                _ => return Err(unknown_op(op, at + start as u64)),
            }
            // Held to what is left, above.
            #[allow(clippy::arithmetic_side_effects)]
            {
                pos += plen;
            }
            note(id);
            // A frame is a byte at least: at most the slice's length.
            #[allow(clippy::arithmetic_side_effects)]
            {
                count += 1;
            }
        }
        let (_, stretches) = self.base.get_or_insert_with(|| (base.clone(), Vec::new()));
        stretches.push((at, pos as u64));
        Ok(count)
    }

    /// Points the store at the file a checkpoint has just written its image
    /// into, `at` where its data record's body starts. The image is the
    /// store's frames as they stand -- the mapped stretches, then the
    /// segments -- so each location moves by where its stretch or segment
    /// landed, and the new file is not read: walking its frames took 1.8 to
    /// 2.3 s of a 1 GB file's checkpoint, all of it under the write lock.
    // In the browser, where `Base` is a type of no value, the body is
    // unreachable, which is the point.
    #[allow(unreachable_code)]
    #[cfg_attr(target_arch = "wasm32", allow(unused_variables))]
    pub fn relocate_image(&mut self, base: &Base, at: u64) {
        let (stretches, segments, len) = self.image_starts();
        self.rebuild_ids();
        self.index
            .relocate(|_, l| Loc::mapped(at + image_place(l, &stretches, &segments), l.len));
        self.base = Some((base.clone(), vec![(at, len)]));
        self.segments = vec![Segment::default()];
    }

    /// Where each stretch of the mapped file -- by where it was in the file
    /// -- and each segment starts in an image of the store's frames as they
    /// stand ([`Self::write_image`]), and the image's length.
    fn image_starts(&self) -> (Vec<(u64, u64)>, Vec<u64>, u64) {
        let mut stretches: Vec<(u64, u64)> = Vec::new();
        let mut to = 0;
        if let Some((_, old)) = &self.base {
            for &(from, len) in old {
                stretches.push((from, to));
                to += len;
            }
        }
        let mut segments = Vec::with_capacity(self.segments.len());
        for s in &self.segments {
            segments.push(to);
            to += s.data.len() as u64;
        }
        (stretches, segments, to)
    }

    /// Appends to `out` an index of the data record an image writes of this
    /// store -- its frames as they stand, or with `live` the live ones
    /// framed afresh in id order ([`Self::write_live`]): the record's
    /// length, the bytes in it that are dead, and for each live document in
    /// id order its id less the one before, its payload's length, and where
    /// the payload starts less where it would if its frame followed the one
    /// before ([`after`]) -- nothing, as a record is written, and a byte a
    /// document for an image of 590-byte records where the offset itself
    /// took two. An open takes the locations from it ([`Self::adopt_index`])
    /// rather than walking the frames' heads, each of which says where the
    /// next one is: a chain of cache misses, 5.5 of a 14.2 ms open at
    /// 100 000 x 128.
    ///
    /// After the documents, where each `INDEX_SHARE` of them ends -- the
    /// byte of the index, the id and the place the next share counts from
    /// -- eight bytes each, and how many: each a share an open reads on a
    /// thread of its own ([`FRAMES_SPLIT`]).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn image_index(&self, live: bool, out: &mut Vec<u8>) {
        let (stretches, segments, len) = self.image_starts();
        let (len, dead) = match live {
            true => (self.live_len() as u64, 0),
            false => (len, self.dead_bytes as u64),
        };
        let from = out.len();
        out.push(FRAMES_SPLIT);
        put_uvarint(out, len);
        put_uvarint(out, dead);
        put_uvarint(out, self.index.len() as u64);
        let mut head = Vec::with_capacity(16);
        let (mut id_was, mut pos_was, mut to) = (0, 0, 0);
        let mut ends = Vec::with_capacity(self.index.len().div_ceil(INDEX_SHARE));
        for (written, (id, l)) in self.index.walk(0).enumerate() {
            if written > 0 && written % INDEX_SHARE == 0 {
                ends.push([(out.len() - from) as u64, id_was, pos_was]);
            }
            let pos = match live {
                true => {
                    head.clear();
                    head.push(OP_PUT);
                    put_uvarint(&mut head, id);
                    put_uvarint(&mut head, l.len as u64);
                    to += head.len() as u64;
                    let pos = to;
                    to += l.len as u64;
                    pos
                }
                false => image_place(l, &stretches, &segments),
            };
            put_uvarint(out, id - id_was);
            put_uvarint(out, l.len as u64);
            let expected = after(pos_was, id, l.len as u64);
            put_uvarint(out, crate::codec::zigzag(pos as i64 - expected as i64));
            (id_was, pos_was) = (id, pos + l.len as u64);
        }
        ends.push([(out.len() - from) as u64, id_was, pos_was]);
        for v in ends.iter().flatten() {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&(ends.len() as u32).to_le_bytes());
    }

    /// The most an image writes of this store, from its counts alone, no
    /// frame walked: its data record -- the live frames where `live`, as a
    /// compact of it writes them, else every frame -- and the index of
    /// their places behind its counter ([`Self::image_index`]), which a
    /// compact asks its volume room for (`Database::compact_room`). The
    /// index was left out, the first compact after an open counting none
    /// of it: 18 of a new file's 80.8 MB at 6 000 000 rows of one int,
    /// which met `ENOSPC` with the room the documents asked for.
    ///
    /// An entry is an id's step from the one before, a payload's length
    /// and a place's distance from where the entry before it ends, each a
    /// varint. A varint of `x >= 1` takes at most `1 + log2(x) / 7` bytes,
    /// a concave bound, so `n` of them summing to `s` take at most `n`
    /// times its value at `s / n`: the steps sum to the last id, below the
    /// counter, and the lengths to the payloads, within the data. A live
    /// frame is where the one before it ends, its distance 0, a byte; a
    /// frame of every one may be anywhere in the record, as many bytes as
    /// twice its length needs. At 6 000 000 ints it is 3.4 bytes an entry
    /// against the 3 written.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn image_bound(&self, live: bool) -> u64 {
        let n = self.index.len() as u64;
        let data = match live {
            true => self.live_bytes(),
            false => self.total_bytes,
        } as u64;
        // `n` varints of values at least 1 summing to `sum` at most.
        let varints = |sum: u64| match n {
            0 => 0,
            n => {
                let mean = (sum as f64 / n as f64).max(1.0);
                (n as f64 * (1.0 + mean.log2() / 7.0)).ceil() as u64
            }
        };
        let places = match live {
            true => n,
            false => n.saturating_mul(varint_len(data.saturating_mul(4).saturating_add(64))),
        };
        // The index's head -- its byte and three varints -- and the ends of
        // its shares, 24 bytes each, one at least, and their count.
        let ends = 31 + 24 * (n as usize).div_ceil(INDEX_SHARE).max(1) as u64 + 4;
        // The steps sum to the last id, below the counter, a first id of 0
        // taken as 1; each frame's head is 3 bytes at least, so the
        // lengths, each taken as 1 at least, sum to the data less 2 a frame.
        data.saturating_add(varints(self.next_id.max(n)))
            .saturating_add(varints(data.saturating_sub(2 * n)))
            .saturating_add(places)
            .saturating_add(ends)
    }

    /// Takes a data record's frames from its image's index
    /// ([`Self::image_index`]) rather than walking their heads, the record
    /// `len` bytes at `at` of the mapped file: `false`, the store untouched,
    /// where the index does not describe that record -- a store holding
    /// records already, another length, ids not ascending, a payload past
    /// the record's end, bytes left over -- and the caller walks it.
    #[cfg(not(target_arch = "wasm32"))]
    #[deny(clippy::arithmetic_side_effects)]
    pub fn adopt_index(&mut self, base: &Base, at: u64, len: u64, index: &[u8]) -> bool {
        if !self.index.is_empty() || self.base.is_some() || self.total_bytes != 0 {
            return false;
        }
        // The documents' part, and the shares' ends behind it where the
        // index carries them.
        let (docs, ends) = match index.first() {
            Some(&FRAMES_MARK) => (index, &[][..]),
            Some(&FRAMES_SPLIT) => {
                let Some((index, &k)) = index.split_last_chunk::<4>() else {
                    return false;
                };
                let k = u32::from_le_bytes(k);
                let Some(from) = (k as usize)
                    .checked_mul(24)
                    .and_then(|t| index.len().checked_sub(t))
                else {
                    return false;
                };
                index.split_at(from)
            }
            _ => return false,
        };
        let mut p = 1;
        let (Some(whole), Some(dead), Some(count)) = (
            uvarint(docs, &mut p),
            uvarint(docs, &mut p),
            uvarint(docs, &mut p),
        ) else {
            return false;
        };
        if whole != len || dead > len {
            return false;
        }
        // Read on every core where the shares say where each starts and
        // the ids leave no room for the sparse map, and in turn where not
        // -- or where they say wrong, the index then judged whole as it
        // always was.
        let shares = (ends.len() > 1)
            .then(|| adopt_shares(docs, p, ends, count, at, len))
            .flatten();
        let Some((fresh, last)) = shares.or_else(|| adopt_in_turn(docs, p, count, at, len)) else {
            return false;
        };
        self.index = fresh;
        self.total_bytes = len as usize;
        self.dead_bytes = dead as usize;
        // The last id read, never `DocId::MAX` (`index_entry`).
        #[allow(clippy::arithmetic_side_effects)]
        let next = last + 1;
        self.next_id = self.next_id.max(next);
        self.base = Some((base.clone(), vec![(at, len)]));
        true
    }

    /// [`Self::relocate_image`] for the image [`Self::write_live`] wrote: the
    /// live documents alone, in `iter`'s order, each a put -- so each lands
    /// where the frames before it end.
    // In the browser, where `Base` is a type of no value, the body is
    // unreachable, which is the point.
    #[allow(unreachable_code)]
    pub fn relocate_live(&mut self, base: &Base, at: u64) {
        self.rebuild_ids();
        let mut head = Vec::with_capacity(16);
        let mut to = at;
        self.index.relocate(|id, l| {
            head.clear();
            head.push(OP_PUT);
            put_uvarint(&mut head, id);
            put_uvarint(&mut head, l.len as u64);
            to += head.len() as u64;
            let moved = Loc::mapped(to, l.len);
            to += l.len as u64;
            moved
        });
        self.total_bytes = (to - at) as usize;
        self.dead_bytes = 0;
        self.base = Some((base.clone(), vec![(at, to - at)]));
        self.segments = vec![Segment::default()];
    }

    /// Takes the records the segments hold in from the file, and lets the
    /// segments go: the file holds each run of this store's frames a record
    /// appended since it was last read or rewritten, `(length, place)` in
    /// `landed`, in the order they were appended. Held until a restart or a
    /// compact, the documents written since the open were 787 MB of 250 000
    /// 768-dim ones, beside the 768 MB of their vectors the graph holds. The
    /// file holds the same bytes, so a document reads the same from it;
    /// `base` maps it as far as it now goes.
    ///
    /// `landed` has to account for every frame the segments hold, in order,
    /// or nothing moves and `false` comes back: frames no record of the file
    /// holds -- a compact's, built in memory -- stay where they are, and so
    /// do the ones after them, whose place in an image comes after theirs.
    /// Either way the store reads from `base`, the same file mapped further.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn hand_over(&mut self, base: &Base, landed: &[(u64, u64)]) -> bool {
        self.hand_over_keeping(base, landed, 0).is_some()
    }

    /// [`Self::hand_over`], saying where the segments' frames went
    /// ([`Moved`]) and how many stretches the store held once it took the
    /// first `keep` runs in -- a block's spill hands over the records that
    /// landed before the block with its own frames, and a rollback keeps
    /// the ones before it ([`Mark::spilled`]).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn hand_over_keeping(
        &mut self,
        base: &Base,
        landed: &[(u64, u64)],
        keep: usize,
    ) -> Option<(Moved, usize)> {
        let moved = self.landed_places(landed);
        if let Some((b, _)) = &mut self.base {
            *b = base.clone();
        }
        let moved = moved?;
        let mut starts = Vec::with_capacity(self.segments.len());
        let mut to = 0;
        for s in &self.segments {
            starts.push(to);
            to += s.data.len() as u64;
        }
        let kept = self.base.as_ref().map_or(0, |(_, s)| s.len());
        if landed.is_empty() {
            let runs = Vec::new();
            return Some((Moved { starts, runs }, kept));
        }
        for (id, loc) in moved {
            self.index.insert(id, loc);
        }
        let (_, stretches) = self.base.get_or_insert_with(|| (base.clone(), Vec::new()));
        let mut kept = stretches.len();
        for (k, &(len, at)) in landed.iter().enumerate() {
            if len > 0 {
                // Never across `keep`: a rollback cuts the stretches there.
                match stretches.last_mut() {
                    Some(last) if last.0 + last.1 == at && k != keep => last.1 += len,
                    _ => stretches.push((at, len)),
                }
            }
            if k + 1 == keep {
                kept = stretches.len();
            }
        }
        self.segments = vec![Segment::default()];
        let runs = landed.to_vec();
        Some((Moved { starts, runs }, kept))
    }

    /// Whether runs of these lengths account for every frame the segments
    /// hold, in order: what [`Self::hand_over`] asks before anything moves,
    /// asked before the records are written.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn would_hand_over(&self, lens: &[u64]) -> bool {
        let runs: Vec<(u64, u64)> = lens.iter().map(|&l| (l, 0)).collect();
        self.landed_places(&runs).is_some()
    }

    /// Where in the file each document the segments hold its version of
    /// goes, by [`Self::hand_over`]'s `landed`; `None` where the runs do not
    /// account for the segments frame for frame. Nothing moves here: a run
    /// that fails half way leaves the store as it was.
    #[cfg(not(target_arch = "wasm32"))]
    fn landed_places(&self, landed: &[(u64, u64)]) -> Option<Vec<(DocId, Loc)>> {
        let held: u64 = self.segments.iter().map(|s| s.data.len() as u64).sum();
        if landed.iter().map(|l| l.0).sum::<u64>() != held {
            return None;
        }
        let mut moved = Vec::new();
        let (mut s, mut o) = (0usize, 0usize);
        for &(len, at) in landed {
            let (mut left, mut at) = (len as usize, at);
            while left > 0 {
                // A run a seal split goes on at the start of the next
                // segment: a frame is never split, `append` seals first.
                while s < self.segments.len() && o == self.segments[s].data.len() {
                    (s, o) = (s + 1, 0);
                }
                let seg = self.segments.get(s)?;
                let n = left.min(seg.data.len() - o);
                let run = &seg.data[o..o + n];
                let mut p = 0;
                while p < n {
                    let op = run[p];
                    p += 1;
                    let id = get_uvarint(run, &mut p).ok()?;
                    let plen = get_uvarint(run, &mut p).ok()? as usize;
                    if p + plen > n {
                        return None;
                    }
                    // The version the store reads is this one: a later
                    // write of the id points elsewhere, and a delete
                    // nowhere.
                    let was = Loc {
                        seg: s as u32,
                        off: (o + p) as u32,
                        len: plen as u32,
                    };
                    if op == OP_PUT && self.index.get(id) == Some(was) {
                        moved.push((id, Loc::mapped(at + p as u64, plen as u32)));
                    }
                    p += plen;
                }
                (o, left, at) = (o + n, left - n, at + n as u64);
            }
        }
        Some(moved)
    }

    /// The store as it stands, for a long read to run on once the lock is
    /// let go ([`crate::engine::Pinned`]): the id index copied, the
    /// segments and the mapped file shared -- a write copies the open
    /// segment the first time it appends to it while a pin holds it, and a
    /// handover or a compact lets go of what the pin still reads -- and the
    /// stretches left out. They say where the records are for an image to
    /// write them, which a read never does, and a tail of single writes
    /// held 16 bytes of them a write.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn pinned(&self) -> Store {
        self.pinned_with(self.index.clone())
    }

    /// The store as [`Self::pinned`] takes it, with the id index `index`.
    #[cfg(not(target_arch = "wasm32"))]
    fn pinned_with(&self, index: IdIndex) -> Store {
        Store {
            segments: self.segments.clone(),
            base: self.base.as_ref().map(|(b, _)| (b.clone(), Vec::new())),
            index,
            next_id: self.next_id,
            dead_bytes: self.dead_bytes,
            total_bytes: self.total_bytes,
            dropped: self.dropped.clone(),
            cleared: Vec::new(),
        }
    }

    /// [`Self::pinned`] of the documents `ids` alone, those of them the
    /// store holds: the id index of a few rows rather than a copy of the
    /// whole one, for a read of those rows on a pin ([`crate::engine::Pinned`]).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn pinned_rows(&self, ids: &[DocId]) -> Store {
        let mut index = IdIndex::default();
        for &id in ids {
            if let Some(at) = self.index.get(id) {
                index.insert(id, at);
            }
        }
        self.pinned_with(index)
    }

    /// What [`Self::pinned`] copies, the id index, and the list of the ids
    /// below the floor where the index has not sorted it: the copy's first
    /// walk sorts it there, an id and a location each, and the sparse ids
    /// where no walk left them in order. Left out, a pin of an index whose
    /// adds had let its list go held 20 bytes an id more than its budget
    /// was charged.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn pinned_bytes(&self) -> usize {
        use std::mem::size_of;
        let unsorted = (self.index.under.as_deref())
            .filter(|u| u.sorted.get().is_none())
            .map_or(0, |u| u.map.len());
        let unordered = match self.index.order.get() {
            Some(_) => 0,
            None => self.index.sparse.len(),
        };
        self.index.bytes()
            + unsorted * (size_of::<DocId>() + size_of::<Loc>())
            + unordered * size_of::<DocId>()
    }

    /// A store the rewrite wrote no data record for: nothing live, and no
    /// hold on the file it read from.
    pub fn let_go(&mut self) {
        self.base = None;
        self.segments = vec![Segment::default()];
        self.total_bytes = 0;
        self.dead_bytes = 0;
    }

    /// Moves the live records into fresh segments and drops the tombstones.
    /// The image the file gets is written from the store afterwards; one
    /// built here too was a second copy of the live data, thrown away.
    pub fn compact(&mut self) -> Result<()> {
        *self = self.compacted(|_| Ok(()))?;
        Ok(())
    }

    /// The live records in a fresh store, the dead ones left behind, each
    /// value at a dropped place a `null` ([`Self::reclaim`]) -- and `self`
    /// untouched, so the database goes on using it while a maintenance
    /// builds beside it. `ask` is told before each document the payload
    /// bytes copied so far, as [`Self::reclaim`]'s is: a compact beside a
    /// database held in memory copies it whole here.
    pub fn compacted(&self, mut ask: impl FnMut(u64) -> Result<()>) -> Result<Store> {
        let mut fresh = Store::new();
        fresh.next_id = self.next_id;
        fresh.dropped.clone_from(&self.dropped);
        fresh.cleared.clone_from(&self.dropped);
        let reclaims = self.reclaims();
        let mut out = Vec::new();
        #[cfg(not(all(target_arch = "wasm32", feature = "statements")))]
        fresh.reserve(self.index.len());
        // Up to the last id: with room for as many as there are, a table some of
        // whose first rows were deleted outgrew it.
        #[cfg(all(target_arch = "wasm32", feature = "statements"))]
        if self.ids_near() {
            fresh.reserve(self.next_id as usize);
        }
        let mut copied = 0u64;
        for (id, loc) in self.index.walk(0) {
            ask(copied)?;
            copied += loc.len as u64;
            let payload = self.payload(loc)?;
            // The walk that copies nothing first, natively: the browser
            // module compacts when its page asks, and is smaller without it.
            let changed = reclaims
                && (cfg!(target_arch = "wasm32")
                    || crate::schema::reclaims(&self.dropped, payload))
                && crate::schema::reclaim(&self.dropped, payload, &mut out);
            match changed {
                true => fresh.append(OP_PUT, id, &out),
                false => fresh.append(OP_PUT, id, payload),
            };
        }
        // Laid out as main's copy lays it, from 1, and cut as an open's is.
        fresh.rebuild_ids();
        Ok(fresh)
    }

    /// Bytes [`Self::write_image`] writes: the record bytes this store
    /// holds, mapped and in memory together.
    pub fn image_len(&self) -> usize {
        self.total_bytes
    }

    /// Bytes [`Self::write_live`] writes. Counted rather than taken from
    /// [`Self::live_bytes`], which is the same for every frame a writer here
    /// makes: a file's frame may hold a varint longer than the shortest,
    /// which `dead_bytes` counts as the shortest, and a length that is off
    /// makes the record after the data one unreadable.
    pub fn live_len(&self) -> usize {
        let mut head = Vec::with_capacity(16);
        let mut total = 0usize;
        for (id, loc) in self.index.walk(0) {
            head.clear();
            head.push(OP_PUT);
            put_uvarint(&mut head, id);
            put_uvarint(&mut head, loc.len as u64);
            total += head.len() + loc.len as usize;
        }
        total
    }

    /// The live records, framed afresh, in id order: what `compact` writes
    /// into the new file ([`Self::compact_live`]), walked by id, nothing
    /// gathered in memory on the way.
    pub fn write_live(&self, out: &mut dyn crate::engine::ImageOut) -> Result<()> {
        let mut head = Vec::with_capacity(16);
        for (id, loc) in self.index.walk(0) {
            let payload = self.payload(loc)?;
            head.clear();
            head.push(OP_PUT);
            put_uvarint(&mut head, id);
            put_uvarint(&mut head, payload.len() as u64);
            #[cfg(all(target_arch = "wasm32", feature = "statements"))]
            if let Some(kept) = self.frame_kept(loc, &head) {
                out.write_kept(kept)?;
                continue;
            }
            out.write(&head)?;
            out.write(payload)?;
        }
        Ok(())
    }

    /// The frame of the record at `loc` where it lies, `head` before its
    /// payload as [`Self::write_live`] would write it, for a Durable Object's
    /// image to hold rather than copy ([`Self::write_image`]): the live
    /// records copied beside the store were the largest part of an image, and
    /// what it had no room for near the memory's end. None for one too short
    /// to be worth its place in the image's list.
    #[cfg(all(target_arch = "wasm32", feature = "statements"))]
    fn frame_kept(&self, loc: Loc, head: &[u8]) -> Option<crate::engine::Kept> {
        if loc.len < 128 {
            return None;
        }
        let (whole, off) = match loc.seg & MAPPED != 0 {
            true => {
                let at = ((loc.seg & !MAPPED) as u64) << 32 | loc.off as u64;
                (&self.base.as_ref()?.0, at as usize)
            }
            false => (&self.segments.get(loc.seg as usize)?.data, loc.off as usize),
        };
        let at = off.checked_sub(head.len())?;
        (whole.get(at..off)? == head).then(|| crate::engine::Kept {
            whole: whole.clone(),
            at,
            len: head.len().saturating_add(loc.len as usize),
        })
    }

    /// Whether a compact's copy lays the ids out in an array, the first within the
    /// gap it begins over and the rest near one another.
    #[cfg(all(target_arch = "wasm32", feature = "statements"))]
    fn ids_near(&self) -> bool {
        let first = self.index.walk(0).next().map_or(0, |(id, _)| id);
        first <= MAX_DENSE_GAP && self.next_id <= 4 * self.index.len() as u64
    }

    /// The bytes a compact's copy lays the ids out in: 12 an id of the array's, or
    /// a map's as it doubles, 25 a slot beside half of them. In the map a table
    /// of 300 000 whose first quarter was deleted took 9.8 MB for the 2.7 of its
    /// ids, asked of nothing, and its compact stopped the module.
    #[cfg(all(target_arch = "wasm32", feature = "statements"))]
    pub(crate) fn ids_room(&self) -> usize {
        match self.ids_near() {
            true => self.next_id as usize * 12,
            false => (self.index.len() * 8 / 7).next_power_of_two() * 38,
        }
    }

    /// Whether a compact in a Durable Object's module has anything to win of
    /// the store: dead records, or values of a dropped field. The rest is
    /// copied for nothing, with no room for it near the memory's end.
    #[cfg(all(target_arch = "wasm32", feature = "statements"))]
    pub(crate) fn worth_compacting(&self) -> bool {
        self.dead_bytes > 0 || self.reclaims()
    }

    /// The bytes the store's own segments hold of the memory, and the bytes of
    /// the image a load kept where it reads records from one, which every store
    /// it made shares (`Database::frames_held`).
    #[cfg(all(target_arch = "wasm32", feature = "statements"))]
    pub(crate) fn frames_held(&self) -> (usize, usize) {
        let own = self.segments.iter().map(|s| s.data.capacity()).sum();
        (own, self.base.as_ref().map_or(0, |(b, _)| b.capacity()))
    }

    /// [`Self::write_live`]'s bytes into a compact's file: where `out` asks
    /// for them in turn -- the old file past the page cache ([`in_turn`]) --
    /// read from the old file's start to its end, else walked by id. A
    /// method apart from `write_live`, which an image a pin sends calls
    /// alone: the check inlined beside its loop there cost the loop a
    /// register, a pinned image of 10 000 rows 19 000 to 25 000 instructions
    /// more (macOS's counts).
    pub fn compact_live(&self, out: &mut dyn crate::engine::ImageOut) -> Result<()> {
        #[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
        if self.wrote_in_turn(out)? {
            return Ok(());
        }
        self.write_live(out)
    }

    /// Whether the records are read from a mapped file rather than held in
    /// memory (`fs::open_mapped`).
    pub fn is_mapped(&self) -> bool {
        self.base.is_some()
    }

    /// The mapped file the records are read from, as a reader is handed it
    /// (`fs::tests`, whose readers' tests are a 64-bit Unix's).
    #[cfg(all(test, unix, target_pointer_width = "64"))]
    pub(crate) fn mapped_base(&self) -> Option<&Base> {
        self.base.as_ref().map(|(b, _)| b)
    }

    /// The records, written into `out` rather than gathered into a `Vec`:
    /// what a checkpoint of a large collection would otherwise hold beside
    /// the data.
    pub fn write_image(&self, out: &mut dyn crate::engine::ImageOut) -> Result<()> {
        // Held rather than copied in the browser: an image taken a chunk at
        // a time held every chunk of it beside the rows until the first was
        // stored, 30 MB of 50 000 128-dim rows.
        #[cfg(target_arch = "wasm32")]
        {
            use crate::engine::Kept;
            if let Some((base, stretches)) = &self.base {
                for &(at, len) in stretches {
                    let (at, len) = (at as usize, len as usize);
                    out.write_kept(Kept {
                        whole: base.clone(),
                        at,
                        len,
                    })?;
                }
            }
            for s in &self.segments {
                let len = s.data.len();
                out.write_kept(Kept {
                    whole: s.data.clone(),
                    at: 0,
                    len,
                })?;
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            if let Some((base, stretches)) = &self.base {
                let file: &[u8] = (**base).as_ref();
                for &(at, len) in stretches {
                    out.write(&file[at as usize..(at + len) as usize])?;
                }
            }
            for s in &self.segments {
                out.write(s.data.as_slice())?;
            }
        }
        Ok(())
    }

    /// Byte image of the whole store (to persist or to move it).
    pub fn image(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.total_bytes);
        // The records left in the mapped file came first; the segments hold
        // what was written after the file was opened.
        if let Some((base, stretches)) = &self.base {
            let file: &[u8] = (**base).as_ref();
            for &(at, len) in stretches {
                out.extend_from_slice(&file[at as usize..(at + len) as usize]);
            }
        }
        for s in &self.segments {
            out.extend_from_slice(s.data.as_slice());
        }
        out
    }
}

#[cfg(test)]
mod tests {
    thread_local! {
        /// Natively a test's stand-in for the browser module's memory with
        /// no room to grow an array: `grow` answers `false`, as
        /// [`super::doubled_or_short`] does there.
        pub(super) static NO_ROOM: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    /// An id the array has no room to grow to goes apart, and is found,
    /// written over, moved in and taken out as any other: the id index's
    /// next ids then grow over it, refused too, the array left as it was,
    /// and once there is room the array takes them all in.
    #[test]
    fn an_id_the_array_cannot_grow_to_goes_apart() {
        let at = |off: u32| Loc {
            seg: 0,
            off,
            len: 1,
        };
        let mut ix = IdIndex::default();
        for id in 1..=4u64 {
            ix.insert(id, at(id as u32));
        }
        let cap = ix.dense.capacity();
        NO_ROOM.with(|r| r.set(true));
        for id in (cap as u64 + 1)..=(cap as u64 + 3) {
            assert_eq!(ix.insert(id, at(id as u32)), None);
        }
        assert_eq!(ix.insert(cap as u64 + 2, at(99)), Some(at(cap as u32 + 2)));
        assert_eq!(
            (ix.dense.len(), ix.dense.capacity(), ix.sparse.len()),
            (cap, cap, 3)
        );
        assert_eq!(ix.remove(cap as u64 + 3), Some(at(cap as u32 + 3)));
        NO_ROOM.with(|r| r.set(false));
        ix.insert(cap as u64 + 4, at(7));
        assert_eq!(ix.sparse.len(), 0, "taken into the array");
        let want = [
            (1, Some(at(1))),
            (cap as u64 + 1, Some(at(cap as u32 + 1))),
            (cap as u64 + 2, Some(at(99))),
            (cap as u64 + 3, None),
            (cap as u64 + 4, Some(at(7))),
        ];
        for (id, loc) in want {
            assert_eq!(ix.get(id), loc, "{id}");
        }
        assert_eq!(ix.len(), cap + 3);

        let mut m = DocMap::default();
        for id in 1..=4u64 {
            m.insert(id, id as u32);
        }
        let cap = m.dense.capacity() as u64;
        NO_ROOM.with(|r| r.set(true));
        assert_eq!(m.insert(cap + 2, 9), None);
        assert_eq!(m.insert(cap + 2, 10), Some(9));
        assert_eq!(
            (m.dense.len() as u64, m.get(cap + 2), m.len()),
            (cap, 10, 5)
        );
        NO_ROOM.with(|r| r.set(false));
        assert_eq!(m.insert(cap + 1, 8), None);
        assert!(m.dense.len() as u64 > cap);
        assert_eq!((m.get(cap + 1), m.get(cap + 2), m.len()), (8, 10, 6));
        assert_eq!(m.remove(cap + 2), Some(10));
        assert_eq!((m.get(cap + 2), m.len()), (0, 5));
    }
    use super::*;
    use crate::schema::Field;
    use crate::value::DataType;

    /// [`Store::image_bound`] holds what an image writes of a store -- its
    /// data record and the index behind its counter -- live or whole, for
    /// every shape of ids, lengths and dead frames: a store its counts
    /// alone bound, and near what it writes where its documents are many
    /// and small, the case that met `ENOSPC`.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn an_image_bound_holds_what_the_image_writes() {
        let written = |s: &Store, live: bool| {
            let mut index = Vec::new();
            s.image_index(live, &mut index);
            let data = match live {
                true => s.live_len(),
                false => s.image_len(),
            };
            (data + index.len()) as u64
        };
        let mut shapes: Vec<(&str, Store)> = Vec::new();
        shapes.push(("empty", Store::new()));
        let mut ints = Store::new();
        for id in 1..=200_000u64 {
            ints.append(OP_PUT, id, &(id as i64).to_le_bytes()[..3]);
        }
        shapes.push(("dense small", ints));
        let mut sparse = Store::new();
        for id in (1..=4_000u64).map(|i| i * 1_000_003) {
            sparse.append(OP_PUT, id, &[7; 40]);
        }
        shapes.push(("sparse ids", sparse));
        let mut big = Store::new();
        for id in 1..=300u64 {
            big.append(OP_PUT, id, &vec![1; 70_000 + id as usize]);
        }
        shapes.push(("large payloads", big));
        // Written over out of order and deleted: every live frame moved
        // to the end, its place far from where the one before it ends.
        let mut churned = Store::new();
        for id in 1..=50_000u64 {
            churned.append(OP_PUT, id, &[3; 20]);
        }
        for id in (1..=50_000u64).rev().step_by(3) {
            churned.append(OP_PUT, id, &[4; 25]);
        }
        for id in (2..=50_000u64).step_by(7) {
            churned.append(OP_DEL, id, &[]);
        }
        shapes.push(("churned", churned));
        for (shape, s) in &shapes {
            for live in [true, false] {
                let (bound, wrote) = (s.image_bound(live), written(s, live));
                assert!(bound >= wrote, "{shape}, live {live}: {bound} < {wrote}");
            }
        }
        // Many small documents, compacted: within a tenth of the
        // documents' bytes of what is written.
        let s = &shapes[1].1;
        let (bound, wrote) = (s.image_bound(true), written(s, true));
        assert!(
            bound - wrote < s.live_len() as u64 / 10,
            "{bound} against {wrote} written"
        );
    }

    /// A mapped record whose place and length sum past 2^64 is outside the
    /// file, refused before a byte is read: added unchecked, the sum
    /// panicked in a debug build, and in a release one wrapped to an end
    /// before the start, which `get` refused only as an empty range.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_mapped_record_summing_past_2_64_is_outside_the_file() {
        let base: Base = std::sync::Arc::new(vec![0u8; 64]);
        for (at, len) in [(u64::MAX - 1, 4), (4, u64::MAX), (u64::MAX, u64::MAX)] {
            let mut store = Store::new();
            match store.replay_mapped(&base, at, len, &mut |_| {}) {
                Err(Error::Corrupt(m)) => assert_eq!(m, "data record outside the mapped file"),
                other => panic!("{at} + {len}: {other:?}"),
            }
        }
        // Within the file, the same call reads: an empty record, no frame.
        assert_eq!(
            Store::new()
                .replay_mapped(&base, 60, 0, &mut |_| {})
                .unwrap(),
            0
        );
    }

    /// limits.html's "document payload": a write takes a payload of
    /// `u32::MAX` bytes and refuses one more, a query error naming the
    /// bound; a frame read off a file or a primary's record past it is
    /// damage. A location is three `u32`s, the length one of them. The
    /// engine's refusals, before a write changes anything, are driven at a
    /// bound a test's thread holds payloads to
    /// (`engine::unwinding::torn::a_document_past_a_frames_length_is_refused_and_its_block_put_back`).
    #[cfg(target_pointer_width = "64")]
    #[test]
    fn a_payload_of_u32_max_bytes_is_taken_and_one_more_refused() {
        assert_eq!(std::mem::size_of::<Loc>(), 12);
        let most = Loc::EMPTY.len.wrapping_sub(1) as usize;
        assert_eq!(
            (most, MAX_PAYLOAD, payload_most()),
            (u32::MAX as usize, most, most)
        );
        assert_eq!(payload_fits(MAX_PAYLOAD), Ok(()));
        assert_eq!(frame_fits(MAX_PAYLOAD), Ok(()));
        assert_eq!(
            payload_fits(MAX_PAYLOAD + 1),
            Err(Error::Query(
                "a document is at most 4294967295 bytes encoded, a u32's length, not 4294967296"
                    .into()
            ))
        );
        assert_eq!(
            frame_fits(MAX_PAYLOAD + 1),
            Err(Error::Corrupt(
                "a frame puts a payload of 4294967296 bytes, past the 4294967295 a write takes"
                    .into()
            ))
        );
    }

    fn schema() -> Schema {
        Schema::new(
            "t",
            vec![
                Field::new("a", DataType::Text),
                Field::new("b", DataType::Int),
            ],
        )
        .unwrap()
    }

    /// A field added after a document was written reads `null` where its
    /// payload ends, by every way a field is read; a dropped place is
    /// passed over by all of them, and a payload cut inside a value is
    /// still refused.
    #[test]
    fn a_payload_ends_early_and_a_dropped_place_is_passed_over() {
        let mut st = Store::new();
        let mut doc = Document::default();
        doc.set("a", Value::Text("x".into()));
        doc.set("b", Value::Int(7));
        st.append(OP_PUT, 1, &Store::encode_doc(&schema(), &doc));
        // `b` dropped, then `c` added: `a` at 0, a dropped place at 1, `c`
        // at 2, where the payload has ended.
        let mut later = schema();
        later.fields.remove(1);
        later.dropped = vec![1];
        later.fields.push(Field::new("c", DataType::Int));
        st.set_dropped(&later.dropped);
        let read = st.read(&later, 1).unwrap().unwrap();
        assert_eq!(read.get("a"), Some(&Value::Text("x".into())));
        assert_eq!(read.get("c"), Some(&Value::Null));
        assert_eq!(st.read_field(1, 1).unwrap(), Some(Value::Null));
        assert_eq!(st.read_field(1, 0).unwrap(), Some(Value::Text("x".into())));
        let mut out = Vec::new();
        let places: Vec<usize> = (0..2).map(|p| later.place(p)).collect();
        assert_eq!(places, [0, 2]);
        assert!(st.read_fields(1, &places, &mut out).unwrap());
        assert_eq!(out, [Value::Text("x".into()), Value::Null]);
        // Written now, the dropped place is a null and `c` is where it reads.
        let mut doc = Document::default();
        doc.set("a", Value::Text("y".into()));
        doc.set("c", Value::Int(3));
        let payload = Store::encode_doc(&later, &doc);
        assert_eq!(payload[3], crate::codec::TAG_NULL);
        st.append(OP_PUT, 2, &payload);
        assert_eq!(st.read_field(2, 1).unwrap(), Some(Value::Int(3)));
        assert_eq!(
            later.read_doc(2, &payload).unwrap().get("c"),
            Some(&Value::Int(3))
        );
        // Read passing a dropped place's `null` by its byte, or its value
        // where one was written before the drop: the same values. Their
        // stored bytes are those values' encodings, a field the payload
        // ends before a `null`'s byte as the write of it now holds.
        for id in [1, 2] {
            let (mut plain, mut passing) = (Vec::new(), Vec::new());
            assert!(st.read_fields(id, &places, &mut plain).unwrap());
            assert!(st.read_fields_passing(id, &places, &mut passing).unwrap());
            assert_eq!(plain, passing, "{id}");
            #[cfg(not(target_arch = "wasm32"))]
            {
                let mut bytes = Vec::new();
                assert!(st.field_bytes(id, &places, &mut bytes).unwrap());
                let encoded: Vec<Vec<u8>> = (plain.iter())
                    .map(|v| {
                        let mut b = Vec::new();
                        crate::codec::encode_value(&mut b, v);
                        b
                    })
                    .collect();
                assert_eq!(bytes, encoded, "{id}");
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        assert!(!st.field_bytes(3, &places, &mut Vec::new()).unwrap());
        assert!(!crate::schema::reclaims(&later.dropped, &payload));
        assert!(crate::schema::reclaims(
            &later.dropped,
            st.raw(1).unwrap().unwrap()
        ));
        // Reclaimed, the value at the place is gone and the place stays:
        // the payload ends where a write's would, every value read as it
        // was. The one written now holds a `null` there already, as
        // nothing to reclaim.
        let mut reclaimed = Vec::new();
        let before = st.raw(1).unwrap().unwrap();
        assert!(crate::schema::reclaim(
            &later.dropped,
            before,
            &mut reclaimed
        ));
        // `a` alone: the dropped place ended the payload.
        assert_eq!(reclaimed, before[..3]);
        assert_eq!(
            later.read_doc(1, &reclaimed).unwrap(),
            later.read_doc(1, before).unwrap()
        );
        let mut nothing = Vec::new();
        assert!(!crate::schema::reclaim(
            &later.dropped,
            &payload,
            &mut nothing
        ));
        assert!(nothing.is_empty());
        let compacted = st.compacted(|_| Ok(())).unwrap();
        assert_eq!(compacted.raw(1).unwrap().unwrap(), reclaimed);
        assert_eq!(compacted.raw(2).unwrap().unwrap(), payload);
        assert!(!compacted.reclaims());
        // A payload cut inside a value is no field added after it.
        let cut = &payload[..payload.len() - 1];
        assert!(later.read_doc(2, cut).is_err());
    }

    /// A stored vector's count is held to the bytes it lies in without
    /// overflowing: `n * 4` of 2^62 overflowed where an open restoring a
    /// graph read the documents' vectors (the fuzzer's `image` target, its
    /// input the target's seed `vector-count-past-usize`), and wrapped in a
    /// release build to a few bytes, the count then reserved whole. Each
    /// is refused as a vector outside the segment; one that fits is read.
    #[test]
    fn a_stored_vectors_count_past_its_bytes_is_refused() {
        use crate::codec::{put_uvarint, TAG_VECTOR, TAG_VECTOR_F16};
        let mut st = Store::new();
        let mut id = 0;
        for tag in [TAG_VECTOR, TAG_VECTOR_F16] {
            for n in [1u64 << 62, 1 << 63, u64::MAX, 5] {
                let mut payload = vec![tag];
                put_uvarint(&mut payload, n);
                payload.extend_from_slice(&[0; 8]);
                id += 1;
                st.append(OP_PUT, id, &payload);
                let read = st.read_vector_into(id, 0, &mut Vec::new());
                assert!(
                    matches!(&read, Err(Error::Corrupt(m)) if m == "vector outside the segment"),
                    "{tag} {n}: {read:?}"
                );
            }
            let mut payload = vec![tag];
            put_uvarint(&mut payload, 2);
            payload.extend_from_slice(&[0; 8]);
            id += 1;
            st.append(OP_PUT, id, &payload);
            let mut out = Vec::new();
            assert!(st.read_vector_into(id, 0, &mut out).unwrap());
            assert_eq!(out, [0.0, 0.0]);
        }
    }

    #[test]
    fn a_schema_writes_its_dropped_places_and_reads_them_back() {
        let mut s = schema();
        s.fields.remove(0);
        s.dropped = vec![0];
        s.fields.push(Field::new("c", DataType::Text));
        let bytes = s.encode();
        assert_eq!(Schema::decode(&bytes, &mut 0).unwrap(), s);
        assert_eq!((s.place(0), s.place(1), s.width()), (1, 2, 3));
    }

    #[test]
    fn put_read_delete_replay() {
        let sc = schema();
        let mut st = Store::new();
        let id = st.allocate_id().unwrap();
        let doc = Document {
            id,
            fields: vec![
                ("a".into(), Value::Text("x".into())),
                ("b".into(), Value::Int(7)),
            ],
        };
        st.append(OP_PUT, id, &Store::encode_doc(&sc, &doc));
        assert_eq!(
            st.read(&sc, id).unwrap().unwrap().get("b"),
            Some(&Value::Int(7))
        );
        // field-level read
        assert_eq!(st.read_field(id, 1).unwrap(), Some(Value::Int(7)));

        let image = st.image();
        let mut st2 = Store::new();
        st2.replay(&image).unwrap();
        assert_eq!(st2.len(), 1);

        st.append(OP_DEL, id, &[]);
        assert_eq!(st.len(), 0);
    }

    /// limits.html's "gap in an externally given id": an id at most 4 096
    /// past the dense array's end grows it, one further goes into the
    /// sparse map -- a path, not a refusal: either way the id is found.
    #[test]
    fn a_gap_of_4096_grows_the_dense_array_and_one_more_does_not() {
        let at = Loc {
            seg: 0,
            off: 0,
            len: 1,
        };
        let mut ix = IdIndex::default();
        ix.insert(1, at);
        ix.insert(1 + MAX_DENSE_GAP, at);
        assert_eq!(
            (ix.dense.len() as u64, ix.sparse.len()),
            (1 + MAX_DENSE_GAP, 0)
        );
        let far = 2 + 2 * MAX_DENSE_GAP;
        ix.insert(far, at);
        assert_eq!(
            (ix.dense.len() as u64, ix.sparse.len()),
            (1 + MAX_DENSE_GAP, 1)
        );
        for id in [1, 1 + MAX_DENSE_GAP, far] {
            assert_eq!(ix.get(id), Some(at), "{id}");
        }
    }

    /// Ids as far apart as the gap lets them leave no 48 KB of the id index
    /// a row, nor 16 of a documents' map: once an array spans [`DENSE_FREE`]
    /// slots it spans [`DENSE_A_ROW`] for each id held, the rest go into the
    /// map, and every one is found and walked in order. The rows that come
    /// after pay for the stretch, and the array takes it back in.
    #[test]
    fn ids_a_gap_apart_take_room_in_proportion_to_them() {
        let at = |id: DocId| Loc {
            seg: 0,
            off: id as u32,
            len: 1,
        };
        for step in [65, 1_000, MAX_DENSE_GAP] {
            let (mut ix, mut m) = (IdIndex::default(), DocMap::default());
            let rows = 1_000_000 / step.min(100);
            for id in (1..=rows).map(|i| i * step) {
                ix.insert(id, at(id));
                m.insert(id, id as u32);
                let most = 2 * DENSE_FREE.max(ix.len() as u64 * DENSE_A_ROW) + MAX_DENSE_GAP;
                assert!(ix.dense.capacity() as u64 <= most, "{step}: {id}");
                assert!(m.dense.capacity() as u64 <= most, "{step}: {id}");
            }
            assert!(!ix.sparse.is_empty() && !m.sparse.is_empty(), "{step}");
            assert_eq!(
                ix.ids(),
                (1..=rows).map(|i| i * step).collect::<Vec<_>>(),
                "{step}"
            );
            // New rows from the last on, each a slot of its own.
            let last = rows * step;
            let mut next = last;
            while !ix.sparse.is_empty() || !m.sparse.is_empty() {
                next += 1;
                ix.insert(next, at(next));
                m.insert(next, next as u32);
                assert!(
                    next - last <= 2 * last / DENSE_A_ROW,
                    "{step}: never taken in"
                );
            }
            assert_eq!((ix.dense.len() as u64, m.dense.len() as u64), (next, next));
            assert_eq!(
                (ix.len() as u64, m.len() as u64),
                (rows + next - last, rows + next - last)
            );
            for id in (1..=rows).map(|i| i * step).chain(last + 1..=next) {
                assert_eq!(ix.get(id), Some(at(id)), "{step}: {id}");
                assert_eq!(m.get(id), id as u32, "{step}: {id}");
            }
        }
    }

    /// The rows that wait past the array's end for their proportion, and
    /// some of them deleted there: the hole the deletes leave is wider than
    /// the gap, and lies within the array main had, so the rows that come
    /// after still have the stretch taken in and lie in the array
    /// themselves. An id main's array never reached leaves its rows apart.
    #[test]
    fn a_hole_past_the_end_leaves_no_later_row_apart() {
        let at = |id: DocId| Loc {
            seg: 0,
            off: id as u32,
            len: 1,
        };
        const STEP: u64 = 1_000;
        for holes in [0..0, 263..280, 263..2_999] {
            let (mut ix, mut m) = (IdIndex::default(), DocMap::default());
            for id in (1..=3_000).map(|i| i * STEP) {
                ix.insert(id, at(id));
                m.insert(id, 1);
            }
            assert!(ix.dense.len() as u64 <= DENSE_FREE && !ix.sparse.is_empty());
            for id in holes.clone().map(|i| i * STEP) {
                assert!(ix.slot(id).is_none(), "{id} waits in the map");
                assert_eq!(ix.remove(id), Some(at(id)));
                assert_eq!(m.remove(id), Some(1));
            }
            let last = 3_000 * STEP;
            for id in last + 1..=last + 100_000 {
                ix.insert(id, at(id));
                m.insert(id, 1);
            }
            let (end, held) = (last + 100_000, ix.len() as u64);
            assert_eq!(held, 103_000 - holes.clone().count() as u64);
            assert_eq!((ix.dense.len() as u64, ix.sparse.len()), (end, 0));
            assert_eq!((m.dense.len() as u64, m.sparse.len()), (end, 0));
            assert_eq!(m.len() as u64, held);
            let ids = (1..=3_000)
                .filter(|i| !holes.contains(i))
                .map(|i| i * STEP)
                .chain(last + 1..=end);
            assert!(ix.walk(0).eq(ids.map(|id| (id, at(id)))));
        }
        // Every id that waited deleted, or all but one far off: the next
        // new row lies in the array, whatever the map has room for.
        for far in [false, true] {
            let mut ix = IdIndex::default();
            for id in (1..=60_000).map(|i| i * 100) {
                ix.insert(id, at(id));
            }
            let first = ix.dense.len() as u64;
            if far {
                ix.insert(1 << 52, at(1 << 52));
            }
            for id in (1..=60_000).map(|i| i * 100).filter(|&id| id > first) {
                ix.remove(id);
            }
            assert_eq!(ix.sparse.len(), far as usize);
            for id in first + 1..=first + 100_000 {
                ix.insert(id, at(id));
            }
            let end = ix.dense.len() as u64;
            assert_eq!((end, ix.sparse.len()), (first + 100_000, far as usize));
        }
        // Rows from ten million on: main's map, and so this one's.
        let (mut ix, mut m) = (IdIndex::default(), DocMap::default());
        for id in (1..=1_000).chain(10_000_000..10_300_000) {
            ix.insert(id, at(id));
            m.insert(id, 1);
        }
        assert_eq!((ix.dense.len(), ix.sparse.len()), (1_000, 300_000));
        assert_eq!((m.dense.len(), m.sparse.len()), (1_000, 300_000));
    }

    /// The ids of the sparse map are put in order by the first walk that
    /// reaches them and kept so: neither rows after the last, nor a few
    /// written and deleted among them between two walks have them sorted
    /// again, whatever share of the ids a walk reads, and every walk gives
    /// what a sorted map holds. A sixteenth of them changed with no walk
    /// between lets the list go, and a load in no order pays for it no more.
    #[test]
    fn the_ids_of_the_map_are_sorted_once() {
        let at = |id: DocId| Loc {
            seg: 0,
            off: id as u32,
            len: 1,
        };
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut below = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        const STEP: u64 = 300;
        const ROWS: u64 = 20_000;
        let mut ix = IdIndex::default();
        let mut held = std::collections::BTreeMap::new();
        for id in (1..=ROWS).map(|i| i * STEP) {
            ix.insert(id, at(id));
            held.insert(id, at(id));
        }
        assert!(ix.sparse.len() > ROWS as usize / 2 && ix.order.get().is_none());
        let list = |ix: &IdIndex| ix.order.get().map(|o| &**o as *const Order);
        let first = |ix: &IdIndex, from: DocId| ix.walk(from).take(3).collect::<Vec<_>>();
        assert_eq!(first(&ix, 0)[0].0, STEP);
        let sorted = list(&ix);
        assert!(sorted.is_some());
        // A clone's own list, as it stands.
        assert!(list(&ix.clone()).is_some());
        for i in 0..5_000 {
            let last = *held.keys().last().unwrap();
            // A row after the last, one among them, one gone, one over.
            let any = 1 + below(last);
            for id in [last + 1 + below(STEP), any] {
                assert_eq!(ix.insert(id, at(id)), held.insert(id, at(id)));
            }
            let gone = *held.range(below(last)..).next().unwrap().0;
            assert_eq!(ix.remove(gone), held.remove(&gone));
            let over = *held.range(below(last)..).next().unwrap().0;
            assert_eq!(ix.insert(over, at(i)), held.insert(over, at(i)));
            let from = below(last + 2);
            let next: Vec<_> = held.range(from..).take(3).map(|(&k, &l)| (k, l)).collect();
            assert_eq!(first(&ix, from), next, "{i}");
            assert_eq!(list(&ix), sorted, "{i}: sorted again");
        }
        assert!(ix.walk(0).eq(held.iter().map(|(&k, &l)| (k, l))));
        // No walk between, nor an id at the array's end, which looks for
        // those to take in: let go of, and in order at the next.
        for _ in 0..held.len() / 8 {
            let id = (ROWS / 2 + below(ROWS / 2)) * STEP + 1 + below(STEP - 1);
            assert_eq!(ix.insert(id, at(id)), held.insert(id, at(id)));
        }
        assert!(list(&ix).is_none(), "kept through a load in no order");
        assert!(ix.walk(0).eq(held.iter().map(|(&k, &l)| (k, l))));
    }

    /// A queue whose ids climbed, an old row written again far below the
    /// ids it holds: no rebuild -- an open's, a checkpoint's, a compact's --
    /// lays the array over the ids between, 12 bytes each, and a relocation
    /// moves the row apart with the rest, in the ids' order. An id near
    /// enough is taken back in, as one always was.
    #[test]
    fn a_row_far_below_a_queue_is_left_apart_by_a_rebuild() {
        let at = |id: DocId| Loc {
            seg: 0,
            off: id as u32,
            len: 1,
        };
        for (climbed, taken) in [(200_000u64, true), (3_000_000, false)] {
            let mut ix = IdIndex::default();
            for id in 1..=climbed {
                if ix.cut_due(id) {
                    ix.cut(id);
                }
                ix.insert(id, at(id));
                if id > 100 {
                    ix.remove(id - 100);
                }
            }
            assert!(ix.floor > climbed / 2);
            ix.insert(5, at(5));
            ix.insert(3, at(3));
            ix.rebuild(climbed + 1);
            assert_eq!(ix.floor == 1, taken, "{climbed}");
            assert_eq!(ix.under.is_none(), taken, "{climbed}");
            assert!(taken || ix.dense.capacity() < 4_096, "{climbed}");
            let ids: Vec<DocId> = [3, 5].into_iter().chain(climbed - 99..=climbed).collect();
            assert_eq!(ix.ids(), ids);
            let mut moved = Vec::new();
            ix.relocate(|id, l| {
                assert_eq!(l, at(id));
                moved.push(id);
                at(id + 1)
            });
            assert_eq!(moved, ids);
            let walked: Vec<_> = ix.walk(0).collect();
            assert_eq!(
                walked,
                ids.iter().map(|&d| (d, at(d + 1))).collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn id_index_handles_sparse_ids() {
        let sc = schema();
        let mut st = Store::new();
        let mk = |i: i64| Document {
            id: 0,
            fields: vec![
                ("a".into(), Value::Text(format!("v{i}"))),
                ("b".into(), Value::Int(i)),
            ],
        };
        // dense range
        for i in 1..=100u64 {
            st.append(OP_PUT, i, &Store::encode_doc(&sc, &mk(i as i64)));
        }
        // small gap -> still dense
        st.append(OP_PUT, 200, &Store::encode_doc(&sc, &mk(200)));
        // large gap -> falls into the sparse map, memory must not blow up
        st.append(OP_PUT, 9_000_000_000, &Store::encode_doc(&sc, &mk(-1)));

        assert_eq!(st.len(), 102);
        assert!(st.contains(1) && st.contains(100) && st.contains(200));
        assert!(st.contains(9_000_000_000));
        assert!(!st.contains(150));
        assert_eq!(st.read_field(200, 1).unwrap(), Some(Value::Int(200)));
        assert_eq!(
            st.read_field(9_000_000_000, 1).unwrap(),
            Some(Value::Int(-1))
        );
        assert_eq!(st.read_field(150, 1).unwrap(), None);

        // ids must come back in ascending order (dense + sparse merged)
        let ids = st.ids();
        assert_eq!(ids.len(), 102);
        assert!(ids.windows(2).all(|w| w[0] < w[1]), "not sorted");
        assert_eq!(*ids.last().unwrap(), 9_000_000_000);

        // deletion has to work on both paths
        st.append(OP_DEL, 50, &[]);
        st.append(OP_DEL, 9_000_000_000, &[]);
        assert_eq!(st.len(), 100);
        assert!(!st.contains(50) && !st.contains(9_000_000_000));

        // a replay must give the same result
        let mut st2 = Store::new();
        st2.replay(&st.image()).unwrap();
        assert_eq!(st2.len(), 100);
        assert_eq!(st2.ids(), st.ids());
    }

    /// An image's index of a data record gives the store walking the record
    /// would: the same ids at the same places, the same counts. And an index
    /// that does not describe the record leaves the store as it was, for
    /// the walk.
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn an_image_index_gives_the_store_its_walk_gives() {
        let sc = schema();
        let doc = |i: i64| Document {
            id: 0,
            fields: vec![
                ("a".into(), Value::Text("v".repeat(i as usize % 300))),
                ("b".into(), Value::Int(i)),
            ],
        };
        let mut st = Store::new();
        for id in 1..=400u64 {
            st.append(OP_PUT, id, &Store::encode_doc(&sc, &doc(id as i64)));
        }
        // Rewritten, deleted, and ids past the dense array's gap.
        for id in (1..=400u64).step_by(7) {
            st.append(OP_PUT, id, &Store::encode_doc(&sc, &doc(-(id as i64))));
        }
        for id in (3..=400u64).step_by(11) {
            st.append(OP_DEL, id, &[]);
        }
        st.append(OP_PUT, 1 << 40, &Store::encode_doc(&sc, &doc(5)));
        for live in [false, true] {
            let mut image = Vec::new();
            match live {
                true => st.write_live(&mut image).unwrap(),
                false => st.write_image(&mut image).unwrap(),
            }
            let mut index = Vec::new();
            st.image_index(live, &mut index);
            // Four bytes before the record, as a file has its head.
            let at = 4u64;
            let mut file = vec![0u8; at as usize];
            file.extend_from_slice(&image);
            let base: Base = std::sync::Arc::new(file);
            let len = image.len() as u64;
            let mut walked = Store::new();
            walked.replay_mapped(&base, at, len, &mut |_| {}).unwrap();
            let mut taken = Store::new();
            assert!(taken.adopt_index(&base, at, len, &index), "live {live}");
            assert_eq!(taken.ids(), walked.ids(), "live {live}");
            for id in walked.ids() {
                assert_eq!(
                    taken.read_field(id, 1).unwrap(),
                    walked.read_field(id, 1).unwrap()
                );
            }
            let counts = |s: &Store| (s.len(), s.total_bytes(), s.dead_bytes(), s.next_id());
            assert_eq!(counts(&taken), counts(&walked), "live {live}");
            // Another length, cut short, a byte more, an id twice, a payload
            // past the end: refused, the store left empty. A payload moved
            // within the record is not seen, as a frame's head that says
            // another length is not by the walk.
            let hand = |entries: &[(u64, u64, u64)]| {
                let mut ix = vec![FRAMES_MARK];
                for v in [len, 0, entries.len() as u64] {
                    put_uvarint(&mut ix, v);
                }
                for &(step, n, off) in entries {
                    for v in [step, n, off] {
                        put_uvarint(&mut ix, v);
                    }
                }
                ix
            };
            let (twice, past) = (hand(&[(5, 1, 0), (0, 1, 0)]), hand(&[(1, len, 0)]));
            for (bad, what) in [
                (&index[..], len + 1),
                (&index[..index.len() - 1], len),
                (&[&index[..], &[0]].concat()[..], len),
                (&twice[..], len),
                (&past[..], len),
            ] {
                let mut refused = Store::new();
                assert!(!refused.adopt_index(&base, at, what, bad), "live {live}");
                assert_eq!(counts(&refused), (0, 0, 0, 1), "live {live}");
            }
        }
    }

    /// An image's index whose document is `DocId::MAX`, an id no write
    /// gives, is not taken -- taken, the store's next id was one past it,
    /// which overflowed, on the mapped open a server runs and the fuzzer's
    /// `image` target did not -- and the walk an open goes on to refuses
    /// the frame putting it, so the open is refused, mapped or not.
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn an_image_index_reaching_the_last_id_is_not_taken() {
        let sc = schema();
        let payload = Store::encode_doc(
            &sc,
            &Document {
                id: 0,
                fields: vec![("b".into(), Value::Int(1))],
            },
        );
        // Written at the id before the last, then made the last where the
        // frame and the index each say it: ten bytes either way, its first
        // a step on.
        let mut almost = Vec::new();
        put_uvarint(&mut almost, DocId::MAX - 1);
        let mut last = Vec::new();
        put_uvarint(&mut last, DocId::MAX);
        assert_eq!(almost.len(), last.len());
        let made_last = |bytes: &mut Vec<u8>| {
            let at = bytes
                .windows(almost.len())
                .position(|w| w == &almost[..])
                .expect("the id before the last");
            bytes[at..at + last.len()].copy_from_slice(&last);
        };
        for live in [false, true] {
            let mut st = Store::new();
            st.append(OP_PUT, DocId::MAX - 1, &payload);
            let mut image = Vec::new();
            match live {
                true => st.write_live(&mut image).unwrap(),
                false => st.write_image(&mut image).unwrap(),
            }
            let mut index = Vec::new();
            st.image_index(live, &mut index);
            made_last(&mut image);
            made_last(&mut index);
            let at = 4u64;
            let mut file = vec![0u8; at as usize];
            file.extend_from_slice(&image);
            let base: Base = std::sync::Arc::new(file);
            let len = image.len() as u64;
            let mut taken = Store::new();
            assert!(!taken.adopt_index(&base, at, len, &index), "live {live}");
            assert_eq!((taken.len(), taken.next_id()), (0, 1), "live {live}");
            match taken.replay_mapped(&base, at, len, &mut |_| {}) {
                Err(Error::Corrupt(m)) => assert_eq!(
                    m,
                    "a frame puts document 18446744073709551615, an id no write gives"
                ),
                other => panic!("live {live}: {other:?}"),
            }
        }
    }

    /// An image's index read a share at a time on every core gives the
    /// store the walk gives -- ids past a gap, rewritten and deleted, each
    /// at its place -- and so does one whose ids leave the dense array a
    /// quarter empty or reach past its gap, read in turn instead, or whose
    /// shares' ends are wrong. One whose documents are wrong is refused.
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn an_image_index_read_in_shares_gives_the_store_its_walk_gives() {
        let sc = schema();
        let doc = |i: u64| Document {
            id: 0,
            fields: vec![
                ("a".into(), Value::Text("v".repeat(i as usize % 9))),
                ("b".into(), Value::Int(i as i64)),
            ],
        };
        let n = 2 * INDEX_SHARE as u64 + 500;
        // Dense, then with a gap past the dense array's, then a quarter
        // empty: the first read in shares, the others in turn.
        let layouts: [&dyn Fn(u64) -> u64; 3] = [
            &|i| i + 1 + i / 1000 * 7,
            &|i| {
                if i < n / 2 {
                    i + 1
                } else {
                    i + 1 + MAX_DENSE_GAP + 1
                }
            },
            &|i| i * 2 + 1,
        ];
        for (k, id_of) in layouts.iter().enumerate() {
            let mut st = Store::new();
            for i in 0..n {
                st.append(OP_PUT, id_of(i), &Store::encode_doc(&sc, &doc(i)));
            }
            for i in (0..n).step_by(13) {
                st.append(OP_PUT, id_of(i), &Store::encode_doc(&sc, &doc(i + 1)));
            }
            for i in (5..n).step_by(17) {
                st.append(OP_DEL, id_of(i), &[]);
            }
            for live in [false, true] {
                let what = format!("layout {k}, live {live}");
                let mut image = Vec::new();
                match live {
                    true => st.write_live(&mut image).unwrap(),
                    false => st.write_image(&mut image).unwrap(),
                }
                let mut index = Vec::new();
                st.image_index(live, &mut index);
                let at = 4u64;
                let mut file = vec![0u8; at as usize];
                file.extend_from_slice(&image);
                let base: Base = std::sync::Arc::new(file);
                let len = image.len() as u64;
                let mut walked = Store::new();
                walked.replay_mapped(&base, at, len, &mut |_| {}).unwrap();
                let shares = u32::from_le_bytes(index[index.len() - 4..].try_into().unwrap());
                assert_eq!(
                    shares as u64,
                    (st.len() as u64).div_ceil(INDEX_SHARE as u64)
                );
                // Read in shares where the ids leave the dense array full.
                let table = index.len() - 4 - 24 * shares as usize;
                let (docs, ends) = (&index[..table], &index[table..index.len() - 4]);
                let mut p = 1;
                let count = [(); 3].map(|_| uvarint(docs, &mut p).unwrap())[2];
                let in_shares = adopt_shares(docs, p, ends, count, at, len).is_some();
                assert_eq!(in_shares, k == 0, "{what}");
                // As written; its first share's end moved one byte on; the
                // last share's first id no step on from the one before.
                let mut moved = index.clone();
                moved[table] ^= 1;
                let mut gone = index.clone();
                let start = table + 24 * (shares as usize - 2);
                let start = u64::from_le_bytes(index[start..start + 8].try_into().unwrap());
                gone[start as usize] = 0;
                for (ix, takes) in [(&index, true), (&moved, true), (&gone, false)] {
                    let mut taken = Store::new();
                    let took = taken.adopt_index(&base, at, len, ix);
                    assert_eq!(took, takes, "{what}");
                    if !took {
                        continue;
                    }
                    assert_eq!(taken.ids(), walked.ids(), "{what}");
                    for id in walked.ids() {
                        assert_eq!(
                            taken.read_field(id, 1).unwrap(),
                            walked.read_field(id, 1).unwrap(),
                            "{what}"
                        );
                    }
                    let counts =
                        |s: &Store| (s.len(), s.total_bytes(), s.dead_bytes(), s.next_id());
                    assert_eq!(counts(&taken), counts(&walked), "{what}");
                    assert_eq!(taken.index.dense.len(), walked.index.dense.len(), "{what}");
                    assert_eq!(
                        taken.index.sparse.len(),
                        walked.index.sparse.len(),
                        "{what}"
                    );
                }
            }
        }
    }

    /// A `DocMap` keeps a number the dense array grows over, as the id
    /// index keeps a location: the text index's lengths were read from the
    /// dense slot the array had grown over, 0, and a document scored as
    /// empty.
    #[test]
    fn a_doc_map_keeps_what_the_dense_array_grows_over() {
        let mut m = DocMap::default();
        for (id, n) in [(10_000u64, 7u32), (5_000, 5), (4_000, 4), (8_000, 8)] {
            assert_eq!(m.insert(id, n), None);
        }
        assert_eq!(m.len(), 4);
        for (id, n) in [(4_000u64, 4u32), (5_000, 5), (8_000, 8), (10_000, 7)] {
            assert_eq!(m.get(id), n, "{id}");
        }
        assert_eq!(m.insert(10_000, 9), Some(7));
        assert_eq!(m.insert(11_000, 11), None);
        assert_eq!(m.len(), 5);
        assert_eq!(m.remove(5_000), Some(5));
        assert_eq!(m.remove(5_000), None);
        assert_eq!((m.get(5_000), m.get(10_000), m.len()), (0, 9, 4));
        // Past the gap stays sparse, as does the id 0 when the array grows.
        assert_eq!(m.insert(1 << 52, 3), None);
        assert_eq!(m.insert(0, 1), None);
        assert_eq!(m.insert(12_000, 12), None);
        assert_eq!((m.get(1 << 52), m.get(0), m.get(12_000)), (3, 1, 12));
        assert_eq!(m.len(), 7);
    }

    /// A sparse id the dense array later grows over has to move into it.
    /// Before it did, `get t where id = 5000` found nothing, `ids()` listed
    /// 5000 out of order, and `count` still counted it.
    #[test]
    fn sparse_ids_move_into_the_dense_array_as_it_grows() {
        let sc = schema();
        let doc = |i: i64| Document {
            id: 0,
            fields: vec![
                ("a".into(), Value::Text(format!("v{i}"))),
                ("b".into(), Value::Int(i)),
            ],
        };
        let mut st = Store::new();
        // 10 000 and 5 000 are too far from an empty dense array: sparse.
        // 4 000 is within the gap: the array grows to it. 8 000 is within the
        // gap of 4 000: the array grows over 5 000.
        for id in [10_000u64, 5_000, 4_000, 8_000] {
            st.append(OP_PUT, id, &Store::encode_doc(&sc, &doc(id as i64)));
        }
        assert_eq!(st.len(), 4);
        assert!(st.contains(5_000), "the covered sparse id vanished");
        assert_eq!(st.read_field(5_000, 1).unwrap(), Some(Value::Int(5_000)));
        assert_eq!(st.ids(), vec![4_000, 5_000, 8_000, 10_000]);
        assert_eq!(st.iter_ids().collect::<Vec<_>>(), st.ids());

        // Overwriting an id while the array grows over it counts it once.
        st.append(OP_PUT, 10_000, &Store::encode_doc(&sc, &doc(-10)));
        st.append(OP_PUT, 11_000, &Store::encode_doc(&sc, &doc(11_000)));
        assert_eq!(st.len(), 5);
        assert_eq!(st.read_field(10_000, 1).unwrap(), Some(Value::Int(-10)));
        assert_eq!(st.ids(), vec![4_000, 5_000, 8_000, 10_000, 11_000]);
        for from in [
            0,
            1,
            4_000,
            4_001,
            8_000,
            9_999,
            10_000,
            11_000,
            11_001,
            u64::MAX,
        ] {
            let want: Vec<_> = st.ids().into_iter().filter(|&i| i >= from).collect();
            assert_eq!(
                st.iter_ids_from(from).collect::<Vec<_>>(),
                want,
                "from {from}"
            );
        }

        let mut st2 = Store::new();
        st2.replay(&st.image()).unwrap();
        assert_eq!(st2.ids(), st.ids());
        assert!(st2.contains(5_000));

        // A run of sparse ids is taken over in one go when the array reaches
        // it, including the ones past the id that reached it.
        let mut st = Store::new();
        for id in 20_000u64..20_500 {
            st.append(OP_PUT, id, &Store::encode_doc(&sc, &doc(id as i64)));
        }
        for id in (4_000u64..=20_000).step_by(4_000) {
            st.append(OP_PUT, id, &Store::encode_doc(&sc, &doc(id as i64)));
        }
        assert_eq!(st.len(), 504);
        for id in [4_000u64, 16_000, 20_000, 20_001, 20_499] {
            assert!(st.contains(id), "{id} vanished");
        }
        let ids = st.ids();
        assert!(ids.windows(2).all(|w| w[0] < w[1]), "not sorted");
        assert_eq!(ids.len(), 504);
    }

    /// The walk gives every id with its location in the order the walk
    /// before it gave the ids, which looked each one up: the dense slots
    /// that hold one by position, then the sparse ids ascending -- here
    /// beside dense ids written, deleted, written again and taken over from
    /// the sparse map, slots emptied at the dense part's end, and from
    /// every place a scan may start. So what a compact and an image write
    /// is what they wrote: `write_live`'s bytes and `live_len` are held to
    /// that walk's too.
    #[test]
    fn the_walk_gives_each_id_its_location_in_the_order_ids_came() {
        // The walk `IdIndex::iter` was, and a lookup of each id.
        fn looked_up(ix: &IdIndex, from: DocId) -> Vec<(DocId, Loc)> {
            let mut extra: Vec<DocId> = ix.sparse.keys().copied().filter(|&k| k >= from).collect();
            extra.sort_unstable();
            let skip = (from.max(1) - 1).min(ix.dense.len() as u64) as usize;
            ix.dense[skip..]
                .iter()
                .enumerate()
                .filter(|(_, l)| !l.is_empty())
                .map(move |(i, _)| (skip + i) as u64 + 1)
                .chain(extra)
                .map(|id| (id, ix.get(id).unwrap()))
                .collect()
        }
        let payload = |id: u64, v: u64| {
            let mut p = format!("<{id}:{v}>").into_bytes();
            p.resize(5 + (id * 31 + v * 7) as usize % 200, b'a' + (id % 26) as u8);
            p
        };
        let mut st = Store::new();
        // Sparse ids: a run whose steps are within the dense part's gap,
        // which it takes over once it reaches the first, then ids each
        // past the gap from the one before.
        let far = |k: u64| match k < 20 {
            true => 10_000 + k * 3_001,
            false => 1_000_000 + k * 5_003,
        };
        // Sparse ids first, out of their order, then a dense part growing
        // over none of them.
        for k in (0..40u64).rev() {
            st.append(OP_PUT, far(k), &payload(far(k), 0));
        }
        st.append(OP_PUT, u64::MAX - 1, &payload(7, 0));
        for id in 1..=300u64 {
            st.append(OP_PUT, id, &payload(id, 0));
        }
        let mut stages = Vec::new();
        let mut check = |st: &Store, stage: &str| {
            let ix = &st.index;
            assert!(!ix.sparse.is_empty() && !ix.dense.is_empty(), "{stage}");
            let all = looked_up(ix, 0);
            assert_eq!(all.len(), ix.len(), "{stage}");
            assert!(all.windows(2).all(|w| w[0].0 < w[1].0), "{stage}");
            let mut froms = vec![0, 1, 2, 150, 299, 300, 301, 4_000, u64::MAX - 1, u64::MAX];
            froms.extend((0..40).flat_map(|k| [far(k) - 1, far(k), far(k) + 1]));
            froms.push(ix.dense.len() as u64);
            froms.push(ix.dense.len() as u64 + 1);
            for from in froms {
                let want = looked_up(ix, from);
                let got: Vec<(DocId, Loc)> = ix.walk(from).collect();
                assert_eq!(got.len(), want.len(), "{stage}, from {from}");
                for (g, w) in got.iter().zip(&want) {
                    assert!(g.0 == w.0 && g.1 == w.1, "{stage}, from {from}: {g:?}");
                }
                let ids: Vec<DocId> = want.iter().map(|w| w.0).collect();
                assert_eq!(st.iter_ids_from(from).collect::<Vec<_>>(), ids, "{stage}");
            }
            // Spent, a walk stays spent.
            let mut walk = ix.walk(0);
            walk.by_ref().for_each(drop);
            assert!(walk.next().is_none() && walk.next().is_none(), "{stage}");
            assert_eq!(st.ids(), all.iter().map(|w| w.0).collect::<Vec<_>>());
            assert_eq!(st.iter_ids().collect::<Vec<_>>(), st.ids());
            // The bytes a compact writes of the documents, and their length.
            let mut want = Vec::new();
            for &(id, loc) in &all {
                let body = st.payload(loc).unwrap();
                want.push(OP_PUT);
                put_uvarint(&mut want, id);
                put_uvarint(&mut want, body.len() as u64);
                want.extend_from_slice(body);
            }
            let mut wrote = Vec::new();
            st.write_live(&mut wrote).unwrap();
            assert!(wrote == want, "{stage}: write_live");
            assert_eq!(st.live_len(), want.len(), "{stage}");
            stages.push(stage.to_string());
        };
        check(&st, "written");
        // Rewritten, deleted -- the dense part's last slots among them --
        // and written again.
        for id in (1..=300u64).step_by(7) {
            st.append(OP_PUT, id, &payload(id, 1));
        }
        for id in (2..=300u64).step_by(5).chain(290..=300) {
            st.append(OP_DEL, id, &[]);
        }
        for k in (0..40u64).step_by(3) {
            st.append(OP_PUT, far(k), &payload(far(k), 1));
        }
        for k in (21..40u64).step_by(4) {
            st.append(OP_DEL, far(k), &[]);
        }
        st.append(OP_PUT, 12, &payload(12, 2));
        check(&st, "rewritten");
        // The dense part grows a gap at a time to the first sparse id and
        // takes over the run within its gap, leaving the rest sparse.
        for id in [4_000, 8_000, far(0) + 1] {
            st.append(OP_PUT, id, &payload(id, 3));
        }
        assert_eq!(st.index.dense.len() as u64, far(19));
        assert_eq!(st.index.sparse.len(), 16);
        check(&st, "taken over");
        // Compacted, the order holds.
        let st = st.compacted(|_| Ok(())).unwrap();
        check(&st, "compacted");
        assert_eq!(stages.len(), 4);
    }

    /// A store takes its frames in from a file that holds them only where
    /// the runs account for every one, in order, and reads the same after:
    /// a run short of a frame, or one that ends inside one, moves nothing.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_handover_moves_nothing_the_runs_do_not_account_for() {
        let sc = schema();
        let doc = |i: i64, pad: usize| Document {
            id: 0,
            fields: vec![
                ("a".into(), Value::Text(format!("v{i}{}", "x".repeat(pad)))),
                ("b".into(), Value::Int(i)),
            ],
        };
        let mut st = Store::new();
        // Past a segment, so a run goes on in the next one.
        let mut frames = Vec::new();
        for i in 1..=2200u64 {
            frames.extend(st.append(OP_PUT, i, &Store::encode_doc(&sc, &doc(i as i64, 4000))));
        }
        frames.extend(st.append(OP_PUT, 7, &Store::encode_doc(&sc, &doc(-7, 3))));
        frames.extend(st.append(OP_DEL, 8, &[]));
        assert!(st.segment_count() > 1);
        let read = |st: &Store| -> Vec<Option<Value>> {
            (1..=2200).map(|id| st.read_field(id, 0).unwrap()).collect()
        };
        let (before, image) = (read(&st), st.image());

        // The file: something else first, then the frames, as records
        // appended after an open hold them.
        let mut file = vec![0u8; 100];
        file.extend_from_slice(&frames);
        let base: Base = std::sync::Arc::new(file);
        let whole = frames.len() as u64;
        let last = Store::frame(OP_DEL, 8, &[]).len() as u64;
        for runs in [
            vec![(whole - last, 100)],
            vec![(whole - 1, 100), (1, 100 + whole - 1)],
            vec![(10, 100), (whole - 10, 110)],
        ] {
            assert!(!st.hand_over(&base, &runs), "{runs:?}");
            assert_eq!(read(&st), before);
            assert!(st.heap_bytes() as u64 >= whole);
        }
        // Two runs, split where a record would end.
        let split = Store::frame(OP_PUT, 1, &Store::encode_doc(&sc, &doc(1, 4000))).len() as u64;
        assert!(st.hand_over(&base, &[(split, 100), (whole - split, 100 + split)]));
        assert_eq!(st.heap_bytes(), 0);
        assert_eq!(read(&st), before);
        assert_eq!(
            st.read_field(7, 0).unwrap(),
            Some(Value::Text("v-7xxx".into()))
        );
        assert!(!st.contains(8));
        // Written back as it stood.
        assert_eq!(st.image(), image);
    }

    #[test]
    fn compaction_drops_tombstones() {
        let sc = schema();
        let mut st = Store::new();
        for i in 0..100 {
            let id = st.allocate_id().unwrap();
            let doc = Document {
                id,
                fields: vec![
                    ("a".into(), Value::Text(format!("v{i}"))),
                    ("b".into(), Value::Int(i)),
                ],
            };
            st.append(OP_PUT, id, &Store::encode_doc(&sc, &doc));
        }
        for id in 1..=50u64 {
            st.append(OP_DEL, id, &[]);
        }
        assert!(st.dead_bytes() > 0);
        st.compact().unwrap();
        assert_eq!(st.len(), 50);
        assert_eq!(st.dead_bytes(), 0);
        let mut st2 = Store::new();
        st2.replay(&st.image()).unwrap();
        assert_eq!(st2.len(), 50);
    }

    /// [`varint_len`] is the bytes [`put_uvarint`] writes, at each edge of
    /// every width: a frame's head counted short or long puts the live
    /// bytes off, and an image index's places with them ([`after`]).
    #[test]
    fn a_varints_length_is_the_bytes_it_is_written_in() {
        let mut out = Vec::new();
        for k in 0..64u32 {
            for v in [(1u64 << k) - 1, 1 << k, (1 << k) + 1, u64::MAX >> (63 - k)] {
                out.clear();
                put_uvarint(&mut out, v);
                assert_eq!(varint_len(v), out.len() as u64, "{v}");
            }
        }
        assert_eq!(varint_len(u64::MAX), 10);
    }

    /// An image index's varint, its first byte read in line and a longer
    /// one by `get_uvarint`, holds its 64th bit in a tenth byte alone:
    /// `u64::MAX` reads, and a tenth byte of 2, whose bits past the 64th
    /// were dropped, is no index's, refused as one running off the end is.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn an_index_varint_s_tenth_byte_holds_its_64th_bit_alone() {
        let tenth = |last: u8| [&[0xff; 9][..], &[last]].concat();
        let mut p = 0;
        assert_eq!(uvarint(&tenth(1), &mut p), Some(u64::MAX));
        assert_eq!(p, 10);
        assert_eq!(uvarint(&tenth(2), &mut 0), None);
        assert_eq!(uvarint(&[0xff; 9], &mut 0), None);
        assert_eq!(uvarint(&[0x7f], &mut 0), Some(0x7f));
    }

    /// A version written over or deleted leaves its whole frame dead, head
    /// and payload, so the live bytes -- `fennec_data_bytes`, read with no
    /// walk -- are the live frames to the byte, what a compact writes of
    /// them: as writes land and a block is put back, and as a load walks
    /// the frames in memory or in the file or takes an image's index. Ids
    /// and lengths cross every width their varints take. Counted by the
    /// payload alone, a version written over left its head live.
    #[test]
    fn the_live_bytes_are_the_live_frames_to_the_byte() {
        let ids = [1u64, 126, 16_382, 2_097_150, 1 << 40];
        let lens = [0usize, 1, 127, 128, 300, 16_384];
        let mut rng = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            rng
        };
        let write = |st: &mut Store, r: u64, i: usize| {
            let id = ids[(r % 5) as usize] + (r >> 8) % 4;
            match (r >> 16) % 4 {
                0 => st.append(OP_DEL, id, &[]),
                _ => st.append(OP_PUT, id, &vec![i as u8; lens[(r >> 24) as usize % 6]]),
            };
        };
        let held = |st: &Store, what: &str| {
            assert_eq!(st.live_bytes(), st.live_len(), "{what}");
            assert_eq!(
                st.compacted(|_| Ok(())).unwrap().total_bytes(),
                st.live_bytes(),
                "{what}"
            );
        };
        let mut st = Store::new();
        for i in 0..400 {
            write(&mut st, next(), i);
            assert_eq!(st.live_bytes(), st.live_len(), "write {i}");
        }
        assert!(st.dead_bytes() > 0 && !st.is_empty());
        held(&st, "written");

        // A block put back: each id pointed where it was, then the segments
        // and the counts cut back to the mark.
        let (mark, live) = (st.mark(), st.live_bytes());
        let mut was = Vec::new();
        for i in 0..50 {
            let r = next();
            let id = ids[(r % 5) as usize] + (r >> 8) % 4;
            was.push((id, st.loc(id)));
            match r % 2 {
                0 => st.append(OP_DEL, id, &[]),
                _ => st.append(OP_PUT, id, &[i as u8; 200]),
            };
        }
        for &(id, loc) in was.iter().rev() {
            st.point(id, loc);
        }
        st.rewind(mark);
        assert_eq!(st.live_bytes(), live);
        held(&st, "put back");
        for i in 400..600 {
            write(&mut st, next(), i);
        }
        held(&st, "written again");

        // Loaded again: walked in memory, walked in the file, taken from an
        // image's index -- each counts what the store counted.
        let counts = |s: &Store| (s.len(), s.total_bytes(), s.dead_bytes(), s.live_bytes());
        let mut walked = Store::new();
        walked.replay(&st.image()).unwrap();
        assert_eq!(counts(&walked), counts(&st));
        held(&walked, "replayed");
        #[cfg(not(target_arch = "wasm32"))]
        {
            let mut image = Vec::new();
            st.write_image(&mut image).unwrap();
            let mut index = Vec::new();
            st.image_index(false, &mut index);
            let len = image.len() as u64;
            let base: Base = std::sync::Arc::new([vec![0u8; 4], image].concat());
            let mut mapped = Store::new();
            mapped.replay_mapped(&base, 4, len, &mut |_| {}).unwrap();
            assert_eq!(counts(&mapped), counts(&st));
            held(&mapped, "walked in the file");
            let mut taken = Store::new();
            assert!(taken.adopt_index(&base, 4, len, &index));
            assert_eq!(counts(&taken), counts(&st));
            held(&taken, "taken from the index");
        }
    }

    /// A store's documents and counts, and its frames as they stand: what a
    /// refused frame must leave as it was.
    type Standing = (Vec<(DocId, Option<Loc>)>, [usize; 4], DocId, Vec<u8>);

    fn standing(s: &Store) -> Standing {
        let ids = s.ids().into_iter().map(|id| (id, s.loc(id))).collect();
        let counts = [s.len(), s.total_bytes(), s.dead_bytes(), s.live_bytes()];
        (ids, counts, s.next_id(), s.image())
    }

    /// Documents 1 to 20 put, 7 written over and 3 deleted: a store whose
    /// counts a frame refused after them would move.
    fn twenty() -> Store {
        let sc = schema();
        let doc = |i: i64| Document {
            id: 0,
            fields: vec![
                ("a".into(), Value::Text(format!("v{i}"))),
                ("b".into(), Value::Int(i)),
            ],
        };
        let mut st = Store::new();
        for id in 1..=20u64 {
            st.append(OP_PUT, id, &Store::encode_doc(&sc, &doc(id as i64)));
        }
        st.append(OP_PUT, 7, &Store::encode_doc(&sc, &doc(-7)));
        st.append(OP_DEL, 3, &[]);
        st
    }

    /// A frame whose op is neither a put nor a del -- a later version's,
    /// or damage below the durable point, which a load reads unchecked --
    /// is refused by its byte and its place, and changes nothing: no count,
    /// no document, no segment. Replayed as a frame of no effect, it
    /// counted the version of a document it named dead while the index
    /// still pointed at it, counted itself live, and a compact dropped it.
    /// Over a document the store holds and one it does not, and after a
    /// frame of its own record, which is taken as the open is then refused.
    #[test]
    fn an_unknown_op_is_refused_by_its_byte() {
        let image = twenty().image();
        for op in [0u8, 3, 0x7f, 0xff] {
            for id in [5u64, 400] {
                for after_one in [false, true] {
                    let what = format!("op {op} on {id}, after one {after_one}");
                    let mut st = Store::new();
                    st.replay(&image).unwrap();
                    let before = standing(&st);
                    let mut record = Vec::new();
                    if after_one {
                        record = Store::frame(OP_PUT, 8, &[0x01]);
                    }
                    let place = record.len() as u64;
                    record.extend(Store::frame(op, id, &[0x01, 0x02]));
                    let mut noted = Vec::new();
                    let r = st.replay_noting(&record, 1_000, &mut |id| noted.push(id));
                    let said = format!("unknown write op {op} at {}", 1_000 + place);
                    assert!(
                        matches!(&r, Err(Error::Corrupt(m)) if *m == said),
                        "{what}: {r:?}"
                    );
                    if after_one {
                        assert_eq!(noted, [8], "{what}");
                        continue;
                    }
                    assert!(noted.is_empty(), "{what}");
                    assert_eq!(standing(&st), before, "{what}");
                }
            }
        }
    }

    /// [`an_unknown_op_is_refused_by_its_byte`] for a record replayed where
    /// it lies in the file, whose place the refusal names: the store as it
    /// was, no stretch of the file taken.
    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn an_unknown_op_in_the_file_is_refused_by_its_byte() {
        let image = twenty().image();
        for op in [0u8, 3, 0x7f, 0xff] {
            for id in [5u64, 400] {
                let what = format!("op {op} on {id}");
                let bad = Store::frame(op, id, &[0x01, 0x02]);
                let file = [vec![0u8; 4], image.clone(), bad.clone()].concat();
                let base: Base = std::sync::Arc::new(file);
                let mut st = Store::new();
                st.replay_mapped(&base, 4, image.len() as u64, &mut |_| {})
                    .unwrap();
                let before = standing(&st);
                let stretches = st.base.as_ref().map(|b| b.1.clone());
                let at = 4 + image.len() as u64;
                let mut noted = Vec::new();
                let r = st.replay_mapped(&base, at, bad.len() as u64, &mut |id| noted.push(id));
                let said = format!("unknown write op {op} at {at}");
                assert!(
                    matches!(&r, Err(Error::Corrupt(m)) if *m == said),
                    "{what}: {r:?}"
                );
                assert!(noted.is_empty(), "{what}");
                assert_eq!(standing(&st), before, "{what}");
                assert_eq!(st.base.as_ref().map(|b| b.1.clone()), stretches, "{what}");
            }
        }
    }

    /// An externally supplied large id has to land in the sparse map -- and
    /// **on a 32-bit target too**. Comparing via `id as usize` turned 2^52
    /// into zero on WASM32 and sent it to `dense[0 - 1]`; the browser
    /// client's optimistic rows sit in exactly that range.
    #[test]
    fn ids_beyond_u32_land_in_the_sparse_map() {
        let sc = Schema::new(
            "t",
            vec![crate::schema::Field::new("a", crate::value::DataType::Int)],
        )
        .unwrap();
        let mut st = Store::new();
        let doc = |id: DocId, a: i64| Document {
            id,
            fields: vec![("a".into(), Value::Int(a))],
        };
        st.append(OP_PUT, 1, &Store::encode_doc(&sc, &doc(1, 1)));

        let big: DocId = 1 << 52;
        st.append(OP_PUT, big, &Store::encode_doc(&sc, &doc(big, 2)));
        assert!(st.contains(big));
        assert_eq!(st.len(), 2);
        assert_eq!(
            st.read(&sc, big).unwrap().unwrap().get("a"),
            Some(&Value::Int(2))
        );
        // The dense part must not have grown: an array of 2^52 entries could
        // not be allocated in the first place.
        assert!(st.index_bytes() < 4096);

        st.append(OP_DEL, big, &[]);
        assert!(!st.contains(big));
        assert!(st.contains(1), "the small id must be unaffected");

        // The exact 2^32 boundary: truncation lands on 0 here as well.
        let edge: DocId = 1 << 32;
        st.append(OP_PUT, edge, &Store::encode_doc(&sc, &doc(edge, 3)));
        assert!(st.contains(edge));
        assert_eq!(st.ids(), vec![1, edge]);
    }
}
