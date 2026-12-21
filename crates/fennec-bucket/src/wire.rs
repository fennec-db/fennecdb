//! One request and its answer over a connection kept alive, each bounded
//! in time: [`REQUEST`] and a second more for every [`PER_SECOND`] bytes it
//! sends or receives, however the store trickles them -- the bound the
//! clients of fennecdb's own servers keep (web/CLAUDE.md, "bounds every
//! request in time"). A connection is made within [`CONNECT`], its name's
//! lookup and its TLS handshake included (`dial::connect`).

use crate::answer::{self, Head};
use fennec_http::crypto::wipe;
use fennec_http::dial;
use std::io::{self, BufReader, Read, Write};
use std::time::{Duration, Instant};

/// The most a connection may take to be made: the lookup, the connect and
/// the handshake.
pub const CONNECT: Duration = Duration::from_secs(5);
/// The most a request with no bytes to speak of may take, sent and
/// answered.
pub const REQUEST: Duration = Duration::from_secs(10);
/// A request is given a second more for every this many bytes it moves.
pub const PER_SECOND: u64 = 256 << 10;
/// The most an answer that is no object's bytes -- an error, an upload's
/// id -- may hold.
pub const SMALL: usize = 64 << 10;

/// What a connection's reads and writes are bounded through: its socket's
/// timeouts.
pub trait Wire: Read + Write {
    fn bound(&self, d: Duration) -> io::Result<()>;
}

impl Wire for dial::Stream {
    fn bound(&self, d: Duration) -> io::Result<()> {
        self.set_read_timeout(Some(d))?;
        self.set_write_timeout(Some(d))
    }
}

/// A connection whose every read and write is bounded by what is left of
/// its request's time: the socket's timeout set to it before each, so a
/// store trickling a byte at a time is cut at the bound, not a timeout
/// later for every byte.
pub struct Timed<S> {
    s: S,
    start: Instant,
    /// The request's bound before the bytes it moves: [`REQUEST`] unless
    /// its bucket was told another.
    base: Duration,
    /// Bytes this request has moved, each way, and been credited with.
    moved: u64,
    /// Bytes of the answer read: none, where a connection kept alive was
    /// closed by the store before the request reached it.
    pub got: u64,
}

impl<S: Wire> Timed<S> {
    pub fn new(s: S) -> Timed<S> {
        Timed {
            s,
            start: Instant::now(),
            base: REQUEST,
            moved: 0,
            got: 0,
        }
    }

    /// A new request begins, bounded by `base` and a second for every
    /// [`PER_SECOND`] bytes it moves: its clock starts, credited with
    /// `weight` bytes the store works on beyond those sent (a completed
    /// upload's).
    pub fn begin(&mut self, base: Duration, weight: u64) {
        self.start = Instant::now();
        self.base = base;
        self.moved = weight;
        self.got = 0;
    }

    fn left(&self) -> io::Result<Duration> {
        let allowed = self
            .base
            .saturating_add(Duration::from_secs(self.moved / PER_SECOND));
        match allowed.checked_sub(self.start.elapsed()) {
            Some(d) if !d.is_zero() => Ok(d),
            _ => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("the store did not answer within {} ms", allowed.as_millis()),
            )),
        }
    }
}

impl<S: Wire> Read for Timed<S> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        self.s.bound(self.left()?)?;
        let n = self.s.read(b)?;
        self.moved = self.moved.saturating_add(n as u64);
        self.got = self.got.saturating_add(n as u64);
        Ok(n)
    }
}

impl<S: Wire> Write for Timed<S> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.s.bound(self.left()?)?;
        let n = self.s.write(b)?;
        self.moved = self.moved.saturating_add(n as u64);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.s.bound(self.left()?)?;
        self.s.flush()
    }
}

/// A connection to a store, read through a buffer.
pub type Conn<S = dial::Stream> = BufReader<Timed<S>>;

/// A connection to `addr` (`host:port`, or `https://host:port`).
pub fn connect(addr: &str) -> io::Result<Conn> {
    let s = dial::connect(addr, CONNECT)?;
    Ok(BufReader::with_capacity(64 << 10, Timed::new(s)))
}

/// What a request's `2xx` body goes into.
pub enum Want<'a> {
    /// Memory, held to this many bytes.
    Small(usize),
    /// A writer, held to this many bytes.
    To(&'a mut dyn Write, u64),
}

/// An answer: its head and, but where it went to a writer, its body.
pub struct Answer {
    pub head: Head,
    pub body: Vec<u8>,
}

/// A request that failed before its answer was read whole.
pub struct Failed {
    pub err: io::Error,
    /// Nothing of the answer came: on a connection kept alive, the store
    /// may have closed it before the request reached it.
    pub nothing: bool,
    /// The answer's head, where it came before the failure.
    pub head: Option<Box<Head>>,
}

/// `head` and then `body` written, `head` wiped whatever the writes did --
/// it carries the session token -- and its bytes left in a test's note
/// where it was wiped.
pub fn send<W: Write>(w: &mut W, head: &mut Vec<u8>, body: &[u8]) -> io::Result<()> {
    let sent = w
        .write_all(head)
        .and_then(|_| w.write_all(body))
        .and_then(|_| w.flush());
    head.resize(head.capacity(), 0);
    wipe(head);
    #[cfg(test)]
    tests::note(head);
    head.clear();
    sent
}

/// One request over `conn` -- its head, which is wiped once sent, and its
/// body -- and its answer read: a `2xx`'s body as `want` says, any other's
/// into memory, [`SMALL`] at the most. The connection is fit to reuse when
/// this answers and the head did not say `close`.
pub fn exchange<S: Wire>(
    conn: &mut Conn<S>,
    head: &mut Vec<u8>,
    body: &[u8],
    bodiless: bool,
    (base, weight): (Duration, u64),
    want: Want<'_>,
) -> Result<Answer, Failed> {
    conn.get_mut().begin(base, weight);
    let fail = |conn: &Conn<S>, err, head| Failed {
        err,
        nothing: conn.get_ref().got == 0 && conn.buffer().is_empty(),
        head,
    };
    if let Err(e) = send(conn.get_mut(), head, body) {
        return Err(fail(conn, e, None));
    }
    let h = match answer::read_head(conn) {
        Ok(h) => h,
        Err(e) => return Err(fail(conn, e, None)),
    };
    let framing = match answer::framing(&h, bodiless) {
        Ok(f) => f,
        // A refusal whose body runs to the connection's close -- a proxy's
        // error page, HAProxy's `503` -- is judged by its status alone, a
        // `503`'s backoff and all: its body is never read, and the
        // connection, left in the middle of it, is never reused. A `2xx`'s
        // body is what the request asked for, refused unframed.
        Err(_) if !(200..300).contains(&h.status) => {
            let mut head = h;
            head.close = true;
            return Ok(Answer {
                head,
                body: Vec::new(),
            });
        }
        Err(e) => return Err(fail(conn, e, Some(Box::new(h)))),
    };
    let mut held = answer::held(SMALL);
    let read = match want {
        Want::To(out, most) if (200..300).contains(&h.status) => {
            answer::read_body(conn, framing, most, out)
        }
        Want::Small(most) if (200..300).contains(&h.status) => {
            held = answer::held(most);
            answer::read_body(conn, framing, most as u64, &mut held)
        }
        _ => answer::read_body(conn, framing, SMALL as u64, &mut held),
    };
    match read {
        Ok(_) => Ok(Answer {
            head: h,
            body: held.bytes,
        }),
        Err(e) => Err(fail(conn, e, Some(Box::new(h)))),
    }
}

/// Whether an answer leaves its connection fit for the next request.
pub fn reusable(a: &Answer) -> bool {
    !a.head.close && !matches!(a.head.status, 500..=599)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::cell::RefCell;

    thread_local! {
        /// What a request's head held where [`send`] wiped it.
        static NOTE: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    }

    pub(crate) fn note(head: &[u8]) {
        NOTE.with(|n| *n.borrow_mut() = head.to_vec());
    }

    pub(crate) fn noted() -> Vec<u8> {
        NOTE.with(|n| n.take())
    }

    /// A store in memory: what it is sent, and the answer it reads back.
    pub(crate) struct Canned {
        pub sent: Vec<u8>,
        pub answer: io::Cursor<Vec<u8>>,
        pub fail_writes: bool,
    }

    impl Read for Canned {
        fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
            self.answer.read(b)
        }
    }

    impl Write for Canned {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            if self.fail_writes {
                return Err(io::Error::new(io::ErrorKind::BrokenPipe, "gone"));
            }
            self.sent.extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Wire for Canned {
        fn bound(&self, _: Duration) -> io::Result<()> {
            Ok(())
        }
    }

    pub(crate) fn canned(answer: &[u8]) -> Conn<Canned> {
        BufReader::new(Timed::new(Canned {
            sent: Vec::new(),
            answer: io::Cursor::new(answer.to_vec()),
            fail_writes: false,
        }))
    }

    /// The head is wiped once sent, its whole capacity, and whether or not
    /// the writes went: noted where it was wiped, every byte is zero, the
    /// token's among them -- with the wipe taken out the note holds it.
    #[test]
    fn a_heads_bytes_are_wiped_once_sent() {
        for fail in [false, true] {
            let mut c = canned(b"HTTP/1.1 204 No Content\r\n\r\n");
            c.get_mut().s.fail_writes = fail;
            let text = b"GET / HTTP/1.1\r\nx-amz-security-token: TOKEN-MARKER\r\n\r\n";
            let mut head = Vec::with_capacity(256);
            head.extend_from_slice(text);
            let got = exchange(
                &mut c,
                &mut head,
                b"",
                true,
                (REQUEST, 0),
                Want::Small(SMALL),
            );
            assert_eq!(got.is_ok(), !fail);
            let seen = noted();
            assert_eq!(seen.len(), 256, "the head's whole capacity");
            assert!(seen.iter().all(|b| *b == 0));
            assert!(head.is_empty());
            if !fail {
                assert_eq!(c.get_ref().s.sent, text);
            }
        }
    }

    #[test]
    fn an_answer_goes_where_its_status_says() {
        let mut c = canned(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nabcHTTP/1.1 404 Not Found\r\nContent-Length: 5\r\n\r\nerror");
        let mut out = Vec::new();
        let a = exchange(
            &mut c,
            &mut b"x".to_vec(),
            b"",
            false,
            (REQUEST, 0),
            Want::To(&mut out, 3),
        )
        .ok()
        .unwrap();
        assert_eq!(
            (a.head.status, out.as_slice(), a.body.len()),
            (200, &b"abc"[..], 0)
        );
        let mut out = Vec::new();
        let a = exchange(
            &mut c,
            &mut b"x".to_vec(),
            b"",
            false,
            (REQUEST, 0),
            Want::To(&mut out, 3),
        )
        .ok()
        .unwrap();
        assert_eq!(
            (a.head.status, out.len(), a.body.as_slice()),
            (404, 0, &b"error"[..])
        );
        // Nothing more came: a store that closed the connection.
        let f = exchange(
            &mut c,
            &mut b"x".to_vec(),
            b"",
            false,
            (REQUEST, 0),
            Want::Small(9),
        )
        .err()
        .unwrap();
        assert!(f.nothing);
    }

    /// A refusal with neither a length nor chunks is answered by its head,
    /// its body unread and its connection not to be reused; a `2xx` so
    /// framed is refused, its body being what was asked for.
    #[test]
    fn an_unframed_refusal_is_its_status() {
        let page = b"HTTP/1.1 503 Service Unavailable\r\nConnection: close\r\nContent-Type: text/html\r\n\r\n<html>busy</html>";
        let a = exchange(
            &mut canned(page),
            &mut b"x".to_vec(),
            b"",
            false,
            (REQUEST, 0),
            Want::Small(SMALL),
        )
        .ok()
        .unwrap();
        assert_eq!((a.head.status, a.body.len()), (503, 0));
        assert!(!reusable(&a));
        let page = b"HTTP/1.1 403 Forbidden\r\n\r\n<html>no</html>";
        let a = exchange(
            &mut canned(page),
            &mut b"x".to_vec(),
            b"",
            false,
            (REQUEST, 0),
            Want::Small(SMALL),
        )
        .ok()
        .unwrap();
        assert!(a.head.status == 403 && a.head.close && !reusable(&a));
        let f = exchange(
            &mut canned(b"HTTP/1.1 200 OK\r\n\r\nbytes"),
            &mut b"x".to_vec(),
            b"",
            false,
            (REQUEST, 0),
            Want::Small(SMALL),
        )
        .err()
        .unwrap();
        assert_eq!(f.err.kind(), io::ErrorKind::InvalidData);
    }
}
