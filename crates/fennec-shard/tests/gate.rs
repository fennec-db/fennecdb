//! A node as a test's router reaches it through a gate ([`Gate`]): shared
//! by `all`'s files and `region_leases`, which runs apart.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// A node as a router reaches it, through a gate the test closes on a
/// request line's part: each request is read whole as it comes, one after
/// another on a connection -- a pooled one's included -- and one naming
/// that part is held until the gate opens, the test told it is there, or
/// its connection ended unsent where the gate cuts it; every other goes on
/// to the node. What holds the router in the middle of a call, its claim
/// with it: a move held at its install.
pub(crate) struct Gate {
    pub(crate) addr: String,
    state: Arc<(Mutex<Gating>, Condvar)>,
}

#[derive(Default)]
struct Gating {
    /// What a request line holds to be held, and whether one is held.
    hold: Option<String>,
    held: bool,
    /// What a request line holds to have its connection ended unsent.
    cut: Vec<String>,
}

impl Gate {
    pub(crate) fn to(target: &str) -> Gate {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let state = Arc::new((Mutex::new(Gating::default()), Condvar::new()));
        let (target, shared) = (target.to_string(), Arc::clone(&state));
        std::thread::spawn(move || {
            for client in listener.incoming() {
                let Ok(client) = client else { continue };
                let (target, state) = (target.clone(), Arc::clone(&shared));
                std::thread::spawn(move || {
                    let _ = Gate::carry(client, &target, &state);
                });
            }
        });
        Gate { addr, state }
    }

    /// One connection's requests, each read whole and held where the gate
    /// says, the node's answers carried back as they come.
    fn carry(
        client: TcpStream,
        target: &str,
        state: &(Mutex<Gating>, Condvar),
    ) -> std::io::Result<()> {
        let mut server = TcpStream::connect(target)?;
        let (back, to) = (server.try_clone()?, client.try_clone()?);
        std::thread::spawn(move || pipe(back, to));
        let mut from = BufReader::new(client);
        loop {
            let mut head = Vec::new();
            loop {
                let mut line = Vec::new();
                if from.read_until(b'\n', &mut line)? == 0 {
                    let _ = server.shutdown(Shutdown::Write);
                    return Ok(());
                }
                head.extend_from_slice(&line);
                if line == b"\r\n" {
                    break;
                }
            }
            let text = String::from_utf8_lossy(&head).into_owned();
            let len = (text.lines())
                .find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    k.eq_ignore_ascii_case("content-length")
                        .then(|| v.trim().parse().ok())?
                })
                .unwrap_or(0);
            let mut body = vec![0; len];
            from.read_exact(&mut body)?;
            let first = text.lines().next().unwrap_or("").to_string();
            let (lock, wake) = state;
            let mut g = lock.lock().unwrap();
            if g.cut.iter().any(|p| first.contains(p)) {
                let _ = server.shutdown(Shutdown::Both);
                return Ok(());
            }
            if g.hold.as_deref().is_some_and(|p| first.contains(p)) {
                g.held = true;
                wake.notify_all();
                while g.hold.as_deref().is_some_and(|p| first.contains(p)) {
                    g = wake.wait(g).unwrap();
                }
                g.held = false;
            }
            drop(g);
            server.write_all(&head)?;
            server.write_all(&body)?;
        }
    }

    /// Holds every request whose line holds `part` from now.
    pub(crate) fn close(&self, part: &str) {
        self.state.0.lock().unwrap().hold = Some(part.to_string());
    }

    /// Ends unsent every request whose line holds `part` from now, beside
    /// those cut already.
    pub(crate) fn cut(&self, part: &str) {
        self.state.0.lock().unwrap().cut.push(part.to_string());
    }

    /// Waits until a request the gate holds is there: bounded, as only
    /// that wait is.
    pub(crate) fn held(&self) {
        let (lock, wake) = &*self.state;
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut g = lock.lock().unwrap();
        while !g.held {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "nothing reached the gate");
            g = wake.wait_timeout(g, left).unwrap().0;
        }
    }

    pub(crate) fn open(&self) {
        let (lock, wake) = &*self.state;
        let mut g = lock.lock().unwrap();
        (g.hold, g.cut) = (None, Vec::new());
        wake.notify_all();
    }
}

/// Carries one direction of a connection until it ends, then ends the
/// other's writing.
pub(crate) fn pipe(mut from: TcpStream, mut to: TcpStream) {
    let _ = std::io::copy(&mut from, &mut to);
    let _ = to.shutdown(Shutdown::Write);
}
