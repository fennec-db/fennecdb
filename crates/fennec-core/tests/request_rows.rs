//! `--request-max-rows` (`docs/design/quotas.md#a-requests-rows`): the
//! rows a request's statements examine on its thread, counted where a
//! call's are and refused past them, never cut
//! (`fennec_core::engine::examined_at_most`); a call inside it held to
//! `--call-max-rows` alone, the request's rows left as they were; and the
//! passes a call's bound did not count -- each facet, an exact `near`'s
//! vectors, the documents a `match` reads off its words' lists -- counted
//! for both, each as the work it is: what is answered cheaply over a large
//! collection is no more refused for its size than it was uncounted.

use fennec_core::engine::{examined_across, examined_at_most, request_bound};
use fennec_core::prelude::*;

fn database(schema: &str) -> Database {
    fennec_ql::install();
    let mut db = Database::new();
    run(&mut db, schema).unwrap();
    db
}

/// Each statement of `text` on its own, a block each, a point's numbers
/// read as written.
fn run(db: &mut Database, text: &str) -> Result<Response> {
    let mut last = Response::Affected(0);
    for s in fennec_ql::parse_for(db, text).expect("parse") {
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

/// A scan asks its budget once, by its length, never a row: one that tests
/// every row it names past the rows left is refused before it reads one,
/// over the whole collection and over an index's candidates alike, and one
/// a `limit` or an id floor may stop sooner is let run to the bound.
#[test]
fn a_scan_is_charged_by_its_length_and_a_page_stops_at_the_bound() {
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    let mut db = database("create collection h (n int, k int @hash)");
    let rows: Vec<String> = (0..2000)
        .map(|i| format!("{{n: {i}, k: {}}}", i % 2))
        .collect();
    run(&mut db, &format!("put h [{}]", rows.join(", "))).unwrap();
    let calls = std::sync::Arc::new(AtomicUsize::new(0));
    let counted = std::sync::Arc::clone(&calls);
    let seen = move |a: &[Value]| -> Result<Value> {
        counted.fetch_add(1, SeqCst);
        Ok(a[0].clone())
    };
    db.registry_mut()
        .register_fn("seen", std::sync::Arc::new(seen))
        .unwrap();
    // `Some(rows read)` where it is answered, `None` where refused; the
    // rows tested beside it.
    let mut read = |rows: usize, q: &str| {
        calls.store(0, SeqCst);
        let r = within(&mut db, rows, q);
        let tested = calls.load(SeqCst);
        match r {
            Ok(Response::Rows(r)) => (Some(r.rows.len()), tested),
            Ok(other) => panic!("{other:?}"),
            Err(e) => {
                refused(Err(e));
                (None, tested)
            }
        }
    };
    let (all, some) = (
        "get h where seen(n) >= 1990",
        "get h where k = 0 and seen(n) >= 1990",
    );
    assert_eq!(read(2000, all), (Some(10), 2000));
    assert_eq!(read(1999, all), (None, 0), "refused before a row is read");
    assert_eq!(read(1000, some), (Some(5), 1000));
    assert_eq!(read(999, some), (None, 0), "refused before a row is read");
    // A page whose rows come within the bound is answered, whatever the
    // collection holds past it; one that reaches it is refused there.
    for (q, last) in [
        ("get h where seen(n) >= 500 limit 1", 501),
        ("get h where k = 0 and seen(n) >= 500 limit 1", 251),
        ("get h where id > 1500 and seen(n) >= 1600 limit 1", 101),
        ("get h where id > 1500 and seen(n) >= 1990", 500),
    ] {
        assert!(matches!(read(last, q), (Some(_), n) if n == last), "{q}");
        assert_eq!(read(last - 1, q), (None, last), "{q}");
    }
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

/// A held write's runs (`Fennec-Wait`) are one request's: each starts
/// from the rows the one before left, and the bound its looks are held to
/// is the request's.
#[test]
fn the_runs_of_one_request_share_its_budget() {
    let mut db = thousand();
    let all = "get t select n where n = 999";
    assert_eq!(request_bound(), 0);
    let across = examined_across();
    {
        let _rows = examined_at_most(1500);
        assert_eq!(request_bound(), 1500);
        run(&mut db, all).unwrap();
    }
    {
        let _rows = examined_at_most(1500);
        refused(run(&mut db, all));
    }
    drop(across);
    assert_eq!(request_bound(), 0);
    // Outside it, each request its own.
    for _ in 0..2 {
        let _rows = examined_at_most(1500);
        run(&mut db, all).unwrap();
    }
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
    // The graph's walk its beam's, whatever it answers (`row_weight.rs`).
    refused(within(&mut db, 200, "get v near e [1, 1] limit 1"));
    assert!(within(&mut db, 201, "get v near e [1, 1] limit 1").is_ok());
}

/// `q` is charged `rows` rows, no more and no less: under a budget of three
/// more, a read of three rows after it is taken and one row more is not.
/// `one` is a collection of rows to read.
#[track_caller]
fn charged(db: &mut Database, rows: usize, q: &str) {
    let _rows = examined_at_most(rows + 3);
    run(db, q).unwrap();
    run(db, "get one limit 3").unwrap();
    refused(run(db, "get one limit 1"));
}

/// How `facet <f>` counted, as `explain` says it.
fn way(db: &mut Database, q: &str) -> String {
    let Response::Rows(r) = run(db, &format!("explain {q}")).unwrap() else {
        panic!("{q}");
    };
    let steps: Vec<String> = r.rows.iter().map(|r| format!("{:?}", r.values)).collect();
    steps
        .into_iter()
        .find(|s| s.contains("facet "))
        .unwrap_or_else(|| panic!("{q}"))
}

/// A facet over a set through an index -- a hash index's buckets, an
/// ordered one's ranges -- does the less work of the two, the set's own rows
/// read or every entry tested against the set, and is charged that work: its
/// rows, or a row for each 128 entries, which take as long, and one for each
/// value. Either way one answer.
#[test]
fn a_facet_over_a_set_is_charged_the_cheaper_of_its_rows_and_the_entries() {
    let mut db = database(
        "create collection h (k text @hash, c text @hash nocase, n int @hash, b bool @hash, \
         at timestamp @hash, p int @sorted, one int @hash, most int @hash);
         create collection plain (k text, c text nocase, n int, b bool, at timestamp, p int, \
         one int, most int);
         create collection one (n int)",
    );
    let rows: Vec<String> = (0..2560)
        .map(|i| {
            let or_null = |v: String, k: usize| if i % k == 0 { "null".into() } else { v };
            format!(
                "{{k: {}, c: '{}{}', n: {}, b: {}, at: {}, p: {}, one: {}, most: {}}}",
                or_null(format!("'v{}'", i % 7), 11),
                ["a", "A", "Bb", "bB"][i % 4],
                i % 3,
                or_null((i % 5).to_string(), 13),
                or_null((i % 2 == 0).to_string(), 17),
                or_null((i % 6 * 1000).to_string(), 19),
                or_null((i * 7 % 2560).to_string(), 23),
                i / 10,
                (i % 10 != 0) as u8,
            )
        })
        .collect();
    run(&mut db, &format!("put h [{}]", rows.join(", "))).unwrap();
    run(&mut db, &format!("put plain [{}]", rows.join(", "))).unwrap();
    run(&mut db, &format!("put one [{}]", ["{n: 1}"; 3].join(", "))).unwrap();

    // Ten rows, one entry in 256: read, and charged as ten, whatever the
    // collection holds.
    let small = "get h select id where one = 17 facet k limit 1";
    assert!(way(&mut db, small).contains("read"));
    charged(&mut db, 10 + 10, small);
    // Most of the rows: every entry tested, charged a row for each 128 of
    // them and one for each of its eight values, `null` one.
    let (set, most) = (2304, "get h select id where most = 1 facet k limit 1");
    assert_eq!(count(&mut db, "get h select id where most = 1"), set);
    assert!(way(&mut db, most).contains("hash index"));
    let tested = |entries: usize, values: usize| entries / 128 + values;
    charged(&mut db, set + tested(2560, 8), most);
    refused(within(&mut db, set + tested(2560, 8) - 1, most));
    // A second facet is charged its own, of six values.
    let two = "get h select id where most = 1 facet k, n limit 1";
    charged(&mut db, set + tested(2560, 8) + tested(2560, 6), two);

    // The ranges of an ordered index: over every row each is two searches,
    // charged as a hash index's value is; over a set its entries, as a hash
    // index's are and a row a bound, or the set's rows where it reads them.
    let every = "get h select id facet p ranges [0, 1000, 2560] limit 1";
    assert!(way(&mut db, every).contains("ordered index"));
    charged(&mut db, 1 + 2, every);
    let some = "get h select id where most = 1 facet p ranges [0, 1000, 2560] limit 1";
    let held = count(&mut db, "get h select id where p >= 0");
    assert!(held > set && way(&mut db, some).contains("ordered index"));
    charged(&mut db, set + tested(held, 3), some);
    let part = "get h select id where most = 1 facet p ranges [0, 1000] limit 1";
    let held = count(&mut db, "get h select id where p >= 0 and p < 1000");
    assert!(held < set && way(&mut db, part).contains("ordered index"));
    charged(&mut db, set + tested(held, 2), part);
    let few = "get h select id where one = 17 facet p ranges [0, 1000, 2560] limit 1";
    assert!(way(&mut db, few).contains("read"));
    charged(&mut db, 10 + 10, few);

    // One answer, whichever way: the same rows with no index on the field.
    for f in ["k", "c", "n", "b", "at", "p ranges [0, 1000, 2560]"] {
        let [walked, read] = ["h", "plain"].map(|c| {
            let q = format!("get {c} select id where most = 1 facet {f} limit 1");
            assert_eq!(way(&mut db, &q).contains("index"), c == "h", "{q}");
            match run(&mut db, &q).unwrap() {
                Response::Rows(r) => format!("{:?}", r.facets),
                other => panic!("{other:?}"),
            }
        });
        assert!(walked.len() > 80, "{f}: {walked}");
        assert_eq!(walked, read, "{f}");
    }
}

/// A named statement at the bound a call has unless told, over a collection
/// past it: a page of one owner's rows with a facet beside it, which reads
/// those rows alone, is answered whoever calls. Charged every entry of the
/// facet's index, it was refused every token; charged its values, ten
/// thousand of it in one `/batch` tested ten thousand times the collection.
#[test]
fn a_call_faceting_a_small_set_of_a_large_collection_is_answered() {
    let mut db = database(
        "create collection h (org int @hash, status text @hash);
         create statement page($o int) public as begin
           get h select id where org = $o facet status limit 10 end",
    );
    // Past `named::CALL_MAX_ROWS`, by half.
    let rows = fennec_core::named::CALL_MAX_ROWS * 3 / 2;
    let put = fennec_ql::parse_one("put h $1").unwrap();
    for from in (0..rows).step_by(10_000) {
        let docs = (from..from + 10_000)
            .map(|i| {
                Value::object(vec![
                    ("org".into(), Value::Int((i % 150) as i64)),
                    ("status".into(), Value::Text(format!("s{}", i / 150 % 5))),
                ])
                .unwrap()
            })
            .collect();
        db.execute_with(&put, &[Value::List(docs)]).unwrap();
    }
    let Response::Rows(r) = run(&mut db, "call page(17)").unwrap() else {
        panic!("no rows");
    };
    assert_eq!(r.rows.len(), 10);
    let counts: Vec<u64> = r.facets[0].values.iter().map(|v| v.1).collect();
    assert_eq!(counts, [200; 5]);
}

/// Several facets in one named statement at the bound a call has unless
/// told, over 10 000 and 30 000 rows of a collection under the bound and
/// past it: each tests its index's entries, and is charged the rows read in
/// that time. Charged the entries, the first facets spent the call's rows --
/// refused at 40 000 rows, answered at 60 000, refused at 90 000, answered
/// at 100 000 -- on what takes a third of a millisecond; charged the set,
/// four over 30 000 rows were refused at every size.
#[test]
fn a_call_with_several_facets_is_answered_whatever_the_collection_holds() {
    let mut db = database(
        "create collection h (one int @hash, most int @hash, a int @hash, b int @hash, \
         c int @hash, e int @hash);
         create statement four() public as begin
           get h select id where one = 1 facet a, b, c, e limit 10 end;
         create statement wide() public as begin
           get h select id where most = 1 facet a, b, c, e limit 10 end",
    );
    let put = fennec_ql::parse_one("put h $1").unwrap();
    let mut rows = 0i64;
    for size in [40_000, 60_000, 90_000, 99_000, 101_000, 200_000] {
        let docs: Vec<Value> = (rows..size)
            .map(|i| {
                let int = |f: &str, v: i64| (f.into(), Value::Int(v));
                Value::object(vec![
                    int("one", (i < 10_000) as i64),
                    int("most", (i < 30_000) as i64),
                    int("a", i % 7),
                    int("b", i % 5),
                    int("c", i % 3),
                    int("e", i % 11),
                ])
                .unwrap()
            })
            .collect();
        for docs in docs.chunks(10_000) {
            db.execute_with(&put, &[Value::List(docs.to_vec())])
                .unwrap();
        }
        rows = size;
        for (call, set) in [("call four()", 10_000), ("call wide()", 30_000)] {
            let Response::Rows(r) = run(&mut db, call).unwrap() else {
                panic!("no rows");
            };
            assert_eq!((r.rows.len(), r.facets.len()), (10, 4), "{call} {size}");
            for (f, values) in r.facets.iter().zip([7, 5, 3, 11]) {
                assert_eq!(f.values.len(), values, "{call} {size}");
                let n: u64 = f.values.iter().map(|v| v.1).sum();
                assert_eq!(n, set, "{call} {size}");
            }
        }
    }
    // The set and its four passes: a call's rows one short, it is refused.
    let all = 10_000 + 4 * (200_000 / 128) + 7 + 5 + 3 + 11;
    db.set_call_max_rows(all - 1);
    let e = run(&mut db, "call four()").unwrap_err().to_string();
    assert!(e.contains("--call-max-rows"), "{e}");
    db.set_call_max_rows(all);
    run(&mut db, "call four()").unwrap();
}

#[test]
fn a_sparse_near_is_charged_its_vectors_or_its_postings() {
    let mut db = database("create collection s (n int, e sparse<8> @inverted)");
    let rows: Vec<String> = (0..300)
        .map(|i| format!("{{n: {i}, e: '{{1:{}}}/8'}}", i + 1))
        .collect();
    run(&mut db, &format!("put s [{}]", rows.join(", "))).unwrap();
    // Every vector scored for its ten rows, then the ten.
    let exact = "get s near e '{1:1}/8' exact limit 10";
    refused(within(&mut db, 309, exact));
    assert!(within(&mut db, 310, exact).is_ok());
    // Through the index, the list of a dimension every vector holds.
    let walked = "get s near e '{1:1}/8' limit 10";
    refused(within(&mut db, 309, walked));
    assert!(within(&mut db, 310, walked).is_ok());
    // A dimension no vector holds reads nothing.
    assert!(within(&mut db, 1, "get s near e '{2:1}/8' limit 10").is_ok());
}

/// Beside a query of many dimensions an exact `near` passes each of them a
/// vector: its rows are charged as many more, a filter's too, which its
/// filter was charged once.
#[test]
fn an_exact_near_of_many_dimensions_is_charged_them() {
    let mut db = database("create collection s (n int, e sparse<9999> @inverted)");
    let rows: Vec<String> = (0..300)
        .map(|i| format!("{{n: {i}, e: '{{1:{}}}/9999'}}", i + 1))
        .collect();
    run(&mut db, &format!("put s [{}]", rows.join(", "))).unwrap();
    let near = |dims: usize| {
        let e: Vec<String> = (1..=dims).map(|i| format!("{i}:1")).collect();
        format!("near e '{{{}}}/9999' exact limit 10", e.join(","))
    };
    for (dims, all, some) in [(1, 300, 300), (63, 300, 300), (1_280, 12_000, 4_200)] {
        let q = format!("get s {}", near(dims));
        refused(within(&mut db, all + 9, &q));
        assert!(within(&mut db, all + 10, &q).is_ok(), "{dims}");
        let q = format!("get s where n < 100 {}", near(dims));
        refused(within(&mut db, some + 9, &q));
        assert!(within(&mut db, some + 10, &q).is_ok(), "{dims}");
    }
}

/// Between two rows whose ids lie far apart the id index holds a slot for
/// every id, and a pass that walks the rows by id looks at each: a row is
/// charged one more for each 128 of them, whatever the pass -- a page, a
/// scan, an aggregate, a facet, an exact sparse `near` -- and a pass that
/// walks no ids, an index's or an exact dense `near`'s, nothing. Ids closer
/// than that are charged what they were.
#[test]
fn a_walk_of_ids_far_apart_is_charged_what_it_passes() {
    for (stride, each) in [(1, 1), (127, 1), (1_000, 8), (4_000, 32)] {
        let mut db = database(
            "create collection t (n int, h text @hash, v vector<2> @hnsw, e sparse<9> @inverted)",
        );
        let rows: Vec<String> = (1..=60)
            .map(|i| {
                format!(
                    "{{id: {}, n: {i}, h: 'h{}', v: [{i}, 1], e: '{{1:{i}}}/9'}}",
                    i * stride,
                    i % 3
                )
            })
            .collect();
        run(&mut db, &format!("put t [{}]", rows.join(", "))).unwrap();
        for (q, rows, walked) in [
            ("get t", 60, true),
            ("get t limit 7", 7, true),
            ("get t where n < 0", 60, true),
            ("get t where n > 0 limit 7", 7, true),
            ("get t where n < 9 count", 60, true),
            ("get t select sum(n)", 60, true),
            ("get t select n, count() group by n", 60, true),
            // Its own pass, by the scan, beside the page's row.
            ("get t facet n limit 1", 61, true),
            ("get t near e '{1:1}/9' exact limit 10", 60, true),
            ("get t where h = 'h1'", 20, false),
            ("get t where h = 'h1' and n > 0", 20, false),
        ] {
            let all = rows * if walked { each } else { 1 };
            let page = if q.contains("near") { 10 } else { 0 };
            refused(within(&mut db, all + page - 1, q));
            let r = within(&mut db, all + page, q);
            assert!(r.is_ok(), "{stride}: {q}: {r:?}");
        }
        // The vectors lie together, whatever their ids.
        let q = "get t near v [1, 1] exact limit 10";
        assert!(within(&mut db, 70, q).is_ok(), "{stride}");
    }
    // Past 2^18 slots the array spans 64 a row at most, the rest of the rows
    // in the map beside it: no walk of many passes more, however far apart.
    let mut db = database("create collection t (n int)");
    let rows: Vec<String> = (1..=3_000)
        .map(|i| format!("{{id: {}, n: {i}}}", i * 4_000))
        .collect();
    run(&mut db, &format!("put t [{}]", rows.join(", "))).unwrap();
    refused(within(&mut db, 2_999, "get t where n < 0"));
    assert!(within(&mut db, 3_000, "get t where n < 0").is_ok());
}

/// A row's value compared with a long list's one at a time -- a float's, a
/// path's, a text's in a list that holds a number too, or by an expression
/// -- is charged a row for each 32 past the first, those it was compared
/// with and no more; a list a set holds, looked up in it, is the row's own,
/// and so is a short one. The answer is the one no budget has.
#[test]
fn a_list_compared_a_value_at_a_time_is_charged_them() {
    let mut db =
        database("create collection t (n int, k text, c text nocase, f float, j json, w text)");
    let rows: Vec<String> = (0..300)
        .map(|i| format!("{{n: {i}, k: 'k{i}', c: 'K{i}', f: {i}.5, j: {{a: {i}}}}}"))
        .collect();
    run(&mut db, &format!("put t [{}, {{n: 300}}]", rows.join(", "))).unwrap();
    let list = |n: usize, item: &dyn Fn(usize) -> String| -> String {
        (0..n).map(item).collect::<Vec<_>>().join(", ")
    };
    let miss = |n: usize| list(n, &|i| format!("{i}.25"));
    // A number among texts, which no set holds together.
    let mixed = |n: usize| {
        list(n, &|i| {
            if i == 0 {
                "1".into()
            } else {
                format!("'x{i}'")
            }
        })
    };
    let texts = |n: usize| list(n, &|i| format!("'x{i}'"));
    for (field, items, n, each) in [
        ("f", &miss as &dyn Fn(usize) -> String, 8, 1),
        ("f", &miss, 63, 1),
        ("f", &miss, 1_000, 31),
        ("j.a", &miss, 1_000, 31),
        ("k", &mixed, 1_000, 31),
        ("c", &mixed, 1_000, 31),
        // Each evaluated, as long as eight are compared.
        ("lower(k)", &texts, 7, 1),
        ("lower(k)", &texts, 1_000, 250),
        ("n", &|n| list(n, &|i| format!("{}", i + 9_000)), 1_000, 1),
        ("k", &texts, 1_000, 1),
        ("c", &texts, 1_000, 1),
    ] {
        let q = format!("get t where {field} in [{}]", items(n));
        let all = 301 * each;
        refused(within(&mut db, all - 1, &q));
        let r = within(&mut db, all, &q);
        assert!(r.is_ok(), "{field} {n}: {r:?}");
        assert_eq!(count(&mut db, &q), 0, "{field} {n}");
    }
    // Found first, a value is compared with no other: a list as long is a
    // scan's rows, but for the row that holds none.
    let first = format!(
        "get t where f in [{}, {}]",
        list(300, &|i| format!("{i}.5")),
        miss(900)
    );
    let all: usize = (0..300)
        .map(|i| 1 + ((i + 1) / 32usize).saturating_sub(1))
        .sum();
    let none = 1 + 1_200 / 32 - 1;
    assert!(within(&mut db, all + none, &first).is_ok());
    refused(within(&mut db, all + none - 1, &first));
    // Under a budget and without one, the same rows.
    let half = |f: &dyn Fn(usize) -> String| {
        format!("{}, 'none', 7, null, 12.5, 1e300", list(150, &|i| f(2 * i)))
    };
    for (field, items) in [
        ("f", half(&|i| format!("{i}.5"))),
        ("f", half(&|i| format!("'{i}.5'"))),
        ("j.a", half(&|i| format!("{i}.0"))),
        ("k", half(&|i| format!("'k{i}'"))),
        ("c", half(&|i| format!("'k{i}'"))),
        ("n", half(&|i| format!("{i}.0"))),
        ("w", half(&|i| format!("'k{i}'"))),
    ] {
        for not in ["", "not "] {
            let q = format!("get t where {not}{field} in [{items}]");
            let free = run(&mut db, &q).unwrap();
            let held = within(&mut db, 1_000_000, &q).unwrap();
            let (Response::Rows(free), Response::Rows(held)) = (free, held) else {
                panic!("{q}")
            };
            assert!(free.rows.len() > 1 || field == "w", "{field} {not}");
            let ids = |r: &ResultSet| r.rows.iter().map(|r| r.id).collect::<Vec<_>>();
            assert_eq!(ids(&free), ids(&held), "{field} {not}");
        }
    }
}

/// `highlight()` asks a scoped token's rows how a word typed with accents is
/// written, a test whose failure passes the row by; refused for the list it
/// is tested against, the statement is refused, never answered by the other
/// spelling: whatever the budget, the answer is the one no budget has.
#[test]
fn a_refusal_while_a_spelling_is_asked_is_the_statement_s() {
    let mut db = database("create collection b (f float, body text @text(accents))");
    let mut rows = vec!["{f: 1.5, body: 'sutlac kalem'}".to_string()];
    rows.extend(vec!["{f: 2.5, body: 's\u{fc}tla\u{e7}'}".to_string(); 40]);
    rows.push("{f: 1.5, body: 's\u{fc}tla\u{e7} kalem'}".into());
    run(&mut db, &format!("put b [{}]", rows.join(", "))).unwrap();
    let list: Vec<String> = (0..2_000).map(|i| format!("{i}.25")).collect();
    let q = format!(
        "get b select highlight(body) where f in [{}, 1.5] match body 's\u{fc}tla\u{e7}' limit 5",
        list.join(", ")
    );
    let mut ask = |rows: Option<usize>| {
        let Statement::Select(mut sel) = fennec_ql::parse_one(&q).unwrap() else {
            panic!("{q}");
        };
        sel.matcher.as_mut().unwrap().within = true;
        let _rows = rows.map(examined_at_most);
        db.execute(&Statement::Select(sel))
    };
    let told = |r: Response| match r {
        Response::Rows(r) => format!("{:?}", r.rows.iter().map(|r| &r.values).collect::<Vec<_>>()),
        other => panic!("{other:?}"),
    };
    let free = told(ask(None).unwrap());
    let (mut answered, mut stopped) = (0, 0);
    for rows in (1..12_000).step_by(37) {
        match ask(Some(rows)) {
            Ok(r) => {
                assert_eq!(told(r), free, "{rows}");
                answered += 1;
            }
            Err(e) => {
                refused(Err(e));
                stopped += 1;
            }
        }
    }
    assert!(answered > 0 && stopped > 0, "{answered} {stopped}");
}

/// What a budget leaves uncharged, all its statements together, of what its
/// matches do besides reading documents, in rows and in walks of the
/// dictionary (`engine/call.rs`, `SPARE`).
const SPARE: usize = 4_096;
const WALKS: usize = 64;

/// `n` words no document holds, 11 bytes each with the space after.
fn absent(n: usize) -> String {
    let w: Vec<String> = (0..n).map(|i| format!("absent{i:04}")).collect();
    w.join(" ")
}

/// A query of more words than a sentence holds is charged what they take
/// besides the documents their lists hold: reading them, and `highlight()`
/// reading them again.
#[test]
fn a_match_of_many_words_is_charged_reading_them() {
    let mut db = database("create collection d (body text @text)");
    run(&mut db, "put d {body: 'a shelf of oak'}").unwrap();
    // Four bytes a row.
    let read = (10_000 * 11 - 1) / 4;
    let words = absent(10_000);
    for (q, read) in [
        (format!("get d match body '{words}' limit 1"), read),
        (
            format!("get d select highlight(body) match body '{words}' limit 1"),
            2 * read,
        ),
        (format!("get d match body '{words}' count"), read),
    ] {
        refused(within(&mut db, read - SPARE - 1, &q));
        assert!(within(&mut db, read - SPARE, &q).is_ok());
    }
}

/// A sentence, its `fuzzy` and its `highlight()` with it, is charged
/// nothing of it, and a request asking many of them is: what is left
/// uncharged is the request's, not each statement's. So are a held write's
/// runs, and a call has its own.
#[test]
fn a_request_s_short_matches_share_what_is_left_uncharged() {
    let mut db = database("create collection d (body text @text)");
    let words: Vec<String> = (0..10_000).map(|i| format!("{{body: 'w{i}'}}")).collect();
    run(&mut db, &format!("put d [{}]", words.join(", "))).unwrap();
    run(&mut db, "put d {body: 'absentminded'}").unwrap();
    let words = format!("{} absentminded", absent(24));
    let q = format!("get d select highlight(body) match body '{words}' fuzzy limit 1");
    // 25 words read twice, a walk each: 4 of the root of the words held.
    let (text, walks) = (2 * (words.len() / 4), 50);
    let walk = 4 * 100;
    // And the document each reads.
    let all = |n: usize| {
        let past = |n: usize, spare: usize| n.saturating_sub(spare);
        past(n * walks, WALKS) * walk + past(n * text, SPARE) + n
    };
    assert!(all(1) == 1 && all(40) > 750_000);
    assert!(within(&mut db, 1, &q).is_ok());
    for n in [2, 40] {
        let batch = vec![q.as_str(); n].join("; ");
        refused(within(&mut db, all(n) - 1, &batch));
        assert!(within(&mut db, all(n), &batch).is_ok(), "{n}");
        // A request over, the next one's is whole again.
        assert!(within(&mut db, 1, &q).is_ok());
        for (rows, fits) in [(all(n), true), (all(n) - 1, false)] {
            let _across = examined_across();
            for _ in 1..n {
                assert!(within(&mut db, rows, &q).is_ok());
            }
            assert_eq!(within(&mut db, rows, &q).is_ok(), fits, "{n}");
        }
    }
    // A call's body is held to its own, and takes none of the request's.
    run(&mut db, &format!("create statement one() as {q}")).unwrap();
    db.set_call_max_rows(1);
    let calls = vec!["call one()"; 40].join("; ");
    assert!(within(&mut db, 1, &format!("{calls}; {q}")).is_ok());
}

/// A word typed with accents is asked of the rows holding it whether a
/// scoped token reads one (`TextIndex::holds`): down its whole list where it
/// reads none, by its ranking and again by `highlight()`, whose asking reads
/// and tests each row. Charged of a query however short.
#[test]
fn a_spelling_asked_of_rows_a_token_does_not_read_is_charged() {
    let mut db = database("create collection b (owner text @hash, body text @text(accents))");
    let bobs = 20_000;
    let rows = vec!["{owner: 'bob', body: 's\u{fc}tla\u{e7}'}"; bobs];
    run(&mut db, &format!("put b [{}]", rows.join(", "))).unwrap();
    run(&mut db, "put b {owner: 'ann', body: 'sutlac kalem'}").unwrap();
    let mut ask = |select: &str, rows: usize| {
        let q = format!(
            "get b {select} where owner = 'ann' match body 'kalem s\u{fc}tla\u{e7}' limit 1"
        );
        let Statement::Select(mut sel) = fennec_ql::parse_one(&q).unwrap() else {
            panic!("{q}");
        };
        // As a scoped token's statement is scored.
        sel.matcher.as_mut().unwrap().within = true;
        let _rows = examined_at_most(rows);
        db.execute(&Statement::Select(sel))
    };
    // The ranking walks every spelling's list, and asks a row's place among
    // those it reads, 96 in the time one is read: nothing past what every
    // request is left.
    let ranked = bobs + 10;
    assert!(ask("select owner", ranked).is_ok());
    // `highlight()` reads and tests each of bob's.
    let past = ranked + bobs - SPARE;
    refused(ask("select highlight(body)", past));
    let r = ask("select highlight(body)", past + 1_000).unwrap();
    let Response::Rows(r) = r else { panic!() };
    // Both words marked: read as any spelling's, none of hers written so.
    let mark = |a, b| Value::List(vec![Value::Int(a), Value::Int(b)]);
    let marks = Value::List(vec![mark(0, 6), mark(7, 12)]);
    assert_eq!(r.rows[0].values[0], marks);
}

#[test]
fn a_point_index_s_walk_is_charged_the_rows_its_filter_tested() {
    let mut db = database("create collection g (n int, loc geo @geo)");
    // Farther from the point as `n` grows: a filter on `n >= 200` passes
    // none of the walk's first two hundred rows.
    let rows: Vec<String> = (0..2000)
        .map(|i| format!("{{n: {i}, loc: [{}, 0.5]}}", 0.5 + i as f64 * 0.001))
        .collect();
    run(&mut db, &format!("put g [{}]", rows.join(", "))).unwrap();
    let q = "get g select n where n >= 200 near loc [0.5, 0.5] limit 1";
    refused(within(&mut db, 200, q));
    assert!(within(&mut db, 201, q).is_ok());
}

/// A call's body is charged the passes a call's bound did not count before
/// `--request-max-rows` came: v0.2.0 answered both calls below over these
/// rows at any `--call-max-rows` (`docs/design/compatibility.md`).
#[test]
fn a_call_is_charged_its_facets_and_postings() {
    let mut db = database("create collection d (body text @text)");
    let rows: Vec<String> = (0..500)
        .map(|i| match i % 5 {
            0 => format!("{{body: 'apple pie {i}'}}"),
            _ => format!("{{body: 'pear tart {i}'}}"),
        })
        .collect();
    run(&mut db, &format!("put d [{}]", rows.join(", "))).unwrap();
    run(
        &mut db,
        "create statement m() public as begin get d select body match body 'pear' limit 1 end",
    )
    .unwrap();
    run(
        &mut db,
        "create statement f() public as begin get d select body facet body limit 1 end",
    )
    .unwrap();
    for (call, read) in [("call m", 400), ("call f", 500)] {
        db.set_call_max_rows(read - 1);
        let e = run(&mut db, call).unwrap_err().to_string();
        assert!(e.contains("--call-max-rows"), "{call}: {e}");
        db.set_call_max_rows(read + 1);
        assert!(run(&mut db, call).is_ok(), "{call}");
    }
}

#[test]
fn match_is_charged_the_postings_it_reads() {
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

/// A ranking is charged the documents it reads off its words' lists, not
/// what the lists hold: a word in every row beside a rarer one, whose list
/// alone is walked once ten rows holding both are found, is answered at the
/// bound a call has unless told, over more rows than the bound. The word
/// alone, every row a tie, is read to its end and refused, and so is one a
/// `count` or an `order` makes a filter.
#[test]
fn a_call_ranking_a_common_word_beside_a_rare_one_is_answered() {
    let mut db = database(
        "create collection d (n int @sorted, body text @text);
         create statement both() public as begin
           get d select n match body 'common w17' limit 10 end;
         create statement loose() public as begin
           get d select n match body 'common w17' fuzzy limit 10 end;
         create statement common() public as begin
           get d select n match body 'common' limit 10 end;
         create statement counted() public as begin
           get d match body 'common w17' count end;
         create statement ordered() public as begin
           get d select n match body 'common w17' order n limit 10 end",
    );
    let put = fennec_ql::parse_one("put d $1").unwrap();
    // Past `named::CALL_MAX_ROWS`, by a fifth.
    let rows = fennec_core::named::CALL_MAX_ROWS * 6 / 5;
    for from in (0..rows).step_by(10_000) {
        let docs = (from..from + 10_000)
            .map(|i| {
                Value::object(vec![
                    ("n".into(), Value::Int(i as i64)),
                    ("body".into(), Value::Text(format!("common w{}", i % 500))),
                ])
                .unwrap()
            })
            .collect();
        db.execute_with(&put, &[Value::List(docs)]).unwrap();
    }
    for call in ["both", "loose"] {
        let Response::Rows(r) = run(&mut db, &format!("call {call}()")).unwrap() else {
            panic!("{call}");
        };
        let ns: Vec<Value> = r.rows.iter().map(|r| r.values[0].clone()).collect();
        let first: Vec<Value> = (0..10).map(|i| Value::Int(i * 500 + 17)).collect();
        assert_eq!(ns, first, "{call}");
    }
    // Both lists walked to the tenth row that holds both, then the rare
    // one's, the common one's looked up in for each: 4 518 and 10, then 230
    // and 230.
    let q = "get d select n match body 'common w17' limit 10";
    let read = 4_518 + 10 + 2 * 230;
    refused(within(&mut db, read - 1, q));
    assert!(within(&mut db, read, q).is_ok());
    for call in ["common", "counted", "ordered"] {
        let e = run(&mut db, &format!("call {call}()")).unwrap_err();
        let e = e.to_string();
        assert!(e.contains("--call-max-rows"), "{call}: {e}");
    }
    refused(within(
        &mut db,
        100_000,
        "get d match body 'common' limit 10",
    ));
}

/// A `near` over a sparse field is charged the same way: a dimension every
/// vector has beside a rarer one is walked under a call's bound, its lists
/// holding more, and read no further than the tenth vector holding both --
/// with ids far apart, as an application brings them, and with ids counted
/// from 1, whose lists are summed where they fit the rows left. That
/// dimension alone, where every vector ties, is read whole and refused.
#[test]
fn a_call_ranking_a_common_dimension_beside_a_rare_one_is_answered() {
    let mut db = database(
        "create collection far (n int, e sparse<600> @inverted);
         create collection counted (n int, e sparse<600> @inverted);
         create statement far_() public as begin
           get far select n near e '{1:0.25,118:2}/600' limit 10 end;
         create statement counted_() public as begin
           get counted select n near e '{1:0.25,118:2}/600' limit 10 end;
         create statement common() public as begin
           get counted select n near e '{1:0.25}/600' limit 10 end",
    );
    // Past `named::CALL_MAX_ROWS`, by a fifth.
    let rows = fennec_core::named::CALL_MAX_ROWS * 6 / 5;
    for (into, apart) in [("far", 1000), ("counted", 1)] {
        let put = fennec_ql::parse_one(&format!("put {into} $1")).unwrap();
        for from in (0..rows).step_by(10_000) {
            let docs = (from..from + 10_000)
                .map(|i| {
                    let e = vec![(0, 1.0), (100 + (i % 500) as u32, 1.0)];
                    Value::object(vec![
                        ("id".into(), Value::Int((i as i64 + 1) * apart)),
                        ("n".into(), Value::Int(i as i64)),
                        ("e".into(), Value::Sparse(600, e)),
                    ])
                    .unwrap()
                })
                .collect();
            db.execute_with(&put, &[Value::List(docs)]).unwrap();
        }
        let Response::Rows(r) = run(&mut db, &format!("call {into}_()")).unwrap() else {
            panic!("{into}");
        };
        let ns: Vec<Value> = r.rows.iter().map(|r| r.values[0].clone()).collect();
        let first: Vec<Value> = (0..10).map(|i| Value::Int(i * 500 + 17)).collect();
        assert_eq!(ns, first, "{into}");
        // As a `match` reads its two words' lists, and the ten rows.
        let q = format!("get {into} select n near e '{{1:0.25,118:2}}/600' limit 10");
        let read = 4_518 + 10 + 2 * 230 + 10;
        refused(within(&mut db, read - 1, &q));
        assert!(within(&mut db, read, &q).is_ok(), "{into}");
        // Room for every posting and not for the page past them: walked.
        assert!(within(&mut db, rows + rows / 500, &q).is_ok(), "{into}");
    }
    let e = run(&mut db, "call common()").unwrap_err().to_string();
    assert!(e.contains("--call-max-rows"), "{e}");
    // Beside a hundred rare ones the same, whatever their number: the lists
    // hold 144 240, the walk reads 48 000 of them, and looking at a hundred
    // lists' heads a document is what it is charged.
    let rare: Vec<String> = (201..=300).map(|i| format!("{i}:2")).collect();
    let q = format!(
        "get counted select n near e '{{1:0.25,118:2,{}}}/600' limit 10",
        rare.join(",")
    );
    assert!(within(&mut db, 100_000, &q).is_ok());
    refused(within(&mut db, 60_000, &q));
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
