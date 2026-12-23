//! What a statement makes for a row out of values it was given or the row
//! holds is at most 16 MiB (`query::MAX_MADE`), refused before it is made
//! and its block put back: lengths a request's few bytes multiply.

use fennec_core::prelude::*;
use fennec_core::query::{MAX_MADE, MAX_TAG};

fn run(db: &mut Database, sql: &str, params: &[Value]) -> fennec_core::error::Result<Response> {
    db.execute_with(&fennec_ql::parse_one(sql).expect("parse"), params)
}

fn exec(db: &mut Database, sql: &str, params: &[Value]) {
    run(db, sql, params).unwrap_or_else(|e| panic!("{sql}: {e}"));
}

fn refused(db: &mut Database, sql: &str, params: &[Value]) -> String {
    run(db, sql, params).expect_err(sql).to_string()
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
