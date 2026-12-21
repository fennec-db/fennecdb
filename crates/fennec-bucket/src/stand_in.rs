//! A stand-in S3 server, for the tests of what writes and reads a bucket
//! and for a docs page's dry run (`examples/stand_in.rs`): path-style
//! PUT, GET with a range, HEAD, DELETE, ListObjectsV2, the multipart calls
//! and ListMultipartUploads, `If-None-Match: *` and `If-Match`, user
//! metadata -- and faults a test sets through its handle: a connection
//! dropped before or after a write lands, a status for the next requests,
//! a request held or hung until a gate opens, a slow write, a store that
//! ignores `If-None-Match`, a hostile listing.
//!
//! It lists keys in R2's order unless a test asks for S3's bytes
//! ([`StandIn::list_in`], `fennec_http::objects::Order`): a key that is a
//! proper prefix of another comes after it where the longer one's next
//! byte is at or below `9`, as R2 was measured to list them, so whatever a
//! test writes and lists meets the one order seen to differ.
//!
//! Every request's signature is checked by a path of its own, from the
//! bytes as they came: the path decoded and encoded again, the query taken
//! apart and sorted, the headers the request says it signed read off the
//! wire, every `x-amz-` header held to have been signed, the payload held
//! to its hash -- the signature compared by `crypto::ct_eq`. A request the
//! client signs other than as it sends it fails here. A request past 15
//! minutes of the stand-in's clock is refused `RequestTimeTooSkewed`, its
//! `Date` saying the stand-in's time; a signature that does not match is
//! answered as AWS answers it, the string it signed and its canonical
//! request echoed, which the client must never show.
//!
//! It listens on port 0 of the loopback address, one thread a connection,
//! and serves until its handle drops.

use crate::sign;
use fennec_http::crypto::{ct_eq, hmac_sha256, sha256, Secret};
pub use fennec_http::objects::Order;
use std::collections::{BTreeMap, HashMap};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// A key pair the stand-in takes, and the session token it asks with it.
pub struct Key {
    pub access: String,
    pub secret: Secret,
    pub token: Option<Secret>,
}

/// A gate a held or hung request waits at until a test opens it.
#[derive(Clone, Default)]
pub struct Gate(Arc<(Mutex<(bool, usize)>, Condvar)>);

impl Gate {
    pub fn new() -> Gate {
        Gate::default()
    }

    /// Lets every request waiting here go on, and every one after.
    pub fn open(&self) {
        lock(&self.0 .0).0 = true;
        self.0 .1.notify_all();
    }

    /// Waits until `n` requests reached the gate, at most `within`: whether
    /// they did.
    pub fn reached(&self, n: usize, within: Duration) -> bool {
        let end = Instant::now() + within;
        let mut g = lock(&self.0 .0);
        while g.1 < n {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            g = self
                .0
                 .1
                .wait_timeout(g, left)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        true
    }

    /// Waits here until opened or `stop` is set.
    fn wait(&self, stop: &AtomicBool) {
        let mut g = lock(&self.0 .0);
        g.1 += 1;
        self.0 .1.notify_all();
        while !g.0 && !stop.load(Ordering::SeqCst) {
            g = self
                .0
                 .1
                .wait_timeout(g, Duration::from_millis(50))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }
}

/// Which requests a fault falls on: those matching every part given.
#[derive(Clone, Default)]
pub struct When {
    pub method: Option<&'static str>,
    /// The key begins with this (the bucket's name left out).
    pub key: Option<String>,
    /// The request's access key.
    pub access: Option<String>,
    /// The query names this (`uploadId`, `partNumber`, `uploads`, `list-type`).
    pub query: Option<&'static str>,
}

impl When {
    pub fn any() -> When {
        When::default()
    }

    pub fn method(m: &'static str) -> When {
        When {
            method: Some(m),
            ..When::default()
        }
    }

    pub fn key(mut self, k: &str) -> When {
        self.key = Some(k.to_string());
        self
    }

    pub fn access(mut self, a: &str) -> When {
        self.access = Some(a.to_string());
        self
    }

    pub fn query(mut self, q: &'static str) -> When {
        self.query = Some(q);
        self
    }

    fn matches(&self, r: &Request) -> bool {
        self.method.is_none_or(|m| m == r.method)
            && self.key.as_deref().is_none_or(|k| r.key.starts_with(k))
            && self.access.as_deref().is_none_or(|a| a == r.access)
            && self
                .query
                .is_none_or(|q| r.query.iter().any(|(n, _)| n == q))
    }
}

/// What a listing may be made to say that no store should.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hostile {
    /// Its first two keys swapped.
    OutOfOrder,
    /// A key outside the prefix asked.
    Outside,
    /// Its first key's size 2^60.
    Huge,
    /// Its next page the page it was asked for.
    SamePage,
    /// A chunked body that never ends.
    Endless,
    /// No key or upload, and a next page named all the same: two tokens
    /// (or markers) in turn, so that no page names the one it was asked
    /// for -- a listing that never ends.
    Empty,
    /// No key or upload, and a next page named past the one asked for: a
    /// versioned bucket's delete markers as an honest store may list them,
    /// each page past one, named `0000001`, `0000002` and on, which sort
    /// before any key a test writes. Never ending where the fault does not.
    Markers,
}

/// The marker after the one a [`Hostile::Markers`] page was asked from.
fn marker_after(asked: &str) -> String {
    let n = asked.parse::<u64>().unwrap_or(0);
    format!("{:07}", n.saturating_add(1))
}

/// What a fault does to a request it falls on.
#[derive(Clone)]
pub enum Act {
    /// The request served -- a write landed -- and its connection closed
    /// unanswered: a PUT that landed and timed out.
    StoreThenDrop,
    /// The connection closed unanswered, nothing served.
    Drop,
    /// Answered with this status and error code, nothing served.
    Status(u16, &'static str),
    /// Held at the gate, then served.
    Hold(Gate),
    /// Held at the gate, then closed unanswered: a store unreachable.
    Hang(Gate),
    /// Served once the body's bytes would have come at this many a second.
    Slow(u64),
    /// Served, its answer's head and this many bytes of its body sent,
    /// then the connection closed: a read cut off.
    CutAfter(usize),
    /// A completed upload answered `200` with this `<Error>` code in its
    /// body, the upload left as it was.
    CompleteError(&'static str),
    /// A listing that says what it should not.
    Listing(Hostile),
    /// Answered with this status by a proxy in front, nothing served: an
    /// HTML page with neither a length nor chunks, its end the
    /// connection's close.
    Unframed(u16),
    /// Served, a `200`'s or a `206`'s body in chunks of 4 KiB with no
    /// length said, and the connection closed after this many bytes of it
    /// where one is given: at the body's length, after its last chunk and
    /// the line of its zero-size one, before the empty line that ends it.
    Chunks(Option<usize>),
    /// As [`Act::CutAfter`], its answer naming no ETag.
    CutNoEtag(usize),
    /// Served, its answer's head and this many bytes of its body sent,
    /// then held at the gate and the connection closed: a long read cut
    /// late.
    CutAtGate(usize, Gate),
    /// A ranged GET's `206` made to say what no store should ([`Lie`]), its
    /// body cut after this many bytes, the connection closed, where one is
    /// given.
    Ranged(Lie, Option<usize>),
    /// Served and answered, and a second answer, `200` and `stray`,
    /// written after it in the same write, unasked: a store writing past
    /// its framing.
    Twice,
    /// A `204` naming chunks, and a chunked body after it.
    NoContentWithBody,
}

/// What a resumed GET's `206` may be made to say.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lie {
    /// The range asked, short of the object's end by a byte, its body that
    /// range.
    Short,
    /// The rest, its `Content-Length` a byte short of its range.
    Length,
    /// The rest from a byte past the one asked.
    Start,
    /// The rest, named by another ETag.
    Etag,
    /// The whole object, `200`: a store that ignored `Range`.
    Whole,
    /// The rest as another object's: its range run to a length 10 000
    /// bytes past the object's, its body grown to it.
    Total,
    /// The rest in chunks, a byte short of its range, their end as it
    /// should be: a length only the chunks' end shows.
    Chunked,
    /// `416`, the object said to be this many bytes long.
    Unsatisfiable(u64),
    /// The rest answered with this status, as a transforming proxy may
    /// (`203`).
    Status(u16),
}

/// A fault: what it does, to which requests, how many more times (`None`:
/// until cleared).
#[derive(Clone)]
pub struct Fault {
    pub when: When,
    pub act: Act,
    pub times: Option<u32>,
}

/// A request the stand-in served, as its log holds it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seen {
    pub method: String,
    pub key: String,
    pub query: String,
    pub access: String,
    /// The status answered, 0 for none.
    pub status: u16,
}

struct Obj {
    body: Vec<u8>,
    etag: String,
    meta: Vec<(String, String)>,
}

struct Upload {
    bucket: String,
    key: String,
    meta: Vec<(String, String)>,
    parts: BTreeMap<u32, (Vec<u8>, String)>,
}

#[derive(Default)]
struct Store {
    objects: BTreeMap<(String, String), Obj>,
    uploads: BTreeMap<String, Upload>,
}

struct State {
    buckets: Vec<String>,
    keys: Vec<Key>,
    store: Mutex<Store>,
    faults: Mutex<Vec<Fault>>,
    seen: Mutex<Vec<Seen>>,
    /// Seconds the stand-in's clock is ahead of the machine's.
    clock: Mutex<i64>,
    ignore_if_none_match: AtomicBool,
    if_match_missing_succeeds: AtomicBool,
    /// A completion's upload looked for before its `If-None-Match`.
    upload_first: AtomicBool,
    /// Listings in byte order, S3's, rather than R2's.
    bytes_order: AtomicBool,
    /// The `Retry-After` a `429` or `503` fault answers with: its seconds,
    /// and whether as a date that many seconds past its `Date`.
    retry_after: Mutex<Option<(u64, bool)>>,
    /// The most keys or uploads a listing page holds.
    page: Mutex<usize>,
    uploads_made: AtomicU64,
    stop: AtomicBool,
}

/// A stand-in S3 server, serving until it drops.
pub struct StandIn {
    addr: SocketAddr,
    state: Arc<State>,
}

impl Drop for StandIn {
    fn drop(&mut self) {
        self.state.stop.store(true, Ordering::SeqCst);
        // The accept loop wakes to the stop at its next connection.
        let _ = TcpStream::connect_timeout(&self.addr, Duration::from_secs(1));
    }
}

impl StandIn {
    /// A stand-in holding `buckets`, taking requests signed by `keys`,
    /// listening on port 0 of the loopback address.
    pub fn start(buckets: &[&str], keys: Vec<Key>) -> io::Result<StandIn> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        let state = Arc::new(State {
            buckets: buckets.iter().map(|b| b.to_string()).collect(),
            keys,
            store: Mutex::new(Store::default()),
            faults: Mutex::new(Vec::new()),
            seen: Mutex::new(Vec::new()),
            clock: Mutex::new(0),
            ignore_if_none_match: AtomicBool::new(false),
            if_match_missing_succeeds: AtomicBool::new(false),
            upload_first: AtomicBool::new(false),
            bytes_order: AtomicBool::new(false),
            retry_after: Mutex::new(None),
            page: Mutex::new(1000),
            uploads_made: AtomicU64::new(0),
            stop: AtomicBool::new(false),
        });
        let s = Arc::clone(&state);
        std::thread::Builder::new()
            .name("stand-in-accept".into())
            .spawn(move || {
                for conn in listener.incoming() {
                    if s.stop.load(Ordering::SeqCst) {
                        return;
                    }
                    let Ok(conn) = conn else { continue };
                    let s = Arc::clone(&s);
                    let _ = std::thread::Builder::new()
                        .name("stand-in-conn".into())
                        .spawn(move || serve(&s, conn));
                }
            })?;
        Ok(StandIn { addr, state })
    }

    /// `http://127.0.0.1:<port>`.
    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    pub fn fault(&self, f: Fault) {
        lock(&self.state.faults).push(f);
    }

    /// `act` on the next `times` requests `when` falls on.
    pub fn next(&self, when: When, act: Act, times: u32) {
        self.fault(Fault {
            when,
            act,
            times: Some(times),
        });
    }

    /// Every fault set taken away.
    pub fn clear(&self) {
        lock(&self.state.faults).clear();
    }

    /// The faults set with [`When::key`] `key` taken away, every other kept:
    /// a store taking its writes again while a request it holds stays held,
    /// which a [`Self::clear`] and a fault set again would race.
    pub fn lift(&self, key: &str) {
        lock(&self.state.faults).retain(|f| f.when.key.as_deref() != Some(key));
    }

    /// A `429` or `503` fault ([`Act::Status`]) answered with `Retry-After`
    /// asking `secs`, as a number or as a date that many seconds past its
    /// `Date`; `None`, without (S3's own, which asks none).
    pub fn retry_after(&self, ask: Option<(u64, bool)>) {
        *lock(&self.state.retry_after) = ask;
    }

    /// The stand-in's clock set `secs` ahead of the machine's.
    pub fn clock_ahead(&self, secs: i64) {
        *lock(&self.state.clock) = secs;
    }

    /// A store that writes over a key whatever `If-None-Match` says.
    pub fn ignore_if_none_match(&self, on: bool) {
        self.state.ignore_if_none_match.store(on, Ordering::SeqCst);
    }

    /// A store that looks for a completion's upload before it reads its
    /// `If-None-Match`: a completion sent again after its first landed is
    /// answered `404 NoSuchUpload`, where the stand-in otherwise answers
    /// `412` -- S3 documents neither order.
    pub fn upload_first(&self, on: bool) {
        self.state.upload_first.store(on, Ordering::SeqCst);
    }

    /// A store whose `If-Match` on a missing key writes it (MinIO's
    /// measured answer), where S3 answers 404.
    pub fn if_match_missing_succeeds(&self, on: bool) {
        self.state
            .if_match_missing_succeeds
            .store(on, Ordering::SeqCst);
    }

    /// The order its listings are in: R2's until a test asks for another.
    pub fn list_in(&self, order: Order) {
        self.state
            .bytes_order
            .store(order == Order::Bytes, Ordering::SeqCst);
    }

    /// The most keys or uploads a listing page holds.
    pub fn page(&self, n: usize) {
        *lock(&self.state.page) = n.max(1);
    }

    /// The bytes a key holds.
    pub fn object(&self, bucket: &str, key: &str) -> Option<Vec<u8>> {
        lock(&self.state.store)
            .objects
            .get(&(bucket.to_string(), key.to_string()))
            .map(|o| o.body.clone())
    }

    /// A key's user metadata, `x-amz-meta-` left off each name.
    pub fn meta(&self, bucket: &str, key: &str) -> Vec<(String, String)> {
        lock(&self.state.store)
            .objects
            .get(&(bucket.to_string(), key.to_string()))
            .map(|o| o.meta.clone())
            .unwrap_or_default()
    }

    /// A key put as a store would hold it, by no request.
    pub fn put(&self, bucket: &str, key: &str, body: &[u8]) {
        let etag = etag_of(body);
        lock(&self.state.store).objects.insert(
            (bucket.to_string(), key.to_string()),
            Obj {
                body: body.to_vec(),
                etag,
                meta: Vec::new(),
            },
        );
    }

    /// The keys of a bucket, in order.
    pub fn keys(&self, bucket: &str) -> Vec<String> {
        lock(&self.state.store)
            .objects
            .keys()
            .filter(|(b, _)| b == bucket)
            .map(|(_, k)| k.clone())
            .collect()
    }

    /// An upload of `key` begun by no request, as a writer that crashed
    /// leaves one: its id.
    pub fn upload(&self, bucket: &str, key: &str) -> String {
        let n = self.state.uploads_made.fetch_add(1, Ordering::SeqCst);
        let id = format!("up{n:06}");
        let u = Upload {
            bucket: bucket.to_string(),
            key: key.to_string(),
            meta: Vec::new(),
            parts: BTreeMap::new(),
        };
        lock(&self.state.store).uploads.insert(id.clone(), u);
        id
    }

    /// The uploads in progress.
    pub fn uploads(&self) -> Vec<(String, String)> {
        lock(&self.state.store)
            .uploads
            .values()
            .map(|u| (u.bucket.clone(), u.key.clone()))
            .collect()
    }

    /// Every request served, in order.
    pub fn seen(&self) -> Vec<Seen> {
        lock(&self.state.seen).clone()
    }

    /// The log of requests emptied.
    pub fn forget(&self) {
        lock(&self.state.seen).clear();
    }
}

/// A request as it came.
struct Request {
    method: String,
    /// The path as sent, and its query string.
    raw_path: String,
    raw_query: String,
    bucket: String,
    key: String,
    /// The query, decoded, in its order.
    query: Vec<(String, String)>,
    /// Each header, its name in lowercase, in its order.
    headers: Vec<(String, Vec<u8>)>,
    body: Vec<u8>,
    access: String,
}

impl Request {
    fn header(&self, name: &str) -> Option<&[u8]> {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_slice())
    }

    fn text(&self, name: &str) -> Option<String> {
        self.header(name)
            .map(|v| String::from_utf8_lossy(v).trim().to_string())
    }

    fn param(&self, name: &str) -> Option<&str> {
        self.query
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
}

/// An answer to write.
struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    /// No body sent, its length said: a HEAD's.
    bodiless: bool,
}

impl Reply {
    fn new(status: u16) -> Reply {
        Reply {
            status,
            headers: Vec::new(),
            body: Vec::new(),
            bodiless: false,
        }
    }

    fn with(mut self, name: &str, value: impl Into<String>) -> Reply {
        self.headers.push((name.to_string(), value.into()));
        self
    }

    fn xml(mut self, body: String) -> Reply {
        self.headers
            .push(("Content-Type".into(), "application/xml".into()));
        self.body = body.into_bytes();
        self
    }
}

fn error(status: u16, code: &str, message: &str) -> Reply {
    let mut m = String::new();
    crate::xml::escape(&mut m, message);
    Reply::new(status).xml(format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Error><Code>{code}</Code><Message>{m}</Message><RequestId>stand-in</RequestId></Error>"
    ))
}

fn now(state: &State) -> i64 {
    let t = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    t + *lock(&state.clock)
}

/// `secs` as HTTP writes a time: `Sun, 06 Nov 1994 08:49:37 GMT`.
pub fn imf_date(secs: i64) -> String {
    const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let s = sign::stamp(secs);
    let n = |a: usize, b: usize| {
        std::str::from_utf8(&s[a..b])
            .unwrap_or("0")
            .parse::<usize>()
            .unwrap_or(0)
    };
    let day = DAYS[(secs.max(0) / 86_400 % 7) as usize];
    format!(
        "{day}, {:02} {} {:04} {:02}:{:02}:{:02} GMT",
        n(6, 8),
        MONTHS[n(4, 6).clamp(1, 12) - 1],
        n(0, 4),
        n(9, 11),
        n(11, 13),
        n(13, 15)
    )
}

fn etag_of(body: &[u8]) -> String {
    format!("\"{}\"", &sign::hex(&sha256(body))[..32])
}

fn percent_decode(s: &str) -> Option<Vec<u8>> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let h = std::str::from_utf8(b.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(h, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    Some(out)
}

/// The stand-in's own URI encoding, written apart from the client's: a
/// byte kept where it is a letter, a digit or one of `-_.~` (and `/` in a
/// path), every other byte `%XX`.
fn uri_encode(bytes: &[u8], keep_slash: bool) -> String {
    let mut out = String::with_capacity(bytes.len() * 3);
    for &b in bytes {
        let kept = matches!(b, b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~')
            || (keep_slash && b == b'/');
        if kept {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// A request read off the connection: `None` at its end or past the
/// bounds a test's requests keep.
fn read_request(r: &mut BufReader<TcpStream>) -> Option<Request> {
    let mut line = String::new();
    if r.read_line(&mut line).ok()? == 0 {
        return None;
    }
    let mut parts = line.trim_end().split(' ');
    let method = parts.next()?.to_string();
    let target = parts.next()?.to_string();
    let mut headers = Vec::new();
    loop {
        line.clear();
        if r.read_line(&mut line).ok()? == 0 || headers.len() > 100 {
            return None;
        }
        let l = line.trim_end_matches(['\r', '\n']);
        if l.is_empty() {
            break;
        }
        let (n, v) = l.split_once(':')?;
        headers.push((n.to_ascii_lowercase(), v.as_bytes().to_vec()));
    }
    let len = headers
        .iter()
        .find(|(n, _)| n == "content-length")
        .and_then(|(_, v)| String::from_utf8_lossy(v).trim().parse::<usize>().ok())
        .unwrap_or(0);
    if len > 256 << 20 {
        return None;
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body).ok()?;
    let (raw_path, raw_query) = target.split_once('?').unwrap_or((&target, ""));
    let path = String::from_utf8(percent_decode(raw_path)?).ok()?;
    let mut query = Vec::new();
    for kv in raw_query.split('&').filter(|s| !s.is_empty()) {
        let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
        query.push((
            String::from_utf8(percent_decode(k)?).ok()?,
            String::from_utf8(percent_decode(v)?).ok()?,
        ));
    }
    let path = path.strip_prefix('/')?;
    let (bucket, key) = path.split_once('/').unwrap_or((path, ""));
    Some(Request {
        method,
        raw_path: raw_path.to_string(),
        raw_query: raw_query.to_string(),
        bucket: bucket.to_string(),
        key: key.to_string(),
        query,
        headers,
        body,
        access: String::new(),
    })
}

/// The request's signature checked from its bytes: `Err` with the answer
/// a store gives one it refuses.
fn verify(state: &State, r: &mut Request) -> Result<(), Reply> {
    let denied = |m: &str| error(403, "AccessDenied", m);
    let auth = r
        .text("authorization")
        .ok_or_else(|| denied("Anonymous access is not taken"))?;
    let rest = auth
        .strip_prefix("AWS4-HMAC-SHA256 ")
        .ok_or_else(|| denied("Unsupported authorization"))?;
    let mut credential = "";
    let mut signed = "";
    let mut given = "";
    for part in rest.split(',') {
        let (n, v) = part
            .trim()
            .split_once('=')
            .ok_or_else(|| denied("A malformed authorization"))?;
        match n {
            "Credential" => credential = v,
            "SignedHeaders" => signed = v,
            "Signature" => given = v,
            _ => return Err(denied("A malformed authorization")),
        }
    }
    let scope: Vec<&str> = credential.split('/').collect();
    let [access, day, region, service, terminal] = scope[..] else {
        return Err(denied("A malformed credential"));
    };
    r.access = access.to_string();
    let Some(key) = state.keys.iter().find(|k| k.access == access) else {
        return Err(error(
            403,
            "InvalidAccessKeyId",
            "The AWS access key Id you provided does not exist in our records.",
        ));
    };
    let amz_date = r.text("x-amz-date").unwrap_or_default();
    let names: Vec<&str> = signed.split(';').collect();
    if service != "s3"
        || terminal != "aws4_request"
        || !names.contains(&"host")
        || !names.contains(&"x-amz-date")
    {
        return Err(denied("A malformed credential"));
    }
    if amz_date.len() != 16 || !amz_date.starts_with(day) {
        return Err(denied("The date of the request is not its credential's"));
    }
    // Every x-amz- header signed, as S3 asks.
    if r.headers
        .iter()
        .any(|(n, _)| n.starts_with("x-amz-") && !names.contains(&n.as_str()))
    {
        return Err(denied(
            "There were headers present in the request which were not signed",
        ));
    }
    match (&key.token, r.header("x-amz-security-token")) {
        (Some(t), Some(given_token)) if ct_eq(t.as_bytes(), given_token.trim_ascii()) => {}
        (None, None) => {}
        _ => {
            return Err(error(
                403,
                "InvalidToken",
                "The provided token is malformed or otherwise invalid.",
            ))
        }
    }
    // The time, held to 15 minutes of the stand-in's clock.
    let t = {
        let b = amz_date.as_bytes();
        let n = |a: usize, z: usize| {
            std::str::from_utf8(&b[a..z])
                .ok()
                .and_then(|s| s.parse::<i64>().ok())
        };
        match (n(0, 4), n(4, 6), n(6, 8), n(9, 11), n(11, 13), n(13, 15)) {
            (Some(y), Some(m), Some(d), Some(hh), Some(mm), Some(ss)) => {
                sign::seconds(y, m, d, hh, mm, ss)
            }
            _ => return Err(denied("A malformed date")),
        }
    };
    if (t - now(state)).abs() > 15 * 60 {
        return Err(error(
            403,
            "RequestTimeTooSkewed",
            "The difference between the request time and the current time is too large.",
        ));
    }
    let payload = r.text("x-amz-content-sha256").unwrap_or_default();
    if payload != "UNSIGNED-PAYLOAD" && payload != sign::hex(&sha256(&r.body)) {
        return Err(error(
            400,
            "XAmzContentSHA256Mismatch",
            "The provided 'x-amz-content-sha256' header does not match what was computed.",
        ));
    }
    // The canonical request, from the bytes as they came.
    let path = uri_encode(&percent_decode(&r.raw_path).unwrap_or_default(), true);
    let mut pairs: Vec<(String, String)> = r
        .raw_query
        .split('&')
        .filter(|s| !s.is_empty())
        .map(|kv| {
            let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
            let enc = |s: &str| uri_encode(&percent_decode(s).unwrap_or_default(), false);
            (enc(k), enc(v))
        })
        .collect();
    pairs.sort();
    let query = pairs
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&");
    let mut creq = format!("{}\n{path}\n{query}\n", r.method);
    for n in &names {
        let v = r
            .headers
            .iter()
            .filter(|(h, _)| h == n)
            .map(|(_, v)| v.clone())
            .next();
        let Some(v) = v else {
            return Err(denied("A signed header is not in the request"));
        };
        let v = String::from_utf8_lossy(&v)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        creq.push_str(&format!("{n}:{v}\n"));
    }
    creq.push_str(&format!("\n{signed}\n{payload}"));
    let sts = format!(
        "AWS4-HMAC-SHA256\n{amz_date}\n{day}/{region}/s3/aws4_request\n{}",
        sign::hex(&sha256(creq.as_bytes()))
    );
    let mut k = hmac_sha256(
        format!("AWS4{}", key.secret.as_str()).as_bytes(),
        day.as_bytes(),
    );
    for part in [region.as_bytes(), b"s3", b"aws4_request"] {
        k = hmac_sha256(&k, part);
    }
    let want = sign::hex(&hmac_sha256(&k, sts.as_bytes()));
    if !ct_eq(want.as_bytes(), given.as_bytes()) {
        // As AWS answers: the string signed and the canonical request
        // echoed, which carry the session token's header.
        let mut s = String::new();
        crate::xml::escape(&mut s, &sts);
        let mut c = String::new();
        crate::xml::escape(&mut c, &creq);
        return Err(Reply::new(403).xml(format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Error><Code>SignatureDoesNotMatch</Code>\
             <Message>The request signature we calculated does not match the signature you provided. \
             Check your key and signing method.</Message><AWSAccessKeyId>{access}</AWSAccessKeyId>\
             <StringToSign>{s}</StringToSign><CanonicalRequest>{c}</CanonicalRequest></Error>"
        )));
    }
    Ok(())
}

/// The fault the next request `r` meets, counted.
fn fault_for(state: &State, r: &Request) -> Option<Act> {
    let mut faults = lock(&state.faults);
    let i = faults.iter().position(|f| f.when.matches(r))?;
    let act = faults[i].act.clone();
    if let Some(n) = &mut faults[i].times {
        *n -= 1;
        if *n == 0 {
            faults.remove(i);
        }
    }
    Some(act)
}

fn write_reply(w: &mut TcpStream, state: &State, reply: &Reply) -> io::Result<()> {
    w.write_all(&reply_bytes(state, reply))?;
    w.flush()
}

/// `reply` as it goes on the wire, its head and its body.
fn reply_bytes(state: &State, reply: &Reply) -> Vec<u8> {
    let reason = match reply.status {
        200 => "OK",
        204 => "No Content",
        206 => "Partial Content",
        304 => "Not Modified",
        400 => "Bad Request",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        412 => "Precondition Failed",
        203 => "Non-Authoritative Information",
        416 => "Requested Range Not Satisfiable",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        503 => "Service Unavailable",
        _ => "Answer",
    };
    let mut head = format!(
        "HTTP/1.1 {} {reason}\r\nDate: {}\r\nServer: fennec-stand-in\r\n",
        reply.status,
        imf_date(now(state))
    );
    for (n, v) in &reply.headers {
        head.push_str(&format!("{n}: {v}\r\n"));
    }
    if reply.status != 204 {
        head.push_str(&format!("Content-Length: {}\r\n", reply.body.len()));
    }
    head.push_str("\r\n");
    let mut bytes = head.into_bytes();
    if !reply.bodiless && reply.status != 204 {
        bytes.extend_from_slice(&reply.body);
    }
    bytes
}

/// One connection's requests, one after another, until it ends.
fn serve(state: &State, conn: TcpStream) {
    let _ = conn.set_read_timeout(Some(Duration::from_secs(60)));
    let _ = conn.set_nodelay(true);
    let Ok(mut w) = conn.try_clone() else { return };
    let mut r = BufReader::new(conn);
    while !state.stop.load(Ordering::SeqCst) {
        let Some(mut req) = read_request(&mut r) else {
            return;
        };
        let mut seen = Seen {
            method: req.method.clone(),
            key: req.key.clone(),
            query: req.raw_query.clone(),
            access: String::new(),
            status: 0,
        };
        let verified = verify(state, &mut req);
        seen.access = req.access.clone();
        let reply = match verified {
            Err(reply) => reply,
            Ok(()) => match fault_for(state, &req) {
                None => handle(state, &req, None),
                Some(Act::Drop) => {
                    lock(&state.seen).push(seen);
                    return;
                }
                Some(Act::StoreThenDrop) => {
                    let _ = handle(state, &req, None);
                    lock(&state.seen).push(seen);
                    return;
                }
                Some(Act::Hang(g)) => {
                    g.wait(&state.stop);
                    lock(&state.seen).push(seen);
                    return;
                }
                Some(Act::Hold(g)) => {
                    g.wait(&state.stop);
                    handle(state, &req, None)
                }
                Some(Act::Slow(rate)) => {
                    let ms = (req.body.len() as u64).saturating_mul(1000) / rate.max(1);
                    std::thread::sleep(Duration::from_millis(ms));
                    handle(state, &req, None)
                }
                Some(Act::Status(s, code)) => {
                    let e = error(s, code, "A fault the test set");
                    match *lock(&state.retry_after) {
                        Some((secs, date)) if matches!(s, 429 | 503) => e.with(
                            "Retry-After",
                            if date {
                                imf_date(now(state) + secs as i64)
                            } else {
                                secs.to_string()
                            },
                        ),
                        _ => e,
                    }
                }
                Some(Act::CutAfter(n)) => {
                    let mut reply = handle(state, &req, None);
                    seen.status = reply.status;
                    lock(&state.seen).push(seen);
                    let whole = reply.body.len();
                    reply.body.truncate(n);
                    let _ = write_cut(&mut w, state, &reply, whole);
                    return;
                }
                Some(Act::Listing(Hostile::Endless)) => {
                    seen.status = 200;
                    lock(&state.seen).push(seen);
                    let _ = endless(&mut w, state);
                    return;
                }
                Some(Act::Unframed(status)) => {
                    seen.status = status;
                    lock(&state.seen).push(seen);
                    let _ = write_unframed(&mut w, state, status);
                    return;
                }
                Some(Act::Chunks(cut)) => {
                    let reply = handle(state, &req, None);
                    seen.status = reply.status;
                    lock(&state.seen).push(seen);
                    if !matches!(reply.status, 200 | 206) || req.method != "GET" {
                        if write_reply(&mut w, state, &reply).is_err() {
                            return;
                        }
                        continue;
                    }
                    let _ = write_chunks(&mut w, state, &reply, cut);
                    if cut.is_some() {
                        return;
                    }
                    continue;
                }
                Some(Act::CutNoEtag(n)) => {
                    let mut reply = handle(state, &req, None);
                    reply.headers.retain(|(h, _)| h != "ETag");
                    seen.status = reply.status;
                    lock(&state.seen).push(seen);
                    let whole = reply.body.len();
                    reply.body.truncate(n);
                    let _ = write_cut(&mut w, state, &reply, whole);
                    return;
                }
                Some(Act::CutAtGate(n, g)) => {
                    let mut reply = handle(state, &req, None);
                    seen.status = reply.status;
                    lock(&state.seen).push(seen);
                    let whole = reply.body.len();
                    reply.body.truncate(n);
                    let _ = write_cut(&mut w, state, &reply, whole);
                    g.wait(&state.stop);
                    return;
                }
                Some(Act::Ranged(lie, cut)) => {
                    let mut reply = handle(state, &req, None);
                    if reply.status == 206 {
                        lied(state, &req, &mut reply, lie);
                    }
                    seen.status = reply.status;
                    lock(&state.seen).push(seen);
                    if lie == Lie::Chunked {
                        let _ = write_chunks(&mut w, state, &reply, cut);
                        if cut.is_some() {
                            return;
                        }
                        continue;
                    }
                    if let Some(n) = cut {
                        let whole = reply.body.len();
                        reply.body.truncate(n);
                        let _ = write_cut(&mut w, state, &reply, whole);
                        return;
                    }
                    if write_reply(&mut w, state, &reply).is_err() {
                        return;
                    }
                    continue;
                }
                Some(Act::Twice) => {
                    let reply = handle(state, &req, None);
                    seen.status = reply.status;
                    lock(&state.seen).push(seen);
                    let mut bytes = reply_bytes(state, &reply);
                    bytes.extend_from_slice(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nstray");
                    if w.write_all(&bytes).and_then(|_| w.flush()).is_err() {
                        return;
                    }
                    continue;
                }
                Some(Act::NoContentWithBody) => {
                    let reply = handle(state, &req, None);
                    seen.status = reply.status;
                    lock(&state.seen).push(seen);
                    let page = format!(
                        "HTTP/1.1 {} Answer\r\nDate: {}\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nstray\r\n0\r\n\r\n",
                        reply.status,
                        imf_date(now(state))
                    );
                    if w.write_all(page.as_bytes())
                        .and_then(|_| w.flush())
                        .is_err()
                    {
                        return;
                    }
                    continue;
                }
                Some(act) => handle(state, &req, Some(act)),
            },
        };
        let mut reply = reply;
        // A HEAD's answer has no body, whatever it says.
        reply.bodiless |= req.method == "HEAD";
        seen.status = reply.status;
        lock(&state.seen).push(seen);
        if write_reply(&mut w, state, &reply).is_err() {
            return;
        }
    }
}

/// A proxy's error page: `status`, `Connection: close` and a body that
/// ends where the connection does.
fn write_unframed(w: &mut TcpStream, state: &State, status: u16) -> io::Result<()> {
    let page = format!(
        "HTTP/1.1 {status} Proxy\r\nDate: {}\r\nConnection: close\r\nContent-Type: text/html\r\n\r\n<html><body><h1>{status}</h1>No server is available to handle this request.</body></html>\n",
        imf_date(now(state))
    );
    w.write_all(page.as_bytes())?;
    w.flush()
}

/// `reply`'s head, saying its body is `whole` bytes, and the bytes of the
/// body it holds.
fn write_cut(w: &mut TcpStream, state: &State, reply: &Reply, whole: usize) -> io::Result<()> {
    let mut head = format!(
        "HTTP/1.1 {} Cut\r\nDate: {}\r\n",
        reply.status,
        imf_date(now(state))
    );
    for (n, v) in &reply.headers {
        head.push_str(&format!("{n}: {v}\r\n"));
    }
    head.push_str(&format!("Content-Length: {whole}\r\n\r\n"));
    w.write_all(head.as_bytes())?;
    w.write_all(&reply.body)?;
    w.flush()
}

/// `reply`'s head saying chunks and its body in chunks of 4 KiB; where
/// `cut` is given, the connection to be closed after that many bytes of
/// the body -- at its length, after the zero-size chunk's line, before the
/// empty line ending it.
fn write_chunks(
    w: &mut TcpStream,
    state: &State,
    reply: &Reply,
    cut: Option<usize>,
) -> io::Result<()> {
    let mut out = format!(
        "HTTP/1.1 {} Chunks\r\nDate: {}\r\n",
        reply.status,
        imf_date(now(state))
    )
    .into_bytes();
    for (n, v) in &reply.headers {
        out.extend_from_slice(format!("{n}: {v}\r\n").as_bytes());
    }
    out.extend_from_slice(b"Transfer-Encoding: chunked\r\n\r\n");
    let body = &reply.body;
    let end = cut.map_or(body.len(), |n| n.min(body.len()));
    let mut at = 0;
    while at < body.len() {
        let size = (4 << 10).min(body.len() - at);
        out.extend_from_slice(format!("{size:x}\r\n").as_bytes());
        let take = size.min(end - at);
        out.extend_from_slice(&body[at..at + take]);
        if take < size {
            // Cut inside this chunk.
            w.write_all(&out)?;
            return w.flush();
        }
        out.extend_from_slice(b"\r\n");
        at += size;
    }
    out.extend_from_slice(b"0\r\n");
    if cut.is_none() {
        out.extend_from_slice(b"\r\n");
    }
    w.write_all(&out)?;
    w.flush()
}

/// A resumed GET's `206` made to say `lie`.
fn lied(state: &State, r: &Request, reply: &mut Reply, lie: Lie) {
    let range = reply
        .headers
        .iter()
        .find(|(h, _)| h == "Content-Range")
        .and_then(|(_, v)| {
            let (span, len) = v.strip_prefix("bytes ")?.split_once('/')?;
            let (a, b) = span.split_once('-')?;
            Some((
                a.parse::<u64>().ok()?,
                b.parse::<u64>().ok()?,
                len.to_string(),
            ))
        });
    let Some((first, last, len)) = range else {
        return;
    };
    let set_range = |reply: &mut Reply, v: String| {
        reply.headers.retain(|(h, _)| h != "Content-Range");
        reply.headers.push(("Content-Range".into(), v));
    };
    match lie {
        Lie::Short => {
            reply.body.pop();
            set_range(reply, format!("bytes {first}-{}/{len}", last - 1));
        }
        Lie::Length => {
            reply.body.pop();
        }
        Lie::Start => {
            reply.body.remove(0);
            set_range(reply, format!("bytes {}-{last}/{len}", first + 1));
        }
        Lie::Etag => {
            reply.headers.retain(|(h, _)| h != "ETag");
            reply.headers.push(("ETag".into(), "\"another\"".into()));
        }
        Lie::Whole => {
            let store = lock(&state.store);
            if let Some(o) = store.objects.get(&(r.bucket.clone(), r.key.clone())) {
                reply.status = 200;
                reply.body = o.body.clone();
                reply.headers.retain(|(h, _)| h != "Content-Range");
            }
        }
        Lie::Total => {
            let more = 10_000u64;
            let len = len.parse::<u64>().unwrap_or(0);
            reply.body.resize(reply.body.len() + more as usize, 0);
            set_range(
                reply,
                format!("bytes {first}-{}/{}", last + more, len + more),
            );
        }
        Lie::Chunked => {
            reply.body.pop();
        }
        Lie::Unsatisfiable(n) => {
            reply.status = 416;
            reply.body.clear();
            set_range(reply, format!("bytes */{n}"));
        }
        Lie::Status(s) => reply.status = s,
    }
}

/// A chunked answer that never ends: chunk after chunk until the client
/// goes or the stand-in stops.
fn endless(w: &mut TcpStream, state: &State) -> io::Result<()> {
    let head = format!(
        "HTTP/1.1 200 OK\r\nDate: {}\r\nContent-Type: application/xml\r\nTransfer-Encoding: chunked\r\n\r\n",
        imf_date(now(state))
    );
    w.write_all(head.as_bytes())?;
    let chunk = format!("{:x}\r\n{}\r\n", 16 << 10, " ".repeat(16 << 10));
    let first = "<ListBucketResult><IsTruncated>false</IsTruncated>";
    w.write_all(format!("{:x}\r\n{first}\r\n", first.len()).as_bytes())?;
    while !state.stop.load(Ordering::SeqCst) {
        w.write_all(chunk.as_bytes())?;
    }
    Ok(())
}

fn meta_of(r: &Request) -> Vec<(String, String)> {
    r.headers
        .iter()
        .filter_map(|(n, v)| {
            let name = n.strip_prefix("x-amz-meta-")?;
            Some((
                name.to_string(),
                String::from_utf8_lossy(v).trim().to_string(),
            ))
        })
        .collect()
}

fn object_headers(mut reply: Reply, o: &Obj) -> Reply {
    reply = reply
        .with("ETag", o.etag.clone())
        .with("Last-Modified", "Sun, 13 Dec 2026 00:00:00 GMT");
    for (n, v) in &o.meta {
        reply = reply.with(&format!("x-amz-meta-{n}"), v.clone());
    }
    reply
}

/// What a verified request is answered, `act` the fault it met where that
/// is one the answer itself carries.
fn handle(state: &State, r: &Request, act: Option<Act>) -> Reply {
    if !state.buckets.contains(&r.bucket) {
        return error(404, "NoSuchBucket", "The specified bucket does not exist");
    }
    let has = |n: &str| r.query.iter().any(|(q, _)| q == n);
    match (r.method.as_str(), r.key.is_empty()) {
        ("GET", true) if has("uploads") => list_uploads(state, r, act),
        ("GET", true) if r.param("list-type") == Some("2") => list_objects(state, r, act),
        ("GET", false) | ("HEAD", false) => get_object(state, r),
        ("PUT", false) if has("uploadId") => upload_part(state, r),
        ("PUT", false) => put_object(state, r),
        ("POST", false) if has("uploads") => create_upload(state, r),
        ("POST", false) if has("uploadId") => complete_upload(state, r, act),
        ("DELETE", false) if has("uploadId") => {
            let id = r.param("uploadId").unwrap_or_default();
            match lock(&state.store).uploads.remove(id) {
                Some(_) => Reply::new(204),
                None => error(404, "NoSuchUpload", "The specified upload does not exist."),
            }
        }
        ("DELETE", false) => {
            lock(&state.store)
                .objects
                .remove(&(r.bucket.clone(), r.key.clone()));
            Reply::new(204)
        }
        _ => error(
            501,
            "NotImplemented",
            "A header or a call this stand-in does not implement",
        ),
    }
}

fn get_object(state: &State, r: &Request) -> Reply {
    let store = lock(&state.store);
    let Some(o) = store.objects.get(&(r.bucket.clone(), r.key.clone())) else {
        let mut e = error(404, "NoSuchKey", "The specified key does not exist.");
        e.bodiless = r.method == "HEAD";
        return e;
    };
    if let Some(want) = r.text("if-match") {
        if want != o.etag && want != "*" {
            return error(
                412,
                "PreconditionFailed",
                "At least one of the pre-conditions you specified did not hold",
            );
        }
    }
    let len = o.body.len() as u64;
    let range = r.text("range").and_then(|v| {
        let (a, b) = v.strip_prefix("bytes=")?.split_once('-')?;
        let first: u64 = a.parse().ok()?;
        let last: u64 = if b.is_empty() {
            len.saturating_sub(1)
        } else {
            b.parse::<u64>().ok()?.min(len.saturating_sub(1))
        };
        Some((first, last))
    });
    let mut reply = match range {
        Some((first, _)) if first >= len => {
            return error(
                416,
                "InvalidRange",
                "The requested range is not satisfiable",
            )
            .with("Content-Range", format!("bytes */{len}"))
        }
        Some((first, last)) => {
            let mut rep =
                Reply::new(206).with("Content-Range", format!("bytes {first}-{last}/{len}"));
            rep.body = o.body[first as usize..=last as usize].to_vec();
            rep
        }
        None => {
            let mut rep = Reply::new(200);
            rep.body = o.body.clone();
            rep
        }
    };
    reply.bodiless = r.method == "HEAD";
    object_headers(reply, o)
}

fn put_object(state: &State, r: &Request) -> Reply {
    let mut store = lock(&state.store);
    let at = (r.bucket.clone(), r.key.clone());
    let there = store.objects.get(&at);
    if r.text("if-none-match").as_deref() == Some("*")
        && there.is_some()
        && !state.ignore_if_none_match.load(Ordering::SeqCst)
    {
        return error(
            412,
            "PreconditionFailed",
            "At least one of the pre-conditions you specified did not hold",
        );
    }
    if let Some(want) = r.text("if-match") {
        match there {
            None if !state.if_match_missing_succeeds.load(Ordering::SeqCst) => {
                return error(404, "NoSuchKey", "The specified key does not exist.")
            }
            Some(o) if o.etag != want => {
                return error(
                    412,
                    "PreconditionFailed",
                    "At least one of the pre-conditions you specified did not hold",
                )
            }
            _ => {}
        }
    }
    let etag = etag_of(&r.body);
    store.objects.insert(
        at,
        Obj {
            body: r.body.clone(),
            etag: etag.clone(),
            meta: meta_of(r),
        },
    );
    Reply::new(200).with("ETag", etag)
}

fn create_upload(state: &State, r: &Request) -> Reply {
    let n = state.uploads_made.fetch_add(1, Ordering::SeqCst);
    let id = format!("up{n:06}");
    lock(&state.store).uploads.insert(
        id.clone(),
        Upload {
            bucket: r.bucket.clone(),
            key: r.key.clone(),
            meta: meta_of(r),
            parts: BTreeMap::new(),
        },
    );
    let mut k = String::new();
    crate::xml::escape(&mut k, &r.key);
    Reply::new(200).xml(format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<InitiateMultipartUploadResult><Bucket>{}</Bucket><Key>{k}</Key><UploadId>{id}</UploadId></InitiateMultipartUploadResult>",
        r.bucket
    ))
}

fn upload_part(state: &State, r: &Request) -> Reply {
    let id = r.param("uploadId").unwrap_or_default();
    let Some(n) = r
        .param("partNumber")
        .and_then(|n| n.parse::<u32>().ok())
        .filter(|n| (1..=10_000).contains(n))
    else {
        return error(
            400,
            "InvalidArgument",
            "Part number must be an integer between 1 and 10000, inclusive",
        );
    };
    let mut store = lock(&state.store);
    let Some(u) = store
        .uploads
        .get_mut(id)
        .filter(|u| u.bucket == r.bucket && u.key == r.key)
    else {
        return error(404, "NoSuchUpload", "The specified upload does not exist.");
    };
    let etag = etag_of(&r.body);
    u.parts.insert(n, (r.body.clone(), etag.clone()));
    Reply::new(200).with("ETag", etag)
}

/// The smallest part but the last that S3 takes.
const PART_LEAST: usize = 5 << 20;

fn complete_upload(state: &State, r: &Request, act: Option<Act>) -> Reply {
    if let Some(Act::CompleteError(code)) = act {
        return Reply::new(200).xml(format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\n<Error><Code>{code}</Code><Message>We encountered an internal error. Please try again.</Message></Error>"
        ));
    }
    let id = r.param("uploadId").unwrap_or_default().to_string();
    let mut store = lock(&state.store);
    let at = (r.bucket.clone(), r.key.clone());
    let gone = |store: &Store| {
        !store
            .uploads
            .get(&id)
            .is_some_and(|u| u.bucket == r.bucket && u.key == r.key)
    };
    if state.upload_first.load(Ordering::SeqCst) && gone(&store) {
        return error(404, "NoSuchUpload", "The specified upload does not exist.");
    }
    if r.text("if-none-match").as_deref() == Some("*")
        && store.objects.contains_key(&at)
        && !state.ignore_if_none_match.load(Ordering::SeqCst)
    {
        return error(
            412,
            "PreconditionFailed",
            "At least one of the pre-conditions you specified did not hold",
        );
    }
    let Some(u) = store
        .uploads
        .get(&id)
        .filter(|u| u.bucket == r.bucket && u.key == r.key)
    else {
        return error(404, "NoSuchUpload", "The specified upload does not exist.");
    };
    // The parts named, in order, each by its number and ETag.
    let text = String::from_utf8_lossy(&r.body).to_string();
    let mut named = Vec::new();
    let mut rest = text.as_str();
    while let Some(i) = rest.find("<Part>") {
        let Some(j) = rest[i..].find("</Part>") else {
            break;
        };
        let p = &rest[i..i + j];
        let field = |name: &str| -> Option<String> {
            let a = p.find(&format!("<{name}>"))? + name.len() + 2;
            let b = p[a..].find(&format!("</{name}>"))? + a;
            crate::xml::unescape(&p.as_bytes()[a..b]).ok()
        };
        named.push((
            field("PartNumber").and_then(|n| n.parse::<u32>().ok()),
            field("ETag"),
        ));
        rest = &rest[i + j..];
    }
    if named.is_empty() {
        return error(
            400,
            "MalformedXML",
            "The XML you provided was not well-formed",
        );
    }
    let mut body = Vec::new();
    let mut sizes = Vec::new();
    let mut last = 0u32;
    for (n, etag) in &named {
        let (Some(n), Some(etag)) = (n, etag) else {
            return error(
                400,
                "MalformedXML",
                "The XML you provided was not well-formed",
            );
        };
        if *n <= last {
            return error(
                400,
                "InvalidPartOrder",
                "The list of parts was not in ascending order.",
            );
        }
        last = *n;
        match u.parts.get(n) {
            Some((b, e)) if e == etag => {
                sizes.push(b.len());
                body.extend_from_slice(b);
            }
            _ => {
                return error(
                    400,
                    "InvalidPart",
                    "One or more of the specified parts could not be found.",
                )
            }
        }
    }
    let but_last = &sizes[..sizes.len() - 1];
    if but_last.iter().any(|s| *s < PART_LEAST) {
        return error(
            400,
            "EntityTooSmall",
            "Your proposed upload is smaller than the minimum allowed object size.",
        );
    }
    // R2: every part but the last the same size.
    if but_last.windows(2).any(|w| w[0] != w[1])
        || sizes.len() > 1 && sizes[sizes.len() - 1] > sizes[0]
    {
        return error(
            400,
            "InvalidPart",
            "All non-trailing parts must have the same length.",
        );
    }
    let meta = u.meta.clone();
    store.uploads.remove(&id);
    let etag = format!("\"{}-{}\"", &sign::hex(&sha256(&body))[..32], named.len());
    store.objects.insert(
        at,
        Obj {
            body,
            etag: etag.clone(),
            meta,
        },
    );
    let mut k = String::new();
    crate::xml::escape(&mut k, &r.key);
    Reply::new(200).xml(format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<CompleteMultipartUploadResult><Bucket>{}</Bucket><Key>{k}</Key><ETag>{}</ETag></CompleteMultipartUploadResult>",
        r.bucket,
        etag.replace('"', "&quot;")
    ))
}

fn list_objects(state: &State, r: &Request, act: Option<Act>) -> Reply {
    let prefix = r.param("prefix").unwrap_or_default().to_string();
    let most = r
        .param("max-keys")
        .and_then(|m| m.parse::<usize>().ok())
        .unwrap_or(1000)
        .min(*lock(&state.page));
    let after = match r.param("continuation-token") {
        Some(t) => {
            match percent_decode(&t.replace("t-", "%")).and_then(|b| String::from_utf8(b).ok()) {
                Some(k) => k,
                None => {
                    return error(
                        400,
                        "InvalidArgument",
                        "The continuation token provided is incorrect",
                    )
                }
            }
        }
        None => r.param("start-after").unwrap_or_default().to_string(),
    };
    let order = match state.bytes_order.load(Ordering::SeqCst) {
        true => Order::Bytes,
        false => Order::R2,
    };
    let store = lock(&state.store);
    let mut keys: Vec<(String, u64, String)> = store
        .objects
        .range((r.bucket.clone(), prefix.clone())..)
        .take_while(|((b, k), _)| *b == r.bucket && k.starts_with(&prefix))
        .map(|((_, k), o)| (k.clone(), o.body.len() as u64, o.etag.clone()))
        .collect();
    keys.sort_by(|a, b| order.cmp(&a.0, &b.0));
    keys.retain(|(k, _, _)| after.is_empty() || order.cmp(k, &after).is_gt());
    keys.truncate(most + 1);
    let more = keys.len() > most;
    keys.truncate(most);
    let mut next = keys
        .last()
        .filter(|_| more)
        .map(|(k, _, _)| k.bytes().map(|b| format!("t-{b:02X}")).collect::<String>());
    match act {
        Some(Act::Listing(Hostile::OutOfOrder)) if keys.len() >= 2 => keys.swap(0, 1),
        Some(Act::Listing(Hostile::Outside)) => {
            keys.push(("zzz-outside/key".into(), 1, "\"e\"".into()))
        }
        Some(Act::Listing(Hostile::Huge)) if !keys.is_empty() => keys[0].1 = 1 << 60,
        Some(Act::Listing(Hostile::SamePage)) => {
            next = r.param("continuation-token").map(str::to_string).or(next)
        }
        Some(Act::Listing(Hostile::Empty)) => {
            keys.clear();
            // `a` and `b`, as the stand-in writes a token.
            next = Some(match r.param("continuation-token") {
                Some("t-61") => "t-62".into(),
                _ => "t-61".into(),
            });
        }
        Some(Act::Listing(Hostile::Markers)) => {
            keys.clear();
            let k = marker_after(&after);
            next = Some(k.bytes().map(|b| format!("t-{b:02X}")).collect());
        }
        _ => {}
    }
    let mut x = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<ListBucketResult xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\"><Name>{}</Name><Prefix>",
        r.bucket
    );
    crate::xml::escape(&mut x, &prefix);
    x.push_str(&format!(
        "</Prefix><KeyCount>{}</KeyCount><MaxKeys>{most}</MaxKeys><IsTruncated>{}</IsTruncated>",
        keys.len(),
        next.is_some()
    ));
    if let Some(t) = &next {
        x.push_str(&format!(
            "<NextContinuationToken>{t}</NextContinuationToken>"
        ));
    }
    for (k, size, etag) in &keys {
        x.push_str("<Contents><Key>");
        crate::xml::escape(&mut x, k);
        x.push_str(&format!(
            "</Key><LastModified>2026-12-13T00:00:00.000Z</LastModified><ETag>{}</ETag><Size>{size}</Size><StorageClass>STANDARD</StorageClass></Contents>",
            etag.replace('"', "&quot;")
        ));
    }
    x.push_str("</ListBucketResult>");
    Reply::new(200).xml(x)
}

fn list_uploads(state: &State, r: &Request, act: Option<Act>) -> Reply {
    let prefix = r.param("prefix").unwrap_or_default().to_string();
    let most = r
        .param("max-uploads")
        .and_then(|m| m.parse::<usize>().ok())
        .unwrap_or(1000)
        .min(*lock(&state.page));
    let after = (
        r.param("key-marker").unwrap_or_default().to_string(),
        r.param("upload-id-marker").unwrap_or_default().to_string(),
    );
    let store = lock(&state.store);
    let mut ups: Vec<(String, String)> = store
        .uploads
        .iter()
        .filter(|(_, u)| u.bucket == r.bucket && u.key.starts_with(&prefix))
        .map(|(id, u)| (u.key.clone(), id.clone()))
        .collect();
    ups.sort();
    let mut ups: Vec<(String, String)> = ups
        .into_iter()
        .filter(|u| after.0.is_empty() || *u > after)
        .collect();
    let mut more = ups.len() > most;
    ups.truncate(most);
    if matches!(act, Some(Act::Listing(Hostile::Empty))) {
        let marker = match r.param("key-marker") {
            Some("a") => "b",
            _ => "a",
        };
        ups = vec![(marker.into(), "1".into())];
        more = true;
    }
    if matches!(act, Some(Act::Listing(Hostile::Markers))) {
        ups = vec![(marker_after(&after.0), "1".into())];
        more = true;
    }
    let mut x = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<ListMultipartUploadsResult xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\"><Bucket>{}</Bucket><IsTruncated>{more}</IsTruncated>",
        r.bucket
    );
    if let Some((k, id)) = ups.last().filter(|_| more) {
        x.push_str("<NextKeyMarker>");
        crate::xml::escape(&mut x, k);
        x.push_str(&format!(
            "</NextKeyMarker><NextUploadIdMarker>{id}</NextUploadIdMarker>"
        ));
    }
    if matches!(act, Some(Act::Listing(Hostile::Empty | Hostile::Markers))) {
        ups.clear();
    }
    for (k, id) in &ups {
        x.push_str("<Upload><Key>");
        crate::xml::escape(&mut x, k);
        x.push_str(&format!("</Key><UploadId>{id}</UploadId><Initiated>2026-12-13T00:00:00.000Z</Initiated></Upload>"));
    }
    x.push_str("</ListMultipartUploadsResult>");
    Reply::new(200).xml(x)
}

/// What a test's in-process stand-in takes by default: one key pair, the
/// suite's public example's access key with a secret of its own.
pub fn test_key(token: Option<&str>) -> Key {
    Key {
        access: "AKIDSTANDIN".into(),
        secret: Secret::from("stand-in-secret-key"),
        token: token.map(Secret::from),
    }
}

/// Map of the stand-in's buckets' keys, for a test reading many at once.
pub fn objects(s: &StandIn, bucket: &str) -> HashMap<String, Vec<u8>> {
    s.keys(bucket)
        .into_iter()
        .filter_map(|k| Some((k.clone(), s.object(bucket, &k)?)))
        .collect()
}
