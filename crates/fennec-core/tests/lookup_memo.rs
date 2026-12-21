//! A `lookup` level's answer for a key is worked out once a statement:
//! the rows that share a key share its children, `required`'s verdict and
//! a folded level's rows (`MEMO_PAST` in `engine.rs`). What that may never
//! do is change an answer, so every shape here is held to the same answer
//! assembled from plain `get`s, a parent at a time, over keys that many
//! parents share and buckets past the point where a level keeps its
//! answer; and what it is for -- each key's children tested once,
//! whatever the parents -- is held by the counts `explain` gives and a
//! call is charged, never by a time.

use fennec_core::prelude::*;

fn run(db: &mut Database, sql: &str) {
    for stmt in fennec_ql::parse(sql).expect("parse") {
        db.execute(&stmt).unwrap_or_else(|e| panic!("{sql}: {e}"));
    }
}

fn rows(db: &Database, sql: &str, params: &[Value]) -> ResultSet {
    let stmt = fennec_ql::parse_one(sql).expect("parse");
    match db.query(&stmt, params) {
        Ok(Response::Rows(rs)) => rs,
        other => panic!("{sql}: {other:?}"),
    }
}

fn ids(rs: &ResultSet) -> Vec<u64> {
    rs.rows.iter().map(|r| r.id).collect()
}

fn count(db: &Database, sql: &str) -> i64 {
    match &rows(db, sql, &[]).rows[0].values[..] {
        [Value::Int(n)] => *n,
        other => panic!("{sql}: {other:?}"),
    }
}

/// The steps `explain` names for `sql`.
fn plan(db: &Database, sql: &str) -> Vec<String> {
    let stmt = fennec_ql::parse_one(&format!("explain {sql}")).expect("parse");
    let rs = db.query(&stmt, &[]).unwrap();
    let rs = rs.rows().unwrap();
    (rs.rows.iter())
        .map(|r| match &r.values[..] {
            [Value::Text(s)] => s.clone(),
            other => panic!("{other:?}"),
        })
        .collect()
}

fn says(db: &Database, sql: &str, step: &str) {
    let steps = plan(db, sql);
    assert!(
        steps.iter().any(|s| s == step),
        "{sql}: no step `{step}` in\n{}",
        steps.join("\n")
    );
}

/// `n` documents of `make(i)`, put in lists of a thousand.
fn put(db: &mut Database, c: &str, n: usize, make: impl Fn(usize) -> String) {
    let all: Vec<String> = (0..n).map(make).collect();
    for chunk in all.chunks(1_000) {
        run(db, &format!("put {c} [{}]", chunk.join(", ")));
    }
}

/// `parents` rows of `a` and `children` of `b` and of `c`, every one under
/// the key 1: `b`'s `v` and `c`'s `w` run from 1 to `children`.
fn one_key(parents: usize, children: usize) -> Database {
    fennec_ql::install();
    let mut db = Database::new();
    run(
        &mut db,
        "create collection a (s int, n int);
         create collection b (s int @hash, t int, v int);
         create collection c (t int @hash, w int)",
    );
    put(&mut db, "a", parents, |i| format!("{{s: 1, n: {i}}}"));
    put(&mut db, "b", children, |i| {
        format!("{{s: 1, t: 1, v: {}}}", i + 1)
    });
    put(&mut db, "c", children, |i| {
        format!("{{t: 1, w: {}}}", i + 1)
    });
    db
}

/// 10 000 parents under one key whose 1 000 children `required` passes
/// none of: the bucket is walked once, not once a parent -- ten million
/// tests for an answer of 0, all under the read lock, before the level
/// kept its answer.
#[test]
fn parents_sharing_a_key_test_its_children_once() {
    let db = one_key(10_000, 1_000);
    let none = "get a count lookup b on s = s required where v < 0";
    assert_eq!(count(&db, none), 0);
    says(
        &db,
        none,
        "required: from the parent side, 10000 parents probed in b, 1000 children tested, 0 kept",
    );
    // A verdict that holds is kept as well: the walk finds the last child.
    let last = "get a count lookup b on s = s required where v >= 1000";
    assert_eq!(count(&db, last), 10_000);
    says(
        &db,
        last,
        "required: from the parent side, 10000 parents probed in b, 1000 children tested, \
         10000 kept",
    );
    // A page stops at its parents, as it did.
    let page = "get a limit 20 lookup b on s = s required where v >= 1000";
    assert_eq!(rows(&db, page, &[]).rows.len(), 20);
    says(
        &db,
        page,
        "required: from the parent side, 20 of 10000 parents probed in b, 1000 children \
         tested, 20 kept",
    );
}

/// Three levels, each `required`: each key's children are tested once at
/// every level, so the chain costs its buckets, not their product -- ten
/// million tests here, without what a level keeps. Its sizes are small so
/// that a chain answered without it fails in seconds rather than hours.
#[test]
fn a_chain_of_three_levels_costs_its_buckets_once() {
    let db = one_key(1_000, 100);
    let none = "get a count lookup b on s = s required lookup c on t = t required where w < 0";
    assert_eq!(count(&db, none), 0);
    says(
        &db,
        none,
        "required: from the parent side, 1000 parents probed in b, 200 children tested, 0 kept",
    );
    // The last of `c`'s children holds for every one of `b`'s.
    let last = "get a count lookup b on s = s required lookup c on t = t required where w >= 100";
    assert_eq!(count(&db, last), 1_000);
    says(
        &db,
        last,
        "required: from the parent side, 1000 parents probed in b, 101 children tested, \
         1000 kept",
    );
}

/// A call is charged every level's tests (`--call-max-rows`), and a kept
/// key's once: the scan's 1 000 parents and each bucket's 100 children,
/// whether a `required` level or a level's own `where` drops them, a level
/// folds them, or a `required` level is asked of groups. A key of 10
/// children, never kept, is worked out again for each parent and charged
/// each time: 11 000, the bound a call over such keys is sized by.
/// `required` answered from the child side is charged its bucket and what
/// the level below it tested.
#[test]
fn a_call_is_charged_each_keys_children_once() {
    let mut db = one_key(1_000, 100);
    run(
        &mut db,
        "create collection d (s int @hash, v int);
         create collection o (k int);
         create collection l (o int @hash, sku int @hash, t int)",
    );
    put(&mut db, "d", 10, |i| format!("{{s: 1, v: {i}}}"));
    put(&mut db, "o", 1_000, |i| format!("{{k: {i}}}"));
    put(&mut db, "l", 100, |i| {
        format!("{{o: {}, sku: 1, t: 1}}", i * 7 + 1)
    });
    // `required` answered from the child side: the 100 lines `sku = 1`
    // names against 1 000 orders.
    let child_side = "get o count lookup l on o = id required where sku = 1 \
                      lookup c on t = t required where w < 0";
    assert_eq!(count(&db, child_side), 0);
    says(
        &db,
        child_side,
        "required: from the child side, 100 children in a hash bucket, 0 of 1000 parents kept",
    );
    run(
        &mut db,
        "create statement kept() public as
           get a select n lookup b on s = s required select v where v < 0;
         create statement deep() public as
           get a select n lookup b on s = s required select v
             lookup c on t = t required select w where w < 0;
         create statement level() public as
           get a select n lookup b on s = s select v where v < 0;
         create statement folded() public as
           get a select n lookup b on s = s select count() as k where v < 0;
         create statement groups() public as
           get a select n, min(s) as s group n
             lookup b on s = s required select v where v < 0;
         create statement child() public as
           get o select k lookup l on o = id required select t where sku = 1
             lookup c on t = t required select w where w < 0;
         create statement small() public as
           get a select n lookup d on s = s select v where v < 0;
         create statement small_required() public as
           get a select n lookup d on s = s required select v where v < 0",
    );
    for (name, rows) in [
        ("kept", 1_100),
        ("deep", 1_200),
        ("level", 1_100),
        ("folded", 1_100),
        ("groups", 1_100),
        ("child", 1_200),
        ("small", 11_000),
        ("small_required", 11_000),
    ] {
        db.set_call_max_rows(rows);
        run(&mut db, &format!("call {name}"));
        db.set_call_max_rows(rows - 1);
        let call = fennec_ql::parse_one(&format!("call {name}")).unwrap();
        let e = db.execute(&call).unwrap_err().to_string();
        assert!(e.contains("--call-max-rows"), "{name}: {e}");
    }
}

/// `a`: 300 rows, `s` a third each of 0, 1 and 2 but every 50th left
/// out, `g` the tenth they fall in. `b` and `b2` (the same documents,
/// `b2` keyed by an index over several fields its `order` walks): 120
/// children a key, `v` 0 to 359, `t` its `s`. `c`: 100 children each of
/// `t` 0 to 3, `w` 0 to 399.
fn spread() -> Database {
    let mut db = Database::new();
    run(
        &mut db,
        "create collection a (s int, g int);
         create collection b (s int @hash, t int, v int);
         create collection b2 (s int, t int, v int, @sorted(s, v desc));
         create collection c (t int @hash, w int)",
    );
    put(&mut db, "a", 300, |i| match i % 50 {
        49 => format!("{{g: {}}}", i % 10),
        _ => format!("{{s: {}, g: {}}}", i % 3, i % 10),
    });
    for b in ["b", "b2"] {
        put(&mut db, b, 360, |i| {
            format!("{{s: {}, t: {}, v: {i}}}", i % 3, i % 3)
        });
    }
    put(&mut db, "c", 400, |i| format!("{{t: {}, w: {i}}}", i % 4));
    db
}

/// The rows of the level above and, for each, its key `s`.
fn parents(db: &Database, sql: &str) -> Vec<(u64, Value)> {
    let rs = rows(db, sql, &[]);
    let at = rs
        .columns
        .iter()
        .position(|c| c == "s")
        .expect("an `s` column");
    (rs.rows.iter())
        .map(|r| (r.id, r.values[at].clone()))
        .collect()
}

/// `sql`'s rows for one key, none for a null.
fn under(db: &Database, sql: &str, key: &Value) -> Vec<u64> {
    match key {
        Value::Null => Vec::new(),
        k => ids(&rows(db, sql, std::slice::from_ref(k))),
    }
}

/// Each parent's group of `rs`, as ids.
fn groups(rs: &ResultSet) -> Vec<Vec<u64>> {
    let level = rs.nested.as_ref().expect("a level");
    (level.groups.iter())
        .map(|g| g.iter().map(|r| r.id).collect())
        .collect()
}

#[test]
fn shared_keys_answer_as_a_parent_at_a_time() {
    let db = spread();
    let page = "get a select id, s";
    let all = parents(&db, page);
    // Each parent's children, picked and put in order: one bucket walked,
    // and one run of the index walked in the level's order.
    for (c, filter) in [("b", "v >= 330"), ("b2", "v < 100")] {
        let q = format!("{page} lookup {c} on s = s select id where {filter} order v desc limit 3");
        let got = groups(&rows(&db, &q, &[]));
        let one = format!("get {c} select id where s = $1 and {filter} order v desc limit 3");
        let want: Vec<_> = all.iter().map(|(_, s)| under(&db, &one, s)).collect();
        assert_eq!(got, want, "{q}");
    }
    // `required`: a key with no child that passes drops its parents, one
    // with a last child that passes keeps them, a null key drops its own.
    for c in ["b", "b2"] {
        let q = format!("{page} lookup {c} on s = s required where v >= 358");
        let kept: Vec<_> = (all.iter())
            .filter(|(_, s)| matches!(s, Value::Int(1 | 2)))
            .map(|(id, _)| *id)
            .collect();
        assert_eq!(ids(&rows(&db, &q, &[])), kept, "{q}");
    }
    // Three levels: `b` held to `c` under its `t`, each of `b`'s keys
    // shared by a hundred parents and each of `c`'s by forty children.
    let q = format!(
        "{page} lookup b on s = s required select id limit 2 \
         lookup c on t = t required select id where w >= 390 order w desc limit 2"
    );
    let rs = rows(&db, &q, &[]);
    let first = "get b select id, t where s = $1 order id limit 2";
    let deepest = "get c select id where t = $1 and w >= 390 order w desc limit 2";
    let mut want_b = Vec::new();
    let mut want_c = Vec::new();
    for (_, s) in &all {
        let bs = match s {
            Value::Null => Vec::new(),
            k => rows(&db, first, std::slice::from_ref(k)).rows,
        };
        want_b.push(bs.iter().map(|r| r.id).collect::<Vec<_>>());
        for r in bs {
            want_c.push(under(&db, deepest, &r.values[1]));
        }
    }
    let kept: Vec<u64> = (all.iter())
        .filter(|(_, s)| !s.is_null())
        .map(|(id, _)| *id)
        .collect();
    assert_eq!(ids(&rs), kept, "{q}");
    let level_b = rs.nested.as_ref().unwrap();
    let got_b: Vec<Vec<u64>> = level_b
        .groups
        .iter()
        .map(|g| g.iter().map(|r| r.id).collect())
        .collect();
    let want_b: Vec<_> = want_b.into_iter().filter(|g| !g.is_empty()).collect();
    assert_eq!(got_b, want_b, "{q}");
    let level_c = level_b.nested.as_ref().unwrap();
    let got_c: Vec<Vec<u64>> = level_c
        .groups
        .iter()
        .map(|g| g.iter().map(|r| r.id).collect())
        .collect();
    assert_eq!(got_c, want_c, "{q}");
    // Folded: each parent's children counted and summed.
    let q = format!("{page} lookup b on s = s select count() as n, sum(v) as sv where v >= 200");
    let level = rows(&db, &q, &[]).nested.unwrap();
    let one = "get b select count() as n, sum(v) as sv where s = $1 and v >= 200";
    for ((_, s), group) in all.iter().zip(&level.groups) {
        let want = match s {
            Value::Null => vec![Value::Int(0), Value::Null],
            k => rows(&db, one, std::slice::from_ref(k)).rows[0]
                .values
                .clone(),
        };
        assert_eq!(group[0].values, want, "{q}: {s:?}");
    }
    // Off groups: ten rows of the level above whose keys are one `min`.
    let groups_q = "get a select g, min(s) as s group g";
    let tops = parents(&db, groups_q);
    let q = format!("{groups_q} lookup b on s = s select id where v >= 300 order v desc limit 2");
    let got = groups(&rows(&db, &q, &[]));
    let one = "get b select id where s = $1 and v >= 300 order v desc limit 2";
    let want: Vec<_> = tops.iter().map(|(_, s)| under(&db, one, s)).collect();
    assert_eq!(got, want, "{q}");
    for (filter, n) in [("v >= 357", 10), ("v >= 358", 0)] {
        let q = format!("{groups_q} lookup b on s = s required where {filter}");
        assert_eq!(rows(&db, &q, &[]).rows.len(), n, "{q}");
    }
}
