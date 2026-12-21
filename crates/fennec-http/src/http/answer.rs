//! An HTTP/1.x answer read off a connection this process dialed: its head,
//! held to [`MAX_HEAD`] bytes and [`MAX_FIELDS`] fields, and its body, by
//! its length or its chunks, held to what the request expects -- never read
//! to the connection's close, never past the most its caller takes. A
//! parser of untrusted bytes: whoever answers at an address is read here,
//! fennec-bucket's S3 store first (its `bucket_answer` fuzz target reaches
//! every line of this file).
//!
//! The head's framing -- its status line, `Content-Length`,
//! `Transfer-Encoding` and `Connection` -- is read here; every other field
//! is handed to the caller, which keeps what it reads (a store's ETag, its
//! `Content-Range`), once its line is in the head's bound. A refusal names
//! who answered, `who` ("the store").

#![deny(clippy::arithmetic_side_effects)]

use std::fmt;
use std::io::{self, BufRead, Write};

/// The most a head may hold, its status line and fields together.
pub const MAX_HEAD: usize = 16 << 10;
/// The most fields a head may hold, a trailer's among them.
pub const MAX_FIELDS: usize = 100;
/// The most a chunk's size line may hold, its extensions among them.
const MAX_CHUNK_LINE: usize = 1 << 10;

/// How an answer's head frames it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Head {
    pub status: u16,
    /// `Content-Length`.
    pub length: Option<u64>,
    /// `Transfer-Encoding: chunked`.
    pub chunked: bool,
    /// The server closes the connection after this answer.
    pub close: bool,
}

/// How an answer's body is framed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Framing {
    /// None: a `HEAD`'s answer, a `204`, a `304`.
    Empty,
    Length(u64),
    Chunked,
}

/// `who`'s answer refused, in `what`.
fn bad(who: &str, what: impl fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("{who}'s answer {what}"))
}

/// `who` gone before its answer's end, `UnexpectedEof`: where `of` ends.
fn cut(who: &str, of: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::UnexpectedEof,
        format!("{who} closed the connection in the middle of {of}"),
    )
}

/// A line onto `out`, its `\r\n` or `\n` taken off, within `budget` bytes
/// counted with its end: how many bytes it took. `UnexpectedEof` where the
/// stream ends first.
fn line<R: BufRead>(r: &mut R, out: &mut Vec<u8>, budget: usize, who: &str) -> io::Result<usize> {
    out.clear();
    let mut taken: usize = 0;
    loop {
        let available = r.fill_buf()?;
        if available.is_empty() {
            return Err(cut(who, "its answer"));
        }
        let (used, done) = match available.iter().position(|b| *b == b'\n') {
            Some(i) => (&available[..i], true),
            None => (available, false),
        };
        let n = used.len();
        let room = budget.saturating_sub(taken);
        if n >= room {
            return Err(bad(who, "has a line past its head's bound"));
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
pub fn number(b: &[u8]) -> Option<u64> {
    if b.is_empty() || b.len() > 20 {
        return None;
    }
    b.iter().try_fold(0u64, |v, &c| {
        let d = (c as char).to_digit(10)?;
        v.checked_mul(10)?.checked_add(u64::from(d))
    })
}

/// An answer's head: its status line and its fields, up to the empty line
/// that ends it, each field but its framing's handed to `field` as its
/// name and its value, trimmed. Held to [`MAX_HEAD`] bytes and
/// [`MAX_FIELDS`] fields; an informational answer (`1xx`), a folded line, a
/// length given twice unlike, or a length beside chunks is refused, as is a
/// transfer coding other than `chunked`.
pub fn read_head<R: BufRead>(
    r: &mut R,
    who: &str,
    mut field: impl FnMut(&[u8], &[u8]),
) -> io::Result<Head> {
    let mut left = MAX_HEAD;
    let mut buf = Vec::with_capacity(256);
    let n = line(r, &mut buf, left, who)?;
    left = left.saturating_sub(n);
    let mut h = Head::default();
    let version = buf.get(..8).unwrap_or_default();
    let http10 = match version {
        b"HTTP/1.1" => false,
        b"HTTP/1.0" => true,
        _ => return Err(bad(who, "is no HTTP/1.x answer")),
    };
    let status = match buf.get(8..12) {
        Some([b' ', a, b, c]) if [a, b, c].iter().all(|d| d.is_ascii_digit()) => {
            number(&[*a, *b, *c]).and_then(|s| u16::try_from(s).ok())
        }
        _ => None,
    };
    let Some(status) = status.filter(|s| (200..600).contains(s)) else {
        return Err(bad(who, "has no status this client takes"));
    };
    if buf.get(12).is_some_and(|b| *b != b' ') {
        return Err(bad(who, "has no status this client takes"));
    }
    h.status = status;
    h.close = http10;
    let mut fields = 0usize;
    loop {
        let n = line(r, &mut buf, left, who)?;
        left = left.saturating_sub(n);
        if buf.is_empty() {
            break;
        }
        fields = fields.saturating_add(1);
        if fields > MAX_FIELDS {
            return Err(bad(who, format_args!("has more than {MAX_FIELDS} fields")));
        }
        if buf[0] == b' ' || buf[0] == b'\t' {
            return Err(bad(who, "folds a field over two lines"));
        }
        let Some(colon) = buf.iter().position(|b| *b == b':') else {
            return Err(bad(who, "has a field with no name"));
        };
        let (name, value) = (&buf[..colon], buf[colon..][1..].trim_ascii());
        let is = |n: &str| name.eq_ignore_ascii_case(n.as_bytes());
        if is("content-length") {
            let Some(len) = number(value) else {
                return Err(bad(who, "has a length that is no number"));
            };
            if h.length.is_some_and(|l| l != len) {
                return Err(bad(who, "gives two lengths"));
            }
            h.length = Some(len);
        } else if is("transfer-encoding") {
            if !value.eq_ignore_ascii_case(b"chunked") {
                return Err(bad(who, "is in a coding other than chunks"));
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
        } else {
            field(name, value);
        }
    }
    if h.chunked && h.length.is_some() {
        return Err(bad(who, "gives both a length and chunks"));
    }
    Ok(h)
}

/// How the body after `head` is framed, for a request whose answer has
/// none when `bodiless` (a `HEAD`). A body with neither a length nor chunks
/// is refused: read to the connection's close it would be as long as the
/// server liked, and a cut one would pass for whole.
pub fn framing(head: &Head, bodiless: bool, who: &str) -> io::Result<Framing> {
    if bodiless || head.status == 204 || head.status == 304 {
        return Ok(Framing::Empty);
    }
    match (head.chunked, head.length) {
        (true, _) => Ok(Framing::Chunked),
        (false, Some(n)) => Ok(Framing::Length(n)),
        (false, None) => Err(bad(who, "has a body with neither a length nor chunks")),
    }
}

/// `n` bytes of `r` into `out`.
fn copy<R: BufRead>(r: &mut R, mut n: u64, out: &mut dyn Write, who: &str) -> io::Result<()> {
    while n > 0 {
        let available = r.fill_buf()?;
        if available.is_empty() {
            return Err(cut(who, "a body"));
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
    who: &str,
) -> io::Result<u64> {
    let past = |n: u64| {
        bad(
            who,
            format_args!("is {n} bytes or more, past the {most} it may be"),
        )
    };
    match framing {
        Framing::Empty => Ok(0),
        Framing::Length(n) => {
            if n > most {
                return Err(past(n));
            }
            copy(r, n, out, who)?;
            Ok(n)
        }
        Framing::Chunked => {
            let mut total = 0u64;
            let mut buf = Vec::with_capacity(32);
            loop {
                line(r, &mut buf, MAX_CHUNK_LINE, who)?;
                let digits = buf
                    .split(|b| *b == b';')
                    .next()
                    .unwrap_or_default()
                    .trim_ascii();
                if digits.is_empty() || digits.len() > 16 {
                    return Err(bad(who, "has a chunk of no size"));
                }
                let mut size = 0u64;
                for &d in digits {
                    let Some(v) = (d as char).to_digit(16) else {
                        return Err(bad(who, "has a chunk of no size"));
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
                copy(r, size, out, who)?;
                line(r, &mut buf, 2, who)?;
                if !buf.is_empty() {
                    return Err(bad(who, "has a chunk longer than its size"));
                }
            }
            // The trailer, passed over: fields to an empty line, within a
            // head's bounds.
            let mut left = MAX_HEAD;
            for _ in 0..=MAX_FIELDS {
                let n = line(r, &mut buf, left, who)?;
                left = left.saturating_sub(n);
                if buf.is_empty() {
                    return Ok(total);
                }
            }
            Err(bad(
                who,
                format_args!("has more than {MAX_FIELDS} trailer fields"),
            ))
        }
    }
}

/// A writer into memory that refuses what would take it past its bound:
/// what a small answer -- an error, a listing, an upload's id -- is read
/// into.
pub struct Held<'w> {
    pub bytes: Vec<u8>,
    most: usize,
    who: &'w str,
}

impl<'w> Held<'w> {
    pub fn new(most: usize, who: &'w str) -> Held<'w> {
        Held {
            bytes: Vec::new(),
            most,
            who,
        }
    }
}

impl Write for Held<'_> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        if b.len() > self.most.saturating_sub(self.bytes.len()) {
            return Err(bad(
                self.who,
                format_args!("is past the {} bytes it may be", self.most),
            ));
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
        read_head(&mut s.as_bytes(), "the server", |_, _| {})
    }

    #[test]
    fn a_head_is_read_to_its_framing_and_hands_on_the_rest() {
        let mut seen = Vec::new();
        let h = read_head(
            &mut &b"HTTP/1.1 206 Partial Content\r\nContent-Length: 2\r\nETag:  \"abc\" \r\n\
                    Connection: keep-alive\r\n\r\n"[..],
            "the server",
            |n, v| seen.push((n.to_vec(), v.to_vec())),
        )
        .unwrap();
        assert_eq!(
            h,
            Head {
                status: 206,
                length: Some(2),
                chunked: false,
                close: false
            }
        );
        assert_eq!(seen, [(b"ETag".to_vec(), b"\"abc\"".to_vec())]);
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
            let e = head(h).unwrap_err();
            assert!(e.to_string().starts_with("the server"), "{h:?}: {e}");
        }
    }

    fn body(framing: Framing, wire: &str, most: u64) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        read_body(&mut wire.as_bytes(), framing, most, &mut out, "the server")?;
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
        let framed = |s: &str, bodiless| framing(&head(s).unwrap(), bodiless, "the server");
        assert_eq!(
            framed("HTTP/1.1 204 No Content\r\n\r\n", false).unwrap(),
            Framing::Empty
        );
        assert!(framed("HTTP/1.1 200 OK\r\n\r\n", false).is_err());
        assert_eq!(
            framed("HTTP/1.1 200 OK\r\n\r\n", true).unwrap(),
            Framing::Empty
        );
        let mut held = Held::new(3, "the server");
        assert!(held.write_all(b"abcd").is_err());
        assert!(held.write_all(b"abc").is_ok());
    }
}
