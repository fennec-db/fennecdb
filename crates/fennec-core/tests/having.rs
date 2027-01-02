//! `having` keeps the groups a condition holds for, over their keys, the
//! list's columns by name and any aggregate; `count` after it counts them.
//! The ordered funnel -- visitors whose first finish is no earlier than
//! their first start -- shipped a row a visitor to the client to compare.

use fennec_core::prelude::*;

fn run(db: &mut Database, sql: &str) {
    db.execute(&fennec_ql::parse_one(sql).expect("parse"))
        .unwrap_or_else(|e| panic!("{sql}: {e}"));
}

fn rows(db: &Database, sql: &str) -> Vec<Vec<Value>> {
    let stmt = fennec_ql::parse_one(sql).unwrap_or_else(|e| panic!("{sql}: {e}"));
    match db.query(&stmt, &[]) {
        Ok(Response::Rows(rs)) => rs.rows.into_iter().map(|r| r.values).collect(),
        other => panic!("{sql}: {other:?}"),
    }
}

/// The rows `sql` answers, each its values.
fn told(db: &Database, sql: &str) -> String {
    let row = |r: Vec<Value>| {
        let values = r.iter().map(|v| match v {
            Value::Text(t) => t.to_string(),
            Value::Int(n) => n.to_string(),
            v => format!("{v:?}"),
        });
        values.collect::<Vec<_>>().join(" ")
    };
    let rows = rows(db, sql).into_iter().map(row);
    rows.collect::<Vec<_>>().join(", ")
}

fn err(db: &Database, sql: &str) -> String {
    match fennec_ql::parse_one(sql) {
        Err(e) => e.to_string(),
        Ok(s) => db.query(&s, &[]).unwrap_err().to_string(),
    }
}

fn funnel() -> Database {
    let mut db = Database::new();
    run(
        &mut db,
        "create collection e (user text, name text, at int)",
    );
    // u1 starts then finishes, u2 finishes before it starts, u3 only
    // starts, u4 starts twice and finishes after the first, u5 views.
    run(
        &mut db,
        r#"put e [{user: "u1", name: "start", at: 1}, {user: "u1", name: "finish", at: 5},
                  {user: "u2", name: "finish", at: 2}, {user: "u2", name: "start", at: 3},
                  {user: "u3", name: "start", at: 4},
                  {user: "u4", name: "start", at: 9}, {user: "u4", name: "start", at: 2},
                  {user: "u4", name: "finish", at: 6}, {user: "u5", name: "view", at: 1}]"#,
    );
    db
}

#[test]
fn having_keeps_the_groups_it_holds_for_and_count_counts_them() {
    let db = funnel();
    let firsts = "get e select user, min(case when name = \"start\" then at end) as a, \
                  min(case when name = \"finish\" then at end) as b \
                  where name in [\"start\", \"finish\"] group user";
    assert_eq!(
        rows(&db, &format!("{firsts} having b >= a")),
        [
            vec![Value::Text("u1".into()), Value::Int(1), Value::Int(5)],
            vec![Value::Text("u4".into()), Value::Int(2), Value::Int(6)],
        ]
    );
    // Those who started at all: a null is not a value.
    assert_eq!(
        rows(&db, &format!("{firsts} having a != null count")),
        [vec![Value::Int(4)]]
    );
    // The funnel's last step in one statement: one row, not one a visitor.
    assert_eq!(
        rows(&db, &format!("{firsts} having b >= a count")),
        [vec![Value::Int(2)]]
    );
    // An aggregate the list does not hold, a key, and `and`.
    assert_eq!(
        rows(
            &db,
            "get e select user, max(at) as last group user having count(*) >= 2 and user != \"u2\""
        ),
        [
            vec![Value::Text("u1".into()), Value::Int(5)],
            vec![Value::Text("u4".into()), Value::Int(9)],
        ]
    );
    // Before the order and the page.
    assert_eq!(
        rows(
            &db,
            "get e select user, count(*) as n group user having n >= 2 order n desc limit 1"
        ),
        [vec![Value::Text("u4".into()), Value::Int(3)]]
    );
    // None passing: no rows, and a count of none.
    assert!(rows(
        &db,
        "get e select user, count(*) as n group user having n > 9"
    )
    .is_empty());
    assert_eq!(
        rows(
            &db,
            "get e select user, count(*) group user having count(*) > 9 count"
        ),
        [vec![Value::Int(0)]]
    );
    // `count` after `group` without `having` counts every group.
    assert_eq!(
        rows(&db, "get e select user, count(*) group user count"),
        [vec![Value::Int(5)]]
    );
}

/// A key worked out of the rows, written out again in a `having`, is that key,
/// whatever the list calls it: read by its names, where a column has the name of
/// the field in it, `having n / 10 > 5` asked the column, divided once more. What
/// is not written as a key is goes by the names, as it did.
#[test]
fn a_having_reads_a_key_it_writes_again() {
    let mut db = Database::new();
    run(&mut db, "create collection t (n int, q int, s text nocase)");
    run(
        &mut db,
        "put t [{n: 10, q: 1, s: 'a'}, {n: 60, q: 2, s: 'b'}, {n: 65, q: 3, s: 'B'}, {n: 900, q: 70, s: 'c'}]",
    );
    let first = |sql: &str| -> Vec<Value> {
        let mut out: Vec<Value> = rows(&db, sql).into_iter().map(|r| r[0].clone()).collect();
        out.sort_by(|a, b| a.cmp_value(b));
        out
    };
    let ints = |of: &[i64]| of.iter().map(|&n| Value::Int(n)).collect::<Vec<_>>();
    // Each as PostgreSQL answers it, but for what the last five name, which it
    // refuses.
    for (sql, want) in [
        ("select n / 10 as n, count(*) as c from t group by 1 having n / 10 > 5", ints(&[6, 90])),
        ("select n / 10 as m, count(*) as c from t group by 1 having n / 10 > 5", ints(&[6, 90])),
        ("get t select n / 10 as n, count(*) as c group n having n / 10 > 5", ints(&[6, 90])),
        ("select -n as n, count(*) as c from t group by 1 having -n < -50", ints(&[-900, -65, -60])),
        ("select max(q) as n, count(*) as c from t group by n / 10 having n / 10 > 5", ints(&[3, 70])),
        ("select n / 10 as n, count(*) as c from t group by 1 having n / 10 > 5 and n / 10 < 50", ints(&[6])),
        ("select n / 10 as n, count(*) as c from t group by 1 having coalesce(n / 10, 0) in (1, 6)", ints(&[1, 6])),
        ("select n / 10 as n, count(*) as c from t group by 1 having count(*) = n / 10 - 4", ints(&[6])),
        ("select z.n / 10 as m, count(*) as c from t z group by 1 having z.n / 10 > 5", ints(&[6, 90])),
        ("select max(q) as q, lower(s) as s from t group by 2 having lower(s) = 'b'", ints(&[3])),
        ("select n / 10 as n, sum(n) as t from t group by 1 having sum(n / 10) > 10", ints(&[6, 90])),
        // The column, by its name.
        ("select n / 10 as n, count(*) as c from t group by 1 having n > 5", ints(&[6, 90])),
        ("select n / 10 as n, count(*) as c from t group by 1 having n / 10.0 > 5", ints(&[90])),
        ("select n / 10 as n, count(*) as c from t group by 1 having n / 9 > 5", ints(&[90])),
        ("select n / 10 as n, count(*) as c from t group by 1 having n + 1 > 60", ints(&[90])),
        ("select max(q) as q, count(*) as c from t group by s having q > 2", ints(&[3, 70])),
    ] {
        assert_eq!(first(sql), want, "{sql}");
    }
    assert_eq!(
        rows(
            &db,
            "get t select n / 10 as n, count(*) group n having n / 10 > 5 count"
        ),
        [ints(&[2])]
    );
    // A level's, over each parent's children.
    run(&mut db, "create collection u (t_id int @hash, v int)");
    run(
        &mut db,
        "put u [{t_id: 1, v: 7}, {t_id: 1, v: 30}, {t_id: 2, v: 90}]",
    );
    let stmt = fennec_ql::parse_one(
        "get t select id where id < 3 lookup u on t_id \
         select v / 10 as v, count(*) as c group v having v / 10 > 2",
    )
    .unwrap();
    let Ok(Response::Rows(rs)) = db.query(&stmt, &[]) else {
        panic!("rows");
    };
    let levels = format!("{:?}", rs.nested);
    assert!(
        levels.contains("Int(3)") && levels.contains("Int(9)"),
        "{levels}"
    );
    assert!(!levels.contains("Int(0)"), "{levels}");
    // One not written as a key is told what it was told.
    let e = err(
        &db,
        "select n / 10 as m, count(*) as c from t group by 1 having n / 9 > 5",
    );
    assert!(e.contains("neither aggregated nor grouped by"), "{e}");
}

/// With its table's name before it the key is that key too, where the list gives
/// the field's name to something else: refused as a field the list hides, though
/// 0.2.0 and 1.0.0-rc.1 answered each whose label keeps what it asks.
#[test]
fn a_key_written_again_may_name_its_table() {
    let mut db = Database::new();
    run(&mut db, "create collection t (n int, q int, s text)");
    run(
        &mut db,
        "put t [{n: 10, q: 1, s: 'A'}, {n: 60, q: 2, s: 'b'}, {n: 65, q: 3, s: 'B'}]",
    );
    run(&mut db, "create collection u (t_id int @hash, s text)");
    run(
        &mut db,
        "put u [{t_id: 2, s: 'x'}, {t_id: 3, s: 'Y'}, {t_id: 3, s: 'y'}]",
    );
    let count = |sql: &str| rows(&db, sql).len();
    for (sql, want) in [
        ("select z.n / 10 as n, count(*) as c from t z group by 1 having z.n / 10 > 5", 1),
        ("select n / 10 as n, count(*) as c from t z group by 1 having coalesce(z.n / 10, 0) = 6", 1),
        ("select lower(z.s) as s, count(*) as c from t z group by 1 having lower(z.s) <> 'b'", 1),
        ("select lower(z.s) as s, z.q as q, count(*) as c from t z group by 1, 2 having lower(z.s) = 'b' and z.q > 2", 1),
        // A key that is a field, whose name another column has.
        ("select z.s as n, z.n as s, count(*) as c from t z group by 1, 2 having z.s = 'b'", 1),
        // Of a join's either table, and not the other's field of its name.
        ("select lower(u.s) as s, count(*) as c from t z join u on u.t_id = z.id group by 1 having lower(u.s) = 'y'", 1),
    ] {
        assert_eq!(count(sql), want, "{sql}");
    }
    // An inner `get` in a `having` is refused as that, whatever its sides hold.
    let e = err(
        &db,
        "select n in (select id from u) as n, count(*) as c from t group by 1 \
         having n in (select id from u)",
    );
    assert!(e.contains("is answered before a query runs"), "{e}");
    let hidden = "names another item of the list: give the item another name";
    for sql in [
        "select z.s, sum(z.n) as n from t z group by z.s having z.n > 100",
        "select z.n / 10 as n, count(*) as c from t z group by 1 having z.n / 9 > 5",
        "select lower(z.s) as s, count(*) as c from t z group by 1 having lower(z.s) = z.s",
    ] {
        let e = fennec_ql::parse_one(sql).unwrap_err().to_string();
        assert!(e.contains(hidden), "{sql}: {e}");
    }
    // The other table's field of its name, which no group of one table's holds.
    let e = err(
        &db,
        "select lower(u.s) as s, count(*) as c from t z join u on u.t_id = z.id group by 1 \
         having lower(z.s) = 'y'",
    );
    assert!(e.contains("over a join reads one table's columns"), "{e}");
}

/// A JOIN read as one table's `get` has the key it is joined on by that table's
/// name for it, and every `id` was it: an order took `user_id`'s, the groups of
/// `u.id, o.id` were made of `u.id` alone, and a `delete` by their `having` took
/// rows no group held. Each answer here is PostgreSQL 17's.
#[test]
fn a_join_s_keys_are_told_apart_by_their_tables() {
    let mut db = Database::new();
    for sql in [
        "create collection users (name text)",
        "create collection orders (user_id int @hash, n int, s text)",
        "put users [{id: 1, name: 'Ada'}, {id: 2, name: 'Bob'}, {id: 3, name: 'Cem'}]",
        "put orders [{id: 1, user_id: 3, n: 5, s: 'a'}, {id: 2, user_id: 2, n: 1, s: 'c'},
                     {id: 3, user_id: 1, n: 5, s: 'b'}, {id: 4, user_id: 2, n: 3, s: 'a'},
                     {id: 5, user_id: 1, n: 1, s: 'c'}, {id: 6, user_id: 3, n: 2, s: 'b'}]",
    ] {
        run(&mut db, sql);
    }
    let joined = |sql: &str| sql.replace(" J", " from users u join orders o on o.user_id = u.id");
    // Some written out, for the corpus to hold.
    for (sql, want) in [
        ("select distinct o.id, o.user_id from users u join orders o on o.user_id = u.id order by id limit 3", "1 3, 2 2, 3 1"),
        ("select distinct o.id J order by id desc limit 2", "6, 5"),
        ("select distinct o.n as id, o.s as user_id J order by id, user_id", "1 c, 2 b, 3 a, 5 a, 5 b"),
        ("select distinct o.n as c J order by o.n desc", "5, 3, 2, 1"),
        ("select distinct u.id as who, o.n as id J order by u.id, o.n desc limit 3", "1 5, 1 1, 2 3"),
        ("select u.id, o.id as sale, count(*) from users u join orders o on o.user_id = u.id group by u.id, o.id order by 2 limit 3", "3 1 1, 2 2 1, 1 3 1"),
        ("select o.user_id / 2 as id, count(*) from users u join orders o on o.user_id = u.id group by 1 order by 1", "0 2, 1 4"),
        ("select lower(o.s) as id, count(*) J group by 1 order by 1", "a 2, b 2, c 2"),
        ("select u.id as who, max(o.id) as id from users u join orders o on o.user_id = u.id group by u.id order by u.id", "1 5, 2 4, 3 6"),
        ("select u.id as who, count(*) as id J group by u.id having u.id > 1 order by who", "2 2, 3 2"),
        ("select o.n as s, o.s as n, count(*) J group by o.n, o.s having o.n > 2 and o.s <> 'b' order by o.s", "3 a 1, 5 a 1"),
        ("select count(o.n) as s, o.s as n J group by o.s having count(o.n) = 2 order by o.s limit 2", "2 a, 2 b"),
        ("select o.s, max(o.id) as id J group by o.s having max(o.id) > 4 order by max(o.id)", "c 5, b 6"),
        ("select u.id, count(*) as c J group by u.id order by count(*) desc, u.id limit 2", "1 2, 2 2"),
        ("select o.n, u.id as x, count(*) J group by u.id, o.n having u.id < 3 and o.n in (1, 3) order by u.id, 1", "1 1 1, 1 2 1, 3 2 1"),
        // `having` reads a name of the list too, written with no table.
        ("select u.id as who, count(*) as id J group by u.id having who > 1 and count(*) = 2 order by 1", "2 2, 3 2"),
        ("select o.s as id, count(*) as c J group by o.s having id > 'a' order by id", "b 2, c 2"),
    ] {
        assert_eq!(told(&db, &joined(sql)), want, "{sql}");
    }
    // What the names do not say is refused, naming the one it is of.
    for (sql, why) in [
        (
            "select u.id, count(*) from users u join orders o on o.user_id = u.id group by u.id, o.id",
            "`o.id` is the field, and `id` names another item",
        ),
        (
            "select u.id, count(*) from users u join orders o on o.user_id = u.id group by u.id order by o.id",
            "`o.id` is the field, and `id` names another item",
        ),
        (
            "select distinct u.id J order by o.id",
            "`o.id` is the field, and `id` names another item",
        ),
        (
            "select u.id, count(*) from users u join orders o on o.user_id = u.id group by u.id having o.id > 2",
            "`o.id` is the field, and `id` names another item",
        ),
        (
            "select u.id as who, count(*) J group by u.id having o.id > 2",
            "`id` is neither aggregated nor grouped by",
        ),
        (
            "select count(*) as user_id J group by u.id",
            "`u.id` is read by the key it is joined on, and `user_id` names another item",
        ),
        (
            "select count(*) as id, o.id as x J group by o.id having id = 1",
            "`id` is a key of the groups too, and `id` names another item",
        ),
        (
            "select count(*) as user_id, u.id as x J group by u.id having user_id = 2",
            "`user_id` is a key of the groups too",
        ),
        (
            "select max(u.id), count(*) J group by o.s order by max(o.id)",
            "`max(o.id)` is an aggregate the list does not hold",
        ),
        (
            "delete from users where id in (select u.id from users u join orders o on o.user_id = u.id group by u.id, o.id having count(*) > 1)",
            "`o.id` is the field, and `id` names another item",
        ),
    ] {
        let e = err(&db, &joined(sql));
        assert!(e.contains(why), "{sql}: {e}");
    }
}

/// An order's key over groups is the item it is: `count(*)` was looked for by its
/// label, `count`, and found the sum called so; and what the list renames was no
/// column of it.
#[test]
fn an_order_over_groups_is_by_the_item_it_is() {
    let mut db = Database::new();
    run(&mut db, "create collection t (s text, n int)");
    run(
        &mut db,
        "put t [{s: 'a', n: 9}, {s: 'b', n: 1}, {s: 'b', n: 2}, {s: 'c', n: 5}]",
    );
    for (sql, want) in [
        ("select s as n, count(*) as c, sum(n) as count from t group by s order by count(*) desc, 1", "b 2 3, a 1 9, c 1 5"),
        ("select s as n, count(*) as c, sum(n) as count from t group by s order by count desc", "a 1 9, c 1 5, b 2 3"),
        ("get t select s as n, count(*) as c, sum(n) as count group s order count(*) desc, n", "b 2 3, a 1 9, c 1 5"),
        ("select s as k, max(n) as most from t group by s order by s desc", "c 5, b 2, a 9"),
        ("select z.s as k, max(n) as most from t z group by z.s order by z.s desc", "c 5, b 2, a 9"),
        ("select z.s as k, max(n) as most from t z group by z.s order by max(z.n) desc", "a 9, c 5, b 2"),
        ("select distinct z.s as k from t z order by z.s desc", "c, b, a"),
        ("select z.s as k from t z group by z.s order by s desc", "c, b, a"),
        // A field the list calls something else, beside an item of its name.
        ("select z.s as k, sum(z.n) as s from t z group by z.s having z.s > 'a' order by z.s desc", "c 5, b 3"),
    ] {
        assert_eq!(told(&db, sql), want, "{sql}");
    }
    // A level's too, over each parent's children.
    run(&mut db, "create collection p (name text)");
    run(
        &mut db,
        "create collection c (p_id int @hash, v int, n int)",
    );
    run(&mut db, "put p {id: 1, name: 'one'}");
    run(
        &mut db,
        "put c [{p_id: 1, v: 1, n: 9}, {p_id: 1, v: 2, n: 1}, {p_id: 1, v: 2, n: 1}]",
    );
    for list in [
        "v, count(*)",
        "v, count(*) as c",
        "v as n, sum(n) as count, count(*) as c",
    ] {
        let sql =
            format!("get p lookup c on p_id select {list} group v order count(*) desc limit 1");
        let stmt = fennec_ql::parse_one(&sql).unwrap();
        let Ok(Response::Rows(rs)) = db.query(&stmt, &[]) else {
            panic!("{sql}");
        };
        let level = format!("{:?}", rs.nested);
        assert!(level.contains("values: [Int(2), "), "{sql}: {level}");
    }
    for sql in [
        "get p lookup c on p_id select v, sum(n) as count group v order count(*) desc",
        "select s, sum(n) as count from t group by s order by count(*) desc",
        "get t select s, sum(n) as count group s order count(*) desc",
    ] {
        let e = err(&db, sql);
        assert!(e.contains("`order count(*)`: not a column"), "{sql}: {e}");
    }
}

/// A `having` as deep as an expression goes, around a wide call, is looked through
/// for the group's keys once, not once for each of its levels.
#[test]
fn a_deep_having_is_looked_through_once() {
    let run = || {
        let mut db = Database::new();
        run(&mut db, "create collection t (n int)");
        run(&mut db, "put t [{n: 10}, {n: 60}]");
        let wide = vec!["1"; 20_000].join(",");
        let deep = format!("{}coalesce({wide}){}", "(".repeat(400), " + 1)".repeat(400));
        let took = |key: &str| {
            let sql =
                format!("select {key} as k, count(*) as c from t group by 1 having {deep} > 0");
            let start = std::time::Instant::now();
            assert_eq!(rows(&db, &sql).len(), 2, "{key}");
            start.elapsed()
        };
        // Beside the same under a key that is a field, for which nothing is
        // looked for: 40 to 170 times its time where each level was.
        let plain = took("n");
        let worked = took("n / 10");
        assert!(
            worked < plain * 8 + std::time::Duration::from_secs(2),
            "{worked:?} beside {plain:?}"
        );
    };
    // Half a connection's stack, a debug build's frames five times as large.
    let half = if cfg!(debug_assertions) { 16 } else { 4 };
    let thread = std::thread::Builder::new().stack_size(half << 20);
    thread.spawn(run).unwrap().join().unwrap();
}

#[test]
fn what_having_refuses() {
    let db = funnel();
    for (sql, says) in [
        (
            "get e select count(*) having count(*) > 1",
            "follows `group`",
        ),
        (
            "get e select user, count(*) group user having at > 1",
            "neither aggregated",
        ),
        (
            "get e select user, count(*) group user having count(*) > 1 limit 2 count",
            "`count` cannot be used together with `limit`",
        ),
    ] {
        let e = err(&db, sql);
        assert!(e.contains(says), "{sql}: {e}");
    }
}
