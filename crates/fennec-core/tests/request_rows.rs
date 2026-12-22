//! `--request-max-rows` (`docs/design/quotas.md#a-requests-rows`): the
//! rows a request's statements examine on its thread, counted where a
//! call's are and refused past them, never cut
//! (`fennec_core::engine::examined_at_most`); a call inside it held to
//! `--call-max-rows` alone, the request's rows left as they were; and the
//! passes a call's bound did not count -- each facet, an exact `near`'s
//! vectors, a `match`'s postings -- counted for both.

use fennec_core::engine::examined_at_most;
use fennec_core::prelude::*;

fn database(schema: &str) -> Database {
    fennec_ql::install();
    let mut db = Database::new();
    run(&mut db, schema).unwrap();
    db
}

/// Each statement of `text` on its own, a block each.
fn run(db: &mut Database, text: &str) -> Result<Response> {
    let mut last = Response::Affected(0);
    for s in fennec_ql::parse(text).expect("parse") {
        last = db.execute(&s)?;
    }
    Ok(last)
}

/// `text` run under a request's budget of `rows`.
fn within(db: &mut Database, rows: usize, text: &str) -> Result<Response> {
    let _rows = examined_at_most(rows);
    run(db, text)
}

#[track_caller]
fn refused(r: Result<Response>) {
    let e = r.unwrap_err();
    assert!(matches!(e, Error::Query(_)), "{e:?}");
    let e = e.to_string();
    assert!(e.contains("--request-max-rows"), "{e}");
    assert!(!e.contains("--call-max-rows"), "{e}");
}

fn count(db: &mut Database, text: &str) -> usize {
    match run(db, text).unwrap() {
        Response::Rows(r) => r.rows.len(),
        other => panic!("{other:?}"),
    }
}

/// A thousand rows, `n` 0 to 999, no field indexed.
fn thousand() -> Database {
    let mut db = database(
        "create collection t (n int, f0 int, f1 int, f2 int, f3 int, f4 int, f5 int, f6 int, \
         f7 int, f8 int, f9 int)",
    );
    let rows: Vec<String> = (0..1000)
        .map(|i| {
            let f: Vec<String> = (0..10).map(|k| format!("f{k}: {}", (i + k) % 7)).collect();
            format!("{{n: {i}, {}}}", f.join(", "))
        })
        .collect();
    run(&mut db, &format!("put t [{}]", rows.join(", "))).unwrap();
    db
}

#[test]
fn a_scan_past_the_request_s_rows_is_refused_naming_the_bound() {
    let mut db = thousand();
    // An unindexed filter reads every row: a thousand fit a thousand.
    let all = "get t select n where n = 999";
    assert!(within(&mut db, 1000, all).is_ok());
    refused(within(&mut db, 999, all));
    // Spent across the request's statements, as a `/batch`'s are.
    let _rows = examined_at_most(1500);
    run(&mut db, all).unwrap();
    refused(run(&mut db, all));
}

#[test]
fn no_budget_and_a_budget_of_none_hold_nothing() {
    let mut db = thousand();
    let all = "get t select n where n = 999";
    for _ in 0..3 {
        run(&mut db, all).unwrap();
    }
    let _none = examined_at_most(0);
    for _ in 0..3 {
        run(&mut db, all).unwrap();
    }
}

#[test]
fn a_call_inside_it_is_held_to_its_own_rows_and_gives_the_rest_back() {
    let mut db = thousand();
    run(
        &mut db,
        "create statement every() public as begin get t select n where n = 999 end",
    )
    .unwrap();
    db.set_call_max_rows(5000);
    let all = "get t select n where n = 999";
    let _rows = examined_at_most(1500);
    // 1 000 of the request's, then a call whose thousand are its own --
    // past the 500 the request has left -- then the request's 500 again.
    run(&mut db, all).unwrap();
    run(&mut db, "call every").unwrap();
    run(&mut db, "get t select n where n = 1 limit 1").unwrap();
    refused(run(&mut db, all));
    // A call past its own bound names its own flag.
    db.set_call_max_rows(999);
    let e = run(&mut db, "call every").unwrap_err().to_string();
    assert!(e.contains("--call-max-rows"), "{e}");
}

#[test]
fn a_panic_gives_the_budget_back() {
    let mut db = thousand();
    let all = "get t select n where n = 999";
    let _rows = examined_at_most(1000);
    let r = std::panic::catch_unwind(|| {
        let _inner = examined_at_most(1);
        panic!("a request's panic");
    });
    assert!(r.is_err());
    // The outer budget whole: a thousand rows, and not one more.
    run(&mut db, all).unwrap();
    refused(run(&mut db, "get t select n where n = 1 limit 1"));
}

#[test]
fn each_facet_pass_is_charged_its_rows() {
    let mut db = thousand();
    let facets = "get t select n facet f0, f1, f2, f3, f4, f5, f6, f7, f8, f9 limit 1";
    // Ten passes over every row and the page's one row.
    refused(within(&mut db, 9_999, facets));
    refused(within(&mut db, 10_000, facets));
    assert!(within(&mut db, 10_001, facets).is_ok());
    // Over a filter's rows, each pass is charged the set it counts.
    let some = "get t select n where n < 100 facet f0, f1 limit 1";
    refused(within(&mut db, 1_000 + 199, some));
    assert!(within(&mut db, 1_000 + 200, some).is_ok());
}

#[test]
fn a_facet_over_a_hash_index_is_charged_its_values() {
    let mut db = database("create collection h (k text @hash)");
    let rows: Vec<String> = (0..1000).map(|i| format!("{{k: 'v{}'}}", i % 7)).collect();
    run(&mut db, &format!("put h [{}]", rows.join(", "))).unwrap();
    // Seven values, read off the buckets: no row is read.
    let q = "get h select k facet k limit 1";
    refused(within(&mut db, 7, q));
    assert!(within(&mut db, 8, q).is_ok());
}

#[test]
fn an_exact_near_is_charged_the_vectors_it_measured() {
    let mut db = database("create collection v (e vector<2> @hnsw)");
    let rows: Vec<String> = (0..300).map(|i| format!("{{e: [{i}, 1]}}")).collect();
    run(&mut db, &format!("put v [{}]", rows.join(", "))).unwrap();
    let exact = "get v near e [1, 1] exact limit 1";
    // Three hundred vectors measured, then its one row.
    refused(within(&mut db, 300, exact));
    assert!(within(&mut db, 301, exact).is_ok());
    // The graph's walk is charged its rows alone.
    assert!(within(&mut db, 1, "get v near e [1, 1] limit 1").is_ok());
}

#[test]
fn match_is_charged_its_terms_postings() {
    let mut db = database("create collection d (body text @text)");
    let rows: Vec<String> = (0..500)
        .map(|i| match i % 5 {
            0 => format!("{{body: 'apple pie {i}'}}"),
            _ => format!("{{body: 'pear tart {i}'}}"),
        })
        .collect();
    run(&mut db, &format!("put d [{}]", rows.join(", "))).unwrap();
    // `pear` is in 400 documents and `tart` in the same 400: the walk
    // reads 800 postings for its one row.
    let q = "get d match body 'pear tart' limit 1";
    refused(within(&mut db, 799, q));
    assert!(within(&mut db, 800, q).is_ok());
    // A word written twice is one list.
    assert!(within(&mut db, 400, "get d match body 'pear pear' limit 1").is_ok());
    // A prefix's variants are charged their lists: `p` reaches `pear`
    // and `pie`, 400 and 100.
    let p = "get d match body 'p' prefix limit 1";
    refused(within(&mut db, 499, p));
    assert!(within(&mut db, 500, p).is_ok());
    // Beside `count`, `match` selects every row it scores, charged alike.
    refused(within(&mut db, 399, "get d match body 'pear' count"));
}

#[test]
fn a_write_the_budget_refuses_is_put_back() {
    let mut db = thousand();
    let seq = db.change_seq();
    refused(within(&mut db, 10, "set t {f0: 100} where n >= 0"));
    assert_eq!(db.change_seq(), seq);
    assert_eq!(count(&mut db, "get t select n where f0 = 100"), 0);
    // In one block with a write before it, both are put back.
    let stmts = fennec_ql::parse("insert t {n: 5000}; set t {f0: 100} where n >= 0").unwrap();
    let pairs: Vec<(&Statement, &[Value])> = stmts.iter().map(|s| (s, &[][..])).collect();
    let rows = examined_at_most(10);
    let r = db.execute_block(&pairs).map_err(|(_, e)| e);
    drop(rows);
    refused(r.map(|_| Response::Affected(0)));
    assert_eq!(db.change_seq(), seq);
    assert_eq!(count(&mut db, "get t select n where n = 5000"), 0);
}
