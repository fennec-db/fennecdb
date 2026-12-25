//! # fennec-bucket
//!
//! An S3-compatible bucket as an archive uses one: objects created once
//! with `If-None-Match: *` and never overwritten, read back whole, listed
//! in key order and deleted -- [`fennec_http::objects::Objects`] over AWS
//! S3, Cloudflare R2, MinIO, SeaweedFS and the rest
//! (docs/design/crates.md#the-bucket-client).
//!
//! - **Addresses.** `s3://<bucket>[/<prefix>]`, every key of the archive
//!   under `<prefix>/`. A named endpoint (`--s3-endpoint`, else
//!   `AWS_ENDPOINT_URL_S3`, else `AWS_ENDPOINT_URL`) is addressed
//!   path-style, `<endpoint>/<bucket>/<key>`, and dialed as written: HTTPS
//!   where it says `https://`, plain HTTP only where it says `http://`,
//!   said once in the log when the host is not this machine, and never
//!   with a session token, which travels in a header. Without one, AWS
//!   itself, virtual-host, always HTTPS, in `AWS_REGION`'s region.
//! - **Credentials** from `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY` and
//!   `AWS_SESSION_TOKEN` -- no flag, which `ps` shows -- or, where no key
//!   pair is set, from the container's endpoint ECS and Fargate name
//!   ([`container`]), asked again five minutes before what it gave
//!   expires; the secret and the token in `crypto::Secret`, which prints
//!   `Secret(..)` and wipes itself; the head a token is written into is
//!   wiped once sent. An error is the store's `<Code>` and `<Message>`, cut
//!   and quoted, nothing else of its body, the secret and the token taken
//!   out of it first -- the pair its call signed with, and those held
//!   ([`scrubbed`]).
//! - **Every request bounded in time** ([`wire`]), over connections kept
//!   alive, and **sent again only where it cannot have run or may run
//!   twice** -- which every call here can: a read, a delete, a part, a
//!   create-only PUT whose `412` is then read by its sum, a completed
//!   upload read by its label -- after a failure of the store's (a `5xx`, a
//!   reset, a timeout) with full jitter from [`BACKOFF`], doubling to
//!   [`BACKOFF_MOST`], `Retry-After` honoured up to that longest backoff
//!   -- a longer ask would spend the patience at once -- on a new
//!   connection, until [`PATIENCE`] is spent, a read's try that moved it
//!   on starting the patience again. A `403`, a missing bucket and a
//!   redirect are answers, never tried again; a redirect is never
//!   followed.
//! - **A wrong clock** is corrected from the store's `Date` once it answers
//!   `RequestTimeTooSkewed`, said once in the log.

#![forbid(unsafe_code)]

pub mod answer;
pub mod container;
pub mod sign;
#[cfg(feature = "stand-in")]
pub mod stand_in;
pub mod wire;
pub mod xml;

use fennec_http::crypto::{self, Secret, Sha256};
use fennec_http::dial;
use fennec_http::objects::{Created, Objects};
use std::fmt;
use std::io::{self, Write};
use std::num::NonZeroU16;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use wire::{Answer, Conn, Want, SMALL};

/// An object past this many bytes is put in parts.
pub const PART_MIN: u64 = 16 << 20;
/// The most an object may be: S3's own limit.
pub const OBJECT_MOST: u64 = 5 << 40;
/// The first backoff's bound, as AWS advises for a throttled request.
pub const BACKOFF: Duration = Duration::from_secs(2);
/// The longest backoff.
pub const BACKOFF_MOST: Duration = Duration::from_secs(30);
/// How long a request is tried again before its failure is handed back.
pub const PATIENCE: Duration = Duration::from_secs(120);
/// The most keys a listing walks: a bucket answering with more is refused.
pub const LISTED_MOST: u64 = 4 << 20;
/// The most pages a listing walks that hold no key and say it goes on, as
/// many as the keys it walks. Every key a page holds must come after the
/// one before, so pages that hold keys end within [`LISTED_MOST`]; a page
/// holds none where the store's own entries there are no keys -- a
/// versioned bucket's delete markers, which an archive's prune leaves in a
/// run at the head of its segments that grows with every prune, and which
/// S3 walks past some number of a page that it does not document -- so an
/// honest store's run is bounded by nothing but its markers, each page
/// moving past one at least. A thousand in a row refused such a run; a
/// store that names one page it read again is refused at once instead
/// ([`Pages`]), and only one naming a new page for ever meets this bound.
pub const EMPTY_PAGES_MOST: u32 = 4 << 20;
/// The most connections kept alive between requests.
const IDLE_MOST: usize = 32;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn other(what: String) -> io::Error {
    io::Error::other(what)
}

/// What an archive in a bucket is named by: `s3://<bucket>[/<prefix>]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Address {
    pub bucket: String,
    /// Empty, or what every key of the archive is under, with no `/` at
    /// either end.
    pub prefix: String,
}

impl Address {
    /// `s3://<bucket>[/<prefix>]`: a bucket named as S3 names one (3 to 63
    /// of `a-z`, `0-9`, `.` and `-`), a prefix of no empty part, its `/` at
    /// the end taken off.
    pub fn parse(url: &str) -> Result<Address, String> {
        let Some(rest) = url.strip_prefix("s3://") else {
            return Err(format!("`{url}` is no s3:// address"));
        };
        let (bucket, raw) = rest.split_once('/').unwrap_or((rest, ""));
        let prefix = raw.strip_suffix('/').unwrap_or(raw);
        let named = (3..=63).contains(&bucket.len())
            && bucket
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-');
        if !named {
            return Err(format!(
                "`{url}`: a bucket is named by 3 to 63 lowercase letters, digits, dots and hyphens"
            ));
        }
        if raw.starts_with('/')
            || !prefix.is_empty() && (prefix.split('/').any(str::is_empty) || prefix.len() > 512)
        {
            return Err(format!(
                "`{url}`: a prefix of no empty part, 512 bytes at the most"
            ));
        }
        if prefix.bytes().any(|b| b.is_ascii_control()) {
            return Err(format!("`{url}`: a prefix of no control characters"));
        }
        Ok(Address {
            bucket: bucket.to_string(),
            prefix: prefix.to_string(),
        })
    }

    /// `s3://bucket/prefix`, as it was named.
    pub fn url(&self) -> String {
        match self.prefix.is_empty() {
            true => format!("s3://{}", self.bucket),
            false => format!("s3://{}/{}", self.bucket, self.prefix),
        }
    }

    /// What every key of the archive begins with: `prefix/`, or nothing.
    fn root(&self) -> String {
        match self.prefix.is_empty() {
            true => String::new(),
            false => format!("{}/", self.prefix),
        }
    }
}

/// A key pair, and a session's token where the pair is a session's. The
/// secret and the token are `Secret`s: never shown (`Debug` writes
/// `Secret(..)`), wiped as they drop.
pub struct Credentials {
    access: String,
    secret: Secret,
    token: Option<Secret>,
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Credentials(..)")
    }
}

impl Credentials {
    /// A key pair and its session token, an empty token none. An access
    /// key is printable ASCII with no space, `,` or `/`, as AWS's are and
    /// as a header's `Credential=` must hold it.
    pub fn new(access: &str, secret: Secret, token: Option<Secret>) -> Result<Credentials, String> {
        let fit = |b: u8| b.is_ascii_graphic() && b != b',' && b != b'/';
        if access.is_empty() || access.len() > 128 || !access.bytes().all(fit) {
            return Err("AWS_ACCESS_KEY_ID is no access key (printable, no `,` or `/`)".into());
        }
        if secret.is_empty() {
            return Err("AWS_SECRET_ACCESS_KEY is empty".into());
        }
        let token = token.filter(|t| !t.is_empty());
        if token
            .as_ref()
            .is_some_and(|t| t.bytes().any(|b| !b.is_ascii_graphic()))
        {
            return Err("AWS_SESSION_TOKEN holds a character no header may".into());
        }
        Ok(Credentials {
            access: access.to_string(),
            secret,
            token,
        })
    }

    /// The key pair and token the environment names, `var` reading it (in a
    /// binary what `fennec_abi::given::reading` hands it, which refuses a
    /// variable that is not text): `AWS_ACCESS_KEY_ID`,
    /// `AWS_SECRET_ACCESS_KEY` and `AWS_SESSION_TOKEN`, a variable set and
    /// empty taken as unset.
    pub fn from_env(var: &dyn Fn(&str) -> Option<String>) -> Result<Credentials, String> {
        let set = |n: &str| var(n).filter(|v| !v.is_empty());
        let (Some(access), Some(secret)) = (set("AWS_ACCESS_KEY_ID"), set("AWS_SECRET_ACCESS_KEY"))
        else {
            return Err(
                "set AWS_ACCESS_KEY_ID and AWS_SECRET_ACCESS_KEY to the bucket's key pair".into(),
            );
        };
        Credentials::new(
            &access,
            Secret::from(secret),
            set("AWS_SESSION_TOKEN").map(Secret::from),
        )
    }
}

/// Where a bucket's credentials come from: a key pair, or the container's
/// endpoint ([`container`]).
#[derive(Debug)]
pub enum Source {
    Fixed(Credentials),
    Container(container::Endpoint),
}

impl Source {
    /// What the environment names, `var` reading it: the key pair where
    /// either half of one is set, else the container's endpoint where one
    /// is named, else the key pair's refusal.
    pub fn from_env(var: &dyn Fn(&str) -> Option<String>) -> Result<Source, String> {
        let set = |n: &str| var(n).filter(|v| !v.is_empty());
        if set("AWS_ACCESS_KEY_ID").is_none() && set("AWS_SECRET_ACCESS_KEY").is_none() {
            if let Some(e) = container::Endpoint::from_env(var)? {
                return Ok(Source::Container(e));
            }
        }
        Credentials::from_env(var).map(Source::Fixed)
    }

    /// Whether a request may carry a session token: a container's always
    /// does.
    fn tokened(&self) -> bool {
        match self {
            Source::Fixed(c) => c.token.is_some(),
            Source::Container(_) => true,
        }
    }
}

/// The credentials a bucket signs with now, and how many times they were
/// fetched: the day's signing key is made again when either changes.
struct Keys {
    from: Option<container::Endpoint>,
    held: Mutex<Held>,
}

struct Held {
    now: Option<Arc<Credentials>>,
    /// The pair a refresh replaced: a call signed with it may still be
    /// answered after the refresh, and its error is scrubbed of both.
    before: Option<Arc<Credentials>>,
    epoch: u64,
    expires: i64,
    /// No fetch before this, after one failed.
    next: i64,
    /// Why the last fetch failed.
    failed: Option<String>,
}

/// Whether credentials are fetched at `now`: none are held, or they
/// expire within [`container::EARLY`] -- and none failed since `next`.
fn due(held: bool, expires: i64, next: i64, now: i64) -> bool {
    (!held || now >= expires.saturating_sub(container::EARLY)) && now >= next
}

impl Keys {
    fn new(source: Source) -> Keys {
        let (now, from) = match source {
            Source::Fixed(c) => (Some(Arc::new(c)), None),
            Source::Container(e) => (None, Some(e)),
        };
        Keys {
            from,
            held: Mutex::new(Held {
                now,
                before: None,
                epoch: 0,
                expires: i64::MAX,
                next: 0,
                failed: None,
            }),
        }
    }

    /// The pairs held now, fetching none: the one calls sign with and the
    /// one a refresh replaced, what an error's body is scrubbed of.
    fn held(&self) -> [Option<Arc<Credentials>>; 2] {
        let h = lock(&self.held);
        [h.now.clone(), h.before.clone()]
    }

    /// The credentials to sign with now: a fetch's, made again once due,
    /// within its one bound; those held go on while it fails and they have
    /// not expired. A fetch is made by one request while the others wait.
    fn current(&self, say: &dyn Fn(&str)) -> io::Result<(Arc<Credentials>, u64)> {
        let mut h = lock(&self.held);
        let mut now = now_secs();
        if let Some(from) = &self.from {
            if due(h.now.is_some(), h.expires, h.next, now) {
                let fetched = from.fetch();
                // Judged by the time the answer came: read before the
                // fetch, which takes up to its bound, a pair that expired
                // while it was asked for was taken and signed with (an
                // outside review, 20 December 2026). An answer that expired
                // already failed: asked again no sooner than a failure is.
                now = now_secs();
                let fetched = fetched.and_then(|f| match f.expires > now {
                    true => Ok(f),
                    false => Err(io::Error::other(format!(
                        "{}: it answered a pair that expired {} s ago",
                        from.named(),
                        now.saturating_sub(f.expires)
                    ))),
                });
                match fetched {
                    Ok(f) => {
                        h.before = h.now.replace(Arc::new(f.creds));
                        h.expires = f.expires;
                        h.epoch = h.epoch.wrapping_add(1);
                        h.failed = None;
                    }
                    Err(e) => {
                        h.next = now.saturating_add(container::AGAIN);
                        if h.now.is_some() && now < h.expires {
                            say(&format!(
                                "{e}: signing with those it gave before, which expire in {} s",
                                h.expires.saturating_sub(now)
                            ));
                        }
                        h.failed = Some(e.to_string());
                    }
                }
            }
            if now >= h.expires || h.now.is_none() {
                let why = h.failed.as_deref().unwrap_or("they expired");
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("no credentials to sign with: {why}"),
                ));
            }
        }
        match &h.now {
            Some(c) => Ok((Arc::clone(c), h.epoch)),
            None => Err(io::Error::other("no credentials to sign with")),
        }
    }
}

/// Where a bucket is reached, and how it is addressed.
#[derive(Clone, Debug)]
struct Endpoint {
    /// What is dialed: `host:port`, or `https://host:port`.
    dial: String,
    /// The `Host` a request names, its port left out where it is the
    /// scheme's own.
    host: String,
    /// `<endpoint>/<bucket>/<key>`, where virtual-host is
    /// `<bucket>.<endpoint>/<key>`.
    path_style: bool,
    tls: bool,
    /// This machine: plain HTTP to it is no one else's to read. Taken by
    /// the name `localhost` as by a loopback address, as the SDKs take it,
    /// and then dialed only at the loopback addresses the name's lookup
    /// gives (`wire::connect_within`).
    loopback: bool,
}

impl Endpoint {
    /// A named endpoint, `http://` or `https://`, path-style.
    fn named(url: &str) -> Result<Endpoint, String> {
        let (addr, path) = dial::split_url(url)?;
        if !path.is_empty() {
            return Err(format!(
                "`{url}`: an endpoint is a scheme, a host and a port, with no path"
            ));
        }
        let (tls, authority) = dial::tls_of(&addr);
        let host = match (tls, authority) {
            (true, a) => a.strip_suffix(":443").unwrap_or(a),
            (false, a) => a.strip_suffix(":80").unwrap_or(a),
        };
        let name = match authority.rsplit_once(':') {
            Some((h, _)) => h.trim_start_matches('[').trim_end_matches(']'),
            None => authority,
        };
        let loopback = name.eq_ignore_ascii_case("localhost")
            || name
                .parse::<std::net::IpAddr>()
                .is_ok_and(|a| a.is_loopback());
        Ok(Endpoint {
            dial: addr.clone(),
            host: host.to_string(),
            path_style: true,
            tls,
            loopback,
        })
    }

    /// AWS's own endpoint for a bucket in `region`: virtual-host, HTTPS.
    fn aws(bucket: &str, region: &str) -> Result<Endpoint, String> {
        if bucket.contains('.') {
            return Err(format!(
                "s3://{bucket}: a bucket named with a dot is no host AWS's certificate names; reach it \
                 path-style with --s3-endpoint https://s3.{region}.amazonaws.com"
            ));
        }
        let host = format!("{bucket}.s3.{region}.amazonaws.com");
        let (addr, _) = dial::split_url(&format!("https://{host}"))?;
        Ok(Endpoint {
            dial: addr,
            host,
            path_style: false,
            tls: true,
            loopback: false,
        })
    }
}

/// A precondition a write is made under.
#[derive(Clone, Copy)]
enum Cond<'a> {
    None,
    /// `If-None-Match: *`: only where the key is not there.
    Absent,
    /// `If-Match: <etag>`: only while the key holds what it held.
    Matches(&'a str),
}

/// What a call is, for the rule that sends it again and the words that
/// name it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Read,
    Put,
    Part,
    Begin,
    Complete,
    Abort,
    Delete,
    List,
}

/// One request, as each try of it is signed and sent.
struct Call<'a> {
    kind: Kind,
    method: &'static str,
    /// The whole key, the archive's prefix included; `None` for the bucket.
    key: Option<&'a str>,
    query: &'a [(&'a str, &'a str)],
    cond: Cond<'a>,
    /// `Range: bytes=<from>-`.
    from: Option<u64>,
    /// `x-amz-meta-fennec-sum`.
    sum: Option<&'a [u8; 64]>,
    /// `x-amz-meta-fennec-upload`: the label an upload is begun with.
    upload: Option<&'a str>,
    body: &'a [u8],
    /// The body's SHA-256 in hex: `x-amz-content-sha256`.
    payload: [u8; 64],
    /// Bytes the store works on beyond those sent, which the request's time
    /// bound counts.
    weight: u64,
}

impl<'a> Call<'a> {
    fn new(kind: Kind, method: &'static str, key: Option<&'a str>) -> Call<'a> {
        Call {
            kind,
            method,
            key,
            query: &[],
            cond: Cond::None,
            from: None,
            sum: None,
            upload: None,
            body: &[],
            payload: sign::payload_hash(&[]),
            weight: 0,
        }
    }
}

/// How an answer is taken.
enum Judged {
    /// The call's to read.
    Done,
    /// Sent again at once: the clock corrected.
    Now(io::Error),
    /// Sent again after a backoff: the store's failure.
    Later(io::Error),
}

/// A bucket of an S3-compatible store, as an archive uses it.
pub struct Bucket {
    /// `s3://bucket/prefix`, which every message begins with.
    name: String,
    bucket: String,
    /// What every key of the archive begins with.
    root: String,
    end: Endpoint,
    region: String,
    keys: Keys,
    /// The day's signing key, made again when the day or the credentials
    /// change.
    key: Mutex<Option<([u8; 8], u64, crypto::HmacKey)>>,
    idle: Mutex<Vec<Conn>>,
    /// Seconds added to this machine's clock to sign: the store's, once a
    /// request was refused as skewed.
    offset: AtomicI64,
    /// The store's clock less this machine's, as its last `Date` showed it.
    seen: Mutex<Option<i64>>,
    said_skew: AtomicBool,
    said_plain: AtomicBool,
    backoff: (Duration, Duration),
    patience: Duration,
    /// A request's bound before the bytes it moves.
    bound: Duration,
    /// The pages of nothing a listing walks: [`EMPTY_PAGES_MOST`] unless
    /// told.
    empty_most: u32,
    /// The keys or uploads a listing asks for a page, where told.
    page: Option<NonZeroU16>,
    log: Arc<dyn Fn(&str) + Send + Sync>,
}

impl fmt::Debug for Bucket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Bucket")
            .field("name", &self.name)
            .field("endpoint", &self.end.dial)
            .field("region", &self.region)
            .finish_non_exhaustive()
    }
}

/// The seconds after 1970 this machine's clock reads.
fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

impl Bucket {
    /// The bucket `url` names (`s3://bucket/prefix`), at `endpoint`
    /// (`--s3-endpoint`) or, given none or an empty one, the one the
    /// environment names, else AWS's own, with the environment's credentials
    /// and region; `var` reads the environment ([`Credentials::from_env`]).
    pub fn open(
        url: &str,
        endpoint: Option<&str>,
        var: &dyn Fn(&str) -> Option<String>,
    ) -> Result<Bucket, String> {
        let address = Address::parse(url)?;
        let source = Source::from_env(var)?;
        let set = |n: &str| var(n).filter(|v| !v.is_empty());
        let named = endpoint
            .filter(|e| !e.is_empty())
            .map(str::to_string)
            .or_else(|| set("AWS_ENDPOINT_URL_S3"))
            .or_else(|| set("AWS_ENDPOINT_URL"));
        let region = set("AWS_REGION").or_else(|| set("AWS_DEFAULT_REGION"));
        Bucket::from_source(&address, named.as_deref(), region.as_deref(), source)
    }

    /// The bucket `address` names, at `endpoint` -- AWS's own when `None` --
    /// in `region` (for a named endpoint `us-east-1` when `None`, which R2
    /// reads as `auto`).
    pub fn with(
        address: &Address,
        endpoint: Option<&str>,
        region: Option<&str>,
        creds: Credentials,
    ) -> Result<Bucket, String> {
        Bucket::from_source(address, endpoint, region, Source::Fixed(creds))
    }

    /// [`Self::with`] signed with what `source` gives: a key pair, or the
    /// container's endpoint's, fetched as the first request is made.
    pub fn from_source(
        address: &Address,
        endpoint: Option<&str>,
        region: Option<&str>,
        source: Source,
    ) -> Result<Bucket, String> {
        let name = address.url();
        let region = match (endpoint, region) {
            (_, Some(r)) => r,
            (Some(_), None) => "us-east-1",
            (None, None) => return Err(format!("{name}: set AWS_REGION to the bucket's region")),
        };
        if region.is_empty()
            || region.len() > 64
            || !region
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err(format!(
                "{name}: `{region}` is no region (letters, digits and hyphens)"
            ));
        }
        let end = match endpoint {
            Some(url) => Endpoint::named(url).map_err(|e| format!("{name}: {e}"))?,
            None => Endpoint::aws(&address.bucket, region)?,
        };
        if !end.tls && !end.loopback && source.tokened() {
            return Err(format!(
                "{name}: {} is plain HTTP to another machine, and a session token travels in a header: \
                 name an https:// endpoint, or a key pair without AWS_SESSION_TOKEN",
                end.dial
            ));
        }
        Ok(Bucket {
            name,
            bucket: address.bucket.clone(),
            root: address.root(),
            end,
            region: region.to_string(),
            keys: Keys::new(source),
            key: Mutex::new(None),
            idle: Mutex::new(Vec::new()),
            offset: AtomicI64::new(0),
            seen: Mutex::new(None),
            said_skew: AtomicBool::new(false),
            said_plain: AtomicBool::new(false),
            backoff: (BACKOFF, BACKOFF_MOST),
            patience: PATIENCE,
            bound: wire::REQUEST,
            empty_most: EMPTY_PAGES_MOST,
            page: None,
            log: Arc::new(|line: &str| fennec_http::log!("{line}")),
        })
    }

    /// Backoffs bounded from `first`, doubling to `most`.
    pub fn backoff(mut self, first: Duration, most: Duration) -> Bucket {
        self.backoff = (first, most.max(first));
        self
    }

    /// How long a request is tried again before its failure is handed back.
    pub fn patience(mut self, d: Duration) -> Bucket {
        self.patience = d;
        self
    }

    /// The bound of a request that moves no bytes to speak of, a second
    /// more for every 256 KiB it does: 10 s unless told.
    pub fn timeout(mut self, d: Duration) -> Bucket {
        self.bound = d;
        self
    }

    /// The most pages a listing walks that hold nothing and name a next:
    /// [`EMPTY_PAGES_MOST`] unless told -- a test's fewer, which a store
    /// naming a new page for ever meets in its time.
    pub fn empty_pages(mut self, most: u32) -> Bucket {
        self.empty_most = most;
        self
    }

    /// The most keys a listing asks a page for, and the most uploads a
    /// listing of them does: unless told, 1 000 keys and no number of
    /// uploads, which S3 answers with 1 000 -- a test's fewer, so a listing
    /// of a few keys on a real store crosses its pages, its continuation
    /// tokens and its markers (`tests/store.rs`). A store sends 1 000 at
    /// the most whatever it is asked, and a page of more is refused.
    pub fn page_size(mut self, most: NonZeroU16) -> Bucket {
        self.page = Some(most);
        self
    }

    /// Where its lines go: the process's log unless told.
    pub fn logging(mut self, f: impl Fn(&str) + Send + Sync + 'static) -> Bucket {
        self.log = Arc::new(f);
        self
    }

    /// `s3://bucket/prefix`.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The store's clock less this machine's in seconds, as its last answer
    /// with a `Date` showed it.
    pub fn clock_offset(&self) -> Option<i64> {
        *lock(&self.seen)
    }

    fn say(&self, line: &str) {
        (self.log)(line);
    }

    /// The whole key of an archive's `key`.
    fn full(&self, key: &str) -> io::Result<String> {
        let whole = format!("{}{key}", self.root);
        if key.is_empty() || whole.len() > xml::MAX_KEY || key.bytes().any(|b| b.is_ascii_control())
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "{}: `{key}` is no key (1 to {} bytes, no control characters)",
                    self.name,
                    xml::MAX_KEY
                ),
            ));
        }
        Ok(whole)
    }

    /// The words a call is named by in a message.
    fn what(&self, c: &Call<'_>) -> String {
        let mut w = String::with_capacity(c.key.map_or(0, str::len).saturating_add(32));
        w.push_str(c.method);
        w.push(' ');
        w.push_str(c.key.unwrap_or("(the bucket)"));
        w.push_str(match c.kind {
            Kind::Part => " (a part)",
            Kind::Begin => " (an upload begun)",
            Kind::Complete => " (an upload completed)",
            Kind::Abort => " (an upload aborted)",
            Kind::List => " (a listing)",
            _ => "",
        });
        w
    }

    /// An answer the call does not take, as an error: its status and the
    /// store's code and message, cut and quoted, and nothing else of its
    /// body.
    fn refused(&self, c: &Call<'_>, a: &Answer) -> io::Error {
        let s = a.head.status;
        let held = self.keys.held();
        let secrets = held.iter().flatten().flat_map(|k| {
            [
                Some(k.secret.as_bytes()),
                k.token.as_ref().map(|t| t.as_bytes()),
            ]
        });
        let body = scrubbed(&a.body, secrets.flatten());
        let words = match xml::error(&body) {
            Some((code, message)) => format!(
                " {code}: {}",
                fennec_http::replication::peer_words_within(message.as_bytes(), 200)
            ),
            None => String::new(),
        };
        let region = match (s, &a.head.region) {
            (301, Some(r)) => format!(
                " (the bucket is in {r}: set AWS_REGION to it; a redirect is never followed)"
            ),
            (301, None) => " (a redirect is never followed)".into(),
            _ => String::new(),
        };
        let kind = match s {
            404 => io::ErrorKind::NotFound,
            403 => io::ErrorKind::PermissionDenied,
            _ => io::ErrorKind::Other,
        };
        io::Error::new(
            kind,
            format!("{}: {}: {s}{words}{region}", self.name, self.what(c)),
        )
    }

    /// The head of a try of `c`, signed at this machine's time corrected by
    /// what the store's clock showed. Built into one buffer made with room
    /// for all of it, which [`wire::send`] wipes once sent: it holds the
    /// session token.
    fn head(&self, c: &Call<'_>, (creds, epoch): &(Arc<Credentials>, u64)) -> Vec<u8> {
        let at = now_secs().saturating_add(self.offset.load(Ordering::Relaxed));
        let stamp = sign::stamp(at);
        let mut path = Vec::with_capacity(
            c.key
                .map_or(0, str::len)
                .saturating_mul(3)
                .saturating_add(80),
        );
        if self.end.path_style {
            path.push(b'/');
            sign::encode(&mut path, self.bucket.as_bytes(), false);
        }
        match c.key {
            Some(k) => {
                path.push(b'/');
                sign::encode(&mut path, k.as_bytes(), true);
            }
            None if !self.end.path_style => path.push(b'/'),
            None => {}
        }
        let query = sign::query_string(c.query);
        let range = c.from.map(|f| format!("bytes={f}-"));
        let token = creds.token.as_ref().map(|t| t.as_bytes());
        let mut headers: Vec<(&str, &[u8])> = Vec::with_capacity(8);
        headers.push(("host", self.end.host.as_bytes()));
        match c.cond {
            Cond::None => {}
            Cond::Absent => headers.push(("if-none-match", b"*")),
            Cond::Matches(etag) => headers.push(("if-match", etag.as_bytes())),
        }
        if let Some(r) = &range {
            headers.push(("range", r.as_bytes()));
        }
        headers.push(("x-amz-content-sha256", &c.payload));
        headers.push(("x-amz-date", &stamp));
        if let Some(sum) = c.sum {
            headers.push(("x-amz-meta-fennec-sum", sum));
        }
        if let Some(label) = c.upload {
            headers.push(("x-amz-meta-fennec-upload", label.as_bytes()));
        }
        if let Some(t) = token {
            headers.push(("x-amz-security-token", t));
        }
        let mut creq = Sha256::new();
        sign::canonical(&mut creq, c.method, &path, &query, &headers, &c.payload);
        let scope = sign::Scope {
            stamp: &stamp,
            region: &self.region,
            service: "s3",
        };
        let mut sts = Vec::with_capacity(160);
        sign::string_to_sign(&mut sts, &scope, &creq.finish());
        let signature = {
            let mut key = lock(&self.key);
            let fresh = !matches!(&*key, Some((day, e, _)) if day[..] == stamp[..8] && e == epoch);
            if fresh {
                let mut day = [0u8; 8];
                day.copy_from_slice(&stamp[..8]);
                let made = sign::signing_key(creds.secret.as_bytes(), &day, &self.region, "s3");
                *key = Some((day, *epoch, made));
            }
            match &*key {
                Some((_, _, k)) => sign::signature(k, &sts),
                None => [b'0'; 64],
            }
        };
        let values: usize = headers
            .iter()
            .map(|(n, v)| n.len().saturating_add(v.len()).saturating_add(4))
            .sum();
        let room = 512usize
            .saturating_add(path.len())
            .saturating_add(query.len())
            .saturating_add(values.saturating_mul(2))
            .saturating_add(creds.access.len())
            .saturating_add(self.region.len());
        let mut head = Vec::with_capacity(room);
        head.extend_from_slice(c.method.as_bytes());
        head.push(b' ');
        head.extend_from_slice(&path);
        if !query.is_empty() {
            head.push(b'?');
            head.extend_from_slice(&query);
        }
        head.extend_from_slice(b" HTTP/1.1\r\n");
        for (n, v) in &headers {
            head.extend_from_slice(n.as_bytes());
            head.extend_from_slice(b": ");
            head.extend_from_slice(v);
            head.extend_from_slice(b"\r\n");
        }
        head.extend_from_slice(b"authorization: ");
        head.extend_from_slice(sign::ALGORITHM.as_bytes());
        head.extend_from_slice(b" Credential=");
        head.extend_from_slice(creds.access.as_bytes());
        head.push(b'/');
        scope.put(&mut head);
        head.extend_from_slice(b", SignedHeaders=");
        sign::signed_headers(&mut head, &headers);
        head.extend_from_slice(b", Signature=");
        head.extend_from_slice(&signature);
        head.extend_from_slice(b"\r\n");
        if matches!(c.method, "PUT" | "POST") {
            head.extend_from_slice(format!("content-length: {}\r\n", c.body.len()).as_bytes());
        }
        head.extend_from_slice(b"\r\n");
        debug_assert!(
            head.len() <= room,
            "the head grew past the room it was made with"
        );
        head
    }

    /// One try of `c` on a connection kept alive, or a new one when
    /// `fresh`; the connection kept for the next where the answer leaves it
    /// fit.
    fn once(
        &self,
        c: &Call<'_>,
        creds: &(Arc<Credentials>, u64),
        want: Want<'_>,
        fresh: bool,
    ) -> Result<Answer, wire::Failed> {
        if !self.end.tls && !self.end.loopback && !self.said_plain.swap(true, Ordering::Relaxed) {
            self.say(&format!(
                "{}: {} is plain HTTP to another machine: its requests and objects cross the network unencrypted",
                self.name, self.end.dial
            ));
        }
        let pooled = if fresh { None } else { self.pooled() };
        let reused = pooled.is_some();
        let mut conn = match pooled {
            Some(c) => c,
            None => wire::connect(&self.end.dial, !self.end.tls && self.end.loopback).map_err(
                |err| wire::Failed {
                    err,
                    nothing: false,
                    head: None,
                },
            )?,
        };
        let mut head = self.head(c, creds);
        let got = wire::exchange(
            &mut conn,
            &mut head,
            c.body,
            c.method == "HEAD",
            (self.bound, c.weight),
            want,
        );
        match got {
            Ok(mut a) => {
                // Scrubbed of the pair it was signed with before anything
                // reads it: a call signs every try with the pair it took,
                // and an answer coming after two refreshes found it in
                // neither pair [`Self::refused`] scrubs with (an outside
                // review, 20 December 2026). A `2xx`'s body is what was
                // asked for, never scanned -- but a completion's, which
                // may be an `<Error>` ([`Self::complete`]).
                if !(200..300).contains(&a.head.status) || c.kind == Kind::Complete {
                    scrub(&mut a.body, &creds.0);
                }
                if let Some(date) = a.head.date {
                    *lock(&self.seen) = Some(date.saturating_sub(now_secs()));
                }
                if wire::reusable(&a, &conn) {
                    let mut idle = lock(&self.idle);
                    if idle.len() < IDLE_MOST {
                        idle.push(conn);
                    }
                }
                Ok(a)
            }
            // A timeout -- the socket's (`WouldBlock` on Unix) or the
            // request's time spent -- is the store's slowness, not a
            // connection it had closed: it waits its backoff, never
            // spending a second bound at once.
            Err(f) => Err(wire::Failed {
                nothing: f.nothing
                    && reused
                    && !matches!(
                        f.err.kind(),
                        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                    ),
                ..f
            }),
        }
    }

    /// A connection kept alive whose store said nothing while it was kept
    /// ([`wire::quiet`]), those it ended or wrote to dropped as they are
    /// looked at -- outside the lock, a look being a syscall or a TLS
    /// record read.
    fn pooled(&self) -> Option<Conn> {
        loop {
            let mut conn = lock(&self.idle).pop()?;
            if wire::quiet(&mut conn) {
                return Some(conn);
            }
        }
    }

    /// How a call takes its answer: done, sent again at once, or again
    /// after a backoff.
    fn judge(&self, c: &Call<'_>, a: &Answer) -> Judged {
        let s = a.head.status;
        let code = || {
            xml::error(&a.body)
                .map(|(code, _)| code)
                .unwrap_or_default()
        };
        match s {
            // R2 answers a create-only PUT racing others for its key
            // `429` (measured, 13 December 2026): the write did not run.
            429 | 500 | 502 | 503 | 504 => Judged::Later(self.refused(c, a)),
            // A concurrent write or delete of the key (AWS): a create-only
            // PUT is sent again; a completed upload is begun anew, by its
            // caller.
            409 if c.kind == Kind::Put && code() == "ConditionalRequestConflict" => {
                Judged::Later(self.refused(c, a))
            }
            // S3's `RequestTimeout`: it stopped reading the request before
            // its body ended -- a part's 16 MiB on a slow link -- so the
            // request did not run, and the AWS SDKs send it again as a
            // transient error. Taken as the `400` it is, it failed the
            // upload's whole call at once.
            400 if code() == "RequestTimeout" => Judged::Later(self.refused(c, a)),
            // A HEAD's 403 has no body to name the skew: a `Date` five
            // minutes from the clock signed with says it, as the AWS SDKs
            // read it.
            403 if code() == "RequestTimeTooSkewed"
                || a.body.is_empty() && self.skewed(a.head.date) =>
            {
                match a.head.date {
                    Some(date) => {
                        let off = date.saturating_sub(now_secs());
                        self.offset.store(off, Ordering::Relaxed);
                        if !self.said_skew.swap(true, Ordering::Relaxed) {
                            self.say(&format!(
                            "{}: this machine's clock is {off} s off the store's (its Date): signing with the store's time",
                            self.name
                        ));
                        }
                        Judged::Now(self.refused(c, a))
                    }
                    None => Judged::Done,
                }
            }
            200 if c.kind == Kind::Complete => match xml::completed(&a.body) {
                Ok(Err((code, _)))
                    if matches!(
                        code.as_str(),
                        "InternalError" | "SlowDown" | "ServiceUnavailable"
                    ) =>
                {
                    Judged::Later(other(format!(
                        "{}: {}: 200 {code} in its body",
                        self.name,
                        self.what(c)
                    )))
                }
                _ => Judged::Done,
            },
            _ => Judged::Done,
        }
    }

    /// Whether the store's clock, as `date` shows it, is more than five
    /// minutes from the one this client signs with.
    fn skewed(&self, date: Option<i64>) -> bool {
        let signed = now_secs().saturating_add(self.offset.load(Ordering::Relaxed));
        date.is_some_and(|d| d.saturating_sub(signed).unsigned_abs() > 300)
    }

    /// `c` sent until it is answered with something it takes, or until it
    /// fails for good: a `2xx`'s body in memory, `most` bytes at the most.
    fn request(&self, c: &Call<'_>, most: usize) -> io::Result<Answer> {
        // The patience counts the wait for credentials: begun after it, a
        // call gated once before its first send could send its last try a
        // fetch -- or a queue of them -- later than `root::SETTLED`'s sum
        // allows (an outside review, 20 December 2026).
        let mut tries = Tries::new(self);
        let creds = self.credentials(c)?;
        tries.first().map_err(|e| self.failed(c, e))?;
        let mut fresh = false;
        loop {
            match self.once(c, &creds, Want::Small(most), fresh) {
                Err(f) if f.err.kind() == io::ErrorKind::InvalidData => {
                    return Err(self.failed(c, f.err))
                }
                Err(f) => {
                    fresh = true;
                    if !(f.nothing && tries.at_once()) {
                        tries.again(self.failed(c, f.err), None)?;
                    }
                }
                Ok(a) => match self.judge(c, &a) {
                    Judged::Done => return Ok(a),
                    Judged::Now(e) => {
                        fresh = true;
                        if !tries.at_once() {
                            tries.again(e, None)?;
                        }
                    }
                    Judged::Later(e) => {
                        fresh = true;
                        tries.again(e, a.head.asks(now_secs()))?;
                    }
                },
            }
        }
    }

    /// The credentials a call signs with, refused at once where none can
    /// be had: a fetch is bounded alone, and never made again inside a
    /// call ([`container`]).
    fn credentials(&self, c: &Call<'_>) -> io::Result<(Arc<Credentials>, u64)> {
        self.keys
            .current(&|l| self.say(l))
            .map_err(|e| self.failed(c, e))
    }

    /// An error of the bucket's, in `words`.
    fn named(&self, words: &str) -> io::Error {
        other(format!("{}: {words}", self.name))
    }

    /// An error of a call's, in `words`: one place that writes it, where a
    /// `format!` at each was some hundred bytes of the server a message.
    fn said(&self, c: &Call<'_>, words: &str) -> io::Error {
        other(format!("{}: {}: {words}", self.name, self.what(c)))
    }

    /// A failure of the connection, named.
    fn failed(&self, c: &Call<'_>, e: io::Error) -> io::Error {
        io::Error::new(e.kind(), format!("{}: {}: {e}", self.name, self.what(c)))
    }

    /// Whose `key` is, after a create-only write of it was refused: ours
    /// where `ours` says so of its head.
    fn whose(&self, key: &str, ours: &dyn Fn(&answer::Head) -> bool) -> io::Result<Created> {
        let c = Call::new(Kind::Read, "HEAD", Some(key));
        let a = self.request(&c, SMALL)?;
        match a.head.status {
            200 if ours(&a.head) => Ok(Created::Ours),
            200 => Ok(Created::Theirs),
            _ => Err(self.refused(&c, &a)),
        }
    }

    /// A create-only PUT of `body` at the whole key `full`, and its status:
    /// `200` or `412`, anything else an error.
    fn put_absent(&self, full: &str, body: &[u8], sum: &[u8; 64]) -> io::Result<u16> {
        let mut c = Call::new(Kind::Put, "PUT", Some(full));
        c.cond = Cond::Absent;
        c.sum = Some(sum);
        c.body = body;
        c.payload = *sum;
        let a = self.request(&c, SMALL)?;
        match a.head.status {
            200 | 412 => Ok(a.head.status),
            _ => Err(self.refused(&c, &a)),
        }
    }

    /// Whether this store honours `If-None-Match: *`, which keeps two
    /// writers of a line apart: `.probe-<random>` created twice and
    /// deleted, `200` then `412` passing. A store that answers the second
    /// create `200` -- the header ignored -- or refuses the header is
    /// refused, in its own words. What this cannot show is that the store
    /// checks and writes in one step under concurrency: that is what its
    /// documentation says (docs/design/crates.md#the-bucket-client).
    pub fn probe(&self) -> io::Result<()> {
        let key = format!(".probe-{:016x}", crypto::id_u64());
        let body = b"fennecdb probe";
        match self.create(&key, body)? {
            Created::Created | Created::Ours => {}
            Created::Theirs => {
                return Err(self.named("the probe's key was there before it was made"))
            }
        }
        let full = self.full(&key)?;
        let second = self.put_absent(&full, body, &sign::payload_hash(body));
        let gone = self.delete(&key);
        match second? {
            412 => gone,
            s => Err(other(format!(
                "{}: a second create of {key} was answered {s}: this store does not honour If-None-Match, \
                 which keeps two writers of a line apart; fennecdb writes no archive there",
                self.name
            ))),
        }
    }

    /// An upload of `full` begun, labelled `label`: its id.
    fn begin(&self, full: &str, label: &str) -> io::Result<String> {
        let mut c = Call::new(Kind::Begin, "POST", Some(full));
        c.query = &[("uploads", "")];
        c.upload = Some(label);
        let a = self.request(&c, SMALL)?;
        match a.head.status {
            200 => xml::upload_id(&a.body).map_err(|e| self.failed(&c, e)),
            _ => Err(self.refused(&c, &a)),
        }
    }

    /// Part `n` of upload `id`: its ETag.
    fn part(&self, full: &str, id: &str, n: u32, body: &[u8]) -> io::Result<String> {
        let number = n.to_string();
        let query = [("partNumber", number.as_str()), ("uploadId", id)];
        let mut c = Call::new(Kind::Part, "PUT", Some(full));
        c.query = &query;
        c.body = body;
        c.payload = sign::payload_hash(body);
        let a = self.request(&c, SMALL)?;
        match (a.head.status, &a.head.etag) {
            (200, Some(etag)) => Ok(etag.clone()),
            (200, None) => Err(self.said(&c, "200 with no ETag")),
            _ => Err(self.refused(&c, &a)),
        }
    }

    /// Upload `id` completed from its parts' ETags, create-only: whose the
    /// key is, a refusal read by the label the upload was begun with.
    fn complete(
        &self,
        full: &str,
        id: &str,
        etags: &[String],
        label: &str,
        len: u64,
    ) -> io::Result<Created> {
        let mut x = String::with_capacity(etags.len().saturating_mul(80).saturating_add(64));
        x.push_str("<CompleteMultipartUpload>");
        for (i, e) in etags.iter().enumerate() {
            x.push_str("<Part><PartNumber>");
            x.push_str(&(i.saturating_add(1)).to_string());
            x.push_str("</PartNumber><ETag>");
            xml::escape(&mut x, e);
            x.push_str("</ETag></Part>");
        }
        x.push_str("</CompleteMultipartUpload>");
        let query = [("uploadId", id)];
        let mut c = Call::new(Kind::Complete, "POST", Some(full));
        c.query = &query;
        c.cond = Cond::Absent;
        c.body = x.as_bytes();
        c.payload = sign::payload_hash(c.body);
        c.weight = len;
        let a = self.request(&c, xml::MAX_PAGE)?;
        let ours = |h: &answer::Head| h.upload.as_deref() == Some(label);
        match a.head.status {
            200 => match xml::completed(&a.body).map_err(|e| self.failed(&c, e))? {
                Ok(()) => Ok(Created::Created),
                Err(_) => Err(self.refused(&c, &a)),
            },
            412 => self.whose(full, &ours),
            // An earlier try that landed ended the upload (`404
            // NoSuchUpload`), or races this one on the key (AWS's `409
            // ConditionalRequestConflict`, our keys having one writer):
            // ours by the label, as a `412` is, and otherwise the caller's,
            // to begin anew. A `409` failed a landed upload's call until an
            // outside review (20 December 2026).
            404 | 409
                if matches!(
                    (
                        a.head.status,
                        xml::error(&a.body).map(|(code, _)| code).as_deref()
                    ),
                    (404, Some("NoSuchUpload")) | (409, Some("ConditionalRequestConflict"))
                ) =>
            {
                match self.whose(full, &ours) {
                    Ok(Created::Ours) => Ok(Created::Ours),
                    _ => Err(self.refused(&c, &a)),
                }
            }
            _ => Err(self.refused(&c, &a)),
        }
    }

    /// Upload `id` of `full` aborted; one already gone is none to abort.
    fn abort(&self, full: &str, id: &str) -> io::Result<()> {
        self.aborted(full, id)?
    }

    /// An abort's answer: the store's refusal inside, a call that got none
    /// -- the store failing for the patience, no credentials -- outside.
    fn aborted(&self, full: &str, id: &str) -> io::Result<io::Result<()>> {
        let query = [("uploadId", id)];
        let mut c = Call::new(Kind::Abort, "DELETE", Some(full));
        c.query = &query;
        let a = self.request(&c, SMALL)?;
        Ok(match a.head.status {
            200 | 204 | 404 => Ok(()),
            _ => Err(self.refused(&c, &a)),
        })
    }

    /// The keys under the archive's `prefix` after `after`, a page of
    /// `page` at a time, each to `each` until it says to stop: held to the
    /// store's order, the prefix, a continuation that moves and names no
    /// page it read ([`Pages`]), [`LISTED_MOST`] keys and the pages of
    /// nothing it is told.
    fn walk(
        &self,
        prefix: &str,
        after: &str,
        page: &str,
        each: &mut dyn FnMut(&str, u64) -> bool,
    ) -> io::Result<()> {
        let whole = format!("{}{prefix}", self.root);
        let start = match after.is_empty() {
            true => String::new(),
            false => format!("{}{after}", self.root),
        };
        let mut cont: Option<String> = None;
        let mut last = start.clone();
        let mut walked = 0u64;
        let mut pages = Pages::new(self.empty_most);
        loop {
            let mut query: Vec<(&str, &str)> =
                vec![("list-type", "2"), ("prefix", &whole), ("max-keys", page)];
            match &cont {
                Some(t) => query.push(("continuation-token", t)),
                None if !start.is_empty() => query.push(("start-after", &start)),
                None => {}
            }
            let mut c = Call::new(Kind::List, "GET", None);
            c.query = &query;
            let a = self.request(&c, xml::MAX_PAGE)?;
            if a.head.status != 200 {
                return Err(self.refused(&c, &a));
            }
            let listed = xml::list_page(&a.body, &whole, &last).map_err(|e| self.failed(&c, e))?;
            let none = listed.keys.is_empty();
            for (key, size) in listed.keys {
                walked = walked.saturating_add(1);
                if walked > LISTED_MOST {
                    return Err(self.named("the listing passed its 4 194 304 keys"));
                }
                let rel = key.get(self.root.len()..).unwrap_or_default();
                if !rel.is_empty() && !each(rel, size) {
                    return Ok(());
                }
                last = key;
            }
            match listed.next {
                None => return Ok(()),
                Some(next) if cont.as_deref() == Some(next.as_str()) => {
                    return Err(self.named("the listing's next page is the page it read"))
                }
                Some(next) => {
                    pages.page(none, &next, self)?;
                    cont = Some(next)
                }
            }
        }
    }
}

/// The next pages a listing's walk has been named, its continuation tokens
/// or a listing of uploads' markers: none named twice, and those that held
/// nothing counted to a bound. An honest store's names move forward with
/// the listing, so none comes again within one walk; a store naming pages
/// in a loop -- two tokens in turn -- is refused once a name comes back,
/// by Brent's cycle finding: one name kept, kept anew each time the names
/// since it reach a power of two, so a loop is found within three times
/// the longer of its length and the pages before it, in one name's room
/// and one comparison a page.
struct Pages<T> {
    /// The pages walked that held nothing and named a next.
    none: u32,
    most: u32,
    kept: Option<T>,
    /// The names since `kept`, and how many it is kept for.
    since: u32,
    span: u32,
}

impl<T: Clone + PartialEq> Pages<T> {
    fn new(most: u32) -> Pages<T> {
        Pages {
            none: 0,
            most,
            kept: None,
            since: 0,
            span: 1,
        }
    }

    /// A page read that named `next`, `none` where it held nothing.
    fn page(&mut self, none: bool, next: &T, b: &Bucket) -> io::Result<()> {
        if none {
            self.none = self.none.saturating_add(1);
            if self.none > self.most {
                return Err(b.named(&format!(
                    "the listing's pages held nothing {} times, each naming another: one that does not end",
                    self.none
                )));
            }
        }
        if self.kept.as_ref() == Some(next) {
            return Err(
                b.named("the listing's next page is one it read before: a loop that does not end")
            );
        }
        self.since = self.since.saturating_add(1);
        if self.since >= self.span {
            self.kept = Some(next.clone());
            self.span = self.span.saturating_mul(2);
            self.since = 0;
        }
        Ok(())
    }
}

/// `body` scrubbed of `c`'s secret and token ([`scrubbed`]), the bytes it
/// held wiped where a secret was among them.
fn scrub(body: &mut Vec<u8>, c: &Credentials) {
    let secrets = [
        Some(c.secret.as_bytes()),
        c.token.as_ref().map(|t| t.as_bytes()),
    ];
    let clean = match scrubbed(body, secrets.into_iter().flatten()) {
        std::borrow::Cow::Owned(clean) => clean,
        std::borrow::Cow::Borrowed(_) => return,
    };
    let mut was = std::mem::replace(body, clean);
    crypto::wipe(&mut was);
}

/// What a secret's echo in a store's answer is written as ([`scrubbed`]).
const SCRUBBED: &[u8] = b"(a secret)";

/// How much of a secret's start an echo of it begins with ([`scrubbed`]).
const ECHOED: usize = 12;

/// `body` with every echo of each of `secrets` taken out before a word of
/// it is cut or quoted: a run that begins with a secret's first [`ECHOED`]
/// bytes (all of a shorter one) and goes on as the secret does, whole or
/// cut short. A store answering `400 InvalidRequest` with the request's
/// headers in its `<Message>` put the session token into the server's
/// log; cut at 200 characters, a long token's start went all the same.
/// Copied only where a secret is in it: an error's path, never a write's.
fn scrubbed<'b, 's>(
    body: &'b [u8],
    secrets: impl Iterator<Item = &'s [u8]>,
) -> std::borrow::Cow<'b, [u8]> {
    let mut out = std::borrow::Cow::Borrowed(body);
    for secret in secrets.filter(|s| !s.is_empty()) {
        let start = &secret[..secret.len().min(ECHOED)];
        let mut at = 0;
        while let Some(i) = out[at..].windows(start.len()).position(|w| w == start) {
            let from = at + i;
            let run = out[from..]
                .iter()
                .zip(secret)
                .take_while(|(a, b)| a == b)
                .count();
            out.to_mut()
                .splice(from..from + run, SCRUBBED.iter().copied());
            at = from + SCRUBBED.len();
        }
    }
    out
}

/// What a try must move a read on by to start its call's patience again
/// ([`Tries::renew`]): a try that streamed past a request's own bound,
/// which grows a second for every [`wire::PER_SECOND`] bytes, moved more,
/// and no record of an archive's line, a kilobyte, can.
const RENEWS: u64 = 64 << 10;

/// The tries of one call: how many were made, since when, and whether
/// the one try sent again at once is spent.
struct Tries<'b> {
    b: &'b Bucket,
    start: Instant,
    n: u32,
    at_once: bool,
}

impl<'b> Tries<'b> {
    fn new(b: &'b Bucket) -> Tries<'b> {
        Tries {
            b,
            start: Instant::now(),
            n: 0,
            at_once: false,
        }
    }

    /// The first try held to the patience as every later one is: a wait
    /// for credentials -- a queue of container fetches -- that spent it
    /// sends nothing, where a try sent past it could land past what
    /// `root::SETTLED` sums, and nothing sent lands nothing. Held by
    /// [`Self::again`] alone, a call's first try went out however long
    /// its credentials took (an outside review's second round, 21
    /// December 2026).
    fn first(&self) -> io::Result<()> {
        let waited = self.start.elapsed();
        if waited <= self.b.patience {
            return Ok(());
        }
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            format!(
                "its credentials took {} ms, past its patience of {} ms: nothing was sent",
                waited.as_millis(),
                self.b.patience.as_millis()
            ),
        ))
    }

    /// One try sent again at once a call: after a connection kept alive
    /// that the store had closed, or a clock corrected.
    fn at_once(&mut self) -> bool {
        !std::mem::replace(&mut self.at_once, true)
    }

    /// A try that moved the call on by [`RENEWS`] bytes at the least -- a
    /// read's -- starts its patience and its backoff again: the patience
    /// is for a store that does not answer, and a read cut off after
    /// streaming for longer than it, a large image over a slow link, was
    /// given up on at its first cut. One that moved it less starts
    /// nothing: renewed by any byte, a store cutting every try after one
    /// held a read a try's bound and a backoff for each of its bytes -- a
    /// fence's slot read, a kilobyte, for hours where its client is
    /// bounded to a lease's renewal (an outside review's second round, 21
    /// December 2026). One cutting every try past them is held to the
    /// read's bytes, a try for each [`RENEWS`] of them.
    fn renew(&mut self, moved: u64) {
        if moved >= RENEWS {
            self.start = Instant::now();
            self.n = 0;
        }
    }

    /// Waits before the next try after `e` -- full jitter under a bound
    /// doubling from the first backoff to the most, or the store's
    /// `Retry-After` where it says longer, bounded by that most: a longer
    /// ask, a throttled store's 120 s, would spend the patience at once
    /// -- or hands `e` back once the wait would pass the bucket's
    /// patience.
    fn again(&mut self, e: io::Error, retry_after: Option<u64>) -> io::Result<()> {
        let (first, most) = self.b.backoff;
        let bound = first.saturating_mul(1u32 << self.n.min(16)).min(most);
        let ms = u64::try_from(bound.as_millis()).unwrap_or(u64::MAX);
        let mut wait = Duration::from_millis(crypto::id_u64() % ms.saturating_add(1));
        if let Some(s) = retry_after {
            wait = wait.max(Duration::from_secs(s).min(most));
        }
        self.n = self.n.saturating_add(1);
        if self.start.elapsed().saturating_add(wait) > self.b.patience {
            return Err(io::Error::new(
                e.kind(),
                format!(
                    "{e} (tried {} times in {} s)",
                    self.n,
                    self.start.elapsed().as_secs()
                ),
            ));
        }
        std::thread::sleep(wait);
        Ok(())
    }
}

/// A writer that counts what it passes on, and notes whether it failed
/// itself -- its caller's disk, not the store. An `Interrupted` is no
/// failure: `write_all` writes again, and a cut after it was handed back
/// rather than read on. A write taking none of a slice is its failure,
/// which `write_all` would have handed on as a `WriteZero` the store's
/// and asked the store again for the bucket's patience.
struct Counted<'a> {
    out: &'a mut dyn Write,
    n: u64,
    failed: bool,
}

impl Counted<'_> {
    fn judged<T>(&mut self, r: io::Result<T>) -> io::Result<T> {
        if r.as_ref()
            .is_err_and(|e| e.kind() != io::ErrorKind::Interrupted)
        {
            self.failed = true;
        }
        r
    }
}

impl Write for Counted<'_> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        let r = self.out.write(b);
        let n = self.judged(r)?;
        if n == 0 && !b.is_empty() {
            self.failed = true;
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "the caller's writer took none of the object's bytes",
            ));
        }
        self.n = self.n.saturating_add(n as u64);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        let r = self.out.flush();
        self.judged(r)
    }
}

/// Whether a GET's `2xx` head is the object's from `from`, before a byte
/// of its body is taken: from its start a `200`; past it a `206` whose
/// range begins at `from` and runs to the object's end, its length that
/// range's, its total the one held where one is, and its ETag, where it
/// names one, the one `If-Match` held it to. Until an outside review (20
/// December 2026) a `206` short of the end passed as the whole object,
/// another object's bytes could be spliced onto the first part where a
/// store ignored `If-Match`, and a `200` or a `206` from elsewhere, cut
/// off, had its bytes counted and read on from; until its second round
/// (21 December) any other `2xx` -- a transforming proxy's `203` -- did
/// so too, and one that came whole reached the writer before its refusal.
fn fits(h: &answer::Head, from: u64, total: Option<u64>, etag: Option<&str>) -> io::Result<()> {
    let no = |what: &str| Err(io::Error::new(io::ErrorKind::InvalidData, what.to_string()));
    match (from, h.status) {
        (0, 200) => Ok(()),
        (0, 206) => no("answered a part of the object where the whole was asked"),
        (0, s) => no(&format!("answered {s} where the whole object was asked")),
        (1.., 200) => no("answered the whole object where its rest was asked"),
        (1.., 206) => {
            let Some(r) = h.range.filter(|r| r.first == from) else {
                return no("the rest of the object came as another range");
            };
            if r.last.checked_add(1) != Some(r.total) {
                return no("the rest of the object came short of its end");
            }
            if total.is_some_and(|t| t != r.total) {
                return no("the rest of the object came as another object's length");
            }
            if h.length
                .is_some_and(|n| n.checked_add(r.first) != r.last.checked_add(1))
            {
                return no("the rest of the object came with a length unlike its range");
            }
            if h.etag.as_deref().zip(etag).is_some_and(|(a, b)| a != b) {
                return no("the rest of the object came as another object (its ETag)");
            }
            Ok(())
        }
        (1.., s) => no(&format!(
            "answered {s} where the rest of the object was asked"
        )),
    }
}

/// An object's bytes in memory, `len` of them at the most.
struct Filled {
    bytes: Vec<u8>,
    len: usize,
}

impl Write for Filled {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        if b.len() > self.len.saturating_sub(self.bytes.len()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "more bytes written than the object was said to hold",
            ));
        }
        self.bytes.extend_from_slice(b);
        Ok(b.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The size of each part of an object of `len` bytes but the last: 16 MiB,
/// or `len / 9 000` rounded up to a MiB where that is more -- every part
/// the same size but the last, which R2 asks, and fewer than 10 000 of
/// them, AWS's and R2's bound.
pub fn part_size(len: u64) -> u64 {
    const MIB: u64 = 1 << 20;
    len.div_ceil(9000)
        .div_ceil(MIB)
        .saturating_mul(MIB)
        .max(PART_MIN)
}

/// An object written in parts: each part's bytes buffered, then put
/// before the next is filled -- one part in memory.
struct Parts<'a> {
    b: &'a Bucket,
    full: &'a str,
    id: &'a str,
    buf: Vec<u8>,
    part: usize,
    etags: Vec<String>,
    /// Bytes put and buffered.
    taken: u64,
    len: u64,
}

impl Parts<'_> {
    fn put(&mut self) -> io::Result<()> {
        let n = u32::try_from(self.etags.len().saturating_add(1)).unwrap_or(u32::MAX);
        let etag = self.b.part(self.full, self.id, n, &self.buf)?;
        self.etags.push(etag);
        self.buf.clear();
        Ok(())
    }

    /// The last part put, and every byte said there: the parts' ETags.
    fn finish(mut self) -> io::Result<Vec<String>> {
        if self.taken != self.len {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "{} bytes written of an object said to hold {}",
                    self.taken, self.len
                ),
            ));
        }
        if !self.buf.is_empty() {
            self.put()?;
        }
        Ok(std::mem::take(&mut self.etags))
    }
}

impl Write for Parts<'_> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        if b.len() as u64 > self.len.saturating_sub(self.taken) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "more bytes written than the object was said to hold",
            ));
        }
        let n = b.len().min(self.part.saturating_sub(self.buf.len()));
        self.buf.extend_from_slice(&b[..n]);
        self.taken = self.taken.saturating_add(n as u64);
        if self.buf.len() == self.part {
            self.put()?;
        }
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Objects for Bucket {
    fn create(&self, key: &str, body: &[u8]) -> io::Result<Created> {
        let full = self.full(key)?;
        let sum = sign::payload_hash(body);
        match self.put_absent(&full, body, &sum)? {
            200 => Ok(Created::Created),
            _ => self.whose(&full, &|h| {
                h.sum.as_deref().map(str::as_bytes) == Some(&sum[..])
            }),
        }
    }

    fn create_with(
        &self,
        key: &str,
        len: u64,
        fill: &mut dyn FnMut(&mut dyn Write) -> io::Result<()>,
    ) -> io::Result<Created> {
        let full = self.full(key)?;
        if len > OBJECT_MOST {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "{}: {key} would be {len} bytes, past an object's {OBJECT_MOST}",
                    self.name
                ),
            ));
        }
        if len <= PART_MIN {
            let len = usize::try_from(len)
                .map_err(|_| other(format!("{}: {key}: no room", self.name)))?;
            let mut f = Filled {
                bytes: Vec::new(),
                len,
            };
            f.bytes
                .try_reserve_exact(len)
                .map_err(|e| other(format!("{}: {key}: {e}", self.name)))?;
            fill(&mut f)?;
            if f.bytes.len() != len {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!(
                        "{} bytes written of an object said to hold {len}",
                        f.bytes.len()
                    ),
                ));
            }
            return self.create(key, &f.bytes);
        }
        let part = usize::try_from(part_size(len))
            .map_err(|_| other(format!("{}: {key}: no room", self.name)))?;
        let label = format!("{:016x}{:016x}", crypto::id_u64(), crypto::id_u64());
        let id = self.begin(&full, &label)?;
        let mut parts = Parts {
            b: self,
            full: &full,
            id: &id,
            buf: Vec::new(),
            part,
            etags: Vec::new(),
            taken: 0,
            len,
        };
        let done = parts
            .buf
            .try_reserve_exact(part)
            .map_err(|e| other(format!("{}: {key}: {e}", self.name)))
            .and_then(|_| fill(&mut parts))
            .and_then(|_| parts.finish())
            .and_then(|etags| self.complete(&full, &id, &etags, &label, len));
        // A completion refused leaves its upload in progress, and a failed
        // one may: aborted, but where it made the object. Aborting one an
        // earlier try completed finds none.
        // One the abort fails to end -- the store down, the credentials
        // lapsed -- is said with the abort's own error, never handed back
        // in place of the call's: it is storage alone, aborted by a line's
        // next sweep of its earlier generations, R2's seven days or an AWS
        // lifecycle rule, and a backup's object by those two alone.
        if !matches!(done, Ok(Created::Created)) {
            if let Err(e) = self.abort(&full, &id) {
                self.say(&format!(
                    "{}: {key}: its upload in parts was left in progress: {e}",
                    self.name
                ));
            }
        }
        done
    }

    fn get(&self, key: &str, most: u64, out: &mut dyn Write) -> io::Result<u64> {
        let full = self.full(key)?;
        // The patience counts the wait for credentials, as a request's.
        let mut tries = Tries::new(self);
        let read = Call::new(Kind::Read, "GET", Some(&full));
        let creds = self.credentials(&read)?;
        tries.first().map_err(|e| self.failed(&read, e))?;
        let mut fresh = false;
        let mut counted = Counted {
            out,
            n: 0,
            failed: false,
        };
        // The object a try cut off began to send: the rest is asked for by
        // its range, held to the same object by its ETag and its length --
        // the first answer's, else, where it came in chunks, the first
        // `206`'s.
        let mut etag: Option<String> = None;
        let mut total: Option<u64> = None;
        loop {
            let from = counted.n;
            let held = etag.clone();
            let mut c = Call::new(Kind::Read, "GET", Some(&full));
            if from > 0 {
                c.from = Some(from);
                c.cond = held.as_deref().map_or(Cond::None, Cond::Matches);
            }
            let left = most.saturating_sub(from);
            // Held before a byte of its body reaches the writer, whether it
            // then comes whole or is cut off.
            let check = |h: &answer::Head| fits(h, from, total, held.as_deref());
            match self.once(&c, &creds, Want::To(&mut counted, left, &check), fresh) {
                // The store's answer refused, or the caller's writer
                // failing: neither is the connection's, nor mended by
                // asking again.
                Err(f) if f.err.kind() == io::ErrorKind::InvalidData || counted.failed => {
                    return Err(self.failed(&c, f.err))
                }
                Err(f) => {
                    fresh = true;
                    // A `2xx` whose head came passed `fits`.
                    if let Some(h) = f.head.as_ref().filter(|h| (200..300).contains(&h.status)) {
                        if from == 0 {
                            etag.clone_from(&h.etag);
                            total = h.length;
                        } else if let Some(r) = h.range {
                            total.get_or_insert(r.total);
                        }
                    }
                    if counted.n > 0 && etag.is_none() {
                        return Err(
                            self.said(&c, "cut off, and its answer named no ETag to go on from")
                        );
                    }
                    tries.renew(counted.n.saturating_sub(from));
                    if !(f.nothing && tries.at_once()) {
                        tries.again(self.failed(&c, f.err), None)?;
                    }
                }
                Ok(a) => {
                    let h = &a.head;
                    match h.status {
                        200 if from == 0 => return Ok(counted.n),
                        206 if from > 0 => {
                            // `fits` held its range to reach the object's
                            // end: chunks must have brought it there.
                            let end = h.range.map_or(0, |r| r.total);
                            if counted.n != end {
                                return Err(self.said(
                                    &c,
                                    &format!(
                                        "the rest of the object ended at {} of its {end} bytes",
                                        counted.n
                                    ),
                                ));
                            }
                            return Ok(counted.n);
                        }
                        // A read cut after its last byte -- chunks ended
                        // before their end -- asked on from the object's
                        // length: `If-Match` is judged before `Range`
                        // (RFC 9110 §13.2.2), so the same object, ended.
                        416 if from > 0 && h.complete_length.is_some() => {
                            let n = h.complete_length.unwrap_or_default();
                            if n == from && total.is_none_or(|t| t == n) {
                                return Ok(from);
                            }
                            return Err(self.said(
                                &c,
                                &format!(
                                    "416: the object is {n} bytes, where {from} of it came{}",
                                    total.map(|t| format!(" of {t}")).unwrap_or_default()
                                ),
                            ));
                        }
                        _ => match self.judge(&c, &a) {
                            Judged::Later(e) => {
                                fresh = true;
                                tries.again(e, h.asks(now_secs()))?;
                            }
                            Judged::Now(e) => {
                                fresh = true;
                                if !tries.at_once() {
                                    tries.again(e, None)?;
                                }
                            }
                            Judged::Done => return Err(self.refused(&c, &a)),
                        },
                    }
                }
            }
        }
    }

    fn exists(&self, key: &str) -> io::Result<bool> {
        let full = self.full(key)?;
        let c = Call::new(Kind::Read, "HEAD", Some(&full));
        let a = self.request(&c, SMALL)?;
        match a.head.status {
            200 => Ok(true),
            404 => Ok(false),
            _ => Err(self.refused(&c, &a)),
        }
    }

    fn list(
        &self,
        prefix: &str,
        after: &str,
        each: &mut dyn FnMut(&str, u64) -> bool,
    ) -> io::Result<()> {
        let page = self.page.map_or(1000, NonZeroU16::get).to_string();
        self.walk(prefix, after, &page, each)
    }

    fn first(&self, prefix: &str) -> io::Result<Option<String>> {
        let mut found = None;
        self.walk(prefix, "", "1", &mut |k, _| {
            found = Some(k.to_string());
            false
        })?;
        Ok(found)
    }

    fn delete(&self, key: &str) -> io::Result<()> {
        let full = self.full(key)?;
        let c = Call::new(Kind::Delete, "DELETE", Some(&full));
        let a = self.request(&c, SMALL)?;
        match a.head.status {
            200 | 204 | 404 => Ok(()),
            _ => Err(self.refused(&c, &a)),
        }
    }

    fn abort_uploads(&self, prefix: &str, stale: &dyn Fn(&str) -> bool) -> io::Result<usize> {
        let whole = format!("{}{prefix}", self.root);
        let mut resume: Option<(String, String)> = None;
        let mut aborted = 0usize;
        // An abort refused is counted and the walk goes on: stopped at the
        // first, every upload listed after it stayed too, and nothing said
        // so (an outside review, 20 December 2026). One that got no answer
        // -- the store failing past the patience, no credentials -- ends
        // it, said as the others: each upload after it would spend a
        // patience more, where a takeover or a home's begin waits on the
        // sweep (its second round, 21 December 2026).
        let mut failed: Option<(usize, io::Error)> = None;
        let mut walked = 0u64;
        let mut pages = Pages::new(self.empty_most);
        let most = self.page.map(|n| n.to_string());
        loop {
            let mut query: Vec<(&str, &str)> = vec![("uploads", ""), ("prefix", &whole)];
            if let Some(n) = &most {
                query.push(("max-uploads", n));
            }
            if let Some((k, u)) = &resume {
                query.push(("key-marker", k));
                query.push(("upload-id-marker", u));
            }
            let mut c = Call::new(Kind::List, "GET", None);
            c.query = &query;
            let a = self.request(&c, xml::MAX_PAGE)?;
            if a.head.status != 200 {
                return Err(self.refused(&c, &a));
            }
            let page = xml::uploads_page(&a.body, &whole).map_err(|e| self.failed(&c, e))?;
            for (key, id) in &page.uploads {
                walked = walked.saturating_add(1);
                if walked > LISTED_MOST {
                    return Err(self.named("the listing of uploads passed its 4 194 304"));
                }
                let rel = key.get(self.root.len()..).unwrap_or_default();
                if stale(rel) {
                    let answered = self.aborted(key, id);
                    match (answered, &mut failed) {
                        (Ok(Ok(())), _) => aborted = aborted.saturating_add(1),
                        (Ok(Err(_)), Some((n, _))) => *n = n.saturating_add(1),
                        (Ok(Err(e)), None) => failed = Some((1, e)),
                        (Err(e), _) => {
                            let n = failed.map_or(0, |(n, _)| n).saturating_add(1);
                            return Err(io::Error::new(
                                e.kind(),
                                format!(
                                    "{n} of the uploads in progress to abort were not, {aborted} \
                                     were, and the walk ended at the store's failure: {e}"
                                ),
                            ));
                        }
                    }
                }
            }
            match page.next {
                None => {
                    return match failed {
                        None => Ok(aborted),
                        Some((n, first)) => Err(io::Error::new(
                            first.kind(),
                            format!(
                                "{n} of the {} uploads in progress to abort were not, the first: \
                                 {first}",
                                n.saturating_add(aborted)
                            ),
                        )),
                    }
                }
                Some(next) if resume.as_ref() == Some(&next) => {
                    return Err(self.named("the listing of uploads' next page is the page it read"))
                }
                Some(next) => {
                    pages.page(page.uploads.is_empty(), &next, self)?;
                    resume = Some(next)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_a_bucket_and_a_prefix() {
        let a = Address::parse("s3://my-bucket/a/b/").unwrap();
        assert_eq!(
            (a.bucket.as_str(), a.prefix.as_str(), a.root()),
            ("my-bucket", "a/b", "a/b/".to_string())
        );
        assert_eq!(a.url(), "s3://my-bucket/a/b");
        assert_eq!(Address::parse("s3://b.c.d").unwrap().root(), "");
        for bad in [
            "s3://",
            "s3://ab",
            "s3://Big",
            "s3://b_c",
            "http://bucket",
            "s3://bucket/a//b",
            "s3://bucket//",
        ] {
            assert!(Address::parse(bad).is_err(), "{bad}");
        }
    }

    fn creds(token: Option<&str>) -> Credentials {
        Credentials::new(
            "AKIDEXAMPLE",
            Secret::from("SECRET-MARKER"),
            token.map(Secret::from),
        )
        .unwrap()
    }

    /// A store's error words with the secret and the token taken out
    /// before they are cut: a token echoed whole, one past the message's
    /// 200 characters, one cut short by the store, and the secret.
    /// Mutation: `refused` reading the body as it came.
    #[test]
    fn a_stores_echo_of_a_secret_is_taken_out() {
        let a = Address::parse("s3://bucket/p").unwrap();
        let token = format!("TOKEN-MARKER{}", "t".repeat(600));
        let local = Some("http://127.0.0.1:9000");
        let b = Bucket::with(&a, local, None, creds(Some(&token))).unwrap();
        let c = Call::new(Kind::Put, "PUT", Some("p/k"));
        for message in [
            format!("refused: x-amz-security-token: {token} | host: 127.0.0.1"),
            format!("{} x-amz-security-token: {token}", "w".repeat(180)),
            format!("signed with SECRET-MARKER, {}...", &token[..40]),
        ] {
            let body =
                format!("<Error><Code>InvalidRequest</Code><Message>{message}</Message></Error>");
            let answer = Answer {
                head: answer::Head {
                    status: 400,
                    ..answer::Head::default()
                },
                body: body.into_bytes(),
            };
            let e = b.refused(&c, &answer).to_string();
            assert!(e.contains("400 InvalidRequest"), "{e}");
            for marker in ["TOKEN-MARK", "SECRET-MARK", "tttt"] {
                assert!(!e.contains(marker), "{e}");
            }
        }
        // A container's pair refreshed between a call's signing and its
        // answer: the pair it replaced is taken out too.
        {
            let mut h = lock(&b.keys.held);
            h.before = h.now.replace(Arc::new(creds(Some("FRESH-TOKEN"))));
        }
        let body = format!(
            "<Error><Code>InvalidRequest</Code><Message>x-amz-security-token: {token}</Message></Error>"
        );
        let answer = Answer {
            head: answer::Head {
                status: 400,
                ..answer::Head::default()
            },
            body: body.into_bytes(),
        };
        let e = b.refused(&c, &answer).to_string();
        assert!(!e.contains("TOKEN-MARK") && !e.contains("tttt"), "{e}");
        // Nothing of a secret, nothing copied.
        let plain = b"<Error><Code>SlowDown</Code></Error>";
        assert!(matches!(
            scrubbed(plain, [&b"TOKEN-MARKER"[..]].into_iter()),
            std::borrow::Cow::Borrowed(_)
        ));
    }

    #[test]
    fn an_endpoint_is_addressed_as_it_is_named() {
        let a = Address::parse("s3://bucket/p").unwrap();
        let b = Bucket::with(&a, Some("http://127.0.0.1:9000"), None, creds(None)).unwrap();
        assert!(b.end.path_style && !b.end.tls && b.end.loopback);
        assert_eq!(
            (b.end.host.as_str(), b.region.as_str()),
            ("127.0.0.1:9000", "us-east-1")
        );
        let b = Bucket::with(&a, Some("http://minio:80"), Some("auto"), creds(None)).unwrap();
        assert_eq!((b.end.host.as_str(), b.end.loopback), ("minio", false));
        // A session token never goes over plain HTTP to another machine.
        let e = Bucket::with(
            &a,
            Some("http://minio:9000"),
            None,
            creds(Some("TOKEN-MARKER")),
        )
        .unwrap_err();
        assert!(
            e.contains("session token") && !e.contains("TOKEN-MARKER"),
            "{e}"
        );
        assert!(Bucket::with(&a, Some("http://[::1]:9000"), None, creds(Some("t"))).is_ok());
        assert!(Bucket::with(&a, Some("http://h:9000/base"), None, creds(None)).is_err());
        assert!(Bucket::with(&a, Some("ftp://h"), None, creds(None)).is_err());
        assert!(Bucket::with(&a, None, None, creds(None))
            .unwrap_err()
            .contains("AWS_REGION"));
        assert!(Bucket::with(&a, Some("http://h:1"), Some("us east"), creds(None)).is_err());
        assert!(Bucket::with(
            &Address::parse("s3://a.b.c").unwrap(),
            None,
            Some("eu-west-1"),
            creds(None)
        )
        .is_err());
    }

    #[test]
    fn a_containers_credentials_are_fetched_once_due_and_never_over_plain_http_to_another() {
        // None held, or within five minutes of their expiry: fetched --
        // but not again within ten seconds of a failure.
        assert!(due(false, i64::MAX, 0, 1_000));
        assert!(!due(true, 2_000, 0, 1_000));
        assert!(!due(true, 1_300, 0, 999));
        assert!(due(true, 1_300, 0, 1_000));
        assert!(!due(true, 1_300, 1_005, 1_000));
        assert!(due(true, 1_300, 1_005, 1_005));
        let env = |n: &str| match n {
            "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI" => Some("/v2/credentials/x".to_string()),
            _ => None,
        };
        let a = Address::parse("s3://bucket/p").unwrap();
        let source = || Source::from_env(&env).unwrap();
        assert!(matches!(source(), Source::Container(_)));
        // Its token travels in a header.
        let e = Bucket::from_source(&a, Some("http://minio:9000"), None, source()).unwrap_err();
        assert!(e.contains("session token"), "{e}");
        assert!(Bucket::from_source(&a, Some("http://127.0.0.1:9000"), None, source()).is_ok());
        // A key pair in the environment is read first.
        let both = |n: &str| match n {
            "AWS_ACCESS_KEY_ID" => Some("AKID".to_string()),
            "AWS_SECRET_ACCESS_KEY" => Some("s".to_string()),
            n => env(n),
        };
        assert!(matches!(Source::from_env(&both).unwrap(), Source::Fixed(_)));
    }

    #[test]
    fn credentials_come_from_the_environment_and_print_nothing() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |n: &str| {
                pairs
                    .iter()
                    .find(|(k, _)| *k == n)
                    .map(|(_, v)| v.to_string())
            }
        };
        let c = Credentials::from_env(&env(&[
            ("AWS_ACCESS_KEY_ID", "AKID"),
            ("AWS_SECRET_ACCESS_KEY", "SECRET-MARKER"),
            ("AWS_SESSION_TOKEN", ""),
        ]))
        .unwrap();
        assert!(c.token.is_none(), "set and empty is unset");
        assert_eq!(format!("{c:?}"), "Credentials(..)");
        assert!(Credentials::from_env(&env(&[("AWS_ACCESS_KEY_ID", "AKID")])).is_err());
        assert!(Credentials::from_env(&env(&[
            ("AWS_ACCESS_KEY_ID", "A/B"),
            ("AWS_SECRET_ACCESS_KEY", "s")
        ]))
        .is_err());
        let b = Bucket::open(
            "s3://bucket",
            None,
            &env(&[
                ("AWS_ACCESS_KEY_ID", "AKID"),
                ("AWS_SECRET_ACCESS_KEY", "SECRET-MARKER"),
                ("AWS_ENDPOINT_URL", "http://127.0.0.1:1"),
                ("AWS_ENDPOINT_URL_S3", "http://127.0.0.1:2"),
            ]),
        )
        .unwrap();
        assert_eq!(b.end.dial, "127.0.0.1:2");
        assert!(!format!("{b:?}").contains("SECRET"));
    }

    #[test]
    fn parts_are_equal_and_fewer_than_ten_thousand() {
        assert_eq!(part_size(17 << 20), 16 << 20);
        assert_eq!(part_size(140 << 30), 16 << 20);
        for len in [(141u64 << 30) + 1, 1 << 40, OBJECT_MOST] {
            let p = part_size(len);
            assert_eq!(p % (1 << 20), 0);
            assert!(len.div_ceil(p) < 10_000, "{len}: {p}");
        }
    }

    /// A head is signed as the store recomputes it from the bytes sent:
    /// its headers sorted, the token signed, the room it was made with
    /// enough for all of it.
    #[test]
    fn a_head_names_what_it_signed() {
        let a = Address::parse("s3://bucket/p").unwrap();
        let b = Bucket::with(
            &a,
            Some("http://127.0.0.1:9000"),
            None,
            creds(Some("TOKEN")),
        )
        .unwrap();
        let sum = sign::payload_hash(b"x");
        let mut c = Call::new(Kind::Put, "PUT", Some("p/a b"));
        c.cond = Cond::Absent;
        c.sum = Some(&sum);
        c.body = b"x";
        c.payload = sum;
        let creds = b.keys.current(&|_| {}).unwrap();
        let head = String::from_utf8(b.head(&c, &creds)).unwrap();
        assert!(
            head.starts_with(
                "PUT /bucket/p/a%20b HTTP/1.1\r\nhost: 127.0.0.1:9000\r\nif-none-match: *\r\n"
            ),
            "{head}"
        );
        assert!(head.contains(
            "SignedHeaders=host;if-none-match;x-amz-content-sha256;x-amz-date;x-amz-meta-fennec-sum;x-amz-security-token,"
        ));
        assert!(head.ends_with("content-length: 1\r\n\r\n"));
        let list = Call::new(Kind::List, "GET", None);
        assert!(String::from_utf8(b.head(&list, &creds))
            .unwrap()
            .starts_with("GET /bucket HTTP/1.1\r\n"));
        // A key as S3 reads it: encoded once, `~` kept, a run of `/` kept as
        // it is, never normalized; `+`, `%`, `=`, `&`, `*` and UTF-8 each
        // `%XX`. Mutation: the path encoded as a query's value (`/` as
        // `%2F`), or twice (`%2520`).
        let get = Call::new(Kind::Read, "GET", Some("p/a b+c~d//e%f=g&h*\u{e9}/./x"));
        let head = String::from_utf8(b.head(&get, &creds)).unwrap();
        assert!(
            head.starts_with("GET /bucket/p/a%20b%2Bc~d//e%25f%3Dg%26h%2A%C3%A9/./x HTTP/1.1\r\n"),
            "{head}"
        );
    }

    /// A kept connection its store ended while it was kept is dropped as
    /// it is taken, the next one kept taken instead: the pool looks at each
    /// (`wire::quiet`) rather than spend the call's one try sent at once on
    /// it. The store's end is waited for as it lands, before the look.
    /// Mutation: `pooled` taking what it pops unlooked at, the ended one
    /// handed out and the live one left.
    #[test]
    fn a_kept_connection_its_store_ended_is_not_taken_again() {
        use std::net::{TcpListener, TcpStream};
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = l.local_addr().unwrap();
        let a = Address::parse("s3://bucket/p").unwrap();
        let b = Bucket::with(&a, Some(&format!("http://{at}")), None, creds(None)).unwrap();
        let kept = |tcp: TcpStream| -> Conn {
            io::BufReader::new(wire::Timed::new(dial::Stream::Plain(tcp)))
        };
        let live = TcpStream::connect(at).unwrap();
        let (_store_live, _) = l.accept().unwrap();
        let ended = TcpStream::connect(at).unwrap();
        let probe = ended.try_clone().unwrap();
        let (store_ended, _) = l.accept().unwrap();
        drop(store_ended);
        // The store's FIN has landed: a blocking peek reads its end.
        probe
            .set_read_timeout(Some(Duration::from_secs(60)))
            .unwrap();
        assert_eq!(probe.peek(&mut [0u8; 1]).unwrap(), 0);
        lock(&b.idle).push(kept(live));
        lock(&b.idle).push(kept(ended));
        let mut taken = b.pooled().expect("the live connection");
        assert!(lock(&b.idle).is_empty(), "the ended one was handed out");
        assert!(wire::quiet(&mut taken));
        assert!(b.pooled().is_none());
    }

    /// A store answering one request `status` with an `<Error>`, its
    /// `<Message>` the session token it was sent, as a store echoing a
    /// request's headers does -- a completion's `200` may carry one: its
    /// address.
    fn echoing(status: u16) -> std::net::SocketAddr {
        use std::io::{BufRead, BufReader};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = l.local_addr().unwrap();
        std::thread::spawn(move || {
            let Ok((c, _)) = l.accept() else { return };
            let mut r = BufReader::new(c);
            let mut token = String::new();
            loop {
                let mut line = String::new();
                if r.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                if let Some((name, value)) = line.split_once(':') {
                    if name.eq_ignore_ascii_case("x-amz-security-token") {
                        token = value.trim().to_string();
                    }
                }
            }
            let body = format!(
                "<Error><Code>InvalidRequest</Code><Message>x-amz-security-token: {token}</Message></Error>"
            );
            let _ = write!(
                r.get_mut(),
                "HTTP/1.1 {status} Answered\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
        });
        at
    }

    /// A call answered after two refreshes of the container's pair: the
    /// store's echo of the token it signed with is taken out, though the
    /// bucket holds neither that pair nor the one after it -- scrubbed of
    /// the pairs held alone, it went into the error (an outside review, 20
    /// December 2026). So is a completion's `200` carrying an `<Error>`,
    /// which `complete` makes a refusal. Mutations: `once` leaving a
    /// refusal's body as it came; a completion's `2xx` left unscrubbed.
    #[test]
    fn an_answer_is_scrubbed_of_the_pair_its_call_signed_with() {
        for (status, kind, method) in [(400, Kind::Put, "PUT"), (200, Kind::Complete, "POST")] {
            let at = echoing(status);
            let a = Address::parse("s3://bucket/p").unwrap();
            let b = Bucket::with(
                &a,
                Some(&format!("http://{at}")),
                None,
                creds(Some("TOKEN-C")),
            )
            .unwrap();
            {
                let mut h = lock(&b.keys.held);
                h.before = Some(Arc::new(creds(Some("TOKEN-B"))));
            }
            let signed = format!("TOKEN-A{}", "a".repeat(40));
            let c = Call::new(kind, method, Some("p/k"));
            let answer = match b.once(
                &c,
                &(Arc::new(creds(Some(&signed))), 0),
                Want::Small(SMALL),
                true,
            ) {
                Ok(a) => a,
                Err(f) => panic!("{}", f.err),
            };
            assert_eq!(answer.head.status, status);
            let e = b.refused(&c, &answer).to_string();
            assert!(
                e.contains(&format!("{status} InvalidRequest")) && e.contains("(a secret)"),
                "{e}"
            );
            assert!(!e.contains("TOKEN-A") && !e.contains("aaaa"), "{e}");
        }
    }
}
