//! Minimal JSON encoder/parser.
//!
//! Why our own JSON: the only data exchange format at the WASM boundary is
//! JSON, and serde_json adds ~100KB. The version here supports only the
//! subset fennecdb needs.
//!
//! A text is counted with no sum that can wrap: a place in it steps past
//! what a read found there, a few bytes past its length at most, which
//! `isize::MAX` bounds, and a level is added under
//! [`crate::value::MAX_JSON_DEPTH`] -- each bound said beside its sum, the
//! writer's too (docs/design/conventions.md#arithmetic).

#![deny(clippy::arithmetic_side_effects)]

use crate::error::{Error, Result};
use crate::query::{Nested, Response, ResultSet, Row};
use crate::value::Value;

// ---------------------------------------------------------------- writing

pub fn escape_into(out: &mut String, s: &str) {
    // The runs between the bytes to escape go out whole: a character at a
    // time, a row of ten 100-character fields took 3.4 us to render of the
    // 11 a read by id spent in fennec-server. Every byte to escape is ASCII,
    // so a run ends on a character's boundary; `get` rather than an index,
    // whose panic would bring a `char`'s formatting into the browser module.
    // A `str`'s length is at most `isize::MAX`.
    #[allow(clippy::arithmetic_side_effects)]
    out.reserve(s.len() + 2);
    out.push('"');
    let mut from = 0;
    let bytes = s.as_bytes();
    let mut i = 0;
    while let Some(&c) = bytes.get(i) {
        // Eight bytes at a time while none needs escaping: a byte at a
        // time, the test was 1.2 us of a 1 KB row's render natively, most
        // of a scan's answer, and 0.38 this way. `i` is at a byte `get`
        // found: under the slice's length.
        #[allow(clippy::arithmetic_side_effects)]
        let eight = bytes.get(i..i + 8);
        if let Some(w) = eight {
            let mut word = [0u8; 8];
            word.copy_from_slice(w);
            if !needs_escape(u64::from_le_bytes(word)) {
                // Past the eight bytes `get` found.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    i += 8;
                }
                continue;
            }
        }
        let escaped = match c {
            b'"' => "\\\"",
            b'\\' => "\\\\",
            b'\n' => "\\n",
            b'\r' => "\\r",
            b'\t' => "\\t",
            0..=0x1f => "",
            // Past the byte `get` found.
            #[allow(clippy::arithmetic_side_effects)]
            _ => {
                i += 1;
                continue;
            }
        };
        out.push_str(s.get(from..i).unwrap_or_default());
        if escaped.is_empty() {
            const HEX: &[u8; 16] = b"0123456789abcdef";
            out.push_str("\\u00");
            out.push(HEX[(c >> 4) as usize] as char);
            out.push(HEX[(c & 15) as usize] as char);
        } else {
            out.push_str(escaped);
        }
        // Past the byte `get` found.
        #[allow(clippy::arithmetic_side_effects)]
        {
            i += 1;
        }
        from = i;
    }
    out.push_str(s.get(from..).unwrap_or_default());
    out.push('"');
}

/// Whether any of the eight bytes of `w` is `"`, `\` or a control
/// character -- what [`escape_into`] escapes -- by the bit tests for a
/// zero byte and a byte under 0x20, no byte compared on its own. A byte of
/// 0x80 and up never matches, so a run of UTF-8 passes as ASCII does.
#[inline]
fn needs_escape(w: u64) -> bool {
    const ONES: u64 = 0x0101_0101_0101_0101;
    const HIGH: u64 = 0x8080_8080_8080_8080;
    let zero = |x: u64| x.wrapping_sub(ONES) & !x & HIGH;
    let quote = zero(w ^ (ONES * b'"' as u64));
    let slash = zero(w ^ (ONES * b'\\' as u64));
    let control = w.wrapping_sub(ONES * 0x20) & !w & HIGH;
    quote | slash | control != 0
}

/// `n` in decimal: `to_string` allocated a `String` for every int a row
/// held, and copied it.
// ASCII digits read back as a `str` unchecked.
#[allow(unsafe_code)]
pub fn int_into(out: &mut String, n: i64) {
    // `i64::MIN`'s 19 digits and its sign.
    let mut text = [0u8; 20];
    let mut at = text.len();
    let mut m = n.unsigned_abs();
    loop {
        // A place a digit, of 19 at most (2^63's) in 20: 1 is left.
        #[allow(clippy::arithmetic_side_effects)]
        {
            at -= 1;
        }
        // `m % 10` is a digit: `b'9'` at most.
        #[allow(clippy::arithmetic_side_effects)]
        {
            text[at] = b'0' + (m % 10) as u8;
        }
        m /= 10;
        if m == 0 {
            break;
        }
    }
    if n < 0 {
        // The sign's place, the one the 19 digits left.
        #[allow(clippy::arithmetic_side_effects)]
        {
            at -= 1;
        }
        text[at] = b'-';
    }
    // One `push_str`, as `num::f64_into` writes. Pushed a `char` at a time,
    // a `get` of 1 000 rows of four float columns, half whole from 1e15 up
    // -- each going out as every digit of its int (`num_into`) -- took 2.6%
    // more instructions than their shortest digits had; this way 8.7%
    // fewer, and int columns 14.7% fewer (`examples/json_numbers.rs`).
    // SAFETY: every byte is a digit or `-`, ASCII.
    out.push_str(unsafe { std::str::from_utf8_unchecked(&text[at..]) });
}

/// A float: a whole one short of 2^63 either side as the int it is, every
/// digit, which a reader takes back as that int -- equal to the float, as
/// `cmp_value` compares an int and a float by their true values -- and
/// JavaScript as the same double. The shortest digits reading back as the
/// float, which it wrote from 1e15 up, are another number past 2^53: 2^60
/// went out as `1152921504606847000`, read back as that int, which neither
/// equals 2^60 nor finds it through an index. From 2^63 on (and at -2^63)
/// the shortest digits are past an `i64`, so a reader takes them back as
/// the float itself (`a_whole_float_reads_back_as_itself`).
fn num_into(out: &mut String, f: f64) {
    if f.is_finite() {
        if f.fract() == 0.0 && f.abs() < 9_223_372_036_854_775_808.0 {
            int_into(out, f as i64);
        } else {
            crate::num::f64_into(out, f);
        }
    } else {
        out.push_str("null");
    }
}

/// How many ints past 2^53 the browser module's reader has met: a page's
/// parameters are JavaScript values, and `fennec-wasm` looks through those
/// of a text whose reading met none no further (`as_double`), where a look
/// through every one cost a `run` putting 1 000 documents 1.5%; a sync's
/// line is told by it whether to look (`fennec_wide`). Natively none is
/// counted, and none asked for.
pub mod wide {
    #[cfg(target_arch = "wasm32")]
    static MET: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

    #[cfg(target_arch = "wasm32")]
    #[inline(never)]
    pub(crate) fn met() {
        use std::sync::atomic::Ordering::Relaxed;
        MET.store(MET.load(Relaxed).wrapping_add(1), Relaxed);
    }

    /// The count so far: a reading that met one moved it.
    pub fn count() -> u32 {
        #[cfg(target_arch = "wasm32")]
        return MET.load(std::sync::atomic::Ordering::Relaxed);
        #[cfg(not(target_arch = "wasm32"))]
        0
    }
}

/// `7.038531e-26`, the one `f32` whose shortest text an `f64` reader rounds
/// to another: read as an `f64`, it lands exactly between it and the `f32`
/// above, and a tie goes to the even one.
const TIE: u32 = 0x15ae_43fd;

/// An `f32` -- a vector's component, a row's score -- as the shortest text
/// that reads back as it: `0.1`, where the `f64` it widens to wrote
/// `0.10000000149011612`, as pgvector writes a vector and a sparse
/// vector's weights. A page of 200 768-dim vectors is 43% shorter.
/// JavaScript reads it as an `f64` and a `Float32Array` rounds that again,
/// which gives every `f32` back but [`TIE`], so that one keeps its `f64`'s
/// text, which reads back exact (`every_f32_reads_back_through_an_f64`).
fn num32_into(out: &mut String, x: f32) {
    if !x.is_finite() {
        out.push_str("null");
    } else if x.abs().to_bits() == TIE {
        crate::num::f64_into(out, x as f64);
    } else {
        crate::num::f32_into(out, x);
    }
}

pub fn value_into(out: &mut String, v: &Value) {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Int(i) => int_into(out, *i),
        // ISO-8601 for the browser side: `new Date(x)` works directly.
        Value::Timestamp(ms) => escape_into(out, &crate::time::format_iso(*ms)),
        Value::Float(f) => num_into(out, *f),
        Value::Text(s) => escape_into(out, s),
        Value::Bytes(b) => {
            // byte array as a list of numbers
            out.push('[');
            for (i, x) in b.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                int_into(out, *x as i64);
            }
            out.push(']');
        }
        Value::Vector(v) => {
            out.push('[');
            for (i, x) in v.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                num32_into(out, *x);
            }
            out.push(']');
        }
        Value::List(items) => {
            out.push('[');
            for (i, x) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                value_into(out, x);
            }
            out.push(']');
        }
        Value::Object(members) => {
            out.push('{');
            for (i, (k, v)) in members.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                escape_into(out, k);
                out.push(':');
                value_into(out, v);
            }
            out.push('}');
        }
        // pgvector's text form, as a string: the one form every transport
        // takes back.
        Value::Sparse(dim, entries) => {
            out.push('"');
            crate::sparse::format_into(out, *dim, entries);
            out.push('"');
        }
    }
}

pub fn to_string(v: &Value) -> String {
    let mut s = String::new();
    value_into(&mut s, v);
    s
}

/// `v` as a refusal names it: its JSON, but a float JSON has no number for
/// -- a `NaN`, an infinity, which it writes as `null` -- as `NaN`, `inf`
/// or `-inf`, in a list too: a `@unique` refusal said "document 1 holds
/// null already" of a `NaN`, and `null` is no value `@unique` refuses.
pub fn named(v: &Value) -> String {
    let mut s = String::new();
    named_into(&mut s, v);
    s
}

fn named_into(out: &mut String, v: &Value) {
    match v {
        Value::Float(f) if !f.is_finite() => crate::num::f64_into(out, *f),
        Value::List(items) => {
            out.push('[');
            for (i, x) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                named_into(out, x);
            }
            out.push(']');
        }
        v => value_into(out, v),
    }
}

/// A row's group at one level of a `lookup` chain, and the levels below it.
///
/// `group` is the index the owning row has among the rows of the level
/// *above*, counted across groups -- the alignment `Nested` documents.
pub struct Children<'a> {
    level: &'a Nested,
    group: usize,
}

/// The rows of a result as a JSON array, children and grandchildren nested
/// inside the row they hang from.
///
/// This loop had two copies before -- here and in the HTTP endpoint's
/// `rows_json` -- and `lookup` would have made a third place to forget, so
/// both now come through here.
pub fn rows_array_into(out: &mut String, rs: &ResultSet) {
    rows_array_within(out, rs, usize::MAX);
}

/// The words a refusal of an answer past a server's ceiling
/// (`--http-max-answer-bytes`) begins with ([`past_answer`]), which
/// fennec-http answers 413 (`api::status_of`).
pub const PAST_ANSWER: &str = "the answer passed ";

/// Whose the ceiling is and what sets it, as the refusal says: a server's
/// flag.
#[cfg(not(all(target_arch = "wasm32", feature = "statements")))]
const CEILING: &str = "this server's ceiling (--http-max-answer-bytes)";

/// The same in a Durable Object's module, whose class sets it
/// (`integrations/cloudflare/object.js`): an object has no flags, and told of
/// a server's, whoever asked one looked for it there. `parity.test.js` holds
/// the two refusals alike but for these words.
#[cfg(all(target_arch = "wasm32", feature = "statements"))]
const CEILING: &str = "this object's ceiling (limits.answer)";

/// The refusal of an answer that passed `most` bytes as it was written:
/// refused rather than cut -- a cut answer is a wrong one believed -- with
/// how to ask for it in pages.
#[cold]
#[inline(never)]
pub fn past_answer(most: usize) -> Error {
    Error::Query(format!(
        "{PAST_ANSWER}{most} bytes, {CEILING}: refused rather than cut. Ask for it in pages, by \
         `limit` and `offset` or by id (`where id > <the last id> order id limit <n>`), or for \
         fewer fields"
    ))
}

/// [`rows_array_into`] held to `most` bytes of `out`, the counted writer
/// every answer a server sends passes (`--http-max-answer-bytes`): `false`
/// once `out` is past `most`, its rows left unfinished for the caller to
/// refuse, never to send. The count is `out`'s length, which each write
/// keeps anyway, looked at after each row: `out` holds `most` bytes and the
/// row that passed them at the most, a row's `lookup` children with it.
pub fn rows_array_within(out: &mut String, rs: &ResultSet, most: usize) -> bool {
    // The browser module has no ceiling, and writes as it did.
    #[cfg(target_arch = "wasm32")]
    let _ = most;
    // A SQL join's rows are flat ([`ResultSet::answered`]).
    let rs = &*rs.answered();
    // One cursor per nested level: the index of the next row to be emitted
    // there. A level's groups are keyed by the position of the owning row in
    // the level above, and emission walks rows in exactly that order, so a
    // running counter *is* that position -- no prefix sums, and no second
    // pass to keep in step with.
    let mut depth = 0;
    let mut level = rs.nested.as_ref();
    while let Some(n) = level {
        // One a level the result set holds in memory.
        #[allow(clippy::arithmetic_side_effects)]
        {
            depth += 1;
        }
        level = n.nested.as_deref();
    }
    let mut cursors = vec![0usize; depth];

    out.push('[');
    // The browser module's answer doubles as it is written, and doubled past
    // its memory it trapped: once the rows come within 64 KiB of its end
    // ([`ROW_ROOM`]), room for twice that is asked, and where the memory has
    // none `out` is let go of, empty, which no answer is -- the statement's
    // answer an error ([`response_to_string`]). A row wider than 64 KiB
    // still grows it unasked. A look at the length a row: reading the
    // capacity too, it cost an answer of 20 000 small rows 1.5% in the
    // module; this, within 0.3% of the module without it
    // (`docs/design/browser-module.md`).
    #[cfg(target_arch = "wasm32")]
    let mut mark = 0;
    for (i, row) in rs.rows.iter().enumerate() {
        #[cfg(target_arch = "wasm32")]
        if out.len() >= mark {
            match room_for_rows(out) {
                Some(m) => mark = m,
                None => return true,
            }
        }
        if i > 0 {
            out.push(',');
        }
        let children = rs.nested.as_ref().map(|n| Children { level: n, group: i });
        row_object_into(out, &rs.columns, row, children, &mut cursors, 0);
        #[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
        if out.len() > most {
            return false;
        }
    }
    out.push(']');
    #[cfg(all(target_arch = "wasm32", not(feature = "statements")))]
    return true;
    #[cfg(any(not(target_arch = "wasm32"), feature = "statements"))]
    return out.len() <= most;
}

/// The room the browser module's answer holds before each row it writes
/// ([`rows_array_into`]).
#[cfg(target_arch = "wasm32")]
const ROW_ROOM: usize = 64 << 10;

/// Twice [`ROW_ROOM`] more in `out`, and the length from which it is asked
/// again, `ROW_ROOM` short of its end: `None`, `out` let go of, where the
/// memory has no room for it. Twice, so that the rows write at least
/// `ROW_ROOM` before the next ask: asked for `ROW_ROOM` alone, the room
/// left was the mark, the second row passed it, and every answer of two
/// rows or more grew to 128 KiB by a copy of the first 64 -- 1.2 us an
/// answer, 19% of a 2-row `get`'s time in the module, 12% of a 10-row
/// one's (`docs/design/browser-module.md`).
#[cfg(target_arch = "wasm32")]
#[cold]
#[inline(never)]
fn room_for_rows(out: &mut String) -> Option<usize> {
    if out.try_reserve(2 * ROW_ROOM).is_err() {
        *out = String::new();
        return None;
    }
    // At least twice `ROW_ROOM` past the length, which `try_reserve` left.
    #[allow(clippy::arithmetic_side_effects)]
    Some(out.capacity() - ROW_ROOM)
}

/// One row as a JSON object: its columns, the score when `near` produced
/// one, and the children `lookup` attached -- each of which carries its own
/// children, all the way down the chain.
pub fn row_object_into(
    out: &mut String,
    columns: &[String],
    row: &Row,
    children: Option<Children<'_>>,
    cursors: &mut [usize],
    depth: usize,
) {
    out.push('{');
    for (j, c) in columns.iter().enumerate() {
        if j > 0 {
            out.push(',');
        }
        escape_into(out, c);
        out.push(':');
        value_into(out, &row.values[j]);
    }
    if let Some(s) = row.score {
        out.push_str(",\"_score\":");
        num32_into(out, s);
    }
    // A row with no matches still gets the key, holding an empty array: a
    // missing one would read as "not asked for" rather than "nothing
    // matched".
    if let Some(c) = children {
        out.push(',');
        escape_into(out, &c.level.name);
        out.push_str(":[");
        for (k, child) in c.level.group(c.group).iter().enumerate() {
            if k > 0 {
                out.push(',');
            }
            let pos = cursors[depth];
            // One a row of the level written, which memory holds.
            #[allow(clippy::arithmetic_side_effects)]
            {
                cursors[depth] += 1;
            }
            let below = c.level.nested.as_deref().map(|n| Children {
                level: n,
                group: pos,
            });
            // Under the levels counted: children are where a level is.
            #[allow(clippy::arithmetic_side_effects)]
            row_object_into(out, &c.level.columns, child, below, cursors, depth + 1);
        }
        out.push(']');
    }
    out.push('}');
}

pub fn result_set_into(out: &mut String, rs: &ResultSet) {
    let rs = &*rs.answered();
    out.push_str("{\"columns\":[");
    for (i, c) in rs.columns.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        escape_into(out, c);
    }
    out.push_str("],\"rows\":");
    rows_array_into(out, rs);
    // No room for the rows in the module's memory ([`rows_array_into`]).
    #[cfg(target_arch = "wasm32")]
    if out.is_empty() {
        return;
    }
    facets_into(out, rs);
    out.push('}');
}

/// `,"facets":{"brand":[{"value":"acme","count":12},...],...}` after the
/// rows when the query asked for facets, nothing when it did not: an
/// object keyed by field, in the order asked, each value with its count.
pub fn facets_into(out: &mut String, rs: &ResultSet) {
    if rs.facets.is_empty() {
        return;
    }
    out.push_str(",\"facets\":{");
    for (i, f) in rs.facets.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        escape_into(out, &f.field);
        out.push_str(":[");
        for (j, (v, n)) in f.values.iter().enumerate() {
            if j > 0 {
                out.push(',');
            }
            out.push_str("{\"value\":");
            value_into(out, v);
            out.push_str(",\"count\":");
            out.push_str(&n.to_string());
            out.push('}');
        }
        out.push(']');
    }
    out.push('}');
}

pub fn response_to_string(r: &Response) -> String {
    let mut out = String::new();
    match r {
        Response::Rows(rs) => {
            out.push_str("{\"kind\":\"rows\",\"result\":");
            result_set_into(&mut out, rs);
            // The statement ran: what it wrote stands, and its answer is an
            // error saying the module's memory had no room for it.
            #[cfg(target_arch = "wasm32")]
            if out.is_empty() {
                return error_to_string(&crate::engine::no_room_for_answer());
            }
            out.push('}');
        }
        Response::Affected(n) => {
            out.push_str(&format!("{{\"kind\":\"affected\",\"count\":{n}}}"));
        }
        Response::Ok(msg) => {
            out.push_str("{\"kind\":\"ok\",\"message\":");
            escape_into(&mut out, msg);
            out.push('}');
        }
        Response::Schemas(schemas) => {
            out.push_str("{\"kind\":\"schemas\",\"collections\":[");
            for (i, s) in schemas.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str("{\"name\":");
                escape_into(&mut out, &s.name);
                out.push_str(",\"fields\":[");
                // The indexes on paths into json fields after the fields,
                // under `paths`, and only where there are any.
                for (j, f) in s.fields.iter().chain(&s.paths).enumerate() {
                    if j == s.fields.len() {
                        out.push_str("],\"paths\":[");
                    } else if j > 0 {
                        out.push(',');
                    }
                    out.push_str("{\"name\":");
                    escape_into(&mut out, &f.name);
                    out.push_str(",\"type\":");
                    escape_into(&mut out, &f.ty.name());
                    out.push_str(",\"index\":");
                    escape_into(
                        &mut out,
                        match &f.index {
                            crate::schema::IndexKind::None => "none".to_string(),
                            crate::schema::IndexKind::Hash { unique: false } => "hash".to_string(),
                            crate::schema::IndexKind::Hash { unique: true } => "unique".to_string(),
                            crate::schema::IndexKind::Sorted { ttl: None } => "sorted".to_string(),
                            crate::schema::IndexKind::Sorted { ttl: Some(ms) } => {
                                format!("ttl({})", crate::schema::ttl_text(*ms))
                            }
                            crate::schema::IndexKind::Inverted => "inverted".to_string(),
                            crate::schema::IndexKind::Geo => "geo".to_string(),
                            crate::schema::IndexKind::Vector(spec) => {
                                format!(
                                    "hnsw({}, m={}{})",
                                    spec.metric.name(),
                                    spec.m,
                                    spec.quant_arg()
                                )
                            }
                            crate::schema::IndexKind::Text(spec) => {
                                format!("text({})", spec.args())
                            }
                        }
                        .as_str(),
                    );
                    // The `@text` beside it, only where there is one.
                    if let Some(spec) = f.beside {
                        out.push_str(",\"also\":\"text(");
                        out.push_str(&spec.args());
                        out.push_str(")\"");
                    }
                    out.push('}');
                }
                out.push(']');
                composites_into(&mut out, s);
                out.push('}');
            }
            out.push_str("]}");
        }
    }
    out
}

/// A schema's indexes over several fields as a list of their texts,
/// `"indexes":["sorted(owner, at desc)","unique(org, slug)"]`, as a field's
/// own index is written -- and nothing where it has none, so a schema
/// without one is written as it was.
pub fn composites_into(out: &mut String, s: &crate::schema::Schema) {
    if s.composites.is_empty() {
        return;
    }
    out.push_str(",\"indexes\":[");
    for (i, c) in s.composites.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let kind = if c.unique { "unique(" } else { "sorted(" };
        escape_into(out, &crate::declared::cat(&[kind, &c.keys_text(), ")"]));
    }
    out.push(']');
}

/// An error as the browser module and the native library answer one:
/// `{"kind":"error","message":...}`, and `"reason"` where a statement's
/// `require <n> else '<reason>'` refused it -- its own words, which an app
/// tells one refusal from another by, as a server's 412 says them.
pub fn error_to_string(e: &Error) -> String {
    let mut out = String::from("{\"kind\":\"error\",\"message\":");
    escape_into(&mut out, &e.to_string());
    if let Some(r) = e.reason() {
        out.push_str(",\"reason\":");
        escape_into(&mut out, r);
    }
    out.push('}');
    out
}

// ---------------------------------------------------------------- reading
//
// The reader walks the text's bytes. JSON's structure is ASCII, so a string
// is copied a run at a time between its quotes and escapes, and a number is
// parsed where it stands. Collected into `char`s first -- four bytes a
// character, and a pass of its own -- with each number gathered into a
// `String`, a page of 200 768-dim vectors took 51.9 ms to read in the
// browser module, against 23.7.

pub fn parse(src: &str) -> Result<Value> {
    let mut i = 0;
    // The one value at the top; what it holds its lists and members count.
    #[cfg(not(target_arch = "wasm32"))]
    crate::engine::charge(1)?;
    let v = parse_value(src, &mut i)?;
    skip_ws(src, &mut i);
    if i != src.len() {
        return Err(Error::Query("trailing characters after JSON".into()));
    }
    Ok(v)
}

/// A `json` field's value from its JSON text, every number as it is
/// written: a list of numbers alone is a list here, not the vector [`parse`]
/// makes of one at the top. What an imported `jsonb` cell holds, and a
/// document's member for a json field (`parse_documents_json`).
pub fn parse_json(src: &str) -> Result<Value> {
    let mut i = 0;
    #[cfg(not(target_arch = "wasm32"))]
    crate::engine::charge(1)?;
    let v = parse_exact_at(src, &mut i, 0)?;
    skip_ws(src, &mut i);
    if i != src.len() {
        return Err(Error::Query("trailing characters after JSON".into()));
    }
    Ok(v)
}

/// [`parse_value_at`], an array at the top of the value read as a list.
fn parse_exact_at(s: &str, i: &mut usize, depth: usize) -> Result<Value> {
    skip_ws(s, i);
    match s.as_bytes().get(*i) {
        // A level under the limit its guard holds `depth` to.
        #[allow(clippy::arithmetic_side_effects)]
        Some(b'[') if depth < crate::value::MAX_JSON_DEPTH => {
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(v) = exact_numbers(s, i) {
                return Ok(Value::List(v));
            }
            Ok(Value::List(parse_array_at(s, i, depth + 1, false)?))
        }
        _ => parse_value_at(s, i, depth),
    }
}

/// [`numbers`] as written: the array at `i` when it holds numbers alone,
/// each the value [`parse_value_at`] makes of it -- an integer an `Int`, one
/// written with a fraction or an exponent the `f64` it says -- and `i` past
/// it; `None`, `i` where it was, for anything else, which the general path
/// reads, or refuses, as it did. Read a value at a time, 1 000 parameters
/// each a `[float]` of 16 took 17.2 M instructions to read again as
/// written; read here, 10.7 M.
#[cfg(not(target_arch = "wasm32"))]
fn exact_numbers(s: &str, i: &mut usize) -> Option<Vec<Value>> {
    let b = s.as_bytes();
    // Past the `[` its caller found at `i`.
    #[allow(clippy::arithmetic_side_effects)]
    let mut j = *i + 1;
    let mut out = Vec::new();
    // Each number a value of the request's budget, sixteen at a time, given
    // back where the general path reads the list instead -- and charges it
    // again, or refuses it past the budget (`engine/room.rs`).
    let mut charged = crate::engine::Charged(0);
    let space = |j: &mut usize| {
        if b.get(*j).is_some_and(|&c| c <= b' ' || c >= 0x80) {
            skip_ws(s, j);
        }
    };
    loop {
        space(&mut j);
        if !matches!(b.get(j), Some(b'-' | b'0'..=b'9')) {
            return None;
        }
        let mut float = false;
        out.push(match crate::num::clinger(b, &mut j, &mut float) {
            // Clinger's path takes an integer of no more than 2^53.
            Some(x) if !float => Value::Int(x as i64),
            Some(x) => Value::Float(x),
            None => {
                let (text, is_float) = number_at(s, &mut j);
                // An integer past an `i64` the `f64` it says, as
                // `parse_value_at` reads it.
                let n = match is_float {
                    true => None,
                    false => crate::num::parse_i64(text),
                };
                match n {
                    Some(n) => Value::Int(n),
                    None => Value::Float(crate::num::parse_f64(text)?),
                }
            }
        });
        charged.every(out.len(), 0).ok()?;
        space(&mut j);
        match b.get(j) {
            // Past the byte `get` found.
            #[allow(clippy::arithmetic_side_effects)]
            Some(b',') => j += 1,
            // Past the byte `get` found.
            #[allow(clippy::arithmetic_side_effects)]
            Some(b']') => {
                charged.rest(out.len(), 0).ok()?;
                *i = j + 1;
                return Some(out);
            }
            _ => return None,
        }
    }
}

/// The character starting at byte `i`.
fn char_at(s: &str, i: usize) -> Option<char> {
    s.get(i..).and_then(|t| t.chars().next())
}

fn skip_ws(s: &str, i: &mut usize) {
    while let Some(&b) = s.as_bytes().get(*i) {
        // A byte past ASCII starts a character, which may be a space too.
        let c = match b < 0x80 {
            true => b as char,
            false => match char_at(s, *i) {
                Some(c) => c,
                None => return,
            },
        };
        if !c.is_whitespace() {
            return;
        }
        // Past the character found at `i`: at most the text's length.
        #[allow(clippy::arithmetic_side_effects)]
        {
            *i += c.len_utf8();
        }
    }
}

fn parse_value(s: &str, i: &mut usize) -> Result<Value> {
    parse_value_at(s, i, 0)
}

/// A value at `depth` containers down: an array of numbers alone is a
/// vector at the top of a value (`depth` 0), as an embedding travels, and
/// a list of numbers below it -- inside an object, which only a `json`
/// field holds, or another array -- each number as it was written, an
/// integer an integer: read into `f32`s there, `[19.99]` in a document's
/// metadata came back as 19.989999771118164. Past
/// [`crate::value::MAX_JSON_DEPTH`] it is refused, where the recursion
/// would otherwise take the stack down with a deep enough text.
fn parse_value_at(s: &str, i: &mut usize, depth: usize) -> Result<Value> {
    // The browser module stops reading where the call gave its reserve up:
    // a value at a time, made a few bytes each (`engine/room.rs`). Natively
    // a request's budget of values is charged by the list or the document
    // holding the value, sixteen at a time, and at the top by the reading.
    #[cfg(target_arch = "wasm32")]
    crate::engine::read_on()?;
    skip_ws(s, i);
    let b = s.as_bytes();
    let c = *b
        .get(*i)
        .ok_or_else(|| Error::Query("unexpected end of JSON".into()))?;
    if matches!(c, b'[' | b'{') && depth >= crate::value::MAX_JSON_DEPTH {
        return Err(Error::Query(format!(
            "JSON nested deeper than {} levels",
            crate::value::MAX_JSON_DEPTH
        )));
    }
    match c {
        b'n' => {
            expect_word(s, i, "null")?;
            Ok(Value::Null)
        }
        b't' => {
            expect_word(s, i, "true")?;
            Ok(Value::Bool(true))
        }
        b'f' => {
            expect_word(s, i, "false")?;
            Ok(Value::Bool(false))
        }
        b'"' => Ok(Value::Text(parse_string(s, i)?)),
        b'[' => {
            if depth > 0 {
                // A level under the limit refused above.
                #[allow(clippy::arithmetic_side_effects)]
                return Ok(Value::List(parse_array_at(s, i, depth + 1, false)?));
            }
            // Numbers alone are a vector, read straight into its `f32`s --
            // natively: a page's vectors come into the browser module as
            // `f32`s already (`vectorsApart`), and there the reader was 474
            // bytes brotli for nothing.
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(v) = numbers(s, i) {
                return Ok(Value::Vector(v));
            }
            // A level under the limit refused above.
            #[allow(clippy::arithmetic_side_effects)]
            let items = parse_array_at(s, i, depth + 1, false)?;
            // Numbers alone are a vector (embedding transfer), but for a
            // list whose `f32`s would pass for the whole numbers written
            // where one was not: that one is read as written.
            match crate::value::quick_vector(&items) {
                Some(v) => Ok(Value::Vector(v)),
                None => Ok(Value::List(items)),
            }
        }
        // An object is a value of a `json` field: its members sorted, a key
        // given twice refused (`Value::object`). A level under the limit
        // refused above.
        #[allow(clippy::arithmetic_side_effects)]
        b'{' => Value::object(parse_members(s, i, "", &[], depth + 1, Places::default())?)
            .map_err(|e| Error::Query(e.to_string())),
        b'-' | b'0'..=b'9' => {
            let at = *i;
            let (text, is_float) = number_at(s, i);
            // A whole number past an `i64` is the `f64` it says, as the
            // writer writes a float that large without an exponent:
            // refused, `1e300` written out did not read back.
            let whole = match is_float {
                true => None,
                false => crate::num::parse_i64(text),
            };
            match whole {
                Some(n) => {
                    #[cfg(target_arch = "wasm32")]
                    if n.unsigned_abs() > 1 << 53 {
                        wide::met();
                    }
                    Ok(Value::Int(n))
                }
                // Inline, its refusal apart: a closure reading both ways was
                // a call of its own, 20 instructions a document's number.
                None => match crate::num::read_f64(text) {
                    Ok(x) => Ok(Value::Float(x)),
                    Err(why) => Err(unread(text, at, why)),
                },
            }
        }
        _ => {
            // The character as the text holds it, not a `char` formatted:
            // the one found at `i`, inside the text.
            #[allow(clippy::arithmetic_side_effects)]
            let other = char_at(s, *i).map_or("\u{FFFD}", |c| {
                s.get(*i..*i + c.len_utf8()).unwrap_or_default()
            });
            Err(Error::Query(format!("unexpected JSON character `{other}`")))
        }
    }
}

/// The refusal of the number `text` at byte `at`: one past a float's range
/// named with it and where it was, as an int past its range is -- read as
/// an infinity, 1e400 went back out as `null`, and 1e-400 as 0 -- its
/// words ending in the range's, which a reader of a text handed in tells
/// apart by (`num::past_range`). Named by its first 40 characters past
/// them, a malformed one too (`num::shown`).
#[cold]
#[inline(never)]
fn unread(text: &str, at: usize, why: crate::num::Unread) -> Error {
    let shown = crate::num::shown(text);
    Error::Query(match why.range() {
        Some(range) => format!("number `{shown}` at byte {at} {range}"),
        None => format!("invalid number `{shown}`"),
    })
}

/// The number at `i`, which starts with `-` or a digit: its text, and
/// whether it is written as a float.
fn number_at<'s>(s: &'s str, i: &mut usize) -> (&'s str, bool) {
    let b = s.as_bytes();
    let start = *i;
    if b.get(*i) == Some(&b'-') {
        // Past the byte `get` found.
        #[allow(clippy::arithmetic_side_effects)]
        {
            *i += 1;
        }
    }
    let mut is_float = false;
    while let Some(&d) = b.get(*i) {
        match d {
            b'0'..=b'9' | b'+' | b'-' => {}
            b'.' | b'e' | b'E' => is_float = true,
            _ => break,
        }
        // Past the byte `get` found.
        #[allow(clippy::arithmetic_side_effects)]
        {
            *i += 1;
        }
    }
    (s.get(start..*i).unwrap_or(""), is_float)
}

/// The array at `i` when it holds numbers alone, each the `f32` the vector
/// shortcut makes of it -- an integer through `i64` and `f64`, as its
/// `Value::Int` went -- and `i` past it. `None`, `i` where it was, for
/// anything else, which the general path reads, or refuses, as it did.
/// Read a `Value` at a time and converted, each number's text found and
/// then read twice over, a 128-dim vector took 5.26 us and a 768-dim one
/// 30.1; read here, 2.05 and 11.1, and a COPY of 128-dim rows without an
/// index went 120k -> 196k rows/s.
#[cfg(not(target_arch = "wasm32"))]
fn numbers(s: &str, i: &mut usize) -> Option<Vec<f32>> {
    let b = s.as_bytes();
    // Past the `[` its caller found at `i`.
    #[allow(clippy::arithmetic_side_effects)]
    let mut j = *i + 1;
    let mut out = Vec::new();
    // Whether a number was written with a fraction or an exponent: a list of
    // whole `f32`s holding one may have rounded it to a whole one, and is
    // read a value at a time, as written where it did (`quick_vector`).
    let mut floats = false;
    // An `f32` is an eighth of a `Value`: a request's budget is charged one
    // for each eight begun, sixteen at a time, given back where the general
    // path reads the list instead -- and charges it again, or refuses it
    // past the budget.
    let mut charged = crate::engine::Charged(0);
    // A space is looked for only where a byte could start one: a call a
    // side was an eighth of a vector's reading.
    let space = |j: &mut usize| {
        if b.get(*j).is_some_and(|&c| c <= b' ' || c >= 0x80) {
            skip_ws(s, j);
        }
    };
    loop {
        space(&mut j);
        if !matches!(b.get(j), Some(b'-' | b'0'..=b'9')) {
            return None;
        }
        let x = match crate::num::clinger(b, &mut j, &mut floats) {
            Some(x) => x,
            None => {
                let (text, is_float) = number_at(s, &mut j);
                floats |= is_float;
                match is_float {
                    true => crate::num::parse_f64(text)?,
                    false => crate::num::parse_i64(text)? as f64,
                }
            }
        };
        out.push(x as f32);
        charged.every(out.len(), 3).ok()?;
        space(&mut j);
        match b.get(j) {
            // Past the byte `get` found.
            #[allow(clippy::arithmetic_side_effects)]
            Some(b',') => j += 1,
            Some(b']') => {
                // Past the byte `get` found.
                #[allow(clippy::arithmetic_side_effects)]
                let end = j + 1;
                let list = s.get(*i..end).unwrap_or_default();
                if floats
                    && crate::value::whole_f32s(&out)
                    && crate::num::hides_rounding(list, &out)
                {
                    return None;
                }
                charged.rest(out.len(), 3).ok()?;
                *i = end;
                return Some(out);
            }
            _ => return None,
        }
    }
}

/// Steps over the value at `i`, which a reading of the same text found
/// well formed: a string and its escapes, and every container it opens,
/// nothing built. What a parameter read again as written passes over in the
/// ones beside it (`exact_params`).
fn skip_value(s: &str, i: &mut usize) -> Result<()> {
    let b = s.as_bytes();
    let mut depth = 0usize;
    // To the next byte that can end the value or open or close one, in a
    // loop of one test a byte: a byte at a time through a `match`, stepping
    // over a page's numbers was 11 instructions a byte.
    let mut j = *i;
    loop {
        let Some(at) = b.get(j..).and_then(|t| {
            t.iter()
                .position(|c| matches!(c, b'"' | b'[' | b']' | b'{' | b'}' | b','))
        }) else {
            return Err(Error::Query("unexpected end of JSON".into()));
        };
        // To the byte `position` found past `j`: inside the text.
        #[allow(clippy::arithmetic_side_effects)]
        {
            j += at;
        }
        match b[j] {
            b'"' => {
                // Past the quote at `j`.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    j += 1;
                }
                loop {
                    match b.get(j) {
                        None => return Err(Error::Query("unterminated JSON string".into())),
                        // Past the byte `get` found and the one it escapes:
                        // one past the text's end at most, which the next
                        // `get` finds none at.
                        #[allow(clippy::arithmetic_side_effects)]
                        Some(b'\\') => j += 2,
                        Some(b'"') => break,
                        // Past the byte `get` found.
                        #[allow(clippy::arithmetic_side_effects)]
                        _ => j += 1,
                    }
                }
            }
            // One a byte stepped past: under the text's length.
            #[allow(clippy::arithmetic_side_effects)]
            b'[' | b'{' => depth += 1,
            b']' | b'}' | b',' if depth == 0 => break,
            // Above 0: the arm before takes a close at 0.
            #[allow(clippy::arithmetic_side_effects)]
            b']' | b'}' => depth -= 1,
            _ => {}
        }
        // Past the byte at `j`, or the string's closing quote.
        #[allow(clippy::arithmetic_side_effects)]
        {
            j += 1;
        }
    }
    *i = j;
    Ok(())
}

/// Where the value of the member `name` of the object `s` starts, the
/// members before it stepped over unread; `None` where it holds none.
fn member_at(s: &str, name: &str) -> Result<Option<usize>> {
    let b = s.as_bytes();
    let mut i = 0;
    loop {
        skip_ws(s, &mut i);
        match b.get(i) {
            // Past the byte `get` found.
            #[allow(clippy::arithmetic_side_effects)]
            Some(b'{' | b',') => i += 1,
            _ => return Ok(None),
        }
        skip_ws(s, &mut i);
        if b.get(i) != Some(&b'"') {
            return Ok(None);
        }
        let key = parse_string(s, &mut i)?;
        skip_ws(s, &mut i);
        // Past the `:` a reading of this text found: one past its end at
        // most, where `parse_string` and `skip_ws` leave `i`.
        #[allow(clippy::arithmetic_side_effects)]
        {
            i += 1;
        }
        skip_ws(s, &mut i);
        if key == name {
            return Ok(Some(i));
        }
        skip_value(s, &mut i)?;
    }
}

/// The parameters at `at`, each read as [`parse_json`] reads a value -- a
/// list of numbers alone as written -- with its place, those beside them
/// stepped over unread: the list `src` holds, or where `list` names one,
/// the list that member of the object `src` holds (`POST /query`'s
/// `params`). What `Database::exactly` names is read again so, `at`
/// ascending as it names them, and an embedding beside it is not read a
/// second time.
pub fn exact_params(src: &str, list: Option<&str>, at: &[usize]) -> Result<Vec<(usize, Value)>> {
    let s = src.trim();
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = match list {
        Some(list) => match member_at(s, list)? {
            Some(i) => i,
            None => return Ok(out),
        },
        None => 0,
    };
    skip_ws(s, &mut i);
    // Anything but a list was refused as it was first read ([`params`]).
    if b.get(i) != Some(&b'[') {
        return Ok(out);
    }
    // Past the `[` found at `i`.
    #[allow(clippy::arithmetic_side_effects)]
    {
        i += 1;
    }
    for place in 0.. {
        skip_ws(s, &mut i);
        // Past the last one asked for, the rest is left unread.
        if matches!(b.get(i), Some(b']') | None) || !at.last().is_some_and(|&l| place <= l) {
            break;
        }
        match at.binary_search(&place).is_ok() {
            true => {
                // A parameter read again, held beside the one read first.
                #[cfg(not(target_arch = "wasm32"))]
                crate::engine::charge(1)?;
                out.push((place, parse_exact_at(s, &mut i, 0)?))
            }
            false => skip_value(s, &mut i)?,
        }
        skip_ws(s, &mut i);
        match b.get(i) {
            // Past the byte `get` found.
            #[allow(clippy::arithmetic_side_effects)]
            Some(b',') => i += 1,
            _ => break,
        }
    }
    Ok(out)
}

/// Parses an array starting at `[` element by element; it does *not* apply
/// the vector shortcut to the array itself. Its elements are `depth`
/// containers down -- at 0 values of their own, a query's parameters or a
/// listed member, each read as at the top: `[[0.1, 0.2], 7]` hands a vector
/// and an integer -- and each read as [`parse_json`] reads a value when
/// `exact`.
fn parse_array_at(s: &str, i: &mut usize, depth: usize, exact: bool) -> Result<Vec<Value>> {
    let b = s.as_bytes();
    // Past the `[` each caller found at `i`.
    #[allow(clippy::arithmetic_side_effects)]
    {
        *i += 1;
    }
    let mut items = Vec::new();
    loop {
        skip_ws(s, i);
        if b.get(*i) == Some(&b']') {
            // Past the byte `get` found.
            #[allow(clippy::arithmetic_side_effects)]
            {
                *i += 1;
            }
            break;
        }
        #[cfg(all(target_arch = "wasm32", feature = "statements"))]
        crate::engine::one_more(&mut items)?;
        items.push(match exact {
            true => parse_exact_at(s, i, depth)?,
            false => parse_value_at(s, i, depth)?,
        });
        #[cfg(not(target_arch = "wasm32"))]
        owed(items.len())?;
        skip_ws(s, i);
        match b.get(*i) {
            // Past the byte `get` found.
            #[allow(clippy::arithmetic_side_effects)]
            Some(b',') => *i += 1,
            // Past the byte `get` found.
            #[allow(clippy::arithmetic_side_effects)]
            Some(b']') => {
                *i += 1;
                break;
            }
            _ => return Err(Error::Query("expected `,` or `]` in JSON array".into())),
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    owed_rest(items.len())?;
    Ok(items)
}

/// What a list or a document read natively owes a request's budget of
/// values, asked with its length after each element or member it took:
/// sixty-four at a time, by the length's low bits, and the rest at its end
/// ([`owed_rest`], `engine::charge`). Asked a value at a time, the
/// thread-local -- a call on macOS -- cost a `[0,0,..]` parameter 1.24 ns
/// a value more to read; with a counter of its own, sixteen at a time, 1.0;
/// by the length's bits, 0.73 (docs/design/http.md#a-bodys-values).
#[cfg(not(target_arch = "wasm32"))]
#[inline(always)]
fn owed(len: usize) -> Result<()> {
    match len & 63 {
        0 => crate::engine::charge(64),
        _ => Ok(()),
    }
}

/// [`owed`] at the list's or the document's end: what it left.
#[cfg(not(target_arch = "wasm32"))]
#[inline(always)]
fn owed_rest(len: usize) -> Result<()> {
    match len & 63 {
        0 => Ok(()),
        n => crate::engine::charge(n as u64),
    }
}

/// What reading `v` charged a request's budget of values natively, past
/// the one the list, the document or the reading holding it charged: a
/// list's elements and an object's members one each and what each holds, a
/// vector's `f32`s one in eight ([`owed`], `numbers`) -- at most, a vector
/// the general reading made of a list having charged its every number.
/// What a parameter read again as written gives back first
/// (`fennec_http`'s `exactly_in`), so it counts once, as the one reading a
/// warm request makes of it does; and what the `json` fuzz target holds
/// every reading under a budget to.
#[cfg(not(target_arch = "wasm32"))]
pub fn charged(v: &Value) -> u64 {
    match v {
        Value::List(xs) => xs
            .iter()
            .fold(0u64, |n, x| n.saturating_add(1).saturating_add(charged(x))),
        Value::Object(ms) => ms.iter().fold(0u64, |n, (_, x)| {
            n.saturating_add(1).saturating_add(charged(x))
        }),
        Value::Vector(f) => (f.len() as u64).div_ceil(8),
        _ => 0,
    }
}

/// [`parse_array_at`] of a query's parameters, those at the places `at`
/// names, ascending, read as [`parse_json`] reads a value and the rest as
/// [`parse_value_at`] does: what [`exact_params`] would read again, read so
/// at once.
fn array_at_places(s: &str, i: &mut usize, at: &[usize]) -> Result<Vec<Value>> {
    let b = s.as_bytes();
    // Past the `[` its caller found at `i`.
    #[allow(clippy::arithmetic_side_effects)]
    {
        *i += 1;
    }
    let mut items = Vec::new();
    // The next place named: they come ascending, as the elements do.
    let mut next = at.iter().copied().peekable();
    loop {
        skip_ws(s, i);
        if b.get(*i) == Some(&b']') {
            // Past the byte `get` found.
            #[allow(clippy::arithmetic_side_effects)]
            {
                *i += 1;
            }
            break;
        }
        let place = items.len();
        while next.next_if(|&p| p < place).is_some() {}
        items.push(match next.next_if_eq(&place) {
            Some(_) => parse_exact_at(s, i, 0)?,
            None => parse_value_at(s, i, 0)?,
        });
        #[cfg(not(target_arch = "wasm32"))]
        owed(items.len())?;
        skip_ws(s, i);
        match b.get(*i) {
            // Past the byte `get` found.
            #[allow(clippy::arithmetic_side_effects)]
            Some(b',') => *i += 1,
            // Past the byte `get` found.
            #[allow(clippy::arithmetic_side_effects)]
            Some(b']') => {
                *i += 1;
                break;
            }
            _ => return Err(Error::Query("expected `,` or `]` in JSON array".into())),
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    owed_rest(items.len())?;
    Ok(items)
}

fn expect_word(s: &str, i: &mut usize, w: &str) -> Result<()> {
    // `i` at the word's first byte, which its caller found; `w` 5 bytes at
    // most.
    #[allow(clippy::arithmetic_side_effects)]
    if s.as_bytes().get(*i..*i + w.len()) != Some(w.as_bytes()) {
        return Err(Error::Query(format!("expected `{w}`")));
    }
    // Past the word `get` found.
    #[allow(clippy::arithmetic_side_effects)]
    {
        *i += w.len();
    }
    Ok(())
}

/// The bytes a string's run of characters ends at: its closing quote, a
/// `\` and every control character, which RFC 8259 writes escaped.
static ENDS_RUN: [bool; 256] = {
    let mut ends = [false; 256];
    let mut c = 0;
    while c < 0x20 {
        ends[c] = true;
        // Under 0x20, the loop's test.
        #[allow(clippy::arithmetic_side_effects)]
        {
            c += 1;
        }
    }
    ends[b'"' as usize] = true;
    ends[b'\\' as usize] = true;
    ends
};

/// The string whose opening quote is at `i`, read as RFC 8259 (section 7)
/// writes one: a character under U+0020 is refused, as is an escape other
/// than its eight and a `\u` not followed by four hex digits, each named
/// with its byte (`unwritten`) -- taken, `\q` was `q`, a raw tab a tab and
/// `\u+041` an `A`, the last through `from_str_radix`, which reads a sign
/// (docs/design/http.md#escaped-characters).
fn parse_string(s: &str, i: &mut usize) -> Result<String> {
    let b = s.as_bytes();
    // Past the opening quote each caller found at `i`.
    #[allow(clippy::arithmetic_side_effects)]
    {
        *i += 1;
    }
    let mut out = String::new();
    loop {
        // Up to the next quote, escape or control character, whole: each is
        // ASCII, so the run ends where a character does. One test a byte,
        // in a table (`ENDS_RUN`): the control characters' range tested
        // beside the quote and the `\` was one more a byte, and eight bytes
        // at a time cost a string of a few bytes more than it saved
        // (docs/design/http.md#escaped-characters).
        let run = *i;
        while *i < b.len() && !ENDS_RUN[usize::from(b[*i])] {
            // Under the length the loop's test holds it to.
            #[allow(clippy::arithmetic_side_effects)]
            {
                *i += 1;
            }
        }
        out.push_str(s.get(run..*i).unwrap_or(""));
        let at = *i;
        let c = *b
            .get(at)
            .ok_or_else(|| Error::Query("unterminated JSON string".into()))?;
        // Past the byte `get` found.
        #[allow(clippy::arithmetic_side_effects)]
        {
            *i += 1;
        }
        if c == b'"' {
            return Ok(out);
        }
        if c != b'\\' {
            return Err(unwritten(s, at, Unwritten::Control));
        }
        let escaped = *i;
        let e = *b
            .get(escaped)
            .ok_or_else(|| Error::Query("truncated escape sequence".into()))?;
        // Past the byte `get` found.
        #[allow(clippy::arithmetic_side_effects)]
        {
            *i += 1;
        }
        let c = match e {
            b'"' => '"',
            b'\\' => '\\',
            b'/' => '/',
            b'n' => '\n',
            b't' => '\t',
            b'r' => '\r',
            b'b' => '\u{8}',
            b'f' => '\u{c}',
            b'u' => {
                // Fewer than four bytes left in the text is the same
                // refusal as four that are not all digits, named at its
                // byte: `"\u12"` at the end of a body was "truncated"
                // where `"\u12"}` was named.
                let code = b
                    .get(*i..)
                    .and_then(|rest| rest.get(..4))
                    .and_then(hex4)
                    .ok_or_else(|| unwritten(s, at, Unwritten::Hex))?;
                // Past the four digits `get` found.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    *i += 4;
                }
                // A surrogate is read apart, out of line, handed the bytes
                // after its escape: read inline, or handed the text and
                // `i`, an escape of any other character took two
                // instructions more to read (docs/design/http.md#escaped-characters).
                match char::from_u32(code) {
                    Some(c) => c,
                    None => {
                        let (c, read) = surrogate(b.get(*i..).unwrap_or_default(), code);
                        // Past the escape `surrogate` read, within the text.
                        #[allow(clippy::arithmetic_side_effects)]
                        {
                            *i += read;
                        }
                        c
                    }
                }
            }
            // A control character after the `\` is refused as one, at its
            // own byte: what is wrong there is the raw character.
            ..=0x1f => return Err(unwritten(s, escaped, Unwritten::Control)),
            _ => return Err(unwritten(s, at, Unwritten::Escape)),
        };
        out.push(c);
    }
}

/// Four hex digits, as a `\u` escape writes a UTF-16 unit; `None` for
/// anything else, a sign among it.
#[inline]
fn hex4(digits: &[u8]) -> Option<u32> {
    // Four digits, each under 16, shifted into 16 bits.
    #[allow(clippy::arithmetic_side_effects)]
    digits
        .iter()
        .try_fold(0, |n: u32, &d| Some(n << 4 | (d as char).to_digit(16)?))
}

/// What a string held that RFC 8259 does not write.
enum Unwritten {
    /// A character under U+0020, which a string holds escaped.
    Control,
    /// A `\` before a character no escape of RFC 8259's starts with.
    Escape,
    /// A `\u` and something other than four hex digits.
    Hex,
}

/// The refusal of what a string holds at byte `at` -- the control
/// character, or the `\` its escape starts with -- naming it and the byte,
/// as a number's refusal names its own (`unread`). Out of line: a string's
/// reading carries none of it.
#[cold]
#[inline(never)]
fn unwritten(s: &str, at: usize, what: Unwritten) -> Error {
    let rest = s.get(at..).unwrap_or_default();
    let (name, bytes, after) = match what {
        Unwritten::Control => ("unescaped control character", 0, ""),
        Unwritten::Escape => ("unknown escape", 2, ""),
        Unwritten::Hex => ("invalid \\u escape", 6, ": it takes four hex digits"),
    };
    // A control character as its escape; an escape as the text holds it,
    // its first `bytes` on to the end of a character, short of a quote, a
    // `\` or a control character after its own `\`: the string's end or
    // the next escape is not what was found (`\u12"}` named `\u12`).
    // Pushed, not formatted, and by bytes, not `chars`: each `format!` and
    // iterator adapter is code of its own in the browser module.
    let mut m = String::from(name);
    m.push_str(" `");
    if bytes == 0 {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let c = rest.as_bytes().first().copied().unwrap_or_default();
        m.push_str("\\u00");
        m.push(char::from(HEX[usize::from(c >> 4 & 15)]));
        m.push(char::from(HEX[usize::from(c & 15)]));
    }
    let mut end = rest.len().min(bytes);
    while !rest.is_char_boundary(end) {
        end = end.saturating_add(1);
    }
    let held = rest.as_bytes().get(..end).unwrap_or_default();
    let end = held
        .iter()
        .skip(1)
        .position(|&b| ENDS_RUN[usize::from(b)])
        .map_or(end, |p| p.saturating_add(1));
    m.push_str(rest.get(..end).unwrap_or_default());
    m.push_str("` at byte ");
    int_into(&mut m, i64::try_from(at).unwrap_or(i64::MAX));
    m.push_str(" in a JSON string");
    m.push_str(after);
    Error::Query(m)
}

/// The character a `\u` escape of the surrogate `code` makes, `rest` the
/// bytes after its four digits, and how many of them it takes: with a low
/// half's escape after a high one, the pair's character and those six;
/// U+FFFD and none for any other.
#[cold]
#[inline(never)]
fn surrogate(rest: &[u8], code: u32) -> (char, usize) {
    // A character past the Basic Multilingual Plane is escaped as its UTF-16
    // pair, `\ud83d\ude00` for U+1F600: Python's `json.dumps` and .NET's
    // `Utf8JsonWriter` write every one so by default. Each half read alone,
    // every emoji those SDKs sent was stored as two U+FFFD, and no error said
    // so. A high half followed by `\u` and a low one is the character they
    // make; any other half is U+FFFD, as Go's `encoding/json` reads it, never
    // an error: the reader reads what a file or another system holds too, as
    // it is (docs/design/http.md#escaped-characters). What follows a lone high
    // half is read on its own.
    let low = match code < 0xDC00 {
        true => low_half(rest),
        false => None,
    };
    match low {
        // Within 0x10FFFF: the high half from 0xD800 (a surrogate) and
        // under 0xDC00, the low one from 0xDC00 and under 0xE000.
        #[allow(clippy::arithmetic_side_effects)]
        Some(low) => {
            let pair = 0x10000 + ((code - 0xD800) << 10) + (low - 0xDC00);
            (char::from_u32(pair).unwrap_or('\u{fffd}'), 6)
        }
        None => ('\u{fffd}', 0),
    }
}

/// What a `\u` escape says, `rest` the bytes past its `u`: its character
/// and how many of them it takes, or `None` where four hex digits do not
/// follow. What FennecQL reads one in a text with (`fennec_ql::lexer`), so
/// the two languages hold one reading of a pair and of a lone half; the
/// JSON reader's own arm stays in its loop ([`parse_string`]).
#[cold]
#[inline(never)]
pub fn unicode_escape(rest: &[u8]) -> Option<(char, usize)> {
    let code = hex4(rest.get(..4)?)?;
    if let Some(c) = char::from_u32(code) {
        return Some((c, 4));
    }
    let (c, read) = surrogate(rest.get(4..).unwrap_or_default(), code);
    // The four digits, and none or the six bytes of a low half's escape.
    #[allow(clippy::arithmetic_side_effects)]
    let read = 4 + read;
    Some((c, read))
}

/// The low surrogate the `\u` escape `rest` starts with says, if it starts
/// with one: the second half of a pair whose first [`parse_string`] has
/// read.
fn low_half(rest: &[u8]) -> Option<u32> {
    match rest {
        [b'\\', b'u', hex @ ..] => {
            hex4(hex.get(..4)?).filter(|low| (0xDC00..=0xDFFF).contains(low))
        }
        _ => None,
    }
}

/// Parses a JSON object into field-value pairs.
///
/// A **document** is an object: the HTTP body and internal imports come
/// through this entry, each member a field. A member that is an object is
/// a value for a `json` field, which the schema then takes or refuses.
pub fn parse_object(src: &str) -> Result<Vec<(String, Value)>> {
    parse_object_listing(src, "")
}

/// An object as [`parse_object`] reads one, but the member named `list` read
/// as [`parse_params`] reads a list: each element keeps its type, where an
/// array of numbers read as a value is a vector. A query's parameters are
/// that list -- read as a vector, `[123456789]` handed the query the `f32`
/// 123456792, and `[19.99]` 19.989999771118164.
pub fn parse_object_listing(src: &str, list: &str) -> Result<Vec<(String, Value)>> {
    listing(src, list, &[], Places::default())
}

/// What names the places of a listed member's elements to read as
/// [`parse_json`] reads a value, asked once that member is reached with the
/// members before it. The browser module names none: nothing there, not a
/// byte.
#[cfg(not(target_arch = "wasm32"))]
type Places<'a> = Option<&'a mut Lister<'a>>;
/// Handed the members before the listed one, the places of its elements to
/// read as written, if any.
#[cfg(not(target_arch = "wasm32"))]
pub type Lister<'a> = dyn FnMut(&[(String, Value)]) -> Option<std::sync::Arc<[usize]>> + 'a;
#[cfg(target_arch = "wasm32")]
type Places<'a> = std::marker::PhantomData<&'a ()>;

/// [`parse_object_listing`], the listed member's elements at the places
/// `places` names, ascending, read as [`parse_json`] reads a value -- a list
/// of numbers alone as written -- in the one read: `POST /query`'s text
/// comes before its parameters, and its last request named the places it
/// read again so (`api::parse_query`). Natively alone: the browser module
/// reads its parameters' JSON whole, again, where one is named.
#[cfg(not(target_arch = "wasm32"))]
pub fn parse_object_listing_at(
    src: &str,
    list: &str,
    places: &mut Lister<'_>,
) -> Result<Vec<(String, Value)>> {
    listing(src, list, &[], Some(places))
}

/// [`parse_object_listing`], the listed member's elements read as
/// [`parse_json`] reads a value: a list of numbers alone as written, where
/// a json field is given one (`Database::exactly`).
pub fn parse_object_listing_exact(src: &str, list: &str) -> Result<Vec<(String, Value)>> {
    listing(src, list, &[list], Places::default())
}

fn listing(src: &str, list: &str, json: &[&str], places: Places) -> Result<Vec<(String, Value)>> {
    let s = src.trim();
    let mut i = 0;
    let out = document(s, &mut i, list, json, places)?;
    skip_ws(s, &mut i);
    if i != s.len() {
        return Err(Error::Query("trailing characters after JSON".into()));
    }
    Ok(out)
}

/// Object or array of objects -> list of documents.
pub fn parse_documents(src: &str) -> Result<Vec<Vec<(String, Value)>>> {
    parse_documents_json(src, &[])
}

/// [`parse_documents`], the members named in `json` -- a collection's json
/// fields -- read as [`parse_json`] reads a value: their numbers as written,
/// where any other member's array of numbers alone is the vector an
/// embedding travels as.
pub fn parse_documents_json(src: &str, json: &[&str]) -> Result<Vec<Vec<(String, Value)>>> {
    let s = src.trim();
    let b = s.as_bytes();
    let mut i = 0;
    skip_ws(s, &mut i);
    let out = match b.get(i) {
        Some(b'[') => {
            // Past the byte `get` found.
            #[allow(clippy::arithmetic_side_effects)]
            {
                i += 1;
            }
            let mut docs = Vec::new();
            loop {
                skip_ws(s, &mut i);
                if b.get(i) == Some(&b']') {
                    // Past the byte `get` found.
                    #[allow(clippy::arithmetic_side_effects)]
                    {
                        i += 1;
                    }
                    break;
                }
                docs.push(document(s, &mut i, "", json, Places::default())?);
                // Each document a value, as a list's element is: `[{},{},..]`
                // was 22 M empty rows read into no budget from 64 MiB.
                #[cfg(not(target_arch = "wasm32"))]
                owed(docs.len())?;
                skip_ws(s, &mut i);
                match b.get(i) {
                    // Past the byte `get` found.
                    #[allow(clippy::arithmetic_side_effects)]
                    Some(b',') => i += 1,
                    // Past the byte `get` found.
                    #[allow(clippy::arithmetic_side_effects)]
                    Some(b']') => {
                        i += 1;
                        break;
                    }
                    _ => return Err(Error::Query("expected `,` or `]` in JSON array".into())),
                }
            }
            #[cfg(not(target_arch = "wasm32"))]
            owed_rest(docs.len())?;
            docs
        }
        // A lone document is no value of its own, as a parameter list is
        // none: its members are, and the body is one.
        Some(b'{') => vec![document(s, &mut i, "", json, Places::default())?],
        _ => {
            return Err(Error::Query(
                "expected a JSON object or array of objects".into(),
            ))
        }
    };
    skip_ws(s, &mut i);
    if i != s.len() {
        return Err(Error::Query("trailing characters after JSON".into()));
    }
    Ok(out)
}

/// A document at `i`: the member named `list` a parameter list, and those
/// named in `json` read as [`parse_json`] reads a value.
fn document(
    s: &str,
    i: &mut usize,
    list: &str,
    json: &[&str],
    places: Places,
) -> Result<Vec<(String, Value)>> {
    let out = parse_members(s, i, list, json, 0, places)?;
    // A repeated key is not silently overwritten: which one wins depends
    // on the parser, and that is an invisible difference. Asked here of a
    // document's fields, in the order they came; an object's members are
    // asked as it is sorted (`Value::object`). Each beside every one before
    // it, a body of 100 000 keys, 1 MB of them, held a server's thread for
    // 47 s.
    #[cfg(all(target_arch = "wasm32", feature = "statements"))]
    crate::engine::read_on()?;
    let mut met = crate::query::Met::default();
    for (n, (k, _)) in out.iter().enumerate() {
        if met.again(&out, n, |(k, _)| k) {
            return Err(Error::Query(format!("field `{k}` was given twice")));
        }
    }
    Ok(out)
}

/// The members of the object at `i`, in the order written, each value
/// `depth` containers down -- a document's fields at 0.
fn parse_members(
    s: &str,
    i: &mut usize,
    list: &str,
    json: &[&str],
    depth: usize,
    mut places: Places,
) -> Result<Vec<(String, Value)>> {
    #[cfg(target_arch = "wasm32")]
    let _ = &mut places;
    let b = s.as_bytes();
    skip_ws(s, i);
    if b.get(*i) != Some(&b'{') {
        return Err(Error::Query("expected a JSON object".into()));
    }
    // Past the byte `get` found.
    #[allow(clippy::arithmetic_side_effects)]
    {
        *i += 1;
    }
    let mut out: Vec<(String, Value)> = Vec::new();
    loop {
        skip_ws(s, i);
        if b.get(*i) == Some(&b'}') {
            // Past the byte `get` found.
            #[allow(clippy::arithmetic_side_effects)]
            {
                *i += 1;
            }
            break;
        }
        if b.get(*i) != Some(&b'"') {
            return Err(Error::Query(
                "expected a field name in the JSON object".into(),
            ));
        }
        let key = parse_string(s, i)?;
        skip_ws(s, i);
        if b.get(*i) != Some(&b':') {
            return Err(Error::Query("expected `:` in the JSON object".into()));
        }
        // Past the byte `get` found.
        #[allow(clippy::arithmetic_side_effects)]
        {
            *i += 1;
        }
        skip_ws(s, i);
        // A listed member keeps its elements' types, a parameter list's;
        // a json field's, every number.
        let value = if depth == 0 && key == list && b.get(*i) == Some(&b'[') {
            #[cfg(not(target_arch = "wasm32"))]
            let at = places.as_mut().and_then(|p| p(&out));
            #[cfg(target_arch = "wasm32")]
            let at: Option<std::sync::Arc<[usize]>> = None;
            match at {
                Some(at) => Value::List(array_at_places(s, i, &at)?),
                None => Value::List(parse_array_at(s, i, 0, json.contains(&list))?),
            }
        } else if depth == 0 && json.contains(&key.as_str()) {
            parse_exact_at(s, i, 0)?
        } else {
            parse_value_at(s, i, depth)?
        };
        #[cfg(all(target_arch = "wasm32", feature = "statements"))]
        crate::engine::one_more(&mut out)?;
        out.push((key, value));
        #[cfg(not(target_arch = "wasm32"))]
        owed(out.len())?;
        skip_ws(s, i);
        match b.get(*i) {
            // Past the byte `get` found.
            #[allow(clippy::arithmetic_side_effects)]
            Some(b',') => *i += 1,
            // Past the byte `get` found.
            #[allow(clippy::arithmetic_side_effects)]
            Some(b'}') => {
                *i += 1;
                break;
            }
            _ => {
                return Err(Error::Query(
                    "expected `,` or `}` in the JSON object".into(),
                ))
            }
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    owed_rest(out.len())?;
    Ok(out)
}

/// What parameters that are no list are refused with.
pub const PARAMS_LIST: &str = "`params` is a list: [2024, \"rust\"]";

/// Turns a JSON array into a parameter list, nothing into an empty one:
/// anything else is refused, where `{"a": 1}` was `$1`'s value, and `del
/// docs where a != $1` took every row.
///
/// A top-level array is a parameter *list*, not a vector: here `parse`'s
/// "all numbers means vector" shortcut would lose types (`[1999, 2023]` ->
/// two `float`s). That was not a silent bug but a visible wrong answer:
/// `year in [$1, $2]` returned no rows at all. The shortcut stays valid
/// inside nested arrays, so embedding transfer is unaffected.
pub fn parse_params(src: &str) -> Result<Vec<Value>> {
    params(src, false)
}

/// [`parse_params`], each read as [`parse_json`] reads a value: a list of
/// numbers alone as written, where a json field is given one
/// (`Database::exactly`).
pub fn parse_params_exact(src: &str) -> Result<Vec<Value>> {
    params(src, true)
}

fn params(src: &str, exact: bool) -> Result<Vec<Value>> {
    let t = src.trim();
    if t.is_empty() {
        return Ok(Vec::new());
    }
    let mut i = 0;
    skip_ws(t, &mut i);
    if t.as_bytes().get(i) != Some(&b'[') {
        return Err(Error::Query(PARAMS_LIST.into()));
    }
    let items = parse_array_at(t, &mut i, 0, exact)?;
    skip_ws(t, &mut i);
    if i != t.len() {
        return Err(Error::Query("trailing characters after JSON".into()));
    }
    Ok(items)
}

/// The room an object's module asks its memory for before a row
/// [`Database::query_json_within`](crate::engine::Database::query_json_within)
/// writes straight from its document, as [`rows_array_within`] asks it before
/// one it writes from values: refused where there is none, never grown into a
/// trap.
#[cfg(all(target_arch = "wasm32", feature = "statements"))]
pub(crate) fn room_for_row(out: &mut String) -> Result<()> {
    if out.capacity().saturating_sub(out.len()) < ROW_ROOM && room_for_rows(out).is_none() {
        return Err(crate::engine::no_room_to_read());
    }
    Ok(())
}

// The tests count their inputs freely: no bytes of theirs come from outside.
#[cfg(test)]
#[allow(clippy::arithmetic_side_effects)]
mod tests {
    use super::*;

    /// The counted writer stops at the first row past its bound, holding
    /// the bound and that row at the most however many rows are left --
    /// 10 times the bound here -- and writes an answer the bound holds as
    /// [`rows_array_into`] writes it, to the byte at the bound.
    #[test]
    fn the_counted_writer_stops_at_the_row_past_its_bound() {
        let rs = ResultSet {
            columns: vec!["id".into(), "s".into()],
            rows: (0..200)
                .map(|i| Row {
                    id: i,
                    values: vec![Value::Int(i as i64), Value::Text("x".repeat(90))],
                    score: None,
                })
                .collect(),
            ..ResultSet::default()
        };
        let mut whole = String::new();
        rows_array_into(&mut whole, &rs);
        let row = whole.len() / rs.rows.len() + 4;
        let most = whole.len() / 10;
        let mut out = String::new();
        assert!(!rows_array_within(&mut out, &rs, most));
        assert!(
            out.len() > most && out.len() <= most + row,
            "{} of {most}",
            out.len()
        );
        let mut out = String::new();
        assert!(rows_array_within(&mut out, &rs, whole.len()));
        assert_eq!(out, whole);
        let mut out = String::new();
        assert!(!rows_array_within(&mut out, &rs, whole.len() - 1));
        // The refusal names the bound, the flag and how to page.
        let why = past_answer(most).to_string();
        assert!(
            why.contains(PAST_ANSWER) && why.contains(&most.to_string()),
            "{why}"
        );
        assert!(
            why.contains("--http-max-answer-bytes") && why.contains("limit"),
            "{why}"
        );
    }

    /// The words skipped eight bytes at a time escape as a byte at a
    /// time would: every byte to escape, at every place in a word, among
    /// ASCII, UTF-8 and the bytes next to the ones tested for.
    #[test]
    fn escaping_a_word_at_a_time_escapes_every_byte() {
        fn one_at_a_time(s: &str) -> String {
            let mut out = String::from("\"");
            for c in s.chars() {
                match c {
                    '"' => out.push_str("\\\""),
                    '\\' => out.push_str("\\\\"),
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    '\t' => out.push_str("\\t"),
                    c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
                    c => out.push(c),
                }
            }
            out.push('"');
            out
        }
        let pieces = [
            "a", "\"", "\\", "\n", "\u{1}", "\u{1f}", " ", "!", "#", "[", "]", "ş", "€", "😀",
            "\u{7f}", "\t", "\r", "0",
        ];
        let mut seed = 1u64;
        for _ in 0..20_000 {
            let mut s = String::new();
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            let len = (seed >> 58) as usize;
            for _ in 0..len {
                seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                // Mostly plain letters, so whole words pass untested.
                let k = (seed >> 33) as usize % (pieces.len() * 4);
                s.push_str(pieces.get(k).unwrap_or(&"x"));
            }
            let mut out = String::new();
            escape_into(&mut out, &s);
            assert_eq!(out, one_at_a_time(&s), "{s:?}");
        }
    }

    /// An array as the general path reads it, a value at a time: a vector
    /// when every item is a number, as `parse_value` read every array
    /// before the one-pass reader, but for one whose `f32`s would pass for
    /// whole numbers one was not (`quick_vector`).
    fn a_value_at_a_time(s: &str) -> Result<Value> {
        let mut i = 0;
        skip_ws(s, &mut i);
        let items = parse_array_at(s, &mut i, 0, false)?;
        skip_ws(s, &mut i);
        if i != s.len() {
            return Err(Error::Query("trailing characters after JSON".into()));
        }
        Ok(match crate::value::quick_vector(&items) {
            Some(v) => Value::Vector(v),
            None => Value::List(items),
        })
    }

    /// A list as [`parse_json`] reads it a value at a time: what the one
    /// pass as written ([`exact_numbers`]) is held to.
    fn exact_a_value_at_a_time(s: &str) -> Result<Value> {
        let mut i = 0;
        skip_ws(s, &mut i);
        let items = parse_array_at(s, &mut i, 1, false)?;
        skip_ws(s, &mut i);
        if i != s.len() {
            return Err(Error::Query("trailing characters after JSON".into()));
        }
        Ok(Value::List(items))
    }

    fn bits(v: &Result<Value>) -> Option<Vec<u32>> {
        match v {
            Ok(Value::Vector(v)) => Some(v.iter().map(|x| x.to_bits()).collect()),
            _ => None,
        }
    }

    /// A parameter read again as written by its place is the one the whole
    /// list read so holds there, whatever the ones stepped over beside it
    /// hold -- strings with escaped quotes and brackets, objects, lists in
    /// lists -- in a list alone and in `/query`'s body, its text first --
    /// and read at once by its place, in the body's one read, too.
    #[test]
    fn a_parameter_read_again_by_its_place_is_the_lists() {
        let lists = [
            r#"[[0.1, 16777217], "a \"]\" [b", {"k": [1, {"x": "}"}]}, [[1], []], -2.5e3, null, [1.00000001]]"#,
            r#"[[1, 2], true, "\\", [0.1]]"#,
            "[[0.1]]",
            "[]",
            "[0.1, 2]",
            "  [ [3] , [4.5] ]  ",
        ];
        for list in lists {
            let whole = parse_params_exact(list).unwrap();
            let every: Vec<usize> = (0..whole.len()).collect();
            for at in [
                every.clone(),
                vec![0],
                vec![whole.len().saturating_sub(1)],
                vec![],
            ] {
                let want: Vec<(usize, Value)> = at
                    .iter()
                    .filter_map(|&i| Some((i, whole.get(i)?.clone())))
                    .collect();
                assert_eq!(
                    exact_params(list, None, &at).unwrap(),
                    want,
                    "{list} {at:?}"
                );
                let body = format!(r#"{{"query": "get t where \"]\" = $1", "params": {list}}}"#);
                assert_eq!(
                    exact_params(&body, Some("params"), &at).unwrap(),
                    want,
                    "{body}"
                );
                // Read at once at those places, in the one read of the
                // body, the rest as the quick read reads them.
                let params = |obj: Vec<(String, Value)>| match obj.into_iter().last() {
                    Some((k, Value::List(v))) if k == "params" => v,
                    other => panic!("{other:?}"),
                };
                let quick = params(parse_object_listing(&body, "params").unwrap());
                let hinted = params(
                    parse_object_listing_at(&body, "params", &mut |before| {
                        assert!(matches!(before, [(k, Value::Text(_))] if k == "query"));
                        Some(at.clone().into())
                    })
                    .unwrap(),
                );
                assert_eq!(hinted.len(), quick.len());
                for (i, v) in hinted.iter().enumerate() {
                    match want.iter().find(|(j, _)| *j == i) {
                        Some((_, w)) => assert_eq!(v, w, "{body} {i}"),
                        None => assert_eq!(v, &quick[i], "{body} {i}"),
                    }
                }
            }
        }
        // What is no list holds none, and is refused where it is read first.
        let one = r#"{"a": [0.1, 2]}"#;
        assert_eq!(exact_params(one, None, &[0]).unwrap(), []);
        for read in [parse_params, parse_params_exact] {
            assert_eq!(
                read(one).unwrap_err().to_string(),
                "query error: `params` is a list: [2024, \"rust\"]"
            );
        }
        assert_eq!(
            exact_params(r#"{"query": "x"}"#, Some("params"), &[0]).unwrap(),
            []
        );
    }

    /// The vector shortcut reads its numbers in one pass where Clinger's
    /// path takes them, and every vector -- every refusal, every list -- is
    /// the one read a value at a time, to the bit: -0 and -0.0, 19 digits
    /// and 20, exponents near and past 22, integers past 2^53 and `i64`,
    /// and the runs of `[0-9.eE+-]` that are no number at all. A list read
    /// as written in one pass is too.
    #[test]
    fn a_vector_read_in_one_pass_is_the_one_read_a_value_at_a_time() {
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut next = move |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        let digits = |next: &mut dyn FnMut(u64) -> u64, n: u64| -> String {
            (0..n).map(|_| char::from(b'0' + next(10) as u8)).collect()
        };
        let fixed = [
            "0",
            "-0",
            "0.0",
            "-0.0",
            "00",
            "-01.5",
            "1.",
            "1.e5",
            "1e",
            "1e+",
            "1e-",
            "1.2.3",
            "1-2",
            "--1",
            "1e5e5",
            "9007199254740992",
            "9007199254740993",
            "-9007199254740993",
            "9223372036854775807",
            "9223372036854775808",
            "-9223372036854775808",
            "99999999999999999999",
            "1e22",
            "1e23",
            "1.5e22",
            "1e-22",
            "1e-23",
            "1E+05",
            "4e0400",
            "0.1",
            "0.30000000000000004",
            "1234567890123456789",
            "12345678901234567890",
            "0.0000000000000000000001234",
            "1e-400",
            "1e400",
            "-1e-400",
            "7.038531e-26",
        ];
        let mut texts: Vec<String> = fixed.iter().map(|t| format!("[{t}]")).collect();
        texts.push(format!("[{}]", fixed.join(", ")));
        for _ in 0..40_000 {
            let n = 1 + next(12);
            let items: Vec<String> = (0..n)
                .map(|_| {
                    let mut t = String::new();
                    if next(3) == 0 {
                        t.push('-');
                    }
                    let zeros = next(4);
                    t.push_str(&"0".repeat(zeros as usize));
                    let int = next(22);
                    t.push_str(&digits(&mut next, int));
                    if t.is_empty() || t == "-" {
                        t.push('0');
                    }
                    if next(3) > 0 {
                        t.push('.');
                        let frac = 1 + next(22);
                        t.push_str(&digits(&mut next, frac));
                    }
                    if next(4) == 0 {
                        t.push(['e', 'E'][next(2) as usize]);
                        match next(3) {
                            0 => t.push('-'),
                            1 => t.push('+'),
                            _ => {}
                        }
                        let e = 1 + next(3);
                        t.push_str(&digits(&mut next, e));
                    }
                    if next(200) == 0 {
                        t.push(['.', 'e', '-', '+', '1'][next(5) as usize]);
                    }
                    t
                })
                .collect();
            let sep = [",", ", ", " ,\n"][next(3) as usize];
            texts.push(format!("[{}]", items.join(sep)));
        }
        let (mut vectors, mut refused) = (0, 0);
        for t in &texts {
            let (one, each) = (parse_json(t), exact_a_value_at_a_time(t));
            assert_eq!(format!("{one:?}"), format!("{each:?}"), "{t}");
            let (one, each) = (parse(t), a_value_at_a_time(t));
            assert_eq!(bits(&one), bits(&each), "{t}");
            assert_eq!(one.is_err(), each.is_err(), "{t}");
            if !matches!(one, Ok(Value::Vector(_))) {
                assert_eq!(format!("{one:?}"), format!("{each:?}"), "{t}");
            }
            vectors += bits(&one).is_some() as u32;
            refused += one.is_err() as u32;
        }
        // Both kinds were tried, many times over: a number past a float's
        // range among them -- a third of the exponents are of three digits
        // -- is a refusal both ways, where it was an infinity or 0.
        assert!(vectors > 25_000 && refused > 10_000, "{vectors} {refused}");
    }

    #[test]
    fn roundtrip() {
        let v = Value::List(vec![
            Value::Int(1),
            Value::Text("a\"b\n".into()),
            Value::Bool(false),
            Value::Null,
        ]);
        let s = to_string(&v);
        assert_eq!(parse(&s).unwrap(), v);
    }

    /// The reader walks bytes, and reads what it read walking `char`s: a
    /// space of any script between tokens, a string of any script whole,
    /// escapes of every kind, and the errors, named as they were.
    #[test]
    fn the_reader_reads_every_script() {
        assert_eq!(
            parse("\u{a0}[1,\u{2003}2.5]\u{3000}").unwrap(),
            Value::Vector(vec![1.0, 2.5])
        );
        assert_eq!(
            parse(r#""a\u00e9b ü \"q\" \\ \/ \n\t 日本語""#).unwrap(),
            Value::Text("aéb ü \"q\" \\ / \n\t 日本語".into())
        );
        // An unknown escape is refused, naming the character it is before
        // whole (`a_string_is_read_as_rfc_8259_writes_one`).
        assert!(parse(r#""\é\x""#)
            .unwrap_err()
            .to_string()
            .contains("unknown escape `\\é` at byte 1"));
        assert_eq!(
            parse(r#""\ud800""#).unwrap(),
            Value::Text("\u{fffd}".into())
        );
        let o = parse_object("{\"é\": \"ü\",\u{a0}\"n\": -1.5e3, \"i\": -7}").unwrap();
        assert_eq!(
            o,
            vec![
                ("é".to_string(), Value::Text("ü".into())),
                ("n".to_string(), Value::Float(-1500.0)),
                ("i".to_string(), Value::Int(-7)),
            ]
        );
        let err = |src: &str| parse(src).unwrap_err().to_string();
        assert!(err("é").contains("unexpected JSON character `é`"));
        assert!(err(r#""\u12""#).contains("invalid \\u escape `\\u12` at byte 1"));
        assert!(err(r#""\u12é""#).contains("invalid \\u escape"));
        assert!(err(r#""abc"#).contains("unterminated JSON string"));
        assert!(err("[1 2]").contains("expected `,` or `]`"));
        assert!(err("nul").contains("expected `null`"));
        assert!(err("1.2.3").contains("invalid number `1.2.3`"));
        assert!(err("[1] x").contains("trailing characters"));
    }

    /// A character past the Basic Multilingual Plane escaped as its UTF-16
    /// pair -- as Python's `json.dumps` writes every one, and .NET's
    /// `Utf8JsonWriter` in upper case -- reads as itself, sampled across
    /// U+10000 to U+10FFFF, in a key, a value, a document and a parameter.
    /// A lone or reversed half is U+FFFD, and what follows it reads on its
    /// own, a refusal too.
    #[test]
    fn an_escaped_surrogate_pair_is_one_character() {
        let pair = |c: char, upper: bool| {
            let mut units = [0u16; 2];
            let units = c.encode_utf16(&mut units);
            assert_eq!(units.len(), 2, "{c:?}");
            units
                .iter()
                .map(|u| match upper {
                    true => format!("\\u{u:04X}"),
                    false => format!("\\u{u:04x}"),
                })
                .collect::<String>()
        };
        // Every 97th character past the BMP, 10 811 of them, and the ends
        // of each half's range; 33 of those and the ends under Miri, which
        // took the whole sweep 7 to 9 minutes of CI's runner
        // (docs/design/conventions.md#miri).
        let (stride, sweep) = if cfg!(miri) {
            (97 * 331, 38)
        } else {
            (97, 10_816)
        };
        let sampled = (0x10000..=0x10FFFFu32)
            .step_by(stride)
            .chain([0x103FF, 0x10400, 0x1F600, 0x10FC00, 0x10FFFF]);
        let mut n = 0;
        for (k, code) in sampled.enumerate() {
            let c = char::from_u32(code).unwrap();
            let escaped = pair(c, k % 2 == 1);
            assert_eq!(
                parse(&format!("\"a{escaped}b\"")).unwrap(),
                Value::Text(format!("a{c}b")),
                "U+{code:X} as {escaped}"
            );
            n += 1;
        }
        assert_eq!(n, sweep);
        let smile = pair('😀', false);
        let truck = pair('🚚', true);
        assert_eq!(
            parse_documents(&format!(r#"[{{"k{smile}": "{smile}{truck} {smile}"}}]"#)).unwrap(),
            vec![vec![("k😀".to_string(), Value::Text("😀🚚 😀".into()))]]
        );
        assert_eq!(
            parse_params(&format!(r#"["{smile}", ["{truck}"], {{"{truck}": 1}}]"#)).unwrap()[..2],
            [
                Value::Text("😀".into()),
                Value::List(vec![Value::Text("🚚".into())])
            ]
        );
        assert_eq!(
            to_string(&parse_json(&format!(r#"{{"{truck}": "{smile}"}}"#)).unwrap()),
            r#"{"🚚":"😀"}"#
        );
        // A half alone, either half first, a high one before a pair or
        // before anything else: U+FFFD, the rest read as it was.
        for (text, read) in [
            (r#""\ud83d""#, "\u{fffd}"),
            (r#""\ude00""#, "\u{fffd}"),
            (r#""\ude00\ud83d""#, "\u{fffd}\u{fffd}"),
            (r#""\ude00\ude00""#, "\u{fffd}\u{fffd}"),
            (r#""\ud83d\ud83d\ude00""#, "\u{fffd}😀"),
            (r#""\ud83dx\ude00""#, "\u{fffd}x\u{fffd}"),
            (r#""\ud83d\n""#, "\u{fffd}\n"),
            (r#""\ud83d\u0041""#, "\u{fffd}A"),
            (r#""\ud83d\\ude00""#, "\u{fffd}\\ude00"),
            (r#""\ud83d😀""#, "\u{fffd}😀"),
        ] {
            assert_eq!(parse(text).unwrap(), Value::Text(read.into()), "{text}");
        }
        let err = |src: &str| parse(src).unwrap_err().to_string();
        assert!(err(r#""\ud83d\u12""#).contains("invalid \\u escape `\\u12` at byte 7"));
        assert!(err(r#""\ud83d\udx00""#).contains("invalid \\u escape"));
    }

    /// A string is read as RFC 8259 (section 7) writes one: a character
    /// under U+0020, an escape other than its eight and a `\u` not followed
    /// by four hex digits are refused, naming what was found and its byte,
    /// through every entry the reader has, a key's string too; its eight
    /// escapes, `\u` in either case and every other character read as what
    /// they say. Taken, `\q` read as `q`, a raw tab as a tab, and `\u+041`
    /// as `A` (`from_str_radix` reads a sign).
    #[test]
    fn a_string_is_read_as_rfc_8259_writes_one() {
        for (text, read) in [
            (r#""\"\\\/\b\f\n\r\t""#, "\"\\/\u{8}\u{c}\n\r\t"),
            (r#""\u0041\u00e9\u00E9\u20ac\uFFFF""#, "Aéé€\u{ffff}"),
            (r#""\u0000\u001f\u007f""#, "\0\u{1f}\u{7f}"),
            (
                "\"a\u{7f}é\u{80}\u{9f} \u{2028}\"",
                "a\u{7f}é\u{80}\u{9f} \u{2028}",
            ),
            (r#""a\\q""#, "a\\q"),
        ] {
            assert_eq!(parse(text).unwrap(), Value::Text(read.into()), "{text}");
            let member = format!(r#"[{{{text}: {text}}}]"#);
            assert_eq!(
                parse_documents(&member).unwrap(),
                vec![vec![(read.to_string(), Value::Text(read.into()))]],
                "{member}"
            );
        }
        for (text, what, byte) in [
            (r#""\q""#, "unknown escape `\\q`", 1),
            (r#""ab\'""#, "unknown escape `\\'`", 3),
            (r#""\x41""#, "unknown escape `\\x`", 1),
            (r#""\U0041""#, "unknown escape `\\U`", 1),
            (r#""\ ""#, "unknown escape `\\ `", 1),
            (r#""\é""#, "unknown escape `\\é`", 1),
            ("\"a\tb\"", "unescaped control character `\\u0009`", 2),
            ("\"\u{0}\"", "unescaped control character `\\u0000`", 1),
            ("\"é\n\"", "unescaped control character `\\u000a`", 3),
            ("\"\u{1f}\"", "unescaped control character `\\u001f`", 1),
            ("\"\\\r\"", "unescaped control character `\\u000d`", 2),
            (r#""\u+041""#, "invalid \\u escape `\\u+041`", 1),
            (r#""\u-041""#, "invalid \\u escape `\\u-041`", 1),
            (r#""\u 041""#, "invalid \\u escape `\\u 041`", 1),
            (r#""x\u00g1""#, "invalid \\u escape `\\u00g1`", 2),
            (r#""\u0é0""#, "invalid \\u escape `\\u0é0`", 1),
            ("\"\\u0\u{1}00\"", "invalid \\u escape `\\u0`", 1),
            (r#""\ud83d\u+e00""#, "invalid \\u escape `\\u+e00`", 7),
            // Fewer than four digits, whatever follows in the text, named
            // short of the quote, the `\` or the character ending them.
            (r#""\u12""#, "invalid \\u escape `\\u12`", 1),
            (r#""\u1""#, "invalid \\u escape `\\u1`", 1),
            (r#""\u""#, "invalid \\u escape `\\u`", 1),
            (r#""\u12\n""#, "invalid \\u escape `\\u12`", 1),
            (r#""a\ud83d\u12""#, "invalid \\u escape `\\u12`", 8),
        ] {
            // At `byte`, or `k` bytes further in where the text is.
            let says = |k: usize| format!("{what} at byte {} in a JSON string", byte + k);
            let refused = |read: Result<()>, k: usize, how: &str| {
                let e = read.expect_err(how).to_string();
                assert!(e.contains(&says(k)), "{how}: {e}");
            };
            refused(parse(text).map(drop), 0, text);
            refused(parse_json(text).map(drop), 0, text);
            let key = format!("[{{{text}: 1}}]");
            refused(parse_documents(&key).map(drop), 2, &key);
            let value = format!(r#"{{"k": {text}}}"#);
            refused(parse_object(&value).map(drop), 6, &value);
            let param = format!("[1, {text}]");
            refused(parse_params(&param).map(drop), 4, &param);
            let listed = format!(r#"{{"params": [{text}]}}"#);
            refused(
                parse_object_listing(&listed, "params").map(drop),
                12,
                &listed,
            );
        }
        // Each character a string holds unescaped reads as itself, wherever
        // it stands, and each control character is refused at its byte: the
        // table a run ends by (`ENDS_RUN`) holds the three and nothing else,
        // every ASCII byte tried and characters whose bytes are past ASCII's,
        // leading and following. Under Miri a few of the ASCII ones, alone
        // and among five more: the whole was 76 to 100 s of CI's runner.
        let (each, lens) = if cfg!(miri) { (19, 5) } else { (1, 1) };
        let held = (0x20u8..0x80)
            .step_by(each)
            .filter(|c| !matches!(c, b'"' | b'\\'))
            .map(char::from)
            .chain(['\u{80}', 'é', 'ÿ', '\u{7ff}', '日', '\u{ffff}', '😀']);
        for c in held {
            for len in (0..6).step_by(lens) {
                for at in 0..=len {
                    let text = format!("{}{c}{}", "a".repeat(at), "b".repeat(len - at));
                    let read = parse(&format!("[\"{text}\", 1]")).unwrap();
                    assert_eq!(read, Value::List(vec![Value::Text(text), Value::Int(1)]));
                }
            }
        }
        for c in (0u8..0x20).step_by(each).map(char::from) {
            for at in (0..6).step_by(lens) {
                let text = format!("[\"{}{c}b\", 1]", "a".repeat(at));
                let e = parse(&text).unwrap_err().to_string();
                let escaped = format!("`\\u{:04x}` at byte {}", u32::from(c), 2 + at);
                assert!(e.contains(&escaped), "{text:?}: {e}");
            }
        }
        // A text that ends inside a `\u`'s digits is refused as one whose
        // digits end in a quote is, at its byte.
        for text in [r#""\u12"#, r#""\u"#, r#"{"k": "\u004"#] {
            let at = text.find('\\').unwrap();
            let e = parse(text).unwrap_err().to_string();
            let says = format!(
                "invalid \\u escape `{}` at byte {at} in a JSON string",
                &text[at..]
            );
            assert!(e.contains(&says), "{text}: {e}");
        }
        // Between values a control character is no string's, and the
        // reader's refusal of it is the one it was.
        assert!(parse("[1,\u{1}2]")
            .unwrap_err()
            .to_string()
            .contains("unexpected JSON character"));
    }

    /// A number past a float's range is refused wherever JSON holds one --
    /// a value, a vector's component, a list's element, a document's
    /// member, a parameter, a json field's object -- naming it, the byte it
    /// starts at and the range, where it read as an infinity (written back
    /// as `null`) or 0. The largest and smallest `f64`s read.
    #[test]
    fn a_number_past_a_float_s_range_is_refused_naming_it() {
        let large = "is past a float's range: a float is at most 1.7976931348623157e308";
        let small = "is past a float's range: a float is 0 or at least 5e-324";
        let refused = |read: Result<()>, says: String| {
            let e = read.expect_err(&says).to_string();
            assert!(e.contains(&says), "{e}");
        };
        for (text, says) in [
            ("1e400", format!("number `1e400` at byte 0 {large}")),
            (
                "[0.5, -1e400]",
                format!("number `-1e400` at byte 6 {large}"),
            ),
            ("[1, 1e-400]", format!("number `1e-400` at byte 4 {small}")),
        ] {
            refused(parse(text).map(drop), says);
        }
        let nested = parse_json(r#"{"a": {"b": [1, 2e999]}}"#).map(drop);
        refused(nested, format!("number `2e999` at byte 16 {large}"));
        let documents = parse_documents_json(r#"[{"x": 1}, {"x": 9e-999}]"#, &[]).map(drop);
        refused(documents, format!("number `9e-999` at byte 17 {small}"));
        let params = parse_params("[1, [2.5, 1e309]]").map(drop);
        refused(params, format!("number `1e309` at byte 10 {large}"));
        // A whole number past an `i64` is the float it says, past the range
        // too; one that long is named by its first 40 characters.
        let whole = format!("1{}", "0".repeat(400));
        let head = format!("number `1{}... (401 characters)` at byte 0", "0".repeat(39));
        refused(parse(&whole).map(drop), format!("{head} {large}"));
        // Its words end in the range's, which a reader of a text handed in
        // tells it apart by (`num::past_range`); a malformed number's do
        // not, and name it by its first 40 characters too.
        let Err(Error::Query(m)) = parse("[1, -1e-400]") else {
            panic!("not a query error")
        };
        assert!(crate::num::past_range(&m), "{m}");
        let malformed = format!("1{}", "-1".repeat(30));
        let Err(Error::Query(m)) = parse(&malformed) else {
            panic!("not a query error")
        };
        assert!(!crate::num::past_range(&m), "{m}");
        let named = format!("invalid number `{}... (61 characters)`", &malformed[..40]);
        assert_eq!(m, named);
        assert_eq!(
            parse_params("[1.7976931348623157e308, -5e-324, -0e999]").unwrap(),
            [
                Value::Float(f64::MAX),
                Value::Float(-5e-324),
                Value::Float(-0.0)
            ]
        );
    }

    #[test]
    fn numeric_array_becomes_vector() {
        assert_eq!(
            parse("[0.1, 0.2, 3]").unwrap(),
            Value::Vector(vec![0.1, 0.2, 3.0])
        );
    }

    /// A top-level array is a parameter list: every element keeps its type.
    /// When the vector shortcut leaked in here, `[1999, 2023]` became two
    /// `float`s and `year in [$1, $2]` returned no rows at all.
    #[test]
    fn top_level_params_keep_their_type() {
        let p = parse_params("[1999, 2023]").unwrap();
        assert_eq!(p, vec![Value::Int(1999), Value::Int(2023)]);
        // A single parameter is not an array either.
        assert_eq!(parse_params("[7]").unwrap(), vec![Value::Int(7)]);
        // The shortcut stays valid in a nested array: embedding transfer is fine.
        assert_eq!(
            parse_params("[[0.1, 0.2]]").unwrap(),
            vec![Value::Vector(vec![0.1, 0.2])]
        );
        assert_eq!(parse_params("[]").unwrap(), Vec::<Value>::new());
        assert_eq!(parse_params("  ").unwrap(), Vec::<Value>::new());
        assert!(parse_params("[1] 2").is_err());
    }

    #[test]
    fn objects_become_documents() {
        let d = parse_object(r#"{"a": 1, "b": "x", "c": [0.1, 0.2], "d": null}"#).unwrap();
        assert_eq!(d.len(), 4);
        assert_eq!(d[0], ("a".to_string(), Value::Int(1)));
        assert_eq!(d[2].1, Value::Vector(vec![0.1, 0.2]));
        assert_eq!(d[3].1, Value::Null);

        let docs = parse_documents(r#"[{"a": 1}, {"a": 2}]"#).unwrap();
        assert_eq!(docs.len(), 2);
        assert_eq!(parse_documents(r#"{"a": 1}"#).unwrap().len(), 1);
        assert_eq!(parse_documents("[]").unwrap().len(), 0);

        // A nested object is a `json` field's value, its members sorted and
        // its lists exact; a key twice in it is refused.
        let d = parse_object(r#"{"a": {"z": [1, 2.5], "b": {"c": null}}}"#).unwrap();
        assert_eq!(
            d[0].1,
            Value::Object(vec![
                ("b".into(), Value::Object(vec![("c".into(), Value::Null)])),
                (
                    "z".into(),
                    Value::List(vec![Value::Int(1), Value::Float(2.5)])
                ),
            ])
        );
        assert!(parse_object(r#"{"a": {"b": 1, "b": 2}}"#).is_err());
        // A repeated key does not silently pick a winner.
        assert!(parse_object(r#"{"a": 1, "a": 2}"#).is_err());
        assert!(parse_object("[]").is_err());
        assert!(parse_documents("5").is_err());
        assert!(parse_object(r#"{"a": 1} x"#).is_err());
    }

    /// Wherever the two stand in a wide document, whose names are looked up
    /// past the first of them.
    #[test]
    fn a_field_given_twice_is_refused_however_many_there_are() {
        let of = |names: &[String]| {
            let members: Vec<_> = names.iter().map(|n| format!("\"{n}\": 1")).collect();
            format!("{{{}}}", members.join(", "))
        };
        let wide: Vec<String> = (0..36).map(|i| format!("f{i}")).collect();
        assert_eq!(parse_object(&of(&wide)).unwrap().len(), 36);
        for (n, m) in [(0, 1), (0, 35), (30, 31), (31, 32), (32, 33), (34, 35)] {
            let mut names = wide.clone();
            names[m] = names[n].clone();
            assert_eq!(
                parse_object(&of(&names)).unwrap_err().to_string(),
                format!("query error: field `f{n}` was given twice"),
            );
        }
        // One pass over a body's names, not each beside every other: past
        // Miri's patience, which reads a byte in microseconds.
        if !cfg!(miri) {
            let many: Vec<String> = (0..100_000).map(|i| format!("g{i}")).collect();
            assert_eq!(parse_object(&of(&many)).unwrap().len(), 100_000);
        }
    }

    /// A query body's parameters are a list whose elements keep their types.
    #[test]
    fn an_object_goes_out_as_it_came_in() {
        let text = r#"{"a":[1,2.5,"x",[true]],"b":{"c":null,"d":-7},"e":0.1}"#;
        let v = parse(text).unwrap();
        assert_eq!(to_string(&v), text);
        // Sorted by key on the way in, whatever order it was written in.
        assert_eq!(
            to_string(&parse(r#"{"b":1,"a":2}"#).unwrap()),
            r#"{"a":2,"b":1}"#
        );
    }

    #[test]
    fn exact_parameters_keep_their_digits() {
        let text = "[[0.1, 12345678901, 3], 7, {\"a\": [1.5]}]";
        assert_eq!(
            parse_params(text).unwrap()[0],
            Value::Vector(vec![0.1, 12345678901.0, 3.0])
        );
        assert_eq!(
            parse_params_exact(text).unwrap(),
            vec![
                parse_json("[0.1, 12345678901, 3]").unwrap(),
                Value::Int(7),
                parse_json(r#"{"a": [1.5]}"#).unwrap()
            ]
        );
        assert_eq!(
            parse_params_exact("[0.1, 2]").unwrap(),
            vec![Value::Float(0.1), Value::Int(2)]
        );
        let body = r#"{"query": "q", "params": [[19.99, 1]]}"#;
        assert_eq!(
            parse_object_listing_exact(body, "params").unwrap()[1].1,
            Value::List(vec![Value::List(vec![Value::Float(19.99), Value::Int(1)])])
        );
    }

    /// `int_into` writes what `to_string` does, the sign and `i64::MIN`'s
    /// 19 digits within its buffer, onto what `out` held.
    #[test]
    fn an_int_is_written_as_to_string_writes_it() {
        let mut ints = vec![0, 1, -1, 9, -9, 10, -10, i64::MAX, i64::MIN, i64::MIN + 1];
        let mut p = 1i64;
        while let Some(q) = p.checked_mul(10) {
            ints.extend([p - 1, p, p + 1, -p, -(p - 1), q / 10 * 7]);
            p = q;
        }
        for n in ints {
            let mut out = String::from("x");
            int_into(&mut out, n);
            assert_eq!(out, format!("x{n}"));
        }
    }

    /// Every whole float written out reads back as a number `cmp_value`
    /// finds equal to it -- the int it is, every digit, short of 2^63
    /// either side, the float itself from there on -- and a float with a
    /// fraction as itself, whichever reader reads it.
    #[test]
    fn a_whole_float_reads_back_as_itself() {
        use std::cmp::Ordering::Equal;
        let end = 9_223_372_036_854_775_808.0f64;
        let mut floats = vec![
            0.0,
            -0.0,
            1e15,
            1e300,
            -1e300,
            f64::MAX,
            f64::MIN,
            end,
            -end,
        ];
        for e in 50..=66 {
            let p = 2f64.powi(e);
            for f in [p, -p] {
                let bits = f.to_bits();
                for d in 0..40u64 {
                    floats.extend([
                        f64::from_bits(bits + d),
                        f64::from_bits(bits.saturating_sub(d)),
                    ]);
                }
            }
        }
        // Whole floats of every size, from a fixed generator.
        let mut s = 0x9e37_79b9_7f4a_7c15u64;
        for _ in 0..20_000 {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            let f = f64::from_bits(s).trunc();
            if f.is_finite() {
                floats.push(f);
            }
        }
        for f in floats {
            let (v, text) = (Value::Float(f), to_string(&Value::Float(f)));
            for back in [parse(&text).unwrap(), parse_json(&text).unwrap()] {
                assert_eq!(back.cmp_value(&v), Equal, "{f:e} wrote {text}");
                match (back, f.fract() == 0.0 && f.abs() < end) {
                    (Value::Int(i), true) => assert_eq!(i as f64, f, "{text}"),
                    (Value::Float(g), false) => assert_eq!(g.to_bits(), (f + 0.0).to_bits()),
                    (b, _) => panic!("{f:e} wrote {text}, read back as {b:?}"),
                }
            }
            // A member of a json field's object, and a document's.
            let object = Value::object(vec![("x".into(), v.clone())]).unwrap();
            let back = parse_json(&to_string(&object)).unwrap();
            assert_eq!(back.cmp_value(&object), Equal, "{f:e} wrote {text}");
            let doc = parse_documents(&format!("[{{\"x\": {text}}}]")).unwrap();
            assert_eq!(doc[0][0].1.cmp_value(&v), Equal, "{f:e} wrote {text}");
        }
        // 2^60, as fennecdb wrote it and as JavaScript's `JSON.stringify`
        // writes it: the shortest digits are another int.
        let p60 = Value::Float(2f64.powi(60));
        assert_eq!(to_string(&p60), "1152921504606846976");
        let shortest = parse_json("1152921504606847000").unwrap();
        assert_ne!(shortest.cmp_value(&p60), Equal);
        // From 2^63 on the shortest digits, past an `i64`: the float again.
        assert_eq!(to_string(&Value::Float(end)), "9223372036854776000");
        assert_eq!(to_string(&Value::Float(-end)), "-9223372036854776000");
        assert_eq!(
            parse_json("-9223372036854776000").unwrap(),
            Value::Float(-end)
        );
    }

    #[test]
    fn json_nests_no_deeper_than_the_limit() {
        let deep = |n: usize| "[".repeat(n) + &"]".repeat(n);
        assert!(parse(&deep(crate::value::MAX_JSON_DEPTH)).is_ok());
        assert!(parse(&deep(crate::value::MAX_JSON_DEPTH + 1)).is_err());
        let objs = |n: usize| r#"{"a":"#.repeat(n) + "1" + &"}".repeat(n);
        assert!(parse(&objs(crate::value::MAX_JSON_DEPTH)).is_ok());
        assert!(parse(&objs(crate::value::MAX_JSON_DEPTH + 1)).is_err());
        // Deep enough to take the stack down, it is refused instead.
        assert!(parse(&deep(100_000)).is_err());
    }

    /// Each place the reader steps to is past what it found there, a byte
    /// past the text's end at most, and each level it adds is under the
    /// limit (docs/design/conventions.md#arithmetic): a text cut anywhere,
    /// its head or its tail, is read or refused by every reader, none
    /// panicking -- in a test build, whose overflow checks panic at a sum
    /// past its bound. Among them the steps over the parameters not named
    /// (`skip_value`), whose depth the arm ending a value at a close keeps
    /// above 0: without it, `[7, [0.5]]` read again at 0 and 2 subtracted
    /// past 0 at its last `]`.
    #[test]
    fn a_text_cut_anywhere_is_read_or_refused_by_every_reader() {
        let deep = crate::value::MAX_JSON_DEPTH;
        let texts = [
            r#"{"query": "get docs where tag = $1", "params": [7, [0.5, -1.25e-3], "x\"yé\n\\", {"k": [1, 2]}, null, true, false, 9223372036854775807, -1e2, 1e400], "name": "名前", "deep": [[[1]]]}"#.to_string(),
            r#"[{"id": 1, "v": [0.5, 2, -3e1]}, {"id": 2, "meta": {"a": [19.99]}} ]"#.to_string(),
            r#"[[1, 2], "s\\", {"k": [3]}, -0.0, 12345678901234567890, "\u12"]"#.to_string(),
            r#"{"params": [7, [0.5]]}"#.to_string(),
            " \u{a0}[1,\u{3000}2 ]\n".to_string(),
            "[".repeat(deep) + &"]".repeat(deep),
            r#"{"a":"#.repeat(deep) + "1" + &"}".repeat(deep),
        ];
        let read = |t: &str| {
            let _ = parse(t);
            let _ = parse_json(t);
            let _ = parse_object(t);
            let _ = parse_object_listing(t, "params");
            let _ = parse_object_listing_exact(t, "params");
            #[cfg(not(target_arch = "wasm32"))]
            let _ = parse_object_listing_at(t, "params", &mut |_| Some(vec![0, 2].into()));
            let _ = parse_documents(t);
            let _ = parse_documents_json(t, &["meta", "deep"]);
            let _ = parse_params(t);
            let _ = parse_params_exact(t);
            let _ = exact_params(t, None, &[0, 2, 5]);
            let _ = exact_params(t, Some("params"), &[0, 2]);
        };
        for t in &texts {
            for (k, _) in t.char_indices().chain([(t.len(), ' ')]) {
                read(&t[..k]);
                read(&t[k..]);
            }
        }
        // The parameters read again at 0 and 2, the one between stepped
        // over to the list's close.
        let at = exact_params(r#"{"params": [7, [0.5]]}"#, Some("params"), &[0, 2]);
        assert_eq!(at.unwrap(), [(0, Value::Int(7))]);
    }

    #[test]
    fn a_listed_member_keeps_its_numbers() {
        let body = r#"{"params": [123456789, 19.99], "v": [1, 2]}"#;
        let o = parse_object_listing(body, "params").unwrap();
        assert_eq!(
            o[0].1,
            Value::List(vec![Value::Int(123_456_789), Value::Float(19.99)])
        );
        // Another member's array of numbers is still a vector.
        assert_eq!(o[1].1, Value::Vector(vec![1.0, 2.0]));
        // A vector parameter is an array inside the list.
        let o = parse_object_listing(r#"{"params": [[0.1, 0.2], 7]}"#, "params").unwrap();
        assert_eq!(
            o[0].1,
            Value::List(vec![Value::Vector(vec![0.1, 0.2]), Value::Int(7)])
        );
        let o = parse_object_listing(r#"{"params": []}"#, "params").unwrap();
        assert_eq!(o[0].1, Value::List(vec![]));
    }

    #[test]
    fn params_mixed() {
        let p = parse_params(r#"[[0.1,0.2], "abc", 7]"#).unwrap();
        assert_eq!(p.len(), 3);
        assert_eq!(p[0], Value::Vector(vec![0.1, 0.2]));
        assert_eq!(p[2], Value::Int(7));
    }

    #[test]
    fn a_vector_is_written_as_its_f32s() {
        let tie = f32::from_bits(TIE);
        let v = [0.1, 0.25, -1.5e-7, 1.0, -0.0, 16_777_217.0, 3e38, tie];
        let want = v
            .iter()
            .map(|x| match *x == tie {
                true => format!("{}", *x as f64),
                false => format!("{x}"),
            })
            .collect::<Vec<_>>()
            .join(",");
        assert_eq!(to_string(&Value::Vector(v.to_vec())), format!("[{want}]"));
        assert_eq!(
            to_string(&Value::Vector(vec![0.1, -0.5])),
            "[0.1,-0.5]",
            "not the 0.10000000149011612 its f64 writes"
        );
        assert_eq!(
            to_string(&Value::Vector(vec![f32::NAN, f32::INFINITY])),
            "[null,null]"
        );
    }

    /// What JavaScript makes of an `f32`'s text: the `f64` nearest it,
    /// then the `f32` nearest that (`Float32Array`).
    #[track_caller]
    fn reads_back_through_an_f64(x: f32) {
        let mut text = String::new();
        num32_into(&mut text, x);
        let back = text.parse::<f64>().unwrap() as f32;
        assert_eq!(back.to_bits(), x.to_bits(), "{text}");
    }

    #[test]
    fn f32s_read_back_through_an_f64() {
        // Its shortest text alone does not.
        let tie = f32::from_bits(TIE);
        assert_eq!(tie, 7.038_531e-26);
        let shortest = format!("{tie}").parse::<f64>().unwrap() as f32;
        assert_eq!(shortest.to_bits(), TIE + 1);
        reads_back_through_an_f64(tie);
        reads_back_through_an_f64(-tie);
        // One in 4 099, a spread over every exponent; the test below takes
        // all of them.
        for bits in (0..=u32::MAX).step_by(4099) {
            let x = f32::from_bits(bits);
            if x.is_finite() {
                reads_back_through_an_f64(x);
            }
        }
    }

    /// Every `f32`, which is how [`TIE`] was found to be the only one: `cargo
    /// test -p fennec-core --release --lib every_f32_reads -- --ignored`.
    #[test]
    #[ignore]
    fn every_f32_reads_back_through_an_f64() {
        let threads = std::thread::available_parallelism().map_or(8, |n| n.get()) as u64;
        std::thread::scope(|scope| {
            for t in 0..threads {
                scope.spawn(move || {
                    let span = (1u64 << 32) / threads;
                    let end = if t == threads - 1 {
                        1 << 32
                    } else {
                        (t + 1) * span
                    };
                    for bits in t * span..end {
                        let x = f32::from_bits(bits as u32);
                        if x.is_finite() {
                            reads_back_through_an_f64(x);
                        }
                    }
                });
            }
        });
    }

    /// A request's budget of values natively (`engine/room.rs`): `n`
    /// values read, the `n + 1`th refused naming the bound, a vector's
    /// `f32`s one in eight, a quick list given back where the general
    /// reading takes it, and a thread handed none refused nothing. Small
    /// ceilings, each past what is charged at a time -- 64 elements, sixteen
    /// values of a quick list -- by a rest: Miri runs this one, at about 8
    /// ms an element of CI's runner
    /// (`a_long_list_reads_its_budget_and_is_refused_at_the_next` is the
    /// test job's).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_budget_of_values_reads_its_count_and_refuses_the_next() {
        use crate::engine::{Values, PAST_VALUES};
        let list = |n: usize| format!("[{}]", vec!["\"a\""; n].join(","));
        // A parameter list of n strings is n values; its list is no value
        // of its own (`parse_array_at` at the top).
        {
            let _b = Values::budget(130);
            assert_eq!(parse_params(&list(130)).unwrap().len(), 130);
        }
        {
            let _b = Values::budget(130);
            let Err(Error::Query(m)) = parse_params(&list(131)) else {
                panic!("131 values read under a budget of 130")
            };
            assert!(m.starts_with(PAST_VALUES), "{m}");
            assert!(m.contains("130"), "{m}");
        }
        // A vector: the value, and one for each eighth `f32` begun.
        let floats = |n: usize| format!("[[{}]]", vec!["0.5"; n].join(","));
        {
            let _b = Values::budget(1 + 136 / 8);
            assert!(parse_params(&floats(136)).is_ok());
        }
        {
            let _b = Values::budget(136 / 8);
            assert!(parse_params(&floats(136)).is_err());
        }
        // Numbers read as written, a value each, the list one.
        {
            let _b = Values::budget(21);
            assert!(parse_params_exact(&format!("[[{}]]", vec!["7"; 20].join(","))).is_ok());
        }
        // A list the quick reading gives up on, a string at its end: what it
        // charged given back, each element charged once by the general one.
        {
            let mixed = format!("[[{},\"x\"]]", vec!["1"; 136].join(","));
            let _b = Values::budget(138);
            assert!(parse_params(&mixed).is_ok());
            let _c = Values::budget(137);
            assert!(parse_params(&mixed).is_err());
        }
        // Empty lists read as written are values too.
        {
            let _b = Values::budget(10);
            assert!(parse_json(&format!("[{}]", ["[]"; 10].join(","))).is_err());
        }
        // No budget on this thread: nothing refused.
        assert_eq!(parse_params(&list(131)).unwrap().len(), 131);
    }

    /// The same of a list a hundred thousand long: read to its budget, the
    /// next refused, and read whole on a thread handed none.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    #[cfg_attr(
        miri,
        ignore = "a hundred thousand strings a reading, minutes interpreted: tools/miri.sh"
    )]
    fn a_long_list_reads_its_budget_and_is_refused_at_the_next() {
        use crate::engine::Values;
        const N: usize = 100_000;
        let list = |n: usize| format!("[{}]", vec!["\"a\""; n].join(","));
        {
            let _b = Values::budget(N);
            assert_eq!(parse_params(&list(N)).unwrap().len(), N);
        }
        {
            let _b = Values::budget(N);
            assert!(parse_params(&list(N + 1)).is_err());
        }
        assert_eq!(parse_params(&list(N + 1)).unwrap().len(), N + 1);
    }

    /// A list of documents is a value a document, as a list's element is:
    /// `[{},{},..]` read into no budget made 22 M rows of 64 MiB.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn documents_are_a_value_each() {
        use crate::engine::{Values, PAST_VALUES};
        let docs = |n: usize| format!("[{}]", vec!["{}"; n].join(","));
        {
            let _b = Values::budget(100);
            assert_eq!(parse_documents(&docs(100)).unwrap().len(), 100);
        }
        let _b = Values::budget(100);
        let Err(Error::Query(m)) = parse_documents(&docs(101)) else {
            panic!("101 documents read under a budget of 100")
        };
        assert!(m.starts_with(PAST_VALUES), "{m}");
    }

    /// [`charged`] is what a reading charged, past its one at the top: the
    /// quick one and the one as written, lists, objects and vectors -- what a
    /// parameter read again gives back, so it counts once.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn charged_is_what_the_reading_charged() {
        use crate::engine::Values;
        let floats = format!("[{}]", vec!["0.5"; 140].join(","));
        let texts = [
            "\"x\"".to_string(),
            "[]".into(),
            "[1,2,3]".into(),
            "[1,\"x\",[2,3],{}]".into(),
            r#"{"a":[0.5,1.5],"b":{"c":[1,2,3,4,5,6,7,8,9]},"d":null}"#.into(),
            floats.clone(),
            format!("[{floats},{floats},\"y\"]"),
        ];
        type Reader = fn(&str) -> Result<Value>;
        let readers: [(&str, Reader); 2] = [("quick", parse), ("as written", parse_json)];
        for t in &texts {
            for (how, read) in readers {
                let n = 1 + charged(&read(t).unwrap());
                {
                    let _b = Values::budget(n as usize);
                    assert!(read(t).is_ok(), "{how} {t}: {n}");
                }
                let _b = Values::budget(n as usize - 1);
                assert!(read(t).is_err(), "{how} {t}: {n} - 1");
            }
        }
    }

    /// The count a budget found is given back as it ends, a panic's
    /// unwinding too, and an unbounded stretch inside one leaves what was
    /// spent before it spent.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_budget_is_given_back_as_it_ends_a_panic_too() {
        use crate::engine::Values;
        let three = "[1,2,3]";
        let outer = Values::budget(5);
        assert!(parse_params(three).is_ok());
        {
            let _own = Values::unbounded();
            assert!(parse_params(&format!("[{}]", vec!["1"; 100].join(","))).is_ok());
        }
        // Two left of five.
        assert!(parse_params(three).is_err());
        drop(outer);
        let caught = std::panic::catch_unwind(|| {
            let _b = Values::budget(0);
            panic!("inside a budget")
        });
        assert!(caught.is_err());
        assert!(parse_params(&format!("[{}]", vec!["1"; 100].join(","))).is_ok());
    }
}
