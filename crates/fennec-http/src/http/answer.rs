//! An HTTP/1.x answer read off a connection this process dialed: its head,
//! held to [`MAX_HEAD`] bytes and [`MAX_FIELDS`] fields, and its body, by
//! its length or its chunks, held to what the request expects -- never read
//! to the connection's close, never past the most its caller takes; and a
//! stream's body as it comes, out of the chunks a proxy put it into
//! ([`Body`]), which a replica reads its primary's through. A
//! parser of untrusted bytes: whoever answers at an address is read here,
//! fennec-bucket's S3 store first (its `bucket_answer` fuzz target reaches
//! every line of this file).
//!
//! The head's framing -- its status line, `Content-Length`,
//! `Transfer-Encoding` and `Connection` -- is read here; every other field
//! is handed to the caller, which keeps what it reads (a store's ETag, its
//! `Content-Range`), once its line is in the head's bound. A refusal names
//! who answered, `who` ("the store").
//!
//! It reads as strictly as the server's own request reader
//! ([`super::read_head`], `read_chunked`): a field's name a token, chunks
//! named once and never in HTTP/1.0, a chunk's size its hex digits and
//! nothing but extensions after them, every line of the chunks' framing
//! ending in CRLF, trailers fields, and a chunked body's extensions and
//! trailers held to one budget, [`MAX_HEAD`] past the data they stand
//! beside -- a body of one-byte chunks each carrying a kilobyte of
//! extension would have read a thousand times its bound off the wire, and
//! the time a request is given grows with what it reads (Go's
//! CVE-2023-39326, which the server's reader holds too). The head keeps
//! RFC 9112's leniency of a bare LF ending a line.

#![deny(clippy::arithmetic_side_effects)]

use std::fmt;
use std::io::{self, BufRead, Read, Write};

/// The most a head may hold, its status line and fields together, and
/// the most a chunked body's extensions and trailers may hold together.
pub const MAX_HEAD: usize = 16 << 10;
/// The most fields a head may hold, and the most trailer fields.
pub const MAX_FIELDS: usize = 100;
/// The most a chunk's size line may hold, its extensions among them.
const MAX_CHUNK_LINE: usize = 1 << 10;
/// The most hex digits a chunk's size is written in: 16 hold any `u64`.
const MAX_SIZE_DIGITS: usize = 16;

/// How an answer's head frames it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Head {
    pub status: u16,
    /// `Content-Length`.
    pub length: Option<u64>,
    /// `Transfer-Encoding: chunked`.
    pub chunked: bool,
    /// The server closes the connection after this answer: it said
    /// `close` in any `Connection` field, or it answered in HTTP/1.0
    /// without saying `keep-alive`.
    pub close: bool,
    /// An HTTP/1.0 answer, which has no transfer coding.
    pub http10: bool,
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

/// Which line is read: how it must end, and what its bound is called.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Line {
    /// A head's, ending in `\r\n` or a bare `\n` (RFC 9112 §2.2).
    Head,
    /// A chunk's size, ending in `\r\n` and holding no other `\r`, as
    /// every line of a chunked body's framing does.
    Size,
    /// A trailer field, as a size's, within the budget of extensions and
    /// trailers.
    Trailer,
}

/// The extensions' and trailers' budget spent.
fn spent(who: &str) -> io::Error {
    bad(
        who,
        format_args!("has chunk extensions and trailers past {MAX_HEAD} bytes"),
    )
}

/// A line onto `out`, its end taken off, within `budget` bytes counted
/// with its end: how many bytes it took. `UnexpectedEof` where the stream
/// ends first.
fn line<R: BufRead>(
    r: &mut R,
    out: &mut Vec<u8>,
    budget: usize,
    which: Line,
    who: &str,
) -> io::Result<usize> {
    out.clear();
    let mut taken: usize = 0;
    loop {
        // A signal's handler ends a wait, a stopped process's going on one
        // under a socket's timeout on Linux: said as the read's error, what
        // of the line was read would be lost with it.
        let available = match r.fill_buf() {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            got => got?,
        };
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
            return Err(match which {
                Line::Head => bad(who, "has a line past its head's bound"),
                Line::Size => bad(
                    who,
                    format_args!("has a chunk's size line past {MAX_CHUNK_LINE} bytes"),
                ),
                Line::Trailer => spent(who),
            });
        }
        out.extend_from_slice(used);
        // `n < room <= budget - taken`: within `budget`, a `usize`.
        #[allow(clippy::arithmetic_side_effects)]
        {
            taken += n + usize::from(done);
        }
        r.consume(if done { n.saturating_add(1) } else { n });
        if done {
            let cr = out.last() == Some(&b'\r');
            if cr {
                out.pop();
            }
            if which != Line::Head {
                if !cr {
                    return Err(bad(who, "ends a line of its chunks in a bare LF"));
                }
                if out.contains(&b'\r') {
                    return Err(bad(who, "has a bare CR in a line of its chunks"));
                }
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

/// A field's line split at its colon into its name, a token (RFC 9110
/// §5.1), and its value, trimmed; `None` for a line that is no field, a
/// folded one among them.
fn field_of(line: &[u8]) -> Option<(&[u8], &[u8])> {
    let colon = line.iter().position(|b| *b == b':')?;
    let name = &line[..colon];
    if name.is_empty() || !name.iter().all(|b| super::tchar(*b)) {
        return None;
    }
    Some((name, line[colon..][1..].trim_ascii()))
}

/// An answer's head: its status line and its fields, up to the empty line
/// that ends it, each field but its framing's handed to `field` as its
/// name and its value, trimmed. Held to [`MAX_HEAD`] bytes and
/// [`MAX_FIELDS`] fields, the informational answers (`1xx`) before it read
/// past within them; a `101`, a folded line, a field's name that is no
/// token, a length given twice unlike, a length beside chunks, chunks named
/// twice and a transfer coding other than `chunked` are refused. A `close`
/// in any `Connection` field wins over a `keep-alive` in another.
pub fn read_head<R: BufRead>(
    r: &mut R,
    who: &str,
    mut field: impl FnMut(&[u8], &[u8]),
) -> io::Result<Head> {
    let mut left = MAX_HEAD;
    let mut buf = Vec::with_capacity(256);
    let mut h = Head::default();
    let mut fields = 0usize;
    // An informational answer -- a front's `103`, a `100` sent unasked --
    // comes before the answer, which RFC 9110 §15.2 has a client read past
    // whether it asked for one or not: refused, a request that had run was
    // taken for one that had failed. Its fields are let go, counted with
    // the answer's. A `101` is refused: no caller here asks for an upgrade,
    // and after one the connection speaks something else.
    loop {
        let n = line(r, &mut buf, left, Line::Head, who)?;
        left = left.saturating_sub(n);
        h.http10 = match buf.get(..8).unwrap_or_default() {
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
        let Some(status) = status.filter(|s| (100..600).contains(s) && *s != 101) else {
            return Err(bad(who, "has no status this client takes"));
        };
        if buf.get(12).is_some_and(|b| *b != b' ') {
            return Err(bad(who, "has no status this client takes"));
        }
        h.status = status;
        if status >= 200 {
            break;
        }
        loop {
            let n = line(r, &mut buf, left, Line::Head, who)?;
            left = left.saturating_sub(n);
            if buf.is_empty() {
                break;
            }
            fields = fields.saturating_add(1);
            if fields > MAX_FIELDS {
                return Err(bad(who, format_args!("has more than {MAX_FIELDS} fields")));
            }
        }
    }
    let (mut said_close, mut said_keep_alive) = (false, false);
    loop {
        let n = line(r, &mut buf, left, Line::Head, who)?;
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
        let Some((name, value)) = field_of(&buf) else {
            return Err(bad(who, "has a field whose name is no token"));
        };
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
            // Chunks named twice: the server's reader refuses as much
            // (`chunked twice in Transfer-Encoding`), RFC 9112 §6.1.
            if h.chunked {
                return Err(bad(who, "names chunks twice"));
            }
            h.chunked = true;
        } else if is("connection") {
            for t in value.split(|b| *b == b',').map(<[u8]>::trim_ascii) {
                said_close |= t.eq_ignore_ascii_case(b"close");
                said_keep_alive |= t.eq_ignore_ascii_case(b"keep-alive");
            }
        } else {
            field(name, value);
        }
    }
    if h.chunked && h.length.is_some() {
        return Err(bad(who, "gives both a length and chunks"));
    }
    // A later `keep-alive` once let an earlier `close` be undone, and the
    // connection the server was closing was kept for the next request.
    h.close = said_close || (h.http10 && !said_keep_alive);
    Ok(h)
}

/// How the body after `head` is framed, for a request whose answer has
/// none when `bodiless` (a `HEAD`). A body with neither a length nor chunks
/// is refused: read to the connection's close it would be as long as the
/// server liked, and a cut one would pass for whole. So is an HTTP/1.0
/// answer naming chunks, whatever its status: HTTP/1.0 has no transfer
/// coding, and RFC 9112 §6.1 has its framing taken as faulty.
pub fn framing(head: &Head, bodiless: bool, who: &str) -> io::Result<Framing> {
    if head.http10 && head.chunked {
        return Err(bad(who, "names chunks in HTTP/1.0, which has none"));
    }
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
        let available = match r.fill_buf() {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            got => got?,
        };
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

/// A chunk's size line read as its size: 1 to [`MAX_SIZE_DIGITS`] hex
/// digits from its start, then nothing, or extensions after whitespace and
/// a `;` holding no control byte -- the size `5 ` or `5x` is no size, as
/// the server reads one. The bytes after the digits count against
/// `spare`, the extensions' and trailers' budget.
fn chunk_size(line: &[u8], spare: &mut usize, who: &str) -> io::Result<u64> {
    let digits = line.iter().take_while(|b| b.is_ascii_hexdigit()).count();
    if digits == 0 || digits > MAX_SIZE_DIGITS {
        return Err(bad(who, "has a chunk of no size"));
    }
    let rest = &line[digits..];
    let ext = &rest[rest
        .iter()
        .take_while(|&&b| b == b' ' || b == b'\t')
        .count()..];
    if !rest.is_empty() && (ext.first() != Some(&b';') || ext.iter().any(|&b| super::ctl(b))) {
        return Err(bad(who, "has a chunk of no size"));
    }
    *spare = spend(*spare, rest.len(), who)?;
    Ok(line[..digits].iter().fold(0u64, |size, &d| {
        // At most 16 hex digits: below 2^64.
        #[allow(clippy::arithmetic_side_effects)]
        let size = size << 4;
        size | u64::from((d as char).to_digit(16).unwrap_or_default())
    }))
}

/// `spare` less `n`, refused past it.
fn spend(spare: usize, n: usize, who: &str) -> io::Result<usize> {
    spare.checked_sub(n).ok_or_else(|| spent(who))
}

/// The line of the next chunk's size, read into `buf` ([`chunk_size`]).
/// Its data gives `spare` back as many bytes as it holds, up to the whole
/// budget: a stream lives for days, and what a proxy writes beside each of
/// its chunks would spend any budget of its own.
fn size_line<R: BufRead>(
    r: &mut R,
    buf: &mut Vec<u8>,
    spare: &mut usize,
    who: &str,
) -> io::Result<u64> {
    line(r, buf, MAX_CHUNK_LINE, Line::Size, who)?;
    let size = chunk_size(buf, spare, who)?;
    let back = usize::try_from(size).unwrap_or(MAX_HEAD);
    *spare = spare.saturating_add(back).min(MAX_HEAD);
    Ok(size)
}

/// The CRLF after a chunk's data.
fn chunk_end<R: BufRead>(r: &mut R, who: &str) -> io::Result<()> {
    let mut end = [0u8; 2];
    r.read_exact(&mut end).map_err(|e| match e.kind() {
        io::ErrorKind::UnexpectedEof => cut(who, "its answer"),
        _ => e,
    })?;
    match &end {
        b"\r\n" => Ok(()),
        [b'\n', _] => Err(bad(who, "ends a line of its chunks in a bare LF")),
        _ => Err(bad(who, "has a chunk longer than its size")),
    }
}

/// The trailer after the last chunk: fields to an empty line, each a
/// field, within the budget `spare` the extensions left; dropped.
fn trailer<R: BufRead>(
    r: &mut R,
    buf: &mut Vec<u8>,
    mut spare: usize,
    who: &str,
) -> io::Result<()> {
    for _ in 0..=MAX_FIELDS {
        // A line within what is left, its CRLF counted: at most
        // MAX_HEAD + 2.
        let n = line(r, buf, spare.saturating_add(2), Line::Trailer, who)?;
        if buf.is_empty() {
            return Ok(());
        }
        spare = spend(spare, n, who)?;
        if buf[0] == b' ' || buf[0] == b'\t' || field_of(buf).is_none() {
            return Err(bad(who, "has a trailer that is no field"));
        }
    }
    Err(bad(
        who,
        format_args!("has more than {MAX_FIELDS} trailer fields"),
    ))
}

/// The body framed by `framing` into `out`, refused once it would pass
/// `most` bytes -- by its length before a byte of it is read, by its
/// chunks as they come: how many bytes it held. A chunked body's
/// extensions and trailers are held to [`MAX_HEAD`] bytes together past
/// its data's own ([`size_line`]), and its trailers to [`MAX_FIELDS`], each
/// a field, and dropped.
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
            let mut spare = MAX_HEAD;
            let mut buf = Vec::with_capacity(32);
            loop {
                let size = size_line(r, &mut buf, &mut spare, who)?;
                if size == 0 {
                    trailer(r, &mut buf, spare, who)?;
                    return Ok(total);
                }
                total = match total.checked_add(size) {
                    Some(t) if t <= most => t,
                    _ => return Err(past(total.saturating_add(size))),
                };
                copy(r, size, out, who)?;
                chunk_end(r, who)?;
            }
        }
    }
}

/// What follows an answer's head, read off `r` as it comes: as it is, or
/// out of the chunks a proxy put it into. For what takes its answer by
/// pieces of its own -- a replica its primary's stream a message at a time
/// -- where [`read_body`] copies one whole. The framing is held as that
/// holds it: the last chunk is the end, read as a connection's is, and a
/// connection that ends before it is `UnexpectedEof`.
pub struct Body<R> {
    r: R,
    /// `None`: as it comes.
    chunks: Option<Box<Chunks>>,
}

/// Where in its chunks a [`Body`] is read.
struct Chunks {
    /// What the chunk being read has left.
    left: u64,
    /// What extensions and trailers may hold yet.
    spare: usize,
    /// A chunk was read, whose CRLF comes before the next one's size.
    begun: bool,
    /// The last chunk was read, and its trailer.
    over: bool,
    buf: Vec<u8>,
    /// Whose answer it is, in a refusal.
    who: &'static str,
}

impl Chunks {
    /// Past the chunk read to its end to the next one's data: `false` at
    /// the last one, which holds none.
    #[cold]
    #[inline(never)]
    fn next(&mut self, mut r: &mut dyn BufRead) -> io::Result<bool> {
        if self.over {
            return Ok(false);
        }
        if std::mem::replace(&mut self.begun, true) {
            chunk_end(&mut r, self.who)?;
        }
        self.left = size_line(&mut r, &mut self.buf, &mut self.spare, self.who)?;
        if self.left == 0 {
            trailer(&mut r, &mut self.buf, self.spare, self.who)?;
            self.over = true;
        }
        Ok(!self.over)
    }
}

impl<R: BufRead> Body<R> {
    /// The body `r` stands at the beginning of, `who`'s, in chunks where
    /// its head named them.
    pub fn of(r: R, chunked: bool, who: &'static str) -> Body<R> {
        let chunks = chunked.then(|| {
            Box::new(Chunks {
                left: 0,
                spare: MAX_HEAD,
                begun: false,
                over: false,
                buf: Vec::with_capacity(32),
                who,
            })
        });
        Body { r, chunks }
    }
}

impl<R: BufRead> Read for Body<R> {
    #[inline]
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.chunks.is_none() {
            return self.r.read(out);
        }
        let mut got = self.fill_buf()?;
        let n = got.read(out)?;
        self.consume(n);
        Ok(n)
    }

    /// As it comes, the reader's own, which a buffer answers with a copy.
    #[inline]
    fn read_exact(&mut self, mut out: &mut [u8]) -> io::Result<()> {
        if self.chunks.is_none() {
            return self.r.read_exact(out);
        }
        while !out.is_empty() {
            match self.read(out) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => out = &mut out[n..],
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}

impl<R: BufRead> BufRead for Body<R> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        let Some(c) = &mut self.chunks else {
            return self.r.fill_buf();
        };
        if c.left == 0 && !c.next(&mut self.r)? {
            return Ok(&[]);
        }
        let got = self.r.fill_buf()?;
        if got.is_empty() {
            return Err(cut(c.who, "a body"));
        }
        let most = usize::try_from(c.left).map_or(got.len(), |l| l.min(got.len()));
        Ok(&got[..most])
    }

    fn consume(&mut self, n: usize) {
        if let Some(c) = &mut self.chunks {
            c.left = c.left.saturating_sub(n as u64);
        }
        self.r.consume(n);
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
                close: false,
                http10: false,
            }
        );
        assert_eq!(seen, [(b"ETag".to_vec(), b"\"abc\"".to_vec())]);
        let close = |s: &str| head(s).unwrap().close;
        assert!(close("HTTP/1.0 200 OK\r\nContent-Length: 0\r\n\r\n"));
        assert!(!close(
            "HTTP/1.0 200 OK\r\nConnection: keep-alive\r\nContent-Length: 0\r\n\r\n"
        ));
        assert!(close("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n"));
        // A `close` wins wherever it is said, in its field or another.
        for c in [
            "Connection: close\r\nConnection: keep-alive\r\n",
            "Connection: keep-alive\r\nConnection: close\r\n",
            "Connection: keep-alive, close\r\n",
        ] {
            assert!(close(&format!("HTTP/1.1 200 OK\r\n{c}\r\n")), "{c:?}");
            assert!(close(&format!("HTTP/1.0 200 OK\r\n{c}\r\n")), "{c:?}");
        }
        assert!(head("HTTP/1.0 200 OK\r\n\r\n").unwrap().http10);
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
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked, chunked\r\n\r\n",
            "HTTP/1.1 200 OK\r\na: b\r\n folded\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Length: -1\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Length : 1\r\n\r\n",
            "HTTP/1.1 200 OK\r\n: 1\r\n\r\n",
            "HTTP/1.1 200 OK\r\nno colon\r\n\r\n",
            "HTTP/1.1 200 OK\r\nCon(tent)-Length: 1\r\n\r\n",
            "HTTP/1.1 200 OK\r\n",
        ] {
            let e = head(h).unwrap_err();
            assert!(e.to_string().starts_with("the server"), "{h:?}: {e}");
        }
    }

    /// Informational answers before the answer are read past, their fields
    /// handed to no one, within the head's bounds together with it; a
    /// `101` is refused.
    #[test]
    fn informational_answers_are_read_past_within_the_head_s_bounds() {
        let mut seen = Vec::new();
        let h = read_head(
            &mut &b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 103 Early Hints\r\n\
                    Link: </a>; rel=preload\r\n\r\nHTTP/1.1 204 No Content\r\nETag: x\r\n\r\n"[..],
            "the server",
            |n, v| seen.push((n.to_vec(), v.to_vec())),
        )
        .unwrap();
        assert_eq!((h.status, h.close), (204, false));
        assert_eq!(seen, [(b"ETag".to_vec(), b"x".to_vec())]);
        let refused = |s: &str, why: &str| {
            let e = head(s).unwrap_err().to_string();
            assert!(e.contains(why), "{e}");
        };
        refused(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: x\r\n\r\n",
            "no status",
        );
        refused(
            &"HTTP/1.1 100 Continue\r\n\r\n".repeat(MAX_HEAD),
            "past its head's bound",
        );
        let half = "a: b\r\n".repeat(MAX_FIELDS / 2 + 1);
        refused(
            &format!("HTTP/1.1 103 Early Hints\r\n{half}\r\nHTTP/1.1 200 OK\r\n{half}\r\n"),
            "more than 100 fields",
        );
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
        let chunked = "3;x=y\r\nabc\r\n2 ;a=b\r\nde\r\n0\r\nTrailer: t\r\n\r\n";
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

    /// A stream read as it comes ([`Body`]) is what [`read_body`] copies out
    /// of the same chunks, whatever its reader asks at a time and however
    /// few bytes the connection gives one: a piece goes on before the next
    /// chunk's size is waited for, the last chunk is the end, and what
    /// stands after it stays in the reader; every framing `read_body`
    /// refuses is refused, and a connection ended before the last chunk is
    /// no end. With no chunks it is the reader as it was.
    #[test]
    fn a_stream_in_chunks_reads_as_it_comes() {
        /// Bytes given a few at a time, an error where they end: a
        /// connection with nothing more to read yet.
        struct Slow<'a>(&'a [u8], usize);
        impl Read for Slow<'_> {
            fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
                if self.0.is_empty() {
                    return Err(io::ErrorKind::WouldBlock.into());
                }
                let n = self.1.min(out.len()).min(self.0.len());
                out[..n].copy_from_slice(&self.0[..n]);
                self.0 = &self.0[n..];
                Ok(n)
            }
        }
        let wire =
            b"3;x=y\r\nabc\r\n2 ;a=b\r\nde\r\n000a\r\n0123456789\r\n0\r\nTrailer: t\r\n\r\nHTTP";
        let whole = b"abcde0123456789";
        for step in [1, 2, 3, 7, 64] {
            for ask in [1, 2, 5, 64] {
                let r = io::BufReader::with_capacity(step, Slow(wire, step));
                let mut b = Body::of(r, true, "the server");
                let mut got = Vec::new();
                loop {
                    let mut out = vec![0u8; ask];
                    match b.read(&mut out).unwrap() {
                        0 => break,
                        n => got.extend_from_slice(&out[..n]),
                    }
                }
                assert_eq!(got, whole, "{step} {ask}");
                // The end stays one, and what follows is not read.
                assert_eq!(b.read(&mut [0; 4]).unwrap(), 0);
                let mut after = [0; 4];
                b.r.read_exact(&mut after).unwrap();
                assert_eq!(&after, b"HTTP");
            }
        }
        // A piece is handed on with nothing past it there yet.
        let mut b = Body::of(
            io::BufReader::new(Slow(b"3\r\nabc", 64)),
            true,
            "the server",
        );
        let mut three = [0; 3];
        b.read_exact(&mut three).unwrap();
        assert_eq!(&three, b"abc");
        assert_eq!(
            b.read(&mut three).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        let read = |wire: &str| {
            let mut got = Vec::new();
            (Body::of(wire.as_bytes(), true, "the server").read_to_end(&mut got)).map(|_| got)
        };
        for wire in [
            "3\r\nabcd\r\n0\r\n\r\n",
            "zz\r\n",
            "FFFFFFFFFFFFFFFFF\r\n",
            "1\r\na\n0\r\n\r\n",
            "5x\r\nhello\r\n0\r\n\r\n",
            "1\r\na\r\n0\r\nno colon\r\n\r\n",
        ] {
            let e = read(wire).unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::InvalidData, "{wire:?}: {e}");
            assert!(body(Framing::Chunked, wire, 1 << 20).is_err(), "{wire:?}");
        }
        for cut in [
            "",
            "3",
            "3\r\nab",
            "1\r\na",
            "1\r\na\r\n",
            "1\r\na\r\n0\r\n",
        ] {
            let e = read(cut).unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::UnexpectedEof, "{cut:?}: {e}");
        }
        let mut plain = Vec::new();
        (Body::of(&b"3\r\nabc"[..], false, "the server").read_to_end(&mut plain)).unwrap();
        assert_eq!(plain, b"3\r\nabc");
    }

    /// A read a signal's handler ended is asked again wherever it falls, by
    /// both readers: in the middle of a size, between a chunk and its CRLF,
    /// in a trailer. Handed on by the line's reader, it lost what of the
    /// line had come, and the next read took the rest of it for the whole.
    #[test]
    fn a_read_a_signal_ended_loses_nothing_of_the_framing() {
        struct Signalled<'a>(&'a [u8], bool);
        impl Read for Signalled<'_> {
            fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
                self.1 = !self.1;
                if self.1 {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                let n = 1.min(out.len()).min(self.0.len());
                out[..n].copy_from_slice(&self.0[..n]);
                self.0 = &self.0[n..];
                Ok(n)
            }
        }
        let wire = b"0c;x=y\r\nabcdefghijkl\r\n2\r\nmn\r\n0\r\nT: t\r\n\r\n";
        let slow = || io::BufReader::new(Signalled(wire, false));
        let mut out = Vec::new();
        read_body(&mut slow(), Framing::Chunked, 99, &mut out, "the server").unwrap();
        assert_eq!(out, b"abcdefghijklmn");
        let mut whole = [0; 14];
        let mut b = Body::of(slow(), true, "the server");
        b.read_exact(&mut whole).unwrap();
        assert_eq!(&whole, b"abcdefghijklmn");
        let mut rest = Vec::new();
        b.read_to_end(&mut rest).unwrap();
        assert!(rest.is_empty());
        out.clear();
        let mut plain = io::BufReader::new(Signalled(b"abc", false));
        read_body(&mut plain, Framing::Length(3), 3, &mut out, "the server").unwrap();
        assert_eq!(out, b"abc");
    }

    /// Chunks are read as the server reads a request's: a size of hex
    /// digits and extensions after them, every framing line in CRLF,
    /// trailers fields -- each refused otherwise, and named.
    #[test]
    fn chunks_are_framed_as_the_server_reads_them() {
        for (wire, why) in [
            (" 5\r\nhello\r\n0\r\n\r\n", "no size"),
            ("5x\r\nhello\r\n0\r\n\r\n", "no size"),
            ("5 x\r\nhello\r\n0\r\n\r\n", "no size"),
            ("5;\x01\r\nhello\r\n0\r\n\r\n", "no size"),
            ("5\nhello\r\n0\r\n\r\n", "bare LF"),
            ("5\r\nhello\n0\r\n\r\n", "bare LF"),
            ("5\r\nhello\r\n0\n\r\n", "bare LF"),
            ("5\r\nhello\r\n0\r\nT: t\n\r\n", "bare LF"),
            ("5\r\nhello\r\n0\r\n\n", "bare LF"),
            ("5\r\r\nhello\r\n0\r\n\r\n", "bare CR"),
            ("5\r\nhello!\r\n0\r\n\r\n", "longer than its size"),
            ("5\r\nhello\r\n0\r\n folded: t\r\n\r\n", "no field"),
            ("5\r\nhello\r\n0\r\nno colon\r\n\r\n", "no field"),
            ("5\r\nhello\r\n0\r\nT : t\r\n\r\n", "no field"),
        ] {
            let e = body(Framing::Chunked, wire, 1 << 20).unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::InvalidData, "{wire:?}");
            assert!(e.to_string().contains(why), "{wire:?}: {e}");
        }
        assert_eq!(
            body(Framing::Chunked, "5 \t;a=b; c\r\nhello\r\n0\r\n\r\n", 5).unwrap(),
            b"hello"
        );
        // Cut after its last data byte: the end is not there, and the
        // connection's close is told apart from a refusal.
        for cut in [
            "5\r\nhello\r\n",
            "5\r\nhello\r\n0\r\n",
            "5\r\nhello\r\n0\r\nT: t\r\n",
        ] {
            let e = body(Framing::Chunked, cut, 1 << 20).unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::UnexpectedEof, "{cut:?}");
        }
        let trailers = |n: usize| format!("1\r\na\r\n0\r\n{}\r\n", "t: v\r\n".repeat(n));
        assert!(body(Framing::Chunked, &trailers(MAX_FIELDS), 1).is_ok());
        let e = body(Framing::Chunked, &trailers(MAX_FIELDS + 1), 1).unwrap_err();
        assert!(e.to_string().contains("trailer fields"), "{e}");
        // HTTP/1.0 has no chunks, whatever the status.
        for s in ["200 OK", "503 Slow Down", "204 No Content"] {
            let h = head(&format!(
                "HTTP/1.0 {s}\r\nConnection: keep-alive\r\nTransfer-Encoding: chunked\r\n\r\n"
            ))
            .unwrap();
            let e = framing(&h, false, "the server").unwrap_err();
            assert!(e.to_string().contains("HTTP/1.0"), "{e}");
        }
    }

    /// A chunked body's extensions and trailers are one budget: a
    /// kilobyte's worth read, a body of one-byte chunks each carrying 100
    /// bytes of extension refused once they pass it, naming the bound.
    #[test]
    fn extensions_and_trailers_are_held_to_one_budget() {
        let ext = format!(";{}", "e".repeat(99));
        let chunks = |n: usize| format!("{}0\r\n\r\n", format!("1{ext}\r\na\r\n").repeat(n));
        assert_eq!(
            body(Framing::Chunked, &chunks(100), 100).unwrap().len(),
            100
        );
        let e = body(Framing::Chunked, &chunks(2_000), 2_000).unwrap_err();
        assert!(
            e.to_string()
                .contains(&format!("extensions and trailers past {MAX_HEAD} bytes")),
            "{e}"
        );
        // Trailers spend what the extensions left.
        let many = format!(
            "{}0\r\n{}\r\n",
            format!("1{ext}\r\na\r\n").repeat(160),
            format!("t: {}\r\n", "v".repeat(200)).repeat(10)
        );
        let e = body(Framing::Chunked, &many, 1 << 20).unwrap_err();
        assert!(e.to_string().contains("past"), "{e}");
        // Beside data as long they spend none of it: a stream whose proxy
        // names something on each chunk ended after four thousand.
        let events = format!("{}0\r\n\r\n", "8;a=b\r\nan event\r\n".repeat(20_000));
        let read = body(Framing::Chunked, &events, 1 << 20).unwrap();
        assert_eq!(read.len(), 160_000);
        let mut streamed = Vec::new();
        (Body::of(events.as_bytes(), true, "the server").read_to_end(&mut streamed)).unwrap();
        assert_eq!(streamed, read);
    }
}
