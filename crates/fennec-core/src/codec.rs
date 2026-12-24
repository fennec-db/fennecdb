//! Our own binary encoder.
//!
//! Why not serde: (1) WASM bundle size, (2) so that segment bytes are
//! *the same on disk as in memory*. The same byte sequence lives both in
//! the file and in the arena; that is why no buffer pool (a database's own
//! copy of the file's pages) is needed -- a read decodes straight off the
//! arena slice.
//!
//! A file's bytes are counted with no sum that can wrap: every one is
//! bounded by a check before it, said beside it, or checked, a length past
//! what the bytes hold refused as [`Error::Corrupt`]
//! (docs/design/conventions.md#arithmetic).

#![deny(clippy::arithmetic_side_effects)]

use crate::error::{Error, Result};
use crate::value::{DataType, Value, VecPrec};

pub const TAG_NULL: u8 = 0;
pub const TAG_BOOL: u8 = 1;
pub const TAG_INT: u8 = 2;
pub const TAG_FLOAT: u8 = 3;
pub const TAG_TEXT: u8 = 4;
pub const TAG_BYTES: u8 = 5;
pub const TAG_VECTOR: u8 = 6;
pub const TAG_LIST: u8 = 7;
/// Half-precision vector. A separate tag, because older files were written
/// with `TAG_VECTOR`: adding a new tag does not break backward compatibility,
/// an old build cannot open a new file (forward incompatibility is inevitable).
pub const TAG_VECTOR_F16: u8 = 8;
/// UTC epoch milliseconds; carries a zigzag varint just like `TAG_INT`.
pub const TAG_TIMESTAMP: u8 = 9;
/// Sparse vector: `[dimension][count]` then the indices, each the distance
/// from the one before -- a SPLADE vector's are close together, and small
/// gaps take a byte each -- then the weights as `f32`.
pub const TAG_SPARSE: u8 = 10;
/// Never a value's: a schema writes it, and the collation's code, before the
/// type of a field whose text orders in that collation (`name text collate
/// tr`). A version that knows no collation meets an unknown type tag and
/// refuses the file, rather than read the field in byte order.
pub const TAG_COLLATED: u8 = 11;
/// Never a value's either: a schema writes it, nameless, where a dropped
/// field's values still are in the documents written before the drop
/// (`Schema::dropped`). A version that knows no drop meets an unknown type
/// tag and refuses the file, rather than read every later field one place
/// early.
pub const TAG_DROPPED: u8 = 12;
/// A JSON object, in a `json` field: `[count]` then each member's key, as
/// a text without its tag, and its value, ascending by key. Not 12, which
/// the schema already writes for a dropped place, nor 11: the two spaces
/// share these numbers, and a reader of either would meet the other's tag
/// at the first damaged byte. A version before objects meets an unknown
/// value tag and refuses the file.
pub const TAG_OBJECT: u8 = 13;
/// Never a value's: the type tag of a `json` field, whose values are any of
/// the tags above. A version that knows no `json` meets an unknown type tag
/// and refuses the schema, and with it the file, before it reads a value.
pub const TAG_JSON: u8 = 14;
/// A point, as a `geo` field's type and as its value: the value is the
/// longitude and the latitude as `f64`s, little-endian, 16 bytes with no
/// length. One number for both, as `TAG_VECTOR` is: a version that knows
/// no point meets an unknown type tag in the schema and refuses the file
/// before it reads a value.
pub const TAG_GEO: u8 = 15;
/// Never a value's: a schema writes it, nameless, one place past its last,
/// before the indexes over several fields (`Schema::composites`). A version
/// that knows none meets an unknown type tag and refuses the file, rather
/// than open it without them -- and take a duplicate a unique one refuses.
pub const TAG_COMPOSITES: u8 = 16;
/// Never a value's: a schema writes it before the type of a text field that
/// compares by its case fold (`email text nocase`), after the collation's
/// tag where it has one. A version that knows no `nocase` meets an unknown
/// type tag and refuses the file, rather than open it comparing the bytes
/// -- and take a second `Alice@x.com` a `@unique` one refuses.
pub const TAG_NOCASE: u8 = 17;
/// Never a value's: a schema writes it, then a `@text` index, before the
/// type of a text field that keeps that index beside its own (`email text
/// @unique @text`), after the tags above where it has them. A version that
/// knows none meets an unknown type tag and refuses the file, rather than
/// open it with one of the two -- and take the duplicate the `@unique`
/// refuses, or answer `match` with nothing.
pub const TAG_BESIDE: u8 = 18;

// ------------------------------------------------------- half precision
//
// IEEE 754 binary16. Our own conversion: `f16` is still unstable (nightly)
// and pulling in a dependency would break the core's `std`-only rule.

/// f32 -> binary16. Rounds to nearest (ties-to-even), saturates to infinity
/// on overflow, preserves the subnormal range.
pub fn f16_from_f32(v: f32) -> u16 {
    let x = v.to_bits();
    let sign = ((x >> 16) & 0x8000) as u16;
    let raw_exp = ((x >> 23) & 0xff) as i32;
    let mant = x & 0x007f_ffff;

    if raw_exp == 0xff {
        // Inf or NaN. Keep NaN's quiet bit, otherwise it becomes infinity.
        return sign | 0x7c00 | if mant != 0 { 0x0200 } else { 0 };
    }
    // `raw_exp` is 0..=254 here, by its mask: `exp` is -112..=142.
    #[allow(clippy::arithmetic_side_effects)]
    let exp = raw_exp - 127 + 15;
    if exp >= 0x1f {
        return sign | 0x7c00;
    }
    if exp <= 0 {
        if exp < -10 {
            return sign; // below even the f16 subnormal range: +-0
        }
        // The implicit 1.
        let m = mant | 0x0080_0000;
        // `exp` is -10..=0 here: `shift` is 14..=24, and neither the mask
        // nor the half below leaves a `u32`.
        #[allow(clippy::arithmetic_side_effects)]
        let shift = (14 - exp) as u32;
        let mut h = (m >> shift) as u16;
        #[allow(clippy::arithmetic_side_effects)]
        let rem = m & ((1u32 << shift) - 1);
        #[allow(clippy::arithmetic_side_effects)]
        let half = 1u32 << (shift - 1);
        if rem > half || (rem == half && h & 1 == 1) {
            // `m >> 14` at most, under `0x400`: a rounding carries into
            // the exponent's first bit at most.
            #[allow(clippy::arithmetic_side_effects)]
            {
                h += 1;
            }
        }
        return sign | h;
    }
    let mut h = ((exp as u16) << 10) | ((mant >> 13) as u16);
    let rem = mant & 0x1fff;
    // If rounding overflows the mantissa it carries into the exponent; correct.
    // The exponent is 1..=30 here: a carry makes `0x7c00` at most.
    if rem > 0x1000 || (rem == 0x1000 && h & 1 == 1) {
        #[allow(clippy::arithmetic_side_effects)]
        {
            h += 1;
        }
    }
    sign | h
}

/// binary16 -> f32. Lossless: the whole f16 range is representable in f32.
pub fn f32_from_f16(h: u16) -> f32 {
    let sign = ((h & 0x8000) as u32) << 16;
    let exp = ((h >> 10) & 0x1f) as u32;
    let mant = (h & 0x03ff) as u32;
    let bits = if exp == 0 {
        if mant == 0 {
            sign
        } else {
            // Subnormal: the value is mant * 2^-24, written as a normal in f32.
            // `mant` is 1..=0x3ff: its top bit `msb` is 0..=9, `e` -24..=-15.
            #[allow(clippy::arithmetic_side_effects)]
            let msb = 31 - mant.leading_zeros();
            #[allow(clippy::arithmetic_side_effects)]
            let e = msb as i32 - 24;
            #[allow(clippy::arithmetic_side_effects)]
            let (biased, up) = ((e + 127) as u32, 23 - msb);
            sign | (biased << 23) | ((mant << up) & 0x007f_ffff)
        }
    } else if exp == 0x1f {
        sign | 0x7f80_0000 | (mant << 13)
    } else {
        // A normal's exponent is 1..=30 here: rebiased, 113..=142.
        #[allow(clippy::arithmetic_side_effects)]
        let biased = exp + 127 - 15;
        sign | (biased << 23) | (mant << 13)
    };
    f32::from_bits(bits)
}

// ---------------------------------------------------------------- varint

pub fn put_uvarint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push((v as u8) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

/// Little-endian `f32`s, as a vector's are written: the store's, and those
/// the browser module is handed beside a query's JSON.
pub fn f32s(raw: &[u8]) -> Vec<f32> {
    let mut v = Vec::with_capacity(raw.len() / 4);
    for chunk in raw.as_chunks::<4>().0 {
        v.push(f32::from_le_bytes(*chunk));
    }
    v
}

/// A varint as [`put_uvarint`] writes it, refused where it runs off the end
/// of `buf` or past 64 bits. A tenth byte holds the 64th bit alone: one
/// above 1 is refused, where its bits past the 64th were dropped -- an
/// encoding no writer makes, which read as a value a shorter one writes.
/// That leaves the loop's test past 63 bits nothing to refuse: natively it
/// bounds the loop, whose ten bytes the compiler lays out in turn (125
/// instructions on aarch64, where a loop took 64 and a test a byte more);
/// built for size, the module keeps a loop, and there it is left out.
pub fn get_uvarint(buf: &[u8], pos: &mut usize) -> Result<u64> {
    let mut result: u64 = 0;
    let mut shift = 0;
    loop {
        let b = *buf
            .get(*pos)
            .ok_or_else(|| Error::Corrupt("varint ended early".into()))?;
        // A tenth byte above 1, one going on to an eleventh among them.
        if shift == 63 && b > 1 {
            return Err(Error::Corrupt("varint overflow".into()));
        }
        // Past the byte `get` found: at most the slice's length.
        #[allow(clippy::arithmetic_side_effects)]
        {
            *pos += 1;
        }
        result |= ((b & 0x7f) as u64) << shift;
        if b & 0x80 == 0 {
            return Ok(result);
        }
        // 56 at most before it: a tenth byte is refused or ends the varint.
        #[allow(clippy::arithmetic_side_effects)]
        {
            shift += 7;
        }
        #[cfg(not(target_family = "wasm"))]
        if shift > 63 {
            return Err(Error::Corrupt("varint overflow".into()));
        }
    }
}

/// A dimension or an index's parameter as [`put_uvarint`] wrote it, read
/// whole into a `usize` or the file refused: `as usize` kept a 32-bit
/// build's low bits of one a 64-bit build wrote, `vector<4294967297>` a
/// vector of one.
pub fn get_usize(buf: &[u8], pos: &mut usize) -> Result<usize> {
    get_within(buf, pos, usize::MAX as u64).map(|n| n as usize)
}

/// A length or a count of what follows, as [`put_uvarint`] wrote it, read
/// whole into a `usize` or the bytes refused, `?` the caller's (with `ok`,
/// `.ok()?`): where a `usize` is narrower than a `u64`, [`get_usize`];
/// `as usize` kept a 32-bit build's low bits, a text of 2^32 + 3 bytes its
/// first 3 and the bytes after them read as the values that follow -- a
/// value the 64-bit builds refuse, read as another by the browser module
/// and armv7's native library. There every site calls `get_usize` where it
/// called `get_uvarint`, and its test is in the module once. In a 64-bit
/// build it is `get_uvarint(..)? as usize` as written, every bit kept:
/// `get_usize` inlined there, its `Result` handed on, moved the callers'
/// stack slots and laid their error paths out anew, and a graph's restore
/// inlined into `load_from` took 48 instructions more (aarch64); as a block
/// with a `let` in each build, `Schema::decode` took a stack slot more.
#[cfg(target_pointer_width = "64")]
macro_rules! len_at {
    ($buf:expr, $pos:expr) => {
        ($crate::codec::get_uvarint($buf, $pos)? as usize)
    };
    ($buf:expr, $pos:expr, ok) => {
        ($crate::codec::get_uvarint($buf, $pos).ok()? as usize)
    };
}
#[cfg(not(target_pointer_width = "64"))]
macro_rules! len_at {
    ($buf:expr, $pos:expr) => {
        $crate::codec::get_usize($buf, $pos)?
    };
    ($buf:expr, $pos:expr, ok) => {
        $crate::codec::get_usize($buf, $pos).ok()?
    };
}
pub(crate) use len_at;

/// A length or a place read off the bytes as a `usize`, `usize::MAX` where
/// it holds more: summed saturating or held to the bytes after it, as every
/// caller does, it is refused as one past the end is, where `as usize` kept
/// a 32-bit build's low bits. A 64-bit build's code is `as usize`'s.
#[inline(always)]
pub(crate) fn saturated(n: u64) -> usize {
    usize::try_from(n).unwrap_or(usize::MAX)
}

/// [`get_uvarint`] held to `most`, the widest a target's `usize` holds, so
/// a test reads it at a wasm32 build's width natively. Refused as a varint
/// past 64 bits is, the one string: its own was 48 bytes of the module.
#[inline]
fn get_within(buf: &[u8], pos: &mut usize, most: u64) -> Result<u64> {
    match get_uvarint(buf, pos)? {
        n if n <= most => Ok(n),
        _ => Err(Error::Corrupt("varint overflow".into())),
    }
}

#[inline]
pub(crate) fn zigzag(v: i64) -> u64 {
    ((v << 1) ^ (v >> 63)) as u64
}

#[inline]
pub(crate) fn unzigzag(v: u64) -> i64 {
    // The sign's mask, all ones for an odd `v`: the algorithm's wrap.
    ((v >> 1) ^ (v & 1).wrapping_neg()) as i64
}

// ---------------------------------------------------------------- values

/// Schema-aware encoding. `vector<N, f16>` fields are written halved, and
/// a `geo` field's point -- `[lon, lat]`, two floats once coerced -- as its
/// two `f64`s under [`TAG_GEO`]; for everything else this is identical to
/// `encode_value`.
pub fn encode_value_as(out: &mut Vec<u8>, v: &Value, ty: Option<&DataType>) {
    match (v, ty) {
        (Value::Vector(vals), Some(DataType::Vector(_, VecPrec::F16))) => {
            out.push(TAG_VECTOR_F16);
            put_uvarint(out, vals.len() as u64);
            for f in vals {
                out.extend_from_slice(&f16_from_f32(*f).to_le_bytes());
            }
        }
        (Value::List(p), Some(DataType::Geo)) => match p.as_slice() {
            [Value::Float(lon), Value::Float(lat)] => {
                out.push(TAG_GEO);
                out.extend_from_slice(&lon.to_le_bytes());
                out.extend_from_slice(&lat.to_le_bytes());
            }
            _ => encode_value(out, v),
        },
        _ => encode_value(out, v),
    }
}

/// A point as a `geo` field holds it once read: `[lon, lat]`.
pub fn geo_value((lon, lat): (f64, f64)) -> Value {
    Value::List(vec![Value::Float(lon), Value::Float(lat)])
}

/// [`encode_value`] of a value a group, a set of distinct values, a facet,
/// a sketch or an index counts by: equal bytes for the values `=` finds
/// equal (`Value::cmp_value`), and only for them. A number as the number
/// it is ([`key_number`]): a whole float, `-0.0` among them, and a time
/// as the int they are -- a json field's `3` and `3.0` one group, as `=`
/// and PostgreSQL's numeric find them, where they were two -- and every
/// `NaN` as one. Written here, a float's bytes put once: a `Value` made
/// again went through `encode_value`'s own match a second time, and a group
/// by a float over a million rows took 1.9% longer that way. Any other
/// value goes through [`encode`] as a key, a list's, an object's and a
/// vector's numbers folded the same way.
#[inline]
pub fn encode_key(out: &mut Vec<u8>, v: &Value) {
    match v {
        Value::Float(f) => key_number(out, *f),
        v => encode::<true>(out, v),
    }
}

/// A float as a key: the int it is where it is a whole one short of 2^63
/// either side (`value::exact_int`), keyed as that int is, and else its
/// bits, every `NaN` as one. `-0.0` is the int 0, so the bits never meet
/// one; past 2^63 no int is the float, and it keeps a key of its own.
#[inline]
fn key_number(out: &mut Vec<u8>, f: f64) {
    if let Some(i) = crate::value::exact_int(f) {
        return key_whole(out, i);
    }
    let f = match f.is_nan() {
        true => f64::NAN,
        false => f,
    };
    // The tag and the bytes in one write: pushed apart, each asking for
    // room, a group by a float field took 0.06% more instructions.
    let mut key = [TAG_FLOAT; 9];
    key[1..].copy_from_slice(&f.to_le_bytes());
    out.extend_from_slice(&key);
}

/// The tag a key files bytes under: `=` finds bytes equal to the text of
/// the same bytes, so those that are one go as a text. Out of line: the
/// UTF-8 test inlined into the key's copy of [`encode`] took a group by an
/// int 0.07% more instructions.
#[inline(never)]
fn key_bytes_tag(b: &[u8]) -> u8 {
    match std::str::from_utf8(b).is_ok() {
        true => TAG_TEXT,
        false => TAG_BYTES,
    }
}

/// [`key_number`]'s whole float, keyed as its int. Out of line: the int's
/// varint inlined beside the float's bytes took a group by a float field,
/// whose floats are rarely whole, 0.5% more instructions.
#[inline(never)]
fn key_whole(out: &mut Vec<u8>, i: i64) {
    out.push(TAG_INT);
    put_uvarint(out, zigzag(i));
}

/// A vector's `f32`s as a key, each the one of those `=` finds equal to
/// it: `-0.0` as `0.0` -- adding `+0.0` turns it into `0.0` and leaves
/// every other float alone -- and every `NaN`, of whatever sign or
/// payload, as `f32::NAN`, which `cmp_value` finds equal to each. A vector
/// is no list (`Value::type_rank`), so its whole numbers stay floats. Out
/// of line: in the key's copy of [`encode`] the loop's constants took two
/// registers more, saved and restored by a key of every kind.
#[inline(never)]
fn key_f32s(out: &mut Vec<u8>, v: &[f32]) {
    for x in v {
        let x = match x.is_nan() {
            true => f32::NAN,
            false => x + 0.0,
        };
        out.extend_from_slice(&x.to_le_bytes());
    }
}

/// A value's encoding, as a record holds it: every float to the bit.
#[inline]
pub fn encode_value(out: &mut Vec<u8>, v: &Value) {
    encode::<false>(out, v)
}

/// [`encode_value`], or as `KEY` [`encode_key`]: each number a list or an
/// object holds keyed as [`key_number`] keys one, a time as its int, bytes
/// that are UTF-8 as that text, a vector's `f32`s folded as [`key_f32s`]
/// folds them. `=` finds `[NaN]`
/// equal to `[-NaN]`, `[-0.0]` to `[0.0]` and `[3]` to `[3.0]`
/// (`Value::cmp_value`), and by their floats' bits a `[float]` field's
/// `@hash` took one of the rows the scan took, a group or a distinct count
/// split them, and `@unique` held both. A copy each, the
/// record's the code it was: a key of an int or a text reaches its arm as
/// before. One copy cost every key: a test of the kind ahead of the float's
/// took a group by a float 0.22% more instructions, after it a group by an
/// int 0.30%, and a flag handed down 0.14% to the int's group and two
/// registers saved to every value a record writes. A sparse vector holds no
/// `NaN` and no zero, and is written as it is either way.
fn encode<const KEY: bool>(out: &mut Vec<u8>, v: &Value) {
    match v {
        Value::Null => out.push(TAG_NULL),
        Value::Bool(b) => {
            out.push(TAG_BOOL);
            out.push(*b as u8);
        }
        Value::Int(i) => {
            out.push(TAG_INT);
            put_uvarint(out, zigzag(*i));
        }
        Value::Timestamp(ms) => {
            out.push(match KEY {
                true => TAG_INT,
                false => TAG_TIMESTAMP,
            });
            put_uvarint(out, zigzag(*ms));
        }
        Value::Float(f) => match KEY {
            true => key_number(out, *f),
            false => {
                out.push(TAG_FLOAT);
                out.extend_from_slice(&f.to_le_bytes());
            }
        },
        Value::Text(s) => {
            out.push(TAG_TEXT);
            put_uvarint(out, s.len() as u64);
            out.extend_from_slice(s.as_bytes());
        }
        Value::Bytes(b) => {
            out.push(match KEY {
                true => key_bytes_tag(b),
                false => TAG_BYTES,
            });
            put_uvarint(out, b.len() as u64);
            out.extend_from_slice(b);
        }
        Value::Vector(v) => {
            out.push(TAG_VECTOR);
            put_uvarint(out, v.len() as u64);
            // f32 LE array: allows zero-copy when read aligned.
            match KEY {
                true => key_f32s(out, v),
                false => {
                    for f in v {
                        out.extend_from_slice(&f.to_le_bytes());
                    }
                }
            }
        }
        Value::List(items) => {
            out.push(TAG_LIST);
            put_uvarint(out, items.len() as u64);
            for it in items {
                encode::<KEY>(out, it);
            }
        }
        Value::Object(members) => {
            out.push(TAG_OBJECT);
            put_uvarint(out, members.len() as u64);
            for (k, v) in members {
                encode_str(out, k);
                encode::<KEY>(out, v);
            }
        }
        Value::Sparse(dim, entries) => {
            out.push(TAG_SPARSE);
            put_uvarint(out, *dim as u64);
            put_uvarint(out, entries.len() as u64);
            // Wrapping, as the reader adds: entries out of order -- a value
            // built by hand, never one a write coerced -- still round-trip.
            let mut last = 0u32;
            for (i, _) in entries {
                put_uvarint(out, i.wrapping_sub(last) as u64);
                last = *i;
            }
            for (_, w) in entries {
                out.extend_from_slice(&w.to_le_bytes());
            }
        }
    }
}

/// How deep a value read off the bytes may nest: a list or an object in one
/// as many levels down as a json value may be written
/// ([`crate::value::MAX_JSON_DEPTH`]), the most any write makes -- a json
/// field's value is held to it as it is written, a typed list's by its type
/// (`Schema::new`, [`DataType::depth`]). Past it the bytes are damage or a
/// file made to hurt, refused ([`Error::Corrupt`]) where they are read and
/// never decoded: the decoder and the skip recurse a level at a time, and a
/// record of 100 000 nested lists, 200 KB, took the stack down -- and the
/// process with it -- on a read of an open file or a replica's apply of its
/// primary's record. A type's lists are held to it too ([`decode_type`]).
pub const MAX_DEPTH: usize = crate::value::MAX_JSON_DEPTH;

/// The refusal past [`MAX_DEPTH`], naming it: a text of its own rather than
/// a `format!`, which the browser module would carry for one number.
#[cold]
#[inline(never)]
fn too_deep() -> Error {
    const _: () = assert!(MAX_DEPTH == 64, "the refusal's text names the limit");
    Error::Corrupt("a value nests more than 64 levels deep".into())
}

#[inline]
pub fn decode_value(buf: &[u8], pos: &mut usize) -> Result<Value> {
    decode_at(buf, pos, 0)
}

/// [`decode_value`] for a value `depth` lists and objects down. The depth
/// is only handed on here: a list's and an object's reads are functions of
/// their own, which alone test and add to it. Tested in these arms, the
/// depth was live across the whole match, and every value paid for it --
/// a row of eight scalars took 1 763 instructions to decode before the
/// bound, 1 779 so and 1 763 this way (a probe of `decode_value` built
/// release with LTO, its retired instructions over 5 million loops).
fn decode_at(buf: &[u8], pos: &mut usize, depth: usize) -> Result<Value> {
    let tag = *buf
        .get(*pos)
        .ok_or_else(|| Error::Corrupt("missing value tag".into()))?;
    // One past a byte the slice holds: at most its length.
    #[allow(clippy::arithmetic_side_effects)]
    {
        *pos += 1;
    }
    match tag {
        TAG_NULL => Ok(Value::Null),
        TAG_BOOL => {
            let b = *buf
                .get(*pos)
                .ok_or_else(|| Error::Corrupt("missing bool".into()))?;
            // Past the byte `get` found.
            #[allow(clippy::arithmetic_side_effects)]
            {
                *pos += 1;
            }
            Ok(Value::Bool(b != 0))
        }
        TAG_INT => Ok(Value::Int(unzigzag(get_uvarint(buf, pos)?))),
        TAG_TIMESTAMP => Ok(Value::Timestamp(unzigzag(get_uvarint(buf, pos)?))),
        TAG_FLOAT => {
            // As `geo_at` reads its words: `try_into().unwrap()` kept a
            // failed conversion's `Debug` formatting in the browser module
            // for a length `take` has already checked.
            let (word, _) = take(buf, pos, 8)?.as_chunks::<8>();
            Ok(Value::Float(f64::from_le_bytes(word[0])))
        }
        TAG_GEO => decode_point(buf, pos, depth),
        TAG_TEXT => {
            let n = len_at!(buf, pos);
            let raw = take(buf, pos, n)?;
            Ok(Value::Text(
                std::str::from_utf8(raw)
                    .map_err(|_| Error::Corrupt("invalid utf8".into()))?
                    .to_string(),
            ))
        }
        TAG_BYTES => {
            let n = len_at!(buf, pos);
            Ok(Value::Bytes(take(buf, pos, n)?.to_vec()))
        }
        // A count of items is multiplied saturating, which `take` refuses as
        // longer than any bytes can be: `n * 4` wrapped in a release build,
        // so a vector declaring 2^62 `f32`s took none of the bytes after it
        // and read as empty, and a half-precision one declaring 2^63 asked
        // for its whole `Vec` -- capacity overflow, a panic -- before any
        // byte was looked for.
        TAG_VECTOR => {
            let n = len_at!(buf, pos);
            Ok(Value::Vector(f32s(take(buf, pos, n.saturating_mul(4))?)))
        }
        TAG_VECTOR_F16 => {
            let n = len_at!(buf, pos);
            let raw = take(buf, pos, n.saturating_mul(2))?;
            let mut v = Vec::with_capacity(n);
            for chunk in raw.as_chunks::<2>().0 {
                v.push(f32_from_f16(u16::from_le_bytes(*chunk)));
            }
            Ok(Value::Vector(v))
        }
        TAG_LIST => decode_list(buf, pos, depth),
        TAG_OBJECT => decode_object(buf, pos, depth),
        TAG_SPARSE => {
            // The dimension and each step are `u32`s as written, read whole
            // or refused: `as u32` read a dimension of 2^32 + 16 as 16.
            let dim = get_within(buf, pos, u32::MAX as u64)? as u32;
            let n = len_at!(buf, pos);
            let mut entries = Vec::with_capacity(n.min(1 << 16));
            let mut at = 0u32;
            for _ in 0..n {
                // Wrapping by design: the encoder's `wrapping_sub` steps.
                at = at.wrapping_add(get_within(buf, pos, u32::MAX as u64)? as u32);
                // Within its dimension, where every write and
                // `sparse::parse` put an entry: past it the bytes are
                // damage, and pgvector's form of one at the last `u32`
                // overflowed its `+ 1` (the fuzzer's `image` target).
                if at >= dim {
                    return Err(Error::Corrupt(
                        "a sparse vector's index is past its dimension".into(),
                    ));
                }
                entries.push((at, 0.0));
            }
            let raw = take(buf, pos, n.saturating_mul(4))?;
            for (e, w) in entries.iter_mut().zip(raw.as_chunks::<4>().0) {
                e.1 = f32::from_le_bytes(*w);
            }
            Ok(Value::Sparse(dim, entries))
        }
        other => Err(Error::Corrupt(format!("unknown value tag {other}"))),
    }
}

/// A list's items, its tag read, `depth` lists and objects down: one level
/// more, held to [`MAX_DEPTH`].
#[inline(never)]
fn decode_list(buf: &[u8], pos: &mut usize, depth: usize) -> Result<Value> {
    if depth >= MAX_DEPTH {
        return Err(too_deep());
    }
    let n = len_at!(buf, pos);
    let mut items = Vec::with_capacity(n.min(4096));
    for _ in 0..n {
        // Under MAX_DEPTH, tested above.
        #[allow(clippy::arithmetic_side_effects)]
        items.push(decode_at(buf, pos, depth + 1)?);
    }
    Ok(Value::List(items))
}

/// A point, its tag read, `depth` lists and objects down: read as the list
/// `[lon, lat]` it is ([`geo_value`]), so one level more, held to
/// [`MAX_DEPTH`] as a list is. Counted as none, a point 64 lists down read
/// as a value 65 levels deep, whose own bytes written back were refused
/// (the fuzzer's `codec` target). A write puts these bytes only as a
/// `geo` field's whole value ([`encode_value_as`]; a `[geo]` field's
/// points go as the lists of two floats they read as), and every field's
/// type counts the point as its level (`DataType::depth`, held by
/// `Schema::new` and by [`decode_type`]), so no value a write made is
/// refused here. A function of its own for the reason [`decode_at`] hands
/// the depth on untested.
#[inline(never)]
fn decode_point(buf: &[u8], pos: &mut usize, depth: usize) -> Result<Value> {
    if depth >= MAX_DEPTH {
        return Err(too_deep());
    }
    Ok(geo_value(geo_at(take(buf, pos, 16)?)))
}

/// An object's members, its tag read, as [`decode_list`] reads a list's.
#[inline(never)]
fn decode_object(buf: &[u8], pos: &mut usize, depth: usize) -> Result<Value> {
    if depth >= MAX_DEPTH {
        return Err(too_deep());
    }
    let n = len_at!(buf, pos);
    let mut members = Vec::with_capacity(n.min(4096));
    for _ in 0..n {
        let k = decode_str(buf, pos)?;
        // Under MAX_DEPTH, tested above.
        #[allow(clippy::arithmetic_side_effects)]
        members.push((k, decode_at(buf, pos, depth + 1)?));
    }
    Ok(Value::Object(members))
}

/// Skips over a value without decoding it. Lets projection move past the
/// fields it does not read without allocating.
#[inline]
pub fn skip_value(buf: &[u8], pos: &mut usize) -> Result<()> {
    skip_at(buf, pos, 0)
}

/// [`skip_value`] for a value `depth` lists and objects down, held to
/// [`MAX_DEPTH`] as [`decode_value`] is: the one copy of the skip a list's
/// and an object's members recurse into.
fn skip_at(buf: &[u8], pos: &mut usize, depth: usize) -> Result<()> {
    skip::<false>(buf, pos, depth)
}

/// [`skip_value`] for a document's field, which skips nothing where the
/// payload has ended: a field added after the document was written is not
/// in it, and reads as `null` (`Schema::read_doc`). The end is told where
/// the tag is looked for anyway -- asked in the loop that skips, as a
/// compare a field more, it took a scan of a million rows by two fields
/// three apart 39.1 -> 40.4 ms -- and a list's items are skipped strictly:
/// one cut short is damage, not a field added. The browser module asks the
/// compare instead: a second copy of the skip was 1.1 KB of it, and its
/// scan of 20 000 rows took as long either way (`make wasm-speed`).
pub fn skip_field(buf: &[u8], pos: &mut usize) -> Result<()> {
    if cfg!(target_arch = "wasm32") {
        if *pos == buf.len() {
            return Ok(());
        }
        return skip_at(buf, pos, 0);
    }
    skip::<true>(buf, pos, 0)
}

/// [`skip_field`] where a dropped place may stand, which every write after
/// the drop and every compact makes a one-byte `null`: a null stepped over
/// by its byte, the call into the skip -- 34 instructions of its frame and
/// its match -- not made. Asked only where a dropped place may stand: by
/// the readers a query picks once for a collection holding one before a
/// field it reads (`Store::read_fields_passing`, a filter's fields and an
/// aggregate's; `Store::read_field_in`, an order's keys), a compare more on
/// every other value they pass, and by `Schema::read_doc` and
/// `read_written` for the dropped places alone. The JSON writer passes a
/// dropped place as any value (`Database::query_json`).
#[inline(always)]
pub fn skip_passing(buf: &[u8], pos: &mut usize) -> Result<()> {
    if buf.get(*pos) == Some(&TAG_NULL) {
        // Past the byte `get` found: at most the slice's length.
        #[allow(clippy::arithmetic_side_effects)]
        {
            *pos += 1;
        }
        return Ok(());
    }
    skip_field(buf, pos)
}

#[inline]
fn skip<const FIELD: bool>(buf: &[u8], pos: &mut usize, depth: usize) -> Result<()> {
    let tag = match buf.get(*pos) {
        Some(&t) => t,
        None if FIELD => return Ok(()),
        None => return Err(Error::Corrupt("missing value tag".into())),
    };
    // One past a byte the slice holds: at most its length.
    #[allow(clippy::arithmetic_side_effects)]
    {
        *pos += 1;
    }
    match tag {
        TAG_NULL => Ok(()),
        // Its byte looked for, as the decoder does: stepped over unseen, a
        // bool the payload ends before left `pos` past the end, and a
        // compact's copy of the bytes it skipped (`schema::reclaim`)
        // sliced past them.
        TAG_BOOL => {
            take(buf, pos, 1)?;
            Ok(())
        }
        TAG_INT | TAG_TIMESTAMP => {
            get_uvarint(buf, pos)?;
            Ok(())
        }
        TAG_FLOAT => {
            take(buf, pos, 8)?;
            Ok(())
        }
        // A level, as the decoder reads it (`decode_point`).
        TAG_GEO => {
            if depth >= MAX_DEPTH {
                return Err(too_deep());
            }
            take(buf, pos, 16)?;
            Ok(())
        }
        TAG_TEXT | TAG_BYTES => {
            let n = len_at!(buf, pos);
            take(buf, pos, n)?;
            Ok(())
        }
        TAG_VECTOR => {
            let n = len_at!(buf, pos);
            take(buf, pos, n.saturating_mul(4))?;
            Ok(())
        }
        TAG_VECTOR_F16 => {
            let n = len_at!(buf, pos);
            take(buf, pos, n.saturating_mul(2))?;
            Ok(())
        }
        TAG_LIST => {
            if depth >= MAX_DEPTH {
                return Err(too_deep());
            }
            let n = get_uvarint(buf, pos)?;
            for _ in 0..n {
                // Under MAX_DEPTH, tested above.
                #[allow(clippy::arithmetic_side_effects)]
                skip_at(buf, pos, depth + 1)?;
            }
            Ok(())
        }
        TAG_OBJECT => {
            if depth >= MAX_DEPTH {
                return Err(too_deep());
            }
            let n = get_uvarint(buf, pos)?;
            for _ in 0..n {
                let k = len_at!(buf, pos);
                take(buf, pos, k)?;
                // Under MAX_DEPTH, tested above.
                #[allow(clippy::arithmetic_side_effects)]
                skip_at(buf, pos, depth + 1)?;
            }
            Ok(())
        }
        TAG_SPARSE => {
            get_uvarint(buf, pos)?;
            let n = len_at!(buf, pos);
            for _ in 0..n {
                get_uvarint(buf, pos)?;
            }
            take(buf, pos, n.saturating_mul(4))?;
            Ok(())
        }
        other => Err(Error::Corrupt(format!("unknown value tag {other}"))),
    }
}

/// The value at `keys` (`source.rank`) inside the value at `at`, read off
/// the bytes into `slot`: each object's members are passed over without
/// decoding until the key -- they are ascending, so a key past it ends the
/// search -- and only the value found is decoded, a text into the text the
/// slot held. `null` where the path leads nowhere. A filter over a path
/// reads it a row at a time, and decoding the object whole, its keys and
/// texts allocated, was most of what such a scan cost.
pub fn decode_path_into(buf: &[u8], at: usize, keys: &str, slot: &mut Value) -> Result<()> {
    decode_path_in::<false>(buf, at, keys, slot, &mut 0)
}

/// [`decode_path_into`], and in units of [`crate::engine`]'s weight what it
/// took: each member passed four, 11 ns, a list or an object of more than 16
/// bytes passed, or one read, one for every two of them, a text one for 64.
#[cfg(feature = "statements")]
pub(crate) fn decode_path_told(
    buf: &[u8],
    at: usize,
    keys: &str,
    slot: &mut Value,
    units: &mut usize,
) -> Result<()> {
    decode_path_in::<true>(buf, at, keys, slot, units)
}

/// The units the value between `from` and `to` takes to walk: a list's or
/// an object's every byte is, and a text's length says where it ends.
#[inline(always)]
fn walk(buf: &[u8], from: usize, to: usize) -> usize {
    match buf.get(from) {
        Some(&TAG_OBJECT | &TAG_LIST) => to.saturating_sub(from) / 2,
        _ => 0,
    }
}

#[inline(always)]
fn decode_path_in<const TOLD: bool>(
    buf: &[u8],
    mut at: usize,
    keys: &str,
    slot: &mut Value,
    units: &mut usize,
) -> Result<()> {
    // Each object walked is a level down, held to `MAX_DEPTH` as the whole
    // value's read is, so a path reads no value that one refuses.
    let mut depth = 0;
    let mut passed = 0usize;
    for k in keys.split('.') {
        if buf.get(at) != Some(&TAG_OBJECT) {
            *slot = Value::Null;
            *units = units.saturating_add(passed);
            return Ok(());
        }
        if depth >= MAX_DEPTH {
            return Err(too_deep());
        }
        // A level under MAX_DEPTH, just tested; past the tag `get` found.
        #[allow(clippy::arithmetic_side_effects)]
        {
            depth += 1;
            at += 1;
        }
        let n = get_uvarint(buf, &mut at)?;
        let mut found = false;
        for _ in 0..n {
            let len = len_at!(buf, &mut at);
            let key = take(buf, &mut at, len)?;
            match key.cmp(k.as_bytes()) {
                std::cmp::Ordering::Less => {
                    let from = at;
                    skip_at(buf, &mut at, depth)?;
                    // No more than twice the bytes passed, as `at` is.
                    #[allow(clippy::arithmetic_side_effects)]
                    if TOLD {
                        passed += 4;
                        // A number's or a short text's tag is not asked.
                        if at - from > 16 {
                            passed += walk(buf, from, at);
                        }
                    }
                }
                std::cmp::Ordering::Equal => {
                    found = true;
                    break;
                }
                std::cmp::Ordering::Greater => break,
            }
        }
        if !found {
            *slot = Value::Null;
            *units = units.saturating_add(passed);
            return Ok(());
        }
    }
    if TOLD {
        *units = units.saturating_add(passed);
    }
    match (buf.get(at), slot) {
        (Some(&TAG_TEXT), Value::Text(s)) => {
            // Past the tag `get` found.
            #[allow(clippy::arithmetic_side_effects)]
            {
                at += 1;
            }
            decode_text_into(buf, &mut at, s)?;
            if TOLD {
                *units = units.saturating_add(s.len() / 64);
            }
            Ok(())
        }
        (_, slot) => {
            let from = at;
            *slot = decode_at(buf, &mut at, depth)?;
            if TOLD {
                let copied = at.saturating_sub(from) / 64;
                *units = units.saturating_add(copied.max(walk(buf, from, at)));
            }
            Ok(())
        }
    }
}

/// [`decode_path_into`], the value handed back.
pub fn decode_path(buf: &[u8], at: usize, keys: &str) -> Result<Value> {
    let mut v = Value::Null;
    decode_path_into(buf, at, keys, &mut v)?;
    Ok(v)
}

#[inline]
fn take<'a>(buf: &'a [u8], pos: &mut usize, n: usize) -> Result<&'a [u8]> {
    let end = pos
        .checked_add(n)
        .ok_or_else(|| Error::Corrupt("length overflow".into()))?;
    if end > buf.len() {
        return Err(Error::Corrupt(format!(
            "{n} bytes requested, {} left",
            buf.len().saturating_sub(*pos)
        )));
    }
    let out = &buf[*pos..end];
    *pos = end;
    Ok(out)
}

// ---------------------------------------------------------------- types

pub fn encode_type(out: &mut Vec<u8>, ty: &DataType) {
    match ty {
        DataType::Bool => out.push(TAG_BOOL),
        DataType::Int => out.push(TAG_INT),
        DataType::Float => out.push(TAG_FLOAT),
        DataType::Text => out.push(TAG_TEXT),
        DataType::Bytes => out.push(TAG_BYTES),
        DataType::Timestamp => out.push(TAG_TIMESTAMP),
        DataType::Vector(d, prec) => {
            out.push(match prec {
                VecPrec::F32 => TAG_VECTOR,
                VecPrec::F16 => TAG_VECTOR_F16,
            });
            put_uvarint(out, *d as u64);
        }
        DataType::List(inner) => {
            out.push(TAG_LIST);
            encode_type(out, inner);
        }
        DataType::Sparse(d) => {
            out.push(TAG_SPARSE);
            put_uvarint(out, *d as u64);
        }
        DataType::Json => out.push(TAG_JSON),
        DataType::Geo => out.push(TAG_GEO),
    }
}

/// A point's two `f64`s, from the 16 bytes after its tag.
#[inline]
pub fn geo_at(raw: &[u8]) -> (f64, f64) {
    let (words, _) = raw.as_chunks::<8>();
    (f64::from_le_bytes(words[0]), f64::from_le_bytes(words[1]))
}

pub fn decode_type(buf: &[u8], pos: &mut usize) -> Result<DataType> {
    type_at(buf, pos, 0)
}

/// [`decode_type`] inside `lists` lists, held to [`MAX_DEPTH`] of them:
/// no field is declared deeper (`Schema::new`), and a schema of 100 000
/// nested lists recursed as deep, then dropped its boxes as deep. A point
/// is a level more, as `DataType::depth` counts it and a value of it reads
/// ([`decode_point`]): 64 lists around one, which no field is declared
/// as, were taken, and every value of the field refused at each read.
fn type_at(buf: &[u8], pos: &mut usize, lists: usize) -> Result<DataType> {
    let tag = *buf
        .get(*pos)
        .ok_or_else(|| Error::Corrupt("missing type tag".into()))?;
    // Past the tag `get` found: at most the slice's length.
    #[allow(clippy::arithmetic_side_effects)]
    {
        *pos += 1;
    }
    Ok(match tag {
        TAG_BOOL => DataType::Bool,
        TAG_INT => DataType::Int,
        TAG_FLOAT => DataType::Float,
        TAG_TEXT => DataType::Text,
        TAG_BYTES => DataType::Bytes,
        TAG_TIMESTAMP => DataType::Timestamp,
        TAG_VECTOR => DataType::Vector(get_usize(buf, pos)?, VecPrec::F32),
        TAG_VECTOR_F16 => DataType::Vector(get_usize(buf, pos)?, VecPrec::F16),
        TAG_LIST if lists >= MAX_DEPTH => return Err(too_deep()),
        // Under MAX_DEPTH, tested by the arm before.
        #[allow(clippy::arithmetic_side_effects)]
        TAG_LIST => DataType::List(Box::new(type_at(buf, pos, lists + 1)?)),
        TAG_SPARSE => DataType::Sparse(get_usize(buf, pos)?),
        TAG_JSON => DataType::Json,
        TAG_GEO if lists >= MAX_DEPTH => return Err(too_deep()),
        TAG_GEO => DataType::Geo,
        other => return Err(Error::Corrupt(format!("unknown type tag {other}"))),
    })
}

pub fn encode_str(out: &mut Vec<u8>, s: &str) {
    put_uvarint(out, s.len() as u64);
    out.extend_from_slice(s.as_bytes());
}

/// The text at `pos`, a text's tag already read, into `s` in place of what
/// it held.
pub fn decode_text_into(buf: &[u8], pos: &mut usize, s: &mut String) -> Result<()> {
    let n = len_at!(buf, pos);
    let raw = take(buf, pos, n)?;
    s.clear();
    s.push_str(std::str::from_utf8(raw).map_err(|_| Error::Corrupt("invalid utf8".into()))?);
    Ok(())
}

/// A text's bytes where they lie, its tag already read: what a row written
/// out as JSON escapes with no `String` of its own.
pub fn text_at<'a>(buf: &'a [u8], pos: &mut usize) -> Result<&'a str> {
    let n = len_at!(buf, pos);
    let raw = take(buf, pos, n)?;
    std::str::from_utf8(raw).map_err(|_| Error::Corrupt("invalid utf8".into()))
}

pub fn decode_str(buf: &[u8], pos: &mut usize) -> Result<String> {
    let n = len_at!(buf, pos);
    let raw = take(buf, pos, n)?;
    Ok(std::str::from_utf8(raw)
        .map_err(|_| Error::Corrupt("invalid utf8".into()))?
        .to_string())
}

// The tests count their inputs freely: no bytes of theirs come from outside.
#[cfg(test)]
#[allow(clippy::arithmetic_side_effects)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_values() {
        let vals = vec![
            Value::Null,
            Value::Bool(true),
            Value::Int(-9_000_000_000),
            Value::Float(3.5),
            Value::Text("hello world".into()),
            Value::Bytes(vec![1, 2, 3]),
            Value::Vector(vec![0.1, -0.2, 0.3]),
            Value::List(vec![Value::Int(1), Value::Text("a".into())]),
            Value::Sparse(30_522, vec![(0, 0.5), (7, -1.25), (30_521, 3.0)]),
            Value::Sparse(4, vec![]),
            Value::Object(vec![]),
            Value::Object(vec![
                ("a".into(), Value::Int(1)),
                (
                    "b".into(),
                    Value::Object(vec![("c".into(), Value::List(vec![Value::Null]))]),
                ),
            ]),
        ];
        let mut buf = Vec::new();
        for v in &vals {
            encode_value(&mut buf, v);
        }
        // A point, written by its field's type.
        let points = [
            geo_value((13.404954, 52.520008)),
            geo_value((-180.0, -90.0)),
        ];
        for p in &points {
            let at = buf.len();
            encode_value_as(&mut buf, p, Some(&DataType::Geo));
            assert_eq!((buf[at], buf.len() - at), (TAG_GEO, 17));
        }
        let vals: Vec<Value> = vals.into_iter().chain(points).collect();
        let mut pos = 0;
        for v in &vals {
            assert_eq!(&decode_value(&buf, &mut pos).unwrap(), v);
        }
        assert_eq!(pos, buf.len());

        // skip_value must cover the same distance
        let mut skip_pos = 0;
        for _ in &vals {
            skip_value(&buf, &mut skip_pos).unwrap();
        }
        assert_eq!(skip_pos, buf.len());
    }

    #[test]
    fn a_path_is_read_off_the_bytes_as_the_decoded_value_reads_it() {
        let v = Value::Object(vec![
            ("lang".into(), Value::Text("tr".into())),
            (
                "source".into(),
                Value::Object(vec![
                    ("rank".into(), Value::Int(3)),
                    ("site".into(), Value::Text("x".into())),
                ]),
            ),
            ("z".into(), Value::Bool(true)),
        ]);
        let mut buf = Vec::new();
        encode_value(&mut buf, &v);
        encode_value(&mut buf, &Value::Int(9));
        let mut slot = Value::Text("held".into());
        for path in [
            "lang",
            "source",
            "source.rank",
            "source.site",
            "source.nope",
            "z",
            "a",
            "zz",
            "lang.x",
            "source.rank.x",
        ] {
            assert_eq!(
                &decode_path(&buf, 0, path).unwrap(),
                v.at_path(path),
                "{path}"
            );
            decode_path_into(&buf, 0, path, &mut slot).unwrap();
            assert_eq!(&slot, v.at_path(path), "{path}");
        }
        let mut text = Vec::new();
        encode_value(&mut text, &Value::Text("t".into()));
        assert_eq!(decode_path(&text, 0, "a").unwrap(), Value::Null);
    }

    /// A version before objects meets the tags as a version before any new
    /// tag does: unknown, and the file refused.
    #[test]
    fn the_new_tags_collide_with_none_and_an_unknown_one_is_refused() {
        let mut tags = vec![
            TAG_NULL,
            TAG_BOOL,
            TAG_INT,
            TAG_FLOAT,
            TAG_TEXT,
            TAG_BYTES,
            TAG_VECTOR,
            TAG_LIST,
            TAG_VECTOR_F16,
            TAG_TIMESTAMP,
            TAG_SPARSE,
            TAG_COLLATED,
            TAG_DROPPED,
            TAG_OBJECT,
            TAG_JSON,
            TAG_GEO,
            TAG_COMPOSITES,
            TAG_NOCASE,
            TAG_BESIDE,
        ];
        tags.sort();
        tags.dedup();
        assert_eq!(tags.len(), 19);
        assert!(decode_value(&[16], &mut 0).is_err());
        // The schema's own tags are no type: a version before each meets
        // it where a type is read, and refuses the file.
        for tag in [TAG_COMPOSITES, TAG_NOCASE, TAG_BESIDE] {
            assert!(decode_type(&[tag], &mut 0).is_err(), "{tag}");
        }
        assert_eq!(decode_type(&[TAG_GEO], &mut 0).unwrap(), DataType::Geo);
        // A point cut short is damage, never a point of fewer bytes.
        assert!(decode_value(&[TAG_GEO, 0, 0, 0], &mut 0).is_err());
        assert!(decode_type(&[TAG_OBJECT], &mut 0).is_err());
        assert!(decode_value(&[TAG_JSON], &mut 0).is_err());
        assert_eq!(decode_type(&[TAG_JSON], &mut 0).unwrap(), DataType::Json);
    }

    #[test]
    fn half_precision_roundtrip() {
        // Exactly representable values must round-trip losslessly.
        for v in [
            0.0f32, -0.0, 1.0, -1.0, 0.5, 2.0, 0.25, 1024.0, 65504.0, -65504.0,
        ] {
            let back = f32_from_f16(f16_from_f32(v));
            assert_eq!(back, v, "{v} did not round-trip, got {back}");
        }
        // Special values.
        assert!(f32_from_f16(f16_from_f32(f32::INFINITY)).is_infinite());
        assert!(f32_from_f16(f16_from_f32(f32::NAN)).is_nan());
        // Overflow saturates to infinity, a very small value to zero.
        assert_eq!(f32_from_f16(f16_from_f32(1e30)), f32::INFINITY);
        assert_eq!(f32_from_f16(f16_from_f32(1e-30)), 0.0);
        // Subnormal range: the smallest f16 subnormal is 2^-24.
        assert_eq!(f32_from_f16(1), 2f32.powi(-24));
        assert_eq!(f16_from_f32(2f32.powi(-24)), 1);
        // Relative error must stay under 2^-11 (10-bit mantissa + implicit bit).
        let mut seed = 12345u32;
        for _ in 0..20_000 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let v = (seed as f32 / u32::MAX as f32) * 4.0 - 2.0;
            let back = f32_from_f16(f16_from_f32(v));
            assert!(
                (back - v).abs() <= v.abs() * 2f32.powi(-11) + 1e-7,
                "{v} -> {back}"
            );
        }
    }

    #[test]
    fn varint_edges() {
        for v in [0u64, 1, 127, 128, u32::MAX as u64, u64::MAX] {
            let mut b = Vec::new();
            put_uvarint(&mut b, v);
            let mut p = 0;
            assert_eq!(get_uvarint(&b, &mut p).unwrap(), v);
        }
    }

    /// A varint's tenth byte holds its 64th bit alone: `u64::MAX` reads,
    /// with the 2^63 a tenth byte of 1 gives, and one above 1 -- bits past
    /// the 64th, which no writer makes and which read as the value its
    /// first nine bytes hold -- is refused, as an eleventh byte and one
    /// running off the end are.
    #[test]
    fn a_varint_s_tenth_byte_holds_its_64th_bit_alone() {
        let tenth = |last: u8| [&[0xff; 9][..], &[last]].concat();
        let mut p = 0;
        assert_eq!(get_uvarint(&tenth(1), &mut p).unwrap(), u64::MAX);
        assert_eq!(p, 10);
        let high = [&[0x80; 9][..], &[1]].concat();
        assert_eq!(get_uvarint(&high, &mut 0).unwrap(), 1 << 63);
        let overflow =
            |e: Result<u64>| matches!(&e, Err(Error::Corrupt(m)) if m == "varint overflow");
        for last in [2, 3, 0x7f, 0x80, 0xff] {
            assert!(overflow(get_uvarint(&tenth(last), &mut 0)), "{last:#x}");
        }
        assert!(overflow(get_uvarint(
            &[&[0xff; 10][..], &[0]].concat(),
            &mut 0
        )));
        let ended =
            |e: Result<u64>| matches!(&e, Err(Error::Corrupt(m)) if m == "varint ended early");
        assert!(ended(get_uvarint(&[0xff; 9], &mut 0)));
        // A value read through a varint reports the varint's refusal.
        let mut text = vec![TAG_TEXT];
        text.extend(tenth(2));
        assert!(
            matches!(decode_value(&text, &mut 0), Err(Error::Corrupt(m)) if m == "varint overflow")
        );
    }

    /// A list or an object nests as deep as a json value may be written,
    /// read whole, skipped or reached by a path; one level more is damage,
    /// refused naming the limit -- and 100 000 levels, which took the stack
    /// down, refused the same.
    #[test]
    fn a_value_nests_no_deeper_than_json_may_be_written() {
        let nested = |levels: usize, tag: u8| {
            let mut b = Vec::new();
            for _ in 0..levels {
                b.push(tag);
                put_uvarint(&mut b, 1);
                if tag == TAG_OBJECT {
                    encode_str(&mut b, "a");
                }
            }
            b.push(TAG_NULL);
            b
        };
        let deep = |e: Result<Value>| matches!(&e, Err(Error::Corrupt(m)) if m == "a value nests more than 64 levels deep");
        for tag in [TAG_LIST, TAG_OBJECT] {
            let at_limit = nested(MAX_DEPTH, tag);
            let v = decode_value(&at_limit, &mut 0).unwrap();
            let mut back = Vec::new();
            encode_value(&mut back, &v);
            assert_eq!(back, at_limit);
            let mut p = 0;
            skip_value(&at_limit, &mut p).unwrap();
            assert_eq!(p, at_limit.len());
            for levels in [MAX_DEPTH + 1, 100_000] {
                let past = nested(levels, tag);
                assert!(deep(decode_value(&past, &mut 0)), "{tag} {levels}");
                assert!(deep(skip_value(&past, &mut 0).map(|_| Value::Null)));
                assert!(deep(skip_field(&past, &mut 0).map(|_| Value::Null)));
            }
        }
        // A path walks objects a level at a time and reads what it finds
        // at its depth: the value one level past the limit is refused
        // there too, never read because it was reached by a path.
        let path = |n: usize| vec!["a"; n].join(".");
        let at_limit = nested(MAX_DEPTH, TAG_OBJECT);
        assert_eq!(
            decode_path(&at_limit, 0, &path(MAX_DEPTH)).unwrap(),
            Value::Null
        );
        assert!(matches!(
            decode_path(&at_limit, 0, &path(1)).unwrap(),
            Value::Object(_)
        ));
        let past = nested(MAX_DEPTH + 1, TAG_OBJECT);
        for n in [1, MAX_DEPTH, MAX_DEPTH + 1] {
            assert!(deep(decode_path(&past, 0, &path(n))), "{n}");
        }
        // A type's lists too.
        let lists = |n: usize| {
            let mut b = vec![TAG_LIST; n];
            b.push(TAG_INT);
            b
        };
        let mut ty = DataType::Int;
        for _ in 0..MAX_DEPTH {
            ty = DataType::List(Box::new(ty));
        }
        assert_eq!(decode_type(&lists(MAX_DEPTH), &mut 0).unwrap(), ty);
        for n in [MAX_DEPTH + 1, 100_000] {
            assert!(deep(decode_type(&lists(n), &mut 0).map(|_| Value::Null)));
        }
    }

    /// A point reads as the list `[lon, lat]` it is, a level down, held to
    /// the limit as a list is. Counted as none, 64 lists around one read as
    /// a value 65 levels deep, whose own bytes written back were refused:
    /// the fuzzer's `codec` target found it (its input is the target's seed
    /// `point-64-lists-down`). 63 lists down it reads, is skipped to its
    /// end, and is written back as the list it reads as.
    #[test]
    fn a_point_is_a_level_as_the_list_it_reads_as() {
        let around = |lists: usize| {
            let mut b = Vec::new();
            for _ in 0..lists {
                b.extend_from_slice(&[TAG_LIST, 1]);
            }
            b.push(TAG_GEO);
            b.extend_from_slice(&13.4f64.to_le_bytes());
            b.extend_from_slice(&52.5f64.to_le_bytes());
            b
        };
        let deep = |e: Result<()>| matches!(&e, Err(Error::Corrupt(m)) if m == "a value nests more than 64 levels deep");
        let past = around(MAX_DEPTH);
        assert!(deep(decode_value(&past, &mut 0).map(|_| ())));
        assert!(deep(skip_value(&past, &mut 0)));
        assert!(deep(skip_field(&past, &mut 0)));
        let mut point = geo_value((13.4, 52.5));
        for lists in 0..MAX_DEPTH {
            let bytes = around(lists);
            let v = decode_value(&bytes, &mut 0).unwrap();
            assert_eq!(v, point, "{lists}");
            let mut back = Vec::new();
            encode_value(&mut back, &v);
            assert_eq!(decode_value(&back, &mut 0).unwrap(), v, "{lists}");
            let mut p = 0;
            skip_value(&bytes, &mut p).unwrap();
            assert_eq!(p, bytes.len());
            point = Value::List(vec![point]);
        }
        // A field's type alike: 63 lists around a point are a type of 64
        // levels, which `Schema::new` takes; 64 lists, one of 65, which it
        // refuses, and which a file's schema is refused for -- read, its
        // every value was refused at each read, the open having taken it
        // (the fuzz fix's second review).
        let typed = |lists: usize| {
            let mut b = vec![TAG_LIST; lists];
            b.push(TAG_GEO);
            b
        };
        let ty = (1..MAX_DEPTH).fold(DataType::Geo, |t, _| DataType::List(Box::new(t)));
        assert_eq!(ty.depth(), MAX_DEPTH);
        assert_eq!(decode_type(&typed(MAX_DEPTH - 1), &mut 0).unwrap(), ty);
        assert!(deep(decode_type(&typed(MAX_DEPTH), &mut 0).map(|_| ())));
    }

    /// A sparse vector's dimension and each step between its indexes are
    /// `u32`s as written, read whole or refused: `as u32` read a dimension
    /// of 2^32 + 16 as 16, and a step of 2^32 + 3 as 3.
    #[test]
    fn a_sparse_vectors_numbers_past_u32_are_refused() {
        let sparse = |dim: u64, step: u64| {
            let mut b = vec![TAG_SPARSE];
            put_uvarint(&mut b, dim);
            put_uvarint(&mut b, 1);
            put_uvarint(&mut b, step);
            b.extend_from_slice(&1.5f32.to_le_bytes());
            b
        };
        assert_eq!(
            decode_value(&sparse(u32::MAX as u64, 3), &mut 0).unwrap(),
            Value::Sparse(u32::MAX, vec![(3, 1.5)])
        );
        for (dim, step) in [((1 << 32) + 16, 3), (16, (1 << 32) + 3), (u64::MAX, 3)] {
            assert!(
                matches!(
                    decode_value(&sparse(dim, step), &mut 0),
                    Err(Error::Corrupt(_))
                ),
                "{dim} {step}"
            );
        }
    }

    /// A length counting items of several bytes is refused where it passes
    /// `usize`: wrapped, a vector of 2^62 `f32`s read as empty, and a
    /// half-precision one of 2^63 asked for its whole `Vec` before a byte.
    #[test]
    fn a_count_of_items_past_usize_is_refused() {
        for (tag, n) in [
            (TAG_VECTOR, 1u64 << 62),
            (TAG_VECTOR, u64::MAX),
            (TAG_VECTOR_F16, 1u64 << 63),
            (TAG_VECTOR_F16, u64::MAX),
        ] {
            let mut b = vec![tag];
            put_uvarint(&mut b, n);
            b.extend_from_slice(&[0; 8]);
            assert!(
                matches!(decode_value(&b, &mut 0), Err(Error::Corrupt(_))),
                "{tag} {n}"
            );
            assert!(skip_value(&b, &mut 0).is_err(), "{tag} {n}");
        }
        let mut b = vec![TAG_SPARSE];
        put_uvarint(&mut b, 3);
        put_uvarint(&mut b, 1u64 << 62);
        assert!(decode_value(&b, &mut 0).is_err());
        assert!(skip_value(&b, &mut 0).is_err());
    }

    /// A sparse vector's entry sits below its dimension wherever a write
    /// puts one, so bytes saying otherwise are damage: refused, and never a
    /// value pgvector's form writes past its dimension -- at the last `u32`,
    /// its `+ 1` overflowed (the fuzzer's `image` target found it).
    #[test]
    fn a_sparse_index_past_its_dimension_is_refused() {
        let sparse = |dim: u64, steps: &[u64]| {
            let mut b = vec![TAG_SPARSE];
            put_uvarint(&mut b, dim);
            put_uvarint(&mut b, steps.len() as u64);
            for s in steps {
                put_uvarint(&mut b, *s);
            }
            for _ in steps {
                b.extend_from_slice(&1f32.to_le_bytes());
            }
            b
        };
        let past = |e: Result<Value>| matches!(&e, Err(Error::Corrupt(m)) if m == "a sparse vector's index is past its dimension");
        // The last index of three, and one past it; the last `u32`, in a
        // step and in two.
        assert_eq!(
            decode_value(&sparse(3, &[0, 2]), &mut 0).unwrap(),
            Value::Sparse(3, vec![(0, 1.0), (2, 1.0)])
        );
        assert!(past(decode_value(&sparse(3, &[3]), &mut 0)));
        assert!(past(decode_value(&sparse(3, &[0, 2, 1]), &mut 0)));
        assert!(past(decode_value(&sparse(3, &[u32::MAX as u64]), &mut 0)));
        let to_the_last = u32::MAX as u64 - 1;
        assert!(past(decode_value(&sparse(3, &[1, to_the_last]), &mut 0)));
        // A step wrapping round to an index below the dimension is an
        // entry out of order, which a value built by hand may hold: read as
        // it was written (`encode`).
        assert_eq!(
            decode_value(&sparse(3, &[2, u32::MAX as u64]), &mut 0).unwrap(),
            Value::Sparse(3, vec![(2, 1.0), (1, 1.0)])
        );
    }

    /// A bool the bytes end before is damage to the skip as to the decoder,
    /// and leaves the position within the bytes.
    #[test]
    fn a_bool_cut_short_is_refused_by_the_skip() {
        for skip in [skip_value, skip_field] {
            let mut p = 0;
            assert!(skip(&[TAG_BOOL], &mut p).is_err());
            assert!(p <= 1);
        }
        assert!(decode_value(&[TAG_BOOL], &mut 0).is_err());
        let mut p = 0;
        skip_value(&[TAG_BOOL, 1], &mut p).unwrap();
        assert_eq!(p, 2);
    }

    /// A dimension a 64-bit build wrote is read whole where `usize` holds
    /// it and refused where it does not -- never its low bits, as `as
    /// usize` gave a 32-bit build `vector<1>` for `vector<4294967297>`.
    #[test]
    fn a_number_past_usize_is_refused_not_cut() {
        let mut b = Vec::new();
        let types = [
            DataType::Vector(3, VecPrec::F32),
            DataType::Vector(4, VecPrec::F16),
            DataType::Sparse(5),
        ];
        for ty in &types {
            encode_type(&mut b, ty);
        }
        let mut p = 0;
        for ty in &types {
            assert_eq!(&decode_type(&b, &mut p).unwrap(), ty);
        }
        for v in [u32::MAX as u64, u32::MAX as u64 + 2, u64::MAX] {
            b.clear();
            put_uvarint(&mut b, v);
            let got = get_usize(&b, &mut 0).ok();
            assert_eq!(got, usize::try_from(v).ok(), "{v}");
            // At a wasm32 build's width, natively: past `u32` refused,
            // where `as usize` read 4294967297 as 1.
            let at_32 = get_within(&b, &mut 0, u32::MAX as u64);
            match v {
                v if v <= u32::MAX as u64 => assert_eq!(at_32.unwrap(), v),
                _ => assert!(
                    matches!(&at_32, Err(Error::Corrupt(m)) if m == "varint overflow"),
                    "{v}: {at_32:?}"
                ),
            }
        }
    }
}
