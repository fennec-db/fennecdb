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
