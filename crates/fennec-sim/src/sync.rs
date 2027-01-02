//! The sync subject: an app's replica syncing (`fennec_abi::sync::Sync`,
//! unchanged) with a server that is the real request path
//! (`fennec_http::handle`) and the real change stream -- `sse.rs`'s step,
//! `Opened` and `Stream::turn`, writing into the network and reading the
//! server's clocks -- over a real `Database` on a simulated disk. The
//! server may ask for a token, `--http-token` and an issuer's JSON Web
//! Tokens, whose `exp` it judges by its own clock; it holds the tenant to
//! rates of rows and bytes written a second (`quota.rs`), which refill by
//! the run's time; and it flushes as `fennec-server` does under each
//! `--sync` mode, so a power loss takes what no fsync covered.
//!
//! The app writes its rows by the model's draw (`model.rs`) -- one to three
//! documents a put, sets and deletes over the rows a filter of the model's
//! shapes reaches, so a queued write holds several rows a reseed reaches --
//! while another client writes its own, and now and then one of the app's
//! (`Faults::shared`); the plan crashes the app, loses its power,
//! partitions and clogs the network, steps the clocks, drops the streams,
//! and compacts, alters and restarts the server, now and then by a power
//! loss. The oracle's checks are in `oracle.rs`, and the token's here
//! (`World::judged`).

use crate::clock::Clock;
use crate::disk::{Cut, Disk};
use crate::net::{Link, Net, LINKS};
use crate::oracle::{self, sync_checks::made, Failure, Outcome};
use crate::plan::{Entry, Node, Plan, Top};
use crate::{Ask, Choice, Draws, Key, Queue, Rng};
use fennec_abi::sync::{shape::member, Sync};
use fennec_core::json;
use fennec_core::prelude::*;
use fennec_http::access::Access;
use fennec_http::http::{Method, Request, Response as Answer};
use fennec_http::{quota, sse};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, RwLock};
use std::time::Instant;

pub(crate) const URL: &str = "http://server";
const SHAPES: &str = r#"[{"collection":"tasks","where":{"status":"open"},"key":"key"}]"#;
/// The collection and rows of `integrations/sync-scenarios.json`, so a
/// failure's skeleton is a scenario's.
const SETUP: [&str; 2] = [
    "create collection tasks (key text @unique, title text, status text @hash, priority int)",
    r#"put tasks [{key: "a", title: "one", status: "open", priority: 1}, {key: "b", title: "two", status: "open", priority: 5}, {key: "c", title: "three", status: "closed", priority: 3}]"#,
];
/// What a binding waits for an answer before it calls the request lost.
const TIMEOUT: u64 = 10_000;
/// The app's rows are numbered from here, by `priority`, past the
/// fixtures'.
const FIRST_N: i64 = 100;
/// A stream's keyed draws are apart from the requests'.
const STREAM: u64 = 1 << 40;
/// The liveness phase: a pump this often, progress each ten minutes, and
/// 48 hours at most (section 4).
const LIVE_PUMP: u64 = 10_000;
const PROGRESS: u64 = 600_000;
const LIVENESS: u64 = 48 * 3_600_000;
/// S-step-3's interval, in events, for each [`FILE_STEP`] bytes of the file:
/// an open reads it all, so a check costs an event the same however long the
/// file. Every 25 events whatever its length, seed 1000411, whose writes are
/// held to two a second for 525 343 events, was blocked past 645 s on
/// GitHub's runner over a file of megabytes.
const FILE_CHECK: u64 = 25;
const FILE_STEP: u64 = 64 << 10;
/// A plan is drawn this far ahead of each event its fault phase runs: past
/// what any seed reaches, so the count of events ends the phase.
const PLAN_MS_AN_EVENT: u64 = 200;
/// `--http-token`, where the server asks for one: what the harness's own
/// requests -- the setup, the other client, an index, a compact -- carry.
const SERVER_TOKEN: &str = "fennec-sim's server token, 32 bytes or more";
/// The key the issuer signs with, the server's `--jwt-secret`; a token
/// signed with the other is refused, as a key the server never took is.
const ISSUER_KEY: &[u8] = b"fennec-sim's issuer key, 32 bytes at least";
const FORGER_KEY: &[u8] = b"fennec-sim's key no server takes, 32 bytes";
/// The app's token reads and writes the shape's collection: a scoped
/// token, whose stream is seeded again at every resume and tells only the
/// deletions of rows it was sent (`sse::Seen`).
const POLICY: &str = "tasks read,write";
/// Its policy where the app names the other client's rows (`Faults::others`):
/// it reads every row, and changes its own.
const POLICY_OWN: &str =
    "tasks read,insert\ntasks update where priority >= 100\ntasks delete where priority >= 100";
/// The token's subject, every token the same: its Idempotency-Keys are its
/// own, the same across tokens (`idempotent::key`).
const SUB: &str = "app";
/// What tells a token past its `exp` (`access::EXPIRED_CODE`).
const EXPIRED_CODE: &str = r#""code":"token_expired""#;

/// When the server's writes reach its disk: `fennec-server --sync`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Durable {
    /// `always`: a write is answered once it is on disk
    /// (`Config::sync_on_write`).
    Always,
    /// `<ms>`: the syncer's tick (`durability::run_syncer`), 250 by
    /// default: a power loss takes what was answered since the last one.
    Every(u64),
    /// `off`: only as the server stops cleanly.
    Off,
}

/// The faults a seed runs with, drawn once (swarm testing: each seed
/// leaves some kinds out, so the others meet more often).
#[derive(Debug, Clone, Copy)]
pub struct Faults {
    pub request_lost: u64,
    pub answer_lost: u64,
    pub twice: u64,
    pub cut: u64,
    pub long_delay: u64,
    pub partitions: bool,
    pub crashes: bool,
    pub power: bool,
    pub fsync_fails: u64,
    pub drops: bool,
    pub flaps: bool,
    pub schema: bool,
    pub restarts: bool,
    pub swizzle: bool,
    pub clocks: bool,
    /// Where the server asks for a token -- `--http-token`, and the
    /// issuer's, signed with `--jwt-secret` -- the seconds a token lives;
    /// 0 for a server that asks for none.
    pub token_life: u64,
    /// The issuer's answer fails (`token_failed`), and is a token the
    /// server refuses -- another key's, or one minted expired -- in 1 000.
    pub issuer_fails: u64,
    pub bad_tokens: u64,
    /// The tenant's rates (`quota.rs`): rows written a second (`writes`)
    /// and bytes written a second (`write_bytes`), 0 for none.
    pub writes_rate: u64,
    pub bytes_rate: u64,
    /// `--sync`.
    pub durable: Durable,
    /// A server's restart may be a power loss, which cuts what no fsync
    /// covered.
    pub server_power: bool,
    /// `--request-rate`, a scoped caller's requests a second: the default,
    /// or one a sync's burst meets (`rate::admitted`'s 429).
    pub request_rate: u32,
    /// The other client's writes, in 1 000, made over the app's own rows
    /// -- a set of a row's title or its status, or its delete -- rather
    /// than its own: a row two clients write, whose end S-end-3 judges by
    /// the last write the server ran (`Land`).
    pub shared: u64,
    /// The app's sets and deletes, in 1 000, that name a row of the other
    /// client's beside the app's own: where the server asks for a token its
    /// policy filters that row out of them (`POLICY_OWN`), so the answer
    /// counts fewer rows than the replica changed, and no change says which.
    pub others: u64,
}

impl Faults {
    pub fn draw(seed: u64) -> Faults {
        let r = &mut Rng::seeded(seed, 1);
        Faults {
            request_lost: r.pick(&[0, 0, 20, 100]),
            answer_lost: r.pick(&[0, 0, 20, 100]),
            twice: r.pick(&[0, 0, 20, 100]),
            cut: r.pick(&[0, 0, 50, 200]),
            long_delay: r.pick(&[0, 50, 200]),
            partitions: r.per_mille(500),
            crashes: r.per_mille(500),
            power: r.per_mille(500),
            fsync_fails: r.pick(&[0, 0, 0, 30]),
            drops: r.per_mille(500),
            flaps: r.per_mille(300),
            schema: r.per_mille(300),
            restarts: r.per_mille(300),
            swizzle: r.per_mille(300),
            clocks: r.per_mille(300),
            token_life: r.pick(&[0, 0, 30, 300, 3600]),
            issuer_fails: r.pick(&[0, 0, 50, 200]),
            bad_tokens: r.pick(&[0, 0, 50, 200]),
            writes_rate: r.pick(&[0, 0, 2, 10]),
            bytes_rate: r.pick(&[0, 0, 0, 2048]),
            durable: r.pick(&[
                Durable::Always,
                Durable::Every(250),
                Durable::Every(1000),
                Durable::Off,
            ]),
            server_power: r.per_mille(500),
            request_rate: r.pick(&[fennec_http::rate::REQUEST_RATE, 20]),
            // Drawn last, so every field above is as it was drawn before.
            shared: r.pick(&[0, 200, 500]),
            // In half the seeds, none of `seeds/sync.txt`'s among them: each
            // is the run it was pinned for.
            others: r.pick(&[100, 200, 500, 0, 0, 0]),
        }
    }

    /// The liveness phase's: no fault. A message's loss, duplicate, long
    /// delay and cut, and the issuer's failures, are keyed draws made as it
    /// goes, so dropping the plan's entries alone left them firing until
    /// the run settled, and liveness was judged under them. The clocks'
    /// offsets and drift, the token's life, the quota's rates and `--sync`
    /// are the deployment's, not faults, and stay. Every field is named, so
    /// a fault a change adds is decided here.
    pub fn calm(&self) -> Faults {
        Faults {
            request_lost: 0,
            answer_lost: 0,
            twice: 0,
            cut: 0,
            long_delay: 0,
            partitions: false,
            crashes: false,
            power: false,
            fsync_fails: 0,
            drops: false,
            flaps: false,
            schema: false,
            restarts: false,
            swizzle: false,
            clocks: self.clocks,
            token_life: self.token_life,
            issuer_fails: 0,
            bad_tokens: 0,
            writes_rate: self.writes_rate,
            bytes_rate: self.bytes_rate,
            durable: self.durable,
            server_power: false,
            request_rate: self.request_rate,
            // The workload's, not a fault: the plan's entries, the other
            // client's writes among them, stop anyway.
            shared: self.shared,
            others: self.others,
        }
    }
}

/// The plan a seed draws: its top-level events, up to `horizon`.
pub fn draw_plan(seed: u64, steps: u64) -> Plan {
    let f = Faults::draw(seed);
    let r = &mut Rng::seeded(seed, 2);
    let horizon = steps.max(1) * PLAN_MS_AN_EVENT;
    let mut tops: Vec<(u64, Top)> = Vec::new();
    let mut t = 1;
    while t < horizon {
        tops.push((t, Top::App([r.draw(), r.draw(), r.draw()])));
        t += 50 + r.below(800);
    }
    let mut t = 5;
    while t < horizon {
        tops.push((t, Top::Other([r.draw(), r.draw(), r.draw()])));
        // What another client does beside its write, as the spike drew it.
        if f.flaps && r.per_mille(100) {
            tops.push((t + 1, Top::Flap));
        }
        if f.schema && r.per_mille(50) {
            tops.push((t + 1, Top::Schema(r.per_mille(500))));
        }
        if f.restarts && r.per_mille(30) {
            tops.push((t + 1, Top::Compact));
        }
        if f.restarts && r.per_mille(20) {
            tops.push((t + 1, Top::Restart));
        }
        t += 50 + r.below(1500);
    }
    if f.partitions {
        let mut t = 1000 + r.below(20_000);
        while t < horizon {
            let ms = 500 + r.below(20_000);
            tops.push((t, Top::Partition(ms)));
            t += ms + 1000 + r.below(30_000);
        }
    }
    if f.crashes {
        let mut t = 1000 + r.below(30_000);
        while t < horizon {
            tops.push((
                t,
                Top::Crash {
                    power: f.power && r.per_mille(500),
                },
            ));
            t += 1000 + r.below(30_000);
        }
    }
    if f.drops {
        let mut t = 500 + r.below(10_000);
        while t < horizon {
            tops.push((t, Top::Drop));
            t += 500 + r.below(15_000);
        }
    }
    if f.clocks {
        // Steps of an hour to 30 days, ahead or back, as chaos.py's clock
        // fault draws them; a step of the server's past a day ends the
        // idempotency keys' lifetime, a documented window.
        let mut t = 5000 + r.below(60_000);
        while t < horizon {
            let node = if r.per_mille(500) {
                Node::App
            } else {
                Node::Server
            };
            let hours = 1 + r.below(720) as i64;
            let by = hours * 3_600_000 * if r.per_mille(500) { 1 } else { -1 };
            tops.push((t, Top::Clock { node, by }));
            t += 5000 + r.below(120_000);
        }
    }
    if f.swizzle {
        // Links clogged one by one, then unclogged in another order.
        let mut t = 2000 + r.below(30_000);
        while t < horizon {
            let links: Vec<Link> = LINKS.into_iter().filter(|_| r.per_mille(600)).collect();
            let mut at = t;
            let clogs: Vec<u64> = links
                .iter()
                .map(|_| {
                    at += 1 + r.below(2000);
                    at
                })
                .collect();
            let last = at;
            for (link, at) in links.into_iter().zip(clogs) {
                let until = last + 1 + r.below(15_000);
                tops.push((
                    at,
                    Top::Clog {
                        link,
                        ms: until - at,
                    },
                ));
            }
            t = last + 20_000 + r.below(60_000);
        }
    }
    tops.sort_by_key(|(at, _)| *at);
    Plan {
        subject: "sync".into(),
        seed,
        until: None,
        entries: tops
            .into_iter()
            .enumerate()
            .map(|(id, (at, top))| Entry {
                id: id as u64,
                at,
                top,
            })
            .collect(),
        off: Vec::new(),
    }
}

/// An event of the run.
pub(crate) enum Ev {
    /// A request reaches the server; `answer` false: its answer is lost,
    /// or the binding gave up on it.
    Arrive {
        inc: u64,
        id: u64,
        sent: u64,
        copy: u64,
        method: String,
        url: String,
        headers: Vec<(String, String)>,
        body: String,
        answer: bool,
    },
    Answer {
        inc: u64,
        id: u64,
        status: u16,
        seq: u64,
        body: String,
    },
    /// A stream's request reaches the server.
    Open {
        inc: u64,
        id: u64,
        url: String,
        headers: Vec<(String, String)>,
    },
    /// A stream's head reaches the app: 200, or the refusal and its body.
    Opened {
        inc: u64,
        id: u64,
        status: u16,
        body: String,
    },
    /// A stream's bytes; `seeding` where they are a seed sent in parts.
    Bytes {
        inc: u64,
        id: u64,
        bytes: Vec<u8>,
        seeding: bool,
    },
    Closed {
        inc: u64,
        id: u64,
        why: &'static str,
    },
    Timer {
        inc: u64,
        id: u64,
    },
    /// The server's stream threads look at what changed: each open
    /// stream's turn, as a write wakes them.
    Pump,
    /// Stream `i`'s wait ran out at `at` -- its keep-alive's, its token's
    /// `exp` -- with no write to wake it.
    Wake {
        i: usize,
        at: u64,
    },
    /// The server's syncer's tick (`--sync <ms>`).
    Flush,
    /// The token issuer answers the app's ask.
    Issued {
        inc: u64,
        ask: u64,
    },
    /// The plan's entry, by its place.
    Top(usize),
    /// The partition ends.
    Heal,
    /// The app's process ends after a write whose fsync failed: it meets
    /// errors from there on and is opened again. The entry's id keys it.
    Crash {
        entry: u64,
    },
    /// The liveness phase's pump.
    Live,
}

impl Ev {
    fn node(&self, plan: &[Entry]) -> Node {
        match self {
            // The issuer mints by the server's clock, as a server's own
            // `--mint-token` does: a token is judged by the clock it was
            // minted by, whatever the app's says.
            Ev::Arrive { .. }
            | Ev::Open { .. }
            | Ev::Pump
            | Ev::Live
            | Ev::Wake { .. }
            | Ev::Flush
            | Ev::Issued { .. } => Node::Server,
            Ev::Top(i) => match plan[*i].top {
                Top::Other(_) | Top::Drop | Top::Schema(_) | Top::Compact | Top::Restart => {
                    Node::Server
                }
                _ => Node::App,
            },
            _ => Node::App,
        }
    }

    fn word(&self, plan: &[Entry]) -> String {
        match self {
            Ev::Arrive {
                id,
                copy,
                url,
                answer,
                ..
            } => format!("arrive {id}/{copy} {url} answer={answer}"),
            Ev::Answer {
                id,
                status,
                seq,
                body,
                ..
            } => format!("answer {id} {status} {seq} {body}"),
            Ev::Open { id, url, .. } => format!("open {id} {url}"),
            Ev::Opened {
                id, status, body, ..
            } => format!("opened {id} {status} {body}"),
            Ev::Bytes { id, bytes, .. } => format!("bytes {id} {}", String::from_utf8_lossy(bytes)),
            Ev::Closed { id, why, .. } => format!("closed {id} {why}"),
            Ev::Timer { id, .. } => format!("timer {id}"),
            Ev::Pump => "pump".into(),
            Ev::Wake { i, .. } => format!("wake {i}"),
            Ev::Flush => "flush".into(),
            Ev::Issued { ask, .. } => format!("issued {ask}"),
            Ev::Top(i) => format!("entry {} {}", plan[*i].id, plan[*i].top.text()),
            Ev::Heal => "heal".into(),
            Ev::Crash { entry } => format!("crash after entry {entry}'s failed fsync"),
            Ev::Live => "live".into(),
        }
    }

    /// What the run waits on to settle: none of the server's own clocks --
    /// a pump, a stream's wake, the syncer's tick -- which come for as
    /// long as it runs.
    fn awaited(&self) -> bool {
        !matches!(self, Ev::Pump | Ev::Live | Ev::Wake { .. } | Ev::Flush)
    }
}

/// A stream as the server holds it: the connection it is, and its step
/// between two turns.
pub(crate) struct Stream {
    pub inc: u64,
    pub id: u64,
    /// Where its last turn left it (`Turn::Wait`'s `after`).
    pub cursor: u64,
    pub open: bool,
    /// When its last byte was scheduled: a stream's bytes keep their order.
    last_at: u64,
    /// Its sends so far: what a send's keyed draws are numbered by.
    sends: u64,
    /// `sse.rs`'s step, `None` once the stream ended: let go of then, with
    /// the change ring it holds back to its seed's change.
    step: Option<sse::Stream>,
    /// Where its token is one the issuer minted with its key, when that
    /// token's `exp` passes, ms by the server's clock.
    exp_ms: Option<i64>,
    /// When its last turn's wait runs out, and the wake scheduled for it.
    due: u64,
    wake: Option<u64>,
}

impl Stream {
    fn close(&mut self) {
        self.open = false;
        self.step = None;
        self.wake = None;
    }
}

/// The server's clocks as its streams read them: the ones the scheduler
/// handed the thread (`fennec_core::time`), never the system's.
struct SimClocks;

impl fennec_http::replication::Clocks for SimClocks {
    fn at_ms(&self) -> u64 {
        fennec_core::time::now_ms().map_or(0, |ms| ms.max(0) as u64)
    }
    fn moment(&self) -> Instant {
        fennec_core::time::instant()
    }
}

/// The server: its database on its disk, and what its process holds --
/// its configuration, the hub its streams wait on, its tenant's quota as
/// it is held to it, its streams -- which a restart makes again.
pub(crate) struct Server {
    pub db: Arc<RwLock<Database>>,
    pub disk: Disk,
    cfg: fennec_http::Config,
    hub: Arc<sse::Hub>,
    quota: Arc<quota::Held>,
    pub streams: Vec<Stream>,
}

pub(crate) fn rows_of(db: &Database, q: &str) -> Vec<Row> {
    match db.query(
        &fennec_ql::parse_one(q).expect("the oracle's query parses"),
        &[],
    ) {
        Ok(Response::Rows(rs)) => rs.rows,
        _ => Vec::new(),
    }
}

/// The bearer token `headers` carry.
fn bearer(headers: &[(String, String)]) -> Option<&str> {
    headers
        .iter()
        .find(|(k, _)| k == "authorization")
        .and_then(|(_, v)| v.strip_prefix("Bearer "))
}

/// A token for the app, its `exp` at `exp` seconds, signed by `by`.
fn mint(by: &Access, exp: i64) -> String {
    by.mint(&format!(r#"{{"sub":"{SUB}","exp":{exp}}}"#))
        .expect("a token mints")
}

impl Server {
    fn new(f: &Faults) -> Server {
        let disk = Disk::new();
        let mut db = Database::with_sink(Box::new(disk.clone()));
        // Its run noted, as `fennec-server` settles a new file's before it
        // serves (`replication::settle_run`): a compact's image then carries
        // the note after it, as every restart's does (`World::restart`).
        fennec_http::replication::settle_run(&mut db, false).expect("the run is settled");
        let mut s = Server {
            db: Arc::new(RwLock::new(Database::new())),
            disk,
            cfg: fennec_http::Config::default(),
            hub: sse::Hub::new(),
            quota: quota::Held::new(quota::Quota::default()),
            streams: Vec::new(),
        };
        s.started(f, db);
        for q in SETUP {
            let (st, _, body) = s.query(q);
            assert_eq!(st, 200, "{q}: {body}");
        }
        // The file the server was started on holds the collection: under
        // `--sync off` a power loss took it with every row, and the run
        // went on against a server with no `tasks`.
        s.db.write()
            .unwrap_or_else(|e| e.into_inner())
            .sync()
            .expect("the setup syncs");
        s
    }

    /// A process started over `db`: its configuration as `fennec-server`'s
    /// flags make it, a hub of its own, and the tenant's quota with full
    /// buckets, held to as each block lands (`quota::limit`).
    fn started(&mut self, f: &Faults, mut db: Database) {
        let tokens = f.token_life > 0;
        let policy = if f.others > 0 { POLICY_OWN } else { POLICY };
        self.cfg = fennec_http::Config {
            sync_on_write: f.durable == Durable::Always,
            request_rate: f.request_rate,
            token: tokens.then(|| SERVER_TOKEN.to_string()),
            access: tokens.then(|| Arc::new(Access::new(ISSUER_KEY, policy).expect("a policy"))),
            ..fennec_http::Config::default()
        };
        self.hub = sse::Hub::new();
        self.quota = quota::Held::new(
            quota::Quota::default()
                .with(quota::Kind::Writes, f.writes_rate)
                .with(quota::Kind::WriteBytes, f.bytes_rate),
        );
        db.set_limit(quota::limit(&self.quota));
        *self.db.write().unwrap_or_else(|e| e.into_inner()) = db;
    }

    pub fn ttl_ms(&self) -> i64 {
        self.cfg.idempotency_ttl.as_millis() as i64
    }

    pub fn read(&self) -> std::sync::RwLockReadGuard<'_, Database> {
        self.db.read().unwrap_or_else(|e| e.into_inner())
    }

    fn req(method: &str, path_q: &str, headers: &[(String, String)], body: &str) -> Request {
        let (path, q) = path_q.split_once('?').unwrap_or((path_q, ""));
        // A server that asks for no token answers only under its machine's
        // name (crates/fennec-http/CLAUDE.md).
        let mut hs: Vec<(String, String)> = vec![("host".into(), "127.0.0.1:8080".into())];
        hs.extend(
            headers
                .iter()
                .map(|(k, v)| (k.to_ascii_lowercase(), v.clone())),
        );
        Request {
            method: if method == "GET" {
                Method::Get
            } else {
                Method::Post
            },
            target: path_q.to_string(),
            path: path.to_string(),
            query: fennec_http::http::parse_query(q),
            headers: hs,
            body: body.as_bytes().to_vec(),
            keep_alive: true,
        }
    }

    /// A request answered; `rated` where it is the tenant's client's, held
    /// to its rates as a tenant node holds each of its requests
    /// (`quota::within`).
    fn request(
        &self,
        method: &str,
        path_q: &str,
        headers: &[(String, String)],
        body: &str,
        rated: bool,
    ) -> (u16, u64, String) {
        let req = Server::req(method, path_q, headers, body);
        let resp = match rated {
            true => quota::within(&self.quota, || {
                fennec_http::handle(&self.db, &self.cfg, &req)
            }),
            false => fennec_http::handle(&self.db, &self.cfg, &req),
        };
        (
            resp.status,
            resp.seq.unwrap_or(0),
            String::from_utf8_lossy(&resp.body).into_owned(),
        )
    }

    /// The harness's own statement -- the setup's, the other client's, an
    /// index's, a compact -- under the server's token where it asks for
    /// one.
    fn query(&self, q: &str) -> (u16, u64, String) {
        let mut body = String::from("{\"query\":");
        json::escape_into(&mut body, q);
        body.push('}');
        let mut hs = vec![("content-type".to_string(), "application/json".to_string())];
        if let Some(t) = &self.cfg.token {
            hs.push(("authorization".into(), format!("Bearer {t}")));
        }
        self.request("POST", "/query", &hs, &body, false)
    }

    /// A subscription opened as the connection's loop opens one: its caller
    /// taken from its token (`fennec_http::caller`), then `sse.rs`'s step --
    /// read off the request, then begun, its seed written into the bytes
    /// handed back. The refusal, whole, where it is refused; no step where
    /// the stream ended as it began.
    fn subscribe(
        &self,
        path_q: &str,
        headers: &[(String, String)],
    ) -> std::result::Result<(Option<sse::Stream>, Vec<u8>), Answer> {
        let req = Server::req("GET", path_q, headers, "");
        let who = fennec_http::caller(&self.cfg, &req, &self.db)?;
        let opened = sse::Opened::open(&self.db, &req, &who)?;
        let mut out = Vec::new();
        let step = opened.start(&self.db, &mut out, &SimClocks);
        Ok((step, out))
    }
}

/// What the oracle expects of a row the app wrote, by its number.
#[derive(Debug, Clone)]
pub(crate) struct Expect {
    pub present: bool,
    pub title: String,
    /// A write over it whose fsync failed: it may or may not have reached
    /// the server, and the row's end is either.
    pub doubt: bool,
    /// A write over it was resent past its key's lifetime, a documented
    /// window: it may have run twice.
    pub window: bool,
}

/// What a write does to one of the app's rows where the server runs it:
/// the row's writes, the app's and the other client's, folded in the order
/// the server ran them, are where it ends (S-end-3, for a row the other
/// client wrote too).
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Land {
    /// The app's `put` or `insert`, which makes the row.
    Put(String),
    /// A `set` of its title, which writes the row where it is and none
    /// where it is not.
    Set(String),
    Del,
}

impl Land {
    /// The row's title after `lands` in turn, `None` where it ends gone.
    pub(crate) fn fold<'a>(lands: impl IntoIterator<Item = &'a Land>) -> Option<String> {
        let mut row = None;
        for l in lands {
            match l {
                Land::Put(t) => row = Some(t.clone()),
                Land::Set(t) => {
                    if let Some(title) = &mut row {
                        *title = t.clone();
                    }
                }
                Land::Del => row = None,
            }
        }
        row
    }
}

/// The sync subject's world: the app's replica and its sync, the server,
/// the network, the clocks, the disks, and what the oracle tracks.
pub struct World {
    pub(crate) q: Queue<Ev>,
    pub(crate) draws: Draws,
    pub(crate) faults: Faults,
    pub(crate) plan: Vec<Entry>,
    pub(crate) net: Net,
    /// The app's and the server's clocks.
    pub(crate) clocks: [Clock; 2],
    pub(crate) server: Server,
    pub(crate) disk: Disk,
    pub(crate) client: Database,
    pub(crate) sync: Sync,
    pub(crate) inc: u64,
    seed: u64,
    pub(crate) check_file: bool,
    pub(crate) quiescing: bool,
    next_n: i64,
    next_other: i64,
    pub(crate) expect: BTreeMap<i64, Expect>,
    /// The rows each app write touched, and what it does to each, by the
    /// key the sync queued it under: a resend past the key's lifetime, or a
    /// power loss taking it acknowledged, marks them. Never by its text,
    /// which the model's filters draw again over other rows (`is not
    /// null`): a window would fall on the rows of the text's latest write.
    pub(crate) wrote: BTreeMap<String, Vec<(i64, Land)>>,
    /// S-end-3's rule for a row two clients write. The change each app
    /// write's first run landed at, by its key: a replay of its answer is
    /// no run, and a power loss that took the change forgets it, the write
    /// sent again running anew. Each app row's writes as the server ran
    /// them, the app's and the other client's that wrote (`true`), by the
    /// change; a power loss takes those past the change it kept. The rows
    /// the other client's writes changed; and the key of the app's last
    /// write over each row.
    pub(crate) landed: BTreeMap<String, u64>,
    pub(crate) ran: BTreeMap<i64, Vec<(u64, Land, bool)>>,
    pub(crate) shared: BTreeSet<i64>,
    pub(crate) last_key: BTreeMap<i64, String>,
    /// The other client's writes that changed a row while app writes over
    /// it waited in the queue: the change each made, and the keys waiting.
    /// A race once one of those runs after it (`World::races_run`, the
    /// run's line); a write that reached no row, or none waiting, is none.
    races: Vec<(u64, Vec<String>)>,
    pub(crate) refused: Vec<String>,
    pub(crate) violations: Vec<Failure>,
    /// S-step-5: the write out, and the ids the core cancelled.
    pub(crate) out_post: Option<u64>,
    pub(crate) cancelled: BTreeSet<u64>,
    /// The documented window of an idempotency key's lifetime: each key's
    /// first run by the server's clock, and the queries resent past it.
    keys: BTreeMap<String, i64>,
    /// Each app write's text by the key the sync queued it under.
    labels: BTreeMap<String, String>,
    pub(crate) windowed: Vec<String>,
    pub(crate) documented: u64,
    pub(crate) events: u64,
    pub(crate) crashes: u64,
    pub(crate) app_writes: u64,
    pub(crate) doubts: u64,
    pub(crate) settled_at: u64,
    pub(crate) stuck: bool,
    slowest: (f64, String),
    /// What the core met, as a scenario's steps, where asked.
    pub(crate) skeleton: Option<Vec<String>>,
    frames: BTreeMap<(u64, u64), Vec<u8>>,
    /// The shape's rows as S-step-4 read them last, and the replica's
    /// change then: read again only once it wrote.
    shape: Option<(u64, Vec<String>)>,
    /// The event S-step-3 opens the file at next.
    file_check: u64,
    /// The issuer, which signs with the server's key, and one signing with
    /// a key no server takes.
    issuer: Access,
    forger: Access,
    /// The last token the issuer handed over: what the app's provider
    /// hands a sync opened again.
    token: Option<String>,
    /// Each token the issuer signed with the server's key, and its `exp`,
    /// seconds: what `judged` holds the server's answers to.
    minted: BTreeMap<String, i64>,
    /// The issuer's ask out, and the asks of this incarnation (S-step-5: at
    /// most one is out).
    asking: Option<u64>,
    asks: u64,
    /// The longest wait the server named (`retry_after_ms`): a wait the
    /// sync asks for is bounded by it, or by its backoffs' ceilings.
    named_wait: u64,
    /// `--sync <ms>`'s and `off`'s window: each keyed write the server
    /// answered 200, by the change it landed at, and the requests whose
    /// answer reached the app. A power loss that took the change takes the
    /// write; one answered before it is a documented window once its
    /// answer reaches the app (`lost`).
    served: Vec<(u64, u64, u64, String)>,
    acked: BTreeSet<(u64, u64)>,
    lost: BTreeMap<(u64, u64), String>,
    /// The syncer's next tick, where one is due.
    flush_at: Option<u64>,
    /// Counts for the run's line: tokens handed over, 401s, 429s, power
    /// losses of the server and the changes they took.
    tokens: u64,
    refused_tokens: u64,
    rated: u64,
    server_cuts: u64,
    lost_changes: u64,
    /// The server's schema last changed while the app held no seed: S-end-5's
    /// documented window, a change between the listing a collection was first
    /// made of and its first rows, which no start asks twice for.
    pub(crate) unseen: bool,
}

fn text(v: Option<&Value>) -> String {
    match v {
        Some(Value::Text(t)) => t.clone(),
        _ => String::new(),
    }
}

fn int(v: Option<&Value>) -> u64 {
    match v {
        Some(Value::Int(n)) => *n as u64,
        _ => 0,
    }
}

impl World {
    pub fn new(ask: &Ask, plan: &Plan) -> World {
        let faults = Faults::draw(plan.seed);
        let mut clocks = [Clock::default(); 2];
        if faults.clocks {
            let r = &mut Rng::seeded(plan.seed, 3);
            for c in &mut clocks {
                c.offset = r.below(1_200_000) as i64 - 600_000;
                c.drift_ppm = r.below(401) as i64 - 200;
            }
        }
        clocks[1].hand(0);
        let server = Server::new(&faults);
        let issuer = Access::new(ISSUER_KEY, "").expect("an issuer");
        let forger = Access::new(FORGER_KEY, "").expect("an issuer");
        let mut minted = BTreeMap::new();
        // An app signed in starts with a token, half the time; the other
        // half its first request is refused for having none.
        let token =
            (faults.token_life > 0 && Rng::seeded(plan.seed, 4).per_mille(500)).then(|| {
                let exp = clocks[1].wall(0).div_euclid(1000) + faults.token_life as i64;
                let t = mint(&issuer, exp);
                minted.insert(t.clone(), exp);
                t
            });
        clocks[0].hand(0);
        let disk = Disk::new();
        let mut client = Database::with_sink(Box::new(disk.clone()));
        let sync = Sync::start(&mut client, &config(plan.seed, 0, token.as_deref()))
            .expect("the sync starts");
        let mut w = World {
            q: Queue::default(),
            draws: Draws::new(plan.seed, &plan.off),
            faults,
            plan: plan.entries.clone(),
            net: Net::default(),
            clocks,
            server,
            disk,
            client,
            sync,
            inc: 0,
            seed: plan.seed,
            check_file: ask.check,
            quiescing: false,
            next_n: FIRST_N,
            next_other: 1,
            expect: BTreeMap::new(),
            wrote: BTreeMap::new(),
            landed: BTreeMap::new(),
            ran: BTreeMap::new(),
            shared: BTreeSet::new(),
            last_key: BTreeMap::new(),
            races: Vec::new(),
            refused: Vec::new(),
            violations: Vec::new(),
            out_post: None,
            cancelled: BTreeSet::new(),
            keys: BTreeMap::new(),
            labels: BTreeMap::new(),
            windowed: Vec::new(),
            documented: 0,
            events: 0,
            crashes: 0,
            app_writes: 0,
            doubts: 0,
            settled_at: 0,
            stuck: false,
            slowest: (0.0, String::new()),
            skeleton: ask.skeleton.then(|| {
                vec![match &token {
                    Some(t) => format!(r#"{{"do": "start", "token": "{t}"}}"#),
                    None => r#"{"do": "start", "token": null}"#.to_string(),
                }]
            }),
            frames: BTreeMap::new(),
            shape: None,
            file_check: FILE_CHECK,
            issuer,
            forger,
            token,
            minted,
            asking: None,
            asks: 0,
            named_wait: 0,
            served: Vec::new(),
            acked: BTreeSet::new(),
            lost: BTreeMap::new(),
            flush_at: None,
            tokens: 0,
            refused_tokens: 0,
            rated: 0,
            server_cuts: 0,
            lost_changes: 0,
            unseen: false,
        };
        w.say(Node::App, &format!("faults {:?}", w.faults));
        for i in 0..w.plan.len() {
            let at = w.plan[i].at;
            w.q.at(at, Ev::Top(i));
        }
        w.act();
        w
    }

    fn say(&self, node: Node, s: &str) {
        oracle::say(format!("{:>9} {:<6} {s}", self.q.now, node.word()));
    }

    pub(crate) fn violation(&mut self, what: &str, message: String) {
        let at = self.q.now;
        self.violations
            .push(Failure::new(what, format!("at {at}: {message}")));
    }

    fn delay(&mut self, a: u64, b: u64, c: u64) -> u64 {
        Net::delay(&mut self.draws, self.faults.long_delay, a, b, c)
    }

    /// Performs every action the sync hands back, until it hands none.
    fn act(&mut self) {
        let mut n = 0;
        loop {
            let acts = self.sync.actions();
            if acts == "[]" {
                return;
            }
            self.say(Node::App, &format!("actions {acts}"));
            let Ok(Value::List(acts)) = json::parse_json(&acts) else {
                return self.violation("action", format!("actions that are no JSON list: {acts}"));
            };
            n += acts.len();
            if n > oracle::ACTIONS_AN_EVENT {
                return self.violation(
                    "bounded work",
                    format!("an event handed back {n} actions and more"),
                );
            }
            for a in acts {
                self.perform(&a);
            }
        }
    }

    fn perform(&mut self, a: &Value) {
        let id = int(member(a, "id"));
        let inc = self.inc;
        let what = text(member(a, "do"));
        if matches!(what.as_str(), "request" | "stream" | "cancel" | "wait")
            && self.cancelled.contains(&id)
        {
            self.violation(
                "action",
                format!("`{what}` names {id}, which the core cancelled"),
            );
        }
        let headers: Vec<(String, String)> = match member(a, "headers") {
            Some(Value::Object(m)) => m
                .iter()
                .map(|(k, v)| (k.to_ascii_lowercase(), text(Some(v))))
                .collect(),
            _ => vec![],
        };
        match what.as_str() {
            "request" => {
                let url = text(member(a, "url"));
                let method = text(member(a, "method"));
                let body = text(member(a, "body"));
                if method == "POST" {
                    self.sent_write(id, &headers);
                }
                if self.net.partitioned {
                    let t = 1 + self.draws.below(Key::new(Choice::Delay, inc, id, 9), 50);
                    return self.q.after(
                        t,
                        Ev::Answer {
                            inc,
                            id,
                            status: 0,
                            seq: 0,
                            body: "connection refused".into(),
                        },
                    );
                }
                let sent = self.q.now;
                let lost_request = self.draws.fault(
                    Key::new(Choice::RequestLost, inc, id, 0),
                    self.faults.request_lost,
                );
                let lost_answer = self.draws.fault(
                    Key::new(Choice::AnswerLost, inc, id, 0),
                    self.faults.answer_lost,
                );
                let d = self.delay(inc, id, 0);
                let arrive = self.net.deliver(Link::Up, sent + d);
                let late = arrive > sent + TIMEOUT;
                if lost_request || lost_answer || late {
                    self.q.at(
                        sent + TIMEOUT,
                        Ev::Answer {
                            inc,
                            id,
                            status: 0,
                            seq: 0,
                            body: "timed out".into(),
                        },
                    );
                }
                if !lost_request {
                    let twice = self
                        .draws
                        .fault(Key::new(Choice::Twice, inc, id, 0), self.faults.twice);
                    if twice {
                        // Sent again by something between, a proxy's
                        // retry: run twice, answered once.
                        let d = self.delay(inc, id, 2);
                        let at = self.net.deliver(Link::Up, sent + d);
                        let (method, url, headers, body) =
                            (method.clone(), url.clone(), headers.clone(), body.clone());
                        self.q.at(
                            at,
                            Ev::Arrive {
                                inc,
                                id,
                                sent,
                                copy: 1,
                                method,
                                url,
                                headers,
                                body,
                                answer: false,
                            },
                        );
                    }
                    let answer = !(lost_answer || late);
                    self.q.at(
                        arrive,
                        Ev::Arrive {
                            inc,
                            id,
                            sent,
                            copy: 0,
                            method,
                            url,
                            headers,
                            body,
                            answer,
                        },
                    );
                }
            }
            "stream" => {
                let url = text(member(a, "url"));
                if self.net.partitioned {
                    let t = 1 + self
                        .draws
                        .below(Key::new(Choice::Delay, STREAM | inc, id, 9), 50);
                    return self.q.after(
                        t,
                        Ev::Closed {
                            inc,
                            id,
                            why: "connection refused",
                        },
                    );
                }
                let d = self.delay(STREAM | inc, id, 0);
                let at = self.net.deliver(Link::Up, self.q.now + d);
                self.q.at(
                    at,
                    Ev::Open {
                        inc,
                        id,
                        url,
                        headers,
                    },
                );
            }
            "cancel" => {
                self.cancelled.insert(id);
                for s in &mut self.server.streams {
                    if s.inc == inc && s.id == id {
                        s.close();
                    }
                }
            }
            "wait" => {
                let ms = int(member(a, "ms"));
                // The network's backoff's ceiling, the token's where the
                // server asks for one -- only a token's timer waits it --
                // or the longest wait the server named, 30% jitter on top
                // (`Sync::wait`).
                let token = match self.faults.token_life {
                    0 => 0,
                    _ => fennec_abi::sync::TOKEN_BACKOFF_MAX_MS,
                };
                let most = fennec_abi::sync::BACKOFF_MAX_MS
                    .max(token)
                    .max(self.named_wait)
                    * 13
                    / 10
                    + 1;
                // But the one a reopened stream asks for, which starts its
                // count again where it stays open that long.
                if ms > most && ms != fennec_abi::sync::PROVED_MS {
                    self.violation("action", format!("a wait of {ms} ms, past {most}"));
                }
                self.q.after(ms, Ev::Timer { inc, id });
            }
            "refused" => {
                let q = text(member(a, "query"));
                match !q.is_empty() && self.windowed.contains(&q) {
                    true => self.window(&format!(
                        "a write resent past its key's lifetime refused: {q}"
                    )),
                    false => self.refused.push(json::to_string(a)),
                }
            }
            "token" => {
                if self.faults.token_life == 0 {
                    return self.violation(
                        "action",
                        "asked for a token: this server asks for none".into(),
                    );
                }
                // S-step-5: one ask out at a time.
                if let Some(out) = self.asking {
                    self.violation(
                        "action",
                        format!("a token asked for while ask {out} is out"),
                    );
                }
                self.asks += 1;
                let ask = self.asks;
                self.asking = Some(ask);
                // The issuer's latency: a round trip of its own.
                let d = 1 + self.draws.below(Key::new(Choice::Token, inc, ask, 0), 300);
                self.q.after(d, Ev::Issued { inc, ask });
            }
            "changed" | "status" => {}
            other => self.violation("action", format!("an action of no kind: `{other}`")),
        }
    }

    /// S-step-5: a write is sent one at a time, in its queue's order, under
    /// its idempotency key.
    fn sent_write(&mut self, id: u64, headers: &[(String, String)]) {
        let key = headers
            .iter()
            .find(|(k, _)| k == "idempotency-key")
            .map(|(_, v)| v.clone());
        let Some(key) = key.filter(|k| !k.is_empty()) else {
            return self.violation(
                "action",
                format!("write {id} is sent with no idempotency-key"),
            );
        };
        if let Some(out) = self.out_post {
            self.violation("action", format!("write {id} is sent while {out} is out"));
        }
        self.out_post = Some(id);
        // A replica failed by a storage error keeps what it had on disk
        // until it is opened again, while its queue in memory goes on: its
        // file is no measure of the order then.
        if self.client.failure().is_some() {
            return;
        }
        let head = rows_of(
            &self.client,
            "get _sync_queue order id asc limit 1 select key",
        );
        let first = head.first().map(|r| text(r.values.first()));
        if first.as_deref() != Some(key.as_str()) {
            self.violation(
                "action",
                format!("write {id} is sent under {key}, the queue's first is {first:?}"),
            );
        }
    }

    /// A violation inside a documented window: counted and named, never
    /// failed.
    pub(crate) fn window(&mut self, what: &str) {
        self.documented += 1;
        self.say(Node::App, &format!("documented: {what}"));
    }

    /// Runs the next event; false when none is left.
    pub fn step(&mut self) -> bool {
        let Some(ev) = self.q.pop() else { return false };
        self.events += 1;
        oracle::progress(self.events, self.q.now);
        let node = ev.node(&self.plan);
        self.clocks[node as usize].hand(self.q.now);
        let word = ev.word(&self.plan);
        self.say(node, &word);
        // The harness's own reading, never the simulation's: how long the
        // step took, for the run's line.
        let began = std::time::Instant::now();
        let cur = self.inc;
        match ev {
            Ev::Arrive {
                inc,
                id,
                sent,
                method,
                url,
                headers,
                body,
                answer,
                ..
            } => self.arrive(inc, id, sent, &method, &url, &headers, &body, answer),
            Ev::Answer {
                inc,
                id,
                status,
                seq,
                body,
            } if inc == cur => {
                if self.out_post == Some(id) {
                    self.out_post = None;
                }
                if status == 200 {
                    self.acked.insert((inc, id));
                    if let Some(key) = self.lost.remove(&(inc, id)) {
                        self.lost_write(&key);
                    }
                }
                if let Some(s) = &mut self.skeleton {
                    if status != 0 || self.out_post.is_none() {
                        s.push(format!(
                            r#"{{"do": "answer", "status": {status}, "seq": {seq}, "body": {}}}"#,
                            json_or_text(&body)
                        ));
                    }
                }
                self.sync.response(&mut self.client, id, status, seq, &body)
            }
            Ev::Open {
                inc,
                id,
                url,
                headers,
            } => self.open(inc, id, &url, &headers),
            Ev::Opened {
                inc,
                id,
                status,
                body,
            } if inc == cur => {
                if let Some(s) = &mut self.skeleton {
                    if status != 200 {
                        s.push(format!(
                            r#"{{"do": "stream_status", "status": {status}, "body": {}}}"#,
                            json_or_text(&body)
                        ));
                    }
                }
                self.sync.opened(&mut self.client, id, status, &body)
            }
            Ev::Bytes {
                inc,
                id,
                bytes,
                seeding,
            } if inc == cur => self.bytes(id, &bytes, seeding),
            Ev::Closed { inc, id, why } if inc == cur => {
                if let Some(s) = &mut self.skeleton {
                    s.push(r#"{"do": "drop"}"#.into());
                }
                self.sync.closed(&mut self.client, id, why)
            }
            Ev::Timer { inc, id } if inc == cur => {
                if let Some(s) = &mut self.skeleton {
                    s.push(r#"{"do": "fire"}"#.into());
                }
                self.sync.timer(&mut self.client, id)
            }
            Ev::Answer { .. }
            | Ev::Opened { .. }
            | Ev::Bytes { .. }
            | Ev::Closed { .. }
            | Ev::Timer { .. } => {
                // A process that has gone hears nothing.
            }
            Ev::Pump | Ev::Live => {
                for i in 0..self.server.streams.len() {
                    if self.server.streams[i].open {
                        self.turn(i);
                    }
                }
                if matches!(ev, Ev::Live) && self.quiescing {
                    self.q.after(LIVE_PUMP, Ev::Live);
                }
            }
            Ev::Wake { i, at } => {
                let s = &mut self.server.streams[i];
                if s.wake == Some(at) {
                    s.wake = None;
                    match (s.open, s.due <= at) {
                        (true, true) => self.turn(i),
                        (true, false) => {
                            let due = s.due;
                            s.wake = Some(due);
                            self.q.at(due, Ev::Wake { i, at: due });
                        }
                        _ => {}
                    }
                }
            }
            Ev::Flush => self.flush(),
            Ev::Issued { inc, ask } if inc == cur && self.asking == Some(ask) => {
                self.issued(inc, ask)
            }
            Ev::Issued { .. } => {
                // An ask of a process that has gone.
            }
            Ev::Top(i) => self.top(i),
            Ev::Heal => {
                self.net.partitioned = false;
                self.signal(true);
            }
            Ev::Crash { entry } => {
                if !self.quiescing || self.client.failure().is_some() {
                    let power = self.draws.fault(
                        Key::new(Choice::PowerCut, entry, 1, 0),
                        if self.faults.power { 500 } else { 0 },
                    );
                    let cut = power.then(|| {
                        self.disk.power_cut(self.draws.value(Key::new(
                            Choice::PowerCut,
                            entry,
                            2,
                            0,
                        )))
                    });
                    self.crash(cut);
                }
            }
        }
        self.act();
        if self.q.len() > oracle::QUEUED {
            self.violation("bounded work", format!("{} events queued", self.q.len()));
        }
        if self.check_file && self.events >= self.file_check && self.client.failure().is_none() {
            self.same_as_its_file();
            let len = self.disk.file().bytes.len() as u64;
            self.file_check = self.events + FILE_CHECK * (1 + len / FILE_STEP);
        }
        let took = began.elapsed().as_secs_f64() * 1000.0;
        if took > self.slowest.0 {
            self.slowest = (took, word.split(' ').next().unwrap_or("").to_string());
        }
        true
    }

    #[allow(clippy::too_many_arguments)]
    fn arrive(
        &mut self,
        inc: u64,
        id: u64,
        sent: u64,
        method: &str,
        url: &str,
        headers: &[(String, String)],
        body: &str,
        answer: bool,
    ) {
        let path = url.strip_prefix(URL).unwrap_or(url).to_string();
        let key = headers
            .iter()
            .find(|(k, _)| k == "idempotency-key")
            .map(|(_, v)| v.clone())
            .filter(|_| method == "POST");
        if let Some(key) = &key {
            self.resent(key);
        }
        // The tenant's rates are the real `quota.rs`'s, refilling by the
        // server's clock: a 429 is the bucket's, its wait the bucket's.
        let (status, seq, out) = self.server.request(method, &path, headers, body, true);
        self.say(Node::Server, &format!("served {status} {seq} {out}"));
        self.judged(headers, status, &out, "a request");
        if matches!(status, 429 | 503) {
            self.rated += 1;
            if let Ok(v) = json::parse_json(&out) {
                self.named_wait = self.named_wait.max(int(member(&v, "retry_after_ms")));
            }
        }
        if let (Some(key), 200) = (key, status) {
            let now = self.clocks[Node::Server as usize].wall(self.q.now);
            self.keys.entry(key.clone()).or_insert(now);
            self.answered(&key, seq);
            self.served.push((seq, inc, id, key));
        }
        if answer {
            let d = self.delay(inc, id, 1);
            let at = self.net.deliver(Link::Down, self.q.now + d);
            match self.net.partitioned || at > sent + TIMEOUT {
                true => {
                    let t = (sent + TIMEOUT).max(self.q.now);
                    self.q.at(
                        t,
                        Ev::Answer {
                            inc,
                            id,
                            status: 0,
                            seq: 0,
                            body: "timed out".into(),
                        },
                    )
                }
                false => self.q.at(
                    at,
                    Ev::Answer {
                        inc,
                        id,
                        status,
                        seq,
                        body: out,
                    },
                ),
            }
        }
        self.pump_soon();
    }

    /// The documented window of a key's lifetime (F2): a write the server
    /// ran once, whose key it is resent under past `--idempotency-ttl` by
    /// the server's clock, may run again. A key's time is its first run's,
    /// never a refusal's -- a 429 of the tenant's rate ran nothing.
    fn resent(&mut self, key: &str) {
        let now = self.clocks[Node::Server as usize].wall(self.q.now);
        let Some(&first) = self.keys.get(key) else {
            return;
        };
        if now - first >= self.server.ttl_ms() {
            self.window(&format!(
                "{key} resent {} ms after its first run",
                now - first
            ));
            self.in_window(key);
            // The body holds the write's text with its values apart; the
            // app wrote it under its key, as its label.
            if let Some(label) = self.labels.get(key).cloned() {
                self.windowed.push(label);
            }
        }
    }

    fn pump_soon(&mut self) {
        let seq = self.server.read().change_seq();
        let t = 1 + self
            .draws
            .below(Key::new(Choice::Delay, u64::MAX, seq, 0), 20);
        self.q.after(t, Ev::Pump);
        self.flush_soon();
    }

    /// `--sync <ms>`: the syncer's next tick, where none is due. It passes
    /// every interval, flushing where the database is dirty; a tick is
    /// scheduled only where a request may have dirtied it, which flushes
    /// at the ticks a syncer passing every interval would.
    fn flush_soon(&mut self) {
        if let (Durable::Every(ms), None) = (self.faults.durable, self.flush_at) {
            let at = (self.q.now / ms + 1) * ms;
            self.flush_at = Some(at);
            self.q.at(at, Ev::Flush);
        }
    }

    /// The syncer's pass (`durability::run_syncer`): the flush under the
    /// write lock, its durability after it, a failure the database's.
    fn flush(&mut self) {
        self.flush_at = None;
        let flushed = {
            let mut g = self.server.db.write().unwrap_or_else(|e| e.into_inner());
            if !g.is_dirty() || g.failure().is_some() {
                return;
            }
            g.flush()
        };
        match flushed {
            Ok(Some(durability)) => {
                if let Err(e) = durability() {
                    self.say(Node::Server, &format!("sync error: {e}"));
                    self.server
                        .db
                        .write()
                        .unwrap_or_else(|e| e.into_inner())
                        .fail(&e);
                }
            }
            Ok(None) => {}
            Err(e) => self.say(Node::Server, &format!("sync error: {e}")),
        }
    }

    /// A stream's request at the server: refused -- its token, its shape
    /// -- with the refusal as its head, or opened, its seed written and its
    /// first turn taken, as `sse::serve` takes it after the seed.
    fn open(&mut self, inc: u64, id: u64, url: &str, headers: &[(String, String)]) {
        let path = url.strip_prefix(URL).unwrap_or(url).to_string();
        let d = self.delay(STREAM | inc, id, 1);
        let at = self.net.deliver(Link::Stream, self.q.now + d);
        let (step, bytes) = match self.server.subscribe(&path, headers) {
            Ok(o) => o,
            Err(refused) => {
                let body = String::from_utf8_lossy(&refused.body).into_owned();
                self.say(Node::Server, &format!("refused {} {body}", refused.status));
                self.judged(headers, refused.status, &body, "a stream's opening");
                return self.q.at(
                    at,
                    Ev::Opened {
                        inc,
                        id,
                        status: refused.status,
                        body,
                    },
                );
            }
        };
        self.judged(headers, 200, "", "a stream's opening");
        let exp_ms = bearer(headers)
            .and_then(|t| self.minted.get(t))
            .map(|exp| exp * 1000);
        let open = step.is_some();
        self.server.streams.push(Stream {
            inc,
            id,
            cursor: 0,
            open: true,
            last_at: at,
            sends: 0,
            step,
            exp_ms,
            due: 0,
            wake: None,
        });
        self.q.at(
            at,
            Ev::Opened {
                inc,
                id,
                status: 200,
                body: String::new(),
            },
        );
        let i = self.server.streams.len() - 1;
        self.send(i, bytes);
        match open {
            true => self.turn(i),
            false => self.end(i),
        }
    }

    /// Stream `i`'s turn (`sse::Stream::turn`): what changed since the last
    /// sent down it, then its wait -- till a write pumps it, or its wake --
    /// or its end, its last bytes sent and the connection closed. A token's
    /// `exp` is held here as a request's is: the turn at or past it ends
    /// the stream with `token_expired`, and none before it does.
    fn turn(&mut self, i: usize) {
        let wall = self.clocks[Node::Server as usize].wall(self.q.now);
        let (turned, out) = {
            let Server {
                db,
                cfg,
                hub,
                streams,
                ..
            } = &mut self.server;
            let Some(step) = streams[i].step.as_mut() else {
                return;
            };
            let mut out = Vec::new();
            let turned = step.turn(db, cfg, hub, &mut out, &SimClocks, || false);
            (turned, out)
        };
        if let Some(exp) = self.server.streams[i].exp_ms {
            let told = matches!(turned, sse::Turn::End)
                && String::from_utf8_lossy(&out).contains(EXPIRED_CODE);
            if (wall >= exp) != told {
                self.violation(
                    "token",
                    format!(
                        "a stream whose token's exp is {exp} ms, at {wall} by the server's clock: \
                         ended for its expiry {told}"
                    ),
                );
            }
        }
        self.send(i, out);
        match turned {
            sse::Turn::Wait { after, timeout } => {
                let now = self.q.now;
                let s = &mut self.server.streams[i];
                s.cursor = after;
                if s.open {
                    let due = now + (timeout.as_millis() as u64).max(1);
                    s.due = due;
                    if s.wake.is_none_or(|w| due < w) {
                        s.wake = Some(due);
                        self.q.at(due, Ev::Wake { i, at: due });
                    }
                }
            }
            sse::Turn::End => self.end(i),
        }
    }

    /// The server ends stream `i`: the connection closes after its last
    /// byte.
    fn end(&mut self, i: usize) {
        let now = self.q.now;
        let s = &mut self.server.streams[i];
        if s.open {
            s.close();
            let (inc, id, at) = (s.inc, s.id, s.last_at);
            self.q.at(at.max(now) + 1, Ev::Closed { inc, id, why: "" });
        }
    }

    /// `bytes` down stream `i`, in pieces as a network cuts them, after
    /// whatever it was sent before; now and then cut off part way. Bytes of
    /// a seed in parts are marked, for S-step-4.
    fn send(&mut self, i: usize, bytes: Vec<u8>) {
        if bytes.is_empty() || !self.server.streams[i].open {
            return;
        }
        let seeding = {
            let text = String::from_utf8_lossy(&bytes);
            text.contains(r#""more":true"#) || text.contains(r#""part":"#)
        };
        let (inc, id, n) = {
            let s = &mut self.server.streams[i];
            s.sends += 1;
            (s.inc, s.id, s.sends)
        };
        let a = STREAM | inc;
        let cut = self
            .draws
            .fault(Key::new(Choice::StreamCut, a, id, n), self.faults.cut)
            .then(|| {
                self.draws.below(
                    Key::new(Choice::StreamCut, a, id, n | 1 << 32),
                    bytes.len() as u64,
                ) as usize
            });
        let end = cut.unwrap_or(bytes.len());
        let d = self.delay(a, id, n + 1);
        let mut at = self.server.streams[i]
            .last_at
            .max(self.net.deliver(Link::Stream, self.q.now + d));
        let r = &mut Rng::seeded(
            self.draws
                .value(Key::new(Choice::Delay, a, id, n | 1 << 33)),
            0,
        );
        let mut pos = 0;
        while pos < end {
            let k = (1 + r.below(64) as usize).min(end - pos);
            at += r.below(3);
            self.q.at(
                at,
                Ev::Bytes {
                    inc,
                    id,
                    bytes: bytes[pos..pos + k].to_vec(),
                    seeding,
                },
            );
            pos += k;
        }
        self.server.streams[i].last_at = at;
        if cut.is_some() {
            self.server.streams[i].close();
            self.q.at(
                at + 1,
                Ev::Closed {
                    inc,
                    id,
                    why: "connection reset",
                },
            );
        }
    }

    /// A stream's bytes to the core. Bytes of a seed in parts are held to
    /// S-step-4: while `_sync_seed` holds parts, the shape's rows are as
    /// they were. A seed comes in bytes by the ten: rows are read where the
    /// replica wrote since they were read last, not twice a delivery.
    fn bytes(&mut self, id: u64, bytes: &[u8], seeding: bool) {
        let at = self.client.change_seq();
        let before = seeding.then(|| match self.shape.take() {
            Some((seq, rows)) if seq == at => rows,
            _ => self.rows("get tasks"),
        });
        if self.skeleton.is_some() {
            self.frames_in(id, bytes);
        }
        self.sync.bytes(&mut self.client, id, bytes);
        if let Some(before) = before {
            if self.client.change_seq() == at {
                self.shape = Some((at, before));
                return;
            }
            let now = self.rows("get tasks");
            if now != before && !rows_of(&self.client, "get _sync_seed").is_empty() {
                self.violation(
                    "half seeded",
                    "the shape's rows changed while its seed's parts wait in _sync_seed".into(),
                );
            }
            self.shape = Some((self.client.change_seq(), now));
        }
    }

    /// The SSE frames the core met, as a scenario's steps.
    fn frames_in(&mut self, id: u64, bytes: &[u8]) {
        let buf = self.frames.entry((self.inc, id)).or_default();
        buf.extend_from_slice(bytes);
        while let Some(end) = buf.windows(2).position(|w| w == b"\n\n") {
            let frame: Vec<u8> = buf.drain(..end + 2).collect();
            let frame = String::from_utf8_lossy(&frame).into_owned();
            let name = frame
                .lines()
                .find_map(|l| l.strip_prefix("event: "))
                .unwrap_or("");
            let data = frame
                .lines()
                .find_map(|l| l.strip_prefix("data: {"))
                .unwrap_or("}");
            if let Some(s) = &mut self.skeleton {
                s.push(format!(r#"{{"do": "{name}", {data}"#));
            }
        }
    }

    pub(crate) fn rows(&self, q: &str) -> Vec<String> {
        rows_of(&self.client, q)
            .iter()
            .map(|r| format!("{} {:?}", r.id, r.values))
            .collect()
    }

    fn signal(&mut self, online: bool) {
        if let Some(s) = &mut self.skeleton {
            s.push(format!(r#"{{"do": "online", "online": {online}}}"#));
        }
        let _ = self
            .sync
            .signal(&mut self.client, &format!("{{\"online\":{online}}}"));
    }

    fn drop_streams(&mut self) {
        for i in 0..self.server.streams.len() {
            let s = &mut self.server.streams[i];
            if s.open {
                s.close();
                let (inc, id, at) = (s.inc, s.id, s.last_at);
                self.q.at(
                    at.max(self.q.now) + 1,
                    Ev::Closed {
                        inc,
                        id,
                        why: "connection reset",
                    },
                );
            }
        }
    }

    fn top(&mut self, i: usize) {
        if self.quiescing {
            return;
        }
        let Entry { id, top, .. } = self.plan[i].clone();
        let before = made(&self.server.read());
        match top {
            Top::App(d) => self.app_write(id, d),
            Top::Other(d) => self.other_write(d),
            Top::Partition(ms) => {
                if !self.net.partitioned {
                    self.net.partitioned = true;
                    self.drop_streams();
                    self.signal(false);
                    self.q.after(ms, Ev::Heal);
                }
            }
            Top::Crash { power } => {
                let cut = power.then(|| {
                    self.disk
                        .power_cut(self.draws.value(Key::new(Choice::PowerCut, id, 0, 0)))
                });
                self.crash(cut);
            }
            Top::Drop => self.drop_streams(),
            Top::Clock { node, by } => self.clocks[node as usize].stepped += by,
            Top::Flap => {
                self.signal(false);
                self.act();
                if !self.net.partitioned {
                    self.signal(true);
                }
            }
            Top::Schema(make) => {
                let q = match make {
                    true => "create index on tasks (title) @hash",
                    false => "drop index on tasks (title)",
                };
                let (st, _, body) = self.server.query(q);
                self.say(Node::Server, &format!("{q}: {st} {body}"));
                self.pump_soon();
            }
            Top::Compact => {
                let (st, _, body) = self.server.query("compact");
                self.say(Node::Server, &format!("compact: {st} {body}"));
            }
            Top::Restart => self.restart(id),
            Top::Clog { link, ms } => self.net.clog(link, self.q.now + ms),
        }
        // An index made or dropped, or one a power loss took back.
        if made(&self.server.read()) != before {
            self.unseen = !self.seeded();
        }
    }

    /// The server started again from its file, its memory -- the change
    /// ring the streams resume from, its buckets, its tokens kept -- gone:
    /// after it stopped cleanly, `fennec-server`'s shutdown syncing what
    /// `--sync` had not; or, where the seed's server may lose its power,
    /// half the time after a power loss, which cuts what no fsync covered
    /// (`--sync <ms>`'s last interval, `off`'s every write since the file
    /// was last written whole), the writes answered in it a documented
    /// window.
    fn restart(&mut self, entry: u64) {
        let before = self.server.read().change_seq();
        // Drawn for every seed where the server may lose its power: a
        // server that lost changes a stream was sent numbers its next
        // writes with them, and forks its history where it came back
        // (F3, docs/design/simulation.md), so a stream resumed past them
        // is seeded again rather than never told of the writes made under
        // them (seed 317, pinned).
        let power = self.draws.fault(
            Key::new(Choice::PowerCut, entry, 4, 0),
            match self.faults.server_power {
                true => 500,
                false => 0,
            },
        );
        // Every stream goes with the process, and its hold on the change
        // ring with it; then the process itself.
        self.drop_streams();
        let mut old = std::mem::replace(
            &mut *self.server.db.write().unwrap_or_else(|e| e.into_inner()),
            Database::new(),
        );
        let cut = match power {
            // The one shutdown's end: synced, and the file ended with its
            // close's mark (`Database::close_log`), so the next open keeps
            // the run.
            false => {
                old.close_log();
                None
            }
            true => Some(self.server.disk.power_cut(self.draws.value(Key::new(
                Choice::PowerCut,
                entry,
                5,
                0,
            )))),
        };
        drop(old);
        let (mut db, said) = self.server.disk.reopen(cut);
        let kept = db.change_seq();
        // Its run, as `fennec-server` settles it before it serves: a
        // history of its own where the file did not stop clean, its id
        // drawn from the run (`replication::sim::ids`).
        fennec_http::replication::sim::ids(Some(self.seed.rotate_left(29) ^ entry));
        let forked =
            fennec_http::replication::settle_run(&mut db, false).expect("the run is settled");
        self.say(
            Node::Server,
            &format!(
                "restarted at {before}, power={:?}: {said}, now {kept}{}",
                cut.map(|c| c.1),
                match forked {
                    Some(id) => format!(", history {id:016x}"),
                    None => String::new(),
                }
            ),
        );
        if cut.is_none() {
            assert_eq!(before, kept, "a clean restart keeps the change counter");
        }
        self.server.started(&self.faults, db);
        if cut.is_some() {
            self.server_cuts += 1;
        }
        if kept < before {
            self.lost_tail(kept, before);
        }
    }

    /// The server came back at change `kept` from `before`: each keyed
    /// write it answered past `kept` is gone, a documented window --
    /// `--sync <ms>` and `off` answer before the fsync -- once its answer
    /// reached the app, now or later. Under `--sync always` none is: a
    /// write is answered once it is on disk, a replay once all the
    /// database holds is (`idempotent::replay`), and after a storage error
    /// both are 500, so a 200 the cut took fails the run whether or not
    /// it reached the app (server.html, `--sync`). Read as a window, a
    /// server answering before its fsync passed every seed.
    fn lost_tail(&mut self, kept: u64, before: u64) {
        self.lost_changes += before - kept;
        // What ran past `kept` is gone with it: the app's writes it took
        // run anew when sent again, and the other client's are not.
        self.landed.retain(|_, seq| *seq <= kept);
        for lands in self.ran.values_mut() {
            lands.retain(|(seq, ..)| *seq <= kept);
        }
        let (gone, stay): (Vec<_>, Vec<_>) = std::mem::take(&mut self.served)
            .into_iter()
            .partition(|w| w.0 > kept);
        self.served = stay;
        for (seq, inc, id, key) in gone {
            if self.faults.durable == Durable::Always {
                self.violation(
                    "lost write",
                    format!(
                        "{key}, answered 200 at change {seq} under --sync always, lost to \
                         the server's power loss, which kept {kept} of {before}"
                    ),
                );
                continue;
            }
            match self.acked.contains(&(inc, id)) {
                true => self.lost_write(&key),
                false => {
                    self.lost.insert((inc, id), key);
                }
            }
        }
    }

    /// A write acknowledged that the server's power loss took: its rows
    /// may end either way, counted and named.
    fn lost_write(&mut self, key: &str) {
        self.window(&format!(
            "{key}, acknowledged, lost to the server's power loss under --sync {:?}",
            self.faults.durable
        ));
        self.in_window(key);
    }

    /// An app write the sync queued under `key`: its text, and the rows it
    /// reaches with what it does to each, by the key.
    fn queued(&mut self, key: String, label: String, does: Vec<(i64, Land)>) {
        for (n, _) in &does {
            self.last_key.insert(*n, key.clone());
        }
        self.wrote.insert(key.clone(), does);
        self.labels.insert(key, label);
    }

    /// The server answered the app's write under `key` 200 at change
    /// `seq`: its first run, where none is kept, is a landing on each row
    /// it reaches, in the order the server ran it.
    fn answered(&mut self, key: &str, seq: u64) {
        if self.landed.contains_key(key) {
            return;
        }
        self.landed.insert(key.to_string(), seq);
        for (n, l) in self.wrote.get(key).into_iter().flatten() {
            self.ran
                .entry(*n)
                .or_default()
                .push((seq, l.clone(), false));
        }
    }

    /// The rows the write queued under `key` reached, each now inside a
    /// documented window: its own write's, whatever else wrote its text.
    fn in_window(&mut self, key: &str) {
        for (n, _) in self.wrote.get(key).into_iter().flatten() {
            if let Some(e) = self.expect.get_mut(n) {
                e.window = true;
            }
        }
    }

    /// A token past its `exp` is told so by a code, and no other refusal
    /// is (crates/fennec-http/src/access/CLAUDE.md): each answer to what
    /// carried a token the issuer signed with the server's key is 401
    /// `token_expired` exactly where the server's clock, as the scheduler
    /// handed it, has passed the token's `exp`. A server judging by
    /// another clock -- the system's -- takes a token the run's time has
    /// passed, or refuses one it has not.
    fn judged(&mut self, headers: &[(String, String)], status: u16, body: &str, what: &str) {
        let Some(&exp) = bearer(headers).and_then(|t| self.minted.get(t)) else {
            return;
        };
        let now = self.clocks[Node::Server as usize]
            .wall(self.q.now)
            .div_euclid(1000);
        let told = status == 401 && body.contains(EXPIRED_CODE);
        if status == 401 {
            self.refused_tokens += 1;
        }
        if (now >= exp) != told {
            self.violation(
                "token",
                format!(
                    "{what} carrying a token whose exp is {exp}, at {now} by the server's clock: \
                     answered {status} {body}"
                ),
            );
        }
    }

    /// The issuer's answer to ask `ask`: none where it fails or is out of
    /// the app's reach (`token_failed`), else a token minted by the
    /// server's clock for the seed's life -- now and then one the server
    /// refuses, signed with another key, or minted expired.
    fn issued(&mut self, inc: u64, ask: u64) {
        self.asking = None;
        let k = |c: u64| Key::new(Choice::Token, inc, ask, c);
        let failed = self.net.partitioned || self.draws.fault(k(1), self.faults.issuer_fails);
        let signal = match failed {
            true => {
                if let Some(s) = &mut self.skeleton {
                    s.push(
                        r#"{"do": "token_failed", "error": "the issuer is out of reach"}"#.into(),
                    );
                }
                r#"{"token_failed":"the issuer is out of reach"}"#.to_string()
            }
            false => {
                let now = self.clocks[Node::Server as usize]
                    .wall(self.q.now)
                    .div_euclid(1000);
                let life = self.faults.token_life as i64;
                let bad = self.draws.fault(k(2), self.faults.bad_tokens);
                let t = match (bad, self.draws.value(k(3)) % 2) {
                    (false, _) => {
                        let t = mint(&self.issuer, now + life);
                        self.minted.insert(t.clone(), now + life);
                        t
                    }
                    (true, 0) => mint(&self.forger, now + life),
                    (true, _) => {
                        let t = mint(&self.issuer, now - 1);
                        self.minted.insert(t.clone(), now - 1);
                        t
                    }
                };
                self.tokens += 1;
                if let Some(s) = &mut self.skeleton {
                    s.push(format!(r#"{{"do": "token", "token": "{t}"}}"#));
                }
                self.token = Some(t.clone());
                format!(r#"{{"token":"{t}"}}"#)
            }
        };
        self.clocks[Node::App as usize].hand(self.q.now);
        if let Err(e) = self.sync.signal(&mut self.client, &signal) {
            self.violation("action", format!("the sync took no token: {e}"));
        }
    }

    pub(crate) fn crash(&mut self, power: Option<(usize, Cut)>) {
        self.crashes += 1;
        // Every connection of the process goes with it; what it sent is on
        // its way still.
        for s in &mut self.server.streams {
            if s.inc == self.inc {
                s.close();
            }
        }
        self.inc += 1;
        self.out_post = None;
        self.cancelled.clear();
        self.asking = None;
        self.asks = 0;
        // The old process goes first.
        self.client = Database::new();
        let (db, said) = self.disk.reopen(power);
        self.say(
            Node::App,
            &format!("reopened, power={:?}: {said}", power.map(|p| p.1)),
        );
        self.client = db;
        // A power loss's file may hold other rows at a change met before.
        self.shape = None;
        // The app's provider hands the sync the token it was handed last.
        self.sync = Sync::start(
            &mut self.client,
            &config(self.seed, self.inc, self.token.as_deref()),
        )
        .expect("the sync starts on the file a crash left");
        // S-step-4: an open deletes a seed's parts.
        if !rows_of(&self.client, "get _sync_seed").is_empty() {
            self.violation("half seeded", "a seed's parts survive an open".into());
        }
        if let Some(s) = &mut self.skeleton {
            s.push(match &self.token {
                Some(t) => format!(r#"{{"do": "restart", "token": "{t}"}}"#),
                None => r#"{"do": "restart", "token": null}"#.into(),
            });
        }
        if self.net.partitioned {
            self.signal(false);
        }
    }

    fn app_write(&mut self, entry: u64, d: [u64; 3]) {
        use crate::model::{self, draw};
        if self.client.failure().is_some() {
            return;
        }
        let live: Vec<i64> = self
            .expect
            .iter()
            .filter(|(_, e)| e.present || e.doubt)
            .map(|(n, _)| *n)
            .collect();
        // The model's draw (`model.rs`): its generator, seeded by the
        // entry's draws, its documents' text, and its filters' shapes over
        // the rows the app holds, read as the model reads a filter -- what
        // the rows a write reaches are expected from.
        let r = &mut draw::Rng::seeded(d[0] ^ d[1].rotate_left(21) ^ d[2].rotate_left(42));
        let roll = r.below(100);
        let title = format!("u{}", r.below(1_000_000));
        // (text, the rows it may touch, the title it leaves, a delete, its
        // builder's form)
        let (sql, ns, del, form) = if live.is_empty() || roll < 50 {
            // One document, or two or three a quarter of the time, as the
            // model's `put` draws them: `insert` a fifth of the time.
            let docs = if r.one_in(4) { 2 + r.upto(2) } else { 1 };
            let insert = r.one_in(5);
            let mut ns = Vec::new();
            let (mut texts, mut forms) = (Vec::new(), Vec::new());
            for _ in 0..docs {
                let n = self.next_n;
                self.next_n += 1;
                let t = format!("w{n}");
                texts.push(model::doc(vec![
                    ("title", Value::Text(t.clone())),
                    ("status", Value::Text("open".into())),
                    ("priority", Value::Int(n)),
                ]));
                forms.push(format!(
                    r#"{{"priority": {n}, "status": "open", "title": "{t}"}}"#
                ));
                ns.push((n, t));
            }
            let body = match texts.as_slice() {
                [one] => one.clone(),
                many => format!("[{}]", many.join(", ")),
            };
            let (verb, form) = match insert {
                true => ("insert", "insert_new"),
                false => ("put", "insert"),
            };
            (
                format!("{verb} tasks {body}"),
                ns,
                false,
                format!(r#"{{"{form}": "tasks", "docs": [{}]}}"#, forms.join(", ")),
            )
        } else if roll < 95 {
            // Over the app's own rows: a filter of the model's shapes --
            // `!=`, `not`, `or`, `is not null` reaching many at once, so a
            // queued write holds several rows a reseed reaches together
            // (H1) -- behind `priority >= FIRST_N`, which the rows of the
            // fixtures and of the other client are not.
            let f = draw::F::And(
                Box::new(draw::F::Cmp(
                    "priority".into(),
                    draw::Op::Ge,
                    Value::Int(FIRST_N),
                )),
                Box::new(model::filter_over(r, "priority", &live, 0)),
            );
            let del = roll >= 85;
            let ns: Vec<(i64, String)> = live
                .iter()
                .filter(|n| model::reaches(&f, "priority", **n))
                .map(|n| (*n, title.clone()))
                .collect();
            // By bits of the draw apart from the generator's own, so a seed
            // drawing none runs as before.
            let filter = match (d[1] >> 32) % 1000 < self.faults.others {
                true => {
                    let k = 1 + d[2] % self.next_other as u64;
                    format!(r#"({}) or key = "o{k}""#, f.text())
                }
                false => f.text(),
            };
            let sql = match del {
                true => format!("del tasks where {filter}"),
                false => format!(r#"set tasks {{title: "{title}"}} where {filter}"#),
            };
            let form = format!(
                r#"{{"text": {}}}"#,
                json::to_string(&Value::Text(sql.clone()))
            );
            (sql, ns, del, form)
        } else {
            let n = live[r.upto(live.len())];
            (
                format!("del tasks where priority = {n}"),
                vec![(n, String::new())],
                true,
                format!(r#"{{"delete": "tasks", "where": {{"priority": {n}}}}}"#),
            )
        };
        if self.draws.fault(
            Key::new(Choice::FsyncFails, entry, 0, 0),
            self.faults.fsync_fails,
        ) {
            self.disk.file().fail_next_sync = true;
        }
        let p = fennec_abi::prepare(&sql, "", &[]).expect("the app's write prepares");
        if !self.sync.claims(&p.stmts).unwrap_or(false) {
            return self.violation(
                "action",
                format!("the sync does not claim the app's write: {sql}"),
            );
        }
        if let Some(s) = &mut self.skeleton {
            s.push(format!(r#"{{"do": "write", "write": {form}}}"#));
        }
        let wrote = self.sync.write(&mut self.client, &p, &sql);
        // The native library's handle syncs each write before it answers.
        let synced = wrote.is_ok() && self.client.sync().is_ok();
        self.say(
            Node::App,
            &format!("app {sql}: {} synced={synced}", wrote.is_ok()),
        );
        self.app_writes += 1;
        if wrote.is_ok() {
            let queued = rows_of(
                &self.client,
                "get _sync_queue order id desc limit 1 select key, label",
            );
            if let Some(r) = queued.first() {
                let put = sql.starts_with("put ") || sql.starts_with("insert ");
                let does = ns
                    .iter()
                    .map(|(n, title)| {
                        let l = match (put, del) {
                            (true, _) => Land::Put(title.clone()),
                            (false, true) => Land::Del,
                            (false, false) => Land::Set(title.clone()),
                        };
                        (*n, l)
                    })
                    .collect();
                self.queued(text(r.values.first()), text(r.values.get(1)), does);
            }
        }
        for (n, title) in ns {
            let e = self.expect.entry(n).or_insert(Expect {
                present: false,
                title: String::new(),
                doubt: false,
                window: false,
            });
            match (wrote.is_ok(), synced) {
                (true, true) => {
                    e.present = !del;
                    e.title = title;
                    // A delete acknowledged after a write in doubt is the
                    // row's end whether or not that write landed; a set
                    // after a doubtful put is not, the row's being in doubt.
                    e.doubt &= !del;
                }
                (true, false) => e.doubt = true,
                (false, _) => {}
            }
        }
        if wrote.is_ok() && !synced {
            self.doubts += 1;
            // The app meets errors from here on and opens the file again.
            let t = 1 + self
                .draws
                .below(Key::new(Choice::PowerCut, entry, 3, 0), 1000);
            self.q.after(t, Ev::Crash { entry });
        }
    }

    fn other_write(&mut self, d: [u64; 3]) {
        // A share of its writes is over the app's rows, by bits of the draw
        // apart from those below, so a seed drawing none runs as before.
        if (d[0] >> 32) % 1000 < self.faults.shared && !self.expect.is_empty() {
            return self.other_over_the_apps(d);
        }
        let k = self.next_other;
        let q = match d[0] % 4 {
            0 | 1 => {
                self.next_other += 1;
                format!(r#"put tasks {{key: "o{k}", title: "other{k}", status: "open"}}"#)
            }
            2 => {
                let k = 1 + d[1] % k as u64;
                let s = if d[2].is_multiple_of(2) {
                    "open"
                } else {
                    "closed"
                };
                format!(r#"set tasks {{status: "{s}"}} where key = "o{k}""#)
            }
            _ => {
                let k = 1 + d[1] % k as u64;
                format!(r#"del tasks where key = "o{k}""#)
            }
        };
        let (st, _, body) = self.server.query(&q);
        self.say(Node::Server, &format!("other {q}: {st} {body}"));
        self.pump_soon();
    }

    /// The other client writes one of the app's rows, by its number, one
    /// the app holds where it holds any (its put may not have landed yet,
    /// or the other client may have deleted it), else any it made: its
    /// title, its status in or out of the shape, or its delete, while the
    /// app's own writes over it may wait in its queue. What wrote a row is
    /// a landing on it, in the order the server ran it; a write that
    /// reached no row wrote nothing to fold.
    fn other_over_the_apps(&mut self, d: [u64; 3]) {
        let live: Vec<i64> = self
            .expect
            .iter()
            .filter(|(_, e)| e.present || e.doubt)
            .map(|(n, _)| *n)
            .collect();
        let ns = match live.is_empty() {
            true => self.expect.keys().copied().collect(),
            false => live,
        };
        let n = ns[(d[1] % ns.len() as u64) as usize];
        // The race itself: app writes over the row queued and not run.
        let waiting: Vec<String> = self
            .wrote
            .iter()
            .filter(|(k, does)| !self.landed.contains_key(*k) && does.iter().any(|(m, _)| *m == n))
            .map(|(k, _)| k.clone())
            .collect();
        let (q, land) = match d[0] % 4 {
            0 | 1 => {
                let t = format!("x{}", self.events);
                (
                    format!(r#"set tasks {{title: "{t}"}} where priority = {n}"#),
                    Some(Land::Set(t)),
                )
            }
            2 => {
                let s = if d[2].is_multiple_of(2) {
                    "open"
                } else {
                    "closed"
                };
                (
                    format!(r#"set tasks {{status: "{s}"}} where priority = {n}"#),
                    None,
                )
            }
            _ => (format!("del tasks where priority = {n}"), Some(Land::Del)),
        };
        let before = self.server.read().change_seq();
        let (st, _, body) = self.server.query(&q);
        let after = self.server.read().change_seq();
        // A write that reached no row -- the app's put not landed yet, or
        // the row deleted -- changed nothing, and leaves the row to the
        // exact rule of a row the app alone writes.
        if after > before {
            self.shared.insert(n);
            if !waiting.is_empty() {
                self.races.push((after, waiting));
            }
            if let Some(l) = land {
                self.ran.entry(n).or_default().push((after, l, true));
            }
        }
        self.say(Node::Server, &format!("other {q}: {st} {body}"));
        self.pump_soon();
    }

    /// The races that ran: the other client's change to a row an app
    /// write waited over, that write run after it.
    fn races_run(&self) -> usize {
        self.races
            .iter()
            .filter(|(c, keys)| {
                keys.iter()
                    .any(|k| self.landed.get(k).is_some_and(|l| l > c))
            })
            .count()
    }

    /// Whether a seed of the app's shape landed in the replica it has.
    fn seeded(&self) -> bool {
        let status = json::parse_json(&self.sync.status());
        let shape = match status.as_ref().map(|st| member(st, "shapes")) {
            Ok(Some(Value::List(shapes))) => shapes.first(),
            _ => None,
        };
        shape.and_then(|s| member(s, "seeded")) == Some(&Value::Bool(true))
    }

    pub(crate) fn pending(&self) -> i64 {
        match json::parse_json(&self.sync.status()) {
            Ok(st) => match member(&st, "pending") {
                Some(Value::Int(n)) => *n,
                _ => -1,
            },
            Err(_) => -1,
        }
    }

    /// The liveness phase: faults stop, the network heals, a crashed app
    /// opens again and is told it is online; the run then goes on, bounded
    /// by progress -- each ten minutes fewer writes pending than before, or
    /// none -- up to 48 hours, until it settles: nothing pending, every
    /// stream caught up, nothing but pumps left to happen.
    pub fn quiesce(&mut self) {
        self.quiescing = true;
        self.faults = self.faults.calm();
        let fired = self.draws.fired.len();
        self.q.retain(|e| !matches!(e, Ev::Top(_) | Ev::Heal));
        self.net.heal();
        self.clocks[Node::App as usize].hand(self.q.now);
        if self.client.failure().is_some() {
            self.crash(None);
        }
        self.signal(true);
        self.act();
        self.q.after(0, Ev::Live);
        let until = self.q.now + LIVENESS;
        let (mut mark, mut was) = (self.q.now + PROGRESS, self.pending());
        while let Some(at) = self.q.peek() {
            if at > until {
                break;
            }
            if at > mark {
                let now = self.pending();
                if now > 0 && now >= was {
                    self.stuck = true;
                    break;
                }
                (mark, was) = (mark + PROGRESS, now);
            }
            self.step();
            if self.settled() {
                break;
            }
        }
        self.settled_at = self.q.now;
        // Liveness is judged where no fault fires: one that did is the
        // harness's bug, and fails the run before its end checks.
        if let Some(k) = self.draws.fired.get(fired) {
            let n = self.draws.fired.len() - fired;
            self.violation(
                "fault after the faults stopped",
                format!(
                    "{n} faults fired in the liveness phase, the first {}",
                    k.text()
                ),
            );
        }
    }

    pub(crate) fn settled(&self) -> bool {
        let head = self.server.read().change_seq();
        let open: Vec<&Stream> = self
            .server
            .streams
            .iter()
            .filter(|s| s.open && s.inc == self.inc)
            .collect();
        !open.is_empty()
            && open.iter().all(|s| s.cursor == head)
            && !self.q.any(Ev::awaited)
            && self.pending() == 0
    }
}

/// The sync's configuration: its seed drawn for the incarnation, as a
/// binding draws one from its secure source, and the token it starts with.
fn config(seed: u64, inc: u64, token: Option<&str>) -> String {
    let r = &mut Rng::seeded(seed, 1000 + inc);
    let token = token.map_or(String::new(), |t| format!(r#""token":"{t}","#));
    format!(
        r#"{{"url":"{URL}",{token}"seed":"{:016x}{:016x}","shapes":{SHAPES}}}"#,
        r.draw(),
        r.draw()
    )
}

/// A body as JSON where it is, else as a JSON string.
fn json_or_text(body: &str) -> String {
    match json::parse_json(body) {
        Ok(_) => body.to_string(),
        Err(_) => json::to_string(&Value::Text(body.to_string())),
    }
}

/// One run of the sync subject.
pub fn run(ask: &Ask) -> Outcome {
    oracle::start(ask.trace);
    let mut plan = match &ask.plan {
        Some(p) => p.clone(),
        None => draw_plan(ask.seed, ask.steps),
    };
    let mut w = World::new(ask, &plan);
    // The fault phase: a seed's own plan for its count of events, then the
    // events due at that instant; a plan replayed up to the time it names.
    let until = match plan.until {
        Some(u) => u,
        None => {
            while w.events < ask.steps && w.step() {}
            w.q.now
        }
    };
    while w.q.peek().is_some_and(|t| t <= until) {
        w.step();
    }
    plan.until = Some(until);
    plan.entries.retain(|e| e.at <= until);
    let faults = format!("{:?}", w.faults);
    w.quiesce();
    let verdict = w.check_end().err();
    w.say(Node::App, &format!("verdict {verdict:?}"));
    // Every disk's bytes, so an order that reaches a file and no event --
    // a std set's iteration -- differs between two runs (section 3).
    let disks = [("app", &w.disk), ("server", &w.server.disk)].map(|(name, d)| {
        let file = d.file();
        let bytes = &file.bytes;
        oracle::hash_bytes(bytes);
        let mut h = crate::Hash::default();
        h.bytes(bytes);
        (name, h.0)
    });
    Outcome {
        hash: oracle::hash(),
        verdict,
        events: w.events,
        stats: format!(
            "crashes={} writes={} shared={} raced={} parted={} doubts={} documented={} tokens={} 401={} rated={} cuts={} lost={} settled_at={}",
            w.crashes,
            w.app_writes,
            w.shared.len(),
            w.races_run(),
            // The shared rows the other client's writes moved off where
            // the app's alone would leave them: where S-end-3's two rules
            // part.
            w.shared
                .iter()
                .filter(|n| {
                    let ran = w.ran.get(n).map(Vec::as_slice).unwrap_or_default();
                    Land::fold(ran.iter().map(|r| &r.1))
                        != Land::fold(ran.iter().filter(|r| !r.2).map(|r| &r.1))
                })
                .count(),
            w.doubts,
            w.documented,
            w.tokens,
            w.refused_tokens,
            w.rated,
            w.server_cuts,
            w.lost_changes,
            w.settled_at
        ),
        faults,
        plan,
        fired: std::mem::take(&mut w.draws.fired),
        slowest: format!("{}:{:.1}ms", w.slowest.1, w.slowest.0),
        disks: disks.to_vec(),
        skeleton: w.skeleton.take().map(|steps| {
            format!(
                "{{\"name\": \"fennec-sim's sync subject, seed {}: TODO what it holds\", \"covers\": \"TODO\", \"steps\": [\n  {}\n]}}",
                ask.seed,
                steps.join(",\n  ")
            )
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A write resent past its key's lifetime, or acknowledged and lost to
    /// the server's power loss, puts the rows its own write reached in the
    /// window: not those of a later write of the same text, which the
    /// model's filters draw again over other rows.
    #[test]
    fn a_window_falls_on_the_rows_of_its_own_write() {
        let del = "del tasks where (priority >= 100 and priority is not null)";
        for resend in [false, true] {
            oracle::start(false);
            let mut w = World::new(&Ask::default(), &Plan::default());
            for n in [100, 101, 102] {
                w.expect.insert(
                    n,
                    Expect {
                        present: false,
                        title: String::new(),
                        doubt: false,
                        window: false,
                    },
                );
            }
            w.queued(
                "k1".into(),
                del.into(),
                vec![(100, Land::Del), (101, Land::Del)],
            );
            w.queued("k2".into(), del.into(), vec![(102, Land::Del)]);
            match resend {
                true => {
                    // Its first run long before the server's clock.
                    w.keys.insert("k1".into(), i64::MIN / 2);
                    w.resent("k1");
                    assert_eq!(w.windowed, [del]);
                }
                false => w.lost_write("k1"),
            }
            let marked: Vec<i64> = w
                .expect
                .iter()
                .filter(|(_, e)| e.window)
                .map(|(n, _)| *n)
                .collect();
            assert_eq!(marked, [100, 101], "resent: {resend}");
            assert_eq!(w.documented, 1);
        }
    }

    /// A row two clients write ends at the last write the server ran, its
    /// writes folded in that order: a set writes only a row that is there,
    /// a replay of an answer is no run, and a power loss forgets what ran
    /// past the change it kept, the app's write sent again running anew.
    #[test]
    fn a_shared_row_ends_at_the_last_write_the_server_ran() {
        use Land::{Del, Put, Set};
        let t = |s: &str| s.to_string();
        assert_eq!(Land::fold(&[Put(t("w100")), Set(t("x1"))]), Some(t("x1")));
        assert_eq!(Land::fold(&[Set(t("x1")), Put(t("w100"))]), Some(t("w100")));
        assert_eq!(Land::fold(&[Put(t("w100")), Del, Set(t("u1"))]), None);
        assert_eq!(Land::fold(&[Put(t("w100")), Set(t("x1")), Del]), None);

        oracle::start(false);
        let mut w = World::new(&Ask::default(), &Plan::default());
        let ends = |w: &World| Land::fold(w.ran[&100].iter().map(|(_, l, _)| l));
        w.queued(t("k1"), t("put"), vec![(100, Put(t("w100")))]);
        w.queued(t("k2"), t("set"), vec![(100, Set(t("u7")))]);
        assert_eq!(w.last_key[&100], "k2");
        w.answered("k1", 4);
        // The other client's set, then the app's, answered last.
        w.ran.entry(100).or_default().push((5, Set(t("x9")), true));
        w.answered("k2", 6);
        w.answered("k2", 6);
        assert_eq!(ends(&w), Some(t("u7")));
        assert_eq!(w.ran[&100].len(), 3, "a replay is no run");
        // A power loss keeps change 5: the app's set is gone, and runs
        // again after the other client deletes the row, reaching none.
        w.lost_tail(5, 6);
        assert_eq!(w.landed.keys().collect::<Vec<_>>(), ["k1"]);
        assert_eq!(ends(&w), Some(t("x9")));
        w.ran.entry(100).or_default().push((6, Del, true));
        w.answered("k2", 7);
        assert_eq!(ends(&w), None);
    }

    /// The other client's write over one of the app's rows is a race only
    /// where it changed the row while an app write over it waited, and
    /// that write ran after it; one that reached no row -- the app's put
    /// still queued -- leaves the row to the exact rule (the run's line
    /// counted every reach for a row with a write queued, 40 times the
    /// races, and made the row shared).
    #[test]
    fn a_race_is_a_change_a_waiting_app_write_runs_after() {
        use Land::{Put, Set};
        let t = |s: &str| s.to_string();
        oracle::start(false);
        let mut w = World::new(&Ask::default(), &Plan::default());
        for n in [100, 101] {
            let e = Expect {
                present: true,
                title: format!("w{n}"),
                doubt: false,
                window: false,
            };
            w.expect.insert(n, e);
        }
        // 100's put ran; 101's waits, and so does a set over 100.
        w.queued(t("k1"), t("put"), vec![(100, Put(t("w100")))]);
        let (st, _, body) = w
            .server
            .query(r#"put tasks {key: "w100", title: "w100", status: "open", priority: 100}"#);
        assert_eq!(st, 200, "{body}");
        let seq = w.server.read().change_seq();
        w.answered("k1", seq);
        w.queued(t("k2"), t("put"), vec![(101, Put(t("w101")))]);
        w.queued(t("k3"), t("set"), vec![(100, Set(t("u7")))]);
        // A set over 101 reaches no row: neither shared nor a race.
        w.other_over_the_apps([0, 1, 0]);
        assert!(!w.shared.contains(&101), "{:?}", w.shared);
        assert!(w.races.is_empty(), "{:?}", w.races);
        // A set over 100 changes it while k3 waits: a race once k3 runs.
        w.other_over_the_apps([0, 0, 0]);
        assert!(w.shared.contains(&100));
        assert_eq!(w.races.len(), 1, "{:?}", w.races);
        assert_eq!(w.races_run(), 0, "k3 has not run");
        let after = w.races[0].0;
        w.answered("k3", after + 1);
        assert_eq!(w.races_run(), 1);
    }

    /// A settled replica's file holds no write the server answered: its next
    /// start would send it again, which no count of what is pending says.
    #[test]
    fn an_answered_write_left_in_the_file_fails_the_end() {
        oracle::start(false);
        let mut w = World::new(&Ask::default(), &Plan::default());
        w.quiesce();
        w.check_end().expect("a run of nothing settles");
        let left = r#"put _sync_queue {id: 1, key: "k", label: "set tasks {title: 'x'}"}"#;
        let left = fennec_ql::parse_one(left).expect("it parses");
        w.client.execute(&left).expect("it is written");
        let why = w.check_end().expect_err("the write is left");
        assert!(why.message.contains("set tasks"), "{why:?}");
    }
}
