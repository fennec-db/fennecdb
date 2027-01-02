//! The sync core against a server in process answering as fennec-http
//! does -- `/collections`, `/query` and `/batch` under an
//! `Idempotency-Key`, the change stream's seeds and changes from the
//! engine's own ring -- and a network the test cuts, slows and loses
//! answers on. Nothing here does I/O: every action the core asks for is
//! performed by the test, as a binding performs it.
//!
//! What a replica does is `integrations/sync-scenarios.json`, which
//! `scenarios.rs` runs here and the browser's tests run against
//! `FennecSync`; what stays here needs the engine on the other side -- a
//! write made once though sent twice, a replica in a file reopened -- or is
//! the native API's alone.

use fennec_abi::sync::{Sync, TEMP_BASE};
use fennec_core::json;
use fennec_core::prelude::*;
use std::collections::HashMap;

const URL: &str = "http://server";

/// fennec-http as the sync meets it.
struct Server {
    db: Database,
    /// Each collection's shape, as the subscription's query string asks it.
    filters: HashMap<String, Option<Expr>>,
    /// `Idempotency-Key` -> the answer it was given.
    keys: HashMap<String, (u16, u64, String)>,
    /// The next write is refused so, whatever it is.
    refuse: Option<(u16, String)>,
    /// Writes executed: a write sent twice under one key counts once.
    runs: usize,
    /// The body of each write asked for, sent again or not.
    bodies: Vec<String>,
    streams: Vec<(u64, String, u64)>,
}

impl Server {
    fn new() -> Server {
        let mut db = Database::new();
        for s in [
            "create collection tasks (key text @unique, title text, status text @hash, priority int)",
            r#"put tasks [{key: "a", title: "one", status: "open", priority: 1},
                          {key: "b", title: "two", status: "open", priority: 5},
                          {key: "c", title: "three", status: "closed", priority: 3}]"#,
        ] {
            db.execute(&fennec_ql::parse_one(s).unwrap()).unwrap();
        }
        let mut filters = HashMap::new();
        filters.insert("tasks".to_string(), Some(filter(r#"status = "open""#)));
        Server {
            db,
            filters,
            keys: HashMap::new(),
            refuse: None,
            runs: 0,
            bodies: Vec::new(),
            streams: Vec::new(),
        }
    }

    fn rows(&self, sql: &str) -> Vec<Row> {
        match self
            .db
            .query(&fennec_ql::parse_one(sql).unwrap(), &[])
            .unwrap()
        {
            Response::Rows(rs) => rs.rows,
            _ => vec![],
        }
    }

    fn status(e: &Error) -> u16 {
        match e {
            Error::NotFound(_) => 404,
            Error::Exists(_) | Error::Duplicate(_) => 409,
            Error::ReadOnly(_) | Error::Denied(_) => 403,
            Error::Type(_) | Error::Query(_) => 400,
            _ => 500,
        }
    }

    fn error(e: &str) -> String {
        let mut s = String::from("{\"error\":");
        json::escape_into(&mut s, e);
        s.push('}');
        s
    }

    /// A line's parameters are counted as fennec-http counts a replica's, which
    /// may be handed what no line names (`fennec_http::idempotent::a_replicas`).
    fn statement(line: &str) -> Result<(Statement, Vec<Value>)> {
        let obj = json::parse_object_listing(line, "params")?;
        let get = |k: &str| obj.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
        let Some(Value::Text(q)) = get("query") else {
            return Err(Error::Query("`query` is required".into()));
        };
        let params = match get("params") {
            Some(Value::List(l)) => l,
            _ => vec![],
        };
        let (stmt, named) = fennec_ql::parse_one_naming(&q)?;
        named.found(params.len())?;
        Ok((stmt, params))
    }

    /// `POST /query` and `/batch`, a block each, under their key.
    fn post(&mut self, path: &str, key: Option<&str>, body: &str) -> (u16, u64, String) {
        self.bodies.push(body.to_string());
        if let Some(k) = key {
            if let Some((s, q, b)) = self.keys.get(k) {
                return (*s, *q, b.clone());
            }
        }
        if let Some((s, why)) = self.refuse.take() {
            return (s, 0, Self::error(&why));
        }
        let lines: Vec<&str> = match path {
            "/batch" => body.lines().collect(),
            _ => vec![body],
        };
        let r = (|| -> Result<Vec<usize>> {
            let stmts = lines
                .iter()
                .map(|l| Self::statement(l))
                .collect::<Result<Vec<_>>>()?;
            self.db.begin()?;
            let mut each = Vec::new();
            for (s, p) in &stmts {
                match self.db.execute_with(s, p) {
                    Ok(Response::Affected(n)) => each.push(n),
                    Ok(r) => panic!("a synced write answered {r:?}"),
                    Err(e) => {
                        self.db.rollback();
                        return Err(e);
                    }
                }
            }
            self.db.commit()?;
            Ok(each)
        })();
        let answer = match r {
            Ok(each) => {
                self.runs += 1;
                let each: Vec<String> = (each.iter())
                    .map(|n| format!("{{\"affected\":{n}}}"))
                    .collect();
                let body = match path {
                    "/batch" => {
                        format!("{{\"ok\":{},\"results\":[{}]}}", each.len(), each.join(","))
                    }
                    _ => each[0].clone(),
                };
                (200, self.db.change_seq(), body)
            }
            Err(e) => (Self::status(&e), 0, Self::error(&e.to_string())),
        };
        if let (Some(k), 200) = (key, answer.0) {
            self.keys.insert(k.to_string(), answer.clone());
        }
        answer
    }

    fn collections(&self) -> String {
        let mut out = String::from("[");
        let names = ["tasks"];
        for (i, n) in names.iter().enumerate() {
            let Ok(c) = self.db.collection(n) else {
                continue;
            };
            if i > 0 {
                out.push(',');
            }
            out.push_str(&format!("{{\"name\":\"{n}\",\"fields\":["));
            for (j, f) in c.schema.fields.iter().enumerate() {
                if j > 0 {
                    out.push(',');
                }
                let index = match &f.index {
                    IndexKind::None => "null".to_string(),
                    IndexKind::Hash { unique: true } => "\"unique\"".into(),
                    IndexKind::Hash { unique: false } => "\"hash\"".into(),
                    IndexKind::Sorted { .. } => "\"sorted\"".into(),
                    _ => "null".into(),
                };
                out.push_str(&format!(
                    "{{\"name\":\"{}\",\"type\":\"{}\",\"index\":{index},\"required\":false}}",
                    f.name,
                    f.ty.name()
                ));
            }
            out.push_str("]}");
        }
        out.push(']');
        out
    }

    /// A stream opened: its seed, or nothing where it resumes inside the
    /// ring, as `sse::serve` answers.
    fn open(&mut self, id: u64, url: &str) -> Vec<u8> {
        let rest = url.strip_prefix(URL).unwrap();
        let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
        let collection = path
            .trim_start_matches('/')
            .trim_end_matches("/changes")
            .to_string();
        let since = query
            .split('&')
            .find_map(|kv| kv.strip_prefix("since="))
            .map(|v| v.parse::<u64>().unwrap());
        let (cursor, bytes) = match since {
            Some(n) => (n, Vec::new()),
            None => self.seed(&collection),
        };
        self.streams.push((id, collection, cursor));
        bytes
    }

    fn seed(&self, collection: &str) -> (u64, Vec<u8>) {
        let filter = self.filters[collection].clone();
        let stmt = Statement::Select(Select {
            collection: collection.into(),
            filter,
            ..Default::default()
        });
        let Response::Rows(rs) = self.db.query(&stmt, &[]).unwrap() else {
            unreachable!()
        };
        let mut rows = String::new();
        json::rows_array_into(&mut rows, &rs);
        let seq = self.db.change_seq();
        (
            seq,
            format!("event: seed\ndata: {{\"seq\":{seq},\"rows\":{rows}}}\n\n").into_bytes(),
        )
    }

    /// What each open stream is sent now.
    fn changes(&mut self) -> Vec<(u64, Vec<u8>)> {
        let mut out = Vec::new();
        for i in 0..self.streams.len() {
            let (id, c, cursor) = self.streams[i].clone();
            let filter = self.filters[&c].clone();
            match self
                .db
                .changes_since(&c, cursor, filter.as_ref(), None, &[])
                .unwrap()
            {
                Changes::Reseed => {
                    let (seq, bytes) = self.seed(&c);
                    self.streams[i].2 = seq;
                    out.push((id, bytes));
                }
                Changes::Batch(b) => {
                    self.streams[i].2 = b.seq;
                    if b.puts.rows.is_empty() && b.dels.is_empty() {
                        continue;
                    }
                    let mut puts = String::new();
                    json::rows_array_into(&mut puts, &b.puts);
                    let dels: Vec<String> = b.dels.iter().map(|d| d.to_string()).collect();
                    out.push((
                        id,
                        format!(
                            "event: change\ndata: {{\"seq\":{},\"puts\":{puts},\"dels\":[{}],\"schema\":false}}\n\n",
                            b.seq,
                            dels.join(",")
                        )
                        .into_bytes(),
                    ));
                }
            }
        }
        out
    }
}

fn filter(text: &str) -> Expr {
    match fennec_ql::parse_one(&format!("get t where {text}")).unwrap() {
        Statement::Select(s) => s.filter.unwrap(),
        _ => unreachable!(),
    }
}

/// A test's world: the server, the network between, the app's replica.
struct World {
    server: Server,
    client: Database,
    sync: Sync,
    /// Whether the network reaches the server.
    up: bool,
    /// Requests the server takes and whose answers are lost.
    lose: bool,
    timers: Vec<u64>,
    refused: Vec<(u16, String)>,
    tokens: usize,
    streams: Vec<String>,
    requests: Vec<String>,
}

const SHAPES: &str = r#"[{"collection":"tasks","where":{"status":"open"},"key":"key"}]"#;

fn config(shapes: &str) -> String {
    format!(
        r#"{{"url":"{URL}","token":"t0","seed":"0123456789abcdef0123456789abcdef","shapes":{shapes}}}"#
    )
}

impl World {
    fn new() -> World {
        Self::with(Server::new(), Database::new())
    }

    fn with(server: Server, mut client: Database) -> World {
        let sync = Sync::start(&mut client, &config(SHAPES)).unwrap();
        let mut w = World {
            server,
            client,
            sync,
            up: true,
            lose: false,
            timers: vec![],
            refused: vec![],
            tokens: 0,
            streams: vec![],
            requests: vec![],
        };
        w.settle();
        w
    }

    /// Performs every action due, and what they bring, until none is.
    fn settle(&mut self) {
        loop {
            let acts = self.sync.actions();
            let Value::List(acts) = json::parse_json(&acts).unwrap() else {
                panic!("{acts}")
            };
            if acts.is_empty() {
                return;
            }
            for a in acts {
                self.perform(&a);
            }
        }
    }

    fn perform(&mut self, a: &Value) {
        let get = |k: &str| {
            fennec_abi::sync::shape::member(a, k)
                .cloned()
                .unwrap_or(Value::Null)
        };
        let id = match get("id") {
            Value::Int(n) => n as u64,
            _ => 0,
        };
        let text = |v: Value| match v {
            Value::Text(t) => t,
            _ => String::new(),
        };
        match text(get("do")).as_str() {
            "request" => {
                let url = text(get("url"));
                let headers = get("headers");
                let header = |k: &str| match fennec_abi::sync::shape::member(&headers, k) {
                    Some(Value::Text(t)) => Some(t.clone()),
                    _ => None,
                };
                assert_eq!(header("authorization").as_deref(), Some("Bearer t0"));
                self.requests.push(url.clone());
                if !self.up {
                    return self
                        .sync
                        .response(&mut self.client, id, 0, 0, "connection refused");
                }
                let path = url.strip_prefix(URL).unwrap().to_string();
                let (status, seq, body) = match text(get("method")).as_str() {
                    "GET" => (200, 0, self.server.collections()),
                    _ => {
                        // A replica's own, by which a server knows its batch.
                        let key = header("idempotency-key");
                        let own = key.as_deref().is_some_and(|k| k.starts_with("fennec-"));
                        assert!(own, "a write goes with a replica's key: {key:?}");
                        self.server.post(&path, key.as_deref(), &text(get("body")))
                    }
                };
                match self.lose {
                    true => self.sync.response(&mut self.client, id, 0, 0, "timed out"),
                    false => self.sync.response(&mut self.client, id, status, seq, &body),
                }
            }
            "stream" => {
                let url = text(get("url"));
                self.streams.push(url.clone());
                if !self.up {
                    return self.sync.closed(&mut self.client, id, "connection refused");
                }
                let bytes = self.server.open(id, &url);
                self.sync.opened(&mut self.client, id, 200, "");
                if !bytes.is_empty() {
                    self.sync.bytes(&mut self.client, id, &bytes);
                }
            }
            "cancel" => self.server.streams.retain(|s| s.0 != id),
            "wait" => self.timers.push(id),
            "refused" => {
                let status = match get("status") {
                    Value::Int(n) => n as u16,
                    _ => 0,
                };
                self.refused.push((status, text(get("message"))));
            }
            "token" => self.tokens += 1,
            "changed" | "status" => {}
            other => panic!("an action of no kind: {other}"),
        }
    }

    /// The server's changes reach the open streams, cut into pieces as a
    /// network cuts them.
    fn deliver(&mut self) {
        for (id, bytes) in self.server.changes() {
            for piece in bytes.chunks(7) {
                self.sync.bytes(&mut self.client, id, piece);
            }
        }
        self.settle();
    }

    /// Every connection drops.
    fn drop_connections(&mut self) {
        let ids: Vec<u64> = self.server.streams.drain(..).map(|s| s.0).collect();
        for id in ids {
            self.sync.closed(&mut self.client, id, "connection reset");
        }
        self.settle();
    }

    /// The timers the core asked for run out.
    fn fire(&mut self) {
        for id in std::mem::take(&mut self.timers) {
            self.sync.timer(&mut self.client, id);
        }
        self.settle();
    }

    /// A write through the replica, as `fennec_query` routes it.
    fn write(&mut self, sql: &str, params: &str) -> Result<Response> {
        let p = fennec_abi::prepare(sql, params, &[])?;
        assert!(self.sync.claims(&p.stmts)?, "a synced write: {sql}");
        let r = self.sync.write(&mut self.client, &p, sql);
        self.settle();
        r
    }

    fn local(&self, sql: &str) -> Vec<Row> {
        match self
            .client
            .query(&fennec_ql::parse_one(sql).unwrap(), &[])
            .unwrap()
        {
            Response::Rows(rs) => rs.rows,
            _ => vec![],
        }
    }

    fn titles(&self) -> Vec<String> {
        let rows = self.local("get tasks select title order title");
        rows.iter()
            .map(|r| match &r.values[0] {
                Value::Text(t) => t.clone(),
                _ => String::new(),
            })
            .collect()
    }

    fn status(&self) -> Value {
        json::parse_json(&self.sync.status()).unwrap()
    }

    fn state(&self) -> String {
        match fennec_abi::sync::shape::member(&self.status(), "state") {
            Some(Value::Text(t)) => t.clone(),
            _ => String::new(),
        }
    }

    fn pending(&self) -> i64 {
        match fennec_abi::sync::shape::member(&self.status(), "pending") {
            Some(Value::Int(n)) => *n,
            _ => -1,
        }
    }
}

/// The sync applies a stream's rows unbound: a statement bound to a
/// collection the replica follows -- here one another database defined,
/// its record (kind 13, op 3) written by hand -- is never woken by them,
/// nor does it refuse them as it refuses every other writer's.
#[test]
fn a_stream_s_rows_wake_no_statement_bound_to_them() {
    use fennec_core::codec::{encode_str, put_uvarint};
    let mut body = vec![3u8];
    put_uvarint(&mut body, 0);
    put_uvarint(&mut body, 1);
    put_uvarint(&mut body, fennec_core::named::GRAMMAR_EPOCH as u64);
    body.extend_from_slice(&1u64.to_le_bytes());
    encode_str(&mut body, "tally");
    put_uvarint(&mut body, 0);
    encode_str(&mut body, "tasks");
    body.push(7);
    encode_str(
        &mut body,
        "create statement tally after insert or set or del tasks ...",
    );
    let mut file = Database::new().snapshot();
    file.push(13);
    put_uvarint(&mut file, 0);
    put_uvarint(&mut file, body.len() as u64);
    file.extend_from_slice(&body);
    let mut client = Database::new();
    client.load(&file).unwrap();
    let mut w = World::with(Server::new(), client);
    w.deliver();
    assert_eq!(w.client.collection("tasks").unwrap().bound, 7);
    assert_eq!(w.titles(), ["one", "two"]);
}

#[test]
fn an_offline_write_lands_once_its_answer_lost() {
    let mut w = World::new();
    w.up = false;
    w.drop_connections();
    w.write(r#"put tasks {title: "offline", status: "open"}"#, "")
        .unwrap();
    assert_eq!(w.titles(), ["offline", "one", "two"]);
    assert_eq!(w.state(), "offline");
    assert_eq!(w.pending(), 1);
    // Back, the write reaches the server and its answer is lost: sent
    // again under the same key, it is answered and not made again.
    w.up = true;
    w.lose = true;
    w.fire();
    assert_eq!(w.server.runs, 1);
    w.lose = false;
    w.fire();
    assert_eq!(w.server.runs, 1, "the second send is the first's answer");
    assert_eq!(
        w.server.rows(r#"get tasks where title = "offline""#).len(),
        1
    );
    w.fire();
    w.deliver();
    assert_eq!(w.titles(), ["offline", "one", "two"]);
    assert!(w.local(r#"get tasks where title = "offline""#)[0].id < TEMP_BASE as u64);
    assert_eq!(w.pending(), 0);
    assert_eq!(w.state(), "online");
}

/// A text of two writes, letters outside ASCII in the first: each reaches
/// the server as it was written. `fennec_ql::spans` placed them in
/// characters, which the sync slices the text by as bytes, so the first
/// line went out cut short of its `}` and the server refused it.
#[test]
fn a_text_of_writes_reaches_the_server_as_written_whatever_its_letters() {
    let mut w = World::new();
    w.write(
        r#"put tasks {title: "şöyle güzel", status: "open"}; set tasks {title: "çift"} where key = "b""#,
        "",
    )
    .unwrap();
    w.fire();
    w.deliver();
    assert_eq!(w.refused, []);
    let titles: Vec<Value> = w
        .server
        .rows("get tasks select title order title")
        .into_iter()
        .map(|r| r.values[0].clone())
        .collect();
    let want = ["one", "three", "çift", "şöyle güzel"].map(|t| Value::Text(t.into()));
    assert_eq!(titles, want);
    assert_eq!(w.pending(), 0);
}

#[test]
fn a_restart_keeps_its_pending_writes_and_its_cursor() {
    let dir = std::env::temp_dir().join(format!("fennec-sync-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("replica.fennec");
    let _ = std::fs::remove_file(&path);
    let mut w = World::with(Server::new(), fennec_core::fs::open(&path).unwrap());
    let cursor = w.server.db.change_seq();
    w.up = false;
    w.drop_connections();
    w.write(r#"put tasks {title: "kept", status: "open"}"#, "")
        .unwrap();
    w.write(r#"set tasks {title: "ONE"} where key = "a""#, "")
        .unwrap();
    assert_eq!(w.pending(), 2);
    let World {
        server, mut client, ..
    } = w;
    client.sync().unwrap();
    drop(client);

    // Opened again: the replica, its queue and its cursor as they were.
    let mut client = fennec_core::fs::open(&path).unwrap();
    let sync = Sync::start(&mut client, &config(SHAPES)).unwrap();
    let mut w = World {
        server,
        client,
        sync,
        up: true,
        lose: false,
        timers: vec![],
        refused: vec![],
        tokens: 0,
        streams: vec![],
        requests: vec![],
    };
    assert_eq!(w.titles(), ["ONE", "kept", "two"]);
    assert_eq!(w.pending(), 2);
    w.settle();
    // Sent first, in order, then the stream from where it stopped.
    assert_eq!(w.requests, [format!("{URL}/query"), format!("{URL}/query")]);
    assert_eq!(
        w.streams,
        [format!("{URL}/tasks/changes?status=eq.open&since={cursor}")]
    );
    w.deliver();
    assert_eq!(w.titles(), ["ONE", "kept", "two"]);
    assert_eq!(w.pending(), 0);
    assert_eq!(w.server.runs, 2);
    assert!(w.local("get tasks").iter().all(|r| r.id < TEMP_BASE as u64));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A start's configuration and a signal are read whole or refused, nothing
/// made and nothing changed: a seed missing or cut short gave two devices
/// one key for their writes, a `tokn` a replica signed in to nothing, and an
/// `onlin` a sync that stayed online.
#[test]
fn a_start_and_a_signal_are_read_whole_or_refused() {
    const SEED: &str = "0123456789ABCDEF0123456789abcdef";
    let start = |body: &str| {
        let mut db = Database::new();
        let r = Sync::start(&mut db, body)
            .map(drop)
            .map_err(|e| e.to_string());
        let made = db.query(&fennec_ql::parse_one("collections").unwrap(), &[]);
        let none = matches!(made, Ok(Response::Schemas(s)) if s.is_empty());
        assert_eq!(r.is_err(), none, "{body}");
        r
    };
    let with = |rest: &str| format!(r#"{{"url":"{URL}","seed":"{SEED}","shapes":{SHAPES}{rest}}}"#);
    assert_eq!(start(&with("")), Ok(()));
    assert_eq!(start(&with(r#","token":null"#)), Ok(()));
    assert_eq!(
        start(&with(r#","tokn":"t0""#)).unwrap_err(),
        "query error: sync: the configuration takes `url`, `token`, `seed` and `shapes`, not `tokn`"
    );
    assert_eq!(
        start(&with(r#","token":5"#)).unwrap_err(),
        "query error: sync: `token` is a text"
    );
    let needed = "query error: sync: `seed` is 32 hexadecimal digits, random and new at each \
                  start: the keys the writes are sent under are made from it";
    for seed in [
        "",
        r#""seed":"","#,
        r#""seed":"ab","#,
        r#""seed":"0123456789abcdef0123456789abcde","#,
        r#""seed":"0123456789abcdef0123456789abcdef0","#,
        r#""seed":"3dba27e7-3769-45d2-a0b3-fa91d131","#,
        r#""seed":"0123456789abcdef0123456789abcd\u00e9","#,
        r#""seed":12,"#,
    ] {
        let body = format!(r#"{{"url":"{URL}",{seed}"shapes":{SHAPES}}}"#);
        assert_eq!(start(&body).unwrap_err(), needed, "{seed}");
    }

    let mut w = World::new();
    for (signal, says) in [
        (
            r#"{"onlin":false}"#,
            "a signal takes `online`, `token`, `token_failed` and `stop`, not `onlin`",
        ),
        (
            r#"{"online":"false"}"#,
            "a signal's `online` is true or false",
        ),
        (r#"{"stop":"true"}"#, "a signal's `stop` is true or false"),
        (r#"{"token":5}"#, "a signal's `token` is a text"),
        (
            r#"{"online":false,"token_failed":null}"#,
            "a signal's `token_failed` is a text",
        ),
        (
            "{}",
            "a signal says one of `online`, `token`, `token_failed` and `stop`",
        ),
        (
            "false",
            "a signal says one of `online`, `token`, `token_failed` and `stop`",
        ),
    ] {
        let e = w.sync.signal(&mut w.client, signal).unwrap_err();
        assert_eq!(e.to_string(), format!("query error: {says}"), "{signal}");
        assert_eq!(w.state(), "online", "{signal}");
    }
    w.sync.signal(&mut w.client, r#"{"online":false}"#).unwrap();
    assert_eq!(w.state(), "offline");
}

/// An `if absent` answers what the replica wrote, which passes over a row it
/// holds: told 1, a lock another holds read as taken.
#[test]
fn an_insert_if_absent_answers_what_the_replica_wrote() {
    let mut w = World::new();
    let put = |w: &mut World, sql: &str| match w.write(sql, "") {
        Ok(Response::Affected(n)) => n,
        r => panic!("{sql}: {r:?}"),
    };
    assert_eq!(
        put(&mut w, "put tasks {id: 7, title: 'a', status: 'open'}"),
        1
    );
    let held = "put tasks {id: 7, title: 'b', status: 'open'} if absent";
    assert_eq!(put(&mut w, held), 0);
    let two = "put tasks [{id: 7, title: 'b', status: 'open'}, {id: 8, title: 'c', \
               status: 'open'}] if absent";
    assert_eq!(put(&mut w, two), 1);
    // By the shape's key as by an id, whether the document names an id.
    for held in [
        "insert tasks {key: 'a', status: 'open'} if absent",
        "insert tasks {id: 30, key: 'a', status: 'open'} if absent",
    ] {
        assert_eq!(put(&mut w, held), 0, "{held}");
    }
    assert_eq!(w.titles().len(), 4);
}

/// What the server alone passes over -- a row outside the shape holds the id
/// or the `@unique` value -- is taken back once it answers: under an id of
/// its own it stayed on the device for good. A line a document tells which,
/// and a row the server sent meanwhile stays as it was sent.
#[test]
fn what_the_server_alone_passes_over_is_taken_back() {
    let mut w = World::new();
    let ids =
        |w: &World| -> Vec<DocId> { w.local("get tasks order id").iter().map(|r| r.id).collect() };
    assert_eq!(ids(&w), [1, 2]);
    // Row 3 is closed, and holds the key `c`.
    let sent = w.requests.len();
    w.up = false;
    let three = "insert tasks [{id: 9, key: 'c', title: 'x', status: 'open'}, \
                 {key: 'c', status: 'open'}, {id: 10, key: 'd', title: 'y', status: 'open'}, \
                 {id: 1, title: 'z', status: 'open'}, {id: 10, status: 'open'}, \
                 {id: 3, key: 'e', status: 'open'}] if absent";
    match w.write(three, "") {
        // The second finds the row the first makes, as the fifth does.
        Ok(Response::Affected(3)) => {}
        r => panic!("{r:?}"),
    }
    assert_eq!(ids(&w), [1, 2, 3, 9, 10]);
    // Another client opens row 3 and the stream brings it, a step that waits
    // behind the write's.
    w.up = true;
    w.server
        .db
        .execute(&fennec_ql::parse_one("set tasks {status: 'open'} where id = 3").unwrap())
        .unwrap();
    w.deliver();
    w.fire();
    assert_eq!(
        w.requests[sent..]
            .iter()
            .filter(|u| u.ends_with("/batch"))
            .count(),
        2
    );
    assert_eq!(ids(&w), [1, 2, 3, 10]);
    let title =
        |id: u64| w.local(&format!("get tasks select title where id = {id}"))[0].values[0].clone();
    assert_eq!(title(3), Value::Text("three".into()));
    assert_eq!(title(1), Value::Text("one".into()));
    assert_eq!(w.server.rows("get tasks where id = 10").len(), 1);
    // A count of several documents cannot be asked of each.
    let some = "insert tasks [{id: 20, status: 'open'}, {id: 21, status: 'open'}] if absent \
                require 1";
    assert_eq!(
        w.write(some, "").unwrap_err().to_string(),
        "query error: a synced insert of 2 documents `if absent` requires all of them, or 0 \
         (got 1)"
    );
    assert_eq!(ids(&w), [1, 2, 3, 10]);
    assert!(w.refused.is_empty(), "{:?}", w.refused);
}

/// The undo kept with a write says what its answer is held to, read again at
/// a start: the rows the server wrote none of come back. One a library of
/// 1.0.0-rc.1 queued says nothing of it, and nothing is put back by it.
#[test]
fn a_queued_write_is_held_to_what_its_undo_says() {
    for older in [false, true] {
        let mut w = World::new();
        w.up = false;
        w.drop_connections();
        w.write("set tasks {title: 'mine'} where key = 'a'", "")
            .unwrap();
        let both = "insert tasks {title: 'new', status: 'open'}; del tasks where key = 'b'";
        w.write(both, "").unwrap();
        assert_eq!(w.titles(), ["mine", "new"]);
        for r in w
            .local("get _sync_queue select undo")
            .iter()
            .filter(|_| older)
        {
            let Value::Text(undo) = &r.values[0] else {
                panic!("{r:?}")
            };
            let Ok(Value::List(mut steps)) = json::parse_json(undo) else {
                panic!("{undo}")
            };
            for s in &mut steps {
                let Value::Object(m) = s else {
                    panic!("{undo}")
                };
                m.retain(|(k, _)| k != "count" && k != "whole");
            }
            let undo = Value::Text(json::to_string(&Value::List(steps)));
            let set = fennec_ql::parse_one("set _sync_queue {undo: $1} where id = $2").unwrap();
            w.client
                .execute_with(&set, &[undo, Value::Int(r.id as i64)])
                .unwrap();
        }
        // Another client deleted both: the stream that says so opens once
        // the queue is answered.
        w.server
            .db
            .execute(&fennec_ql::parse_one("del tasks where status = 'open'").unwrap())
            .unwrap();
        w.sync = Sync::start(&mut w.client, &config(SHAPES)).unwrap();
        w.up = true;
        w.settle();
        assert_eq!(w.pending(), 0);
        match older {
            true => assert_eq!(w.titles(), ["mine", "new"]),
            false => assert_eq!(w.titles(), ["new", "one", "two"]),
        }
        w.deliver();
        assert_eq!(w.titles(), ["new"]);
        assert!(w.refused.is_empty(), "{:?}", w.refused);
    }
}

/// A library of 1.0.0-rc.1 took a temporary row away as the server's copy
/// came and told no write waiting over it: the undo it kept with a delete of
/// the row holds one there is no more. Landed, its stream past it, it is not
/// put back.
#[test]
fn a_temporary_row_in_an_undo_an_older_library_kept_is_not_put_back() {
    let mut w = World::new();
    w.up = false;
    w.write("del tasks where key = 'a'", "").unwrap();
    let gone = r#"[{"id":4503599627370496,"key":"a","title":"gone","status":"open"}]"#;
    let mut undo = r#"[{"c":"tasks","del":[],"put":"#.to_string();
    json::escape_into(&mut undo, gone);
    undo.push_str("}]");
    let set = fennec_ql::parse_one("set _sync_queue {undo: $1} where id > 0").unwrap();
    w.client.execute_with(&set, &[Value::Text(undo)]).unwrap();
    w.sync = Sync::start(&mut w.client, &config(SHAPES)).unwrap();
    w.up = true;
    w.settle();
    w.deliver();
    assert_eq!((w.pending(), w.titles()), (0, vec!["two".to_string()]));
}

/// A write of no documents, a list an app hands over empty, is answered 0 as
/// the server answers it, and nothing is sent: written out, `insert tasks []`
/// or an empty `/batch`, it was refused there and the app told of a write it
/// lost.
#[test]
fn a_write_of_no_documents_sends_nothing() {
    let mut w = World::new();
    let writes = |w: &World| {
        let sent = |u: &&String| u.ends_with("/query") || u.ends_with("/batch");
        w.requests.iter().filter(sent).count()
    };
    for sql in [
        "insert tasks $1",
        "put tasks $1",
        "insert tasks $1 if absent",
        "put tasks $1 if absent else set {title: 'x'}",
    ] {
        match w.write(sql, "[[]]") {
            Ok(Response::Affected(0)) => {}
            r => panic!("{sql}: {r:?}"),
        }
        assert_eq!((w.pending(), writes(&w)), (0, 0), "{sql}");
    }
    // Its count is judged as the server's is.
    let e = w.write("insert tasks $1 require 1", "[[]]").unwrap_err();
    assert!(
        e.to_string().contains("wrote 0 rows, and requires 1"),
        "{e}"
    );
    // Beside another statement, that one alone goes, and is put back alone.
    let both = "insert tasks $1 if absent; set tasks {title: 'u'} where id = 1";
    w.write(both, "[[]]").unwrap();
    assert_eq!(writes(&w), 1);
    let row = w.server.rows("get tasks select title where id = 1");
    assert_eq!(row[0].values, [Value::Text("u".into())]);
    assert!(w.refused.is_empty(), "{:?}", w.refused);
    // The text's list goes with it, and holds what the other alone names: a
    // `/query` refuses that, and a batch's line does not.
    let named = "insert tasks $1 if absent; set tasks {title: $3} where id = $2";
    w.write(named, r#"[[], 1, "v"]"#).unwrap();
    assert_eq!(writes(&w), 2);
    assert!(w.refused.is_empty(), "{:?}", w.refused);
    let row = w.server.rows("get tasks select title where id = 1");
    assert_eq!(row[0].values, [Value::Text("v".into())]);
}

/// A text of an insert and a `set` goes a line each: the insert with a list
/// made of its documents, the `set` with the text's whole list, which no line
/// names all of. A server takes it by the replica's key alone
/// (`fennec_http::idempotent::a_replicas`), 0.2.0's replicas sending the same.
#[test]
fn a_set_goes_with_its_text_s_whole_list() {
    let mut w = World::new();
    let both = "insert tasks {key: $1, title: $2, status: 'open'}; \
                set tasks {priority: priority + $4} where id = $3";
    w.write(both, r#"["k", "new", 1, 10]"#).unwrap();
    assert!(w.refused.is_empty(), "{:?}", w.refused);
    let row = w.server.rows("get tasks select priority where id = 1");
    assert_eq!(row[0].values, [Value::Int(11)]);
    assert_eq!(w.server.rows("get tasks where title = 'new'").len(), 1);
    let sent: Vec<&str> = w.server.bodies.last().unwrap().lines().collect();
    assert_eq!(
        sent,
        [
            r#"{"query":"insert tasks {key: $1, title: $2, status: $3}","params":["k","new","open"]}"#,
            r#"{"query":"set tasks {priority: priority + $4} where id = $3","params":["k","new",1,10]}"#,
        ]
    );
    let lines: Vec<(Statement, fennec_core::query::Params, Vec<Value>, String)> = (sent.iter())
        .map(|l| {
            let body = json::parse_object_listing(l, "params").unwrap();
            let [(_, Value::Text(text)), (_, Value::List(params))] = &body[..] else {
                panic!("{l}")
            };
            let (stmt, named) = fennec_ql::parse_one_naming(text).unwrap();
            (stmt, named, params.clone(), text.clone())
        })
        .collect();
    let lines: Vec<fennec_ql::Line<'_>> = (lines.iter())
        .map(|(stmt, named, params, text)| fennec_ql::Line {
            text,
            stmt,
            named: *named,
            params,
        })
        .collect();
    assert_eq!(fennec_ql::unnamed(&lines, &|_| None), Some((1, 0)));
}

#[test]
fn what_a_replica_cannot_take_is_refused() {
    let mut w = World::new();
    for sql in [
        "drop collection tasks",
        "create index on tasks (title) @hash",
        r#"put _sync_queue {path: "x"}"#,
    ] {
        let p = fennec_abi::prepare(sql, "", &[]).unwrap();
        assert!(w.sync.claims(&p.stmts).is_err(), "{sql}");
    }
    // A local collection beside the replica is the app's own.
    w.client
        .execute(&fennec_ql::parse_one("create collection notes (t text)").unwrap())
        .unwrap();
    let p = fennec_abi::prepare(r#"put notes {t: "x"}"#, "", &[]).unwrap();
    assert!(!w.sync.claims(&p.stmts).unwrap());
    let p = fennec_abi::prepare(r#"put notes {t: "x"}; put tasks {title: "y"}"#, "", &[]).unwrap();
    assert!(w.sync.claims(&p.stmts).is_err());
    w.settle();
}

/// A replica of the sync takes rows as values and writes each by its own
/// schema, never its server's places: a field dropped on the server, a
/// compact there and the writes after it -- which a copy following the
/// server's records read one field early while a compact renumbered the
/// places -- leave it holding the server's rows, value for value.
#[test]
fn a_compact_after_a_drop_on_the_server_leaves_the_rows_the_server_holds() {
    let mut server = Server::new();
    server
        .db
        .execute(&fennec_ql::parse_one("alter collection tasks drop field title").unwrap())
        .unwrap();
    let mut w = World::with(server, Database::new());
    let read = "get tasks select key, status, priority order key";
    let open = Value::Text("open".into());
    let server_rows = |w: &World| -> Vec<Vec<Value>> {
        let rows = w.server.rows(read).into_iter().map(|r| r.values);
        rows.filter(|v| v[1] == open).collect()
    };
    let local_rows =
        |w: &World| -> Vec<Vec<Value>> { w.local(read).into_iter().map(|r| r.values).collect() };
    assert_eq!(local_rows(&w), server_rows(&w));
    for sql in [
        "compact",
        r#"put tasks {key: "d", status: "open", priority: 9}"#,
        r#"set tasks {priority: 2} where key = "a""#,
    ] {
        w.server
            .db
            .execute(&fennec_ql::parse_one(sql).unwrap())
            .unwrap();
    }
    w.deliver();
    assert_eq!(local_rows(&w).len(), 3);
    assert_eq!(local_rows(&w), server_rows(&w));
}

/// A replica an older library wrote keeps no text of what its collections
/// were made of (`_sync_schema`), so the first seed it is sent again has them
/// made again and sent whole, once; from there a seed has the listing looked
/// at, which says the same, and nothing is made or sent again.
#[test]
fn a_replica_an_older_library_wrote_has_its_collections_made_again_once() {
    let mut w = World::new();
    w.client
        .execute(&fennec_ql::parse_one("drop collection _sync_schema").unwrap())
        .unwrap();
    w.server.streams.clear();
    w.requests.clear();
    w.streams.clear();
    w.sync = Sync::start(&mut w.client, &config(SHAPES)).unwrap();
    w.settle();
    let resumed = |w: &World| w.streams.iter().filter(|u| u.contains("since=")).count();
    assert_eq!((w.requests.len(), resumed(&w)), (0, 1), "it goes on");
    let reseed = |w: &mut World| {
        (w.requests, w.streams) = Default::default();
        let id = w.server.streams[0].0;
        let (_, seed) = w.server.seed("tasks");
        w.sync.bytes(&mut w.client, id, &seed);
        w.settle();
        (w.requests.len(), w.streams.len())
    };
    assert_eq!(reseed(&mut w), (2, 1), "made again, its seed looked at too");
    assert_eq!(w.titles(), ["one", "two"]);
    assert_eq!(reseed(&mut w), (1, 0), "looked at alone");
    assert_eq!(w.state(), "online");
}
