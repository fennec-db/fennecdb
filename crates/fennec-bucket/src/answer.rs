//! A store's answer read off the connection: fennec-http's reader
//! ([`fennec_http::http::answer`]) frames it -- its head held to
//! [`MAX_HEAD`] bytes and [`MAX_FIELDS`] fields, its body by its length or
//! its chunks, held to what the request expects, never read to the
//! connection's close, never past the most its caller takes -- and the
//! fields an S3 client reads are kept here. A parser of untrusted bytes
//! (the `bucket_answer` fuzz target): a bucket is whoever answers at its
//! address, and a restore reads what it did not write.
//!
//! Only the fields the client reads are kept, each held to a length of its
//! own; everything else is passed over, once its line is in the head's
//! bound.

#![deny(clippy::arithmetic_side_effects)]

use fennec_http::http::answer::{self, number};
use std::io::{self, BufRead, Write};

pub use answer::{Framing, Held, MAX_FIELDS, MAX_HEAD};

/// Who a refusal names.
const WHO: &str = "the store";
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
    /// An HTTP/1.0 answer.
    pub http10: bool,
    pub etag: Option<String>,
    /// `x-amz-meta-fennec-sum`: the SHA-256 of a single PUT's body, in hex.
    pub sum: Option<String>,
    /// `x-amz-meta-fennec-upload`: the label a multipart upload was begun with.
    pub upload: Option<String>,
    /// `Date`, as seconds after 1970.
    pub date: Option<i64>,
    /// `Retry-After` in seconds.
    pub retry_after: Option<u64>,
    /// `Retry-After` as a date, seconds after 1970 ([`Head::asks`]).
    pub retry_at: Option<i64>,
    pub range: Option<Range>,
    /// `Content-Range: bytes */<length>`: a `416`'s, the object's whole
    /// length.
    pub complete_length: Option<u64>,
    /// `x-amz-bucket-region`: where a 301 says the bucket is.
    pub region: Option<String>,
}

impl Head {
    /// The seconds `Retry-After` asks: its number, or its date less the
    /// answer's own `Date` -- this machine's clock, `now`, where it has none
    /// -- and none for a date gone by. RFC 9110 §10.2.3 allows both forms;
    /// a date was not read, and the store's wait not kept (review 12).
    pub fn asks(&self, now: i64) -> Option<u64> {
        self.retry_after.or_else(|| {
            let at = self.retry_at?;
            u64::try_from(at.saturating_sub(self.date.unwrap_or(now))).ok()
        })
    }

    /// Its framing, as fennec-http's reader judges it.
    fn framed(&self) -> answer::Head {
        answer::Head {
            status: self.status,
            length: self.length,
            chunked: self.chunked,
            close: self.close,
            http10: self.http10,
        }
    }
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

/// `bytes */<length>`: the length a `416` names.
fn complete_length(v: &[u8]) -> Option<u64> {
    number(v.strip_prefix(b"bytes */")?)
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

/// An answer's head, framed by fennec-http's reader
/// ([`answer::read_head`]: its bounds, and what it refuses), with the
/// fields an S3 client reads kept.
pub fn read_head<R: BufRead>(r: &mut R) -> io::Result<Head> {
    let mut h = Head::default();
    let framed = answer::read_head(r, WHO, |name, value| {
        let is = |n: &str| name.eq_ignore_ascii_case(n.as_bytes());
        if is("etag") {
            h.etag = tag(value);
        } else if is("x-amz-meta-fennec-sum") {
            h.sum = tag(value);
        } else if is("x-amz-meta-fennec-upload") {
            h.upload = tag(value);
        } else if is("date") {
            h.date = http_date(value);
        } else if is("retry-after") {
            h.retry_after = number(value);
            h.retry_at = http_date(value);
        } else if is("content-range") {
            h.range = content_range(value);
            h.complete_length = complete_length(value);
        } else if is("x-amz-bucket-region") {
            h.region = tag(value).filter(|r| {
                r.len() <= 64 && r.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            });
        }
    })?;
    h.status = framed.status;
    h.length = framed.length;
    h.chunked = framed.chunked;
    h.close = framed.close;
    h.http10 = framed.http10;
    Ok(h)
}

/// How the body after `head` is framed ([`answer::framing`]), for a
/// request whose answer has none when `bodiless` (a `HEAD`).
pub fn framing(head: &Head, bodiless: bool) -> io::Result<Framing> {
    answer::framing(&head.framed(), bodiless, WHO)
}

/// The body framed by `framing` into `out`, held to `most` bytes
/// ([`answer::read_body`]): how many bytes it held.
pub fn read_body<R: BufRead>(
    r: &mut R,
    framing: Framing,
    most: u64,
    out: &mut dyn Write,
) -> io::Result<u64> {
    answer::read_body(r, framing, most, out, WHO)
}

/// A writer into memory held to `most` bytes, its refusal the store's.
pub fn held(most: usize) -> Held<'static> {
    Held::new(most, WHO)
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
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nTransfer-Encoding: chunked\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Length : 1\r\n\r\n",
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

    /// `Retry-After` as a number, or as a date the answer's own `Date`
    /// (this machine's clock without one) is taken from; a `416`'s length.
    #[test]
    fn a_retry_after_is_seconds_or_a_date() {
        let date = "Date: Sun, 06 Nov 1994 08:49:37 GMT\r\n";
        let asks = |field: &str, date: &str| {
            head(&format!(
                "HTTP/1.1 503 Slow Down\r\n{field}\r\n{date}Content-Length: 0\r\n\r\n"
            ))
            .unwrap()
            .asks(784_111_000)
        };
        assert_eq!(asks("Retry-After: 7", date), Some(7));
        assert_eq!(
            asks("Retry-After: Sun, 06 Nov 1994 08:50:07 GMT", date),
            Some(30)
        );
        // Its Date after it: read once the head is.
        assert_eq!(
            head(&format!(
                "HTTP/1.1 503 Slow Down\r\nRetry-After: Sun, 06 Nov 1994 08:50:07 GMT\r\n{date}\r\n"
            ))
            .unwrap()
            .asks(0),
            Some(30)
        );
        assert_eq!(
            asks("Retry-After: Sun, 06 Nov 1994 08:49:07 GMT", date),
            None
        );
        assert_eq!(
            asks("Retry-After: Sun, 06 Nov 1994 08:59:37 GMT", ""),
            Some(1_377)
        );
        assert_eq!(asks("Retry-After: soon", date), None);
        let h = head("HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */10\r\nContent-Length: 0\r\n\r\n").unwrap();
        assert_eq!((h.complete_length, h.range), (Some(10), None));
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
