//! Optimistic concurrency on a row's REST routes, by HTTP's own
//! conditional requests (RFC 9110, section 13): `GET /<name>/<id>` answers
//! the row's tag in `ETag`, and a `PATCH`, `PUT` or `DELETE` of
//! `/<name>/<id>` sent with `If-Match` or `If-None-Match` is written only
//! where the row, as the server holds it under the write lock that then
//! writes it, meets them -- else 412 and nothing written
//! (docs/design/http.md, *Row tags*).
//!
//! A tag is a hash of the row's JSON as its reader is shown it, the very
//! bytes `GET /<name>/<id>` answers: it changes whenever those do, it is
//! the same on a replica and after a restart for the same row, and it says
//! nothing of a field a read rule withholds, which those bytes leave out.

use crate::http::{Request, Response};

/// A row's tag as `ETag` writes it: `"` and the 128 bits of SipHash-2-4
/// over `row`, the JSON object its reader is shown, in 32 hex digits.
///
/// Not SHA-256, which `content_tag` takes for a poll's answer: in software
/// it took 7 430 instructions a row of 66 bytes, a third of the read of
/// that row by id (23 200), and 50 300 a row of 1 KB; this takes about 3.3
/// an input byte and 460 more (`examples/rows.rs`'s `tag`). Its key is
/// fixed, so the same row has the same tag on every server and after every
/// restart; it needs no secret, since the bytes it hashes are the ones its
/// reader is answered beside it. What a key-less hash gives up is being a
/// signature: no shortcut to a second row of the same tag is known for
/// SipHash with its key known, and one would let only a writer of the row
/// pass its own write off as no change -- as writing the old value back
/// does.
pub fn tag(row: &[u8]) -> Tag {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let (a, b) = siphash128(KEY, row);
    let mut t = [b'"'; 34];
    for (i, half) in [a, b].into_iter().enumerate() {
        for j in 0..16 {
            t[1 + i * 16 + j] = HEX[(half >> (60 - 4 * j)) as usize & 15];
        }
    }
    Tag(t)
}

/// A tag as `ETag` writes it, quotes and all, on the stack: written a
/// character at a time into a `String`, a digit through `char::from_digit`,
/// it took some 1 900 instructions of the 2 200 a tag of a row of 66 bytes
/// cost.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Tag([u8; 34]);

impl Tag {
    pub fn as_str(&self) -> &str {
        std::str::from_utf8(&self.0).unwrap_or_default()
    }
}

impl std::fmt::Debug for Tag {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The fixed key: the reference implementation's test key, `00 01 .. 0f`,
/// so the tag can be worked out anywhere from its row's JSON alone.
const KEY: (u64, u64) = (0x0706_0504_0302_0100, 0x0f0e_0d0c_0b0a_0908);

/// SipHash-2-4 with a 128-bit output (Aumasson and Bernstein's
/// `siphash.c` with `cROUNDS` 2, `dROUNDS` 4 and an output of 16 bytes):
/// its two little-endian halves.
fn siphash128((k0, k1): (u64, u64), m: &[u8]) -> (u64, u64) {
    let mut v = [
        k0 ^ 0x736f_6d65_7073_6575,
        k1 ^ 0x646f_7261_6e64_6f6d ^ 0xee,
        k0 ^ 0x6c79_6765_6e65_7261,
        k1 ^ 0x7465_6462_7974_6573,
    ];
    let mut rest = m;
    while let Some((w, r)) = rest.split_first_chunk::<8>() {
        compress(&mut v, u64::from_le_bytes(*w), 2);
        rest = r;
    }
    let mut last = [0u8; 8];
    last[..rest.len()].copy_from_slice(rest);
    last[7] = m.len() as u8;
    compress(&mut v, u64::from_le_bytes(last), 2);
    v[2] ^= 0xee;
    rounds(&mut v, 4);
    let a = v[0] ^ v[1] ^ v[2] ^ v[3];
    v[1] ^= 0xdd;
    rounds(&mut v, 4);
    (a, v[0] ^ v[1] ^ v[2] ^ v[3])
}

#[inline(always)]
fn compress(v: &mut [u64; 4], m: u64, n: usize) {
    v[3] ^= m;
    rounds(v, n);
    v[0] ^= m;
}

#[inline(always)]
fn rounds(v: &mut [u64; 4], n: usize) {
    for _ in 0..n {
        v[0] = v[0].wrapping_add(v[1]);
        v[1] = v[1].rotate_left(13) ^ v[0];
        v[0] = v[0].rotate_left(32);
        v[2] = v[2].wrapping_add(v[3]);
        v[3] = v[3].rotate_left(16) ^ v[2];
        v[0] = v[0].wrapping_add(v[3]);
        v[3] = v[3].rotate_left(21) ^ v[0];
        v[2] = v[2].wrapping_add(v[1]);
        v[1] = v[1].rotate_left(17) ^ v[2];
        v[2] = v[2].rotate_left(32);
    }
}

/// Whether `req` sends `If-Match` or `If-None-Match`: what a write to a
/// path that names no row asks, to refuse it. A look at each header's first
/// byte, a name compared only where it is an `i`.
pub fn asked(req: &Request) -> bool {
    (req.headers.iter()).any(|(k, _)| starts_if(k) && which(k) != NEITHER)
}

/// What a REST write is refused for by its headers alone, before a lock is
/// taken: a precondition on a path that names no row, an `If-None-Match`
/// that is no list ([`reads`]), or a `Fennec-Wait` that would hold nothing.
/// [`asked`]'s one look at each header, `f` beside `i`.
pub fn off_write(req: &Request) -> Option<Response> {
    let mut sent = NEITHER;
    for (k, _) in &req.headers {
        if starts_if(k) || matches!(k.as_bytes().first(), Some(b'f' | b'F')) {
            sent |= which(k);
        }
    }
    match sent {
        NEITHER => None,
        _ => refused_write(req, sent),
    }
}

/// [`off_write`] of a request that sent one of the three. Out of line, as
/// few writes do.
#[cold]
#[inline(never)]
fn refused_write(req: &Request, sent: u8) -> Option<Response> {
    if sent & (IF_MATCH | IF_NONE_MATCH) != 0 && crate::api::row_name(req).is_none() {
        return Some(off_row(
            "If-Match and If-None-Match hold a write to one row: PATCH, PUT or DELETE /<name>/<id>",
        ));
    }
    // A list that does not read names nothing, which holds an `If-Match`'s
    // write back and lets an `If-None-Match`'s through: `"*"`, a create
    // that never writes over as a client quoting every tag spells it, wrote
    // over the row.
    let pre = Preconditions::of(req);
    if pre.if_none_match() && !pre.lines(IF_NONE_MATCH).all(reads) {
        return Some(off_row(
            "If-None-Match is `*` alone, or tags in double quotes",
        ));
    }
    // `Fennec-Wait` is `Fennec-After`'s beside it (`crate::after`); alone,
    // and not 0, it asks for a hold this route has not.
    if sent & WAIT == 0 || req.header("fennec-after").is_some() {
        return None;
    }
    match crate::waits::named(req) {
        Ok(wait) if wait.is_none_or(|w| w.is_zero()) => None,
        Ok(_) => Some(off_row(&format!(
            "Fennec-Wait holds a `set` or a `del` sent to /query, /batch or /_call, never a {} \
             of rows",
            req.method.name()
        ))),
        Err(why) => Some(off_row(why)),
    }
}

/// Whether a header's name starts as both do, `i`: the one look every
/// other header gets, written where it is asked.
#[inline(always)]
fn starts_if(name: &str) -> bool {
    matches!(name.as_bytes().first(), Some(b'i' | b'I'))
}

const NEITHER: u8 = 0;
const IF_MATCH: u8 = 1;
const IF_NONE_MATCH: u8 = 2;
/// `Fennec-Wait`, which [`off_write`] alone looks for.
const WAIT: u8 = 4;

/// Which of the two a header's name is, or `Fennec-Wait`, or neither, its
/// length asked before its letters. Out of line, one copy for [`asked`],
/// [`off_write`] and [`Preconditions::of`]: the case-blind compares written
/// into each took 700 bytes of fennec-server a copy.
#[inline(never)]
fn which(name: &str) -> u8 {
    match name.len() {
        8 if name.eq_ignore_ascii_case("if-match") => IF_MATCH,
        11 if name.eq_ignore_ascii_case("fennec-wait") => WAIT,
        13 if name.eq_ignore_ascii_case("if-none-match") => IF_NONE_MATCH,
        _ => NEITHER,
    }
}

/// What a request asks of the row it names before it is answered or
/// written: `If-Match` and `If-None-Match`, the standard's names for the
/// two, which of them it sent read in one pass over its headers.
///
/// Every line of each is read, as one list: RFC 9110 (5.3) has a field
/// sent on several lines mean their values joined by commas, and a proxy
/// may split a list so, or join it. Kept by its last line alone, `If-Match:
/// "<the row's tag>"` then `If-Match: "x"` was 412 over the very row it
/// named, and `If-None-Match` naming the row on its first line was
/// written over it. The lines are read again only where one was sent.
#[derive(Clone, Copy)]
pub struct Preconditions<'a> {
    headers: &'a [(String, String)],
    sent: u8,
}

impl<'a> Preconditions<'a> {
    pub fn of(req: &'a Request) -> Preconditions<'a> {
        let mut sent = NEITHER;
        for (k, _) in (req.headers.iter()).filter(|(k, _)| starts_if(k)) {
            sent |= which(k);
        }
        Preconditions {
            headers: &req.headers,
            sent,
        }
    }

    pub fn any(&self) -> bool {
        self.sent != NEITHER
    }

    /// Whether `If-Match` was sent, on any line.
    pub fn if_match(&self) -> bool {
        self.sent & IF_MATCH != 0
    }

    /// Whether `If-None-Match` was sent, on any line.
    pub fn if_none_match(&self) -> bool {
        self.sent & IF_NONE_MATCH != 0
    }

    /// The values of every line of `name`, one of [`IF_MATCH`] and
    /// [`IF_NONE_MATCH`], in the order sent.
    fn lines(&self, name: u8) -> impl Iterator<Item = &'a str> {
        (self.headers.iter())
            .filter(move |(k, _)| starts_if(k) && which(k) == name)
            .map(|(_, v)| v.as_str())
    }

    /// Whether `name`'s list, all its lines, holds `now` ([`listed`]).
    fn names(&self, name: u8, now: Option<&str>, weak: bool) -> bool {
        self.lines(name).any(|v| listed(v, now, weak))
    }

    /// Whether `If-None-Match` is `*`: a `PUT` made only where there is no
    /// such row, which the route sends as an `insert`.
    pub fn only_if_absent(&self) -> bool {
        self.if_none_match() && self.lines(IF_NONE_MATCH).any(|v| v.trim() == "*")
    }

    /// The refusal of a write over a row whose tag is `now` -- `None`
    /// where its writer is shown no such row -- in the standard's order:
    /// `If-Match` first, compared strongly, then `If-None-Match`, weakly
    /// (RFC 9110, 13.2.2). 412 where either fails.
    pub fn refused(&self, now: Option<&str>) -> Option<Response> {
        if self.if_match() && !self.names(IF_MATCH, now, false) {
            return Some(failed(match now {
                None => "If-Match: there is no such row",
                Some(_) => "If-Match: the row is not the one tagged, it changed since",
            }));
        }
        if self.if_none_match() && self.names(IF_NONE_MATCH, now, true) {
            return Some(failed(match self.only_if_absent() {
                true => "If-None-Match: * -- the row is there",
                false => "If-None-Match: the row is the one tagged",
            }));
        }
        None
    }

    /// A read's answer to its preconditions over a row tagged `now`: 412
    /// where `If-Match` fails, 304 where `If-None-Match` names it. Either
    /// answer carries `Cache-Control: no-transform`, as the row's does
    /// (`Response::no_transform`).
    pub fn read(&self, now: Option<&str>) -> Option<Response> {
        if self.if_match() && !self.names(IF_MATCH, now, false) {
            return Some(failed("If-Match: the row is not the one tagged"));
        }
        match now {
            Some(tag) if self.if_none_match() && self.names(IF_NONE_MATCH, now, true) => {
                let mut same = Response::json(304, Vec::new()).header("ETag", tag);
                same.no_transform = true;
                Some(same)
            }
            _ => None,
        }
    }
}

/// 412 Precondition Failed, saying which precondition it was.
fn failed(why: &str) -> Response {
    Response::error(412, why)
}

/// The refusal of `If-Match` or `If-None-Match` on a route that holds no
/// write to a row by them (400), `why` saying where they go: a write sent
/// as conditional is never made as one that is not. Out of line, as a
/// refusal is.
#[cold]
#[inline(never)]
pub fn off_row(why: &str) -> Response {
    Response::error(400, why)
}

/// Whether a header's list -- `*`, or tags apart by commas, each `"..."`
/// or a weak `W/"..."` -- holds `now`: `*` any row, a tag that one alone.
/// `weak` compares as `If-None-Match` does, a weak tag naming the strong
/// one of its bytes; else as `If-Match` does, a weak tag naming none. A
/// list that is no list names nothing.
fn listed(header: &str, now: Option<&str>, weak: bool) -> bool {
    let Some(now) = now else {
        return false;
    };
    let mut rest = header.trim();
    if rest == "*" {
        return true;
    }
    while let Some((is_weak, quoted, after)) = next_tag(rest) {
        if quoted == now && (weak || !is_weak) {
            return true;
        }
        rest = after;
    }
    false
}

/// The next tag of a list: whether it is weak, the tag, quotes and all,
/// and what follows it. `None` at the list's end, and where no tag stands.
fn next_tag(list: &str) -> Option<(bool, &str, &str)> {
    let list = list.trim_start_matches([' ', '\t', ',']);
    let (weak, tag) = match list.strip_prefix("W/") {
        Some(tag) => (true, tag),
        None => (false, list),
    };
    let end = tag.strip_prefix('"')?.find('"')? + 2;
    Some((weak, &tag[..end], &tag[end..]))
}

/// Whether a line of `If-None-Match` is `*` alone or tags apart by commas,
/// one at the least and nothing beside them. `"*"`, a tag as the standard
/// writes one, is none of a row's, 32 hex digits, and is what a client that
/// quotes every tag makes of `*`.
fn reads(header: &str) -> bool {
    let mut rest = header.trim();
    if rest == "*" {
        return true;
    }
    let mut tags = false;
    while let Some((_, tag, after)) = next_tag(rest) {
        rest = after.trim_start_matches([' ', '\t']);
        if tag == "\"*\"" || !(rest.is_empty() || rest.starts_with(',')) {
            return false;
        }
        tags = true;
    }
    tags && rest.trim_start_matches([' ', '\t', ',']).is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The reference implementation's vectors (`vectors.h`,
    /// `vectors_sip128`): key `00 .. 0f`, the message `00 01 .. n-1`.
    #[test]
    fn siphash128_holds_to_the_reference_vectors() {
        let want: [[u8; 16]; 3] = [
            [
                0xa3, 0x81, 0x7f, 0x04, 0xba, 0x25, 0xa8, 0xe6, 0x6d, 0xf6, 0x72, 0x14, 0xc7, 0x55,
                0x02, 0x93,
            ],
            [
                0xda, 0x87, 0xc1, 0xd8, 0x6b, 0x99, 0xaf, 0x44, 0x34, 0x76, 0x59, 0x11, 0x9b, 0x22,
                0xfc, 0x45,
            ],
            [
                0x81, 0x77, 0x22, 0x8d, 0xa4, 0xa4, 0x5d, 0xc7, 0xfc, 0xa3, 0x8b, 0xde, 0xf6, 0x0a,
                0xff, 0xe4,
            ],
        ];
        let msg: Vec<u8> = (0..64).collect();
        for (n, want) in want.iter().enumerate() {
            let (a, b) = siphash128(KEY, &msg[..n]);
            let mut got = [0u8; 16];
            got[..8].copy_from_slice(&a.to_le_bytes());
            got[8..].copy_from_slice(&b.to_le_bytes());
            assert_eq!(&got, want, "a message of {n} bytes");
        }
    }

    /// Its rounds are std's SipHash-2-4's, whose 64-bit output differs
    /// from this one by the two constants of the 128-bit variant alone:
    /// with them taken out, every length from 0 to 40 hashes as std does.
    #[test]
    #[allow(deprecated)]
    fn its_rounds_are_siphash24s() {
        use std::hash::Hasher;
        let msg: Vec<u8> = (0..40u8).map(|i| i.wrapping_mul(37) ^ 0x5a).collect();
        for n in 0..=msg.len() {
            let mut std = std::hash::SipHasher::new_with_keys(KEY.0, KEY.1);
            std.write(&msg[..n]);
            assert_eq!(siphash64(KEY, &msg[..n]), std.finish(), "{n} bytes");
        }
    }

    /// SipHash-2-4's 64-bit output, from the same rounds.
    fn siphash64((k0, k1): (u64, u64), m: &[u8]) -> u64 {
        let mut v = [
            k0 ^ 0x736f_6d65_7073_6575,
            k1 ^ 0x646f_7261_6e64_6f6d,
            k0 ^ 0x6c79_6765_6e65_7261,
            k1 ^ 0x7465_6462_7974_6573,
        ];
        let mut rest = m;
        while let Some((w, r)) = rest.split_first_chunk::<8>() {
            compress(&mut v, u64::from_le_bytes(*w), 2);
            rest = r;
        }
        let mut last = [0u8; 8];
        last[..rest.len()].copy_from_slice(rest);
        last[7] = m.len() as u8;
        compress(&mut v, u64::from_le_bytes(last), 2);
        v[2] ^= 0xff;
        rounds(&mut v, 4);
        v[0] ^ v[1] ^ v[2] ^ v[3]
    }

    #[test]
    fn a_tag_is_quoted_hex_and_moves_with_every_byte() {
        let row = br#"{"id":1,"n":2}"#;
        let t = tag(row);
        let s = t.as_str();
        assert_eq!(s.len(), 34);
        assert!(s.starts_with('"') && s.ends_with('"'));
        assert!(s[1..33].bytes().all(|b| b.is_ascii_hexdigit()));
        // The hash's two halves, high digit first.
        let (a, b) = siphash128(KEY, row);
        assert_eq!(s, format!("\"{a:016x}{b:016x}\""));
        assert_ne!(t, tag(br#"{"id":1,"n":3}"#));
        assert_eq!(t, tag(row));
    }

    #[test]
    fn a_headers_name_is_read_whatever_its_case() {
        let req = |names: &[&str]| crate::http::Request {
            method: crate::http::Method::Patch,
            target: "/t/1".into(),
            path: "/t/1".into(),
            query: Vec::new(),
            headers: names
                .iter()
                .map(|n| (n.to_string(), "\"a\"".to_string()))
                .collect(),
            body: Vec::new(),
            keep_alive: true,
        };
        for (names, m, n) in [
            (&["IF-MATCH"][..], true, false),
            (&["if-none-match"][..], false, true),
            (&["If-Match", "If-None-Match"][..], true, true),
            (
                &["Idempotency-Key", "if-matches", "If-Range", "Host"][..],
                false,
                false,
            ),
        ] {
            let r = req(names);
            let p = Preconditions::of(&r);
            assert_eq!((p.if_match(), p.if_none_match()), (m, n), "{names:?}");
            assert_eq!(asked(&r), m || n, "{names:?}");
        }
    }

    /// A header sent on several lines is one list, whichever line names
    /// the row: `If-Match` holds where any line holds it, `If-None-Match`
    /// refuses where any line names it.
    #[test]
    fn every_line_of_a_header_is_read() {
        let req = |lines: &[(&str, &str)]| crate::http::Request {
            method: crate::http::Method::Patch,
            target: "/t/1".into(),
            path: "/t/1".into(),
            query: Vec::new(),
            headers: (lines.iter())
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            body: Vec::new(),
            keep_alive: true,
        };
        let now = Some("\"abc\"");
        for lines in [
            [("If-Match", "\"abc\""), ("If-Match", "\"x\"")],
            [("If-Match", "\"x\""), ("if-match", "\"abc\"")],
        ] {
            let r = req(&lines);
            assert!(Preconditions::of(&r).refused(now).is_none(), "{lines:?}");
        }
        let r = req(&[("If-Match", "\"x\""), ("If-Match", "\"y\"")]);
        assert_eq!(
            Preconditions::of(&r).refused(now).map(|r| r.status),
            Some(412)
        );
        for lines in [
            [("If-None-Match", "\"abc\""), ("If-None-Match", "\"x\"")],
            [("If-None-Match", "\"x\""), ("IF-NONE-MATCH", "W/\"abc\"")],
        ] {
            let r = req(&lines);
            let p = Preconditions::of(&r);
            assert_eq!(p.refused(now).map(|r| r.status), Some(412), "{lines:?}");
            assert_eq!(p.read(now).map(|r| r.status), Some(304), "{lines:?}");
        }
        let r = req(&[("If-None-Match", "\"x\""), ("If-None-Match", "*")]);
        let p = Preconditions::of(&r);
        assert!(p.only_if_absent() && p.refused(None).is_none());
        assert_eq!(p.refused(now).map(|r| r.status), Some(412));
    }

    #[test]
    fn lists_compare_as_the_standard_says() {
        let now = Some("\"abc\"");
        assert!(listed("*", now, false));
        assert!(!listed("*", None, false));
        assert!(listed("\"abc\"", now, false));
        assert!(listed(" \"x\", \"abc\" ", now, false));
        assert!(listed("\"x\",\"abc\"", now, false));
        // A weak tag names the row for `If-None-Match` alone.
        assert!(!listed("W/\"abc\"", now, false));
        assert!(listed("W/\"abc\"", now, true));
        // What is no list names nothing.
        assert!(!listed("abc", now, false));
        assert!(!listed("\"abc", now, true));
        assert!(!listed("", now, true));
        assert!(!listed("\"abc\"", None, true));
    }

    /// A line that names nothing lets an `If-None-Match`'s write through,
    /// so it is told from a list: every spelling of a create that never
    /// writes over but `*` alone.
    #[test]
    fn a_line_that_is_no_list_does_not_read() {
        for line in [
            "*",
            " * ",
            "\"x\"",
            "W/\"x\"",
            "\"x\", \"y\"",
            "\"x\",W/\"y\" ,",
            ", \"x\"",
            "\"\"",
        ] {
            assert!(reads(line), "{line}");
        }
        for line in [
            "",
            " ",
            ",",
            "\"*\"",
            "W/\"*\"",
            "\"x\", \"*\"",
            "*, \"x\"",
            "\"x\", *",
            "%2A",
            "true",
            "null",
            "abc",
            "\"x",
            "\"x\" \"y\"",
            "\"x\"y",
            "\"x\", y",
        ] {
            assert!(!reads(line), "{line}");
        }
    }
}
