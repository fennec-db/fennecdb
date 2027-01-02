//! What a block that adds is held to in the browser module, whose memory
//! grows until the page's browser lets it grow no further.
//!
//! **A write past the module's memory is put back, never a trap.** An
//! allocation the memory could not grow for ended the module, as a `Vec`
//! that cannot grow ends any program -- in WebAssembly a trap, after which
//! nothing more runs on its databases -- and a replica seeded past its
//! memory was lost with the page. So the module's allocator holds a
//! reserve aside (fennec-wasm's `Reserve`): an allocation the memory has
//! no room for is made from it, and the module is *short* until a call
//! into it takes the reserve back. While it is, a block that adds is
//! refused, put back as a failed one is -- each document of a `put` or a
//! `set` asked before it is written, which bounds what the reserve has to
//! hold to one document's write and the putting back, and every block as
//! it lands (`land`) -- and its memory, given back to the allocator, is
//! where the reserve is taken back from. What only takes away still
//! lands, as under a server's quota (`limit.rs`): a page past its memory
//! deletes its way back, and a sync's own rows (`_sync_shapes`) are
//! written as a landing cut short empties its shape.
//!
//! What reads a statement or its parameters before any document is
//! written -- fennec-ql's lexer and parser, the JSON reader -- holds as
//! much as they are again or more, which the reserve does not bound: each
//! asks [`read_on`] as it goes, and stops where the call gave the reserve
//! up, the statement refused before it runs. Under a memory capped at 32
//! MiB, 8 000 rows of 470 bytes -- 0.5 MB of text, 3.4 MB of parameters --
//! at 24 MiB trapped as the token list doubled to 262 144 places, and
//! 19 000 rows as 8.8 MB of parameters at 23 trapped in the JSON's values,
//! made a few bytes at a time from the reserve. A block's frames double as
//! its documents are written, and grow so only where the memory has room
//! ([`frames_hold`]).
//!
//! What else grows past the reserve at once asks the memory before it
//! grows, and is refused where it has no room, never a trap: a graph's
//! arrays and a `@hash` table as a write grows them ([`batch_holds`],
//! [`row_holds`]), a statement's lists of documents ([`exactly`]), a
//! block's record, a page's journal (fennec-wasm's `JournalSink`), a load's
//! graph arrays and the table a first read builds, and a read's answer
//! ([`no_room_for_answer`]).
//!
//! Native builds have no reserve and are never short: a server is held to
//! `--max-memory` before a write (`fennec_http`'s `over_ceiling`) and to a
//! tenant's quota as it lands. There [`read_on`] counts down instead: a
//! request's thread is handed a number of values to read into
//! ([`Values::budget`], fennec-http's `Config::max_values`), each JSON value,
//! token and expression one and a vector's `f32`s one in eight, and what
//! reads past it is refused before anything runs ([`PAST_VALUES`]). A 64
//! MiB body of `[0,0,..]` was 33.5 M values, 1.07 GiB a parameter list and
//! more than 3 GiB as a `json` field's or an MCP tool's, against 64 MiB
//! read (docs/design/http.md#a-bodys-values). A thread handed none -- a
//! replica's apply, an open, a schedule, the shell -- counts from
//! `u64::MAX` and is refused nothing.

use super::*;
#[cfg(all(target_arch = "wasm32", feature = "statements"))]
use crate::composite::{KeyBytes, RowKey};
use std::sync::atomic::AtomicBool;

/// Whether the module's allocator spent its reserve and has not taken it
/// back: set and cleared by fennec-wasm's `Reserve` alone.
static SHORT: AtomicBool = AtomicBool::new(false);

/// Whether the module's allocator gave its reserve up since a call into it
/// last asked it back ([`asked_back`]): what reads a statement stops there.
/// Apart from [`SHORT`], which a reserve not taken back leaves set from call
/// to call: a page short so reads and deletes, which take little, on.
static SPENT: AtomicBool = AtomicBool::new(false);

/// Says the module spent its reserve (`true`), or took it back.
pub fn set_short(short: bool) {
    SHORT.store(short, Relaxed);
    if short {
        SPENT.store(true, Relaxed);
    }
}

/// Says a call into the module asked its reserve back, held or not (fennec-wasm's
/// `Reserve::take`): what reads its statement reads on until it is given up.
pub fn asked_back() {
    SPENT.store(false, Relaxed);
}

/// What reads a statement or its parameters, asked as it goes: refused --
/// the statement with it, before it runs -- once the module gave its reserve
/// up since the call asked it back, where reading on would make the rest
/// of what it reads from memory the module has no more of.
#[cfg(target_arch = "wasm32")]
#[inline(always)]
pub fn read_on() -> Result<()> {
    match SPENT.load(Relaxed) {
        true => Err(refused()),
        false => Ok(()),
    }
}

/// The reserve's refusal as the browser module's [`read_on`] makes it --
/// which fennec-wasm's tests of its allocator drive natively -- then
/// [`charge`] of one value. Off the readers' paths natively: they charge
/// their lists, documents and tokens a number at a time.
#[cfg(not(target_arch = "wasm32"))]
#[inline(always)]
pub fn read_on() -> Result<()> {
    match SPENT.load(Relaxed) {
        true => Err(refused()),
        false => charge(1),
    }
}

/// `n` values more of the thread's budget ([`Values`]), or the refusal --
/// the request's, before anything runs -- once it would be spent, the
/// budget then spent whole. Asked a value at a time, the thread-local -- a
/// call on macOS -- cost a `[0,0,..]` parameter 1.24 ns a value more to
/// read, 10%, so the readers ask it seldom: a list's elements and a
/// document's members sixty-four at a time by their length's low bits and
/// the rest at the end, a text's tokens and expressions sixteen ahead, a
/// quick list's numbers sixteen values at a time -- 0.74 ns a value, 5.9%,
/// most of it the test of the length in the loop
/// (docs/design/http.md#a-bodys-values).
#[cfg(not(target_arch = "wasm32"))]
#[inline(always)]
pub fn charge(n: u64) -> Result<()> {
    BUDGET.with(|b| match b.left.get().checked_sub(n) {
        Some(rest) => {
            b.left.set(rest);
            Ok(())
        }
        None => {
            b.left.set(0);
            Err(past_values())
        }
    })
}

/// How a refusal for values past a request's budget begins: what a server
/// tells a 413 by (`fennec_http::api::status_of`), and refuses before any
/// fsync wait (`api::refusal_read`).
#[cfg(not(target_arch = "wasm32"))]
pub const PAST_VALUES: &str = "the body reads into";

/// A thread's budget of values. One thread-local holds both numbers, so
/// that a request's install and its restore find it once each: a lookup is
/// a call on macOS, and with a thread-local a number a small `/query` made
/// four of its fourteen there (docs/design/http.md#a-bodys-values).
#[cfg(not(target_arch = "wasm32"))]
struct Budget {
    /// The values the thread may still read into: `u64::MAX`, never
    /// reached, on a thread handed no budget.
    left: std::cell::Cell<u64>,
    /// The budget it was handed, for the refusal's words alone.
    ceiling: std::cell::Cell<u64>,
}

#[cfg(not(target_arch = "wasm32"))]
std::thread_local! {
    static BUDGET: Budget = const {
        Budget {
            left: std::cell::Cell::new(u64::MAX),
            ceiling: std::cell::Cell::new(u64::MAX),
        }
    };
}

/// The refusal of a value past the thread's budget, naming it.
#[cfg(not(target_arch = "wasm32"))]
#[cold]
#[inline(never)]
fn past_values() -> Error {
    let n = BUDGET.with(|b| b.ceiling.get());
    Error::Query(format!(
        "{PAST_VALUES} more than {n} values, the ceiling is {n}"
    ))
}

/// Gives `n` values back to the thread's budget: what a quick reading of a
/// list charged before it found the list was not its own -- a string among
/// the numbers, a rounding hidden -- for the general reading to charge
/// again, one each.
#[cfg(not(target_arch = "wasm32"))]
#[cold]
#[inline(never)]
pub fn give_back(n: u64) {
    BUDGET.with(|b| b.left.set(b.left.get().saturating_add(n)));
}

/// What a quick reading of a list charged ([`read_on`]), given back
/// ([`give_back`]) as it drops unless the list was read: on every way out
/// of the reading, where a count kept by hand missed one.
#[cfg(not(target_arch = "wasm32"))]
pub struct Charged(pub u64);

#[cfg(not(target_arch = "wasm32"))]
impl Charged {
    /// `n` more charged, or the refusal past the budget.
    #[inline(always)]
    pub fn n(&mut self, n: u64) -> Result<()> {
        charge(n)?;
        // As many as `charge` let through: under `u64::MAX`.
        #[allow(clippy::arithmetic_side_effects)]
        {
            self.0 += n;
        }
        Ok(())
    }

    /// Asked with a list's length after each item it takes: a value for
    /// every `1 << shift` items, sixteen at a time.
    #[inline(always)]
    pub fn every(&mut self, len: usize, shift: u32) -> Result<()> {
        // `16 << shift` is at most 2^9 here: a power of two less one.
        #[allow(clippy::arithmetic_side_effects)]
        match len & ((16 << shift) - 1) {
            0 => self.n(16),
            _ => Ok(()),
        }
    }

    /// At the list's end, what [`Self::every`] left: a value for every
    /// `1 << shift` items begun. The list is then read, and what it charged
    /// stays charged.
    #[inline(always)]
    pub fn rest(&mut self, len: usize, shift: u32) -> Result<()> {
        // Under `16 << shift`, rounded up to whole values: no overflow.
        #[allow(clippy::arithmetic_side_effects)]
        let n = ((len & ((16 << shift) - 1)) + (1 << shift) - 1) >> shift;
        if n > 0 {
            self.n(n as u64)?;
        }
        self.0 = 0;
        Ok(())
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for Charged {
    #[inline(always)]
    fn drop(&mut self) {
        if self.0 != 0 {
            give_back(self.0);
        }
    }
}

/// The values the thread's readers may make ([`read_on`]) while this
/// lives, and the count it found given back as it drops -- a panic's
/// unwinding too: a server's request reads into [`Values::budget`] of its
/// `max_values`, and what the engine reads of its own inside one --
/// a named statement's stored text, read again at an open or a
/// definition -- into [`Values::unbounded`], so that no read of what a
/// write took is refused, nor a stored statement inside a larger request.
#[cfg(not(target_arch = "wasm32"))]
#[must_use = "the budget holds while it lives"]
pub struct Values {
    left: u64,
    ceiling: u64,
}

#[cfg(not(target_arch = "wasm32"))]
impl Values {
    /// `n` values to read into, the request's whole: the `n + 1`th is
    /// refused.
    pub fn budget(n: usize) -> Values {
        Values::set(n as u64)
    }

    /// No count while it lives: what was spent before stays spent after.
    pub fn unbounded() -> Values {
        Values::set(u64::MAX)
    }

    fn set(n: u64) -> Values {
        BUDGET.with(|b| Values {
            left: b.left.replace(n),
            ceiling: b.ceiling.replace(n),
        })
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for Values {
    fn drop(&mut self) {
        BUDGET.with(|b| {
            b.left.set(self.left);
            b.ceiling.set(self.ceiling);
        });
    }
}

/// Whether the module is short of memory: a block that adds is refused,
/// and what a load, a build or a first read's table makes stops at its
/// next collection, row or key -- what it makes a little at a time comes
/// from the reserve where the memory has no more, and asked between, it
/// stops before the reserve is gone.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
#[inline(always)]
pub(crate) fn short() -> bool {
    SHORT.load(Relaxed)
}

/// A write into `collection`, refused while the module is short unless the
/// collection is the database's own (`declared::own`).
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
#[inline(always)]
pub(crate) fn room_for(collection: &str) -> Result<()> {
    match short() && !crate::declared::own(collection) {
        true => Err(refused()),
        false => Ok(()),
    }
}

/// The refusal of a block that adds while the module is short, naming the
/// memory it has: where it stopped growing is where one allocation asked
/// more than it could grow by, not a ceiling. Public for fennec-wasm's
/// journal, which refuses a record or an image so (`JournalSink`).
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
#[cold]
#[inline(never)]
pub fn refused() -> Error {
    #[cfg(target_arch = "wasm32")]
    let pages = core::arch::wasm32::memory_size(0);
    #[cfg(not(target_arch = "wasm32"))]
    let pages = 0;
    Error::Quota(format!(
        "the module's memory, {} MiB, has no room for the write: it is put back",
        pages / 16
    ))
}

/// What a statement that ran is answered where the module's memory has no
/// room for its answer (`json::rows_array_into`): what it wrote stands.
#[cfg(target_arch = "wasm32")]
#[cold]
#[inline(never)]
pub fn no_room_for_answer() -> Error {
    Error::Quota(
        "the module's memory has no room for the answer: ask for fewer rows or fields; \
         what the statement wrote stands"
            .into(),
    )
}

/// What a read is refused where the module's memory has no room for what it
/// reads: the browser module's words are [`no_room_for_answer`]'s.
#[cfg(all(target_arch = "wasm32", not(feature = "statements")))]
pub use no_room_for_answer as no_room_to_read;

/// What a read, or a request to a Durable Object's module, is refused where
/// its memory has no room for what it reads or for its answer: a request
/// refused so has written nothing (fennec-wasm's `object.rs`), so the words
/// say nothing of what stands.
#[cfg(all(target_arch = "wasm32", feature = "statements"))]
#[cold]
#[inline(never)]
pub fn no_room_to_read() -> Error {
    Error::Quota(format!(
        "the module's memory, {} MiB, has no room for what the statement reads: ask for less of it",
        core::arch::wasm32::memory_size(0) / 16
    ))
}

/// What a statement in a Durable Object's module holds of the rows it reads,
/// asked as it reads on (`Database::examine`, and each row, group or value a
/// list is made of): refused once the reserve was given up. A key's children
/// are copied for each row naming it, a few bytes at a time, from the reserve
/// where the memory had no more, and then the copy trapped: 65 798 orders,
/// each with its shop's 1 000 items, in a memory capped at 64 MiB or at 96.
/// Any client that reads could stop the module so, for every request after it
/// until the database was opened again. A module still short from a call
/// before has no reserve to give up, and is asked for a row's room instead.
#[cfg(all(target_arch = "wasm32", feature = "statements"))]
#[inline(always)]
pub(super) fn holds_more() -> Result<()> {
    match SPENT.load(Relaxed) || SHORT.load(Relaxed) && !holds_a_row() {
        true => Err(no_room_to_read()),
        false => Ok(()),
    }
}

/// Whether a load reads on, asked at each record: refused once the module is
/// short, what it makes next having no reserve to come from.
#[cfg(all(target_arch = "wasm32", feature = "statements"))]
pub(super) fn reads_on() -> Result<()> {
    match short() {
        true => Err(refused()),
        false => Ok(()),
    }
}

/// What a `del` keeps of each row it takes away, asked before the row while
/// the module is short: it goes on through the reserve, as what only takes
/// away does, and is put back once that has no room for a row either.
#[cfg(all(target_arch = "wasm32", feature = "statements"))]
#[inline(always)]
pub(super) fn takes_away() -> Result<()> {
    match SHORT.load(Relaxed) && !holds_a_row() {
        true => Err(refused()),
        false => Ok(()),
    }
}

/// Whether the memory has 64 KiB in one piece, a row's room but for the
/// largest: made and let go of. Looked at, or the compiler makes none.
#[cfg(all(target_arch = "wasm32", feature = "statements"))]
#[cold]
#[inline(never)]
fn holds_a_row() -> bool {
    let mut room: Vec<u8> = Vec::new();
    let held = room.try_reserve_exact(64 << 10).is_ok();
    std::hint::black_box(&room);
    held
}

/// A list for `n` of what a read makes at once, `Vec::with_capacity`: in a
/// Durable Object's module asked of its memory, the read refused where it has
/// no room for it. A macro, for every other build to compile what it did: by
/// a function that never failed there the page's module was 14 bytes more.
#[cfg(not(all(target_arch = "wasm32", feature = "statements")))]
macro_rules! holding {
    ($n:expr) => {
        Vec::with_capacity($n)
    };
}
#[cfg(all(target_arch = "wasm32", feature = "statements"))]
macro_rules! holding {
    ($n:expr) => {
        room::held($n)?
    };
}
pub(super) use holding;

/// `holding!`'s list, or the read's refusal.
#[cfg(all(target_arch = "wasm32", feature = "statements"))]
#[inline(always)]
pub(super) fn held<T>(n: usize) -> Result<Vec<T>> {
    list(n).map_err(|_| no_room_to_read())
}

/// Whether the memory holds the two lists `order_rows` and its caller put `n`
/// rows in order with, the place of each and the id of each of the `k` kept:
/// a read refused before they are made where it does not. A read's keys fit
/// and these, 1.8 and 3.7 MB of 458 000 rows, went past the reserve together.
/// Looked at, or the compiler makes neither list and asks nothing.
#[cfg(all(target_arch = "wasm32", feature = "statements"))]
#[inline(never)]
pub(super) fn ordering(n: usize, k: usize) -> Result<()> {
    holds_more()?;
    let lists = (held::<usize>(n)?, held::<DocId>(k.min(n))?);
    std::hint::black_box(&lists);
    Ok(())
}

/// Room for a facet's next value, new or not: its count, its key's slot and
/// the row it was counted for last, each list doubled here where it is full.
/// `false` where the memory has none.
#[cfg(all(target_arch = "wasm32", feature = "statements"))]
#[inline(always)]
pub(super) fn counts(
    counted: &mut Vec<(Value, u64)>,
    index: &mut crate::maps::Map<Vec<u8>, Bucket>,
    last: &mut Vec<usize>,
) -> bool {
    holds_more().is_ok()
        && counted.try_reserve(1).is_ok()
        && index.try_reserve(1).is_ok()
        && last.try_reserve(1).is_ok()
}

/// Room in a read's `rows`, in the ids it found, in a list of its body's
/// (`json.rs`) or in one of a schema's or a text's (`declared.rs`, fennec-ql's
/// parser) for one more, doubled here where they are full, and for what it
/// holds. 65 798 orders read for their shop's items doubled past the reserve,
/// given up a few texts before, under 48 MiB and less.
#[cfg(all(target_arch = "wasm32", feature = "statements"))]
#[inline(always)]
pub fn one_more<T>(rows: &mut Vec<T>) -> Result<()> {
    more(rows, 1)
}

/// The same for `n` laid down at once, a key's ids after another's.
#[cfg(all(target_arch = "wasm32", feature = "statements"))]
#[inline(always)]
pub(super) fn more<T>(rows: &mut Vec<T>, n: usize) -> Result<()> {
    holds_more()?;
    rows.try_reserve(n).map_err(|_| no_room_to_read())
}

/// A key's ids in a list of their own, `Bucket::to_vec`, or the read's refusal.
#[cfg(all(target_arch = "wasm32", feature = "statements"))]
pub(super) fn ids_of(bucket: &Bucket) -> Result<Vec<DocId>> {
    let mut ids = held(bucket.len())?;
    for run in bucket.runs() {
        ids.extend_from_slice(run);
    }
    Ok(ids)
}

/// Every id of a collection, which a read with no filter reads: listed at
/// once, eight bytes an id, and in a Durable Object's module asked of its
/// memory first. A module filled to its end had no such piece left, nor its
/// reserve, and `get t count` over 200 000 rows stopped it.
#[cfg(all(target_arch = "wasm32", feature = "statements"))]
pub(super) fn every(store: &Store) -> Result<Vec<DocId>> {
    let mut ids = held(store.len())?;
    ids.extend(store.iter_ids());
    Ok(ids)
}

/// What a Durable Object's module asks of its memory by what is held of it:
/// whether `n` bytes more fit beside the reserve and the module's own, however
/// many pieces they are made in.
#[cfg(all(target_arch = "wasm32", feature = "statements"))]
static SPARES: std::sync::OnceLock<fn(usize) -> bool> = std::sync::OnceLock::new();

/// See [`regains`].
#[cfg(all(target_arch = "wasm32", feature = "statements"))]
static REGAINS: std::sync::OnceLock<fn()> = std::sync::OnceLock::new();

/// Hands the engine its allocator's answers to both (fennec-wasm's `Reserve`).
#[cfg(all(target_arch = "wasm32", feature = "statements"))]
pub fn set_asks(spares: fn(usize) -> bool, regains: fn()) {
    let _ = SPARES.set(spares);
    let _ = REGAINS.set(regains);
}

/// Asks the module's allocator to take its reserve back in the middle of a
/// call, where the memory holds it again: a compact gives up most of what it
/// held on its way.
#[cfg(all(target_arch = "wasm32", feature = "statements"))]
fn regains() {
    if let (true, Some(f)) = (short(), REGAINS.get()) {
        f();
    }
}

/// Whether `n` bytes more fit in the memory; the read or the write that would
/// make them is refused where they do not.
#[cfg(all(target_arch = "wasm32", feature = "statements"))]
pub(crate) fn spares(n: usize) -> bool {
    fits(n) && !short()
}

/// The same by what is held alone, where what is let go of next takes the module
/// out of being short.
#[cfg(all(target_arch = "wasm32", feature = "statements"))]
fn fits(n: usize) -> bool {
    SPARES.get().is_none_or(|f| f(n))
}

/// Whether the memory has a list of `n` elements in one piece: made, looked at,
/// or the compiler makes none, and let go of.
#[cfg(all(target_arch = "wasm32", feature = "statements"))]
pub(super) fn in_one<T>(n: usize) -> bool {
    let mut v: Vec<T> = Vec::new();
    let held = v.try_reserve_exact(n).is_ok();
    std::hint::black_box(&v);
    held && !short()
}

/// Links the vectors of the field at `pos` that the documents `ids` hold into
/// its graph, a row read at a time; `written` for a graph restored from its
/// record, whose documents written since and holding no vector leave it. A list
/// of them all was 9.2 MB of the 61 that opened 3 000 rows of 768 dimensions,
/// their vectors written over: stored by writes each answered, they opened in 64
/// MiB no more. Its arrays are grown as a write grows them, asked first.
#[cfg(all(target_arch = "wasm32", feature = "statements"))]
pub(super) fn links(c: &mut Collection, pos: usize, ids: &[DocId], written: bool) -> Result<()> {
    let Collection {
        schema,
        store,
        vectors,
        ..
    } = c;
    let Some(ix) = vectors.get_mut(&schema.fields[pos].name) else {
        return Ok(());
    };
    // Before any is placed, as a list of them was gone through: a vector two
    // rows share is one node.
    if written {
        for &id in ids {
            if !store.has_vector(id, pos)? {
                ix.remove(id);
            }
        }
    }
    let mut v = Vec::new();
    for &id in ids {
        if store.read_vector_into(id, pos, &mut v)? {
            if short() || !ix.room_for_nodes(1) {
                return Err(refused());
            }
            ix.insert(id, &v);
        }
    }
    // A graph a server wrote before it had linked everything.
    if ix.unlinked() > 0 {
        ix.link_pending(usize::MAX, &mut |doc, out| {
            store.read_vector_into(doc, pos, out).unwrap_or(false)
        });
    }
    match short() {
        true => Err(refused()),
        false => Ok(()),
    }
}

/// The engine's `build_graph` in a Durable Object's module, whose rows are read
/// one at a time ([`links`]). The graph it replaces stands until this one is
/// whole.
#[cfg(all(target_arch = "wasm32", feature = "statements"))]
pub(super) fn build_graph(
    c: &mut Collection,
    pos: usize,
    spec: crate::schema::VectorIndexSpec,
) -> Result<()> {
    let field = c.schema.fields[pos].name.clone();
    let DataType::Vector(dim, prec) = c.schema.fields[pos].ty else {
        return Err(Error::Type(format!("field `{field}` is not vector<N>")));
    };
    let mut ix = VectorIndex::with_precision(dim, spec, prec);
    if short() || !ix.try_reserve(c.store.len()) {
        return Err(refused());
    }
    let ids = c.store.ids();
    let old = c.vectors.insert(field.clone(), ix);
    let made = links(c, pos, &ids, false);
    if made.is_err() {
        match old {
            Some(old) => c.vectors.insert(field, old),
            None => c.vectors.remove(&field),
        };
    }
    made
}

/// A block's frames grown to hold `more` bytes more, and the claim and the
/// sum [`Block::record`] closes them with in place, as they double -- or the
/// write refused, put back, where the memory has no room to double them.
/// Doubled past it, a statement of 12 000 rows of 470 bytes trapped at 39
/// MiB of a memory capped at 64, its frames going from 4 MiB to 8.
#[cfg(target_arch = "wasm32")]
#[inline(always)]
pub(super) fn frames_hold(frames: &mut Vec<u8>, more: usize) -> Result<()> {
    // The claim's four bytes, cut back to its width, then the sum's.
    #[allow(clippy::arithmetic_side_effects)]
    let more = more + 4 + SUM;
    match frames.capacity() - frames.len() >= more || frames.try_reserve(more).is_ok() {
        true => Ok(()),
        false => Err(refused()),
    }
}

/// `v` grown to hold `more` elements more, exactly, or the statement
/// refused where the memory has no room for them: the list of a
/// statement's documents, made before any is written.
#[cfg(target_arch = "wasm32")]
#[inline(never)]
pub(super) fn exactly<T>(v: &mut Vec<T>, more: usize) -> Result<()> {
    v.try_reserve_exact(more).map_err(|_| refused())
}

/// A list for `n` items, asked of the browser module's memory at once, the
/// statement or the load refused where it has no room for it, rather than
/// doubled as items come, past the memory and the reserve: the rows a load
/// or a build makes a graph or an ordered index from.
#[cfg(target_arch = "wasm32")]
#[inline(always)]
pub(super) fn list<T>(n: usize) -> Result<Vec<T>> {
    let mut v = Vec::new();
    exactly(&mut v, n)?;
    Ok(v)
}

/// A list for a statement's `n` documents, asked of the memory
/// ([`exactly`]) where they are many or the module is short. A few, while it
/// is not, are made as natively: the reserve it holds covers them, as it
/// covers whatever else the statement makes a little at a time, and the
/// statement is refused at its first document once it was given up
/// (`room_for`). Asked of the memory, the two lists of a `put` of one row
/// took two and a half times what `Vec::with_capacity` does, about 0.6% of
/// the statement in the module (`docs/design/browser-module.md`).
#[cfg(target_arch = "wasm32")]
#[inline(always)]
pub(super) fn docs_list<T>(n: usize) -> Result<Vec<T>> {
    match n <= 16 && !short() {
        true => Ok(Vec::with_capacity(n)),
        false => list(n),
    }
}

/// Room in `c`'s graphs for the nodes `docs` place, `old` the version a
/// `set` replaces -- a vector it holds still is no node more -- where they
/// would double past the memory ([`VectorIndex::room_for_nodes`]):
/// refused, put back, before anything changes. Asked of a `put` once, for
/// every document it writes, which its graphs take in one batch after them
/// (`index_written`), and of a `set` at each row. Doubled past the memory
/// the graph's level-0 links trapped, 128 bytes a node at `m = 16`: at
/// 131 072 nodes of 4 dimensions under a memory capped at 48 MiB.
#[cfg(target_arch = "wasm32")]
#[inline(never)]
pub(super) fn graphs_hold(
    c: &mut Collection,
    docs: &[Document],
    old: Option<&Document>,
) -> Result<()> {
    #[cfg(feature = "vector")]
    for (name, ix) in c.vectors.iter_mut() {
        let placed = |d: &&Document| match d.get(name) {
            v @ Some(Value::Vector(_)) => !old.is_some_and(|o| kept(o.get(name), v)),
            _ => false,
        };
        let n = docs.iter().filter(placed).count();
        if n > 0 && !ix.room_for_nodes(n) {
            return Err(refused());
        }
    }
    #[cfg(not(feature = "vector"))]
    let _ = (c, docs, old);
    Ok(())
}

/// Room in `c`'s full `@hash` and `@unique` tables for the key `doc` files
/// in each, where it is not the one `old`, the version a `set` replaces,
/// holds: the module keeps each table whole (`maps::Sharded`), and a full
/// one doubles at its next key. Refused, put back, before the row is
/// written, where the memory has no room to double one. A table with room
/// for a key more is not asked, nor its keys compared: asking it grows
/// nothing ([`row_holds`]).
#[cfg(target_arch = "wasm32")]
#[inline(never)]
fn hashes_hold(c: &mut Collection, doc: &Document, old: &Document) -> Result<()> {
    for (name, ix) in c.hashes.iter_mut() {
        let Some(ix) = ix.get_mut() else { continue };
        let new = doc.at(name);
        if ix.map.len() == ix.map.capacity()
            && new.is_some()
            && !kept(old.at(name), new)
            && !ix.map.try_reserve(1)
        {
            return Err(refused());
        }
    }
    Ok(())
}

/// Whether `new` is the value `old` held, as [`same`] finds it, but for a
/// vector, a text or an int compared as it is first, which encodes neither:
/// what compares equal so is keyed alike -- `codec::encode_key` keys a
/// vector's `-0.0` as `0.0`, which `==` finds equal too -- so only values
/// found apart, a field the row's writer changed, or of another kind, are
/// keyed. Keyed both, each `set` of a collection keeping a graph encoded
/// its vector twice and its `@hash` key twice, a field the `set` did not
/// write as well: 0.5 us a row, 4 to 8.5% of a `set` by key in the module
/// (`docs/design/browser-module.md`). By `Value`'s own `==` it was 524
/// bytes of the module more, its comparisons of every kind.
#[cfg(target_arch = "wasm32")]
#[inline(always)]
fn kept(old: Option<&Value>, new: Option<&Value>) -> bool {
    let alike = match (old, new) {
        (Some(Value::Vector(a)), Some(Value::Vector(b))) => a == b,
        (Some(Value::Text(a)), Some(Value::Text(b))) => a == b,
        (Some(Value::Int(a)), Some(Value::Int(b))) => a == b,
        _ => false,
    };
    alike || same(old, new)
}

/// Room in `c`'s indexes for what a `set`'s row adds to them, `old` the
/// version it replaces and `assigns` its pairs ([`graphs_hold`],
/// [`hashes_hold`]): in line, a look at each table's length and at the
/// fields the pairs write, and a call only where a table is full or a pair
/// writes a graph's field. A field no pair writes is the one `old` holds
/// -- the module registers no hook to change it -- so a graph whose field
/// the `set` leaves takes no node. Asked of each graph at every row, a
/// `set` of a collection keeping one was 1 to 3% slower in the module
/// than with no look at its graphs (`docs/design/browser-module.md`).
#[cfg(target_arch = "wasm32")]
#[inline(always)]
pub(super) fn row_holds(
    c: &mut Collection,
    doc: &Document,
    old: &Document,
    assigns: &[Assign],
) -> Result<()> {
    let graphed = |a: &Assign| {
        a.at.and_then(|p| c.schema.fields.get(p))
            .is_some_and(|f| matches!(f.index, IndexKind::Vector(_)))
    };
    if assigns.iter().any(graphed) {
        graphs_hold(c, std::slice::from_ref(doc), Some(old))?;
    }
    #[cfg(feature = "statements")]
    dimensions(c, std::slice::from_ref(doc))?;
    let full = (c.hashes.iter()).any(|(_, ix)| {
        ix.built()
            .is_some_and(|ix| ix.map.len() == ix.map.capacity())
    });
    match full {
        true => hashes_hold(c, doc, old),
        false => Ok(()),
    }
}

/// Builds `c`'s `@unique` tables nothing has read since the database was opened,
/// before a write asks them for a clash and for room ([`batch_holds`]): built by
/// the first clash asked, after the room was, they doubled past the memory, and a
/// `put` of 1 000 rows into 229 000 stopped the module at each opening again.
/// Out of the page's module, whose bytes stay as they are.
#[cfg(all(target_arch = "wasm32", feature = "statements"))]
#[inline(never)]
pub(super) fn uniques(c: &Collection) -> Result<()> {
    for (name, d) in c.hashes.iter() {
        if !d.asked() && c.schema.indexed(name).is_some_and(|f| f.index.is_unique()) {
            c.hash(name).map_err(|_| refused())?;
        }
    }
    Ok(())
}

/// Room in `c`'s built sparse indexes for the lists of `docs`' dimensions, were
/// each met for the first time.
#[cfg(all(target_arch = "wasm32", feature = "statements"))]
fn dimensions(c: &mut Collection, docs: &[Document]) -> Result<()> {
    for (name, d) in c.sparse.iter_mut() {
        let Some(ix) = d.get_mut() else { continue };
        let of = |d: &Document| match d.get(name) {
            Some(Value::Sparse(_, e)) => e.len(),
            _ => 0,
        };
        if !ix.try_reserve(docs.iter().map(of).sum()) {
            return Err(refused());
        }
    }
    Ok(())
}

/// Room for `docs`' ids where the id index keeps them in a map, far apart as a
/// writer may give them. A text index asks its lengths' as its words go in
/// (`TextIndex::insert`), and a graph's nodes' map has what an opening makes
/// again kept free beside it (`Database::lists_again`).
#[cfg(all(target_arch = "wasm32", feature = "statements"))]
#[inline(never)]
fn ids_hold(c: &mut Collection, docs: &[Document]) -> Result<()> {
    match c.store.room_for(docs.iter().map(|d| d.id)) {
        true => Ok(()),
        false => Err(refused()),
    }
}

/// [`batch_holds`] for a `put` of one document, asked as it is written, of
/// the collection the write looks up: in line, a look at each table's
/// length, and a call only where one is full or a graph may take a node.
#[cfg(target_arch = "wasm32")]
#[inline(always)]
pub(super) fn doc_holds(c: &mut Collection, doc: &Document) -> Result<()> {
    let full = (c.hashes.iter()).any(|(_, ix)| {
        ix.built()
            .is_some_and(|ix| ix.map.len() == ix.map.capacity())
    });
    #[cfg(feature = "statements")]
    {
        dimensions(c, std::slice::from_ref(doc))?;
        ids_hold(c, std::slice::from_ref(doc))?;
    }
    match full || c.vectors.iter().next().is_some() {
        true => batch_holds(c, std::slice::from_ref(doc)),
        false => Ok(()),
    }
}

/// Room in `c`'s indexes for what a `put`'s `docs` add, asked once before
/// any is written: its graphs for the nodes they place ([`graphs_hold`]),
/// and each `@hash` or `@unique` table for as many keys more as there are
/// documents, grown for them now where it has less -- the doubling the
/// statement's keys would make one at a time, which past the memory
/// trapped at 455 000 keys, 60 MiB of 64. Asked of each document, the
/// look cost 100 000 rows put 1 000 at a time 0.6% in the module (fastest
/// of 21). Asked of the statement, a table grows once for its keys: a
/// `put` of 20 000 rows 4 to 5% faster than the module without the guard.
/// A lone document is asked as it is written, of the collection looked up
/// for it there ([`doc_holds`]).
#[cfg(target_arch = "wasm32")]
#[inline(never)]
pub(super) fn batch_holds(c: &mut Collection, docs: &[Document]) -> Result<()> {
    graphs_hold(c, docs, None)?;
    #[cfg(feature = "statements")]
    {
        dimensions(c, docs)?;
        ids_hold(c, docs)?;
    }
    let n = docs.len();
    for (_, ix) in c.hashes.iter_mut() {
        let Some(ix) = ix.get_mut() else { continue };
        if ix.map.capacity() - ix.map.len() < n && !ix.map.try_reserve(n) {
            return Err(refused());
        }
    }
    Ok(())
}

#[cfg(all(target_arch = "wasm32", feature = "statements"))]
impl Collection {
    /// The most the indexes of words nothing has read since the database was
    /// opened come to once a read builds them ([`Derived`]), near enough: 8 times
    /// the rows' bytes, which words met once each, six letters long, come to, and
    /// 18 where no space parts them, as two Han characters are a word of their
    /// own; as often again for each prefix kept, and twice for words kept as
    /// written.
    fn unread(&self) -> usize {
        let mut most = 0usize;
        for (name, _) in self.texts.iter().filter(|(_, d)| !d.asked()) {
            let Some(spec) = self.schema.field(name).and_then(|f| f.text_index()) else {
                continue;
            };
            let prefixes = match spec.prefix_max {
                0 => 0,
                n => (n.saturating_sub(spec.prefix_min) as usize).saturating_add(1),
            };
            let times = (80 + self.unspaced() * (1 + spec.chars as usize))
                .saturating_mul(1 + prefixes)
                .saturating_mul(1 + spec.accents as usize);
            most = most
                .saturating_add((self.store.live_bytes() / 10).saturating_mul(times))
                .saturating_add(self.store.len().saturating_mul(8));
        }
        most
    }

    /// What the first read by each index of keys takes, near enough, those a read
    /// builds from the rows ([`Derived`]): the most those nothing has read come to
    /// once built, and the most any holds beside what it makes as it is built, a
    /// built one's again at the next opening. A table of ints with two `@hash`
    /// fields and a `@sorted` one, opened again every few writes, was filled to
    /// 565 000 rows, each answered 200, and then no `get`, `set` or `del` by a
    /// key was, opened again or compacted: 229 000 had filled it awake.
    fn unread_keys(&self) -> (usize, usize) {
        use std::mem::size_of;
        let n = self.store.len();
        let (mut most, mut beside) = (0usize, 0usize);
        if n == 0 {
            return (0, 0);
        }
        let mut add = |asked: bool, held: usize, by: usize| {
            if !asked {
                most = most.saturating_add(held);
            }
            beside = beside.max(by);
        };
        // The text of the keys, no more in all than the rows hold: once for the
        // fields' own indexes, and again for each over several.
        let live = self.store.live_bytes();
        let mut texts = 0usize;
        let wide = |name: &str| {
            let text = |f: &crate::schema::Field| matches!(f.ty, DataType::Text | DataType::Json);
            self.schema.indexed(name).is_none_or(text)
        };
        // A table at most seven eighths full, of a power of two of places, each a
        // key and its rows; the key's own bytes in a piece of 24, and four ids in one
        // of 40. Made for as many keys as rows, one of few keys is that
        // beside what it comes to.
        let places = (n.saturating_mul(8) / 7 + 1)
            .checked_next_power_of_two()
            .unwrap_or(usize::MAX);
        let table = places.saturating_mul(size_of::<(Vec<u8>, Bucket)>() + 1);
        for (name, d) in self.hashes.iter() {
            if !d.asked() && wide(name) {
                texts = live;
            }
            let has = d.built().map_or(table, |ix| ix.map.table_bytes());
            let held = table.saturating_add(n * 64);
            add(d.asked(), held, table.saturating_sub(has));
        }
        // A list of the keys, then the keys again in their chunks; a text's in a
        // piece of its own.
        let entry = size_of::<(Box<str>, DocId)>();
        for (name, d) in &self.sorted {
            let mut held = n * (entry + 1);
            if !d.asked() && wide(name) {
                texts = live;
                held += n * 16;
            }
            add(d.asked(), held, n * entry);
        }
        // The rows' points listed first.
        let point = size_of::<(DocId, (f64, f64))>();
        for (_, d) in &self.geo {
            add(d.asked(), n * (entry + 1), n * (point + entry));
        }
        // Its rows' keys read first, then put in one at a time, the chunks half
        // empty as they split.
        let key = size_of::<(KeyBytes, DocId)>();
        for (c, d) in &self.composites {
            let mut held = n * (key * 2 + 16) + n.saturating_mul(c.keys.len() * 12);
            if !d.asked() && c.keys.iter().any(|(k, _)| wide(k)) {
                held = held.saturating_add(live);
            }
            add(d.asked(), held, n * size_of::<(DocId, RowKey)>());
        }
        // The largest list of its words, doubled once more.
        for ix in self.texts.values().filter_map(|d| d.built()) {
            add(true, 0, ix.memory_bytes() / 2);
        }
        // A dimension met once has a list of its own.
        for (_, d) in &self.sparse {
            let by = d.built().map_or(0, |ix| ix.memory_bytes() / 2);
            add(d.asked(), live.saturating_mul(20), by);
        }
        // And what an opening leaves in pieces, 16 bytes a row at most: a list is
        // made in one.
        if beside > 0 {
            beside = beside.saturating_add(n * 16);
        }
        (most.saturating_add(texts), beside)
    }

    /// How much of the rows is text past ASCII, in hundredths, by 32 of them
    /// spread over the ids.
    fn unspaced(&self) -> usize {
        let (mut past, mut all) = (0usize, 1usize);
        let step = (self.store.next_id() / 32).max(1);
        for k in 0..32 {
            if let Ok(Some(row)) = self.store.raw(1 + k * step) {
                past += row.iter().filter(|b| **b >= 0x80).count();
                all += row.len();
            }
        }
        past * 100 / all
    }

    /// Builds every index a first read would.
    fn read_by_all(&self) -> bool {
        (self.unbuilt().iter()).all(|(name, kind)| self.warm(name, *kind).is_ok())
    }

    /// Lets go of what a read builds again.
    fn unbuild(&mut self) {
        self.hashes
            .values_mut()
            .for_each(|d| *d = Derived::unbuilt());
        self.texts
            .values_mut()
            .for_each(|d| *d = Derived::unbuilt());
        self.sorted
            .iter_mut()
            .for_each(|(_, d)| *d = Derived::unbuilt());
        self.sparse
            .iter_mut()
            .for_each(|(_, d)| *d = Derived::unbuilt());
        self.geo
            .iter_mut()
            .for_each(|(_, d)| *d = Derived::unbuilt());
        self.composites
            .iter_mut()
            .for_each(|(_, d)| *d = Derived::unbuilt());
    }
}

#[cfg(all(target_arch = "wasm32", feature = "statements"))]
impl Database {
    /// Whether what is stored can be read by each of its indexes in this memory,
    /// `aside` bytes of it kept free: true at once while the most they come to fits
    /// ([`Collection::unread`], [`Collection::unread_keys`]), and otherwise they are
    /// built, here at the write rather than at the first read, which had no room
    /// for them: a table filled until it was refused by a database just opened,
    /// whose writes keep no index up, was never searched again. Built, they count
    /// as held, beside what the next opening takes to build one.
    pub fn readable(&self, aside: usize) -> bool {
        let takes = || {
            let (mut most, mut beside) = (0usize, 0usize);
            for c in self.collections.values() {
                let (keys, by) = c.unread_keys();
                most = most.saturating_add(c.unread()).saturating_add(keys);
                beside = beside.max(by);
            }
            (most, beside)
        };
        let (most, beside) = takes();
        most == 0 && beside == 0
            || spares(most.saturating_add(beside).saturating_add(aside))
            || most > 0
                && self.collections.values().all(Collection::read_by_all)
                && spares(takes().1.saturating_add(aside))
    }

    /// Room for a compact of `targets` in a Durable Object's module, asked before
    /// any record of the database is touched, and refused where there is none. The
    /// graphs it builds again -- those of `targets` holding retired vectors, and
    /// every worn one -- are let go of here, before the live records are copied
    /// and the graphs built, never beside them ([`Self::graphs_again`]): with the
    /// old one standing until the new was whole, a compact of 18 000 rows of 128
    /// dimensions, each written over, stopped the module, and that is what a
    /// caller whose writes the memory refuses is left with. Where that is not
    /// enough, so is everything else `targets` are searched by, which the next
    /// read builds, and a graph the compact itself. Answers the collections whose
    /// graphs went.
    pub(super) fn room_in_place(
        &mut self,
        targets: &[String],
        graphs: bool,
    ) -> Result<Vec<String>> {
        regains();
        let floor = self.worn_floor;
        let mut gone: Vec<(String, usize)> = Vec::new();
        for all in [false, true] {
            let (mut takes, mut gives) = (0usize, 0usize);
            gone.clear();
            for name in self.order.iter().filter(|_| graphs) {
                let c = &self.collections[name];
                for (pos, f) in c.schema.fields.iter().enumerate() {
                    let goes = |ix: &&VectorIndex| match targets.contains(name) {
                        true => ix.dead() > 0 || all && ix.nodes() > 0,
                        false => ix.dead() > 0 && ix.worn(floor),
                    };
                    if let Some(ix) = c.vectors.get(&f.name).filter(goes) {
                        gives = gives.saturating_add(ix.arena_bytes() + ix.graph_bytes());
                        gone.push((name.clone(), pos));
                    }
                }
            }
            for name in targets {
                let store = &self.collections[name].store;
                if store.worth_compacting() || gone.iter().any(|(n, _)| n == name) {
                    // The live records, the segment being filled beside itself as
                    // it doubles, and the ids, a map of them where they are far
                    // apart.
                    let live = store.live_bytes();
                    takes = takes.saturating_add(live + store.ids_room());
                    takes = takes.saturating_add(live.min(crate::store::SEGMENT_MAX) / 2);
                }
            }
            if fits(takes.saturating_sub(gives)) {
                break;
            }
            if all {
                return Err(refused());
            }
            for name in targets {
                if let Some(c) = self.collections.get_mut(name) {
                    c.unbuild();
                }
            }
        }
        // The ids are laid out first, in one piece: the memory may have that many
        // bytes in none. Asked where nothing is let go of yet.
        let ids = |name: &String| self.collections[name].store.ids_room();
        let most = targets.iter().map(ids).max().unwrap_or(0);
        if gone.is_empty() && !in_one::<u8>(most) {
            return Err(refused());
        }
        for (name, pos) in &gone {
            let Some(c) = self.collections.get_mut(name) else {
                continue;
            };
            if let Some(ix) = c.vectors.get_mut(&c.schema.fields[*pos].name) {
                *ix = VectorIndex::with_precision(ix.dim, ix.spec, ix.precision());
            }
        }
        Ok(gone.into_iter().map(|(name, _)| name).collect())
    }

    /// Builds the graphs [`Self::room_in_place`] let go of, no larger than they
    /// were. The memory in too many pieces for one stops the module: a database
    /// that answered without its vectors would answer wrongly, and its host opens
    /// it again as it is stored, the compact not made.
    pub(super) fn graphs_again(&mut self, gone: &[String]) -> Result<()> {
        // What was let go of may hold it again.
        regains();
        for name in gone {
            let Some(c) = self.collections.get_mut(name) else {
                continue;
            };
            for pos in 0..c.schema.fields.len() {
                let IndexKind::Vector(spec) = c.schema.fields[pos].index else {
                    continue;
                };
                let empty = |ix: &VectorIndex| ix.nodes() == 0;
                if c.vectors.get(&c.schema.fields[pos].name).is_some_and(empty)
                    && build_graph(c, pos, spec).is_err()
                {
                    std::process::abort();
                }
            }
        }
        Ok(())
    }

    /// The most an image of the database takes, near enough: every record its
    /// stores hold, each graph's, and what is declared.
    pub(super) fn image_most(&self) -> usize {
        let mut most = self.declared_bytes() as usize + 1024;
        for c in self.collections.values() {
            most += c.store.image_len() + 64;
            for (_, ix) in c.vectors.iter() {
                most += ix.record_most();
            }
        }
        most
    }
}

impl Database {
    /// Room for the schemas `collections` copies, and for their JSON as it
    /// doubles, where `stmt` is one: at the memory's end, 700 collections of
    /// 200 fields stopped the module as they were listed.
    #[cfg(all(target_arch = "wasm32", feature = "statements"))]
    pub(super) fn lists(&self, stmt: &Statement) -> Result<()> {
        if let Statement::ListCollections = stmt {
            let room = held::<u8>((self.declared_bytes() as usize).saturating_mul(3))?;
            std::hint::black_box(&room);
        }
        Ok(())
    }

    /// Room for what the block keeps of each of the `n` rows a statement in a
    /// Durable Object's module is about to set or take away, to put it back
    /// and to say it was written: refused where the memory has none. Grown a
    /// row at a time those lists doubled from 4 MiB to 8 at 262 144 rows, past
    /// the reserve, and a `del` of a full database's rows stopped the module.
    #[cfg(all(target_arch = "wasm32", feature = "statements"))]
    pub(super) fn remembering(&mut self, n: usize) -> Result<()> {
        if let Some(b) = &mut self.block {
            let held = b.was.try_reserve(n).is_ok() && b.notes.try_reserve(n).is_ok();
            if !held || b.heads.try_reserve(n).is_err() {
                return Err(refused());
            }
        }
        Ok(())
    }

    /// Whether the writes of `b` from its `from`th on -- those whose frames
    /// it still holds -- write a document into a collection of the app's or
    /// change a schema other than by a drop. Stops at the first that does:
    /// a `put`'s first frame.
    pub(super) fn grows(&self, b: &Block, from: usize) -> bool {
        let mut start = HEAD_ROOM;
        let mut last: Option<(u32, bool)> = None;
        for &(kind, cid, end) in &b.heads[from.min(b.heads.len())..] {
            let op = b.frames.get(start).copied();
            start = end;
            let adds = match kind {
                REC_DATA => op == Some(crate::store::OP_PUT),
                REC_DROP => false,
                // A slot's mark keeps a run's place, never room the
                // tenant's rows take: a purge carrying one is let through.
                super::REC_STATEMENT => op != Some(super::stored::OP_MARK),
                _ => true,
            };
            if !adds {
                continue;
            }
            let own = match last {
                Some((c, own)) if c == cid => own,
                _ => {
                    let own = self
                        .collections
                        .values()
                        .find(|c| c.id == cid)
                        .is_some_and(|c| crate::declared::own(&c.schema.name));
                    last = Some((cid, own));
                    own
                }
            };
            if !own {
                return true;
            }
        }
        false
    }
}
