//! What a row is charged for what a statement asks of it
//! (`docs/design/quotas.md#a-rows-weight`): one for a statement of ordinary
//! size, and past it the rows read in the time it takes -- a wide filter by
//! the part each row reached, aggregates, computed columns and keys by the
//! rows they are worked out of, a parameter by its bytes at each reading --
//! before the work is done, and with the answers there were. A page put in
//! order holds its own keys and no more, and answers what the whole order
//! does.

use fennec_core::engine::examined_at_most;
use fennec_core::prelude::*;

const ROWS: usize = 1000;

fn exec(db: &mut Database, text: &str) {
    for s in fennec_ql::parse_for(db, text).expect("parse") {
        db.execute(&s).unwrap();
    }
}

/// A thousand rows, `n` 0 to 999, no field of them indexed but `at`.
fn database() -> Database {
    fennec_ql::install();
    let mut db = Database::new();
    exec(
        &mut db,
        "create collection t (n int, m int, s text, name text nocase, f float, j json, \
         at timestamp @sorted);
         create collection c (t int @hash, v int, w int)",
    );
    let rows: Vec<String> = (0..ROWS)
        .map(|i| {
            format!(
                "{{n: {i}, m: {}, s: 'word{} plain', name: 'Name{}', f: {}.5, j: {{a: {}}}, \
                 at: {}}}",
                i % 97,
                i % 10,
                i % 7,
                i % 50,
                i % 13,
                i * 60_000
            )
        })
        .collect();
    exec(&mut db, &format!("put t [{}]", rows.join(", ")));
    let kids: Vec<String> = (0..ROWS)
        .map(|i| format!("{{t: {}, v: {i}, w: {}}}", i / 10 + 1, i % 3))
        .collect();
    exec(&mut db, &format!("put c [{}]", kids.join(", ")));
    db
}

fn query(db: &Database, q: &str, params: &[Value]) -> Result<Response> {
    let mut last = Response::Affected(0);
    for s in fennec_ql::parse_for(db, q).unwrap_or_else(|e| panic!("{e}: {q}")) {
        last = db.query(&s, params)?;
    }
    Ok(last)
}

/// The least budget `q` is answered under: the rows it is charged.
#[track_caller]
fn charged_with(db: &Database, q: &str, params: &[Value]) -> usize {
    charged_within(db, q, params, 0)
}

/// [`charged_with`] to within a fiftieth, for a statement that takes long.
#[track_caller]
fn about(db: &Database, q: &str, params: &[Value]) -> usize {
    charged_within(db, q, params, 50)
}

/// The rows `q` is charged, to within one part in `of`, or exactly for none.
#[track_caller]
fn charged_within(db: &Database, q: &str, params: &[Value], of: usize) -> usize {
    let answered = |rows: usize| {
        let _rows = examined_at_most(rows);
        match query(db, q, params) {
            Ok(_) => true,
            Err(e) => {
                assert!(e.to_string().contains("--request-max-rows"), "{e}");
                false
            }
        }
    };
    let (mut lo, mut hi) = (0, 1);
    while !answered(hi) {
        (lo, hi) = (hi, hi * 4);
    }
    while hi - lo > (hi.checked_div(of).unwrap_or(0)).max(1) {
        match (lo + hi) / 2 {
            m if answered(m) => hi = m,
            m => lo = m,
        }
    }
    hi
}

#[track_caller]
fn charged(db: &Database, q: &str) -> usize {
    charged_with(db, q, &[])
}

/// `n` of what `f` writes, `sep` between them.
fn many(n: usize, sep: &str, f: impl Fn(usize) -> String) -> String {
    (0..n).map(f).collect::<Vec<_>>().join(sep)
}

/// `n` conditions joined by `or`, as a tree no deeper than it must be.
fn any(n: usize, f: &dyn Fn(usize) -> String) -> String {
    fn tree(lo: usize, hi: usize, f: &dyn Fn(usize) -> String) -> String {
        match hi - lo {
            1 => f(lo),
            n => {
                let mid = lo + n / 2;
                format!("({} or {})", tree(lo, mid, f), tree(mid, hi, f))
            }
        }
    }
    tree(0, n, f)
}

#[track_caller]
fn between(n: usize, lo: usize, hi: usize) {
    assert!((lo..=hi).contains(&n), "{n} is not from {lo} to {hi}");
}

/// Statements as applications write them are charged what they were: each
/// row they read, once.
#[test]
fn a_statement_of_ordinary_size_weighs_one() {
    let db = database();
    let wide = any(30, &|i| format!("n = {}", i + 5000));
    for q in [
        "get t select count(*) where s ~ 'word3' and m > 5 and (f < 9 or n >= 500) and at > 0"
            .to_string(),
        format!("get t select count(*) where {wide}"),
        "get t select count(*) where n * 2 + m > 100 and lower(s) = 'x' and f / 2 < 7".into(),
        "get t where m >= 0".into(),
        "get t select n, m, n * m as total, upper(s) as loud, case when n > 5 then 'many' \
         when n > 1 then 'few' else 'none' end as size"
            .into(),
        "get t select n order m * 2 desc, n + 1 limit 10".into(),
        "get t select n order m, s desc, f, name, n limit 10".into(),
        "get t select sum(n), avg(m), min(f), max(f), count(*), count(distinct m)".into(),
        "get t select m, count(*) as c, sum(n * 2) as s group by m having count(*) > 3 \
         order c desc limit 5"
            .into(),
        "get t select n, m, s, name, f, j, at, id, n * 2 as a, m - n as b, f / 2 as c, \
         lower(s) as d"
            .into(),
        format!(
            "get t select {}, n * m as total",
            many(18, ", ", |i| ["n", "m", "s", "f"][i % 4].to_string())
        ),
        "get t select n where m in [1, 2, 3, 4, 5, 6, 7, 8, 9, 10] or s like 'word1%'".into(),
    ] {
        assert_eq!(charged(&db, &q), ROWS, "{q}");
    }
    // A page's rows and its children's, ten columns each.
    let q = "get t select n, m, s, f where id <= 10 \
             lookup c on t = id order v desc limit 3 select id, t, v, w";
    assert_eq!(charged(&db, q), ROWS + 100);
}

/// A wide filter is charged by the part of it a row reached: whole where
/// every term is asked, and little where an equality before it is not held
/// or an alternative of it is, which it answers as fast as a narrow one.
#[test]
fn a_wide_filter_is_charged_what_each_row_reached() {
    let db = database();
    let wide = any(1000, &|i| format!("n = {}", i + 5000));
    // Three units a term and one its `or`, 32 of them a row's read.
    let whole = charged(&db, &format!("get t select count(*) where {wide}"));
    between(whole, ROWS * 60, ROWS * 140);
    let q = format!("get t select count(*) where n = 7 and {wide}");
    between(charged(&db, &q), ROWS + 60, ROWS + 140);
    let q = format!("get t select count(*) where n >= 0 or {wide}");
    between(charged(&db, &q), ROWS, ROWS * 6);
    let q = format!("get t select count(*) where not {wide}");
    between(charged(&db, &q), ROWS * 60, ROWS * 140);
    // What is evaluated weighs what it takes, a call more than a sum.
    let sums = any(100, &|i| format!("n + {i} < 0"));
    let calls = any(100, &|_| "len(s) < 0".to_string());
    let sums = charged(&db, &format!("get t select count(*) where {sums}"));
    let calls = charged(&db, &format!("get t select count(*) where {calls}"));
    between(sums, ROWS * 40, ROWS * 100);
    assert!(calls > sums, "{calls} {sums}");
}

/// A `case` is charged the conditions a row reached, eight at a time.
#[test]
fn a_case_is_charged_the_conditions_it_reached() {
    let db = database();
    let q = |first: &str| {
        let rest = many(200, " ", |i| format!("when m = {} then 2", i + 5000));
        format!("get t select count(*) where case when {first} then 1 {rest} end = 1")
    };
    let (met, not) = (charged(&db, &q("n >= 0")), charged(&db, &q("n < 0")));
    between(met, ROWS, ROWS * 7);
    between(not, ROWS * 60, ROWS * 200);
}

/// The pairs of a `case` past its first are charged together, however light
/// each eight of them is, and so are many lists each too short to be charged
/// alone.
#[test]
fn what_is_light_alone_is_charged_together() {
    let db = database();
    for when in ["false", "null", "$1 is null", "1 is null"] {
        let pairs = many(1000, " ", |_| format!("when {when} then 1"));
        let q = format!("get t select count(*) where case {pairs} end = 1");
        // A comparison by itself is three units, 32 of them a row's read.
        let rows = about(&db, &q, &[Value::Bool(false)]);
        between(rows, ROWS * 120, ROWS * 320);
    }
    let floats = many(63, ", ", |i| format!("{i}.25"));
    let q = |n: usize| {
        let lists = any(n, &|_| format!("f in [{floats}]"));
        format!("get t select count(*) where {lists}")
    };
    assert_eq!(charged(&db, &q(1)), ROWS);
    // 63 values a list of 300, and what a row's own charge covers left out.
    between(about(&db, &q(300), &[]), ROWS * 550, ROWS * 650);
    // Each evaluated, as long as eight compared.
    let lists = any(300, &|_| {
        "n + 0 in [-1, -2, -3, -4, -5, -6, -7]".to_string()
    });
    let q = format!("get t select count(*) where {lists}");
    between(about(&db, &q, &[]), ROWS * 550, ROWS * 850);
}

/// A row's paths are read before any test is asked: each is charged where
/// they are walked, by the members of the json it passes, whatever an
/// equality before them says.
#[test]
fn a_path_is_charged_its_walk() {
    fennec_ql::install();
    let mut db = Database::new();
    exec(
        &mut db,
        "create collection small (n int, j json); create collection wide (n int, j json)",
    );
    let object = |keys: usize| many(keys, ", ", |k| format!("k{k:02}: {k}"));
    for (c, keys) in [("small", 3), ("wide", 60)] {
        let docs = many(100, ", ", |i| {
            format!("{{n: {i}, j: {{{}}}}}", object(keys))
        });
        exec(&mut db, &format!("put {c} [{docs}]"));
    }
    let paths = |n: usize| any(n, &|i| format!("j.k{:02}x{i} = 1", i % 60));
    let q = |c: &str, n: usize| format!("get {c} select count(*) where n = -1 and {}", paths(n));
    // An ordinary statement's few pay nothing.
    assert_eq!(charged(&db, &q("small", 5)), 100);
    // Six units each, and four for a member passed: thirty of sixty.
    between(about(&db, &q("small", 600), &[]), 100 * 180, 100 * 400);
    between(about(&db, &q("wide", 600), &[]), 100 * 2000, 100 * 3000);
    // As a list reads them, and an aggregate.
    let sums = many(600, ", ", |i| format!("sum(j.k{:02}x{i}) as a{i}", i % 60));
    let q = format!("get wide select {sums}");
    between(about(&db, &q, &[]), 100 * 2000, 100 * 3000);
    let list = many(600, ", ", |i| format!("j.k{:02}x{i}", i % 60));
    let q = format!("get wide select {list}");
    between(about(&db, &q, &[]), 100 * 2000, 100 * 3000);
}

/// A text worked out is as long as what it was made of, wherever it goes
/// next: joined, picked by a `case` past its eighth pair, searched, held.
#[test]
fn a_text_worked_out_is_charged_its_length() {
    let db = database();
    let mb = [Value::Text("a".repeat(1 << 18))];
    let kb = (1 << 18) / 64;
    // Two hundred joins, each a copy of 256 KB.
    let joins = "+ ''".repeat(200);
    let q = format!("get t select count(*) where id = 1 and len($1 {joins}) < 0");
    between(about(&db, &q, &mb), 200 * kb / 32, 204 * kb / 32);
    let nested = |of: &str| format!("{}{of}{}", "lower(".repeat(100), ")".repeat(100));
    let light = "when false then 1 ".repeat(9);
    let past = nested(&format!("case {light} when true then $1 end"));
    let q = |e: &str| format!("get t select count(*) where id = 1 and {e} = 'x'");
    let straight = about(&db, &q(&nested("$1")), &mb);
    let picked = about(&db, &q(&past), &mb);
    between(picked, straight, straight + straight / 20);
}

/// What an order holds of its rows' keys is charged past eight megabytes,
/// and what comparing them takes by their length: by a field's own texts as
/// by those worked out, of a page that stops a few rows short as of one that
/// keeps them all.
#[test]
fn an_order_is_charged_what_it_holds_and_compares() {
    let mut db = database();
    exec(&mut db, "create collection long (n int, odd int, s text)");
    let put = fennec_ql::parse_one("put long $1").unwrap();
    let doc = |i: i64| {
        let s = Value::Text(format!("{i:06}{}", "x".repeat(4090)));
        let ints = [("n", i), ("odd", i % 2)].map(|(k, v)| (k.into(), Value::Int(v)));
        Value::object(ints.into_iter().chain([("s".into(), s)]).collect()).unwrap()
    };
    for from in 0..9 {
        let docs = (0..500).map(|i| doc(from * 500 + i * 7 % 500)).collect();
        db.execute_with(&put, &[Value::List(docs)]).unwrap();
    }
    let q = |k: &str| format!("get long select id order {k}");
    let held = (4500 * (4096 + 32) - (8 << 20)) / 128 - 2 * 4500;
    for key in ["s desc", "upper(s)"] {
        for page in ["", " limit 4490", " limit 10 offset 4480"] {
            let rows = about(&db, &format!("{}{page}", q(key)), &[]);
            between(rows, held, held + 4500 * 5);
        }
        // Cut to its page, one holds what an ordinary order does.
        let page = about(&db, &format!("{} limit 10", q(key)), &[]);
        between(page, 4500, 4500 * 5);
    }
    // Two texts are read as far as they are the same, by a language's order a
    // letter at a time: two comparisons a row to pick it out, and to put a
    // page in order the logarithm of it more.
    // Whether every row's begins alike or each as one in two does, and those
    // stand where they do.
    let fronts = ["x", "y"].map(|c| Value::Text(c.repeat(2048)));
    for (key, given) in [
        ("($1 + s)", &fronts[..1]),
        ("(case when odd = 1 then $1 else $2 end + s)", &fronts),
    ] {
        let of = |by: &str, page: &str| {
            let q = format!("get long select id where id <= 1000 order {key}{by}{page}");
            about(&db, &q, given)
        };
        let more = |page: &str| of(" collate tr", page) - of("", page);
        let one = 1000 * 2048 / 4 / 32;
        between(more(" limit 10"), 2 * one * 9 / 10, 3 * one);
        between(more(" limit 1 offset 998"), 11 * one * 9 / 10, 12 * one);
    }
    let apart = q("s collate tr limit 10");
    between(about(&db, &apart, &[]), 4500, 4500 * 5);
    // The front of the one is the other, whichever way it was held.
    for key in ["s", "s desc", "s, n * 2", "upper(s)"] {
        let whole = ids(query(&db, &q(key), &[]).unwrap());
        let first = ids(query(&db, &format!("{} limit 2000", q(key)), &[]).unwrap());
        assert_eq!(first, whole[..2000], "{key}");
        let _rows = examined_at_most(10_000_000);
        assert_eq!(ids(query(&db, &q(key), &[]).unwrap()), whole, "{key}");
    }
}

/// `snippet()` and `highlight()` read the text again to mark it, and are
/// charged its length: two units a byte, past the first few.
#[test]
fn marking_a_text_is_charged_its_length() {
    let mut db = database();
    exec(&mut db, "create collection page (body text @text)");
    let put = fennec_ql::parse_one("put page {body: $1}").unwrap();
    let text = |bytes: usize| Value::Text("a common word of it ".repeat(bytes / 20));
    for len in [100, 4_000, 40_000] {
        for _ in 0..50 {
            db.execute_with(&put, &[text(len)]).unwrap();
        }
    }
    let of = |list: &str, rows: &str| {
        let q = format!("get page select {list} where {rows} match body \"common\" limit 200");
        about(&db, &q, &[])
    };
    for list in ["snippet(body, 1)", "highlight(body)"] {
        let more = |rows: &str| of(list, rows) - of("id", rows);
        assert!(more("id <= 50") < 5, "{list}");
        for (rows, len) in [("id > 50 and id <= 100", 4_000), ("id > 100", 40_000)] {
            let whole = 50 * len / 16;
            between(more(rows), whole / 2, whole * 3 / 2);
        }
    }
}

/// The members of an object that make room for a new one are charged a
/// `set`: 20 000 of them put in front, each of every one before it, were
/// seconds for a row.
#[test]
fn a_set_of_many_paths_is_charged_what_it_moves() {
    fennec_ql::install();
    let mut db = Database::new();
    exec(&mut db, "create collection w (j json)");
    exec(&mut db, "put w {j: {z: 0}}");
    let set = |n: usize| many(n, ", ", |i| format!("j.k{:05}: {i}", n - i));
    let past = |db: &mut Database, q: &str, of: usize| {
        let statement = fennec_ql::parse_one(q).unwrap();
        let _rows = examined_at_most(of);
        db.execute(&statement).is_err()
    };
    let q = |n: usize| format!("set w {{{}}} where id = 1", set(n));
    // Half of three thousand squared, two of them a unit.
    let moved = 3000 * 3000 / 4 / 32;
    assert!(past(&mut db, &q(3000), moved));
    assert!(!past(&mut db, &q(3000), moved * 3 / 2));
    let r = query(&db, "get w select j.k00001, j.k03000, j.z", &[]).unwrap();
    let Response::Rows(r) = r else { panic!() };
    assert_eq!(r.rows[0].values, [2999, 0, 0].map(Value::Int));
}

/// A search that goes back over a text is charged the steps it takes,
/// however short its pattern: the two's lengths multiplied.
#[test]
fn a_pattern_met_in_part_is_charged_its_steps() {
    let db = database();
    let text = [Value::Text("a".repeat(20_000))];
    for front in [30, 59, 62] {
        let (pattern, needle) = (
            format!("'%{}b%'", "a".repeat(front)),
            format!("'{}b'", "a".repeat(front)),
        );
        let q = |test: &str| format!("get t select count(*) where id = 1 and $1 {test}");
        let steps = 20_000 * front;
        let like = about(&db, &q(&format!("like {pattern}")), &text);
        between(like, steps / 32 / 2, steps / 32 * 3);
        let ilike = about(&db, &q(&format!("ilike {pattern}")), &text);
        between(ilike, steps / 32 / 2, steps / 32 * 3);
        let has = about(&db, &q(&format!("~ {needle}")), &text);
        between(has, steps / 128 / 2, steps / 128 * 3);
    }
    // Past 64 the text is walked once.
    let q = format!(
        "get t select count(*) where id = 1 and $1 ~ '{}b'",
        "a".repeat(64)
    );
    assert!(about(&db, &q, &text) < 20_000 / 32);
}

/// A test that reads a text to its end is charged the text's length at each
/// time it is asked of a row, past the kilobyte a row's own charge covers.
#[test]
fn a_long_text_is_charged_each_time_it_is_searched() {
    fennec_ql::install();
    let mut db = Database::new();
    exec(
        &mut db,
        "create collection note (s text, nc text nocase, tags [text])",
    );
    let put = fennec_ql::parse_one("put note {s: $1, nc: $1, tags: $2}").unwrap();
    for len in [900, 4096] {
        let text = Value::Text("some words of it ".repeat(300)[..len].into());
        let tags = Value::List(vec![Value::Text("tag".into()); 200]);
        for _ in 0..50 {
            db.execute_with(&put, &[text.clone(), tags.clone()])
                .unwrap();
        }
    }
    let (short, long) = ("id <= 50", "id > 50");
    let q = |rows: &str, test: &str| format!("get note select count(*) where {rows} and ({test})");
    // One search of a kilobyte is a scan's, and of four times it is not.
    for test in [
        "s ~ 'zq'",
        "s like '%zq%'",
        "nc ~ 'zq'",
        "(s ~ 'zq') = true",
    ] {
        // Every row's id asked, and half of them searched.
        assert_eq!(charged(&db, &q(short, test)), 100, "{test}");
        between(about(&db, &q(long, test), &[]), 50 * 20, 50 * 130);
    }
    // Asked a hundred times, both are charged each: 4 bytes a unit.
    for test in [
        "s ~ 'zq'",
        "s like '%zq%'",
        "nc ~ 'zq'",
        "(s ~ 'zq') = true",
        "case when s ~ 'zq' then true else false end",
    ] {
        let many = any(100, &|_| test.to_string());
        let least = |len: usize| 50 * (100 * len / 4 - 256) / 32;
        for (rows, len) in [(short, 900), (long, 4096)] {
            let n = about(&db, &q(rows, &many), &[]);
            between(n, least(len), least(len) * 6 + 100);
        }
    }
    // As a list works them out, and a list's items looked through.
    let columns = many(100, ", ", |i| format!("s ~ 'zq{i}' as a{i}"));
    let q = format!("get note select {columns} where id > 50");
    between(about(&db, &q, &[]), 50 * 3000, 50 * 4000);
    let tags = any(100, &|i| format!("tags has 'zq{i}'"));
    let q = format!("get note select count(*) where {tags}");
    between(about(&db, &q, &[]), 100 * 2900, 100 * 3400);
}

/// A statement's parameters are laid out once for all its groups: a list of
/// ids a statement filters and groups on is charged its rows.
#[test]
fn a_groups_parameters_are_laid_out_once() {
    let db = database();
    let ids = [Value::List((0..ROWS as i64).map(Value::Int).collect())];
    let q = "get t select n, count(*) as c, sum(m) as s where n in $1 group by n";
    assert_eq!(charged_with(&db, q, &ids), ROWS);
    let Response::Rows(r) = query(&db, q, &ids).unwrap() else {
        panic!()
    };
    assert_eq!(r.rows.len(), ROWS);
    // Read by each group's `having`, it is charged each time.
    let q = "get t select n, count(*) as c group by n having $1 has n";
    between(charged_with(&db, q, &ids), ROWS * 60, ROWS * 130);
    // And answers as it did, over keys, aggregates, parameters and names.
    let q = "get t select m, count(*) as c, sum(n) + $2 as s group by m \
             having c > 10 and m < $1 and s > $2 order m limit 3";
    let Response::Rows(r) = query(&db, q, &[Value::Int(2), Value::Int(1000)]).unwrap() else {
        panic!()
    };
    let rows: Vec<_> = r.rows.iter().map(|r| r.values.clone()).collect();
    let sum = |m: i64| (0..ROWS as i64).filter(|n| n % 97 == m).sum::<i64>() + 1000;
    let want = |m: i64| vec![Value::Int(m), Value::Int(11), Value::Int(sum(m))];
    assert_eq!(rows, [want(0), want(1)]);
}

/// Names past the few that are looked through are found and refused as those
/// few are: a filter's paths, a list's, its computed columns and aggregates.
#[test]
fn many_names_are_told_apart() {
    fennec_ql::install();
    let mut db = Database::new();
    exec(&mut db, "create collection w (j json)");
    let members = many(200, ", ", |i| format!("k{i}: {i}"));
    exec(&mut db, &format!("put w {{j: {{{members}}}}}"));
    let all = (0..200).map(|i| format!("j.k{i} = {i}"));
    let each = all.clone().chain(all).collect::<Vec<_>>().join(" and ");
    let r = query(&db, &format!("get w select id where {each}"), &[]).unwrap();
    assert_eq!(ids(r), [1]);
    for (list, off) in [
        (many(200, ", ", |i| format!("j.k{i} + 1 as a{i}")), 1),
        (many(200, ", ", |i| format!("sum(j.k{i}) as a{i}")), 0),
        (many(200, ", ", |i| format!("j.k{i}")), 0),
    ] {
        let Response::Rows(r) = query(&db, &format!("get w select {list}"), &[]).unwrap() else {
            panic!()
        };
        let want: Vec<Value> = (0..200).map(|i| Value::Int(i + off)).collect();
        assert_eq!(r.rows[0].values, want, "{list}");
    }
    // A group's keys, its columns in its `having` and in an `order`, each the
    // first of its name, and one that is none of them.
    let keys = many(100, ", ", |i| format!("j.k{i} as a{i}"));
    let sums = many(100, ", ", |i| format!("sum(j.k{i} + 1) as s{i}"));
    let group = many(100, ", ", |i| format!("a{i}"));
    let holds = many(100, " and ", |i| format!("a{i} = {i} and s{i} = {}", i + 1));
    let order = many(100, ", ", |i| format!("s{i} desc, a{i}"));
    let q = |holds: &str, order: &str| {
        let q = format!("get w select {keys}, {sums} group {group} having {holds} order {order}");
        query(&db, &q, &[])
    };
    let Response::Rows(r) = q(&holds, &order).unwrap() else {
        panic!()
    };
    let want = (0..100).chain(1..101).map(Value::Int).collect::<Vec<_>>();
    assert_eq!((r.rows.len(), &r.rows[0].values), (1, &want));
    let Response::Rows(r) = q(&holds.replace("a99 = 99", "a99 = 98"), &order).unwrap() else {
        panic!()
    };
    assert!(r.rows.is_empty());
    assert!(q(&holds, &format!("{order}, a100")).is_err());
    let many_and = format!("get w select {keys} group {group} having {holds} and a100 = 1");
    assert!(fennec_ql::parse(&many_and).is_err());
    for item in ["j.k1 + 1", "sum(j.k1)"] {
        let list = many(100, ", ", |i| format!("{item} as a{i}"));
        let twice = fennec_ql::parse(&format!("get w select {list}, {item} as a40"));
        let e = twice.unwrap_err().to_string();
        assert!(e.contains("`a40` names two columns of the list"), "{e}");
    }
}

/// What is worked out of the rows a filter kept is charged for those rows,
/// and what is worked out of a group for the groups.
#[test]
fn what_is_worked_out_is_charged_by_the_rows_it_is_of() {
    let mut db = database();
    let sums = many(1000, ", ", |i| format!("sum(n) as a{i}"));
    between(
        charged(&db, &format!("get t select {sums}")),
        ROWS * 25,
        ROWS * 45,
    );
    let q = format!("get t select {sums} where n < 10");
    between(charged(&db, &q), ROWS + 250, ROWS + 900);
    let distinct = many(20, ", ", |i| format!("count(distinct n + {i}) as a{i}"));
    let q = format!("get t select {distinct}");
    between(charged(&db, &q), ROWS * 20, ROWS * 50);
    let columns = many(100, ", ", |i| format!("n + {i} as a{i}"));
    let all = charged(&db, &format!("get t select {columns}"));
    between(all, ROWS * 20, ROWS * 80);
    // Of the page's rows alone, after a scan of every one.
    let q = format!("get t select {columns} where n >= 990");
    assert_eq!(charged(&db, &q), ROWS + (all - ROWS) / 100);
    let keys = many(100, ", ", |i| format!("m + {i}"));
    let q = format!("get t select n order {keys} limit 10");
    between(charged(&db, &q), ROWS * 20, ROWS * 60);
    let fields = many(100, ", ", |i| ["m", "f"][i % 2].to_string());
    let q = format!("get t select n order {fields} limit 10");
    between(charged(&db, &q), ROWS * 40, ROWS * 100);
    // 97 groups of the thousand rows.
    let having = any(100, &|i| format!("count(*) = {}", i + 5000));
    let q = format!("get t select m, count(*) as c group by m having {having}");
    between(charged(&db, &q), ROWS + 97 * 40, ROWS + 97 * 120);
    // A level's columns over its ten children a parent.
    let columns = many(100, ", ", |i| ["v", "w"][i % 2].to_string());
    let q = format!("get t select id where id <= 10 lookup c on t = id select {columns}");
    assert_eq!(charged(&db, &q), ROWS + 100 + 100 * 18);
    // A `set`'s values over the rows it writes.
    let sum = many(100, " + ", |_| "n".to_string());
    let put = fennec_ql::parse_one(&format!("set t {{m: {sum}}} where n < 10")).unwrap();
    let _rows = examined_at_most(ROWS + 100);
    let e = db.execute(&put).unwrap_err().to_string();
    assert!(e.contains("--request-max-rows"), "{e}");
    drop(_rows);
    let _rows = examined_at_most(ROWS + 10 * 100);
    db.execute(&put).unwrap();
}

/// Children found once for the rows that share their key are copied for each
/// of them, and charged a row for four each time.
#[test]
fn children_shared_by_many_rows_are_charged_to_each() {
    fennec_ql::install();
    let mut db = Database::new();
    exec(
        &mut db,
        "create collection up (k int); create collection down (k int @hash, v int)",
    );
    exec(
        &mut db,
        &format!("put up [{}]", many(50, ", ", |_| "{k: 1}".into())),
    );
    let kids = many(200, ", ", |i| format!("{{k: 1, v: {i}}}"));
    exec(&mut db, &format!("put down [{kids}]"));
    let q = "get up select id lookup down on k = k select v";
    assert_eq!(charged(&db, q), 50 + 200 + 49 * 200 / 4);
}

/// A parameter read at each row is charged its bytes there, one compared
/// with a row's field nothing, and one a statement names again its bytes
/// each time, before anything is planned.
#[test]
fn a_long_parameter_is_charged_each_time_it_is_read() {
    let db = database();
    let text = |n: usize| [Value::Text("a".repeat(n))];
    let (kb, mb) = (text(1 << 10), text(1 << 20));
    let read = "get t select count(*) where m < 0 or len($1) < 0";
    assert_eq!(charged_with(&db, read, &kb), ROWS);
    // Copied and read, 64 bytes a unit each.
    between(charged_with(&db, read, &mb), ROWS * 1000, ROWS * 1100);
    // Compared as far as the two are the same, and copied for no group.
    let compared = "get t select count(*) where s = $1";
    assert_eq!(charged_with(&db, compared, &kb), ROWS);
    // Searched a byte at a time.
    let searched = "get t select count(*) where m < 0 or $1 ~ 'b'";
    assert_eq!(charged_with(&db, searched, &kb), ROWS);
    let longer = charged_with(&db, searched, &text(16 << 10));
    between(longer, ROWS * 110, ROWS * 140);
    // Five more readings of a megabyte, a row for 128 bytes, by one row.
    let again = format!(
        "get t select count(*) where id = 1 and {}",
        any(6, &|_| "s = $1".into())
    );
    assert_eq!(charged_with(&db, &again, &mb), 5 * (1 << 20) / 128 + 1);
    let list = [Value::List((0..10_000).map(Value::Int).collect())];
    let again = "get t select id where id = 1 and (n in $1 or m in $1)";
    assert_eq!(charged_with(&db, again, &list), 10_000 * 96 / 128 + 1);
    // Worked out once, over no row.
    let sum = many(100, " + ", |_| "len($1)".to_string());
    let put = fennec_ql::parse_one(&format!("put t {{n: {sum}}}")).unwrap();
    let mut db = db;
    let _rows = examined_at_most(100_000);
    let e = db.execute_with(&put, &mb).unwrap_err().to_string();
    assert!(e.contains("--request-max-rows"), "{e}");
}

/// A walk of the graph is charged its beam before it is taken, and one at
/// the width an index has unless told two for each vector of that.
#[test]
fn a_near_is_charged_its_beam() {
    fennec_ql::install();
    let mut db = Database::new();
    exec(&mut db, "create collection v (e vector<2> @hnsw, k int)");
    let rows = many(3000, ", ", |i| {
        format!("{{e: [{}, {}], k: 1}}", i % 55, i / 55)
    });
    exec(&mut db, &format!("put v [{rows}]"));
    let at = |q: &str| charged(&db, &format!("get v select id near e [3, 4] {q}"));
    assert_eq!(at("limit 10"), 2 * 100 + 10);
    assert_eq!(at("ef 100 limit 10"), 2 * 100 + 10);
    assert_eq!(at("ef 1000 limit 10"), 2 * 128 + 872 + 10);
    // No wider than the graph, whatever is asked.
    assert_eq!(at("ef 1000000 limit 1"), 2 * 128 + 2872 + 1);
    // The page widens it as `ef` does.
    assert_eq!(at("limit 1000"), 2 * 128 + 872 + 1000);
}

/// A count by `bucket` read off an ordered index is charged the entries it
/// reads, no row of which is, by what each is told.
#[test]
fn a_count_off_an_ordered_index_is_charged_its_entries() {
    let db = database();
    let q = "get t select bucket(at, 1h) as h, count(*) as c where at >= 0 group by h";
    let said = query(&db, &format!("explain {q}"), &[]).unwrap();
    assert!(format!("{said:?}").contains("the ordered index on at counted"));
    let one = charged(&db, q);
    between(one, ROWS / 8, ROWS);
    let counts = many(300, ", ", |i| format!("count(*) as c{i}"));
    let q = format!("get t select bucket(at, 1h) as h, {counts} where at >= 0 group by h");
    between(charged(&db, &q), ROWS * 6, ROWS * 20);
}

fn ids(r: Response) -> Vec<DocId> {
    let Response::Rows(r) = r else {
        panic!("{r:?}")
    };
    r.rows.iter().map(|r| r.id).collect()
}

/// A page put in order by expressions, or by many fields, a run of rows at
/// a time is the front of the whole order: ties by id, nulls, a `nocase`
/// field's folds, down and up, pages past a run and past the rows. A run is
/// 4 MB of keys, so each order is asked with thirty more that tie, whose
/// runs are of 4 096 rows and fewer.
#[test]
fn a_page_is_the_front_of_the_whole_order() {
    fennec_ql::install();
    let mut db = Database::new();
    exec(
        &mut db,
        "create collection o (a int, b int, f float, name text nocase)",
    );
    let mut x = 7u64;
    let mut next = |n: u64| {
        x = x
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (x >> 33) % n
    };
    let mut from = 0;
    while from < 20_000 {
        let docs: Vec<String> = (0..1000)
            .map(|_| {
                let name = ["ada", "Ada", "ADA", "bob", "Straße", "STRASSE"][next(6) as usize];
                let b = match next(9) {
                    0 => "null".to_string(),
                    b => b.to_string(),
                };
                format!(
                    "{{a: {}, b: {b}, f: {}.25, name: '{name}'}}",
                    next(40),
                    next(5)
                )
            })
            .collect();
        exec(&mut db, &format!("put o [{}]", docs.join(", ")));
        from += 1000;
    }
    // Each with a key that ties whatever ties before it.
    let orders = [
        ("a * 2", "0 * a"),
        ("a * 2 desc, b", "0 * a"),
        ("b + 1 desc, name", "0 * a"),
        ("name desc, a / 7", "0 * a"),
        ("coalesce(b, 100), f desc", "0 * a"),
        ("a, b, f, name, a desc, b desc", "a"),
        ("name, b desc, f, a, name desc", "a"),
    ];
    let orders = orders.iter().flat_map(|(o, tie)| {
        let wide = many(30, "", |_| format!(", {tie}"));
        [o.to_string(), format!("{o}{wide}")]
    });
    for order in orders {
        let all = ids(query(&db, &format!("get o select id order {order}"), &[]).unwrap());
        assert_eq!(all.len(), 20_000);
        for (limit, offset) in [
            (0, 0),
            (1, 0),
            (10, 0),
            (10, 4090),
            (2047, 0),
            (4097, 1),
            (9_990, 9),
            (10_001, 0),
            (30_000, 0),
        ] {
            let q = format!("get o select id order {order} limit {limit} offset {offset}");
            let page = ids(query(&db, &q, &[]).unwrap());
            let end = (offset + limit).min(all.len());
            assert_eq!(page, all[offset.min(end)..end], "{q}");
        }
    }
}

/// A long needle is looked for in the two's lengths together, and a long
/// pattern charged the steps it takes: both answer what a short one's
/// search would.
#[test]
fn a_long_needle_and_a_long_pattern_answer_as_they_did() {
    fennec_ql::install();
    let mut db = Database::new();
    exec(&mut db, "create collection b (s text, n text nocase)");
    let put = fennec_ql::parse_one("put b {s: $1, n: $1}").unwrap();
    let texts: Vec<String> = [
        "a".repeat(3000),
        format!("{}B{}", "a".repeat(1500), "a".repeat(1500)),
        format!("{}İb{}", "Aa".repeat(700), "é".repeat(400)),
        "short".to_string(),
    ]
    .to_vec();
    for t in &texts {
        db.execute_with(&put, &[Value::Text(t.clone())]).unwrap();
    }
    let needles = [
        "a".repeat(100),
        format!("{}b", "a".repeat(100)),
        format!("{}B{}", "A".repeat(70), "a".repeat(70)),
        format!("{}{}", "É".repeat(80), "x"),
        "é".repeat(80),
    ];
    for needle in &needles {
        let want: Vec<DocId> = (texts.iter().enumerate())
            .filter(|(_, t)| t.to_lowercase().contains(&needle.to_lowercase()))
            .map(|(i, _)| i as DocId + 1)
            .collect();
        let p = [Value::Text(needle.clone())];
        for q in [
            "get b select id where s ~ $1",
            "get b select id where n ~ $1",
            "get b select id where (s ~ $1) = true",
            "get b select id where (n ~ $1) = true",
        ] {
            assert_eq!(ids(query(&db, q, &p).unwrap()), want, "{q} {needle}");
            let _rows = examined_at_most(1_000_000);
            assert_eq!(
                ids(query(&db, q, &p).unwrap()),
                want,
                "{q} {needle}, charged"
            );
        }
        let exact: Vec<DocId> = (texts.iter().enumerate())
            .filter(|(_, t)| t.contains(needle.as_str()))
            .map(|(i, _)| i as DocId + 1)
            .collect();
        let p = [Value::Text(format!("%{needle}%"))];
        let q = "get b select id where s like $1";
        assert_eq!(ids(query(&db, q, &p).unwrap()), exact, "{needle}");
        let _rows = examined_at_most(1_000_000);
        assert_eq!(ids(query(&db, q, &p).unwrap()), exact, "{needle}, charged");
    }
    // Walked once past 64, by a field's folds too, in an expression as in a
    // filter's test.
    let p = [Value::Text(format!("{}b", "a".repeat(100)))];
    for test in ["n ~ $1", "(n ~ $1) = true", "s ~ $1", "(s ~ $1) = true"] {
        let q = format!("get b select id where id = 1 and {test}");
        assert!(charged_with(&db, &q, &p) < 200, "{test}");
    }
    // A hundred steps at each of three thousand places.
    let p = [Value::Text(format!("%{}b%", "a".repeat(100)))];
    let rows = charged_with(&db, "get b select id where id = 1 and s like $1", &p);
    between(rows, 3000 * 100 / 32 / 2, 3000 * 100 / 32 * 2);
}

/// A budget changes no answer, only whether there is one.
#[test]
fn a_weight_changes_no_answer() {
    let db = database();
    let wide = any(60, &|i| format!("n = {} or m = {i}", i * 11));
    for q in [
        format!("get t select n where {wide}"),
        format!("get t select n where not {wide} and s ~ '3'"),
        format!("get t select n where m < 40 and {wide} order m + n desc, n limit 30"),
        format!(
            "get t select {}",
            many(60, ", ", |i| format!("sum(n + {i}) as a{i}"))
        ),
        format!(
            "get t select m, count(distinct s) as c group by m having {}",
            any(60, &|i| format!("m = {i}"))
        ),
    ] {
        let free = format!("{:?}", query(&db, &q, &[]).unwrap());
        let _rows = examined_at_most(10_000_000);
        assert_eq!(format!("{:?}", query(&db, &q, &[]).unwrap()), free, "{q}");
    }
}
