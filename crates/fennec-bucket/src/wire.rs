//! One request and its answer over a connection kept alive, each bounded
//! in time: [`REQUEST`] and a second more for every [`PER_SECOND`] bytes it
//! sends or receives, however the store trickles them -- the bound the
//! clients of fennecdb's own servers keep (web/CLAUDE.md, "bounds every
//! request in time"). A connection is made within [`CONNECT`] as a whole,
//! its name's lookup, every address tried and its TLS handshake included
//! ([`connect_within`]).

use crate::answer::{self, Head};
use fennec_http::conn::Peer;
use fennec_http::crypto::wipe;
use fennec_http::dial;
use std::io::{self, BufReader, Read, Write};
use std::time::{Duration, Instant};

/// The most a connection may take to be made: the lookup, the connect to
/// every address tried and the handshake, together.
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
/// timeouts; and what its server did while it was kept, looked at without
/// waiting.
pub trait Wire: Read + Write {
    fn bound(&self, d: Duration) -> io::Result<()>;
    fn peer(&mut self) -> io::Result<Peer>;
}

impl Wire for dial::Stream {
    fn bound(&self, d: Duration) -> io::Result<()> {
        self.set_read_timeout(Some(d))?;
        self.set_write_timeout(Some(d))
    }

    fn peer(&mut self) -> io::Result<Peer> {
        dial::Stream::peer(self)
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

/// A connection to `addr` (`host:port`, or `https://host:port`), made
/// within [`CONNECT`] as a whole; `loopback` as [`connect_within`] takes
/// it.
pub fn connect(addr: &str, loopback: bool) -> io::Result<Conn> {
    let s = connect_within(addr, CONNECT, loopback)?;
    Ok(BufReader::with_capacity(64 << 10, Timed::new(s)))
}

/// A connection to `addr` (`host:port`, or `https://host:port`), made
/// within `within` as a whole: its name looked up ([`dial::resolve`]),
/// each address it stands for tried in what is left, and over TLS the
/// handshake done in what is left then ([`dial::secure`]). `dial::connect`
/// gives each step the whole bound afresh -- a lookup, then 5 s for every
/// address that does not answer, then a handshake -- which held one
/// connect up to 5 + 5n + 5 s where the bucket promised 5, and which
/// `root::SETTLED`'s margin for a fenced generation does not count
/// (an outside review, 20 December 2026). `loopback`: a plain endpoint
/// taken as this machine by the name `localhost` dials only the loopback
/// addresses its one lookup gave, and is refused without connecting where
/// there is none -- a hosts file or a resolver mapping the name elsewhere
/// would have had a session token cross the network in the clear. That
/// refusal is `InvalidData`, an address the client refuses, never sent
/// again -- and only where no loopback address was dialed: one that
/// failed, a store restarting, is the error, sent again as any connect's.
/// Kept by whichever address came last, the refusal failed the call at
/// once (an outside review's second round, 21 December 2026).
pub fn connect_within(addr: &str, within: Duration, loopback: bool) -> io::Result<dial::Stream> {
    let start = Instant::now();
    let (tls, authority) = dial::tls_of(addr);
    let left = || {
        within
            .checked_sub(start.elapsed())
            .filter(|d| !d.is_zero())
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!(
                        "no connection to {authority} within {} ms",
                        within.as_millis()
                    ),
                )
            })
    };
    let mut last = io::Error::new(
        io::ErrorKind::NotFound,
        format!("{authority} does not resolve"),
    );
    let mut dialed = false;
    for a in dial::resolve(authority, within)? {
        if loopback && !a.ip().is_loopback() {
            if dialed {
                continue;
            }
            last = io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "{authority} is plain HTTP taken as this machine, and its name resolves to {}, \
                     no loopback address: name the address, or an https:// URL",
                    a.ip()
                ),
            );
            continue;
        }
        dialed = true;
        match std::net::TcpStream::connect_timeout(&a, left()?) {
            Ok(s) => {
                let _ = s.set_nodelay(true);
                return match tls {
                    false => Ok(dial::Stream::Plain(s)),
                    true => dial::secure(s, authority, left()?),
                };
            }
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// What a request's `2xx` body goes into.
pub enum Want<'a> {
    /// Memory, held to this many bytes.
    Small(usize),
    /// A writer, held to this many bytes, the answer's head held to the
    /// check before a byte of its body reaches the writer: a resumed GET's
    /// rest must be the object's, from where the cut was.
    To(&'a mut dyn Write, u64, &'a dyn Fn(&Head) -> io::Result<()>),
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
        Want::To(out, most, fits) if (200..300).contains(&h.status) => match fits(&h) {
            Ok(()) => answer::read_body(conn, framing, most, out),
            Err(e) => Err(e),
        },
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

/// Whether an answer leaves its connection fit for the next request: not
/// closed by the store, no `5xx`, no `204` naming a body -- read as empty,
/// as RFC 9112 §6.3 has it, but a broken store's body after it would be
/// the next answer's start -- and nothing read past its end: bytes a store
/// wrote past its framing, a second answer among them, would be taken as
/// the next request's answer (a create-only PUT reading a stray `200` as
/// created).
pub fn reusable<S: Wire>(a: &Answer, conn: &Conn<S>) -> bool {
    let body_named = a.head.chunked || a.head.length.is_some_and(|n| n > 0);
    !a.head.close
        && !matches!(a.head.status, 500..=599)
        && !(a.head.status == 204 && body_named)
        && conn.buffer().is_empty()
}

/// Whether a connection kept alive is still fit to reuse, looked at as it
/// is taken: nothing left in its buffer, and its store silent -- no end
/// (a FIN, a `close_notify`), no bytes, nor an alert of its session. Sent
/// on a connection its store had ended, a request found it closed and went
/// again at once, spending the call's one try sent at once; one an alert
/// other than `close_notify` had ended failed outright, its `InvalidData`
/// never tried again (an outside review, 20 December 2026). The router's
/// and the MCP bridge's pools look so too.
pub fn quiet<S: Wire>(conn: &mut Conn<S>) -> bool {
    conn.buffer().is_empty() && matches!(conn.get_mut().s.peer(), Ok(Peer::Quiet))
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
        /// What its store did while it was kept.
        pub peer: Peer,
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

        fn peer(&mut self) -> io::Result<Peer> {
            Ok(self.peer)
        }
    }

    pub(crate) fn canned(answer: &[u8]) -> Conn<Canned> {
        BufReader::new(Timed::new(Canned {
            sent: Vec::new(),
            answer: io::Cursor::new(answer.to_vec()),
            fail_writes: false,
            peer: Peer::Quiet,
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
            Want::To(&mut out, 3, &|_| Ok(())),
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
            Want::To(&mut out, 3, &|_| Ok(())),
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
        let mut c = canned(page);
        let a = exchange(
            &mut c,
            &mut b"x".to_vec(),
            b"",
            false,
            (REQUEST, 0),
            Want::Small(SMALL),
        )
        .ok()
        .unwrap();
        assert_eq!((a.head.status, a.body.len()), (503, 0));
        assert!(!reusable(&a, &c));
        let page = b"HTTP/1.1 403 Forbidden\r\n\r\n<html>no</html>";
        let mut c = canned(page);
        let a = exchange(
            &mut c,
            &mut b"x".to_vec(),
            b"",
            false,
            (REQUEST, 0),
            Want::Small(SMALL),
        )
        .ok()
        .unwrap();
        assert!(a.head.status == 403 && a.head.close && !reusable(&a, &c));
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

    fn one(c: &mut Conn<Canned>) -> Answer {
        exchange(
            c,
            &mut b"x".to_vec(),
            b"",
            false,
            (REQUEST, 0),
            Want::Small(SMALL),
        )
        .ok()
        .unwrap()
    }

    /// A connection is kept only where nothing was read past its answer's
    /// end and its answer framed no body it did not send; and taken again
    /// only where its store said nothing while it was kept. Each mutation
    /// -- a check taken out -- has one of these kept.
    #[test]
    fn a_connection_is_kept_and_taken_again_only_quiet() {
        let mut c = canned(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n");
        let a = one(&mut c);
        assert!(reusable(&a, &c) && quiet(&mut c));
        // A second answer after the first, unasked, in the same read.
        let mut c = canned(
            b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nstray",
        );
        let a = one(&mut c);
        assert!(!reusable(&a, &c) && !quiet(&mut c));
        // A 204 naming a body, read as empty and not kept.
        for named in ["Transfer-Encoding: chunked", "Content-Length: 5"] {
            let mut c = canned(format!("HTTP/1.1 204 No Content\r\n{named}\r\n\r\n").as_bytes());
            let a = one(&mut c);
            assert_eq!(a.body.len(), 0);
            assert!(!reusable(&a, &c), "{named}");
        }
        let mut c = canned(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\n\r\n");
        let a = one(&mut c);
        assert!(reusable(&a, &c));
        // Its store ended it, or wrote to it, while it was kept.
        for (peer, kept) in [
            (Peer::Quiet, true),
            (Peer::Ended, false),
            (Peer::Sent, false),
        ] {
            let mut c = canned(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n");
            one(&mut c);
            c.get_mut().s.peer = peer;
            assert_eq!(quiet(&mut c), kept, "{peer:?}");
        }
    }

    /// A body to a writer is held to the check before a byte of it reaches
    /// the writer; a refusal's body is not checked.
    #[test]
    fn a_body_to_a_writer_is_checked_before_its_first_byte() {
        let refuse = |h: &Head| -> io::Result<()> {
            Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("not {}", h.status),
            ))
        };
        let mut out = Vec::new();
        let f = exchange(
            &mut canned(b"HTTP/1.1 206 Partial Content\r\nContent-Length: 3\r\n\r\nabc"),
            &mut b"x".to_vec(),
            b"",
            false,
            (REQUEST, 0),
            Want::To(&mut out, 3, &refuse),
        )
        .err()
        .unwrap();
        assert_eq!((f.err.to_string().as_str(), out.len()), ("not 206", 0));
        assert_eq!(f.head.map(|h| h.status), Some(206));
        let a = exchange(
            &mut canned(b"HTTP/1.1 412 Precondition Failed\r\nContent-Length: 3\r\n\r\nabc"),
            &mut b"x".to_vec(),
            b"",
            false,
            (REQUEST, 0),
            Want::To(&mut out, 3, &refuse),
        )
        .ok()
        .unwrap();
        assert_eq!((a.head.status, a.body.as_slice()), (412, &b"abc"[..]));
    }

    /// A listener on loopback that accepts nothing, its queue filled until
    /// a connect to it goes unanswered (std listens with a queue of 128,
    /// and Linux and macOS drop a connect's first packet past it): an
    /// address blackholed, with no network to do it. The connections that
    /// filled it are held with it.
    fn silent() -> (
        std::net::TcpListener,
        Vec<std::net::TcpStream>,
        std::net::SocketAddr,
    ) {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let to = l.local_addr().unwrap();
        let mut held = Vec::new();
        for _ in 0..4096 {
            match std::net::TcpStream::connect_timeout(&to, Duration::from_millis(200)) {
                Ok(c) => held.push(c),
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                    ) =>
                {
                    return (l, held, to)
                }
                Err(e) => panic!("filling the listener's queue: {e}"),
            }
        }
        panic!("the listener's queue took 4 096 connections and was never full")
    }

    /// A connection is made within its bound as a whole: a lookup that
    /// takes a third of it, then four addresses that never answer, refused
    /// at the bound -- where each step given the bound afresh took the
    /// lookup and the whole bound for every address, 6.5 s here.
    /// Mutation: `dial::connect(addr, within)`.
    #[test]
    fn a_connection_is_made_within_its_bound_as_a_whole() {
        let (_l, _held, to) = silent();
        let name = format!("silent-{}.test:{}", to.port(), to.port());
        dial::stand_in(&name, move || {
            std::thread::sleep(Duration::from_millis(500));
            Ok(vec![to; 4])
        });
        let within = Duration::from_millis(1500);
        let began = Instant::now();
        let e = match connect_within(&name, within, false) {
            Ok(_) => panic!("a silent address answered"),
            Err(e) => e,
        };
        let took = began.elapsed();
        assert_eq!(e.kind(), io::ErrorKind::TimedOut, "{e}");
        assert!(took >= within, "{took:?}");
        assert!(
            took < Duration::from_millis(3500),
            "{took:?} for a bound of {within:?}"
        );
    }

    /// A plain endpoint taken as this machine by the name `localhost`
    /// dials only the loopback addresses its lookup gave: with none it is
    /// refused unsent, naming the address; with one among others, that
    /// one is dialed and the other never, and where it fails its error is
    /// the call's, sent again, never the refusal of the other. Mutations:
    /// `loopback` not read (10.0.0.1 dialed); the refusal kept past a
    /// loopback address dialed.
    #[test]
    fn localhost_is_dialed_only_at_its_loopback_addresses() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let here = l.local_addr().unwrap();
        let name = format!("localhost:{}", here.port());
        let away: std::net::SocketAddr = format!("10.0.0.1:{}", here.port()).parse().unwrap();
        dial::stand_in(&name, move || Ok(vec![away]));
        let e = match connect_within(&name, CONNECT, true) {
            Ok(_) => panic!("localhost dialed at 10.0.0.1"),
            Err(e) => e,
        };
        assert_eq!(e.kind(), io::ErrorKind::InvalidData, "{e}");
        assert!(e.to_string().contains("10.0.0.1"), "{e}");
        // Another name: a lookup just answered may still be joined
        // (`dial::JOIN_WITHIN`), and `loopback` is the caller's, whatever
        // the name.
        let both = format!("both-{}.test:{}", here.port(), here.port());
        dial::stand_in(&both, move || Ok(vec![away, here]));
        let s = connect_within(&both, CONNECT, true).unwrap();
        assert_eq!(s.socket().peer_addr().unwrap(), here);
        let closed = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap()
        };
        let down = format!("down-{}.test:{}", closed.port(), closed.port());
        dial::stand_in(&down, move || Ok(vec![closed, away]));
        let e = match connect_within(&down, CONNECT, true) {
            Ok(_) => panic!("a closed port answered"),
            Err(e) => e,
        };
        assert_ne!(e.kind(), io::ErrorKind::InvalidData, "{e}");
    }
}
