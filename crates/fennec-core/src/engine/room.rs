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
//! Native builds have no reserve and are never short: a server is held to
//! `--max-memory` before a write (`fennec_http`'s `over_ceiling`) and to a
//! tenant's quota as it lands.

use super::*;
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
#[inline(always)]
pub fn read_on() -> Result<()> {
    match SPENT.load(Relaxed) {
        true => Err(refused()),
        false => Ok(()),
    }
}

/// Whether the module is short of memory: a block that adds is refused.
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
/// more than it could grow by, not a ceiling.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
#[cold]
#[inline(never)]
pub fn refused() -> Error {
    no_room("the write: it is put back")
}

/// What a statement that ran is answered where the module's memory has no
/// room for its answer (`json::rows_array_into`): what it wrote stands.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
#[cold]
#[inline(never)]
pub fn no_room_for_answer() -> Error {
    no_room("the answer: what the statement wrote stands")
}

/// The module's memory, in MiB, has no room for `what`.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
fn no_room(what: &str) -> Error {
    #[cfg(target_arch = "wasm32")]
    let pages = core::arch::wasm32::memory_size(0);
    #[cfg(not(target_arch = "wasm32"))]
    let pages = 0;
    Error::Quota(format!(
        "the module's memory, {} MiB, has no room for {what}",
        pages / 16
    ))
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

/// Whether `v` has room for `more` elements more, doubled for them where it
/// has not: `false` where the memory has no room to double it, the reserve
/// given up first. What comes to double past the reserve in the module asks
/// it before it grows, and is refused rather than trap.
#[cfg(target_arch = "wasm32")]
#[inline(always)]
pub(crate) fn holds<T>(v: &mut Vec<T>, more: usize) -> bool {
    v.capacity() - v.len() >= more || v.try_reserve(more).is_ok()
}

/// `v` grown to hold `more` elements more, exactly, or the statement
/// refused where the memory has no room for them: the list of a
/// statement's documents, made before any is written.
#[cfg(target_arch = "wasm32")]
#[inline(never)]
pub(super) fn exactly<T>(v: &mut Vec<T>, more: usize) -> Result<()> {
    v.try_reserve_exact(more).map_err(|_| refused())
}

/// Room in `c`'s indexes for one document more, asked with [`room_for`]
/// before its id is handed out: refused, put back, where one of them would
/// double past the memory -- a graph's arrays a node grows
/// ([`VectorIndex::room_for_node`]), a `@hash` or `@unique` table, which the
/// module keeps whole (`maps::Sharded`). Doubled past it, each trapped: a
/// graph's level-0 links, 128 bytes a node at `m = 16`, first at 32 768
/// nodes, and the table of a `@hash` field at 76 MiB of 128. Asked only
/// where one is full, as the write would grow it: a look at its length a
/// document an index.
#[cfg(target_arch = "wasm32")]
#[inline(never)]
pub(super) fn indexes_hold(c: &mut Collection) -> Result<()> {
    #[cfg(feature = "vector")]
    for (_, ix) in c.vectors.iter_mut() {
        if !ix.room_for_node() {
            return Err(refused());
        }
    }
    for (_, ix) in c.hashes.iter_mut() {
        if let Some(ix) = ix.get_mut() {
            if !ix.map.try_reserve(1) {
                return Err(refused());
            }
        }
    }
    Ok(())
}

impl Database {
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
