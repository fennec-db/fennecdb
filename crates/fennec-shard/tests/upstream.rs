//! The router's pooled connections to a node, through a relay standing
//! where the network does: it passes bytes both ways and, as told, passes
//! the node's close of a connection on as a FIN and then a reset -- what
//! macOS does to the router's end about a minute after the node's FIN --
//! or drops an answer the node sent and closes the router's end, as a node
//! that ran a request and went down before answering would. A connection
//! counts as closed once the router's system has taken its FIN. It counts
//! the connections the router let go of, which a held claim's client gone
//! makes the router do.

use fennec_http::tenants::Tenants;
use fennec_shard::directory::{Directory, Node, State};
use fennec_shard::{Config, Router};
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

struct Relay {
    addr: String,
    shared: Arc<Shared>,
}

struct Shared {
    node: String,
    /// The node's close of a connection goes on to the router as a reset.
    reset: bool,
    /// The node's next answer is dropped and the router's end closed.
    swallow: AtomicBool,
    /// Connections open now, and those the router closed its end of
    /// while the node's was open.
    open: Mutex<(usize, usize)>,
    changed: Condvar,
}

impl Relay {
    fn start(node: &str, reset: bool) -> Relay {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap().to_string();
        let shared = Arc::new(Shared {
            node: node.to_string(),
            reset,
            swallow: AtomicBool::new(false),
            open: Mutex::new((0, 0)),
            changed: Condvar::new(),
        });
        let s = Arc::clone(&shared);
        std::thread::spawn(move || {
            for router in l.incoming() {
                let Ok(router) = router else { continue };
                s.open.lock().unwrap().0 += 1;
                let s = Arc::clone(&s);
                std::thread::spawn(move || {
                    pass(&s, router);
                    s.open.lock().unwrap().0 -= 1;
                    s.changed.notify_all();
                });
            }
        });
        Relay { addr, shared }
    }

    fn swallow_next_answer(&self) {
        self.shared.swallow.store(true, Ordering::SeqCst);
    }

    /// Waits for every connection to be closed, each by the node's idle
    /// timeout and passed on to the router, whose system has taken the
    /// close.
    fn until_all_closed(&self) {
        let open = self.shared.open.lock().unwrap();
        let (open, waited) = self
            .shared
            .changed
            .wait_timeout_while(open, Duration::from_secs(30), |n| n.0 > 0)
            .unwrap();
        assert!(!waited.timed_out(), "{} connections still open", open.0);
    }

    /// Waits for the router to have closed its end of `n` connections the
    /// node had not closed.
    fn until_router_closed(&self, n: usize) {
        let open = self.shared.open.lock().unwrap();
        let (open, waited) = self
            .shared
            .changed
            .wait_timeout_while(open, Duration::from_secs(20), |c| c.1 < n)
            .unwrap();
        assert!(
            !waited.timed_out(),
            "the router let go of {} connections of {n}",
            open.1
        );
    }
}

/// One connection from the router, passed on to the node until either end
/// closes it.
fn pass(s: &Arc<Shared>, router: TcpStream) {
    let node = TcpStream::connect(&s.node).unwrap();
    let mut from_router = router.try_clone().unwrap();
    let mut to_node = node.try_clone().unwrap();
    // Set once the node's end is done, so that the router's end read to its
    // close is told from the relay letting go after the node.
    let node_done = Arc::new(AtomicBool::new(false));
    let (done, shared) = (Arc::clone(&node_done), Arc::clone(s));
    let up = std::thread::spawn(move || {
        let mut buf = [0u8; 16 << 10];
        while let Ok(n @ 1..) = from_router.read(&mut buf) {
            if to_node.write_all(&buf[..n]).is_err() {
                break;
            }
        }
        // The router closed its end, or the relay is letting go: the node
        // is told as the router would tell it -- and only then is the
        // router's close counted, so that a test waiting for it acts on a
        // node that has been told.
        let _ = to_node.shutdown(Shutdown::Write);
        if !done.load(Ordering::SeqCst) {
            shared.open.lock().unwrap().1 += 1;
            shared.changed.notify_all();
        }
    });
    let (mut from_node, mut to_router) = (node, router);
    let mut buf = [0u8; 16 << 10];
    let mut swallowed = false;
    while let Ok(n @ 1..) = from_node.read(&mut buf) {
        if s.swallow.swap(false, Ordering::SeqCst) {
            swallowed = true;
            break;
        }
        if to_router.write_all(&buf[..n]).is_err() {
            break;
        }
    }
    node_done.store(true, Ordering::SeqCst);
    // Set before the socket is shut both ways, which macOS's `setsockopt`
    // then refuses (EINVAL).
    if s.reset && !swallowed {
        reset_on_close(&to_router);
    }
    // Wakes the copy the other way, which then lets go of its handle, so
    // this one's close is the socket's.
    let _ = to_router.shutdown(Shutdown::Read);
    let _ = up.join();
    // The node's end goes on as a FIN, and the connection is counted closed
    // only once the router's system has taken it: a loopback FIN is taken a
    // moment after the call that sent it returns (6 to 14 us on an M1, busy
    // or idle), and the router's look before a write cannot see a close on
    // its way -- a write it then sends may have run, by all it can tell, and
    // is the client's 502. Counted at the close, a test sending the next
    // request raced the FIN to the router's socket and lost on macOS CI:
    // "Connection reset by peer" for the write the test said lands once.
    // Reset, the router's end is reset after the FIN it took, as macOS
    // resets it a minute after the node's FIN.
    let _ = to_router.shutdown(Shutdown::Write);
    until_fin_taken(&to_router);
}

/// Waits for the peer of `s`, whose end was just shut for writing, to have
/// acknowledged the FIN: its system has taken it then -- the ACK is sent as
/// the FIN is processed -- so a look at its end finds the close. Read as the
/// connection's TCP state, which leaves FIN_WAIT_1, CLOSING or LAST_ACK on
/// that ACK alone, or is gone with the connection.
pub(crate) fn until_fin_taken(s: &TcpStream) {
    use std::os::fd::AsRawFd;
    extern "C" {
        fn getsockopt(fd: i32, level: i32, name: i32, value: *mut u8, len: *mut u32) -> i32;
    }
    // `TCP_CONNECTION_INFO` and `TCP_INFO`, both opening with the state,
    // and the numbers of FIN_WAIT_1, CLOSING and LAST_ACK there. The crate
    // takes no `libc`, so they are each system's.
    #[cfg(target_vendor = "apple")]
    let (name, unacked) = (0x106, [6u8, 7, 8]);
    #[cfg(not(target_vendor = "apple"))]
    let (name, unacked) = (11, [4u8, 11, 9]);
    const IPPROTO_TCP: i32 = 6;
    let start = Instant::now();
    loop {
        let mut info = [0u8; 512];
        let mut len = info.len() as u32;
        let fd = s.as_raw_fd();
        // SAFETY: `len` bytes of `info`, which outlives the call.
        let rc = unsafe { getsockopt(fd, IPPROTO_TCP, name, info.as_mut_ptr(), &mut len) };
        if rc != 0 || len == 0 || !unacked.contains(&info[0]) {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "the router's end never took the FIN"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// `SO_LINGER` of zero: the socket's close resets the connection. The
/// crate takes no `libc`, so the option's numbers are each system's.
pub(crate) fn reset_on_close(s: &TcpStream) {
    use std::os::fd::AsRawFd;
    #[repr(C)]
    struct Linger {
        on: i32,
        seconds: i32,
    }
    extern "C" {
        fn setsockopt(fd: i32, level: i32, name: i32, value: *const Linger, len: u32) -> i32;
    }
    #[cfg(target_vendor = "apple")]
    let (level, name) = (0xffff, 0x0080);
    #[cfg(not(target_vendor = "apple"))]
    let (level, name) = (1, 13);
    let linger = Linger { on: 1, seconds: 0 };
    let len = std::mem::size_of::<Linger>() as u32;
    // SAFETY: the option's value lives through the call.
    let rc = unsafe { setsockopt(s.as_raw_fd(), level, name, &linger, len) };
    assert_eq!(rc, 0, "SO_LINGER: {}", std::io::Error::last_os_error());
}

struct Setup {
    router: String,
    node: String,
    relay: Relay,
    tenants: Arc<Tenants>,
    dir: PathBuf,
}

impl Drop for Setup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// A node holding tenant `acme` with collections `notes` and `jobs`, the
/// relay in front of it and a router in front of that. The directory is
/// written before the router starts, so nothing the test does not send
/// goes from the router to the node: no request but the test's meets the
/// node's idle timeout on its way.
fn setup(tag: &str, idle_timeout: Option<Duration>, reset: bool) -> Setup {
    setup_in(tag, idle_timeout, reset, Front::Global)
}

/// Which router stands in front of the relay, and where it finds the node.
#[derive(Clone, Copy)]
enum Front {
    /// The global directory's router, placing the tenant itself.
    Global,
    /// Region `us`'s router, its own directory placing the tenant.
    Region,
    /// Region `us`'s router whose own directory places nothing, the tenant
    /// on a node its copy of the global directory places it on
    /// (`Target::Node`).
    GlobalCopy,
}

/// [`setup`], the router in front as `front` says.
fn setup_in(tag: &str, idle_timeout: Option<Duration>, reset: bool, front: Front) -> Setup {
    fennec_http::audit::set_delay(0);
    let dir = std::env::temp_dir().join(format!(
        "fennec-shard-upstream-{tag}-{}-{:?}",
        std::process::id(),
        Instant::now()
    ));
    let tenants = Arc::new(Tenants::new(&dir).unwrap());
    let acme = tenants.create("acme").unwrap();
    for made in [
        "create collection notes (title text)",
        "create collection jobs (run_at timestamp @sorted, owner text)",
    ] {
        let create = fennec_ql::parse_one(made).unwrap();
        acme.db.write().unwrap().execute(&create).unwrap();
    }
    drop(acme);
    let server = fennec_http::Server::with_tenants(
        Arc::clone(&tenants),
        fennec_http::Config {
            addr: "127.0.0.1:0".into(),
            admin_token: Some("adm".into()),
            idle_timeout,
            ..fennec_http::Config::default()
        },
    );
    let listener = server.bind().unwrap();
    let node = listener.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        let _ = server.serve_on(listener);
    });
    let relay = Relay::start(&node, reset);
    let region = match front {
        Front::Global => None,
        Front::Region | Front::GlobalCopy => Some("us"),
    };
    let placing = |region: Option<&str>| {
        let mut d = Directory::in_memory();
        d.settle_scope(region).unwrap();
        let (addr, token) = (relay.addr.clone(), "adm".to_string());
        let placed = Node {
            addr,
            token: token.into(),
            region: region.unwrap_or_default().to_string(),
            ..Node::default()
        };
        d.set_node("n1", placed).unwrap();
        d.place("acme", "n1", State::Active).unwrap();
        d
    };
    let cfg = Config {
        addr: "127.0.0.1:0".into(),
        upstream_timeout: Duration::from_secs(10),
        region: region.map(String::from),
        ..Config::default()
    };
    let router = match front {
        Front::Global => Router::new(placing(None), cfg),
        Front::Region => {
            Router::regional(placing(region), cfg, None, Directory::in_memory()).unwrap()
        }
        Front::GlobalCopy => {
            let mut own = Directory::in_memory();
            own.settle_scope(region).unwrap();
            Router::regional(own, cfg, None, placing(None)).unwrap()
        }
    };
    let listener = router.bind().unwrap();
    let front = listener.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        let _ = router.serve_on(listener);
    });
    Setup {
        router: front,
        node,
        relay,
        tenants,
        dir,
    }
}

/// The status, the head and the body of one request on a connection of
/// its own.
fn call(addr: &str, method: &str, target: &str, body: &str, extra: &str) -> (u16, String, String) {
    let mut s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    let req = format!(
        "{method} {target} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n{extra}\
         Content-Length: {}\r\n\r\n{body}",
        body.len()
    );
    s.write_all(req.as_bytes()).unwrap();
    let mut out = String::new();
    let _ = s.read_to_string(&mut out);
    let (head, body) = out.split_once("\r\n\r\n").unwrap_or((&out, ""));
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    (status, head.to_string(), body.to_string())
}

fn put(addr: &str, title: &str, extra: &str) -> (u16, String, String) {
    let body = format!(r#"{{"query":"put notes {{title: \"{title}\"}}"}}"#);
    call(addr, "POST", "/t/acme/query", &body, extra)
}

/// The titles the node holds, asked of the node itself.
fn titles(s: &Setup) -> Vec<String> {
    let (status, _, body) = call(
        &s.node,
        "POST",
        "/t/acme/query",
        r#"{"query":"get notes select title order id"}"#,
        "",
    );
    assert_eq!(status, 200, "{body}");
    body.split("\"title\":\"")
        .skip(1)
        .map(|t| t.split('"').next().unwrap().to_string())
        .collect()
}

/// A write through a connection the node closed while idle: the router
/// finds it closed before it writes, and the write lands once. Passed on
/// as a reset -- macOS's state a minute after the node's FIN -- the router
/// answered 502 "Invalid argument (os error 22)": `setsockopt` refuses
/// such a socket there, and the error was not one the retry knew. Passed
/// on as the FIN alone, a router that sent a write without looking would
/// read the end of the connection after it, and could not tell that the
/// node never ran it. The next write goes out once the router's system
/// has taken the close ([`until_fin_taken`]): one still on its way is a
/// close the look cannot see, and the write's 502 the router's answer to
/// it (the `upstream` module's comment).
fn idle_close(tag: &str, reset: bool) {
    let s = setup(tag, Some(Duration::from_millis(200)), reset);
    let r = put(&s.router, "first", "");
    assert_eq!(r.0, 200, "{}", r.2);
    s.relay.until_all_closed();
    let r = put(&s.router, "second", "");
    assert_eq!(r.0, 200, "{}", r.2);
    assert_eq!(titles(&s), ["first", "second"]);
}

#[test]
fn a_write_through_a_connection_the_node_closed_and_reset_lands_once() {
    idle_close("reset", true);
}

#[test]
fn a_write_through_a_connection_the_node_closed_lands_once() {
    idle_close("fin", false);
}

/// A node that ran a write and went down before its answer looks, from
/// the router, like a connection closed as the write came in. Sent again,
/// a `put` with no id was made twice: the router answers 502 and the node
/// holds it once.
#[test]
fn a_write_the_node_ran_and_never_answered_is_not_sent_again() {
    let s = setup("unanswered", None, false);
    let r = put(&s.router, "first", "");
    assert_eq!(r.0, 200, "{}", r.2);
    // Over the connection the first left in the pool.
    s.relay.swallow_next_answer();
    let r = put(&s.router, "second", "");
    assert_eq!(r.0, 502, "{}", r.2);
    assert_eq!(titles(&s), ["first", "second"]);
}

/// What may run twice is sent again: a read, and a write under an
/// `Idempotency-Key`, which the node answers from the first one's answer.
#[test]
fn a_keyed_write_or_a_read_the_node_never_answered_is_sent_again() {
    let s = setup("replayed", None, false);
    let r = put(&s.router, "first", "");
    assert_eq!(r.0, 200, "{}", r.2);

    s.relay.swallow_next_answer();
    let r = put(&s.router, "second", "Idempotency-Key: k-1\r\n");
    assert_eq!(r.0, 200, "{}", r.2);
    let replayed = r.1.to_ascii_lowercase();
    assert!(replayed.contains("idempotent-replayed: true"), "{}", r.1);
    assert_eq!(titles(&s), ["first", "second"]);

    s.relay.swallow_next_answer();
    let r = call(&s.router, "GET", "/t/acme/notes", "", "");
    assert_eq!(r.0, 200, "{}", r.2);
    assert!(r.2.contains("second"), "{}", r.2);
}

/// A claim a worker sends, held up to 30 s for a job.
const CLAIM: &str = r#"{"query":"set jobs {owner: $1, run_at: now() + 60000} where run_at <= now() order run_at limit 1 returning id","params":["OWNER"]}"#;

/// How many claims the node holds for `acme`.
fn held(s: &Setup) -> usize {
    let acme = s.tenants.get("acme").unwrap();
    let n = acme.hub.waits().stats().held;
    n
}

/// Waits until the node holds `n` claims.
fn until_held(s: &Setup, n: usize) {
    let t = Instant::now();
    while held(s) < n {
        assert!(t.elapsed() < Duration::from_secs(20), "{n} never held");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// `owner`'s claim, sent to `front` to be held, on a connection of its own.
fn claim(front: &str, owner: &str) -> TcpStream {
    let body = CLAIM.replace("OWNER", owner);
    let mut c = TcpStream::connect(front).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
    write!(
        c,
        "POST /t/acme/query HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\
         Fennec-Wait: 30000\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    c
}

/// Two claims held through `front` on an empty queue, and the first one's
/// client gone -- closed, or `reset` -- the job enqueued after goes to the
/// second at once. The router waiting on the node's held answer watched
/// nothing of its client, so the first claim, still open at the node, took
/// the job -- leased to nobody for a minute -- and the second waited on.
/// Asked of the node itself, the node sees its client's end before it runs
/// the claim and hands the job on; through the router, the router passes
/// the end on, or lets go of the connection on a reset. The job is put once
/// the relay has seen the router do so: put before, it would race the
/// router's look.
fn a_held_claim_s_client_gone_hands_the_job_on(s: &Setup, front: &str, reset: bool) {
    let gone = claim(front, "gone");
    until_held(s, 1);
    let mut next = claim(front, "next");
    until_held(s, 2);
    if reset {
        reset_on_close(&gone);
    }
    drop(gone);
    s.relay.until_router_closed(1);
    let r = call(
        front,
        "POST",
        "/t/acme/query",
        r#"{"query":"put jobs {run_at: 1}"}"#,
        "",
    );
    assert_eq!(r.0, 200, "{}", r.2);
    let mut answer = String::new();
    next.read_to_string(&mut answer).unwrap();
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert!(answer.contains(r#"[{"id":"#), "the job: {answer}");
    let (status, _, owners) = call(
        &s.node,
        "POST",
        "/t/acme/query",
        r#"{"query":"get jobs select owner"}"#,
        "",
    );
    assert_eq!(status, 200, "{owners}");
    assert_eq!(owners, r#"[{"owner":"next"}]"#);
}

#[test]
fn a_held_claim_whose_client_went_away_hands_its_job_on_through_the_router() {
    let s = setup("gone", None, false);
    a_held_claim_s_client_gone_hands_the_job_on(&s, &s.router, false);
}

/// The same with the client's connection reset, which can read nothing
/// more: the router lets go of the node's connection and writes nothing.
/// Nothing else of it differs from an end where the test can see: the node
/// reads the router's end of its connection either way, and the client
/// reads nothing either way; what differs is the router reading the node's
/// answer and counting the request, `gone` or by its status, which
/// `tests/metrics.rs` holds.
#[test]
fn a_held_claim_whose_client_reset_hands_its_job_on_through_the_router() {
    let s = setup("reset-client", None, false);
    a_held_claim_s_client_gone_hands_the_job_on(&s, &s.router, true);
}

/// The same through region `us`'s router, which finds the node in its copy
/// of the global directory (`Target::Node`), its own placing nothing.
#[test]
fn a_held_claim_whose_client_went_away_hands_its_job_on_through_a_global_copy() {
    let s = setup_in("gone-copy", None, false, Front::GlobalCopy);
    a_held_claim_s_client_gone_hands_the_job_on(&s, &s.router, false);
}

/// A client that half-closes its connection once its claim is sent, and
/// reads on: on a busy queue the claim takes a job and is answered it, as
/// it is asked of the node itself, whose first run looks at no client.
/// Taken for a client gone, its end let go of the node's connection: the
/// claim took the job all the same, leased to a client answered nothing.
#[test]
fn a_half_closed_held_claim_is_answered_its_job_through_the_router() {
    let s = setup("half", None, false);
    for _ in 0..2 {
        let r = call(
            &s.router,
            "POST",
            "/t/acme/query",
            r#"{"query":"put jobs {run_at: 1}"}"#,
            "",
        );
        assert_eq!(r.0, 200, "{}", r.2);
    }
    for (front, owner) in [(&s.node, "direct"), (&s.router, "half")] {
        let mut c = claim(front, owner);
        c.shutdown(Shutdown::Write).unwrap();
        let mut answer = String::new();
        c.read_to_string(&mut answer).unwrap();
        assert!(answer.starts_with("HTTP/1.1 200"), "{owner}: {answer}");
        assert!(answer.contains(r#"[{"id":"#), "{owner}'s job: {answer}");
    }
    let (status, _, owners) = call(
        &s.node,
        "POST",
        "/t/acme/query",
        r#"{"query":"get jobs select owner order owner"}"#,
        "",
    );
    assert_eq!(status, 200, "{owners}");
    assert_eq!(owners, r#"[{"owner":"direct"},{"owner":"half"}]"#);
}

/// The same through two routers: the global router relays the claim to the
/// router of region `us`, which keeps its own directory and forwards it to
/// the node. The relaying router lets go of the home router's connection,
/// and the home router, its client gone, of the node's.
#[test]
fn a_held_claim_whose_client_went_away_hands_its_job_on_through_a_relay() {
    let s = setup_in("gone-relay", None, false, Front::Region);
    let mut d = Directory::in_memory();
    let home = [format!("http://{}", s.router)];
    d.set_region("us", Some(&home)).unwrap();
    d.place_home("acme", "us").unwrap();
    let global = Router::new(
        d,
        Config {
            addr: "127.0.0.1:0".into(),
            upstream_timeout: Duration::from_secs(10),
            ..Config::default()
        },
    );
    let listener = global.bind().unwrap();
    let front = listener.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        let _ = global.serve_on(listener);
    });
    a_held_claim_s_client_gone_hands_the_job_on(&s, &front, false);
}

/// A node that says its answer is a petabyte long and sends three bytes of
/// it: the router answers 502 and goes on answering -- the allocation
/// refused (macOS), or lent by an overcommitting system (Linux) and the
/// answer broken off at its three bytes. Its body's buffer was made whole
/// from the length, and the allocation's failure aborted the router, every
/// tenant's client with it.
#[test]
fn a_node_declaring_an_answer_no_memory_holds_is_a_502_and_the_router_goes_on() {
    fennec_http::audit::set_delay(0);
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let node = l.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        for c in l.incoming() {
            let Ok(mut c) = c else { continue };
            std::thread::spawn(move || {
                let mut asked = Vec::new();
                let mut chunk = [0u8; 4096];
                while !asked.windows(4).any(|w| w == b"\r\n\r\n") {
                    match c.read(&mut chunk) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => asked.extend_from_slice(&chunk[..n]),
                    }
                }
                let _ =
                    c.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1125899906842624\r\n\r\nabc");
            });
        }
    });
    let placed = || {
        let mut d = Directory::in_memory();
        let n1 = Node {
            addr: node.clone(),
            token: "adm".into(),
            ..Node::default()
        };
        d.set_node("n1", n1).unwrap();
        d.place("acme", "n1", State::Active).unwrap();
        d
    };
    let (d, ceiling) = (placed(), placed());
    // With no answer ceiling, past which such a length is copied as it
    // comes (`answer_ceiling.rs`), the body's read is what meets it.
    let router = Router::new(
        d,
        Config {
            addr: "127.0.0.1:0".into(),
            upstream_timeout: Duration::from_secs(10),
            max_answer_bytes: usize::MAX,
            ..Config::default()
        },
    );
    let listener = router.bind().unwrap();
    let front = listener.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        let _ = router.serve_on(listener);
    });
    let r = call(&front, "GET", "/t/acme/notes", "", "");
    assert_eq!(r.0, 502, "{}", r.2);
    assert!(r.2.contains("broke off"), "{}", r.2);
    // Under the default ceiling it is copied as it comes, nothing of its
    // length allocated: its head goes on with the length the node gave,
    // then its three bytes and the connection's end, short of it.
    let router = Router::new(
        ceiling,
        Config {
            addr: "127.0.0.1:0".into(),
            upstream_timeout: Duration::from_secs(10),
            ..Config::default()
        },
    );
    let listener = router.bind().unwrap();
    let held = listener.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        let _ = router.serve_on(listener);
    });
    let r = call(&held, "GET", "/t/acme/notes", "", "");
    assert_eq!(r.0, 200, "{}", r.1);
    assert!(r.1.contains("Content-Length: 1125899906842624"), "{}", r.1);
    assert_eq!(r.2, "abc");
    let r = call(&front, "GET", "/_shard/nodes", "", "");
    assert_eq!(r.0, 200, "{}", r.2);
    assert!(r.2.contains(r#""name":"n1""#), "{}", r.2);
}

/// A node answering the router's own call with no length and a body that
/// does not end -- chunked, or a stream where none was asked for -- is a
/// 502 at the answer's head, its connection let go of, and the router goes
/// on answering. Read to its close, the answer grew the router's memory for
/// as long as the node sent, the admin request waiting all the while; here
/// the node stops at 64 MiB, so that without the refusal the router reads
/// it whole, takes it for the node's stats and records the node.
#[test]
fn a_node_answering_an_admin_call_with_no_length_is_a_502_and_the_router_goes_on() {
    const SENDS: usize = 64 << 20;
    fennec_http::audit::set_delay(0);
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let node = l.local_addr().unwrap().to_string();
    let (told, sent) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for c in l.incoming() {
            let Ok(mut c) = c else { continue };
            let told = told.clone();
            std::thread::spawn(move || {
                let mut asked = Vec::new();
                let mut chunk = [0u8; 4096];
                while !asked.windows(4).any(|w| w == b"\r\n\r\n") {
                    match c.read(&mut chunk) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => asked.extend_from_slice(&chunk[..n]),
                    }
                }
                let head = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n";
                if c.write_all(head).is_err() {
                    return;
                }
                let body = [b' '; 64 << 10];
                let mut n = 0;
                while n < SENDS && c.write_all(&body).is_ok() {
                    n += body.len();
                }
                let _ = told.send(n);
            });
        }
    });
    let router = Router::new(
        Directory::in_memory(),
        Config {
            addr: "127.0.0.1:0".into(),
            upstream_timeout: Duration::from_secs(10),
            ..Config::default()
        },
    );
    let listener = router.bind().unwrap();
    let front = listener.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        let _ = router.serve_on(listener);
    });
    let body = format!(r#"{{"addr":"{node}","token":"adm"}}"#);
    let r = call(&front, "PUT", "/_shard/nodes/n1", &body, "");
    assert_eq!(r.0, 502, "{}", r.2);
    assert!(r.2.contains("no length"), "{}", r.2);
    // The node's writes fail once the router lets the connection go, past
    // what the two ends' buffers hold and well short of its 64 MiB.
    let n = sent.recv_timeout(Duration::from_secs(30)).unwrap();
    assert!(n < SENDS, "the node sent its {n} bytes whole");
    let r = call(&front, "GET", "/_shard/nodes", "", "");
    assert_eq!(r.0, 200, "{}", r.2);
    assert!(!r.2.contains(r#""name":"n1""#), "{}", r.2);
}

/// An answer a proxy between the router and a node put into chunks -- none
/// a node writes, every one of no length behind a proxy that speaks
/// HTTP/1.1, a service mesh's among them -- goes to its client without
/// them. Its framing went on as the body: a row's answer was wrong bytes
/// and then nothing, the proxy keeping its connection open, as the stand-in
/// here does until the router lets go of it, and an event cut across two
/// chunks was no JSON. A stream comes through an event at a time, as it is
/// sent, and ends at its last chunk; a `HEAD`'s answer and a 304 at their
/// head; one cut before its last chunk ends where it was cut, counted as a
/// node that broke off. A coding the router does not take off is a 502 in
/// words, `identity` none. What else such a proxy does to an answer: a
/// length left beside the chunks, which go before it; a `100` and a `103`
/// ahead of the answer, which are none; and the length taken off a 204,
/// which has no body all the same -- a tenant's delete, done, was told as
/// one the node had not answered, and the directory placed it still.
#[test]
fn an_answer_a_proxy_put_into_chunks_goes_on_without_them() {
    fennec_http::audit::set_delay(0);
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap().to_string();
    // The stream's second half, sent once its first was read past the router.
    let (go, gone) = std::sync::mpsc::channel::<()>();
    let gone = Arc::new(Mutex::new(gone));
    std::thread::spawn(move || {
        for c in l.incoming() {
            let Ok(mut c) = c else { continue };
            let gone = Arc::clone(&gone);
            // One request after another, as the proxy keeps its connections.
            std::thread::spawn(move || loop {
                let mut asked = Vec::new();
                let mut buf = [0u8; 4096];
                while !asked.windows(4).any(|w| w == b"\r\n\r\n") {
                    match c.read(&mut buf) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => asked.extend_from_slice(&buf[..n]),
                    }
                }
                let head = |kind: &str, coding: &str| {
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nTransfer-Encoding: {coding}\r\n\r\n"
                    )
                };
                let asked = String::from_utf8_lossy(&asked).into_owned();
                let answer = match asked.split(' ').nth(1).unwrap_or_default() {
                    "/t/acme/live" => {
                        // An event and a half, the half in the middle of its JSON.
                        let first = "event: change\ndata: {\"id\":1}\n\n";
                        let (a, b) = ("event: change\ndata: {\"i", "d\":2}\n\n");
                        let head = head("text/event-stream", "Chunked");
                        let _ = write!(
                            c,
                            "{head}{:x}\r\n{first}\r\n{:x}\r\n{a}\r\n",
                            first.len(),
                            a.len()
                        );
                        let _ = gone.lock().unwrap().recv();
                        format!("{:x};x=\"y\"\r\n{b}\r\n0\r\nDate: now\r\n\r\n", b.len())
                    }
                    "/t/acme/collections" => {
                        head("application/json", "gzip, chunked") + "0\r\n\r\n"
                    }
                    "/t/acme/_schema" => head("application/json", "identity") + "{}",
                    "/t/acme/notes/2" => {
                        head("application/json", "chunked\r\nContent-Length: 5")
                            + "a\r\n[{\"id\":2}]\r\n0\r\n\r\n"
                    }
                    "/t/acme/_openapi.json" => "HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 103 Early \
                         Hints\r\nLink: </a>\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}"
                        .to_string(),
                    _ if asked.starts_with("DELETE ") => {
                        "HTTP/1.1 204 No Content\r\nServer: Caddy\r\n\r\n".to_string()
                    }
                    "/t/acme/notes/1" => {
                        head("application/json", "chunked").replace("200 OK", "304 Not Modified")
                    }
                    // Broken off in its second chunk, the connection ended.
                    "/t/acme/_info" => {
                        let _ = write!(
                            c,
                            "{}5\r\n{{\"a\":\r\nff\r\n1, ",
                            head("application/json", "chunked")
                        );
                        return;
                    }
                    _ => head("application/json", "chunked") + "a\r\n[{\"id\":1}]\r\n0\r\n\r\n",
                };
                if c.write_all(answer.as_bytes()).is_err() || answer.contains("identity") {
                    return;
                }
            });
        }
    });
    let mut d = Directory::in_memory();
    let node = Node {
        addr,
        token: "adm".to_string().into(),
        ..Node::default()
    };
    // A name no other test of this binary counts errors of.
    d.set_node("meshed", node).unwrap();
    d.place("acme", "meshed", State::Active).unwrap();
    let router = Router::new(
        d,
        Config {
            addr: "127.0.0.1:0".into(),
            upstream_timeout: Duration::from_secs(10),
            ..Config::default()
        },
    );
    let listener = router.bind().unwrap();
    let front = listener.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        let _ = router.serve_on(listener);
    });
    let errors = || {
        let said = call(&front, "GET", "/_metrics", "", "").2;
        let of = "fennec_router_upstream_errors_total{node=\"meshed\"} ";
        (said.lines().find_map(|l| l.strip_prefix(of))).map_or(0, |n| n.parse::<u32>().unwrap())
    };
    let get = r#"{"query":"get notes"}"#;
    let (status, head, body) = call(&front, "POST", "/t/acme/query", get, "");
    assert_eq!((status, body.as_str()), (200, r#"[{"id":1}]"#), "{head}");
    let (status, head, body) = call(&front, "GET", "/t/acme/notes/2", "", "");
    assert_eq!((status, body.as_str()), (200, r#"[{"id":2}]"#), "{head}");
    assert!(
        !head.to_ascii_lowercase().contains("content-length"),
        "{head}"
    );
    let (status, head, body) = call(&front, "GET", "/t/acme/_openapi.json", "", "");
    assert_eq!((status, body.as_str()), (200, "{}"), "{head}");
    assert!(!head.contains("Link:"), "{head}");
    let (status, _, body) = call(&front, "GET", "/t/acme/_schema", "", "");
    assert_eq!((status, body.as_str()), (200, "{}"));
    let (status, head, body) = call(&front, "GET", "/t/acme/notes/1", "", "");
    assert_eq!((status, body.as_str()), (304, ""), "{head}");
    assert!(
        !head.to_ascii_lowercase().contains("transfer-encoding"),
        "{head}"
    );
    let (status, head, body) = call(&front, "HEAD", "/t/acme/notes", "", "");
    assert_eq!((status, body.as_str()), (200, ""), "{head}");
    assert_eq!(errors(), 0);
    let (status, _, body) = call(&front, "GET", "/t/acme/_info", "", "");
    assert_eq!((status, body.as_str()), (200, r#"{"a":1, "#));
    // Counted once the client has read its end.
    let counted = Instant::now() + Duration::from_secs(10);
    while errors() != 1 {
        assert!(Instant::now() < counted, "{} errors", errors());
        std::thread::sleep(Duration::from_millis(5));
    }
    let (status, _, body) = call(&front, "GET", "/t/acme/collections", "", "");
    assert_eq!(status, 502, "{body}");
    assert!(
        body.contains(r#"node `meshed` answered in the transfer coding \"gzip, chunked\""#)
            && body.contains("may have run"),
        "{body}"
    );

    let mut s = TcpStream::connect(&front).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    s.write_all(b"GET /t/acme/live HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .unwrap();
    let mut got = String::new();
    let mut buf = [0u8; 4096];
    let half = "event: change\ndata: {\"id\":1}\n\nevent: change\ndata: {\"i";
    while !got.ends_with(half) {
        let n = s.read(&mut buf).unwrap();
        assert!(n > 0, "{got}");
        got.push_str(std::str::from_utf8(&buf[..n]).unwrap());
    }
    go.send(()).unwrap();
    // To its end, which the last chunk is: the stand-in keeps its own
    // connection open.
    s.read_to_string(&mut got).unwrap();
    let (_, events) = got.split_once("\r\n\r\n").unwrap();
    assert_eq!(events, format!("{half}d\":2}}\n\n"));

    let r = call(&front, "DELETE", "/_shard/tenants/acme", "", "");
    assert_eq!(r.0, 204, "{}{}", r.1, r.2);
    let r = call(&front, "GET", "/_shard/tenants/acme", "", "");
    assert_eq!(r.0, 404, "{}", r.2);
}
