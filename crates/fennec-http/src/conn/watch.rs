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
//! watched no more, and records with no plaintext watch it again. The
//! router's relay of a stream is watched so too: its thread sits in a read
//! of the node, and its wake cuts the node's connection, which ends that
//! read (`fennec_shard::upstream::Answer::relay`).
//!
//! Nothing wakes the watcher but a socket or a stream: its `poll` has no
//! timeout, and a stream that begins, ends or is watched again rings its
//! bell -- a pipe; on Windows, whose `WSAPoll` takes sockets alone, a
//! loopback datagram -- for it to `poll` the list again. A socket is out
//! of the `poll` before it closes: a stream that ends while a `poll` holds
//! its descriptor waits that `poll` out ([`Watch`]'s drop), or the number,
//! taken by the next connection, would be watched in its stead.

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

/// What wakes a watched stream once its socket moved.
type Wake = Box<dyn Fn() + Send + Sync>;

/// How long a stream ending waits for the `poll` holding its socket to end
/// before it rings again ([`Watcher::forget`]): a round ends within
/// microseconds of a ring that went out, and a stream's end held past this
/// holds its thread and its places for no one.
const AGAIN: std::time::Duration = std::time::Duration::from_millis(10);

impl Watch {
    /// `socket` watched -- a served connection's own (`Conn::socket`, over
    /// TLS the session's handle): once it moves, the flag is set
    /// ([`Watch::flag`]) and `wake` called on the watcher's thread, under
    /// its lock and so only while this lives -- what it reaches is still
    /// open. It must not block, nor take a `Watch` of its own: a stream's
    /// hub stirred, a relay's node connection cut.
    pub fn on(socket: &TcpStream, wake: impl Fn() + Send + Sync + 'static) -> Watch {
        let moved = Arc::new(AtomicBool::new(false));
        let entry = watcher().and_then(|w| {
            let id = w.watch(sys::raw(socket), Arc::clone(&moved), Box::new(wake))?;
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
    let w = Watcher::begin()?;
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
    /// The next ring made to fail, as a send that never went out: a
    /// test's.
    #[cfg(test)]
    failing: AtomicBool,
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

    /// A watcher and its thread, leaked: the process's for as long as it
    /// runs, as its thread is.
    fn begin() -> Option<&'static Watcher> {
        let (bell, ear) = sys::bell().ok()?;
        let w: &'static Watcher = Box::leak(Box::new(Watcher {
            list: Mutex::new(List::default()),
            done: Condvar::new(),
            bell,
            rung: AtomicBool::new(false),
            #[cfg(test)]
            failing: AtomicBool::new(false),
        }));
        // Its stack holds a loop's frame alone, the descriptors on the heap.
        std::thread::Builder::new()
            .name("fennec-watch".into())
            .stack_size(64 << 10)
            .spawn(move || w.run(ear))
            .ok()?;
        Some(w)
    }

    /// The bell rung where it is not already. A ring that did not go out
    /// -- on Windows a datagram `send` refused -- clears `rung` again, so
    /// the next ring tries: left set, no ring after it would write, and
    /// every stream begun or ended since would wait on the next socket to
    /// move for the watcher to read the list again.
    fn ring(&self) {
        if !self.rung.swap(true, Ordering::SeqCst) && !self.sent() {
            self.rung.store(false, Ordering::SeqCst);
        }
    }

    /// The bell rung: whether it went out.
    fn sent(&self) -> bool {
        #[cfg(test)]
        if self.failing.swap(false, Ordering::SeqCst) {
            return false;
        }
        self.bell.ring()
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
    /// socket to close after it, ringing again every [`AGAIN`] till it
    /// ends. Its ring may not have gone out -- on Windows a datagram
    /// `send` refused -- and then only another socket's move or another
    /// stream's ring ended the round: on a quiet server, never, the
    /// stream's thread and its places held with it. A ring the watcher has
    /// yet to hear writes nothing, so a round that is merely slow to end
    /// costs a flag's swap a wait.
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
            let (next, waited) = self
                .done
                .wait_timeout(l, AGAIN)
                .unwrap_or_else(|e| e.into_inner());
            l = next;
            if waited.timed_out() {
                self.ring();
            }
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
                        // Woken under the lock: its `Watch` lives till
                        // this is let go, and what the wake reaches -- a
                        // relay's node connection -- is open.
                        if let Some(e) = l.entries.iter_mut().find(|e| e.id == id) {
                            e.armed = false;
                            e.moved.store(true, Ordering::SeqCst);
                            (e.wake)();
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
            if polled.is_ok() && fds[0].moved() {
                ear.drain();
                self.rung.store(false, Ordering::SeqCst);
            }
        }
    }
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
        /// Whether it went out: a pipe full -- which the rung flag keeps
        /// from happening -- holds a ring already, and is a ring sent.
        pub fn ring(&self) -> bool {
            loop {
                match (&self.0).write(&[1]) {
                    Ok(n) => return n == 1,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    Err(e) => return e.kind() == io::ErrorKind::WouldBlock,
                }
            }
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
        /// Whether the datagram went out. A `send` refused -- its buffer
        /// full, which the rung flag keeps from happening, or anything
        /// else -- sent nothing the watcher will hear.
        pub fn ring(&self) -> bool {
            matches!(self.0.send(&[1]), Ok(1))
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
        pub fn ring(&self) -> bool {
            false
        }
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
        let w = Watch::on(conn.socket(), move || {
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

    /// A ring that did not go out is tried again at the next: the rung
    /// flag left set by it, no ring after would write, and a watch begun
    /// since would wait on some other socket's move. A watcher of the
    /// test's own, whose bell is made to fail once, so no other test's
    /// ring takes the failure or rings in its stead.
    #[cfg(any(
        target_os = "linux",
        target_os = "android",
        target_vendor = "apple",
        windows
    ))]
    #[test]
    fn a_ring_that_did_not_go_out_is_tried_again_at_the_next() {
        let w = Watcher::begin().expect("no watcher here");
        // In its first `poll`, of its bell alone: a socket watched from
        // here is in no `poll` until the bell is heard.
        let began = std::time::Instant::now();
        while !w.lock().polling {
            assert!(began.elapsed() < BOUND, "the watcher never polled");
            std::thread::yield_now();
        }
        let by = |conn: &super::super::Conn| {
            let (tx, rx) = mpsc::channel();
            let tx = Mutex::new(tx);
            let moved = Arc::new(AtomicBool::new(false));
            let wake = Box::new(move || {
                let _ = tx.lock().unwrap().send(());
            });
            let id = w.watch(sys::raw(conn.socket()), Arc::clone(&moved), wake);
            let id = id.expect("the watcher ended");
            (
                Watch {
                    entry: Some((w, id)),
                    moved,
                },
                rx,
            )
        };
        w.failing.store(true, Ordering::SeqCst);
        let (first, first_client) = pair();
        let (first_watch, first_woken) = by(&first);
        assert!(!w.failing.load(Ordering::SeqCst), "no ring failed");
        assert!(
            !w.rung.load(Ordering::SeqCst),
            "a ring that did not go out left the bell rung"
        );
        // The next ring goes out, and the watcher reads both.
        let (next, next_client) = pair();
        let (next_watch, next_woken) = by(&next);
        drop(next_client);
        next_woken
            .recv_timeout(BOUND)
            .expect("a watch begun after a failed ring was never woken");
        assert!(next_watch.moved());
        drop(first_client);
        first_woken
            .recv_timeout(BOUND)
            .expect("the watch whose ring failed was never woken");
        assert!(first_watch.moved());
        drop((first_watch, next_watch));
    }

    /// A watch let go while a `poll` holds its socket, whose own ring does
    /// not go out, still ends: it rings again, and the round ends. Waiting
    /// on the round alone, it waited for another socket to move or another
    /// stream to ring -- here, with nothing else watched, for ever. A
    /// watcher of the test's own, as above.
    #[cfg(any(
        target_os = "linux",
        target_os = "android",
        target_vendor = "apple",
        windows
    ))]
    #[test]
    fn a_watch_whose_own_ring_failed_is_let_go() {
        let w = Watcher::begin().expect("no watcher here");
        let (conn, client) = pair();
        let id = w
            .watch(
                sys::raw(conn.socket()),
                Arc::new(AtomicBool::new(false)),
                Box::new(|| {}),
            )
            .expect("the watcher ended");
        // Its socket in the `poll` under way: the bell that took it in
        // heard, and nothing else to end the round.
        let began = std::time::Instant::now();
        loop {
            let l = w.lock();
            let entry = l.entries.iter().find(|e| e.id == id).unwrap();
            if l.polling && entry.polled == l.round && !w.rung.load(Ordering::SeqCst) {
                break;
            }
            drop(l);
            assert!(began.elapsed() < BOUND, "the socket was never polled");
            std::thread::yield_now();
        }
        let round = w.lock().round;
        w.failing.store(true, Ordering::SeqCst);
        let (tx, ended) = mpsc::channel();
        std::thread::spawn(move || {
            w.forget(id);
            let _ = tx.send(());
        });
        ended
            .recv_timeout(BOUND)
            .expect("a watch whose ring failed waited on a round nothing ended");
        assert!(!w.failing.load(Ordering::SeqCst), "no ring failed");
        assert_ne!(w.lock().round, round, "let go inside the round");
        drop((conn, client));
    }
}
