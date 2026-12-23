//! Database engine: where the catalog, execution and persistence meet.

use crate::case::CaseFold;
use crate::changes::{ChangeLog, Since, SCHEMA_MARK};
use crate::codec::{get_uvarint, len_at, put_uvarint, saturated};
use crate::collate::{self, Collation, TextOrder};
use crate::composite::CompositeIndex;
use crate::crc::crc32c;
use crate::error::{not_built, Error, Result};
use crate::geo::GeoIndex;
use crate::history::History;
use crate::members::Members;
use crate::plugin::{Plugin, Registry, WriteOp};
use crate::query::*;
use crate::schema::{collatable, Composite, IndexKind, Metric, Schema, SchemaCell};
use crate::sorted::{Range as SortRange, SortedIndex};
use crate::sparse::SparseIndex;
use crate::store::{Store, OP_DEL, OP_PUT};
use crate::text::{best_first, TextIndex};
use crate::value::{DataType, DocId, Document, Value, VecPrec, SLOT};
use crate::vector::{
    distance, dot, norm, normal_sum, normalized, rescale, score_from_distance, VectorIndex,
};
use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex};

mod aggregate;
pub(crate) mod bucket;
mod weigh;
pub use bucket::Bucket;
#[cfg(not(target_arch = "wasm32"))]
mod digest;
#[cfg(not(target_arch = "wasm32"))]
pub use digest::Digest;
#[cfg(not(target_arch = "wasm32"))]
mod garbage;
#[cfg(not(target_arch = "wasm32"))]
mod handover;
#[cfg(not(target_arch = "wasm32"))]
mod limit;
#[cfg(not(target_arch = "wasm32"))]
pub use limit::{Landing, Limit};
#[cfg(feature = "statements")]
mod bound;
#[cfg(feature = "statements")]
pub use bound::{HookRuns, Ran, Runs, RUNS_KEPT};
#[cfg(feature = "statements")]
mod call;
#[cfg(feature = "statements")]
pub(crate) use call::{branches, compared, handed, is_held, is_long, made, told};
#[cfg(feature = "statements")]
pub use call::{
    claims_carried, examined_across, examined_at_most, request_bound, Across, CallRead, Callee,
    Examined,
};
#[cfg(feature = "statements")]
mod due;
#[cfg(feature = "statements")]
pub(crate) use due::slot_now;
#[cfg(feature = "statements")]
pub use due::{Due, HeldSlot};
#[cfg(feature = "statements")]
mod hooked;
#[cfg(feature = "statements")]
pub use hooked::{ArmedHooks, Event, HeldKey, Judged, Took, HOOK_EVENTS};
mod maintenance;
mod room;
#[cfg(target_arch = "wasm32")]
pub use room::no_room_for_answer;
#[cfg(target_arch = "wasm32")]
#[cfg_attr(not(feature = "vector"), allow(unused_imports))]
pub(crate) use room::short;
pub use room::{asked_back, read_on, refused, set_short};
#[cfg(not(target_arch = "wasm32"))]
pub use room::{charge, give_back, Charged, Values, PAST_VALUES};
mod stored;
use stored::REC_STATEMENT;
#[cfg(feature = "statements")]
pub use stored::{SlotMark, Times};
pub use stored::{Statements, Stored, Timing};
#[cfg(not(target_arch = "wasm32"))]
mod pinned;
#[cfg(not(target_arch = "wasm32"))]
pub use pinned::{Pinned, PinnedImage, PIN_AT, PIN_BUDGET};
#[cfg(not(target_arch = "wasm32"))]
mod prepared;
#[cfg(not(target_arch = "wasm32"))]
pub use prepared::{Prepared, PREPARE_AT};
#[cfg(all(test, feature = "text", feature = "vector"))]
mod doc_floor;
#[cfg(test)]
pub(crate) mod unwinding;
#[cfg(test)]
use unwinding::panic_in;
#[cfg(not(target_arch = "wasm32"))]
mod wake;
#[cfg(not(target_arch = "wasm32"))]
pub use wake::{placeable, Moments};

#[cfg(not(target_arch = "wasm32"))]
pub use garbage::{
    compact_when_due, compact_when_due_in, compact_when_due_until, memory, CompactPolicy,
    Compactor, Garbage, Memory, AUTO_COMPACT_EVERY, AUTO_COMPACT_FLOOR, AUTO_COMPACT_RATIO,
    NO_ROOM, ROOM_SHARE,
};
#[cfg(not(target_arch = "wasm32"))]
pub use maintenance::ended_by_image;
pub use maintenance::{Holds, KeptFor, KeptGraph};

pub const MAGIC: &[u8; 8] = b"FENECDB\x01";

/// The most rows a `near` query may return (`limit + offset`).
///
/// The ANN candidate list is held in memory: `limit 1_000_000_000` means an
/// allocation of exactly that size. Hence the ceiling; when it is exceeded we
/// raise an error instead of truncating silently, because a truncated
/// similarity result is a wrong answer that looks right. Without a `limit`
/// the ceiling is applied as the default top-k.
pub const MAX_NEAR_ROWS: usize = 10_000;

/// The most rows a `match` query may return (`limit + offset`). Same ceiling
/// and the same reason as [`MAX_NEAR_ROWS`]: the top-k heap is sized from the
/// request, and a silently truncated relevance list is a wrong answer that
/// looks right.
pub const MAX_MATCH_ROWS: usize = 10_000;

/// How many `match` candidates `rerank` rescores when the query does not say.
///
/// Measured on BEIR (`make beir`): on FiQA (57 638 documents) 1 000
/// candidates come within 0.0003 of a full dense scan and 200 reach 98% of
/// it; on SciFact 50 already beat the full scan. 200 sits where the curve
/// has flattened on both, and costs 200 vector reads -- under 0.4% of that
/// corpus.
pub const DEFAULT_RERANK_CANDIDATES: usize = 200;

/// How many candidates each side of `fuse` ranks when the query does not
/// say (and never fewer than the page).
///
/// Measured on BEIR (`make beir`), nDCG@10 at 10 / 20 / 100 a side: SciFact
/// 0.701 / 0.699 / 0.687, FiQA 0.364 / 0.366 / 0.358. Up to 61 a side at
/// `k = 60`, a document both searches found outranks every document only
/// one found -- `2 / (60 + 61)` still beats `1 / 61` -- and deeper, agreement
/// in the middle of both lists starts to outvote the top of one. 20 is at or
/// within 0.003 of the best on both, and on FiQA answers in 0.78 ms against
/// 0.98 ms at 100.
pub const DEFAULT_FUSE_CANDIDATES: usize = 20;

/// The rank offset of `fuse`: 60, the value reciprocal rank fusion was
/// published with and the one most implementations keep. Measured on BEIR at
/// 20 a side, anything from 10 to 120 moved nDCG@10 by at most 0.005 on
/// either dataset, which is noise, so the published value stands.
pub const DEFAULT_FUSE_K: usize = 60;

const REC_CREATE: u8 = 1;
const REC_DROP: u8 = 2;
const REC_DATA: u8 = 3;
/// Schema change (an index was added). Field names and types do not change,
/// only the index definition; stored documents therefore stay valid.
const REC_ALTER: u8 = 5;
/// The persisted HNSW graph. Derived data: when it cannot be validated it is
/// ignored and the index is rebuilt.
const REC_GRAPH: u8 = 4;
/// Change counter header -- **at the start of the image**, fixed width:
/// `[6][u64 LE seq][u64 LE body length]`.
///
/// Both decisions are deliberate:
///
/// - **At the start**, because at the end a corrupt or half-written tail
///   would break opening. The end of the file is exactly where the graph
///   stops, and the graph is *derived* data: if it breaks it is ignored and
///   rebuilt. A record erroring in that region would undo that tolerance.
/// - **Fixed width**, because the body length is only known once the body
///   has been written; the placeholder is filled in place. A uvarint would
///   change length and the whole image would have to be shifted.
///
/// The body length says "where this image's own records end": every record
/// after it was written *after* the checkpoint and carries the counter
/// forward (see [`Database::load`]). Older files without the record load
/// correctly too; there the counter is counted from zero.
const REC_SEQ: u8 = 6;
/// `[kind][u64][u64]`
const REC_SEQ_LEN: usize = 1 + 8 + 8;
/// The collection's id counter: `[7][collection-id][length][next_id]`.
///
/// The counter is normally derived from the records -- a replay takes one
/// more than the largest `OP_PUT` id it saw. Since `compact` throws away the
/// tombstones, that derivation is misleading there: the highest deleted id
/// disappears from the image entirely and **would be handed out again** on
/// the next open. A returning id silently binds everything holding on to it
/// (links handed out, a row in a subscriber's hands) to the wrong document;
/// a silent wrong answer is the most expensive kind of bug in this file.
///
/// Only `snapshot` writes it. It has no place on the WAL path: there the
/// tombstones are still present and carry the counter themselves.
const REC_NEXTID: u8 = 7;

/// Which history a database's writes belong to: `[8][0][length][following]
/// [count]{[id: u64 LE][from]}`. Not a write -- it moves no counter -- so a
/// replica never receives it as one; see [`History`].
const REC_HISTORY: u8 = crate::history::RECORD;

/// A block of writes to more than one collection, or holding a schema
/// change among others, which lands whole or not at all
/// ([`Database::execute_block`]): `[9][0][length]{record}`, each a data
/// record or a schema change's. A block's writes to one collection go into
/// one data record of as many frames instead -- the form an image's records
/// take, which a version before blocks reads -- and a lone schema change is
/// the record it always was, so only a block across collections, or a
/// schema change with other writes, needs this kind. A version before
/// blocks refuses it, and one before 10.4 a block holding a schema change,
/// as corrupt. Either way the block is one record, appended whole or cut
/// off whole: a crash leaves none of it.
const REC_BLOCK: u8 = 9;

/// A part of a block not yet landed, which spilled into the file as the
/// block outgrew [`SPILL_AT`] (`Database::spill`): `[10][0][length]{record}`,
/// its body a block record's. It moves no counter, and a load takes it only
/// where a land names it: a crash, a rollback or a block put back leaves it
/// dead in the file, and a load cuts off the ones after the last write. A
/// version before it refuses it as corrupt.
const REC_SPILL: u8 = 10;

/// A block that spilled, landing: `[11][0][length][count]{[place][length]}
/// {record}` -- the spills it takes, by where their bodies are in the file,
/// then the rest of the block's records. A load applies the spills' records
/// in order and then its own, and the counter moves by all their writes. It
/// never travels: a primary's feed is sent the block as the one block record
/// it would have been ([`Sink::land`], [`landed_block`]).
const REC_LAND: u8 = 11;

/// A collection's fields changed (`alter collection`): `[12][collection]
/// [length][change][field][new name][schema]` -- which change, the field it
/// is of, the name a rename gives it (empty otherwise), and the schema
/// after it. A record of its own rather than an `REC_ALTER` with a change
/// byte: a version before it reads every kind-5 record as an index added,
/// and would have taken a field moved for one; this one it refuses. Undone
/// in a block as an index built is ([`Undo::Altered`]).
const REC_FIELDS: u8 = 12;
/// A file's mark that every byte before it was durable: a record of no
/// body whose claim says so ([`CHECKED`]), appended by a file's sink as
/// its database closes after an fsync covered everything it wrote
/// (`fs::FileSink`'s drop) -- the next open then checks nothing behind it.
/// Not a write, never sent to a replica, and written with no fsync of its
/// own: lost, the claims before it stand.
const REC_SYNCED: u8 = 14;
/// A kind's high bit: the record carries its checksum, CRC32C of its head,
/// body and claim, in the last [`SUM`] bytes its length counts --
/// `[kind | 0x80 | width][collection][length][body][claim][sum]`. Every
/// record this version writes into a file has one, the counter's
/// fixed-width head aside; one a version before wrote has none, and loads
/// as it reads. The length counts the claim and the sum so that a version
/// before frames the record as it is and refuses its kind in words
/// ("unknown record kind 131"), never reading them as the next record. The
/// records inside a block, a spill or a land carry none: the one around
/// them covers them (docs/design/storage.md#file-format).
const CHECKED: u8 = 0x80;
/// The two bits under [`CHECKED`] of a checked record's kind byte: its
/// claim's width in bytes, less one. In the head, so a walk over a file's
/// heads -- every open's -- finds where a body ends without reading the
/// record's last page.
const WIDTH: u8 = 0x60;
/// The kind itself, under the width.
const KIND: u8 = 0x1f;
/// A checked record's checksum: the CRC32C, little-endian, last.
const SUM: usize = 4;
/// A checked record's claim, before its sum: 0 for none, or one more than
/// how many [`CLAIM_UNIT`]s before the record's first byte the file was
/// durable to when it was appended -- every byte before that point covered
/// by a completed fsync (or the sync log's), or by a claim the open found
/// -- little-endian, 1 to this many bytes ([`claim_of`]). What an open
/// finds the file's durable point by, and checks the records from there
/// on alone.
const CLAIM_MAX: usize = 4;
/// What a claim counts in: a page, rounded up, so that the point it makes
/// is never past the file's. Counted in bytes, a record more than 254
/// bytes past the last fsync -- most, between a server's periodic syncs --
/// claimed in two or three bytes; counted in pages, one byte reaches a
/// mebibyte back, and the open checks a page more at most.
const CLAIM_UNIT: u64 = 4096;

const FIELD_ADD: u8 = 1;
const FIELD_DROP: u8 = 2;
const FIELD_RENAME: u8 = 3;
/// A field's expiry set or taken off (`alter field f @ttl(..)`): the
/// schema after it, and nothing of the field's ordered index changes.
const FIELD_TTL: u8 = 4;

/// `out` held to the statement's `require <n>`: refused as `Error::Unmet`
/// unless it wrote exactly `n` rows. Refused after the writes, which the
/// block they are in puts back as it puts back any statement that failed --
/// a lone one's block of one, a `/batch` whole. Without it a transfer's
/// debit (`set ... where id = $from and balance >= $amt`) that matched no
/// row answered `affected 0`, the `/batch` went on to the credit, and money
/// was made.
///
/// A write with `returning` answers the rows it wrote, which it counts the
/// same: `limit 1 require 1` is "one job claimed, or none and refused".
fn required(
    verb: &str,
    collection: &str,
    require: &Option<Require>,
    out: Result<Response>,
) -> Result<Response> {
    let n = match (require, &out) {
        (Some(_), Ok(Response::Affected(n))) => *n,
        (Some(_), Ok(Response::Rows(rs))) => rs.rows.len(),
        _ => return out,
    };
    match require {
        Some(r) if n as u64 != r.n => Err(unmet(r, verb, collection, "wrote", n)),
        _ => out,
    }
}
/// A `get`'s rows held to its `require <n>`, as [`required`] holds a
/// write's count: the rows it answers, after `offset` and `limit`. Read in
/// a block -- a `/batch` -- under its write lock, so what it saw is what
/// the writes around it see, and refused, the block is put back.
fn read_required(sel: &Select, rows: ResultSet) -> Result<Response> {
    match &sel.require {
        Some(r) if rows.rows.len() as u64 != r.n => Err(unmet(
            r,
            "get",
            &sel.collection,
            "answered",
            rows.rows.len(),
        )),
        _ => Ok(Response::Rows(rows)),
    }
}

/// The refusal of a count `r` did not meet, `n`: what the statement did,
/// led by the reason its `else` gave where it gave one -- "insufficient
/// funds (`set accounts` wrote 0 rows, and requires 1)" -- which the error
/// reads back ([`Error::reason`]). One `format!` for a write's and a
/// `get`'s, and the reason pushed rather than formatted: each `format!` is
/// code of the browser module's own, and one with the reason's three
/// arguments more was 0.1 KB more than the pushes.
#[inline(never)]
fn unmet(r: &Require, verb: &str, collection: &str, did: &str, n: usize) -> Error {
    let rows = if n == 1 { "row" } else { "rows" };
    let count = format!(
        "`{verb} {collection}` {did} {n} {rows}, and requires {}",
        r.n
    );
    let reason = &*r.reason;
    if reason.is_empty() {
        return Error::Unmet(count);
    }
    let mut m = String::with_capacity(reason.len() + count.len() + 3);
    m.push_str(reason);
    m.push_str(" (");
    m.push_str(&count);
    m.push(')');
    Error::Unmet(m)
}

/// The expiry a [`FIELD_TTL`] change leaves its field with.
fn ttl_after(ch: &FieldChange) -> Option<u64> {
    ch.schema.field(&ch.field).and_then(|f| f.index.ttl())
}

/// A [`REC_FIELDS`] record's body, read.
struct FieldChange {
    op: u8,
    field: String,
    to: String,
    schema: Schema,
}

impl FieldChange {
    fn encode(&self) -> Vec<u8> {
        let mut out = vec![self.op];
        crate::codec::encode_str(&mut out, &self.field);
        crate::codec::encode_str(&mut out, &self.to);
        out.extend_from_slice(&self.schema.encode());
        out
    }

    fn decode(body: &[u8]) -> Result<FieldChange> {
        let op = *body
            .first()
            .ok_or_else(|| Error::Corrupt("an alter record cut short".into()))?;
        if !matches!(op, FIELD_ADD | FIELD_DROP | FIELD_RENAME | FIELD_TTL) {
            return Err(Error::Corrupt(format!("unknown field change {op}")));
        }
        let mut p = 1;
        let field = crate::codec::decode_str(body, &mut p)?;
        let to = crate::codec::decode_str(body, &mut p)?;
        let schema = Schema::decode(body, &mut p)?;
        Ok(FieldChange {
            op,
            field,
            to,
            schema,
        })
    }
}

/// The schema a schema change's record holds: a create's or an index's
/// whole, an alter's after its change.
#[cfg(not(target_arch = "wasm32"))]
fn schema_in(kind: u8, body: &[u8]) -> Result<Schema> {
    match kind {
        REC_FIELDS => FieldChange::decode(body).map(|c| c.schema),
        _ => Schema::decode(body, &mut 0),
    }
}

/// The spills a land names, by where their bodies are in the file and how
/// long they are, and the records after them.
type LandParts<'a> = (Vec<(u64, u64)>, &'a [u8]);

/// A land's body, in its parts.
#[deny(clippy::arithmetic_side_effects)]
fn land_parts(body: &[u8]) -> Result<LandParts<'_>> {
    let mut p = 0;
    let n = len_at!(body, &mut p);
    let mut named: Vec<(u64, u64)> = Vec::with_capacity(n.min(body.len()));
    for _ in 0..n {
        let at = get_uvarint(body, &mut p)?;
        // Its spills in the order the block wrote them into the file, each
        // once (`handover::land_record`): one named at or before the one
        // named before it is no writer's. Taken twice, a spill's writes
        // were replayed and counted twice -- the load's count of the
        // tail's writes, which the change counter is made of, no longer
        // held to the file's bytes; taken out of order, they were replayed
        // in the land's, an earlier write over a later.
        if named.last().is_some_and(|&(last, _)| at <= last) {
            return Err(Error::Corrupt(
                "a land names a spill twice, or out of the order it was written in".into(),
            ));
        }
        named.push((at, get_uvarint(body, &mut p)?));
    }
    let rest = body
        .get(p..)
        .ok_or_else(|| Error::Corrupt("a land cut short".into()))?;
    Ok((named, rest))
}

/// The block record a block that spilled would have been, from the bodies
/// of its spills and its land: what a primary's feed sends its replicas,
/// which apply a block whole.
#[cfg(not(target_arch = "wasm32"))]
#[deny(clippy::arithmetic_side_effects)]
pub fn landed_block(spilled: &[&[u8]], land: &[u8]) -> Result<Vec<u8>> {
    let r = record_at(land, &mut 0)?;
    if r.kind != REC_LAND {
        return Err(Error::Corrupt("not a land".into()));
    }
    let (_, rest) = land_parts(r.body)?;
    // The spills' bodies and the land's: stretches of one file apart, each
    // spill named once ([`land_parts`]), at most the file's length.
    #[allow(clippy::arithmetic_side_effects)]
    let mut body = Vec::with_capacity(spilled.iter().map(|s| s.len()).sum::<usize>() + rest.len());
    for s in spilled {
        body.extend_from_slice(s);
    }
    body.extend_from_slice(rest);
    Ok(framed(REC_BLOCK, 0, &body))
}

/// How the records damage is judged among are laid out ([`judge_after`]):
/// a database file's, or an archive segment's.
#[derive(Clone, Copy, Debug)]
pub struct Laid {
    /// The bytes before each record: an archive segment's time, 8; none in
    /// a file.
    pub prefix: usize,
    /// The point the bytes were durable to before the damage -- a file's,
    /// the survey's; a segment's, the newest claim of a whole record before
    /// it: a whole record after the damage refuses it where it claims them
    /// durable past it.
    pub durable: usize,
}

/// What the bytes after damage say of it ([`judge_after`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum After {
    /// Nothing whole after it says it was durable: a torn tail, cut where
    /// it starts.
    Torn,
    /// The whole record starting at this byte says it was: refused.
    Whole(usize),
    /// What follows could not be judged in the work allowed: refused, as a
    /// version before checksums refused all damage it could not frame past.
    Unjudged,
}

/// How far below the durable point a judgment takes a record's claim to
/// go and still be a record this version appended after it: a claim is
/// rounded down to a page from its own record, and a process opened after
/// a power cut claims from the point its open found, a page under the one
/// before. A filter of what is summed, never a verdict.
const CLAIM_SLACK: usize = 16 * CLAIM_UNIT as usize;

/// Damage at `x` -- the head of a record that fails its sum, ending at
/// `framed`, or, `None`, one no record reads from -- judged by what
/// follows it, laid out as `laid` says: [`After::Whole`] where a record
/// after it is whole by its sum and claims the bytes durable past it,
/// [`After::Torn`] where none is.
///
/// Framed first: a record whose head frames -- a kind this version knows,
/// a length that fits -- holds the damage inside it, and the walk goes on
/// at its end, a record at a time, as long as its end reads as one more
/// (the bytes' end, zeros to it, or a head that frames or runs past it).
/// A head whose length runs past the end of the bytes is a torn tail,
/// whatever came before: nothing after it is looked at. Only a head that
/// does not frame is looked past a byte at a time, for the next record
/// whole by its sum: a head summed only where it frames, its claim is
/// one this version could have written after the durable point, and its
/// end reads as one more; from the first whole one found, the walk goes
/// on by heads again. A long record found so is checked from the sums of
/// the bytes up to each of its ends, kept as the look goes
/// ([`crate::crc::crc32c_after`]), rather than summed again: over 4 MiB of
/// vectors a twentieth of the bytes read as heads, some of megabytes. Every
/// byte summed counts against sixteen times the bytes after the damage and
/// 64 MiB: past that it answers [`After::Unjudged`], refused as a version
/// before refused every head it could not frame. A tear at the end of the
/// bytes is never looked past a byte at a time.
#[deny(clippy::arithmetic_side_effects)]
pub fn judge_after(bytes: &[u8], x: usize, framed: Option<usize>, laid: Laid) -> After {
    let n = bytes.len();
    // Where the zeros the bytes end in start: a loop, where an iterator's
    // `take_while` was 118 bytes of the browser module, taking a zero off
    // their end while they end in one.
    let mut kept = bytes;
    while let [rest @ .., 0] = kept {
        kept = rest;
    }
    let zeros = kept.len();
    let mut j = Judging {
        bytes,
        laid,
        x,
        floor: laid.durable.min(x).saturating_sub(CLAIM_SLACK),
        zeros,
        budget: (n.saturating_sub(x) as u64)
            .saturating_mul(16)
            .saturating_add(64 << 20),
        base: usize::MAX,
        prefix: vec![0],
    };
    let mut step = match framed {
        Some(end) if j.ends_well(end) => Goes::Frame(end),
        // The damage's head, a place in the bytes: one past it is at most
        // one past their length, which `isize::MAX` bounds.
        #[allow(clippy::arithmetic_side_effects)]
        _ => Goes::Scan(x + 1),
    };
    loop {
        step = match step {
            Goes::Frame(e) => {
                // A record's end, at most the bytes' length, and an entry's
                // time before the next head: 8 bytes at most.
                #[allow(clippy::arithmetic_side_effects)]
                let r = e + laid.prefix;
                if e >= j.zeros || r >= n {
                    return After::Torn;
                }
                match head_at(bytes, r, false) {
                    Head::Past => return After::Torn,
                    // `r` is below the bytes' length (above).
                    #[allow(clippy::arithmetic_side_effects)]
                    Head::No => Goes::Scan(r + 1),
                    Head::Fits { end, w } => match j.sum(r, end) {
                        None => return After::Unjudged,
                        Some(true) if j.says(r, end, w) => return After::Whole(r),
                        Some(true) => Goes::Frame(end),
                        // The damage goes on inside it, its length read as
                        // it was written where its end reads as one more.
                        Some(false) if j.ends_well(end) => Goes::Frame(end),
                        // `r` is below the bytes' length (above).
                        #[allow(clippy::arithmetic_side_effects)]
                        Some(false) => Goes::Scan(r + 1),
                    },
                }
            }
            Goes::Scan(from) => {
                j.base = j.base.min(from);
                let mut found = None;
                for r in from..j.zeros {
                    if !may_head(bytes[r]) || !j.time_fits(r) {
                        continue;
                    }
                    let Head::Fits { end, w } = head_at(bytes, r, false) else {
                        continue;
                    };
                    if !j.claim_fits(r, end, w) || !j.ends_well(end) {
                        continue;
                    }
                    match j.sum(r, end) {
                        None => return After::Unjudged,
                        Some(false) => {}
                        Some(true) if j.says(r, end, w) => return After::Whole(r),
                        Some(true) => {
                            found = Some(end);
                            break;
                        }
                    }
                }
                match found {
                    Some(end) => Goes::Frame(end),
                    None => return After::Torn,
                }
            }
        }
    }
}

/// Where a judgment goes on: a walk by heads from where an entry starts,
/// or a look a byte at a time from a record's possible head.
enum Goes {
    Frame(usize),
    Scan(usize),
}

/// A judgment of damage under way ([`judge_after`]).
struct Judging<'a> {
    bytes: &'a [u8],
    laid: Laid,
    /// Where the damage starts.
    x: usize,
    /// The least point a record this version appended after the durable
    /// one claims ([`CLAIM_SLACK`]).
    floor: usize,
    /// Where the zeros the bytes end in start.
    zeros: usize,
    /// The bytes still to be summed.
    budget: u64,
    /// Where a look by bytes first began, and the sum of the bytes from
    /// there to each [`STRIDE`] past it, made as far as a sum needed them.
    base: usize,
    prefix: Vec<u32>,
}

/// How far apart the sums a look by bytes keeps are: a long record found
/// by chance is checked from the two around each of its ends and no more
/// than this many bytes read at each ([`crate::crc::crc32c_after`]).
const STRIDE: usize = 4096;

#[deny(clippy::arithmetic_side_effects)]
impl Judging<'_> {
    /// Whether the record from `r` to `end` is whole by its sum, `None`
    /// once the work allowed is spent.
    fn sum(&mut self, r: usize, end: usize) -> Option<bool> {
        // A head that fits ([`head_at`]) at `r` ends past its varints and
        // a length holding the claim and the sum: its sum starts after it.
        #[allow(clippy::arithmetic_side_effects)]
        let s = end - SUM;
        let want = u32::from_le_bytes(self.bytes[s..end].try_into().ok()?);
        // `s - r`, each time, the record's bytes before its sum (above).
        #[allow(clippy::arithmetic_side_effects)]
        let got = match r >= self.base && s - r > 4 * STRIDE {
            true => {
                let (front, whole) = (self.sum_to(r)?, self.sum_to(s)?);
                crate::crc::crc32c_after(whole, front, (s - r) as u64)
            }
            false => {
                self.budget = self.budget.checked_sub((s - r) as u64)?;
                crc32c(0, &self.bytes[r..s])
            }
        };
        Some(got == want)
    }

    /// The sum of the bytes from [`Self::base`] to `i`, each counted once
    /// against the work allowed, and those after the last stride before
    /// `i` each time.
    fn sum_to(&mut self, i: usize) -> Option<u32> {
        // Asked from the base on alone ([`Self::sum`]: `r >= base`, and
        // its sum's place past `r`).
        #[allow(clippy::arithmetic_side_effects)]
        let k = (i - self.base) / STRIDE;
        while self.prefix.len() <= k {
            // The sums kept, one at least (the base's own, 0), fewer than
            // `k`: the next stride ends `k` strides past the base at most,
            // at `i` at most.
            #[allow(clippy::arithmetic_side_effects)]
            let from = self.base + (self.prefix.len() - 1) * STRIDE;
            self.budget = self.budget.checked_sub(STRIDE as u64)?;
            #[allow(clippy::arithmetic_side_effects)]
            let next = crc32c(
                self.prefix[self.prefix.len() - 1],
                &self.bytes[from..from + STRIDE],
            );
            self.prefix.push(next);
        }
        // `k` strides from the base, at most `i`.
        #[allow(clippy::arithmetic_side_effects)]
        let from = self.base + k * STRIDE;
        #[allow(clippy::arithmetic_side_effects)]
        {
            self.budget = self.budget.checked_sub((i - from) as u64)?;
        }
        Some(crc32c(self.prefix[k], &self.bytes[from..i]))
    }

    /// The point the checked record from `r` to `end`, its claim `w` bytes
    /// wide, claims: `Some(0)` for none, `None` for one more than a page
    /// before the bytes' start, which no record this version wrote makes.
    fn claim(&self, r: usize, end: usize, w: usize) -> Option<usize> {
        // A head that fits ends past a length holding its claim, `w`
        // bytes, and its sum ([`head_at`]).
        #[allow(clippy::arithmetic_side_effects)]
        let c = self.bytes[end - SUM - w..end - SUM]
            .iter()
            .rev()
            .fold(0u64, |c, &b| c << 8 | u64::from(b));
        match c {
            0 => Some(0),
            // Rounded down a page from its own record, a claim may point
            // up to a page before the bytes' start: none, then. Four bytes
            // at most, 1 or more here: `(2^32 - 2) * 2^12` pages back at
            // the most, and a place in the bytes and a page past it.
            c => {
                #[allow(clippy::arithmetic_side_effects)]
                let (back, reach) = ((c - 1) * CLAIM_UNIT, r as u64 + CLAIM_UNIT);
                (back <= reach).then(|| r.saturating_sub(back as usize))
            }
        }
    }

    /// Whether the whole record from `r` says the damage was durable.
    fn says(&self, r: usize, end: usize, w: usize) -> bool {
        self.claim(r, end, w).is_some_and(|p| p > self.x)
    }

    /// Whether the record's claim is one this version could have written
    /// after the durable point: none, or at least [`Self::floor`].
    fn claim_fits(&self, r: usize, end: usize, w: usize) -> bool {
        self.claim(r, end, w)
            .is_some_and(|p| p == 0 || p >= self.floor)
    }

    /// Whether the bytes before a record at `r` read as an archive
    /// entry's time, a number of milliseconds under 2^48 (the year 10889):
    /// stale bytes or a vector's rarely do.
    fn time_fits(&self, r: usize) -> bool {
        // The browser reads no archive.
        if cfg!(target_arch = "wasm32") {
            return true;
        }
        let p = self.laid.prefix;
        p == 0
            || r.checked_sub(p)
                .and_then(|e| self.bytes.get(e..r))
                .and_then(|t| t.try_into().ok())
                .is_some_and(|t: [u8; 8]| u64::from_le_bytes(t) >> 48 == 0)
    }

    /// Whether an entry starting at `e` reads as one more after a record
    /// ending there: the bytes end, or zeros run to their end, or a head
    /// frames there -- its claim one this version could have written --
    /// or runs past their end.
    fn ends_well(&self, e: usize) -> bool {
        // A record's end, at most the bytes' length, and an entry's time
        // before the next head: 8 bytes at most.
        #[allow(clippy::arithmetic_side_effects)]
        let r = e + self.laid.prefix;
        if e >= self.zeros || r >= self.bytes.len() {
            return true;
        }
        if !self.time_fits(r) {
            return false;
        }
        match head_at(self.bytes, r, false) {
            Head::Past => true,
            Head::Fits { end, w } => self.claim_fits(r, end, w),
            Head::No => false,
        }
    }
}

/// Sums again the record of `file` that holds byte `at`: what a test that
/// changes a record's body to one this version must refuse -- a tag, an op
/// it does not know -- does, so that the record is whole and refused for
/// what it holds rather than cut as torn. `false` where no checked record
/// holds it.
#[doc(hidden)]
#[deny(clippy::arithmetic_side_effects)]
pub fn resum(file: &mut [u8], at: usize) -> bool {
    let mut walk = Walk::stopping(file, MAGIC.len());
    let mut found = None;
    while let Ok(Some(r)) = walk.next() {
        if r.at <= at && at < walk.pos {
            found = r.claim_at.map(|_| (r.at, r.sum_at));
            break;
        }
    }
    let Some((from, sum_at)) = found else {
        return false;
    };
    put_sum(file, from, sum_at)
}

/// [`resum`] for every checked record of `file`: what the fuzzer does to a
/// file whose bytes it changed (`crates/fennec-fuzz`), so that an open reads
/// what a record holds rather than stopping at its sum. How many it summed.
#[doc(hidden)]
#[cfg(not(target_arch = "wasm32"))]
pub fn resum_all(file: &mut [u8]) -> usize {
    let mut sums = Vec::new();
    let mut walk = Walk::stopping(file, MAGIC.len());
    while let Ok(Some(r)) = walk.next() {
        if r.claim_at.is_some() {
            sums.push((r.at, r.sum_at));
        }
    }
    sums.iter()
        .filter(|&&(from, sum_at)| put_sum(file, from, sum_at))
        .count()
}

/// The sum of the bytes from `from` to `sum_at` written at `sum_at`: `false`
/// for a record too short to hold its claim and sum, whose `sum_at` is
/// `usize::MAX` ([`Rec::sum_at`]) -- the fuzzer's first finding, which
/// sliced past the file.
#[deny(clippy::arithmetic_side_effects)]
fn put_sum(file: &mut [u8], from: usize, sum_at: usize) -> bool {
    let Some(sum) = file.get(from..sum_at).map(|b| crc32c(0, b)) else {
        return false;
    };
    match file.get_mut(sum_at..sum_at.saturating_add(SUM)) {
        Some(at) => {
            at.copy_from_slice(&sum.to_le_bytes());
            true
        }
        None => false,
    }
}

/// The body of the whole record at the front of `record` when it is of
/// `kind`, checked or not; `None` for any other.
#[deny(clippy::arithmetic_side_effects)]
pub fn record_body(record: &[u8], kind: u8) -> Option<&[u8]> {
    if record.first().is_none_or(|&k| k == REC_SEQ) {
        return None;
    }
    let r = record_at(record, &mut 0).ok()?;
    (r.kind == kind).then_some(r.body)
}

/// Holds every record of a file's bytes to its sum, the image's too, which
/// an open never reads, and those before the point the file was durable
/// to, which it reads unchecked: what `fennec verify` asks of each image an
/// archive keeps, and of a database file, so that damage no open would
/// find is known before a restore or a read needs those bytes. Refused
/// naming the first record that fails, one cut short, or one carrying no
/// sum after one that does; the records counted otherwise.
#[cfg(not(target_arch = "wasm32"))]
#[deny(clippy::arithmetic_side_effects)]
pub fn check_records(bytes: &[u8]) -> Result<u64> {
    if bytes.len() < MAGIC.len() || bytes[..MAGIC.len()] != MAGIC[..] {
        return Err(Error::Corrupt("invalid fennecdb signature".into()));
    }
    let mut walk = Walk::new(bytes, MAGIC.len());
    let (mut n, mut checked) = (0, false);
    while let Some(r) = walk.next()? {
        if !r.holds(bytes) {
            return Err(Error::Corrupt(format!(
                "the record at {} fails its checksum",
                r.at
            )));
        }
        if r.kind != REC_SEQ {
            if checked && !r.checked() {
                return Err(Error::Corrupt(format!(
                    "the record at {} carries no checksum, after records that do",
                    r.at
                )));
            }
            checked |= r.checked();
        }
        // A record read, each a byte of the bytes at least: at most their
        // length.
        #[allow(clippy::arithmetic_side_effects)]
        {
            n += 1;
        }
    }
    match walk.torn {
        true => Err(Error::Corrupt(format!(
            "the record at {} runs past the end of the file",
            walk.pos
        ))),
        false => Ok(n),
    }
}

/// [`check_records`] over a reader, a stretch at a time: what `fennec
/// verify` holds an archive's images and a database file to. An image's
/// data record is its whole store, so read whole an image of 4 GB was 4 GB
/// of memory twice over (the read, and the open beside it); here each
/// record is summed as it streams past, the CRC's state carried from one
/// stretch to the next, and no more than a stretch is held.
#[cfg(feature = "std-fs")]
#[deny(clippy::arithmetic_side_effects)]
pub fn check_reader(input: &mut dyn std::io::Read) -> Result<u64> {
    use std::io::Read;
    let io = |e: std::io::Error| Error::Io(e.to_string());
    let mut r = std::io::BufReader::with_capacity(1 << 20, input);
    let mut magic = [0u8; MAGIC.len()];
    r.read_exact(&mut magic).map_err(|e| match e.kind() {
        std::io::ErrorKind::UnexpectedEof => Error::Corrupt("invalid fennecdb signature".into()),
        _ => io(e),
    })?;
    if magic != MAGIC[..] {
        return Err(Error::Corrupt("invalid fennecdb signature".into()));
    }
    let (mut at, mut n, mut checked) = (MAGIC.len() as u64, 0u64, false);
    let mut chunk = vec![0u8; 1 << 16];
    let short =
        |at: u64| Error::Corrupt(format!("the record at {at} runs past the end of the file"));
    // A record cut short by the bytes' end; any other error of the reader
    // as it came -- a replica's stream halted or cut, a disk's read -- which
    // read as damage of the image had a replica take a halt for a torn one.
    let cut = |e: std::io::Error, at: u64| match e.kind() {
        std::io::ErrorKind::UnexpectedEof => short(at),
        _ => io(e),
    };
    loop {
        let mut kind = [0u8; 1];
        if r.read(&mut kind).map_err(io)? == 0 {
            return Ok(n);
        }
        let byte = kind[0];
        // The counter's head is at the front alone ([`whole_record`]).
        if byte == REC_SEQ && at == MAGIC.len() as u64 {
            let mut h = [0u8; REC_SEQ_LEN - 1];
            r.read_exact(&mut h).map_err(|e| cut(e, at))?;
            // The signature's length and the head's, the first record.
            #[allow(clippy::arithmetic_side_effects)]
            {
                at += REC_SEQ_LEN as u64;
                n += 1;
            }
            continue;
        }
        if !known(byte) {
            return Err(unknown_kind(byte, at as usize));
        }
        // The head's two uvarints, read a byte at a time and kept for the
        // sum, which covers them.
        let mut head = vec![byte];
        let mut vals = [0u64; 2];
        for v in &mut vals {
            let mut shift = 0;
            loop {
                let mut b = [0u8; 1];
                r.read_exact(&mut b).map_err(|e| cut(e, at))?;
                head.push(b[0]);
                // An eleventh byte, or a tenth above 1: bits past the 64th,
                // which no writer makes ([`codec::get_uvarint`]).
                if shift > 63 || (shift == 63 && b[0] > 1) {
                    return Err(Error::Corrupt(format!(
                        "the record at {at} has a bad length"
                    )));
                }
                *v |= u64::from(b[0] & 0x7f) << shift;
                // 63 at most, past which the byte before was refused.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    shift += 7;
                }
                if b[0] & 0x80 == 0 {
                    break;
                }
            }
        }
        let len = vals[1];
        let is_checked = byte & CHECKED != 0;
        if checked && !is_checked {
            return Err(Error::Corrupt(format!(
                "the record at {at} carries no checksum, after records that do"
            )));
        }
        checked |= is_checked;
        let summed = match is_checked {
            true => len.checked_sub(SUM as u64).ok_or_else(|| short(at))?,
            false => len,
        };
        let mut crc = crc32c(0, &head);
        let mut left = summed;
        while left > 0 {
            let take = left.min(chunk.len() as u64) as usize;
            r.read_exact(&mut chunk[..take]).map_err(|e| cut(e, at))?;
            if is_checked {
                crc = crc32c(crc, &chunk[..take]);
            }
            // `take` is at most what is left.
            #[allow(clippy::arithmetic_side_effects)]
            {
                left -= take as u64;
            }
        }
        if is_checked {
            let mut sum = [0u8; SUM];
            r.read_exact(&mut sum).map_err(|e| cut(e, at))?;
            if u32::from_le_bytes(sum) != crc {
                return Err(Error::Corrupt(format!(
                    "the record at {at} fails its checksum"
                )));
            }
        }
        // The bytes the record took from the reader, every one read above:
        // `at` counts what the reader gave, and `n` the records among them,
        // neither of which a stream takes to 2^64.
        #[allow(clippy::arithmetic_side_effects)]
        {
            at += head.len() as u64 + len;
            n += 1;
        }
    }
}

/// The writes a record holds, which is how far it moves the change counter:
/// a data record's frames, a block's records' writes, one for a schema
/// change, none for what is not a write. A feed counting records by their
/// numbers -- a replica's, an archive's -- counts them with this.
#[deny(clippy::arithmetic_side_effects)]
pub fn writes_in(record: &[u8]) -> Result<u64> {
    if record.is_empty() {
        return Ok(0);
    }
    let r = record_at(record, &mut 0)?;
    let body = r.body;
    match r.kind {
        REC_DATA => frames_in(body),
        REC_BLOCK => {
            let mut n = 0;
            each_inner(body, &mut |kind, _, inner| {
                // A write a frame or a record, each a byte of the body at
                // least: at most its length.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    n += match kind {
                        REC_DATA => frames_in(inner)?,
                        _ => 1,
                    };
                }
                Ok(())
            })?;
            Ok(n)
        }
        REC_CREATE | REC_DROP | REC_ALTER | REC_FIELDS | REC_STATEMENT => Ok(1),
        // The land's own records; the spills' are counted where it is
        // loaded, since it never travels.
        REC_LAND => {
            let (_, rest) = land_parts(body)?;
            let mut n = 0;
            each_inner(rest, &mut |kind, _, inner| {
                // A write a frame or a record, each a byte of the body at
                // least: at most its length.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    n += match kind {
                        REC_DATA => frames_in(inner)?,
                        _ => 1,
                    };
                }
                Ok(())
            })?;
            Ok(n)
        }
        _ => Ok(0),
    }
}

/// Where a reader of a file's writes stands ([`tail_find`],
/// [`tail_read`]): at byte `pos`, just after the record holding write
/// `seq`, or at the image's end with `seq` its last write.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TailAt {
    pub pos: usize,
    pub seq: u64,
}

/// The writes a write's record of kind `kind` holds, as [`writes_in`]
/// counts them, from its body: what a walk of a file's tail counts with.
/// Not `writes_in` itself: a third caller of it had the release build's LTO
/// stop inlining it into fennec-http's `Feed::push`, a call more on every
/// write a primary makes, read off the binary again with this walk calling
/// it (docs/design/replication.md#a-writes-time).
#[cfg(not(target_arch = "wasm32"))]
#[deny(clippy::arithmetic_side_effects)]
fn writes_of(kind: u8, body: &[u8]) -> Result<u64> {
    match kind {
        REC_DATA => frames_in(body),
        REC_BLOCK => {
            let mut n = 0;
            each_inner(body, &mut |kind, _, inner| {
                // A write a frame or a record, each a byte of the body at
                // least: at most its length.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    n += match kind {
                        REC_DATA => frames_in(inner)?,
                        _ => 1,
                    };
                }
                Ok(())
            })?;
            Ok(n)
        }
        _ => Ok(1),
    }
}

/// Where in `records` -- whole records as a feed carries them, the first
/// write among them numbered `first` -- the record holding write `upto`
/// ends, where one ends there: `None` where `upto` is inside a record, past
/// them all, or after a land (which travels as a block). What a replica
/// lands before it pins its copy at a change its primary named, the rest
/// landed after (fennec-http's `Follower`, `docs/design/replication.md`,
/// *A replica compares itself*). Counts as [`writes_in`] does, through
/// [`writes_of`]: a third caller of `writes_in` stopped its inlining into
/// `Feed::push`.
#[cfg(not(target_arch = "wasm32"))]
#[deny(clippy::arithmetic_side_effects)]
pub fn records_through(records: &[u8], first: u64, upto: u64) -> Result<Option<usize>> {
    let (mut pos, mut last) = (0, first.saturating_sub(1));
    while pos < records.len() && last < upto {
        let r = record_at(records, &mut pos)?;
        let writes = match r.kind {
            REC_CREATE | REC_DROP | REC_ALTER | REC_FIELDS | REC_STATEMENT | REC_DATA
            | REC_BLOCK => writes_of(r.kind, r.body)?,
            REC_LAND => return Ok(None),
            _ => 0,
        };
        last = last
            .checked_add(writes)
            .ok_or_else(|| Error::Corrupt("writes past the change counter".into()))?;
        if writes > 0 && last == upto {
            return Ok(Some(pos));
        }
    }
    Ok(None)
}

/// A write's record as a feed holds it, the writes in it, and where it
/// ends in the file ([`tail_step`]).
#[cfg(not(target_arch = "wasm32"))]
type TailRecord<'a> = (std::borrow::Cow<'a, [u8]>, u64, usize);

/// The next write's record after byte `from` of a file -- as a feed holds
/// it: a land and the spills it names as the one block record a replica
/// applies ([`landed_block`]) -- with the writes it holds and where it
/// ends. What is no write (the history, a graph, a close's mark, a spill
/// on its own) is passed over; `None` at the file's end.
#[cfg(not(target_arch = "wasm32"))]
#[deny(clippy::arithmetic_side_effects)]
fn tail_step(bytes: &[u8], from: usize) -> Result<Option<TailRecord<'_>>> {
    use std::borrow::Cow;
    let mut pos = from;
    // The spills since the last write, as the load keeps them: a land takes
    // the ones it names, by where their bodies lie.
    let mut spills: Vec<(usize, usize)> = Vec::new();
    while pos < bytes.len() {
        let start = pos;
        let r = record_at(bytes, &mut pos)?;
        match r.kind {
            REC_CREATE | REC_DROP | REC_ALTER | REC_FIELDS | REC_STATEMENT | REC_DATA
            | REC_BLOCK => {
                let rec = &bytes[start..pos];
                return Ok(Some((Cow::Borrowed(rec), writes_of(r.kind, r.body)?, pos)));
            }
            REC_SPILL => spills.push((r.body_at, r.body.len())),
            REC_LAND => {
                let (named, _) = land_parts(r.body)?;
                let mut bodies = Vec::with_capacity(named.len());
                for (at, len) in named {
                    let Some(&(s, n)) = spills
                        .iter()
                        .find(|s| s.0 as u64 == at && s.1 as u64 == len)
                    else {
                        return Err(Error::Corrupt(
                            "a land names a spill the file does not hold".into(),
                        ));
                    };
                    // A spill's body, read from these bytes: it ends inside
                    // them.
                    #[allow(clippy::arithmetic_side_effects)]
                    bodies.push(&bytes[s..s + n]);
                }
                let block = landed_block(&bodies, &bytes[start..pos])?;
                let writes = writes_of(REC_BLOCK, record_at(&block, &mut 0)?.body)?;
                return Ok(Some((Cow::Owned(block), writes, pos)));
            }
            REC_HISTORY | REC_GRAPH | REC_NEXTID | REC_SYNCED | REC_SEQ => {}
            k => {
                return Err(Error::Corrupt(format!(
                    "a record of kind {k} after a file's image"
                )))
            }
        }
    }
    Ok(None)
}

/// Where the record holding write `next` begins among the records after a
/// file's image -- `bytes`, the file as far as it is durable -- as the
/// place just after the write before it, which is `next - 1` where a
/// record begins at `next` and before it where a block's record holds it.
/// `None` where the image holds it, or the file holds no write that far.
/// The records an image holds are never read: the walk starts at its end.
#[cfg(not(target_arch = "wasm32"))]
#[deny(clippy::arithmetic_side_effects)]
pub fn tail_find(bytes: &[u8], next: u64) -> Result<Option<TailAt>> {
    if bytes.len() < MAGIC.len() || bytes[..MAGIC.len()] != MAGIC[..] {
        return Err(Error::Corrupt("invalid fennecdb signature".into()));
    }
    let mut pos = MAGIC.len();
    let mut seq = 0;
    // The image's counter header: its last write and where its body ends.
    // A file without one counts every record, as its load does.
    if bytes.get(pos) == Some(&REC_SEQ) {
        let r = record_at(bytes, &mut pos)?;
        seq = u64::from_le_bytes(r.body[..8].try_into().unwrap());
        let len = u64::from_le_bytes(r.body[8..16].try_into().unwrap());
        pos = pos.saturating_add(saturated(len));
    }
    if next <= seq {
        return Ok(None);
    }
    tail_walk(bytes, TailAt { pos, seq }, next)
}

/// [`tail_find`] from `from`, a place a walk of the same file reached
/// before -- where a record after the image begins, `from.seq` the last
/// write before it -- where it lies before `next`: a reader paging on
/// walks from where its last page ended rather than from the image's end
/// (fennec-http's `Feed::file_tail`). From the image's end otherwise. The
/// caller holds `from` to the file: a place in another is no place here.
#[cfg(not(target_arch = "wasm32"))]
pub fn tail_find_from(bytes: &[u8], from: Option<TailAt>, next: u64) -> Result<Option<TailAt>> {
    match from {
        Some(at) if at.seq < next && at.pos >= MAGIC.len() && at.pos <= bytes.len() => {
            tail_walk(bytes, at, next)
        }
        _ => tail_find(bytes, next),
    }
}

/// The walk of [`tail_find`] on from `at`.
#[cfg(not(target_arch = "wasm32"))]
#[deny(clippy::arithmetic_side_effects)]
fn tail_walk(bytes: &[u8], mut at: TailAt, next: u64) -> Result<Option<TailAt>> {
    while let Some((_, writes, end)) = tail_step(bytes, at.pos)? {
        let last = tail_count(at.seq, writes)?;
        if last >= next {
            return Ok(Some(at));
        }
        at = TailAt {
            pos: end,
            seq: last,
        };
    }
    Ok(None)
}

/// The last write of a record holding `writes` after `seq`: past `u64` in
/// no file a write made.
#[cfg(not(target_arch = "wasm32"))]
fn tail_count(seq: u64, writes: u64) -> Result<u64> {
    seq.checked_add(writes)
        .ok_or_else(|| Error::Corrupt("a file's writes counted past 2^64".into()))
}

/// The records after `at` as a feed holds them, onto `out`, each one's last
/// write onto `lasts`: those whose last write is `upto` at most, about
/// `max` bytes of them (one at least), up to the first `keep` refuses --
/// `at` moved past them.
#[cfg(not(target_arch = "wasm32"))]
#[deny(clippy::arithmetic_side_effects)]
pub fn tail_read(
    bytes: &[u8],
    at: &mut TailAt,
    upto: u64,
    max: usize,
    keep: &mut dyn FnMut(u64) -> bool,
    out: &mut Vec<u8>,
    lasts: &mut Vec<u64>,
) -> Result<()> {
    loop {
        // Past the records read, a record the file holds only part of --
        // being written as the file was mapped -- ends them, after the last
        // whole one.
        let (record, writes, end) = match tail_step(bytes, at.pos) {
            Ok(Some(step)) => step,
            Ok(None) => break,
            Err(_) if !lasts.is_empty() => break,
            Err(e) => return Err(e),
        };
        let last = match tail_count(at.seq, writes) {
            Ok(last) => last,
            Err(_) if !lasts.is_empty() => break,
            Err(e) => return Err(e),
        };
        if writes > 0 {
            // Two lengths of bytes in memory, `isize::MAX` each at most.
            #[allow(clippy::arithmetic_side_effects)]
            if last > upto || !out.is_empty() && out.len() + record.len() > max || !keep(last) {
                break;
            }
            out.extend_from_slice(&record);
            lasts.push(last);
        }
        *at = TailAt {
            pos: end,
            seq: last,
        };
    }
    Ok(())
}

/// The frames in a data record's body.
#[deny(clippy::arithmetic_side_effects)]
fn frames_in(body: &[u8]) -> Result<u64> {
    let mut n = 0;
    let mut pos = 0;
    while pos < body.len() {
        // Past the op, a byte of the body.
        #[allow(clippy::arithmetic_side_effects)]
        {
            pos += 1;
        }
        get_uvarint(body, &mut pos)?;
        let len = len_at!(body, &mut pos);
        // Held to what is left rather than added, as the replay holds it:
        // a length near 2^64 wrapped `pos` back into the record in a
        // release build, its frames counted again, and a debug build's
        // add overflowed. `pos` is in the body, past the varints read.
        #[allow(clippy::arithmetic_side_effects)]
        if len > body.len() - pos {
            return Err(Error::Corrupt("a frame runs past its record".into()));
        }
        // Held to the body above; a frame counted, each 3 bytes at least.
        #[allow(clippy::arithmetic_side_effects)]
        {
            pos += len;
            n += 1;
        }
    }
    Ok(n)
}

/// A write, as [`Database::changes_in`] reads it out of a record.
#[cfg(not(target_arch = "wasm32"))]
pub struct Change {
    /// The change counter's number for it.
    pub seq: u64,
    /// Its collection's name; `None` for one this database no longer
    /// knows.
    pub collection: Option<String>,
    pub kind: ChangeKind,
}

#[cfg(not(target_arch = "wasm32"))]
pub enum ChangeKind {
    /// A document written, `None` where its collection is not known.
    Put(DocId, Option<Document>),
    Del(DocId),
    Create(Schema),
    /// An index made, or a field added, dropped or renamed: the schema
    /// after it, which the documents after it are read by.
    Alter(Schema),
    Drop,
    /// A named statement defined or dropped: a write, numbered as one, of
    /// no collection's rows -- what a reader of the changes passes over,
    /// its cursor with it.
    Statement,
}

/// [`Database::changes_in`]'s walk: the schemas by collection id, as the
/// records change them, and the number of the last write handed over.
#[cfg(not(target_arch = "wasm32"))]
struct ChangeWalk<'a> {
    known: HashMap<u32, Schema>,
    seq: u64,
    go: bool,
    each: &'a mut dyn FnMut(Change) -> bool,
}

#[cfg(not(target_arch = "wasm32"))]
#[deny(clippy::arithmetic_side_effects)]
impl ChangeWalk<'_> {
    fn record(&mut self, kind: u8, cid: u32, body: &[u8]) -> Result<()> {
        if kind == REC_STATEMENT {
            self.hand(None, ChangeKind::Statement);
            return Ok(());
        }
        if kind != REC_DATA {
            let what = match kind {
                REC_DROP => ChangeKind::Drop,
                _ => {
                    let schema = schema_in(kind, body)?;
                    self.known.insert(cid, schema.clone());
                    match kind {
                        REC_CREATE => ChangeKind::Create(schema),
                        _ => ChangeKind::Alter(schema),
                    }
                }
            };
            let collection = match kind {
                REC_DROP => self.known.remove(&cid).map(|s| s.name),
                _ => self.known.get(&cid).map(|s| s.name.clone()),
            };
            self.hand(collection, what);
            return Ok(());
        }
        let cut = || Error::Corrupt("a write record cut short".into());
        let mut p = 0;
        while p < body.len() && self.go {
            let op = body[p];
            // Past the op, just read.
            #[allow(clippy::arithmetic_side_effects)]
            {
                p += 1;
            }
            let id = get_uvarint(body, &mut p)?;
            let plen = len_at!(body, &mut p);
            // Added checked, as the apply does: a length near 2^64 wrapped.
            let end = p.checked_add(plen).ok_or_else(cut)?;
            let payload = body.get(p..end).ok_or_else(cut)?;
            p = end;
            let schema = self.known.get(&cid);
            let what = match (op, schema) {
                (OP_PUT, Some(schema)) => ChangeKind::Put(id, Some(schema.read_doc(id, payload)?)),
                (OP_PUT, None) => ChangeKind::Put(id, None),
                _ => ChangeKind::Del(id),
            };
            let collection = schema.map(|s| s.name.clone());
            self.hand(collection, what);
        }
        Ok(())
    }

    fn hand(&mut self, collection: Option<String>, kind: ChangeKind) {
        // One a write the records hold, from the one before their first:
        // at most their last, which their caller numbered (fennec-http's
        // `cdc::lines`, from [`tail_read`]'s, counted checked).
        #[allow(clippy::arithmetic_side_effects)]
        {
            self.seq += 1;
        }
        let seq = self.seq;
        self.go = (self.each)(Change {
            seq,
            collection,
            kind,
        });
    }
}

/// What [`each_inner`] hands a block's records to: each one's kind,
/// collection id and body.
type Inner<'a> = dyn FnMut(u8, u32, &[u8]) -> Result<()> + 'a;

/// Walks a block's records, each a data record or a schema change's -- a
/// block holds nothing else -- handing `f` its kind, collection id and
/// body.
#[deny(clippy::arithmetic_side_effects)]
fn each_inner(body: &[u8], f: &mut Inner<'_>) -> Result<()> {
    let mut pos = 0;
    while pos < body.len() {
        let r = record_at(body, &mut pos)?;
        if !matches!(
            r.kind,
            REC_DATA | REC_CREATE | REC_DROP | REC_ALTER | REC_FIELDS | REC_STATEMENT
        ) {
            return Err(Error::Corrupt(
                "a block holds a record that is no write".into(),
            ));
        }
        f(r.kind, r.cid, r.body)?;
    }
    Ok(())
}

/// A record of the file, checked: `[kind | CHECKED | width][collection id]
/// [length][body][claim][sum]`, its length counting the claim and the sum.
/// One that claims nothing ([`claim_of`]): an image's, a graph's, the
/// history's, a feed's.
fn framed(kind: u8, cid: u32, body: &[u8]) -> Vec<u8> {
    framed_claiming(kind, cid, body, 0)
}

/// [`framed`], claiming `claim` ([`claim_of`]): a write's record, appended
/// where the database knows where it goes.
fn framed_claiming(kind: u8, cid: u32, body: &[u8], claim: u32) -> Vec<u8> {
    let w = claim_width(claim);
    let (h, n) = head(checked_kind(kind, w), cid, body.len() + w + SUM);
    let mut out = Vec::with_capacity(n + body.len() + w + SUM);
    out.extend_from_slice(&h[..n]);
    out.extend_from_slice(body);
    closed(&mut out, claim, w);
    out
}

/// The claim, `w` bytes of it, and the sum of everything before it, after
/// the head and body of the checked record `out` holds, which has the room
/// for them: all four bytes of the claim, then the length cut back to its
/// width -- a store of four, where `[..w]` was a call to `memcpy`.
fn closed(out: &mut Vec<u8>, claim: u32, w: usize) {
    let end = out.len() + w;
    out.extend_from_slice(&claim.to_le_bytes());
    out.truncate(end);
    let sum = crc32c(0, out);
    out.extend_from_slice(&sum.to_le_bytes());
}

/// The claim of a record appended at `at` in a file durable to `durable`
/// (`Sink::durable`): one more than the distance back to it in pages,
/// rounded up, or 0 -- no claim -- where nothing past the signature is
/// known durable, or it is not behind the record, or further back than
/// four bytes count.
pub(crate) fn claim_of(at: u64, durable: u64) -> u32 {
    match durable {
        d if d <= MAGIC.len() as u64 => 0,
        d if d > at => 0,
        d => u32::try_from((at - d).div_ceil(CLAIM_UNIT) + 1).unwrap_or(0),
    }
}

/// How many bytes a claim takes: the fewest that hold it.
fn claim_width(claim: u32) -> usize {
    match claim {
        0..=0xff => 1,
        0x100..=0xffff => 2,
        0x1_0000..=0xff_ffff => 3,
        _ => 4,
    }
}

/// The kind byte of a checked record of `kind` whose claim is `w` bytes.
fn checked_kind(kind: u8, w: usize) -> u8 {
    CHECKED | (((w - 1) as u8) << 5) | kind
}

/// A record of the file, as this version writes it, claiming nothing: what
/// a test or a tool writing a file of its own makes one with, `kind` the
/// plain one.
pub fn record(kind: u8, cid: u32, body: &[u8]) -> Vec<u8> {
    framed(kind, cid, body)
}

/// [`record`] appended at `at` in a file every byte before `durable` of
/// which was durable then: what a tool writes a file as a server would
/// leave it with (`examples/open.rs`), and a test a file whose durable
/// point it knows.
pub fn record_claiming(kind: u8, cid: u32, body: &[u8], at: u64, durable: u64) -> Vec<u8> {
    framed_claiming(kind, cid, body, claim_of(at, durable))
}

/// The mark a file's sink appends as its database closes, every byte
/// before it durable ([`REC_SYNCED`]).
#[cfg(feature = "std-fs")]
pub(crate) fn synced_mark() -> Vec<u8> {
    framed_claiming(REC_SYNCED, 0, &[], 1)
}

#[cfg(all(test, feature = "std-fs"))]
thread_local! {
    /// Set by a test that holds a cut's every state to the bytes each way
    /// of opening wrote, which a fork's random id would make differ
    /// ([`Database::fork_if_unclean`]).
    pub(crate) static NO_OPEN_FORK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// Set by a test that holds a cut's states with the fork in them: the
    /// id drawn for it in place of a random one, so that every way of
    /// opening writes the same bytes.
    pub(crate) static OPEN_FORK_ID: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// The head of a block record 2^63 - 1 bytes long, whose length runs past
/// the end of any file: what an open's cut writes right after its mark
/// (`fs::FileSink::cut`), over the torn record's next bytes, which the cut
/// then takes away with the rest of them. A walk stops there as at any torn
/// tail, nothing after it read or judged ([`whole_record`]), so a power cut
/// after the write and before the cut leaves a file every open cuts right
/// after the mark, whatever the torn record went on to hold. A single zero there stopped the walk too, but as
/// a head no record reads from, which the open judges by what follows
/// ([`judge_after`]): a record past it whole by its sum and claiming past
/// it -- a client's text so made, or a later spill of a dead block that an
/// fsync covered -- refused the open.
///
/// Plain, of no sum: the walk reads it as it read a checked one, but a
/// judgment takes it for no record's head ([`head_at`]), so a whole record
/// right before it -- the history an open forks, which the cut keeps
/// between the mark and this head -- never ends there to the judgment of a
/// row below the cut while the mark's kind byte is still the cut's zero.
/// Checked, it did: the look past the zero found that record, claiming
/// nothing, stopped at this head as at a torn tail, and the row the disk
/// had damaged was cut with the synced rows after it, at every cut that
/// forked (docs/design/storage.md, *The cut's order*).
#[cfg(feature = "std-fs")]
pub(crate) const CUT_SHORT: [u8; 11] = [
    REC_BLOCK, 0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x7f,
];

/// `records` as a version before checksums wrote them: each record's claim
/// and sum taken off, its kind's bits too and its length its body's. What
/// a primary sends a replica, an archiver or a `restore` that does not say
/// it reads sums -- an older binary, which refuses a checked record -- so
/// that it follows through a rolling upgrade (`/_replication`'s `sums`).
#[cfg(not(target_arch = "wasm32"))]
#[deny(clippy::arithmetic_side_effects)]
pub fn plain_records(records: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(records.len());
    let mut pos = 0;
    while pos < records.len() {
        let at = pos;
        let r = record_at(records, &mut pos)?;
        if r.checked() {
            let (h, n) = head(r.kind, r.cid, r.body.len());
            out.extend_from_slice(&h[..n]);
            out.extend_from_slice(r.body);
        } else {
            out.extend_from_slice(&records[at..pos]);
        }
    }
    Ok(out)
}

/// A record a follower writing a file of its own takes from its primary --
/// an archiver's segment -- written onto `out` as that file's: held to its
/// sum where it carries one, and claiming what [`claim_of`] makes of `at`,
/// where it goes, and `durable`, how far that file was durable -- never the
/// primary's claim, of the primary's file. In place where the claim fits
/// the record's width, its sum carried on from its head and body's, as a
/// replica's land does; framed anew otherwise, a version before checksums'
/// record among them, so that the file holds no record without a sum after
/// one with (docs/design/storage.md#file-format). `checked` says whether
/// one with came before it on its stream, and is set once one has: a
/// primary writes all of its records with a sum or none, so one without
/// after one with is a checked record whose high bit flipped on its way,
/// refused, never framed anew around its claim and sum.
#[cfg(not(target_arch = "wasm32"))]
#[deny(clippy::arithmetic_side_effects)]
pub fn claimed_into(
    out: &mut Vec<u8>,
    record: &[u8],
    at: u64,
    durable: u64,
    checked: &mut bool,
) -> Result<()> {
    let claim = claim_of(at, durable);
    let r = record_at(record, &mut 0)?;
    if r.claim_at.is_none() && *checked {
        return Err(Error::Corrupt(
            "a record that carries no checksum, after records that do".into(),
        ));
    }
    if let Some(c) = r.claim_at {
        let (head, holds) = r.summed(record).unwrap_or((0, false));
        if !holds {
            return Err(Error::Corrupt("a record that fails its checksum".into()));
        }
        *checked = true;
        // Its sum held: its claim, `c..sum_at`, was read, 1 to 4 bytes of
        // it by its kind's width (`record_at`), and the sum's 4 after it.
        #[allow(clippy::arithmetic_side_effects)]
        let w = r.sum_at - c;
        if claim_width(claim) <= w {
            let mut trailer = [0u8; CLAIM_MAX + SUM];
            trailer[..w].copy_from_slice(&claim.to_le_bytes()[..w]);
            let sum = crc32c(head, &trailer[..w]);
            #[allow(clippy::arithmetic_side_effects)]
            trailer[w..w + SUM].copy_from_slice(&sum.to_le_bytes());
            out.extend_from_slice(&record[..c]);
            #[allow(clippy::arithmetic_side_effects)]
            out.extend_from_slice(&trailer[..w + SUM]);
            return Ok(());
        }
    }
    out.extend_from_slice(&framed_claiming(r.kind, r.cid, r.body, claim));
    Ok(())
}

/// What the whole record at the front of `record`, laid at `at` in its
/// file, says of itself: `None` where it carries no sum, else whether its
/// sum holds and, where it does, the point it claims every byte before
/// which was durable as it was appended (0 for none). What an archive's
/// reader finds how far a segment was synced from ([`claimed_into`]).
///
/// A record naming a collection no create gives, which [`record_at`]
/// refuses, is summed as any other ([`whole_head`]): read as carrying no
/// sum, one whole by it was judged as damage and cut from the segment
/// where nothing after it claimed past it, where a version before took it
/// and a restore refused it as it applied it -- as an open refuses it.
#[cfg(not(target_arch = "wasm32"))]
#[deny(clippy::arithmetic_side_effects)]
pub fn checked_claim(record: &[u8], at: usize) -> Option<(bool, usize)> {
    let (c, sum_at) = match record_at(record, &mut 0) {
        Ok(r) if !r.holds(record) => return Some((false, 0)),
        Ok(r) => (r.claim_at?, r.sum_at),
        Err(_) => match whole_head(record, 0)? {
            (_, _, false) => return Some((false, 0)),
            // A head that fits ends past a length holding its claim and
            // its sum ([`head_at`]).
            #[allow(clippy::arithmetic_side_effects)]
            (end, w, true) => (end - SUM - w, end - SUM),
        },
    };
    let mut v = [0u8; 4];
    let raw = &record[c..sum_at];
    v[..raw.len()].copy_from_slice(raw);
    let point = match u64::from(u32::from_le_bytes(v)) {
        0 => 0,
        // 1 or more, of four bytes: `(2^32 - 2) * 2^12` at most.
        #[allow(clippy::arithmetic_side_effects)]
        v => at.saturating_sub(saturated((v - 1) * CLAIM_UNIT)),
    };
    Some((true, point))
}

/// An image ([`Database::snapshot`]) as a version before checksums wrote
/// one: its records as [`plain_records`] makes them, the counter's head
/// saying the image's new length.
#[cfg(not(target_arch = "wasm32"))]
#[deny(clippy::arithmetic_side_effects)]
pub fn plain_image(image: &[u8]) -> Result<Vec<u8>> {
    if image.len() < MAGIC.len() || image[..MAGIC.len()] != MAGIC[..] {
        return Err(Error::Corrupt("invalid fennecdb signature".into()));
    }
    let mut out = image[..MAGIC.len()].to_vec();
    let mut pos = MAGIC.len();
    let counter = image.get(pos) == Some(&REC_SEQ);
    if counter {
        // `pos` is the signature's length here: the counter's head after
        // it.
        #[allow(clippy::arithmetic_side_effects)]
        let h = image
            .get(pos..pos + REC_SEQ_LEN)
            .ok_or_else(|| Error::Corrupt("truncated counter header".into()))?;
        out.extend_from_slice(h);
        #[allow(clippy::arithmetic_side_effects)]
        {
            pos += REC_SEQ_LEN;
        }
    }
    out.extend_from_slice(&plain_records(&image[pos..])?);
    if counter {
        // `out` holds the signature and the head (above), then the
        // records; the head's length is 9 bytes into it.
        #[allow(clippy::arithmetic_side_effects)]
        let at = MAGIC.len() + 9;
        #[allow(clippy::arithmetic_side_effects)]
        let len = (out.len() - MAGIC.len() - REC_SEQ_LEN) as u64;
        #[allow(clippy::arithmetic_side_effects)]
        out[at..at + 8].copy_from_slice(&len.to_le_bytes());
    }
    Ok(out)
}

/// A record inside a block, a spill or a land: `[kind][collection id]
/// [length][body]`, with no sum of its own -- the record around it holds it.
fn frame_into(out: &mut Vec<u8>, kind: u8, cid: u32, body: &[u8]) {
    let (h, n) = head(kind, cid, body.len());
    out.extend_from_slice(&h[..n]);
    out.extend_from_slice(body);
}

/// A checked record written into an [`ImageOut`] as its body is: the head
/// first, the sum carried over every byte after it, and written last
/// ([`Self::end`]). An image's records are written so, a data record's
/// body a stretch of its store at a time; they claim nothing, the image
/// being durable whole before it is the database's file.
pub(crate) struct Summed<'a> {
    out: &'a mut dyn ImageOut,
    sum: u32,
    /// How `out` frames the record ([`ImageOut::framing`]).
    #[cfg(not(target_arch = "wasm32"))]
    framing: Framing,
}

impl<'a> Summed<'a> {
    /// The head of a record whose body is `len` bytes, written.
    pub(crate) fn begin(out: &'a mut dyn ImageOut, kind: u8, cid: u32, len: usize) -> Result<Self> {
        #[cfg(not(target_arch = "wasm32"))]
        let framing = out.framing();
        #[cfg(not(target_arch = "wasm32"))]
        let (kind, len) = match framing {
            Framing::Summed => (checked_kind(kind, 1), len + 1 + SUM),
            Framing::Later => {
                out.later(Later::Record)?;
                (checked_kind(kind, 1), len + 1 + SUM)
            }
            // As `plain_records` frames a checked record anew.
            Framing::Plain => (kind, len),
        };
        #[cfg(target_arch = "wasm32")]
        let (kind, len) = (checked_kind(kind, 1), len + 1 + SUM);
        let (h, n) = head(kind, cid, len);
        out.write(&h[..n])?;
        Ok(Summed {
            out,
            sum: crc32c(0, &h[..n]),
            #[cfg(not(target_arch = "wasm32"))]
            framing,
        })
    }

    /// The claim, none, and the sum, written: the record is whole.
    pub(crate) fn end(mut self) -> Result<()> {
        // The sum the out makes as it writes the record out, of the bytes
        // from its head; a plain record ends with its body.
        #[cfg(not(target_arch = "wasm32"))]
        match self.framing {
            Framing::Summed => {}
            Framing::Later => {
                self.out.write(&[0])?;
                return self.out.later(Later::Sum);
            }
            Framing::Plain => return Ok(()),
        }
        self.write(&[0])?;
        self.out.write(&self.sum.to_le_bytes())
    }

    /// `store`'s live records, `len` bytes, as the record's body
    /// ([`Store::compact_live`]): written, or held by an out that writes
    /// them as it writes the image out ([`Later::Live`]).
    pub(crate) fn write_live(&mut self, store: &Store, len: usize) -> Result<()> {
        #[cfg(not(target_arch = "wasm32"))]
        if self.framing != Framing::Summed {
            return self.out.later(Later::Live(store, len));
        }
        let _ = len;
        store.compact_live(self)
    }
}

impl ImageOut for Summed<'_> {
    fn write(&mut self, bytes: &[u8]) -> Result<()> {
        self.sum = crc32c(self.sum, bytes);
        self.out.write(bytes)
    }
    #[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
    fn in_turn(&self, file: u64, live: u64) -> Option<crate::store::InTurn> {
        self.out.in_turn(file, live)
    }
    #[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
    fn settle(&mut self) -> Result<()> {
        self.out.settle()
    }
    #[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
    fn go_on(&self, at: &'static str) -> Result<()> {
        self.out.go_on(at)
    }
    fn write_kept(&mut self, kept: Kept) -> Result<()> {
        self.sum = crc32c(self.sum, kept.bytes());
        self.out.write_kept(kept)
    }
    fn at(&self) -> u64 {
        self.out.at()
    }
    /// Only ever past the record: a patch inside it would leave its sum
    /// another body's.
    fn patch(&mut self, at: u64, bytes: &[u8]) -> Result<()> {
        self.out.patch(at, bytes)
    }
}

/// A checked record of `body`, written into `out` whole.
pub(crate) fn put_record(out: &mut dyn ImageOut, kind: u8, cid: u32, body: &[u8]) -> Result<()> {
    let mut w = Summed::begin(out, kind, cid, body.len())?;
    w.write(body)?;
    w.end()
}

/// A record, as a walk over a file or a feed of them finds it.
struct Rec<'a> {
    /// Its kind, [`CHECKED`] and the width taken off.
    kind: u8,
    cid: u32,
    /// Where it starts, and where its body does, in the bytes walked.
    at: usize,
    body_at: usize,
    body: &'a [u8],
    /// Where a checked record's claim is, its sum right after it at
    /// `sum_at` -- both `usize::MAX` for one too short to hold them -- and
    /// `None` for a record with none.
    claim_at: Option<usize>,
    sum_at: usize,
}

#[deny(clippy::arithmetic_side_effects)]
impl Rec<'_> {
    /// Whether the record is as it was written, in `bytes`, the ones it was
    /// read from: its sum is its head's, body's and claim's, or it carries
    /// none. What a torn tail's zeros or stale bytes inside a record fail.
    fn holds(&self, bytes: &[u8]) -> bool {
        match self.claim_at {
            None => true,
            Some(_) => self.summed(bytes).is_some_and(|(_, ok)| ok),
        }
    }

    /// For a checked record: the sum of its head and body -- what a replica
    /// carries over the claim it writes in place of its primary's -- and
    /// whether the record's own sum holds.
    fn summed(&self, bytes: &[u8]) -> Option<(u32, bool)> {
        let c = self.claim_at?;
        let (Some(front), Some(claim), Some(&[a, b, d, e])) = (
            bytes.get(self.at..c),
            bytes.get(c..self.sum_at),
            bytes.get(self.sum_at..self.sum_at.wrapping_add(SUM)),
        ) else {
            return Some((0, false));
        };
        let head = crc32c(0, front);
        Some((
            head,
            crc32c(head, claim) == u32::from_le_bytes([a, b, d, e]),
        ))
    }

    /// The point every byte before which a checked record claims was
    /// durable as it was appended -- `None` where it claims none. Read from
    /// its claim, which only a sum that holds vouches for. Native only: the
    /// browser looks for no durable point, and checks every record past
    /// the image.
    #[cfg(not(target_arch = "wasm32"))]
    fn claimed(&self, bytes: &[u8]) -> Option<usize> {
        self.claimed_at(bytes, self.at)
    }

    /// [`Self::claimed`] of a record read out of the file on its own, its
    /// first byte `at` in the file ([`surveyed`]).
    #[cfg(not(target_arch = "wasm32"))]
    fn claimed_at(&self, bytes: &[u8], at: usize) -> Option<usize> {
        let c = self.claim_at?;
        let raw = bytes.get(c..self.sum_at)?;
        let mut v = [0u8; 4];
        v[..raw.len()].copy_from_slice(raw);
        match u32::from_le_bytes(v) as u64 {
            0 => None,
            // 1 or more, of four bytes: `(2^32 - 2) * 2^12` at most.
            #[allow(clippy::arithmetic_side_effects)]
            v => at.checked_sub(saturated((v - 1) * CLAIM_UNIT)),
        }
    }

    /// Whether it carries a sum.
    fn checked(&self) -> bool {
        self.claim_at.is_some()
    }
}

/// A record naming a collection id no create gives: one past `u32`, which
/// `as u32` read as its low bits -- another collection's id -- or the last
/// `u32`, past which the next id has nowhere to go
/// ([`Database::create_collection`] gives every id below it). Taken, an
/// open's and a replica's `cid + 1` overflowed (the fuzzer's `image`
/// target).
#[cold]
#[inline(never)]
fn unmade_collection(cid: u64) -> Error {
    Error::Corrupt(format!(
        "a record names collection {cid}, an id no create gives"
    ))
}

/// A file whose change counter, with the writes after its image counted,
/// reaches `u64::MAX` or would pass it: no change number is left for the
/// next write, and no write leaves the counter there ([`numbered`]).
#[cold]
#[inline(never)]
fn past_counter() -> Error {
    Error::Corrupt("the change counter leaves no number for the next write".into())
}

/// The change number a record of `writes` writes ends at, the counter at
/// `seq`: refused where it would reach `u64::MAX` -- or pass it, the sum
/// wrapping -- before any of the record reaches the file. An open refuses
/// a counter there ([`past_counter`]), so a write that took it would leave
/// a file no open reads, and the next write's number would wrap.
#[inline(always)]
fn numbered(seq: u64, writes: u64) -> Result<u64> {
    match seq.checked_add(writes) {
        Some(at) if at < u64::MAX => Ok(at),
        _ => Err(counter_spent()),
    }
}

/// What a write is told whose change numbers would take the counter to
/// `u64::MAX` ([`numbered`]): a limit, refused before the file holds any
/// of it.
#[cold]
#[inline(never)]
fn counter_spent() -> Error {
    Error::Query("the change counter has no number left for these writes".into())
}

/// The record at `*pos` -- `[kind][collection][length][body]`, its claim
/// and sum after the body where its kind's high bit says, or the counter's
/// fixed-width head -- and `*pos` moved past it: how a record handed whole
/// is read, a feed's or a block's. A walk over a file reads each head once,
/// where it judges it ([`whole_record`]), and makes its record of what it
/// read there ([`Rec::framed`]) as this makes it, in a copy of its own
/// that a unit test holds to this one, head by head
/// (`a_walk_makes_each_record_as_record_at_does_and_a_short_one_holds_nothing`):
/// this one made through that, it was no longer inlined where a replica
/// notes a block's records (`note_record`), 403 instructions an op more of
/// the gate's `sync-apply` on aarch64. The claim's width is in the kind
/// byte, so neither is read here.
#[deny(clippy::arithmetic_side_effects)]
fn record_at<'a>(bytes: &'a [u8], pos: &mut usize) -> Result<Rec<'a>> {
    let at = *pos;
    let kind = bytes[at];
    if kind == REC_SEQ {
        // Past `at`, a byte of the bytes: `isize::MAX` bounds their length,
        // and 17 bytes past it.
        #[allow(clippy::arithmetic_side_effects)]
        let (body_at, end) = (at + 1, at + REC_SEQ_LEN);
        let body = bytes
            .get(body_at..end)
            .ok_or_else(|| Error::Corrupt("truncated counter header".into()))?;
        *pos = end;
        return Ok(Rec {
            kind,
            cid: 0,
            at,
            body_at,
            body,
            claim_at: None,
            sum_at: 0,
        });
    }
    // Past the kind, just read.
    #[allow(clippy::arithmetic_side_effects)]
    let mut p = at + 1;
    let cid = match get_uvarint(bytes, &mut p)? {
        c if c < u32::MAX as u64 => c as u32,
        c => return Err(unmade_collection(c)),
    };
    let len = len_at!(bytes, &mut p);
    let all = bytes
        .get(p..p.saturating_add(len))
        .ok_or_else(|| Error::Corrupt("a record cut short".into()))?;
    // Held inside the bytes by the slice just taken.
    #[allow(clippy::arithmetic_side_effects)]
    {
        *pos = p + len;
    }
    if kind & CHECKED == 0 {
        return Ok(Rec {
            kind,
            cid,
            at,
            body_at: p,
            body: all,
            claim_at: None,
            sum_at: 0,
        });
    }
    // A claim of 1 to 4 bytes, by the width's two bits, and the sum.
    #[allow(clippy::arithmetic_side_effects)]
    let trailer = (((kind & WIDTH) >> 5) + 1) as usize + SUM;
    let (body, claim_at, sum_at) = match len.checked_sub(trailer) {
        // `p + len` is inside the bytes (above), and the trailer, the sum
        // among it, inside `len`.
        #[allow(clippy::arithmetic_side_effects)]
        Some(n) => (&all[..n], p + n, p + len - SUM),
        None => (&all[..0], usize::MAX, usize::MAX),
    };
    Ok(Rec {
        kind: kind & KIND,
        cid,
        at,
        body_at: p,
        body,
        claim_at: Some(claim_at),
        sum_at,
    })
}

impl<'a> Rec<'a> {
    /// The record of `kind` whose head at `at` names `cid`, `all` its
    /// bytes from its body's start at `body_at` to its end: a checked one's
    /// claim and sum taken off their end. What a walk makes of a head it
    /// has read and judged ([`whole_record`]), as [`record_at`] makes it of
    /// one it reads.
    #[inline(always)]
    #[deny(clippy::arithmetic_side_effects)]
    fn framed(kind: u8, cid: u32, at: usize, body_at: usize, all: &'a [u8]) -> Rec<'a> {
        if kind & CHECKED == 0 {
            return Rec {
                kind,
                cid,
                at,
                body_at,
                body: all,
                claim_at: None,
                sum_at: 0,
            };
        }
        let len = all.len();
        // A claim of 1 to 4 bytes, by the width's two bits, and the sum.
        #[allow(clippy::arithmetic_side_effects)]
        let trailer = (((kind & WIDTH) >> 5) + 1) as usize + SUM;
        let (body, claim_at, sum_at) = match len.checked_sub(trailer) {
            // `all` is the bytes from `body_at` to the record's end
            // ([`whole_record`]), and the trailer, the sum among it,
            // inside them.
            #[allow(clippy::arithmetic_side_effects)]
            Some(n) => (&all[..n], body_at + n, body_at + len - SUM),
            None => (&all[..0], usize::MAX, usize::MAX),
        };
        Rec {
            kind: kind & KIND,
            cid,
            at,
            body_at,
            body,
            claim_at: Some(claim_at),
            sum_at,
        }
    }
}

/// The whole records of a file, from `pos`: what a load, a repoint and the
/// search for the last graphs each walk. It stops at the end or at a record
/// cut short or zeros to the end ([`whole_record`]) -- `torn`, `pos` where
/// it starts -- which is the walker's to judge: a crash's torn tail, or
/// damage inside an image. A kind it does not know it refuses -- or, a walk
/// [`Self::stopping`], stops at, `refused` saying what it would have said.
struct Walk<'a> {
    bytes: &'a [u8],
    pos: usize,
    torn: bool,
    /// Where a record is known to end whatever its last byte: the walk's
    /// start, then the image's end once the load has read its counter
    /// header ([`zero_tail`]).
    edge: usize,
    /// Whether a head that reads as no record -- a kind this version does
    /// not know, zeros with a byte after them -- stops the walk rather than
    /// refuse it: a load's, which judges what stops it by the file's claims
    /// in a file this version wrote, and refuses as before in one it did
    /// not.
    stops: bool,
    /// What such a head would have been refused as.
    refused: Option<Error>,
}

#[deny(clippy::arithmetic_side_effects)]
impl<'a> Walk<'a> {
    fn new(bytes: &'a [u8], pos: usize) -> Walk<'a> {
        Walk {
            bytes,
            pos,
            torn: false,
            edge: pos,
            stops: false,
            refused: None,
        }
    }

    /// A walk that stops at a head reading as no record ([`Self::stops`]).
    fn stopping(bytes: &'a [u8], pos: usize) -> Walk<'a> {
        Walk {
            stops: true,
            ..Walk::new(bytes, pos)
        }
    }

    fn next(&mut self) -> Result<Option<Rec<'a>>> {
        if self.pos >= self.bytes.len() {
            return Ok(None);
        }
        match whole_record(self.bytes, &mut self.pos, self.edge) {
            Ok(Some(r)) => Ok(Some(r)),
            Ok(None) => {
                self.torn = true;
                Ok(None)
            }
            Err(e) if self.stops => {
                self.refused = Some(e);
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }
}

/// A record's head, `[kind][collection][length]`, and how many of the bytes
/// it took: the one place a head is written, the counter's fixed-width one
/// aside ([`image_head`]). Into an array, so that a block's can go into the
/// room it left before its frames.
fn head(kind: u8, cid: u32, len: usize) -> ([u8; HEAD_ROOM], usize) {
    let mut h = [0u8; HEAD_ROOM];
    h[0] = kind;
    let mut n = 1;
    for mut v in [cid as u64, len as u64] {
        while v >= 0x80 {
            h[n] = (v as u8) | 0x80;
            v >>= 7;
            n += 1;
        }
        h[n] = v as u8;
        n += 1;
    }
    (h, n)
}

/// The room a block leaves before its frames for the header of the data
/// record they land as -- a kind, then a collection id and a length, at
/// most 5 and 10 bytes as uvarints -- so the frames are not copied again.
const HEAD_ROOM: usize = 16;

/// The writes of a block not yet landed ([`Database::execute_block`]).
#[derive(Default)]
struct Block {
    /// `HEAD_ROOM` bytes, then each write's frame, as the store holds it --
    /// or, for a schema change, its record's body.
    frames: Vec<u8>,
    /// Per write: its record's kind, its collection, and where its frame
    /// ends in `frames`.
    heads: Vec<(u8, u32, usize)>,
    /// The writes to note on the change feed once the block lands.
    notes: Vec<(u32, DocId)>,
    /// Per collection written: where its store stood before the first.
    marks: Vec<(u32, crate::store::Mark)>,
    /// Per write, what puts it back.
    was: Vec<Undo>,
    /// Whether [`Database::begin`] opened it -- a `/batch`, the browser
    /// module's `run` of several -- rather than a lone statement: its statements are a batch
    /// together, so a `put` in it leaves its vectors waiting, and they are
    /// linked [`LINK_AT`] at a time on every core and at its end.
    defers: bool,
    /// Per collection and vector field, the nodes the block's `put`s left
    /// waiting since they were last linked: the newest of the field's
    /// waiting nodes, since nothing else leaves one while a block is open.
    waiting: Vec<(u32, String, usize)>,
    /// Where the block's spills' bodies are in the file (`Database::spill`),
    /// and how many of its writes they hold -- the first of `heads`, whose
    /// frames `frames` no longer holds.
    #[cfg(not(target_arch = "wasm32"))]
    spilled: Vec<(u64, u64)>,
    #[cfg(not(target_arch = "wasm32"))]
    spilled_writes: usize,
    /// The file as mapped when the block last spilled: its land reads the
    /// spills' bodies from there for a feed.
    #[cfg(not(target_arch = "wasm32"))]
    spill_base: Option<crate::store::Base>,
    /// A spill could not be made: the block spills no more, and lands
    /// holding its frames as a block that never spilled does.
    #[cfg(not(target_arch = "wasm32"))]
    unspillable: bool,
    /// Whether a spill of it wrote more than it took away, which its land
    /// is judged with ([`Database::set_limit`]): those frames are in the
    /// file, not here.
    #[cfg(not(target_arch = "wasm32"))]
    grew: bool,
}

/// The nodes a block's `put`s leave waiting before they are linked, a
/// field at a time: a batch as wide as the widest the graph links at once
/// (`MAX_BATCH`), whose candidates are found on every core. Linked as each
/// statement wrote them, a row at a time as a `/batch` of single puts
/// sends them, 100 000 128-dim rows went in over HTTP at 5.3k rows/s with
/// the graph kept; linked together, at 16.0k (`make load-bench`).
const LINK_AT: usize = 512;

/// Whether a block's `put`s leave their vectors waiting: natively. The
/// browser links a vector as it is written, on its one thread, and the
/// waiting was 843 bytes brotli of its module for nothing.
const DEFERS: bool = !cfg!(target_arch = "wasm32");

/// What a `@unique` value of a document is held in: a field (or a path),
/// or an index over several fields.
enum Unique<'a> {
    Field(&'a crate::schema::Field),
    Composite(&'a Composite),
}

/// What puts one of a block's writes back ([`Database::rollback`]).
enum Undo {
    /// A document written: its collection, its id, and where its record was
    /// before.
    Doc(u32, DocId, Option<crate::store::Loc>),
    /// A collection made: it goes, and its id is handed out again.
    Created(u32),
    /// A collection dropped, with where its name stood among the others: it
    /// comes back as it was.
    Dropped(Box<Collection>, usize),
    /// An index built over a collection's field: it goes, and the field
    /// keeps what it had -- `true` where it was the `@text` beside the
    /// field's own, its text index otherwise its own again.
    Indexed(u32, usize, bool),
    /// An index built on a path into a json field, by the path: it goes.
    PathIndexed(u32, String),
    /// A collection's fields changed: the schema before, and the indexes
    /// a dropped field took with it, to put back.
    Altered(u32, Box<Altered>),
    /// An index over several fields made, by its name: it goes.
    Composed(u32, String),
    /// An index over several fields dropped, with where it stood: it
    /// comes back as it was.
    Uncomposed(u32, usize, Box<(Composite, Derived<CompositeIndex>)>),
    /// The named statements changed -- one defined, replaced or dropped,
    /// or marked broken as the block landed: the table before.
    #[cfg(feature = "statements")]
    Statements(Arc<Statements>),
    /// A scheduled statement's last mark changed -- a run's landed in the
    /// block, or one taken by a replacement or a drop: the mark before,
    /// `None` where it had none.
    #[cfg(feature = "statements")]
    Mark(Box<(String, Option<SlotMark>)>),
    /// A primary's index record a replica applied ([`Database::apply`]):
    /// the schema before, and the indexes it built go -- or, where it built
    /// them all again, those it let go of come back whole. Natively alone:
    /// the browser module links no `apply`, and an arm of `rewind` for a
    /// variant it never makes would be code it carries for nothing.
    #[cfg(not(target_arch = "wasm32"))]
    Reindexed(u32, Box<Reindexed>),
}

/// What [`Undo::Reindexed`] puts back.
#[cfg(not(target_arch = "wasm32"))]
struct Reindexed {
    before: SchemaCell,
    /// The indexes built beside those the collection kept, each by its
    /// field and whether it is the field's text index.
    built: Vec<(String, bool)>,
    /// Every index the collection held, where the record built them all
    /// again.
    kept: Option<Box<Indexes>>,
}

/// Every index a collection holds, taken off it whole.
#[cfg(not(target_arch = "wasm32"))]
struct Indexes {
    vectors: Fields<VectorIndex>,
    hashes: Fields<Derived<HashIndex>>,
    texts: Fields<Derived<TextIndex>>,
    sorted: Vec<(String, Derived<SortedIndex>)>,
    sparse: Vec<(String, Derived<SparseIndex>)>,
    geo: Vec<(String, Derived<GeoIndex>)>,
    composites: Vec<(Composite, Derived<CompositeIndex>)>,
}

/// What [`Undo::Altered`] puts back.
struct Altered {
    before: SchemaCell,
    op: u8,
    field: String,
    to: String,
    taken: Taken,
}

/// The indexes of one field, taken off a collection by a drop or a rename
/// and put back under the name they go by after it.
#[derive(Default)]
struct Taken {
    vector: Option<VectorIndex>,
    hash: Option<Derived<HashIndex>>,
    text: Option<Derived<TextIndex>>,
    sorted: Option<Derived<SortedIndex>>,
    sparse: Option<Derived<SparseIndex>>,
    geo: Option<Derived<GeoIndex>>,
}

/// Puts `ix` among a collection's ordered or sparse indexes where `field`
/// stands in the schema -- a field among the fields, a path after them
/// among the paths: the order they are kept in, which keeps the choice
/// between two ranges the same as after an open.
fn in_schema_order<T>(list: &mut Vec<(String, T)>, schema: &Schema, field: &str, ix: T) {
    let rank = |n: &str| match schema.field_pos(n) {
        Some(p) => Some(p),
        None => schema
            .paths
            .iter()
            .position(|p| p.name == n)
            .map(|i| schema.fields.len() + i),
    };
    let pos = rank(field);
    let at = list
        .iter()
        .position(|(n, _)| rank(n) > pos)
        .unwrap_or(list.len());
    list.insert(at, (field.to_string(), ix));
}

impl Block {
    /// Emptied for the next block, what it allocated kept: every write is a
    /// block, and allocated anew each time -- five buffers, and the record
    /// a copy of the frames -- they took a lone `put` from 832 ns to 985.
    /// Kept, a put takes 841 against the 829 it took before blocks, a `del`
    /// 648 against 634. A large block's are not kept ([`Database::spare`]).
    fn cleared(mut self) -> Block {
        self.frames.clear();
        self.frames.extend_from_slice(&[0; HEAD_ROOM]);
        self.heads.clear();
        self.notes.clear();
        self.marks.clear();
        self.was.clear();
        self.defers = false;
        self.waiting.clear();
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.spilled.clear();
            self.spilled_writes = 0;
            self.spill_base = None;
            self.unspillable = false;
            self.grew = false;
        }
        self
    }

    /// Remembers, for a block that does not land, where `id`'s record was
    /// before this write -- and where its collection's store stood before
    /// the block's first write to it. Asked before the write changes
    /// anything -- an id handed out, the row it writes over taken out of
    /// the indexes, its frame appended, it put into them -- so that a panic
    /// anywhere in it, an index's upkeep too, finds it here to put back
    /// ([`Database::rewind`]). Asked after them, a panic in `index_scalar`
    /// left the row in memory, read by `get` and in its `@hash` bucket, in
    /// no record, and gone at the next open. The block's own, rather than
    /// the database's, so that a write asks it while it holds its
    /// collection: looked up again, it was a search of the names a write.
    ///
    /// The block's first write to a collection is where its store's id
    /// index is cut, where due (`Store::cut_ids`), and the documents' maps
    /// of its text indexes and graphs (`Collection::cut_doc_maps`): the
    /// block before it has landed or been put back, and nothing of this
    /// one is in the store or the indexes, so no put-back points an id
    /// below a floor a cut raised. At the end of the block that made it
    /// due, the cut needed its collection looked up by its number; here
    /// the collection is in hand.
    fn remember(&mut self, cid: u32, id: DocId, c: &mut Collection, mark: crate::store::Mark) {
        if !self.marks.iter().any(|(k, _)| *k == cid) {
            c.store.cut_ids_before(&mark);
            c.cut_doc_maps(mark.next_id());
            self.marks.push((cid, mark));
        }
        self.was.push(Undo::Doc(cid, id, c.store.loc(id)));
    }

    /// [`Self::remember`] for a frame a replica applies ([`Database::apply`]),
    /// the store's mark taken only before the first of its collection's
    /// frames in the record -- its marks from `since` on -- so that a
    /// record is put back without those landed before it.
    ///
    /// The first frame for a collection since the records before it
    /// landed -- no record held unlanded writes it, so no put-back reaches
    /// it -- is where its store's id index and its documents' maps are
    /// cut, where due, as at a block's first write ([`Self::remember`]).
    #[inline(always)]
    fn remember_frame(
        &mut self,
        cid: u32,
        id: DocId,
        was: Option<crate::store::Loc>,
        c: &mut Collection,
        since: usize,
    ) {
        if !self.marks[since..].iter().any(|(k, _)| *k == cid) {
            if !self.marks[..since].iter().any(|(k, _)| *k == cid) {
                c.store.cut_ids();
                c.cut_doc_maps(c.store.next_id());
            }
            self.marks.push((cid, c.store.mark()));
        }
        self.was.push(Undo::Doc(cid, id, was));
    }

    /// The records of the writes from `from` on, as a block record's body
    /// holds them: a data record for each run of one collection's frames --
    /// its frames one stretch where a store takes them in from the file --
    /// and each schema change's record. What a spill writes, and a land
    /// after the spills.
    #[cfg(not(target_arch = "wasm32"))]
    fn body_from(&self, from: usize) -> Vec<u8> {
        let mut body = Vec::with_capacity(self.frames.len());
        let (mut k, mut start) = (from, HEAD_ROOM);
        while k < self.heads.len() {
            let (kind, cid, mut end) = self.heads[k];
            let mut next = k + 1;
            while kind == REC_DATA
                && next < self.heads.len()
                && self.heads[next].0 == REC_DATA
                && self.heads[next].1 == cid
            {
                end = self.heads[next].2;
                next += 1;
            }
            frame_into(&mut body, kind, cid, &self.frames[start..end]);
            (start, k) = (end, next);
        }
        body
    }

    /// What an open block's buffers hold: the frames above all, a second
    /// copy of every document the block wrote until it lands -- uncounted, a
    /// COPY could write twice `--max-memory` before the ceiling saw it. The
    /// spare's are not data, and a large block's are let go of as it lands
    /// ([`Database::spare`]): counted, a small ceiling stayed shut after a
    /// `del` and a `compact`, by the spare's buffers alone.
    fn bytes(&self) -> usize {
        use std::mem::size_of;
        self.frames.capacity()
            + self.heads.capacity() * size_of::<(u8, u32, usize)>()
            + self.notes.capacity() * size_of::<(u32, DocId)>()
            + self.was.capacity() * size_of::<Undo>()
    }

    /// The block as the one record it lands as: one data record of every
    /// frame when they are all one collection's writes -- a lone write's
    /// record as it always was -- the record of a lone schema change, and a
    /// block record around each write's record otherwise.
    /// Claiming `claim` ([`claim_of`]), the same the quota was asked with
    /// ([`Self::record_len`]).
    fn record(&mut self, claim: u32) -> std::borrow::Cow<'_, [u8]> {
        let (kind, cid, end) = self.heads[self.heads.len() - 1];
        if self.heads.len() == 1 || self.heads.iter().all(|h| h.0 == REC_DATA && h.1 == cid) {
            // The header goes into the room before the frames, the claim and
            // the sum after them: the frames are not copied.
            self.frames.truncate(end);
            let w = claim_width(claim);
            let (h, n) = head(checked_kind(kind, w), cid, end - HEAD_ROOM + w + SUM);
            self.frames[HEAD_ROOM - n..HEAD_ROOM].copy_from_slice(&h[..n]);
            // All four bytes, then the length cut back to the claim's: a
            // store of four, where `[..w]` was a call to `memcpy`.
            self.frames.extend_from_slice(&claim.to_le_bytes());
            self.frames.truncate(end + w);
            let sum = crc32c(0, &self.frames[HEAD_ROOM - n..]);
            self.frames.extend_from_slice(&sum.to_le_bytes());
            return std::borrow::Cow::Borrowed(&self.frames[HEAD_ROOM - n..]);
        }
        // A block record around each write's: its length counted first,
        // so that the frames are copied once, after its head, where they
        // were copied into a body and the body into the record.
        let (mut len, mut start) = (0, HEAD_ROOM);
        for &(kind, cid, end) in &self.heads {
            len += head(kind, cid, end - start).1 + end - start;
            start = end;
        }
        let w = claim_width(claim);
        let (h, n) = head(checked_kind(REC_BLOCK, w), 0, len + w + SUM);
        #[cfg(not(target_arch = "wasm32"))]
        let mut out = Vec::with_capacity(n + len + w + SUM);
        // In the browser module the copy is asked of the memory, and where
        // it has no room the record is empty, which no record is: `land`
        // refuses the block, put back, where the copy past the reserve
        // trapped (`room.rs`).
        #[cfg(target_arch = "wasm32")]
        let mut out = Vec::new();
        #[cfg(target_arch = "wasm32")]
        if out.try_reserve_exact(n + len + w + SUM).is_err() {
            return std::borrow::Cow::Owned(out);
        }
        out.extend_from_slice(&h[..n]);
        let mut start = HEAD_ROOM;
        for &(kind, cid, end) in &self.heads {
            frame_into(&mut out, kind, cid, &self.frames[start..end]);
            start = end;
        }
        closed(&mut out, claim, w);
        std::borrow::Cow::Owned(out)
    }
}

/// The record at `*pos` and `*pos` moved past it, if it is all there,
/// rather than cut short where the bytes end -- in its header or its body
/// -- as a crash in the middle of an append leaves the last one: `None`.
/// The counter header is only ever written by a rewrite, whole or not at
/// all, at the file's front: a 6 anywhere else is stale bytes, which read
/// as a counter moved the image's end. A kind this version does not know
/// is refused here, by where it is.
///
/// Zeros from a head to the end are a torn tail too, when [`zero_tail`]
/// says they start there; any other zero head is refused. Judged only once
/// a head reads as no kind: a walk's known records pay nothing.
///
/// A head naming a collection no create gives ([`unmade_collection`]) is
/// refused here too, once its length fits, so that a walk
/// [`Walk::stopping`] stops at it and the load judges it as it judges a
/// head no record reads from ([`whole_head`]): stale bytes past the
/// durable point read as one (`0a ff ff ff ff 0f 05`), and refused by
/// [`record_at`] after this said whole, an open refused what a version
/// before cut. One cut short is a torn tail whatever it names.
///
/// The record is made of the head read here ([`Rec::framed`]), and nothing
/// reads that head again: judged here and read again by [`record_at`] to
/// make the record, each head was decoded and its collection held to a
/// create's twice, in each of an open's two walks (the survey's and the
/// load's): 4 calls of `get_uvarint` a record more, 172 instructions of
/// `file-open`'s 1 551 a record on x86_64 musl.
#[deny(clippy::arithmetic_side_effects)]
fn whole_record<'a>(bytes: &'a [u8], pos: &mut usize, edge: usize) -> Result<Option<Rec<'a>>> {
    let at = *pos;
    let kind = bytes[at];
    if !known(kind) {
        return match kind {
            REC_SEQ if at == MAGIC.len() => record_at(bytes, pos).map(Some),
            0 if zero_tail(bytes, at, edge) => Ok(None),
            _ => Err(unknown_kind(kind, at)),
        };
    }
    match framed_at(bytes, at)? {
        None => Ok(None),
        Some((cid, ..)) if cid >= u32::MAX as u64 => Err(unmade_collection(cid)),
        Some((cid, body_at, end)) => {
            *pos = end;
            Ok(Some(Rec::framed(
                kind,
                cid as u32,
                at,
                body_at,
                &bytes[body_at..end],
            )))
        }
    }
}

/// The collection the head at `at` of a kind this version knows names,
/// where its body starts and where its length ends its record: `None`
/// where its head or its length runs past the end of the bytes. How a walk
/// frames a record ([`whole_record`]), and what a cut counts
/// ([`records_from`]).
#[deny(clippy::arithmetic_side_effects)]
fn framed_at(bytes: &[u8], at: usize) -> Result<Option<(u64, usize, usize)>> {
    // Past the kind, a byte its caller read.
    #[allow(clippy::arithmetic_side_effects)]
    let mut pos = at + 1;
    // The collection's id, then the body's length.
    let mut head = [0u64; 2];
    for v in &mut head {
        *v = match get_uvarint(bytes, &mut pos) {
            Ok(v) => v,
            Err(_) if pos >= bytes.len() => return Ok(None),
            Err(e) => return Err(e),
        };
    }
    let [cid, len] = head;
    // `pos` past the varints, inside the bytes; the length held to what
    // is left before it is added.
    #[allow(clippy::arithmetic_side_effects)]
    let framed = (len <= (bytes.len() - pos) as u64).then(|| (cid, pos, pos + len as usize));
    Ok(framed)
}

/// Whether `byte`, a record's first, is a kind this version reads with a
/// length: every kind but the counter's fixed-width head, which is never
/// checked -- a checked one whatever its claim's width, a plain one only as
/// a version before wrote it, and the close's mark only checked.
fn known(byte: u8) -> bool {
    let kind = match byte & CHECKED {
        0 => byte,
        _ => byte & KIND,
    };
    matches!(
        kind,
        REC_CREATE
            | REC_DROP
            | REC_DATA
            | REC_GRAPH
            | REC_ALTER
            | REC_FIELDS
            | REC_STATEMENT
            | REC_NEXTID
            | REC_HISTORY
            | REC_BLOCK
            | REC_SPILL
            | REC_LAND
    ) || (kind == REC_SYNCED && byte & CHECKED != 0)
}

/// What a head reads as to a judgment of damage ([`head_at`]).
enum Head {
    /// A checked record of a kind this version knows, whole within the
    /// bytes by its length, ending at `end`; its claim `w` bytes wide.
    Fits { end: usize, w: usize },
    /// One whose head or length runs past the end of the bytes: a record
    /// cut short there.
    Past,
    /// No such record's head.
    No,
}

/// The record a head at `at` frames as [`judge_after`] reads one: checked,
/// of a kind this version knows, naming a collection a create gives -- 0
/// where its kind has none -- and its length holding its claim and sum,
/// and for the close's mark nothing more. With `any`, a checked record of
/// any kind naming any collection whose length holds a claim and a sum:
/// what [`whole_head`] sums. Cheap to ask at every byte: no more than the
/// head is read.
#[deny(clippy::arithmetic_side_effects)]
fn head_at(bytes: &[u8], at: usize, any: bool) -> Head {
    let Some(&byte) = bytes.get(at) else {
        return Head::Past;
    };
    let kind = byte & KIND;
    let kinds = if any { !1 } else { CHECKED_KINDS };
    if byte & CHECKED == 0 || kinds >> kind & 1 == 0 {
        return Head::No;
    }
    // Past the kind, just read.
    #[allow(clippy::arithmetic_side_effects)]
    let mut q = at + 1;
    let mut v = [0u64; 2];
    for x in &mut v {
        // A varint read in place, a byte at a time: [`get_uvarint`]'s
        // error, made at every byte a look passes, was most of its time.
        let (mut n, mut shift) = (0u64, 0);
        loop {
            let Some(&b) = bytes.get(q) else {
                return Head::Past;
            };
            // The tenth byte holds the 64th bit alone, as [`get_uvarint`]
            // reads it: one above 1, one going on to an eleventh among them,
            // is no head. The test past 63 below is native alone, as there.
            if shift == 63 && b > 1 {
                return Head::No;
            }
            // Past the byte just read.
            #[allow(clippy::arithmetic_side_effects)]
            {
                q += 1;
            }
            n |= u64::from(b & 0x7f) << shift;
            if b & 0x80 == 0 {
                break;
            }
            // 56 at most before it: a tenth byte is refused or ends the varint.
            #[allow(clippy::arithmetic_side_effects)]
            {
                shift += 7;
            }
            #[cfg(not(target_family = "wasm"))]
            if shift > 63 {
                return Head::No;
            }
        }
        *x = n;
    }
    let [cid, len] = v;
    // A claim of 1 to 4 bytes, by the width's two bits.
    #[allow(clippy::arithmetic_side_effects)]
    let w = (((byte & WIDTH) >> 5) + 1) as usize;
    let trailer = (w + SUM) as u64;
    let none = matches!(
        kind,
        REC_BLOCK | REC_SPILL | REC_LAND | REC_HISTORY | REC_STATEMENT | REC_SYNCED
    );
    // An id no create gives, the last `u32` among them, as the walk reads
    // it ([`whole_record`]), frames no record a judgment goes on from; a
    // record that names one and is whole by its sum is no crash's leaving
    // all the same, refused where the walk stopped at it ([`whole_head`]).
    if len < trailer
        || !any
            && (cid >= u32::MAX as u64
                || (none && cid != 0)
                || (kind == REC_SYNCED && len != trailer))
    {
        return Head::No;
    }
    match len.checked_add(q as u64) {
        Some(end) if end <= bytes.len() as u64 => Head::Fits {
            end: end as usize,
            w,
        },
        _ => Head::Past,
    }
}

/// The kinds a checked record of this version is, a bit each: [`known`]'s
/// for a byte whose [`CHECKED`] bit is set, asked at every byte a look
/// for a whole record passes.
const CHECKED_KINDS: u32 = 1 << REC_CREATE
    | 1 << REC_DROP
    | 1 << REC_DATA
    | 1 << REC_GRAPH
    | 1 << REC_ALTER
    | 1 << REC_FIELDS
    | 1 << REC_STATEMENT
    | 1 << REC_NEXTID
    | 1 << REC_HISTORY
    | 1 << REC_BLOCK
    | 1 << REC_SPILL
    | 1 << REC_LAND
    | 1 << REC_SYNCED;

/// Whether a byte is the kind of a checked record of this version, a bit
/// a byte ([`CHECKED_KINDS`]): [`may_head`] reads it.
const HEADS: [u64; 4] = {
    let mut t = [0u64; 4];
    let mut b = CHECKED as usize;
    while b < 256 {
        if CHECKED_KINDS >> (b as u8 & KIND) & 1 != 0 {
            t[b >> 6] |= 1 << (b & 63);
        }
        b += 1;
    }
    t
};

/// Whether `b` may start a checked record of this version: what a look by
/// bytes asks of each before reading a head. One branch, rarely taken,
/// where the kind's two tests were a coin each over a vector's bytes:
/// 24 ms for 4 MiB of them, 17 so.
#[inline(always)]
fn may_head(b: u8) -> bool {
    HEADS[(b >> 6) as usize] >> (b & 63) & 1 != 0
}

/// Where a checked record of any kind starting at `at`, naming any
/// collection, ends by its length, its claim's width, and whether it is
/// whole by its sum: what the load asks of a head its walk stopped at.
/// One whole is no crash's leaving -- a crash leaves bytes no sum holds --
/// so it is refused as the walk refused it, never cut: a later version's
/// kind, or a collection no create gives. One whose sum fails is damage
/// judged as a crash's may be.
#[deny(clippy::arithmetic_side_effects)]
fn whole_head(bytes: &[u8], at: usize) -> Option<(usize, usize, bool)> {
    match head_at(bytes, at, true) {
        Head::Fits { end, w } => {
            // A head that fits ends past a length holding its claim and
            // its sum.
            #[allow(clippy::arithmetic_side_effects)]
            let s = end - SUM;
            let sum = u32::from_le_bytes(bytes[s..end].try_into().unwrap());
            Some((end, w, crc32c(0, &bytes[at..s]) == sum))
        }
        _ => None,
    }
}

/// Damage at `x` -- a record failing its sum that ends at `framed`, or a
/// head no record reads from -- in a file this version wrote to, past the
/// point `durable` it was durable to: refused where a whole record after it
/// claims the file durable past it, the damage then in bytes an fsync
/// covered, and otherwise a torn tail, which its caller cuts: no record
/// after it says an fsync that completed covered it -- a power cut's loss,
/// as far as the file can tell (the disk's damage to the last record it
/// synced reads the same). Refused too where what follows could not be
/// judged ([`judge_after`]).
fn judge(
    bytes: &[u8],
    x: usize,
    framed: Option<usize>,
    durable: usize,
    what: std::fmt::Arguments<'_>,
) -> Result<()> {
    let laid = Laid { prefix: 0, durable };
    match judge_after(bytes, x, framed, laid) {
        After::Torn => Ok(()),
        After::Whole(at) => Err(Error::Corrupt(format!(
            "{what}, and the whole record at {at} says the file was durable past it"
        ))),
        After::Unjudged => Err(Error::Corrupt(format!(
            "{what}, and what follows it could not be judged"
        ))),
    }
}

/// Whether the bytes from the head at `at` are a torn tail of zeros: an
/// append whose length reached the disk before its bytes. No kind is 0.
/// NTFS journals a file's length, not its bytes, so a flush of the
/// volume's log, another file's included, can commit a length whose bytes
/// a power cut then loses (read from Windows power-cut run 42533808035,
/// which kept no file; ext4's `data=writeback` can do the same). Never a
/// durable write's: `--sync always` answers once the file's own flush
/// returned, which writes its bytes.
///
/// Only zeros to the end that start at the head itself: at `edge`, where
/// a record is known to end (a walk's start, the image's end; `at` is never
/// before it), or after a byte that is not zero. A zero byte before the
/// head may be the previous record's own last one, or the disk's zeros
/// starting inside that record, whose length still fits: cut there, an
/// open went on and read that record back with NULs in it. That is
/// refused, as zeros followed by any other byte are. A record whose later
/// bytes are the disk's zeros, with no zero head after them, still loads
/// as it reads: only a checksum would show it
/// (docs/design/storage.md#file-format). The archive judges its segments'
/// heads with this too.
#[deny(clippy::arithmetic_side_effects)]
pub fn zero_tail(bytes: &[u8], at: usize, edge: usize) -> bool {
    (at == edge || bytes.get(at.wrapping_sub(1)) != Some(&0))
        && bytes.get(at..).is_some_and(|z| z.iter().all(|&b| b == 0))
}

/// A record of a kind this version does not know, by the byte it starts
/// at: the one thing the next such failure is read from once the file is
/// gone (the power-cut run's said "unknown record kind 0" alone).
#[cold]
fn unknown_kind(kind: u8, at: usize) -> Error {
    Error::Corrupt(format!("unknown record kind {kind} at {at}"))
}

/// What an open cut off a file's end ([`Database::cut_on_open`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cut {
    /// Where the file now ends -- but for the close's mark an open that
    /// writes the file puts after the cut (`fs::FileSink::cut`).
    pub at: u64,
    /// How many bytes went.
    pub bytes: u64,
    /// How many records a walk framed among them, the torn one first.
    pub records: u64,
}

/// Whether `cut`, what an open cuts off a file's end, is no more than a
/// close's mark ([`REC_SYNCED`]) torn: its bytes or zeros in their place.
#[deny(clippy::arithmetic_side_effects)]
fn torn_mark(cut: &[u8]) -> bool {
    // Its head and claim: `[kind | CHECKED][0][5][1]`, then its sum.
    let head = [CHECKED | REC_SYNCED, 0, (1 + SUM) as u8, 1];
    // Its length: 4 bytes and the sum's 4.
    #[allow(clippy::arithmetic_side_effects)]
    let whole = head.len() + SUM;
    cut.len() <= whole && cut.iter().zip(&head).all(|(&b, &m)| b == m || b == 0)
}

/// How many records a walk frames from `at` on, by their kinds and
/// lengths: what a cut there takes, never at the counter's head. A head
/// naming a collection no create gives, which a walk stops at, frames as
/// any other of its kind, and is counted as a version before counted it,
/// the count going on past it -- by `framed_at` alone, where the walk and
/// a framing of that head after it took 222 bytes more of the browser
/// module.
#[deny(clippy::arithmetic_side_effects)]
fn records_from(bytes: &[u8], at: usize) -> u64 {
    let (mut at, mut n) = (at, 0);
    while let Some(&kind) = bytes.get(at) {
        match framed_at(bytes, at) {
            Ok(Some((_, _, end))) if known(kind) => {
                // A record counted, each ending past the byte it starts at:
                // at most the bytes' length.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    n += 1;
                }
                at = end;
            }
            _ => break,
        }
    }
    n
}

/// Whether a record of `kept` -- the whole records an open keeps of a file,
/// up to where it cuts -- carries a sum (`Database::marks_cut`): looked for
/// from the front, the first one does in a file this version wrote; in one
/// a version before checksums began, the first this version appended to
/// it, after its plain ones.
#[cfg(feature = "std-fs")]
fn sums_before(kept: &[u8]) -> bool {
    let mut walk = Walk::new(kept, MAGIC.len());
    while let Ok(Some(r)) = walk.next() {
        if r.kind != REC_SEQ && r.checked() {
            return true;
        }
    }
    false
}

/// What a walk over a file's heads finds before a load reads it: where the
/// last graph record of each index starts, by collection id and field --
/// the one a load restores -- and the point the file was durable to, which
/// the load checks the records from. The walk reads record heads alone and
/// stops where the load would, so the load says what is wrong.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct Survey {
    graphs: Vec<(u32, String, usize)>,
    durable: usize,
}

/// The last records past the image carrying a sum that a survey keeps, the
/// newest of which whose sum holds says how far the file was durable...
#[cfg(not(target_arch = "wasm32"))]
const RECENT: usize = 16;
/// ...and one each this many bytes of them, should every recent one fail:
/// a power cut that lost pages of more than the last few.
#[cfg(not(target_arch = "wasm32"))]
const SAMPLE: usize = 16 << 20;

/// The file's [`Survey`]. Its durable point is the claim of the newest
/// record whose sum holds, looked for from the newest record back -- a
/// claim is never more than a page behind an earlier record's, each made
/// as the file's syncs went on and rounded down to a page from its own
/// start -- and the image's end where none says more: an image is synced
/// before it is renamed into place. Below it the load reads records as it reads
/// the image, unchecked; `fennec verify` checks them all.
#[cfg(not(target_arch = "wasm32"))]
#[deny(clippy::arithmetic_side_effects)]
fn survey(bytes: &[u8]) -> Result<Survey> {
    let mut graphs: Vec<(u32, String, usize)> = Vec::new();
    let mut walk = Walk::stopping(bytes, MAGIC.len());
    let mut body_end = MAGIC.len();
    let mut recent = [0usize; RECENT];
    let mut n = 0;
    let mut samples: Vec<usize> = Vec::new();
    let mut checked = false;
    while let Some(r) = walk.next()? {
        // A record of no sum after one with is the load's to judge -- stale
        // bytes past the durable point, a flipped bit before it -- and no
        // graph it restores: its field read as a name refused the open for
        // a stale 4 ("varint ended early"), and a name that read would have
        // passed over the index's last graph.
        let plain_after = checked && r.kind != REC_SEQ && !r.checked();
        checked |= r.checked();
        match r.kind {
            REC_SEQ => {
                let mut w = [0u8; 8];
                w.copy_from_slice(&r.body[8..16]);
                body_end = walk.pos.saturating_add(saturated(u64::from_le_bytes(w)));
                walk.edge = body_end;
            }
            REC_GRAPH if plain_after => continue,
            REC_GRAPH => {
                // A checked one whose field does not read is the load's to
                // judge by its sum: a torn tail's, or damage.
                let field = match crate::codec::decode_str(r.body, &mut 0) {
                    Ok(f) => f,
                    Err(_) if r.checked() => continue,
                    Err(e) => return Err(e),
                };
                match graphs
                    .iter_mut()
                    .find(|(c, f, _)| *c == r.cid && *f == field)
                {
                    Some(l) => l.2 = r.at,
                    None => graphs.push((r.cid, field, r.at)),
                }
            }
            _ => {}
        }
        if r.at >= body_end && r.checked() {
            recent[n % RECENT] = r.at;
            // A record counted, each a byte of the file at least; each
            // sample a record's start before this one's.
            #[allow(clippy::arithmetic_side_effects)]
            {
                n += 1;
            }
            #[allow(clippy::arithmetic_side_effects)]
            let far = samples.last().is_none_or(|&s| r.at - s >= SAMPLE);
            if far {
                samples.push(r.at);
            }
        }
    }
    // The last `n` kept, newest first: `k` is below `n`.
    #[allow(clippy::arithmetic_side_effects)]
    let newest = (0..n.min(RECENT)).map(|k| recent[(n - 1 - k) % RECENT]);
    let mut durable = body_end;
    for at in newest.chain(samples.into_iter().rev()) {
        let r = record_at(bytes, &mut { at })?;
        if let Some(d) = r.claimed(bytes).filter(|_| r.holds(bytes)) {
            durable = durable.max(d);
            break;
        }
    }
    Ok(Survey { graphs, durable })
}

/// The file's bytes a window at a time, read rather than mapped
/// ([`surveyed`]).
#[cfg(not(target_arch = "wasm32"))]
struct Window<'r> {
    read: &'r mut dyn FnMut(&mut [u8], u64) -> std::io::Result<usize>,
    /// The bytes from `at` on, as many as were read.
    buf: Vec<u8>,
    at: usize,
    /// The file's length when it was asked for: nothing past it is read.
    len: usize,
}

#[cfg(not(target_arch = "wasm32"))]
#[deny(clippy::arithmetic_side_effects)]
impl Window<'_> {
    /// What a window reads at once: a walk over records of a few dozen
    /// bytes asks the system once a mebibyte.
    const STEP: usize = 1 << 20;

    /// The file's bytes from `from`, `want` of them, or as many as it holds:
    /// fewer where it ended sooner, cut meanwhile.
    fn bytes(&mut self, from: usize, want: usize) -> Result<&[u8]> {
        if from >= self.len {
            return Ok(&[]);
        }
        let end = from.saturating_add(want).min(self.len);
        if from < self.at || {
            // What the window holds ends inside the file: it read no
            // further than its length (below).
            #[allow(clippy::arithmetic_side_effects)]
            let held = self.at + self.buf.len();
            end > held
        } {
            // `from` is below the file's length (above), `end` not below
            // `from`.
            #[allow(clippy::arithmetic_side_effects)]
            let n = (end - from).max(Self::STEP).min(self.len - from);
            self.buf.resize(n, 0);
            let mut got = 0;
            while got < n {
                // Below `n`, read no further than the file's length.
                #[allow(clippy::arithmetic_side_effects)]
                let place = (from + got) as u64;
                match (self.read)(&mut self.buf[got..], place) {
                    Ok(0) => break,
                    // A read fills no more than the room it is given.
                    #[allow(clippy::arithmetic_side_effects)]
                    Ok(k) => got += k,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                    // Mapped here: a build without `std-fs` -- fennec-ql's
                    // corpus, its own -- has no `From` for it.
                    Err(e) => return Err(Error::Io(e.to_string())),
                }
            }
            self.buf.truncate(got);
            self.at = from;
        }
        // The window starts at `from` or before it, and reaches it, either
        // read from it or holding every byte to `end` already: the part of
        // the bytes asked for it holds.
        #[allow(clippy::arithmetic_side_effects)]
        let have = (end - from).min(self.at + self.buf.len() - from);
        #[allow(clippy::arithmetic_side_effects)]
        let part = &self.buf[from - self.at..from - self.at + have];
        Ok(part)
    }
}

/// A file of `len` bytes read through `read` -- its bytes at an offset, 0
/// at its end -- never a mapping: its [`Survey`], and how far into it no
/// open to write it cuts. What a reader that takes no lock may map of it
/// (`fs::open_read_only`), the rest read into memory, since a page of a
/// mapping wholly past a file's end is the process's end to read
/// (`SIGBUS`) and a server opening the file after a crash cuts its torn
/// tail while the reader walks it; the load then takes this survey for
/// its own ([`Database::load_surveyed`]).
///
/// A load cuts where its walk stops, at a record failing its sum that ends
/// past the durable point its survey found, or where the spills it ends
/// with start (`load_records`' `whole`): never before the record holding
/// that point, nor before a run of spills -- the close's marks among them --
/// reaching it. This is [`survey`]'s walk over the same heads, stopping
/// where it stops, finding the same graphs and the same point, a window of
/// the file at a time, and it keeps where each record starts every 64 KiB
/// and the runs of spills: the answer is the last kept start at or before
/// that point, or a run reaching it -- up to 64 KiB and a record more read
/// into memory than a cut could take -- and never before the image's end,
/// where no cut lands: a file with nothing past its image is its length.
#[cfg(not(target_arch = "wasm32"))]
#[deny(clippy::arithmetic_side_effects)]
pub(crate) fn surveyed(
    read: &mut dyn FnMut(&mut [u8], u64) -> std::io::Result<usize>,
    len: usize,
) -> Result<(Survey, usize)> {
    const MARK: usize = 64 << 10;
    let mut w = Window {
        read,
        buf: Vec::new(),
        at: 0,
        len,
    };
    if w.bytes(0, MAGIC.len())? != &MAGIC[..] {
        return Err(Error::Corrupt("invalid fennecdb signature".into()));
    }
    let mut graphs: Vec<(u32, String, usize)> = Vec::new();
    let mut pos = MAGIC.len();
    let mut body_end = pos;
    let mut checked = false;
    let mut recent = [(0usize, 0usize); RECENT];
    let mut n = 0;
    let mut samples: Vec<(usize, usize)> = Vec::new();
    let mut marks = vec![pos];
    // Runs of spills, the marks after them counted in, by where each
    // starts and where it ended: the one a walk stops at is cut.
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut run: Option<usize> = None;
    while pos < len {
        let head = w.bytes(pos, 1 + 2 * 10)?;
        let Some(&byte) = head.first() else { break };
        if byte == REC_SEQ && pos == MAGIC.len() {
            // The image's head; its records are walked as the survey walks
            // them, past the image the tail's.
            let body = head
                .get(9..REC_SEQ_LEN)
                .ok_or_else(|| Error::Corrupt("truncated counter header".into()))?;
            let mut v = [0u8; 8];
            v.copy_from_slice(body);
            // `pos` is the signature's length here.
            #[allow(clippy::arithmetic_side_effects)]
            {
                pos += REC_SEQ_LEN;
            }
            body_end = pos.saturating_add(saturated(u64::from_le_bytes(v)));
            continue;
        }
        // Where the survey's walk stops ([`whole_record`]): a kind it does
        // not know, zeros, a head or a length running past the end.
        if !known(byte) {
            break;
        }
        let mut q = 1;
        let (Ok(cid), Ok(blen)) = (get_uvarint(head, &mut q), get_uvarint(head, &mut q)) else {
            break;
        };
        // `q` past the varints the head's bytes hold, read no further than
        // the file's length.
        #[allow(clippy::arithmetic_side_effects)]
        let start = pos + q;
        if cid >= u64::from(u32::MAX) || blen > (len.saturating_sub(start)) as u64 {
            break;
        }
        // Held to what the file has left (above).
        #[allow(clippy::arithmetic_side_effects)]
        let end = start + blen as usize;
        let sums = byte & CHECKED != 0;
        let kind = if sums { byte & KIND } else { byte };
        let plain_after = checked && !sums;
        checked |= sums;
        let mut counts = sums;
        if kind == REC_GRAPH && !plain_after {
            // Its field, read as the survey reads `r.body`'s.
            let body = match sums {
                // A claim of 1 to 4 bytes, by the width's two bits, and the
                // sum.
                #[allow(clippy::arithmetic_side_effects)]
                true => (blen as usize).saturating_sub((((byte & WIDTH) >> 5) + 1) as usize + SUM),
                false => blen as usize,
            };
            let mut at = 0;
            let need = match get_uvarint(w.bytes(start, body.min(10))?, &mut at) {
                Ok(k) => at.saturating_add(saturated(k)).min(body),
                Err(_) => body.min(10),
            };
            match crate::codec::decode_str(w.bytes(start, need)?, &mut 0) {
                Ok(field) => match graphs
                    .iter_mut()
                    .find(|(c, f, _)| *c == cid as u32 && *f == field)
                {
                    Some(l) => l.2 = pos,
                    None => graphs.push((cid as u32, field, pos)),
                },
                Err(_) if sums => counts = false,
                Err(e) => return Err(e),
            }
        }
        if pos >= body_end && counts {
            recent[n % RECENT] = (pos, end);
            // A record counted, each a byte of the file at least; each
            // sample a record's start before this one's.
            #[allow(clippy::arithmetic_side_effects)]
            {
                n += 1;
            }
            #[allow(clippy::arithmetic_side_effects)]
            let far = samples.last().is_none_or(|&(s, _)| pos - s >= SAMPLE);
            if far {
                samples.push((pos, end));
            }
        }
        run = match kind {
            REC_SPILL => run.or(Some(pos)),
            REC_SYNCED => run,
            _ => {
                if let Some(s) = run {
                    runs.push((s, pos));
                }
                None
            }
        };
        // The marks are each a record's start before this one's, the
        // signature's end the first.
        #[allow(clippy::arithmetic_side_effects)]
        let far = pos - marks[marks.len() - 1] >= MARK;
        if far {
            marks.push(pos);
        }
        pos = end;
    }
    if let Some(s) = run {
        runs.push((s, pos));
    }
    // The last `n` kept, newest first: `k` is below `n`.
    #[allow(clippy::arithmetic_side_effects)]
    let newest = (0..n.min(RECENT)).map(|k| recent[(n - 1 - k) % RECENT]);
    let mut durable = body_end;
    for (at, end) in newest.chain(samples.into_iter().rev()) {
        // A record's start and its end past it.
        #[allow(clippy::arithmetic_side_effects)]
        let want = end - at;
        let r = w.bytes(at, want)?;
        if r.len() < want {
            continue;
        }
        let rec = record_at(r, &mut 0)?;
        if let Some(d) = rec.claimed_at(r, at).filter(|_| rec.holds(r)) {
            durable = durable.max(d);
            break;
        }
    }
    // No cut lands inside the image -- a walk stopping there refuses the
    // open -- so never short of its end. A file with nothing past its
    // image, as a compact, a checkpoint, `.save` and a backup leave one,
    // has no mark after its last record's start, which was the answer: of
    // a collection with no graph that record is its data, and the reader
    // read about the whole file into memory.
    let at = marks
        .iter()
        .rev()
        .find(|&&m| m <= durable)
        .map_or(MAGIC.len(), |&m| m)
        .max(body_end.min(len));
    let uncut = runs
        .into_iter()
        .filter(|&(_, e)| e >= at)
        .fold(at, |at, (s, _)| at.min(s));
    Ok((Survey { graphs, durable }, uncut))
}

/// What a survey found: the last graph record of each index, by
/// collection id, field and where it starts, and the durable point.
#[doc(hidden)]
#[cfg(not(target_arch = "wasm32"))]
pub type Found = (Vec<(u32, String, usize)>, usize);

/// [`surveyed`] of a file's bytes in hand, with the point no open cuts the
/// file before, beside [`survey`]'s walk of them: what `tests/reader.rs`
/// holds a reader's survey to, over files torn at every point.
#[doc(hidden)]
#[cfg(not(target_arch = "wasm32"))]
#[deny(clippy::arithmetic_side_effects)]
pub fn reader_survey(file: &[u8]) -> (Result<(Found, usize)>, Result<Found>) {
    let read = &mut |buf: &mut [u8], at: u64| {
        let at = (at as usize).min(file.len());
        // What the file holds from `at`, at most its length.
        #[allow(clippy::arithmetic_side_effects)]
        let n = buf.len().min(file.len() - at);
        buf[..n].copy_from_slice(&file[at..][..n]);
        Ok(n)
    };
    (
        surveyed(read, file.len()).map(|(s, uncut)| ((s.graphs, s.durable), uncut)),
        survey(file).map(|s| (s.graphs, s.durable)),
    )
}

/// Whether `r` is a graph record a later one of its index replaces, by the
/// last of each that [`survey`] found: a load never reads it. `None`
/// in the browser, which restores each graph it meets.
fn superseded(last: &Option<Vec<(u32, String, usize)>>, r: &Rec<'_>) -> bool {
    let Some(last) = last else {
        return false;
    };
    r.kind == REC_GRAPH
        && !last.iter().any(|(_, _, at)| *at == r.at)
        && crate::codec::decode_str(r.body, &mut 0)
            .is_ok_and(|field| last.iter().any(|(c, f, _)| *c == r.cid && *f == field))
}

/// Drops from a load's restored graphs those of collection `name` but the
/// fields `keep` names. One function rather than a `retain` at each record
/// kind: each closure was a copy of `retain`, 264 bytes of the browser
/// module apiece.
fn forget(restored: &mut Vec<(String, String, usize)>, name: &str, keep: &dyn Fn(&str) -> bool) {
    restored.retain(|(n, f, _)| n != name || keep(f));
}

/// Whether `ix` is due a record of its own in a file `appended` bytes long,
/// by `(changes, growth)` ([`Database::save_graphs`]); with no bounds,
/// whether it changed at all since it last reached the file, nodes waiting
/// to be linked or not ([`Database::keep_graphs`]).
fn graph_due(ix: &VectorIndex, appended: u64, bounds: Option<(u64, u64)>) -> bool {
    if ix.is_empty() {
        return false;
    }
    let p = ix.persisted();
    let Some((changes, growth)) = bounds else {
        return ix.changes() > p.changes.load(Relaxed);
    };
    if ix.unlinked() > 0 {
        return false;
    }
    let node_bytes = match p.node_bytes.load(Relaxed) {
        0 => GRAPH_NODE_BYTES,
        b => b,
    };
    ix.changes().saturating_sub(p.changes.load(Relaxed)) >= changes
        && appended.saturating_sub(p.at.load(Relaxed)) >= growth * node_bytes * ix.len() as u64
}

/// Takes a data record's frames into a collection's store: the record's
/// offset in the file, its bytes, the index of its frames the image wrote
/// before it ([`Store::image_index`]), and what to tell of each document's
/// id.
type Replay<'a> =
    dyn FnMut(&mut Store, usize, &[u8], Option<&[u8]>, &mut dyn FnMut(DocId)) -> Result<usize> + 'a;

/// Where an image is written: the file being rewritten, or a buffer. The
/// counter header's body length is only known once the body is out, so it is
/// patched where it stands rather than the image being written twice.
pub trait ImageOut {
    fn write(&mut self, bytes: &[u8]) -> Result<()>;
    /// Bytes of a store that stay as they are while `kept` holds them,
    /// which a writer may hold rather than copy: in the browser an image
    /// is taken a chunk at a time as the page stores each ([`Kept`]).
    fn write_kept(&mut self, kept: Kept) -> Result<()> {
        self.write(kept.bytes())
    }
    /// Bytes written so far, which is where the next one lands.
    fn at(&self) -> u64;
    /// Overwrites bytes written earlier, in place.
    fn patch(&mut self, at: u64, bytes: &[u8]) -> Result<()>;
    /// How the image's records are framed in it: [`Framing::Summed`] but
    /// in an image a pin takes ([`PinnedImage`]).
    #[cfg(not(target_arch = "wasm32"))]
    fn framing(&self) -> Framing {
        Framing::Summed
    }
    /// What an out that frames otherwise is told besides the bytes
    /// ([`Later`]); never asked of one that sums as it is written.
    #[cfg(not(target_arch = "wasm32"))]
    fn later(&mut self, what: Later<'_>) -> Result<()> {
        let _ = what;
        Err(Error::Io(
            "an image's out told of what it does not hold".into(),
        ))
    }
    /// Whether a store's live records, about `live` bytes of a file `file`
    /// bytes long, are copied into this out reading their file in turn
    /// ([`crate::store::InTurn`]), and through which scratch file: asked by
    /// a compact's file alone -- the image under the lock, the side file
    /// beside the database -- and there only past the page cache. `None`,
    /// the records walked by id, for every other.
    #[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
    fn in_turn(&self, file: u64, live: u64) -> Option<crate::store::InTurn> {
        let _ = (file, live);
        None
    }
    /// What it has written put on disk and its pages let go of, before a
    /// compact deals a store's records into a scratch file
    /// ([`crate::store::InTurn`]): a side file past the page cache, whose
    /// last step left dirty beside the scratch file's two would hold three
    /// sixteenths of the room a cgroup cannot reclaim
    /// ([`crate::fs::SideFile::past_cache`]). Nothing for every other.
    #[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
    fn settle(&mut self) -> Result<()> {
        Ok(())
    }
    /// Whether a compact copying a store's records into this out goes on,
    /// its error ending the copy where it stands: asked as a copy in turn
    /// walks the old file ([`crate::store::InTurn`]), which writes nothing
    /// here while it deals the records into its scratch file. Every out
    /// goes on but a compact's side file beside a database an image then
    /// replaced (`maintenance::Asked`). `at` names the look to a test.
    #[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
    fn go_on(&self, at: &'static str) -> Result<()> {
        let _ = at;
        Ok(())
    }
}

/// How an image's records go into an [`ImageOut`] ([`ImageOut::framing`]).
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Framing {
    /// Summed as they are written: a file's, a buffer's.
    Summed,
    /// Each one's sum made by the out as it writes the image out, and a
    /// collection's live records held rather than written
    /// ([`PinnedImage`]): summed as they were taken, every document was
    /// read under the read lock.
    Later,
    /// As a version before checksums wrote them, no claim and no sum: the
    /// image [`plain_image`] makes of one, for a follower that reads no
    /// sums.
    Plain,
}

/// What an out framing [`Framing::Later`] or [`Framing::Plain`] is told
/// besides the bytes ([`ImageOut::later`]).
#[cfg(not(target_arch = "wasm32"))]
pub enum Later<'a> {
    /// A record begins: its sum is of the bytes from here.
    Record,
    /// The record's sum goes here, 4 bytes.
    Sum,
    /// A collection's live records, `len` bytes of a data record's body
    /// ([`Store::write_live`]).
    Live(&'a Store, usize),
}

/// A stretch of a store's bytes, held: the image a load kept, which never
/// changes, or a segment, which a write copies first while it is held
/// (`Arc::make_mut`). So an image taken a chunk at a time is the database
/// as it stood when it was begun, whatever is written meanwhile.
pub struct Kept {
    pub whole: std::sync::Arc<Vec<u8>>,
    pub at: usize,
    pub len: usize,
}

impl Kept {
    pub fn bytes(&self) -> &[u8] {
        &self.whole[self.at..self.at + self.len]
    }
}

impl ImageOut for Vec<u8> {
    fn write(&mut self, bytes: &[u8]) -> Result<()> {
        self.extend_from_slice(bytes);
        Ok(())
    }
    fn at(&self) -> u64 {
        self.len() as u64
    }
    fn patch(&mut self, at: u64, bytes: &[u8]) -> Result<()> {
        let at = at as usize;
        self[at..at + bytes.len()].copy_from_slice(bytes);
        Ok(())
    }
}

/// The persistence layer. The engine only says "append these bytes"; where
/// they are written (file, IndexedDB, OPFS, S3) is this layer's problem.
pub trait Sink: Send {
    fn append(&mut self, bytes: &[u8]) -> Result<()>;
    /// Appends a write, the `seq`th of the change counter. A sink that
    /// passes writes on -- a primary's feed to its replicas -- numbers them
    /// by it; everything else only appends. Records that are not writes
    /// (the history) come through [`Self::append`] and carry no number.
    fn record(&mut self, seq: u64, bytes: &[u8]) -> Result<()> {
        let _ = seq;
        self.append(bytes)
    }
    /// [`Self::record`] for a record a replica takes from its primary,
    /// written as `parts` -- its head and body as they came, then its claim
    /// made this file's and the sum that goes with it -- and passed on as
    /// `original` where the sink passes writes on: a file's sink copies the
    /// parts where it would have copied the record, rather than have the
    /// record copied once more to put them together.
    fn record_parts(&mut self, seq: u64, original: &[u8], parts: &[&[u8]]) -> Result<()> {
        let _ = original;
        self.record(seq, &parts.concat())
    }
    /// How far the file is durable -- every byte before this point covered
    /// by a completed fsync, or the sync log's, or by a claim the open
    /// found ([`Self::set_durable`]) -- as the sink keeps it, stored as
    /// each fsync completes: what each record appended claims
    /// ([`claim_of`]), and an open checks the records from. The database
    /// takes it with the sink and reads it at each append itself: asked of
    /// the sink, a server's write called through each sink around the
    /// file's, three calls of the 155 instructions a claim cost a lone
    /// `put`. `None`, no claim, for every sink but a file's.
    #[cfg(not(target_arch = "wasm32"))]
    fn durable(&self) -> Option<Arc<std::sync::atomic::AtomicU64>> {
        None
    }
    /// The point the load found the file durable to, handed over as the
    /// database takes the sink: the appends claim it until an fsync covers
    /// more. A file's sink, told it, appends a mark as the database closes
    /// once an fsync covered everything ([`REC_SYNCED`]).
    fn set_durable(&mut self, at: u64) {
        let _ = at;
    }
    /// [`Self::append`] for a record whose durability ([`Self::flush`]) its
    /// caller runs as soon as it lets its lock go -- a graph a server keeps
    /// ([`Database::save_graphs`]): a file's sink leaves it to that
    /// durability rather than writing what outgrew its buffer there and
    /// then, which put megabytes into the file under the read lock. The
    /// record is `record[from..]`, the bytes before `from` room its writer
    /// left for its head, and the buffer is handed over: a file's sink
    /// keeps it until the durability writes it, where a copy held a graph
    /// of gigabytes twice.
    fn append_deferred(&mut self, record: Vec<u8>, from: usize) -> Result<()> {
        self.append(&record[from..])
    }
    fn rewrite(&mut self, bytes: &[u8]) -> Result<()>;
    /// [`Self::rewrite`] with the image written into the file as it is
    /// produced rather than built in memory first: a checkpoint of a 1 GB
    /// database held the whole image beside the data before this. A sink
    /// with nowhere to stream to -- the browser's -- builds it and rewrites.
    fn rewrite_with(
        &mut self,
        image: &mut dyn FnMut(&mut dyn ImageOut) -> Result<()>,
    ) -> Result<()> {
        let mut buf: Vec<u8> = Vec::new();
        image(&mut buf)?;
        self.rewrite(&buf)
    }
    /// The file this sink holds, mapped read-only: what a database whose
    /// records are in a mapping points at after a rewrite, so that the file
    /// it just wrote is the one it reads -- and the old one, unlinked by the
    /// rename, is let go of. `None` for every sink but a file's.
    #[cfg(not(target_arch = "wasm32"))]
    fn remapped(&mut self) -> Option<crate::store::Base> {
        None
    }
    /// Writes every record appended so far into the file and hands back the
    /// file mapped as far as it goes: where a mapped database's stores take
    /// the records written since the open in from, rather than hold them
    /// ([`Database::hand_over`]). `Ok(None)` for every sink but a file's.
    #[cfg(not(target_arch = "wasm32"))]
    fn written_through(&mut self) -> Result<Option<crate::store::Base>> {
        Ok(None)
    }
    /// Whether a durability is fsyncing the file this moment, so that a
    /// write into it would wait for the disk: what a handover, which is
    /// free to come a little later, is put off for ([`Database::hand_over`]).
    #[cfg(not(target_arch = "wasm32"))]
    fn syncing(&self) -> bool {
        false
    }
    /// Appends a block that spilled as it lands ([`Database::spill`]):
    /// `record` is its land, naming the spills the file holds already, and
    /// `spilled` their bodies, for a sink that passes writes on -- a
    /// primary's feed -- to send the block as the one block record it
    /// would have been ([`landed_block`]), which a replica applies whole.
    #[cfg(not(target_arch = "wasm32"))]
    fn land(&mut self, seq: u64, spilled: &[&[u8]], record: &[u8]) -> Result<()> {
        let _ = spilled;
        self.record(seq, record)
    }
    /// Where a rewrite beside the database writes the file that will take
    /// this one's place ([`Self::adopt`]): a `compact` on a server, written
    /// with no lock held. `None` for every sink but a file's, and the
    /// rewrite then holds the write lock ([`Self::rewrite_with`]).
    #[cfg(not(target_arch = "wasm32"))]
    fn side(&self) -> Option<std::path::PathBuf> {
        None
    }
    /// The bytes the volume holding this sink's file gives the process
    /// (`fs::free_in`): what a compact asks before it writes its new file
    /// ([`Database::room_to_compact`]). `None` for every sink but a file's,
    /// and where the volume does not say: the compact then writes as it
    /// always did.
    #[cfg(not(target_arch = "wasm32"))]
    fn free_bytes(&self) -> Option<u64> {
        None
    }
    /// Where an image taken from elsewhere -- a replica's of its primary --
    /// is written as it arrives, before it takes this file's place
    /// ([`Self::adopt`], [`Database::adopt_side`]): a name of its own, never
    /// [`Self::side`]'s, which a `compact` beside the database may be
    /// writing meanwhile. `None` for every sink but a file's, and the image
    /// is then taken in memory.
    #[cfg(not(target_arch = "wasm32"))]
    fn image_side(&self) -> Option<std::path::PathBuf> {
        None
    }
    /// Puts the file at `side`, an image of every write so far and fsynced,
    /// in place of this one, and appends to it from then on: the file
    /// `written` is open on, the handle that wrote it, and no other put at
    /// `side`'s name since (`fs::still_named`, on Windows by its file
    /// index), which is refused. Opened again by its name, as up to the image's review, a
    /// file put at `.beside` or `.taking` meanwhile -- no link, which the
    /// open refused -- was renamed into the database's place.
    #[cfg(not(target_arch = "wasm32"))]
    fn adopt(&mut self, side: &std::path::Path, written: &std::fs::File) -> Result<()> {
        let _ = written;
        Err(Error::Io(format!(
            "{} has no file to take the place of",
            side.display()
        )))
    }
    /// Pushes to disk what an earlier process wrote and never synced: a
    /// primary calls it before it tells a replica those bytes exist.
    fn sync_existing(&mut self) -> Result<()> {
        Ok(())
    }
    /// Writes what is buffered into the file, with no fsync: it outlives the
    /// process, not the machine. What an app asks for as it is sent to the
    /// background (`fennec_flush`), where the system may end the process
    /// without a word and an fsync is milliseconds it may not be given.
    #[cfg(not(target_arch = "wasm32"))]
    fn write_out(&mut self) -> Result<()> {
        Ok(())
    }
    /// What writes the appends it holds into the file, with no fsync, for
    /// a caller to run once it has let go of the database
    /// ([`Database::write_behind`]); `None` while it holds too few to be
    /// worth a write. A sink asked once leaves its appends for it from then
    /// on, rather than write them as they outgrow its buffer -- under the
    /// write lock, where every reader waits for the disk.
    ///
    /// `all` asks for every append it holds, however few: a handover is
    /// due, which takes the records in from the file, and finds them there
    /// rather than write them under the lock ([`Self::written_all`]). A
    /// record handed over for its durability ([`Self::append_deferred`])
    /// may be left to it: its caller runs it as it lets its lock go, and
    /// the handover waits for that.
    #[cfg(not(target_arch = "wasm32"))]
    fn write_behind(&mut self, _all: bool) -> Option<Durability> {
        None
    }
    /// Whether every append it took is in the file, or on its way there
    /// in a write under way: a handover then writes nothing.
    #[cfg(not(target_arch = "wasm32"))]
    fn written_all(&self) -> bool {
        true
    }
    fn sync(&mut self) -> Result<()> {
        Ok(())
    }
    /// [`Self::sync`] by the file's own fsync, beginning no sync log: a
    /// server's open marking its run ([`Database::note_run`]), which on
    /// Linux would otherwise make a read-only tenant's 260 KB log, written
    /// whole and synced, at every open. A sink around another passes it on.
    fn sync_direct(&mut self) -> Result<()> {
        self.sync()
    }
    /// `sync` in two halves: hands the buffered writes to the operating
    /// system now, and returns what makes them durable, for the caller to
    /// run once it has let go of the database -- a server's readers then do
    /// not wait on the disk. `None` when this already made them durable.
    fn flush(&mut self) -> Result<Option<Durability>> {
        self.sync()?;
        Ok(None)
    }
    /// Syncs the file and removes the sync log beside it, as dropping the
    /// sink would, and keeps none from then on: for a database that is
    /// never dropped ([`Database::close_log`]). Nothing for every sink but
    /// a file's; a sink around another passes it on, or the file's is
    /// skipped.
    #[cfg(not(target_arch = "wasm32"))]
    fn close_log(&mut self) {}
    /// Whether the sink keeps the times of its records beside its file as
    /// it writes them (`times.rs`; fennec-http's `Tee`). An open to write
    /// whose sink does not removes them (`fs::open_with`): its writes go
    /// into the file with none. So does every open to write of a build
    /// that keeps none, a 32-bit one or Windows's, whatever its sink
    /// answers here. Native only, as the times are: the browser module
    /// keeps no file beside its own.
    #[cfg(not(target_arch = "wasm32"))]
    fn keeps_times(&self) -> bool {
        false
    }
    /// Where the bytes appended so far end in the file, written or not:
    /// what a sink keeping times binds each entry to, with the bytes before
    /// it (`times::Mark`). `None` for every sink but a file's; a sink
    /// around another passes it on.
    #[cfg(not(target_arch = "wasm32"))]
    fn appended_end(&self) -> Option<u64> {
        None
    }
}

/// What makes the writes a [`Sink::flush`] handed over durable: an fsync on
/// the file they went to.
pub type Durability = Box<dyn FnOnce() -> Result<()> + Send>;

/// Whether a database may take a write now, and why not: a node's lease
/// from its router, which names the tenants the node may write and lapses
/// unless renewed ([`Database::set_fence`]). Native only: a page has no
/// router.
#[cfg(not(target_arch = "wasm32"))]
pub type Fence = Arc<dyn Fn() -> std::result::Result<(), String> + Send + Sync>;

/// The party that wants to hear that a write happened.
///
/// [`Sink`] receives the raw bytes (where they land is its problem);
/// `Watcher` only receives "the counter reached this point". They differ
/// because their purposes do: a sink persists, a watcher *wakes up*.
///
/// fennec-core therefore never defines a waiting primitive: choosing between
/// `Condvar` and polling is the server's call -- the core also compiles to
/// WASM, where there are no threads. `fennec-http` wires this mark to a Condvar
/// through `Hub`; in a database with no subscribers the cost is zero.
pub trait Watcher: Send + Sync {
    fn notify(&self, seq: u64);

    /// A block of writes landed: [`Watcher::notify`] with the database as
    /// the block left it, and `before`, the change it was at, so a watcher
    /// that wakes waiters by what they read asks
    /// [`Database::changed_collections_since`]`(before)` -- under the write
    /// lock, before any reader sees the writes. A server's held claims on
    /// `orders` were woken by every write of `positions` beside them: 150
    /// of them took a position's put from 0.16 to 0.29 ms p50 and 0.67 to
    /// 4.3 ms p99 (`fennec_http::waits`). Native only: a page holds no write.
    #[cfg(not(target_arch = "wasm32"))]
    fn landed(&self, db: &Database, before: u64) {
        let _ = before;
        self.notify(db.change_seq());
    }
}

/// The front of an image: the signature, and the change counter's head,
/// fixed width -- `seq`, and a zero for the body's length, which is
/// patched in place once the body is written (`head_at + 9`).
fn image_head(seq: u64) -> Vec<u8> {
    let mut out = Vec::from(&MAGIC[..]);
    out.push(REC_SEQ);
    out.extend_from_slice(&seq.to_le_bytes());
    out.extend_from_slice(&0u64.to_le_bytes());
    out
}

/// A sink that writes nowhere (pure in-memory / browser session).
pub struct NullSink;
impl Sink for NullSink {
    fn append(&mut self, _bytes: &[u8]) -> Result<()> {
        Ok(())
    }
    fn rewrite(&mut self, _bytes: &[u8]) -> Result<()> {
        Ok(())
    }
    /// In the browser module the image counted and not made: made, a
    /// compact's held the database again in memory to let it go, and past
    /// the memory it trapped -- 126 000 rows of 8 dimensions under 64 MiB.
    #[cfg(target_arch = "wasm32")]
    fn rewrite_with(
        &mut self,
        image: &mut dyn FnMut(&mut dyn ImageOut) -> Result<()>,
    ) -> Result<()> {
        image(&mut Counted(0))
    }
}

/// An image's bytes counted as they are written, and none kept: what a
/// sink that writes nowhere is handed ([`NullSink`]).
#[cfg(target_arch = "wasm32")]
struct Counted(u64);

#[cfg(target_arch = "wasm32")]
impl ImageOut for Counted {
    fn write(&mut self, bytes: &[u8]) -> Result<()> {
        self.0 += bytes.len() as u64;
        Ok(())
    }
    fn at(&self) -> u64 {
        self.0
    }
    fn patch(&mut self, _: u64, _: &[u8]) -> Result<()> {
        Ok(())
    }
}

/// A `@hash` index: a value's encoding -> the documents holding it.
///
/// It counts the bytes its keys and buckets hold as they change, so
/// `memory_bytes` -- which `--max-memory` asks before every write that
/// grows the data -- reads a number rather than walking every bucket. A
/// bucket its last document leaves goes with it: kept, the keys of values
/// that come and go (a token, a session id) piled up until the file was
/// opened again. Its table grows a shard at a time (`maps::Sharded`): a
/// `@unique` field's grew whole, every key at once under the write lock.
#[derive(Default)]
pub struct HashIndex {
    map: crate::maps::Sharded<Vec<u8>, Bucket>,
    heap: usize,
    /// The fold a `nocase` field's text is filed under: its key is the
    /// fold's encoding, so a bucket holds every spelling of one text.
    fold: Option<CaseFold>,
}

// The keys are taken as `&Vec<u8>`, the type the map holds, rather than
// `&[u8]`: looked up as a slice, the map's search and hash were compiled a
// second time, 650 bytes of the browser module.
#[allow(clippy::ptr_arg)]
impl HashIndex {
    /// An empty index over a field whose text is filed under `fold`.
    fn folding(fold: Option<CaseFold>) -> HashIndex {
        HashIndex {
            fold,
            ..HashIndex::default()
        }
    }

    /// The documents under `key`, ascending.
    pub fn get(&self, key: &Vec<u8>) -> Option<&Bucket> {
        self.map.get(key)
    }

    /// The key `v` is filed under: [`hash_key`], a `nocase` field's text
    /// folded first.
    pub fn key(&self, v: &Value) -> Vec<u8> {
        folded_key(v, self.fold)
    }

    /// The distinct values held.
    pub fn len(&self) -> usize {
        self.map.len()
    }

    /// Each value's encoding and the documents under it.
    pub fn iter(&self) -> impl Iterator<Item = (&Vec<u8>, &Bucket)> {
        self.map.iter()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    fn add(&mut self, key: Vec<u8>, id: DocId) {
        let key_bytes = key.capacity();
        let bucket = self.map.or_default(key);
        if bucket.is_empty() {
            self.heap += key_bytes;
        }
        self.heap = self.heap.wrapping_add_signed(bucket.add(id));
    }

    /// Takes `id` out of the bucket under `key`: a binary search, and a
    /// run of at most 512 ids moved (`Bucket`).
    fn remove(&mut self, key: &Vec<u8>, id: DocId) {
        let Some(bucket) = self.map.get_mut(key) else {
            return;
        };
        self.heap = self.heap.wrapping_add_signed(bucket.remove(id));
        if bucket.is_empty() {
            if let Some((k, b)) = self.map.remove_entry(key) {
                self.heap -= k.capacity() + b.heap_bytes();
            }
        }
    }

    /// The table, the keys and the buckets as they sit in memory.
    pub fn memory_bytes(&self) -> usize {
        self.map.table_bytes() + self.heap
    }

    /// A value two documents or more hold, `null` aside, and two of them:
    /// what `create index ... @unique` over the documents there is refused
    /// for, naming it.
    fn shared(&self) -> Option<(Value, DocId, DocId)> {
        let null = hash_key(&Value::Null);
        let (key, ids) = self
            .map
            .iter()
            .find(|(k, ids)| ids.len() > 1 && **k != null)?;
        let v = crate::codec::decode_value(key, &mut 0).ok()?;
        let mut two = ids.iter();
        Some((v, two.next()?, two.next()?))
    }
}

/// Collection name -> collection: a `Vec` in the order of the names'
/// hashes, searched by halving, rather than a map. A database holds a
/// handful of collections, and the map -- SipHash and hashbrown's code for
/// one more key and value -- was 3.4 KB of the browser module; searched by
/// the names themselves, every statement's look-up compared texts, and a
/// read by id over 41 collections took 450 -> 514 ns. A name's hash is
/// `maps::Fx`, a word at a time, and only a name of the same hash is
/// compared.
pub struct Names<T>(Vec<(u64, String, T)>);

impl<T> Default for Names<T> {
    fn default() -> Self {
        Names(Vec::new())
    }
}

/// The hash a collection's name is kept under.
fn name_hash(name: &str) -> u64 {
    use std::hash::Hasher;
    let mut h = crate::maps::Fx::default();
    h.write(name.as_bytes());
    h.finish()
}

impl<T> Names<T> {
    /// Where `name` is, or where it would go.
    fn at(&self, name: &str) -> std::result::Result<usize, usize> {
        let h = name_hash(name);
        let mut i = self.0.partition_point(|(k, _, _)| *k < h);
        while let Some((k, n, _)) = self.0.get(i) {
            if *k != h {
                break;
            }
            if n == name {
                return Ok(i);
            }
            i += 1;
        }
        Err(i)
    }

    pub fn get(&self, name: &str) -> Option<&T> {
        let i = self.at(name).ok()?;
        self.0.get(i).map(|(_, _, v)| v)
    }

    pub fn get_mut(&mut self, name: &str) -> Option<&mut T> {
        let i = self.at(name).ok()?;
        self.0.get_mut(i).map(|(_, _, v)| v)
    }

    pub fn contains_key(&self, name: &str) -> bool {
        self.at(name).is_ok()
    }

    /// Puts `v` under `name`, handing back what was there.
    pub fn insert(&mut self, name: String, v: T) -> Option<T> {
        match self.at(&name) {
            Ok(i) => Some(std::mem::replace(&mut self.0[i].2, v)),
            Err(i) => {
                self.0.insert(i, (name_hash(&name), name, v));
                None
            }
        }
    }

    pub fn remove(&mut self, name: &str) -> Option<T> {
        let i = self.at(name).ok()?;
        Some(self.0.remove(i).2)
    }

    pub fn values(&self) -> impl Iterator<Item = &T> {
        self.0.iter().map(|(_, _, v)| v)
    }

    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut T> {
        self.0.iter_mut().map(|(_, _, v)| v)
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = (&String, &mut T)> {
        self.0.iter_mut().map(|(_, k, v)| (&*k, v))
    }
}

impl<T, Q: AsRef<str> + ?Sized> std::ops::Index<&Q> for Names<T> {
    type Output = T;

    fn index(&self, name: &Q) -> &T {
        self.get(name.as_ref()).expect("no collection by that name")
    }
}

/// Collection id -> name, as a load meets the records naming them: a `Vec`
/// searched by id rather than a map, as [`Fields`] is by name. A file holds
/// a handful of collections, and the map was 2.1 KB of the browser module.
#[derive(Default)]
struct ById(Vec<(u32, String)>);

impl ById {
    fn get(&self, cid: &u32) -> Option<&String> {
        self.0.iter().find(|(c, _)| c == cid).map(|(_, n)| n)
    }

    fn insert(&mut self, cid: u32, name: String) {
        match self.0.iter_mut().find(|(c, _)| *c == cid) {
            Some(slot) => slot.1 = name,
            None => self.0.push((cid, name)),
        }
    }

    fn remove(&mut self, cid: &u32) -> Option<String> {
        let at = self.0.iter().position(|(c, _)| c == cid)?;
        Some(self.0.swap_remove(at).1)
    }
}

/// Field name -> index, in the order the fields were indexed: a `Vec`
/// searched by name rather than a map, as `sorted` and `sparse` are. A
/// collection indexes a handful of fields, and each map of them was a copy
/// of hashbrown's code in the browser module.
pub struct Fields<T>(Vec<(String, T)>);

impl<T> Default for Fields<T> {
    fn default() -> Self {
        Fields(Vec::new())
    }
}

impl<T> Fields<T> {
    pub fn get(&self, name: &str) -> Option<&T> {
        self.0.iter().find(|(n, _)| n == name).map(|(_, v)| v)
    }

    pub fn get_mut(&mut self, name: &str) -> Option<&mut T> {
        self.0.iter_mut().find(|(n, _)| n == name).map(|(_, v)| v)
    }

    pub fn contains_key(&self, name: &str) -> bool {
        self.get(name).is_some()
    }

    /// Puts `v` under `name`, handing back what was there.
    pub fn insert(&mut self, name: String, v: T) -> Option<T> {
        match self.get_mut(&name) {
            Some(slot) => Some(std::mem::replace(slot, v)),
            None => {
                self.0.push((name, v));
                None
            }
        }
    }

    pub fn remove(&mut self, name: &str) -> Option<T> {
        let at = self.0.iter().position(|(n, _)| n == name)?;
        Some(self.0.remove(at).1)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&String, &T)> {
        self.into_iter()
    }

    pub fn iter_mut(&mut self) -> impl Iterator<Item = (&String, &mut T)> {
        self.0.iter_mut().map(|(k, v)| (&*k, v))
    }

    pub fn keys(&self) -> impl Iterator<Item = &String> {
        self.0.iter().map(|(k, _)| k)
    }

    pub fn values(&self) -> impl Iterator<Item = &T> {
        self.0.iter().map(|(_, v)| v)
    }

    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut T> {
        self.0.iter_mut().map(|(_, v)| v)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn clear(&mut self) {
        self.0.clear()
    }
}

fn pair<K, V>(e: &(K, V)) -> (&K, &V) {
    (&e.0, &e.1)
}

impl<'a, T> IntoIterator for &'a Fields<T> {
    type Item = (&'a String, &'a T);
    type IntoIter =
        std::iter::Map<std::slice::Iter<'a, (String, T)>, fn(&'a (String, T)) -> Self::Item>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.iter().map(pair)
    }
}

impl<T> std::ops::Index<&str> for Fields<T> {
    type Output = T;

    fn index(&self, name: &str) -> &T {
        self.get(name).expect("no index on that field")
    }
}

/// A hash, text, ordered or sparse index as a collection holds it: built,
/// or left for the documents to fill the first time a statement reads it.
/// An open leaves them unbuilt -- building them was 9 of a 31 ms open at
/// 100 000 x 128 for one `@hash` field, and a `@text` field costs 16 us a
/// document -- and a process that never reads one never pays for it. A
/// write skips an unbuilt index, since its build reads the documents as
/// they stand then; a build that fails fails every read after it the same
/// way, as the documents it could not read are still there.
pub struct Derived<T>(Once<Result<T>>);

/// Which derived index of a field [`Database::warm_index`] builds. A text
/// field keeps a `@hash`, `@unique` or `@sorted` index and a `@text` one
/// beside it, and each is built under a hold of the read lock of its own,
/// so a writer waits out one build, never both.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DerivedKind {
    Hash,
    Text,
    Sorted,
    Sparse,
    Geo,
    /// An index over several fields, named by its fields joined by `+`.
    Composite,
}

impl DerivedKind {
    /// Its name in a log line.
    pub fn name(self) -> &'static str {
        match self {
            DerivedKind::Hash => "hash",
            DerivedKind::Text => "text",
            DerivedKind::Sorted => "ordered",
            DerivedKind::Sparse => "sparse",
            DerivedKind::Geo => "geo",
            DerivedKind::Composite => "composite",
        }
    }
}

/// What holds a derived index: a lock natively, where a second reader
/// waits for the first one's build; a cell in the browser, which has one
/// thread and so nothing to wait for. Through the lock each index type's
/// build was a copy of `Once`'s state machine, 2.9 KB of the browser module
/// in seven.
#[cfg(not(target_arch = "wasm32"))]
type Once<T> = std::sync::OnceLock<T>;
#[cfg(target_arch = "wasm32")]
type Once<T> = std::cell::OnceCell<T>;

impl<T> Derived<T> {
    /// An index as it stands: a new collection's, or one just built.
    fn new(ix: T) -> Self {
        Derived(Once::from(Ok(ix)))
    }

    fn unbuilt() -> Self {
        Derived(Once::new())
    }

    /// An index refused: what every read of it answers.
    #[cfg(not(target_arch = "wasm32"))]
    fn refused(e: Error) -> Self {
        Derived(Once::from(Err(e)))
    }

    /// The index, if something has built it.
    pub fn built(&self) -> Option<&T> {
        self.0.get().and_then(|r| r.as_ref().ok())
    }

    /// The index, built by `build` if nothing has read it yet: under a
    /// read lock too, a second reader waiting for the first one's build.
    /// In the browser module a build its memory had no room for is not
    /// kept: the read is refused, and the next builds it again -- every
    /// kind's, as the `@hash` table's alone was (WASM-1, review 3).
    fn or_build(&self, build: impl FnOnce() -> Result<T>) -> Result<&T> {
        #[cfg(target_arch = "wasm32")]
        let built = match self.0.get() {
            Some(built) => built,
            None => match build() {
                Err(e @ Error::Quota(_)) => return Err(e),
                built => self.0.get_or_init(|| built),
            },
        };
        #[cfg(not(target_arch = "wasm32"))]
        let built = self.0.get_or_init(build);
        match built {
            Ok(ix) => Ok(ix),
            Err(e) => Err(e.clone()),
        }
    }

    /// The index for a write to keep up to date, none while it is unbuilt.
    fn get_mut(&mut self) -> Option<&mut T> {
        self.0.get_mut().and_then(|r| r.as_mut().ok())
    }
}

/// The documents' vectors in the field `name`, with their ids.
fn vectors_of(docs: &[Document], name: &str) -> Vec<(DocId, Vec<f32>)> {
    docs.iter()
        .filter_map(|d| match d.get(name) {
            Some(Value::Vector(v)) => Some((d.id, v.clone())),
            _ => None,
        })
        .collect()
}

pub struct Collection {
    pub id: u32,
    pub schema: SchemaCell,
    pub store: Store,
    /// field name -> HNSW index
    pub vectors: Fields<VectorIndex>,
    /// field name -> hash index
    pub hashes: Fields<Derived<HashIndex>>,
    /// field name -> inverted index
    pub texts: Fields<Derived<TextIndex>>,
    /// field name -> ordered index, in schema order. A `Vec` rather than a
    /// map: a collection has a handful of ordered fields, the map's code was
    /// 2.6 KB of the browser module, and a fixed order keeps the choice
    /// between two ranges the same from one run to the next.
    pub sorted: Vec<(String, Derived<SortedIndex>)>,
    /// field name -> inverted index over a sparse vector, in schema order,
    /// a `Vec` for the reason `sorted` is one.
    pub sparse: Vec<(String, Derived<SparseIndex>)>,
    /// field name -> a point's index (`@geo`), a `Vec` for the same reason.
    /// Apart from `sorted`, whose chunks it keeps its keys in: a range or
    /// an order over it is no question of a point's. In the order the
    /// indexes were made: one point index is asked of a field's own
    /// conditions alone, and kept in the schema's order through
    /// `in_schema_order` its copy of that was 0.4 KB of the browser module.
    pub geo: Vec<(String, Derived<GeoIndex>)>,
    /// The indexes over several fields, each beside the declaration it was
    /// made from, in the schema's order ([`Self::fit_composites`]).
    pub composites: Vec<(Composite, Derived<CompositeIndex>)>,
    /// The events of the statements bound to its writes, together (a bit
    /// each: 1 a row made, 2 written over, 4 taken out), broken or unread
    /// ones among them: set from the table by `Database::rebind` wherever
    /// the table or the collections change, and read once a writing
    /// statement, where its collection is looked up already -- so a
    /// collection no statement is bound to pays a byte's look a statement,
    /// never a row's.
    pub bound: u8,
    /// Whether a field of its schema keeps a list of numbers as written
    /// (`DataType::keeps_numbers`), set with the schema wherever it is
    /// ([`Self::set_schema`]): a `put` of literals and parameters into a
    /// collection with none -- a vector's, nearly every write handing one
    /// -- is told it needs nothing read again at a look
    /// ([`Database::exactly_needs`]), and no walk asks its fields.
    numbers: bool,
}

impl Collection {
    #[cfg_attr(
        not(all(
            feature = "vector",
            feature = "text",
            feature = "sparse",
            feature = "sorted",
            feature = "geo"
        )),
        allow(unused_mut)
    )]
    fn new(id: u32, schema: Schema) -> Collection {
        let mut vectors = Fields::default();
        let mut hashes = Fields::default();
        let mut texts = Fields::default();
        let mut sorted = Vec::new();
        let mut sparse = Vec::new();
        let mut geo = Vec::new();
        for f in schema.fields.iter().chain(&schema.paths) {
            match (&f.index, &f.ty) {
                #[cfg(feature = "vector")]
                (IndexKind::Vector(spec), DataType::Vector(dim, prec)) => {
                    vectors.insert(
                        f.name.clone(),
                        VectorIndex::with_precision(*dim, *spec, *prec),
                    );
                }
                (IndexKind::Hash { .. }, _) => {
                    let ix = HashIndex::folding(f.case_fold());
                    hashes.insert(f.name.clone(), Derived::new(ix));
                }
                #[cfg(feature = "text")]
                (IndexKind::Text(spec), DataType::Text) => {
                    texts.insert(f.name.clone(), Derived::new(TextIndex::new(*spec)));
                }
                #[cfg(feature = "sorted")]
                (IndexKind::Sorted { .. }, ty) if SortedIndex::supports(ty) => {
                    let ix = SortedIndex::new(ty, f.text_order());
                    sorted.push((f.name.clone(), Derived::new(ix)));
                }
                #[cfg(feature = "sparse")]
                (IndexKind::Inverted, DataType::Sparse(_)) => {
                    sparse.push((f.name.clone(), Derived::new(SparseIndex::new())));
                }
                #[cfg(all(feature = "sorted", feature = "geo"))]
                (IndexKind::Geo, DataType::Geo) => {
                    geo.push((f.name.clone(), Derived::new(GeoIndex::new())));
                }
                _ => {}
            }
            // The `@text` beside its own index (`@unique @text`).
            #[cfg(feature = "text")]
            if let Some(spec) = f.beside {
                texts.insert(f.name.clone(), Derived::new(TextIndex::new(spec)));
            }
        }
        let mut store = Store::new();
        store.set_dropped(&schema.dropped);
        let numbers = keeps_numbers(&schema);
        let mut c = Collection {
            id,
            schema: SchemaCell::new(schema),
            store,
            vectors,
            hashes,
            texts,
            sorted,
            sparse,
            geo,
            composites: Vec::new(),
            bound: 0,
            numbers,
        };
        // A new collection's are empty, and as built as its documents.
        let Collection {
            schema, composites, ..
        } = &mut c;
        for comp in &schema.composites {
            let d = match empty_composite(schema, comp) {
                Some(ix) => Derived::new(ix),
                None => Derived::unbuilt(),
            };
            composites.push((comp.clone(), d));
        }
        c
    }

    /// Its schema made `schema`, and [`Self::numbers`] with it: every
    /// change of a collection's schema but an index's goes through here.
    fn set_schema(&mut self, schema: SchemaCell) {
        self.numbers = keeps_numbers(&schema);
        self.schema = schema;
    }

    /// Rebuilds the index structures from the schema's index definitions:
    /// the graphs empty, for `rebuild_indexes_with` to fill, and the others
    /// unbuilt, for the documents to fill when something reads them.
    ///
    /// Inlined natively, as the other two functions [`Database::apply`]
    /// shares with the write path are: with a second caller they were no
    /// longer inlined into their first -- 1.1 KB of the browser module,
    /// which links no `apply`, for nothing it runs. The module calls it
    /// twice itself, an alter's and an index's record in a load, and
    /// inlined into both it was 0.6 KB more.
    #[cfg_attr(not(target_arch = "wasm32"), inline(always))]
    fn reset_index_structures(&mut self) {
        self.vectors.clear();
        self.hashes.clear();
        self.texts.clear();
        self.sorted.clear();
        self.sparse.clear();
        self.geo.clear();
        for f in self.schema.fields.iter().chain(&self.schema.paths) {
            match (&f.index, &f.ty) {
                #[cfg(feature = "vector")]
                (IndexKind::Vector(spec), DataType::Vector(dim, prec)) => {
                    self.vectors.insert(
                        f.name.clone(),
                        VectorIndex::with_precision(*dim, *spec, *prec),
                    );
                }
                (IndexKind::Hash { .. }, _) => {
                    self.hashes.insert(f.name.clone(), Derived::unbuilt());
                }
                #[cfg(feature = "text")]
                (IndexKind::Text(_), DataType::Text) => {
                    self.texts.insert(f.name.clone(), Derived::unbuilt());
                }
                #[cfg(feature = "sorted")]
                (IndexKind::Sorted { .. }, ty) if SortedIndex::supports(ty) => {
                    self.sorted.push((f.name.clone(), Derived::unbuilt()));
                }
                #[cfg(feature = "sparse")]
                (IndexKind::Inverted, DataType::Sparse(_)) => {
                    self.sparse.push((f.name.clone(), Derived::unbuilt()));
                }
                #[cfg(all(feature = "sorted", feature = "geo"))]
                (IndexKind::Geo, DataType::Geo) => {
                    self.geo.push((f.name.clone(), Derived::unbuilt()));
                }
                _ => {}
            }
            #[cfg(feature = "text")]
            if f.beside.is_some() {
                self.texts.insert(f.name.clone(), Derived::unbuilt());
            }
        }
        self.composites.clear();
        self.fit_composites();
    }

    /// The indexes over several fields made to match the schema's: one it
    /// declares as it was kept with what it holds, any other unbuilt, for
    /// the first read to build from the documents, and one it declares no
    /// more let go. What an alter, an index made or dropped and a block put
    /// back leave -- a renamed part's index built again by the first read
    /// rather than moved, as a path's is.
    fn fit_composites(&mut self) {
        let mut had = std::mem::take(&mut self.composites);
        for c in &self.schema.composites {
            let d = match had.iter().position(|(o, _)| o == c) {
                Some(i) => had.swap_remove(i).1,
                None => Derived::unbuilt(),
            };
            self.composites.push((c.clone(), d));
        }
    }

    /// The index over several fields at `i` among the schema's, built as
    /// [`Self::hash`] is; `None` in a build without the `composite` feature,
    /// whose queries over its fields the scan answers.
    pub fn composite(&self, i: usize) -> Result<Option<&CompositeIndex>> {
        let Some((c, d)) = self
            .composites
            .get(i)
            .filter(|_| cfg!(feature = "composite"))
        else {
            return Ok(None);
        };
        d.or_build(|| composite_of(&self.store, &self.schema, c))
            .map(Some)
    }

    /// The hash index on `field`, built from the documents if nothing has
    /// read it since the open.
    pub fn hash(&self, field: &str) -> Result<Option<&HashIndex>> {
        let (Some(d), Some((pos, keys))) = (self.hashes.get(field), source(&self.schema, field))
        else {
            return Ok(None);
        };
        let fold = self.schema.indexed(field).and_then(|f| f.case_fold());
        // A table the module's memory had no room for is not kept: the read
        // is refused, and the next builds it again (`hash_of`, `or_build`).
        d.or_build(|| hash_of(&self.store, pos, keys, fold))
            .map(Some)
    }

    /// Takes `field`'s indexes off the collection, whichever it has.
    fn take_indexes(&mut self, field: &str) -> Taken {
        let sorted = self.sorted.iter().position(|(n, _)| n == field);
        let sparse = self.sparse.iter().position(|(n, _)| n == field);
        let geo = self.geo.iter().position(|(n, _)| n == field);
        Taken {
            vector: self.vectors.remove(field),
            hash: self.hashes.remove(field),
            text: self.texts.remove(field),
            sorted: sorted.map(|i| self.sorted.remove(i).1),
            sparse: sparse.map(|i| self.sparse.remove(i).1),
            geo: geo.map(|i| self.geo.remove(i).1),
        }
    }

    /// Every index taken off, for a replica's record that builds them all
    /// again to put back where it does not land ([`Undo::Reindexed`]).
    #[cfg(not(target_arch = "wasm32"))]
    fn take_all_indexes(&mut self) -> Indexes {
        use std::mem::take;
        Indexes {
            vectors: take(&mut self.vectors),
            hashes: take(&mut self.hashes),
            texts: take(&mut self.texts),
            sorted: take(&mut self.sorted),
            sparse: take(&mut self.sparse),
            geo: take(&mut self.geo),
            composites: take(&mut self.composites),
        }
    }

    /// Puts back what [`Self::take_all_indexes`] took, in place of what
    /// the collection holds.
    #[cfg(not(target_arch = "wasm32"))]
    fn put_all_indexes(&mut self, ix: Indexes) {
        self.vectors = ix.vectors;
        self.hashes = ix.hashes;
        self.texts = ix.texts;
        self.sorted = ix.sorted;
        self.sparse = ix.sparse;
        self.geo = ix.geo;
        self.composites = ix.composites;
    }

    /// Puts indexes [`Self::take_indexes`] took under `field`, the schema
    /// already naming it.
    fn put_indexes(&mut self, field: &str, t: Taken) {
        if let Some(ix) = t.vector {
            self.vectors.insert(field.to_string(), ix);
        }
        if let Some(ix) = t.hash {
            self.hashes.insert(field.to_string(), ix);
        }
        if let Some(ix) = t.text {
            self.texts.insert(field.to_string(), ix);
        }
        if let Some(ix) = t.sorted {
            in_schema_order(&mut self.sorted, &self.schema, field, ix);
        }
        if let Some(ix) = t.sparse {
            in_schema_order(&mut self.sparse, &self.schema, field, ix);
        }
        if let Some(ix) = t.geo {
            self.geo.push((field.to_string(), ix));
        }
    }

    /// The indexes on paths made to match the schema's paths: one it names
    /// and the collection lacks made unbuilt, for the first read to build
    /// from the documents, as an open leaves it; one it names no more let
    /// go. What an alter of a json field leaves, and a block put back --
    /// moved by name as a field's are, the moves were 1.4 KB of the browser
    /// module for what a read builds again.
    fn fit_paths(&mut self) {
        let schema = &self.schema;
        let gone: Vec<String> = (self.hashes.keys())
            .chain(self.sorted.iter().map(|(n, _)| n))
            .filter(|n| n.contains('.') && schema.path(n).is_none())
            .cloned()
            .collect();
        for n in gone {
            drop(self.take_indexes(&n));
        }
        for i in 0..self.schema.paths.len() {
            let p = &self.schema.paths[i];
            match p.index {
                IndexKind::Hash { .. } if !self.hashes.contains_key(&p.name) => {
                    self.hashes.insert(p.name.clone(), Derived::unbuilt());
                }
                #[cfg(feature = "sorted")]
                IndexKind::Sorted { .. } if !self.sorted.iter().any(|(n, _)| *n == p.name) => {
                    let name = p.name.clone();
                    in_schema_order(&mut self.sorted, &self.schema, &name, Derived::unbuilt());
                }
                _ => {}
            }
        }
    }

    /// The fields changed as `ch` says -- the schema after it in place, and
    /// the store reading by its places -- and the indexes of a field
    /// dropped taken off, those of one renamed moved to its name: what an
    /// `alter collection` does, and a replica's apply of one. A field added
    /// has its index built by the caller, after this, which cannot fail.
    fn alter_fields(&mut self, ch: &FieldChange) -> Taken {
        let taken = match ch.op {
            FIELD_ADD | FIELD_TTL => Taken::default(),
            _ => self.take_indexes(&ch.field),
        };
        self.set_schema(SchemaCell::new(ch.schema.clone()));
        self.store.set_dropped(&self.schema.dropped);
        // A json field's indexes on paths go with it, by the paths the
        // schema after names, and the indexes over several fields with the
        // parts it names.
        self.fit_paths();
        self.fit_composites();
        if ch.op == FIELD_RENAME {
            self.put_indexes(&ch.to, taken);
            return Taken::default();
        }
        taken
    }

    /// The other documents holding one of `doc`'s `@unique` values, each
    /// with the field it holds it in -- or the index over several fields
    /// whose every part it holds them in, after the fields.
    fn unique_holders(&self, doc: &Document) -> Result<Vec<(Unique<'_>, DocId)>> {
        let mut out = Vec::new();
        for f in self.schema.fields.iter().chain(&self.schema.paths) {
            if !f.index.is_unique() {
                continue;
            }
            let Some(v) = doc.at(&f.name).filter(|v| !matches!(v, Value::Null)) else {
                continue;
            };
            let Some(ix) = self.hash(&f.name)? else {
                continue;
            };
            if let Some(b) = ix.get(&ix.key(v)) {
                out.extend(
                    b.iter()
                        .filter(|&d| d != doc.id)
                        .map(|d| (Unique::Field(f), d)),
                );
            }
        }
        for (i, (c, _)) in self.composites.iter().enumerate() {
            // A `null` in any part is no value, as a `@unique` field's is.
            if !c.unique
                || c.keys
                    .iter()
                    .any(|(k, _)| doc.at(k).is_none_or(Value::is_null))
            {
                continue;
            }
            match self.composite(i)? {
                Some(ix) => {
                    let k = composite_key(ix, c, doc);
                    for d in ix.holders(&k.bytes) {
                        if d != doc.id {
                            out.push((Unique::Composite(c), d));
                        }
                    }
                }
                // A build without the index reads the rows, as the scan
                // answers what the index would.
                #[cfg(not(feature = "composite"))]
                None => {
                    for d in self.store.iter_ids() {
                        if d != doc.id && self.holds_tuple(d, c, doc)? {
                            out.push((Unique::Composite(c), d));
                        }
                    }
                }
                #[cfg(feature = "composite")]
                None => {}
            }
        }
        Ok(out)
    }

    /// Whether the stored document `id` holds `doc`'s values in every part
    /// of `c`, each the same value as a bucket finds it ([`hash_key`]).
    #[cfg(not(feature = "composite"))]
    fn holds_tuple(&self, id: DocId, c: &Composite, doc: &Document) -> Result<bool> {
        for (k, _) in &c.keys {
            let Some((pos, keys)) = source(&self.schema, k) else {
                return Ok(false);
            };
            let v = read_source(&self.store, id, (pos, keys))?;
            let fold = self.schema.field(k).and_then(|f| f.case_fold());
            if folded_key(&v, fold) != folded_key(doc.at(k).unwrap_or(&Value::Null), fold) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// The empty run each documents' map of the built text indexes and
    /// the graphs starts with, cut where due (`DocMap::cut_before`), as
    /// its store's id index is beside it: where no write that may yet be
    /// put back is in the collection -- a block's first write to it, a
    /// replica's first frame for it since its records landed
    /// ([`Block::remember`], [`Block::remember_frame`]) -- so that a block
    /// put back writes no number below a floor. Never past `next_id`, the
    /// next new id where the store stood, which a block put back hands out
    /// again. A collection with neither index pays the look at two empty
    /// lists a block.
    #[inline]
    #[cfg_attr(
        not(any(feature = "text", feature = "vector")),
        allow(unused_variables)
    )]
    fn cut_doc_maps(&mut self, next_id: DocId) {
        #[cfg(feature = "text")]
        for (_, t) in self.texts.iter_mut() {
            if let Some(t) = t.get_mut() {
                t.cut_before(next_id);
            }
        }
        #[cfg(feature = "vector")]
        for (_, v) in self.vectors.iter_mut() {
            v.cut_before(next_id);
        }
    }

    /// The refusal of `doc` where an `@unique` field of it holds a value
    /// another document holds: asked by `put`, `insert` and `set` before
    /// anything is written, against the bucket the value would be filed
    /// under -- the block's own earlier writes are in it, as a write keeps
    /// a built index up, and the first ask after an open builds it from
    /// the documents, so the answer is exact. `null` is no value, and a
    /// document keeping its own value is not a second one. A field without
    /// `@unique` costs the look at its index kind.
    fn unique_clash(&self, doc: &Document) -> Result<()> {
        let holders = self.unique_holders(doc)?;
        let Some((_, other)) = holders.first() else {
            return Ok(());
        };
        // The value as the row holding it stores it: under `nocase` the
        // spelling written is not always the one stored, and the message
        // named `SAMI.lindqvist@...` where the row held `sami.lindqvist@...`.
        let held = self.store.read(&self.schema, *other)?;
        let at = |k: &str| {
            let v = held.as_ref().and_then(|d| d.at(k)).or_else(|| doc.at(k));
            crate::json::named(v.unwrap_or(&Value::Null))
        };
        match holders.first() {
            Some((Unique::Field(f), other)) => Err(Error::Duplicate(format!(
                "`{}.{}` is unique, and document {other} holds {} already",
                self.schema.name,
                f.name,
                at(&f.name)
            ))),
            // Its fields, then their values as a list: what a scoped token
            // is told stops before the values ([`Error::Duplicate`]'s
            // "is unique, and document").
            Some((Unique::Composite(c), other)) => {
                let mut vals = String::from("[");
                for (i, (k, _)) in c.keys.iter().enumerate() {
                    if i > 0 {
                        vals.push_str(", ");
                    }
                    vals.push_str(&at(k));
                }
                vals.push(']');
                Err(Error::Duplicate(format!(
                    "`{} ({})` is unique, and document {other} holds {vals} already",
                    self.schema.name,
                    c.keys_text()
                )))
            }
            None => Ok(()),
        }
    }

    /// The hash, text, ordered, sparse, point and composite indexes nothing
    /// has built yet, in that order of kinds, each by its field and kind: a
    /// field with two is listed twice.
    pub fn unbuilt(&self) -> Vec<(String, DerivedKind)> {
        let mut out = Vec::new();
        for (name, d) in self.hashes.iter() {
            if d.0.get().is_none() {
                out.push((name.clone(), DerivedKind::Hash));
            }
        }
        for (name, d) in self.texts.iter() {
            if d.0.get().is_none() {
                out.push((name.clone(), DerivedKind::Text));
            }
        }
        for (name, d) in &self.sorted {
            if d.0.get().is_none() {
                out.push((name.clone(), DerivedKind::Sorted));
            }
        }
        for (name, d) in &self.sparse {
            if d.0.get().is_none() {
                out.push((name.clone(), DerivedKind::Sparse));
            }
        }
        for (name, d) in &self.geo {
            if d.0.get().is_none() {
                out.push((name.clone(), DerivedKind::Geo));
            }
        }
        // An index over several fields by its fields joined by `+`
        // (`Composite::name`), and none in a build that cannot make one.
        for (c, d) in self
            .composites
            .iter()
            .filter(|_| cfg!(feature = "composite"))
        {
            if d.0.get().is_none() {
                out.push((c.name(), DerivedKind::Composite));
            }
        }
        out
    }

    /// Builds the `kind` index of `field` alone, as its first read would: a
    /// field's, or an index over several fields by its name. Nothing
    /// happens where it has none of that kind.
    pub fn warm(&self, field: &str, kind: DerivedKind) -> Result<()> {
        match kind {
            DerivedKind::Hash => self.hash(field).map(drop),
            DerivedKind::Text => self.text(field).map(drop),
            DerivedKind::Sorted => self.sorted_index(field).map(drop),
            DerivedKind::Sparse => self.sparse_index(field).map(drop),
            DerivedKind::Geo => self.geo_index(field).map(drop),
            DerivedKind::Composite => {
                match self.composites.iter().position(|(c, _)| c.name() == field) {
                    Some(i) => self.composite(i).map(drop),
                    None => Ok(()),
                }
            }
        }
    }

    /// The point index on `field`, built as [`Self::hash`] is.
    pub fn geo_index(&self, field: &str) -> Result<Option<&GeoIndex>> {
        let Some((_, d)) = self.geo.iter().find(|(name, _)| name == field) else {
            return Ok(None);
        };
        let Some(pos) = self.schema.field_pos(field) else {
            return Ok(None);
        };
        d.or_build(|| geo_of(&self.store, pos)).map(Some)
    }

    /// The full-text index on `field`, built as [`Self::hash`] is.
    pub fn text(&self, field: &str) -> Result<Option<&TextIndex>> {
        let (Some(d), Some(pos)) = (self.texts.get(field), self.schema.field_pos(field)) else {
            return Ok(None);
        };
        let Some(spec) = self.schema.fields[pos].text_index() else {
            return Ok(None);
        };
        d.or_build(|| text_of(&self.store, pos, spec)).map(Some)
    }

    /// The inverted index over the sparse vectors of `field`, built as
    /// [`Self::hash`] is.
    pub fn sparse_index(&self, field: &str) -> Result<Option<&SparseIndex>> {
        let Some((_, d)) = self.sparse.iter().find(|(name, _)| name == field) else {
            return Ok(None);
        };
        let Some(pos) = self.schema.field_pos(field) else {
            return Ok(None);
        };
        d.or_build(|| sparse_of(&self.store, pos)).map(Some)
    }

    /// The ordered index on `field`, built as [`Self::hash`] is.
    pub fn sorted_index(&self, field: &str) -> Result<Option<&SortedIndex>> {
        let Some((_, d)) = self.sorted.iter().find(|(name, _)| name == field) else {
            return Ok(None);
        };
        let (Some((pos, keys)), Some(fd)) =
            (source(&self.schema, field), self.schema.indexed(field))
        else {
            return Ok(None);
        };
        d.or_build(|| sorted_of(&self.store, fd, pos, keys))
            .map(Some)
    }

    /// Whether a graph of the collection may have no node left for a
    /// vector written now, `waiting` written before it not placed yet
    /// ([`crate::vector::MAX_NODES`]): asked where a write encodes the row,
    /// before it changes anything, as its payload's length is. A graph's
    /// count is all it reads, a compare a graph, and a collection with none
    /// reads its count of graphs: walked as a list alone, an empty one was
    /// 4 instructions more a frame of a replica's apply (traced), its end
    /// worked out first. Where it says so, [`nodes_past`] reads the
    /// document. A 32-bit build's memory stops far short of the bound.
    #[cfg(target_pointer_width = "64")]
    #[inline(always)]
    fn crowded(&self, waiting: usize) -> bool {
        !self.vectors.is_empty()
            && (self.vectors.values()).any(|ix| !crate::vector::takes_node(ix.nodes(), waiting))
    }

    /// Puts `doc` into the indexes, `old` the version it replaces. Inlined
    /// for the reason [`Self::reset_index_structures`] is: a compact beside
    /// the database calls it too.
    #[inline(always)]
    fn index_doc(&mut self, doc: &Document, old: Option<&Document>) {
        for (name, ix) in self.vectors.iter_mut() {
            if let Some(Value::Vector(v)) = doc.get(name) {
                #[cfg(test)]
                panic_in('+', name);
                ix.insert(doc.id, v);
            }
        }
        self.index_scalar(doc, old);
    }

    /// Every index it keeps, by name, each as it dumps -- built first where
    /// it was not, so from the rows -- for the documents of ids below 64:
    /// what a test holds a database's indexes to another's with.
    #[cfg(all(test, feature = "std-fs", feature = "indexes", feature = "geo"))]
    pub(crate) fn dump_indexes(&self) -> Vec<(String, String)> {
        let ids = || 0..64;
        let mut out = Vec::new();
        for (name, ix) in self.vectors.iter() {
            out.push((format!("{name}@vector"), ix.dump(ids())));
        }
        for name in self.hashes.keys() {
            let ix = self.hash(name).expect("built").expect("held");
            let mut all: Vec<_> = ix
                .iter()
                .map(|(k, b)| (k.clone(), b.iter().collect::<Vec<_>>()))
                .collect();
            all.sort();
            out.push((format!("{name}@hash"), format!("{all:?}")));
        }
        for name in self.texts.keys() {
            let ix = self.text(name).expect("built").expect("held");
            out.push((format!("{name}@text"), ix.dump(ids())));
        }
        for (name, _) in &self.sorted {
            let ix = self.sorted_index(name).expect("built").expect("held");
            out.push((format!("{name}@sorted"), ix.dump()));
        }
        for (name, _) in &self.sparse {
            let ix = self.sparse_index(name).expect("built").expect("held");
            out.push((format!("{name}@sparse"), ix.dump()));
        }
        for (name, _) in &self.geo {
            let ix = self.geo_index(name).expect("built").expect("held");
            out.push((format!("{name}@geo"), ix.dump()));
        }
        for (i, (c, _)) in self.composites.iter().enumerate() {
            let ix = self.composite(i).expect("built").expect("held");
            out.push((c.name(), ix.dump()));
        }
        out
    }

    /// Hash, text, ordered and sparse indexes; vectors are left to the batch
    /// path. A field `old` held as it is, `unindex_doc` left in place, and
    /// it is left here too.
    fn index_scalar(&mut self, doc: &Document, old: Option<&Document>) {
        let kept = |name: &str| old.is_some_and(|o| same(o.at(name), doc.at(name)));
        for (name, ix) in self.hashes.iter_mut() {
            let Some(ix) = ix.get_mut() else { continue };
            if let Some(v) = doc.at(name).filter(|_| !kept(name)) {
                #[cfg(test)]
                panic_in('+', name);
                ix.add(ix.key(v), doc.id);
            }
        }
        for (name, ix) in self.texts.iter_mut() {
            let Some(ix) = ix.get_mut() else { continue };
            if let Some(Value::Text(t)) = doc.get(name).filter(|_| !kept(name)) {
                #[cfg(test)]
                panic_in('+', &format!("{name}@text"));
                ix.insert(doc.id, t);
            }
        }
        for (name, ix) in self.sorted.iter_mut() {
            let Some(ix) = ix.get_mut() else { continue };
            if !kept(name) {
                #[cfg(test)]
                panic_in('+', name);
                ix.insert(doc.id, doc.at(name));
            }
        }
        for (name, ix) in self.sparse.iter_mut() {
            let Some(ix) = ix.get_mut() else { continue };
            if let Some(Value::Sparse(_, e)) = doc.get(name).filter(|_| !kept(name)) {
                #[cfg(test)]
                panic_in('+', name);
                ix.insert(doc.id, e);
            }
        }
        for (name, ix) in self.geo.iter_mut() {
            let Some(ix) = ix.get_mut() else { continue };
            if !kept(name) {
                #[cfg(test)]
                panic_in('+', name);
                ix.insert(doc.id, doc.get(name));
            }
        }
        for (c, ix) in self.composites.iter_mut() {
            let Some(ix) = ix.get_mut() else { continue };
            if !c.keys.iter().all(|(k, _)| kept(k)) {
                #[cfg(test)]
                panic_in('+', &c.name());
                ix.insert(doc.id, composite_key(ix, c, doc));
            }
        }
    }

    /// Bulk-inserts every vector in a batch, field by field.
    ///
    /// Calling `insert` one at a time missed the chance to parallelise the
    /// read-only part of the HNSW build; the batch path takes it.
    #[inline(always)]
    fn index_vectors_batch(&mut self, docs: &[Document]) {
        for (name, ix) in self.vectors.iter_mut() {
            let items = vectors_of(docs, name);
            if !items.is_empty() {
                #[cfg(test)]
                panic_in('+', name);
                ix.insert_batch(&items);
            }
        }
    }

    /// [`Self::index_vectors_batch`] for a `put` in a block that defers:
    /// every vector left waiting, and counted into `waiting` for
    /// [`Database::link_waiting`] to link.
    fn defer_vectors_batch(&mut self, docs: &[Document], waiting: &mut Vec<(u32, String, usize)>) {
        for (name, ix) in self.vectors.iter_mut() {
            let items = vectors_of(docs, name);
            #[cfg(test)]
            if !items.is_empty() {
                panic_in('+', name);
            }
            let n = match items.is_empty() {
                true => 0,
                false => ix.defer_batch(&items),
            };
            if n == 0 {
                continue;
            }
            match waiting
                .iter_mut()
                .find(|(c, f, _)| *c == self.id && f == name)
            {
                Some(w) => w.2 += n,
                None => waiting.push((self.id, name.clone(), n)),
            }
        }
    }

    /// Takes the stored `doc` out of the indexes: out of all of them for a
    /// deletion, and for a rewrite into `new` out of those whose field
    /// changes. An update of one field took the document out of every index
    /// and put it back -- its vector included, 1.89 ms at 20 000 x 768 and a
    /// tombstone each time. A vector stays while `new` has one in its field:
    /// `insert` keeps the node that holds it or retires it for the new one.
    fn unindex_doc(&mut self, doc: &Document, new: Option<&Document>) {
        let kept = |name: &str| new.is_some_and(|n| same(doc.at(name), n.at(name)));
        for (name, ix) in self.vectors.iter_mut() {
            let replaced = new.is_some_and(|n| matches!(n.get(name), Some(Value::Vector(_))));
            if doc.get(name).is_some() && !replaced {
                #[cfg(test)]
                panic_in('-', name);
                ix.remove(doc.id);
            }
        }
        for (name, ix) in self.hashes.iter_mut() {
            let Some(ix) = ix.get_mut() else { continue };
            if let Some(v) = doc.at(name).filter(|_| !kept(name)) {
                #[cfg(test)]
                panic_in('-', name);
                ix.remove(&ix.key(v), doc.id);
            }
        }
        // Every caller reads the *stored* document before unindexing, so the
        // terms here are the ones that went in.
        for (name, ix) in self.texts.iter_mut() {
            let Some(ix) = ix.get_mut() else { continue };
            if let Some(Value::Text(t)) = doc.get(name).filter(|_| !kept(name)) {
                #[cfg(test)]
                panic_in('-', &format!("{name}@text"));
                ix.remove(doc.id, t);
            }
        }
        for (name, ix) in self.sorted.iter_mut() {
            let Some(ix) = ix.get_mut() else { continue };
            if !kept(name) {
                #[cfg(test)]
                panic_in('-', name);
                ix.remove(doc.id, doc.at(name));
            }
        }
        for (name, ix) in self.sparse.iter_mut() {
            let Some(ix) = ix.get_mut() else { continue };
            if let Some(Value::Sparse(_, e)) = doc.get(name).filter(|_| !kept(name)) {
                #[cfg(test)]
                panic_in('-', name);
                ix.remove(doc.id, e);
            }
        }
        for (name, ix) in self.geo.iter_mut() {
            let Some(ix) = ix.get_mut() else { continue };
            if !kept(name) {
                #[cfg(test)]
                panic_in('-', name);
                ix.remove(doc.id, doc.get(name));
            }
        }
        for (c, ix) in self.composites.iter_mut() {
            let Some(ix) = ix.get_mut() else { continue };
            if !c.keys.iter().all(|(k, _)| kept(k)) {
                #[cfg(test)]
                panic_in('-', &c.name());
                ix.remove(doc.id, composite_key(ix, c, doc));
            }
        }
    }

    /// Puts `before` -- the row a write stopped by a panic was writing
    /// over, `None` where it made the row -- back into every index whole,
    /// wherever between it and `now` the write stopped: `now`, what the
    /// store held at the panic, is taken out of every index and `before`
    /// too, each removal passing over an entry that is not there, then
    /// `before` goes in. Put back by what the write changed, as a write
    /// that ended is, the entries of the row written over that it had
    /// taken out before it stopped stayed out, and those of the row it had
    /// put in stayed in. The sorted words are let go of first, sorted again
    /// by the next loose `match`: a panic in them leaves them as no one can
    /// tell (#501 left a chunk holding no word, which a removal reading
    /// them panicked on again -- and a second panic aborts the process).
    /// A write that ended pays nothing for this: the panic's put-back
    /// alone runs it, once, for the last write of its block. `false` where
    /// a vector found no node ([`Self::put_back_doc`]).
    ///
    /// The graphs are put back by the row `id` alone, out of the way of
    /// the removals: where `before` holds a vector, the row keeps the node
    /// it holds if it holds that vector -- the write stopped short of it --
    /// or is given back the node the write took ([`VectorIndex::put_back`]),
    /// and elsewhere its node is taken out ([`Self::vectors_back`]). Taken
    /// out by the removals, the node the write stopped short of was a
    /// tombstone a put-back had to find again, and the node the write
    /// placed went among those a put-back finds: a row written A, then B,
    /// then A again by a write a panic stopped had the stopped write's node
    /// made live again for the block's start's.
    #[cfg(panic = "unwind")]
    #[cold]
    #[inline(never)]
    fn put_back_torn(
        &mut self,
        id: DocId,
        now: Option<&Document>,
        before: Option<&Document>,
    ) -> bool {
        for ix in self.texts.values_mut() {
            if let Some(ix) = ix.get_mut() {
                ix.forget_words();
            }
        }
        let graphs = std::mem::take(&mut self.vectors);
        if let Some(now) = now {
            self.unindex_doc(now, None);
        }
        if let Some(before) = before {
            self.unindex_doc(before, None);
        }
        self.vectors = graphs;
        self.vectors_back(id, before);
        before.is_none_or(|before| self.put_back_doc(before, None))
    }

    /// Takes row `id` out of each graph where `before`, the row a write
    /// put back gives it again, holds no vector -- a node the block placed
    /// for it -- each node so made a tombstone left off those a put-back
    /// finds ([`VectorIndex::take_back`]): the block's own. Taken out as a
    /// write takes a row out, a row written A, then null, then A again in
    /// one block had the node of its second A, the newest tombstone
    /// holding A, made live again for the block's start's; and every
    /// put-back after a block's inserts were taken out looked past each of
    /// their nodes, under the write lock.
    #[cfg(any(panic = "unwind", target_pointer_width = "64"))]
    fn vectors_back(&mut self, id: DocId, before: Option<&Document>) {
        for (name, ix) in self.vectors.iter_mut() {
            if !matches!(before.and_then(|b| b.get(name)), Some(Value::Vector(_))) {
                ix.take_back(id);
            }
        }
    }

    /// `doc`, the row a write put back holds again, into the indexes, `old`
    /// the version it replaces, as [`Self::index_doc`] puts it -- its
    /// vectors each given the node its write took from it, a tombstone
    /// the graph holds ([`VectorIndex::put_back`]): placed again, a vector
    /// took a node more than the write did, past the bound where the write
    /// took the last. `false` where a vector found no node, which only a
    /// graph made again in the middle of the writes put back may leave (a
    /// replica's room): [`Self::room_for`].
    #[cfg(target_pointer_width = "64")]
    #[inline(always)]
    fn put_back_doc(&mut self, doc: &Document, old: Option<&Document>) -> bool {
        let mut short: Option<Vec<String>> = None;
        for (name, ix) in self.vectors.iter_mut() {
            if let Some(Value::Vector(v)) = doc.get(name) {
                #[cfg(test)]
                panic_in('+', name);
                if !ix.put_back(doc.id, v) {
                    short.get_or_insert_with(Vec::new).push(name.clone());
                }
            }
        }
        self.index_scalar(doc, old);
        short.is_none_or(|fields| self.room_for(doc, &fields))
    }

    /// `doc`'s vector in each of `fields` put back where its graph has no
    /// node left and holds no tombstone of it -- a graph made again from
    /// the rows in the middle of the writes put back, without the
    /// tombstones they took (a replica's room, `Database::room_applied`):
    /// the graph made again from the rows as the put-back has them, a
    /// state the writes passed through, whose live vectors had their nodes,
    /// which holds `doc`'s vector, so that it places none. `false` where a
    /// row does not read or the bound refuses the rows' vectors, the graph
    /// left short of the vector for the database to be failed: never a node
    /// past the bound. A graph's build at the bound, out of line.
    #[cfg(target_pointer_width = "64")]
    #[cold]
    #[inline(never)]
    fn room_for(&mut self, doc: &Document, fields: &[String]) -> bool {
        let mut whole = true;
        for field in fields {
            let made = match self.schema.field_pos(field) {
                Some(pos) => match self.schema.fields[pos].index {
                    IndexKind::Vector(spec) => build_graph(self, pos, spec).is_ok(),
                    _ => false,
                },
                None => false,
            };
            whole &= made
                && match (self.vectors.get_mut(field), doc.get(field)) {
                    (Some(ix), Some(Value::Vector(v))) => ix.put_back(doc.id, v),
                    _ => false,
                };
        }
        whole
    }

    /// [`Self::index_doc`] where no graph meets the bound: a 32-bit build's
    /// memory stops far short of it. A torn write's put-back alone asks it.
    #[cfg(all(panic = "unwind", not(target_pointer_width = "64")))]
    #[inline(always)]
    fn put_back_doc(&mut self, doc: &Document, old: Option<&Document>) -> bool {
        self.index_doc(doc, old);
        true
    }

    /// A block put back whole, in each graph: the links into the nodes
    /// its put-back made live again made again, their lists holding the
    /// block's nodes chosen again and an entry left a tombstone moved to a
    /// live node ([`VectorIndex::link_revived`]), and the tombstones a
    /// put-back looks among let go of ([`VectorIndex::forget_retired`]).
    #[cfg(target_pointer_width = "64")]
    fn graphs_put_back(&mut self) {
        for ix in self.vectors.values_mut() {
            ix.link_revived();
            ix.forget_retired();
        }
    }

    pub fn stats(&self) -> CollectionStats {
        CollectionStats {
            name: self.schema.name.clone(),
            documents: self.store.len(),
            bytes: self.store.total_bytes(),
            dead_bytes: self.store.dead_bytes(),
            segments: self.store.segment_count(),
            vector_indexes: self
                .vectors
                .iter()
                .map(|(k, v)| VectorIndexStats {
                    field: k.clone(),
                    count: v.len(),
                    dim: v.dim,
                    arena_bytes: v.arena_bytes(),
                    precision: v.precision(),
                })
                .collect(),
            // The ones built: counted by building, every metrics scrape
            // would build them all.
            text_indexes: self
                .texts
                .iter()
                .filter_map(|(k, t)| {
                    let t = t.built()?;
                    Some(TextIndexStats {
                        field: k.clone(),
                        count: t.len(),
                        terms: t.terms(),
                        postings: t.postings_count(),
                        bytes: t.memory_bytes(),
                    })
                })
                .collect(),
        }
    }
}

/// Result of [`Database::changes_since`].
#[derive(Debug, Clone, PartialEq)]
pub enum Changes {
    /// The cursor cannot be caught up incrementally: reseed the subscriber.
    Reseed,
    Batch(ChangeBatch),
}

/// The difference after a cursor, expressed as state.
#[derive(Debug, Clone, PartialEq)]
pub struct ChangeBatch {
    /// The end point this answer covers: the subscriber moves its cursor here.
    pub seq: u64,
    /// Rows that exist now and match the shape (new, updated, or newly
    /// *entering* the shape). Applying them is an upsert.
    pub puts: ResultSet,
    /// Ids that no longer exist or have left the shape.
    pub dels: Vec<DocId>,
    /// The collection's schema changed (an index was added, dropped or
    /// recreated): the subscriber must re-read the schema.
    pub schema_changed: bool,
}

/// The ids of a collection written after a stream's cursor, and the change
/// they reach ([`Database::written_after`]): read under the lock, judged
/// by [`Database::changes_held`] there or on a pin taken under it.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, Clone, PartialEq)]
pub struct Written {
    ids: Vec<DocId>,
    seq: u64,
}

#[cfg(not(target_arch = "wasm32"))]
impl Written {
    /// The change the ids reach: the stream's cursor once it has looked.
    pub fn seq(&self) -> u64 {
        self.seq
    }
}

/// A long `in` list as a stream's look binds it, kept: its length, and its
/// set ([`Positions`]).
#[cfg(not(target_arch = "wasm32"))]
type Held = (usize, Positions);

/// A long `in` list's set as a stream's look binds it ([`Test::Listed`]):
/// the position of each value in the filter's own list, open-addressed by
/// the hash of the key a hash index files the value under -- folded where
/// its field is `nocase` -- and beside each slot a byte of the hash, so a
/// key the list does not hold is told so off those bytes alone, a fifth of
/// the table, without reading a value. Five bytes a slot, two slots a
/// value: 1.3 MB for 100 000 short titles. Kept as a [`HashIndex`] of the
/// keys beside a copy of the values, a stream following them held 15.3 MB,
/// the index's 11.5 of it, beside the filter's own list; with the hash's
/// top half beside each position, eight bytes a slot, a look over 1 000
/// rows the list did not hold read the whole table, 0.11-0.13 ms against
/// the index's 0.10. A value the list holds twice is filed once, as a
/// hash index files it: an inner `get` of a field few values fill would
/// otherwise lay its copies end to end, a run every key landing in it
/// walks. Hashed with random keys, as the indexes are: the values are
/// rows of the inner collection, written by whoever may write it.
#[cfg(not(target_arch = "wasm32"))]
struct Positions {
    keys: crate::maps::Keys,
    /// A byte of each slot's hash, never 0; 0 where a slot is empty.
    tags: Vec<u8>,
    at: Vec<u32>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Positions {
    /// The set of `items`, a list over `slot` folded by `fold`, where each
    /// value is one the field holds, so equal keys are equal values and no
    /// others are ([`in_set`]); `None` otherwise, and the list is compared
    /// a value at a time.
    fn of(c: &Collection, slot: Slot, fold: Option<CaseFold>, items: &[Expr]) -> Option<Positions> {
        let ty = match slot {
            Slot::Id => DataType::Int,
            Slot::At(p) => c.schema.fields[p].ty.clone(),
            Slot::Path(_) => return None,
        };
        let n = (items.len() * 2).next_power_of_two();
        if n > u32::MAX as usize {
            return None;
        }
        let mut set = Positions {
            keys: Default::default(),
            tags: vec![0; n],
            at: vec![0; n],
        };
        let (mut key, mut text) = (Vec::new(), String::new());
        for (i, it) in items.iter().enumerate() {
            let Expr::Lit(v) = it else {
                return None;
            };
            key.clear();
            match (&ty, v, fold) {
                (DataType::Text, Value::Text(t), Some(f)) => {
                    text.clear();
                    crate::case::fold_into(t, f, &mut text);
                    key.push(crate::codec::TAG_TEXT);
                    crate::codec::encode_str(&mut key, &text);
                }
                (DataType::Int, Value::Int(_), _)
                | (DataType::Text, Value::Text(_), _)
                | (DataType::Timestamp, Value::Timestamp(_), _)
                | (DataType::Bool, Value::Bool(_), _) => crate::codec::encode_value(&mut key, v),
                _ => return None,
            }
            let same = |w: &Value| match (fold, w) {
                (Some(f), Value::Text(y)) => {
                    crate::case::cmp_to_folded(y, &text, f) == Ordering::Equal
                }
                _ => w.cmp_value(v) == Ordering::Equal,
            };
            let (mut at, tag) = set.first(&key);
            loop {
                match set.tags[at] {
                    0 => {
                        (set.tags[at], set.at[at]) = (tag, i as u32);
                        break;
                    }
                    // Filed already.
                    t if t == tag
                        && matches!(items.get(set.at[at] as usize), Some(Expr::Lit(w)) if same(w)) =>
                    {
                        break
                    }
                    _ => at = (at + 1) & (n - 1),
                }
            }
        }
        Some(set)
    }

    /// The slot `key` is looked for from, and its byte.
    fn first(&self, key: &[u8]) -> (usize, u8) {
        use std::hash::BuildHasher;
        let h = self.keys.hash_one(key);
        (h as usize & (self.tags.len() - 1), ((h >> 56) as u8).max(1))
    }

    /// Whether a value of `items` is filed under `key` and is the one
    /// `same` takes it for.
    fn holds(&self, key: &[u8], items: &[Expr], same: impl Fn(&Value) -> bool) -> bool {
        let (mut at, tag) = self.first(key);
        loop {
            match self.tags[at] {
                0 => return false,
                t if t == tag => {
                    if let Some(Expr::Lit(w)) = items.get(self.at[at] as usize) {
                        if same(w) {
                            return true;
                        }
                    }
                }
                _ => {}
            }
            at = (at + 1) & (self.tags.len() - 1);
        }
    }
}

/// The long `in` lists of a stream's filter as a look bound them, kept for
/// the next ([`Database::changes_held`]): an inner `get` answered as 100
/// 000 values was copied and hashed again at every write the stream looked
/// at, a list a look where the rows it tests are one or two. Each is kept
/// with the ordinal of its `in` among the long ones the bind meets, and
/// all of them with the schema they were bound against: a change of it
/// binds them again. Good for one filter, the stream's: a filter answered
/// again takes a new one ([`Lists::of`]). A stream keeps one, so what it
/// holds is bounded as the lists are: an inner `get`'s rows by its bound
/// (100 000), a list a long `in` of the filter, and a stream a slot of
/// `--max-streams`.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
pub struct Lists {
    /// Dropped by [`Lists`]'s `Drop` alone: dropped as fields where a
    /// stream holds them, the glue of the lists was built a second time in
    /// fennec-http.
    kept: std::mem::ManuallyDrop<Bound>,
}

/// The schema a stream's long lists were bound against, and the lists by
/// the ordinal of their `in` ([`Lists`]).
#[cfg(not(target_arch = "wasm32"))]
type Bound = (Option<SchemaCell>, Vec<(usize, Held)>);

// The `ManuallyDrop` fields dropped once, here.
#[allow(unsafe_code)]
#[cfg(not(target_arch = "wasm32"))]
impl Drop for Lists {
    // Out of line: a crate dropping one calls it.
    #[inline(never)]
    fn drop(&mut self) {
        // SAFETY: the fields are dropped once, here, and never read after.
        unsafe { std::mem::ManuallyDrop::drop(&mut self.kept) }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Lists {
    /// The lists of `filter` to keep, where it holds an `in` long enough
    /// to be looked up in a set ([`IN_SET_AT`]); `None` where it holds
    /// none, and a look evaluates it a row at a time as it did.
    pub fn of(filter: Option<&Expr>) -> Option<Lists> {
        fn long(e: &Expr) -> bool {
            let mut any = matches!(e, Expr::In(_, items) if items.len() >= IN_SET_AT);
            e.each_child(&mut |c| any = any || long(c));
            any
        }
        filter.filter(|f| long(f)).map(|_| Lists::default())
    }

    /// How many lists it keeps: none before a look binds one.
    #[doc(hidden)]
    pub fn kept(&self) -> usize {
        self.kept.1.len()
    }

    /// The lists, those bound against another schema than `schema` let go.
    fn at(&mut self, schema: &SchemaCell) -> &mut Vec<(usize, Held)> {
        let (was, held) = &mut *self.kept;
        if !was.as_ref().is_some_and(|s| Arc::ptr_eq(s, schema)) {
            *was = Some(Arc::clone(schema));
            held.clear();
        }
        held
    }
}

/// What a [`Filter`]'s bind takes the long lists an earlier look bound
/// from ([`Lists`]), and the ordinal of each long `in` it binds as a set,
/// for them to be kept again: a stream's look's alone, a query handing
/// none. The browser module's holds nothing, its live queries run again
/// whole.
#[derive(Default)]
struct Taking {
    /// The earlier look's lists by ordinal, the last first: popped as met.
    #[cfg(not(target_arch = "wasm32"))]
    held: Vec<(usize, Held)>,
    /// The long `in`s met so far.
    #[cfg(not(target_arch = "wasm32"))]
    met: usize,
    /// The ordinal of each long `in` bound as a set, in the order bound.
    #[cfg(not(target_arch = "wasm32"))]
    bound: Vec<usize>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Taking {
    /// The set kept for the `n`th long `in`, of `len` values, if one was.
    fn take(&mut self, n: usize, len: usize) -> Option<Positions> {
        if self.held.last().is_none_or(|(k, _)| *k != n) {
            return None;
        }
        let (_, (was, set)) = self.held.pop()?;
        // The stream's own filter's, or none: a list of another length is
        // another filter's, and nothing kept is trusted after it.
        if was != len {
            self.held.clear();
            return None;
        }
        Some(set)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollectionStats {
    pub name: String,
    pub documents: usize,
    /// Every record the collection holds, live and dead, in bytes: what the
    /// file's data record of it takes (`Store::total_bytes`). The browser
    /// module's `stats()` says it as `bytes`.
    pub bytes: usize,
    /// The versions written over and the deleted rows, each whole frame,
    /// and the deletes: what a compact gives back (`Store::dead_bytes`).
    pub dead_bytes: usize,
    pub segments: usize,
    pub vector_indexes: Vec<VectorIndexStats>,
    pub text_indexes: Vec<TextIndexStats>,
}

impl CollectionStats {
    /// The live records' bytes: what a compact keeps of the collection, and
    /// `fennec_data_bytes`. That gauge said `bytes` through 0.2.0, the dead
    /// records with the live, so an alert on half of them dead never fired.
    pub fn live_bytes(&self) -> usize {
        self.bytes.saturating_sub(self.dead_bytes)
    }
}

/// State of a single vector index. The arena size scales directly with the
/// precision (`f16` halves it), so it has to be measurable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VectorIndexStats {
    pub field: String,
    pub count: usize,
    pub dim: usize,
    pub arena_bytes: usize,
    pub precision: VecPrec,
}

/// State of a single full-text index. `postings` is the number that matters
/// for both memory and query cost: a `match` walks the lists of its terms.
/// Every term the index keeps is counted, its prefixes (`^`, `prefix=N`)
/// and, under `@text(accents)`, its words as written (`~`) among them, with
/// their documents: what the option costs is read here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextIndexStats {
    pub field: String,
    pub count: usize,
    pub terms: usize,
    pub postings: usize,
    pub bytes: usize,
}

/// `explain`'s words for a set an equality's bucket gave. A debug build
/// holds `Database::candidates_held`'s `given` to them; a release build
/// compares them no more, which cost every read by an id or a bucket 108
/// instructions.
const BY_ID: &str = "the id index";
const BY_HASH: &str = "the hash index on";

/// The candidate set for a filter on `id`, or `None` when the index cannot
/// answer it.
///
/// `id` is not a schema field -- `Schema::new` reserves the name -- so it has
/// no hash bucket and had no plan at all: `where id = 42` walked every
/// document in the collection to compare one integer. Measured over 20 000
/// documents, a `set ... where id = N` took 424 us against 22 us for the
/// same write through a `@hash` mirror of the id, which is why the docs used
/// to recommend keeping one. The store's own id index answers it directly.
///
/// A value the id space cannot express (`id = "abc"`) returns `None` and
/// leaves the decision to the eval path, the same rule a hash lookup follows:
/// the presence of an index is never allowed to change an answer. A numeric
/// value out of range simply matches nothing, which is what comparing it to
/// `row.id()` would have concluded anyway.
fn id_candidates(store: &Store, vals: &[&Value]) -> Option<Vec<DocId>> {
    let mut out = Vec::with_capacity(vals.len());
    for v in vals {
        // The same coercion a hash lookup performs: `id = 42.0` has to find
        // document 42, because `cmp_value` says they are equal.
        let Ok(Value::Int(i)) = (*v).clone().coerce(&DataType::Int) else {
            return None;
        };
        if let Ok(id) = DocId::try_from(i) {
            if store.contains(id) {
                out.push(id);
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    Some(out)
}

/// A value's bucket key: its encoding, a float's -0.0 filed as 0.0. The scan
/// finds the two equal -- PostgreSQL's float hash hashes -0 as 0 for the
/// same reason -- and under a key of its own a stored -0.0 was missed by
/// `price = 0.0` through the index alone. The document keeps the value as
/// it was written. A list's, an object's and a vector's floats are folded
/// as a group's key folds them (`codec::encode_key`), one copy of the fold
/// for both: `[-0.0]` is `[0.0]`, and `[NaN]` of any bits one key, as `=`
/// finds them. Left unfolded once, for 570 bytes of the browser module, a
/// `[float]` field's `@hash` answered `xs = [NaN]` with one of the two
/// rows the scan took, and `@unique` held `[0.0]` beside `[-0.0]`.
///
/// A whole float that is an int is filed under the int: a json path holds
/// `3` in one document and `3.0` in another, which the scan finds equal
/// and a bucket each would have split. `cmp_value` compares the two by
/// their true values, so a float is equal to the one int it is, 2^60 to
/// 2^60 and not to 2^60 + 1, and to none at 2^63 or past it -- where the
/// float keeps a key of its own -- and a bucket is exactly the rows `=`
/// finds. A typed field never meets the two, its values and its literals
/// made its one type first ([`Value::key_as`]). A time is filed under its
/// milliseconds' int so, which a facet reading a key back reads as the
/// field's time (`Database::facet`).
///
/// Every `NaN` is filed under one key, `f64::NAN`'s, whatever its bits --
/// a sign, a payload, the one `0.0 / 0.0` makes on x86 -- as `=` finds them
/// equal and PostgreSQL's float hash files them; under the key of its bits
/// a `NaN` row was missed by `x = $1` through the index alone.
///
/// The key a group, a facet and a sketch count by, one copy of it: a
/// bucket and a group are the values `cmp_value` finds equal alike, which
/// `=` does too but for a time beside the text naming it -- which no key
/// files together, and [`lookup_key`] sends to the scan.
fn hash_key(v: &Value) -> Vec<u8> {
    let mut out = Vec::new();
    crate::codec::encode_key(&mut out, v);
    out
}

/// How many `in (get ...)` lists this process refused past
/// [`MAX_SUBQUERY_VALUES`]: what a test counts a list's walks by.
static LISTS_PAST_BOUND: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// [`LISTS_PAST_BOUND`], for a test of a binary of its own.
#[doc(hidden)]
pub fn lists_past_bound() -> u64 {
    LISTS_PAST_BOUND.load(std::sync::atomic::Ordering::Relaxed)
}

/// The rows a scan reads in the time the probe looks one row's match up
/// by its id and tests it -- 29 ns a row of a filter's scan against 122 for
/// the probe's, with its flat row, over 100 010 users and 1 000 orders --
/// doubled, so the probe is read only where it is surely the faster.
const SCANNED_A_PROBE: usize = 8;

/// Whether an index of `c` may name the rows `f` passes, as the planner
/// takes one: an equality or an `in` over `id`, a hashed field or an
/// ordered one, a range over an ordered field, any of them over the first
/// part of an index over several, a radius or a box over a point, an inner
/// `get`'s list. Otherwise `f` is answered by reading every row.
fn index_names(c: &Collection, f: &Expr, params: &[Value]) -> bool {
    if f.has_subquery() {
        return true;
    }
    let ordered = |n: &str| {
        c.sorted.iter().any(|(s, _)| s == n) || c.composites.iter().any(|(k, _)| k.keys[0].0 == n)
    };
    let keyed = |n: &str| n == "id" || c.hashes.contains_key(n) || ordered(n);
    let mut eqs = Vec::new();
    f.conjunct_equalities(params, &mut eqs);
    let mut ins = Vec::new();
    f.conjunct_in_sets(params, &mut ins);
    let mut ranges = Vec::new();
    f.conjunct_ranges(params, &mut ranges);
    let mut shapes = Vec::new();
    crate::geo::conjunct_shapes(f, params, &mut shapes);
    eqs.iter().any(|e| keyed(e.0))
        || ins.iter().any(|i| keyed(i.0))
        || ranges.iter().any(|r| ordered(r.0))
        || shapes.iter().any(|s| c.geo.iter().any(|(n, _)| n == s.0))
}

/// [`hash_key`] under a `nocase` field's fold: a text's key is its fold's
/// encoding, so `Alice` and `alice` are one bucket and one `@unique` value.
/// Encoded as a text value is, so a key reads back as the fold.
fn folded_key(v: &Value, fold: Option<CaseFold>) -> Vec<u8> {
    match (v, fold) {
        (Value::Text(_), Some(_)) => {
            let mut out = Vec::new();
            encode_folded(&mut out, v, fold);
            out
        }
        _ => hash_key(v),
    }
}

/// `v`'s encoding as a group, a facet, a distinct value or a sketch tells
/// values apart by: a `nocase` field's text as its fold's -- encoded as a
/// text is, so the key reads back as the fold.
fn encode_folded(out: &mut Vec<u8>, v: &Value, fold: Option<CaseFold>) {
    match (v, fold) {
        // An ASCII text's fold is as long as it is: written lowercased as
        // it is copied, with no text made in between -- a put of a row
        // whose `@unique` email is written in mixed case went 1 348 ->
        // 1 210 ns, a plain field's 1 230.
        #[cfg(feature = "nocase")]
        (Value::Text(t), Some(CaseFold::Unicode)) if t.is_ascii() => {
            out.push(crate::codec::TAG_TEXT);
            put_uvarint(out, t.len() as u64);
            out.extend(t.bytes().map(|b| b.to_ascii_lowercase()));
        }
        (Value::Text(t), Some(f)) => {
            out.push(crate::codec::TAG_TEXT);
            crate::codec::encode_str(out, &crate::case::fold(t, f));
        }
        // `-0.0` one group, one value counted and one facet value with
        // `0.0`, as SQL makes them.
        _ => crate::codec::encode_key(out, v),
    }
}

/// Ascending runs laid end to end, each ending at its place in `ends`,
/// merged into one ascending list, two runs at a time: a run of one is left
/// as it is, and k of them take log2(k) passes.
fn merge_runs(ids: &mut Vec<DocId>, ends: &mut Vec<usize>) {
    let mut out: Vec<DocId> = Vec::new();
    while ends.len() > 1 {
        out.clear();
        out.reserve(ids.len());
        let (mut start, mut kept) = (0, 0);
        for pair in 0..ends.len().div_ceil(2) {
            let mid = ends[2 * pair];
            let end = ends.get(2 * pair + 1).copied().unwrap_or(mid);
            let (mut a, mut b) = (ids[start..mid].iter(), ids[mid..end].iter());
            let (mut x, mut y) = (a.next(), b.next());
            while let (Some(&i), Some(&j)) = (x, y) {
                if j < i {
                    out.push(j);
                    y = b.next();
                } else {
                    out.push(i);
                    x = a.next();
                }
            }
            // What is left of either run, after the one that ran out.
            for (held, rest) in [(x, a), (y, b)] {
                if let Some(&i) = held {
                    out.push(i);
                }
                out.extend_from_slice(rest.as_slice());
            }
            ends[kept] = end;
            kept += 1;
            start = end;
        }
        ends.truncate(kept);
        std::mem::swap(ids, &mut out);
    }
}

/// The bucket key `v` finds in the hash index on `field`: the value as the
/// field's type files it ([`Value::key_as`]), or -- over a `json` field or
/// a path, whose values have no type -- the value itself where the bucket
/// is exactly what `=` finds: null, a boolean, text, and a number
/// ([`hash_key`] files a whole float under the int it is, and every `NaN`
/// under one key, which no json value holds). `None` sends the comparison
/// to the scan: a timestamp equals the text it parses from
/// (`Value::cmp_read`), and a number no value of a typed field's type is
/// -- 2.5 or 2^63 against an `int`, 2^53 + 1 against a `float` -- none of
/// its rows, which the scan finds.
fn lookup_key(schema: &Schema, field: &str, v: &Value) -> Option<Vec<u8>> {
    let fd = schema.indexed(field)?;
    match &fd.ty {
        DataType::Json => match v {
            Value::Null | Value::Bool(_) | Value::Text(_) | Value::Int(_) | Value::Float(_) => {
                Some(hash_key(v))
            }
            _ => None,
        },
        ty => v.clone().key_as(ty).map(|k| folded_key(&k, fd.case_fold())),
    }
}

/// pgvector's operator, by the distance it orders by.
fn operator(m: Metric) -> &'static str {
    match m {
        Metric::L2 => "<->",
        Metric::Cosine => "<=>",
        Metric::Dot => "<#>",
    }
}

/// Refuses `order by <field> <op> $1`, read as `near`, where the field's
/// index measures another distance than the operator: `near` orders by
/// the index's, and the order would not be the one asked for. A field
/// with no index is refused by `near` in its own words.
#[inline(never)]
fn metric_held(c: &Collection, field: &str, m: Metric) -> Result<()> {
    let held = c.schema.field(field).and_then(|f| match (&f.ty, &f.index) {
        (_, IndexKind::Vector(spec)) => Some(spec.metric),
        (DataType::Sparse(_), IndexKind::Inverted) => Some(Metric::Dot),
        _ => None,
    });
    // PostGIS's `<->` measures a plane, or a spheroid, and a point's
    // `near` the sphere: read so, the order would be another.
    if c.schema
        .field(field)
        .is_some_and(|f| matches!(f.ty, DataType::Geo))
    {
        return Err(Error::Query(format!(
            "`{field}` holds points: the nearest are `near {field} <point>`"
        )));
    }
    match held {
        Some(h) if h != m => Err(Error::Query(format!(
            "`{field} {}` orders by the {} distance, and its index measures {}: `{}` does",
            operator(m),
            m.name(),
            h.name(),
            operator(h),
        ))),
        _ => Ok(()),
    }
}

/// A SQL join's flat page as its answer carries it ([`Nested::flat`]): its
/// numbers worked out, and refused where two of its columns would answer
/// under one name -- a row holds a name once, and SQL's `select *` over a
/// join answers each table's `id`. `columns`: the `get`'s own.
#[inline(never)]
fn flat_page(f: &Flat, columns: &[String], n: &Nested, params: &[Value]) -> Result<Box<Flat>> {
    let mut levels: Vec<&[String]> = vec![columns];
    let mut level = Some(n);
    while let Some(l) = level {
        levels.push(&l.columns);
        level = l.nested.as_deref();
    }
    let mut names: Vec<&str> = Vec::new();
    for c in &f.columns {
        let all = levels.get(c.level).copied().unwrap_or_default();
        let one = std::slice::from_ref(&c.name);
        // A `*`'s columns as the token is shown them ([`Flat::shown`]).
        let shown = f.shown.iter().find(|(l, _)| *l == c.level).map(|(_, s)| s);
        for name in if c.column.is_empty() { all } else { one } {
            let hidden = c.column.is_empty()
                && name != "id"
                && shown.is_some_and(|s| !s.iter().any(|f| f == name));
            if hidden {
                continue;
            }
            if names.contains(&name.as_str()) {
                return Err(Error::Query(format!(
                    "the join answers two columns named `{name}`: name one with `as`"
                )));
            }
            names.push(name);
        }
    }
    Ok(Box::new(Flat {
        columns: f.columns.clone(),
        offset: Count::N(f.offset.at(params)),
        limit: f.limit.map(|l| Count::N(l.at(params))),
        ..Flat::default()
    }))
}

/// Where a query reads `name`: the position of its field, and for a path
/// the keys past it. `None` for a name the schema has no field for, or a
/// path it cannot read ([`Schema::path_of`] says why).
fn source<'a>(schema: &Schema, name: &'a str) -> Option<(usize, Option<&'a str>)> {
    match schema.path_of(name) {
        Ok(Some((pos, keys))) => Some((pos, Some(keys))),
        Ok(None) => schema.field_pos(name).map(|p| (p, None)),
        Err(_) => None,
    }
}

/// [`source`], refused naming what is wrong: a field not there, or a path
/// into one that is not `json`. `owner` goes before the name, as
/// `reviews.` does for a `lookup`'s.
fn source_or_err<'a>(
    schema: &Schema,
    name: &'a str,
    owner: &str,
) -> Result<(usize, Option<&'a str>)> {
    match schema.path_of(name)? {
        Some((pos, keys)) => Ok((pos, Some(keys))),
        None => schema
            .field_pos(name)
            .map(|p| (p, None))
            .ok_or_else(|| crate::schema::no_field(&format!("{owner}{name}"))),
    }
}

/// What a column of a select reads: the id, a field or a path into one
/// ([`source`]), or the `highlight()` or `snippet()` of the list at that
/// place.
enum Source<'a> {
    Id,
    At((usize, Option<&'a str>)),
    Mark(usize),
    /// A computed column of the list, by its place in `Select::computed`.
    Calc(usize),
}

/// The places in the payload of a select's fields, when its columns are
/// the id at most once and fields alone, in the order the payload holds
/// them -- `select *` and most lists -- so a row is read in one pass over
/// its document: a field at a time looked the document up again and
/// skipped every field before it, ten look-ups and 45 skips a row of ten
/// fields, 0.95 us a 1 KB row against 0.43.
fn one_pass(schema: &Schema, sources: &[Source]) -> Option<Vec<usize>> {
    let mut places = Vec::with_capacity(sources.len());
    let mut ids = 0;
    for s in sources {
        match s {
            Source::Id => ids += 1,
            Source::At((pos, None)) => places.push(schema.place(*pos)),
            _ => return None,
        }
    }
    (!places.is_empty() && ids <= 1 && places.windows(2).all(|w| w[0] < w[1])).then_some(places)
}

/// A `highlight()` or `snippet()` worked out for a query.
struct MarkPlan {
    /// The text field it marks.
    pos: usize,
    snippet: Option<usize>,
    tags: Option<(String, String)>,
    ellipsis: String,
}

impl MarkPlan {
    /// Its column for document `id`: the marks of the field's text -- as
    /// `[start, end]` pairs of UTF-16 offsets, or the text with the tags
    /// around them -- or a snippet's window, and `null` where the field is.
    fn value(
        &self,
        terms: &crate::highlight::Terms,
        store: &Store,
        id: DocId,
        made: &mut Made,
    ) -> Result<Value> {
        use crate::highlight::{marked, utf16_len, window};
        let Some(Value::Text(text)) = store.read_field(id, self.pos)? else {
            return Ok(Value::Null);
        };
        // Read a word at a time, folded and stemmed, 5 to 8 ns a byte.
        #[cfg(feature = "statements")]
        call::told(id, 2 * text.len())?;
        let spans = terms.spans(&text);
        // What each mark adds: its tags, or a list and its two ends.
        let mark = match &self.tags {
            Some((pre, post)) => pre.len() + post.len(),
            None => 3 * SLOT,
        };
        let Some(words) = self.snippet else {
            made.more(spans.len().saturating_mul(mark))?;
            return Ok(match &self.tags {
                Some((pre, post)) => Value::Text(marked(&text, &spans, pre, post)?),
                None => Value::List(offsets(&text, &spans, 0)),
            });
        };
        let (from, to) = window(&text, &spans, words);
        let cut = text.get(from..to).unwrap_or("");
        // The spans the window holds, from where it starts.
        let inside: Vec<(usize, usize)> = spans
            .iter()
            .filter(|s| s.1 > from && s.0 < to)
            .map(|s| (s.0.max(from) - from, s.1.min(to) - from))
            .collect();
        made.more((inside.len() * mark).saturating_add(2 * self.ellipsis.len()))?;
        let before = if from > 0 { self.ellipsis.as_str() } else { "" };
        let after = if to < text.len() {
            self.ellipsis.as_str()
        } else {
            ""
        };
        Ok(match &self.tags {
            Some((pre, post)) => {
                let mut s = String::from(before);
                s.push_str(&marked(cut, &inside, pre, post)?);
                s.push_str(after);
                Value::Text(s)
            }
            None => {
                let mut s = String::with_capacity(before.len() + cut.len() + after.len());
                s.push_str(before);
                s.push_str(cut);
                s.push_str(after);
                let marks = Value::List(offsets(cut, &inside, utf16_len(before)));
                Value::Object(vec![
                    ("marks".to_string(), marks),
                    ("text".to_string(), Value::Text(s)),
                ])
            }
        })
    }
}

/// `spans` of `text` as `[start, end]` pairs of UTF-16 offsets, each moved
/// on by `shift`.
fn offsets(text: &str, spans: &[(usize, usize)], shift: usize) -> Vec<Value> {
    let mut at: Vec<usize> = spans.iter().flat_map(|s| [s.0, s.1]).collect();
    crate::highlight::utf16(text, &mut at);
    at.chunks(2)
        .map(|p| {
            Value::List(vec![
                Value::Int((p[0] + shift) as i64),
                Value::Int((p[1] + shift) as i64),
            ])
        })
        .collect()
}

/// Whether `v` is not in `seen` yet, by its encoding, which it is then:
/// equal encodings are equal values, and two that compare equal under
/// others (`1` and `1.0`) both kept in an `in` list change no answer.
fn first_seen(seen: &mut HashIndex, key: &mut Vec<u8>, v: &Value) -> bool {
    key.clear();
    crate::codec::encode_value(key, v);
    if seen.get(key).is_some() {
        return false;
    }
    seen.add(key.clone(), 0);
    true
}

/// The value of document `id` at a [`source`], `null` where it has none.
fn read_source(store: &Store, id: DocId, (pos, keys): (usize, Option<&str>)) -> Result<Value> {
    Ok(match keys {
        None => store.read_field(id, pos)?,
        #[cfg(feature = "statements")]
        Some(keys) => Some(read_path(store, id, pos, keys)?),
        #[cfg(not(feature = "statements"))]
        Some(keys) => store.read_path(id, pos, keys)?,
    }
    .unwrap_or(Value::Null))
}

/// The value at `keys` in row `id`'s json field at `pos`, told what its walk
/// takes under a budget.
#[cfg(feature = "statements")]
#[inline(never)]
fn read_path(store: &Store, id: DocId, pos: usize, keys: &str) -> Result<Value> {
    if !is_held() {
        return Ok(store.read_path(id, pos, keys)?.unwrap_or(Value::Null));
    }
    let mut v = [Value::Null];
    // One of as many as the list names, each a call of its own.
    store.read_paths_told(id, &[(pos, keys)], &mut v, 16)?;
    let [v] = v;
    Ok(v)
}

/// The feature `kind` needs when this build was made without it
/// (`Cargo.toml`): a file declaring such an index opens all the same, the
/// index unbuilt, and what needs it is refused.
fn missing_feature(kind: &IndexKind) -> Option<&'static str> {
    match kind {
        IndexKind::Vector(_) if !cfg!(feature = "vector") => Some("vector"),
        IndexKind::Text(_) if !cfg!(feature = "text") => Some("text"),
        IndexKind::Inverted if !cfg!(feature = "sparse") => Some("sparse"),
        IndexKind::Geo if !cfg!(feature = "geo") => Some("geo"),
        IndexKind::Sorted { .. } | IndexKind::Geo if !cfg!(feature = "sorted") => Some("sorted"),
        _ => None,
    }
}

/// What `f` declares that this build was made without and that a
/// statement over its collection cannot be answered without, and the
/// feature it needs: a `nocase` field, whose text compared as written
/// would find what its fold does not and miss what it does, and a collated
/// one, whose order is ICU's tables. A file declaring one opens all the
/// same and its other collections answer. A statement that needs another
/// feature -- a point's distance, a facet, an aggregate -- is refused
/// where it asks, and the collection stays open to the rest.
fn unbuilt(f: &crate::schema::Field) -> Option<(String, &'static str)> {
    if f.nocase && !cfg!(feature = "nocase") {
        return Some(("nocase".into(), "nocase"));
    }
    if let (Some(c), false) = (f.collate, cfg!(feature = "collate")) {
        return Some((format!("collate {}", c.name()), "collate"));
    }
    None
}

/// Whether `sorts` name a collation (`order name collate und`), which a
/// build without the `collate` feature cannot order in.
fn sorts_collate(sorts: &[Sort]) -> bool {
    sorts.iter().any(|s| s.collate.is_some())
}

/// The refusal of an `order ... collate` in a build without collations.
fn collate_refused() -> Error {
    not_built("`order ... collate`", "collate")
}

/// Whether this build has every index, which is where the checks for one
/// it lacks fold away.
const EVERY_INDEX: bool = cfg!(all(
    feature = "vector",
    feature = "text",
    feature = "sparse",
    feature = "sorted",
    feature = "geo"
));

/// The refusal of a `near` or a `match` over `field` when it declares an
/// index this build was made without, ahead of the one for a field that
/// declares none -- whose message stays whole at each call site: put
/// together here from parts passed in, it cost the module with every index
/// 197 bytes brotli. That module asks nothing, since the lookup of the field
/// is a loop the compiler cannot prove ends, and it would stay in.
///
/// The feature named is the index's the statement reads -- for a `match`
/// (`text`) the field's text index, its own or beside another, for a
/// `near` its own -- never the field's other one: `match` over a `@sorted
/// @text` field in a build with neither names `text`, not `sorted`.
fn not_built_on(c: &Collection, field: &str, what: &str, text: bool) -> Option<Error> {
    if EVERY_INDEX {
        return None;
    }
    let f = c.schema.field(field)?;
    let feature = match text {
        true => missing_feature(&IndexKind::Text(f.text_index()?)),
        false => missing_feature(&f.index),
    }?;
    Some(not_built(&format!("field `{field}`'s {what}"), feature))
}

/// Whether an index files `a` and `b` as one entry: the same hash key, which
/// every index's own key follows. `==` would call a NaN changed that files
/// where it did, and was 570 bytes of the browser module besides.
fn same(a: Option<&Value>, b: Option<&Value>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => hash_key(a) == hash_key(b),
        _ => false,
    }
}

/// `doc`, written over `old` in a collection a graph of which may have no
/// node left ([`Collection::crowded`], which counts every document of
/// `written` -- the statement's before it, not placed yet -- as a vector):
/// its vector in each graph with no node for it refused naming the field.
/// Counted exactly, out of line: of `written`, the documents holding a
/// vector in the graph's field that their row's node does not hold
/// ([`VectorIndex::holds`], `place`'s own test); `doc`'s none where `old`
/// held it to the bit, the node it holds keeping it
/// (`VectorIndex::retire`). Held to the row read, not to the graph, whose
/// node for a row this statement wrote is still to come (`written` holds
/// it); and by the bits, not by [`same`], which takes `-0.0` for `0.0`.
#[cfg(target_pointer_width = "64")]
#[cold]
#[inline(never)]
fn nodes_past(
    c: &Collection,
    doc: &Document,
    old: Option<&Document>,
    written: &[Document],
) -> Result<()> {
    // Compared in place: each side collected into a `Vec` of its bits was
    // 0.2 KB more of this out-of-line check.
    let same_bits = |a: &[f32], b: &[f32]| {
        a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits())
    };
    for (field, ix) in c.vectors.iter() {
        let Some(Value::Vector(v)) = doc.get(field) else {
            continue;
        };
        if let Some(Value::Vector(was)) = old.and_then(|o| o.get(field)) {
            if same_bits(&v[..], &was[..]) {
                continue;
            }
        }
        let waiting = (written.iter())
            .filter(|w| matches!(w.get(field), Some(Value::Vector(v)) if !ix.holds(w.id, &v[..])))
            .count();
        if !crate::vector::takes_node(ix.nodes(), waiting) {
            return Err(crate::vector::graph_full(field));
        }
    }
    Ok(())
}

/// The collation data the text of `doc`'s collated fields needs and the
/// browser module has not been handed, a bit a chunk (collate.rs).
fn collation_missing(schema: &Schema, doc: &Document) -> u32 {
    schema
        .fields
        .iter()
        .filter(|f| f.collate.is_some())
        .fold(0, |m, f| {
            m | doc.get(&f.name).map_or(0, collate::missing_in)
        })
}

/// One resolved level of a `lookup` chain: the parts that do not depend on
/// a row, plus the collection the key is read *from*.
///
/// `parent` is the level above -- the driving collection at depth 0, the
/// level's own child collection one step down. That is the only thing a
/// chained level needs that a single one did not: which store the key comes
/// out of.
struct Step<'a> {
    l: &'a Lookup,
    parent: &'a Collection,
    child: &'a Collection,
    probe: Probe<'a>,
    /// Position of the key field in `parent`'s schema; `None` for `id`.
    parent_pos: Option<usize>,
    /// The level's `where`, bound the first time a row is tested.
    test: std::cell::OnceCell<Filter<'a>>,
    /// `required`'s answer for each place the rows above led to that took
    /// more than [`MEMO_PAST`] tests to work out and another row may lead
    /// to ([`Step::holds`], [`shares`]).
    memo: std::cell::RefCell<Memo>,
    /// Whether `memo` kept anything: where nothing was, a parent reads a
    /// flag, not the memo borrowed and asked.
    kept: std::cell::Cell<bool>,
    /// The children the chain's `required` walks tested, counted on its
    /// first step whatever the level: what a call is charged
    /// (`--call-max-rows`) and `explain` says.
    tested: std::cell::Cell<usize>,
}

/// The tests past which a level's answer for a key is kept for the
/// statement. A key's answer depends on the key alone -- a level's `where`
/// reads its child and the parameters (`Step::passes`), never the row above
/// -- so parents sharing a key share it: without it, 2 000 parents under
/// one key whose 2 000 children a `required` passes none of tested 4
/// million children, 120 ms, for an answer of 0 (`make lookup-bench
/// ARGS=shared`). Kept only past this many, parents that each name their
/// own few children -- a page of foreign keys -- hash nothing, and a key
/// answered again unkept costs at most this.
const MEMO_PAST: usize = 64;

#[cfg(test)]
thread_local! {
    /// The entries a [`Memo`] kept on this thread: what a test of where a
    /// level keeps nothing counts.
    static MEMO_KEPT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Where a row of the level above leads among a level's children, read
/// once: then walked, and what a [`Memo`] is keyed by.
enum Kin<'a> {
    /// No child: a null key, one no bucket holds, one no id can be.
    None,
    /// The row an `id` key names, alive or not.
    One(DocId),
    /// A `@hash` bucket.
    Bucket(&'a Bucket),
    /// The run of an index over several fields these bytes begin.
    Run(crate::composite::KeyBytes),
}

/// What a level came to for the places its rows' keys led to: a `@hash`
/// bucket's by its address -- the statement borrows the index, so a bucket
/// stays where it is -- and a run's by its prefix. An `id` key's one row is
/// none of them: it is a probe of its own whatever the parents share. Each
/// map is made at its first entry, so a lookup that keeps nothing hashes
/// nothing.
#[derive(Default)]
struct Memo {
    /// Natively, an address hashed by `Fx`, a multiply a word: no one
    /// writes an address, and std's SipHash cost some 520 instructions more
    /// an entry kept and read, 0.8% of a `required` over 2 000 parents of
    /// 100 children each their own.
    #[cfg(not(target_arch = "wasm32"))]
    places: Option<HashMap<DocId, u32, std::hash::BuildHasherDefault<crate::maps::Fx>>>,
    /// A prefix -- and in the browser module an address, as its bytes --
    /// its value a bucket of one: the map a group's key and number are kept
    /// in ([`Bucket::one`]), one copy of its code in the browser module,
    /// where maps of their own were 2.8 KB. Natively std's random keys hash
    /// a prefix, which a row's values write, as an index's map is hashed.
    keyed: Option<crate::maps::Map<Vec<u8>, Bucket>>,
}

impl Memo {
    fn get(&self, kin: &Kin) -> Option<u32> {
        let key = match kin {
            #[cfg(not(target_arch = "wasm32"))]
            Kin::Bucket(b) => return self.places.as_ref()?.get(&place(b)).copied(),
            // Nothing kept, no key made: a `Vec` a parent otherwise.
            Kin::None | Kin::One(_) => return None,
            _ if self.keyed.is_none() => return None,
            #[cfg(target_arch = "wasm32")]
            Kin::Bucket(b) => place(b).to_le_bytes().to_vec(),
            Kin::Run(k) => k.to_vec(),
        };
        // Looked up as the `Vec` it holds, not a slice, which would be its
        // search compiled again (`HashIndex::get`).
        let v = self.keyed.as_ref()?.get(&key)?.first()?;
        Some(v as u32)
    }

    fn put(&mut self, kin: &Kin, v: u32) {
        #[cfg(test)]
        MEMO_KEPT.with(|n| n.set(n.get() + 1));
        let key = match kin {
            #[cfg(not(target_arch = "wasm32"))]
            Kin::Bucket(b) => {
                self.places.get_or_insert_default().insert(place(b), v);
                return;
            }
            #[cfg(target_arch = "wasm32")]
            Kin::Bucket(b) => place(b).to_le_bytes().to_vec(),
            Kin::Run(k) => k.to_vec(),
            Kin::None | Kin::One(_) => return,
        };
        self.keyed
            .get_or_insert_default()
            .insert(key, Bucket::one(v as DocId));
    }
}

/// Whether two rows of the level above can lead `steps[depth]` to one
/// place: not where they are the first level's rows, each a document once
/// (`docs`), and the key is (or holds) their `id`.
fn shares(steps: &[Step], depth: usize, docs: bool) -> bool {
    let by_id = match &steps[depth].probe {
        Probe::Tuple(t) => t.parts.iter().any(|(pos, _)| pos.is_none()),
        _ => steps[depth].parent_pos.is_none(),
    };
    !(depth == 0 && by_id && docs)
}

/// A bucket's address, which no other bucket of the statement shares.
fn place(b: &Bucket) -> DocId {
    std::ptr::from_ref(b) as usize as DocId
}

impl<'a> Step<'a> {
    /// The value a row of the level above probes with.
    fn key(&self, id: DocId) -> Result<Value> {
        Ok(match self.parent_pos {
            None => Value::Int(id as i64),
            Some(p) => self.parent.store.read_field(id, p)?.unwrap_or(Value::Null),
        })
    }

    /// Where the row `parent` of the level above leads. A key over several
    /// fields is asked apart, so a single key's probe -- `key` and
    /// [`Probe::kin`] over a value -- is the code it was: through one key
    /// that was a value or an index's bytes, a page of 20 x 3 x 5 by one
    /// `@hash` field ran 1 to 2% longer in quiet runs (`make
    /// lookup-bench`).
    fn kin(&self, parent: Parent) -> Result<Kin<'a>> {
        if let Probe::Tuple(t) = &self.probe {
            let k = match parent {
                Parent::Doc(id) => t.prefix(self.parent, id)?,
                Parent::Row(row) => t.prefix_of(row),
            };
            return Ok(k.map_or(Kin::None, Kin::Run));
        }
        let key = match parent {
            Parent::Doc(id) => self.key(id)?,
            Parent::Row(row) => column(row, self.parent_pos),
        };
        Ok(self.probe.kin(key))
    }

    /// Fills `out` with the children `kin` holds: ascending, alive and free
    /// of duplicates.
    fn children(&self, kin: &Kin, out: &mut Vec<DocId>) {
        out.clear();
        match kin {
            Kin::None => {}
            Kin::One(id) => {
                if self.child.store.contains(*id) {
                    out.push(*id);
                }
            }
            // A bucket can hold ids whose document is gone. It holds them
            // ascending and each once, so the children come in id order
            // whatever order they were written in.
            Kin::Bucket(b) => out.extend(b.iter().filter(|id| self.child.store.contains(*id))),
            Kin::Run(k) => {
                if let Probe::Tuple(t) = &self.probe {
                    t.ids(self.child, k, out);
                }
            }
        }
    }

    /// Whether the row `parent` of the level above has a child here that
    /// survives ([`survives`]): `required`'s question, asked of `steps[depth]`.
    ///
    /// The existence pass needs one witness, so it walks a bucket as it lies
    /// and stops at the first: order and duplicates cannot change the
    /// answer to "is there one", and on a parent holding 56 374 children
    /// that is the difference between sorting all of them and reading a
    /// handful. Each child walked is counted on the chain's first step, the
    /// levels below too; a place whose answer took more than [`MEMO_PAST`]
    /// tests is answered from the memo the next time a row leads there,
    /// where one can ([`shares`]).
    ///
    /// Out of line ([`Step::held`]) wherever a level below or a group asks:
    /// [`survives`] is in line in every loop that tests a child, and this --
    /// recursive, and walked only where a `required` level is below -- stays
    /// one copy rather than one in each. Natively it is in line in the one
    /// loop that asks it of every parent, the first level's
    /// (`retain_with_children_to`): called there, a `required` count over
    /// 20 000 parents of 3 children each their own retired 1.95% more
    /// instructions than when each child was asked in that loop, some 55 a
    /// parent, and in line 0.7% fewer, for 1.7 KB of the binary. The browser
    /// module keeps one copy.
    #[cfg_attr(not(target_arch = "wasm32"), inline(always))]
    #[cfg_attr(target_arch = "wasm32", inline(never))]
    fn holds(&self, steps: &[Step], depth: usize, parent: Parent, ctx: &EvalCtx) -> Result<bool> {
        let kin = self.kin(parent)?;
        if self.kept.get() {
            if let Some(v) = self.memo.borrow().get(&kin) {
                return Ok(v != 0);
            }
        }
        // Counted here, and added to the chain's tally once: the levels
        // below add theirs as they run.
        let (tally, mut n) = (&steps[0].tested, 0usize);
        let below = tally.get();
        // [`survives`], its level below found once rather than once a
        // child.
        let next = (steps.get(depth + 1)).filter(|n| n.l.required && !self.l.folds());
        let mut walk = |cid| {
            n += 1;
            Ok(self.passes(cid, ctx)?
                && match next {
                    Some(next) => next.held(steps, depth + 1, Parent::Doc(cid), ctx)?,
                    None => true,
                })
        };
        let found = match &kin {
            Kin::None => false,
            Kin::One(id) => self.child.store.contains(*id) && walk(*id)?,
            Kin::Bucket(b) => 'w: {
                for id in b.iter() {
                    if self.child.store.contains(id) && walk(id)? {
                        break 'w true;
                    }
                }
                false
            }
            Kin::Run(k) => match &self.probe {
                Probe::Tuple(t) => t.any(self.child, k, &mut walk)?,
                _ => false,
            },
        };
        let cost = n + tally.get().saturating_sub(below);
        tally.set(tally.get() + n);
        // Not where no other row can lead here: a count of orders each of
        // whose own lines `required` walked past 64 kept an entry an
        // order, a map as long as the collection, none of it read back.
        if cost > MEMO_PAST && shares(steps, depth, matches!(parent, Parent::Doc(_))) {
            self.memo.borrow_mut().put(&kin, found as u32);
            self.kept.set(true);
        }
        Ok(found)
    }

    /// [`Step::holds`] out of line: one copy natively for every caller but
    /// the first level's loop, and the levels below it.
    #[cfg_attr(not(target_arch = "wasm32"), inline(never))]
    #[cfg_attr(target_arch = "wasm32", inline(always))]
    fn held(&self, steps: &[Step], depth: usize, parent: Parent, ctx: &EvalCtx) -> Result<bool> {
        self.holds(steps, depth, parent, ctx)
    }

    /// Whether `id` passes this level's own `where`. In line wherever a
    /// child is tested: asked by [`Step::holds`] beside [`survives`], it was
    /// kept out of line, a call more a child -- 22 to 33 instructions, a
    /// `required` count 1.4% and a level over buckets of 100 3.8% past what
    /// they retired before (`make instr-compare PKG=fennec-core
    /// EXAMPLE=lookups`).
    #[inline(always)]
    fn passes(&self, id: DocId, ctx: &EvalCtx) -> Result<bool> {
        let Some(f) = &self.l.filter else {
            return Ok(true);
        };
        let test = self.test.get_or_init(|| Filter::new(self.child, f, ctx));
        test.matches(id, ctx).map_err(|e| match e {
            Error::NotFound(m) => Error::NotFound(format!(
                "{m} in `{}`{}",
                self.l.collection,
                crate::schema::AFTER_LOOKUP
            )),
            e => e,
        })
    }

    /// How `explain` says the children were reached.
    fn probed(&self) -> String {
        match &self.probe {
            Probe::Id => "the id probed".to_string(),
            Probe::Hash(..) => "the hash index probed".to_string(),
            Probe::Tuple(t) => format!(
                "the index on ({}) {}",
                t.comp.keys_text(),
                match t.walk {
                    Some((false, _)) => "walked",
                    Some((true, _)) => "walked backwards",
                    None => "probed",
                }
            ),
        }
    }
}

/// The value at `at` of a group's row, a null where there is none.
fn column(row: &[Value], at: Option<usize>) -> Value {
    at.and_then(|i| row.get(i)).cloned().unwrap_or(Value::Null)
}

/// What a level reads its key from in the level above: a field of its
/// documents, or -- where that level answered groups, a `get` or a level
/// whose list aggregates -- a column of its rows.
#[derive(Clone, Copy)]
enum Above<'a> {
    Docs(&'a Collection),
    Rows(&'a Collection, &'a [Column]),
}

impl<'a> Above<'a> {
    fn collection(&self) -> &'a Collection {
        match self {
            Above::Docs(c) | Above::Rows(c, _) => c,
        }
    }

    /// Where `name` is read -- a field's position (`None` for `id`), or a
    /// column's place in a group's row -- and the type the child's key is
    /// held to. A column holds a field's values where it is the field, a
    /// group key's `bucket` of it, or its `min`, `max`, `first` or `last`;
    /// any other is refused, since what a sum or a count holds has no type
    /// before it is worked out, and a key's types are matched before a
    /// row is read ([`check_key_types`]).
    fn key(&self, name: &str) -> Result<(Option<usize>, DataType)> {
        let (c, list) = match self {
            Above::Docs(c) if name == "id" => return Ok((None, DataType::Int)),
            Above::Docs(c) => {
                let p = (c.schema.field_pos(name)).ok_or_else(|| crate::schema::no_field(name))?;
                return Ok((Some(p), c.schema.fields[p].ty.clone()));
            }
            Above::Rows(c, list) => (c, list),
        };
        let at = (list.iter().position(|col| col.name == name))
            .ok_or_else(|| Error::NotFound(format!("column `{name}`")))?;
        let e = match &list[at].expr {
            Expr::Call(b, a) if b == "bucket" && !a.is_empty() => &a[0],
            e => e,
        };
        let ty = match carried_field(e) {
            Some("id") => Some(DataType::Int),
            Some(f) => c.schema.field(f).map(|f| f.ty.clone()),
            None => None,
        };
        match ty {
            Some(t) => Ok((Some(at), t)),
            None => Err(Error::Query(format!(
                "`lookup` reads its key from `{name}`, a column of the groups above that holds \
                 no field's values: key it by a group key, or a `min`, `max`, `first` or `last` \
                 of a field"
            ))),
        }
    }
}

/// The rows a level hangs its children from: the documents of the level
/// above, or -- where that level answered groups -- its rows, each key read
/// from their columns.
#[derive(Clone, Copy)]
enum Parents<'r> {
    Ids(&'r [DocId]),
    Rows(&'r [Row]),
}

/// One of [`Parents`].
#[derive(Clone, Copy)]
enum Parent<'r> {
    Doc(DocId),
    Row(&'r [Value]),
}

impl<'r> Parents<'r> {
    fn len(&self) -> usize {
        match self {
            Parents::Ids(ids) => ids.len(),
            Parents::Rows(rows) => rows.len(),
        }
    }

    fn at(&self, i: usize) -> Parent<'r> {
        match self {
            Parents::Ids(ids) => Parent::Doc(ids[i]),
            Parents::Rows(rows) => Parent::Row(&rows[i].values),
        }
    }
}

/// Whether a row at `depth` survives -- it passes that level's `where`, and
/// if the level below is `required`, it has at least one row there that
/// survives in turn.
///
/// `required` is a statement about its own level: it drops rows of the level
/// *above* it. So a review can be lost to an author that is not there, and a
/// product then loses that review -- but only if the product's own level
/// asked for `required` too. Nothing acts at a distance; the recursion is
/// what makes the local rule compose.
///
/// It stops at the first survivor at every level, so a row with a thousand
/// descendants costs what one with a single descendant costs -- the same
/// property the single-level check has, carried down -- and a level works
/// out a key that took long to answer once a statement ([`Step::holds`]),
/// so the rows that share it cost what one does.
///
/// In line in each loop that tests a child -- a level's bucket, its walk,
/// `required`'s child side: called, it was a call a child, 35 to 42
/// instructions, and in line a level over 200 parents of 100 children each
/// their own and the `required` count of `make lookup-bench` retire 3.4%
/// and 2.8% fewer than before this was kept a key a statement.
#[inline(always)]
fn survives(steps: &[Step], depth: usize, id: DocId, ctx: &EvalCtx) -> Result<bool> {
    if !steps[depth].passes(id, ctx)? {
        return Ok(false);
    }
    // A level that folds hangs the level below off its groups, which a
    // `required` there sifts (`fold_level`), not off its children.
    let Some(next) = (steps.get(depth + 1)).filter(|n| n.l.required && !steps[depth].l.folds())
    else {
        return Ok(true);
    };
    next.held(steps, depth + 1, Parent::Doc(id), ctx)
}

/// How `lookup` addresses the child collection.
///
/// Every arm is one lookup per parent. There is deliberately no "scan the
/// child collection" arm: `near` refuses an unindexed field and names
/// `@hnsw`, `match` refuses one and names `@text`, and the same rule keeps
/// `lookup` from being an index probe in one query and a full scan in the
/// next with nothing in the text telling them apart. The gap is not small --
/// the scan was measured at 12.98 ms against 0.092 ms for the indexed
/// equality over the same 200 000 rows.
enum Probe<'a> {
    /// The key is `id`, so the parent's value is already the address. No
    /// index exists or could -- `Schema::new` reserves `id` and refuses it
    /// as a declared field -- and none is needed. This is the foreign key to
    /// primary key case, which is what makes refusing the unindexed one
    /// tenable rather than obstructive.
    Id,
    /// A `@hash` bucket, borrowed for the whole query.
    Hash(&'a HashIndex, &'a DataType),
    /// A key over several fields, or one field leading such an index: a
    /// run of the index whose leading parts are the child's fields.
    Tuple(Tuple<'a>),
}

/// A [`Tuple`]'s mark of a build with the index: nothing, and without the
/// `composite` feature a type of no value, so that no `Tuple` is made there
/// and every path through one -- the probe, the walk, the child side of
/// `required` -- is dead code the compiler drops, not code skipped.
#[cfg(feature = "composite")]
type Built = ();
#[cfg(not(feature = "composite"))]
type Built = crate::off::Never;

#[cfg(feature = "composite")]
const BUILT: Option<Built> = Some(());
#[cfg(not(feature = "composite"))]
const BUILT: Option<Built> = None;

/// How a key over several fields reaches its children: the child's index
/// whose leading parts are the fields `on` names, and for each of those
/// parts, in the index's order, the field of the level above it pairs with.
/// A parent's values, each made its child field's type as a single key's
/// is, laid end to end as the index lays a row's, are a prefix of its
/// children's keys: their entries are one run, found by two searches.
struct Tuple<'a> {
    ix: &'a CompositeIndex,
    comp: &'a Composite,
    /// Each leading part's parent field (`None` for `id`), and the type its
    /// value is made first.
    parts: Vec<(Option<usize>, DataType)>,
    /// Each leading part's child field, by position: what the child side
    /// of `required` reads a child's own parts with.
    child_pos: Vec<usize>,
    /// Whether the level's `order` is the order of the run's entries --
    /// backwards or not, and up to which part it reads -- so a parent's
    /// children are walked in it and only as far as its page, rather than
    /// gathered and sorted.
    walk: Option<(bool, usize)>,
    _built: Built,
}

impl<'a> Tuple<'a> {
    /// The index on the child for `l`'s key: one whose leading parts are
    /// its child fields in any order -- of several, one whose next parts
    /// the level's `order` walks, then the first; only one that walks it
    /// where `walk_only`. `None` where none is for one field, which has its
    /// `@hash` to be probed by; a key over several fields is refused,
    /// naming the index to declare, as a single field with neither is: a
    /// scan per parent would be another feature under the same name.
    fn resolve(
        child: &'a Collection,
        above: Above,
        l: &Lookup,
        order: &[Sort],
        walk_only: bool,
    ) -> Result<Option<Tuple<'a>>> {
        let n = l.on.len();
        let leads = |comp: &Composite| {
            comp.keys.len() >= n && comp.keys[..n].iter().all(|(k, _)| l.on.contains(k))
        };
        let Some(built) = BUILT else {
            // What a full build answers through the index is refused
            // naming the feature; one field with a `@hash` is probed.
            let led = !walk_only && child.composites.iter().any(|(c, _)| leads(c));
            return match (n, led) {
                (1, false) => Ok(None),
                _ => Err(not_built(
                    &format!("`lookup {}` on {}", l.collection, l.side(true)),
                    "composite",
                )),
            };
        };
        for c in &l.on {
            if child.schema.field(c).is_none() {
                return Err(Error::NotFound(format!("field `{}.{c}`", l.collection)));
            }
        }
        let mut best: Option<(usize, Option<(bool, usize)>)> = None;
        for (at, (comp, _)) in child.composites.iter().enumerate() {
            if !leads(comp) {
                continue;
            }
            let walk = walks(comp, n, 0, order, &child.schema);
            if (!walk_only || walk.is_some())
                && best.is_none_or(|b| b.1.is_none() && walk.is_some())
            {
                best = Some((at, walk));
            }
        }
        let Some((at, walk)) = best else {
            if n == 1 {
                return Ok(None);
            }
            // Here, where a build without the index never reaches, so it
            // holds none of the text.
            let fields = l.side(true);
            return Err(Error::Query(format!(
                "`lookup` on `{}` {fields} needs an index whose first fields are those \
                 (declare it with @sorted{fields})",
                l.collection
            )));
        };
        let Some(ix) = child.composite(at)? else {
            return Ok(None);
        };
        // A value its order has no place for is in no walk's order.
        let walk = walk.filter(|_| ix.apart().is_empty());
        if walk_only && walk.is_none() {
            return Ok(None);
        }
        let comp = &child.composites[at].0;
        let (mut parts, mut child_pos) = (Vec::with_capacity(n), Vec::with_capacity(n));
        for (k, _) in &comp.keys[..n] {
            let Some(p) = l.on.iter().position(|c| c == k).map(|i| &l.parent[i]) else {
                continue;
            };
            let (pos, pty) = above.key(p)?;
            let ty = child.schema.part_type(k)?;
            check_key_types(&pty, &ty, p, &l.collection, k)?;
            parts.push((pos, ty));
            child_pos.push(child.schema.field_pos(k).unwrap_or(0));
        }
        Ok(Some(Tuple {
            ix,
            comp,
            parts,
            child_pos,
            walk,
            _built: built,
        }))
    }

    /// The prefix the row `id` of the level above probes with: its fields'
    /// values, each made its child field's type, or `None` where one is
    /// null -- a NULL key matches nothing, as a single key's -- or cannot
    /// be. Out of line: its callers are four.
    #[inline(never)]
    fn prefix(&self, parent: &Collection, id: DocId) -> Result<Option<crate::composite::KeyBytes>> {
        let mut vals = Vec::with_capacity(self.parts.len());
        for (pos, ty) in &self.parts {
            let v = match pos {
                None => Value::Int(id as i64),
                Some(p) => parent.store.read_field(id, *p)?.unwrap_or(Value::Null),
            };
            vals.push(v.key_as(ty).unwrap_or(Value::Null));
        }
        Ok(self.laid(&vals))
    }

    /// [`Tuple::prefix`] for a row of a level above that answered groups:
    /// its key's values are in its columns.
    fn prefix_of(&self, row: &[Value]) -> Option<crate::composite::KeyBytes> {
        let mut vals = Vec::with_capacity(self.parts.len());
        for (pos, ty) in &self.parts {
            vals.push(column(row, *pos).key_as(ty).unwrap_or(Value::Null));
        }
        self.laid(&vals)
    }

    /// `vals`, a value a leading part, laid end to end as the index keys
    /// them; `None` where one is null.
    fn laid(&self, vals: &[Value]) -> Option<crate::composite::KeyBytes> {
        const NULL: Value = Value::Null;
        let mut refs = [&NULL; crate::schema::MAX_COMPOSITE_KEYS];
        for (r, v) in refs.iter_mut().zip(vals) {
            if v.is_null() {
                return None;
            }
            *r = v;
        }
        Some(self.ix.key(&refs[..vals.len()]).bytes)
    }

    /// Whether the child `cid`'s own leading parts are what the row `pid`
    /// of the level above probes with: the child side of `required`, whose
    /// child names its parent by the part paired with `id` and is held to
    /// the rest here, as the parent's probe would hold it -- the same
    /// bytes, since an entry's are the child's parts as `laid` lays them.
    fn holds(
        &self,
        child: &Collection,
        cid: DocId,
        parent: &Collection,
        pid: DocId,
    ) -> Result<bool> {
        let mut vals = Vec::with_capacity(self.child_pos.len());
        for &p in &self.child_pos {
            vals.push(child.store.read_field(cid, p)?.unwrap_or(Value::Null));
        }
        Ok(match (self.laid(&vals), self.prefix(parent, pid)?) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        })
    }

    /// The run of entries `key` is the prefix of.
    fn span(&self, key: &[u8]) -> crate::composite::Span {
        self.ix.span(key, self.parts.len(), None)
    }

    /// [`Probe::ids`] over the run `key` names: in the index's order, put in
    /// id order, the order a bucket holds them in and a tie goes by.
    fn ids(&self, child: &Collection, key: &[u8], out: &mut Vec<DocId>) {
        let _ = self.ix.run(key, &mut |id| {
            if child.store.contains(id) {
                out.push(id);
            }
            Ok(true)
        });
        out.sort_unstable();
    }

    /// [`Probe::any`] over the run `key` names, as it lies, as a bucket is
    /// walked: one witness is the answer, whatever order the rest are in.
    /// The test by reference, so the walk's callback is one function rather
    /// than one for each caller's test.
    fn any(
        &self,
        child: &Collection,
        key: &[u8],
        pred: &mut dyn FnMut(DocId) -> Result<bool>,
    ) -> Result<bool> {
        let mut found = false;
        self.ix.run(key, &mut |id| {
            found = child.store.contains(id) && pred(id)?;
            Ok(!found)
        })?;
        Ok(found)
    }
}

impl<'a> Probe<'a> {
    fn resolve(child: &'a Collection, field: &str, name: &str) -> Result<Probe<'a>> {
        if field == "id" {
            return Ok(Probe::Id);
        }
        let Some(fd) = child.schema.field(field) else {
            return Err(Error::NotFound(format!("field `{name}.{field}`")));
        };
        match child.hash(field)? {
            Some(map) => Ok(Probe::Hash(map, &fd.ty)),
            None => Err(Error::Query(format!(
                "`lookup` on `{name}.{field}` needs a hash index (declare it with @hash)"
            ))),
        }
    }

    /// The type the parent's key is compared against.
    fn key_type(&self) -> DataType {
        match self {
            Probe::Hash(_, ty) => (*ty).clone(),
            _ => DataType::Int,
        }
    }

    /// Where `key` leads: a `@hash` bucket, or the one row an `id` names.
    ///
    /// A NULL key matches nothing, not even a stored NULL. A field left out
    /// of a document is written as NULL and does get a bucket, so without
    /// this guard every document missing the key would attach to every
    /// other one -- a cross product over exactly the rows that carry no
    /// information. It disagrees with `eval`, where `NULL = NULL` is true;
    /// `on` is not `where`, and this is the rule SQL settled on for the same
    /// reason.
    fn kin(&self, key: Value) -> Kin<'a> {
        if key.is_null() {
            return Kin::None;
        }
        match self {
            Probe::Id => match key.coerce(&DataType::Int) {
                Ok(Value::Int(i)) if i > 0 => Kin::One(i as DocId),
                _ => Kin::None,
            },
            Probe::Hash(map, ty) => {
                // The same conversion the write path used to build the
                // bucket key, for the reason spelled out in `matching_ids`:
                // an `int` key has to become `10.0` before it can find
                // `price = 10.0`. Skipping it lets the mere presence of an
                // index change the answer. The child's index decides how
                // its key compares: a `nocase` one finds a parent's value by
                // its fold.
                let map: &'a HashIndex = map;
                match key.key_as(ty) {
                    Some(k) => map.get(&map.key(&k)).map_or(Kin::None, Kin::Bucket),
                    None => Kin::None,
                }
            }
            // Asked apart ([`Step::kin`]).
            Probe::Tuple(_) => Kin::None,
        }
    }
}

/// The two `lookup` key types must be identical, or both numeric.
///
/// The probe is a bucket lookup keyed by `encode_value(coerce(key, ty))`,
/// while the equality it stands for is `cmp_value` -- two different
/// cross-type rulebooks. They diverge in one reachable place: a `timestamp`
/// parent key against a `text @hash` child key, where `coerce` renders
/// ISO-8601 and so only finds text spelled that exact way, while `cmp_value`
/// parses the text and calls them equal. Refusing the mismatch closes that
/// by construction instead of special-casing the one pair known to differ
/// today. The cost is refusing two pairs that would have agreed.
fn check_key_types(
    parent: &DataType,
    child: &DataType,
    parent_field: &str,
    collection: &str,
    child_field: &str,
) -> Result<()> {
    let numeric = |t: &DataType| matches!(t, DataType::Int | DataType::Float | DataType::Timestamp);
    if matches!(parent, DataType::Vector(..)) || matches!(child, DataType::Vector(..)) {
        return Err(Error::Type(
            "a vector cannot be a `lookup` key: float equality is a coincidence, not a match"
                .into(),
        ));
    }
    if parent == child || (numeric(parent) && numeric(child)) {
        return Ok(());
    }
    Err(Error::Type(format!(
        "`lookup` key types do not match: `{parent_field}` is {}, `{collection}.{child_field}` is {}",
        parent.name(),
        child.name()
    )))
}

/// Lazy field access over the store: a field is read when the filter asks
/// for it, and read again when asked again. Each value read was once kept
/// in a list the row allocated, and handed out as a copy -- a string twice
/// allocated -- which cost more than reading a field twice: a scan of
/// 20 000 rows with a comparison and an order took 2.39 ms natively and
/// 3.51 in the browser module, and takes 1.93 and 2.86 without.
///
/// `TOLD`: a budget may hold it, which is told what each long value takes. A
/// row of its own, so that a scan no budget holds asks nothing of what it
/// reads: asked of each field, an expression over one took 2% more.
struct StoreRow<'a, const TOLD: bool> {
    store: &'a Store,
    schema: &'a Schema,
    id: DocId,
}

/// Whether a budget may hold a row read past a filter: one kind of row in the
/// browser module, whose rows none does.
const HELD: bool = cfg!(feature = "statements");

impl<'a, const TOLD: bool> RowAccess for StoreRow<'a, TOLD> {
    fn id(&self) -> DocId {
        self.id
    }
    fn field(&mut self, name: &str) -> Result<Value> {
        let at = source_or_err(self.schema, name, "")?;
        match TOLD {
            true => told_of(self.id, read_source(self.store, self.id, at)),
            false => read_source(self.store, self.id, at),
        }
    }
    fn text_order(&self, name: &str) -> TextOrder {
        self.schema
            .field(name)
            .map_or(TextOrder::BYTES, |f| f.text_order())
    }
}

/// `v`, read out of row `id` by its name for an expression, a budget told
/// how long it is.
#[cfg(feature = "statements")]
#[inline(always)]
fn told_of(id: DocId, v: Result<Value>) -> Result<Value> {
    call::copied(id, v)
}

/// No budget to tell.
#[cfg(not(feature = "statements"))]
#[inline(always)]
fn told_of(_: DocId, v: Result<Value>) -> Result<Value> {
    v
}

/// Access that uses the document as its source (on the put/update path).
struct DocRow<'a>(&'a Document, &'a Schema);
impl<'a> RowAccess for DocRow<'a> {
    fn id(&self) -> DocId {
        self.0.id
    }
    fn field(&mut self, name: &str) -> Result<Value> {
        self.1.path_of(name)?;
        let v = self.0.at(name).cloned().unwrap_or(Value::Null);
        told_of(self.0.id, Ok(v))
    }
    fn text_order(&self, name: &str) -> TextOrder {
        self.1
            .field(name)
            .map_or(TextOrder::BYTES, |f| f.text_order())
    }
}

/// For expressions with no field reference (literal/parameter/function).
struct NoRow;
impl RowAccess for NoRow {
    fn id(&self) -> DocId {
        0
    }
    fn field(&mut self, name: &str) -> Result<Value> {
        Err(Error::Query(format!(
            "field `{name}` cannot be accessed in this context"
        )))
    }
}

/// The registry lent out of the database for a statement that calls its
/// functions while it writes through `&mut Database` -- a `put`'s, a
/// `set`'s -- given back by [`Self::give_back`], or as the loan drops where
/// a panic unwinds first. Shared (`Arc`) rather than lent, it cost the
/// browser module, which aborts on a panic, 0.2 KB of derefs for nothing;
/// given back as a drop on every path, 0.1 KB.
struct Lent<'a> {
    db: &'a mut Database,
    registry: Registry,
}

impl<'a> Lent<'a> {
    fn of(db: &'a mut Database) -> Self {
        let registry = std::mem::take(&mut db.registry);
        Lent { db, registry }
    }

    /// What it holds now the empty registry it lent in its place, which
    /// holds no allocation to forget.
    fn give_back(mut self) {
        std::mem::swap(&mut self.db.registry, &mut self.registry);
        std::mem::forget(self);
    }
}

impl Drop for Lent<'_> {
    fn drop(&mut self) {
        std::mem::swap(&mut self.db.registry, &mut self.registry);
    }
}

/// What [`Database::unwinding`] runs if a panic unwinds before it is
/// forgotten.
struct Unwinding<'a>(&'a mut Database, fn(&mut Database));

impl Drop for Unwinding<'_> {
    fn drop(&mut self) {
        (self.1)(self.0)
    }
}

/// A block taken out of the database to land ([`Database::commit`]), put
/// back as it drops where a panic unwinds out of a check before the sink
/// call: forgotten as [`Database::land`] returns, it drops only on an
/// unwind. From the sink call on it leaves the block's writes in memory --
/// the file may hold them -- and the database is failed instead
/// ([`Database::unwound`]).
struct Unlanded<'a> {
    db: &'a mut Database,
    b: &'a mut Block,
}

impl Drop for Unlanded<'_> {
    fn drop(&mut self) {
        if !self.db.landing {
            self.db.undo(std::mem::take(self.b));
        }
    }
}

/// A primary's record a replica applied and has not landed
/// ([`Database::apply`]): where it is in the records, the writes it holds,
/// and where its entries begin in the spare block's log -- what puts back
/// it and the records after it, and none landed before it.
struct Applied {
    start: usize,
    end: usize,
    writes: usize,
    was: usize,
    marks: usize,
    /// A checked record's claim and sum, where they are in its bytes, and
    /// the sum of its head and body, which the sum of the claim this file
    /// writes in place of its primary's carries on from; `None` for an
    /// older primary's record, which carries none and is framed anew.
    trailer: Option<(usize, u32)>,
}

/// The records [`Database::land_applied`] hands the sink, from the one at
/// `at` on: put back as it drops -- the one at `at` too unless it is in
/// the sink's hands (`landing`), whose record the file may hold -- and
/// the log of those landed let go of. It drops where the sink refuses
/// one, or where a panic unwinds out of landing one: before its sink
/// call, in it, or in its notes; forgotten once every one landed. Without
/// it the whole log was let go of there, and the records after the one
/// refused, or in the sink's hands, stayed applied in memory -- in no
/// record and on no feed -- served by the replica until the next open.
struct Handing<'a> {
    db: &'a mut Database,
    held: &'a [Applied],
    at: usize,
}

impl Drop for Handing<'_> {
    fn drop(&mut self) {
        let from = self.at + usize::from(self.db.landing);
        let log = self
            .held
            .get(from)
            .map_or((usize::MAX, usize::MAX), |h| (h.was, h.marks));
        self.db.put_back_applied(log, false);
    }
}

/// The watcher told of the records [`Database::apply`] landed, from the
/// change at `before` on, as it ends however it ends: dropped as it
/// returns, and on a panic's unwind, once the records not landed are put
/// back. Told as it returned alone, a panic after a record landed -- in
/// the next one's upkeep, before its sink call, in a later batch's
/// linking -- woke no one for the records landed before it, noted and
/// counted: a reader waiting for one of them on the replica
/// (`Fennec-After`, a subscriber) waited on, and the next `apply` began
/// past them. Once an `apply`, as before: the cost of a record is the
/// same.
struct Waking<'a> {
    db: &'a mut Database,
    before: u64,
}

impl Drop for Waking<'_> {
    fn drop(&mut self) {
        let db = &*self.db;
        let after = db.changes.seq();
        if after == self.before {
            return;
        }
        if let Some(w) = &db.watcher {
            #[cfg(not(target_arch = "wasm32"))]
            w.landed(db, self.before);
            #[cfg(target_arch = "wasm32")]
            w.notify(after);
        }
    }
}

pub struct Database {
    collections: Names<Collection>,
    order: Vec<String>,
    next_coll_id: u32,
    /// Lent out for a statement that calls its functions while it writes
    /// through `&mut self` ([`Lent`]), and given back however the statement
    /// ends: put back by hand after it, a panic in a hook or a row's
    /// function left the database an empty registry -- every later write
    /// met no hook, a scoped token's `Check` among them, and called no
    /// function (`docs/design/engine.md`, *Blocks*).
    registry: Registry,
    /// `Mutex` not for locking but for `Sync`: `Sink` is only required to be
    /// `Send` (a sink carrying a JS handle on the browser side cannot be
    /// `Sync`), but the server expects `Sync` so it can share `Database`
    /// under an `RwLock`. Access happens through `get_mut` on `&mut self`,
    /// with no locking cost, but for the two callers holding the read lock
    /// alone, [`Self::save_graphs`] and [`Self::durability`].
    sink: Mutex<Box<dyn Sink>>,
    /// Whether writes are still not on disk before `sync` is called. The
    /// periodic syncer on the server side skips idle passes with this flag.
    dirty: bool,
    /// The first storage error, once the sink has refused an append, a sync
    /// or a rewrite. From then on every write is refused until the file is
    /// reopened. After a failed `fsync` the kernel may already have dropped
    /// the dirty pages, so a retry that succeeds proves nothing (PostgreSQL
    /// learned this in 2018 and panics instead); and after a failed append the
    /// memory holds a write the file does not. Reads go on: they answer from
    /// memory, which is what every client was told so far.
    failed: Option<String>,
    /// Whether the block [`Self::commit`] lands was handed to the sink and
    /// has not ended: from the sink call through its notes on the feed to
    /// the block's end, a panic leaves a record the file may hold and a
    /// counter behind it, so it fails the database ([`Self::unwound`]) --
    /// put back instead, the next block took the change numbers the file
    /// held already.
    landing: bool,
    /// Ring buffer of changed ids. Incremental feeding of replicas goes
    /// through here; see [`crate::changes`].
    changes: ChangeLog,
    /// The party to wake after a write (if any).
    watcher: Option<Arc<dyn Watcher>>,
    /// On a node a router's lease lets write, whether the lease still does
    /// ([`Self::set_fence`]): asked as a block lands, and as a schema change
    /// or a maintenance starts, so no write lands after the lease lapsed --
    /// the router promotes the tenant elsewhere once it knows the lease has.
    #[cfg(not(target_arch = "wasm32"))]
    fence: Option<Fence>,
    /// What a block of writes is held to as it lands, on a server holding
    /// a tenant to a quota ([`Self::set_limit`]).
    #[cfg(not(target_arch = "wasm32"))]
    limit: Option<Limit>,
    /// The block of writes running, if one is: its writes are held back
    /// from the sink and the feed until it lands, and put back if it does
    /// not ([`Self::execute_block`]).
    block: Option<Block>,
    /// The last block's buffers, for the next one ([`Block::cleared`]) --
    /// and the log of what puts back a replica's records not landed yet,
    /// kept in them, as no block is open meanwhile ([`Self::apply`]).
    spare: Block,
    /// Which history the writes belong to, and whether they come from a
    /// primary; see [`History`].
    history: History,
    /// Whether the documents are read from a mapped file rather than held in
    /// memory (`fs::open`). It outlives the stores it was set for: a
    /// rewrite, a compaction and an image adopted all end with the stores
    /// pointed at the file again.
    #[cfg(not(target_arch = "wasm32"))]
    mapped: bool,
    /// The next load's [`Survey`], made by reading the file rather than
    /// walking the mapping ([`Self::load_surveyed`]); `None`, it walks it.
    #[cfg(not(target_arch = "wasm32"))]
    surveyed: Option<Survey>,
    /// The writes a `create index` or `compact` running beside the database
    /// has to catch up with once it is built (see `maintenance`). A `Mutex`
    /// for the reason `sink` is one: it is registered under the read lock,
    /// and the write path reaches it through `get_mut`.
    tails: Mutex<maintenance::Tails>,
    /// Whether `tails` holds any: the one thing every write looks at.
    watched: std::sync::atomic::AtomicBool,
    /// Images adopted: each replaces the contents wholesale, possibly at
    /// the change the database already stood at.
    adoptions: u64,
    /// Whether the next load leaves the vectors it would link into a graph
    /// for [`Database::link_pending`] (see [`Database::defer_linking`]).
    pub(crate) defer_links: bool,
    /// The bytes of the file as this database has written it: what it
    /// opened, and every record appended since. An atomic because a graph
    /// record is appended under the read lock ([`Database::save_graphs`]).
    appended: std::sync::atomic::AtomicU64,
    /// Where the load found the file durable to ([`survey`]): handed to the
    /// sink it is given ([`Self::set_sink`]), which each append's claim is
    /// made from until an fsync of its own covers more.
    loaded_durable: u64,
    /// How far the file is durable, as its sink keeps it ([`Sink::durable`]):
    /// what each append claims.
    #[cfg(not(target_arch = "wasm32"))]
    durable: Option<Arc<std::sync::atomic::AtomicU64>>,
    /// What the load cut off a torn tail, for whoever opened the file to
    /// say ([`Self::cut_on_open`]).
    cut: Option<Cut>,
    /// Whether the open's cut of a torn tail is marked: a record before it
    /// carries a sum ([`Self::marks_cut`]).
    #[cfg(feature = "std-fs")]
    marks_cut: bool,
    /// Whether the file loaded ended with a close's mark, or held no
    /// record: its last writer stopped with all it wrote durable
    /// ([`Self::stopped_clean`]).
    #[cfg(feature = "std-fs")]
    stopped_clean: bool,
    /// A server's run was noted in the file ([`Self::note_run`]): a
    /// rewrite of the file writes the note again after its image, so the
    /// file never ends at an image while the run writes it.
    #[cfg(feature = "std-fs")]
    running: bool,
    /// The history the open forked to, where the file did not stop clean
    /// ([`Self::fork_if_unclean`]).
    #[cfg(feature = "std-fs")]
    forked_open: Option<u64>,
    /// What the open that writes the file removed or kept beside it, a
    /// crash's side files, for whoever opened it to say
    /// ([`Self::swept_on_open`]): empty, and unallocated, where nothing was
    /// left.
    #[cfg(feature = "std-fs")]
    swept: Vec<crate::fs::Swept>,
    /// When a graph is due a record of its own: [`GRAPH_SAVE_CHANGES`] and
    /// [`GRAPH_SAVE_GROWTH`] unless [`Database::set_graph_saves`] says.
    graph_saves: (u64, u64),
    /// The tombstones a graph holds at least before it is worn
    /// (`VectorIndex::worn`): [`GRAPH_WORN_FLOOR`] unless
    /// [`Database::set_worn_floor`] says.
    worn_floor: usize,
    /// Where the records appended since the file was read or rewritten hold
    /// each collection's frames, and how many bytes they are: what
    /// [`Database::hand_over`] points the stores at, once they amount to
    /// `handover_at`.
    #[cfg(not(target_arch = "wasm32"))]
    landed: Vec<handover::Landed>,
    #[cfg(not(target_arch = "wasm32"))]
    landed_bytes: u64,
    /// The writes the noted records hold, for [`handover::HANDOVER_DOCS`].
    #[cfg(not(target_arch = "wasm32"))]
    landed_writes: u64,
    #[cfg(not(target_arch = "wasm32"))]
    handover_at: u64,
    /// When an open block spills ([`SPILL_AT`] unless set).
    #[cfg(not(target_arch = "wasm32"))]
    spill_at: u64,
    /// Whether a rewrite beside the database is writing its side file: one
    /// at a time, since the file has one name. Only where a file is mapped,
    /// the one place a rewrite writes beside it.
    #[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
    beside: std::sync::atomic::AtomicBool,
    /// The time a read of a collection whose rows expire is answered at
    /// ([`Self::set_clock`]); the system's clock when `None`. The browser
    /// module has no clock and sets it before each statement, as it is
    /// handed every time; a test pins it.
    clock: Option<i64>,
    /// What the last compact left in the file besides the documents --
    /// schemas, counters, graphs -- which the next would write again
    /// ([`Self::garbage`]).
    #[cfg(not(target_arch = "wasm32"))]
    kept: u64,
    /// The compacts that rewrote the file since the open.
    #[cfg(not(target_arch = "wasm32"))]
    compactions: u64,
    /// How long the last compact held the write lock to put its file in
    /// place: what every read and write waited out at most.
    #[cfg(not(target_arch = "wasm32"))]
    swap_held: std::time::Duration,
    /// The rows a read reads at least to be pinned ([`Self::pin`]), and
    /// the bytes this database's pins may hold together, beside what they
    /// hold now: [`pinned::PIN_AT`] and [`pinned::PIN_BUDGET`] unless set.
    #[cfg(not(target_arch = "wasm32"))]
    pin_at: usize,
    #[cfg(not(target_arch = "wasm32"))]
    pin_budget: usize,
    #[cfg(not(target_arch = "wasm32"))]
    pins: Arc<std::sync::atomic::AtomicUsize>,
    /// Every read pinned, one an index answers too: a test's, to see a
    /// pinned read reach for an index ([`Self::set_pin_strays`]).
    #[cfg(not(target_arch = "wasm32"))]
    pin_strays: bool,
    /// The documents of a block's `put`s, built and encoded before the
    /// write lock ([`Self::prepare`]), while the block runs; and which of
    /// its statements is running, for its `put` to take its own.
    #[cfg(not(target_arch = "wasm32"))]
    preparation: Prepared,
    #[cfg(not(target_arch = "wasm32"))]
    ready_at: Option<usize>,
    /// Whether [`Self::execute_prepared`] or [`Self::execute_ready`] has
    /// just handed the preparation over: one found otherwise is one a panic
    /// left half way, and let go of ([`Self::disarm`]).
    #[cfg(not(target_arch = "wasm32"))]
    armed: bool,
    /// Whether the caller writes the sink's buffer once it has let go of
    /// the database ([`Self::write_behind`]): a handover then waits for the
    /// next block's start, where it finds the records in the file.
    #[cfg(not(target_arch = "wasm32"))]
    behind: bool,
    /// The named statements the database holds, in a cell of their own:
    /// a definition or a drop makes a new table, never changes one a reader
    /// holds ([`Self::statements`]).
    statements: Arc<Statements>,
    /// Each scheduled statement's last mark that landed, by name, beside
    /// the table rather than in it ([`Self::last_mark`]): a slot's mark is
    /// read under the lock alone, and in the table it made a new one, each
    /// statement copied, a slot a tenant. One naming a definition replaced
    /// or dropped since marks nothing. A build running no schedule keeps
    /// each mark's bytes on its statement's entry instead (`Stored::last`).
    #[cfg(feature = "statements")]
    marks: Vec<(String, SlotMark)>,
    /// Whether a schema change that breaks a named statement marks it
    /// broken rather than being refused: a writer that cannot refuse
    /// ([`Self::internally`]).
    #[cfg_attr(not(feature = "statements"), allow(dead_code))]
    internal: bool,
    /// Whether a write wakes no statement bound to it: a writer whose
    /// derived rows are made elsewhere, or not at all -- a mirror, a load,
    /// a migration, the sync's apply ([`Self::unbound`]) -- and a
    /// binding's own runs, whose writes wake nothing (depth one). Asked
    /// only where a collection is bound: the byte comes first.
    unbound: bool,
    /// The rows the statement running woke, each with its pair and the
    /// bindings it passed, run by [`Self::run_one`] as the statement ends,
    /// and the binding that refused the last write refused by one
    /// (`engine/bound.rs`). Boxed: a word of the database's where it was
    /// 120 bytes, which moved the fields after it, and the writes by id
    /// of a collection no statement is bound to with them (*What a
    /// binding costs a write*, named-statements.md).
    #[cfg(feature = "statements")]
    woken: Box<bound::Woken>,
    /// Whether the statement ending has a binding's work to settle: it
    /// asked a binding's conditions (`bind` held some), or the statement
    /// before it was refused by one ([`Self::woken`]). Set on the bound
    /// path alone, and the one look [`Self::run_one`] pays for bindings
    /// as a statement ends, a flag beside the database's others.
    #[cfg(feature = "statements")]
    bound_due: bool,
    /// `--call-max-rows` ([`Self::set_call_max_rows`]): while a call runs,
    /// the rows left are its thread's (`call::LEFT`), and until a call's
    /// or a scoped request's budget was ever taken in the process, a
    /// statement asks nothing more of them (`call::ARMED`).
    #[cfg(feature = "statements")]
    call_max_rows: usize,
    /// The marks of slots whose runs wrote nothing, by statement, each
    /// landing as the last record of the next block that lands
    /// ([`Self::mark_slot`], `engine/due.rs`): the schedules' table in
    /// memory beside the statements'. A word of the database's, `None`
    /// while none waits, so a commit asks a word it holds in its line and
    /// follows no pointer (*What a schedule costs*, named-statements.md).
    #[cfg(feature = "statements")]
    #[allow(clippy::box_collection)]
    pending: Option<Box<Vec<(String, SlotMark)>>>,
    /// Whether a scheduled statement may be defined: set where a server's
    /// scheduler runs this database's ([`Self::allow_schedules`]), so no
    /// schedule is defined where nothing runs it.
    #[cfg(feature = "statements")]
    scheduling: bool,
    /// Whether a webhook consumer may be defined: a file's server's or a
    /// tenant node's, whose routes take its events, and a test's
    /// ([`Self::allow_hooks`]), so no
    /// hook is stored that no sender reaches.
    #[cfg(feature = "statements")]
    hooking: bool,
    /// Whether this server -- or this tenant on its node -- holds a secret
    /// for a hook: what the listings' `armed` says of a webhook consumer
    /// ([`Self::arm_hooks`]). The server's to answer, its hooks file's or
    /// the node's sets, never the file's; `None` where none is told, every
    /// hook unarmed -- the shell's, the native library's, which take no
    /// event.
    #[cfg(feature = "statements")]
    hooks_armed: Option<hooked::ArmedHooks>,
    /// What is told how many schedules the table holds -- a definition, an
    /// image adopted, a replica's apply, a promotion -- the scheduler it
    /// wakes or the server's word on those it runs none of, asked at a
    /// schema change and a promotion alone; and asked before a scheduled
    /// definition writes anything ([`Self::on_schedules`]).
    #[cfg(feature = "statements")]
    on_schedules: Option<SchedulesHook>,
    /// The due slots the scheduler running this database's statements
    /// holds back -- the quota, a lapsed lease, a storage error -- as it
    /// told them, for the listings' `held` ([`Self::set_held_slots`]): the
    /// scheduler's memory, never the file's. A word, `None` while none is
    /// held, as [`Self::pending`] is.
    #[cfg(feature = "statements")]
    #[allow(clippy::box_collection)]
    held_slots: Option<Box<Vec<(String, due::HeldSlot)>>>,
}

/// What a scheduler watching a database is told of its schedules
/// ([`Database::on_schedules`]): `Some(n)` the schedules its table holds,
/// `None` before a scheduled definition writes anything.
#[cfg(feature = "statements")]
pub type SchedulesHook = Arc<dyn Fn(Option<usize>) -> Result<()> + Send + Sync>;

/// A server appends a graph to its file's tail ([`Database::save_graphs`])
/// once this many of its nodes changed since it last reached the file --
/// added, retired or linked, and every one of them linked again at the open
/// after a crash --
pub const GRAPH_SAVE_CHANGES: u64 = 10_000;

/// -- and the file has grown by this many times the record since: the
/// graph a record holds is the whole of it, so a record every few thousand
/// writes, which a bound on the linking alone would ask of a big graph,
/// would write the graph over and over for a little of it.
pub const GRAPH_SAVE_GROWTH: u64 = 3;

/// A graph is worn -- rebuilt beside the database without its tombstones
/// (`Database::rebuild_worn`) -- once they outnumber its live nodes and
/// number this many at least. The ratio bounds what a rebuild costs: it
/// links each live node once, and each tombstone it drops was left by a
/// write that linked a node of its own, so the rebuilds link no more than
/// the writes did -- and the graph holds at most twice the nodes it reads,
/// its heap and its record with it. The floor is [`GRAPH_SAVE_CHANGES`]:
/// what a rebuild costs whatever the graph's size -- its holds of the lock,
/// a log line, and the graph's record written again, which a server
/// writes every 10 000 changes -- is paid once in as many tombstones as a
/// record waits for, and the rebuilt graph's record is due at once, never
/// the one before it restored, tombstones and all, by an open after a
/// crash. Below it a small graph keeps up to that many: 2.3 MB of heap at
/// 16 dimensions, 32 MB at 768.
pub const GRAPH_WORN_FLOOR: usize = GRAPH_SAVE_CHANGES as usize;

/// What a node takes in a graph record, before one was written: measured
/// at 100 000 x 768, m 16.
const GRAPH_NODE_BYTES: u64 = 72;

/// A mapped database hands the documents written since its file was opened
/// over to the file once they amount to this many bytes
/// ([`Database::hand_over`]): what its segments hold at the most, beside
/// the block being written. A handover holds the write lock for as long as
/// its documents take, 1 ms for 16 MB of 768-dim ones and 2 ms of 128-dim
/// ones, where 64 MB held it 3.9 and 8.5 ms: the same work in shorter
/// pauses, and a quarter of the memory.
pub const HANDOVER_AT: u64 = 16 << 20;

/// A mapped database's open block spills the frames it holds into the file
/// once they amount to this many bytes (`Database::spill`): a block held
/// every document it wrote twice until it landed, once in its record and
/// once in the stores, and 250 000 768-dim rows in one COPY peaked 1 569 MB
/// over what they left.
pub const SPILL_AT: u64 = 16 << 20;

impl Default for Database {
    fn default() -> Self {
        Self::new()
    }
}

impl Database {
    pub fn new() -> Database {
        Database {
            collections: Names::default(),
            order: Vec::new(),
            next_coll_id: 1,
            registry: Registry::with_builtins(),
            sink: Mutex::new(Box::new(NullSink)),
            dirty: false,
            failed: None,
            landing: false,
            changes: ChangeLog::default(),
            watcher: None,
            #[cfg(not(target_arch = "wasm32"))]
            fence: None,
            #[cfg(not(target_arch = "wasm32"))]
            limit: None,
            block: None,
            spare: Block::default(),
            history: History::default(),
            #[cfg(not(target_arch = "wasm32"))]
            mapped: false,
            #[cfg(not(target_arch = "wasm32"))]
            surveyed: None,
            tails: Mutex::default(),
            watched: std::sync::atomic::AtomicBool::new(false),
            adoptions: 0,
            defer_links: false,
            appended: std::sync::atomic::AtomicU64::new(0),
            loaded_durable: 0,
            #[cfg(not(target_arch = "wasm32"))]
            durable: None,
            cut: None,
            #[cfg(feature = "std-fs")]
            marks_cut: false,
            #[cfg(feature = "std-fs")]
            stopped_clean: true,
            #[cfg(feature = "std-fs")]
            running: false,
            #[cfg(feature = "std-fs")]
            forked_open: None,
            #[cfg(feature = "std-fs")]
            swept: Vec::new(),
            graph_saves: (GRAPH_SAVE_CHANGES, GRAPH_SAVE_GROWTH),
            worn_floor: GRAPH_WORN_FLOOR,
            statements: Arc::default(),
            #[cfg(feature = "statements")]
            marks: Vec::new(),
            internal: false,
            unbound: false,
            #[cfg(feature = "statements")]
            woken: Box::default(),
            #[cfg(feature = "statements")]
            bound_due: false,
            #[cfg(feature = "statements")]
            #[cfg(feature = "statements")]
            call_max_rows: crate::named::CALL_MAX_ROWS,
            #[cfg(feature = "statements")]
            pending: None,
            #[cfg(feature = "statements")]
            scheduling: false,
            #[cfg(feature = "statements")]
            hooking: false,
            #[cfg(feature = "statements")]
            hooks_armed: None,
            #[cfg(feature = "statements")]
            on_schedules: None,
            #[cfg(feature = "statements")]
            held_slots: None,
            #[cfg(not(target_arch = "wasm32"))]
            landed: Vec::new(),
            #[cfg(not(target_arch = "wasm32"))]
            landed_bytes: 0,
            #[cfg(not(target_arch = "wasm32"))]
            landed_writes: 0,
            #[cfg(not(target_arch = "wasm32"))]
            handover_at: HANDOVER_AT,
            #[cfg(not(target_arch = "wasm32"))]
            spill_at: SPILL_AT,
            #[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
            beside: std::sync::atomic::AtomicBool::new(false),
            clock: None,
            #[cfg(not(target_arch = "wasm32"))]
            kept: 0,
            #[cfg(not(target_arch = "wasm32"))]
            compactions: 0,
            #[cfg(not(target_arch = "wasm32"))]
            swap_held: std::time::Duration::ZERO,
            #[cfg(not(target_arch = "wasm32"))]
            pin_at: pinned::PIN_AT,
            #[cfg(not(target_arch = "wasm32"))]
            pin_budget: pinned::PIN_BUDGET,
            #[cfg(not(target_arch = "wasm32"))]
            pins: Arc::default(),
            #[cfg(not(target_arch = "wasm32"))]
            pin_strays: false,
            #[cfg(not(target_arch = "wasm32"))]
            preparation: Prepared::default(),
            #[cfg(not(target_arch = "wasm32"))]
            ready_at: None,
            #[cfg(not(target_arch = "wasm32"))]
            armed: false,
            #[cfg(not(target_arch = "wasm32"))]
            behind: false,
        }
    }

    /// Answers a read of a collection whose rows expire (`@ttl`) as at
    /// `now`, in milliseconds since the epoch; `None` goes back to the
    /// system's clock. `wasm32-unknown-unknown` has none, so the browser
    /// module sets it before each statement, from `Date.now()`.
    pub fn set_clock(&mut self, now: Option<i64>) {
        self.clock = now;
    }

    /// The time a read is answered at.
    fn now(&self) -> Result<i64> {
        match self.clock {
            Some(t) => Ok(t),
            None => crate::time::now_ms(),
        }
    }

    pub fn with_sink(sink: Box<dyn Sink>) -> Database {
        let mut db = Database::new();
        #[cfg(not(target_arch = "wasm32"))]
        {
            db.durable = sink.durable();
        }
        db.sink = Mutex::new(sink);
        db
    }

    /// Sends every later write to `sink`. What was written before is not
    /// in it: the caller starts it from a [`Self::snapshot`].
    pub fn set_sink(&mut self, mut sink: Box<dyn Sink>) {
        sink.set_durable(self.loaded_durable);
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.durable = sink.durable();
        }
        *self.sink_mut() = sink;
    }

    /// Whether the file this database was loaded from ended with a close's
    /// mark ([`REC_SYNCED`]) -- its last writer stopped with everything it
    /// wrote durable: a server's shutdown ([`Self::close_log`]), a file's
    /// close after an fsync -- or at an image's end with nothing after it,
    /// or held no record. An open that writes a file
    /// that did not forks its history ([`Self::fork_if_unclean`]): under
    /// `--sync <ms>` or `off`, and in the moment before an fsync under
    /// `always`, a write is sent down the change streams before it is
    /// durable, and a power loss that took it leaves the server numbering
    /// its next writes with the changes the streams already had. What the
    /// load found, the open's fork after it: true for a database no file
    /// was loaded into.
    #[cfg(feature = "std-fs")]
    pub fn stopped_clean(&self) -> bool {
        self.stopped_clean
    }

    /// The fork of a file that did not stop clean ([`Self::stopped_clean`]),
    /// made by every open that writes the file before anything it writes:
    /// its history record, the history forked at the change the file came
    /// back at, for the open to put on disk -- inside the cut of a torn
    /// tail, after the cut's mark, or appended and fsynced -- before it
    /// hands the database over. Whoever opens it: a tool, or a start that
    /// cuts the tail and stops before it serves, ending the file with a
    /// close's mark otherwise read as a clean stop, and the server after it
    /// kept a history whose changes its streams were sent past; and where
    /// the file came back, not after a tool's writes, which numbered changes
    /// a stream may have had. A following file -- a replica's -- forks not:
    /// its primary sends it again what it lost, as it was. `None` where the
    /// file stopped clean.
    #[cfg(feature = "std-fs")]
    pub(crate) fn fork_if_unclean(&mut self) -> Option<Vec<u8>> {
        #[cfg(test)]
        if NO_OPEN_FORK.with(|n| n.get()) {
            return None;
        }
        if self.stopped_clean || self.history.following {
            return None;
        }
        let fresh = crate::history::fresh_id();
        #[cfg(test)]
        let fresh = OPEN_FORK_ID.with(|f| f.get()).unwrap_or(fresh);
        let id = self.history.fork_id(fresh);
        self.history = self.history.forked(id, self.changes.seq());
        self.forked_open = Some(id);
        Some(self.history.record())
    }

    /// The history the open forked to where the file did not stop clean
    /// ([`Self::fork_if_unclean`]), or `None`.
    #[cfg(feature = "std-fs")]
    pub fn forked_on_open(&self) -> Option<u64> {
        self.forked_open
    }

    /// The history the file was loaded with, before the open's fork
    /// ([`Self::forked_on_open`]): what a role read off the file goes by --
    /// a copy made to follow takes its primary's lineage as the file had
    /// it, not a fork no primary holds, which would cost it a whole image.
    #[cfg(feature = "std-fs")]
    pub fn history_found(&self) -> History {
        let mut h = self.history.clone();
        if self.forked_open.is_some() {
            h.lineage.pop();
        }
        h
    }

    /// What the open cut off the end of the file: a torn tail -- a record
    /// a crash cut short, or failing its sum with nothing after it claiming
    /// the file durable past it -- past the point the file was durable to,
    /// by what its records say. For the server to say.
    pub fn cut_on_open(&self) -> Option<&Cut> {
        self.cut.as_ref()
    }

    /// What the open that writes the file found beside it as it opened
    /// it: the side files a process writing it left as it ended
    /// ([`crate::fs::LEFT_BESIDE`]), each with the bytes it held, removed,
    /// or kept for a lock file beside it ([`crate::fs::Swept::kept`]). For
    /// its opener to say ([`crate::fs::Swept::said`]), as
    /// [`Self::cut_on_open`].
    #[cfg(feature = "std-fs")]
    pub fn swept_on_open(&self) -> &[crate::fs::Swept] {
        &self.swept
    }

    /// What the open removed or kept beside the file
    /// ([`Self::swept_on_open`]).
    #[cfg(feature = "std-fs")]
    pub(crate) fn said_swept(&mut self, swept: Vec<crate::fs::Swept>) {
        self.swept = swept;
    }

    /// The cut an open made before it opened the file again, cut
    /// (`fs::windows::cut_and_open`): what [`Self::cut_on_open`] says.
    #[cfg(windows)]
    pub(crate) fn said_cut(&mut self, cut: Option<Cut>) {
        self.cut = cut;
    }

    /// The fork an open made before a cut it handed to another open
    /// (`fs::windows::cut_and_open`), which reads it in the file.
    #[cfg(all(windows, target_pointer_width = "64", feature = "std-fs"))]
    pub(crate) fn said_forked(&mut self, id: Option<u64>) {
        self.forked_open = id;
    }

    /// Whether the open that cuts the file where the load stopped marks the
    /// cut (`fs::FileSink::cut`): where a record the load kept carries a
    /// sum, and so the file one no version before checksums reads. In a
    /// file of no sums no claim decides what an open reads, and a mark
    /// would be the first record such a version refuses.
    #[cfg(feature = "std-fs")]
    pub(crate) fn marks_cut(&self) -> bool {
        self.marks_cut
    }

    /// The file cut where the load stopped, and marked where
    /// [`Self::marks_cut`] says: it ends at `end`, where the next record
    /// goes, every byte before it durable.
    #[cfg(feature = "std-fs")]
    pub(crate) fn cut_to(&mut self, end: u64) {
        *self.appended.get_mut() = end;
        self.loaded_durable = end;
    }

    /// Exclusive access to the sink. No lock is taken, since it is `&mut self`.
    fn sink_mut(&mut self) -> &mut Box<dyn Sink> {
        self.sink.get_mut().unwrap_or_else(|e| e.into_inner())
    }

    /// The claim of a record appended at `at` ([`claim_of`]), by how far
    /// the sink keeps the file durable. Native only: a page's sink knows of
    /// no fsync, and its records claim nothing.
    #[cfg(not(target_arch = "wasm32"))]
    fn claim(&self, at: u64) -> u32 {
        let durable = self
            .durable
            .as_ref()
            .map_or(0, |d| d.load(std::sync::atomic::Ordering::Acquire));
        claim_of(at, durable)
    }

    // -------------------------------------------------------------- changes

    /// The current value of the change counter. This is a subscriber's cursor.
    pub fn change_seq(&self) -> u64 {
        self.changes.seq()
    }

    /// The smallest cursor that can still be caught up incrementally. A
    /// subscriber behind this has to be reseeded.
    pub fn change_horizon(&self) -> u64 {
        self.changes.horizon()
    }

    /// The change ring held back to the change the database stands at,
    /// past its capacity, for as long as the hold lives
    /// ([`crate::changes::ChangeLog::hold`]): a stream's seed, read pinned
    /// beside the writers, goes on from that change.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn hold_changes(&self) -> crate::changes::Hold {
        self.changes.hold()
    }

    /// Entry count of the ring buffer: it decides how far behind a
    /// subscriber may fall.
    pub fn set_change_capacity(&mut self, n: usize) {
        self.changes.set_capacity(n);
    }

    pub fn change_capacity(&self) -> usize {
        self.changes.capacity()
    }

    /// Sets the party to wake after writes.
    pub fn set_watcher(&mut self, w: Arc<dyn Watcher>) {
        self.watcher = Some(w);
    }

    /// Marks a write on the feed, and for any maintenance running beside
    /// the database on that collection.
    fn note(&mut self, cid: u32, id: DocId) {
        // In a block, once it lands: a subscriber or a maintenance sees the
        // block whole, and one that does not land moves nothing.
        if let Some(b) = &mut self.block {
            b.notes.push((cid, id));
            return;
        }
        self.changes.record(cid, id);
        if *self.watched.get_mut() {
            self.note_watched(cid, id);
        }
    }

    /// Out of line: a browser never runs a maintenance, and inlined into
    /// every write this was half a kilobyte of its module.
    #[cold]
    #[inline(never)]
    fn note_watched(&mut self, cid: u32, id: DocId) {
        self.tails
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .note(cid, id);
    }

    /// Names of the collections that changed since `since`.
    ///
    /// For live queries in the browser: collection granularity is enough to
    /// pick which query has to be re-run. `None` means the cursor fell
    /// behind the horizon, or a collection written since has been dropped:
    /// everything must be re-run.
    ///
    /// Exact otherwise, blocks included: a block's writes reach the ring as
    /// it lands (`note`), so one put back -- a rollback, a failed statement
    /// in a text of several -- names nothing, and a read inside an open
    /// block sees none of its writes here yet.
    pub fn changed_collections_since(&self, since: u64) -> Option<Vec<String>> {
        let cids = self.changes.changed_collections(since)?;
        let mut out = Vec::new();
        for name in &self.order {
            if cids.contains(&self.collections[name].id) {
                out.push(name.clone());
            }
        }
        // A dropped collection has no name left to give, and was left out
        // above: a query of it has to run again and be told it is gone. So
        // a drop answers "everything", re-running queries that read other
        // collections for nothing -- harmless, and drops are rare -- where a
        // name kept for every collection ever dropped would be kept for good.
        (out.len() == cids.len()).then_some(out)
    }

    /// Returns the changes after a cursor, **as the rows stand right now**.
    ///
    /// `filter` is a *shape* definition: the subscriber follows a subset of
    /// the collection rather than all of it. For every changed id a single
    /// question is asked -- "does it exist now and does it match the
    /// filter?" -- and the answer lands in `puts` or in `dels`. A row that
    /// *leaves* the shape therefore shows up as a deletion by itself; no
    /// separate "left" event and no old image have to be kept.
    ///
    /// There is a deliberate looseness: if a document that never matched the
    /// filter changes, the subscriber sees its id as a deletion. Deleting a
    /// row that is not there locally is harmless, but **the shape is not a
    /// security boundary**: the information that ids outside the shape
    /// *changed* leaks. Hiding rows needs a separate endpoint (or
    /// `--http-read-only` + a token).
    pub fn changes_since(
        &self,
        collection: &str,
        since: u64,
        filter: Option<&Expr>,
        project: Option<&[String]>,
        params: &[Value],
    ) -> Result<Changes> {
        let c = self.collection(collection)?;
        let ids = match self.changes.since(since, c.id) {
            Since::Reseed => return Ok(Changes::Reseed),
            Since::Ids(ids) => ids,
        };
        let columns = changed_columns(c, project)?;
        let ctx = EvalCtx {
            params,
            registry: &self.registry,
            clock: self.clock,
        };
        // A row past its time is gone for the subscriber as for any read:
        // one that changed and expired is a deletion, and the sweep's
        // delete of it later is one it was already told of. Asked first,
        // as a query asks it (`answer_filter`): no term of the shape runs
        // over an expired row.
        let alive = self.alive(collection)?;
        let shape;
        let filter = match (filter, alive) {
            (f, None) => f,
            (Some(f), Some(a)) => {
                shape = Expr::And(Box::new(a), Box::new(f.clone()));
                Some(&shape)
            }
            (None, Some(a)) => {
                shape = a;
                Some(&shape)
            }
        };
        changed_rows(
            c,
            ids,
            self.changes.seq(),
            columns,
            &mut |id| match filter {
                Some(f) => {
                    let mut row = StoreRow::<HELD> {
                        store: &c.store,
                        schema: &c.schema,
                        id,
                    };
                    Ok(truthy(&eval(f, &mut row, &ctx)?))
                }
                None => Ok(true),
            },
        )
    }

    /// The ids of `collection` written after `since` and the change they
    /// reach -- `None` where the ring no longer reaches back to it, a
    /// reseed -- for [`Self::changes_held`] to judge: on this database, or
    /// on a pin of it taken under the same lock ([`Self::pin`]), where a
    /// stream's look reads what its inner `get`s answer beside the
    /// writers (fennec-http's `sse::look`).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn written_after(&self, collection: &str, since: u64) -> Result<Option<Written>> {
        let c = self.collection(collection)?;
        Ok(match self.changes.since(since, c.id) {
            Since::Reseed => None,
            Since::Ids(ids) => Some(Written {
                ids,
                seq: self.changes.seq(),
            }),
        })
    }

    /// [`Self::changes_since`] of the ids `written` names, a stream's
    /// filter bound to the collection once a look ([`Filter`]) rather than
    /// evaluated a row at a time: an `in` list an inner `get` answered,
    /// 100 000 titles, took 2.4 s over 1 000 changed rows compared a value
    /// at a time and is a lookup a row bound ([`Test::InSet`]). `lists`,
    /// where the filter holds a long one ([`Lists::of`]), keeps its
    /// values and its set from one look to the next, so a look binds them
    /// once rather than copying and hashing every value at each write. A
    /// server's alone, as its streams are.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn changes_held(
        &self,
        collection: &str,
        written: Written,
        filter: Option<&Expr>,
        project: Option<&[String]>,
        lists: Option<&mut Lists>,
    ) -> Result<Changes> {
        let c = self.collection(collection)?;
        let columns = changed_columns(c, project)?;
        let ctx = EvalCtx {
            params: &[],
            registry: &self.registry,
            clock: self.clock,
        };
        // Asked apart: ANDed into a copy of the filter, as `changes_since`
        // does, a list of 100 000 would be copied at every look.
        let alive = self.alive(collection)?;
        let mut lists = lists.map(|l| l.at(&c.schema));
        let mut taking = Taking::default();
        if let Some(held) = &mut lists {
            taking.held = std::mem::take(*held);
            taking.held.reverse();
        }
        let test = filter.map(|f| Filter::taking(c, f, &ctx, Some(&mut taking)));
        let changes = changed_rows(c, written.ids, written.seq, columns, &mut |id| {
            // One comparison, evaluated: a second bound filter was a
            // second copy of the bound test's code. First, as a query asks
            // it (`answer_filter`): no term of the shape runs over an
            // expired row.
            if let Some(a) = &alive {
                let mut row = StoreRow::<HELD> {
                    store: &c.store,
                    schema: &c.schema,
                    id,
                };
                if !truthy(&eval(a, &mut row, &ctx)?) {
                    return Ok(false);
                }
            }
            match &test {
                Some(t) => t.matches(id, &ctx),
                None => Ok(true),
            }
        });
        if let (Some(held), Some(t)) = (lists, test) {
            *held = t.into_held(&taking.bound);
        }
        changes
    }

    /// `filter`, a stream's shape, with each `in (get ...)` in it answered
    /// as the `in` list it is now -- the inner `get` run as [`Self::query`]
    /// runs a statement's ([`Self::answered`]), held to the same bound and
    /// depth -- for a look's test of each changed row
    /// ([`Self::changes_held`]), which `eval` refuses an inner `get` in.
    /// The stream answers it again where the inner `get`s' collections
    /// were written (fennec-http's `sse::Reach`), under the lock its
    /// changes are read under or on a pin taken under it
    /// ([`Pinned::answer_subqueries`]), so the lists and the rows are one
    /// moment. A server's alone: the browser module answers a live query
    /// by running it.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn answer_subqueries(&self, filter: &mut Expr) -> Result<()> {
        filter.each_subquery_mut(&mut |e| self.answer_subquery(e, &[], 0))
    }

    pub fn registry(&self) -> &Registry {
        &self.registry
    }
    pub fn registry_mut(&mut self) -> &mut Registry {
        &mut self.registry
    }

    pub fn install_plugin(&mut self, p: &dyn Plugin) -> Result<()> {
        self.registry.install(p)
    }

    pub fn collection(&self, name: &str) -> Result<&Collection> {
        self.collections
            .get(name)
            .ok_or_else(|| Error::NotFound(format!("collection `{name}`")))
    }

    pub fn collection_names(&self) -> Vec<String> {
        self.order.clone()
    }

    /// The hash, text, ordered, sparse, point and composite indexes nothing
    /// has built since the open, as `(collection, field, kind)` in
    /// collection order -- those `only` names when it names any: a
    /// collection (`products`) or one of its fields
    /// (`products.description`). A field keeping two is listed twice, once
    /// a kind. What [`Self::warm_index`] builds one at a time.
    pub fn unbuilt_indexes(&self, only: &[String]) -> Vec<(String, String, DerivedKind)> {
        let mut out = Vec::new();
        for name in &self.order {
            let Some(c) = self.collections.get(name) else {
                continue;
            };
            for (field, kind) in c.unbuilt() {
                let named = only.is_empty()
                    || only.iter().any(|o| match o.split_once('.') {
                        Some((col, f)) => col == name && f == field,
                        None => o == name,
                    });
                if named {
                    out.push((name.clone(), field, kind));
                }
            }
        }
        out
    }

    /// Builds the `kind` index on `collection.field`, as the first read of
    /// it would: under the read lock a server holds, so reads go on beside
    /// it and a reader that needs it waits for this build rather than
    /// starting its own. One index a call, so a field with two is two
    /// holds of the lock (CLAUDE.md, `--warm`). A collection or field gone
    /// since it was listed is passed over.
    pub fn warm_index(&self, collection: &str, field: &str, kind: DerivedKind) -> Result<()> {
        match self.collections.get(collection) {
            Some(c) => c.warm(field, kind),
            None => Ok(()),
        }
    }

    /// Every derived index `only` names ([`Self::unbuilt_indexes`]) built
    /// now, in turn: what a process that holds the database itself calls
    /// after the open, on a thread of its own, so the first `match` does
    /// not pay for its index. Answers how many it built.
    pub fn warm(&self, only: &[String]) -> Result<usize> {
        let todo = self.unbuilt_indexes(only);
        for (c, f, kind) in &todo {
            self.warm_index(c, f, *kind)?;
        }
        Ok(todo.len())
    }

    pub fn stats(&self) -> Vec<CollectionStats> {
        self.order
            .iter()
            .filter_map(|n| self.collections.get(n))
            .map(|c| c.stats())
            .collect()
    }

    /// In-memory data footprint (bytes): segment bytes, offset indexes,
    /// vector arenas and graph links, and the text, sparse, hash and ordered
    /// indexes. Read from counters the indexes keep as they change, so the
    /// cost is proportional to the number of collections -- `--max-memory`
    /// asks before every write that grows the data.
    ///
    /// **This is not RSS.** Left out: the allocator's leftovers, session
    /// buffers, upper-level neighbour allocations (~3% of l0) and temporary
    /// peaks -- opening is ~2x the file, `checkpoint`/`compact` ~3x. It is a
    /// scale, not a ceiling; use it with headroom on top.
    pub fn memory_bytes(&self) -> usize {
        self.collections
            .values()
            .map(|c| {
                c.store.heap_bytes()
                    + c.store.index_bytes()
                    + c.vectors
                        .values()
                        .map(|ix| ix.arena_bytes() + ix.graph_bytes())
                        .sum::<usize>()
                    + c.hashes
                        .values()
                        .filter_map(Derived::built)
                        .map(HashIndex::memory_bytes)
                        .sum::<usize>()
                    + c.texts
                        .values()
                        .filter_map(Derived::built)
                        .map(|ix| ix.memory_bytes())
                        .sum::<usize>()
                    + c.sorted
                        .iter()
                        .filter_map(|(_, ix)| ix.built())
                        .map(|ix| ix.memory_bytes())
                        .sum::<usize>()
                    + c.sparse
                        .iter()
                        .filter_map(|(_, ix)| ix.built())
                        .map(|ix| ix.memory_bytes())
                        .sum::<usize>()
                    + c.geo
                        .iter()
                        .filter_map(|(_, ix)| ix.built())
                        .map(|ix| ix.memory_bytes())
                        .sum::<usize>()
                    + c.composites
                        .iter()
                        .filter_map(|(_, ix)| ix.built())
                        .map(|ix| ix.memory_bytes())
                        .sum::<usize>()
            })
            .sum::<usize>()
            + self.noted_bytes()
            + self.block.as_ref().map_or(0, Block::bytes)
    }

    /// What the notes of where the records since the open went take
    /// ([`Self::hand_over`]); none in the browser, which keeps none.
    fn noted_bytes(&self) -> usize {
        #[cfg(not(target_arch = "wasm32"))]
        return self.landed_bytes_held();
        #[cfg(target_arch = "wasm32")]
        0
    }

    // ---------------------------------------------------------- persistence

    /// Byte image of the whole database. Used to write to IndexedDB/OPFS in
    /// the browser and to a file on native.
    pub fn snapshot(&self) -> Vec<u8> {
        let mut out = Vec::new();
        // A buffer takes every write, so there is nothing to handle -- and
        // `expect` here pulled the error's `Debug` into the browser module,
        // 1.3 KB for a message nobody can reach.
        let _ = self.snapshot_into(&mut out);
        out
    }

    /// [`Self::snapshot`] written into `out` as it is produced: the records
    /// of a collection go straight through, so the image is never a second
    /// copy of the data (`Sink::rewrite_with`). The live records alone: the
    /// image is what a page persists, a replica or a moved tenant is sent
    /// and an archive keeps, and written with the versions every update
    /// left behind it grew with them -- a page's image by every write since
    /// the page was first opened. A server sends it as a pin takes it
    /// ([`Self::pin_image`]), written out with no lock held.
    pub fn snapshot_into(&self, out: &mut dyn ImageOut) -> Result<()> {
        self.image_into(out, &self.order, &mut Vec::new())
    }

    /// [`Self::snapshot_into`], leaving out the dead records of the named
    /// collections: what `compact` writes. Where each collection's data
    /// record starts is put in `placed`, which is all [`Self::repoint`]
    /// needs to point the stores at the new file.
    fn image_into(
        &self,
        out: &mut dyn ImageOut,
        compacting: &[String],
        #[cfg_attr(target_arch = "wasm32", allow(unused_variables, clippy::ptr_arg))]
        placed: &mut Vec<(u32, u64)>,
    ) -> Result<()> {
        // Counter header: a placeholder now, the body's length once it is
        // written -- fixed width, so it is patched where it stands.
        let head_at = MAGIC.len() as u64;
        out.write(&image_head(self.changes.seq()))?;
        let body_at = out.at();

        if self.history.following || !self.history.lineage.is_empty() {
            #[cfg(target_arch = "wasm32")]
            out.write(&self.history.record())?;
            // The bytes `History::record` makes, framed as every record of
            // the image is: a plain one where the out is plain.
            #[cfg(not(target_arch = "wasm32"))]
            put_record(out, REC_HISTORY, 0, &self.history.encode())?;
        }

        for name in &self.order {
            let c = &self.collections[name];
            put_record(out, REC_CREATE, c.id, &c.schema.encode())?;

            let compact = compacting.iter().any(|n| n == name);
            let bytes = match compact {
                true => c.store.live_len(),
                false => c.store.image_len(),
            };
            // The counter comes right after the schema: the collection has to
            // exist, and its data can only carry the counter forward. Behind
            // it, the index of the data record's frames an open takes rather
            // than walking them; the browser's module keeps no writer of it.
            let mut counter = Vec::with_capacity(9);
            put_uvarint(&mut counter, c.store.next_id());
            #[cfg(not(target_arch = "wasm32"))]
            if bytes > 0 {
                c.store.image_index(compact, &mut counter);
            }
            put_record(out, REC_NEXTID, c.id, &counter)?;
            if bytes > 0 {
                let mut data = Summed::begin(out, REC_DATA, c.id, bytes)?;
                // The browser maps no file, and its module keeps no list.
                #[cfg(not(target_arch = "wasm32"))]
                placed.push((c.id, data.at()));
                match compact {
                    true => data.write_live(&c.store, bytes)?,
                    false => c.store.write_image(&mut data)?,
                }
                data.end()?;
            }

            // The graph comes *after* the data records: to look the vectors
            // up while loading, the documents must already be there.
            for (field, ix) in &c.vectors {
                if ix.is_empty() {
                    continue;
                }
                let mut payload = Vec::new();
                // In the browser module the record's room is asked of the
                // memory whole as it is made, as long as it can be: grown
                // unasked, a compact's trapped past the memory (`room.rs`).
                // With no room, or once the module is short, the image is
                // refused (`VectorIndex::serialize_graph_into`, which lets
                // go of the record).
                #[cfg(target_arch = "wasm32")]
                if room::short() {
                    return Err(room::refused());
                }
                crate::codec::encode_str(&mut payload, field);
                ix.serialize_graph_into(false, &mut payload);
                #[cfg(target_arch = "wasm32")]
                if payload.is_empty() || room::short() {
                    return Err(room::refused());
                }
                put_record(out, REC_GRAPH, c.id, &payload)?;
            }
        }
        // After the collections they read, each with its version, epoch
        // and digest: a compact keeps them as they were. A schedule's last
        // mark right after its definition, in one walk: a walk of the
        // marks after the definitions, and the closure writing each, were
        // 0.15 KB of the browser module, which writes a mark's bytes back
        // as they came.
        for st in self.statements.iter() {
            put_record(out, REC_STATEMENT, 0, &st.encode())?;
            #[cfg(feature = "statements")]
            let mark = self.mark_record(st);
            #[cfg(feature = "statements")]
            let mark = mark.as_deref();
            #[cfg(not(feature = "statements"))]
            let mark = st.last.as_deref();
            if let Some(m) = mark {
                put_record(out, REC_STATEMENT, 0, m)?;
            }
        }
        let body_len = out.at() - body_at;
        out.patch(head_at + 9, &body_len.to_le_bytes())
    }

    /// Points the stores at the file the sink has just rewritten: the same
    /// documents, in their new places. The hash, ordered, text and vector
    /// indexes stand -- nothing about the documents changed, only where
    /// their bytes are. An image this database wrote says where each
    /// collection's data record went, `placed`, and the collections named
    /// had their live records alone written; the stores then work their new
    /// places out without reading the file. One handed over from elsewhere
    /// is walked, record head by record head.
    #[cfg(not(target_arch = "wasm32"))]
    fn repoint(&mut self, placed: Option<&[(u32, u64)]>, compacted: &[String]) -> Result<()> {
        if !self.mapped {
            return Ok(());
        }
        let remapped = self.sink_mut().remapped();
        #[cfg(test)]
        let remapped = remapped.filter(|_| !unwinding::armed("remap"));
        // Not mapped -- the file's length unread, a mapping refused -- the
        // stores would read on from the old file, whose mapping they hold,
        // and the next handover read the records appended to the new one
        // at their places in the old: the database is failed instead, until
        // it is opened again.
        let Some(base) = remapped else {
            return self.storage(Err(Error::Io(
                "the rewritten file could not be mapped; open it again".into(),
            )));
        };
        // A walk of the new file that refuses leaves the stores as they
        // were, at the old file's places: failed as well.
        let r = self.repoint_at(base, placed, compacted);
        self.storage(r)
    }

    /// [`Self::repoint`] once the rewritten file is mapped, at `base`.
    #[cfg(not(target_arch = "wasm32"))]
    #[deny(clippy::arithmetic_side_effects)]
    fn repoint_at(
        &mut self,
        base: crate::store::Base,
        placed: Option<&[(u32, u64)]>,
        compacted: &[String],
    ) -> Result<()> {
        if let Some(placed) = placed {
            for (name, c) in self.collections.iter_mut() {
                match placed.iter().find(|(cid, _)| *cid == c.id) {
                    Some(&(_, at)) if compacted.contains(name) => c.store.relocate_live(&base, at),
                    Some(&(_, at)) => c.store.relocate_image(&base, at),
                    None => c.store.let_go(),
                }
            }
            return Ok(());
        }
        let keep = base.clone();
        let bytes = (*keep).as_ref();
        if bytes.len() < MAGIC.len() {
            return Err(Error::Corrupt("the rewritten file is empty".into()));
        }
        let mut by_id = ById::default();
        let mut fresh: HashMap<String, Store> = HashMap::new();
        let mut walk = Walk::new(bytes, MAGIC.len());
        while let Some(r) = walk.next()? {
            match r.kind {
                REC_CREATE => {
                    let schema = Schema::decode(r.body, &mut 0)?;
                    by_id.insert(r.cid, schema.name.clone());
                    fresh.insert(schema.name, Store::new());
                }
                REC_NEXTID => {
                    let next = get_uvarint(r.body, &mut 0)?;
                    if let Some(store) = by_id.get(&r.cid).and_then(|n| fresh.get_mut(n)) {
                        store.raise_next_id(next);
                    }
                }
                REC_DATA => {
                    if let Some(store) = by_id.get(&r.cid).and_then(|n| fresh.get_mut(n)) {
                        let (at, len) = (r.body_at as u64, r.body.len() as u64);
                        store.replay_mapped(&base, at, len, &mut |_| {})?;
                    }
                }
                _ => {}
            }
        }
        for (name, mut store) in fresh {
            if let Some(c) = self.collections.get_mut(&name) {
                store.rebuild_ids();
                store.set_dropped(&c.schema.dropped);
                c.store = store;
            }
        }
        Ok(())
    }

    /// Builds the database from a byte image, and returns how much of it
    /// that took: all of it, or the bytes before a last record cut short --
    /// what a crash in the middle of an append leaves. A file is cut back
    /// there before anything is appended to it (`fs::open`): a write
    /// appended after the torn bytes is read back as the rest of them, and
    /// the next open lost it.
    pub fn load(&mut self, bytes: &[u8]) -> Result<usize> {
        self.load_from(bytes, None)
    }

    /// The collation data the text this database holds in collated fields
    /// needs and the browser module has not been handed, a bit a chunk
    /// (collate.rs). A load with some missing is refused (`fennec_load`):
    /// its `@sorted` indexes were built comparing without it. Every write
    /// after keeps it so, checking what it writes before it writes it.
    pub fn collation_missing(&self) -> u32 {
        if !collate::PARTIAL {
            return 0;
        }
        let mut mask = 0;
        for c in self.collections.values() {
            if c.schema.fields.iter().any(|f| f.collate.is_some()) {
                for id in c.store.iter_ids() {
                    if let Ok(Some(doc)) = c.store.read(&c.schema, id) {
                        mask |= collation_missing(&c.schema, &doc);
                    }
                }
            }
        }
        mask
    }

    /// [`Self::load`] over a mapped file (`fs::open_mapped`): the documents
    /// stay in the file, read through the pages the operating system maps
    /// in, and only what is derived from them -- the offset index, the hash,
    /// ordered and text indexes, the graph -- is built in memory. In the
    /// browser the image a load was handed, kept rather than copied.
    pub fn load_mapped(&mut self, file: crate::store::Base) -> Result<usize> {
        let keep = file.clone();
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.mapped = true;
        }
        self.load_from((*keep).as_ref(), Some(&file))
    }

    /// [`Self::load_mapped`] with the survey [`surveyed`] made of the file
    /// by reading it, which the load takes in the place of its own walk of
    /// the mapping: a reader taking no lock (`fs::open_read_only`), whose
    /// mapping stops short of the bytes an open to write the file may cut.
    /// A mapped file's alone (`fs::read_looked`).
    #[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
    pub(crate) fn load_surveyed(&mut self, file: crate::store::Base, s: Survey) -> Result<usize> {
        self.surveyed = Some(s);
        let took = self.load_mapped(file);
        self.surveyed = None;
        took
    }

    /// With `base` the documents are read where they lie in it, and
    /// without it copied into segments.
    fn load_from(&mut self, bytes: &[u8], base: Option<&crate::store::Base>) -> Result<usize> {
        #[cfg_attr(target_arch = "wasm32", allow(unused_variables))]
        self.load_records(bytes, &mut |store, chunk_at, chunk, index, note| {
            let (at, len) = (chunk_at as u64, chunk.len() as u64);
            match base {
                #[cfg(not(target_arch = "wasm32"))]
                Some(b) if index.is_some_and(|ix| store.adopt_index(b, at, len, ix)) => Ok(0),
                Some(b) => store.replay_mapped(b, at, len, note),
                None => store.replay_noting(chunk, at, note),
            }
        })
    }

    /// Has the next load leave out of the graphs the vectors it would link
    /// into them -- the writes after the checkpoint, and every vector of a
    /// graph it could not restore -- for [`Self::link_pending`] to link.
    /// Until then `near` measures each of them against the query, so an
    /// answer is what the graph finds and the nearest of them together. A
    /// server opens its file this way (`fs::open_serving`) and links them
    /// beside its queries: linked first, they kept its port closed for as
    /// long as they took, 56.6 s at 100 000 x 768 never checkpointed,
    /// which opens in 0.96 s this way.
    pub fn defer_linking(&mut self) {
        self.defer_links = true;
    }

    /// Links up to `max` of the vectors a load left out of the graphs
    /// ([`Self::defer_linking`]) and returns how many are left. The caller
    /// holds the write lock for as long as `max` of them take.
    pub fn link_pending(&mut self, max: usize) -> usize {
        let mut budget = max;
        let mut left = 0;
        for name in &self.order {
            let Some(c) = self.collections.get_mut(name) else {
                continue;
            };
            let Collection {
                schema,
                store,
                vectors,
                ..
            } = c;
            for (field, ix) in vectors.iter_mut() {
                let before = ix.unlinked();
                if before > 0 && budget > 0 {
                    let pos = schema.field_pos(field);
                    let now = ix.link_pending(budget, &mut |doc, out| {
                        pos.is_some_and(|p| store.read_vector_into(doc, p, out).unwrap_or(false))
                    });
                    budget -= (before - now).min(budget);
                }
                left += ix.unlinked();
            }
        }
        left
    }

    /// Links the vectors the open block's `put`s left waiting, in each field
    /// where they number `at_least` or more: [`LINK_AT`] after a `put`, and
    /// all of them as the block lands.
    fn link_waiting(&mut self, at_least: usize) {
        let Some(b) = self.block.as_mut() else {
            return;
        };
        for (cid, field, n) in b.waiting.iter_mut() {
            if *n == 0 || *n < at_least {
                continue;
            }
            let waiting = std::mem::take(n);
            let Some(c) = self.collections.values_mut().find(|c| c.id == *cid) else {
                continue;
            };
            let Collection {
                schema,
                store,
                vectors,
                ..
            } = c;
            if let Some(ix) = vectors.get_mut(field) {
                let pos = schema.field_pos(field);
                ix.link_pending(waiting, &mut |doc, out| {
                    pos.is_some_and(|p| store.read_vector_into(doc, p, out).unwrap_or(false))
                });
            }
        }
    }

    /// Drops the nodes a block's `put`s left waiting that its undo made
    /// tombstones, from the newest back, as far as `waiting` counts them.
    fn forget_waiting(&mut self, waiting: &mut [(u32, String, usize)]) {
        for (cid, field, n) in waiting.iter_mut() {
            if *n == 0 {
                continue;
            }
            let ix = self
                .collections
                .values_mut()
                .find(|c| c.id == *cid)
                .and_then(|c| c.vectors.get_mut(field));
            *n -= ix.map_or(*n, |ix| ix.forget_waiting(*n));
        }
    }

    /// Whether [`Self::save_graphs`] would append a graph.
    pub fn graphs_due(&self) -> bool {
        let appended = self.appended.load(Relaxed);
        self.collections.values().any(|c| {
            c.vectors
                .values()
                .any(|ix| graph_due(ix, appended, Some(self.graph_saves)))
        })
    }

    /// When [`Self::save_graphs`] appends a graph: once `changes` of its
    /// nodes changed since it last reached the file, and the file grew since
    /// by `growth` times its record.
    pub fn set_graph_saves(&mut self, changes: u64, growth: u64) {
        self.graph_saves = (changes, growth);
    }

    /// How many tombstones a graph holds at least before it is worn and
    /// rebuilt ([`GRAPH_WORN_FLOOR`] unless set): a test's small graphs.
    pub fn set_worn_floor(&mut self, floor: usize) {
        self.worn_floor = floor;
    }

    /// Appends to the file, as a record of its own, each graph that changed
    /// in [`GRAPH_SAVE_CHANGES`] nodes since it last reached it and has none
    /// waiting to be linked, once the file has grown since by
    /// [`GRAPH_SAVE_GROWTH`] times the record; returns how many. A load
    /// restores a graph where its last record is and links only what was
    /// written after it, where a server that crashed linked every vector
    /// written since its last checkpoint -- which it writes on its way down
    /// alone.
    ///
    /// It takes `&self`, for a caller holding the read lock: that keeps the
    /// writes out while a graph is written -- a record of a graph that
    /// writes changed meanwhile would not match the documents where it lands
    /// -- and lets queries on. The record is not a write: the change counter
    /// does not move and no replica is sent it. What comes back with the
    /// count pushes the records to disk, to run once the lock is let go, as
    /// a write's [`Durability`] is: left in the sink's buffer until the next
    /// write, a record was lost to the crash of a server that had nothing
    /// more to write -- the one that had just linked what the last crash
    /// left. A sink that refuses either is reported back with
    /// [`Self::fail`].
    pub fn save_graphs(&self) -> Result<(usize, Option<Durability>)> {
        if self.failed.is_some() {
            return Ok((0, None));
        }
        let n = self.append_graphs(Some(self.graph_saves))?;
        if n == 0 {
            return Ok((0, None));
        }
        let durable = self
            .sink
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .flush()?;
        Ok((n, durable))
    }

    /// Appends each graph `graph_due` finds due by `bounds`, as a record of
    /// its own, to the sink's buffer; returns how many.
    fn append_graphs(&self, bounds: Option<(u64, u64)>) -> Result<usize> {
        let mut n = 0;
        for name in &self.order {
            let c = &self.collections[name];
            for (field, ix) in &c.vectors {
                if !graph_due(ix, self.appended.load(Relaxed), bounds) {
                    continue;
                }
                // Written where it goes out, its head into room left before
                // it as a block's is: the graph copied into a payload and the
                // payload into a record were two more copies of it under the
                // read lock.
                let mut buf = vec![0; HEAD_ROOM];
                crate::codec::encode_str(&mut buf, field);
                ix.serialize_graph_into(true, &mut buf);
                let body = buf.len() - HEAD_ROOM;
                // Claiming nothing: appended under the read lock, where it
                // lands is known only as it does.
                let (h, hn) = head(checked_kind(REC_GRAPH, 1), c.id, body + 1 + SUM);
                buf[HEAD_ROOM - hn..HEAD_ROOM].copy_from_slice(&h[..hn]);
                buf.push(0);
                let from = HEAD_ROOM - hn;
                let sum = crc32c(0, &buf[from..]);
                buf.extend_from_slice(&sum.to_le_bytes());
                let len = (buf.len() - from) as u64;
                // Handed over, not copied: the file's sink keeps the buffer
                // until the durability writes it, where a copy into its
                // own held the record twice until then -- 75 MB more at
                // the P6 soak's worn graph.
                self.sink
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .append_deferred(buf, from)?;
                let end = self.appended.fetch_add(len, Relaxed) + len;
                let p = ix.persisted();
                p.changes.store(ix.changes(), Relaxed);
                p.at.store(end, Relaxed);
                p.node_bytes.store((body / ix.len().max(1)) as u64, Relaxed);
                n += 1;
            }
        }
        Ok(n)
    }

    /// Appends to the file each graph that changed since it last reached
    /// it, whatever [`Self::save_graphs`]' bounds, its nodes still waiting
    /// to be linked written as waiting, and syncs it; returns how many. What
    /// a server's stop and a node's close of a tenant keep the graphs with,
    /// in place of a [`Self::checkpoint`]: the checkpoint's image held the
    /// graphs, and took from the file every record after its last image,
    /// so a replica or an archive behind the stop -- whatever times
    /// `<file>.times` kept -- was sent a whole image at the next start
    /// rather than those records (`fennec_http::replication`'s
    /// `Feed::file_tail`). Appended, the next open restores each graph from
    /// its record with nothing after it to link, as from the image, and the
    /// records stay. Like [`Self::save_graphs`]' record it is no write: the
    /// counter does not move and no replica is sent it. Refused in a block,
    /// whose undo would take back nodes the record holds.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn keep_graphs(&mut self) -> Result<usize> {
        self.refuse_if_failed()?;
        if self.in_block() {
            return Err(Error::Query(
                "a block of writes is open: the graphs are kept once it ends".into(),
            ));
        }
        let r = self.append_graphs(None);
        let n = self.storage(r)?;
        if n > 0 {
            self.sync()?;
        }
        Ok(n)
    }

    /// The vectors a load left out of the graphs and [`Self::link_pending`]
    /// has still to link.
    pub fn unlinked(&self) -> usize {
        self.collections
            .values()
            .flat_map(|c| c.vectors.values())
            .map(|ix| ix.unlinked())
            .sum()
    }

    /// The pass over a file's records; `replay` takes a data record's frames
    /// into a collection's store.
    #[deny(clippy::arithmetic_side_effects)]
    fn load_records(&mut self, bytes: &[u8], replay: &mut Replay<'_>) -> Result<usize> {
        if bytes.len() < MAGIC.len() || bytes[..MAGIC.len()] != MAGIC[..] {
            return Err(Error::Corrupt("invalid fennecdb signature".into()));
        }
        let pos = MAGIC.len();
        let mut by_id = ById::default();
        // Each graph is restored where its last record is, against the
        // documents as they stood when it was written, and the writes after
        // it are applied to it one touched document at a time: a
        // checkpoint's image holds one after each collection's data, and a
        // server appends one to the tail now and then (`save_graphs`).
        // Restored after the whole file instead, a single write in the tail
        // left the node count off and threw the graph away -- a crash cost a
        // full rebuild -- and an earlier record of the same graph is not
        // restored at all: it would read every vector again for nothing. A
        // browser writes one record of a graph, in an image, and restores
        // each it meets rather than carry the walk.
        //
        // The same walk finds how far the file was durable: every record
        // past that point is checked, and the records before it are read as
        // the image is. The browser carries neither, and checks every
        // record past the image.
        #[cfg(not(target_arch = "wasm32"))]
        let (last, durable) = {
            let s = match self.surveyed.take() {
                Some(s) => s,
                None => survey(bytes)?,
            };
            (Some(s.graphs), s.durable)
        };
        #[cfg(target_arch = "wasm32")]
        let (last, durable) = (None, 0);
        // The counter is built from two parts: the base written by the
        // checkpoint, and the records appended **after** the image body
        // ended. The boundary is a byte offset (`body_end`), not a record
        // count: a single data record of the image can hold thousands of
        // frames, while the ones in the tail hold one each. Without the
        // header (an old file) the base is zero and every record counts.
        // The graph is derived data and is never counted.
        let mut seq_base = 0u64;
        let mut seq_seen = 0u64;
        let mut body_end = MAGIC.len();
        // The graphs restored, each with how many of its collection's
        // touched documents came before it: it takes the ones after.
        let mut restored: Vec<(String, String, usize)> = Vec::new();
        // Per collection with a restored graph, the documents written after
        // one was. A `Vec`, not a map: a file has a handful of collections,
        // and the map's code was 1.5 KB of the browser module.
        let mut touched: Vec<(String, Vec<DocId>)> = Vec::new();
        let mut whole = bytes.len();
        let mut walk = Walk::stopping(bytes, pos);
        // The spills since the last write, by where each record and its
        // body start and the body's length: a land takes the ones it names.
        let mut spills: Vec<(usize, usize, usize)> = Vec::new();
        // Where the spills the file ends with start: nothing lands them, and
        // the file is cut there as after a torn record. One followed by any
        // other record -- a graph, the history -- stays, dead.
        let mut dead_tail: Option<usize> = None;
        // The index of a data record's frames an image writes after the
        // collection's id counter, for the record right after it alone.
        let mut frames: Option<(u32, &[u8])> = None;
        // Where a record that fails its sum starts, nothing after it claiming
        // the file durable past it: a torn tail, cut there.
        let mut torn_at: Option<usize> = None;
        // Whether a record carrying a sum came yet: from then on every one
        // does, this version writing nothing else into a file -- a replica
        // frames anew what an older primary sends -- so one with none is a
        // checked record's kind bit flipped, read past its sum otherwise:
        // refused. Past the durable point it is as likely stale bytes that
        // read as a plain record -- a newline is kind 10, a tab 9 -- and is
        // judged as a head no record reads from is.
        let mut checked = false;
        // Where the last close's mark whole by its sum ends: a cut there is
        // not marked again ([`Self::marks_cut`]).
        #[cfg(feature = "std-fs")]
        let (mut synced_to, mut synced_before_spills) = (0, 0);
        while let Some(r) = walk.next()? {
            let tail = r.at >= body_end;
            if r.kind != REC_SEQ {
                match r.checked() {
                    true => checked = true,
                    false if checked && tail && r.at >= durable => {
                        judge(
                            bytes,
                            r.at,
                            None,
                            durable,
                            format_args!(
                                "the record at {} carries no checksum, after records that do",
                                r.at
                            ),
                        )?;
                        torn_at = Some(r.at);
                        break;
                    }
                    false if checked => {
                        return Err(Error::Corrupt(format!(
                            "the record at {} carries no checksum, after records that do",
                            r.at
                        )))
                    }
                    false => {}
                }
            }
            // Every record past the point the file was durable to is
            // checked before it is read: an append whose length reached the
            // disk before all its bytes reads whole, its later bytes the
            // disk's zeros or stale ones. One ending before that point was
            // covered by an fsync, as the image was before it was renamed
            // into place, and is read as the image is; the image's data
            // records are not read here at all. A graph a later one of its
            // index replaces is never read either.
            if tail
                && r.checked()
                && walk.pos > durable
                && !superseded(&last, &r)
                && !r.holds(bytes)
            {
                judge(
                    bytes,
                    r.at,
                    Some(walk.pos),
                    durable,
                    format_args!("the record at {} fails its checksum", r.at),
                )?;
                torn_at = Some(r.at);
                break;
            }
            if matches!(
                r.kind,
                REC_CREATE
                    | REC_DROP
                    | REC_ALTER
                    | REC_FIELDS
                    | REC_STATEMENT
                    | REC_DATA
                    | REC_BLOCK
            ) {
                spills.clear();
            }
            dead_tail = match r.kind {
                REC_SPILL => dead_tail.or(Some(r.at)),
                // A close's mark after them lands nothing either.
                REC_SYNCED => dead_tail,
                _ => None,
            };
            // A run of spills right after a whole mark: cut where they
            // start, the mark ends what is kept.
            #[cfg(feature = "std-fs")]
            if dead_tail == Some(r.at) && synced_to == r.at {
                synced_before_spills = r.at;
            }
            let index = frames
                .take()
                .filter(|(cid, _)| r.kind == REC_DATA && *cid == r.cid && !tail)
                .map(|(_, ix)| ix);
            match r.kind {
                REC_CREATE | REC_DROP | REC_ALTER | REC_FIELDS | REC_STATEMENT => {
                    // The writes of the tail's records, each a byte of the file at
                    // least, a spill's counted once, by the land naming it
                    // ([`land_parts`]): at most the file's length.
                    #[allow(clippy::arithmetic_side_effects)]
                    {
                        seq_seen += tail as u64;
                    }
                    self.load_schema(r.kind, r.cid, r.body, &mut by_id, &mut restored)?;
                }
                REC_DATA => {
                    let written = self.load_data(
                        r.cid,
                        bytes,
                        r.body_at,
                        r.body.len(),
                        &by_id,
                        &restored,
                        &mut touched,
                        index,
                        replay,
                    )?;
                    // The writes of the tail's records, each a byte of the file at
                    // least, a spill's counted once, by the land naming it
                    // ([`land_parts`]): at most the file's length.
                    #[allow(clippy::arithmetic_side_effects)]
                    if tail {
                        seq_seen += written;
                    }
                }
                REC_BLOCK => {
                    let frames = self.load_block(
                        bytes,
                        r.body,
                        &mut by_id,
                        &mut restored,
                        &mut touched,
                        replay,
                    )?;
                    // The writes of the tail's records, each a byte of the file at
                    // least, a spill's counted once, by the land naming it
                    // ([`land_parts`]): at most the file's length.
                    #[allow(clippy::arithmetic_side_effects)]
                    if tail {
                        seq_seen += frames;
                    }
                }
                // Held until a land names it; a land never comes for one a
                // rollback or a crash left.
                REC_SPILL => spills.push((r.at, r.body_at, r.body.len())),
                REC_LAND => {
                    let (named, rest) = land_parts(r.body)?;
                    let mut frames = 0;
                    for (at, len) in named {
                        let Some(&(_, body_at, _)) = spills
                            .iter()
                            .find(|s| s.1 as u64 == at && s.2 as u64 == len)
                        else {
                            return Err(Error::Corrupt(
                                "a land names a spill the file does not hold".into(),
                            ));
                        };
                        // A spill's body, its place and length as the file
                        // holds them, and its writes, each a byte of it at
                        // least: at most the file's length, each spill
                        // named once ([`land_parts`]).
                        #[allow(clippy::arithmetic_side_effects)]
                        {
                            frames += self.load_block(
                                bytes,
                                &bytes[body_at..body_at + len as usize],
                                &mut by_id,
                                &mut restored,
                                &mut touched,
                                replay,
                            )?;
                        }
                    }
                    // The land's own writes, after its spills'.
                    #[allow(clippy::arithmetic_side_effects)]
                    {
                        frames += self.load_block(
                            bytes,
                            rest,
                            &mut by_id,
                            &mut restored,
                            &mut touched,
                            replay,
                        )?;
                    }
                    // The writes of the tail's records, each a byte of the file at
                    // least, a spill's counted once, by the land naming it
                    // ([`land_parts`]): at most the file's length.
                    #[allow(clippy::arithmetic_side_effects)]
                    if tail {
                        seq_seen += frames;
                    }
                    spills.clear();
                }
                REC_NEXTID => {
                    // Not a write but the counter itself: it does not move `seq`.
                    let mut p = 0;
                    let next = get_uvarint(r.body, &mut p)?;
                    if let Some(name) = by_id.get(&r.cid) {
                        if let Some(c) = self.collections.get_mut(name) {
                            c.store.raise_next_id(next);
                        }
                    }
                    if let Some(index) = r.body.get(p..).filter(|ix| !ix.is_empty()) {
                        frames = Some((r.cid, index));
                    }
                }
                REC_GRAPH => {
                    let (cid, at, chunk) = (r.cid, r.at, r.body);
                    let mut cp = 0usize;
                    let field = crate::codec::decode_str(chunk, &mut cp)?;
                    let latest = last.as_ref().is_none_or(|last| {
                        last.iter()
                            .any(|(c, f, p)| *c == cid && *f == field && *p == at)
                    });
                    let name = by_id.get(&cid).cloned();
                    if let (true, Some(name)) = (latest, name) {
                        if self.restore_graph(&name, &field, &chunk[cp..])? {
                            let from = match touched.iter().position(|(n, _)| *n == name) {
                                Some(i) => touched[i].1.len(),
                                None => {
                                    touched.push((name.clone(), Vec::new()));
                                    0
                                }
                            };
                            // As saved as its record: the writes after it
                            // are what a crash would take into it again.
                            #[cfg(not(target_arch = "wasm32"))]
                            {
                                let ix = &self.collections[&name].vectors[&field];
                                let p = ix.persisted();
                                p.at.store(walk.pos as u64, Relaxed);
                                // By one node at least.
                                #[allow(clippy::arithmetic_side_effects)]
                                p.node_bytes
                                    .store((chunk.len() / ix.len().max(1)) as u64, Relaxed);
                            }
                            forget(&mut restored, &name, &|f| f != field);
                            restored.push((name, field, from));
                        }
                    }
                }
                // Not a write: it does not move `seq`.
                REC_HISTORY => self.history = History::decode(r.body)?,
                REC_SEQ => {
                    let mut w = [0u8; 8];
                    w.copy_from_slice(&r.body[..8]);
                    seq_base = u64::from_le_bytes(w);
                    w.copy_from_slice(&r.body[8..16]);
                    body_end = walk.pos.saturating_add(saturated(u64::from_le_bytes(w)));
                    // Written whole and renamed into place, the image ends
                    // with a record whatever its last byte.
                    walk.edge = body_end;
                    // An image that says it is longer than the file was cut
                    // short between two of its records, which no record's own
                    // length can show.
                    if body_end > bytes.len() {
                        return Err(Error::Corrupt(
                            "the checkpoint image is longer than the file".into(),
                        ));
                    }
                }
                // Not a write: the close's mark is read by the survey alone,
                // and by the open that cuts after it.
                #[cfg(feature = "std-fs")]
                REC_SYNCED if r.checked() && r.holds(bytes) => synced_to = walk.pos,
                REC_SYNCED => {}
                other => return Err(unknown_kind(other, r.at)),
            }
        }
        if torn_at.is_none() && (walk.torn || walk.refused.is_some()) {
            let at = walk.pos;
            // A crash in the middle of an append leaves the last record cut
            // short, and only past the image: an image is written beside the
            // file and renamed over it whole. One cut short inside it is a
            // damaged or truncated file, and cutting the file there -- as a
            // torn tail is cut -- destroyed every record after it, intact
            // ones included. Zeros to the end inside it are the same damage.
            if at < body_end {
                if let Some(e) = walk.refused {
                    return Err(e);
                }
                return Err(Error::Corrupt(format!(
                    "a record of the checkpoint image at {at} runs past the end of the file"
                )));
            }
            if walk.torn {
                // A record whose head or length runs past the end, or zeros
                // to it from a head (`zero_tail`): a torn tail whatever came
                // before it, cut as a version before cut it. Nothing after
                // it is looked at: a big record's bytes, vectors' above all,
                // read as heads by chance, and looking past one for a whole
                // record refused a tear 1.2 MB into 2 MB of `vector<64>`.
            } else if checked
                || (bytes[at] & CHECKED != 0
                    && known(bytes[at])
                    && matches!(
                        framed_at(bytes, at),
                        Ok(Some((_, _, end))) if zero_tail(bytes, end, end)
                    ))
            {
                // In a file this version wrote to, a head no record reads
                // from -- zeros with a byte after them, stale bytes -- is
                // judged as a record failing its sum is, by whether a whole
                // record after it claims the file durable past it. A record
                // whole by its sum is not what a crash leaves, so it is
                // refused as the walk refused it -- a later version's kind,
                // as before, or a collection no create gives, which judged
                // as stale bytes were cut, the file truncated, where a
                // version before refused it. One of a kind this version
                // knows whose sum fails is a record failing its sum, judged
                // from its end, as a version before framed it.
                //
                // So too in a file whose records so far carry no sum -- the
                // magic alone, the magic and the counter, or one a version
                // before checksums wrote -- for a checked head of a kind
                // this version knows that frames, which the walk stopped at
                // for the collection it names, where it is the file's tail:
                // its frame ends the file, or zeros run from its end to the
                // file's (`zero_tail` from where its length says it ends).
                // A version before read it as the file's first checked
                // record and judged it by its sum, cutting it torn; refused
                // by name, such a file a crash's stale bytes left did not
                // open (the fuzz fix's third review). Anywhere else it is
                // refused by name, whatever its sum: nothing in such a file
                // tells a crash's tail from damage, and judged, one in the
                // middle of an old file was cut with every plain record
                // after it, as a version before cut it (the third review's
                // check). So is a checked head whose varint does not read,
                // or of a kind this version does not know whatever its sum
                // -- a later version's, refused by its number -- as every
                // version refused it there.
                let head = whole_head(bytes, at);
                if let (Some((_, _, true)), Some(e)) = (head, walk.refused) {
                    return Err(e);
                }
                match head {
                    Some((end, ..)) if known(bytes[at]) => judge(
                        bytes,
                        at,
                        Some(end),
                        durable,
                        format_args!("the record at {at} fails its checksum"),
                    )?,
                    _ => judge(
                        bytes,
                        at,
                        None,
                        durable,
                        format_args!("no whole record starts at {at}"),
                    )?,
                }
            } else if let Some(e) = walk.refused {
                // One a version before wrote: zeros only where they run to the
                // end from a head (`zero_tail`), any other byte refused.
                return Err(e);
            }
            whole = at;
        }
        if let Some(at) = torn_at {
            whole = at;
        }
        if let Some(at) = dead_tail {
            whole = whole.min(at);
        }
        // What a cut takes, said by whoever opened the file: past the point
        // the file was durable to, no record after it saying otherwise. A
        // close's mark torn by a power cut after the close is cut and not
        // said: it was no write, and every byte before it was durable.
        // Made where `whole` is below the bytes' length alone.
        #[allow(clippy::arithmetic_side_effects)]
        {
            self.cut = (whole < bytes.len() && !torn_mark(&bytes[whole..])).then(|| Cut {
                at: whole as u64,
                bytes: (bytes.len() - whole) as u64,
                records: records_from(bytes, whole),
            });
        }
        // Looked for at a cut alone, from the front: in a file this version
        // wrote, the first record past the counter carries one. A whole
        // mark ending the records kept claims them all already -- a close's,
        // or the one a cut a crash stopped wrote over its torn record's
        // first bytes (`fs::FileSink::cut`) -- and the next open reads them
        // as this one did.
        #[cfg(feature = "std-fs")]
        {
            let ends_synced = whole == synced_to || whole == synced_before_spills;
            self.marks_cut = whole < bytes.len() && !ends_synced && sums_before(&bytes[..whole]);
        }
        // Stopped clean where a close's mark ends what is kept, or an image
        // with nothing after it -- one written whole and renamed into place,
        // by a move, a restore or a writer at rest: a server's run writes
        // its note after the image of each rewrite (`Self::note_run`) -- or
        // nothing at all. A writer that stopped any other way may have lost
        // writes past its last fsync that its streams were sent
        // (`Self::stopped_clean`). Dead spills after the mark leave it so: a
        // block that never landed sent nothing. A close's mark a power cut
        // tore is not taken for one: the next open forks a history it did
        // not need, and nothing is lost by that.
        #[cfg(feature = "std-fs")]
        {
            self.stopped_clean = whole == body_end || whole == synced_to;
        }
        // Where appends after the load claim the file durable to until an
        // fsync of their own covers more: the image's end at least, which
        // was synced before it was renamed into place, and no further than
        // the file once cut.
        self.loaded_durable = (durable.max(body_end).min(whole)) as u64;
        // A database loaded from a file has no *history*, only its current
        // state: the ring is emptied and the horizon is set to the counter.
        // A cursor sitting exactly here (a quiet restart) gets an empty
        // answer; everything else is reseeded.
        //
        // Saturating, a counter at `u64::MAX` refused as the load ends:
        // added, a counter read near it wrapped past it with the writes
        // after it counted, and the change numbers began again below those
        // the file gave; at it, the next write's had nowhere to go.
        self.changes.reset(seq_base.saturating_add(seq_seen));
        // Each id index laid out as main's and cut (`Store::rebuild_ids`):
        // a file replayed write by write spans every id it ever gave, from
        // 1, where its first half holds none of them.
        for c in self.collections.values_mut() {
            c.store.rebuild_ids();
        }
        // Indexes are derived data: a graph restored from the file takes the
        // writes after its record; everything else is rebuilt from the
        // documents.
        self.rebuild_indexes_with(&restored, &touched)?;
        #[cfg(feature = "statements")]
        self.read_statements();
        // A collection made after the binding it is bound by was read --
        // dropped and made again -- is bound all the same.
        self.rebind();
        *self.appended.get_mut() = whole as u64;
        #[cfg(not(target_arch = "wasm32"))]
        self.forget_landed();
        self.defer_links = false;
        // Here rather than where the counter is set: the refusal's way out
        // there, with the walk's tables still held, cost `file-open` 10
        // instructions a record on x86_64 (+0.95%), its loop's registers
        // laid out anew.
        match self.changes.seq() {
            u64::MAX => Err(past_counter()),
            _ => Ok(whole),
        }
    }

    /// A schema change of the file -- a record of its own, or one of a
    /// block's -- made again: a collection made or dropped, or an index
    /// added, which is built with the rest once the file is read.
    #[deny(clippy::arithmetic_side_effects)]
    fn load_schema(
        &mut self,
        kind: u8,
        cid: u32,
        body: &[u8],
        by_id: &mut ById,
        restored: &mut Vec<(String, String, usize)>,
    ) -> Result<()> {
        if kind == REC_STATEMENT {
            return self.take_statement(body, false);
        }
        if kind == REC_DROP {
            if let Some(name) = by_id.remove(&cid) {
                self.collections.remove(&name);
                self.order.retain(|n| n != &name);
                forget(restored, &name, &|_| false);
            }
            return Ok(());
        }
        if kind == REC_FIELDS {
            let ch = FieldChange::decode(body)?;
            let Some(name) = by_id.get(&cid) else {
                return Ok(());
            };
            let Some(c) = self.collections.get_mut(name) else {
                return Ok(());
            };
            // The graphs restored before it stay, under the name their
            // field has after it -- the documents are the same ones -- and
            // a dropped field's goes with it.
            let mut kept = Vec::new();
            for (n, f, _) in restored.iter_mut() {
                if n != name || (ch.op == FIELD_DROP && *f == ch.field) {
                    continue;
                }
                let after = match ch.op == FIELD_RENAME && *f == ch.field {
                    true => ch.to.clone(),
                    false => f.clone(),
                };
                if let Some(ix) = c.vectors.remove(f.as_str()) {
                    kept.push((after.clone(), ix));
                }
                *f = after;
            }
            c.set_schema(SchemaCell::new(ch.schema));
            c.store.set_dropped(&c.schema.dropped);
            c.reset_index_structures();
            forget(restored, name, &|f| kept.iter().any(|(k, _)| k == f));
            for (f, ix) in kept {
                c.vectors.insert(f, ix);
            }
            return Ok(());
        }
        let schema = Schema::decode(body, &mut 0)?;
        if kind == REC_CREATE {
            // Made again under its name: no graph restored before is this
            // collection's.
            forget(restored, &schema.name, &|_| false);
            by_id.insert(cid, schema.name.clone());
            self.order.retain(|n| n != &schema.name);
            self.order.push(schema.name.clone());
            self.collections
                .insert(schema.name.clone(), Collection::new(cid, schema));
            // Below `u32::MAX`: a record naming it or one past it is
            // refused as it is read ([`unmade_collection`]).
            #[allow(clippy::arithmetic_side_effects)]
            {
                self.next_coll_id = self.next_coll_id.max(cid + 1);
            }
            return Ok(());
        }
        let Some(name) = by_id.get(&cid) else {
            return Ok(());
        };
        let Some(c) = self.collections.get_mut(name) else {
            return Ok(());
        };
        // The field layout must not have changed: stored documents are
        // encoded positionally.
        let same_layout = c.schema.fields.len() == schema.fields.len()
            && c.schema.dropped == schema.dropped
            && c.schema
                .fields
                .iter()
                .zip(&schema.fields)
                .all(|(a, b)| a.name == b.name && a.ty == b.ty);
        if same_layout {
            // An index added leaves the graphs restored before it, as a
            // replica leaves them: the documents are the same ones. Not in
            // the browser, whose schemas are declared with their
            // collections: 767 bytes of its module for a rebuild it would
            // rarely save.
            let mut kept = Vec::new();
            for (n, f, _) in restored.iter().filter(|_| !cfg!(target_arch = "wasm32")) {
                let same = schema.field_pos(f).is_some_and(|p| {
                    c.schema.fields.get(p).map(|x| &x.index) == Some(&schema.fields[p].index)
                });
                if n == name && same {
                    if let Some(ix) = c.vectors.remove(f) {
                        kept.push((f.clone(), ix));
                    }
                }
            }
            c.set_schema(SchemaCell::new(schema));
            c.reset_index_structures();
            forget(restored, name, &|f| kept.iter().any(|(k, _)| k == f));
            for (f, ix) in kept {
                c.vectors.insert(f, ix);
            }
        }
        Ok(())
    }

    /// A block record's body loaded -- its data records and its schema
    /// changes, in order -- as a block, a spill or a land holds them;
    /// returns its writes.
    #[allow(clippy::too_many_arguments)]
    #[deny(clippy::arithmetic_side_effects)]
    fn load_block(
        &mut self,
        bytes: &[u8],
        body: &[u8],
        by_id: &mut ById,
        restored: &mut Vec<(String, String, usize)>,
        touched: &mut Vec<(String, Vec<DocId>)>,
        replay: &mut Replay<'_>,
    ) -> Result<u64> {
        let mut frames = 0;
        each_inner(body, &mut |kind, cid, inner| {
            // A write a record or a frame, each a byte of the body at least:
            // at most its length.
            if kind != REC_DATA {
                #[allow(clippy::arithmetic_side_effects)]
                {
                    frames += 1;
                }
                return self.load_schema(kind, cid, inner, by_id, restored);
            }
            // Where the record's frames are in the file, which a mapped
            // store reads them from: the body is a record's in the file's
            // bytes, and its records inside it.
            #[allow(clippy::arithmetic_side_effects)]
            let at = inner.as_ptr() as usize - bytes.as_ptr() as usize;
            #[allow(clippy::arithmetic_side_effects)]
            {
                frames += self.load_data(
                    cid,
                    bytes,
                    at,
                    inner.len(),
                    by_id,
                    restored,
                    touched,
                    None,
                    replay,
                )?;
            }
            Ok(())
        })?;
        Ok(frames)
    }

    /// A data record's frames, `len` bytes at `at` in the file, into their
    /// collection's store -- noting each id for a graph restored before it,
    /// which takes the writes after it. How many frames it held.
    #[allow(clippy::too_many_arguments)]
    #[deny(clippy::arithmetic_side_effects)]
    fn load_data(
        &mut self,
        cid: u32,
        bytes: &[u8],
        at: usize,
        len: usize,
        by_id: &ById,
        restored: &[(String, String, usize)],
        touched: &mut Vec<(String, Vec<DocId>)>,
        index: Option<&[u8]>,
        replay: &mut Replay<'_>,
    ) -> Result<u64> {
        // The name borrowed from `by_id`, which the load holds apart from
        // the collections: copied, it was an allocation and a free a record,
        // 306 instructions of `file-open`'s 1 551 a record on x86_64 musl.
        let name = by_id
            .get(&cid)
            .ok_or_else(|| Error::Corrupt(format!("unknown collection {cid}")))?;
        // A record's body in the bytes, where its caller read it.
        #[allow(clippy::arithmetic_side_effects)]
        let chunk = &bytes[at..at + len];
        let c = self.collections.get_mut(name).unwrap();
        let frames = if restored.iter().any(|(n, _, _)| n == name) {
            let i = match touched.iter().position(|(n, _)| n == name) {
                Some(i) => i,
                // The one just pushed.
                #[allow(clippy::arithmetic_side_effects)]
                None => {
                    touched.push((name.clone(), Vec::new()));
                    touched.len() - 1
                }
            };
            let ids = &mut touched[i].1;
            replay(&mut c.store, at, chunk, None, &mut |id| ids.push(id))?
        } else {
            replay(&mut c.store, at, chunk, index, &mut |_| {})?
        };
        Ok(frames as u64)
    }

    /// Restores a persisted graph against the documents as they stand where
    /// its record is, keeping it only if it describes them exactly: every
    /// live node's document holds a vector, and no two nodes share one --
    /// `restore_graph` checks both -- and every document holding one has a
    /// node. The last used to be a comparison with the number of documents,
    /// so a single document without a vector threw the graph away on every
    /// open; it is still the answer when the counts agree, since the nodes
    /// are then every document, and only a collection holding documents
    /// without a vector reads each one's field to count them: 5.4 ms of a
    /// 36 ms open at 100 000 x 128.
    #[deny(clippy::arithmetic_side_effects)]
    fn restore_graph(&mut self, name: &str, field: &str, bytes: &[u8]) -> Result<bool> {
        let Some(c) = self.collections.get_mut(name) else {
            return Ok(false);
        };
        let Some(pos) = c.schema.field_pos(field) else {
            return Ok(false);
        };
        let DataType::Vector(dim, prec) = c.schema.fields[pos].ty else {
            return Ok(false);
        };
        let IndexKind::Vector(spec) = c.schema.fields[pos].index else {
            return Ok(false);
        };
        if !c.vectors.contains_key(field) {
            return Ok(false);
        }
        // In the browser module a graph is restored with its arrays asked
        // of the memory, and the load refused once the module is short,
        // before or after: a record refused for room is not one to build
        // again from the documents (`room.rs`).
        #[cfg(target_arch = "wasm32")]
        if room::short() {
            return Err(room::refused());
        }
        let store = &c.store;
        let Some(ix) = VectorIndex::restore_graph(bytes, dim, prec, |doc, out| {
            store.read_vector_into(doc, pos, out).unwrap_or(false)
        }) else {
            #[cfg(target_arch = "wasm32")]
            if room::short() {
                return Err(room::refused());
            }
            return Ok(false);
        };
        #[cfg(target_arch = "wasm32")]
        if room::short() {
            return Err(room::refused());
        }
        // Built with other parameters -- another quantization, whose arena
        // holds other codes -- it is not this index's graph.
        if ix.spec != spec {
            return Ok(false);
        }
        if ix.len() != store.len() {
            let mut with_vector = 0;
            for id in store.iter_ids() {
                // One a document of the store at most.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    with_vector += store.has_vector(id, pos)? as usize;
                }
            }
            if ix.len() != with_vector {
                return Ok(false);
            }
        }
        c.vectors.insert(field.to_string(), ix);
        Ok(true)
    }

    pub fn rebuild_indexes(&mut self) -> Result<()> {
        self.rebuild_indexes_with(&[], &[])
    }

    /// Fills the derived indexes from the documents. A vector index named in
    /// `restored` came back from the file as of its last graph record, and
    /// takes only the documents written after it: those of its collection's
    /// `touched` from the count beside it on.
    fn rebuild_indexes_with(
        &mut self,
        restored: &[(String, String, usize)],
        touched: &[(String, Vec<DocId>)],
    ) -> Result<()> {
        let later = crate::vector::UNLINKED && self.defer_links;
        for name in self.order.clone() {
            // In the browser module what a load builds is asked of the
            // memory where it is large -- a graph's arrays, its arena's
            // chunks, the lists of its rows -- and what it makes a little at
            // a time comes from the reserve where the memory has no more:
            // the load is refused once it gave the reserve up, at the next
            // collection, row or the end, before anything it makes after
            // would trap with no reserve left (`room.rs`). Under memories
            // of 34 to 43 MiB the graph of 120 000 rows of 16 dimensions
            // trapped in its arena's chunks, and at 44 the load landed with
            // the reserve gone, and the first read by key trapped.
            #[cfg(target_arch = "wasm32")]
            if room::short() {
                return Err(room::refused());
            }
            let c = self.collections.get_mut(&name).unwrap();
            let fields: Vec<String> = c.vectors.keys().cloned().collect();
            let from = |field: &str| {
                restored
                    .iter()
                    .find(|(n, f, _)| *n == name && f == field)
                    .map(|(_, _, from)| *from)
            };
            let kept = |field: &str| from(field).is_some();
            let written: &[DocId] = touched
                .iter()
                .find(|(n, _)| *n == name)
                .map(|(_, ids)| &ids[..])
                .unwrap_or(&[]);

            // 1) The restored graphs take the writes after their records the
            // way the write path took them: a touched document keeps its node
            // while it holds the vector the record had -- `insert` sees to it
            // -- has it retired for the one it holds now otherwise, and
            // leaves the graph without one.
            for field in fields.iter().filter(|f| kept(f)) {
                let Some(pos) = c.schema.field_pos(field) else {
                    continue;
                };
                let mut tail = written[from(field).unwrap_or(0).min(written.len())..].to_vec();
                tail.sort_unstable();
                tail.dedup();
                let mut items: Vec<(DocId, Vec<f32>)> = Vec::new();
                let mut gone = Vec::new();
                let mut buf = Vec::new();
                for &id in &tail {
                    if c.store.read_vector_into(id, pos, &mut buf)? {
                        items.push((id, buf.clone()));
                    } else {
                        gone.push(id);
                    }
                }
                // Each document written after the record places a node at
                // most, and may place one its writes did not -- they found a
                // copy the tail's order took away. Where that may pass the
                // bound the graph is made from the rows instead, counted as
                // the graph places them.
                #[cfg(target_pointer_width = "64")]
                if (c.vectors.get(field))
                    .is_some_and(|ix| ix.nodes() + items.len() > crate::vector::MAX_NODES)
                {
                    if let IndexKind::Vector(spec) = c.schema.fields[pos].index {
                        build_graph(c, pos, spec).map_err(as_damage)?;
                        continue;
                    }
                }
                let ix = c
                    .vectors
                    .get_mut(field)
                    .expect("a restored field has its index");
                for id in gone {
                    ix.remove(id);
                }
                if later {
                    ix.defer_batch(&items);
                    continue;
                }
                ix.insert_batch(&items);
                // A graph a server wrote before it had linked everything
                // holds nodes still waiting: linked here, as the tail is.
                if ix.unlinked() > 0 {
                    let store = &c.store;
                    ix.link_pending(usize::MAX, &mut |doc, out| {
                        store.read_vector_into(doc, pos, out).unwrap_or(false)
                    });
                }
            }

            // 2) Rebuild whatever could not be restored, at the field's own
            // precision -- `VectorIndex::new` would have made every rebuilt
            // `vector<N, f16>` index an f32 one.
            for (field, ix) in c.vectors.iter_mut() {
                if kept(field) {
                    continue;
                }
                *ix = VectorIndex::with_precision(ix.dim, ix.spec, ix.precision());
                // The document count is known, so the arena is sized in one go.
                #[cfg(not(target_arch = "wasm32"))]
                ix.reserve(c.store.len());
                // Asked of the module's memory, the load refused where it has
                // no room (`room.rs`).
                #[cfg(target_arch = "wasm32")]
                if !ix.try_reserve(c.store.len()) {
                    return Err(room::refused());
                }
            }
            // The hash, text, ordered and sparse indexes are left for the
            // documents to fill when a statement first reads each
            // (`Derived`), but an ordered index over a collated field: in the
            // browser a comparison meeting a script whose chunk it has not
            // been handed notes it, and the load is refused and run again
            // with the chunk (`collate::refuse`). Built by a read, the index
            // would keep the order it had without the chunk.
            for d in c.hashes.values_mut() {
                *d = Derived::unbuilt();
            }
            for d in c.texts.values_mut() {
                *d = Derived::unbuilt();
            }
            for (_, d) in c.sparse.iter_mut() {
                *d = Derived::unbuilt();
            }
            for (_, d) in c.geo.iter_mut() {
                *d = Derived::unbuilt();
            }
            // Without the `collate` feature none is: a statement over a
            // collated field's collection is refused, and nothing compares
            // in the collation.
            let collated = |f: &str| {
                cfg!(feature = "collate") && c.schema.field(f).is_some_and(|f| f.collate.is_some())
            };
            for (f, d) in c.sorted.iter_mut() {
                if !collated(f) {
                    *d = Derived::unbuilt();
                }
            }
            // An index over several fields as well, and one with a collated
            // part built now, for the reason an ordered index over a
            // collated field is.
            for i in 0..c.composites.len() {
                c.composites[i].1 = Derived::unbuilt();
                if c.composites[i].0.keys.iter().any(|(k, _)| collated(k)) {
                    c.composite(i)?;
                }
            }
            if fields.iter().all(|f| kept(f)) && !c.sorted.iter().any(|(f, _)| collated(f)) {
                continue; // everything restored, no need to read the documents
            }
            // Listed only here, where they are read: listed for every
            // collection, the ids of one with nothing to build were 2.1 ms
            // of a million rows' open. Ascending, as `ids()` gives them.
            let ids: Vec<DocId> = c.store.ids();
            // The documents are read one at a time, and of each only the
            // fields an index is built from. Decoding every document first
            // held the collection a second time, bodies, field names and all:
            // a 1 GB file of 2.3 million rows with a hash and an ordered
            // index, which want one short field a row each, peaked at 4.2 GB
            // of heap opening; read this way, at 2.3 GB.
            let Collection {
                schema,
                store,
                vectors,
                sorted,
                ..
            } = c;
            // Each index beside its field's position and the rows it is
            // built from. Pushed in loops: collected, the lists were 2.5 KB
            // of the browser module.
            let mut sorted_ix = Vec::new();
            for (f, ix) in sorted.iter_mut() {
                if let Some(p) = schema
                    .field_pos(f)
                    .filter(|&p| schema.fields[p].collate.is_some())
                {
                    #[cfg(not(target_arch = "wasm32"))]
                    sorted_ix.push((p, ix, Vec::new()));
                    #[cfg(target_arch = "wasm32")]
                    sorted_ix.push((p, ix, room::list(ids.len())?));
                }
            }
            let mut vector_ix = Vec::new();
            for (f, ix) in vectors.iter_mut() {
                if let Some(p) = schema.field_pos(f).filter(|_| !kept(f)) {
                    #[cfg(not(target_arch = "wasm32"))]
                    vector_ix.push((p, ix, Vec::new()));
                    #[cfg(target_arch = "wasm32")]
                    vector_ix.push((p, ix, room::list(ids.len())?));
                }
            }
            // In field order, as `read_fields` wants them; walked rather than
            // sorted, since a sort was 2 KB of the browser module.
            let mut positions = Vec::new();
            for p in 0..schema.fields.len() {
                if sorted_ix.iter().any(|(q, ..)| *q == p)
                    || vector_ix.iter().any(|(q, ..)| *q == p)
                {
                    positions.push(p);
                }
            }
            let slot = |p: usize| positions.iter().position(|&q| q == p).unwrap_or(0);
            // Pushed in a loop: collected, a `map` over the positions was
            // 0.3 KB of the browser module.
            let mut places = Vec::with_capacity(positions.len());
            for &p in &positions {
                places.push(schema.place(p));
            }
            // One field has one index, so each value is taken by one of them.
            let mut vals = Vec::with_capacity(positions.len());
            for id in ids {
                #[cfg(target_arch = "wasm32")]
                if room::short() {
                    return Err(room::refused());
                }
                if !store.read_fields(id, &places, &mut vals)? {
                    continue;
                }
                for (p, _, rows) in sorted_ix.iter_mut() {
                    let v = std::mem::replace(&mut vals[slot(*p)], Value::Null);
                    rows.push((id, Some(v)));
                }
                for (p, _, rows) in vector_ix.iter_mut() {
                    if let Value::Vector(v) = std::mem::replace(&mut vals[slot(*p)], Value::Null) {
                        rows.push((id, v));
                    }
                }
            }
            // Each ordered index is sorted once from its keys rather than
            // inserted row by row.
            #[cfg(feature = "sorted")]
            for (p, ix, rows) in sorted_ix.iter_mut() {
                **ix = Derived::new(SortedIndex::build(
                    &schema.fields[*p].ty,
                    schema.fields[*p].text_order(),
                    &mut std::mem::take(rows).into_iter(),
                )?);
            }
            for (p, ix, rows) in vector_ix.iter_mut() {
                // More vectors in a field than a graph has nodes for, counted
                // as the graph places them, which a release before the bound
                // wrapped: the file is refused as damage, naming the field,
                // where placing them would pass the bound `alloc_links`
                // asserts. Rows sharing a vector share a node, so a file this
                // build wrote, its vectors in a graph it held to the bound,
                // opens: counted by rows, one of more rows than the bound
                // sharing vectors was refused.
                #[cfg(target_pointer_width = "64")]
                ix.insert_held(rows, later, &schema.fields[*p].name)
                    .map_err(as_damage)?;
                // The browser module's: no field's name looked up for a
                // refusal it never makes, 44 bytes of it.
                #[cfg(not(target_pointer_width = "64"))]
                {
                    let _ = p;
                    match later {
                        true => {
                            ix.defer_batch(rows);
                        }
                        false => ix.insert_batch(rows),
                    }
                }
            }
        }
        #[cfg(target_arch = "wasm32")]
        if room::short() {
            return Err(room::refused());
        }
        Ok(())
    }

    /// Rewrites the file image (graph included), so the next open does not
    /// have to rebuild the indexes.
    pub fn checkpoint(&mut self) -> Result<()> {
        self.refuse_if_failed()?;
        // Its image would hold them: a block's writes land as its record,
        // or not at all.
        if self.in_block() {
            return Err(Error::Query(
                "a block of writes is open: a checkpoint waits for it to end".into(),
            ));
        }
        // The sink is behind a lock, so the image can be written from `self`
        // while the sink takes it: both are shared borrows here.
        let mut placed = Vec::new();
        let mut len = 0;
        let r = {
            let mut sink = self.sink.lock().unwrap_or_else(|e| e.into_inner());
            sink.rewrite_with(&mut |out| {
                self.image_into(out, &[], &mut placed)?;
                #[cfg(feature = "std-fs")]
                self.note_after_image(out)?;
                len = out.at();
                Ok(())
            })
        };
        // An image the module's journal has no room for is refused before
        // it takes any of it: the stores hold what they held, the journal
        // its frames, the page what it stored -- the rewrite refused, no
        // storage error (`room.rs`).
        #[cfg(target_arch = "wasm32")]
        if let Err(e @ Error::Quota(_)) = r {
            return Err(e);
        }
        self.storage(r)?;
        self.rewrote(len);
        let r = self.sink_mut().sync();
        self.storage(r)?;
        #[cfg(not(target_arch = "wasm32"))]
        self.repoint(Some(&placed), &[])?;
        self.dirty = false;
        Ok(())
    }

    /// The file is an image of the database as it stands, `len` bytes long:
    /// every graph in it is as saved as it can be.
    fn rewrote(&mut self, len: u64) {
        // A browser appends no graph, and its module carries none of this.
        if cfg!(target_arch = "wasm32") {
            return;
        }
        *self.appended.get_mut() = len;
        #[cfg(not(target_arch = "wasm32"))]
        self.forget_landed();
        for c in self.collections.values() {
            for ix in c.vectors.values() {
                let p = ix.persisted();
                p.changes.store(ix.changes(), Relaxed);
                p.at.store(len, Relaxed);
            }
        }
    }

    /// Appends a write's record. Every caller notes the write on the change
    /// counter right after, so the record is numbered as the one after the
    /// counter's current value.
    fn wal(&mut self, rec: u8, cid: u32, payload: &[u8]) -> Result<()> {
        // In a block, held back: the block lands as one record, or none.
        if let Some(b) = &mut self.block {
            #[cfg(target_arch = "wasm32")]
            room::frames_hold(&mut b.frames, payload.len())?;
            b.frames.extend_from_slice(payload);
            b.heads.push((rec, cid, b.frames.len()));
            return Ok(());
        }
        // Short of `u64::MAX`, as a block's ([`Self::land`]).
        let Ok(seq) = numbered(self.changes.seq(), 1) else {
            return Err(self.spent_alone());
        };
        #[cfg(not(target_arch = "wasm32"))]
        let claim = {
            let at = *self.appended.get_mut();
            self.claim(at)
        };
        #[cfg(target_arch = "wasm32")]
        let claim = 0;
        let frame = framed_claiming(rec, cid, payload, claim);
        let r = self.sink_mut().record(seq, &frame);
        self.storage(r)?;
        *self.appended.get_mut() += frame.len() as u64;
        self.dirty = true;
        Ok(())
    }

    /// [`counter_spent`] for a write out of a block, whose change is in
    /// memory already: writes stop as at a storage error, the file holding
    /// none of it ([`Self::fail`]). Out of line: inlined, it was 132
    /// instructions of `wal`.
    #[cold]
    #[inline(never)]
    fn spent_alone(&mut self) -> Error {
        let e = counter_spent();
        self.fail(&e);
        e
    }

    /// Pushes the writes to disk. After a storage error it does not try
    /// again: it keeps answering with that error (see `failed`).
    pub fn sync(&mut self) -> Result<()> {
        self.refuse_if_failed()?;
        let r = self.sink_mut().sync();
        self.storage(r)?;
        self.dirty = false;
        Ok(())
    }

    /// The first half of [`Self::sync`], for a caller that will not hold the
    /// database while the disk works: the writes go to the operating
    /// system, and what comes back makes them durable. Run it, and if it
    /// fails, report the failure back with [`Self::fail`] -- the second half
    /// runs where the engine cannot see it.
    pub fn flush(&mut self) -> Result<Option<Durability>> {
        self.refuse_if_failed()?;
        let r = self.sink_mut().flush();
        let durable = self.storage(r)?;
        self.dirty = false;
        Ok(durable)
    }

    /// [`Self::flush`] for a caller holding the read lock alone, clearing
    /// nothing: what makes every write the database holds durable -- and
    /// on a primary sent to the streams keeping up -- to run once the lock
    /// is let go. A request answering a write another one landed asks it,
    /// a replayed `Idempotency-Key`: the write's block is read from the
    /// moment it lands, before its own durability has run, and answered
    /// then, its client held a success a power loss or a failover could
    /// take back. Where an fsync covered the bytes already it runs none;
    /// where one runs it waits for it at the disk; a file's sink fsyncs
    /// once what an earlier process left in the file (`fs::Disk`'s
    /// `inherited`). Refused after a storage error, as every write is.
    ///
    /// An error the sink gives it, and one its durability gives, is the
    /// caller's to report with [`Self::fail`] once it has let the lock go,
    /// as for [`Self::flush`]'s: on `&self` it notes nothing, and a failed
    /// fsync must stop the writes and never be tried again. A sink of no
    /// durability of its own -- the trait's default `flush`, a sync -- runs
    /// its sync here, under the caller's lock, and can fail here.
    pub fn durability(&self) -> Result<Option<Durability>> {
        self.refuse_if_failed()?;
        self.sink.lock().unwrap_or_else(|e| e.into_inner()).flush()
    }

    /// Hands the buffered writes to the operating system with no fsync
    /// ([`Sink::write_out`]): they survive the process being killed, not
    /// the machine losing power.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn write_out(&mut self) -> Result<()> {
        self.refuse_if_failed()?;
        let r = self.sink_mut().write_out();
        self.storage(r)
    }

    /// What writes the buffered writes into the file with no fsync, for
    /// the caller to run once it has let go of the database, as it runs a
    /// [`Durability`] -- a failure reported back with [`Self::fail`] --
    /// and `None` while there are too few to be worth a write
    /// ([`Sink::write_behind`]). A caller that asks after its writes keeps
    /// the write, and the disk's waits, out of the lock.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn write_behind(&mut self) -> Option<Durability> {
        if self.failed.is_some() {
            return None;
        }
        self.behind = true;
        let due = self.handover_due(1);
        self.sink_mut().write_behind(due)
    }

    /// Syncs the file and removes the sync log beside it (Linux and
    /// Android, `synclog.rs`), as a close does ([`Sink::close_log`]), for
    /// an owner that exits holding the database rather than drop it: a
    /// server holds the write lock to `process::exit`, so that no write is
    /// answered after its last sync, and its database's drop, which lets
    /// the log go, never ran -- every file a server had served, and every
    /// tenant a node had open, kept its 260 KB log after a clean stop.
    /// Called after the last sync and checkpoint. Writes after it go on,
    /// each sync then the file's own fsync: none begins a log again.
    ///
    /// It ends the file with a close's mark first, where everything it
    /// wrote is durable, and syncs it, as a file's sink does as it is
    /// dropped: the next open finds the run stopped clean
    /// ([`Self::stopped_clean`]) and a server keeps its history. Synced,
    /// where the drop's is not: a server's stop is the one way its file
    /// says the run lost nothing, and a mark the disk dropped forks a
    /// history at the next start that it did not need. After a storage
    /// error, nothing: what the disk took is not known.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn close_log(&mut self) {
        #[cfg(feature = "std-fs")]
        if self.sync().is_ok() {
            let mark = synced_mark();
            let r = self.sink_mut().append(&mark);
            if self.storage(r).is_ok() {
                *self.appended.get_mut() += mark.len() as u64;
                self.dirty = true;
                let _ = self.sync();
            }
        }
        self.sink_mut().close_log();
    }

    /// The history written again and the file fsynced by its own fsync
    /// ([`Sink::sync_direct`]): what a server opening a file that stopped
    /// clean ([`Self::stopped_clean`]) appends before it takes a write, its
    /// run going on. The file then ends with no close's mark while the
    /// server writes it, so a power loss that takes every write it makes
    /// leaves the next open a file that did not stop clean -- no mark after
    /// this record -- rather than the last stop's mark, which would keep a
    /// history whose changes the streams were sent past. Not a write: it
    /// moves no counter, and no replica is sent it. From then on a rewrite
    /// of the file -- a checkpoint, a compact under the lock or beside it --
    /// writes the note after its image, in the file it renames into place
    /// and so with no fsync of its own: an image alone reads as stopped
    /// clean, and a power loss taking every write after a compact's image
    /// would leave just that.
    #[cfg(feature = "std-fs")]
    pub fn note_run(&mut self) -> Result<()> {
        self.refuse_if_failed()?;
        let record = self.history.record();
        let r = self.sink_mut().append(&record);
        self.storage(r)?;
        *self.appended.get_mut() += record.len() as u64;
        let r = self.sink_mut().sync_direct();
        self.storage(r)?;
        self.running = true;
        Ok(())
    }

    /// The run's note after a rewrite's image, where a server's run was
    /// noted ([`Self::note_run`]).
    #[cfg(feature = "std-fs")]
    pub(crate) fn note_after_image(&self, out: &mut dyn ImageOut) -> Result<()> {
        match self.running {
            true => out.write(&self.history.record()),
            false => Ok(()),
        }
    }

    /// Records a storage failure found outside the engine, a
    /// [`Durability`] that failed: every later write and sync is refused, as
    /// after one the engine saw itself.
    pub fn fail(&mut self, e: &Error) {
        if self.failed.is_none() {
            self.failed = Some(e.to_string());
        }
    }

    /// Whether a write is still waiting to be pushed to disk.
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// The storage error that stopped writes, if one did.
    pub fn failure(&self) -> Option<&str> {
        self.failed.as_deref()
    }

    /// Passes a sink result through, remembering the first failure.
    fn storage<T>(&mut self, r: Result<T>) -> Result<T> {
        if let Err(e) = &r {
            if self.failed.is_none() {
                self.failed = Some(e.to_string());
            }
        }
        r
    }

    /// The refusal every write meets after a storage error
    /// ([`Self::failure`]): what a request answering a write another one
    /// landed is told as well -- a replayed `Idempotency-Key`, whose write
    /// the disk may have lost with the failure.
    pub fn refuse_if_failed(&self) -> Result<()> {
        match &self.failed {
            None => Ok(()),
            Some(m) => Err(Error::Io(format!(
                "writes are refused after a storage error ({m}); \
                 reopen the file to go on with what reached the disk"
            ))),
        }
    }

    // ---------------------------------------------------------- replication

    /// Which history the writes belong to; see [`History`].
    pub fn history(&self) -> &History {
        &self.history
    }

    /// Starts a new history at the current change, under `id`, and takes
    /// writes from here on: a replica being promoted, or a primary about to
    /// have its first replica -- the root history is every database's and
    /// names none. `id` must be one no other database holds; the caller
    /// draws it at random.
    pub fn fork(&mut self, id: u64) -> Result<()> {
        self.set_history(self.history.forked(id, self.changes.seq()))?;
        // A copy promoted runs its schedules from here: its scheduler, which
        // ran none while it followed, looks at once.
        #[cfg(feature = "statements")]
        self.tell_schedules();
        Ok(())
    }

    /// Takes a primary's history, and from then on no write of its own:
    /// the writes arrive through [`Self::apply`].
    pub fn follow(&mut self, lineage: Vec<(u64, u64)>) -> Result<()> {
        self.set_history(History {
            lineage,
            following: true,
        })
    }

    fn set_history(&mut self, h: History) -> Result<()> {
        self.refuse_if_failed()?;
        if h == self.history {
            return Ok(());
        }
        // Not a write: it has no number, and no replica is sent it.
        let record = h.record();
        let r = self.sink_mut().append(&record);
        self.storage(r)?;
        *self.appended.get_mut() += record.len() as u64;
        self.dirty = true;
        self.history = h;
        Ok(())
    }

    /// Applies writes a primary made. `records` are what its write path
    /// appended to its file, whole and in order, and each is numbered as
    /// the change after this database's counter -- the number the primary
    /// gave it, when the two agree on where they stand
    /// ([`History::continues`]).
    ///
    /// Each record goes through the index upkeep the write path does and on
    /// to this database's own sink, so a replica's file holds the primary's
    /// records and reopens at the same change. The one thing that may come
    /// out different is the HNSW graph: the same vectors go in, in the same
    /// order, but not in the same batches, and the search is approximate
    /// either way.
    ///
    /// A record lands as a block does: applied whole in memory -- its
    /// vectors linked -- before the sink is handed it, every change it
    /// makes remembered before it is made, in a block's log
    /// ([`Block::remember_frame`]). One that fails, or a panic part way
    /// into one, puts it back whole, and with it those before it that wait
    /// on the graph's batch, so no reader ever meets part of a record: the
    /// counter where it was, the records landed before it kept. The sink's
    /// refusal of one puts back it and every record after it, and stops
    /// writes; from the sink call on a panic fails the database
    /// ([`Self::apply_unwound`]), the record in the sink's hands whole in
    /// memory and those after it put back ([`Handing`]). The watcher hears
    /// of the records landed however it ends ([`Waking`]).
    pub fn apply(&mut self, records: &[u8]) -> Result<usize> {
        self.refuse_if_failed()?;
        // A block open is its opener's, whose lock this is: the primary's
        // records are none of its writes, and their log is the spare's.
        if self.block.is_some() {
            return Err(Error::Query(
                "a block is open: a primary's writes wait for it".into(),
            ));
        }
        let g = Waking {
            before: self.changes.seq(),
            db: self,
        };
        let db = &mut *g.db;
        let applied = db.unwinding(|db| db.apply_records(records), Self::apply_unwound);
        // Every record not landed put back. `torn` reaches the last entry
        // alone, and acts on a frame's alone: a frame is read whole before
        // its entry, nothing after which can fail, and a schema change's
        // entry puts back what it built whatever `torn` says, so no error
        // leaves a write part way today. Kept for a step that can fail
        // added after a frame's entry -- its row put back whole, never
        // indexed twice -- at the cost of an error's put-back alone: its
        // last frame taken out of every index and put back in whole.
        if applied.is_err() {
            db.put_back_applied((0, 0), true);
        }
        // A large one's log let go of, as a large block's buffers are.
        if db.spare.was.capacity() > 1 << 10 || db.spare.marks.capacity() > 1 << 10 {
            db.spare = Block::default();
        }
        #[cfg(not(target_arch = "wasm32"))]
        db.hand_over_when_due();
        drop(g);
        applied
    }

    /// The writes `records` hold -- what a primary's feed carries, the
    /// first of them numbered `first` -- one at a time to `each`, numbered
    /// as the change counter numbered them, until `each` says to stop.
    /// Returns the number of the last write handed over, `first - 1` for
    /// none. A document is read by the schema of its collection as this
    /// database knows it, or as a create among the records made it; a
    /// collection known to neither -- made before them and dropped since --
    /// has its writes handed over without their documents. What a record
    /// holds that is no write (a graph, the history) is no change: the feed
    /// sends none of it.
    #[cfg(not(target_arch = "wasm32"))]
    #[deny(clippy::arithmetic_side_effects)]
    pub fn changes_in(
        &self,
        records: &[u8],
        first: u64,
        each: &mut dyn FnMut(Change) -> bool,
    ) -> Result<u64> {
        let mut d = ChangeWalk {
            known: self
                .collections
                .values()
                .map(|c| (c.id, Schema::clone(&c.schema)))
                .collect(),
            seq: first.saturating_sub(1),
            go: true,
            each,
        };
        let mut pos = 0;
        while pos < records.len() && d.go {
            let r = record_at(records, &mut pos)?;
            match r.kind {
                REC_CREATE | REC_DROP | REC_ALTER | REC_FIELDS | REC_STATEMENT | REC_DATA => {
                    d.record(r.kind, r.cid, r.body)?
                }
                REC_BLOCK => each_inner(r.body, &mut |kind, cid, inner| match d.go {
                    true => d.record(kind, cid, inner),
                    false => Ok(()),
                })?,
                _ => {}
            }
        }
        Ok(d.seq)
    }

    /// [`Self::unwound`] for [`Self::apply`]: before the sink call the
    /// records not landed put back, the last write whole; from it the
    /// database failed, the record in the sink's hands whole in memory --
    /// the file may hold it -- as a block landing is, and those after it
    /// put back as the panic left [`Handing`].
    #[cold]
    #[inline(never)]
    fn apply_unwound(&mut self) {
        if std::mem::take(&mut self.landing) {
            self.fail(&Error::Io(
                "a panic as a primary's records landed: what reached the file is unknown".into(),
            ));
            self.spare.marks.clear();
            self.spare.was.clear();
            return;
        }
        #[cfg(panic = "unwind")]
        let torn = std::thread::panicking();
        #[cfg(not(panic = "unwind"))]
        let torn = false;
        self.put_back_applied((0, 0), torn);
    }

    /// Puts back the records [`Self::apply`] applied and did not land from
    /// where `from` says their entries begin in the spare block's log --
    /// its undo entries and its stores' marks -- the last write first,
    /// whole where a panic may have stopped it (`torn`), as a block is put
    /// back; the entries before them, of records landed, let go of. Cold:
    /// the put-back of a record that did not land.
    #[cold]
    #[inline(never)]
    fn put_back_applied(&mut self, (was, marks): (usize, usize), torn: bool) {
        let mut log = std::mem::take(&mut self.spare.was);
        let mut stores = std::mem::take(&mut self.spare.marks);
        let mut rest = log.split_off(was.min(log.len()));
        log.clear();
        // A store is marked before each record's first write to it, so a
        // store may be marked more than once among them: taken back to
        // each, the latest first, it ends where it stood before the first.
        let from = marks.min(stores.len());
        stores[from..].reverse();
        self.rewind(&stores[from..], &mut rest, torn);
        // Their buffers kept.
        stores.clear();
        self.spare.marks = stores;
        self.spare.was = log;
    }

    /// The records `bytes` holds, each remembered in the spare block's log
    /// as it is applied -- what a block's `begin` would take and clear: no
    /// block opens while a replica applies -- and let go of as it lands. A
    /// `Block` of its own, taken from the spare and given back for every
    /// `apply` a follower makes, moved hundreds of bytes a record applied
    /// for buffers `apply` never fills, and its notes would have waited
    /// for a commit.
    #[deny(clippy::arithmetic_side_effects)]
    fn apply_records(&mut self, bytes: &[u8]) -> Result<usize> {
        self.spare.marks.clear();
        self.spare.was.clear();
        let mut batch = VectorBatch::default();
        let mut n = 0;
        let mut pos = 0;
        // The records applied and not landed yet -- the one being applied,
        // and those before it whose vectors wait in `batch` -- and their
        // writes, in the spare's buffer.
        let mut held: Vec<Applied> = Vec::new();
        let mut notes = std::mem::take(&mut self.spare.notes);
        notes.clear();
        while pos < bytes.len() {
            let r = record_at(bytes, &mut pos)?;
            // A record comes with the sum its primary wrote: one damaged on
            // the way, or read off a disk that lost part of it, is refused
            // rather than landed and written into this file whole.
            let trailer = match r.summed(bytes) {
                None => None,
                // Its claim is after its head, read from where it starts.
                #[allow(clippy::arithmetic_side_effects)]
                Some((head, true)) => r.claim_at.map(|c| (c - r.at, head)),
                Some((_, false)) => {
                    return Err(Error::Corrupt(format!(
                        "a record of the primary's at {} fails its checksum",
                        r.at
                    )))
                }
            };
            let Rec {
                kind: rec,
                cid,
                at: start,
                body,
                ..
            } = r;

            // The graph takes a batch as the graph stands before it: a
            // schema change needs it as it stands after, and ends it.
            if rec != REC_DATA && rec != REC_BLOCK && !batch.docs.is_empty() {
                self.index_batch(&mut batch);
            }
            let noted = notes.len();
            // Where its entries begin in the log: its stores are marked
            // anew, for it to be put back without those landed before it.
            let (was, marks) = (self.spare.was.len(), self.spare.marks.len());
            match rec {
                REC_CREATE | REC_DROP | REC_ALTER | REC_FIELDS | REC_STATEMENT => {
                    self.apply_schema(rec, cid, body, &mut notes)?
                }
                REC_DATA => self.apply_frames(cid, body, &mut batch, &mut notes, marks)?,
                // A block's records, whole: they came as one, and reach this
                // database's file as one.
                REC_BLOCK => each_inner(body, &mut |kind, cid, inner| {
                    if kind == REC_DATA {
                        return self.apply_frames(cid, inner, &mut batch, &mut notes, marks);
                    }
                    if !batch.docs.is_empty() {
                        self.index_batch(&mut batch);
                    }
                    self.apply_schema(kind, cid, inner, &mut notes)
                })?,
                other => {
                    return Err(Error::Corrupt(format!(
                        "record kind {other} is not a write"
                    )))
                }
            }
            // Applied whole, and not handed to the sink.
            #[cfg(test)]
            unwinding::panic_at("applied");
            // The notes only grow as a record applies.
            #[allow(clippy::arithmetic_side_effects)]
            held.push(Applied {
                start,
                end: pos,
                writes: notes.len() - noted,
                was,
                marks,
                trailer,
            });
            // Landed once its vectors are in the graph, as a block's are
            // linked before it lands. The batch goes on over the records
            // after it: linked a record at a time, a stream of single `put`s
            // would lose the batch's candidates found on every core.
            // The records landed, each a byte of them at least.
            #[allow(clippy::arithmetic_side_effects)]
            if batch.docs.is_empty() {
                n += self.land_applied(bytes, &mut held, &mut notes)?;
            }
        }
        if !batch.docs.is_empty() {
            self.index_batch(&mut batch);
        }
        // The records landed, each a byte of them at least.
        #[allow(clippy::arithmetic_side_effects)]
        {
            n += self.land_applied(bytes, &mut held, &mut notes)?;
        }
        self.spare.notes = notes;
        Ok(n)
    }

    /// The records `held` names -- applied whole, their vectors linked --
    /// handed to the sink in turn, each numbered as its last write, as the
    /// primary numbered it, and its writes noted on the feed; what puts
    /// them back is let go of. As a block landing: the sink's refusal of
    /// one puts it back, and every one after it, and stops writes; from
    /// its sink call through its notes a panic fails the database
    /// ([`Self::handing`]), the record whole in memory -- the file may
    /// hold it -- and those after it put back ([`Handing`]). The file
    /// holds those the sink took.
    #[deny(clippy::arithmetic_side_effects)]
    fn land_applied(
        &mut self,
        bytes: &[u8],
        held: &mut Vec<Applied>,
        notes: &mut Vec<(u32, DocId)>,
    ) -> Result<usize> {
        let mut noted = 0;
        let mut g = Handing {
            db: self,
            held: held.as_slice(),
            at: 0,
        };
        for (k, h) in g.held.iter().enumerate() {
            g.at = k;
            let db = &mut *g.db;
            let came = &bytes[h.start..h.end];
            // Short of `u64::MAX`, which its primary refused already.
            let seq = numbered(db.changes.seq(), h.writes as u64)?;
            #[cfg(not(target_arch = "wasm32"))]
            let at = *db.appended.get_mut();
            // Its claim this file's: the primary's says how far the
            // primary's file was durable, which this one may not be. Written
            // in place of it, as wide, and its sum carried on from the head
            // and body's -- none where this file's claim is wider -- and an
            // older primary's record framed as this version frames one, so
            // that a file this version writes holds no record without a sum
            // after one with.
            #[cfg(not(target_arch = "wasm32"))]
            let claim = db.claim(at);
            #[cfg(target_arch = "wasm32")]
            let claim = 0;
            let mut framed_anew = None;
            let r = match h.trailer {
                None => {
                    let r = record_at(came, &mut 0)?;
                    let fresh = framed_claiming(r.kind, r.cid, r.body, claim);
                    let r = db.handing().record(seq, &fresh);
                    framed_anew = Some(fresh);
                    r
                }
                Some((c, head)) => {
                    // Its sum held as it was applied: its claim at `c`, 1 to
                    // 4 bytes of it, then the sum, end it.
                    #[allow(clippy::arithmetic_side_effects)]
                    let (s, w) = (came.len() - SUM, came.len() - SUM - c);
                    let claim = if claim_width(claim) <= w { claim } else { 0 };
                    let mut trailer = [0u8; CLAIM_MAX + SUM];
                    trailer[..w].copy_from_slice(&claim.to_le_bytes()[..w]);
                    match trailer[..w] == came[c..s] {
                        true => db.handing().record(seq, came),
                        false => {
                            let sum = crc32c(head, &trailer[..w]);
                            // 4 bytes of claim at most, and the sum.
                            #[allow(clippy::arithmetic_side_effects)]
                            let end = w + SUM;
                            trailer[w..end].copy_from_slice(&sum.to_le_bytes());
                            let parts = [&came[..c], &trailer[..end]];
                            db.handing().record_parts(seq, came, &parts)
                        }
                    }
                }
            };
            if let Err(e) = db.storage(r) {
                // `g` puts back this one and those after it.
                db.landing = false;
                return Err(e);
            }
            // The frames went into the stores as the primary wrote them, and
            // the record into the file as it came but for its claim, or
            // framed anew around the same body.
            let record = framed_anew.as_deref().unwrap_or(came);
            // The writes landed since the last hand-over, each a byte the
            // file took at least; and the file's length, which no file
            // system takes to 2^63.
            #[cfg(not(target_arch = "wasm32"))]
            #[allow(clippy::arithmetic_side_effects)]
            if db.mapped {
                handover::note_record(&mut db.landed, &mut db.landed_bytes, at, record);
                db.landed_writes += h.writes as u64;
            }
            #[allow(clippy::arithmetic_side_effects)]
            {
                *db.appended.get_mut() += record.len() as u64;
            }
            db.dirty = true;
            // The held records' writes are the notes in turn: each record's
            // among them.
            #[allow(clippy::arithmetic_side_effects)]
            let its = &notes[noted..noted + h.writes];
            #[allow(clippy::arithmetic_side_effects)]
            {
                noted += h.writes;
            }
            // A replica takes what its primary landed, and marks what it
            // breaks broken, never refusing it ([`Self::read_statements`]).
            // Asked only of a replica holding statements: a block of 50 000
            // writes would be walked for none.
            #[cfg(feature = "statements")]
            let schema = !db.statements.is_empty() && its.iter().any(|n| n.1 == SCHEMA_MARK);
            for &(cid, id) in its {
                #[cfg(test)]
                unwinding::panic_at("notes");
                db.note(cid, id);
            }
            #[cfg(feature = "statements")]
            if schema {
                db.read_statements();
            }
            // Landed: a panic before the next one's sink call puts back
            // that one and those after it, and leaves the database as it
            // is -- this one in the file, on the feed and counted.
            db.landing = false;
        }
        std::mem::forget(g);
        self.spare.marks.clear();
        self.spare.was.clear();
        let n = held.len();
        held.clear();
        notes.clear();
        Ok(n)
    }

    /// A schema change from a primary -- a record of its own, or one of a
    /// block's -- made here as it was there, and noted in `notes`.
    #[deny(clippy::arithmetic_side_effects)]
    fn apply_schema(
        &mut self,
        kind: u8,
        cid: u32,
        body: &[u8],
        notes: &mut Vec<(u32, DocId)>,
    ) -> Result<()> {
        // Taken as the primary wrote it, its digest checked here. A slot's
        // mark is noted as the primary noted it, a write that changes
        // nothing read ([`crate::changes::SLOT_MARK`]), on collection 0
        // whatever the record's head said -- the ring tells a mark by its
        // collection first: no statement to read again after it.
        if kind == REC_STATEMENT {
            #[cfg(feature = "statements")]
            if body.first() == Some(&stored::OP_MARK) {
                notes.push((0, crate::changes::SLOT_MARK));
                return self.take_statement(body, true);
            }
            notes.push((cid, SCHEMA_MARK));
            return self.take_statement(body, true);
        }
        notes.push((cid, SCHEMA_MARK));
        // Each change remembered as the write path's is, for the record to
        // be put back whole where it does not land ([`Self::apply`]).
        if kind == REC_DROP {
            let name = self.named(cid).ok_or_else(|| missing(cid))?;
            let at = self.order.iter().position(|n| *n == name);
            let c = self.collections.remove(&name);
            self.order.retain(|n| *n != name);
            // Kept until the record lands, to come back if it does not.
            if let Some(c) = c {
                let at = at.unwrap_or(self.order.len());
                self.spare.was.push(Undo::Dropped(Box::new(c), at));
            }
            return Ok(());
        }
        // A field added, dropped or renamed, as the primary did it: the
        // primary checked the change, and the replica takes it.
        if kind == REC_FIELDS {
            let ch = FieldChange::decode(body)?;
            let name = self.named(cid).ok_or_else(|| missing(cid))?;
            let c = self.collections.get_mut(&name).unwrap();
            if !keeps_places(&c.schema, &ch) {
                return Err(crate::schema::places_moved(&name));
            }
            let before = c.schema.clone();
            let taken = c.alter_fields(&ch);
            // Before the index of a field added is built, as `alter
            // collection` remembers it.
            self.spare.was.push(Undo::Altered(
                cid,
                Box::new(Altered {
                    before,
                    op: ch.op,
                    field: ch.field.clone(),
                    to: ch.to.clone(),
                    taken,
                }),
            ));
            let c = self.collections.get_mut(&name).unwrap();
            if let (FIELD_ADD, Some(pos)) = (ch.op, c.schema.field_pos(&ch.field)) {
                build_index(c, pos)?;
            }
            return Ok(());
        }
        let schema = Schema::decode(body, &mut 0)?;
        if kind == REC_CREATE {
            if self.collections.contains_key(&schema.name) || self.named(cid).is_some() {
                return Err(Error::Corrupt(format!(
                    "collection `{}` is already here",
                    schema.name
                )));
            }
            // Below `u32::MAX`: a record naming it or one past it is
            // refused as it is read ([`unmade_collection`]).
            #[allow(clippy::arithmetic_side_effects)]
            {
                self.next_coll_id = self.next_coll_id.max(cid + 1);
            }
            let mut c = Collection::new(cid, schema);
            c.bound = self.statements.events_of(&c.schema.name);
            self.order.push(c.schema.name.clone());
            self.collections.insert(c.schema.name.clone(), c);
            self.spare.was.push(Undo::Created(cid));
            return Ok(());
        }
        let name = self.named(cid).ok_or_else(|| missing(cid))?;
        let c = self.collections.get_mut(&name).unwrap();
        let same_layout = c.schema.fields.len() == schema.fields.len()
            && c.schema.dropped == schema.dropped
            && c.schema
                .fields
                .iter()
                .zip(&schema.fields)
                .all(|(a, b)| a.name == b.name && a.ty == b.ty);
        if !same_layout {
            return Err(Error::Corrupt(format!(
                "a schema change moved the fields of `{name}`"
            )));
        }
        // `create index` adds one -- on a field, beside a field's other,
        // or on a path -- and anything else rebuilds them all. A field's
        // text index and its own are two: one added beside the other
        // leaves that one as it is.
        let mut added = true;
        let mut builds = Vec::new();
        for (i, (was, now)) in c.schema.fields.iter().zip(&schema.fields).enumerate() {
            if was.own_index() != now.own_index() {
                added &= *was.own_index() == IndexKind::None;
                builds.push((i, now.own_index().clone()));
            }
            if was.text_index() != now.text_index() {
                added &= was.text_index().is_none();
                builds.push((i, now.text_index().map_or(IndexKind::None, IndexKind::Text)));
            }
        }
        // The indexes it builds go where it does not land -- or, where it
        // builds them all again, those let go of here come back whole.
        #[cfg(not(target_arch = "wasm32"))]
        {
            let fields = &c.schema.fields;
            let built = builds.iter().filter(|_| added);
            let undo = Reindexed {
                before: c.schema.clone(),
                built: (built
                    .map(|(i, k)| (fields[*i].name.clone(), matches!(k, IndexKind::Text(_)))))
                .collect(),
                kept: (!added).then(|| Box::new(c.take_all_indexes())),
            };
            self.spare.was.push(Undo::Reindexed(cid, Box::new(undo)));
        }
        c.set_schema(SchemaCell::new(schema));
        if added {
            for (i, kind) in builds {
                build_kind(c, i, kind)?;
            }
            // A path's, and an index over several fields, built by the
            // first read.
            c.fit_paths();
            c.fit_composites();
        } else {
            c.reset_index_structures();
            for i in 0..c.schema.fields.len() {
                build_index(c, i)?;
            }
        }
        Ok(())
    }

    /// A data record's frames into collection `cid`, each through the index
    /// upkeep the write path does -- vectors into `batch`, which each frame
    /// that needs the graph as it stands after the ones before ends -- and
    /// each noted in `notes`. `since`: where the record's marks begin in
    /// the spare block's log, a store marked before the record's first
    /// write to it.
    #[deny(clippy::arithmetic_side_effects)]
    fn apply_frames(
        &mut self,
        cid: u32,
        body: &[u8],
        batch: &mut VectorBatch,
        notes: &mut Vec<(u32, DocId)>,
        since: usize,
    ) -> Result<()> {
        let cut = || Error::Corrupt("a write record cut short".into());
        let name = self.named(cid).ok_or_else(|| missing(cid))?;
        // Each frame's length held to a location's, a record at a time.
        #[cfg(target_pointer_width = "64")]
        if body.len() > crate::store::payload_most() {
            crate::store::frames_fit(body)?;
        }
        let mut p = 0;
        while p < body.len() {
            let at = p;
            let op = body[p];
            // Past the op, just read.
            #[allow(clippy::arithmetic_side_effects)]
            {
                p += 1;
            }
            let id = get_uvarint(body, &mut p)?;
            let plen = len_at!(body, &mut p);
            let end = p.checked_add(plen).ok_or_else(cut)?;
            let frame = body.get(at..end).ok_or_else(cut)?;
            let payload = &body[p..end];
            p = end;
            // Another collection's, or a document the batch holds: the
            // graph has to take the batch first.
            if !batch.docs.is_empty() && (cid != batch.cid || batch.ids.contains(&id)) {
                self.index_batch(batch);
            }
            #[cfg_attr(not(target_pointer_width = "64"), allow(unused_mut))]
            let mut c = self.collections.get_mut(&name).unwrap();
            // The row it writes over, read from where it is, and the one it
            // writes, read from the frame: a frame that does not read -- a
            // payload no document, an op neither a put nor a del -- is
            // refused before it changes anything. Read from the store once
            // the frame was in, a payload that did not read was refused
            // with the row before it still in its indexes, which the
            // put-back indexed again (its words counted twice); and an op
            // of neither took the row out of its indexes, the store still
            // holding it.
            let was = c.store.loc(id);
            let old = match was {
                Some(at) => Some(c.store.read_at(&c.schema, id, at)?),
                None => None,
            };
            let new = match op {
                // Read as a write made it: a value at every place up to the
                // last field, and none past it -- one written by other
                // places than this copy holds is refused before anything
                // reads it a field off.
                OP_PUT => {
                    crate::store::written_id(id)?;
                    Some(c.schema.read_written(id, payload)?)
                }
                OP_DEL => None,
                other => {
                    return Err(Error::Corrupt(format!(
                        "a write op {other} is neither a put nor a del"
                    )))
                }
            };
            // Its primary took it, and judges its nodes alone: a graph here
            // counts its own tombstones, which the primary's may not hold.
            // Only where a graph may have no node left, the batch's
            // documents counted whole, is room looked for, out of line.
            #[cfg(target_pointer_width = "64")]
            if let (Some(doc), true) = (&new, c.crowded(batch.docs.len())) {
                self.room_applied(&name, batch, doc)?;
                c = self.collections.get_mut(&name).unwrap();
            }
            // Remembered before the frame changes anything, as a write is
            // ([`Block::remember`]): a panic in its upkeep of the indexes
            // puts it back whole, and the record with it.
            self.spare.remember_frame(cid, id, was, c, since);
            c.store.append_frame(op, id, frame, plen);
            if let Some(old) = &old {
                c.unindex_doc(old, new.as_ref());
            }
            if let Some(doc) = new {
                c.index_scalar(&doc, old.as_ref());
                if !c.vectors.is_empty() {
                    batch.cid = cid;
                    batch.ids.insert(id);
                    batch.docs.push(doc);
                }
            }
            notes.push((cid, id));
        }
        Ok(())
    }

    /// Room for document `doc` of a primary's frame, landing in collection
    /// `name`, where a graph of it may have no node left
    /// ([`Collection::crowded`]). The primary took the write: what this
    /// copy lands is what its primary took, never judged again by a count
    /// that is this copy's -- its tombstones, a compact its primary made
    /// and it did not, or a put-back left. So the vectors waiting in
    /// `batch` go into the graph first, and what is counted is what the
    /// graph holds; a graph with no node for a vector its row does not hold
    /// ([`VectorIndex::holds`]) that holds tombstones is made again from the
    /// rows without them ([`build_graph`]), as a compact makes it; and only
    /// a graph whose live vectors leave no node for it is damage, a write no
    /// primary takes. At the bound alone.
    #[cfg(target_pointer_width = "64")]
    #[cold]
    #[inline(never)]
    fn room_applied(&mut self, name: &str, batch: &mut VectorBatch, doc: &Document) -> Result<()> {
        if !batch.docs.is_empty() {
            self.index_batch(batch);
        }
        let c = self.collections.get_mut(name).unwrap();
        for pos in 0..c.schema.fields.len() {
            let IndexKind::Vector(spec) = c.schema.fields[pos].index else {
                continue;
            };
            let field = c.schema.fields[pos].name.clone();
            let room = |c: &Collection| {
                c.vectors
                    .get(&field)
                    .is_none_or(|ix| match doc.get(&field) {
                        Some(Value::Vector(v)) => {
                            crate::vector::takes_node(ix.nodes(), 0) || ix.holds(doc.id, &v[..])
                        }
                        _ => true,
                    })
            };
            if room(c) {
                continue;
            }
            if c.vectors.get(&field).is_some_and(|ix| ix.dead() > 0) {
                // Its live vectors past the bound, which a primary's graph
                // held: damage, as below.
                build_graph(c, pos, spec).map_err(as_damage)?;
                if room(c) {
                    continue;
                }
            }
            return Err(Error::Corrupt(format!(
                "the primary's write of document {} places a node in field `{field}`'s \
                 graph, whose live vectors hold all {} of its nodes: a write no primary takes",
                doc.id,
                crate::vector::MAX_NODES
            )));
        }
        Ok(())
    }

    /// The name of the collection with id `cid`.
    fn named(&self, cid: u32) -> Option<String> {
        self.order
            .iter()
            .find(|n| self.collections[*n].id == cid)
            .cloned()
    }

    fn index_batch(&mut self, batch: &mut VectorBatch) {
        if let Some(name) = self.named(batch.cid) {
            if let Some(c) = self.collections.get_mut(&name) {
                c.index_vectors_batch(&batch.docs);
            }
        }
        batch.docs.clear();
        batch.ids.clear();
    }

    /// Replaces everything with `fresh` -- a database loaded from `image` --
    /// and rewrites the sink with the image: what a replica does when its
    /// primary no longer holds the writes it missed. The sink, the watcher,
    /// the plugins and the change ring's size stay. The ring's marks do not,
    /// so every subscriber reseeds.
    /// How many images [`Self::adopt`] took. What was read from the database
    /// is stale when this moves, whatever the change counter says: an image
    /// can land on the very change the old contents stood at.
    pub fn adoptions(&self) -> u64 {
        self.adoptions
    }

    pub fn adopt(&mut self, fresh: Database, image: &[u8]) -> Result<()> {
        self.refuse_if_failed()?;
        let r = self.sink_mut().rewrite(image);
        self.storage(r)?;
        *self.appended.get_mut() = image.len() as u64;
        #[cfg(not(target_arch = "wasm32"))]
        self.forget_landed();
        self.take_contents(fresh);
        // The image is the file now: a mapped database reads the documents
        // from there rather than holding the copy it was handed. Written
        // elsewhere, it is walked to find them.
        #[cfg(not(target_arch = "wasm32"))]
        self.repoint(None, &[])?;
        self.dirty = false;
        if let Some(w) = &self.watcher {
            w.notify(self.changes.seq());
        }
        Ok(())
    }

    /// Whether the documents are read where they lie in the file mapped,
    /// rather than held in memory (`fs::open_in_memory`, a server's
    /// `--no-mmap`): how an image taken for this database is loaded
    /// ([`Self::from_side`]).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn is_mapped(&self) -> bool {
        self.mapped
    }

    /// Where an image taken for this database from elsewhere is written as
    /// it arrives ([`Sink::image_side`]): `None` where its sink has no file,
    /// and the image is taken in memory ([`Self::adopt`]).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn image_side(&self) -> Option<std::path::PathBuf> {
        self.sink
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .image_side()
    }

    /// The database an image written whole into `side` holds -- a replica's
    /// of its primary, its follow record after it, synced -- loaded as a
    /// database held as `mapped` says: its documents read where they lie in
    /// the file, which is the database's own once [`Self::adopt_side`]
    /// renames it in, what is derived from them alone built in memory; or
    /// read into memory, where the database is held there. An image cut
    /// short of a whole record is refused: one is whole, or none.
    #[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
    pub fn from_side(side: &mut crate::fs::SideFile, mapped: bool) -> Result<Database> {
        let len = ImageOut::at(side);
        let mut fresh = Database::new();
        let whole = match mapped {
            true => fresh.load_mapped(side.map()?)?,
            false => fresh.load(&side.read_back()?)?,
        };
        if (whole as u64) < len {
            return Err(Error::Corrupt(format!(
                "the image is cut short: the record at byte {whole} runs past its end, {len}"
            )));
        }
        Ok(fresh)
    }

    /// [`Self::adopt`] of an image taken into the file beside this one
    /// ([`Self::image_side`]) as it arrived and loaded from there
    /// ([`Self::from_side`]): the sink renames it into the file's place
    /// ([`Sink::adopt`], as a `compact` beside the database puts its file
    /// there: held to its handle's name, the file's mode, the sync log
    /// forgotten, the directory synced), and the stores `fresh` read from it
    /// stand, their file the database's now. Nothing is written under the
    /// lock but the rename, and nothing walked: taken in memory, the image
    /// was written to disk here whole and every record head walked again.
    /// Refused, the file is as it was, and `side` goes as it drops. The
    /// file renamed in is the one the follower wrote, the stores `fresh`
    /// read map: another put at its name since is refused before the sink
    /// is asked, the database as it was and taking writes, and the sink
    /// holds the rename to the side's own handle after ([`Sink::adopt`]) --
    /// on Windows by its file index, until the image review's second round
    /// held by nothing.
    #[cfg(all(feature = "std-fs", any(unix, windows), target_pointer_width = "64"))]
    pub fn adopt_side(&mut self, fresh: Database, mut side: crate::fs::SideFile) -> Result<()> {
        self.refuse_if_failed()?;
        crate::fs::still_named(side.file(), side.path())?;
        let r = self.sink_mut().adopt(side.path(), side.file());
        self.storage(r)?;
        side.adopted();
        *self.appended.get_mut() = ImageOut::at(&side);
        self.forget_landed();
        self.take_contents(fresh);
        self.dirty = false;
        if let Some(w) = &self.watcher {
            w.notify(self.changes.seq());
        }
        Ok(())
    }

    /// What [`Self::adopt`] and [`Self::adopt_side`] take of `fresh`: its
    /// collections, history and statements, its change ring under this
    /// one's size; the sink, the watcher and the plugins stay.
    fn take_contents(&mut self, fresh: Database) {
        let cap = self.changes.capacity();
        self.collections = fresh.collections;
        self.order = fresh.order;
        self.next_coll_id = fresh.next_coll_id;
        self.history = fresh.history;
        self.statements = fresh.statements;
        // Runs of a history the image need not continue: a following
        // database runs none, and marks none.
        #[cfg(feature = "statements")]
        {
            self.marks = fresh.marks;
            self.pending = None;
        }
        self.rebind();
        self.changes = fresh.changes;
        self.changes.set_capacity(cap);
        self.adoptions += 1;
        // Every collection is another now, whatever its name and id: a
        // maintenance running beside it -- a replica's compact -- would put
        // back what it copied before the image came.
        self.tails
            .get_mut()
            .unwrap_or_else(|e| e.into_inner())
            .all_changed();
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.kept = 0;
        }
    }

    // ---------------------------------------------------------------- blocks

    /// What decides whether a write may land: a router's lease the node
    /// holds, on a node that takes one. `None` takes every write.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn set_fence(&mut self, fence: Option<Fence>) {
        self.fence = fence;
    }

    /// The fence's refusal, when it has one ([`Self::set_fence`]): what a
    /// server's scheduler asks before a run, and after one refused as
    /// [`Error::ReadOnly`] to tell a lapsed lease's refusal -- the slot left
    /// due to the tenant's next primary -- from a hook's, which marks it
    /// (`fennec_http::schedule`).
    pub fn fenced(&self) -> Result<()> {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(f) = &self.fence {
            return f().map_err(Error::ReadOnly);
        }
        Ok(())
    }

    /// Whether a block of writes is open ([`Self::begin`]).
    pub fn in_block(&self) -> bool {
        self.block.is_some()
    }

    /// The writes the open block holds so far, 0 with none open: whether a
    /// statement run in it wrote, where its answer cannot say -- a call's
    /// is its last statement's alone (`fennec_http::waits`).
    pub fn block_writes(&self) -> usize {
        self.block.as_ref().map_or(0, |b| b.heads.len())
    }

    /// Opens a block: the writes from here to [`Self::commit`] land whole or
    /// not at all, and [`Self::rollback`] puts them back. The database is
    /// the block's alone meanwhile, as it is a statement's -- whoever opens
    /// one holds the write lock until it ends. Reads in it see its writes.
    pub fn begin(&mut self) -> Result<()> {
        if self.block.is_some() {
            return Err(Error::Query("a block is open already".into()));
        }
        self.open_block();
        if let Some(b) = &mut self.block {
            b.defers = true;
        }
        Ok(())
    }

    fn open_block(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        if self.behind {
            self.hand_over_before();
        }
        self.block = Some(std::mem::take(&mut self.spare).cleared());
    }

    /// Lands the open block as one record -- written whole or cut off whole
    /// by a crash -- numbered as its last write, and notes its writes on the
    /// change feed, where a subscriber sees them all at once. When the sink
    /// refuses it, the block is put back, and the database takes no more
    /// writes (see `failed`).
    pub fn commit(&mut self) -> Result<()> {
        self.whole(Self::commit_open)
    }

    fn commit_open(&mut self) -> Result<()> {
        // Linked before it lands, so that a block put back after all -- a
        // lapsed lease, a refused append -- is put back as any other.
        if DEFERS {
            self.link_waiting(1);
        }
        let Some(mut b) = self.block.take() else {
            return Ok(());
        };
        if b.heads.is_empty() {
            self.spare(b);
            return Ok(());
        }
        // The marks of runs that wrote nothing ride the first block that
        // lands, as its last records: a block put back keeps them pending.
        #[cfg(feature = "statements")]
        if self.pending.is_some() {
            self.carry_pending(&mut b);
        }
        // Out of `self.block` from here, so held by `Unlanded` for a panic
        // unwinding out of a check the server plugged in -- the fence, a
        // quota: dropped with nothing more, it left its writes in memory and
        // in no record. Refused, the sink's refusal too, it is put back here.
        let g = Unlanded {
            db: self,
            b: &mut b,
        };
        let landed = g.db.land(&mut *g.b);
        std::mem::forget(g);
        let len = match landed {
            Ok(len) => len,
            Err(e) => {
                self.landing = false;
                self.undo(b);
                return Err(e);
            }
        };
        // The record is the sink's: a panic from here to the block's end --
        // its notes on the feed, the watcher, the handover -- fails the
        // database (`landing`, [`Self::unwound`]), as one inside the sink
        // does.
        *self.appended.get_mut() += len as u64;
        self.dirty = true;
        #[cfg(feature = "statements")]
        if self.pending.is_some() {
            self.landed_pending();
        }
        #[cfg(not(target_arch = "wasm32"))]
        let before = self.changes.seq();
        for &(cid, id) in &b.notes {
            #[cfg(test)]
            unwinding::panic_at("notes");
            self.note(cid, id);
        }
        // Now, not at the next block's start: a collection the block dropped
        // is held here until then.
        b.was.clear();
        self.spare(b);
        if let Some(w) = &self.watcher {
            #[cfg(not(target_arch = "wasm32"))]
            w.landed(self, before);
            #[cfg(target_arch = "wasm32")]
            w.notify(self.changes.seq());
        }
        #[cfg(not(target_arch = "wasm32"))]
        self.hand_over_when_due();
        #[cfg(test)]
        unwinding::panic_at("end");
        self.landing = false;
        Ok(())
    }

    /// The open block's record, asked of what may refuse it and handed to
    /// the sink: its length once the sink took it. Refused, the caller puts
    /// the block back.
    fn land(&mut self, b: &mut Block) -> Result<usize> {
        // The module short of memory lands no block that adds (`room.rs`).
        #[cfg(target_arch = "wasm32")]
        if room::short() && self.grows(b, 0) {
            return Err(room::refused());
        }
        // A schema change that breaks a named statement, against the
        // schema the block leaves: refused naming it, or marked broken. A
        // look at a table that is empty for every other block.
        #[cfg(feature = "statements")]
        if !self.statements.is_empty() {
            self.statements_hold(b)?;
        }
        // The lease may have lapsed since the block's first write was let
        // through: a block that lands after it would be a write the tenant's
        // next primary never sees.
        self.fenced()?;
        // Its last change number short of `u64::MAX` ([`numbered`]): a
        // check and a branch a block, its refusal putting the block back.
        let seq = numbered(self.changes.seq(), b.heads.len() as u64)?;
        #[cfg(not(target_arch = "wasm32"))]
        let at = *self.appended.get_mut();
        // How far the file was durable as the record goes in, asked once:
        // an fsync that completes meanwhile on another thread would make
        // the quota's length another than the record's.
        #[cfg(not(target_arch = "wasm32"))]
        let claim = self.claim(at);
        #[cfg(target_arch = "wasm32")]
        let claim = 0;
        // A block that spilled lands as the spills it names and the rest.
        #[cfg(not(target_arch = "wasm32"))]
        let land = match b.spilled.is_empty() {
            true => None,
            false => Some(Self::land_record(b, claim)),
        };
        // A quota is asked with the record's length to the byte, before any
        // of it reaches the file (`limit.rs`).
        #[cfg(not(target_arch = "wasm32"))]
        if self.limit.is_some() {
            let adds = land.as_ref().map_or_else(|| b.record_len(claim), Vec::len);
            let grows = b.grew || self.grows(b, b.spilled_writes);
            let writes = self.app_writes(b, b.spilled_writes);
            self.limited(grows, adds as u64, writes)?;
        }
        #[cfg(not(target_arch = "wasm32"))]
        let landed = land.map(|record| {
            let r = self.land_spilled(b, seq, at, &record);
            (r, record.len())
        });
        #[cfg(target_arch = "wasm32")]
        let landed = None;
        let (r, len) = if let Some(landed) = landed {
            landed
        } else {
            #[cfg(not(target_arch = "wasm32"))]
            let writes = b.notes.len() as u64;
            let record = b.record(claim);
            #[cfg(target_arch = "wasm32")]
            if record.is_empty() {
                return Err(room::refused());
            }
            let r = self.handing().record(seq, &record);
            // Where its frames are in the file, for the handover: the
            // stores hold them as the record does.
            #[cfg(not(target_arch = "wasm32"))]
            if r.is_ok() && self.mapped {
                handover::note_record(&mut self.landed, &mut self.landed_bytes, at, &record);
                self.landed_writes += writes;
            }
            (r, record.len())
        };
        // The module's journal refuses a record its memory has no room for
        // before it takes any of it (fennec-wasm's `JournalSink`): the
        // block is put back, the journal as it was, and no storage error
        // stops the writes after it.
        #[cfg(target_arch = "wasm32")]
        if let Err(e @ Error::Quota(_)) = r {
            return Err(e);
        }
        self.storage(r)?;
        Ok(len)
    }

    /// The sink, handed the record of the block [`Self::commit`] lands:
    /// from here to the block's end a panic fails the database
    /// ([`Self::unwound`]) rather than put the block back. The file may
    /// hold the record, part of it or none, which no one can tell, and the
    /// counter is behind it until the block's notes are on the feed: a
    /// block put back here and the next one landing took the change
    /// numbers the file held already.
    #[inline(always)]
    pub(super) fn handing(&mut self) -> &mut Box<dyn Sink> {
        #[cfg(test)]
        unwinding::panic_at("before");
        self.landing = true;
        #[cfg(test)]
        unwinding::panic_at("sink");
        self.sink_mut()
    }

    /// `f`, a write -- a statement, a block of them, a commit -- after which
    /// no block stays open half way: a panic unwinding out of it, from a
    /// hook (a scoped token's `Check`, a quota's), a function or the engine
    /// itself, puts back the block it finds open as a failed write's is,
    /// whoever opened it -- the panic unwinds through its opener too, which
    /// never commits it -- and lets go of the rows it woke. A server takes
    /// a lock a panic poisoned as it stands (`fennec_http::held`): left
    /// open, the block's writes were read as landed and the next lone
    /// statement ran in it, its own writes never landing either.
    #[inline(always)]
    fn whole<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        self.unwinding(f, Self::unwound)
    }

    /// `f`, and `on` where a panic unwinds out of it: a guard forgotten on
    /// the way out, so that a write pays nothing for it, and the browser
    /// module, which aborts on a panic, carries none of `on` (a
    /// `catch_unwind` and its resume were 0.4 KB of it).
    #[inline(always)]
    fn unwinding<T>(&mut self, f: impl FnOnce(&mut Self) -> T, on: fn(&mut Self)) -> T {
        let g = Unwinding(self, on);
        let r = f(&mut *g.0);
        std::mem::forget(g);
        r
    }

    /// What a panic in a compact's rewrite leaves ([`Self::compact`]):
    /// the stores compacted in memory, some perhaps pointed at a new file
    /// and others at the old one. Stopped as a storage error stops writes,
    /// which an open reads back as the file holds them.
    #[cold]
    #[inline(never)]
    fn compact_unwound(&mut self) {
        self.fail(&Error::Io(
            "a panic as a compact rewrote the file: what the stores point at is unknown".into(),
        ));
    }

    #[cold]
    #[inline(never)]
    fn unwound(&mut self) {
        // Past the sink call, the record is in the file or not, and the
        // counter behind it: stopped as a storage error stops writes, so
        // that no block takes its numbers before the file is opened again.
        if std::mem::take(&mut self.landing) {
            self.fail(&Error::Io(
                "a panic as a block landed: what reached the file is unknown".into(),
            ));
        }
        self.rollback();
        #[cfg(feature = "statements")]
        self.settle_woken();
    }

    /// Puts the open block's writes back: every store as it stood before
    /// the block's first write to it, and every document it wrote out of
    /// the indexes, the version before it back in. Nothing reached the sink
    /// or the feed, so there is nothing else to undo. Ids a block handed out
    /// are handed out again.
    pub fn rollback(&mut self) {
        if let Some(b) = self.block.take() {
            self.undo(b);
        }
    }

    fn undo(&mut self, mut b: Block) {
        let marks = std::mem::take(&mut b.marks);
        // Put back while a panic unwinds -- by `unwound`, `Unlanded`, or
        // the server's and the native library's `Writing` -- the last
        // write may have stopped anywhere in its upkeep of the indexes. A
        // build that aborts on a panic, the browser module's, never asks.
        #[cfg(panic = "unwind")]
        let torn = std::thread::panicking();
        #[cfg(not(panic = "unwind"))]
        let torn = false;
        self.rewind(&marks, &mut b.was, torn);
        if DEFERS {
            let mut waiting = std::mem::take(&mut b.waiting);
            self.forget_waiting(&mut waiting);
        }
        self.spare(b);
    }

    /// Keeps a block's buffers for the next one, a large block's let go of
    /// now: a node holds one of these for every database it has open, and
    /// let go of only as the next block began, a COPY of 50 000 768-dim rows
    /// held its 154 MB of frames for as long as nothing else was written.
    fn spare(&mut self, b: Block) {
        self.spare = match b.frames.capacity() > 1 << 16 || b.was.capacity() > 1 << 10 {
            true => Block::default(),
            false => b,
        };
    }

    /// Puts back the writes `undo` holds, the last first, and takes each
    /// store `marks` names back to its mark: what a block wrote. Taken off the end one at a time: a
    /// drain of the log was 0.5 KB of the browser module. `torn`: a panic
    /// may have stopped the last write part way, which is put back whole
    /// rather than by what it changed ([`Collection::put_back_torn`]).
    fn rewind(
        &mut self,
        marks: &[(u32, crate::store::Mark)],
        undo: &mut Vec<Undo>,
        #[cfg_attr(not(panic = "unwind"), allow(unused_mut))] mut torn: bool,
    ) {
        // The collection the last document was of: a block's writes come in
        // runs of one collection.
        let mut of: Option<(u32, String)> = None;
        let mut rebound = false;
        // Whether every vector put back found its node.
        #[cfg(target_pointer_width = "64")]
        let mut whole = true;
        while let Some(u) = undo.pop() {
            // Only the last write can have been stopped: every write before
            // it in the block ended.
            #[cfg(panic = "unwind")]
            let last = std::mem::take(&mut torn);
            #[cfg(not(panic = "unwind"))]
            let _ = torn;
            match u {
                // Each write on its own, the last first: its document out of
                // the indexes, and the one it replaced pointed at and put
                // back in -- 3.0 ms for a block of 50 000 writes. Put back an
                // id at a time, the first of each id's writes had to be
                // found: searching the ids so far for each, those writes took
                // 402 ms under the write lock, and sorted, the sort was 4.6 KB
                // of the browser module. An id written again in the block is
                // put back again, natively given the node each write took
                // from it (`put_back_doc`), in the browser its vector placed
                // and linked again each time.
                Undo::Doc(cid, id, loc) => {
                    if of.as_ref().is_none_or(|(c, _)| *c != cid) {
                        of = self.named(cid).map(|n| (cid, n));
                    }
                    let Some((_, name)) = &of else {
                        continue;
                    };
                    let c = self.collections.get_mut(name).unwrap();
                    let now = c.store.read(&c.schema, id).ok().flatten();
                    c.store.point(id, loc);
                    let before = c.store.read(&c.schema, id).ok().flatten();
                    #[cfg(all(panic = "unwind", target_pointer_width = "64"))]
                    if last {
                        whole &= c.put_back_torn(id, now.as_ref(), before.as_ref());
                        continue;
                    }
                    #[cfg(all(panic = "unwind", not(target_pointer_width = "64")))]
                    if last {
                        c.put_back_torn(id, now.as_ref(), before.as_ref());
                        continue;
                    }
                    if let Some(now) = &now {
                        // Natively the block's own nodes go out first, off
                        // the tombstones a put-back finds; the removal
                        // finds none left to take.
                        #[cfg(target_pointer_width = "64")]
                        c.vectors_back(id, before.as_ref());
                        c.unindex_doc(now, before.as_ref());
                    }
                    if let Some(before) = &before {
                        #[cfg(target_pointer_width = "64")]
                        {
                            whole &= c.put_back_doc(before, now.as_ref());
                        }
                        #[cfg(not(target_pointer_width = "64"))]
                        c.index_doc(before, now.as_ref());
                    }
                }
                // Everything after it was put back before it, so its name is
                // the last, where it went.
                Undo::Created(cid) => {
                    if let Some(name) = self.order.pop() {
                        debug_assert_eq!(self.collections[&name].id, cid);
                        self.collections.remove(&name);
                    }
                    self.next_coll_id = cid;
                    of = None;
                }
                Undo::Dropped(c, at) => {
                    let name = c.schema.name.clone();
                    self.order.insert(at.min(self.order.len()), name.clone());
                    self.collections.insert(name, *c);
                    of = None;
                    rebound = true;
                }
                Undo::Indexed(cid, pos, beside) => {
                    if let Some(name) = self.named(cid) {
                        let c = self.collections.get_mut(&name).unwrap();
                        let field = &mut SchemaCell::make_mut(&mut c.schema).fields[pos];
                        let f = field.name.clone();
                        // What it kept before the one built: its own index
                        // beside the text one that goes, or the text one,
                        // its own again, beside the own one that goes.
                        let text = field.beside.take();
                        if !beside {
                            field.index = text.map_or(IndexKind::None, IndexKind::Text);
                        }
                        let kept = text.filter(|_| !beside).and_then(|_| c.texts.remove(&f));
                        match beside {
                            true => drop(c.texts.remove(&f)),
                            false => drop(c.take_indexes(&f)),
                        }
                        if let Some(ix) = kept {
                            c.texts.insert(f, ix);
                        }
                    }
                }
                Undo::PathIndexed(cid, path) => {
                    if let Some(name) = self.named(cid) {
                        let c = self.collections.get_mut(&name).unwrap();
                        if let Some(at) = c.schema.paths.iter().position(|p| p.name == path) {
                            SchemaCell::make_mut(&mut c.schema).paths.remove(at);
                        }
                        c.fit_paths();
                    }
                }
                // The schema as it was, then the indexes: a field added has
                // its index taken off, a dropped one's put back, and a
                // renamed one's moved back to the name it had.
                Undo::Altered(cid, a) => {
                    if let Some(name) = self.named(cid) {
                        let c = self.collections.get_mut(&name).unwrap();
                        let Altered {
                            before,
                            op,
                            field,
                            to,
                            taken,
                        } = *a;
                        c.store.set_dropped(&before.dropped);
                        c.set_schema(before);
                        match op {
                            FIELD_ADD => drop(c.take_indexes(&field)),
                            FIELD_DROP => c.put_indexes(&field, taken),
                            FIELD_TTL => {}
                            _ => {
                                let t = c.take_indexes(&to);
                                c.put_indexes(&field, t);
                            }
                        }
                        c.fit_paths();
                        c.fit_composites();
                    }
                }
                Undo::Composed(cid, made) => {
                    if let Some(name) = self.named(cid) {
                        let c = self.collections.get_mut(&name).unwrap();
                        let comps = &mut SchemaCell::make_mut(&mut c.schema).composites;
                        if let Some(at) = comps.iter().rposition(|o| o.name() == made) {
                            comps.remove(at);
                        }
                        c.fit_composites();
                    }
                }
                #[cfg(feature = "statements")]
                Undo::Statements(t) => {
                    self.statements = t;
                    rebound = true;
                }
                #[cfg(feature = "statements")]
                Undo::Mark(m) => {
                    let (name, was) = *m;
                    match was {
                        Some(was) => drop(self.set_mark(name, was)),
                        None => self.marks.retain(|m| m.0 != name),
                    }
                }
                Undo::Uncomposed(cid, at, b) => {
                    if let Some(name) = self.named(cid) {
                        let c = self.collections.get_mut(&name).unwrap();
                        let at = at.min(c.composites.len());
                        SchemaCell::make_mut(&mut c.schema)
                            .composites
                            .insert(at, b.0.clone());
                        c.composites.insert(at, *b);
                    }
                }
                // The schema before, then its indexes: those let go of back
                // whole, or those built taken off -- a field's own, or its
                // text one alone -- and its paths' and its indexes over
                // several fields made to match it, as an alter's are.
                #[cfg(not(target_arch = "wasm32"))]
                Undo::Reindexed(cid, r) => {
                    if let Some(name) = self.named(cid) {
                        let c = self.collections.get_mut(&name).unwrap();
                        let Reindexed {
                            before,
                            built,
                            kept,
                        } = *r;
                        c.set_schema(before);
                        match kept {
                            Some(ix) => c.put_all_indexes(*ix),
                            None => {
                                for (field, text) in built {
                                    let t = c.texts.remove(&field);
                                    if !text {
                                        drop(c.take_indexes(&field));
                                        if let Some(t) = t {
                                            c.texts.insert(field, t);
                                        }
                                    }
                                }
                                c.fit_paths();
                                c.fit_composites();
                            }
                        }
                    }
                }
            }
        }
        // A collection back, or the table as it was: each mask from the
        // table the block leaves -- a dropped collection came back with
        // the byte it had, under a table the block may have changed after.
        if rebound {
            self.rebind();
        }
        for &(cid, mark) in marks {
            if let Some(name) = self.named(cid) {
                let c = self.collections.get_mut(&name).unwrap();
                c.store.rewind(mark);
                #[cfg(target_pointer_width = "64")]
                c.graphs_put_back();
            }
        }
        // A vector no node was found for, left out of its graph: a graph
        // made again in the middle of the writes put back (a replica's
        // room, `room_applied`) that could not be made again from the rows
        // (`Collection::room_for`). Stopped as a storage error stops writes,
        // so that what the graph holds is the rows' again once the file is
        // opened; the rest is put back, never left half way.
        #[cfg(target_pointer_width = "64")]
        if !whole {
            self.fail(&Error::Io(
                "a write put back found no node left for a vector its graph held: \
                 open the file again"
                    .into(),
            ));
        }
    }

    /// Runs `stmts` as one block: every write in it lands, as one record,
    /// or none does, and a read in it sees the writes before it. What each
    /// answered; or where it stopped and why, nothing of it applied. A
    /// schema change or a compact is refused in a block of more than one --
    /// it runs on its own ([`Statement::fits_block`]). A `put` of many
    /// documents is a block of its own ([`Self::execute_with`]).
    pub fn execute_block(
        &mut self,
        stmts: &[(&Statement, &[Value])],
    ) -> std::result::Result<Vec<Response>, (usize, Error)> {
        self.whole(|db| db.execute_many(stmts))
    }

    fn execute_many(
        &mut self,
        stmts: &[(&Statement, &[Value])],
    ) -> std::result::Result<Vec<Response>, (usize, Error)> {
        #[cfg(not(target_arch = "wasm32"))]
        self.disarm();
        #[cfg(feature = "statements")]
        self.settle_woken();
        if let Some(i) = stmts.iter().position(|(s, _)| !s.fits_block()) {
            return Err((
                i,
                Error::Query(
                    "create, drop, create index and compact run on their own, not in a block"
                        .into(),
                ),
            ));
        }
        if let Some(i) = stmts.iter().position(|(s, _)| !self.reads(s)) {
            self.may_start().map_err(|e| (i, e))?;
        }
        let outer = self.block.is_some();
        if !outer {
            self.open_block();
        }
        let mut out = Vec::with_capacity(stmts.len());
        for (i, (stmt, params)) in stmts.iter().enumerate() {
            #[cfg(not(target_arch = "wasm32"))]
            self.offer(i);
            let r = self.run_one(stmt, params);
            #[cfg(not(target_arch = "wasm32"))]
            {
                self.ready_at = None;
            }
            match r {
                Ok(r) => out.push(r),
                Err(e) => {
                    if !outer {
                        self.rollback();
                    }
                    return Err((i, e));
                }
            }
        }
        if !outer {
            self.commit()
                .map_err(|e| (stmts.len().saturating_sub(1), e))?;
        }
        Ok(out)
    }

    /// The statement bound to writes that refused the last write, with the
    /// words its refusal is told after: in a build without named
    /// statements -- the browser module -- none, since it runs no binding.
    #[cfg(not(feature = "statements"))]
    #[inline(always)]
    pub fn refused_by(&self, _: &Error) -> Option<(&str, String)> {
        None
    }

    /// One statement as a block runs it: its reads refused for collation
    /// data the module has not been handed.
    fn run_one(&mut self, stmt: &Statement, params: &[Value]) -> Result<Response> {
        #[cfg_attr(not(feature = "statements"), allow(unused_mut))]
        let mut out = self.execute_inner(stmt, params);
        // The statements bound to its rows' writes, run as it ends -- its
        // rows, hooks and `require` behind it -- and before its block is
        // due to spill: what it woke lands with it or nothing does. A
        // statement that woke no row, after one no binding refused, looks
        // at a byte, and nothing else of a binding's as it starts. The
        // answer is changed where it lies: handed through `ended` and back,
        // it was copied on every statement, bound or not, 8 to 12
        // instructions of an insert, a `set` or a `del` by id.
        #[cfg(feature = "statements")]
        if self.bound_due {
            self.ended(&mut out);
        }
        // A block that outgrew its bound spills what it holds into the file,
        // a statement's writes at a time: a /batch's statements, a `put` of
        // many rows.
        #[cfg(not(target_arch = "wasm32"))]
        if out.is_ok() && !stmt.is_read_only() {
            self.spill_when_due()?;
        }
        // The browser module compares text only in the collation data it
        // has been handed. A read that reached for more is refused rather
        // than answered in the order of what it had, and runs again once
        // the module has it; a write was checked before it changed anything
        // (`put`, `update`, `delete`), and one refused leaves its note for
        // the module to read.
        if collate::PARTIAL && out.is_ok() {
            let missing = collate::take_missing();
            if stmt.is_read_only() {
                collate::refuse(missing)?;
            }
        }
        out
    }

    // ------------------------------------------------------------ execution

    pub fn execute(&mut self, stmt: &Statement) -> Result<Response> {
        self.execute_with(stmt, &[])
    }

    /// Read-only execution. Because it takes `&self`, several readers can run
    /// at once under an `RwLock`; statements that need to write are rejected
    /// (the caller separates them first with [`Statement::is_read_only`]).
    pub fn query(&self, stmt: &Statement, params: &[Value]) -> Result<Response> {
        self.refuse_inexact(stmt, params)?;
        let stmt = self.answered(stmt, params)?;
        match &*stmt {
            Statement::Select(sel) => read_required(sel, self.select(sel, params)?),
            Statement::Explain(sel) => Ok(Response::Rows(self.explain(sel, params)?)),
            Statement::ListCollections => Ok(Response::Schemas(
                self.order
                    .iter()
                    .map(|n| Schema::clone(&self.collections[n].schema))
                    .collect(),
            )),
            Statement::Describe(name) => Ok(Response::Schemas(vec![Schema::clone(
                &self.collection(name)?.schema,
            )])),
            #[cfg(feature = "statements")]
            Statement::ListStatements => Ok(self.list_statements()),
            #[cfg(feature = "statements")]
            Statement::DescribeStatement(name) => self.describe_statement(name),
            // The read executor: refuses a body that writes.
            #[cfg(feature = "statements")]
            Statement::Call(c) => self.read_call(&self.callee(c, params)?),
            _ => Err(Error::Query("this statement requires write access".into())),
        }
    }

    /// Whether `stmt` runs over `&self` ([`Self::query`]) as the database
    /// stands: a read, or a call whose statement reads -- or which no
    /// statement here can run, for the read executor to refuse as the call
    /// is judged ([`Self::call_reads`]). Asked under the lock it then runs
    /// under, the answer holds for as long as that lock.
    pub fn reads(&self, stmt: &Statement) -> bool {
        #[cfg(feature = "statements")]
        if let Statement::Call(c) = stmt {
            return self.call_reads(c) != Some(false);
        }
        stmt.is_read_only()
    }

    /// [`Self::query`]'s answer to a plain `get` -- fields alone, in their
    /// order, with no `match`, `near`, `lookup`, `facet`, aggregate or
    /// `count` -- written straight onto `out` as the JSON array
    /// [`crate::json::rows_array_into`] writes of its rows, read off the stored
    /// documents: no row's values decoded into a `Value` each and dropped
    /// after. The number of rows, or `None` for any other statement, which
    /// `query` answers, `out` as it was. A YCSB scan of 50 1 KB records in
    /// fennec-server took 66 us to decode and 44 to write out in Docker,
    /// where musl gave the blocks back to the system after each and
    /// faulted them in again the next time.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn query_json(
        &self,
        stmt: &Statement,
        params: &[Value],
        out: &mut String,
    ) -> Result<Option<usize>> {
        self.query_json_within(stmt, params, out, usize::MAX)
    }

    /// [`Self::query_json`] held to `most` bytes of `out`, a server's
    /// ceiling (`--http-max-answer-bytes`): past it, looked at as each row
    /// is written, the answer is refused ([`crate::json::past_answer`]),
    /// never cut, `out` holding `most` bytes and the row that passed them
    /// at the most -- what a `get` with no `limit` over a large collection
    /// holds of the server's memory while it is refused.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn query_json_within(
        &self,
        stmt: &Statement,
        params: &[Value],
        out: &mut String,
        most: usize,
    ) -> Result<Option<usize>> {
        let Statement::Select(sel) = stmt else {
            return Ok(None);
        };
        if !sel.aggregate.is_empty()
            || sel.count
            || sel.matcher.is_some()
            || sel.near.is_some()
            || sel.fuse.is_some()
            || sel.lookup.is_some()
            || !sel.facets.is_empty()
            || !sel.marks.is_empty()
            || sel.require.is_some()
            || !sel.computed.is_empty()
        {
            return Ok(None);
        }
        self.refuse_inexact(stmt, params)?;
        let stmt = self.answered(stmt, params)?;
        let Statement::Select(sel) = &*stmt else {
            return Ok(None);
        };
        // A SQL join's probe, read in its list's place, is a `lookup`'s,
        // its rows written here as `query` would answer them: left to
        // `query`, which answers the statement again, a list tried first
        // and past its bound was walked twice.
        if sel.lookup.is_some() {
            let rs = self.select(sel, params)?;
            let n = rs.answered().rows.len();
            if !crate::json::rows_array_within(out, &rs, most) {
                return Err(crate::json::past_answer(most));
            }
            return Ok(Some(n));
        }
        let c = self.collection(&sel.collection)?;
        sel.check()?;
        // Each column's name and its field's place in the payload, `ID` for
        // the id, on the stack: what a request allocates and frees, musl
        // maps and unmaps whenever the last block of its size goes, and a
        // read by id had a page mapped, faulted in and unmapped each time
        // when these were `Vec`s.
        const ID: usize = usize::MAX;
        const MOST: usize = 64;
        // Aligned to a cache line (128 bytes on Apple's cores), which
        // aligns this frame: its slots, and its callees', then lie on the
        // same lines whatever the frames above it are. Unaligned, a frame
        // above growing 32 bytes (`run_query`, F2's slice 4) left
        // `codec::text_at`'s 16-byte store of its answer across two lines,
        // which a load right after cannot take from the store queue: the
        // same instructions took some 5 000 more cycles a page of 20 over
        // HTTP, +6% (docs/design/http.md, *JSON from stored rows*).
        #[repr(C, align(128))]
        struct Cols<'a>([(&'a str, usize); MOST]);
        let mut cols = Cols([("", ID); MOST]);
        let cols = &mut cols.0;
        fn put<'a>(
            cols: &mut [(&'a str, usize)],
            width: &mut usize,
            col: (&'a str, usize),
        ) -> bool {
            let Some(slot) = cols.get_mut(*width) else {
                return false;
            };
            *slot = col;
            *width += 1;
            true
        }
        let mut width = 0;
        let mut ids_named = 0;
        let mut fits = true;
        match &sel.project {
            None => {
                fits &= put(cols, &mut width, ("id", ID));
                for (p, f) in c.schema.fields.iter().enumerate() {
                    fits &= put(cols, &mut width, (&f.name, c.schema.place(p)));
                }
            }
            Some(list) => {
                for col in list {
                    let place = match col == "id" {
                        true => {
                            ids_named += 1;
                            ID
                        }
                        false => match source_or_err(&c.schema, col, "")? {
                            (p, None) => c.schema.place(p),
                            (_, Some(_)) => return Ok(None),
                        },
                    };
                    fits &= put(cols, &mut width, (col, place));
                }
            }
        }
        let cols = &cols[..width];
        let mut last = None;
        let in_order = cols
            .iter()
            .filter(|(_, place)| *place != ID)
            .all(|&(_, place)| last.replace(place).is_none_or(|l| l < place));
        if !fits || ids_named > 1 || last.is_none() || !in_order {
            return Ok(None);
        }
        let ctx = EvalCtx {
            params,
            registry: &self.registry,
            clock: self.clock,
        };
        let (ids, _) = self.page_ids(c, sel, params, &ctx, false, true, false)?;
        let limit = sel.limit.map_or(usize::MAX, |l| l.at(params));
        let mut n = 0;
        out.push('[');
        for id in ids.into_iter().skip(sel.offset.at(params)).take(limit) {
            if n > 0 {
                out.push(',');
            }
            n += 1;
            out.push('{');
            let doc = c.store.raw(id)?.unwrap_or_default();
            let (mut pos, mut at) = (0usize, 0usize);
            for (j, &(name, want)) in cols.iter().enumerate() {
                if j > 0 {
                    out.push(',');
                }
                crate::json::escape_into(out, name);
                out.push(':');
                if want == ID {
                    crate::json::int_into(out, id as i64);
                    continue;
                }
                // Past the payload's end nothing is skipped: a field added
                // after the document was written reads as `null`.
                // A dropped place is passed as any value: a test here for
                // its `null` (`codec::skip_passing`) cost every other
                // collection's page of 100 rows 150 to 518 instructions,
                // held across the rows or asked of the collection, where a
                // page passing one pays 47 a row without it
                // (docs/design/storage.md#dropped-places).
                while at < want {
                    crate::codec::skip_field(doc, &mut pos)?;
                    at += 1;
                }
                at += 1;
                match doc.get(pos) {
                    None => out.push_str("null"),
                    Some(&crate::codec::TAG_TEXT) => {
                        pos += 1;
                        crate::json::escape_into(out, crate::codec::text_at(doc, &mut pos)?);
                    }
                    Some(_) => {
                        crate::json::value_into(out, &crate::codec::decode_value(doc, &mut pos)?)
                    }
                }
            }
            out.push('}');
            if out.len() > most {
                return Err(crate::json::past_answer(most));
            }
        }
        out.push(']');
        if out.len() > most {
            return Err(crate::json::past_answer(most));
        }
        Ok(Some(n))
    }

    /// Full execution, writes included. The watcher is woken once *after* the
    /// statement finishes -- not per document: a `put` of 10 000 documents is
    /// a single wake-up, and the subscriber will read one batch anyway.
    pub fn execute_with(&mut self, stmt: &Statement, params: &[Value]) -> Result<Response> {
        self.whole(|db| db.execute_one(stmt, params))
    }

    fn execute_one(&mut self, stmt: &Statement, params: &[Value]) -> Result<Response> {
        #[cfg(not(target_arch = "wasm32"))]
        self.disarm();
        // A call whose statement reads is a read: no block, no replica's or
        // lease's refusal, no counter moved -- the read executor's. It never
        // ends in `run_one`, so a binding's note is let go of here.
        #[cfg(feature = "statements")]
        if let Statement::Call(c) = stmt {
            if self.call_reads(c) != Some(false) {
                self.settle_woken();
                return self.query(stmt, params);
            }
        }
        // A write is a block of one: a `put` of many documents stopped half
        // way -- a hook's refusal, a crash -- left the ones before applied.
        // Its writes land as one record, which for a lone document is the
        // record it always was.
        if !stmt.is_read_only() && stmt.fits_block() {
            self.may_start()?;
            if self.block.is_some() {
                return self.run_one(stmt, params);
            }
            self.open_block();
            return match self.run_one(stmt, params) {
                Ok(r) => self.commit().map(|_| r),
                Err(e) => {
                    self.rollback();
                    Err(e)
                }
            };
        }
        if !stmt.is_read_only() {
            if self.block.is_some() {
                return Err(Error::Query(
                    "compact runs on its own, not in a block".into(),
                ));
            }
            // `compact` changes no document, only how the file holds them.
            self.may_write(matches!(stmt, Statement::Compact(_)))?;
        }
        let before = self.changes.seq();
        let out = self.run_one(stmt, params);
        let after = self.changes.seq();
        if after != before {
            if let Some(w) = &self.watcher {
                w.notify(after);
            }
        }
        out
    }

    fn execute_inner(&mut self, stmt: &Statement, params: &[Value]) -> Result<Response> {
        self.refuse_inexact(stmt, params)?;
        let answered = self.answered(stmt, params)?;
        match &*answered {
            Statement::CreateCollection {
                schema,
                if_not_exists,
            } => self.create_collection(schema.clone(), *if_not_exists),
            Statement::DropCollection { name, if_exists } => self.drop_collection(name, *if_exists),
            Statement::AlterCollection { collection, change } => {
                self.alter_collection(collection, change)
            }
            Statement::CreateIndex {
                collection,
                field,
                kind,
                if_not_exists,
            } => self.create_index(collection, field, kind, *if_not_exists),
            Statement::CreateComposite {
                collection,
                index,
                if_not_exists,
            } => self.create_composite(collection, index, *if_not_exists),
            Statement::DropComposite {
                collection,
                keys,
                if_exists,
            } => self.drop_composite(collection, keys, *if_exists),
            Statement::Put {
                collection,
                docs,
                docs_param,
                insert,
                if_absent,
                else_set,
                require,
                pick,
            } => required(
                if *insert { "insert" } else { "put" },
                collection,
                require,
                self.put(
                    collection,
                    docs,
                    *docs_param,
                    *insert,
                    *if_absent,
                    else_set.as_deref(),
                    pick.as_deref(),
                    params,
                ),
            ),
            Statement::Select(sel) => read_required(sel, self.select(sel, params)?),
            Statement::Explain(sel) => Ok(Response::Rows(self.explain(sel, params)?)),
            Statement::Update {
                collection,
                set,
                filter,
                require,
                pick,
            } => required(
                "set",
                collection,
                require,
                self.update(collection, set, filter, pick.as_deref(), params),
            ),
            Statement::Delete {
                collection,
                filter,
                require,
                pick,
            } => required(
                "del",
                collection,
                require,
                self.delete(collection, filter, pick.as_deref(), params, true),
            ),
            Statement::ListCollections => Ok(Response::Schemas(
                self.order
                    .iter()
                    .map(|n| Schema::clone(&self.collections[n].schema))
                    .collect(),
            )),
            Statement::Describe(name) => Ok(Response::Schemas(vec![Schema::clone(
                &self.collection(name)?.schema,
            )])),
            Statement::Compact(which) => self.compact(which.as_deref(), true),
            #[cfg(feature = "statements")]
            Statement::ListStatements => Ok(self.list_statements()),
            #[cfg(feature = "statements")]
            Statement::DescribeStatement(name) => self.describe_statement(name),
            #[cfg(feature = "statements")]
            Statement::CreateStatement(def) => self.define_statement(def),
            #[cfg(feature = "statements")]
            Statement::DropStatement { name, if_exists } => self.drop_statement(name, *if_exists),
            #[cfg(feature = "statements")]
            Statement::Call(c) => self.call(c, params),
        }
    }

    /// `stmt` as it runs: each `in (get ...)` in a filter answered as the
    /// list it is, and each filter over a collection whose rows expire
    /// (`@ttl`) given the test that leaves out those past their time. The
    /// statement itself where it holds neither, which costs a look at its
    /// filters and at each collection's fields -- a handful, against a
    /// query's rows. `explain` answers its own ([`Self::explain`]), so its
    /// plan holds the inner `get`s.
    fn answered<'s>(
        &self,
        stmt: &'s Statement,
        params: &[Value],
    ) -> Result<std::borrow::Cow<'s, Statement>> {
        use std::borrow::Cow;
        if !crate::FULL {
            self.refuse_unbuilt(stmt)?;
        }
        // The row a budget was told of last was another statement's.
        #[cfg(feature = "statements")]
        if self.call_room() != usize::MAX {
            call::afresh();
        }
        // Every `in $n` held to its list before anything is planned, so
        // the refusal never hangs on the rows (`lists_held`): every
        // statement passes here -- a `/batch`'s, a call's body with its
        // arguments, the module's. One handed no parameters walks nothing.
        if !params.is_empty() {
            stmt.lists_held(params)?;
            self.repeats(stmt, params)?;
        }
        let (collection, filter) = match stmt {
            Statement::Select(sel) => {
                return Ok(match self.answered_top(sel, params)? {
                    Cow::Borrowed(s) if std::ptr::eq(s, sel) => Cow::Borrowed(stmt),
                    // A join's probe, read in its place.
                    s => Cow::Owned(Statement::Select(s.into_owned())),
                });
            }
            Statement::Update {
                collection, filter, ..
            }
            | Statement::Delete {
                collection, filter, ..
            } => (collection, filter),
            _ => return Ok(Cow::Borrowed(stmt)),
        };
        // The walk first: the collection looked up by name for every write
        // took a `set` by id 1.09 -> 1.14 us.
        let asks = |f: &Expr| {
            f.has_subquery() || (f.calls_now() && self.ordered(collection)) || kind_splits(f)
        };
        if !filter.as_ref().is_some_and(asks) && self.ttl_of(collection).is_none() {
            return Ok(Cow::Borrowed(stmt));
        }
        let mut filter = filter.clone();
        self.answer_filter(collection, &mut filter, params, 0)?;
        let collection = collection.clone();
        // Made anew rather than the statement cloned whole: `Statement`'s
        // clone was its every variant's, a schema's among them.
        Ok(Cow::Owned(match stmt {
            Statement::Update {
                set, require, pick, ..
            } => Statement::Update {
                collection,
                set: set.clone(),
                filter,
                require: require.clone(),
                pick: pick.clone(),
            },
            Statement::Delete { require, pick, .. } => Statement::Delete {
                collection,
                filter,
                require: require.clone(),
                pick: pick.clone(),
            },
            _ => unreachable!("only a set or a del has a filter to answer"),
        }))
    }

    /// A SQL join's names held to its tables' fields ([`JoinNames`]): an
    /// unknown column refused, as SQL refuses one, and one with no table
    /// that another table has said to be written with that table's name.
    #[inline(never)]
    fn join_names(&self, f: &crate::query::JoinNames) -> Result<()> {
        // Every table, read or not, as SQL refuses an unknown one: `left
        // join nothere o on o.id = s.order` was answered, its `on` naming
        // nothing but `id`.
        for (_, c) in &f.tables {
            self.collection(c)?;
        }
        let has =
            |c: &Collection, n: &str| c.schema.field(n.split('.').next().unwrap_or(n)).is_some();
        for (t, name, bare) in &f.names {
            let Some((at, coll)) = f.tables.get(*t) else {
                continue;
            };
            if has(self.collection(coll)?, name) {
                continue;
            }
            let other = (f.tables.iter()).find(|(_, c)| {
                *bare && c != coll && self.collection(c).is_ok_and(|c| has(c, name))
            });
            return Err(Error::Query(match other {
                Some((a, c)) => format!(
                    "`{name}` is no column of `{coll}`, the join's first table, which a column \
                     with no table is read as: `{a}.{name}` names `{c}`'s"
                ),
                None => format!("`{at}.{name}`: `{coll}` has no column `{name}`"),
            }));
        }
        Ok(())
    }

    /// [`Self::answered_select`] for a statement's own `get`: a SQL join
    /// read as `key in (get ...)` whose list passed its bound is answered
    /// as the same join through the `lookup`'s probe ([`Flat::probe`]) --
    /// and read so at once where the list is past the bound before a row is
    /// read, or would read more of the joined table than the probe reads of
    /// `first`, the table it drives ([`Self::probe_wins`]).
    fn answered_top<'s>(
        &self,
        sel: &'s Select,
        params: &[Value],
    ) -> Result<std::borrow::Cow<'s, Select>> {
        if !sel.flat.as_ref().is_some_and(|f| f.probe) {
            return self.answered_select(sel, params, 0);
        }
        // The probe made where it is read, and only then, and only over a
        // key its `lookup` takes beside the joined table's `id`
        // ([`Self::probe_keyed`]).
        let probe = || sel.probed().filter(|p| self.probe_keyed(p));
        let probed = |p: Select| {
            plan(|| "join: its list past the bound, the lookup probed instead".into());
            Ok(std::borrow::Cow::Owned(
                self.answered_select(&p, params, 0)?.into_owned(),
            ))
        };
        // Read at once where the list would read more than the probe, or
        // be refused before a row was read.
        if (sel.filter.as_ref()).is_some_and(|f| self.probe_wins(f, &sel.collection, params)) {
            if let Some(p) = probe() {
                return probed(p);
            }
        }
        OVERFLOWED.with(|o| o.set(false));
        match self.answered_select(sel, params, 0) {
            Err(e) if OVERFLOWED.with(|o| o.get()) => match probe() {
                Some(p) => probed(p),
                None => Err(e),
            },
            answered => answered,
        }
    }

    /// Whether the probe's `lookup`, found by the joined table's `id`, takes
    /// the first table's key as it stands: `id`, or a field of an int, a
    /// float or a timestamp, which a `lookup`'s key types hold to an `id`
    /// (`check_key_types`). A json, text or bool key keeps the list, which
    /// `in` compares as values -- probed, `on b.id = u.jk` over a json `jk`
    /// was refused as key types that do not match, naming a `lookup` the
    /// statement never wrote.
    fn probe_keyed(&self, p: &Select) -> bool {
        let Some(key) = p.lookup.as_ref().and_then(|l| l.parent.first()) else {
            return false;
        };
        key == "id"
            || self.collection(&p.collection).is_ok_and(|c| {
                c.schema.field_pos(key).is_some_and(|i| {
                    matches!(
                        c.schema.fields[i].ty,
                        DataType::Int | DataType::Float | DataType::Timestamp
                    )
                })
            })
    }

    /// Whether `e`'s `and` chain holds a SQL join's list -- `in (get <c>
    /// select id ...)`, `c` holding more rows than the list may -- better
    /// read as its probe, which reads at most a row of `c` for each of the
    /// `first` table's: asking nothing of `c`, which expires none
    /// (`@ttl`), its every id is past the bound before a row is read;
    /// where a hash index names more of `c`'s rows than the bound and than
    /// the first table holds, the list reads those and the probe fewer;
    /// and where no index names a set, the list reads every row of `c`,
    /// against the probe a row of the first table each for no more than
    /// [`SCANNED_A_PROBE`] of them. Where an ordered index's range names the
    /// set, the list is tried and the probe read once it passes the bound:
    /// a range of a few rows would have the probe read every row of the
    /// first table for them.
    fn probe_wins(&self, e: &Expr, first: &str, params: &[Value]) -> bool {
        match e {
            Expr::And(a, b) => {
                self.probe_wins(a, first, params) || self.probe_wins(b, first, params)
            }
            Expr::InSelect(_, s)
                if matches!(s.project.as_deref(), Some([c]) if c == "id")
                    && s.limit.is_none()
                    && s.lookup.is_none() =>
            {
                let Ok(c) = self.collection(&s.collection) else {
                    return false;
                };
                if c.store.len() <= MAX_SUBQUERY_VALUES {
                    return false;
                }
                let first = || self.collection(first).map_or(usize::MAX, |c| c.store.len());
                match &s.filter {
                    None => self.ttl_of(&s.collection).is_none(),
                    Some(f) => match self.indexed_size(c, f, params).ok().flatten() {
                        Some(n) => n > MAX_SUBQUERY_VALUES && first() <= n,
                        None => {
                            !index_names(c, f, params)
                                && first().saturating_mul(SCANNED_A_PROBE) <= c.store.len()
                        }
                    },
                }
            }
            _ => false,
        }
    }

    /// [`Self::answered`] for a `get`, which an inner one is as well,
    /// `depth` levels down.
    fn answered_select<'s>(
        &self,
        sel: &'s Select,
        params: &[Value],
        depth: usize,
    ) -> Result<std::borrow::Cow<'s, Select>> {
        let expiring = self.ttl_of(&sel.collection).is_some()
            || sel
                .lookup
                .as_ref()
                .is_some_and(|l| l.chain().any(|s| self.ttl_of(&s.collection).is_some()));
        // A select built in code, not parsed, has its disjunctive facets
        // split here, before the expiry is ANDed in.
        let unsplit = cfg!(feature = "facets")
            && sel.facets.iter().any(|f| f.disjunctive && f.rest.is_none());
        let timed = || {
            sel.calls_now()
                && (self.ordered(&sel.collection)
                    || (sel.lookup.as_ref())
                        .is_some_and(|l| l.chain().any(|s| self.ordered(&s.collection))))
        };
        // `limit $1`: each count a parameter gives checked here, as the
        // number written would be -- the one place, the inner `get`s'
        // included, since each is answered through here too -- and read
        // where the plan reads it (`Count::at`).
        sel.check_counts(params)?;
        if let Some(n) = sel.flat.as_ref().and_then(|f| f.names.as_deref()) {
            self.join_names(n)?;
        }
        // Every collection a read reads passes here, so here is where one
        // declaring what this build lacks is refused.
        if !crate::FULL {
            self.refuse_unbuilt_in(&sel.collection)?;
            if !cfg!(feature = "collate") && sorts_collate(&sel.order) {
                return Err(collate_refused());
            }
            for s in sel.lookup.iter().flat_map(|l| l.chain()) {
                self.refuse_unbuilt_in(&s.collection)?;
                if !cfg!(feature = "collate") && sorts_collate(&s.order) {
                    return Err(collate_refused());
                }
            }
        }
        // A kind's edge to fold (`kind_split`), its own or a level's:
        // natively alone, where a scoped token's rule writes one.
        let kinded = || {
            let opt = |f: &Option<Expr>| f.as_ref().is_some_and(kind_splits);
            cfg!(not(target_arch = "wasm32"))
                && (opt(&sel.filter)
                    || (sel.lookup.as_ref()).is_some_and(|l| l.chain().any(|s| opt(&s.filter))))
        };
        if !expiring && !sel.has_subquery() && !unsplit && !timed() && !kinded() {
            return Ok(std::borrow::Cow::Borrowed(sel));
        }
        let mut sel = sel.clone();
        sel.split_facets()?;
        sel.each_filter_mut(&mut |collection, f| self.answer_filter(collection, f, params, depth))?;
        Ok(std::borrow::Cow::Owned(sel))
    }

    /// Refuses a write to a collection that declares what this build was
    /// made without ([`unbuilt`]), and a `create collection` or an `alter`
    /// that would declare it; the reads are refused where every `get` is
    /// answered ([`Self::answered_select`]). A drop, a rename and the
    /// schema's description stay, so a page can read what a file holds and
    /// take the field off.
    fn refuse_unbuilt(&self, stmt: &Statement) -> Result<()> {
        match stmt {
            Statement::Update { pick, .. } | Statement::Delete { pick, .. }
                if !cfg!(feature = "collate")
                    && pick.as_ref().is_some_and(|p| sorts_collate(&p.order)) =>
            {
                Err(collate_refused())
            }
            Statement::Put { collection, .. }
            | Statement::Update { collection, .. }
            | Statement::Delete { collection, .. } => self.refuse_unbuilt_in(collection),
            Statement::CreateCollection { schema, .. } => match schema
                .fields
                .iter()
                .find_map(|f| unbuilt(f).map(|u| (u, f)))
            {
                Some(((what, feature), f)) => Err(not_built(
                    &format!("`{what}` on `{}.{}`", schema.name, f.name),
                    feature,
                )),
                None => Ok(()),
            },
            Statement::AlterCollection { collection, change } => {
                let what = match change {
                    Alter::AddField(f) => unbuilt(f).map(|u| (u, f.name.as_str())),
                    _ => None,
                };
                match what {
                    Some(((what, feature), field)) => Err(not_built(
                        &format!("`{what}` on `{collection}.{field}`"),
                        feature,
                    )),
                    None => Ok(()),
                }
            }
            _ => Ok(()),
        }
    }

    /// Refuses a statement over `collection` when its schema declares what
    /// this build was made without and cannot answer over as written.
    fn refuse_unbuilt_in(&self, collection: &str) -> Result<()> {
        let Some(c) = self.collections.get(collection) else {
            return Ok(());
        };
        match c
            .schema
            .fields
            .iter()
            .find_map(|f| unbuilt(f).map(|u| (u, f)))
        {
            Some(((what, feature), f)) => Err(not_built(
                &format!("`{collection}`, whose `{}` is `{what}`,", f.name),
                feature,
            )),
            None => Ok(()),
        }
    }

    /// Whether `collection` has an ordered index: what a time worked out
    /// before the plan can be a range of.
    fn ordered(&self, collection: &str) -> bool {
        self.collections
            .get(collection)
            .is_some_and(|c| !c.sorted.is_empty())
    }

    /// What `now()` answers in a statement run now: the database's clock,
    /// or the system's -- `None` where there is none, a browser module not
    /// handed one.
    #[inline(never)]
    fn now_value(&self, params: &[Value]) -> Option<Value> {
        let ctx = EvalCtx {
            params,
            registry: &self.registry,
            clock: self.clock,
        };
        eval(&Expr::Call("now".into(), Vec::new()), &mut NoRow, &ctx).ok()
    }

    /// A filter over `collection` as it runs ([`Self::answered`]).
    fn answer_filter(
        &self,
        collection: &str,
        filter: &mut Option<Expr>,
        params: &[Value],
        depth: usize,
    ) -> Result<()> {
        if let Some(f) = filter {
            f.each_subquery_mut(&mut |e| self.answer_subquery(e, params, depth))?;
            // Only an ordered index plans by a time; a module with no clock
            // handed it leaves the call for the row to meet, and refuse, as
            // it did.
            let folds = f.calls_now() && self.ordered(collection);
            if let Some(now) = folds.then(|| self.now_value(params)).flatten() {
                f.fold_now(&now, params);
            }
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(c) = self.collections.get(collection).filter(|_| kind_splits(f)) {
                fold_kinds(f, &c.schema);
            }
        }
        if let Some(Expr::Not(past)) = self.alive(collection)? {
            // `expired()`: the rows past their time, which a reaper reads to
            // give back what the sweep would delete unseen -- a hold's money,
            // a reservation's stock. The filter says which rows it reads, so
            // the test that leaves them out is not added; `field <= cutoff`
            // is a range of the ordered index, where `alive`'s `not` is not.
            // One walk that answers and tells: a second to ask first was
            // 485 bytes of the browser module.
            if filter.as_mut().is_some_and(|f| f.answer_expired(&past)) {
                return Ok(());
            }
            // First: a row past its time is out of every read but the
            // `expired` grant's, and a term after it that fails -- a
            // division, a parameter not sent -- never runs over it. ANDed
            // in last, a scoped token's term failing by a field of a row
            // its rules admit, expired and not yet swept, told that row
            // without the grant (access.md, *The rules are asked before
            // the caller's terms*). One comparison, which cannot fail, of
            // a field the filter reads; it is no equality, `in` or range,
            // so no plan is another.
            *filter = Some(match filter.take() {
                Some(f) => Expr::And(Box::new(Expr::Not(past)), Box::new(f)),
                None => Expr::Not(past),
            });
        }
        Ok(())
    }

    /// `e`, an `in (get ...)`, made the `in [..]` it answers: the inner
    /// `get` run once, its one column the list, a null left out -- it
    /// equals no value a row could be found by, and in the list it would
    /// find the rows whose field is null. Past [`MAX_SUBQUERY_VALUES`] it
    /// is refused, never cut short.
    fn answer_subquery(&self, e: &mut Expr, params: &[Value], depth: usize) -> Result<()> {
        let Expr::InSelect(lhs, inner) = std::mem::replace(e, Expr::Lit(Value::Null)) else {
            unreachable!("each_subquery_mut hands an `in (get ...)`")
        };
        if depth >= MAX_SUBQUERY_DEPTH {
            return Err(Error::Query(format!(
                "`in (get ...)` nested too deep: at most {MAX_SUBQUERY_DEPTH} levels"
            )));
        }
        inner.check_subquery()?;
        let mut inner = self
            .answered_select(&inner, params, depth + 1)?
            .into_owned();
        // A `match` beside `order` or an aggregate is a filter: its rows
        // are bounded as a `where`'s are, and read through the select,
        // since `distinct_column` reads the filter alone.
        let ranked = inner.near.is_some() || inner.match_ranks();
        let plain = !ranked
            && inner.matcher.is_none()
            && inner.aggregate.is_empty()
            && inner.group.is_empty()
            && inner.computed.is_empty()
            && inner.limit.is_none()
            && inner.offset.at(params) == 0;
        let items = if plain {
            self.distinct_column(&inner, params)?
        } else {
            // One past the bound is all it takes to know the set is past
            // it: a scan stops there rather than gather a million values to
            // refuse them. `near` and `match` are bounded by their own
            // pages, and an aggregate without `group` answers one row.
            if !ranked && (inner.aggregate.is_empty() || !inner.group.is_empty()) {
                let bound = MAX_SUBQUERY_VALUES + 1;
                inner.limit = Some(Count::N(
                    inner.limit.map_or(bound, |l| l.at(params).min(bound)),
                ));
            }
            let rows = self.select(&inner, params)?.rows;
            let whole = rows.len() <= MAX_SUBQUERY_VALUES;
            let mut items = Vec::with_capacity(rows.len());
            for row in rows {
                if let Some(v) = row.values.into_iter().next().filter(|v| !v.is_null()) {
                    items.push(Expr::Lit(v));
                }
            }
            whole.then_some(items)
        };
        let Some(items) = items else {
            OVERFLOWED.with(|o| o.set(true));
            LISTS_PAST_BOUND.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            return Err(Error::Query(format!(
                "`in (get {} ...)` found more than {MAX_SUBQUERY_VALUES} values: a set is not cut \
                 short, so narrow the inner `get` or ask with `lookup ... required`",
                inner.collection
            )));
        };
        plan(|| {
            format!(
                "subquery: {} values from {}, an `in` list",
                items.len(),
                inner.collection
            )
        });
        *e = Expr::In(lhs, items);
        Ok(())
    }

    /// The distinct values, null aside, of the one column of `sel` -- an
    /// inner `get` with no `limit`, `offset`, `group` or ranking, whose
    /// order says nothing an `in` list keeps -- as the list's items, `None`
    /// once they number more than [`MAX_SUBQUERY_VALUES`]. The bound is on
    /// what the list holds: cut at that many rows, 125 000 `buy` events of
    /// 937 users were refused as past it. Every match's id is listed first,
    /// as `count` lists them, 8 bytes a row, and the column read until its
    /// values pass the bound.
    fn distinct_column(&self, sel: &Select, params: &[Value]) -> Result<Option<Vec<Expr>>> {
        let c = self.collection(&sel.collection)?;
        let columns = projection_columns(&c.schema, &sel.project);
        // `None` for the id, distinct already.
        let at = match columns.first().map(String::as_str) {
            Some("id") | None => None,
            Some(col) => Some(source_or_err(&c.schema, col, "")?),
        };
        // Gathered as they come until there are more than the bound, and
        // only then told apart: under it a value twice in the list changes
        // nothing, and the 1 967 values of a bucket of rare orders went
        // 0.15 -> 0.36 ms told apart as they came.
        let mut seen: Option<HashIndex> = None;
        let mut key = Vec::new();
        let mut items = Vec::new();
        // Each id once: one past the bound is all the list need find --
        // a scan stops there, and a range an index names is read as it
        // would be with no bound (`want`): a bound there narrows the ranges
        // an index is read for.
        let cap = at.is_none().then_some(MAX_SUBQUERY_VALUES + 1);
        for id in self.matching_ids_to(&sel.collection, &sel.filter, params, cap, usize::MAX)? {
            let v = match at {
                Some(at) => read_source(&c.store, id, at)?,
                None => Value::Int(id as i64),
            };
            if v.is_null() {
                continue;
            }
            if let Some(set) = &mut seen {
                if !first_seen(set, &mut key, &v) {
                    continue;
                }
            }
            items.push(Expr::Lit(v));
            if items.len() > MAX_SUBQUERY_VALUES {
                if seen.is_some() || at.is_none() {
                    return Ok(None);
                }
                let mut set = HashIndex::default();
                let mut kept = Vec::with_capacity(items.len());
                for item in items {
                    if let Expr::Lit(v) = &item {
                        if first_seen(&mut set, &mut key, v) {
                            kept.push(item);
                        }
                    }
                }
                items = kept;
                if items.len() > MAX_SUBQUERY_VALUES {
                    return Ok(None);
                }
                seen = Some(set);
            }
        }
        Ok(Some(items))
    }

    /// The field whose value a row of `collection` expires by, and how
    /// long after it (`@ttl`), in milliseconds.
    fn ttl_of(&self, collection: &str) -> Option<(&str, u64)> {
        let c = self.collections.get(collection)?;
        c.schema
            .fields
            .iter()
            .find_map(|f| f.index.ttl().map(|ttl| (f.name.as_str(), ttl)))
    }

    /// Where a write finds a row of a collection with `schema` past its
    /// time: the `@ttl` field's position, and now less the ttl, at or
    /// before which the field puts a row past it. `None` for a collection
    /// whose rows do not expire, and without a clock -- the browser module
    /// handed none -- where no row is past its time for a write.
    fn expiry_in(&self, schema: &Schema) -> Option<(usize, i64)> {
        let (at, ttl) = schema
            .fields
            .iter()
            .enumerate()
            .find_map(|(i, f)| f.index.ttl().map(|ttl| (i, ttl)))?;
        let now = self.now().ok()?;
        Some((at, now.saturating_sub(ttl.min(i64::MAX as u64) as i64)))
    }

    /// Lets go of each row past its time (`@ttl`) at `cut`
    /// ([`Self::expiry_in`]) holding one of `doc`'s `@unique` values: out of
    /// every read, such a row is out of a write's way, and its value with
    /// it. A `put` asks before its clash, a `set` and an upsert's `else
    /// set` once they meet one: held, a lock taken and left to expire
    /// stayed held until the sweeper came by, up to a minute later, and a
    /// `set` taking its value was refused, naming a row no read shows
    /// (`tests/model.rs`). The row `doc` writes is never among them
    /// (`unique_holders`): a reaper's `set` of a row past its time sets
    /// it, one write. `waiting`: a `put`'s documents whose vectors wait for
    /// its batch, and whether a preparation keeps them
    /// ([`Self::link_written`]).
    fn let_go_expired(
        &mut self,
        collection: &str,
        schema: &Schema,
        doc: &Document,
        cut: (usize, i64),
        hooks: &[Arc<dyn crate::plugin::Hook>],
        waiting: Option<(&mut Vec<Document>, bool)>,
    ) -> Result<()> {
        let c = &self.collections[collection];
        let mut gone = Vec::new();
        for (_, other) in c.unique_holders(doc)? {
            if expired(c, other, cut)? {
                gone.push(other);
            }
        }
        // A row the same `put` wrote has its vector waiting in the batch,
        // not in the graph: the batch is linked first, so the row takes its
        // vector out with it as any row does. Left waiting, it was linked
        // as the statement ended, for a row gone -- answered by `near`, and
        // by `exact`, once the id held a row again -- where a replica's
        // apply, linking its batch before a frame naming an id it holds
        // (`VectorBatch`), had none (`tests/model.rs`). Asked of every
        // document a `put` writes into a collection keeping `@unique` and
        // `@ttl`, so a row going and the graph are asked before the batch's
        // first document is read: the order `put_with` measured the cheaper
        // where a document writes over a row.
        if let Some((written, prepared)) = waiting {
            let ours = |w: &Document| gone.iter().any(|&d| c.store.wrote_after(w.id, d));
            if !gone.is_empty() && !c.vectors.is_empty() && written.first().is_some_and(ours) {
                self.link_written(collection, written, prepared);
            }
        }
        for other in gone {
            self.erase(collection, schema, (other, false), hooks)?;
        }
        Ok(())
    }

    /// The vectors of the documents a `put` wrote so far linked now, ahead
    /// of its end ([`Self::index_written`]), and the documents let go of --
    /// or kept by the preparation they came from, `prepared` -- as at its
    /// end: a document is about to write over one of their rows, take one
    /// out, or set a row as an upsert. Out of line: a `put` comes here only
    /// where a document meets a row an earlier one wrote, or upserts.
    #[cold]
    #[inline(never)]
    fn link_written(&mut self, collection: &str, written: &mut Vec<Document>, prepared: bool) {
        self.index_written(collection, written);
        #[cfg(not(target_arch = "wasm32"))]
        match prepared {
            true => self.preparation.spend(written),
            false => written.clear(),
        }
        #[cfg(target_arch = "wasm32")]
        let _ = prepared;
    }

    /// The test a row of `collection` passes while it lives, at the time a
    /// read is answered (`@ttl`): `not (field <= now - ttl)`, so a row whose
    /// field is null -- which has no time to expire from -- lives, and none
    /// is swept. `None` for a collection whose rows do not expire. A `not`
    /// rather than `field > now - ttl`, so that the planner never takes it
    /// for a range to narrow by: it is a test of each row the rest found.
    fn alive(&self, collection: &str) -> Result<Option<Expr>> {
        let Some((field, ttl)) = self.ttl_of(collection) else {
            return Ok(None);
        };
        let cutoff = self.now()?.saturating_sub(ttl.min(i64::MAX as u64) as i64);
        Ok(Some(Expr::Not(Box::new(Expr::Cmp(
            CmpOp::Le,
            Box::new(Expr::Field(field.to_string())),
            Box::new(Expr::Lit(Value::Timestamp(cutoff))),
        )))))
    }

    /// The collections whose rows expire, by name: what a server's sweeper
    /// looks at.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn expiring(&self) -> Vec<String> {
        self.order
            .iter()
            .filter(|n| self.ttl_of(n).is_some())
            .cloned()
            .collect()
    }

    /// Up to `max` of `collection`'s rows past their time at `now`,
    /// ascending: a range of the field's ordered index where it is narrow,
    /// and the scan in id order, stopped at `max`, where most rows are past
    /// their time. Under the read lock; [`Self::sweep`] deletes them.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn expired(&self, collection: &str, now: i64, max: usize) -> Result<Vec<DocId>> {
        let Some((field, ttl)) = self.ttl_of(collection) else {
            return Ok(Vec::new());
        };
        let cutoff = now.saturating_sub(ttl.min(i64::MAX as u64) as i64);
        let past = Expr::Cmp(
            CmpOp::Le,
            Box::new(Expr::Field(field.to_string())),
            Box::new(Expr::Lit(Value::Timestamp(cutoff))),
        );
        self.matching_ids_capped(collection, &Some(past), &[], Some(max))
    }

    /// Deletes those of `ids` still past their time at `now` -- a write
    /// since [`Self::expired`] may have moved one's time on -- as one block
    /// of ordinary deletes, so a replica, `/_changes`, an archive and a
    /// subscriber see each as any delete. Not through a statement: a
    /// `del` leaves out the rows past their time, as every read of the
    /// collection does, and would find none of them. The block it opens is
    /// put back as a statement's is where a panic unwinds out of it
    /// ([`Self::whole`]): left open, only the server's lock guard
    /// (`held::Writing`) put it back.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn sweep(&mut self, collection: &str, now: i64, ids: &[DocId]) -> Result<usize> {
        self.whole(|db| db.sweep_open(collection, now, ids))
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn sweep_open(&mut self, collection: &str, now: i64, ids: &[DocId]) -> Result<usize> {
        let Some((field, ttl)) = self.ttl_of(collection) else {
            return Ok(0);
        };
        if ids.is_empty() {
            return Ok(0);
        }
        let cutoff = now.saturating_sub(ttl.min(i64::MAX as u64) as i64);
        let filter = Some(Expr::And(
            Box::new(Expr::In(
                Box::new(Expr::Field("id".into())),
                ids.iter()
                    .map(|&id| Expr::Lit(Value::Int(id as i64)))
                    .collect(),
            )),
            Box::new(Expr::Cmp(
                CmpOp::Le,
                Box::new(Expr::Field(field.to_string())),
                Box::new(Expr::Lit(Value::Timestamp(cutoff))),
            )),
        ));
        self.may_start()?;
        if self.block.is_some() {
            return Err(Error::Query(
                "a block is open: the sweep waits for it".into(),
            ));
        }
        let collection = collection.to_string();
        self.open_block();
        match self.delete(&collection, &filter, None, &[], false) {
            Ok(Response::Affected(n)) => self.commit().map(|_| n),
            Ok(_) => self.commit().map(|_| 0),
            Err(e) => {
                self.rollback();
                Err(e)
            }
        }
    }

    fn create_collection(&mut self, schema: Schema, if_not_exists: bool) -> Result<Response> {
        if self.collections.contains_key(&schema.name) {
            if if_not_exists {
                return Ok(Response::Ok(format!(
                    "collection `{}` already exists",
                    schema.name
                )));
            }
            return Err(Error::Exists(format!("collection `{}`", schema.name)));
        }
        // Whoever built it: no read refuses what a write took. A schema
        // whose fields were pushed past `Schema::new` was written as handed,
        // and the file refused at its next open, a replica's apply too
        // (the fuzz fix's third review).
        schema.readable()?;
        // Every id below the last `u32`, which an open refuses
        // (`unmade_collection`): reached only from a file naming an id near
        // it, where `+= 1` overflowed, or wrapped to 0 in a release build.
        let cid = self.next_coll_id;
        if cid == u32::MAX {
            return Err(Error::Query(
                "no collection id is left in this file: it gave every one".into(),
            ));
        }
        self.next_coll_id += 1;
        let name = schema.name.clone();
        self.wal(REC_CREATE, cid, &schema.encode())?;
        self.note(cid, SCHEMA_MARK);
        // Bound already where a binding outlived the collection it binds,
        // dropped by a writer that could not refuse.
        let mut c = Collection::new(cid, schema);
        c.bound = self.statements.events_of(&name);
        self.collections.insert(name.clone(), c);
        self.order.push(name.clone());
        if let Some(b) = &mut self.block {
            b.was.push(Undo::Created(cid));
        }
        Ok(Response::Ok(format!("collection `{name}` created")))
    }

    fn drop_collection(&mut self, name: &str, if_exists: bool) -> Result<Response> {
        match self.collections.remove(name) {
            Some(c) => {
                let at = self.order.iter().position(|n| n == name);
                if let Some(at) = at {
                    self.order.remove(at);
                }
                self.wal(REC_DROP, c.id, &[])?;
                self.note(c.id, SCHEMA_MARK);
                // Kept until the block lands, for it to come back if the
                // block does not.
                if let Some(b) = &mut self.block {
                    let at = at.unwrap_or(self.order.len());
                    b.was.push(Undo::Dropped(Box::new(c), at));
                }
                Ok(Response::Ok(format!("collection `{name}` dropped")))
            }
            None if if_exists => Ok(Response::Ok(format!("no collection `{name}`"))),
            None => Err(Error::NotFound(format!("collection `{name}`"))),
        }
    }

    /// Adds, drops or renames a field, rewriting no document: a field added
    /// goes last, where a document written before it ends, and reads as
    /// `null` there; a field dropped leaves its place, skipped on read and
    /// written as `null`, for `compact` to take out, and its index goes with
    /// it; a rename is the schema alone. Undone in a block as an index built
    /// is ([`Undo::Altered`]).
    fn alter_collection(&mut self, collection: &str, change: &Alter) -> Result<Response> {
        // The vectors the block's `put`s left waiting are linked first:
        // they wait under their field's name, which a rename or a drop
        // takes away.
        if DEFERS {
            self.link_waiting(1);
        }
        let c = self.collection(collection)?;
        let mut schema = Schema::clone(&c.schema);
        let no_field = |f: &str| Error::NotFound(format!("field `{f}` in `{collection}`"));
        let (op, field, to) = match change {
            Alter::AddField(f) => {
                let text = f.beside.map(IndexKind::Text);
                if let Some(feature) =
                    missing_feature(&f.index).or_else(|| missing_feature(text.as_ref()?))
                {
                    return Err(not_built("the index", feature));
                }
                if f.required {
                    return Err(Error::Query(format!(
                        "`{}` cannot be required: the documents `{collection}` holds have no \
                         value for it",
                        f.name
                    )));
                }
                // Every place a field ever had stays (`MAX_PLACES`).
                if schema.width() >= crate::schema::MAX_PLACES {
                    return Err(places_full(collection, &schema));
                }
                // The checks a `create collection` makes of its fields: a
                // name taken or reserved, a collation or an index the type
                // cannot have.
                let mut fields = schema.fields.clone();
                fields.push(f.clone());
                // A `String`, as the parser hands it one: a `&str` was a
                // second copy of `Schema::new`, 0.6 KB of the browser module.
                schema.fields = altered(collection, fields)?;
                (FIELD_ADD, f.name.clone(), String::new())
            }
            Alter::DropField(name) => {
                let pos = schema.field_pos(name).ok_or_else(|| no_field(name))?;
                if schema.fields.len() == 1 {
                    return Err(Error::Query(format!(
                        "`{name}` is the only field of `{collection}`, which keeps one at least"
                    )));
                }
                let place = schema.place(pos);
                schema.fields.remove(pos);
                let at = schema.dropped.partition_point(|&d| d < place);
                schema.dropped.insert(at, place);
                // The indexes on paths into it go with it, and those over
                // several fields it is a part of.
                let prefix = format!("{name}.");
                schema.paths.retain(|p| !p.name.starts_with(&prefix));
                schema.composites.retain(|c| !c.reads(name));
                (FIELD_DROP, name.clone(), String::new())
            }
            Alter::RenameField(from, to) => {
                let pos = schema.field_pos(from).ok_or_else(|| no_field(from))?;
                // A name taken or reserved, as `create collection` refuses.
                let mut fields = schema.fields.clone();
                fields[pos].name = to.clone();
                schema.fields = altered(collection, fields)?;
                // The paths into it are under its new name, and so are the
                // parts of an index over several fields that read it.
                let prefix = format!("{from}.");
                for p in schema.paths.iter_mut() {
                    if let Some(keys) = p.name.strip_prefix(&prefix) {
                        p.name = format!("{to}.{keys}");
                    }
                }
                for c in schema.composites.iter_mut() {
                    for (k, _) in c.keys.iter_mut() {
                        if k == from {
                            *k = to.clone();
                        } else if let Some(keys) = k.strip_prefix(&prefix) {
                            *k = format!("{to}.{keys}");
                        }
                    }
                }
                (FIELD_RENAME, from.clone(), to.clone())
            }
            Alter::Ttl(name, ttl) => {
                let pos = schema.field_pos(name).ok_or_else(|| no_field(name))?;
                let f = &mut schema.fields[pos];
                if !matches!(f.index, IndexKind::Sorted { .. }) {
                    return Err(Error::Query(format!(
                        "`{name}` has no ordered index to expire rows by: \
                         `create index on {collection} ({name}) @ttl(..)` makes one"
                    )));
                }
                let kind = IndexKind::Sorted { ttl: *ttl };
                kind.check(name, &f.ty)?;
                f.index = kind;
                crate::schema::one_expiry(collection, schema.fields.iter())?;
                (FIELD_TTL, name.clone(), String::new())
            }
        };
        let ch = FieldChange {
            op,
            field,
            to,
            schema,
        };
        let c = self.collections.get_mut(collection).unwrap();
        let (cid, before) = (c.id, c.schema.clone());
        let taken = c.alter_fields(&ch);
        // Before the index of a field added is built, which a block that
        // does not land -- or a build that fails -- puts back with it.
        if let Some(b) = &mut self.block {
            b.was.push(Undo::Altered(
                cid,
                Box::new(Altered {
                    before,
                    op,
                    field: ch.field.clone(),
                    to: ch.to.clone(),
                    taken,
                }),
            ));
        }
        let c = self.collections.get_mut(collection).unwrap();
        if let (FIELD_ADD, Some(pos)) = (op, c.schema.field_pos(&ch.field)) {
            build_index(c, pos)?;
        }
        self.wal(REC_FIELDS, cid, &ch.encode())?;
        self.note(cid, SCHEMA_MARK);
        Ok(Response::Ok(match op {
            FIELD_ADD => format!("field `{}` added to `{collection}`", ch.field),
            FIELD_DROP => format!("field `{}` dropped from `{collection}`", ch.field),
            FIELD_TTL => match ttl_after(&ch) {
                Some(ms) => format!(
                    "rows of `{collection}` expire {} after `{}`",
                    crate::schema::ttl_text(ms),
                    ch.field
                ),
                None => format!("rows of `{collection}` no longer expire"),
            },
            _ => format!("field `{}` renamed to `{}`", ch.field, ch.to),
        }))
    }

    /// Builds an index on an existing field and fills it from the current
    /// documents, all under the write lock; a server runs it beside the
    /// database instead ([`Database::maintain`]).
    fn create_index(
        &mut self,
        collection: &str,
        field: &str,
        kind: &IndexKind,
        if_not_exists: bool,
    ) -> Result<Response> {
        if let Some(feature) = missing_feature(kind) {
            return Err(not_built("the index", feature));
        }
        if let Some(done) = self.check_index(collection, field, kind, if_not_exists)? {
            return Ok(done);
        }
        let c = self.collections.get_mut(collection).unwrap();
        let cid = c.id;
        // A path's index is a field of its own beside the fields, and is
        // built here under the write lock: a hash or an ordered index reads
        // a value a row -- 11 ms over 100 000 documents for `@hash` on
        // `meta.lang`, 21 for `@sorted` on `meta.source.rank` -- not worth a
        // copy beside the database, as an HNSW build's seconds are.
        if crate::schema::split_path(field).is_some() {
            let f = crate::schema::Field::new(field, DataType::Json).indexed(kind.resolved());
            SchemaCell::make_mut(&mut c.schema).add_path(f);
            if let Some(b) = &mut self.block {
                b.was.push(Undo::PathIndexed(cid, field.to_string()));
            }
            let c = self.collections.get_mut(collection).unwrap();
            build_path_index(c, field)?;
        } else {
            let pos = c.schema.field_pos(field).unwrap();
            // Its own, or the `@text` beside it: `check_index` asked which.
            let f = &mut SchemaCell::make_mut(&mut c.schema).fields[pos];
            let had = f.beside;
            f.add_index(kind.resolved())?;
            let beside = had != f.beside && matches!(kind, IndexKind::Text(_));
            // Before the build, which a block that does not land -- or a
            // build that fails -- puts back with it.
            if let Some(b) = &mut self.block {
                b.was.push(Undo::Indexed(cid, pos, beside));
            }
            let c = self.collections.get_mut(collection).unwrap();
            build_kind(c, pos, kind.resolved())?;
        }
        let c = self.collections.get_mut(collection).unwrap();
        // Over documents that hold a value twice, a unique index is refused
        // -- the statement put back, the index with it -- and names one.
        if kind.is_unique() {
            refuse_shared(c, field)?;
        }

        let encoded = c.schema.encode();
        self.wal(REC_ALTER, cid, &encoded)?;
        self.note(cid, SCHEMA_MARK);
        Ok(Response::Ok(format!(
            "index built on `{collection}.{field}`"
        )))
    }

    /// Builds an index over several fields and fills it from the documents
    /// there, all under the write lock; a server runs it beside the database
    /// instead ([`Database::maintain`]). A unique one over documents holding
    /// one key twice is refused, naming two of them.
    fn create_composite(
        &mut self,
        collection: &str,
        comp: &Composite,
        if_not_exists: bool,
    ) -> Result<Response> {
        if let Some(done) = self.check_composite(collection, comp, if_not_exists)? {
            return Ok(done);
        }
        let c = self.collections.get_mut(collection).unwrap();
        let cid = c.id;
        SchemaCell::make_mut(&mut c.schema)
            .composites
            .push(comp.clone());
        c.fit_composites();
        // Before the build, which a block that does not land -- or a build
        // that fails -- puts back with it.
        if let Some(b) = &mut self.block {
            b.was.push(Undo::Composed(cid, comp.name()));
        }
        let c = &self.collections[collection];
        let at = c.composites.len() - 1;
        if let (true, Some(ix)) = (comp.unique, c.composite(at)?) {
            if let Some((a, b)) = ix.shared() {
                return Err(composite_shared(c, comp, a, b));
            }
        }
        let encoded = c.schema.encode();
        self.wal(REC_ALTER, cid, &encoded)?;
        self.note(cid, SCHEMA_MARK);
        Ok(Response::Ok(format!(
            "index built on `{collection}` ({})",
            comp.keys_text()
        )))
    }

    /// Checks a `create index` over several fields: `Some` answers it
    /// without building anything.
    pub(crate) fn check_composite(
        &self,
        collection: &str,
        comp: &Composite,
        if_not_exists: bool,
    ) -> Result<Option<Response>> {
        if !cfg!(feature = "composite") {
            return Err(not_built("the index", "composite"));
        }
        let c = self.collection(collection)?;
        match c.schema.check_composite(comp)? {
            Some(_) if if_not_exists => Ok(Some(Response::Ok(format!(
                "`{collection}` ({}) is already indexed",
                comp.keys_text()
            )))),
            Some(_) => Err(Error::Exists(format!(
                "an index on `{collection}` ({})",
                comp.keys_text()
            ))),
            None => Ok(None),
        }
    }

    /// Takes an index over several fields off, by its fields: undone in a
    /// block as a collection dropped is, the index kept whole until the
    /// block lands.
    fn drop_composite(
        &mut self,
        collection: &str,
        keys: &[String],
        if_exists: bool,
    ) -> Result<Response> {
        let c = self.collection(collection)?;
        let named = |o: &Composite| {
            o.keys.len() == keys.len() && o.keys.iter().zip(keys).all(|(a, b)| a.0 == *b)
        };
        let Some(at) = c.schema.composites.iter().position(named) else {
            let mut what = format!("an index on `{collection}` (");
            for (i, k) in keys.iter().enumerate() {
                what.push_str(if i > 0 { ", " } else { "" });
                what.push_str(k);
            }
            what.push(')');
            return match if_exists {
                true => Ok(Response::Ok(format!("no {what}"))),
                false => Err(Error::NotFound(what)),
            };
        };
        let c = self.collections.get_mut(collection).unwrap();
        let cid = c.id;
        SchemaCell::make_mut(&mut c.schema).composites.remove(at);
        let taken = c.composites.remove(at);
        let encoded = c.schema.encode();
        let text = taken.0.keys_text();
        if let Some(b) = &mut self.block {
            b.was.push(Undo::Uncomposed(cid, at, Box::new(taken)));
        }
        self.wal(REC_ALTER, cid, &encoded)?;
        self.note(cid, SCHEMA_MARK);
        Ok(Response::Ok(format!(
            "index on `{collection}` ({text}) dropped"
        )))
    }

    /// A document out of an object a parameter holds, each member a field:
    /// `put <name> $n`. The object was read as a body's document is -- a
    /// json field's numbers as written, a list of numbers made a vector's
    /// `f32`s by the field it is given -- and keeps its members sorted,
    /// which a document does not need.
    fn document_of(schema: &Schema, members: &[(String, Value)]) -> Result<Document> {
        let mut doc = Document::default();
        for (k, v) in members {
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(held) = held_member(schema, k, v) {
                doc.set(k, held);
                continue;
            }
            doc_field(schema, &mut doc, k, v.clone())?;
        }
        doc_done(schema, doc)
    }

    #[allow(clippy::too_many_arguments)]
    fn put(
        &mut self,
        collection: &str,
        docs: &[Vec<(String, Expr)>],
        docs_param: Option<usize>,
        insert: bool,
        if_absent: bool,
        else_set: Option<&[(String, Expr)]>,
        pick: Option<&Pick>,
        params: &[Value],
    ) -> Result<Response> {
        // Lent out for the statement, as `set` lends it: an upsert's
        // values call its functions while the row is written.
        if let Some(on) = pick.and_then(|p| p.conflict.as_deref()) {
            let names_id = docs.iter().flatten().any(|(k, _)| k == "id") || docs_param.is_some();
            self.collection(collection)?.schema.arbiter(on, names_id)?;
        }
        let list = pick.and_then(|p| p.returning.as_ref());
        let mut answered = list.map(|_| (Vec::new(), Vec::new()));
        let lent = Lent::of(self);
        let out = lent.db.put_with(
            collection,
            docs,
            docs_param,
            (insert, if_absent),
            else_set,
            &lent.registry,
            params,
            answered.as_mut(),
        );
        lent.give_back();
        // `returning`: the rows it wrote, ids and all, each as the
        // statement left it, and each handed to the hooks as the write it
        // was -- a scoped token's read rules hold it (`Hook::answering`).
        match (out, list, answered) {
            (Ok(_), Some(list), Some((ids, ops))) => {
                Ok(Response::Rows(self.returned(collection, list, &ids, &ops)?))
            }
            (out, ..) => out.map(Response::Affected),
        }
    }

    /// The documents of a `put` written, how many rows it wrote, and --
    /// into `answered`, when `returning` asks -- each row's id in the
    /// order of the documents, and the write it was: an insert, or an
    /// update of a row a `put` wrote over or an upsert set.
    #[allow(clippy::too_many_arguments)]
    fn put_with(
        &mut self,
        collection: &str,
        docs: &[Vec<(String, Expr)>],
        docs_param: Option<usize>,
        (insert, if_absent): (bool, bool),
        else_set: Option<&[(String, Expr)]>,
        registry: &Registry,
        params: &[Value],
        mut answered: Option<&mut (Vec<DocId>, Vec<WriteOp>)>,
    ) -> Result<usize> {
        // The collection looked up once, and its hooks borrowed rather than
        // copied: a lookup by name is a hash of the name, and the copy an
        // allocation, every statement.
        let (schema, cid, bound) = {
            let c = self.collection(collection)?;
            (c.schema.clone(), c.id, c.bound)
        };
        // What a row of it may be: made, and -- by a `put`, or an upsert's
        // `else set` -- written over. A write over an expired row makes
        // one, as every read saw it gone. Asked before anything is taken
        // or written; a collection no statement is bound to is a byte.
        let events = match insert && else_set.is_none() {
            true => stored::INSERT,
            false => stored::INSERT | stored::SET,
        };
        #[cfg(feature = "statements")]
        let wake = bound & events != 0 && self.bind(collection, bound & events)?;
        #[cfg(not(feature = "statements"))]
        let wake = match bound & events != 0 && !self.unbound {
            true => return Err(self.bound_refused(collection, bound & events)),
            false => false,
        };
        let hooks = registry.hooks();
        let ctx = EvalCtx {
            params,
            registry,
            clock: self.clock,
        };

        // Built and encoded beside the readers, where the block was
        // prepared against the schema the collection holds
        // ([`Self::prepare`]); here otherwise, as they always were.
        #[cfg(not(target_arch = "wasm32"))]
        let ready = self.take_ready(cid, &schema);
        #[cfg(not(target_arch = "wasm32"))]
        let built = match ready {
            Some((first, count)) => self.take_built(first, count),
            None => {
                let mut built = Vec::with_capacity(docs.len());
                build_docs(&schema, collection, docs, docs_param, &ctx, &mut built)?;
                built
            }
        };
        // Asked of the memory where they are many, as `build_docs` grows
        // it: a statement's hundreds of thousands of documents past the
        // reserve are refused (`room::docs_list`).
        #[cfg(target_arch = "wasm32")]
        let built = {
            let mut built = room::docs_list(docs.len())?;
            build_docs(&schema, collection, docs, docs_param, &ctx, &mut built)?;
            built
        };
        // The payloads encoded with them are the documents' as written
        // only where no hook may change one.
        #[cfg(not(target_arch = "wasm32"))]
        let encoded = !hooks.iter().any(|h| h.rewrites());
        if let Some(set) = else_set {
            self.weighed(built.len().max(1), || set_units(set, params))?;
        }
        // An upsert's pairs, bound once a statement as a `set`'s are, `new.f`
        // reading the document put.
        let assigns: Option<Vec<Assign>> = else_set.map(|set| {
            set.iter()
                .map(|(key, e)| Assign {
                    key,
                    at: schema.field_pos(key),
                    calc: Calc::bind_upsert(&schema, e, &ctx),
                })
                .collect()
        });
        if collate::PARTIAL {
            collate::refuse(
                built
                    .iter()
                    .fold(0, |m, d| m | collation_missing(&schema, d)),
            )?;
        }
        // A row past its time (`@ttl`) is out of every read, and so out of
        // a write's way: an id it holds is taken as free, a `@unique` value
        // it holds is let go of with it. Otherwise a lock taken by
        // `insert` and left to expire stayed held until the sweeper came
        // by, up to a minute later.
        let unique = schema.has_unique();
        // A write waking a binding asks too: a `put` over an expired row
        // makes one, as every read saw it gone, and a binding is told what
        // every read saw.
        let expiry = match insert || unique || wake {
            true => self.expiry_in(&schema),
            false => None,
        };

        let mut n = 0usize;
        // What the rows an upsert set have grown by.
        let mut made = Made::default();
        // The documents written, whose vectors wait to be linked as a batch
        // ([`Self::index_written`]). A row whose record lies at or past the
        // first one's is one of theirs ([`Store::wrote_after`]): a write
        // over it or taking it out links them first ([`Self::link_written`]).
        // Asked of that first document's record, a `put` holds nothing more
        // across its documents: a lone `put` over REST is 4 instructions of
        // the program's own more than before any batch was linked first,
        // and a `put` of 100 documents writing over rows 685, where the
        // store's mark held from the batch's start -- seven words -- and
        // whether the collection keeps a graph made them 10 and 983.
        #[cfg(not(target_arch = "wasm32"))]
        let mut written: Vec<Document> = Vec::with_capacity(built.len());
        // In the module made as the list of them is (`room::docs_list`).
        #[cfg(target_arch = "wasm32")]
        let mut written: Vec<Document> = room::docs_list(built.len())?;
        #[cfg(not(target_arch = "wasm32"))]
        let prepared = ready.is_some();
        #[cfg(target_arch = "wasm32")]
        let prepared = false;
        // Room in the graphs for every vector the statement writes, which
        // they take in one batch after its documents, and in the tables for
        // its keys (`room.rs`). A lone document's is asked as it is written,
        // of the collection looked up for it there, not looked up again here.
        #[cfg(target_arch = "wasm32")]
        let lone = built.len() == 1;
        #[cfg(target_arch = "wasm32")]
        if !lone {
            room::batch_holds(self.collections.get_mut(collection).unwrap(), &built)?;
        }
        for (i, mut doc) in built.into_iter().enumerate() {
            #[cfg(target_arch = "wasm32")]
            let _ = i;
            if let (Some(cut), true) = (expiry, unique) {
                let waiting = Some((&mut written, prepared));
                self.let_go_expired(collection, &schema, &doc, cut, hooks, waiting)?;
            }
            // Short of memory, a document more is not written: what the
            // statement wrote is put back (`room.rs`). Asked before an id is
            // handed out: refused after, a collection's first in the block
            // kept it, with no mark of the block's to hand it out again.
            #[cfg(target_arch = "wasm32")]
            room::room_for(collection)?;
            let mut c = self.collections.get_mut(collection).unwrap();
            #[cfg(target_arch = "wasm32")]
            if lone {
                room::doc_holds(c, &doc)?;
            }
            let mark = c.store.mark();
            // The row an upsert sets rather than the document written.
            let mut held = None;
            let named = doc.id != 0;
            let op = if doc.id == 0 {
                doc.id = c
                    .store
                    .allocate_id()
                    .ok_or_else(|| no_id_left(collection))?;
                WriteOp::Insert
            } else if c.store.contains(doc.id) {
                let gone = match expiry {
                    Some(cut) => expired(c, doc.id, cut)?,
                    None => false,
                };
                if insert && !gone {
                    if !if_absent {
                        // The statement is a block: what it wrote before
                        // this one is put back with it.
                        return Err(Error::Duplicate(format!(
                            "`{collection}` holds a document {} already: insert makes new \
                             ones, put writes over",
                            doc.id
                        )));
                    }
                    if assigns.is_none() {
                        continue;
                    }
                    held = Some(doc.id);
                }
                WriteOp::Update
            } else {
                WriteOp::Insert
            };
            if held.is_none() {
                // Remembered before the hooks, which may panic -- the id
                // handed out above is handed out again with the block's
                // mark -- and before the row written over leaves the
                // indexes: a panic from here to the document's last index
                // finds it to put back. Passed over below, it is forgotten.
                // The hooks keep the id it is remembered by ([`ask_hooks`]).
                if let Some(b) = &mut self.block {
                    b.remember(cid, doc.id, c, mark);
                }
                // Before anything is written, as a taken id is refused above
                // -- and the id handed out above handed out again, as a block
                // put back hands its ids out again: nothing of this document
                // is in the store for the block's mark to take back.
                // The document written over, read before the hooks: a hook
                // judges a write over one by what it changes.
                let old = match op {
                    WriteOp::Update => c.store.read(&schema, doc.id)?,
                    _ => None,
                };
                let checked = ask_hooks(hooks, &schema, op, &mut doc)
                    .and_then(|_| match &old {
                        Some(old) => hooks
                            .iter()
                            .try_for_each(|h| h.before_overwrite(&schema, old, &doc)),
                        None => Ok(()),
                    })
                    // Asked only of a collection holding a unique index,
                    // known once a statement: asked of each document, the
                    // look at every field's index and every index over
                    // several fields took a put in a block of 1 000 from
                    // 530 ns to 545; asked once, 529.
                    .and_then(|_| match unique.then(|| c.unique_clash(&doc)) {
                        None => Ok(true),
                        // `if absent` passes over a value held as an id held.
                        Some(Err(Error::Duplicate(_))) if if_absent => Ok(false),
                        Some(r) => r.map(|_| true),
                    });
                match checked {
                    Ok(true) => {}
                    Ok(false) => {
                        c.store.rewind(mark);
                        // The row holding the first `@unique` value it
                        // holds, in the order the fields are declared.
                        if assigns.is_some() {
                            held = c.unique_holders(&doc)?.first().map(|(_, d)| *d);
                        }
                        // Passed over, or the row holding it set instead,
                        // it writes nothing for the block to put back, and
                        // its entry goes: kept, an `if absent` passing over
                        // many rows left one for each. A refusal keeps its
                        // entry, which puts back nothing: it ends the
                        // statement, and the statement's block is put back.
                        if let (Some(b), true) =
                            (&mut self.block, held.is_some() || assigns.is_none())
                        {
                            b.was.pop();
                        }
                        if assigns.is_none() {
                            continue;
                        }
                        if !named {
                            doc.id = 0;
                        }
                    }
                    Err(e) => {
                        c.store.rewind(mark);
                        return Err(e);
                    }
                }
                if held.is_none() {
                    // The payload encoded here where no preparation holds
                    // it, and held to a frame's length and the row's
                    // vectors to their graphs' nodes before the row written
                    // over leaves its indexes: a refusal changes nothing,
                    // and the statement's block is put back. A prepared
                    // payload was held where it was encoded
                    // ([`Self::prepare`]).
                    #[cfg(not(target_arch = "wasm32"))]
                    let at = ready.filter(|_| encoded).map(|(at, _)| at + i);
                    #[cfg(not(target_arch = "wasm32"))]
                    let made = match at {
                        Some(_) => Vec::new(),
                        None => Store::encode_doc(&schema, &doc),
                    };
                    #[cfg(target_pointer_width = "64")]
                    if made.len() > crate::store::payload_most() || c.crowded(written.len()) {
                        let refused = crate::store::payload_fits(made.len())
                            .and_then(|()| nodes_past(c, &doc, old.as_ref(), &written));
                        if let Err(e) = refused {
                            c.store.rewind(mark);
                            return Err(e);
                        }
                    }
                    // Drop the old index entries when overwriting.
                    if let Some(old) = &old {
                        // A row this statement wrote has its vector waiting
                        // in `written`, not in the graph: the batch is
                        // linked first, as an upsert links it below and a
                        // replica's apply does an id met twice, so the old
                        // vector leaves the graph here. Left waiting, it
                        // was linked as the statement ended, over a row
                        // holding another vector or none, and `near` found
                        // it (`tests/model.rs`). Two looks at the offset
                        // index a row written over, and only beside a graph
                        // and a batch, the graph asked first: reading the
                        // batch's first document first cost a `put` of 100
                        // documents writing over rows 195 instructions more.
                        let ours = |w: &Document| c.store.wrote_after(w.id, doc.id);
                        if !c.vectors.is_empty() && written.first().is_some_and(ours) {
                            self.link_written(collection, &mut written, prepared);
                            c = self.collections.get_mut(collection).unwrap();
                        }
                        c.unindex_doc(old, Some(&doc));
                    }
                    #[cfg(not(target_arch = "wasm32"))]
                    let payload = match at {
                        // `at` names a document only where its statement's
                        // were built and encoded, each with its payload
                        // ([`Prepared::payload`]), and `made` is then empty:
                        // a payload missing there is no write's, never one
                        // written empty.
                        Some(at) => (self.preparation.payload(at))
                            .expect("a document a preparation built has its payload"),
                        None => &made[..],
                    };
                    #[cfg(target_arch = "wasm32")]
                    let payload = Store::encode_doc(&schema, &doc);
                    // In a block, the frame made where the block keeps it.
                    #[cfg(not(target_arch = "wasm32"))]
                    let frame = match self.block.as_mut() {
                        Some(b) => {
                            c.store.append_onto(OP_PUT, doc.id, payload, &mut b.frames);
                            b.heads.push((REC_DATA, cid, b.frames.len()));
                            None
                        }
                        None => Some(c.store.append(OP_PUT, doc.id, payload)),
                    };
                    #[cfg(target_arch = "wasm32")]
                    let frame = c.store.append(OP_PUT, doc.id, &payload);
                    c.index_scalar(&doc, old.as_ref());
                    #[cfg(not(target_arch = "wasm32"))]
                    if let Some(frame) = frame {
                        self.wal(REC_DATA, cid, &frame)?;
                    }
                    #[cfg(target_arch = "wasm32")]
                    self.wal(REC_DATA, cid, &frame)?;
                    self.note(cid, doc.id);
                    for h in hooks {
                        h.after_write(collection, op, &doc)?;
                    }
                    // Asked its bindings' conditions as it is written, out of
                    // line, where whether it was past its time is read
                    // again: the loop over a collection no statement is
                    // bound to keeps the registers it had (*What a binding
                    // costs a write*, named-statements.md).
                    #[cfg(feature = "statements")]
                    if wake {
                        self.woke_put(registry, expiry, old.as_ref(), &doc)?;
                    }
                    if let Some((ids, ops)) = answered.as_deref_mut() {
                        ids.push(doc.id);
                        ops.push(op);
                    }
                    written.push(doc);
                    n += 1;
                    continue;
                }
            }
            // The upsert: the row held is set as `set` sets a row, the
            // document `new`. The vectors written before it are linked
            // first, so that a row this statement wrote and now sets is
            // in the graph as it stood, and its new vector replaces it.
            let (Some(id), Some(assigns)) = (held, &assigns) else {
                continue;
            };
            if !written.is_empty() {
                self.link_written(collection, &mut written, prepared);
            }
            if self.set_row(
                collection,
                &schema,
                cid,
                (id, wake),
                assigns,
                &ctx,
                hooks,
                (Some(&doc), &mut made),
            )? {
                if let Some((ids, ops)) = answered.as_deref_mut() {
                    ids.push(id);
                    ops.push(WriteOp::Update);
                }
                n += 1;
            }
            // As a `set`'s rows ([`Self::update_rows`]): none written before
            // this one waits for its graph.
            #[cfg(not(target_arch = "wasm32"))]
            self.spill_when_due()?;
        }
        self.index_written(collection, &mut written);
        // What it wrote, for the caller to let go of after the lock.
        #[cfg(not(target_arch = "wasm32"))]
        if ready.is_some() {
            self.preparation.spend(&mut written);
        }
        Ok(n)
    }

    /// The vectors of the documents a `put` wrote, indexed in a batch:
    /// construction can parallelise. In a block that defers, the block's
    /// statements are one batch. The browser lets the documents go here;
    /// natively the caller does, or keeps them for after the lock.
    #[cfg_attr(not(target_arch = "wasm32"), allow(clippy::ptr_arg))]
    fn index_written(&mut self, collection: &str, written: &mut Vec<Document>) {
        let c = self.collections.get_mut(collection).unwrap();
        match self.block.as_mut().filter(|b| DEFERS && b.defers) {
            Some(b) => {
                c.defer_vectors_batch(written, &mut b.waiting);
                self.link_waiting(LINK_AT);
            }
            None => c.index_vectors_batch(written),
        }
        // Natively the caller lets them go, or a preparation keeps them to
        // be let go of after the lock.
        #[cfg(target_arch = "wasm32")]
        written.clear();
    }

    /// Finds the ids of the documents matching the filter.
    fn matching_ids(
        &self,
        collection: &str,
        filter: &Option<Expr>,
        params: &[Value],
    ) -> Result<Vec<DocId>> {
        self.matching_ids_capped(collection, filter, params, None)
    }

    /// [`Self::matching_ids`], stopping after `cap` matches. The ids come out
    /// ascending either way, so the capped list is exactly the front of the
    /// full one. Before the cap a page of twenty evaluated the filter over
    /// every document: over a million rows `where price >= 0 limit 20` took
    /// 69.6 ms and now 0.002 ms, and `limit 20` with no filter at all took
    /// 2.4 ms, spent listing every id first.
    #[inline(always)]
    fn matching_ids_capped(
        &self,
        collection: &str,
        filter: &Option<Expr>,
        params: &[Value],
        cap: Option<usize>,
    ) -> Result<Vec<DocId>> {
        self.matching_ids_to(collection, filter, params, cap, cap.unwrap_or(usize::MAX))
    }

    /// [`Self::matching_ids_capped`], `want` -- how many matches bound how
    /// wide a range an index is read for ([`Self::filter_candidates`]) --
    /// given apart from the cap. One body for both: inlined into each,
    /// it was 1.0 KB more of the browser module.
    #[inline(never)]
    fn matching_ids_to(
        &self,
        collection: &str,
        filter: &Option<Expr>,
        params: &[Value],
        cap: Option<usize>,
        range_want: usize,
    ) -> Result<Vec<DocId>> {
        let c = self.collection(collection)?;
        let ctx = EvalCtx {
            params,
            registry: &self.registry,
            clock: self.clock,
        };
        let want = cap.unwrap_or(usize::MAX);

        // What this thread's budget has left (`--call-max-rows`,
        // `--request-max-rows`), `usize::MAX` outside one: asked once a
        // pass, by the pass's length, never a row. A pass no longer than
        // the room runs the loop every other statement's runs, and one past
        // it that would test every row it names is refused before it reads
        // one. A `take(room + 1)` around every scoped scan was 5
        // instructions a row, 0.69% of a scan of a million.
        let room = self.call_room();
        let Some(f) = filter else {
            plan(|| "filter: none, rows in id order".into());
            let n = cap.unwrap_or(usize::MAX).min(c.store.len());
            self.examine(n.saturating_mul(1 + self.apart(c)))?;
            return Ok(match cap {
                Some(k) => c.store.iter_ids().take(k).collect(),
                None => c.store.ids(),
            });
        };

        let mut out = Vec::new();
        let tested;
        // What each of them is charged.
        let mut each = 1;
        // The rows an equality's bucket gave each hold it, and are tested
        // without it. Under a token's rules it is mostly the rule's own,
        // `owner = $jwt.sub` over its bucket, which fennec-http asks before
        // the statement's terms: asked again of each row, a scoped count
        // over a bucket of 20 000 of 100 000 rows by a term of the
        // statement's matching one took 712 -> 924 us; without it 595, its
        // field no longer read (indexes.md, *Bound filters*). The browser
        // module holds no rules, and binds the filter whole.
        #[cfg(not(target_arch = "wasm32"))]
        let (found, test) = {
            let mut held = None;
            let found = self.candidates_held(c, f, params, range_want, &mut held)?;
            // The index's answer is the filter's: no filter is bound for
            // rows that need no second look. Bound before, every read by an
            // id or by a bucket made one it never asked, and freed it
            // (indexes.md, *Bound filters*). The browser module binds first
            // and answers below, as it did: answered ahead of the binding
            // there too, it was 8 bytes larger.
            if let Some((mut b, true)) = found {
                b.truncate(want);
                self.examine(b.len())?;
                return Ok(b);
            }
            let test = match held {
                Some(eq) => Filter::without(c, f, &ctx, eq),
                None => Filter::new(c, f, &ctx),
            };
            (found, test)
        };
        #[cfg(target_arch = "wasm32")]
        let test = Filter::new(c, f, &ctx);
        #[cfg(target_arch = "wasm32")]
        let found = self.filter_candidates(c, f, params, range_want)?;
        let scanned = match found {
            // The filter is exactly what the index answered: no row needs a
            // second look.
            Some((mut b, true)) => {
                b.truncate(want);
                self.examine(b.len())?;
                return Ok(b);
            }
            Some((mut b, false)) => {
                if b.len() > room {
                    if want == usize::MAX {
                        self.examine(b.len())?;
                    }
                    // A cap may stop it within the room: one row past it is
                    // refused below.
                    b.truncate(room + 1);
                }
                tested = test_each::<false>(b.into_iter(), want, 0, &test, &ctx, &mut out)?;
                false
            }
            // No index: the full scan, read lazily so a cap stops it early,
            // from the lowest id the filter lets through.
            None => {
                // The browser leaves it out: 0.4 KB brotli of its module,
                // for collections it holds in memory.
                #[cfg(not(target_arch = "wasm32"))]
                let from = f.conjunct_id_floor(params).unwrap_or(0);
                #[cfg(not(target_arch = "wasm32"))]
                let ids = c.store.iter_ids_from(from);
                #[cfg(target_arch = "wasm32")]
                let (from, ids) = (0, c.store.iter_ids());
                let rows = c.store.len();
                each += self.apart(c);
                let room = room / each;
                if rows > room && from == 0 && want == usize::MAX {
                    self.examine(rows.saturating_mul(each))?;
                }
                // How far a cap or an id floor lets a pass past the room go
                // is not known: its loop alone asks, as it counts.
                tested = match rows > room {
                    true => test_each::<true>(ids, want, room, &test, &ctx, &mut out)?,
                    false => test_each::<false>(ids, want, 0, &test, &ctx, &mut out)?,
                };
                true
            }
        };
        self.examine(tested.saturating_mul(each))?;
        plan(|| {
            let what = if scanned {
                format!("a full scan, {tested} of {} rows tested", c.store.len())
            } else {
                format!("{tested} candidates tested")
            };
            let stop = if out.len() == want {
                ", stopped at the page"
            } else {
                ""
            };
            format!("filter: {what}, {} matched{stop}", out.len())
        });
        Ok(out)
    }

    /// The rows an index narrows a filter to, ascending and live, and
    /// whether they are the answer itself -- `None` when no index narrows
    /// it and every row has to be tested. `want` is how many matches the
    /// caller will take, which bounds how wide a range is worth reading.
    fn filter_candidates(
        &self,
        c: &Collection,
        f: &Expr,
        params: &[Value],
        want: usize,
    ) -> Result<Option<(Vec<DocId>, bool)>> {
        self.candidates_held(c, f, params, want, &mut None)
    }

    /// [`Self::filter_candidates`], and natively in `held` the equality --
    /// its field and value -- whose bucket the rows are where one is: every
    /// row holds it, as the bucket is a bare equality's whole answer
    /// ([`Expr::is_bare_equality`]), so a test of them need not ask it
    /// ([`Filter::without`]). The browser module, which holds no token's
    /// rules, tests the whole filter as it did.
    fn candidates_held<'f>(
        &self,
        c: &Collection,
        f: &'f Expr,
        params: &'f [Value],
        want: usize,
        held: &mut Option<(&'f str, &'f Value)>,
    ) -> Result<Option<(Vec<DocId>, bool)>> {
        // Hash index pushdown. The candidate set is picked from the smallest
        // of the indexable equalities in the `and` chain.
        let mut eqs = Vec::new();
        f.conjunct_equalities(params, &mut eqs);
        let mut candidates: Option<Vec<DocId>> = None;
        // Which index the candidates came from, for `explain`: a field's, or
        // one over several fields said whole.
        let mut source: (&str, &str) = ("", "");
        let mut composed_said: Option<String> = None;
        let mut given = None;
        for (field, val) in eqs {
            if field == "id" {
                let Some(hit) = id_candidates(&c.store, &[val]) else {
                    continue;
                };
                if candidates
                    .as_ref()
                    .map(|c| hit.len() < c.len())
                    .unwrap_or(true)
                {
                    candidates = Some(hit);
                    source = (BY_ID, "id");
                    given = Some((field, val));
                }
                continue;
            }
            let Some(map) = c.hash(field)? else {
                continue;
            };
            // The bucket key is produced on the write path from the value
            // coerced to the field's type (`10` -> `10.0`), so the lookup has
            // to go through the same conversion. Otherwise `price = 10` on
            // `price float @hash` would find an empty bucket and silently
            // return 0 rows -- the mere presence of the index would change the
            // query's answer. A literal that cannot be coerced (`year = "abc"`)
            // skips the index and leaves the decision to the eval path.
            let Some(key) = lookup_key(&c.schema, field, val) else {
                continue;
            };
            let bucket = map.get(&key).map_or_else(Vec::new, Bucket::to_vec);
            if candidates
                .as_ref()
                .map(|c| bucket.len() < c.len())
                .unwrap_or(true)
            {
                candidates = Some(bucket);
                source = (BY_HASH, field);
                given = Some((field, val));
            }
        }

        // `in` over a hash field is the union of one bucket per element. It
        // is compared against the equalities above under the same
        // smallest-wins rule, so a query carrying both still picks whichever
        // candidate set is narrower.
        let mut ins = Vec::new();
        f.conjunct_in_sets(params, &mut ins);
        // Whether the chosen candidate set *is* the answer. `in` needs its own
        // flag where a single equality has `is_bare_equality`: without it the
        // union is re-evaluated row by row, which on a 56 374-document bucket
        // costs 3.2 ms against the 90 us the same bucket takes as `= x`.
        let mut bare_in = false;
        for (field, vals) in ins {
            if field == "id" {
                let Some(hit) = id_candidates(&c.store, &vals) else {
                    continue;
                };
                if candidates
                    .as_ref()
                    .map(|c| hit.len() < c.len())
                    .unwrap_or(true)
                {
                    candidates = Some(hit);
                    source = ("the id index, `in`", "id");
                    given = None;
                    bare_in = matches!(f, Expr::In(..) | Expr::InParam(..));
                }
                continue;
            }
            let Some(map) = c.hash(field)? else {
                continue;
            };
            let mut union: Vec<DocId> = Vec::new();
            let mut ends: Vec<usize> = Vec::new();
            let mut whole = true;
            // The keys met since the buckets held more ids than there are
            // rows, as only a list that repeats one can: `in ('a', 'a',
            // ...)`, 7 KB of a value half a million rows hold, laid its
            // bucket down a thousand times, 4 GB of ids.
            #[cfg(not(target_arch = "wasm32"))]
            let mut met: Option<HashIndex> = None;
            for v in vals {
                // The same coercion the single equality needs, and for the
                // same reason. An element the index cannot express takes the
                // whole list back to the eval path: a union missing one
                // element's rows is a wrong answer, not a slow one.
                let Some(key) = lookup_key(&c.schema, field, v) else {
                    whole = false;
                    break;
                };
                if let Some(bucket) = map.get(&key) {
                    #[cfg(not(target_arch = "wasm32"))]
                    if let Some(met) = &mut met {
                        if met.get(&key).is_some() {
                            continue;
                        }
                        met.add(key, 0);
                    }
                    // Where the run before ends, from the second bucket on:
                    // one bucket, the usual list, is its own answer, and
                    // noting its end was an allocation more a query.
                    if !union.is_empty() {
                        ends.push(union.len());
                    }
                    union.extend(bucket.iter());
                    #[cfg(not(target_arch = "wasm32"))]
                    if union.len() > c.store.len() && met.is_none() {
                        union.sort_unstable();
                        union.dedup();
                        ends.clear();
                        met = Some(HashIndex::default());
                    }
                }
            }
            if !whole {
                continue;
            }
            // The union is k buckets laid end to end, each ascending. One is
            // its own answer; up to eight are merged where they are known to
            // end, and past that the ids are sorted. The stable sort that
            // did this found the runs again a comparison at a time, its code
            // -- a stable sort of ids, for this alone -- 3.4 KB of the
            // browser module. Over runs of random ids, merged against it and
            // the unstable sort every other list of ids takes: 2 runs of 200
            // 0.5 us against 1.6 and 2.2, 8 of 200 6.0 against 14.7 and 9.6,
            // 12 of 200 21.7 against 26.7 and 14.6, 2 000 of 10 846 against
            // 233 and 166.
            if !ends.is_empty() {
                ends.push(union.len());
                match ends.len() <= 8 {
                    true => merge_runs(&mut union, &mut ends),
                    false => union.sort_unstable(),
                }
            }
            // Two elements can coerce to the same key (`year in [2024,
            // 2024.0]`), and a document reached twice would be counted twice
            // by `count` and emitted twice by `get`.
            union.dedup();
            if candidates
                .as_ref()
                .map(|c| union.len() < c.len())
                .unwrap_or(true)
            {
                candidates = Some(union);
                source = ("the hash index, `in`, on", field);
                given = None;
                // Exact only when the list is the whole filter. With anything
                // `and`ed on, every candidate still has to be tested -- and a
                // filter holding an equality as well cannot be a bare `in`,
                // so this cannot be set by the wrong branch.
                bare_in = matches!(f, Expr::In(..) | Expr::InParam(..));
            }
        }

        // An index over several fields narrows to the run of its entries the
        // equalities on its first parts and a range on the next name --
        // counted exactly, two searches a span, before anything is gathered,
        // and taken under the rule a range is: while it is smaller than what
        // is in hand and than half the collection, past which the scan is
        // cheaper. Its rows apart, which no span holds, are candidates too.
        // Whether it is the answer is its own to say (`Composed::exact`),
        // since the rows apart need a look.
        let mut composed_exact: Option<bool> = None;
        if cfg!(feature = "composite") {
            let n = c.store.len();
            for at in 0..c.composites.len() {
                let comp = &c.composites[at].0;
                if !names_first(Some(f), params, &comp.keys[0].0) {
                    continue;
                }
                let Some(ix) = c.composite(at)? else {
                    continue;
                };
                let p = composed(comp, ix, Some(f), params);
                if p.fixed == 0 && !p.ranged {
                    continue;
                }
                let count = p.spans.iter().map(|s| ix.count(s)).sum::<usize>() + ix.apart().len();
                let mut cap = candidates.as_ref().map_or(n / 2, |b| b.len()).min(n / 2);
                if want != usize::MAX {
                    cap = cap.min(want.saturating_mul(64).max(4096));
                }
                if count > cap || candidates.as_ref().is_some_and(|b| count >= b.len()) {
                    plan(|| {
                        format!(
                            "filter: {} not used, its {count} rows are more than the other plans read",
                            composed_text(comp, &p)
                        )
                    });
                    continue;
                }
                let mut ids = Vec::with_capacity(count);
                for s in &p.spans {
                    ix.ids(s, usize::MAX, &mut ids);
                }
                // A row apart may lie in a span too: once each.
                if !ix.apart().is_empty() {
                    ids.extend_from_slice(ix.apart());
                    ids.sort_unstable();
                    ids.dedup();
                }
                candidates = Some(ids);
                given = None;
                composed_said = Some(composed_text(comp, &p));
                composed_exact = Some(p.exact);
            }
        }

        // Comparisons over an ordered index narrow to a range. It is collected
        // only while it stays smaller than the candidates already in hand and
        // than the scan it would replace: past half the collection the scan
        // is cheaper than gathering and sorting the ids, and a page of twenty
        // over a wide range is found sooner by the scan in id order.
        let mut bare_range = false;
        if !c.sorted.is_empty() {
            let mut ranges = Vec::new();
            f.conjunct_ranges(params, &mut ranges);
            let n = c.store.len();
            for (field, _) in &c.sorted {
                if !ranges.iter().any(|r| r.0 == field) {
                    continue;
                }
                let Some(fd) = c.schema.indexed(field) else {
                    continue;
                };
                let Some((range, exact)) = sorted_range(fd, field, f, params) else {
                    continue;
                };
                let Some(ix) = c.sorted_index(field)? else {
                    continue;
                };
                if !ix.answers() {
                    plan(|| {
                        format!(
                            "filter: the ordered index on {field} not used, it holds a value \
                             it cannot order"
                        )
                    });
                    continue;
                }
                let mut cap = candidates.as_ref().map_or(n / 2, |b| b.len()).min(n / 2);
                if want != usize::MAX {
                    cap = cap.min(want.saturating_mul(64).max(4096));
                }
                if let Some(ids) = ix.range_ids(&range, cap) {
                    candidates = Some(ids);
                    source = ("the ordered index on", field);
                    given = None;
                    bare_range = exact && f.only_ranges_on(field, params);
                    bare_in = false;
                    (composed_exact, composed_said) = (None, None);
                } else {
                    plan(|| {
                        format!(
                            "filter: the ordered index on {field} not used, \
                             its range holds more than {cap} rows"
                        )
                    });
                }
            }
        }

        // A radius or a box over a point index narrows to the rows whose
        // key lies in its bounding box, under the same rule as a range:
        // while it stays smaller than what is in hand and than the scan.
        // Never the answer itself: each row's own point is tested.
        if cfg!(all(feature = "sorted", feature = "geo")) && !c.geo.is_empty() {
            let mut shapes = Vec::new();
            crate::geo::conjunct_shapes(f, params, &mut shapes);
            let n = c.store.len();
            for (field, shape) in shapes {
                let Some(ix) = c.geo_index(field)? else {
                    continue;
                };
                let mut cap = candidates.as_ref().map_or(n / 2, |b| b.len()).min(n / 2);
                if want != usize::MAX {
                    cap = cap.min(want.saturating_mul(64).max(4096));
                }
                if let Some(ids) = ix.candidates(&shape, cap) {
                    candidates = Some(ids);
                    source = ("the point index on", field);
                    given = None;
                    (bare_range, bare_in) = (false, false);
                    (composed_exact, composed_said) = (Some(false), None);
                } else {
                    plan(|| {
                        format!(
                            "filter: the point index on {field} not used, \
                             its box holds more than {cap} rows"
                        )
                    });
                }
            }
        }

        // The equality whose bucket the rows are, known where the bucket was
        // taken and let go wherever an `in`, a range, a box or an index over
        // several fields took its place. Told here by `explain`'s words, a
        // read by id or by a bucket paid 108 instructions of `memcmp` for
        // it (indexes.md, *Bound filters*).
        //
        // Letting it go is each set's own line to write: a set that took the
        // candidates and kept it would have rows no bucket gave tested
        // without a term, under a token's rules too. A debug build holds it
        // to those words, which every set says for `explain`, so any test
        // reaching a new set that kept it fails. Bound to the candidates in
        // one type, it could not be kept; but every set would move that
        // type, on the reads this was made cheaper for, where the check
        // costs a release build nothing.
        #[cfg(not(target_arch = "wasm32"))]
        {
            debug_assert_eq!(
                given.is_some(),
                composed_said.is_none() && (source.0 == BY_ID || source.0 == BY_HASH),
                "the equality held ({:?}) and the set the rows came from ({source:?}, \
                 {composed_said:?}) disagree",
                given.map(|(field, _)| field),
            );
            *held = given;
        }
        #[cfg(target_arch = "wasm32")]
        let _ = (held, given);
        Ok(candidates.map(|mut b| {
            b.sort_unstable();
            c.store.keep_held(&mut b);
            // If the filter is exactly that equality, or exactly a list that
            // was pushed down whole, or exactly the range an ordered index
            // expressed, no re-evaluation is needed.
            let exact = composed_exact
                .unwrap_or_else(|| f.is_bare_equality(params) || bare_in || bare_range);
            plan(|| {
                let (index, field) = source;
                let named = match (&composed_said, field == "id") {
                    (Some(said), _) => said.clone(),
                    (None, true) => index.to_string(),
                    (None, false) => format!("{index} {field}"),
                };
                let then = if exact { ", which is the answer" } else { "" };
                format!("filter: {named}, {} rows{then}", b.len())
            });
            (b, exact)
        }))
    }

    /// A filtered `near`, finding the filter's rows only as far as the plan
    /// needs them.
    ///
    /// The plan follows the size of that set. At most `probe_budget` rows --
    /// about the number of distances the ANN would measure anyway -- are
    /// searched exactly; more go through the ANN, whose candidates are tested
    /// against the filter; and an ANN that comes up short, because the filter
    /// correlates with the vector, falls back to searching the whole set.
    ///
    /// Finding the whole set first was nearly all of the query when no index
    /// narrows the filter: `year >= 2020` over 200 000 x 128 took 16.4 ms,
    /// of which the ANN was 0.14. But the plan only needs to know whether
    /// the set is larger than the budget, so the rows are probed until it is
    /// (1.1 ms), and the rest is read only where the whole set would have
    /// been used -- so the answer is the same one, row for row, and a filter
    /// under the budget costs what it did (17.9 ms against 17.6).
    #[allow(clippy::too_many_arguments)]
    fn filtered_near(
        &self,
        c: &Collection,
        sp: &Space,
        f: &Expr,
        qv: &[f32],
        want: usize,
        near: &Near,
        params: &[Value],
        ctx: &EvalCtx,
    ) -> Result<Vec<(DocId, f32)>> {
        let ix = sp.ix;
        let budget = ix.probe_budget(near.ef);
        let test = Filter::new(c, f, ctx);
        let matches = |id: DocId| test.matches(id, ctx);
        // A set an index names and sizes past the budget -- a hash bucket, a
        // union of them -- decides the plan without being gathered: 250 000
        // ids of a quarter's bucket, copied, sorted and looked up each, were
        // most of the 0.77 ms a filter keeping a quarter of a million rows
        // took, against 0.18 unfiltered. The walk's beam is widened until
        // about twice the page passes the filter: at the page exactly, 43%
        // of the walks at a beam of 40 came up short and searched the
        // quarter's 250 000 rows exactly. Where that beam would measure as
        // many vectors as the set holds, the set is searched exactly at
        // once, as the walk would have ended doing.
        if !near.exact {
            if let Some(size) = self.indexed_size(c, f, params)? {
                if size > budget {
                    let beam = near.ef.unwrap_or(ix.spec.ef_search).max(want);
                    let rows = c.store.len().max(1);
                    let wide = want
                        .saturating_mul(2)
                        .saturating_mul(rows)
                        .div_ceil(size)
                        .max(beam);
                    if ix.probe_budget(Some(wide)) < size {
                        plan(|| {
                            format!(
                                "filter: an index names {size} rows, more than the ANN budget \
                                 of {budget}; walked with a beam of {wide}"
                            )
                        });
                        let field = &near.field;
                        return self.filtered_walk(
                            c,
                            sp,
                            f,
                            qv,
                            want,
                            field,
                            Some(wide),
                            params,
                            &matches,
                            None,
                        );
                    }
                    plan(|| {
                        format!(
                            "filter: an index names {size} rows of {rows}, fewer than a beam of \
                             {wide} would measure to pass the page"
                        )
                    });
                    let mut probe = match self.filter_candidates(c, f, params, usize::MAX)? {
                        Some((rows, true)) => FilterProbe::done(rows),
                        Some((rows, false)) => FilterProbe::new(rows),
                        None => FilterProbe::new(self.ids_of(c)?),
                    };
                    probe.run(usize::MAX, matches)?;
                    self.examine(probe.tested.max(probe.matched.len()))?;
                    let ids = probe.into_sorted();
                    self.examine(weigh::wide(ix, ids.len()))?;
                    plan(|| format!("near: the {} rows searched exactly", ids.len()));
                    return sp.search_ids(qv, want, near.ef, &ids);
                }
            }
        }
        let mut probe = match self.filter_candidates(c, f, params, usize::MAX)? {
            Some((rows, true)) => FilterProbe::done(rows),
            Some((rows, false)) => FilterProbe::new(rows),
            None => FilterProbe::new(self.ids_of(c)?),
        };
        // `exact` is the verification path: it always scans everything.
        let cap = if near.exact { usize::MAX } else { budget + 1 };
        let total = probe.rows.len();
        let whole = probe.run(cap, matches)?;
        // The rows the filter tested, or an index answered exactly, charged
        // to a call as a scan's are: `exact` tests every one.
        self.examine(probe.tested.max(probe.matched.len()))?;
        // Rows an index answered exactly were not probed; that step said so.
        if total > 0 {
            plan(|| {
                let found = if whole {
                    "the whole set".to_string()
                } else {
                    format!("more than the ANN budget of {budget}")
                };
                format!(
                    "filter: probed {} of {total} rows, {} matched, {found}",
                    probe.tested,
                    probe.matched.len()
                )
            });
        }
        let field = &near.field;
        if whole {
            let ids = probe.into_sorted();
            self.examine(weigh::wide(ix, ids.len()))?;
            if !near.exact && ids.len() > budget {
                self.walks(ix, near.ef, want)?;
            }
            let accept = |id: DocId| ids.binary_search(&id).is_ok();
            return Ok(if near.exact {
                plan(|| {
                    format!("near: exact scan over every vector in {field}, the set as a test")
                });
                sp.search_exact(qv, want, &accept)?
            } else if ids.len() <= budget {
                // The set is smaller than the number of candidates the ANN
                // walk would measure anyway: the walk buys nothing, and
                // searching the set directly is both cheaper and exact.
                plan(|| {
                    format!(
                        "near: the {} rows searched exactly, under the ANN budget of {budget}",
                        ids.len()
                    )
                });
                sp.search_ids(qv, want, near.ef, &ids)?
            } else {
                let hits = sp.search(qv, want, near.ef, &mut |id| Ok(accept(id)))?;
                plan(|| {
                    format!(
                        "near: ANN over {field}, the set as a test, {} kept",
                        hits.len()
                    )
                });
                if hits.len() < want.min(ids.len()) {
                    plan(|| {
                        format!(
                            "near: the ANN came up short, the {} rows searched exactly",
                            ids.len()
                        )
                    });
                    sp.search_ids(qv, want, near.ef, &ids)?
                } else {
                    hits
                }
            });
        }
        self.filtered_walk(
            c,
            sp,
            f,
            qv,
            want,
            &near.field,
            near.ef,
            params,
            &matches,
            Some(probe),
        )
    }

    /// More rows match than the budget: the ANN, testing each candidate in
    /// distance order as `search` would test membership -- over codes only
    /// those still able to make the page (`Space::order`). `probe` is what
    /// has been found of the set, `None` for none of it yet.
    #[allow(clippy::too_many_arguments)]
    fn filtered_walk(
        &self,
        c: &Collection,
        sp: &Space,
        f: &Expr,
        qv: &[f32],
        want: usize,
        field: &str,
        ef: Option<usize>,
        params: &[Value],
        matches: &dyn Fn(DocId) -> Result<bool>,
        probe: Option<FilterProbe>,
    ) -> Result<Vec<(DocId, f32)>> {
        self.walks(sp.ix, ef, want)?;
        let mut tested = 0usize;
        let hits = sp.search(qv, want, ef, &mut |id| {
            tested += 1;
            Ok(c.store.contains(id) && matches(id)?)
        })?;
        plan(|| {
            format!(
                "near: ANN over {field}, {}, {tested} candidates tested, {} kept",
                beam(sp.ix, ef, want),
                hits.len()
            )
        });
        // The filter is applied after the candidates are gathered, so a
        // filter correlated with the vector can eliminate all of them. If the
        // result comes up short the rest of the set is found and searched
        // exactly, as it always was.
        if hits.len() < want {
            let mut probe = match probe {
                Some(p) => p,
                None => match self.filter_candidates(c, f, params, usize::MAX)? {
                    Some((rows, true)) => FilterProbe::done(rows),
                    Some((rows, false)) => FilterProbe::new(rows),
                    None => FilterProbe::new(self.ids_of(c)?),
                },
            };
            // The rest of the set, each row of it tested or an index's:
            // charged before it is.
            #[cfg(feature = "statements")]
            self.examine((probe.rows.len() - probe.tested).max(probe.matched.len()))?;
            probe.run(usize::MAX, matches)?;
            let ids = probe.into_sorted();
            self.examine(weigh::wide(sp.ix, ids.len()))?;
            if hits.len() < want.min(ids.len()) {
                plan(|| {
                    format!(
                        "near: the ANN came up short, the probe finished, {} rows searched exactly",
                        ids.len()
                    )
                });
                return sp.search_ids(qv, want, ef, &ids);
            }
        }
        Ok(hits)
    }

    /// How many rows the narrowest set an index names for `f` holds -- a
    /// hash bucket for an equality, the buckets of an `in`, the ids named
    /// -- counted without gathering it, as [`Self::filter_candidates`]
    /// would choose it; `None` where no index names one. A bucket may still
    /// hold a row deleted in a block not landed, so it is a bound.
    fn indexed_size(&self, c: &Collection, f: &Expr, params: &[Value]) -> Result<Option<usize>> {
        let mut best: Option<usize> = None;
        let mut take = |n: usize| best = Some(best.map_or(n, |b| b.min(n)));
        let mut eqs = Vec::new();
        f.conjunct_equalities(params, &mut eqs);
        for (field, val) in eqs {
            if field == "id" {
                take(1);
                continue;
            }
            let Some(map) = c.hash(field)? else {
                continue;
            };
            if let Some(key) = lookup_key(&c.schema, field, val) {
                take(map.get(&key).map_or(0, |b| b.len()));
            }
        }
        let mut ins = Vec::new();
        f.conjunct_in_sets(params, &mut ins);
        for (field, vals) in ins {
            if field == "id" {
                take(vals.len());
                continue;
            }
            let Some(map) = c.hash(field)? else {
                continue;
            };
            let mut sum = 0;
            let mut whole = true;
            for v in vals {
                match lookup_key(&c.schema, field, v) {
                    Some(key) => sum += map.get(&key).map_or(0, |b| b.len()),
                    None => {
                        whole = false;
                        break;
                    }
                }
            }
            if whole {
                take(sum);
            }
        }
        // An index over several fields whose first parts an equality fixes:
        // its spans counted, two searches each.
        for at in (0..c.composites.len()).filter(|_| cfg!(feature = "composite")) {
            if !names_first(Some(f), params, &c.composites[at].0.keys[0].0) {
                continue;
            }
            let Some(ix) = c.composite(at)? else {
                continue;
            };
            let p = composed(&c.composites[at].0, ix, Some(f), params);
            if p.fixed > 0 {
                take(p.spans.iter().map(|s| ix.count(s)).sum::<usize>() + ix.apart().len());
            }
        }
        Ok(best)
    }

    /// `order <field> limit N` answered by walking an ordered index and
    /// stopping at the page -- `None` when that is not the better plan.
    ///
    /// The walk visits rows in order and tests the filter on each, so it wins
    /// when the page fills early; an equality over a hash index, an `in`, or
    /// a narrow range on another ordered field names a small set that is
    /// cheaper to sort, and those keep the sorting path. Without a `limit`
    /// every row is emitted anyway, and `required` needs every candidate, so
    /// both keep it too. A range on the ordered field itself bounds the walk.
    fn walk_order(
        &self,
        c: &Collection,
        sel: &Select,
        params: &[Value],
        ctx: &EvalCtx,
    ) -> Result<Option<Vec<DocId>>> {
        // A key worked out of the row walks no index of a field's, but the
        // distance from a point one of a point's -- natively: a page's
        // module sorts the distances, the same rows, where the walk and
        // its call were 1.9 KB of it, 0.9 KB brotli, for a speed its few
        // thousand rows do not need.
        if let Some(i) = sel.order.iter().position(|s| s.expr.is_some()) {
            return match (&sel.order[..], &sel.order[i].expr) {
                ([s], Some(e)) if !cfg!(target_arch = "wasm32") => {
                    self.walk_distance(c, sel, s, e, params, ctx)
                }
                _ => Ok(None),
            };
        }
        if cfg!(feature = "composite") && !c.composites.is_empty() {
            if let Some(ids) = self.walk_composite(c, sel, params, ctx)? {
                return Ok(Some(ids));
            }
        }
        let [Sort {
            field,
            asc,
            collate,
            ..
        }] = sel.order.as_slice()
        else {
            return Ok(None);
        };
        // The index holds its field's order -- a collation's, or the
        // bytes' -- so a key in another one sorts.
        let own = c.schema.field(field).and_then(|f| f.collate);
        if collate.is_some_and(|c| Some(c) != own) {
            return Ok(None);
        }
        let (Some(ix), Some(limit)) = (c.sorted_index(field)?, sel.limit.map(|l| l.at(params)))
        else {
            return Ok(None);
        };
        if !ix.answers() {
            plan(|| {
                format!(
                    "order: the ordered index on {field} not walked, it holds a value it cannot \
                     order"
                )
            });
            return Ok(None);
        }
        if sel.lookup.as_ref().is_some_and(|l| l.required) {
            return Ok(None);
        }
        let want = limit.saturating_add(sel.offset.at(params));
        let mut range = None;
        let mut bare = true;
        if let Some(f) = &sel.filter {
            let indexed = |name: &str| name == "id" || c.hashes.contains_key(name);
            let mut eqs = Vec::new();
            f.conjunct_equalities(params, &mut eqs);
            let mut ins = Vec::new();
            f.conjunct_in_sets(params, &mut ins);
            if eqs.iter().any(|(n, _)| indexed(n)) || ins.iter().any(|(n, _)| indexed(n)) {
                plan(|| {
                    format!("order: the ordered index on {field} not walked, an equality names fewer rows")
                });
                return Ok(None);
            }
            let mut ranges = Vec::new();
            f.conjunct_ranges(params, &mut ranges);
            for (name, _, _) in &ranges {
                if name == field {
                    continue;
                }
                let (Some(other), Some(fd)) = (c.sorted_index(name)?, c.schema.indexed(name))
                else {
                    continue;
                };
                if !other.answers() {
                    continue;
                }
                if let Some((r, _)) = sorted_range(fd, name, f, params) {
                    if other.range_ids(&r, 4096).is_some() {
                        plan(|| {
                            format!(
                                "order: the ordered index on {field} not walked, \
                                 the range on {name} names fewer rows"
                            )
                        });
                        return Ok(None);
                    }
                }
            }
            let fd = c
                .schema
                .indexed(field)
                .expect("an ordered index has its field");
            let own = sorted_range(fd, field, f, params);
            bare = matches!(&own, Some((_, true))) && f.only_ranges_on(field, params);
            range = own.map(|(r, _)| r);
        }
        let mut out = Vec::with_capacity(want.min(4096));
        if want == 0 {
            return Ok(Some(out));
        }
        // A filter the index cannot narrow is tested as the walk passes each
        // row, and one that matches almost nothing would have the walk read
        // every row in key order: random reads, which over a million rows
        // took 237 ms against the scan's 121. Past an eighth of the
        // collection the scan is the better bet, and the rows walked so far
        // are what the wrong guess cost -- 1.25x the scan at worst, while a
        // filter matching 1% still fills the page in 0.29 ms against 125.
        let budget = (c.store.len() / 8).max(want);
        let (mut walked, mut gave_up) = (0usize, false);
        let test = sel.filter.as_ref().map(|f| Filter::new(c, f, ctx));
        ix.walk(!asc, range.as_ref(), |id| {
            if !bare {
                if let Some(test) = &test {
                    walked += 1;
                    if walked > budget {
                        gave_up = true;
                        return Ok(false);
                    }
                    if !test.matches(id, ctx)? {
                        return Ok(true);
                    }
                }
            }
            out.push(id);
            Ok(out.len() < want)
        })?;
        self.examine(walked.max(out.len()))?;
        plan(|| {
            let dir = if *asc { "" } else { " desc" };
            if gave_up {
                format!(
                    "order: walked the ordered index on {field}{dir}, gave up after {budget} rows \
                     with {} kept, back to the scan",
                    out.len()
                )
            } else if bare {
                format!(
                    "order: walked the ordered index on {field}{dir}, {} rows",
                    out.len()
                )
            } else {
                format!(
                    "order: walked the ordered index on {field}{dir}, {walked} rows tested, {} kept",
                    out.len()
                )
            }
        });
        Ok((!gave_up).then_some(out))
    }

    /// `order ... limit N` answered by walking an index over several
    /// fields -- `None` where none fits, or where another plan reads fewer
    /// rows.
    ///
    /// An index fits when the filter's equalities fix its first parts and
    /// the order reads the parts after them, each in its direction or every
    /// one the other way round (an order key an equality fixes holds one
    /// value, and orders nothing); a range on the first part it orders by
    /// bounds the walk. The walk is the run of entries those name, in the
    /// order asked: one whose filter the index says whole reads the page
    /// alone. One that tests the rest of the filter row by row is taken
    /// while its run -- counted exactly, two searches -- holds no more rows
    /// than the smallest set an equality over a hash index or the ids names,
    /// and gives up as an ordered index's walk does past an eighth of the
    /// collection. Of several that fit, the one the filter is wholly said
    /// by, and then the shortest run.
    fn walk_composite(
        &self,
        c: &Collection,
        sel: &Select,
        params: &[Value],
        ctx: &EvalCtx,
    ) -> Result<Option<Vec<DocId>>> {
        let (Some(limit), false) = (sel.limit.map(|l| l.at(params)), sel.order.is_empty()) else {
            return Ok(None);
        };
        if sel.lookup.as_ref().is_some_and(|l| l.required) {
            return Ok(None);
        }
        // The smallest set an index names for the filter, exactly -- an
        // equality's bucket, an `in`'s, the ids, an index over several
        // fields' run: what a walk testing the filter row by row is held to.
        let smallest = match &sel.filter {
            Some(f) => self.indexed_size(c, f, params)?,
            None => None,
        };
        // (index, plan, run, backwards, tie parts)
        let mut best: Option<(usize, Composed, usize, bool, usize)> = None;
        for at in 0..c.composites.len() {
            let comp = &c.composites[at].0;
            // Its first part fixed by the filter or read by the order.
            let first = &comp.keys[0].0;
            if !names_first(sel.filter.as_ref(), params, first)
                && !sel.order.iter().any(|s| s.field == *first)
            {
                continue;
            }
            let Some(ix) = c.composite(at)? else {
                continue;
            };
            if !ix.apart().is_empty() {
                plan(|| {
                    format!(
                        "order: the index on ({}) not walked, it holds a value it cannot order",
                        comp.keys_text()
                    )
                });
                continue;
            }
            let p = composed(comp, ix, sel.filter.as_ref(), params);
            let Some((back, next)) = walks(comp, p.fixed, p.inlisted, &sel.order, &c.schema) else {
                continue;
            };
            let run: usize = p.spans.iter().map(|s| ix.count(s)).sum();
            if !p.exact && smallest.is_some_and(|s| s < run) {
                plan(|| {
                    format!(
                        "order: {} not walked, an equality names fewer rows than its {run}",
                        composed_text(comp, &p)
                    )
                });
                continue;
            }
            let better = match &best {
                None => true,
                Some((_, q, r, ..)) => (p.exact && !q.exact) || (p.exact == q.exact && run < *r),
            };
            if better {
                best = Some((at, p, run, back, next));
            }
        }
        let Some((at, p, run, back, ties)) = best else {
            return Ok(None);
        };
        let ix = c.composite(at)?.expect("the index was there a moment ago");
        let comp = &c.composites[at].0;
        let want = limit.saturating_add(sel.offset.at(params));
        let mut out = Vec::with_capacity(want.min(4096));
        if want == 0 {
            return Ok(Some(out));
        }
        let budget = (c.store.len() / 8).max(want);
        let (mut walked, mut gave_up) = (0usize, false);
        let test = match p.exact {
            true => None,
            false => sel.filter.as_ref().map(|f| Filter::new(c, f, ctx)),
        };
        ix.walk(&p.spans, p.fixed, back, ties, &mut |id| {
            walked += 1;
            if let Some(test) = &test {
                if walked > budget {
                    gave_up = true;
                    return Ok(false);
                }
                if !test.matches(id, ctx)? {
                    return Ok(true);
                }
            }
            out.push(id);
            Ok(out.len() < want)
        })?;
        self.examine(walked)?;
        plan(|| {
            // One text for every outcome: each `format!` is code of its own
            // in the browser module.
            let (dir, read) = (if back { ", backwards" } else { "" }, walked.min(budget));
            let then = if gave_up {
                ", gave up, back to the scan"
            } else {
                ""
            };
            let tested = if p.exact { "read" } else { "tested" };
            format!(
                "order: walked {}{dir}, {read} of {run} rows {tested}, {} kept{then}",
                composed_text(comp, &p),
                out.len()
            )
        });
        Ok((!gave_up).then_some(out))
    }

    /// A `count` an index over several fields says whole -- its filter is
    /// that index's equalities and range, and no row of it apart -- counted
    /// off its chunks, two searches a span, with no id gathered: a tenant's
    /// rows in a range of days. `None` where none does, or where the count
    /// needs the rows: a facet, a `lookup`, a block open (whose writes the
    /// rows are read past, as `filter_candidates` reads them).
    fn count_composed(
        &self,
        c: &Collection,
        sel: &Select,
        params: &[Value],
    ) -> Result<Option<usize>> {
        if !cfg!(feature = "composite")
            || c.composites.is_empty()
            || sel.lookup.is_some()
            || sel.matcher.is_some()
            || !sel.facets.is_empty()
            || self.block.is_some()
        {
            return Ok(None);
        }
        let Some(f) = &sel.filter else {
            return Ok(None);
        };
        for at in 0..c.composites.len() {
            let comp = &c.composites[at].0;
            if !names_first(Some(f), params, &comp.keys[0].0) {
                continue;
            }
            let Some(ix) = c.composite(at)? else {
                continue;
            };
            let p = composed(comp, ix, Some(f), params);
            if p.exact && (p.fixed > 0 || p.ranged) {
                let n = p.spans.iter().map(|s| ix.count(s)).sum();
                plan(|| format!("count: {}, counted off its chunks", composed_text(comp, &p)));
                return Ok(Some(n));
            }
        }
        Ok(None)
    }

    /// `near`'s first `want` candidates, nearest first -- the filter's rows
    /// only, when there is one.
    fn run_near(
        &self,
        c: &Collection,
        sel: &Select,
        near: &Near,
        want: usize,
        params: &[Value],
        ctx: &EvalCtx,
    ) -> Result<Vec<(DocId, f32)>> {
        if let Some(m) = near.metric {
            metric_held(c, &near.field, m)?;
        }
        match c.schema.field(&near.field).map(|f| &f.ty) {
            Some(DataType::Sparse(dim)) => {
                return self.run_sparse_near(c, sel, near, *dim, want, params, ctx);
            }
            Some(DataType::Geo) if !cfg!(feature = "geo") => {
                return Err(not_built("`near` over a point", "geo"));
            }
            Some(DataType::Geo) => return self.run_geo_near(c, sel, near, want, params, ctx),
            _ => {}
        }
        #[cfg(not(feature = "vector"))]
        if let Some(f) = c.schema.field(&near.field) {
            if let (IndexKind::Vector(spec), DataType::Vector(dim, prec)) = (&f.index, &f.ty) {
                return self.near_stored(c, sel, near, spec, (*dim, *prec), want, params, ctx);
            }
        }
        let ix = c.vectors.get(&near.field).ok_or_else(|| {
            not_built_on(c, &near.field, "vector index", false).unwrap_or_else(|| {
                Error::Query(format!(
                    "field `{}` has no vector index (declare it with @hnsw)",
                    near.field
                ))
            })
        })?;
        call::once(&near.vector, ctx)?;
        let qv = near_vector(eval(&near.vector, &mut NoRow, ctx)?, &near.field)?;
        if qv.len() != ix.dim {
            return Err(Error::Type(format!(
                "the query vector must have {} dimensions, got {}",
                ix.dim,
                qv.len()
            )));
        }

        let sp = Space::new(c, ix, &near.field);
        if ix.unlinked() > 0 && !near.exact {
            plan(|| {
                format!(
                    "near: {} vectors of {} not linked into the graph yet, each measured",
                    ix.unlinked(),
                    near.field
                )
            });
        }
        let hits = match &sel.filter {
            // No filter: ANN directly, or a full scan when asked for -- or
            // when tombstones cut the ANN's answer short. One call each to
            // the walk and the scan: a second call site inlined the walk
            // again, 819 bytes of the browser module.
            None => {
                if near.exact {
                    plan(|| format!("near: exact scan over every vector in {}", near.field));
                } else {
                    plan(|| format!("near: ANN over {}, {}", near.field, beam(ix, near.ef, want)));
                }
                let (mut ef, mut exact, mut widened) = (near.ef, near.exact, false);
                loop {
                    if exact {
                        // Every vector measured, charged before it is
                        // (`--call-max-rows`, `--request-max-rows`): its
                        // hits alone, 10 rows were charged for a million
                        // vectors read. Its caller charges its hits as any
                        // `near`'s, the rows handed over.
                        self.examine(ix.len().saturating_add(weigh::wide(ix, ix.len())))?;
                        break sp.search_exact(&qv, want, &|_| true)?;
                    }
                    self.walks(ix, ef, want)?;
                    let hits = sp.search(&qv, want, ef, &mut |_| Ok(true))?;
                    match past_tombstones(ix, near, want, hits.len(), widened) {
                        Short::Whole => break hits,
                        Short::Wider(wider) => (ef, widened) = (Some(wider), true),
                        Short::Exact => exact = true,
                    }
                }
            }
            Some(f) => self.filtered_near(c, &sp, f, &qv, want, near, params, ctx)?,
        };
        Ok(hits)
    }

    /// `near` over a field declaring `@hnsw` in a build without the graph
    /// (`vector`): every vector measured, as `near ... exact` measures them
    /// in the full build -- the rows, their scores and their order -- so a
    /// module without the graph answers what the full one would, only
    /// slower past a few thousand rows. Over codes (`quant=`) the full
    /// build's exact search reads each document's own vector
    /// ([`order_exactly`]), and so does this; a bit index holds its vectors
    /// whole until it has [`crate::vector::BIT_TRAIN`] nodes, and is taken
    /// to hold them so while the collection has fewer distinct vectors --
    /// its tombstones, which counted there, are not known here. `ef` is
    /// taken and has nothing to widen.
    #[cfg(not(feature = "vector"))]
    #[allow(clippy::too_many_arguments)]
    fn near_stored(
        &self,
        c: &Collection,
        sel: &Select,
        near: &Near,
        spec: &crate::schema::VectorIndexSpec,
        (dim, prec): (usize, VecPrec),
        want: usize,
        params: &[Value],
        ctx: &EvalCtx,
    ) -> Result<Vec<(DocId, f32)>> {
        use crate::schema::Quant;
        call::once(&near.vector, ctx)?;
        let qv = near_vector(eval(&near.vector, &mut NoRow, ctx)?, &near.field)?;
        if qv.len() != dim {
            return Err(Error::Type(format!(
                "the query vector must have {dim} dimensions, got {}",
                qv.len()
            )));
        }
        let field = &near.field;
        let pos = c
            .schema
            .field_pos(field)
            .expect("a declared field is in the schema");
        // Every vector measured, charged as the full build's exact scan is.
        let ids = match &sel.filter {
            Some(_) => self.matching_ids(&sel.collection, &sel.filter, params)?,
            None => self.every_id(c)?,
        };
        plan(|| {
            format!(
                "near: exact scan over every vector in {field}, {} rows: this build has no graph",
                ids.len()
            )
        });
        let coded = match spec.quant {
            Quant::None => false,
            Quant::Int8 => true,
            // The nodes it would hold are its vectors told apart as it
            // stores them: documents holding one vector are one node.
            Quant::Bit => {
                let train = crate::vector::BIT_TRAIN;
                let (mut buf, mut nodes) = (Vec::new(), Vec::new());
                let mut ids = c.store.iter_ids();
                loop {
                    let Some(id) = ids.next() else {
                        nodes.sort_unstable();
                        nodes.dedup();
                        break nodes.len() >= train;
                    };
                    if c.store.read_vector_into(id, pos, &mut buf)? && buf.len() == dim {
                        nodes.push(crate::vector::stored_hash(spec.metric, prec, &buf));
                    }
                    if nodes.len() == 2 * train {
                        nodes.sort_unstable();
                        nodes.dedup();
                        if nodes.len() >= train {
                            break true;
                        }
                    }
                }
            }
        };
        if coded {
            let mut ids = ids.into_iter().map(|id| (id, f32::NEG_INFINITY));
            let keep = &mut |_| Ok(true);
            return Ok(order_exactly(&c.store, pos, spec.metric, &qv, &mut ids, want, keep)?.0);
        }
        let read = &mut |id, out: &mut Vec<f32>| c.store.read_vector_into(id, pos, out);
        crate::vector::search_stored(spec.metric, prec, &qv, want, &ids, read)
    }

    /// `near` over a `geo` field: the rows nearest the point first, in the
    /// order of `(distance(<their point>, <the point>), id)`, each scored
    /// by its distance in metres -- Redis's `GEOSEARCH ... ASC COUNT n
    /// WITHDIST`. The filter's rows only, and a row with no point never.
    /// Through the point index where it answers ([`Self::walk_geo_near`]),
    /// otherwise -- with `exact`, without the index, past what a walk is
    /// worth -- every row the filter passes measured: the same rows in the
    /// same order either way.
    #[allow(clippy::too_many_arguments)]
    fn run_geo_near(
        &self,
        c: &Collection,
        sel: &Select,
        near: &Near,
        want: usize,
        params: &[Value],
        ctx: &EvalCtx,
    ) -> Result<Vec<(DocId, f32)>> {
        if near.ef.is_some() {
            return Err(Error::Query(
                "`ef` widens a vector search's beam, and `near` over a point is exact".into(),
            ));
        }
        call::once(&near.vector, ctx)?;
        let Some(from) = crate::geo::point_of(&eval(&near.vector, &mut NoRow, ctx)?)? else {
            return Err(Error::Type(
                "`near` over a point takes a point, [lon, lat], and was given null".into(),
            ));
        };
        let pos = c
            .schema
            .field_pos(&near.field)
            .expect("a declared field is in the schema");
        if !near.exact {
            if let Some(hits) = self.walk_geo_near(c, sel, near, from, want, params, ctx)? {
                return Ok(hits);
            }
        }
        // Every point measured, charged as an exact vector scan is.
        let ids = match &sel.filter {
            Some(_) => self.matching_ids(&sel.collection, &sel.filter, params)?,
            None => self.every_id(c)?,
        };
        plan(|| format!("near: every point measured, {} rows", ids.len()));
        nearest_of(&c.store, pos, from, &ids, want)
    }

    /// [`Self::run_geo_near`] through the point index, `None` where it does
    /// not answer. A filter a hash index names few rows for -- a bucket,
    /// the buckets of an `in` -- has those measured (or the fewer a radius
    /// or a range names among them). Otherwise the index is walked nearest
    /// first ([`GeoIndex::nearest`]), each row tested against the filter as it
    /// comes, stopping at the page or past a radius the filter puts on the
    /// same point; a filter that passes almost nothing would have the walk
    /// test the whole collection out of order, so past an eighth of it the
    /// walk gives up, and every row the filter passes is measured instead.
    #[cfg(all(feature = "sorted", feature = "geo"))]
    #[allow(clippy::too_many_arguments)]
    fn walk_geo_near(
        &self,
        c: &Collection,
        sel: &Select,
        near: &Near,
        from: (f64, f64),
        want: usize,
        params: &[Value],
        ctx: &EvalCtx,
    ) -> Result<Option<Vec<(DocId, f32)>>> {
        let field = &near.field;
        let Some(ix) = c.geo_index(field)? else {
            return Ok(None);
        };
        let pos = c
            .schema
            .field_pos(field)
            .expect("a declared field is in the schema");
        let test = sel.filter.as_ref().map(|f| Filter::new(c, f, ctx));
        let passes = |id: DocId| match &test {
            Some(t) => t.matches(id, ctx),
            None => Ok(true),
        };
        // The farthest a row may lie: a radius the filter's `and` chain
        // puts on this field about the same point.
        let mut max = f64::INFINITY;
        if let Some(f) = &sel.filter {
            let mut shapes = Vec::new();
            crate::geo::conjunct_shapes(f, params, &mut shapes);
            for (name, s) in shapes {
                if let (true, crate::geo::Shape::Circle(p, r)) = (name == field, s) {
                    if p == from {
                        max = max.min(r);
                    }
                }
            }
            // A set an equality or an `in` names through a hash index, if
            // it is small: measured whole. Not a radius's own box: about
            // the same point the walk stops at the radius, and over 100 000
            // rows round cities a 50 km box held thousands of rows to
            // measure where the walk read a few dozen -- 440 us against 32.
            if self
                .indexed_size(c, f, params)?
                .is_some_and(|n| n <= GEO_SET)
            {
                if let Some((rows, exact)) = self.filter_candidates(c, f, params, usize::MAX)? {
                    let mut kept = Vec::with_capacity(rows.len());
                    for id in rows {
                        if exact || passes(id)? {
                            kept.push(id);
                        }
                    }
                    plan(|| format!("near: {} rows the index named, each measured", kept.len()));
                    return nearest_of(&c.store, pos, from, &kept, want).map(Some);
                }
            }
        }
        let budget = (c.store.len() / 8).max(want);
        let (mut out, mut met) = (Vec::new(), 0usize);
        // Each row the walk meets is tested against the filter, charged as
        // a scan's tested rows are: stopped past the rows left, refused. A
        // build with no named statements has no rows left to ask.
        #[cfg(feature = "statements")]
        let room = self.call_room();
        ix.nearest(
            from,
            max,
            &mut |id| c.store.read_point(id, pos),
            &mut |id, d| {
                met += 1;
                #[cfg(feature = "statements")]
                if met > room {
                    return self.examine(met).map(|()| false);
                }
                if test.is_some() && met > budget {
                    return Ok(false);
                }
                if passes(id)? {
                    out.push((id, d as f32));
                }
                Ok(out.len() < want)
            },
        )?;
        let gave_up = met > budget;
        // The rows it keeps are charged as `near`'s hits are; those it
        // tested and passed by, here.
        self.examine(if gave_up { met } else { met - out.len() })?;
        plan(|| {
            let then = if gave_up { ", gave up" } else { "" };
            format!(
                "near: walked the point index on {field}, {met} rows met, {} kept{then}",
                out.len()
            )
        });
        Ok((!gave_up).then_some(out))
    }

    /// A build without ordered indexes, or without points, has no point
    /// index to walk.
    #[cfg(not(all(feature = "sorted", feature = "geo")))]
    #[allow(clippy::too_many_arguments)]
    fn walk_geo_near(
        &self,
        _: &Collection,
        _: &Select,
        _: &Near,
        _: (f64, f64),
        _: usize,
        _: &[Value],
        _: &EvalCtx,
    ) -> Result<Option<Vec<(DocId, f32)>>> {
        Ok(None)
    }

    /// `order distance(<field>, <point>) limit N` over a field with `@geo`
    /// answered by walking the point index nearest first, as `near` walks
    /// it ([`Self::walk_geo_near`]), and stopping at the page -- `None`
    /// where the scan answers. The walk's order is the scan's sort of every
    /// distance, ties in id order, but it meets no row without a point,
    /// whose null distance the scan puts first: so only where none can
    /// pass -- the index holds every row, or the filter's `and` chain puts
    /// a radius or a box on the field. Descending, it is the scan's.
    fn walk_distance(
        &self,
        c: &Collection,
        sel: &Select,
        s: &Sort,
        e: &Expr,
        params: &[Value],
        ctx: &EvalCtx,
    ) -> Result<Option<Vec<DocId>>> {
        let (true, None, Some(limit)) = (s.asc, s.collate, sel.limit.map(|l| l.at(params))) else {
            return Ok(None);
        };
        let Some((field, from)) = crate::geo::distance_call(e, params) else {
            return Ok(None);
        };
        if sel.lookup.as_ref().is_some_and(|l| l.required) {
            return Ok(None);
        }
        let Some(ix) = c.geo_index(field)? else {
            return Ok(None);
        };
        let shaped = sel.filter.as_ref().is_some_and(|f| {
            let mut shapes = Vec::new();
            crate::geo::conjunct_shapes(f, params, &mut shapes);
            shapes.iter().any(|(n, _)| *n == field)
        });
        if ix.len() != c.store.len() && !shaped {
            plan(|| {
                format!(
                    "order: the point index on {field} not walked, {} rows hold no point",
                    c.store.len() - ix.len()
                )
            });
            return Ok(None);
        }
        let near = Near {
            field: field.to_string(),
            vector: Expr::Lit(Value::Null),
            ef: None,
            exact: false,
            metric: None,
        };
        let want = limit.saturating_add(sel.offset.at(params));
        plan(|| format!("order: distance from a point on {field}, by its point index"));
        Ok(self
            .walk_geo_near(c, sel, &near, from, want, params, ctx)?
            .map(|hits| hits.into_iter().map(|(id, _)| id).collect()))
    }

    /// `near` over a `sparse<N>` field: the documents with the largest dot
    /// product with the query, through the field's inverted index -- the
    /// exact top `want`, not an estimate, so there is no beam to widen -- or
    /// with `exact` every document scored, which is what the index is held
    /// to. Only a document sharing a dimension with the query is ranked, on
    /// either path. The filter is tested as the lists are merged, as
    /// `match` tests it.
    #[allow(clippy::too_many_arguments)]
    fn run_sparse_near(
        &self,
        c: &Collection,
        sel: &Select,
        near: &Near,
        dim: usize,
        want: usize,
        params: &[Value],
        ctx: &EvalCtx,
    ) -> Result<Vec<(DocId, f32)>> {
        let field = &near.field;
        // A build without `sparse` answers as `exact` does, every document
        // scored: the index's answer is that one (`tests/sparse.rs`), and
        // the scan needs nothing the build left out.
        let unbuilt = !cfg!(feature = "sparse")
            && c.schema.field(field).map(|f| &f.index) == Some(&IndexKind::Inverted);
        let ix = match c.sparse_index(field)? {
            Some(ix) => Some(ix),
            None if unbuilt => None,
            None => {
                return Err(Error::Query(format!(
                    "field `{field}` has no inverted index (declare it with @inverted)"
                )))
            }
        };
        if near.ef.is_some() {
            return Err(Error::Query(format!(
                "`ef` is the HNSW beam; `{field}` is searched exactly, through its inverted index"
            )));
        }
        call::once(&near.vector, ctx)?;
        let (d, q) = match eval(&near.vector, &mut NoRow, ctx)? {
            Value::Sparse(d, e) => crate::sparse::normalise(d, e).map_err(Error::Type)?,
            Value::Text(t) => crate::sparse::parse(&t)?,
            other => {
                return Err(Error::Type(format!(
                    "`near` on `{field}` expects a sparse vector, found {}",
                    other.type_name()
                )))
            }
        };
        if d as usize != dim {
            return Err(Error::Type(format!(
                "the query vector must have dimension {dim}, got {d}"
            )));
        }
        let allowed: Option<Vec<DocId>> = match &sel.filter {
            Some(_) => Some(self.matching_ids(&sel.collection, &sel.filter, params)?),
            None => None,
        };
        let accept = |id: DocId| {
            allowed
                .as_ref()
                .is_none_or(|l| l.binary_search(&id).is_ok())
        };
        if let Some(ix) = ix.filter(|_| !near.exact) {
            // Charged the documents it reads off its dimensions' lists, as
            // `match` is its words': a dimension every document has reads
            // every row for its page.
            #[cfg(feature = "statements")]
            let hits = {
                let charge = |n| self.examine(n);
                match self.budgeted(&charge) {
                    None => ix.search(&q, want, &accept),
                    Some(charge) => ix.search_held(&q, want, &accept, charge, self.call_room())?,
                }
            };
            #[cfg(not(feature = "statements"))]
            let hits = ix.search(&q, want, &accept);
            plan(|| {
                format!(
                    "near: the inverted index on {field}, {} dimensions, {} ranked",
                    q.len(),
                    hits.len()
                )
            });
            return Ok(hits);
        }
        plan(|| match ix {
            Some(_) => format!("near: exact scan over every sparse vector in {field}"),
            None => format!(
                "near: exact scan over every sparse vector in {field}: this build has no index"
            ),
        });
        let pos = c
            .schema
            .field_pos(field)
            .expect("an indexed field is in the schema");
        // Every vector measured, charged before it is, as a dense exact
        // scan is; a filter's rows were charged by `matching_ids`. Beside a
        // query of many dimensions a row takes as long as they do.
        #[cfg(feature = "statements")]
        {
            let dims = q.len() / crate::sparse::DIMS_A_ROW;
            let (rows, each) = match &allowed {
                Some(l) => (l.len(), dims.saturating_sub(1)),
                None => (c.store.len(), dims.max(1) + self.apart(c)),
            };
            self.examine(rows.saturating_mul(each))?;
        }
        // A filter's rows by its list of them, not every row of the
        // collection by whether the list holds it.
        let store = &c.store;
        #[cfg(not(target_arch = "wasm32"))]
        let mut hits = match &allowed {
            Some(l) => measured(store, pos, &q, l.iter().copied(), |_| true)?,
            None => measured(store, pos, &q, store.iter_ids(), |_| true)?,
        };
        #[cfg(target_arch = "wasm32")]
        let mut hits = measured(store, pos, &q, store.iter_ids(), accept)?;
        hits.sort_by(best_first);
        hits.truncate(want);
        Ok(hits)
    }

    /// `match ... near ... fuse`: each side ranks its own candidates -- the
    /// filter applied to both -- and a document's score is the sum of
    /// `1 / (k + rank)` over the lists it is on. A document one side missed
    /// still scores from the other; ties go to the lower id.
    ///
    /// Built from what the engine already has -- the two searches, the
    /// vector index's id map, the text index's order: written with types of
    /// its own it was 11 KB of the browser module, this way it is 2.
    #[allow(clippy::too_many_arguments)]
    fn run_fuse(
        &self,
        c: &Collection,
        sel: &Select,
        m: &Match,
        near: &Near,
        f: &Fuse,
        params: &[Value],
        ctx: &EvalCtx,
    ) -> Result<Vec<(DocId, f32)>> {
        // Each side ranks its own first `depth`, never fewer than the page:
        // a document neither list reaches cannot be on it.
        let page = ranked_rows(sel, params, "fuse", MAX_MATCH_ROWS)?;
        let depth = f.candidates.unwrap_or(DEFAULT_FUSE_CANDIDATES).max(page);
        if depth > MAX_MATCH_ROWS {
            return Err(Error::Query(format!(
                "`fuse` ranks at most {MAX_MATCH_ROWS} candidates a side, {depth} were requested"
            )));
        }
        let whole_k = f.k.unwrap_or(DEFAULT_FUSE_K);
        let k = whole_k as f32;
        let (text, _) = self.run_match(c, sel, m, depth, params, ctx)?;
        let vectors = self.run_near(c, sel, near, depth, params, ctx)?;
        // Both sides charged to a call: `run_match` charged its own.
        self.examine(vectors.len())?;
        plan(|| {
            format!(
                "fuse: reciprocal rank, k = {whole_k}, over {} + {} candidates",
                text.len(),
                vectors.len()
            )
        });
        let mut fused: Vec<(DocId, f32)> = Vec::with_capacity(text.len() + vectors.len());
        let mut at: HashMap<DocId, u32> = HashMap::new();
        at.reserve(text.len() + vectors.len());
        let ids = text.iter().map(|h| h.0).chain(vectors.iter().map(|h| h.0));
        for (i, id) in ids.enumerate() {
            // Rank within its own list.
            let rank = if i < text.len() { i } else { i - text.len() };
            let w = crate::query::fuse_weight(k, rank);
            match at.get(&id) {
                Some(&slot) => fused[slot as usize].1 += w,
                None => {
                    at.insert(id, fused.len() as u32);
                    fused.push((id, w));
                }
            }
        }
        fused.sort_by(best_first);
        // Two lists can hold twice the ceiling between them; the answer
        // keeps to it, as `match` and `near` do.
        fused.truncate(page);
        Ok(fused)
    }

    /// `match`, and `rerank` on top of it when the query asks for one: the
    /// first `want` rows, best first, and the filter's rows where it read
    /// them, which a facet beside it counts among.
    ///
    /// The two stages answer different questions. `match` is recall: cheap,
    /// lexical, and wrong about meaning. `rerank` is precision: exact vector
    /// distance, but only over what the first stage handed it. Neither needs
    /// an HNSW graph, which is the point -- see [`Rerank`].
    fn run_match(
        &self,
        c: &Collection,
        sel: &Select,
        m: &Match,
        want: usize,
        params: &[Value],
        ctx: &EvalCtx,
    ) -> Result<Ranked> {
        let (ix, query) = text_query(c, m, ctx)?;

        let allowed: Option<Vec<DocId>> = match &sel.filter {
            Some(_) => Some(self.matching_ids(&sel.collection, &sel.filter, params)?),
            None => None,
        };
        let accept = |id: DocId| match &allowed {
            Some(list) => list.binary_search(&id).is_ok(),
            None => true,
        };
        // A scoped token's BM25 counts the rows its filter selects, which
        // its rules are part of ([`Match::within`]).
        let within = allowed.as_deref().filter(|_| m.within);
        // Charged (`--call-max-rows`, `--request-max-rows`) the documents
        // it reads off its terms' lists: charged its hits, within its own
        // 10 000, a word in every row of a million walked them all for 10;
        // charged the lists whole, that word beside a rarer one was refused
        // a call that skips nearly all of it.
        let charge = |n| self.examine(n);
        let charge = self.budgeted(&charge);
        let work = self.worked();

        let Some(rr) = &sel.rerank else {
            let hits = ranked(ix, m, &query, want, accept, within, charge, work)?;
            plan(|| {
                format!(
                    "match: the text index on {}{}, {} ranked",
                    m.field,
                    loosely(m),
                    hits.len()
                )
            });
            return Ok((hits, allowed));
        };

        // The candidate set has to be at least as large as what the caller
        // asked for, or reranking would throw away rows it never scored.
        let candidates = rr.candidates.unwrap_or(DEFAULT_RERANK_CANDIDATES).max(want);
        if candidates > MAX_MATCH_ROWS {
            return Err(Error::Query(format!(
                "`rerank` scores at most {MAX_MATCH_ROWS} candidates, {candidates} were requested"
            )));
        }

        let pos = c
            .schema
            .field_pos(&rr.field)
            .ok_or_else(|| Error::NotFound(format!("field `{}`", rr.field)))?;
        let field = &c.schema.fields[pos];
        let DataType::Vector(dim, _) = field.ty else {
            return Err(Error::Type(format!(
                "`rerank` needs a vector field, `{}` is {}",
                rr.field,
                field.ty.name()
            )));
        };
        // No index is consulted: the vectors are read out of the store. When
        // the field does carry one its metric is reused, so `rerank` and
        // `near` over the same field agree on what "close" means.
        let metric = match &field.index {
            IndexKind::Vector(spec) => spec.metric,
            _ => Metric::Cosine,
        };
        call::once(&rr.vector, ctx)?;
        let qv = near_vector(eval(&rr.vector, &mut NoRow, ctx)?, &rr.field)?;
        if qv.len() != dim {
            return Err(Error::Type(format!(
                "the rerank vector must have {dim} dimensions, got {}",
                qv.len()
            )));
        }
        let hits = ranked(ix, m, &query, candidates, accept, within, charge, work)?;
        // Every candidate's vector is read from the store.
        self.examine(hits.len())?;
        plan(|| {
            format!(
                "match: the text index on {}{}, {} candidates",
                m.field,
                loosely(m),
                hits.len()
            )
        });
        plan(|| format!("rerank: {}, exact distance read from the store", rr.field));
        let mut ids = hits.into_iter().map(|h| (h.0, f32::NEG_INFINITY));
        let hits = order_exactly(&c.store, pos, metric, &qv, &mut ids, want, &mut |_| {
            Ok(true)
        })?;
        Ok((hits.0, allowed))
    }

    /// Collects the children of each parent row.
    ///
    /// One bucket probe per parent, which is the same plan an application
    /// would write by hand as a page query plus one indexed query per row --
    /// measured at 0.265 ms for twenty parents through `/batch`. The clause
    /// does not make that cheaper; it removes the round trips and the
    /// regrouping, and it makes `limit` mean "per parent", which is the part
    /// no join can express.
    /// The parts of a `lookup` that do not depend on a row: where the
    /// children live, how they are addressed, and where the parent's key
    /// sits. Resolved once per level by both passes.
    fn lookup_plan<'a>(
        &'a self,
        above: Above,
        l: &Lookup,
    ) -> Result<(&'a Collection, Probe<'a>, Option<usize>)> {
        let child = self.collection(&l.collection)?;
        // A level that groups orders its groups, by its columns, and reads
        // its children in no order: no walk is its.
        let order: &[Sort] = if l.group.is_empty() { &l.order } else { &[] };
        let (child_field, parent_field) = match (&l.on[..], &l.parent[..]) {
            ([one], [up]) => (one, up),
            ([], _) => return Err(Error::Query("`lookup` needs `on`".into())),
            _ => {
                let Some(t) = Tuple::resolve(child, above, l, order, false)? else {
                    return Err(Error::Query("`lookup` needs an index".into()));
                };
                return Ok((child, Probe::Tuple(t), None));
            }
        };
        // One field leading an index over several: its run is the
        // children where the level's `order` walks the index past it --
        // "the latest three reviews of each product" reads three, where a
        // bucket is read whole and sorted -- or where the field has no
        // `@hash` to probe.
        if child_field != "id" && !child.composites.is_empty() {
            let hashed = child
                .schema
                .field(child_field)
                .is_some_and(|f| matches!(f.index, IndexKind::Hash { .. }));
            if let Some(t) = Tuple::resolve(child, above, l, order, hashed)? {
                return Ok((child, Probe::Tuple(t), None));
            }
        }
        let probe = Probe::resolve(child, child_field, &l.collection)?;
        // `id` is not a schema field but is the commonest key on both sides.
        let (parent_pos, parent_ty) = above.key(parent_field)?;
        check_key_types(
            &parent_ty,
            &probe.key_type(),
            parent_field,
            &l.collection,
            child_field,
        )?;
        Ok((child, probe, parent_pos))
    }

    /// The whole chain resolved once, outermost first.
    ///
    /// Every level costs two map lookups and a type check. One resolution
    /// per level is nothing; one per *row* would not be, and both the
    /// collecting pass and the existence check behind `required` walk rows
    /// at every depth. Holding the resolved levels in a slice also turns the
    /// recursion into an index, so nothing below has to re-derive where it is.
    ///
    /// `list`: the aggregating list of the `get` the chain hangs off, whose
    /// rows are its groups and keep the first level's key in their columns;
    /// a level whose list aggregates keeps the next one's so.
    fn lookup_chain<'a>(
        &'a self,
        parent: &'a Collection,
        l: &'a Lookup,
        list: Option<&'a [Column]>,
    ) -> Result<Vec<Step<'a>>> {
        let mut steps: Vec<Step<'a>> = Vec::new();
        let mut above = match list {
            Some(list) => Above::Rows(parent, list),
            None => Above::Docs(parent),
        };
        let mut cur = Some(l);
        while let Some(step) = cur {
            let (child, probe, parent_pos) = self.lookup_plan(above, step)?;
            steps.push(Step {
                l: step,
                parent: above.collection(),
                child,
                probe,
                parent_pos,
                test: std::cell::OnceCell::new(),
                memo: Default::default(),
                kept: Default::default(),
                tested: Default::default(),
            });
            above = match step.folds() {
                true => Above::Rows(child, &step.aggregate),
                false => Above::Docs(child),
            };
            cur = step.next.as_deref();
        }
        Ok(steps)
    }

    /// The children a `@hash` equality inside the child filter names
    /// directly, or `None` when the filter holds no equality an index can
    /// answer.
    ///
    /// `Some(&[])` is a real answer and a cheap one: the equality names a
    /// bucket that does not exist, so no child matches and therefore no
    /// parent does.
    ///
    /// An equality the child cannot index is skipped, not fatal -- the same
    /// smallest-wins walk `matching_ids` makes. Returning `None` at the first
    /// one instead made the plan depend on a conjunct that has nothing to do
    /// with it: over 20 000 parents and 200 000 children, `stars = 5 and tag
    /// = "x"` with no `@hash` on `tag` fell back to the parent side at 13.06
    /// ms, while the identical question written `tag ~ "x"` -- never
    /// collected as an equality, so never in the way -- took 8.14 ms. The
    /// candidates are re-filtered in full either way, so the bucket is
    /// always safe to use; it only has to be the smallest one on offer.
    fn child_candidates<'a>(
        child: &'a Collection,
        filter: &Expr,
        params: &[Value],
    ) -> Option<Option<&'a Bucket>> {
        let mut eqs = Vec::new();
        filter.conjunct_equalities(params, &mut eqs);
        let mut best: Option<Option<&Bucket>> = None;
        for (field, val) in eqs {
            let Ok(Some(map)) = child.hash(field) else {
                continue;
            };
            let Some(fd) = child.schema.field(field) else {
                continue;
            };
            let Some(key) = val.clone().key_as(&fd.ty) else {
                continue;
            };
            let bucket = map.get(&map.key(&key));
            let len = |b: Option<&Bucket>| b.map_or(0, Bucket::len);
            if best.map(|b| len(bucket) < len(b)).unwrap_or(true) {
                best = Some(bucket);
            }
        }
        best
    }

    /// `required` answered from the child side: read the candidate children,
    /// keep the ones the filter passes, and take their parent keys.
    ///
    /// Only for the shape where the parent's key is `id`. That is the
    /// foreign-key-to-primary-key case, and it is the only one where this
    /// plan pays: the child's join field already holds parent ids, so
    /// mapping a key back to its parents is integer work -- sort, dedup,
    /// binary search -- and not one parent is read.
    ///
    /// A named key was written and measured and is not here. Mapping values
    /// back means encoding ~40 000 of them and sorting the byte strings,
    /// which costs more than it saves: over 20 000 parents and 200 000
    /// children it came out 2-4% slower with a `@hash` on the parent's field
    /// and 21-34% slower without one. The win in the `id` case is the cheap
    /// mapping, not the direction of the walk.
    fn retain_via_children(
        &self,
        steps: &[Step],
        ids: Vec<DocId>,
        candidates: Option<&Bucket>,
        ctx: &EvalCtx,
    ) -> Result<Vec<DocId>> {
        let l = steps[0].l;
        let child = steps[0].child;
        // The child's field its parent's `id` pairs with: the key, or that
        // part of a key over several fields.
        let at = l.parent.iter().position(|p| p == "id").unwrap_or(0);
        let child_field = &l.on[at];
        let child_pos = if child_field == "id" {
            None
        } else {
            Some(
                child
                    .schema
                    .field_pos(child_field)
                    .ok_or_else(|| Error::NotFound(format!("field `{child_field}`")))?,
            )
        };

        let mut keys: Vec<DocId> = Vec::new();
        for cid in candidates.unwrap_or(&bucket::EMPTY).iter() {
            // The bucket can name a document that is gone.
            if !child.store.contains(cid) {
                continue;
            }
            // The bucket covers one equality out of the filter; the rest of
            // it still has to be evaluated -- and so does whatever a
            // `required` level below adds, which the bucket knows nothing
            // about. It stays a valid superset either way: a deeper level
            // only ever removes children.
            if !survives(steps, 0, cid, ctx)? {
                continue;
            }
            let k = match child_pos {
                None => Value::Int(cid as i64),
                Some(p) => child.store.read_field(cid, p)?.unwrap_or(Value::Null),
            };
            // The same rule the probe follows from the other side: a NULL
            // key matches nothing, and a value the id space cannot express
            // names no parent.
            let Ok(Value::Int(i)) = k.coerce(&DataType::Int) else {
                continue;
            };
            let Ok(id) = DocId::try_from(i) else {
                continue;
            };
            // A key over several fields: the child names its parent by the
            // part paired with `id`, and holds the rest of the key or not.
            // Probing each parent so named for the whole key instead read
            // every child of every one again, where a tenth of the children
            // named most of the parents: over 20 000 orders and 200 000
            // lines, 11.7 ms against 5.7, and 9.5 for the parents' side
            // alone (`make lookup-bench`); and mapping each child's key back
            // whole, sorted beside the parent named, was a sort of its own,
            // 4.5 KB of the browser module.
            if let Probe::Tuple(t) = &steps[0].probe {
                if t.parts.len() > 1 && !t.holds(child, cid, steps[0].parent, id)? {
                    continue;
                }
            }
            keys.push(id);
        }
        keys.sort_unstable();
        keys.dedup();
        Ok(ids
            .into_iter()
            .filter(|id| keys.binary_search(id).is_ok())
            .collect())
    }

    /// Drops the parents that no child matches, for `required`.
    ///
    /// It runs before the ordering and before `limit`, because it decides
    /// who is on the page: filtering afterwards would answer a request for
    /// twenty rows with three. It stops at the first child that passes, so a
    /// parent with a thousand matches costs what one with a single match
    /// costs, and the collecting pass afterwards still only sees the page.
    ///
    /// The cost is one bucket probe per candidate parent -- there is no
    /// index from "a child matching this filter" back to its parent, and
    /// inventing one would be a second index to build, hold and validate. A
    /// field on the parent, maintained on write, remains the cheap way to
    /// ask this often.
    fn retain_with_children(
        &self,
        parent: &Collection,
        l: &Lookup,
        ids: Vec<DocId>,
        ctx: &EvalCtx,
    ) -> Result<Vec<DocId>> {
        self.retain_with_children_to(parent, l, ids, ctx, None)
    }

    /// [`Self::retain_with_children`], the first `stop` kept, in the order
    /// of `ids`, enough: the parents after them are not probed.
    fn retain_with_children_to(
        &self,
        parent: &Collection,
        l: &Lookup,
        ids: Vec<DocId>,
        ctx: &EvalCtx,
        stop: Option<usize>,
    ) -> Result<Vec<DocId>> {
        let steps = self.lookup_chain(parent, l, None)?;
        let child = steps[0].child;

        // Two plans answer this question, and every number that decides
        // between them is exact and already in hand: the candidate parents
        // are a vector whose length is known, a `@hash` bucket's length is an
        // O(1) read, and so is the child collection's size. This is the
        // smallest-wins comparison the planner already makes inside one
        // collection, reaching across the clause.
        //
        // Walking the parents costs one probe each plus however many children
        // it reads before one passes. The bucket's share of the collection is
        // the equality's selectivity `p`, so that is about `1/p` children per
        // parent; reading the bucket instead costs `|bucket|` outright, and
        // `|bucket| = p * n`. Child-driven wins when
        //
        //     |ids| / p  >  |bucket|      i.e.   |ids| * n  >  |bucket|^2
        //
        // which is derived rather than fitted -- the only assumption is that
        // the matching children are spread across parents rather than piled
        // on a few, and where they are piled the comparison errs toward the
        // bucket, which is the bounded side.
        //
        // Measured over 20 000 parents and 200 007 children with a 40 013
        // bucket (threshold 8 004), parent-driven against child-driven:
        // 21 parents 1.10/5.01 ms, 736 1.76/5.87, 4 172 7.67/10.13,
        // 10 932 19.40/17.07, 20 000 36.84/30.68. The rule picks the winner
        // at every one of them.
        // The child names its parent by the field its `id` pairs with.
        if l.parent.iter().any(|p| p == "id") {
            if let Some(f) = &l.filter {
                if let Some(cands) = Self::child_candidates(child, f, ctx.params) {
                    let n = child.store.len() as u64;
                    let b = cands.map_or(0, Bucket::len) as u64;
                    if (ids.len() as u64).saturating_mul(n) > b.saturating_mul(b) {
                        // The bucket's children, charged to a call, and
                        // after them what a `required` level below tested.
                        self.examine(b as usize)?;
                        let parents = ids.len();
                        let mut kept = self.retain_via_children(&steps, ids, cands, ctx)?;
                        self.charged(&steps)?;
                        kept.truncate(stop.unwrap_or(usize::MAX));
                        plan(|| {
                            format!(
                                "required: from the child side, {} children in a hash bucket, \
                                 {} of {parents} parents kept",
                                cands.map_or(0, Bucket::len),
                                kept.len()
                            )
                        });
                        return Ok(kept);
                    }
                }
            }
        }

        let mut out = Vec::new();
        let (parents, mut probed, mut tested) = (ids.len(), 0, 0);
        let stop = stop.unwrap_or(usize::MAX);
        // Inside a call held to `--call-max-rows`, the children tested are
        // charged a parent at a time, so a call past its bound stops at the
        // parent that crossed it, not after every one; elsewhere once, as
        // a cell taken and a counter read a parent were 0.5% of a
        // `required` count over 20 000 parents of 3 children each.
        let bounded = self.call_room() != usize::MAX;
        for id in ids {
            if out.len() >= stop {
                break;
            }
            probed += 1;
            // A child only counts if it survives what is below it too: with
            // a `required` level further down, a child that passes its own
            // `where` may still have nothing hanging off it.
            if steps[0].holds(&steps, 0, Parent::Doc(id), ctx)? {
                out.push(id);
            }
            // The children tested, at every level, charged to a call as a
            // scan's rows are.
            if bounded {
                tested += self.charged(&steps)?;
            }
        }
        tested += self.charged(&steps)?;
        plan(|| {
            let of = match probed < parents {
                true => format!("{probed} of {parents}"),
                false => parents.to_string(),
            };
            format!(
                "required: from the parent side, {of} parents probed in {}, {tested} children \
                 tested, {} kept",
                l.collection,
                out.len()
            )
        });
        Ok(out)
    }

    fn run_lookup(
        &self,
        parent: &Collection,
        l: &Lookup,
        ids: &[DocId],
        ctx: &EvalCtx,
    ) -> Result<Nested> {
        let steps = self.lookup_chain(parent, l, None)?;
        self.run_level(&steps, 0, Parents::Ids(ids), ctx)
    }

    /// The children of one row of the level above that survive -- the
    /// level's own `where`, any `required` level below -- and where the
    /// level orders them (`keys`), the first `want` in that order: walked
    /// off an index over several fields whose order is the level's, or
    /// probed and put in order. Unordered, every survivor in id order.
    /// Beside them, the children it tested at every level: what working
    /// them out cost, which decides whether the level keeps them for the
    /// next row leading to `kin` ([`MEMO_PAST`]).
    #[allow(clippy::too_many_arguments)]
    fn kept_children(
        &self,
        steps: &[Step],
        depth: usize,
        kin: &Kin,
        keys: &[OrderKey],
        want: usize,
        bucket: &mut Vec<DocId>,
        ctx: &EvalCtx,
    ) -> Result<(Vec<DocId>, usize)> {
        let step = &steps[depth];
        let child = step.child;
        let mut kept: Vec<DocId> = Vec::new();
        // A key over several fields whose index holds the level's `order`
        // past its leading parts walks each parent's run in it, as far as
        // its page: "the latest five lines of each order" reads five.
        if let Probe::Tuple(
            t @ Tuple {
                walk: Some((back, ties)),
                ..
            },
        ) = &step.probe
        {
            let mut walked = 0usize;
            if let (true, Kin::Run(k)) = (want > 0, kin) {
                let mut take = |cid| {
                    walked += 1;
                    if child.store.contains(cid) && survives(steps, depth, cid, ctx)? {
                        kept.push(cid);
                    }
                    Ok(kept.len() < want)
                };
                // Forwards over every part, the run is in the order as it
                // lies, ties and all; the rest a walk puts in order.
                match !back && *ties >= t.ix.parts().len() {
                    true => t.ix.run(k, &mut take)?,
                    false => {
                        t.ix.walk(&[t.span(k)], t.parts.len(), *back, *ties, &mut take)?
                    }
                }
                self.examine(walked)?;
            }
            return Ok((kept, walked + self.charged(steps)?));
        }
        step.children(kin, bucket);
        // A level's children charged to a call (`--call-max-rows`) as a
        // scan's rows are, before one is tested: a `lookup` is no way
        // around the call's bound.
        self.examine(bucket.len())?;
        // The child filter is evaluated over the bucket rather than sent
        // through `matching_ids`. The bucket is already one parent's
        // children, so a second index lookup would have to be intersected
        // with it and would almost always cost more than reading the
        // handful of rows it is narrowing.
        //
        // `survives` also drops a child a `required` level below has nothing
        // for, and it does so here -- before the ordering and before
        // `offset` and `limit` -- for the reason `required` already runs
        // there: it decides who is on the page, so cutting afterwards would
        // answer a request for three with one.
        for &cid in bucket.iter() {
            if survives(steps, depth, cid, ctx)? {
                kept.push(cid);
            }
        }
        if !keys.is_empty() {
            // Put in order as the parent path is, through `order_ids`, which
            // reads the keys up front -- comparing through the store would
            // read every row log(n) times. Its ties go by position, so the
            // children go in ascending id first: a hash bucket holds them
            // that way almost always, not always, and a tie has gone to the
            // lower id. A sort of its own, of `(Vec<Value>, DocId)` rows,
            // was 8.1 KB of the browser module.
            //
            // `lookup` is the one place a bounded `order` is known up front:
            // the clause carries its own `limit`, so only `offset + limit`
            // children can ever be emitted and the rest never need an order
            // at all. Elsewhere `order` has no such guarantee, which is why
            // the engine sorts in full there.
            kept.sort_unstable();
            self.weighed(kept.len(), || weigh::KEY * keys.len())?;
            kept = order_ids_of(child, &kept, keys, want)?;
        }
        Ok((kept, bucket.len() + self.charged(steps)?))
    }

    /// The children the chain's `required` walks tested since this was
    /// last asked, whatever their level, charged to a call. In line, a
    /// level with no `required` below it asks a cell and goes on.
    #[inline(always)]
    fn charged(&self, steps: &[Step]) -> Result<usize> {
        match steps[0].tested.take() {
            0 => Ok(0),
            n => self.examine(n).map(|()| n),
        }
    }

    /// One level of the chain, then the level below it.
    ///
    /// The rows it is given are the level above's, and the rows it produces
    /// are what the next call is given -- concatenated in group order, which
    /// is exactly the alignment `Nested` documents. Only the ids travel: a
    /// level reads its keys out of the store, never out of the projected
    /// values, so a chain works no matter what the level above selected --
    /// but for a level above that answered groups, whose rows are no
    /// documents and keep the keys in their columns.
    fn run_level(
        &self,
        steps: &[Step],
        depth: usize,
        parents: Parents,
        ctx: &EvalCtx,
    ) -> Result<Nested> {
        let Step { l, child, .. } = &steps[depth];
        let (l, child) = (*l, *child);
        if l.folds() {
            return self.fold_level(steps, depth, parents, ctx);
        }

        let columns = projection_columns(&child.schema, &l.project);
        let mut sources = Vec::with_capacity(columns.len());
        for col in &columns {
            if col == "id" {
                sources.push(None);
                continue;
            }
            let owner = format!("{}.", l.collection);
            sources.push(Some(source_or_err(&child.schema, col, &owner)?));
        }

        let mut keys = Vec::with_capacity(l.order.len());
        let owner = format!("{}.", l.collection);
        for s in &l.order {
            keys.push(order_key(&child.schema, s, &owner)?);
        }

        let params = ctx.params;
        let (limit, offset) = (
            l.limit.map_or(usize::MAX, |l| l.at(params)),
            l.offset.at(params),
        );
        let mut groups: Vec<Vec<Row>> = Vec::with_capacity(parents.len());
        let mut bucket: Vec<DocId> = Vec::new();
        let want = offset.saturating_add(limit);
        // A key's children are the same for every row leading to it: those
        // that took long to work out are kept, by the group they made --
        // but where no two rows can share a key: the first level's parents
        // by their `id`.
        let docs = matches!(parents, Parents::Ids(_));
        let (mut memo, keeps) = (Memo::default(), shares(steps, depth, docs));
        #[cfg(feature = "statements")]
        let each = self.weight(|| weigh::ALONE * sources.len());
        for i in 0..parents.len() {
            let kin = steps[depth].kin(parents.at(i))?;
            if let Some(j) = memo.get(&kin) {
                // Copied for each parent: ten thousand children of one key,
                // under ten thousand rows naming it, are a hundred million.
                #[cfg(feature = "statements")]
                self.examine(groups[j as usize].len() / weigh::COPIED)?;
                let again = groups[j as usize].clone();
                groups.push(again);
                continue;
            }
            let (kept, cost) =
                self.kept_children(steps, depth, &kin, &keys, want, &mut bucket, ctx)?;
            if keeps && cost > MEMO_PAST {
                if let Ok(j) = u32::try_from(groups.len()) {
                    memo.put(&kin, j);
                }
            }
            #[cfg(feature = "statements")]
            if each > 0 {
                let page = kept.len().saturating_sub(offset).min(limit);
                self.examine(page.saturating_mul(each))?;
            }
            let mut group = Vec::new();
            for cid in kept.into_iter().skip(offset) {
                if group.len() >= limit {
                    break;
                }
                let mut values = Vec::with_capacity(sources.len());
                for src in &sources {
                    values.push(match src {
                        None => Value::Int(cid as i64),
                        Some(at) => read_source(&child.store, cid, *at)?,
                    });
                }
                group.push(Row {
                    id: cid,
                    values,
                    score: None,
                });
            }
            groups.push(group);
        }

        plan(|| {
            format!(
                "lookup: {} on {}, {} for {} parents, {} children",
                l.collection,
                l.side(true),
                steps[depth].probed(),
                parents.len(),
                groups.iter().map(Vec::len).sum::<usize>()
            )
        });
        // The level below is aligned to these rows read left to right, so it
        // is handed exactly that: one flat list of ids, in group order.
        let nested = match steps.get(depth + 1) {
            None => None,
            Some(_) => {
                let below: Vec<DocId> = groups.iter().flatten().map(|r| r.id).collect();
                Some(Box::new(self.run_level(
                    steps,
                    depth + 1,
                    Parents::Ids(&below),
                    ctx,
                )?))
            }
        };

        Ok(Nested {
            name: l.collection.clone(),
            columns,
            groups,
            nested,
            flat: None,
        })
    }

    /// Runs the query and answers with the path it took instead of its
    /// rows: one row a step, in the order the steps ran.
    fn explain(&self, sel: &Select, params: &[Value]) -> Result<ResultSet> {
        PLAN.with(|p| *p.borrow_mut() = Some(Vec::new()));
        // The inner `get`s run inside the plan, which names what each found.
        let result = self
            .answered_top(sel, params)
            .and_then(|sel| self.select(&sel, params));
        let mut steps = PLAN.with(|p| p.borrow_mut().take()).unwrap_or_default();
        let rs = result?;
        steps.push(match rs.rows.first().map(|r| &r.values[..]) {
            Some([Value::Int(n)]) if sel.count => format!("count: {n}"),
            _ => format!("rows: {}", rs.rows.len()),
        });
        Ok(ResultSet {
            columns: vec![PLAN_COLUMN.to_string()],
            rows: steps
                .into_iter()
                .map(|s| Row {
                    id: 0,
                    values: vec![Value::Text(s)],
                    score: None,
                })
                .collect(),
            nested: None,
            facets: Vec::new(),
        })
    }

    fn select(&self, sel: &Select, params: &[Value]) -> Result<ResultSet> {
        let c = self.collection(&sel.collection)?;
        let ctx = EvalCtx {
            params,
            registry: &self.registry,
            clock: self.clock,
        };
        sel.check()?;
        if !sel.aggregate.is_empty() {
            return self.aggregate(c, sel, params);
        }

        // `count` sends the filter down the same path but never decodes the
        // rows: it returns a single row with a single column.
        if sel.count {
            if let Some(n) = self.count_composed(c, sel, params)? {
                return Ok(ResultSet::counted(n, Vec::new()));
            }
            let mut ids = self.selected_ids(c, sel, &ctx)?;
            // `count` reaches here with a `lookup` only when it is
            // `required`, so the children are a filter and nothing is being
            // attached: the number is how many parents have a match.
            if let Some(l) = &sel.lookup {
                ids = self.retain_with_children(c, l, ids, &ctx)?;
            }
            let n = ids.len();
            let all = sel.filter.is_none() && sel.lookup.is_none() && sel.matcher.is_none();
            let facets = match cfg!(feature = "facets") {
                true => self.facets(c, sel, &ids, all, &ctx)?,
                false => Vec::new(),
            };
            return Ok(ResultSet::counted(n, facets));
        }

        let mut columns = projection_columns(&c.schema, &sel.project);
        // `select *` puts the marks after every field.
        if sel.project.is_none() {
            for m in &sel.marks {
                columns.push(m.label());
            }
        }
        // Each column's field, or the path into one, or the mark it is,
        // found once a query.
        let mut sources = Vec::with_capacity(columns.len());
        let mut taken = vec![false; sel.marks.len()];
        #[cfg(not(target_arch = "wasm32"))]
        let labels: Vec<String> = sel.marks.iter().map(|m| m.label()).collect();
        #[cfg(not(target_arch = "wasm32"))]
        let is = |i: usize, col: &String| labels[i] == *col;
        #[cfg(target_arch = "wasm32")]
        let is = |i: usize, col: &String| sel.marks[i].label() == *col;
        // Where each computed column is, once they are many: looked for
        // among all of them, a list of 100 000 took 13 s for one row.
        #[cfg(not(target_arch = "wasm32"))]
        let placed: Option<crate::maps::Map<&str, usize>> = (sel.computed.len() > 32)
            .then(|| (sel.computed.iter().enumerate().map(|(i, k)| (&*k.name, i))).collect());
        for col in &columns {
            let mark = (0..sel.marks.len()).find(|&i| !taken[i] && is(i, col));
            let calc = || sel.computed.iter().position(|k| k.name == *col);
            #[cfg(target_arch = "wasm32")]
            let calc = calc();
            #[cfg(not(target_arch = "wasm32"))]
            let calc = match &placed {
                Some(at) => at.get(&**col).copied(),
                None => calc(),
            };
            sources.push(match (mark, calc, col == "id") {
                (Some(i), ..) => {
                    taken[i] = true;
                    Source::Mark(i)
                }
                (None, Some(i), _) => Source::Calc(i),
                (None, None, true) => Source::Id,
                (None, None, false) => Source::At(source_or_err(&c.schema, col, "")?),
            });
        }
        // The computed columns, bound once a query: each row's fields they
        // read decoded in one pass, apart from the columns' own.
        let exprs: Vec<&Expr> = sel.computed.iter().map(|k| &k.expr).collect();
        // None of them asks for the parameters, which it would copy.
        let given: &[Value] = match !cfg!(target_arch = "wasm32") && exprs.is_empty() {
            true => &[],
            false => params,
        };
        let mut calc = aggregate::Reader::new(c, &exprs, given)?;
        let mut calcs = Vec::with_capacity(exprs.len());
        for e in &exprs {
            calcs.push(calc.bind(e)?);
        }
        let limit = sel.limit.map_or(usize::MAX, |l| l.at(params));
        let scored: Vec<(DocId, Option<f32>)>;
        // The rows `facet` counts over, when it is asked: every row the
        // filter and `match` select, before `offset` and `limit`. `all`:
        // every row of the collection, which a hash index's buckets count
        // without a look at the rows.
        let mut facet_ids: Option<Vec<DocId>> = None;
        let wants_facets = cfg!(feature = "facets") && !sel.facets.is_empty();
        let required = sel.lookup.as_ref().is_some_and(|l| l.required);
        let all = sel.filter.is_none() && !required && sel.matcher.is_none();

        if let (Some(m), Some(near), Some(f)) = (&sel.matcher, &sel.near, &sel.fuse) {
            scored = with_scores(self.run_fuse(c, sel, m, near, f, params, &ctx)?);
        } else if let Some(m) = sel.matcher.as_ref().filter(|_| sel.match_ranks()) {
            let want = ranked_rows(sel, params, "match", MAX_MATCH_ROWS)?;
            let (hits, allowed) = self.run_match(c, sel, m, want, params, &ctx)?;
            scored = with_scores(hits);
            // Every row it scores above zero, as beside `count`: the
            // filter's rows the ranking read, read once.
            if wants_facets {
                let filter = (sel.collection.as_str(), &sel.filter);
                facet_ids = Some(self.matched_rows(c, filter, m, allowed, false, &ctx)?);
            }
        } else if let Some(near) = &sel.near {
            // `near` decides the ordering by similarity; a second ordering is
            // rejected explicitly rather than ignored silently.
            if !sel.order.is_empty() {
                return Err(Error::Query(
                    "`near` cannot be combined with `order`: near orders results by similarity"
                        .into(),
                ));
            }
            let want = ranked_rows(sel, params, "near", MAX_NEAR_ROWS)?;
            let hits = self.run_near(c, sel, near, want, params, &ctx)?;
            // Its rows charged to a call (`--call-max-rows`), as a scan's
            // are; `run_match` charges its own.
            self.examine(hits.len())?;
            scored = with_scores(hits);
        } else {
            let (ids, counted) =
                self.page_ids(c, sel, params, &ctx, wants_facets, all, required)?;
            scored = ids.into_iter().map(|id| (id, None)).collect();
            if counted.is_some() {
                facet_ids = counted;
            }
        }

        // Worked out once `match` has run, which refused what it could not
        // search: a field with no text index, a query that is not text.
        let (terms, marks) = match (&sel.matcher, sel.marks.is_empty()) {
            (Some(m), false) if cfg!(feature = "highlight") => self.mark_plans(c, sel, m, &ctx)?,
            _ => (None, Vec::new()),
        };
        // Fields alone, in their order, are read in one pass (`one_pass`).
        let one = one_pass(&c.schema, &sources);
        let in_one_pass = one.is_some();
        let places = one.unwrap_or_default();
        let mut read = Vec::with_capacity(places.len());
        let given = given_each(&exprs, params);
        let mut made = Made::past(given.iter().sum());
        let mut rows = Vec::new();
        // A list of a few fields alone, which every row's charge covers, asks
        // nothing.
        #[cfg(feature = "statements")]
        if sources.len() > weigh::FEW || !calcs.is_empty() || !marks.is_empty() {
            let page = scored.len().saturating_sub(sel.offset.at(params));
            self.weighed(page.min(limit), || {
                let own = |s: &Source| match s {
                    Source::Id | Source::Calc(_) => 1,
                    Source::At(_) if in_one_pass => weigh::COLUMN,
                    Source::At(_) => weigh::ALONE,
                    // Its text read again and marked.
                    Source::Mark(_) => weigh::ROW,
                };
                let own = sources.iter().map(own).sum::<usize>();
                calc.units(true).saturating_add(own)
            })?;
        }
        let mut picked = scored.into_iter().skip(sel.offset.at(params));
        // The module counts none of its rows ahead ([`Made::rest_due`]).
        #[cfg_attr(target_arch = "wasm32", allow(clippy::while_let_on_iterator))]
        while let Some((id, score)) = picked.next() {
            if rows.len() >= limit {
                break;
            }
            let mut values = Vec::with_capacity(columns.len());
            if in_one_pass {
                read.clear();
                if !c.store.read_fields(id, &places, &mut read)? {
                    read.resize(places.len(), Value::Null);
                }
                let mut fields = read.drain(..);
                for src in &sources {
                    values.push(match src {
                        Source::Id => Value::Int(id as i64),
                        _ => fields.next().unwrap_or(Value::Null),
                    });
                }
                drop(fields);
                rows.push(Row { id, values, score });
                continue;
            }
            let found = calcs.is_empty() || calc.read(id, &self.registry, self.clock)?;
            for src in &sources {
                values.push(match src {
                    Source::Id => Value::Int(id as i64),
                    Source::At(at) => read_source(&c.store, id, *at)?,
                    Source::Calc(i) if found => {
                        made.value(&calc.env[calcs[*i]], given[*i])?;
                        calc.env[calcs[*i]].clone()
                    }
                    Source::Calc(_) => Value::Null,
                    // Without the text index no `match` ran, and the marking
                    // is left out of the build, as it is without `highlight`.
                    Source::Mark(i) => {
                        match (&terms, cfg!(all(feature = "text", feature = "highlight"))) {
                            (Some(t), true) => marks[*i].value(t, &c.store, id, &mut made)?,
                            _ => Value::Null,
                        }
                    }
                });
            }
            rows.push(Row { id, values, score });
            made.row();
            #[cfg(not(target_arch = "wasm32"))]
            if made.rest_due() {
                let left = picked.clone().map(|r| r.0).take(limit - rows.len());
                self.count_rest(&mut calc, (&calcs, &given), &made, left, |id, made| {
                    for m in &marks {
                        if let Some(t) = &terms {
                            m.value(t, &c.store, id, made)?;
                        }
                    }
                    Ok(())
                })?;
            }
        }
        let facets = match (wants_facets, &facet_ids) {
            (false, _) => Vec::new(),
            (true, Some(ids)) => self.facets(c, sel, ids, false, &ctx)?,
            (true, None) => self.facets(c, sel, &[], true, &ctx)?,
        };

        // Children are attached after the parent page is decided, so a
        // `limit 20` probes twenty buckets and not one per matching row.
        // `check` has already refused `count`, `near` and `match` alongside
        // `lookup`, which is what lets this sit at the end of every path
        // rather than forking one.
        let mut nested = match &sel.lookup {
            None => None,
            Some(l) => {
                let ids: Vec<DocId> = rows.iter().map(|r| r.id).collect();
                Some(self.run_lookup(c, l, &ids, &ctx)?)
            }
        };
        // A SQL join's: its rows answered flat, which a writer makes of
        // the levels once a token's masks have read them.
        if let (Some(f), Some(n)) = (&sel.flat, &mut nested) {
            n.flat = Some(flat_page(f, &columns, n, params)?);
        }

        Ok(ResultSet {
            columns,
            rows,
            nested,
            facets,
        })
    }

    /// The page of a `get` that neither `match` nor `near` ranks, in its
    /// order -- an ordered index walked, or the filter's matches put in
    /// order -- and, when `facet` asks, every row it counts over: what
    /// `select` and `query_json` both answer from.
    #[allow(clippy::too_many_arguments)]
    fn page_ids(
        &self,
        c: &Collection,
        sel: &Select,
        params: &[Value],
        ctx: &EvalCtx,
        wants_facets: bool,
        all: bool,
        required: bool,
    ) -> Result<(Vec<DocId>, Option<Vec<DocId>>)> {
        // Beside `order`, `match` is a filter whose rows the words name, as
        // an `id in` list names them, and those are put in order: no index
        // is walked, as it is not for the list.
        let walked = match sel.matcher {
            None => self.walk_order(c, sel, params, ctx)?,
            Some(_) => None,
        };
        if let Some(ids) = walked {
            let mut facet_ids = None;
            if wants_facets && !all {
                let mut set = self.matching_ids(&sel.collection, &sel.filter, params)?;
                if let Some(l) = sel.lookup.as_ref().filter(|l| l.required) {
                    set = self.retain_with_children(c, l, set, ctx)?;
                }
                facet_ids = Some(set);
            }
            Ok((ids, facet_ids))
        } else {
            // With no ordering the page is the first `offset + limit` matches
            // in id order, so the scan can stop there. `required` drops
            // parents after the filter and so still needs every candidate,
            // and so do facets, which count every one -- the page is then
            // the front of what they count. Its probe stops at the page:
            // the parents in id order, the first that many kept are it,
            // where a page of 20 probed every parent the filter passed.
            let page = match sel.order.is_empty() {
                true => (sel.limit).map(|l| l.at(params).saturating_add(sel.offset.at(params))),
                false => None,
            };
            let cap = page.filter(|_| !required);
            let counted = wants_facets && !all;
            let mut facet_ids = None;
            // A `match` here is beside `order` (`Select::match_ranks`), so
            // no page is cut before the order is put on its rows.
            let stop = if counted { None } else { cap };
            let mut ids = match &sel.matcher {
                Some(_) => self.selected_ids(c, sel, ctx)?,
                None => self.matching_ids_capped(&sel.collection, &sel.filter, params, stop)?,
            };
            // `required` decides who is on the page, so it runs before the
            // ordering and before `limit`. Dropping rows afterwards would
            // answer a request for twenty with however many happened to
            // survive.
            if let Some(l) = &sel.lookup {
                if l.required {
                    let stop = page.filter(|_| !counted);
                    ids = self.retain_with_children_to(c, l, ids, ctx, stop)?;
                }
            }
            if counted {
                facet_ids = Some(ids.clone());
                if let Some(k) = cap {
                    ids.truncate(k);
                }
            }
            if sel.order.iter().any(|s| s.expr.is_some()) {
                let k = sel
                    .limit
                    .map(|l| l.at(params).saturating_add(sel.offset.at(params)))
                    .unwrap_or(usize::MAX);
                ids = self.order_ids_by(c, &sel.order, &ids, k, params)?;
            } else if !sel.order.is_empty() {
                // `id` is not a schema field but must still be sortable -- the
                // field lookup used to happen first, so `order id` raised an
                // error.
                let mut keys = Vec::with_capacity(sel.order.len());
                for s in &sel.order {
                    keys.push(order_key(&c.schema, s, "")?);
                }
                let k = sel
                    .limit
                    .map(|l| l.at(params).saturating_add(sel.offset.at(params)))
                    .unwrap_or(usize::MAX);
                plan(|| {
                    // Built by hand: `join` brought a 1.2 KB copy of its own
                    // into the browser module for this one line.
                    let mut by = String::new();
                    // The collation in force, named or the field's, and the
                    // field's fold.
                    for (i, (s, key)) in sel.order.iter().zip(&keys).enumerate() {
                        by.push_str(if i == 0 { "" } else { ", " });
                        by.push_str(&s.field);
                        if let Some(c) = key.2.coll {
                            by.push_str(" collate ");
                            by.push_str(c.name());
                        }
                        if key.2.fold.is_some() {
                            by.push_str(" nocase");
                        }
                        by.push_str(if s.asc { "" } else { " desc" });
                    }
                    let kept = if k < ids.len() {
                        format!("the first {k} put in order")
                    } else {
                        "all put in order".to_string()
                    };
                    format!("order: {by}, every key read, {} matches, {kept}", ids.len())
                });
                self.weighed(ids.len(), || weigh::KEY * keys.len())?;
                ids = order_ids_of(c, &ids, &keys, k)?;
            }
            Ok((ids, facet_ids))
        }
    }

    /// `ids` in the order of `sorts`, an expression among them -- `order
    /// distance(loc, $1)`, `order price * qty desc` -- the first `k`: what
    /// [`order_ids`] does with keys read, each key worked out of each row,
    /// every field and path the keys read decoded in one pass a row
    /// ([`aggregate::Reader`], as a computed column's are). A field among
    /// them orders as it does alone, in its collation and by its fold; an
    /// expression's text in the one `collate` names, its bytes' otherwise.
    /// Out of line, so an order of fields alone keeps the code it had.
    #[inline(never)]
    fn order_ids_by(
        &self,
        c: &Collection,
        sorts: &[Sort],
        ids: &[DocId],
        k: usize,
        params: &[Value],
    ) -> Result<Vec<DocId>> {
        let fields: Vec<Expr> = sorts.iter().map(|s| Expr::Field(s.field.clone())).collect();
        let (mut exprs, mut keys) = (Vec::with_capacity(sorts.len()), Vec::new());
        for (s, f) in sorts.iter().zip(&fields) {
            match &s.expr {
                Some(e) => {
                    exprs.push(e);
                    let text = TextOrder {
                        coll: s.collate,
                        fold: None,
                    };
                    keys.push((None, s.asc, text, None));
                }
                None => {
                    exprs.push(f);
                    keys.push(order_key(&c.schema, s, "")?);
                }
            }
        }
        let mut rd = aggregate::Reader::new(c, &exprs, params)?;
        let mut slots = Vec::with_capacity(exprs.len());
        for e in &exprs {
            slots.push(rd.bind(e)?);
        }
        self.weighed(ids.len(), || {
            let held = match is_cut(ids.len(), k) {
                true => 0,
                false => sorts.iter().filter(|s| s.expr.is_some()).count(),
            };
            rd.units(false) + weigh::COLUMN * keys.len() + weigh::HELD * held
        })?;
        let given = given_each(&exprs, params);
        let mut made = Made::past(given.iter().sum());
        #[cfg(not(target_arch = "wasm32"))]
        let long = !exprs.iter().all(|e| is_number(&c.schema, e));
        #[cfg(not(target_arch = "wasm32"))]
        let cut = in_part(ids.len(), keys.len(), k, long);
        #[cfg(not(target_arch = "wasm32"))]
        if cut || long && call::is_held() {
            plan(|| {
                let kept = match cut {
                    true => format!(", the first {k} kept"),
                    false => String::new(),
                };
                format!(
                    "order: keys worked out of each row, {} matches{kept}",
                    ids.len()
                )
            });
            // Counted as the rows below are, held or let go of: what a
            // statement makes is bounded, not what is left of it.
            let mut left = ids;
            return order_first(ids, &keys, (k, cut), &mut |run, flat| {
                for &id in run {
                    left = &left[1..];
                    let found = rd.read(id, &self.registry, self.clock)?;
                    for (&at, &given) in slots.iter().zip(&given) {
                        flat.push(match found {
                            true => {
                                made.value(&rd.env[at], given)?;
                                rd.env[at].clone()
                            }
                            false => Value::Null,
                        });
                    }
                    made.row();
                    if made.rest_due() {
                        let left = left.iter().copied();
                        self.count_rest(&mut rd, (&slots, &given), &made, left, |_, _| Ok(()))?;
                    }
                }
                Ok(())
            });
        }
        let n = keys.len();
        let mut flat: Vec<Value> = Vec::with_capacity(ids.len() * n);
        for &id in ids {
            let found = rd.read(id, &self.registry, self.clock)?;
            for (&at, &given) in slots.iter().zip(&given) {
                flat.push(match found {
                    true => {
                        made.value(&rd.env[at], given)?;
                        rd.env[at].clone()
                    }
                    false => Value::Null,
                });
            }
            made.row();
            #[cfg(not(target_arch = "wasm32"))]
            if made.rest_due() {
                let left = ids[flat.len() / n..].iter().copied();
                self.count_rest(&mut rd, (&slots, &given), &made, left, |_, _| Ok(()))?;
            }
        }
        let unfolded: Vec<OrderKey>;
        let keys = match keys.iter().any(|k| k.2.fold.is_some()) {
            false => &keys,
            true => {
                unfolded = folded_keys(&mut flat, &keys);
                &unfolded
            }
        };
        plan(|| format!("order: keys worked out of each row, {} matches", ids.len()));
        let idx = order_rows(&flat, n, ids.len(), keys, k, true);
        Ok(idx.into_iter().map(|i| ids[i]).collect())
    }

    /// What the rows `left` would add to what a statement `made`, counted and
    /// none of it kept: refused as the rows themselves would be, a row's
    /// values held at a time ([`Made::rest_due`]). `slots`: where `rd` puts
    /// each expression's value, beside what the statement gave it; `marks`
    /// counts a row's marked texts.
    #[cfg(not(target_arch = "wasm32"))]
    #[cold]
    #[inline(never)]
    fn count_rest(
        &self,
        rd: &mut aggregate::Reader,
        (slots, given): (&[usize], &[usize]),
        made: &Made,
        left: impl Iterator<Item = DocId>,
        marks: impl Fn(DocId, &mut Made) -> Result<()>,
    ) -> Result<()> {
        let mut made = made.clone();
        for id in left {
            if !slots.is_empty() && rd.read(id, &self.registry, self.clock)? {
                for (&at, &given) in slots.iter().zip(given) {
                    made.value(&rd.env[at], given)?;
                }
            }
            marks(id, &mut made)?;
            made.row();
        }
        Ok(())
    }

    /// What each `highlight()` and `snippet()` of the list needs once a
    /// query: its field, the query's terms as the index on the field
    /// `match` searched reads them, and its arguments' values. Asked after
    /// `match` ran, which refused a field with no text index and a query
    /// that is not text -- and in a build without the index, every `match`.
    fn mark_plans(
        &self,
        c: &Collection,
        sel: &Select,
        m: &Match,
        ctx: &EvalCtx,
    ) -> Result<(Option<crate::highlight::Terms>, Vec<MarkPlan>)> {
        let index = c.schema.field(&m.field).and_then(|f| f.text_index());
        let (true, Some(spec), Value::Text(query)) = (
            cfg!(feature = "text"),
            index,
            eval(&m.query, &mut NoRow, ctx)?,
        ) else {
            return Ok((None, Vec::new()));
        };
        let ix = c.text(&m.field)?;
        // A scoped token's words read as its ranking read them: a word
        // typed with accents its spelling only where a row its filter
        // selects holds it (`TextIndex::holds`), so a mark says nothing of
        // a row it cannot read. A row whose test fails to evaluate is one
        // it does not read, as `matching_ids` left it out of the ranking's.
        // The browser holds no scoped token: none of it is built there.
        #[cfg(not(target_arch = "wasm32"))]
        let test = match m.within && spec.accents {
            true => sel.filter.as_ref().map(|f| Filter::new(c, f, ctx)),
            false => None,
        };
        // The query is read again, and charged as its ranking's reading
        // was; a row asked how it spells a word is read and tested.
        let work = self.worked();
        #[cfg(feature = "statements")]
        let mut asked = crate::text::charge::Asked::new(work, 1);
        #[cfg(not(target_arch = "wasm32"))]
        let seen = |docs: &[DocId]| {
            let mine = |d| {
                let test = test.as_ref();
                test.is_some_and(|t| t.matches(d, ctx).unwrap_or(false))
            };
            #[cfg(feature = "statements")]
            let read = asked.any(docs, mine);
            #[cfg(not(feature = "statements"))]
            let read = docs.iter().any(|&d| mine(d));
            read
        };
        #[cfg(not(target_arch = "wasm32"))]
        let reads = test.as_ref().map(|_| &seen as &dyn Fn(&[DocId]) -> bool);
        #[cfg(target_arch = "wasm32")]
        let reads: crate::text::Reads = None;
        #[cfg(feature = "statements")]
        if let Some(ix) = ix {
            ix.reading(&query, work)?;
        }
        let read = ix
            .map(|ix| ix.read_terms(&query, reads))
            .unwrap_or_default();
        let mut terms = crate::highlight::Terms::new(read, spec);
        if m.fuzzy > 0 || m.prefix {
            if let Some(ix) = ix {
                for w in ix.loose_words(&query, m.loose(), reads, work)? {
                    terms.add(w);
                }
            }
        }
        #[cfg(feature = "statements")]
        asked.told()?;
        let text = |e: &Expr, what: &str| -> Result<String> {
            call::once(e, ctx)?;
            match eval(e, &mut NoRow, ctx)? {
                Value::Text(t) if t.len() <= MAX_TAG => Ok(t),
                Value::Text(t) => Err(Error::Query(format!(
                    "{what} is at most {MAX_TAG} bytes, and this one {}",
                    t.len()
                ))),
                other => Err(Error::Type(format!(
                    "{what} is text, found {}",
                    other.type_name()
                ))),
            }
        };
        let mut out = Vec::with_capacity(sel.marks.len());
        for mark in &sel.marks {
            let pos = c
                .schema
                .field_pos(&mark.field)
                .ok_or_else(|| Error::NotFound(format!("field `{}`", mark.field)))?;
            let ty = &c.schema.fields[pos].ty;
            if *ty != DataType::Text {
                return Err(Error::Type(format!(
                    "`{}` marks text, and `{}` is {}",
                    mark.label(),
                    mark.field,
                    ty.name()
                )));
            }
            let (ellipsis, tags) = mark.parts();
            let tags = match tags {
                Some((pre, post)) => Some((text(pre, "a tag")?, text(post, "a tag")?)),
                None => None,
            };
            let ellipsis = match ellipsis {
                Some(e) => text(e, "an ellipsis")?,
                None => String::new(),
            };
            out.push(MarkPlan {
                pos,
                snippet: mark.snippet,
                tags,
                ellipsis,
            });
        }
        Ok((Some(terms), out))
    }

    /// The rows a `get` selects before its order and its page: those its
    /// filter passes, and of them, beside `order`, `count` or an
    /// aggregate, those its `match` scores above zero ([`Self::matched_rows`]).
    fn selected_ids(&self, c: &Collection, sel: &Select, ctx: &EvalCtx) -> Result<Vec<DocId>> {
        match &sel.matcher {
            Some(m) => self.matched_rows(c, (&sel.collection, &sel.filter), m, None, true, ctx),
            None => self.matching_ids(&sel.collection, &sel.filter, ctx.params),
        }
    }

    /// What `match` is beside `order`, `count` or an aggregate, and what a
    /// `facet` beside any `match` counts over: a filter, the rows its
    /// ranking would score above zero ([`TextIndex::scored`]) that `filter`
    /// passes, ascending, none ranked -- as `id in <those rows>` and the
    /// filter would select them, with no ceiling: a count, an aggregate or
    /// a facet answers no rows, and a page put in order is held to what an
    /// ordered `get` is. A scoped token's `match` scores over the rows its
    /// filter selects ([`Match::within`]), so its set is the one those
    /// scores are above zero over; the filter holds its rules and `@ttl`'s
    /// `alive`, ANDed in before the statement reached here. `allowed` is
    /// the filter's rows where a ranking beside read them. Every row the
    /// words reach is charged to a call (`--call-max-rows`), as a
    /// ranking's are. `told`: `explain` says what it did, as it does where
    /// the rows are the statement's and not a facet's.
    ///
    /// The line is written here, after `scored`, which a build without the
    /// text index never returns from: written by a caller, it was 0.7 KB
    /// of the module without the indexes.
    fn matched_rows(
        &self,
        c: &Collection,
        (name, filter): (&str, &Option<Expr>),
        m: &Match,
        allowed: Option<Vec<DocId>>,
        told: bool,
        ctx: &EvalCtx,
    ) -> Result<Vec<DocId>> {
        let (ix, query) = text_query(c, m, ctx)?;
        let allowed = match (allowed, filter, m.within) {
            (Some(list), ..) => Some(list),
            (None, Some(_), true) => Some(self.matching_ids(name, filter, ctx.params)?),
            _ => None,
        };
        let within = allowed.as_deref().filter(|_| m.within);
        // Charged the documents its terms' lists hold, as a ranking is.
        let charge = |n| self.examine(n);
        let charge = self.budgeted(&charge);
        let mut ids = ix.scored(&query, m.loose(), within, charge, self.worked())?;
        let scored = ids.len();
        // The filter's rows among them: the list read already, and
        // otherwise what its index names, if one does, then each row the
        // index did not answer tested -- the plan `id in <the set> and
        // <filter>` takes.
        match (filter, &allowed) {
            (None, _) => {}
            (Some(_), Some(list)) => kept_by(&mut ids, list),
            (Some(f), None) => {
                let exact = match self.filter_candidates(c, f, ctx.params, usize::MAX)? {
                    Some((list, exact)) => {
                        kept_by(&mut ids, &list);
                        exact
                    }
                    None => false,
                };
                if !exact {
                    let test = Filter::new(c, f, ctx);
                    let mut out = Vec::with_capacity(ids.len());
                    test_each::<false>(ids.into_iter(), usize::MAX, 0, &test, ctx, &mut out)?;
                    ids = out;
                }
            }
        }
        if told {
            plan(|| {
                // A scoped token is told the rows it kept alone: the words
                // reach rows it cannot read, and how many is not its to
                // learn.
                let rows = match m.within {
                    true => format!("{} rows kept", ids.len()),
                    false => format!("{scored} rows scored, {} kept", ids.len()),
                };
                format!(
                    "match: the text index on {}{}, a filter: {rows}",
                    m.field,
                    loosely(m)
                )
            });
        }
        Ok(ids)
    }

    /// The values each `facet` field holds over `ids` -- every row of the
    /// collection when `all` -- and how many rows hold each, most first,
    /// then by value in the field's order.
    ///
    /// A field with a hash index over a type whose bucket is exactly its
    /// value -- text, int, bool, timestamp -- is counted from the buckets:
    /// each bucket's length over every row, or how many of its documents
    /// the set holds, where that is less work than reading the set's rows
    /// (`Database::entries_pay`). Anything else, a path or a list among
    /// them, reads the field of every row, a list counting once a row for
    /// each value it holds. `null` is a value: a row whose field is null is counted
    /// under it, so a scalar field's counts add up to the rows.
    ///
    /// A `disjunctive` facet counts over the rows its own set selects --
    /// the filter with its conditions on the field left out
    /// ([`Facet::rest`]), `match` and a required `lookup` as they are --
    /// found in the same statement, under the same lock, rather than a
    /// query of its own a field.
    fn facets(
        &self,
        c: &Collection,
        sel: &Select,
        ids: &[DocId],
        all: bool,
        ctx: &EvalCtx,
    ) -> Result<Vec<FacetValues>> {
        let mut out = Vec::with_capacity(sel.facets.len());
        // Which rows the set holds, for the buckets: made once, for the
        // first field that reads them.
        let mut member: Option<Members> = None;
        for f in &sel.facets {
            // One call whichever set it counts: `facet` is inlined, and
            // called from two arms it was two copies of itself, 2.6 KB of
            // the browser module.
            let (own, mut apart);
            let (set, every, member) = match (&f.rest, f.disjunctive) {
                (Some(rest), true) => {
                    let every;
                    (own, every) = self.facet_set(c, sel, rest, ctx)?;
                    apart = None;
                    (&own[..], every, &mut apart)
                }
                _ => (ids, all, &mut member),
            };
            out.push(self.facet(c, f, set, every, member, ctx.params)?);
        }
        Ok(out)
    }

    /// The rows a disjunctive facet counts over: those `filter` -- the
    /// query's, its own conditions left out -- `match` and a required
    /// `lookup` select, or every row (`true`) when none of them narrows.
    fn facet_set(
        &self,
        c: &Collection,
        sel: &Select,
        filter: &Option<Expr>,
        ctx: &EvalCtx,
    ) -> Result<(Vec<DocId>, bool)> {
        if let Some(m) = &sel.matcher {
            let filter = (sel.collection.as_str(), filter);
            return Ok((self.matched_rows(c, filter, m, None, false, ctx)?, false));
        }
        let required = sel.lookup.as_ref().filter(|l| l.required);
        if filter.is_none() && required.is_none() {
            return Ok((Vec::new(), true));
        }
        let mut ids = self.matching_ids(&sel.collection, filter, ctx.params)?;
        if let Some(l) = required {
            ids = self.retain_with_children(c, l, ids, ctx)?;
        }
        Ok((ids, false))
    }

    /// One facet's counts over `ids`, or every row when `all`.
    #[inline(always)]
    #[allow(clippy::too_many_arguments)]
    fn facet(
        &self,
        c: &Collection,
        f: &Facet,
        ids: &[DocId],
        all: bool,
        member: &mut Option<Members>,
        params: &[Value],
    ) -> Result<FacetValues> {
        let rows = if all { c.store.len() } else { ids.len() } as u64;
        {
            let (pos, keys) = source_or_err(&c.schema, &f.field, "")?;
            let field = &c.schema.fields[pos];
            // Each pass charged before it runs (`--call-max-rows`,
            // `--request-max-rows`), as a scan's rows are: uncharged, ten
            // facets read every row of a collection ten times for the one
            // row a page charged, and a thousand over json paths took 7.5 s
            // of 100 000 rows. A pass reading the field of each row of its
            // set is charged those rows; one over a hash index's buckets,
            // its values where it counts every row, and where it tests its
            // entries -- a row each, `null` filed too -- against a set, the
            // rows whose reading takes as long (`Database::entries_cost`).
            if let Some(bounds) = &f.ranges {
                return self.facet_ranges(c, f, (pos, keys), bounds, ids, all, member);
            }
            let bucketed = keys.is_none()
                && matches!(
                    field.ty,
                    DataType::Text | DataType::Int | DataType::Bool | DataType::Timestamp
                );
            let mut counted: Vec<(Value, u64)> = Vec::new();
            // A `nocase` field's values are its folds, each shown as the
            // first row holding it -- in id order, as the rows come --
            // wrote it.
            let fold = keys.is_none().then(|| field.case_fold()).flatten();
            let entries = c.store.len();
            let ix = bucketed.then(|| c.hash(&f.field)).transpose()?.flatten();
            let ix = ix.filter(|ix| all || self.entries_pay(rows, entries, ix.len()));
            self.examine(match ix {
                None if all => (rows as usize).saturating_mul(1 + self.apart(c)),
                None => rows as usize,
                Some(ix) if all => ix.len(),
                Some(ix) => self.entries_cost(rows, entries, ix.len()),
            })?;
            if let Some(ix) = ix {
                if !all && member.is_none() {
                    *member = Some(Members::of(ids));
                }
                let mut held = 0u64;
                for (key, docs) in ix.iter() {
                    let mut n = docs.len() as u64;
                    if let (Some(set), false) = (&*member, all) {
                        n = set.count(docs.iter());
                    }
                    // The first of the set the bucket holds, read as written.
                    let mut shown = None;
                    if fold.is_some() && n > 0 {
                        for d in docs.iter() {
                            if all
                                || member
                                    .as_ref()
                                    .is_some_and(|s| s.count([d].into_iter()) == 1)
                            {
                                shown = c.store.read_field(d, pos)?;
                                break;
                            }
                        }
                    }
                    let mut value = match shown {
                        Some(v) => v,
                        None => crate::codec::decode_value(key, &mut 0)?,
                    };
                    // A key files a time as its milliseconds' int, which `=`
                    // finds equal to it (`hash_key`): read back as the
                    // field's.
                    if let (Value::Int(ms), DataType::Timestamp) = (&value, &field.ty) {
                        value = Value::Timestamp(*ms);
                    }
                    if n > 0 && !value.is_null() {
                        held += n;
                        counted.push((value, n));
                    }
                }
                if rows > held {
                    counted.push((Value::Null, rows - held));
                }
            } else {
                // A value's number under its encoding, and the row it was
                // last counted for: a list holding a value twice counts its
                // row once. The hash index's own map type.
                let mut index: crate::maps::Map<Vec<u8>, Bucket> = Default::default();
                let mut last: Vec<usize> = Vec::new();
                let mut key = Vec::new();
                let mut count = |row: usize, v: &Value| {
                    key.clear();
                    encode_folded(&mut key, v, fold);
                    let at = match index.get(&key) {
                        Some(n) => n.first().unwrap_or(0) as usize,
                        None => {
                            index.insert(key.clone(), Bucket::one(counted.len() as DocId));
                            counted.push((v.clone(), 0));
                            last.push(usize::MAX);
                            counted.len() - 1
                        }
                    };
                    if last[at] != row {
                        last[at] = row;
                        counted[at].1 += 1;
                    }
                };
                // The browser module reads the rows through the range
                // facet's loop, one copy of it; natively through a loop of
                // its own, since through that one's `dyn` a facet by the
                // scan of 100 000 rows went 4.8 -> 5.2 ms.
                #[cfg(target_arch = "wasm32")]
                each_value(c, (pos, keys), ids, all, &mut count)?;
                #[cfg(not(target_arch = "wasm32"))]
                {
                    let every;
                    let ids = match all {
                        true => {
                            every = c.store.ids();
                            &every
                        }
                        false => ids,
                    };
                    let mut slot = vec![Value::Null];
                    let place = [c.schema.place(pos)];
                    for (row, &id) in ids.iter().enumerate() {
                        let found = match keys {
                            None => c.store.read_fields(id, &place, &mut slot)?,
                            Some(k) => c.store.read_paths(id, &[(pos, k)], &mut slot)?,
                        };
                        match (&slot[0], found) {
                            (_, false) => {}
                            (Value::List(items), true) => items.iter().for_each(|v| count(row, v)),
                            (v, true) => count(row, v),
                        }
                    }
                }
            }
            plan(|| {
                let how = if ix.is_some() {
                    "its hash index"
                } else {
                    "read"
                };
                format!(
                    "facet {}: {how}, {} values over {rows} rows",
                    f.field,
                    counted.len()
                )
            });
            let n = counted.len();
            if f.top.is_none() && n > MAX_FACET_VALUES {
                return Err(Error::Query(format!(
                    "`facet {}` holds {n} values, past the {MAX_FACET_VALUES} one answers with: \
                     `top <n>` names how many",
                    f.field
                )));
            }
            // Most first, then by value -- in the field's collation when it
            // has one, by its fold where it is `nocase` -- through the one
            // sort `order` and `group` use.
            let text = match keys {
                None => field.text_order(),
                Some(_) => TextOrder::BYTES,
            };
            let order: [OrderKey; 2] = [
                (None, false, TextOrder::BYTES, None),
                (None, true, text, None),
            ];
            let mut flat = Vec::with_capacity(n * 2);
            for (v, k) in &counted {
                flat.push(Value::Int(*k as i64));
                flat.push(v.clone());
            }
            let k = f.top.map_or(n, |t| t.at(params)).min(n);
            let picked = order_rows(&flat, 2, n, &order, k, true);
            let mut values = Vec::with_capacity(picked.len());
            for i in picked {
                values.push(std::mem::replace(&mut counted[i], (Value::Null, 0)));
            }
            Ok(FacetValues {
                field: f.field.clone(),
                values,
            })
        }
    }

    /// `facet <field> ranges [...]`: how many rows hold a number in each
    /// range, the ranges in order. Through the field's ordered index when
    /// every bound is a key it holds exactly -- each range two searches and
    /// the chunks between over every row, its entries walked against the
    /// set otherwise, where that is less work than reading the set's rows
    /// -- and by reading the field of every row else, a list
    /// counting once a row in each range a value of it falls in.
    #[allow(clippy::too_many_arguments)]
    fn facet_ranges(
        &self,
        c: &Collection,
        f: &Facet,
        (pos, keys): (usize, Option<&str>),
        bounds: &[Value],
        ids: &[DocId],
        all: bool,
        member: &mut Option<Members>,
    ) -> Result<FacetValues> {
        let rows = if all { c.store.len() } else { ids.len() } as u64;
        let field = &c.schema.fields[pos];
        let numeric = |t: &DataType| {
            matches!(
                t,
                DataType::Int | DataType::Float | DataType::Timestamp | DataType::Json
            )
        };
        let counts_numbers = match &field.ty {
            DataType::List(t) => numeric(t),
            t => numeric(t),
        };
        if keys.is_none() && !counts_numbers {
            return Err(Error::Query(format!(
                "`facet {} ranges` counts numbers, and `{}` is not one",
                f.field, f.field
            )));
        }
        let (mut counts, mut entries) = (None, 0);
        if let (None, Some(ix)) = (keys, c.sorted_index(&f.field)?) {
            let mut at = Vec::with_capacity(bounds.len());
            for b in bounds {
                match SortedIndex::bound(&field.ty, None, b) {
                    Some(k) => at.push(k),
                    None => break,
                }
            }
            // Over a set, the entries its ranges hold are each tested
            // against it, or its own rows read, whichever is less work.
            if at.len() == bounds.len() {
                if !all && cfg!(feature = "statements") {
                    let held = ix.range_counts(&at, None);
                    entries = held.map_or(0, |n| n.iter().sum::<u64>() as usize);
                }
                if all || self.entries_pay(rows, entries, 0) {
                    if !all && member.is_none() {
                        *member = Some(Members::of(ids));
                    }
                    counts = ix.range_counts(&at, if all { None } else { member.as_ref() });
                }
            }
        }
        let indexed = counts.is_some();
        // Two searches a range over every row, charged as a hash index's
        // value is; over a set as its entries are.
        self.examine(match indexed {
            true if all => bounds.len() - 1,
            true => self.entries_cost(rows, entries, bounds.len()),
            false if all => (rows as usize).saturating_mul(1 + self.apart(c)),
            false => rows as usize,
        })?;
        let counts = match counts {
            Some(n) => n,
            None => {
                let mut n = vec![0u64; bounds.len() - 1];
                // The row each range was last counted for: a list with two
                // values in one range counts its row once.
                let mut last = vec![usize::MAX; n.len()];
                each_value(c, (pos, keys), ids, all, &mut |row: usize, v: &Value| {
                    if !matches!(v, Value::Int(_) | Value::Float(_) | Value::Timestamp(_)) {
                        return;
                    }
                    // The bounds at or below it; a `NaN`, above every
                    // number, is past them all, as the index keys it.
                    let at =
                        bounds.partition_point(|b| b.cmp_value(v) != std::cmp::Ordering::Greater);
                    if at > 0 && at < bounds.len() && last[at - 1] != row {
                        last[at - 1] = row;
                        n[at - 1] += 1;
                    }
                })?;
                n
            }
        };
        plan(|| {
            let how = if indexed { "its ordered index" } else { "read" };
            format!("facet {}: {how}, {} ranges", f.field, counts.len())
        });
        let mut values = Vec::with_capacity(counts.len());
        for (i, n) in counts.into_iter().enumerate() {
            values.push((
                Value::List(vec![bounds[i].clone(), bounds[i + 1].clone()]),
                n,
            ));
        }
        Ok(FacetValues {
            field: f.field.clone(),
            values,
        })
    }

    fn update(
        &mut self,
        collection: &str,
        set: &[(String, Expr)],
        filter: &Option<Expr>,
        pick: Option<&Pick>,
        params: &[Value],
    ) -> Result<Response> {
        let ids = self.picked_ids(collection, filter, pick, params)?;
        // Lent out for the statement, so that the expressions can call its
        // functions while each row is written through `&mut self`, and
        // given back whatever the rows came to -- a panic too ([`Lent`]).
        let lent = Lent::of(self);
        let out = lent
            .db
            .update_rows(collection, set, &ids, &lent.registry, params);
        lent.give_back();
        match (out, pick.and_then(|p| p.returning.as_ref())) {
            (Ok(_), Some(list)) => Ok(Response::Rows(self.returned(
                collection,
                list,
                &ids,
                &[WriteOp::Update],
            )?)),
            (out, _) => out.map(Response::Affected),
        }
    }

    /// The rows a `set` or a `del` writes: every match of its filter, or,
    /// with an `order` or a `limit`, those a `get` with the same clauses
    /// answers -- an `@sorted` field's index walked to the page -- in that
    /// order.
    fn picked_ids(
        &self,
        collection: &str,
        filter: &Option<Expr>,
        pick: Option<&Pick>,
        params: &[Value],
    ) -> Result<Vec<DocId>> {
        match pick.filter(|p| p.picks()) {
            None => self.matching_ids(collection, filter, params),
            Some(p) => self.page_of(collection, filter, p, params),
        }
    }

    /// [`Self::picked_ids`] of a write with an `order` or a `limit`: out
    /// of line, as [`Self::returned`] is, so a `set` or a `del` that picks
    /// nothing keeps the code it had.
    #[inline(never)]
    fn page_of(
        &self,
        collection: &str,
        filter: &Option<Expr>,
        p: &Pick,
        params: &[Value],
    ) -> Result<Vec<DocId>> {
        let c = self.collection(collection)?;
        let ctx = EvalCtx {
            params,
            registry: &self.registry,
            clock: self.clock,
        };
        let sel = Select {
            collection: collection.to_string(),
            filter: filter.clone(),
            order: p.order.clone(),
            limit: p.limit,
            ..Default::default()
        };
        // `limit $1` checked here, where the write's parameters are, as a
        // `get`'s is where it is answered, and an expression's key as a
        // `get`'s `check` holds it.
        sel.check_counts(params)?;
        crate::query::check_order(&sel.order, false)?;
        Ok(self.page_ids(c, &sel, params, &ctx, false, false, false)?.0)
    }

    /// What a write's `returning` answers: each of `ids` read out of the
    /// store as it stands -- a `set`'s rows as written, a `del`'s before
    /// they go -- under the columns `select` names in a `get`, `list`
    /// every field after the id when `None`. Each is handed to the hooks
    /// first (`Hook::answering`), as the write it was answers it: `ops`
    /// one for every row, or one a row -- a `put`'s rows are inserts and
    /// updates.
    #[inline(never)]
    fn returned(
        &self,
        collection: &str,
        list: &Option<Vec<String>>,
        ids: &[DocId],
        ops: &[WriteOp],
    ) -> Result<ResultSet> {
        let c = self.collection(collection)?;
        let columns = projection_columns(&c.schema, list);
        // Refused by name, over no rows too.
        for col in columns.iter().filter(|c| *c != "id") {
            source_or_err(&c.schema, col, "")?;
        }
        // Each row decoded whole, once: a page of them, where `select`'s
        // reading by places (`one_pass`) was 1.4 KB more of the browser
        // module, and took `one_pass` out of line from `select`.
        let mut rows = Vec::with_capacity(ids.len());
        self.weighed(ids.len(), || weigh::COLUMN * columns.len())?;
        for (i, &id) in ids.iter().enumerate() {
            // A row the write did not find is not answered: the count and
            // the rows agree.
            let Some(doc) = c.store.read(&c.schema, id)? else {
                continue;
            };
            // The browser module registers no hook -- a scoped token's rules
            // are a server's -- and the loop was 147 bytes of it.
            #[cfg(not(target_arch = "wasm32"))]
            for h in self.registry.hooks() {
                h.answering(&c.schema, ops[i.min(ops.len() - 1)], &doc)?;
            }
            #[cfg(target_arch = "wasm32")]
            let _ = (i, ops);
            // A loop rather than a `map` and `collect`: a copy of the
            // adapter of its own, 249 bytes of the browser module.
            let mut values = Vec::with_capacity(columns.len());
            for col in &columns {
                values.push(match col.as_str() {
                    "id" => Value::Int(id as i64),
                    path => doc.at(path).cloned().unwrap_or(Value::Null),
                });
            }
            rows.push(Row {
                id,
                values,
                score: None,
            });
        }
        Ok(ResultSet {
            columns,
            rows,
            nested: None,
            facets: Vec::new(),
        })
    }

    /// Each of `ids` set by `set`: how many there were.
    fn update_rows(
        &mut self,
        collection: &str,
        set: &[(String, Expr)],
        ids: &[DocId],
        registry: &Registry,
        params: &[Value],
    ) -> Result<usize> {
        let (schema, cid, bound) = {
            let c = self.collection(collection)?;
            (c.schema.clone(), c.id, c.bound)
        };
        #[cfg(feature = "statements")]
        let wake = bound & stored::SET != 0 && self.bind(collection, stored::SET)?;
        #[cfg(not(feature = "statements"))]
        let wake = match bound & stored::SET != 0 && !self.unbound {
            true => return Err(self.bound_refused(collection, stored::SET)),
            false => false,
        };
        let hooks: Vec<_> = registry.hooks().to_vec();
        let ctx = EvalCtx {
            params,
            registry,
            clock: self.clock,
        };
        // Once where it writes no row: what reads no field is worked out as
        // it is bound.
        self.weighed(ids.len().max(1), || set_units(set, params))?;
        let assigns: Vec<Assign> = set
            .iter()
            .map(|(key, e)| Assign {
                key,
                at: schema.field_pos(key),
                calc: Calc::bind(&schema, e, &ctx),
            })
            .collect();
        // What the filter compared without, and what the new values would:
        // worked out in a pass of their own, since a write that stopped
        // half way could not be run again.
        if collate::PARTIAL {
            let mut missing = collate::take_missing();
            if schema.fields.iter().any(|f| f.collate.is_some()) {
                let c = self.collection(collection)?;
                for &id in ids {
                    if let Some(doc) = c.store.read(&schema, id)? {
                        let doc = updated(&schema, &doc, &assigns, &ctx, None)?;
                        missing |= collation_missing(&schema, &doc) | collate::take_missing();
                    }
                }
            }
            collate::refuse(missing)?;
        }

        let (mut n, mut made) = (0, Made::default());
        for &id in ids {
            let row = (id, wake);
            let over = (None, &mut made);
            if self.set_row(collection, &schema, cid, row, &assigns, &ctx, &hooks, over)? {
                n += 1;
            }
            // The rows it wrote, not only the statements before it: each is
            // whole, and the statement's block lands or is put back with
            // what it spilled as any other's. Held to the end, a `set {b: a}`
            // of 250 MB of text took 2.0 GB, and one of 128 MB a server of 1.
            #[cfg(not(target_arch = "wasm32"))]
            self.spill_when_due()?;
        }
        Ok(n)
    }

    /// Row `id` set by `assigns`, each over the row as it was -- and over
    /// `new`, an upsert's document; whether there was such a row. `wake`:
    /// asked its bindings' conditions as it is written
    /// ([`Self::bind`]). `made`: what the statement's rows have grown by.
    #[allow(clippy::too_many_arguments)]
    fn set_row(
        &mut self,
        collection: &str,
        schema: &Schema,
        cid: u32,
        (id, wake): (DocId, bool),
        assigns: &[Assign],
        ctx: &EvalCtx,
        hooks: &[Arc<dyn crate::plugin::Hook>],
        (new, made): (Option<&Document>, &mut Made),
    ) -> Result<bool> {
        #[cfg(target_arch = "wasm32")]
        room::room_for(collection)?;
        let c = self.collections.get_mut(collection).unwrap();
        // Read once: the row the expressions read is the one the indexes
        // take out. Read twice, as it was, a `set` of a constant over
        // 100 000 rows decoded each of them again.
        let Some(old) = c.store.read(schema, id)? else {
            return Ok(false);
        };
        // An upsert's row was found by the value it holds, no hook's rule
        // asked of it: judged before its `else set` reads it
        // ([`crate::plugin::Hook::before_upsert`]). A `set`'s rows met the
        // rules in its filter. The browser module registers no hook.
        #[cfg(not(target_arch = "wasm32"))]
        if new.is_some() {
            for h in hooks {
                h.before_upsert(schema, &old)?;
            }
        }
        let mut doc = updated(schema, &old, assigns, ctx, new)?;
        ask_hooks(hooks, schema, WriteOp::Update, &mut doc)?;
        for h in hooks {
            h.before_overwrite(schema, &old, &doc)?;
        }
        // Encoded, and held to a frame's length and its vectors to their
        // graphs' nodes, before anything changes: the rows past their time a
        // clash lets go of below, the row leaving its indexes. An upsert's
        // `put` linked the vectors it wrote before it came here, so none
        // waits.
        let payload = Store::encode_doc(schema, &doc);
        #[cfg(target_pointer_width = "64")]
        if payload.len() > crate::store::payload_most() || c.crowded(0) {
            crate::store::payload_fits(payload.len())
                .and_then(|()| nodes_past(c, &doc, Some(&old), &[]))?;
        }
        // And in the browser module, room in the indexes for what the row
        // adds to them (`room.rs`).
        #[cfg(target_arch = "wasm32")]
        room::row_holds(c, &doc, &old, assigns)?;
        // An update makes a duplicate as a put does: `set email = "a"`
        // over two documents is refused at the second. A value rows past
        // their time hold is let go of with them, as a `put`'s is
        // ([`Self::let_go_expired`]), asked once a clash is found: a `set`
        // meeting none pays nothing for it -- asked of every statement, it
        // was 29 instructions of a set by id over REST.
        let c = match c.unique_clash(&doc) {
            Err(Error::Duplicate(why)) => match self.expiry_in(schema) {
                // A `set` indexes its vector as it writes: nothing waits.
                // In an upsert, `None` is right only because its `put`
                // links the batch before it calls here.
                Some(cut) => {
                    self.let_go_expired(collection, schema, &doc, cut, hooks, None)?;
                    let c = self.collections.get_mut(collection).unwrap();
                    c.unique_clash(&doc)?;
                    c
                }
                None => return Err(Error::Duplicate(why)),
            },
            r => r.map(|_| c)?,
        };
        // Remembered before the row leaves the indexes ([`Block::remember`]).
        if let Some(b) = &mut self.block {
            let mark = c.store.mark();
            b.remember(cid, id, c, mark);
        }
        c.unindex_doc(&old, Some(&doc));
        let was = c.store.live_bytes();
        let frame = c.store.append(OP_PUT, id, &payload);
        let grown = c.store.live_bytes().saturating_sub(was);
        c.index_doc(&doc, Some(&old));
        self.wal(REC_DATA, cid, &frame)?;
        self.note(cid, id);
        for h in hooks {
            h.after_write(collection, WriteOp::Update, &doc)?;
        }
        // What the row grew by is counted as the store holds it, a record,
        // and as values where a binding keeps it to the statement's end.
        let each = 1;
        #[cfg(feature = "statements")]
        let (grown, each) = match wake
            && self
                .woken
                .keep(ctx.registry, ctx.clock, stored::SET, Some(&old), Some(&doc))?
        {
            true => {
                let kept = doc.held(SLOT).saturating_sub(old.held(SLOT));
                (grown.max(kept), SLOT)
            }
            false => (grown, each),
        };
        #[cfg(not(feature = "statements"))]
        let _ = wake;
        if grown > MADE_FREE {
            let theirs = || assigns.iter().map(|a| a.calc.given(ctx.params, None)).sum();
            made.grew(grown, new.map_or(0, |d| d.held(each)), theirs)?;
        }
        Ok(true)
    }

    /// A `del`'s rows taken out -- a statement's, `waking` the statements
    /// bound to them, or the sweep's, which wakes none: every read left
    /// its rows out at their time, and no binding sees a row expire.
    fn delete(
        &mut self,
        collection: &str,
        filter: &Option<Expr>,
        pick: Option<&Pick>,
        params: &[Value],
        waking: bool,
    ) -> Result<Response> {
        let ids = self.picked_ids(collection, filter, pick, params)?;
        if collate::PARTIAL {
            collate::refuse(collate::take_missing())?;
        }
        // Read before they go: what a pop hands back.
        let rows = match pick.and_then(|p| p.returning.as_ref()) {
            Some(list) => Some(self.returned(collection, list, &ids, &[WriteOp::Delete])?),
            None => None,
        };
        let (schema, bound) = {
            let c = self.collection(collection)?;
            (c.schema.clone(), c.bound)
        };
        let asks = waking && bound & stored::DEL != 0;
        #[cfg(feature = "statements")]
        let wake = asks && self.bind(collection, stored::DEL)?;
        #[cfg(not(feature = "statements"))]
        let wake = match asks && !self.unbound {
            true => return Err(self.bound_refused(collection, stored::DEL)),
            false => false,
        };
        let hooks: Vec<_> = self.registry.hooks().to_vec();
        let n = ids.len();
        for id in ids {
            self.erase(collection, &schema, (id, wake), &hooks)?;
        }
        Ok(match rows {
            Some(rs) => Response::Rows(rs),
            None => Response::Affected(n),
        })
    }

    /// Deletes the document `id` of `collection`: what a `del` does to each
    /// row it matches, and a write to a row past its `@ttl` that holds the
    /// id or the `@unique` value the write is about to take. `wake`: the
    /// row as it stood asked its bindings' conditions as it goes, here
    /// where it was read -- handed back out instead, each row of a `del`
    /// of a collection no statement is bound to was moved through the
    /// caller. Asked beside the hooks, before anything is taken out: a
    /// refusal leaves nothing to put back.
    fn erase(
        &mut self,
        collection: &str,
        schema: &Schema,
        (id, wake): (DocId, bool),
        hooks: &[Arc<dyn crate::plugin::Hook>],
    ) -> Result<()> {
        let c = self.collections.get_mut(collection).unwrap();
        let cid = c.id;
        let gone = c.store.read(schema, id)?;
        // Remembered before the row leaves the indexes ([`Block::remember`]),
        // and before the hooks, beside which it costs no second look at the
        // row: a refusal ends the statement, and its entry puts back nothing.
        if let Some(b) = &mut self.block {
            let mark = c.store.mark();
            b.remember(cid, id, c, mark);
        }
        if let Some(doc) = &gone {
            for h in hooks {
                h.after_write(collection, WriteOp::Delete, doc)?;
            }
            #[cfg(feature = "statements")]
            if wake {
                let (del, clock) = (stored::DEL, self.clock);
                self.woken
                    .keep(&self.registry, clock, del, Some(doc), None)?;
            }
            c.unindex_doc(doc, None);
        }
        // Natively let go of before the append and the log: held across
        // them, 3 instructions a `del` by id that wakes nothing. The
        // browser module, which runs no binding, lets go of it at the end,
        // 52 bytes smaller than where it is read.
        #[cfg(feature = "statements")]
        drop(gone);
        #[cfg(not(feature = "statements"))]
        let _ = wake;
        let frame = c.store.append(OP_DEL, id, &[]);
        self.wal(REC_DATA, cid, &frame)?;
        self.note(cid, id);
        Ok(())
    }

    /// Drops the dead records of `which` (every collection when `None`) and
    /// rewrites the file. `graphs`: whether a graph of them holding
    /// tombstones, and every worn one whatever `which` names, is rebuilt
    /// here -- a compact beside the database has rebuilt them already,
    /// without the lock.
    fn compact(&mut self, which: Option<&str>, graphs: bool) -> Result<Response> {
        let targets: Vec<String> = match which {
            Some(n) => {
                self.collection(n)?;
                vec![n.to_string()]
            }
            None => self.order.clone(),
        };
        // Before any store changes: refused here, the database is as it was
        // and takes writes, where a new file the disk filled fails it.
        #[cfg(not(target_arch = "wasm32"))]
        self.room_to_compact(which)?;
        let reclaimed: usize = targets
            .iter()
            .map(|n| self.collections[n].store.dead_bytes())
            .sum();
        // From the first store changed to the stores pointed at the new
        // file, a panic fails the database, as one landing a block does: a
        // server takes the lock it poisoned as it stands, and stores half
        // pointed at the new file would read a later handover's records at
        // the old one's places.
        self.unwinding(
            |db| db.compact_stores(&targets, graphs, reclaimed),
            Self::compact_unwound,
        )
    }

    /// [`Self::compact`] past its targets: every one of their stores
    /// compacted, a dropped field's values reclaimed and its places kept,
    /// the graphs holding tombstones rebuilt where `graphs` says, and the
    /// file rewritten.
    fn compact_stores(
        &mut self,
        targets: &[String],
        graphs: bool,
        reclaimed: usize,
    ) -> Result<Response> {
        #[cfg(not(target_arch = "wasm32"))]
        let began = std::time::Instant::now();
        // Over a mapped file the records never come into memory: the live
        // ones are written into the new file, and the stores are pointed at
        // it. The documents are the same ones, so no index is rebuilt.
        #[cfg(not(target_arch = "wasm32"))]
        let mapped = self.mapped;
        #[cfg(target_arch = "wasm32")]
        let mapped = false;
        // A dropped field's value becomes a `null` in each document, its
        // place kept, as the compact copies the live records into fresh
        // segments; over a mapped file only the documents holding one come
        // into memory, written again, until the rewrite below points them
        // at the new file. Nothing here is refused for what a document
        // holds: one it cannot read is copied as it is. What refuses is a
        // location outside its segment or the mapped file -- a damaged
        // store, which the rewrite would meet copying that record and fail
        // the database for -- and it fails it here too: the stores before
        // it were compacted already, their counters and their records'
        // places ahead of the file, and a compact refused there would be
        // asked again every few seconds by a server, meeting it each time.
        for name in targets {
            let c = self.collections.get_mut(name).unwrap();
            let r = match mapped {
                false => c.store.compact(),
                true => c.store.reclaim(|_| Ok(())),
            };
            // A damaged location, which no write makes, put where a test
            // asks for one.
            #[cfg(test)]
            let r = r.and_then(|()| match unwinding::armed("refused") {
                true => Err(Error::Corrupt("a test's location outside the file".into())),
                false => Ok(()),
            });
            self.storage(r)?;
        }
        #[cfg(test)]
        unwinding::panic_at("compacted");
        // A compact drops dead records and moves the live ones; the
        // documents are the same, and every index is keyed by id, so none
        // needs rebuilding for that -- a graph without tombstones took 50 s
        // at 100 000 x 768 to rebuild for nothing. A graph with them is
        // rebuilt: nothing else ever takes one out, every rewrite of a
        // document with a vector leaves one, and they crowd the beam `near`
        // walks (a `limit 10` answered 4 rows once enough had gathered).
        // A graph the module's memory had no room to build again stands as
        // it was (`build_graph`), and with the reserve given up the rewrite
        // is refused at its record, asked of the memory (`image_into`).
        if graphs {
            self.rebuild_graphs_here(targets);
        }
        // After compaction the persisted image is rewritten from scratch.
        let compacting: &[String] = if mapped { targets } else { &[] };
        let mut placed = Vec::new();
        let mut len = 0;
        let r = {
            let mut sink = self.sink.lock().unwrap_or_else(|e| e.into_inner());
            sink.rewrite_with(&mut |out| {
                self.image_into(out, compacting, &mut placed)?;
                #[cfg(feature = "std-fs")]
                self.note_after_image(out)?;
                len = out.at();
                Ok(())
            })
        };
        // An image the module's journal has no room for is refused before
        // it takes any of it: the stores hold what they held, the journal
        // its frames, the page what it stored -- the rewrite refused, no
        // storage error (`room.rs`).
        #[cfg(target_arch = "wasm32")]
        if let Err(e @ Error::Quota(_)) = r {
            return Err(e);
        }
        self.storage(r)?;
        self.rewrote(len);
        #[cfg(not(target_arch = "wasm32"))]
        self.repoint(Some(&placed), compacting)?;
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.compacted_to(len);
            self.swap_held = began.elapsed();
        }
        Ok(Response::Ok(format!(
            "compaction done, {reclaimed} bytes reclaimed"
        )))
    }
}

impl Database {
    /// Builds again, under the lock, each graph of `targets` holding
    /// tombstones and every worn one whichever collection holds it
    /// (`VectorIndex::worn`): what a compact under the lock rebuilds, and
    /// the browser module's [`Database::rebuild_worn`]. How many graphs,
    /// and the tombstones they dropped.
    fn rebuild_graphs_here(&mut self, targets: &[String]) -> (usize, usize) {
        let floor = self.worn_floor;
        let mut done = (0, 0);
        for name in &self.order {
            let target = targets.contains(name);
            let c = self.collections.get_mut(name).unwrap();
            // By position, not by collecting the names: the list of
            // strings was 440 bytes of the browser module.
            for pos in 0..c.schema.fields.len() {
                let IndexKind::Vector(spec) = c.schema.fields[pos].index else {
                    continue;
                };
                let field = &c.schema.fields[pos].name;
                let dead = c.vectors.get(field).map_or(0, |ix| {
                    if target || ix.worn(floor) {
                        ix.dead()
                    } else {
                        0
                    }
                });
                // A document it cannot read leaves the graph as it stands,
                // tombstones and all, and answering as it did: one built
                // without it would not.
                if dead > 0 && build_graph(c, pos, spec).is_ok() {
                    done = (done.0 + 1, done.1 + dead);
                }
            }
        }
        done
    }
}

/// The documents [`Database::apply`] has yet to put into the graph: one
/// collection's, none of them twice.
#[derive(Default)]
struct VectorBatch {
    cid: u32,
    ids: std::collections::HashSet<DocId>,
    docs: Vec<Document>,
}

/// A limit's refusal met in what a file or a primary holds, which no write
/// of this build makes: damage, `Error::Corrupt`, in the limit's words.
#[cfg(target_pointer_width = "64")]
#[cold]
fn as_damage(e: Error) -> Error {
    match e {
        Error::Query(m) => Error::Corrupt(m),
        e => e,
    }
}

fn missing(cid: u32) -> Error {
    Error::Corrupt(format!("a write to collection {cid}, which is not here"))
}

/// Builds the graph of the vector field at `pos` from the documents' vectors.
/// Not inlined, as `build_index` is: `compact` rebuilds a graph holding
/// tombstones through it too, and a second inlined copy of `build_index`
/// was 3 KB of the browser module.
#[inline(never)]
fn build_graph(c: &mut Collection, pos: usize, spec: crate::schema::VectorIndexSpec) -> Result<()> {
    let field = &c.schema.fields[pos].name;
    let DataType::Vector(dim, prec) = c.schema.fields[pos].ty else {
        return Err(Error::Type(format!("field `{field}` is not vector<N>")));
    };
    // In the browser module the graph beside the one it replaces is asked
    // of the memory, and the rows read for it as a load's are: refused
    // where it has no room, or once the module is short, the graph kept as
    // it stood. Reserved unasked, a compact of 126 000 rows of 8
    // dimensions, a quarter of them deleted, trapped under 64 MiB.
    #[cfg(target_arch = "wasm32")]
    if room::short() {
        return Err(room::refused());
    }
    let mut ix = VectorIndex::with_precision(dim, spec, prec);
    let ids: Vec<DocId> = c.store.ids();
    #[cfg(not(target_arch = "wasm32"))]
    ix.reserve(ids.len());
    #[cfg(not(target_arch = "wasm32"))]
    let mut items: Vec<(DocId, Vec<f32>)> = Vec::with_capacity(ids.len());
    #[cfg(target_arch = "wasm32")]
    let mut items: Vec<(DocId, Vec<f32>)> = room::list(ids.len())?;
    #[cfg(target_arch = "wasm32")]
    if !ix.try_reserve(ids.len()) {
        return Err(room::refused());
    }
    for id in &ids {
        #[cfg(target_arch = "wasm32")]
        if room::short() {
            return Err(room::refused());
        }
        if let Some(Value::Vector(v)) = c.store.read_field(*id, pos)? {
            items.push((*id, v));
        }
    }
    // A collection holding more vectors than a graph has nodes for, counted
    // as the graph places them -- rows sharing a vector share a node: what
    // `create index` refuses, the graph it had kept. Counted by rows, a
    // collection of more rows than the bound sharing vectors was refused
    // where its nodes fit.
    ix.insert_held(&items, false, field)?;
    #[cfg(target_arch = "wasm32")]
    if room::short() {
        return Err(room::refused());
    }
    c.vectors.insert(field.clone(), ix);
    Ok(())
}

/// The hash index of the field at `pos`, from the documents: what `create
/// index` builds, and what the first read after an open does.
fn hash_of(
    store: &Store,
    pos: usize,
    keys: Option<&str>,
    fold: Option<CaseFold>,
) -> Result<HashIndex> {
    let mut ix = HashIndex::folding(fold);
    #[cfg(not(target_arch = "wasm32"))]
    for id in store.ids() {
        let v = match keys {
            None => store.read_field(id, pos)?,
            Some(keys) => store.read_path(id, pos, keys)?,
        };
        if let Some(v) = v {
            ix.add(ix.key(&v), id);
        }
    }
    // In the browser module the ids are walked rather than listed -- a list
    // made past its memory trapped (`IdIndex::ids`) -- and the table, built
    // whole as a read first asks for it, doubles past the memory as its keys
    // and runs are made a little at a time: it is asked before it doubles,
    // and the build refused once the module is short -- with no reserve, or
    // the reserve given up -- rather than trap, as a `@hash` field's of
    // 120 000 keys did at 48 MiB once loaded, at 44 with the reserve a load
    // had given up, and at 51 as a key's run grew (`room.rs`).
    #[cfg(target_arch = "wasm32")]
    for id in store.iter_ids() {
        let v = match keys {
            None => store.read_field(id, pos)?,
            Some(keys) => store.read_path(id, pos, keys)?,
        };
        if let Some(v) = v {
            if !ix.map.try_reserve(1) || room::short() {
                return Err(room::no_room_for_answer());
            }
            ix.add(ix.key(&v), id);
        }
    }
    Ok(ix)
}

/// The refusal of a unique index over the field at `pos` whose documents
/// hold a value twice.
/// The refusal of a unique index over several fields that documents `a`
/// and `b` both hold one key of.
fn composite_shared(c: &Collection, comp: &Composite, a: DocId, b: DocId) -> Error {
    let mut vals = String::from("[");
    if let Ok(Some(doc)) = c.store.read(&c.schema, a) {
        for (i, (k, _)) in comp.keys.iter().enumerate() {
            if i > 0 {
                vals.push_str(", ");
            }
            vals.push_str(&crate::json::named(doc.at(k).unwrap_or(&Value::Null)));
        }
    }
    vals.push(']');
    Error::Duplicate(format!(
        "`{} ({})` cannot be unique: documents {a} and {b} both hold {vals}",
        c.schema.name,
        comp.keys_text()
    ))
}

fn refuse_shared(c: &Collection, field: &str) -> Result<()> {
    let shared = c.hash(field)?.and_then(HashIndex::shared);
    match shared {
        Some((v, a, b)) => {
            // A `nocase` field's key is the fold: the value is named as the
            // first document wrote it.
            let v = match c.schema.field(field).filter(|f| f.nocase) {
                Some(f) => c
                    .store
                    .read(&c.schema, a)?
                    .and_then(|d| d.get(&f.name).cloned()),
                None => None,
            }
            .unwrap_or(v);
            Err(Error::Duplicate(format!(
                "`{}.{field}` cannot be unique: documents {a} and {b} both hold {}",
                c.schema.name,
                crate::json::named(&v)
            )))
        }
        None => Ok(()),
    }
}

/// What a first read's build checks before each row: in the browser module
/// the build is refused once the module is short -- what it makes a little
/// at a time came from the reserve where the memory had no more -- rather
/// than go on to trap where the next allocation finds neither, as the text,
/// ordered, sparse, point and composite builds did past their memory
/// (WASM-2, review 3); natively nothing. Their rows are walked rather than
/// listed, `store.ids()` 8 bytes an id made at once. What the ordered, point
/// and composite builds make after the walk asks it too (`sorted::keys_room`).
#[inline(always)]
pub(crate) fn stops() -> Result<()> {
    #[cfg(target_arch = "wasm32")]
    if room::short() {
        return Err(room::no_room_for_answer());
    }
    Ok(())
}

/// The ids a first read's build reads: natively listed at once, as before;
/// in the browser module walked, a list of every id past its memory
/// trapped (`IdIndex::ids`).
#[inline(always)]
fn build_ids(store: &Store) -> impl Iterator<Item = DocId> + '_ {
    #[cfg(target_arch = "wasm32")]
    return store.iter_ids();
    #[cfg(not(target_arch = "wasm32"))]
    store.ids().into_iter()
}

/// The list a first read's build sorts its rows from, `n` at most: in the
/// browser module asked of its memory at once, the read refused where it has
/// no room ([`room::list`]), never doubled past it.
#[cfg(any(feature = "sorted", feature = "composite"))]
#[inline(always)]
fn rows_for<T>(n: usize) -> Result<Vec<T>> {
    // Refused as a read is, not as the write `list` refuses.
    #[cfg(target_arch = "wasm32")]
    return room::list(n).map_err(|_| room::no_room_for_answer());
    #[cfg(not(target_arch = "wasm32"))]
    Ok(Vec::with_capacity(n))
}

/// The full-text index of the field at `pos`, as [`hash_of`].
fn text_of(store: &Store, pos: usize, spec: crate::schema::TextIndexSpec) -> Result<TextIndex> {
    let mut ix = TextIndex::new(spec);
    for id in build_ids(store) {
        stops()?;
        if let Some(Value::Text(t)) = store.read_field(id, pos)? {
            ix.insert(id, &t);
        }
    }
    ix.shrink_to_fit();
    Ok(ix)
}

/// The ordered index of the field at `pos`, as [`hash_of`]: sorted once
/// from its keys rather than inserted row by row.
#[cfg(feature = "sorted")]
fn sorted_of(
    store: &Store,
    field: &crate::schema::Field,
    pos: usize,
    keys: Option<&str>,
) -> Result<SortedIndex> {
    let mut rows = rows_for(store.len())?;
    for id in build_ids(store) {
        stops()?;
        rows.push((
            id,
            match keys {
                None => store.read_field(id, pos)?,
                Some(keys) => store.read_path(id, pos, keys)?,
            },
        ));
    }
    SortedIndex::build(&field.ty, field.text_order(), &mut rows.into_iter())
}

/// A build without ordered indexes holds none to build.
#[cfg(not(feature = "sorted"))]
fn sorted_of(
    _: &Store,
    _: &crate::schema::Field,
    _: usize,
    _: Option<&str>,
) -> Result<SortedIndex> {
    Err(not_built("the index", "sorted"))
}

/// The inverted index over the sparse vectors of the field at `pos`, as
/// [`hash_of`].
/// The parts of `c`, an index over several fields of `schema`: each part's
/// kind by its field's type, its collation and its fold by its field's.
/// `None` in a build without the `composite` feature, or where a part names no
/// field -- which the schema refuses before it gets here.
fn composite_parts(schema: &Schema, c: &Composite) -> Option<Vec<crate::composite::Part>> {
    if !cfg!(feature = "composite") {
        return None;
    }
    let mut parts = Vec::with_capacity(c.keys.len());
    for (k, desc) in &c.keys {
        let ty = schema.part_type(k).ok()?;
        let order = schema.field(k).map_or(TextOrder::BYTES, |f| f.text_order());
        parts.push(crate::composite::Part::of(&ty, *desc, order));
    }
    Some(parts)
}

/// An empty index over the parts of `c` ([`composite_parts`]).
fn empty_composite(schema: &Schema, c: &Composite) -> Option<CompositeIndex> {
    composite_parts(schema, c).map(CompositeIndex::new)
}

/// `doc`'s key in `ix`, the index over the fields of `c`: a value a part
/// does not find is `null`.
fn composite_key(ix: &CompositeIndex, c: &Composite, doc: &Document) -> crate::composite::RowKey {
    const NULL: Value = Value::Null;
    let mut vals = [&NULL; crate::schema::MAX_COMPOSITE_KEYS];
    for (slot, (k, _)) in vals.iter_mut().zip(&c.keys) {
        *slot = doc.at(k).unwrap_or(&NULL);
    }
    ix.key(&vals[..c.keys.len().min(vals.len())])
}

/// A build without the indexes over several fields holds none to build.
#[cfg(not(feature = "composite"))]
fn composite_of(_: &Store, _: &Schema, _: &Composite) -> Result<CompositeIndex> {
    Err(not_built("the index", "composite"))
}

/// The index over the fields of `c` built from the documents: each read
/// once, the fields its parts read in one pass, and the keys put in order
/// together ([`CompositeIndex::build`]).
#[cfg(feature = "composite")]
fn composite_of(store: &Store, schema: &Schema, c: &Composite) -> Result<CompositeIndex> {
    let parts = composite_parts(schema, c).ok_or_else(|| not_built("the index", "composite"))?;
    let ix = CompositeIndex::new(parts.clone());
    let mut keys = rows_for(store.len())?;
    composite_keys(store, schema, c, &ix, &mut |id, k| keys.push((id, k)))?;
    CompositeIndex::build(parts, keys)
}

/// Each document's key in `ix`, the index over the fields of `c`, handed
/// to `out` in id order: what a build puts in, and what a build beside the
/// database copies under the read lock to put in with none held.
#[cfg(feature = "composite")]
fn composite_keys(
    store: &Store,
    schema: &Schema,
    c: &Composite,
    ix: &CompositeIndex,
    out: &mut dyn FnMut(DocId, crate::composite::RowKey),
) -> Result<()> {
    let mut srcs = Vec::with_capacity(c.keys.len());
    for (k, _) in &c.keys {
        srcs.push(source_or_err(schema, k, "")?);
    }
    // The fields read, in field order, as `read_fields` wants them; walked
    // rather than sorted, as `rebuild_indexes_with` walks them.
    let mut positions = Vec::new();
    for p in 0..schema.fields.len() {
        if srcs.iter().any(|s| s.0 == p) {
            positions.push(p);
        }
    }
    let mut places = Vec::with_capacity(positions.len());
    for &p in &positions {
        places.push(schema.place(p));
    }
    let mut slots = Vec::with_capacity(srcs.len());
    for s in &srcs {
        slots.push(positions.iter().position(|&p| p == s.0).unwrap_or(0));
    }
    let mut vals = Vec::with_capacity(places.len());
    const NULL: Value = Value::Null;
    for id in store.iter_ids() {
        stops()?;
        if !store.read_fields(id, &places, &mut vals)? {
            continue;
        }
        let mut row = [&NULL; crate::schema::MAX_COMPOSITE_KEYS];
        for (i, (s, &at)) in srcs.iter().zip(&slots).enumerate() {
            row[i] = match s.1 {
                None => &vals[at],
                Some(keys) => vals[at].at_path(keys),
            };
        }
        out(id, ix.key(&row[..srcs.len()]));
    }
    Ok(())
}

fn sparse_of(store: &Store, pos: usize) -> Result<SparseIndex> {
    let mut ix = SparseIndex::new();
    for id in build_ids(store) {
        stops()?;
        if let Some(Value::Sparse(_, e)) = store.read_field(id, pos)? {
            ix.insert(id, &e);
        }
    }
    ix.shrink_to_fit();
    Ok(ix)
}

/// Builds the index the schema declares on the field at `pos` and fills it
/// from the collection's documents: what `create index` does, and what a
/// replica does with the primary's. Inlined natively for the reason
/// [`Collection::reset_index_structures`] is; in the browser module both
/// its callers are linked -- `create index` and `alter collection` -- and
/// inlined into each it was 2.2 KB more of it.
#[cfg_attr(not(target_arch = "wasm32"), inline(always))]
fn build_index(c: &mut Collection, pos: usize) -> Result<()> {
    build_kind(c, pos, c.schema.fields[pos].index.clone())?;
    if let Some(spec) = c.schema.fields[pos].beside {
        build_kind(c, pos, IndexKind::Text(spec))?;
    }
    Ok(())
}

/// Builds one of the indexes the field at `pos` keeps, `kind`, as
/// [`build_index`] builds them all: what `create index` does, which adds
/// one beside the field's other and builds that one alone.
#[cfg_attr(not(target_arch = "wasm32"), inline(always))]
fn build_kind(c: &mut Collection, pos: usize, kind: IndexKind) -> Result<()> {
    // An index this build lacks is not built: a file's log replays the
    // `create index` that made it, and the file opens all the same. Asked
    // after `EVERY_INDEX`, or the bounds check of the lookup stays in the
    // module that has every index.
    if !EVERY_INDEX && missing_feature(&kind).is_some() {
        return Ok(());
    }
    let field = c.schema.fields[pos].name.clone();
    match kind {
        IndexKind::Vector(spec) => build_graph(c, pos, spec)?,
        IndexKind::Hash { .. } => {
            let fold = c.schema.fields[pos].case_fold();
            let ix = Derived::new(hash_of(&c.store, pos, None, fold)?);
            c.hashes.insert(field, ix);
        }
        IndexKind::Text(spec) => {
            let ix = Derived::new(text_of(&c.store, pos, spec)?);
            c.texts.insert(field, ix);
        }
        IndexKind::Sorted { .. } => {
            let ix = Derived::new(sorted_of(&c.store, &c.schema.fields[pos], pos, None)?);
            match c.sorted.iter_mut().find(|(n, _)| *n == field) {
                Some(slot) => slot.1 = ix,
                None => c.sorted.push((field, ix)),
            }
        }
        IndexKind::Inverted => {
            let ix = Derived::new(sparse_of(&c.store, pos)?);
            match c.sparse.iter_mut().find(|(n, _)| *n == field) {
                Some(slot) => slot.1 = ix,
                None => c.sparse.push((field, ix)),
            }
        }
        IndexKind::Geo => {
            let ix = Derived::new(geo_of(&c.store, pos)?);
            match c.geo.iter_mut().find(|(n, _)| *n == field) {
                Some(slot) => slot.1 = ix,
                None => c.geo.push((field, ix)),
            }
        }
        IndexKind::None => {}
    }
    Ok(())
}

/// The point index of the field at `pos`, as [`sorted_of`]: sorted once
/// from its keys, each row's point read straight off its 16 bytes.
#[cfg(all(feature = "sorted", feature = "geo"))]
fn geo_of(store: &Store, pos: usize) -> Result<GeoIndex> {
    let mut rows = rows_for(store.len())?;
    for id in build_ids(store) {
        stops()?;
        if let Some(p) = store.read_point(id, pos)? {
            rows.push((id, p));
        }
    }
    GeoIndex::build(&mut rows.into_iter())
}

/// A build without ordered indexes, or without points, holds no point
/// index either.
#[cfg(not(all(feature = "sorted", feature = "geo")))]
fn geo_of(_: &Store, _: usize) -> Result<GeoIndex> {
    Err(not_built("the index", "geo"))
}

/// Builds the index the schema declares on the path `path` into a json
/// field and fills it from the documents, as [`build_index`] does a
/// field's: a hash or an ordered index, the two a path takes.
fn build_path_index(c: &mut Collection, path: &str) -> Result<()> {
    let Some(f) = c.schema.path(path) else {
        return Ok(());
    };
    if !EVERY_INDEX && missing_feature(&f.index).is_some() {
        return Ok(());
    }
    let Some((pos, keys)) = source(&c.schema, path) else {
        return Ok(());
    };
    match f.index {
        IndexKind::Hash { .. } => {
            let ix = Derived::new(hash_of(&c.store, pos, keys, None)?);
            c.hashes.insert(path.to_string(), ix);
        }
        IndexKind::Sorted { .. } => {
            let ix = Derived::new(sorted_of(&c.store, f, pos, keys)?);
            match c.sorted.iter_mut().find(|(n, _)| *n == path) {
                Some(slot) => slot.1 = ix,
                None => in_schema_order(&mut c.sorted, &c.schema, path, ix),
            }
        }
        _ => {}
    }
    Ok(())
}

/// The rows of `ids` that `accept` lets through and that share a dimension
/// with `q`, each with its dot product: an exact sparse `near`'s. Natively
/// a function of its own, as [`test_each`] is: in line, the walk to a row
/// past the empty slots before it took a fifth longer a slot.
#[cfg_attr(target_arch = "wasm32", inline(always))]
#[cfg_attr(not(target_arch = "wasm32"), inline(never))]
fn measured(
    store: &Store,
    pos: usize,
    q: &[(u32, f32)],
    ids: impl Iterator<Item = DocId>,
    accept: impl Fn(DocId) -> bool,
) -> Result<Vec<(DocId, f32)>> {
    let mut hits = Vec::new();
    for id in ids {
        if !accept(id) {
            continue;
        }
        if let Some(Value::Sparse(_, e)) = store.read_field(id, pos)? {
            if let Some(score) = crate::sparse::dot(&e, q) {
                hits.push((id, score as f32));
            }
        }
    }
    Ok(hits)
}

impl Database {
    /// Every id of `c`, what the walk to them passes charged first; the
    /// rows are its caller's to charge.
    #[inline(always)]
    fn ids_of(&self, c: &Collection) -> Result<Vec<DocId>> {
        self.examine(c.store.len().saturating_mul(self.apart(c)))?;
        Ok(c.store.ids())
    }

    /// [`Self::ids_of`], a row each charged too: a pass over them all.
    #[inline(always)]
    fn every_id(&self, c: &Collection) -> Result<Vec<DocId>> {
        self.examine(c.store.len())?;
        self.ids_of(c)
    }
}

/// Tests `ids` against `test` until `want` of them match, pushing those
/// onto `out`: how many it tested. A filter's candidates and the scan, the
/// one loop each always was; `HELD`, a scan that may pass the rows its
/// budget has left, `room`, stops one past them. `want` is asked where a
/// row matched rather than of every row, 3 instructions a row less, so that
/// a scan `HELD` takes one less than an unbounded one took before; the
/// browser module asks it of every row, as it did, 81 bytes less of it.
///
/// Natively a function of its own. Inlined, the loop took its registers
/// from the function around it, and any change to the binding ahead of it
/// in `matching_ids_to` laid the scan out anew: binding no filter for an
/// index's whole answer cost the gate's `core-lookup`, a scan of some 530
/// rows a query, an instruction a row (+0.12%), other layouts of the same
/// change up to +0.35%. Apart, its rows cost what they did, and the call 42
/// instructions a scan. The browser module keeps it inlined, as it was.
#[cfg_attr(target_arch = "wasm32", inline(always))]
#[cfg_attr(not(target_arch = "wasm32"), inline(never))]
fn test_each<const HELD: bool>(
    ids: impl Iterator<Item = DocId>,
    want: usize,
    room: usize,
    test: &Filter,
    ctx: &EvalCtx,
    out: &mut Vec<DocId>,
) -> Result<usize> {
    let every = cfg!(target_arch = "wasm32");
    let mut tested = 0usize;
    if !every && want == 0 {
        return Ok(0);
    }
    for id in ids {
        if every && out.len() >= want {
            break;
        }
        tested += 1;
        if test.matches(id, ctx)? {
            out.push(id);
            if !every && out.len() >= want {
                break;
            }
        }
        if HELD && tested > room {
            break;
        }
    }
    Ok(tested)
}

/// No budget to charge what is evaluated once to.
#[cfg(not(feature = "statements"))]
mod call {
    #[cfg(not(target_arch = "wasm32"))]
    #[inline(always)]
    pub fn is_held() -> bool {
        false
    }

    #[inline(always)]
    pub fn once(_: &super::Expr, _: &super::EvalCtx) -> super::Result<()> {
        Ok(())
    }
}

/// A build without named statements runs no call: no statement's rows are
/// counted, and the bound's checks fold away.
#[cfg(not(feature = "statements"))]
impl Database {
    #[inline(always)]
    fn call_room(&self) -> usize {
        usize::MAX
    }

    #[inline(always)]
    fn examine(&self, _: usize) -> Result<()> {
        Ok(())
    }

    #[inline(always)]
    fn budgeted<'a>(&self, _: &'a impl Fn(usize) -> Result<()>) -> crate::text::Charge<'a> {
        crate::text::FREE
    }

    #[inline(always)]
    fn worked(&self) -> crate::text::Work<'static> {
        crate::text::IDLE
    }

    #[inline(always)]
    fn apart(&self, _: &Collection) -> usize {
        0
    }

    #[inline(always)]
    fn walks(&self, _: &VectorIndex, _: Option<usize>, _: usize) -> Result<()> {
        Ok(())
    }

    #[inline(always)]
    fn weighed(&self, _: usize, _: impl FnOnce() -> usize) -> Result<()> {
        Ok(())
    }

    #[inline(always)]
    fn repeats(&self, _: &Statement, _: &[Value]) -> Result<()> {
        Ok(())
    }

    /// The browser module's facet counts by the index it has, as it did.
    #[inline(always)]
    fn entries_pay(&self, _: u64, _: usize, _: usize) -> bool {
        true
    }

    #[inline(always)]
    fn entries_cost(&self, _: u64, _: usize, _: usize) -> usize {
        0
    }
}

/// What of a statement has to be read as written for a json field: its
/// text, where a literal list of numbers is put into one or compared with a
/// path into one, and the parameters given there by their number (`$1` is
/// 0). A list of numbers alone is read into a vector's `f32`s by a reader
/// that has no schema -- FennecQL's lexer, the JSON reader of a query's
/// parameters, the browser module's vectors handed over apart -- which is
/// the quick way for the vector fields it nearly always is, and a json
/// field refuses (`Value::coerce`). A caller holding the text reads it again
/// as written (`fennec_ql::parse_exact`, `json::parse_params_exact`) where
/// this names it, and only then: a statement with no list of numbers costs
/// the walk of its literals, and one into a collection with no json field a
/// look at its fields.
///
/// A list of numbers -- `[int]`, `[float]` -- given one takes a vector of
/// whole `f32`s short of 2^24 as the integers written, which they are: the
/// quick read makes no such vector of a list holding another number
/// (`value::whole_f32s`). So a literal given one is read again only where
/// its vector is another, and a parameter given one is named in `lists`
/// too, for [`Exactly::settle`] to drop where its value is such a vector:
/// per literal and per parameter, by what each holds, nothing kept beside
/// the statement.
#[derive(Debug, Default, PartialEq)]
pub struct Exactly {
    pub text: bool,
    /// Their places, ascending, each once.
    pub params: Places,
    /// Those of `params` given a list of numbers alone, ascending.
    pub lists: Places,
}

/// Places among a statement's parameters, ascending, each once: up to
/// [`Places::FEW`] held in place, more in a `Vec`. Every statement handing
/// an `[int]` a parameter names it twice, in `lists` and in `params`, and
/// is asked twice a call, by its caller and as it runs: in `Vec`s, those
/// four allocations were most of what an app's `put` of an `[int]` beside
/// its vector cost over one with no list, some 1 200 instructions of 2 500
/// (`ffi_bench lists`, `tools/instr/trace.py`). A statement names more
/// than four rarely: a `put` of rows a parameter each, which spills. The
/// browser module keeps them in a `Vec`, as before: held in place, with
/// `fennec_abi::exact_noting` split and `query::holds_vector` inline, they
/// were 1.0 KB of it (`make size-report`).
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Default)]
pub struct Places {
    /// How many of `few` hold places; none where `more` holds them.
    n: usize,
    few: [usize; Places::FEW],
    /// Every place, once there are more than `FEW`.
    more: Vec<usize>,
}

#[cfg(target_arch = "wasm32")]
#[derive(Clone, Default)]
pub struct Places(Vec<usize>);

#[cfg(target_arch = "wasm32")]
impl Places {
    pub fn note(&mut self, i: usize) {
        if let Err(at) = self.0.binary_search(&i) {
            self.0.insert(at, i);
        }
    }

    pub fn retain(&mut self, keep: &dyn Fn(usize) -> bool) {
        self.0.retain(|&i| keep(i));
    }
}

#[cfg(target_arch = "wasm32")]
impl std::ops::Deref for Places {
    type Target = [usize];

    fn deref(&self) -> &[usize] {
        &self.0
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Places {
    pub const FEW: usize = 4;

    /// `i` among the places, ascending, once. Asked `contains` at each, a
    /// page of 1 000 documents' parameters was quadratic; a place mostly
    /// comes after the ones before it, and is pushed.
    pub fn note(&mut self, i: usize) {
        let Err(at) = self.binary_search(&i) else {
            return;
        };
        if self.more.is_empty() && self.n < Places::FEW {
            // Those past `at` a step on, none where it comes last: a loop,
            // where `copy_within` kept a range's panic in the module.
            let mut j = self.n;
            while j > at {
                self.few[j] = self.few[j - 1];
                j -= 1;
            }
            self.few[at] = i;
            self.n += 1;
            return;
        }
        if self.more.is_empty() {
            self.more.extend_from_slice(&self.few[..self.n]);
            self.n = 0;
        }
        self.more.insert(at, i);
    }

    /// The places `keep` keeps, in their order: one `retain` for every
    /// use, where each closure made a copy of its own, 185 bytes of the
    /// browser module each.
    pub fn retain(&mut self, keep: &dyn Fn(usize) -> bool) {
        if self.more.is_empty() {
            let mut n = 0;
            for j in 0..self.n {
                if keep(self.few[j]) {
                    self.few[n] = self.few[j];
                    n += 1;
                }
            }
            self.n = n;
            return;
        }
        self.more.retain(|&i| keep(i));
        // Back in place where they fit: `more` is empty exactly where they
        // are held there.
        if self.more.len() <= Places::FEW {
            self.n = 0;
            for &i in &self.more {
                self.few[self.n] = i;
                self.n += 1;
            }
            self.more = Vec::new();
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl std::ops::Deref for Places {
    type Target = [usize];

    fn deref(&self) -> &[usize] {
        match self.more.is_empty() {
            true => &self.few[..self.n],
            false => &self.more,
        }
    }
}

impl From<&[usize]> for Places {
    fn from(v: &[usize]) -> Places {
        let mut out = Places::default();
        v.iter().for_each(|&i| out.note(i));
        out
    }
}

impl PartialEq for Places {
    fn eq(&self, other: &Places) -> bool {
        **self == **other
    }
}

impl std::fmt::Debug for Places {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        (**self).fmt(f)
    }
}

impl Exactly {
    #[inline]
    pub fn is_needed(&self) -> bool {
        self.text || !self.params.is_empty()
    }

    /// `params` less those whose value among `values` -- the parameters as
    /// the quick read made them -- holds no vector, which is what reading
    /// it as written makes of it (a vector is the one value the two reads
    /// make otherwise, and one read as written is a list), and less those
    /// of `lists` holding no vector but of whole `f32`s short of 2^24: the
    /// numbers written, for the list of numbers given them. A vector handed
    /// over apart as `f32`s (`fennec_abi::with_vectors`) is the `f32`s of a
    /// number its sender may have rounded, and its caller takes it out of
    /// `lists` first. So a parameter the server read as written at once,
    /// as its statement's last request asked (`api::parse_query`), is not
    /// read again. `lists` is left as it was, for a caller to tell a list
    /// of numbers' place from another's.
    pub fn settle(&mut self, values: &[Value]) {
        let lists = &self.lists;
        kept(&mut self.params, &|i| match values.get(i) {
            Some(v) if lists.binary_search(&i).is_ok() => crate::query::holds_rounded(v),
            Some(v) => crate::query::holds_vector(v),
            None => false,
        });
    }

    /// `lists` less those `apart` names: a vector handed over apart, as
    /// `f32`s, is read again as written whatever it holds.
    pub fn apart(&mut self, apart: &dyn Fn(usize) -> bool) {
        kept(&mut self.lists, &|i| !apart(i));
    }

    /// `lists` among `params`, those given elsewhere too out of `lists`:
    /// such a parameter is read as written whatever it holds.
    fn finish(&mut self) {
        let always = &self.params;
        kept(&mut self.lists, &|i| always.binary_search(&i).is_err());
        for &i in self.lists.iter() {
            noted(&mut self.params, i);
        }
    }
}

/// `i` among the places `v` holds ascending, each once ([`Places::note`]).
/// Not sorted after: a sort of `usize`s was 2 KB of the browser module.
fn noted(v: &mut Places, i: usize) {
    v.note(i);
}

/// The places of `v` that `keep` keeps, in their order ([`Places::retain`]).
fn kept(v: &mut Places, keep: &dyn Fn(usize) -> bool) {
    v.retain(keep);
}

impl Database {
    /// The refusal of a statement that would hand a json field, or compare
    /// a path with, a vector where a list of numbers was written: read in
    /// the quick way it holds `f32`s, and a write would keep other numbers
    /// than those given and a comparison find none of the documents holding
    /// them -- a wrong answer believed right. A statement with no list of
    /// numbers, the one nearly every statement is, costs the walk of its
    /// literals. A caller in Rust reads its text with `fennec_ql::parse_for`
    /// and its parameters as JSON; the words name no API, as a server's
    /// answer carries them (`tests/stored.rs`).
    fn refuse_inexact(&self, stmt: &Statement, params: &[Value]) -> Result<()> {
        if !stmt.reads_vectors() && !params.iter().any(crate::query::holds_vector) {
            return Ok(());
        }
        let Some(mut need) = self.exactly_needs(stmt) else {
            return Ok(());
        };
        need.settle(params);
        let param = need
            .params
            .iter()
            .any(|&i| params.get(i).is_some_and(crate::query::holds_vector));
        match need.text || param {
            false => Ok(()),
            true => Err(Error::Query(
                "a json field, a point, a list of numbers or an `in $n` list keeps a list of \
                 numbers as written, and this one was handed over read into a vector's f32s: \
                 hand it over as written"
                    .into(),
            )),
        }
    }

    /// What of `stmt` a json field needs read as written ([`Exactly`]):
    /// every collection it reads by its own schema -- an inner `get`'s at
    /// any depth, each `lookup` level's. A collection it names that is not
    /// here asks nothing: the statement is refused for it when it runs.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn exactly(&self, stmt: &Statement) -> Exactly {
        self.exactly_needs(stmt).unwrap_or_default()
    }

    /// [`Self::exactly`] in the browser module, the walk's one body there:
    /// [`Self::exactly_needs`] asks it, with no answer at a look -- one,
    /// the walk's body moved into it and its answer made in place, was
    /// 0.3 KB of the module (`make size-report`).
    #[cfg(target_arch = "wasm32")]
    pub fn exactly(&self, stmt: &Statement) -> Exactly {
        let mut out = Exactly::default();
        #[cfg(feature = "statements")]
        if let Statement::Call(c) = stmt {
            self.call_exactly(c, &mut out);
            out.finish();
            return out;
        }
        let of = |name: &str| self.known(name);
        statement_needs(&of, of(stmt_collection(stmt)), stmt, &mut out);
        out.finish();
        out
    }

    /// [`Self::exactly`] where it needs something, `None` where nothing:
    /// inline, into its one caller in the module ([`Self::refuse_inexact`]).
    #[cfg(target_arch = "wasm32")]
    #[inline(always)]
    pub fn exactly_needs(&self, stmt: &Statement) -> Option<Exactly> {
        let out = self.exactly(stmt);
        out.is_needed().then_some(out)
    }

    /// [`Self::exactly`] where it needs something, `None` where nothing:
    /// at a look for a `put` of literals and parameters alone into a
    /// collection none of whose fields keeps a list of numbers
    /// ([`Collection::numbers`]) -- a vector's put, the write nearly every
    /// vector is handed to -- with no [`Exactly`] made, walked or dropped.
    /// A call asks twice, the library's ask (`fennec_abi::exact_noting`)
    /// and the engine's own ([`Self::refuse_inexact`]): made each time, its
    /// places held in place and its collection's fields asked, a native
    /// put of a 128-dim vector took 13 825 instructions of the library's
    /// own against main's 13 719, and this way 13 660
    /// (`tools/instr/trace.py`). Its collection is looked up once, the
    /// walk handed what it found, and the walk has this one body, as it
    /// had `exactly`'s: called from a second it went out of line, 40 to 80
    /// instructions a call more where a field keeps numbers.
    ///
    /// Out of line: `exactly` is its caller too.
    #[cfg(not(target_arch = "wasm32"))]
    #[inline(never)]
    pub fn exactly_needs(&self, stmt: &Statement) -> Option<Exactly> {
        let k = self.known(stmt_collection(stmt));
        // One way out, the answer made where it is returned: moved out of
        // a local, its 136 bytes were copied at each ask, some 20
        // instructions a call where a field keeps numbers.
        let mut out = None;
        if !asks_nothing(k, stmt) {
            let need = out.insert(Exactly::default());
            match stmt {
                #[cfg(feature = "statements")]
                Statement::Call(c) => self.call_exactly(c, need),
                _ => statement_needs(&|name| self.known(name), k, stmt, need),
            }
            need.finish();
            if !need.is_needed() {
                out = None;
            }
        }
        out
    }

    /// What the walk knows of the collection `name` ([`Known`]): its
    /// schema beside its [`Collection::numbers`], which a debug build holds
    /// to the fields at every look.
    fn known(&self, name: &str) -> Known<'_> {
        match self.collections.get(name) {
            Some(c) => {
                debug_assert_eq!(c.numbers, keeps_numbers(&c.schema), "`{name}`'s numbers");
                Known::Schema(&c.schema, c.numbers)
            }
            None => Known::Missing,
        }
    }
}

/// Whether `stmt`, over a collection known as `k`, needs nothing read as
/// written at a look: a `put` of literals and parameters alone into a
/// collection with no field keeping numbers, whose walk asks nothing of
/// either ([`statement_needs`]). Native: the browser module walks it.
#[cfg(not(target_arch = "wasm32"))]
fn asks_nothing(k: Known<'_>, stmt: &Statement) -> bool {
    let Statement::Put { docs, else_set, .. } = stmt else {
        return false;
    };
    let plain = |pairs: &Vec<(String, Expr)>| {
        (pairs.iter()).all(|(_, e)| matches!(e, Expr::Lit(_) | Expr::Param(_)))
    };
    matches!(k, Known::Schema(_, false))
        && docs.iter().all(plain)
        && else_set.as_ref().is_none_or(plain)
}

/// Whether a field of `schema` keeps a list of numbers as written
/// (`DataType::keeps_numbers`): what [`Collection::numbers`] holds.
fn keeps_numbers(schema: &Schema) -> bool {
    schema.fields.iter().any(|f| f.ty.keeps_numbers())
}

/// What [`exactly_for`]'s walk knows of a collection a statement reads.
#[derive(Clone, Copy)]
enum Known<'a> {
    /// Its schema, and whether a field of it keeps a list of numbers as
    /// written: a collection with none is asked of no comparison.
    Schema(&'a Schema, bool),
    /// Another collection than the one [`exactly_for`] was handed: every
    /// field is taken to keep numbers, so its lists are read as written --
    /// slower for a vector, never wrong.
    Unknown,
    /// None by that name: the statement is refused for it as it runs.
    Missing,
}

impl<'a> Known<'a> {
    fn of(schema: &'a Schema) -> Known<'a> {
        Known::Schema(schema, keeps_numbers(schema))
    }

    /// Whether `name` keeps a list of numbers as written ([`names_json`]).
    fn keeps(self, name: &str) -> bool {
        match self {
            Known::Schema(schema, true) => names_json(schema, name),
            Known::Unknown => true,
            _ => false,
        }
    }

    /// What `e`, given the field `name`, needs ([`given`]): nothing where
    /// the field keeps no list of numbers, and where it is a list of
    /// numbers alone, which takes a vector of whole `f32`s as the integers
    /// written (`DataType::holds_numbers`), only what holds another
    /// ([`given_list`]). One look among the fields, asked of every `put`
    /// handing a parameter. Out of line: inlined, the walk's closure over
    /// a `put`'s pairs grew past what `exactly` inlined, 100 instructions
    /// a call.
    #[inline(never)]
    fn give(self, name: &str, e: &Expr, out: &mut Exactly) {
        let list = match self {
            Known::Schema(schema, true) => {
                // A path's field: a byte loop, where `split_once` searched;
                // `get`, as `&name[..at]` kept a slice's panic, its
                // formatting of a `char` and the Unicode tables it reads,
                // 4.5 KB of the browser module.
                let at = name.bytes().position(|b| b == b'.');
                let field = at.and_then(|at| name.get(..at)).unwrap_or(name);
                let Some(f) = schema.field(field) else {
                    return;
                };
                if !f.ty.keeps_numbers() {
                    return;
                }
                field.len() == name.len() && f.ty.holds_numbers()
            }
            Known::Unknown => false,
            _ => return,
        };
        match list {
            true => given_list(e, out),
            false => given(e, out),
        }
    }

    /// Whether `e` is such a field.
    fn field(self, e: &Expr) -> bool {
        matches!(e, Expr::Field(n) if self.keeps(n))
    }

    /// Whether `field` is a point: `near` over it takes one.
    fn geo(self, field: &str) -> bool {
        match self {
            Known::Schema(schema, _) => schema.field(field).is_some_and(|f| f.ty == DataType::Geo),
            Known::Unknown => true,
            Known::Missing => false,
        }
    }
}

/// The collection a statement [`exactly_for`] looks at is of, or `""`.
fn stmt_collection(stmt: &Statement) -> &str {
    match stmt {
        Statement::Put { collection, .. }
        | Statement::Update { collection, .. }
        | Statement::Delete { collection, .. } => collection,
        Statement::Select(s) | Statement::Explain(s) => &s.collection,
        _ => "",
    }
}

/// What of `stmt`, a statement over a collection of `schema`, a json field
/// or a point needs read as written ([`Exactly`]): what a json or `geo`
/// field is given or compared with, a point or a box given to `distance`
/// or `within` anywhere, and the point of a `near` over a `geo` field. An
/// inner `get` or a `lookup` level over another collection, whose schema
/// it has not got, has every list of numbers in it read as written
/// ([`Known::Unknown`]): a REST `where=` and an MCP tool's filter, which
/// read the text alone, take it that way.
pub fn exactly_for(schema: &Schema, stmt: &Statement) -> Exactly {
    let mut out = Exactly::default();
    let of = |name: &str| match name == schema.name {
        true => Known::of(schema),
        false => Known::Unknown,
    };
    statement_needs(&of, of(stmt_collection(stmt)), stmt, &mut out);
    out.finish();
    out
}

/// [`exactly_for`]'s walk, each collection known through `of`, the
/// statement's own as `k` (`of(stmt_collection(stmt))`): a `get` looked its
/// collection up twice, here and in [`select_needs`].
fn statement_needs<'a>(
    of: &dyn Fn(&str) -> Known<'a>,
    k: Known<'a>,
    stmt: &Statement,
    out: &mut Exactly,
) {
    if matches!(k, Known::Missing) {
        return;
    }
    // The value given first: a key is looked up only for a list of numbers
    // or a parameter, so a `put` of 1 000 rows looks up the vector field's
    // name and none of the others.
    // A collection with no json field or point is asked nothing of its
    // values (`Known::Schema(_, false)`), checked once.
    let any = !matches!(k, Known::Schema(_, false));
    let mut pair = |(key, e): &(String, Expr)| {
        if any && (matches!(e, Expr::Param(_)) || e.reads_vectors()) {
            k.give(key, e, out);
        }
        // A literal or a parameter holds no call and no inner `get`: a
        // `put`'s values, nearly all of them one, are not walked. Walked,
        // and each asked whether it holds a vector before `any`, `exactly`
        // over a `put` of 1 000 128-dim rows took 10.3 us against the 3.2
        // of the walk before; this way 2.7 to 3.0 against its 3.5 to 3.7.
        if !matches!(e, Expr::Lit(_) | Expr::Param(_)) {
            expr_needs(of, k, e, out);
        }
    };
    match stmt {
        Statement::Put { docs, else_set, .. } => {
            docs.iter().flatten().for_each(&mut pair);
            else_set.iter().flatten().for_each(&mut pair);
        }
        Statement::Update {
            set, filter, pick, ..
        } => {
            set.iter().for_each(&mut pair);
            filter.iter().for_each(|f| expr_needs(of, k, f, out));
            sorts_need(of, k, pick.as_deref(), out);
        }
        Statement::Delete { filter, pick, .. } => {
            filter.iter().for_each(|f| expr_needs(of, k, f, out));
            sorts_need(of, k, pick.as_deref(), out);
        }
        Statement::Select(s) | Statement::Explain(s) => select_needs(of, k, s, out),
        _ => {}
    }
}

/// What a `set`'s or a `del`'s `order` expressions need: `order
/// distance(loc, [29.09, 41.09]) limit 1`.
fn sorts_need<'a>(
    of: &dyn Fn(&str) -> Known<'a>,
    k: Known<'a>,
    pick: Option<&Pick>,
    out: &mut Exactly,
) {
    for s in pick.iter().flat_map(|p| &p.order) {
        if let Some(e) = &s.expr {
            expr_needs(of, k, e, out);
        }
    }
}

/// What a `get` needs, by its collection's schema: every expression it
/// holds -- its filter, a disjunctive facet's, `having`, `group`, each item
/// of its list, each `order` key -- the point of a `near` over a point,
/// and each `lookup` level's filter by the level's own collection. An
/// inner `get` is walked where it is met, by its own.
fn select_needs<'a>(of: &dyn Fn(&str) -> Known<'a>, k: Known<'a>, s: &Select, out: &mut Exactly) {
    if matches!(k, Known::Missing) {
        return;
    }
    // Loops rather than a chain of the lists: each `Chain` was a copy of
    // its own in the browser module.
    let mut each = |e: &Expr| expr_needs(of, k, e, out);
    s.filter.iter().for_each(&mut each);
    s.having.iter().for_each(&mut each);
    s.group.iter().for_each(&mut each);
    for c in s.aggregate.iter().chain(&s.computed) {
        each(&c.expr);
    }
    for o in &s.order {
        o.expr.iter().for_each(&mut each);
    }
    for f in &s.facets {
        if let Some(Some(rest)) = &f.rest {
            each(rest);
        }
    }
    if let Some(n) = &s.near {
        if k.geo(&n.field) {
            given(&n.vector, out);
        }
    }
    let mut level = s.lookup.as_ref();
    while let Some(l) = level {
        let lk = of(&l.collection);
        if let (Some(f), false) = (&l.filter, matches!(lk, Known::Missing)) {
            expr_needs(of, lk, f, out);
        }
        level = l.next.as_deref();
    }
}

/// What an expression over a collection known as `k` needs, at every
/// depth: each argument of a `distance` or `within`, each value compared
/// with a json field or a point, or with a path into one -- under a `case`
/// or any call as much as in an `and` chain -- and each inner `get`, by its
/// own collection.
fn expr_needs<'a>(of: &dyn Fn(&str) -> Known<'a>, k: Known<'a>, e: &Expr, out: &mut Exactly) {
    match e {
        Expr::Call(name, args) if crate::geo::is_geo_call(name) => {
            args.iter().for_each(|a| given(a, out));
        }
        Expr::Cmp(_, a, b) | Expr::Has(a, b) => {
            if k.field(a) {
                given(b, out);
            }
            if k.field(b) {
                given(a, out);
            }
        }
        Expr::In(a, items) if k.field(a) => items.iter().for_each(|i| given(i, out)),
        Expr::InSelect(_, sel) => select_needs(of, of(&sel.collection), sel, out),
        // Whatever its field: a list of ids read into `f32`s finds
        // 16777217 as 16777216, another row.
        Expr::InParam(_, i) => given(&Expr::Param(*i), out),
        _ => {}
    }
    e.each_child(&mut |c| expr_needs(of, k, c, out));
}

/// Whether `name` is a json field of `schema` or a path into one, or a
/// point -- a field that keeps a list of numbers as written.
fn names_json(schema: &Schema, name: &str) -> bool {
    // A path's field is a json one, or the path is refused where it is read.
    let field = name.split_once('.').map_or(name, |(f, _)| f);
    schema.field(field).is_some_and(|f| f.ty.keeps_numbers())
}

/// What a value given a json field, or compared with one, needs: a
/// parameter by its place, once, or the text where a literal holds a list
/// of numbers.
fn given(e: &Expr, out: &mut Exactly) {
    match e {
        Expr::Param(i) => noted(&mut out.params, *i),
        e => out.text |= e.reads_vectors(),
    }
}

/// [`given`], for a list of numbers given `e` as its value: a literal
/// holding a vector but of whole `f32`s -- the integers written -- has the
/// text read again, and a parameter is named in `lists` for its value to
/// say ([`Exactly::settle`]). A comparison with such a field is no value
/// given it: a vector compares unequal to a list, so its literal is read
/// as written whatever it holds ([`expr_needs`]).
fn given_list(e: &Expr, out: &mut Exactly) {
    match e {
        Expr::Param(i) => noted(&mut out.lists, *i),
        Expr::Lit(v) => out.text |= crate::query::holds_rounded(v),
        e => out.text |= e.reads_vectors(),
    }
}

/// Sets `k` of `doc` to `v`: a field, coerced to its type, or a path into
/// a json field (`meta.lang: "en"`), the one key set inside it and the rest
/// kept, an object made where the path finds none.
/// A field of a document being put, `id` naming the document.
fn doc_field(schema: &Schema, doc: &mut Document, k: &str, v: Value) -> Result<()> {
    if k == "id" {
        doc.id = match v {
            Value::Int(i) if i > 0 => i as u64,
            _ => return Err(Error::Type("`id` must be a positive integer".into())),
        };
        return Ok(());
    }
    set_field(schema, doc, k, v)
}

/// A `put`'s documents, onto the end of `built`: each of its pairs' values
/// worked out and made its field's type, then each object its parameter
/// holds (`put <c> $n`). The same under the write lock and beside it
/// ([`Database::prepare`]).
fn build_docs(
    schema: &Schema,
    collection: &str,
    docs: &[Vec<(String, Expr)>],
    docs_param: Option<usize>,
    ctx: &EvalCtx,
    built: &mut Vec<Document>,
) -> Result<()> {
    for pairs in docs {
        #[cfg(target_arch = "wasm32")]
        room::room_for(collection)?;
        let mut doc = Document::default();
        for (k, e) in pairs {
            // A literal's or a parameter's value read where it is, as `eval`
            // reads it, without its call: a vector a vector field takes is
            // copied into the document with its test in the copy
            // (`held_member`), where `eval` cloned it and `coerce` read it
            // again. Natively: the browser module keeps the one way.
            #[cfg(not(target_arch = "wasm32"))]
            let given = match e {
                Expr::Lit(v) => Some(v),
                Expr::Param(i) => ctx.params.get(*i),
                _ => None,
            };
            #[cfg(not(target_arch = "wasm32"))]
            let v = match given {
                Some(v) => match held_member(schema, k, v) {
                    Some(held) => {
                        doc.set(k, held);
                        continue;
                    }
                    None => v.clone(),
                },
                None => {
                    call::once(e, ctx)?;
                    eval(e, &mut NoRow, ctx)?
                }
            };
            #[cfg(target_arch = "wasm32")]
            let v = eval(e, &mut NoRow, ctx)?;
            doc_field(schema, &mut doc, k, v)?;
        }
        built.push(doc_done(schema, doc)?);
    }
    if let Some(i) = docs_param {
        let given = documents_in(collection, i, ctx.params)?;
        #[cfg(target_arch = "wasm32")]
        room::exactly(built, given.len())?;
        #[cfg(not(target_arch = "wasm32"))]
        built.reserve(given.len());
        for members in given {
            #[cfg(target_arch = "wasm32")]
            room::room_for(collection)?;
            built.push(Database::document_of(schema, members)?);
        }
    }
    Ok(())
}

/// The value `set_field` makes of `v` for the field `k`, where `v` is a
/// vector a vector field of its length takes and each of its components is
/// one the field holds: copied, its components tested in the copy
/// (`value::held_copy`). A 768-dim vector's copy and test so are 425
/// instructions on aarch64, where the clone's `memmove` alone was 590, and
/// 978 on x86-64, where the test alone was 6 150
/// (docs/design/crates.md#limits, *What it costs*). `None` for any other --
/// another kind of value, a field of another type or length, `id` and a
/// path (no field is named either), a component the field does not hold --
/// which `set_field` makes, or refuses naming the element, as it makes
/// every value.
#[cfg(not(target_arch = "wasm32"))]
#[inline]
fn held_member(schema: &Schema, k: &str, v: &Value) -> Option<Value> {
    let Value::Vector(src) = v else {
        return None;
    };
    match schema.field(k)?.ty {
        DataType::Vector(dim, prec) if dim == src.len() => {
            crate::value::held_copy(src, prec).map(Value::Vector)
        }
        _ => None,
    }
}

/// A document being put with every field it was not given `null`, or
/// refused for a required one.
fn doc_done(schema: &Schema, mut doc: Document) -> Result<Document> {
    for f in &schema.fields {
        match doc.get(&f.name) {
            None | Some(Value::Null) if f.required => return Err(not_null(&f.name)),
            None => doc.set(&f.name, Value::Null),
            Some(_) => {}
        }
    }
    Ok(doc)
}

fn set_field(schema: &Schema, doc: &mut Document, k: &str, v: Value) -> Result<()> {
    // A field and a path into one meet one `coerce`: a site each, its
    // refusal named in both, was 147 bytes more of the browser module.
    let (f, v) = match schema.path_of(k)? {
        // Put in where it goes: the field's own value copied out and in for
        // each path, 20 000 of them in a `set` were nine seconds for a row.
        #[cfg(not(target_arch = "wasm32"))]
        Some((pos, keys)) if doc.get(&schema.fields[pos].name).is_some() => {
            return set_member(&schema.fields[pos].name, doc, keys, v);
        }
        Some((pos, keys)) => {
            let f = &schema.fields[pos];
            // Taken out of the document, which a refusal lets go of: copied,
            // an object set by path was in memory once more a pair, a third
            // of the time of a `set {m.a: m, m.b: m}`.
            let held = doc.fields.iter_mut().find(|(n, _)| *n == f.name);
            let mut whole = held.map_or(Value::Null, |(_, v)| std::mem::replace(v, Value::Null));
            whole.set_path(&f.name, keys, v)?;
            (f, whole)
        }
        None => {
            let f = schema.field(k).ok_or_else(|| {
                Error::NotFound(format!("field `{k}` in collection `{}`", schema.name))
            })?;
            (f, v)
        }
    };
    doc.set(&f.name, v.coerce(&f.ty).map_err(|e| in_field(&f.name, e))?);
    Ok(())
}

/// `v` at `keys` in `doc`'s json field `name`, which holds a value made
/// JSON's as it was written, so that only `v` is: refused in the words, and
/// after what refuses the path, as the whole was. The members moved to make
/// room for a new one are told a budget.
#[cfg(not(target_arch = "wasm32"))]
#[inline(never)]
fn set_member(name: &str, doc: &mut Document, keys: &str, v: Value) -> Result<()> {
    let (v, refused) = match v.into_json(keys.split('.').count()) {
        Ok(v) => (v, None),
        Err(e) => (Value::Null, Some(e)),
    };
    let mut moved = 0;
    if let Some((_, whole)) = doc.fields.iter_mut().find(|(k, _)| k == name) {
        whole.set_path_in(name, keys, v, &mut moved)?;
    }
    // Some 56 bytes each.
    #[cfg(feature = "statements")]
    if moved >= 64 {
        call::told(doc.id, moved / 2)?;
    }
    match refused {
        Some(e) => Err(in_field(name, e)),
        None => Ok(()),
    }
}

/// A value a field's type refused, the field named: of a document of
/// several fields, `expected int, found text` or an int's range left its
/// writer to find which, where the importer names a row's field
/// (`fennec_import::load`) and a call its argument. Out of line, on the
/// refusal alone: a value taken goes by as it did. Joined by `cat`, 132
/// bytes of the browser module, where a `format!` was 148. A list's
/// element is named after it, "field `xs`, element 2: ...".
#[cold]
#[inline(never)]
fn in_field(name: &str, e: Error) -> Error {
    match e {
        Error::Type(m) => {
            let by = match m.starts_with("element ") {
                true => "`, ",
                false => "`: ",
            };
            Error::Type(crate::declared::cat(&["field `", name, by, &m]))
        }
        e => e,
    }
}

/// Whether the row `id` of `c` is past its time: its `@ttl` field, at
/// `cut.0`, at or before `cut.1`. A row whose field is null lives, as a
/// read takes it.
fn expired(c: &Collection, id: DocId, cut: (usize, i64)) -> Result<bool> {
    Ok(matches!(c.store.read_field(id, cut.0)?, Some(Value::Timestamp(t)) if t <= cut.1))
}

/// One pair of a `set`, bound to its collection once a statement, as a
/// [`Filter`] is: the field it writes by its position, and its value as a
/// [`Calc`] -- a constant worked out once rather than a row, a field the
/// expression reads by its position in the document. What it cannot bind,
/// or a constant whose working out failed, it works out as `eval` does, so
/// every error comes where and as it came before: at the first row, and
/// never over no rows.
struct Assign<'q> {
    key: &'q str,
    /// The field's position, for a field rather than a path into one.
    at: Option<usize>,
    calc: Calc<'q>,
}

/// A `set` value's expression over the row as it was ([`Assign`]).
enum Calc<'q> {
    Value(Value),
    Field(usize),
    /// `new.f` in an upsert's `else set`: the document's `f`.
    New(&'q str),
    Arith(ArithOp, Box<Calc<'q>>, Box<Calc<'q>>),
    Eval(&'q Expr),
}

/// What `new.` names in an upsert's `else set`: the document put, where
/// the row's own fields are named bare -- `{n: n + new.n}`.
const NEW: &str = "new.";

impl<'q> Calc<'q> {
    fn bind(schema: &Schema, e: &'q Expr, ctx: &EvalCtx) -> Calc<'q> {
        Self::bound(schema, e, ctx, false)
    }

    /// The memory the statement gives it ([`Expr::given`]), an upsert's
    /// document among it where it may read that.
    #[inline(never)]
    fn given(&self, params: &[Value], new: Option<&Document>) -> usize {
        match self {
            Calc::Value(v) => v.held(SLOT),
            Calc::Field(_) => 0,
            Calc::New(f) => new.and_then(|d| d.get(f)).map_or(0, |v| v.held(SLOT)),
            Calc::Arith(_, a, b) => a.given(params, new) + b.given(params, new),
            Calc::Eval(e) => e.given(params) + new.map_or(0, |d| d.held(SLOT)),
        }
    }

    /// [`Calc::bind`] for an upsert's `else set`, where `new.f` is the
    /// document's field.
    fn bind_upsert(schema: &Schema, e: &'q Expr, ctx: &EvalCtx) -> Calc<'q> {
        Self::bound(schema, e, ctx, true)
    }

    fn bound(schema: &Schema, e: &'q Expr, ctx: &EvalCtx, upsert: bool) -> Calc<'q> {
        match e {
            // `strip_prefix`, not a slice: a slice that can panic brought a
            // `char`'s formatting and Unicode's tables into the browser
            // module (`make size-report WHY=slice_error_fail`).
            Expr::Field(name) if upsert && name.starts_with(NEW) => {
                match name
                    .strip_prefix(NEW)
                    .filter(|f| schema.field_pos(f).is_some())
                {
                    Some(f) => Calc::New(f),
                    None => Calc::Eval(e),
                }
            }
            Expr::Field(name) => match schema.field_pos(name) {
                Some(p) if name != "id" => Calc::Field(p),
                _ => Calc::Eval(e),
            },
            Expr::Arith(op, a, b) => Calc::Arith(
                *op,
                Box::new(Calc::bound(schema, a, ctx, upsert)),
                Box::new(Calc::bound(schema, b, ctx, upsert)),
            ),
            // Reading no field, the same on every row: `now()` is the one
            // time for the whole statement.
            _ => {
                let mut fields = Vec::new();
                e.referenced_fields(&mut fields);
                match fields.is_empty() {
                    true => match eval(e, &mut NoRow, ctx) {
                        Ok(v) => Calc::Value(v),
                        Err(_) => Calc::Eval(e),
                    },
                    false => Calc::Eval(e),
                }
            }
        }
    }

    fn value(
        &self,
        schema: &Schema,
        row: &Document,
        ctx: &EvalCtx,
        new: Option<&Document>,
    ) -> Result<Value> {
        Ok(match self {
            Calc::Value(v) => v.clone(),
            Calc::Field(p) => row.fields.get(*p).map_or(Value::Null, |(_, v)| v.clone()),
            Calc::New(f) => new.and_then(|d| d.get(f)).cloned().unwrap_or(Value::Null),
            Calc::Arith(op, a, b) => arith(
                *op,
                &a.value(schema, row, ctx, new)?,
                &b.value(schema, row, ctx, new)?,
            )?,
            Calc::Eval(e) => match new {
                Some(new) => eval(e, &mut Upserting(DocRow(row, schema), new), ctx)?,
                None => eval(e, &mut DocRow(row, schema), ctx)?,
            },
        })
    }
}

/// The row an upsert's `else set` reads, and the document put as `new.`.
struct Upserting<'a>(DocRow<'a>, &'a Document);

impl RowAccess for Upserting<'_> {
    fn id(&self) -> DocId {
        self.0.id()
    }
    fn field(&mut self, name: &str) -> Result<Value> {
        let Some(f) = name.strip_prefix(NEW) else {
            return self.0.field(name);
        };
        if f == "id" {
            return Ok(match self.1.id {
                0 => Value::Null,
                id => Value::Int(id as i64),
            });
        }
        // One of its fields, or a path into a json one: a name the
        // collection does not have is refused, not read as null.
        let schema = self.0 .1;
        if schema.path_of(f)?.is_none() && schema.field(f).is_none() {
            return Err(Error::NotFound(format!("field `{f}`, read as `{name}`")));
        }
        Ok(self.1.at(f).cloned().unwrap_or(Value::Null))
    }
    fn text_order(&self, name: &str) -> TextOrder {
        self.0.text_order(name.strip_prefix(NEW).unwrap_or(name))
    }
}

/// What working `set`'s values out over a row takes, in units ([`weigh`]).
fn set_units(set: &[(String, Expr)], params: &[Value]) -> usize {
    let mut by = weigh::Scale::new(params);
    set.iter().fold(0usize, |n, (_, e)| {
        n.saturating_add(weigh::COLUMN + by.weigh(e))
    })
}

/// `old` with a `set`'s pairs applied, every expression over the document
/// as it was -- and an upsert's over `new`, the document put.
fn updated(
    schema: &Schema,
    old: &Document,
    set: &[Assign],
    ctx: &EvalCtx,
    new: Option<&Document>,
) -> Result<Document> {
    let mut doc = old.clone();
    let mut made = 0;
    for a in set {
        // Checked before the value is worked out, over the document as it
        // was, as every other is.
        if a.at.is_none() && schema.path_of(a.key)?.is_none() {
            return Err(Error::NotFound(format!("field `{}`", a.key)));
        }
        let v = a.calc.value(schema, old, ctx, new)?;
        // What the row's own values are made into, held to what a statement
        // makes for a row ([`MAX_MADE`]): a literal, a parameter or a field
        // of an upsert's document is no longer than its request, nor is what
        // an expression makes of one.
        if v.is_long() && !matches!(a.calc, Calc::Value(_) | Calc::New(_)) {
            let held = v.held(SLOT);
            made += match held > MADE_FREE {
                true => held.saturating_sub(a.calc.given(ctx.params, new)),
                false => held,
            };
            if made > MAX_MADE {
                return Err(past_made(
                    "a `set` would write into a row out of its own values",
                ));
            }
        }
        match a.at {
            Some(p) => {
                let f = &schema.fields[p];
                if f.required && matches!(v, Value::Null) {
                    return Err(not_null(&f.name));
                }
                doc.fields[p].1 = v.coerce(&f.ty).map_err(|e| in_field(&f.name, e))?
            }
            None => set_field(schema, &mut doc, a.key, v)?,
        }
    }
    Ok(doc)
}

/// A new document no id is left for: its collection was given one of the
/// last an `id` holds, and the ids past it are read as negative numbers.
#[cold]
#[inline(never)]
fn no_id_left(collection: &str) -> Error {
    Error::Query(crate::declared::cat(&[
        "`",
        collection,
        "` has given out the last id there is, 9223372036854775807: a new document needs an \
         `id` of its own",
    ]))
}

/// A required field left out or given `null`: SQL's `not null`, which
/// `required` is -- the types `fennec types` writes, and the declared
/// schema's `.notNull()`, read it never null.
#[inline(never)]
fn not_null(name: &str) -> Error {
    Error::Type(format!(
        "field `{name}` is required: it holds a value, never null"
    ))
}

/// Asks each hook whether a `put` or a `set` may write `doc`
/// ([`crate::plugin::Hook::before_write`]), each handed it as the hooks
/// before it left it: its fields changed, never its id, which a hook
/// changing is refused. The write was remembered by that id before the
/// hooks ([`Block::remember`]), so that a block put back puts back what it
/// wrote: followed, a `put`'s frame went into the store under the hook's
/// id while the block put back the other -- that row read past the
/// store's mark, `Corrupt`, till the next open -- and a `set` put its row
/// into the indexes under the hook's id. One comparison a hook, natively
/// in its callers, where the loop was. The browser module registers no
/// hook -- `fennec-wasm` installs no plugin, and a page reaches none -- so
/// it asks no question no hook can make true: the check and its words were
/// 305 bytes of it, for a bug only a native embedder's hook could have.
#[cfg_attr(not(target_arch = "wasm32"), inline(always))]
fn ask_hooks(
    hooks: &[Arc<dyn crate::plugin::Hook>],
    schema: &Schema,
    op: WriteOp,
    doc: &mut Document,
) -> Result<()> {
    #[cfg(not(target_arch = "wasm32"))]
    let id = doc.id;
    for h in hooks {
        h.before_write(schema, op, doc)?;
        #[cfg(not(target_arch = "wasm32"))]
        if doc.id != id {
            return Err(id_changed(&**h, id, doc.id));
        }
    }
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
#[cold]
#[inline(never)]
fn id_changed(hook: &dyn crate::plugin::Hook, id: DocId, to: DocId) -> Error {
    Error::Plugin(format!(
        "hook `{}` changed a document's id from {id} to {to}: a hook may change its fields, \
         never its id",
        hook.name()
    ))
}

thread_local! {
    /// The steps an `explain` is recording on this thread, `None` outside
    /// one. A thread-local rather than a parameter: the steps are taken deep
    /// in paths every query shares, and threading a recorder through them
    /// would touch every signature on the way for a statement most queries
    /// never are. Outside an `explain` a step costs one check of this cell.
    static PLAN: std::cell::RefCell<Option<Vec<String>>> = const { std::cell::RefCell::new(None) };
    /// Whether an `in (get ...)` was refused past [`MAX_SUBQUERY_VALUES`]
    /// since [`Database::answered_top`] cleared it, which reads a SQL
    /// join's probe then. A flag rather than the refusal's words looked
    /// for: `str::contains` brought its two-way searcher and a slice's
    /// panic into the browser module, 9.6 KB of it and 3.6 KB brotli.
    static OVERFLOWED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Records a step of the plan while an `explain` runs; `step` is called only
/// then.
///
/// Only the test is inlined into the caller. With the whole of it generic
/// over the closure, each of the two dozen steps carried its own copy of the
/// thread-local access and the push, and `explain` cost the browser module
/// 16 KB.
#[inline(always)]
fn plan(step: impl FnOnce() -> String) {
    if planning() {
        push_step(step());
    }
}

#[inline(never)]
fn planning() -> bool {
    PLAN.with(|p| p.borrow().is_some())
}

#[inline(never)]
fn push_step(line: String) {
    PLAN.with(|p| {
        if let Some(steps) = p.borrow_mut().as_mut() {
            steps.push(line);
        }
    });
}

/// A ranking's rows, best first, with their scores, and the rows its filter
/// passes where it read them ([`Database::run_match`]).
type Ranked = (Vec<(DocId, f32)>, Option<Vec<DocId>>);

/// The ids of `ids` that `list` holds, both ascending: one walk of each,
/// side by side, the kept ones written over the front of `ids`.
fn kept_by(ids: &mut Vec<DocId>, list: &[DocId]) {
    let (mut at, mut kept) = (0, 0);
    for i in 0..ids.len() {
        let id = ids[i];
        while at < list.len() && list[at] < id {
            at += 1;
        }
        if at < list.len() && list[at] == id {
            ids[kept] = id;
            kept += 1;
        }
    }
    ids.truncate(kept);
}

/// The text index `m` searches and its query's text: the index or the
/// refusal naming the field, the text or the refusal naming what it is --
/// one place for a ranking and a filter, so both refuse alike.
///
/// A build without the text index holds none, so it refuses here, in line
/// with each caller: what follows the call in a ranking and a filter is
/// then no code of that module. Called, it was 0.5 KB of a module without
/// the indexes, and the ranking's and the filter's paths after it more.
#[cfg_attr(not(feature = "text"), inline(always))]
fn text_query<'c>(c: &'c Collection, m: &Match, ctx: &EvalCtx) -> Result<(&'c TextIndex, String)> {
    let ix = match cfg!(feature = "text") {
        true => c.text(&m.field)?,
        false => None,
    };
    let Some(ix) = ix else {
        return Err(no_text_index(c, &m.field));
    };
    call::once(&m.query, ctx)?;
    match eval(&m.query, &mut NoRow, ctx)? {
        Value::Text(t) => Ok((ix, t)),
        other => Err(Error::Type(format!(
            "`match` expects text, found {}",
            other.type_name()
        ))),
    }
}

/// `match` over a field with no text index: the feature a build was made
/// without, or the declaration the field lacks.
#[cold]
#[inline(never)]
fn no_text_index(c: &Collection, field: &str) -> Error {
    not_built_on(c, field, "full-text index", true).unwrap_or_else(|| {
        Error::Query(format!(
            "field `{field}` has no full-text index (declare it with @text)"
        ))
    })
}

/// `match`'s first `k`: a plain one down the path it always took, one
/// reading its words loosely (`fuzzy`, `prefix`) through their variants,
/// `charge` told the documents either reads off their lists
/// ([`TextIndex::search_charged`]).
fn search<F>(
    ix: &TextIndex,
    m: &Match,
    query: &str,
    k: usize,
    accept: F,
    within: Option<&[DocId]>,
    charge: crate::text::Charge,
) -> Result<Vec<(DocId, f32)>>
where
    F: Fn(DocId) -> bool,
{
    match m.fuzzy == 0 && !m.prefix {
        true => ix.search_charged(query, k, accept, within, charge),
        false => ix.search_loose(query, k, accept, within, m.loose(), charge),
    }
}

/// [`search`], a budget's `work` told what reading the query takes: where it
/// is told more than that, by a copy of its own ([`TextIndex::told`]),
/// asked here, so that `search`, the walk of a loose `match` in it, is the
/// machine code it was.
#[inline(always)]
#[allow(clippy::too_many_arguments)]
fn ranked<F>(
    ix: &TextIndex,
    m: &Match,
    query: &str,
    k: usize,
    accept: F,
    within: Option<&[DocId]>,
    charge: crate::text::Charge,
    work: crate::text::Work,
) -> Result<Vec<(DocId, f32)>>
where
    F: Fn(DocId) -> bool,
{
    #[cfg(feature = "statements")]
    if work.is_some() {
        if ix.is_told(query, m.loose(), within) {
            return ix.told(query, k, accept, within, m.loose(), charge, work);
        }
        ix.reading(query, work)?;
    }
    #[cfg(not(feature = "statements"))]
    let _ = work;
    search(ix, m, query, k, accept, within, charge)
}

/// How `explain` says a `match` reads its words, as the clause wrote it.
fn loosely(m: &Match) -> &'static str {
    match (m.fuzzy, m.prefix) {
        (0, false) => "",
        (0, true) => ", prefix",
        (1, false) => ", fuzzy 1",
        (1, true) => ", fuzzy 1, prefix",
        (_, false) => ", fuzzy",
        (_, true) => ", fuzzy, prefix",
    }
}

/// How many rows a ranked clause has to produce: `limit + offset`, or the
/// ceiling when there is no limit. A request past the ceiling is refused
/// before anything is scanned -- erroring beats handing back a truncated
/// ranking.
fn ranked_rows(sel: &Select, params: &[Value], clause: &str, ceiling: usize) -> Result<usize> {
    let offset = sel.offset.at(params);
    let bound = sel.limit.map(|l| l.at(params).saturating_add(offset));
    if bound.unwrap_or(offset) > ceiling {
        return Err(Error::Query(format!(
            "`{clause}` returns at most {ceiling} rows, {} were requested (limit + offset)",
            bound.unwrap_or(offset)
        )));
    }
    Ok(bound.unwrap_or(ceiling).max(1))
}

/// The most rows `near` over a point measures, every one, when an index
/// names them for its filter, rather than walk the point index: a few
/// thousand distances are a fraction of a millisecond.
#[cfg(all(feature = "sorted", feature = "geo"))]
const GEO_SET: usize = 4096;

/// The `want` of `ids` -- ascending -- nearest `from`, in the order of
/// `(distance, id)`, each with its distance in metres: what `near` over a
/// point answers wherever no walk of its index does. Put in order by
/// `order_rows`, which an `order` over documents and groups shares, each
/// distance a key and a tie left in the order the ids came: a sort of its
/// own for the pairs was 1.2 KB of the browser module.
fn nearest_of(
    store: &Store,
    pos: usize,
    from: (f64, f64),
    ids: &[DocId],
    want: usize,
) -> Result<Vec<(DocId, f32)>> {
    // A page of a few: the nearest held in order as the rows come, a row
    // whose latitude alone puts it past the last of them passed over with
    // no trigonometry (`geo::past`), and a row as near as the last after it
    // in the order, its id higher. Over a million rows the ten nearest took
    // 147 ms put in order by `order_rows`.
    if want <= 64 {
        let mut kept: Vec<(f64, DocId)> = Vec::with_capacity(want + 1);
        for &id in ids {
            let Some(p) = store.read_point(id, pos)? else {
                continue;
            };
            let last = kept.last().map(|k| k.0).filter(|_| kept.len() == want);
            if last.is_some_and(|r| crate::geo::past(p, from, r).is_some()) {
                continue;
            }
            let d = crate::geo::distance(p, from);
            if last.is_some_and(|r| d >= r) {
                continue;
            }
            let at = kept.partition_point(|k| k.0 <= d);
            kept.insert(at, (d, id));
            kept.truncate(want);
        }
        return Ok(kept.into_iter().map(|(d, id)| (id, d as f32)).collect());
    }
    let (mut keys, mut held) = (Vec::with_capacity(ids.len()), Vec::with_capacity(ids.len()));
    for &id in ids {
        if let Some(p) = store.read_point(id, pos)? {
            keys.push(Value::Float(crate::geo::distance(p, from)));
            held.push(id);
        }
    }
    let by: [OrderKey; 1] = [(None, true, TextOrder::BYTES, None)];
    let mut out = Vec::with_capacity(want.min(held.len()));
    for i in order_rows(&keys, 1, held.len(), &by, want, true) {
        if let Value::Float(d) = keys[i] {
            out.push((held[i], d as f32));
        }
    }
    Ok(out)
}

/// Each value a range facet's field holds over `ids` -- every row when
/// `all` -- handed with the row's place: a scalar's value, a list's one by
/// one, none for a row without the field.
fn each_value(
    c: &Collection,
    (pos, keys): (usize, Option<&str>),
    ids: &[DocId],
    all: bool,
    f: &mut dyn FnMut(usize, &Value),
) -> Result<()> {
    let every;
    let ids = match all {
        true => {
            every = c.store.ids();
            &every
        }
        false => ids,
    };
    let mut slot = vec![Value::Null];
    let place = [c.schema.place(pos)];
    for (row, &id) in ids.iter().enumerate() {
        let found = match keys {
            None => c.store.read_fields(id, &place, &mut slot)?,
            Some(k) => c.store.read_paths(id, &[(pos, k)], &mut slot)?,
        };
        let values = match (&slot[0], found) {
            (_, false) => &[],
            (Value::List(items), true) => items.as_slice(),
            (_, true) => std::slice::from_ref(&slot[0]),
        };
        for v in values {
            f(row, v);
        }
    }
    Ok(())
}

/// A ranking as the rows carry it. One conversion for `match`, `near` and
/// `fuse`: a closure each was a copy each in the browser module.
fn with_scores(hits: Vec<(DocId, f32)>) -> Vec<(DocId, Option<f32>)> {
    hits.into_iter().map(|(id, s)| (id, Some(s))).collect()
}

/// The `k` of `ids` nearest `q` by the documents' own vectors, read out of
/// the store, that `keep` passes: nearest first, ties to the lower id so the
/// answer is stable. How `match ... rerank` orders the text index's
/// candidates, and `near` the candidates a quantized index found.
///
/// Each id comes with the nearest its vector can lie (`VectorIndex::floor`),
/// and one that cannot come nearer than the `k` held already is neither
/// tested nor read; how many were read is the second half of the answer.
fn order_exactly(
    store: &Store,
    pos: usize,
    metric: Metric,
    q: &[f32],
    ids: &mut dyn Iterator<Item = (DocId, f32)>,
    k: usize,
    keep: &mut dyn FnMut(DocId) -> Result<bool>,
) -> Result<(Vec<(DocId, f32)>, usize)> {
    let q = match metric {
        Metric::Cosine => normalized(q),
        _ => q.to_vec(),
    };
    // Distances held negated, so the engine's one sort puts the nearest
    // first, and cut back to the `k` nearest whenever there are twice as
    // many: `worst` is then what a candidate has to beat, and a scan of
    // every row holds 2k of them rather than all.
    let mut out: Vec<(DocId, f32)> = Vec::new();
    let mut worst = f32::INFINITY;
    let mut read = 0;
    let mut buf: Vec<f32> = Vec::with_capacity(q.len());
    for (id, floor) in ids {
        if floor > worst || !keep(id)? {
            continue;
        }
        read += 1;
        // A document without a vector cannot be ordered.
        if !store.read_vector_into(id, pos, &mut buf)? || buf.len() != q.len() {
            continue;
        }
        // The store holds vectors as they were written; the HNSW arena is
        // what normalises on insert, and it is not in play here. With the
        // query already unit length, cosine only needs the candidate's own
        // norm -- computing it beside the dot product costs one pass and
        // saves a `Vec` per candidate, which at a thousand candidates a
        // query is the difference between an allocation-free scan and a
        // thousand allocations.
        let d = match metric {
            Metric::Cosine => {
                // A normal sum of squares -- every vector an embedding
                // holds -- is the one test a row, standing for the zero
                // test, as its root is no zero; the rest is out of line
                // (`cosine_off`). Inline, the two tests and the rescale
                // had cost 6 instructions a row natively and 39 operators
                // in the browser module, up to 1.9% of an exact `near`
                // over codes; this is 2 natively and none in the module.
                let sq = dot(&buf, &buf);
                match normal_sum(sq) {
                    true => 1.0 - dot(&q, &buf) / sq.sqrt(),
                    false => cosine_off(&q, &mut buf, sq),
                }
            }
            _ => distance(metric, &q, &buf),
        };
        out.push((id, -d));
        if out.len() == k || out.len() == 2 * k {
            out.sort_by(best_first);
            out.truncate(k);
            worst = -out[k - 1].1;
        }
    }
    out.sort_by(best_first);
    out.truncate(k);
    for h in &mut out {
        h.1 = score_from_distance(metric, -h.1);
    }
    Ok((out, read))
}

/// [`order_exactly`]'s cosine distance from the unit `q` to `buf`, whose
/// squares sum to `sq`, no normal `f32`. A vector whose sum is past an
/// `f32`, or below a normal one, is measured scaled by a power of two
/// (`vector::rescale`): its norm had been infinite, and the row put at
/// distance 1 whatever its direction. A zero vector is at 1.
#[cold]
#[inline(never)]
fn cosine_off(q: &[f32], buf: &mut [f32], mut sq: f32) -> f32 {
    if let Some(p) = rescale(buf, sq) {
        buf.iter_mut().for_each(|x| *x *= p);
        sq = dot(buf, buf);
    }
    let n = sq.sqrt();
    if n == 0.0 {
        1.0
    } else {
        1.0 - dot(q, buf) / n
    }
}

/// What `near` searches: a vector index, and when the index holds codes
/// rather than vectors (`quant=`) the store the field's vectors are in. The
/// codes find the candidates, the beam's worth of them, and the documents'
/// own vectors put those in order -- so a search over codes answers in exact
/// distances, and an exact search reads every vector it ranks.
struct Space<'a> {
    ix: &'a VectorIndex,
    /// The store and the field's position, over codes.
    exact: Option<(&'a Store, usize)>,
}

impl<'a> Space<'a> {
    fn new(c: &'a Collection, ix: &'a VectorIndex, field: &str) -> Space<'a> {
        let exact = match ix.quantized() {
            true => c.schema.field_pos(field).map(|p| (&c.store, p)),
            false => None,
        };
        Space { ix, exact }
    }

    /// The `k` nearest the walk finds that `keep` passes, over a beam `ef`
    /// wide: the beam's candidates tested in order (`order`). One call to
    /// the index either way: a second one in the other branch doubled its
    /// inlined body in the browser module.
    fn search(
        &self,
        q: &[f32],
        k: usize,
        ef: Option<usize>,
        keep: &mut dyn FnMut(DocId) -> Result<bool>,
    ) -> Result<Vec<(DocId, f32)>> {
        let n = ef.unwrap_or(self.ix.spec.ef_search).max(k);
        let found = self.ix.search(q, n, ef, |_| true);
        self.order(q, found, k, keep)
    }

    /// [`VectorIndex::search_ids`]: every row of `ids` measured, and over
    /// codes the beam's worth of the nearest put in order as a walk's are.
    /// Read whole, a filtered set under the budget of `ef x m0` was up to
    /// 12 800 vectors a query at the beam bit codes take, 39 MB of them at
    /// 768 dimensions; a set of 3 000 rows read 12 over int8 codes and 100
    /// over bit codes at a beam of 100, and answered the same ten.
    fn search_ids(
        &self,
        q: &[f32],
        k: usize,
        ef: Option<usize>,
        ids: &[DocId],
    ) -> Result<Vec<(DocId, f32)>> {
        let n = match self.exact {
            None => k,
            Some(_) => ef.unwrap_or(self.ix.spec.ef_search).max(k),
        };
        let found = self.ix.search_ids(q, n, ids);
        self.order(q, found, k, &mut |_| Ok(true))
    }

    /// The first `k` of `found`, the index's candidates nearest first, that
    /// `keep` passes. Over codes that order is an estimate: the candidates
    /// are put in the order of the documents' own vectors, read nearest
    /// estimate first and only while one can still make the `k` -- an int8
    /// code knows how far off it can be (`VectorIndex::floor`), a bit code
    /// does not and every candidate is read. Reading every one was a third
    /// of an int8 query over a million vectors; at 100 000 x 768 a page of
    /// ten reads 16.8 of a beam of 100, and of 400, with the same answer.
    fn order(
        &self,
        q: &[f32],
        found: Vec<(DocId, f32)>,
        k: usize,
        keep: &mut dyn FnMut(DocId) -> Result<bool>,
    ) -> Result<Vec<(DocId, f32)>> {
        let ix = self.ix;
        let Some((store, pos)) = self.exact else {
            let mut hits = Vec::with_capacity(k);
            for (id, score) in found {
                if hits.len() == k {
                    break;
                }
                if keep(id)? {
                    hits.push((id, score));
                }
            }
            return Ok(hits);
        };
        let n = found.len();
        // The query as the codes measured it: unit length under cosine.
        let reach = match ix.spec.metric {
            Metric::Cosine => 1.0,
            _ => norm(q),
        };
        let (hits, read) = order_exactly(
            store,
            pos,
            ix.spec.metric,
            q,
            &mut found
                .into_iter()
                .map(|(id, score)| (id, ix.floor(id, score, reach))),
            k,
            keep,
        )?;
        plan(|| {
            format!("near: {read} of the {n} candidates of the codes read from the store, in exact order")
        });
        Ok(hits)
    }

    /// [`VectorIndex::search_exact`], exactly over codes as well: every
    /// vector read.
    fn search_exact(
        &self,
        q: &[f32],
        k: usize,
        accept: &dyn Fn(DocId) -> bool,
    ) -> Result<Vec<(DocId, f32)>> {
        match self.exact {
            None => Ok(self.ix.search_exact(q, k, accept)),
            Some((store, pos)) => {
                let mut ids = store
                    .ids()
                    .into_iter()
                    .filter(|id| accept(*id))
                    .map(|id| (id, f32::NEG_INFINITY));
                let metric = self.ix.spec.metric;
                Ok(order_exactly(store, pos, metric, q, &mut ids, k, &mut |_| Ok(true))?.0)
            }
        }
    }
}

/// The ANN's beam as `explain` states it: the `ef` in force, and the page
/// when that is wider, since the walk keeps at least as many candidates as
/// it has to return.
fn beam(ix: &VectorIndex, ef: Option<usize>, want: usize) -> String {
    let ef = ef.unwrap_or(ix.spec.ef_search);
    if want > ef {
        format!("ef {ef}, widened to the {want} rows asked for")
    } else {
        format!("ef {ef}")
    }
}

/// What an unfiltered ANN answer of `found` rows still needs.
enum Short {
    Whole,
    /// Walked again with this `ef`.
    Wider(usize),
    Exact,
}

/// Every rewrite or deletion of a document with a vector leaves a tombstone
/// in the graph until a compact, and the walk passes through them: a beam
/// of `ef` around many of them held fewer live nodes than the page, and a
/// `limit 10` answered 4 rows. No more than every tombstone can be in the
/// beam, so one wider by their number holds `ef` live nodes -- unless
/// walking that wide costs more than reading every vector: a step measures
/// about `2m` neighbours, so past `live / 2m` steps the exact search is
/// cheaper, and it is also the answer when the wider beam comes up short.
fn past_tombstones(
    ix: &VectorIndex,
    near: &Near,
    want: usize,
    found: usize,
    widened: bool,
) -> Short {
    let live = ix.len();
    if found >= want.min(live) {
        return Short::Whole;
    }
    let dead = ix.dead();
    let ef = wider(near.ef.unwrap_or(ix.spec.ef_search), want, dead);
    if !widened && dead > 0 && ef.saturating_mul(2 * ix.spec.m) < live {
        plan(|| {
            format!(
                "near: the ANN came up short past {dead} tombstones, the beam widened to ef {ef}"
            )
        });
        return Short::Wider(ef);
    }
    plan(|| {
        format!("near: the ANN came up short past {dead} tombstones, every vector searched exactly")
    });
    Short::Exact
}

/// Whether `ch`, a primary's alter, leaves the dropped places the copy's
/// `before` holds where they are, adding one for a drop alone. A compact
/// of 0.2.0 or before took them out of the documents of the database it
/// ran on, which no record says: the copy tells at the primary's next
/// write of the collection ([`Schema::read_written`]) or, before any, at
/// its next alter here (a `create index`'s schema, whole, is held to the
/// copy's layout as well). Where no field followed a place taken out, it
/// was last in every document, which a write leaves out: the writes agree
/// and read alike, and the next alter alone tells.
fn keeps_places(before: &Schema, ch: &FieldChange) -> bool {
    let (was, now) = (&before.dropped, &ch.schema.dropped);
    match ch.op {
        FIELD_DROP => now.len() == was.len() + 1 && was.iter().all(|d| now.contains(d)),
        _ => now == was,
    }
}

/// The refusal of a field added to a collection holding
/// [`crate::schema::MAX_PLACES`] places, and the way out where there is
/// one: made again, a collection is rid of its dropped places, and holds
/// its fields still -- a collection 0.2.0 made past the bound, which had
/// none, has no way out but fewer fields. One message, its way out a
/// `&str`: a second message was 195 bytes of the browser module.
#[cold]
#[inline(never)]
fn places_full(collection: &str, schema: &Schema) -> Error {
    let way = match schema.fields.len() < crate::schema::MAX_PLACES {
        true => {
            "make the collection again (create another and copy the rows into it) to be rid \
             of the dropped places"
        }
        false => {
            "its fields alone fill the places a collection holds, and making it again keeps them"
        }
    };
    Error::Query(format!(
        "`{collection}` holds {} places -- its {} fields and the {} its dropped fields left, \
         which its documents keep -- and takes no field more: {way}",
        schema.width(),
        schema.fields.len(),
        schema.dropped.len()
    ))
}

/// The fields an alter of `collection` leaves, checked as `Schema::new`
/// checks a `create`'s but for their count: one copy for `add` and
/// `rename`. An add is held to the bound before (`places_full`), and a
/// rename adds no place, so it is taken on a collection past the bound --
/// one 0.2.0 made, which had none, and which an open reads as it is. Every
/// field the collection held was read within the language's ranges
/// (`Schema::decode`), so a refusal is of the field the alter changes.
#[inline(never)]
fn altered(
    collection: &str,
    fields: Vec<crate::schema::Field>,
) -> Result<Vec<crate::schema::Field>> {
    Schema::checked(collection.to_string(), fields, false).map(|s| s.fields)
}

/// The beam [`past_tombstones`] widens to: `ef`, at least the page, and
/// one more node for each tombstone it may pass. Saturating: `ef` may be
/// `u32::MAX`, all a wasm32 `usize` holds, where adding the tombstones
/// wrapped to a beam of a few.
#[inline]
fn wider(ef: usize, want: usize, dead: usize) -> usize {
    ef.max(want).saturating_add(dead)
}

/// The columns a stream's changes of `c` answer, each a field it holds.
fn changed_columns(c: &Collection, project: Option<&[String]>) -> Result<Vec<String>> {
    let columns = projection_columns(&c.schema, &project.map(|p| p.to_vec()));
    for col in &columns {
        if col != "id" {
            source_or_err(&c.schema, col, "")?;
        }
    }
    Ok(columns)
}

/// The changes of the rows `ids` of `c`, at `seq`: a row gone, or failing
/// `test`, a deletion -- for the subscriber it is gone -- and the rest read
/// as `columns` name them. One copy for both tests, through `dyn`: a look
/// tests the row or two a write made.
fn changed_rows(
    c: &Collection,
    ids: Vec<DocId>,
    seq: u64,
    columns: Vec<String>,
    test: &mut dyn FnMut(DocId) -> Result<bool>,
) -> Result<Changes> {
    let mut rows = Vec::new();
    let mut dels = Vec::new();
    let mut schema_changed = false;
    for id in ids {
        if id == SCHEMA_MARK {
            schema_changed = true;
            continue;
        }
        if !c.store.contains(id) || !test(id)? {
            dels.push(id);
            continue;
        }
        let mut values = Vec::with_capacity(columns.len());
        for col in &columns {
            if col == "id" {
                values.push(Value::Int(id as i64));
            } else {
                let at = source_or_err(&c.schema, col, "")?;
                values.push(read_source(&c.store, id, at)?);
            }
        }
        rows.push(Row {
            id,
            values,
            score: None,
        });
    }
    Ok(Changes::Batch(ChangeBatch {
        seq,
        puts: ResultSet {
            columns,
            rows,
            nested: None,
            facets: Vec::new(),
        },
        dels,
        schema_changed,
    }))
}

/// A filter bound to the collection it tests rows of, once a query: each
/// field it compares with a value by position, and the value worked out.
/// A row is then decoded once for every field the filter reads
/// (`Store::read_fields`), and tested without looking the field up by
/// name or cloning the value, row after row. What it cannot bind -- a field
/// it does not know, a parameter not given, a call, two fields compared --
/// it evaluates as `eval` does, so every error comes where and as it came
/// before: at the first row tested, and never over no rows.
struct Filter<'q> {
    c: &'q Collection,
    root: Test<'q>,
    /// The places in a document of the fields the filter reads, ascending
    /// (`Schema::place`), and for each field position where its value lands
    /// among them.
    positions: Vec<usize>,
    index_of: Vec<usize>,
    /// The places of [`Self::positions`] where a dropped place comes
    /// before one of them, and `positions` left empty: read out of line
    /// with the paths (`Store::read_fields_passing`), a dropped place's
    /// `null` passed by its byte. Read in line, each dropped place a row
    /// passed was a call into the skip, 44 instructions of a 440-instruction
    /// row of a scan by one field past one; a test in line telling the two
    /// apart would be paid by every row of every other collection. Always
    /// empty in the browser module, which holds one copy of the reader.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    passing: Vec<usize>,
    /// Where the paths' values begin in `vals`: past the fields'.
    paths_at: usize,
    /// Whether a row is read out of line too: paths, or `passing`.
    out_of_line: bool,
    /// Whether a budget holds it, which is told what its paths' walks take.
    #[cfg(feature = "statements")]
    told: bool,
    /// The bytes of a text from which on it is told how long the text is
    /// ([`weigh::telling`]): none, where none holds it.
    #[cfg(feature = "statements")]
    telling: usize,
    /// The paths into json fields the filter reads, each its field's
    /// position and the keys past it: read a row after the fields, each
    /// its value off the bytes, into `vals` past theirs.
    paths: Vec<(usize, &'q str)>,
    /// A row's values: its fields', then its paths'.
    vals: std::cell::RefCell<Vec<Value>>,
    /// A row's value encoded, for a [`Test::InSet`] to look up.
    key: std::cell::RefCell<Vec<u8>>,
    /// A `nocase` field's text of a row, folded, for a [`Folded`] test that
    /// needs it whole: written over row after row, so nothing is allocated
    /// once it has grown.
    scratch: std::cell::RefCell<String>,
}

/// How long an `in` list is before a row is looked up in it rather than
/// compared with each value. An `in (get ...)` hands one of up to 100 000:
/// the 2 000 codes one handed a scan of 200 000 rows by an unindexed field
/// took 2 302 ms compared a value at a time, and take 16 looked up. Over
/// those rows 4 ints took 9.2 ms compared and 13.2 looked up, 8 took 11.6
/// and 11.1, 64 took 56.4 and 11.5; text pays sooner, 4 of it 20.2 against
/// 14.9.
const IN_SET_AT: usize = 8;

/// `v`, written beside the field `slot` reads -- a literal, a parameter,
/// an item of an `in` list -- read in place as the field's type reads it,
/// once a query: a text beside a `timestamp` field, or in a list beside a
/// `[timestamp]` one, as the time it names (`query::read_time`), as the
/// comparison would read it at every row (`Value::cmp_read`), and the
/// field's `@hash`, `@sorted` and every index over several fields read it
/// (`Value::key_as`, `SortedIndex::bound`, `CompositeIndex::literal`). A
/// text naming no time stays one, above every time, as those indexes rank
/// it (`SortedIndex::by_kind`). Read at every row, `t > $1` with a text
/// over 100 000 times took 3.8 times the instructions.
///
/// A list of numbers from 0 to 255 beside a `bytes` field -- as a list or
/// as a vector's `f32`s, by where it stood -- is the bytes it writes, as
/// the write path and the field's `@hash` read it (`Value::key_as`) and as
/// JSON writes bytes out: compared by kind, `b = [104, 105]` found the row
/// through the bucket and not in the scan, and with a term beside it,
/// tested without the bucket's equality (`Filter::without`), found it
/// through the bucket where the browser module and the scan did not. A
/// comparison reads it so wherever it meets bytes (`Value::cmp_read`), a
/// stream's `eval` and a `case` too; read here, a row's bytes meet bytes
/// and no list is read again at each.
fn as_field(c: &Collection, slot: Slot, v: &mut Value) {
    let Slot::At(p) = slot else { return };
    match (&c.schema.fields[p].ty, v) {
        (DataType::Timestamp, v) => crate::query::read_time(v),
        (DataType::List(t), Value::List(items)) if **t == DataType::Timestamp => {
            items.iter_mut().for_each(crate::query::read_time)
        }
        // `has`'s one item.
        (DataType::List(t), v) if **t == DataType::Timestamp => crate::query::read_time(v),
        (ty @ DataType::Bytes, v) if matches!(v, Value::List(_) | Value::Vector(_)) => {
            if let Some(b) = v.clone().key_as(ty) {
                *v = b;
            }
        }
        _ => {}
    }
}

/// Whether [`as_field`] reads a value written beside the field `slot`
/// reads: one holding times, alone or in a list, or bytes.
fn reads_written(c: &Collection, slot: Slot) -> bool {
    let Slot::At(p) = slot else { return false };
    match &c.schema.fields[p].ty {
        DataType::List(t) => **t == DataType::Timestamp,
        t => matches!(t, DataType::Timestamp | DataType::Bytes),
    }
}

/// Whether a set holds the values of an `in` over `slot` ([`in_set`]).
fn settable(c: &Collection, slot: Slot, values: &[Value]) -> bool {
    let ty = match slot {
        Slot::Id => &DataType::Int,
        Slot::At(p) => &c.schema.fields[p].ty,
        Slot::Path(_) => return false,
    };
    values.iter().all(|v| {
        matches!(
            (ty, v),
            (DataType::Int, Value::Int(_))
                | (DataType::Text, Value::Text(_))
                | (DataType::Timestamp, Value::Timestamp(_))
                | (DataType::Bool, Value::Bool(_))
        )
    })
}

/// Whether `v` is one of `values`, compared one at a time as a scan with no
/// budget compares them, those it was compared with charged.
#[cfg(feature = "statements")]
#[inline(never)]
fn singly(id: DocId, v: &Value, fold: Option<CaseFold>, values: &[Value]) -> Result<bool> {
    let at = values.iter().position(|w| match (fold, v, w) {
        (Some(f), Value::Text(x), Value::Text(y)) => {
            crate::case::cmp_to_folded(x, y, f) == Ordering::Equal
        }
        _ => w.cmp_read(v) == Ordering::Equal,
    });
    call::compared(id, at.map_or(values.len(), |i| i + 1))?;
    Ok(at.is_some())
}

/// The values of an `in` over `slot` as the keys a hash index files them
/// under, when the list is long and a key's bytes say what `cmp_value`
/// says: every value of the type the field holds -- an int, a text, a
/// timestamp or a boolean, which a typed field's every row holds or
/// `null` -- so equal keys are equal values and no others are. A float
/// (`-0.0` is `0.0`, a `NaN` of any bits every other), a text naming no
/// time in a time field's list -- every other read as a time there
/// ([`as_field`]) -- a json field or a path is compared a value at a time,
/// as before.
fn in_set(c: &Collection, slot: Slot, values: &[Value]) -> Option<HashIndex> {
    if !settable(c, slot, values) {
        return None;
    }
    let mut set = HashIndex::default();
    for v in values {
        let mut key = Vec::new();
        crate::codec::encode_value(&mut key, v);
        set.add(key, 0);
    }
    Some(set)
}

/// The paths into json fields an expression names -- each its field's
/// position and the keys past it -- once each, in the order they are met.
#[derive(Default)]
struct Paths<'q> {
    list: Vec<(usize, &'q str)>,
    /// Where each is, once they are more than a few: looked for among all of
    /// them, a hundred thousand took 11 s to bind for one row. The browser
    /// module, whose statements are its page's, looks.
    #[cfg(not(target_arch = "wasm32"))]
    placed: Option<crate::maps::Map<(usize, &'q str), usize>>,
}

impl<'q> Paths<'q> {
    /// Where `p` is, if it is named.
    fn of(&self, p: (usize, &str)) -> Option<usize> {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(at) = &self.placed {
            return at.get(&p).copied();
        }
        self.list.iter().position(|q| *q == p)
    }

    /// Where `p` is, put last if it is new.
    fn at(&mut self, p: (usize, &'q str)) -> usize {
        if let Some(n) = self.of(p) {
            return n;
        }
        self.list.push(p);
        let n = self.list.len();
        // Placed from the thirty-second on, and each after it as it comes.
        #[cfg(not(target_arch = "wasm32"))]
        if n >= 32 {
            let placed = self.placed.get_or_insert_default();
            let new = self.list.iter().enumerate().skip(placed.len());
            placed.extend(new.map(|(n, p)| (*p, n)));
        }
        n - 1
    }
}

/// Where a bound test reads its field: the document's id, a field by its
/// position in the schema, or the `n`th of the filter's paths.
#[derive(Clone, Copy)]
enum Slot {
    Id,
    At(usize),
    Path(usize),
}

enum Test<'q> {
    And(Box<Test<'q>>, Box<Test<'q>>),
    Or(Box<Test<'q>>, Box<Test<'q>>),
    Not(Box<Test<'q>>),
    IsNull(Slot),
    /// The field against the value, the field on the left when `first`,
    /// and ordered in the field's collation when both are text.
    Cmp {
        op: CmpOp,
        slot: Slot,
        value: Value,
        first: bool,
        coll: Option<Collation>,
    },
    In(Slot, Vec<Value>),
    /// [`Test::In`] over a long list, its values made the keys a hash index
    /// files them under ([`in_set`]) when the first row is tested: made
    /// where the filter is bound, it was built for an `in` an index answers
    /// whole, and 2 000 ids took that query from 0.93 to 2.48 ms.
    InSet(Slot, Vec<Value>, std::cell::OnceCell<Option<HashIndex>>),
    /// [`Test::InSet`] as a stream's look binds it: the field's fold, the
    /// filter's own list, and its set, kept from one look to the next
    /// ([`Lists`]).
    #[cfg(not(target_arch = "wasm32"))]
    Listed(Slot, Option<CaseFold>, &'q [Expr], Box<Positions>),
    Like(Slot, Value),
    /// [`Test::Like`] of a needle long enough to be looked for otherwise
    /// ([`crate::query::like_long`]).
    #[cfg(not(target_arch = "wasm32"))]
    Long(Slot, String),
    Has(Slot, Value),
    /// `distance(<a point field>, <point>) <op> <value>`, the call and its
    /// arguments either way round: the distance worked out as the call
    /// works it out, the row's point first when `field_first`, and
    /// compared as a `Cmp` compares it, the call on the left when
    /// `call_first` -- so the answer is `eval`'s, null point and all.
    #[cfg(feature = "geo")]
    Distance {
        slot: Slot,
        to: (f64, f64),
        field_first: bool,
        op: CmpOp,
        value: Value,
        call_first: bool,
    },
    /// `within(<a point field>, <box>)`.
    #[cfg(feature = "geo")]
    Within(Slot, crate::geo::GeoBox),
    /// A `nocase` field's text against values folded where it is bound,
    /// by its fold.
    Folded(Slot, CaseFold, Box<Folded>),
    /// SQL's `like` over a text field (`query::sql_like`), its pattern
    /// checked and folded once a query: through `eval`, a scan by one took
    /// five times a scan by `~`.
    Pattern(Slot, Box<Pattern>),
    /// `in` a long list no set holds ([`settable`]), under a budget, which
    /// is charged the values a row's is compared with
    /// ([`call::compared`]): [`Test::InSet`]'s answer, or a `nocase`
    /// field's [`Folded::InSet`]'s.
    #[cfg(feature = "statements")]
    Singly(Slot, Option<CaseFold>, Vec<Value>),
    /// A part of a filter that takes as long as reading this many rows,
    /// under a budget, which is charged them each time it is asked
    /// ([`weigh::weighed`]).
    #[cfg(feature = "statements")]
    Weighed(usize, Box<Test<'q>>),
    /// A comparison with a long text under a budget, which is told how far
    /// its row's may be read for it ([`Filter::beside`]).
    #[cfg(feature = "statements")]
    Told(Slot, Box<Test<'q>>),
    Eval(&'q Expr),
}

impl Test<'_> {
    /// Where it goes in an `and` ([`Chain`]), by two bits: 1 for more than
    /// one test -- an `or`, an `and` under a `not` -- and 2 for one that
    /// may fail: one that evaluates anything ([`Test::Eval`]), the one
    /// test that asks what may -- a field or a path the schema does not
    /// read, a parameter not sent or not a list, arithmetic past 64 bits, a
    /// pattern ending in its escape, a point that is none. Every other
    /// compares a value the row holds with one bound once a query, which
    /// fails over no row.
    fn rank(&self) -> u8 {
        match self {
            Test::Eval(_) => 2,
            Test::And(a, b) | Test::Or(a, b) => 1 | a.rank() | b.rank(),
            Test::Not(a) => a.rank(),
            _ => 0,
        }
    }
}

/// The terms of an `and`, bound in the order written and laid out for the
/// test ([`Filter::new`], [`Filter::without`]): of those before the first
/// that may fail ([`Test::rank`]), each single test first and then each
/// `or`, in their order; from that one on, each where it was written.
///
/// A term runs over the rows every term before it passes, and fails there
/// alone: fennec-http asks a scoped token's rules before any term of its
/// own, so a term failing by a field of a row -- a division, an int past 64
/// bits -- never runs over one the rules hide (access.md, *The rules are
/// asked before the caller's terms*). Laid out so, a term that may fail is
/// asked of the rows it was, the same terms before it, and fails or not as
/// it did; the others ask nothing that fails, and only the time a row takes
/// is another. A term that cannot fail stays behind one that may, which may
/// be a rule's -- a call over a field -- whose rows a term of the caller's
/// moved ahead of it would choose. The rules' `or`, `published = true or
/// author = $jwt.sub` over posts nine in ten published, was asked before a
/// scan's rare term of the statement's at every row: a count over 100 000
/// rows took 3.77 ms with main's rule last, 4.82 with the rules first, and
/// 3.60 laid out so; a page of 20 3.73, 4.84 and 3.53.
///
/// Two `and`s, each of its terms as met: `first`, the single tests ahead
/// of the first term that may fail, and `then`, every other term -- the
/// `or`s ahead of it, which come before it, then it and every term after.
/// A list of the tests, laid out after, was 199 bytes more of the browser
/// module, which the whole of it takes 595 of.
///
/// A chain is as long as the `and` has terms, however few levels it took
/// to write them: `(a and b) and (c and d)` nested 16 deep is 65 536 terms
/// in 786 KB of text, 33 levels, and their chain a test 65 536 deep, which
/// `Filter::test` and `Drop` ended 8 MiB of a connection's stack on. So at
/// most [`MAX_EXPR_DEPTH`] terms are laid out, and past them the filter
/// is bound as written ([`Chain::past`]): its tests are its tree's, as deep
/// as it is, in the same order, the layout's only the order of the tests
/// that cannot fail.
#[derive(Default)]
struct Chain<'q> {
    first: Option<Test<'q>>,
    then: Option<Test<'q>>,
    /// A term that may fail was met.
    failing: bool,
    /// The terms met, laid out up to [`MAX_EXPR_DEPTH`].
    laid: usize,
}

impl<'q> Chain<'q> {
    /// Binds `e`, a term of an `and` -- or an `and`, its terms in turn --
    /// and lays it out.
    fn place(
        &mut self,
        c: &Collection,
        e: &'q Expr,
        ctx: &EvalCtx,
        positions: &mut Vec<usize>,
        paths: &mut Paths<'q>,
    ) {
        if let Expr::And(a, b) = e {
            self.place(c, a, ctx, positions, paths);
            self.place(c, b, ctx, positions, paths);
            return;
        }
        self.laid += 1;
        if self.past() {
            return;
        }
        let t = Filter::bind(c, e, ctx, positions, paths, None);
        let rank = t.rank();
        self.failing |= rank & 2 != 0;
        let part = match self.failing || rank != 0 {
            false => &mut self.first,
            true => &mut self.then,
        };
        *part = Some(and_of(part.take(), t));
    }

    /// [`Chain::place`] of `e` but for the first of its terms that is
    /// `held`'s equality -- its field compared with the very value
    /// [`Database::candidates_held`] took the bucket by -- which is let go
    /// once met, so a second alike is placed. Walked in place, nothing
    /// collected: a list of the terms was made and freed at every read of a
    /// bucket's rows.
    #[cfg(not(target_arch = "wasm32"))]
    fn place_but(
        &mut self,
        c: &Collection,
        e: &'q Expr,
        ctx: &EvalCtx,
        positions: &mut Vec<usize>,
        paths: &mut Paths<'q>,
        held: &mut Option<(&str, &Value)>,
    ) {
        if let Expr::And(a, b) = e {
            self.place_but(c, a, ctx, positions, paths, held);
            self.place_but(c, b, ctx, positions, paths, held);
            return;
        }
        if let Some((field, value)) = *held {
            if e.equality_key(ctx.params)
                .is_some_and(|(k, v)| std::ptr::eq(v, value) && k == field)
            {
                *held = None;
                return;
            }
        }
        self.place(c, e, ctx, positions, paths);
    }

    /// Whether the `and` has more terms than are laid out, and is bound as
    /// written.
    fn past(&self) -> bool {
        self.laid > MAX_EXPR_DEPTH
    }

    /// The `and` laid out; `f`, evaluated, where it held no term.
    fn tests(self, f: &'q Expr) -> Test<'q> {
        match (self.first, self.then) {
            (a, Some(b)) => and_of(a, b),
            (Some(a), None) => a,
            (None, None) => Test::Eval(f),
        }
    }
}

/// `a and b`, or `b` where there is no `a`.
fn and_of<'q>(a: Option<Test<'q>>, b: Test<'q>) -> Test<'q> {
    match a {
        Some(a) => Test::And(Box::new(a), Box::new(b)),
        None => b,
    }
}

/// What a [`Test::Pattern`] matches a row's text against: the pattern
/// and its escape, and the fold both sides are compared by.
struct Pattern {
    pat: String,
    esc: String,
    fold: Option<CaseFold>,
}

/// What a [`Test::Folded`] asks of its field's fold. Folded as a row was
/// read, a scan for one name over 100 000 rows, a third of them past ASCII,
/// took 5.4 -> 17.0 ms -- each such row's fold a new text, and the whole of
/// it; compared as it is folded, `=` and the order stop where the two
/// part, mostly at the first character, and nothing is allocated.
enum Folded {
    /// `=`, `!=`, `<`...: the field on the left when `first`, its text
    /// ordered in its collation over the folds, which `=` need not ask.
    Cmp {
        op: CmpOp,
        value: Value,
        first: bool,
        coll: Option<Collation>,
    },
    /// `in`, each text folded.
    In(Vec<Value>),
    /// `in` a long list, looked up as [`Test::InSet`] is: the row's fold's
    /// key among its values'.
    InSet(Vec<Value>, std::cell::OnceCell<Option<HashIndex>>),
    /// `~`: whether the row's fold holds the needle's. A fold is lowercase
    /// but where a character's fold is its capital (Cherokee) or a letter
    /// of its own (`ı`), and lowercasing tells no two folds' characters
    /// apart it did not: searched as bytes, it is `~`'s answer over the
    /// two lowercased.
    Like(String),
}

impl<'q> Filter<'q> {
    fn new(c: &'q Collection, f: &'q Expr, ctx: &EvalCtx) -> Filter<'q> {
        Filter::taking(c, f, ctx, None)
    }

    /// [`Filter::new`], its long lists taken from those an earlier look
    /// bound where `taking` holds them ([`Lists`]): a stream's look's. A
    /// query's has none, and asks nothing of its lists.
    fn taking(
        c: &'q Collection,
        f: &'q Expr,
        ctx: &EvalCtx,
        taking: Option<&mut Taking>,
    ) -> Filter<'q> {
        let mut positions = Vec::new();
        let mut paths = Paths::default();
        let root = match (taking, f) {
            // A stream's look binds as written: the sets it keeps are
            // paired with its lists in the order they were bound
            // (`into_held`).
            (None, Expr::And(..)) => {
                let mut chain = Chain::default();
                chain.place(c, f, ctx, &mut positions, &mut paths);
                match chain.past() {
                    true => Filter::bind(c, f, ctx, &mut positions, &mut paths, None),
                    false => chain.tests(f),
                }
            }
            (taking, f) => Filter::bind(c, f, ctx, &mut positions, &mut paths, taking),
        };
        Filter::made(c, root, positions, paths.list, ctx)
    }

    /// [`Filter::new`] of `f` but for its `and` term `field = value`, which
    /// every row it will test holds: the rows its bucket gave
    /// ([`Database::candidates_held`]). The other terms laid out as a
    /// [`Chain`] lays them, so that each that may fail is asked of
    /// the rows it was, and what fails fails alike: the term left out is a
    /// comparison with a value, which fails over no row.
    #[cfg(not(target_arch = "wasm32"))]
    fn without(c: &'q Collection, f: &'q Expr, ctx: &EvalCtx, held: (&str, &Value)) -> Filter<'q> {
        // A filter of that term alone is its bucket's answer, which no
        // filter is bound for (`matching_ids_to`): never met here, it is
        // bound whole all the same.
        if !matches!(f, Expr::And(..)) {
            return Filter::new(c, f, ctx);
        }
        let (mut positions, mut paths) = (Vec::new(), Paths::default());
        let mut chain = Chain::default();
        chain.place_but(c, f, ctx, &mut positions, &mut paths, &mut Some(held));
        // Bound as written, the term left out is asked again, of rows that
        // all hold it.
        let root = match chain.past() {
            true => Filter::bind(c, f, ctx, &mut positions, &mut paths, None),
            false => chain.tests(f),
        };
        Filter::made(c, root, positions, paths.list, ctx)
    }

    /// The filter of `root`, which reads the fields at `positions` and the
    /// paths `paths`, in the order they were bound.
    fn made(
        c: &'q Collection,
        root: Test<'q>,
        mut positions: Vec<usize>,
        paths: Vec<(usize, &'q str)>,
        ctx: &EvalCtx,
    ) -> Filter<'q> {
        // What a budget holds is charged what its rows are asked.
        #[cfg(feature = "statements")]
        let (told, telling, root) = match call::is_held() {
            true => {
                let root = weigh::weighed(root, &mut weigh::Scale::new(ctx.params));
                (true, weigh::telling(&root), root)
            }
            false => (false, usize::MAX, root),
        };
        #[cfg(not(feature = "statements"))]
        let _ = ctx;
        let mut index_of = vec![usize::MAX; c.schema.fields.len()];
        for (i, p) in positions.iter_mut().enumerate() {
            index_of[*p] = i;
            // Its place in the payload, past a dropped field's, once a
            // query rather than once a row.
            *p = c.schema.place(*p);
        }
        let paths_at = positions.len();
        // Not in the browser module, which holds one copy of the reader.
        let past_dropped = match (c.schema.dropped.first(), positions.iter().max()) {
            (Some(d), Some(last)) => !cfg!(target_arch = "wasm32") && d < last,
            _ => false,
        };
        let (positions, passing) = match past_dropped {
            true => (Vec::new(), positions),
            false => (positions, Vec::new()),
        };
        Filter {
            c,
            root,
            positions,
            index_of,
            out_of_line: !paths.is_empty() || !passing.is_empty(),
            #[cfg(feature = "statements")]
            told,
            #[cfg(feature = "statements")]
            telling,
            passing,
            paths_at,
            paths,
            vals: std::cell::RefCell::new(Vec::new()),
            key: std::cell::RefCell::new(Vec::new()),
            scratch: std::cell::RefCell::new(String::new()),
        }
    }

    // The browser module keeps no lists: `taking` holds nothing there, and
    // is handed down alone.
    #[cfg_attr(target_arch = "wasm32", allow(clippy::only_used_in_recursion))]
    fn bind(
        c: &Collection,
        e: &'q Expr,
        ctx: &EvalCtx,
        used: &mut Vec<usize>,
        paths: &mut Paths<'q>,
        mut taking: Option<&mut Taking>,
    ) -> Test<'q> {
        let mut slot = |e: &'q Expr| match e {
            Expr::Field(name) if name == "id" => Some(Slot::Id),
            // A path is bound as a field is: its field's position and its
            // keys once a query, the keys walked a row. One the schema
            // cannot read is left to `eval`, which says why at the first
            // row.
            Expr::Field(name) if name.contains('.') => match c.schema.path_of(name) {
                Ok(Some(p)) => Some(Slot::Path(paths.at(p))),
                _ => None,
            },
            // Kept ascending as they come, a few at most: sorted after,
            // `usize` was a sort of its own, 3 KB of the browser module.
            Expr::Field(name) => c.schema.field_pos(name).map(|p| {
                let at = used.iter().position(|&q| q >= p).unwrap_or(used.len());
                if used.get(at) != Some(&p) {
                    used.insert(at, p);
                }
                Slot::At(p)
            }),
            _ => None,
        };
        let value = |e: &Expr| match e {
            Expr::Lit(v) => Some(v.clone()),
            Expr::Param(i) => ctx.params.get(*i).cloned(),
            _ => None,
        };
        let coll = |s: Slot| match s {
            Slot::At(p) => c.schema.fields[p].collate,
            Slot::Id | Slot::Path(_) => None,
        };
        // A vector field compared with a list of numbers alone, by the
        // list's `f32`s, once a query (`value::compared_vector`): however
        // the statement's lists were read, `v = [0.5, 2]` finds its row.
        let vectored = |s: Option<Slot>, v: Value| match s {
            Some(Slot::At(p)) if matches!(c.schema.fields[p].ty, DataType::Vector(..)) => {
                match crate::value::compared_vector(&v) {
                    Some(f) => Value::Vector(f),
                    None => v,
                }
            }
            _ => v,
        };
        // A `nocase` field's fold, and a value it is compared with folded,
        // once a query.
        let fold_of = |s: Option<Slot>| match s {
            Some(Slot::At(p)) => c.schema.fields[p].case_fold(),
            _ => None,
        };
        let folded = |f: CaseFold, v: Value| match v {
            Value::Text(t) => Value::Text(crate::case::fold(&t, f).into_owned()),
            v => v,
        };
        #[cfg(feature = "geo")]
        if let Some(t) = Filter::bind_geo(c, e, &value, &mut slot) {
            return t;
        }
        match e {
            Expr::And(a, b) => Test::And(
                Box::new(Filter::bind(c, a, ctx, used, paths, taking.as_deref_mut())),
                Box::new(Filter::bind(c, b, ctx, used, paths, taking)),
            ),
            Expr::Or(a, b) => Test::Or(
                Box::new(Filter::bind(c, a, ctx, used, paths, taking.as_deref_mut())),
                Box::new(Filter::bind(c, b, ctx, used, paths, taking)),
            ),
            Expr::Not(a) => Test::Not(Box::new(Filter::bind(c, a, ctx, used, paths, taking))),
            Expr::IsNull(a) => match slot(a) {
                Some(s) => Test::IsNull(s),
                None => Test::Eval(e),
            },
            Expr::Cmp(op, a, b) => {
                let (s, mut value, first) = match (slot(a), value(b), value(a), slot(b)) {
                    (Some(s), Some(value), ..) => (s, value, true),
                    (_, _, Some(value), Some(s)) => (s, value, false),
                    _ => return Test::Eval(e),
                };
                as_field(c, s, &mut value);
                let value = vectored(Some(s), value);
                match (fold_of(Some(s)), value) {
                    (Some(f), v @ Value::Text(_)) => Test::Folded(
                        s,
                        f,
                        Box::new(Folded::Cmp {
                            op: *op,
                            value: folded(f, v),
                            first,
                            coll: coll(s),
                        }),
                    ),
                    (_, value) => Test::Cmp {
                        op: *op,
                        slot: s,
                        value,
                        first,
                        coll: coll(s),
                    },
                }
            }
            // `in $n` as the `in [..]` its list writes out (`in_list`).
            Expr::In(a, _) | Expr::InParam(a, _) => {
                let Some((_, items)) = e.in_list(ctx.params) else {
                    return Test::Eval(e);
                };
                let s = slot(a);
                let fold = fold_of(s);
                // A long list written in, as a stream's answered inner
                // `get` is: the `n`th such, its set an earlier look kept,
                // or made here, kept for the next.
                #[cfg(not(target_arch = "wasm32"))]
                if let (Some(s), Expr::In(_, written), Some(t)) = (s, e, taking) {
                    if written.len() >= IN_SET_AT {
                        let n = t.met;
                        t.met += 1;
                        let set = (t.take(n, written.len()))
                            .or_else(|| Positions::of(c, s, fold, written));
                        if let Some(set) = set {
                            t.bound.push(n);
                            return Test::Listed(s, fold, written, Box::new(set));
                        }
                    }
                }
                let mut values = Vec::with_capacity(items.len());
                for it in items {
                    match (it.cloned(), fold) {
                        (Some(v), Some(f)) => values.push(folded(f, v)),
                        (Some(v), None) => values.push(vectored(s, v)),
                        (None, _) => return Test::Eval(e),
                    }
                }
                // Read after, a time field's and a bytes field's alone: asked
                // of each item, 1 000 lists' lookups in a `[float]` field's
                // `@hash` took 0.2% more instructions.
                if let Some(s) = s.filter(|s| reads_written(c, *s)) {
                    values.iter_mut().for_each(|v| as_field(c, s, v));
                }
                let long = values.len() >= IN_SET_AT;
                #[cfg(feature = "statements")]
                if let Some(s) = s.filter(|_| long && call::is_held()) {
                    if !settable(c, s, &values) {
                        return Test::Singly(s, fold, values);
                    }
                }
                match (s, fold) {
                    (Some(s), Some(f)) => {
                        let t = match long {
                            true => Folded::InSet(values, Default::default()),
                            false => Folded::In(values),
                        };
                        Test::Folded(s, f, Box::new(t))
                    }
                    (Some(s), None) if long => Test::InSet(s, values, Default::default()),
                    (Some(s), None) => Test::In(s, values),
                    (None, _) => Test::Eval(e),
                }
            }
            Expr::Like(a, b) => match (slot(a), value(b)) {
                (Some(s), Some(Value::Text(t))) if fold_of(Some(s)).is_some() => {
                    #[cfg(feature = "nocase")]
                    let f = fold_of(Some(s)).unwrap_or(CaseFold::Unicode);
                    #[cfg(not(feature = "nocase"))]
                    let Some(f) = fold_of(Some(s)) else {
                        return Test::Eval(e);
                    };
                    let needle = crate::case::fold(&t, f).into_owned();
                    Test::Folded(s, f, Box::new(Folded::Like(needle)))
                }
                #[cfg(not(target_arch = "wasm32"))]
                (Some(s), Some(Value::Text(t))) if t.len() >= crate::query::LONG => {
                    Test::Long(s, t)
                }
                (Some(s), Some(v)) => Test::Like(s, v),
                _ => Test::Eval(e),
            },
            Expr::Has(a, b) => match (slot(a), value(b)) {
                (Some(s), Some(mut v)) => {
                    as_field(c, s, &mut v);
                    Test::Has(s, v)
                }
                _ => Test::Eval(e),
            },
            Expr::Call(name, args) if name == "like" || name == "ilike" => {
                Filter::bind_pattern(c, name.starts_with('i'), args, &value, &mut slot)
                    .unwrap_or(Test::Eval(e))
            }
            _ => Test::Eval(e),
        }
    }

    /// `like(<a text field>, <pattern> [, <escape>])`, `ilike` when `ci`,
    /// the pattern and the escape values: bound as [`Test::Pattern`],
    /// which answers as `sql_like` does. `None` for anything `sql_like`
    /// would refuse or read otherwise -- a field of another type, a path,
    /// an escape it takes no case of, a pattern ending in it -- left to
    /// `eval`, which says why at the first row.
    #[inline(never)]
    fn bind_pattern(
        c: &Collection,
        ci: bool,
        args: &'q [Expr],
        value: &dyn Fn(&Expr) -> Option<Value>,
        slot: &mut dyn FnMut(&'q Expr) -> Option<Slot>,
    ) -> Option<Test<'q>> {
        let [x, p, e @ ..] = args else { return None };
        let Some(Slot::At(at)) = slot(x) else {
            return None;
        };
        let field = &c.schema.fields[at];
        if field.ty != DataType::Text {
            return None;
        }
        let fold = field.case_fold();
        #[cfg(feature = "nocase")]
        let fold = fold.or(ci.then_some(CaseFold::Unicode));
        #[cfg(not(feature = "nocase"))]
        if ci {
            return None;
        }
        let esc = match e {
            [] => String::new(),
            [e] => match value(e)? {
                Value::Text(t) => t,
                _ => return None,
            },
            _ => return None,
        };
        let Value::Text(pat) = value(p)? else {
            return None;
        };
        let fit = |s: &str| match fold {
            Some(f) => crate::case::fold(s, f).into_owned(),
            None => s.to_string(),
        };
        let pat = fit(&pat);
        if esc.chars().nth(1).is_some() || fit(&esc) != esc {
            return None;
        }
        like_pattern(&[], pat.as_bytes(), esc.as_bytes())?;
        Some(Test::Pattern(
            Slot::At(at),
            Box::new(Pattern { pat, esc, fold }),
        ))
    }

    /// `distance(<point field>, <point>) <op> <value>` -- the call's
    /// arguments either way round, the call on either side -- and
    /// `within(<point field>, <box>)`, the point, the box and the value
    /// constants: bound as [`Test::Distance`] and [`Test::Within`], a row's
    /// point read off its bytes with the rest of its fields where `eval`
    /// would look the field up by name and the function by its, and
    /// allocate the call's arguments. `None` for anything else.
    #[cfg(feature = "geo")]
    fn bind_geo(
        c: &Collection,
        e: &'q Expr,
        value: &dyn Fn(&Expr) -> Option<Value>,
        slot: &mut dyn FnMut(&'q Expr) -> Option<Slot>,
    ) -> Option<Test<'q>> {
        let point = |e: &Expr| match e {
            Expr::Field(name) => c.schema.field(name).is_some_and(|f| f.ty == DataType::Geo),
            _ => false,
        };
        // `distance(<point field>, <point>)` either way round: the field,
        // the point, and whether the field is the first argument.
        let distance = |e: &'q Expr| -> Option<(&'q Expr, (f64, f64), bool)> {
            let Expr::Call(name, args) = e else {
                return None;
            };
            let ([a, b], true) = (
                args.as_slice(),
                name.eq_ignore_ascii_case(crate::geo::DISTANCE),
            ) else {
                return None;
            };
            let (field, other, first) = match (point(a), point(b)) {
                (true, _) => (a, b, true),
                (false, true) => (b, a, false),
                _ => return None,
            };
            let to = crate::geo::point_of(&value(other)?).ok()??;
            Some((field, to, first))
        };
        match e {
            Expr::Cmp(op, a, b) => {
                let ((field, to, field_first), other, call_first) = match distance(a) {
                    Some(d) => (d, b, true),
                    None => (distance(b)?, a, false),
                };
                let value = value(other)?;
                Some(Test::Distance {
                    slot: slot(field)?,
                    to,
                    field_first,
                    op: *op,
                    value,
                    call_first,
                })
            }
            Expr::Call(name, args) if name.eq_ignore_ascii_case(crate::geo::WITHIN) => {
                let [f, b] = args.as_slice() else {
                    return None;
                };
                let bx = crate::geo::box_of(&value(b)?).ok()??;
                match point(f) {
                    true => Some(Test::Within(slot(f)?, bx)),
                    false => None,
                }
            }
            _ => None,
        }
    }

    /// Whether the stored row `id` passes the filter; `ctx` is what the
    /// filter was bound with, for what it evaluates as `eval` does.
    ///
    /// Inlined into its scans natively: left to the compiler, the paths'
    /// branch beside a field's read had it out of line, and a scan of
    /// 100 000 rows by a text field took 3.05 -> 3.17 ms; inlined, 3.07,
    /// and one by two numbers 3.47 -> 3.36.
    #[cfg_attr(not(target_arch = "wasm32"), inline(always))]
    fn matches(&self, id: DocId, ctx: &EvalCtx) -> Result<bool> {
        let mut vals = self.vals.borrow_mut();
        if !self.positions.is_empty()
            && !self.c.store.read_fields(id, &self.positions, &mut vals)?
        {
            vals.clear();
            vals.resize(self.positions.len(), Value::Null);
        }
        // A filter over no path reads none, and asks no more than this,
        // the reading out of line so that what is inlined into every scan
        // stays the size it was. Its paths' values go after its fields',
        // which `read_fields` leaves where they are. A collection holding a
        // dropped place before a field read has its fields read there too
        // (`passing`).
        if self.out_of_line {
            self.read_paths(id, &mut vals)?;
        }
        self.test(&self.root, id, &vals, &Value::Int(id as i64), ctx)
    }

    /// A point's test or a `nocase` field's, of a row's value `v`.
    #[inline(never)]
    fn apart(&self, slot: Slot, t: &Test, v: &Value) -> bool {
        match t {
            Test::Folded(_, f, folded) => self.folded(slot, v, *f, folded),
            #[cfg(not(target_arch = "wasm32"))]
            Test::Listed(_, fold, items, set) => self.listed(v, *fold, items, set),
            #[cfg(not(target_arch = "wasm32"))]
            Test::Long(_, needle) => match v {
                Value::Text(hay) => crate::query::like_long(hay, needle),
                _ => false,
            },
            Test::Pattern(_, p) => match v {
                Value::Text(h) => {
                    let h = match p.fold {
                        Some(f) => crate::case::fold(h, f),
                        None => std::borrow::Cow::Borrowed(h.as_str()),
                    };
                    like_pattern(h.as_bytes(), p.pat.as_bytes(), p.esc.as_bytes()) == Some(true)
                }
                _ => false,
            },
            #[cfg(feature = "geo")]
            t => geo_test(t, v),
            #[cfg(not(feature = "geo"))]
            _ => false,
        }
    }

    /// A [`Test::Listed`] of a row's value `v`: its key looked up, folded
    /// where the list is, and the value found there compared with it.
    #[cfg(not(target_arch = "wasm32"))]
    fn listed(&self, v: &Value, fold: Option<CaseFold>, items: &[Expr], set: &Positions) -> bool {
        let mut key = self.key.borrow_mut();
        key.clear();
        match (v, fold) {
            // A list a set holds is of the field's type: no null is in it.
            (Value::Null, _) => false,
            (Value::Text(x), Some(f)) => {
                let mut s = self.scratch.borrow_mut();
                s.clear();
                crate::case::fold_into(x, f, &mut s);
                key.push(crate::codec::TAG_TEXT);
                crate::codec::encode_str(&mut key, &s);
                set.holds(&key, items, |w| match w {
                    Value::Text(y) => crate::case::cmp_to_folded(y, &s, f) == Ordering::Equal,
                    _ => false,
                })
            }
            (v, _) => {
                crate::codec::encode_value(&mut key, v);
                set.holds(&key, items, |w| w.cmp_value(v) == Ordering::Equal)
            }
        }
    }

    /// A [`Folded`] test of a row's value `v`.
    fn folded(&self, slot: Slot, v: &Value, f: CaseFold, t: &Folded) -> bool {
        let Value::Text(x) = v else {
            // No text: a null, which compares as it does anywhere.
            return match t {
                Folded::Cmp {
                    op, value, first, ..
                } => {
                    let (l, r) = if *first { (v, value) } else { (value, v) };
                    compare(*op, l, r, &|| TextOrder::BYTES)
                }
                Folded::In(values) | Folded::InSet(values, _) => {
                    values.iter().any(|w| w.cmp_read(v) == Ordering::Equal)
                }
                Folded::Like(_) => false,
            };
        };
        // The row's fold, whole, into the scratch text.
        let whole = || {
            let mut s = self.scratch.borrow_mut();
            s.clear();
            crate::case::fold_into(x, f, &mut s);
            s
        };
        match t {
            Folded::Cmp {
                op,
                value,
                first,
                coll,
            } => {
                let y = value.as_text().unwrap_or("");
                let o = match (op, coll) {
                    (CmpOp::Eq | CmpOp::Ne, _) | (_, None) => crate::case::cmp_to_folded(x, y, f),
                    (_, Some(c)) => c.compare(&whole(), y),
                };
                let o = if *first { o } else { o.reverse() };
                match op {
                    CmpOp::Eq => o == Ordering::Equal,
                    CmpOp::Ne => o != Ordering::Equal,
                    CmpOp::Lt => o == Ordering::Less,
                    CmpOp::Le => o != Ordering::Greater,
                    CmpOp::Gt => o == Ordering::Greater,
                    CmpOp::Ge => o != Ordering::Less,
                }
            }
            Folded::InSet(values, set)
                if set.get_or_init(|| in_set(self.c, slot, values)).is_some() =>
            {
                let s = whole();
                let mut key = self.key.borrow_mut();
                key.clear();
                key.push(crate::codec::TAG_TEXT);
                crate::codec::encode_str(&mut key, &s);
                set.get()
                    .and_then(Option::as_ref)
                    .is_some_and(|set| set.get(&key).is_some())
            }
            // A short list, or a long one no set holds: a value at a time.
            Folded::In(values) | Folded::InSet(values, _) => values.iter().any(|w| match w {
                Value::Text(y) => crate::case::cmp_to_folded(x, y, f) == Ordering::Equal,
                w => w.cmp_read(v) == Ordering::Equal,
            }),
            Folded::Like(needle) => {
                #[cfg(not(target_arch = "wasm32"))]
                if needle.len() >= crate::query::LONG {
                    return whole().contains(needle.as_str());
                }
                let (h, n) = (whole(), needle.as_bytes());
                n.is_empty() || h.as_bytes().windows(n.len()).any(|w| w == n)
            }
        }
    }

    /// [`Self::apart`] of row `id`'s value `v`, a budget told how long a text
    /// is from [`Self::telling`] bytes on.
    #[inline(always)]
    fn apart_of(&self, slot: Slot, t: &Test, id: DocId, v: &Value) -> Result<bool> {
        #[cfg(feature = "statements")]
        if v.as_text().is_some_and(|h| h.len() >= self.telling) {
            return self.told(slot, t, id, v);
        }
        #[cfg(not(feature = "statements"))]
        let _ = id;
        Ok(self.apart(slot, t, v))
    }

    /// `t`, asked of row `id`'s text `v` under a budget: its answer without
    /// one, and what reading the text to its end takes told: a search as it
    /// goes over it, a key or a fold by its length.
    #[cfg(feature = "statements")]
    #[inline(never)]
    fn told(&self, slot: Slot, t: &Test, id: DocId, v: &Value) -> Result<bool> {
        let Value::Text(h) = v else {
            return Ok(self.apart(slot, t, v));
        };
        match t {
            #[cfg(not(target_arch = "wasm32"))]
            Test::Long(_, n) => crate::query::like_told(id, h, n),
            Test::Pattern(_, p) => {
                let h = match p.fold {
                    Some(f) => crate::case::fold(h, f),
                    None => std::borrow::Cow::Borrowed(h.as_str()),
                };
                let (h, pat, esc) = (h.as_bytes(), p.pat.as_bytes(), p.esc.as_bytes());
                Ok(crate::query::pattern_told(id, h, pat, esc)? == Some(true))
            }
            Test::Folded(_, f, t) => {
                let Folded::Like(n) = &**t else {
                    call::told(id, h.len() / 3)?;
                    return Ok(self.folded(slot, v, *f, t));
                };
                call::told(id, h.len() / 16)?;
                let mut s = self.scratch.borrow_mut();
                s.clear();
                crate::case::fold_into(h, *f, &mut s);
                match n.len() >= crate::query::LONG && s.len() >= 16 * crate::query::LONG {
                    true => {
                        call::told(id, s.len() / 2)?;
                        Ok(s.contains(n.as_str()))
                    }
                    false => crate::query::found_told(id, s.as_bytes(), n.as_bytes()),
                }
            }
            t => {
                call::told(id, h.len() / 3)?;
                Ok(self.apart(slot, t, v))
            }
        }
    }

    /// `t`, a comparison with a long text, about to be made with row `id`'s
    /// `v`: told as far as the two may be the same.
    #[cfg(feature = "statements")]
    #[inline(never)]
    fn beside(t: &Test, id: DocId, v: &Value) -> Result<()> {
        let (with, by) = match t {
            Test::Cmp { value, coll, .. } => (value, if coll.is_some() { 4 } else { 128 }),
            Test::Folded(_, _, f) => match &**f {
                Folded::Cmp { value, .. } => (value, 16),
                _ => return Ok(()),
            },
            _ => return Ok(()),
        };
        match (v, with) {
            (Value::Text(h), Value::Text(w)) => match h.len().min(w.len()) / by {
                0..32 => Ok(()),
                units => call::told(id, units),
            },
            _ => Ok(()),
        }
    }

    /// The long lists it bound as sets ([`Test::Listed`]), each by its
    /// ordinal among the long `in`s (`bound`, as [`Taking`] noted them):
    /// what a stream keeps for its next look ([`Lists`]). The tests are
    /// walked in the order the bind made them.
    #[cfg(not(target_arch = "wasm32"))]
    fn into_held(self, bound: &[usize]) -> Vec<(usize, Held)> {
        fn walk(t: Test, bound: &[usize], out: &mut Vec<(usize, Held)>) {
            match t {
                Test::Listed(_, _, items, set) => {
                    if let Some(&n) = bound.get(out.len()) {
                        out.push((n, (items.len(), *set)));
                    }
                }
                Test::And(a, b) | Test::Or(a, b) => {
                    walk(*a, bound, out);
                    walk(*b, bound, out);
                }
                Test::Not(a) => walk(*a, bound, out),
                #[cfg(feature = "statements")]
                Test::Weighed(_, a) | Test::Told(_, a) => walk(*a, bound, out),
                _ => {}
            }
        }
        let mut out = Vec::new();
        walk(self.root, bound, &mut out);
        // As many sets as the bind noted, or none trusted.
        if out.len() != bound.len() {
            out.clear();
        }
        out
    }

    #[inline(never)]
    fn read_paths(&self, id: DocId, vals: &mut Vec<Value>) -> Result<()> {
        #[cfg(feature = "statements")]
        if self.told {
            return self.read_told(id, vals);
        }
        #[cfg(not(target_arch = "wasm32"))]
        if !self.passing.is_empty() && !self.c.store.read_fields_passing(id, &self.passing, vals)? {
            vals.clear();
            vals.resize(self.passing.len(), Value::Null);
        }
        if self.paths.is_empty() {
            return Ok(());
        }
        let n = self.paths_at;
        vals.resize(n + self.paths.len(), Value::Null);
        if !self.c.store.read_paths(id, &self.paths, &mut vals[n..])? {
            vals[n..].fill(Value::Null);
        }
        Ok(())
    }

    /// [`Self::read_paths`] under a budget, told what each path's walk takes.
    #[cfg(feature = "statements")]
    fn read_told(&self, id: DocId, vals: &mut Vec<Value>) -> Result<()> {
        #[cfg(not(target_arch = "wasm32"))]
        if !self.passing.is_empty() && !self.c.store.read_fields_passing(id, &self.passing, vals)? {
            vals.clear();
            vals.resize(self.passing.len(), Value::Null);
        }
        let n = self.paths_at;
        if !self.paths.is_empty() {
            vals.resize(n + self.paths.len(), Value::Null);
            if !(self.c.store).read_paths_told(id, &self.paths, &mut vals[n..], call::FEW)? {
                vals[n..].fill(Value::Null);
            }
        }
        Ok(())
    }

    fn test(
        &self,
        t: &Test,
        id: DocId,
        vals: &[Value],
        idv: &Value,
        ctx: &EvalCtx,
    ) -> Result<bool> {
        let get = |s: Slot| match s {
            Slot::Id => idv,
            Slot::At(p) => &vals[self.index_of[p]],
            Slot::Path(n) => &vals[self.paths_at + n],
        };
        Ok(match t {
            Test::And(a, b) => {
                self.test(a, id, vals, idv, ctx)? && self.test(b, id, vals, idv, ctx)?
            }
            Test::Or(a, b) => {
                self.test(a, id, vals, idv, ctx)? || self.test(b, id, vals, idv, ctx)?
            }
            Test::Not(a) => !self.test(a, id, vals, idv, ctx)?,
            Test::IsNull(s) => get(*s).is_null(),
            Test::Cmp {
                op,
                slot,
                value,
                first,
                coll,
            } => {
                let f = get(*slot);
                let (l, r) = if *first { (f, value) } else { (value, f) };
                // A `nocase` field's value and its value are folds already.
                let order = TextOrder {
                    coll: *coll,
                    fold: None,
                };
                compare(*op, l, r, &|| order)
            }
            Test::In(s, values) => {
                let f = get(*s);
                values.iter().any(|v| v.cmp_read(f) == Ordering::Equal)
            }
            Test::InSet(s, values, set) => {
                let f = get(*s);
                match set.get_or_init(|| in_set(self.c, *s, values)) {
                    Some(set) => {
                        let mut key = self.key.borrow_mut();
                        key.clear();
                        crate::codec::encode_value(&mut key, f);
                        #[cfg(feature = "statements")]
                        if key.len() >= self.telling {
                            call::told(id, key.len() / 6)?;
                        }
                        !f.is_null() && set.get(&key).is_some()
                    }
                    None => values.iter().any(|v| v.cmp_read(f) == Ordering::Equal),
                }
            }
            Test::Like(s, v) => match (get(*s).as_text(), v.as_text()) {
                #[cfg(feature = "statements")]
                (Some(hay), Some(needle)) if hay.len() >= self.telling => {
                    crate::query::like_told(id, hay, needle)?
                }
                (Some(hay), Some(needle)) => like_match(hay, needle),
                _ => false,
            },
            Test::Has(s, v) => match get(*s) {
                // Compared a value at a time, and read so for the first of
                // them: five units each.
                #[cfg(feature = "statements")]
                Value::List(items) if items.len().saturating_mul(20) >= self.telling => {
                    call::told(id, 5 * items.len())?;
                    items.iter().any(|i| i.cmp_read(v) == Ordering::Equal)
                }
                Value::List(items) => items.iter().any(|i| i.cmp_read(v) == Ordering::Equal),
                _ => false,
            },
            // One arm, out of line, for the tests no scan of a plain field
            // runs: an arm of its own for a `nocase` field's took the
            // browser module's count over 20 000 rows by two numbers, which
            // runs neither, 1.25 -> 1.34 ms.
            #[cfg(feature = "geo")]
            Test::Distance { slot, .. }
            | Test::Within(slot, _)
            | Test::Folded(slot, ..)
            | Test::Pattern(slot, _) => self.apart_of(*slot, t, id, get(*slot))?,
            #[cfg(not(feature = "geo"))]
            Test::Folded(slot, ..) | Test::Pattern(slot, _) => {
                self.apart_of(*slot, t, id, get(*slot))?
            }
            #[cfg(not(target_arch = "wasm32"))]
            Test::Listed(slot, ..) | Test::Long(slot, _) => {
                self.apart_of(*slot, t, id, get(*slot))?
            }
            #[cfg(feature = "statements")]
            Test::Singly(s, fold, values) => singly(id, get(*s), *fold, values)?,
            #[cfg(feature = "statements")]
            Test::Weighed(rows, t) => {
                call::asked(*rows)?;
                self.test(t, id, vals, idv, ctx)?
            }
            #[cfg(feature = "statements")]
            Test::Told(s, t) => {
                Filter::beside(t, id, get(*s))?;
                self.test(t, id, vals, idv, ctx)?
            }
            Test::Eval(e) => {
                let (store, schema) = (&self.c.store, &self.c.schema);
                #[cfg(feature = "statements")]
                if self.told {
                    let mut row = StoreRow::<true> { store, schema, id };
                    return Ok(truthy(&eval(e, &mut row, ctx)?));
                }
                let mut row = StoreRow::<false> { store, schema, id };
                truthy(&eval(e, &mut row, ctx)?)
            }
        })
    }
}

/// A point's test, out of `Filter::test`'s line so that the test every
/// scan runs stays the size it was: in it, `test` grew by 367 bytes of the
/// browser module, a quarter. The module's scans measured the same either
/// way, and with no point in the scan's path at all: 3% slower than main's
/// (a count over 20 000 rows 1.20 -> 1.23 ms), as main's own were with 26
/// KB of float formatting that nothing calls -- where the code lands.
///
/// A row whose latitude alone puts it past a number compares as its
/// distance would, with no trigonometry (`geo::past`): a scan of a million
/// rows by a radius went 136 -> 22 ms.
#[cfg(feature = "geo")]
#[inline(never)]
fn geo_test(t: &Test, v: &Value) -> bool {
    match t {
        Test::Distance {
            to,
            field_first,
            op,
            value,
            call_first,
            ..
        } => {
            let d = match crate::geo::point_in(v) {
                Some(p) => Value::Float(
                    match value.as_f64().and_then(|r| crate::geo::past(p, *to, r)) {
                        Some(floor) => floor,
                        None if *field_first => crate::geo::distance(p, *to),
                        None => crate::geo::distance(*to, p),
                    },
                ),
                None => Value::Null,
            };
            let (l, r) = if *call_first {
                (&d, value)
            } else {
                (value, &d)
            };
            compare(*op, l, r, &|| TextOrder::BYTES)
        }
        Test::Within(_, b) => crate::geo::point_in(v).is_some_and(|p| b.holds(p)),
        _ => false,
    }
}

/// A filter evaluated over `rows` in blocks taken a stride apart, so that
/// the first matches it finds come from across the whole collection rather
/// than its oldest rows: a filter for the newest rows, which sit at the end
/// of the id order, is known to be large as soon as one for rows everywhere
/// -- `recent >= 20` over 200 000 rows, the newest 23%, took 1.67 ms against
/// 1.12 for the same share spread out, and 16.7 before the probe. It can
/// stop at a number of matches and later carry on from where it stopped.
struct FilterProbe {
    rows: Vec<DocId>,
    matched: Vec<DocId>,
    tested: usize,
    /// The next row to test, and the pass it belongs to: pass `p` reads
    /// blocks `p`, `p + PROBE_STRIDE`, `p + 2 * PROBE_STRIDE`, ...
    next: usize,
    pass: usize,
}

/// Rows read in sequence. Blocks rather than single rows a stride apart:
/// reading every 64th row took a scan of the whole set from 17.6 ms to 32.1,
/// because a row read alone is a row the prefetcher did not see coming.
const PROBE_BLOCK: usize = 256;
/// Blocks between two read in the same pass.
const PROBE_STRIDE: usize = 16;

impl FilterProbe {
    fn new(rows: Vec<DocId>) -> FilterProbe {
        FilterProbe {
            rows,
            matched: Vec::new(),
            tested: 0,
            next: 0,
            pass: 0,
        }
    }

    /// Rows that are the answer already, with nothing left to test.
    fn done(rows: Vec<DocId>) -> FilterProbe {
        FilterProbe {
            rows: Vec::new(),
            matched: rows,
            tested: 0,
            next: 0,
            pass: 0,
        }
    }

    /// Tests rows until `cap` have matched or none is left; true when none
    /// is left, which makes `matched` the whole set.
    fn run(&mut self, cap: usize, matches: impl Fn(DocId) -> Result<bool>) -> Result<bool> {
        while self.pass < PROBE_STRIDE {
            while self.next < self.rows.len() {
                if self.matched.len() >= cap {
                    return Ok(false);
                }
                let id = self.rows[self.next];
                self.next += 1;
                if self.next.is_multiple_of(PROBE_BLOCK) {
                    self.next += (PROBE_STRIDE - 1) * PROBE_BLOCK;
                }
                self.tested += 1;
                if matches(id)? {
                    self.matched.push(id);
                }
            }
            self.pass += 1;
            self.next = self.pass * PROBE_BLOCK;
        }
        Ok(true)
    }

    fn into_sorted(self) -> Vec<DocId> {
        let mut ids = self.matched;
        ids.sort_unstable();
        ids
    }
}

/// What an index over several fields answers of a filter: the run of its
/// entries the `and` chain's equalities on its first parts and the
/// comparisons on the part after them name.
struct Composed {
    /// The spans: one, or one for each combination of the elements of the
    /// `in` lists that fix parts.
    spans: Vec<crate::composite::Span>,
    /// How many leading parts an equality or an `in` fixes.
    fixed: usize,
    /// Whether an `in` fixed one, making several spans.
    listed: bool,
    /// Which of the fixed parts an `in` fixed, a bit each: they hold
    /// several values, which an `order` on them puts in order.
    inlisted: u8,
    /// Whether the part after the fixed ones is narrowed by a range.
    ranged: bool,
    /// Whether the spans are the filter's whole answer: every term of it
    /// one the index said exactly, and no row of the index apart.
    exact: bool,
}

/// The most spans the `in` lists over an index's parts make together, past
/// which the lists are tested row by row: each span is two searches.
const MAX_SPANS: usize = 256;

/// The plan of the index over several fields `comp`, `ix`, for `filter`:
/// its first parts fixed by the chain's equalities -- or `in` lists, each
/// element said exactly as a key or none of the list taken -- in order, as
/// far as one is fixed, and the part after them narrowed by the chain's
/// comparisons on it. Every term it did not take is tested row by row.
fn composed(
    comp: &Composite,
    ix: &CompositeIndex,
    filter: Option<&Expr>,
    params: &[Value],
) -> Composed {
    let mut terms = Vec::new();
    if let Some(f) = filter {
        f.conjuncts(&mut terms);
    }
    let mut used = vec![false; terms.len()];
    let mut prefixes: Vec<Vec<u8>> = vec![Vec::new()];
    let (mut fixed, mut listed, mut inlisted) = (0, false, 0u8);
    'parts: for (i, (k, _)) in comp.keys.iter().enumerate() {
        for (j, e) in terms.iter().enumerate() {
            let Some((name, v)) = e.equality_key(params).filter(|_| !used[j]) else {
                continue;
            };
            if let (true, Some(b)) = (name == k, ix.literal(i, v)) {
                for p in prefixes.iter_mut() {
                    p.extend_from_slice(&b);
                }
                used[j] = true;
                fixed += 1;
                continue 'parts;
            }
        }
        for (j, e) in terms.iter().enumerate() {
            let (Some((lhs, items)), false) = (e.in_list(params), used[j]) else {
                continue;
            };
            if !matches!(lhs, Expr::Field(n) if n == k) {
                continue;
            }
            if items.len() * prefixes.len() > MAX_SPANS {
                continue;
            }
            // Every element said exactly, once: two that coerce to one key
            // (`year in [2024, 2024.0]`) would read its span twice.
            let mut parts: Vec<Vec<u8>> = Vec::with_capacity(items.len());
            let mut whole = true;
            for v in items {
                match v.and_then(|v| ix.literal(i, v)) {
                    Some(b) if !parts.contains(&b) => parts.push(b),
                    Some(_) => {}
                    None => {
                        whole = false;
                        break;
                    }
                }
            }
            if !whole {
                continue;
            }
            let mut next = Vec::with_capacity(prefixes.len() * parts.len());
            for p in &prefixes {
                for b in &parts {
                    let mut q = p.clone();
                    q.extend_from_slice(b);
                    next.push(q);
                }
            }
            prefixes = next;
            used[j] = true;
            listed = true;
            inlisted |= 1 << i;
            fixed += 1;
            continue 'parts;
        }
        break;
    }
    let mut range = crate::composite::PartRange {
        lo: std::ops::Bound::Unbounded,
        hi: std::ops::Bound::Unbounded,
    };
    let mut ranged = false;
    if let Some((k, _)) = comp.keys.get(fixed) {
        for (j, e) in terms.iter().enumerate() {
            let Some((name, op, v)) = e.range_key(params).filter(|_| !used[j]) else {
                continue;
            };
            if name == k && ix.narrow(&mut range, fixed, op, v) {
                used[j] = true;
                ranged = true;
            }
        }
    }
    let none = by_kinds(comp, ix, &terms, params, fixed, &mut used, &mut ranged);
    let spans = match none {
        true => Vec::new(),
        false => prefixes
            .iter()
            .map(|p| ix.span(p, fixed, ranged.then_some(&range)))
            .collect(),
    };
    Composed {
        spans,
        fixed,
        listed,
        inlisted,
        ranged,
        exact: used.iter().all(|u| *u) && ix.apart().is_empty(),
    }
}

/// The terms of a [`composed`] plan left untaken that compare a typed part
/// with a value of another kind, true of every value it holds or of none
/// (`by_kind`): what a scoped token's rule ANDs in to hold a claim to its
/// kind (`level > true` beside `level <= $jwt.c`). True, it bounds nothing
/// and is taken where the part is fixed, whose value is one of its kind,
/// or ranged, whose range holds no `null`; false, no row is in the spans,
/// which is the answer: `true`. Left to be tested row by row, it read
/// every row of a span a count was answered from -- a scoped count over 5
/// 000 of 200 000 rows took 285 us where the server token's took 0.85,
/// and takes 1.3 now; over 500 of 20 000, 31 us -> 1.4. Natively alone,
/// as `by_kind` is.
#[cfg(not(target_arch = "wasm32"))]
fn by_kinds(
    comp: &Composite,
    ix: &CompositeIndex,
    terms: &[&Expr],
    params: &[Value],
    fixed: usize,
    used: &mut [bool],
    ranged: &mut bool,
) -> bool {
    let mut none = false;
    for (j, e) in terms.iter().enumerate() {
        let Some((name, op, v)) = e.range_key(params).filter(|_| !used[j]) else {
            continue;
        };
        let Some(i) = comp.keys.iter().position(|(k, _)| k == name) else {
            continue;
        };
        match ix.part_type(i).and_then(|ty| by_kind(&ty, op, v)) {
            Some(false) => {
                none = true;
                used[j] = true;
                *ranged |= i == fixed;
            }
            Some(true) if i <= fixed => {
                used[j] = true;
                *ranged |= i == fixed;
            }
            _ => {}
        }
    }
    none
}

#[cfg(target_arch = "wasm32")]
fn by_kinds(
    _: &Composite,
    _: &CompositeIndex,
    _: &[&Expr],
    _: &[Value],
    _: usize,
    _: &mut [bool],
    _: &mut bool,
) -> bool {
    false
}

/// Whether `order`, over a run of `comp`'s entries whose first `fixed`
/// parts the run fixes, is the run's order -- forwards, or every part
/// reversed -- and the part after the last it reads: what a walk of the
/// run takes. `None` where it sorts. A part an equality fixes orders
/// nothing; one an `in` fixes (`inlisted`, a bit a part) holds several
/// values, which the walk of each span does not put in order.
fn walks(
    comp: &Composite,
    fixed: usize,
    inlisted: u8,
    order: &[Sort],
    schema: &Schema,
) -> Option<(bool, usize)> {
    let (mut next, mut back) = (fixed, None);
    for s in order {
        match comp.keys[..fixed].iter().position(|(k, _)| *k == s.field) {
            Some(i) if inlisted & (1 << i) == 0 => continue,
            Some(_) => return None,
            None => {}
        }
        let (k, desc) = comp.keys.get(next)?;
        // The index holds its field's order, a collation's or the bytes':
        // a key in another one sorts.
        let own = schema.field(k).and_then(|f| f.collate);
        if *k != s.field || s.collate.is_some_and(|x| Some(x) != own) {
            return None;
        }
        let rev = s.asc == *desc;
        if *back.get_or_insert(rev) != rev {
            return None;
        }
        next += 1;
    }
    back.map(|b| (b, next))
}

/// Whether the `and` chain of `filter` names `field` -- an equality, an
/// `in`, a comparison: what an index over several fields whose first part
/// it is could answer anything of. Asked before the index is reached for,
/// so a read it could not help neither builds one nor, pinned, meets one.
fn names_first(filter: Option<&Expr>, params: &[Value], field: &str) -> bool {
    let mut terms = Vec::new();
    if let Some(f) = filter {
        f.conjuncts(&mut terms);
    }
    terms.iter().any(|e| match e {
        Expr::In(lhs, _) | Expr::InParam(lhs, _) => {
            matches!(lhs.as_ref(), Expr::Field(n) if n == field)
        }
        e => e.range_key(params).is_some_and(|(n, ..)| n == field),
    })
}

/// How `explain` says what a plan of an index over several fields reads:
/// `the index on (owner, created desc), owner fixed, a range on created`.
fn composed_text(comp: &Composite, p: &Composed) -> String {
    let mut s = format!("the index on ({})", comp.keys_text());
    if p.fixed > 0 {
        s.push_str(", ");
        for (i, (k, _)) in comp.keys[..p.fixed].iter().enumerate() {
            if i > 0 {
                s.push_str(", ");
            }
            s.push_str(k);
        }
        s.push_str(" fixed");
        if p.listed {
            s.push_str(&format!(", {} spans", p.spans.len()));
        }
    }
    if p.ranged {
        s.push_str(", a range on ");
        s.push_str(&comp.keys[p.fixed].0);
    }
    s
}

/// The range a filter's comparisons put on an ordered field, and whether
/// every one of them could be said as a key. A comparison the key space
/// cannot express exactly -- `price < 12.5` on an `int` field -- is left out
/// of the range, which then only narrows, and the filter is evaluated.
fn sorted_range(
    fd: &crate::schema::Field,
    field: &str,
    f: &Expr,
    params: &[Value],
) -> Option<(SortRange, bool)> {
    let ty = &fd.ty;
    let mut ranges = Vec::new();
    f.conjunct_ranges(params, &mut ranges);
    let mut range = SortRange::all(fd.collate);
    let (mut any, mut exact) = (false, true);
    for (name, op, v) in ranges {
        if name != field {
            continue;
        }
        match SortedIndex::bound(ty, fd.case_fold(), v) {
            Some(key) => {
                range.narrow(op, key);
                any = true;
            }
            // An int no float holds, against floats: between two keys.
            None => match beside(ty, v) {
                Some((below, above)) => {
                    range.narrow_beside(op, below, above);
                    any = true;
                }
                None => match by_kind(ty, op, v) {
                    Some(true) => {}
                    Some(false) => {
                        range.close(ty);
                        any = true;
                    }
                    None => exact = false,
                },
            },
        }
    }
    any.then_some((range, exact))
}

/// The keys either side of an int no float holds, against a `float` field
/// or a json path ([`SortedIndex::beside`]). Natively alone, as `by_kind`:
/// the browser module tests such a comparison row by row, as it did; with
/// these and the composite's (`CompositeIndex::beside`) it was 960 bytes
/// larger.
#[cfg(not(target_arch = "wasm32"))]
fn beside(ty: &DataType, v: &Value) -> Option<(crate::sorted::Key, crate::sorted::Key)> {
    SortedIndex::beside(ty, v)
}

#[cfg(target_arch = "wasm32")]
fn beside(_: &DataType, _: &Value) -> Option<(crate::sorted::Key, crate::sorted::Key)> {
    None
}

/// What a comparison of a typed field with a value of another kind is of
/// every row ([`SortedIndex::by_kind`]): true, no bound; false, no row.
/// Natively alone: what writes such a literal is a scoped token's rule
/// (`fennec_http::access`), which the browser module has none of, and there
/// it was 611 bytes; it evaluates such a comparison row by row, as before.
#[cfg(not(target_arch = "wasm32"))]
fn by_kind(ty: &DataType, op: CmpOp, v: &Value) -> Option<bool> {
    SortedIndex::by_kind(ty, op, v)
}

#[cfg(target_arch = "wasm32")]
fn by_kind(_: &DataType, _: CmpOp, _: &Value) -> Option<bool> {
    None
}

/// The field `e` holds to the edge below a text that reads as a time,
/// `x >= "" or x >= "<text>"`: what a scoped token's rule ANDs in beside
/// `x <= $jwt.until` (`fennec_http::access`), whose claim a time compares
/// with as the time it reads and a text as the text it is. No two
/// comparisons ANDed said both -- an int and a time order alike against
/// every value but such a text -- so it is an `or`, true of every text by
/// the first and of every time from the second's on.
#[cfg(not(target_arch = "wasm32"))]
fn kind_split(e: &Expr) -> Option<&str> {
    let Expr::Or(a, b) = e else {
        return None;
    };
    match (a.as_ref(), b.as_ref()) {
        (Expr::Cmp(CmpOp::Ge, x, t), Expr::Cmp(CmpOp::Ge, y, u)) => {
            match (&**x, &**t, &**y, &**u) {
                (
                    Expr::Field(f),
                    Expr::Lit(Value::Text(t)),
                    Expr::Field(g),
                    Expr::Lit(Value::Text(_)),
                ) if f == g && t.is_empty() => Some(f),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Whether [`kind_split`] is in `e`'s conditions.
#[cfg(not(target_arch = "wasm32"))]
fn kind_splits(e: &Expr) -> bool {
    match e {
        Expr::Or(..) if kind_split(e).is_some() => true,
        Expr::And(a, b) | Expr::Or(a, b) => kind_splits(a) || kind_splits(b),
        Expr::Not(a) => kind_splits(a),
        _ => false,
    }
}

#[cfg(target_arch = "wasm32")]
fn kind_splits(_: &Expr) -> bool {
    false
}

/// Each [`kind_split`] in `e` made the side its field's declared type
/// reads: a `timestamp` field's values are times, which no text but one
/// reading as a time ranks with, so the second; any other field's -- a
/// json one's among them, whose times are their ISO texts -- are no
/// time, and every one the second takes the first takes too, `""` being
/// below every text. Either way the same rows, `null`s left out by both,
/// and a comparison an ordered index says as a key, where the `or` was
/// tested row by row through every row of its range.
#[cfg(not(target_arch = "wasm32"))]
fn fold_kinds(e: &mut Expr, schema: &Schema) {
    if let Some(f) = kind_split(e) {
        let time = schema.field(f).is_some_and(|f| f.ty == DataType::Timestamp);
        if let Expr::Or(a, b) = std::mem::replace(e, Expr::Lit(Value::Null)) {
            *e = if time { *b } else { *a };
        }
        return;
    }
    match e {
        Expr::And(a, b) | Expr::Or(a, b) => {
            fold_kinds(a, schema);
            fold_kinds(b, schema);
        }
        Expr::Not(a) => fold_kinds(a, schema),
        _ => {}
    }
}

/// Sort keys: a field position (`None` for `id`), whether it ascends, how
/// its text is compared -- its collation, its fold -- and the keys past the
/// field of a path into a json one.
type OrderKey = (Option<usize>, bool, TextOrder, Option<Box<str>>);

/// The key `s` names in `schema`. `collate` is refused on anything but text:
/// on a number it would claim an order it does not change. `owner` goes in
/// front of the field's name in an error -- `reviews.` for a `lookup`'s.
fn order_key(schema: &Schema, s: &Sort, owner: &str) -> Result<OrderKey> {
    let f = &s.field;
    let (pos, keys) = match f == "id" {
        true => (None, None),
        false => {
            let (p, keys) = source_or_err(schema, f, owner)?;
            (Some(p), keys.map(Box::from))
        }
    };
    if let Some(c) = s.collate {
        let ty = match (pos, &keys) {
            // A path's values have no type: a text among them orders in
            // the collation, and the rest as they always do.
            (_, Some(_)) => &DataType::Text,
            (Some(p), None) => &schema.fields[p].ty,
            (None, _) => &DataType::Int,
        };
        if !collatable(ty) {
            return Err(Error::Query(format!(
                "`collate {}` orders text; `{owner}{f}` is {}",
                c.name(),
                ty.name()
            )));
        }
    }
    // A field in a collation orders in it unless the query names one, and
    // a `nocase` one by its fold whatever the collation.
    let field = match pos.filter(|_| keys.is_none()) {
        Some(p) => schema.fields[p].text_order(),
        None => TextOrder::BYTES,
    };
    let order = TextOrder {
        coll: s.collate.or(field.coll),
        fold: field.fold,
    };
    Ok((pos, s.asc, order, keys))
}

/// The order `order` asks for between two rows' keys, before any tie-break.
/// One copy for each of its callers (`FOR`: [`order_rows`]'s 0, 1
/// [`order_first`]'s and 2 the sample's a budget is told by), so that each is
/// compiled into its own: with one for all an order by a text took 2% more
/// instructions, and told to be in line, 5% more cycles.
fn rank<const FOR: u8>(keys: &[OrderKey], a: &[Value], b: &[Value]) -> Ordering {
    #[cfg(test)]
    tests::RANKED.with(|n| n.set(n.get() + 1));
    for (i, (_, asc, text, _)) in keys.iter().enumerate() {
        let o = match text.is_bytes() {
            true => a[i].cmp_value(&b[i]),
            false => text.compare_values(&a[i], &b[i]),
        };
        if o != Ordering::Equal {
            return if *asc { o } else { o.reverse() };
        }
    }
    Ordering::Equal
}

/// `ids` in the order `keys` ask for, the first `k` of them.
///
/// Every key is read whatever `k` is -- the first twenty cannot be known
/// without looking at all of them -- so the cost follows the number of
/// matches, not the limit; only an ordered index would change that. What `k`
/// buys is the sort: the rows past it are partitioned away in linear time.
/// Over a million rows `order created desc limit 20` went 49.4 -> 28.4 ms,
/// and most of that was not the sort but the one small `Vec` each row used to
/// hold its keys, now a single flat buffer.
///
/// A streaming heap of `k` rows would have kept the buffer out of memory,
/// and was measured: 77 ms on the same query. `created` grows with the id,
/// so under `desc` every row beats the ones kept and the heap sifts on every
/// row -- and "the latest twenty" is the ordering asked for most.
fn order_ids(store: &Store, ids: &[DocId], keys: &[OrderKey], k: usize) -> Result<Vec<DocId>> {
    if k == 0 {
        return Ok(Vec::new());
    }
    let n = keys.len();
    let mut flat: Vec<Value> = Vec::with_capacity(ids.len() * n);
    // The read stays inline: behind a closure returning `Result<Value>` the
    // same query measured 39 ms.
    for &id in ids {
        for (pos, _, _, path) in keys {
            flat.push(match (pos, path) {
                (None, _) => Value::Int(id as i64),
                (Some(p), None) => store.read_field(id, *p)?.unwrap_or(Value::Null),
                (Some(p), Some(k)) => store.read_path(id, *p, k)?.unwrap_or(Value::Null),
            });
        }
    }
    let unfolded: Vec<OrderKey>;
    let keys = match keys.iter().any(|k| k.2.fold.is_some()) {
        false => keys,
        true => {
            unfolded = folded_keys(&mut flat, keys);
            &unfolded
        }
    };
    let idx = order_rows(&flat, n, ids.len(), keys, k, true);
    Ok(idx.into_iter().map(|i| ids[i]).collect())
}

/// [`order_ids`], or [`order_ids_passing`] where a field an order reads is
/// past a dropped place, picked once a query at the call. Not inside
/// `order_ids`: any test or copy beside its loop there -- a loop of its
/// own, a generic copy, a call out of line -- moved its registers and took
/// 1 to 11 instructions a row from every other collection's order.
#[inline(always)]
fn order_ids_of(c: &Collection, ids: &[DocId], keys: &[OrderKey], k: usize) -> Result<Vec<DocId>> {
    let store = &c.store;
    // By a few numbers a row holds 48 bytes and less, and keeps its loop.
    #[cfg(not(target_arch = "wasm32"))]
    let long = keys.iter().any(|(at, _, _, path)| {
        path.is_some() || at.is_some_and(|p| !weigh::is_short(&c.schema.fields[p].ty))
    });
    // All of the rows' values are under [`ROOM`]: held at once, as they were.
    #[cfg(not(target_arch = "wasm32"))]
    let large = long && store.live_bytes().saturating_mul(keys.len()) > ROOM;
    // A budget is told a path's walk, and charged what the keys take held
    // and compared.
    #[cfg(not(target_arch = "wasm32"))]
    let cut = (large || keys.len() > 4) && in_part(ids.len(), keys.len(), k, large);
    #[cfg(not(target_arch = "wasm32"))]
    if cut || long && call::is_held() {
        let passes = keys.iter().any(|k| k.0.is_some_and(|p| store.passes(p)));
        return match passes {
            false => order_first(ids, keys, (k, cut), &mut |run, flat| {
                read_keys::<false>(store, run, keys, flat)
            }),
            true => order_first(ids, keys, (k, cut), &mut |run, flat| {
                read_keys::<true>(store, run, keys, flat)
            }),
        };
    }
    #[cfg(not(target_arch = "wasm32"))]
    if keys
        .iter()
        .any(|(p, _, _, path)| path.is_none() && p.is_some_and(|p| store.passes(p)))
    {
        return order_ids_passing(store, ids, keys, k);
    }
    order_ids(store, ids, keys, k)
}

/// The values of `keys` in rows `ids`, a row's after a row's, put after
/// `flat`'s: [`order_ids`]'s loop, for [`order_first`].
#[cfg(not(target_arch = "wasm32"))]
#[inline(always)]
fn read_keys<const PASSES: bool>(
    store: &Store,
    ids: &[DocId],
    keys: &[OrderKey],
    flat: &mut Vec<Value>,
) -> Result<()> {
    for &id in ids {
        for (pos, _, _, path) in keys {
            flat.push(match (pos, path) {
                (None, _) => Value::Int(id as i64),
                (Some(p), None) if PASSES => {
                    store.read_field_in::<true>(id, *p)?.unwrap_or(Value::Null)
                }
                (Some(p), None) => store.read_field(id, *p)?.unwrap_or(Value::Null),
                (Some(p), Some(k)) => read_source(store, id, (*p, Some(k)))?,
            });
        }
    }
    Ok(())
}

/// [`order_ids`] where a field read is past a dropped place: each `null`
/// passed by its byte ([`Store::read_field_in`]), a call into the skip a
/// row saved. Not in the browser module, which holds one copy of the
/// reader.
#[cfg(not(target_arch = "wasm32"))]
#[inline(never)]
fn order_ids_passing(
    store: &Store,
    ids: &[DocId],
    keys: &[OrderKey],
    k: usize,
) -> Result<Vec<DocId>> {
    if k == 0 {
        return Ok(Vec::new());
    }
    let n = keys.len();
    let mut flat: Vec<Value> = Vec::with_capacity(ids.len() * n);
    for &id in ids {
        for (pos, _, _, path) in keys {
            flat.push(match (pos, path) {
                (None, _) => Value::Int(id as i64),
                (Some(p), None) => store.read_field_in::<true>(id, *p)?.unwrap_or(Value::Null),
                (Some(p), Some(k)) => store.read_path(id, *p, k)?.unwrap_or(Value::Null),
            });
        }
    }
    let unfolded: Vec<OrderKey>;
    let keys = match keys.iter().any(|k| k.2.fold.is_some()) {
        false => keys,
        true => {
            unfolded = folded_keys(&mut flat, keys);
            &unfolded
        }
    };
    let idx = order_rows(&flat, n, ids.len(), keys, k, true);
    Ok(idx.into_iter().map(|i| ids[i]).collect())
}

/// The bytes of keys put in order with every row's held, and past which a
/// page's are cut to its own before their rows are ([`order_first`]).
#[cfg(not(target_arch = "wasm32"))]
const ROOM: usize = 8 << 20;

/// Whether a page of `k` of `rows` rows is put in order with fewer than all
/// of them held ([`order_first`]): cut to the page at [`few`] of them, where
/// three times as many are to come. A page of a tenth of the rows took 4 to 8%
/// more instructions cut so than put in order whole.
fn is_cut(rows: usize, k: usize) -> bool {
    rows / 4 > few(k)
}

/// The rows held before a page of `k` is cut to: four pages of them, and as
/// many reads.
fn few(k: usize) -> usize {
    k.saturating_add(READ).saturating_mul(4)
}

/// Whether a page of `k` of `rows` rows by `n` keys is put in order with a
/// part of them held: where what a key holds is `long` -- a text, an
/// expression's value, more than [`ROOM`] of them in all -- or the keys alone
/// are past it, and a part is enough.
#[cfg(not(target_arch = "wasm32"))]
fn in_part(rows: usize, n: usize, k: usize, long: bool) -> bool {
    rows / 24 > k && long || is_cut(rows, k) && rows.saturating_mul(32 * n) > ROOM
}

/// Whether whatever `e` makes is a number or a truth, held in the 32 bytes
/// of any value: a sum with a number in it is one or refused.
#[cfg(not(target_arch = "wasm32"))]
fn is_number(schema: &Schema, e: &Expr) -> bool {
    use crate::query::ArithOp;
    match e {
        Expr::Lit(v) => matches!(v, Value::Int(_) | Value::Float(_) | Value::Bool(_)),
        Expr::Field(f) => match schema.field(f) {
            Some(f) => weigh::is_short(&f.ty),
            None => f == "id",
        },
        Expr::Arith(ArithOp::Add, a, b) => is_number(schema, a) || is_number(schema, b),
        Expr::Param(_) | Expr::Call(..) => false,
        _ => true,
    }
}

/// The rows whose keys are read between two looks at how long they are.
const READ: usize = 1024;

/// The bytes `of`'s values hold beside themselves.
#[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
#[inline]
fn outside(of: &[Value]) -> usize {
    let short = |v: &Value| {
        use Value::{Bool, Float, Int, Null, Timestamp};
        matches!(v, Bool(_) | Int(_) | Float(_) | Timestamp(_) | Null)
    };
    let mut n = 0;
    for v in of {
        match v {
            Value::Text(t) => n += t.len(),
            v if short(v) => {}
            v => n += weigh::bytes(v),
        }
    }
    n
}

/// The first `k` of `ids` in the order of `keys`, whose values `read` puts
/// after one another, a row's after a row's: what [`order_rows`] picks out
/// of every row's keys, with those of a few pages held where all of them
/// were -- a hundred keys over a million rows grew a server by more than 3
/// GB for a page of ten. Past four pages of rows the page is picked out of
/// what is held and the rest let go of, and from then on a row that comes
/// after the page's last is let go of as it is read: one comparison, where
/// picking the page out of every row takes three. Where most rows come
/// before it -- the newest first, by a key that ends in a text -- none is
/// asked, and the page is picked again only once [`ROOM`] is full: once four
/// pages, a page of a hundred thousand took half as many instructions again.
/// The rows held stay in the order they came, so a tie is broken as it was,
/// by the place a row came in. Not `cut`, every row's keys are held and put in
/// order at once, as [`order_ids`] does, a budget told what that takes.
#[cfg(not(target_arch = "wasm32"))]
#[allow(clippy::type_complexity)]
#[inline(never)]
fn order_first(
    ids: &[DocId],
    keys: &[OrderKey],
    (k, cut): (usize, bool),
    read: &mut dyn FnMut(&[DocId], &mut Vec<Value>) -> Result<()>,
) -> Result<Vec<DocId>> {
    if k == 0 {
        return Ok(Vec::new());
    }
    let n = keys.len();
    let unfolded = match keys.iter().any(|k| k.2.fold.is_some()) {
        true => Some(folded_keys(&mut [], keys)),
        false => None,
    };
    let by = unfolded.as_deref().unwrap_or(keys);
    #[cfg(feature = "statements")]
    let mut told = call::is_held().then(|| call::Ordered::new(ids.len(), k));
    // As many as may be held before a page is picked, whose memory is the
    // process's once it is written: a list grown to them was copied each time.
    let room = match cut && is_cut(ids.len(), k) {
        true => ids.len().min((ROOM / (32 * n)).max(few(k)) + READ),
        false => ids.len(),
    };
    let mut flat: Vec<Value> = Vec::with_capacity(room * n);
    let mut kept: Vec<DocId> = Vec::with_capacity(room);
    // The place of the page's last row once it is picked, and the rows held
    // before the next is.
    let (mut last, mut most) = (None, few(k));
    // The bytes past the values themselves, and the rows read at a time.
    let (mut long, mut step) = (0usize, 64);
    // What a row's take, about, counted in one read of sixteen where no
    // budget asks: 58 instructions a row of two keys, 4% of an order by a
    // number first.
    let (mut each, mut reads) = (0usize, 0usize);
    let every = match call::is_held() {
        true => 1,
        false => 16,
    };
    let mut rest = ids;
    while !rest.is_empty() {
        let (next, after) = rest.split_at(rest.len().min(step));
        rest = after;
        let at = flat.len();
        read(next, &mut flat)?;
        let bytes = match reads.is_multiple_of(every) {
            true => outside(&flat[at..]),
            false => each * next.len(),
        };
        (each, reads) = (bytes / next.len(), reads + 1);
        #[cfg(feature = "statements")]
        if let Some(o) = &mut told {
            o.compared(&flat, keys, (next.len(), bytes), rest.is_empty())?;
        }
        step = match bytes {
            0..=0x10_0000 => (step * 2).min(READ),
            _ => (step / 2).max(1),
        };
        if unfolded.is_some() {
            fold_keys(&mut flat[at..], keys);
        }
        match last {
            Some(end) => {
                let mut to = kept.len();
                for (i, &id) in next.iter().enumerate() {
                    let from = at + i * n;
                    let row = &flat[from..from + n];
                    if rank::<1>(by, row, &flat[end..end + n]) != Ordering::Less {
                        continue;
                    }
                    for j in 0..n {
                        flat.swap(to * n + j, from + j);
                    }
                    kept.push(id);
                    to += 1;
                }
                flat.truncate(to * n);
                let new = to - at / n;
                long += match every {
                    1 => outside(&flat[at..]),
                    _ => each * new,
                };
                if new > next.len() / 2 {
                    (last, most) = (None, usize::MAX);
                }
            }
            None => {
                kept.extend_from_slice(next);
                long += bytes;
            }
        }
        let held = long + std::mem::size_of_val(&flat[..]);
        #[cfg(feature = "statements")]
        if let Some(o) = &mut told {
            o.held(held)?;
        }
        let whole = kept.len() < most && held < ROOM;
        let soon = kept.len() < k.saturating_mul(4) || rest.len() < kept.len() / 2;
        if !cut || whole || soon {
            continue;
        }
        // The page picked out of what is held, not put in order, and each
        // of its rows moved down to its place.
        let mut first = order_rows(&flat, n, kept.len(), by, k, false);
        let end = first[k - 1];
        first.sort_unstable();
        last = Some(first.partition_point(|&i| i < end) * n);
        for (to, &from) in first.iter().enumerate().filter(|(to, from)| to != *from) {
            kept[to] = kept[from];
            for j in 0..n {
                flat.swap(to * n + j, from * n + j);
            }
        }
        kept.truncate(k);
        flat.truncate(k * n);
        (long, most) = (outside(&flat), few(k));
    }
    let first = order_rows(&flat, n, kept.len(), by, k, true);
    Ok(first.into_iter().map(|i| kept[i]).collect())
}

/// The `nocase` keys' texts in `flat`, rows of `keys.len()`, made their
/// folds, once a row, and the keys that order them -- by their bytes or
/// their collation, the fold done. Compared by their folds as they were,
/// two texts were folded again at every comparison, and an order of 100 000
/// rows by a name, a third past ASCII, took 8.6 -> 17.4 ms; this is 16.2.
/// A pass of its own after the reading, so that an order over no `nocase`
/// key reads as it did: asked of each value as it was read, the browser
/// module's scan with an order went 1.76 -> 1.85 ms (`make wasm-speed`).
#[inline(never)]
fn folded_keys(flat: &mut [Value], keys: &[OrderKey]) -> Vec<OrderKey> {
    fold_keys(flat, keys);
    let mut out = Vec::with_capacity(keys.len());
    for (p, asc, t, path) in keys {
        let t = TextOrder {
            coll: t.coll,
            fold: None,
        };
        out.push((*p, *asc, t, path.clone()));
    }
    out
}

/// Each text of `flat`, rows of `keys`' values, that has a fold made it.
/// The browser module, which folds from one place, keeps it there.
#[cfg_attr(target_arch = "wasm32", inline(always))]
fn fold_keys(flat: &mut [Value], keys: &[OrderKey]) {
    let mut scratch = String::new();
    for (i, v) in flat.iter_mut().enumerate() {
        if let (Some(f), Value::Text(t)) = (keys[i % keys.len()].2.fold, v) {
            // Folded into the text the value before was read into, which
            // this one's then is: no text made for it.
            scratch.clear();
            crate::case::fold_into(t, f, &mut scratch);
            std::mem::swap(t, &mut scratch);
        }
    }
}

/// The first `k` of `count` rows, each `n` keys wide in `flat`, in the
/// order `keys` ask for: `order` over documents, and over the groups of an
/// aggregate -- one function, so the browser module holds one sort for both.
/// Where `sorted` is false they are those rows in no order, but the last.
fn order_rows(
    flat: &[Value],
    n: usize,
    count: usize,
    keys: &[OrderKey],
    k: usize,
    sorted: bool,
) -> Vec<usize> {
    let row = |i: usize| &flat[i * n..i * n + n];
    // Ties fall back to the position the row came in, which is what the
    // stable sort this replaced gave them: a selection is not stable, and a
    // page must not change with the plan.
    let cmp = |a: &usize, b: &usize| rank::<0>(keys, row(*a), row(*b)).then(a.cmp(b));
    let mut idx: Vec<usize> = (0..count).collect();
    if k == 0 {
        return Vec::new();
    }
    if k < idx.len() {
        idx.select_nth_unstable_by(k - 1, cmp);
        idx.truncate(k);
    }
    if sorted {
        idx.sort_unstable_by(cmp);
    }
    idx
}

/// The query vector of `near` or `rerank` over `field`, each component a
/// number an `f32` holds, as a vector field takes one
/// ([`crate::value::held`]): `1e39`, read as an `f32`'s infinity, or a
/// `NaN` handed over as bits, made every distance an infinity or a `NaN`,
/// which ranked the rows as their bits fell. A vector a row holds is
/// measured as it is (`near` ranks the rows of a file an earlier build
/// wrote one into).
fn near_vector(v: Value, field: &str) -> Result<Vec<f32>> {
    let v = near_floats(v)?;
    match crate::value::held(&v, VecPrec::F32) {
        true => Ok(v),
        false => Err(query_unheld(&v, field)),
    }
}

/// [`crate::value::unheld`]'s refusal of a query vector, its field named:
/// "the query vector for `embed`, element 3: a vector's component is ...".
/// Out of line, on the refusal alone.
#[cold]
#[inline(never)]
fn query_unheld(v: &[f32], field: &str) -> Error {
    match crate::value::unheld(v, VecPrec::F32) {
        Error::Type(m) => Error::Type(crate::declared::cat(&[
            "the query vector for `",
            field,
            "`, ",
            &m,
        ])),
        e => e,
    }
}

/// The query vector's `f32`s. Three forms are accepted, none of them
/// silently mangled.
///
/// The text form (`near embed '[1,2,3]'`) is pgvector's notation, and a
/// string is what most clients send. On the parameter path the same
/// value was already parsed into a list; on the literal path it stayed
/// `text` and raised a type error.
fn near_floats(v: Value) -> Result<Vec<f32>> {
    let items = match v {
        Value::Vector(v) => return Ok(v),
        Value::List(items) => items,
        // Untrimmed: the reader steps over the spaces `trim` would, and a
        // refusal's byte is then the text's as written.
        Value::Text(s) => match crate::json::parse(&s) {
            // The JSON parser already reduces a numeric array to a vector;
            // a mixed array comes back as a list and is checked below.
            Ok(Value::Vector(v)) => return Ok(v),
            Ok(Value::List(items)) => items,
            // A number past a float's range, named in the range's words as
            // every reader names one (`num::past_range`), never "unparseable
            // text": the text is a vector's, one of its numbers no float.
            Err(Error::Query(m)) if crate::num::past_range(&m) => {
                return Err(Error::Type(format!("the near vector: {m}")))
            }
            _ => {
                return Err(Error::Type(format!(
                    "near expects a vector, unparseable text: {s}"
                )))
            }
        },
        other => {
            return Err(Error::Type(format!(
                "near expects a vector, found {}",
                other.type_name()
            )))
        }
    };
    // A non-numeric component used to silently become 0.0: a result that
    // corrupts the distance without erroring, the worst kind of wrong answer.
    Value::floats(&items).map_err(|i| {
        Error::Type(format!(
            "non-numeric value in the near vector: {}",
            i.type_name()
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::{wider, Places};

    thread_local! {
        /// The comparisons [`rank`](super::rank) made on this thread.
        pub(super) static RANKED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    /// A page is put in order with a part of its rows held at the
    /// comparisons it takes with all of them, a fifth more where each comes
    /// before the last and nowhere twice as many, however deep the page is:
    /// put in order again after each run of rows, a deep one took half as
    /// many instructions again.
    #[test]
    fn a_page_in_order_is_picked_once() {
        use super::*;
        const ROWS: usize = 200_000;
        let ids: Vec<DocId> = (1..=ROWS as DocId).collect();
        let by: [OrderKey; 1] = [(None, true, TextOrder::BYTES, None)];
        // Every 7 919th of them, a prime; as they are; and the last first.
        let ways: [fn(usize) -> usize; 3] = [|i| i * 7919 % ROWS, |i| i, |i| ROWS - i];
        let ranked = |run: &mut dyn FnMut() -> Vec<DocId>| {
            RANKED.set(0);
            (run(), RANKED.get())
        };
        for way in ways {
            let key = |id: DocId| Value::Text(format!("{:0100}", way(id as usize - 1)));
            for k in [1, 20, 1_020, 5_020, 11_000, 50_020, ROWS - 3] {
                let (whole, most) = ranked(&mut || {
                    let flat: Vec<Value> = ids.iter().map(|&id| key(id)).collect();
                    let first = order_rows(&flat, 1, ROWS, &by, k, true);
                    first.into_iter().map(|i| ids[i]).collect()
                });
                let (page, asked) = ranked(&mut || {
                    let read = &mut |run: &[DocId], flat: &mut Vec<Value>| {
                        flat.extend(run.iter().map(|&id| key(id)));
                        Ok(())
                    };
                    order_first(&ids, &by, (k, true), read).unwrap()
                });
                assert!(page == whole, "{k}");
                assert!(asked <= most + most / 5, "{k}: {asked} for {most}");
            }
        }
    }

    /// A list that repeats a value reads its bucket once more at the most,
    /// however often it holds it, and answers what it does once: laid down
    /// each time, a thousand of one that half a million rows hold were 4 GB
    /// of ids. Counted by the room the ids took.
    #[test]
    fn a_value_repeated_in_a_list_reads_its_bucket_once() {
        use super::*;
        use crate::schema::Field;
        let mut db = Database::new();
        let mut k = Field::new("k", DataType::Text);
        k.index = IndexKind::HASH;
        db.execute(&Statement::CreateCollection {
            schema: Schema::new("t", vec![k]).unwrap(),
            if_not_exists: false,
        })
        .unwrap();
        let text = |s: &str| Expr::Lit(Value::Text(s.into()));
        let docs = (0..3_000).map(|i| vec![("k".into(), text(&format!("k{}", i % 3)))]);
        db.execute(&Statement::Put {
            collection: "t".into(),
            docs: docs.collect(),
            docs_param: None,
            insert: true,
            if_absent: false,
            else_set: None,
            require: None,
            pick: None,
        })
        .unwrap();
        let c = db.collection("t").unwrap();
        let ask = |keys: &[&str]| {
            let items = keys.iter().map(|k| text(k)).collect();
            let f = Expr::In(Box::new(Expr::Field("k".into())), items);
            let found = db.filter_candidates(c, &f, &[], usize::MAX).unwrap();
            let (ids, whole) = found.unwrap();
            assert!(whole);
            ids
        };
        for some in [
            &["k1"][..],
            &["k1", "none"],
            &["k2", "k0"],
            &["k0", "k1", "k2"],
        ] {
            let once = ask(some);
            for times in [2, 3, 4, 5, 9, 2_000] {
                let ids = ask(&some.repeat(times));
                assert_eq!(ids, once, "{some:?} {times}");
                // Every row, then each bucket once more, doubled.
                assert!(
                    ids.capacity() <= 4 * 3_000,
                    "{some:?} {times}: {}",
                    ids.capacity()
                );
            }
        }
    }

    /// A record's length is a varint whose tenth byte holds its 64th bit
    /// alone, read so by a judgment's look at a head and by the stream's
    /// reader (`fennec verify`, a replica's copied image): `u64::MAX`
    /// reads -- a head past the bytes, a record running past the end -- and
    /// a tenth byte of 2, whose bits past the 64th were dropped, is no
    /// head and a bad length, as an eleventh byte is.
    #[test]
    fn a_length_s_tenth_byte_holds_its_64th_bit_alone() {
        use super::*;
        let head = |last: u8| {
            let mut b = vec![REC_CREATE | CHECKED, 1];
            b.extend([0xff; 9]);
            b.push(last);
            b
        };
        assert!(matches!(head_at(&head(1), 0, true), Head::Past));
        assert!(matches!(head_at(&head(2), 0, true), Head::No));
        assert!(matches!(head_at(&head(1)[..11], 0, true), Head::Past));
        #[cfg(feature = "std-fs")]
        {
            let read = |last: u8| {
                let file = [&MAGIC[..], &head(last)].concat();
                check_reader(&mut &file[..]).unwrap_err().to_string()
            };
            assert!(
                read(1).contains("runs past the end of the file"),
                "{}",
                read(1)
            );
            assert!(read(2).contains("has a bad length"), "{}", read(2));
        }
    }

    /// The paths an expression names are looked up once they are many, each
    /// found where it was put.
    #[test]
    fn many_paths_are_placed() {
        let names: Vec<String> = (0..1000).map(|i| format!("k{i}")).collect();
        let mut paths = super::Paths::default();
        for _ in 0..2 {
            for (i, n) in names.iter().enumerate() {
                assert_eq!(paths.at((3, n)), i);
            }
        }
        assert_eq!(paths.at((4, "k0")), 1000);
        assert_eq!(paths.list.len(), 1001);
        assert_eq!(paths.placed.as_ref().map(|p| p.len()), Some(1001));
        assert_eq!((paths.of((3, "k7")), paths.of((4, "k7"))), (Some(7), None));
    }

    /// A path set into a json field is put in place as the field's value
    /// copied, set into and made JSON's whole would be, and refused so.
    #[test]
    fn a_member_is_put_in_place_as_the_whole_was() {
        use super::*;
        use crate::schema::Field;
        let schema = Schema::new("t", vec![Field::new("j", DataType::Json)]).unwrap();
        let nested = |n: usize| (0..n).fold(Value::Int(1), |v, _| Value::List(vec![v]));
        let json = |t: &str| crate::json::parse(t).unwrap();
        let deep = |n: usize| vec!["a"; n].join(".");
        let mut paths: Vec<String> = ["a", "a.b", "a.b.c", "z.y", "m"].map(String::from).into();
        paths.extend((60..67).map(deep));
        let held = [
            "null",
            "1",
            "[1]",
            "{}",
            r#"{"a":1,"n":[2]}"#,
            r#"{"a":{"b":{}},"x":null}"#,
        ];
        let mut values: Vec<Value> = (0..68).map(nested).collect();
        values.extend([
            Value::Null,
            Value::Text("t".into()),
            Value::Float(f64::NAN),
            Value::Timestamp(5),
            Value::Bytes(vec![1]),
            Value::Vector(vec![1.0]),
            Value::Object(vec![
                ("b".into(), Value::Int(1)),
                ("a".into(), Value::Timestamp(1)),
            ]),
        ]);
        let (mut took, mut refused) = (0, 0);
        for whole in held.map(json) {
            for keys in &paths {
                for v in &values {
                    let mut was = whole.clone();
                    let was = (schema.path_of(&format!("j.{keys}")).map(|_| ()))
                        .and_then(|()| was.set_path("j", keys, v.clone()))
                        .and_then(|()| was.coerce(&DataType::Json).map_err(|e| in_field("j", e)));
                    let mut doc = Document {
                        id: 1,
                        fields: Vec::new(),
                    };
                    doc.set("j", whole.clone());
                    let now = set_field(&schema, &mut doc, &format!("j.{keys}"), v.clone());
                    let now = now.map(|()| doc.get("j").cloned().unwrap());
                    match was.is_ok() {
                        true => took += 1,
                        false => refused += 1,
                    }
                    let (now, was) = (format!("{now:?}"), format!("{was:?}"));
                    assert!(
                        now == was,
                        "{} at {:.20}: {now:.200} for {was:.200}",
                        v.type_name(),
                        keys
                    );
                }
            }
        }
        assert!(took > 100 && refused > 100, "{took} {refused}");
    }

    /// A page put in order holds its own keys and a run of rows', whatever
    /// its keys are: a hundred expressions, a text field, a text worked out,
    /// down as up, where every one of 20 000 rows' was held.
    #[test]
    fn a_page_in_order_holds_a_run_of_rows() {
        use super::*;
        use crate::schema::Field;
        let mut db = Database::new();
        let fields = vec![
            Field::new("n", DataType::Int),
            Field::new("s", DataType::Text),
        ];
        db.execute(&Statement::CreateCollection {
            schema: Schema::new("t", fields).unwrap(),
            if_not_exists: false,
        })
        .unwrap();
        const ROWS: i64 = 20_000;
        for i in 0..ROWS {
            let s = format!("{:05}{}", i * 7919 % ROWS, "x".repeat(1019));
            let put = Statement::Put {
                collection: "t".into(),
                docs: vec![vec![
                    ("n".into(), Expr::Lit(Value::Int(i))),
                    ("s".into(), Expr::Lit(Value::Text(s))),
                ]],
                docs_param: None,
                insert: false,
                if_absent: false,
                else_set: None,
                require: None,
                pick: None,
            };
            db.execute(&put).unwrap();
        }
        let key = |e: Expr, asc: bool| Sort {
            field: String::new(),
            asc,
            collate: None,
            expr: Some(e),
        };
        let field = |f: &str| Expr::Field(f.into());
        let plus = |i: i64| {
            let (n, i) = (Box::new(field("n")), Box::new(Expr::Lit(Value::Int(i))));
            Expr::Arith(crate::query::ArithOp::Add, n, i)
        };
        let named = |asc| Sort {
            field: "s".into(),
            expr: None,
            ..key(field("s"), asc)
        };
        let upper = |asc| key(Expr::Call("upper".into(), vec![field("s")]), asc);
        let hundred: Vec<Sort> = (0..100).map(|i| key(plus(i), true)).collect();
        // 20 MB of texts and 64 of numbers, of which a run is 4 MB and what
        // is read before its length is looked at.
        for (order, all) in [
            (vec![named(true)], 20 << 20),
            (vec![named(false), named(true)], 40 << 20),
            (vec![upper(true)], 20 << 20),
            (vec![upper(false)], 20 << 20),
            (hundred, 64_000_000),
        ] {
            let get = Statement::Select(Select {
                collection: "t".into(),
                order,
                project: Some(vec!["id".into()]),
                limit: Some(Count::N(10)),
                ..Select::default()
            });
            let held = crate::store::peak(|| {
                db.query(&get, &[]).unwrap();
            });
            assert!(held < all / 2, "{held} of {all}: {get:?}");
        }
    }

    /// An `and` of more terms than [`MAX_EXPR_DEPTH`](super::MAX_EXPR_DEPTH)
    /// is bound as written, its tests as deep as its tree: laid out as a
    /// chain, 4 096 terms written as a tree 12 levels deep were a test
    /// 4 096 deep, and 65 536 of them -- 786 KB of text -- ended a
    /// connection's 8 MiB in `Filter::test`. Answered alike either way.
    #[test]
    fn an_and_past_the_limit_is_bound_as_written() {
        use super::*;
        use crate::schema::Field;
        fn tree(k: u32, leaf: &dyn Fn() -> Expr) -> Expr {
            match k {
                0 => leaf(),
                _ => Expr::And(Box::new(tree(k - 1, leaf)), Box::new(tree(k - 1, leaf))),
            }
        }
        let eq = || {
            Expr::Cmp(
                CmpOp::Eq,
                Box::new(Expr::Field("n".into())),
                Box::new(Expr::Lit(Value::Int(1))),
            )
        };
        // The depth of a test down its left side, walked in a loop.
        fn spine(mut t: &Test) -> usize {
            let mut d = 0;
            while let Test::And(a, _) | Test::Or(a, _) = t {
                (d, t) = (d + 1, a);
            }
            d
        }
        std::thread::Builder::new()
            .stack_size(8 << 20)
            .spawn(move || {
                let mut db = Database::new();
                let schema = Schema::new("t", vec![Field::new("n", DataType::Int)]).unwrap();
                db.execute(&Statement::CreateCollection {
                    schema,
                    if_not_exists: false,
                })
                .unwrap();
                let ctx = EvalCtx {
                    params: &[],
                    registry: &db.registry,
                    clock: db.clock,
                };
                let c = db.collection("t").unwrap();
                // 512 terms laid out, a chain; 513 as written.
                let chain =
                    (1..MAX_EXPR_DEPTH).fold(eq(), |a, _| Expr::And(Box::new(a), Box::new(eq())));
                assert_eq!(
                    spine(&Filter::new(c, &chain, &ctx).root),
                    MAX_EXPR_DEPTH - 1
                );
                let written = tree(12, &eq);
                assert_eq!(spine(&Filter::new(c, &written, &ctx).root), 12);
                let get = |f: Expr| {
                    Statement::Select(Select {
                        collection: "t".into(),
                        filter: Some(f),
                        ..Select::default()
                    })
                };
                db.execute(&Statement::Put {
                    collection: "t".into(),
                    docs: vec![vec![("n".into(), Expr::Lit(Value::Int(1)))]],
                    docs_param: None,
                    insert: true,
                    if_absent: false,
                    else_set: None,
                    require: None,
                    pick: None,
                })
                .unwrap();
                for k in [12, 16] {
                    let Ok(Response::Rows(rs)) = db.query(&get(tree(k, &eq)), &[]) else {
                        panic!("rows")
                    };
                    assert_eq!(rs.rows.len(), 1, "{k}");
                }
            })
            .unwrap()
            .join()
            .unwrap();
    }

    /// A `required` level keyed by the first level's `id` keeps no answer:
    /// each order leads to its own lines, so an entry an order past 64 of
    /// them was a map as long as the collection, built under the read lock
    /// and never read back. Under a field the orders share, the one place
    /// is kept and the rest answered from it.
    #[test]
    fn a_required_level_keeps_nothing_where_no_two_rows_share_a_key() {
        use super::*;
        use crate::schema::Field;
        let mut db = Database::new();
        for (name, fields) in [
            ("o", vec![Field::new("k", DataType::Int)]),
            (
                "l",
                vec![
                    Field::new("o", DataType::Int).indexed(IndexKind::HASH),
                    Field::new("v", DataType::Int),
                ],
            ),
        ] {
            db.execute(&Statement::CreateCollection {
                schema: Schema::new(name, fields).unwrap(),
                if_not_exists: false,
            })
            .unwrap();
        }
        let int = |n: i64| Expr::Lit(Value::Int(n));
        let put = |db: &mut Database, c: &str, docs: Vec<Vec<(String, Expr)>>| {
            db.execute(&Statement::Put {
                collection: c.into(),
                docs,
                docs_param: None,
                insert: false,
                if_absent: false,
                else_set: None,
                require: None,
                pick: None,
            })
            .unwrap();
        };
        // 50 orders, each `k` the first's id, and 100 lines each.
        let orders = (1..=50).map(|i| vec![("id".into(), int(i)), ("k".into(), int(1))]);
        put(&mut db, "o", orders.collect());
        let lines = (0..5_000).map(|i| vec![("o".into(), int(i / 100 + 1)), ("v".into(), int(i))]);
        put(&mut db, "l", lines.collect());
        let kept = |db: &Database, parent: &str| {
            let sel = Select {
                collection: "o".into(),
                count: true,
                lookup: Some(Lookup {
                    collection: "l".into(),
                    on: vec!["o".into()],
                    parent: vec![parent.into()],
                    filter: Some(Expr::Cmp(
                        CmpOp::Lt,
                        Box::new(Expr::Field("v".into())),
                        Box::new(int(0)),
                    )),
                    required: true,
                    ..Lookup::default()
                }),
                ..Select::default()
            };
            MEMO_KEPT.with(|n| n.set(0));
            let Ok(Response::Rows(rs)) = db.query(&Statement::Select(sel), &[]) else {
                panic!("rows")
            };
            assert_eq!(rs.rows[0].values, [Value::Int(0)], "{parent}");
            MEMO_KEPT.with(|n| n.get())
        };
        assert_eq!(kept(&db, "id"), 0);
        assert_eq!(kept(&db, "k"), 1);
    }

    /// Places stay ascending and once each, in place up to four and in a
    /// `Vec` past them, and go back in place as a `retain` leaves four.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn places_are_ascending_once_each_in_place_or_spilled() {
        let mut p = Places::default();
        for i in [3, 1, 3, 0, 2] {
            p.note(i);
        }
        assert_eq!(*p, [0, 1, 2, 3]);
        assert!(p.more.is_empty());
        p.note(9);
        p.note(5);
        assert_eq!(*p, [0, 1, 2, 3, 5, 9]);
        assert!(!p.more.is_empty());
        p.retain(&|i| i != 5 && i != 0);
        assert_eq!(*p, [1, 2, 3, 9]);
        assert!(p.more.is_empty());
        p.retain(&|i| i > 2);
        assert_eq!(*p, [3, 9]);
        p.note(4);
        assert_eq!(*p, [3, 4, 9]);
        assert_eq!(p, Places::from(&[9, 4, 3][..]));
        p.retain(&|_| false);
        assert!(p.is_empty());
    }

    /// The beam widened past tombstones saturates at the most a `usize`
    /// holds: `ef 4294967295` is all a wasm32 build's holds, and one
    /// tombstone more wrapped the sum to a beam of none, or panicked in a
    /// debug build.
    #[test]
    fn a_beam_widened_at_the_edge_saturates() {
        assert_eq!(wider(usize::MAX, 10, 3), usize::MAX);
        assert_eq!(wider(usize::MAX - 1, 10, 1), usize::MAX);
        assert_eq!(wider(10, usize::MAX, 1), usize::MAX);
        // Below the edge, the sum.
        assert_eq!(wider(100, 10, 3), 103);
        assert_eq!(wider(5, 10, 3), 13);
    }

    /// A walk makes each record of the head it judged (`Rec::framed`), and
    /// `record_at` of a head it reads, in a copy of its own: the two make
    /// the same record of every head, each width of claim and a checked
    /// record too short for its claim and sum among them. Such a record
    /// holds nothing and is summed by nothing, whatever its bytes -- here
    /// the sum of its head, which a sum read at its body's start takes --
    /// so that no sum is read or written where none is (`put_sum`, the
    /// fuzzer's first finding).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_walk_makes_each_record_as_record_at_does_and_a_short_one_holds_nothing() {
        use super::{checked_kind, crc32c, head, record_at, resum_all, Walk};
        use super::{MAGIC, REC_CREATE, REC_DATA, REC_SEQ, SUM};
        let mut file = MAGIC.to_vec();
        // The counter's head at the front.
        file.push(REC_SEQ);
        file.extend(1..=16u8);
        // Each record and whether it holds.
        let mut holds = vec![true];
        for (kind, cid, len) in [(REC_DATA, 3, 5), (REC_CREATE, 300, 200)] {
            let (h, n) = head(kind, cid, len);
            file.extend_from_slice(&h[..n]);
            file.extend((0..len).map(|i| i as u8));
            holds.push(true);
        }
        for w in 1..=4 {
            // Whole: a body, a claim of `w` bytes, and the sum of them all.
            let body = b"checked";
            let (h, n) = head(checked_kind(REC_DATA, w), 7, body.len() + w + SUM);
            let at = file.len();
            file.extend_from_slice(&h[..n]);
            file.extend_from_slice(body);
            file.extend((1..=w).map(|i| i as u8));
            let sum = crc32c(0, &file[at..]);
            file.extend_from_slice(&sum.to_le_bytes());
            holds.push(true);
            // Too short for its claim and sum, by every length that is.
            for len in 0..w + SUM {
                let (h, n) = head(checked_kind(REC_DATA, w), 7, len);
                let sum = crc32c(0, &h[..n]).to_le_bytes();
                file.extend_from_slice(&h[..n]);
                file.extend((0..len).map(|i| sum.get(i).copied().unwrap_or(0xaa)));
                holds.push(false);
            }
        }
        let fields = |r: &super::Rec<'_>| {
            let body = r.body.to_vec();
            (r.kind, r.cid, r.at, r.body_at, body, r.claim_at, r.sum_at)
        };
        let mut walk = Walk::new(&file, MAGIC.len());
        let (mut pos, mut i) = (MAGIC.len(), 0);
        while let Some(walked) = walk.next().unwrap() {
            let read = record_at(&file, &mut pos).unwrap();
            assert_eq!(fields(&walked), fields(&read), "record {i}");
            assert_eq!(walk.pos, pos, "record {i}");
            assert_eq!(walked.holds(&file), holds[i], "walked, record {i}");
            assert_eq!(read.holds(&file), holds[i], "read, record {i}");
            i += 1;
        }
        assert!(!walk.torn);
        assert_eq!((pos, i), (file.len(), holds.len()));
        // The whole checked records summed again, as they were; the short
        // ones not at all.
        let mut summed = file.clone();
        assert_eq!(resum_all(&mut summed), 4);
        assert!(summed == file);
    }

    /// A land naming one spill twice is refused by the load and by a walk
    /// of the file's tail, as its parts are read ([`land_parts`]): no
    /// writer names a spill more than once, nor out of the order the block
    /// wrote them (`handover::land_record`). Taken, the load replayed the
    /// spill's frames once for each name and counted its writes as often --
    /// the change counter past the writes the file holds, and a count no
    /// longer held to the file's bytes -- and the walk of the tail sent a
    /// replica the spill's frames that many times in the one block.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_land_naming_a_spill_twice_is_refused() {
        use super::*;
        use crate::schema::Field;
        let schema = Schema::new("t", vec![Field::new("n", DataType::Int)]).unwrap();
        let mut file = MAGIC.to_vec();
        file.extend_from_slice(&framed(REC_CREATE, 1, &schema.encode()));
        // A spill of one write: a delete of id 1.
        let mut spill = Vec::new();
        frame_into(&mut spill, REC_DATA, 1, &[OP_DEL, 1, 0]);
        let at = file.len();
        file.extend_from_slice(&framed(REC_SPILL, 0, &spill));
        let body_at = record_at(&file, &mut { at }).unwrap().body_at as u64;
        let landed = |names: u64| {
            let mut body = Vec::new();
            put_uvarint(&mut body, names);
            for _ in 0..names {
                put_uvarint(&mut body, body_at);
                put_uvarint(&mut body, spill.len() as u64);
            }
            let mut file = file.clone();
            file.extend_from_slice(&framed(REC_LAND, 0, &body));
            file
        };
        // The writes the tail's walk reads from `at`, by their last numbers.
        let lasts = |file: &[u8], at: TailAt| {
            let (mut p, mut o, mut l) = (at, Vec::new(), Vec::new());
            let keep = &mut |_: u64| true;
            tail_read(file, &mut p, u64::MAX, usize::MAX, keep, &mut o, &mut l).map(|()| l)
        };
        // Named once: the create and the delete, the two writes it holds.
        let once = landed(1);
        let mut db = Database::new();
        db.load(&once).unwrap();
        assert_eq!(db.change_seq(), 2);
        let at = tail_find(&once, 2).unwrap().unwrap();
        assert_eq!(lasts(&once, at).unwrap(), [2]);
        // Named twice: refused, where the load counted three writes and
        // the walk sent the delete twice, its last write 3.
        let twice = landed(2);
        let named = |r: Result<()>| match r {
            Err(Error::Corrupt(m)) => m.contains("names a spill twice"),
            _ => false,
        };
        assert!(named(Database::new().load(&twice).map(|_| ())));
        assert!(named(tail_find(&twice, 2).map(|_| ())));
        assert!(named(lasts(&twice, at).map(|_| ())));
    }

    /// A land naming its spills out of the order the block wrote them in
    /// is refused as one naming a spill twice is ([`land_parts`]): taken,
    /// the load replayed the spills in the land's order, so of two puts of
    /// one row the earlier won -- the file opened with the row as its
    /// first write left it, at the change number of its second.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_land_naming_spills_out_of_their_order_is_refused() {
        use super::*;
        use crate::schema::Field;
        let schema = Schema::new("t", vec![Field::new("n", DataType::Int)]).unwrap();
        let mut file = MAGIC.to_vec();
        file.extend_from_slice(&framed(REC_CREATE, 1, &schema.encode()));
        // Two spills, each a put of row 1: n = 1, then n = 2.
        let mut spills = Vec::new();
        for n in [1, 2] {
            let doc = Document {
                id: 1,
                fields: vec![("n".into(), Value::Int(n))],
            };
            let mut spill = Vec::new();
            let put = Store::frame(OP_PUT, 1, &Store::encode_doc(&schema, &doc));
            frame_into(&mut spill, REC_DATA, 1, &put);
            let at = file.len();
            file.extend_from_slice(&framed(REC_SPILL, 0, &spill));
            let body_at = record_at(&file, &mut { at }).unwrap().body_at as u64;
            spills.push((body_at, spill.len() as u64));
        }
        let landed = |order: [usize; 2]| {
            let mut body = Vec::new();
            put_uvarint(&mut body, 2);
            for i in order {
                put_uvarint(&mut body, spills[i].0);
                put_uvarint(&mut body, spills[i].1);
            }
            let mut file = file.clone();
            file.extend_from_slice(&framed(REC_LAND, 0, &body));
            file
        };
        let lasts = |file: &[u8], at: TailAt| {
            let (mut p, mut o, mut l) = (at, Vec::new(), Vec::new());
            let keep = &mut |_: u64| true;
            tail_read(file, &mut p, u64::MAX, usize::MAX, keep, &mut o, &mut l).map(|()| l)
        };
        // In the order written: the second put is the row, at change 3.
        let in_turn = landed([0, 1]);
        let mut db = Database::new();
        db.load(&in_turn).unwrap();
        assert_eq!(db.change_seq(), 3);
        let n = db.collection("t").unwrap().store.read_field(1, 0).unwrap();
        assert_eq!(n, Some(Value::Int(2)));
        let at = tail_find(&in_turn, 2).unwrap().unwrap();
        assert_eq!(lasts(&in_turn, at).unwrap(), [3]);
        // The other way round: refused, where main opened the file at
        // change 3 with n = 1.
        let reversed = landed([1, 0]);
        let named = |r: Result<()>| match r {
            Err(Error::Corrupt(m)) => m.contains("out of the order it was written in"),
            _ => false,
        };
        assert!(named(Database::new().load(&reversed).map(|_| ())));
        assert!(named(tail_find(&reversed, 2).map(|_| ())));
        assert!(named(lasts(&reversed, at).map(|_| ())));
    }
}

/// Whether a side file a swap renames in is an image whole: its own file,
/// declared last, so no line of the engine moves.
#[cfg(not(target_arch = "wasm32"))]
mod whole;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use whole::not_whole;
