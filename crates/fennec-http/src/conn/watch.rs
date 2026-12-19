//! A stream's client watched while the stream waits for its next event:
//! its end seen as it comes, not at the stream's next write
//! (docs/design/http.md, "Closed streams").
//!
//! A stream's thread waits on its hub's `Condvar` between events
//! (`sse::serve`), and a socket wakes no `Condvar`: a client that closed
//! its stream was found at the next write to it, a keep-alive line
//! `--http-keepalive` (20 s) after the last, and its thread and its place
//! in its tenant's quota of streams were held till then -- 61 s through a
//! router (examples/collab, gap 21), a third replica told `quota:
//! "streams"` and backing off to 18.5 s between its tries meanwhile. One
//! thread, the watcher, `poll`s the sockets of every waiting stream of the
//! process; a socket that moves -- its end, its reset, bytes -- is taken
//! out of the `poll`, its stream's flag set and its stream woken
//! ([`Watch::moved`]), and the stream looks at its client without waiting
//! on its own thread (`Conn::peer`, which reads a TLS session's records):
//! its end or its reset ends the stream, bytes of a next request leave it
//! watched no more, and records with no plaintext watch it again.
//!
//! Nothing wakes the watcher but a socket or a stream: its `poll` has no
//! timeout, and a stream that begins, ends or is watched again rings its
//! bell -- a pipe; on Windows, whose `WSAPoll` takes sockets alone, a
//! loopback datagram -- for it to `poll` the list again. A socket is out
//! of the `poll` before it closes: a stream that ends while a `poll` holds
//! its descriptor waits that `poll` out ([`Watch`]'s drop), or the number,
//! taken by the next connection, would be watched in its stead.
//!
//! [`either`] is the router's half: its stream's thread waits on the
//! node's socket and its client's together, as it relays.

use std::io;
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};

/// A stream's client, watched for as long as this lives
/// ([`Watch::on`]). Dropped before the socket closes, and taken out of
/// the watcher's `poll` by then.
pub struct Watch {
    /// Its entry in the watcher's list: `None` where no watcher could be
    /// had -- no thread, no bell, a system with no `poll` here -- and the
    /// stream's end is found at its next write, as before.
    entry: Option<(&'static Watcher, u64)>,
    moved: Arc<AtomicBool>,
}

/// What a watched client did, woken: the flag a wait looks at.
type Wake = Arc<dyn Fn() + Send + Sync>;

impl Watch {
    /// `conn`'s socket watched: once it moves, the flag is set
    /// ([`Watch::flag`]) and `wake` called, on the watcher's thread, with
    /// no lock of the watcher's held -- the stream's hub woken.
    pub fn on(conn: &super::Conn, wake: impl Fn() + Send + Sync + 'static) -> Watch {
        let moved = Arc::new(AtomicBool::new(false));
        let entry = watcher().and_then(|w| {
            let id = w.watch(sys::raw(conn.socket()), Arc::clone(&moved), Arc::new(wake))?;
            Some((w, id))
        });
        Watch { entry, moved }
    }

    /// Set by the watcher as the socket moves, before it wakes the stream:
    /// what a wait reads under the lock its waker takes, so a move before
    /// the wait begins is not slept through.
    #[inline]
    pub fn flag(&self) -> &AtomicBool {
        &self.moved
    }

    /// Whether the socket moved since this was last asked. A socket that
    /// moved is out of the `poll` until [`Watch::again`].
    #[inline]
    pub fn moved(&self) -> bool {
        self.moved.load(Ordering::Relaxed) && self.moved.swap(false, Ordering::SeqCst)
    }

    /// The socket watched again: what moved it was looked at and is not
    /// the client's end -- records with no plaintext, taken in.
    pub fn again(&self) {
        if let Some((w, id)) = self.entry {
            w.again(id);
        }
    }

    /// Whether a watcher watches it: not where none could be had.
    pub fn watched(&self) -> bool {
        self.entry.is_some()
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        if let Some((w, id)) = self.entry {
            w.forget(id);
        }
    }
}

/// The process's watcher, begun on the first stream; `None` where it
/// could not be (no thread, no bell), asked again at the next stream.
fn watcher() -> Option<&'static Watcher> {
    static WATCHER: OnceLock<&'static Watcher> = OnceLock::new();
    static BEGINNING: Mutex<()> = Mutex::new(());
    if let Some(w) = WATCHER.get() {
        return Some(w);
    }
    let _one = BEGINNING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(w) = WATCHER.get() {
        return Some(w);
    }
    let (bell, ear) = sys::bell().ok()?;
    // Leaked: the process's for as long as it runs, as its thread is.
    let w: &'static Watcher = Box::leak(Box::new(Watcher {
        list: Mutex::new(List::default()),
        done: Condvar::new(),
        bell,
        rung: AtomicBool::new(false),
    }));
    // Its stack holds a loop's frame alone, the descriptors on the heap.
    std::thread::Builder::new()
        .name("fennec-watch".into())
        .stack_size(64 << 10)
        .spawn(move || w.run(ear))
        .ok()?;
    let _ = WATCHER.set(w);
    Some(w)
}

struct Watcher {
    list: Mutex<List>,
    /// A round of the `poll` ended: what a stream ending waits for.
    done: Condvar,
    bell: sys::Bell,
    /// The bell rang and the watcher has not heard it yet: a ring then
    /// writes nothing, so a byte or two wait at most and the pipe never
    /// fills. Cleared once the bell is read off, before the list is read
    /// again: a ring that found it set was made after a change the next
    /// read of the list sees.
    rung: AtomicBool,
}

#[derive(Default)]
struct List {
    entries: Vec<Entry>,
    next: u64,
    /// The `poll`'s rounds, one under way while `polling`.
    round: u64,
    polling: bool,
    /// The watcher's `poll` failed and its thread ended: nothing is
    /// watched, and a stream's end is found at its next write.
    gone: bool,
}

struct Entry {
    id: u64,
    socket: sys::Raw,
    /// In the next `poll`: not once it moved, until watched again.
    armed: bool,
    /// The round whose `poll` took the socket in.
    polled: u64,
    moved: Arc<AtomicBool>,
    wake: Wake,
}

impl Watcher {
    fn lock(&self) -> MutexGuard<'_, List> {
        self.list.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn ring(&self) {
        if !self.rung.swap(true, Ordering::SeqCst) {
            self.bell.ring();
        }
    }

    fn watch(&self, socket: sys::Raw, moved: Arc<AtomicBool>, wake: Wake) -> Option<u64> {
        let mut l = self.lock();
        if l.gone {
            return None;
        }
        let id = l.next;
        l.next += 1;
        l.entries.push(Entry {
            id,
            socket,
            armed: true,
            polled: u64::MAX,
            moved,
            wake,
        });
        drop(l);
        self.ring();
        Some(id)
    }

    fn again(&self, id: u64) {
        let mut l = self.lock();
        if let Some(e) = l.entries.iter_mut().find(|e| e.id == id) {
            e.armed = true;
        }
        drop(l);
        self.ring();
    }

    /// The entry out of the list, and out of the `poll` under way where
    /// that holds its socket: the stream waits that round out, for its
    /// socket to close after it.
    fn forget(&self, id: u64) {
        let mut l = self.lock();
        let Some(i) = l.entries.iter().position(|e| e.id == id) else {
            return;
        };
        let e = l.entries.swap_remove(i);
        if !(l.polling && e.polled == l.round) {
            return;
        }
        let round = l.round;
        self.ring();
        while l.round == round && !l.gone {
            l = self.done.wait(l).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// The watcher's thread: a `poll` of the bell and of every armed
    /// socket, with no timeout, again and again.
    fn run(&'static self, ear: sys::Ear) {
        // A panic, or a `poll` that failed, ends the watching, never a
        // stream waiting to end: each is let go.
        struct Ending(&'static Watcher);
        impl Drop for Ending {
            fn drop(&mut self) {
                let mut l = self.0.lock();
                l.gone = true;
                l.polling = false;
                self.0.done.notify_all();
            }
        }
        let _ending = Ending(self);
        let mut fds = Vec::new();
        let mut ids = Vec::new();
        let mut woken: Vec<Wake> = Vec::new();
        loop {
            {
                let mut l = self.lock();
                fds.clear();
                ids.clear();
                fds.push(sys::PollFd::reading(ear.raw()));
                let round = l.round;
                for e in l.entries.iter_mut().filter(|e| e.armed) {
                    e.polled = round;
                    fds.push(sys::PollFd::reading(e.socket));
                    ids.push(e.id);
                }
                l.polling = true;
            }
            let polled = sys::poll(&mut fds, None);
            {
                let mut l = self.lock();
                if polled.is_ok() {
                    for (fd, &id) in fds[1..].iter().zip(&ids) {
                        if !fd.moved() {
                            continue;
                        }
                        if let Some(e) = l.entries.iter_mut().find(|e| e.id == id) {
                            e.armed = false;
                            e.moved.store(true, Ordering::SeqCst);
                            woken.push(Arc::clone(&e.wake));
                        }
                    }
                }
                l.polling = false;
                l.round = l.round.wrapping_add(1);
                self.done.notify_all();
            }
            match &polled {
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => {
                    crate::log!(
                        "the watch of streams' clients stopped: its poll failed ({e}); a stream \
                         its client closed is let go at its next keep-alive line"
                    );
                    return;
                }
            }
            for wake in woken.drain(..) {
                wake();
            }
            if polled.is_ok() && fds[0].moved() {
                ear.drain();
                self.rung.store(false, Ordering::SeqCst);
            }
        }
    }
}

/// Waits, with no bound, until `a` or `b` has something to read -- bytes,
/// its end, its reset: whether each has. The router's relay of a stream
/// waits so on its node and its client together. An error where no `poll`
/// is declared, which the caller takes for no watch.
pub fn either(a: &TcpStream, b: &TcpStream) -> io::Result<(bool, bool)> {
    let mut fds = [
        sys::PollFd::reading(sys::raw(a)),
        sys::PollFd::reading(sys::raw(b)),
    ];
    sys::poll(&mut fds, None)?;
    Ok((fds[0].moved(), fds[1].moved()))
}

// `poll`, declared by hand: the crate takes no `libc`.
#[allow(unsafe_code)]
#[cfg(any(target_os = "linux", target_os = "android", target_vendor = "apple"))]
mod sys {
    use std::io::{self, PipeReader, PipeWriter, Read, Write};
    use std::net::TcpStream;
    use std::os::fd::{AsRawFd, RawFd};
    use std::time::Duration;

    pub type Raw = RawFd;

    pub fn raw(s: &TcpStream) -> Raw {
        s.as_raw_fd()
    }

    #[repr(C)]
    pub struct PollFd {
        fd: i32,
        events: i16,
        revents: i16,
    }

    // `nfds_t`: an `unsigned int` on Apple's systems and in Android's
    // bionic, an `unsigned long` in glibc and musl.
    #[cfg(any(target_vendor = "apple", target_os = "android"))]
    type Nfds = std::ffi::c_uint;
    #[cfg(all(target_os = "linux", not(target_vendor = "apple")))]
    type Nfds = std::ffi::c_ulong;
    extern "C" {
        #[link_name = "poll"]
        fn sys_poll(fds: *mut PollFd, n: Nfds, timeout: i32) -> i32;
    }
    // The same on both: `<sys/poll.h>`'s and `<asm-generic/poll.h>`'s.
    const POLLIN: i16 = 0x1;

    impl PollFd {
        pub fn reading(fd: Raw) -> PollFd {
            PollFd {
                fd,
                events: POLLIN,
                revents: 0,
            }
        }

        /// Bytes, an end, a reset, or a descriptor no longer open.
        pub fn moved(&self) -> bool {
            self.revents != 0
        }
    }

    pub fn poll(fds: &mut [PollFd], within: Option<Duration>) -> io::Result<usize> {
        // Rounded up: a wait of what rounds down to 0 ms would spin.
        let ms = within.map_or(-1, |w| {
            w.as_nanos().div_ceil(1_000_000).min(i32::MAX as u128) as i32
        });
        // SAFETY: `fds.len()` entries, which outlive the call.
        let n = unsafe { sys_poll(fds.as_mut_ptr(), fds.len() as Nfds, ms) };
        if n < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(n as usize)
        }
    }

    pub struct Bell(PipeWriter);
    pub struct Ear(PipeReader);

    pub fn bell() -> io::Result<(Bell, Ear)> {
        let (r, w) = std::io::pipe()?;
        Ok((Bell(w), Ear(r)))
    }

    impl Bell {
        /// A byte, which never blocks: two wait at most ([`super::Watcher::rung`]).
        pub fn ring(&self) {
            let _ = (&self.0).write(&[1]);
        }
    }

    impl Ear {
        pub fn raw(&self) -> Raw {
            self.0.as_raw_fd()
        }

        /// What rang, read off once the `poll` said it is there: one read,
        /// which takes it all and does not wait.
        pub fn drain(&self) {
            let _ = (&self.0).read(&mut [0u8; 16]);
        }
    }
}

// `WSAPoll`, declared by hand.
#[allow(unsafe_code)]
#[cfg(windows)]
mod sys {
    use std::io;
    use std::net::{TcpStream, UdpSocket};
    use std::os::windows::io::AsRawSocket;
    use std::time::Duration;

    pub type Raw = usize;

    pub fn raw(s: &TcpStream) -> Raw {
        s.as_raw_socket() as usize
    }

    /// `WSAPOLLFD`.
    #[repr(C)]
    pub struct PollFd {
        fd: usize,
        events: i16,
        revents: i16,
    }

    #[link(name = "ws2_32")]
    extern "system" {
        fn WSAPoll(fds: *mut PollFd, n: u32, timeout: i32) -> i32;
    }
    /// `POLLRDNORM`: Winsock refuses `POLLPRI`, and reports an end or a
    /// reset (`POLLHUP`, `POLLERR`) whatever was asked.
    const POLLRDNORM: i16 = 0x0100;

    impl PollFd {
        pub fn reading(fd: Raw) -> PollFd {
            PollFd {
                fd,
                events: POLLRDNORM,
                revents: 0,
            }
        }

        pub fn moved(&self) -> bool {
            self.revents != 0
        }
    }

    pub fn poll(fds: &mut [PollFd], within: Option<Duration>) -> io::Result<usize> {
        let ms = within.map_or(-1, |w| {
            w.as_nanos().div_ceil(1_000_000).min(i32::MAX as u128) as i32
        });
        // SAFETY: `fds.len()` entries, which outlive the call.
        let n = unsafe { WSAPoll(fds.as_mut_ptr(), fds.len() as u32, ms) };
        if n < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(n as usize)
        }
    }

    /// A datagram to a loopback socket of the watcher's: `WSAPoll` takes
    /// no pipe. Each is connected to the other, so no other sender's
    /// datagram reaches it.
    pub struct Bell(UdpSocket);
    pub struct Ear(UdpSocket);

    pub fn bell() -> io::Result<(Bell, Ear)> {
        let ear = UdpSocket::bind("127.0.0.1:0")?;
        let bell = UdpSocket::bind("127.0.0.1:0")?;
        bell.connect(ear.local_addr()?)?;
        ear.connect(bell.local_addr()?)?;
        ear.set_nonblocking(true)?;
        bell.set_nonblocking(true)?;
        Ok((Bell(bell), Ear(ear)))
    }

    impl Bell {
        pub fn ring(&self) {
            let _ = self.0.send(&[1]);
        }
    }

    impl Ear {
        pub fn raw(&self) -> Raw {
            self.0.as_raw_socket() as usize
        }

        pub fn drain(&self) {
            let mut b = [0u8; 16];
            while self.0.recv(&mut b).is_ok() {}
        }
    }
}

/// No `poll` declared here: nothing is watched, and a stream's end is
/// found at its next write.
#[cfg(not(any(
    target_os = "linux",
    target_os = "android",
    target_vendor = "apple",
    windows
)))]
mod sys {
    use std::io;
    use std::net::TcpStream;
    use std::time::Duration;

    pub type Raw = ();

    pub fn raw(_: &TcpStream) -> Raw {}

    pub struct PollFd;

    impl PollFd {
        pub fn reading(_: Raw) -> PollFd {
            PollFd
        }

        pub fn moved(&self) -> bool {
            false
        }
    }

    pub fn poll(_: &mut [PollFd], _: Option<Duration>) -> io::Result<usize> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub struct Bell;
    pub struct Ear;

    pub fn bell() -> io::Result<(Bell, Ear)> {
        Err(io::ErrorKind::Unsupported.into())
    }

    impl Bell {
        pub fn ring(&self) {}
    }

    impl Ear {
        pub fn raw(&self) -> Raw {}
        pub fn drain(&self) {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::time::Duration;

    /// A connected pair: what the server holds, and its client.
    fn pair() -> (super::super::Conn, TcpStream) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let (served, _) = l.accept().unwrap();
        (super::super::Conn::Plain(served), client)
    }

    fn watched(conn: &super::super::Conn) -> (Watch, mpsc::Receiver<()>) {
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        let w = Watch::on(conn, move || {
            let _ = tx.lock().unwrap().send(());
        });
        assert!(w.watched(), "no watcher here");
        (w, rx)
    }

    // A minute: the bound on what must happen, never what is waited for.
    const BOUND: Duration = Duration::from_secs(60);

    #[cfg(any(
        target_os = "linux",
        target_os = "android",
        target_vendor = "apple",
        windows
    ))]
    #[test]
    fn a_clients_end_wakes_its_watch() {
        let (conn, client) = pair();
        let (w, woken) = watched(&conn);
        // Quiet: nothing moved.
        assert!(!w.moved());
        drop(client);
        woken.recv_timeout(BOUND).expect("the end woke nothing");
        assert!(w.moved());
        assert_eq!(conn.peer().unwrap(), super::super::Peer::Ended);
        drop(w);
    }

    /// Bytes wake it too, once: out of the `poll` till watched again, and
    /// watched again, the next bytes wake it once more.
    #[cfg(any(
        target_os = "linux",
        target_os = "android",
        target_vendor = "apple",
        windows
    ))]
    #[test]
    fn bytes_wake_it_once_until_it_is_watched_again() {
        let (conn, mut client) = pair();
        let (w, woken) = watched(&conn);
        client.write_all(b"x").unwrap();
        woken.recv_timeout(BOUND).expect("bytes woke nothing");
        assert!(w.moved());
        // Out of the `poll` while the byte waits: no wake. Read off, and
        // the socket watched again, the next byte wakes it.
        (&conn).read_exact(&mut [0u8; 1]).unwrap();
        w.again();
        client.write_all(b"y").unwrap();
        woken
            .recv_timeout(BOUND)
            .expect("watched again, bytes woke nothing");
        assert!(w.moved());
        assert!(woken.try_recv().is_err(), "woken twice for one move");
    }

    /// A watch let go while a `poll` holds its socket waits that `poll`
    /// out, and many at once each end: none waits for a round that never
    /// comes.
    #[cfg(any(
        target_os = "linux",
        target_os = "android",
        target_vendor = "apple",
        windows
    ))]
    #[test]
    fn watches_let_go_at_once_each_end() {
        let made: Vec<_> = (0..32).map(|_| pair()).collect();
        let threads: Vec<_> = made
            .into_iter()
            .map(|(conn, client)| {
                std::thread::spawn(move || {
                    let (w, _woken) = watched(&conn);
                    drop(w);
                    drop((conn, client));
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        // The watcher watches on past them all.
        let (conn, client) = pair();
        let (_w, woken) = watched(&conn);
        drop(client);
        woken.recv_timeout(BOUND).expect("the end woke nothing");
    }

    #[cfg(any(
        target_os = "linux",
        target_os = "android",
        target_vendor = "apple",
        windows
    ))]
    #[test]
    fn either_says_which_moved() {
        let (a, mut a_client) = pair();
        let (b, b_client) = pair();
        a_client.write_all(b"x").unwrap();
        let (x, y) = either(a.socket(), b.socket()).unwrap();
        assert!(x && !y);
        drop(b_client);
        (&a).read_exact(&mut [0u8; 1]).unwrap();
        let (x, y) = either(a.socket(), b.socket()).unwrap();
        assert!(!x && y);
    }
}
