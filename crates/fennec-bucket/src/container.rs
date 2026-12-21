//! Credentials from the container a process runs in: ECS's and Fargate's
//! endpoint (docs/design/crates.md#the-bucket-client). Where no key pair is
//! in the environment and `AWS_CONTAINER_CREDENTIALS_RELATIVE_URI` names a
//! path on the container agent (`http://169.254.170.2`), or
//! `AWS_CONTAINER_CREDENTIALS_FULL_URI` a URL -- sent as its
//! `Authorization` what `AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE`'s file
//! holds where that is set, read again at every fetch (EKS Pod Identity's
//! token, which the kubelet rotates in place), else
//! `AWS_CONTAINER_AUTHORIZATION_TOKEN`, as the AWS SDKs take them -- a GET
//! there answers a key pair, a session token and when they expire, as JSON;
//! the bucket asks again five minutes before then ([`EARLY`]). EC2's IMDSv2
//! and STS's web identity are not read.
//!
//! - **Bounded.** A fetch is dialed within [`FETCH`] as a whole -- its
//!   lookup, every address and its handshake ([`wire::connect_within`]) --
//!   and answered within what is left of it, however the endpoint trickles
//!   its bytes; its
//!   answer is held to [`ANSWER_MOST`] bytes before a byte of it is read,
//!   by its length, or as its chunks come. It is never sent again inside a
//!   request: a request it fails is handed back at once, and the next one
//!   asks again no sooner than [`AGAIN`] on.
//! - **Plain HTTP only to the agent or this machine**, as the AWS SDKs
//!   allow it: `169.254.170.2`, `169.254.170.23`, `fd00:ec2::23` or a
//!   loopback address -- the name `localhost` dialed only at the loopback
//!   addresses its lookup gives; any other host only over `https://`.
//! - **Its JSON is a hostile peer's bytes**, read by [`parse`] (the
//!   `bucket_credentials` fuzz target): an object of members, a string for
//!   each field read, every other member's value passed over within
//!   [`NESTED_MOST`] levels, a field given twice refused, nothing after the
//!   object. Its arithmetic is checked.
//! - **No secret is shown or left behind.** The answer is read through a
//!   buffer wiped as it drops, into one made once to its bound and wiped
//!   after; a secret is decoded into a text made once to its raw length --
//!   never grown, so no copy is freed unwiped -- and handed to a `Secret`.
//!   A refusal names the field and what is wrong with it, never a byte of
//!   the answer; the endpoint is named by its host and port alone, its
//!   path (a task's id) and token never. A token file is read into a
//!   buffer made once to [`TOKEN_FILE_MOST`] and wiped after the request
//!   is sent; a refusal of it names the variable, never a byte of it.

#![deny(clippy::arithmetic_side_effects)]

use crate::answer::{self, MAX_HEAD};
use crate::wire::{self, Timed, Wire};
use crate::Credentials;
use fennec_http::crypto::{wipe, Secret};
use fennec_http::dial;
use std::fmt;
use std::io::{self, BufRead, Read, Write};
use std::time::{Duration, Instant};

/// The container agent's address on ECS and Fargate.
pub const AGENT: &str = "169.254.170.2";
/// The most a fetch takes: its dial, and its answer in what is left.
pub const FETCH: Duration = Duration::from_secs(5);
/// The most an answer's body may hold: ECS's is under two kilobytes.
pub const ANSWER_MOST: usize = 16 << 10;
/// Seconds before their expiry credentials are asked for again.
pub const EARLY: i64 = 300;
/// Seconds after a failed fetch before the next is made.
pub const AGAIN: i64 = 10;
/// The most levels a member's value passed over may nest.
pub const NESTED_MOST: usize = 32;
/// The longest path or token read from the environment.
const NAMED_MOST: usize = 4096;
/// The most a token file may hold: EKS Pod Identity's, a service account's
/// JWT, is about a kilobyte.
pub const TOKEN_FILE_MOST: usize = 16 << 10;
const TOKEN_FILE: &str = "AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE";

/// What a fetch answered: the key pair and its token, and when they expire
/// in seconds after 1970.
pub struct Fetched {
    pub creds: Credentials,
    pub expires: i64,
}

impl fmt::Debug for Fetched {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Fetched")
            .field("expires", &self.expires)
            .finish_non_exhaustive()
    }
}

/// What a fetch is sent as its `Authorization`.
enum Auth {
    None,
    /// `AWS_CONTAINER_AUTHORIZATION_TOKEN`, read once.
    Token(Secret),
    /// `AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE`: the file read at every
    /// fetch, its token rotated in place.
    File(std::path::PathBuf),
}

/// Where the container's credentials are asked for.
pub struct Endpoint {
    /// What is dialed: `host:port`, or `https://host:port`.
    dial: String,
    /// The `Host` a request names.
    host: String,
    path: String,
    auth: Auth,
    within: Duration,
    /// Plain HTTP to the name `localhost`: dialed only at the loopback
    /// addresses its lookup gives ([`wire::connect_within`]).
    localhost: bool,
}

impl fmt::Debug for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Endpoint({})", self.dial)
    }
}

fn graphic(s: &str) -> bool {
    !s.is_empty() && s.len() <= NAMED_MOST && s.bytes().all(|b| b.is_ascii_graphic())
}

/// Whether a token may go in a header: printable ASCII and spaces, no
/// line's end to start another field with.
fn fits_header(t: &[u8]) -> bool {
    t.iter().all(|b| (b' '..=b'~').contains(b))
}

/// The token a file holds, read into `buf` -- made once to its bound and
/// one more byte, never grown -- its ends' white space taken off (a line's
/// end a writer left): where in `buf` it lies.
fn read_token(path: &std::path::Path, buf: &mut [u8]) -> io::Result<std::ops::Range<usize>> {
    let refused = |why: &str| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{TOKEN_FILE}'s file {why}"),
        )
    };
    let mut f = std::fs::File::open(path)
        .map_err(|e| io::Error::new(e.kind(), format!("{TOKEN_FILE}'s file: {e}")))?;
    let mut n = 0usize;
    while let Some(rest) = buf.get_mut(n..).filter(|r| !r.is_empty()) {
        match f.read(rest) {
            Ok(0) => break,
            Ok(got) => {
                // `got <= rest.len()`, what is left of `buf` past `n`.
                #[allow(clippy::arithmetic_side_effects)]
                {
                    n += got;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => {
                return Err(io::Error::new(
                    e.kind(),
                    format!("{TOKEN_FILE}'s file: {e}"),
                ))
            }
        }
    }
    if n > TOKEN_FILE_MOST {
        return Err(refused(&format!("is past {TOKEN_FILE_MOST} bytes")));
    }
    let held = buf.get(..n).unwrap_or_default();
    let start = held
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .unwrap_or(n);
    let end = held
        .iter()
        .rposition(|b| !b.is_ascii_whitespace())
        .map_or(start, |i| i.saturating_add(1));
    let token = buf.get(start..end).unwrap_or_default();
    if token.is_empty() {
        return Err(refused("is empty"));
    }
    if !fits_header(token) {
        return Err(refused("holds a character no header may"));
    }
    Ok(start..end)
}

impl Endpoint {
    /// The endpoint the environment names, `var` reading it: `None` where
    /// neither variable is set (set and empty is unset).
    pub fn from_env(var: &dyn Fn(&str) -> Option<String>) -> Result<Option<Endpoint>, String> {
        let set = |n: &str| var(n).filter(|v| !v.is_empty());
        let (url, from) = match (
            set("AWS_CONTAINER_CREDENTIALS_RELATIVE_URI"),
            set("AWS_CONTAINER_CREDENTIALS_FULL_URI"),
        ) {
            (Some(rel), _) => {
                if !rel.starts_with('/') || !graphic(&rel) {
                    return Err(
                        "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI is no path (a `/` and printable \
                         characters)"
                            .into(),
                    );
                }
                (
                    format!("http://{AGENT}{rel}"),
                    "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI",
                )
            }
            (None, Some(full)) => (full, "AWS_CONTAINER_CREDENTIALS_FULL_URI"),
            (None, None) => return Ok(None),
        };
        // Never the URL in a refusal: its path names the task.
        let (dial, path) = dial::split_url(&url)
            .map_err(|_| format!("{from} is no http:// or https:// URL this build dials"))?;
        if !path.starts_with('/') || !graphic(&path) {
            return Err(format!(
                "{from} names no path (a `/` and printable characters)"
            ));
        }
        let (tls, authority) = dial::tls_of(&dial);
        let name = match authority.rsplit_once(':') {
            Some((h, _)) => h.trim_start_matches('[').trim_end_matches(']'),
            None => authority,
        };
        let agent = matches!(name, AGENT | "169.254.170.23")
            || name.eq_ignore_ascii_case("fd00:ec2::23")
            || name.eq_ignore_ascii_case("localhost")
            || name
                .parse::<std::net::IpAddr>()
                .is_ok_and(|a| a.is_loopback());
        if !tls && !agent {
            return Err(format!(
                "{from} is plain HTTP to {name}, neither this machine nor the container agent \
                 (169.254.170.2, 169.254.170.23, fd00:ec2::23): name an https:// URL"
            ));
        }
        // The file before the variable, as the AWS SDKs take them: EKS Pod
        // Identity names the file alone.
        let auth = match (set(TOKEN_FILE), set("AWS_CONTAINER_AUTHORIZATION_TOKEN")) {
            (Some(file), unused) => {
                // Wiped as it drops, as a token taken is.
                drop(unused.map(Secret::from));
                Auth::File(file.into())
            }
            (None, Some(t)) if t.len() > NAMED_MOST || !fits_header(t.as_bytes()) => {
                let mut t = t;
                fennec_http::crypto::wipe_text(&mut t);
                return Err(
                    "AWS_CONTAINER_AUTHORIZATION_TOKEN holds a character no header may".into(),
                );
            }
            (None, Some(t)) => Auth::Token(Secret::from(t)),
            (None, None) => Auth::None,
        };
        let localhost = !tls && name.eq_ignore_ascii_case("localhost");
        let host = match tls {
            true => authority.strip_suffix(":443"),
            false => authority.strip_suffix(":80"),
        }
        .unwrap_or(authority);
        Ok(Some(Endpoint {
            host: host.to_string(),
            dial,
            path,
            auth,
            within: FETCH,
            localhost,
        }))
    }

    /// A fetch bounded by `d` in place of [`FETCH`]: a test's.
    pub fn within(mut self, d: Duration) -> Endpoint {
        self.within = d;
        self
    }

    /// How a message names it: its host and port, never its path.
    pub fn named(&self) -> String {
        format!("the container's credentials at {}", self.dial)
    }

    fn failed(&self, e: &io::Error) -> io::Error {
        let words = match e.kind() {
            io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => {
                format!("no answer within {} ms", self.within.as_millis())
            }
            _ => e.to_string(),
        };
        io::Error::new(e.kind(), format!("{}: {words}", self.named()))
    }

    /// The credentials it answers now.
    pub fn fetch(&self) -> io::Result<Fetched> {
        self.fetch_from().map_err(|e| self.failed(&e))
    }

    fn fetch_from(&self) -> io::Result<Fetched> {
        let start = Instant::now();
        // Read before a byte is sent: a file that cannot be read asks
        // nothing. Wiped as it drops, the request sent or not.
        let mut file = WipedBuf(Vec::new());
        let auth: &[u8] = match &self.auth {
            Auth::None => &[],
            Auth::Token(t) => t.as_bytes(),
            Auth::File(path) => {
                file.0 = vec![0; TOKEN_FILE_MOST.saturating_add(1)];
                let at = read_token(path, &mut file.0)?;
                file.0.get(at).unwrap_or_default()
            }
        };
        // The dial in what is left, as a whole: given the bound afresh for
        // its lookup, each address and its handshake, a name of several
        // silent addresses held a fetch past it many times over (an
        // outside review, 20 December 2026).
        let s = wire::connect_within(
            &self.dial,
            self.within.saturating_sub(start.elapsed()),
            self.localhost,
        )?;
        let left = self.within.saturating_sub(start.elapsed());
        if left.is_zero() {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "dialed too late"));
        }
        let mut conn = Timed::new(s);
        conn.begin(left, 0);
        let mut head = Vec::with_capacity(
            128usize
                .saturating_add(self.path.len())
                .saturating_add(self.host.len())
                .saturating_add(auth.len()),
        );
        for part in [
            "GET ",
            &self.path,
            " HTTP/1.1\r\nhost: ",
            &self.host,
            "\r\naccept: application/json\r\nconnection: close\r\n",
        ] {
            head.extend_from_slice(part.as_bytes());
        }
        if !matches!(self.auth, Auth::None) {
            head.extend_from_slice(b"authorization: ");
            head.extend_from_slice(auth);
            head.extend_from_slice(b"\r\n");
        }
        head.extend_from_slice(b"\r\n");
        // Wiped once sent: it carries the token.
        wire::send(&mut conn, &mut head, &[])?;
        let mut r = Wiped::new(conn);
        let h = answer::read_head(&mut r)?;
        if h.status != 200 {
            // Its body is never read: it may say anything.
            return Err(io::Error::other(format!("answered {}", h.status)));
        }
        let framing = answer::framing(&h, false)?;
        let mut body = Bounded::new();
        answer::read_body(&mut r, framing, ANSWER_MOST as u64, &mut body)?;
        parse(&body.bytes).map_err(|why| io::Error::new(io::ErrorKind::InvalidData, why))
    }
}

/// A connection read through a buffer of its own, wiped as it drops: the
/// answer it held carries the secret.
struct Wiped<S: Wire> {
    conn: Timed<S>,
    buf: Vec<u8>,
    at: usize,
    end: usize,
}

impl<S: Wire> Wiped<S> {
    fn new(conn: Timed<S>) -> Wiped<S> {
        Wiped {
            conn,
            buf: vec![0; MAX_HEAD],
            at: 0,
            end: 0,
        }
    }
}

impl<S: Wire> Read for Wiped<S> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let got = self.fill_buf()?;
        let n = got.len().min(out.len());
        out[..n].copy_from_slice(&got[..n]);
        self.consume(n);
        Ok(n)
    }
}

impl<S: Wire> BufRead for Wiped<S> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if self.at >= self.end {
            self.end = self.conn.read(&mut self.buf)?;
            self.at = 0;
        }
        Ok(self.buf.get(self.at..self.end).unwrap_or_default())
    }

    fn consume(&mut self, n: usize) {
        self.at = self.at.saturating_add(n).min(self.end);
    }
}

impl<S: Wire> Drop for Wiped<S> {
    fn drop(&mut self) {
        wipe(&mut self.buf);
    }
}

/// An answer's body, held in one buffer made to [`ANSWER_MOST`] -- never
/// grown, so no copy of it is freed unwiped -- and wiped as it drops.
struct Bounded {
    bytes: Vec<u8>,
}

impl Bounded {
    fn new() -> Bounded {
        Bounded {
            bytes: Vec::with_capacity(ANSWER_MOST),
        }
    }
}

impl Write for Bounded {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        if b.len() > ANSWER_MOST.saturating_sub(self.bytes.len()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("an answer past {ANSWER_MOST} bytes"),
            ));
        }
        self.bytes.extend_from_slice(b);
        Ok(b.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for Bounded {
    fn drop(&mut self) {
        let cap = self.bytes.capacity();
        self.bytes.resize(cap, 0);
        wipe(&mut self.bytes);
    }
}

/// Bytes wiped as they drop: a token file's.
struct WipedBuf(Vec<u8>);

impl Drop for WipedBuf {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

/// A text's bytes wiped, as a secret's are where a read of it fails part
/// way.
fn wiped(mut v: Vec<u8>) {
    let cap = v.capacity();
    v.resize(cap, 0);
    wipe(&mut v);
}

/// A cursor over an answer's bytes.
struct Json<'a> {
    b: &'a [u8],
    at: usize,
}

impl Json<'_> {
    fn peek(&self) -> Option<u8> {
        self.b.get(self.at).copied()
    }

    fn bump(&mut self) {
        self.at = self.at.saturating_add(1);
    }

    fn ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.bump();
        }
    }

    fn eat(&mut self, c: u8) -> bool {
        let is = self.peek() == Some(c);
        if is {
            self.bump();
        }
        is
    }

    /// Where the string the cursor is on ends: its closing quote's place.
    fn string_end(&self) -> Result<usize, &'static str> {
        let mut i = self.at.saturating_add(1);
        loop {
            match self.b.get(i) {
                None => return Err("a string with no end"),
                Some(b'"') => return Ok(i),
                Some(b'\\') => i = i.saturating_add(2),
                Some(c) if *c < 0x20 => return Err("a control character in a string"),
                Some(_) => i = i.saturating_add(1),
            }
        }
    }

    /// The string the cursor is on, its quotes and escapes taken off,
    /// decoded into a text made once to its raw length: decoded, it is as
    /// long at the most, so it never grows.
    fn string(&mut self) -> Result<String, &'static str> {
        if self.peek() != Some(b'"') {
            return Err("a member's name or a field's value is no string");
        }
        let end = self.string_end()?;
        let raw = self
            .b
            .get(self.at.saturating_add(1)..end)
            .ok_or("a string with no end")?;
        let mut out = Vec::with_capacity(raw.len());
        if let Err(e) = unescape(raw, &mut out) {
            wiped(out);
            return Err(e);
        }
        self.at = end.saturating_add(1);
        String::from_utf8(out).map_err(|e| {
            wiped(e.into_bytes());
            "a string that is no UTF-8"
        })
    }

    /// The value the cursor is on passed over: a string, a number, `true`,
    /// `false`, `null`, or an object or array of them nesting no deeper
    /// than [`NESTED_MOST`], its brackets matched: no more of JSON's
    /// grammar is held of what is discarded.
    fn skip(&mut self) -> Result<(), &'static str> {
        let mut open = [0u8; NESTED_MOST];
        let mut depth = 0usize;
        loop {
            self.ws();
            match self.peek() {
                Some(b'"') => self.at = self.string_end()?.saturating_add(1),
                Some(c @ (b'{' | b'[')) => {
                    let slot = open.get_mut(depth).ok_or("a value nested too deep")?;
                    *slot = if c == b'{' { b'}' } else { b']' };
                    depth = depth.saturating_add(1);
                    self.bump();
                    continue;
                }
                Some(c @ (b'}' | b']')) if depth > 0 => {
                    depth = depth.saturating_sub(1);
                    if open.get(depth) != Some(&c) {
                        return Err("brackets that do not match");
                    }
                    self.bump();
                }
                Some(b',' | b':') if depth > 0 => {
                    self.bump();
                    continue;
                }
                Some(b'-' | b'0'..=b'9') => {
                    while matches!(
                        self.peek(),
                        Some(b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9')
                    ) {
                        self.bump();
                    }
                }
                Some(b't' | b'f' | b'n') => {
                    let rest = self.b.get(self.at..).unwrap_or_default();
                    let word = [&b"true"[..], b"false", b"null"]
                        .into_iter()
                        .find(|w| rest.starts_with(w))
                        .ok_or("a value that is no JSON")?;
                    self.at = self.at.saturating_add(word.len());
                }
                _ => return Err("a value that is no JSON"),
            }
            if depth == 0 {
                return Ok(());
            }
        }
    }
}

/// Four hexadecimal digits, as a `\u` escape writes a code unit.
fn hex4(b: Option<&[u8]>) -> Result<u32, &'static str> {
    let b = b.ok_or("a \\u escape cut short")?;
    let mut v = 0u32;
    for &d in b {
        let n = char::from(d)
            .to_digit(16)
            .ok_or("a \\u escape that is no hex")?;
        v = v
            .checked_mul(16)
            .and_then(|v| v.checked_add(n))
            .ok_or("a \\u escape")?;
    }
    Ok(v)
}

/// `raw`, a JSON string's insides, its escapes undone into `out`.
fn unescape(raw: &[u8], out: &mut Vec<u8>) -> Result<(), &'static str> {
    let mut k = 0usize;
    while let Some(&c) = raw.get(k) {
        if c != b'\\' {
            out.push(c);
            k = k.saturating_add(1);
            continue;
        }
        let simple = match raw.get(k.saturating_add(1)) {
            Some(b'"') => b'"',
            Some(b'\\') => b'\\',
            Some(b'/') => b'/',
            Some(b'b') => 8,
            Some(b'f') => 12,
            Some(b'n') => b'\n',
            Some(b'r') => b'\r',
            Some(b't') => b'\t',
            Some(b'u') => 0,
            _ => return Err("an escape JSON has no"),
        };
        if simple != 0 {
            out.push(simple);
            k = k.saturating_add(2);
            continue;
        }
        let at = k.saturating_add(2);
        let unit = hex4(raw.get(at..at.saturating_add(4)))?;
        k = at.saturating_add(4);
        let code = match unit {
            0xd800..=0xdbff => {
                let low_at = k.saturating_add(2);
                if raw.get(k..low_at) != Some(b"\\u") {
                    return Err("a lone surrogate");
                }
                let low = hex4(raw.get(low_at..low_at.saturating_add(4)))?;
                if !(0xdc00..=0xdfff).contains(&low) {
                    return Err("a lone surrogate");
                }
                k = low_at.saturating_add(4);
                // Both in their ranges: at most 0x10ffff.
                0x10000u32
                    .saturating_add((unit.saturating_sub(0xd800)) << 10)
                    .saturating_add(low.saturating_sub(0xdc00))
            }
            0xdc00..=0xdfff => return Err("a lone surrogate"),
            u => u,
        };
        let ch = char::from_u32(code).ok_or("a \\u escape that is no character")?;
        let mut utf8 = [0u8; 4];
        out.extend_from_slice(ch.encode_utf8(&mut utf8).as_bytes());
    }
    Ok(())
}

/// `2026-12-13T21:05:31Z`, a fraction of a second and `+00:00` in place of
/// `Z` taken too, as seconds after 1970: the form ECS writes `Expiration`
/// in. Another form, or a field out of its range, `None`.
pub fn expiration(t: &str) -> Option<i64> {
    let b = t.as_bytes();
    let n = |a: usize, z: usize| -> Option<i64> {
        let d = b.get(a..z)?;
        if !d.iter().all(u8::is_ascii_digit) {
            return None;
        }
        std::str::from_utf8(d).ok()?.parse().ok()
    };
    if b.get(4) != Some(&b'-')
        || b.get(7) != Some(&b'-')
        || !matches!(b.get(10), Some(b'T' | b't'))
        || b.get(13) != Some(&b':')
        || b.get(16) != Some(&b':')
    {
        return None;
    }
    let (y, mo, d, hh, mm, ss) = (
        n(0, 4)?,
        n(5, 7)?,
        n(8, 10)?,
        n(11, 13)?,
        n(14, 16)?,
        n(17, 19)?,
    );
    let mut rest = b.get(19..)?;
    if let Some(frac) = rest.strip_prefix(b".") {
        let digits = frac.iter().take_while(|c| c.is_ascii_digit()).count();
        if !(1..=9).contains(&digits) {
            return None;
        }
        rest = frac.get(digits..)?;
    }
    if !matches!(rest, b"Z" | b"z" | b"+00:00") {
        return None;
    }
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let days = match mo {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    if !(1970..=9999).contains(&y)
        || !(1..=12).contains(&mo)
        || !(1..=days).contains(&d)
        || hh > 23
        || mm > 59
        || ss > 60
    {
        return None;
    }
    // Every field in its range above: no overflow.
    #[allow(clippy::arithmetic_side_effects)]
    Some(crate::sign::seconds(y, mo, d, hh, mm, ss))
}

/// An endpoint's answer read: `AccessKeyId`, `SecretAccessKey`,
/// `Expiration` and `Token` where it is given, each a string; any other
/// member passed over. A refusal says what is wrong, never a byte of what
/// it read.
pub fn parse(body: &[u8]) -> Result<Fetched, &'static str> {
    if body.len() > ANSWER_MOST {
        return Err("an answer past its size");
    }
    let mut j = Json { b: body, at: 0 };
    let mut access: Option<String> = None;
    let mut secret: Option<Secret> = None;
    let mut token: Option<Secret> = None;
    let mut expires: Option<String> = None;
    j.ws();
    if !j.eat(b'{') {
        return Err("an answer that is no JSON object");
    }
    j.ws();
    if !j.eat(b'}') {
        loop {
            j.ws();
            let name = j.string()?;
            j.ws();
            if !j.eat(b':') {
                return Err("a member with no `:`");
            }
            j.ws();
            let field = match name.as_str() {
                "AccessKeyId" | "SecretAccessKey" | "Token" | "Expiration" => {
                    let there = match name.as_str() {
                        "AccessKeyId" => access.is_some(),
                        "SecretAccessKey" => secret.is_some(),
                        "Token" => token.is_some(),
                        _ => expires.is_some(),
                    };
                    if there {
                        return Err("a field given twice");
                    }
                    Some(j.string()?)
                }
                _ => {
                    j.skip()?;
                    None
                }
            };
            if let Some(v) = field {
                match name.as_str() {
                    "AccessKeyId" => access = Some(v),
                    "SecretAccessKey" => secret = Some(Secret::from(v)),
                    "Token" => token = Some(Secret::from(v)),
                    _ => expires = Some(v),
                }
            }
            j.ws();
            if j.eat(b',') {
                continue;
            }
            if j.eat(b'}') {
                break;
            }
            return Err("a member followed by neither `,` nor `}`");
        }
    }
    j.ws();
    if j.at != body.len() {
        return Err("bytes after the object");
    }
    let access = access.ok_or("no AccessKeyId")?;
    let secret = secret.ok_or("no SecretAccessKey")?;
    let expires = expiration(&expires.ok_or("no Expiration")?)
        .ok_or("an Expiration that is no time (2026-12-13T21:05:31Z)")?;
    let creds = Credentials::new(&access, secret, token)
        .map_err(|_| "an AccessKeyId, SecretAccessKey or Token no request may carry")?;
    Ok(Fetched { creds, expires })
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = r#"{"RoleArn":"arn:aws:iam::1:role/r","AccessKeyId":"ASIAEXAMPLE","SecretAccessKey":"wJalr\/XUtnFEMI","Token":"IQoJb3JpZ2luX2Vj+==","Expiration":"2026-12-13T21:05:31Z","Nested":{"a":[1,2.5e3,true,null,{"b":"}"}]}}"#;

    #[test]
    fn an_answer_is_read_to_its_fields() {
        let f = parse(GOOD.as_bytes()).unwrap();
        assert_eq!(f.expires, crate::sign::seconds(2026, 12, 13, 21, 5, 31));
        assert_eq!(f.creds.access, "ASIAEXAMPLE");
        assert_eq!(&*f.creds.secret, "wJalr/XUtnFEMI");
        assert_eq!(f.creds.token.as_deref(), Some("IQoJb3JpZ2luX2Vj+=="));
        assert!(!format!("{f:?}").contains("wJalr"));
        // No token, a fraction of a second and an offset.
        let f = parse(
            br#" {"AccessKeyId":"A","SecretAccessKey":"s","Expiration":"2026-01-02T03:04:05.123+00:00"} "#,
        )
        .unwrap();
        assert!(f.creds.token.is_none());
        assert_eq!(f.expires, crate::sign::seconds(2026, 1, 2, 3, 4, 5));
        // A surrogate pair.
        let f = parse(
            br#"{"AccessKeyId":"A","SecretAccessKey":"\ud83e\udd8a","Expiration":"2026-01-02T03:04:05Z"}"#,
        )
        .unwrap();
        assert_eq!(&*f.creds.secret, "\u{1f98a}");
    }

    #[test]
    fn a_hostile_answer_is_refused_by_what_is_wrong() {
        let base = |extra: &str| {
            format!(
                r#"{{"AccessKeyId":"A","SecretAccessKey":"SECRETMARKER","Expiration":"2026-01-02T03:04:05Z"{extra}}}"#
            )
        };
        let refused = [
            base(r#","SecretAccessKey":"again""#),
            base(r#","Token":5"#),
            base(r#","x":[1,2}"#),
            base(&format!(r#","x":{}{}"#, "[".repeat(40), "]".repeat(40))),
            base(r#","x":tru"#),
            format!("{} trailing", base("")),
            base(r#","Token":"\ud800""#),
            base(r#","Token":"\q""#),
            base(r#","Token":"a"b"#),
            r#"{"AccessKeyId":"A","SecretAccessKey":"SECRETMARKER"}"#.to_string(),
            r#"{"AccessKeyId":"A","SecretAccessKey":"SECRETMARKER","Expiration":"tomorrow"}"#
                .to_string(),
            r#"{"AccessKeyId":"A B","SecretAccessKey":"SECRETMARKER","Expiration":"2026-01-02T03:04:05Z"}"#
                .to_string(),
            r#"{"AccessKeyId":"A","SecretAccessKey":"SECRETMARKER"#.to_string(),
            "[]".to_string(),
            String::new(),
        ];
        for r in &refused {
            let e = parse(r.as_bytes()).unwrap_err();
            assert!(!e.contains("SECRETMARKER"), "{e}");
        }
        let long = format!(r#"{{"x":"{}"}}"#, "a".repeat(ANSWER_MOST));
        assert_eq!(
            parse(long.as_bytes()).unwrap_err(),
            "an answer past its size"
        );
        // A control character, and bytes that are no UTF-8.
        assert!(parse(b"{\"AccessKeyId\":\"a\x01\"}").is_err());
        assert!(parse(b"{\"AccessKeyId\":\"\xff\"}").is_err());
    }

    #[test]
    fn an_expiration_is_one_form() {
        assert_eq!(expiration("1970-01-01T00:00:00Z"), Some(0), "the epoch");
        assert!(expiration("2028-02-29T00:00:00Z").is_some(), "a leap day");
        for bad in [
            "2026-13-01T00:00:00Z",
            "2026-02-29T00:00:00Z",
            "2026-04-31T00:00:00Z",
            "2026-01-01T24:00:00Z",
            "2026-01-01 00:00:00Z",
            "2026-01-01T00:00:00",
            "2026-01-01T00:00:00+01:00",
            "2026-01-01T00:00:00.Z",
            "2026-01-01T00:00:00.1234567890Z",
            "+026-01-01T00:00:00Z",
            "2026-01-01T00:00:00Z ",
        ] {
            assert_eq!(expiration(bad), None, "{bad}");
        }
    }

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |n| pairs.iter().find(|(k, _)| k == n).map(|(_, v)| v.clone())
    }

    #[test]
    fn the_endpoint_is_the_agent_or_this_machine_unless_https() {
        let e = Endpoint::from_env(&env(&[(
            "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI",
            "/v2/credentials/TASKMARKER",
        )]))
        .unwrap()
        .unwrap();
        assert_eq!(
            (e.dial.as_str(), e.host.as_str()),
            ("169.254.170.2:80", AGENT)
        );
        assert_eq!(e.path, "/v2/credentials/TASKMARKER");
        assert!(!e.named().contains("TASKMARKER") && !format!("{e:?}").contains("TASKMARKER"));
        // The relative one first, as the SDKs read them.
        let e = Endpoint::from_env(&env(&[
            ("AWS_CONTAINER_CREDENTIALS_RELATIVE_URI", "/a"),
            ("AWS_CONTAINER_CREDENTIALS_FULL_URI", "http://127.0.0.1:9/b"),
        ]))
        .unwrap()
        .unwrap();
        assert_eq!(e.path, "/a");
        let full = |u: &str| {
            Endpoint::from_env(&env(&[
                ("AWS_CONTAINER_CREDENTIALS_FULL_URI", u),
                ("AWS_CONTAINER_AUTHORIZATION_TOKEN", "AUTHMARKER"),
            ]))
        };
        let e = full("http://127.0.0.1:9/creds").unwrap().unwrap();
        assert!(matches!(&e.auth, Auth::Token(t) if &**t == "AUTHMARKER"));
        assert!(!format!("{e:?}").contains("AUTHMARKER"));
        assert!(full("http://169.254.170.23/get").unwrap().is_some());
        assert!(full("http://[fd00:ec2::23]/get").unwrap().is_some());
        assert!(full("http://[FD00:EC2::23]:80/get").unwrap().is_some());
        assert!(full("http://localhost:8080/get").unwrap().is_some());
        assert!(full("http://[::1]:8080/get").unwrap().is_some());
        // Over plain HTTP, nothing else: a name that begins or ends like
        // the agent's, the agent's address as a user's, its neighbours, EC2's
        // metadata, an address written another way.
        for u in [
            "http://169.254.170.2.example/get",
            "http://169.254.170.2@evil.example/get",
            "http://127.0.0.1:80@evil.example/get",
            "http://evil.example#@127.0.0.1/get",
            "http://169.254.170.3/get",
            "http://169.254.169.254/get",
            "http://[fd00:ec2::24]/get",
            "http://[::ffff:127.0.0.1]/get",
            "http://localhost.example/get",
            "http://0.0.0.0/get",
            "http://2130706433/get",
        ] {
            assert!(full(u).is_err(), "{u}");
        }
        // The token's file before the token, as the SDKs take them.
        let e = Endpoint::from_env(&env(&[
            (
                "AWS_CONTAINER_CREDENTIALS_FULL_URI",
                "http://169.254.170.23/v1/credentials",
            ),
            ("AWS_CONTAINER_AUTHORIZATION_TOKEN", "AUTHMARKER"),
            ("AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE", "/var/run/token"),
        ]))
        .unwrap()
        .unwrap();
        assert!(matches!(&e.auth, Auth::File(f) if f == std::path::Path::new("/var/run/token")));
        let e = full("http://metadata.example/SECRETPATH").unwrap_err();
        assert!(e.contains("https://") && !e.contains("SECRETPATH"), "{e}");
        assert!(full("http://127.0.0.1:9").is_err(), "no path");
        assert!(full("ftp://127.0.0.1/x").is_err());
        assert!(
            Endpoint::from_env(&env(&[("AWS_CONTAINER_CREDENTIALS_RELATIVE_URI", "v2/x")]))
                .is_err()
        );
        let e = Endpoint::from_env(&env(&[
            ("AWS_CONTAINER_CREDENTIALS_FULL_URI", "http://127.0.0.1:9/x"),
            ("AWS_CONTAINER_AUTHORIZATION_TOKEN", "AUTHMARKER\r\nx: y"),
        ]))
        .unwrap_err();
        assert!(!e.contains("AUTHMARKER"), "{e}");
        // Neither, or set and empty: none.
        assert!(Endpoint::from_env(&env(&[])).unwrap().is_none());
        assert!(
            Endpoint::from_env(&env(&[("AWS_CONTAINER_CREDENTIALS_FULL_URI", "")]))
                .unwrap()
                .is_none()
        );
    }
}
