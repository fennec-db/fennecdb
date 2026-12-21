//! `fennec mcp --url`: the stdio binding in front of a server's Streamable
//! HTTP endpoint, for a client that starts its tools as processes -- Claude
//! Desktop's configuration, an agent framework's stdio transport -- and a
//! database a server holds: a file is a server's alone while it runs, so a
//! second process over it is refused (`--file` takes its lock).
//!
//! Each line is posted as it came, with the headers the 2026-07-28 binding
//! mirrors from the body (`MCP-Protocol-Version`, `Mcp-Method`, `Mcp-Name`)
//! and the token from the environment, never from the command line, which
//! `ps` shows; the answer's JSON goes out as a line. The tools run on the
//! server, held to its options and to the token's rules, so the bridge
//! decides nothing. A failure of its own -- the server down, an answer that
//! is not JSON-RPC -- is answered as an error naming the bridge, so it is
//! never taken for the server's. An `https://` endpoint is reached over TLS,
//! its certificate held to Mozilla's roots or `--tls-ca`'s
//! ([`crate::dial::trust_ca`]) before the token is sent.
//!
//! What answers at the URL is read as any answer this process dialed is
//! ([`crate::http::answer`], fuzzed by `bucket_answer`): its head within its
//! bounds, its body by its length or its chunks and never to the close, at
//! most a line's [`super::LINE_MOST`], every read and write waiting
//! [`IDLE`] at most between two bytes. A message whose answer was not read
//! is the bridge's error, never sent again: the call may have run.

use super::Line;
use crate::conn::Peer;
use crate::dial::Stream;
use crate::http::answer;
use fennec_core::json;
use fennec_core::prelude::*;
use std::io::{self, BufRead, BufReader, Write};
use std::time::Duration;

/// The longest the bridge waits on its server between two bytes, writing a
/// message or reading its answer. With none, a server gone after it took a
/// request -- its host down, no reset sent -- held the bridge for ever, and
/// every message after it waited behind, the agent's tools silent until its
/// host was started again. 60 s is the official TypeScript client's own
/// default for a request (`DEFAULT_REQUEST_TIMEOUT_MSEC`), so a host waiting
/// as long as it does by default has given up on the call by then; a flag
/// would only grow the command line. Between two bytes, not over the whole
/// answer: a large one read slowly is read.
pub const IDLE: Duration = Duration::from_secs(IDLE_SECS);
/// [`IDLE`] in seconds, as limits.html says it (`limits_docs` reads it here).
const IDLE_SECS: u64 = 60;

/// Where the bridge posts: the endpoint's address -- `host:port`, or
/// `https://host:port` over TLS ([`crate::dial::tls_of`]) -- its `Host`,
/// its path, the token sent with every message, and how long a read or a
/// write waits between two bytes ([`IDLE`]; a test's shorter).
#[derive(Clone, Debug)]
pub struct Upstream {
    pub addr: String,
    pub host: String,
    pub path: String,
    pub token: Option<String>,
    pub idle: Duration,
}

impl Upstream {
    /// `http://host:port/_mcp` or `https://...`, or `/t/<tenant>/_mcp` on a
    /// tenant node or a router; the path is `/_mcp` when the URL names
    /// none.
    pub fn parse(url: &str, token: Option<String>) -> std::result::Result<Upstream, String> {
        if !url.starts_with("http://") && !url.starts_with(crate::dial::HTTPS) {
            return Err(format!(
                "`{url}` is not an http:// or https:// URL: http://127.0.0.1:8080/_mcp"
            ));
        }
        let (addr, path) = crate::dial::split_url(url)?;
        Ok(Upstream {
            host: crate::dial::authority(&addr).to_string(),
            addr,
            path: match path.as_str() {
                "" => "/_mcp".to_string(),
                _ => path,
            },
            token,
            idle: IDLE,
        })
    }

    /// What the log says once where a token goes to another machine over
    /// plain HTTP: anyone on the way reads it, and with it whatever the
    /// token may -- the server's own token, perhaps. Said, not refused, as
    /// a bucket's plain endpoint is said: no other bearer client here
    /// refuses one, and a TLS front on a private network is the user's to
    /// know of.
    pub fn plain_past_loopback(&self) -> Option<String> {
        if self.token.is_none() || crate::dial::tls_of(&self.addr).0 || on_this_machine(&self.host)
        {
            return None;
        }
        Some(format!(
            "http://{}{} is plain HTTP to another machine: the token crosses the network \
             unencrypted with every message (an https:// URL, or a TLS front, keeps it)",
            self.host, self.path
        ))
    }
}

/// Whether `authority`'s host is this machine: `localhost` or a loopback
/// address, as fennec-bucket judges its endpoint.
fn on_this_machine(authority: &str) -> bool {
    let host = match authority.rsplit_once(':') {
        Some((h, p)) if p.bytes().all(|b| b.is_ascii_digit()) => h,
        _ => authority,
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|a| a.is_loopback())
}

/// What the bridge reads of a message to send it: its id, its method, the
/// tool it calls and the revision it names.
struct Seen {
    id: Option<Value>,
    method: Option<String>,
    name: Option<String>,
    version: Option<String>,
}

fn seen(text: &str) -> Seen {
    let mut s = Seen {
        id: None,
        method: None,
        name: None,
        version: None,
    };
    let Ok(Value::Object(m)) = json::parse_json(text.trim()) else {
        return s;
    };
    let get =
        |m: &[(String, Value)], k: &str| m.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
    s.id = get(&m, "id").filter(|v| matches!(v, Value::Int(_) | Value::Text(_)));
    if let Some(Value::Text(t)) = get(&m, "method") {
        s.method = Some(t);
    }
    if let Some(Value::Object(p)) = get(&m, "params") {
        if let Some(Value::Text(n)) = get(&p, "name") {
            s.name = Some(n);
        }
        if let Some(Value::Object(meta)) = get(&p, "_meta") {
            if let Some(Value::Text(v)) = get(&meta, "io.modelcontextprotocol/protocolVersion") {
                s.version = Some(v);
            }
        }
    }
    s
}

/// A header value as the binding sends one that is not plain ASCII, or
/// that could be taken for an encoded one: `=?base64?...?=`.
fn header_value(v: &str) -> String {
    let plain = v.bytes().all(|b| (0x20..0x7f).contains(&b))
        && v.trim() == v
        && !(v.starts_with("=?base64?") && v.ends_with("?="));
    match plain {
        true => v.to_string(),
        false => format!("=?base64?{}?=", crate::crypto::b64_encode(v.as_bytes())),
    }
}

/// An error of the bridge's own, answering the message `id` names.
fn own_error(id: Option<&Value>, why: &str) -> String {
    let mut out = String::from("{\"jsonrpc\":\"2.0\"");
    if let Some(id) = id {
        out.push_str(",\"id\":");
        json::value_into(&mut out, id);
    }
    out.push_str(",\"error\":{\"code\":-32603,\"message\":");
    json::escape_into(&mut out, &format!("fennec mcp: {why}"));
    out.push_str("}}");
    out
}

/// Posts each line of `input` to `up` and writes each answer to `output`,
/// until the input ends.
pub fn bridge(up: &Upstream, mut input: impl BufRead, mut output: impl Write) -> io::Result<()> {
    let mut conn: Option<BufReader<Stream>> = None;
    // The revision an `initialize` agreed on, which a handshake client's
    // later requests carry as a header the bridge adds for it.
    let mut negotiated: Option<String> = None;
    let mut line = Vec::new();
    loop {
        match super::line_within(&mut input, &mut line, super::LINE_MOST)? {
            Line::End => return Ok(()),
            Line::Read => {}
            // Its id is somewhere in what was let go: answered as no
            // request's, as the server answers a message it could not read.
            Line::Past => {
                let why = format!("a message longer than {} bytes, not sent", super::LINE_MOST);
                writeln!(output, "{}", own_error(None, &why))?;
                output.flush()?;
                continue;
            }
        }
        let Ok(text) = std::str::from_utf8(&line) else {
            continue;
        };
        let text = text.trim();
        if text.is_empty() {
            continue;
        }
        let msg = seen(text);
        // A cancel is stdio's alone: over HTTP closing the stream cancels,
        // and the call it names has been answered by the time it is read.
        if msg.method.as_deref() == Some("notifications/cancelled") {
            continue;
        }
        let mut headers: Vec<(&str, String)> = Vec::new();
        if let Some(v) = msg.version.clone().or_else(|| negotiated.clone()) {
            headers.push(("MCP-Protocol-Version", v));
        }
        if let Some(m) = &msg.method {
            headers.push(("Mcp-Method", header_value(m)));
            if m == "tools/call" {
                if let Some(n) = &msg.name {
                    headers.push(("Mcp-Name", header_value(n)));
                }
            }
        }
        let answer = match post(&mut conn, up, &headers, text.as_bytes()) {
            Err(failed) => msg.id.as_ref().map(|id| {
                let why = match failed {
                    Failed::Unreached(e) => format!("could not reach {}{}: {e}", up.host, up.path),
                    Failed::Unanswered(e) => unanswered(up, &e),
                };
                own_error(Some(id), &why)
            }),
            Ok((202, _)) => None,
            Ok((status, body)) => {
                let body = String::from_utf8_lossy(&body).trim().to_string();
                match json::parse_json(&body) {
                    // JSON-RPC 2.0's, as the server reads a message: a body
                    // merely naming `jsonrpc` -- another server's, a proxy's
                    // -- was relayed as an answer.
                    Ok(Value::Object(m))
                        if m.iter().any(|(k, v)| {
                            k == "jsonrpc" && matches!(v, Value::Text(t) if t == "2.0")
                        }) =>
                    {
                        if msg.method.as_deref() == Some("initialize") {
                            negotiated = agreed(&m);
                        }
                        Some(one_line(body))
                    }
                    // `{"error": ...}`: the server's own refusal, a token's
                    // 401 or a path that is not an endpoint.
                    other => msg.id.as_ref().map(|id| {
                        let why = match other {
                            Ok(Value::Object(m)) => m
                                .iter()
                                .find(|(k, _)| k == "error")
                                .and_then(|(_, v)| match v {
                                    Value::Text(t) => Some(t.clone()),
                                    _ => None,
                                })
                                .unwrap_or(body),
                            _ => body,
                        };
                        let hint = match status {
                            401 => " (the token is FENNEC_TOKEN's)",
                            404 => " (is the server started with --mcp?)",
                            _ => "",
                        };
                        own_error(
                            Some(id),
                            &format!("the server answered {status}: {why}{hint}"),
                        )
                    }),
                }
            }
        };
        if let Some(a) = answer {
            output.write_all(a.as_bytes())?;
            output.write_all(b"\n")?;
            output.flush()?;
        }
    }
}

/// An answer's JSON as one line, as stdio has a message: in a text that
/// parsed a CR or an LF is whitespace between tokens -- a string holds
/// neither raw, which the reader refuses -- so a space reads as it did. A
/// server or a proxy that writes its JSON over lines had each line taken
/// for a message. Written again from its value it would not be: a number
/// past an `i64` is read as a float.
fn one_line(body: String) -> String {
    match body.bytes().any(|b| b == b'\r' || b == b'\n') {
        true => body.replace(['\r', '\n'], " "),
        false => body,
    }
}

/// Why a message was answered with no answer read: the call may have run,
/// a write with it, so it is never sent again.
fn unanswered(up: &Upstream, e: &io::Error) -> String {
    let what = match e.kind() {
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => format!(
            "{}{} was silent for {:?}, writing the message or its answer",
            up.host, up.path, up.idle
        ),
        _ => format!("no answer was read from {}{}: {e}", up.host, up.path),
    };
    format!("{what}; the call may have run, a write with it: read before making it again")
}

/// The revision an `initialize` result names.
fn agreed(m: &[(String, Value)]) -> Option<String> {
    let result = m.iter().find(|(k, _)| k == "result")?;
    let Value::Object(r) = &result.1 else {
        return None;
    };
    match r.iter().find(|(k, _)| k == "protocolVersion") {
        Some((_, Value::Text(v))) => Some(v.clone()),
        _ => None,
    }
}

/// A connection to the endpoint, its name looked up, its connect and over
/// TLS its handshake each within 5 s ([`crate::dial::connect`]), then every
/// read and write on it within `up.idle` of the byte before: a socket's
/// timeouts, which a TLS session's reads and writes meet too.
fn connect(up: &Upstream) -> io::Result<Stream> {
    let s = crate::dial::connect(&up.addr, Duration::from_secs(5))?;
    s.set_read_timeout(Some(up.idle))?;
    s.set_write_timeout(Some(up.idle))?;
    Ok(s)
}

/// Why [`post`] has no answer.
enum Failed {
    /// No connection was made: nothing was sent.
    Unreached(io::Error),
    /// The message went, whole or in part, and no answer was read.
    Unanswered(io::Error),
}

/// Whether a kept connection was closed by the server meanwhile -- its idle
/// timeout -- so the message goes on a new one rather than be sent into a
/// closed one and sent again: a write sent twice is two rows. Over TLS what
/// arrived is read as TLS, so a `close_notify` is the end it is
/// ([`Stream::peer`]).
fn closed(conn: &mut BufReader<Stream>) -> bool {
    if !conn.buffer().is_empty() {
        return true;
    }
    !matches!(conn.get_mut().peer(), Ok(Peer::Quiet))
}

fn post(
    conn: &mut Option<BufReader<Stream>>,
    up: &Upstream,
    headers: &[(&str, String)],
    body: &[u8],
) -> std::result::Result<(u16, Vec<u8>), Failed> {
    if conn.as_mut().is_some_and(closed) {
        *conn = None;
    }
    if conn.is_none() {
        *conn = Some(BufReader::new(connect(up).map_err(Failed::Unreached)?));
    }
    let r = conn.as_mut().expect("a connection");
    let mut head = format!(
        "POST {} HTTP/1.1\r\nHost: {}\r\nContent-Type: application/json\r\n\
         Accept: application/json, text/event-stream\r\nContent-Length: {}\r\n",
        up.path,
        up.host,
        body.len()
    );
    if let Some(t) = &up.token {
        head.push_str(&format!("Authorization: Bearer {t}\r\n"));
    }
    for (k, v) in headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    let answer = (|| {
        // Head and body in one write: over TLS, one plaintext.
        crate::http::write_parts(r.get_mut(), head.as_bytes(), body)?;
        response(r)
    })();
    match answer {
        Ok((status, body, keep)) => {
            if !keep {
                *conn = None;
            }
            Ok((status, body))
        }
        Err(e) => {
            *conn = None;
            Err(Failed::Unanswered(e))
        }
    }
}

/// Who answers, as a refusal of its answer names it.
const WHO: &str = "the server";

/// An HTTP answer: its status, its body, and whether the connection stays
/// open. Read by [`answer`] as the bucket's client reads a store's: a head
/// within 16 KiB and 100 fields, an informational answer before it read
/// past within the same bounds (a front's `103`, a `100` sent unasked) and
/// a `101` refused (the bridge asks for no upgrade), a `204` or a `304` with no
/// body whatever it names, a body by its length or its chunks and at most
/// [`super::LINE_MOST`] -- refused by its length before a byte of it is
/// read -- never one read to the close, which the server could make as long
/// as it liked and a cut one pass for whole, and chunks' framing, extensions
/// and trailers read to their end, so a kept connection holds nothing of
/// this answer. Each refusal ends the connection.
fn response(r: &mut impl BufRead) -> io::Result<(u16, Vec<u8>, bool)> {
    let mut stream = false;
    let head = answer::read_head(r, WHO, |name, value| {
        if name.eq_ignore_ascii_case(b"content-type") {
            stream = value
                .get(..17)
                .is_some_and(|t| t.eq_ignore_ascii_case(b"text/event-stream"));
        }
    })?;
    if stream {
        return Err(io::Error::other(
            "the server answered with an event stream, which this bridge does not read",
        ));
    }
    let framing = answer::framing(&head, false, WHO)?;
    let most = super::LINE_MOST;
    let mut body = answer::Held::new(most, WHO);
    answer::read_body(r, framing, most as u64, &mut body, WHO)?;
    Ok((head.status, body.bytes, !head.close))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{TcpListener, TcpStream};
    use std::sync::mpsc;
    use std::time::Instant;

    fn read(wire: &[u8]) -> io::Result<(u16, Vec<u8>, bool)> {
        response(&mut BufReader::new(wire))
    }

    fn refused(wire: &[u8], why: &str) {
        let e = read(wire).unwrap_err().to_string();
        assert!(e.contains(why), "{e}");
    }

    /// An answer is read by its framing alone, held to a line's bound and
    /// to the head's, and never to the connection's close.
    #[test]
    fn an_answer_is_read_by_its_framing_and_held_to_its_bounds() {
        let (status, body, keep) = read(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}").unwrap();
        assert_eq!((status, body.as_slice(), keep), (200, &b"{}"[..], true));
        // Chunks, an extension and a trailer read to their end.
        let chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n\
            1\r\n{\r\n1;x=y\r\n}\r\n0\r\nX-Trailer: 1\r\n\r\n";
        let (status, body, keep) = read(chunked).unwrap();
        assert_eq!((status, body.as_slice(), keep), (200, &b"{}"[..], false));
        // A 204 and a 304 end at their head, whatever they name.
        for status in [204, 304] {
            let wire = format!("HTTP/1.1 {status} X\r\nContent-Type: application/json\r\n\r\n");
            assert_eq!(read(wire.as_bytes()).unwrap(), (status, Vec::new(), true));
        }
        // A line's bound taken whole, and past it by its length refused
        // before a byte of it is read.
        let most = super::super::LINE_MOST;
        let mut whole = format!("HTTP/1.1 200 OK\r\nContent-Length: {most}\r\n\r\n").into_bytes();
        whole.resize(whole.len() + most, b' ');
        assert_eq!(read(&whole).unwrap().1.len(), most);
        let past = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", most + 1);
        refused(past.as_bytes(), &format!("past the {most}"));
        let past = format!(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n",
            most + 1
        );
        refused(past.as_bytes(), &format!("past the {most}"));
        // Neither a length nor chunks: not read to the close.
        refused(
            b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{}",
            "neither a length nor chunks",
        );
        // A head line with no end, and a status line with none.
        let mut endless = b"HTTP/1.1 200 OK\r\nX-Long: ".to_vec();
        endless.resize(1 << 20, b'a');
        refused(&endless, "past its head's bound");
        refused(&[b'H'; 1 << 20], "past its head's bound");
        // A stream, by its type in any case.
        refused(
            b"HTTP/1.1 200 OK\r\nContent-Type: Text/Event-Stream\r\nContent-Length: 0\r\n\r\n",
            "event stream",
        );
        // Informational answers before it are read past, a front's `103`
        // with its fields; a `101`, asked for by no one, is refused.
        let (status, body, keep) = read(
            b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 103 Early Hints\r\nLink: </a>; rel=preload\r\n\r\n\
              HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}",
        )
        .unwrap();
        assert_eq!((status, body.as_slice(), keep), (200, &b"{}"[..], true));
        refused(
            b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: x\r\n\r\n",
            "no status",
        );
        // A chunk longer than its size, and its CRLF missing.
        refused(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n1\r\n{}\r\n0\r\n\r\n",
            "longer than its size",
        );
    }

    #[test]
    fn a_body_over_lines_is_relayed_as_one() {
        assert_eq!(
            one_line("{\r\n \"a\": 1,\n \"b\": \"x\"\n}".into()),
            "{   \"a\": 1,  \"b\": \"x\" }"
        );
        assert_eq!(one_line("{\"a\":1}".into()), "{\"a\":1}");
    }

    /// The request a stand-in server reads off `s`: its head to the empty
    /// line, then its body by its length.
    fn request(s: &mut BufReader<TcpStream>) -> Option<String> {
        let mut length = 0;
        loop {
            let mut line = String::new();
            if s.read_line(&mut line).ok()? == 0 {
                return None;
            }
            if line == "\r\n" {
                break;
            }
            if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                length = v.trim().parse().unwrap();
            }
        }
        let mut body = vec![0; length];
        io::Read::read_exact(s, &mut body).ok()?;
        Some(String::from_utf8(body).unwrap())
    }

    /// A stand-in at a port of its own, each connection it takes handed to
    /// the next of `serve` on a thread of its own.
    fn stand_in(serve: Vec<Box<dyn FnOnce(TcpStream) + Send>>, idle: Duration) -> Upstream {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for f in serve {
                let (s, _) = l.accept().unwrap();
                std::thread::spawn(move || f(s));
            }
        });
        Upstream {
            idle,
            ..Upstream::parse(&format!("http://127.0.0.1:{port}/_mcp"), None).unwrap()
        }
    }

    fn lines(out: &[u8]) -> Vec<Value> {
        let out = std::str::from_utf8(out).unwrap();
        out.lines().map(|l| json::parse_json(l).unwrap()).collect()
    }

    fn message(v: &Value) -> String {
        let Value::Object(m) = v else { panic!("{v:?}") };
        let Some((_, Value::Object(e))) = m.iter().find(|(k, _)| k == "error") else {
            return String::new();
        };
        match e.iter().find(|(k, _)| k == "message") {
            Some((_, Value::Text(t))) => t.clone(),
            _ => String::new(),
        }
    }

    fn id(v: &Value) -> Option<&Value> {
        let Value::Object(m) = v else { return None };
        m.iter().find(|(k, _)| k == "id").map(|(_, v)| v)
    }

    /// An answer out of bounds, one with no framing, a body that is not
    /// JSON-RPC 2.0 and a server gone silent are each the bridge's error
    /// for their message, the connection let go, and the next message is
    /// served; a 204 with no length is answered at once on a connection
    /// kept; a body over lines goes out as one.
    #[test]
    fn a_server_s_answer_out_of_bounds_is_the_bridge_s_error_and_the_next_message_is_served() {
        // The answers awaited meet it too, each its stand-in thread's accept
        // and write: a few hundred milliseconds was a loaded runner's pause.
        let idle = Duration::from_secs(2);
        let write = |answer: Vec<u8>| -> Box<dyn FnOnce(TcpStream) + Send> {
            Box::new(move |s: TcpStream| {
                let mut r = BufReader::new(s);
                request(&mut r).unwrap();
                r.get_mut().write_all(&answer).unwrap();
                // Kept open until the bridge lets it go.
                while request(&mut r).is_some() {}
            })
        };
        let past = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
            super::super::LINE_MOST + 1
        );
        let mut endless = b"HTTP/1.1 200 OK\r\nX-Long: ".to_vec();
        endless.resize(64 << 10, b'a');
        let kept: Box<dyn FnOnce(TcpStream) + Send> = Box::new(|s: TcpStream| {
            let mut r = BufReader::new(s);
            // A notification's 204, with no length and kept alive.
            request(&mut r).unwrap();
            r.get_mut()
                .write_all(b"HTTP/1.1 204 No Content\r\n\r\n")
                .unwrap();
            let body = "{\n  \"jsonrpc\": \"2.0\",\r\n  \"id\": 5,\n  \"result\": {}\n}";
            request(&mut r).unwrap();
            write!(
                r.get_mut(),
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
            let body = r#"{"jsonrpc":"1.0","id":6,"result":{}}"#;
            request(&mut r).unwrap();
            write!(
                r.get_mut(),
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
            // Taken, and never answered: the bridge lets the connection go.
            request(&mut r).unwrap();
            assert!(request(&mut r).is_none());
        });
        let ok = r#"{"jsonrpc":"2.0","id":8,"result":{}}"#;
        let up = stand_in(
            vec![
                write(past.into_bytes()),
                write(endless),
                write(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{}".to_vec()),
                kept,
                write(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{ok}",
                        ok.len()
                    )
                    .into_bytes(),
                ),
            ],
            idle,
        );
        let input = (1..=8)
            .map(|i| match i {
                4 => r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#.to_string(),
                i => format!(r#"{{"jsonrpc":"2.0","id":{i},"method":"ping"}}"#),
            })
            .collect::<Vec<_>>()
            .join("\n");
        let mut out = Vec::new();
        let began = Instant::now();
        bridge(&up, input.as_bytes(), &mut out).unwrap();
        assert!(began.elapsed() >= idle);
        let got = lines(&out);
        assert_eq!(got.len(), 7, "{}", String::from_utf8_lossy(&out));
        let ids: Vec<_> = got.iter().map(|v| id(v).cloned()).collect();
        let want: Vec<_> = [1, 2, 3, 5, 6, 7, 8].map(|i| Some(Value::Int(i))).to_vec();
        assert_eq!(ids, want);
        let most = super::super::LINE_MOST;
        assert!(
            message(&got[0]).contains(&format!("past the {most} it may be")),
            "{:?}",
            got[0]
        );
        assert!(
            message(&got[0]).contains("the call may have run"),
            "{:?}",
            got[0]
        );
        assert!(
            message(&got[1]).contains("past its head's bound"),
            "{:?}",
            got[1]
        );
        assert!(
            message(&got[2]).contains("neither a length nor chunks"),
            "{:?}",
            got[2]
        );
        assert_eq!(message(&got[3]), "", "{:?}", got[3]);
        assert!(!String::from_utf8_lossy(&out).contains("\"jsonrpc\": \"2.0\",\r"));
        assert!(
            message(&got[4]).contains("the server answered 200"),
            "{:?}",
            got[4]
        );
        assert!(
            message(&got[5]).contains("was silent for 2s"),
            "{:?}",
            got[5]
        );
        assert_eq!(message(&got[6]), "", "{:?}", got[6]);
    }

    /// A server that takes a connection and reads nothing holds the
    /// bridge's write no longer than its bound: the message is the bridge's
    /// error, and the next one goes on a connection of its own.
    #[test]
    fn a_server_that_reads_nothing_holds_a_message_no_longer_than_its_bound() {
        let idle = Duration::from_secs(2);
        let (done, ended) = mpsc::channel::<()>();
        let ok = r#"{"jsonrpc":"2.0","id":2,"result":{}}"#;
        let answer = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{ok}",
            ok.len()
        );
        let up = stand_in(
            vec![
                Box::new(move |s: TcpStream| {
                    // Held, never read, until the bridge is done.
                    let _ = ended.recv();
                    drop(s);
                }),
                Box::new(move |s: TcpStream| {
                    let mut r = BufReader::new(s);
                    request(&mut r).unwrap();
                    r.get_mut().write_all(answer.as_bytes()).unwrap();
                }),
            ],
            idle,
        );
        // Past what the two sockets' buffers hold, under a line's bound.
        let big = "x".repeat(32 << 20);
        let input = format!(
            "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\",\"params\":{{\"pad\":\"{big}\"}}}}\n\
             {{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}}\n"
        );
        let mut out = Vec::new();
        let began = Instant::now();
        bridge(&up, input.as_bytes(), &mut out).unwrap();
        assert!(began.elapsed() >= idle);
        done.send(()).unwrap();
        let got = lines(&out);
        assert_eq!(got.len(), 2, "{}", String::from_utf8_lossy(&out));
        assert!(
            message(&got[0]).contains("was silent for 2s"),
            "{:?}",
            got[0]
        );
        assert_eq!(id(&got[1]), Some(&Value::Int(2)));
        assert_eq!(message(&got[1]), "");
    }

    /// A line on stdin past its bound is the bridge's error, with no id --
    /// the id is in what was let go -- and is never sent: the server reads
    /// only the line after it, which is answered.
    #[test]
    fn a_line_past_its_bound_is_not_sent_and_the_next_is() {
        let (tell, told) = mpsc::channel::<Vec<String>>();
        let ok = r#"{"jsonrpc":"2.0","id":2,"result":{}}"#;
        let answer = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{ok}",
            ok.len()
        );
        let up = stand_in(
            vec![Box::new(move |s: TcpStream| {
                let mut r = BufReader::new(s);
                let mut read = Vec::new();
                while let Some(body) = request(&mut r) {
                    read.push(body);
                    r.get_mut().write_all(answer.as_bytes()).unwrap();
                }
                tell.send(read).unwrap();
            })],
            IDLE,
        );
        let ping = r#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#;
        // The bound and its `\n` a byte past it, off a source holding none
        // of it.
        let most = super::super::LINE_MOST;
        let tail = format!("\n{ping}\n");
        let input = BufReader::new(io::Read::chain(
            io::Read::take(io::repeat(b'x'), most as u64),
            tail.as_bytes(),
        ));
        let mut out = Vec::new();
        bridge(&up, input, &mut out).unwrap();
        let text = String::from_utf8_lossy(&out);
        assert!(
            text.starts_with(r#"{"jsonrpc":"2.0","error":{"code":-32603,"#),
            "{text}"
        );
        let got = lines(&out);
        assert_eq!(got.len(), 2, "{text}");
        assert_eq!(id(&got[0]), None, "{:?}", got[0]);
        assert!(
            message(&got[0]).contains(&format!("longer than {most} bytes, not sent")),
            "{:?}",
            got[0]
        );
        assert_eq!(id(&got[1]), Some(&Value::Int(2)));
        assert_eq!(message(&got[1]), "");
        // The bridge let its connection go as it ended: what the server read.
        let read = told.recv_timeout(Duration::from_secs(60)).unwrap();
        assert_eq!(read, [ping]);
    }

    #[test]
    fn a_token_sent_in_the_clear_to_another_machine_is_said() {
        let t = Some("t".to_string());
        let said = |url: &str, token: &Option<String>| {
            Upstream::parse(url, token.clone())
                .unwrap()
                .plain_past_loopback()
        };
        let w = said("http://db.example:8080/_mcp", &t).unwrap();
        assert!(
            w.contains("http://db.example:8080/_mcp is plain HTTP"),
            "{w}"
        );
        assert!(said("http://10.0.0.5/_mcp", &t).is_some());
        for here in [
            "http://127.0.0.1:8080",
            "http://localhost:8080",
            "http://LOCALHOST",
            "http://[::1]:9000",
        ] {
            assert_eq!(said(here, &t), None, "{here}");
        }
        assert_eq!(said("http://db.example/_mcp", &None), None);
        if cfg!(feature = "tls") {
            assert_eq!(said("https://db.example/_mcp", &t), None);
        }
    }

    #[test]
    fn an_endpoint_url_is_read_into_where_to_post() {
        let up = Upstream::parse("http://127.0.0.1:8080/t/acme/_mcp", None).unwrap();
        assert_eq!(
            (up.addr.as_str(), up.host.as_str(), up.path.as_str()),
            ("127.0.0.1:8080", "127.0.0.1:8080", "/t/acme/_mcp")
        );
        let up = Upstream::parse("http://localhost", None).unwrap();
        assert_eq!(
            (up.addr.as_str(), up.path.as_str()),
            ("localhost:80", "/_mcp")
        );
        let up = Upstream::parse("http://[::1]:9000/_mcp", None).unwrap();
        assert_eq!(up.addr, "[::1]:9000");
        if cfg!(feature = "tls") {
            let up = Upstream::parse("https://db.example/_mcp", None).unwrap();
            assert_eq!(
                (up.addr.as_str(), up.host.as_str(), up.path.as_str()),
                ("https://db.example:443", "db.example:443", "/_mcp")
            );
        } else {
            assert!(Upstream::parse("https://db.example/_mcp", None)
                .unwrap_err()
                .contains("TLS"));
        }
        assert!(Upstream::parse("db.example/_mcp", None).is_err());
    }

    #[test]
    fn a_header_value_outside_plain_ascii_goes_in_base64() {
        assert_eq!(header_value("search"), "search");
        assert_eq!(header_value(" padded "), "=?base64?IHBhZGRlZCA=?=");
        assert_eq!(
            header_value("Hello, 世界"),
            "=?base64?SGVsbG8sIOS4lueVjA==?="
        );
        assert_eq!(
            header_value("=?base64?literal?="),
            "=?base64?PT9iYXNlNjQ/bGl0ZXJhbD89?="
        );
    }
}
