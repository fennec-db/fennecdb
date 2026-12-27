//! What a block of writes is held to as it lands, besides the lease: a
//! server's quota of a tenant's file bytes and rows ([`Database::set_limit`]).
//!
//! **Asked as the block lands, its record built.** A quota asked before a
//! write runs lets that write past it by whatever it turns out to add, and a
//! `set` over every row adds the whole collection again: a tenant at 99% of
//! a 100 MB quota would double its file with one statement. Asked here, the
//! record's length is known to the byte and nothing of it is in the file
//! yet, so a block that would take the file past its quota is put back as a
//! failed one is, and no write that adds takes the file past it. A block too
//! large to hold in memory spills into the file before it lands
//! (`Database::spill`), and each spill is asked the same way first: a spill
//! refused writes nothing, where one let through and its block then refused
//! would leave its bytes dead in the file, past the quota, for every
//! refused block of a tenant sending them.
//!
//! **What only takes away always lands.** A block that writes no document
//! into a collection of the app's -- deletes, a drop, a server's own rows
//! (`_idempotency`, `_consumers`, the `_`-named ones, `declared::own`) --
//! is not refused, or a tenant at its quota could not delete its way back
//! under it: a keyed `del` writes its key into `_idempotency`, and counted
//! as growing it would be refused at a full quota. Such a block does add its
//! tombstones to the file; a compact gives them back.
//!
//! Not the browser module's, as the fence is not: a page has no server
//! holding it to a quota, and the module carries none of it. A Durable
//! Object's module (fennec-wasm's `object`) holds its database to the bytes of
//! its live records so ([`Database::live_bytes`], [`Database::declared_bytes`]),
//! which its host may count ahead, where the bytes of a file it does not keep
//! are nothing to it.

use super::*;

/// What a block would leave the file at, asked of a [`Limit`] before its
/// record -- or one of its spills -- is appended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Landing {
    /// The file's bytes as written, the block's earlier spills included.
    pub file: u64,
    /// The bytes the record about to be appended adds.
    pub adds: u64,
    /// Whether the block writes a document into a collection of the app's
    /// or changes a schema other than by a drop: more than taking away.
    pub grows: bool,
    /// The writes the record holds to the app's collections -- a document
    /// put or deleted, a schema changed -- the server's own rows left out:
    /// what a quota of rows written a second charges.
    pub writes: u64,
    /// Whether the block changes a schema or a named statement, so that what
    /// they take is counted again ([`Database::declared_bytes`]).
    #[cfg(target_arch = "wasm32")]
    pub declares: bool,
}

/// What a block of writes is held to as it lands: asked with the database
/// as the block leaves it -- its documents in the stores, its record not
/// yet in the file -- and the [`Landing`]. An `Err` puts the block back,
/// refused as [`Error::Quota`] with the message given.
pub type Limit = Arc<dyn Fn(&Database, &Landing) -> std::result::Result<(), String> + Send + Sync>;

impl Database {
    /// Holds every block of writes from now on to `limit`, or to none.
    /// Replicated writes (`apply`) and a compact are not blocks, and are
    /// not asked: a replica holds what its primary took, and a compact
    /// only gives bytes back.
    pub fn set_limit(&mut self, limit: Option<Limit>) {
        self.limit = limit;
    }

    /// The limit blocks are held to, where one is set: a server's
    /// scheduler tries a run the quota refused again once it changed
    /// (`fennec_http::schedule`), told apart by the `Arc` it is.
    pub fn limit(&self) -> Option<&Limit> {
        self.limit.as_ref()
    }

    /// The documents in the app's own collections -- those not `_`-named
    /// (`declared::own`), which are the database's: idempotency keys,
    /// consumers' places, migrations. A sum over the collections, no
    /// document read: what a rows quota counts.
    pub fn documents(&self) -> u64 {
        self.collections
            .values()
            .filter(|c| !crate::declared::own(&c.schema.name))
            .map(|c| c.store.len() as u64)
            .sum()
    }

    /// The bytes of the documents as the stores hold them, every collection's,
    /// the server's own among them: what a compact would write of them. A sum
    /// over the collections, no document read.
    pub fn live_bytes(&self) -> u64 {
        self.collections
            .values()
            .map(|c| c.store.live_bytes() as u64)
            .sum()
    }

    /// What the schemas and the named statements take of the memory, near
    /// enough to hold a database to: a collection 1 KiB and a field 128 bytes
    /// beside its name, a statement 1 KiB and its text five times, itself and
    /// the tree it is read into. Counted by their records instead, 2 299
    /// collections of 200 fields were 4 MB of a Durable Object's 10 and
    /// filled its module's 64, and the database could not be opened again.
    pub fn declared_bytes(&self) -> u64 {
        let schemas = self.collections.values().map(|c| {
            let fields = c.schema.fields.iter();
            1024 + fields.map(|f| 128 + f.name.len()).sum::<usize>()
        });
        let statements = self.statements.iter().map(|s| 1024 + 5 * s.text.len());
        (schemas.sum::<usize>() + statements.sum::<usize>()) as u64
    }

    /// What the host of a Durable Object's module holds stored, `adds` bytes of
    /// a block's record with it, and what the module holds of the memory for
    /// its records: what opening the database again takes is what is held with
    /// the one in the place of the other (fennec-wasm's `opens_again`). The two
    /// part as an image is taken -- the dead records left out of it, the graphs
    /// put in, a retired vector in each -- and as a compact drops the dead from
    /// the memory alone. Lengths alone, a sum over the collections.
    #[cfg(all(target_arch = "wasm32", feature = "statements"))]
    pub fn stored_and_held(&self, adds: u64) -> (usize, usize) {
        let mut held = (0usize, 0usize);
        for c in self.collections.values() {
            let (own, base) = c.store.frames_held();
            held = (held.0.saturating_add(own), held.1.max(base));
        }
        let stored = self.stored().saturating_add(adds) as usize;
        (stored, held.0.saturating_add(held.1))
    }

    /// The bytes a load lists the rows' ids in beside what is held of the lists,
    /// the server's own collections' among them: 16 a row of the longest array,
    /// doubled with everything stored there and laid out again beside itself;
    /// and of ids far apart, kept in maps, every map's own size again, a graph's
    /// map of its nodes less what a `del` left free there (`store::map_again`).
    /// Counted as an array's, 837 634 such rows filled 64 MiB, each write
    /// answered 200, and their map stopped the module that opened them, at every
    /// opening again.
    #[cfg(all(target_arch = "wasm32", feature = "statements"))]
    pub fn lists_again(&self) -> usize {
        let (mut rows, mut maps) = (0, 0usize);
        for c in self.collections.values() {
            let (held, apart) = c.store.listed();
            rows = held.max(rows);
            let nodes = c.vectors.values().map(VectorIndex::apart);
            maps = nodes.fold(maps.saturating_add(apart), usize::saturating_add);
        }
        maps.saturating_add(rows.saturating_mul(16))
    }

    /// The bytes the database's records came to since it was opened or an image
    /// of it was made: what its host was handed to keep.
    #[cfg(all(target_arch = "wasm32", feature = "statements"))]
    pub fn stored(&self) -> u64 {
        self.appended.load(Relaxed)
    }

    /// Says the host keeps `len` bytes: an image taken, and what was written
    /// since it was begun.
    #[cfg(all(target_arch = "wasm32", feature = "statements"))]
    pub fn stored_as(&mut self, len: u64) {
        *self.appended.get_mut() = len;
    }

    /// An object's block asked of its limit as it lands, its documents in the
    /// stores: the one check a module makes, which spills nothing and charges
    /// no rate.
    #[cfg(target_arch = "wasm32")]
    pub(super) fn held_live(&self, b: &Block) -> Result<()> {
        let Some(limit) = &self.limit else {
            return Ok(());
        };
        let landing = Landing {
            file: self.appended.load(Relaxed),
            adds: b.frames.len() as u64,
            grows: self.grows(b, 0),
            writes: 0,
            declares: b.heads.iter().any(|h| h.0 != REC_DATA),
        };
        limit(self, &landing).map_err(Error::Quota)
    }

    /// The limit's answer to `adds` more bytes holding `writes` writes,
    /// where one is set.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn limited(&self, grows: bool, adds: u64, writes: u64) -> Result<()> {
        let Some(limit) = &self.limit else {
            return Ok(());
        };
        let landing = Landing {
            file: self.appended.load(Relaxed),
            adds,
            grows,
            writes,
        };
        limit(self, &landing).map_err(Error::Quota)
    }
}

impl Database {
    /// The writes of `b` from its `from`th on to a collection of the app's,
    /// not the server's own (`declared::own`): a keyed write's key in
    /// `_idempotency` is not a row the tenant wrote.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn app_writes(&self, b: &Block, from: usize) -> u64 {
        let mut last: Option<(u32, bool)> = None;
        let mut n = 0;
        let mut start = HEAD_ROOM;
        for &(kind, cid, end) in &b.heads[from.min(b.heads.len())..] {
            let op = b.frames.get(start).copied();
            start = end;
            // A slot's mark riding a request's block is a run's, never a
            // write the request is charged for.
            if kind == super::REC_STATEMENT && op == Some(super::stored::OP_MARK) {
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
            n += u64::from(!own);
        }
        n
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Block {
    /// The length of the record [`Block::record`] makes, worked out without
    /// making it: a block across collections would be copied once more.
    pub(super) fn record_len(&self, claim: u32) -> usize {
        let (kind, cid, end) = self.heads[self.heads.len() - 1];
        // A file's record counts its claim and its sum in its length.
        let w = claim_width(claim);
        let whole = |kind: u8, cid: u32, body: usize| {
            head(checked_kind(kind, w), cid, body + w + SUM).1 + body + w + SUM
        };
        if self.heads.len() == 1 || self.heads.iter().all(|h| h.0 == REC_DATA && h.1 == cid) {
            return whole(kind, cid, end - HEAD_ROOM);
        }
        let (mut body, mut start) = (0, HEAD_ROOM);
        for &(kind, cid, end) in &self.heads {
            body += head(kind, cid, end - start).1 + end - start;
            start = end;
        }
        whole(REC_BLOCK, 0, body)
    }
}
