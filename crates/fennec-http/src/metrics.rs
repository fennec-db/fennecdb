//! `GET /_metrics`: what the server has done and what it holds, in
//! Prometheus's text format.
//!
//! A statement is counted from its arrival to its answer -- the wait for the
//! lock and, under `--sync always`, for the disk included, since that is the
//! latency a client sees -- by whether it wrote. The counters are process-wide atomics, spread over shards a
//! thread each: every connection is a thread, and eight of them counting
//! into one set of counters cost a statement 720 ns in a tight loop, where
//! one alone costs 6.4 ns -- the cache line went from core to core. With a
//! shard each, eight cost 6.7 ns. A thread takes the next shard as it
//! starts, and a scrape adds them up.
//!
//! The path carries an underscore, as `/_admin` and `/_replication` do: a
//! collection may well be called `metrics`, and `GET /metrics` is how its
//! rows are read. Prometheus takes the path as `metrics_path`.
//!
//! The gauges are read under the database's shared lock, which a scrape
//! holds as briefly as a `count` does. The counters are one set per process
//! -- `fennec-server` serves one database, or one directory of tenants, per
//! process -- and a tenant node counts its tenants, not what they hold: a
//! tenant's collection names are not the node's to publish.

use crate::http::{Request, Response};
use crate::replication::Replication;
use crate::tenants::Stats;
use crate::{crypto::ct_eq, Config};
use fennec_core::engine::{HookRuns, Runs};
use fennec_core::prelude::*;
use std::cell::Cell;
use std::fmt::{Display, Write as _};
use std::sync::atomic::{AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Upper bounds of the latency buckets, in microseconds: 100 µs, where a
/// point read over HTTP lands, to 10 s, where a full rebuild does.
pub const BUCKETS: [u64; 16] = [
    100, 250, 500, 1_000, 2_500, 5_000, 10_000, 25_000, 50_000, 100_000, 250_000, 500_000,
    1_000_000, 2_500_000, 5_000_000, 10_000_000,
];

#[allow(clippy::declare_interior_mutable_const)]
const ZERO: AtomicU64 = AtomicU64::new(0);

/// Durations, as a Prometheus histogram counts them: how many, their sum,
/// and a count a bucket of `bounds` (microseconds). A bucket counts only its
/// own range; the exposition adds them up, as Prometheus's buckets are
/// cumulative. The router counts its requests with these as a node counts
/// its statements.
pub struct Timings {
    bounds: &'static [u64; 16],
    count: AtomicU64,
    micros: AtomicU64,
    buckets: [AtomicU64; 16],
}

impl Timings {
    pub const fn new(bounds: &'static [u64; 16]) -> Timings {
        Timings {
            bounds,
            count: ZERO,
            micros: ZERO,
            buckets: [ZERO; 16],
        }
    }

    pub fn add(&self, took: Duration) {
        let micros = took.as_micros().min(u64::MAX as u128) as u64;
        self.count.fetch_add(1, Ordering::Relaxed);
        self.micros.fetch_add(micros, Ordering::Relaxed);
        if let Some(b) = self.bounds.iter().position(|&le| micros <= le) {
            self.buckets[b].fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// The histogram `name` with `labels`, over the same series of each shard.
/// Shards are read one after another while counting goes on, so a total can
/// be one short of a bucket read a moment later -- as any scrape of a
/// running server can be.
pub fn histogram(out: &mut Text, name: &str, labels: &[(&str, &str)], shards: &[&Timings]) {
    let Some(first) = shards.first() else {
        return;
    };
    let total =
        |f: &dyn Fn(&Timings) -> &AtomicU64| -> u64 { shards.iter().map(|t| load(f(t))).sum() };
    let bucket = format!("{name}_bucket");
    let with = |le: &str, n: u64, out: &mut Text| {
        let mut all = labels.to_vec();
        all.push(("le", le));
        out.sample(&bucket, &all, n);
    };
    let mut below = 0;
    for (i, le) in first.bounds.iter().enumerate() {
        below += total(&|t| &t.buckets[i]);
        with(&format!("{}", *le as f64 / 1e6), below, out);
    }
    let count = total(&|t| &t.count);
    with("+Inf", count, out);
    let micros = total(&|t| &t.micros);
    out.sample(&format!("{name}_sum"), labels, micros as f64 / 1e6);
    out.sample(&format!("{name}_count"), labels, count);
}

/// The statements of one kind.
struct Series {
    timings: Timings,
    errors: AtomicU64,
}

#[allow(clippy::declare_interior_mutable_const)]
const SERIES: Series = Series {
    timings: Timings::new(&BUCKETS),
    errors: ZERO,
};

#[allow(clippy::declare_interior_mutable_const)]
const ROW: [Series; 2] = [SERIES; 2];

/// One thread's counters -- a few threads' past sixteen. Aligned so that no
/// two shards share a cache line (128 bytes: Apple's cores fetch two lines
/// of 64 at once).
#[repr(align(128))]
struct Shard {
    /// `[wrote]`.
    statements: [Series; 2],
    slow: AtomicU64,
    /// The runs of statements bound to writes (`fennec_bound_runs_total`),
    /// a row a binding each, and the writes a binding refused.
    bound_runs: AtomicU64,
    bound_refused: AtomicU64,
    /// Connections ended for their client's slowness, by
    /// [`crate::conn::Timeout`] (`fennec_client_timeouts_total`): counted on
    /// the connection's thread, as its statements are.
    timeouts: [AtomicU64; 3],
    /// Seeds sent to streams, by why ([`crate::sse::Seeded`],
    /// `fennec_stream_seeds_total`): counted on the stream's thread.
    seeds: [AtomicU64; 4],
}

#[allow(clippy::declare_interior_mutable_const)]
const SHARD: Shard = Shard {
    statements: ROW,
    slow: ZERO,
    bound_runs: ZERO,
    bound_refused: ZERO,
    timeouts: [ZERO; 3],
    seeds: [ZERO; 4],
};

static SHARDS: [Shard; SHARD_COUNT] = [SHARD; SHARD_COUNT];
static NEXT_SHARD: AtomicUsize = AtomicUsize::new(0);
static CONNECTIONS: AtomicI64 = AtomicI64::new(0);
/// `--slow-ms` in microseconds; `u64::MAX` is off, 0 every statement.
static SLOW_MICROS: AtomicU64 = AtomicU64::new(u64::MAX);
static STARTED: OnceLock<u64> = OnceLock::new();

thread_local! {
    /// Whether the statement this thread is running wrote. A connection is
    /// a thread and runs one statement at a time, so the flag is set where
    /// the write lock is taken and read where the statement is counted,
    /// with no signature between the two having to carry it.
    static WROTE: Cell<bool> = const { Cell::new(false) };
    /// The change the last block this thread landed left its database at,
    /// since the request it is answering began: what a tenant's answer
    /// after a lapsed lease names (`handle_admitted`). Set by the engine's
    /// watcher, which runs on the thread that commits (`Hub::landed`).
    static LANDED: Cell<Option<u64>> = const { Cell::new(None) };
    /// The named statement the request this thread serves called alone,
    /// and the version of it that ran: its slow line names the call by its
    /// shape and that version ([`called`]).
    static CALLED: std::cell::RefCell<Option<Called>> = const { std::cell::RefCell::new(None) };
    /// The slow line's `bound` for the request this thread serves, held by
    /// [`bound`] where the request is slow and taken by [`record`] as it
    /// writes that line.
    static SLOW_BOUND: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
    /// The slow line's `hook` for the event the request this thread serves
    /// took, held by [`hooked`] where the request is slow and taken by
    /// [`record`] as it writes that line.
    static SLOW_HOOK: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
    /// This thread's shard, handed out in turn.
    static MINE: usize = NEXT_SHARD.fetch_add(1, Ordering::Relaxed) % SHARDS.len();
}

/// Counters are kept in this many shards, a thread each and a few threads'
/// past it.
pub const SHARD_COUNT: usize = 16;

/// This thread's shard, below [`SHARD_COUNT`]: for counters of a process's
/// own kept as these are, the router's.
pub fn shard() -> usize {
    MINE.with(|m| *m)
}

/// Notes that the statement this thread is running writes.
pub fn wrote() {
    WROTE.with(|w| w.set(true));
}

/// Whether the statement this thread is running writes ([`wrote`]): what a
/// tenant's answer is asked after a lease that lapsed under it.
pub fn writing() -> bool {
    WROTE.with(Cell::get)
}

/// Notes that a block landed on this thread, leaving its database at `seq`.
pub fn landed(seq: u64) {
    LANDED.with(|l| l.set(Some(seq)));
}

/// Where the last block this request landed left its database, if one did
/// ([`landed`]).
pub fn landed_at() -> Option<u64> {
    LANDED.with(Cell::get)
}

/// A request begins on this thread: what the one before it wrote is not
/// its. Cleared by [`record`] alone, the flag outlived a request answered
/// on a path that records none -- `POST /_admin/tenants/<t>/schema` -- and
/// the next request on its keep-alive connection, a read, was asked of a
/// write it never made.
pub fn begin_request() {
    WROTE.with(|w| w.set(false));
    LANDED.with(|l| l.set(None));
}

/// Statements that took `ms` or longer are logged with their text: `--slow-ms`.
/// 0 logs every statement, as PostgreSQL's `log_min_duration_statement`
/// does: a log collector's pipeline is tried out on what a server answers
/// now, not on what it answers slowly some day.
pub fn set_slow(ms: u64) {
    SLOW_MICROS.store(ms.saturating_mul(1000), Ordering::Relaxed);
}

/// The process's start, for `fennec_start_time_seconds`. Called when a
/// server starts; the first call wins.
pub fn started() {
    STARTED.get_or_init(now_secs);
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// A call's name and the version of it that ran, `(history, change)`.
type Called = (String, Option<(u64, u64)>);

/// Notes that the request this thread serves called the statement `name`
/// alone -- `POST /_call/<name>`, or one `call` over `/query` -- and that
/// the definition at `version` ran, where one did: its slow line's
/// `statement` is the call's shape, `call <name> $1`, never its arguments,
/// and the line names the version, which tells two definitions of one name
/// apart (`docs/design/named-statements.md`, *Counted and traced by name*).
pub fn called(name: &str, version: Option<(u64, u64)>) {
    CALLED.with(|c| *c.borrow_mut() = Some((name.to_string(), version)));
}

/// Counts a statement that took `took`, and logs it when it is slow. `text`
/// is asked for only then, and not for a call ([`called`]).
pub fn record(took: Duration, failed: bool, tenant: Option<&str>, text: impl FnOnce() -> String) {
    let wrote = WROTE.with(|w| w.replace(false));
    let called = CALLED.with(|c| c.borrow_mut().take());
    let shard = &SHARDS[shard()];
    let s = &shard.statements[wrote as usize];
    let micros = took.as_micros().min(u64::MAX as u128) as u64;
    s.timings.add(took);
    if failed {
        s.errors.fetch_add(1, Ordering::Relaxed);
    }
    if micros >= SLOW_MICROS.load(Ordering::Relaxed) {
        shard.slow.fetch_add(1, Ordering::Relaxed);
        let (mut text, version) = match called {
            Some((name, version)) => (format!("call {name} $1"), version),
            None => (text(), None),
        };
        // A statement can be a bulk `put` of megabytes; the log wants what
        // it was, not all of it.
        if text.len() > 1000 {
            let mut end = 1000;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            text.truncate(end);
            text.push_str("...");
        }
        slow_line(micros, wrote, failed, tenant, &text, version, None);
    }
}

/// A scheduled statement's run, which held the write lock for `took`,
/// logged with the slow statements where that is past `--slow-ms` and
/// counted among them (`docs/design/named-statements.md`, *Watching
/// schedules*): its `statement` the shape `/_stats/statements` counts it
/// as, `schedule <name>`, and its `scheduled` the statement, the version
/// that ran, the slot and its rows, `["purge",[3,41],"2026-11-03T03:00:00Z",12]`.
/// Its time is the run's under the lock, never how late it ran, which the
/// lateness histogram holds. A run is no request: it counts in no
/// statement's family but the slow one.
#[allow(clippy::too_many_arguments)]
pub(crate) fn scheduled(
    took: Duration,
    failed: bool,
    tenant: Option<&str>,
    name: &str,
    version: (u64, u64),
    slot: i64,
    rows: u64,
) {
    let micros = took.as_micros().min(u64::MAX as u128) as u64;
    if micros < SLOW_MICROS.load(Ordering::Relaxed) {
        return;
    }
    SHARDS[shard()].slow.fetch_add(1, Ordering::Relaxed);
    let mut run = String::from("[");
    fennec_core::json::escape_into(&mut run, name);
    let _ = write!(run, ",[{},{}],", version.0, version.1);
    fennec_core::json::escape_into(&mut run, &fennec_core::time::format_iso(slot));
    let _ = write!(run, ",{rows}]");
    let shape = format!("schedule {name}");
    slow_line(micros, true, failed, tenant, &shape, None, Some(&run));
}

/// Counts a connection this thread serves ended for its client's slowness
/// ([`crate::conn::Timeout`]): a connection's once, as it ends -- a cut
/// request before its 408 is written.
#[cold]
pub(crate) fn timed_out(why: crate::conn::Timeout) {
    SHARDS[shard()].timeouts[why as usize].fetch_add(1, Ordering::Relaxed);
}

/// Counts a seed a stream this thread serves is sent, by why
/// ([`crate::sse::Seeded`]): once a seed, and once more each time it is
/// read again for the ring passing its pin or an image.
#[inline(never)]
pub(crate) fn seeded(why: crate::sse::Seeded) {
    SHARDS[shard()].seeds[why as usize].fetch_add(1, Ordering::Relaxed);
}

/// The seeds counted for `why` ([`seeded`]), every shard's.
pub(crate) fn seeds(why: crate::sse::Seeded) -> u64 {
    SHARDS.iter().map(|s| load(&s.seeds[why as usize])).sum()
}

/// What the statements bound to the writes of the request this thread
/// serves did (`Database::take_runs`), taken before the request is counted
/// ([`record`]) and only where one ran: its runs and refusals counted, and
/// where the request, which took `took`, is slow, its line's `bound` held
/// for [`record`] to write.
pub(crate) fn bound(r: &Runs, took: Duration) {
    let shard = &SHARDS[shard()];
    let runs: u64 = r.ran.iter().map(|r| r.rows).sum();
    shard.bound_runs.fetch_add(runs, Ordering::Relaxed);
    (shard.bound_refused).fetch_add(r.refused as u64, Ordering::Relaxed);
    let micros = took.as_micros().min(u64::MAX as u128) as u64;
    if micros >= SLOW_MICROS.load(Ordering::Relaxed) && !r.ran.is_empty() {
        SLOW_BOUND.with(|b| *b.borrow_mut() = Some(bound_json(r)));
    }
}

/// The statements a webhook event's taking ran (`Database::take_runs`'s
/// [`HookRuns`]), on the request that took it: where the request, which took
/// `took`, is slow, its line's `hook` held for [`record`] to write -- the
/// hook and each statement with its version and rows, `["stripe",
/// [["stripe_paid",[3,41],1]]]` (`docs/design/named-statements.md`,
/// *Watching hooks*): never the event's key, a value of its body or a
/// secret.
pub(crate) fn hooked(t: &HookRuns, took: Duration) {
    let micros = took.as_micros().min(u64::MAX as u128) as u64;
    if micros < SLOW_MICROS.load(Ordering::Relaxed) {
        return;
    }
    let mut out = String::from("[");
    fennec_core::json::escape_into(&mut out, &t.hook);
    out.push_str(",[");
    for (i, ran) in t.ran.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push('[');
        fennec_core::json::escape_into(&mut out, &ran.name);
        let (h, c) = ran.version;
        let _ = write!(out, ",[{h},{c}],{}]", ran.rows);
    }
    out.push_str("]]");
    SLOW_HOOK.with(|b| *b.borrow_mut() = Some(out));
}

/// A binding's runs over a request: its name and version, the statements
/// that woke it, its rows and the time its runs took.
type ByBinding<'a> = (&'a str, (u64, u64), u64, u64, Duration);

/// A request's bindings by name and version, in the order each first ran.
fn by_binding(r: &Runs) -> Vec<ByBinding<'_>> {
    let mut out: Vec<ByBinding<'_>> = Vec::new();
    for ran in &r.ran {
        match out
            .iter_mut()
            .find(|e| e.0 == ran.name && e.1 == ran.version)
        {
            Some(e) => (e.2, e.3, e.4) = (e.2 + 1, e.3 + ran.rows, e.4 + ran.took),
            None => out.push((&ran.name, ran.version, 1, ran.rows, ran.took)),
        }
    }
    out
}

/// The slow line's `bound`: each binding the request woke, with its
/// version and rows, `[["paid_ledger",[3,41],12]]`
/// (`docs/design/named-statements.md`, *Watching bindings*).
fn bound_json(r: &Runs) -> String {
    let mut out = String::from("[");
    for (i, (name, (h, c), _, rows, _)) in by_binding(r).into_iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push('[');
        fennec_core::json::escape_into(&mut out, name);
        let _ = write!(out, ",[{h},{c}],{rows}]");
    }
    out.push(']');
    out
}

/// A slow statement's JSON line on stderr: the audit log's shape
/// ([`crate::audit::line`]), so that a log collector reads both with one
/// parser and joins either to the request by its `request_id`. Text, as it
/// was, needed a pattern of its own in every collector.
fn slow_line(
    micros: u64,
    wrote: bool,
    failed: bool,
    tenant: Option<&str>,
    text: &str,
    version: Option<(u64, u64)>,
    scheduled: Option<&str>,
) {
    use crate::audit::{Field, Level};
    // What the statements bound to the request's writes did, held for this
    // line where the request was slow ([`bound`]).
    let bound = SLOW_BOUND.with(|b| b.borrow_mut().take());
    // And the statements the event it took ran ([`hooked`]).
    let hook = SLOW_HOOK.with(|b| b.borrow_mut().take());
    let mut fields = vec![
        ("duration_ms", Field::Num(micros as f64 / 1000.0)),
        ("kind", Field::Text(if wrote { "write" } else { "read" })),
        ("failed", Field::Bool(failed)),
    ];
    if let Some(t) = tenant {
        fields.push(("tenant", Field::Text(t)));
    }
    fields.push(("statement", Field::Text(text)));
    if let Some((history, change)) = version {
        fields.push(("version", Field::Pair(history, change)));
    }
    if let Some(s) = scheduled {
        fields.push(("scheduled", Field::Json(s)));
    }
    if let Some(b) = &bound {
        fields.push(("bound", Field::Json(b)));
    }
    if let Some(h) = &hook {
        fields.push(("hook", Field::Json(h)));
    }
    let line = crate::audit::line("slow", Level::Warn, &fields);
    let _ = std::io::Write::write_all(&mut std::io::stderr(), line.as_bytes());
}

/// A connection, counted open for as long as this lives.
pub struct Connection(());

impl Connection {
    pub fn open() -> Connection {
        CONNECTIONS.fetch_add(1, Ordering::Relaxed);
        Connection(())
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        CONNECTIONS.fetch_sub(1, Ordering::Relaxed);
    }
}

/// What a scrape reports on besides the counters.
pub(crate) enum Source<'a> {
    Single {
        db: &'a std::sync::RwLock<Database>,
        repl: Option<&'a Replication>,
    },
    Tenants(Stats),
}

/// The server's token or the admin token may read the metrics; with neither
/// and no JSON Web Tokens, the server is open and so are they. A JWT is not
/// taken: a scoped user must not learn the other collections' names.
pub(crate) fn handle(cfg: &Config, req: &Request, source: Source) -> Response {
    if !allowed(cfg, req, false) {
        return Response::error(401, "invalid or missing token")
            .header("WWW-Authenticate", "Bearer");
    }
    Response {
        status: 200,
        body: render(source, cfg.tls.as_deref(), cfg.home.as_deref()).into_bytes(),
        content_type: "text/plain; version=0.0.4; charset=utf-8",
        extra: Vec::new(),
        seq: None,
        history: None,
        version: None,
        no_transform: false,
        vary_encoding: false,
    }
}

/// A file's home in a bucket (`--archive-to s3://`): its generation and
/// lease, how far behind the writes it answered the bucket is, and what
/// was put (docs/design/durability.md#a-server-whose-home-is-a-bucket).
fn home_metrics(out: &mut Text, f: &crate::HomeFigures) {
    let gauges: [(&str, &str, u64); 4] = [
        (
            "fennec_archive_generation",
            "The generation of the line this server holds or last held.",
            f.generation,
        ),
        (
            "fennec_archive_change",
            "The last change the bucket holds.",
            f.change,
        ),
        (
            "fennec_archive_lease_seconds",
            "What is left of this server's lease on its line; 0 once it lapsed.",
            f.lease_ms / 1000,
        ),
        (
            "fennec_archive_behind_seconds",
            "How long the oldest answered write the bucket does not hold has waited; writes are refused at 30.",
            f.behind_ms / 1000,
        ),
    ];
    for (name, help, v) in gauges {
        out.family(name, "gauge", help);
        out.sample(name, &[], v);
    }
    out.family(
        "fennec_archive_up",
        "gauge",
        "1 while this server holds its line and answers under its lease, 0 otherwise; its state labelled.",
    );
    out.sample(
        "fennec_archive_up",
        &[("state", f.state)],
        u8::from(f.state == "holding"),
    );
    let counters: [(&str, &str, u64); 4] = [
        (
            "fennec_archive_puts_total",
            "Segments of writes put in the bucket.",
            f.puts,
        ),
        (
            "fennec_archive_put_bytes_total",
            "Bytes of the segments put in the bucket.",
            f.put_bytes,
        ),
        (
            "fennec_archive_put_errors_total",
            "Puts of segments the bucket refused or did not answer, each sent again.",
            f.put_errors,
        ),
        (
            "fennec_archive_images_total",
            "Images of the database put in the bucket.",
            f.images,
        ),
    ];
    for (name, help, v) in counters {
        out.family(name, "counter", help);
        out.sample(name, &[], v);
    }
}

/// Whether `req` may read what the node counts: its server token or the
/// admin token, or anyone on a server with neither and no JSON Web Tokens.
/// `admin` asks for the admin token alone, as a tenant node's statements
/// do: they name the tenants' collections. A JWT is never taken: a scoped
/// user must not learn the other collections' names.
pub(crate) fn allowed(cfg: &Config, req: &Request, admin: bool) -> bool {
    let tokens = match admin {
        true => [None, cfg.admin_token.as_deref()],
        false => [cfg.token.as_deref(), cfg.admin_token.as_deref()],
    };
    let open = !admin
        && [cfg.token.as_deref(), cfg.admin_token.as_deref()]
            .iter()
            .all(Option::is_none)
        && cfg.access.is_none();
    let given = req
        .header("authorization")
        .and_then(|v| v.strip_prefix("Bearer "));
    let taken = given.is_some_and(|g| {
        tokens
            .iter()
            .flatten()
            .any(|t| ct_eq(g.as_bytes(), t.as_bytes()))
    });
    // Open, a scrape verifies nothing, whatever it carries. A token held to
    // one the server keeps and refused is a guess at it, whatever a JWT's
    // check before it said (`full`): counted as a token's.
    if taken {
        crate::audit::verified();
    } else if given.is_some() && tokens.iter().any(Option::is_some) {
        crate::audit::refused_as(crate::audit::Kind::Token);
    }
    open || taken
}

/// The version running, when the process started and its memory, which
/// every exposition begins with, the router's too.
pub fn head(out: &mut Text) {
    out.family(
        "fennec_build_info",
        "gauge",
        "The version running, as a label.",
    );
    out.sample("fennec_build_info", &[("version", fennec_core::VERSION)], 1);
    out.family(
        "fennec_start_time_seconds",
        "gauge",
        "When the process started, in seconds since the epoch.",
    );
    out.sample(
        "fennec_start_time_seconds",
        &[],
        *STARTED.get_or_init(now_secs),
    );
    process_memory(out);
}

/// The process's memory as the system counts it, asked at the scrape and
/// never between: its resident set, and in a cgroup v2 the charge, less
/// its page cache, of the group whose limit binds first, and that limit
/// (`fennec_core::cache::charge`). What `--max-memory` holds to is the
/// footprint (`fennec_memory_bytes`); these are what to watch against a
/// container (docs/design/http.md#memory-as-the-system-counts-it). The
/// cgroup's families are declared on every machine and sampled where read,
/// so a rule or a dashboard over them names what every scrape declares.
fn process_memory(out: &mut Text) {
    out.family(
        "fennec_process_resident_memory_bytes",
        "gauge",
        "The process's resident memory (RSS; on Windows its working set): what it allocated and touched, and the pages of its mapped files it has read, which the system takes back first. Not what --max-memory counts (fennec_memory_bytes).",
    );
    if let Some(bytes) = fennec_core::cache::resident() {
        out.sample("fennec_process_resident_memory_bytes", &[], bytes);
    }
    let charge = fennec_core::cache::charge();
    out.family(
        "fennec_cgroup_memory_bytes",
        "gauge",
        "What the process's cgroup is charged less its page cache (memory.current less memory.stat's file): what a container's memory limit stands against. The group whose limit binds first, or the process's own where none is set; in a cgroup v2 alone.",
    );
    if let Some(c) = charge {
        out.sample("fennec_cgroup_memory_bytes", &[], c.bytes);
    }
    out.family(
        "fennec_cgroup_memory_limit_bytes",
        "gauge",
        "That cgroup's memory limit (memory.max), where one is set: a container's --memory, a unit's MemoryMax=.",
    );
    if let Some(limit) = charge.and_then(|c| c.limit) {
        out.sample("fennec_cgroup_memory_limit_bytes", &[], limit);
    }
}

/// The exposition: counters, then what the source holds; `tls` the
/// listener's pair, whose renewals it counts.
fn render(
    source: Source,
    tls: Option<&crate::conn::Tls>,
    home: Option<&dyn crate::Home>,
) -> String {
    let mut out = Text::new();
    head(&mut out);

    let kinds = |w: usize| [("kind", ["read", "write"][w])];
    out.family(
        "fennec_statements_total",
        "counter",
        "Statements answered, by whether they wrote.",
    );
    for w in 0..2 {
        let n = sum(w, |s| &s.timings.count);
        out.sample("fennec_statements_total", &kinds(w), n)
    }
    out.family(
        "fennec_statement_errors_total",
        "counter",
        "Statements answered with an error, the client's or the server's.",
    );
    for w in 0..2 {
        let n = sum(w, |s| &s.errors);
        out.sample("fennec_statement_errors_total", &kinds(w), n)
    }
    out.family(
        "fennec_statement_duration_seconds",
        "histogram",
        "From a statement's arrival to its answer: lock waits and, under --sync always, the disk included.",
    );
    for w in 0..2 {
        let shards: Vec<&Timings> = SHARDS.iter().map(|s| &s.statements[w].timings).collect();
        histogram(
            &mut out,
            "fennec_statement_duration_seconds",
            &kinds(w),
            &shards,
        );
    }
    out.family(
        "fennec_slow_statements_total",
        "counter",
        "Statements over --slow-ms, each also logged with its text.",
    );
    let slow: u64 = SHARDS.iter().map(|s| load(&s.slow)).sum();
    out.sample("fennec_slow_statements_total", &[], slow);
    // No label names a binding or its collection: a tenant's schema is its
    // own, and `/_stats/statements` counts each binding by name to those
    // who may read every shape.
    out.family(
        "fennec_bound_runs_total",
        "counter",
        "Runs of statements bound to writes: a row each binding ran for.",
    );
    let runs: u64 = SHARDS.iter().map(|s| load(&s.bound_runs)).sum();
    out.sample("fennec_bound_runs_total", &[], runs);
    out.family(
        "fennec_bound_refused_total",
        "counter",
        "Writes a statement bound to them refused: its guard, a grant it lacked, a bound.",
    );
    let refused: u64 = SHARDS.iter().map(|s| load(&s.bound_refused)).sum();
    out.sample("fennec_bound_refused_total", &[], refused);
    out.family(
        "fennec_refused_total",
        "counter",
        "Requests refused for their token (401), each also in the audit log.",
    );
    out.sample("fennec_refused_total", &[], crate::audit::refused());
    out.family(
        "fennec_request_rate_refused_total",
        "counter",
        "Requests refused 429 for their scoped caller's --request-rate, before anything ran.",
    );
    out.sample(
        "fennec_request_rate_refused_total",
        &[],
        crate::rate::refused(),
    );
    out.family(
        "fennec_auto_compactions_total",
        "counter",
        "Compacts the server ran on its own (--auto-compact), every database it serves together.",
    );
    out.sample(
        "fennec_auto_compactions_total",
        &[],
        crate::link::AUTO_COMPACTIONS.load(Ordering::Relaxed),
    );
    out.family(
        "fennec_auto_compactions_refused_total",
        "counter",
        "Compacts the server tried on its own and was refused, each refusal that stands logged once.",
    );
    out.sample(
        "fennec_auto_compactions_refused_total",
        &[],
        crate::link::AUTO_COMPACTIONS_REFUSED.load(Ordering::Relaxed),
    );
    out.family("fennec_connections", "gauge", "Connections open now.");
    out.sample(
        "fennec_connections",
        &[],
        CONNECTIONS.load(Ordering::Relaxed),
    );
    connections_refused(&mut out, "fennec_connections_refused_total");
    handshakes_failed(&mut out, "fennec_tls_handshakes_failed_total");
    tls_reloads(&mut out, "fennec_tls_reloads_total", tls);
    client_timeouts(&mut out, "fennec_client_timeouts_total");
    out.family(
        "fennec_stream_seeds_total",
        "counter",
        "Seeds sent to streams (GET /<collection>/changes), each the stream's shape sent whole, by why: open (a stream opened with no cursor), resume (one opened at a since its history no longer holds, or one seeded at every resume, its rows needed to tell its deletions: a scoped token's, or one whose shape reads another collection), overrun (the change ring no longer reaching back to a stream's cursor, the writes having outrun its client or its seed or a client resuming after more writes than --changes holds, or to a seed's read as it ended, read again), image (an image a replica adopted under the stream). An overrun rising beside steady writes is a stream sent its seed again and again: a client too slow for its shape, or --changes too small.",
    );
    for (why, reason) in crate::sse::SEEDS {
        out.sample(
            "fennec_stream_seeds_total",
            &[("reason", reason)],
            seeds(why),
        );
    }
    let held = crate::waits::totals();
    out.family(
        "fennec_held_requests",
        "gauge",
        "Writes held now until they can write (Fennec-Wait), each a connection.",
    );
    out.sample("fennec_held_requests", &[], held.held);
    out.family(
        "fennec_held_looks_total",
        "counter",
        "Looks for a group of held writes, all made by the one held request looking for every group, at a write or a row's time.",
    );
    out.sample("fennec_held_looks_total", &[], held.looks);
    out.family(
        "fennec_held_runs_total",
        "counter",
        "Held writes run again after a look found a row for them, or at their wait's end after a write landed since their last run.",
    );
    out.sample("fennec_held_runs_total", &[], held.runs);
    crate::schedule::metrics(&mut out);
    crate::hooks::metrics(&mut out);
    crate::trace::metrics(&mut out);
    crate::mcp::metrics(&mut out);
    if let Some(home) = home {
        home_metrics(&mut out, &home.figures());
    }

    match source {
        Source::Single { db, repl } => {
            let g = db.read().unwrap_or_else(|e| e.into_inner());
            let stats = g.stats();
            out.family("fennec_documents", "gauge", "Documents in a collection.");
            for c in &stats {
                out.sample("fennec_documents", &[("collection", &c.name)], c.documents);
            }
            out.family(
                "fennec_data_bytes",
                "gauge",
                "A collection's live records, in bytes.",
            );
            // The live records alone, as the help says: `c.bytes` holds the
            // dead ones too, and a dashboard adds `fennec_dead_bytes` to it.
            for c in &stats {
                out.sample(
                    "fennec_data_bytes",
                    &[("collection", &c.name)],
                    c.live_bytes(),
                );
            }
            out.family(
                "fennec_dead_bytes",
                "gauge",
                "A collection's overwritten and deleted records, which compact gives back.",
            );
            for c in &stats {
                out.sample(
                    "fennec_dead_bytes",
                    &[("collection", &c.name)],
                    c.dead_bytes,
                );
            }
            out.family(
                "fennec_memory_bytes",
                "gauge",
                "The data footprint --max-memory holds to: records, indexes and graphs. Not RSS.",
            );
            out.sample("fennec_memory_bytes", &[], g.memory_bytes());
            let garbage = g.garbage();
            out.family(
                "fennec_file_bytes",
                "gauge",
                "The database's file as written: live records, dead ones and the graphs.",
            );
            out.sample("fennec_file_bytes", &[], garbage.file);
            out.family(
                "fennec_reclaimable_bytes",
                "gauge",
                "What a compact would give back of the file now; --auto-compact runs one past its share.",
            );
            out.sample("fennec_reclaimable_bytes", &[], garbage.dead());
            out.family(
                "fennec_change_sequence",
                "gauge",
                "The last write's sequence number; a replica's trails its primary's by its lag.",
            );
            let seq = g.change_seq();
            out.sample("fennec_change_sequence", &[], seq);
            out.family(
                "fennec_storage_failed",
                "gauge",
                "1 once the disk refused a write: writes stop until the file is reopened.",
            );
            out.sample("fennec_storage_failed", &[], g.failure().is_some() as u8);
            disk_free(&mut out, g.disk_free());
            unlinked(&mut out, g.unlinked());
            drop(g);
            if let Some(repl) = repl {
                repl.metrics(&mut out, seq);
            }
        }
        Source::Tenants(s) => {
            out.family("fennec_tenants", "gauge", "Tenants on disk.");
            out.sample("fennec_tenants", &[], s.tenants);
            out.family("fennec_tenants_open", "gauge", "Tenants open in memory.");
            out.sample("fennec_tenants_open", &[], s.open.len());
            out.family(
                "fennec_tenants_disk_bytes",
                "gauge",
                "Every tenant's file, together.",
            );
            out.sample("fennec_tenants_disk_bytes", &[], s.disk);
            disk_free(&mut out, s.disk_free);
            out.family(
                "fennec_memory_bytes",
                "gauge",
                "The open tenants' data footprint, together. Not RSS.",
            );
            out.sample(
                "fennec_memory_bytes",
                &[],
                s.open.iter().map(|(_, m, _)| m).sum::<usize>(),
            );
            // A tenant's streams, never by tenant: a label a tenant is a
            // series for each of thousands, and its name is the admin
            // API's to tell. The most any one holds is what its quota of
            // streams is measured against.
            out.family(
                "fennec_tenants_streams",
                "gauge",
                "Streams the open tenants hold now -- subscriptions, and waits for changes where a tenant's quota of streams is set -- together. A tenant's own are its quota report's usage.streams (GET /_admin/quotas, the router's /_shard/tenants/<tenant>/quota).",
            );
            out.sample("fennec_tenants_streams", &[], s.streams);
            out.family(
                "fennec_tenants_streams_max",
                "gauge",
                "The most streams any one open tenant holds now, as fennec_tenants_streams counts them: what its quota of streams is measured against.",
            );
            out.sample("fennec_tenants_streams_max", &[], s.streams_most);
            // By quota, never by tenant: a tenant's name is the admin
            // API's to tell (`GET /_admin/quotas`), not a label's.
            out.family(
                "fennec_quota_refused_total",
                "counter",
                "Requests refused for a tenant's quota, by the quota: 507 for bytes and rows, 429 for the rest.",
            );
            for k in crate::quota::KINDS {
                out.sample(
                    "fennec_quota_refused_total",
                    &[("quota", k.name())],
                    crate::quota::refused(k),
                );
            }
            out.family(
                "fennec_copies_refused_total",
                "counter",
                "Copies of a tenant that refused a primary of another lineage -- its name made again -- and deleted themselves.",
            );
            out.sample(
                "fennec_copies_refused_total",
                &[],
                crate::tenants::copies_refused(),
            );
            // The copies a failover may promote, never by tenant: one that
            // is not connected, or behind, is promoted where it stands, and
            // what it was not sent is lost (`replication::Heard`). What the
            // kit's alerts read for a node's copies, as fennec_replica_*
            // for a file's replica.
            out.family(
                "fennec_copies_disconnected",
                "gauge",
                "Copies of tenants here a failover may promote that are not connected to their primary now, or that no follower runs for -- their database failed, or none follows for them: one promoted so loses what it was not sent.",
            );
            out.sample("fennec_copies_disconnected", &[], s.copies.disconnected);
            out.family(
                "fennec_copies_behind",
                "gauge",
                "The most writes on its primary's disk, as its primary last said every 2 s, any copy here a failover may promote has not applied.",
            );
            out.sample("fennec_copies_behind", &[], s.copies.behind);
            out.family(
                "fennec_copies_lag_seconds",
                "gauge",
                "The longest, by its primary's clock, any copy here a failover may promote trails its primary: how old the writes it holds were as it last read its stream -- writes waiting in the sockets between them included, which fennec_copies_behind cannot count -- or, once nothing has come for 3 s, are now.",
            );
            out.sample(
                "fennec_copies_lag_seconds",
                &[],
                s.copies.lag_ms as f64 / 1000.0,
            );
            crate::replication::comparisons_counted(
                &mut out,
                [
                    "fennec_copies_comparisons_total",
                    "fennec_copies_comparisons_skipped_total",
                    "fennec_copies_comparisons_mismatched_total",
                ],
            );
            // The tenants' streams their durable writes waited out, under
            // a file primary's name: one alert reads both. The process's
            // count, never the open tenants' summed (`SENT_WAITS_OUT`).
            out.family(
                "fennec_replication_sent_waits_timed_out_total",
                "counter",
                crate::replication::SENT_WAITS_HELP,
            );
            out.sample(
                "fennec_replication_sent_waits_timed_out_total",
                &[],
                crate::replication::sent_waits_timed_out(),
            );
            unlinked(&mut out, s.unlinked);
            if let Some(n) = s.node_streams {
                out.family(
                    "fennec_node_streams",
                    "gauge",
                    "Streams of every tenant connected now (POST /_replication/tenants): a node's archivers.",
                );
                out.sample("fennec_node_streams", &[], n);
            }
        }
    }
    out.0
}

/// The connections answered 503 on the accepting thread and closed, by
/// why ([`crate::accept::Refusal`]), as `name`: a node's family, and the
/// router's under its own.
pub fn connections_refused(out: &mut Text, name: &str) {
    use crate::accept::{refused, Refusal, REFUSALS};
    out.family(
        name,
        "counter",
        "Connections answered 503 with Retry-After as they were taken, unserved, by reason: ceiling (past --max-connections), no_thread (the process could make no thread for it: at its thread limit -- a cgroup's pids.max, systemd's TasksMax=, ulimit -u).",
    );
    for (r, reason) in [Refusal::Ceiling, Refusal::NoThread]
        .into_iter()
        .zip(REFUSALS)
    {
        out.sample(name, &[("reason", reason)], refused(r));
    }
}

/// The connections to an HTTPS listener that ended before their handshake
/// did, by why ([`crate::conn::Failed`]), as `name`: a node's family, and
/// the router's under its own. Every reason 0 on a plain listener.
pub fn handshakes_failed(out: &mut Text, name: &str) {
    use crate::conn::{handshakes_failed, FAILURES};
    out.family(
        name,
        "counter",
        "Connections to an HTTPS listener (--tls-cert) that ended before their handshake did, by reason: timeout (none within 10 s), closed (the client left first, a TCP probe among them), alert (the client sent one, most often refusing the certificate), protocol (bytes not TLS, or no version, cipher suite or ALPN protocol in common), plain_http (a plain HTTP request, answered 400).",
    );
    for (why, reason) in FAILURES {
        out.sample(name, &[("reason", reason)], handshakes_failed(why));
    }
}

/// The changes to `tls`'s files read again, by outcome
/// ([`crate::conn::Reload`]), as `name`: a node's family, and the router's
/// under its own. Every outcome 0 on a plain listener.
pub fn tls_reloads(out: &mut Text, name: &str, tls: Option<&crate::conn::Tls>) {
    use crate::conn::RELOADS;
    out.family(
        name,
        "counter",
        "Changes to the --tls-cert and --tls-key files read again, looked at once a second at most as connections come, by outcome: loaded (the pair they hold is served to the connections accepted after), failed (a file unread or unparsed, or a key not the certificate's: the pair before is served still, and the files are read again when they next change; counted once a change). Alert on failed.",
    );
    for (why, outcome) in RELOADS {
        let n = tls.map_or(0, |t| t.reloads(why));
        out.sample(name, &[("outcome", outcome)], n);
    }
}

/// The connections ended for their client's slowness, by the bound each
/// ran past ([`crate::conn::Timeout`]), as `name`: a node's family, and
/// the router's under its own -- the process's counts, every shard's.
pub fn client_timeouts(out: &mut Text, name: &str) {
    out.family(
        name,
        "counter",
        "Connections ended because their client was too slow, by the bound it ran past: header (a request not whole within --header-timeout of its first byte and a second more for each KiB that came, answered 408), idle (a request silent part way for --idle-timeout, answered 408), write (an answer or a stream its client took nothing of for --write-timeout, a stream for its own bound). A connection silent between requests is closed uncounted.",
    );
    for (why, reason) in crate::conn::TIMEOUTS {
        let n: u64 = SHARDS.iter().map(|s| load(&s.timeouts[why as usize])).sum();
        out.sample(name, &[("reason", reason)], n);
    }
}

/// The bytes free on the volume the data is on -- the file's, or every
/// tenant's under `--dir` -- as a compact asks them before it writes its
/// new file: a disk that fills stops every write, and a compact that finds
/// less than its live data free is refused. Left out where the system does
/// not say.
fn disk_free(out: &mut Text, free: Option<u64>) {
    let Some(free) = free else {
        return;
    };
    out.family(
        "fennec_disk_free_bytes",
        "gauge",
        "Bytes free on the volume holding the data; a compact needs its live data free beside the file.",
    );
    out.sample("fennec_disk_free_bytes", &[], free);
}

/// How far linking the vectors an open left out of the graph has to go
/// (`link::beside`); 0 once it is done.
fn unlinked(out: &mut Text, n: usize) {
    out.family(
        "fennec_vectors_unlinked",
        "gauge",
        "Vectors the open left out of the graph: near measures each until they are linked.",
    );
    out.sample("fennec_vectors_unlinked", &[], n);
}

/// One counter of `[wrote]`, over every shard. Shards are read
/// one after another while statements go on, so a total can be a statement
/// short of a bucket read a moment later -- as any scrape of a running
/// server can be.
fn sum(w: usize, field: impl Fn(&Series) -> &AtomicU64) -> u64 {
    SHARDS.iter().map(|s| load(field(&s.statements[w]))).sum()
}

fn load(n: &AtomicU64) -> u64 {
    n.load(Ordering::Relaxed)
}

/// Prometheus's text format, written by hand: one `# HELP` and `# TYPE`
/// per family, then its samples.
pub struct Text(String);

impl Default for Text {
    fn default() -> Text {
        Text::new()
    }
}

impl Text {
    pub fn new() -> Text {
        Text(String::with_capacity(8 << 10))
    }

    pub fn finish(self) -> String {
        self.0
    }

    pub fn family(&mut self, name: &str, kind: &str, help: &str) {
        let _ = writeln!(self.0, "# HELP {name} {help}\n# TYPE {name} {kind}");
    }

    pub fn sample(&mut self, name: &str, labels: &[(&str, &str)], value: impl Display) {
        self.0.push_str(name);
        for (i, (k, v)) in labels.iter().enumerate() {
            self.0.push(if i == 0 { '{' } else { ',' });
            self.0.push_str(k);
            self.0.push_str("=\"");
            for c in v.chars() {
                match c {
                    '\\' => self.0.push_str("\\\\"),
                    '"' => self.0.push_str("\\\""),
                    '\n' => self.0.push_str("\\n"),
                    c => self.0.push(c),
                }
            }
            self.0.push('"');
        }
        if !labels.is_empty() {
            self.0.push('}');
        }
        let _ = writeln!(self.0, " {value}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_are_written_as_prometheus_reads_them() {
        let mut t = Text(String::new());
        t.family("x_total", "counter", "What x counts.");
        t.sample("x_total", &[], 3);
        t.sample("x_total", &[("a", "b"), ("c", "d\"e\\f\ng")], 1.5);
        assert_eq!(
            t.0,
            "# HELP x_total What x counts.\n# TYPE x_total counter\n\
             x_total 3\n\
             x_total{a=\"b\",c=\"d\\\"e\\\\f\\ng\"} 1.5\n"
        );
    }

    #[test]
    fn a_bucket_holds_its_upper_bound() {
        // `le` is "less than or equal": a statement of exactly 1 ms is in the
        // 1 ms bucket, one a microsecond over it is not.
        let at = |micros: u64| BUCKETS.iter().position(|&le| micros <= le);
        assert_eq!(at(1_000), Some(3));
        assert_eq!(at(1_001), Some(4));
        assert_eq!(at(10_000_001), None);
    }
}
