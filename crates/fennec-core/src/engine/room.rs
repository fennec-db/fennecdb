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
//! Native builds have no reserve and are never short: a server is held to
//! `--max-memory` before a write (`fennec_http`'s `over_ceiling`) and to a
//! tenant's quota as it lands.

use super::*;
use std::sync::atomic::AtomicBool;

/// Whether the module's allocator spent its reserve and has not taken it
/// back: set and cleared by fennec-wasm's `Reserve` alone.
static SHORT: AtomicBool = AtomicBool::new(false);

/// Says the module spent its reserve (`true`), or took it back.
pub fn set_short(short: bool) {
    SHORT.store(short, Relaxed);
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
pub(crate) fn refused() -> Error {
    #[cfg(target_arch = "wasm32")]
    let pages = core::arch::wasm32::memory_size(0);
    #[cfg(not(target_arch = "wasm32"))]
    let pages = 0;
    Error::Quota(format!(
        "the module's memory, {} MiB, has no room for the write: it is put back",
        pages / 16
    ))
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
