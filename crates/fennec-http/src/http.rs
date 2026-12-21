//! The subset of HTTP/1.1 that fennecdb needs.
//!
//! Why our own parser: the only requirement is "request line + headers +
//! `Content-Length` body", and that costs ~250 lines. An HTTP library would
//! bring a dependency tree, compile time and binary size -- the rest of the
//! project writes its own JSON and its own PostgreSQL wire for the same
//! reason.
//!
//! A body comes by its `Content-Length` or `Transfer-Encoding: chunked`,
//! decoded here into one buffer, so every route reads a body whole whichever
//! way it came ([`read_chunked`]). Rejected **explicitly, not silently**:
//! a body over the ceiling (413), a header block over the ceiling (431), and
//! whatever a server in front could frame otherwise than this one does
//! (400; a transfer coding but `chunked`, 501).
//!
//! What a client sends is counted with no sum that can wrap: every one is
//! bounded by a check before it, said beside it, or checked
//! (docs/design/conventions.md#arithmetic).

#![deny(clippy::arithmetic_side_effects)]

use std::io::{BufRead, IoSlice, Read, Write};

pub mod answer;

/// Ceiling of the header block. A large ceiling would let a single
/// connection grow memory without bound.
pub const MAX_HEADER_BYTES: usize = 64 << 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
    Patch,
    Put,
    Delete,
    Options,
    Head,
}

impl Method {
    fn parse(s: &str) -> Option<Method> {
        Some(match s {
            "GET" => Method::Get,
            "POST" => Method::Post,
            "PATCH" => Method::Patch,
            "PUT" => Method::Put,
            "DELETE" => Method::Delete,
            "OPTIONS" => Method::Options,
            "HEAD" => Method::Head,
            _ => return None,
        })
    }

    pub fn name(&self) -> &'static str {
        match self {
            Method::Get => "GET",
            Method::Post => "POST",
            Method::Patch => "PATCH",
            Method::Put => "PUT",
            Method::Delete => "DELETE",
            Method::Options => "OPTIONS",
            Method::Head => "HEAD",
        }
    }
}

pub struct Request {
    pub method: Method,
    /// The request target exactly as sent, still percent-encoded: a proxy
    /// forwards this, since re-encoding `path` and `query` would not
    /// reproduce every byte of the original.
    pub target: String,
    /// Percent-decoded path: `/articles/near`
    pub path: String,
    /// Query string pairs, **in order** and with repeats: two conditions on
    /// the same field (`?year=gte.2020&year=lt.2030`) would be lost in a map.
    pub query: Vec<(String, String)>,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub keep_alive: bool,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// The non-empty `/`-separated segments of the path.
    pub fn segments(&self) -> Vec<&str> {
        self.path.split('/').filter(|s| !s.is_empty()).collect()
    }

    /// The first of [`segments`](Self::segments), made without its `Vec`:
    /// a route asking the first alone, on a path many requests take, pays
    /// no allocation for it -- a node's `/_replication` check asked it of
    /// [`segments`](Self::segments) and cost every `/_admin/` request 700
    /// to 1000 instructions, 2% (callgrind).
    pub fn first_segment(&self) -> Option<&str> {
        self.path.split('/').find(|s| !s.is_empty())
    }
}

/// A parse error: maps directly onto an HTTP status.
pub struct BadRequest(pub u16, pub String);

/// Reads a request, its body held to `max_body`. `Ok(None)` means the
/// connection closed cleanly.
///
/// Generic over the reader for the tests' sake (a reader handing out a byte
/// a read); the server and the router read a `BufReader<TcpStream>`, the
/// one copy built.
pub fn read_request<R: BufRead>(
    reader: &mut R,
    max_body: usize,
) -> Result<Option<Request>, BadRequest> {
    match read_head(reader)? {
        Some(head) => head.body(reader, max_body).map(Some),
        None => Ok(None),
    }
}

/// A request read as far as its head ([`read_head`]): its body, if any,
/// still in the reader, for [`Head::body`] to read to the ceiling the head
/// is judged to earn -- on a tenant node an image's import carrying the
/// admin token alone reads past `max_body` (`fennec_http`'s
/// `body_ceiling`), so a peer without it has no more of a body read than
/// that.
pub struct Head {
    req: Request,
    /// The body's length its `Content-Length` says, 0 for none; `None`
    /// for a chunked one, whose length its chunks tell.
    length: Option<usize>,
}

impl Head {
    /// The request as its head says it, its body not read: empty.
    #[inline]
    pub fn request(&self) -> &Request {
        &self.req
    }

    /// The request whole, its body read to `max_body` at most: a length
    /// past it is 413 before a byte of it is read, and a chunked body 413
    /// at the size of the chunk that would pass it ([`read_chunked`]).
    #[inline]
    pub fn body<R: BufRead>(self, reader: &mut R, max_body: usize) -> Result<Request, BadRequest> {
        let mut req = self.req;
        match self.length {
            None => read_chunked(reader, max_body, &mut req.body)?,
            Some(len) if len > max_body => {
                return Err(BadRequest(
                    413,
                    format!("the body is {len} bytes, the ceiling is {max_body}"),
                ))
            }
            Some(0) => {}
            Some(len) => {
                req.body = vec![0u8; len];
                reader.read_exact(&mut req.body).map_err(|e| unread(&e))?;
            }
        }
        Ok(req)
    }

    /// The body's length its `Content-Length` says, `None` for a chunked
    /// one: an image's import with one is read as it comes
    /// (`admin::import`).
    #[inline]
    pub fn length(&self) -> Option<usize> {
        self.length
    }

    /// The request, its body left unread: for an answer refusing it from
    /// its head, after which the connection ends as a refused one does
    /// (`accept::end_refused`), or its body would be read as the next
    /// request.
    pub fn unread(self) -> Request {
        self.req
    }
}

/// Reads a request's head: its line and headers, its framing judged
/// ([`chunked_framing`], a `Content-Length` parsed), its body left in the
/// reader ([`Head`]). `Ok(None)` means the connection closed cleanly.
///
/// Read one way: what a server in front could read another way is refused
/// (RFC 9112 §3, §3.2; docs/design/http.md#chunked-bodies). The line is
/// three parts between single SPs ([`request_line`]), an HTTP/1.1 request
/// names exactly one valid `Host`, no request two `Host`s or two
/// `Authorization`s, every `Connection` field's every token counts, and a
/// path holds no `%2F` ([`decoded`]). Each is judged in the pass over the
/// bytes the head is read in anyway.
pub fn read_head<R: BufRead>(reader: &mut R) -> Result<Option<Head>, BadRequest> {
    let mut head = Vec::new();
    loop {
        let mut line = Vec::new();
        // Under the ceiling: a head past it ended the loop below.
        #[allow(clippy::arithmetic_side_effects)]
        let budget = MAX_HEADER_BYTES - head.len();
        let n = match read_line(reader, &mut line, budget) {
            Ok(n) => n,
            // Nothing of a request came before the silence (`--idle-timeout`)
            // or the reset: the connection is closed with nothing written.
            // A `400 read error` written here was read by a client that
            // reuses its connections (Python's `http.client`) as the answer
            // to the next request it sent, which never ran.
            Err(Line::Io(_)) if head.is_empty() && line.is_empty() => return Ok(None),
            Err(Line::Io(e)) => return Err(unread(&e)),
            Err(Line::Long) => return Err(BadRequest(431, "header line too long".into())),
        };
        if n == 0 {
            return if head.is_empty() {
                Ok(None) // the connection closed
            } else {
                Err(BadRequest(400, "truncated request header".into()))
            };
        }
        // Every line of the head ends in CRLF and holds no other CR (RFC
        // 9112 §2.2): a bare LF or CR that a server in front reads inside a
        // value, and this one read as a line's end, hides a
        // `Transfer-Encoding` or a `Content-Length` from that server, and
        // what it sent as the next request is read here as this one's body.
        let done = match line.strip_suffix(b"\r\n") {
            Some(content) if !content.contains(&b'\r') => content.is_empty(),
            Some(_) => return Err(BadRequest(400, "a bare CR in the request's head".into())),
            None if line.ends_with(b"\n") => {
                return Err(BadRequest(
                    400,
                    "a line of the head ends in a bare LF".into(),
                ));
            }
            None => return Err(BadRequest(400, "truncated request header".into())),
        };
        head.extend_from_slice(&line);
        // The whole head is held to the ceiling, its last CRLF too: asked
        // before the empty line alone, a head of the ceiling and a byte
        // was taken (outside review 17, 179).
        if head.len() > MAX_HEADER_BYTES {
            return Err(BadRequest(431, "header block too large".into()));
        }
        if done {
            break;
        }
    }

    let text = String::from_utf8_lossy(&head);
    let mut lines = text.split("\r\n");
    let (method, target, http11) = request_line(lines.next().unwrap_or_default())?;

    // The headers that frame the body and the connection, and the two a
    // request may name once, are noted as they are read, told apart by
    // their names' lengths first: one pass, where a lookup after it for
    // each walked the list.
    let mut headers: Vec<(String, String)> = Vec::new();
    let (mut length, mut coded) = (None, false);
    let (mut close, mut keep, mut host, mut authorized) = (false, false, false, false);
    for line in lines {
        if line.is_empty() {
            continue;
        }
        // A line folded onto the one before (obs-fold) and a name with
        // whitespace before its colon are refused, as RFC 9112 §5.1 and
        // §5.2 have a server do: trimmed, each was read here as a header a
        // server in front may have read as none.
        if line.starts_with([' ', '\t']) {
            return Err(BadRequest(
                400,
                "a header line folded onto the one before".into(),
            ));
        }
        let Some((k, v)) = line.split_once(':') else {
            return Err(BadRequest(400, "malformed header line".into()));
        };
        // A name is a token and a value holds no control character (RFC
        // 9110 §5.1, §5.5), trimmed of SP and HTAB alone (OWS, §5.6.3):
        // `str::trim` took `\x0bchunked`, `chunked\x0c` and `chunked\u{a0}`
        // for `chunked`, and a name ending in `\x0b` was kept as no framing
        // header at all, each a body a server in front frames otherwise.
        // Both scans are folded with no early way out, the name's through
        // a table: `all(tchar)` and `any(ctl)` asked a byte at a time
        // through a chain of ranges, and folded a value is checked a vector
        // at a time. A GET of the nine headers Node's `fetch` sends is read
        // in 1 430 instructions fewer so (30 245 against 31 675 on an M1,
        // `/usr/bin/time -l`), which pays for the checks of the line,
        // `Host`, `Connection` and the path: asked as `any` and `all`, they
        // cost it 900 more (docs/design/http.md#chunked-bodies).
        if k.is_empty() || !k.bytes().fold(true, |ok, b| ok & TCHAR[usize::from(b)]) {
            return Err(BadRequest(400, "malformed header line".into()));
        }
        let v = v.trim_matches([' ', '\t']);
        if v.bytes().fold(false, |c, b| c | ctl(b)) {
            return Err(BadRequest(
                400,
                "a control character in a header's value".into(),
            ));
        }
        match k.len() {
            // One `Host`, an authority (RFC 9112 §3.2): a second, which
            // `Request::header` would have passed over for the first while
            // a server in front took the last, an empty one or one holding
            // what no authority does, is 400 -- the CORS check of an open
            // server asks every one it sees (`cors::looked`), the router
            // forwards the first as `X-Forwarded-Host`.
            4 if k.eq_ignore_ascii_case("host") => {
                if host {
                    return Err(BadRequest(400, "two Host fields".into()));
                }
                if v.is_empty()
                    || !v
                        .bytes()
                        .fold(true, |ok, b| ok & HOST_BYTES[usize::from(b)])
                {
                    return Err(BadRequest(
                        400,
                        "an invalid Host: a name or an address, and a port".into(),
                    ));
                }
                host = true;
            }
            // Every field's every token (RFC 9112 §9.6, RFC 9110 §7.6.1):
            // `close` anywhere ends the connection, whatever came beside
            // it; the first field alone, compared whole, kept `keep-alive,
            // close` open.
            // A client's one token, which nearly every one sends, is told
            // whole; a list is cut into its tokens.
            10 if k.eq_ignore_ascii_case("connection") => {
                if v.eq_ignore_ascii_case("keep-alive") {
                    keep = true;
                } else if v.eq_ignore_ascii_case("close") {
                    close = true;
                } else {
                    for t in v.split(',') {
                        let t = t.trim_matches([' ', '\t']);
                        close |= t.eq_ignore_ascii_case("close");
                        keep |= t.eq_ignore_ascii_case("keep-alive");
                    }
                }
            }
            // One credential: a second, which a server in front could take
            // where this one takes the first, is 400.
            13 if k.eq_ignore_ascii_case("authorization") => {
                if authorized {
                    return Err(BadRequest(400, "two Authorization fields".into()));
                }
                authorized = true;
            }
            14 if k.eq_ignore_ascii_case("content-length") => {
                // One length, of digits alone (RFC 9110 §8.6): `+5`, which
                // `usize`'s parse took, or a second length unlike the
                // first, is a body another server measures otherwise.
                if v.is_empty() || !v.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(BadRequest(400, "invalid Content-Length".into()));
                }
                if length.is_some_and(|at: usize| headers[at].1 != v) {
                    return Err(BadRequest(400, "two Content-Lengths that differ".into()));
                }
                length = Some(headers.len());
            }
            17 if k.eq_ignore_ascii_case("transfer-encoding") => coded = true,
            _ => {}
        }
        headers.push((k.to_string(), v.to_string()));
    }
    // HTTP/1.0 had no `Host` to send; HTTP/1.1 must send one (RFC 9112
    // §3.2), and every client of the repository does.
    if http11 && !host {
        return Err(BadRequest(400, "an HTTP/1.1 request with no Host".into()));
    }

    // The framing judged with the head, before the body's ceiling is: a
    // refusal of either is the head's.
    let length = if coded {
        chunked_framing(&headers, length.is_some(), http11)?;
        None
    } else {
        Some(match length {
            Some(at) => headers[at]
                .1
                .parse()
                .map_err(|_| BadRequest(400, "invalid Content-Length".into()))?,
            None => 0,
        })
    };

    // `close` wins, then `keep-alive`; with neither, HTTP/1.1 defaults to a
    // persistent connection and 1.0 is the other way round.
    let keep_alive = !close && (keep || http11);

    let (raw_path, raw_query) = target.split_once('?').unwrap_or((target, ""));
    let Some(path) = decoded(raw_path, true) else {
        return Err(BadRequest(
            400,
            "an encoded slash (%2F) in the path: no route reads one".into(),
        ));
    };
    Ok(Some(Head {
        req: Request {
            method,
            target: target.to_string(),
            path,
            query: parse_query(raw_query),
            headers,
            body: Vec::new(),
            keep_alive,
        },
        length,
    }))
}

/// A request line (RFC 9112 §3): a method, a target and a version, the
/// three between single SPs, the version `HTTP/1.1` or `HTTP/1.0` as
/// written (`HTTP` is case-sensitive, §2.3) -- whether it is HTTP/1.1
/// with them. `split_whitespace` took a fourth word, runs of spaces, and
/// a tab, a VT, an FF or a no-break space as a separator, which a server
/// in front may read as part of the target, and any version (outside
/// review 6, 49); so a control byte anywhere in the line is 400, an
/// `HTTP/x.y` but these two 505, anything else 400.
fn request_line(line: &str) -> Result<(Method, &str, bool), BadRequest> {
    // Folded with no early way out, as a header's value is (`read_head`).
    if line
        .bytes()
        .fold(false, |c, b| c | (b < 0x20) | (b == 0x7f))
    {
        return Err(BadRequest(
            400,
            "a control character in the request line".into(),
        ));
    }
    let mut parts = line.split(' ');
    let (Some(method), Some(target), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(malformed_line());
    };
    let http11 = match version.as_bytes() {
        b"HTTP/1.1" => true,
        b"HTTP/1.0" => false,
        [b'H', b'T', b'T', b'P', b'/', major, b'.', minor]
            if major.is_ascii_digit() && minor.is_ascii_digit() =>
        {
            return Err(BadRequest(
                505,
                format!("`{version}` is not supported: HTTP/1.1 and HTTP/1.0 are"),
            ))
        }
        _ => return Err(malformed_line()),
    };
    if method.is_empty() || target.is_empty() {
        return Err(malformed_line());
    }
    let method = Method::parse(method)
        .ok_or_else(|| BadRequest(501, format!("`{method}` is not supported")))?;
    Ok((method, target, http11))
}

fn malformed_line() -> BadRequest {
    BadRequest(
        400,
        "malformed request line: a method, a target and HTTP/1.1, between single spaces".into(),
    )
}

/// A byte a `Host` may hold: a name's, an IPv4 or a bracketed IPv6
/// address's (a zone's `%` too) and a port's (RFC 3986 §3.2.2, as Go's
/// `httpguts.ValidHostHeader` takes them), but a comma -- legal in a
/// registered name, held by none, and what a server in front joining two
/// `Host` fields into one writes. `@`, `/`, whitespace and every byte past
/// ASCII are not an authority's.
const fn host_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        // `!`, `$` to `+` (`%` among them), then past the comma.
        || matches!(
            b,
            b'!' | b'$'..=b'+' | b'-' | b'.' | b':' | b';' | b'=' | b'[' | b']' | b'_' | b'~'
        )
}

/// The most hex digits a chunk's size is written in: 16 hold any `u64`,
/// and a size past the ceiling is refused all the same.
pub const MAX_SIZE_DIGITS: usize = 16;

/// The longest a chunk's size line is, its extensions and CRLF included.
pub const MAX_CHUNK_LINE: usize = 1024;

/// Whether a request's `Transfer-Encoding` is one this server reads: the
/// one coding `chunked`, in HTTP/1.1, with no `Content-Length` beside it
/// (RFC 9112 §6.1, §6.3). Every other framing is refused, and the
/// connection ended after the refusal (`accept::end_refused`), so no byte
/// of a body framed otherwise is read as the next request: a
/// length beside a coding (400) is the shape of request smuggling, the two
/// headers read by two servers two ways; `chunked` not last or twice (400)
/// leaves a body with no end one can read; any other coding (`gzip,
/// chunked`, 501) would be a body handed on still coded; and HTTP/1.0 (400)
/// has no transfer coding at all.
fn chunked_framing(
    headers: &[(String, String)],
    has_length: bool,
    http11: bool,
) -> Result<(), BadRequest> {
    if has_length {
        return Err(BadRequest(
            400,
            "a request with both Content-Length and Transfer-Encoding".into(),
        ));
    }
    if !http11 {
        return Err(BadRequest(
            400,
            "Transfer-Encoding in an HTTP/1.0 request".into(),
        ));
    }
    // Every `Transfer-Encoding` line is one list, in order (RFC 9110
    // §5.3), its empty elements passed over (§5.6.1).
    let codings = headers
        .iter()
        .filter(|(k, _)| k.eq_ignore_ascii_case("transfer-encoding"))
        .flat_map(|(_, v)| v.split(','))
        .map(|c| c.trim_matches([' ', '\t']))
        .filter(|c| !c.is_empty());
    let (mut last, mut chunked, mut other) = (None, 0, None);
    for c in codings {
        if c.eq_ignore_ascii_case("chunked") {
            // Codings of a head held to MAX_HEADER_BYTES.
            #[allow(clippy::arithmetic_side_effects)]
            {
                chunked += 1;
            }
        } else {
            other = other.or(Some(c));
        }
        last = Some(c);
    }
    match (last, other) {
        (None, _) => Err(BadRequest(400, "Transfer-Encoding names no coding".into())),
        _ if chunked > 1 => Err(BadRequest(400, "chunked twice in Transfer-Encoding".into())),
        (Some(c), _) if chunked == 1 && !c.eq_ignore_ascii_case("chunked") => Err(BadRequest(
            400,
            "chunked is not the last coding of Transfer-Encoding".into(),
        )),
        (_, Some(c)) => Err(BadRequest(
            501,
            format!("the transfer coding `{c}` is not supported: only chunked is"),
        )),
        (Some(_), None) => Ok(()),
    }
}

/// A chunked body (RFC 9112 §7.1), decoded into one buffer. Every size is
/// held to what is left under `max_body` before a byte of it is allocated,
/// and the buffer grows to `max_body` at most: a chunk past it is refused
/// (413), never cut. A size is 1 to [`MAX_SIZE_DIGITS`] hex digits on a
/// line of at most [`MAX_CHUNK_LINE`] bytes; extensions are read past and
/// trailers read and dropped, the two together at most [`MAX_HEADER_BYTES`]
/// (431) -- a body of one-byte chunks each carrying a kilobyte of extension
/// would have 64 MB of body read 64 GB off the wire (Go's CVE-2023-39326).
/// A chunk's data is read [`read_onto`] the body, which grows as its bytes
/// come, never by the size a line declares. Every line ends in CRLF, the
/// CRLF after each chunk's data is there, and nothing else is: a bare LF or
/// CR, a folded trailer or a size of anything but hex digits is 400. What
/// follows the trailers' empty line is the next request's, left in the
/// reader.
fn read_chunked<R: BufRead>(
    reader: &mut R,
    max_body: usize,
    body: &mut Vec<u8>,
) -> Result<(), BadRequest> {
    let mut spare = MAX_HEADER_BYTES;
    let mut line = Vec::new();
    loop {
        let n = chunk_line(reader, &mut line, MAX_CHUNK_LINE, size_line_too_long)?;
        let content = &line[..n];
        let digits = content.iter().take_while(|b| b.is_ascii_hexdigit()).count();
        if digits == 0 || digits > MAX_SIZE_DIGITS {
            return Err(BadRequest(400, "a malformed chunk size".into()));
        }
        // After the size, nothing, or extensions after whitespace and a
        // `;`: the size `5 ` or `5x` is no size.
        let rest = &content[digits..];
        let ext = &rest[rest
            .iter()
            .take_while(|&&b| b == b' ' || b == b'\t')
            .count()..];
        if !rest.is_empty() && (ext.first() != Some(&b';') || ext.iter().any(|&b| ctl(b))) {
            return Err(BadRequest(400, "a malformed chunk size".into()));
        }
        spare = spare
            .checked_sub(rest.len())
            .ok_or_else(framing_too_large)?;
        let size = content[..digits].iter().fold(0u64, |size, &d| {
            size << 4 | u64::from(hex(d).unwrap_or_default())
        });
        if size == 0 {
            break;
        }
        if max_body
            .checked_sub(body.len())
            .is_none_or(|left| size > left as u64)
        {
            return Err(BadRequest(
                413,
                format!("the chunked body passes the ceiling of {max_body} bytes"),
            ));
        }
        read_onto(reader, body, size as usize, max_body).map_err(|e| unread(&e))?;
        let mut end = [0u8; 2];
        reader.read_exact(&mut end).map_err(|e| unread(&e))?;
        if &end != b"\r\n" {
            return Err(BadRequest(
                400,
                "a chunk's data is not followed by CRLF".into(),
            ));
        }
    }
    // The trailer section: fields, a line each, then an empty line. They
    // are dropped: a trailer is no header, and one naming a token or a
    // length after the body would be a request's head changed after it was
    // read.
    loop {
        // `spare` is at most MAX_HEADER_BYTES, and a line at most `spare + 2`.
        #[allow(clippy::arithmetic_side_effects)]
        let n = chunk_line(reader, &mut line, spare + 2, framing_too_large)?;
        if n == 0 {
            return Ok(());
        }
        #[allow(clippy::arithmetic_side_effects)]
        {
            spare = spare.checked_sub(n + 2).ok_or_else(framing_too_large)?;
        }
        let content = &line[..n];
        if content[0] == b' ' || content[0] == b'\t' {
            return Err(BadRequest(
                400,
                "a trailer line folded onto the one before".into(),
            ));
        }
        match content.iter().position(|&b| b == b':') {
            Some(at) if !matches!(content[..at].last(), None | Some(b' ' | b'\t')) => {}
            _ => return Err(BadRequest(400, "malformed trailer line".into())),
        }
    }
}

/// The most a body's buffer is grown, and zeroed, ahead of the bytes read
/// into it.
pub(crate) const BODY_STEP: usize = 64 << 10;

/// `n` bytes off `reader` onto the end of `body`, a [`BODY_STEP`] at a time:
/// the buffer grows as the bytes come, its room doubled as a `Vec`'s is but
/// never past `most`, so a 40 MB body under a ceiling of 64 does not reserve
/// 80. Grown by the size declared and zeroed whole before a byte of it came,
/// an 80-byte request ending in `3fffffff` had a node of a 1 GiB ceiling
/// take up a gibibyte a connection (241-371 MB of RSS in the review, from
/// 5), where a `Content-Length` of as much took up none: its
/// `vec![0; len]` is the system's zero pages, each taken up as a byte
/// reaches it. A step is one `read_exact` into the slice, which a
/// `BufReader` past its own buffer reads straight into.
pub(crate) fn read_onto<R: Read>(
    reader: &mut R,
    body: &mut Vec<u8>,
    mut n: usize,
    most: usize,
) -> std::io::Result<()> {
    while n > 0 {
        let step = n.min(BODY_STEP);
        let at = body.len();
        // A `Vec`'s length, at most `isize::MAX`, and a step of at most
        // BODY_STEP.
        #[allow(clippy::arithmetic_side_effects)]
        let end = at + step;
        if end > body.capacity() {
            // A capacity, at most `isize::MAX`.
            #[allow(clippy::arithmetic_side_effects)]
            let doubled = body.capacity() * 2;
            let room = end.max(doubled).min(most.max(end));
            // `room` is at least `end`, past `at`.
            #[allow(clippy::arithmetic_side_effects)]
            body.reserve_exact(room - at);
        }
        body.resize(end, 0);
        reader.read_exact(&mut body[at..])?;
        // `step` is at most `n`.
        #[allow(clippy::arithmetic_side_effects)]
        {
            n -= step;
        }
    }
    Ok(())
}

/// A token's character (RFC 9110 §5.6.2), what a field's name is made of.
const fn tchar(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'!' | b'#'..=b'\'' | b'*' | b'+' | b'-' | b'.' | b'^' | b'_' | b'`' | b'|' | b'~'
        )
}

/// `$f` of every byte: a table, read with no branch.
macro_rules! table {
    ($f:ident) => {{
        let mut t = [false; 256];
        let mut b = 0;
        while b < 256 {
            t[b] = $f(b as u8);
            b += 1;
        }
        t
    }};
}

// `b` under 256 at every step.
#[allow(clippy::arithmetic_side_effects)]
const TCHAR: [bool; 256] = table!(tchar);
#[allow(clippy::arithmetic_side_effects)]
const HOST_BYTES: [bool; 256] = table!(host_byte);

/// A line of a chunked body's framing, of at most `budget` bytes, read into
/// `line`: the length of its content before the CRLF it must end in.
fn chunk_line<R: BufRead>(
    reader: &mut R,
    line: &mut Vec<u8>,
    budget: usize,
    long: fn() -> BadRequest,
) -> Result<usize, BadRequest> {
    line.clear();
    match read_line(reader, line, budget) {
        Ok(_) if line.len() > budget => return Err(long()),
        Ok(_) => {}
        Err(Line::Io(e)) => return Err(unread(&e)),
        Err(Line::Long) => return Err(long()),
    }
    match line.strip_suffix(b"\r\n") {
        Some(content) if !content.contains(&b'\r') => Ok(content.len()),
        Some(_) => Err(BadRequest(400, "a bare CR in a chunked body".into())),
        None if line.ends_with(b"\n") => Err(BadRequest(
            400,
            "a line of a chunked body ends in a bare LF".into(),
        )),
        None => Err(BadRequest(
            400,
            "the chunked body ended before its last chunk".into(),
        )),
    }
}

fn size_line_too_long() -> BadRequest {
    BadRequest(
        400,
        format!("a chunk size line past {MAX_CHUNK_LINE} bytes"),
    )
}

fn framing_too_large() -> BadRequest {
    BadRequest(
        431,
        format!("a chunked body's extensions and trailers past {MAX_HEADER_BYTES} bytes"),
    )
}

/// A control byte a header's value or a chunk extension may not hold (RFC
/// 9110 §5.5, §5.6.2), a tab being whitespace.
#[inline]
fn ctl(b: u8) -> bool {
    (b < 0x20) & (b != b'\t') | (b == 0x7f)
}

/// Why a line could not be read.
pub(crate) enum Line {
    Io(std::io::Error),
    Long,
}

/// The answer to a request cut off part way: 408 when the client went
/// silent, 400 otherwise.
fn unread(e: &std::io::Error) -> BadRequest {
    use std::io::ErrorKind::{TimedOut, WouldBlock};
    match e.kind() {
        WouldBlock | TimedOut => BadRequest(408, "the request was not sent in time".into()),
        _ => BadRequest(400, format!("read error: {e}")),
    }
}

/// A line onto `out`, its newline kept, and its length: [`Line::Long`]
/// once more than `budget` bytes came without a newline, a buffer's fill
/// past it at the most. A request's head is read so, and a primary's
/// answer to a replica (`replication::read_head`).
pub(crate) fn read_line<R: BufRead>(
    reader: &mut R,
    out: &mut Vec<u8>,
    budget: usize,
) -> Result<usize, Line> {
    let mut taken = 0;
    loop {
        let available = reader.fill_buf().map_err(Line::Io)?;
        if available.is_empty() {
            return Ok(taken);
        }
        match available.iter().position(|b| *b == b'\n') {
            Some(i) => {
                out.extend_from_slice(&available[..=i]);
                // Bytes now in `out`, a `Vec`: at most `isize::MAX`.
                #[allow(clippy::arithmetic_side_effects)]
                reader.consume(i + 1);
                #[allow(clippy::arithmetic_side_effects)]
                return Ok(taken + i + 1);
            }
            None => {
                let n = available.len();
                out.extend_from_slice(available);
                reader.consume(n);
                // Bytes now in `out`, a `Vec`: at most `isize::MAX`.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    taken += n;
                }
                if taken > budget {
                    return Err(Line::Long);
                }
            }
        }
    }
}

/// `a=1&b=2` -> `[("a","1"), ("b","2")]`. A valueless key becomes an empty
/// string (`?count` and `?count=` mean the same thing).
pub fn parse_query(raw: &str) -> Vec<(String, String)> {
    raw.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| match p.split_once('=') {
            Some((k, v)) => (percent_decode(k), percent_decode(v)),
            None => (percent_decode(p), String::new()),
        })
        .collect()
}

/// Decodes percent encoding and `+`. An invalid sequence is left as is.
pub fn percent_decode(s: &str) -> String {
    decoded(s, false).unwrap_or_default()
}

/// [`percent_decode`]'s work, `None` for a `%2F` (either case) where
/// `path`: decoded, a slash would cut a segment where a server in front --
/// a proxy, a WAF, the global entry -- reading the path as it came sees
/// none, and no name a route takes from a segment holds one (outside
/// review 17, 181a). Asked in the `%` arm alone, of a byte already decoded.
#[inline(always)]
fn decoded(s: &str, path: bool) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => {
                out.push(b' ');
                // Past the byte just read: at most the length.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    i += 1;
                }
            }
            // `i` is below the length, and steps past the bytes the guard
            // found, three at most.
            #[allow(clippy::arithmetic_side_effects)]
            b'%' if i + 2 < b.len() => match hex(b[i + 1]).zip(hex(b[i + 2])) {
                Some((h, l)) => {
                    let c = h << 4 | l;
                    if path && c == b'/' {
                        return None;
                    }
                    out.push(c);
                    i += 3;
                }
                None => {
                    out.push(b[i]);
                    i += 1;
                }
            },
            c => {
                out.push(c);
                // Past the byte just read: at most the length.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    i += 1;
                }
            }
        }
    }
    Some(String::from_utf8_lossy(&out).into_owned())
}

fn hex(c: u8) -> Option<u8> {
    char::from(c).to_digit(16).map(|d| d as u8)
}

// ----------------------------------------------------------------- response

/// The most of an answer's body a connection keeps for its next one.
const SPARE_MAX: usize = 1 << 20;

thread_local! {
    /// The last answer's body, emptied, for the next answer on the same
    /// connection (a connection is a thread). musl's allocator, the
    /// container's, gives a block of tens of KB back to the system when it
    /// is freed: a scan's 56 KB answer was its pages faulted in afresh
    /// each time, 34 page faults a scan of YCSB E in Docker.
    static SPARE: std::cell::Cell<Vec<u8>> = const { std::cell::Cell::new(Vec::new()) };
}

/// An empty buffer for an answer's body: the connection's spare, its room
/// kept.
pub fn spare_body() -> Vec<u8> {
    let mut v = SPARE.take();
    v.clear();
    v
}

/// An answer's body back to the connection once it is sent, unless it is
/// larger than a connection keeps.
pub fn give_back(body: Vec<u8>) {
    if body.capacity() <= SPARE_MAX {
        SPARE.set(body);
    }
}

pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
    pub content_type: &'static str,
    pub extra: Vec<(String, String)>,
    /// `Fennec-Seq`: the change a write left the database at. A field of its
    /// own rather than an `extra`, which cost every write two allocations
    /// and 2-3% of a put's rate over HTTP.
    pub seq: Option<u64>,
    /// `Fennec-History`: the history `seq` is a change of ([`Fork`]), where
    /// the database has a history of its own. A change number alone names no write once a failover
    /// forks the history: a copy left on the old branch holds a change 3
    /// of its own.
    pub history: Option<Fork>,
    /// `X-Fennecdb-Version`, which every statement's answer carries: a field
    /// as `seq` is, where an `extra` was two allocations an answer.
    pub version: Option<&'static str>,
    /// `Cache-Control: no-transform`, on an answer carrying a row's `ETag`
    /// (`crate::conditional`): a proxy that compresses an answer weakens
    /// its strong tag -- Cloudflare's edge does, the zone's Respect Strong
    /// ETags off -- and `If-Match` compares strongly, so a page behind it
    /// was refused (412) every conditional write. `no-transform` keeps the
    /// body, and the tag of it, as sent. A flag in the padding after
    /// `status`, as `seq` is a field: an `extra` was two allocations.
    pub no_transform: bool,
    /// `Vary: Accept-Encoding`, on an answer whose representation its
    /// request's `Accept-Encoding` chose: a studio file's (`studio.rs`). A
    /// flag in the padding as `no_transform` is: an `extra` was two
    /// allocations an answer.
    pub vary_encoding: bool,
}

impl Response {
    pub fn json(status: u16, body: impl Into<Vec<u8>>) -> Response {
        Response {
            status,
            body: body.into(),
            content_type: "application/json; charset=utf-8",
            extra: Vec::new(),
            seq: None,
            history: None,
            version: None,
            no_transform: false,
            vary_encoding: false,
        }
    }

    pub fn error(status: u16, message: &str) -> Response {
        let mut body = String::from("{\"error\":");
        fennec_core::json::escape_into(&mut body, message);
        body.push('}');
        Response::json(status, body)
    }

    /// A refusal with the code a client tells it by beside its words,
    /// `{"error":..,"code":..}`: the words are a person's to read and may be
    /// put otherwise, the code is what a program branches on
    /// (`access::refusal_code`).
    pub fn coded(status: u16, message: &str, code: &str) -> Response {
        let mut body = String::from("{\"error\":");
        fennec_core::json::escape_into(&mut body, message);
        body.push_str(",\"code\":");
        fennec_core::json::escape_into(&mut body, code);
        body.push('}');
        Response::json(status, body)
    }

    /// A refusal to come back from in `secs` seconds: `Retry-After`, and
    /// `{"error", "retry_after"}` with the same seconds, as a quota's 429
    /// says it ([`crate::quota::refusal`]). The body too, since that is
    /// what a replica's sync reads -- a header would take a parameter more
    /// through the C ABI and every binding, and a page on another origin
    /// reads one only where CORS exposes it -- and without it a write sent
    /// during a move went again after the sync's own 250 ms, doubling,
    /// where the node had said a second.
    pub fn retry_after(status: u16, message: &str, secs: u64) -> Response {
        let mut body = String::from("{\"error\":");
        fennec_core::json::escape_into(&mut body, message);
        body.push_str(",\"retry_after\":");
        body.push_str(&secs.to_string());
        body.push('}');
        Response::json(status, body).header("Retry-After", &secs.to_string())
    }

    /// A refusal to come back from in `wait_ms` milliseconds: `Retry-After`
    /// in whole seconds, rounded up, as HTTP has it, and the body's
    /// `retry_after` beside `retry_after_ms`, the wait itself, as a quota's
    /// 429 and `--request-rate`'s say it. A bucket of 400 runs a second
    /// told a caller 486 ms in its words and a second in its fields, and
    /// every client, which reads `retry_after_ms` first, waited the second.
    pub fn retry_after_ms(status: u16, message: &str, wait_ms: u64) -> Response {
        let secs = wait_ms.div_ceil(1000).max(1);
        let mut body = String::from("{\"error\":");
        fennec_core::json::escape_into(&mut body, message);
        body.push_str(&format!(
            ",\"retry_after\":{secs},\"retry_after_ms\":{wait_ms}}}"
        ));
        Response::json(status, body).header("Retry-After", &secs.to_string())
    }

    pub fn empty(status: u16) -> Response {
        Response {
            status,
            body: Vec::new(),
            content_type: "application/json; charset=utf-8",
            extra: Vec::new(),
            seq: None,
            history: None,
            version: None,
            no_transform: false,
            vary_encoding: false,
        }
    }

    /// With `X-Fennecdb-Version: <version>`.
    pub fn versioned(mut self, version: &'static str) -> Response {
        self.version = Some(version);
        self
    }

    pub fn header(mut self, name: &str, value: &str) -> Response {
        self.extra.push((name.to_string(), value.to_string()));
        self
    }

    /// The head and the body in one `writev`. Written apart on a socket
    /// that sends at once (`TCP_NODELAY`), the head went in a packet of its
    /// own and each answer cost two sends, which took the time of all the
    /// rest of a row by id; and `format!` built the head for another eighth.
    #[inline]
    pub fn write(
        &self,
        out: &mut impl Write,
        keep_alive: bool,
        head_only: bool,
    ) -> std::io::Result<()> {
        self.write_body(out, keep_alive, head_only, &self.body)
    }

    /// [`Response::write`] with `body` in place of the answer's own: bytes
    /// the server keeps -- a studio file's (`studio::Answer`) -- written
    /// from where they are kept, never copied into the answer. A copy of a
    /// file a request was a large allocation, which musl's malloc maps and
    /// unmaps (docs/design/http.md#the-studios-files-as-gzip).
    pub fn write_body(
        &self,
        out: &mut impl Write,
        keep_alive: bool,
        head_only: bool,
        body: &[u8],
    ) -> std::io::Result<()> {
        // Room for the id a client may send: past 160 bytes, a head with
        // one made here was a second allocation an answer.
        let mut head = String::with_capacity(256);
        head.push_str("HTTP/1.1 ");
        push_number(&mut head, self.status as u64);
        head.push(' ');
        head.push_str(reason(self.status));
        head.push_str("\r\nContent-Type: ");
        head.push_str(self.content_type);
        head.push_str("\r\nContent-Length: ");
        push_number(&mut head, body.len() as u64);
        head.push_str("\r\nConnection: ");
        head.push_str(if keep_alive { "keep-alive" } else { "close" });
        head.push_str("\r\n");
        for (k, v) in &self.extra {
            head.push_str(k);
            head.push_str(": ");
            head.push_str(v);
            head.push_str("\r\n");
        }
        if let Some(v) = self.version {
            head.push_str("X-Fennecdb-Version: ");
            head.push_str(v);
            head.push_str("\r\n");
        }
        if let Some(seq) = self.seq {
            head.push_str("Fennec-Seq: ");
            push_number(&mut head, seq);
            head.push_str("\r\n");
        }
        if let Some(history) = self.history {
            head.push_str("Fennec-History: ");
            push_history(&mut head, history);
            head.push_str("\r\n");
        }
        if self.no_transform {
            head.push_str("Cache-Control: no-transform\r\n");
        }
        if self.vary_encoding {
            head.push_str("Vary: Accept-Encoding\r\n");
        }
        crate::request_id::with(|id| {
            if !id.is_empty() {
                head.push_str("X-Request-Id: ");
                head.push_str(id);
                head.push_str("\r\n");
            }
        });
        crate::audit::push_verified(&mut head);
        head.push_str("\r\n");
        let body: &[u8] = if head_only { &[] } else { body };
        write_parts(out, head.as_bytes(), body)
    }
}

/// `head` and `body` in one `writev`, as many as it takes, and flushed: the
/// two written apart on a socket that sends at once (`TCP_NODELAY`) went in
/// two packets, a send more an answer -- a node's, and a router's of a
/// node's answer.
pub fn write_parts(out: &mut impl Write, head: &[u8], body: &[u8]) -> std::io::Result<()> {
    let mut parts = [IoSlice::new(head), IoSlice::new(body)];
    let mut parts = &mut parts[..];
    while !parts.is_empty() {
        match out.write_vectored(parts) {
            Ok(0) => return Err(std::io::ErrorKind::WriteZero.into()),
            Ok(n) => IoSlice::advance_slices(&mut parts, n),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    out.flush()
}

/// A history as `Fennec-History` names it
/// ([`fennec_core::history::History`]): its id -- never the root's 0, the
/// history of a database that never had a replica, which every such
/// database shares and so names nothing -- and its term, the histories its
/// lineage holds, one more at each promotion: of two positions a client
/// was given, the one of the higher term is the later. A `NonZeroU64`, so
/// an `Option` of it costs a [`Response`] 16 bytes, not 24 -- past 128 a
/// `Result` carrying one is too large to return by value cheaply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fork {
    pub term: u32,
    pub id: std::num::NonZeroU64,
}

/// A history as `Fennec-History` writes it: `<term>-<id, 16 hex digits>`.
pub fn push_history(out: &mut String, f: Fork) {
    push_number(out, f.term as u64);
    out.push('-');
    let id = f.id.get();
    for shift in (0..64).step_by(4).rev() {
        out.push(char::from(b"0123456789abcdef"[(id >> shift) as usize & 15]));
    }
}

/// The history a `Fennec-History` names.
pub fn parse_history(text: &str) -> Option<Fork> {
    let (term, id) = text.trim().split_once('-')?;
    Some(Fork {
        term: term.parse().ok()?,
        id: std::num::NonZeroU64::new(u64::from_str_radix(id, 16).ok()?)?,
    })
}

/// The history `db` is at, as `Fennec-History` names it: none for the root.
pub fn history_of(db: &fennec_core::engine::Database) -> Option<Fork> {
    let h = db.history();
    let id = std::num::NonZeroU64::new(h.current())?;
    Some(Fork {
        term: h.lineage.len() as u32,
        id,
    })
}

/// `n` in decimal, onto `out`.
/// `n` in decimal onto `out`, with no formatting machinery.
pub fn push_number(out: &mut String, mut n: u64) {
    let mut digits = [0u8; 20];
    let mut at = digits.len();
    loop {
        // A `u64` has 20 digits at most: `at` stays in `digits`, and a
        // digit plus `b'0'` is at most `b'9'`.
        #[allow(clippy::arithmetic_side_effects)]
        {
            at -= 1;
            digits[at] = b'0' + (n % 10) as u8;
        }
        n /= 10;
        if n == 0 {
            break;
        }
    }
    // Digits alone: ASCII.
    out.push_str(std::str::from_utf8(&digits[at..]).unwrap_or_default());
}

pub fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        304 => "Not Modified",
        308 => "Permanent Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        403 => "Forbidden",
        405 => "Method Not Allowed",
        409 => "Conflict",
        411 => "Length Required",
        413 => "Payload Too Large",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        503 => "Service Unavailable",
        505 => "HTTP Version Not Supported",
        _ => "",
    }
}

// The tests count their inputs freely: no bytes of theirs come from outside.
#[cfg(test)]
#[allow(clippy::arithmetic_side_effects)]
mod tests {
    use super::*;
    use std::io::{BufReader, Read};

    #[test]
    fn a_history_reads_back_as_it_was_written() {
        let f = Fork {
            term: 3,
            id: std::num::NonZeroU64::new(0x00ab_0000_0000_00cd).unwrap(),
        };
        let mut out = String::new();
        push_history(&mut out, f);
        assert_eq!(out, "3-00ab0000000000cd");
        assert_eq!(parse_history(&out), Some(f));
        assert_eq!(parse_history(" 3-ab0000000000cd "), Some(f));
        // The root names nothing, and a text that is not one is no history.
        for bad in ["3-0000000000000000", "3", "x-ab", "3-xyz", ""] {
            assert_eq!(parse_history(bad), None, "{bad}");
        }
    }

    #[test]
    fn decodes_percent_and_plus() {
        assert_eq!(percent_decode("a%20b"), "a b");
        assert_eq!(percent_decode("a+b"), "a b");
        assert_eq!(percent_decode("%C3%BCst"), "\u{fc}st");
        // An invalid sequence stays as is.
        assert_eq!(percent_decode("%zz"), "%zz");
        assert_eq!(percent_decode("100%"), "100%");
    }

    #[test]
    fn query_keeps_repeats_and_order() {
        let q = parse_query("year=gte.2020&year=lt.2030&count");
        assert_eq!(
            q,
            vec![
                ("year".to_string(), "gte.2020".to_string()),
                ("year".to_string(), "lt.2030".to_string()),
                ("count".to_string(), String::new()),
            ]
        );
    }

    /// A reader handing out one byte a read: every size line, chunk, CRLF
    /// and trailer of a body split across reads.
    struct Trickle<'a>(&'a [u8]);

    impl Read for Trickle<'_> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            match (self.0.split_first(), buf.first_mut()) {
                (Some((&b, rest)), Some(slot)) => {
                    *slot = b;
                    self.0 = rest;
                    Ok(1)
                }
                _ => Ok(0),
            }
        }
    }

    /// What one request read of `bytes` is, and every request after it
    /// until the bytes end or one is refused -- read whole and a byte a
    /// read, which must read alike.
    fn read_all(bytes: &[u8], max_body: usize) -> Result<Vec<Request>, (u16, String)> {
        fn each<R: BufRead>(mut r: R, max_body: usize) -> Result<Vec<Request>, (u16, String)> {
            let mut all = Vec::new();
            loop {
                match read_request(&mut r, max_body) {
                    Ok(Some(req)) => all.push(req),
                    Ok(None) => return Ok(all),
                    Err(BadRequest(status, why)) => return Err((status, why)),
                }
            }
        }
        let whole = each(bytes, max_body);
        let trickled = each(BufReader::new(Trickle(bytes)), max_body);
        match (&whole, &trickled) {
            (Ok(a), Ok(b)) => {
                assert_eq!(a.len(), b.len());
                for (a, b) in a.iter().zip(b) {
                    assert_eq!(
                        (&a.target, &a.headers, &a.body),
                        (&b.target, &b.headers, &b.body)
                    );
                }
            }
            (Err(a), Err(b)) => assert_eq!(a.0, b.0, "{} / {}", a.1, b.1),
            _ => panic!(
                "read whole, {:?}; a byte a read, {:?}",
                whole.as_ref().err(),
                trickled.as_ref().err()
            ),
        }
        whole
    }

    /// `body` in chunks of `size`, then its last chunk and the empty line.
    fn chunked(body: &[u8], size: usize) -> Vec<u8> {
        let mut out = Vec::new();
        for c in body.chunks(size) {
            out.extend_from_slice(format!("{:x}\r\n", c.len()).as_bytes());
            out.extend_from_slice(c);
            out.extend_from_slice(b"\r\n");
        }
        out.extend_from_slice(b"0\r\n\r\n");
        out
    }

    const CHUNKED: &str = "POST /query HTTP/1.1\r\nHost: t\r\nTransfer-Encoding: chunked\r\n\r\n";
    const NEXT: &[u8] = b"GET /next HTTP/1.1\r\nHost: t\r\n\r\n";

    /// A chunked request read whole: its body, its headers but the coding.
    fn one_chunked(body: &[u8], max_body: usize) -> Result<Request, (u16, String)> {
        let mut bytes = CHUNKED.as_bytes().to_vec();
        bytes.extend_from_slice(body);
        read_all(&bytes, max_body).map(|mut all| all.remove(0))
    }

    #[test]
    fn a_chunked_body_reads_as_its_length_would_and_the_next_request_after_it() {
        let data: Vec<u8> = (0..100_000u32).map(|i| (i * 7 % 251) as u8).collect();
        for len in [0, 1, 7, 8191, 8192, 8193, 100_000] {
            for size in [1, 3, 4096, 65_536] {
                if size == 1 && len > 10_000 {
                    continue;
                }
                let body = &data[..len];
                let mut bytes = CHUNKED.as_bytes().to_vec();
                bytes.extend_from_slice(&chunked(body, size));
                bytes.extend_from_slice(NEXT);
                let all = read_all(&bytes, 1 << 20).unwrap();
                assert_eq!(all.len(), 2, "{len} in chunks of {size}");
                assert_eq!(all[0].body, body, "{len} in chunks of {size}");
                assert!(all[0].keep_alive);
                assert_eq!(all[1].path, "/next");
                assert!(all[1].body.is_empty());

                let mut plain =
                    format!("POST /query HTTP/1.1\r\nHost: t\r\nContent-Length: {len}\r\n\r\n")
                        .into_bytes();
                plain.extend_from_slice(body);
                assert_eq!(read_all(&plain, 1 << 20).unwrap()[0].body, all[0].body);
            }
        }
    }

    #[test]
    fn extensions_and_trailers_are_read_past_and_dropped() {
        let mut bytes = CHUNKED.as_bytes().to_vec();
        bytes.extend_from_slice(
            b"5;name=value;q=\"a b\"\r\nhello\r\n1 \t; x\r\n!\r\n\
              0000000000000000;last\r\nChecksum: abc\r\nAuthorization: Bearer late\r\n\r\n",
        );
        bytes.extend_from_slice(NEXT);
        let all = read_all(&bytes, 1 << 20).unwrap();
        assert_eq!(all[0].body, b"hello!");
        assert_eq!(
            all[0].header("authorization"),
            None,
            "a trailer is no header"
        );
        assert_eq!(all[0].header("checksum"), None);
        assert_eq!(all[1].path, "/next");
    }

    #[test]
    fn a_chunk_past_the_ceiling_is_refused_before_it_is_allocated() {
        // The largest size there is, and no byte of it sent: allocated, it
        // aborts the process; read for, it is the body ending early (400).
        let r = one_chunked(b"ffffffffffffffff\r\n", 64 << 20);
        assert_eq!(r.err().unwrap().0, 413);
        // Chunks within the ceiling one by one, past it together.
        let r = one_chunked(b"5\r\nhello\r\n6\r\nworld!\r\n0\r\n\r\n", 10);
        assert_eq!(r.err().unwrap().0, 413);
        // At it, read whole, and the buffer never grown past it.
        let r = one_chunked(b"5\r\nhello\r\n5\r\nworld\r\n0\r\n\r\n", 10).unwrap();
        assert_eq!(r.body, b"helloworld");
        let body = vec![b'x'; 90];
        let r = one_chunked(&chunked(&body, 30), 100).unwrap();
        assert_eq!(r.body, body);
        assert!(r.body.capacity() <= 100, "{}", r.body.capacity());
    }

    #[test]
    fn a_declared_chunk_grows_the_body_only_as_its_bytes_come() {
        // The review's request: a gibibyte declared under a ceiling of one,
        // ten bytes of it sent, then the end. Zeroed whole as declared, the
        // buffer was the gibibyte; grown as the bytes come, it is a step.
        let mut body = Vec::new();
        let r = read_chunked(&mut &b"3fffffff\r\n0123456789"[..], 1 << 30, &mut body);
        assert_eq!(r.err().map(|e| e.0), Some(400));
        assert!(body.capacity() <= BODY_STEP, "{}", body.capacity());
        // Bytes that come grow it, twice them and a step at most.
        let sent = 3 * BODY_STEP + 5;
        let mut bytes = b"3fffffff\r\n".to_vec();
        bytes.resize(bytes.len() + sent, b'x');
        let mut body = Vec::new();
        let r = read_chunked(&mut &bytes[..], 1 << 30, &mut body);
        assert_eq!(r.err().map(|e| e.0), Some(400));
        assert!(
            body.capacity() <= 2 * sent + BODY_STEP,
            "{}",
            body.capacity()
        );
        // A chunk of several steps reads whole, a byte a read too.
        let data: Vec<u8> = (0..sent as u32).map(|i| (i * 7 % 251) as u8).collect();
        assert_eq!(
            one_chunked(&chunked(&data, sent), 1 << 20).unwrap().body,
            data
        );
    }

    #[test]
    fn a_header_disguised_past_sp_and_htab_is_refused() {
        // `str::trim` read every value here as the one it hides, and every
        // name here was kept as a header of no meaning: a framing a server
        // in front reads otherwise. Each request is refused before its body.
        let hello = "\r\n\r\n5\r\nhello\r\n0\r\n\r\n";
        let cases: &[(&str, u16)] = &[
            ("Transfer-Encoding: \x0bchunked", 400),
            ("Transfer-Encoding: chunked\x0c", 400),
            ("Transfer-Encoding: chunked\x00", 400),
            ("Transfer-Encoding: chunked\u{a0}", 501),
            ("Transfer-Encoding: \u{85}chunked", 501),
            ("Transfer-Encoding: chunked,\u{3000}", 400),
            ("Transfer-Encoding\x0b: chunked", 400),
            ("Transfer\x00-Encoding: chunked", 400),
            ("Content-Length: \x0b5", 400),
            ("Content-Length: 5\u{a0}", 400),
            ("Content-Length\x0c: 5", 400),
            ("X: a\x01b", 400),
            ("X: a\x7f", 400),
            ("X(: a", 400),
            ("X\u{e9}: a", 400),
        ];
        for (header, status) in cases {
            let bytes = format!("POST / HTTP/1.1\r\nHost: t\r\n{header}{hello}");
            let first = read_request(&mut bytes.as_bytes(), 1 << 20);
            assert_eq!(first.err().map(|e| e.0), Some(*status), "{header:?}");
        }
        // SP and HTAB are trimmed and kept inside a value; obs-text is a
        // value's to hold.
        let r = read_all(
            format!(
                "POST / HTTP/1.1\r\nHost: t\r\nX: \t a \t b\t \r\nY: caf\u{e9}\r\n\
                 Transfer-Encoding: \t chunked \t{hello}"
            )
            .as_bytes(),
            1 << 20,
        )
        .unwrap();
        assert_eq!(r[0].header("x"), Some("a \t b"));
        assert_eq!(r[0].header("y"), Some("caf\u{e9}"));
        assert_eq!(r[0].body, b"hello");
    }

    #[test]
    fn framings_another_server_would_read_otherwise_are_refused() {
        let hello = "\r\n\r\n5\r\nhello\r\n0\r\n\r\n";
        let cases: &[(&str, u16)] = &[
            (
                "POST / HTTP/1.1\r\nContent-Length: 5\r\nTransfer-Encoding: chunked",
                400,
            ),
            (
                "POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\nContent-Length: 5",
                400,
            ),
            ("POST / HTTP/1.1\r\nTransfer-Encoding: gzip, chunked", 501),
            (
                "POST / HTTP/1.1\r\nTransfer-Encoding: gzip\r\nTransfer-Encoding: chunked",
                501,
            ),
            ("POST / HTTP/1.1\r\nTransfer-Encoding: chunked, gzip", 400),
            (
                "POST / HTTP/1.1\r\nTransfer-Encoding: chunked, chunked",
                400,
            ),
            (
                "POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\nTransfer-Encoding: chunked",
                400,
            ),
            ("POST / HTTP/1.1\r\nTransfer-Encoding: gzip", 501),
            ("POST / HTTP/1.1\r\nTransfer-Encoding: identity", 501),
            ("POST / HTTP/1.1\r\nTransfer-Encoding: chunked;q=1", 501),
            ("POST / HTTP/1.1\r\nTransfer-Encoding: ", 400),
            ("POST / HTTP/1.0\r\nTransfer-Encoding: chunked", 400),
            // A coding a server in front could miss: a bare LF or CR, a
            // folded line, whitespace before the colon.
            ("POST / HTTP/1.1\nTransfer-Encoding: chunked", 400),
            ("POST / HTTP/1.1\r\nX: a\nTransfer-Encoding: chunked", 400),
            ("POST / HTTP/1.1\r\nX: a\rTransfer-Encoding: chunked", 400),
            (
                "POST / HTTP/1.1\r\nX: a\r\n Transfer-Encoding: chunked",
                400,
            ),
            (
                "POST / HTTP/1.1\r\nX: a\r\n\tTransfer-Encoding: chunked",
                400,
            ),
            ("POST / HTTP/1.1\r\nTransfer-Encoding : chunked", 400),
            // A length another server measures otherwise.
            ("POST / HTTP/1.1\r\nContent-Length: +5", 400),
            (
                "POST / HTTP/1.1\r\nContent-Length: 5\r\nContent-Length: 6",
                400,
            ),
            ("POST / HTTP/1.1\r\nContent-Length: 5, 5", 400),
        ];
        for (head, status) in cases {
            // Each with its `Host`, refused for its framing alone.
            let head = head.replacen("HTTP/1.1\r\n", "HTTP/1.1\r\nHost: t\r\n", 1);
            let r = read_all(format!("{head}{hello}").as_bytes(), 1 << 20);
            assert_eq!(r.err().map(|e| e.0), Some(*status), "{head:?}");
        }
        // The end of the head in a bare LF, after a line that ended right.
        let r = read_all(b"GET / HTTP/1.1\r\nHost: t\r\n\n", 1 << 20);
        assert_eq!(r.err().map(|e| e.0), Some(400));
        // One length said twice alike is one length.
        let r = read_all(
            b"POST / HTTP/1.1\r\nHost: t\r\nContent-Length: 5\r\nContent-Length: 5\r\n\r\nhello",
            1 << 20,
        );
        assert_eq!(r.unwrap()[0].body, b"hello");
        // Empty elements of the list are passed over.
        let r = read_all(
            format!("POST / HTTP/1.1\r\nHost: t\r\nTransfer-Encoding: , chunked{hello}").as_bytes(),
            1 << 20,
        );
        assert_eq!(r.unwrap()[0].body, b"hello");
    }

    #[test]
    fn a_malformed_chunked_body_is_refused() {
        let long_ext = format!("5;{}\r\nhello\r\n0\r\n\r\n", "e".repeat(MAX_CHUNK_LINE));
        let extensions = "1;".to_string() + &"e".repeat(1000) + "\r\nx\r\n";
        let extensions = extensions.repeat(70) + "0\r\n\r\n";
        let trailers =
            "0\r\n".to_string() + &format!("A: {}\r\n", "v".repeat(1000)).repeat(70) + "\r\n";
        let cases: &[(&str, u16)] = &[
            ("5\nhello\r\n0\r\n\r\n", 400),
            ("5\r\nhello\n0\r\n\r\n", 400),
            ("5\r\nhelloX\r\n0\r\n\r\n", 400),
            ("5\r\nhello\r\n0\r\n\n", 400),
            ("5\r;x\r\nhello\r\n0\r\n\r\n", 400),
            ("x\r\n", 400),
            ("\r\n", 400),
            ("-1\r\n", 400),
            ("0x5\r\nhello\r\n0\r\n\r\n", 400),
            ("5 \r\nhello\r\n0\r\n\r\n", 400),
            (" 5\r\nhello\r\n0\r\n\r\n", 400),
            ("5;a\x01\r\nhello\r\n0\r\n\r\n", 400),
            // Seventeen digits; sixteen are a size.
            ("00000000000000005\r\nhello\r\n0\r\n\r\n", 400),
            (&long_ext, 400),
            // Ended early: in a chunk, before the last, in the trailers.
            ("5\r\nhel", 400),
            ("5\r\nhello\r\n", 400),
            ("0\r\n", 400),
            ("0\r\nA: 1\r\n folded\r\n\r\n", 400),
            ("0\r\nno colon\r\n\r\n", 400),
            ("0\r\nA : 1\r\n\r\n", 400),
            ("0\r\nA: 1\n\r\n", 400),
            (&extensions, 431),
            (&trailers, 431),
        ];
        for (body, status) in cases {
            let r = one_chunked(body.as_bytes(), 1 << 20);
            assert_eq!(r.err().map(|e| e.0), Some(*status), "{body:?}");
        }
        let r = one_chunked(b"0000000000000005\r\nhello\r\n0\r\n\r\n", 1 << 20);
        assert_eq!(r.unwrap().body, b"hello");
    }

    /// The status of the first request `bytes` hold, or the request.
    fn first(bytes: &[u8]) -> Result<Request, u16> {
        read_all(bytes, 1 << 20)
            .map(|mut all| all.remove(0))
            .map_err(|e| e.0)
    }

    #[test]
    fn a_request_line_is_three_parts_between_single_spaces() {
        for (line, status) in [
            // A fourth word, runs of spaces, a space before or after.
            ("GET / HTTP/1.1 x", 400),
            ("GET /a b HTTP/1.1", 400),
            ("GET  / HTTP/1.1", 400),
            ("GET /  HTTP/1.1", 400),
            (" GET / HTTP/1.1", 400),
            ("GET / HTTP/1.1 ", 400),
            ("GET  HTTP/1.1", 400),
            (" / HTTP/1.1", 400),
            // Whitespace but SP, and every control: `split_whitespace`'s
            // separators, which a server in front reads as the target's.
            ("GET\t/ HTTP/1.1", 400),
            ("GET /\tHTTP/1.1", 400),
            ("GET / \x0bHTTP/1.1", 400),
            ("GET /\x0c HTTP/1.1", 400),
            ("GET /\x00 HTTP/1.1", 400),
            ("GET /\x7f HTTP/1.1", 400),
            ("GET\u{a0}/ HTTP/1.1", 400),
            ("GET /\u{a0}HTTP/1.1", 400),
            ("GET /\u{85}HTTP/1.1", 400),
            // A version: HTTP/1.1 or HTTP/1.0 as written, any other HTTP's
            // 505.
            ("GET / HTTP/9.9", 505),
            ("GET / HTTP/2.0", 505),
            ("PRI * HTTP/2.0", 505),
            ("GET / HTTP/1.2", 505),
            ("GET / http/1.1", 400),
            ("GET / Http/1.1", 400),
            ("GET / HTTP/1.1x", 400),
            ("GET / HTTP/1", 400),
            ("GET / HTTP/11.1", 400),
            ("GET /", 400),
            ("GET", 400),
            ("", 400),
            ("FOO / HTTP/1.1", 501),
        ] {
            let r = first(format!("{line}\r\nHost: t\r\n\r\n").as_bytes());
            assert_eq!(r.err(), Some(status), "{line:?}");
        }
        // Both versions; HTTP/1.0 keeps no connection unless asked, and
        // names no `Host` if it likes.
        let r = read_all(
            b"GET /a HTTP/1.1\r\nHost: t\r\n\r\nGET /b HTTP/1.0\r\n\r\n",
            1 << 20,
        )
        .unwrap();
        assert_eq!((r[0].path.as_str(), r[0].keep_alive), ("/a", true));
        assert_eq!((r[1].path.as_str(), r[1].keep_alive), ("/b", false));
        // A target past ASCII is the target's, as curl sends a path it was
        // given in UTF-8.
        let r = first("GET /caf\u{e9} HTTP/1.1\r\nHost: t\r\n\r\n".as_bytes());
        assert_eq!(r.unwrap().path, "/caf\u{e9}");
    }

    #[test]
    fn a_request_names_one_valid_host_and_one_authorization() {
        for (head, status) in [
            // HTTP/1.1 names one.
            ("GET / HTTP/1.1\r\n", 400),
            ("GET / HTTP/1.1\r\nX-Forwarded-Host: a\r\n", 400),
            // Twice, alike or not, in either version.
            ("GET / HTTP/1.1\r\nHost: a\r\nHost: a\r\n", 400),
            ("GET / HTTP/1.1\r\nHost: a\r\nhost: b\r\n", 400),
            ("GET / HTTP/1.0\r\nHost: a\r\nHOST: b\r\n", 400),
            // What no authority holds, in either version.
            ("GET / HTTP/1.1\r\nHost: \r\n", 400),
            ("GET / HTTP/1.1\r\nHost: a b\r\n", 400),
            ("GET / HTTP/1.1\r\nHost: a\tb\r\n", 400),
            ("GET / HTTP/1.1\r\nHost: a, b\r\n", 400),
            ("GET / HTTP/1.1\r\nHost: a,b\r\n", 400),
            ("GET / HTTP/1.1\r\nHost: user@a\r\n", 400),
            ("GET / HTTP/1.1\r\nHost: a/b\r\n", 400),
            ("GET / HTTP/1.1\r\nHost: a?b\r\n", 400),
            ("GET / HTTP/1.1\r\nHost: caf\u{e9}.example\r\n", 400),
            ("GET / HTTP/1.1\r\nHost: a\u{a0}\r\n", 400),
            ("GET / HTTP/1.0\r\nHost: a b\r\n", 400),
            // One credential.
            (
                "GET / HTTP/1.1\r\nHost: t\r\nAuthorization: Bearer a\r\nauthorization: Bearer a\r\n",
                400,
            ),
            (
                "GET / HTTP/1.0\r\nAuthorization: Bearer a\r\nAuthorization: Bearer b\r\n",
                400,
            ),
        ] {
            let r = first(format!("{head}\r\n").as_bytes());
            assert_eq!(r.err(), Some(status), "{head:?}");
        }
        // A name, an address, a port, a zone, the root's dot, a name past
        // ASCII as IDNA writes it.
        for host in [
            "localhost",
            "app.localhost:8080",
            "127.0.0.1:80",
            "[::1]:8080",
            "[fe80::1%25en0]",
            "db.example.com.",
            "xn--caf-dma.example",
        ] {
            let r = first(format!("GET / HTTP/1.1\r\nHost: {host}\r\n\r\n").as_bytes());
            assert_eq!(r.unwrap().header("host"), Some(host));
        }
        // HTTP/1.0 may name none, and a credential once is one.
        let r = first(b"GET / HTTP/1.0\r\nAuthorization: Bearer a\r\n\r\n").unwrap();
        assert_eq!(r.header("authorization"), Some("Bearer a"));
    }

    #[test]
    fn close_in_any_connection_field_ends_the_connection() {
        for (fields, version, kept) in [
            ("Connection: keep-alive, close\r\n", "HTTP/1.1", false),
            ("Connection: close, TE\r\n", "HTTP/1.1", false),
            ("Connection: TE,close\r\n", "HTTP/1.1", false),
            ("Connection: Close\r\n", "HTTP/1.1", false),
            (
                "Connection: keep-alive\r\nConnection: close\r\n",
                "HTTP/1.1",
                false,
            ),
            (
                "Connection: close\r\nConnection: keep-alive\r\n",
                "HTTP/1.1",
                false,
            ),
            ("Connection: keep-alive, close\r\n", "HTTP/1.0", false),
            // Neither, or a token only like one: the version's default.
            ("Connection: TE\r\n", "HTTP/1.1", true),
            ("Connection: closed\r\n", "HTTP/1.1", true),
            ("Connection: ,\r\n", "HTTP/1.1", true),
            ("", "HTTP/1.1", true),
            ("", "HTTP/1.0", false),
            ("Connection: TE\r\n", "HTTP/1.0", false),
            // `keep-alive` anywhere keeps an HTTP/1.0 connection.
            ("Connection: keep-alive\r\n", "HTTP/1.0", true),
            ("Connection: TE, Keep-Alive\r\n", "HTTP/1.0", true),
            (
                "Connection: TE\r\nConnection: keep-alive\r\n",
                "HTTP/1.0",
                true,
            ),
        ] {
            let r = first(format!("GET / {version}\r\nHost: t\r\n{fields}\r\n").as_bytes());
            assert_eq!(r.unwrap().keep_alive, kept, "{version} {fields:?}");
        }
    }

    #[test]
    fn a_path_holding_an_encoded_slash_is_refused() {
        for target in [
            "/t/acme%2Fnotes",
            "/a%2fb",
            "/%2F",
            "/t/acme/%2F_replication",
            "/_admin%2Ftenants%2Fx?y=1",
        ] {
            let r = first(format!("GET {target} HTTP/1.1\r\nHost: t\r\n\r\n").as_bytes());
            assert_eq!(r.err(), Some(400), "{target}");
        }
        // Every other byte decodes as before: `/%5Fadmin` is `/_admin` to
        // every route, and a query's value may hold a slash.
        let r = first(b"GET /%5Fadmin/tenants?x=a%2Fb&y=%2f HTTP/1.1\r\nHost: t\r\n\r\n").unwrap();
        assert_eq!(r.path, "/_admin/tenants");
        assert_eq!(r.first_segment(), Some("_admin"));
        assert_eq!(
            r.query,
            [("x".into(), "a/b".into()), ("y".into(), "/".into())]
        );
        // `%2` with nothing after, `%2G`, `%%2F`: no slash decoded.
        for (target, path) in [("/a%2", "/a%2"), ("/a%2G", "/a%2G"), ("/a+b%20c", "/a b c")] {
            let r = first(format!("GET {target} HTTP/1.1\r\nHost: t\r\n\r\n").as_bytes());
            assert_eq!(r.unwrap().path, path, "{target}");
        }
        assert_eq!(percent_decode("a%2Fb"), "a/b");
    }

    #[test]
    fn a_head_of_the_ceiling_is_read_and_a_byte_past_it_is_431() {
        let start = "GET / HTTP/1.1\r\nHost: t\r\nX: ";
        // The head whole, its last empty line too, at `MAX_HEADER_BYTES`
        // plus `past`.
        let head = |past: usize| {
            let pad = MAX_HEADER_BYTES + past - start.len() - "\r\n\r\n".len();
            format!("{start}{}\r\n\r\n", "v".repeat(pad))
        };
        let at = head(0);
        assert_eq!(at.len(), MAX_HEADER_BYTES);
        let x = first(at.as_bytes()).unwrap().header("x").map(str::len);
        assert_eq!(x, Some(MAX_HEADER_BYTES - start.len() - 4));
        assert_eq!(first(head(1).as_bytes()).err(), Some(431));
        // The ceiling met by a line before the last, and one line past it.
        let many = format!(
            "GET / HTTP/1.1\r\nHost: t\r\n{}\r\n",
            "X: 1234567\r\n".repeat(6000)
        );
        assert_eq!(first(many.as_bytes()).err(), Some(431));
        let long = format!("{start}{}\r\n\r\n", "v".repeat(MAX_HEADER_BYTES));
        assert_eq!(first(long.as_bytes()).err(), Some(431));
    }
}
