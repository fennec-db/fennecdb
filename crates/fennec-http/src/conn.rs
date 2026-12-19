//! A served connection's socket, plain or TLS: the server's and the
//! router's, read through a `BufReader` and written by the answers, both
//! borrowing the one [`Conn`] -- docs/design/http.md#tls.
//!
//! With `--tls-cert` and `--tls-key` a listener speaks HTTPS alone. The
//! handshake runs on the connection's own thread, never on the accepting
//! one, bounded as a whole ([`Tls::handshake`]); a connection no thread is
//! made for is told [`fennec_tls::REFUSAL`], an alert in the clear, where a
//! plain one is answered 503 ([`crate::accept`]). Without the flags a
//! connection is [`Conn::Plain`], and with the `tls` feature off the TLS
//! variant is a type of no value: a branch the compiler drops, and a plain
//! connection the same `TcpStream` it was, read and written through it,
//! with one `dup` fewer than the reader and writer apart took.

use std::io::{self, IoSlice, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

#[cfg(feature = "tls")]
use std::cell::{Cell, RefCell};
use std::sync::atomic::AtomicBool;

/// How long a client has for its handshake, from its connection's thread
/// starting to its handshake done: a client that never finishes one holds
/// a thread for no longer.
pub const HANDSHAKE: Duration = Duration::from_secs(10);

/// What a plain HTTP request to an HTTPS listener is answered, as a 400 in
/// the clear: it names the scheme to use, where a TLS alert's bytes read
/// as a garbled answer. `fennec-server --ping` asks again over TLS on it.
pub const PLAIN_TO_TLS: &str =
    "this port speaks HTTPS alone (--tls-cert): ask it at https:// rather than http://";

/// A listener's certificate chain and key (`--tls-cert`, `--tls-key`), read
/// again as their files change ([`Tls::served`]), and the bound on a
/// handshake. Shared by the listeners that serve it -- the HTTP one and
/// `--metrics` -- so the files are looked at, and a change said and
/// counted, once for both.
#[cfg(feature = "tls")]
pub struct Tls {
    /// The pair served, its files and the looks at them: the pair taken by
    /// the accept loops alone, never by a handshake, which is handed the
    /// pair its connection was accepted under ([`Served`]), and the files
    /// by a look on a thread of its own.
    renewal: Arc<renewal::Renewal>,
    /// [`HANDSHAKE`] unless a test asks for less.
    pub handshake: Duration,
}

/// A build without the `tls` feature has no TLS: no value of it.
#[cfg(not(feature = "tls"))]
pub enum Tls {}

/// What a connection accepted now is served: the pair its listener's files
/// held as the accept loop looked ([`Tls::served`]), and the bound on its
/// handshake. Handed to the connection's thread with its socket, so no
/// handshake waits on a look or a lock.
#[cfg(feature = "tls")]
pub struct Served {
    server: fennec_tls::Server,
    handshake: Duration,
}

/// A build without the `tls` feature serves no pair.
#[cfg(not(feature = "tls"))]
pub enum Served {}

#[cfg(feature = "tls")]
mod renewal;
pub mod watch;
#[cfg(feature = "tls")]
pub use renewal::{Reload, LOOK_EVERY, LOOK_WITHIN, RELOADS};

/// Why a listener's files were read again, as `outcome` labels it in
/// `/_metrics`: none in a build without the `tls` feature.
#[cfg(not(feature = "tls"))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reload {
    Loaded = 0,
    Failed = 1,
}

#[cfg(not(feature = "tls"))]
pub const RELOADS: [(Reload, &str); 2] = [(Reload::Loaded, "loaded"), (Reload::Failed, "failed")];

impl Tls {
    /// The certificate chain and key in two PEM files, refused -- naming
    /// the file -- where either cannot be read or parsed or the key is not
    /// the certificate's. ALPN offers `http/1.1` alone: a client offering
    /// only `h2` is refused in the handshake rather than spoken to in a
    /// protocol it did not ask for.
    #[cfg(feature = "tls")]
    pub fn from_pem_files(cert: &Path, key: &Path) -> Result<Tls, String> {
        Ok(Tls {
            renewal: renewal::Renewal::open(cert, key)?,
            handshake: HANDSHAKE,
        })
    }

    #[cfg(not(feature = "tls"))]
    pub fn from_pem_files(_: &Path, _: &Path) -> Result<Tls, String> {
        Err("this build has no TLS: it was built without the `tls` feature".into())
    }

    /// What a connection accepted now is served, for its accept loop to
    /// hand its thread: the pair the files hold, looked at once in
    /// [`LOOK_EVERY`] at most and read again where they changed and stand
    /// still (docs/design/http.md#renewal); the pair served before where
    /// what they hold now cannot be served, or where the look -- a stat of
    /// each file, on a thread of its own -- is not done within
    /// [`LOOK_WITHIN`]. Never called by a handshake: the lock is the
    /// accept loops' alone, and no file's I/O is done under it.
    #[cfg(feature = "tls")]
    #[inline]
    pub fn served(&self) -> Served {
        Served {
            server: self.renewal.served(std::time::Instant::now()),
            handshake: self.handshake,
        }
    }

    #[cfg(not(feature = "tls"))]
    pub fn served(&self) -> Served {
        match *self {}
    }

    /// The files' changes read again for `why`: [`Reload::Loaded`] or
    /// [`Reload::Failed`], counted once a change.
    pub fn reloads(&self, why: Reload) -> u64 {
        #[cfg(feature = "tls")]
        {
            self.renewal.reloads[why as usize].load(Ordering::Relaxed)
        }
        #[cfg(not(feature = "tls"))]
        {
            let _ = why;
            match *self {}
        }
    }

    /// The bound on a handshake, for a test to shorten.
    #[doc(hidden)]
    pub fn handshake_within(self, within: Duration) -> Tls {
        #[cfg(feature = "tls")]
        {
            Tls {
                handshake: within,
                ..self
            }
        }
        #[cfg(not(feature = "tls"))]
        {
            let _ = within;
            match self {}
        }
    }

    /// The time between two looks at the files, for a test to make zero:
    /// every connection's accept looks, and a change is judged at once
    /// (`renewal::decide`).
    #[doc(hidden)]
    pub fn looking_every(self, every: Duration) -> Tls {
        #[cfg(feature = "tls")]
        {
            self.renewal.every(every);
            self
        }
        #[cfg(not(feature = "tls"))]
        {
            let _ = every;
            match self {}
        }
    }

    /// The bound on an accept's wait for the look it began, for a test to
    /// lengthen: on a loaded machine a look is never outwaited, so a
    /// connection is served what that look read.
    #[doc(hidden)]
    pub fn waiting_for_looks(&self, within: Duration) {
        #[cfg(feature = "tls")]
        self.renewal.within(within);
        #[cfg(not(feature = "tls"))]
        {
            let _ = within;
            match *self {}
        }
    }

    /// The next connection accepted looks at the files, however lately the
    /// last look was, and the looks from it on judge the files' times by a
    /// wall clock `ahead` of where it is: for a test to hold the interval
    /// between two looks and a change's age as it needs them.
    #[doc(hidden)]
    pub fn look_at_next_accept(&self, ahead: Duration) {
        #[cfg(feature = "tls")]
        self.renewal.look_at_next_accept(ahead);
        #[cfg(not(feature = "tls"))]
        {
            let _ = ahead;
            match *self {}
        }
    }
}

/// `--tls-cert` and `--tls-key` as a listener's TLS, for fennec-server and
/// fennec-shard alike: both or neither, each read and the key the
/// certificate's, else the error the start is refused with -- a server
/// told to speak HTTPS never falls back to plain HTTP.
pub fn from_flags(cert: Option<&str>, key: Option<&str>) -> Result<Option<Arc<Tls>>, String> {
    match (cert, key) {
        (None, None) => Ok(None),
        #[cfg(feature = "tls")]
        (Some(cert), Some(key)) => {
            let tls = Tls::from_pem_files(cert.as_ref(), key.as_ref())
                .map_err(|e| format!("--tls-cert and --tls-key: {e}"))?;
            #[cfg(any(unix, windows))]
            warn_if_open(key);
            Ok(Some(Arc::new(tls)))
        }
        #[cfg(not(feature = "tls"))]
        (Some(_), Some(_)) => Err(
            "--tls-cert and --tls-key: this build has no TLS (built without the `tls` feature)"
                .into(),
        ),
        _ => Err("--tls-cert and --tls-key go together: give both, or neither".into()),
    }
}

/// Says at the start where the key file is open to more than its owner,
/// naming the file and its mode, never a byte of it: whoever reads the key
/// can pose as the server. Warned, not refused as PostgreSQL refuses: a
/// Kubernetes secret volume mounts its files 0644 and Docker's secrets are
/// 0444 unless told otherwise, inside a container no other user shares, and
/// a server that would not start there would be fixed by a `chmod` in an
/// entrypoint, or by dropping `--tls-key` for a proxy's.
#[cfg(all(feature = "tls", unix))]
fn warn_if_open(key: &str) {
    use std::os::unix::fs::MetadataExt;
    let Ok(m) = std::fs::metadata(key) else {
        return;
    };
    if let Some(who) = open_to(m.mode(), m.uid()) {
        crate::log!(
            "warning: --tls-key {key} is open to {who} (mode {:04o}): whoever reads it can pose \
             as this server. chmod 600 it, or 640 where root owns it and the server reads it \
             as its group",
            m.mode() & 0o7777
        );
    }
}

/// Who besides its owner a key file of `mode`, owned by `uid`, is open
/// to, by PostgreSQL's rule for its own key: no one, or its group where
/// root owns it and the group may only read it. A seal's key file is held
/// to the same rule (fennec-archive's `seal::open_key`).
#[cfg(any(test, unix))]
pub fn open_to(mode: u32, uid: u32) -> Option<&'static str> {
    if mode & 0o007 != 0 {
        Some("every user")
    } else if mode & 0o070 != 0 && !(uid == 0 && mode & 0o070 == 0o040) {
        Some("its group")
    } else {
        None
    }
}

/// The scheme a listener's `listening on:` line names: harnesses find a
/// server by that line (CLAUDE.md's ports), and a client by its scheme.
pub fn scheme(tls: Option<&Tls>) -> &'static str {
    match tls {
        Some(_) => "https",
        None => "http",
    }
}

/// A connection's TLS session, and a handle of its socket for what is
/// asked of the socket while the session is borrowed: its options, its
/// address, and the router's `poll` of a held request's client. The
/// session's own handle, shared ([`fennec_tls::TlsStream::socket`]), never
/// a `dup`: on Windows a `dup` is a socket handle of its own, whose read and
/// write timeouts bound its own calls alone, and every timeout set through
/// it -- the idle timeout, a request's time in a silence, `--write-timeout`,
/// a stream's -- left the session's reads and writes with none: a request
/// silent past its time was answered when its bytes came, and an idle
/// connection was held for good (docs/design/http.md#slow-clients).
///
/// Its end sends `close_notify` ([`Drop`]), so that a client reading a
/// stream to its end -- SSE, a replica's, a node's answer with no length
/// relayed -- or a connection closed after its answer reads an end the
/// server meant, where a TCP end alone reads as one an attacker could
/// have cut short. Not where a write failed, or the caller cut it
/// ([`Conn::cut`]): what went out may stop short, and a `close_notify`
/// after it would vouch for it. Never waiting: the socket is made
/// non-blocking first, and a `close_notify` the socket has no room for is
/// let go of -- a client not reading holds no thread at its end.
#[cfg(feature = "tls")]
pub struct Secured {
    tls: RefCell<fennec_tls::TlsStream>,
    sock: Arc<TcpStream>,
    /// No `close_notify` at the end: a write failed or the caller cut the
    /// connection, or its end sent one already ([`Conn::end_refused`]).
    quiet: Cell<bool>,
}

#[cfg(feature = "tls")]
impl Secured {
    /// `r`, a write's or a flush's, noted: a failure leaves the connection
    /// quiet at its end.
    #[inline]
    fn noted<T>(&self, r: io::Result<T>) -> io::Result<T> {
        if r.is_err() {
            self.quiet.set(true);
        }
        r
    }
}

#[cfg(feature = "tls")]
impl Drop for Secured {
    fn drop(&mut self) {
        if !self.quiet.get() && self.sock.set_nonblocking(true).is_ok() {
            let _ = self.tls.get_mut().close();
        }
        open::forget(&self.sock);
    }
}

#[cfg(not(feature = "tls"))]
pub enum Secured {}

/// Set by [`end_all`]: the one shutdown is ending every TLS connection.
static ENDING: AtomicBool = AtomicBool::new(false);

/// How long [`end_all`] waits for the connections it ends to send their
/// `close_notify`: each sends its own, never waiting, once its thread
/// sees the shutdown.
pub const END_GRACE: Duration = Duration::from_millis(500);

/// Whether the one shutdown is ending the connections ([`end_all`]): a
/// stream looks as it wakes, and ends as it ends at its client's leaving.
#[inline]
pub fn ending() -> bool {
    ENDING.load(Ordering::Relaxed)
}

/// Ends every open TLS connection as the server goes down (the one
/// shutdown), each from its own thread, which owns its session: the read
/// side of each socket is shut, so a connection waiting for its next
/// request reads its end, and each stream's waker set by [`Conn::on_ending`]
/// is called, so a stream waiting for a change looks at [`ending`]. Each
/// thread's end then sends its `close_notify` ([`Secured`]'s `Drop`); this
/// waits for them up to `grace`. A connection in the middle of an answer
/// sends its end after it, if the process is still there. Before, the
/// process exiting closed them all with a TCP end alone, which a TLS client
/// reads as a stream cut short. A connection in its handshake -- its first
/// record's byte come -- is waited for too, and ends as its handshake does;
/// one that has sent nothing is not (`open::Shaking`).
pub fn end_all(grace: Duration) {
    // Sequentially consistent, against a handshake's count
    // ([`open::Shaking::begin`]): either it sees this, or the wait below
    // sees it.
    ENDING.store(true, Ordering::SeqCst);
    #[cfg(all(feature = "tls", any(unix, windows)))]
    {
        for wake in open::shut_reading() {
            wake();
        }
        let until = std::time::Instant::now() + grace;
        while !open::none() && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    #[cfg(not(all(feature = "tls", any(unix, windows))))]
    let _ = grace;
}

/// The open TLS connections, each by its socket's descriptor (on Windows
/// its `SOCKET`) for the one shutdown to end ([`end_all`]), let go of before
/// it closes, both under the one lock, so [`end_all`] never shuts one that a
/// new connection took after; one lock a TLS connection's start and end,
/// beside its handshake's milliseconds.
#[cfg(feature = "tls")]
mod open {
    use std::net::TcpStream;
    use std::sync::atomic::{AtomicUsize, Ordering};
    #[cfg(any(unix, windows))]
    use std::sync::{Arc, Mutex};

    /// What wakes a stream waiting on something other than its socket.
    #[cfg(any(unix, windows))]
    pub(super) type Waker = Arc<dyn Fn() + Send + Sync>;

    /// By descriptor, a map: thousands open, a list's search was each
    /// close's, under the lock every connection's start and end take.
    #[cfg(any(unix, windows))]
    type Open = std::collections::BTreeMap<super::sock::RawFd, Option<Waker>>;

    #[cfg(any(unix, windows))]
    static OPEN: Mutex<Open> = Mutex::new(Open::new());

    #[cfg(any(unix, windows))]
    fn open() -> std::sync::MutexGuard<'static, Open> {
        OPEN.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// TLS connections in their handshake, not yet listed: [`end_all`]
    /// waits for them as for those listed.
    ///
    /// [`end_all`]: super::end_all
    static SHAKING: AtomicUsize = AtomicUsize::new(0);

    /// A connection counted in its handshake, from the peek that saw its
    /// record's first byte -- nothing read nor written yet -- to after it
    /// is listed ([`note`]): the one shutdown either waits for its
    /// handshake and lists it, read side shut, or finds it not begun. A
    /// TLS 1.3 client's handshake is done once it has the server's
    /// `Finished`, the server's only once it reads the client's: a
    /// shutdown landing between them found the connection neither listed
    /// nor waited for, and the exit cut a session its client had begun
    /// with no `close_notify`. One still in the peek is not waited for:
    /// the server has written it nothing, so its client has no session to
    /// cut; the exit closes it, or a first byte that comes after the
    /// shutdown began is refused ([`Shaking::begin`]). A client that sent
    /// that byte and stalls holds the shutdown up to its grace
    /// ([`END_GRACE`], half a second).
    ///
    /// [`END_GRACE`]: super::END_GRACE
    pub(super) struct Shaking(());

    impl Shaking {
        /// Counted, or `None` where the shutdown is ending the connections
        /// already: a handshake begun now could send its `Finished` after
        /// [`end_all`] stopped waiting, so none is, and the client's ends
        /// before it had a session. Sequentially consistent with
        /// [`end_all`]'s store: it sees this count, or this sees its store.
        ///
        /// [`end_all`]: super::end_all
        pub(super) fn begin() -> Option<Shaking> {
            SHAKING.fetch_add(1, Ordering::SeqCst);
            let counted = Shaking(());
            (!super::ENDING.load(Ordering::SeqCst)).then_some(counted)
        }
    }

    impl Drop for Shaking {
        fn drop(&mut self) {
            SHAKING.fetch_sub(1, Ordering::SeqCst);
        }
    }

    /// `sock` listed, its handshake done. Where the shutdown has begun its
    /// read side is shut by whichever of this and [`shut_reading`] takes
    /// the list's lock second -- here once that ran before, seeing
    /// [`ending`](super::ending) through the lock -- and this connection
    /// ends as those it shut do.
    #[cfg(any(unix, windows))]
    pub(super) fn note(sock: &TcpStream) {
        use super::sock::AsRawFd;
        let mut open = open();
        open.insert(sock.as_raw_fd(), None);
        if super::ending() {
            let _ = sock.shutdown(std::net::Shutdown::Read);
        }
    }

    #[cfg(any(unix, windows))]
    pub(super) fn wake_with(sock: &TcpStream, wake: Waker) {
        use super::sock::AsRawFd;
        if let Some(w) = open().get_mut(&sock.as_raw_fd()) {
            *w = Some(wake);
        }
    }

    #[cfg(any(unix, windows))]
    pub(super) fn forget(sock: &TcpStream) {
        use super::sock::AsRawFd;
        open().remove(&sock.as_raw_fd());
    }

    /// The read side of every open connection shut, and their wakers.
    // A descriptor borrowed as a `TcpStream` to shut it, never closed.
    #[allow(unsafe_code)]
    #[cfg(any(unix, windows))]
    pub(super) fn shut_reading() -> Vec<Waker> {
        use super::sock::FromRawFd;
        let open = open();
        let mut wakers = Vec::new();
        for (fd, wake) in open.iter() {
            // SAFETY: open while it is listed: the `Secured` owning it lets
            // it go (`forget`, in its drop, a panic's unwinding too) under
            // this lock before its `sock` field closes it; `ManuallyDrop`
            // keeps it from closing here.
            let s = std::mem::ManuallyDrop::new(unsafe { TcpStream::from_raw_fd(*fd) });
            let _ = s.shutdown(std::net::Shutdown::Read);
            #[cfg(windows)]
            super::sock::cancel_io(&s);
            wakers.extend(wake.clone());
        }
        wakers
    }

    /// No connection listed nor in its handshake: the count read under the
    /// lock, which a handshake done is listed under before it is let go of.
    #[cfg(any(unix, windows))]
    pub(super) fn none() -> bool {
        let open = open();
        open.is_empty() && SHAKING.load(Ordering::SeqCst) == 0
    }

    #[cfg(not(any(unix, windows)))]
    pub(super) fn note(_: &TcpStream) {}
    #[cfg(not(any(unix, windows)))]
    pub(super) fn forget(_: &TcpStream) {}
}

/// What a client did, looked at without waiting ([`Conn::peer`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Peer {
    /// Nothing arrived -- or, over TLS, records with no plaintext.
    Quiet,
    /// Bytes of a next request wait: the client is there.
    Sent,
    /// Its end -- over TLS its `close_notify` or its end -- with nothing
    /// before it: closed, or half-closed and still reading.
    Ended,
}

/// A socket timeout set, or left where the connection is gone: macOS
/// refuses any option on a socket shut both ways -- a peer's reset does
/// that -- with EINVAL, and a reset or an end may be told as ECONNRESET or
/// ENOTCONN. A read or a write on such a socket returns at once (what is
/// left to read, then the end or the reset), so the timeout has nothing to
/// bound: a timeout set after the peer may have gone, with bytes of its
/// still to read, goes through here, or the bytes are lost to an
/// "Invalid argument". std's own refusal, a zero timeout, carries no OS
/// code. fennec-tls keeps the same rule for its handshakes.
pub fn unless_gone(set: io::Result<()>) -> io::Result<()> {
    match set {
        Err(e)
            if e.raw_os_error().is_some()
                && matches!(
                    e.kind(),
                    io::ErrorKind::InvalidInput
                        | io::ErrorKind::ConnectionReset
                        | io::ErrorKind::NotConnected
                ) =>
        {
            Ok(())
        }
        set => set,
    }
}

/// A served connection. Read and written through `&Conn`, as std reads and
/// writes a `&TcpStream`, so a request's reader and its answers' writer
/// borrow one value.
pub enum Conn {
    Plain(TcpStream),
    /// Boxed: a TLS session is a kilobyte, a plain connection a descriptor.
    #[cfg(feature = "tls")]
    Tls(Box<Secured>),
    #[cfg(not(feature = "tls"))]
    Tls(Secured),
}

impl Conn {
    /// `stream` as a connection: itself where `tls` is `None`, else once
    /// its handshake is done within [`Tls::handshake`], on the calling
    /// thread -- the connection's own -- with the pair its accept loop
    /// handed it ([`Tls::served`]). `None` where it failed, timed out, or
    /// was not TLS: a plain HTTP request is answered 400
    /// ([`PLAIN_TO_TLS`]) in the clear and its connection ended as a
    /// refused one is, other bytes closed on.
    #[inline]
    pub fn open(stream: TcpStream, tls: Option<Served>) -> Option<Conn> {
        match tls {
            None => Some(Conn::Plain(stream)),
            Some(tls) => Conn::secured(stream, tls),
        }
    }

    #[cfg(not(feature = "tls"))]
    fn secured(_: TcpStream, tls: Served) -> Option<Conn> {
        match tls {}
    }

    #[cfg(feature = "tls")]
    #[cold]
    #[inline(never)]
    fn secured(stream: TcpStream, tls: Served) -> Option<Conn> {
        use std::time::Instant;
        let deadline = Instant::now() + tls.handshake;
        // The first byte, looked at before rustls reads it: a handshake's
        // record is 0x16, and a plain request's method a capital letter,
        // which rustls would answer with an alert its client prints as a
        // garbled answer.
        let mut first = [0u8; 1];
        // The client's address, for a failure's line: taken before the
        // handshake, which takes the socket.
        let from = stream.peer_addr().ok();
        let looked = stream
            .set_read_timeout(Some(tls.handshake.max(Duration::from_millis(1))))
            .and_then(|()| stream.peek(&mut first));
        match looked {
            Ok(1) if first[0] == 0x16 => {}
            Ok(1) if first[0].is_ascii_uppercase() => {
                failed(
                    Failed::PlainHttp,
                    from,
                    &"a plain HTTP request, answered 400",
                );
                plain_refused(stream);
                return None;
            }
            Ok(1) => {
                failed(Failed::Protocol, from, &"its first byte is no TLS record's");
                return None;
            }
            Ok(_) => {
                failed(Failed::Closed, from, &"it ended before its first byte");
                return None;
            }
            Err(e) => {
                failed(failure_of(&e), from, &e);
                return None;
            }
        }
        // Counted from its record's first byte until it is listed, so the
        // one shutdown waits for its handshake ([`open::Shaking`]); none
        // begun once that is ending, its socket closed before a byte of
        // ours. Not before the peek: a connection that has sent nothing --
        // a scan, a balancer's connection made ahead -- would hold every
        // shutdown for the whole grace, and the server, having written
        // nothing, leaves its client no session to cut.
        let shaking = open::Shaking::begin()?;
        let left = deadline.saturating_duration_since(Instant::now());
        let tls = match tls.server.accept_within(stream, left) {
            Ok(t) => t,
            Err(e) => {
                let why = match &e {
                    fennec_tls::Error::Io(io) => failure_of(io),
                    fennec_tls::Error::Alert(_) => Failed::Alert,
                    _ => Failed::Protocol,
                };
                failed(why, from, &e);
                return None;
            }
        };
        // The session's own handle: what is set through it bounds the
        // session's reads and writes ([`Secured`]).
        let sock = tls.socket();
        open::note(&sock);
        drop(shaking);
        Some(Conn::Tls(Box::new(Secured {
            tls: RefCell::new(tls),
            sock,
            quiet: Cell::new(false),
        })))
    }

    /// The socket beneath: for a `poll`, an option or an address, never
    /// for reading or writing past a TLS session. Over TLS the session's
    /// own handle, so an option set through it bounds the session's reads
    /// and writes ([`Secured`]).
    #[inline]
    pub fn socket(&self) -> &TcpStream {
        match self {
            Conn::Plain(s) => s,
            #[cfg(feature = "tls")]
            Conn::Tls(t) => &t.sock,
            #[cfg(not(feature = "tls"))]
            Conn::Tls(t) => match *t {},
        }
    }

    pub fn is_tls(&self) -> bool {
        matches!(self, Conn::Tls(_))
    }

    #[inline]
    pub fn set_read_timeout(&self, d: Option<Duration>) -> io::Result<()> {
        self.socket().set_read_timeout(d)
    }

    #[inline]
    pub fn set_write_timeout(&self, d: Option<Duration>) -> io::Result<()> {
        self.socket().set_write_timeout(d)
    }

    #[inline]
    pub fn set_nonblocking(&self, on: bool) -> io::Result<()> {
        self.socket().set_nonblocking(on)
    }

    #[inline]
    pub fn peer_addr(&self) -> io::Result<SocketAddr> {
        self.socket().peer_addr()
    }

    #[inline]
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.socket().local_addr()
    }

    /// Whether the client is gone while its request is held, looked at
    /// without waiting: its end arrived with nothing before it. A plain
    /// socket is peeked; a TLS one takes in what arrived, so a
    /// `close_notify` -- bytes, to a peek -- reads as the end it is. A
    /// reset reads as not gone, as before: the answer's write finds it.
    pub fn gone(&self) -> bool {
        match self {
            Conn::Plain(s) => {
                if s.set_nonblocking(true).is_err() {
                    return false;
                }
                let closed = matches!(s.peek(&mut [0u8; 1]), Ok(0));
                let _ = s.set_nonblocking(false);
                closed
            }
            #[cfg(feature = "tls")]
            Conn::Tls(t) => matches!(t.tls.borrow_mut().peer_gone(), Ok(true)),
            #[cfg(not(feature = "tls"))]
            Conn::Tls(t) => match *t {},
        }
    }

    /// What the client did, looked at without waiting: the router's watch
    /// of a held request's client once its socket polls readable
    /// (`fennec_shard::upstream`). Over TLS what arrived is read as TLS, so
    /// a `close_notify` is the end it is -- a peek at the socket took its
    /// record for bytes of a next request, and the router stopped watching
    /// a client that had ended. An error is a reset, or a record the
    /// session refused: nobody is left to answer.
    pub fn peer(&self) -> io::Result<Peer> {
        match self {
            Conn::Plain(s) => {
                s.set_nonblocking(true)?;
                let seen = s.peek(&mut [0u8; 1]);
                s.set_nonblocking(false)?;
                match seen {
                    Ok(0) => Ok(Peer::Ended),
                    Ok(_) => Ok(Peer::Sent),
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(Peer::Quiet),
                    Err(e) => Err(e),
                }
            }
            #[cfg(feature = "tls")]
            Conn::Tls(t) => Ok(match t.tls.borrow_mut().peer()? {
                fennec_tls::Peer::Quiet => Peer::Quiet,
                fennec_tls::Peer::Sent => Peer::Sent,
                fennec_tls::Peer::Ended => Peer::Ended,
            }),
            #[cfg(not(feature = "tls"))]
            Conn::Tls(t) => match *t {},
        }
    }

    /// Writes `buf` on a non-blocking socket, and where the socket would
    /// block, `hold()` is taken -- a stream marking itself held, which no
    /// durable write waits for -- and the write finished blocking. Over
    /// TLS the plaintext is taken into records at once and only their
    /// sending can block, so it is that which is finished under the hold.
    pub fn write_or_hold<G>(&self, buf: &[u8], hold: impl FnOnce() -> G) -> io::Result<usize> {
        match self {
            // The blocking write's timeout is the stream's bound, counted
            // as an answer's is ([`stalled`]); the first, not blocking,
            // would block as often as its client is behind.
            Conn::Plain(s) => match (&*s).write(buf) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    let _held = hold();
                    s.set_nonblocking(false)?;
                    let r = (&*s).write(buf).map_err(stalled);
                    s.set_nonblocking(true)?;
                    r
                }
                r => r,
            },
            #[cfg(feature = "tls")]
            Conn::Tls(t) => t.noted((|| {
                let mut tls = t.tls.borrow_mut();
                let n = tls.write(buf)?;
                if tls.has_unsent() {
                    let _held = hold();
                    t.sock.set_nonblocking(false)?;
                    let r = tls.flush().map_err(stalled);
                    t.sock.set_nonblocking(true)?;
                    r?;
                }
                Ok(n)
            })()),
            #[cfg(not(feature = "tls"))]
            Conn::Tls(t) => match *t {},
        }
    }

    /// Ends a connection whose request was refused before it was read
    /// whole, once its answer went out: as [`crate::accept::end_refused`]
    /// ends a plain one, a TLS one after its `close_notify`.
    pub fn end_refused(self) {
        match self {
            Conn::Plain(s) => crate::accept::end_refused(s),
            #[cfg(feature = "tls")]
            Conn::Tls(t) => {
                let sock = Arc::clone(&t.sock);
                let closed = t.tls.borrow_mut().close().is_ok();
                t.quiet.set(true);
                drop(t);
                // The session gone, this is the socket's last handle: the
                // socket itself, read off as a plain refusal's is.
                if let (true, Ok(sock)) = (closed, Arc::try_unwrap(sock)) {
                    crate::accept::end_refused(sock);
                }
            }
            #[cfg(not(feature = "tls"))]
            Conn::Tls(t) => match t {},
        }
    }

    /// Ends what this connection sends with no `close_notify`: what went
    /// out stops short of what was meant -- the router relaying a stream
    /// its node broke off -- and the client is to read it so. Plain, a
    /// TCP end is all there is.
    pub fn cut(&self) {
        #[cfg(feature = "tls")]
        if let Conn::Tls(t) = self {
            t.quiet.set(true);
        }
    }

    /// `wake` called at the one shutdown ([`end_all`]): a stream waiting on
    /// something other than its socket -- a hub's changes, a feed's writes
    /// -- is woken to look at [`ending`], and ends, its `close_notify`
    /// sent. A plain connection is let be: no end of TLS to send.
    pub fn on_ending(&self, wake: impl Fn() + Send + Sync + 'static) {
        #[cfg(all(feature = "tls", any(unix, windows)))]
        if let Conn::Tls(t) = self {
            open::wake_with(&t.sock, Arc::new(wake));
        }
        #[cfg(not(all(feature = "tls", any(unix, windows))))]
        let _ = wake;
    }
}

/// `--header-timeout`'s default: a request's time from its first byte,
/// before what its bytes earn ([`MIN_RATE`]), as a handshake has
/// [`HANDSHAKE`].
pub const HEADER_TIMEOUT: Duration = Duration::from_secs(10);

/// `--write-timeout`'s default: the longest a write of an answer waits for
/// its client to take any of it (`SO_SNDTIMEO`), as a stream's does
/// (`Config::stream_write_timeout`). The write that filled the socket's
/// buffers returns what went in once it has waited so long, and the next,
/// taking nothing, fails: a client that reads nothing is let go within
/// twice this.
pub const WRITE_TIMEOUT: Duration = Duration::from_secs(30);

/// The least a request comes at, in bytes a second: from its first byte,
/// each that many bytes -- its head's and its body's alike -- earn it a
/// second more past `--header-timeout`, as Apache's `mod_reqtimeout` earns
/// a request's (`MinRate`), at twice its floor of 500. A slow link's
/// upload is far above it -- 32 kbit/s is near 4 KiB a second -- and a
/// trickle far below. A head, 64 KiB at most
/// ([`crate::http::MAX_HEADER_BYTES`]), is whole within 74 s of its first
/// byte so. Where a request's first 64 KiB earned nothing, a 100 KiB write
/// from such a link was cut at ten seconds: it had to come at 6.4 KiB a
/// second.
pub const MIN_RATE: u64 = 1024;

/// A served connection's reader, each request read in time
/// ([`Paced::waiting`] before it): the wait for its first byte bounded by
/// the idle timeout, a read at a time, as before; from that byte the
/// request, head and body, within `--header-timeout` (`within`) and a
/// second more for every [`MIN_RATE`] bytes come -- a deadline growing as
/// the bytes come, so a client keeping the rate is never cut, however long
/// its request. A client trickling a head or a body a byte inside the idle
/// timeout held its thread and its `--max-connections` slot as long as it
/// liked: the idle timeout bounded each read, never a request. A request
/// its first read takes whole -- head and body in what one read of the
/// `BufReader`'s 8 KiB buffer brings -- or a next one in the buffer already
/// pays nothing for it: the clock is read and the socket's timeout set by
/// a read past a request's first alone, and the idle timeout set again
/// only at the next request's first read. A request's time runs from its
/// second read, at once after its first, which returned as its first bytes
/// came; over TLS, where a first record may come in parts, from that
/// record's first part (`fennec_tls::TlsStream::read_by`, which holds a
/// record in parts to the same bound: rustls reads the socket again inside
/// one read until a record is whole). A request cut, and a write timed
/// out, is counted by why ([`Timeout`]).
pub struct Paced<'a> {
    conn: &'a Conn,
    idle: Option<Duration>,
    within: Option<Duration>,
    pace: Pace,
    /// Bytes of the request read since its first.
    came: u64,
    /// The read timeout this reader set for the request it reads; `None`
    /// while the idle timeout stands.
    set: Option<Duration>,
}

#[derive(Clone, Copy)]
enum Pace {
    /// Before the request's first byte.
    Waiting,
    /// Its first bytes read, its clock not started: read on from the
    /// buffer, a request reads the clock never.
    Begun,
    /// Its time runs out here, before what its bytes earned: its first
    /// byte's moment and `--header-timeout`. `None`: past what `Instant`
    /// can name, no bound.
    Due(Option<std::time::Instant>),
}

impl<'a> Paced<'a> {
    /// `conn` read with `idle` the wait for a request and `within` its
    /// time before its bytes earn more (`None`, the idle timeout's a read
    /// alone, as before); the socket's read timeout is `idle` as it comes.
    pub fn new(conn: &'a Conn, idle: Option<Duration>, within: Option<Duration>) -> Paced<'a> {
        Paced {
            conn,
            idle,
            within,
            pace: Pace::Waiting,
            came: 0,
            set: None,
        }
    }

    /// The next request is to be read: its first byte waited for under the
    /// idle timeout.
    #[inline]
    pub fn waiting(&mut self) {
        self.pace = Pace::Waiting;
    }

    /// The idle timeout back, where a request's reads set another.
    #[cold]
    fn untimed(&mut self) -> io::Result<()> {
        self.set = None;
        unless_gone(self.conn.set_read_timeout(self.idle))
    }

    /// A read past a request's first, by the time its bytes earn.
    #[inline(never)]
    fn timed(&mut self, buf: &mut [u8], within: Duration) -> io::Result<usize> {
        use std::time::Instant;
        let due = match self.pace {
            Pace::Due(due) => due,
            // The request's second read, at once after its first, which
            // returned as its first bytes came: its time starts here.
            _ => {
                let due = Instant::now().checked_add(within);
                self.pace = Pace::Due(due);
                due
            }
        };
        loop {
            let now = Instant::now();
            // A bound past what the clock can name -- a timeout of
            // centuries, which `+` would panic at -- is none.
            let by = due.and_then(|due| due.checked_add(earned(self.came)));
            let left = by.map(|by| by.saturating_duration_since(now));
            if left == Some(Duration::ZERO) {
                return Err(cut());
            }
            // A silence past the idle timeout ends a request part way, as
            // it did before: the wait is the idle timeout, set already,
            // where it is the nearer bound, else the time left -- set where
            // a wait could run past `by` by more than an eighth of
            // `--header-timeout`, or where the time left grew well past the
            // wait set, the request's bytes having earned it more.
            let near = left.filter(|&left| self.idle.is_none_or(|idle| left < idle));
            match near {
                None if self.set.is_some() => self.untimed()?,
                None => {}
                Some(left)
                    if self.set.is_none_or(|set| {
                        set > left.saturating_add(within / 8) || set < left / 2
                    }) =>
                {
                    // A zero timeout is refused by the socket, and is
                    // "forever" to the kernel.
                    unless_gone(
                        self.conn
                            .set_read_timeout(Some(left.max(Duration::from_millis(1)))),
                    )?;
                    self.set = Some(left);
                }
                Some(_) => {}
            }
            let got = match self.conn {
                Conn::Plain(s) => (&*s).read(buf),
                // A record in parts by the nearer bound too: the request's,
                // the record's bytes earning as they come, as a plain
                // request's do; where the idle timeout is nearer, whole
                // within it, a silence's, earning nothing.
                #[cfg(feature = "tls")]
                Conn::Tls(t) => {
                    let (until, rate) = match near {
                        Some(_) => (by, MIN_RATE),
                        None => (self.idle.and_then(|idle| now.checked_add(idle)), 0),
                    };
                    let mut tls = t.tls.borrow_mut();
                    match until {
                        Some(until) => tls.read_by(buf, &mut fennec_tls::By::At(until), rate),
                        None => tls.read(buf),
                    }
                }
                #[cfg(not(feature = "tls"))]
                Conn::Tls(t) => match *t {},
            };
            match got {
                Ok(n) => {
                    self.came += n as u64;
                    return Ok(n);
                }
                // The time left ran out: `by` looked at again. The idle
                // timeout's is the silence that ends a request, as before.
                Err(e) if self.set.is_some() && timed_out(&e) => {}
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(silent(e)),
            }
        }
    }

    /// A request's first read over TLS: a record that comes in parts is
    /// held to the request's time, which starts at its first part -- the
    /// clock read there by `read_by`, never where the record came whole --
    /// its bytes earning as they come. Started at the second read, as a
    /// plain request's is, a first record trickled for nine seconds earned
    /// nine more. One not whole in its time is cut before a byte of the
    /// request was read: its connection ends with nothing written, as a
    /// silence before a request's first byte does.
    #[cfg(feature = "tls")]
    fn first_record(
        &mut self,
        tls: &RefCell<fennec_tls::TlsStream>,
        buf: &mut [u8],
        within: Duration,
    ) -> io::Result<usize> {
        let mut by = fennec_tls::By::Within(within);
        let read = tls.borrow_mut().read_by(buf, &mut by, MIN_RATE);
        let begun = match by {
            fennec_tls::By::At(due) => Some(due),
            fennec_tls::By::Within(_) => None,
        };
        match read {
            Ok(n) if n > 0 => {
                self.pace = begun.map_or(Pace::Begun, |due| Pace::Due(Some(due)));
                self.came = n as u64;
                Ok(n)
            }
            Err(e) if begun.is_some() && timed_out(&e) => Err(cut()),
            read => read,
        }
    }
}

impl Read for Paced<'_> {
    #[inline]
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let first = matches!(self.pace, Pace::Waiting);
        if let (false, Some(within)) = (first, self.within) {
            return self.timed(buf, within);
        }
        if self.set.is_some() {
            self.untimed()?;
        }
        let conn = self.conn;
        let read = match conn {
            Conn::Plain(s) => (&*s).read(buf),
            // `within` is `None` here past a first read.
            #[cfg(feature = "tls")]
            Conn::Tls(t) => match self.within {
                Some(within) => return self.first_record(&t.tls, buf, within),
                None => t.tls.borrow_mut().read(buf),
            },
            #[cfg(not(feature = "tls"))]
            Conn::Tls(t) => match *t {},
        };
        match read {
            Ok(n) => {
                if n > 0 && first {
                    self.pace = Pace::Begun;
                    self.came = n as u64;
                }
                Ok(n)
            }
            // The wait for a request's first byte.
            Err(e) if first => Err(e),
            // Past it, with no `--header-timeout`: a silence part way.
            Err(e) => Err(silent(e)),
        }
    }
}

/// What `came` bytes of a request earn it past `--header-timeout`: a
/// second each [`MIN_RATE`].
#[inline]
fn earned(came: u64) -> Duration {
    Duration::from_millis(came.saturating_mul(1000) / MIN_RATE)
}

/// Whether `e` is a socket's timeout run out: EAGAIN, or Windows' own.
#[inline]
fn timed_out(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
    )
}

/// A request not whole in its time ([`Timeout::Header`]), counted: the
/// error its read ends with, a 408 -- before a byte of it, the end.
#[cold]
#[inline(never)]
fn cut() -> io::Error {
    crate::metrics::timed_out(Timeout::Header);
    io::Error::new(io::ErrorKind::TimedOut, "the request was not sent in time")
}

/// `e`, a read's past a request's first byte: a timeout is the idle
/// timeout's, the silence that ends a request part way
/// ([`Timeout::Idle`]), counted.
#[cold]
#[inline(never)]
fn silent(e: io::Error) -> io::Error {
    if timed_out(&e) {
        crate::metrics::timed_out(Timeout::Idle);
    }
    e
}

/// `e`, a write's to a served connection: a timeout is a client that took
/// nothing for `--write-timeout`, or a stream's own bound
/// ([`Timeout::Write`]), counted -- the connection ends at it. Its socket
/// is blocking, a write's `WouldBlock` the timeout's: a stream writing
/// without blocking does so through [`Conn::write_or_hold`].
#[cold]
#[inline(never)]
fn stalled(e: io::Error) -> io::Error {
    if timed_out(&e) {
        crate::metrics::timed_out(Timeout::Write);
    }
    e
}

/// Why a served connection was ended for its client's slowness, as
/// `reason` labels it in `/_metrics` (`fennec_client_timeouts_total`,
/// `fennec_router_client_timeouts_total`): the bound it ran past, named by
/// its flag. A connection silent between requests is closed uncounted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Timeout {
    /// `--header-timeout`: a request not whole in its time ([`Paced`]),
    /// answered 408 -- or, a first record over TLS not whole before a byte
    /// of the request was read, ended with nothing written.
    Header = 0,
    /// `--idle-timeout`: a request silent part way, answered 408.
    Idle = 1,
    /// `--write-timeout`: a write its client took nothing of -- a stream's
    /// by its own bound -- the connection ended at it.
    Write = 2,
}

/// [`Timeout`] as `reason` labels it, in its order.
pub const TIMEOUTS: [(Timeout, &str); 3] = [
    (Timeout::Header, "header"),
    (Timeout::Idle, "idle"),
    (Timeout::Write, "write"),
];

/// Why a connection to an HTTPS listener ended before its handshake did,
/// as `reason` labels it in `/_metrics` (`fennec_tls_handshakes_failed_total`,
/// `fennec_router_tls_handshakes_failed_total`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failed {
    /// No handshake within [`Tls::handshake`]: a client trickling or
    /// stalled.
    Timeout = 0,
    /// The client ended or reset it first: a TCP probe (a load balancer's
    /// check, a scan) among them.
    Closed = 1,
    /// The client ended it with an alert: most often its refusal of the
    /// certificate (`unknown_ca`, `bad_certificate`).
    Alert = 2,
    /// Bytes that are not TLS, a record out of the protocol, or nothing in
    /// common -- versions, cipher suites, ALPN (a client offering `h2`
    /// alone).
    Protocol = 3,
    /// A plain HTTP request, answered 400 ([`PLAIN_TO_TLS`]).
    PlainHttp = 4,
}

/// [`Failed`] as `reason` labels it, in its order.
pub const FAILURES: [(Failed, &str); 5] = [
    (Failed::Timeout, "timeout"),
    (Failed::Closed, "closed"),
    (Failed::Alert, "alert"),
    (Failed::Protocol, "protocol"),
    (Failed::PlainHttp, "plain_http"),
];

#[allow(clippy::declare_interior_mutable_const)]
const ZERO: AtomicU64 = AtomicU64::new(0);

/// Handshakes failed, by [`Failed`]: the process's, a node's and the
/// router's alike, as [`crate::accept`]'s refusals are. One counter for
/// every connection's thread, not a shard each as a request's counts are:
/// a failure is a connection's once, after a handshake's milliseconds.
static FAILED: [AtomicU64; 5] = [ZERO; 5];

/// When a failed handshake was last said in the log, a moment of the
/// monotonic clock.
#[cfg(feature = "tls")]
static SAID: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);

/// How many handshakes failed for `why`.
pub fn handshakes_failed(why: Failed) -> u64 {
    FAILED[why as usize].load(Ordering::Relaxed)
}

/// What `e`, a socket's error before the handshake ended, says of it: a
/// timeout, or the client gone.
#[cfg(feature = "tls")]
fn failure_of(e: &io::Error) -> Failed {
    match e.kind() {
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => Failed::Timeout,
        _ => Failed::Closed,
    }
}

/// Counts a handshake that failed, and says it in the log a minute apart
/// at most: a flood of them -- a scan, a client with the wrong CA -- is a
/// line a minute, not a line each, `/_metrics` counting each by reason. The
/// line names the client's address and what failed, never a byte of the
/// key or of what the client sent; no request is begun, so it carries no
/// request id.
#[cfg(feature = "tls")]
#[cold]
#[inline(never)]
fn failed(why: Failed, from: Option<SocketAddr>, what: &dyn std::fmt::Display) {
    FAILED[why as usize].fetch_add(1, Ordering::Relaxed);
    let due = {
        let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
        let now = std::time::Instant::now();
        let due = said.is_none_or(|at| now.duration_since(at) >= Duration::from_secs(60));
        if due {
            *said = Some(now);
        }
        due
    };
    if due {
        let reason = FAILURES[why as usize].1;
        let from = from.map_or_else(|| "?".into(), |a| a.to_string());
        crate::log!(
            "a TLS handshake from {from} failed ({reason}): {what} (said a minute apart at \
             most; /_metrics counts each by reason)"
        );
    }
}

/// A plain HTTP request to an HTTPS listener: answered 400 in the clear,
/// on the connection's own thread, and ended as a refused connection is,
/// so its client reads the answer rather than a reset.
#[cfg(feature = "tls")]
fn plain_refused(mut stream: TcpStream) {
    crate::request_id::begin(None);
    let answered = crate::http::Response::error(400, PLAIN_TO_TLS)
        .write(&mut stream, false, false)
        .is_ok();
    crate::request_id::end();
    if answered {
        crate::accept::end_refused(stream);
    }
}

impl Read for &Conn {
    #[inline]
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match *self {
            Conn::Plain(s) => (&*s).read(buf),
            #[cfg(feature = "tls")]
            Conn::Tls(t) => t.tls.borrow_mut().read(buf),
            #[cfg(not(feature = "tls"))]
            Conn::Tls(t) => match *t {},
        }
    }
}

/// A write that timed out is counted ([`stalled`]): one look at the
/// result, its error alone going further.
impl Write for &Conn {
    #[inline]
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match *self {
            Conn::Plain(s) => (&*s).write(buf),
            #[cfg(feature = "tls")]
            Conn::Tls(t) => t.noted(t.tls.borrow_mut().write(buf)),
            #[cfg(not(feature = "tls"))]
            Conn::Tls(t) => match *t {},
        }
        .map_err(stalled)
    }

    /// Plain, one `writev`; over TLS the slices are one plaintext, a small
    /// answer one record, and the records one `writev`.
    #[inline]
    fn write_vectored(&mut self, bufs: &[IoSlice<'_>]) -> io::Result<usize> {
        match *self {
            Conn::Plain(s) => (&*s).write_vectored(bufs),
            #[cfg(feature = "tls")]
            Conn::Tls(t) => t.noted(t.tls.borrow_mut().write_vectored(bufs)),
            #[cfg(not(feature = "tls"))]
            Conn::Tls(t) => match *t {},
        }
        .map_err(stalled)
    }

    #[inline]
    fn flush(&mut self) -> io::Result<()> {
        match *self {
            Conn::Plain(_) => Ok(()),
            #[cfg(feature = "tls")]
            Conn::Tls(t) => t.noted(t.tls.borrow_mut().flush()).map_err(stalled),
            #[cfg(not(feature = "tls"))]
            Conn::Tls(t) => match *t {},
        }
    }
}

// A socket as `open` keys it: std's descriptor traits on Unix, and on
// Windows their stand-ins over a `SOCKET` (docs/design/windows.md, 7g).
// Below the code a Unix build compiles, so its lines -- a panic's location
// among them -- stay where they were.
#[cfg(all(feature = "tls", unix))]
use std::os::fd as sock;
#[cfg(all(feature = "tls", windows))]
#[path = "conn/windows.rs"]
mod sock;
#[cfg(all(feature = "tls", windows))]
use sock::warn_if_open;

#[cfg(test)]
mod tests {
    use super::open_to;

    /// A key open to more than its owner is told, by PostgreSQL's rule:
    /// its owner's alone, or its group's to read where root owns it.
    #[test]
    fn a_key_open_beyond_its_owner_is_told() {
        assert_eq!(open_to(0o100600, 1000), None);
        assert_eq!(open_to(0o100400, 1000), None);
        assert_eq!(open_to(0o100640, 0), None);
        assert_eq!(open_to(0o100640, 1000), Some("its group"));
        assert_eq!(open_to(0o100660, 0), Some("its group"));
        assert_eq!(open_to(0o100644, 0), Some("every user"));
        assert_eq!(open_to(0o100444, 1000), Some("every user"));
    }

    /// Over TLS a connection's socket is its session's own handle, so what
    /// is set through it -- the idle timeout, `--write-timeout`, a mode --
    /// bounds the session's reads and writes. A `dup` in its place passes
    /// every timing test on Linux and macOS, where both handles share one
    /// file description, and bounded none of the session's reads on Windows
    /// (docs/design/http.md#slow-clients): the handles' numbers tell it on
    /// every platform.
    #[cfg(all(feature = "tls", any(unix, windows)))]
    #[test]
    fn a_tls_connections_socket_is_its_sessions_own_handle() {
        use super::sock::AsRawFd;
        use super::{Conn, Tls};
        use std::net::{TcpListener, TcpStream};
        use std::path::Path;
        use std::time::Duration;

        let certs = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/certs");
        let tls =
            Tls::from_pem_files(&certs.join("server.pem"), &certs.join("server.key")).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let ca = certs.join("ca.pem");
        let (done, wait) = std::sync::mpsc::channel::<()>();
        let client = std::thread::spawn(move || {
            let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
            let _s = fennec_tls::Client::trusting_pem_file(&ca)
                .unwrap()
                .alpn(&[b"http/1.1"])
                .dial(s, "localhost")
                .unwrap();
            // Held open until the server's side was looked at.
            let _ = wait.recv_timeout(Duration::from_secs(30));
        });
        let (stream, _) = listener.accept().unwrap();
        let conn = Conn::open(stream, Some(tls.served())).expect("a handshake done");
        let Conn::Tls(t) = &conn else {
            panic!("a connection over TLS opened plain")
        };
        assert_eq!(
            conn.socket().as_raw_fd(),
            t.tls.borrow().get_ref().as_raw_fd()
        );
        done.send(()).unwrap();
        client.join().unwrap();
    }
}
