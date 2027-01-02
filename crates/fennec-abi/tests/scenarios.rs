//! `integrations/sync-scenarios.json` run against the sync core: each
//! scenario's server events fed to it in order, each request it asks for
//! answered as the script says, and what the replica holds, what was sent
//! and what was told checked after every step. `web/fennec.sync.scenarios.test.js`
//! runs the same file against the browser's `FennecSync`, so the two are
//! held to one behaviour; where they differ on purpose the file says so,
//! and each side checks its own expectation.
//!
//! Every scenario runs, or the test fails: the names that passed are
//! written to `target/sync-scenarios/rust.txt`, which
//! `integrations/sync-scenarios-check.mjs` holds to the file beside the
//! browser's list.

use fennec_abi::sync::shape::member;
use fennec_abi::sync::{Sync, ANSWER_MOST};
use fennec_core::json;
use fennec_core::prelude::*;
use std::collections::{HashMap, VecDeque};

const URL: &str = "http://server";

type Check = std::result::Result<(), String>;

fn text(v: Option<&Value>) -> String {
    match v {
        Some(Value::Text(t)) => t.clone(),
        _ => String::new(),
    }
}

fn int(v: Option<&Value>) -> i64 {
    match v {
        Some(Value::Int(n)) => *n,
        Some(Value::Float(f)) => *f as i64,
        _ => 0,
    }
}

fn obj(members: Vec<(&str, Value)>) -> Value {
    let mut m: Vec<(String, Value)> = members
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect();
    m.sort_by(|a, b| a.0.cmp(&b.0));
    Value::Object(m)
}

/// A scenario's write as the builders write it -- `integrations/builder-golden.json`'s
/// text -- its values parameters, numbered on across a batch's statements.
fn render(w: &Value, params: &mut Vec<Value>) -> String {
    let mut bind = |v: &Value, params: &mut Vec<Value>| {
        params.push(v.clone());
        format!("${}", params.len())
    };
    let doc = |d: &Value,
               params: &mut Vec<Value>,
               bind: &mut dyn FnMut(&Value, &mut Vec<Value>) -> String| {
        let Value::Object(m) = d else {
            panic!("a document is an object")
        };
        // `{"$inc": n}` is inc(n), as the builders write it.
        let parts: Vec<String> = m
            .iter()
            .map(|(k, v)| match v {
                Value::Object(o) if o.len() == 1 && o[0].0 == "$inc" => {
                    format!("{k}: coalesce({k}, 0) + {}", bind(&o[0].1, params))
                }
                // `{"$expr": text}` is expr(text), written as it is.
                Value::Object(o) if o.len() == 1 && o[0].0 == "$expr" => {
                    format!("{k}: {}", text(Some(&o[0].1)))
                }
                // `{"$expr": text}` is expr(text), written as it is.
                Value::Object(o) if o.len() == 1 && o[0].0 == "$expr" => {
                    format!("{k}: {}", text(Some(&o[0].1)))
                }
                v => format!("{k}: {}", bind(v, params)),
            })
            .collect();
        format!("{{{}}}", parts.join(", "))
    };
    let filter = |f: Option<&Value>,
                  params: &mut Vec<Value>,
                  bind: &mut dyn FnMut(&Value, &mut Vec<Value>) -> String| {
        match f {
            Some(Value::Object(m)) if !m.is_empty() => {
                let parts: Vec<String> = m
                    .iter()
                    .map(|(k, v)| format!("{k} = {}", bind(v, params)))
                    .collect();
                format!(" where {}", parts.join(" and "))
            }
            _ => String::new(),
        }
    };
    // `"require": n`: the builders' `{ require: n }`, last in the text, and
    // `"reason"` their `{ reason }`, a quote doubled and a backslash escaped.
    let required = match (member(w, "require"), member(w, "reason")) {
        (Some(Value::Int(n)), Some(Value::Text(why))) => format!(
            " require {n} else '{}'",
            why.replace('\\', "\\\\").replace('\'', "''")
        ),
        (Some(Value::Int(n)), _) => format!(" require {n}"),
        _ => String::new(),
    };
    // `"order": f`, `"limit": n` and `"returning"`: the builders' `.order(f)`,
    // `.limit(n)` and `{ returning }`, before the `require`.
    let mut pick = String::new();
    if let Some(Value::Text(f)) = member(w, "order") {
        pick += &format!(" order {f} asc");
    }
    if let Some(Value::Int(n)) = member(w, "limit") {
        pick += &format!(" limit {n}");
    }
    match member(w, "returning") {
        Some(Value::Bool(true)) => pick += " returning *",
        Some(Value::List(fields)) => {
            let names: Vec<String> = fields.iter().map(|f| text(Some(f))).collect();
            pick += &format!(" returning {}", names.join(", "));
        }
        _ => {}
    }
    // `insert` is the builders' `insert`, which sends `put`; `insert_new`
    // their `insertNew`, FennecQL's `insert`.
    let put = match (member(w, "insert"), member(w, "insert_new")) {
        (Some(Value::Text(c)), _) => Some(("put", c)),
        (_, Some(Value::Text(c))) => Some(("insert", c)),
        _ => None,
    };
    if let Some((verb, c)) = put {
        let Some(Value::List(docs)) = member(w, "docs") else {
            panic!("an insert has docs")
        };
        let body: Vec<String> = docs.iter().map(|d| doc(d, params, &mut bind)).collect();
        // `"if_absent": true`: the builders' `{ ifAbsent: true }`.
        let absent = match member(w, "if_absent") {
            Some(Value::Bool(true)) => " if absent",
            _ => "",
        };
        return match body.as_slice() {
            [one] => format!("{verb} {c} {one}{absent}{pick}{required}"),
            _ => format!("{verb} {c} [{}]{absent}{pick}{required}", body.join(", ")),
        };
    }
    if let Some(Value::Text(c)) = member(w, "upsert") {
        let Some(Value::List(docs)) = member(w, "docs") else {
            panic!("an upsert has docs")
        };
        let body: Vec<String> = docs.iter().map(|d| doc(d, params, &mut bind)).collect();
        let body = match body.as_slice() {
            [one] => one.clone(),
            _ => format!("[{}]", body.join(", ")),
        };
        let set = doc(
            member(w, "set").expect("an upsert has set"),
            params,
            &mut bind,
        );
        return format!("put {c} {body} if absent else set {set}{pick}{required}");
    }
    if let Some(Value::Text(c)) = member(w, "update") {
        let set = doc(
            member(w, "set").expect("an update has set"),
            params,
            &mut bind,
        );
        let wh = filter(member(w, "where"), params, &mut bind);
        return format!("set {c} {set}{wh}{pick}{required}");
    }
    if let Some(Value::Text(c)) = member(w, "delete") {
        let wh = filter(member(w, "where"), params, &mut bind);
        return format!("del {c}{wh}{pick}{required}");
    }
    // A read in a batch: the builders' `.require(n)`.
    if let Some(Value::Text(c)) = member(w, "get") {
        let wh = filter(member(w, "where"), params, &mut bind);
        return format!("get {c}{wh}{required}");
    }
    // A FennecQL text as an app runs it, with its parameters: a binding's
    // `run` hands the core the text as written, no builder between.
    if let Some(Value::Text(t)) = member(w, "text") {
        if let Some(Value::List(ps)) = member(w, "params") {
            params.extend(ps.iter().cloned());
        }
        return t.clone();
    }
    if let Some(Value::List(ws)) = member(w, "batch") {
        return ws
            .iter()
            .map(|w| render(w, params))
            .collect::<Vec<_>>()
            .join("; ");
    }
    panic!("a write of no kind: {}", json::to_string(w))
}

/// Expected against actual: an object's members a subset, a list whole, a
/// string `<name>` any value, the same each time the name comes again and
/// another than any other name's.
fn matches(exp: &Value, act: &Value, binds: &mut HashMap<String, String>, at: &str) -> Check {
    match (exp, act) {
        (Value::Text(t), _) if t.len() > 2 && t.starts_with('<') && t.ends_with('>') => {
            let got = json::to_string(act);
            match binds.get(t) {
                Some(b) if *b == got => Ok(()),
                Some(b) => Err(format!("{at}: {t} was {b}, now {got}")),
                None => {
                    if let Some((other, _)) = binds.iter().find(|(_, v)| **v == got) {
                        return Err(format!("{at}: {t} is {got}, which {other} already is"));
                    }
                    binds.insert(t.clone(), got);
                    Ok(())
                }
            }
        }
        (Value::Object(e), Value::Object(_)) => {
            for (k, v) in e {
                let a = member(act, k).cloned().unwrap_or(Value::Null);
                matches(v, &a, binds, &format!("{at}.{k}"))?;
            }
            Ok(())
        }
        (Value::List(e), Value::List(a)) => {
            if e.len() != a.len() {
                return Err(format!(
                    "{at}: {} items expected, {} came: {}",
                    e.len(),
                    a.len(),
                    json::to_string(act)
                ));
            }
            for (i, (x, y)) in e.iter().zip(a).enumerate() {
                matches(x, y, binds, &format!("{at}[{i}]"))?;
            }
            Ok(())
        }
        (Value::Int(x), Value::Float(y)) | (Value::Float(y), Value::Int(x)) if *x as f64 == *y => {
            Ok(())
        }
        (e, a) if e == a => Ok(()),
        (e, a) => Err(format!(
            "{at}: expected {}, got {}",
            json::to_string(e),
            json::to_string(a)
        )),
    }
}

/// A step's data with each fixture (`@name`) and each bound `<name>` put in.
fn resolve(v: &Value, fixtures: &Value, binds: &HashMap<String, String>) -> Value {
    match v {
        Value::Text(t) if t.starts_with('@') => member(fixtures, &t[1..])
            .unwrap_or_else(|| panic!("no fixture {t}"))
            .clone(),
        Value::Text(t) if t.starts_with('<') && t.ends_with('>') => match binds.get(t) {
            Some(b) => json::parse_json(b).unwrap(),
            None => panic!("{t} is used before it is bound"),
        },
        Value::List(l) => Value::List(l.iter().map(|x| resolve(x, fixtures, binds)).collect()),
        Value::Object(m) => Value::Object(
            m.iter()
                .map(|(k, x)| {
                    let keep = k.starts_with("expect");
                    (
                        k.clone(),
                        if keep {
                            x.clone()
                        } else {
                            resolve(x, fixtures, binds)
                        },
                    )
                })
                .collect(),
        ),
        v => v.clone(),
    }
}

/// The app, its replica, and the network as the script plays it.
struct Run {
    db: Database,
    sync: Option<Sync>,
    shapes: Value,
    collections: String,
    up: bool,
    /// The token the replica starts with, `None` for none.
    start_token: Option<String>,
    /// The starts so far: each seeds the keys it makes apart, as an app
    /// opened again does -- the same seed made a write after a restart
    /// under the key of the first one before it.
    starts: u128,
    /// The status and body the next stream opened is answered with, and
    /// whether only at the next `release`.
    stream_status: Option<(u16, String, bool)>,
    /// The same for the next `GET /collections`.
    schema_status: Option<(u16, String, bool)>,
    /// Answers held for the next `release`, in the order held: a stream's
    /// open (its path) or a `GET /collections` (none), its id, status and
    /// body.
    held: Vec<(Option<String>, u64, u16, String)>,
    /// Open streams: id -> collection.
    streams: Vec<(u64, String)>,
    posts: VecDeque<u64>,
    timers: Vec<u64>,
    // What the step saw.
    requests: Vec<Value>,
    opened: Vec<Value>,
    refused: Vec<Value>,
    /// Whether the provider was called during the step, and what it was
    /// handed: the token action's `code`, `had_token` and `attempt`.
    token_asked: bool,
    token: Value,
    /// A token action not answered yet by a `token`, `set_token` or
    /// `token_failed` step: one ask is out at a time, and a second while it
    /// is fails the scenario (`asked_twice`).
    asking: bool,
    asked_twice: bool,
    /// The provider's call is out, as a binding keeps it (`providing`): an
    /// ask made meanwhile calls it no second time, and its answer -- a
    /// `token` or `token_failed` step -- answers that ask.
    providing: bool,
    waits: Vec<Value>,
    error: Option<String>,
    /// The reason the error said, a `require <n> else '<reason>'`'s.
    reason: Option<String>,
}

impl Run {
    fn config(&self) -> String {
        let token = match &self.start_token {
            Some(t) => json::to_string(&Value::Text(t.clone())),
            None => "null".into(),
        };
        let seed = 0x0123_4567_89ab_cdef_0123_4567_89ab_cdef_u128 ^ self.starts;
        format!(
            r#"{{"url":"{URL}","token":{token},"seed":"{seed:032x}","shapes":{}}}"#,
            json::to_string(&self.shapes)
        )
    }

    fn settle(&mut self) {
        for _ in 0..1000 {
            let Some(sync) = self.sync.as_mut() else {
                return;
            };
            let acts = sync.actions();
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
        panic!("the core never settled");
    }

    fn perform(&mut self, a: &Value) {
        let id = int(member(a, "id")) as u64;
        match text(member(a, "do")).as_str() {
            "request" => {
                let url = text(member(a, "url"));
                let path = url.strip_prefix(URL).unwrap().to_string();
                let headers = member(a, "headers").cloned().unwrap_or(Value::Null);
                let method = text(member(a, "method"));
                let mut r = vec![
                    ("method", Value::Text(method.clone())),
                    ("path", Value::Text(path)),
                    (
                        "auth",
                        member(&headers, "authorization")
                            .cloned()
                            .unwrap_or(Value::Null),
                    ),
                    (
                        "key",
                        member(&headers, "idempotency-key")
                            .cloned()
                            .unwrap_or(Value::Null),
                    ),
                ];
                if let Some(Value::Text(body)) = member(a, "body") {
                    let lines: Vec<Value> =
                        body.lines().map(|l| json::parse_json(l).unwrap()).collect();
                    r.push(("lines", Value::Int(lines.len() as i64)));
                    r.push(("body", Value::List(lines)));
                }
                self.requests.push(obj(r));
                if method == "GET" {
                    let sync = self.sync.as_mut().unwrap();
                    match (self.up, self.schema_status.take()) {
                        (false, _) => sync.response(&mut self.db, id, 0, 0, "connection refused"),
                        (true, Some((s, body, true))) => self.held.push((None, id, s, body)),
                        (true, Some((s, body, false))) => {
                            sync.response(&mut self.db, id, s, 0, &body)
                        }
                        (true, None) => sync.response(&mut self.db, id, 200, 0, &self.collections),
                    }
                } else {
                    self.posts.push_back(id);
                }
            }
            "stream" => {
                let url = text(member(a, "url"));
                let path = url.strip_prefix(URL).unwrap().to_string();
                let headers = member(a, "headers").unwrap();
                let auth = member(headers, "authorization").cloned();
                let history = member(headers, "fennec-history").cloned();
                self.opened.push(obj(vec![
                    ("path", Value::Text(path.clone())),
                    ("auth", auth.unwrap_or(Value::Null)),
                    ("history", history.unwrap_or(Value::Null)),
                ]));
                let sync = self.sync.as_mut().unwrap();
                if !self.up {
                    return sync.closed(&mut self.db, id, "connection refused");
                }
                match self.stream_status.take() {
                    Some((s, body, true)) => self.held.push((Some(path), id, s, body)),
                    Some((s, body, false)) if s != 200 => sync.opened(&mut self.db, id, s, &body),
                    _ => self.open(id, &path),
                }
            }
            // An answer held for a stream ended meanwhile is given to no
            // one, as a fetch aborted rejects: opened at the `release`, it
            // was a stream no shape held, which the next event went to.
            "cancel" => {
                self.streams.retain(|s| s.0 != id);
                self.held.retain(|h| h.1 != id);
            }
            "wait" => {
                self.timers.push(id);
                self.waits.push(Value::Int(int(member(a, "ms"))));
            }
            "refused" => self.refused.push(obj(vec![
                ("status", Value::Int(int(member(a, "status")))),
                ("quota", member(a, "quota").cloned().unwrap_or(Value::Null)),
                (
                    "reason",
                    member(a, "reason").cloned().unwrap_or(Value::Null),
                ),
            ])),
            "token" => {
                self.asked_twice |= self.asking;
                self.asking = true;
                if self.providing {
                    return;
                }
                self.providing = true;
                self.token_asked = true;
                let said = |k: &str| member(a, k).cloned().unwrap_or(Value::Null);
                self.token = obj(vec![
                    ("code", said("code")),
                    ("had_token", said("had_token")),
                    ("attempt", said("attempt")),
                ]);
            }
            "changed" | "status" => {}
            other => panic!("an action of no kind: {other}"),
        }
    }

    /// Stream `id`, at `path`, answered 200: open for the events to come.
    fn open(&mut self, id: u64, path: &str) {
        let c = path
            .trim_start_matches('/')
            .split('/')
            .next()
            .unwrap()
            .to_string();
        self.streams.push((id, c));
        self.sync
            .as_mut()
            .unwrap()
            .opened(&mut self.db, id, 200, "");
    }

    fn start(&mut self) {
        self.streams.clear();
        self.posts.clear();
        self.timers.clear();
        self.held.clear();
        self.asking = false;
        self.providing = false;
        let config = self.config();
        self.starts += 1;
        match Sync::start(&mut self.db, &config) {
            Ok(s) => self.sync = Some(s),
            Err(e) => {
                self.sync = None;
                self.error = Some(e.to_string());
            }
        }
    }

    /// An event on the stream of the shape over `collection`.
    fn event(&mut self, collection: &str, name: &str, data: &Value) {
        let bytes = format!("event: {name}\ndata: {}\n\n", json::to_string(data)).into_bytes();
        // Cut as a network cuts it.
        self.send(collection, &bytes, 7);
    }

    /// `bytes` on the stream of the shape over `collection`, in pieces of
    /// `cut`.
    fn send(&mut self, collection: &str, bytes: &[u8], cut: usize) {
        let id = self
            .streams
            .iter()
            .find(|s| s.1 == collection)
            .unwrap_or_else(|| panic!("no stream open for `{collection}`"))
            .0;
        for piece in bytes.chunks(cut) {
            self.sync.as_mut().unwrap().bytes(&mut self.db, id, piece);
        }
    }

    fn step(&mut self, step: &Value) {
        self.requests.clear();
        self.opened.clear();
        self.refused.clear();
        self.waits.clear();
        self.token_asked = false;
        self.token = Value::Null;
        self.error = None;
        self.reason = None;
        let shape_collection = |run: &Run| -> String {
            let Value::List(shapes) = &run.shapes else {
                unreachable!()
            };
            let n = int(member(step, "shape")) as usize;
            text(member(&shapes[n], "collection"))
        };
        // `"token"` on a start: the token the replica starts with, null for
        // none; "t0" where it names none.
        let start_token = |step: &Value| match member(step, "token") {
            Some(Value::Text(t)) => Some(t.clone()),
            Some(_) => None,
            None => Some("t0".to_string()),
        };
        match text(member(step, "do")).as_str() {
            "start" => {
                if let Some(s) = member(step, "shapes") {
                    self.shapes = s.clone();
                }
                self.start_token = start_token(step);
                self.start();
            }
            "restart" => {
                self.sync = None;
                // What an earlier release left in the replica otherwise.
                if let Some(Value::List(file)) = member(step, "file") {
                    for q in file {
                        let q = fennec_ql::parse_one(&text(Some(q))).unwrap();
                        self.db.execute_with(&q, &[]).unwrap();
                    }
                }
                if let Some(s) = member(step, "shapes") {
                    self.shapes = s.clone();
                }
                self.start_token = start_token(step);
                self.start();
            }
            "seed" | "change" => {
                let c = shape_collection(self);
                let mut data = vec![("seq", member(step, "seq").cloned().unwrap_or(Value::Int(0)))];
                for k in ["part", "rows", "puts", "dels", "schema", "more", "history"] {
                    if let Some(v) = member(step, k) {
                        data.push((k, v.clone()));
                    }
                }
                // Members no release writes there yet, a later server's.
                if let Some(Value::Object(m)) = member(step, "after") {
                    data.extend(m.iter().map(|(k, v)| (k.as_str(), v.clone())));
                }
                let name = text(member(step, "do"));
                self.event(&c, &name, &obj(data));
            }
            // A `change` whose `data:` line goes on past the figure, a
            // mebibyte a piece, never ended.
            "endless" => {
                let c = shape_collection(self);
                let mut bytes = b"event: change\ndata: ".to_vec();
                bytes.resize(bytes.len() + ANSWER_MOST + 1, b'x');
                self.send(&c, &bytes, 1 << 20);
            }
            "error" => {
                let c = shape_collection(self);
                let mut data = Vec::new();
                for k in ["error", "status", "code", "retry_after"] {
                    if let Some(v) = member(step, k) {
                        data.push((k, v.clone()));
                    }
                }
                self.event(&c, "error", &obj(data));
            }
            "drop" => {
                let ids: Vec<u64> = self.streams.drain(..).map(|s| s.0).collect();
                for id in ids {
                    self.sync
                        .as_mut()
                        .unwrap()
                        .closed(&mut self.db, id, "connection reset");
                }
            }
            "fire" => {
                for id in std::mem::take(&mut self.timers) {
                    self.sync.as_mut().unwrap().timer(&mut self.db, id);
                }
            }
            "answer" => {
                let id = self
                    .posts
                    .pop_front()
                    .expect("no request waits for an answer");
                let status = int(member(step, "status")) as u16;
                let seq = int(member(step, "seq")) as u64;
                let body = match member(step, "body") {
                    _ if past(step) => "x".repeat(ANSWER_MOST + 1),
                    Some(b) => json::to_string(b),
                    None if status == 0 => "connection reset".into(),
                    None => "{}".into(),
                };
                self.sync
                    .as_mut()
                    .unwrap()
                    .response(&mut self.db, id, status, seq, &body);
            }
            "write" => {
                let w = member(step, "write").expect("a write step has `write`");
                let mut params = Vec::new();
                let sql = render(w, &mut params);
                let ps = json::to_string(&Value::List(params));
                let r = fennec_abi::prepare(&sql, &ps, &[]).and_then(|p| {
                    let sync = self.sync.as_mut().unwrap();
                    assert!(sync.claims(&p.stmts)?, "a synced write: {sql}");
                    sync.write(&mut self.db, &p, &sql)
                });
                if let Err(e) = r {
                    self.error = Some(e.to_string());
                    self.reason = e.reason().map(String::from);
                }
            }
            "net" => self.up = matches!(member(step, "up"), Some(Value::Bool(true))),
            "stream_status" | "schema_status" => {
                let body = match member(step, "body") {
                    _ if past(step) => "x".repeat(ANSWER_MOST + 1),
                    Some(b) => json::to_string(b),
                    None => "{\"error\":\"refused\"}".into(),
                };
                let held = matches!(member(step, "held"), Some(Value::Bool(true)));
                let answer = Some((int(member(step, "status")) as u16, body, held));
                match text(member(step, "do")).as_str() {
                    "stream_status" => self.stream_status = answer,
                    _ => self.schema_status = answer,
                }
            }
            // The answers held, given now: a request still out while a
            // token was handed over is answered for the one it carried.
            "release" => {
                for (stream, id, s, body) in std::mem::take(&mut self.held) {
                    let sync = self.sync.as_mut().unwrap();
                    match stream {
                        Some(path) if s == 200 => self.open(id, &path),
                        Some(_) => sync.opened(&mut self.db, id, s, &body),
                        None => sync.response(&mut self.db, id, s, 0, &body),
                    }
                }
            }
            "online" => {
                let on = matches!(member(step, "online"), Some(Value::Bool(true)));
                self.sync
                    .as_mut()
                    .unwrap()
                    .signal(&mut self.db, &format!("{{\"online\":{on}}}"))
                    .unwrap();
            }
            // The answer of the provider's call out, or the app's own
            // handover: to the core, a token either way. `set_token` is the
            // app's own while the call stays out, a provider that never
            // returns: the call, answered later, answers the ask out then.
            "token" | "set_token" => {
                self.asking = false;
                if text(member(step, "do")) == "token" {
                    self.providing = false;
                }
                let t = text(member(step, "token"));
                self.sync
                    .as_mut()
                    .unwrap()
                    .signal(
                        &mut self.db,
                        &json::to_string(&obj(vec![("token", Value::Text(t))])),
                    )
                    .unwrap();
            }
            // The provider asked threw, or handed over none: the binding
            // tells the core why.
            "token_failed" => {
                assert!(self.providing, "a provider fails with no call out");
                self.asking = false;
                self.providing = false;
                let why = text(member(step, "error"));
                self.sync
                    .as_mut()
                    .unwrap()
                    .signal(
                        &mut self.db,
                        &json::to_string(&obj(vec![("token_failed", Value::Text(why))])),
                    )
                    .unwrap();
            }
            "stop" => {
                self.sync
                    .as_mut()
                    .unwrap()
                    .signal(&mut self.db, r#"{"stop":true}"#)
                    .unwrap();
            }
            "schema" => {
                self.collections = json::to_string(member(step, "collections").unwrap());
            }
            other => panic!("a step of no kind: {other}"),
        }
        self.settle();
    }

    fn rows(&self, collection: &str) -> Value {
        let mut rows = self.read(&format!("get {collection}")).unwrap_or_default();
        rows.sort_by_key(|r| int(member(r, "id")));
        Value::List(rows)
    }

    /// The rows `text`, a read, answers on the replica itself.
    fn read(&self, text: &str) -> Result<Vec<Value>> {
        let Response::Rows(rs) = self.db.query(&fennec_ql::parse_one(text)?, &[])? else {
            panic!("a read answers rows: {text}")
        };
        let mut out = String::new();
        json::rows_array_into(&mut out, &rs);
        match json::parse_json(&out)? {
            Value::List(rows) => Ok(rows),
            _ => unreachable!(),
        }
    }

    fn check(&self, expect: &Value, binds: &mut HashMap<String, String>) -> Check {
        if let Some(e) = member(expect, "requests") {
            matches(e, &Value::List(self.requests.clone()), binds, "requests")?;
        }
        if let Some(e) = member(expect, "streams") {
            matches(e, &Value::List(self.opened.clone()), binds, "streams")?;
        }
        if let Some(Value::Object(cs)) = member(expect, "rows") {
            for (c, e) in cs {
                matches(e, &self.rows(c), binds, &format!("rows.{c}"))?;
            }
        }
        if let Some(Value::Object(reads)) = member(expect, "reads") {
            for (q, e) in reads {
                let got = self.read(q).map_err(|e| format!("reads `{q}`: {e}"))?;
                matches(e, &Value::List(got), binds, &format!("reads `{q}`"))?;
            }
        }
        if let Some(e) = member(expect, "pending") {
            let st = json::parse_json(&self.sync.as_ref().ok_or("no sync")?.status()).unwrap();
            matches(e, member(&st, "pending").unwrap(), binds, "pending")?;
        }
        if let Some(Value::List(e)) = member(expect, "refused") {
            // A status alone is a refusal told with no quota.
            let e: Vec<Value> = e
                .iter()
                .map(|r| match r {
                    Value::Int(_) => obj(vec![("status", r.clone()), ("quota", Value::Null)]),
                    r => r.clone(),
                })
                .collect();
            matches(
                &Value::List(e),
                &Value::List(self.refused.clone()),
                binds,
                "refused",
            )?;
        }
        if let Some(e) = member(expect, "quota") {
            let st = json::parse_json(&self.sync.as_ref().ok_or("no sync")?.status()).unwrap();
            let q = member(&st, "error")
                .and_then(|e| member(e, "quota"))
                .cloned()
                .unwrap_or(Value::Null);
            matches(e, &q, binds, "quota")?;
        }
        if let Some(e) = member(expect, "token_asked") {
            matches(e, &Value::Bool(self.token_asked), binds, "token_asked")?;
        }
        if let Some(e) = member(expect, "token") {
            matches(e, &self.token, binds, "token")?;
        }
        if self.asked_twice {
            return Err("a token asked for while the ask before was out".into());
        }
        // What the status says of the token the sync waits on: its stage
        // and the ask's three, null where it waits on none.
        if let Some(e) = member(expect, "token_wait") {
            let st = json::parse_json(&self.sync.as_ref().ok_or("no sync")?.status()).unwrap();
            let t = member(&st, "token").cloned().unwrap_or(Value::Null);
            matches(e, &t, binds, "token_wait")?;
        }
        // A text the status's error says, null for none.
        if let Some(e) = member(expect, "status_error") {
            let st = json::parse_json(&self.sync.as_ref().ok_or("no sync")?.status()).unwrap();
            let said = member(&st, "error")
                .and_then(|e| member(e, "message"))
                .cloned()
                .unwrap_or(Value::Null);
            match (e, &said) {
                (Value::Null, Value::Null) => {}
                (Value::Text(want), Value::Text(got)) if got.contains(want.as_str()) => {}
                _ => {
                    return Err(format!(
                        "status_error: expected {}, got {}",
                        json::to_string(e),
                        json::to_string(&said)
                    ))
                }
            }
        }
        if let Some(e) = member(expect, "code") {
            let st = json::parse_json(&self.sync.as_ref().ok_or("no sync")?.status()).unwrap();
            let c = member(&st, "error")
                .and_then(|e| member(e, "code"))
                .cloned()
                .unwrap_or(Value::Null);
            matches(e, &c, binds, "code")?;
        }
        if let Some(Value::List(e)) = member(expect, "waits") {
            if e.len() != self.waits.len() {
                return Err(format!(
                    "waits: {} expected, {:?} asked",
                    e.len(),
                    self.waits
                ));
            }
            for (range, got) in e.iter().zip(&self.waits) {
                let Value::List(r) = range else {
                    panic!("a wait is [min, max]")
                };
                let (lo, hi, got) = (int(r.first()), int(r.get(1)), int(Some(got)));
                if got < lo || got > hi {
                    return Err(format!("waits: {got} ms is not within [{lo}, {hi}]"));
                }
            }
        }
        if let Some(e) = member(expect, "ready") {
            let st = json::parse_json(&self.sync.as_ref().ok_or("no sync")?.status()).unwrap();
            let ready = match member(&st, "shapes") {
                Some(Value::List(l)) => l
                    .iter()
                    .all(|s| matches!(member(s, "seeded"), Some(Value::Bool(true)))),
                _ => false,
            };
            matches(e, &Value::Bool(ready), binds, "ready")?;
        }
        match (member(expect, "error"), &self.error) {
            (Some(Value::Text(want)), Some(got)) if got.contains(want.as_str()) => {}
            (Some(Value::Text(want)), got) => {
                return Err(format!("error: expected one saying `{want}`, got {got:?}"))
            }
            (_, Some(got)) => return Err(format!("an error no expectation names: {got}")),
            _ => {}
        }
        if let Some(e) = member(expect, "reason") {
            let got = self.reason.clone().map_or(Value::Null, Value::Text);
            matches(e, &got, binds, "reason")?;
        }
        Ok(())
    }
}

/// The step's expectation for this runner: the common one, with the
/// native side's own members over it where the platforms differ.
fn expectation(step: &Value) -> Value {
    let mut e = match member(step, "expect") {
        Some(Value::Object(m)) => m.clone(),
        _ => Vec::new(),
    };
    if let Some(Value::Object(own)) = member(step, "expect_native") {
        for (k, v) in own {
            e.retain(|(x, _)| x != k);
            e.push((k.clone(), v.clone()));
        }
    }
    Value::Object(e)
}

fn run(file: &Value, sc: &Value) -> Check {
    let mut r = Run {
        db: Database::new(),
        sync: None,
        shapes: member(sc, "shapes")
            .or_else(|| member(file, "shapes"))
            .cloned()
            .unwrap(),
        collections: json::to_string(
            member(sc, "collections")
                .or_else(|| member(file, "collections"))
                .unwrap(),
        ),
        up: true,
        start_token: Some("t0".into()),
        starts: 0,
        stream_status: None,
        schema_status: None,
        held: vec![],
        streams: vec![],
        posts: VecDeque::new(),
        timers: vec![],
        requests: vec![],
        opened: vec![],
        refused: vec![],
        token_asked: false,
        token: Value::Null,
        asking: false,
        asked_twice: false,
        providing: false,
        waits: vec![],
        error: None,
        reason: None,
    };
    let mut binds = HashMap::new();
    let Some(Value::List(steps)) = member(sc, "steps") else {
        return Err("no steps".into());
    };
    let differs = member(sc, "differs").is_some();
    for (i, step) in steps.iter().enumerate() {
        if (member(step, "expect_native").is_some() || member(step, "expect_js").is_some())
            && !differs
        {
            return Err(format!(
                "step {i}: a platform's own expectation, and no `differs` saying why"
            ));
        }
        if matches!(member(step, "only"), Some(Value::Text(o)) if o != "native") {
            continue;
        }
        let step = resolve(
            step,
            member(file, "fixtures").unwrap_or(&Value::Null),
            &binds,
        );
        r.step(&step);
        r.check(&expectation(&step), &mut binds)
            .map_err(|e| format!("step {i} ({}): {e}", text(member(&step, "do"))))?;
    }
    Ok(())
}

/// Whether a step's answer is a body one byte past the figure (`past`).
fn past(step: &Value) -> bool {
    matches!(member(step, "past"), Some(Value::Bool(true)))
}

#[test]
fn every_scenario_holds_for_the_core() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    let src = std::fs::read_to_string(format!("{root}/integrations/sync-scenarios.json")).unwrap();
    let file = json::parse_json(&src).unwrap();
    assert_eq!(
        int(member(&file, "answer_most")),
        ANSWER_MOST as i64,
        "the scenario file's figure is the core's"
    );
    let Some(Value::List(all)) = member(&file, "scenarios") else {
        panic!("no scenarios")
    };
    let mut failed = Vec::new();
    let mut passed = Vec::new();
    for sc in all {
        let name = text(member(sc, "name"));
        match run(&file, sc) {
            Ok(()) => passed.push(name),
            Err(e) => failed.push(format!("{name}: {e}")),
        }
    }
    let dir = format!("{root}/target/sync-scenarios");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(format!("{dir}/rust.txt"), passed.join("\n") + "\n").unwrap();
    assert!(
        failed.is_empty(),
        "{} of {} failed:\n{}",
        failed.len(),
        all.len(),
        failed.join("\n")
    );
}
