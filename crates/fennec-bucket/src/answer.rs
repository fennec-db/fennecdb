//! A store's answer read off the connection: its head, held to
//! [`MAX_HEAD`] bytes and [`MAX_FIELDS`] fields, and its body, by its length
//! or its chunks, held to what the request expects -- never read to the
//! connection's close, never past the most its caller takes. A parser of
//! untrusted bytes (the `bucket_answer` fuzz target): a bucket is whoever
//! answers at its address, and a restore reads what it did not write.
//!
//! Only the fields the client reads are kept, each held to a length of its
//! own; everything else is passed over, once its line is in the head's
//! bound.

#![deny(clippy::arithmetic_side_effects)]

use std::io::{self, BufRead, Write};

/// The most a head may hold, its status line and fields together.
pub const MAX_HEAD: usize = 16 << 10;
/// The most fields a head may hold, a trailer's among them.
pub const MAX_FIELDS: usize = 100;
/// The most a chunk's size line may hold, its extensions among them.
const MAX_CHUNK_LINE: usize = 1 << 10;
/// The longest ETag, sum or upload label kept.
const MAX_TAG: usize = 256;

/// A byte range a `206` names: `Content-Range: bytes <first>-<last>/<total>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Range {
    pub first: u64,
    pub last: u64,
    pub total: u64,
}

/// What the client reads of an answer's head.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Head {
    pub status: u16,
    /// `Content-Length`.
    pub length: Option<u64>,
    /// `Transfer-Encoding: chunked`.
    pub chunked: bool,
    /// The store closes the connection after this answer.
    pub close: bool,
    pub etag: Option<String>,
    /// `x-amz-meta-fennec-sum`: the SHA-256 of a single PUT's body, in hex.
    pub sum: Option<String>,
    /// `x-amz-meta-fennec-upload`: the label a multipart upload was begun with.
    pub upload: Option<String>,
    /// `Date`, as seconds after 1970.
    pub date: Option<i64>,
    /// `Retry-After` in seconds.
    pub retry_after: Option<u64>,
    pub range: Option<Range>,
    /// `x-amz-bucket-region`: where a 301 says the bucket is.
    pub region: Option<String>,
}

/// How an answer's body is framed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Framing {
    /// None: a `HEAD`'s answer, a `204`, a `304`.
    Empty,
    Length(u64),
    Chunked,
}

fn bad(what: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what.into())
}

/// A line onto `out`, its `\r\n` or `\n` taken off, within `budget` bytes
/// counted with its end: how many bytes it took. `UnexpectedEof` where the
/// stream ends first.
fn line<R: BufRead>(r: &mut R, out: &mut Vec<u8>, budget: usize) -> io::Result<usize> {
    out.clear();
    let mut taken: usize = 0;
    loop {
        let available = r.fill_buf()?;
        if available.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "the store closed the connection in the middle of its answer",
            ));
        }
        let (used, done) = match available.iter().position(|b| *b == b'\n') {
            Some(i) => (&available[..i], true),
            None => (available, false),
        };
        let n = used.len();
        let room = budget.saturating_sub(taken);
        if n >= room {
            return Err(bad("the store's answer has a line past its head's bound"));
        }
        out.extend_from_slice(used);
        // `n < room <= budget - taken`: within `budget`, a `usize`.
        #[allow(clippy::arithmetic_side_effects)]
        {
            taken += n + usize::from(done);
        }
        r.consume(if done { n.saturating_add(1) } else { n });
        if done {
            if out.last() == Some(&b'\r') {
                out.pop();
            }
            return Ok(taken);
        }
    }
}

/// Digits as a number, `None` for anything else or past `u64`.
fn number(b: &[u8]) -> Option<u64> {
    if b.is_empty() || b.len() > 20 {
        return None;
    }
    b.iter().try_fold(0u64, |v, &c| {
        let d = (c as char).to_digit(10)?;
        v.checked_mul(10)?.checked_add(u64::from(d))
    })
}

/// A field's value kept as text: printable ASCII and spaces, at most
/// [`MAX_TAG`] bytes; anything else is not kept.
fn tag(v: &[u8]) -> Option<String> {
    if v.len() > MAX_TAG || !v.iter().all(|b| (0x20..0x7f).contains(b)) {
        return None;
    }
    Some(String::from_utf8_lossy(v).into_owned())
}

/// `Sun, 06 Nov 1994 08:49:37 GMT` (IMF-fixdate, the form HTTP sends) as
/// seconds after 1970; another form, or a field out of its range, `None`.
pub fn http_date(v: &[u8]) -> Option<i64> {
    const MONTHS: [&[u8; 3]; 12] = [
        b"Jan", b"Feb", b"Mar", b"Apr", b"May", b"Jun", b"Jul", b"Aug", b"Sep", b"Oct", b"Nov",
        b"Dec",
    ];
    if v.len() != 29 || &v[3..5] != b", " || &v[25..] != b" GMT" {
        return None;
    }
    let n = |a: usize, b: usize| number(v.get(a..b)?).and_then(|x| i64::try_from(x).ok());
    let day = n(5, 7)?;
    let month = MONTHS.iter().position(|m| &v[8..11] == *m)?;
    let year = n(12, 16)?;
    let (hh, mm, ss) = (n(17, 19)?, n(20, 22)?, n(23, 25)?);
    if [v[7], v[11], v[16], v[19], v[22]] != *b"   ::" {
        return None;
    }
    if !(1..=31).contains(&day) || hh > 23 || mm > 59 || ss > 60 {
        return None;
    }
    // A month's index below 12: its number, 1 to 12.
    #[allow(clippy::arithmetic_side_effects)]
    let month = month as i64 + 1;
    Some(crate::sign::seconds(year, month, day, hh, mm, ss))
}

/// `bytes <first>-<last>/<total>`, `first <= last < total`.
fn content_range(v: &[u8]) -> Option<Range> {
    let v = v.strip_prefix(b"bytes ")?;
    let slash = v.iter().position(|b| *b == b'/')?;
    let (span, total) = (&v[..slash], &v[slash..][1..]);
    let dash = span.iter().position(|b| *b == b'-')?;
    let first = number(&span[..dash])?;
    let last = number(&span[dash..][1..])?;
    let total = number(total)?;
    (first <= last && last < total).then_some(Range { first, last, total })
}

/// An answer's head: its status line and its fields, up to the empty line
/// that ends it. Held to [`MAX_HEAD`] bytes and [`MAX_FIELDS`] fields; an
/// informational answer (`1xx`), a folded line, a length given twice
/// unlike, or a length beside chunks is refused, as is a transfer coding
/// other than `chunked`.
pub fn read_head<R: BufRead>(r: &mut R) -> io::Result<Head> {
    let mut left = MAX_HEAD;
    let mut buf = Vec::with_capacity(256);
    let n = line(r, &mut buf, left)?;
    left = left.saturating_sub(n);
    let mut h = Head::default();
    let version = buf.get(..8).unwrap_or_default();
    let http10 = match version {
        b"HTTP/1.1" => false,
        b"HTTP/1.0" => true,
        _ => return Err(bad("the store's answer is no HTTP/1.x answer")),
    };
    let status = match buf.get(8..12) {
        Some([b' ', a, b, c]) if [a, b, c].iter().all(|d| d.is_ascii_digit()) => {
            number(&[*a, *b, *c]).and_then(|s| u16::try_from(s).ok())
        }
        _ => None,
    };
    let Some(status) = status.filter(|s| (200..600).contains(s)) else {
        return Err(bad("the store's answer has no status this client takes"));
    };
    if buf.get(12).is_some_and(|b| *b != b' ') {
        return Err(bad("the store's answer has no status this client takes"));
    }
    h.status = status;
    h.close = http10;
    let mut fields = 0usize;
    loop {
        let n = line(r, &mut buf, left)?;
        left = left.saturating_sub(n);
        if buf.is_empty() {
            break;
        }
        fields = fields.saturating_add(1);
        if fields > MAX_FIELDS {
            return Err(bad(format!(
                "the store's answer has more than {MAX_FIELDS} fields"
            )));
        }
        if buf[0] == b' ' || buf[0] == b'\t' {
            return Err(bad("the store's answer folds a field over two lines"));
        }
        let Some(colon) = buf.iter().position(|b| *b == b':') else {
            return Err(bad("the store's answer has a field with no name"));
        };
        let (name, value) = (&buf[..colon], buf[colon..][1..].trim_ascii());
        let is = |n: &str| name.eq_ignore_ascii_case(n.as_bytes());
        if is("content-length") {
            let Some(len) = number(value) else {
                return Err(bad("the store's answer has a length that is no number"));
            };
            if h.length.is_some_and(|l| l != len) {
                return Err(bad("the store's answer gives two lengths"));
            }
            h.length = Some(len);
        } else if is("transfer-encoding") {
            if !value.eq_ignore_ascii_case(b"chunked") {
                return Err(bad("the store's answer is in a coding other than chunks"));
            }
            h.chunked = true;
        } else if is("connection") {
            let has = |t: &[u8]| {
                value
                    .split(|b| *b == b',')
                    .any(|v| v.trim_ascii().eq_ignore_ascii_case(t))
            };
            if has(b"close") {
                h.close = true;
            } else if has(b"keep-alive") {
                h.close = false;
            }
        } else if is("etag") {
            h.etag = tag(value);
        } else if is("x-amz-meta-fennec-sum") {
            h.sum = tag(value);
        } else if is("x-amz-meta-fennec-upload") {
            h.upload = tag(value);
        } else if is("date") {
            h.date = http_date(value);
        } else if is("retry-after") {
            h.retry_after = number(value);
        } else if is("content-range") {
            h.range = content_range(value);
        } else if is("x-amz-bucket-region") {
            h.region = tag(value).filter(|r| {
                r.len() <= 64 && r.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            });
        }
    }
    if h.chunked && h.length.is_some() {
        return Err(bad("the store's answer gives both a length and chunks"));
    }
    Ok(h)
}

/// How the body after `head` is framed, for a request whose answer has
/// none when `bodiless` (a `HEAD`). A body with neither a length nor chunks
/// is refused: read to the connection's close it would be as long as the
/// store liked, and a cut one would pass for whole.
pub fn framing(head: &Head, bodiless: bool) -> io::Result<Framing> {
    if bodiless || head.status == 204 || head.status == 304 {
        return Ok(Framing::Empty);
    }
    match (head.chunked, head.length) {
        (true, _) => Ok(Framing::Chunked),
        (false, Some(n)) => Ok(Framing::Length(n)),
        (false, None) => Err(bad(
            "the store's answer has a body with neither a length nor chunks",
        )),
    }
}

/// `n` bytes of `r` into `out`.
fn copy<R: BufRead>(r: &mut R, mut n: u64, out: &mut dyn Write) -> io::Result<()> {
    while n > 0 {
        let available = r.fill_buf()?;
        if available.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "the store closed the connection in the middle of a body",
            ));
        }
        let take = usize::try_from(n).map_or(available.len(), |n| n.min(available.len()));
        out.write_all(&available[..take])?;
        r.consume(take);
        // `take <= n`: what is left of `n`.
        #[allow(clippy::arithmetic_side_effects)]
        {
            n -= take as u64;
        }
    }
    Ok(())
}

/// The body framed by `framing` into `out`, refused once it would pass
/// `most` bytes -- by its length before a byte of it is read, by its
/// chunks as they come: how many bytes it held.
pub fn read_body<R: BufRead>(
    r: &mut R,
    framing: Framing,
    most: u64,
    out: &mut dyn Write,
) -> io::Result<u64> {
    let past = |n: u64| {
        bad(format!(
            "the store's answer is {n} bytes or more, past the {most} it may be"
        ))
    };
    match framing {
        Framing::Empty => Ok(0),
        Framing::Length(n) => {
            if n > most {
                return Err(past(n));
            }
            copy(r, n, out)?;
            Ok(n)
        }
        Framing::Chunked => {
            let mut total = 0u64;
            let mut buf = Vec::with_capacity(32);
            loop {
                line(r, &mut buf, MAX_CHUNK_LINE)?;
                let digits = buf
                    .split(|b| *b == b';')
                    .next()
                    .unwrap_or_default()
                    .trim_ascii();
                if digits.is_empty() || digits.len() > 16 {
                    return Err(bad("the store's answer has a chunk of no size"));
                }
                let mut size = 0u64;
                for &d in digits {
                    let Some(v) = (d as char).to_digit(16) else {
                        return Err(bad("the store's answer has a chunk of no size"));
                    };
                    // At most 16 hex digits: below 2^64.
                    #[allow(clippy::arithmetic_side_effects)]
                    {
                        size = size << 4 | u64::from(v);
                    }
                }
                if size == 0 {
                    break;
                }
                total = match total.checked_add(size) {
                    Some(t) if t <= most => t,
                    _ => return Err(past(total.saturating_add(size))),
                };
                copy(r, size, out)?;
                line(r, &mut buf, 2)?;
                if !buf.is_empty() {
                    return Err(bad("the store's answer has a chunk longer than its size"));
                }
            }
            // The trailer, passed over: fields to an empty line, within a
            // head's bounds.
            let mut left = MAX_HEAD;
            for _ in 0..=MAX_FIELDS {
                let n = line(r, &mut buf, left)?;
                left = left.saturating_sub(n);
                if buf.is_empty() {
                    return Ok(total);
                }
            }
            Err(bad(format!(
                "the store's answer has more than {MAX_FIELDS} trailer fields"
            )))
        }
    }
}

/// A writer into memory that refuses what would take it past its bound:
/// what a small answer -- an error, a listing, an upload's id -- is read
/// into.
pub struct Held {
    pub bytes: Vec<u8>,
    most: usize,
}

impl Held {
    pub fn new(most: usize) -> Held {
        Held {
            bytes: Vec::new(),
            most,
        }
    }
}

impl Write for Held {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        if b.len() > self.most.saturating_sub(self.bytes.len()) {
            return Err(bad(format!(
                "the store's answer is past the {} bytes it may be",
                self.most
            )));
        }
        self.bytes.extend_from_slice(b);
        Ok(b.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn head(s: &str) -> io::Result<Head> {
        read_head(&mut s.as_bytes())
    }

    #[test]
    fn a_head_is_read_to_its_fields() {
        let h = head(
            "HTTP/1.1 206 Partial Content\r\nContent-Length: 2\r\nETag: \"abc\"\r\n\
             x-amz-meta-fennec-sum: 0f\r\nDate: Sun, 06 Nov 1994 08:49:37 GMT\r\n\
             Content-Range: bytes 1-2/10\r\nRetry-After: 3\r\nConnection: keep-alive\r\n\r\n",
        )
        .unwrap();
        assert_eq!(h.status, 206);
        assert_eq!(h.length, Some(2));
        assert_eq!(h.etag.as_deref(), Some("\"abc\""));
        assert_eq!(h.sum.as_deref(), Some("0f"));
        assert_eq!(h.date, Some(784_111_777));
        assert_eq!(
            h.range,
            Some(Range {
                first: 1,
                last: 2,
                total: 10
            })
        );
        assert_eq!(h.retry_after, Some(3));
        assert!(!h.close);
        assert!(
            head("HTTP/1.0 200 OK\r\nContent-Length: 0\r\n\r\n")
                .unwrap()
                .close
        );
        assert!(
            head("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n")
                .unwrap()
                .close
        );
    }

    #[test]
    fn a_head_past_its_bounds_or_ambiguous_is_refused() {
        let many = format!(
            "HTTP/1.1 200 OK\r\n{}\r\n",
            "a: b\r\n".repeat(MAX_FIELDS + 1)
        );
        assert!(head(&many).is_err());
        let long = format!("HTTP/1.1 200 OK\r\na: {}\r\n\r\n", "x".repeat(MAX_HEAD));
        assert!(head(&long).is_err());
        for h in [
            "HTTP/1.1 100 Continue\r\n\r\n",
            "HTTP/2 200 OK\r\n\r\n",
            "HTTP/1.1 2000 OK\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Length: 1\r\nContent-Length: 2\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Length: 1\r\nTransfer-Encoding: chunked\r\n\r\n",
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: gzip\r\n\r\n",
            "HTTP/1.1 200 OK\r\na: b\r\n folded\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Length: -1\r\n\r\n",
            "HTTP/1.1 200 OK\r\n",
        ] {
            assert!(head(h).is_err(), "{h:?}");
        }
    }

    fn body(framing: Framing, wire: &str, most: u64) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        read_body(&mut wire.as_bytes(), framing, most, &mut out)?;
        Ok(out)
    }

    #[test]
    fn a_body_is_read_by_its_length_or_chunks_and_held_to_its_most() {
        assert_eq!(body(Framing::Length(3), "abcd", 3).unwrap(), b"abc");
        assert!(body(Framing::Length(4), "abcd", 3).is_err());
        assert!(body(Framing::Length(5), "abcd", 9).is_err());
        let chunked = "3;x=y\r\nabc\r\n2\r\nde\r\n0\r\nTrailer: t\r\n\r\n";
        assert_eq!(body(Framing::Chunked, chunked, 5).unwrap(), b"abcde");
        assert!(body(Framing::Chunked, chunked, 4).is_err());
        for bad in [
            "3\r\nabcd\r\n0\r\n\r\n",
            "zz\r\n",
            "3\r\nab",
            "FFFFFFFFFFFFFFFFF\r\n",
            "1\r\na\r\n",
        ] {
            assert!(body(Framing::Chunked, bad, 1 << 20).is_err(), "{bad:?}");
        }
        assert!(body(Framing::Chunked, "FFFFFFFFFFFFFFFF\r\n", u64::MAX).is_err());
        assert_eq!(
            framing(&head("HTTP/1.1 204 No Content\r\n\r\n").unwrap(), false).unwrap(),
            Framing::Empty
        );
        assert!(framing(&head("HTTP/1.1 200 OK\r\n\r\n").unwrap(), false).is_err());
        assert_eq!(
            framing(&head("HTTP/1.1 200 OK\r\n\r\n").unwrap(), true).unwrap(),
            Framing::Empty
        );
    }

    #[test]
    fn a_date_in_another_form_is_not_read() {
        assert_eq!(http_date(b"Sunday, 06-Nov-94 08:49:37 GMT"), None);
        assert_eq!(http_date(b"Sun, 06 Nov 1994 08:49:37 UTC"), None);
        assert_eq!(http_date(b"Sun, 32 Nov 1994 08:49:37 GMT"), None);
        assert_eq!(http_date(b"Sun, 06 Nox 1994 08:49:37 GMT"), None);
        assert_eq!(http_date(b"Thu, 01 Jan 1970 00:00:00 GMT"), Some(0));
    }
}
