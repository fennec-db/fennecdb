//! What the server benches share: fennec-server started over a file, and
//! its HTTP asked by hand on a kept-alive connection (`#[path]`-included by
//! `requests`, `load` and `scale`).
//!
//! The client is written here rather than taken from a crate: a request is
//! its head and body in one write, an answer its head and a body of the
//! length it names, and that is all a bench needs to measure the server
//! rather than a client's machinery. One connection a client thread, used
//! for every request it sends, as a pool hands one out.

#![allow(dead_code)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{mpsc, OnceLock};
use std::time::{Duration, Instant};

/// The `Authorization` line every request of this process carries, set
/// once before the first (`bearer`): a soak's servers ask a token, as a
/// server reached past loopback must -- with none, one answers only a
/// `Host` of this machine's (fennec-http's `open_refusal`), and a replica,
/// a backup or a client reaching it by its container's name is refused.
/// Unset, nothing: every other bench's requests are as they were.
static AUTH: OnceLock<String> = OnceLock::new();

/// Every request after this carries `Authorization: Bearer <token>` -- but
/// one that names its own (`Http::try_request_with`'s `headers`).
pub fn bearer(token: &str) {
    let _ = AUTH.set(format!("Authorization: Bearer {token}\r\n"));
}

/// The line [`bearer`] set, or nothing: for a request written by hand.
pub fn auth() -> &'static str {
    AUTH.get().map_or("", String::as_str)
}

/// [`auth`], but nothing where `headers` names an `Authorization` of its
/// own: a request carries one.
fn auth_beside(headers: &str) -> &'static str {
    match headers.contains("Authorization:") {
        true => "",
        false => auth(),
    }
}

/// A kept-alive connection to fennec-server's HTTP.
pub struct Http {
    w: TcpStream,
    r: BufReader<TcpStream>,
    head: Vec<u8>,
    body: Vec<u8>,
    line: String,
    /// The last answer's `Fennec-Seq`, the change a write left the
    /// database at, and whether it said `Retry-After`.
    seq: Option<u64>,
    retry_after: bool,
}

impl Http {
    pub fn connect(addr: &str) -> Http {
        let w = TcpStream::connect(addr).unwrap();
        Http::over(w).unwrap()
    }

    /// A connection that may fail, each read and write of it bounded by
    /// `within`: a client that outlives the server it asks -- a soak's,
    /// across a `kill -9` -- counts what failed rather than ending.
    pub fn try_connect(addr: &str, within: Duration) -> std::io::Result<Http> {
        let to = addr
            .parse()
            .map_err(|_| std::io::Error::other(format!("not an address: {addr}")))?;
        let w = TcpStream::connect_timeout(&to, within)?;
        w.set_read_timeout(Some(within))?;
        w.set_write_timeout(Some(within))?;
        Http::over(w)
    }

    fn over(w: TcpStream) -> std::io::Result<Http> {
        // A request goes out in one write, and waiting for an ACK to send
        // the next one would be Nagle's 40 ms, not the server's time.
        w.set_nodelay(true)?;
        let r = BufReader::with_capacity(1 << 16, w.try_clone()?);
        Ok(Http {
            w,
            r,
            head: Vec::with_capacity(256),
            body: Vec::new(),
            line: String::new(),
            seq: None,
            retry_after: false,
        })
    }

    /// [`Http::request`] that hands back what failed -- the connection
    /// refused, cut or timed out -- instead of ending the bench.
    pub fn try_request(
        &mut self,
        method: &str,
        path: &str,
        content_type: &str,
        body: &[u8],
    ) -> std::io::Result<(u16, &[u8])> {
        self.try_request_with(method, path, content_type, "", body)
    }

    /// [`Http::try_request`] with header lines of its own, each ending in
    /// `\r\n`.
    pub fn try_request_with(
        &mut self,
        method: &str,
        path: &str,
        content_type: &str,
        headers: &str,
        body: &[u8],
    ) -> std::io::Result<(u16, &[u8])> {
        self.head.clear();
        write!(
            self.head,
            "{method} {path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: {content_type}\r\n{}{headers}Content-Length: {}\r\n\r\n",
            auth_beside(headers),
            body.len()
        )?;
        self.head.extend_from_slice(body);
        self.w.write_all(&self.head)?;
        let status = self.try_read_answer()?;
        Ok((status, &self.body))
    }

    /// `POST /query` of `text` with `params`, as [`Http::try_request`].
    pub fn try_query(&mut self, text: &str, params: &str) -> std::io::Result<(u16, &[u8])> {
        self.try_query_with(text, params, "")
    }

    /// [`Http::try_query`] with header lines of its own.
    pub fn try_query_with(
        &mut self,
        text: &str,
        params: &str,
        headers: &str,
    ) -> std::io::Result<(u16, &[u8])> {
        let body = format!("{{\"query\":{},\"params\":[{params}]}}", json_string(text));
        self.try_request_with(
            "POST",
            "/query",
            "application/json",
            headers,
            body.as_bytes(),
        )
    }

    /// The last answer's `Fennec-Seq`.
    pub fn seq(&self) -> Option<u64> {
        self.seq
    }

    /// Whether the last answer said when to come back (`Retry-After`).
    pub fn retry_after(&self) -> bool {
        self.retry_after
    }

    /// Sends one request and reads the whole answer: its status and body.
    pub fn request(
        &mut self,
        method: &str,
        path: &str,
        content_type: &str,
        body: &[u8],
    ) -> (u16, &[u8]) {
        self.request_with(method, path, content_type, "", body)
    }

    /// [`Http::request`] with header lines of its own, each ending in
    /// `\r\n`.
    pub fn request_with(
        &mut self,
        method: &str,
        path: &str,
        content_type: &str,
        headers: &str,
        body: &[u8],
    ) -> (u16, &[u8]) {
        self.head.clear();
        write!(
            self.head,
            "{method} {path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: {content_type}\r\n{}{headers}Content-Length: {}\r\n\r\n",
            auth_beside(headers),
            body.len()
        )
        .unwrap();
        // Head and body in one write when the body is small: two writes on
        // a socket that sends at once are two packets, and the server reads
        // the head before it waits for the rest.
        if body.len() <= 64 << 10 {
            self.head.extend_from_slice(body);
            self.w.write_all(&self.head).unwrap();
        } else {
            self.w.write_all(&self.head).unwrap();
            self.w.write_all(body).unwrap();
        }
        let status = self.read_answer();
        (status, &self.body)
    }

    /// POSTs `body` to `path`; anything but a 2xx is the bench's end.
    pub fn post(&mut self, path: &str, content_type: &str, body: &[u8]) -> &[u8] {
        let (status, out) = self.request("POST", path, content_type, body);
        assert!(
            (200..300).contains(&status),
            "POST {path}: {status} {}",
            String::from_utf8_lossy(out)
        );
        out
    }

    /// `query` with its time split, in ns: the request's write, the wait
    /// for the answer's first bytes, and the rest of it read.
    pub fn query_timed(&mut self, text: &str, params: &str) -> [u64; 3] {
        let body = format!("{{\"query\":{},\"params\":[{params}]}}", json_string(text));
        self.head.clear();
        write!(
            self.head,
            "POST /query HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\n{}Content-Length: {}\r\n\r\n",
            auth(),
            body.len()
        )
        .unwrap();
        self.head.extend_from_slice(body.as_bytes());
        let t0 = Instant::now();
        self.w.write_all(&self.head).unwrap();
        let t1 = Instant::now();
        self.r.fill_buf().unwrap();
        let t2 = Instant::now();
        let status = self.read_answer();
        let t3 = Instant::now();
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&self.body));
        [
            (t1 - t0).as_nanos() as u64,
            (t2 - t1).as_nanos() as u64,
            (t3 - t2).as_nanos() as u64,
        ]
    }

    /// `POST /query` of `text` with `params` and header lines of its own.
    pub fn query_with(&mut self, text: &str, params: &str, headers: &str) -> &[u8] {
        let body = format!("{{\"query\":{},\"params\":[{params}]}}", json_string(text));
        let (status, out) = self.request_with(
            "POST",
            "/query",
            "application/json",
            headers,
            body.as_bytes(),
        );
        assert!(
            (200..300).contains(&status),
            "POST /query: {status} {}",
            String::from_utf8_lossy(out)
        );
        out
    }

    /// `POST /query` of `text` with `params`, a JSON array's insides.
    pub fn query(&mut self, text: &str, params: &str) -> &[u8] {
        let body = format!("{{\"query\":{},\"params\":[{params}]}}", json_string(text));
        self.post("/query", "application/json", body.as_bytes())
    }

    /// The last answer's body, kept until the next request.
    pub fn body(&self) -> &[u8] {
        &self.body
    }

    /// GETs `path`; anything but a 2xx is the bench's end.
    pub fn get(&mut self, path: &str) -> &[u8] {
        let (status, out) = self.request("GET", path, "text/plain", b"");
        assert!(
            (200..300).contains(&status),
            "GET {path}: {status} {}",
            String::from_utf8_lossy(out)
        );
        out
    }

    /// The status line, the headers, and a body of `Content-Length` bytes or
    /// in chunks, into `self.body`.
    fn read_answer(&mut self) -> u16 {
        match self.try_read_answer() {
            Ok(status) => status,
            Err(e) => panic!("{e}"),
        }
    }

    fn try_read_answer(&mut self) -> std::io::Result<u16> {
        let mut status = 0u16;
        let mut len = 0usize;
        let mut chunked = false;
        let bad = |what: String| std::io::Error::new(std::io::ErrorKind::InvalidData, what);
        self.seq = None;
        self.retry_after = false;
        loop {
            self.line.clear();
            let n = self.r.read_line(&mut self.line)?;
            if n == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "the server closed the connection",
                ));
            }
            let l = self.line.trim_end();
            if status == 0 {
                status = l
                    .split_whitespace()
                    .nth(1)
                    .and_then(|s| s.parse().ok())
                    .ok_or_else(|| bad(format!("not an HTTP status line: {l}")))?;
                continue;
            }
            if l.is_empty() {
                break;
            }
            let Some((k, v)) = l.split_once(':') else {
                continue;
            };
            let v = v.trim();
            if k.eq_ignore_ascii_case("content-length") {
                len = v.parse().map_err(|_| bad(format!("Content-Length: {v}")))?;
            } else if k.eq_ignore_ascii_case("transfer-encoding") {
                chunked = v.eq_ignore_ascii_case("chunked");
            } else if k.eq_ignore_ascii_case("fennec-seq") {
                self.seq = v.parse().ok();
            } else if k.eq_ignore_ascii_case("retry-after") {
                self.retry_after = true;
            }
        }
        self.body.clear();
        if !chunked {
            self.body.resize(len, 0);
            self.r.read_exact(&mut self.body)?;
            return Ok(status);
        }
        loop {
            self.line.clear();
            self.r.read_line(&mut self.line)?;
            let size = usize::from_str_radix(self.line.trim_end(), 16)
                .map_err(|_| bad(format!("a chunk's size: {}", self.line.trim_end())))?;
            let at = self.body.len();
            self.body.resize(at + size, 0);
            self.r.read_exact(&mut self.body[at..])?;
            self.line.clear();
            self.r.read_line(&mut self.line)?;
            if size == 0 {
                return Ok(status);
            }
        }
    }
}

/// `s` as a JSON string.
pub fn json_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The `id`s of an answer's rows, in their order: `[{"id":3,..},..]`.
pub fn ids(body: &[u8]) -> Vec<i64> {
    ints(body, "id")
}

/// The integers of an answer's rows under `key`, in their order.
pub fn ints(body: &[u8], key: &str) -> Vec<i64> {
    let text = std::str::from_utf8(body).unwrap();
    let key = format!("\"{key}\":");
    text.match_indices(key.as_str())
        .filter_map(|(at, key)| {
            let rest = &text[at + key.len()..];
            let end = rest
                .find(|c: char| !c.is_ascii_digit() && c != '-')
                .unwrap_or(rest.len());
            rest[..end].parse().ok()
        })
        .collect()
}

/// A vector as JSON's array of its numbers, each the shortest text that
/// reads back as the `f32`, as a client's JSON encoder writes it.
pub fn vector_json(v: &[f32]) -> String {
    let mut s = String::with_capacity(v.len() * 12);
    s.push('[');
    for (i, x) in v.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        write_f32(&mut s, *x);
    }
    s.push(']');
    s
}

fn write_f32(s: &mut String, x: f32) {
    use std::fmt::Write as _;
    let _ = write!(s, "{x}");
}

/// How long a server this module starts has to say it listens, and a
/// container's port to be read back: the bound the connect loop before
/// them had.
const STARTS_WITHIN: Duration = Duration::from_secs(120);

/// A port the system picked, held by a listener of this process's until
/// what is to listen on it starts ([`Held::take`]): a container whose
/// address is fixed before it binds, as docs/design/conventions.md#ports
/// allows -- one a bench starts inside what it times, where a `docker port`
/// read back would be timed with it, or starts again under clients that
/// keep its address, where Docker would pick another port at each start.
/// Nothing connects to the stand-in: nothing but this process knows its
/// port while it holds it.
pub struct Held {
    port: u16,
    listener: Option<TcpListener>,
}

impl Held {
    /// A port the system picks, held from now.
    pub fn pick() -> Held {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        Held {
            port: listener.local_addr().unwrap().port(),
            listener: Some(listener),
        }
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// Lets go of the port for what starts on it now, and says which.
    pub fn take(&mut self) -> u16 {
        self.listener = None;
        self.port
    }

    /// Holds the port again once what listened on it is gone -- or
    /// another the system picks, where something took it meanwhile: the
    /// next start's either way. The same one where it comes free within a
    /// second: Docker lets go of a container's port as it removes it, and
    /// a process this one spawns holds a copy of every descriptor until it
    /// execs (posix_spawn on macOS: a listener closed beside a spawn could
    /// not be bound again for its while, every time in the tests).
    pub fn hold(&mut self) {
        if self.listener.is_some() {
            return;
        }
        let until = Instant::now() + Duration::from_secs(1);
        let listener = loop {
            match TcpListener::bind(("127.0.0.1", self.port)) {
                Ok(l) => break l,
                Err(_) if Instant::now() < until => std::thread::sleep(Duration::from_millis(10)),
                Err(_) => break TcpListener::bind("127.0.0.1:0").unwrap(),
            }
        };
        self.port = listener.local_addr().unwrap().port();
        self.listener = Some(listener);
    }
}

/// The host port Docker published `container`'s `port` on: a container a
/// bench starts asks for one Docker picks (`-p 127.0.0.1::<port>`), and
/// this reads it back, within [`STARTS_WITHIN`]. Called after the start,
/// before anything is timed.
pub fn published(container: &str, port: u16) -> u16 {
    try_published(container, port, STARTS_WITHIN).unwrap_or_else(|why| panic!("{why}"))
}

/// [`published`] within `within`, or what Docker said instead.
pub fn try_published(container: &str, port: u16, within: Duration) -> Result<u16, String> {
    let until = Instant::now() + within;
    loop {
        let out = Command::new("docker")
            .args(["port", container, &format!("{port}/tcp")])
            .output();
        // "127.0.0.1:49153": the address it is published on.
        let said = out
            .as_ref()
            .ok()
            .filter(|o| o.status.success())
            .and_then(|o| {
                let text = String::from_utf8_lossy(&o.stdout);
                text.lines().next()?.rsplit_once(':')?.1.trim().parse().ok()
            });
        if let Some(p) = said {
            return Ok(p);
        }
        if Instant::now() >= until {
            let why = match out {
                Ok(o) => format!(
                    "{}{}",
                    String::from_utf8_lossy(&o.stdout),
                    String::from_utf8_lossy(&o.stderr)
                ),
                Err(e) => e.to_string(),
            };
            return Err(format!(
                "docker port {container} {port}/tcp: {}",
                why.trim()
            ));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// fennec-server, killed when dropped, and the address it said it listens
/// on.
pub struct Server {
    child: Child,
    addr: String,
}

impl Server {
    /// `cmd`, a fennec-server told `--http 127.0.0.1:0`, started and its
    /// stderr read to its `listening on: http://<address>` line within
    /// [`STARTS_WITHIN`], as the tests find theirs
    /// (docs/design/conventions.md#ports); the rest of its stderr read off
    /// on a thread of its own, since a server writing into a pipe nobody
    /// reads stops once the pipe is full. One that ends first, or says
    /// nothing in time, is a panic with every line it wrote. `hint` follows
    /// a binary that cannot be started.
    pub fn listening(cmd: &mut Command, hint: &str) -> Server {
        let mut child = cmd
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap_or_else(|e| {
                panic!("{}: {e} -- {hint}", Path::new(cmd.get_program()).display())
            });
        let mut err = BufReader::new(child.stderr.take().unwrap());
        let (lines, said) = mpsc::channel::<String>();
        std::thread::spawn(move || {
            let mut line = Vec::new();
            loop {
                line.clear();
                if !matches!(err.read_until(b'\n', &mut line), Ok(n) if n > 0) {
                    return;
                }
                let text = String::from_utf8_lossy(&line).into_owned();
                let listening = listening_on(&text).is_some();
                if lines.send(text).is_err() || listening {
                    break;
                }
            }
            let _ = std::io::copy(&mut err, &mut std::io::sink());
        });
        let mut server = Server {
            child,
            addr: String::new(),
        };
        // "fennec-http 0.2.0 listening on: http://127.0.0.1:54321  [no auth]"
        let until = Instant::now() + STARTS_WITHIN;
        let mut wrote = String::new();
        loop {
            match said.recv_timeout(until.saturating_duration_since(Instant::now())) {
                Ok(line) => match listening_on(&line) {
                    Some(addr) => {
                        server.addr = addr.into();
                        return server;
                    }
                    None => wrote.push_str(&line),
                },
                Err(mpsc::RecvTimeoutError::Timeout) => panic!(
                    "fennec-server said nothing of listening within {} s; it wrote:\n{wrote}",
                    STARTS_WITHIN.as_secs()
                ),
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    let status = server.child.wait();
                    panic!(
                        "fennec-server ended before it listened ({status:?}); it wrote:\n{wrote}"
                    )
                }
            }
        }
    }

    /// `127.0.0.1:<port>`, as its line said.
    pub fn addr(&self) -> &str {
        &self.addr
    }

    pub fn port(&self) -> u16 {
        self.addr.rsplit_once(':').unwrap().1.parse().unwrap()
    }

    /// Its process id, to read its resident set by.
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// Stops it as a supervisor does, with SIGTERM, and waits for it: its
    /// last writes are synced on the way down, where a kill under `--sync
    /// <ms>` loses those of the last interval.
    pub fn terminate(mut self) {
        let _ = Command::new("kill")
            .args(["-TERM", &self.child.id().to_string()])
            .status();
        let _ = self.child.wait();
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

const LISTENING: &str = "listening on: http://";

/// The address a line of fennec-server's stderr says it listens on: what
/// follows [`LISTENING`], where that is an address. The usage names the
/// line too ("the `listening on: http://<address>` line"), and a server
/// refusing a flag writes its usage and ends: that line taken for this
/// one, `<address>` was the server's, a bench failed on it far from its
/// cause, and the refusal was never shown.
fn listening_on(line: &str) -> Option<&str> {
    let (_, rest) = line.split_once(LISTENING)?;
    let addr = rest.split_whitespace().next()?;
    addr.parse::<std::net::SocketAddr>().ok().map(|_| addr)
}

/// fennec-server over `file`, on a port the system picks, with `extra`
/// flags; `target` names the make target that builds it.
pub fn start_fennec(file: &Path, target: &str, extra: &[&str]) -> Server {
    // `FENNECBENCH_SERVER` names another build -- one with `--features
    // timing`, or another commit's -- to hold beside this one.
    let bin = std::env::var_os("FENNECBENCH_SERVER")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/release/fennec-server")
        });
    start_at(&bin, file, &format!("make {target} builds it"), extra)
}

/// `bin` over `file` with `--no-checkpoint` and `extra` flags, on a port
/// the system picks; `hint` follows a binary that cannot be started.
pub fn start_at(bin: &Path, file: &Path, hint: &str, extra: &[&str]) -> Server {
    Server::listening(
        Command::new(bin)
            .args(["--http", "127.0.0.1:0"])
            .args(["--file", file.to_str().unwrap(), "--no-checkpoint"])
            .args(extra),
        hint,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Taken by the tests here that spawn a process and by the one that
    /// binds a port it let go of: a spawn copies every descriptor this
    /// process holds until it execs, a listener's among them.
    static SPAWNS: Mutex<()> = Mutex::new(());

    fn spawns() -> std::sync::MutexGuard<'static, ()> {
        SPAWNS.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// `port` bound by nothing, within a second: what a container started
    /// on it binds next.
    fn comes_free(port: u16) -> bool {
        let until = Instant::now() + Duration::from_secs(1);
        while TcpListener::bind(("127.0.0.1", port)).is_err() {
            if Instant::now() >= until {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        true
    }

    /// A stand-in for fennec-server: `sh -c script`.
    fn sh(script: &str) -> Command {
        let mut c = Command::new("sh");
        c.args(["-c", script]);
        c
    }

    #[test]
    fn a_server_is_found_by_its_line() {
        let _spawns = spawns();
        let s = Server::listening(
            &mut sh("echo 'opened: x.fennec' >&2; \
                 echo 'fennec-http 0.2.0 listening on: http://127.0.0.1:54321  [no auth]' >&2; \
                 exec sleep 30"),
            "sh",
        );
        assert_eq!((s.addr(), s.port()), ("127.0.0.1:54321", 54321));
    }

    /// Its stderr is read off after the line: a server writing more than a
    /// pipe holds goes on, where one nobody reads would stop at the write.
    #[test]
    fn a_server_writing_after_its_line_is_not_held_up() {
        let dir = std::env::temp_dir().join(format!("fennec-bench-http-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let done = dir.join("done");
        let _ = std::fs::remove_file(&done);
        let _spawns = spawns();
        let _s = Server::listening(
            &mut sh(&format!(
                "echo 'listening on: http://127.0.0.1:1  [no auth]' >&2; \
                 head -c 1048576 /dev/zero >&2; touch '{}'; exec sleep 30",
                done.display()
            )),
            "sh",
        );
        let until = Instant::now() + Duration::from_secs(30);
        while !done.exists() {
            assert!(
                Instant::now() < until,
                "the server was held up by its stderr"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_server_ending_before_its_line_is_a_panic_with_what_it_wrote() {
        let _spawns = spawns();
        let e = std::panic::catch_unwind(|| {
            Server::listening(&mut sh("echo 'x.fennec: no such file' >&2; exit 3"), "sh")
        })
        .err()
        .unwrap();
        let said = e.downcast_ref::<String>().unwrap();
        assert!(said.contains("ended before it listened"), "{said}");
        assert!(said.contains("x.fennec: no such file"), "{said}");
    }

    /// A server refusing a flag -- another commit's build that lacks one a
    /// bench passes -- writes its usage, which names the line, and ends:
    /// a panic with the refusal, not a server at `<address>`.
    #[test]
    fn a_server_refusing_a_flag_is_a_panic_with_the_refusal() {
        let _spawns = spawns();
        let e = std::panic::catch_unwind(|| {
            Server::listening(
                &mut sh("echo 'unknown option: --no-such-flag' >&2; \
                     echo 'usage: fennec-server [options]' >&2; \
                     echo '      system picks: the `listening on: http://<address>`' >&2; \
                     echo '      line on stderr names it' >&2; exit 2"),
                "sh",
            )
        })
        .err()
        .expect("a usage taken for the listening line");
        let said = e.downcast_ref::<String>().unwrap();
        assert!(said.contains("ended before it listened"), "{said}");
        assert!(said.contains("unknown option: --no-such-flag"), "{said}");
    }

    #[test]
    fn a_held_port_is_nobody_else_s_until_taken() {
        let _spawns = spawns();
        let mut held = Held::pick();
        let port = held.port();
        assert!(TcpListener::bind(("127.0.0.1", port)).is_err());
        assert_eq!(held.take(), port);
        assert!(comes_free(port), "let go of once taken");
        held.hold();
        assert_eq!(held.port(), port, "held again where nothing took it");
        assert!(TcpListener::bind(("127.0.0.1", port)).is_err());
        // Taken meanwhile: another the system picks, held.
        let mut held = Held::pick();
        let port = held.take();
        assert!(comes_free(port));
        let other = TcpListener::bind(("127.0.0.1", port)).unwrap();
        held.hold();
        assert_ne!(held.port(), port);
        assert!(TcpListener::bind(("127.0.0.1", held.port())).is_err());
        drop(other);
    }
}
