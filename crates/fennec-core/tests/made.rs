//! What a statement makes for a row out of values it was given or the row
//! holds is at most 16 MiB (`query::MAX_MADE`), and what it makes over all
//! its rows out of what it was given 256 (`query::MAX_MADE_OVER`), refused
//! before it is made and its block put back: lengths a request's few bytes
//! multiply, by themselves or by the rows.

use fennec_core::prelude::*;
use fennec_core::query::{MAX_MADE, MAX_MADE_OVER, MAX_TAG};

fn run(db: &mut Database, sql: &str, params: &[Value]) -> fennec_core::error::Result<Response> {
    db.execute_with(&fennec_ql::parse_one(sql).expect("parse"), params)
}

fn exec(db: &mut Database, sql: &str, params: &[Value]) {
    run(db, sql, params).unwrap_or_else(|e| panic!("{sql}: {e}"));
}

fn refused(db: &mut Database, sql: &str, params: &[Value]) -> String {
    match run(db, sql, params) {
        Ok(_) => panic!("{sql}: not refused"),
        Err(e) => e.to_string(),
    }
}

/// The length of the one row's `s`.
fn length(db: &mut Database, c: &str) -> i64 {
    let r = run(db, &format!("get {c} select len(s) as n"), &[]).expect("len");
    match r.rows().unwrap().rows[0].values[0] {
        Value::Int(n) => n,
        ref v => panic!("{v:?}"),
    }
}

const MOST: &str = "more than 16 MiB, the most a statement makes for one row";

/// A text joined with itself doubles a statement at a time: 30 of them made
/// 80 KB into 86 TB, for a caller who may write one row. The one past the
/// limit is refused, the row as it was, in a `set`, a `put` and a `get`.
#[test]
fn a_text_is_joined_up_to_the_limit() {
    let mut db = Database::new();
    exec(&mut db, "create collection t (s text, u text)", &[]);
    let quarter = Value::Text("x".repeat(MAX_MADE / 4));
    exec(&mut db, "put t {s: $1}", std::slice::from_ref(&quarter));
    exec(&mut db, "set t {s: s + s}", &[]);
    exec(&mut db, "set t {s: s + s}", &[]);
    assert_eq!(length(&mut db, "t"), MAX_MADE as i64);
    for sql in [
        "set t {s: s + s}",
        "set t {s: s + 'x'}",
        "get t select s + 'x' as more",
        "put t {s: $1 + $1 + $1 + $1 + $1}",
    ] {
        let said = refused(&mut db, sql, std::slice::from_ref(&quarter));
        assert_eq!(said, format!("query error: `+` would join {MOST}"), "{sql}");
    }
    // Two fields made of one are the row's together; a parameter is as long
    // as its request.
    let said = refused(&mut db, "set t {u: s, s: s}", &[]);
    assert!(said.contains("a `set` would write into a row"), "{said}");
    assert!(said.contains(MOST), "{said}");
    assert_eq!(length(&mut db, "t"), MAX_MADE as i64);
    exec(
        &mut db,
        "set t {u: $1, s: $1}",
        &[Value::Text("y".repeat(MAX_MADE))],
    );
}

/// An object put into itself twice doubles as a text does.
#[test]
fn an_object_is_put_into_itself_up_to_the_limit() {
    let mut db = Database::new();
    exec(&mut db, "create collection t (m json)", &[]);
    let m = Value::object(vec![("x".into(), Value::Text("y".repeat(1 << 20)))]).expect("m");
    exec(&mut db, "put t {m: $1}", &[m]);
    let mut done = 0;
    let said = loop {
        match run(&mut db, "set t {m.a: m, m.b: m}", &[]) {
            Ok(_) => done += 1,
            Err(e) => break e.to_string(),
        }
        assert!(done < 10, "never refused");
    };
    assert!(said.contains(MOST), "{said}");
    // 1 MB, then 3 and 7, and 15 of 14 written: the next would write 30.
    assert_eq!(done, 3);
}

/// A tag goes around every word marked, an ellipsis at each end of every
/// snippet: 1 024 bytes each at most, refused with how long it is, and what
/// they make of a text held to the limit with it.
#[test]
fn a_tag_is_short_and_a_marked_text_held_to_the_limit() {
    let mut db = Database::new();
    exec(&mut db, "create collection t (s text @text)", &[]);
    let words = MAX_MADE / (2 * MAX_TAG) - 100;
    exec(
        &mut db,
        "put t {s: $1}",
        &[Value::Text("fox ".repeat(words))],
    );
    let tag = |n: usize| Value::Text("i".repeat(n));
    let whole = "get t match s 'fox' select highlight(s, $1, $2)";
    let r = run(&mut db, whole, &[tag(MAX_TAG), tag(MAX_TAG)]).expect("at the limit");
    let Value::Text(h) = &r.rows().unwrap().rows[0].values[0] else {
        panic!("a text")
    };
    assert_eq!(h.len(), words * (4 + 2 * MAX_TAG));
    for (sql, params) in [
        (whole, vec![tag(1), tag(MAX_TAG + 1)]),
        (whole, vec![tag(MAX_TAG + 1), tag(1)]),
        (
            "get t match s 'fox' select snippet(s, 5, $1)",
            vec![tag(MAX_TAG + 1)],
        ),
    ] {
        let said = refused(&mut db, sql, &params);
        assert!(
            said.ends_with("is at most 1024 bytes, and this one 1025"),
            "{said}"
        );
    }
    exec(
        &mut db,
        "set t {s: $1}",
        &[Value::Text("fox ".repeat(words + 100))],
    );
    let said = refused(&mut db, whole, &[tag(MAX_TAG), tag(MAX_TAG)]);
    assert!(said.contains(MOST), "{said}");
}

const OVER: &str = "a statement makes at most 256 MiB over its rows";
const MIB: usize = 1 << 20;

fn text(n: usize) -> Value {
    Value::Text("x".repeat(n))
}

/// A collection of `rows` rows whose `s`, by `index`, is `of`, `n` from 1 on.
fn rows_of(rows: usize, index: &str, of: &str) -> Database {
    let mut db = Database::new();
    let sql = format!("create collection t (n int, s text{index}, u text)");
    exec(&mut db, &sql, &[]);
    for n in 1..=rows {
        exec(
            &mut db,
            &format!("put t {{n: {n}, s: $1}}"),
            &[Value::Text(of.into())],
        );
    }
    db
}

/// A value the request gives is as long as it came wherever an expression
/// hands it on: `new.body` in an upsert's `else set`, SQL's `excluded.body`,
/// a `coalesce` of either or of a parameter. What such an expression makes
/// of the row's own values is held as before.
#[test]
fn a_value_the_request_gives_is_as_long_as_it_came() {
    let mut db = Database::new();
    exec(&mut db, "create collection t (body text, more text)", &[]);
    let long = [text(18 * MIB)];
    let length = |db: &mut Database| {
        let r = run(db, "get t select len(body) as n", &[]).expect("len");
        r.rows().unwrap().rows[0].values[0].clone()
    };
    for sql in [
        "put t {id: 1, body: $1} if absent else set {body: new.body}",
        "insert into t (id, body) values (1, $1) \
         on conflict (id) do update set body = excluded.body",
        "put t {id: 1, body: $1} if absent else set {body: coalesce(new.body, body)}",
        "set t {body: coalesce($1, body)}",
        "set t {body: $1}",
    ] {
        for turn in ["the first", "the second"] {
            exec(&mut db, sql, &long);
            assert_eq!(length(&mut db), Value::Int(18 << 20), "{sql}: {turn}");
        }
    }
    // The row's own beside a given one, 18 MiB.
    let mut held = |sql: &str| {
        let said = refused(&mut db, sql, &[text(MIB)]);
        assert!(said.contains(MOST), "{sql}: {said}");
    };
    held("set t {more: body}");
    held("set t {more: coalesce(body, $1)}");
    held("put t {id: 1, body: $1} if absent else set {more: body, body: new.body}");
}

/// The tags around a text's marks add up over an answer's rows, each of
/// them far under a row's limit: 5 000 rows of 4 KB marked with two tags of
/// 1 KB, a request of 2 KB, ended a process of 2 GB. So do the lists of
/// marks where no tag is asked.
#[test]
fn marks_add_up_over_the_rows() {
    let mut db = rows_of(200, " @text", &"fox ".repeat(7_500));
    let tag = Value::Text("i".repeat(MAX_TAG));
    let sql = |n: usize| format!("get t match s 'fox' select highlight(s, $1, $2) limit {n}");
    let tags = [tag.clone(), tag];
    let most = MAX_MADE_OVER / (2 * MAX_TAG * 7_500);
    let r = run(&mut db, &sql(most), &tags).expect("at the limit");
    assert_eq!(r.rows().unwrap().rows.len(), most);
    let said = refused(&mut db, &sql(most + 1), &tags);
    assert!(said.contains(OVER), "{said}");
    // Ordinary tags over every row.
    let b = [Value::Text("<b>".into()), Value::Text("</b>".into())];
    exec(&mut db, &sql(10_000), &b);
    let bare = |n: usize| format!("get t match s 'fox' select highlight(s) limit {n}");
    let r = run(&mut db, &bare(50), &[]).expect("marks");
    assert_eq!(r.rows().unwrap().rows.len(), 50);
    // A mark given as its two offsets is a list of two in memory.
    let most = MAX_MADE_OVER / (3 * std::mem::size_of::<Value>() * 400_000);
    let mut db = rows_of(most + 1, " @text", &"fox ".repeat(400_000));
    let said = refused(&mut db, &bare(most + 1), &[]);
    assert!(said.contains(OVER), "{said}");
}

/// A parameter put into every row, each copy as long as it came: 1 MiB over
/// 2 000 rows ended a process of 512 MB. Refused past 256 MiB of copies
/// wherever a statement keeps one a row or a group -- a column, a key of
/// `order`, a group's key, its fold, a value `count(distinct ...)` keeps --
/// and where it keeps none, answered.
#[test]
fn a_parameter_is_copied_into_so_many_rows() {
    let mut db = rows_of(100, " @text", "fox");
    let one = [text(8 * MIB)];
    for (sql, most) in [
        ("get t select $1 as x", 33),
        ("get t select s + $1 as x", 33),
        ("get t select coalesce(u, $1) as x", 33),
        ("get t select $1 as x, $1 as y", 17),
        ("get t match s 'fox' select n, $1 as x", 33),
    ] {
        let r = run(&mut db, &format!("{sql} limit {most}"), &one).expect(sql);
        assert_eq!(r.rows().unwrap().rows.len(), most, "{sql}");
        for sql in [sql.to_string(), format!("{sql} limit {}", most + 1)] {
            let said = refused(&mut db, &sql, &one);
            assert!(said.contains(OVER), "{sql}: {said}");
        }
    }
    for sql in [
        "get t order s + $1",
        "get t select n, max(s + $1) as m group n",
        "get t select n, $1 as x group n",
        "get t select $1 + s as k, count() as c group k, n",
        "get t select count(distinct s + u + $1) as c, count(distinct $1) as d",
    ] {
        if sql.contains("distinct") {
            exec(&mut db, "set t {u: 'a'} where n = 1", &[]);
            exec(&mut db, sql, &one);
            for n in 1..=100 {
                exec(&mut db, &format!("set t {{u: 'n{n}'}} where n = {n}"), &[]);
            }
        }
        let said = refused(&mut db, sql, &one);
        assert!(said.contains(OVER), "{sql}: {said}");
    }
    // One a row that is let go of, or a value no longer than the rows'.
    for sql in [
        "get t where s < $1",
        "get t count where s + $1 != 'fox'",
        "get t select coalesce(s, $1) as x",
        "get t select len(s + $1) as x",
        "get t select n, count() as c group n having n < 5 and $1 != 'x'",
    ] {
        exec(&mut db, sql, &one);
    }
}

/// Values of next to no length are counted in the memory they take, 32
/// bytes each and an object's key a text of its own beside its value: a
/// list of 20 000 of them, 78 KB of a request, copied into 2 000 rows was
/// 1.3 GB counted as none, and ended a server of 1 GB for a token that may
/// only read.
#[test]
fn a_value_of_no_length_is_counted_in_the_memory_it_takes() {
    const N: usize = 40_000;
    let mut db = rows_of(240, "", "fox");
    exec(&mut db, "alter collection t add m json", &[]);
    let key = |i: usize| (format!("{i:08}"), Value::Null);
    for (kind, v, bytes) in [
        ("texts", Value::List(vec![text(0); N]), 32),
        ("nulls", Value::List(vec![Value::Null; N]), 32),
        ("numbers", Value::List(vec![Value::Int(1); N]), 32),
        ("lists", Value::List(vec![Value::List(vec![]); N]), 32),
        (
            "keys",
            Value::object((0..N).map(key).collect()).unwrap(),
            72,
        ),
    ] {
        let one = [v];
        // Each row its own 256 bytes, and one row's the statement's own.
        let row = 32 + N * bytes;
        let most = (1..).find(|n| n * (row - 256) > MAX_MADE_OVER + row);
        let most = most.expect("a count") - 1;
        let sql = |n: usize| format!("get t select $1 as x limit {n}");
        let r = run(&mut db, &sql(most), &one).expect(kind);
        assert_eq!(r.rows().unwrap().rows.len(), most, "{kind}");
        let said = refused(&mut db, &sql(most + 1), &one);
        assert!(said.contains(OVER), "{kind}: {said}");
    }
    let one = [Value::List(vec![text(0); N])];
    for sql in [
        "get t order coalesce($1, s) limit 1",
        "get t select n, max(coalesce($1, s)) as m group n",
        "get t select coalesce($1, s) as k, count() as c group k, n",
    ] {
        let said = refused(&mut db, sql, &one);
        assert!(said.contains(OVER), "{sql}: {said}");
    }
    // An object of nothing put into itself: two places and a key a member,
    // 130 bytes, the sixteenth time 8 MiB of them twice over.
    exec(&mut db, "set t {m: {}} where n = 1", &[]);
    let mut done = 0;
    let said = loop {
        match run(&mut db, "set t {m.a: m, m.b: m} where n = 1", &[]) {
            Ok(_) => done += 1,
            Err(e) => break e.to_string(),
        }
        assert!(done < 20, "never refused");
    };
    assert!(said.contains(MOST), "{said}");
    assert_eq!(done, 16);
}

/// A group's fold is held once, by the group and then by its row: as many
/// groups as rows of a `select` are answered, and one more is refused.
#[test]
fn a_fold_is_held_once() {
    let mut db = rows_of(40, "", "fox");
    let one = [text(8 * MIB)];
    let sql = |n: usize| format!("get t select n, max(s + $1) as m where n <= {n} group n");
    let r = run(&mut db, &sql(33), &one).expect("at the limit");
    assert_eq!(r.rows().unwrap().rows.len(), 33);
    let said = refused(&mut db, &sql(34), &one);
    assert!(said.contains(OVER), "{said}");
}

/// A `lookup`'s fold is held once a parent, whatever rows it has: as many
/// parents as the bound takes are answered, and one more is refused.
#[test]
fn a_fold_under_each_parent_adds_up() {
    let mut db = rows_of(40, "", "fox");
    exec(&mut db, "create collection c (t int @hash, s text)", &[]);
    exec(&mut db, "put c {t: 1, s: 'a'}", &[]);
    let one = [text(8 * MIB)];
    for group in ["max(s + $1) as m", "s, max(s + $1) as m group s"] {
        let sql = |n: usize| format!("get t select n where n <= {n} lookup c on t select {group}");
        run(&mut db, &sql(33), &one).unwrap_or_else(|e| panic!("{group}: {e}"));
        for t in 2..=40 {
            exec(&mut db, &format!("put c {{t: {t}, s: 'a'}}"), &[]);
        }
        run(&mut db, &sql(33), &one).unwrap_or_else(|e| panic!("{group}: {e}"));
        let said = refused(&mut db, &sql(34), &one);
        assert!(said.contains(OVER), "{group}: {said}");
        exec(&mut db, "del c where t > 1", &[]);
    }
}

/// What an expression answers of what it is given is no longer than its
/// answer: a number of a long parameter is a number, a row or a group.
/// Counted as the parameter, the least distance of each of 22 000
/// documents' passages to a vector of 6 KB was refused.
#[test]
fn a_number_made_of_a_long_value_is_a_number() {
    let mut db = rows_of(100, "", "fox");
    let one = [text(8 * MIB)];
    for sql in [
        "get t select n, max(len(s + $1)) as m group n",
        "get t select n, max(len($1) - n) as m, count($1 > s) as c group n order m",
        "get t select len($1) as x, s in [$1, 'fox'] as y order n",
    ] {
        let r = run(&mut db, sql, &one).unwrap_or_else(|e| panic!("{sql}: {e}"));
        assert_eq!(r.rows().unwrap().rows.len(), 100, "{sql}");
    }
}

/// What a `set` makes its rows grow by over all of them, each within its own
/// limit: the statement whose rows grow past 256 MiB together is refused, its
/// rows as they were, whether it had spilled them into the file or not. A
/// text joined with itself in every row of 200 made 3.2 GB of 0.6 KB.
/// (`query::made_tests` holds what counts as growth.)
#[test]
fn what_a_set_makes_adds_up_over_its_rows() {
    let path = std::env::temp_dir().join(format!("fennecdb-made-{}.fennec", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let mut db = fennec_core::fs::open(&path).expect("open");
    exec(&mut db, "create collection t (n int, s text, u text)", &[]);
    for n in 1..=20 {
        exec(&mut db, &format!("put t {{n: {n}, s: 'x'}}"), &[]);
    }
    let one = [text(8 * MIB)];
    exec(&mut db, "set t {u: $1}", &one);
    // Written over again it grows by nothing.
    exec(&mut db, "set t {u: $1} where n = 1", &one);
    let rows = |db: &mut Database, filter: &str| {
        let r = run(db, &format!("get t count where {filter}"), &[]).expect("count");
        r.rows().unwrap().rows[0].values[0].clone()
    };
    let grown = "len(u) = 8388608 and s = 'x'";
    assert_eq!(rows(&mut db, grown), Value::Int(20));
    let said = refused(&mut db, "set t {s: u + u}", &[]);
    assert!(said.contains(OVER), "{said}");
    assert_eq!(rows(&mut db, grown), Value::Int(20));
    exec(&mut db, "set t {s: u + u} limit 2", &[]);
    assert_eq!(rows(&mut db, grown), Value::Int(18));
    drop(db);
    let mut db = fennec_core::fs::open(&path).expect("open again");
    assert_eq!(rows(&mut db, grown), Value::Int(18));
    assert_eq!(rows(&mut db, "len(s) = 16777216"), Value::Int(2));
    drop(db);
    let _ = std::fs::remove_file(&path);
}
