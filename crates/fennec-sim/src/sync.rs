//! The sync subject: an app's replica syncing (`fennec_abi::sync::Sync`,
//! unchanged) with a server that is the real request path
//! (`fennec_http::handle`) over a real `Database` on a simulated disk. The
//! change stream is the one part that is a model: the engine's own change
//! computation (`Database::changes_since`), framed as `sse.rs` frames it,
//! seeds in parts included, until wave 3 runs `sse.rs`'s own step.
//!
//! The app writes its rows -- one at a time, and over ranges, so a queued
//! write holds several rows a reseed reaches -- while another client writes
//! its own; the plan crashes the app, loses its power, partitions and clogs
//! the network, steps the clocks, drops the streams, and compacts, alters
//! and restarts the server. The oracle's checks are in `oracle.rs`.

use crate::clock::Clock;
use crate::disk::{Cut, Disk};
use crate::net::{Link, Net, LINKS};
use crate::oracle::{self, Failure, Outcome};
use crate::plan::{Entry, Node, Plan, Top};
use crate::{Ask, Choice, Draws, Key, Queue, Rng};
use fennec_abi::sync::{shape::member, Sync};
use fennec_core::json;
use fennec_core::prelude::*;
use fennec_http::http::{Method, Request};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, RwLock};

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
/// S-step-3's interval, in events.
const FILE_CHECK: u64 = 25;
/// A plan is drawn this far ahead of each event its fault phase runs: past
/// what any seed reaches, so the count of events ends the phase.
const PLAN_MS_AN_EVENT: u64 = 200;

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
    /// A seed is sent in this many parts at most (1: whole).
    pub parts: u64,
    /// A write refused 503 or 429 with a wait, in 1 000.
    pub quota: u64,
    pub flaps: bool,
    pub schema: bool,
    pub restarts: bool,
    pub swizzle: bool,
    pub clocks: bool,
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
            parts: r.pick(&[1, 1, 2, 4]),
            quota: r.pick(&[0, 0, 20, 100]),
            flaps: r.per_mille(300),
            schema: r.per_mille(300),
            restarts: r.per_mille(300),
            swizzle: r.per_mille(300),
            clocks: r.per_mille(300),
        }
    }

    /// The liveness phase's: no fault. A message's loss, duplicate, long
    /// delay, cut and quota refusal are keyed draws made as it goes, so
    /// dropping the plan's entries alone left them firing until the run
    /// settled, and liveness was judged under them. A seed's parts and the
    /// clocks' offsets and drift are the deployment's, not faults, and
    /// stay. Every field is named, so a fault a change adds is decided
    /// here.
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
            parts: self.parts,
            quota: 0,
            flaps: false,
            schema: false,
            restarts: false,
            swizzle: false,
            clocks: self.clocks,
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
    Open {
        inc: u64,
        id: u64,
        url: String,
    },
    Opened {
        inc: u64,
        id: u64,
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
    /// The server sends each open stream what changed.
    Pump,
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
            Ev::Arrive { .. } | Ev::Open { .. } | Ev::Pump | Ev::Live => Node::Server,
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
            Ev::Opened { id, .. } => format!("opened {id}"),
            Ev::Bytes { id, bytes, .. } => format!("bytes {id} {}", String::from_utf8_lossy(bytes)),
            Ev::Closed { id, why, .. } => format!("closed {id} {why}"),
            Ev::Timer { id, .. } => format!("timer {id}"),
            Ev::Pump => "pump".into(),
            Ev::Top(i) => format!("entry {} {}", plan[*i].id, plan[*i].top.text()),
            Ev::Heal => "heal".into(),
            Ev::Crash { entry } => format!("crash after entry {entry}'s failed fsync"),
            Ev::Live => "live".into(),
        }
    }
}

pub(crate) struct Stream {
    pub inc: u64,
    pub id: u64,
    pub cursor: u64,
    pub open: bool,
    /// When its last byte was scheduled: a stream's bytes keep their order.
    last_at: u64,
    /// Its sends so far: what a send's keyed draws are numbered by.
    sends: u64,
}

pub(crate) struct Server {
    pub db: Arc<RwLock<Database>>,
    pub disk: Disk,
    cfg: fennec_http::Config,
    filter: Expr,
    pub streams: Vec<Stream>,
    parts: u64,
}

fn filter(text: &str) -> Expr {
    match fennec_ql::parse_one(&format!("get t where {text}")) {
        Ok(Statement::Select(s)) => s.filter.expect("a filter"),
        _ => unreachable!("`{text}` is a filter"),
    }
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

impl Server {
    fn new(parts: u64) -> Server {
        let disk = Disk::new();
        let s = Server {
            db: Arc::new(RwLock::new(Database::with_sink(Box::new(disk.clone())))),
            disk,
            cfg: fennec_http::Config::default(),
            filter: filter(r#"status = "open""#),
            streams: Vec::new(),
            parts,
        };
        for q in SETUP {
            let (st, _, body) = s.query(q);
            assert_eq!(st, 200, "{q}: {body}");
        }
        s
    }

    pub fn ttl_ms(&self) -> i64 {
        self.cfg.idempotency_ttl.as_millis() as i64
    }

    pub fn read(&self) -> std::sync::RwLockReadGuard<'_, Database> {
        self.db.read().unwrap_or_else(|e| e.into_inner())
    }

    fn request(
        &self,
        method: &str,
        path_q: &str,
        headers: &[(String, String)],
        body: &str,
    ) -> (u16, u64, String) {
        let (path, q) = path_q.split_once('?').unwrap_or((path_q, ""));
        // A server that asks for no token answers only under its machine's
        // name (crates/fennec-http/CLAUDE.md).
        let mut hs: Vec<(String, String)> = vec![("host".into(), "127.0.0.1:8080".into())];
        hs.extend(
            headers
                .iter()
                .map(|(k, v)| (k.to_ascii_lowercase(), v.clone())),
        );
        let req = Request {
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
        };
        let resp = fennec_http::handle(&self.db, &self.cfg, &req);
        (
            resp.status,
            resp.seq.unwrap_or(0),
            String::from_utf8_lossy(&resp.body).into_owned(),
        )
    }

    fn query(&self, q: &str) -> (u16, u64, String) {
        let mut body = String::from("{\"query\":");
        json::escape_into(&mut body, q);
        body.push('}');
        self.request(
            "POST",
            "/query",
            &[("content-type".into(), "application/json".into())],
            &body,
        )
    }

    /// The shape's seed, in parts as sse.rs sends one past `SEED_PART`:
    /// the first with no `part`, each but the last saying `more`.
    fn seed(&self) -> (u64, Vec<u8>, bool) {
        let g = self.read();
        let stmt = Statement::Select(Select {
            collection: "tasks".into(),
            filter: Some(self.filter.clone()),
            ..Default::default()
        });
        let Ok(Response::Rows(rs)) = g.query(&stmt, &[]) else {
            unreachable!("the shape reads")
        };
        let seq = g.change_seq();
        let n = (self.parts as usize).min(rs.rows.len()).max(1);
        let per = rs.rows.len().div_ceil(n).max(1);
        let chunks: Vec<Vec<Row>> = match rs.rows.is_empty() {
            true => vec![vec![]],
            false => rs.rows.chunks(per).map(|c| c.to_vec()).collect(),
        };
        let mut out = Vec::new();
        for (k, c) in chunks.iter().enumerate() {
            let mut part = rs.clone();
            part.rows = c.clone();
            let mut rows = String::new();
            json::rows_array_into(&mut rows, &part);
            let num = if k == 0 {
                String::new()
            } else {
                format!(",\"part\":{k}")
            };
            let more = if k + 1 < chunks.len() {
                ",\"more\":true"
            } else {
                ""
            };
            out.extend_from_slice(
                format!("event: seed\ndata: {{\"seq\":{seq}{num},\"rows\":{rows}{more}}}\n\n")
                    .as_bytes(),
            );
        }
        (seq, out, chunks.len() > 1)
    }

    /// What stream `i` is sent now, its cursor moved past it; whether it
    /// is a seed in parts.
    fn changes(&mut self, i: usize) -> (Vec<u8>, bool) {
        let cursor = self.streams[i].cursor;
        let got = self
            .read()
            .changes_since("tasks", cursor, Some(&self.filter), None, &[])
            .expect("the shape's changes read");
        match got {
            Changes::Reseed => {
                let (seq, bytes, parts) = self.seed();
                self.streams[i].cursor = seq;
                (bytes, parts)
            }
            Changes::Batch(b) => {
                self.streams[i].cursor = b.seq;
                if b.puts.rows.is_empty() && b.dels.is_empty() && !b.schema_changed {
                    return (Vec::new(), false);
                }
                let mut puts = String::new();
                json::rows_array_into(&mut puts, &b.puts);
                let dels: Vec<String> = b.dels.iter().map(|d| d.to_string()).collect();
                let event = format!(
                    "event: change\ndata: {{\"seq\":{},\"puts\":{puts},\"dels\":[{}],\"schema\":{}}}\n\n",
                    b.seq,
                    dels.join(","),
                    b.schema_changed
                );
                (event.into_bytes(), false)
            }
        }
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
    /// The rows each app write touched, by its text: a resend past its
    /// key's lifetime marks them.
    pub(crate) wrote: BTreeMap<String, Vec<i64>>,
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
        let server = Server::new(faults.parts);
        clocks[0].hand(0);
        let disk = Disk::new();
        let mut client = Database::with_sink(Box::new(disk.clone()));
        let sync = Sync::start(&mut client, &config(plan.seed, 0)).expect("the sync starts");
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
            skeleton: ask.skeleton.then(|| vec![r#"{"do": "start"}"#.to_string()]),
            frames: BTreeMap::new(),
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
        match what.as_str() {
            "request" => {
                let url = text(member(a, "url"));
                let method = text(member(a, "method"));
                let body = text(member(a, "body"));
                let headers: Vec<(String, String)> = match member(a, "headers") {
                    Some(Value::Object(m)) => m
                        .iter()
                        .map(|(k, v)| (k.to_ascii_lowercase(), text(Some(v))))
                        .collect(),
                    _ => vec![],
                };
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
                self.q.at(at, Ev::Open { inc, id, url });
            }
            "cancel" => {
                self.cancelled.insert(id);
                for s in &mut self.server.streams {
                    if s.inc == inc && s.id == id {
                        s.open = false;
                    }
                }
            }
            "wait" => {
                let ms = int(member(a, "ms"));
                // The backoff's ceiling, or the longest wait the server
                // named (5 s here), 30% jitter on top (`Sync::wait`).
                let most = fennec_abi::sync::BACKOFF_MAX_MS.max(5000) * 13 / 10 + 1;
                if ms > most {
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
            "token" => self.violation(
                "action",
                "asked for a token: no server here asks for one".into(),
            ),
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
    fn window(&mut self, what: &str) {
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
                copy,
                method,
                url,
                headers,
                body,
                answer,
            } => self.arrive(inc, id, sent, copy, &method, &url, &headers, &body, answer),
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
            Ev::Open { inc, id, url } => self.open(inc, id, &url),
            Ev::Opened { inc, id } if inc == cur => self.sync.opened(&mut self.client, id, 200, ""),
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
                        let (b, parts) = self.server.changes(i);
                        self.send(i, b, parts);
                    }
                }
                if matches!(ev, Ev::Live) && self.quiescing {
                    self.q.after(LIVE_PUMP, Ev::Live);
                }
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
        if self.check_file
            && self.events.is_multiple_of(FILE_CHECK)
            && self.client.failure().is_none()
        {
            self.same_as_its_file();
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
        copy: u64,
        method: &str,
        url: &str,
        headers: &[(String, String)],
        body: &str,
        answer: bool,
    ) {
        let path = url.strip_prefix(URL).unwrap_or(url).to_string();
        let refuse = method == "POST"
            && self
                .draws
                .fault(Key::new(Choice::Quota, inc, id, copy), self.faults.quota);
        let (status, seq, out) = match refuse {
            true => {
                // A tenant's quota: 503 where waiting makes room, 429 for a
                // rate, each with its wait.
                let v = self
                    .draws
                    .value(Key::new(Choice::Quota, inc, id, copy + 100));
                let (status, quota) = if v.is_multiple_of(2) {
                    (503, "rows")
                } else {
                    (429, "writes")
                };
                let ms = 1 + (v >> 8) % 5000;
                (status, 0, format!("{{\"error\":\"injected: the tenant's quota\",\"quota\":\"{quota}\",\"retry_after_ms\":{ms}}}"))
            }
            false => {
                if method == "POST" {
                    self.keyed(headers);
                }
                self.server.request(method, &path, headers, body)
            }
        };
        self.say(Node::Server, &format!("served {status} {seq} {out}"));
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

    /// The documented window of a key's lifetime: a write run by the
    /// server once, whose key it is resent under past
    /// `--idempotency-ttl` by the server's clock, may run again.
    fn keyed(&mut self, headers: &[(String, String)]) {
        let Some((_, key)) = headers.iter().find(|(k, _)| k == "idempotency-key") else {
            return;
        };
        let now = self.clocks[Node::Server as usize].wall(self.q.now);
        let first = *self.keys.entry(key.clone()).or_insert(now);
        if now - first >= self.server.ttl_ms() {
            self.window(&format!(
                "{key} resent {} ms after its first run",
                now - first
            ));
            // The body holds the write's text with its values apart; the
            // app wrote it under its key, as its label.
            if let Some(label) = self.labels.get(key).cloned() {
                for n in self.wrote.get(&label).cloned().unwrap_or_default() {
                    if let Some(e) = self.expect.get_mut(&n) {
                        e.window = true;
                    }
                }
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
    }

    fn open(&mut self, inc: u64, id: u64, url: &str) {
        let since = url
            .split_once('?')
            .map(|(_, q)| q)
            .unwrap_or("")
            .split('&')
            .find_map(|kv| kv.strip_prefix("since="))
            .and_then(|v| v.parse::<u64>().ok());
        let d = self.delay(STREAM | inc, id, 1);
        let at = self.net.deliver(Link::Stream, self.q.now + d);
        self.server.streams.push(Stream {
            inc,
            id,
            cursor: since.unwrap_or(0),
            open: true,
            last_at: at,
            sends: 0,
        });
        self.q.at(at, Ev::Opened { inc, id });
        let i = self.server.streams.len() - 1;
        let (bytes, parts) = match since {
            Some(_) => self.server.changes(i),
            None => {
                let (seq, b, parts) = self.server.seed();
                self.server.streams[i].cursor = seq;
                (b, parts)
            }
        };
        self.send(i, bytes, parts);
    }

    /// `bytes` down stream `i`, in pieces as a network cuts them, after
    /// whatever it was sent before; now and then cut off part way.
    fn send(&mut self, i: usize, bytes: Vec<u8>, seeding: bool) {
        if bytes.is_empty() {
            return;
        }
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
            self.server.streams[i].open = false;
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
    /// they were.
    fn bytes(&mut self, id: u64, bytes: &[u8], seeding: bool) {
        let before = seeding.then(|| self.rows("get tasks"));
        if self.skeleton.is_some() {
            self.frames_in(id, bytes);
        }
        self.sync.bytes(&mut self.client, id, bytes);
        if let Some(before) = before {
            if !rows_of(&self.client, "get _sync_seed").is_empty()
                && self.rows("get tasks") != before
            {
                self.violation(
                    "half seeded",
                    "the shape's rows changed while its seed's parts wait in _sync_seed".into(),
                );
            }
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
                s.open = false;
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
            Top::Restart => self.restart(),
            Top::Clog { link, ms } => self.net.clog(link, self.q.now + ms),
        }
    }

    /// The server stopped cleanly and started again from its file: what it
    /// held whole, its memory -- the change ring the streams resume from --
    /// gone.
    fn restart(&mut self) {
        let before = self.server.read().change_seq();
        let (db, said) = self.server.disk.reopen(None);
        self.say(
            Node::Server,
            &format!("restarted at {before}: {said}, now {}", db.change_seq()),
        );
        assert_eq!(
            before,
            db.change_seq(),
            "a restart keeps the change counter"
        );
        *self.server.db.write().unwrap_or_else(|e| e.into_inner()) = db;
        self.drop_streams();
    }

    pub(crate) fn crash(&mut self, power: Option<(usize, Cut)>) {
        self.crashes += 1;
        // Every connection of the process goes with it; what it sent is on
        // its way still.
        for s in &mut self.server.streams {
            if s.inc == self.inc {
                s.open = false;
            }
        }
        self.inc += 1;
        self.out_post = None;
        self.cancelled.clear();
        // The old process goes first.
        self.client = Database::new();
        let (db, said) = self.disk.reopen(power);
        self.say(
            Node::App,
            &format!("reopened, power={:?}: {said}", power.map(|p| p.1)),
        );
        self.client = db;
        self.sync = Sync::start(&mut self.client, &config(self.seed, self.inc))
            .expect("the sync starts on the file a crash left");
        // S-step-4: an open deletes a seed's parts.
        if !rows_of(&self.client, "get _sync_seed").is_empty() {
            self.violation("half seeded", "a seed's parts survive an open".into());
        }
        if let Some(s) = &mut self.skeleton {
            s.push(r#"{"do": "restart"}"#.into());
        }
        if self.net.partitioned {
            self.signal(false);
        }
    }

    fn app_write(&mut self, entry: u64, d: [u64; 3]) {
        if self.client.failure().is_some() {
            return;
        }
        let live: Vec<i64> = self
            .expect
            .iter()
            .filter(|(_, e)| e.present || e.doubt)
            .map(|(n, _)| *n)
            .collect();
        let roll = d[0] % 100;
        let pick = |k: u64| live[(k % live.len().max(1) as u64) as usize];
        let title = format!("u{}", d[2] % 1_000_000);
        // (text, the rows it may touch, the title it leaves, a delete, its
        // builder's form)
        let (sql, ns, del, form) = if live.is_empty() || roll < 50 {
            let n = self.next_n;
            self.next_n += 1;
            let t = format!("w{n}");
            (
                format!(r#"put tasks {{title: "{t}", status: "open", priority: {n}}}"#),
                vec![(n, t.clone())],
                false,
                format!(
                    r#"{{"insert": "tasks", "docs": [{{"priority": {n}, "status": "open", "title": "{t}"}}]}}"#
                ),
            )
        } else if roll < 95 {
            let lo = pick(d[1]);
            // A range of rows a fifth of the time: a queued write holding
            // several, which a reseed reaches together (H1).
            let hi = if roll.is_multiple_of(5) {
                lo + 1 + (d[1] >> 32) as i64 % 4
            } else {
                lo
            };
            let del = roll >= 85;
            let ns: Vec<(i64, String)> = live
                .iter()
                .filter(|n| (lo..=hi).contains(*n))
                .map(|n| (*n, title.clone()))
                .collect();
            let filter = if hi == lo {
                format!("priority = {lo}")
            } else {
                format!("priority >= {lo} and priority <= {hi}")
            };
            let form = match (del, hi == lo) {
                (true, true) => format!(r#"{{"delete": "tasks", "where": {{"priority": {lo}}}}}"#),
                (false, true) => format!(
                    r#"{{"update": "tasks", "set": {{"title": "{title}"}}, "where": {{"priority": {lo}}}}}"#
                ),
                _ => format!(r#"{{"fennecql": "{filter}"}}"#),
            };
            match del {
                true => (format!("del tasks where {filter}"), ns, true, form),
                false => (
                    format!(r#"set tasks {{title: "{title}"}} where {filter}"#),
                    ns,
                    false,
                    form,
                ),
            }
        } else {
            let n = pick(d[1]);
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
                self.labels
                    .insert(text(r.values.first()), text(r.values.get(1)));
            }
        }
        self.wrote.insert(sql, ns.iter().map(|(n, _)| *n).collect());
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
            && !self.q.any(|e| !matches!(e, Ev::Pump | Ev::Live))
            && self.pending() == 0
    }
}

/// The sync's configuration: its seed drawn for the incarnation, as a
/// binding draws one from its secure source.
fn config(seed: u64, inc: u64) -> String {
    let r = &mut Rng::seeded(seed, 1000 + inc);
    format!(
        r#"{{"url":"{URL}","seed":"{:016x}{:016x}","shapes":{SHAPES}}}"#,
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
            "crashes={} writes={} doubts={} documented={} settled_at={}",
            w.crashes, w.app_writes, w.doubts, w.documented, w.settled_at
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
