//! Field grants: `read(a, b)` shows a row's fields to the rules admitting
//! it. Each test is an attack that worked before the fields were held --
//! the hidden value read out, matched, ordered, grouped, counted, divided
//! by, written back or heard on a stream -- and holds the server to telling
//! nothing of it.

use fennec_core::prelude::*;
use fennec_http::access::Access;
use fennec_http::{Config, Server};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

const SECRET: &[u8] = b"thirty-two bytes and a few more, for HS256";
const ROOT: &str = "root-token";

/// A courier reads a ready order's pickup -- not its customer, its door or
/// what it pays out besides the fee -- and the whole of the orders they
/// carry. A cleaner reads and deletes ready orders, their status alone. A
/// viewer reads two fields of every order, and nothing else is there for it.
const POLICY: &str = r#"
orders   read(id, pickup, status, fee, run_at)  where status = "ready"       for courier
orders   read                                    where courier = $jwt.sub     for courier
orders   update(courier, status, n)              where status = "ready" or courier = $jwt.sub  for courier
stops    read                                                                 for courier
orders   read(status)                            where status = "ready"       for cleaner
orders   read(status, dropoff)                   where fee > 800              for cleaner
orders   delete                                  where status = "ready"       for cleaner
orders   read(pickup, status)                                                 for viewer
orders   read(pickup)                            where status = "ready"       for pair
orders   read(fee)                               where fee > 600              for pair
orders   read                                    where customer = $jwt.sub    for customer
"#;

const SETUP: &[&str] = &[
    "create collection orders (customer text @hash, courier text, status text @hash, \
     pickup text, dropoff text @hash, fee int, n int, run_at timestamp, note text @text, \
     at vector<2>, meta json)",
    "create collection stops (order int @hash, place text)",
    r#"put orders [
        {customer: "k1", status: "ready", pickup: "P1", dropoff: "D1", fee: 500, n: 0, run_at: 1,
         note: "ring twice", at: [1, 0], meta: {gate: "g1"}},
        {customer: "k2", status: "ready", pickup: "P2", dropoff: "D2", fee: 700, n: 3, run_at: 2,
         note: "leave at door", at: [0, 1], meta: {gate: "g2"}},
        {customer: "k1", courier: "c1", status: "assigned", pickup: "P3", dropoff: "D3", fee: 900,
         n: 1, run_at: 3, note: "ring once", at: [1, 1], meta: {gate: "g3"}},
        {customer: "k2", courier: "c2", status: "assigned", pickup: "P4", dropoff: "D4", fee: 100,
         n: 2, run_at: 4, note: "dog", at: [0.5, 0.5], meta: {gate: "g4"}}]"#,
    // The last stop's place is a ready order's door, which an inner `get`
    // listing the doors would match.
    r#"put stops [{order: 1, place: "s1"}, {order: 3, place: "s3"}, {order: 4, place: "s4"},
                  {order: 2, place: "D1"}]"#,
];

struct Node {
    port: u16,
    access: Arc<Access>,
}

fn start() -> Node {
    start_with(POLICY, SETUP, false)
}

/// `pin_all`: every read the pin can answer is pinned and read with no
/// lock held, as a long one is.
fn start_with(policy: &str, setup: &[&str], pin_all: bool) -> Node {
    fennec_http::audit::set_delay(0);
    let access = Arc::new(Access::new(SECRET, policy).unwrap());
    let mut db = Database::new();
    for sql in setup {
        db.execute(&fennec_ql::parse_one(sql).unwrap()).unwrap();
    }
    if pin_all {
        db.set_pin_at(0);
    }
    let cfg = Config {
        addr: "127.0.0.1:0".into(),
        token: Some(ROOT.into()),
        access: Some(Arc::clone(&access)),
        // A clause is asked of a field of every type, a token's all at once.
        request_rate: 0,
        ..Config::default()
    };
    let server = Server::new(Arc::new(RwLock::new(db)), cfg);
    let listener = server.bind().unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let _ = server.serve_on(listener);
    });
    Node { port, access }
}

impl Node {
    fn token(&self, claims: &str) -> String {
        self.access.mint(claims).unwrap()
    }

    fn courier(&self) -> String {
        self.token(r#"{"sub":"c1","role":"courier"}"#)
    }

    fn call_with(
        &self,
        token: &str,
        method: &str,
        target: &str,
        headers: &str,
        body: &str,
    ) -> (u16, String) {
        let mut s = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        write!(
            s,
            "{method} {target} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\n{headers}\
             Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        let body = out
            .split_once("\r\n\r\n")
            .map_or("", |(_, b)| b)
            .to_string();
        (out[9..12].parse().unwrap(), body)
    }

    fn call(&self, token: &str, method: &str, target: &str, body: &str) -> (u16, String) {
        self.call_with(token, method, target, "", body)
    }

    fn query(&self, token: &str, sql: &str, params: &str) -> (u16, String) {
        let mut body = String::from("{\"query\":");
        fennec_core::json::escape_into(&mut body, sql);
        body.push_str(&format!(",\"params\":[{params}]}}"));
        self.call(token, "POST", "/query", &body)
    }

    /// The rows of a read that must succeed.
    fn rows(&self, token: &str, sql: &str, params: &str) -> Vec<Value> {
        let (status, body) = self.query(token, sql, params);
        assert_eq!(status, 200, "{sql}: {body}");
        rows_of(&body)
    }

    /// The refusal of a statement that must be refused, as it reads.
    fn refused(&self, token: &str, sql: &str, params: &str) -> String {
        let (status, body) = self.query(token, sql, params);
        assert_eq!(status, 403, "{sql}: {body}");
        body
    }
}

fn rows_of(body: &str) -> Vec<Value> {
    match fennec_core::json::parse_json(body).unwrap() {
        Value::List(rows) => rows,
        Value::Object(m) => match m.iter().find(|(k, _)| k == "rows") {
            Some((_, Value::List(rows))) => rows.clone(),
            _ => panic!("no rows: {body}"),
        },
        other => panic!("no rows: {other:?}"),
    }
}

fn get<'a>(row: &'a Value, field: &str) -> &'a Value {
    row.member(field)
        .unwrap_or_else(|| panic!("no `{field}` in {row:?}"))
}

fn ids(rows: &[Value]) -> Vec<i64> {
    rows.iter()
        .map(|r| match get(r, "id") {
            Value::Int(i) => *i,
            v => panic!("{v:?}"),
        })
        .collect()
}

fn text(v: &Value) -> Option<&str> {
    match v {
        Value::Text(t) => Some(t),
        Value::Null => None,
        v => panic!("{v:?}"),
    }
}

/// A key of `order` naming a column of the list is that column, and a name
/// inside an expression is a field's, which the list's name hides nothing of.
/// Held as the column while the engine read the field, a key put the rows in
/// the order of a field the token is not shown, and an expression over it told
/// the value by halving: over which ids come first, in fourteen statements for
/// a fee below ten thousand.
#[test]
fn an_order_reads_the_column_it_names_and_an_expression_of_it_the_field() {
    let n = start();
    let v = n.token(r#"{"sub":"v","role":"viewer"}"#);
    for sql in [
        "get orders select id, pickup as fee order fee + 0",
        "get orders select id, pickup as fee order fee, fee + 0",
        "get orders select id, pickup as fee order case when fee > 600 then 0 else 1 end limit 1",
        "get orders select max(pickup) as fee, max(id) as i order fee + 0 desc limit 1",
        "select o.id, o.pickup as fee from orders o order by o.fee",
    ] {
        let body = n.refused(&v, sql, "");
        assert!(
            body.contains("may not read `fee` of `orders`"),
            "{sql}: {body}"
        );
        // Alike where the collection has no field of the name.
        let missing = n.refused(&v, &sql.replace("fee", "nosuch"), "");
        assert_eq!(missing.replace("nosuch", "fee"), body, "{sql}");
    }
    // The fees are 500, 700, 900 and 100, the pickups P1 to P4: put in order
    // by what it is shown, whatever field has the column's name or none.
    for name in ["fee", "note", "meta", "at", "nosuch"] {
        for sql in [
            format!("get orders select id, pickup as {name} order {name} desc"),
            format!("get orders select id, upper(pickup) as {name} order {name} desc"),
            format!("select id, pickup as {name} from orders order by {name} desc"),
            format!("select o.id, upper(o.pickup) as {name} from orders o order by {name} desc"),
        ] {
            assert_eq!(ids(&n.rows(&v, &sql, "")), [4, 3, 2, 1], "{sql}");
        }
        let target = format!("/orders?select=id,upper(pickup)%20as%20{name}&order={name}.desc");
        let (status, body) = n.call(&v, "GET", &target, "");
        assert_eq!(status, 200, "{target}: {body}");
        assert_eq!(ids(&rows_of(&body)), [4, 3, 2, 1], "{target}");
        // What the column reads is held where the list writes it.
        for sql in [
            format!("get orders select id, fee as {name} order {name}"),
            format!("get orders select id, fee + 0 as {name} order {name}"),
        ] {
            let body = n.refused(&v, &sql, "");
            assert!(body.contains("may not read `fee`"), "{sql}: {body}");
        }
    }
    // Over groups a key names a column of the list.
    for name in ["fee", "meta", "nosuch"] {
        let sql = format!(
            "get orders select status, count(*) as {name} where id < 4 group status order {name}"
        );
        let of = |r: &Value| text(get(r, "status")).unwrap().to_string();
        let rows = n.rows(&v, &sql, "");
        assert_eq!(
            rows.iter().map(of).collect::<Vec<_>>(),
            ["assigned", "ready"]
        );
    }
}

/// Notes of which `u1` is shown the titles, and the secret of their own alone,
/// which a field no rule shows on the others says are theirs: the owner
/// (`reader`, `writer`) or a path (`path`). The lists of `lister` and `either`
/// name every field and keep none back, as `whole` has them without a list.
const NOTES: &str = "\
notes read(title, n)                                        for reader
notes read(title, n, secret, meta)  where owner = $jwt.sub  for reader
notes update(title)                                         for reader
notes read(title, n)                                        for path
notes read(title, n, secret)        where meta.o = $jwt.sub for path
notes read(title, n)                                        for writer
notes insert,update(title)                                  for writer
notes read,update                   where owner = $jwt.sub  for writer
notes read(title, n, secret, owner, meta)                   for lister
notes read(title, n, secret, owner, meta)  where n > 0      for either
notes read(title, n, secret, owner)        where n < 9      for either
notes read                                                  for whole
kids  read
";

/// Two servers of one policy and the same notes but for what no token `u1`
/// is shown: the owner, the secret and the paths of every note but the first.
/// Each with the token of `role`.
fn twins(role: &str) -> [(Node, String); 2] {
    let others = [
        r#"{title: "b", n: 2, code: "c2", secret: 22, owner: "u2", meta: {o: "u2", k: 2}},
           {title: "b", n: 3, code: "c3", secret: 33, owner: "u2", meta: {o: "u2", k: 3}},
           {title: "c", n: 4, code: "c4", secret: 44, owner: "u3", meta: {o: "u3", k: 4}}"#,
        r#"{title: "b", n: 2, code: "c2", secret: 95, owner: "u5", meta: {o: "u4", k: 7}},
           {title: "b", n: 3, code: "c3", secret: 95, owner: "u4", meta: null},
           {title: "c", n: 4, code: "c4", owner: "u5", meta: {o: "u5", k: 0}}"#,
    ];
    others.map(|others| {
        let put = format!(
            r#"put notes [{{title: "a", n: 1, code: "c1", secret: 11, owner: "u1", meta: {{o: "u1", k: 1}}}},
                          {others}]"#
        );
        let setup = [
            "create collection notes (title text @text, n int, code text @unique, secret int, \
             owner text, meta json)",
            "create collection kids (note int @hash, w text)",
            &put,
            r#"put kids [{note: 1, w: "a"}, {note: 2, w: "b"}, {note: 3, w: "x"}]"#,
        ];
        let n = start_with(NOTES, &setup, false);
        let token = n.token(&format!(r#"{{"sub":"u1","role":"{role}"}}"#));
        (n, token)
    })
}

/// What the two of [`twins`] answer, alike: a token that can tell one from the
/// other is told of what it is not shown.
fn alike(twins: &[(Node, String); 2], ask: &dyn Fn(&Node, &str) -> (u16, String)) -> (u16, String) {
    let [a, b] = twins.each_ref().map(|(n, t)| ask(n, t));
    assert_eq!(a, b);
    a
}

/// `sql` as a line of a `/batch`.
fn line(sql: &str, params: &str) -> String {
    let mut line = String::from("{\"query\":");
    fennec_core::json::escape_into(&mut line, sql);
    line.push_str(&format!(",\"params\":[{params}]}}\n"));
    line
}

/// A rule is asked of the fields of a row, never of a column that has a
/// field's name: `select 'u1' as owner, secret` was asked `owner = $jwt.sub` of
/// the text beside it, and answered every note's secret; `title as owner`
/// withheld the reader's own by it.
#[test]
fn a_rule_is_asked_of_no_column_the_list_makes_under_its_field_s_name() {
    let by_owner = twins("reader");
    let by_path = twins("path");
    let rows = |made: [&str; 4]| {
        let row = |(made, secret): (&str, &str)| format!(r#"{{{made},"secret":{secret}}}"#);
        let of = made.into_iter().zip(["11", "null", "null", "null"]);
        format!("[{}]", of.map(row).collect::<Vec<_>>().join(","))
    };
    let one = |made: &str| rows([made; 4]);
    let titles = |name: &str| {
        let made = ["a", "b", "b", "c"].map(|t| format!(r#""{name}":"{t}""#));
        rows(made.each_ref().map(|m| m.as_str()))
    };
    for (twins, sql, params, is) in [
        (
            &by_owner,
            "get notes select 'u1' as owner, secret order id",
            "",
            one(r#""owner":"u1""#),
        ),
        (
            &by_owner,
            "select 'u1' as owner, secret from notes order by id",
            "",
            one(r#""owner":"u1""#),
        ),
        (
            &by_owner,
            "select $1 as owner, secret from notes order by id",
            r#""u1""#,
            one(r#""owner":"u1""#),
        ),
        // The reader's own by a field the token may write.
        (
            &by_owner,
            "get notes select title as owner, secret order id",
            "",
            titles("owner"),
        ),
        (
            &by_owner,
            "select lower(title) as owner, secret from notes order by owner, id",
            "",
            titles("owner"),
        ),
        // A path's field, given to a text, to a title and to an object.
        (
            &by_path,
            "get notes select title as meta, secret order id",
            "",
            titles("meta"),
        ),
        (
            &by_path,
            "get notes select {o: 'u1'} as meta, secret order id",
            "",
            one(r#""meta":{"o":"u1"}"#),
        ),
        (
            &by_path,
            "select $1 as meta, secret from notes order by id",
            r#"{"o":"u1"}"#,
            one(r#""meta":{"o":"u1"}"#),
        ),
    ] {
        let query = |n: &Node, t: &str| n.query(t, sql, params);
        assert_eq!(alike(twins, &query), (200, is.clone()), "{sql}");
        let batch = |n: &Node, t: &str| n.call(t, "POST", "/batch", &line(sql, params));
        let (status, body) = alike(twins, &batch);
        assert!(status == 200 && body.contains(&is), "{sql}: {body}");
    }
    for (name, twins) in [("owner", &by_owner), ("meta", &by_path)] {
        // Over a JOIN, whose rows hold the first table's columns by name.
        let join = format!(
            "select 'u1' as {name}, n.secret, k.w from notes n join kids k on k.note = n.id \
             order by n.id"
        );
        let row = |w, s| format!(r#"{{"{name}":"u1","secret":{s},"w":"{w}"}}"#);
        assert_eq!(
            alike(twins, &|n, t| n.query(t, &join, "")),
            (
                200,
                format!(
                    "[{},{},{}]",
                    row("a", "11"),
                    row("b", "null"),
                    row("x", "null")
                )
            )
        );
        // Over REST, and a highlight and an order beside it.
        let target = format!("/notes?select=id,upper(title)%20as%20{name},secret&order=n.desc");
        let (status, body) = alike(twins, &|n, t| n.call(t, "GET", &target, ""));
        assert_eq!(status, 200, "{body}");
        let rows = rows_of(&body);
        assert_eq!(ids(&rows), [4, 3, 2, 1]);
        assert_eq!(get(&rows[3], "secret"), &Value::Int(11), "{body}");
        assert_eq!(get(&rows[2], "secret"), &Value::Null, "{body}");
        let sql =
            format!("get notes select 'u1' as {name}, highlight(title), secret match title 'a'");
        let (status, body) = alike(twins, &|n, t| n.query(t, &sql, ""));
        assert!(status == 200 && body.contains(r#""secret":11"#), "{body}");
    }
    // A stream's list names fields, and makes no column.
    let target = "/notes/changes?select=title%20as%20owner,secret";
    let (status, body) = alike(&by_owner, &|n, t| n.call(t, "GET", target, ""));
    assert_eq!(status, 404, "{body}");
}

/// A name of a list that folds its rows is a column's only where the engine
/// reads the column: a group's key by its whole name, and a name a `having`
/// writes by itself. In an aggregate and in any other key it is the rows'
/// field, held as one, in the words a field there is not is refused in.
#[test]
fn a_column_s_name_opens_no_field_a_group_reads() {
    let reader = twins("reader");
    for sql in [
        // The label a having names, beside the field its aggregate folds.
        "get notes select id, count(*) as F group id having max(F) > 30",
        "select id, count(*) as F from notes group by id having max(F) > 30",
        "get notes select title, count(*) as F group title having F > 0 and max(F) > 30",
        "get notes select title, count(*) as F group title having count(distinct F) > 1",
        "get notes select title, count(*) as F group title having first(n by F) > 1",
        "get notes select title, count(*) as F group title \
         having case when min(F) > 30 then true else false end",
        "select n.title, count(*) as F from notes n join kids k on k.id = n.id \
         group by n.title having max(n.F) > 30",
        "get kids lookup notes on id = note select count(*) as F, title group title \
         having max(F) > 30",
        "get kids where w in (get notes select title group title having max(F) > 30)",
        // A key that is worked out, or a path into the label's field.
        "get notes select count(*) as F, title group title, F + 0",
        "select count(*) as F, title from notes group by title, F + 0",
        "get notes select count(*) as F, title group title, F = 22",
        "get notes select count(*) as F, title group title, F.k",
        "select n.title, count(*) as F from notes n join kids k on k.id = n.id \
         group by n.title, n.F + 0",
        "get kids lookup notes on id = note select count(*) as F group title, F + 0",
        "get notes select title group title, coalesce(F, 0)",
    ] {
        let of = |name: &str| {
            let sql = sql.replace('F', name);
            let (status, body) = alike(&reader, &|n, t| n.query(t, &sql, ""));
            assert_eq!(status, 403, "{sql}: {body}");
            body.replace(&format!("`{name}`"), "`F`")
        };
        assert!(of("secret").contains("on some rows alone"), "{sql}");
        // No rule shows it, and no field has the name.
        assert_eq!(of("owner"), of("nosuch"), "{sql}");
    }
    for target in [
        "/notes?select=count(*)%20as%20F,title&group=title,F%2B0",
        "/notes?select=count(*)%20as%20F&group=F.k",
        "/kids?lookup=notes&notes.on=id&notes.parent=note&notes.select=count(*)%20as%20F\
         &notes.group=F%2B0",
    ] {
        let of = |name: &str| {
            let target = target.replace('F', name);
            let (status, body) = alike(&reader, &|n, t| n.call(t, "GET", &target, ""));
            assert_eq!(status, 403, "{target}: {body}");
            body.replace(&format!("`{name}`"), "`F`")
        };
        assert!(of("secret").contains("on some rows alone"), "{target}");
        assert_eq!(of("owner"), of("nosuch"), "{target}");
    }
    // What reads the column is answered as any policy answers it, whatever
    // field has its name.
    for (sql, is) in [
        (
            "get notes select title, count(*) as F group title having F > 1",
            r#"[{"title":"b","F":2}]"#,
        ),
        (
            "select title, count(*) as F from notes group by title order by F desc, title limit 1",
            r#"[{"title":"b","F":2}]"#,
        ),
        (
            "get notes select upper(title) as F, max(n) as m group F having F > 'A' order F desc",
            r#"[{"F":"C","m":4},{"F":"B","m":3}]"#,
        ),
        (
            "select upper(title) as F, count(*) as c from notes group by 1 having F = 'B'",
            r#"[{"F":"B","c":2}]"#,
        ),
        (
            "select title as F, count(*) as c from notes group by F having max(n) > 3",
            r#"[{"F":"c","c":1}]"#,
        ),
        (
            "select distinct upper(title) as F from notes order by F desc limit 1",
            r#"[{"F":"C"}]"#,
        ),
        (
            "get kids select w order id limit 1 lookup notes on id = note \
             select upper(title) as F, count(*) as c group F",
            r#"[{"w":"a","notes":[{"F":"A","c":1}]}]"#,
        ),
    ] {
        for name in ["secret", "owner", "meta", "nosuch", "x"] {
            let sql = sql.replace('F', name);
            let answer = alike(&reader, &|n, t| n.query(t, &sql, ""));
            let is = is.replace(r#""F""#, &format!(r#""{name}""#));
            assert_eq!(answer, (200, is), "{sql}");
        }
    }
}

/// A `set` naming a field its row withholds is judged as one that changes it,
/// whatever the row holds. Judged by the fields that differ, a guess that was
/// right was answered 200 and one that was wrong 403; and a path into one failed
/// by the kind of what it met, before any rule was asked.
#[test]
fn a_set_guesses_at_nothing_its_row_withholds() {
    let writer = twins("writer");
    let refused = |field: &str| {
        format!(r#"{{"error":"this token may not change {field} of that row of `notes`"}}"#)
    };
    for (sql, field) in [
        ("set notes {secret: 22} where n = 2", "`secret`"),
        ("update notes set secret = 22 where n = 2", "`secret`"),
        ("set notes {secret: null} where n = 4", "`secret`"),
        ("set notes {owner: 'u2'} where n = 2", "`owner`"),
        (
            "set notes {title: 'x', owner: 'u2'} where n = 2",
            "`title`, `owner`",
        ),
        ("set notes {meta: {k: 3, o: 'u2'}} where n = 3", "`meta`"),
        ("set notes {meta: null} where n = 3", "`meta`"),
        ("set notes {meta.k: 3} where n = 3", "`meta`"),
        // `k` is an int of the one note, and of the other nothing.
        ("set notes {meta.k.x: 1} where n = 3", "`meta`"),
        ("set notes {title: 'x', meta.k.x: 1} where n = 3", "`meta`"),
        (
            "put notes {code: 'c2'} if absent else set {secret: 22}",
            "`secret`",
        ),
        (
            "put notes {code: 'c3'} if absent else set {meta.k.x: 1}",
            "`meta`",
        ),
    ] {
        let answer = alike(&writer, &|n, t| n.query(t, sql, ""));
        assert_eq!(answer, (403, refused(field)), "{sql}");
        let batch = |n: &Node, t: &str| n.call(t, "POST", "/batch", &line(sql, ""));
        let (status, body) = alike(&writer, &batch);
        assert!(status == 403 && body.contains(field), "{sql}: {body}");
    }
    for target in ["/notes/2", "/notes?n=eq.2"] {
        let answer = alike(&writer, &|n, t| {
            n.call(t, "PATCH", target, r#"{"secret":22}"#)
        });
        assert_eq!(answer, (403, refused("`secret`")), "{target}");
    }
    // The token's own note, shown whole, is written as it was: a value it holds
    // changes nothing, and a path is refused by what it meets there.
    let set = (200, r#"{"affected":1}"#);
    let held = r#"{"error":"`meta.k` holds int, not an object: `meta.k.x` cannot be set in it"}"#;
    for (sql, is) in [
        ("set notes {secret: 11} where n = 1", set),
        (
            "set notes {title: 'a', secret: 12, meta.k: 1} where n = 1",
            set,
        ),
        ("put notes {code: 'c1'} if absent else set {meta.k: 1}", set),
        ("set notes {meta.k.x: 1} where n = 1", (400, held)),
    ] {
        let (status, body) = alike(&writer, &|n, t| n.query(t, sql, ""));
        assert_eq!((status, body.as_str()), is, "{sql}");
    }
}

/// An inner `get`'s one column is a field only where the list reads one: under
/// a field's name, what it works out lost the rows that do not show that field,
/// and was refused under the name of one no rule shows.
#[test]
fn an_inner_get_lists_what_it_works_out_under_any_name() {
    let reader = twins("reader");
    for name in ["title", "secret", "owner", "meta", "nosuch", "x"] {
        for list in ["title", "lower(title)", "coalesce(title, 'z')"] {
            let sql = format!("get kids select id where w in (get notes select {list} as {name})");
            let answer = alike(&reader, &|n, t| n.query(t, &sql, ""));
            assert_eq!(answer, (200, r#"[{"id":1},{"id":2}]"#.into()), "{sql}");
        }
    }
    // What it reads is held where it reads it, whatever it is called.
    let sql = "get kids select id where note in (get notes select secret - 10 as title)";
    let answer = alike(&reader, &|n, t| n.query(t, sql, ""));
    assert_eq!(answer, (200, r#"[{"id":1}]"#.into()));
    for (n, t) in &reader {
        let sql = "get kids where w in (get notes select owner as title)";
        assert!(n.refused(t, sql, "").contains("may not read `owner`"));
    }
}

/// A field may have the very name a highlight's column has: the list's first
/// column of it is the highlight, and the field's is held as any is.
#[test]
fn a_field_called_as_a_highlight_is_withheld_as_any_field_is() {
    let n = start_with(
        "notes read(title) for reader\nnotes read for whole\n",
        &[
            r#"create collection notes ("highlight(title)" text, title text @text)"#,
            r#"put notes [{"highlight(title)": "hidden", title: "a b"}]"#,
        ],
        false,
    );
    let sql = "get notes select *, highlight(title) match title 'b'";
    let whole = n.token(r#"{"sub":"u1","role":"whole"}"#);
    let (status, body) = n.query(&whole, sql, "");
    assert!(status == 200 && body.contains("hidden"), "{body}");
    let reader = n.token(r#"{"sub":"u1","role":"reader"}"#);
    let (status, body) = n.query(&reader, sql, "");
    assert_eq!(status, 200, "{body}");
    assert!(body.contains(r#""highlight(title)":[[2,3]]"#), "{body}");
    assert!(!body.contains("hidden"), "{body}");
}

/// `of` each number below `n`, a comma between them.
fn listed(n: usize, of: &dyn Fn(usize) -> String) -> String {
    (0..n).map(of).collect::<Vec<_>>().join(", ")
}

/// `of` each number of `at`, `by` between them, no deeper than an expression
/// may be.
fn joined(at: std::ops::Range<usize>, by: &str, of: &dyn Fn(usize) -> String) -> String {
    if at.len() <= 32 {
        return at.map(of).collect::<Vec<_>>().join(by);
    }
    let half = at.start + at.len() / 2;
    let [a, b] = [at.start..half, half..at.end].map(|at| joined(at, by, of));
    format!("({a}){by}({b})")
}

/// Past 32 a list's names are looked up and no longer looked through, and what
/// a rule is asked of them is the same on both sides of it.
#[test]
fn a_long_list_is_held_as_a_short_one_is() {
    let reader = twins("reader");
    let whole = reader
        .each_ref()
        .map(|(n, _)| n.token(r#"{"sub":"u1","role":"whole"}"#));
    let n = start();
    let courier = n.courier();
    for many in [1, 31, 32, 33, 34, 80] {
        let last = many - 1;
        // Columns the list makes, under names of fields the rules read or keep.
        let made = listed(many, &|i| format!("n + {i} as c{i}"));
        for sql in [
            format!("get notes select {made}, 'u1' as owner, secret"),
            format!("get notes select 'u1' as owner, secret, {made}"),
            format!("get notes select secret, {made}, {{o: 'u1'}} as meta, 'u1' as owner"),
        ] {
            let (status, body) = alike(&reader, &|n, t| n.query(t, &sql, ""));
            assert_eq!(status, 200, "{sql}: {body}");
            let shown = |is: &str| body.matches(&format!("\"secret\":{is}")).count();
            assert_eq!((shown("11"), shown("null")), (1, 3), "{sql}: {body}");
        }
        let sql = format!("get notes select {made}, title as secret where n = 2");
        let (status, body) = alike(&reader, &|n, t| n.query(t, &sql, ""));
        assert!(status == 200 && body.contains(r#""secret":"b""#), "{body}");
        // Groups, whose names are the list's columns or the rows' fields.
        let folds = listed(many, &|i| format!("count(*) as c{i}"));
        let keys = listed(many, &|i| format!("title as c{i}"));
        let by = listed(many, &|i| format!("c{i}"));
        let sum = "count(*) as secret";
        for sql in [
            format!("get notes select {folds}, {sum}, title group title having c{last} > 1 and secret > 1"),
            format!("get notes select {folds}, {sum}, title group title order c{last} desc, secret, {by}"),
            format!("get notes select {keys}, {sum} group {by} order c{last} desc, secret, {by}"),
        ] {
            let answer = alike(&reader, &|n, t| n.query(t, &sql, ""));
            assert_eq!(answer, reader[0].0.query(&whole[0], &sql, ""), "{sql}");
            assert_eq!(answer.0, 200, "{sql}: {}", answer.1);
        }
        for (sql, what) in [
            (
                format!(
                    "get notes select {folds}, {sum}, title group title having max(secret) > 30"
                ),
                "a `having` over it",
            ),
            (
                format!("get notes select {keys}, {sum} group {by}, secret + 0"),
                "a `group` by it",
            ),
        ] {
            let (status, body) = alike(&reader, &|n, t| n.query(t, &sql, ""));
            assert!(status == 403 && body.contains(what), "{sql}: {body}");
        }
        // A `where` that holds a rule's filter lets as many read what it shows.
        let terms = joined(0..many, " and ", &|i| format!("dropoff != 'x{i}'"));
        let doors = listed(many, &|i| format!("coalesce(dropoff, '{i}') as c{i}"));
        let sql = format!(
            "get orders where courier = 'c1' and ({terms}) select id, {doors} order dropoff"
        );
        let rows = n.rows(&courier, &sql, "");
        assert_eq!(ids(&rows), [3], "{sql}");
        assert_eq!(text(get(&rows[0], &format!("c{last}"))), Some("D3"));
        // And no other row is one of them, whatever else the `where` names.
        let sql = format!("get orders where {terms} select id, {doors} order dropoff");
        assert!(n.refused(&courier, &sql, "").contains("an `order` by it"));
    }
    // A `set` of more fields than are looked through, each one its row withholds.
    let fields = |of: &dyn Fn(usize) -> String| listed(40, of);
    let n = start_with(
        "wide read(title) for u\nwide read where owner = $jwt.sub for u\n\
         wide update(title) for u\nwide update where owner = $jwt.sub for u\n",
        &[
            &format!(
                "create collection wide (title text, owner text, {})",
                fields(&|i| format!("f{i} int"))
            ),
            &format!(
                "put wide [{{owner: 'u2', {}}}]",
                fields(&|i| format!("f{i}: {i}"))
            ),
        ],
        false,
    );
    let t = n.token(r#"{"sub":"u1","role":"u"}"#);
    let set = |by: usize| {
        let sql = format!(
            "set wide {{{}}} where id = 1",
            fields(&|i| format!("f{i}: {}", i + by))
        );
        n.refused(&t, &sql, "")
    };
    assert_eq!(set(0), set(1));
    assert!(
        set(0).contains("`f0`, `f1`") && set(0).contains("`f39` of that row"),
        "{}",
        set(0)
    );
}

/// A statement names what its text has room for, 30 000 columns, keys and terms
/// in 500 KB, and a token whose rules name fields has each asked of them: once,
/// and not beside every other, which took a server's thread up to 4.6 s in
/// 1.0.0-rc.1, where a token without such rules had its answer in a tenth of one.
#[test]
fn a_statement_of_many_names_is_no_work_for_a_thread() {
    const MANY: usize = 16_000;
    let n = start_with(
        "notes read(title, n)                       for lists\n\
         notes read          where owner = $jwt.sub for lists\n\
         notes read          where owner = $jwt.sub for plain\n",
        &[
            "create collection notes (title text, n int, secret int, owner text)",
            r#"put notes [{title: "a", n: 1, secret: 11, owner: "u1"}, {title: "b", n: 2, secret: 22}]"#,
        ],
        false,
    );
    let [lists, plain] =
        ["lists", "plain"].map(|role| n.token(&format!(r#"{{"sub":"u1","role":"{role}"}}"#)));
    let many = |of: &dyn Fn(usize) -> String| listed(MANY, of);
    let all = |by: &str, of: &dyn Fn(usize) -> String| joined(0..MANY, by, of);
    let last = format!("c{}", MANY - 1);
    for sql in [
        // The columns the list makes, the groups' among them, what the `where`
        // holds and the fields it lets the level read.
        format!(
            "get notes select secret, {}",
            many(&|i| format!("title as c{i}"))
        ),
        format!(
            "get notes select {} group title order {}",
            many(&|i| format!("count(*) as c{i}")),
            many(&|_| last.clone())
        ),
        format!(
            "get notes where {}",
            all(" and ", &|i| format!("secret != {i}"))
        ),
        format!(
            "get notes where owner = 'u1' and {} > 0",
            all(" + ", &|i| format!("x{i}"))
        ),
    ] {
        let took = |token: &str| {
            let from = Instant::now();
            n.query(token, &sql, "");
            from.elapsed()
        };
        let long = 10 * took(&plain) + Duration::from_secs(2);
        let took = took(&lists);
        assert!(
            took < long,
            "{}..: {took:?}, where ten times what it takes without field lists and two \
             seconds are {long:?}",
            &sql[..48]
        );
    }
}

/// Statements over the notes of [`twins`], their columns called by the notes'
/// own fields oftener than anyone would.
struct Draw {
    seed: u64,
    /// What stands before a field's name: `n.` in a JOIN.
    of: &'static str,
}

impl Draw {
    fn below(&mut self, n: usize) -> usize {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        (self.seed % n as u64) as usize
    }

    fn one<'a>(&mut self, of: &[&'a str]) -> &'a str {
        of[self.below(of.len())]
    }

    fn int(&mut self) -> String {
        let f = self.one(&["n", "n", "n", "secret", "secret", "meta.k", "nosuch"]);
        format!("{}{f}", self.of)
    }

    fn text(&mut self) -> String {
        let f = self.one(&["title", "title", "title", "owner", "meta.o"]);
        format!("{}{f}", self.of)
    }

    /// A value a row works out, a field's as often as not.
    fn value(&mut self) -> String {
        let (n, t) = (self.int(), self.text());
        match self.below(9) {
            0 | 1 => t,
            2 => n,
            3 => format!("{n} + 1"),
            4 => format!("upper({t})"),
            5 => "'u1'".into(),
            6 => "{o: 'u1'}".into(),
            7 => format!("coalesce({n}, 0)"),
            _ => format!("case when {} then 1 else 0 end", self.test()),
        }
    }

    fn test(&mut self) -> String {
        let (n, t) = (self.int(), self.text());
        let k = [1, 2, 11, 30][self.below(4)];
        match self.below(6) {
            0 => format!("{n} > {k}"),
            1 => format!("{t} = 'u1'"),
            2 => format!("{t} in ('u2', 'b')"),
            3 => format!("not ({n} > {k})"),
            4 => format!("{t} is null"),
            _ => format!("{n} > {k} and {t} != 'u1'"),
        }
    }

    fn fold(&mut self) -> String {
        let (n, t) = (self.int(), self.text());
        match self.below(6) {
            0 | 1 => "count(*)".into(),
            2 => format!("max({n})"),
            3 => format!("count(distinct {t})"),
            4 => format!("sum({n})"),
            _ => format!("max({t})"),
        }
    }

    /// A name for a column, none of those `had`.
    fn name(&mut self, had: &mut Vec<String>) -> String {
        let name = self.one(&[
            "owner", "owner", "secret", "secret", "meta", "title", "n", "x",
        ]);
        let name = match had.iter().any(|h| h == name) {
            true => format!("y{}", had.len()),
            false => name.to_string(),
        };
        had.push(name.clone());
        name
    }

    /// A list of rows: fields as they are, and what is worked out of them.
    fn rows(&mut self, had: &mut Vec<String>) -> String {
        let mut list = Vec::new();
        for _ in 0..1 + self.below(3) {
            let f = self.one(&["title", "secret", "secret", "n", "id"]);
            if self.below(2) == 0 && !had.iter().any(|h| h == f) {
                had.push(f.to_string());
                list.push(format!("{}{f}", self.of));
            } else {
                let value = self.value();
                list.push(format!("{value} as {}", self.name(had)));
            }
        }
        list.join(", ")
    }

    /// A list that folds, its keys, and what is asked of its groups.
    fn groups(&mut self, order: &str) -> (String, String) {
        let mut had = Vec::new();
        let (mut list, mut keys) = (Vec::new(), Vec::new());
        for _ in 0..1 + self.below(2) {
            // A key of the list, by the name the list gives it, or by its own.
            let key = match self.below(3) {
                0 => format!("{} + 0", self.int()),
                _ => self.text(),
            };
            let name = self.name(&mut had);
            keys.push(name.clone());
            list.push(format!("{key} as {name}"));
        }
        for _ in 0..1 + self.below(2) {
            list.push(format!("{} as {}", self.fold(), self.name(&mut had)));
        }
        // A column's name again, and the rows' field of that name.
        let again = had[self.below(had.len())].clone();
        let field = format!("{}{again}", self.of);
        if self.below(2) == 0 {
            let key = match self.below(4) {
                0 => format!("{} + 0", self.int()),
                1 => format!("coalesce({}, '')", self.text()),
                2 => format!("{field} + 0"),
                _ => self.text(),
            };
            keys.push(key);
        }
        let mut rest = format!("{order} {}", keys.join(", "));
        match self.below(5) {
            0 => rest.push_str(&format!(" having {again} > 1")),
            1 => rest.push_str(&format!(" having {} > {}", self.fold(), self.below(40))),
            2 => rest.push_str(&format!(" having max({field}) > {}", self.below(40))),
            3 => {
                let (a, b) = (self.fold(), self.fold());
                rest.push_str(&format!(" having coalesce({a}, 0) > 1 or {b} is null"))
            }
            _ => {}
        }
        if self.below(2) == 0 {
            let column = self.below(had.len());
            let by = if order == "group by" { "by " } else { "" };
            rest.push_str(&format!(" order {by}{}", had[column]));
        }
        (list.join(", "), rest)
    }

    fn filter(&mut self) -> String {
        match self.below(3) {
            0 => format!(" where {}", self.test()),
            _ => String::new(),
        }
    }

    fn statement(&mut self) -> String {
        self.of = "";
        let mut had = Vec::new();
        match self.below(9) {
            0 | 1 => {
                let (list, filter) = (self.rows(&mut had), self.filter());
                format!("get notes select {list}{filter} order id")
            }
            2 => {
                let (list, filter) = (self.rows(&mut had), self.filter());
                let column = self.below(had.len());
                let key = self
                    .one(&[&had[column], "n", "secret + 0", "n desc"])
                    .to_string();
                format!("select {list} from notes{filter} order by {key}, id limit 3")
            }
            3 => {
                self.of = "n.";
                let (list, filter) = (self.rows(&mut had), self.filter());
                format!(
                    "select {list}, k.w from notes n join kids k on k.note = n.id{filter} \
                     order by n.id"
                )
            }
            4 => {
                let ((list, rest), filter) = (self.groups("group"), self.filter());
                format!("get notes select {list}{filter} {rest}")
            }
            5 => {
                let ((list, rest), filter) = (self.groups("group by"), self.filter());
                format!("select {list} from notes{filter} {rest}")
            }
            6 => {
                let (list, rest) = self.groups("group");
                format!("get kids lookup notes on id = note select {list} {rest}")
            }
            7 => {
                let (value, filter) = (self.value(), self.filter());
                let (name, side) = (self.name(&mut had), self.one(&["w", "note"]));
                format!("get kids where {side} in (get notes select {value} as {name}{filter})")
            }
            _ => {
                let back = self.one(&["title, secret", "*", "id, n", "secret", "title, owner"]);
                let set = self.one(&[
                    "title: title",
                    "secret: 22",
                    "secret: null",
                    "owner: 'u2'",
                    "meta: null",
                    "meta.k: 3",
                    "meta.k.x: 1",
                ]);
                let test = match self.below(2) {
                    0 => format!("n = {}", 1 + self.below(4)),
                    _ => self.test(),
                };
                format!("set notes {{{set}}} where {test} returning {back}")
            }
        }
    }
}

/// Drawn statements tell two files alike but for what the token is not shown
/// apart by nothing, whatever their columns are called; and a token whose
/// rules list its fields but keep none from it is answered, where it is not
/// refused, what one with no field lists is. Each draw stands by its seed.
#[test]
fn drawn_statements_tell_nothing_of_what_a_token_is_not_shown() {
    let of = ["reader", "path", "writer"].map(twins);
    let [(shown, whole), _] = twins("whole");
    let lists =
        ["lister", "either"].map(|role| shown.token(&format!(r#"{{"sub":"u1","role":"{role}"}}"#)));
    let (mut answered, mut refused) = (0, 0);
    for i in 1..=900u64 {
        let mut draw = Draw {
            seed: i.wrapping_mul(0x9E37_79B9_7F4A_7C15),
            of: "",
        };
        let sql = draw.statement();
        for twins in &of {
            let [a, b] = twins.each_ref().map(|(n, t)| n.query(t, &sql, ""));
            assert_eq!(a, b, "draw {i}: {sql}");
            answered += (a.0 == 200) as usize;
            refused += (a.0 == 403) as usize;
        }
        let is = shown.query(&whole, &sql, "");
        for t in &lists {
            let said = shown.query(t, &sql, "");
            assert!(
                said == is || said.0 == 403,
                "draw {i}: {sql}: {said:?}, {is:?}"
            );
        }
    }
    // Enough of both to say something.
    assert!(answered > 200 && refused > 100, "{answered}, {refused}");
}

/// What a withheld field may be, by its name in [`HIDDEN`], and a name no
/// collection of theirs has.
const KINDS: [&str; 13] = [
    "fi", "ff", "fb", "ft", "fh", "fs", "fl", "fj", "fv", "fg", "fw", "fn", "nosuch",
];

const HIDDEN: &str = "fi int @sorted, ff float, fb bool, ft text @text, fh text @hash, \
                      fs timestamp, fl [text], fj json, fv vector<2>, fg geo, fw sparse<8>, \
                      fn text nocase";

/// Every request of a token that names a field its rules withhold is answered
/// one 403, whatever the field holds or whether it is there: as a statement
/// naming it is. The route read a value by its field's type before the rules
/// were asked, so `?salary=eq.x` was told "an integer", `?tags=eq.x` "a list",
/// `?meta.k=eq.1` that it held json, and `?nosuch=eq.1` that it was not there.
#[test]
fn a_rest_request_tells_nothing_of_a_field_it_may_not_read() {
    let policy = "docs read(id, title) for reader\n\
                  docs insert,update(title),delete for reader\n\
                  kids read(id, doc) for reader\n\
                  docs insert for log\n\
                  docs read for whole\n";
    let setup = [
        format!("create collection docs (title text, {HIDDEN})"),
        format!("create collection kids (doc int @hash, {HIDDEN})"),
        "insert docs [{title: 'a', fi: 5, fj: {k: 1}}, {title: 'b'}]".into(),
        "insert kids {doc: 1, fi: 5}".into(),
    ];
    let setup: Vec<&str> = setup.iter().map(String::as_str).collect();
    let n = start_with(policy, &setup, false);
    let reader = n.token(r#"{"sub":"r","role":"reader"}"#);
    // Asked of a field of each type and of none, `{}` its name.
    let one = |token: &str, method: &str, target: &str, body: &str, says: &str| {
        for name in KINDS {
            let (t, b) = (target.replace("{}", name), body.replace("{}", name));
            let (status, out) = n.call(token, method, &t, &b);
            assert_eq!(status, 403, "{method} {t} {b}: {out}");
            let told = format!(r#"{{"error":"{}"}}"#, says.replace("{}", name));
            assert_eq!(out, told, "{method} {t} {b}");
        }
    };
    let (docs, kids) = (
        "this token may not read `{}` of `docs`",
        "this token may not read `{}` of `kids`",
    );
    let level = "/docs?lookup=kids&kids.on=doc";
    for op in [
        "eq.5",
        "eq.x",
        "x",
        "gt.x",
        "has.x",
        "like.x%25",
        "contains.x",
        "is.null",
        "is.x",
        "in.(5)",
        "in.5",
        "not.eq.x",
        "not.x",
        "fts.x",
        "eq.1e999",
        "eq.",
    ] {
        one(&reader, "GET", &format!("/docs?{{}}={op}"), "", docs);
        one(&reader, "GET", &format!("/docs?{{}}.k={op}"), "", docs);
        one(
            &reader,
            "GET",
            &format!("/docs/changes?{{}}={op}"),
            "",
            docs,
        );
        one(&reader, "GET", &format!("{level}&kids.{{}}={op}"), "", kids);
        one(&reader, "DELETE", &format!("/docs?{{}}={op}"), "", docs);
        let title = r#"{"title":"z"}"#;
        one(&reader, "PATCH", &format!("/docs?{{}}={op}"), title, docs);
    }
    for clause in [
        "order={}",
        "order={}.desc",
        "order={}.k",
        "order={}.zz",
        "order=title,{}.tr",
        "select={}",
        "select=title,{}.k",
        "select=sum({})",
        "select=lower({})%20as%20x",
        "select=title%20as%20{}&order={}.k",
        "select=highlight({})",
        "facet={}",
        "facet={}.k",
        "facet={}%20ranges%20[1,2]",
        "group={}&select=count(*)",
        "group={}.k&select={}.k,count(*)",
        "group=title&select=title,count(*)&order={}",
        "where={}%20=%205",
        "where={}%20=%20'x'",
        "where={}%20has%20'x'",
        "where={}.k%20=%201",
        "where={}%20in%20[1]",
        "where=title%20=%20'a'%20or%20{}%20>%20'x'",
        "where=coalesce({},%20'0')%20=%205",
        "where=coalesce({},%20'0')",
        "select=least({},%205)%20as%20x",
        "select=max(coalesce({},%20'0'))%20as%20x",
        "limit=x&{}=eq.5",
        "title=has.x&{}=eq.5",
        "{}=eq.5&count=perhaps",
    ] {
        one(&reader, "GET", &format!("/docs?{clause}"), "", docs);
    }
    for clause in [
        "kids.on={}",
        "kids.on=doc,{}&kids.parent=id,title",
        "kids.on=doc&kids.select={}",
        "kids.on=doc&kids.select={}.k",
        "kids.on=doc&kids.select=sum({})",
        "kids.on=doc&kids.group={}&kids.select=count(*)",
        "kids.on=doc&kids.order={}",
        "kids.on=doc&kids.order={}.k",
        "kids.on=doc&kids.where={}%20=%20'x'",
        "kids.{}=eq.x",
    ] {
        one(
            &reader,
            "GET",
            &format!("/docs?lookup=kids&{clause}"),
            "",
            kids,
        );
    }
    one(
        &reader,
        "GET",
        &format!("{level}&kids.parent={{}}"),
        "",
        docs,
    );
    for clause in [
        "select={}",
        "select=title,{}.k",
        "where={}%20=%20'x'",
        "where=false&select={}",
    ] {
        one(&reader, "GET", &format!("/docs/changes?{clause}"), "", docs);
    }
    for body in [
        r#"{"vector":[1,2],"field":"{}"}"#,
        r#"{"vector":"x","field":"{}"}"#,
        r#"{"vector":[1],"field":"{}","limit":"x"}"#,
        r#"{"vector":[1,2],"field":"{}","match":"a","match_field":"title"}"#,
        r#"{"vector":[1,2],"field":"title","match":"a","match_field":"{}"}"#,
        r#"{"vector":[1,2],"field":"title","select":["id","{}"]}"#,
        r#"{"vector":[1,2],"field":"title","select":["{}.k"]}"#,
        r#"{"vector":[1,2],"field":"title","where":"{} = 'x'"}"#,
    ] {
        one(&reader, "POST", "/docs/near", body, docs);
    }
    let title = r#"{"title":"z"}"#;
    one(&reader, "POST", "/docs?returning={}", title, docs);
    one(&reader, "POST", "/docs?returning=id,{}.k", title, docs);
    // What a write sets is held to the fields its rules let it change.
    for (body, says) in [
        (r#"{"{}":5}"#, "`{}`"),
        (r#"{"{}":"x"}"#, "`{}`"),
        (r#"{"title":"z","{}":[1]}"#, "`{}`"),
        (r#"{"{}.k":5}"#, "`{}.k`"),
    ] {
        let says = format!("this token may not change {says} in `docs`");
        one(&reader, "PATCH", "/docs?title=eq.a", body, &says);
        one(&reader, "PATCH", "/docs/1", body, &says);
    }
    // A key names a column of the list, by the name it is given there:
    // answered alike too, a field of the name there or not.
    for (named, rows) in [
        (
            "/docs?group=title&select=title,count(*)%20as%20{}&order={}.desc,title",
            r#"[{"title":"a","{}":1},{"title":"b","{}":1}]"#,
        ),
        (
            "/docs?select=title%20as%20{}&order={}.desc",
            r#"[{"{}":"b"},{"{}":"a"}]"#,
        ),
        (
            "/docs?order={}&limit=1&select=lower(title)%20as%20{}",
            r#"[{"{}":"a"}]"#,
        ),
    ] {
        for name in KINDS {
            let target = named.replace("{}", name);
            let (status, out) = n.call(&reader, "GET", &target, "");
            assert_eq!(status, 200, "{target}: {out}");
            assert_eq!(out, rows.replace("{}", name), "{target}");
        }
    }
    // One that may not do there what its method does is told that alone.
    let log = n.token(r#"{"sub":"l","role":"log"}"#);
    let (read, update, delete) = (
        "this token may not read `docs`",
        "this token may not update rows of `docs`",
        "this token may not delete rows of `docs`",
    );
    for clause in ["{}=eq.x", "{}.k=eq.1", "order={}.k", "select={}.k"] {
        one(&log, "GET", &format!("/docs?{clause}"), "", read);
        one(&log, "GET", &format!("/docs/changes?{clause}"), "", read);
    }
    one(&log, "PATCH", "/docs?{}=eq.x", title, update);
    one(&log, "DELETE", "/docs?{}=eq.x", "", delete);
    // A field it is shown is refused for what it is, and a request by its own
    // words, as before; so is every one of a token whose rules list no field.
    for (target, status, says) in [
        ("/docs?title=has.x", 400, "`title` is text, not a list"),
        ("/docs?title=eq.a&order=title.zz", 400, "`zz` in `title.zz`"),
        ("/docs?title=eq.a&limit=x", 400, "`limit` expects a number"),
        (
            "/docs?select=title.k",
            404,
            "field `title.k` in collection `docs`",
        ),
        (
            "/docs?lookup=kids&kids.doc=eq.x&kids.on=doc",
            400,
            "`doc` expects an integer",
        ),
    ] {
        let (got, out) = n.call(&reader, "GET", target, "");
        assert_eq!((got, out.contains(says)), (status, true), "{target}: {out}");
        let (got, out) = n.call(ROOT, "GET", target, "");
        assert_eq!((got, out.contains(says)), (status, true), "{target}: {out}");
    }
    let whole = n.token(r#"{"sub":"w","role":"whole"}"#);
    for (target, status, says) in [
        ("/docs?fi=eq.x", 400, "`fi` expects an integer, got `x`"),
        ("/docs?ft.k=eq.1", 404, "field `ft.k` in collection `docs`"),
        (
            "/docs?nosuch=eq.1",
            404,
            "field `nosuch` in collection `docs`",
        ),
    ] {
        let (got, out) = n.call(&whole, "GET", target, "");
        assert_eq!((got, out.contains(says)), (status, true), "{target}: {out}");
    }
}

/// A head crowded with keys is read once, for its answer and for its refusal,
/// each within this file's client's 5 s: an `order`'s 1 500 columns, each
/// looked for in a list read again until the request's budget of values was
/// spent and the next was "not found", and a level's 5 600 `order`s, each
/// asking again whether the level groups, longer than that in a debug build.
/// And a chain the engine never runs is told so before a level's fields are:
/// `kids.parent=title`, a field of the path's collection, was read of `kids`
/// too where the chain names it twice, and told a token whether that has one.
#[test]
fn a_crowded_head_is_read_once() {
    let policy = "docs read(id, title)\nk read(id, doc)\nmore read(id, doc)\n";
    let setup = [
        "create collection docs (title text, n int)",
        "create collection k (doc int @hash)",
        "create collection more (doc int @hash, title text)",
        "insert docs [{title: 'b'}, {title: 'a'}]",
    ];
    let n = start_with(policy, &setup, false);
    let reader = n.token(r#"{"sub":"r"}"#);
    let names: Vec<String> = (0..1500).map(|i| format!("c{i}")).collect();
    let list: String = (names.iter())
        .map(|n| format!(",count(*)%20as%20{n}"))
        .collect();
    let over = format!(
        "/docs?group=title&select=title{list}&order={},title",
        names.join(",")
    );
    for token in [ROOT, &reader] {
        let (status, out) = n.call(token, "GET", &over, "");
        assert_eq!(status, 200, "{}", &out[..out.len().min(200)]);
        assert!(
            out.starts_with(r#"[{"title":"a","c0":1,"c1":1,"#),
            "{}",
            &out[..200]
        );
    }
    let told = |target: &str, why: &str| {
        let (status, out) = n.call(&reader, "GET", target, "");
        assert_eq!((status, out), (400, format!(r#"{{"error":"{why}"}}"#)));
    };
    told(
        &format!("{over}&limit=x"),
        "`limit` expects a number, got `x`",
    );
    let orders = "&k.order=id".repeat(5600);
    told(
        &format!("/docs?lookup=k&k.on=doc{orders}"),
        "`k.order` is given twice: write `k.order=a,b`",
    );
    for kids in ["k", "more"] {
        told(
            &format!("/docs?lookup={kids},{kids}&{kids}.on=doc&{kids}.parent=title"),
            &format!("`{kids}` cannot look itself up: both sides would answer to the same name"),
        );
    }
}

/// `/near` without a `field`, or a `match` without a `match_field`, takes the
/// one the token is shown: picked among all, a withheld one was named to it,
/// or told of as one of several.
#[test]
fn a_near_naming_no_field_picks_among_those_shown() {
    let setup = [
        "create collection a (title text @text, v vector<2> @hnsw, face vector<2> @hnsw, \
         notes text @text)",
        "create collection b (title text, face vector<2> @hnsw)",
        "insert a {title: 'red fox', v: [1, 0], face: [0, 1], notes: 'red'}",
        "insert b {title: 'red', face: [0, 1]}",
    ];
    let n = start_with("a read(title, v)\nb read(title)\n", &setup, false);
    let t = n.token(r#"{"sub":"u"}"#);
    let (status, out) = n.call(&t, "POST", "/a/near", r#"{"vector":[1,0],"match":"red"}"#);
    assert_eq!(status, 200, "{out}");
    assert_eq!(ids(&rows_of(&out)), [1]);
    let (status, out) = n.call(ROOT, "POST", "/a/near", r#"{"vector":[1,0]}"#);
    assert_eq!(
        (status, out.contains("more than one vector field")),
        (400, true),
        "{out}"
    );
    let (status, out) = n.call(&t, "POST", "/b/near", r#"{"vector":[1,0]}"#);
    assert_eq!(status, 400, "{out}");
    assert!(out.contains("collection `b` has no vector field"), "{out}");
}

/// A row shows the fields of the rules admitting it: a ready order its
/// pickup and fee, an order the courier carries everything; `id` always.
/// Without the field lists the courier read every ready order whole --
/// its customer and the door the parcel goes to.
#[test]
fn a_row_shows_the_fields_of_the_rules_admitting_it() {
    let n = start();
    let c = n.courier();
    for sql in [
        "get orders",
        "get orders order id",
        "get orders select id, customer, dropoff, pickup, fee, n, meta",
    ] {
        let rows = n.rows(&c, sql, "");
        assert_eq!(ids(&rows), [1, 2, 3], "{sql}");
        for r in &rows[..2] {
            assert_eq!(text(get(r, "pickup")).map(|p| &p[..1]), Some("P"));
            assert!(matches!(get(r, "fee"), Value::Int(_)), "{sql}: {r:?}");
            for hidden in ["customer", "dropoff", "n", "meta"] {
                assert_eq!(get(r, hidden), &Value::Null, "{sql}: {hidden} of {r:?}");
            }
        }
        assert_eq!(text(get(&rows[2], "dropoff")), Some("D3"), "{sql}");
        assert_eq!(text(get(&rows[2], "customer")), Some("k1"), "{sql}");
    }
    // A path into a field a row does not show is the field's.
    let rows = n.rows(&c, "get orders select id, meta.gate order id", "");
    assert_eq!(get(&rows[0], "meta.gate"), &Value::Null);
    assert_eq!(text(get(&rows[2], "meta.gate")), Some("g3"));
    // A list naming no field the rules read is answered with no more
    // columns than it named: what was read for the rules is taken off.
    let rows = n.rows(&c, "get orders select dropoff where id = 3", "");
    assert_eq!(
        rows,
        vec![Value::object(vec![("dropoff".into(), Value::Text("D3".into()))]).unwrap()]
    );
    let rows = n.rows(&c, "get orders select dropoff where id = 1", "");
    assert_eq!(
        rows,
        vec![Value::object(vec![("dropoff".into(), Value::Null)]).unwrap()]
    );

    // The server's token is held to nothing.
    let rows = n.rows(ROOT, "get orders order id", "");
    assert_eq!(ids(&rows), [1, 2, 3, 4]);
    assert_eq!(text(get(&rows[0], "dropoff")), Some("D1"));
}

/// Two rules admitting a row show both their fields.
#[test]
fn a_row_two_rules_admit_shows_both_their_fields() {
    let n = start();
    let t = n.token(r#"{"sub":"p","role":"pair"}"#);
    let rows = n.rows(&t, "get orders select id, pickup, fee order id", "");
    assert_eq!(ids(&rows), [1, 2, 3]);
    // 1: ready, fee 500 -- the pickup alone.
    assert_eq!(text(get(&rows[0], "pickup")), Some("P1"));
    assert_eq!(get(&rows[0], "fee"), &Value::Null);
    // 2: ready, fee 700 -- both.
    assert_eq!(text(get(&rows[1], "pickup")), Some("P2"));
    assert_eq!(get(&rows[1], "fee"), &Value::Int(700));
    // 3: assigned, fee 900 -- the fee alone.
    assert_eq!(get(&rows[2], "pickup"), &Value::Null);
    assert_eq!(get(&rows[2], "fee"), &Value::Int(900));
}

/// A `where` term over a field a row does not show holds only where it
/// does: asked of a ready order's door, every door answers alike -- none
/// matches, and none fails to under `not` -- so no value is told from
/// another. Unguarded, `dropoff = "D1"` answered the order going there.
#[test]
fn a_where_over_a_hidden_field_tells_nothing_of_it() {
    let n = start();
    let c = n.courier();
    for door in ["D1", "D2", "nowhere"] {
        let p = format!("\"{door}\"");
        assert!(
            n.rows(&c, "get orders where dropoff = $1", &p).is_empty(),
            "{door}"
        );
        let rows = n.rows(&c, "get orders where not (dropoff = $1) order id", &p);
        assert_eq!(ids(&rows), [1, 2, 3], "{door}");
        assert_eq!(
            n.rows(
                &c,
                "get orders where dropoff = $1 or pickup = \"P2\" count",
                &p
            )[0],
            n.rows(&c, "get orders where pickup = \"P2\" count", "")[0],
            "{door}"
        );
    }
    // Their own order's door matches, through the hash index or the scan.
    assert_eq!(
        ids(&n.rows(&c, "get orders where dropoff = \"D3\"", "")),
        [3]
    );
    assert_eq!(
        ids(&n.rows(&c, "get orders where dropoff ~ \"D\"", "")),
        [3]
    );
    assert_eq!(
        ids(&n.rows(&c, "get orders where meta.gate = \"g1\"", "")),
        [] as [i64; 0]
    );
    assert_eq!(
        ids(&n.rows(&c, "get orders where customer in [\"k1\", \"k2\"]", "")),
        [3]
    );
    // A term that would fail over a value is never worked out where the
    // row does not show it: order 1's `n` is 0, and dividing by it was an
    // error that said so.
    assert_eq!(ids(&n.rows(&c, "get orders where 10 / n > 1", "")), [3]);
    // A REST filter is the same `where`.
    let (status, body) = n.call(&c, "GET", "/orders?where=dropoff%20%3D%20%22D1%22", "");
    assert_eq!((status, rows_of(&body).len()), (200, 0), "{body}");
}

/// `order`, `group`, `having`, an aggregate, a `facet`, `match`, `near` and
/// a highlight over a field some row does not show would tell it by how
/// the rows go or count: refused, naming the field. Without a rule that
/// shows it on every row reached, the courier sorted the ready orders by
/// their customer's door.
#[test]
fn what_ranks_groups_or_counts_by_a_hidden_field_is_refused() {
    let n = start();
    let c = n.courier();
    for sql in [
        "get orders order dropoff",
        "get orders order dropoff desc limit 1",
        "get orders order n * 2",
        "get orders select customer, count() as k group customer",
        "get orders select count() as k group dropoff",
        "get orders select status, count() as k group status having max(n) > 1",
        "get orders select sum(n) as s",
        "get orders select count(distinct customer) as k",
        "get orders facet customer",
        "get orders facet dropoff disjunctive",
        "get orders match note \"ring\"",
        "get orders near at [1, 0] limit 2",
        "explain get orders order dropoff",
        "get stops where order in (get orders select id order dropoff limit 1)",
    ] {
        let why = n.refused(&c, sql, "");
        assert!(why.contains("this token sees `"), "{sql}: {why}");
        assert!(!why.contains("D1") && !why.contains("k1"), "{why}");
    }
    // What every rule shows, any statement uses.
    assert_eq!(ids(&n.rows(&c, "get orders order fee desc", "")), [3, 2, 1]);
    let rows = n.rows(
        &c,
        "get orders select status, sum(fee) as s group status order status",
        "",
    );
    assert_eq!(rows.len(), 2);
    assert_eq!(
        n.rows(&c, "get orders facet status", "").len(),
        3,
        "a facet of a field every row shows"
    );
    // A `where` holding a rule's filter reaches rows that rule shows whole:
    // the courier's own orders, by their door.
    let mine = n.rows(
        &c,
        "get orders where courier = $1 order dropoff desc",
        "\"c1\"",
    );
    assert_eq!(ids(&mine), [3]);
    let rows = n.rows(
        &c,
        "get orders select courier, count() as k, sum(n) as s where courier = $1 group courier",
        "\"c1\"",
    );
    assert_eq!(get(&rows[0], "s"), &Value::Int(1));
    // Not another courier's sub: that is no rule's filter.
    n.refused(&c, "get orders where courier = $1 order dropoff", "\"c2\"");
}

/// A `where` holding a rule's filter as the policy writes it reaches that
/// rule's rows, an order in it by a value held to the value's kind as the
/// rule's is: the rows a field the rule shows is ordered, counted or keyed
/// by, at every level and in a write. A value of another kind, a bool below
/// every number, is no row of the rule's, and is left out rather than told
/// by where it goes.
#[test]
fn a_where_holding_a_rule_s_order_reads_that_rule_s_rows() {
    let n = start_with(
        "jobs read(id, level, open)\n\
         jobs read(id, level, open, door) where level <= 5\n\
         jobs update(note) where level <= 5\n\
         logs read(id, level)\n\
         logs read(id, level, door) where level <= $jwt.top\n\
         bans read(id, level)\n\
         bans read(id, level, door) where not (level > 5)\n",
        &[
            "create collection jobs (level json, open bool, door text, note text)",
            "create collection logs (level int, door text)",
            "create collection bans (level int, door text)",
            r#"put jobs [{level: 1, open: true, door: "d3"}, {level: 5, open: true, door: "d1"},
                         {level: 9, open: true, door: "d0"}, {level: true, open: true, door: "d2"}]"#,
            r#"put logs [{level: 1, door: "b"}, {level: 5, door: "a"}, {level: 9, door: "c"}]"#,
            r#"put bans [{level: 1, door: "b"}, {level: 5, door: "a"}, {level: 9, door: "c"}]"#,
        ],
        false,
    );
    let t = n.token(r#"{"sub":"u","top":5}"#);
    let read = |sql: &str, params: &str| ids(&n.rows(&t, sql, params));
    // As the server's token has them: `true` ranks below every number.
    assert_eq!(read("get jobs where level <= 5 order id", ""), [1, 2, 4]);
    // Ordered by the door, the rows whose door the token sees.
    assert_eq!(read("get jobs where level <= 5 order door", ""), [2, 1]);
    assert_eq!(
        read("get jobs where level <= $1 and open order door", "5"),
        [2, 1]
    );
    assert_eq!(read("get logs where level <= 5 order door", ""), [2, 1]);
    assert_eq!(
        read("get bans where not (level > 5) order door", ""),
        [2, 1]
    );
    // And counted, and keyed by, a `lookup`'s level as the first.
    let rows = n.rows(
        &t,
        "get jobs select max(door) as m, count() as k where level <= 5",
        "",
    );
    assert_eq!(get(&rows[0], "m"), &Value::Text("d3".into()));
    assert_eq!(get(&rows[0], "k"), &Value::Int(2));
    let rows = n.rows(
        &t,
        "get logs where level <= 5 order door lookup jobs on id = id where level <= 5 order door",
        "",
    );
    assert_eq!(rows.len(), 2, "{rows:?}");
    let (status, body) = n.query(&t, "set jobs {note: door} where level <= 5", "");
    assert_eq!((status, body.as_str()), (200, r#"{"affected":2}"#));
    // One that is not the rule's is refused as before.
    for sql in [
        "get jobs where level <= 6 order door",
        "get jobs where level < 5 order door",
        "get jobs where open order door",
        "get logs where level <= 4 order door",
        "get jobs order door",
    ] {
        n.refused(&t, sql, "");
    }
}

/// A `where` holding a rule's filter reaches that rule's rows alone,
/// whatever is asked of them. A term of it over a field the row does not
/// show is held out, and under a `not` was then true of the very rows the
/// rule keeps out: beside `read(name, level)` and a rule of two terms, one
/// a `not in`, the `max(amount)` of a `where` saying the rule was the
/// board's, and a `set` copied the board's name into a note the token
/// reads. So was it where a rule filters by a field another grants, with no
/// order in it.
#[test]
fn a_where_holding_a_rule_s_filter_reaches_no_row_the_rule_keeps_out() {
    let n = start_with(
        "pay read(name, level, note)\n\
         pay read where level <= 5 and dept not in (\"board\", \"legal\")\n\
         pay update(note) where level <= 9\n\
         due read(name, level)\n\
         due read where level <= $jwt.top and not hidden and paid is not null\n\
         tab read(name)\n\
         tab read(amount) where dept not in (\"board\", \"legal\")\n\
         tab read(dept) where owner = $jwt.sub\n\
         team read\n",
        &[
            "create collection pay (name text, level int, dept text @hash, amount int, note text)",
            "create collection due (name text, level json, hidden bool, paid bool, amount int)",
            "create collection tab (name text, dept text, amount int, owner text)",
            "create collection team (title text, dept text @hash)",
            r#"put pay [{name: "ada", level: 5, dept: "sales", amount: 100},
                        {name: "bob", level: 5, dept: "sales", amount: 200},
                        {name: "cyd", level: 5, dept: "board", amount: 999000}]"#,
            r#"put due [{name: "ada", level: 5, hidden: false, paid: true, amount: 100},
                        {name: "bob", level: 5, hidden: false, paid: true, amount: 200},
                        {name: "cyd", level: 5, hidden: true, paid: true, amount: 999000},
                        {name: "dee", level: 5, hidden: false, amount: 999001},
                        {name: "eve", level: true, hidden: false, paid: true, amount: 999002}]"#,
            r#"put tab [{name: "ada", dept: "sales", amount: 100},
                        {name: "bob", dept: "sales", amount: 200},
                        {name: "cyd", dept: "board", amount: 999000}]"#,
            r#"put team [{title: "the board", dept: "board"}, {title: "sales", dept: "sales"}]"#,
        ],
        false,
    );
    let t = n.token(r#"{"sub":"u","top":5}"#);
    let said = |sql: &str| {
        let (status, body) = n.query(&t, sql, "");
        assert_eq!(status, 200, "{sql}: {body}");
        body
    };
    let pay = r#"level <= 5 and dept not in ("board", "legal")"#;
    let due = "level <= 5 and not hidden and paid is not null";
    let tab = r#"dept not in ("board", "legal")"#;
    for (of, held) in [("pay", pay), ("due", due), ("tab", tab)] {
        for (sql, is) in [
            (
                format!("get {of} select max(amount) as m, count() as n where {held}"),
                r#"[{"m":200,"n":2}]"#,
            ),
            (
                format!("get {of} select amount, count() as n where {held} group amount order amount"),
                r#"[{"amount":100,"n":1},{"amount":200,"n":1}]"#,
            ),
            (
                format!("get {of} where {held} order amount desc limit 1 select name"),
                r#"[{"name":"bob"}]"#,
            ),
            (
                format!("get {of} select name, amount * 2 as twice where {held} order name"),
                r#"[{"name":"ada","twice":200},{"name":"bob","twice":400}]"#,
            ),
            (
                format!("get team where title in (get {of} select name where {held} order amount desc limit 1) count"),
                r#"[{"count":0}]"#,
            ),
        ] {
            assert_eq!(said(&sql), is, "{sql}");
        }
        // Asked first of the rows the rule admits: over the others a term
        // that fails told what they hold.
        for hidden in [999000, 999001, 999002] {
            let sql = format!("get {of} where 1 / (amount - {hidden}) < 1 and {held} count");
            assert_eq!(said(&sql), r#"[{"count":2}]"#, "{sql}");
        }
    }
    let facets = said(&format!(
        r#"get pay where {pay} and name != "x" limit 0 facet amount, name disjunctive"#
    ));
    assert!(
        !facets.contains("999000") && !facets.contains("cyd"),
        "{facets}"
    );
    let folded = said(&format!(
        "get team select title order title lookup pay on dept = dept where {pay} select max(amount) as m"
    ));
    assert!(
        !folded.contains("999000") && folded.contains("200"),
        "{folded}"
    );
    let copied = said(&format!(
        "set pay {{note: dept}} where {pay} returning name, note"
    ));
    assert_eq!(
        copied,
        r#"[{"name":"ada","note":"sales"},{"name":"bob","note":"sales"}]"#
    );
}

/// A row another rule shows a field of stays among those a `where` holding
/// one rule's filter reaches, whether the one admits it or not: left out by
/// what that rule reads of it, the answer told `dept` of a row that shows
/// none.
#[test]
fn a_row_another_rule_shows_tells_nothing_of_the_one_the_where_holds() {
    let said = |dept: &str| {
        let n = start_with(
            "tab read(name)\n\
             tab read(amount) where dept not in (\"board\")\n\
             tab read(amount) where boss = $jwt.sub\n\
             tab read(dept) where owner = $jwt.sub\n",
            &[
                "create collection tab (name text, dept text, amount int, boss text, owner text)",
                &format!(
                    r#"put tab [{{name: "ada", dept: "sales", amount: 100, boss: "x"}},
                                {{name: "bob", dept: "{dept}", amount: 200, boss: "u"}},
                                {{name: "cyd", dept: "board", amount: 300, boss: "x"}}]"#
                ),
            ],
            false,
        );
        let t = n.token(r#"{"sub":"u"}"#);
        let sql =
            r#"get tab where dept not in ("board") order amount desc select name, amount, dept"#;
        n.query(&t, sql, "")
    };
    let is = r#"[{"name":"bob","amount":200,"dept":null},{"name":"ada","amount":100,"dept":null}]"#;
    assert_eq!(said("board"), (200, is.to_string()));
    assert_eq!(said("sales"), (200, is.to_string()));
}

/// A `match` over a field some row does not show is scored over the rows
/// its `where` finds: over the collection, a score fell as others wrote the
/// word into notes this token is shown the title of alone.
#[test]
fn a_match_over_a_field_some_rows_withhold_is_scored_over_those_that_show_it() {
    let scored = |others: usize| {
        let mut rows = vec![r#"{title: "a", owner: "u", body: "the bell"}"#.to_string()];
        rows.push(r#"{title: "b", owner: "u", body: "a door and a gate"}"#.into());
        rows.extend((0..others).map(|i| format!(r#"{{title: "{i}", owner: "x", body: "bell"}}"#)));
        let n = start_with(
            "notes read(title)\nnotes read where owner = $jwt.sub\n",
            &[
                "create collection notes (title text, owner text @hash, body text @text)",
                &format!("put notes [{}]", rows.join(", ")),
            ],
            false,
        );
        let t = n.token(r#"{"sub":"u"}"#);
        let sql = r#"get notes match body "bell" where owner = $1 select title"#;
        n.query(&t, sql, r#""u""#)
    };
    let alone = scored(0);
    assert_eq!(alone.0, 200, "{}", alone.1);
    assert!(alone.1.contains(r#""_score":"#), "{}", alone.1);
    assert_eq!(alone, scored(200));
}

/// A disjunctive facet counts over its own filter's rows, the `where`'s
/// conditions on its field left out: a field a rule shows by that very
/// condition was counted on every row, `dept` of each colleague's.
#[test]
fn a_disjunctive_facet_counts_the_rows_that_show_it() {
    let n = start_with(
        "staff read(id, name, floor)\n\
         staff read(id, name, floor, dept) where dept = $jwt.dept\n",
        &[
            "create collection staff (name text, floor int, dept text @hash)",
            r#"put staff [{name: "a", floor: 1, dept: "law"}, {name: "b", floor: 1, dept: "ops"},
                          {name: "c", floor: 2, dept: "pay"}]"#,
        ],
        false,
    );
    let t = n.token(r#"{"sub":"u","dept":"ops"}"#);
    for sql in [
        r#"get staff where dept = "ops" facet dept disjunctive"#,
        r#"get staff where dept = "ops" and floor = 1 facet dept disjunctive"#,
    ] {
        let why = n.refused(&t, sql, "");
        assert!(!why.contains("law") && !why.contains("pay"), "{why}");
        assert!(why.contains("leave `disjunctive` out"), "{why}");
    }
    let (status, body) = n.query(&t, r#"get staff where dept = "ops" facet dept"#, "");
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("ops") && !body.contains("law"), "{body}");
}

/// A disjunctive facet beside a `match` counts what the text finds over the
/// facet's own rows, the rule's condition left out of them: the words of a text
/// shown on open posts alone were counted on the others, a state at a time.
#[test]
fn a_disjunctive_facet_beside_a_match_counts_no_hidden_word() {
    let post = |state: &str, body: &str| {
        format!(
            r#"put posts [{{title: "a", state: "open", body: "red fox"}},
                          {{title: "b", state: "{state}", body: "{body}"}}]"#
        )
    };
    let asked = |body: &str, sql: &str| {
        let n = start_with(
            "posts read(title, state)\nposts read(title, state, body) where state = 'open'\n",
            &[
                "create collection posts (title text, state text, body text @text)",
                &post("shut", body),
            ],
            false,
        );
        n.query(&n.token(r#"{"sub":"u"}"#), sql, "")
    };
    for facet in ["state disjunctive", "state disjunctive, title"] {
        let sql = format!("get posts where state = 'open' match body 'red' facet {facet}");
        let (status, body) = asked("red secret", &sql);
        assert_eq!(status, 403, "{body}");
        assert!(body.contains("leave `disjunctive` out"), "{body}");
        assert_eq!((status, body), asked("blue", &sql));
    }
    // The rule's condition stands in the facet's own rows, or the text is not
    // asked of them.
    for sql in [
        "get posts where state = 'open' match body 'red' facet title disjunctive",
        "get posts where state = 'open' and title = 'a' match body 'red' facet title disjunctive",
        "get posts where state = 'open' match body 'red' facet state",
        "get posts where state = 'open' facet state disjunctive",
    ] {
        let answer = asked("red secret", sql);
        assert_eq!(answer.0, 200, "{sql}: {}", answer.1);
        assert_eq!(answer, asked("blue", sql), "{sql}");
    }
}

/// A rule reading another collection admits rows by a list nobody is told, and
/// a `where` that writes one out is not taken for the rule's: over REST, whose
/// reads are held once the rules are answered, one was, and 200 or 403 said
/// whether it was the list.
#[test]
fn a_rule_s_list_of_another_collection_is_told_by_no_guess() {
    let asked = |who: &str, ask: &dyn Fn(&Node, &str) -> (u16, String)| {
        let n = start_with(
            "notes read(title, owner)\n\
             notes read(title, owner, secret, body, emb)  \
             where owner in (get teams select who where flag)\n\
             teams read(note)\n",
            &[
                "create collection notes (title text, owner text, secret int, body text @text, \
                 emb vector<2> @hnsw(l2))",
                "create collection teams (note text, who text, flag bool)",
                r#"put notes {title: "a", owner: "u1", secret: 11, body: "red", emb: [1, 0]}"#,
                &format!(r#"put teams {{who: "{who}", flag: true}}"#),
            ],
            false,
        );
        ask(&n, &n.token(r#"{"sub":"u1"}"#))
    };
    let alike = |ask: &dyn Fn(&Node, &str) -> (u16, String)| {
        let answer = asked("zed", ask);
        assert_eq!(answer, asked("yan", ask));
        answer
    };
    for target in [
        "/notes?select=max(secret)&owner=in.(zed)",
        "/notes?select=max(secret)&where=owner%20in%20('zed')",
        "/notes?select=id&order=secret&owner=in.(zed)",
        "/notes?facet=secret&owner=in.(zed)",
        "/teams?select=note&lookup=notes&notes.on=owner&notes.parent=note\
         &notes.select=max(secret)&notes.owner=in.(zed)",
    ] {
        let (status, body) = alike(&|n, t| n.call(t, "GET", target, ""));
        assert_eq!(status, 403, "{target}: {body}");
        // Nor is it told to write what no `where` holds.
        let said = "on some rows alone, and";
        let why = "reads another collection, and no `where` holds such a rule";
        assert!(
            body.contains(said) && body.contains(why),
            "{target}: {body}"
        );
    }
    let near = r#"{"vector":[1,0],"limit":2,"where":"owner in ('zed')"}"#;
    let (status, body) = alike(&|n, t| n.call(t, "POST", "/notes/near", near));
    assert_eq!(status, 403, "{body}");
    let sql = "get notes select max(secret) where owner in ('zed')";
    assert_eq!(alike(&|n, t| n.query(t, sql, "")).0, 403);
    // What it reads row by row is answered: this token's rows, whose field
    // the rule shows or does not.
    let (status, body) = alike(&|n, t| n.call(t, "GET", "/notes?owner=in.(zed)", ""));
    assert_eq!((status, body.as_str()), (200, "[]"));
}

/// The fields a rule's own inner `get` reads are the policy's, whatever the
/// token is shown of them: a `where` over a field that rule shows is asked beside
/// it, and was refused for a field of `teams` the statement does not name, by
/// every route that holds a statement before it takes the lock.
#[test]
fn a_where_over_a_field_is_not_refused_for_what_its_rule_reads() {
    // The rows `note` is shown on, where `teams` shows the token who alone, and
    // where nothing of it.
    for (teams, one) in [("teams read(who)\n", "[1]"), ("", "[]")] {
        let n = start_with(
            &format!(
                "kids read(w)\n\
                 kids read(w, note) where note in (get teams select kid where flag)\n\
                 kids update(w),delete\n\
                 notes read\n{teams}"
            ),
            &[
                "create collection notes (title text, kid int @hash)",
                "create collection kids (w text, note int @hash)",
                "create collection teams (who text, flag bool, kid int)",
                r#"put notes [{title: "a", kid: 1}, {title: "b", kid: 2}]"#,
                r#"put kids [{w: "a", note: 1}, {w: "b", note: 2}]"#,
                r#"put teams [{who: "x", flag: true, kid: 1}, {who: "y", flag: false, kid: 2}]"#,
            ],
            false,
        );
        let t = n.token(r#"{"sub":"u1"}"#);
        let found = |sql: &str| format!("{:?}", ids(&n.rows(&t, sql, "")));
        for sql in [
            "get kids where note = 1",
            "get kids where note = 1 or note = 2",
            "get notes where id in (get kids select note)",
            "get notes where id in (get kids select id where note = 1)",
            "select n.id, k.w from notes n join kids k on k.id = n.kid and k.note = 1",
        ] {
            assert_eq!(found(sql), one, "{sql}");
            let (status, body) = n.call(&t, "POST", "/batch", &line(sql, ""));
            assert_eq!(status, 200, "{sql}: {body}");
        }
        assert_eq!(found("get kids where not (note = 1) and w = 'b'"), "[2]");
        let (status, body) = n.call(&t, "GET", "/kids?note=eq.1&select=id", "");
        assert_eq!(
            (status, format!("{:?}", ids(&rows_of(&body))).as_str()),
            (200, one)
        );
        // The caller's own `get` of them is held as ever.
        let own = "get kids where w in (get teams select kid where flag)";
        assert!([403, 404].contains(&n.query(&t, own, "").0), "{own}");
        for sql in [
            "set kids {w: 'c'} where note = 1",
            "del kids where note = 1",
        ] {
            let (status, body) = n.query(&t, sql, "");
            let count = if one == "[1]" { 1 } else { 0 };
            assert_eq!(
                (status, body),
                (200, format!(r#"{{"affected":{count}}}"#)),
                "{sql}"
            );
        }
    }
}

/// A field no read rule grants is not there for the token: `select *`
/// leaves it out, `\d`, `/collections` and `/_schema` do not list it, and
/// naming it is refused as naming a field the collection lacks is.
#[test]
fn a_field_no_rule_grants_is_not_there() {
    let n = start();
    let v = n.token(r#"{"sub":"v","role":"viewer"}"#);
    let rows = n.rows(&v, "get orders order id", "");
    assert_eq!(rows.len(), 4);
    let Value::Object(first) = &rows[0] else {
        panic!()
    };
    // Members by name, as the JSON reader keeps them.
    let names: Vec<&str> = first.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(
        names,
        ["id", "pickup", "status"],
        "every field no rule grants left out"
    );
    let a = n.refused(&v, "get orders select dropoff", "");
    let b = n.refused(&v, "get orders select nosuch", "");
    assert_eq!(
        a.replace("dropoff", "X"),
        b.replace("nosuch", "X"),
        "a hidden field and a missing one are refused alike"
    );
    n.refused(&v, "get orders where customer = \"k1\"", "");
    n.refused(&v, "get orders select pickup, upper(dropoff) as d", "");
    for (target, body) in [
        ("/collections", ""),
        ("/_schema", ""),
        ("/_schema?as=fennecql", ""),
    ] {
        let (status, out) = n.call(&v, "GET", target, body);
        assert_eq!(status, 200, "{target}: {out}");
        assert!(out.contains("pickup"), "{target}: {out}");
        for hidden in ["dropoff", "customer", "note", "meta"] {
            assert!(!out.contains(hidden), "{target} names `{hidden}`: {out}");
        }
    }
    for sql in ["describe orders", "collections"] {
        let (_, out) = n.query(&v, sql, "");
        assert!(
            out.contains("pickup") && !out.contains("dropoff"),
            "{sql}: {out}"
        );
    }
    // `/_whoami` shows the fields each rule grants.
    let (_, who) = n.call(&v, "GET", "/_whoami", "");
    assert!(
        who.contains(r#""read_fields":["pickup","status"]"#),
        "{who}"
    );
    // The server's token sees the whole schema.
    let (_, out) = n.call(ROOT, "GET", "/collections", "");
    assert!(out.contains("dropoff"), "{out}");
}

/// A `nocase` field some rows withhold compares by its fold on those that
/// show it. A statement reads it as the field where a rule admitting the row
/// grants it and null elsewhere, which is worked out of the field: it went
/// by the bytes, so such a token found other rows than one shown them all.
#[test]
fn a_nocase_field_some_rows_withhold_folds_where_it_is_shown() {
    let n = start_with(
        "docs  read(id, n)                      for clerk\n\
         docs  read(id, n, status, owner)  where n < 3  for clerk\n",
        &[
            "create collection docs (status text nocase, owner text nocase @hash, n int)",
            r#"put docs [{status: "Paid", owner: "Ann", n: 1}, {status: "paid", owner: "ANN", n: 2},
                         {status: "PAID", owner: "ann", n: 3}, {status: "open", owner: "bo", n: 1}]"#,
        ],
        false,
    );
    let t = n.token(r#"{"sub":"c","role":"clerk"}"#);
    for test in [
        "status = 'PAID'",
        "status in ('PAID', 'x')",
        "status like 'pai_'",
        "coalesce(status, '') = 'PAID'",
        "owner = 'ann'",
        "'ann' in (owner, 'x')",
    ] {
        let sql = format!("get docs select id where {test} order id");
        assert_eq!(ids(&n.rows(&t, &sql, "")), [1, 2], "{sql}");
    }
    let rows = n.rows(
        &t,
        "get docs select id, status = 'PAID' as paid order id",
        "",
    );
    let paid: Vec<&Value> = rows.iter().map(|r| get(r, "paid")).collect();
    assert_eq!(paid[..2], [&Value::Bool(true); 2]);
    assert_ne!(paid[2], &Value::Bool(true));
    assert_eq!(paid[3], &Value::Bool(false));
}

/// A computed column over a field a row does not show is null there, and
/// is never worked out: `1 / n` over order 1's `n` of 0 was an error
/// naming the division, which told the courier the value.
#[test]
fn a_computed_column_is_null_where_its_field_is_not_shown() {
    let n = start();
    let c = n.courier();
    let rows = n.rows(
        &c,
        "get orders select id, 6 / n as x, fee * 2 as f order id",
        "",
    );
    assert_eq!(get(&rows[0], "x"), &Value::Null);
    assert_eq!(get(&rows[1], "x"), &Value::Null);
    assert_eq!(get(&rows[2], "x"), &Value::Int(6));
    assert_eq!(get(&rows[0], "f"), &Value::Int(1000));
}

/// A `lookup` keyed by a field a row does not show would attach a child by
/// it: refused on either side. Each level is masked by its own rules.
#[test]
fn a_lookup_is_keyed_by_shown_fields_and_masked_a_level_each() {
    let n = start();
    let c = n.courier();
    let rows = n.rows(
        &c,
        "get orders select id, dropoff order id lookup stops on order",
        "",
    );
    assert_eq!(ids(&rows), [1, 2, 3]);
    let stops = |r: &Value| match get(r, "stops") {
        Value::List(l) => l.len(),
        v => panic!("{v:?}"),
    };
    assert_eq!(
        (stops(&rows[0]), stops(&rows[1]), stops(&rows[2])),
        (1, 1, 1)
    );
    assert_eq!(get(&rows[0], "dropoff"), &Value::Null);
    // The parent's key a field the row may not show.
    n.refused(&c, "get orders lookup stops on place = dropoff", "");
    // A child level of the masked collection under another.
    let rows = n.rows(&c, "get stops order id lookup orders on id = order", "");
    let inner = |r: &Value| match get(r, "orders") {
        Value::List(l) => l.clone(),
        v => panic!("{v:?}"),
    };
    assert_eq!(
        get(&inner(&rows[0])[0], "dropoff"),
        &Value::Null,
        "{rows:?}"
    );
    assert_eq!(text(get(&inner(&rows[1])[0], "dropoff")), Some("D3"));
    assert!(inner(&rows[2]).is_empty(), "another courier's order");
    n.refused(
        &c,
        "get stops lookup orders on id = order order dropoff",
        "",
    );
}

/// A SQL join's `x.*` beside a column named as a field no rule grants: the
/// engine checked the names before the levels were masked, so `as
/// dropoff` was refused as two columns named `dropoff` where `as nosuch`
/// was answered -- the hidden field's name told. A name the token is shown
/// twice is still refused.
#[test]
fn a_joins_star_names_no_field_the_token_is_not_shown() {
    let policy = "orders read(pickup, status) for spy\nstops read for spy\n";
    let n = start_with(policy, SETUP, false);
    let spy = n.token(r#"{"sub":"s","role":"spy"}"#);
    let sql = |name: &str| {
        format!("SELECT s.place AS {name}, o.* FROM stops s JOIN orders o ON o.id = s.order")
    };
    let (a, hidden) = n.query(&spy, &sql("dropoff"), "");
    let (b, missing) = n.query(&spy, &sql("nosuch"), "");
    assert_eq!((a, b), (200, 200), "{hidden}\n{missing}");
    assert_eq!(
        hidden.replace("dropoff", "X"),
        missing.replace("nosuch", "X"),
        "a hidden field and a missing one are answered alike"
    );
    assert_eq!(rows_of(&hidden).len(), 4);
    assert!(
        hidden.starts_with(r#"[{"dropoff":"s1","id":1,"status":"ready","pickup":"P1"}"#),
        "{hidden}"
    );
    let (status, body) = n.query(&spy, &sql("pickup"), "");
    assert_eq!(status, 400, "{body}");
    assert!(body.contains("two columns named `pickup`"), "{body}");
    // The names a join writes are held to its tables' fields: a withheld
    // one where the reading leaves it out -- a LEFT JOIN's `on` -- or
    // written with no table answers as a missing one, and the refusal of a
    // name with no table names no other table's field.
    for sql in [
        "SELECT s.place FROM stops s JOIN orders o ON o.X = s.place",
        "SELECT place FROM stops WHERE exists (SELECT 1 FROM orders o WHERE o.X = stops.place)",
        "SELECT place FROM stops WHERE place IN (SELECT o.X AS k FROM orders o)",
        "SELECT place FROM stops WHERE place IN (SELECT max(o.X) FROM orders o)",
        "SELECT s.place FROM stops s LEFT JOIN orders o ON o.id = s.order AND o.X = 'x'",
        "SELECT s.place FROM stops s JOIN orders o ON o.id = s.order WHERE X = 'x'",
        "SELECT o.status FROM orders o JOIN stops s ON s.order = o.id WHERE X = 'x'",
    ] {
        let (a, hidden) = n.query(&spy, &sql.replace('X', "dropoff"), "");
        let (b, missing) = n.query(&spy, &sql.replace('X', "nosuch"), "");
        assert_eq!(a, b, "{sql}: {hidden}\n{missing}");
        assert!(a == 403 || a == 400, "{sql}: {hidden}");
        assert_eq!(
            hidden.replace("dropoff", "X"),
            missing.replace("nosuch", "X"),
            "{sql}"
        );
        assert!(!hidden.contains("names `"), "{sql}: {hidden}");
    }
}

/// A join's tables are held to the token's grants whether its reading
/// reads them or not: a LEFT JOIN whose `on` term the reading leaves out
/// told a token granted nothing on `orders` its columns -- `o.dropoff`
/// answered, `o.nosuch` refused naming them -- where `orders` does not
/// exist for it, as a plain `JOIN orders` says. And a table no database
/// holds is refused for any token, the server's too, as SQL refuses an
/// unknown table: `on` naming nothing of it but `id`, it was answered.
#[test]
fn a_joins_tables_are_held_to_the_grants_and_the_schema() {
    let n = start_with("stops read for spy\n", SETUP, false);
    let spy = n.token(r#"{"sub":"s","role":"spy"}"#);
    let left = "SELECT s.place FROM stops s LEFT JOIN orders o ON o.id = s.order AND o.X = 'x'";
    let answers = [
        n.query(&spy, &left.replace('X', "dropoff"), ""),
        n.query(&spy, &left.replace('X', "nosuch"), ""),
        n.query(
            &spy,
            "SELECT s.place FROM stops s JOIN orders o ON o.id = s.order",
            "",
        ),
    ];
    for (status, body) in &answers {
        assert_eq!(*status, 404, "{body}");
        assert!(body.contains("collection `orders`"), "{body}");
    }
    assert_eq!(answers[0], answers[1]);
    assert_eq!(answers[0], answers[2]);
    let nothere = "SELECT s.place FROM stops s LEFT JOIN nothere o ON o.id = s.order";
    for token in [ROOT.to_string(), spy] {
        let (status, body) = n.query(&token, nothere, "");
        assert_eq!(status, 404, "{body}");
        assert!(body.contains("collection `nothere`"), "{body}");
    }
}

/// A JOIN's column worked out under the name of a field a rule withholds is no
/// such field: shown as it is, and the field beside it withheld on the rows
/// that do not show it.
#[test]
fn a_joins_worked_out_column_is_no_field_of_its_name() {
    let n = start();
    let rows = n.rows(
        &n.courier(),
        "SELECT upper(o.status) AS dropoff, o.dropoff AS door, s.place \
         FROM orders o JOIN stops s ON s.order = o.id ORDER BY o.id",
        "",
    );
    let row = |status: &str, door: Option<&str>, place: &str| {
        let value = |v: Option<&str>| v.map_or(Value::Null, |v| Value::Text(v.into()));
        Value::object(vec![
            ("dropoff".into(), value(Some(status))),
            ("door".into(), value(door)),
            ("place".into(), value(Some(place))),
        ])
        .unwrap()
    };
    assert_eq!(
        rows,
        [
            row("READY", None, "s1"),
            row("READY", None, "D1"),
            row("ASSIGNED", Some("D3"), "s3"),
        ]
    );
}

/// An inner `get`'s column is made of the rows showing it: a list of the
/// ready orders' doors was the doors themselves, read through `in`.
#[test]
fn an_inner_get_lists_only_what_its_rows_show() {
    let n = start();
    let c = n.courier();
    let rows = n.rows(
        &c,
        "get orders where dropoff in (get orders select dropoff) order id",
        "",
    );
    assert_eq!(ids(&rows), [3]);
    let rows = n.rows(
        &c,
        "get stops where order in (get orders select id where dropoff = \"D1\")",
        "",
    );
    assert!(rows.is_empty(), "{rows:?}");
    // The stops read whole, by a list of doors: only the courier's own.
    let rows = n.rows(
        &c,
        "get stops where place in (get orders select dropoff)",
        "",
    );
    assert!(rows.is_empty(), "a stop at a ready order's door: {rows:?}");
    let rows = n.rows(
        &c,
        "get stops where place in (get orders select pickup)",
        "",
    );
    assert!(rows.is_empty(), "{rows:?}");
    // An inner `get` of an aggregate folds what every row shows, or none.
    n.refused(
        &c,
        "get stops where order in (get orders select max(n))",
        "",
    );
}

/// A write's rows are found as before, but its terms over a hidden field
/// hold only where the row shows it, its values read only what every row
/// it reaches shows, and its `returning` is masked. Unheld, `affected`
/// told whether a ready order went to a door, and `{n: dropoff}` wrote
/// the door into a field the courier reads.
#[test]
fn a_write_reads_no_field_its_rows_do_not_show() {
    let n = start();
    let c = n.courier();
    let (status, body) = n.query(
        &c,
        "set orders {courier: \"c1\"} where dropoff = \"D1\" returning id",
        "",
    );
    assert_eq!((status, rows_of(&body).len()), (200, 0), "{body}");
    assert_eq!(
        n.rows(ROOT, "get orders select courier where id = 1", "")[0],
        Value::object(vec![("courier".into(), Value::Null)]).unwrap()
    );
    for sql in [
        // A ready order's `n` into its `n`, and a door into a status the
        // courier reads.
        "set orders {n: n + 1} where status = \"ready\"",
        "set orders {status: dropoff} where status = \"ready\"",
        "set orders {status: \"x\"} where status = \"ready\" order dropoff limit 1",
    ] {
        let why = n.refused(&c, sql, "");
        assert!(why.contains("this token sees `"), "{sql}: {why}");
    }
    // A value that would fail over a hidden one fails before it runs, and
    // says nothing of the value: `n + "x"` over a text.
    let why = n.refused(&c, "set orders {status: n + \"x\"} where id = 1", "");
    assert!(!why.contains("int") && !why.contains("text"), "{why}");
    assert_eq!(
        n.rows(ROOT, "get orders select n where id = 1", "")[0],
        Value::object(vec![("n".into(), Value::Int(0))]).unwrap()
    );
    // Over their own order the same `set` reads `n`: the `where` holds the
    // rule's filter.
    let rows = n.rows(
        &c,
        "set orders {n: n + 1} where courier = $1 returning id, n",
        "\"c1\"",
    );
    assert_eq!(
        rows,
        vec![Value::object(vec![
            ("id".into(), Value::Int(3)),
            ("n".into(), Value::Int(2))
        ])
        .unwrap()]
    );
    // A claim answers the order as it leaves it: theirs, shown whole.
    let rows = n.rows(
        &c,
        "set orders {courier: $1, status: \"assigned\"} where id = 1 returning *",
        "\"c1\"",
    );
    assert_eq!(text(get(&rows[0], "dropoff")), Some("D1"));
}

/// An update grant wider than the read rules -- `n` of any tally -- must
/// not carry a field the token does not see into one it does: `{n:
/// secret}` wrote another user's secret where every token reads it. A
/// `set` reads what every row it reaches shows, and an upsert's `else set`
/// reaches whatever row holds the value.
#[test]
fn a_write_carries_no_hidden_field_into_a_shown_one() {
    let n = start_with(
        "tallies read(key, n)\n\
         tallies read where owner = $jwt.sub\n\
         tallies insert where owner = $jwt.sub\n\
         tallies update(n)\n",
        &[
            "create collection tallies (key text @unique, owner text, n int, secret int)",
            r#"put tallies [{key: "a", owner: "other", n: 5, secret: 42}, {key: "b", owner: "me", n: 1, secret: 7}]"#,
        ],
        false,
    );
    let me = n.token(r#"{"sub":"me"}"#);
    for sql in [
        r#"put tallies {key: "a", owner: "me", n: 0} if absent else set {n: secret}"#,
        r#"set tallies {n: secret} where key = "a""#,
        r#"set tallies {n: n + secret}"#,
    ] {
        let why = n.refused(&me, sql, "");
        assert!(why.contains("`secret`"), "{sql}: {why}");
    }
    let rows = n.rows(&me, "get tallies select key, n, secret order key", "");
    assert_eq!(get(&rows[0], "n"), &Value::Int(5));
    assert_eq!(get(&rows[0], "secret"), &Value::Null);
    // Its own row's secret, which it reads, it may carry; and an upsert's
    // `new.` is the document it writes, and every row shows `n`.
    n.rows(
        &me,
        "set tallies {n: secret} where owner = $1 returning n",
        "\"me\"",
    );
    let rows = n.rows(
        &me,
        r#"put tallies {key: "a", owner: "me", n: 2} if absent else set {n: n + new.n} returning key, n"#,
        "",
    );
    assert_eq!(get(&rows[0], "n"), &Value::Int(7));
}

/// A `del` counts no row by a field it does not show, and its `returning`
/// answers its rows as they were, with the fields the rules admitting them
/// showed: the cleaner sees a ready order's status, the door only of an
/// order paying over 800 -- and counted, `affected` told which ready order
/// went to `D2`.
#[test]
fn a_delete_counts_and_answers_what_its_rows_showed() {
    let n = start();
    let t = n.token(r#"{"sub":"z","role":"cleaner"}"#);
    let (status, body) = n.query(&t, "del orders where dropoff = \"D2\"", "");
    assert_eq!((status, body.as_str()), (200, r#"{"affected":0}"#));
    // A field no rule of it grants is not there.
    n.refused(&t, "del orders where customer = \"k2\"", "");
    let rows = n.rows(&t, "del orders where id = 2 returning *", "");
    assert_eq!(rows.len(), 1);
    let Value::Object(row) = &rows[0] else {
        panic!()
    };
    // Members in the order the JSON reader keeps them, by name.
    let names: Vec<&str> = row.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(names, ["dropoff", "id", "status"], "{row:?}");
    assert_eq!(get(&rows[0], "dropoff"), &Value::Null);
    n.refused(&t, "del orders where id = 1 returning dropoff, fee", "");
    let rows = n.rows(&t, "del orders where id = 1 returning dropoff", "");
    assert_eq!(
        rows,
        vec![Value::object(vec![("dropoff".into(), Value::Null)]).unwrap()]
    );
}

/// A `/batch`, a read-only one, pinned reads, a keyed write's kept answer
/// and the REST routes are masked as `/query` is.
#[test]
fn every_way_a_row_goes_out_is_masked() {
    let n = start_with(POLICY, SETUP, true);
    let c = n.courier();
    let hidden = |body: &str| body.contains("D1") || body.contains("k2") || body.contains("D2");
    let (status, body) = n.query(&c, "get orders order id", "");
    assert!(status == 200 && !hidden(&body), "pinned: {body}");
    let batch = "{\"query\":\"get orders where id = 1\"}\n\
                 {\"query\":\"get orders where id in [1, 2] order id\"}\n";
    let (status, body) = n.call(&c, "POST", "/batch", batch);
    assert!(
        status == 200 && body.contains("P1") && !hidden(&body),
        "{body}"
    );
    let writes = "{\"query\":\"get orders where id = 1\"}\n\
                  {\"query\":\"set orders {n: 9} where id = 3 returning *\"}\n";
    let (status, body) = n.call(&c, "POST", "/batch", writes);
    assert!(
        status == 200 && body.contains("D3") && !hidden(&body),
        "{body}"
    );
    for target in [
        "/orders",
        "/orders?select=dropoff,customer",
        "/orders?where=id%20%3D%201",
    ] {
        let (status, body) = n.call(&c, "GET", target, "");
        assert!(status == 200 && !hidden(&body), "{target}: {body}");
    }
    let (status, _) = n.call(&c, "GET", "/orders?order=dropoff", "");
    assert_eq!(status, 403);
    // Kept with its key, the answer given again is the masked one.
    let body = r#"{"query":"set orders {status: \"ready\"} where id = 2 returning *"}"#;
    let key = "Idempotency-Key: k-1\r\n";
    let first = n.call_with(&c, "POST", "/query", key, body);
    let again = n.call_with(&c, "POST", "/query", key, body);
    assert_eq!(first, again);
    assert!(
        first.0 == 200 && first.1.contains("P2") && !hidden(&first.1),
        "{first:?}"
    );
}

/// A token none of whose rules name fields is answered as before, by the
/// JSON path straight from the stored rows; a statement whose columns
/// every row shows is too.
#[test]
fn a_token_without_field_lists_reads_as_before() {
    let n = start();
    let k = n.token(r#"{"sub":"k1","role":"customer"}"#);
    let rows = n.rows(&k, "get orders order dropoff", "");
    assert_eq!(ids(&rows), [1, 3]);
    assert_eq!(text(get(&rows[0], "dropoff")), Some("D1"));
    let c = n.courier();
    let rows = n.rows(&c, "get orders select id, pickup, status order id", "");
    assert_eq!(rows.len(), 3);
}

/// A stream is seeded with its rows masked, sent each row written as it
/// shows, and not sent a row whose write changed only what it does not
/// show: that would tell it when the door changed.
#[test]
fn a_stream_is_masked_and_hears_nothing_of_a_hidden_write() {
    masked_stream(false);
}

/// The same, its seed read pinned with no lock held (`sse::seed`): masked
/// through the pin's schemas, and the rows it was sent known by their
/// digests as the seed under the lock knew them.
#[test]
fn a_pinned_seed_is_masked_as_the_locked_one() {
    masked_stream(true);
}

fn masked_stream(pin_all: bool) {
    let n = start_with(POLICY, SETUP, pin_all);
    let c = n.courier();
    let mut s = TcpStream::connect(("127.0.0.1", n.port)).unwrap();
    s.set_read_timeout(Some(Duration::from_millis(100)))
        .unwrap();
    write!(
        s,
        "GET /orders/changes HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {c}\r\n\r\n"
    )
    .unwrap();
    let mut heard = String::new();
    listen(
        &mut s,
        &mut heard,
        &|h| h.contains("event: seed"),
        Duration::from_secs(5),
    );
    let seed = heard.split("event: seed").nth(1).unwrap().to_string();
    assert!(seed.contains("\"P1\"") && seed.contains("\"D3\""), "{seed}");
    assert!(
        !seed.contains("\"D1\"") && !seed.contains("\"k2\""),
        "{seed}"
    );

    // A ready order's door moves: nothing the courier sees changed. Then
    // its pickup moves, which they do see, and last the courier's own
    // order: everything before that last event is what the first two told.
    let root = |sql: &str| assert_eq!(n.query(ROOT, sql, "").0, 200, "{sql}");
    root("set orders {dropoff: \"D1b\", customer: \"k9\"} where id = 1");
    root("set orders {pickup: \"P2b\"} where id = 2");
    root("set orders {n: 7} where id = 3");
    listen(
        &mut s,
        &mut heard,
        &|h| h.contains("\"n\":7"),
        Duration::from_secs(5),
    );
    let changes: Vec<&str> = heard.split("event: change").skip(1).collect();
    assert!(changes.iter().any(|e| e.contains("\"P2b\"")), "{heard}");
    for e in &changes {
        assert!(!e.contains("\"id\":1,"), "a hidden write told: {e}");
        assert!(!e.contains("D1b") && !e.contains("k9"), "{e}");
    }
}

/// Reads the stream into `heard` until `until` holds or `budget` passes.
fn listen(s: &mut TcpStream, heard: &mut String, until: &dyn Fn(&str) -> bool, budget: Duration) {
    let deadline = Instant::now() + budget;
    let mut buf = [0u8; 4096];
    while Instant::now() < deadline && !until(heard) {
        match s.read(&mut buf) {
            Ok(0) => break,
            Ok(k) => heard.push_str(&String::from_utf8_lossy(&buf[..k])),
            Err(_) => {}
        }
    }
}

/// Wickfen's board: a keeper reads every hex's state, never its heat nor
/// who kindled it; a watcher the hexes lit, through another collection; a
/// scout the hexes not shut, through the rule's own filter.
const BOARD: &str = r#"
board  read(hex, state)                                      for keeper
board  read(hex, state)  where hex in (get lit select hex)   for watcher
lit    read                                                  for watcher
board  read(hex, state)  where state != "shut"               for scout
"#;

const BOARD_SETUP: &[&str] = &[
    "create collection board (hex int @unique, state text, heat int, by text)",
    "create collection lit (hex int)",
    r#"put board [{hex: 1, state: "open", heat: 0, by: ""}, {hex: 2, state: "open", heat: 0, by: ""},
                  {hex: 3, state: "open", heat: 0, by: ""}]"#,
];

/// A stream opened at `target`, read to its seed.
fn stream(n: &Node, token: &str, target: &str) -> (TcpStream, String) {
    let mut s = TcpStream::connect(("127.0.0.1", n.port)).unwrap();
    s.set_read_timeout(Some(Duration::from_millis(100)))
        .unwrap();
    write!(
        s,
        "GET {target} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\n\r\n"
    )
    .unwrap();
    let mut heard = String::new();
    hear(&mut s, &mut heard, &|h| h.contains("event: seed"));
    (s, heard)
}

/// Reads the stream into `heard` until `until` holds: what must come.
fn hear(s: &mut TcpStream, heard: &mut String, until: &dyn Fn(&str) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut buf = [0u8; 4096];
    while !until(heard) {
        assert!(Instant::now() < deadline, "never came: {heard}");
        match s.read(&mut buf) {
            Ok(0) => panic!("the stream ended: {heard}"),
            Ok(k) => heard.push_str(&String::from_utf8_lossy(&buf[..k])),
            Err(_) => {}
        }
    }
}

/// The change events heard, in order, each its data alone.
fn changes(heard: &str) -> Vec<&str> {
    heard
        .split("event: change\ndata: ")
        .skip(1)
        .map(|e| e.split("\n\n").next().unwrap_or(""))
        .collect()
}

/// A stream's own `select` opens nothing a read rule withholds: a keeper's
/// stream naming the fields it is shown, which leaves no column to mask,
/// was sent hex 1 again as another keeper kindled it -- its `heat` and
/// `by` withheld, its state the same -- 4 ms after the order, and so told
/// where they kindled before the bell (Wickfen's F1). Now it hears of hex 1
/// only once its state changes, as the stream with no `select`, which the
/// mask held, always did. Each hex's write lands before the next is
/// written: whether a look reads them apart or in one batch, hex 1's
/// kindling rides on no event.
#[test]
fn a_streams_own_select_opens_nothing_a_rule_withholds() {
    let n = start_with(BOARD, BOARD_SETUP, false);
    let k = n.token(r#"{"sub":"kB","role":"keeper"}"#);
    let root = |sql: &str| assert_eq!(n.query(ROOT, sql, "").0, 200, "{sql}");
    let mut streams = [
        stream(&n, &k, "/board/changes?select=hex,state"),
        stream(&n, &k, "/board/changes?select=id,state"),
        stream(&n, &k, "/board/changes"),
    ];
    for (_, seed) in &streams {
        assert!(
            !seed.contains("\"heat\":0") && !seed.contains("\"by\":\"\""),
            "{seed}"
        );
    }
    root(r#"set board {heat: 1, by: "kA"} where hex = 1"#);
    root(r#"set board {state: "lit"} where hex = 2"#);
    for (s, heard) in &mut streams {
        hear(s, heard, &|h| {
            changes(h).iter().any(|e| e.contains(r#""id":2,"#))
        });
        for e in changes(heard) {
            assert!(
                !e.contains(r#""id":1,"#) && !e.contains("kA"),
                "the kindling told: {e}"
            );
        }
    }
    root(r#"set board {state: "lit"} where hex = 1"#);
    for (s, heard) in &mut streams {
        hear(s, heard, &|h| {
            changes(h).iter().any(|e| e.contains(r#""id":1,"#))
        });
        let told = changes(heard)
            .into_iter()
            .find(|e| e.contains(r#""id":1,"#));
        assert!(
            told.is_some_and(|e| e.contains(r#""state":"lit""#)),
            "{heard}"
        );
    }
}

/// A row entering and leaving what a rule lets a stream read is told so
/// through a `select` of shown fields, as without one, and a withheld write
/// between rides on none of those events: through another collection
/// (`sse::Reach`, the rows the shape holds again diffed against those sent,
/// each sent row's digest asked), and through the rule's own filter. A row
/// that left and comes back showing what it showed is sent again: its
/// digest went with it.
#[test]
fn a_row_entering_and_leaving_reach_is_told_through_a_select() {
    let n = start_with(BOARD, BOARD_SETUP, false);
    let root = |sql: &str| assert_eq!(n.query(ROOT, sql, "").0, 200, "{sql}");
    let w = n.token(r#"{"sub":"w","role":"watcher"}"#);
    let (mut ws, mut wh) = stream(&n, &w, "/board/changes?select=hex,state");
    assert!(wh.contains(r#""rows":[]"#), "{wh}");
    let sc = n.token(r#"{"sub":"s","role":"scout"}"#);
    let (mut ss, mut sh) = stream(&n, &sc, "/board/changes?select=hex,state");

    // Hex 1 lit: it enters with no write to the board. Its heat moves,
    // then hex 2 is lit: hex 2 enters, and nothing of hex 1 with it.
    root("insert lit {hex: 1}");
    hear(&mut ws, &mut wh, &|h| changes(h).len() == 1);
    assert!(changes(&wh)[0].contains(r#""id":1,"#), "{wh}");
    root("set board {heat: 5} where hex = 1");
    root("insert lit {hex: 2}");
    hear(&mut ws, &mut wh, &|h| changes(h).len() == 2);
    let second = changes(&wh)[1];
    assert!(
        second.contains(r#""id":2,"#) && !second.contains(r#""id":1,"#),
        "{wh}"
    );
    // Hex 1 put out: a deletion of the row it was sent. Lit again, showing
    // what it showed, it is sent again.
    root("del lit where hex = 1");
    hear(&mut ws, &mut wh, &|h| changes(h).len() == 3);
    assert!(changes(&wh)[2].contains(r#""dels":[1]"#), "{wh}");
    root("insert lit {hex: 1}");
    hear(&mut ws, &mut wh, &|h| changes(h).len() == 4);
    let back = changes(&wh)[3];
    assert!(
        back.contains(r#""id":1,"#) && !back.contains(r#""id":2,"#),
        "{wh}"
    );

    // Hex 3 shut leaves the scout's reach; hex 2's heat moves, withheld;
    // hex 3 opened again enters, and nothing of hex 2 came between.
    root(r#"set board {state: "shut"} where hex = 3"#);
    hear(&mut ss, &mut sh, &|h| changes(h).len() == 1);
    assert!(changes(&sh)[0].contains(r#""dels":[3]"#), "{sh}");
    root("set board {heat: 8} where hex = 2");
    root(r#"set board {state: "open"} where hex = 3"#);
    hear(&mut ss, &mut sh, &|h| changes(h).len() == 2);
    let open = changes(&sh)[1];
    assert!(
        open.contains(r#""id":3,"#) && !open.contains(r#""id":2,"#),
        "{sh}"
    );
}

/// A rule's field list parses as `update`'s, and `read` beside it is
/// refused, the list a line's own or let go of; on a line of its own it
/// shows every field.
#[test]
fn a_field_list_is_read_as_updates_is() {
    for bad in [
        "orders read(",
        "orders read()",
        "orders read(a b)",
        "orders read(1a)",
        "orders read(a.b)",
        "orders read(a) where new.x = 1",
        "orders read(pickup),read where courier = $jwt.sub",
    ] {
        assert!(Access::new(SECRET, bad).is_err(), "{bad}");
    }
    let n = start_with(
        "orders read(pickup) where courier = $jwt.sub\n\
         orders read where courier = $jwt.sub\n",
        SETUP,
        false,
    );
    let c = n.token(r#"{"sub":"c1"}"#);
    let rows = n.rows(&c, "get orders", "");
    assert_eq!(
        text(get(&rows[0], "dropoff")),
        Some("D3"),
        "`read` beside `read(..)` is every field"
    );
}
