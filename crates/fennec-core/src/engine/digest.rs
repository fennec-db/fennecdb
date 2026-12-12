//! What a database holds, summed: for each collection its rows and the
//! wrapping sum of a hash of each row's id and document
//! ([`Database::digest`]), which two copies of one lineage at one change
//! answer alike, whatever order their rows were written in, compacted or
//! not. A copy is otherwise held by its position alone -- its lineage, its
//! change and each record's sum -- and a copy that holds another row there
//! -- an install that reads its image otherwise, an `apply` that lands a
//! record wrong, a compact that drops a row -- says nothing.
//!
//! Each row's hash is added rather than XORed: two rows hashing alike
//! cancel under XOR, and a collection holding a document twice under two
//! ids, its id left out of the hash, would sum as one holding neither. A
//! sum is a multiset's: it tells a row missing, written over or there
//! twice. It is no proof against someone making two copies sum alike on
//! purpose -- the hash is not keyed -- but a copy gone wrong by accident.
//!
//! Made on demand, by a walk of the stored documents on a pin
//! ([`super::Pinned::digest`]): kept up to date at every write instead,
//! each `put` would hash its document and take the old row's out, which a
//! file would have to keep and an open rebuild (`docs/design/replication.md`,
//! *A state digest*, measures what that costs a write).
//!
//! Not in the browser module: nothing there asks it, and compiled in it
//! moved no code byte but reordered the module's functions, 55 bytes more
//! under brotli, past what its budget had left.

use super::Database;
use crate::codec::{skip_field, skip_passing, TAG_NULL};
use crate::error::Result;
use crate::schema::Schema;
use crate::value::DocId;

/// A collection's rows and their digest ([`Database::digest`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Digest {
    /// The rows the collection holds.
    pub rows: u64,
    /// The wrapping sum of each row's [`row_hash`].
    pub sum: u64,
}

impl Database {
    /// Each collection's [`Digest`], in the order they were made: what the
    /// database holds as it stands, its schemas, indexes and statements
    /// aside -- derived, or not rows. A server asks it of a pin
    /// ([`Self::pin_digest`]), never under its lock: it reads every
    /// document.
    pub fn digest(&self) -> Result<Vec<(String, Digest)>> {
        let mut buf = Vec::new();
        let mut out = Vec::with_capacity(self.order.len());
        for name in &self.order {
            let Some(c) = self.collections.get(name) else {
                continue;
            };
            let mut d = Digest::default();
            for id in c.store.iter_ids() {
                let Some(payload) = c.store.raw(id)? else {
                    continue;
                };
                d.rows += 1;
                d.sum = d
                    .sum
                    .wrapping_add(row_hash(&c.schema, id, payload, &mut buf)?);
            }
            out.push((name.clone(), d));
        }
        Ok(out)
    }
}

/// The hash of a row: of its id's eight bytes, little-endian, and its
/// document as [`canonical_into`] lays it out, made in `buf`. The hash is
/// [`crate::hll::hash`], every word mixed in by MurmurHash3's finalizer and
/// the whole avalanched -- a value's bytes, `u64`s alone, read
/// little-endian: the same on x86_64, aarch64 and wasm32, as a sketch's
/// has to be wherever it was made. A third beside it and the sync log's
/// would be one more to hold alike everywhere for nothing; the sync log's
/// is behind `std-fs`, and mixes a word by a multiply and a rotate alone.
pub(crate) fn row_hash(
    schema: &Schema,
    id: DocId,
    payload: &[u8],
    buf: &mut Vec<u8>,
) -> Result<u64> {
    buf.clear();
    buf.extend_from_slice(&id.to_le_bytes());
    canonical_into(schema, payload, buf)?;
    Ok(crate::hll::hash(buf))
}

/// `payload`, a document `schema` reads, onto the end of `out` as a write
/// of it lays it out now ([`crate::store::Store::encode_doc`]): each
/// field's value as it is stored, a dropped place before it a `null`, a
/// field the payload ends before -- added after the row was written -- a
/// `null`, and a dropped place past the last field nothing, read without
/// decoding a value. The stored bytes are not one document's alone: a
/// compact takes a dropped place's value out (`schema::reclaim`), a `null`
/// where a field follows and nothing past the last, so a copy that
/// compacted holds the document another holds with the value in it. Every
/// value it keeps is copied as it was written, which a replica's `apply`
/// and an image's install keep too.
pub(crate) fn canonical_into(schema: &Schema, payload: &[u8], out: &mut Vec<u8>) -> Result<()> {
    let (mut pos, mut at) = (0, 0);
    for i in 0..schema.fields.len() {
        let want = schema.place(i);
        while at < want {
            skip_passing(payload, &mut pos)?;
            out.push(TAG_NULL);
            at += 1;
        }
        let from = pos;
        skip_field(payload, &mut pos)?;
        match payload.get(from..pos) {
            Some(value) if !value.is_empty() => out.extend_from_slice(value),
            _ => out.push(TAG_NULL),
        }
        at += 1;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::Field;
    use crate::store::Store;
    use crate::value::{DataType, Document, Value, VecPrec};

    fn schema() -> Schema {
        Schema::new(
            "t",
            vec![
                Field::new("a", DataType::Text),
                Field::new("b", DataType::Int),
                Field::new("v", DataType::Vector(2, VecPrec::F16)),
                Field::new("j", DataType::Json),
            ],
        )
        .unwrap()
    }

    fn doc(a: &str, b: i64) -> Document {
        let mut d = Document::default();
        d.set("a", Value::Text(a.into()));
        d.set("b", Value::Int(b));
        d.set("v", Value::Vector(vec![0.5, -2.0]));
        d.set(
            "j",
            Value::Object(vec![("k".into(), Value::List(vec![Value::Int(1)]))]),
        );
        d
    }

    /// What a write of the document `payload` holds would lay out now.
    fn written(schema: &Schema, payload: &[u8]) -> Vec<u8> {
        Store::encode_doc(schema, &schema.read_doc(1, payload).unwrap())
    }

    fn canonical(schema: &Schema, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        canonical_into(schema, payload, &mut out).unwrap();
        out
    }

    /// A payload a write makes now is laid out as it stands; one written
    /// before a field was added, or a field dropped, as a write of its
    /// document makes it now -- and so is the payload a compact leaves of
    /// it, the dropped value taken out: one document, one layout.
    #[test]
    fn a_document_is_laid_out_as_a_write_of_it_makes_it_now() {
        let sc = schema();
        let payload = Store::encode_doc(&sc, &doc("x", 7));
        assert_eq!(canonical(&sc, &payload), payload);

        // `j` added after the row was written: its payload ends before it.
        let mut short = sc.clone();
        short.fields.pop();
        let early = Store::encode_doc(&short, &doc("x", 7));
        assert!(early.len() < payload.len());
        assert_eq!(canonical(&sc, &early), written(&sc, &early));
        assert_eq!(canonical(&sc, &early), [&early[..], &[TAG_NULL]].concat());

        // `b` dropped, a field after it, and `j` dropped, the last: the
        // value written before each drop read past, and a compact's payload
        // -- a `null` at `b`'s place, nothing at `j`'s -- laid out alike.
        let mut later = sc.clone();
        later.fields.remove(3);
        later.fields.remove(1);
        later.dropped = vec![1, 3];
        let mut reclaimed = Vec::new();
        assert!(crate::schema::reclaim(
            &later.dropped,
            &payload,
            &mut reclaimed
        ));
        assert_ne!(reclaimed, payload);
        assert_eq!(canonical(&later, &payload), written(&later, &payload));
        assert_eq!(canonical(&later, &reclaimed), canonical(&later, &payload));
    }

    /// The hash of a row is the same wherever it is made: its value here
    /// is the value on every target CI tests -- x86_64 and aarch64, whose
    /// `u64` arithmetic and little-endian reads wasm32 shares, its
    /// sketches hashed by this function -- and on every release after,
    /// since a router compares two nodes' digests across an upgrade.
    #[test]
    fn a_rows_hash_is_the_same_everywhere() {
        let sc = schema();
        let mut buf = Vec::new();
        let hash = |id, d: &Document, buf: &mut Vec<u8>| {
            row_hash(&sc, id, &Store::encode_doc(&sc, d), buf).unwrap()
        };
        assert_eq!(hash(1, &doc("x", 7), &mut buf), 12143861333336670111);
        assert_eq!(hash(1 << 40, &doc("", -1), &mut buf), 16717087146666409235);
    }
}
