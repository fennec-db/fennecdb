//! # fennec-http
//!
//! fennecdb's HTTP/JSON endpoint: a REST surface that needs no driver.
//! `fetch`, `curl` or any language's standard library is enough.
//!
//! ```text
//! curl 'http://127.0.0.1:8080/articles?year=gte.2024&tags=has.rust&limit=5'
//! curl -X POST http://127.0.0.1:8080/articles -d '{"title":"a","year":2024}'
//! curl -X POST http://127.0.0.1:8080/articles/near \
//!      -d '{"vector":[0.1,0.2],"limit":5,"where":"year >= 2024"}'
//! ```
//!
//! The server **shares** the database, it does not own it: it takes an
//! `Arc<RwLock<Database>>`. fennecdb is single-writer and two processes cannot
//! write to one file, so everything that writes a file -- this endpoint, a
//! replica's follower, the graph keeper, `--follow`'s mirror -- is a thread
//! of one process, `fennec-server`, which keeps the sync policy, the
//! checkpoint and the memory ceiling in one place.
//!
//! A non-loopback address wants a token. With `Config::tls` (`--tls-cert`)
//! the listener speaks HTTPS alone ([`conn`]), and what the server dials --
//! a primary, a collector -- it dials over TLS where its URL says
//! `https://` ([`dial`]); without it, a TLS terminator goes in front on an
//! open network.
//!
//! With [`Server::with_tenants`] one listener serves many databases, one
//! file each, under `/t/<tenant>/...` -- the same surface as a single file
//! below the prefix, so a client's base URL is the only thing that changes.
//! See [`tenants`] for why a file per tenant.

// No unsafe code but where a module or an item allows it, saying what for.
#![deny(unsafe_code)]

/// Writes a line to stderr and never panics. `eprintln!` panics when stderr
/// is gone -- a closed pipe, a log collector that restarted -- and a server
/// thread that dies that way while logging a sync error, or while shutting
/// down, leaves the process running and deaf to SIGTERM: the thread that
/// would have acted on the signal is the one that died. A line written
/// while a request is served ends with its id ([`request_id::log`]).
#[macro_export]
macro_rules! log {
    ($($arg:tt)*) => {{
        $crate::request_id::log(::std::format_args!($($arg)*));
    }};
}

/// The reader of stored named statements (`fennec_ql::install`), for the
/// server's binary to install before it opens its file.
pub use fennec_ql::install as install_statement_reader;

/// How a variable is read, for fennec-wire's connection string.
pub use fennec_abi::given;

pub mod accept;
pub mod access;
pub mod admin;
pub mod api;
pub mod audit;
pub mod calls;
pub mod cdc;
pub mod conditional;
pub mod conn;
pub mod cors;
pub mod crypto;
pub mod dial;
pub mod digest;
pub mod gzip;
pub mod held;
pub mod hooks;
pub mod http;
pub mod idempotent;
pub mod instance;
pub mod lease;
pub mod link;
pub mod mcp;
pub mod metrics;
pub mod node_stream;
pub mod objects;
pub mod openapi;
pub mod quota;
pub mod rate;
pub mod replication;
pub mod request_id;
pub mod schedule;
pub mod sse;
pub mod statements;
pub mod studio;
pub mod sweep;
pub mod tenant_hooks;
pub mod tenants;
#[cfg(feature = "test-clock")]
pub mod test_clock;
pub mod timing;
pub mod trace;
pub mod waits;
pub mod warm;

use access::Who;
use fennec_core::engine::Compares;
use fennec_core::prelude::*;
use http::{Method, Request, Response};
use replication::Replication;
use sse::Hub;
use std::io::BufReader;
use std::net::{TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, RwLock};
use std::time::Duration;
use tenants::Tenants;

/// Stack of a connection's thread. `thread::spawn`'s default is 2 MiB; the
/// deepest statement the server takes -- its trees at most
/// `fennec_core::query::MAX_EXPR_DEPTH` levels however they were made, 8
/// `lookup`s and 4 inner `get`s around 507 calls -- needs 1 511 KiB to be
/// read and answered in release, `Statement::clone` 567, and five times as
/// much in a debug build (8 086 KiB). So the default would leave 1.3x in
/// release and fall short in a debug build -- and a stack overflow is not
/// a catchable panic but an `abort` of the process: a single deep query
/// would take the whole server down. 8 MiB leaves five times what a
/// release build needs (docs/design/crates.md#limits). It is *virtual*
/// space; untouched pages are never resident (measured: RSS 5.2 MB over
/// 100 idle connections, ~36 KiB a connection, whatever the stack).
const CONNECTION_STACK: usize = 8 << 20;

/// `--http-max-answer-bytes`'s default, 256 MiB: a read's answer past it is
/// refused 413, never cut (docs/design/http.md#an-answers-ceiling). An
/// answer is built whole before it goes, and a `get` with no `limit` over
/// a large collection built all of it, each request in flight its own.
/// Measured: 10 000 records of ten 100-byte fields are 10.8 MiB of JSON,
/// 100 000 of them 108 MiB; `near`'s 10 000 rows 0.4 MiB without their
/// vectors, 45 MiB with 384 dimensions, 91 MiB with 768 and 183 MiB with
/// 1 536. 256 MiB refuses none of these, the largest answers a client
/// asks for in one piece; past it is an export, which pages.
pub const MAX_ANSWER_BYTES: usize = 256 << 20;

/// The values a request reads into ([`Config::max_values`]), and a query
/// across tenants at the router (`fennec_shard`'s fan-out).
pub const MAX_VALUES: usize = 4 << 20;

#[derive(Clone)]
pub struct Config {
    pub addr: String,
    /// When set, every request requires `Authorization: Bearer <token>`.
    pub token: Option<String>,
    /// The `Access-Control-Allow-Origin` value (`*` or a single origin).
    /// With `None` no CORS header is sent at all -- non-browser clients are
    /// unaffected.
    pub cors: Option<String>,
    /// Turns off the write endpoints: for a read API open to the public net.
    pub read_only: bool,
    /// Set for a request its client marked as a read (`Fennec-Read:
    /// replica`), which runs read-only: its writes are refused in words
    /// that say why ([`read_only_refused`]) rather than as a server taking
    /// none. Never set on a server's own configuration.
    pub marked: bool,
    /// Set for a tenant's request its freeze or its lapsed lease runs
    /// read-only ([`handle_admitted`]), whose refused write is told to come
    /// back (503): a call is refused so before it is judged, since the
    /// definitions it would be judged by are this copy's, which a failover
    /// may have left behind -- the new primary's may hold a statement this
    /// copy answers 404 for. Never set on a server's own configuration.
    pub come_back: bool,
    /// Binding outside loopback without auth is refused: the data would be open
    /// to the network, over TLS or not.
    pub insecure: bool,
    /// Ceiling on concurrent connections (0 = unlimited). Every connection is
    /// a thread. A single database's subscriptions are not among them once
    /// they stream: `max_streams` counts those apart, unless it is 0. A
    /// tenant node's are, since its `max_streams` is each tenant's.
    pub max_connections: usize,
    /// Request body ceiling. Bulk `put` bodies can be large, but leaving it
    /// uncapped hands memory to the client.
    pub max_body: usize,
    /// The values a request reads into -- each JSON value, token and
    /// expression of its statements one, a vector's `f32`s one in eight --
    /// before it is refused 413, nothing run
    /// ([`fennec_core::engine::Values`]): 4 Mi, one a 16 bytes of
    /// `max_body`'s 64 MiB, 128 MiB of 32-byte values, where a body of
    /// `[0,0,..]` was 1.07 GiB as parameters and past 3 GiB as a `json`
    /// field's (docs/design/http.md#a-bodys-values). No flag: a test sets
    /// it. 0 bounds nothing.
    pub max_values: usize,
    /// `--http-max-answer-bytes`: the most bytes a read's answer holds,
    /// counted as it is written and refused 413 past it, never cut
    /// ([`MAX_ANSWER_BYTES`]); `usize::MAX` for no ceiling.
    pub max_answer_bytes: usize,
    /// Silence ceiling while waiting for the next request on a keep-alive connection.
    pub idle_timeout: Option<Duration>,
    /// `--header-timeout`: a request's time from its first byte, head and
    /// body, and a second more for every [`conn::MIN_RATE`] bytes that came
    /// ([`conn::Paced`]). `None`: no bound but the idle timeout's on each
    /// read.
    pub header_timeout: Option<Duration>,
    /// `--write-timeout`: the longest one write of an answer waits for its
    /// client to take any of it ([`conn::WRITE_TIMEOUT`]): the write that
    /// filled the socket's buffers returns what went in, the next, taking
    /// nothing, fails and ends the connection -- a client that never reads
    /// holds its thread and its `--max-connections` slot twice this at
    /// most. A stream's is `stream_write_timeout`. `None`: for ever.
    pub write_timeout: Option<Duration>,
    /// `sync` after every write (the equivalent of fennec-server's `--sync always`).
    pub sync_on_write: bool,
    /// How long a write's `Idempotency-Key` and answer are kept.
    pub idempotency_ttl: Duration,
    /// Ceiling on concurrent **subscriptions** (0 = unlimited), a database's:
    /// on a tenant node each tenant's.
    ///
    /// Counted apart from ordinary requests. Subscriptions are long lived and
    /// each holds a thread; sharing a single ceiling would let
    /// `max_connections` subscribers close the server to ordinary requests.
    /// So a single database's subscription gives back its connection's
    /// place under `max_connections` as it takes its own here
    /// ([`sse::serve`]): its threads are `max_connections` and this at most.
    /// At 0 a subscription keeps its place under `max_connections`, the one
    /// ceiling left to bound its thread. A tenant's keeps both -- a node's
    /// tenants are many, and `max_connections` is the one bound on all of
    /// their threads -- each tenant's share of them held by its quota of
    /// streams ([`quota::shared`]).
    pub max_streams: usize,
    /// Interval of the keep-alive line when nothing happens on a subscription.
    /// Proxies and NAT tables drop silent connections.
    pub stream_keepalive: Duration,
    /// Stall ceiling while writing to a subscriber. A client that does not
    /// read must not hold a thread forever.
    pub stream_write_timeout: Duration,
    /// `--http-gzip`: an answer this many bytes or more goes as gzip to a
    /// client that takes it ([`gzip::encode`]), a stream's events too
    /// ([`gzip::Stream`]); `None` (`off`), never.
    pub gzip: Option<usize>,
    /// `--http-gzip-local`: a client on this host or a private network
    /// ([`gzip::local`]) is answered in gzip too: behind a load balancer
    /// that does not compress, or over a slow private link.
    pub gzip_local: bool,
    /// Entry count of the change ring: how far behind a subscriber may fall.
    /// On overflow the subscriber is reseeded.
    pub change_capacity: usize,
    /// `--call-max-rows`: the rows a named statement's call may examine
    /// (`Database::set_call_max_rows`).
    pub call_max_rows: usize,
    /// `--call-rate`: the calls a second one scoped caller makes, 0 for no
    /// bound ([`calls::admitted`]).
    pub call_rate: u32,
    /// `--request-rate`: the requests a second one scoped caller makes of
    /// a database, every route counted, 0 for no bound ([`rate::admitted`]).
    pub request_rate: u32,
    /// `--request-max-rows`: the rows one request of a scoped token may
    /// examine, a `/batch`'s statements together, 0 for no bound
    /// ([`examined`]); a call's body is held to `call_max_rows` instead.
    pub request_max_rows: usize,
    /// Token for `/_admin/` (tenant mode only). Without it the admin
    /// endpoints are off.
    pub admin_token: Option<String>,
    /// Body ceiling for `PUT /_admin/tenants/<t>/file`: an image is the
    /// whole tenant, far past what a data request needs.
    pub max_import: usize,
    /// JSON Web Tokens and the policy they are held to; see [`access`].
    pub access: Option<Arc<access::Access>>,
    /// Data footprint ceiling in bytes (0 = off): fennec-server's
    /// `--max-memory`, held on every write; see [`over_ceiling`].
    pub max_memory: usize,
    /// What a router marks the requests it forwards with, of either class
    /// of listener ([`audit::router_marks`]): made from `admin_token` on a
    /// tenant node, which a router reaches with it. A request bearing one
    /// is waited out at the router after a refusal, keyed by the client it
    /// names; and on a node asking no token answered only where it is the
    /// mark of a router on loopback alone, or under `--insecure`
    /// ([`open_refusal`]).
    pub router_mark: Option<Arc<audit::RouterMarks>>,
    /// The studio's files, served under `/_studio/` (`--studio`); `None`
    /// answers that path 404.
    pub studio: Option<Arc<studio::Studio>>,
    /// The MCP endpoint, `POST /_mcp`, and what its tools may do (`--mcp`);
    /// `None` answers that path 404.
    pub mcp: Option<Arc<mcp::Options>>,
    /// HTTPS alone on this listener (`--tls-cert`, `--tls-key`): every
    /// connection's handshake on its own thread ([`conn`]); `None`, plain
    /// HTTP.
    pub tls: Option<Arc<conn::Tls>>,
    /// The webhook consumers' hooks and their secrets (`--hooks`), whose
    /// events `POST /_hooks/<name>` takes ([`hooks`]); `None`, no such
    /// route: `/_hooks/` asks for a token as every unknown path does. A
    /// file's server's: a node of tenants keeps each tenant's beside its
    /// file ([`tenant_hooks`]) and takes its events at
    /// `/t/<tenant>/_hooks/<name>`.
    pub hooks: Option<Arc<hooks::Hooks>>,
    /// Serving a node's tenants ([`Server::with_tenants`]): a tenant's
    /// hooks are its own, and a definition says nothing of a hooks file.
    pub tenants: bool,
    /// A file's home in a bucket (`--archive-to s3://`), whose lease every
    /// request and answer is held to ([`handle_home`]); `None` asks
    /// nothing.
    pub home: Option<Arc<dyn Home>>,
}

impl Config {
    /// The config with an empty token taken for none. Every check reads a
    /// request carrying no `Authorization` as the empty token, so an empty
    /// one configured -- a variable set and left empty, a flag given "" --
    /// let in whoever sent none (`/_admin/` did, and the router mark made
    /// of it was anyone's to make). Taken for none, a server asks for none
    /// on loopback and refuses an address past it, as with no token at all.
    fn settled(mut self) -> Config {
        self.token = self.token.filter(|t| !t.is_empty());
        self.admin_token = self.admin_token.filter(|t| !t.is_empty());
        self
    }
}

impl Default for Config {
    fn default() -> Config {
        Config {
            addr: "127.0.0.1:8080".into(),
            token: None,
            cors: None,
            read_only: false,
            marked: false,
            come_back: false,
            insecure: false,
            max_connections: 100,
            max_body: 64 << 20,
            max_values: MAX_VALUES,
            max_answer_bytes: MAX_ANSWER_BYTES,
            idle_timeout: Some(Duration::from_secs(60)),
            header_timeout: Some(conn::HEADER_TIMEOUT),
            write_timeout: Some(conn::WRITE_TIMEOUT),
            sync_on_write: false,
            idempotency_ttl: Duration::from_secs(24 * 3600),
            max_streams: 64,
            stream_keepalive: Duration::from_secs(20),
            stream_write_timeout: Duration::from_secs(30),
            gzip: Some(gzip::MIN_BYTES),
            gzip_local: false,
            change_capacity: fennec_core::changes::DEFAULT_CAPACITY,
            call_max_rows: fennec_core::named::CALL_MAX_ROWS,
            call_rate: calls::CALL_RATE,
            request_rate: rate::REQUEST_RATE,
            request_max_rows: fennec_core::named::REQUEST_MAX_ROWS,
            admin_token: None,
            max_import: 1 << 30,
            access: None,
            max_memory: 0,
            router_mark: None,
            studio: None,
            mcp: None,
            tls: None,
            hooks: None,
            tenants: false,
            home: None,
        }
    }
}

pub struct Server {
    backend: Backend,
    cfg: Arc<Config>,
    live: Arc<AtomicUsize>,
    /// The connections' threads a test has fail ([`Server::fail_spawns`]).
    fail_spawns: accept::FailSpawns,
}

#[derive(Clone)]
enum Backend {
    Single {
        db: Arc<RwLock<Database>>,
        hub: Arc<Hub>,
        /// Feeding replicas, following a primary, or both; see
        /// [`replication`].
        repl: Option<Arc<Replication>>,
    },
    Tenants(Arc<Tenants>),
    /// `--metrics <address>`: `/_metrics` and nothing else, for a server
    /// whose data is served on another address.
    Metrics {
        db: Arc<RwLock<Database>>,
        repl: Option<Arc<Replication>>,
    },
}

impl Server {
    /// Builds the server and attaches itself to the database as a **watcher**:
    /// from then on every write -- whether it comes from HTTP or from
    /// `fennec-server` -- wakes the waiting subscriptions. One process, one writer,
    /// one wake-up point.
    pub fn new(db: Arc<RwLock<Database>>, cfg: Config) -> Server {
        // What a tenant opened, an image adopted and a replica's apply read
        // each named statement back with.
        fennec_ql::install();
        let cfg = cfg.settled();
        let hub = Hub::new();
        {
            let mut guard = db.write().unwrap_or_else(|e| e.into_inner());
            guard.set_watcher(Arc::clone(&hub) as Arc<dyn Watcher>);
            guard.set_change_capacity(cfg.change_capacity);
            guard.set_call_max_rows(cfg.call_max_rows);
            if cfg.access.is_some() {
                // Once per database: a second server over it finds it there.
                let _ = guard.install_plugin(&access::CheckPlugin);
            }
            calls::log_unheld(cfg.access.as_deref(), &guard, None);
            calls::log_miskinded(&guard, None);
            hooks::log_unheld(cfg.hooks.as_deref(), &guard);
            // The listings' `armed`: whether the hooks file names a hook,
            // and so holds its secret -- read once, at the start, as the
            // file is. With none, every hook is unarmed, as told nothing.
            if let Some(hooks) = &cfg.hooks {
                let hooks = Arc::clone(hooks);
                guard.arm_hooks(Arc::new(move |h| hooks.get(h).is_some()));
            }
        }
        Server {
            backend: Backend::Single {
                db,
                hub,
                repl: None,
            },
            cfg: Arc::new(cfg),
            live: Arc::new(AtomicUsize::new(0)),
            fail_spawns: Default::default(),
        }
    }

    /// Serves `/_replication` for a single database: the stream replicas
    /// are fed from, the status, and a replica's promotion. That path is
    /// then this server's -- a collection named `_replication` is not
    /// reachable over HTTP while it is.
    pub fn with_replication(mut self, repl: Arc<Replication>) -> Server {
        // A hook's 2xx waits for a replica a promotion could take its event
        // from to have been sent it ([`hooks`]).
        if let (Some(h), Some(feed)) = (&self.cfg.hooks, repl.feed()) {
            h.send_from(feed);
        }
        if let Backend::Single { repl: slot, .. } = &mut self.backend {
            *slot = Some(repl);
        }
        self
    }

    /// One database per tenant under `/t/<tenant>/`, plus `/_admin/`. Each
    /// tenant gets its own watcher as it is opened.
    pub fn with_tenants(tenants: Arc<Tenants>, cfg: Config) -> Server {
        // As [`Server::new`]: a node built as a library -- a test's, a
        // bench's -- read every tenant's statements as text that did not
        // read, each marked broken, where `fennec-server`'s own main had
        // installed the reader.
        fennec_ql::install();
        let mut cfg = cfg.settled();
        if cfg.router_mark.is_none() {
            cfg.router_mark =
                (cfg.admin_token.as_deref()).map(|t| Arc::new(audit::router_marks(t)));
        }
        // A tenant's hooks are its file's, kept beside it and set through
        // `/_admin/` ([`tenant_hooks`]): a node reads no hooks file, and
        // `fennec-server` refuses `--hooks` with `--dir`.
        cfg.hooks = None;
        cfg.tenants = true;
        tenants.hooks().set_max_body(cfg.max_body);
        if cfg.access.is_some() {
            tenants.check_scoped_writes();
        }
        tenants.set_calls(cfg.call_max_rows, cfg.access.clone());
        tenants.shared();
        Server {
            backend: Backend::Tenants(tenants),
            cfg: Arc::new(cfg),
            live: Arc::new(AtomicUsize::new(0)),
            fail_spawns: Default::default(),
        }
    }

    /// A listener that answers `/_metrics` and nothing else. Unlike
    /// [`Server::new`] it leaves the database's watcher alone: a second
    /// watcher would take the wake-ups from the subscriptions of the HTTP
    /// endpoint serving the same database.
    pub fn metrics_only(
        db: Arc<RwLock<Database>>,
        repl: Option<Arc<Replication>>,
        cfg: Config,
    ) -> Server {
        Server {
            backend: Backend::Metrics { db, repl },
            cfg: Arc::new(cfg.settled()),
            live: Arc::new(AtomicUsize::new(0)),
            fail_spawns: Default::default(),
        }
    }

    /// Number of live subscriptions (for measurement and tests). Single
    /// database only; a tenant's streams are counted on its own hub.
    pub fn live_streams(&self) -> usize {
        match &self.backend {
            Backend::Single { hub, .. } => hub.live(),
            Backend::Tenants(_) | Backend::Metrics { .. } => 0,
        }
    }

    /// How many requests wait on a single database for a write they were
    /// sent after (`Fennec-After`, [`sse::Hub::after_waiting`]); a tenant's
    /// are its hub's.
    pub fn after_waiting(&self) -> usize {
        match &self.backend {
            Backend::Single { hub, .. } => hub.after_waiting(),
            Backend::Tenants(_) | Backend::Metrics { .. } => 0,
        }
    }

    /// What the writes held on a single database (`Fennec-Wait`) did.
    pub fn waits(&self) -> waits::Stats {
        match &self.backend {
            Backend::Single { hub, .. } => hub.waits().stats(),
            Backend::Tenants(_) | Backend::Metrics { .. } => waits::Stats {
                held: 0,
                looks: 0,
                runs: 0,
                picks: 0,
                epoch: 0,
            },
        }
    }

    /// Opens the listener. A non-loopback address is not accepted without a
    /// token unless `--insecure` is given ([`exposed`]), judged of the
    /// addresses it is bound on, its name looked up once ([`Listen`]).
    pub fn bind(&self) -> std::io::Result<TcpListener> {
        let metrics = matches!(self.backend, Backend::Metrics { .. });
        let listen = Listen::look_up(&self.cfg.addr);
        if let Some(refused) = exposed(&self.cfg, metrics, &listen) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                refused,
            ));
        }
        listen.bind()
    }

    pub fn serve(&self) -> std::io::Result<()> {
        let listener = self.bind()?;
        self.serve_on(listener)
    }

    pub fn serve_on(&self, listener: TcpListener) -> std::io::Result<()> {
        metrics::started();
        let auth = if self.cfg.token.is_some() || self.cfg.admin_token.is_some() {
            "token"
        } else {
            "no auth"
        };
        // `https://` where it speaks TLS alone: a harness finds the
        // server, and its scheme, by this line.
        let scheme = conn::scheme(self.cfg.tls.as_deref());
        if matches!(self.backend, Backend::Metrics { .. }) {
            crate::log!(
                "metrics on: {scheme}://{}/_metrics  [{auth}]",
                listener.local_addr()?
            );
        } else {
            crate::log!(
                "fennec-http {} listening on: {scheme}://{}  [{}{}]",
                fennec_core::VERSION,
                listener.local_addr()?,
                match (&self.cfg.token, &self.cfg.access) {
                    (Some(_), _) => "token",
                    // Tokens it verifies itself, and no open door.
                    (None, Some(_)) => "jwt",
                    (None, None) => "no auth",
                },
                if self.cfg.read_only {
                    ", read only"
                } else {
                    ""
                },
            );
        }

        // The thread a refused connection is held on, made now: at the
        // thread limit it could not be made, and every refusal would close
        // its connection as it answered it (`accept::refuse`). And a listen
        // queue past std's 128, which a burst of reconnecting clients
        // overflowed.
        accept::ready();
        accept::widen(&listener);
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            let Some(slot) = accept::Slot::take(&self.live, self.cfg.max_connections) else {
                // Told with the CORS headers as every other answer is: a
                // page on another origin read a refusal without them as
                // the network failing.
                let why = accept::Refusal::Ceiling;
                match self.cfg.tls {
                    // No handshake on this thread: an alert in the clear.
                    Some(_) => accept::refuse_tls(stream, why),
                    None => {
                        let answer = Response::retry_after(503, "too many connections", 1);
                        accept::refuse(stream, cors(answer, &self.cfg), why);
                    }
                }
                continue;
            };

            let backend = self.backend.clone();
            let cfg = Arc::clone(&self.cfg);
            // The pair the files hold now, handed to the connection's
            // thread, so no handshake waits on a look: a look at them,
            // once a second at most, is begun here on a thread of its own
            // and waited for `LOOK_WITHIN` at most
            // (docs/design/http.md#renewal). Nothing where it is plain.
            let tls = self.cfg.tls.as_deref().map(conn::Tls::served);
            let builder = std::thread::Builder::new()
                .name("fennec-http".into())
                .stack_size(CONNECTION_STACK);
            let spawned = accept::spawn(builder, stream, &self.fail_spawns, move |stream| {
                serve_connection(stream, slot, tls, &backend, &cfg);
            });
            // No thread: answered as the ceiling answers, where it was
            // closed unanswered (`accept`'s comment). Its slot went with the
            // closure that could not run.
            if let Err(unserved) = spawned {
                let answer = self
                    .cfg
                    .tls
                    .is_none()
                    .then(|| cors(Response::retry_after(503, accept::NO_THREAD, 1), &self.cfg));
                accept::no_thread(unserved, answer, "fennec_connections_refused_total");
            }
        }
        Ok(())
    }

    /// Has the next connections' threads fail to be made, as at the
    /// system's thread limit ([`accept::FailSpawns`]): a test's.
    #[doc(hidden)]
    pub fn fail_spawns(&self) -> accept::FailSpawns {
        self.fail_spawns.clone()
    }
}

/// Who a request is: the server's token is everything, a JSON Web Token
/// what its rules allow, and with neither configured, anyone is everything.
/// An `Err` is the refusal to send.
///
/// It stands apart from `handle` because of the subscription path: that path
/// produces no response and takes the connection over -- but it cannot skip
/// authentication.
/// `--request-max-rows`: the rows the statements of a scoped token's
/// request examine on this thread, a `/batch`'s together, held until the
/// guard is dropped and refused 400 past them, never cut
/// ([`fennec_core::engine::examined_at_most`]). Taken once its token is
/// verified -- by [`handle_for`] for every route under it, by an MCP tool
/// call ([`mcp`]) and a subscription's seed ([`sse::serve`]) -- and held to
/// its answer. The server's token and a server that asks for none are held
/// to nothing, as `--request-rate` holds them: the operator's studio,
/// migrations and analytics run with it.
pub(crate) fn examined(cfg: &Config, who: &Who) -> fennec_core::engine::Examined {
    fennec_core::engine::examined_at_most(match who {
        Who::Scoped(_) => cfg.request_max_rows,
        Who::Full => 0,
    })
}

/// The token `req` carries, checked. `db`, where the request runs in one
/// (`handle`, MCP's endpoint, a subscription, `/_whoami`), is what a scoped
/// token's writes charge the runs of the statements bound to them to,
/// beside `--call-rate` (`calls::Runs`): in the scope, made for this
/// request alone. It is also where the request is charged to its caller's
/// `--request-rate`, once, as its token is verified and before anything of
/// it runs ([`rate::admitted`]): a check asked again with no database --
/// a tenant's binding, a `Fennec-After` request's before its wait --
/// charges nothing.
fn authenticate(
    cfg: &Config,
    req: &Request,
    db: Option<&Arc<RwLock<Database>>>,
) -> std::result::Result<Who, Response> {
    let given = req
        .header("authorization")
        .and_then(|v| v.strip_prefix("Bearer "));
    // The audit line names the check that failed -- one of the server's own
    // texts, never a value of the token. A token past its `exp` is told so
    // by a code as well (`token_expired`), which no other refusal carries:
    // a client refreshes at it without a second thought, and asks its
    // issuer at the others, which a fresh token may or may not cure.
    // A refusal is counted as a guess at the server's token where the value
    // could have been it, and as a JWT's otherwise: a good JWT starts the
    // JWTs' count alone (`audit::Kind`), so its holder guessing the
    // server's token waits the doubled waits. A value shaped as a JWT --
    // two dots -- equals no token not so shaped, and is a JWT's guess
    // unless the token has two dots too; none at all guesses nothing.
    let refused_kind = |given: Option<&str>| {
        let shaped = |s: &str| s.matches('.').count() == 2;
        match (&cfg.token, given) {
            _ if cfg.access.is_none() => audit::Kind::Token,
            (Some(t), Some(g)) if !shaped(g) || shaped(t) => audit::Kind::Token,
            _ => audit::Kind::Jwt,
        }
    };
    let refuse = |why: &'static str| {
        audit::refusal(why);
        audit::refused_as(refused_kind(given));
        match access::refusal_code(why) {
            Some(code) => Response::coded(401, why, code),
            None => Response::error(401, why),
        }
        .header("WWW-Authenticate", "Bearer")
    };
    if let (Some(token), Some(given)) = (&cfg.token, given) {
        if crypto::ct_eq(given.as_bytes(), token.as_bytes()) {
            audit::verified();
            return Ok(Who::Full);
        }
    }
    if let (Some(access), Some(given)) = (&cfg.access, given) {
        if given.matches('.').count() == 2 {
            // The clock a token is minted by too, which a simulation hands
            // the thread ([`access::unix_now`]).
            return match access.scope(given, access::unix_now()) {
                Ok(mut scope) => {
                    audit::verified_jwt();
                    if let Some(db) = db {
                        scope.charge(calls::Runs::to(cfg.call_rate, db));
                        if let Some(refused) = rate::admitted(cfg.request_rate, db, &scope) {
                            return Err(refused);
                        }
                    }
                    Ok(Who::Scoped(Arc::new(scope)))
                }
                Err(why) => Err(refuse(why)),
            };
        }
    }
    // Open: everyone is everything, and no token was verified -- a server
    // that asks for none may still hold an admin, a replication or a
    // scrape's token, whose guesses this must not forgive.
    if cfg.token.is_none() && cfg.access.is_none() {
        return Ok(Who::Full);
    }
    Err(refuse("invalid or missing token"))
}

/// [`authenticate`] for a subscription a simulation opens (`--cfg
/// fennec_sim`, which no release is built with): its stream has no
/// connection's loop to ask it before the stream's step, as the loop asks
/// it before [`sse::serve`], and [`sse::Opened::open`] takes the caller.
#[cfg(fennec_sim)]
#[doc(hidden)]
pub fn caller(
    cfg: &Config,
    req: &Request,
    db: &Arc<RwLock<Database>>,
) -> std::result::Result<Who, Response> {
    authenticate(cfg, req, Some(db))
}

/// `GET /_whoami`: who the server takes the request's token for -- `open`
/// on a server that asks for none, `full` for its own token, `scoped` for a
/// JSON Web Token, with the rules that apply to it (`Scope::summary_into`)
/// -- and where it was asked: a single database, a tenant node's root, or a
/// tenant under it. A client shows a person what their token may do before
/// they find out by a refusal; it grants nothing, and a token the server
/// refuses is answered as everywhere else. A scoped token's `calls` are
/// asked of `db`, the database there, under its read lock; a node's root
/// has none.
fn whoami(
    cfg: &Config,
    req: &Request,
    node: &str,
    tenant: Option<&str>,
    db: Option<&Arc<RwLock<Database>>>,
) -> Response {
    if !matches!(req.method, Method::Get | Method::Head) {
        return Response::error(405, "/_whoami is read with GET");
    }
    let who = match authenticate(cfg, req, db) {
        Ok(who) => who,
        Err(deny) => return deny,
    };
    let mut out = String::from("{\"node\":");
    fennec_core::json::escape_into(&mut out, node);
    out.push_str(",\"tenant\":");
    match tenant {
        Some(t) => fennec_core::json::escape_into(&mut out, t),
        None => out.push_str("null"),
    }
    out.push_str(",\"read_only\":");
    out.push_str(if cfg.read_only { "true" } else { "false" });
    out.push_str(",\"kind\":");
    match &who {
        Who::Full if cfg.token.is_none() && cfg.access.is_none() => out.push_str("\"open\""),
        Who::Full => out.push_str("\"full\""),
        Who::Scoped(scope) => {
            out.push_str("\"scoped\",");
            let held = db.map(|db| held::read(db));
            scope.summary_into(&mut out, held.as_deref());
        }
    }
    out.push('}');
    Response::json(200, out)
}

/// Whether `req` may read what every statement cost where it is sent: what
/// reads the data there without a scope, or the admin token. A JWT's user
/// is held to its rows, and the statements name every collection.
fn full(cfg: &Config, req: &Request) -> bool {
    matches!(authenticate(cfg, req, None), Ok(Who::Full)) || metrics::allowed(cfg, req, true)
}

/// The statement as `who` may run it, and in `mask` what its answer must
/// not show `who` (`access::Mask`, [`shown`]): `None` but where a rule
/// names the fields a read shows. The server's token runs it as sent, but
/// for one making, changing or writing a collection of the server's own
/// (`access::own_refused`), which it reads alone.
fn scoped(
    who: &Who,
    stmt: Statement,
    params: &[Value],
    mask: &mut Option<access::Mask>,
) -> fennec_core::error::Result<Statement> {
    match who.scope() {
        None => access::own_refused(&stmt).map(|_| stmt),
        // A parameter's documents written in, each held to the rules.
        Some(scope) => scope.rewrite_with(stmt.with_documents(params)?, params, mask),
    }
}

/// A statement as its writer sent it, which [`kinds_held`] asks, and what its
/// text compares.
enum Sent<S> {
    /// One that compares nothing, as a `put` does not: nothing.
    Unasked,
    /// The server's token's, which runs as it was sent.
    Same(Compares),
    /// A scoped token's, kept before its rules were joined to it.
    Kept(Compares, S),
}

/// A `/batch`'s lines as they were sent: none where none compares anything.
type SentLines = Vec<Sent<Arc<Statement>>>;

impl<S> Sent<S> {
    /// What its text compares.
    fn compares(&self) -> Compares {
        match self {
            Sent::Unasked => Compares::default(),
            Sent::Same(text) | Sent::Kept(text, _) => *text,
        }
    }
}

/// What is sent, before a token's rules are joined to it: what its text
/// `compares`, and what to keep of it where that is anything.
#[inline]
fn as_sent<S>(who: &Who, compares: Compares, kept: impl FnOnce() -> S) -> Sent<S> {
    match who.scope() {
        _ if !compares.any() => Sent::Unasked,
        None => Sent::Same(compares),
        Some(_) => Sent::Kept(compares, kept()),
    }
}

/// `stmt`, about to run, held to the kinds of the fields its writer compared
/// (`Database::kinds_settled`): asked of it as it was `sent`, since a token's
/// rules are joined to it as literals that hold a claim to its kind by the
/// order between kinds, and once those rules let it through, since a refusal
/// before them would tell the token of a field they withhold.
#[inline]
fn kinds_held<S: std::borrow::Borrow<Statement>>(
    db: &Database,
    sent: &Sent<S>,
    stmt: &Statement,
    params: &[Value],
) -> fennec_core::error::Result<()> {
    match sent {
        Sent::Unasked => Ok(()),
        Sent::Same(text) => db.kinds_settled(*text, stmt, params),
        Sent::Kept(text, sent) => db.kinds_settled(*text, sent.borrow(), params),
    }
}

/// [`kinds_held`] of line `at` of a `/batch`.
fn line_held(
    db: &Database,
    sent: &SentLines,
    at: usize,
    (stmt, params): (&Statement, &[Value]),
) -> fennec_core::error::Result<()> {
    match sent.get(at) {
        Some(sent) => kinds_held(db, sent, stmt, params),
        None => Ok(()),
    }
}

/// The statement as `who` may run it over `db`, under the lock the caller
/// holds on it, its mask in `mask` as [`scoped`] gives it, and the token
/// its writes are checked and its rows shown as: where a rule of the token
/// reads another collection, that rule answered there first
/// ([`access::Scope::bound`]), so that the statement holds its list as the
/// engine reads any `in`, [`access::within`] tests a document by it and a
/// row is masked by it -- unanswered, a rule's filter admits no row it is
/// asked of alone. `None` for every other token, whose path is [`scoped`]'s.
fn scoped_under(
    who: &Who,
    db: &Database,
    stmt: Statement,
    params: &[Value],
    mask: &mut Option<access::Mask>,
) -> fennec_core::error::Result<(Statement, Option<Who>)> {
    match who.scope() {
        Some(scope) if who.reaches_out() => {
            let stmt = stmt.with_documents(params)?;
            let bound = Arc::new(scope.bound(db, &[&stmt])?);
            let stmt = bound.rewrite_with(stmt, params, mask)?;
            Ok((stmt, Some(Who::Scoped(bound))))
        }
        _ => Ok((scoped(who, stmt, params, mask)?, None)),
    }
}

/// `stmt`, what a REST request was routed to, made what `who` may run over
/// `db` ([`scoped_under`]) where it stands: handed over and back, its 800
/// bytes were copied twice a request of the server's token, which runs it as
/// it is. Its kinds are asked where it `compares` anything it says in FennecQL
/// ([`kinds_held`]). The token its writes are checked as, as
/// [`scoped_under`] gives it; a refusal comes with whether it is read from
/// what the database holds.
fn rest_scoped(
    who: &Who,
    db: &Database,
    (stmt, compares): (&mut Statement, Compares),
    mask: &mut Option<access::Mask>,
) -> std::result::Result<Option<Who>, (Error, bool)> {
    let asked = |stmt: &Statement| {
        let held = db.kinds_settled(compares, stmt, &[]);
        held.map_err(|e| (e, true))
    };
    if who.scope().is_none() {
        access::own_refused(stmt).map_err(|e| (e, false))?;
        asked(stmt)?;
        return Ok(None);
    }
    // As its writer sent it, kept before the rules are joined to it.
    let sent = compares.any().then(|| Box::new(stmt.clone()));
    let unscoped = std::mem::replace(stmt, Statement::ListCollections);
    match scoped_under(who, db, unscoped, &[], mask) {
        Ok((scoped, bound)) => {
            *stmt = scoped;
            if let Some(sent) = &sent {
                asked(sent)?;
            }
            Ok(bound)
        }
        // A token's own rules -- a field a rule withholds (403), a write
        // outside them -- read nothing of the database; one whose rules
        // read another collection read that.
        Err(e) => {
            let read = who.reaches_out() && read_from_writes(&e);
            Err((e, read))
        }
    }
}

/// A write of a token whose rules read other collections, under the write
/// lock on `db`: held to those rules as they answer now
/// ([`scoped_under`]), from `unscoped`, the statement as it was sent --
/// held before the lock to see what it is, its rules' inner `get`s were
/// not answered then -- and its rows masked by them ([`masked`]).
fn run_bound(
    who: &Who,
    db: &mut Database,
    (unscoped, compares): (&Statement, Compares),
    params: &[Value],
) -> fennec_core::error::Result<Response2> {
    let mut mask = None;
    let (stmt, bound) = scoped_under(who, db, unscoped.clone(), params, &mut mask)?;
    let who = bound.as_ref().unwrap_or(who);
    access::judge_call(who, db, &stmt, params)?;
    db.kinds_settled(compares, unscoped, params)?;
    access::run_as(who, &stmt, || db.execute_with(&stmt, params))
        .map(|r| masked(who, mask.as_ref(), db, r))
}

/// An answer as `who` is shown it: each row's fields a read rule withholds
/// taken out (`mask`, from [`scoped`]), and [`visible`]. `db` is what
/// answered, for the schemas.
fn shown(who: &Who, mask: Option<&access::Mask>, db: &Database, resp: Response2) -> Response2 {
    visible(who, masked(who, mask, db, resp))
}

/// An answer's rows with the fields `mask` withholds from `who` taken out.
fn masked(who: &Who, mask: Option<&access::Mask>, db: &Database, mut resp: Response2) -> Response2 {
    if let (Some(scope), Some(mask)) = (who.scope(), mask) {
        scope.shown(mask, db, &mut resp);
    }
    resp
}

/// A list of collections, cut to those `who` may read, each without the
/// fields no read rule grants it.
fn visible(who: &Who, resp: Response2) -> Response2 {
    match (who.scope(), resp) {
        (Some(scope), fennec_core::query::Response::Schemas(mut list)) => {
            list.retain(|s| scope.readable(&s.name));
            for s in &mut list {
                if let Some(shown) = scope.shown_schema(s) {
                    *s = shown;
                }
            }
            fennec_core::query::Response::Schemas(list)
        }
        (_, resp) => resp,
    }
}

type Response2 = fennec_core::query::Response;

/// Why an endpoint on `listen` is refused, or `None`: an address that is
/// not loopback takes a token (`/_metrics` alone, `metrics`, the admin
/// token too) unless `--insecure` is given. A question of the flags alone,
/// which `fennec-server` asks with them, before it opens anything, and
/// [`Server::bind`] again -- of the addresses the listener is bound on,
/// looked up once ([`Listen`]).
pub fn exposed(cfg: &Config, metrics: bool, listen: &Listen) -> Option<String> {
    // An empty token is no token: a config not yet settled may hold one.
    let set = |t: &Option<String>| t.as_deref().is_some_and(|t| !t.is_empty());
    let guarded = set(&cfg.token) || cfg.access.is_some() || metrics && set(&cfg.admin_token);
    (listen.binds_past_loopback() && !guarded && !cfg.insecure).then(|| {
        format!(
            "{} is not a loopback address and there is no token.\n\
             The HTTP endpoint does not speak TLS; listening without a\n\
             token on an open network exposes the whole database to\n\
             everyone. Pass `--http-token` (or --insecure if deliberate).",
            listen.given
        )
    })
}

/// A listener's address as its flag gave it, looked up once: whether it is
/// past loopback is judged from the addresses that lookup answered, and the
/// listener is bound on those same addresses ([`Listen::bind`]). Judged
/// from the flag's text and bound by it again, a name was looked up twice,
/// the second answer the one bound -- and a lookup that failed at the
/// judgment was taken for loopback.
pub struct Listen {
    given: String,
    looked: std::io::Result<Vec<std::net::SocketAddr>>,
}

impl Listen {
    /// `given`, `host:port` with a name or an address, looked up.
    pub fn look_up(given: &str) -> Listen {
        Listen {
            given: given.to_string(),
            looked: given.to_socket_addrs().map(Iterator::collect),
        }
    }

    /// The address as its flag gave it.
    pub fn given(&self) -> &str {
        &self.given
    }

    /// Whether a listener here may be reached past loopback, judged as the
    /// worst it might bind: an address the lookup answered that is not
    /// loopback, or a lookup that answered none or failed -- a name this
    /// machine could not look up is never taken for loopback.
    pub fn past_loopback(&self) -> bool {
        self.looked.as_ref().map_or(true, |addrs| {
            addrs.is_empty() || addrs.iter().any(|a| !a.ip().is_loopback())
        })
    }

    /// Whether what [`Listen::bind`] binds holds an address past loopback:
    /// a lookup that answered none or failed binds nothing, its error the
    /// bind's, and so exposes nothing.
    pub fn binds_past_loopback(&self) -> bool {
        (self.looked.as_ref()).is_ok_and(|addrs| addrs.iter().any(|a| !a.ip().is_loopback()))
    }

    /// Why the address is none, no lookup asked of it -- no port, or one
    /// that is no number: `flag`'s own fault, refused with the line rather
    /// than at the bind, which comes after the open.
    pub fn malformed(&self, flag: &str) -> Option<String> {
        let e = self.looked.as_ref().err()?;
        (e.kind() == std::io::ErrorKind::InvalidInput).then(|| {
            format!(
                "{flag} {}: {e}: give <host>:<port>, as 127.0.0.1:8080",
                self.given
            )
        })
    }

    /// The listener, on the addresses judged, each tried in turn as a
    /// name's are; the lookup's own error where it failed.
    pub fn bind(&self) -> std::io::Result<TcpListener> {
        match &self.looked {
            Ok(addrs) => TcpListener::bind(&addrs[..]),
            Err(e) => Err(std::io::Error::new(e.kind(), e.to_string())),
        }
    }
}

/// The fewest bytes a token taken past loopback may hold, as many as an
/// HS256 secret's (`access`). A refused guess waits ([`audit`]), but only
/// by its address, and past loopback the guesses come from every address a
/// client holds: 32 random bytes are beyond any number of them, a word is
/// not. On loopback any length is taken -- `make server TOKEN=secret` --
/// and a short one is warned of once a request comes through a proxy or a
/// router ([`kept_short`]), which takes the listener past this machine.
pub const TOKEN_MIN: usize = 32;

/// Whether a token or a secret of `len` bytes is shorter than
/// [`TOKEN_MIN`]: an empty one is none, refused apart.
pub fn too_short(len: usize) -> bool {
    len > 0 && len < TOKEN_MIN
}

/// Why `token`, given as `flag`, is refused, or `None`: shorter than
/// [`TOKEN_MIN`] bytes where a listener taking it, on one of `on`, may be
/// reached past loopback ([`Listen::past_loopback`]) -- a name that could
/// not be looked up among them, so the question fails closed, the refusal
/// saying first that it was not. A question of the flags alone, which
/// `fennec-server` and `fennec-shard` ask of every token flag before they
/// open anything; no token, an empty one -- refused apart, as no token --
/// and any token on loopback alone pass.
pub fn short_token(flag: &str, token: Option<&str>, on: &[&Listen]) -> Option<String> {
    token.filter(|t| too_short(t.len()))?;
    let listen = on.iter().find(|l| l.past_loopback())?;
    let given = &listen.given;
    let refused = format!(
        "{flag} is shorter than {TOKEN_MIN} bytes, the least a token taken past loopback \
         (on {given}) may be: a shorter one can be guessed. Make one with `openssl rand -hex 32`"
    );
    // A name not looked up is what went wrong -- a typo, a resolver not
    // answering yet -- and the length is refused only for it: said after
    // the length, the refusal read as the length's alone.
    let why = match &listen.looked {
        Err(e) => e.to_string(),
        Ok(addrs) if addrs.is_empty() => "no address".to_string(),
        Ok(_) => return Some(refused),
    };
    Some(format!(
        "could not look up {given} ({why}), and a name not looked up is judged past \
         loopback: {refused}"
    ))
}

/// Set at the start where a token or a hook's secret shorter than
/// [`TOKEN_MIN`] was taken on loopback ([`kept_short`]), and let go by the
/// one warning it gives ([`proxied`]): a server whose tokens are all long
/// enough pays a load and a branch a request, never a look at its headers.
static SHORT_KEPT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// What [`SHORT_KEPT`]'s warning names, written once at the start.
static SHORT_NAMES: std::sync::OnceLock<String> = std::sync::OnceLock::new();
/// The headers a proxy or a router names its client, or the name it was
/// reached by, in: RFC 7239's and the two every proxy sends of its own, the
/// router's [`cors::FORWARDED_HOST`] among them.
const PROXIES: [&str; 3] = ["Forwarded", "X-Forwarded-For", cors::FORWARDED_HOST];

/// `names` -- each a flag beside its variable, or a hook's secret -- were
/// taken shorter than [`TOKEN_MIN`] bytes, every listener taking them on
/// loopback: `fennec-server` and `fennec-shard` say so once, at the start,
/// and the first request after that comes through a proxy or a router warns
/// of them ([`proxied`]). Behind a TLS proxy, or a router relaying to nodes
/// on 127.0.0.1, the listener the length was judged by is reached from past
/// this machine -- behind a proxy a guess is counted by the proxy's
/// address besides, which any client's good token clears. Warned, never
/// refused: nothing in a request tells a proxy from a client sending the
/// header itself.
pub fn kept_short(names: &[String]) {
    if let Some(listed) = listed(names) {
        if SHORT_NAMES.set(listed).is_ok() {
            SHORT_KEPT.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

/// `names` as the warning's subject, its verb with it: `a is`, `a and b
/// are`, `a, b and c are`; `None` for no name.
fn listed(names: &[String]) -> Option<String> {
    let (last, before) = names.split_last()?;
    Some(match before {
        [] => format!("{last} is"),
        _ => format!("{} and {last} are", before.join(", ")),
    })
}

/// Warns, once, where [`kept_short`] named a token or a secret and `req`
/// came through a proxy or a router: it carries `Forwarded`,
/// `X-Forwarded-For` or `X-Forwarded-Host`. Asked by every request of a
/// server and a router as it begins: a relaxed load and a branch, its look
/// at the headers out of line, until the warning lets the flag go.
#[inline]
pub fn proxied(req: &Request) {
    if SHORT_KEPT.load(std::sync::atomic::Ordering::Relaxed) {
        warn_proxied(req);
    }
}

#[cold]
#[inline(never)]
fn warn_proxied(req: &Request) {
    let found = (req.headers.iter())
        .find_map(|(k, _)| PROXIES.into_iter().find(|p| k.eq_ignore_ascii_case(p)));
    let Some(header) = found else {
        return;
    };
    if SHORT_KEPT.swap(false, std::sync::atomic::Ordering::Relaxed) {
        let names = SHORT_NAMES.get().map_or("a token", String::as_str);
        log!(
            "warning: a request came through a proxy or a router (it carries {header}), and \
             {names} shorter than {TOKEN_MIN} bytes, taken because the listener is on loopback: \
             through it a guess comes from past this machine, as on a listener past loopback, \
             which takes {TOKEN_MIN} bytes at least. Make one with `openssl rand -hex 32`"
        );
    }
}

/// What a node asking no token answers a request a router listening past
/// loopback forwarded ([`open_refusal`]).
const OPEN_BEHIND_A_ROUTER: &str = "this node asks no token, and the router that forwarded the \
     request listens past loopback, where anyone on the network reaches it: give the node \
     --http-token or --jwt-keys, or start it with --insecure if the network may read and write \
     its tenants";

/// Why a listener that asks for no token refuses `req` for where it comes
/// from ([`cors::foreign`]), as a 403, or `None`. Open is no `--http-token`
/// and no JSON Web Tokens: a tenant node with `--admin-token` alone runs
/// every tenant's statements for anyone, as a file's server with no token
/// does, and is asked so on every route -- a router or a replica reaching
/// it by another name than this machine's reaches its data so too, and
/// takes a token there, as does one behind a router its clients reach by
/// such a name, which the router names in `X-Forwarded-Host`
/// ([`cors::foreign_host`]). A `--metrics` listener answers its scrape to
/// the admin token too, so that one makes it no longer open.
///
/// A server with a token is left as it was: a page sends no
/// `Authorization` to another origin without a preflight, which CORS
/// refuses but for `--http-cors`'s origin, and a rebound page does not
/// hold the token, so neither runs anything there.
fn open_refusal(cfg: &Config, backend: &Backend, req: &Request) -> Option<Response> {
    let scrape_token = matches!(backend, Backend::Metrics { .. }) && cfg.admin_token.is_some();
    if cfg.token.is_some() || cfg.access.is_some() || scrape_token {
        return None;
    }
    // A router whose listener is not loopback alone forwarded it, by the
    // mark it bore ([`audit::router_mark`]): its clients are the network's,
    // and their `Host` -- `localhost`, an address -- is theirs to name. A
    // router asks a forward no token, so behind one with `--token` an open
    // node ran every tenant's statements for anyone; such a router forwards
    // nothing to an open node itself, and this holds a router from before,
    // whose one mark is this one. A router on loopback alone sends the
    // other mark, and `--insecure` says the network may reach it.
    //
    // Each refusal is its `refused` line (`audit::refused_foreign`): no
    // route answered it, so no route's line -- an `admin` one -- is
    // written for it, and a rebound page's write at `/_admin/` would
    // otherwise leave no line anywhere.
    if !cfg.insecure && audit::routed_past_loopback() {
        audit::refused_foreign(req, OPEN_BEHIND_A_ROUTER);
        return Some(Response::error(403, OPEN_BEHIND_A_ROUTER));
    }
    cors::foreign(
        cfg.cors.as_deref(),
        Some("--http-token"),
        cfg.tls.is_some(),
        req,
    )
    .map(|why| {
        audit::refused_foreign(req, &why);
        Response::error(403, &why)
    })
}

/// Why a request was not read whole: its head or its framing refused
/// (`http::read_head`, `Head::body`), or the request refused from its
/// head, its body unread ([`body_ceiling`]) -- boxed, a refusal's path
/// alone, so a read's `Result` stays the size of a `BadRequest`.
enum Unread {
    Bad(http::BadRequest),
    Refused(Box<(Request, Response)>),
}

/// The most of its body a request's head earns a read of, judged before a
/// byte of the body is read: `max_body`, but on a tenant node an image's
/// import, `PUT /_admin/tenants/<t>/file`, carrying the admin token, which
/// reads to `max_import`. The import carrying another token or none is
/// refused here, with the 401 its route answers, its body never read.
/// Before, a node with an admin token read every request to `max_import`,
/// 1 GiB, from any peer, and refused a data request past `max_body` only
/// once it had it whole: a body bounded by the bandwidth an unauthenticated
/// peer would spend, where SECURITY.md promises one bounded by `max_body`
/// before it is read.
#[inline]
fn body_ceiling(
    cfg: &Config,
    imports: bool,
    req: &Request,
) -> std::result::Result<usize, Response> {
    match cfg.admin_token.as_deref() {
        Some(token) if imports && admin::is_import(req) => match admin::carries(req, token) {
            true => Ok(cfg.max_body.max(cfg.max_import)),
            false => Err(admin::refused()),
        },
        _ => Ok(cfg.max_body),
    }
}

/// Whether a request read as far as its head is an image's import whose
/// body is read as it comes (`admin::import`), not whole: a tenant node's
/// `PUT /_admin/tenants/<t>/file` carrying the admin token -- the ceiling
/// [`body_ceiling`] gave it already asked it -- with a `Content-Length`
/// within that ceiling. One past it is refused 413 as any body is, and a
/// chunked one read whole, to `max_import`.
#[inline]
fn streamed(cfg: &Config, imports: bool, head: &http::Head, ceiling: usize) -> bool {
    imports
        && cfg.admin_token.is_some()
        && admin::is_import(head.request())
        && head.length().is_some_and(|len| len > 0 && len <= ceiling)
}

/// A single connection: reads consecutive requests on a keep-alive
/// connection, holding its `slot` under `--max-connections` until it ends.
fn serve_connection(
    stream: TcpStream,
    slot: accept::Slot,
    tls: Option<conn::Served>,
    backend: &Backend,
    cfg: &Config,
) {
    let _ = stream.set_nodelay(true);
    // The handshake, where it speaks TLS: here, on the connection's own
    // thread, never the accepting one ([`conn`]), with the pair the
    // accepting one handed it.
    let Some(conn) = conn::Conn::open(stream, tls) else {
        return;
    };
    // Bound after the socket, so it is given back first, on every way out
    // -- a panic's unwinding too: a client that saw its connection closed
    // finds its place free. A file's server's subscription takes it out,
    // to give it back as its stream is counted apart ([`sse::serve`]).
    let mut slot = Some(slot);
    let _ = conn.set_read_timeout(cfg.idle_timeout);
    // Once a connection, so an answer pays nothing for it: a write the
    // client takes nothing of for this long returns what went in, the next
    // fails, and the connection ends. A stream sets its own.
    let _ = conn.set_write_timeout(cfg.write_timeout);
    let peer = conn.peer_addr().ok();
    audit::connection(if conn.is_tls() { "https" } else { "http" }, peer);
    trace::connection(conn.local_addr().ok(), peer);
    // The reader and the answers borrow the one connection, as std's
    // `&TcpStream` reads and writes: no `dup` for a write half, and over
    // TLS the one session both need. Each request is read in time
    // ([`conn::Paced`]).
    let paced = conn::Paced::new(&conn, cfg.idle_timeout, cfg.header_timeout);
    let mut reader = BufReader::new(paced);
    let mut out = &conn;
    // After the socket, so it is dropped first: a client that saw the
    // connection close finds it no longer counted. A scrape is not one of
    // the database's clients.
    let _open = (!matches!(backend, Backend::Metrics { .. })).then(metrics::Connection::open);

    // A body's ceiling is its head's ([`body_ceiling`]): only a tenant
    // node takes an image's import past `max_body`.
    let imports = matches!(backend, Backend::Tenants(_));

    loop {
        // The next request waited for under the idle timeout.
        reader.get_mut().waiting();
        // With the `timing` feature the clock starts once the request's
        // first bytes are in, not while the connection waits for them.
        #[cfg(feature = "timing")]
        {
            use std::io::BufRead as _;
            let _ = reader.fill_buf();
            timing::begin();
        }
        // The head first, then the body to the ceiling the head earns:
        // a refusal of either leaves what the client still sends unread.
        let read = http::read_head(&mut reader)
            .map_err(Unread::Bad)
            .and_then(|head| {
                let Some(head) = head else { return Ok(None) };
                match body_ceiling(cfg, imports, head.request()) {
                    // An image's import carrying the admin token, of a
                    // length within its ceiling: its body left to be read
                    // as it comes (`admin::import`).
                    Ok(ceiling) if streamed(cfg, imports, &head, ceiling) => {
                        let len = head.length();
                        Ok(Some((head.unread(), len)))
                    }
                    Ok(ceiling) => head
                        .body(&mut reader, ceiling)
                        .map(|req| Some((req, None)))
                        .map_err(Unread::Bad),
                    Err(refused) => Err(Unread::Refused(Box::new((head.unread(), refused)))),
                }
            });
        let (mut req, streamed) = match read {
            Ok(Some(read)) => read,
            Ok(None) => return,
            Err(unread) => {
                let resp = match unread {
                    // A request that could not be read has an id all the
                    // same: its answer is what a client reports.
                    Unread::Bad(http::BadRequest(status, msg)) => {
                        request_id::begin(None);
                        Response::error(status, &msg)
                    }
                    // Refused for its token: logged and waited out as
                    // every such refusal is, by its router's client where
                    // the router forwarded it, and a trace as one refused
                    // once its body was read was -- its span holding the
                    // wait, as `route_tenant`'s refusals' do.
                    Unread::Refused(refused) => {
                        let (req, refused) = *refused;
                        request_id::begin_request(&req);
                        if cfg.router_mark.is_some() {
                            audit::forwarded(&req, cfg.router_mark.as_deref());
                        }
                        trace::begin(&req);
                        audit::http(&req, refused.status, peer);
                        trace::end(refused.status);
                        refused
                    }
                };
                // Its body, if any, is unread: ended as a refused
                // connection is, the answer read before the close.
                if cors(resp, cfg).write(&mut out, false, false).is_ok() {
                    drop(reader);
                    conn.end_refused();
                }
                return;
            }
        };
        request_id::begin_request(&req);
        metrics::begin_request();
        proxied(&req);
        if cfg.router_mark.is_some() {
            audit::forwarded(&req, cfg.router_mark.as_deref());
        }
        let keep_alive = req.keep_alive;
        let head_only = req.method == Method::Head;
        timing::lap(timing::Phase::Http);
        #[cfg(feature = "timing")]
        if req.segments() == ["_timing"] {
            timing::end();
            if timing::handle(&req)
                .write(&mut out, keep_alive, head_only)
                .is_err()
                || !keep_alive
            {
                return;
            }
            continue;
        }

        // An image's import, its body read as it comes into a file beside
        // the tenant's rather than whole as the request's
        // (`admin::import`): answered here, before any other route, as the
        // admin's routes are -- past `open_refusal` alone of what is above
        // them -- its body left unread until now, and the connection ended
        // where it is left part read.
        if let (Some(len), Backend::Tenants(tenants)) = (streamed, backend) {
            let (status, sent, whole) = match open_refusal(cfg, backend, &req) {
                Some(refused) => {
                    let status = refused.status;
                    let sent = cors(refused, cfg).write(&mut out, false, false);
                    (status, sent.is_ok(), false)
                }
                None => {
                    // An admin route, chosen from the head's segments
                    // (`admin::is_import`): its audit line is the route's,
                    // as `route_tenant`'s `/_admin/` is.
                    audit::admin_route();
                    trace::begin(&req);
                    let r =
                        admin::import(&mut out, &mut reader, tenants, cfg, &req, len, keep_alive);
                    trace::end(r.0);
                    r
                }
            };
            audit::http(&req, status, peer);
            if !whole {
                if sent {
                    drop(reader);
                    conn.end_refused();
                }
                return;
            }
            if !sent || !keep_alive {
                return;
            }
            continue;
        }

        // `fennec-server --ping` and a container's health check: answered
        // with no token and no lock, before any routing. A probe that ran a
        // query would wait out a long `compact` for the lock, and a healthy
        // server would look dead; one that needed a token would put the
        // token in every orchestrator's configuration.
        //
        // `/_ready` beside it: whether the server answers requests, which a
        // server whose home is a bucket does only under its generation's
        // lease ([`ready`]). One look at the path for both.
        if matches!(req.method, Method::Get | Method::Head)
            && !matches!(backend, Backend::Metrics { .. })
        {
            let probe = match req.segments().as_slice() {
                ["_health"] => Some(Response::json(200, &br#"{"ok":true}"#[..])),
                ["_ready"] => Some(ready(cfg)),
                _ => None,
            };
            if let Some(resp) = probe {
                if resp.write(&mut out, keep_alive, head_only).is_err() || !keep_alive {
                    return;
                }
                continue;
            }
        }

        // A browser's preflight carries no `Authorization` -- the Fetch
        // standard sends none -- so it is answered before any token is
        // asked for, a tenant looked up or a lock taken: authenticated, it
        // was 401 on any server with a token, and a page on another origin
        // could send nothing. It reads nothing and says only what the CORS
        // headers already say on every answer.
        if req.method == Method::Options
            && !matches!(backend, Backend::Metrics { .. })
            && cors_allows(cfg, &req)
        {
            let resp = cors(Response::empty(204), cfg);
            if resp.write(&mut out, keep_alive, head_only).is_err() || !keep_alive {
                return;
            }
            continue;
        }

        // A server that asks for no token answers only under this
        // machine's name, and a page only from its own origin or the one
        // `--http-cors` names ([`open_refusal`]): before any route is
        // chosen, a tenant looked up, a body parsed or a lock taken. Past
        // the two above, which read nothing: the health check answers a
        // constant, and a preflight the headers every answer carries.
        if let Some(refused) = open_refusal(cfg, backend, &req) {
            audit::http(&req, refused.status, peer);
            let resp = cors(refused, cfg);
            if resp.write(&mut out, keep_alive, head_only).is_err() || !keep_alive {
                return;
            }
            continue;
        }

        // The OpenAPI document of the routes below (`openapi.rs`): the
        // binary's, the same for every server of its kind, so it asks no
        // token, as the health check asks none, and takes no lock. Its path
        // is compared whole, before a segment is made: every other request
        // pays a length compare. After the preflight, which is every path's:
        // above it, a page's preflight for the document was its 405.
        if openapi::asked(&req) && !matches!(backend, Backend::Metrics { .. }) {
            let kind = match backend {
                Backend::Tenants(_) => openapi::Kind::Node,
                _ => openapi::Kind::File,
            };
            let mut resp = cors(openapi::answer(kind, &req), cfg);
            gzip::encode_packed(&mut resp, &req, cfg, || openapi::document_gzip(kind));
            if resp.write(&mut out, keep_alive, head_only).is_err() || !keep_alive {
                return;
            }
            continue;
        }

        // The studio's files (`--studio`): static, the same for everyone,
        // and asking no token -- the token is the page's to send with each
        // request it makes, which the rest of this loop answers as any
        // client's. Off, the path is a 404 like an unknown one.
        if studio::is_studio(&req) && !matches!(backend, Backend::Metrics { .. }) {
            let answer = studio::handle(cfg.studio.as_deref(), &req);
            if answer.write(&mut out, keep_alive, head_only).is_err() || !keep_alive {
                return;
            }
            continue;
        }

        // Before any routing: the metrics are the node's, not a tenant's.
        let scrape =
            matches!(req.method, Method::Get | Method::Head) && req.segments() == ["_metrics"];
        if scrape || matches!(backend, Backend::Metrics { .. }) {
            let resp = match backend {
                _ if !scrape => Response::error(404, "this listener serves /_metrics alone"),
                Backend::Single { db, repl, .. } | Backend::Metrics { db, repl } => {
                    let repl = repl.as_deref();
                    metrics::handle(cfg, &req, metrics::Source::Single { db, repl })
                }
                Backend::Tenants(t) => {
                    metrics::handle(cfg, &req, metrics::Source::Tenants(t.stats()))
                }
            };
            audit::http(&req, resp.status, peer);
            if resp.write(&mut out, keep_alive, head_only).is_err() || !keep_alive {
                return;
            }
            continue;
        }

        // The node's own statements -- on a tenant node every tenant's, its
        // admin's alone. A tenant's own are under its prefix, routed below.
        if req.segments() == ["_stats", "statements"] {
            let (view, allowed) = match backend {
                Backend::Tenants(_) => {
                    (statements::View::Tenants, metrics::allowed(cfg, &req, true))
                }
                _ => (statements::View::Node, full(cfg, &req)),
            };
            let resp = cors(statements::handle(&req, view, allowed), cfg);
            audit::http(&req, resp.status, peer);
            if resp.write(&mut out, keep_alive, head_only).is_err() || !keep_alive {
                return;
            }
            continue;
        }

        // What a file holds, summed, its server's token's (`digest`); a
        // node's tenants' are its admin's, `/_admin/tenants/<t>/digest`.
        if let Backend::Single { db, .. } = backend {
            if let Some(resp) = digest::served(&req, db, || full(cfg, &req)) {
                let resp = cors(resp, cfg);
                audit::http(&req, resp.status, peer);
                if resp.write(&mut out, keep_alive, head_only).is_err() || !keep_alive {
                    return;
                }
                continue;
            }
        }

        // The node's stream of every tenant (`node_stream.rs`), with the
        // node's replication token: a body with no end, as a replica's
        // stream is, which takes the connection over. By its first segment,
        // as every route reads a path: by its text's start, `/_replicationX`
        // went there and `//_replication/` did not. The first segment
        // alone, made with no `Vec` (`Request::first_segment`), and only
        // past [`own_path`]'s look, which a tenant's `/t/` fails at its
        // first letter.
        if let Backend::Tenants(tenants) = backend {
            if own_path(&req) && req.first_segment() == Some("_replication") {
                if node_stream(&mut out, tenants, cfg, &req, peer) {
                    continue;
                }
                return;
            }
        }

        // A request from here on is traced: what is above it -- a health
        // check, a scrape, a preflight, the studio's files -- would be most
        // of the spans and none of the time.
        trace::begin(&req);

        // A tenant's image going to a move, written out as it is read
        // rather than as an answer's body, which held it whole
        // (`admin::export`).
        if let Backend::Tenants(tenants) = backend {
            if admin::is_export(&req) {
                let (status, sent) = admin::export(&mut out, tenants, cfg, &req, keep_alive);
                audit::http(&req, status, peer);
                trace::end(status);
                if !sent || !keep_alive {
                    return;
                }
                continue;
            }
        }

        // The database is only ever borrowed from the tenant, never cloned
        // out of it: the tenant's `Arc` count is what says "in use", and a
        // clone of the inner `Arc` would keep the database alive past a
        // close without the registry knowing.
        // An event to a tenant's hook, verified in `route_tenant` against its
        // secrets before the tenant was looked up: taken by `handle_tenant`.
        let mut hooked = None;
        let tenant = match backend {
            Backend::Single { .. } | Backend::Metrics { .. } => None,
            Backend::Tenants(tenants) => match route_tenant(tenants, cfg, &mut req) {
                Ok((t, v)) => {
                    if trace::recording() {
                        trace::attr("fennec.tenant", t.name().to_string());
                    }
                    hooked = v;
                    Some(t)
                }
                Err(resp) => {
                    audit::http(&req, resp.status, peer);
                    trace::end(resp.status);
                    let resp = cors(resp, cfg);
                    if resp.write(&mut out, keep_alive, head_only).is_err() || !keep_alive {
                        return;
                    }
                    continue;
                }
            },
        };
        if let (Some(t), ["_stats", "statements"]) = (&tenant, req.segments().as_slice()) {
            let view = statements::View::Tenant(t.name());
            let resp = cors(statements::handle(&req, view, full(cfg, &req)), cfg);
            audit::http(&req, resp.status, peer);
            trace::end(resp.status);
            if resp.write(&mut out, keep_alive, head_only).is_err() || !keep_alive {
                return;
            }
            continue;
        }
        let (db, hub) = match (&tenant, backend) {
            (Some(t), _) => (&t.db, &t.hub),
            (None, Backend::Single { db, hub, .. }) => (db, hub),
            (None, Backend::Tenants(_) | Backend::Metrics { .. }) => unreachable!("routed above"),
        };
        // A read its client marked for a replica runs read-only on every
        // route below ([`marked`]), and a copy of a tenant that has not
        // caught up with its primary yet answers none: a read replica made
        // a moment ago answered from an empty file of a history of its own,
        // a tenant with no collections. Its 503 sends a router home.
        let marked_cfg;
        let cfg = match marked(cfg, &req) {
            Ok(None) => cfg,
            Ok(Some(read_only)) => {
                let behind = tenant.as_ref().filter(|t| !t.ready()).map(|t| {
                    Response::retry_after(
                        503,
                        &format!(
                            "tenant `{}`'s copy here has not caught up with its primary yet: \
                             a read sent without Fennec-Read is answered at its home",
                            t.name()
                        ),
                        1,
                    )
                });
                match behind {
                    None => {
                        marked_cfg = read_only;
                        &marked_cfg
                    }
                    Some(refused) => {
                        audit::http(&req, refused.status, peer);
                        trace::end(refused.status);
                        if cors(refused, cfg)
                            .write(&mut out, keep_alive, head_only)
                            .is_err()
                            || !keep_alive
                        {
                            return;
                        }
                        continue;
                    }
                }
            }
            Err(refused) => {
                audit::http(&req, refused.status, peer);
                trace::end(refused.status);
                if cors(refused, cfg)
                    .write(&mut out, keep_alive, head_only)
                    .is_err()
                    || !keep_alive
                {
                    return;
                }
                continue;
            }
        };
        // A tenant's own replication, where the node replicates its tenants:
        // `/t/<tenant>/_replication` is the tenant's `/_replication`, and the
        // path was stripped above.
        let repl = match (&tenant, backend) {
            (Some(t), _) => t.repl.as_ref(),
            (None, Backend::Single { repl, .. }) => repl.as_ref(),
            (None, _) => None,
        };
        if let Some(repl) = repl {
            if req.segments().first() == Some(&"_replication") {
                // A replica's stream is a body with no end, like a
                // subscription: it takes the connection over.
                trace::discard();
                let _ = out.set_read_timeout(None);
                // A tenant's copy is promoted by the node's admin alone.
                let answered = match &tenant {
                    Some(_) => replication::handle_tenant(&mut out, db, repl, &req),
                    None => replication::handle(&mut out, db, repl, &req),
                };
                match answered {
                    None => return,
                    Some(resp) => {
                        audit::http(&req, resp.status, peer);
                        if cors(resp, cfg)
                            .write(&mut out, keep_alive, head_only)
                            .is_err()
                            || !keep_alive
                        {
                            return;
                        }
                        let _ = out.set_read_timeout(cfg.idle_timeout);
                        continue;
                    }
                }
            }
        }
        if req.segments() == ["_whoami"] {
            let node = if tenant.is_some() {
                "tenants"
            } else {
                "single"
            };
            let resp = whoami(cfg, &req, node, tenant.as_ref().map(|t| t.name()), Some(db));
            audit::http(&req, resp.status, peer);
            trace::end(resp.status);
            if cors(resp, cfg)
                .write(&mut out, keep_alive, head_only)
                .is_err()
                || !keep_alive
            {
                return;
            }
            continue;
        }
        // The writes on disk, documents and all (`cdc.rs`): to what reads
        // every row. A scoped token's filter holds no deletion of a row it
        // never saw, as a scoped subscription's ids do, so it is refused.
        if req.segments().first() == Some(&"_changes") {
            let consumer = matches!(req.method, Method::Post | Method::Patch | Method::Delete)
                && matches!(req.segments().as_slice(), ["_changes", "consumers", _]);
            let at_home = refused_at_home(cfg);
            // A consumer's body read into the request's budget of values,
            // as `run`'s are: answered here, before it ([`values`]).
            let values = values(cfg);
            let resp = match (authenticate(cfg, &req, None), repl.and_then(|r| r.feed())) {
                (Err(deny), _) => deny,
                (Ok(Who::Scoped(_)), _) => {
                    Response::error(403, "a scoped token cannot read the change stream")
                }
                // Past a bucket home's lease, read as any unmarked read is.
                (Ok(_), Some(_)) if at_home.is_some() => {
                    at_home.unwrap_or_else(|| Response::empty(503))
                }
                (Ok(_), None) => Response::error(
                    409,
                    "this server keeps no change feed: start it with --cdc or --replication-token",
                ),
                // A wait for changes holds a thread as a stream does; one
                // that does not wait is a request in flight. Sent after a
                // write its client made elsewhere (`Fennec-After`), it waits
                // for it as a read does, past its token and before its
                // page: a replica behind answered a page ending before the
                // write with a `Fennec-Seq` behind it too -- read as every
                // write there is -- or a cursor from home 409, past its
                // last write. `since` is no position: a cursor past the
                // database is 409 as before, since a primary that lost
                // writes in a failover never reaches it in this history.
                //
                // The position is looked at first, and a stream of the
                // tenant's taken only while it waits: a page after a write
                // this copy holds is a request in flight.
                (Ok(_), Some(feed)) => {
                    let refused = match req.header("fennec-after").is_some() {
                        true => after(&req, db, hub, || admit(&tenant, true)),
                        false => None,
                    };
                    match refused {
                        Some(refused) => refused,
                        None => match admit(&tenant, cdc_waits(&req)) {
                            Ok(_slot) => match &tenant {
                                Some(t) if consumer => {
                                    consumer_write(t, cfg, &req, || cdc::route(db, feed, cfg, &req))
                                }
                                _ => cdc::route(db, feed, cfg, &req),
                            },
                            Err(refused) => refused,
                        },
                    }
                }
            };
            drop(values);
            // A page asked again as it goes out: one that waited for a
            // write (`wait`, up to `cdc::LONGEST`) may end past a bucket
            // home's lease, and read a file the line has moved past. A
            // consumer's commit is a write, which the engine's fence holds.
            let mut resp = match refused_at_home(cfg) {
                Some(refused) if !consumer && resp.status < 300 => refused,
                _ => resp,
            };
            // Its `Fennec-Seq` a change of the history the database is on,
            // as every answer carrying one names it.
            if resp.seq.is_some() {
                resp.history = http::history_of(&held::read(db));
            }
            if let Some(t) = &tenant {
                quota::noted(&resp, t.name(), &req);
            }
            audit::http(&req, resp.status, peer);
            trace::end(resp.status);
            if cors(resp, cfg)
                .write(&mut out, keep_alive, head_only)
                .is_err()
                || !keep_alive
            {
                return;
            }
            continue;
        }
        // A subscription cannot go down the ordinary response path: it is a
        // body with unknown `Content-Length` and no end. It takes the
        // connection over and never returns.
        if is_stream(&req) {
            trace::discard();
            // Charged to its caller's `--request-rate` as it opens, once
            // however long it streams.
            let who = match authenticate(cfg, &req, Some(db)) {
                Ok(who) => who,
                Err(deny) => {
                    audit::http(&req, deny.status, peer);
                    let _ = cors(deny, cfg).write(&mut out, false, false);
                    return;
                }
            };
            // Past a bucket home's lease an unmarked subscription is a
            // read as any other, refused before its seed.
            if let Some(refused) = refused_at_home(cfg) {
                audit::http(&req, refused.status, peer);
                let _ = cors(refused, cfg).write(&mut out, false, false);
                return;
            }
            // Held for as long as the stream lasts: past the tenant's
            // quota of streams, refused before its head.
            let quoted = match admit(&tenant, true) {
                Ok(slot) => slot,
                Err(refused) => {
                    if let Some(t) = &tenant {
                        quota::noted(&refused, t.name(), &req);
                    }
                    audit::http(&req, refused.status, peer);
                    let _ = cors(refused, cfg).write(&mut out, false, false);
                    return;
                }
            };
            // A read timeout is meaningless during the stream: the client
            // sends nothing, and the wait is on a Condvar. A stream sent
            // with `Fennec-After` waits for that write in `serve`, past this
            // slot and the database's own, before its head.
            let _ = out.set_read_timeout(None);
            // A file's server counts its subscriptions apart, under
            // `--http-max-streams` alone: the stream gives the connection's
            // place back as it takes its own. Only where that ceiling bounds
            // it: at 0 (unlimited) the stream keeps its place, or its thread
            // would be under no ceiling at all, where `--max-connections`
            // bounded it before. A tenant's stream keeps it too:
            // `--http-max-streams` is each tenant's, so the node's
            // `--max-connections`, which every tenant shares, is the one
            // bound on all of their threads.
            let apart = match backend {
                Backend::Single { .. } if cfg.max_streams > 0 => slot.take(),
                Backend::Single { .. } | Backend::Tenants(_) | Backend::Metrics { .. } => None,
            };
            // A tenant whose quota of streams holds this one is held to
            // that quota alone, not to `--http-max-streams` beside it: the
            // quota is a plan's, sized by the operator, and a stream of a
            // tenant keeps its place under `--max-connections` above,
            // which bounds every tenant's threads. Held to both, a plan's
            // 160 streams were refused 503 past the hub's 64, a ceiling
            // the tenant could not reach. A tenant whose quota bounds no
            // stream is held to `--http-max-streams`, as a file's server.
            let ceiling = match &quoted {
                Some(held) if held.counts() => 0,
                _ => cfg.max_streams,
            };
            sse::serve(&mut out, db, cfg, hub, &req, &who, apart, ceiling);
            return;
        }
        // Reading one's own write on a replica: the request waits until the
        // write its client made on the primary (`Fennec-Seq`) is here -- once
        // `handle` would take it past its token. Waited for first, a guessed
        // token held a connection thread for up to 30 s, enough of them
        // every one `--max-connections` allows, and the 504 after told it
        // where the database stood. A request refused goes on to `handle`
        // at once, which refuses it as any other.
        //
        // The tenant's stream is taken only once it must wait: one taken
        // for every request sent with the header refused, at a tenant
        // whose quota of streams its live queries' subscriptions filled,
        // every read after a write the node held already -- each run of a
        // live query reading near that reached home was 429.
        let waits = req.header("fennec-after").is_some() && admitted(cfg, &req);
        let refused = match waits {
            true => after(&req, db, hub, || admit(&tenant, true)),
            false => None,
        };
        if let Some(refusal) = refused {
            if let Some(t) = &tenant {
                quota::noted(&refusal, t.name(), &req);
            }
            trace::end(refusal.status);
            if cors(refusal, cfg)
                .write(&mut out, keep_alive, head_only)
                .is_err()
                || !keep_alive
            {
                return;
            }
            continue;
        }
        timing::lap(timing::Phase::Route);
        let started = std::time::Instant::now();
        let run = || {
            // Each run reads its request into a budget of its own: a held
            // write run again reads its body again.
            let _values = values(cfg);
            match (&tenant, &cfg.home) {
                (None, None) => handle(db, cfg, &req),
                (None, Some(home)) => handle_home(&**home, db, cfg, &req),
                (Some(t), _) => handle_tenant(t, cfg, &req, hooked.as_ref()),
            }
        };
        // A client gone while its request was held: a peek finds the
        // connection closed and nothing more of it read.
        let gone = || reader.buffer().is_empty() && conn.gone();
        let hold = tenant.as_ref().map(|t| &t.quota);
        // A held answer goes out at its wait's end, up to `waits::LONGEST`
        // after its run was let in: a bucket home asked again then
        // ([`held_answered`]).
        let home = cfg
            .home
            .as_deref()
            .filter(|_| tenant.is_none() && !cfg.marked);
        let held_by = (&**db, cfg.sync_on_write, home);
        // A held request counted until its answer is written: given back
        // by a drop on every way out, a panic's unwinding too.
        let (resp, waited, held) = respond(run, hub, held_by, &req, gone, hold);
        if let Some(t) = &tenant {
            quota::noted(&resp, t.name(), &req);
        }
        // A preflight is the browser's, not a statement.
        if req.method != Method::Options {
            // A held request's time is its runs', not its wait: the slow
            // log and the statements' counts would hold every claim that
            // waited for a job.
            let took = started.elapsed().saturating_sub(waited);
            let failed = resp.status >= 400;
            let what = describe(&req);
            let name = tenant.as_ref().map(|t| t.name());
            // What the statements bound to its writes did, which the engine
            // noted on this thread whichever way the write came in: a
            // `bool`'s look where none ran, the rest out of line.
            if fennec_core::engine::Database::runs_noted() {
                bound_noted(name, took);
            }
            metrics::record(took, failed, name, || what.clone());
            statements::record(name, &what, took, failed);
            if trace::recording() {
                // An MCP call's statements are noted as `/query`'s are, and
                // its shape is theirs.
                let mcp = cfg.mcp.is_some() && req.segments() == ["_mcp"];
                statements::last_shape(|shape| {
                    let op = if mcp { "mcp" } else { operation(&req, shape) };
                    trace::attr("db.operation.name", op);
                    // FennecQL's shape holds no literal; a REST request's is
                    // its target, whose query string's values are words the
                    // shape keeps, so it has its route alone. A call's is
                    // `call <name> $1`, however it came.
                    let segments = req.segments();
                    if mcp || matches!(segments.as_slice(), ["query"] | ["batch"] | ["_call", _]) {
                        trace::attr("db.query.text", shape.to_string());
                    }
                    // OpenTelemetry's stable attribute for "the name of a
                    // stored procedure within the database".
                    if op == "call" {
                        let name = shape
                            .strip_prefix("call ")
                            .and_then(|s| s.split(' ').next());
                        if let Some(name) = name {
                            trace::attr("db.stored_procedure.name", name.to_string());
                        }
                    }
                });
            }
        }
        // Let go of the tenant before writing: a slow client must not keep
        // it from closing.
        drop(tenant);
        audit::http(&req, resp.status, peer);
        let mut resp = cors(resp, cfg);
        // After the books: an answer's time is its statement's, and its
        // compression is its write's, as the `writev` is.
        gzip::encode(&mut resp, &req, cfg);
        timing::lap(timing::Phase::Books);
        let written = resp.write(&mut out, keep_alive, head_only);
        // Answered and written: a shutdown waits for it no more.
        drop(held);
        trace::end(resp.status);
        if written.is_err() || !keep_alive {
            return;
        }
        http::give_back(resp.body);
        timing::lap(timing::Phase::Write);
        timing::end();
    }
}

/// What the statements bound to the writes of the request this thread
/// served did (`Database::take_runs`, `docs/design/named-statements.md`,
/// *Watching bindings*): their runs and refusals counted, each binding a
/// shape of its own, a span each a statement, and what the slow line and
/// the audit's lines name held for them, written where they always are.
/// Out of line: a request where nothing is bound never comes here.
#[cold]
#[inline(never)]
fn bound_noted(tenant: Option<&str>, took: std::time::Duration) {
    let Some(r) = fennec_core::engine::Database::take_runs() else {
        return;
    };
    metrics::bound(&r, took);
    statements::bound(tenant, &r);
    trace::bound_runs(&r);
    audit::bound(&r);
    // The statements a webhook event's taking ran (`hooks.rs`): each its
    // shape, `hook <name>`, its span, and the slow line's `hook`.
    if let Some(t) = &r.taking {
        metrics::hooked(t, took);
        statements::hooked(tenant, t);
        trace::hooked(t);
    }
}

/// The budget of values a run of a request reads into, on its thread
/// (`Config::max_values`): its body's JSON, `/batch`'s every line, an MCP
/// message and the `/query` its tool sends, and the statements they hold;
/// a node's `/_admin/` routes and a consumer's `/_changes` too, answered
/// before `run`. Not reset inside: what each reads is held at once. Never
/// held over a stream, whose thread reads on for as long as it lasts. A named statement's
/// stored text is the database's own, and charged to none
/// (`fennec_ql::stored_definition`).
#[inline(always)]
fn values(cfg: &Config) -> Option<fennec_core::engine::Values> {
    (cfg.max_values > 0).then(|| fennec_core::engine::Values::budget(cfg.max_values))
}

/// A request's answer, run again while `Fennec-Wait` holds it ([`waits`]):
/// the answer, how long it was held, and, where it was, its count among
/// the held, to drop once the answer is written. Each run is the whole of
/// `run` -- the token asked again, a tenant's gate entered and let go -- so
/// a held request holds no tenant against a move, and a token past its
/// `exp` is refused at the run after.
fn respond(
    run: impl Fn() -> Response,
    hub: &Arc<Hub>,
    (db, durable, home): (&RwLock<Database>, bool, Option<&dyn Home>),
    req: &Request,
    gone: impl Fn() -> bool,
    quota: Option<&Arc<quota::Held>>,
) -> (Response, Duration, Option<waits::Answering>) {
    // A plan left by a caller of `handle` that holds nothing is not this
    // request's.
    drop(waits::planned());
    // Its runs are one request's, held to one `--request-max-rows` between
    // them: each run's guard (`examined`) starts from what the run before
    // it left. A budget a run, a write held 30 s scanned the bound again at
    // every wake.
    let _across = fennec_core::engine::examined_across();
    let mut resp = run();
    let Some(plan) = waits::planned() else {
        return (resp, Duration::ZERO, None);
    };
    // Asked again: a server going down holds nothing more. The run's answer
    // was kept back with no durability of its own, so it goes out as at its
    // wait's end ([`held_answered`]): returned as it was, a keyed run's or
    // a `/batch`'s 412 went out before what it read was on disk.
    let Ok(Some(wait)) = waits::asked(req) else {
        return (
            held_answered(db, (durable, home), resp),
            Duration::ZERO,
            None,
        );
    };
    // A held write holds a thread as a stream does: past its tenant's
    // quota of held writes it is answered as it ran, and told to come back.
    let _held = match quota.map(|q| q.held()).transpose() {
        Ok(slot) => slot,
        Err(refused) => return (refused, Duration::ZERO, None),
    };
    let held = std::time::Instant::now();
    let until = held + wait;
    let waiting = trace::span("fennec.wait_for_rows");
    let answering = waits::Answering::begin();
    let mut last = plan.ran();
    let ticket = waits::Ticket::join(hub, plan);
    let mut ran = Duration::ZERO;
    loop {
        match ticket.next(until, db) {
            waits::Next::Run => {
                // Its client went away: the row goes to the next, at once.
                if gone() {
                    ticket.leave(true);
                    break;
                }
                let t = std::time::Instant::now();
                // Counted as its last run: each noted its text again, and a
                // claim held for two runs was counted as `set ...; set ...`,
                // a shape of its own beside the claim's.
                statements::clear();
                // The client's one request, charged to its caller's
                // `--request-rate` as it first ran.
                let answer = rate::again(&run);
                ran += t.elapsed();
                // Its tenant's rate of writes let none through: it stays
                // held, and runs once the rate lets one through, rather
                // than be answered the 429 and come back at every group's
                // end. A held claim is charged when a run writes, not as it
                // waits or looks.
                if let Some(wait) = rated_out(&answer, quota) {
                    if std::time::Instant::now() + wait < until {
                        ticket.pause(wait);
                        continue;
                    }
                }
                resp = answer;
                match waits::planned() {
                    Some(plan) => {
                        last = plan.ran();
                        ticket.again(plan);
                    }
                    None => {
                        ticket.leave(resp.status < 300);
                        break;
                    }
                }
            }
            // The wait ran out with a write landed, or its moment come,
            // since its last run, and its client still there: run once
            // more, out of its group, and answered as that run is -- the
            // database as the wait ended. Answered its last run's, a call
            // whose body read beside its claim answered what it read as it
            // was held, a wait old, with nothing to say so. A run that
            // holds keeps its answer back as every held run does, so it
            // goes out as at a wait's end; one that wrote or was refused
            // is answered as it ran, its durability its own.
            waits::Next::Due if !gone() && stale(db, last) => {
                ticket.leave_to_run();
                let t = std::time::Instant::now();
                statements::clear();
                let answer = rate::again(&run);
                resp = match waits::planned() {
                    Some(_) => held_answered(db, (durable, home), answer),
                    None => answer,
                };
                ran += t.elapsed();
                break;
            }
            waits::Next::Due | waits::Next::End => {
                ticket.leave(false);
                // Out of the group, which it holds up no longer. The
                // request's own time, as a write's fsync is: up to an fsync
                // and, on a primary, `SENT_WAIT` for its streams past the
                // `Fennec-Wait` asked, counted where the slow log, the
                // latency and the statements' counts see it, never taken
                // for the hold.
                let t = std::time::Instant::now();
                resp = held_answered(db, (durable, home), resp);
                ran += t.elapsed();
                break;
            }
            waits::Next::Closed => {
                ticket.leave(false);
                resp = Response::retry_after(
                    503,
                    "the tenant was closed on this node; retry shortly",
                    1,
                );
                break;
            }
        }
    }
    drop(waiting);
    (resp, held.elapsed().saturating_sub(ran), Some(answering))
}

/// Whether a held request's last run (`last`) may answer what `db` no
/// longer holds ([`waits::Ran::moved`]), asked under a read lock let go
/// at once.
fn stale(db: &RwLock<Database>, last: waits::Ran) -> bool {
    last.moved(&held::read(db))
}

/// A held write's answer as its wait ends: its last run's -- the one at
/// its end where the database moved since -- kept back while the run was
/// held -- `affected 0`, a `require`'s 412 -- and read from
/// what other writes left as that run saw it. Under `--sync always` it goes
/// out once those are durable, as a write's refusal does
/// ([`refusal_durability`]): a keyed run and a `/batch` that wrote nothing
/// waited for nothing as they were held. Asked under the read lock
/// ([`Database::durability`]), run after it; a sink's error as it is asked
/// goes to the engine, as a replay's does.
///
/// On a server whose home is a bucket the answer is then asked of the
/// lease as an unmarked read's is ([`handle_home`]): the run wrote nothing,
/// and its answer read a file the line may have moved past while it was
/// held. Sent as it was, a held claim let in before a handover was answered
/// `affected 0` 20 s on, while the new holder held the row it waited for.
#[cold]
fn held_answered(
    db: &RwLock<Database>,
    (durable, home): (bool, Option<&dyn Home>),
    resp: Response,
) -> Response {
    let resp = match durable {
        false => resp,
        true => {
            let asked = {
                let g = held::read(db);
                g.refuse_if_failed().map(|_| g.durability())
            };
            match asked {
                // After a storage error, the refusal every write meets.
                Err(refused) => error_response(&refused),
                Ok(Ok(durability)) => refused_after(db, durability, resp),
                Ok(Err(e)) => {
                    storage_failed(db, &e);
                    error_response(&e)
                }
            }
        }
    };
    match home.map(Home::reads) {
        Some(Err(why)) => Response::retry_after(503, &why, 1),
        _ => resp,
    }
}

/// How long until `resp`, a tenant's refusal for its rates of writes, lets
/// a write through: `None` for any other answer.
fn rated_out(resp: &Response, quota: Option<&Arc<quota::Held>>) -> Option<Duration> {
    let rated = resp.status == 429
        && resp.extra.iter().any(|(k, v)| {
            k == quota::HEADER
                && matches!(
                    quota::Kind::parse(v),
                    Some(quota::Kind::Writes | quota::Kind::WriteBytes)
                )
        });
    if !rated {
        return None;
    }
    Some(
        quota
            .and_then(|q| q.write_wait())
            .unwrap_or(Duration::from_millis(1)),
    )
}

/// How long a request sent with `Fennec-After` waits for the write it names,
/// unless `Fennec-Wait` says otherwise, and the longest it may.
pub const AFTER_WAIT: Duration = Duration::from_secs(5);
pub const AFTER_LONGEST: Duration = Duration::from_secs(30);

/// A request sent with `Fennec-After: <n>` is served once this database holds
/// change `n` -- a replica, once it has applied the write its client made on
/// the primary and was answered with `Fennec-Seq: <n>` -- or answered 504
/// after the wait, never with what came before it. With `Fennec-History`,
/// as the answer gave it, it is change `n` of that history: a failover
/// forks the history where the copy promoted stood, and a copy left on the
/// old branch holds a change `n` of its own -- on the seq alone it answered
/// a write the client's had replaced. Such a copy waits until it is
/// pointed at the new primary and takes its image. A primary that does not
/// hold it never will -- the write was lost in a failover -- and answers
/// 504 at once, where it stands, for the client to take that as its own.
/// Every route that reads asks it, once its token is taken: a request on
/// `handle`'s way, a subscription before its head ([`sse::serve`]) and
/// `/_changes` before its page -- on a read replica each was answered from
/// before the client's write while the reads beside them waited.
///
/// `slot` is what holds the wait -- a tenant's stream, its quota's -- taken
/// only where the first look finds the write neither held nor out of reach:
/// a read after a write the copy holds, or never will, waits for nothing.
fn after(
    req: &Request,
    db: &RwLock<Database>,
    hub: &sse::Hub,
    slot: impl FnOnce() -> std::result::Result<Option<quota::Slot>, Response>,
) -> Option<Response> {
    let n = req.header("fennec-after")?;
    let Ok(n) = n.trim().parse::<u64>() else {
        return Some(Response::error(400, "Fennec-After expects a change number"));
    };
    let of = match req.header("fennec-history") {
        None => None,
        Some(h) => match http::parse_history(h) {
            Some(f) => Some(f.id.get()),
            None => {
                return Some(Response::error(
                    400,
                    "Fennec-History expects <term>-<id> as an answer's Fennec-History gave it",
                ))
            }
        },
    };
    let wait = match waits::named(req) {
        Ok(wait) => wait.unwrap_or(AFTER_WAIT).min(AFTER_LONGEST),
        Err(why) => return Some(Response::error(400, why)),
    };
    // Whether this copy holds the write, and whether it ever can: a
    // primary's history grows by its own writes alone, so one that holds
    // the write's history but not as its last -- or not at all -- never
    // will. Of the history it is on, a change past its own is one it may
    // yet reach, as before histories were named.
    let look = || {
        let g = db.read().unwrap_or_else(|e| e.into_inner());
        let (now, h) = (g.change_seq(), g.history());
        let holds = match of {
            None => n <= now,
            Some(id) => h.continues(id, n, now),
        };
        let never = !holds && !h.following && of.is_some_and(|id| id != h.current());
        (holds, never, At::of(&g))
    };
    let first = look();
    let seen = std::cell::Cell::new(Some(first));
    if !(first.0 || first.1) {
        let _slot = match slot() {
            Ok(slot) => slot,
            Err(refused) => return Some(refused),
        };
        let _waiting = trace::span("fennec.wait_for_write");
        hub.reached(
            n,
            || {
                let l = look();
                seen.set(Some(l));
                l.0 || l.1
            },
            std::time::Instant::now() + wait,
        );
    }
    let (holds, never, at) = seen.get().expect("looked once at least");
    if holds {
        return None;
    }
    let mut body = format!(
        "{{\"error\":\"change {n} {}\",\"seq\":{}",
        match never {
            true => "is not in this copy's history: a failover replaced it",
            false => "has not reached this server in the wait",
        },
        at.seq
    );
    if let Some(h) = at.history {
        body.push_str(",\"history\":\"");
        http::push_history(&mut body, h);
        body.push('"');
    }
    body.push('}');
    Some(Response::json(504, body))
}

/// A write's answer, with the change it left the database at: a replica
/// sent `Fennec-After` with it serves the read once it holds the write.
fn with_seq(mut resp: Response, at: Option<At>) -> Response {
    if let (true, Some(at)) = (resp.status < 300, at) {
        resp.seq = Some(at.seq);
        resp.history = at.history;
    }
    resp
}

/// Where a database stands, as an answer says it: its change
/// (`Fennec-Seq`) and the history that change is of (`Fennec-History`).
#[derive(Clone, Copy)]
struct At {
    seq: u64,
    history: Option<http::Fork>,
}

impl At {
    fn of(db: &Database) -> At {
        At {
            seq: db.change_seq(),
            history: http::history_of(db),
        }
    }
}

/// What the slow-statement log says a request was: its method and target,
/// and for raw FennecQL the statements, which the target does not hold.
fn describe(req: &Request) -> String {
    let mut s = format!("{} {}", req.method.name(), req.target);
    if matches!(req.segments().as_slice(), ["query"] | ["batch"]) {
        s.push(' ');
        s.push_str(&String::from_utf8_lossy(&req.body));
    }
    s
}

/// What a request does, for a span's `db.operation.name`: a FennecQL
/// statement's first word, or the one a REST route stands for.
fn operation(req: &Request, shape: &str) -> &'static str {
    const WORDS: [&str; 15] = [
        "call",
        "get",
        "put",
        "insert",
        "set",
        "del",
        "create",
        "drop",
        "alter",
        "compact",
        "explain",
        "collections",
        "begin",
        "commit",
        "rollback",
    ];
    match (req.method, req.segments().as_slice()) {
        (Method::Post, ["batch"]) => "batch",
        (Method::Post, ["_call", _]) => "call",
        (Method::Post, ["_hooks", ..]) => "hook",
        (Method::Post, ["query"]) => {
            let first = shape.split_whitespace().next().unwrap_or("");
            WORDS
                .iter()
                .find(|w| first.eq_ignore_ascii_case(w))
                .copied()
                .unwrap_or("query")
        }
        (Method::Post, [_, "near"]) => "near",
        (Method::Get | Method::Head, _) => "get",
        (Method::Post, _) => "insert",
        // `PUT /<name>/<id>` writes its row whole.
        (Method::Put, [_, _]) if api::row_name(req).is_some() => "put",
        (Method::Patch | Method::Put, _) => "set",
        (Method::Delete, _) => "del",
        _ => "other",
    }
}

/// `/_replication/...` on a node of tenants: the stream of every tenant,
/// which takes the connection over, or the refusal. Whether the connection
/// goes on to its next request. Out of line and cold: inlined, the stream's
/// whole session landed in the loop every request runs.
#[cold]
#[inline(never)]
fn node_stream(
    out: &mut &conn::Conn,
    tenants: &Tenants,
    cfg: &Config,
    req: &Request,
    peer: Option<std::net::SocketAddr>,
) -> bool {
    let _ = out.set_read_timeout(None);
    let Some(resp) = node_stream::handle(out, tenants, req) else {
        return false;
    };
    audit::http(req, resp.status, peer);
    if cors(resp, cfg)
        .write(out, req.keep_alive, req.method == Method::Head)
        .is_err()
        || !req.keep_alive
    {
        return false;
    }
    let _ = out.set_read_timeout(cfg.idle_timeout);
    true
}

/// Resolves `/t/<tenant>/rest` and strips the prefix, so everything below
/// sees the single-database surface. `/_admin/` is answered here, and so is
/// every refusal; `Ok` means "serve this request against the tenant", with
/// the event a tenant's hook was sent where its signature verified.
fn route_tenant(
    tenants: &Tenants,
    cfg: &Config,
    req: &mut Request,
) -> std::result::Result<(Arc<tenants::Tenant>, Option<tenant_hooks::Verified>), Response> {
    let segs = req.segments();
    if segs.first() == Some(&"_admin") {
        // The audit's `admin` line is this route's, chosen from the
        // segments: never the target's text, which `//_admin/` and
        // `/%5Fadmin/` spell otherwise (`audit::admin_route`).
        audit::admin_route();
        // Its body -- a tenant's query among them -- read into the
        // request's budget of values, as `run`'s are ([`values`]).
        let _values = values(cfg);
        return Err(admin::handle(tenants, cfg, req));
    }
    // The node's own answer, before a tenant is chosen: which tenants the
    // token's claim names is what a client picks one from.
    if segs.as_slice() == ["_whoami"] {
        return Err(whoami(cfg, req, "tenants", None, None));
    }
    // No body past `max_body` comes this far: an image's import, the one
    // read past it, is `/_admin/`'s, answered above ([`body_ceiling`]).
    // A router's stand-in for a tenant it does not place names it past
    // [`tenants::STAND_IN`]: asked as that tenant, answered as one with no
    // file here.
    let (name, standing_in) = match segs.as_slice() {
        ["t", name, ..] => match name.strip_prefix(tenants::STAND_IN) {
            Some(name) => (name.to_string(), true),
            None => (name.to_string(), false),
        },
        _ => {
            return Err(Response::error(
                404,
                "this node serves tenants: /t/<tenant>/...",
            ))
        }
    };
    // The token is checked before the tenant is looked up: otherwise a 404
    // against a 401 would tell an unauthenticated caller which tenants exist.
    // A tenant's replication stream carries the node's replication token
    // rather than the data one -- a replica is not a client -- so that is
    // the one asked for there. An event to a tenant's hook carries no token
    // at all: its signature is asked in a token's place, against the
    // tenant's secrets in the node's memory, before the tenant is looked
    // up -- a forged event opens no tenant -- and every refusal before it
    // verifies is one 401 after the same work, whatever is missing: the
    // tenant, its secrets, the hook ([`tenant_hooks`]).
    let mut hooked = None;
    if segs.get(2) == Some(&"_hooks") {
        if req.method != Method::Post {
            return Err(Response::error(405, "a hook takes a POST").header("Allow", "POST"));
        }
        let hook = match &segs[3..] {
            [h] => *h,
            _ => "",
        };
        match tenants.hooks().verify(&name, hook, req, hooks::now_ms()) {
            Ok(v) => hooked = Some(v),
            Err(check) => return Err(hooks::unverified(req, check)),
        }
    } else if segs.get(2) == Some(&"_replication") {
        let given = req
            .header("authorization")
            .and_then(|v| v.strip_prefix("Bearer "))
            .unwrap_or("");
        let ok = tenants
            .replication_token()
            .is_some_and(|t| crypto::ct_eq(given.as_bytes(), t.as_bytes()));
        if !ok {
            return Err(Response::error(401, "invalid or missing replication token")
                .header("WWW-Authenticate", "Bearer"));
        }
        audit::verified();
    } else if let Who::Scoped(scope) = authenticate(cfg, req, None)? {
        // A token is held to the tenant it names here, before the tenant
        // is looked up and once for every route below the prefix: the
        // statements, REST, `/batch`, subscriptions, `/_changes`,
        // `/_schema`, the statements' counts. The node's token and an
        // unscoped server are unaffected.
        scope
            .reaches(&name)
            .map_err(|why| Response::error(403, why))?;
    }
    // A router's stand-in, every credential asked as of a tenant held: the
    // tenant is not here, whatever file of its name is -- one the router
    // does not place is a leftover, opened by no request.
    if standing_in {
        let absent = tenants::Refused(404, format!("no tenant `{name}` on this node"));
        return Err(absent.response().header(ABSENT_HEADER, "absent"));
    }
    // A tenant this node has no file of says so in a header besides the
    // words: a router reading a read replica's 404 tells a copy gone from
    // a row or a collection the read did not find, and asks home.
    let t = tenants.get(&name).map_err(|r| match r.0 {
        404 => r.response().header(ABSENT_HEADER, "absent"),
        _ => r.response(),
    })?;
    // Verified before the tenant was looked up, against the set it held
    // then: one its open has put away since -- naming another file than
    // the one opened, which a restore put in place under the running node
    // -- or a change replaced, verifies nothing now. The one 401.
    if let Some(v) = &hooked {
        if !tenants.hooks().is_current(&name, v) {
            return Err(hooks::unverified(req, hooks::Check::Hook));
        }
    }
    // Rebuilt from the segments rather than cut at an offset: `//t/acme`
    // has the same segments as `/t/acme` but not the same prefix length.
    req.path = format!("/{}", segs[2..].join("/"));
    Ok((t, hooked))
}

/// A tenant request: held against `freeze` for its whole handling. A frozen
/// tenant, or one this node's lease does not let it write, answers as a
/// read-only server would, then the refusal is turned into 503 with
/// `Retry-After` -- a move or a failover is in progress, and the right thing
/// for the client is to come back, through the router, not to give up.
///
/// A write let in may still be refused by the engine's fence
/// (`Database::set_fence`) if the lease lapses between the two checks, so
/// the node is asked again once a 403 comes back: a put let in just before
/// the lease ran out was answered 403 on a slow CI runner, as if the write
/// were not this server's to take, when the client should come back.
fn handle_tenant(
    t: &tenants::Tenant,
    cfg: &Config,
    req: &Request,
    hooked: Option<&tenant_hooks::Verified>,
) -> Response {
    // A request in flight, where the tenant's quota counts them: one held
    // here holds a worker thread, and a tenant past its share is told to
    // come back rather than queued behind the others' work.
    let _flight = match t.quota.request() {
        Ok(slot) => slot,
        Err(refused) => return refused,
    };
    quota::within(&t.quota, || handle_admitted(t, cfg, req, hooked))
}

/// [`handle_tenant`], the request let in by its tenant's quota: an event
/// verified for one of its hooks taken ([`hooks::handle_tenant`]), any
/// other request handled, each held against a freeze and asked of the
/// lease alike.
fn handle_admitted(
    t: &tenants::Tenant,
    cfg: &Config,
    req: &Request,
    hooked: Option<&tenant_hooks::Verified>,
) -> Response {
    let _held = t.enter();
    let run = |cfg: &Config| match hooked {
        None => handle_for(&t.db, cfg, req, Some(t)),
        Some(v) => hooks::handle_tenant(t, cfg, v, req),
    };
    // Read-only -- the server's mode, or a read its client marked
    // ([`marked`]) -- a request passes a freeze and a lapsed lease, since
    // it can only read: a marked write is refused in words of its own,
    // never turned into the 503 below, or told to come back, the client
    // would send it to the same replica again.
    if cfg.read_only {
        let resp = run(cfg);
        // A replayed key's kept answer is a write's ([`read_call`]), asked
        // of the lease as below: a keyed call sent marked to a home node
        // whose lease lapsed went out as the kept 200. Its refusal stays its
        // own, never the 503. A read that answers no write asks nothing
        // (`metrics::writing`), nor pays the lease's look.
        return match resp.status != 403 && metrics::writing() {
            true => answered_under_lease(t, req, resp),
            false => resp,
        };
    }
    let refused = refusal(t);
    let resp = match refused {
        None => run(cfg),
        // A call, too, is refused unjudged ([`Config::come_back`]): judged
        // against this copy's definitions, an old primary after a failover
        // answered 404 or 409 for a statement the new one holds, where the
        // client should come back.
        Some(_) => {
            let read_only = Config {
                read_only: true,
                come_back: true,
                ..cfg.clone()
            };
            run(&read_only)
        }
    };
    // Run read-only, the request wrote nothing, but it may answer a write:
    // a replayed key a writing call kept, found by a call since made to
    // read ([`read_call`]), is asked of the lease as every write's answer
    // is, and is `outcome: unknown` once it lapsed. Answered as it was, a
    // lapsed node's kept 200 told the client its write was made where the
    // tenant may have been failed over without it.
    if let Some(why) = refused {
        return match resp.status {
            403 => Response::retry_after(503, &why, 1),
            _ => answered_under_lease(t, req, resp),
        };
    }
    answered_under_lease(t, req, resp)
}

/// A tenant's answer, its lease asked again as the answer is ready: past
/// the write's durability -- its fsync, its wait for the replicas' streams
/// -- and just before it is written out. `handle_admitted`'s, the admin
/// schema's and a `/_changes` consumer's commit.
///
/// A write that landed while the lease let it, and whose lease lapsed
/// before the answer -- a process stopped or starved between the two, a
/// machine suspended, or a durability that waited past the lapse: a stream
/// cut off with the router waits out `SENT_WAIT`, a second, where a lease's
/// tenth is half of one at the default -- may have had its tenant promoted
/// elsewhere meanwhile without it, and answered as a success it was a write
/// acknowledged and lost. Whether it was is not this node's to know: still
/// the primary, it keeps the write. So it says neither ([`outcome_unknown`]).
/// What wrote: a block landed in this request ([`metrics::landed_at`]) --
/// which a `/batch` holding a compact may have done before a later
/// statement of it was refused, told to come back as if nothing had landed
/// -- or a success of a statement that writes ([`metrics::writing`]), which
/// is a keyed write's replay too. Whatever such a batch's later statement
/// was answered -- a 409, a quota's 507, a 503 to come back -- says the
/// statements before it were made, and a 503 invites them again; a 500 is
/// an fsync's that failed, which says the outcome is unknown already. A
/// read answered after the lapse is a read. An MCP write tool's call is
/// answered so as well, its transport's error rather than a tool's result,
/// which would say the write was made.
///
/// A 403 is told to come back (503) only where nothing landed: the lease
/// lapsed, or the tenant frozen for a move. `freeze_as` sets the flag
/// before it waits for the requests in flight, this one among them, so a
/// batch holding a compact, a statement of it landed and a later one
/// refused for its own reasons, read the flag here; turned into the 503, it
/// was sent again whole and its writes made twice. Its stop is answered as
/// it stands, `completed` saying what landed: the freeze waits for it, and
/// the move takes what it wrote.
pub(crate) fn answered_under_lease(t: &tenants::Tenant, req: &Request, resp: Response) -> Response {
    let lapsed = t.writable().err();
    let landed = metrics::landed_at();
    let wrote =
        resp.status != 500 && (landed.is_some() || (resp.status < 300 && metrics::writing()));
    match lapsed {
        Some(_) if wrote => outcome_unknown(t, req, landed, resp),
        lapsed if resp.status == 403 && !wrote => match refusal_after(t, lapsed) {
            Some(why) => Response::retry_after(503, &why, 1),
            None => resp,
        },
        _ => resp,
    }
}

/// A server whose home is a bucket (`fennec-server --archive-to s3://`):
/// what its generation's lease lets it answer now, and why not
/// (docs/design/durability.md#a-server-whose-home-is-a-bucket). The engine
/// holds its writes to the same fence as a block lands
/// (`Database::set_fence`); this is asked as a request is let in and again
/// as its answer goes out ([`handle_home`]).
pub trait Home: Send + Sync {
    /// Whether a write may land now: the lease holds, the archive is within
    /// its lag bound, the generation's start is put and no handover closed
    /// it.
    fn writes(&self) -> std::result::Result<(), String>;
    /// Whether an unmarked read may be answered now: the lease holds and no
    /// handover closed it -- past it another generation may be taking
    /// writes.
    fn reads(&self) -> std::result::Result<(), String>;
    /// Whether a write that landed while [`Self::writes`] let it may be
    /// answered as made: the lease and the lag bound hold. A handover's
    /// closing is no reason against it, since the handover puts every write
    /// landed before it.
    fn answers(&self) -> std::result::Result<(), String>;
    /// What `/_ready` and `/_metrics` say of it.
    fn figures(&self) -> HomeFigures;
}

/// Where a server's home stands ([`Home::figures`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HomeFigures {
    /// `holding`, `waiting`, `wanted`, `handed-over`, `lost`, `ended`.
    pub state: &'static str,
    pub generation: u64,
    /// What is left of the lease, 0 where it lapsed.
    pub lease_ms: u64,
    /// How old the oldest answered write the bucket does not hold is.
    pub behind_ms: u64,
    /// The last change the bucket holds.
    pub change: u64,
    pub puts: u64,
    pub put_bytes: u64,
    pub put_errors: u64,
    pub images: u64,
}

/// `GET /_ready`: 200 while the server answers requests -- always without
/// a bucket, under its generation's lease with one -- and 503 naming why
/// not, with no token and no lock, as `/_health`, which stays the liveness
/// answer: a platform takes an instance that lost its line out of its
/// routing, where a liveness probe failing restarted it, and a restart
/// asks for the line back.
fn ready(cfg: &Config) -> Response {
    let Some(home) = &cfg.home else {
        return Response::json(200, &br#"{"ok":true}"#[..]);
    };
    let f = home.figures();
    let (status, mut body) = match home.reads() {
        Ok(()) => (200, String::from("{\"ok\":true")),
        Err(why) => {
            let mut b = String::from("{\"ok\":false,\"error\":");
            fennec_core::json::escape_into(&mut b, &why);
            (503, b)
        }
    };
    body.push_str(",\"state\":\"");
    body.push_str(f.state);
    body.push_str("\",\"generation\":");
    http::push_number(&mut body, f.generation);
    body.push('}');
    let resp = Response::json(status, body);
    match status {
        200 => resp,
        _ => resp.header("Retry-After", "1"),
    }
}

/// The 503 an unmarked read meets past a bucket home's lease ([`Home`]):
/// a subscription as it opens (`sse::Opened::open`) and at every turn
/// (`sse::Stream::turn`), a `/_changes` read. `None` where it may read.
pub(crate) fn refused_at_home(cfg: &Config) -> Option<Response> {
    let why = cfg.home.as_ref().filter(|_| !cfg.marked)?.reads().err()?;
    Some(Response::retry_after(503, &why, 1))
}

/// [`handle`] on a server whose home is a bucket: a request let in as its
/// generation's lease lets it, its answer asked again as it goes out
/// ([`answered_at_home`]). A read marked `Fennec-Read: replica` is answered
/// from the file whatever the lease, as a replica's is; past the lease an
/// unmarked request is 503 -- another generation may be taking writes, and
/// a read from a file the line has moved past loses its client's own write
/// without an error -- and while the archive is a lag behind a write is
/// refused unjudged, to come back, the reads beside it answered.
fn handle_home(
    home: &dyn Home,
    db: &Arc<RwLock<Database>>,
    cfg: &Config,
    req: &Request,
) -> Response {
    if cfg.marked {
        let resp = handle(db, cfg, req);
        // A replayed key's kept answer is a write's ([`read_call`]), asked
        // as every write's is.
        return match resp.status < 300 && metrics::writing() {
            true => answered_at_home(home, db, req, resp),
            false => resp,
        };
    }
    if let Err(why) = home.reads() {
        return Response::retry_after(503, &why, 1);
    }
    let resp = match home.writes() {
        Ok(()) => handle(db, cfg, req),
        Err(why) => {
            let read_only = Config {
                read_only: true,
                come_back: true,
                ..cfg.clone()
            };
            let resp = handle(db, &read_only, req);
            if resp.status == 403 {
                return Response::retry_after(503, &why, 1);
            }
            resp
        }
    };
    answered_at_home(home, db, req, resp)
}

/// [`answered_under_lease`] for a server whose home is a bucket: an answer
/// asked again as it goes out. A write that landed and is answered past
/// the lease or the lag bound says neither success nor failure
/// ([`unknown_outcome`]): another generation may have taken the line
/// without it, or it is more than the lag bound from the bucket. A 403 the
/// fence gave as a block landed is told to come back. An unmarked read
/// answered past the lease is 503: the line may have moved past it.
fn answered_at_home(
    home: &dyn Home,
    db: &RwLock<Database>,
    req: &Request,
    resp: Response,
) -> Response {
    let landed = metrics::landed_at();
    let wrote =
        resp.status != 500 && (landed.is_some() || (resp.status < 300 && metrics::writing()));
    if wrote {
        return match home.answers() {
            Ok(()) => resp,
            Err(why) => {
                let keyed = req.header("idempotency-key").is_some();
                let words = format!(
                    "the write landed, but by the time it was answered {why}: it may not be in \
                     the line. {}",
                    match keyed {
                        true =>
                            "Send it again with the same Idempotency-Key once the server is \
                                 ready, or read it back",
                        false => "Read it back once a server of the line is ready (GET /_ready)",
                    }
                );
                unknown_outcome(db, &words, landed, resp)
            }
        };
    }
    if resp.status == 403 {
        if let Err(why) = home.writes() {
            return Response::retry_after(503, &why, 1);
        }
    }
    match home.reads() {
        Ok(()) => resp,
        Err(why) => Response::retry_after(503, &why, 1),
    }
}

/// The 500 of a write whose lease lapsed before its answer
/// ([`answered_under_lease`]), as an fsync that failed answers: the outcome
/// unknown, said in the body (`"outcome": "unknown"`) for a client to tell
/// it from an error of the server's, with where the write left the
/// database (`seq`, `history`) and, for a `/batch` that ran a statement at
/// a time, how far it got (`completed`, `at`). A batch's `seq` is its last
/// landed statement's: a read after it answered 200 says every statement
/// that landed survived, and a 504 says nothing of which earlier ones did,
/// which are read back. The position is in the body alone: a client takes
/// an answer's `Fennec-Seq` as its own, and a read near sent after this one
/// waited for a write that may be lost.
fn outcome_unknown(
    t: &tenants::Tenant,
    req: &Request,
    landed: Option<u64>,
    resp: Response,
) -> Response {
    let keyed = req.header("idempotency-key").is_some();
    unknown_outcome(&t.db, &lapsed_under(keyed), landed, resp)
}

/// [`outcome_unknown`]'s body, its words given: a tenant's lease from its
/// router, or a file's from its bucket ([`answered_at_home`]).
fn unknown_outcome(
    db: &RwLock<Database>,
    words: &str,
    landed: Option<u64>,
    resp: Response,
) -> Response {
    let seq = landed.or(resp.seq);
    let history = resp.history.or_else(|| http::history_of(&held::read(db)));
    let mut out = String::from("{\"error\":");
    fennec_core::json::escape_into(&mut out, words);
    out.push_str(",\"outcome\":\"unknown\"");
    if let Some(n) = seq {
        out.push_str(",\"seq\":");
        http::push_number(&mut out, n);
    }
    if let Some(h) = history {
        out.push_str(",\"history\":\"");
        http::push_history(&mut out, h);
        out.push('"');
    }
    // A batch's progress, as its stop said it.
    if resp.status >= 300 {
        let said = std::str::from_utf8(&resp.body)
            .ok()
            .and_then(|b| fennec_core::json::parse_object(b).ok())
            .unwrap_or_default();
        for (k, v) in said {
            if let ("completed" | "at", Value::Int(n)) = (k.as_str(), v) {
                out.push_str(&format!(",\"{k}\":{n}"));
            }
        }
    }
    out.push('}');
    Response::json(500, out)
}

/// What a write whose lease lapsed before its answer is told to do
/// ([`outcome_unknown`]). Not to read it back at once: until its tenant
/// settles -- the router fails it over a lease and a tenth after the last
/// renewal it counted, or renews the node -- this node answers reads, the
/// write among them, and routers send them here, while the copy promoted
/// may lack it. Sent with an `Idempotency-Key`, the write is sent again
/// with it: a lapsed node refuses it before looking the key up, and once
/// the tenant settles a node still holding the write answers it as made,
/// and a new primary makes it once. Sent with none -- a `compact` or a
/// batch holding one takes none -- it is waited a lease and a tenth for,
/// and only then read back, or read after the answer's position, which a
/// primary without it answers 504: sent at once, a read after that position
/// is answered 200 by this node, whose history holds it, until the router
/// fails the tenant over. The lease's own refusal is not said: it tells a
/// write to go through the router, which is not this one's way back.
fn lapsed_under(keyed: bool) -> String {
    let head = "the write landed on this node, but by the time it was answered this node's \
                lease from its router no longer let it write the tenant: the tenant may have \
                been failed over to another node without the write, or may still be here with it";
    match keyed {
        true => format!(
            "{head}. Send it again with the same Idempotency-Key: it is refused while the \
             tenant settles, then answered as made by a node still holding the write, or made \
             once by a new primary"
        ),
        false => format!(
            "{head}. Until the tenant settles, a lease and a tenth (--auto-failover x 1.1) \
             after this answer, this node answers reads with the write in them whether it \
             survives or not, a read sent with Fennec-After among them. After that, read it back \
             through the router, or send a read with Fennec-After and Fennec-History set to this \
             answer's seq and history, which a primary without the write answers 504; for a \
             batch, seq is its last landed statement's, and a 504 does not say which earlier \
             ones survived"
        ),
    }
}

/// A `/_changes` consumer's make, move or let-go on a tenant: a tenant's
/// write, so held against a freeze and asked of the lease as
/// [`handle_admitted`] holds and asks one -- told to come back (503) while
/// the tenant is moved or its lease is out, and asked of the lease again
/// as it is answered ([`answered_under_lease`]). Run past the gate, one sent
/// during a move landed on the source after its export and was lost at the
/// flip: a make lost so is made again later at the last write on disk,
/// past every write in between. A request marked as a read
/// ([`marked`]) is refused by the route in words of its own, never told to
/// come back to the same copy.
fn consumer_write(
    t: &tenants::Tenant,
    cfg: &Config,
    req: &Request,
    run: impl FnOnce() -> Response,
) -> Response {
    let _held = t.enter();
    match refusal(t).filter(|_| !cfg.read_only) {
        Some(why) => Response::retry_after(503, &why, 1),
        None => answered_under_lease(t, req, run()),
    }
}

/// Why this node takes no write for `t` now, if it takes none.
fn refusal(t: &tenants::Tenant) -> Option<String> {
    refusal_after(t, t.writable().err())
}

/// [`refusal`], the lease's answer asked already.
fn refusal_after(t: &tenants::Tenant, lapsed: Option<String>) -> Option<String> {
    match t.is_frozen() {
        true => Some("the tenant is being moved; retry shortly".to_string()),
        false => lapsed,
    }
}

/// What a tenant's quota holds of a request that holds a thread for long:
/// a stream for one that waits -- a subscription, a `/_changes` wait, a
/// `Fennec-After` wait -- a request in flight otherwise. A single database
/// has no tenant, and holds nothing.
fn admit(
    tenant: &Option<Arc<tenants::Tenant>>,
    stream: bool,
) -> std::result::Result<Option<quota::Slot>, Response> {
    let Some(t) = tenant else {
        return Ok(None);
    };
    match stream {
        true => t.quota.stream().map(Some),
        false => t.quota.request().map(Some),
    }
}

/// Whether a `/_changes` read waits for a write (`wait`), holding its
/// thread as a stream does.
fn cdc_waits(req: &Request) -> bool {
    !cdc::page_wait(req).is_zero()
}

/// `GET /<name>/changes`
fn is_stream(req: &Request) -> bool {
    req.method == Method::Get && matches!(req.segments().as_slice(), [_, "changes"])
}

/// Whether `req` is the MCP endpoint's: its own path, a tenant's below its
/// prefix. Its underscore keeps it out of a collection's way, as
/// `/_metrics`'s does. The path is looked at before its segments are made:
/// every other request pays a scan, not a `Vec`.
fn is_mcp(req: &Request) -> bool {
    req.path.contains("_mcp") && req.segments() == ["_mcp"]
}

/// Whether `req`'s first segment starts with an underscore, the mark of the
/// server's own paths -- `/_mcp` ([`is_mcp`]) and `/_hooks/` (`hooks::is_hook`)
/// among them, the two [`handle`] judges before any token. One byte looked
/// at past the slashes, as [`Request::segments`] skips them, so it says
/// `true` of every path either route takes; the scan for `_mcp` it stands
/// in front of was most of a `/query` write's route checks.
#[inline]
fn own_path(req: &Request) -> bool {
    req.path.bytes().find(|&b| b != b'/') == Some(b'_')
}

/// Whether `req`'s path is a call's, `/_call/<name>` -- `Some(Some(name))`
/// -- or another below `/_call`, `Some(None)`: an underscore's path, as
/// `/_mcp`'s and `/_schema`'s are, kept out of every collection's way
/// (PostgREST's `/rpc/` for the same reason). Scanned for before its
/// segments are made, as [`is_mcp`] is.
fn called(req: &Request) -> Option<Option<&str>> {
    if !req.path.contains("_call") {
        return None;
    }
    match req.segments().as_slice() {
        ["_call", name] => Some(Some(name)),
        ["_call", ..] => Some(None),
        _ => None,
    }
}

/// Whether [`handle`] takes `req` past its token -- the MCP endpoint's own
/// checks where it sends it there -- asked before a request waits for
/// anything, so that a refused one waits for nothing. Only a request
/// carrying `Fennec-After` asks it, and `handle` then asks again: a token
/// is 0.27 us a check from the verified cache, a wait up to 30 s.
fn admitted(cfg: &Config, req: &Request) -> bool {
    match is_mcp(req) {
        true => mcp::admit(cfg, req, None).is_ok(),
        false => authenticate(cfg, req, None).is_ok(),
    }
}

/// The header a client marks a request it knows only reads with
/// (`Fennec-Read: replica`): a router may answer it from a tenant's read
/// replica near it rather than from its home region (`fennec-shard`'s read
/// replicas, `site/content/docs/sharding-read-replicas.html#read-replicas`), and every
/// server runs it read-only.
pub const READ_HEADER: &str = "fennec-read";

/// Whether a [`READ_HEADER`] value marks a read: the one value a node runs
/// read-only, which a router may so send twice.
pub fn marks_read(value: &str) -> bool {
    value.trim().eq_ignore_ascii_case("replica")
}

/// `Fennec-Tenant: absent` on the 404 of a tenant a node has no file of.
pub const ABSENT_HEADER: &str = "Fennec-Tenant";

/// What [`READ_HEADER`] says, where a request carries it: `Ok(true)` a read
/// marked for a replica, `Err` a value it does not take.
pub fn read_marked(req: &Request) -> std::result::Result<bool, Response> {
    match req.header(READ_HEADER).map(str::trim) {
        None => Ok(false),
        Some(v) if marks_read(v) => Ok(true),
        Some(v) => Err(Response::error(
            400,
            &format!("Fennec-Read takes `replica` (got `{v}`)"),
        )),
    }
}

/// The configuration a request runs under: `cfg` read-only where its
/// client marked it as a read, wherever it lands -- the tenant's home node
/// as much as a replica -- so a write marked by mistake is refused the day
/// it is written, not the day a region gains a replica, and in words that
/// say why rather than as a node taking no write. A replica refuses writes
/// anyway; on the primary the mark would otherwise let a write the client
/// meant to send near land home, and teach it nothing. The one place the
/// mark is read: every route of `serve_connection` past the tenant runs
/// under what it gives -- the MCP endpoint, a consumer's commit, the
/// tenant's freeze and lease, which a read alone may pass
/// ([`handle_admitted`]). [`handle`] called on its own runs `cfg` as it is
/// given. `None` for `cfg` as it is; a value the header does not take is
/// 400.
fn marked(cfg: &Config, req: &Request) -> std::result::Result<Option<Config>, Response> {
    Ok(read_marked(req)?.then(|| Config {
        read_only: true,
        marked: true,
        ..cfg.clone()
    }))
}

/// A write refused by read-only mode, the server's or a marked read's.
pub(crate) fn read_only_refused(cfg: &Config) -> Response {
    match cfg.marked {
        true => Response::error(
            403,
            "a request sent with Fennec-Read: replica only reads, and this one writes: send it \
             without the header, which a router sends to the tenant's home",
        ),
        false => Response::error(403, "the server is in read-only mode"),
    }
}

/// A call `stmt` that read-only mode refuses, judged first -- the
/// statement, the claims, the arguments, `check`, `append-only` for a
/// scoped caller -- as a call's answers are ordered: a read-only server's
/// or a marked read's 403 comes after them, at `/query`, `/_call` and
/// `/batch` alike. Not under a tenant's freeze or lapsed lease
/// ([`Config::come_back`]), which refuses it unjudged, to come back.
fn judged_read_only(
    db: &RwLock<Database>,
    cfg: &Config,
    who: &Who,
    stmt: &Statement,
    params: &[Value],
) -> fennec_core::error::Result<()> {
    let Statement::Call(c) = stmt else {
        return Ok(());
    };
    if cfg.come_back {
        return Ok(());
    }
    let g = held::read(db);
    match who.scope() {
        Some(_) => access::judge_call(who, &g, stmt, params),
        None => g.callee(c, params).map(drop),
    }
}

/// Turns a request into a response: auth, preflight, routing, execution.
#[inline]
pub fn handle(db: &Arc<RwLock<Database>>, cfg: &Config, req: &Request) -> Response {
    handle_for(db, cfg, req, None)
}

/// [`handle`], `tenant` the one a tenant node routed the request to: whose
/// freeze and lease an MCP tool's write is told to come back by, and whose
/// name its audit line gives ([`mcp::http`]), deep in a request where the
/// tenant is not otherwise.
fn handle_for(
    db: &Arc<RwLock<Database>>,
    cfg: &Config,
    req: &Request,
    tenant: Option<&tenants::Tenant>,
) -> Response {
    // The two routes judged before any token are paths of the server's own,
    // under an underscore: every other request -- a collection's, `/query`,
    // `/batch` -- looks at its path's first byte past the slashes and goes
    // on to its token, scanning for neither route ([`own_path`]).
    if own_path(req) {
        // The MCP endpoint asks where a request comes from before its
        // token, and answers in JSON-RPC, 404 on a server without `--mcp`.
        if is_mcp(req) {
            return mcp::http(db, cfg, req, tenant);
        }
        // A webhook event, judged before any token is asked for: its
        // signature stands in for one, and nothing of it is read before
        // that verifies ([`hooks`]). A server with no hooks file has no
        // such route.
        if let Some(h) = &cfg.hooks {
            if hooks::is_hook(req) {
                return hooks::handle(db, cfg, h, req);
            }
        }
    }
    // A scoped token's scope holds the database the runs of the statements
    // bound to its writes are charged in (`calls::Runs`).
    let who = match authenticate(cfg, req, Some(db)) {
        Ok(who) => who,
        Err(deny) => return deny,
    };
    // Its rows bounded from here to its answer, every route alike: one
    // budget for a `/batch`, a call's body held to its own.
    let _rows = examined(cfg, &who);

    // A preflight request never reaches the database.
    if req.method == Method::Options {
        return Response::empty(204);
    }

    // Raw FennecQL input: its shape is only known after parsing, so it makes
    // its own locking decision.
    if req.method == Method::Post && req.segments() == ["query"] {
        let why = "`/query` takes no query string: what it runs is its body";
        return match api::no_parameters(req, why) {
            Ok(()) => handle_query(db, cfg, req, &who),
            Err(e) => error_response(&e),
        };
    }

    // Batch: several statements, one lock, one round trip.
    if req.method == Method::Post && req.segments() == ["batch"] {
        let why = "`/batch` takes no query string: what it runs is its body";
        return match api::no_parameters(req, why) {
            Ok(()) => handle_batch(db, cfg, req, &who),
            Err(e) => error_response(&e),
        };
    }

    // A named statement called by its path, the `call <name> $1` it stands
    // for: a POST alone, a path of its own so that a proxy or the router
    // tells one call from another without reading a body.
    if let Some(name) = called(req) {
        let why = "`/_call/<name>` takes no query string: its arguments are its body's `params`";
        return match (req.method, name) {
            (Method::Post, Some(name)) => match api::no_parameters(req, why) {
                Ok(()) => handle_call(db, cfg, req, &who, name),
                Err(e) => error_response(&e),
            },
            (_, Some(_)) => {
                Response::error(405, "a call is a POST: POST /_call/<name>").header("Allow", "POST")
            }
            (_, None) => Response::error(404, "a call is POST /_call/<name>"),
        };
    }

    // A schema declared in code (`fennec_core::declared`): a plan or an
    // apply holds no row to a precondition.
    if req.segments().first() == Some(&"_schema") {
        if req.method == Method::Post && conditional::asked(req) {
            return conditional::off_row(
                "If-Match and If-None-Match hold a write to one row: PATCH, PUT or DELETE \
                 /<name>/<id>, never /_schema",
            );
        }
        return handle_schema(db, cfg, req, &who);
    }

    // Read-only mode rejects before routing: whichever collection it is, the
    // answer is 403.
    if cfg.read_only && wants_write(req) {
        return read_only_refused(cfg);
    }

    // The write path does its routing under the write lock too: if the lock
    // is released between the schema lookup and execution, a `drop
    // collection` arriving in between leaves the two stages inconsistent.
    // A `POST` of documents is read before it, against the schema it then
    // finds still in place ([`early_put`]).
    if wants_write(req) {
        // `If-Match` and `If-None-Match` hold a write to the row
        // `/<name>/<id>` names, and nothing else: a write a client sent
        // as conditional is never made as one that is not. Nor is one sent
        // with `Fennec-Wait` made as one that waits for nothing.
        if let Some(refused) = conditional::off_write(req) {
            return refused;
        }
        metrics::wrote();
        // A tenant's write rates (`quota::within`), asked before the lock.
        if let Err(refused) = quota::writing() {
            return refused;
        }
        let key = match idempotent::key(req, &who) {
            Ok(k) => k,
            Err(refusal) => return refusal,
        };
        // Let go of after the write lock, with the documents the put wrote.
        let mut ready = fennec_core::engine::Prepared::default();
        let early = early_put(db, req, &who, &mut ready);
        rest_write(db, cfg, req, &who, key, early.as_ref(), &mut ready)
    } else {
        let guard = held::read(db);
        // Held where it was made: a `Statement` is most of a kilobyte.
        let mut routed = api::route_for(&guard, who.scope(), req);
        let routed = match &mut routed {
            Ok(r) => r,
            Err(e) => {
                // Its request read a second time, with no writer waiting.
                drop(guard);
                return error_response(path_refusal(&who, req).as_ref().unwrap_or(e));
            }
        };
        // `GET /<name>/<id>`: the row and its tag. The path is read for its
        // name on that route alone.
        if let Some((id, name)) = routed.row.and_then(|id| Some((id, api::row_name(req)?))) {
            let mut body = String::from_utf8(http::spare_body()).unwrap_or_default();
            let running = trace::span("execute");
            let most = cfg.max_answer_bytes;
            let found = row_into(&guard, &who, &routed.statement, &mut body, most);
            drop(running);
            drop(guard);
            return row_read(req, &who, (name, id), found, body);
        }
        let mut mask = None;
        let compares = api::routed_compares(req, &routed.statement);
        let stmt = (&mut routed.statement, compares);
        let bound = match rest_scoped(&who, &guard, stmt, &mut mask) {
            Ok(b) => b,
            Err((e, _)) => {
                drop(guard);
                return error_response(&path_refusal(&who, req).unwrap_or(e));
            }
        };
        let shows = bound.as_ref().unwrap_or(&who);
        let running = trace::span("execute");
        let result = guard.query(&routed.statement, &[]);
        drop(running);
        match result {
            Ok(resp) => {
                let resp = shown(shows, mask.as_ref(), &guard, resp);
                statements::rows(counted(&resp));
                api::render(
                    &resp,
                    &routed.shape,
                    fennec_core::VERSION,
                    cfg.max_answer_bytes,
                )
            }
            Err(e) => error_response(&e),
        }
    }
}

/// The collections a REST request's route reads the schema of, in the
/// order it reads them ([`api::route`], [`api::subscription`]): the
/// path's -- `/<name>`, `/<name>/all`, `/<name>/near`, `/<name>/changes`,
/// none for the root and `GET /collections`, the listings -- and, for a
/// `GET /<name>`, the one route reading one, each level of its `lookup`,
/// left to right, the first `lookup` key as the route takes it. A level's
/// `on`, `parent` and `select` name fields of these; an inner `get` in a
/// `where=` is read by no route, and the rules answer it as in a
/// statement.
fn rest_collections(req: &Request) -> impl Iterator<Item = &str> {
    let mut segments = req.path.split('/').filter(|s| !s.is_empty());
    let (name, more) = (segments.next(), segments.next().is_some());
    let reads = matches!(req.method, Method::Get | Method::Head);
    let path = name.filter(|n| !(*n == "collections" && !more && reads));
    let lookup = match (path, more, reads) {
        (Some(_), false, true) => req.query.iter().find(|(k, _)| k == "lookup"),
        _ => None,
    };
    let levels = lookup
        .into_iter()
        .flat_map(|(_, spec)| spec.split(',').map(str::trim).filter(|n| !n.is_empty()));
    path.into_iter().chain(levels)
}

/// What a REST request or a subscription the route or the shape refused
/// is answered with where it names a collection `who` may not reach, in
/// place of that refusal: for a scoped token, where its path or a `lookup`
/// level names one it is granted nothing on -- every collection of the
/// server's own among them -- what a collection no database holds gets,
/// the first such in the route's order; for the server's token writing one
/// of the server's own by its path, that refusal (`access::own_refusal`).
/// The route reads each collection's schema before the token's rules are
/// asked, so a filter, a `select` or a level's `on` naming a field it
/// lacks told a token the collection was there, and its fields: `GET
/// /_follow?nosuch=eq.1` answered `field \`nosuch\` in collection
/// \`_follow\``, where `_none` was `collection \`_none\``, and `GET
/// /notes?lookup=_follow` asked for `_follow.on` where `_none` was not
/// there. Then where the rules refuse what it does there or names there
/// ([`rules_refuse`]). The answer is the request's and the rules' alone,
/// whatever the database holds. Asked of a refusal alone: a request the
/// route takes meets the rules after it, which refuse a collection the
/// token is granted nothing on in the same words, and pays nothing for it.
pub(crate) fn path_refusal(who: &Who, req: &Request) -> Option<Error> {
    let mut named = rest_collections(req);
    match who.scope() {
        Some(scope) => named
            .find(|c| !scope.known(c))
            .map(|c| Error::NotFound(format!("collection `{c}`")))
            .or_else(|| rules_refuse(scope, req).err()),
        None => {
            let name = named.next()?;
            (fennec_core::declared::own(name) && wants_write(req))
                .then(|| access::own_refusal(name))
        }
    }
}

/// What the token's rules refuse `req` for, a REST request or a subscription,
/// asked of its text and of them alone: a collection it may not read, or write
/// as its method does, then a field its clauses read that no read rule shows,
/// or one its body sets that none lets it change. The route reads a value by
/// its field's type before the rules are asked of the statement it makes, so
/// `?salary=eq.x` was 400, an integer expected, where `?salary=eq.5` was the
/// 403 of a field withheld, a path into it 403 where it held json and 404
/// where it did not, and a name the collection lacks 404: a token was told of
/// a field its rules withhold that it is there, and its type. Named in any
/// clause, of any value, it is refused now as a statement naming it is, which
/// says nothing of either (docs/design/access.md#field-lists).
#[cold]
#[inline(never)]
fn rules_refuse(scope: &access::Scope, req: &Request) -> fennec_core::error::Result<()> {
    let of: Vec<&str> = rest_collections(req).collect();
    let Some((name, levels)) = of.split_first() else {
        return Ok(());
    };
    // A scoped token puts no row whole, whatever the body holds.
    if req.method == Method::Put && api::row_name(req).is_some() {
        return Err(put_row_refused());
    }
    let writes = wants_write(req);
    scope.may(name, if writes { req.method } else { Method::Get })?;
    levels.iter().try_for_each(|c| scope.may(c, Method::Get))?;
    // A body is read again only where a rule lists what may be set: an
    // insert's is its statement's to be asked by, and a `DELETE` has none.
    let sets = matches!(req.method, Method::Patch | Method::Put);
    if sets && scope.lists_sets(name) {
        scope.assignable(name, &api::fields_set(req)?)?;
    }
    match of.iter().any(|c| scope.withholds(c)) {
        true => api::fields_read(req, &of, &scope.shows_in(&of)),
        false => Ok(()),
    }
}

/// The answer to the server's token's statement changing `name`, a
/// collection of the server's own ([`access::own_refusal`]), out of
/// [`run_query`]'s line, which every statement takes: there the check is
/// a variant's tag and a name's first byte.
#[cold]
#[inline(never)]
fn own_answer(name: &str) -> Response {
    error_response(&access::own_refusal(name))
}

/// A REST write under the write lock, routed there unless [`early_put`]
/// read it before against the schema the collection still holds. `ready`
/// is the caller's, let go of after the lock with the documents the put
/// wrote; the statement is borrowed where it was read, not moved: a
/// `Statement` is a kilobyte, and a copy is a `memcpy` of it.
fn rest_write(
    db: &Arc<RwLock<Database>>,
    cfg: &Config,
    req: &Request,
    who: &Who,
    key: Option<idempotent::Key>,
    early: Option<&Early>,
    ready: &mut fennec_core::engine::Prepared,
) -> Response {
    let guard = held::write(db);
    let ttl = cfg.idempotency_ttl.as_millis() as i64;
    if let Some(replay) = key
        .as_ref()
        .and_then(|k| idempotent::replay(&guard, k, ttl, cfg.sync_on_write))
    {
        drop(guard);
        return replay.answer(db);
    }
    if let Some(e) = early.filter(|e| e.holds(&guard)) {
        let run = Run {
            shape: &e.shape,
            stmt: &e.stmt,
            bound: None,
            mask: e.mask.as_ref(),
        };
        return rest_run(db, cfg, who, key, guard, run, ready, NoRow);
    }
    // Refused here by what the lock shows -- a collection another write
    // dropped, a field it changed -- it waits for that; refused by the
    // request alone -- a path no route takes, a body that is no JSON --
    // it waits for nothing ([`api::refusal_read`]).
    // A path naming a collection the token may not reach is refused by
    // that ([`path_refusal`]), which reads nothing the writes made.
    let mut routed = api::route(&guard, req);
    let routed = match &mut routed {
        Ok(r) => r,
        Err(e) => {
            if let Some(told) = path_refusal(who, req) {
                return refused_under(db, cfg, guard, false, error_response(&told));
            }
            let read = read_from_writes(e) && api::refusal_read(req, e);
            return refused_under(db, cfg, guard, read, error_response(e));
        }
    };
    let mut mask = None;
    let compares = api::routed_compares(req, &routed.statement);
    let stmt = (&mut routed.statement, compares);
    let bound = match rest_scoped(who, &guard, stmt, &mut mask) {
        Ok(b) => b,
        Err((e, read)) => {
            if let Some(told) = path_refusal(who, req) {
                return refused_under(db, cfg, guard, false, error_response(&told));
            }
            let e = match (e, req.method, routed.row) {
                (Error::Denied(_), Method::Put, Some(_)) => put_row_refused(),
                (e, _, _) => e,
            };
            return refused_under(db, cfg, guard, read, error_response(&e));
        }
    };
    let run = Run {
        shape: &routed.shape,
        stmt: &routed.statement,
        bound,
        mask: mask.as_ref(),
    };
    match routed.row {
        None => rest_run(db, cfg, who, key, guard, run, ready, NoRow),
        Some(id) => row_run(db, cfg, req, who, key, guard, run, ready, id),
    }
}

/// A scoped token's `PUT /<name>/<id>`, refused (403) whatever its
/// preconditions: it names its row's id, which a scoped token never puts
/// (`access`'s `put`, an insert without `id` alone) -- a `PUT` writes over
/// a row, every field it leaves out gone, and would write over one the
/// token cannot see. The server's token's alone; told here by the route,
/// which the statement's refusal names nothing of.
#[cold]
#[inline(never)]
fn put_row_refused() -> Error {
    Error::Denied(
        "PUT /<name>/<id> writes a row whole, the server's token's alone: a scoped token \
         changes a row with PATCH /<name>/<id> (under If-Match: the tag it read) and makes \
         one with POST /<name>"
            .into(),
    )
}

/// [`rest_run`] of a write to `/<name>/<id>`, holding the row to the
/// request's preconditions ([`RowAsk`]); the path read for its name here,
/// on that route alone. Out of line: a write naming no row tests the id and
/// goes on.
#[allow(clippy::too_many_arguments)]
#[inline(never)]
fn row_run(
    db: &Arc<RwLock<Database>>,
    cfg: &Config,
    req: &Request,
    who: &Who,
    key: Option<idempotent::Key>,
    guard: held::Writing<'_>,
    run: Run<'_>,
    ready: &mut fennec_core::engine::Prepared,
    id: i64,
) -> Response {
    let Some(name) = api::row_name(req) else {
        return rest_run(db, cfg, who, key, guard, run, ready, NoRow);
    };
    let pre = conditional::Preconditions::of(req);
    let ask = RowAsk { name, id, pre };
    rest_run(db, cfg, who, key, guard, run, ready, &ask)
}

/// The row `look` picks ([`api::row_select`]) as `who` is shown it --
/// `GET /<name>/<id>`'s answer, and the row a write to that path holds its
/// preconditions to -- written into `out` as the JSON object it is:
/// `false`, and `out` as it was, where `who` is shown no such row. One way
/// for both, so a tag is worked out of the same bytes whichever asks: the
/// stored document written out as JSON (`Database::query_json`) where no
/// field is withheld, else its row with the fields a read rule withholds
/// held out of it ([`shown`]) -- `query_json` writes byte for byte what
/// `rows_array_into` writes of rows (`tests/query_json.rs`). The server's
/// token reads `look` as it is, which `scoped` leaves a read as it was: a
/// copy of it moved through there was a kilobyte copied three times. Held
/// to `most` bytes, `--http-max-answer-bytes` for the read and none for a
/// write's tag ([`fennec_core::json::past_answer`] past them).
fn row_into(
    db: &Database,
    who: &Who,
    look: &Statement,
    out: &mut String,
    most: usize,
) -> fennec_core::error::Result<bool> {
    let mut mask = None;
    let held;
    let (stmt, bound) = match who.scope() {
        None => (look, None),
        Some(_) => {
            let (s, bound) = scoped_under(who, db, look.clone(), &[], &mut mask)?;
            held = s;
            (&held, bound)
        }
    };
    let start = out.len();
    // Held to the object it answers, written as `[{...}]` past `start`,
    // and refused naming the ceiling.
    let held = most.saturating_add(start + 2);
    let past = |e: Error| match &e {
        Error::Query(m) if m.starts_with(fennec_core::json::PAST_ANSWER) => {
            fennec_core::json::past_answer(most)
        }
        _ => e,
    };
    let written = match mask {
        None => db.query_json_within(stmt, &[], out, held).map_err(past)?,
        Some(_) => None,
    };
    let n = match written {
        Some(n) => n,
        None => {
            out.truncate(start);
            let shows = bound.as_ref().unwrap_or(who);
            match shown(shows, mask.as_ref(), db, db.query(stmt, &[])?) {
                api::Response2::Rows(rs) => {
                    if !fennec_core::json::rows_array_within(out, &rs, held) {
                        return Err(fennec_core::json::past_answer(most));
                    }
                    rs.rows.len()
                }
                _ => 0,
            }
        }
    };
    if n == 0 {
        out.truncate(start);
        return Ok(false);
    }
    // `[{...}]`: the object alone. An id names one row.
    out.pop();
    out.remove(start);
    Ok(true)
}

/// The tag ([`conditional::tag`]) of the row `name`'s `id` as `who` is
/// shown it under the lock `db` is held by; none where it is shown no such
/// row. Written out in the connection's spare body, which a write's answer
/// leaves free: grown from nothing, a row of 66 bytes was three allocations
/// a look.
fn row_tag(
    db: &Database,
    who: &Who,
    name: &str,
    id: i64,
) -> fennec_core::error::Result<Option<conditional::Tag>> {
    let mut buf = String::from_utf8(http::spare_body()).unwrap_or_default();
    let found = row_into(db, who, &api::row_select(name, id), &mut buf, usize::MAX);
    let tag = matches!(found, Ok(true)).then(|| conditional::tag(buf.as_bytes()));
    http::give_back(buf.into_bytes());
    found.map(|_| tag)
}

/// What [`looked`] finds: whether a `PUT` makes its row, or the refusal of
/// the write and whether it was read from the database -- boxed, the path
/// a client asking for the check alone takes.
type Looked = std::result::Result<bool, Box<(Response, bool)>>;

/// [`rest_run`]'s look at the row a write to `/<name>/<id>` names, under
/// the write lock `db` is held by, before the write's block opens: whether
/// a `PUT` makes it (`put`), or the refusal of a precondition it fails --
/// 412, read from what other writes left, so it waits for them as such a
/// refusal does -- and whether that refusal was read from the database.
/// Out of line, as [`tag_after`] is, and asked through [`Asks`]: written
/// into `rest_run`, which every REST write runs, the row's statement -- a
/// kilobyte -- and its buffer sat in the frame of a write by a filter too,
/// which ran 324 instructions of its own code past main's in a trace of
/// one call (150 of them the path read for a row's name, now read on that
/// route alone); now 14, `route`'s, `handle`'s and `rest_write`'s.
#[cold]
#[inline(never)]
fn looked(db: &Database, who: &Who, ask: &RowAsk<'_>, stmt: &Statement) -> Looked {
    let put = matches!(stmt, Statement::Put { .. });
    if !ask.pre.any() && !put {
        return Ok(false);
    }
    let now = row_tag(db, who, ask.name, ask.id)
        .map_err(|e| Box::new((error_response(&e), read_from_writes(&e))))?;
    match ask.pre.refused(now.as_ref().map(conditional::Tag::as_str)) {
        Some(failed) => Err(Box::new((failed, true))),
        None => Ok(put && now.is_none()),
    }
}

/// A conditional write's `ETag`: the row's tag as the write `stmt` left
/// it, worked out under its lock, before another write moves it; none for
/// a delete, or a write sent with no precondition.
#[cold]
#[inline(never)]
fn tag_after(
    db: &Database,
    who: &Who,
    ask: &RowAsk<'_>,
    stmt: &Statement,
) -> Option<conditional::Tag> {
    if !ask.pre.any() || matches!(stmt, Statement::Delete { .. }) {
        return None;
    }
    row_tag(db, who, ask.name, ask.id).ok().flatten()
}

/// `GET /<name>/<id>`'s answer, the row read as [`row_into`] found it: the
/// object and its tag in `ETag`, 304 where `If-None-Match` names that tag,
/// 412 where `If-Match` names another; 404 where there is no such row,
/// whatever the preconditions -- the standard has a server answer what it
/// would without them where that is no success. The tag is worked out
/// after the read lock.
fn row_read(
    req: &Request,
    who: &Who,
    (name, id): (&str, i64),
    found: fennec_core::error::Result<bool>,
    body: String,
) -> Response {
    match found {
        Ok(true) => {
            statements::rows(1);
            let tag = conditional::tag(body.as_bytes());
            let tag = tag.as_str();
            if let Some(answer) = conditional::Preconditions::of(req).read(Some(tag)) {
                http::give_back(body.into_bytes());
                return answer;
            }
            let mut row = Response::json(200, body).header("ETag", tag);
            row.no_transform = true;
            row
        }
        Ok(false) => {
            http::give_back(body.into_bytes());
            let e = Error::NotFound(format!("row {id} in collection `{name}`"));
            error_response(&e)
        }
        Err(e) => {
            http::give_back(body.into_bytes());
            error_response(&path_refusal(who, req).unwrap_or(e))
        }
    }
}

/// A REST write's statement as [`rest_write`] found it: read before the
/// write lock or under it, borrowed where it lies -- a `Statement` is a
/// kilobyte, and gathering the two ways into one value moved it again.
struct Run<'a> {
    shape: &'a api::Shape,
    stmt: &'a Statement,
    /// The token the write is checked and its rows shown as, where its
    /// rules were bound under the lock ([`scoped_under`]).
    bound: Option<Who>,
    mask: Option<&'a access::Mask>,
}

/// What a write to `/<name>/<id>` asks of its row: its collection, its id
/// and the request's preconditions on it.
#[derive(Clone, Copy)]
struct RowAsk<'a> {
    name: &'a str,
    id: i64,
    pre: conditional::Preconditions<'a>,
}

/// What [`rest_run`] asks of the row a write names, under its lock, before
/// the write ([`looked`]) and after it ([`tag_after`]). A type, not a
/// value: a write naming no row -- by a filter, `/all`, a `POST` -- runs
/// `rest_run` for [`NoRow`], which is the code it was, every look folded
/// away. With the row's ask carried through it as an `Option`, `rest_run`
/// ran 34 instructions of its own past main's in a trace of a write by a
/// filter, and over eight identities a build such a write was +100,
/// outside two standard errors; as a type, `rest_run` runs main's count
/// and the write -1, for a second copy of `rest_run`, `row_run`'s 5.8 KB of
/// the server.
trait Asks: Copy {
    /// A refusal of the write and whether it was read from the database,
    /// or whether a `PUT` makes its row.
    fn look(self, db: &Database, who: &Who, stmt: &Statement) -> Looked;
    /// The `ETag` a write that was made answers.
    fn tag(self, db: &Database, who: &Who, stmt: &Statement) -> Option<conditional::Tag>;
}

/// A write naming no row.
#[derive(Clone, Copy)]
struct NoRow;

impl Asks for NoRow {
    #[inline(always)]
    fn look(self, _: &Database, _: &Who, _: &Statement) -> Looked {
        Ok(false)
    }

    #[inline(always)]
    fn tag(self, _: &Database, _: &Who, _: &Statement) -> Option<conditional::Tag> {
        None
    }
}

impl Asks for &RowAsk<'_> {
    #[inline(always)]
    fn look(self, db: &Database, who: &Who, stmt: &Statement) -> Looked {
        looked(db, who, self, stmt)
    }

    #[inline(always)]
    fn tag(self, db: &Database, who: &Who, stmt: &Statement) -> Option<conditional::Tag> {
        tag_after(db, who, self, stmt)
    }
}

/// [`rest_write`]'s statement run under the write lock `guard`, answered,
/// and made durable once the lock is let go; `ask` what it asks of the row
/// it names ([`Asks`]).
#[allow(clippy::too_many_arguments)]
fn rest_run<A: Asks>(
    db: &Arc<RwLock<Database>>,
    cfg: &Config,
    who: &Who,
    key: Option<idempotent::Key>,
    mut guard: held::Writing<'_>,
    run: Run<'_>,
    ready: &mut fennec_core::engine::Prepared,
    ask: A,
) -> Response {
    let ttl = cfg.idempotency_ttl.as_millis() as i64;
    let Run {
        shape,
        stmt,
        bound,
        mask,
    } = run;
    if let Some(why) = over_ceiling(cfg.max_memory, &guard, stmt) {
        return refused(why);
    }
    // A write to `/<name>/<id>` under `If-Match` or `If-None-Match` is held
    // to the row as this write lock shows it, the lock that then writes
    // it: no write lands between the look and the write ([`looked`]). A
    // `PUT` looks whatever it was sent with: 201 where it makes the row.
    const MADE: api::Shape = api::Shape::Affected("written", 201);
    let shape = match ask.look(&guard, who, stmt) {
        Ok(false) => shape,
        Ok(true) => &MADE,
        Err(refusal) => return refused_under(db, cfg, guard, refusal.1, refusal.0),
    };
    if key.is_some() {
        // Only a block left open refuses it, which reads nothing a write
        // left.
        if let Err(e) = guard.begin() {
            return error_response(&e);
        }
    }
    let running = trace::span("execute");
    let shows = bound.as_ref().unwrap_or(who);
    // An insert of a few documents runs as it always did.
    let result = access::within(shows, stmt, || match ready.built() {
        0 => guard.execute_with(stmt, &[]),
        _ => guard.execute_ready(stmt, &[], ready, 0),
    })
    .map(|r| shown(shows, mask, &guard, r));
    drop(running);
    let bound = match &result {
        Err(e) => bound_by(who, &guard, e),
        Ok(_) => None,
    };
    let answer = |result: &fennec_core::error::Result<fennec_core::prelude::Response>| match result
    {
        Ok(resp) => {
            statements::rows(counted(resp));
            // A write's answer is what it landed, answered whole.
            api::render(resp, shape, fennec_core::VERSION, usize::MAX)
        }
        Err(e) => told_response(e, bound.as_deref()),
    };
    // A conditional write's answer carries the row's tag as it left it,
    // for the client's next one: worked out under this lock, before
    // another write moves it.
    let tagged = match result.is_ok() {
        true => ask.tag(&guard, who, stmt),
        false => None,
    };
    // A key keeps the answer, so it is made under the lock; without
    // one, after it, as before.
    let kept = match &key {
        Some(k) => {
            let resp = answer(&result);
            if let Err(e) = keyed(&mut guard, k, &resp, result.is_ok(), ttl) {
                return refused_under(db, cfg, guard, read_from_writes(&e), error_response(&e));
            }
            Some(resp)
        }
        None => None,
    };
    let seq = result.is_ok().then(|| At::of(&guard));
    let durability = match &result {
        Ok(_) => flush_for(cfg, &mut guard),
        Err(e) => refusal_durability(cfg, &mut guard, e),
    };
    let durability = match durability {
        Ok(d) => d,
        Err(e) => return error_response(&e),
    };
    drop(guard);
    if let Err(e) = await_durable(db, durability) {
        return error_response(&e);
    }
    // The tag pushed onto the answer where it lies: an answer moved
    // through a `match` was copied whole on every write.
    let mut out = with_seq(kept.unwrap_or_else(|| answer(&result)), seq);
    if let Some(t) = tagged {
        out.extra.push(("ETag".to_string(), t.as_str().to_string()));
        out.no_transform = true;
    }
    out
}

/// A `POST /<name>` read before the write lock: its body's documents as
/// the statement the write runs, read against the collection's schema as
/// it stood a moment before, and that schema, held. The write lock takes it
/// where the collection still holds that very schema ([`Early::holds`]):
/// [`api::route_put`] reads nothing else, so routed there it would be this
/// statement.
struct Early {
    schema: fennec_core::schema::SchemaCell,
    shape: api::Shape,
    stmt: Statement,
    mask: Option<access::Mask>,
}

impl Early {
    /// Whether `db` holds the schema the documents were read against: a
    /// change to a collection's schema copies it, so the same `Arc` is the
    /// same schema, and while this one is held its allocation is no other's.
    fn holds(&self, db: &Database) -> bool {
        db.collection(&self.schema.name)
            .is_ok_and(|c| Arc::ptr_eq(&c.schema, &self.schema))
    }
}

/// The bytes a `POST /<name>`'s body is read before the write lock from
/// ([`early_put`]) where it holds too few documents to build there: under
/// them its read under the lock is about a microsecond, and reading it
/// before -- a read lock more, the schema's count taken and let go, the
/// collection looked up again under the write lock -- took a row of a text
/// and an int 1.11 -> 1.14-1.16 us in process (the mean of 20 000), and
/// the same with this bound 1.20 -> 1.21. A row with a 128-dim vector,
/// read before, took what it did: 4.17 and 4.12 us at the median.
const EARLY_AT: usize = 1024;

/// A `POST /<name>`'s body read with no lock held, and its documents built
/// and encoded under the read lock where it writes [`PREPARE_AT`] or more
/// ([`Database::prepare`]), for the write lock to take as `/query`'s and
/// `/batch`'s puts are taken: under the write lock, every reader waiting,
/// a body of 1 000 rows was read, checked and built. Nothing for any other
/// write, for a token whose rules read other collections -- its statement
/// is bound under the write lock ([`scoped_under`]), so documents built
/// before it would be another statement's -- and for a body the read
/// refuses, which the write lock routes again for its answer. The
/// documents are built only against the schema the body was read against,
/// asked again under the read lock that builds them: built against one
/// that moved meanwhile, a write lock that found it still in place would
/// take documents read for the one before.
///
/// Nothing either for a body under [`EARLY_AT`] bytes that cannot hold
/// [`PREPARE_AT`] documents -- fewer `{` than that -- which is read under
/// the write lock as before.
///
/// [`PREPARE_AT`]: fennec_core::engine::PREPARE_AT
fn early_put(
    db: &RwLock<Database>,
    req: &Request,
    who: &Who,
    ready: &mut fennec_core::engine::Prepared,
) -> Option<Early> {
    if req.method != Method::Post || who.reaches_out() {
        return None;
    }
    let braces = || req.body.iter().filter(|&&b| b == b'{').count();
    if req.body.len() < EARLY_AT && braces() < fennec_core::engine::PREPARE_AT {
        return None;
    }
    // `/<name>`, as `req.segments()` would find it, with no `Vec` made.
    let name = req.path.trim_matches('/');
    if name.is_empty() || name.contains('/') {
        return None;
    }
    let schema = held::read(db).collection(name).ok()?.schema.clone();
    let routed = api::route_put(&schema, req).ok()?;
    let mut mask = None;
    let stmt = scoped(who, routed.statement, &[], &mut mask).ok()?;
    let stmts = [(&stmt, &[][..])];
    if fennec_core::engine::Prepared::worth(&stmts) {
        let g = held::read(db);
        if g.collection(name)
            .is_ok_and(|c| Arc::ptr_eq(&c.schema, &schema))
        {
            *ready = g.prepare(&stmts);
        }
    }
    Some(Early {
        schema,
        shape: routed.shape,
        stmt,
        mask,
    })
}

/// `/_schema`: a schema declared in code -- the description every SDK's
/// declarations compile to -- against the database.
///
/// ```text
/// GET  /_schema                      the database's schema as a description
/// POST /_schema/plan                 what an apply would do; writes nothing
/// POST /_schema/plan?mode=follow     what a client that does not own it lacks
/// POST /_schema/apply                migrations, then what only adds: one block
/// ```
///
/// The server owns its schema, so a client whose code declares one -- a
/// synced replica, an app over HTTP -- compares by default (`follow`:
/// everything it declares must be here as declared, and what is here beside
/// it is the server's). Applying is for the code that owns the database, a
/// deploy step running its migrations as drizzle-kit's `migrate` does: it
/// takes what reads and writes everything, the server's token, never a
/// scoped one. The plan and the apply are made under the write lock, so
/// nothing changes the schema between them.
fn handle_schema(db: &Arc<RwLock<Database>>, cfg: &Config, req: &Request, who: &Who) -> Response {
    // What each route reads of its query string, the one word it takes:
    // `POST /_schema/apply?dry_run=1` changed the schema, and a plan with
    // `mode` misspelt told a client whose schema was not there of nothing
    // refused.
    let asked = match (req.method, req.segments().as_slice()) {
        (Method::Get | Method::Head, ["_schema"]) => {
            api::one_word(req, "/_schema", "as", "fennecql")
        }
        (Method::Post, ["_schema", "plan"]) => {
            api::one_word(req, "/_schema/plan", "mode", "follow")
        }
        (Method::Post, ["_schema", "apply"]) => {
            let why = "`/_schema/apply` takes no query string: what it applies is its body";
            api::no_parameters(req, why).map(|()| false)
        }
        _ => Ok(false),
    };
    let asked = match asked {
        Ok(asked) => asked,
        Err(e) => return error_response(&e),
    };
    let body = std::str::from_utf8(&req.body).unwrap_or("");
    let full = matches!(who, Who::Full);
    // A scoped token's: the collections it may read, each without the
    // fields no read rule grants it.
    let visible = |db: &Database| -> Vec<fennec_core::schema::Schema> {
        db.collection_names()
            .iter()
            .filter(|n| who.scope().is_none_or(|s| s.readable(n)))
            .filter_map(|n| {
                let c = db.collection(n).ok()?;
                let shown = who.scope().and_then(|s| s.shown_schema(&c.schema));
                Some(shown.unwrap_or_else(|| fennec_core::schema::Schema::clone(&c.schema)))
            })
            .collect()
    };
    let outcome = match (req.method, req.segments().as_slice()) {
        (Method::Get | Method::Head, ["_schema"]) => {
            let guard = held::read(db);
            let schemas = visible(&guard);
            let fennecql = asked;
            // The statements bound to each collection's writes, to the
            // server's token alone: a binding's name, its text and the
            // collections it writes are the schema's, which a scoped token
            // is told nothing of (it learns the names its `wake` lines
            // grant from `/_whoami`). A broken one is listed so, which the
            // plan holds to no dependency.
            type Bound = (String, u8, String, String, Option<String>);
            let bound: Vec<Bound> = match full {
                true => (guard.statements().iter())
                    .filter_map(|s| {
                        let (c, events) = s.after.clone()?;
                        Some((c, events, s.name.clone(), s.text.clone(), s.broken.clone()))
                    })
                    .collect(),
                false => Vec::new(),
            };
            // The scheduled statements, to the server's token alone too, as
            // `statements` lists them, written here under the lock.
            let mut scheduled = match full && guard.holds_schedules() {
                true => scheduled_into(&guard, fennecql),
                false => String::new(),
            };
            // The webhook consumers after them, to the server's token alone
            // as well, each with its hook and whether this server holds a
            // secret for it.
            if full && guard.statements().iter().any(|s| s.hook.is_some()) {
                hooked_into(&guard, fennecql, &mut scheduled);
            }
            drop(guard);
            // `?as=fennecql`: the same description with its collections as
            // the statements that make them -- what the studio shows a
            // collection as, written by the engine rather than again in
            // the page, and a body `/_schema/plan` takes back as it is --
            // the bindings after them, each after the collections it names,
            // and the scheduled ones and the webhook consumers last.
            if fennecql {
                let mut text = with_id_note(&schemas);
                for (.., def, broken) in &bound {
                    definition_into(&mut text, def, broken.as_deref());
                }
                text.push_str(&scheduled);
                let mut out = String::from("{\"format\":1,\"fennecql\":");
                fennec_core::json::escape_into(&mut out, &text);
                out.push('}');
                return Response::json(200, out);
            }
            // Each collection's bindings beside it, by name, events and
            // text: what `/_schema/plan` reads back (`fennec_ql::bound_into`).
            let mut described = fennec_core::declared::describe_with(&schemas, |name, out| {
                let mut first = true;
                for (_, events, n, def, broken) in bound.iter().filter(|b| b.0 == name) {
                    out.push_str(if first { ",\"bindings\":[" } else { "," });
                    first = false;
                    out.push_str("{\"name\":");
                    fennec_core::json::escape_into(out, n);
                    out.push_str(",\"events\":");
                    let named = fennec_core::named::Binding::events_named(*events);
                    fennec_core::json::escape_into(out, &named);
                    out.push_str(",\"text\":");
                    fennec_core::json::escape_into(out, def);
                    if let Some(why) = broken {
                        out.push_str(",\"broken\":");
                        fennec_core::json::escape_into(out, why);
                    }
                    out.push('}');
                }
                if !first {
                    out.push(']');
                }
            });
            // The scheduled statements and the webhook consumers after the
            // collections.
            if !scheduled.is_empty() {
                described.pop();
                described.push_str(&scheduled);
                described.push('}');
            }
            return Response::json(200, described);
        }
        (Method::Post, ["_schema", "plan"]) if asked => {
            // A scoped token compares what it may read: a collection it may
            // not is one the server does not have, for it, and which named
            // statements it holds is not said either.
            let schemas = visible(&held::read(db));
            let schemas: Vec<_> = schemas.iter().collect();
            let held =
                |name: &str, digest| full && fennec_abi::holds(&held::read(db), name, digest);
            fennec_abi::read_held(body, &held).map(|d| fennec_abi::Outcome {
                plan: fennec_core::declared::plan(
                    &schemas,
                    &d.collections,
                    fennec_core::declared::Mode::Follow,
                ),
                ..Default::default()
            })
        }
        (Method::Post, ["_schema", "plan" | "apply"]) if !full => return Response::error(
            403,
            "the schema is the server's: a scoped token compares (?mode=follow) and does not apply",
        ),
        (Method::Post, ["_schema", "plan"]) => {
            let mut guard = held::write(db);
            match own_declared(&mut guard, body) {
                Some(e) => Err(e),
                None => fennec_abi::schema(&mut guard, body, false, None),
            }
        }
        (Method::Post, ["_schema", "apply"]) => {
            if cfg.read_only {
                return read_only_refused(cfg);
            }
            return apply_schema(db, cfg, body);
        }
        _ => {
            return Response::error(
                404,
                "the schema is GET /_schema, POST /_schema/plan or /_schema/apply",
            )
        }
    };
    match outcome {
        Ok(o) => Response::json(200, o.json()),
        Err(e) => error_response(&e),
    }
}

/// The scheduled statements `db` holds as `GET /_schema` describes them,
/// written straight from its table: as `?as=fennecql`'s definitions, or as
/// the description's `,"schedules":[{"name","schedule","text","next",
/// "last","held"}]`, `"broken"` after the text of one that is -- what
/// `/_schema/plan` reads back as their definitions (`fennec_ql::bound_into`),
/// holding a broken one to no dependency; the clock's three are the
/// server's to tell. Out of line, as a schema holding none never comes
/// here.
#[cold]
#[inline(never)]
fn scheduled_into(db: &Database, fennecql: bool) -> String {
    use fennec_core::json::{escape_into, value_into};
    let mut out = String::new();
    let now = db.clock_for_schedules();
    for s in db.statements().iter().filter(|s| s.schedule.is_some()) {
        if fennecql {
            definition_into(&mut out, &s.text, s.broken.as_deref());
            continue;
        }
        out.push_str(match out.is_empty() {
            true => ",\"schedules\":[",
            false => ",",
        });
        let [schedule, next, last, held] = db.schedule_shown(s, now);
        out.push_str("{\"name\":");
        escape_into(&mut out, &s.name);
        out.push_str(",\"schedule\":");
        value_into(&mut out, &schedule);
        out.push_str(",\"text\":");
        escape_into(&mut out, &s.text);
        if let Some(why) = &s.broken {
            out.push_str(",\"broken\":");
            escape_into(&mut out, why);
        }
        for (k, v) in [
            (",\"next\":", next),
            (",\"last\":", last),
            (",\"held\":", held),
        ] {
            out.push_str(k);
            value_into(&mut out, &v);
        }
        out.push('}');
    }
    if !fennecql && !out.is_empty() {
        out.push(']');
    }
    out
}

/// The webhook consumers `db` holds as `GET /_schema` describes them,
/// written onto `out` after its scheduled statements: as `?as=fennecql`'s
/// definitions, or as the description's `,"hooks":[{"name","hook","text",
/// "armed"}]`, `"broken"` after the text of one that is -- what
/// `/_schema/plan` reads back as their definitions (`fennec_ql::bound_into`),
/// held to the hook each is listed with; `armed`, whether this server holds
/// a secret for it, is the server's to tell. Never a secret. Out of line, as
/// a schema holding none never comes here.
#[cold]
#[inline(never)]
fn hooked_into(db: &Database, fennecql: bool, out: &mut String) {
    use fennec_core::json::escape_into;
    let mut first = true;
    for s in db.statements().iter() {
        let Some(hook) = &s.hook else {
            continue;
        };
        if fennecql {
            definition_into(out, &s.text, s.broken.as_deref());
            continue;
        }
        out.push_str(if first { ",\"hooks\":[" } else { "," });
        first = false;
        out.push_str("{\"name\":");
        escape_into(out, &s.name);
        out.push_str(",\"hook\":");
        escape_into(out, hook);
        out.push_str(",\"text\":");
        escape_into(out, &s.text);
        if let Some(why) = &s.broken {
            out.push_str(",\"broken\":");
            escape_into(out, why);
        }
        out.push_str(match db.hook_armed(hook) {
            true => ",\"armed\":true}",
            false => ",\"armed\":false}",
        });
    }
    if !first {
        out.push(']');
    }
}

/// A definition as `GET /_schema?as=fennecql` writes it after the
/// collections: as written, or -- broken, naming what the schema no longer
/// holds -- each line a comment under the reason, so the text reads back
/// declaring only what its collections can hold, and the plan leaves the
/// statement as it stands (slice 5's review).
fn definition_into(out: &mut String, def: &str, broken: Option<&str>) {
    // Up to its last byte that is no `;` and no ASCII space: a text is
    // stored as written, and `char`'s whitespace was a table's walk here.
    let end = (def.bytes()).rposition(|b| b != b';' && !b.is_ascii_whitespace());
    let def = def.get(..end.map_or(0, |e| e + 1)).unwrap_or(def);
    let Some(why) = broken else {
        out.push_str(def);
        out.push_str(";\n");
        return;
    };
    commented(out, "-- broken: ", why);
    commented(out, "-- ", def);
}

/// `text` as FennecQL comments, `lead` before its first line and a line
/// break going on as a comment: the standard library's line splitting and
/// `replace` were 2 KB here, and the two inlined 1.5.
#[inline(never)]
fn commented(out: &mut String, lead: &str, text: &str) {
    out.push_str(lead);
    let mut rest = text;
    while let Some(end) = rest.bytes().position(|b| b == b'\n') {
        out.push_str(rest.get(..end).unwrap_or_default());
        out.push_str("\n-- ");
        rest = rest.get(end + 1..).unwrap_or_default();
    }
    out.push_str(rest);
    out.push('\n');
}

/// `POST /_admin/tenants/<t>/query`: one read of a tenant, answered as
/// `/query` answers it with the server's own authority, for a router's
/// query across tenants. A statement that writes is refused before it
/// runs, in words of its own, and the read runs in read-only mode as well,
/// which refuses one again: two locks on the one door that lets a token
/// meant for moving tenants near their rows. Counted among the tenant's
/// statements and in the slow log, as a read under its prefix is: it is the
/// tenant's load.
/// The collections as the FennecQL that makes them, after a comment naming
/// the `id` no field declares: shown none, agents reading a schema asked
/// for `rowid` or `_id`, and failed. A comment, so the text is still one
/// `/_schema/plan` takes back as it is; none where there is no collection.
pub(crate) fn with_id_note<S: std::borrow::Borrow<Schema>>(schemas: &[S]) -> String {
    let text = fennec_core::declared::fennecql(schemas);
    match text.is_empty() {
        true => text,
        false => format!(
            "-- every row also has an `id`, an int the database makes: `where id = 1`\n{text}"
        ),
    }
}

pub(crate) fn admin_query(t: &tenants::Tenant, cfg: &Config, req: &Request) -> Response {
    // Its body was held to `max_body` as it was read: no route but an
    // image's import reads past it ([`body_ceiling`]).
    let started = std::time::Instant::now();
    let resp = {
        // Held against a freeze as any request of the tenant's is: a move
        // waits for the read rather than delete the file under it.
        let _held = t.enter();
        match writes(&t.db, &req.body) {
            Some(word) => Response::error(
                403,
                &format!("a query across tenants reads, and `{word}` writes"),
            ),
            None => {
                let read_only = Config {
                    read_only: true,
                    ..cfg.clone()
                };
                handle_query(&t.db, &read_only, req, &Who::Full)
            }
        }
    };
    let took = started.elapsed();
    let failed = resp.status >= 400;
    let what = || {
        let mut s = format!("{} {} ", req.method.name(), req.target);
        s.push_str(&String::from_utf8_lossy(&req.body));
        s
    };
    metrics::record(took, failed, Some(t.name()), what);
    statements::record(Some(t.name()), &what(), took, failed);
    resp
}

/// The first word of a `/query` body's statement where it writes -- a
/// call's name with it, where the tenant's statement of that name writes;
/// `None` for a read, a call whose statement reads (or which none here can
/// run, refused as it is judged), and a body that does not parse, which
/// the read's own parse then refuses with its error.
fn writes(db: &RwLock<Database>, body: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(body).ok()?;
    let obj = fennec_core::json::parse_object_listing(text, "params").ok()?;
    let sql = obj.iter().find_map(|(k, v)| match v {
        Value::Text(s) if k == "query" || k == "sql" => Some(s.as_str()),
        _ => None,
    })?;
    let stmt = api::parsed(sql).ok()?;
    if let Statement::Call(c) = &*stmt {
        return (held::read(db).call_reads(c) == Some(false)).then(|| format!("call {}", c.name));
    }
    match stmt.is_read_only() {
        true => None,
        false => Some(sql.split_whitespace().next().unwrap_or("").to_string()),
    }
}

/// Why the description `body` reaches a collection of the server's own
/// where it does -- one it declares, or one a migration `db` would run
/// makes, changes or writes: refused before anything is planned, as the
/// server's token's own statement is (`access::own_refused`), since a
/// declared collection is a `create` and a migration runs as a statement
/// of that token's. Asked under the write lock the plan or the apply
/// takes, of the migrations still to run there alone
/// ([`fennec_abi::unrecorded`]): one `db` recorded ran before these
/// collections were the server's -- a `drop collection _old` an app's list
/// keeps, as the list only grows -- and runs never again, and on a
/// database holding none of its own collections the list is recorded
/// unrun; asked of every one, such a list was refused at every plan after.
/// A description `GET /_schema` writes declares none, leaving them out. A
/// body that does not read is left to the plan, which says why.
fn own_declared(db: &mut Database, body: &str) -> Option<fennec_core::error::Error> {
    own_described(body).or_else(|| own_migrations(db, body))
}

/// [`own_declared`]'s first half, which reads the description alone and
/// takes no lock: a collection of the server's own it declares. Its
/// definitions are read as any database might hold them: refused here for one
/// the plan then takes as this file's (`fennec_abi::holds`), the description
/// went unasked.
fn own_described(body: &str) -> Option<fennec_core::error::Error> {
    let d = fennec_abi::read_held(body, &|_, _| true).ok()?;
    (d.collections.iter())
        .find(|s| fennec_core::declared::own(&s.name))
        .map(|s| access::own_refusal(&s.name))
}

/// [`own_declared`]'s second half, under the write lock: a migration still
/// to run that reaches one.
fn own_migrations(db: &mut Database, body: &str) -> Option<fennec_core::error::Error> {
    let d = fennec_abi::read_held(body, &|_, _| true).ok()?;
    let texts = fennec_core::declared::migration_texts(&d).ok()?;
    let (pending, runs) = fennec_abi::unrecorded(db, &texts).ok()?;
    texts[pending]
        .iter()
        .filter(|_| runs)
        .filter_map(|t| fennec_ql::parse(t).ok())
        .flatten()
        .find_map(|s| access::own_refused(&s).err())
}

/// `POST /_schema/apply`, and a tenant's schema as a router creates it
/// (`POST /_admin/tenants/<t>/schema`): the description's migrations, then
/// what only adds, one block under the write lock, synced as a write is.
/// 409 with the plan's refusals, which write nothing.
pub(crate) fn apply_schema(db: &Arc<RwLock<Database>>, cfg: &Config, body: &str) -> Response {
    // A description reaching the server's own collections is refused
    // before it is a write, as `/query` refuses the server token's own
    // statement (`own_answer`): never counted a write's (`metrics::wrote`),
    // and one declaring such a collection is told its 403 whatever the
    // tenant's write rate, which it reads off the body alone.
    if let Some(e) = own_described(body) {
        return error_response(&e);
    }
    // The rate before the lock, as every write's: a tenant past it is
    // told the 429 at once, counted a write as `/query`'s is, and takes no
    // lock it would only let go. A migration still to run reaching the
    // server's own is the record's to tell, under the lock, so a tenant
    // past its rate sending one hears the 429 first.
    if let Err(refused) = quota::writing() {
        metrics::wrote();
        return refused;
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64);
    let mut guard = held::write(db);
    let r = match own_migrations(&mut guard, body) {
        Some(e) => Err(e),
        None => {
            metrics::wrote();
            fennec_abi::schema(&mut guard, body, true, Some(now))
        }
    };
    let durability = match &r {
        Ok(o) if o.applied => flush_for(cfg, &mut guard),
        // Refused, or finding everything there as declared (`applied:
        // false`), the plan is read from the schema other writes left: an
        // apply sent again while the first one's fsync ran was told there
        // was nothing to do, of a schema a power loss could take back.
        Ok(_) => settled(cfg, &mut guard),
        Err(e) => refusal_durability(cfg, &mut guard, e),
    };
    let durability = match durability {
        Ok(d) => d,
        Err(e) => return error_response(&e),
    };
    let seq = At::of(&guard);
    drop(guard);
    if let Err(e) = await_durable(db, durability) {
        return error_response(&e);
    }
    match r {
        Ok(o) if o.plan.refusals.is_empty() => with_seq(Response::json(200, o.json()), Some(seq)),
        Ok(o) => Response::json(409, o.json()),
        Err(e) => error_response(&e),
    }
}

/// Lands the block a keyed write ran in with its key and answer, or puts it
/// back when the write failed: a failed write keeps no key, and is made
/// when sent again.
fn keyed(
    db: &mut Database,
    key: &idempotent::Key,
    resp: &Response,
    ok: bool,
    ttl: i64,
) -> fennec_core::error::Result<()> {
    if !ok {
        db.rollback();
        return Ok(());
    }
    if let Err(e) = idempotent::keep(db, key, resp, ttl).and_then(|_| db.commit()) {
        db.rollback();
        return Err(e);
    }
    Ok(())
}

/// `If-None-Match` on a write of `/query`, `/batch` or `/_call`'s, refused
/// ([`conditional::off_row`]): it holds a read's poll to its answer, a
/// write to the row `/<name>/<id>` names, and a statement's write to
/// neither.
const NONE_MATCH_WRITTEN: &str = "If-None-Match on a write holds one row: PATCH, PUT or DELETE \
     /<name>/<id>; at /query, /batch and /_call it is a read's poll";

/// Raw FennecQL: parsed first (without a lock), then whether it reads or writes
/// is read off the statement itself.
fn handle_query(db: &Arc<RwLock<Database>>, cfg: &Config, req: &Request, who: &Who) -> Response {
    let body = match std::str::from_utf8(&req.body) {
        Ok(b) => b,
        Err(_) => return Response::error(400, "the body is not UTF-8"),
    };
    let read = api::alone(db, body, || idempotent::a_replicas(req));
    timing::lap(timing::Phase::Exactly);
    match read {
        Ok(read) => run_query(db, cfg, req, who, body, read),
        Err(e) => refused_unread(db, cfg, (req, who), error_response(&e)),
    }
}

/// `refused`, what a `/query` or a `/batch` is told whose body does not read --
/// a text that does not parse, a list that does not fit what the texts name --
/// or the answer its key kept, where it kept one of this very request. An older
/// release read the body and landed its write, the answer was lost on the way,
/// and the client's own retry met the server upgraded: told that it was
/// refused, the app had a write it was never told of.
///
/// Asked of a refusal alone, under a read lock, since no key is kept here. A
/// key that came with another request says nothing of this one. The answer is a
/// write's ([`metrics::wrote`]), which a tenant's lease is asked about.
#[cold]
#[inline(never)]
fn refused_unread(
    db: &RwLock<Database>,
    cfg: &Config,
    (req, who): (&Request, &Who),
    refused: Response,
) -> Response {
    let Ok(Some(key)) = idempotent::key(req, who) else {
        return refused;
    };
    let ttl = cfg.idempotency_ttl.as_millis() as i64;
    let kept = idempotent::replay(&held::read(db), &key, ttl, cfg.sync_on_write);
    match kept {
        Some(kept) if !kept.of_another() => {
            metrics::wrote();
            kept.answer(db)
        }
        _ => refused,
    }
}

/// `POST /_call/<name>`: the `call <name> $1` it stands for, its body's
/// `params` the one parameter, run as `/query` runs that statement -- the
/// rate, the grant, the claims, the key, the wait, the lock and the
/// answer alike, so a call answers the same whichever way it came, in the
/// order `docs/design/named-statements.md`'s *Surfaces* sets out. Parsed
/// nothing: the body's tree is the definition's.
fn handle_call(
    db: &Arc<RwLock<Database>>,
    cfg: &Config,
    req: &Request,
    who: &Who,
    name: &str,
) -> Response {
    let body = match std::str::from_utf8(&req.body) {
        Ok(b) => b,
        Err(_) => return Response::error(400, "the body is not UTF-8"),
    };
    let (stmt, params) =
        match api::parse_call(name, body).and_then(|(s, p)| api::exactly_call(db, body, s, p)) {
            Ok(v) => v,
            Err(e) => return error_response(&e),
        };
    // Its body's comparisons are the engine's to ask, as it runs.
    let read = api::Alone {
        stmt,
        params,
        compares: Compares::default(),
    };
    run_query(db, cfg, req, who, body, read)
}

/// A statement read from `/query`'s body, or `/_call/<name>`'s call, run
/// and answered. `body` is the text a read's tag is worked out over.
fn run_query(
    db: &Arc<RwLock<Database>>,
    cfg: &Config,
    req: &Request,
    who: &Who,
    body: &str,
    read: api::Alone,
) -> Response {
    let api::Alone {
        stmt,
        params,
        compares,
    } = read;
    // `If-Match` holds a write to the row `/<name>/<id>` names, and a
    // statement names none: refused whatever it runs, before it is charged
    // or asked anything, never made as a write that is not conditional.
    // `If-None-Match` is a read's poll ([`etag`]), refused on a write
    // below. One pass over the headers, a byte of each looked at.
    let pre = conditional::Preconditions::of(req);
    if pre.if_match() {
        return conditional::off_row(
            "If-Match holds a write to one row: PATCH, PUT or DELETE /<name>/<id>, never \
             /query, /batch or /_call",
        );
    }
    // A scoped caller's call is charged against `--call-rate` once its
    // token is known, before anything of the statement is asked.
    if let Some(r) = calls::admitted(cfg.call_rate, who, db, std::iter::once(&*stmt)) {
        return r;
    }
    // A read is the same sent twice, and keeps no key.
    let key = match stmt.is_read_only() {
        true => None,
        false => match idempotent::key(req, who) {
            Ok(k) => k,
            Err(refusal) => return refusal,
        },
    };
    if key.is_some() && !stmt.fits_block() {
        return Response::error(
            400,
            "a compact cannot be put back, and takes no Idempotency-Key",
        );
    }
    // A token whose rules read other collections is held to them as they
    // answer under the lock that runs the statement ([`scoped_under`]), from
    // the statement as sent; held to them here, it is checked, planned if
    // held ([`waits`]), and its inner `get`s left for the engine.
    let unscoped = who.reaches_out().then(|| Arc::clone(&stmt));
    let sent = as_sent(who, compares, || Arc::clone(&stmt));
    // The statement parsed is shared (`api::parse_query`): a scope is ANDed
    // into a copy of it.
    let mut mask = None;
    let stmt = match who.scope() {
        // As [`scoped`] holds it, the parse left shared: the name's first
        // byte asked here, the refusal made out of line.
        None => match access::own_written(&stmt) {
            None => stmt,
            Some(name) => return own_answer(name),
        },
        Some(_) => match scoped(who, Arc::unwrap_or_clone(stmt), &params, &mut mask) {
            Ok(s) => Arc::new(s),
            Err(e) => return error_response(&e),
        },
    };
    let mask = mask.as_ref();
    // A call whose statement reads is a read, answered wherever reads are;
    // one that writes goes on as the write it is.
    if let Some(resp) = read_call(db, cfg, req, who, &stmt, &params, key.as_ref()) {
        return resp;
    }
    if cfg.read_only && !stmt.is_read_only() {
        if let Err(e) = judged_read_only(db, cfg, who, &stmt, &params) {
            return error_response(&e);
        }
        return read_only_refused(cfg);
    }
    if !stmt.is_read_only() {
        if pre.if_none_match() {
            return conditional::off_row(NONE_MATCH_WRITTEN);
        }
        metrics::wrote();
        if let Err(refused) = quota::writing() {
            return refused;
        }
    }
    // `Fennec-Wait`: a `set` or a `del` that writes nothing is held until it
    // can ([`waits`]). Asked of the statement as the token runs it.
    let wait = match waits::asked(req) {
        Err(why) => return Response::error(400, why),
        Ok(w) => w.is_some() && !stmt.is_read_only(),
    };
    if wait {
        if let Err(e) = waits::holdable(db, who, &stmt, &params) {
            return error_response(&e);
        }
    }

    // Asked of a write that may grow the data, under a ceiling: the read
    // lock taken for every write, ceiling or none, paid for the one a call
    // that reads takes to ask its statement ([`read_call`]). A call is
    // asked here too, by its body, only under a ceiling. A `del` is asked
    // under the write lock it takes anyway, below: it grows the data only
    // by what a statement bound to it writes ([`grows_bound`]), which its
    // collection's byte answers there, so a `del` takes no lock it did not.
    if cfg.max_memory != 0 && grows(&stmt) {
        let guard = db.read().unwrap_or_else(|e| e.into_inner());
        if let Some(why) = over_ceiling(cfg.max_memory, &guard, &stmt) {
            return refused(why);
        }
    }
    if let Some(k) = &key {
        let stmt = (&*stmt, mask, unscoped.as_deref());
        return keyed_query(db, cfg, who, k, stmt, &sent, (&params, wait));
    }
    // The change a write left the database at, for `Fennec-Seq`.
    let mut seq = None;
    // A read's `ETag` ([`etag`]).
    let mut tagged = None;
    // The statement bound to a write that refused it ([`bound_by`]).
    let mut bound = None;
    let result = if stmt.is_read_only() {
        // A long read is pinned under the read lock and run with none held
        // ([`Database::pin`]), so a writer waits for the pin rather than
        // the read. One that reached for an index the pin left out runs
        // again under the lock, as every read did before.
        let mut pin = true;
        loop {
            // A plain `get` is written out as JSON from the stored
            // documents, under the read lock; anything else is answered as
            // rows and rendered after it.
            let guard = held::read(db);
            // A read its client marked names where this copy stood as it
            // read -- a pinned one, as at its pin -- as a write's answer
            // does: a live query reading near sends its next run after it,
            // which a copy behind this one then waits for, where its rows
            // went back to before a write a run answered from home showed.
            // Every client takes a marked answer's position for nothing of
            // its own: it may be a replica's. An unmarked read names none.
            let at = cfg.marked.then(|| At::of(&guard));
            // A token whose rules read other collections: held to them as
            // they answer under this lock, and its rows shown by them.
            let (rebound, rebound_mask, bound);
            let (stmt, mask, who): (&Statement, _, &Who) = match &unscoped {
                None => (&stmt, mask, who),
                Some(sent) => {
                    let mut m = None;
                    match scoped_under(who, &guard, Statement::clone(sent), &params, &mut m) {
                        Ok((s, b)) => {
                            (rebound, rebound_mask, bound) = (s, m, b);
                            (
                                &rebound,
                                rebound_mask.as_ref(),
                                bound.as_ref().unwrap_or(who),
                            )
                        }
                        Err(e) => return error_response(&e),
                    }
                }
            };
            if let Err(e) = kinds_held(&guard, &sent, stmt, &params) {
                return error_response(&e);
            }
            // `If-None-Match` with the tag of an answer whose collections
            // no write has touched since: 304, the query not run (`poll`).
            // Asked for only: a read that sends none is answered as it
            // was, no tag worked out (the first poll sends `"0"`), nor the
            // headers read again for it.
            let asked = match pre.if_none_match() {
                true => req.header("if-none-match"),
                false => None,
            };
            // A scoped token's tag is its answer's own ([`content_tag`]):
            // the query runs every time, and 304 says only that its rows
            // are the rows it had. Tagged by the change counter, 304
            // against 200 -- and the 304's speed -- told it when anyone
            // wrote to what it reads, rows it may not see among them, and
            // the tag how many writes the database had taken.
            let by_content = asked.is_some() && who.scope().is_some();
            let tag = match by_content {
                true => None,
                false => asked.and_then(|_| etag(&guard, stmt, body)),
            };
            if let (Some(t), Some(asked)) = (&tag, asked) {
                if unchanged(&guard, stmt, asked) {
                    return Response::json(304, Vec::new()).header("ETag", t);
                }
            }
            let pinned = match pin {
                true => guard.pin(&[(stmt, &params[..])]),
                false => None,
            };
            let mut body = String::from_utf8(http::spare_body()).unwrap_or_default();
            let most = cfg.max_answer_bytes;
            let running = trace::span("execute");
            // Rows with a field masked are rows to mask, not the stored
            // bytes: `Ok(None)` is a `get` the JSON path leaves to `query`.
            let (json, guard) = match &pinned {
                Some(p) => {
                    drop(guard);
                    running.attr("fennec.pinned", true);
                    let json = match mask {
                        Some(_) => Some(Ok(None)),
                        None => p.query_json_within(stmt, &params, &mut body, most),
                    };
                    (json, None)
                }
                None => {
                    let json = match mask {
                        Some(_) => Ok(None),
                        None => guard.query_json_within(stmt, &params, &mut body, most),
                    };
                    (Some(json), Some(guard))
                }
            };
            match json {
                Some(Ok(Some(n))) => {
                    drop(guard);
                    drop(running);
                    timing::lap(timing::Phase::Execute);
                    statements::rows(n as u64);
                    let mut resp = with_seq(
                        Response::json(200, body).versioned(fennec_core::VERSION),
                        at,
                    );
                    if let Some(t) = &tag {
                        resp = resp.header("ETag", t);
                    }
                    if by_content {
                        resp = same_answer(resp, asked);
                    }
                    timing::lap(timing::Phase::Render);
                    return resp;
                }
                Some(Ok(None)) => http::give_back(body.into_bytes()),
                Some(Err(e)) => return error_response(&e),
                None => {
                    http::give_back(body.into_bytes());
                    running.forget();
                    pin = false;
                    continue;
                }
            }
            let r = match (&pinned, &guard) {
                (Some(p), _) => p
                    .query(stmt, &params)
                    .map(|r| r.map(|r| masked(who, mask, p.database(), r))),
                (None, Some(g)) => Some(g.query(stmt, &params).map(|r| masked(who, mask, g, r))),
                (None, None) => unreachable!("a read runs pinned or under the lock"),
            };
            drop(guard);
            let Some(r) = r else {
                running.forget();
                pin = false;
                continue;
            };
            drop(running);
            timing::lap(timing::Phase::Execute);
            tagged = tag;
            seq = at;
            break r;
        }
    } else if let Some(built) = {
        let running = trace::span("execute");
        running.attr("fennec.beside", true);
        // A compact says the file's size before and after, as
        // `--auto-compact`'s line does (`link::said_beside`).
        let compact = matches!(&*stmt, Statement::Compact(_));
        let before = compact.then(|| db.read().unwrap_or_else(|e| e.into_inner()).garbage());
        let began = std::time::Instant::now();
        let built = Database::maintain_held(db, &stmt);
        if built.is_none() {
            running.forget();
        }
        match (&built, before) {
            (Some((Ok(_), holds)), Some(before)) => {
                let after = db.read().unwrap_or_else(|e| e.into_inner()).garbage();
                link::said_beside(
                    "compact",
                    format_args!(
                        "compacted, {:.1} MB -> {:.1} MB",
                        before.file as f64 / 1e6,
                        after.file as f64 / 1e6
                    ),
                    began.elapsed(),
                    holds,
                );
            }
            // `index built on `c.f``, or that it was there already.
            (Some((Ok(Response2::Ok(done)), holds)), None) => link::said_beside(
                "create index",
                format_args!("{done}"),
                began.elapsed(),
                holds,
            ),
            _ => {}
        }
        built.map(|(r, _)| r)
    } {
        // `create index` and `compact` are built beside the database, with
        // no lock held; the index's record then waits for the disk as any
        // write does.
        let durability = match &built {
            Ok(_) => {
                let mut g = db.write().unwrap_or_else(|e| e.into_inner());
                seq = Some(At::of(&g));
                flush_for(cfg, &mut g)
            }
            // `create index`'s 409 is read from an index another made.
            Err(e) if cfg.sync_on_write => {
                let mut g = db.write().unwrap_or_else(|e| e.into_inner());
                refusal_durability(cfg, &mut g, e)
            }
            Err(_) => Ok(None),
        };
        let durability = match durability {
            Ok(d) => d,
            Err(e) => return error_response(&e),
        };
        if let Err(e) = await_durable(db, durability) {
            return error_response(&e);
        }
        built
    } else {
        // A `put` of many documents builds them beside the readers.
        let mut ready = match &unscoped {
            None => held::prepared(db, &[(&stmt, &params[..])]),
            Some(_) => fennec_core::engine::Prepared::default(),
        };
        let mut guard = held::write(db);
        if cfg.max_memory != 0 && matches!(*stmt, Statement::Delete { .. }) {
            if let Some(why) = over_ceiling(cfg.max_memory, &guard, &stmt) {
                return refused(why);
            }
        }
        let before = waits::now_ms();
        let mark = waits::Mark::of(&guard);
        // An MCP call tool's write, in a block of its own so that its
        // answer is held to the tool's bounds before it lands
        // ([`mcp::land`]); `false`, and no block, for every other request.
        let bounded = match mcp::open(&mut guard, &stmt) {
            Ok(b) => b,
            Err(refused) => {
                let (refused, read) = *refused;
                return refused_under(db, cfg, guard, read, refused);
            }
        };
        let running = trace::span("execute");
        let r = match &unscoped {
            None => access::judge_call(who, &guard, &stmt, &params)
                .and_then(|_| {
                    kinds_held(&guard, &sent, &stmt, &params)?;
                    access::run_as(who, &stmt, || {
                        guard.execute_ready(&stmt, &params, &mut ready, 0)
                    })
                })
                .map(|r| masked(who, mask, &guard, r)),
            Some(unscoped) => {
                let unscoped = (&**unscoped, sent.compares());
                run_bound(who, &mut guard, unscoped, &params)
            }
        };
        drop(running);
        if bounded {
            // Past the tool's bounds (413) or refused as it lands -- a
            // quota's 507 -- it is read from what other writes left, as
            // `/batch`'s stop at its land is.
            if let Some((refused, read)) = mcp::land(&mut guard, &r) {
                return refused_under(db, cfg, guard, read, refused);
            }
        }
        noted_call(&guard, &stmt);
        if let Err(e) = &r {
            bound = bound_by(who, &guard, e);
        }
        if r.is_ok() && defines(&stmt) {
            definitions_changed(cfg, &guard, std::iter::once(&*stmt));
        }
        let held = wait && held_run(&guard, (&stmt, &params), &r, (mark, before));
        seq = Some(At::of(&guard));
        // A held run's answer is kept back, and what it read is made
        // durable as its wait ends ([`held_answered`]): asked here too, a
        // refused run waited for the disk at every look of its group.
        let durability = match &r {
            _ if held => Ok(None),
            Ok(_) => flush_for(cfg, &mut guard),
            Err(e) => refusal_durability(cfg, &mut guard, e),
        };
        let durability = match durability {
            Ok(d) => d,
            Err(e) => return error_response(&e),
        };
        drop(guard);
        timing::lap(timing::Phase::Execute);
        if let Err(e) = await_durable(db, durability) {
            return error_response(&e);
        }
        timing::lap(timing::Phase::Durable);
        r
    };
    let resp = match result {
        Ok(resp) => {
            let resp = visible(who, resp);
            statements::rows(counted(&resp));
            let most = answer_most(cfg, &stmt);
            let out = with_seq(api::render_any(&resp, fennec_core::VERSION, most), seq);
            let out = match &tagged {
                Some(t) => out.header("ETag", t),
                None => out,
            };
            match stmt.is_read_only() && who.scope().is_some() {
                true => same_answer(out, req.header("if-none-match")),
                false => out,
            }
        }
        Err(e) => told_response(&e, bound.as_deref()),
    };
    timing::lap(timing::Phase::Render);
    resp
}

/// Whether a held request's run, `stmt` with `params` answering `r` under
/// the write lock `db`, wrote nothing and left the plan it is held by
/// ([`waits::plan`]): its answer is then kept back, and what it read made
/// durable as its wait ends ([`held_answered`]). Out of line and cold, as
/// a held request is rare: written into [`run_query`], the question took
/// a write through `/query` 70 instructions more than before it (`make
/// replay-bench`'s `put`, the median of 64 pairs run in turns); out of
/// line, 76 fewer, `waits::plan`'s code no longer laid out in the function.
#[cold]
#[inline(never)]
fn held_run(
    db: &Database,
    (stmt, params): (&Statement, &[Value]),
    r: &fennec_core::error::Result<Response2>,
    (mark, before): (waits::Mark, i64),
) -> bool {
    waits::wrote_nothing(stmt, r, db, mark) && waits::plan(db, &[(stmt, params)], before)
}

/// A read's tag: the change the database stands at as it answers, `"42"`
/// -- `"42.1"` on a database that adopted an image, the images it adopted
/// after the dot ([`unchanged`]) -- or none for a read whose answer can
/// change with no write: one reading a collection whose rows expire, or
/// calling `now()`. Sent back
/// as `If-None-Match`, it is answered 304 while no write has touched what
/// the read reads ([`unchanged`]): a page polling a query asks the server
/// to run it only once something it reads was written, rather than each
/// viewer holding a stream -- a thread each and a wake-up each at every
/// write (`FennecHttp.live`'s `poll`). An inner `get`'s collection is
/// among what it reads, at any depth (`access::statement_reads`): a write
/// there moves the list, as it moves a stream's ([`sse`]'s `Reach`).
/// Untagged before, such a read ran at every round.
fn etag(db: &Database, stmt: &Statement, text: &str) -> Option<String> {
    if !matches!(stmt, Statement::Select(_)) || text.contains("now(") {
        return None;
    }
    let expiring = db.expiring();
    let mut reads = Vec::new();
    access::statement_reads(stmt, &mut reads);
    if reads.iter().any(|c| expiring.iter().any(|e| e == c)) {
        return None;
    }
    Some(match db.adoptions() {
        0 => format!("\"{}\"", db.change_seq()),
        n => format!("\"{}.{n}\"", db.change_seq()),
    })
}

/// A scoped read's tag: a digest of its answer, so that it says nothing a
/// token's rows do not -- not when, nor how often, a collection was
/// written. Strong: the same bytes are the same answer.
fn content_tag(body: &[u8]) -> String {
    let d = crypto::sha256(body);
    let mut t = String::with_capacity(36);
    t.push_str("\"c");
    for b in &d[..16] {
        t.push(char::from_digit((b >> 4) as u32, 16).unwrap_or('0'));
        t.push(char::from_digit((b & 15) as u32, 16).unwrap_or('0'));
    }
    t.push('"');
    t
}

/// The bytes `stmt`'s answer may hold: `--http-max-answer-bytes` for a
/// read, refused past them as they are written, never cut; none for a
/// write, whose answer -- its `returning` rows -- is what it landed, and
/// told as a refusal would say it did not.
fn answer_most(cfg: &Config, stmt: &Statement) -> usize {
    match stmt.is_read_only() {
        true => cfg.max_answer_bytes,
        false => usize::MAX,
    }
}

/// A scoped read's answer, tagged by its content where a tag was asked
/// for, and 304 with no body where it is the one `asked` names.
fn same_answer(resp: Response, asked: Option<&str>) -> Response {
    let Some(asked) = asked else {
        return resp;
    };
    if resp.status != 200 {
        return resp;
    }
    let tag = content_tag(&resp.body);
    if asked.trim() == tag {
        http::give_back(resp.body);
        return Response::json(304, Vec::new()).header("ETag", &tag);
    }
    resp.header("ETag", &tag)
}

/// Whether no write since the change `asked` names -- an `ETag` [`etag`]
/// gave -- touched a collection `stmt` reads. A tag the change ring no
/// longer reaches, or a collection dropped since, is a change; so is one
/// naming other images adopted than the database's: an image replaces
/// what was read, and can land on the very change the tag names, where
/// the ring shows no write -- a replica's poll was answered 304 over the
/// rows it no longer held.
fn unchanged(db: &Database, stmt: &Statement, asked: &str) -> bool {
    if !matches!(stmt, Statement::Select(_)) {
        return false;
    }
    let tag = asked.trim().trim_matches('"');
    let (since, images) = tag.split_once('.').unwrap_or((tag, "0"));
    let (Ok(since), Ok(images)) = (since.parse::<u64>(), images.parse::<u64>()) else {
        return false;
    };
    if images != db.adoptions() {
        return false;
    }
    if since > db.change_seq() {
        return false;
    }
    let Some(written) = db.changed_collections_since(since) else {
        return false;
    };
    let mut reads = Vec::new();
    access::statement_reads(stmt, &mut reads);
    let hit = reads.into_iter().any(|c| written.iter().any(|w| w == c));
    !hit
}

/// A keyed statement of `/query`: under the write lock, in a block that
/// keeps its key and answer, beside the database for no index.
fn keyed_query(
    db: &Arc<RwLock<Database>>,
    cfg: &Config,
    who: &Who,
    key: &idempotent::Key,
    (stmt, mask, unscoped): (&Statement, Option<&access::Mask>, Option<&Statement>),
    sent: &Sent<Arc<Statement>>,
    (params, wait): (&[fennec_core::value::Value], bool),
) -> Response {
    let mut ready = match unscoped {
        None => held::prepared(db, &[(stmt, params)]),
        Some(_) => fennec_core::engine::Prepared::default(),
    };
    let mut guard = held::write(db);
    let ttl = cfg.idempotency_ttl.as_millis() as i64;
    if let Some(replay) = idempotent::replay(&guard, key, ttl, cfg.sync_on_write) {
        drop(guard);
        return replay.answer(db);
    }
    // An MCP call tool's statement that writes where the session takes no
    // writes, asked under this lock. The tools send no key, so none
    // reaches here today; held all the same.
    if let Some(refused) = mcp::writes_refused(&guard, stmt) {
        return refused_under(db, cfg, guard, true, refused);
    }
    // Only a block left open refuses it, which reads nothing a write left.
    if let Err(e) = guard.begin() {
        return error_response(&e);
    }
    let before = waits::now_ms();
    let mark = waits::Mark::of(&guard);
    let running = trace::span("execute");
    // A token whose rules read other collections: its rows shown as
    // [`run_bound`] answers them.
    let result = match unscoped {
        None => access::judge_call(who, &guard, stmt, params).and_then(|_| {
            kinds_held(&guard, sent, stmt, params)?;
            access::run_as(who, stmt, || {
                guard.execute_ready(stmt, params, &mut ready, 0)
            })
        }),
        Some(unscoped) => run_bound(who, &mut guard, (unscoped, sent.compares()), params),
    };
    drop(running);
    noted_call(&guard, stmt);
    // The answer kept with the key is the one the token is shown.
    let resp = match &result {
        Ok(r) => {
            statements::rows(counted(r));
            let r = match unscoped {
                None => shown(who, mask, &guard, r.clone()),
                Some(_) => visible(who, r.clone()),
            };
            api::render_any(&r, fennec_core::VERSION, answer_most(cfg, stmt))
        }
        // A binding's refusal named to the server's token, kept with the
        // key as it was told.
        Err(e) => told_response(e, bound_by(who, &guard, e).as_deref()),
    };
    // An MCP call tool's answer past its bounds, put back before it lands.
    // The tools send no key, so none reaches here today; held all the same.
    let past = match &result {
        Ok(r) if mcp::holding() => mcp::past(mcp::rows_of(r), &resp.body),
        _ => None,
    };
    if let Some(why) = past {
        guard.rollback();
        return refused_under(db, cfg, guard, true, Response::error(413, &why));
    }
    // Held, a run that wrote nothing keeps no key: the run that writes
    // keeps it with its rows, and one sent again with the key meanwhile
    // waits as this one does.
    if wait && waits::wrote_nothing(stmt, &result, &guard, mark) {
        guard.rollback();
        let held = waits::plan(&guard, &[(stmt, params)], before);
        let resp = with_seq(resp, Some(At::of(&guard)));
        // Held, its answer is kept back for its wait's end
        // ([`held_answered`]); with nothing to look for, it is not held, and
        // goes out now as a run's does, once what it read is durable.
        return match held {
            true => resp,
            false => {
                let read = result.as_ref().err().is_none_or(read_from_writes);
                refused_under(db, cfg, guard, read, resp)
            }
        };
    }
    if let Err(e) = keyed(&mut guard, key, &resp, result.is_ok(), ttl) {
        return refused_under(db, cfg, guard, read_from_writes(&e), error_response(&e));
    }
    let seq = result.is_ok().then(|| At::of(&guard));
    let durability = match &result {
        Ok(_) => flush_for(cfg, &mut guard),
        Err(e) => refusal_durability(cfg, &mut guard, e),
    };
    let durability = match durability {
        Ok(d) => d,
        Err(e) => return error_response(&e),
    };
    drop(guard);
    if let Err(e) = await_durable(db, durability) {
        return error_response(&e);
    }
    with_seq(resp, seq)
}

/// Whether `stmt` defines or drops a named statement: the one kind after
/// which a policy's `call` and `wake` lines, or the hooks file's hooks, may
/// name what the database no longer holds ([`definitions_changed`]). Asked
/// inline of every write that landed: one look at the statement's kind.
#[inline]
fn defines(stmt: &Statement) -> bool {
    matches!(
        stmt,
        Statement::CreateStatement(_) | Statement::DropStatement { .. }
    )
}

/// After `stmts` landed, one of them defining or dropping a statement
/// ([`defines`]): the policy's lines naming a statement it no longer holds
/// (`calls::after_drop`), and the hooks no statement takes or the
/// statements taking a hook the file does not name (`hooks::after_change`,
/// a file's server's alone), logged again. Out of line and cold, so that a
/// write defining nothing asks its statement's kind and calls nothing:
/// `hooks::after_change` called for every write was the most of what F4's
/// slice 3 added to a `/query` write's own code.
#[cold]
#[inline(never)]
fn definitions_changed<'a>(
    cfg: &Config,
    db: &Database,
    stmts: impl Iterator<Item = &'a Statement> + Clone,
) {
    calls::after_drop(cfg.access.as_deref(), db, None, stmts.clone());
    if !cfg.tenants {
        hooks::after_change(cfg.hooks.as_deref(), db, stmts);
    }
}

/// Notes a lone call for its slow line ([`metrics::called`]): its name, and
/// the version of it the write lock `db` held as it ran -- none where no
/// statement of that name was there to run.
fn noted_call(db: &Database, stmt: &Statement) {
    if let Statement::Call(c) = stmt {
        let version = db.statements().get(&c.name).map(|s| s.version);
        metrics::called(&c.name, version);
    }
}

/// A lone call whose statement reads, answered as a read
/// (`docs/design/named-statements.md`, slice 5): asked under the read lock
/// it then runs under ([`Database::call_reads`]) -- so a `drop` and a
/// `create` landing after the question cannot make it a write there --
/// judged as `who` ([`access::judged`]) and read by the read executor
/// ([`Database::read_call`]), pinned where it is long and then read with
/// no lock held. It takes no write lock, keeps no key and moves no
/// counter, so a replica, a read-only server and a marked read answer it;
/// its answer names the change it read at, as a read-only `/batch`'s does.
/// `None` where its statement writes, for the write path or read-only
/// mode's refusal to answer; and, under a tenant's freeze or lapsed lease
/// ([`Config::come_back`]), wherever this copy cannot read it -- none
/// there, or broken -- for the client to come back rather than be told
/// this copy's judgment. `None` at once for any other statement.
fn read_call(
    db: &Arc<RwLock<Database>>,
    cfg: &Config,
    req: &Request,
    who: &Who,
    stmt: &Statement,
    params: &[Value],
    key: Option<&idempotent::Key>,
) -> Option<Response> {
    let Statement::Call(c) = stmt else {
        return None;
    };
    let mut pin = true;
    let (result, at, body) = loop {
        let guard = held::read(db);
        match guard.call_reads(c) {
            Some(true) => {}
            None if !cfg.come_back => {}
            // An MCP call tool's, listed as a read, that writes as the
            // statement is under this lock where the session takes no
            // writes: refused here, before the write path counts it. Any
            // other goes on to the write path.
            Some(false) => return mcp::writes_refused(&guard, stmt),
            _ => return None,
        }
        // Asked once, of a call found to read: a header `Fennec-Wait` does
        // not take is the 400 it is for a `get`, and a key an earlier
        // call kept is answered as it was -- made once, as ever.
        if pin {
            if let Err(why) = waits::asked(req) {
                return Some(Response::error(400, why));
            }
            let ttl = cfg.idempotency_ttl.as_millis() as i64;
            if let Some(replay) =
                key.and_then(|k| idempotent::replay(&guard, k, ttl, cfg.sync_on_write))
            {
                drop(guard);
                // A call that reads keeps no key: one found was kept by a
                // writing call since made to read, and its answer is that
                // write's -- counted as a write's, and on a tenant asked of
                // the lease as one ([`answered_under_lease`]). Taken for a
                // read's, a lapsed node's kept 200 went out where it is
                // `outcome: unknown`.
                metrics::wrote();
                return Some(replay.answer(db));
            }
        }
        let callee = match access::judged(who, &guard, c, params) {
            Ok(callee) => callee,
            Err(e) => return Some(error_response(&e)),
        };
        noted_call(&guard, stmt);
        let running = trace::span("execute");
        let pinned = match pin {
            true => guard.pin_call(&callee),
            false => None,
        };
        // Its last statement's rows written out from the stored documents
        // where it is a plain `get`, as `/query`'s are, held to the
        // ceiling, or the call tool's bound where that is less.
        let mut body = String::from_utf8(http::spare_body()).unwrap_or_default();
        let most = mcp::answer_most(cfg.max_answer_bytes);
        let Some(p) = pinned else {
            break (
                guard.read_call_json_within(&callee, &mut body, most),
                At::of(&guard),
                body,
            );
        };
        let at = At {
            seq: p.change_seq(),
            history: http::history_of(&guard),
        };
        drop(guard);
        running.attr("fennec.pinned", true);
        match p.read_call_json_within(&callee, &mut body, most) {
            Some(r) => break (r, at, body),
            // A statement of it reached for an index the pin left out: the
            // call again under the lock, asked and judged there again.
            None => {
                http::give_back(body.into_bytes());
                running.forget();
                pin = false;
            }
        }
    };
    timing::lap(timing::Phase::Execute);
    let result = access::run_as(who, stmt, || result);
    // An MCP call tool's answer past the tool's bounds is refused, never
    // cut ([`mcp::past`]); a client's is answered whole.
    let past = match &result {
        Ok(fennec_core::engine::CallRead::Json(n)) => mcp::past(*n, body.as_bytes()),
        Ok(fennec_core::engine::CallRead::Answer(r)) => mcp::past_answer(r),
        Err(e) => mcp::past_writer(e, cfg.max_answer_bytes),
    };
    if let Some(why) = past {
        http::give_back(body.into_bytes());
        return Some(Response::error(413, &why));
    }
    let resp = match result {
        Ok(fennec_core::engine::CallRead::Json(n)) => {
            statements::rows(n as u64);
            let resp = Response::json(200, body).versioned(fennec_core::VERSION);
            timing::lap(timing::Phase::Render);
            return Some(with_seq(resp, Some(at)));
        }
        Ok(fennec_core::engine::CallRead::Answer(r)) => {
            statements::rows(counted(&r));
            let most = cfg.max_answer_bytes;
            with_seq(api::render_any(&r, fennec_core::VERSION, most), Some(at))
        }
        Err(e) => error_response(&e),
    };
    http::give_back(body.into_bytes());
    timing::lap(timing::Phase::Render);
    Some(resp)
}

/// The rows a response returned or changed, for the statements' counts.
fn counted(resp: &fennec_core::prelude::Response) -> u64 {
    match resp {
        fennec_core::prelude::Response::Rows(rs) => rs.rows.len() as u64,
        fennec_core::prelude::Response::Affected(n) => *n as u64,
        _ => 0,
    }
}

/// Batch: statements in order, under a single write lock, as **one block**:
/// every write in it lands, as one record, or none does
/// ([`Database::execute_block`]), a create, a drop or a `create index`
/// among them put back as they are. The first error puts back what the ones
/// before it did, and says so -- `completed` is 0. A batch holding a
/// `compact` runs each statement on its own instead: it stops at the first
/// error, and `completed` says
/// how many were applied. Either, every statement made, is answered once the
/// lock is let go, a read line past the ceiling stopping the answer there
/// with every statement said made ([`landed_past`]).
///
/// Out of line: with its after-statement logging out of line
/// ([`definitions_changed`]), LLVM inlined it into [`handle`], 3 522
/// instructions growing to 5 851, every request's dispatcher holding a
/// batch's frame.
#[inline(never)]
fn handle_batch(db: &Arc<RwLock<Database>>, cfg: &Config, req: &Request, who: &Who) -> Response {
    // As at `/query` ([`run_query`]): `If-Match` whatever the batch runs,
    // `If-None-Match` where it writes, which no line of it holds to a row.
    let pre = conditional::Preconditions::of(req);
    if pre.if_match() {
        return conditional::off_row(
            "If-Match holds a write to one row: PATCH, PUT or DELETE /<name>/<id>, never \
             /query, /batch or /_call",
        );
    }
    let body = match std::str::from_utf8(&req.body) {
        Ok(b) => b,
        Err(_) => return Response::error(400, "the body is not UTF-8"),
    };
    let unread = |refused| refused_unread(db, cfg, (req, who), refused);
    let lines = match api::parse_batch(body) {
        Ok(lines) => lines,
        Err(e) => return unread(error_response(&e)),
    };
    // Every line's parameters before the first runs, whose writes a batch
    // holding a `compact` leaves where a later line is refused.
    if !lines.iter().all(api::Query::counted) {
        if let Some((at, e)) = api::miscounted(body, &lines, idempotent::a_replicas(req)) {
            return unread(batch_stop(api::stop_of(&e), 0, at));
        }
    }
    let mut sent = SentLines::new();
    if lines.iter().any(|q| q.compares().any()) {
        let line = |q: &api::Query| as_sent(who, q.compares(), || Arc::clone(&q.stmt));
        sent.extend(lines.iter().map(line));
    }
    let stmts = match api::exactly_batch(db, body, lines) {
        Ok(v) => v,
        Err(e) => return error_response(&e),
    };
    if let Some(r) = calls::admitted(cfg.call_rate, who, db, stmts.iter().map(|(s, _)| s)) {
        return r;
    }
    // A scoped token's call runs outside its scope (`access::run_as`), and
    // the hook finds the scope by a thread-local set around the execution:
    // switching it inside one block is code in the engine, which knows
    // nothing of scopes. So such a `/batch` holds one call, and nothing
    // beside it -- two calls in one block, each refused by the other's
    // guard and holding the other's writes, are a composition whose
    // answers this version does not define. The server's token runs any.
    let calls = stmts
        .iter()
        .filter(|(s, _)| matches!(s, Statement::Call(_)));
    if who.scope().is_some() && calls.count() > 0 && stmts.len() > 1 {
        return Response::error(
            400,
            "a scoped token's /batch holds one call and nothing beside it: send each call \
             on its own",
        );
    }
    // A token whose rules read other collections is held to them as each
    // statement runs, as they answer then ([`run_bound`]): the line before
    // may have changed what they read -- a claim, then the courier
    // followed.
    let unscoped = who.reaches_out().then(|| stmts.clone());
    // Every statement is checked before any runs: a refusal halfway would
    // leave the ones before it applied. What each answer must not show
    // the token, beside it.
    let mut masks = Vec::new();
    let stmts = match stmts
        .into_iter()
        .map(|(s, p)| {
            let mut mask = None;
            let s = scoped(who, s, &p, &mut mask);
            masks.push(mask);
            s.map(|s| (s, p))
        })
        .collect::<fennec_core::error::Result<Vec<_>>>()
    {
        Ok(s) => s,
        Err(e) => return error_response(&e),
    };
    // Reads and calls whose statements read are a batch of reads, asked
    // under the read lock it runs under ([`read_batch`]) as a lone call is
    // ([`read_call`]); one holding a call that writes goes on as a write.
    let reading = |s: &Statement| s.is_read_only() || matches!(s, Statement::Call(_));
    let most = cfg.max_answer_bytes;
    if stmts.iter().all(|(s, _)| reading(s)) && stmts.iter().any(|(s, _)| !s.is_read_only()) {
        let lines = (&stmts[..], &masks[..]);
        if let Some(r) = read_batch(
            db,
            lines,
            (&sent, unscoped.as_deref()),
            who,
            (true, cfg.come_back, most),
        ) {
            return r;
        }
    }
    if cfg.read_only && stmts.iter().any(|(s, _)| !s.is_read_only()) {
        // Each call judged first, in its line's order, as `/query` and
        // `/_call` judge a lone one: a call answers the same whichever
        // way it came. Answered as the batch stopped at that line.
        for (at, (s, p)) in stmts.iter().enumerate() {
            if let Err(e) = judged_read_only(db, cfg, who, s, p) {
                return batch_stop(api::stop_of(&e), 0, at);
            }
        }
        return read_only_refused(cfg);
    }
    if stmts.iter().any(|(s, _)| !s.is_read_only()) {
        if pre.if_none_match() {
            return conditional::off_row(NONE_MATCH_WRITTEN);
        }
        metrics::wrote();
        if let Err(refused) = quota::writing() {
            return refused;
        }
    }

    let writes = stmts.iter().any(|(s, _)| !s.is_read_only());
    // A batch of reads makes nothing to make once: its key is not asked.
    if !writes {
        let lines = (&stmts[..], &masks[..]);
        let unscoped = (&sent, unscoped.as_deref());
        if let Some(r) = read_batch(db, lines, unscoped, who, (true, false, most)) {
            return r;
        }
    }
    // `Fennec-Wait`: a batch whose writes are `set`s and `del`s, held while
    // it writes nothing ([`waits`]).
    let wait = match waits::asked(req) {
        Err(why) => return Response::error(400, why),
        Ok(w) => w.is_some(),
    };
    if wait {
        for (s, p) in &stmts {
            if let Err(e) = waits::holdable(db, who, s, p) {
                return error_response(&e);
            }
        }
    }
    let held_plan = |guard: &Database, before: i64| {
        let pairs: Vec<(&Statement, &[Value])> = stmts.iter().map(|(s, p)| (s, &p[..])).collect();
        waits::plan(guard, &pairs, before)
    };
    let key = match idempotent::key(req, who) {
        Ok(k) => k,
        Err(refusal) => return refusal,
    };
    // Let go of after the write lock, with the documents the block wrote.
    let mut ready = match &unscoped {
        None => {
            let pairs: Vec<(&Statement, &[Value])> =
                stmts.iter().map(|(s, p)| (s, &p[..])).collect();
            held::prepared(db, &pairs)
        }
        // Each line bound again under the lock as it runs ([`run_bound`]).
        Some(_) => fennec_core::engine::Prepared::default(),
    };
    let mut guard = held::write(db);
    let block = stmts.iter().all(|(s, _)| s.fits_block());
    // A scoped token compacts nothing (`Scope::rewrite`), so its batch is
    // one block, put back whole: what `calls::charge_runs` refunds as a
    // binding's runs are refused never landed.
    debug_assert!(
        block || who.scope().is_none(),
        "a scoped /batch is one block"
    );
    if key.is_some() && !block {
        return Response::error(
            400,
            "a batch holding a compact is not one block, and takes no Idempotency-Key",
        );
    }
    let ttl = cfg.idempotency_ttl.as_millis() as i64;
    if let Some(replay) = key
        .as_ref()
        .and_then(|k| idempotent::replay(&guard, k, ttl, cfg.sync_on_write))
    {
        drop(guard);
        return replay.answer(db);
    }
    if block {
        if let Err(e) = guard.begin() {
            return error_response(&e);
        }
    }
    let before = waits::now_ms();
    let mark = waits::Mark::of(&guard);
    let mut results = Vec::with_capacity(stmts.len());
    let running = trace::span("execute");
    running.attr("fennec.statements", stmts.len() as i64);
    for (at, ((stmt, params), mask)) in stmts.iter().zip(&masks).enumerate() {
        // Measured before each statement, as a lone one is: the batch
        // stops at the first the ceiling refuses, as at an error.
        // A stop, and whether it may be read from what writes left
        // ([`refusal_durability`]): the ceiling's is the server's memory.
        let r = match over_ceiling(cfg.max_memory, &guard, stmt) {
            Some(why) => Err(((507, why, None, None), false)),
            None => match &unscoped {
                None => access::judge_call(who, &guard, stmt, params)
                    .and_then(|_| {
                        line_held(&guard, &sent, at, (stmt, params))?;
                        access::run_as(who, stmt, || {
                            guard.execute_ready(stmt, params, &mut ready, at)
                        })
                    })
                    .map(|r| masked(who, mask.as_ref(), &guard, r)),
                Some(unscoped) => {
                    let compares = sent.get(at).map_or(Compares::default(), Sent::compares);
                    run_bound(who, &mut guard, (&unscoped[at].0, compares), params)
                }
            }
            .map_err(|e| {
                let stop = api::bound_stop(&e, bound_by(who, &guard, &e).as_deref());
                (stop, read_from_writes(&e))
            }),
        };
        match r {
            Ok(r) => {
                let r = visible(who, r);
                statements::rows(counted(&r));
                results.push(r)
            }
            Err((stop, read)) if block => {
                // Nothing of the block reached the file: none of it is left.
                guard.rollback();
                let at = results.len();
                // A `require` unmet wrote nothing: held, it waits, and its
                // answer at the wait's end waits for the disk there
                // ([`respond`]); with nothing to look for, it is not held.
                if wait && stop.0 == 412 && held_plan(&guard, before) {
                    return batch_stop(stop, 0, at);
                }
                return refused_under(db, cfg, guard, read, batch_stop(stop, 0, at));
            }
            Err(stopped) => return lines_made(db, cfg, guard, stopped, results.len()),
        }
    }
    drop(running);
    // The lines whose rows the ceiling holds as the answer is written
    // ([`reads_line`]), a call's asked under the lock, by the statement it
    // names there; a batch with no call asks each line itself, and keeps
    // nothing.
    let calls = stmts.iter().any(|(s, _)| matches!(s, Statement::Call(_)));
    let call_reads: Vec<bool> = match calls {
        true => stmts.iter().map(|(s, _)| reads_line(&guard, s)).collect(),
        false => Vec::new(),
    };
    let held = |i: usize| match calls {
        true => call_reads[i],
        false => stmts[i].0.is_read_only(),
    };
    // None where no line reads: the frame alone is never refused.
    let most = match cfg.max_answer_bytes != usize::MAX && (0..stmts.len()).any(&held) {
        true => cfg.max_answer_bytes,
        false => usize::MAX,
    };
    // The answer of a batch every statement of which was made, written as
    // a batch's always was: once the block landed and the lock was let go,
    // a keyed one's under it to be kept with its key. A read line past the
    // ceiling ends it in the stop form, the writes said made
    // ([`landed_past`]): written under the lock to put the block back
    // there, it held every writer behind the batch while it was written.
    let answer = || match api::render_batch(&results, fennec_core::VERSION, most, &held) {
        Ok(resp) => resp,
        Err(at) => landed_past(cfg, stmts.len(), at),
    };
    // Held, a batch whose writes all wrote nothing is put back, its key
    // kept by none, and waits. One holding a call is asked the block's
    // writes: a call's answer is its last statement's alone.
    if wait
        && match calls {
            true => !mark.moved(&guard),
            false => stmts
                .iter()
                .zip(&results)
                .all(|((s, _), r)| waits::nothing_written(s, r)),
        }
    {
        guard.rollback();
        // Its read lines' rows held to the ceiling: past it, refused at
        // once, not held, as any refusal of what it read, nothing of it
        // made.
        let resp = match api::render_batch(&results, fennec_core::VERSION, most, &held) {
            Ok(resp) => resp,
            Err(at) => return refused_under(db, cfg, guard, true, batch_past(cfg, at)),
        };
        let held = held_plan(&guard, before);
        let seq = Some(At::of(&guard));
        let resp = with_seq(resp, seq);
        // Held, kept back for its wait's end; with nothing to look for, not
        // held, and answered once what it read is durable.
        return match held {
            true => resp,
            false => refused_under(db, cfg, guard, true, resp),
        };
    }
    let kept = match &key {
        Some(k) => {
            let resp = answer();
            keyed(&mut guard, k, &resp, true, ttl).map(|_| Some(resp))
        }
        None => guard.commit().map(|_| None),
    };
    // Refused as it lands -- a quota past which the block would take the
    // tenant (`quota::limit`) -- the batch stops at its last statement,
    // nothing of it applied, as at an error there.
    let kept = match kept {
        Ok(kept) => kept,
        Err(e @ Error::Quota(_)) => {
            let at = stmts.len().saturating_sub(1);
            let stop = batch_stop(api::stop_of(&e), 0, at);
            return refused_under(db, cfg, guard, true, stop);
        }
        Err(e) => return refused_under(db, cfg, guard, read_from_writes(&e), error_response(&e)),
    };
    let seq = Some(At::of(&guard));
    if stmts.iter().any(|(s, _)| defines(s)) {
        definitions_changed(cfg, &guard, stmts.iter().map(|(s, _)| s));
    }
    let durability = match flush_for(cfg, &mut guard) {
        Ok(d) => d,
        Err(e) => return error_response(&e),
    };
    drop(guard);
    if let Err(e) = await_durable(db, durability) {
        return error_response(&e);
    }
    with_seq(kept.unwrap_or_else(answer), seq)
}

/// Whether a write batch's line reads, its rows held to the ceiling: a
/// read, or a call whose statement reads. A write's rows are what it
/// landed, answered whole ([`answer_most`]).
fn reads_line(db: &Database, s: &Statement) -> bool {
    match s {
        Statement::Call(c) => db.call_reads(c).unwrap_or(false),
        s => s.is_read_only(),
    }
}

/// The stop of a batch line whose rows passed `--http-max-answer-bytes`.
#[cold]
#[inline(never)]
fn past_stop(most: usize) -> api::Stop {
    api::stop_of(&fennec_core::json::past_answer(most))
}

/// A held batch put back at line `at`, whose rows passed the ceiling: 413,
/// as a lone read past it is, in the form every stop of a batch takes --
/// none of it made, and where it stopped.
#[cold]
#[inline(never)]
fn batch_past(cfg: &Config, at: usize) -> Response {
    batch_stop(past_stop(cfg.max_answer_bytes), 0, at)
}

/// A batch whose `made` statements were all made -- its block landed, or
/// its lines one by one -- its answer ended at read line `at`, whose rows
/// passed the ceiling as they were written once the lock was let go: 413
/// in the stop form every batch cut short takes, `completed` every
/// statement and `at` that line, the ceiling named, and the words saying
/// the writes landed: a client reads the stop as a refusal of the rows
/// alone, never sends the writes again.
#[cold]
#[inline(never)]
fn landed_past(cfg: &Config, made: usize, at: usize) -> Response {
    let (status, why, reason, binding) = past_stop(cfg.max_answer_bytes);
    let why = format!(
        "{why}. The batch's {made} statements were made, its writes landed, before the rows \
         of its line {at} were written: only those rows were not sent"
    );
    batch_stop((status, why, reason, binding), made, at)
}

/// A batch whose lines land one by one, stopped at line `n` by `stop` --
/// `read`, whether the refusal may be read from what writes left -- the
/// `n` before it made. The stop says `completed` statements were made:
/// answered once they are durable -- and with them what the refusal read
/// -- as a write is, a failed fsync the answer in its place (500), as
/// everywhere: a stop told of statements a failing disk may have lost.
/// With none applied, the refusal's own wait where it read what writes
/// left.
#[cold]
#[inline(never)]
fn lines_made(
    db: &RwLock<Database>,
    cfg: &Config,
    mut guard: held::Writing<'_>,
    (stop, read): (api::Stop, bool),
    n: usize,
) -> Response {
    if n > 0 {
        let durability = match flush_for(cfg, &mut guard) {
            Ok(d) => d,
            Err(e) => return error_response(&e),
        };
        drop(guard);
        return refused_after(db, durability, batch_stop(stop, n, n));
    }
    refused_under(db, cfg, guard, read, batch_stop(stop, n, n))
}

/// A stopped `/batch`'s answer: where it stopped and how much of it stayed
/// applied, and the quota where one stopped it -- whose refusal reads
/// `quota: <kind>: <why>` as the engine's error says it.
///
/// Never a come-back once a statement was applied: a 429 or a 503 says
/// nothing ran, and a client, a proxy or a retry policy sends the whole
/// batch again, its first statements made twice. A stop that would be one
/// there -- `--call-rate`'s, a batch holding a compact run a statement at a
/// time -- is a 409 naming no wait, the conflict its words: `completed`
/// statements made, the one at `at` and those after it not, to be sent on
/// their own.
fn batch_stop(stop: api::Stop, completed: usize, at: usize) -> Response {
    let status = stop.0;
    if completed > 0 && (status == 429 || status == 503) {
        let why = format!(
            "{}: the {completed} statements before it were made, it and those after it were \
             not: send those alone",
            stop.1
        );
        return api::render_batch_stop(
            (409, why, stop.2, stop.3),
            completed,
            at,
            fennec_core::VERSION,
        );
    }
    // A write's runs past `--call-rate`: when to send the batch again, in
    // the body too, as every wait the server names is.
    if status == 429 {
        let wait_ms = calls::wait_ms_of(&stop.1);
        let wait = wait_ms.div_ceil(1000).max(1);
        let mut out = String::from("{\"error\":");
        fennec_core::json::escape_into(&mut out, &stop.1);
        out.push_str(&format!(
            ",\"completed\":{completed},\"at\":{at},\"retry_after\":{wait},\
             \"retry_after_ms\":{wait_ms}}}"
        ));
        return Response::json(429, out)
            .versioned(fennec_core::VERSION)
            .header("Retry-After", &wait.to_string());
    }
    let Some((kind, text)) = stop.1.strip_prefix("quota: ").and_then(quota::split) else {
        return api::render_batch_stop(stop, completed, at, fennec_core::VERSION);
    };
    let mut out = String::from("{\"error\":");
    fennec_core::json::escape_into(&mut out, text);
    out.push_str(&format!(
        ",\"quota\":\"{}\",\"completed\":{completed},\"at\":{at}}}",
        kind.name()
    ));
    Response::json(status, out)
        .versioned(fennec_core::VERSION)
        .header(quota::HEADER, kind.name())
}

/// A `/batch`'s statements and the parameters of each.
type Lines = [(Statement, Vec<Value>)];

/// A `/batch` whose every statement only reads, as one snapshot: what a
/// reconciliation takes -- every read at the one change `Fennec-Seq` names,
/// no write landing between the first and the last. Under the write lock,
/// as every batch was, a ledger's four reads over a million entries held
/// each transfer up to 350 ms, as long as the snapshot took; under one read
/// lock, readers went on beside it but transfers still waited as long, up
/// to 252 ms. Now the batch is pinned ([`Database::pin`]) and read with no
/// lock held, and a transfer waits for the pin alone; a batch the pin
/// cannot answer -- short, or answered by an index -- runs under one read
/// lock as before. A `require` on a read stops it with 412 and `at`, as in
/// a block: nothing to put back. A call among its lines is read as a lone
/// one is ([`read_call`]), asked under the lock the batch runs under:
/// `None` where one writes there -- or, under a tenant's freeze or lapsed
/// lease (`come_back`), where this copy cannot read one -- for the batch to
/// go on as a write.
fn read_batch(
    db: &Arc<RwLock<Database>>,
    (stmts, masks): (&Lines, &[Option<access::Mask>]),
    (sent, unscoped): (&SentLines, Option<&Lines>),
    sent_as: &Who,
    (pin, come_back, most): (bool, bool, usize),
) -> Option<Response> {
    let guard = held::read(db);
    // A token whose rules read other collections: every statement held to
    // them as they answer under this lock, the batch's one snapshot, and
    // its rows shown by them.
    let rebound;
    let (stmts, masks, who) = match unscoped {
        None => (stmts, masks, sent_as),
        Some(sent) => match rebind(sent_as, &guard, sent) {
            Ok(r) => {
                rebound = r;
                (&rebound.0[..], &rebound.1[..], &rebound.2)
            }
            Err((at, e)) => {
                let stop = api::stop_of(&e);
                return Some(api::render_batch_stop(stop, 0, at, fennec_core::VERSION));
            }
        },
    };
    let pairs: Vec<(&Statement, &[Value])> = stmts.iter().map(|(s, p)| (s, &p[..])).collect();
    if !all_read(&guard, &pairs, come_back) {
        return None;
    }
    for (at, line) in pairs.iter().enumerate() {
        if let Err(e) = line_held(&guard, sent, at, *line) {
            let stop = api::stop_of(&e);
            return Some(api::render_batch_stop(stop, 0, at, fennec_core::VERSION));
        }
    }
    if let Some(p) = pin.then(|| guard.pin(&pairs)).flatten() {
        // The pin's own change, of the history the database is on: a pin
        // holds the documents alone.
        let at = At {
            seq: p.change_seq(),
            history: http::history_of(&guard),
        };
        drop(guard);
        let running = trace::span("execute");
        running.attr("fennec.statements", stmts.len() as i64);
        running.attr("fennec.pinned", true);
        let shown = (who, masks, p.database());
        let read = |s: &Statement, ps: &[Value]| match s {
            Statement::Call(_) => batch_call(who, p.database(), s, ps, |c| p.read_call(c)),
            _ => p.query(s, ps),
        };
        if let Some(resp) = answer_reads(&pairs, shown, at, most, read) {
            return Some(resp);
        }
        // A statement reached for an index the pin left out: the whole
        // batch again under the lock, at the one change that holds then --
        // a token's rules, and its calls, answered again there too.
        running.forget();
        if unscoped.is_some() {
            drop(pairs);
            let sent = (sent, unscoped);
            return read_batch(db, (&[], &[]), sent, sent_as, (false, come_back, most));
        }
        let guard = held::read(db);
        if !all_read(&guard, &pairs, come_back) {
            return None;
        }
        return Some(locked_reads(&guard, &pairs, masks, who, most));
    }
    Some(locked_reads(&guard, &pairs, masks, who, most))
}

/// Whether every line of a read batch reads over `db`: a call's statement
/// asked under the lock the batch runs under ([`Database::call_reads`]),
/// one that cannot run here read -- and refused as it is judged -- but
/// where the client should come back instead ([`Config::come_back`]).
fn all_read(db: &Database, pairs: &[(&Statement, &[Value])], come_back: bool) -> bool {
    pairs.iter().all(|(s, _)| match s {
        Statement::Call(c) => db.call_reads(c).unwrap_or(!come_back),
        s => s.is_read_only(),
    })
}

/// A call among a read batch's lines, judged as `who` over `db` -- the
/// read lock's database, or a pin's, which holds the statements as they
/// stood at it -- read by `read`, and its refusals told as a lone call's
/// are ([`access::run_as`]).
fn batch_call(
    who: &Who,
    db: &Database,
    stmt: &Statement,
    params: &[Value],
    read: impl FnOnce(
        &fennec_core::engine::Callee,
    ) -> Option<fennec_core::error::Result<fennec_core::prelude::Response>>,
) -> Option<fennec_core::error::Result<fennec_core::prelude::Response>> {
    let Statement::Call(c) = stmt else {
        unreachable!("a batch's call")
    };
    let callee = match access::judged(who, db, c, params) {
        Ok(callee) => callee,
        Err(e) => return Some(Err(e)),
    };
    noted_call(db, stmt);
    read(&callee).map(|r| access::run_as(who, stmt, || r))
}

/// A read batch's statements bound, the mask of each, and the token as
/// bound ([`rebind`]).
type Rebound = (Vec<(Statement, Vec<Value>)>, Vec<Option<access::Mask>>, Who);

/// A read batch's statements as `who`, whose rules read other collections,
/// may run them over `db`, under its read lock: bound once for all of them
/// ([`access::Scope::bound`]), each with its mask, and the token as bound,
/// which shows their rows. Refused, the statement it stopped at: the
/// first that refuses bound alone.
fn rebind(
    who: &Who,
    db: &Database,
    sent: &Lines,
) -> std::result::Result<Rebound, (usize, fennec_core::error::Error)> {
    let Some(scope) = who.scope() else {
        unreachable!("a token's rules read other collections")
    };
    let all: Vec<&Statement> = sent.iter().map(|(s, _)| s).collect();
    let bound = match scope.bound(db, &all) {
        Ok(b) => Arc::new(b),
        Err(e) => {
            let at = all.iter().position(|s| scope.bound(db, &[s]).is_err());
            return Err((at.unwrap_or(0), e));
        }
    };
    let (mut stmts, mut masks) = (Vec::with_capacity(sent.len()), Vec::new());
    for (at, (s, p)) in sent.iter().enumerate() {
        let mut mask = None;
        let s = s
            .clone()
            .with_documents(p)
            .and_then(|s| bound.rewrite_with(s, p, &mut mask))
            .map_err(|e| (at, e))?;
        stmts.push((s, p.clone()));
        masks.push(mask);
    }
    Ok((stmts, masks, Who::Scoped(bound)))
}

/// A read-only batch under the read lock `guard` is, its answer held to
/// `most` bytes.
fn locked_reads(
    guard: &Database,
    pairs: &[(&Statement, &[Value])],
    masks: &[Option<access::Mask>],
    who: &Who,
    most: usize,
) -> Response {
    let running = trace::span("execute");
    running.attr("fennec.statements", pairs.len() as i64);
    let seq = At::of(guard);
    answer_reads(pairs, (who, masks, guard), seq, most, |s, ps| match s {
        Statement::Call(_) => batch_call(who, guard, s, ps, |c| Some(guard.read_call(c))),
        _ => Some(guard.query(s, ps)),
    })
    .expect("a read under the lock answers")
}

/// A read-only batch's answer, each statement run by `run` -- `None` where
/// one of them answered `None`, a pin's refusal to reach past what it
/// holds, before any was counted. Stopped at the first error, as a block.
/// Each answer is shown `who` as its mask says, out of `db`, what ran it,
/// the whole held to `most` bytes (`--http-max-answer-bytes`).
fn answer_reads(
    pairs: &[(&Statement, &[Value])],
    (who, masks, db): (&Who, &[Option<access::Mask>], &Database),
    seq: At,
    most: usize,
    run: impl Fn(
        &Statement,
        &[Value],
    ) -> Option<fennec_core::error::Result<fennec_core::prelude::Response>>,
) -> Option<Response> {
    let mut results = Vec::with_capacity(pairs.len());
    let count = |results: &[fennec_core::prelude::Response]| {
        for r in results {
            statements::rows(counted(r));
        }
    };
    for (at, (stmt, params)) in pairs.iter().enumerate() {
        match run(stmt, params)? {
            Ok(r) => results.push(shown(who, masks[at].as_ref(), db, r)),
            Err(e) => {
                count(&results);
                let stop = api::stop_of(&e);
                return Some(api::render_batch_stop(stop, 0, at, fennec_core::VERSION));
            }
        }
    }
    count(&results);
    // Past the ceiling, a stop at the line whose rows passed it, as at an
    // error: nothing of a batch of reads was made.
    Some(
        match api::render_batch(&results, fennec_core::VERSION, most, &|_| true) {
            Ok(resp) => with_seq(resp, Some(seq)),
            Err(at) => batch_stop(past_stop(most), 0, at),
        },
    )
}

/// Whether `stmt` may grow the data, which the ceiling ([`over_ceiling`])
/// stops. A call may: [`over_ceiling`] asks its body under the lock.
fn grows(stmt: &Statement) -> bool {
    matches!(
        stmt,
        Statement::Put { .. }
            | Statement::Update { .. }
            | Statement::CreateIndex { .. }
            | Statement::Call(_)
    )
}

/// Whether `stmt`, which [`grows`] passes, grows the data by what it wakes:
/// a `del` of a collection a statement is bound after `del` to whose body
/// inserts or sets, held as the insert it makes. Asked under the lock, of
/// the collection's byte first (`Collection::bound`): a `del` of one no
/// statement is bound to after `del` reads no table.
fn grows_bound(db: &Database, stmt: &Statement) -> bool {
    let Statement::Delete { collection, .. } = stmt else {
        return false;
    };
    let del = fennec_core::named::Binding::DEL;
    if !db.collection(collection).is_ok_and(|c| c.bound & del != 0) {
        return false;
    }
    db.statements()
        .bound_to(collection)
        .filter(|s| s.after.as_ref().is_some_and(|a| a.1 & del != 0))
        .any(|s| s.tree.as_ref().is_some_and(|d| d.body.iter().any(grows)))
}

/// Why the data ceiling `max` (bytes, 0 = off) refuses `stmt`, if it does.
///
/// Only a statement that grows the data is stopped: `del` and `compact` are
/// the way out of a database at the ceiling, and reads are unaffected. It is
/// measured before the statement, so the overshoot is at most one. One rule
/// for both listeners: fennec-server held only its own writes to it, and a client
/// writing over HTTP never met it.
pub fn over_ceiling(max: usize, db: &Database, stmt: &Statement) -> Option<String> {
    if max == 0 || !(grows(stmt) || grows_bound(db, stmt)) {
        return None;
    }
    // A call grows the data as its body does: one that inserts or sets is
    // held to the ceiling as that `put` or `set` is, one that reads or
    // deletes is not -- `del` is the way out. A call matched nothing here,
    // so its body's writes went past `--max-memory`. One naming no
    // statement that can run writes nothing, refused as the call is judged.
    if let Statement::Call(c) = stmt {
        let grows = |s: &Statement| grows(s) || grows_bound(db, s);
        if !db.call_body(c).is_some_and(|body| body.iter().any(grows)) {
            return None;
        }
    }
    let used = db.memory_bytes();
    if used < max {
        return None;
    }
    // KiB rather than `0 MiB` for small values.
    let human = |b: usize| match b >= 1 << 20 {
        true => format!("{} MiB", b >> 20),
        false => format!("{} KiB", b >> 10),
    };
    Some(format!(
        "data ceiling exceeded: {} / {}. Writes have stopped; run `del` + \
         `compact` to make room, or raise --max-memory",
        human(used),
        human(max)
    ))
}

/// The answer to a write [`over_ceiling`] refuses: 507, which is what
/// *insufficient storage* is for.
fn refused(why: String) -> Response {
    Response::error(507, &why)
}

/// Under `sync_on_write`, hands the writes over while the write lock is
/// held and returns what the answer has to wait for. The fsync itself runs
/// in [`await_durable`], after the lock is let go: readers do not wait on
/// the disk, and writes arriving together share one fsync. Otherwise what
/// writes the buffered writes into the file once there are enough of them
/// ([`Database::write_behind`]), after the lock as well: written as they
/// outgrew the buffer, under it, every reader waited for the disk -- on
/// macOS up to 11 ms each time the file's dirty pages passed 8 MB.
fn flush_for(cfg: &Config, db: &mut Database) -> fennec_core::error::Result<Option<Durability>> {
    if cfg.sync_on_write {
        db.flush()
    } else {
        Ok(db.write_behind())
    }
}

/// What a write refused under its write lock waits for before the refusal
/// is answered: under `--sync always` the durability a write's answer waits
/// for ([`flush_for`]), run once the lock is let go ([`refused_after`]);
/// under `--sync <ms>`, where no answer waits for an fsync, nothing.
///
/// A refusal is read from what other writes left -- an `insert`'s 409 from
/// the row another put there, a `@unique` clash from the value, `create`'s
/// 409 from the collection or statement, a `require`'s 412 from the count
/// another's `del` left, a REST write's 404 from a collection another
/// dropped -- and a write's block is read from the moment it lands, under
/// the lock, its fsync running after it. Answered at once, a refusal told
/// its client of a row a power loss before that fsync took back, and the
/// client acted on it: an `insert` it never sent again, an id it took for
/// another's. An fsync that covered those writes already makes it run none
/// (the group commit), one under way it waits out at the disk, and a failed
/// one is the answer, a 500, as it is a write's. A storage error's refusal
/// waits for nothing, being its own answer and a durability after it
/// refused, nor does a replica's (`ReadOnly`), which says nothing of what
/// any write left.
fn refusal_durability(
    cfg: &Config,
    db: &mut Database,
    e: &Error,
) -> fennec_core::error::Result<Option<Durability>> {
    match read_from_writes(e) {
        true => settled(cfg, db),
        false => Ok(None),
    }
}

/// Whether the refusal `e` may be read from what writes left
/// ([`refusal_durability`]): all but a storage error's and a replica's.
fn read_from_writes(e: &Error) -> bool {
    !matches!(e, Error::Io(_) | Error::ReadOnly(_))
}

/// What an answer read under the write lock waits for when no error says
/// what it read -- a refusal of a write's own (a schema's plan, a consumer
/// ahead): under `--sync always` the database's durability, after the lock
/// ([`refusal_durability`]).
fn settled(cfg: &Config, db: &mut Database) -> fennec_core::error::Result<Option<Durability>> {
    match cfg.sync_on_write {
        true => db.flush(),
        false => Ok(None),
    }
}

/// `resp`, a write's refusal, once `durability` ran with no lock held
/// ([`refusal_durability`]); a failed fsync its answer in its place.
#[cold]
fn refused_after(
    db: &RwLock<Database>,
    durability: Option<Durability>,
    resp: Response,
) -> Response {
    match await_durable(db, durability) {
        Ok(()) => resp,
        Err(e) => error_response(&e),
    }
}

/// `resp`, a refusal a write met under the write lock `guard`, `read` where
/// it may be read from what writes left ([`read_from_writes`]): the lock
/// let go, answered once that is durable ([`refusal_durability`]).
#[cold]
fn refused_under(
    db: &RwLock<Database>,
    cfg: &Config,
    mut guard: held::Writing<'_>,
    read: bool,
    resp: Response,
) -> Response {
    let durability = match read {
        true => settled(cfg, &mut guard),
        false => Ok(None),
    };
    let durability = match durability {
        Ok(d) => d,
        Err(e) => return error_response(&e),
    };
    drop(guard);
    refused_after(db, durability, resp)
}

/// Waits for the writes `flush_for` handed over, without the lock. A
/// failure is reported to the engine as well, which then refuses every
/// later write as after a failure of its own.
fn await_durable(
    db: &RwLock<Database>,
    durability: Option<Durability>,
) -> fennec_core::error::Result<()> {
    let Some(durable) = durability else {
        return Ok(());
    };
    // The fsync (`--sync always`), and on a primary the wait for its
    // replicas' streams (`replication::Tee`), which open spans of their own.
    let waiting = trace::span("durability");
    durable().inspect_err(|e| {
        waiting.error(e.to_string());
        storage_failed(db, e);
    })
}

/// A storage error found with no lock held -- a durability's, or a sink's
/// as one was asked for under the read lock ([`idempotent::Replay`]) --
/// logged and handed to the engine, which refuses every write after it
/// and never tries the fsync again ([`Database::fail`]).
fn storage_failed(db: &RwLock<Database>, e: &Error) {
    crate::log!("sync error: {e}");
    db.write().unwrap_or_else(|p| p.into_inner()).fail(e);
}

/// `POST /<name>/near` is a read: taking the write lock would block the other
/// readers for no reason.
fn wants_write(req: &Request) -> bool {
    match req.method {
        Method::Get | Method::Head | Method::Options => false,
        Method::Post => req.segments().last() != Some(&"near"),
        _ => true,
    }
}

/// An engine error as an answer: its status ([`api::status_of`]) and its
/// words ([`api::words`]).
fn error_response(e: &Error) -> Response {
    // A quota's refusal names the quota (`quota::limit`).
    if let Error::Quota(m) = e {
        return quota::engine_refusal(m);
    }
    let msg = &*api::words(e);
    let status = api::status_of(e);
    if status == 429 {
        return Response::retry_after_ms(429, msg, calls::wait_ms_of(msg));
    }
    // A `require` that said why: `{"error": ..., "reason": ...}`.
    let Some(reason) = e.reason() else {
        return Response::error(status, msg);
    };
    let mut body = String::from("{\"error\":");
    fennec_core::json::escape_into(&mut body, msg);
    api::reason_into(&mut body, Some(reason));
    body.push('}');
    Response::json(status, body)
}

/// The statement bound to a write of the server's token that refused it,
/// read under the lock the write ran under (`Database::refused_by`, held
/// to the error `e` it is told beside): its name
/// and the words its refusal is told after
/// (`docs/design/named-statements.md`, *When a binding refuses*). Asked
/// of a write that failed alone, and `None` for one no binding refused and
/// for every scoped token's, which is told no name
/// (`access::told_bound`). Cold, and a box: a write that succeeds holds
/// one null word for it, where a pair of `String`s asked of every write
/// and dropped at its end cost the server token's `set` some 46
/// instructions (`docs/design/named-statements.md`, F2's slice 4).
#[cold]
#[inline(never)]
fn bound_by(who: &Who, db: &Database, e: &Error) -> Option<Box<(String, String)>> {
    if who.scope().is_some() {
        return None;
    }
    let (name, words) = db.refused_by(e)?;
    Some(Box::new((name.to_string(), words)))
}

/// [`error_response`], or, where a statement bound to the write refused it
/// ([`bound_by`]), the engine's words after the binding's, and `binding`
/// beside them for the server's token to tell which.
#[cold]
#[inline(never)]
fn told_response(e: &Error, bound: Option<&(String, String)>) -> Response {
    // A quota's is its own answer, whoever wrote.
    let Some((name, words)) = bound.filter(|_| !matches!(e, Error::Quota(_))) else {
        return error_response(e);
    };
    let mut body = String::from("{\"error\":");
    fennec_core::json::escape_into(&mut body, &format!("{words}{}", api::words(e)));
    body.push_str(",\"binding\":");
    fennec_core::json::escape_into(&mut body, name);
    api::reason_into(&mut body, e.reason());
    body.push('}');
    Response::json(api::status_of(e), body)
}

/// Whether `--http-cors` lets `req`'s origin in ([`cors::allows`]).
fn cors_allows(cfg: &Config, req: &Request) -> bool {
    cors::allows(cfg.cors.as_deref(), req)
}

/// `resp` with the CORS headers `--http-cors` asks for ([`cors::apply`]).
fn cors(resp: Response, cfg: &Config) -> Response {
    cors::apply(resp, cfg.cors.as_deref())
}

// A secret's file its owner's alone on Windows, a DACL where a Unix gives
// the file mode 0600 (owner_only.rs). Below the code a Unix build compiles,
// so its lines -- a panic's location among them -- stay where they were
// (docs/design/windows.md, 7l).
#[cfg(windows)]
pub mod owner_only;

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;

    #[test]
    fn loopback_addresses_are_local() {
        for local in ["127.0.0.1:8080", "localhost:8080", "[::1]:8080"] {
            let on = Listen::look_up(local);
            assert!(!on.past_loopback() && !on.binds_past_loopback(), "{local}");
        }
        for open in ["0.0.0.0:8080", "[::]:8080", "192.0.2.1:8080"] {
            let on = Listen::look_up(open);
            assert!(on.past_loopback() && on.binds_past_loopback(), "{open}");
        }
    }

    /// A token one byte short of the minimum is refused wherever a listener
    /// taking it binds past loopback, naming the flag, the minimum and the
    /// address; the minimum is taken, and so is any token on loopback alone.
    /// An empty token is refused apart, as none, and no token is no question.
    #[test]
    fn a_token_past_loopback_is_32_bytes_at_least() {
        let short = "s".repeat(TOKEN_MIN - 1);
        let long = "s".repeat(TOKEN_MIN);
        let on = |addrs: &[&str]| addrs.iter().map(|a| Listen::look_up(a)).collect::<Vec<_>>();
        for addrs in [
            &["0.0.0.0:8080"][..],
            &["[::]:8080"],
            &["192.0.2.1:8080"],
            &["127.0.0.1:8080", "0.0.0.0:9464"],
        ] {
            let listens = on(addrs);
            let listens: Vec<&Listen> = listens.iter().collect();
            let why = short_token("--http-token", Some(&short), &listens)
                .unwrap_or_else(|| panic!("{addrs:?} took a short token"));
            assert!(
                why.starts_with("--http-token is shorter than 32 bytes"),
                "{why}"
            );
            assert!(why.contains(addrs.last().unwrap()), "{why}");
            assert_eq!(short_token("--http-token", Some(&long), &listens), None);
        }
        for addrs in [&["127.0.0.1:8080"][..], &["[::1]:8080", "localhost:9464"]] {
            let listens = on(addrs);
            let listens: Vec<&Listen> = listens.iter().collect();
            assert_eq!(short_token("--http-token", Some("secret"), &listens), None);
        }
        let open = Listen::look_up("0.0.0.0:8080");
        assert_eq!(short_token("--http-token", Some(""), &[&open]), None);
        assert_eq!(short_token("--http-token", None, &[&open]), None);
    }

    /// A name that could not be looked up is judged past loopback, so a
    /// short token on it is refused, the refusal saying first that the name
    /// was not looked up -- `localhost` with a port that is no number fails
    /// before any resolver is asked -- and binds nothing: no listener, the
    /// lookup's error, so no token is asked for there.
    #[test]
    fn a_name_not_looked_up_is_judged_past_loopback() {
        let on = Listen::look_up("localhost:http-port");
        assert!(on.past_loopback());
        assert!(!on.binds_past_loopback());
        let why = short_token("--http-token", Some("secret"), &[&on])
            .expect("a short token on a name not looked up was taken");
        assert!(
            why.starts_with("could not look up localhost:http-port (")
                && why.contains("judged past loopback: --http-token is shorter than 32 bytes"),
            "{why}"
        );
        assert!(on.bind().is_err());
        let open = Config {
            addr: on.given().to_string(),
            ..Config::default()
        };
        assert_eq!(exposed(&open, false, &on), None);
        // A lookup that answered no address is judged past loopback too.
        let none = Listen {
            given: "nowhere:8080".into(),
            looked: Ok(Vec::new()),
        };
        assert!(none.past_loopback() && !none.binds_past_loopback());
        let why = short_token("--http-token", Some("secret"), &[&none]).unwrap();
        assert!(
            why.starts_with("could not look up nowhere:8080 (no address)"),
            "{why}"
        );
    }

    /// The listener is bound on the addresses the lookup answered and was
    /// judged by, never on its name looked up again: a name whose second
    /// lookup would fail binds where its first answered.
    #[test]
    fn the_address_bound_is_the_one_judged() {
        let judged = Listen {
            given: "localhost:http-port".into(),
            looked: Ok(vec!["127.0.0.1:0".parse().unwrap()]),
        };
        assert!(!judged.past_loopback());
        let bound = judged.bind().expect("bound on the looked-up address");
        assert_eq!(
            bound.local_addr().unwrap().ip(),
            "127.0.0.1".parse::<std::net::IpAddr>().unwrap()
        );
        let looked = Listen::look_up("localhost:0");
        let bound = looked.bind().unwrap().local_addr().unwrap();
        let ips: Vec<_> = looked
            .looked
            .as_ref()
            .unwrap()
            .iter()
            .map(|a| a.ip())
            .collect();
        assert!(ips.contains(&bound.ip()), "{bound} not among {ips:?}");
    }

    /// The warning's subject names every token kept short, its verb agreeing.
    #[test]
    fn the_tokens_kept_short_are_listed() {
        let names = |n: &[&str]| n.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(listed(&[]), None);
        assert_eq!(listed(&names(&["a"])).unwrap(), "a is");
        assert_eq!(listed(&names(&["a", "b"])).unwrap(), "a and b are");
        assert_eq!(listed(&names(&["a", "b", "c"])).unwrap(), "a, b and c are");
    }

    /// The look `handle` asks before its two token-less routes says yes to
    /// every path either takes -- the slashes before a segment skipped, as
    /// `segments` skips them -- and no to a collection's or `/query`: taken
    /// for `path[1] == '_'`, `//_mcp` would have gone to the token, where
    /// `is_mcp` sends it to the endpoint.
    #[test]
    fn the_own_path_look_hides_no_route_judged_before_the_token() {
        let req = |path: &str| Request {
            method: Method::Post,
            target: path.into(),
            path: path.into(),
            query: Vec::new(),
            headers: Vec::new(),
            body: Vec::new(),
            keep_alive: false,
        };
        for path in [
            "/_mcp",
            "//_mcp",
            "/_mcp/",
            "_mcp",
            "/_hooks",
            "/_hooks/stripe",
        ] {
            let r = req(path);
            assert!(is_mcp(&r) || hooks::is_hook(&r), "{path} is a route");
            assert!(own_path(&r), "{path}");
        }
        for path in [
            "/query",
            "/batch",
            "/orders",
            "/",
            "",
            "//",
            "/t/a/_mcp",
            "/q_mcp",
        ] {
            let r = req(path);
            assert!(!is_mcp(&r) && !hooks::is_hook(&r), "{path} is no route");
            assert!(!own_path(&r), "{path}");
        }
    }

    /// The lease runs out between the door's check and the engine's fence:
    /// the write is answered as one the door refused, 503 and come back, not
    /// 403. `lapse()` makes the race certain rather than a matter of timing:
    /// the put passes the door, and its lease lapses as its value is worked
    /// out, before the block lands.
    #[test]
    fn a_write_its_lease_lapses_under_is_answered_503() {
        struct Lapse(Arc<lease::Lease>);
        impl fennec_core::plugin::ScalarFn for Lapse {
            fn call(&self, _: &[Value]) -> fennec_core::error::Result<Value> {
                self.0.grant(0, "e1", None).ok();
                Ok(Value::Text("late".into()))
            }
        }
        let dir = std::env::temp_dir().join(format!(
            "fennec-lease-race-{}-{}",
            std::process::id(),
            std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()
        ));
        let tenants = Tenants::new(&dir).unwrap().with_lease();
        let lease = Arc::clone(tenants.lease().unwrap());
        let held = Arc::clone(&lease);
        let tenants = tenants.with_setup(move |db| {
            db.registry_mut()
                .register_fn("lapse", Arc::new(Lapse(Arc::clone(&held))))
        });
        assert!(lease.grant(60_000, "e1", Some(vec!["acme".into()])).is_ok());
        let t = tenants.create("acme").unwrap();
        let cfg = Config::default();
        let post = |sql: &str| {
            let req = Request {
                method: Method::Post,
                target: "/query".into(),
                path: "/query".into(),
                query: Vec::new(),
                headers: Vec::new(),
                body: format!(r#"{{"query":"{sql}"}}"#).into_bytes(),
                keep_alive: false,
            };
            // The thread's flags, as the connection resets them for each.
            metrics::begin_request();
            handle_tenant(&t, &cfg, &req, None)
        };
        let made = post("create collection notes (title text)");
        assert_eq!(made.status, 200, "{}", String::from_utf8_lossy(&made.body));
        let late = post("put notes {title: lapse()}");
        let body = String::from_utf8_lossy(&late.body);
        assert_eq!(late.status, 503, "{body}");
        assert!(body.contains("lapsed"), "{body}");
        assert!(body.ends_with(r#""retry_after":1}"#), "{body}");
        assert!(late.extra.iter().any(|(k, _)| k == "Retry-After"));
        drop(t);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The lease runs out after a write landed and before it is answered:
    /// the write is not answered as a success, which its tenant failed over
    /// meanwhile would have lost, nor as a refusal, which it was not -- it
    /// is in the file. A `/batch` holding a compact runs each statement on
    /// its own, so the put lands before the read after it lapses the lease;
    /// that read alone, after the lapse, is answered as the read it is.
    #[test]
    fn a_write_answered_after_its_lease_lapsed_is_not_a_success() {
        struct Lapse(Arc<lease::Lease>);
        impl fennec_core::plugin::ScalarFn for Lapse {
            fn call(&self, _: &[Value]) -> fennec_core::error::Result<Value> {
                self.0.grant(0, "e1", None).ok();
                Ok(Value::Int(1))
            }
        }
        let dir = std::env::temp_dir().join(format!(
            "fennec-lease-answer-{}-{}",
            std::process::id(),
            std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()
        ));
        let tenants = Tenants::new(&dir).unwrap().with_lease();
        let lease = Arc::clone(tenants.lease().unwrap());
        let held = Arc::clone(&lease);
        let tenants = tenants.with_setup(move |db| {
            db.registry_mut()
                .register_fn("lapse", Arc::new(Lapse(Arc::clone(&held))))
        });
        let grant = || assert!(lease.grant(60_000, "e1", Some(vec!["acme".into()])).is_ok());
        grant();
        let t = tenants.create("acme").unwrap();
        let cfg = Config::default();
        let send = |path: &str, body: String| {
            let req = Request {
                method: Method::Post,
                target: path.into(),
                path: path.into(),
                query: Vec::new(),
                headers: Vec::new(),
                body: body.into_bytes(),
                keep_alive: false,
            };
            // The thread's flags, as the connection resets them for each.
            metrics::begin_request();
            handle_tenant(&t, &cfg, &req, None)
        };
        let batch = |lines: &[&str]| {
            let lines: Vec<String> = lines
                .iter()
                .map(|q| {
                    let mut line = String::from("{\"query\":");
                    fennec_core::json::escape_into(&mut line, q);
                    line.push('}');
                    line
                })
                .collect();
            send("/batch", lines.join("\n"))
        };
        let ok = batch(&[
            "create collection notes (title text)",
            "put notes {title: \"a\"}",
            "get notes select title limit 1",
        ]);
        assert_eq!(ok.status, 200, "{}", String::from_utf8_lossy(&ok.body));
        let late = batch(&[
            "compact notes",
            "put notes {title: \"b\"}",
            "get notes select lapse() as l limit 1",
        ]);
        let body = String::from_utf8_lossy(&late.body);
        assert_eq!(late.status, 500, "{body}");
        assert!(body.contains("landed"), "{body}");
        assert!(body.contains(r#""outcome":"unknown","seq":"#), "{body}");
        // Its position in the body alone, which no client takes as its own.
        assert!(late.seq.is_none() && late.history.is_none());
        // It is in the file: the lease back, it reads there.
        grant();
        let read = send(
            "/query",
            r#"{"query":"get notes where title = \"b\" count"}"#.into(),
        );
        let read = String::from_utf8_lossy(&read.body);
        assert!(read.contains(r#""count":1"#), "{read}");
        // A read answered after the lapse is a read.
        let after = send(
            "/query",
            r#"{"query":"get notes select lapse() as l limit 1"}"#.into(),
        );
        assert_eq!(
            after.status,
            200,
            "{}",
            String::from_utf8_lossy(&after.body)
        );
        drop(t);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// What a write whose lease lapsed before its answer is told to do: one
    /// sent with an `Idempotency-Key` to send it again with the key -- a
    /// node still holding the write replays it, a new primary makes it
    /// once -- and one sent with none to wait a lease and a tenth before
    /// reading it back, this node answering reads with the write in them
    /// until then. Neither is told to read it back at once.
    #[test]
    fn a_lapsed_write_is_told_to_resend_with_its_key_or_to_wait_to_read() {
        let dir = std::env::temp_dir().join(format!(
            "fennec-lease-told-{}-{}",
            std::process::id(),
            std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()
        ));
        let tenants = Tenants::new(&dir).unwrap().with_lease();
        let lease = Arc::clone(tenants.lease().unwrap());
        assert!(lease.grant(0, "e1", Some(vec!["acme".into()])).is_ok());
        let t = tenants.create("acme").unwrap();
        let told = |key: Option<&str>| {
            let req = Request {
                method: Method::Post,
                target: "/query".into(),
                path: "/query".into(),
                query: Vec::new(),
                headers: key
                    .map(|k| ("idempotency-key".to_string(), k.to_string()))
                    .into_iter()
                    .collect(),
                body: Vec::new(),
                keep_alive: false,
            };
            metrics::begin_request();
            metrics::landed(7);
            let resp = answered_under_lease(&t, &req, Response::json(200, "{}"));
            assert_eq!(resp.status, 500);
            String::from_utf8(resp.body).unwrap()
        };
        let keyed = told(Some("k1"));
        assert!(keyed.contains("same Idempotency-Key"), "{keyed}");
        let bare = told(None);
        assert!(
            bare.contains("a lease and a tenth") && !bare.contains("Idempotency-Key"),
            "{bare}"
        );
        for body in [&keyed, &bare] {
            assert!(body.contains(r#""outcome":"unknown","seq":7"#), "{body}");
            assert!(
                !body.contains("send the write through the router"),
                "{body}"
            );
        }
        drop(t);
        let _ = std::fs::remove_dir_all(dir);
    }

    fn retry_after_of(resp: &Response) -> Option<&str> {
        resp.extra
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("retry-after"))
            .map(|(_, v)| v.as_str())
    }

    /// A tenant frozen for a move tells a refused request to come back
    /// (503) only where nothing of it landed. `freeze_as` sets the flag
    /// before it waits for the requests in flight, so a batch holding a
    /// compact -- a statement of it landed, a later one refused for its own
    /// reasons -- reads it as it is answered: told to come back, it was sent
    /// again whole and its first statements made twice. It is answered its
    /// stop, `completed` and `at` saying what landed and what did not.
    #[test]
    fn a_frozen_tenant_tells_a_refusal_to_come_back_only_where_nothing_landed() {
        let dir = std::env::temp_dir().join(format!(
            "fennec-frozen-stop-{}-{}",
            std::process::id(),
            std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()
        ));
        let tenants = Tenants::new(&dir).unwrap();
        let t = tenants.create("acme").unwrap();
        tenants.freeze("acme").unwrap();
        let req = rest_post("/batch", String::new());
        let stop = |completed| {
            let why = "denied: not this token's to write".to_string();
            api::render_batch_stop((403, why, None, None), completed, completed, "t")
        };
        metrics::begin_request();
        let unrun = answered_under_lease(&t, &req, stop(0));
        assert_eq!(unrun.status, 503);
        assert!(retry_after_of(&unrun).is_some());

        metrics::begin_request();
        metrics::landed(7);
        let landed = answered_under_lease(&t, &req, stop(1));
        let body = String::from_utf8(landed.body.clone()).unwrap();
        assert_eq!(landed.status, 403, "{body}");
        assert!(body.contains(r#""completed":1,"at":1"#), "{body}");
        assert_eq!(retry_after_of(&landed), None);
        metrics::begin_request();
        drop(t);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A `/batch` stopped after a statement of it was applied is never a
    /// 429 or a 503, which say nothing ran: `--call-rate`'s stop there is
    /// a 409 naming no wait, `completed` and `at` saying what landed and
    /// where the rest begins. With nothing applied it is the 429 and its
    /// wait, as before.
    #[test]
    fn a_batch_stopped_after_a_landing_is_never_told_to_come_back() {
        let why = format!(
            "{}this server runs 1 statements bound to writes a second for one caller \
             (--call-rate), and the write woke 3; write again in 1500 ms",
            calls::RUNS_WAIT
        );
        for status in [429, 503] {
            let after = batch_stop((status, why.clone(), None, None), 2, 2);
            let body = String::from_utf8(after.body.clone()).unwrap();
            assert_eq!(after.status, 409, "{body}");
            assert_eq!(retry_after_of(&after), None);
            assert!(body.contains(r#""completed":2,"at":2"#), "{body}");
            assert!(!body.contains("retry_after"), "{body}");
            assert!(
                body.contains("the 2 statements before it were made"),
                "{body}"
            );
        }
        let before = batch_stop((429, why, None, None), 0, 0);
        let body = String::from_utf8(before.body.clone()).unwrap();
        assert_eq!(before.status, 429, "{body}");
        assert_eq!(retry_after_of(&before), Some("2"));
        assert!(
            body.contains(r#""completed":0,"at":0,"retry_after":2,"retry_after_ms":1500"#),
            "{body}"
        );
    }

    /// A bucket home's answers asked again as they go out ([`handle_home`]):
    /// a write that landed and is answered past the lease or the lag bound
    /// says its outcome is unknown, never 200; a read let in under the lease
    /// and answered past it is 503; past it an unmarked one is refused
    /// unrun, and a marked one answered from the file. Mutation: the
    /// answer's re-check left out (`answered_at_home` returning its answer).
    #[test]
    fn a_bucket_homes_answers_are_asked_again() {
        use std::sync::atomic::AtomicUsize;
        /// Under the lease for its first `under` looks at reads, past it
        /// after; a landed write's answer `kept` or not.
        struct Lapsing {
            looks: AtomicUsize,
            under: usize,
            kept: bool,
        }
        impl Home for Lapsing {
            fn writes(&self) -> std::result::Result<(), String> {
                Ok(())
            }
            fn reads(&self) -> std::result::Result<(), String> {
                match self.looks.fetch_add(1, Ordering::SeqCst) < self.under {
                    true => Ok(()),
                    false => Err("the lease lapsed".into()),
                }
            }
            fn answers(&self) -> std::result::Result<(), String> {
                match self.kept {
                    true => Ok(()),
                    false => Err("the lease lapsed".into()),
                }
            }
            fn figures(&self) -> HomeFigures {
                HomeFigures::default()
            }
        }
        let home = |under, kept| Lapsing {
            looks: AtomicUsize::new(0),
            under,
            kept,
        };
        let db = Arc::new(RwLock::new(Database::new()));
        rest_run(&mut db.write().unwrap(), "create collection t (n int)");
        let cfg = Config::default();
        let q = |s: &str| rest_post("/query", format!(r#"{{"query": "{s}"}}"#));
        let run = |h: &Lapsing, cfg: &Config, s: &str| {
            metrics::begin_request();
            handle_home(h, &db, cfg, &q(s))
        };
        let landed = db.read().unwrap().change_seq();
        let r = run(&home(1, false), &cfg, "insert t {id: 1, n: 1}");
        let body = String::from_utf8_lossy(&r.body).into_owned();
        assert_eq!(r.status, 500, "{body}");
        assert!(body.contains(r#""outcome":"unknown""#), "{body}");
        assert_eq!(db.read().unwrap().change_seq(), landed + 1);
        assert_eq!(
            run(&home(1, true), &cfg, "insert t {id: 2, n: 2}").status,
            200
        );
        assert_eq!(run(&home(1, true), &cfg, "get t").status, 503);
        assert_eq!(run(&home(2, true), &cfg, "get t").status, 200);
        let r = run(&home(0, true), &cfg, "insert t {id: 3, n: 3}");
        assert_eq!(r.status, 503);
        assert_eq!(db.read().unwrap().change_seq(), landed + 2);
        let marked = Config {
            read_only: true,
            marked: true,
            ..Config::default()
        };
        assert_eq!(run(&home(0, false), &marked, "get t").status, 200);
    }

    fn rest_post(target: &str, body: String) -> Request {
        Request {
            method: Method::Post,
            target: target.into(),
            path: target.into(),
            query: Vec::new(),
            headers: Vec::new(),
            body: body.into_bytes(),
            keep_alive: false,
        }
    }

    fn rest_docs(n: usize) -> String {
        let docs: Vec<String> = (0..n)
            .map(|i| format!(r#"{{"k":"k{}","n":{i},"v":[0.1,{i}.3]}}"#, i % 3))
            .collect();
        format!("[{}]", docs.join(","))
    }

    fn rest_early(
        db: &RwLock<Database>,
        req: &Request,
    ) -> (Option<Early>, fennec_core::engine::Prepared) {
        let mut ready = fennec_core::engine::Prepared::default();
        let early = early_put(db, req, &Who::Full, &mut ready);
        (early, ready)
    }

    fn rest_run(db: &mut Database, sql: &str) {
        for s in fennec_ql::parse(sql).unwrap() {
            db.execute(&s).unwrap();
        }
    }

    /// What is read and built before the write lock: a `POST /<name>`'s
    /// body where it may hold [`PREPARE_AT`] documents or is [`EARLY_AT`]
    /// bytes, and its documents where they are [`PREPARE_AT`] or more --
    /// nothing for a small body of a few, another write, a body the read
    /// refuses or a collection not there, which the write lock routes for
    /// their answers.
    ///
    /// [`PREPARE_AT`]: fennec_core::engine::PREPARE_AT
    #[test]
    fn a_rest_insert_is_read_and_built_before_the_write_lock() {
        let mut db = Database::new();
        rest_run(&mut db, "create collection ev (k text, n int, v vector<2>)");
        let db = Arc::new(RwLock::new(db));
        let (early, ready) = rest_early(&db, &rest_post("/ev", rest_docs(16)));
        assert!(early.is_some_and(|e| e.holds(&db.read().unwrap())));
        assert_eq!(ready.built(), 1);
        let small = rest_post("/ev", rest_docs(15));
        assert!(small.body.len() < EARLY_AT);
        let (early, ready) = rest_early(&db, &small);
        assert!(early.is_none());
        assert_eq!(ready.built(), 0);
        let long = format!(r#"[{{"k":"{}"}}, {{"k":"x"}}]"#, "x".repeat(EARLY_AT));
        let (early, ready) = rest_early(&db, &rest_post("/ev", long));
        assert!(early.is_some());
        assert_eq!(ready.built(), 0);
        let mut nope = rest_docs(20);
        nope.insert_str(1, r#"{"k":"x","nope":1},"#);
        let refused = [
            rest_post("/ev", nope),
            rest_post("/ev", format!("[{}", "{".repeat(20))),
            rest_post("/nosuch", rest_docs(20)),
            Request {
                method: Method::Patch,
                ..rest_post("/ev", r#"{"n":1}"#.into())
            },
        ];
        for req in &refused {
            let (early, ready) = rest_early(&db, req);
            assert!(early.is_none(), "{}", req.target);
            assert_eq!(ready.built(), 0);
        }
    }

    /// A body read and its documents built before the write lock against a
    /// schema that moves before the lock is had -- a field added, an index
    /// made, the collection made again with its fields in another order or
    /// its vector a json field -- is read and built again under it: the
    /// file is the one the insert routed and built under the lock writes,
    /// byte for byte. Taken as they were built, the documents would lack the
    /// field added or hold their values in the order the collection had
    /// before; taken as it was read, the statement would hand the json field
    /// the vector's `f32`s, which it refuses for the numbers as written.
    #[test]
    fn a_rest_insert_whose_schema_moved_before_the_lock_is_read_again() {
        let changes = [
            "alter collection ev add field extra text",
            "create index on ev (k) @hash",
            "drop collection ev; create collection ev (n int, k text, v vector<2>)",
            "drop collection ev; create collection ev (k text, n int, v json)",
        ];
        let dir = std::env::temp_dir().join(format!("fennec-rest-moved-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (c, change) in changes.iter().enumerate() {
            let a_path = dir.join(format!("{c}-a.fennec"));
            let b_path = dir.join(format!("{c}-b.fennec"));
            let _ = std::fs::remove_file(&a_path);
            let _ = std::fs::remove_file(&b_path);
            let mut a = fennec_core::fs::open_mapped(&a_path).unwrap();
            let mut b = fennec_core::fs::open_mapped(&b_path).unwrap();
            rest_run(&mut a, "create collection ev (k text, n int, v vector<2>)");
            rest_run(&mut b, "create collection ev (k text, n int, v vector<2>)");
            let b = Arc::new(RwLock::new(b));
            let req = rest_post("/ev", rest_docs(40));
            let (early, mut ready) = rest_early(&b, &req);
            assert_eq!(ready.built(), 1);
            rest_run(&mut a, change);
            rest_run(&mut b.write().unwrap(), change);
            assert!(
                !early.as_ref().unwrap().holds(&b.read().unwrap()),
                "{change}"
            );
            let cfg = Config::default();
            let resp = rest_write(&b, &cfg, &req, &Who::Full, None, early.as_ref(), &mut ready);
            let body = String::from_utf8_lossy(&resp.body);
            assert_eq!(resp.status, 201, "{change}: {body}");
            let routed = api::route(&a, &req).unwrap();
            a.execute_with(&routed.statement, &[]).unwrap();
            let b = Arc::into_inner(b).unwrap().into_inner().unwrap();
            let all = fennec_ql::parse_one("get ev order id").unwrap();
            assert_eq!(a.query(&all, &[]).unwrap(), b.query(&all, &[]).unwrap());
            drop((a, b));
            let (x, y) = (
                std::fs::read(&a_path).unwrap(),
                std::fs::read(&b_path).unwrap(),
            );
            assert!(x == y, "{change}: {} and {} bytes differ", x.len(), y.len());
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A replayed `Idempotency-Key` waits for the streams as its first try's
    /// answer did: a standby that connected after that answer, not yet sent
    /// the key's block, holds the replay its `SENT_WAIT` -- counted by
    /// `waited_out`, never the clock -- and, let lag then as a durable
    /// write lets it, no longer. Answered at once, a failover to that
    /// standby took back a write the client held as made.
    #[test]
    fn a_replay_waits_for_the_streams_as_its_first_try() {
        let dir = std::env::temp_dir().join(format!(
            "fennec-replay-sent-{}-{}",
            std::process::id(),
            std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("db.fennec");
        let (db, feed) = replication::open(path.to_str().unwrap(), 1 << 20).unwrap();
        let db = Arc::new(RwLock::new(db));
        let cfg = Config {
            sync_on_write: true,
            ..Config::default()
        };
        let send = |sql: &str, key: Option<&str>| {
            let req = Request {
                method: Method::Post,
                target: "/query".into(),
                path: "/query".into(),
                query: Vec::new(),
                headers: key
                    .map(|k| ("Idempotency-Key".to_string(), k.to_string()))
                    .into_iter()
                    .collect(),
                body: format!(r#"{{"query":"{sql}"}}"#).into_bytes(),
                keep_alive: false,
            };
            metrics::begin_request();
            let resp = handle(&db, &cfg, &req);
            let replayed = resp.extra.iter().any(|(k, _)| k == "Idempotent-Replayed");
            let body = String::from_utf8_lossy(&resp.body).into_owned();
            (resp.status, replayed, body)
        };
        let (status, _, body) = send("create collection t (n int)", None);
        assert_eq!(status, 200, "{body}");
        let before = db.read().unwrap().change_seq();
        let (status, replayed, first) = send("put t {n: 1}", Some("k-1"));
        assert_eq!((status, replayed), (200, false), "{first}");
        assert_eq!(feed.waited_out(), 0, "no stream was there to wait for");
        // A standby keeping up from before the key's block.
        feed.sending(7, before);
        let (status, replayed, again) = send("put t {n: 1}", Some("k-1"));
        assert_eq!((status, replayed), (200, true), "{again}");
        assert_eq!(again, first);
        assert_eq!(
            feed.waited_out(),
            1,
            "the replay was answered before the stream was sent the key's block"
        );
        let (status, replayed, _) = send("put t {n: 1}", Some("k-1"));
        assert_eq!((status, replayed), (200, true));
        assert_eq!(feed.waited_out(), 1, "a lagging stream was waited for");
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// On a tenant node a replay waits for the node's stream of every
    /// tenant as its first try's answer did: not for it while it is held up
    /// on another tenant (`Sender::held`), which no durable write waits
    /// for, and for it, its `SENT_WAIT`, once it keeps up short of the
    /// key's block -- a node failed over to the standby that stream feeds
    /// took back a write the client held as made. Counted by `waited_out`,
    /// never the clock.
    #[test]
    fn a_tenants_replay_waits_for_the_nodes_stream_as_its_first_try() {
        let dir = std::env::temp_dir().join(format!(
            "fennec-replay-node-{}-{}",
            std::process::id(),
            std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()
        ));
        let tenants = Tenants::new(&dir)
            .unwrap()
            .with_replication(tenants::Replicated {
                token: "repl".into(),
                buffer: 1 << 20,
                upstream: None,
                sync_on_write: true,
            });
        let t = tenants.create("acme").unwrap();
        let feed = Arc::clone(t.repl.as_ref().and_then(|r| r.feed()).expect("a feed"));
        let cfg = Config {
            sync_on_write: true,
            ..Config::default()
        };
        let send = |sql: &str, key: Option<&str>| {
            let req = Request {
                method: Method::Post,
                target: "/query".into(),
                path: "/query".into(),
                query: Vec::new(),
                headers: key
                    .map(|k| ("Idempotency-Key".to_string(), k.to_string()))
                    .into_iter()
                    .collect(),
                body: format!(r#"{{"query":"{sql}"}}"#).into_bytes(),
                keep_alive: false,
            };
            metrics::begin_request();
            let resp = handle_tenant(&t, &cfg, &req, None);
            let replayed = resp.extra.iter().any(|(k, _)| k == "Idempotent-Replayed");
            let body = String::from_utf8_lossy(&resp.body).into_owned();
            (resp.status, replayed, body)
        };
        let (status, _, body) = send("create collection notes (n int)", None);
        assert_eq!(status, 200, "{body}");
        let before = t.db.read().unwrap().change_seq();
        let (status, replayed, first) = send("put notes {n: 1}", Some("k-1"));
        assert_eq!((status, replayed), (200, false), "{first}");
        // The node's stream, from before the key's block, held up on
        // another tenant's image.
        let held = Arc::new(std::sync::atomic::AtomicBool::new(true));
        feed.sending_as(9, before, Some(&held), false);
        let (status, replayed, again) = send("put notes {n: 1}", Some("k-1"));
        assert_eq!((status, replayed, &again), (200, true, &first));
        assert_eq!(
            feed.waited_out(),
            0,
            "the replay waited for a stream held up elsewhere"
        );
        held.store(false, Ordering::Relaxed);
        let (status, replayed, again) = send("put notes {n: 1}", Some("k-1"));
        assert_eq!((status, replayed, &again), (200, true, &first));
        assert_eq!(
            feed.waited_out(),
            1,
            "the replay was answered before the node's stream was sent the key's block"
        );
        drop(t);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A webhook event's 2xx waits for a standby a promotion could take it
    /// from (`docs/design/named-statements.md`, *What a sender is told*): a
    /// replica's stream that has not sent the event's block within
    /// `SENT_WAIT` makes its answer a 503 with `Retry-After`, the block
    /// landed and its key kept, and the event sent again is answered from
    /// its key once the standby has been sent it -- never a 2xx a failover to that
    /// standby would make a lie -- the block that took the key, not the
    /// database's latest change. An archiver's stream is no standby: no
    /// promotion takes an event from it. Counted by the answers, never the
    /// clock.
    #[test]
    fn an_events_2xx_waits_for_a_standby_to_hold_it() {
        let dir = std::env::temp_dir().join(format!(
            "fennec-hook-standby-{}-{}",
            std::process::id(),
            std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("db.fennec");
        fennec_ql::install();
        let (mut db, feed) = replication::open(path.to_str().unwrap(), 1 << 20).unwrap();
        db.allow_hooks();
        for q in [
            "create collection orders (ref text @hash, status text)",
            "put orders {ref: 'o-1', status: 'open'}",
            "put orders {ref: 'o-2', status: 'open'}",
            "create statement paid($order text from event.order) on hook stripe as set orders \
             {status: 'paid'} where ref = $order require 1",
        ] {
            db.execute(&fennec_ql::parse_one(q).unwrap()).unwrap();
        }
        let db = Arc::new(RwLock::new(db));
        const SECRET: &str = "whsec_standby_test";
        let read = |_: &str| Ok(SECRET.as_bytes().to_vec());
        let hooks = Arc::new(hooks::Hooks::read("stripe stripe s\n", read, 64 << 20).unwrap());
        hooks.send_from(&feed);
        let cfg = Config {
            hooks: Some(hooks),
            ..Config::default()
        };
        let send = |id: &str, order: &str| {
            let body = format!(r#"{{"id":"{id}","order":"{order}"}}"#);
            let t = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs();
            let mac = crypto::hmac_sha256(SECRET.as_bytes(), format!("{t}.{body}").as_bytes());
            let hex: String = mac.iter().map(|b| format!("{b:02x}")).collect();
            let req = Request {
                method: Method::Post,
                target: "/_hooks/stripe".into(),
                path: "/_hooks/stripe".into(),
                query: Vec::new(),
                headers: vec![
                    ("Content-Type".into(), "application/json".into()),
                    ("Stripe-Signature".into(), format!("t={t},v1={hex}")),
                ],
                body: body.into_bytes(),
                keep_alive: false,
            };
            metrics::begin_request();
            let resp = handle(&db, &cfg, &req);
            let replayed = resp.extra.iter().any(|(k, _)| k == "Idempotent-Replayed");
            let retry = resp.extra.iter().any(|(k, _)| k == "Retry-After");
            let body = String::from_utf8_lossy(&resp.body).into_owned();
            (resp.status, replayed, retry, body)
        };
        // An archiver keeping up: no standby, so answered once the fsync
        // and the streams keeping up are done.
        feed.sending_standby(8, db.read().unwrap().change_seq(), false);
        let (status, _, _, body) = send("evt_1", "o-1");
        assert_eq!(status, 200, "{body}");
        // A standby from before the next event's block, which it never
        // sends.
        feed.sending_standby(7, db.read().unwrap().change_seq(), true);
        let (status, replayed, retry, body) = send("evt_2", "o-2");
        assert_eq!((status, replayed, retry), (503, false, true), "{body}");
        assert!(body.contains("retry_after"), "{body}");
        let paid = db
            .read()
            .unwrap()
            .query(
                &fennec_ql::parse_one("get orders count where status = 'paid'").unwrap(),
                &[],
            )
            .unwrap();
        assert!(
            fennec_core::json::response_to_string(&paid).contains(r#"{"count":2}"#),
            "the block landed, its key kept"
        );
        let seq = db.read().unwrap().change_seq();
        feed.sent(7, seq, true);
        let (status, replayed, retry, body) = send("evt_2", "o-2");
        assert_eq!((status, replayed, retry), (200, true, false), "{body}");
        assert_eq!(body, r#"{"event":"evt_2","taken":1}"#);
        // A replay waits for the block that took its key, never the
        // database's latest: a write since, which the standby was never
        // sent, holds back no replay of an event the standby was sent.
        let later = fennec_ql::parse_one("put orders {ref: 'o-3', status: 'open'}").unwrap();
        db.write().unwrap().execute(&later).unwrap();
        assert!(db.read().unwrap().change_seq() > seq);
        let (status, replayed, retry, body) = send("evt_2", "o-2");
        assert_eq!((status, replayed, retry), (200, true, false), "{body}");
        drop(db);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A tenant's event, verified against the secrets its node keeps beside
    /// its file and taken in its database: its 2xx waits for a standby of
    /// the tenant's to be sent it -- 503 with `Retry-After` past `SENT_WAIT`
    /// otherwise, the block landed and its key kept, the event sent again
    /// answered from its key once the standby has been sent it -- and a stream
    /// marked as no standby's (a read replica's, an archiver's) is none it
    /// waits for. Its lease lapsing after its block landed is `outcome:
    /// unknown`, never the 2xx a failover meanwhile would make a lie; the
    /// event sent again under a lease is answered from its key. Counted by
    /// the answers and the database's change, never the clock.
    #[test]
    fn a_tenants_event_waits_for_its_standby_and_is_asked_of_its_lease() {
        let dir = std::env::temp_dir().join(format!(
            "fennec-tenant-hook-{}-{}",
            std::process::id(),
            std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()
        ));
        fennec_ql::install();
        let tenants =
            Tenants::new(&dir)
                .unwrap()
                .with_lease()
                .with_replication(tenants::Replicated {
                    token: "repl".into(),
                    buffer: 1 << 20,
                    upstream: None,
                    sync_on_write: true,
                });
        let lease = Arc::clone(tenants.lease().unwrap());
        assert!(lease.grant(60_000, "e1", Some(vec!["acme".into()])).is_ok());
        let t = tenants.create("acme").unwrap();
        for q in [
            "create collection orders (ref text @hash, status text)",
            "put orders {ref: 'o-1', status: 'open'}",
            "put orders {ref: 'o-2', status: 'open'}",
            "put orders {ref: 'o-3', status: 'open'}",
            "create statement paid($order text from event.order) on hook stripe as set orders \
             {status: 'paid'} where ref = $order require 1",
        ] {
            let q = fennec_ql::parse_one(q).unwrap();
            t.db.write().unwrap().execute(&q).unwrap();
        }
        const SECRET: &str = "whsec_a_tenants_own";
        let put = format!(r#"{{"scheme":"stripe","secrets":["{SECRET}"]}}"#);
        tenants
            .with_hooks("acme", true, &mut |s, open| {
                s.put_hook("acme", "stripe", put.as_bytes(), open)
                    .map(|v| v.to_string())
            })
            .unwrap();
        let cfg = Config::default();
        let feed = Arc::clone(t.repl.as_ref().unwrap().feed().unwrap());
        let send = |id: &str, order: &str| {
            let body = format!(r#"{{"id":"{id}","order":"{order}"}}"#);
            let at = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs();
            let mac = crypto::hmac_sha256(SECRET.as_bytes(), format!("{at}.{body}").as_bytes());
            let hex: String = mac.iter().map(|b| format!("{b:02x}")).collect();
            let mut req = Request {
                method: Method::Post,
                target: "/t/acme/_hooks/stripe".into(),
                path: "/t/acme/_hooks/stripe".into(),
                query: Vec::new(),
                headers: vec![
                    ("Content-Type".into(), "application/json".into()),
                    ("Stripe-Signature".into(), format!("t={at},v1={hex}")),
                ],
                body: body.into_bytes(),
                keep_alive: false,
            };
            let v = tenants
                .hooks()
                .verify("acme", "stripe", &req, hooks::now_ms());
            let v = v.unwrap_or_else(|c| panic!("did not verify: {}", c.name()));
            req.path = "/_hooks/stripe".into();
            metrics::begin_request();
            let resp = handle_tenant(&t, &cfg, &req, Some(&v));
            let replayed = resp.extra.iter().any(|(k, _)| k == "Idempotent-Replayed");
            let retry = resp.extra.iter().any(|(k, _)| k == "Retry-After");
            let body = String::from_utf8_lossy(&resp.body).into_owned();
            (resp.status, replayed, retry, body)
        };
        let seq = || t.db.read().unwrap().change_seq();
        // A stream marked as no standby's, keeping up: answered once on
        // disk.
        feed.sending_standby(8, seq(), false);
        let (status, _, _, body) = send("evt_1", "o-1");
        assert_eq!(status, 200, "{body}");
        // A standby from before the next event's block, which it never
        // sends: the block lands, its key kept, and the sender is told to
        // come back.
        feed.sending_standby(7, seq(), true);
        let (status, replayed, retry, body) = send("evt_2", "o-2");
        assert_eq!((status, replayed, retry), (503, false, true), "{body}");
        feed.sent(7, seq(), true);
        let (status, replayed, _, body) = send("evt_2", "o-2");
        assert_eq!((status, replayed), (200, true), "{body}");
        assert_eq!(body, r#"{"event":"evt_2","taken":1}"#);

        // The lease lapses once the next event's block landed, while its
        // answer waits for the standby: unknown, whether or not the standby
        // is sent the block before the wait ends.
        let before = seq();
        let (late, waited) = std::thread::scope(|s| {
            let sent = s.spawn(|| send("evt_3", "o-3"));
            let deadline = std::time::Instant::now() + Duration::from_secs(30);
            while seq() == before {
                assert!(
                    std::time::Instant::now() < deadline,
                    "the block never landed"
                );
                std::thread::yield_now();
            }
            assert!(lease.grant(0, "e1", None).is_ok());
            feed.sent(7, seq(), true);
            (sent.join().unwrap(), seq())
        });
        let (status, _, _, body) = late;
        assert_eq!(status, 500, "{body}");
        assert!(body.contains(r#""outcome":"unknown""#), "{body}");
        // Leased again, the event sent again is answered from its key, the
        // order paid once.
        assert!(lease.grant(60_000, "e1", Some(vec!["acme".into()])).is_ok());
        let (status, replayed, _, body) = send("evt_3", "o-3");
        assert_eq!((status, replayed), (200, true), "{body}");
        assert_eq!(seq(), waited, "nothing written again");
        drop(t);
        let _ = std::fs::remove_dir_all(dir);
    }
}
