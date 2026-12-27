//! # fennec-shard
//!
//! A router in front of several `fennec-server --dir` nodes. Each tenant lives
//! whole on one node, in a file of its own; the router knows which node
//! and forwards `/t/<tenant>/...` there byte for byte.
//!
//! ```text
//! client -- /t/acme/notes --> fennec-shard -- /t/acme/notes --> node n1
//!                                 |                              acme.fennec
//!                                 +--> node n2                   beta.fennec
//! ```
//!
//! **Why tenants and not hash partitioning.** A tenant on one node means
//! every query runs where all of its data is: `near`, `match`, `lookup` and
//! `count` keep their single-database meaning, ids and the change sequence
//! stay the tenant's own, and the router never parses a query. Splitting one
//! collection across nodes would need a merge for every read shape and
//! global BM25 statistics for `match`; that is a different feature, and a
//! tenant that outgrows a node is the case it would be for.
//!
//! **The router does not understand the requests it forwards.** It reads
//! the head and the body whole -- by its `Content-Length`, or a chunked one
//! decoded by fennec-http's reader, which a forward sends on with its
//! length -- picks the node and copies the answer back. An SSE subscription is copied until either side closes, so
//! the stream format lives in one place, the node.
//!
//! What it owns is the directory (tenant -> node) and three operations that
//! change it: place a new tenant, move one, delete one. See [`directory`]
//! and the `/_shard/` endpoints in [`Router::admin`]. With `--auto-failover`
//! it also leases each node the tenants it places there, and fails a node
//! over once its lease has certainly lapsed ([`lease`]).

// No unsafe code but where a module or an item allows it, saying what for.
#![deny(unsafe_code)]

pub mod directory;
pub mod exit;
pub mod fanout;
pub mod lease;
pub mod metrics;
pub mod readers;
pub mod region;
pub mod upstream;

use directory::{Directory, Node, State};
use fennec_core::prelude::*;
use fennec_http::conditional;
use fennec_http::conn::{Conn, Paced};
use fennec_http::crypto::ct_eq;
use fennec_http::http::{self, Method, Request, Response};
use fennec_http::replication::{self, Replication};
use metrics::Route;
use std::collections::{HashMap, HashSet};
use std::io::{BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock, TryLockError};
use std::time::{Duration, Instant};
use upstream::Pool;

pub struct Config {
    pub addr: String,
    /// Token for `/_shard/`. The data requests carry whatever the nodes'
    /// `--http-token` expects; the router passes `Authorization` through.
    pub token: Option<String>,
    pub insecure: bool,
    /// Every connection is a thread, as in the nodes.
    pub max_connections: usize,
    pub max_body: usize,
    /// `--http-max-answer-bytes`: the most bytes of a node's answer the
    /// router reads whole to forward, a node's ceiling of a read's answer
    /// ([`fennec_http::MAX_ANSWER_BYTES`]); past it the answer is copied to
    /// the client as it comes, its head first with the node's length, never
    /// held whole nor refused (`copy_out`). `usize::MAX` for none.
    pub max_answer_bytes: usize,
    pub idle_timeout: Option<Duration>,
    /// `--header-timeout`: a client's request read in time as a node reads
    /// one ([`fennec_http::conn::Paced`]): within it of its first byte and
    /// a second more for every [`fennec_http::conn::MIN_RATE`] bytes that
    /// came. `None`: no bound but the idle timeout's on each read.
    pub header_timeout: Option<Duration>,
    /// `--write-timeout`: the longest one write to a client -- an answer,
    /// a relayed stream -- waits for it to take any of it: the write that
    /// filled the socket's buffers returns what went in, the next, taking
    /// nothing, fails and ends the connection, within twice this.
    /// `None`: for ever.
    pub write_timeout: Option<Duration>,
    /// Connect and read bound when talking to a node.
    pub upstream_timeout: Duration,
    /// Whether a tenant created on a node in no pair gets a replica of its
    /// own on another node (`--replicas`): spread over the nodes rather
    /// than kept whole on an idle standby.
    pub replicas: bool,
    /// The lease each node holds over its tenants (`--auto-failover`): the
    /// router renews it every third of this, and fails a node over once a
    /// tenth past it has gone by unrenewed. `None`: failover is by hand.
    pub auto_failover: Option<Duration>,
    /// fennec studio at `/_studio/` (`--studio`): the same pages a node
    /// serves, on the router's origin, so the tenants they reach through it
    /// are this origin's -- a page a node served would be another origin's
    /// to the router, and its tokens' preflights refused there.
    pub studio: Option<Arc<fennec_http::studio::Studio>>,
    /// `Access-Control-Allow-Origin` (`--http-cors`, `*` or one origin),
    /// read as a node reads its own ([`fennec_http::cors`]). On every answer
    /// the router gives, its own and the ones it forwards, whose node's
    /// CORS headers it replaces; `None` leaves those as the node wrote them
    /// and sends none of its own.
    pub cors: Option<String>,
    /// What a query across tenants (`POST /_shard/query`) may gather, how
    /// long it may take and how many calls it has out at once
    /// (`--fanout-*`).
    pub fanout: fanout::Limits,
    /// The region a tenant created without a `region` or a `node` is placed
    /// in (`--default-region`). `None`: on the node with the fewest bytes
    /// whatever its region, as before regions, and the tenant is in that
    /// node's region.
    pub default_region: Option<String>,
    /// The region whose own directory this router keeps (`--region`): its
    /// nodes and tenants, leased and failed over here with no word from
    /// another region ([`region`]). `None`: the global directory's router.
    pub region: Option<String>,
    /// The global directory's routers (`--global`), the one keeping it
    /// first: where a region's router sends a change the global directory
    /// takes -- a create, a delete, a move across regions.
    pub global: Vec<String>,
    /// The region this router stands in, for the reads its clients mark
    /// (`--near`): such a read of a tenant with a read replica here goes
    /// to it ([`readers`]). A region's router (`region`) is near its
    /// region unless told otherwise; `None` with neither, every read goes
    /// home.
    pub near: Option<String>,
    /// How long a read replica has to answer a marked read, past the wait
    /// its `Fennec-After` asks for (`--replica-timeout`): the connect, every
    /// write of the request and every read of its answer's head. One that
    /// does not is let be for [`readers::RESTING`] -- its node, not
    /// reached, or not answering its `/_health` either within
    /// [`Config::health_wait`] (this where shorter); its tenant's copy
    /// alone where the node answers, the read slower than this -- and the
    /// read goes home: at `upstream_timeout` a hung replica's node held
    /// each marked read a minute. A node that answers its health while
    /// every query on it stalls, its disk stalled under them, costs each
    /// tenant with a copy there one timeout a rest.
    pub replica_timeout: Duration,
    /// How long a read replica that did not answer a marked read is let be
    /// ([`readers::RESTING`] unless set).
    pub replica_rest: Duration,
    /// How long a read replica's node that did not answer a marked read in
    /// time has to answer its `/_health` ([`readers::HEALTH_WAIT`] unless
    /// set, `replica_timeout` where shorter): set longer by a test whose
    /// machine, under load, may not run a thread for that long.
    pub health_wait: Duration,
    /// The longest a call a read replica's upkeep makes may take
    /// ([`readers::CALL`] unless set).
    pub reader_timeout: Duration,
    /// How long a node's word that it asks no data token is taken, by a
    /// router guarding against such a node, before a request it refuses
    /// asks the node again ([`OPEN_ASKED_AGAIN`] unless set): set to
    /// nothing by a test, which then asks at every refusal.
    pub open_asked_again: Duration,
    /// The global entry's token (`--entry-token`, its `ENTRY_TOKEN`): a
    /// request whose `Fennec-Client` header carries the entry's mark for
    /// its address and a time within a minute of this clock is the named
    /// client's, not the connection's -- its refusal's wait and count, a
    /// verified token's clearing, the audit line, the trace and the client
    /// named to a node or a relay ([`fennec_http::audit::entry`]). `None`:
    /// the header is read by no one, and dropped as every router drops it.
    pub entry_token: Option<String>,
    /// HTTPS alone from clients (`--tls-cert`, `--tls-key`), each
    /// handshake on its connection's thread ([`fennec_http::conn`]); `None`,
    /// plain HTTP. To the nodes it speaks what their address says: `https://`
    /// is dialed over TLS (`upstream`, `fennec_http::dial::tls_of`).
    pub tls: Option<Arc<fennec_http::conn::Tls>>,
}

impl Default for Config {
    fn default() -> Config {
        Config {
            addr: "127.0.0.1:8090".into(),
            token: None,
            insecure: false,
            max_connections: 1000,
            max_body: 64 << 20,
            max_answer_bytes: fennec_http::MAX_ANSWER_BYTES,
            idle_timeout: Some(Duration::from_secs(60)),
            header_timeout: Some(fennec_http::conn::HEADER_TIMEOUT),
            write_timeout: Some(fennec_http::conn::WRITE_TIMEOUT),
            upstream_timeout: Duration::from_secs(60),
            replicas: false,
            auto_failover: None,
            studio: None,
            cors: None,
            fanout: fanout::Limits::default(),
            default_region: None,
            region: None,
            global: Vec::new(),
            near: None,
            replica_timeout: Duration::from_secs(2),
            replica_rest: readers::RESTING,
            health_wait: readers::HEALTH_WAIT,
            reader_timeout: readers::CALL,
            open_asked_again: OPEN_ASKED_AGAIN,
            entry_token: None,
            tls: None,
        }
    }
}

pub struct Router {
    /// The router itself, for the work it hands to threads of their own
    /// from wherever it is asked for: a lease grant, a failover, a repair.
    me: std::sync::Weak<Router>,
    /// A repair wanted, and whether its thread runs ([`Router::repair_soon`]).
    repairs: Mutex<(bool, bool)>,
    /// The repairs run again for the replicas a repair or a placement left
    /// undone, and what the thread waiting for the next is told by
    /// ([`Router::try_again`]): shared with that thread, which holds the
    /// router weakly.
    again: Arc<(Mutex<Retries>, std::sync::Condvar)>,
    dir: RwLock<Directory>,
    /// The directory's own replication: the feed a standby reads, and the
    /// follower a standby runs. `None` without --replication-token.
    repl: Option<Arc<Replication>>,
    pool: Pool,
    cfg: Config,
    /// Tenants with a create, move or delete in progress: a second
    /// operation on the same tenant is refused rather than interleaved. Each
    /// with what holds it ([`By`]).
    busy: Mutex<HashMap<String, By>>,
    /// Told as a tenant's operation lets it go: what a failover on a lease
    /// waits on for a tenant it had to leave ([`Router::fail_over_held`]),
    /// and what an operation asked for does while a look holds its tenant.
    freed: std::sync::Condvar,
    /// The operations waiting for a look to let their tenant go
    /// ([`Router::claims_waiting`]).
    claim_waiting: AtomicUsize,
    /// The connections served now, each a slot
    /// (`fennec_http::accept::Slot`).
    live: Arc<AtomicUsize>,
    /// The connections' threads a test has fail ([`Router::fail_spawns`]).
    fail_spawns: fennec_http::accept::FailSpawns,
    /// Each node's lease, under automatic failover, and the pool its grants
    /// go through: bounded by a third of the lease rather than by
    /// `upstream_timeout`, so a node that does not answer cannot hold up
    /// the others' renewals until theirs lapse too.
    leases: Option<(lease::Leases, Pool)>,
    /// Each node's marks for what is forwarded to it, of either class of
    /// listener (`fennec_http::audit::router_marks`), and whether it asks
    /// no data token, by its address ([`Marked`]): HMACs worked out once,
    /// not a request.
    marks: Mutex<std::collections::HashMap<String, Arc<Marked>>>,
    /// The classes of the listeners this router serves on
    /// ([`LISTENS_LOOPBACK`], [`LISTENS_PAST`]): one on loopback alone
    /// marks what it forwards so ([`Router::loopback_only`]).
    listens: std::sync::atomic::AtomicU8,
    /// A region's router's copy of the global directory, which says where
    /// every other tenant lives: followed from the global router. `None` on
    /// a router of the global directory, whose own it is.
    global: Option<RwLock<Directory>>,
    /// The mark a router names a relayed request's client with, and
    /// believes on what it is relayed: an HMAC of the routers' `--token`,
    /// which they share. `None` without one: the relaying router is then
    /// the client.
    relay_mark: Option<Arc<str>>,
    /// The key the global entry's marks are checked with
    /// ([`Config::entry_token`]), its padded blocks hashed once.
    entry: Option<fennec_http::audit::EntryKey>,
    /// For each region, the router of its list that answered last: asked
    /// first, so a router gone costs its region one failed connect, not one
    /// a request.
    answered: Mutex<std::collections::HashMap<String, usize>>,
    /// The read replicas this router last failed to point at their
    /// tenant's primary (`<tenant>/<node>`): said once in the log, not at
    /// every round of [`readers`], and again once one succeeds.
    unfollowed: Mutex<HashSet<String>>,
    /// The read replicas whose change is under way (`<tenant>/<region>`):
    /// placed, taken off, pointed at a new primary. One change of each at
    /// a time, so that a look over them never puts back one taken off
    /// meanwhile; held across the calls to its node, so no tenant's claim
    /// and no lock a move or a failover takes -- a node a region away, or
    /// cut off, held those up for as long as it did not answer.
    reader_busy: Mutex<HashSet<String>>,
    /// The read replicas a marked read, or the check of their nodes
    /// ([`readers::CHECK_EVERY`]), found gone from their node
    /// (`<tenant>/<node>`): made there again at the next look.
    reader_lost: Mutex<HashSet<String>>,
    /// The quota each read replica (`<tenant>/<node>`) was last sent, `None`
    /// for the node's own: a look wants it sent again only once its
    /// tenant's changes ([`readers`]).
    reader_quotas: Mutex<readers::QuotaNotes>,
    /// The read replicas' nodes a look's worker is under way on
    /// ([`Router::follow_round`]): one a node at a time.
    lookers: Mutex<HashSet<String>>,
    /// The tenants this directory places whose lineage is to be had from
    /// their node ([`Router::backfill_lineages`]).
    lineage_wanted: Mutex<HashSet<String>>,
    /// The nodes' answers [`Router::backfill_lineages`] has taken.
    lineage_answers: std::sync::atomic::AtomicU64,
    /// How many times in a row each read replica's lost copy was made
    /// again ([`Router::may_remake`]), by `<tenant>/<node>`.
    reader_remade: Mutex<std::collections::HashMap<String, u32>>,
    /// The quotas the read replicas are to be sent, and the nodes a sender
    /// is under way to ([`readers::QuotaQueue`]).
    reader_quota_queue: Mutex<readers::QuotaQueue>,
    /// Set, and its condvar told, when a quota is wanted: the senders start
    /// now rather than at the next [`readers::CHECK_EVERY`].
    quotas_soon: (Mutex<bool>, std::sync::Condvar),
    /// The read replicas' nodes that were not reached, and tenants' copies
    /// that did not answer a marked read in time (`<tenant>/<node>`), and
    /// until when their reads go home ([`readers::RESTING`]): one that
    /// hangs would have every read wait its [`Config::replica_timeout`]
    /// first. One that answers, a 503 that it has not caught up among
    /// them, costs a read a hop alone.
    resting: Arc<Mutex<std::collections::HashMap<String, Instant>>>,
    /// Tenants' copies that answered a marked read 504, behind the position
    /// it was sent after at the end of its wait (`<tenant>/<node>`): until
    /// when, and the longest wait they could not meet
    /// ([`Router::rest_behind`]).
    behind: Mutex<std::collections::HashMap<String, (Instant, Duration)>>,
    /// The read replicas' nodes being asked their `/_health` now, one
    /// question a node at a time ([`Router::rest_unanswered`]): shared with
    /// the thread asking it, as `resting` is.
    probing: Arc<Mutex<HashSet<String>>>,
    /// What the read replicas' calls to their nodes go through: bounded by
    /// [`readers::CALL`], not `upstream_timeout`, so a node that does not
    /// answer holds a look over them up that long at most.
    reader_pool: Pool,
    /// Set, and its condvar told, when a failover or a move changed a
    /// primary: the next look over the read replicas comes now rather than
    /// at its time, and the failover waits on no replica's node.
    follow_soon: (Mutex<bool>, std::sync::Condvar),
    /// The grants under way to nodes that refused a request a failover's
    /// cut sent there before their grant named its tenant, and what tells
    /// the requests waiting on each it is done ([`Router::grant_cut_onto`]).
    #[allow(clippy::type_complexity)]
    cut_grants: Mutex<std::collections::HashMap<String, Arc<(Mutex<bool>, std::sync::Condvar)>>>,
    /// The requests waiting on one of [`Router::cut_grants`]: how a test
    /// knows a request has joined a grant under way.
    cut_waiting: AtomicUsize,
    /// Told as a write lands in a directory this router follows: its own,
    /// as a standby, or its copy of the global one ([`Arrived`]).
    arrived: Arc<Arrived>,
    /// The requests a following router's cut sent to a copy that refused
    /// them, waiting to ask it again ([`Router::copy_pause`]).
    copy_waiting: AtomicUsize,
    /// The tenants the global directory homes in a region whose router did
    /// not place them at the last look (`fennec_router_tenants_unhomed`,
    /// [`Router::look_at_homes`]).
    unhomed: AtomicUsize,
    /// The moves left in their middle an operator is to judge, each by its
    /// tenant and its own id, as the last look at each found
    /// ([`Router::undo_moves`]).
    judged: Mutex<HashMap<String, u64>>,
    /// The moves another router may have ended whose source a look found
    /// frozen, each as [`Self::judged`] keeps its own: found taking writes
    /// after that, it is frozen again ([`Router::hold_source`]).
    stood: Mutex<HashMap<String, u64>>,
    /// Held as a look holds a move's source frozen ([`Router::hold_source`])
    /// and as an undo thaws one and drops its mark ([`Router::undo_move`]):
    /// one after the other, so no freeze lands after the thaw that ended its
    /// move, which a node of 0.2.0, taking no move's name, kept for good.
    holding: Mutex<()>,
    /// Until when the looks at the moves left come each [`LOOK_SOON`], and
    /// what tells the thread making them of a move that failed since
    /// ([`Router::next_look`]).
    looks: (Mutex<Instant>, std::sync::Condvar),
    /// The step of a move a test has this router stop at, and whether it
    /// stopped there: as a router killed there, nothing after it done and
    /// nothing undone, its leasing and repairs ended ([`Router::stop_moves_at`]).
    stop: (Mutex<Option<&'static str>>, std::sync::atomic::AtomicBool),
}

/// What a node said of a grant it answered 200 (`fennec_http::admin`'s
/// `lease`: `took`, `ran`, then the lease as `GET /_admin/lease` describes
/// it), read as the object it is. Searched for as bytes, `"ran":true` --
/// ten of them -- was looked for in windows of eleven and never found: no
/// node ran a lease of this router's as far as it knew, each counted by
/// the longest lease recorded until the record came down, and a router
/// restarted at 3 s over a record of 10 s failed a node it had cut off
/// over 11 s after it led, not 3.3 s after the node's last answer
/// (`late_grants.rs`'
/// `a_node_that_ran_the_router_s_lease_is_counted_by_it_not_the_record`).
/// A node from before names none of `took`, `ran`, `term` and `grant`, and
/// took it; so does an answer that is no object.
#[derive(Debug, PartialEq)]
struct Granted {
    /// It names a term: a node from before terms does not.
    termed: bool,
    /// It names the newest grant it answered: a node from before numbered
    /// grants does not.
    numbered: bool,
    /// It took the grant: `"took": false`, it kept the lease and the list
    /// it held.
    took: bool,
    /// It ran its lease from this router's answer (`"ran": true`).
    ran: bool,
    /// The milliseconds its lease has left: `None` where it holds none.
    left_ms: Option<u64>,
}

impl Granted {
    fn of(answer: &[u8]) -> Granted {
        let fields = fields_of(answer);
        let mut said = Granted {
            termed: false,
            numbered: false,
            took: true,
            ran: false,
            left_ms: None,
        };
        for (k, v) in fields {
            match (k.as_str(), v) {
                ("term", _) => said.termed = true,
                ("grant", _) => said.numbered = true,
                ("took", Value::Bool(took)) => said.took = took,
                ("ran", Value::Bool(ran)) => said.ran = ran,
                ("left_ms", Value::Int(left)) => said.left_ms = u64::try_from(left).ok(),
                _ => {}
            }
        }
        said
    }
}

/// Ends a round's grant to a node however the grant ends, a panic in it
/// too: left marked as under way, the node would never be granted by a
/// round again ([`lease::Leases::begin_grant`]). Whether the node took it,
/// once it is known, is counted ([`lease::Leases::rounds`]).
struct Granting<'a> {
    router: &'a Router,
    node: &'a str,
    taken: bool,
}

impl Drop for Granting<'_> {
    fn drop(&mut self) {
        if let Some((leases, _)) = &self.router.leases {
            leases.end_grant(self.node, self.taken);
        }
    }
}

/// Takes the repair thread's mark off where a repair panicked -- left on,
/// no repair would run again ([`Router::repair_soon`]) -- and starts another
/// thread where a repair was wanted meanwhile, which the dying thread would
/// have run. A thread that ends as it should takes the mark off itself,
/// under the lock that found nothing wanted.
struct Repairing<'a>(&'a Router);

impl Drop for Repairing<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let again = {
                let mut wanted = self.0.repairs.lock().unwrap_or_else(|e| e.into_inner());
                wanted.1 = false;
                wanted.0
            };
            if again {
                self.0.repair_soon();
            }
        }
    }
}

/// How long the first repair run again waits ([`Router::try_again`]) --
/// for a tenant whose primary did not answer, a replica whose attach
/// failed, a tenant another operation held -- doubled for each more up to
/// [`REPAIR_AGAIN_MOST`], [`REPAIR_AGAIN_TRIES`] of them in a row: about
/// four minutes in all. A repair is otherwise run only when a node failed
/// over answers again or an operator asks (`POST /_shard/replicas`), so a
/// primary that missed the one look, or a node that took a follow past the
/// router's timeout, left its tenant with no replica for good.
const REPAIR_AGAIN_FIRST: Duration = Duration::from_secs(2);
const REPAIR_AGAIN_MOST: Duration = Duration::from_secs(60);
const REPAIR_AGAIN_TRIES: u32 = 8;

/// The repairs run again in a row for the replicas they left undone, and
/// when the next is due. Only replicas are tried again: a file the router
/// left on a node is noted, and taken back by its node at a repair's look
/// where it still carries the identity noted ([`Router::left_on`]), so
/// nothing waits on one.
#[derive(Debug, Default)]
struct Retries {
    tries: u32,
    due: Option<Instant>,
    /// Whether a thread waits for the next due ([`Router::try_again`]).
    waiting: bool,
}

impl Retries {
    /// A fresh failure at `now` -- an attach of a create or a move that
    /// failed: a repair `REPAIR_AGAIN_FIRST` later, however many ran before
    /// -- it is another try's to make, not the end of a run of them, which
    /// would have it wait out the minute the last of those waited.
    fn fresh(&mut self, now: Instant) {
        self.tries = 1;
        let due = now + REPAIR_AGAIN_FIRST;
        self.due = Some(self.due.map_or(due, |d| d.min(due)));
    }

    /// A repair's outcome at `now`: where it left a replica undone, another
    /// try, each wait twice the last up to `REPAIR_AGAIN_MOST`,
    /// `REPAIR_AGAIN_TRIES` in a row, then given up on (`true`). One that
    /// left nothing undone ends the count, unless a fresh failure came while
    /// it ran, whose try is still due.
    fn after(&mut self, undone: bool, now: Instant) -> bool {
        if !undone {
            if self.due.is_none() {
                self.tries = 0;
            }
            return false;
        }
        if self.tries >= REPAIR_AGAIN_TRIES {
            self.tries = 0;
            return true;
        }
        let wait = (REPAIR_AGAIN_FIRST * 2u32.pow(self.tries)).min(REPAIR_AGAIN_MOST);
        self.tries += 1;
        let due = now + wait;
        self.due = Some(self.due.map_or(due, |d| d.min(due)));
        false
    }
}

/// What a move left for an operator to judge is refused with
/// ([`Router::never_flipped`], [`Router::thaw_source`]): its nodes answered,
/// and nothing another look would find is to be waited for.
const JUDGED: u16 = 409;

/// How long a node is waited for as a move left in its middle is looked at
/// ([`Router::undo_moves`]), before anything of the tenant is held.
const LEFT_ANSWERS: Duration = Duration::from_secs(2);

/// How long apart the looks at the moves left are, for how long after a move
/// failed whose source did not hear its thaw, or the router started
/// ([`Router::next_look`]).
const LOOK_SOON: Duration = Duration::from_secs(1);
const LOOK_SOON_FOR: Duration = Duration::from_secs(60);

/// How long an operation waits for a look at its tenant's move to let the
/// tenant go ([`Router::claim`]): a thaw's call as a rule, and as long as the
/// pool waits where the source's node hangs in it.
const LOOK_HELD: Duration = Duration::from_secs(5);

/// How long a failover on a lease waits for the tenants another operation
/// held through it ([`Router::fail_over_held`]): an operation is bounded by
/// its calls' timeouts, a move of a large tenant among them, and one that
/// never lets go -- a bug -- would keep a thread waking for good.
const HELD_WAIT: Duration = Duration::from_secs(3600);

/// A tenant a failover left because another operation held it, and the
/// copy it would have been promoted on as the failover ran -- its node's
/// standby, or its own replica (`own_replica`); `None` where it had none.
/// Pinned then, and promoted on that copy alone ([`Router::fail_over_held`]):
/// read again once the operation let the tenant go, the replica was the one
/// a repair holding the tenant had just attached, following the node gone,
/// and the tenant was promoted onto a copy that never took a byte -- its
/// rows wiped from its old node once that came back and followed it.
struct HeldTenant {
    tenant: String,
    to: Option<String>,
    own_replica: bool,
}

/// What a node did with a file the router named for it to take back
/// ([`Router::reclaim`]).
enum Reclaimed {
    /// It is not there now: taken, or gone before.
    Gone,
    /// Kept, the node judging: it holds another file there, or one it
    /// cannot vouch for -- what it said.
    Other(String),
    /// Not judged: the node refused, did not answer, or is from before
    /// identities -- or nothing names the file by one.
    Kept(String),
    /// Not judged yet: the node said to come back after the wait it named
    /// (503) -- an install of the name under way there, which may put the
    /// file noted there yet ([`ComeBack`]) -- and what it said.
    Later(Duration, String),
    /// No file is noted as left there ([`Router::reclaim_noted`]).
    Unnoted,
}

/// The fields at the top of a node's JSON answer, read once: none where it
/// is not an object. The one reader of what a router takes from a node's
/// answer -- its `"instance"`, `"lineage"` and the rest ([`text_at`]).
pub(crate) fn fields_of(body: &[u8]) -> Vec<(String, Value)> {
    fennec_core::json::parse_object(&String::from_utf8_lossy(body)).unwrap_or_default()
}

/// The text at `key` among an answer's fields ([`fields_of`]).
pub(crate) fn text_at<'a>(fields: &'a [(String, Value)], key: &str) -> Option<&'a str> {
    fields.iter().find_map(|(k, v)| match v {
        Value::Text(t) if k == key => Some(t.as_str()),
        _ => None,
    })
}

/// The identity an answer gives the file its call made or changed
/// (`"instance"`), as the identities a file left is noted under: none from
/// a node before identities.
fn instances_at(fields: &[(String, Value)]) -> Vec<u64> {
    text_at(fields, "instance")
        .and_then(fennec_http::instance::parse)
        .into_iter()
        .collect()
}

/// The longest a router waits between two asks of a node that answered
/// one of its operations with a 503 naming its wait ([`ComeBack`]).
const COME_BACK_MOST: Duration = Duration::from_secs(8);

/// A node's 503s naming their wait, met by one operation of the router on
/// one node -- a move's install, the reclaim clearing a move's or an
/// attach's target: an install of the tenant's name under way there
/// (`Tenants::claim`), the node going down. Nothing it was asked ran, so it
/// is asked again after the wait it named, never sooner, each wait after
/// twice the one before, to [`COME_BACK_MOST`], while the first ask's
/// `--upstream-timeout` lasts; then the last answer stands. The node's
/// install refusal was a 409, a file there, until the image review's
/// second round: a move whose own install had gone unanswered had the
/// target's reclaim judge a place no file was in yet, forgot its note of
/// that install, and failed, and the file the install then put there was
/// no router's to take back.
struct ComeBack {
    until: Option<Instant>,
    next: Duration,
}

impl ComeBack {
    fn new() -> ComeBack {
        ComeBack {
            until: None,
            next: Duration::ZERO,
        }
    }

    /// The wait before the next ask, where a node named `named` at `now`:
    /// none once it would end past `within` from the first.
    fn after(&mut self, named: Duration, now: Instant, within: Duration) -> Option<Duration> {
        let until = *self.until.get_or_insert(now + within);
        let wait = named.max(self.next).min(COME_BACK_MOST);
        if now + wait > until {
            return None;
        }
        self.next = (wait * 2).min(COME_BACK_MOST);
        Some(wait)
    }
}

/// The wait a node's answer names where it is a 503 saying when to come
/// back (`retry_after`, as `Response::retry_after` writes it), a second at
/// the least: none otherwise.
fn named_wait(answer: &std::io::Result<(u16, Vec<u8>)>) -> Option<Duration> {
    let Ok((503, body)) = answer else {
        return None;
    };
    fields_of(body).into_iter().find_map(|(k, v)| match v {
        Value::Int(secs) if k == "retry_after" => {
            Some(Duration::from_secs(secs.clamp(1, 60) as u64))
        }
        _ => None,
    })
}

/// Why [`Router::place_replica`] gave a tenant no replica.
enum Unplaced {
    /// No node of the primary's region is free to keep one: another try
    /// finds none either, until a node is added.
    Nowhere(String),
    /// The node picked did not take it -- it refused, did not answer, or
    /// answered past the timeout, the follow perhaps landing after -- or no
    /// node free to keep it answered the repair's look: another try may
    /// ([`Router::try_again`]).
    Failed(String),
}

/// How many times a request a failover cut is sent on before it is
/// answered 503 ([`Router::after_cut`]): its tenant failed over again each
/// time, faster than it could be answered.
const CUT_TRIES: usize = 3;

/// How many grants a request a failover cut asks for where the copy it was
/// sent to refuses it, unrun, before its grant names the tenant
/// ([`Router::grant_cut_onto`]): the grant it joins may have read the
/// directory before its tenant was placed there, begun for another
/// tenant's request a promotion earlier, and the one it asks for after
/// that one ended began after it, so it reads the tenant there. Asked
/// once, such a request was answered the copy's 503.
const CUT_ASKS: u8 = 2;

/// The first wait of a request a following router's cut sent to the copy
/// promoted where the copy refused it, unrun, 503, before the leading
/// router's grant named the tenant there ([`Router::copy_pause`]): the
/// grant goes out as the failover ends, so most such requests are answered
/// at the first ask after it. Each wait after is twice the one before, up
/// to a third of the lease, the leading router's rounds' apart: a grant
/// that came no sooner comes with the next round.
const COPY_ASK_FIRST: Duration = Duration::from_millis(5);

/// A following router's asks of a copy that refused a request it sent there
/// ([`Router::copy_pause`]): until when, the next wait, and the longest.
struct CopyAsks {
    until: Instant,
    next: Duration,
    most: Duration,
}

impl CopyAsks {
    /// The asks from a first refusal at `now`: for two thirds of `lease`
    /// or `upstream` (`--upstream-timeout`), whichever is sooner, the
    /// waits doubling from [`COPY_ASK_FIRST`] to a third of the lease.
    fn from(now: Instant, lease: Duration, upstream: Duration) -> CopyAsks {
        CopyAsks {
            until: now + (lease * 2 / 3).min(upstream),
            next: COPY_ASK_FIRST,
            most: (lease / 3).max(COPY_ASK_FIRST),
        }
    }

    /// The wait before the next ask at `now`, cut to what is left of the
    /// asks: `None` once they are over.
    fn wait_at(&mut self, now: Instant) -> Option<Duration> {
        let left = self.until.saturating_duration_since(now);
        if left.is_zero() {
            return None;
        }
        let wait = self.next.min(left);
        self.next = (self.next * 2).min(self.most);
        Some(wait)
    }
}

/// One more of a count while it is held: a test's way to know a request is
/// where it counts ([`Router::copy_asks_waiting`]).
struct Counted<'a>(&'a AtomicUsize);

impl<'a> Counted<'a> {
    fn up(n: &'a AtomicUsize) -> Counted<'a> {
        n.fetch_add(1, Ordering::SeqCst);
        Counted(n)
    }
}

impl Drop for Counted<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// What wakes the thread that brings a followed directory's maps up to
/// what has arrived ([`Router::catch_up_directories`]): told by every
/// write the follower applies to the directory's database -- the leading
/// router's -- and by an image adopted, under that database's lock, so it
/// takes nothing but its own. Left to the next request, a standby that was
/// asked nothing more kept what it had out to a node failed over waiting
/// for its timeout.
#[derive(Default)]
struct Arrived {
    due: Mutex<bool>,
    wake: std::sync::Condvar,
}

impl Watcher for Arrived {
    fn notify(&self, _seq: u64) {
        *self.due.lock().unwrap_or_else(|e| e.into_inner()) = true;
        self.wake.notify_one();
    }
}

impl Arrived {
    /// Told by `db`'s writes from now on.
    fn watch(self: &Arc<Self>, db: &Arc<RwLock<Database>>) {
        db.write()
            .unwrap_or_else(|e| e.into_inner())
            .set_watcher(Arc::clone(self) as Arc<dyn Watcher>);
    }

    /// Waits until a write has landed since the last wait.
    fn wait(&self) {
        let due = self.due.lock().unwrap_or_else(|e| e.into_inner());
        let mut due = self
            .wake
            .wait_while(due, |d| !*d)
            .unwrap_or_else(|e| e.into_inner());
        *due = false;
    }
}

/// Where a forward goes ([`Router::toward`]): the node's name -- or what
/// stands for a region's routers -- its address, the mark its node believes
/// the router's word by, the region's routers where it is relayed, and the
/// tenant's home region where the request asked for it.
struct Toward {
    node: String,
    addr: String,
    mark: Option<Arc<str>>,
    /// The node's marks and what it said of its token, where the request
    /// goes to a node: asked before it goes ([`Router::open_node`]).
    marked: Option<Arc<Marked>>,
    routers: Option<(String, Vec<String>)>,
    home: Option<String>,
    /// The target sent in place of the request's own: a stand-in's, its
    /// tenant named past [`fennec_http::tenants::STAND_IN`]
    /// ([`Router::stand_in`]).
    target: Option<String>,
}

/// [`Router::listens`]: a listener bound on a loopback address.
const LISTENS_LOOPBACK: u8 = 1;
/// [`Router::listens`]: a listener bound on an address past loopback.
const LISTENS_PAST: u8 = 2;

/// [`Marked::open`]: not asked yet.
const OPEN_UNKNOWN: u64 = 0;
/// [`Marked::open`]'s low two bits, what the node said: it asks a data
/// token.
const WORD_TOKEN: u64 = 0;
/// It asks none.
const WORD_OPEN: u64 = 1;
/// It said nothing: asked, it did not answer, or refused the admin token
/// recorded for it.
const WORD_NONE: u64 = 2;
/// [`Router::ask_now`]'s answer, never kept: not asked yet, and another
/// request's ask is out.
const WORD_ASKING: u64 = 3;

/// The router process's seconds, from one: what a node's word on its data
/// token is timed by ([`Marked::open`]).
fn open_clock() -> u64 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs() + 1
}
/// How long a node's word that it asks no token is taken before it is
/// asked again, as a refusal comes: one given a token since is forwarded
/// to within this, the router started again or not.
const OPEN_ASKED_AGAIN: Duration = Duration::from_secs(10);
/// How long, in seconds, a node that said nothing of its token is let be
/// before a request asks it again: what a request meanwhile is told to
/// wait (`Retry-After`), and the most a node that does not answer is asked
/// a second.
const SILENT_ASKED_AGAIN: u64 = 1;

/// A node as the router marks what it forwards to it: the marks made from
/// its admin token, of either class of the router's listener, and what the
/// node said last of its data token ([`Router::open_node`]).
pub(crate) struct Marked {
    /// The admin token the marks were made from: a node given another is
    /// marked again. Wiped as it is let go.
    token: fennec_http::crypto::Secret,
    past: Arc<str>,
    local: Arc<str>,
    /// [`OPEN_UNKNOWN`], or the second of [`open_clock`] the node was asked
    /// at, shifted left two, and in the low two bits what it said: a
    /// [`WORD_TOKEN`], [`WORD_OPEN`] or [`WORD_NONE`].
    open: std::sync::atomic::AtomicU64,
    /// Claimed by whoever asks the node: one ask a node at a time, a
    /// request meeting it answered as the node's word stands, never
    /// waiting for the ask ([`Router::ask_now`]).
    asking: std::sync::atomic::AtomicBool,
    /// Whether a thread asks it beside a read ([`Router::open_copy`]).
    beside: std::sync::atomic::AtomicBool,
}

impl Marked {
    fn new(token: &str) -> Marked {
        let marks = fennec_http::audit::router_marks(token);
        Marked {
            token: token.into(),
            past: marks.past.into(),
            local: marks.local.into(),
            open: std::sync::atomic::AtomicU64::new(OPEN_UNKNOWN),
            asking: std::sync::atomic::AtomicBool::new(false),
            beside: std::sync::atomic::AtomicBool::new(false),
        }
    }
}

/// An operation failure, shaped as an HTTP status and message.
struct Fail(u16, String);

type Outcome<T> = std::result::Result<T, Fail>;

impl Router {
    pub fn new(dir: Directory, cfg: Config) -> Arc<Router> {
        Router::over(dir, cfg, None)
    }

    /// A router whose directory is replicated: a standby follows it and
    /// forwards from the same placements, and takes over when promoted.
    pub fn replicated(dir: Directory, cfg: Config, repl: Arc<Replication>) -> Arc<Router> {
        Router::over(dir, cfg, Some(repl))
    }

    fn over(dir: Directory, cfg: Config, repl: Option<Arc<Replication>>) -> Arc<Router> {
        Router::assemble(dir, cfg, repl, None)
    }

    /// The router over `dir`, and over `global` where it keeps a region's
    /// own directory ([`region`]).
    fn assemble(
        dir: Directory,
        cfg: Config,
        repl: Option<Arc<Replication>>,
        global: Option<RwLock<Directory>>,
    ) -> Arc<Router> {
        // An empty token is none: `/_shard/` read a request with no
        // `Authorization` as the empty token, and the relay's mark made of
        // it was anyone's to make. As none, the router asks for none on
        // loopback and refuses an address past it.
        let mut cfg = cfg;
        cfg.token = cfg.token.filter(|t| !t.is_empty());
        cfg.entry_token = cfg.entry_token.filter(|t| !t.is_empty());
        // The directories this router follows -- its own, as a standby,
        // and its copy of the global one -- tell it as their writes land.
        // A router leading its own from the start never follows it after
        // (a promotion goes the other way), so it is told nothing, and
        // keeps no thread waiting to be ([`Self::serve_on`]).
        let arrived = Arc::new(Arrived::default());
        if dir.following() {
            arrived.watch(dir.db());
        }
        if let Some(g) = &global {
            arrived.watch(read(g).db());
        }
        Arc::new_cyclic(|me| Router {
            me: me.clone(),
            repairs: Mutex::new((false, false)),
            again: Arc::default(),
            dir: RwLock::new(dir),
            repl,
            pool: Pool::new(cfg.upstream_timeout),
            busy: Mutex::new(HashMap::new()),
            freed: std::sync::Condvar::new(),
            claim_waiting: AtomicUsize::new(0),
            marks: Mutex::new(Default::default()),
            listens: std::sync::atomic::AtomicU8::new(0),
            live: Arc::default(),
            fail_spawns: Default::default(),
            leases: cfg
                .auto_failover
                .map(|term| (lease::Leases::new(term), Pool::new(term / 3))),
            global,
            relay_mark: cfg
                .token
                .as_deref()
                .map(|t| fennec_http::audit::router_mark(t).into()),
            entry: cfg
                .entry_token
                .as_deref()
                .map(fennec_http::audit::EntryKey::new),
            answered: Mutex::new(Default::default()),
            unfollowed: Mutex::new(HashSet::new()),
            reader_busy: Mutex::new(HashSet::new()),
            reader_lost: Mutex::new(HashSet::new()),
            reader_quotas: Mutex::new(Default::default()),
            lookers: Mutex::new(HashSet::new()),
            lineage_wanted: Mutex::new(HashSet::new()),
            lineage_answers: std::sync::atomic::AtomicU64::new(0),
            reader_remade: Mutex::new(std::collections::HashMap::new()),
            reader_quota_queue: Mutex::new(Default::default()),
            quotas_soon: (Mutex::new(false), std::sync::Condvar::new()),
            resting: Arc::new(Mutex::new(Default::default())),
            behind: Mutex::new(Default::default()),
            probing: Arc::new(Mutex::new(HashSet::new())),
            reader_pool: Pool::new(cfg.reader_timeout),
            follow_soon: (Mutex::new(false), std::sync::Condvar::new()),
            cut_grants: Mutex::new(Default::default()),
            cut_waiting: AtomicUsize::new(0),
            arrived,
            copy_waiting: AtomicUsize::new(0),
            unhomed: AtomicUsize::new(0),
            judged: Mutex::new(HashMap::new()),
            stood: Mutex::new(HashMap::new()),
            looks: (
                Mutex::new(Instant::now() + LOOK_SOON_FOR),
                std::sync::Condvar::new(),
            ),
            holding: Mutex::new(()),
            stop: Default::default(),
            cfg,
        })
    }

    /// Opens the listener. As with the nodes, a non-loopback address needs
    /// a token: `/_shard/` can move and delete every tenant.
    pub fn bind(&self) -> std::io::Result<TcpListener> {
        self.bind_on(&fennec_http::Listen::look_up(&self.cfg.addr))
    }

    /// [`Router::bind`] on `listen`, its name looked up once: judged of the
    /// addresses it is bound on, never of a second lookup's. The binary
    /// looks `--listen` up as it starts, its tokens' lengths judged by the
    /// same lookup (`fennec_http::short_token`).
    pub fn bind_on(&self, listen: &fennec_http::Listen) -> std::io::Result<TcpListener> {
        if listen.binds_past_loopback() && self.cfg.token.is_none() && !self.cfg.insecure {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!(
                    "{} is not a loopback address and there is no --token: \
                     /_shard/ would let anyone move and delete tenants",
                    listen.given()
                ),
            ));
        }
        listen.bind()
    }

    pub fn serve_on(self: &Arc<Router>, listener: TcpListener) -> std::io::Result<()> {
        fennec_http::metrics::started();
        // The class of what this router listens on, judged of the address
        // the listener is bound on: `0.0.0.0` and `[::]` are past loopback.
        let class = match listener.local_addr()?.ip().is_loopback() {
            true => LISTENS_LOOPBACK,
            false => LISTENS_PAST,
        };
        self.listens.fetch_or(class, Ordering::Relaxed);
        // The read replicas this router keeps follow their tenants'
        // primaries wherever those go ([`readers`]).
        self.start_following()?;
        // A followed directory's maps kept up as its writes land, and what
        // a failover they show had this router wait on ended
        // ([`Self::catch_up_directories`]): from what arrived before it was
        // told of any, first. Only where it follows one: a router leading
        // its own and keeping no copy of the global one has none to keep up.
        if self.read_dir().following() || self.global.is_some() {
            let router = Arc::clone(self);
            std::thread::Builder::new()
                .name("fennec-directory".into())
                .spawn(move || loop {
                    router.catch_up_directories();
                    router.arrived.wait();
                })?;
        }
        // The directory read once, under one guard let go of before the
        // line is written. Read twice in the line's arguments, both guards
        // lived to its end: a writer queued between the two -- the leasing
        // thread's first grant recording its lease, which starts beside
        // this -- held the second read behind it and itself behind the
        // first, for good, and the router neither served nor leased (a
        // merge queue's CI run after #343 hung on it for its hour).
        let (nodes, tenants, own) = {
            let dir = self.read_dir();
            (dir.nodes().len(), dir.tenants(), dir.own_moves())
        };
        fennec_http::log!(
            "fennec-shard {} listening on: {}://{}  [{nodes} node(s), {} tenant(s)]",
            fennec_core::VERSION,
            fennec_http::conn::scheme(self.cfg.tls.as_deref()),
            listener.local_addr()?,
            tenants.len(),
        );
        // A move inside this directory left in its middle is undone by a
        // thread begun above ([`Self::undo_moves`]).
        for (t, p) in tenants {
            if p.state != State::Moving {
                continue;
            }
            match own.iter().any(|m| m.tenant == t) {
                true => fennec_http::log!(
                    "tenant `{t}` was being moved when the router stopped; it is served \
                     from `{}`, and its move undone once its nodes answer",
                    p.node
                ),
                false => fennec_http::log!(
                    "tenant `{t}` was being moved when the router stopped; it is served \
                     from `{}`, and moving it again clears the state",
                    p.node
                ),
            }
        }
        // A move across regions a router before this one stopped at is
        // finished at once, on a thread of its own as its calls are to
        // other regions' routers, and where one was, the tenants at home in
        // a region whose directory does not place them counted: the global
        // router's, leading its directory. With none noted, the start asks
        // no region anything.
        let global = self.cfg.region.is_none() && !self.read_dir().regions().is_empty();
        if global && !self.read_dir().following() {
            let router = Arc::clone(self);
            std::thread::Builder::new()
                .name("fennec-moves".into())
                .spawn(move || {
                    let (done, unmoved, again) = router.finish_moves();
                    if !done.is_empty() || !unmoved.is_empty() {
                        let stuck: Vec<String> = unmoved.into_iter().map(|(t, _)| t).collect();
                        router.look_at_homes(&stuck);
                    }
                    if again {
                        router.repaired(true);
                    }
                })?;
        }
        // As a node's: the thread a refused connection is held on, made
        // before the thread limit can keep it from being made, and a listen
        // queue past std's 128.
        fennec_http::accept::ready();
        fennec_http::accept::widen(&listener);
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            let max = self.cfg.max_connections;
            let Some(slot) = fennec_http::accept::Slot::take(&self.live, max) else {
                let why = fennec_http::accept::Refusal::Ceiling;
                match self.cfg.tls {
                    // No handshake on this thread: an alert in the clear.
                    Some(_) => fennec_http::accept::refuse_tls(stream, why),
                    None => {
                        let answer =
                            self.cors(Response::retry_after(503, "too many connections", 1));
                        fennec_http::accept::refuse(stream, answer, why);
                    }
                }
                continue;
            };
            let router = Arc::clone(self);
            // As a node's: the pair the files hold now, handed to the
            // connection's thread, a look at them begun here on a thread of
            // its own once a second at most and waited for `LOOK_WITHIN` at
            // most.
            let tls = self.cfg.tls.as_deref().map(fennec_http::conn::Tls::served);
            let builder = std::thread::Builder::new().name("fennec-shard".into());
            let spawned =
                fennec_http::accept::spawn(builder, stream, &self.fail_spawns, move |s| {
                    router.connection(s, slot, tls);
                });
            // No thread: answered 503 as the ceiling answers, with the
            // router's mark, where it was closed unanswered
            // (`fennec_http::accept`'s comment). Its slot went with the
            // closure that could not run.
            if let Err(unserved) = spawned {
                let answer = self.cfg.tls.is_none().then(|| {
                    self.cors(Response::retry_after(
                        503,
                        fennec_http::accept::NO_THREAD,
                        1,
                    ))
                });
                fennec_http::accept::no_thread(
                    unserved,
                    answer,
                    "fennec_router_connections_refused_total",
                );
            }
        }
        Ok(())
    }

    /// Has this router stop a move at `step` -- `noted`, `exported`,
    /// `landed`, `released` or `flipped`, and inside a directory `frozen`,
    /// `installed` or `flipped` -- as a router killed there stops:
    /// the move answers 500 with nothing after the step done and nothing
    /// undone, and the router leases and repairs no more, for a test to
    /// start another over its directory. A test's.
    #[doc(hidden)]
    pub fn stop_moves_at(&self, step: &'static str) {
        *self.stop.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(step);
    }

    /// Whether a test stopped this router at a move's step
    /// ([`Self::stop_moves_at`]).
    fn stopped(&self) -> bool {
        self.stop.1.load(Ordering::SeqCst)
    }

    /// A move at `step`: refused, the router stopped there, where a test
    /// asked ([`Self::stop_moves_at`]). An uncontended lock a step, off
    /// every request's path.
    fn step(&self, step: &'static str) -> Outcome<()> {
        let at = *self.stop.0.lock().unwrap_or_else(|e| e.into_inner());
        if at != Some(step) {
            return Ok(());
        }
        self.stop.1.store(true, Ordering::SeqCst);
        Err(Fail(
            500,
            format!("the router stopped the move after `{step}`, as a test asked"),
        ))
    }

    /// Has the next connections' threads fail to be made, as at the
    /// system's thread limit (`fennec_http::accept::FailSpawns`): a test's.
    #[doc(hidden)]
    pub fn fail_spawns(&self) -> fennec_http::accept::FailSpawns {
        self.fail_spawns.clone()
    }

    /// Starts the leasing thread under automatic failover: every third of a
    /// lease it renews every node's, and fails over a node whose lease has
    /// certainly lapsed. Nothing without `--auto-failover`. A third of the
    /// lease a grant runs now ([`lease::Leases::granting`]): this router's
    /// own, or the record's where the directory cannot record its own,
    /// which wakes the thread as it is found. The first round at once: a
    /// third of its own lease after the start, a router whose lease is
    /// longer than the one before it -- the record raised, or not
    /// writable -- left every node without a lease from the end of the
    /// shorter one to its first round. Each round after it is due a third
    /// after the last was due, not after the last woke
    /// ([`lease::round_due`]): a wake late by the scheduler's leeway does
    /// not put every round after it as late.
    pub fn start_leasing(self: &Arc<Router>) -> std::io::Result<()> {
        let Some((leases, _)) = &self.leases else {
            return Ok(());
        };
        fennec_http::log!(
            "leasing each node its tenants for {:?}: a node unrenewed for {:?} is failed over",
            leases.term,
            lease::lapse(leases.term)
        );
        let router = Arc::clone(self);
        let thread = std::thread::Builder::new()
            .name("fennec-lease".into())
            .spawn(move || {
                // When the last round was due, which the next is due a
                // third of a lease after ([`lease::round_due`]).
                let mut last: Option<Instant> = None;
                loop {
                    let Some((leases, _)) = &router.leases else {
                        return;
                    };
                    if router.stopped() {
                        return;
                    }
                    let now = Instant::now();
                    let period = leases.granting() / 3;
                    if let Some(due) = last.map(|at| at + period) {
                        if now < due {
                            // Woken early by a shorter lease, or for nothing:
                            // the third is read again either way.
                            std::thread::park_timeout(due - now);
                            continue;
                        }
                    }
                    let due = lease::round_due(last, now, period);
                    last = Some(due);
                    leases.round_began(due, period);
                    router.round(false);
                }
            })?;
        leases.leasing_on(thread.thread().clone());
        Ok(())
    }

    /// One round, waited for: every node's lease renewed, each on a thread
    /// of its own, then a failover of each node whose lease has certainly
    /// lapsed, each on a thread of its own too -- this returning once all
    /// of them have ended. What a test runs; the leasing thread's rounds
    /// wait for none of it (`round`).
    pub fn lease_round(&self) {
        self.round(true);
    }

    /// One round: every node sent its grant on a thread of its own, and
    /// every node whose lease has certainly lapsed failed over on a thread
    /// of its own. `wait`: this returns once all of them have ended.
    ///
    /// The leasing thread's rounds wait for nothing. They waited for every
    /// grant before they looked for a lapse, so a grant that took long held
    /// up the next round's renewals and the lapse of every other node: a
    /// node recorded by a name its resolver was slow to refuse once it was
    /// gone -- the lookup bounded by nothing -- had the region's healthy
    /// nodes go unrenewed until their leases lapsed (V5's drill: 18 s
    /// without a write in CI), and the failovers and repairs that ran on
    /// this thread after it waited on the same lookup. Now one node's grant
    /// holds up nothing but its own next grant (a round sends a node none
    /// while one of its own is under way, [`lease::Leases::begin_grant`])
    /// and its own failover, which waits for it in the node's turn.
    fn round(&self, wait: bool) {
        let Some((leases, _)) = &self.leases else {
            return;
        };
        // A standby router's directory follows the primary's, which leases.
        if self.read_dir().following() {
            leases.standby();
            return;
        }
        leases.leading(|| self.read_dir().lease_record());
        // Led a lease and a tenth of a longer one recorded: no node holds
        // it now, and a router started after this one waits only for what
        // can still run.
        if leases.lowerable(Instant::now()) {
            match self.write_dir().record_lease(leases.term) {
                Ok(()) => leases.lowered(),
                Err(e) => fennec_http::log!("the lease recorded stays longer than this one: {e}"),
            }
        }
        let Some(me) = self.me.upgrade() else {
            return;
        };
        let (lists, reading, holder) = self.primaries_read(leases);
        let holder = Arc::new(holder);
        let mut grants = Vec::new();
        for (node, list) in lists {
            leases.know(&node);
            if !wait && !leases.begin_grant(&node) {
                continue;
            }
            let (router, holder, name) = (Arc::clone(&me), Arc::clone(&holder), node.clone());
            let spawned = std::thread::Builder::new()
                .name("fennec-lease-grant".into())
                .spawn(move || {
                    // Ended however the grant ends, a panic in it too: left
                    // set, the node would never be granted again.
                    let mut ended = (!wait).then(|| Granting {
                        router: &router,
                        node: &node,
                        taken: false,
                    });
                    let taken = router.grant(&node, &list, reading, &holder);
                    if let Some(e) = ended.as_mut() {
                        e.taken = taken;
                    }
                });
            match spawned {
                Ok(h) => grants.push(h),
                Err(e) => {
                    if !wait {
                        leases.end_grant(&name, false);
                    }
                    fennec_http::log!("no thread for a lease grant to `{name}`: {e}");
                }
            }
        }
        if wait {
            for g in grants {
                let _ = g.join();
            }
        }
        let mut failovers = Vec::new();
        for node in leases.suspects(Instant::now()) {
            let router = Arc::clone(&me);
            let name = node.clone();
            let spawned = std::thread::Builder::new()
                .name("fennec-failover".into())
                .spawn(move || router.fail_over_lapsed(&node));
            match spawned {
                Ok(h) => failovers.push(h),
                Err(e) => {
                    leases.unsuspect(&name);
                    fennec_http::log!("no thread for the failover of `{name}`: {e}");
                }
            }
        }
        if wait {
            for f in failovers {
                let _ = f.join();
            }
        }
    }

    /// Fails `node` over if, judged in its turn, its lease has certainly
    /// lapsed. The turn is held through: a grant to it that the router still
    /// waits on ends first, so the lapse is judged on every answer that came
    /// back -- one that did says the node is there -- and no grant over a
    /// list read before the failover reaches it after: the turn is let go
    /// of once it was sent the list the failover left, so an older list
    /// queued behind is dropped ([`lease::Leases::turn`]). The leasing
    /// thread ran the failover itself once its round's grants had ended, so
    /// none of theirs was under way; on a thread of its own, beside the
    /// rounds, the turn is what keeps a grant and the failover apart. A
    /// grant the router gave up on runs nothing the node may still read it
    /// for: it acknowledges no answer the lapse did not count (the lease
    /// module's comment).
    fn fail_over_lapsed(&self, node: &str) {
        let Some((leases, _)) = &self.leases else {
            return;
        };
        let turn = leases.turn(node);
        let sent = leases.wait_turn(&turn);
        if !leases.confirm_lapse(node, Instant::now()) {
            return;
        }
        // A router that follows another now leases nothing: the one it
        // follows judges the node, and a promotion here would be a second.
        if self.read_dir().following() {
            return;
        }
        fennec_http::log!(
            "node `{node}` renewed no lease in {:?}: failing its tenants over",
            leases.lapse_of(node)
        );
        let mut held = Vec::new();
        let (status, why) = match self.failover(node, Some(&mut held), false) {
            Ok(r) => (r.status, String::from_utf8_lossy(&r.body).into_owned()),
            Err(Fail(status, why)) => (status, why),
        };
        metrics::failed_over(status == 200);
        fennec_http::log!("failover of `{node}`: {status} {why}");
        // The tenants it left with a copy to go to, named by no grant to the
        // node from the one below on, the turn still held.
        held.retain(|h| match &h.to {
            Some(_) => {
                leases.withhold(node, &h.tenant);
                true
            }
            None => {
                fennec_http::log!(
                    "failover of `{node}`: `{}` had no copy to go to as its node was failed \
                     over, and stays there",
                    h.tenant
                );
                false
            }
        });
        if self.granted_after(node, sent) {
            self.answers_again(node);
        } else if !held.is_empty() {
            self.fail_over_held(node, held);
        }
    }

    /// After a failover of `node`, its turn held (`sent`): the node sent the
    /// list the failover left -- first, in its turn -- and the nodes its
    /// tenants went to granted now rather than at the next round, so they
    /// take their writes. Its turn is let go of before the others' grants
    /// are waited for: two nodes failed over at once, each holding its own
    /// turn while waiting for the other's, would wait for good. Whether the
    /// node answered.
    fn granted_after(&self, node: &str, mut sent: std::sync::MutexGuard<'_, u64>) -> bool {
        let Some((leases, _)) = &self.leases else {
            return false;
        };
        let (lists, reading, holder) = self.primaries_read(leases);
        let none = Vec::new();
        let own = lists.get(node).unwrap_or(&none);
        std::thread::scope(|s| {
            for (other, list) in &lists {
                if other != node {
                    let holder = &holder;
                    s.spawn(move || {
                        self.grant(other, list, reading, holder);
                    });
                }
            }
            let (back, _) = self.grant_held(&mut sent, node, own, reading, &holder);
            drop(sent);
            back
        })
    }

    /// The tenants a failover on a lease had to leave because another
    /// operation held them -- a repair giving one a replica, a quota being
    /// set, a move -- each failed over once it is let go of. A failover by
    /// hand says which and is asked again; on a lease nobody asks again,
    /// and such a tenant stayed on a node gone for good. More so once the
    /// repair ran beside the failovers rather than after them on the
    /// leasing thread.
    ///
    /// Each goes to the copy pinned as the failover ran and to no other
    /// ([`HeldTenant`]), and only while that copy is still the one: a copy
    /// attached meanwhile follows the node gone and holds nothing of it.
    /// Withheld from the node's grants since the failover
    /// ([`lease::Leases::withhold`]), each is promoted a lease and a tenth
    /// past the last answer the node gave in time at the soonest -- at once,
    /// that lapse being the failover's -- in the node's turn as the
    /// failover was, and only while the node has answered no
    /// grant since -- one that answers holds its tenants again, and their
    /// copies follow by the repair its answer starts -- and while this
    /// router leases. Given up after [`HELD_WAIT`], or once the node is
    /// gone from the directory: what is left stays where it is, named by
    /// the node's grants again.
    fn fail_over_held(&self, node: &str, mut left: Vec<HeldTenant>) {
        let Some((leases, _)) = &self.leases else {
            return;
        };
        let holder = self.holder_header();
        let until = Instant::now() + HELD_WAIT;
        let give_up = |left: &[HeldTenant], why: &str| {
            for h in left {
                leases.release(node, &h.tenant);
                fennec_http::log!(
                    "failover of `{node}`: `{}` stays where it is ({why})",
                    h.tenant
                );
            }
        };
        loop {
            {
                // Waited on while no tenant left may go yet: each held by
                // another operation, or within its lease past the last answer
                // the node gave. Looked at again now and then besides: the
                // node may answer, or a tenant go elsewhere, meanwhile.
                let now = Instant::now();
                let busy = self.busy.lock().unwrap_or_else(|e| e.into_inner());
                let ready = left.iter().any(|h| {
                    !busy.contains_key(&h.tenant)
                        && leases
                            .withheld_until(node, &h.tenant)
                            .is_none_or(|from| from <= now)
                });
                if !ready {
                    let _ = self.freed.wait_timeout(busy, Duration::from_millis(100));
                }
            }
            if !leases.is_lost(node) {
                return;
            }
            if self.read_dir().node(node).is_none() {
                return give_up(&left, "its node is gone from the directory");
            }
            if self.read_dir().following() {
                return give_up(&left, "this router follows another now");
            }
            if Instant::now() > until {
                return give_up(&left, "the operation holding it outlasted the wait");
            }
            let turn = leases.turn(node);
            let sent = leases.wait_turn(&turn);
            if !leases.is_lost(node) {
                return;
            }
            let before = left.len();
            let mut moved = false;
            left.retain(|h| {
                let tenant = h.tenant.as_str();
                // Moved or deleted meanwhile: nothing of it is left here.
                if self
                    .read_dir()
                    .placement(tenant)
                    .is_none_or(|p| p.node != node)
                {
                    leases.release(node, tenant);
                    return false;
                }
                if leases
                    .withheld_until(node, tenant)
                    .is_some_and(|from| from > Instant::now())
                {
                    return true;
                }
                let Ok(_claim) = self.claim_by(tenant, By::Operation, false) else {
                    return true;
                };
                let Some(to) = &h.to else {
                    return false;
                };
                // The copy pinned is still the one the failover would use.
                let current = {
                    let dir = self.read_dir();
                    match h.own_replica {
                        true => dir.replica(tenant) == Some(to.as_str()),
                        false => dir.standby(node) == Some(to.as_str()),
                    }
                };
                if !current {
                    leases.release(node, tenant);
                    fennec_http::log!(
                        "failover of `{node}`: `{tenant}` stays where it is: its copy on `{to}` \
                         is not the one it had as its node was failed over"
                    );
                    return false;
                }
                match self.promote_on(tenant, to, &holder, h.own_replica, false) {
                    Ok(()) => {
                        moved = true;
                        fennec_http::log!(
                            "failover of `{node}`: `{tenant}`, let go of by the operation that \
                             held it, promoted on `{to}`"
                        );
                    }
                    Err(e) => fennec_http::log!("failover of `{node}`: `{tenant}` stays: {e}"),
                }
                leases.release(node, tenant);
                false
            });
            if moved {
                self.follow_soon();
            }
            if left.len() < before {
                // The pair is over once no tenant is left on the node, as at
                // the end of a failover that left none -- promoted, moved or
                // deleted alike.
                let empty = {
                    let dir = self.read_dir();
                    dir.standby(node).is_some() && dir.tenants().iter().all(|(_, p)| p.node != node)
                };
                if empty {
                    if let Err(e) = self.write_dir().set_standby(node, None) {
                        fennec_http::log!("failover of `{node}`: the pair stayed recorded: {e}");
                    }
                }
                if self.granted_after(node, sent) {
                    self.answers_again(node);
                    return;
                }
            } else {
                drop(sent);
            }
            if left.is_empty() {
                return;
            }
        }
    }

    /// Whether a repair is due to run again ([`Self::try_again`]): how a
    /// test knows that a file left on a node scheduled none.
    #[doc(hidden)]
    pub fn repair_due(&self) -> bool {
        self.again
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .due
            .is_some()
    }

    /// Whether an operation holds `tenant`'s claim ([`Self::claim`]): how a
    /// test knows a move this router finishes at its start has ended, which
    /// goes on past the flip that drops its note -- the lease, the copies,
    /// the replica -- and holds the claim a move after it asks for.
    #[doc(hidden)]
    pub fn claimed(&self, tenant: &str) -> bool {
        self.busy
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(tenant)
    }

    /// The operations waiting for a look to let their tenant go
    /// ([`Self::claim`]): how a test knows one came while a look held it.
    #[doc(hidden)]
    pub fn claims_waiting(&self) -> usize {
        self.claim_waiting.load(Ordering::SeqCst)
    }

    /// Lease grants waiting for their node's turn behind another: how a
    /// test knows a create's grant is queued behind a round's it holds.
    #[doc(hidden)]
    pub fn grants_waiting(&self) -> usize {
        self.leases.as_ref().map_or(0, |(l, _)| l.grants_waiting())
    }

    /// Every node's primaries, the number of this reading of the directory,
    /// taken under its lock ([`lease::Leases::reading`]), and who the grants
    /// over them come from: the directory and its term as they stood then.
    fn primaries_read(
        &self,
        leases: &lease::Leases,
    ) -> (
        std::collections::BTreeMap<String, Vec<String>>,
        u64,
        fennec_http::lease::Holder,
    ) {
        let dir = self.read_dir();
        let mut lists = dir.primaries();
        leases.withhold_from(&mut lists);
        (lists, leases.reading(), self.holder_of(&dir))
    }

    /// Who this router leases as: the directory it keeps -- the global one,
    /// or its region's -- and the term its history stands at, which a
    /// promotion moves on.
    fn holder_of(&self, dir: &Directory) -> fennec_http::lease::Holder {
        let db = dir.db().read().unwrap_or_else(|e| e.into_inner());
        let history = db.history();
        fennec_http::lease::Holder {
            authority: self.cfg.region.clone().unwrap_or_default(),
            term: history.lineage.len() as u64,
            history: history.current(),
        }
    }

    /// [`Self::holder_of`] as the header a promotion or a follow names it
    /// in ([`fennec_http::lease::HOLDER_HEADER`]).
    fn holder_header(&self) -> String {
        self.holder_of(&self.read_dir()).header()
    }

    /// `method target` on `n`, naming this router as its lease's holder
    /// (a follow or a reclaim from a router superseded is refused) and,
    /// where `id` is given, proposing it as the identity of the file the
    /// call makes or changes ([`fennec_http::instance::HEADER`]): what the
    /// router knows of the file where the answer does not come. The one
    /// place either header is built.
    fn as_holder(
        &self,
        n: &Node,
        method: &str,
        target: &str,
        id: Option<u64>,
        body: &[u8],
    ) -> std::io::Result<(u16, Vec<u8>)> {
        let holder = self.holder_header();
        let id = id.map(fennec_http::instance::text).unwrap_or_default();
        let headers = [
            (fennec_http::lease::HOLDER_HEADER, holder.as_str()),
            (fennec_http::instance::HEADER, id.as_str()),
        ];
        let named = if id.is_empty() { 1 } else { 2 };
        self.pool
            .call_with(&n.addr, method, target, &n.token, &headers[..named], body)
    }

    /// [`Self::as_holder`]'s `PUT` of a tenant's image of `len` bytes read
    /// off `image` as it goes out ([`upstream::Pool::call_streamed`]): a
    /// move's, relayed from its source as it comes.
    fn as_holder_streamed(
        &self,
        n: &Node,
        target: &str,
        id: u64,
        len: u64,
        image: &mut dyn std::io::Read,
    ) -> std::io::Result<(u16, Vec<u8>)> {
        let holder = self.holder_header();
        let id = fennec_http::instance::text(id);
        let headers = [
            (fennec_http::lease::HOLDER_HEADER, holder.as_str()),
            (fennec_http::instance::HEADER, id.as_str()),
        ];
        self.pool
            .call_streamed(&n.addr, "PUT", target, &n.token, &headers, len, image)
    }

    /// Grants `node` its lease at once, over what the directory places there
    /// now: after a create or a move, so a tenant takes writes on the node it
    /// was placed on before the next round.
    fn lease_now(&self, node: &str) {
        let Some((leases, _)) = &self.leases else {
            return;
        };
        let (mut lists, reading, holder) = self.primaries_read(leases);
        let list = lists.remove(node).unwrap_or_default();
        self.grant(node, &list, reading, &holder);
    }

    /// Sends `node` its lease over `primaries`, read from the directory's
    /// `reading`, in its turn: one grant to a node at a time, and none over
    /// a reading older than the last one sent, which the node then holds
    /// the list of ([`lease::Leases::turn`]). A node that answers after it
    /// was failed over has a repair run on a thread of its own
    /// ([`Self::repair_soon`]), which has its copies follow its tenants' new
    /// primaries. Whether the node took the lease.
    fn grant(
        &self,
        node: &str,
        primaries: &[String],
        reading: u64,
        holder: &fennec_http::lease::Holder,
    ) -> bool {
        let Some((leases, _)) = &self.leases else {
            return false;
        };
        let turn = leases.turn(node);
        let mut sent = leases.wait_turn(&turn);
        let (back, taken) = self.grant_held(&mut sent, node, primaries, reading, holder);
        drop(sent);
        if back {
            self.answers_again(node);
        }
        taken
    }

    /// [`Self::grant`] with the node's turn held, `sent` the reading of the
    /// newest list it was sent: whether the node answered after it was
    /// failed over, and whether it took the lease. The list itself goes
    /// only when the node may not hold
    /// it, and again with it when the node says it does not; each grant
    /// numbered and acknowledging the newest one answered, the one that
    /// acknowledges this one sent at once where the node's lease is short
    /// ([`lease::Leases::short`]), each of them once.
    fn grant_held(
        &self,
        sent: &mut u64,
        node: &str,
        primaries: &[String],
        reading: u64,
        holder: &fennec_http::lease::Holder,
    ) -> (bool, bool) {
        let Some((leases, pool)) = &self.leases else {
            return (false, false);
        };
        let Some(n) = self.read_dir().node(node).cloned() else {
            return (false, false);
        };
        if reading < *sent {
            return (false, false);
        }
        let Some(term) = self.grant_term() else {
            return (false, false);
        };
        *sent = reading;
        let epoch = lease::epoch_of(primaries);
        let mut with_list = leases.epoch(node).as_deref() != Some(epoch.as_str());
        let (mut back, mut followed, mut taken) = (false, false, false);
        loop {
            let numbered = leases.number(node);
            let mut body = format!("{{\"ms\":{},\"epoch\":{}", term.as_millis(), quote(&epoch));
            if with_list {
                let names: Vec<String> = primaries.iter().map(|t| quote(t)).collect();
                body.push_str(&format!(",\"primaries\":[{}]", names.join(",")));
            }
            body.push_str(&format!(
                ",\"authority\":{},\"term\":{},\"history\":\"{:016x}\",\"grant\":\"{:016x}\"",
                quote(&holder.authority),
                holder.term,
                holder.history,
                numbered.grant
            ));
            match numbered.acked {
                Some(acked) => body.push_str(&format!(",\"acked\":\"{acked:016x}\"}}")),
                None => body.push('}'),
            }
            let (mut left, mut answered_number, mut ran) = (None, false, false);
            let answer =
                match pool.call(&n.addr, "POST", "/_admin/lease", &n.token, body.as_bytes()) {
                    Ok((200, b)) => match Granted::of(&b) {
                        // A node from before terms answers without one. Under
                        // the global directory it is leased as before; a
                        // region's router, which another router may be
                        // promoted over, does not count on a fence the node
                        // does not have.
                        Granted { termed: false, .. } if !holder.authority.is_empty() => {
                            lease::Answer::Unfenced
                        }
                        said => {
                            (left, answered_number, ran) = (said.left_ms, said.numbered, said.ran);
                            // A node from before says nothing, and took it.
                            match said.took {
                                true => lease::Answer::Taken,
                                false => lease::Answer::Kept,
                            }
                        }
                    },
                    Ok((412, _)) => lease::Answer::NeedsList,
                    Ok((409, b)) if b.windows(9).any(|w| w == b"\"held_by\"") => {
                        lease::Answer::Superseded
                    }
                    Ok((404 | 409, _)) => lease::Answer::Refuses,
                    _ => lease::Answer::Silent,
                };
            back |= leases.answered(node, numbered.grant, &epoch, &answer, Instant::now());
            taken |= matches!(answer, lease::Answer::Taken);
            if matches!(answer, lease::Answer::Taken) && !answered_number {
                leases.unnumbered(node);
            }
            // The node ran its lease from this router's answer: by its own
            // length from now. A node from before says nothing, and stays
            // counted by the record, which a node taking every grant from
            // its reading never outruns by more than it did before.
            if matches!(answer, lease::Answer::Taken) && ran {
                leases.ran(node);
            }
            match answer {
                lease::Answer::NeedsList if !with_list => with_list = true,
                // Not taken: the grant acknowledging it, with the list, is
                // newer than what the node holds, and is. Left to the next
                // round, a create right after a router's restart had its
                // list dropped and its schema refused (503), and a lease
                // longer than this router's ran on for that round.
                lease::Answer::Kept if !followed => (followed, with_list) = (true, true),
                // A node from before numbered grants runs a lease from each:
                // one more is for nothing. The list it took goes no more.
                lease::Answer::Taken if !followed && answered_number && leases.short(left) => {
                    (followed, with_list) = (true, false)
                }
                _ => break,
            }
        }
        (back, taken)
    }

    /// The lease a grant runs, the directory made to record one no shorter
    /// before the first ([`lease::Leases::leading`]): a router started after
    /// this one with a shorter lease counts a node it never reaches by the
    /// longest that may still run. Raised, the record reaches the standbys
    /// before any grant goes out, as a move's flip does: the thread that
    /// wrote it waits for them, and so does every thread that finds it
    /// written before this router takes it as recorded, each node's grant
    /// being a thread of its own. One promoted within the lease, the raise
    /// not on it, counted by the record before. Once a process, no write on
    /// any grant after. `None` for a router following another, which grants
    /// nothing.
    ///
    /// Where the raise cannot be written, the grant runs no longer than the
    /// record, which covers it, and the leasing thread's rounds come a third
    /// of that apart ([`lease::Leases::grants_short`]); and where there is
    /// none yet -- a directory from before the record, its first leasing
    /// router's -- this router's own, as a router before the record
    /// granted: refused, every node's lease lapsed and every node was failed
    /// over, by a router whose directory then refused the failovers' writes
    /// too. Asked again at the next grant.
    fn grant_term(&self) -> Option<Duration> {
        let Some((leases, _)) = &self.leases else {
            return None;
        };
        if !leases.unrecorded() {
            return Some(leases.term);
        }
        let mut dir = self.write_dir();
        if dir.following() {
            return None;
        }
        let was = dir.lease_record();
        if was.is_some_and(|was| was >= leases.term) {
            // Raised by this router on another thread, the record may be
            // on its way to the standbys still: waited for here too, so no
            // grant goes out before it reached them. Once there, at once.
            drop(dir);
            self.standbys_sent();
            leases.recorded();
            return Some(leases.term);
        }
        match dir.record_lease(leases.term) {
            Ok(()) => {
                drop(dir);
                self.standbys_sent();
                leases.recorded();
                Some(leases.term)
            }
            Err(e) => {
                let term = was.unwrap_or(leases.term);
                leases.grants_short(term);
                if leases.say_unrecorded() {
                    fennec_http::log!(
                        "the directory could not record this router's lease of {:?}: each \
                         grant runs {term:?}, the longest recorded, a round every third of \
                         it{} ({e})",
                        leases.term,
                        if was.is_none() {
                            " -- none is, so a router started after this one with a \
                             shorter lease counts a node it never reaches by its own"
                        } else {
                            ""
                        }
                    );
                }
                Some(term)
            }
        }
    }

    /// `node` answered a grant after it was failed over: a repair has its
    /// copies follow its tenants' new primaries.
    fn answers_again(&self, node: &str) {
        fennec_http::log!(
            "node `{node}` answers again: its copies are to follow the tenants' new primaries"
        );
        // Granted again at once: the grant it answered left out the tenants
        // a failover withheld from it, which it holds again now.
        self.lease_now(node);
        self.repair_soon();
    }

    /// Has a repair ([`Self::repair`]) run on a thread of its own, and again
    /// once it ends where another was wanted meanwhile: one at a time, none
    /// waited for. A repair asks every node what it holds and attaches a
    /// replica a tenant, each a call that waits as long as its node takes,
    /// and ran on the leasing thread: a node back from a failover had the
    /// repair call a node gone -- its name's lookup alone 5 s a call in V5's
    /// drill -- for 20 s, no lease renewed meanwhile, and the healthy node it
    /// ran for was failed over at its end.
    fn repair_soon(&self) {
        let mut wanted = self.repairs.lock().unwrap_or_else(|e| e.into_inner());
        wanted.0 = true;
        if wanted.1 {
            return;
        }
        let Some(router) = self.me.upgrade() else {
            return;
        };
        wanted.1 = true;
        drop(wanted);
        let spawned = std::thread::Builder::new()
            .name("fennec-repair".into())
            .spawn(move || {
                let _panicked = Repairing(&router);
                loop {
                    {
                        let mut wanted = router.repairs.lock().unwrap_or_else(|e| e.into_inner());
                        // Its mark taken off under the lock that found no
                        // repair wanted: a repair wanted after that starts
                        // a thread of its own.
                        if !std::mem::take(&mut wanted.0) {
                            wanted.1 = false;
                            return;
                        }
                    }
                    let r = router.repair();
                    fennec_http::log!("repair: {} {}", r.status, String::from_utf8_lossy(&r.body));
                }
            });
        if let Err(e) = spawned {
            self.repairs.lock().unwrap_or_else(|e| e.into_inner()).1 = false;
            fennec_http::log!("no thread for a repair: {e}");
        }
    }

    /// Has a repair run again in a while for a fresh failure: a replica
    /// whose attach failed on a create or a move ([`Retries::fresh`]). Only
    /// a replica: a file the router left on a node is noted and reported
    /// ([`Self::left_on`]) and schedules nothing -- where it had a repair
    /// run again to take it off, a router without `--replicas` gave every
    /// tenant in no pair a replica nobody asked for.
    fn try_again(&self) {
        let (lock, wake) = &*self.again;
        let mut r = lock.lock().unwrap_or_else(|e| e.into_inner());
        r.fresh(Instant::now());
        wake.notify_all();
        self.wait_for_retry(&mut r);
    }

    /// Whether a repair left a replica undone that another try may give
    /// ([`Retries::after`]): another try in a while, up to
    /// [`REPAIR_AGAIN_TRIES`] in a row. Only an operator's repair or a node
    /// answering after its failover tries after that:
    /// `fennec_router_tenants_unreplicated` counts the tenants left without
    /// a copy meanwhile.
    fn repaired(&self, undone: bool) {
        let (lock, wake) = &*self.again;
        let mut r = lock.lock().unwrap_or_else(|e| e.into_inner());
        if r.after(undone, Instant::now()) {
            fennec_http::log!(
                "repair: {REPAIR_AGAIN_TRIES} repairs in a row left a tenant without its \
                 replica -- its primary or the node picked did not answer: POST \
                 /_shard/replicas tries again"
            );
        }
        wake.notify_all();
        self.wait_for_retry(&mut r);
    }

    /// A thread waiting for the next repair due, where one is due and none
    /// waits: told as a sooner one comes due, and holding the router weakly,
    /// so a router let go of runs nothing again.
    fn wait_for_retry(&self, r: &mut Retries) {
        if r.waiting || r.due.is_none() {
            return;
        }
        r.waiting = true;
        let (again, me) = (Arc::clone(&self.again), self.me.clone());
        let spawned = std::thread::Builder::new()
            .name("fennec-repair-later".into())
            .spawn(move || {
                let (lock, wake) = &*again;
                let mut r = lock.lock().unwrap_or_else(|e| e.into_inner());
                loop {
                    let Some(due) = r.due else {
                        r.waiting = false;
                        return;
                    };
                    let now = Instant::now();
                    if now >= due {
                        r.due = None;
                        r.waiting = false;
                        drop(r);
                        if let Some(router) = me.upgrade() {
                            router.repair_soon();
                        }
                        return;
                    }
                    r = wake
                        .wait_timeout(r, due - now)
                        .unwrap_or_else(|e| e.into_inner())
                        .0;
                }
            });
        if let Err(e) = spawned {
            r.waiting = false;
            fennec_http::log!("no thread to run a repair again: {e}");
        }
    }

    /// Counts what the global entry's name for a request's client came to,
    /// and says in the log why one was not believed, a minute apart at
    /// most a kind: a token the entry does not share, or a clock a minute
    /// off, leaves every client behind the entry counted as Cloudflare's
    /// address, with nothing else to show for it. Said once a process, a
    /// router running for weeks said it once, long gone from any log kept.
    /// Not an audit event: the audit log's lines each cost their sender a
    /// refusal's wait, a token or a write, and a header that does not check
    /// costs nothing -- the request goes on as the connection's -- so a
    /// line each would let anyone grow the log at the router's request
    /// rate, and a token mistyped would write one for every request through
    /// the entry.
    fn entry_named(
        &self,
        named: std::result::Result<std::net::IpAddr, fennec_http::audit::Unnamed>,
        peer: Option<std::net::SocketAddr>,
    ) {
        use fennec_http::audit::Unnamed;
        use std::sync::atomic::AtomicU64;
        // The Unix second each kind was last said at; 0, never.
        static SAID: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];
        let (how, said, why) = match named {
            Ok(_) => return metrics::entry_client(metrics::EntryClient::Named),
            Err(Unnamed::BadMark) => (
                metrics::EntryClient::BadMark,
                &SAID[0],
                "does not carry the global entry's mark for its address and time: is this \
                 router's --entry-token the entry's ENTRY_TOKEN? A client sending the header \
                 itself is answered the same",
            ),
            Err(Unnamed::Stale) => (
                metrics::EntryClient::Stale,
                &SAID[1],
                "carries the global entry's mark, made more than a minute from this router's \
                 clock: is either machine's clock off? A header replayed is answered the same",
            ),
        };
        metrics::entry_client(how);
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let last = said.load(Ordering::Relaxed);
        if now >= last + 60
            && said
                .compare_exchange(last, now, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
        {
            let from = peer.map_or_else(|| "?".to_string(), |p| p.to_string());
            fennec_http::log!(
                "a Fennec-Client header from {from} {why}; its client is not named, and the \
                 connection's address counts in its place (said a minute apart at most; \
                 fennec_router_entry_clients_total counts each)"
            );
        }
    }

    /// The node `n` as what is forwarded to it is marked ([`Marked`]), by
    /// its address: made again where its admin token is another.
    fn marked(&self, n: &Node) -> Arc<Marked> {
        let mut marks = self.marks.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(m) = marks
            .get(&n.addr)
            .filter(|m| ct_eq(m.token.as_bytes(), n.token.as_bytes()))
        {
            return Arc::clone(m);
        }
        let m = Arc::new(Marked::new(&n.token));
        marks.insert(n.addr.clone(), Arc::clone(&m));
        m
    }

    /// Whether every listener this router serves on is bound on loopback:
    /// whoever reaches it is on this machine. False before it serves.
    fn loopback_only(&self) -> bool {
        self.listens.load(Ordering::Relaxed) == LISTENS_LOOPBACK
    }

    /// The mark of the request this thread serves, to the node `m`: a
    /// router on loopback alone says so (`audit::router_mark_local`) of a
    /// request no other router relayed and the global entry named no
    /// client of -- either came from past this machine -- and any other
    /// sends the mark a router from before sends, which a node asking no
    /// token answers only under its own `--insecure`.
    fn mark_of(&self, m: &Marked) -> Arc<str> {
        match self.loopback_only() && !fennec_http::audit::vouched() {
            true => Arc::clone(&m.local),
            false => Arc::clone(&m.past),
        }
    }

    /// Whether this router forwards nothing to a node that asks no data
    /// token: its listener is not loopback alone, and its operator did not
    /// say `--insecure`. Behind such a router, with `--token`, an open node
    /// ran every tenant's statements for anyone on the network: the router
    /// asks a forward no token, and the node took the client's own `Host`,
    /// `localhost` or an address, for this machine's.
    fn guards_open_nodes(&self) -> bool {
        !self.cfg.insecure && !self.loopback_only()
    }

    /// The router's refusal to forward to `node`, at `addr`, marked `m`,
    /// where it cannot tell that the node asks a data token
    /// ([`Self::guards_open_nodes`]): 403 naming the node and what to give
    /// it, counted (`fennec_router_open_node_refusals_total`), where it
    /// asks none; 503 naming it where it said nothing. What the node says
    /// of its token is its `GET /_admin/stats`'s `no_token`, and of a node
    /// from before, which says nothing there, its `GET /_whoami` asked with
    /// no token ([`Self::word_of`]): asked as the node is added
    /// ([`Self::set_node`]), and of a node not asked since the router
    /// started -- one its directory held, or a standby's directory brought
    /// -- by the first request to it, before it goes, one ask out a node at
    /// a time, a request meeting it answered 503 rather than waiting
    /// ([`Self::ask_now`]).
    /// A node that said so is asked again by a request refused once its
    /// word is [`Config::open_asked_again`] old, so one given a token since
    /// is forwarded to with no router started again; one that said nothing
    /// by the first request [`SILENT_ASKED_AGAIN`] after. A node that said
    /// it asks a token is not asked again: given none since, it refuses
    /// what this router sends it unless it runs `--insecure`. Not known
    /// means not forwarded: sent on while its word was not in, a node from
    /// before, or one running `--insecure` itself, answered whoever reached
    /// this router. The forward pays one load and a compare.
    #[inline]
    fn open_node(&self, node: &str, addr: &str, m: &Arc<Marked>) -> Option<Response> {
        let state = m.open.load(Ordering::Relaxed);
        if state != OPEN_UNKNOWN && state & 3 == WORD_TOKEN {
            return None;
        }
        self.open_node_asked(node, addr, m, state)
    }

    /// [`Self::open_node`] of a node that did not say it asks a token, as
    /// `state` held it.
    #[cold]
    #[inline(never)]
    fn open_node_asked(
        &self,
        node: &str,
        addr: &str,
        m: &Arc<Marked>,
        state: u64,
    ) -> Option<Response> {
        let word = match self.word_aged(state) {
            true => self.ask_now(addr, m, state),
            false => state & 3,
        };
        match word {
            WORD_TOKEN => None,
            WORD_OPEN => {
                metrics::open_node_refused();
                Some(Response::error(
                    403,
                    &format!(
                        "node `{node}` asks no token, and this router listens past loopback, \
                         where anyone on the network reaches it: give the node --http-token or \
                         --jwt-keys, or start this router with --insecure if the network may \
                         read and write its tenants (the node too, unless it runs with it)"
                    ),
                ))
            }
            WORD_ASKING => Some(Response::retry_after(
                503,
                &format!(
                    "node `{node}` is being asked whether it asks a data token, and this \
                     router listens past loopback, where it forwards to no node that may ask \
                     none"
                ),
                SILENT_ASKED_AGAIN,
            )),
            _ => Some(Response::retry_after(
                503,
                &format!(
                    "node `{node}` did not say whether it asks a data token -- its \
                     /_admin/stats did not answer the admin token recorded for it -- and this \
                     router listens past loopback, where it forwards to no node that may ask \
                     none"
                ),
                SILENT_ASKED_AGAIN,
            )),
        }
    }

    /// Whether a node's word `state` is to be asked again now: not asked,
    /// nothing said [`SILENT_ASKED_AGAIN`] ago, or no token
    /// [`Config::open_asked_again`] ago.
    fn word_aged(&self, state: u64) -> bool {
        let age = open_clock().saturating_sub(state >> 2);
        match state & 3 {
            _ if state == OPEN_UNKNOWN => true,
            WORD_OPEN => age >= self.cfg.open_asked_again.as_secs(),
            WORD_NONE => age >= SILENT_ASKED_AGAIN,
            _ => false,
        }
    }

    /// Whether the node at `addr`, marked `m`, may hold a read replica's
    /// read this router sends it, listening past loopback: only where it
    /// said it asks a token. One not asked, or whose word is old, is asked
    /// on a thread beside the read, which goes home meanwhile, as asked of
    /// the home's node as any forward is ([`Self::open_node`]).
    fn open_copy(&self, addr: &str, m: &Arc<Marked>) -> bool {
        let state = m.open.load(Ordering::Relaxed);
        if state != OPEN_UNKNOWN && state & 3 == WORD_TOKEN {
            return false;
        }
        if self.word_aged(state) {
            self.ask_beside(addr, m);
        }
        true
    }

    /// [`Self::ask_now`] on a thread of its own, one at a time a node: the
    /// read asking goes on meanwhile, and one meeting a request's ask out
    /// leaves it that one.
    #[cold]
    fn ask_beside(&self, addr: &str, m: &Arc<Marked>) {
        if m.beside.swap(true, Ordering::Relaxed) {
            return;
        }
        let Some(router) = self.me.upgrade() else {
            m.beside.store(false, Ordering::Relaxed);
            return;
        };
        let (addr, marked) = (addr.to_string(), Arc::clone(m));
        let spawned = std::thread::Builder::new()
            .name("fennec-open-node".into())
            .spawn(move || {
                let state = marked.open.load(Ordering::Relaxed);
                router.ask_now(&addr, &marked, state);
                marked.beside.store(false, Ordering::Relaxed);
            });
        if spawned.is_err() {
            m.beside.store(false, Ordering::Relaxed);
        }
    }

    /// Asks the node at `addr` what it says of its data token, unless
    /// another asked it since its word was `seen`, and keeps the word in
    /// `m`: the word, a [`WORD_TOKEN`], [`WORD_OPEN`] or [`WORD_NONE`]. One
    /// ask a node at a time, and no request waits for it: one meeting an
    /// ask out has the word as it stands, [`WORD_ASKING`] where there is
    /// none yet -- 503, `Retry-After` -- as a node that said nothing is
    /// answered. Each waiting on a lock the ask held, every request to the
    /// node queued behind a call bounded by `--upstream-timeout` alone,
    /// against fennec-shard's rule that no lock is held across a call to a
    /// node.
    fn ask_now(&self, addr: &str, m: &Marked, seen: u64) -> u64 {
        if m.asking.swap(true, Ordering::Acquire) {
            return match m.open.load(Ordering::Relaxed) {
                OPEN_UNKNOWN => WORD_ASKING,
                s => s & 3,
            };
        }
        // Let go as this returns, a panic's unwinding too.
        struct Asking<'a>(&'a std::sync::atomic::AtomicBool);
        impl Drop for Asking<'_> {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Release);
            }
        }
        let _one = Asking(&m.asking);
        let state = m.open.load(Ordering::Relaxed);
        if state != seen {
            return match state {
                OPEN_UNKNOWN => WORD_NONE,
                s => s & 3,
            };
        }
        let word = match self.pool.call(addr, "GET", "/_admin/stats", &m.token, b"") {
            Ok((200, body)) => self.word_of(addr, &body),
            _ => WORD_NONE,
        };
        self.note_word(addr, m, word)
    }

    /// What the node at `addr` says of its data token by its `/_admin/stats`
    /// answer `stats`: its `no_token`, or where it says nothing of it -- a
    /// node from before, v0.2.0 among them -- its `GET /_whoami` asked with
    /// no token, `"kind":"open"` from a node asking none and its 401 from
    /// one asking one. Read as asking one, a v0.2.0 node asking none stayed
    /// open to the network behind a router past loopback for as long as a
    /// rolling upgrade, routers first, left it so.
    fn word_of(&self, addr: &str, stats: &[u8]) -> u64 {
        match fields_of(stats).into_iter().find(|(k, _)| k == "no_token") {
            Some((_, Value::Bool(true))) => return WORD_OPEN,
            Some((_, Value::Bool(false))) => return WORD_TOKEN,
            _ => {}
        }
        match self.pool.call(addr, "GET", "/_whoami", "", b"") {
            Ok((200, body)) => match (fields_of(&body).into_iter())
                .any(|(k, v)| k == "kind" && matches!(v, Value::Text(t) if t == "open"))
            {
                true => WORD_OPEN,
                false => WORD_NONE,
            },
            Ok((401, _)) => WORD_TOKEN,
            _ => WORD_NONE,
        }
    }

    /// The node at `addr`'s `word`, kept in `m` and returned as kept: a node
    /// that said it asks no token and now says nothing goes on as having
    /// said so -- reset to not known, it was forwarded to. Said in the log
    /// where it asks none or says nothing and this router guards against
    /// such a node, once as it says so after it said otherwise.
    fn note_word(&self, addr: &str, m: &Marked, word: u64) -> u64 {
        let was = m.open.load(Ordering::Relaxed);
        let word = match word {
            WORD_NONE if was != OPEN_UNKNOWN && was & 3 == WORD_OPEN => WORD_OPEN,
            w => w,
        };
        let was = m.open.swap((open_clock() << 2) | word, Ordering::Relaxed);
        let again = was != OPEN_UNKNOWN && was & 3 == word;
        if again || !self.guards_open_nodes() {
            return word;
        }
        match word {
            WORD_OPEN => fennec_http::log!(
                "warning: the node at {addr} asks no token, and this router listens past \
                 loopback: it forwards nothing to that node's tenants, answering 403, until \
                 the node has --http-token or --jwt-keys, or this router (and the node, unless \
                 it does) runs --insecure (fennec_router_open_node_refusals_total counts them)"
            ),
            WORD_NONE => fennec_http::log!(
                "warning: the node at {addr} did not say whether it asks a data token -- its \
                 /_admin/stats did not answer the admin token this router holds for it -- and \
                 this router listens past loopback: it forwards nothing to that node's tenants, \
                 answering 503, and asks it again each second a request comes"
            ),
            _ => {}
        }
        word
    }

    /// `resp` with the CORS headers `--http-cors` asks for: on every answer
    /// the router gives itself. Without them a page on another origin read
    /// a standby's 503, an unknown tenant's 404 or a node's 502 as the
    /// network failing -- the sync layer and `FennecHttp.live` backed off
    /// from what was an answer -- while the node's answers through the
    /// router carried the node's.
    /// The router's own answer as it goes out: its CORS headers, and its
    /// mark ([`region::SHARD_HEADER`]).
    fn cors(&self, resp: Response) -> Response {
        fennec_http::cors::apply(resp, self.cfg.cors.as_deref()).header(region::SHARD_HEADER, "1")
    }

    /// The directory, read. Taken once a thread at most: in a debug build
    /// a thread taking it again while it holds it panics ([`once`]).
    fn read_dir(&self) -> DirRead<'_> {
        #[cfg(debug_assertions)]
        let taking = once::Taking::of(&self.dir);
        let guard = self.dir.read().unwrap_or_else(|e| e.into_inner());
        #[cfg(debug_assertions)]
        let guard = taking.holds(guard);
        guard
    }

    /// The directory, to write. Taken once a thread at most, as
    /// [`Self::read_dir`].
    fn write_dir(&self) -> DirWrite<'_> {
        #[cfg(debug_assertions)]
        let taking = once::Taking::of(&self.dir);
        let guard = self.dir.write().unwrap_or_else(|e| e.into_inner());
        #[cfg(debug_assertions)]
        let guard = taking.holds(guard);
        guard
    }

    /// A client's connection, holding its `slot` under `--max-connections`
    /// until it ends, served `tls` where the router speaks it.
    fn connection(
        &self,
        stream: TcpStream,
        slot: fennec_http::accept::Slot,
        tls: Option<fennec_http::conn::Served>,
    ) {
        let _ = stream.set_nodelay(true);
        // The handshake, where it speaks TLS: on this, the connection's own
        // thread, as a node's.
        let Some(conn) = Conn::open(stream, tls) else {
            return;
        };
        // Given back before the socket closes, on every way out, a panic's
        // unwinding too, as a node's.
        let _slot = slot;
        let _ = conn.set_read_timeout(self.cfg.idle_timeout);
        // Once a connection, as a node's: a write the client takes nothing
        // of for this long returns what went in, the next fails, and the
        // connection ends.
        let _ = conn.set_write_timeout(self.cfg.write_timeout);
        let peer = conn.peer_addr().ok();
        fennec_http::audit::connection(if conn.is_tls() { "https" } else { "http" }, peer);
        fennec_http::trace::connection(conn.local_addr().ok(), peer);
        let mut out = &conn;
        let _open = metrics::Connection::open();
        // Each request read in time, as a node reads one.
        let paced = Paced::new(&conn, self.cfg.idle_timeout, self.cfg.header_timeout);
        let mut reader = BufReader::new(paced);
        loop {
            reader.get_mut().waiting();
            let req = match http::read_request(&mut reader, self.cfg.max_body) {
                Ok(Some(r)) => r,
                Ok(None) => return,
                Err(http::BadRequest(status, msg)) => {
                    fennec_http::request_id::begin(None);
                    // Its body, if any, is unread: ended as a refused
                    // connection is, the answer read before the close.
                    if self
                        .cors(Response::error(status, &msg))
                        .write(&mut out, false, false)
                        .is_ok()
                    {
                        drop(reader);
                        conn.end_refused();
                    }
                    return;
                }
            };
            // The client's id, or one made here, which the node is sent
            // (`Pool::send`) and answers with.
            fennec_http::request_id::begin_request(&req);
            // A proxy in front of a router on loopback holding a token
            // shorter than 32 bytes: warned of once (a load and a branch).
            fennec_http::proxied(&req);
            let arrived = Instant::now();
            // The client another router relayed this for, believed from a
            // router holding the same `--token` alone ([`region`]): it
            // waited out a refusal by that client's address already, and is
            // told when a token is verified here.
            let relayed = fennec_http::audit::request(&req, self.relay_mark.as_deref());
            // The client the global entry named, believed with its mark
            // alone: from then on this request's in the connection's
            // place, the entry's address being Cloudflare's. Without
            // `--entry-token` the header is not looked for; with it, a
            // request without it costs one look among its headers, and a
            // tenant's request a count: an entry whose `ENTRY_TOKEN` is not
            // set names no one, and every client behind it would be
            // Cloudflare's address with nothing to show for it.
            if let (Some(key), None) = (&self.entry, relayed) {
                match fennec_http::audit::entry(&req, key) {
                    Some(named) => self.entry_named(named, peer),
                    None if req.path.starts_with("/t/") => {
                        metrics::entry_client(metrics::EntryClient::Absent)
                    }
                    None => {}
                }
            }
            // A browser's preflight is answered here, as a node answers its
            // own: before the directory is read, so a tenant the directory
            // does not hold, a standby whose directory has not arrived or a
            // node that cannot be reached still lets the page send its
            // request and read the answer -- forwarded, the preflight to
            // any of them failed, and the page saw nothing but a network
            // error. It reads nothing and says only what the headers on
            // every answer say. No refusal count is touched: it verifies no
            // token, so a preflight carrying `Authorization` clears nothing
            // (`audit::verified`), and it is refused for none.
            if req.method == Method::Options
                && fennec_http::cors::allows(self.cfg.cors.as_deref(), &req)
            {
                let route = route_of(&req);
                metrics::counted(route, 204);
                let sent = self
                    .cors(Response::empty(204))
                    .write(&mut out, req.keep_alive, false)
                    .is_ok();
                metrics::timed(route, arrived.elapsed());
                if !(sent && req.keep_alive) {
                    return;
                }
                continue;
            }
            // A router with no `--token` answers `/_shard/` -- every node's
            // admin token in the directory, a query across every tenant, a
            // tenant's delete -- to whoever reaches it, as a node with none
            // answers its data: held to the same rule before anything is
            // routed, a forward included ([`fennec_http::cors::foreign`]).
            // Past the preflight, which reads nothing. A forward's page is
            // judged by the CORS rule it is told: the router's where it has
            // `--http-cors`, else the node's, which the answer carries
            // through -- the node asks that origin itself, and the router
            // its `Host` alone. A router with a token asks a page nothing,
            // as a node with one does: a page holds no token, and sends none
            // across origins without a preflight; a forward's node judges
            // its own, told the `Host` the client reached the router by
            // ([`forwarded_headers`]) -- never judged here from what a
            // client sends, which a rebound page, same-origin, sends as it
            // likes.
            if self.cfg.token.is_none() {
                let cors = self.cfg.cors.as_deref();
                let tls = self.cfg.tls.is_some();
                let refused = match (cors, req.segments().first()) {
                    (None, Some(&"t")) => fennec_http::cors::foreign_host("--token", &req),
                    _ => fennec_http::cors::foreign(cors, Some("--token"), tls, &req),
                };
                if let Some(why) = refused {
                    let route = route_of(&req);
                    // Its `refused` line, as a node's `open_refusal` writes
                    // one: no route answered it, `/_shard/` or another.
                    fennec_http::audit::refused_foreign(&req, &why);
                    let resp = self.cors(Response::error(403, &why));
                    fennec_http::audit::http(&req, resp.status, peer);
                    metrics::counted(route, resp.status);
                    let sent = resp
                        .write(&mut out, req.keep_alive, req.method == Method::Head)
                        .is_ok();
                    metrics::timed(route, arrived.elapsed());
                    if !(sent && req.keep_alive) {
                        return;
                    }
                    continue;
                }
            }
            // Everything but a forwarded request is counted here, as it is
            // answered -- before it is written, as every request is
            // ([`metrics::counted`]) -- and timed once it is; `forward`
            // counts its own, a stream at its head.
            let answer = |out: &mut &Conn, route: Route, resp: Response| {
                fennec_http::audit::http(&req, resp.status, peer);
                metrics::counted(route, resp.status);
                let sent = resp
                    .write(out, req.keep_alive, req.method == Method::Head)
                    .is_ok();
                metrics::timed(route, arrived.elapsed());
                sent && req.keep_alive
            };
            // A standby's directory moves as the primary's writes arrive:
            // the maps are read again before the request is answered from
            // them, and only then -- here, or by the thread their writes
            // wake, whichever comes first.
            if self.directories_stale() {
                self.catch_up_directories();
            }
            let keep = match req.segments().first() {
                Some(&"t") => {
                    // The client, for a held request to watch through its
                    // TLS where it speaks it ([`Conn::peer`]): not
                    // where the reader holds bytes of its next request, a
                    // client that has gone having sent none (`upstream`'s
                    // `answered_or_gone`).
                    let watch = reader.buffer().is_empty().then_some(&conn);
                    self.forward(&req, &mut out, arrived, peer, relayed, watch)
                }
                Some(&"_replication") => {
                    let Some(repl) = self.repl.clone() else {
                        metrics::counted(Route::Replication, 404);
                        let _ = self
                            .cors(Response::error(
                                404,
                                "this router has no --replication-token",
                            ))
                            .write(&mut out, false, false);
                        metrics::timed(Route::Replication, arrived.elapsed());
                        return;
                    };
                    // The directory's database, not the router's lock: a
                    // stream lasts as long as the replica stays connected.
                    let db = self.read_dir().db().clone();
                    match replication::handle(&mut out, &db, &repl, &req) {
                        // The stream took the connection over and has ended:
                        // counted, not timed.
                        None => {
                            metrics::counted(Route::Replication, 200);
                            return;
                        }
                        Some(resp) => answer(&mut out, Route::Replication, self.cors(resp)),
                    }
                }
                // A query across tenants is traced as a forward is: its
                // calls to the nodes are its spans, and the nodes' hang
                // under them. The rest of `/_shard/` is not.
                // Either is the audit's `admin` line where it changes
                // something, by this route: never by the target's text,
                // which `//_shard/` and `/%5Fshard/` spell otherwise
                // (`audit::admin_route`).
                Some(&"_shard") if fanout::asked(&req) => {
                    fennec_http::audit::admin_route();
                    fennec_http::trace::begin(&req);
                    let resp = self.cors(self.admin(&req));
                    let status = resp.status;
                    let keep = answer(&mut out, Route::Shard, resp);
                    fennec_http::trace::end(status);
                    keep
                }
                Some(&"_shard") => {
                    fennec_http::audit::admin_route();
                    answer(&mut out, Route::Shard, self.cors(self.admin(&req)))
                }
                // The studio's files go without, as a node's do: pages
                // opened, never fetched from another origin. Written as
                // `answer` writes, the file from where it is kept rather
                // than copied into the answer (`studio::Answer`).
                Some(&"_studio") => {
                    let studio = fennec_http::studio::handle(self.cfg.studio.as_deref(), &req);
                    fennec_http::audit::http(&req, studio.resp.status, peer);
                    metrics::counted(Route::Other, studio.resp.status);
                    let sent = studio
                        .write(&mut out, req.keep_alive, req.method == Method::Head)
                        .is_ok();
                    metrics::timed(Route::Other, arrived.elapsed());
                    sent && req.keep_alive
                }
                Some(&"_metrics") => {
                    answer(&mut out, Route::Metrics, self.cors(self.metrics(&req)))
                }
                // The OpenAPI document of what a tenant's client calls
                // through the router, its routes the nodes'. The binary's,
                // the same for every router, so it asks no token, as the
                // studio's files ask none.
                Some(&"_openapi.json") if fennec_http::openapi::asked(&req) => {
                    use fennec_http::openapi::{answer as document, Kind};
                    let resp = self.cors(document(Kind::Router, &req));
                    answer(&mut out, Route::Other, resp)
                }
                _ => answer(
                    &mut out,
                    Route::Other,
                    self.cors(Response::error(
                        404,
                        "the router serves /t/<tenant>/..., /_shard/, /_metrics and /_openapi.json",
                    )),
                ),
            };
            if !keep {
                return;
            }
        }
    }

    // ------------------------------------------------------------ forwarding

    /// Forwards one request and copies the answer back, and counts it.
    /// Returns whether the client connection can carry another request.
    /// `relayed` is the client another router relayed it for, where it
    /// came so ([`region`]); `watch` the client's socket, which a held
    /// request watches ([`upstream::Pool::send_held`]).
    fn forward(
        &self,
        req: &Request,
        out: &mut &Conn,
        arrived: Instant,
        peer: Option<std::net::SocketAddr>,
        relayed: Option<std::net::IpAddr>,
        watch: Option<&Conn>,
    ) -> bool {
        let head_only = req.method == Method::Head;
        // A forwarded request is traced, the rest of the router's are not:
        // a scrape or a lease's grant would be most of the spans.
        fennec_http::trace::begin(req);
        // The router's own answers: a standby's 503, an unknown tenant's
        // 404, a node's 502.
        let reply = |out: &mut &Conn, resp: Response| {
            let resp = self.cors(resp);
            metrics::counted(tenant_route(req), resp.status);
            let sent = resp.write(out, req.keep_alive, head_only).is_ok();
            metrics::timed(tenant_route(req), arrived.elapsed());
            fennec_http::trace::end(resp.status);
            sent && req.keep_alive
        };
        let segs = req.segments();
        let tenant = segs.get(1).copied().unwrap_or("");
        if fennec_http::trace::recording() {
            fennec_http::trace::attr("fennec.tenant", tenant.to_string());
        }
        // A read its client marked (`Fennec-Read: replica`) goes to the
        // tenant's read replica in this router's region first, where it has
        // one ([`Self::forward_near`]); every other request asks the header
        // alone and goes on as before replicas. Kept out of this body: in it,
        // the path every unmarked request takes ran 0.4 to 0.65 us slower at
        // the median (`make shard-bench ARGS=latency`, ABBA turns against
        // main), the work the same.
        if matches!(fennec_http::read_marked(req), Ok(true)) {
            if let Some(kept) = self.forward_near(req, out, arrived, peer, relayed, tenant) {
                return kept;
            }
        }
        // The failovers' cuts of the tenant's bucket so far, read before the
        // directory: one that moves the tenant after this read and before
        // the request is out where it can see it has the directory read
        // again ([`upstream::Flying`]).
        let flying = upstream::Flying::of(tenant, &self.pool);
        let Toward {
            node,
            addr,
            mark,
            marked,
            routers,
            home,
            target,
        } = match self.toward(req, tenant, relayed) {
            Ok(t) => t,
            Err(resp) => return reply(out, resp),
        };
        let target = target.as_deref().unwrap_or(&req.target);
        // A node asking no token, behind a listener past loopback: one
        // load, unless the router guards against such a node.
        if let Some(m) = marked.as_ref().filter(|_| self.guards_open_nodes()) {
            if let Some(refused) = self.open_node(&node, &addr, m) {
                return reply(out, refused);
            }
        }
        if fennec_http::trace::recording() {
            fennec_http::trace::attr("fennec.node", node.clone());
        }
        // The router's own context goes to the node in place of the
        // client's (`Pool::send`), while it traces.
        let traced = fennec_http::trace::propagating();

        // The node believes the client's address from the router alone:
        // what a client sent under this name is dropped, and the router's
        // own put in its place. The global entry's name for its client is
        // dropped too, believed or not, flag or not: it is this router's
        // to read, and the node takes the client from the router's.
        // A router relaying names the client it was relayed for, as the
        // router before it did, and the client the global entry named.
        let client = relayed
            .or_else(fennec_http::audit::named)
            .or(peer.map(|p| p.ip()));
        let named = client.zip(mark).map(|(ip, mark)| format!("{ip} {mark}"));
        // `forward_near`'s filter: a copy of its own here passed the entry's
        // Access token on to the node once only the shared one dropped it.
        let mut headers: Vec<(&str, &str)> =
            forwarded_headers(req, traced, &self.cfg, relayed.is_some());
        if let Some(named) = &named {
            headers.push((fennec_http::audit::ROUTER_HEADER, named));
        }
        let sent = Instant::now();
        // The forward, to the node's whole answer or a stream's head: the
        // node's server span is its child.
        let forwarding = fennec_http::trace::span_of("forward", fennec_http::trace::Kind::Client);
        if fennec_http::trace::recording() {
            forwarding.attr("http.request.method", req.method.name());
            forwarding.attr("fennec.node", node.clone());
            match addr.rsplit_once(':') {
                Some((host, port)) => {
                    forwarding.attr("server.address", host.to_string());
                    if let Ok(p) = port.parse::<i64>() {
                        forwarding.attr("server.port", p);
                    }
                }
                None => forwarding.attr("server.address", addr.clone()),
            }
        }
        // A request the node may hold -- `Fennec-Wait`, for a claim or for
        // `Fennec-After` -- is waited for as long besides the timeout, and
        // watches its client meanwhile: one gone has the node's connection
        // let go of, so a claim's job goes to the next claim held.
        let held = req
            .header("fennec-wait")
            .and_then(|v| v.trim().parse::<u64>().ok())
            .map_or(Duration::ZERO, |ms| {
                Duration::from_millis(ms).min(fennec_http::waits::LONGEST)
            });
        let held_watch = watch.filter(|_| !held.is_zero());
        let sending = match &routers {
            None => self.pool.send_held(
                &addr,
                req.method.name(),
                target,
                &headers,
                &req.body,
                held,
                held_watch,
                flying,
            ),
            // A region's routers, in turn from the one that answered last,
            // as far as the request cannot have run.
            Some((region, routers)) => {
                self.relay_send(region, routers, req, &headers, held, held_watch, false)
            }
        };
        let answer = match sending {
            Ok(a) => a,
            // Its client reset the connection: nobody is left to answer,
            // and the node is no more out of reach than before. Nothing is
            // written; the request is counted as `gone`, and the trace says
            // 499, as nginx and Envoy name a request its client closed. A
            // client gone with its end is not this: it reads as one that
            // half-closed, its end is passed on and the node's answer
            // written and counted as any (`upstream::answered_or_gone`).
            Err(e) if upstream::client_gone(&e) => {
                forwarding.error(e.to_string());
                drop(forwarding);
                metrics::gone(tenant_route(req), arrived.elapsed());
                fennec_http::trace::end(499);
                return false;
            }
            // Its node was failed over before it answered: answered by what
            // the node may have run, where it waited for the timeout.
            Err(e) if upstream::ended_by(&e).is_some() => {
                forwarding.error(e.to_string());
                drop(forwarding);
                let asked = (watch, held);
                return self.after_cut(req, out, arrived, peer, relayed, asked, tenant, &node, e);
            }
            Err(e) => {
                forwarding.error(e.to_string());
                drop(forwarding);
                metrics::unreachable(&node);
                let unrun = upstream::unsent(&e);
                return reply(out, unreached(&node, &addr, &routers, &home, &e, unrun));
            }
        };
        let relay = routers.is_some();
        self.answer_out(
            req, out, arrived, peer, &node, answer, None, sent, forwarding, &home, relay,
        )
    }

    /// Where a forward of `tenant`'s request goes: the node holding it, as
    /// this router's own directory has it, with the node's region where the
    /// request asks for the tenant's home ([`region::HOME_HEADER`]); or,
    /// where that says nothing, the routers of the region the tenant lives
    /// in ([`region`]). `Err`: the router's own answer, no node or region
    /// to send it to. Inlined in [`Self::forward`], as it was written out
    /// there, and in [`Self::after_cut`], which reads it again; reached
    /// from both, [`Self::elsewhere`] is kept out of line, the path no
    /// tenant this directory places takes.
    #[inline(always)]
    fn toward(
        &self,
        req: &Request,
        tenant: &str,
        relayed: Option<std::net::IpAddr>,
    ) -> std::result::Result<Toward, Response> {
        let placed = {
            let dir = self.read_dir();
            dir.placement(tenant).and_then(|p| {
                dir.node(&p.node).map(|n| {
                    let home = self.home_asked(req, &n.region);
                    (p.node.clone(), n.addr.clone(), self.marked(n), home)
                })
            })
        };
        Ok(match placed {
            Some((node, addr, marked, home)) => Toward {
                node,
                addr,
                mark: Some(self.mark_of(&marked)),
                marked: Some(marked),
                routers: None,
                home,
                target: None,
            },
            None => match self.elsewhere(req, tenant, relayed.is_some()) {
                region::Target::Node(node, addr, marked, region) => Toward {
                    node,
                    addr,
                    mark: Some(self.mark_of(&marked)),
                    marked: Some(marked),
                    routers: None,
                    home: self.home_asked(req, &region),
                    target: None,
                },
                region::Target::StandIn(node, addr, marked) => Toward {
                    node,
                    addr,
                    mark: Some(self.mark_of(&marked)),
                    marked: Some(marked),
                    routers: None,
                    home: None,
                    target: Some(region::stand_in_target(&req.target, tenant)),
                },
                region::Target::Region(region, routers) => {
                    let first = self.first_router(&region, &routers);
                    let addr = region::host(&routers[first]).to_string();
                    Toward {
                        node: region::label(&region),
                        addr,
                        mark: self.relay_mark.clone(),
                        marked: None,
                        routers: Some((region, routers)),
                        home: None,
                        target: None,
                    }
                }
                region::Target::Answer(resp) => return Err(resp),
            },
        })
    }

    /// [`Self::forward`] of a request a failover ended short of its answer
    /// (`ended`, [`upstream::ended_by`]). Cut ([`Self::cut_moved`]): `node`,
    /// where it was out, was failed over before it answered, and the
    /// directory places its tenant elsewhere now. One that had not gone out
    /// whole ran nothing there, and goes to the tenant's node now whatever
    /// it is; one that had may have run there, and goes again only where
    /// running it twice is harmless ([`upstream::replayable`]): a read, a
    /// request marked as one, a write under an `Idempotency-Key` -- the new
    /// primary holding its key, and answering from it, where the old node's
    /// write reached the copy before it was promoted. Anything else is
    /// answered 502 saying it may have run, as the timeout would have
    /// answered it, sooner: sent again, a `put` that had landed was made
    /// twice. Moved ([`upstream::Ended::Moved`]): a failover of its tenant's
    /// bucket came as it went out, and nothing of it was written, so the
    /// directory is read again and it goes where that says, counted as no
    /// cut -- most such are another tenant's failover, and go where they
    /// were going.
    ///
    /// A held request (`Fennec-Wait`, `asked.1`) goes by the same rule. The
    /// held-write rules say it wrote nothing while held, and that it is
    /// answered with what it wrote the moment it writes; so a node that died
    /// between a claim's write landing -- fsynced and on the copy, under
    /// `--sync always` -- and its answer leaves one that may have run, and
    /// nothing the router sees tells it from one still held. Under a key it
    /// goes again with what is left of its wait: a write the old node made
    /// is answered from the key, and one it never made keeps no key, so it
    /// waits again on the new primary. Without one, its 502 lets its client
    /// claim again rather than take a second job for it. A request ended
    /// again, its tenant failed over once more meanwhile, is answered the
    /// same way, [`CUT_TRIES`] times at most. Cold: a failover's.
    #[cold]
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn after_cut(
        &self,
        req: &Request,
        out: &mut &Conn,
        arrived: Instant,
        peer: Option<std::net::SocketAddr>,
        relayed: Option<std::net::IpAddr>,
        (watch, held): (Option<&Conn>, Duration),
        tenant: &str,
        node: &str,
        ended: std::io::Error,
    ) -> bool {
        let head_only = req.method == Method::Head;
        let reply = |out: &mut &Conn, resp: Response| {
            let resp = self.cors(resp);
            metrics::counted(tenant_route(req), resp.status);
            let sent = resp.write(out, req.keep_alive, head_only).is_ok();
            metrics::timed(tenant_route(req), arrived.elapsed());
            fennec_http::trace::end(resp.status);
            sent && req.keep_alive
        };
        let traced = fennec_http::trace::propagating();
        let client = relayed
            .or_else(fennec_http::audit::named)
            .or(peer.map(|p| p.ip()));
        let mut node = node.to_string();
        let mut ended = upstream::ended_by(&ended).unwrap_or(upstream::Ended::Moved);
        // Whether a node it was cut from may have run it: once so, so
        // whatever comes after -- another cut, of a copy that took less of
        // it -- the request is never told it ran nothing.
        let whole = upstream::Ended::Cut { whole: true };
        let mut ran = ended == whole;
        let (mut tries, mut asks) = (1, CUT_ASKS);
        // A follower's asks of a copy refusing it ([`Self::copy_pause`]),
        // and its count among those waiting to ask again.
        let mut asking = None;
        let mut pausing = None;
        // Whether this cut is counted sent again.
        let mut counted = false;
        // The client's socket: a held request's watched while its answer is
        // waited for, any request's between a follower's asks.
        let client_socket = watch;
        let watch = watch.filter(|_| !held.is_zero());
        loop {
            let flying = upstream::Flying::of(tenant, &self.pool);
            let Toward {
                node: to,
                addr,
                mark,
                marked,
                routers,
                home,
                target,
            } = match self.toward(req, tenant, relayed) {
                Ok(t) => t,
                Err(resp) => return reply(out, resp),
            };
            let target = target.as_deref().unwrap_or(&req.target);
            // The tenant's node now may ask no token, as its first did not.
            if let Some(m) = marked.as_ref().filter(|_| self.guards_open_nodes()) {
                if let Some(refused) = self.open_node(&to, &addr, m) {
                    return reply(out, refused);
                }
            }
            let mut headers = forwarded_headers(req, traced, &self.cfg, relayed.is_some());
            let cut = matches!(ended, upstream::Ended::Cut { .. });
            if ended == whole && !upstream::replayable(req.method.name(), &req.target, &headers) {
                return reply(out, region::homed(may_have_run(&node), &home));
            }
            // Once a cut, however many times the copy is asked or its
            // bucket moves: a follower's counted at every ask, one request
            // a grant kept waiting was seven of them.
            if cut && !counted {
                counted = true;
                metrics::cut(metrics::Cut::SentAgain, 1);
            }
            let named = client.zip(mark).map(|(ip, mark)| format!("{ip} {mark}"));
            if let Some(named) = &named {
                headers.push((fennec_http::audit::ROUTER_HEADER, named));
            }
            // What is left of a held request's wait, counted from its
            // arrival: the client asked for no longer in all.
            let left = held.saturating_sub(arrived.elapsed());
            let wait = (!held.is_zero()).then(|| left.as_millis().to_string());
            if let Some(ms) = &wait {
                for (k, v) in headers.iter_mut() {
                    if k.eq_ignore_ascii_case("fennec-wait") {
                        *v = ms;
                    }
                }
            }
            if fennec_http::trace::recording() {
                fennec_http::trace::attr("fennec.node", to.clone());
            }
            let sent = Instant::now();
            let forwarding = forward_span(req, &to, &addr);
            let sending = match &routers {
                None => self.pool.send_held(
                    &addr,
                    req.method.name(),
                    target,
                    &headers,
                    &req.body,
                    left,
                    watch,
                    flying,
                ),
                Some((region, routers)) => {
                    self.relay_send(region, routers, req, &headers, left, watch, ran)
                }
            };
            match sending {
                // Under leases a promoted copy takes its tenant's writes once
                // the router's grant names the tenant there, which a failover
                // sends once every tenant of the node is promoted: until then
                // it refuses one, unrun, 503 -- and a request cut at its
                // promotion came back to it before that, every time in a test
                // of four writes. So the node is granted its list now, as a
                // create grants its node, and asked once more: the request is
                // one that may go again, and the node ran nothing. Twice
                // ([`CUT_ASKS`]), where the grant ended in time. Only a
                // cut's, onto another node than the one it was cut from: a
                // request moved back to where it was, or one whose node
                // answers 503 for its own reasons, grants nothing.
                //
                // A router following the directory that placed it -- a
                // standby, or a region's router forwarding by its copy of
                // the global one -- grants nothing: it asks the copy again,
                // the copy having run nothing, until the leading router's
                // grant reaches it, for two thirds of the lease the
                // directory records or the upstream timeout at most, and
                // while its client is there ([`Self::copy_pause`]).
                Ok(answer) => {
                    // Asked again after a grant (`None`) or a pause, or
                    // answered: anything but a cut's 503 from another node.
                    let again = match answer.status == 503 && cut && to != node && routers.is_none()
                    {
                        false => None,
                        true => match self.places_as_leader(tenant, &to) {
                            true => (asks > 0 && self.leases.is_some()).then_some(None),
                            false => self.copy_pause(tenant, &mut asking).map(Some),
                        },
                    };
                    let Some(pause) = again else {
                        let relay = routers.is_some();
                        return self.answer_out_cold(
                            req, out, arrived, peer, &to, answer, None, sent, forwarding, &home,
                            relay,
                        );
                    };
                    forwarding.error("503");
                    let _ = answer.read_body(&self.pool, head_only);
                    drop(forwarding);
                    let Some(p) = pause else {
                        asks = match self.grant_cut_onto(&to) {
                            true => asks - 1,
                            false => 0,
                        };
                        continue;
                    };
                    // A follower's pause, its client looked at meanwhile:
                    // asked again past its client's leaving, a request went
                    // to the copy every pause for as long as they ran.
                    pausing.get_or_insert_with(|| Counted::up(&self.copy_waiting));
                    match upstream::pause_watching(client_socket, p) {
                        upstream::Paused::Here => {}
                        upstream::Paused::Gone => {
                            metrics::gone(tenant_route(req), arrived.elapsed());
                            fennec_http::trace::end(499);
                            return false;
                        }
                        upstream::Paused::Ended => {
                            // The copy ran nothing; the node cut may have
                            // run it where the cut was whole, a keyed write
                            // it ran perhaps on the copy already, which its
                            // key finds. Told it ran nothing, a client would
                            // send it again under a key of its own.
                            let why = match ran {
                                true => format!(
                                    "tenant `{tenant}`'s new primary had not taken its writes \
                                     yet as this request's client ended its connection, and \
                                     a node it was cut from may have run it before the \
                                     failover: ask again with its Idempotency-Key"
                                ),
                                false => format!(
                                    "tenant `{tenant}`'s new primary had not taken its writes \
                                     yet as this request's client ended its connection: it ran \
                                     nothing, ask again"
                                ),
                            };
                            return reply(
                                out,
                                region::homed(Response::retry_after(503, &why, 1), &home),
                            );
                        }
                    }
                }
                Err(e) if upstream::client_gone(&e) => {
                    forwarding.error(e.to_string());
                    drop(forwarding);
                    metrics::gone(tenant_route(req), arrived.elapsed());
                    fennec_http::trace::end(499);
                    return false;
                }
                Err(e) if upstream::ended_by(&e).is_some() => {
                    forwarding.error(e.to_string());
                    let again = upstream::ended_by(&e).unwrap_or(upstream::Ended::Moved);
                    if tries == CUT_TRIES {
                        // The last cut judged as the loop's top judges one:
                        // a request it ended once it went out whole, which
                        // may not run twice, may have run -- the 502, never
                        // the 503 below inviting it again.
                        let replayable =
                            upstream::replayable(req.method.name(), &req.target, &headers);
                        if again == whole && !replayable {
                            drop(forwarding);
                            return reply(out, region::homed(may_have_run(&to), &home));
                        }
                        break;
                    }
                    tries += 1;
                    match again {
                        // Moved before its first byte, it wrote nothing: what
                        // it was is what it still is -- cut off `node`, its
                        // asks and pauses where they stood -- and only a try
                        // is spent. Taken for a request that was never cut,
                        // one a second failover's bucket moved went on to a
                        // copy not yet granted and passed its 503 on.
                        upstream::Ended::Moved => {}
                        // Another cut, of another copy: counted, and asked
                        // anew.
                        again => {
                            ran |= again == whole;
                            (node, ended, asks) = (to, again, CUT_ASKS);
                            (asking, pausing, counted) = (None, None, false);
                        }
                    }
                }
                Err(e) => {
                    forwarding.error(e.to_string());
                    drop(forwarding);
                    metrics::unreachable(&to);
                    // Unsent here, it may have run all the same on a node a
                    // cut ended it on, sent whole.
                    let unrun = !ran && upstream::unsent(&e);
                    return reply(out, unreached(&to, &addr, &routers, &home, &e, unrun));
                }
            }
        }
        let why = format!(
            "tenant `{tenant}` was failed over {CUT_TRIES} times while this request was out: \
             ask again"
        );
        reply(out, Response::retry_after(503, &why, 1))
    }

    /// Grants `node` its list at once for the requests a failover's cut
    /// sent there and it refused, unrun, before its grant named their
    /// tenant ([`Self::after_cut`]): one grant to a node at a time for all of
    /// them, on a thread of its own, each request waiting for it two thirds
    /// of a lease at most. A grant each was a reading of every node's list
    /// each (`primaries_read`) and N grants one after another in the node's
    /// turn; waited for on the request's own thread, a grant to a node
    /// whose turn its own failover holds held the request for as long.
    /// Waited out past the bound, the request goes again all the same, and
    /// is refused as before. Whether the grant ended in time.
    #[cold]
    #[inline(never)]
    fn grant_cut_onto(&self, node: &str) -> bool {
        let Some((leases, _)) = &self.leases else {
            return false;
        };
        // A standby grants nothing: its lists may lag the leading router's
        // ([`Self::copy_pause`]).
        if self.read_dir().following() {
            return false;
        }
        let bound = leases.term * 2 / 3;
        let slot = {
            let mut grants = self.cut_grants.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(slot) = grants.get(node) {
                Arc::clone(slot)
            } else {
                let Some(me) = self.me.upgrade() else {
                    return false;
                };
                let slot: Arc<(Mutex<bool>, std::sync::Condvar)> = Arc::default();
                let (theirs, name) = (Arc::clone(&slot), node.to_string());
                let spawned = std::thread::Builder::new()
                    .name("fennec-cut-grant".into())
                    .spawn(move || {
                        me.lease_now(&name);
                        // Gone from the map before it is told: a cut after
                        // this one grants again.
                        me.cut_grants
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .remove(&name);
                        *theirs.0.lock().unwrap_or_else(|e| e.into_inner()) = true;
                        theirs.1.notify_all();
                    });
                if let Err(e) = spawned {
                    fennec_http::log!("no thread for a grant to `{node}` after a cut: {e}");
                    return false;
                }
                grants.insert(node.to_string(), Arc::clone(&slot));
                slot
            }
        };
        let (done, told) = &*slot;
        let done = done.lock().unwrap_or_else(|e| e.into_inner());
        self.cut_waiting.fetch_add(1, Ordering::SeqCst);
        let (done, _) = told
            .wait_timeout_while(done, bound, |d| !*d)
            .unwrap_or_else(|e| e.into_inner());
        self.cut_waiting.fetch_sub(1, Ordering::SeqCst);
        *done
    }

    /// Whether this router's own directory places `tenant` on `node` and
    /// leads: its failovers and grants are this router's to make. A
    /// standby's and its copy of the global directory are a router's it
    /// follows.
    fn places_as_leader(&self, tenant: &str, node: &str) -> bool {
        let dir = self.read_dir();
        !dir.following() && dir.placement(tenant).is_some_and(|p| p.node == node)
    }

    /// How long a request a following router's cut sent to the copy
    /// promoted waits before it asks again, the copy having refused it,
    /// unrun, 503 ([`Self::after_cut`]): under leases a copy takes its
    /// tenant's writes once the leading router's grant names the tenant
    /// there, which that router sends as its failover ends, and this one
    /// may have read the failover first. `None` once it has asked for two
    /// thirds of the lease the directory placing the tenant records -- the
    /// leading router's own grant waits as long for its copies, its rounds
    /// a third of it apart -- or for `--upstream-timeout`, whichever is
    /// sooner: two thirds of the tests' hour-long lease, a request was sent
    /// again for 40 minutes. `None` too where the directory records no
    /// lease, no router having leased from it: the copy's 503, which says
    /// when to come back, is the answer then. The waits double from
    /// [`COPY_ASK_FIRST`] to a third of the lease. `asking` keeps, from the
    /// first refusal on, until when and how long the next wait is.
    ///
    /// It never grants: a grant goes from the router holding the leases,
    /// and this one's lists may lag that one's -- a list read before the
    /// failover would name the tenant on the node failed over, which, back
    /// and granted it, would take writes beside the new primary. Nor does
    /// it wait on anything it could be told by: the leading router records
    /// no grant, and the copy is the one that knows; asked again, it has
    /// run nothing until it answers otherwise.
    fn copy_pause(&self, tenant: &str, asking: &mut Option<CopyAsks>) -> Option<Duration> {
        let now = Instant::now();
        let a = match asking {
            Some(a) => a,
            None => {
                let lease = self.followed_lease(tenant)?;
                asking.insert(CopyAsks::from(now, lease, self.cfg.upstream_timeout))
            }
        };
        a.wait_at(now)
    }

    /// The lease recorded by the directory that places `tenant` for this
    /// router: its own, or its copy of the global one.
    fn followed_lease(&self, tenant: &str) -> Option<Duration> {
        {
            let dir = self.read_dir();
            if dir.placement(tenant).is_some() {
                return dir.lease_record();
            }
        }
        self.global.as_ref().and_then(|g| read(g).lease_record())
    }

    /// How many of the leasing thread's grants `node` took
    /// ([`lease::Leases::rounds`]): how a test knows a node is renewed round
    /// after round while another node, a repair or a failover hangs.
    #[doc(hidden)]
    pub fn round_grants(&self, node: &str) -> u64 {
        self.leases.as_ref().map_or(0, |(l, _)| l.rounds(node))
    }

    /// How many of the leasing thread's rounds were due a third of a lease
    /// after the one before ([`lease::Leases::rounds_on_schedule`]).
    #[doc(hidden)]
    pub fn rounds_on_schedule(&self) -> u64 {
        self.leases
            .as_ref()
            .map_or(0, |(l, _)| l.rounds_on_schedule())
    }

    /// The requests a failover's cut sent on waiting for a grant to the
    /// node they were sent to ([`Self::grant_cut_onto`]): how a test knows
    /// a request has joined a grant under way.
    #[doc(hidden)]
    pub fn cut_grants_waiting(&self) -> usize {
        self.cut_waiting.load(Ordering::SeqCst)
    }

    /// The requests a following router's cut sent to a copy that refused
    /// them, waiting between their asks ([`Self::copy_pause`]): how a test
    /// knows one is waiting, and that it has stopped.
    #[doc(hidden)]
    pub fn copy_asks_waiting(&self) -> usize {
        self.copy_waiting.load(Ordering::SeqCst)
    }

    /// Whether a directory this router reads has moved since its maps were
    /// read: its own, which a standby's follower writes, or its copy of
    /// the global one. Two reads under shared locks, as every request
    /// asked before.
    #[inline(always)]
    fn directories_stale(&self) -> bool {
        if self.read_dir().stale() {
            return true;
        }
        match &self.global {
            Some(g) => read(g).stale(),
            None => false,
        }
    }

    /// Brings the maps of the directories this router follows up to what
    /// has arrived -- its own as a standby, its copy of the global one --
    /// and ends what it had out for each tenant they show failed over off
    /// the node it was sent to ([`directory::FailedOver`]), as the router
    /// that failed it over ended its own at the promotion
    /// ([`Self::promote_on`]). A standby, and a region's router forwarding
    /// by its copy of the global directory, fail nothing over, and what
    /// they had out to a node gone with no reset waited for
    /// `--upstream-timeout` though the tenant answered on its new primary.
    /// Ended by the rules the leading router's cuts follow
    /// ([`Self::after_cut`]); only once the maps place the tenant on its
    /// new node, so a request ended reads it there, and a forward that read
    /// the maps before and goes out after finds its bucket's count moved
    /// ([`upstream::Flying`]). Only where the directory follows another
    /// router's: a leading one's own changes cut as they were made, and are
    /// in its maps already. A move ends nothing: its source still answers,
    /// and refuses its frozen writes on its own.
    ///
    /// The cuts are made before the maps are let go of, so whoever reads
    /// the maps as they now are -- a request ended, which goes where they
    /// place its tenant, or an operator asking where the tenant is -- reads
    /// them with what they ended answered or on its way: a lock held over a
    /// shutdown a request out, on a failover's rare path.
    ///
    /// Each directory is asked under its read lock first, and its write
    /// lock taken only where it moved, as each request asked before: std's
    /// lock holds new readers behind a waiting writer, so a write guard
    /// taken for nothing was every forward's `read_dir` waiting on it. Both
    /// are caught up before anything is cut, their write locks held
    /// together (this directory's first, as every reader of both takes
    /// them), and what either shows failed over is cut at once: cut a
    /// directory at a time, a request cut by the first went on and met the
    /// second's move of its bucket before its first byte.
    #[cold]
    #[inline(never)]
    fn catch_up_directories(&self) {
        // Each read guard let go of before its write guard is taken: a
        // temporary of the statement taking it is held across the take,
        // which waits for good (a debug build panics, `once`).
        let stale = self.read_dir().stale();
        let mut dir = stale.then(|| self.write_dir());
        let stale = self.global.as_ref().is_some_and(|g| read(g).stale());
        let mut global = self.global.as_ref().filter(|_| stale).map(write);
        let mut failed = Vec::new();
        if let Some(dir) = dir.as_mut().filter(|d| d.stale()) {
            match dir.refresh() {
                Ok(f) if dir.following() => failed.extend(f),
                Ok(_) => {}
                Err(e) => fennec_http::log!("could not read the directory: {e}"),
            }
        }
        if let Some(g) = global.as_mut().filter(|g| g.stale()) {
            match g.refresh() {
                Ok(f) if g.following() => failed.extend(f),
                Ok(_) => {}
                Err(e) => fennec_http::log!("could not read the global directory: {e}"),
            }
        }
        self.cut_failed_over(&failed);
    }

    /// [`Self::cut_moved`] of every tenant `failed` names, at once: every
    /// bucket of theirs moved before any connection is shut, then one look
    /// at each node's connections for all of its tenants
    /// ([`upstream::Pool::cut_all`]). A tenant at a time, a failover of a
    /// whole node read at once looked at the node's every connection for
    /// each of its tenants, the directory's write lock held throughout; a
    /// node at a time, a request cut off the first node met the second
    /// node's move of its bucket, and was taken for one never cut.
    fn cut_failed_over(&self, failed: &[directory::FailedOver]) {
        if failed.is_empty() {
            return;
        }
        let failed: Vec<(&str, &str)> = failed
            .iter()
            .map(|f| (f.addr.as_str(), f.tenant.as_str()))
            .collect();
        let cuts = self.pool.cut_all(&failed);
        metrics::cut(metrics::Cut::StreamEnded, cuts.streams as u64);
    }

    /// Ends what is out to `addr` for `tenant`, which a failover has just
    /// placed elsewhere ([`upstream::Pool::cut`]): each request whose answer
    /// has not begun is answered by what the node may have run
    /// ([`Self::after_cut`]), and each stream ends, so its client opens it
    /// again where the tenant is. A node gone with no reset -- a machine
    /// lost, a network cut -- answers nothing and closes nothing, and they
    /// waited for `--upstream-timeout` though the tenant's new primary
    /// answered: in V5's drill the writers sat idle for seconds past the
    /// failover. Its answer begun, a request is the node's: one finishing
    /// as the failover comes is answered as it would have been. Called once
    /// the directory places the tenant elsewhere, so a request cut reads
    /// the new placement, and only on a failover: a node merely suspected
    /// may be slow, its lease still running, and a write cut there would be
    /// a 502 for one that may well land, while a read would go nowhere
    /// better.
    fn cut_moved(&self, tenant: &str, addr: &str) {
        let cuts = self.pool.cut(addr, tenant);
        metrics::cut(metrics::Cut::StreamEnded, cuts.streams as u64);
    }

    /// [`Self::answer_out`] out of line, for the paths a request takes
    /// rarely -- a read replica's answer, one sent again after a failover's
    /// cut -- so one copy of it serves them, and only [`Self::forward`]
    /// holds one of its own: inlined in each, each was a copy more.
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn answer_out_cold(
        &self,
        req: &Request,
        out: &mut &Conn,
        arrived: Instant,
        peer: Option<std::net::SocketAddr>,
        node: &str,
        answer: upstream::Answer,
        read: Option<Vec<u8>>,
        sent: Instant,
        forwarding: fennec_http::trace::Span,
        home: &Option<String>,
        relay: bool,
    ) -> bool {
        self.answer_out(
            req, out, arrived, peer, node, answer, read, sent, forwarding, home, relay,
        )
    }

    /// The node's `answer` to `req`, forwarded to `node`, written to the
    /// client: its head as the router writes it, and its body -- `read`,
    /// where it was read already -- or stream. `home` the tenant's region
    /// where the request asked for it; `relay`, whether `answer` is a
    /// region's router's ([`Self::relay_send`]), which alone may say it
    /// never sent the request ([`region::UNSENT_HEADER`]): a node sent
    /// nothing on, and its mark is no one's. Inlined
    /// where it is called, so the request every client sends compiles as it
    /// did written out in [`Self::forward`].
    #[inline(always)]
    #[allow(clippy::too_many_arguments)]
    fn answer_out(
        &self,
        req: &Request,
        out: &mut &Conn,
        arrived: Instant,
        peer: Option<std::net::SocketAddr>,
        node: &str,
        answer: upstream::Answer,
        read: Option<Vec<u8>>,
        sent: Instant,
        forwarding: fennec_http::trace::Span,
        home: &Option<String>,
        relay: bool,
    ) -> bool {
        let head_only = req.method == Method::Head;
        let reply = |out: &mut &Conn, resp: Response| {
            let resp = self.cors(resp);
            metrics::counted(tenant_route(req), resp.status);
            let sent = resp.write(out, req.keep_alive, head_only).is_ok();
            metrics::timed(tenant_route(req), arrived.elapsed());
            fennec_http::trace::end(resp.status);
            sent && req.keep_alive
        };
        let status = answer.status;
        forwarding.attr("http.response.status_code", status);
        if status >= 500 {
            forwarding.error(status.to_string());
        }
        // Sized once and written into, never `format!`ed a header: grown
        // from the status line's length and a `format!` for each header the
        // node sent, it was allocated and copied again five times or so an
        // answer.
        let mut head = String::with_capacity(512);
        head.push_str("HTTP/1.1 ");
        http::push_number(&mut head, status as u64);
        head.push(' ');
        head.push_str(http::reason(status));
        head.push_str("\r\n");
        let cors = self.cfg.cors.as_deref();
        let mut verified = None;
        let mut refused_jwt = false;
        for (k, v) in &answer.headers {
            // The node answers with the id it was sent; the router's own
            // goes out in its place all the same, which a node from before
            // the ids leaves out. So do the router's CORS headers, where it
            // has its own: a page is told one rule, the one the router's
            // preflight told it. Whether the node verified a token is the
            // router's to know and no one else's. A node's mark of a
            // connection it served nothing on is about that connection, not
            // the router's (`fennec_http::accept::UNSERVED_HEADER`); its
            // word that it sent the request nowhere, a router's alone.
            if k.eq_ignore_ascii_case(fennec_http::audit::VERIFIED_HEADER) {
                verified = Some(match v.trim() {
                    "jwt" => fennec_http::audit::Kind::Jwt,
                    _ => fennec_http::audit::Kind::Token,
                });
            } else if status == 401 && k.eq_ignore_ascii_case(fennec_http::audit::REFUSED_HEADER) {
                refused_jwt = v.trim() == "jwt";
            } else if !hop_by_hop(k)
                && !k.eq_ignore_ascii_case("content-length")
                && !k.eq_ignore_ascii_case(fennec_http::request_id::HEADER)
                && !k.eq_ignore_ascii_case(region::SHARD_HEADER)
                && !k.eq_ignore_ascii_case(fennec_http::accept::UNSERVED_HEADER)
                && (relay || !k.eq_ignore_ascii_case(region::UNSENT_HEADER))
                && !(cors.is_some() && fennec_http::cors::is_cors_header(k, v))
            {
                for part in [k.as_str(), ": ", v.as_str(), "\r\n"] {
                    head.push_str(part);
                }
            }
        }
        if let Some(origin) = cors {
            fennec_http::cors::push_into(&mut head, origin);
        }
        if let Some(home) = home {
            head.push_str("Fennec-Home: ");
            head.push_str(home);
            head.push_str("\r\n");
        }
        head.push_str("Fennec-Shard: 1\r\n");
        // A token the node verified starts the client's count again -- by
        // its own address, no other -- and the node's word is the only
        // thing that does: a status says nothing of the token, and a node
        // answers a preflight, a body over its ceiling or a server asking
        // no token without looking at one. Then a refusal waits here, by
        // the client's address, before it is answered: the node waits none
        // for what the router forwards.
        // Of the kind the node names: a JWT's starts the count of refused
        // JWTs alone, and a 401 the node says was a JWT's is counted so.
        if let Some(kind) = verified {
            fennec_http::audit::verified_as(kind);
        }
        if refused_jwt {
            fennec_http::audit::refused_as(fennec_http::audit::Kind::Jwt);
        }
        // Relayed, it is the relaying router's to know, which keeps the
        // client's count.
        fennec_http::audit::push_verified(&mut head);
        // A node's one 401 to an event sent to a tenant's hook asks no
        // token: waited out here by the hooks' own count, as the node
        // waits out its own, never the tokens'; and its 2xx, an event it
        // verified, starts that count again.
        let asks = status == 401
            && (answer.headers.iter()).any(|(k, _)| k.eq_ignore_ascii_case("www-authenticate"));
        fennec_http::audit::hook_forwarded(req, status, asks, peer);
        fennec_http::audit::http(req, status, peer);
        fennec_http::request_id::with(|id| {
            head.push_str(fennec_http::request_id::HEADER);
            head.push_str(": ");
            head.push_str(id);
            head.push_str("\r\n");
        });

        if let Some(length) = answer.content_length() {
            // Read whole to go out in one `writev`, a node's answer is held
            // here once more, up to `--http-max-answer-bytes`: past it, it
            // is copied as it comes, never held whole and never refused --
            // a write's answer, which a node answers whole, is what it
            // landed, and a `/_changes` page what its cursor asked for
            // ([`Self::copy_out`]). A `HEAD` reads no body.
            if length > self.cfg.max_answer_bytes && !head_only && read.is_none() {
                let sent = (sent, forwarding);
                return self.copy_out(req, out, arrived, (answer, status), head, sent);
            }
            let body = match read.map_or_else(|| answer.read_body(&self.pool, head_only), Ok) {
                Ok(b) => b,
                Err(e) => {
                    forwarding.error(e.to_string());
                    drop(forwarding);
                    metrics::unreachable(node);
                    let broke = Response::error(502, &format!("node `{node}` broke off: {e}"));
                    return reply(out, region::homed(broke, home));
                }
            };
            drop(forwarding);
            metrics::upstream(sent.elapsed());
            // A HEAD answer states the length of the body it leaves out.
            head.push_str("Content-Length: ");
            http::push_number(
                &mut head,
                (if head_only { length } else { body.len() }) as u64,
            );
            head.push_str(match req.keep_alive {
                true => "\r\nConnection: keep-alive\r\n\r\n",
                false => "\r\nConnection: close\r\n\r\n",
            });
            // Counted before a byte of it goes out ([`metrics::counted`]).
            metrics::counted(tenant_route(req), status);
            // One `writev`: the head and the body written apart went in two
            // packets, a send more every answer through the router.
            let written = http::write_parts(out, head.as_bytes(), &body);
            metrics::timed(tenant_route(req), arrived.elapsed());
            fennec_http::trace::end(status);
            return written.is_ok() && req.keep_alive;
        }

        // Asked here alone: an answer with a length goes out by it, so none
        // of those pays for the look.
        if let Some(coding) = (answer.coding()).filter(|c| !c.eq_ignore_ascii_case("chunked")) {
            forwarding.error("transfer-encoding");
            drop(forwarding);
            metrics::unreachable(node);
            return reply(out, region::homed(in_a_coding(node, &coding), home));
        }

        // No length: a stream, or an answer a proxy in front of the node
        // put into chunks, which goes on without them. It is copied as it
        // arrives until either side ends it, and the client connection ends
        // with it; it is counted, and timed to its head.
        drop(forwarding);
        metrics::upstream(sent.elapsed());
        head.push_str("Connection: close\r\n\r\n");
        metrics::counted(tenant_route(req), status);
        let written = out.write_all(head.as_bytes());
        metrics::timed(tenant_route(req), arrived.elapsed());
        fennec_http::trace::end(status);
        // A `HEAD`'s answer ends with its head, whatever that says of a
        // body (RFC 9112 §6.3): a proxy keeps the connection it came on
        // open behind it.
        if written.is_err() || head_only {
            return false;
        }
        let _ = out.set_read_timeout(None);
        // The client watched as the node is waited for: one that closes
        // its stream is let go as it closes, and the node's connection
        // with it, the tenant's place in its quota of streams given back.
        let relayed = answer.relay(&self.pool, out);
        // The node broke off, or the client did: over TLS no
        // `close_notify` after, so the client reads the stream as cut
        // short, as it is, where the node's own end is sent as one.
        if !matches!(relayed, Ok(upstream::Relayed::Ended)) {
            // Ended before its last chunk, or in chunks that are none:
            // counted, for a plain client is told by nothing but its end.
            if (relayed.as_ref().err()).is_some_and(|e| {
                use std::io::ErrorKind::{InvalidData, UnexpectedEof};
                matches!(e.kind(), InvalidData | UnexpectedEof)
            }) {
                metrics::unreachable(node);
            }
            out.cut();
        }
        false
    }

    /// [`Self::answer_out`] of a node's answer past the router's
    /// `--http-max-answer-bytes`: its head -- `head`, the node's headers --
    /// written with the length the node gave, and its body copied as it
    /// comes, a buffer at a time, never held whole
    /// (docs/design/router.md#an-answer-held-whole). Refused instead, a
    /// write's answer told a write that landed as one the router would not
    /// pass, sent again under its key to the same refusal. Where the node
    /// breaks off, the client's connection is cut short of the length its
    /// head promised: an answer cut is the client's to see, never one
    /// believed whole, as a stream's is. The node's connection goes, never
    /// back to the pool. Cold: out of the way of every answer under it.
    #[cold]
    #[inline(never)]
    fn copy_out(
        &self,
        req: &Request,
        out: &mut &Conn,
        arrived: Instant,
        (answer, status): (upstream::Answer, u16),
        mut head: String,
        (sent, forwarding): (Instant, fennec_http::trace::Span),
    ) -> bool {
        let body = answer.body_reader();
        drop(forwarding);
        metrics::upstream(sent.elapsed());
        // Refused only with no length or its reader taken, neither of which
        // the caller lets through: the connection ends, nothing sent.
        let Ok((length, mut body)) = body else {
            return false;
        };
        head.push_str("Content-Length: ");
        http::push_number(&mut head, length);
        head.push_str(match req.keep_alive {
            true => "\r\nConnection: keep-alive\r\n\r\n",
            false => "\r\nConnection: close\r\n\r\n",
        });
        metrics::counted(tenant_route(req), status);
        let written = out.write_all(head.as_bytes());
        metrics::timed(tenant_route(req), arrived.elapsed());
        fennec_http::trace::end(status);
        if written.is_err() {
            return false;
        }
        // A quarter of a MiB a read and a write: 8 KiB, `io::copy`'s, made
        // a 64 MiB answer 8 192 writes.
        let mut buf = vec![0u8; (length as usize).min(COPY_BUFFER)];
        let mut left = length;
        while left > 0 {
            let want = buf.len().min(usize::try_from(left).unwrap_or(usize::MAX));
            let n = match std::io::Read::read(&mut body, &mut buf[..want]) {
                Ok(0) | Err(_) => break,
                Ok(n) => n,
            };
            if out.write_all(&buf[..n]).is_err() {
                return false;
            }
            left -= n as u64;
        }
        if left > 0 {
            out.cut();
            return false;
        }
        req.keep_alive
    }

    /// [`Self::forward`] of a read its client marked (`Fennec-Read:
    /// replica`): to the tenant's read replica in this router's region,
    /// where it has one ([`readers`]), and its answer written out. One the
    /// replica cannot answer -- not reached, or not by its `Fennec-After`'s
    /// wait and `--replica-timeout` past it; not caught up with its
    /// primary, or going down (503); behind the write its `Fennec-After`
    /// names past the wait (504); its file gone from the node (a 404 saying
    /// so) -- is `None`, and goes home after all, as an unmarked one does:
    /// the client is answered either way, and from no copy older than its
    /// write. A replica that did not answer is let be for a few seconds
    /// ([`readers::RESTING`]), its reads going home at once meanwhile, and
    /// one that answered 504 so for the reads sent after a position with
    /// no longer a wait. Cold: out of the way of the code every unmarked
    /// request runs.
    #[cold]
    #[inline(never)]
    fn forward_near(
        &self,
        req: &Request,
        out: &mut &Conn,
        arrived: Instant,
        peer: Option<std::net::SocketAddr>,
        relayed: Option<std::net::IpAddr>,
        tenant: &str,
    ) -> Option<bool> {
        let waits = readers::after_wait(req);
        let near = match self.reader_near(tenant) {
            Some((rnode, ..))
                if self.resting(tenant, &rnode)
                    || waits.is_some_and(|w| self.behind(tenant, &rnode, w)) =>
            {
                metrics::replica_read(metrics::ReplicaRead::Fallback);
                None
            }
            Some(near) => Some(near),
            None => {
                metrics::replica_read(metrics::ReplicaRead::Home);
                None
            }
        };
        // The router's own context goes to the node in place of the
        // client's (`Pool::send`), while it traces; a router relaying
        // names the client it was relayed for, and the one the global entry
        // named.
        let traced = fennec_http::trace::propagating();
        let client = relayed
            .or_else(fennec_http::audit::named)
            .or(peer.map(|p| p.ip()));
        if let Some((rnode, raddr, rmark)) = near {
            let named = client.map(|ip| format!("{ip} {rmark}"));
            let mut headers = forwarded_headers(req, traced, &self.cfg, relayed.is_some());
            if let Some(named) = &named {
                headers.push((fennec_http::audit::ROUTER_HEADER, named));
            }
            if fennec_http::trace::recording() {
                fennec_http::trace::attr("fennec.node", rnode.clone());
            }
            let sent = Instant::now();
            let forwarding = forward_span(req, &rnode, &raddr);
            let within = self.replica_within(req);
            match self.pool.send_within(
                &raddr,
                req.method.name(),
                &req.target,
                &headers,
                &req.body,
                within,
            ) {
                Ok(a) if a.status == 503 => {
                    forwarding.error("503");
                    metrics::replica_read(metrics::ReplicaRead::Fallback);
                }
                // Behind the position its read was sent after at the end of
                // the wait it was given: a copy following its primary waits
                // the wait out whatever the position -- it may yet be
                // pointed where that is -- so its 504 says it is behind
                // ([`Self::rest_behind`]). Asked again at each read, a
                // replica cut off from its primary held every one its whole
                // wait: each run of a live query reading near came that
                // late, for as long as the partition lasted.
                Ok(a) if a.status == 504 => {
                    forwarding.error("504");
                    if let Some(w) = waits {
                        self.rest_behind(tenant, &rnode, w);
                    }
                    metrics::replica_read(metrics::ReplicaRead::Fallback);
                }
                Ok(a) if a.status == 404 && a.header(fennec_http::ABSENT_HEADER).is_some() => {
                    forwarding.error("404");
                    self.reader_lost(tenant, &rnode);
                    metrics::replica_read(metrics::ReplicaRead::Fallback);
                }
                Ok(mut a) => {
                    // Read whole before a byte goes to the client, so one
                    // broken off goes home as one that failed its head
                    // does, where the client was answered 502. A stream
                    // has no length and is copied as it comes, its head
                    // gone on before its body: one cut short is the
                    // client's to see, as from home.
                    let body = match a.content_length() {
                        None => None,
                        // Past the ceiling: copied as it comes, never held
                        // whole, as a stream is ([`Self::copy_out`]).
                        Some(n) if n > self.cfg.max_answer_bytes => None,
                        Some(_) => match a.read_body_kept(&self.pool, req.method == Method::Head) {
                            Ok(body) => Some(body),
                            Err(e) => {
                                forwarding.error(e.to_string());
                                // Its connection let go of first: the
                                // question is the node's, on one of its own.
                                drop(a);
                                self.rest_unanswered(tenant, &rnode, &raddr);
                                metrics::replica_read(metrics::ReplicaRead::Fallback);
                                return None;
                            }
                        },
                    };
                    metrics::replica_read(metrics::ReplicaRead::Replica);
                    // A replica's region is not the tenant's: its answer
                    // names no home.
                    let home = None;
                    return Some(self.answer_out_cold(
                        req, out, arrived, peer, &rnode, a, body, sent, forwarding, &home, false,
                    ));
                }
                // Not reached, or no whole request taken: the node's.
                Err(upstream::Near::Unreached(e)) => {
                    forwarding.error(e.to_string());
                    self.rest(&rnode);
                    metrics::unreachable(&rnode);
                    metrics::replica_read(metrics::ReplicaRead::Fallback);
                }
                // Taken and not answered in time, or its connection ended:
                // this tenant's copy at once -- its read maybe slower than
                // the timeout, or its query's panic dropping that
                // connection alone; resting the node sent every tenant's
                // marked reads of it home, and one slow read every few
                // seconds kept a region's replicas unread -- and the node
                // where its `/_health`, asked on a thread of its own, goes
                // unanswered too: one that takes connections and answers
                // nothing, stopped or deadlocked
                // (`readers::rest_unanswered`).
                Err(upstream::Near::Unanswered(e)) => {
                    forwarding.error(e.to_string());
                    self.rest_unanswered(tenant, &rnode, &raddr);
                    metrics::replica_read(metrics::ReplicaRead::Fallback);
                }
            }
        }

        None
    }

    // ------------------------------------------------------------------ admin

    /// ```text
    /// GET    /_shard/nodes                     [{name, addr, region, zone}]
    /// PUT    /_shard/nodes/<n>   {addr, token, region, zone}  add or change
    ///                                       a node; its region is fixed while
    ///                                       it holds a tenant or a copy
    /// DELETE /_shard/nodes/<n>                 refused while it holds tenants
    /// GET    /_shard/tenants                   [{name, node, state, region}];
    ///                                       with ?bytes, each one's bytes on
    ///                                       its node; ?quota, its quota and
    ///                                       what it uses of it, its node's
    ///                                       word; ?region=<r>, that region's
    /// GET    /_shard/tenants/<t>               {name, node, state, region, ..}
    /// PUT    /_shard/tenants/<t> [{region, node, schema, quota}]  place and
    ///                                       create; least disk in the region
    ///                                       wins; `schema`, FennecQL text,
    ///                                       applied there and `quota` set
    ///                                       there before the tenant is answered
    /// PUT    /_shard/tenants/<t>/quota {bytes, rows, ...}  the tenant's quota
    ///                                       over its node's, kept here and sent
    ///                                       to every node holding a copy
    /// GET    /_shard/tenants/<t>/quota         the node's report: set, quota, usage
    /// PUT    /_shard/tenants/<t>/hooks/<h> {scheme, secrets, keep, tolerance,
    ///                                       key, max_body}  hook h's secrets, set
    ///                                       on the tenant's node and copied to
    ///                                       each copy a failover could promote;
    ///                                       the directory keeps names and a
    ///                                       version, never a secret: {tenant,
    ///                                       hook, version, behind}; DELETE takes
    ///                                       the hook away
    /// GET    /_shard/tenants/<t>/hooks         the node's listing, no secret in
    ///                                       it, and the copies `behind`
    /// DELETE /_shard/tenants/<t>               delete on the node, then forget:
    ///                                       no body and no query string
    /// POST   /_shard/tenants/<t>/move {to, region}  move to another node: in
    ///                                       its region, or across to the one
    ///                                       the body names
    /// PUT    /_shard/nodes/<n> {addr, token, standby}  standby: the node
    ///                                       whose --replica-of follows this
    ///                                       one, where its tenants are copied
    /// POST   /_shard/nodes/<n>/failover [{force}]  promote this node's
    ///                                       tenants on its standby -- or each
    ///                                       on its own replica -- and route
    ///                                       them there
    /// POST   /_shard/replicas                  give every tenant in no pair
    ///                                       that has no replica one
    /// PUT    /_shard/tenants/<t>/read-replicas/<r>  a read replica of the
    ///                                       tenant in region r, which marked
    ///                                       reads near r go to ([`readers`]);
    ///                                       DELETE takes it off, ?forget its
    ///                                       record alone, its node gone
    /// GET    /_shard/tenants/<t>/read-replicas  {tenant, read_replicas:
    ///                                       [{region, node, follows}], failed,
    ///                                       changing}
    /// PUT    /_shard/tenants/<t>/traces/<r>   on the global router: region r,
    ///                                       keeping its own directory, may keep
    ///                                       a read replica of the name, which
    ///                                       a create of it asks r of; its
    ///                                       router says so as it places one,
    ///                                       and DELETE as its last goes. DELETE
    ///                                       by hand lets the name be made again
    ///                                       with r gone for good: a copy left
    ///                                       there takes nothing from another
    ///                                       tenant of the name (its lineage),
    ///                                       and deletes itself
    /// POST   /_shard/placements {tenants}     {"<t>": {node, addr, region,
    ///                                       quota, lineage} | null}: where this
    ///                                       directory places each, another
    ///                                       region's router asks
    /// POST   /_shard/query {query, params, tenants | prefix, merge, column,
    ///                       partial, timeout_ms}  one read on every tenant,
    ///                                       the answers merged ([`fanout`])
    /// GET    /_shard/region                    {region, following, term,
    ///                                       history, global}: what this router
    ///                                       keeps, and the term it leases at
    /// GET    /_shard/regions                   [{name, routers, tenants}]: the
    ///                                       regions keeping their own directory
    /// PUT    /_shard/regions/<r> {routers}    region r keeps its own, kept by
    ///                                       the first router and followed by the
    ///                                       rest; DELETE once no tenant is there
    /// ```
    ///
    /// A change says what its row names and nothing else ([`read_whole`]).
    ///
    /// Where regions keep their own directory ([`region`]), a change is
    /// relayed to the router keeping the directory it touches -- a region's
    /// nodes and tenants to its router, a create, a delete and a move across
    /// regions to the global router, which asks each region for its part.
    pub fn admin(&self, req: &Request) -> Response {
        if let Some(refused) = self.refused(req) {
            return refused;
        }
        // Its body is not the object of fields the others' is: what goes
        // to the nodes stays the text it came as. A read, so a standby
        // router answers it from the placements it follows.
        if req.segments().get(1) == Some(&"query") {
            return match fanout::asked(req) {
                true => match read_whole(req, &req.segments()[1..]) {
                    Ok(()) => self.fanout(req),
                    Err(Fail(status, why)) => Response::error(status, &why),
                },
                false => Response::error(
                    405,
                    "a query across tenants is sent with POST to /_shard/query",
                ),
            };
        }
        let segs = req.segments();
        // A standby's directory is a replica's file: it takes no write of
        // its own, so a change belongs on the primary. The reads below are
        // answered from the maps the primary's writes filled.
        let writes = !matches!(
            (req.method, &segs[1..]),
            (Method::Get, ["nodes"])
                | (Method::Get, ["tenants"])
                | (Method::Get, ["tenants", _])
                | (Method::Get, ["tenants", _, "quota"])
                | (Method::Get, ["tenants", _, "hooks"])
                | (Method::Get, ["region"])
                | (Method::Get, ["regions"])
        ) && !readers::reads_only(req, &segs[1..]);
        // No route here answers a tag, so none holds by one: a tenant
        // deleted under an `If-Match` was gone whatever it named.
        if writes && conditional::asked(req) {
            return conditional::off_row(
                "If-Match and If-None-Match hold a write to one row: PATCH, PUT or DELETE \
                 /<name>/<id>, never /_shard",
            );
        }
        if writes && self.read_dir().following() {
            return Response::error(
                409,
                "this router follows another: send /_shard/ changes to the primary, \
                 or promote this one (POST /_replication/promote)",
            )
            .header(region::FOLLOWS_HEADER, "1");
        }
        // Past the standby's 409 above, whose primary may read more than
        // this router does, and before the request is relayed or a step of
        // it done.
        if let Err(Fail(status, why)) = read_whole(req, &segs[1..]) {
            return Response::error(status, &why);
        }
        // What regions keeping their own directory change: relayed to the
        // router keeping the directory it touches, or carried out here
        // across two of them ([`region`]).
        if let Some(resp) = self.regional_admin(req) {
            return resp;
        }
        let body = match body_fields(req) {
            Ok(b) => b,
            Err(e) => return Response::error(400, &e),
        };
        let result = match (req.method, &segs[1..]) {
            (Method::Get, ["nodes"]) => Ok(self.list_nodes()),
            (Method::Put, ["nodes", n]) => self.set_node(n, &body),
            (Method::Delete, ["nodes", n]) => self.remove_node(n),
            // `{"force": true}` promotes each tenant's copy whatever it
            // holds: an operator's word, in the audit log.
            (Method::Post, ["nodes", n, "failover"]) => forced(&body).and_then(|force| {
                if force {
                    fennec_http::audit::event(
                        "failover_forced",
                        &[("node", fennec_http::audit::Field::Text(n))],
                    );
                }
                self.failover_by_hand(n, force)
            }),
            (Method::Post, ["replicas"]) => Ok(self.repair()),
            (Method::Get, ["tenants"]) => Ok(self.list_tenants(req)),
            (Method::Get, ["tenants", t]) => self.show_tenant(t),
            (Method::Put, ["tenants", t]) => match quota_member(&body) {
                Ok(quota) => place_field(&body, "region").and_then(|region| {
                    let at = At {
                        node: field(&body, "node"),
                        region,
                    };
                    self.create(t, at, field(&body, "schema"), quota)
                }),
                Err(e) => Err(Fail(400, e)),
            },
            (Method::Put, ["tenants", t, "quota"]) => self.set_quota(t, &req.body),
            (Method::Get, ["tenants", t, "quota"]) => self.quota_report(t),
            (Method::Put | Method::Delete, ["tenants", t, "hooks", h]) => self.set_hook(req, t, h),
            (Method::Get, ["tenants", t, "hooks"]) => self.hooks_report(t),
            (Method::Delete, ["tenants", t]) => self.delete(t),
            (Method::Get, ["tenants", t, "read-replicas"]) => Ok(self.list_readers(t)),
            (Method::Put, ["tenants", t, "read-replicas", r]) => self.place_reader(t, r),
            (Method::Delete, ["tenants", t, "read-replicas", r]) => self.drop_reader(t, r, req),
            (Method::Put, ["tenants", t, "traces", r]) => self.set_trace(t, r),
            (Method::Delete, ["tenants", t, "traces", r]) => self.drop_trace(t, r),
            (Method::Post, ["placements"]) => Ok(self.placements(req)),
            (Method::Post, ["tenants", t, "move"]) => {
                place_field(&body, "region").and_then(|region| match field(&body, "to") {
                    None if region.is_none() => Err(Fail(
                        400,
                        "the body needs {\"to\": \"<node>\"}, {\"region\": \"<region>\"} or both"
                            .into(),
                    )),
                    to => self.relocate(t, At { node: to, region }),
                })
            }
            _ => Err(Fail(404, NO_ROUTE.into())),
        };
        result.unwrap_or_else(|Fail(status, msg)| Response::error(status, &msg))
    }

    /// The 401 a request without the router's `--token` gets, where it has
    /// one: `/_shard/`, and `/_metrics`, which names the nodes.
    fn refused(&self, req: &Request) -> Option<Response> {
        let token = self.cfg.token.as_ref()?;
        let given = req
            .header("authorization")
            .and_then(|v| v.strip_prefix("Bearer "))
            .unwrap_or("");
        if ct_eq(given.as_bytes(), token.as_bytes()) {
            fennec_http::audit::verified();
            return None;
        }
        Some(Response::error(401, "invalid or missing token").header("WWW-Authenticate", "Bearer"))
    }

    /// `GET /_metrics`: the counters ([`metrics`]), what the directory
    /// holds, and on a router replicated or following, its replication.
    fn metrics(&self, req: &Request) -> Response {
        if let Some(refused) = self.refused(req) {
            return refused;
        }
        if req.method != Method::Get && req.method != Method::Head {
            return Response::error(405, "/_metrics is read with GET");
        }
        let mut out = fennec_http::metrics::Text::new();
        fennec_http::metrics::head(&mut out);
        metrics::counters(&mut out, self.cfg.tls.as_deref());
        let seq = {
            let dir = self.read_dir();
            let (by_node, moving) = dir.load_by_node();
            out.family("fennec_router_nodes", "gauge", "Nodes in the directory.");
            out.sample("fennec_router_nodes", &[], dir.nodes().len());
            out.family(
                "fennec_router_tenants",
                "gauge",
                "Tenants placed on each node.",
            );
            for (node, n) in &by_node {
                node_sample(&mut out, "fennec_router_tenants", &dir, node, n);
            }
            out.family(
                "fennec_router_replicas",
                "gauge",
                "Tenants' replicas of their own each node holds.",
            );
            for (node, n) in dir.replicas_by_node() {
                node_sample(&mut out, "fennec_router_replicas", &dir, node, n);
            }
            out.family(
                "fennec_router_same_zone_copies",
                "gauge",
                "Tenants whose replica or standby copy is in their primary's zone, by region: a datacenter lost takes both. Placed there only where the region had no node free in another zone.",
            );
            for (region, n) in dir.same_zone_copies() {
                match region {
                    "" => out.sample("fennec_router_same_zone_copies", &[], n),
                    r => out.sample("fennec_router_same_zone_copies", &[("region", r)], n),
                }
            }
            // With `--replicas` every tenant keeps a copy; a router without
            // it keeps none of its own, and would count every tenant in no
            // pair.
            if self.cfg.replicas {
                out.family(
                    "fennec_router_tenants_unreplicated",
                    "gauge",
                    "Tenants with no copy a failover could promote -- no replica of their own, no standby on their node -- by region: an attach that failed, tried again for four minutes; a replica's node failed over; no other node in the region.",
                );
                for (region, n) in dir.uncopied() {
                    match region {
                        "" => out.sample("fennec_router_tenants_unreplicated", &[], n),
                        r => out.sample("fennec_router_tenants_unreplicated", &[("region", r)], n),
                    }
                }
            }
            out.family(
                "fennec_router_files_left",
                "gauge",
                "Files this directory's router may have left on nodes -- made, or meant to be taken off, and placed by nothing -- for an operator to look at and remove by hand: a repair's `left` names each.",
            );
            out.sample("fennec_router_files_left", &[], dir.files_left());
            out.family(
                "fennec_router_tenants_hooks_behind",
                "gauge",
                "Tenants a copy of which a failover could promote lacks the version of their webhook secrets the directory records, until the repair copies it: promoted so, its hooks answer 401.",
            );
            out.sample(
                "fennec_router_tenants_hooks_behind",
                &[],
                dir.hooks_behind(),
            );
            out.family(
                "fennec_router_tenants_moving",
                "gauge",
                "Tenants a move began on and has not recorded done: served from where they were.",
            );
            out.sample("fennec_router_tenants_moving", &[], moving);
            out.family(
                "fennec_router_tenants_unhomed",
                "gauge",
                "Tenants the global directory homes in a region whose router did not place them, or whose move across regions a router stopped at could not be finished, at the last look -- a repair, or the router's start finishing a move: every request for one homed nowhere is answered 503 as one moving, for good.",
            );
            out.sample(
                "fennec_router_tenants_unhomed",
                &[],
                self.unhomed.load(Ordering::Relaxed),
            );
            if let Some((leases, _)) = &self.leases {
                out.family(
                    "fennec_router_lease_age_seconds",
                    "gauge",
                    "Seconds since each node last took its lease: past the lease and a tenth, it is failed over.",
                );
                for (node, age, _) in leases.ages() {
                    node_sample(
                        &mut out,
                        "fennec_router_lease_age_seconds",
                        &dir,
                        &node,
                        age,
                    );
                }
                out.family(
                    "fennec_router_node_failed_over",
                    "gauge",
                    "1 for a node failed over on its own and not answering again since.",
                );
                for (node, _, lost) in leases.ages() {
                    node_sample(
                        &mut out,
                        "fennec_router_node_failed_over",
                        &dir,
                        &node,
                        lost as u8,
                    );
                }
            }
            out.family(
                "fennec_router_following",
                "gauge",
                "1 on a standby router, whose directory follows the primary's.",
            );
            out.sample("fennec_router_following", &[], dir.following() as u8);
            let db = dir.db().read().unwrap_or_else(|e| e.into_inner());
            db.change_seq()
        };
        if let Some(repl) = &self.repl {
            repl.metrics(&mut out, seq);
        }
        Response {
            status: 200,
            body: out.finish().into_bytes(),
            content_type: "text/plain; version=0.0.4; charset=utf-8",
            extra: Vec::new(),
            seq: None,
            history: None,
            version: None,
            no_transform: false,
            vary_encoding: false,
        }
    }

    fn list_nodes(&self) -> Response {
        let dir = self.read_dir();
        let items: Vec<String> = dir
            .nodes()
            .iter()
            .map(|(name, n)| {
                let mut item = format!("{{\"name\":{},\"addr\":{}", quote(name), quote(&n.addr));
                for (key, value) in [
                    ("region", n.region.as_str()),
                    ("zone", n.zone.as_str()),
                    ("standby", dir.standby(name).unwrap_or("")),
                ] {
                    if !value.is_empty() {
                        item.push_str(&format!(",\"{key}\":{}", quote(value)));
                    }
                }
                item.push('}');
                item
            })
            .collect();
        Response::json(200, format!("[{}]", items.join(",")))
    }

    /// `GET /_shard/tenants/<t>`: where the tenant lives -- its node, state
    /// and region, and the node holding its copy, a replica of its own or
    /// its node's standby.
    fn show_tenant(&self, tenant: &str) -> Outcome<Response> {
        let dir = self.read_dir();
        let p = dir
            .placement(tenant)
            .ok_or_else(|| Fail(404, format!("no tenant `{tenant}` in the directory")))?;
        let mut item = format!(
            "{{\"name\":{},\"node\":{},\"state\":\"{}\"",
            quote(tenant),
            quote(&p.node),
            if p.state == State::Moving {
                "moving"
            } else {
                "active"
            }
        );
        let zone = dir.node(&p.node).map_or("", |n| n.zone.as_str());
        for (key, value) in [
            ("region", dir.region_of(&p.node)),
            ("zone", zone),
            ("replica", dir.replica(tenant).unwrap_or("")),
            ("standby", dir.standby(&p.node).unwrap_or("")),
        ] {
            if !value.is_empty() {
                item.push_str(&format!(",\"{key}\":{}", quote(value)));
            }
        }
        if let Some(c) = dir.copy_of(tenant) {
            if dir.same_zone(&p.node, c) {
                item.push_str(",\"same_zone\":true");
            }
        }
        item.push('}');
        Ok(Response::json(200, item))
    }

    /// The directory's tenants; with `?bytes`, each with the bytes it holds
    /// on its node (`/_admin/sizes`, asked once a node with no lock held),
    /// which the studio's list of tenants shows. A node that does not
    /// answer leaves its tenants without a size rather than failing the list.
    fn list_tenants(&self, req: &Request) -> Response {
        let sized = req.query.iter().any(|(k, _)| k == "bytes");
        let quotas = req.query.iter().any(|(k, _)| k == "quota");
        // `?region=<r>`: that region's tenants alone; `?region=` the unnamed
        // region's.
        let region = req
            .query
            .iter()
            .find(|(k, _)| k == "region")
            .map(|(_, v)| v.as_str());
        let (tenants, nodes) = {
            let dir = self.read_dir();
            let mut tenants: Vec<(String, String, bool, Option<String>, String)> = dir
                .tenants()
                .iter()
                .filter(|(_, p)| region.is_none_or(|r| dir.region_of(&p.node) == r))
                .map(|(name, p)| {
                    (
                        name.clone(),
                        p.node.clone(),
                        p.state == State::Moving,
                        dir.replica(name).map(str::to_string),
                        dir.region_of(&p.node).to_string(),
                    )
                })
                .collect();
            // The tenants at home in a region keeping its own directory,
            // with no node: their region's router places them, and answers
            // `GET /_shard/tenants/<t>` for them.
            let homes = dir.homes();
            if !homes.is_empty() {
                tenants.extend(
                    homes
                        .into_iter()
                        .filter(|(_, r)| region.is_none_or(|want| want == r))
                        .map(|(name, r)| (name, String::new(), false, None, r)),
                );
                tenants.sort_by(|a, b| a.0.cmp(&b.0));
            }
            let nodes: Vec<(String, Node)> = match sized || quotas {
                true => dir
                    .nodes()
                    .iter()
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect(),
                false => Vec::new(),
            };
            (tenants, nodes)
        };
        let mut sizes: Vec<(String, String, i64)> = Vec::new();
        // `?quota`: each tenant's quota and what it uses of it, as its node
        // reports them (`/_admin/quotas`), which the studio shows beside
        // its size.
        let mut used: Vec<(String, String, String)> = Vec::new();
        for (node, n) in nodes.iter().filter(|_| quotas) {
            let Ok((200, body)) = self
                .pool
                .call(&n.addr, "GET", "/_admin/quotas", &n.token, b"")
            else {
                continue;
            };
            let Ok(reports) = fennec_core::json::parse_documents(&String::from_utf8_lossy(&body))
            else {
                continue;
            };
            for r in reports {
                let get = |k: &str| r.iter().find(|(f, _)| f == k).map(|(_, v)| v);
                let (Some(Value::Text(t)), Some(q), Some(u)) =
                    (get("tenant"), get("quota"), get("usage"))
                else {
                    continue;
                };
                let mut out = String::from(",\"quota\":");
                fennec_core::json::value_into(&mut out, q);
                out.push_str(",\"usage\":");
                fennec_core::json::value_into(&mut out, u);
                used.push((node.clone(), t.clone(), out));
            }
        }
        for (node, n) in nodes.iter().filter(|_| sized) {
            let Ok((200, body)) = self
                .pool
                .call(&n.addr, "GET", "/_admin/sizes", &n.token, b"")
            else {
                continue;
            };
            let Ok(fields) = fennec_core::json::parse_object(&String::from_utf8_lossy(&body))
            else {
                continue;
            };
            for (t, v) in fields {
                if let Value::Int(b) = v {
                    sizes.push((node.clone(), t, b));
                }
            }
        }
        let items: Vec<String> = tenants
            .iter()
            .map(|(name, node, moving, replica, region)| {
                let region = match region.as_str() {
                    "" => String::new(),
                    r => format!(",\"region\":{}", quote(r)),
                };
                let replica = match replica {
                    Some(r) => format!(",\"replica\":{}", quote(r)),
                    None => String::new(),
                };
                let bytes = sizes
                    .iter()
                    .find(|(n, t, _)| n == node && t == name)
                    .map(|(_, _, b)| format!(",\"bytes\":{b}"))
                    .unwrap_or_default();
                let quota = used
                    .iter()
                    .find(|(n, t, _)| n == node && t == name)
                    .map(|(_, _, q)| q.as_str())
                    .unwrap_or_default();
                if node.is_empty() {
                    return format!("{{\"name\":{},\"state\":\"active\"{region}}}", quote(name));
                }
                format!(
                    "{{\"name\":{},\"node\":{},\"state\":\"{}\"{region}{replica}{bytes}{quota}}}",
                    quote(name),
                    quote(node),
                    if *moving { "moving" } else { "active" }
                )
            })
            .collect();
        Response::json(200, format!("[{}]", items.join(",")))
    }

    fn set_node(&self, name: &str, body: &[(String, Value)]) -> Outcome<Response> {
        if !fennec_http::tenants::shaped(name) {
            return Err(Fail(
                400,
                format!(
                    "invalid node name `{name}`: [a-z0-9_-], 1 to {} characters",
                    fennec_http::tenants::MAX_NAME
                ),
            ));
        }
        let (Some(addr), Some(token)) = (field(body, "addr"), field(body, "token")) else {
            return Err(Fail(
                400,
                "the body needs {\"addr\": .., \"token\": ..}".into(),
            ));
        };
        // The entry's token is in a Worker's secrets: as a node's admin
        // token it would reach `/_admin/` there, every tenant's file.
        let entry = self.cfg.entry_token.as_deref();
        if entry.is_some_and(|e| ct_eq(e.as_bytes(), token.as_bytes())) {
            return Err(Fail(
                400,
                "the node's admin token is this router's --entry-token, which the global \
                 entry's Worker holds: give the node one of its own"
                    .into(),
            ));
        }
        let addr = node_addr(addr).map_err(|e| Fail(400, e))?;
        let addr = addr.as_str();
        let (region, zone) = (place_field(body, "region")?, place_field(body, "zone")?);
        let mut node = Node {
            addr: addr.into(),
            token: token.into(),
            ..Node::default()
        };
        let standby = field(body, "standby").map(str::to_string);
        if let Some(s) = &standby {
            if s == name {
                return Err(Fail(400, "a node cannot be its own standby".into()));
            }
            if self.read_dir().node(s).is_none() {
                return Err(Fail(404, format!("no node `{s}` to be the standby")));
            }
        }
        // A node is checked before it is recorded: an address or token that
        // does not work would otherwise surface on the first placement.
        // Its answer says whether it asks a data token -- a node from before
        // says nothing, and its `/_whoami` is asked -- which a router
        // listening past loopback asks before it forwards to it, and says
        // in its log where it does not ([`Self::open_node`]).
        let (status, stats) = self
            .pool
            .call(&node.addr, "GET", "/_admin/stats", &node.token, b"")
            .map_err(|e| Fail(502, format!("{addr} did not answer: {e}")))?;
        if status != 200 {
            return Err(Fail(
                502,
                format!("{addr} refused its admin token ({status})"),
            ));
        }
        let word = self.word_of(addr, &stats);
        self.note_word(addr, &self.marked(&node), word);
        let mut dir = self.write_dir();
        // A region or a zone left out is the one recorded: a node given a
        // new token keeps where it is.
        let was = dir.node(name).cloned();
        node.region = region.map_or_else(
            || was.as_ref().map(|w| w.region.clone()).unwrap_or_default(),
            str::to_string,
        );
        node.zone = zone.map_or_else(
            || was.as_ref().map(|w| w.zone.clone()).unwrap_or_default(),
            str::to_string,
        );
        // A region's router keeps its own region's nodes, a node named
        // without one among them; the global router none of a region
        // keeping its own directory ([`region`]).
        match &self.cfg.region {
            Some(own) if region.is_none() && was.is_none() => node.region = own.clone(),
            Some(own) if node.region != *own => {
                return Err(Fail(
                    409,
                    format!(
                        "this router keeps {}'s directory: a node of {} is recorded by that \
                         region's router, or the global one",
                        region_name(own),
                        region_name(&node.region)
                    ),
                ))
            }
            None if dir.routers(&node.region).is_some() => {
                return Err(Fail(
                    409,
                    format!(
                        "{} keeps its own directory: its nodes are recorded by its router",
                        region_name(&node.region)
                    ),
                ))
            }
            _ => {}
        }
        if let Some(w) = was.as_ref().filter(|w| w.region != node.region) {
            if dir.holds(name) {
                return Err(Fail(
                    409,
                    format!(
                        "node `{name}` holds tenants or their copies in {}: its region \
                         changes once they are moved off it and it is in no pair",
                        region_name(&w.region)
                    ),
                ));
            }
        }
        if let Some(s) = &standby {
            // A failover promotes a node's tenants on its standby: in
            // another region, it would carry them out of theirs.
            let theirs = dir.region_of(s);
            if theirs != node.region {
                return Err(Fail(
                    409,
                    format!(
                        "`{s}` is in {}, `{name}` in {}: a standby is kept in its node's \
                         region",
                        region_name(theirs),
                        region_name(&node.region)
                    ),
                ));
            }
        }
        dir.set_node(name, node).map_err(internal)?;
        if let Some(s) = &standby {
            dir.set_standby(name, Some(s)).map_err(internal)?;
            if dir.same_zone(name, s) {
                fennec_http::log!(
                    "node `{name}`'s standby `{s}` is in its zone `{}`: a datacenter lost \
                     takes both",
                    dir.node(name).map_or("", |n| n.zone.as_str())
                );
            }
        }
        let placed: Vec<String> = dir
            .tenants()
            .into_iter()
            .filter(|(_, p)| p.node == name)
            .map(|(t, _)| t)
            .collect();
        drop(dir);
        // The standby gets a following copy of every tenant already here: a
        // pair recorded after the tenants were placed -- a node rejoining as
        // the standby of the one its tenants failed over to -- copied
        // nothing over, and a rejoined node's own files, primaries' files,
        // took no write from anyone.
        //
        // Each under the tenant's claim, which a failover promotes under: a
        // follow sent beside a failover of this node landed after its
        // promotion of the same copy, and the tenant, placed there now,
        // followed its old primary again, refusing every write. One another
        // operation holds is named unfollowed and followed once that lets
        // it go ([`Self::follow_once_free`]); one it took off this node
        // meanwhile is no copy of this pair's to follow.
        let (mut unfollowed, mut held) = (Vec::new(), Vec::new());
        if standby.is_some() {
            for t in placed {
                let Some(why) = self.follow_on_standby(name, &t) else {
                    fennec_http::log!(
                        "tenant `{t}` has no replica yet: another operation on it is in \
                         progress; it is followed once that is over"
                    );
                    unfollowed.push(quote(&t));
                    held.push(t);
                    continue;
                };
                if let Some(w) = why {
                    fennec_http::log!("tenant `{t}` has no replica yet: {w}");
                    unfollowed.push(quote(&t));
                }
            }
            self.follow_once_free(name, held);
        }
        Ok(Response::json(
            201,
            format!(
                "{{\"node\":{},\"unreplicated\":[{}]}}",
                quote(name),
                unfollowed.join(",")
            ),
        ))
    }

    /// The call that keeps a node's standby in step: a tenant created here
    /// is created there so the replica has a file to follow into, and one
    /// deleted here is deleted there. Returns what went wrong, if anything;
    /// a standby that is down does not stop the operation, it only leaves
    /// the tenant without a replica until someone repairs it.
    fn on_standby(&self, node: &str, method: &str, target: &str) -> Option<String> {
        let (name, n) = self.standby_of(node)?;
        // "Already as asked": a create finding the tenant there (409), a
        // delete finding it gone (404). A delete answered 409 is a tenant
        // still in use, which stays -- not one deleted.
        let done = |status: u16| {
            status < 300
                || (method == "PUT" && status == 409)
                || (method == "DELETE" && status == 404)
        };
        match self.as_holder(&n, method, target, None, b"") {
            Ok((status, _)) if done(status) => None,
            other => Some(format!("standby {}", said(&name, &other))),
        }
    }

    /// `node`'s standby, by its name, where it has one recorded.
    fn standby_of(&self, node: &str) -> Option<(String, Node)> {
        let dir = self.read_dir();
        let name = dir.standby(node)?.to_string();
        let n = dir.node(&name).cloned()?;
        Some((name, n))
    }

    /// Has the file of `tenant` on `node`'s standby follow, what went wrong,
    /// if anything: the one this directory names there by its identity, as an
    /// attach has an old primary's follow ([`Self::attach`]), since a move's
    /// source failed over since is frozen still and follows by no other
    /// means (`Tenants::follow_as`). Refused, it was no copy of the tenant's,
    /// and the pair's next failover had nothing to promote. The identity the
    /// follow gives it is recorded, for the pair recorded again.
    ///
    /// Where the file there carries another -- a router from before recorded
    /// none as it had it follow -- it is asked to as it is found, as such a
    /// router asks: its node refuses that of a frozen one.
    fn follow_copy_on_standby(&self, node: &str, tenant: &str) -> Option<String> {
        let (name, n) = self.standby_of(node)?;
        let target = format!("/_admin/tenants/{tenant}/follow");
        let follow = |body: &str| self.as_holder(&n, "POST", &target, None, body.as_bytes());
        let placed = self.read_dir().placed_instance(tenant, &name);
        let named = placed.map(|id| {
            let id = quote(&fennec_http::instance::text(id));
            follow(&format!("{{\"instances\":[{id}]}}"))
        });
        let answer = match named {
            // Another file.
            Some(Ok((409, b))) if fields_of(&b).iter().any(|(k, _)| k == "instance") => follow(""),
            Some(answer) => answer,
            None => follow(""),
        };
        let Ok((200, body)) = &answer else {
            return Some(format!("standby {}", said(&name, &answer)));
        };
        if let Some(&id) = instances_at(&fields_of(body)).first() {
            if let Err(e) = self.write_dir().note_placed(tenant, &name, Some(id), None) {
                fennec_http::log!("tenant `{tenant}`'s copy on `{name}` went unnoted: {e}");
            }
        }
        None
    }

    /// Sends `node`'s standby a following copy of `tenant` under the
    /// tenant's claim ([`Self::set_node`]): `None` where another operation
    /// holds it, else what went wrong, if anything -- nothing sent for a
    /// tenant placed elsewhere since.
    fn follow_on_standby(&self, node: &str, tenant: &str) -> Option<Option<String>> {
        let _claim = self.claim(tenant).ok()?;
        if self
            .read_dir()
            .placement(tenant)
            .is_none_or(|p| p.node != node)
        {
            return Some(None);
        }
        let base = format!("/_admin/tenants/{tenant}");
        Some(
            self.on_standby(node, "PUT", &base)
                .or_else(|| self.follow_copy_on_standby(node, tenant))
                .or_else(|| self.sidecars_on_standby(tenant, node)),
        )
    }

    /// Follows on `node`'s standby each tenant [`Self::set_node`] found held
    /// by another operation -- a failover, a move, a quota or a hook secret
    /// being set, a repair -- once that lets it go, if it is still the
    /// node's. Left to the pair recorded again, one a quota set held stayed
    /// its old primary's file, no copy a failover could promote, which
    /// `fennec_router_tenants_unreplicated` counted as the standby's.
    /// Waited for as [`Self::fail_over_held`] waits, given up after
    /// [`HELD_WAIT`], holding the router weakly: one let go sends nothing.
    fn follow_once_free(&self, node: &str, mut held: Vec<String>) {
        if held.is_empty() {
            return;
        }
        let (me, at) = (self.me.clone(), node.to_string());
        let until = Instant::now() + HELD_WAIT;
        let spawned = std::thread::Builder::new()
            .name("fennec-follow".into())
            .spawn(move || {
                while let Some(router) = me.upgrade() {
                    if Instant::now() > until || router.read_dir().following() {
                        for t in &held {
                            fennec_http::log!(
                                "tenant `{t}` has no replica: held past the wait, or this \
                                 router follows another now; PUT /_shard/nodes/{at} again"
                            );
                        }
                        return;
                    }
                    {
                        let busy = router.busy.lock().unwrap_or_else(|e| e.into_inner());
                        if held.iter().all(|t| busy.contains_key(t)) {
                            let _ = router.freed.wait_timeout(busy, Duration::from_millis(100));
                        }
                    }
                    held.retain(|t| {
                        let why = router.follow_on_standby(&at, t);
                        if let Some(Some(w)) = &why {
                            fennec_http::log!("tenant `{t}` has no replica yet: {w}");
                        }
                        why.is_none()
                    });
                    if held.is_empty() {
                        return;
                    }
                }
            });
        if let Err(e) = spawned {
            fennec_http::log!(
                "no thread to follow the tenants held on `{node}`'s standby: {e}; PUT \
                 /_shard/nodes/{node} again once they are let go"
            );
        }
    }

    /// Where a tenant on `primary` would keep its replica: the node holding
    /// the fewest of `primary`'s replicas, then the fewest tenants and
    /// replicas, besides `primary` and those in a pair -- a standby's files
    /// follow its node's, and a paired node's tenants are replicated by its
    /// standby. Fewest overall alone had every tenant of one node follow on
    /// the same other: a tie went by name each time, and a failover of the
    /// node put all its tenants there. Among `holding`, the nodes with a
    /// copy of the tenant already, first: a copy there is one noted as left
    /// under an identity -- any other is `kept` ([`Self::place_replica`]) --
    /// which the attach has its node take back, so nothing is left behind
    /// there.
    ///
    /// Only a node of `primary`'s region: a failover promotes the replica,
    /// and one in another region would carry the tenant out of its own. And
    /// a node of another zone before all of that, where the region has one
    /// free: a datacenter lost would take a replica in the primary's zone
    /// with it, which is worth more than a copy already there or an even
    /// spread. A zone not named is ranked between, neither known to be
    /// another nor the same.
    ///
    /// `answering`, where given, are the nodes that answered a repair's
    /// look: one that did not is no place for a replica, which would follow
    /// nothing from there -- and a try at it, each a call bounded by the
    /// upstream timeout, would be tried again by the repair after for as
    /// long as the node stays silent, the tenant without a copy meanwhile.
    /// `kept`, nodes holding a file of the tenant an operator is to judge,
    /// are none either.
    fn replica_node(
        &self,
        primary: &str,
        holding: &[String],
        answering: Option<&[String]>,
        kept: &[String],
    ) -> Option<String> {
        let dir = self.read_dir();
        let (tenants, _) = dir.load_by_node();
        let replicas = dir.replicas_by_node();
        let from = dir.replicas_from(primary);
        let region = dir.region_of(primary);
        let zone = dir.node(primary).map_or("", |n| n.zone.as_str());
        let held = |n: &str| tenants.get(n).unwrap_or(&0) + replicas.get(n).unwrap_or(&0);
        let free = |n: &&String| {
            n.as_str() != primary
                && dir.region_of(n) == region
                && dir.standby(n).is_none()
                && !dir.is_standby(n)
                && answering.is_none_or(|a| a.contains(n))
                && !kept.contains(n)
        };
        let apart = |n: &str| match (zone, dir.node(n).map_or("", |n| n.zone.as_str())) {
            ("", _) | (_, "") => 1,
            (a, b) if a != b => 0,
            _ => 2,
        };
        dir.nodes()
            .keys()
            .filter(free)
            .min_by_key(|n| {
                (
                    apart(n),
                    !holding.contains(n),
                    *from.get(n.as_str()).unwrap_or(&0),
                    held(n),
                    n.to_string(),
                )
            })
            .cloned()
    }

    /// Gives `tenant`, on `primary`, a replica on `on`: the tenant created
    /// there and made to follow `primary`. Recorded once it follows, not
    /// before.
    ///
    /// Where it fails once its `PUT` may have made a file, the file is
    /// noted as left on `on` ([`Self::left_on`]) -- made there (201, or
    /// unanswered) -- under the identity the router proposed for it, which
    /// its follow proposes again and the node keeps only on a file carrying
    /// it as the follow begins: the follow may have landed after the router
    /// gave it up -- a node's rename of `.follows` took 13.3 s under load,
    /// past the deploy kit's 10 s -- and the copy follows `primary`
    /// unrecorded. The repair that tries again comes to that node first
    /// among those of the zone it would pick ([`Self::replica_node`]), and
    /// the node takes the copy back for a new one where it is the one left
    /// ([`Self::reclaim_noted`]).
    ///
    /// A file found there (409) -- but the tenant's replica the directory
    /// records there, which a move has follow the tenant's new node -- is
    /// never written over unjudged: taken back
    /// first only where it is one this router left, the node judging, as a
    /// move's target is ([`Self::clear_target`]); any other -- noted by no
    /// row, or one its node cannot vouch for -- fails the attach, noted for
    /// an operator, the node kept out of the tries after. Followed as found,
    /// a router promoted behind its primary wrote the image of the tenant's
    /// primary as it knew it over a live primary there, #371's loss.
    fn attach(&self, tenant: &str, primary: &str, on: &str) -> std::result::Result<(), String> {
        let (p, r) = {
            let dir = self.read_dir();
            let node = |n: &str| dir.node(n).cloned().ok_or(format!("no node `{n}`"));
            (node(primary)?, node(on)?)
        };
        let base = format!("/_admin/tenants/{tenant}");
        let left = |how: &str, ids: &[u64], why: String| {
            self.left_on(
                tenant,
                on,
                &format!("{how} by an attach of its replica that failed: {why}"),
                ids,
            );
            why
        };
        // The tenant's replica there already, which a move has follow its
        // new primary from where it stands: the copy the directory records.
        let recorded = self.read_dir().replica(tenant) == Some(on);
        // One identity for the file the attach makes or adopts, its `PUT`'s
        // and its follow's: unanswered, it is what the router knows.
        let made = fennec_http::replication::fresh_id();
        // The follow, naming the identities the file must carry where there
        // are any to name (`"instances"`): the node judges under its slot,
        // so one landing late on a file made there since is refused.
        let follow = format!("{base}/follow");
        let follow_over = |named: &[u64]| {
            let mut body = format!("{{\"from\":{}", quote(&fennec_http::dial::url_of(&p.addr)));
            if !named.is_empty() {
                let ids: Vec<String> = named
                    .iter()
                    .map(|&id| quote(&fennec_http::instance::text(id)))
                    .collect();
                body.push_str(&format!(",\"instances\":[{}]", ids.join(",")));
            }
            body.push('}');
            self.as_holder(&r, "POST", &follow, Some(made), body.as_bytes())
        };
        let mut answer = self.as_holder(&r, "PUT", &base, Some(made), b"");
        // A file found there that this router placed -- an old primary back
        // from a failover -- follows where its node finds it still carrying
        // the identity recorded for it (`placed_instance`); any other is
        // judged as a move's target is.
        let mut adopted = None;
        if matches!(answer, Ok((409, _))) && !recorded {
            let placed = self.read_dir().placed_instance(tenant, on);
            if let Some(id) = placed {
                match follow_over(&[id]) {
                    Ok((200, body)) => adopted = Some(instances_at(&fields_of(&body))),
                    // Another file: judged below.
                    Ok((409, b)) if fields_of(&b).iter().any(|(k, _)| k == "instance") => {}
                    // It may have followed, under the proposal.
                    Err(e) => {
                        let why = format!("`{on}` did not answer: {e}");
                        return Err(left("found there", &[id, made], why));
                    }
                    refused => return Err(said(on, &refused)),
                }
            }
            if adopted.is_none() {
                self.clear_target(tenant, on, "an attach of its replica")
                    .map_err(|Fail(_, why)| why)?;
                answer = self.as_holder(&r, "PUT", &base, Some(made), b"");
            }
        }
        let (how, ids) = match adopted {
            Some(ids) => ("found there", ids),
            None => {
                // What the `PUT` did: a file made, carrying what the node
                // said, or the recorded copy found. A 409 again is a file
                // come since, which the next try judges.
                let (how, ids) = match answer {
                    Ok((201, body)) => ("made", instances_at(&fields_of(&body))),
                    // The recorded copy, named by the identity recorded for
                    // it: a promotion since -- by a router this one lags --
                    // minted that file another, so the node refuses the
                    // follow rather than write over a live primary.
                    Ok((409, _)) if recorded => (
                        "found there",
                        self.read_dir()
                            .placed_instance(tenant, on)
                            .into_iter()
                            .collect(),
                    ),
                    Ok((status, body)) => {
                        return Err(format!("`{on}` answered {status}: {}", words(&body)))
                    }
                    Err(e) => {
                        return Err(left(
                            "perhaps made",
                            &[made],
                            format!("`{on}` did not answer: {e}"),
                        ))
                    }
                };
                match follow_over(&ids) {
                    Ok((200, body)) => (how, instances_at(&fields_of(&body))),
                    Ok((status, body)) => {
                        let why = format!("`{on}` answered {status}: {}", words(&body));
                        return Err(left(how, &ids, why));
                    }
                    Err(e) => return Err(left(how, &ids, format!("`{on}` did not answer: {e}"))),
                }
            }
        };
        // Its quota, so a failover onto it finds the tenant held as it was.
        if let Some(w) = self.send_quota(tenant, on) {
            return Err(left(how, &ids, w));
        }
        // Its hook secrets, which its follow put away: a copy that does
        // not take them is noted behind, and copied them again by the
        // repair, its attach standing.
        if let Some(w) = self.send_hooks(tenant, on) {
            fennec_http::log!("tenant `{tenant}`'s copy on `{on}` lacks its hook secrets: {w}");
        }
        // The identity it carries now, which an attach finding it again --
        // its node back from a failover that promoted another -- names, and
        // its primary's, by which it is told from an old primary
        // ([`Self::take_back_copies`]).
        let mut dir = self.write_dir();
        let of = dir.placed_instance(tenant, primary);
        dir.note_placed(tenant, on, ids.first().copied(), of)
            .and_then(|_| dir.set_replica(tenant, Some(on)))
            .map_err(|e| message(&e))?;
        // Placed in its primary's zone only where the region had no node
        // free in another (`replica_node`): said here, and counted by
        // `fennec_router_same_zone_copies` for as long as it stays.
        if dir.same_zone(primary, on) {
            fennec_http::log!(
                "tenant `{tenant}`'s replica on `{on}` is in its primary's zone `{}`: {} has \
                 no node free in another, and a datacenter lost takes both",
                dir.node(on).map_or("", |n| n.zone.as_str()),
                region_name(dir.region_of(on))
            );
        }
        Ok(())
    }

    /// Takes a tenant's replica off its node and out of the directory. A
    /// node that does not answer keeps its copy, which follows nothing the
    /// router routes to; the record goes either way, and the copy is noted
    /// as left there ([`Self::left_on`]).
    fn detach(&self, tenant: &str) -> Option<String> {
        let (on, node) = {
            let dir = self.read_dir();
            let on = dir.replica(tenant)?.to_string();
            let node = dir.node(&on).cloned();
            (on, node)
        };
        let why = node.and_then(|n| {
            let target = format!("/_admin/tenants/{tenant}");
            match self.pool.call(&n.addr, "DELETE", &target, &n.token, b"") {
                Ok((204 | 404, _)) => {
                    self.forget_placed(tenant, &on);
                    None
                }
                Ok((status, body)) => Some(format!("`{on}` answered {status}: {}", words(&body))),
                Err(e) => Some(format!("`{on}` did not answer: {e}")),
            }
        });
        // Bound first: a `match`'s scrutinee lives through its arms, and
        // `left_on` writes the directory again.
        let unrecorded = self.write_dir().set_replica(tenant, None);
        match unrecorded {
            Err(e) => Some(message(&e)),
            Ok(()) => {
                if let Some(w) = &why {
                    self.left_on(
                        tenant,
                        &on,
                        &format!("a replica taken off its record that stayed on its node: {w}"),
                        &[],
                    );
                }
                why
            }
        }
    }

    /// Notes `tenant`'s file on `node` as one the router may have left
    /// there -- made and not recorded, or meant to be taken off and not --
    /// why, and the identities the node gave it as this router's calls made
    /// or changed it ([`directory::Leftover`], [`fennec_http::instance`]):
    /// every repair names it under `left`, `fennec_router_files_left`
    /// counts it, and a repair's look has its node take it back where it
    /// still carries one of them ([`Self::reclaim`]). Unnoted, a create
    /// taken back left an orphan that every create of the name on that node
    /// met as 409, and a deleted tenant's copy stayed for good, both
    /// unsaid.
    ///
    /// Only an identity tells the file the router left from a later one at
    /// the place: a move undone, its `DELETE` refused, noted the target's
    /// copy, the tenant was moved back onto that node later, and a standby
    /// router promoted behind its primary took the tenant's one file back,
    /// lineage and change the same; on nodes without `--replication-token`
    /// every lineage is none, and a tenant made again there went as a file
    /// of no write. With no identity -- its node from before them, or a
    /// file the router learned none of -- it is reported alone, for an
    /// operator.
    fn left_on(&self, tenant: &str, node: &str, why: &str, instances: &[u64]) {
        if let Err(e) = self.write_dir().note_leftover(tenant, node, why, instances) {
            fennec_http::log!("tenant `{tenant}`'s file left on `{node}` went unnoted: {e}");
        }
    }

    /// Takes `tenant`'s file back off `node` as its create, or a move onto
    /// the node, is undone -- at once, in the operation that made it, as a
    /// tenant is there with its schema or not at all -- or, where the node
    /// does not take the `DELETE`, notes it as left there under `instances`,
    /// those its node answered the call that made it with, `what` the
    /// router was undoing ([`Self::left_on`]).
    fn take_back(&self, tenant: &str, node: &str, what: &str, instances: &[u64]) {
        let Ok(n) = self.node(node) else {
            return;
        };
        let target = format!("/_admin/tenants/{tenant}");
        let gone = self.pool.call(&n.addr, "DELETE", &target, &n.token, b"");
        if matches!(gone, Ok((204 | 404, _))) {
            return;
        }
        let why = said(node, &gone);
        fennec_http::log!(
            "tenant `{tenant}`'s file stayed on `{node}` as the router took it back ({why}): \
             noted as left there"
        );
        self.left_on(
            tenant,
            node,
            &format!("{what}, its file not taken back: {why}"),
            instances,
        );
    }

    /// Has `node` take back `tenant`'s file, where it still carries one of
    /// `instances` ([`fennec_http::tenants::Tenants::reclaim`]): the node
    /// judges, under its registry's lock and once what holds the file has
    /// let go, so neither a later file at the place nor this one made
    /// something since -- moved back, made again, followed, promoted -- is
    /// taken. Only a 200 is the file gone: a node from before identities
    /// answers 404 here, and keeps it.
    fn reclaim(&self, tenant: &str, node: &str, instances: &[u64]) -> Reclaimed {
        let Ok(n) = self.node(node) else {
            return Reclaimed::Kept(format!("no node `{node}`"));
        };
        let named: Vec<String> = instances
            .iter()
            .map(|&id| quote(&fennec_http::instance::text(id)))
            .collect();
        let body = format!("{{\"instances\":[{}]}}", named.join(","));
        let target = format!("/_admin/tenants/{tenant}/reclaim");
        let answer = self.as_holder(&n, "POST", &target, None, body.as_bytes());
        if let Some(wait) = named_wait(&answer) {
            return Reclaimed::Later(wait, said(node, &answer));
        }
        match &answer {
            Ok((200, _)) => {
                self.forget_placed(tenant, node);
                Reclaimed::Gone
            }
            // The node's judgment, naming what the file carries: another
            // file, or one it cannot vouch for (`null`).
            Ok((409, b)) if fields_of(b).iter().any(|(k, _)| k == "instance") => {
                Reclaimed::Other(said(node, &answer))
            }
            _ => Reclaimed::Kept(said(node, &answer)),
        }
    }

    /// Forgets that the directory names a file of `tenant` on `node`, which
    /// said it holds none now: its `DELETE` answered 204 or 404, or its
    /// take-back 200. Named still, a delete of the tenant while that node is
    /// down waited for it and noted a file that is not there.
    pub(crate) fn forget_placed(&self, tenant: &str, node: &str) {
        if let Err(e) = self.write_dir().forget_placed(tenant, node) {
            fennec_http::log!("tenant `{tenant}`'s file on `{node}`, gone, stays recorded: {e}");
        }
    }

    /// A move's install, or an attach's `PUT` (`by`), found a file of
    /// `tenant` on `to` (409). Deleted unjudged by a move, or followed as
    /// found by an attach, it was the tenant's live file where a router
    /// promoted behind its primary placed the tenant or its replica there
    /// again -- the primary had moved it there and written. Taken back only
    /// where it is a file this router left there, the node judging
    /// ([`Self::reclaim_noted`]); any other -- one a move that died before
    /// its flip left, an old primary a failover took the tenant off, or one
    /// no row of this router's names -- is kept, reported for an operator,
    /// and the call fails.
    ///
    /// A node that says to come back -- an install of the name under way
    /// there, which may be the very file noted, its answer lost -- is asked
    /// again after its wait ([`ComeBack`]), the note kept meanwhile.
    pub(crate) fn clear_target(&self, tenant: &str, to: &str, by: &str) -> Outcome<()> {
        let mut asks = ComeBack::new();
        let mut judged = self.reclaim_noted(tenant, to);
        while let Reclaimed::Later(wait, _) = &judged {
            if !self.come_back(&mut asks, Some(*wait)) {
                break;
            }
            judged = self.reclaim_noted(tenant, to);
        }
        match judged {
            Reclaimed::Gone => Ok(()),
            Reclaimed::Unnoted => {
                self.left_on(
                    tenant,
                    to,
                    &format!(
                        "a file found there by {by}, which the router did not note: its node \
                         cannot tell it from a later one"
                    ),
                    &[],
                );
                Err(Fail(
                    409,
                    format!(
                        "`{to}` holds a file of `{tenant}` this router did not leave there: noted \
                         for an operator, never written over"
                    ),
                ))
            }
            Reclaimed::Other(why) | Reclaimed::Kept(why) => Err(Fail(
                409,
                format!("`{to}` holds a file of `{tenant}` noted as left there, kept: {why}"),
            )),
            Reclaimed::Later(_, why) => Err(Fail(
                409,
                format!(
                    "`{to}` did not judge the file of `{tenant}` noted as left there within \
                     --upstream-timeout, kept: {why}"
                ),
            )),
        }
    }

    /// Waits out a node's 503 naming its wait, `named`, within
    /// [`ComeBack`]'s bounds: whether to ask again. Under the operation's
    /// claim of its tenant, never a lock.
    fn come_back(&self, asks: &mut ComeBack, named: Option<Duration>) -> bool {
        let now = Instant::now();
        match named.and_then(|n| asks.after(n, now, self.cfg.upstream_timeout)) {
            Some(wait) => {
                std::thread::sleep(wait);
                true
            }
            None => false,
        }
    }

    /// [`Self::reclaim`] of the file noted as left on `node`, under the
    /// identities it was noted with: forgotten where it went; noted again
    /// without them where the node holds another file there, which no
    /// identity it was noted under takes back now -- an attach or a move
    /// never writes over one this router cannot account for, and an
    /// operator judges it. Asked under the tenant's claim, a call to the
    /// node with no lock held.
    fn reclaim_noted(&self, tenant: &str, node: &str) -> Reclaimed {
        let noted = match self.read_dir().leftover(tenant, node) {
            Ok(Some(l)) => l,
            Ok(None) => return Reclaimed::Unnoted,
            Err(e) => return Reclaimed::Kept(message(&e)),
        };
        if noted.instances.is_empty() {
            return Reclaimed::Kept(format!(
                "it is noted as left there with no identity to take it back by: {}",
                noted.why
            ));
        }
        let got = self.reclaim(tenant, node, &noted.instances);
        match &got {
            Reclaimed::Gone => {
                let forgot = self
                    .write_dir()
                    .forget_leftover(tenant, node, Some(noted.noted));
                if let Err(e) = forgot {
                    fennec_http::log!("tenant `{tenant}`'s file on `{node}` stays noted: {e}");
                }
            }
            Reclaimed::Other(why) => {
                fennec_http::log!(
                    "tenant `{tenant}`'s file on `{node}` is not the one this router left \
                     ({why}): noted for an operator"
                );
                self.left_on(
                    tenant,
                    node,
                    &format!(
                        "{}; its node holds another file there now: {why}",
                        noted.why
                    ),
                    &[],
                );
            }
            Reclaimed::Kept(_) | Reclaimed::Later(..) | Reclaimed::Unnoted => {}
        }
        got
    }

    /// A replica for a tenant created or moved onto `primary`, where the
    /// router gives them (`--replicas`) and `primary` is in no pair: the
    /// node it went on, or why none did. One whose attach failed is tried
    /// again by a repair in a while ([`Self::try_again`]), which adopts the
    /// copy its follow may have made after all: a repair otherwise runs
    /// only when a node failed over answers again or an operator asks, and
    /// the tenant had no copy to fail over to until then.
    fn replicate(
        &self,
        tenant: &str,
        primary: &str,
    ) -> Option<std::result::Result<String, String>> {
        if !self.cfg.replicas || self.read_dir().standby(primary).is_some() {
            return None;
        }
        Some(match self.place_replica(tenant, primary, &[], None) {
            Ok(on) => Ok(on),
            Err(Unplaced::Nowhere(w)) => Err(w),
            Err(Unplaced::Failed(w)) => {
                self.try_again();
                Err(format!("{w}; a repair tries again"))
            }
        })
    }

    /// Gives `tenant` a replica on the node [`Self::replica_node`] picks:
    /// the node it went on, or why none did.
    fn place_replica(
        &self,
        tenant: &str,
        primary: &str,
        holding: &[String],
        answering: Option<&[String]>,
    ) -> std::result::Result<String, Unplaced> {
        // A node holding a file of it noted as left there with nothing to
        // take it back by is no place for it: the attach would write over a
        // file this router cannot account for, and fails ([`Self::attach`]).
        let (unnamed, named): (Vec<_>, Vec<_>) = self
            .read_dir()
            .leftovers()
            .unwrap_or_default()
            .into_iter()
            .filter(|l| l.tenant == tenant)
            .partition(|l| l.instances.is_empty());
        // A row whose node answered the look listing no such tenant names a
        // file gone -- removed by an operator -- which the look then forgets.
        let gone = |n: &String| answering.is_some_and(|a| a.contains(n)) && !holding.contains(n);
        let mut kept: Vec<String> = unnamed
            .into_iter()
            .map(|l| l.node)
            .filter(|n| !gone(n))
            .collect();
        // Nor is one the look found holding a copy this router neither
        // placed under an identity it recorded -- an old primary a failover
        // took the tenant off, which the attach has follow -- nor noted
        // under one: a live file a newer router placed there, which the
        // attach would fail on. Noted for an operator here, and the replica
        // goes on another node in this repair.
        for n in holding {
            let dir = self.read_dir();
            let placed =
                Self::records_file(&dir, tenant, n) || dir.placed_instance(tenant, n).is_some();
            drop(dir);
            if placed || kept.contains(n) || named.iter().any(|l| &l.node == n) {
                continue;
            }
            self.left_on(
                tenant,
                n,
                "a copy a repair found there, which the router did not note: its node cannot \
                 tell it from a later one",
                &[],
            );
            kept.push(n.clone());
        }
        let Some(on) = self.replica_node(primary, holding, answering, &kept) else {
            return Err(self.no_node_for(primary, holding, answering));
        };
        self.attach(tenant, primary, &on)
            .map(|_| on)
            .map_err(Unplaced::Failed)
    }

    /// Why [`Self::replica_node`] picked no node for a replica of a tenant
    /// on `primary`: free nodes there are, none of which answered the
    /// repair's look -- one that does again is tried then -- or each holding
    /// a file of it noted as left there; or there are none.
    fn no_node_for(
        &self,
        primary: &str,
        holding: &[String],
        answering: Option<&[String]>,
    ) -> Unplaced {
        if self.replica_node(primary, holding, None, &[]).is_some() {
            return Unplaced::Failed(match answering {
                Some(_) => "no node free to keep it answered the repair's look".into(),
                None => "every node free to keep it holds a file of it noted as left there, for \
                         an operator"
                    .into(),
            });
        }
        Unplaced::Nowhere(match self.read_dir().region_of(primary) {
            "" => "there is no other node to keep it".into(),
            r => format!("there is no other node in {} to keep it", region_name(r)),
        })
    }

    /// `POST /_shard/replicas`: every tenant in no pair, not moving, without
    /// a replica, is given one -- on a node holding a copy this router left
    /// there where there is one, its node taking it back first; a copy no
    /// row names by an identity, a node back from a failover's old primary
    /// among them, is noted and never written over: its node cannot tell it
    /// from a live file a newer router placed there. And the files this router
    /// may have left on nodes are reported (`left`), each forgotten that the
    /// look finds gone or the directory gives its tenant now
    /// ([`Self::look_at_leftovers`]).
    ///
    /// It runs again in a while ([`Self::repaired`]) where it left a replica
    /// undone that another try may give: a tenant whose primary did not
    /// answer, one another operation held, one whose attach failed. A
    /// tenant with no node free to keep its replica is not among them:
    /// nothing a while changes. Only a tenant without its replica answers
    /// 502; a file left is reported, and fails no repair.
    fn repair(&self) -> Response {
        // The leading router's to make: a following one's directory takes
        // no write, and the copies it would attach would go unrecorded.
        if self.read_dir().following() {
            return Response::error(
                409,
                "this router follows another: its primary repairs the directory",
            );
        }
        if self.stopped() {
            return Response::error(503, "this router was stopped at a move's step by a test");
        }
        let (mut done, mut failed) = (Vec::new(), Vec::new());
        let mut again = false;
        // Moves left in their middle first: a tenant one leaves active is
        // given its replica below.
        for (t, w) in self.undo_moves(true) {
            again = true;
            failed.push(why(&t, &w));
        }
        // Read before the look, so that a file noted after it is judged by
        // the next look, not by one that may have missed it.
        let leftovers = self.read_dir().leftovers();
        let holding: Vec<(String, Vec<String>)> = {
            let nodes: Vec<(String, Node)> = self
                .read_dir()
                .nodes()
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            nodes
                .into_iter()
                .filter_map(|(name, n)| {
                    let (status, body) = self
                        .pool
                        .call(&n.addr, "GET", "/_admin/tenants", &n.token, b"")
                        .ok()?;
                    (status == 200).then(|| (name, names_in(&body)))
                })
                .collect()
        };
        let wanting: Vec<(String, String)> = {
            let dir = self.read_dir();
            dir.tenants()
                .into_iter()
                .filter(|(t, p)| {
                    p.state == State::Active
                        && dir.replica(t).is_none()
                        && dir.standby(&p.node).is_none()
                })
                .map(|(t, p)| (t, p.node))
                .collect()
        };
        let answering: Vec<String> = holding.iter().map(|(node, _)| node.clone()).collect();
        for (tenant, primary) in wanting {
            // A copy attached while its primary does not answer follows
            // nothing it can take its first image from, and recorded as the
            // tenant's replica it was promotable: a failover of the primary
            // then moved the tenant onto a copy holding none of it, and the
            // repair after the primary came back had its copy follow that
            // one, the rows wiped. Its primary answering, it is asked again.
            if !answering.contains(&primary) {
                again = true;
                failed.push(why(
                    &tenant,
                    &format!(
                        "its primary `{primary}` does not answer, so a copy would follow nothing"
                    ),
                ));
                continue;
            }
            let copies: Vec<String> = holding
                .iter()
                .filter(|(_, names)| names.contains(&tenant))
                .map(|(node, _)| node.clone())
                .collect();
            // Asked again, under the claim where one is taken: the operation
            // that held it -- a create's own try, a move, a failover,
            // another repair -- may have given it a replica or taken it
            // elsewhere meanwhile. One placed is placed once.
            let still = || {
                let dir = self.read_dir();
                dir.placement(&tenant)
                    .is_some_and(|p| p.node == primary && p.state == State::Active)
                    && dir.replica(&tenant).is_none()
                    && dir.standby(&primary).is_none()
            };
            // No node that answered the look is free to keep it, and every
            // copy found is one the directory gives it, none to note: this
            // repair would call and record nothing for the tenant, so it
            // takes no claim. One taken for the look alone refused a delete,
            // move, quota or failover of the tenant arriving meanwhile (409,
            // another operation in progress), and a node staying silent has
            // the repair run again for minutes: region_leases' delete, under
            // one CPU, of a tenant its failover left without a copy met the
            // repair a move's failed attach on the silent node set off.
            let idle = {
                let dir = self.read_dir();
                copies.iter().all(|n| Self::records_file(&dir, &tenant, n))
            } && self
                .replica_node(&primary, &copies, Some(&answering), &[])
                .is_none();
            let claim = match idle {
                true => None,
                false => match self.claim(&tenant) {
                    Ok(claim) => Some(claim),
                    Err(_) => {
                        again = true;
                        failed.push(why(&tenant, "another operation is in progress"));
                        continue;
                    }
                },
            };
            if !still() {
                continue;
            }
            let placed = match claim.is_some() {
                true => self.place_replica(&tenant, &primary, &copies, Some(&answering)),
                false => Err(self.no_node_for(&primary, &copies, Some(&answering))),
            };
            match placed {
                Ok(on) => {
                    done.push(format!(
                        "{{\"tenant\":{},\"replica\":{}}}",
                        quote(&tenant),
                        quote(&on)
                    ));
                    self.note_old_primary(&tenant, &on, &answering);
                }
                Err(Unplaced::Nowhere(e)) => failed.push(why(&tenant, &e)),
                Err(Unplaced::Failed(e)) => {
                    again = true;
                    failed.push(why(&tenant, &e));
                }
            }
        }
        let (copied, unhooked) = self.repair_hooks(&mut again);
        done.extend(copied);
        failed.extend(unhooked);
        // The global router's: each move across regions a router stopped
        // at, finished; then each tenant at home in a region whose
        // directory does not place it, named and counted.
        let (_, unmoved, moves_again) = self.finish_moves();
        again |= moves_again;
        let stuck: Vec<String> = unmoved.iter().map(|(t, _)| t.clone()).collect();
        failed.extend(unmoved.iter().map(|(t, w)| why(t, w)));
        for t in self.look_at_homes(&stuck) {
            let w = "its home's directory does not place it: every request for it is answered \
                     503 as one moving";
            failed.push(why(&t, w));
        }
        self.repaired(again);
        self.take_back_copies(&holding);
        let left = match leftovers {
            Ok(leftovers) => self.look_at_leftovers(leftovers, &holding),
            Err(e) => {
                fennec_http::log!("repair: the files left on nodes could not be read: {e}");
                Vec::new()
            }
        };
        Response::json(
            if failed.is_empty() { 200 } else { 502 },
            format!(
                "{{\"replicated\":[{}],\"left\":[{}],\"failed\":[{}]}}",
                done.join(","),
                left.join(","),
                failed.join(",")
            ),
        )
    }

    /// Notes the file `tenant`'s old primary holds as left there, where the
    /// tenant was just given its replica on `on` and that node -- the one a
    /// failover took it off (`failed_from`) -- did not answer the repair's
    /// look: answering, its copy was noted as the look found it
    /// ([`Self::place_replica`]), and silent, the file was left unnoted, an
    /// orphan holding the writes it took before the failover.
    fn note_old_primary(&self, tenant: &str, on: &str, answering: &[String]) {
        let dir = self.read_dir();
        let Some(old) = dir.failed_from(tenant) else {
            return;
        };
        if old == on || answering.contains(&old) || dir.node(&old).is_none() {
            return;
        }
        drop(dir);
        self.left_on(
            tenant,
            &old,
            &format!(
                "the tenant's old primary, failed over off this node, which did not answer as \
                 its replica went to `{on}`"
            ),
            &[],
        );
    }

    /// Has each node a tenant's replica was moved off while it was down take
    /// back the copy it still holds, which goes on following the tenant's
    /// primary with no row naming it: one the look `holding` found there, a
    /// copy of the very file the tenant is served from
    /// ([`directory::Directory::copy_following`]), so it holds no write its
    /// primary does not. A copy from before a failover or a move since
    /// stays, as an old primary's file does; and so does any until the
    /// tenant's nodes say it is one too many ([`Self::copied`]), asked only
    /// where the look found the tenant on both. Under the tenant's claim, a
    /// copy kept, or whose node does not take it, left to the next repair;
    /// one that turns out another file is noted for an operator.
    fn take_back_copies(&self, holding: &[(String, Vec<String>)]) {
        let held = |node: &str, tenant: &str| {
            let mut found = holding.iter().filter(|(n, _)| n == node);
            found.any(|(_, names)| names.iter().any(|t| t == tenant))
        };
        let copy = |tenant: &str, node: &str| {
            let dir = self.read_dir();
            let (p, copy) = (dir.placement(tenant)?, dir.copy_of(tenant)?);
            if p.state != State::Active || Self::records_file(&dir, tenant, node) {
                return None;
            }
            let (id, of) = dir.copy_following(tenant, node, &p.node)?;
            // Noted already, it is the look's at the files left.
            let noted = !matches!(dir.leftover(tenant, node), Ok(None));
            (!noted && held(&p.node, tenant) && held(copy, tenant))
                .then(|| (id, (p.node.clone(), of), copy.to_string()))
        };
        for (node, names) in holding {
            for tenant in names {
                if copy(tenant, node).is_none() {
                    continue;
                }
                let Ok(_claim) = self.claim(tenant) else {
                    continue;
                };
                // Asked again under it: its copy again since.
                let Some((id, (primary, of), replica)) = copy(tenant, node) else {
                    continue;
                };
                let taken = match self.copied(tenant, (&primary, of), &replica) {
                    Ok(()) => self.reclaim(tenant, node, &[id]),
                    Err(w) => Reclaimed::Kept(w),
                };
                match taken {
                    Reclaimed::Gone | Reclaimed::Unnoted => {
                        fennec_http::log!(
                            "tenant `{tenant}`'s copy on `{node}`, its replica elsewhere since, \
                             is taken back"
                        );
                    }
                    Reclaimed::Other(w) => self.left_on(
                        tenant,
                        node,
                        &format!(
                            "a copy of a tenant whose replica is elsewhere now; its node holds \
                             another file there: {w}"
                        ),
                        &[],
                    ),
                    Reclaimed::Kept(w) | Reclaimed::Later(_, w) => fennec_http::log!(
                        "tenant `{tenant}`'s copy on `{node}`, its replica elsewhere since, \
                         stays until the next repair: {w}"
                    ),
                }
            }
        }
    }

    /// Whether `tenant` is served from the file `of` still, on `primary`,
    /// and `copy`, the node its copy is on, holds that file's history: what
    /// makes any other copy of it one too many. Both nodes say (`GET
    /// /_admin/tenants/<t>/lineage`), and the first that does not is why
    /// not. The directory says neither: an attach is recorded as its follow
    /// is answered, before a byte of the image is sent, and a stream that
    /// never came up left the copy promoted an empty file, the one whole
    /// copy taken back and every write gone with the primary's disk; and a
    /// router promoted behind a failover has the tenant on the old primary,
    /// by the identity its file had before it followed the new one.
    fn copied(
        &self,
        tenant: &str,
        (primary, of): (&str, u64),
        copy: &str,
    ) -> std::result::Result<(), String> {
        let says = |node: &str| {
            let n = self.node(node).map_err(|Fail(_, w)| w)?;
            let target = format!("/_admin/tenants/{tenant}/lineage");
            match self.pool.call(&n.addr, "GET", &target, &n.token, b"") {
                Ok((200, body)) => Ok(body),
                other => Err(said(node, &other)),
            }
        };
        let theirs = says(copy)?;
        if readers::ready_in(&theirs) != Some(true) {
            return Err(format!(
                "`{copy}`, its replica's, does not hold its primary's history yet"
            ));
        }
        let ours = says(primary)?;
        if instances_at(&fields_of(&ours)) != [of] {
            return Err(format!(
                "`{primary}`, its primary's, does not say it holds the file that copy followed"
            ));
        }
        if lineage_in(&ours) != lineage_in(&theirs) {
            return Err(format!(
                "`{copy}`, its replica's, holds a file of another lineage than `{primary}`'s"
            ));
        }
        Ok(())
    }

    /// Forgets each file of `leftovers` -- read before the look `holding`
    /// is what each node answered -- that the directory gives its tenant now
    /// ([`Self::records_file`]), that the look found gone, or whose node is
    /// no more; has its node take back each noted under an identity, under
    /// the tenant's claim, the node judging ([`Self::reclaim_noted`]); and
    /// answers every file still noted as `{tenant, node, why}`, for an
    /// operator. A file noted again since it was read is not forgotten by
    /// this look, which may have missed it
    /// ([`directory::Directory::forget_leftover`]). One noted under an
    /// identity that its node did not list is forgotten only once the node
    /// says it is gone, or cannot judge it: an install of the name under
    /// way there -- the noted one, its answer lost -- lists nothing yet, and
    /// forgotten by the look, its file then landed no router's to take back.
    fn look_at_leftovers(
        &self,
        leftovers: Vec<directory::Leftover>,
        holding: &[(String, Vec<String>)],
    ) -> Vec<String> {
        let mut kept: Vec<(String, String, String)> = Vec::new();
        for left in leftovers {
            let (tenant, node) = (left.tenant.as_str(), left.node.as_str());
            let unlisted = holding
                .iter()
                .any(|(n, names)| n == node && !names.iter().any(|t| t == tenant));
            let gone = {
                let dir = self.read_dir();
                dir.node(node).is_none() || Self::records_file(&dir, tenant, node)
            } || (unlisted && left.instances.is_empty());
            let forget = |left: &directory::Leftover| {
                if let Err(e) = self
                    .write_dir()
                    .forget_leftover(tenant, node, Some(left.noted))
                {
                    fennec_http::log!("tenant `{tenant}`'s file on `{node}` stays noted: {e}");
                }
            };
            if gone {
                forget(&left);
                continue;
            }
            // Its node silent at the look, or nothing to name it by: an
            // operator's.
            let answered = holding.iter().any(|(n, _)| n == node);
            if !answered || left.instances.is_empty() {
                continue;
            }
            // Under the tenant's claim: a create, a move or an attach of it
            // makes and names files on its nodes meanwhile. Held, the file
            // waits for the next look.
            let Ok(_claim) = self.claim(tenant) else {
                let held = "not taken back: another operation holds the tenant".to_string();
                kept.push((tenant.into(), node.into(), held));
                continue;
            };
            // Asked again under it: placed there since, it is the tenant's.
            if Self::records_file(&self.read_dir(), tenant, node) {
                continue;
            }
            match self.reclaim_noted(tenant, node) {
                // Not listed, and a node that cannot judge it -- one from
                // before identities -- says no more: gone, as the look said.
                Reclaimed::Kept(_) if unlisted => forget(&left),
                Reclaimed::Kept(why) | Reclaimed::Later(_, why) => {
                    kept.push((tenant.into(), node.into(), format!("not taken back: {why}")));
                }
                Reclaimed::Gone | Reclaimed::Other(_) | Reclaimed::Unnoted => {}
            }
        }
        let still = match self.read_dir().leftovers() {
            Ok(l) => l,
            Err(e) => {
                fennec_http::log!("repair: the files left on nodes could not be read: {e}");
                return Vec::new();
            }
        };
        still
            .into_iter()
            .map(|l| {
                let mut why = l.why;
                if !holding.iter().any(|(n, _)| *n == l.node) {
                    why.push_str(&format!("; `{}` did not answer this repair's look", l.node));
                }
                if let Some((_, _, k)) =
                    kept.iter().find(|(t, n, _)| *t == l.tenant && *n == l.node)
                {
                    why.push_str("; ");
                    why.push_str(k);
                }
                format!(
                    "{{\"tenant\":{},\"node\":{},\"why\":{}}}",
                    quote(&l.tenant),
                    quote(&l.node),
                    quote(&why)
                )
            })
            .collect()
    }

    /// Whether `tenant`'s file on `node` is a copy the directory gives it
    /// now: the tenant placed there, its node's standby, its replica, or a
    /// read replica of it.
    fn records_file(dir: &Directory, tenant: &str, node: &str) -> bool {
        dir.placement(tenant)
            .is_some_and(|p| p.node == node || dir.standby(&p.node) == Some(node))
            || dir.replica(tenant) == Some(node)
            || dir.readers(tenant).iter().any(|r| r.node == node)
    }

    /// [`Self::failover`] an operator asked for, and then each node its
    /// tenants went to granted its lease over them at once, as a lapse's
    /// failover grants them ([`Self::granted_after`]), before the operator
    /// is answered. Under leases a copy promoted takes its tenant's writes
    /// once a grant names the tenant there, and left to the next round, a
    /// third of a lease away, every write of a tenant failed over by hand
    /// was refused there, unrun, 503, until then. The nodes are granted in
    /// turn over one reading of the directory, each having answered its
    /// promotions a moment before: a set of them and a thread each were 8
    /// KB of the router's code. The node failed over is granted nothing
    /// here: it may be the machine lost, and its next round grants it as
    /// before.
    fn failover_by_hand(&self, name: &str, force: bool) -> Outcome<Response> {
        // In name order, as the directory lists them.
        let had: Vec<String> = self
            .read_dir()
            .tenants()
            .into_iter()
            .filter(|(_, p)| p.node == name)
            .map(|(t, _)| t)
            .collect();
        let answer = self.failover(name, None, force);
        if let Some((leases, _)) = &self.leases {
            let (lists, reading, holder) = self.primaries_read(leases);
            for (node, list) in &lists {
                if node != name && list.iter().any(|t| had.binary_search(t).is_ok()) {
                    self.grant(node, list, reading, &holder);
                }
            }
        }
        answer
    }

    /// Moves every tenant of `name` to the node its writes went to: each is
    /// promoted there -- its history forks and it stops following -- and the
    /// directory points at it. One tenant at a time, because they are
    /// separate databases: there is nothing to make atomic between them, and
    /// one that will not promote leaves the others promoted and says so.
    /// A tenant another operation holds is left, said, and on a lease added
    /// to `held`, which it goes back to once they are let go of
    /// ([`Self::fail_over_held`]); by hand, `held` is none, one a look holds
    /// is waited for ([`Self::claim`]) and any other answered at once.
    fn failover(
        &self,
        name: &str,
        mut held: Option<&mut Vec<HeldTenant>>,
        force: bool,
    ) -> Outcome<Response> {
        if self.read_dir().node(name).is_none() {
            return Err(Fail(404, format!("no node `{name}`")));
        }
        if self.read_dir().standby(name).is_none() {
            // Tenants of its own with replicas, or others' replicas on it:
            // with neither, there is nothing to fail over to.
            let dir = self.read_dir();
            let replicated = dir
                .tenants()
                .iter()
                .any(|(t, p)| p.node == name && dir.replica(t).is_some())
                || !dir.replicas_on(name).is_empty();
            drop(dir);
            if !replicated {
                return Err(Fail(
                    409,
                    format!(
                        "node `{name}` has no standby, and none of its tenants a replica: \
                         PUT /_shard/nodes/{name} {{standby}}, or POST /_shard/replicas"
                    ),
                ));
            }
            return Ok(self.failover_replicas(name, held, force));
        }
        let to = {
            let dir = self.read_dir();
            let s = dir
                .standby(name)
                .ok_or_else(|| Fail(409, format!("node `{name}` has no standby")))?
                .to_string();
            dir.node(&s)
                .ok_or_else(|| Fail(404, format!("no node `{s}`")))?;
            s
        };
        let tenants: Vec<String> = self
            .read_dir()
            .tenants()
            .into_iter()
            .filter(|(_, p)| p.node == name)
            .map(|(t, _)| t)
            .collect();
        // Named, so a node a newer term leases refuses a promotion from a
        // router it superseded.
        let holder = self.holder_header();
        let (mut promoted, mut failed) = (Vec::new(), Vec::new());
        for tenant in tenants {
            let Ok(_claim) = self.claim_by(&tenant, By::Operation, held.is_none()) else {
                failed.push(why(&tenant, "another operation is in progress"));
                if let Some(held) = held.as_mut() {
                    held.push(HeldTenant {
                        tenant,
                        to: Some(to.clone()),
                        own_replica: false,
                    });
                }
                continue;
            };
            match self.promote_on(&tenant, &to, &holder, false, force) {
                Ok(()) => promoted.push(quote(&tenant)),
                Err(e) => failed.push(why(&tenant, &e)),
            }
        }
        // Their read replicas follow the primaries they have now, from the
        // next look, which comes at once ([`readers`]).
        self.follow_soon();
        // Every tenant moved, the pair is over: `to` is a primary now, and
        // left recorded as `name`'s standby it would take no tenant. `name`
        // rejoins as the standby of `to`. With a tenant left behind the pair
        // stays, so a second failover can take it.
        if failed.is_empty() {
            if let Err(e) = self.write_dir().set_standby(name, None) {
                failed.push(format!(
                    "{{\"tenant\":null,\"why\":{}}}",
                    quote(&format!("the pair stayed recorded: {}", message(&e)))
                ));
            }
        }
        let body = format!(
            "{{\"node\":{},\"to\":{},\"promoted\":[{}],\"failed\":[{}]}}",
            quote(name),
            quote(&to),
            promoted.join(","),
            failed.join(",")
        );
        Ok(Response::json(
            if failed.is_empty() { 200 } else { 502 },
            body,
        ))
    }

    /// Promotes `tenant` on `to` -- its node's standby, or its own replica
    /// (`own_replica`, which then is its replica no more) -- and points the
    /// directory there: each tenant of a failover, its claim held. The node
    /// is told the tenant's lineage and the history its primary forked at
    /// its last failover, and refuses a copy that is not the tenant as its
    /// primary has it -- one that never took its primary's image, an old
    /// primary's copy that never heard from the new one -- unless `force`.
    fn promote_on(
        &self,
        tenant: &str,
        to: &str,
        holder: &str,
        own_replica: bool,
        force: bool,
    ) -> std::result::Result<(), String> {
        // Asked before each promotion: a router demoted since its failover
        // began -- its directory following another's -- promotes nothing,
        // where it went on until its next round noticed.
        let (node, lineage, history, from) = {
            let dir = self.read_dir();
            if dir.following() {
                return Err("this router follows another router now".into());
            }
            let from = dir
                .placement(tenant)
                .and_then(|p| Some((p.node.clone(), dir.node(&p.node)?.addr.clone())));
            (
                dir.node(to).cloned(),
                dir.lineage(tenant),
                dir.history(tenant),
                from,
            )
        };
        let Some(node) = node else {
            return Err(format!("no node `{to}`"));
        };
        let mut said = Vec::new();
        for (key, value) in [("lineage", lineage), ("history", history)] {
            if let Some(v) = value {
                said.push(format!("{}:{}", quote(key), quote(&v)));
            }
        }
        if force {
            said.push("\"force\":true".into());
        }
        let body = format!("{{{}}}", said.join(","));
        let moving = self.read_dir().own_move(tenant);
        let target = format!("/_admin/tenants/{tenant}/promote");
        let named = [(fennec_http::lease::HOLDER_HEADER, holder)];
        match self.pool.call_with(
            &node.addr,
            "POST",
            &target,
            &node.token,
            &named,
            body.as_bytes(),
        ) {
            Ok((200, body)) => {
                // What the copy knew of its primary as it was promoted: a
                // failover promotes it where it stands, and what it was not
                // sent is lost -- logged for the tenant, and a copy promoted
                // not connected counted.
                let heard = copy_heard(&body);
                metrics::promoted(heard.0);
                let of = from.as_ref().map_or("", |(name, _)| name.as_str());
                fennec_http::log!(
                    "failover of `{of}`: `{tenant}` promoted on `{to}`, {}",
                    heard_words(heard)
                );
                self.quota_after_failover(tenant, to);
                self.hooks_after_failover(tenant, to);
                let left = from.as_ref().map(|(name, _)| name.as_str());
                self.promoted(tenant, to, left, &body)
                    .map_err(|e| message(&e))?;
                // Failed over off a move's source, the image it may have
                // made is placed by nothing now: the router's to take back
                // where the move is its own, an operator's otherwise.
                if let Some(m) = moving {
                    let own = m.ours && self.judged().get(tenant) != Some(&m.id);
                    if let Some(node) = &m.to {
                        let i = self.image_left(tenant, node, own.then_some(m.id));
                        self.left_on(tenant, node, &i.why, &i.instances);
                    }
                }
                // Placed on `to` now: what is out to the node it left is
                // answered from here rather than wait for that node. A
                // router following this one's directory reads the node it
                // left beside the placement (`failed_from`), and ends its
                // own ([`Self::catch_up_directories`]).
                if let Some((_, from)) = &from {
                    self.cut_moved(tenant, from);
                }
                match own_replica {
                    true => self.write_dir().set_replica(tenant, None),
                    false => Ok(()),
                }
                .map_err(|e| message(&e))
            }
            Ok((status, body)) => Err(format!("{status}: {}", words(&body))),
            Err(e) => Err(format!("`{to}` did not answer: {e}")),
        }
    }

    /// The failover of a node in no pair: each of its tenants promoted on
    /// its own replica and routed there, so its tenants spread over the
    /// nodes that held their replicas. One at a time, as a pair's are. The
    /// tenants whose replica it held have none now, and are named: a repair
    /// gives them one. A tenant another operation holds goes into `held`,
    /// as in [`Self::failover`].
    fn failover_replicas(
        &self,
        name: &str,
        mut held: Option<&mut Vec<HeldTenant>>,
        force: bool,
    ) -> Response {
        let (tenants, lost) = {
            let dir = self.read_dir();
            let tenants: Vec<(String, Option<String>)> = dir
                .tenants()
                .into_iter()
                .filter(|(_, p)| p.node == name)
                .map(|(t, _)| {
                    let r = dir.replica(&t).map(str::to_string);
                    (t, r)
                })
                .collect();
            (tenants, dir.replicas_on(name))
        };
        // Named, so a node a newer term leases refuses a promotion from a
        // router it superseded.
        let holder = self.holder_header();
        let (mut promoted, mut failed) = (Vec::new(), Vec::new());
        for (tenant, replica) in tenants {
            let Ok(_claim) = self.claim_by(&tenant, By::Operation, held.is_none()) else {
                failed.push(why(&tenant, "another operation is in progress"));
                if let Some(held) = held.as_mut() {
                    held.push(HeldTenant {
                        tenant,
                        to: replica,
                        own_replica: true,
                    });
                }
                continue;
            };
            let Some(to) = replica else {
                failed.push(why(&tenant, "it has no replica"));
                continue;
            };
            match self.promote_on(&tenant, &to, &holder, true, force) {
                Ok(()) => promoted.push(format!(
                    "{{\"tenant\":{},\"to\":{}}}",
                    quote(&tenant),
                    quote(&to)
                )),
                Err(e) => failed.push(why(&tenant, &e)),
            }
        }
        self.follow_soon();
        let mut unreplicated = Vec::new();
        for tenant in lost {
            match self.write_dir().set_replica(&tenant, None) {
                Ok(()) => unreplicated.push(quote(&tenant)),
                Err(e) => failed.push(why(&tenant, &message(&e))),
            }
        }
        Response::json(
            if failed.is_empty() { 200 } else { 502 },
            format!(
                "{{\"node\":{},\"promoted\":[{}],\"failed\":[{}],\"unreplicated\":[{}]}}",
                quote(name),
                promoted.join(","),
                failed.join(","),
                unreplicated.join(",")
            ),
        )
    }

    /// `PUT /_shard/tenants/<t>/quota`: what is set for the tenant over its
    /// node's quota -- the whole set, replacing the one before; `{}` leaves
    /// it at the node's. Its own node takes it first, and one it refuses
    /// records nothing; then the directory keeps it, and the tenant's
    /// standby and replica are sent it, so a failover finds it there, and
    /// its read replicas. A copy that does not answer is sent it again as
    /// it is promoted.
    fn set_quota(&self, tenant: &str, body: &[u8]) -> Outcome<Response> {
        let set = fennec_http::quota::Set::parse(&String::from_utf8_lossy(body))
            .map_err(|e| Fail(400, e))?;
        let _claim = self.claim(tenant)?;
        let node = self.unmoving(tenant)?;
        let n = self.node(&node)?;
        let json = set.json();
        let report = expect(
            self.pool.call(
                &n.addr,
                "PUT",
                &format!("/_admin/tenants/{tenant}/quota"),
                &n.token,
                json.as_bytes(),
            ),
            200,
            &node,
        )?;
        self.write_dir()
            .set_quota(tenant, (!set.is_empty()).then_some(json.as_str()))
            .map_err(internal)?;
        let copies: Vec<String> = {
            let dir = self.read_dir();
            let own = [dir.standby(&node), dir.replica(tenant)];
            own.into_iter().flatten().map(str::to_string).collect()
        };
        for copy in copies {
            if let Some(w) = self.put_quota(tenant, &copy, &json) {
                fennec_http::log!("tenant `{tenant}`'s quota did not reach its copy: {w}");
            }
        }
        // Its read replicas too, each counting the streams and requests of
        // its region: this directory's handed to their nodes' senders now,
        // the request waiting on none of them, and every router keeping
        // one, another region's among them, at its next look, which reads
        // the quota where this directory keeps it ([`readers`]).
        let kept = (!set.is_empty()).then_some(json.as_str());
        let readers: Vec<String> = self
            .read_dir()
            .readers(tenant)
            .iter()
            .map(|r| r.node.clone())
            .collect();
        for reader in readers {
            self.want_reader_quota(tenant, &reader, kept);
        }
        Ok(Response::json(200, report))
    }

    /// `GET /_shard/tenants/<t>/quota`: its node's report -- what is set,
    /// what it is held to, what it uses.
    fn quota_report(&self, tenant: &str) -> Outcome<Response> {
        let node = self
            .read_dir()
            .placement(tenant)
            .map(|p| p.node.clone())
            .ok_or_else(|| Fail(404, format!("no tenant `{tenant}` in the directory")))?;
        let n = self.node(&node)?;
        let target = format!("/_admin/tenants/{tenant}/quota");
        let report = expect(
            self.pool.call(&n.addr, "GET", &target, &n.token, b""),
            200,
            &node,
        )?;
        Ok(Response::json(200, report))
    }

    /// Sends `node` the quota the directory keeps for `tenant`, where one
    /// is kept: what went wrong, if anything. A tenant with none sends
    /// nothing, and a create, a move or a failover costs it no call.
    fn send_quota(&self, tenant: &str, node: &str) -> Option<String> {
        let json = self.read_dir().quota(tenant)?.to_string();
        self.put_quota(tenant, node, &json)
    }

    fn put_quota(&self, tenant: &str, node: &str, json: &str) -> Option<String> {
        let target = format!("/_admin/tenants/{tenant}/quota");
        self.put_on(node, &target, json.as_bytes())
    }

    /// `PUT target` on `node`, one of a tenant's sidecars its admin routes
    /// keep -- its quota, its hook secrets -- copied from what the
    /// directory or another copy holds: what went wrong, if anything.
    fn put_on(&self, node: &str, target: &str, body: &[u8]) -> Option<String> {
        let Some(n) = self.read_dir().node(node).cloned() else {
            return Some(format!("no node `{node}`"));
        };
        match self.pool.call(&n.addr, "PUT", target, &n.token, body) {
            Ok((200, _)) => None,
            Ok((status, body)) => Some(format!("`{node}` answered {status}: {}", words(&body))),
            Err(e) => Some(format!("`{node}` did not answer: {e}")),
        }
    }

    /// The tenant's quota and hook secrets sent to the standby of `node`,
    /// where it has one: what a copy made there lacks. Each is sent
    /// whatever the other's answer, a set not taken noted behind
    /// ([`Self::send_hooks`]) for the repair and a failover onto the
    /// standby to read: what went wrong, each, if anything. Chained, a
    /// quota refused sent no set and noted nothing, and a failover onto
    /// that standby promoted a copy answering every event 401, unsaid.
    fn sidecars_on_standby(&self, tenant: &str, node: &str) -> Option<String> {
        let standby = self.read_dir().standby(node).map(str::to_string)?;
        let quota = self.send_quota(tenant, &standby);
        let hooks = self.send_hooks(tenant, &standby);
        match (quota, hooks) {
            (Some(q), Some(h)) => Some(format!("its quota: {q}; its hook secrets: {h}")),
            (Some(q), None) => Some(format!("its quota: {q}")),
            (None, Some(h)) => Some(format!("its hook secrets: {h}")),
            (None, None) => None,
        }
    }

    /// A promoted copy keeps the hook secrets it held: the router keeps
    /// none to give it, and its old primary is gone. One the directory
    /// knew lacked the set's version is said loudly, its hooks answering
    /// 401 until an operator sets them again -- or the repair copies the
    /// set from another copy holding it -- and stays counted behind.
    fn hooks_after_failover(&self, tenant: &str, to: &str) {
        let behind = self
            .read_dir()
            .hook_set(tenant)
            .is_some_and(|s| s.behind.iter().any(|b| b == to));
        if behind {
            fennec_http::log!(
                "tenant `{tenant}` failed over to `{to}`, which lacks its hook secrets' version: \
                 its hooks may answer 401 until they are set again (PUT \
                 /_shard/tenants/{tenant}/hooks/<name>)"
            );
            self.try_again();
        }
    }

    /// A promoted copy is sent the tenant's quota again: one it missed --
    /// a copy down when the quota was set -- would otherwise take writes
    /// with none. The failover goes on either way: a tenant taking writes
    /// unbounded is better than one taking none, and it is logged.
    fn quota_after_failover(&self, tenant: &str, to: &str) {
        if let Some(w) = self.send_quota(tenant, to) {
            fennec_http::log!("tenant `{tenant}` failed over to `{to}` without its quota: {w}");
        }
    }

    /// `PUT` or `DELETE /_shard/tenants/<t>/hooks/<h>`: a tenant's webhook
    /// secrets, relayed and kept by none of the router's records
    /// (`docs/design/named-statements.md`, *Where the secret lives*). Under
    /// the tenant's claim, so a running move -- which holds it from its
    /// freeze to its flip -- refuses it (409) rather than land it on the
    /// source between the copy of its set and the flip. Its primary takes it
    /// first, and one it refuses records nothing; then its set, read whole
    /// from the primary, goes to each copy a failover could promote -- its
    /// pair's standby, its `--replicas` copy -- and the directory records
    /// the hooks' names and the set's version, never a secret. Answered
    /// once every copy was sent it: each that did not take it is named
    /// (`behind`), counted by `fennec_router_tenants_hooks_behind` and
    /// copied again by the repair -- never a 2xx hiding a copy a failover
    /// would promote without the set, whose secrets no one could give it
    /// once its primary is gone.
    fn set_hook(&self, req: &Request, tenant: &str, hook: &str) -> Outcome<Response> {
        let _claim = self.claim(tenant)?;
        let node = self.unmoving(tenant)?;
        let n = self.node(&node)?;
        let target = format!("/_admin/tenants/{tenant}/hooks/{hook}");
        let method = req.method.name();
        let answer = expect(
            self.pool
                .call(&n.addr, method, &target, &n.token, &req.body),
            200,
            &node,
        )?;
        // The set as the primary holds it now, whole: what each copy takes.
        // Unread, every copy is behind -- recorded, named and repaired --
        // the primary's own word giving the version, the record before
        // this change the names: never a 502 that records nothing, its
        // copies then promoted without the set no one knows they lack.
        let copies = self.promotable(tenant, &node);
        let read = self.hook_secrets(tenant, &node);
        let (names, version) = match &read {
            Ok(set) => set.as_deref().map(names_and_version).unwrap_or_default(),
            Err(w) => {
                fennec_http::log!(
                    "tenant `{tenant}`'s hook secrets were not read back from `{node}`: {w}"
                );
                let mut names = (self.read_dir().hook_set(tenant))
                    .map(|s| s.names)
                    .unwrap_or_default();
                names.retain(|n| n != hook);
                if req.method == Method::Put {
                    names.push(hook.to_string());
                    names.sort();
                }
                (names, version_in(&answer))
            }
        };
        let mut behind = Vec::new();
        for copy in copies {
            let why = match &read {
                Ok(set) => self.install_hook_set(tenant, &copy, set.as_deref()),
                Err(w) => Some(w.clone()),
            };
            if let Some(w) = why {
                fennec_http::log!("tenant `{tenant}`'s hook secrets did not reach its copy: {w}");
                behind.push(copy);
            }
        }
        let recorded = directory::HookSet {
            names,
            version: version.clone(),
            behind: behind.clone(),
        };
        self.write_dir()
            .set_hook_set(tenant, Some(&recorded))
            .map_err(internal)?;
        if !behind.is_empty() {
            self.try_again();
        }
        let behind: Vec<String> = behind.iter().map(|b| quote(b)).collect();
        Ok(Response::json(
            200,
            format!(
                "{{\"tenant\":{},\"hook\":{},\"version\":{},\"behind\":[{}]}}",
                quote(tenant),
                quote(hook),
                match version.is_empty() {
                    true => "null".to_string(),
                    false => quote(&version),
                },
                behind.join(",")
            ),
        ))
    }

    /// The node `tenant` is placed on, where it is not moving: a change of
    /// what its copies hold beside the file -- its quota, its hook secrets
    /// -- landing on a move's frozen source after its export is lost with
    /// it (409). A move in the region holds the tenant's claim from its
    /// freeze to its flip; one across regions holds the claim at the
    /// source's router only for its export, and marks the placement moving
    /// until the source is released or thawed.
    fn unmoving(&self, tenant: &str) -> Outcome<String> {
        match self.read_dir().placement(tenant) {
            Some(p) if p.state == State::Moving => Err(Fail(
                409,
                format!("tenant `{tenant}` is moving: ask again once the move ends"),
            )),
            Some(p) => Ok(p.node.clone()),
            None => Err(Fail(404, format!("no tenant `{tenant}` in the directory"))),
        }
    }

    /// `GET /_shard/tenants/<t>/hooks`: what the primary lists -- names,
    /// schemes, bounds, when each was set, never a secret -- and the copies
    /// the directory knows lack its version (`behind`).
    fn hooks_report(&self, tenant: &str) -> Outcome<Response> {
        let node = self
            .read_dir()
            .placement(tenant)
            .map(|p| p.node.clone())
            .ok_or_else(|| Fail(404, format!("no tenant `{tenant}` in the directory")))?;
        let n = self.node(&node)?;
        let target = format!("/_admin/tenants/{tenant}/hooks");
        let listing = expect(
            self.pool.call(&n.addr, "GET", &target, &n.token, b""),
            200,
            &node,
        )?;
        let listing = String::from_utf8_lossy(&listing);
        let behind: Vec<String> = (self.read_dir().hook_set(tenant))
            .map(|s| s.behind.iter().map(|b| quote(b)).collect())
            .unwrap_or_default();
        let listing = listing.trim_end().trim_end_matches('}');
        Ok(Response::json(
            200,
            format!("{listing},\"behind\":[{}]}}", behind.join(",")),
        ))
    }

    /// The copies of `tenant` a failover could promote, `primary` aside:
    /// its pair's standby and its `--replicas` copy. Never a read replica,
    /// which answers marked reads alone and holds no secret.
    fn promotable(&self, tenant: &str, primary: &str) -> Vec<String> {
        let dir = self.read_dir();
        let own = [dir.standby(primary), dir.replica(tenant)];
        let mut out: Vec<String> = own.into_iter().flatten().map(str::to_string).collect();
        out.dedup();
        out
    }

    /// Whether `node` holds a copy of `tenant` the directory places: its
    /// primary, its pair's standby or its replica.
    fn holds_copy(&self, tenant: &str, node: &str) -> bool {
        let dir = self.read_dir();
        let Some(p) = dir.placement(tenant) else {
            return false;
        };
        p.node == node || dir.standby(&p.node) == Some(node) || dir.replica(tenant) == Some(node)
    }

    /// The set of hook secrets `node` holds for `tenant`, whole, as its
    /// `hook-secrets` answers it: `None` where it holds none -- a node from
    /// before hooks too, which knows no such route (404). The bytes are in
    /// this router's memory only until the copy's `PUT` is answered.
    fn hook_secrets(
        &self,
        tenant: &str,
        node: &str,
    ) -> std::result::Result<Option<Vec<u8>>, String> {
        let n = self.node(node).map_err(|Fail(_, w)| w)?;
        let target = format!("/_admin/tenants/{tenant}/hook-secrets");
        match self.pool.call(&n.addr, "GET", &target, &n.token, b"") {
            Ok((200, body)) => Ok((!names_and_version(&body).1.is_empty()).then_some(body)),
            Ok((404, _)) => Ok(None),
            Ok((status, body)) => Err(format!("`{node}` answered {status}: {}", words(&body))),
            Err(e) => Err(format!("`{node}` did not answer: {e}")),
        }
    }

    /// Installs the set `set` -- none, every hook taken away -- on `node`'s
    /// copy of `tenant`, whole: what went wrong, if anything.
    fn install_hook_set(&self, tenant: &str, node: &str, set: Option<&[u8]>) -> Option<String> {
        let target = format!("/_admin/tenants/{tenant}/hook-secrets");
        self.put_on(node, &target, set.unwrap_or(NO_HOOKS))
    }

    /// Copies `tenant`'s hook secrets onto `node`, a copy that lacks them
    /// -- a standby attached, a copy that began to follow (which put its
    /// own set away), a failed attach tried again -- from a copy the
    /// directory knows holds the set's version, its primary first: what
    /// went wrong, if anything, the copy then noted as behind. A tenant
    /// whose directory records no set costs no call.
    fn send_hooks(&self, tenant: &str, node: &str) -> Option<String> {
        let set = self.read_dir().hook_set(tenant)?;
        let why = self.copy_hooks(tenant, node, &set);
        self.note_hooks(tenant, node, why.is_none());
        why
    }

    fn copy_hooks(&self, tenant: &str, node: &str, set: &directory::HookSet) -> Option<String> {
        let source = {
            let dir = self.read_dir();
            let p = dir.placement(tenant)?;
            let candidates = [
                Some(p.node.as_str()),
                dir.standby(&p.node),
                dir.replica(tenant),
            ];
            let found = candidates
                .into_iter()
                .flatten()
                .find(|c| *c != node && !set.behind.iter().any(|b| b == c))
                .map(str::to_string);
            found
        };
        let Some(source) = source else {
            return Some(format!(
                "no copy of `{tenant}` known to hold its hook secrets' version answers"
            ));
        };
        match self.hook_secrets(tenant, &source) {
            Ok(held) => self.install_hook_set(tenant, node, held.as_deref()),
            Err(w) => Some(w),
        }
    }

    /// Notes whether `node` holds `tenant`'s hook secrets' version: off the
    /// copies behind where it does, on them where it does not.
    fn note_hooks(&self, tenant: &str, node: &str, held: bool) {
        let mut dir = self.write_dir();
        let Some(mut set) = dir.hook_set(tenant) else {
            return;
        };
        let was = set.behind.clone();
        set.behind.retain(|b| b != node);
        if !held {
            set.behind.push(node.to_string());
        }
        if set.behind != was {
            if let Err(e) = dir.set_hook_set(tenant, Some(&set)) {
                fennec_http::log!(
                    "tenant `{tenant}`'s hook secrets' copies stayed unrecorded: {e}"
                );
            }
        }
    }

    /// Each tenant whose directory records a set: every copy of it -- its
    /// primary and each a failover could promote -- asked the version it
    /// lists, so one lacking it is found whatever made it lack it: a copy
    /// down as the set changed, recorded behind, or a node that put its set
    /// away as it started, which no record says -- its binding lost to a
    /// crash between a compact's rename and its tick. Each lacking it is
    /// recorded behind, then copied the set from one holding it under the
    /// tenant's claim; a copy no longer the tenant's let go of. What the
    /// repair says of each: done, and failed. A call a copy a tenant
    /// holding a set, and no claim where every copy holds its version.
    fn repair_hooks(&self, again: &mut bool) -> (Vec<String>, Vec<String>) {
        let (mut done, mut failed) = (Vec::new(), Vec::new());
        // Bound apart: a `for`'s guard lives through its loop.
        let sets = self.read_dir().hook_sets(None);
        for (tenant, set) in sets {
            let primary = (self.read_dir().placement(&tenant))
                .filter(|p| p.state == State::Active)
                .map(|p| p.node.clone());
            let Some(primary) = primary else {
                continue;
            };
            let mut behind = set.behind.clone();
            for node in std::iter::once(primary.clone()).chain(self.promotable(&tenant, &primary)) {
                if behind.contains(&node) {
                    continue;
                }
                let lacks = self
                    .listed_version(&tenant, &node)
                    .is_some_and(|v| v != set.version);
                if lacks {
                    // Recorded first: no copy lacking the set is the source
                    // another is copied from.
                    self.note_hooks(&tenant, &node, false);
                    behind.push(node);
                }
            }
            if behind.is_empty() {
                continue;
            }
            let Ok(_claim) = self.claim(&tenant) else {
                *again = true;
                failed.push(why(&tenant, "another operation is in progress"));
                continue;
            };
            for node in &behind {
                if !self.holds_copy(&tenant, node) {
                    self.note_hooks(&tenant, node, true);
                    continue;
                }
                match self.send_hooks(&tenant, node) {
                    None => done.push(format!(
                        "{{\"tenant\":{},\"hook_secrets\":{}}}",
                        quote(&tenant),
                        quote(node)
                    )),
                    Some(w) => {
                        *again = true;
                        failed.push(why(&tenant, &format!("its hook secrets on `{node}`: {w}")));
                    }
                }
            }
        }
        (done, failed)
    }

    /// The version of `tenant`'s hook secrets `node` lists, empty where it
    /// holds none: `None` where it does not answer it.
    fn listed_version(&self, tenant: &str, node: &str) -> Option<String> {
        let n = self.read_dir().node(node).cloned()?;
        let target = format!("/_admin/tenants/{tenant}/hooks");
        match self.pool.call(&n.addr, "GET", &target, &n.token, b"") {
            Ok((200, body)) => Some(version_in(&body)),
            _ => None,
        }
    }

    fn remove_node(&self, name: &str) -> Outcome<Response> {
        let mut dir = self.write_dir();
        if dir.node(name).is_none() {
            return Err(Fail(404, format!("no node `{name}`")));
        }
        dir.remove_node(name).map_err(|e| Fail(409, message(&e)))?;
        if let Some((leases, _)) = &self.leases {
            leases.forget(name);
        }
        Ok(Response::empty(204))
    }

    /// Waits until every standby router keeping up has been sent the
    /// directory as it stands, a second at most ([`replication::SENT_WAIT`]):
    /// nothing where none follows. Sent, not applied -- the bytes are on
    /// their way, which the standby applies as they land.
    fn standbys_sent(&self) {
        if let Some(feed) = self.repl.as_ref().and_then(|r| r.feed()) {
            feed.wait_sent(feed.seq(), replication::SENT_WAIT);
        }
    }

    /// Marks a tenant busy for the length of an operation: refused at once
    /// where another holds it, and past [`LOOK_HELD`] where a look at the
    /// moves left does ([`By::Look`]). Nobody asked for the look, it is over
    /// in a call, and one comes every second for a minute after a move
    /// failed whose source did not hear its thaw: a failover of that
    /// source's node by hand met one, was answered 502 and left the tenant
    /// on the node gone.
    fn claim(&self, tenant: &str) -> Outcome<Claim<'_>> {
        self.claim_by(tenant, By::Operation, true)
    }

    /// [`Self::claim`], as what `by` says, a look waited for only where told
    /// to: not by another look, nor by a failover on a lease, whose node's
    /// other tenants are down with this one and which comes back to it
    /// ([`Self::fail_over_held`]).
    fn claim_by(&self, tenant: &str, by: By, waits: bool) -> Outcome<Claim<'_>> {
        let looked_at = |busy: &HashMap<String, By>| busy.get(tenant) == Some(&By::Look);
        let mut busy = self.busy.lock().unwrap_or_else(|e| e.into_inner());
        if waits && looked_at(&busy) {
            self.claim_waiting.fetch_add(1, Ordering::SeqCst);
            let let_go = self
                .freed
                .wait_timeout_while(busy, LOOK_HELD, |b| looked_at(b));
            busy = let_go.unwrap_or_else(|e| e.into_inner()).0;
            self.claim_waiting.fetch_sub(1, Ordering::SeqCst);
        }
        if busy.contains_key(tenant) {
            return Err(Fail(
                409,
                format!("another operation on `{tenant}` is in progress"),
            ));
        }
        busy.insert(tenant.to_string(), by);
        Ok(Claim {
            router: self,
            tenant: tenant.to_string(),
        })
    }

    /// The node with the fewest bytes on disk among those that answer, in
    /// `region` where one is asked for, `besides` left out (a move's
    /// source). Disk rather than memory: memory counts only the open
    /// tenants, and which ones are open is a matter of who asked last.
    fn least_loaded(&self, region: Option<&str>, besides: Option<&str>) -> Outcome<String> {
        // A standby holds its primary's tenants as replicas: one created
        // there would follow a tenant its primary does not have, and refuse
        // every write. With no disk of its own yet it looked the least
        // loaded, and took every tenant nobody placed.
        let nodes: Vec<(String, Node)> = {
            let dir = self.read_dir();
            let mut there = dir
                .nodes()
                .iter()
                .filter(|(_, n)| region.is_none_or(|r| n.region == r))
                .peekable();
            if let (Some(r), None) = (region, there.peek()) {
                return Err(Fail(
                    409,
                    format!(
                        "no node in {}: add one with PUT /_shard/nodes/<name> \
                         {{\"addr\": .., \"token\": .., \"region\": \"{r}\"}}",
                        region_name(r)
                    ),
                ));
            }
            there
                .filter(|(k, _)| !dir.is_standby(k) && Some(k.as_str()) != besides)
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect()
        };
        if nodes.is_empty() {
            return Err(Fail(
                409,
                match region {
                    None => "no nodes: add one with PUT /_shard/nodes/<name>".into(),
                    Some(r) => format!(
                        "no other node in {} takes tenants: a standby takes none",
                        region_name(r)
                    ),
                },
            ));
        }
        let mut best: Option<(u64, String)> = None;
        for (name, node) in nodes {
            let Ok((200, body)) =
                self.pool
                    .call(&node.addr, "GET", "/_admin/stats", &node.token, b"")
            else {
                continue;
            };
            let disk = fennec_core::json::parse_object(&String::from_utf8_lossy(&body))
                .ok()
                .and_then(|f| {
                    f.into_iter().find_map(|(k, v)| match (k.as_str(), v) {
                        ("disk", Value::Int(n)) => Some(n.max(0) as u64),
                        _ => None,
                    })
                });
            let Some(disk) = disk else { continue };
            if best.as_ref().is_none_or(|(d, _)| disk < *d) {
                best = Some((disk, name));
            }
        }
        best.map(|(_, n)| n)
            .ok_or_else(|| Fail(503, "no node answered".into()))
    }

    fn node(&self, name: &str) -> Outcome<Node> {
        self.read_dir()
            .node(name)
            .cloned()
            .ok_or_else(|| Fail(404, format!("no node `{name}`")))
    }

    /// Places and creates a tenant: on the node `at` names, or on the one
    /// with the fewest bytes in the region it names -- `--default-region`
    /// where it names neither, and any region without one.
    fn create(
        &self,
        tenant: &str,
        at: At<'_>,
        schema: Option<&str>,
        quota: Option<fennec_http::quota::Set>,
    ) -> Outcome<Response> {
        fennec_http::tenants::check_name(tenant).map_err(|r| Fail(r.0, r.1))?;
        // Read before anything is placed: a schema that does not read
        // leaves no tenant behind.
        let schema = schema
            .map(fennec_http::admin::schema_description)
            .transpose()
            .map_err(|e| Fail(400, e))?;
        let _claim = self.claim(tenant)?;
        // A name at home in a region keeping its own directory is taken too.
        if self.read_dir().exists(tenant) {
            return Err(Fail(409, format!("tenant `{tenant}` {}", region::EXISTS)));
        }
        // And so is one a deleted tenant's read replicas still answer to.
        self.no_reader_traces(tenant)?;
        let region = match at.node {
            None => at.region.or(self.cfg.default_region.as_deref()),
            Some(_) => at.region,
        };
        let name = match at.node {
            Some(n) => n.to_string(),
            None => self.least_loaded(region, None)?,
        };
        let n = self.node(&name)?;
        if let Some(r) = region.filter(|r| *r != n.region) {
            return Err(Fail(
                409,
                format!(
                    "node `{name}` is in {}, not {}",
                    region_name(&n.region),
                    region_name(r)
                ),
            ));
        }
        let target = format!("/_admin/tenants/{tenant}");
        // The identity the file takes, proposed (`Fennec-Instance`): what the
        // router knows of it where the answer does not come.
        let proposed = fennec_http::replication::fresh_id();
        let made = self.as_holder(&n, "PUT", &target, Some(proposed), b"");
        // No answer: the node may have made the file all the same, an
        // orphan no placement names, which a create of the name placed there
        // again meets as 409. Noted as left there, under the identity it
        // would carry: a node from before identities never gives it one.
        if let Err(e) = &made {
            self.left_on(
                tenant,
                &name,
                &format!("a create whose PUT went unanswered: {e}"),
                &[proposed],
            );
        }
        let made = fields_of(&expect(made, 201, &name)?);
        // What the node gave the file, which a take-back that fails notes
        // it by: none from a node before identities.
        let ids = instances_at(&made);
        // Its lineage beside its placement: its read replicas are bound to
        // it, and a tenant made again under the name has another.
        let lineage = text_at(&made, "lineage").map(str::to_owned);
        // The quota, recorded beside the placement: what every node the
        // tenant is placed on later is sent.
        let quota = quota.filter(|q| !q.is_empty()).map(|q| q.json());
        // Bound first: an `if let`'s guard lives through its block, the DELETE's round trip too.
        // Its identity beside the placement, which an attach finding the
        // file there once a failover took the tenant off names, its lineage
        // and its quota: one block. The lineage written after the placement
        // and refused, the file was taken back and the placement stayed; a
        // router stopped before the quota, or its disk gone there, left the
        // tenant placed with none, on a node it was never sent one, and the
        // create sent again was refused 409. A name's hook set and replica
        // are dropped in it as well: none is the new tenant's, and a router
        // from before removals were one block left them under a name it
        // forgot.
        let placed = self.write_dir().place_with(
            tenant,
            &name,
            State::Active,
            directory::Beside {
                instance: Some(ids.first().copied()),
                lineage: Some(lineage.as_deref()),
                quota: Some(quota.as_deref()),
                hooks: Some(None),
                no_replica: true,
                ..directory::Beside::default()
            },
        );
        if let Err(e) = placed {
            // Not recorded means not reachable: take the file back off the
            // node rather than leave an orphan there.
            self.take_back(
                tenant,
                &name,
                "a create taken back, its placement not recorded",
                &ids,
            );
            return Err(internal(e));
        }
        self.lease_now(&name);
        // The quota, sent before anything is written: the tenant takes its
        // first write held to it. One the node refuses takes the tenant
        // back off it, as a schema refused does.
        if let Some(json) = &quota {
            let sent = expect(
                self.pool.call(
                    &n.addr,
                    "PUT",
                    &format!("/_admin/tenants/{tenant}/quota"),
                    &n.token,
                    json.as_bytes(),
                ),
                200,
                &name,
            );
            if let Err(e) = sent {
                self.take_back(
                    tenant,
                    &name,
                    "a create taken back, its quota not taken",
                    &ids,
                );
                if let Err(e) = self.write_dir().remove_tenant(tenant) {
                    fennec_http::log!("tenant `{tenant}` stayed in the directory: {e}");
                }
                self.lease_now(&name);
                return Err(e);
            }
        }
        // The schema, applied on the node with its admin token once the
        // lease names the tenant, which a write needs: the app that creates
        // tenants holds the router's token alone, where it held the nodes'
        // data token, which reaches every tenant, to apply it itself. A
        // schema refused takes the tenant back off the node and out of the
        // directory: a tenant is there with its schema or not at all.
        let applied = match &schema {
            None => None,
            Some(d) => {
                let target = format!("/_admin/tenants/{tenant}/schema");
                let got = self
                    .pool
                    .call(&n.addr, "POST", &target, &n.token, d.as_bytes());
                match got {
                    Ok((200, body)) => Some(String::from_utf8_lossy(&body).into_owned()),
                    other => {
                        self.take_back(
                            tenant,
                            &name,
                            "a create taken back, its schema not applied",
                            &ids,
                        );
                        if let Err(e) = self.write_dir().remove_tenant(tenant) {
                            fennec_http::log!("tenant `{tenant}` stayed in the directory: {e}");
                        }
                        self.lease_now(&name);
                        return match other {
                            Ok((status, body)) => Ok(relayed(status, &body)),
                            Err(e) => Err(Fail(502, format!("node `{name}` did not answer: {e}"))),
                        };
                    }
                }
            }
        };
        // The replica follows into a file of its own, so the tenant is
        // created on the standby as well.
        let warning = self
            .on_standby(&name, "PUT", &target)
            .or_else(|| self.sidecars_on_standby(tenant, &name));
        if let Some(w) = &warning {
            fennec_http::log!("tenant `{tenant}` has no replica yet: {w}");
        }
        let own = self.replicate(tenant, &name);
        if let Some(Err(w)) = &own {
            fennec_http::log!("tenant `{tenant}` has no replica yet: {w}");
        }
        Ok(Response::json(
            201,
            format!(
                "{{\"tenant\":{},\"node\":{}{}{}{}{}}}",
                quote(tenant),
                quote(&name),
                region_field(&n.region),
                match &applied {
                    None => String::new(),
                    Some(o) => format!(",\"schema\":{o}"),
                },
                match &warning {
                    None => String::new(),
                    Some(w) => format!(",\"replica\":{}", quote(w)),
                },
                replica_field(&own)
            ),
        ))
    }

    fn delete(&self, tenant: &str) -> Outcome<Response> {
        // Every change of its read replicas held until the tenant is gone,
        // one under way waited out -- before the claim, which a failover of
        // the tenant meanwhile would have found taken and passed it over.
        let _held = self.hold_readers(tenant)?;
        let _claim = self.claim(tenant)?;
        let placement = self
            .read_dir()
            .placement(tenant)
            .cloned()
            .ok_or_else(|| Fail(404, format!("no tenant `{tenant}` in the directory")))?;
        let n = self.node(&placement.node)?;
        let replica = self.read_dir().replica(tenant).map(str::to_string);
        // Its read replicas this directory keeps go first, the tenant still
        // placed: nothing routes a marked read to one once its record is
        // gone. One that stays refuses the delete, 502, the tenant kept.
        // Another directory's go at its router's next look, which finds
        // the tenant gone.
        self.take_readers(tenant)?;
        let (status, body) = self
            .pool
            .call(
                &n.addr,
                "DELETE",
                &format!("/_admin/tenants/{tenant}"),
                &n.token,
                b"",
            )
            .map_err(|e| {
                Fail(
                    502,
                    format!("node `{}` did not answer: {e}", placement.node),
                )
            })?;
        // 404 from the node: already gone there, which is what was asked.
        if status != 204 && status != 404 {
            return Ok(relayed(status, &body));
        }
        // The rest of it goes before the directory forgets what names it: a
        // router stopped meanwhile still has the tenant placed, and is
        // asked again. What stays is noted as left in the block that forgets
        // it, for a repair to take back, or an operator: a create of the
        // name placed there meets it as 409. Taken back after it, a copy on
        // a node its replica was moved off was in nobody's record.
        let (mut gone, mut left) = (vec![placement.node.as_str()], Vec::new());
        // The image of a move left in its middle goes with it, whatever it
        // took since: all of the tenant does.
        let moving = self.read_dir().own_move(tenant);
        left.extend(moving.and_then(|m| Some(self.image_left(tenant, &m.to?, Some(m.id)))));
        let base = format!("/_admin/tenants/{tenant}");
        let standby = self.read_dir().standby(&placement.node).map(str::to_string);
        if let Some(s) = &standby {
            match self.on_standby(&placement.node, "DELETE", &base) {
                None => gone.push(s),
                Some(w) => {
                    fennec_http::log!("tenant `{tenant}`'s replica was not removed: {w}");
                    left.push(FileLeft {
                        node: s.clone(),
                        why: format!("a deleted tenant's standby copy that stayed: {w}"),
                        instances: Vec::new(),
                    });
                }
            }
        }
        if let Some(on) = &replica {
            if let Ok(r) = self.node(on) {
                let went = self.pool.call(&r.addr, "DELETE", &base, &r.token, b"");
                if matches!(went, Ok((204 | 404, _))) {
                    gone.push(on);
                } else {
                    fennec_http::log!("tenant `{tenant}`'s replica on {} stayed", r.addr);
                    left.push(FileLeft {
                        node: on.clone(),
                        why: format!(
                            "a deleted tenant's replica that stayed: {}",
                            said(on, &went)
                        ),
                        instances: Vec::new(),
                    });
                }
            }
        }
        let left = self.take_back_placed(tenant, &gone, left);
        self.forget_tenant(tenant, &left)?;
        Ok(Response::empty(204))
    }

    /// Has the nodes take back every file of `tenant`, which is being
    /// deleted, that this directory names (`files`) but on `gone`: its copy
    /// on a node its replica was moved off while that was down, an old
    /// primary's, whatever writes only it holds. Each node judges, by the
    /// identity named ([`Self::reclaim`]). `left`, those known to stay, and
    /// each that does too: under its identity where its node did not answer
    /// or could not take it, with none where that holds another file there,
    /// or gave the file none to be taken back by.
    fn take_back_placed(
        &self,
        tenant: &str,
        gone: &[&str],
        mut left: Vec<FileLeft>,
    ) -> Vec<FileLeft> {
        // By node, each by its key: `files` is hashed by no tenant.
        let placed: Vec<(String, Node, Option<u64>)> = {
            let dir = self.read_dir();
            (dir.nodes().iter())
                .filter(|(name, _)| !gone.contains(&name.as_str()))
                .filter_map(|(name, n)| {
                    let id = dir.placed_file(tenant, name)?;
                    Some((name.clone(), n.clone(), id))
                })
                .collect()
        };
        for (node, n, id) in placed {
            if let Some(l) = left.iter_mut().find(|l| l.node == node) {
                l.instances.extend(id);
                continue;
            }
            // What a file noted there already carries is named with it.
            let mut instances = self.image_left(tenant, &node, id).instances;
            let got = if instances.is_empty() {
                Reclaimed::Kept(format!("`{node}` gave it no identity to take it back by"))
            // Asked first: a node down holds the delete no longer than that.
            } else if upstream::answers_health(&n.addr, LEFT_ANSWERS) {
                self.reclaim(tenant, &node, &instances)
            } else {
                Reclaimed::Kept(format!("`{node}` did not answer"))
            };
            let why = match got {
                Reclaimed::Gone | Reclaimed::Unnoted => {
                    let forgot = self.write_dir().forget_leftover(tenant, &node, None);
                    if let Err(e) = forgot {
                        fennec_http::log!("tenant `{tenant}`'s file on `{node}` stays noted: {e}");
                    }
                    continue;
                }
                Reclaimed::Other(w) => {
                    instances.clear();
                    format!("a deleted tenant's file; its node holds another file there now: {w}")
                }
                Reclaimed::Kept(w) | Reclaimed::Later(_, w) => {
                    format!("a deleted tenant's file that stayed: {w}")
                }
            };
            left.push(FileLeft {
                node,
                why,
                instances,
            });
        }
        left
    }

    /// `tenant`, deleted, out of the directory, each of its files that
    /// stayed noted as left on its node in the same block.
    fn forget_tenant(&self, tenant: &str, left: &[FileLeft]) -> Outcome<()> {
        let left: Vec<directory::Left<'_>> = left.iter().map(FileLeft::noted).collect();
        self.write_dir()
            .remove_tenant_with(tenant, &left)
            .map_err(internal)
    }

    /// Moves a tenant: freeze on the source, copy the image, install it on
    /// the target, flip the directory, delete the source copy.
    ///
    /// Reads keep being served by the source the whole time -- the directory
    /// still points there until the flip -- and writes get 503 with
    /// `Retry-After` from the frozen source. Nothing is refused by the
    /// router itself, so there is no window where the tenant is nowhere.
    ///
    /// Marked moving, with what undoes it, before its source is frozen
    /// ([`directory::OwnMove`]): a router stopped at any step before the
    /// flip, or whose source did not hear its thaw, leaves the move for
    /// [`Self::undo_moves`], as one it finds left so is undone before this
    /// one begins.
    ///
    /// The target is the node `at` names, or the one with the fewest bytes
    /// in the region it names. A tenant leaves its region only when the
    /// request names the region it goes to: its residency is a promise, and
    /// a node's name alone does not say it breaks one.
    fn relocate(&self, tenant: &str, at: At<'_>) -> Outcome<Response> {
        let _claim = self.claim(tenant)?;
        self.undo_move(tenant, true)?;
        let started = Instant::now();
        let from = self
            .read_dir()
            .placement(tenant)
            .map(|p| p.node.clone())
            .ok_or_else(|| Fail(404, format!("no tenant `{tenant}` in the directory")))?;
        let to = match at.node {
            Some(n) => n.to_string(),
            None => self.least_loaded(at.region, Some(&from))?,
        };
        let to = to.as_str();
        {
            let dir = self.read_dir();
            let (here, there) = (dir.region_of(&from), dir.region_of(to));
            match at.region {
                _ if dir.node(to).is_none() => {}
                Some(r) if r != there => {
                    return Err(Fail(
                        409,
                        format!(
                            "`{to}` is in {}, not {}",
                            region_name(there),
                            region_name(r)
                        ),
                    ))
                }
                None if here != there => {
                    return Err(Fail(
                        409,
                        format!(
                            "`{to}` is in {}, `{tenant}` in {}: a move across regions names \
                             the region it goes to, {{\"to\": \"{to}\", \"region\": \
                             \"{there}\"}}",
                            region_name(there),
                            region_name(here)
                        ),
                    ))
                }
                _ => {}
            }
        }
        if from == to {
            return Err(Fail(409, format!("tenant `{tenant}` is already on `{to}`")));
        }
        // Onto a standby -- the source's own included, which is what a fail
        // back after a failover looks like -- the tenant would open there as
        // a replica, and the source's standby copy is deleted on the way:
        // the tenant was then on no node at all, and the move said
        // "source_removed". A node takes tenants once it is nobody's standby.
        if self.read_dir().is_standby(to) {
            return Err(Fail(
                409,
                format!(
                    "`{to}` is a standby: its tenants follow another node's. It takes none \
                     until the pair ends: taken out (DELETE /_shard/nodes/{to}), the copies \
                     it holds deleted on it (DELETE /_admin/tenants/<t>), recorded again"
                ),
            ));
        }
        let src = self.node(&from)?;
        let dst = self.node(to)?;
        let base = format!("/_admin/tenants/{tenant}");
        // A replica on the target goes first: the tenant arrives there as its
        // primary, and a node holds one copy of a tenant. It gets another
        // replica once it has moved.
        let mut replica = self.read_dir().replica(tenant).map(str::to_string);
        if replica.as_deref() == Some(to) {
            if let Some(w) = self.detach(tenant) {
                fennec_http::log!("tenant `{tenant}`'s replica on `{to}` stayed: {w}");
            }
            replica = None;
        }
        // So does a read replica in the region it moves into, which its own
        // copies there make no nearer -- and which may be on the target:
        // held until the directory places the tenant there, so that no
        // change of it lands on the node meanwhile.
        let into = dst.region.clone();
        let _arriving = self.readers_arriving(tenant, &into)?;

        // The identity its image is proposed, which names the move too: its
        // source's freeze and thaw are this one's alone.
        let proposed = fennec_http::replication::fresh_id();
        self.write_dir()
            .place_moving(tenant, &from, proposed, Some(to))
            .map_err(internal)?;
        let thaw = |why: Fail| -> Fail {
            if let Err(Fail(_, w)) = self.thaw_source(tenant, &from, proposed, None) {
                // Unheard, the source may be frozen: kept marked, for the
                // next look to thaw. Named active, it was frozen for good.
                // The target has been seen to by whoever calls this.
                let marked = (self.write_dir()).place_moving(tenant, &from, proposed, None);
                fennec_http::log!(
                    "tenant `{tenant}`'s move to `{to}` is undone but for its source: {w}; \
                     thawed once `{from}` answers{}",
                    marked.map_or_else(|e| format!(" ({e})"), |()| String::new())
                );
                self.look_soon();
            }
            metrics::moved(false, started.elapsed());
            why
        };

        let freeze = self.as_holder(&src, "POST", &format!("{base}/freeze"), Some(proposed), b"");
        // The source's identity, frozen: what its file is noted by where it
        // will not go once the move is done, and what a router promoted
        // meanwhile knows it by.
        let frozen = expect(freeze, 200, &from).map_err(thaw)?;
        let source = instances_at(&fields_of(&frozen));
        if let Some(&id) = source.first() {
            let noted = self.write_dir().note_source(tenant, &from, id);
            noted.map_err(internal).map_err(thaw)?;
        }
        self.step("frozen")?;

        let file = format!("{base}/file");
        // The image relayed as it comes, the source's answer into the
        // target's install, never in the router's memory: read whole, a
        // move held the tenant there, and one larger than what was left of
        // it killed the router. Asked of the frozen source again where the
        // target refused it as holding a file of the tenant (409), the
        // image the same.
        let mut bytes = 0;
        let mut put = || -> Outcome<std::io::Result<(u16, Vec<u8>)>> {
            let bearer = format!("Bearer {}", src.token.as_str());
            let asked = [("Authorization", bearer.as_str())];
            let image = match self.pool.send(&src.addr, "GET", &file, &asked, b"") {
                Ok(a) if a.status == 200 => a.body_reader(),
                Ok(a) => {
                    let status = a.status;
                    let body = a.read_body(&self.pool, false);
                    let refused = expect(body.map(|b| (status, b)), 200, &from);
                    return refused
                        .and_then(|_| Err(Fail(502, format!("node `{from}`: no image"))));
                }
                Err(e) => Err(e),
            };
            let (len, mut image) =
                image.map_err(|e| Fail(502, format!("node `{from}` did not answer: {e}")))?;
            bytes = len;
            Ok(self.as_holder_streamed(&dst, &file, proposed, len, &mut image))
        };
        // A target that says to come back -- an install of the name under
        // way there, the node going down -- is asked again after its wait
        // ([`ComeBack`]), the source frozen meanwhile.
        let mut asks = ComeBack::new();
        let mut install = || -> Outcome<std::io::Result<(u16, Vec<u8>)>> {
            loop {
                let installed = put()?;
                if !self.come_back(&mut asks, named_wait(&installed)) {
                    return Ok(installed);
                }
            }
        };
        let mut installed = install().map_err(thaw)?;
        if matches!(installed, Ok((409, _))) {
            self.clear_target(tenant, to, "a move").map_err(thaw)?;
            installed = install().map_err(thaw)?;
        }
        // Unanswered, the image may be there all the same, under the
        // identity proposed.
        if let Err(e) = &installed {
            self.left_on(
                tenant,
                to,
                &format!("a move's image whose install went unanswered: {e}"),
                &[proposed],
            );
        }
        let installed = expect(installed, 201, to).map_err(thaw)?;
        let target = instances_at(&fields_of(&installed));
        // The two copies compared before anything points at the target: the
        // install took its image whole, record by record, and still says
        // nothing of the rows it reads from it.
        let compared = match self
            .compared(tenant, (from.as_str(), &src), (to, &dst), bytes)
            .and_then(|c| match c {
                Compared::Differ(why) => Err(Fail(502, why)),
                c => Ok(matches!(c, Compared::Same)),
            }) {
            Ok(compared) => compared,
            Err(why) => {
                self.take_back(
                    tenant,
                    to,
                    "a move undone, its copy not its source's",
                    &target,
                );
                return Err(thaw(why));
            }
        };
        // Its quota goes with it, before the directory points there: the
        // first write the target takes is held to it.
        if let Some(w) = self.send_quota(tenant, to) {
            self.take_back(tenant, to, "a move undone, its quota not taken", &target);
            return Err(thaw(Fail(502, w)));
        }
        // So do its hook secrets, read whole off the frozen source and in
        // this router's memory only until the target took them: a target
        // that did not would answer every event 401 from the flip on, the
        // source gone. Under the move's claim, so no hook's `PUT` lands on
        // the source between this copy and the flip.
        let hooks = self.hook_secrets(tenant, &from).and_then(|set| match set {
            Some(set) => match self.install_hook_set(tenant, to, Some(&set)) {
                Some(w) => Err(w),
                None => Ok(Some(set)),
            },
            None => Ok(None),
        });
        let hooks = match hooks {
            Ok(set) => set,
            Err(w) => {
                self.take_back(
                    tenant,
                    to,
                    "a move undone, its hook secrets not taken",
                    &target,
                );
                return Err(thaw(Fail(502, format!("its hook secrets: {w}"))));
            }
        };

        // The set the target holds, the one the directory records; its
        // copies are sent it as they follow it, below.
        let recorded = hooks.as_deref().map(|set| {
            let (names, version) = names_and_version(set);
            directory::HookSet {
                names,
                version,
                behind: Vec::new(),
            }
        });
        drop(hooks);
        self.step("installed")?;
        // The flip, one block: the target's identity, as a create's is, and
        // the set it holds beside the placement. Recorded after it, a set
        // the directory failed to write was logged and the move answered
        // 200, a tenant with no record before it sending its standby and
        // its replica none. The frozen source noted as left on its node in
        // it, under the identity its freeze answered, and forgotten once
        // its node deleted it: noted only once that `DELETE` failed, a
        // router stopped between the two -- a second or more, the standby
        // routers waited for -- left the source frozen there unnoted, which
        // no repair took back.
        // Bound first: an `if let`'s guard lives through its block, where `thaw` locks it again.
        let placed = self.write_dir().place_with(
            tenant,
            to,
            State::Active,
            directory::Beside {
                instance: Some(target.first().copied()),
                hooks: Some(recorded.as_ref()),
                left: Some(directory::Left {
                    node: &from,
                    why: "a move's source, frozen, left as the move was done: its node had not \
                          deleted it",
                    instances: &source,
                }),
                ..directory::Beside::default()
            },
        );
        if let Err(e) = placed {
            self.take_back(
                tenant,
                to,
                "a move undone, its placement not recorded",
                &target,
            );
            return Err(thaw(internal(e)));
        }
        self.step("flipped")?;
        self.lease_now(to);
        // Its read replicas follow it there, from the next look, which comes
        // at once: the image carried the history, so each goes on from where
        // it stood.
        self.follow_soon();

        // The replica follows the node the tenant is on now: a file there,
        // and the copy on the old node's standby is not this tenant's any
        // more.
        if let Some(w) = self
            .on_standby(to, "PUT", &base)
            .or_else(|| self.sidecars_on_standby(tenant, to))
        {
            fennec_http::log!("tenant `{tenant}` has no replica on `{to}` yet: {w}");
        }
        let paired = self.read_dir().standby(&from).map(str::to_string);
        match (self.on_standby(&from, "DELETE", &base), paired) {
            (Some(w), _) => {
                fennec_http::log!("tenant `{tenant}`'s replica on `{from}`'s standby stayed: {w}")
            }
            (None, Some(s)) => self.forget_placed(tenant, &s),
            (None, None) => {}
        }

        // Its replica follows it there: the image carried the history, so
        // the copy goes on from where it stood. One that will not is taken
        // off, and the tenant given another -- and so is one that no longer
        // fits: in the region the tenant left, or in its new node's zone
        // where the region has a node free in another. Kept there, a
        // failover would promote the tenant back out of its region, or a
        // datacenter lost would take both copies.
        let fits = |r: &String| {
            self.replica_node(to, std::slice::from_ref(r), None, &[])
                .as_ref()
                == Some(r)
        };
        let own = match replica {
            Some(r) if !fits(&r) => {
                fennec_http::log!(
                    "tenant `{tenant}`'s replica on `{r}` does not fit its node `{to}`: \
                     placed again"
                );
                if let Some(w) = self.detach(tenant) {
                    fennec_http::log!("tenant `{tenant}`'s copy on `{r}` stayed: {w}");
                }
                self.replicate(tenant, to)
            }
            Some(r) => match self.attach(tenant, to, &r) {
                Ok(()) => Some(Ok(r)),
                Err(w) => {
                    fennec_http::log!(
                        "tenant `{tenant}`'s replica on `{r}` did not follow it: {w}"
                    );
                    let _ = self.detach(tenant);
                    self.replicate(tenant, to)
                }
            },
            None => self.replicate(tenant, to),
        };

        // From here the tenant is on `to`. The source copy ends its streams
        // as it goes, and the clients reconnect through the router -- a
        // standby router too, which routes from the flip once it has it: the
        // copy goes once every standby keeping up has been sent it, or one
        // in another region forwarded to a node that held the tenant no
        // more, and its client was told 404.
        self.standbys_sent();
        // The note the flip wrote, read before the `DELETE`: forgotten
        // once the source went, unless noted again since.
        let noted = (self.read_dir().leftover(tenant, &from).ok().flatten()).map(|l| l.noted);
        // A copy the directory gives the tenant on `from` now -- its replica
        // placed there, the frozen source taken back for it by its identity
        // -- is no source to delete.
        // Bound first: a `match`'s scrutinee lives through its arms.
        let placed_there = Self::records_file(&self.read_dir(), tenant, &from);
        let cleanup = match placed_there {
            true => Ok((404, Vec::new())),
            false => self.pool.call(&src.addr, "DELETE", &base, &src.token, b""),
        };
        let left = !matches!(cleanup, Ok((204, _)) | Ok((404, _)));
        metrics::moved(true, started.elapsed());
        if !left && !placed_there {
            self.forget_placed(tenant, &from);
        }
        if !left {
            if let Some(n) = noted {
                let forgot = self.write_dir().forget_leftover(tenant, &from, Some(n));
                if let Err(e) = forgot {
                    fennec_http::log!("tenant `{tenant}`'s source on `{from}` stays noted: {e}");
                }
            }
        }
        if left {
            fennec_http::log!(
                "tenant `{tenant}` moved to `{to}`, but its copy on `{from}` could not be \
                 removed; it is frozen there and no longer routed to: noted as left there"
            );
            self.left_on(
                tenant,
                &from,
                &format!(
                    "a move's source, frozen, that would not go once the move was done: {}",
                    said(&from, &cleanup)
                ),
                &source,
            );
        }
        Ok(Response::json(
            200,
            format!(
                "{{\"tenant\":{},\"from\":{},\"to\":{}{},\"bytes\":{},\"ms\":{},\"compared\":{},\
                 \"source_removed\":{}{}}}",
                quote(tenant),
                quote(&from),
                quote(to),
                region_field(&dst.region),
                bytes,
                started.elapsed().as_millis(),
                compared,
                !left,
                replica_field(&own)
            ),
        ))
    }
}

impl Router {
    /// Has `from`, the source of `tenant`'s move `id`, take its writes
    /// again, and records the tenant active there -- `image`, the node the
    /// move's image may be on, noted beside it as holding a file left.
    /// Refused where the node did not say so: its thaw unheard, or another
    /// freeze standing there, the placement left as it is.
    ///
    /// A 404 is done, the node holding nothing to thaw -- but where its
    /// target holds the image all the same: the source's disk was lost, or
    /// the move was done and this directory is a copy taken before it was.
    /// The image is the tenant's only copy, or its live primary, and noted
    /// to be taken back it was deleted within seconds: an operator's.
    fn thaw_source(&self, tenant: &str, from: &str, id: u64, image: Option<&str>) -> Outcome<()> {
        let n = self.node(from)?;
        let target = format!("/_admin/tenants/{tenant}/thaw");
        let answer = self.as_holder(&n, "POST", &target, Some(id), b"");
        let image = match &answer {
            Ok((200, body)) if region::contains(body, b"\"frozen\":true") => {
                return Err(Fail(
                    502,
                    format!(
                        "its source was not thawed: `{from}` holds it frozen, and not by this move"
                    ),
                ))
            }
            Ok((200, _)) => image,
            Ok((404, _)) => match image {
                Some(to) if self.holds_image(tenant, id, to)? => {
                    return Err(Fail(
                        JUDGED,
                        format!(
                            "its source `{from}` holds no file of it, and `{to}` the move's image, \
                             the only copy of it or its primary since, for an operator"
                        ),
                    ))
                }
                _ => None,
            },
            _ => {
                let w = said(from, &answer);
                return Err(Fail(502, format!("its source was not thawed: {w}")));
            }
        };
        let image = image.map(|node| self.image_left(tenant, node, Some(id)));
        let beside = directory::Beside {
            left: image.as_ref().map(FileLeft::noted),
            ..directory::Beside::default()
        };
        self.write_dir()
            .place_with(tenant, from, State::Active, beside)
            .map_err(internal)?;
        // A move onto its replica's node took that copy off first: given
        // another by a repair, as an attach that failed is tried again.
        if self.cfg.replicas && self.read_dir().copy_of(tenant).is_none() {
            self.try_again();
        }
        Ok(())
    }

    /// How `tenant`'s image left on `node` by a move is noted there, as its
    /// placement goes on without it: why, and the identities its node takes
    /// the file back by -- the one the move `id` proposed for it, and those
    /// a file already noted there carries, which a move stopped before it
    /// cleared its target left in place: noted under the new one alone, that
    /// file was an operator's from then on, and every move onto the node
    /// refused. With no `id`, the image is one the router this one took over
    /// from may have pointed the tenant at, holding writes no other copy
    /// does: an operator's.
    fn image_left(&self, tenant: &str, node: &str, id: Option<u64>) -> FileLeft {
        let noted = self.read_dir().leftover(tenant, node).ok().flatten();
        let mut instances = noted.map_or(Vec::new(), |l| l.instances);
        instances.extend(id.filter(|id| !instances.contains(id)));
        FileLeft {
            node: node.into(),
            why: match id {
                Some(_) => "a move's image, its router stopped before the move was done",
                None => {
                    "a move's image, the tenant's primary for a while where the router before \
                     this one ended the move: it may hold writes no other copy does"
                }
            }
            .into(),
            instances,
        }
    }

    /// The moves an operator is to judge ([`Router::undo_moves`]).
    fn judged(&self) -> std::sync::MutexGuard<'_, HashMap<String, u64>> {
        self.judged.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The moves whose source a look found frozen ([`Router::hold_source`]).
    fn stood(&self) -> std::sync::MutexGuard<'_, HashMap<String, u64>> {
        self.stood.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Undoes `tenant`'s move inside this directory where one was left in
    /// its middle ([`directory::OwnMove`]), under the tenant's claim: its
    /// source thawed, then its image, noted as left on its target in the
    /// block that records the tenant active, taken back at once where that
    /// node is `there`, and by a repair otherwise. Nothing where none was.
    pub(crate) fn undo_move(&self, tenant: &str, there: bool) -> Outcome<()> {
        let Some(m) = self.read_dir().own_move(tenant) else {
            return Ok(());
        };
        if let (Some(to), false) = (&m.to, m.ours) {
            self.never_flipped(&m, to)?;
        }
        {
            let _one = self.holding.lock().unwrap_or_else(|e| e.into_inner());
            self.thaw_source(tenant, &m.from, m.id, m.to.as_deref())?;
        }
        fennec_http::log!(
            "tenant `{tenant}`'s move off `{}`, left in its middle, is undone: it takes writes \
             there",
            m.from
        );
        if let (Some(to), true) = (&m.to, there) {
            self.reclaim_noted(tenant, to);
        }
        Ok(())
    }

    /// Whether `to` holds the image of `tenant`'s move `id`. A file its node
    /// cannot vouch for may be the image; a node this directory no longer
    /// has holds none an operator kept.
    fn holds_image(&self, tenant: &str, id: u64, to: &str) -> Outcome<bool> {
        let Ok(dst) = self.node(to) else {
            return Ok(false);
        };
        match self.carried_on(tenant, to, &dst) {
            Ok(carried) => Ok(carried.is_some_and(|ids| ids.is_empty() || ids.contains(&id))),
            Err(w) => Err(Fail(
                502,
                format!("whether its move to `{to}` was done is not known: {w}"),
            )),
        }
    }

    /// What `tenant`'s file on `node`, `n`, carries: `None` where it holds
    /// none, no identity where the node cannot vouch for the one there, and
    /// the node's words where it did not say. Asked to take back a file of
    /// an identity none has, a node takes nothing and says it -- to a router
    /// no other has superseded.
    fn carried_on(
        &self,
        tenant: &str,
        node: &str,
        n: &Node,
    ) -> std::result::Result<Option<Vec<u64>>, String> {
        let none = fennec_http::instance::text(fennec_http::replication::fresh_id());
        let target = format!("/_admin/tenants/{tenant}/reclaim");
        let body = format!("{{\"instances\":[{}]}}", quote(&none));
        let answer = self.as_holder(n, "POST", &target, None, body.as_bytes());
        match &answer {
            Ok((200, _)) => Ok(None),
            Ok((409, b)) if fields_of(b).iter().any(|(k, _)| k == "instance") => {
                Ok(Some(instances_at(&fields_of(b))))
            }
            _ => Err(said(node, &answer)),
        }
    }

    /// Has the source of `m` hold its tenant frozen: a move this router may
    /// not undo by itself ([`Self::never_flipped`]), its target maybe the
    /// tenant's primary for a while. A node keeps such a freeze beside the
    /// file and has it over its restarts (`fennec_http::tenants`). One of
    /// 0.2.0 or 1.0.0-rc.1 has it in its memory: started again, for its
    /// upgrade or after a crash, it answered writes 200 beside the target's,
    /// each copy then holding acknowledged writes the other lacks. So each
    /// look asks the node whether it has the tenant frozen still.
    ///
    /// Frozen, whoever by, it is asked for nothing: an older node waits out
    /// the tenant's requests in flight at each freeze, every read after it
    /// behind the longest of them, and takes over another's with it. Not
    /// frozen, it is frozen by the move's name where a look found it so
    /// before, or the move is an operator's to judge. Any other never was as
    /// far as this router can tell -- its freeze never reached it, or the
    /// move was undone since and this directory's copy is behind that -- and
    /// frozen, a tenant that took its writes throughout was refused them for
    /// as long as the target was down.
    ///
    /// A freeze another made meanwhile is left as it is
    /// (`Tenants::hold_as`), a hand's or that of a move another router
    /// makes: taken over by this move's name, it ended with this one's thaw.
    ///
    /// Only the file the directory names, as its node says which it holds --
    /// one of 0.2.0 where it is asked to take a file back, saying so in its
    /// log. Another is one an operator put in the source's place
    /// (`deploy/RUNBOOK.md`, *A move left in its middle*), whose hook
    /// secrets, set next, a frozen tenant refuses; or the tenant's primary,
    /// moved back since where this directory is far behind. What is not
    /// answered is asked again at the next look.
    fn hold_source(&self, m: &directory::OwnMove) {
        // Another look's hold, or an undo's thaw: this one's comes next.
        let _one = match self.holding.try_lock() {
            Ok(one) => one,
            Err(TryLockError::Poisoned(e)) => e.into_inner(),
            Err(TryLockError::WouldBlock) => return,
        };
        let (moving, placed) = {
            let dir = self.read_dir();
            let placed = dir.placed_instance(&m.tenant, &m.from);
            (dir.own_move(&m.tenant), placed)
        };
        let Ok(n) = self.node(&m.from) else {
            return;
        };
        // Ended since `m` was read.
        if moving.as_ref() != Some(m) {
            return;
        }
        match self.has_frozen(&n, &m.tenant) {
            Some(false) => {}
            Some(true) => {
                self.stood().insert(m.tenant.clone(), m.id);
                return;
            }
            None => return,
        }
        let stood = self.stood().get(&m.tenant) == Some(&m.id);
        if !stood && self.judged().get(&m.tenant) != Some(&m.id) {
            return;
        }
        let base = format!("/_admin/tenants/{}", m.tenant);
        let lineage = format!("{base}/lineage");
        let named = match self.pool.call(&n.addr, "GET", &lineage, &n.token, b"") {
            Ok((200, body)) => instances_at(&fields_of(&body)),
            _ => Vec::new(),
        };
        let there = match named.is_empty() {
            false => named,
            true => match self.carried_on(&m.tenant, &m.from, &n) {
                Ok(Some(ids)) => ids,
                _ => return,
            },
        };
        if there.is_empty() || placed.is_none_or(|id| there.contains(&id)) {
            let hold = br#"{"hold":true}"#;
            let answer = self.as_holder(&n, "POST", &format!("{base}/freeze"), Some(m.id), hold);
            if matches!(answer, Ok((200, _))) {
                fennec_http::log!(
                    "tenant `{}` took writes on `{}`, the source of a move not undone: frozen \
                     again",
                    m.tenant,
                    m.from
                );
            }
        }
    }

    /// Whether `n` has `tenant` frozen: it lists what it has open, and a
    /// frozen tenant is never closed. `None` where it did not say.
    fn has_frozen(&self, n: &Node, tenant: &str) -> Option<bool> {
        let open = self
            .pool
            .call(&n.addr, "GET", "/_admin/open", &n.token, b"");
        let Ok((200, body)) = open else {
            return None;
        };
        let open = fennec_core::json::parse_json(&String::from_utf8_lossy(&body));
        let Ok(Value::List(open)) = open else {
            return None;
        };
        let frozen = |t: &[(String, Value)]| {
            field(t, "name") == Some(tenant)
                && (t.iter()).any(|(k, v)| k == "frozen" && *v == Value::Bool(true))
        };
        Some((open.iter()).any(|t| matches!(t, Value::Object(t) if frozen(t))))
    }

    /// Waits for the next look at the moves left ([`Self::undo_moves`]):
    /// [`readers::CHECK_EVERY`], and [`LOOK_SOON`] for a while after a move
    /// failed whose source did not hear its thaw, or the router started, as
    /// long as a move of its own is left. That source is its tenant's one
    /// copy, its node as a rule starting again, and holds every write from
    /// the moment it answers until it is thawed.
    pub(crate) fn next_look(&self) {
        let own = || self.read_dir().own_moves().iter().any(|m| m.ours);
        let (until, wake) = &self.looks;
        let until = until.lock().unwrap_or_else(|e| e.into_inner());
        let wait = match Instant::now() < *until && own() {
            true => LOOK_SOON,
            false => readers::CHECK_EVERY,
        };
        let _ = wake.wait_timeout(until, wait);
    }

    /// Has the looks at the moves left come soon, from now on
    /// ([`Self::next_look`]): a source did not hear its thaw.
    pub(crate) fn look_soon(&self) {
        let (until, wake) = &self.looks;
        *until.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now() + LOOK_SOON_FOR;
        wake.notify_all();
    }

    /// One look at the moves left ([`Self::undo_moves`]), as their thread
    /// makes ([`Self::start_following`]): a test's.
    #[doc(hidden)]
    pub fn look_at_moves(&self) {
        self.undo_moves(false);
    }

    /// Has the looks at the moves left come [`readers::CHECK_EVERY`] from now
    /// on, as past [`LOOK_SOON_FOR`] they do: a test's of what makes them
    /// come sooner again, which has no minute to wait.
    #[doc(hidden)]
    pub fn settle_looks(&self) {
        let (until, wake) = &self.looks;
        *until.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
        wake.notify_all();
    }

    /// Refuses to undo the move `m`, begun on another history than this
    /// directory's, unless its target says it was never flipped. A router
    /// promoted behind the one it took over from may not hold the flip:
    /// the target then took writes its source, thawed, would be served in
    /// place of. Its target holding none of the move's image, or the very
    /// rows its frozen source does at one change, took none.
    ///
    /// An operator's ([`JUDGED`]) only on what the two nodes answered: a
    /// digest unanswered -- its call cut, its node restarting -- is a 502
    /// the next look asks again. Taken for two copies that differ, one lost
    /// answer left the source frozen for good.
    fn never_flipped(&self, m: &directory::OwnMove, to: &str) -> Outcome<()> {
        if !self.holds_image(&m.tenant, m.id, to)? {
            return Ok(());
        }
        let (src, dst) = (self.node(&m.from)?, self.node(to)?);
        // Waited for as an image of the most an install takes is.
        let why = match self.compared(&m.tenant, (&m.from, &src), (to, &dst), 1 << 30) {
            Ok(Compared::Same) => return Ok(()),
            Ok(Compared::Differ(w)) => w,
            Ok(Compared::Unknown) => "the two copies cannot be compared".to_string(),
            // One of them gone: the source, where the target still has it.
            Err(Fail(404, w)) if self.holds_image(&m.tenant, m.id, to)? => w,
            Err(Fail(404, _)) => return Ok(()),
            Err(unanswered) => return Err(unanswered),
        };
        Err(Fail(
            JUDGED,
            format!(
                "its move to `{to}` may have been done by the router this one took over from, for \
                 an operator: {why}"
            ),
        ))
    }

    /// Undoes each move inside this directory left in its middle -- by a
    /// router stopped there, this one or the one it took over from, or by
    /// a source that never heard its thaw -- as its nodes answer: at the
    /// router's start, at every look after ([`Self::next_look`]) and at each
    /// repair. The tenants whose move is left, and why. One whose claim is
    /// held is passed over: the move under way is its own.
    ///
    /// The nodes are asked for before the claim is taken: held through
    /// every call to a source cut off, it kept a failover from the tenant.
    /// One an operator is to judge ([`JUDGED`]) is said once and looked at
    /// again only where a repair `asked`: its two copies were walked whole
    /// at every look. By its own id: kept by its tenant's name, a move
    /// judged once and ended by an operator had every later one of the
    /// tenant passed over. Its source is looked after at every look all the
    /// same, as that of any move another router may have ended is
    /// ([`Self::hold_source`]).
    pub(crate) fn undo_moves(&self, asked: bool) -> Vec<(String, String)> {
        if self.read_dir().following() || self.stopped() {
            return Vec::new();
        }
        let left = self.read_dir().own_moves();
        // An operator's, unasked: its source held and no more.
        let held = match asked {
            true => HashMap::new(),
            false => self.judged().clone(),
        };
        let mut nodes = std::collections::BTreeMap::new();
        let mut answers = |node: &str| {
            *nodes.entry(node.to_string()).or_insert_with(|| {
                let n = self.node(node);
                n.is_ok_and(|n| upstream::answers_health(&n.addr, LEFT_ANSWERS))
            })
        };
        let mut failed = Vec::new();
        for m in left {
            if self.claimed(&m.tenant) {
                continue;
            }
            // Marked by an export that failed, and exported again since: the
            // source stands frozen for that move's finish, and a node from
            // before a freeze's name thaws it at any router's word.
            if m.to.is_none() && self.left_region(&m.tenant, &m.from) {
                let w = "its move is not undone: a move of it to another region landed, which a \
                         repair of the global router finishes";
                failed.push((m.tenant, w.into()));
                continue;
            }
            if !answers(&m.from) {
                let w = format!("its move is not undone: `{}` does not answer", m.from);
                failed.push((m.tenant, w));
                continue;
            }
            if m.to.is_some() && !m.ours {
                self.hold_source(&m);
            }
            if held.get(&m.tenant) == Some(&m.id) {
                continue;
            }
            let to = (m.to.clone()).filter(|to| self.read_dir().node(to).is_some());
            let there = to.as_deref().is_some_and(&mut answers);
            if let (Some(to), false, false) = (&to, there, m.ours) {
                let w = format!("its move is not undone: its target `{to}` does not answer");
                failed.push((m.tenant, w));
                continue;
            }
            let Ok(_claim) = self.claim_by(&m.tenant, By::Look, false) else {
                continue;
            };
            match self.undo_move(&m.tenant, there) {
                Ok(()) => {
                    self.judged().remove(&m.tenant);
                    self.stood().remove(&m.tenant);
                }
                Err(Fail(status, w)) => {
                    let w = format!("its move is not undone: {w}");
                    if status == JUDGED
                        && self.judged().insert(m.tenant.clone(), m.id) != Some(m.id)
                    {
                        fennec_http::log!("tenant `{}`: {w}", m.tenant);
                        // Held from here on, whatever a look found it.
                        if !m.ours {
                            self.hold_source(&m);
                        }
                    }
                    failed.push((m.tenant, w));
                }
            }
        }
        failed
    }

    /// A move's two copies compared before its flip: the source, frozen, and
    /// the target its install made, each asked what it holds
    /// (`GET /_admin/tenants/<t>/digest`, `fennec_http::digest`), both at
    /// once. The same where they hold the same rows at the same change, of
    /// the source's lineage where it has one -- an image of none takes a
    /// lineage of its own at its open on a node keeping replicas, which
    /// says nothing of its rows. Not known, the move going on as it went
    /// before the route, where either node predates it (404, `no such
    /// admin endpoint`, as 0.2.0 answers a path it does not know) or the
    /// two hash a row two ways (`version`): routers upgrade before nodes,
    /// so a fleet half upgraded moves its tenants as before. Any other
    /// answer, and two copies that differ, fail the move before anything
    /// points at the target, both digests named, for the caller to undo it
    /// as a failed install is undone. Each answer is waited for past the
    /// pool's timeout as long as an `image` of that many bytes may take to
    /// walk ([`digest_wait`]).
    fn compared(
        &self,
        tenant: &str,
        from: (&str, &Node),
        to: (&str, &Node),
        image: u64,
    ) -> Outcome<Compared> {
        let path = format!("/_admin/tenants/{tenant}/digest");
        let held = digest_wait(image);
        let ask = |n: &Node| -> std::io::Result<(u16, Vec<u8>)> {
            let bearer = format!("Bearer {}", n.token.as_str());
            let asked = [("Authorization", bearer.as_str())];
            let none = upstream::Flying::NONE;
            let a = (self.pool).send_held(&n.addr, "GET", &path, &asked, b"", held, None, none)?;
            let status = a.status;
            Ok((status, a.read_body(&self.pool, false)?))
        };
        let started = Instant::now();
        // The target asked on a thread of its own while the source is asked
        // here, each walking its own copy; one that cannot be made, asked
        // after.
        let (source, target) = std::thread::scope(|s| {
            let there = std::thread::Builder::new().spawn_scoped(s, || ask(to.1));
            let here = ask(from.1);
            let there = match there {
                Ok(t) => t
                    .join()
                    .unwrap_or_else(|_| Err(std::io::Error::other("its call panicked"))),
                Err(_) => ask(to.1),
            };
            (here, there)
        });
        let (Some(source), Some(target)) = (held_in(source, from.0)?, held_in(target, to.0)?)
        else {
            fennec_http::log!(
                "tenant `{tenant}`'s copies on `{}` and `{}` not compared: a node predates \
                 /_admin/tenants/<t>/digest",
                from.0,
                to.0
            );
            return Ok(Compared::Unknown);
        };
        if source.version != target.version {
            fennec_http::log!(
                "tenant `{tenant}`'s copies on `{}` and `{}` not compared: their digests are of \
                 versions {} and {}",
                from.0,
                to.0,
                source.version,
                target.version
            );
            return Ok(Compared::Unknown);
        }
        let mut differ = Vec::new();
        if source.lineage.is_some() && source.lineage != target.lineage {
            differ.push(format!(
                "lineage {} on `{}`, {} on `{}`",
                source.lineage.as_deref().unwrap_or("none"),
                from.0,
                target.lineage.as_deref().unwrap_or("none"),
                to.0
            ));
        }
        if source.seq != target.seq {
            differ.push(format!(
                "change {} on `{}`, {} on `{}`",
                source.seq, from.0, target.seq, to.0
            ));
        }
        let names: std::collections::BTreeSet<&str> = (source.collections.iter())
            .chain(&target.collections)
            .map(|(c, _)| c.as_str())
            .collect();
        let of = |h: &Held, c: &str| {
            (h.collections.iter())
                .find_map(|(n, d)| (n == c).then(|| d.clone()))
                .unwrap_or_else(|| "no such collection".into())
        };
        for c in names {
            let (here, there) = (of(&source, c), of(&target, c));
            if here != there {
                differ.push(format!(
                    "`{c}`: {here} on `{}`, {there} on `{}`",
                    from.0, to.0
                ));
            }
        }
        if differ.is_empty() {
            fennec_http::log!(
                "tenant `{tenant}`'s copies on `{}` and `{}` hold the same rows at change {}, \
                 compared in {} ms",
                from.0,
                to.0,
                source.seq,
                started.elapsed().as_millis()
            );
            return Ok(Compared::Same);
        }
        let why = format!(
            "tenant `{tenant}`'s copy on `{}` does not hold what its source on `{}` does: {}",
            to.0,
            from.0,
            differ.join("; ")
        );
        fennec_http::log!("{why}");
        Ok(Compared::Differ(why))
    }
}

/// A tenant's file as it is noted left on its node: a move's image
/// ([`Router::image_left`]), a deleted tenant's ([`Router::take_back_placed`]).
struct FileLeft {
    node: String,
    why: String,
    instances: Vec<u64>,
}

impl FileLeft {
    fn noted(&self) -> directory::Left<'_> {
        directory::Left {
            node: &self.node,
            why: &self.why,
            instances: &self.instances,
        }
    }
}

/// What a move's two copies were found to hold ([`Router::compared`]).
#[derive(Debug, PartialEq)]
enum Compared {
    Same,
    /// What each holds, both named.
    Differ(String),
    /// Not compared: a node of the two cannot say, or not in one tongue.
    Unknown,
}

/// The rate a copy's digest is waited for at the least, in bytes of the
/// image a second. A node writes nothing of its answer until its walk is
/// done, and the walk reads every row of the copy: bounded by the pool's
/// timeout alone (`--upstream-timeout`, the deploy kit's 10 s), the walk
/// of a 1 GiB image -- the most an install takes (`max_import`) -- read
/// cold off a cloud volume's baseline 125 MiB a second would take 8 of
/// those 10 s, and a node under load past them failed every move of its
/// tenant. 32 MiB a second, a seventeenth of the walk's 560 MB over a file
/// in the page cache and a quarter of that volume's, waits 32 s more for
/// such an image: what a node that hangs holds the frozen source past the
/// timeout.
const DIGEST_WALKED: u64 = 32 << 20;

/// How much longer than the pool's timeout a move waits for each copy's
/// digest of an image of `bytes` ([`DIGEST_WALKED`]).
fn digest_wait(bytes: u64) -> Duration {
    Duration::from_secs(bytes.div_ceil(DIGEST_WALKED))
}

/// What a node said a copy of a tenant holds ([`Router::compared`]).
#[derive(Debug, PartialEq)]
struct Held {
    /// How its rows were hashed (`fennec_http::digest::VERSION`).
    version: i64,
    lineage: Option<String>,
    seq: i64,
    /// Each collection's rows and digest, as `<rows> rows, digest <hex>`.
    collections: Vec<(String, String)>,
}

/// `answer`, a node's to `GET /_admin/tenants/<t>/digest`: `None` from a
/// node that predates the route, which answers any path below `/_admin/`
/// it does not know 404, `no such admin endpoint`; a refusal or an answer
/// holding no digest the move's failure.
fn held_in(answer: std::io::Result<(u16, Vec<u8>)>, node: &str) -> Outcome<Option<Held>> {
    if let Ok((404, body)) = &answer {
        if words(body).contains("no such admin endpoint") {
            return Ok(None);
        }
    }
    let body = expect(answer, 200, node)?;
    let fields = fields_of(&body);
    let at = |key: &str| fields.iter().find_map(|(k, v)| (k == key).then_some(v));
    let int = |v: Option<&Value>| match v {
        Some(Value::Int(i)) => Some(*i),
        _ => None,
    };
    let collections = match at("collections") {
        Some(Value::Object(cs)) => cs
            .iter()
            .map(|(name, v)| {
                let Value::Object(f) = v else {
                    return None;
                };
                let field = |key: &str| f.iter().find_map(|(k, v)| (k == key).then_some(v));
                match (int(field("rows")), field("digest")) {
                    (Some(rows), Some(Value::Text(d))) => {
                        Some((name.clone(), format!("{rows} rows, digest {d}")))
                    }
                    _ => None,
                }
            })
            .collect::<Option<Vec<_>>>(),
        _ => None,
    };
    match (int(at("version")), int(at("seq")), collections) {
        (Some(version), Some(seq), Some(collections)) => Ok(Some(Held {
            version,
            lineage: text_at(&fields, "lineage").map(str::to_owned),
            seq,
            collections,
        })),
        _ => Err(Fail(
            502,
            format!("node `{node}` answered no digest: {}", words(&body)),
        )),
    }
}

/// What holds a tenant's claim ([`Router::claim`]).
#[derive(Clone, Copy, PartialEq)]
enum By {
    /// An operation: a create, a move, a repair of it.
    Operation,
    /// A look at the moves left ([`Router::undo_moves`]).
    Look,
}

struct Claim<'a> {
    router: &'a Router,
    tenant: String,
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        self.router
            .busy
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.tenant);
        self.router.freed.notify_all();
    }
}

/// The `version` a node's answer of a tenant's hook secrets names -- a
/// hook's `PUT`, a listing -- empty where it names none.
fn version_in(body: &[u8]) -> String {
    let text = String::from_utf8_lossy(body);
    let fields = fennec_core::json::parse_object(&text).unwrap_or_default();
    (fields.into_iter())
        .find_map(|(k, v)| match (k.as_str(), v) {
            ("version", fennec_core::prelude::Value::Text(t)) => Some(t),
            _ => None,
        })
        .unwrap_or_default()
}

/// A set of hook secrets holding no hook, as `hook-secrets` answers it:
/// what a copy is sent where its primary holds none.
const NO_HOOKS: &[u8] = br#"{"version":null,"hooks":{}}"#;

/// The hooks' names and the version a set of hook secrets holds, as
/// `hook-secrets` answers it: the names its object's keys, and none, with
/// an empty version, where it holds no hook. Its secrets are read past.
pub(crate) fn names_and_version(set: &[u8]) -> (Vec<String>, String) {
    use fennec_core::prelude::Value;
    let text = String::from_utf8_lossy(set);
    let Ok(Value::Object(fields)) = fennec_core::json::parse_json(&text) else {
        return (Vec::new(), String::new());
    };
    let (mut names, mut version) = (Vec::new(), String::new());
    for (k, v) in fields {
        match (k.as_str(), v) {
            ("version", Value::Text(t)) => version = t.to_string(),
            ("hooks", Value::Object(hooks)) => names = hooks.into_iter().map(|(n, _)| n).collect(),
            _ => {}
        }
    }
    if names.is_empty() {
        version.clear();
    }
    (names, version)
}

/// The answer a node gave, if it is the expected status; its body otherwise
/// becomes the error.
fn expect(got: std::io::Result<(u16, Vec<u8>)>, want: u16, node: &str) -> Outcome<Vec<u8>> {
    match got {
        Ok((status, body)) if status == want => Ok(body),
        Ok((status, body)) => Err(Fail(
            if status >= 500 { 502 } else { status },
            format!("node `{node}`: {}", words(&body)),
        )),
        Err(e) => Err(Fail(502, format!("node `{node}` did not answer: {e}"))),
    }
}

impl Router {
    /// Records `tenant` promoted on `to`, and the lineage its node says the
    /// promoted file is of (`"lineage"`): the tenant's own as a promotion
    /// keeps it -- or, another file of it promoted by force, one of its
    /// own, which the tenant is of from then on, the one before kept as one
    /// it was so that its read replicas are bound to it again rather than
    /// refuse it. A tenant whose lineage was not known is of the one said;
    /// a node from before lineages says none. Then the history the
    /// promotion forked (`"history"`), which the copy promoted at the next
    /// failover must hold. `from`, the node the tenant was failed over
    /// off, goes into the placement's own statement (`failed_from`), and
    /// all of it into one block ([`Directory::place_promoted`]).
    fn promoted(
        &self,
        tenant: &str,
        to: &str,
        from: Option<&str>,
        answer: &[u8],
    ) -> fennec_core::error::Result<()> {
        let fields = fields_of(answer);
        let said = |key: &str| text_at(&fields, key).map(str::to_owned);
        let (lineage, history) = (said("lineage"), said("history"));
        // The placement, and in its block the identity the promotion minted
        // -- the file an attach finds once a failover takes the tenant off
        // it -- the lineage, rarely another, and the history: one sync, as
        // the placement alone was.
        let promoted = directory::Promoted {
            instance: Some(instances_at(&fields).first().copied()),
            lineage: lineage.as_deref(),
            history: history.as_deref(),
        };
        self.write_dir().place_promoted(tenant, to, from, promoted)
    }
}

/// What a promoted copy knew of its primary, as its node's answer says it
/// (`fennec_http::replication::Heard`): whether it was connected, how many
/// writes behind its primary's disk and how long before it last heard from
/// it, -1 for never. `None` each where the node does not say: one older
/// than the fields.
type Heard = (Option<bool>, Option<i64>, Option<i64>);

fn copy_heard(answer: &[u8]) -> Heard {
    let fields = fields_of(answer);
    let at = |key: &str| fields.iter().find(|(k, _)| k == key).map(|(_, v)| v);
    let int = |key: &str| match at(key) {
        Some(Value::Int(n)) => Some(*n),
        _ => None,
    };
    let connected = match at("connected") {
        Some(Value::Bool(b)) => Some(*b),
        _ => None,
    };
    (connected, int("behind"), int("last_contact_ms"))
}

/// A promoted copy's [`Heard`] in a log line's words, saying what it was
/// not sent is lost unless it was connected, nothing behind, and heard from
/// within two keep-alives ([`STALE_MS`]) -- a node too old to say any of it
/// included.
fn heard_words((connected, behind, contact): Heard) -> String {
    let Some(connected) = connected else {
        return "its node too old to say what the copy knew of its primary: \
                what it was not sent is lost"
            .into();
    };
    let heard = match contact {
        Some(ms) if ms >= 0 => format!("last heard from it {ms} ms before"),
        _ => "never heard from it since it opened".into(),
    };
    let recent = contact.is_some_and(|ms| (0..=STALE_MS).contains(&ms));
    format!(
        "its copy {} its primary, {} writes behind it as it last said, {heard}{}",
        if connected {
            "connected to"
        } else {
            "not connected to"
        },
        behind.unwrap_or(0),
        if connected && behind == Some(0) && recent {
            ""
        } else {
            ": what it was not sent is lost"
        }
    )
}

/// How long a copy may have gone unheard from and still be counted on to
/// hold what its primary sent: twice a keep-alive's `ALIVE`. A copy stays
/// `connected` until a read of its stream fails -- at once where its
/// primary's process was killed, `SILENCE` (10 s) on where its machine was
/// lost or cut off, past a 5 s lease's lapse -- so one heard from longer
/// ago may have been sent nothing for that long.
const STALE_MS: i64 = 2 * fennec_http::replication::ALIVE.as_millis() as i64;

/// The lineage a node's answer names (`"lineage": "<8 hex>"`): the one it
/// made a tenant of, or took one's image in at.
pub(crate) fn lineage_in(body: &[u8]) -> Option<String> {
    text_at(&fields_of(body), "lineage").map(str::to_owned)
}

/// What `node` said to a call: its status and answer, or that it did not
/// answer -- why a file stayed where the router meant to take it off.
#[cold]
fn said(node: &str, answer: &std::io::Result<(u16, Vec<u8>)>) -> String {
    match answer {
        Ok((status, body)) => format!("`{node}` answered {status}: {}", words(body)),
        Err(e) => format!("`{node}` did not answer: {e}"),
    }
}

/// A node's answer as a log line or an error shows it, cut and escaped
/// (`replication::peer_words_within`): whoever answers at a node's address,
/// or stands on a plain-HTTP hop before it, wrote lines of its own -- a
/// newline and the next line's prefix, a terminal's escapes -- into the
/// router's log and its answers, as long as the node's answer ran.
#[cold]
fn words(body: &[u8]) -> String {
    fennec_http::replication::peer_words_within(body.trim_ascii(), NODE_SHOWN)
}

/// A node's refusal passed on to the router's caller under the node's
/// status: the `error` its JSON body says, read once, as the node would
/// have answered it itself. `words` quotes the body whole, braces and all,
/// so a schema the node refused at a create reached its caller as the
/// node's JSON nested in a string inside the router's `error`, its quotes
/// escaped twice over. A body naming no `error` text, or one longer than a
/// node's words are shown, is shown as `words` shows any answer.
#[cold]
fn refusal(body: &[u8]) -> String {
    match text_at(&fields_of(body), "error") {
        Some(e) if e.chars().nth(NODE_SHOWN).is_none() => e.to_owned(),
        _ => words(body),
    }
}

/// A node's refusal answered as the router's own: under the node's status,
/// its words as [`refusal`] reads them, and what else the node said a
/// client acts on -- the `code` a program branches on, the `quota` it hit,
/// and when to come back (`retry_after`, `retry_after_ms`) -- with
/// `Retry-After` and `Fennec-Quota` written from them, since the pool hands
/// back a node's body and not its head: the body says the wait too, as
/// every 503 and 429 of a node does. A `Fail` carries words alone, and a
/// node's 503 at a delete -- the node shutting down, a create of the name
/// under way -- reached the router's caller with no wait to honour, where
/// every 503 says when to come back; one whose body names none (a proxy's)
/// is told a second, as the node's own are. An answer, not a `Fail`, at its
/// two callers: the delete and a create's schema, the tenant taken back.
#[cold]
fn relayed(status: u16, body: &[u8]) -> Response {
    let fields = fields_of(body);
    let wait = |k: &str| {
        fields.iter().find_map(|(f, v)| match v {
            Value::Int(n) if f == k && *n >= 0 => Some(*n as u64),
            _ => None,
        })
    };
    let mut out = String::from("{\"error\":");
    fennec_core::json::escape_into(&mut out, &refusal(body));
    for k in ["code", "quota"] {
        if let Some(t) = text_at(&fields, k) {
            out.push_str(&format!(",{}:", quote(k)));
            fennec_core::json::escape_into(&mut out, t);
        }
    }
    let ms = wait("retry_after_ms");
    let secs = wait("retry_after")
        .or(ms.map(|m| m.div_ceil(1000).max(1)))
        .or((status == 503).then_some(1));
    if let Some(s) = secs {
        out.push_str(&format!(",\"retry_after\":{s}"));
    }
    if let Some(m) = ms {
        out.push_str(&format!(",\"retry_after_ms\":{m}"));
    }
    out.push('}');
    let mut answer = Response::json(status, out);
    if let Some(s) = secs {
        answer = answer.header("Retry-After", &s.to_string());
    }
    match text_at(&fields, "quota") {
        Some(q) => answer.header(fennec_http::quota::HEADER, q),
        None => answer,
    }
}

/// The most of a node's answer [`words`] shows: a node's refusal whole, its
/// JSON's braces and all -- the lineage refusal a failover meets is 313
/// bytes, and a stream's 200 cut it before the `force` it names -- and a
/// line no longer than a few of them.
const NODE_SHOWN: usize = 2_000;

/// `{tenant, why}`, a failure's entry in a list of them.
fn why(tenant: &str, why: &str) -> String {
    format!("{{\"tenant\":{},\"why\":{}}}", quote(tenant), quote(why))
}

/// What an answer says of a tenant's own replica: where it went, or why it
/// went nowhere.
fn replica_field(own: &Option<std::result::Result<String, String>>) -> String {
    match own {
        None => String::new(),
        Some(Ok(on)) => format!(",\"replica_on\":{}", quote(on)),
        Some(Err(w)) => format!(",\"unreplicated\":{}", quote(w)),
    }
}

/// The names in a node's `GET /_admin/tenants`, a JSON array of strings.
fn names_in(body: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(body);
    text.trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .split(',')
        .map(|n| n.trim().trim_matches('"').to_string())
        .filter(|n| !n.is_empty())
        .collect()
}

/// The route a request is counted under, by its first segment.
fn route_of(req: &Request) -> Route {
    match req.segments().first() {
        Some(&"t") => tenant_route(req),
        Some(&"_shard") => Route::Shard,
        Some(&"_replication") => Route::Replication,
        Some(&"_metrics") => Route::Metrics,
        _ => Route::Other,
    }
}

/// The route a tenant's request is counted under: `call` for a named
/// statement called by its path, `/t/<tenant>/_call/<name>` -- the path a
/// router tells one call from another by without reading a body, its name
/// never a label -- `tenant` for every other. Read off the path's segments
/// with nothing allocated: asked as a forwarded request is counted and as
/// it is timed.
fn tenant_route(req: &Request) -> Route {
    let mut segs = req.path.split('/').filter(|s| !s.is_empty());
    match (segs.next(), segs.next(), segs.next()) {
        (Some("t"), Some(_), Some("_call")) => Route::Call,
        _ => Route::Tenant,
    }
}

/// Headers that describe one connection, not the message: never forwarded.
fn hop_by_hop(name: &str) -> bool {
    [
        "connection",
        "keep-alive",
        "transfer-encoding",
        "te",
        "trailer",
        "upgrade",
        "proxy-authorization",
        "proxy-authenticate",
        "content-length",
        // Asks for a `100` before the body, which goes with its head here: a
        // proxy in front of the node answered it all the same.
        "expect",
    ]
    .iter()
    .any(|h| name.eq_ignore_ascii_case(h))
}

/// The client's headers a forward sends on: not the connection's, not the
/// router's own name for its client -- what a client sent under it is
/// dropped, and the router's put in its place, which the node believes
/// from the router alone -- nor the global entry's, which is this
/// router's to read, nor any of Cloudflare Access's (`Cf-Access-*`): the
/// entry's service token, which admitted the request at the edge, and the
/// JWT Access adds for it (`Cf-Access-Jwt-Assertion`), a credential for the
/// router's hostname that is no node's to see -- nor the request id the
/// router sends, nor,
/// while it traces, the client's trace context, which the router's own
/// replaces -- nor an `Origin` the router answers for under `cfg`'s
/// `--http-cors` ([`fennec_http::cors::vouched`]): the page reads the
/// router's CORS rule in place of the node's, so a node asking a page's
/// origin, as one with no token does, is not asked again by a rule of its
/// own the page never sees; an origin the router does not answer for goes
/// on, for the node to judge.
///
/// And the `Host` the client reached the router by, as
/// `X-Forwarded-Host` ([`fennec_http::cors::FORWARDED_HOST`]), in place
/// of any the client sent: the node's own `Host` is its address, so an
/// open node behind a router with a token answered a page whose name was
/// rebound to the router -- its rows, its streams, `/_changes` -- the
/// router asking a page nothing and the node seeing a name of this
/// machine. Never a client's own: a rebound page, being same-origin, sends
/// any header it likes. A router `relayed` the request, under the mark of
/// the `--token` this one holds ([`fennec_http::audit::request`]), sent the
/// one its client reached it by, kept as it came. The node asks it as its
/// `Host`, which it can only refuse more.
///
/// Borrowed, not cloned: a request's headers were copied into `String`s
/// here and formatted one by one into the head, which with the router's
/// own header made a request through it 1.5 us slower.
fn forwarded_headers<'r>(
    req: &'r Request,
    traced: bool,
    cfg: &Config,
    relayed: bool,
) -> Vec<(&'r str, &'r str)> {
    use fennec_http::cors::FORWARDED_HOST;
    let vouched = fennec_http::cors::vouched(cfg.cors.as_deref(), cfg.tls.is_some(), req);
    // Room for the two a forward adds, this one's and the router's mark
    // (`ROUTER_HEADER`), made once: collected, it grew as it filled.
    let mut headers: Vec<(&str, &str)> = Vec::with_capacity(req.headers.len() + 2);
    headers.extend(
        req.headers
            .iter()
            .filter(|(k, _)| {
                !hop_by_hop(k)
                    && !k.eq_ignore_ascii_case("host")
                    && !(!relayed && k.eq_ignore_ascii_case(FORWARDED_HOST))
                    && !(vouched && k.eq_ignore_ascii_case("origin"))
                    && !k.eq_ignore_ascii_case(fennec_http::audit::ROUTER_HEADER)
                    && !k.eq_ignore_ascii_case(fennec_http::audit::CLIENT_HEADER)
                    && !k
                        .as_bytes()
                        .get(..10)
                        .is_some_and(|p| p.eq_ignore_ascii_case(b"cf-access-"))
                    && !k.eq_ignore_ascii_case(fennec_http::request_id::HEADER)
                    && !(traced
                        && (k.eq_ignore_ascii_case(fennec_http::trace::TRACEPARENT)
                            || k.eq_ignore_ascii_case(fennec_http::trace::TRACESTATE)))
            })
            .map(|(k, v)| (k.as_str(), v.as_str())),
    );
    if !relayed {
        if let Some(host) = req.header("host") {
            headers.push((FORWARDED_HOST, host));
        }
    }
    headers
}

/// The span of a forward to `node` at `addr`, to its whole answer or a
/// stream's head: the node's server span is its child.
fn forward_span(req: &Request, node: &str, addr: &str) -> fennec_http::trace::Span {
    let forwarding = fennec_http::trace::span_of("forward", fennec_http::trace::Kind::Client);
    if fennec_http::trace::recording() {
        forwarding.attr("http.request.method", req.method.name());
        forwarding.attr("fennec.node", node.to_string());
        match addr.rsplit_once(':') {
            Some((host, port)) => {
                forwarding.attr("server.address", host.to_string());
                if let Ok(p) = port.parse::<i64>() {
                    forwarding.attr("server.port", p);
                }
            }
            None => forwarding.attr("server.address", addr.to_string()),
        }
    }
    forwarding
}

/// The 502 of a request a failover cut off `node` once it went out whole,
/// and which may not run twice ([`upstream::replayable`]): it may have run
/// there, so it is not sent again -- [`Router::after_cut`]'s, at any of its
/// tries, the last among them.
#[cold]
#[inline(never)]
fn may_have_run(node: &str) -> Response {
    metrics::cut(metrics::Cut::MayHaveRun, 1);
    let why = format!(
        "node `{node}` was failed over while this request was out to it, and may have run \
         it: sent again it could run twice, so it is not -- read the tenant to learn whether \
         it ran"
    );
    Response::error(502, &why)
}

/// The buffer an answer past the router's ceiling is copied through
/// ([`Router::copy_out`]).
const COPY_BUFFER: usize = 256 << 10;

/// The router's own answer to a forward to `node` at `addr` -- or to a
/// region's `routers` -- that failed short of an answer with `e`, naming
/// the tenant's `home` where it is known (`region::homed`). Where the
/// request never went out whole (`unrun`, [`upstream::unsent`]) it ran
/// nowhere: a 503 to come back from, marked so ([`region::unsent`]) --
/// told 502, it read as an answer the node broke off, which may have run,
/// and a client sent an unkeyed write again only at the risk of making it
/// twice. Otherwise 502, the node having taken it whole: it may have run.
/// Either way a client asks again, and a region cut off from this one
/// answers its own clients all the while.
#[cold]
#[inline(never)]
fn unreached(
    node: &str,
    addr: &str,
    routers: &Option<(String, Vec<String>)>,
    home: &Option<String>,
    e: &std::io::Error,
    unrun: bool,
) -> Response {
    let resp = match (routers, unrun) {
        (None, false) => {
            Response::error(502, &format!("node `{node}` ({addr}) did not answer: {e}"))
        }
        (None, true) => region::unsent(&format!("node `{node}` ({addr}) was not reached: {e}")),
        (Some((region, _)), unrun) => {
            let why = format!(
                "region `{region}`'s routers did not answer -- it may be cut off from this one, \
                 and answers through its own: {e}"
            );
            match unrun {
                true => region::unsent(&why),
                false => Response::error(502, &why),
            }
        }
    };
    region::homed(resp, home)
}

/// The 502 of an answer from `node` in a transfer coding the router does
/// not take off -- chunks it does (`upstream::Answer::relay`). No node
/// names one: a proxy in front of it wrote its answer again. Passed on, its
/// client got the coded bytes under a head that named no coding. The node
/// took the request whole, so it may have run, as with every 502.
#[cold]
#[inline(never)]
fn in_a_coding(node: &str, coding: &str) -> Response {
    let why = format!(
        "node `{node}` answered in the transfer coding {}, where this router reads chunked alone: a \
         proxy in front of it wrote its answer again. It may have run the request. Have the proxy \
         pass its answers on as they come",
        fennec_http::replication::peer_words_within(coding.as_bytes(), 64)
    );
    Response::error(502, &why)
}

/// The 404 of a path under `/_shard/` no route takes.
const NO_ROUTE: &str = "no such endpoint under /_shard/";

/// Refuses (400) what `req` says that its route under `/_shard/`, `rest`,
/// does not read -- a member of its body, a name in its query string, a
/// value of another kind -- before anything of it is done, here, on a node
/// or at the router it is relayed to. Passed over, each was carried out
/// without what it said: `{"dry_run": true}` failed over a node that was
/// up, `{"regoin": "eu"}` placed a tenant in another region, `?forget`,
/// which lets go of a read replica's record and leaves its file, deleted
/// the tenant and its file one path segment short of it, and `?node=n2`
/// gave a script about to move one node's tenants every node's.
///
/// Each route has its line: a change without one is the 404 of a path no
/// route takes, so one added says here what it reads. An empty body and
/// `{}`, which some HTTP libraries send with every request, say nothing. A
/// read passes over its query string and its body, as a probe sends what it
/// likes, but for the list of tenants, which a script acts on
/// (docs/design/router.md#what-an-admin-route-takes).
fn read_whole(req: &Request, rest: &[&str]) -> Outcome<()> {
    use Method::{Delete, Get, Post, Put};
    const NONE: &[&str] = &[];
    // What a refusal calls the request, the members its body takes -- `None`
    // where what reads the body refuses what it does not know -- and the
    // names its query string does.
    let (what, members, params): (&str, Option<&[&str]>, &[&str]) = match (req.method, rest) {
        // A router's requests to a router, never a client's: upgraded one
        // after another, a later one may say what this one does not know.
        (Post, ["placements"])
        | (Put | Delete, ["tenants", _, "traces", _])
        | (Post, ["tenants", _, "export" | "thaw" | "release"])
        | (Put, ["tenants", _, "file"]) => return Ok(()),
        (Get, ["tenants"]) => ("`/_shard/tenants`", None, &["region", "bytes", "quota"]),
        (Get, _) => return Ok(()),
        (Post, ["query"]) => ("a query across tenants", None, NONE),
        (Put, ["nodes", _]) => {
            let members = &["addr", "token", "region", "zone", "standby"];
            ("a node", Some(members), NONE)
        }
        (Delete, ["nodes", _]) => ("a node is taken out by its name", Some(NONE), NONE),
        (Post, ["nodes", _, "failover"]) => ("a failover", Some(&["force"]), NONE),
        (Post, ["replicas"]) => ("a repair looks at every tenant", Some(NONE), NONE),
        (Put, ["tenants", _]) => {
            let members = &["node", "region", "schema", "quota"];
            ("a tenant", Some(members), NONE)
        }
        (Delete, ["tenants", _]) => ("a tenant is deleted by its name", Some(NONE), NONE),
        (Post, ["tenants", _, "move"]) => ("a move", Some(&["to", "region"]), NONE),
        (Put, ["tenants", _, "quota"]) => ("a quota", None, NONE),
        (Put, ["tenants", _, "hooks", _]) => ("a hook", None, NONE),
        (Delete, ["tenants", _, "hooks", _]) => {
            ("a hook is taken away by its name", Some(NONE), NONE)
        }
        (Put, ["tenants", _, "read-replicas", _]) => {
            let what = "a read replica is placed by its tenant and its region";
            (what, Some(NONE), NONE)
        }
        (Delete, ["tenants", _, "read-replicas", _]) => {
            ("a read replica's DELETE", Some(NONE), &["forget"])
        }
        (Put, ["regions", _]) => ("a region", Some(&["routers"]), NONE),
        (Delete, ["regions", _]) => ("a region is let go of by its name", Some(NONE), NONE),
        _ => return Err(Fail(404, NO_ROUTE.into())),
    };
    let known = members.unwrap_or(NONE);
    let unread = |name: &str| {
        if let (Delete, ["tenants", t], "forget") = (req.method, rest, name) {
            return format!(
                "this request deletes tenant `{t}` and its file, and takes no query string and \
                 no body: `forget` lets go of a read replica's record and leaves its file, with \
                 DELETE /_shard/tenants/{t}/read-replicas/<region>?forget"
            );
        }
        if known.contains(&name) {
            return format!("{what} takes `{name}` in its body, not in its query string");
        }
        if params.contains(&name) {
            return format!("{what} takes `{name}` in its query string, not in its body");
        }
        match (known, params) {
            ([], []) if members.is_none() => {
                format!("{what} is what its body says: it takes no query string, not `{name}`")
            }
            ([], []) => format!("{what}: the request takes no query string and no body"),
            ([], names) | (names, _) => {
                format!("{what} takes {}, not `{name}`", together(names))
            }
        }
    };
    if members.is_some() {
        let body = body_fields(req).map_err(|e| Fail(400, e))?;
        for (name, value) in &body {
            // The object `GET /_shard/nodes` lists, sent back beside the
            // token: the path's own name says nothing more.
            if let (Put, ["nodes", n], "name", Value::Text(given)) =
                (req.method, rest, name.as_str(), value)
            {
                if given == n {
                    continue;
                }
            }
            if !known.contains(&name.as_str()) {
                return Err(Fail(400, unread(name)));
            }
            let kind = match (name.as_str(), value) {
                (_, Value::Text(_)) => continue,
                // Read as none given, a `null` looked as if it ended the
                // pair and left it recorded.
                ("standby", _) => {
                    "a node's name, a text: DELETE /_shard/nodes/<standby> ends a pair"
                }
                (_, Value::Null) => continue,
                ("node" | "to", _) => "a name, a text",
                ("schema", _) => "FennecQL, a text",
                _ => continue,
            };
            return Err(Fail(400, format!("`{name}` is {kind}")));
        }
        // The rest by what their routes read them with.
        place_field(&body, "region")?;
        place_field(&body, "zone")?;
        forced(&body)?;
        quota_member(&body).map_err(|e| Fail(400, e))?;
    }
    for (i, (name, value)) in req.query.iter().enumerate() {
        if !params.contains(&name.as_str()) {
            return Err(Fail(400, unread(name)));
        }
        if req.query[..i].iter().any(|(before, _)| before == name) {
            return Err(Fail(400, format!("`{name}` is given twice")));
        }
        // `?forget=false` let go of the record and left the copy following.
        if name == "forget" && !value.is_empty() {
            return Err(Fail(400, "`forget` takes no value".into()));
        }
    }
    Ok(())
}

/// `names` as a refusal lists them: `` `a` alone ``, `` `a`, `b` and `c` ``.
fn together(names: &[&str]) -> String {
    let quoted: Vec<String> = names.iter().map(|n| format!("`{n}`")).collect();
    match quoted.as_slice() {
        [] => String::new(),
        [one] => format!("{one} alone"),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

fn body_fields(req: &Request) -> std::result::Result<Vec<(String, Value)>, String> {
    let text = std::str::from_utf8(&req.body).map_err(|_| "the body is not UTF-8".to_string())?;
    if text.trim().is_empty() {
        return Ok(Vec::new());
    }
    fennec_core::json::parse_object(text).map_err(|e| message(&e))
}

/// The `quota` member of a create's body, an object, where it has one.
fn quota_member(
    body: &[(String, Value)],
) -> std::result::Result<Option<fennec_http::quota::Set>, String> {
    match body.iter().find(|(k, _)| k == "quota").map(|(_, v)| v) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Object(members)) => {
            fennec_http::quota::Set::from_members(members.clone()).map(Some)
        }
        Some(_) => Err("`quota` is an object: {\"bytes\": .., \"rows\": .., ...}".into()),
    }
}

/// Where a create or a move asks a tenant to go: a node, a region, or both.
#[derive(Clone, Copy, Default)]
struct At<'a> {
    node: Option<&'a str>,
    region: Option<&'a str>,
}

/// A node's address as the directory records it and the pool dials it:
/// `host:port`, or `https://host:port` for a node serving HTTPS
/// (`--tls-cert`), which every dial to it takes over TLS
/// ([`fennec_http::dial::tls_of`]). `http://host:port` is recorded bare,
/// as every address was before. The scheme rides in the address rather
/// than a field beside it so a router from before reading the directory --
/// a standby following it, a binary put back -- can only fail to resolve
/// `https://...` and send nothing, where it would ignore an unknown field
/// and send the node's admin token in the clear (RELEASING.md). A path is
/// refused: a node is reached at its root.
pub(crate) fn node_addr(addr: &str) -> std::result::Result<String, String> {
    if !addr.contains("://") {
        return Ok(addr.to_string());
    }
    let (a, path) = fennec_http::dial::split_url(addr)?;
    if !path.is_empty() {
        return Err(format!(
            "a node's address is host:port or https://host:port, with no path: `{addr}`"
        ));
    }
    Ok(a)
}

/// A region's or a zone's name in a body, where it has one: a tenant's
/// name's shape, so it goes into a message, a label and a log as it is --
/// a device's name too, which names no file here.
/// `""` is the unnamed region (or zone), which the nodes of a directory
/// that names none are in.
fn place_field<'a>(body: &'a [(String, Value)], key: &str) -> Outcome<Option<&'a str>> {
    match body.iter().find(|(k, _)| k == key).map(|(_, v)| v) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Text(s)) if s.is_empty() => Ok(Some("")),
        Some(Value::Text(s)) => match fennec_http::tenants::shaped(s) {
            true => Ok(Some(s)),
            false => Err(Fail(
                400,
                format!(
                    "invalid {key} `{s}`: [a-z0-9_-], 1 to {} characters",
                    fennec_http::tenants::MAX_NAME
                ),
            )),
        },
        Some(_) => Err(Fail(400, format!("`{key}` is a name, a text"))),
    }
}

/// A region as a message names it.
fn region_name(region: &str) -> String {
    match region {
        "" => "the unnamed region".into(),
        r => format!("region `{r}`"),
    }
}

/// A tenant's region as an answer carries it: left out where unnamed, as
/// it was before regions.
fn region_field(region: &str) -> String {
    match region {
        "" => String::new(),
        r => format!(",\"region\":{}", quote(r)),
    }
}

/// A per-node sample, the node's region beside its name where it names
/// one: an empty label is a label absent to Prometheus, so a directory
/// that names no region scrapes as it did.
fn node_sample(
    out: &mut fennec_http::metrics::Text,
    name: &str,
    dir: &Directory,
    node: &str,
    value: impl std::fmt::Display,
) {
    match dir.region_of(node) {
        "" => out.sample(name, &[("node", node)], value),
        r => out.sample(name, &[("node", node), ("region", r)], value),
    }
}

/// A failover's `"force"`: `true` promotes each copy whatever it holds.
fn forced(body: &[(String, Value)]) -> Outcome<bool> {
    match body.iter().find(|(k, _)| k == "force").map(|(_, v)| v) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(f)) => Ok(*f),
        Some(_) => Err(Fail(400, "`force` is true or false".into())),
    }
}

fn field<'a>(body: &'a [(String, Value)], name: &str) -> Option<&'a str> {
    body.iter().find_map(|(k, v)| match v {
        Value::Text(s) if k == name => Some(s.as_str()),
        _ => None,
    })
}

fn quote(s: &str) -> String {
    let mut out = String::new();
    fennec_core::json::escape_into(&mut out, s);
    out
}

fn message(e: &Error) -> String {
    match e {
        Error::NotFound(m)
        | Error::Exists(m)
        | Error::Duplicate(m)
        | Error::Type(m)
        | Error::Query(m)
        | Error::Corrupt(m)
        | Error::Io(m)
        | Error::Plugin(m)
        | Error::ReadOnly(m)
        | Error::Denied(m)
        | Error::Unmet(m)
        | Error::Quota(m) => m.clone(),
    }
}

fn internal(e: Error) -> Fail {
    Fail(500, format!("directory: {}", message(&e)))
}

/// The router's directory as [`Router::read_dir`] hands it out: the lock's
/// guard, which a debug build notes as this thread's ([`once`]).
#[cfg(not(debug_assertions))]
type DirRead<'a> = std::sync::RwLockReadGuard<'a, Directory>;
#[cfg(debug_assertions)]
type DirRead<'a> = once::Held<std::sync::RwLockReadGuard<'a, Directory>>;

/// The router's directory as [`Router::write_dir`] hands it out.
#[cfg(not(debug_assertions))]
type DirWrite<'a> = std::sync::RwLockWriteGuard<'a, Directory>;
#[cfg(debug_assertions)]
type DirWrite<'a> = once::Held<std::sync::RwLockWriteGuard<'a, Directory>>;

/// The directory's lock taken once a thread at most, held to in a debug
/// build -- the tests' -- and left out of a release build, which takes the
/// lock as it always did.
///
/// std's `RwLock` holds a new reader behind a writer that waits, on Linux
/// and macOS alike, so a thread that reads the directory while it holds it
/// waits for good once a writer comes between its two reads: the writer
/// waits for the first read to end, the second for the writer. Most of
/// the time no writer comes between, and the second read goes through:
/// `serve_on` read it twice in one line's arguments, and a router started
/// with automatic failover hung at its start once in a while, its leasing
/// thread's first grant writing the lease record between the two (a merge
/// queue's CI run after #343, an hour). Here a second take panics at once,
/// whether a writer came between or not, so a test meeting the path fails
/// every time rather than hang once in hundreds of runs.
#[cfg(debug_assertions)]
mod once {
    use std::cell::RefCell;
    use std::ops::{Deref, DerefMut};

    thread_local! {
        /// The directory locks this thread holds, by address.
        static HELD: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
    }

    /// A take of the lock at `lock`, asked before the lock is: taken again
    /// by a thread holding it, the take would wait for good.
    pub(super) struct Taking(usize);

    impl Taking {
        pub(super) fn of<T>(lock: &std::sync::RwLock<T>) -> Taking {
            let at = lock as *const std::sync::RwLock<T> as usize;
            HELD.with(|held| {
                let mut held = held.borrow_mut();
                assert!(
                    !held.contains(&at),
                    "the router's directory taken by a thread that holds it: with a writer \
                     waiting between the two takes, std's RwLock holds this one behind the \
                     writer and the writer behind the first, for good"
                );
                held.push(at);
            });
            Taking(at)
        }

        pub(super) fn holds<G>(self, guard: G) -> Held<G> {
            let at = self.0;
            std::mem::forget(self);
            Held { guard, at }
        }
    }

    /// The take let go of before the lock was held: a panic in between.
    impl Drop for Taking {
        fn drop(&mut self) {
            let_go(self.0);
        }
    }

    /// The lock's guard, noted as this thread's until it is dropped.
    pub(super) struct Held<G> {
        guard: G,
        at: usize,
    }

    impl<G: Deref> Deref for Held<G> {
        type Target = G::Target;

        fn deref(&self) -> &G::Target {
            &self.guard
        }
    }

    impl<G: DerefMut> DerefMut for Held<G> {
        fn deref_mut(&mut self) -> &mut G::Target {
            &mut self.guard
        }
    }

    impl<G> Drop for Held<G> {
        fn drop(&mut self) {
            let_go(self.at);
        }
    }

    fn let_go(at: usize) {
        let _ = HELD.try_with(|held| {
            let mut held = held.borrow_mut();
            if let Some(i) = held.iter().rposition(|h| *h == at) {
                held.remove(i);
            }
        });
    }
}

fn read(d: &RwLock<Directory>) -> std::sync::RwLockReadGuard<'_, Directory> {
    d.read().unwrap_or_else(|e| e.into_inner())
}

fn write(d: &RwLock<Directory>) -> std::sync::RwLockWriteGuard<'_, Directory> {
    d.write().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A node's digest read as it answered it: a node from before the
    /// route -- 0.2.0 answers any `/_admin/` path it does not know so -- is
    /// none, the move going on uncompared; a tenant it does not hold, a
    /// refusal or an answer with no digest in it fails the move.
    #[test]
    fn a_digest_is_read_and_a_node_from_before_it_is_none() {
        let answer =
            |status: u16, body: &str| held_in(Ok((status, body.as_bytes().to_vec())), "n2");
        let old = answer(404, r#"{"error":"no such admin endpoint"}"#);
        assert_eq!(old.map_err(|Fail(s, w)| (s, w)), Ok(None));
        let held = answer(
            200,
            r#"{"version":1,"lineage":"0a0b0c0d","seq":12,"collections":{"notes":{"rows":2,"digest":"00ff00ff00ff00ff"},"none":{"rows":0,"digest":"0000000000000000"}}}"#,
        );
        let held = held.map_err(|Fail(s, w)| (s, w)).unwrap().unwrap();
        assert_eq!(
            held,
            Held {
                version: 1,
                lineage: Some("0a0b0c0d".into()),
                seq: 12,
                // By name, as the parser keeps an object's keys.
                collections: vec![
                    ("none".into(), "0 rows, digest 0000000000000000".into()),
                    ("notes".into(), "2 rows, digest 00ff00ff00ff00ff".into()),
                ],
            }
        );
        let none = answer(
            200,
            r#"{"version":1,"lineage":null,"seq":0,"collections":{}}"#,
        );
        assert!(matches!(none, Ok(Some(Held { lineage: None, .. }))));
        for (status, body, want) in [
            (404, r#"{"error":"no tenant `acme`"}"#, 404),
            (401, r#"{"error":"invalid or missing admin token"}"#, 401),
            (500, r#"{"error":"corrupt"}"#, 502),
            (200, r#"{"version":1,"seq":3}"#, 502),
            (
                200,
                r#"{"version":1,"seq":3,"collections":{"notes":{"rows":2}}}"#,
                502,
            ),
        ] {
            match answer(status, body) {
                Err(Fail(s, _)) => assert_eq!(s, want, "{body}"),
                Ok(h) => panic!("{body}: {h:?}"),
            }
        }
        assert!(held_in(Err(std::io::Error::other("cut")), "n2").is_err());
    }

    /// A promoted copy that says it was connected and nothing behind, but
    /// last heard from its primary longer ago than two keep-alives, is
    /// logged as losing what it was not sent: connected stays true until a
    /// read fails, 10 s after a primary's machine was lost or cut off. The
    /// answers are a stub node's, as `promote_on` reads them.
    #[test]
    fn a_copy_long_unheard_from_is_logged_as_losing_what_it_was_not_sent() {
        let answer = |ms: i64| {
            let body = format!(
                r#"{{"promoted":"acme","seq":7,"history":"0000000700000001","connected":true,"behind":0,"last_contact_ms":{ms}}}"#
            );
            heard_words(copy_heard(body.as_bytes()))
        };
        let lost = ": what it was not sent is lost";
        let fresh = answer(812);
        assert!(!fresh.ends_with(lost), "{fresh}");
        let edge = answer(STALE_MS);
        assert!(!edge.ends_with(lost), "{edge}");
        for ms in [STALE_MS + 1, 9_000, -1] {
            let stale = answer(ms);
            assert!(
                stale.starts_with("its copy connected to its primary, 0 writes behind")
                    && stale.ends_with(lost),
                "{ms}: {stale}"
            );
        }
        assert_eq!(STALE_MS, 4_000);
    }

    /// A node too old to say what its copy knew -- 0.2.0's promotion answers
    /// `promoted`, `seq` and `history`, none of `connected`, `behind` and
    /// `last_contact_ms` -- is logged as
    /// losing what the copy was not sent, as one that said it was not
    /// connected: it may have been anything. The answer is a stub node's,
    /// as `promote_on` reads it.
    #[test]
    fn an_old_nodes_copy_is_logged_as_losing_what_it_was_not_sent() {
        let body = r#"{"promoted":true,"seq":7,"history":"0000000700000001"}"#;
        let heard = copy_heard(body.as_bytes());
        assert_eq!(heard, (None, None, None));
        assert_eq!(
            heard_words(heard),
            "its node too old to say what the copy knew of its primary: \
             what it was not sent is lost"
        );
    }

    /// A node's words reach the router's log and its errors cut and
    /// escaped (`replication::peer_words_within`): a newline and the line
    /// after it, a terminal's escape and quotes as Rust writes them, never as
    /// they came -- in `said`, a promotion's refusal and the `{status}:
    /// {body}` errors alike, which `words` writes. A node's refusal is shown
    /// whole: the lineage one a failover meets, cut at a stream's 200
    /// characters, lost the `force` it names.
    #[test]
    fn a_nodes_words_are_cut_and_escaped() {
        let mut body =
            b"refused\nfennec-shard: failover of `n1`: forged \x1b[2J \"quoted\"\n".to_vec();
        body.resize(64 << 10, b'x');
        let shown = [
            said("n1", &Ok((500, body.clone()))),
            words(&body),
            match expect(Ok((409, body.clone())), 200, "n1") {
                Err(Fail(409, why)) => why,
                _ => panic!("a 409 is the node's refusal, its status kept"),
            },
        ];
        for w in shown {
            assert!(!w.contains('\n') && !w.contains('\x1b'), "{w:?}");
            assert!(
                w.contains(r"refused\nfennec-shard")
                    && w.contains(r"\u{1b}[2J")
                    && w.contains(r#"\"quoted\""#),
                "{w}"
            );
            assert!(w.len() < NODE_SHOWN + 200, "{} bytes shown", w.len());
            assert!(w.contains(&format!("{} bytes", 64 << 10)), "{w}");
        }
        let refusal = br#"{"error":"tenant `unsynced` here is of lineage none, not 953c5a6d, the tenant's: it has not taken its primary's image -- a copy made to follow a primary it never reached, or another file put in its place -- and promoted it would be an empty primary, or another file's. {\"force\": true} promotes it all the same"}"#;
        assert_eq!(refusal.len(), 313);
        let shown = words(refusal);
        assert!(
            shown.ends_with(r#"promotes it all the same\"}""#) && !shown.contains("the first"),
            "{shown}"
        );
    }

    /// What the directory records of a set: its hooks' names and version,
    /// never a secret; a set of no hook, or one that does not read, none.
    #[test]
    fn a_set_is_recorded_by_its_names_and_version() {
        let set = br#"{"version":"00000000000000ab","hooks":{"stripe":{"scheme":"stripe","secrets":["whsec_x"]},"push":{"scheme":"github","secrets":["s"]}}}"#;
        let (names, version) = names_and_version(set);
        assert_eq!(
            names,
            ["push", "stripe"],
            "in name order, as an object reads"
        );
        assert_eq!(version, "00000000000000ab");
        assert_eq!(
            names_and_version(br#"{"version":null,"hooks":{}}"#),
            (Vec::new(), String::new())
        );
        assert_eq!(
            names_and_version(br#"{"version":"00000000000000ab","hooks":{}}"#),
            (Vec::new(), String::new())
        );
        assert_eq!(names_and_version(b"not json"), (Vec::new(), String::new()));
    }

    /// A repair's tries again: a fresh failed attach is due 2 s after it,
    /// though the tries before it waited out their minute; one that came
    /// while a repair ran stays due when that repair left nothing undone;
    /// and eight in a row undone are given up on. Counted from the last
    /// wait, a fresh failure waited out the minute.
    #[test]
    fn a_fresh_failure_is_tried_again_soon() {
        let t0 = Instant::now();
        let mut r = Retries::default();
        r.fresh(t0);
        assert_eq!(r.due, Some(t0 + REPAIR_AGAIN_FIRST));
        // Repairs leave the replica undone: their waits grow to a minute.
        let mut now = t0;
        for _ in 0..6 {
            now = r.due.take().unwrap();
            assert!(!r.after(true, now));
        }
        assert_eq!(r.due, Some(now + REPAIR_AGAIN_MOST));
        // An attach fails: its repair is due 2 s on, not at the minute's end.
        r.fresh(now);
        assert_eq!(r.due, Some(now + REPAIR_AGAIN_FIRST));
        // A fresh failure while a repair ran, which left nothing undone.
        r.due = None;
        r.fresh(now);
        assert!(!r.after(false, now));
        assert_eq!(r.due, Some(now + REPAIR_AGAIN_FIRST));
        // Undone eight times in a row: given up on, the count over.
        r.due = None;
        let gave_up = (0..8).map(|_| r.after(true, now)).collect::<Vec<_>>();
        assert_eq!(gave_up.iter().filter(|g| **g).count(), 1);
        assert_eq!(r.tries, 0);
    }

    /// The waits of a following router's asks of a copy, each ask made the
    /// moment its wait ends ([`CopyAsks`]), over leases of every
    /// millisecond to 12 s and three upstream timeouts: they end where two
    /// thirds of the lease or the timeout does, whichever is sooner, never
    /// past it; each is twice the one before, a third of the lease at most,
    /// but the last, which what is left cuts. Without the timeout's bound
    /// the asks of an hour's lease ran 40 minutes; without the third, a
    /// lease of 3 837 ms waited 1 280 ms where its rounds come 1 279 apart.
    #[test]
    fn a_copy_is_asked_until_two_thirds_of_the_lease_or_the_upstream_timeout() {
        let ms = Duration::from_millis;
        let t0 = Instant::now();
        let waits = |lease: Duration, upstream: Duration| {
            let (mut now, mut asks) = (t0, CopyAsks::from(t0, lease, upstream));
            let mut waits = Vec::new();
            while let Some(w) = asks.wait_at(now) {
                assert!(!w.is_zero(), "a wait of nothing spins");
                assert!(waits.len() < 64, "the asks never end");
                waits.push(w);
                now += w;
            }
            waits
        };
        for upstream in [ms(50), ms(1_000), Duration::from_secs(60)] {
            for lease in (1..=12_000).map(ms) {
                let w = waits(lease, upstream);
                let end = (lease * 2 / 3).min(upstream);
                assert_eq!(w.iter().sum::<Duration>(), end, "{lease:?}, {upstream:?}");
                let most = (lease / 3).max(COPY_ASK_FIRST);
                assert!(w.iter().all(|&w| w <= most), "{lease:?}: {w:?}");
                let (last, before) = w.split_last().expect("every lease asks once");
                for (i, &w) in before.iter().enumerate() {
                    let doubled = match i {
                        0 => COPY_ASK_FIRST,
                        _ => (before[i - 1] * 2).min(most),
                    };
                    assert_eq!(w, doubled, "{lease:?}, {upstream:?}: {before:?}");
                }
                assert!(before.last().is_none_or(|&b| *last <= (b * 2).min(most)));
            }
        }
        // An hour's lease, as the tests' rounds are: the timeout ends it.
        let hour = waits(Duration::from_secs(3600), Duration::from_secs(60));
        assert_eq!(hour.iter().sum::<Duration>(), Duration::from_secs(60));
        assert_eq!(hour.last(), Some(&ms(60_000 - 40_955)));
    }

    /// A grant's answer read as the object it is: `"ran": true` found
    /// where the node writes it -- searched for as bytes, in windows one
    /// too long, it never was -- and a lease kept, a node from before terms
    /// or numbers, spacing the node does not write and an answer that is
    /// no object each read for what they say.
    #[test]
    fn a_grant_s_answer_says_what_the_node_did() {
        let ran = br#"{"took":true,"ran":true,"epoch":"00ff","primaries":2,"left_ms":2999,"authority":"","term":1,"history":"00000000000000a1","grant":"00000000000000b2"}"#;
        let all = Granted {
            termed: true,
            numbered: true,
            took: true,
            ran: true,
            left_ms: Some(2999),
        };
        assert_eq!(Granted::of(ran), all);
        let spaced = br#"{ "took": true, "ran": true, "left_ms": 2999, "term": 1, "grant": "b2" }"#;
        assert_eq!(Granted::of(spaced), all);
        let kept = br#"{"took":false,"ran":false,"epoch":"00ff","primaries":2,"left_ms":9000,"authority":"us","term":2,"history":"00000000000000a1","grant":"00000000000000b2"}"#;
        assert_eq!(
            Granted::of(kept),
            Granted {
                took: false,
                ran: false,
                left_ms: Some(9000),
                ..all
            }
        );
        // The list alone, its lease lapsed: none left, none run.
        let list = br#"{"took":true,"ran":false,"epoch":"00ff","primaries":2,"left_ms":0,"authority":"","term":1,"history":"00000000000000a1","grant":"00000000000000b2"}"#;
        assert_eq!(
            Granted::of(list),
            Granted {
                ran: false,
                left_ms: Some(0),
                ..all
            }
        );
        let before = br#"{"epoch":"00ff","primaries":2,"left_ms":3000}"#;
        let old = Granted {
            termed: false,
            numbered: false,
            took: true,
            ran: false,
            left_ms: Some(3000),
        };
        assert_eq!(Granted::of(before), old);
        assert_eq!(
            Granted::of(b"ok"),
            Granted {
                left_ms: None,
                ..old
            }
        );
    }

    /// A thread taking the router's directory while it holds it panics in
    /// a debug build ([`once`]): a read then a write waits for good at
    /// once, and a read then a read once a writer comes between them.
    /// Taken one after the other, it is taken as often as asked.
    #[cfg(debug_assertions)]
    #[test]
    fn the_directory_taken_by_the_thread_holding_it_panics() {
        let router = Router::new(Directory::in_memory(), Config::default());
        for _ in 0..3 {
            drop(router.read_dir());
            drop(router.write_dir());
        }
        for second in [false, true] {
            let router = Arc::clone(&router);
            let twice = std::thread::spawn(move || {
                let _held = router.read_dir();
                match second {
                    false => drop(router.read_dir()),
                    true => drop(router.write_dir()),
                }
            });
            let panic = twice.join().expect_err("the second take went through");
            let said = match panic.downcast_ref::<&str>() {
                Some(s) => s.to_string(),
                None => panic.downcast_ref::<String>().cloned().unwrap_or_default(),
            };
            assert!(said.contains("taken by a thread that holds it"), "{said}");
        }
        // Let go of, on the threads that panicked too.
        drop(router.write_dir());
    }

    /// What a read sent to a read replica carries ([`Router::forward_near`]):
    /// the client's headers, less those that are the connection's or the
    /// router's to write -- the global entry's name for its client among
    /// them, which the router reads and the node never sees.
    #[test]
    fn a_replicas_read_is_sent_without_the_names_the_router_reads() {
        let header = |k: &str, v: &str| (k.to_string(), v.to_string());
        let req = Request {
            method: Method::Post,
            target: "/t/acme/query".into(),
            path: "/t/acme/query".into(),
            query: Vec::new(),
            headers: vec![
                header("Host", "router"),
                header("Authorization", "Bearer data"),
                header(
                    "Fennec-Client",
                    "203.0.113.7 1800000000 PZMHrGWzO9MIfpmNJNYSwg",
                ),
                header("FENNEC-ROUTER", "198.51.100.1 forged"),
                header("X-Request-Id", "r-1"),
                header("Fennec-Read", "replica"),
                header("Connection", "keep-alive"),
                header("CF-Access-Client-Id", "id.access"),
                header("cf-access-client-secret", "access-secret"),
                header("Cf-Access-Jwt-Assertion", "eyJ.jwt.sig"),
                header("Cf-Access", "not Access's"),
            ],
            body: Vec::new(),
            keep_alive: true,
        };
        let sent: Vec<&str> = forwarded_headers(&req, false, &Config::default(), false)
            .into_iter()
            .map(|(k, _)| k)
            .collect();
        assert_eq!(
            sent,
            [
                "Authorization",
                "Fennec-Read",
                "Cf-Access",
                "X-Forwarded-Host"
            ]
        );
    }

    /// A page's `Origin` goes to the node unless the router answers for it:
    /// one its `--http-cors` lets in, or its own under a name of this
    /// machine. Any other, the node judges; a rebound page's own origin
    /// under its own name among them.
    #[test]
    fn an_origin_the_router_answers_for_is_not_sent_on() {
        let req = |host: &str, origin: &str| Request {
            method: Method::Post,
            target: "/t/acme/query".into(),
            path: "/t/acme/query".into(),
            query: Vec::new(),
            headers: vec![
                ("Host".to_string(), host.to_string()),
                ("Origin".to_string(), origin.to_string()),
            ],
            body: Vec::new(),
            keep_alive: true,
        };
        let sends_origin = |req: &Request, cors: Option<&str>| {
            let cfg = Config {
                cors: cors.map(String::from),
                ..Config::default()
            };
            forwarded_headers(req, false, &cfg, false)
                .iter()
                .any(|(k, _)| k.eq_ignore_ascii_case("origin"))
        };
        let app = "https://app.example";
        let page = req("router.example:8090", app);
        assert!(!sends_origin(&page, Some(app)));
        assert!(!sends_origin(&page, Some("*")));
        assert!(sends_origin(&page, Some("https://other.example")));
        assert!(sends_origin(&page, None));
        // The router's own studio, on this machine.
        let own = req("127.0.0.1:8090", "http://127.0.0.1:8090");
        assert!(!sends_origin(&own, None));
        // A rebound name is its own origin too: the node is asked.
        let rebound = req("evil.example:8090", "http://evil.example:8090");
        assert!(sends_origin(&rebound, None));
    }

    /// A forward names the `Host` its client reached the router by in
    /// `X-Forwarded-Host`, once, whatever the client sent under that name;
    /// a relaying router's, under its mark, goes on as it came.
    #[test]
    fn a_forward_names_the_host_its_client_reached_the_router_by() {
        let req = |headers: &[(&str, &str)]| Request {
            method: Method::Get,
            target: "/t/acme/notes".into(),
            path: "/t/acme/notes".into(),
            query: Vec::new(),
            headers: headers
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            body: Vec::new(),
            keep_alive: true,
        };
        let forwarded = |req: &Request, relayed: bool| -> Vec<String> {
            forwarded_headers(req, false, &Config::default(), relayed)
                .iter()
                .filter(|(k, _)| k.eq_ignore_ascii_case("x-forwarded-host"))
                .map(|(_, v)| v.to_string())
                .collect()
        };
        let rebound = req(&[("Host", "evil.example:8090")]);
        assert_eq!(forwarded(&rebound, false), ["evil.example:8090"]);
        // A page's own, which would name this machine: replaced.
        let forged = req(&[
            ("Host", "evil.example:8090"),
            ("X-Forwarded-Host", "localhost"),
            ("x-forwarded-host", "127.0.0.1"),
        ]);
        assert_eq!(forwarded(&forged, false), ["evil.example:8090"]);
        // Relayed: the first router's, its `Host` this router's address.
        let relayed = req(&[
            ("Host", "127.0.0.1:9090"),
            ("X-Forwarded-Host", "evil.example:8090"),
        ]);
        assert_eq!(forwarded(&relayed, true), ["evil.example:8090"]);
        // No `Host`, none named; a client's own dropped all the same.
        let bare = req(&[("X-Forwarded-Host", "localhost")]);
        assert!(forwarded(&bare, false).is_empty());
    }

    /// A repair with no node to give a tenant's replica -- the only other
    /// node silent -- takes no claim on it, so a delete, a move, a quota or
    /// a failover of the tenant meanwhile is not refused 409, another
    /// operation in progress. The claim held here as a delete's is, the
    /// repair says why it placed nothing, never that the tenant was held:
    /// it held it, and region_leases' delete of a tenant its failover left
    /// without a copy met it under one CPU.
    #[test]
    fn a_repair_with_no_node_to_place_on_takes_no_claim() {
        let mut d = Directory::in_memory();
        for (name, addr) in [("n1", holding_acme()), ("n2", refusing())] {
            let node = directory::Node {
                addr,
                token: "adm".into(),
                ..directory::Node::default()
            };
            d.set_node(name, node).unwrap();
        }
        d.place("acme", "n1", State::Active).unwrap();
        let r = router(d);
        let Ok(_deleting) = r.claim("acme") else {
            panic!("acme was claimed before the repair ran");
        };
        let answer = r.repair();
        let body = String::from_utf8_lossy(&answer.body);
        assert_eq!(answer.status, 502, "{body}");
        assert!(
            body.contains("no node free to keep it answered the repair's look"),
            "{body}"
        );
        assert!(!body.contains("another operation"), "{body}");
    }

    /// A node answering every request a connection sends it, `late` after
    /// its head, with one digest of `acme` (`GET /_admin/tenants/acme/
    /// digest`): its address.
    fn digest_after(late: Duration) -> String {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap().to_string();
        std::thread::spawn(move || {
            for conn in l.incoming() {
                let Ok(mut conn) = conn else { return };
                std::thread::spawn(move || {
                    let (mut head, mut byte) = (Vec::new(), [0u8; 1]);
                    while let Ok(1) = std::io::Read::read(&mut conn, &mut byte) {
                        head.push(byte[0]);
                        if !head.ends_with(b"\r\n\r\n") {
                            continue;
                        }
                        head.clear();
                        std::thread::sleep(late);
                        let body = r#"{"version":1,"lineage":null,"seq":3,"collections":{"notes":{"rows":2,"digest":"00ff00ff00ff00ff"}}}"#;
                        let answer = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\
                             Content-Length: {}\r\n\r\n{body}",
                            body.len()
                        );
                        if std::io::Write::write_all(&mut conn, answer.as_bytes()).is_err() {
                            return;
                        }
                    }
                });
            }
        });
        addr
    }

    /// A copy's digest is waited for past the pool's timeout as long as
    /// its image takes to walk at [`DIGEST_WALKED`]: a node writes nothing
    /// of its answer until its walk is done, and bounded by the timeout
    /// alone, a tenant whose walk took longer failed every move. An image
    /// of no bytes is waited for as any call is.
    #[test]
    fn a_digest_is_waited_for_as_long_as_its_image_takes_to_walk() {
        fennec_http::audit::set_delay(0);
        let timeout = Duration::from_millis(300);
        let cfg = Config {
            addr: "127.0.0.1:0".into(),
            upstream_timeout: timeout,
            ..Config::default()
        };
        let r = Router::new(Directory::in_memory(), cfg);
        // Both answer three timeouts after they are asked.
        let node = |addr| directory::Node {
            addr,
            token: "adm".into(),
            ..directory::Node::default()
        };
        let n1 = node(digest_after(timeout * 3));
        let n2 = node(digest_after(timeout * 3));
        let image = DIGEST_WALKED * 20;
        assert_eq!(digest_wait(image), Duration::from_secs(20));
        assert_eq!(digest_wait(DIGEST_WALKED + 1), Duration::from_secs(2));
        let ok = r.compared("acme", ("n1", &n1), ("n2", &n2), image);
        assert_eq!(ok.map_err(|Fail(s, w)| (s, w)), Ok(Compared::Same));
        match r.compared("acme", ("n1", &n1), ("n2", &n2), 0) {
            Err(Fail(502, why)) => assert!(why.contains("did not answer"), "{why}"),
            Err(Fail(s, why)) => panic!("{s}: {why}"),
            Ok(c) => panic!("answered past the timeout: {c:?}"),
        }
    }

    /// A node answering every request a connection sends it as `answer`
    /// says for its request line (`POST /_admin/tenants/acme/schema
    /// HTTP/1.1`), each request's body read past: its address.
    fn answering(answer: fn(&str) -> (&'static str, &'static str)) -> String {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap().to_string();
        std::thread::spawn(move || {
            for conn in l.incoming() {
                let Ok(mut conn) = conn else { return };
                std::thread::spawn(move || {
                    let (mut head, mut byte) = (Vec::new(), [0u8; 1]);
                    while let Ok(1) = std::io::Read::read(&mut conn, &mut byte) {
                        head.push(byte[0]);
                        if !head.ends_with(b"\r\n\r\n") {
                            continue;
                        }
                        let text = String::from_utf8_lossy(&head).into_owned();
                        head.clear();
                        let length = text
                            .lines()
                            .find_map(|l| {
                                let (k, v) = l.split_once(':')?;
                                k.eq_ignore_ascii_case("content-length")
                                    .then(|| v.trim().parse::<usize>().ok())?
                            })
                            .unwrap_or(0);
                        let mut body = vec![0u8; length];
                        if std::io::Read::read_exact(&mut conn, &mut body).is_err() {
                            return;
                        }
                        let (status, body) = answer(text.lines().next().unwrap_or(""));
                        let answer = format!(
                            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\n\
                             Content-Length: {}\r\n\r\n{body}",
                            body.len()
                        );
                        if std::io::Write::write_all(&mut conn, answer.as_bytes()).is_err() {
                            return;
                        }
                    }
                });
            }
        });
        addr
    }

    /// A node's refusal of a delete reaches the router's caller with what
    /// the node said a client acts on, not its words alone: a 503 says when
    /// to come back, in its head and its body, as every 503 does -- the
    /// node's wait where it named one, a second where it named none -- and
    /// a 429 its wait to the millisecond, its quota and its code. Relayed as
    /// a `Fail`, the node's 503 at a delete was the router's with no wait.
    #[test]
    fn a_nodes_refusal_is_relayed_with_its_wait_its_quota_and_its_code() {
        let mut d = Directory::in_memory();
        let n1 = directory::Node {
            addr: answering(|_| {
                (
                    "503 Service Unavailable",
                    r#"{"error":"the node is shutting down","retry_after":3}"#,
                )
            }),
            token: "adm".into(),
            ..directory::Node::default()
        };
        d.set_node("n1", n1).unwrap();
        d.place("acme", "n1", State::Active).unwrap();
        let r = router(d);
        let answer = match r.delete("acme") {
            Ok(a) => a,
            Err(Fail(s, why)) => panic!("{s}: {why}"),
        };
        let header = |a: &Response, h: &str| {
            a.extra
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(h))
                .map(|(_, v)| v.clone())
        };
        let body = String::from_utf8_lossy(&answer.body).into_owned();
        assert_eq!(answer.status, 503, "{body}");
        assert_eq!(
            body,
            r#"{"error":"the node is shutting down","retry_after":3}"#
        );
        assert_eq!(header(&answer, "Retry-After").as_deref(), Some("3"));
        assert!(
            r.read_dir().placement("acme").is_some(),
            "kept in the directory"
        );

        // A 503 naming no wait -- a proxy's in front of the node -- is
        // told a second.
        let bare = relayed(503, br#"{"error":"busy"}"#);
        assert_eq!(header(&bare, "Retry-After").as_deref(), Some("1"));
        assert!(String::from_utf8_lossy(&bare.body).contains(r#""retry_after":1"#));
        // A quota's 429: its wait to the millisecond, its quota and code.
        let rate = relayed(
            429,
            br#"{"error":"the tenant's rate","code":"rate","quota":"writes","retry_after":1,"retry_after_ms":37}"#,
        );
        assert_eq!(
            String::from_utf8_lossy(&rate.body),
            r#"{"error":"the tenant's rate","code":"rate","quota":"writes","retry_after":1,"retry_after_ms":37}"#
        );
        assert_eq!(header(&rate, "Retry-After").as_deref(), Some("1"));
        assert_eq!(header(&rate, "Fennec-Quota").as_deref(), Some("writes"));
        // A refusal that is no wait says none.
        let schema = relayed(400, br#"{"error":"no such field"}"#);
        assert_eq!(header(&schema, "Retry-After"), None);
        assert_eq!(
            String::from_utf8_lossy(&schema.body),
            r#"{"error":"no such field"}"#
        );
    }

    /// A create's schema a node refuses reaches the caller as a delete's
    /// refusal does, with its wait in its head and its body, the tenant
    /// taken back off the node and out of the directory: relayed as a
    /// `Fail`, the node's 503 was the router's with no wait.
    #[test]
    fn a_create_whose_schema_a_node_refuses_is_relayed_with_its_wait() {
        let mut d = Directory::in_memory();
        let n1 = directory::Node {
            addr: answering(
                |line| match line.split(' ').take(2).collect::<Vec<_>>()[..] {
                    ["PUT", "/_admin/tenants/acme"] => ("201 Created", "{}"),
                    ["POST", "/_admin/tenants/acme/schema"] => (
                        "503 Service Unavailable",
                        r#"{"error":"a create of the name is under way","retry_after":2}"#,
                    ),
                    _ => ("200 OK", "{}"),
                },
            ),
            token: "adm".into(),
            ..directory::Node::default()
        };
        d.set_node("n1", n1).unwrap();
        let r = router(d);
        let at = At {
            node: Some("n1"),
            region: None,
        };
        let schema = "create collection notes (title text)";
        let answer = match r.create("acme", at, Some(schema), None) {
            Ok(a) => a,
            Err(Fail(s, why)) => panic!("{s}: {why}"),
        };
        let body = String::from_utf8_lossy(&answer.body).into_owned();
        assert_eq!(answer.status, 503, "{body}");
        assert_eq!(
            body,
            r#"{"error":"a create of the name is under way","retry_after":2}"#
        );
        let wait = answer
            .extra
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("Retry-After"))
            .map(|(_, v)| v.as_str());
        assert_eq!(wait, Some("2"));
        assert!(
            r.read_dir().placement("acme").is_none(),
            "taken out of the directory"
        );
    }

    /// A node answering each look (`GET /_admin/tenants`) that it holds
    /// `acme`, every request a connection sends it: its address.
    fn holding_acme() -> String {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap().to_string();
        std::thread::spawn(move || {
            for conn in l.incoming() {
                let Ok(mut conn) = conn else { return };
                std::thread::spawn(move || {
                    let (mut head, mut byte) = (Vec::new(), [0u8; 1]);
                    while let Ok(1) = std::io::Read::read(&mut conn, &mut byte) {
                        head.push(byte[0]);
                        if !head.ends_with(b"\r\n\r\n") {
                            continue;
                        }
                        head.clear();
                        let answer = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\
                                      Content-Length: 8\r\n\r\n[\"acme\"]";
                        if std::io::Write::write_all(&mut conn, answer.as_bytes()).is_err() {
                            return;
                        }
                    }
                });
            }
        });
        addr
    }

    /// An address nothing listens on, its connect refused: port 1, which
    /// no test's server takes, as `tests/unsent.rs`'s `refusing`. A port
    /// the system picked and let go of, as this was, is the next `bind` to
    /// port 0's in this binary's tests run side by side: there a listener
    /// took the router's dial and never answered -- the request gone out
    /// whole, the router rightly answered the 502 saying it may have run,
    /// after the upstream timeout -- or another test's router answered it,
    /// where [`a_cut_write_that_went_whole_is_never_told_unsent`] wants the
    /// router's own answer to a refused dial (`docs/design/conventions.md`,
    /// *Ports*).
    fn refusing() -> String {
        "127.0.0.1:1".into()
    }

    fn router(d: Directory) -> Arc<Router> {
        fennec_http::audit::set_delay(0);
        let cfg = Config {
            addr: "127.0.0.1:0".into(),
            upstream_timeout: Duration::from_secs(10),
            ..Config::default()
        };
        let r = Router::new(d, cfg);
        // As it serves on its address, loopback alone: a router that has
        // not served is taken for one past it, which forwards to no node
        // before the node says it asks a token.
        r.listens
            .fetch_or(LISTENS_LOOPBACK, std::sync::atomic::Ordering::Relaxed);
        r
    }

    /// A router placing `acme` on node `n2`, at `addr`.
    fn placing_on(addr: String) -> Arc<Router> {
        let mut d = Directory::in_memory();
        let n2 = directory::Node {
            addr,
            token: "adm".into(),
            ..directory::Node::default()
        };
        d.set_node("n2", n2).unwrap();
        d.place("acme", "n2", State::Active).unwrap();
        router(d)
    }

    /// What [`Router::after_cut`] answers a keyed write a failover ended on
    /// `n1`, sent whole there where `whole`: the status and the head.
    fn after_cut_from_n1(router: &Router, whole: bool) -> (u16, String) {
        let body = br#"{"query":"put notes {title: \"t\"}"}"#.to_vec();
        after_cut_of(router, body, Some("k-1"), whole)
    }

    /// [`after_cut_from_n1`]'s, of a write of `body` under `key`, or none.
    fn after_cut_of(
        router: &Router,
        body: Vec<u8>,
        key: Option<&str>,
        whole: bool,
    ) -> (u16, String) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let out = Conn::Plain(l.accept().unwrap().0);
        let header = |k: &str, v: &str| (k.to_string(), v.to_string());
        let mut headers = vec![
            header("Host", "localhost"),
            header("Content-Length", &body.len().to_string()),
        ];
        headers.extend(key.map(|k| header("Idempotency-Key", k)));
        let req = Request {
            method: Method::Post,
            target: "/t/acme/query".into(),
            path: "/t/acme/query".into(),
            query: Vec::new(),
            headers,
            body,
            keep_alive: false,
        };
        let ended = std::io::Error::other(upstream::Ended::Cut { whole });
        let asked = (None, Duration::ZERO);
        router.after_cut(
            &req,
            &mut &out,
            Instant::now(),
            None,
            None,
            asked,
            "acme",
            "n1",
            ended,
        );
        drop(out);
        let mut answer = String::new();
        std::io::Read::read_to_string(&mut client, &mut answer).unwrap();
        let head = answer.split_once("\r\n\r\n").map_or(&*answer, |h| h.0);
        let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
        (status, head.to_string())
    }

    fn unsent_mark(head: &str) -> bool {
        head.lines()
            .any(|l| l.to_ascii_lowercase().starts_with("fennec-unsent:"))
    }

    /// A request a failover cut on `n1` once it went out whole may have
    /// run there (`after_cut`'s `ran`): the copy's dial refused after is a
    /// 502, never the 503 saying it ran nowhere -- told so, a client sent a
    /// keyed write again under a key of its own. Cut before its last byte,
    /// it ran nowhere, and is that 503.
    #[test]
    fn a_cut_write_that_went_whole_is_never_told_unsent() {
        let r = placing_on(refusing());
        let (status, head) = after_cut_from_n1(&r, true);
        assert_eq!(status, 502, "{head}");
        assert!(!unsent_mark(&head), "{head}");
        let (status, head) = after_cut_from_n1(&r, false);
        assert_eq!(status, 503, "{head}");
        assert!(unsent_mark(&head), "{head}");
    }

    /// The same where the tenant is relayed to its home region's routers
    /// now, and the one asked never sent it on: its 503 says so, and is
    /// passed on only where no node had the request whole before.
    #[test]
    fn a_cut_write_that_went_whole_is_never_told_unsent_by_a_relay() {
        let unsent = placing_on(refusing());
        let listener = unsent.bind().unwrap();
        let at = listener.local_addr().unwrap();
        std::thread::spawn(move || unsent.serve_on(listener));
        let mut d = Directory::in_memory();
        d.set_region("us", Some(&[format!("http://{at}")])).unwrap();
        d.place_home("acme", "us").unwrap();
        let r = router(d);
        let (status, head) = after_cut_from_n1(&r, true);
        assert_eq!(status, 502, "{head}");
        assert!(!unsent_mark(&head), "{head}");
        let (status, head) = after_cut_from_n1(&r, false);
        assert_eq!(status, 503, "{head}");
        assert!(unsent_mark(&head), "{head}");
    }

    /// A write with no key, cut each of [`CUT_TRIES`] times: the first two
    /// before its last byte went out, so it ran nowhere and went again, the
    /// last once it went out whole. That last cut is judged as any other:
    /// the 502 saying it may have run, never the 503 that tells a client to
    /// come back -- told so, it sent a put that had landed again. The node
    /// reads a request's head alone, its body only on the last try, and the
    /// test cuts the tenant off it then, as a failover does.
    #[test]
    fn a_write_whose_last_cut_went_whole_is_a_502_at_the_cut_limit() {
        use std::io::BufRead;
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap().to_string();
        let r = placing_on(addr.clone());
        let (read, came) = std::sync::mpsc::channel::<()>();
        std::thread::spawn(move || {
            let mut tries = 0;
            // Each try's connection is held open and unread past what it
            // read. A reader draining it took the body whole whenever it beat
            // the cut, and the router, the write gone out, rightly judged
            // that try as one that may have run: a 502 at the first try, and
            // no second for the cutter to wait for.
            let mut held = Vec::new();
            for conn in l.incoming() {
                let Ok(conn) = conn else { return };
                let mut conn = std::io::BufReader::new(conn);
                let (mut line, mut length) = (String::new(), 0);
                let _ = conn.read_line(&mut line);
                if !line.contains("/query") {
                    continue;
                }
                tries += 1;
                loop {
                    line.clear();
                    if conn.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    let lower = line.to_ascii_lowercase();
                    if let Some(n) = lower.strip_prefix("content-length:") {
                        length = n.trim().parse().unwrap();
                    }
                }
                if tries == CUT_TRIES {
                    let mut body = vec![0u8; length];
                    std::io::Read::read_exact(&mut conn, &mut body).unwrap();
                }
                let _ = read.send(());
                held.push(conn);
            }
        });
        let cutter = Arc::clone(&r);
        let cuts = std::thread::spawn(move || {
            for _ in 0..CUT_TRIES {
                came.recv_timeout(Duration::from_secs(30)).unwrap();
                cutter.pool.cut(&addr, "acme");
            }
        });
        // Far more than the sockets between router and node hold: its last
        // byte waits for the node to read, which it does on the last try
        // alone.
        let mut body = br#"{"query":"put notes {n: 1}"}"#.to_vec();
        body.resize(32 << 20, b' ');
        let (status, head) = after_cut_of(&r, body, None, false);
        cuts.join().unwrap();
        assert_eq!(status, 502, "{head}");
        assert!(!unsent_mark(&head), "{head}");
    }
}
