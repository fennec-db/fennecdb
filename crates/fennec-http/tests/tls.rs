//! HTTPS served by the listener itself (`Config::tls`, `--tls-cert`):
//! `/query` and `/batch` over one kept-alive connection, a long body each
//! way (chunked too), a stream of changes, a held write; and what is not
//! served -- a handshake stalled or left unfinished, a plain request, a
//! connection past the ceiling or with no thread -- holding up no other.
//! The private CA and the server's certificate are
//! `tests/certs/` (written by fennec-tls's `http_certs`).
#![cfg(feature = "tls")]

use fennec_core::engine::Database;
use fennec_http::conn::Tls;
use fennec_http::{Config, Server};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

fn certs() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/certs")
}

fn tls() -> Tls {
    Tls::from_pem_files(&certs().join("server.pem"), &certs().join("server.key")).unwrap()
}

/// A client trusting the test CA alone, offering `http/1.1`.
fn client() -> fennec_tls::Client {
    fennec_tls::Client::trusting_pem_file(&certs().join("ca.pem"))
        .unwrap()
        .alpn(&[b"http/1.1"])
}

fn start(tune: impl FnOnce(&mut Config)) -> (u16, Arc<Server>) {
    start_with(Database::new(), tune)
}

fn start_with(db: Database, tune: impl FnOnce(&mut Config)) -> (u16, Arc<Server>) {
    let mut cfg = Config {
        addr: "127.0.0.1:0".into(),
        tls: Some(Arc::new(tls())),
        ..Config::default()
    };
    tune(&mut cfg);
    let server = Arc::new(Server::new(Arc::new(RwLock::new(db)), cfg));
    let listener = server.bind().unwrap();
    let port = listener.local_addr().unwrap().port();
    let serving = Arc::clone(&server);
    std::thread::spawn(move || {
        let _ = serving.serve_on(listener);
    });
    (port, server)
}

fn dial(port: u16) -> Result<fennec_tls::TlsStream, fennec_tls::Error> {
    let s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    client().dial(s, "localhost")
}

struct Answer {
    status: u16,
    head: String,
    body: Vec<u8>,
}

impl Answer {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// One answer read off `r`: its head, and its body by `Content-Length`.
fn answer(r: &mut impl BufRead) -> Answer {
    let mut head = String::new();
    loop {
        let mut line = String::new();
        assert!(
            r.read_line(&mut line).unwrap() > 0,
            "closed in a head: {head}"
        );
        if line == "\r\n" {
            break;
        }
        head.push_str(&line);
    }
    let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
    let len = head
        .lines()
        .find_map(|l| l.strip_prefix("Content-Length: "))
        .map_or(0, |n| n.trim().parse().unwrap());
    let mut body = vec![0; len];
    r.read_exact(&mut body).unwrap();
    Answer { status, head, body }
}

fn request(path: &str, body: &[u8], headers: &[(&str, &str)]) -> Vec<u8> {
    let mut out = format!(
        "POST {path} HTTP/1.1\r\nHost: localhost\r\nContent-Length: {}\r\n",
        body.len()
    );
    for (k, v) in headers {
        out.push_str(&format!("{k}: {v}\r\n"));
    }
    out.push_str("\r\n");
    let mut out = out.into_bytes();
    out.extend_from_slice(body);
    out
}

fn query(q: &str) -> Vec<u8> {
    let mut body = String::from("{\"query\":");
    fennec_core::json::escape_into(&mut body, q);
    body.push('}');
    body.into_bytes()
}

/// A request and its answer on a kept-alive connection.
fn ask(r: &mut BufReader<fennec_tls::TlsStream>, path: &str, body: &[u8]) -> Answer {
    let w = r.get_mut();
    w.write_all(&request(path, body, &[])).unwrap();
    w.flush().unwrap();
    answer(r)
}

#[test]
fn query_and_batch_go_over_one_kept_alive_connection() {
    let (port, _server) = start(|_| {});
    let s = dial(port).unwrap();
    assert_eq!(s.alpn_protocol(), Some(&b"http/1.1"[..]));
    let mut r = BufReader::new(s);
    for q in [
        "create collection notes (t text)",
        "put notes {id: 1, t: 'one'}",
        "get notes select t where id = 1",
    ] {
        let a = ask(&mut r, "/query", &query(q));
        assert_eq!(a.status, 200, "{q}: {}", a.text());
        assert!(a.head.contains("Connection: keep-alive"), "{}", a.head);
        assert!(a.head.contains("X-Request-Id: "), "{}", a.head);
    }
    let batch = b"{\"query\":\"put notes {id: 2, t: 'two'}\"}\n{\"query\":\"get notes select t order id\"}\n";
    let a = ask(&mut r, "/batch", batch);
    assert_eq!(a.status, 200, "{}", a.text());
    assert!(a.text().contains("\"two\""), "{}", a.text());
    let a = ask(&mut r, "/query", &query("get notes select t where id = 1"));
    assert!(a.text().contains("\"one\""), "{}", a.text());
}

/// A body past a record's 16 KiB each way, by its length and in chunks:
/// read whole, and answered whole, however the records split it.
#[test]
fn a_long_body_goes_both_ways() {
    let (port, _server) = start(|_| {});
    let mut r = BufReader::new(dial(port).unwrap());
    let a = ask(&mut r, "/query", &query("create collection notes (t text)"));
    assert_eq!(a.status, 200, "{}", a.text());
    let long: String = (0..300_000)
        .map(|i| char::from(b'a' + (i % 26) as u8))
        .collect();
    let put = query(&format!("put notes {{id: 1, t: '{long}'}}"));
    let a = ask(&mut r, "/query", &put);
    assert_eq!(a.status, 200, "{}", a.text());

    // Chunked, in pieces a record splits.
    let put = query(&format!("put notes {{id: 2, t: '{long}'}}"));
    let mut req =
        b"POST /query HTTP/1.1\r\nHost: localhost\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
    for c in put.chunks(10_000) {
        req.extend_from_slice(format!("{:x}\r\n", c.len()).as_bytes());
        req.extend_from_slice(c);
        req.extend_from_slice(b"\r\n");
    }
    req.extend_from_slice(b"0\r\n\r\n");
    r.get_mut().write_all(&req).unwrap();
    r.get_mut().flush().unwrap();
    let a = answer(&mut r);
    assert_eq!(a.status, 200, "{}", a.text());

    let a = ask(&mut r, "/query", &query("get notes select t order id"));
    assert_eq!(a.status, 200);
    assert!(a.body.len() > 600_000, "{}", a.body.len());
    assert_eq!(a.text().matches(&long).count(), 2);
}

/// A collection's changes stream over TLS: the seed, then a change as it
/// lands, each event flushed as it is written.
#[test]
fn changes_stream_over_tls() {
    let (port, _server) = start(|_| {});
    let mut r = BufReader::new(dial(port).unwrap());
    assert_eq!(
        ask(&mut r, "/query", &query("create collection notes (t text)")).status,
        200
    );

    let mut s = BufReader::new(dial(port).unwrap());
    s.get_mut()
        .write_all(b"GET /notes/changes HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .unwrap();
    s.get_mut().flush().unwrap();
    let mut events = String::new();
    let mut line = String::new();
    while !events.contains("event: seed") {
        line.clear();
        assert!(s.read_line(&mut line).unwrap() > 0, "{events}");
        events.push_str(&line);
    }
    assert!(events.starts_with("HTTP/1.1 200"), "{events}");
    assert!(events.contains("text/event-stream"), "{events}");
    assert_eq!(
        ask(&mut r, "/query", &query("put notes {id: 7, t: 'seven'}")).status,
        200
    );
    while !events.contains("event: change") || !events.contains("seven") {
        line.clear();
        assert!(s.read_line(&mut line).unwrap() > 0, "{events}");
        events.push_str(&line);
    }
}

/// A stream over TLS whose client sends its `close_notify`, its socket
/// left open, is let go as that comes, its place under
/// `--http-max-streams` given back: the record is bytes to a `poll` and
/// to a peek, and read through the session it is the end it is. With
/// keep-alive lines ten minutes apart nothing is written to it; held to
/// the event, the next stream admitted, within a bound far below that.
#[test]
fn a_stream_its_client_ends_over_tls_is_let_go_as_it_ends() {
    let (port, _server) = start(|c| {
        c.max_streams = 1;
        c.stream_keepalive = Duration::from_secs(600);
    });
    let mut r = BufReader::new(dial(port).unwrap());
    assert_eq!(
        ask(&mut r, "/query", &query("create collection notes (t text)")).status,
        200
    );
    // The stream's head and its seed, or the status it was answered.
    let open = || {
        let mut s = BufReader::new(dial(port).unwrap());
        s.get_mut()
            .write_all(b"GET /notes/changes HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .unwrap();
        s.get_mut().flush().unwrap();
        let mut events = String::new();
        let mut line = String::new();
        loop {
            line.clear();
            let got = s.read_line(&mut line).unwrap_or(0);
            events.push_str(&line);
            if got == 0 || !events.starts_with("HTTP/1.1 200") {
                return Err(events);
            }
            if events.contains("event: seed") {
                return Ok(s);
            }
        }
    };
    let mut held = open().unwrap();
    let Err(refused) = open() else {
        panic!("a second stream past the ceiling was admitted");
    };
    assert!(refused.starts_with("HTTP/1.1 503"), "{refused}");
    held.get_mut().close().unwrap();
    let ended = Instant::now();
    let bound = Duration::from_secs(10);
    let back = loop {
        match open() {
            Ok(s) => break s,
            Err(refused) => {
                assert!(refused.starts_with("HTTP/1.1 503"), "{refused}");
                assert!(
                    ended.elapsed() < bound,
                    "a stream ended {bound:?} ago still holds its place"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    };
    drop((back, held));
}

/// A stream over TLS whose `close_notify` reached the server in the read
/// that brought its request is let go at once: the session took the end
/// in, and the socket, left open, shows nothing more for a `poll` to wake
/// at. Its request and `close_notify` sent back to back, a stream held its
/// place till its keep-alive line in one trial of two; here a relay of the
/// test's own keeps what the client sends back, once told, until the
/// client's end, and writes it to the server in one write, its own
/// connection to the server left open. Held to the event, the next stream
/// admitted, with keep-alive lines ten minutes apart.
#[test]
fn a_stream_whose_close_notify_came_with_its_request_is_let_go_at_once() {
    use std::net::{Shutdown, TcpListener};
    use std::sync::atomic::{AtomicBool, Ordering};
    let (port, _server) = start(|c| {
        c.max_streams = 1;
        c.stream_keepalive = Duration::from_secs(600);
    });
    let front = TcpListener::bind("127.0.0.1:0").unwrap();
    let to_front = TcpStream::connect(front.local_addr().unwrap()).unwrap();
    let (inner, _) = front.accept().unwrap();
    let to_server = TcpStream::connect(("127.0.0.1", port)).unwrap();
    // The server's bytes passed on as they come, the client's too until
    // `hold`, then kept until its end and written in one write.
    let (mut from, mut to) = (to_server.try_clone().unwrap(), inner.try_clone().unwrap());
    std::thread::spawn(move || std::io::copy(&mut from, &mut to));
    let hold = Arc::new(AtomicBool::new(false));
    let kept = std::thread::spawn({
        let hold = Arc::clone(&hold);
        let (mut from, mut to) = (inner, to_server);
        move || {
            let (mut held, mut buf) = (Vec::new(), [0u8; 4096]);
            loop {
                let n = from.read(&mut buf).unwrap_or(0);
                if n == 0 {
                    break;
                }
                if hold.load(Ordering::SeqCst) {
                    held.extend_from_slice(&buf[..n]);
                } else {
                    to.write_all(&buf[..n]).unwrap();
                }
            }
            to.write_all(&held).unwrap();
            to
        }
    });
    to_front
        .set_read_timeout(Some(Duration::from_secs(30)))
        .unwrap();
    let mut r = BufReader::new(client().dial(to_front, "localhost").unwrap());
    // Answered: the handshake and this request are the server's, and
    // what is kept back is the stream's alone.
    assert_eq!(
        ask(&mut r, "/query", &query("create collection notes (t text)")).status,
        200
    );
    hold.store(true, Ordering::SeqCst);
    let w = r.get_mut();
    w.write_all(b"GET /notes/changes HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .unwrap();
    w.close().unwrap();
    w.socket().shutdown(Shutdown::Write).unwrap();
    let _to_server = kept.join().unwrap();
    // The stream admitted: its head and its seed reach the client.
    let mut events = String::new();
    while !events.contains("event: seed") {
        let mut line = String::new();
        assert!(r.read_line(&mut line).unwrap() > 0, "{events}");
        events.push_str(&line);
    }
    assert!(events.starts_with("HTTP/1.1 200"), "{events}");
    let ended = Instant::now();
    let bound = Duration::from_secs(10);
    let back = loop {
        let mut s = BufReader::new(dial(port).unwrap());
        s.get_mut()
            .write_all(b"GET /notes/changes HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .unwrap();
        let mut head = String::new();
        s.read_line(&mut head).unwrap();
        if head.starts_with("HTTP/1.1 200") {
            break s;
        }
        assert!(head.starts_with("HTTP/1.1 503"), "{head}");
        assert!(
            ended.elapsed() < bound,
            "a stream ended {bound:?} ago still holds its place"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    drop(back);
}

/// A write held by `Fennec-Wait` answers over TLS once another connection's
/// write lets it.
#[test]
fn a_held_write_answers_over_tls() {
    let (port, _server) = start(|_| {});
    let mut r = BufReader::new(dial(port).unwrap());
    assert_eq!(
        ask(&mut r, "/query", &query("create collection jobs (n int)")).status,
        200
    );
    let held = std::thread::spawn(move || {
        let mut h = BufReader::new(dial(port).unwrap());
        let req = request(
            "/query",
            &query("del jobs where n = 1 returning id"),
            &[("Fennec-Wait", "20000")],
        );
        h.get_mut().write_all(&req).unwrap();
        h.get_mut().flush().unwrap();
        answer(&mut h)
    });
    // A request held, before the row it waits for lands. The count is the
    // process's, another test's among it: the answer holds either way, a
    // `del` finding its row at once if it came after.
    let started = Instant::now();
    while fennec_http::waits::totals().held == 0 {
        assert!(started.elapsed() < Duration::from_secs(20), "never held");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        ask(&mut r, "/query", &query("put jobs {id: 5, n: 1}")).status,
        200
    );
    let a = held.join().unwrap();
    assert_eq!(a.status, 200, "{}", a.text());
    assert!(a.text().contains("\"id\":5"), "{}", a.text());
}

/// A client that connected and sends nothing, and one that began a
/// handshake and stalled, hold up no other: each handshake is its
/// connection's own thread's, and a good client is answered meanwhile.
#[test]
fn a_stalled_handshake_holds_up_no_other() {
    let (port, _server) = start(|_| {});
    let _silent = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let mut stalled = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stalled
        .write_all(&[0x16, 0x03, 0x01, 0x02, 0x00, 0x01])
        .unwrap();
    let mut r = BufReader::new(dial(port).unwrap());
    let a = ask(&mut r, "/query", &query("create collection x (n int)"));
    assert_eq!(a.status, 200, "{}", a.text());
}

/// A handshake not done within the bound has its connection closed then,
/// and not before.
#[test]
fn a_handshake_past_its_bound_is_closed() {
    let within = Duration::from_millis(400);
    let (port, _server) = start(|c| {
        c.tls = Some(Arc::new(tls().handshake_within(within)));
    });
    let mut stalled = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stalled
        .set_read_timeout(Some(Duration::from_secs(30)))
        .unwrap();
    let started = Instant::now();
    stalled
        .write_all(&[0x16, 0x03, 0x01, 0x02, 0x00, 0x01])
        .unwrap();
    let mut rest = Vec::new();
    let ended = stalled.read_to_end(&mut rest);
    let took = started.elapsed();
    // Ended by the server (its end, or a reset for the bytes it left
    // unread), never by this read's own 30 s.
    if let Err(e) = &ended {
        assert_ne!(e.kind(), std::io::ErrorKind::WouldBlock, "{e}");
    }
    assert!(took >= within, "{took:?}");
    assert!(took < Duration::from_secs(20), "{took:?}");
}

/// A head trickled over TLS, a record a byte, each well inside the idle
/// timeout, is cut at `--header-timeout` as a plain one is: its 408 read
/// over TLS. A record coming in parts is the test below's.
#[test]
fn a_trickled_head_over_tls_is_cut_at_its_deadline() {
    let within = Duration::from_millis(600);
    let (port, _server) = start(|c| c.header_timeout = Some(within));
    let mut s = dial(port).unwrap();
    let started = Instant::now();
    s.write_all(b"GET /collections HTTP/1.1\r\nHost: localhost\r\nX-Trickled: ")
        .unwrap();
    s.flush().unwrap();
    // A byte a record every 50 ms, until the answer comes, or 30 s.
    while started.elapsed() < Duration::from_secs(30) {
        if s.write_all(b"a").and_then(|()| s.flush()).is_err() {
            break;
        }
        match s.readable(Duration::from_millis(50)) {
            Ok(false) => {}
            Ok(true) | Err(_) => break,
        }
    }
    let took = started.elapsed();
    let mut got = Vec::new();
    let _ = s.read_to_end(&mut got);
    let got = String::from_utf8_lossy(&got);
    assert!(got.starts_with("HTTP/1.1 408"), "{got}");
    assert!(took >= within, "{took:?}");
    assert!(took < Duration::from_secs(20), "{took:?}");
}

/// A [`proxy`]'s gate: what the client sends passed on at once.
const AT_ONCE: usize = usize::MAX;
/// A [`proxy`]'s gate: a byte every 50 ms.
const TRICKLED: usize = usize::MAX - 1;

/// Between a client and the server at `port`, a proxy passing on what the
/// client sends as `gate` says -- [`AT_ONCE`], [`TRICKLED`], or a count:
/// that many bytes at once, then nothing until the gate changes -- and
/// all the server sends at once, its end too. Its port.
fn proxy(port: u16, gate: Arc<std::sync::atomic::AtomicUsize>) -> u16 {
    use std::net::TcpListener;
    use std::sync::atomic::Ordering::SeqCst;
    let front = TcpListener::bind("127.0.0.1:0").unwrap();
    let front_port = front.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let (mut from, _) = front.accept().unwrap();
        let mut to = TcpStream::connect(("127.0.0.1", port)).unwrap();
        to.set_nodelay(true).unwrap();
        let (mut back_from, mut back_to) = (to.try_clone().unwrap(), from.try_clone().unwrap());
        std::thread::spawn(move || {
            let _ = std::io::copy(&mut back_from, &mut back_to);
            let _ = back_to.shutdown(std::net::Shutdown::Write);
        });
        let mut buf = [0u8; 4096];
        while let Ok(n) = from.read(&mut buf) {
            if n == 0 {
                break;
            }
            let mut i = 0;
            while i < n {
                let passed = match gate.load(SeqCst) {
                    AT_ONCE => to.write_all(&buf[i..n]).map(|()| n - i),
                    TRICKLED => {
                        std::thread::sleep(Duration::from_millis(50));
                        to.write_all(&buf[i..=i]).map(|()| 1)
                    }
                    0 => {
                        std::thread::sleep(Duration::from_millis(5));
                        Ok(0)
                    }
                    // Taken from the count only where the test did not
                    // change the gate meanwhile.
                    g => match gate.compare_exchange(g, g - g.min(n - i), SeqCst, SeqCst) {
                        Ok(_) => {
                            let k = g.min(n - i);
                            to.write_all(&buf[i..i + k]).map(|()| k)
                        }
                        Err(_) => Ok(0),
                    },
                };
                match passed {
                    Ok(k) => i += k,
                    Err(_) => return,
                }
            }
        }
    });
    front_port
}

/// A connection to the server at `port` through a [`proxy`] whose gate is
/// `gate`, a first request answered over it: the handshake's last flight,
/// the client's, is through the proxy before the test closes the gate.
/// `dial` returns once the client is done with the handshake, and a gate
/// closed then held the client's `Finished`, the server's handshake ending
/// as the gate opened -- a first record that came whole after it.
fn handshaken(
    port: u16,
    gate: &Arc<std::sync::atomic::AtomicUsize>,
) -> BufReader<fennec_tls::TlsStream> {
    let mut r = BufReader::new(dial(proxy(port, Arc::clone(gate))).unwrap());
    let a = ask(&mut r, "/query", &query("collections"));
    assert_eq!(a.status, 200, "{}", a.text());
    r
}

/// A request's record trickled in parts, a byte every 50 ms through a
/// proxy, each part well inside the idle timeout, is cut at
/// `--header-timeout` from its first part: rustls reads the socket again
/// inside one read until a record is whole, so a timeout set a read
/// bounded each part, never the record, and one read lasted as long as the
/// bytes came (`fennec_tls::TlsStream::read_by`). No byte of the request
/// was read: the connection ends with nothing written, as a silence before
/// a request does.
#[test]
fn a_record_trickled_in_parts_is_cut_at_the_requests_time() {
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    let within = Duration::from_millis(600);
    let (port, _server) = start(|c| c.header_timeout = Some(within));
    let gate = Arc::new(AtomicUsize::new(AT_ONCE));
    let mut r = handshaken(port, &gate);
    let s = r.get_mut();
    gate.store(TRICKLED, SeqCst);
    let started = Instant::now();
    // One record of some 120 bytes: six seconds at a byte every 50 ms.
    s.write_all(&request("/query", &query("collections"), &[]))
        .unwrap();
    s.flush().unwrap();
    let mut got = Vec::new();
    let ended = s.read_to_end(&mut got);
    let took = started.elapsed();
    gate.store(AT_ONCE, SeqCst);
    // Ended by the server -- its `close_notify`, its end, or a reset for
    // the bytes it left unread -- never by this read's own 30 s.
    if let Err(e) = &ended {
        assert!(
            !matches!(
                e.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            ),
            "{e}"
        );
    }
    // Cut before the record was whole: unanswered.
    assert!(got.is_empty(), "{}", String::from_utf8_lossy(&got));
    assert!(took >= within, "{took:?}");
}

/// Over TLS a request's time runs from its first record's first part, as a
/// plain one's from its first byte: the time a first record took to come
/// whole is spent, not given again. The record's first byte, 3 s of
/// nothing, then its rest: whole within the 5 s asked. The rest of the
/// head goes 7.5 s after the first byte, unless an answer came first: the
/// request is cut at 5 s and the 40 ms its bytes earned, 408, where a time
/// started at the record's end ran to 8 s and answered it 200. The time is
/// the property here, the cut held to seconds before the rest is sent.
#[test]
fn a_requests_time_over_tls_runs_from_its_first_records_first_part() {
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    let within = Duration::from_secs(5);
    let (port, _server) = start(|c| c.header_timeout = Some(within));
    let gate = Arc::new(AtomicUsize::new(AT_ONCE));
    let mut r = handshaken(port, &gate);
    let s = r.get_mut();
    // The next request's first record, its line and its host: its first
    // byte passed on alone.
    gate.store(1, SeqCst);
    let started = Instant::now();
    s.write_all(b"POST /query HTTP/1.1\r\nHost: localhost\r\n")
        .unwrap();
    s.flush().unwrap();
    std::thread::sleep(Duration::from_secs(3));
    gate.store(AT_ONCE, SeqCst);
    let rest = started + Duration::from_millis(7500);
    let body = query("collections");
    let answered = s
        .readable(rest.saturating_duration_since(Instant::now()))
        .unwrap();
    if !answered {
        let mut tail = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
        tail.extend_from_slice(&body);
        s.write_all(&tail).unwrap();
        s.flush().unwrap();
    }
    let a = answer(&mut r);
    let took = started.elapsed();
    assert_eq!(
        a.status,
        408,
        "{} after {took:?}; {}; {}",
        a.text(),
        timeouts(port),
        clone_probe()
    );
    assert!(took >= within, "{took:?}");
}

/// A silence over TLS before a request -- a connection's first, right
/// after its handshake, and one between requests -- ends the connection at
/// the idle timeout, with nothing written: the timeout bounds the session's
/// own reads. The server's end is the event: the client's read ends at it,
/// its own 30 s bounding only a server that never ends it.
#[test]
fn a_silence_over_tls_ends_the_connection_at_the_idle_timeout() {
    let idle = Duration::from_millis(600);
    let (port, _server) = start(|c| c.idle_timeout = Some(idle));
    let silent = BufReader::new(dial(port).unwrap());
    let mut kept = BufReader::new(dial(port).unwrap());
    assert_eq!(ask(&mut kept, "/query", &query("collections")).status, 200);
    for (what, mut r) in [("after its handshake", silent), ("between requests", kept)] {
        let started = Instant::now();
        let mut got = Vec::new();
        let ended = r.read_to_end(&mut got);
        let took = started.elapsed();
        if let Err(e) = &ended {
            assert!(
                !matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ),
                "a silence {what} was never ended: {e} after {took:?}; {}",
                clone_probe()
            );
        }
        assert!(got.is_empty(), "{}", String::from_utf8_lossy(&got));
    }
}

/// An answer its client reads nothing of over TLS ends its connection
/// once a write of it takes nothing for `--write-timeout`, and gives its
/// slot back: the timeout bounds the session's own writes. Forty answers of
/// a mebibyte, past what the sockets hold, asked at once and none read;
/// the slot given back is the event.
#[test]
fn an_unread_answer_over_tls_is_let_go_at_the_write_timeout() {
    let mut db = Database::new();
    for q in [
        "create collection t (s text)".to_string(),
        format!("put t {{id: 1, s: '{}'}}", "x".repeat(1 << 20)),
    ] {
        db.execute(&fennec_ql::parse_one(&q).unwrap()).unwrap();
    }
    let write_within = Duration::from_millis(300);
    let (port, _server) = start_with(db, |c| {
        c.max_connections = 1;
        c.write_timeout = Some(write_within);
    });
    let mut unread = dial(port).unwrap();
    let started = Instant::now();
    unread
        .write_all(&b"GET /t/1 HTTP/1.1\r\nHost: localhost\r\n\r\n".repeat(40))
        .unwrap();
    unread.flush().unwrap();
    // The slot given back: a new connection served.
    let deadline = started + Duration::from_secs(30);
    loop {
        if let Ok(s) = dial(port) {
            let mut r = BufReader::new(s);
            assert_eq!(ask(&mut r, "/query", &query("collections")).status, 200);
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the unread answer's slot was never given back; {}",
            clone_probe()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(started.elapsed() >= write_within, "{:?}", started.elapsed());
    // What was sent is read off, then its end -- cut short, with no
    // `close_notify` -- never this read's own 30 s.
    let mut rest = Vec::new();
    if let Err(e) = unread.read_to_end(&mut rest) {
        assert!(
            !matches!(
                e.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            ),
            "{e}"
        );
    }
    assert!(rest.len() < 40 << 20, "{}", rest.len());
}

/// The process's `fennec_client_timeouts_total` by reason, scraped over a
/// connection of its own: every server's of this test binary, said in a
/// timing test's failure beside [`clone_probe`], never asserted.
fn timeouts(port: u16) -> String {
    match scrape(port) {
        Ok(got) => {
            let text = String::from_utf8_lossy(&got);
            let counts: Vec<&str> = text
                .lines()
                .filter(|l| l.starts_with("fennec_client_timeouts_total{"))
                .collect();
            format!(
                "the process's client timeouts, every test server's: [{}]",
                counts.join(", ")
            )
        }
        Err(e) => format!("no scrape of the client timeouts: {e}"),
    }
}

/// `GET /_metrics` over a connection of its own: what came before its end.
fn scrape(port: u16) -> std::io::Result<Vec<u8>> {
    let mut s = dial(port).map_err(std::io::Error::other)?;
    s.write_all(b"GET /_metrics HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")?;
    s.flush()?;
    let mut got = Vec::new();
    let _ = s.read_to_end(&mut got);
    Ok(got)
}

/// What this platform does with what is set through a `try_clone` of a
/// socket, said in a TLS timing test's failure so that a red run names the
/// fact rather than leaving it to be guessed: a loopback pair, a read
/// timeout of 200 ms set through a clone of one end and a read through the
/// end itself, then that end made non-blocking through the clone and read
/// again. On Windows a clone is `WSADuplicateSocketW`, a handle of its own.
/// The peer sends a byte 3 s after each read begins, so a read nothing
/// bounded ends then.
pub fn clone_probe() -> String {
    probed().unwrap_or_else(|e| format!("the probe failed: {e}"))
}

/// [`clone_probe`]'s looks.
fn probed() -> std::io::Result<String> {
    let l = std::net::TcpListener::bind("127.0.0.1:0")?;
    // Held to the end: its close would end the reads at once.
    let peer = TcpStream::connect(l.local_addr()?)?;
    let (s, _) = l.accept()?;
    let clone = s.try_clone()?;
    clone.set_read_timeout(Some(Duration::from_millis(200)))?;
    let mut said = Vec::new();
    for what in ["a read timeout of 200 ms", "non-blocking"] {
        // From here on a failure ends the looks with what was found so
        // far said, never dropping it for an error.
        if what == "non-blocking" {
            if let Err(e) = clone
                .set_read_timeout(None)
                .and_then(|()| clone.set_nonblocking(true))
            {
                said.push(format!(
                    "{what} could not be set through the try_clone: {e}"
                ));
                break;
            }
        }
        let mut late = match peer.try_clone() {
            Ok(late) => late,
            Err(e) => {
                said.push(format!(
                    "{what} not looked at: the peer's clone failed: {e}"
                ));
                break;
            }
        };
        let sender = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(3));
            let _ = late.write_all(b"x");
        });
        let started = Instant::now();
        let read = (&s).read(&mut [0u8; 1]);
        let took = started.elapsed();
        let bounded = matches!(
            &read,
            Err(e) if matches!(
                e.kind(),
                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
            )
        );
        said.push(format!(
            "{what} set through a try_clone {} a read through the original ({read:?} after \
             {took:?})",
            if bounded { "bounded" } else { "did NOT bound" }
        ));
        let _ = sender.join();
        if bounded {
            // The byte sent meanwhile, taken off before the next look: best
            // effort, the answer above said already. After a timed-out read
            // Winsock calls the socket indeterminate, and a failure here
            // ends the looks: the next would read the byte left over, not wait.
            let cleaned = clone
                .set_nonblocking(false)
                .and_then(|()| clone.set_read_timeout(Some(Duration::from_secs(10))))
                .and_then(|()| (&s).read_exact(&mut [0u8; 1]))
                .and_then(|()| clone.set_read_timeout(Some(Duration::from_millis(200))));
            if let Err(e) = cleaned {
                said.push(format!("no look after it: its clean-up failed ({e})"));
                break;
            }
        }
    }
    Ok(format!("probe: {}", said.join("; ")))
}

/// Plain HTTP to the HTTPS port is answered 400 in the clear, naming the
/// scheme, and the connection ended after it -- read whole, no reset.
#[test]
fn plain_http_is_told_to_ask_over_https() {
    let (port, _server) = start(|_| {});
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    s.write_all(b"GET /_health HTTP/1.1\r\nHost: localhost\r\n\r\n")
        .unwrap();
    let mut got = String::new();
    s.read_to_string(&mut got).unwrap();
    assert!(got.starts_with("HTTP/1.1 400 "), "{got}");
    assert!(got.contains(fennec_http::conn::PLAIN_TO_TLS), "{got}");
    assert!(got.contains("Connection: close"), "{got}");
}

/// A connection no thread can be made for is told the alert, its handshake
/// never run on the accepting thread; the next is served.
#[test]
fn a_connection_with_no_thread_is_told_an_alert() {
    let (port, server) = start(|_| {});
    server.fail_spawns().next(1);
    let e = dial(port).unwrap_err();
    assert!(e.to_string().contains("InternalError"), "{e}");
    let mut r = BufReader::new(dial(port).unwrap());
    assert_eq!(
        ask(&mut r, "/query", &query("create collection x (n int)")).status,
        200
    );
}

/// Past `--max-connections` too: the alert, and a connection let go of is
/// room for the next.
#[test]
fn past_the_ceiling_is_told_an_alert() {
    let (port, _server) = start(|c| c.max_connections = 1);
    let held = dial(port).unwrap();
    let e = dial(port).unwrap_err();
    assert!(e.to_string().contains("InternalError"), "{e}");
    drop(held);
    let started = Instant::now();
    let mut r = loop {
        match dial(port) {
            Ok(s) => break BufReader::new(s),
            Err(e) => {
                assert!(started.elapsed() < Duration::from_secs(20), "{e}");
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    };
    assert_eq!(
        ask(&mut r, "/query", &query("create collection x (n int)")).status,
        200
    );
}

/// A directory of a test's own, for the files its listener is told:
/// removed with it, a failed assertion's unwinding too.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Scratch {
        let at = std::env::temp_dir().join(format!("fennec-renewal-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&at);
        std::fs::create_dir_all(&at).unwrap();
        Scratch(at)
    }

    fn join(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `tests/certs/<name>`'s bytes.
fn cert_file(name: &str) -> Vec<u8> {
    std::fs::read(certs().join(name)).unwrap()
}

/// The certificate `tests/certs/<name>` holds, by its channel binding --
/// the hash of its bytes, its serial among them -- as a dial is shown it.
fn binding_of(name: &str) -> Vec<u8> {
    let der = fennec_tls::pem_certs(&cert_file(name)).unwrap();
    fennec_tls::server_end_point(&der[0]).unwrap()
}

/// The certificate a connection accepted now is shown, by its binding.
fn shown(port: u16) -> Vec<u8> {
    dial(port).unwrap().server_end_point().unwrap()
}

/// `bytes` renamed over `path`, as an atomic writer puts a file in place,
/// at a write time other than `path`'s. On Windows, which std names no
/// file index for, a file renamed into place keeps the creation time of
/// the one it replaces (NTFS's tunnelling), so a renewal of the same
/// length is told there by its write time alone, and that time moves in
/// ticks (15.6 ms by default): one written in the tick of the file it
/// replaces -- as a test's can be, and none written weeks later is -- was
/// that file's stamp, and no look judged it. So it is written again until
/// the file system's clock gives it a time of its own.
fn renamed_in(path: &Path, bytes: &[u8]) {
    let next = path.with_extension("next");
    let modified = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    let was = modified(path);
    let until = Instant::now() + Duration::from_secs(60);
    loop {
        std::fs::write(&next, bytes).unwrap();
        if modified(&next) != was {
            break;
        }
        assert!(
            Instant::now() < until,
            "the file system's clock stood still"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    std::fs::rename(&next, path).unwrap();
}

/// `path`'s modified time set an hour back, as `install -p` keeps a
/// source's: a write over it in place then moves that time whatever the
/// file system's tick. Its other times may not move: a rename and a copy
/// in place a handshake apart can land in one tick (4 ms on a Linux of 250
/// ticks a second), and the same inode and length are then the same stamp.
fn an_hour_old(path: &Path) {
    let f = std::fs::File::options().write(true).open(path).unwrap();
    let back = std::time::SystemTime::now() - Duration::from_secs(3600);
    f.set_modified(back).unwrap();
}

/// The pair in `cert` and `key` as a listener serves it, its files looked
/// at every `every`, and each accept waiting for its look as long as a
/// loaded machine takes one: a connection is served what the look it
/// began read, never the pair before for a look outwaited.
fn watching(cert: &Path, key: &Path, every: Duration) -> Arc<Tls> {
    let tls = Tls::from_pem_files(cert, key).unwrap().looking_every(every);
    tls.waiting_for_looks(Duration::from_secs(60));
    Arc::new(tls)
}

/// What `/_metrics` counts of a listener's renewals.
fn reloads(port: u16) -> Vec<String> {
    let got = scrape(port).unwrap();
    let text = String::from_utf8_lossy(&got);
    text.lines()
        .filter(|l| l.starts_with("fennec_tls_reloads_total{"))
        .map(str::to_string)
        .collect()
}

/// A certificate renewed is served to the connections accepted after,
/// with no restart (docs/design/http.md#renewal), each way one is renewed:
/// a Kubernetes secret volume's `..data` link swapped to a new directory,
/// the files' own links untouched; certbot's links retargeted to new files;
/// a pair renamed into place (an atomic writer); a copy over the files in
/// place, their inodes kept. A connection opened before keeps its session;
/// the files touched with their bytes as they were load nothing. Every
/// accept looks here (`looking_every(ZERO)`): the second between two
/// looks, and the wait for a change to stand still, are held by
/// `a_renewal_is_read_at_a_look_once_it_stands_still`.
#[test]
fn a_renewed_certificate_is_served_without_a_restart() {
    use fennec_http::conn::Reload;
    let dir = Scratch::new("renewed");
    let (old, new) = (binding_of("server.pem"), binding_of("renewed.pem"));
    let (cert, key) = (dir.join("cert.pem"), dir.join("key.pem"));
    // A secret volume's layout where links can be made: each file a link
    // through `..data`, itself a link to the directory of the version.
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        std::fs::create_dir(dir.join("..v1")).unwrap();
        std::fs::write(dir.join("..v1/cert.pem"), cert_file("server.pem")).unwrap();
        std::fs::write(dir.join("..v1/key.pem"), cert_file("server.key")).unwrap();
        symlink("..v1", dir.join("..data")).unwrap();
        symlink("..data/cert.pem", &cert).unwrap();
        symlink("..data/key.pem", &key).unwrap();
    }
    #[cfg(not(unix))]
    {
        std::fs::write(&cert, cert_file("server.pem")).unwrap();
        std::fs::write(&key, cert_file("server.key")).unwrap();
    }
    let tls = watching(&cert, &key, Duration::ZERO);
    let (port, _server) = start(|c| c.tls = Some(Arc::clone(&tls)));
    let before = dial(port).unwrap();
    assert_eq!(before.server_end_point().unwrap(), old);
    let mut before = BufReader::new(before);
    let made = ask(
        &mut before,
        "/query",
        &query("create collection notes (n int)"),
    );
    assert_eq!(made.status, 200, "{}", made.text());
    let mut loaded = 0;

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        // The volume renewed: a new directory, and `..data` swapped to it
        // by a link renamed over it. The files' links did not move.
        std::fs::create_dir(dir.join("..v2")).unwrap();
        std::fs::write(dir.join("..v2/cert.pem"), cert_file("renewed.pem")).unwrap();
        std::fs::write(dir.join("..v2/key.pem"), cert_file("renewed.key")).unwrap();
        symlink("..v2", dir.join("..data.next")).unwrap();
        std::fs::rename(dir.join("..data.next"), dir.join("..data")).unwrap();
        assert_eq!(shown(port), new, "a swapped ..data is not served");
        loaded += 1;
        assert_eq!(tls.reloads(Reload::Loaded), loaded);

        // certbot: the renewal written to files of its own in `archive/`,
        // each link in `live/` retargeted by a link renamed over it.
        std::fs::write(dir.join("cert3.pem"), cert_file("server.pem")).unwrap();
        std::fs::write(dir.join("key3.pem"), cert_file("server.key")).unwrap();
        for (link, to) in [(&cert, "cert3.pem"), (&key, "key3.pem")] {
            let next = link.with_extension("link");
            symlink(dir.join(to), &next).unwrap();
            std::fs::rename(&next, link).unwrap();
        }
        assert_eq!(shown(port), old, "a link retargeted is not served");
        loaded += 1;
        assert_eq!(tls.reloads(Reload::Loaded), loaded);
    }
    // The connection from before keeps its session.
    let a = ask(&mut before, "/query", &query("put notes {n: 1}"));
    assert_eq!(a.status, 200, "{}", a.text());

    // A pair renamed into place, the times of its source kept.
    renamed_in(&cert, &cert_file("renewed.pem"));
    renamed_in(&key, &cert_file("renewed.key"));
    an_hour_old(&cert);
    an_hour_old(&key);
    assert_eq!(shown(port), new, "a pair renamed into place is not served");
    loaded += 1;
    assert_eq!(tls.reloads(Reload::Loaded), loaded);

    // A copy over the files in place: the same inodes and lengths, new
    // bytes and a new modified time.
    std::fs::write(&cert, cert_file("server.pem")).unwrap();
    std::fs::write(&key, cert_file("server.key")).unwrap();
    assert_eq!(shown(port), old, "a copy in place is not served");
    loaded += 1;
    assert_eq!(tls.reloads(Reload::Loaded), loaded);

    // Touched, its bytes as they were: a change of its times alone, which
    // loads nothing and counts nothing.
    let later = std::time::SystemTime::now() + Duration::from_secs(5);
    let f = std::fs::File::options().write(true).open(&cert).unwrap();
    f.set_modified(later).unwrap();
    drop(f);
    assert_eq!(shown(port), old);
    assert_eq!(tls.reloads(Reload::Loaded), loaded);
    assert_eq!(tls.reloads(Reload::Failed), 0);
    assert_eq!(
        reloads(port),
        [
            format!("fennec_tls_reloads_total{{outcome=\"loaded\"}} {loaded}"),
            "fennec_tls_reloads_total{outcome=\"failed\"} 0".to_string()
        ]
    );
    let a = ask(&mut before, "/query", &query("get notes select n"));
    assert_eq!(a.status, 200, "{}", a.text());
    assert!(a.text().contains("\"n\":1"), "{}", a.text());
}

/// A renewal that cannot be served leaves the pair served before served,
/// each way one breaks -- the certificate replaced and its key not yet, a
/// copy in place cut short, a key not the certificate's, a key missing --
/// counted once a change, never once a look; and the files fixed are
/// served. A connection opened before keeps its session throughout.
#[test]
fn a_broken_renewal_keeps_the_old_certificate() {
    use fennec_http::conn::Reload;
    let dir = Scratch::new("broken");
    let (old, new) = (binding_of("server.pem"), binding_of("renewed.pem"));
    let (cert, key) = (dir.join("cert.pem"), dir.join("key.pem"));
    std::fs::write(&cert, cert_file("server.pem")).unwrap();
    std::fs::write(&key, cert_file("server.key")).unwrap();
    let tls = watching(&cert, &key, Duration::ZERO);
    let (port, _server) = start(|c| c.tls = Some(Arc::clone(&tls)));
    let mut before = BufReader::new(dial(port).unwrap());
    let made = ask(
        &mut before,
        "/query",
        &query("create collection notes (n int)"),
    );
    assert_eq!(made.status, 200, "{}", made.text());

    // The certificate renewed, its key not yet: no pair. Looked at by
    // two connections, counted once.
    renamed_in(&cert, &cert_file("renewed.pem"));
    assert_eq!(shown(port), old, "half a renewal was served");
    assert_eq!(shown(port), old);
    assert_eq!(tls.reloads(Reload::Failed), 1, "counted once a look");
    // Its key comes: the pair is served.
    renamed_in(&key, &cert_file("renewed.key"));
    assert_eq!(shown(port), new);
    assert_eq!(tls.reloads(Reload::Loaded), 1);

    // A copy in place cut short: half the certificate's PEM.
    let whole = cert_file("server.pem");
    std::fs::write(&cert, &whole[..whole.len() / 2]).unwrap();
    assert_eq!(shown(port), new, "a file half written was served");
    assert_eq!(tls.reloads(Reload::Failed), 2);
    // The copy done, the key the renewal's still: not the certificate's.
    std::fs::write(&cert, &whole).unwrap();
    assert_eq!(shown(port), new);
    assert_eq!(tls.reloads(Reload::Failed), 3);
    // The key gone a moment: unread, read again at every look, counted
    // once.
    std::fs::remove_file(&key).unwrap();
    assert_eq!(shown(port), new);
    assert_eq!(shown(port), new);
    assert_eq!(
        tls.reloads(Reload::Failed),
        4,
        "an unread pair counted a look"
    );
    // The key the certificate's: the pair is served.
    std::fs::write(&key, cert_file("server.key")).unwrap();
    assert_eq!(shown(port), old, "the files fixed are not served");
    assert_eq!(tls.reloads(Reload::Loaded), 2);
    assert_eq!(tls.reloads(Reload::Failed), 4);
    assert_eq!(
        reloads(port),
        [
            "fennec_tls_reloads_total{outcome=\"loaded\"} 2",
            "fennec_tls_reloads_total{outcome=\"failed\"} 4"
        ]
    );
    let a = ask(&mut before, "/query", &query("put notes {n: 1}"));
    assert_eq!(a.status, 200, "{}", a.text());
}

/// At the interval a listener runs at, the files are looked at once an
/// interval at most, and a change is read once it has stood still: seen
/// by two looks, or older than the interval by its own times -- a pair
/// renewed while nothing connected is served to the first connection
/// after. The interval is an hour here, so no look falls due on its own
/// while the test runs, and the test says when the next accept looks
/// (`look_at_next_accept`) and what the wall clock reads at it.
#[test]
fn a_renewal_is_read_at_a_look_once_it_stands_still() {
    use fennec_http::conn::Reload;
    const HOUR: Duration = Duration::from_secs(3600);
    let dir = Scratch::new("stands");
    let (old, new) = (binding_of("server.pem"), binding_of("renewed.pem"));
    let (cert, key) = (dir.join("cert.pem"), dir.join("key.pem"));
    std::fs::write(&cert, cert_file("server.pem")).unwrap();
    std::fs::write(&key, cert_file("server.key")).unwrap();
    let tls = watching(&cert, &key, HOUR);
    let (port, _server) = start(|c| c.tls = Some(Arc::clone(&tls)));

    // Renewed between two looks: no accept looks before the next is due.
    renamed_in(&cert, &cert_file("renewed.pem"));
    renamed_in(&key, &cert_file("renewed.key"));
    assert_eq!(shown(port), old);
    assert_eq!(shown(port), old, "looked at before the interval was out");
    // A look sees it changed a moment ago: left for the next, due an
    // interval on, so the accepts before it look at nothing.
    tls.look_at_next_accept(Duration::ZERO);
    assert_eq!(shown(port), old, "a change was read the moment it was seen");
    assert_eq!(shown(port), old, "a look left the next one due at once");
    // The next sees it as the one before did: read, and served.
    tls.look_at_next_accept(Duration::ZERO);
    assert_eq!(shown(port), new, "a change two looks saw is not served");
    assert_eq!(tls.reloads(Reload::Loaded), 1);

    // Renewed while nothing connects: the first look after, two hours on
    // by the clock, judges it by the files' own times at once.
    renamed_in(&cert, &cert_file("server.pem"));
    renamed_in(&key, &cert_file("server.key"));
    tls.look_at_next_accept(2 * HOUR);
    assert_eq!(
        shown(port),
        old,
        "a renewal older than a look is not served"
    );
    assert_eq!(tls.reloads(Reload::Loaded), 2);
    assert_eq!(tls.reloads(Reload::Failed), 0);
}

/// A look whose files the storage does not answer -- a hard-mounted
/// network file system gone quiet, here a FIFO at the certificate's path,
/// whose read waits on its writer -- holds up no accept: the one that
/// began it waits `LOOK_WITHIN` and is served the pair before, those after
/// at once, a scrape among them, and a connection opened before answers.
/// The look ends when the files answer, and the looks after it go on.
#[cfg(unix)]
#[test]
fn a_look_at_files_that_do_not_answer_holds_up_no_accept() {
    use fennec_http::conn::Reload;
    let dir = Scratch::new("stalled");
    let (old, new) = (binding_of("server.pem"), binding_of("renewed.pem"));
    let (cert, key) = (dir.join("cert.pem"), dir.join("key.pem"));
    std::fs::write(&cert, cert_file("server.pem")).unwrap();
    std::fs::write(&key, cert_file("server.key")).unwrap();
    // Every accept looks, and waits for its look as a listener does.
    let tls = Tls::from_pem_files(&cert, &key).unwrap();
    let tls = Arc::new(tls.looking_every(Duration::ZERO));
    let (port, _server) = start(|c| c.tls = Some(Arc::clone(&tls)));
    let mut before = BufReader::new(dial(port).unwrap());
    let made = ask(
        &mut before,
        "/query",
        &query("create collection notes (n int)"),
    );
    assert_eq!(made.status, 200, "{}", made.text());

    // The FIFO renamed over the certificate, and its writer, which opens
    // it as the look does and writes what it is sent: dropped unsent, as
    // a failed assertion drops it, it closes the FIFO with nothing
    // written, so the look ends either way.
    let fifo = dir.join("cert.fifo");
    let made = std::process::Command::new("mkfifo").arg(&fifo).status();
    assert!(made.unwrap().success(), "no mkfifo");
    std::fs::rename(&fifo, &cert).unwrap();
    let (send, sent) = std::sync::mpsc::channel::<Vec<u8>>();
    let writer = {
        let cert = cert.clone();
        std::thread::spawn(move || {
            let mut f = std::fs::OpenOptions::new().write(true).open(&cert).unwrap();
            if let Ok(bytes) = sent.recv() {
                f.write_all(&bytes).unwrap();
            }
        })
    };
    assert_eq!(shown(port), old, "an accept waited on a look");
    assert_eq!(shown(port), old);
    assert_eq!(
        reloads(port),
        [
            "fennec_tls_reloads_total{outcome=\"loaded\"} 0",
            "fennec_tls_reloads_total{outcome=\"failed\"} 0"
        ]
    );
    let a = ask(&mut before, "/query", &query("put notes {n: 1}"));
    assert_eq!(a.status, 200, "{}", a.text());

    // The certificate comes, not the key's: the look ends refusing it.
    send.send(cert_file("renewed.pem")).unwrap();
    writer.join().unwrap();
    let until = Instant::now() + Duration::from_secs(60);
    while tls.reloads(Reload::Failed) == 0 {
        assert!(Instant::now() < until, "the look never ended");
        std::thread::sleep(Duration::from_millis(5));
    }
    // The looks go on: a pair renamed into place is served, the look
    // waited for from here as long as a loaded machine takes it.
    tls.waiting_for_looks(Duration::from_secs(60));
    renamed_in(&cert, &cert_file("renewed.pem"));
    renamed_in(&key, &cert_file("renewed.key"));
    assert_eq!(shown(port), new, "no look after one held up");
    assert_eq!(tls.reloads(Reload::Loaded), 1);
    assert_eq!(tls.reloads(Reload::Failed), 1);
}
