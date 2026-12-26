//! What a statement writes once: each clause, each option of one, each word
//! of a field and each parameter of an index. A second took the first's
//! place without a word, so a filter appended to a text that already had
//! one -- `del docs where owner = $1` and then ` where id = $2` -- deleted
//! any owner's row. Refused at the second word, and read as it was in a
//! stored definition's text.

use fennec_ql::{parse, parse_exact};

/// The refusal of `text`, its place taken off: the place, and the words.
pub fn refused(text: &str) -> (usize, String) {
    let e = match parse(text) {
        Err(e) => e.to_string(),
        Ok(s) => panic!("{text} parsed: {s:?}"),
    };
    // The quick reading and the one as written refuse alike.
    assert_eq!(parse_exact(text).unwrap_err().to_string(), e, "{text}");
    let at = e.split("position ").nth(1).expect("a place");
    let (n, words) = at.split_once(": ").expect("the words after it");
    (n.parse().expect("a number"), words.to_string())
}

/// `head` and then `first` reads, and with `second` after it is refused at
/// `second`'s first word, which is `word`.
fn once(head: &str, first: &str, second: &str, word: &str) {
    let read = format!("{head} {first}");
    if let Err(e) = parse(&read) {
        panic!("{read}: {e}");
    }
    let text = format!("{read} {second}");
    let (at, words) = refused(&text);
    assert!(
        words.starts_with(&format!("`{word}` is written once")),
        "{text}: {words}"
    );
    assert_eq!(at, read.len() + 1, "{text}: {words}");
}

/// The clauses of a `get`, as many as stand beside each other.
const GET: [(&str, &str, &str); 13] = [
    ("select", "select a, b", "select c"),
    ("where", "where a = 1", "where b = 2"),
    ("near", "near v [1, 0]", "near v [0, 1] limit 1"),
    ("match", "match t 'fox'", "match t 'hen'"),
    ("fuse", "near v [1, 0] match t 'fox' fuse k 60", "fuse k 10"),
    (
        "rerank",
        "match t 'fox' rerank v [1, 0]",
        "rerank v [0, 1] candidates 9",
    ),
    ("order", "order a", "order by b desc"),
    ("count", "count", "count"),
    ("limit", "limit 1", "limit $2"),
    ("offset", "offset 0", "offset 5"),
    ("require", "require 1", "require 2 else 'two'"),
    ("facet", "facet a top 3", "facet b"),
    ("group", "select a, count(*) as n group a", "group by b"),
];

#[test]
fn a_clause_of_a_get_is_written_once() {
    for (word, first, second) in GET {
        once("get t", first, second, word);
        // Another clause between the two hides neither.
        if !["select", "count", "group", "facet"].contains(&word) {
            once("get t", &format!("{first} select x"), second, word);
        }
        // In any case, as every word of the language is read.
        once("get t", first, &second.to_uppercase(), word);
    }
    once(
        "get t select a, count(*) as n group a",
        "having n > 1",
        "having n > 2",
        "having",
    );
    // SQL's list before its `from` is the `select`, `*` too.
    once("select a from", "t", "select b", "select");
    once("select * from", "t where a = 1", "select b", "select");
    once("select distinct a from", "t", "select b", "select");
    once("select a from", "t order by a", "ORDER BY b", "order");
    once("explain get t", "where a = 1", "where b = 2", "where");
    // An inner `get`'s are its own, and written once there.
    parse("get t where id in (get u where a = 1 select t) limit 2").unwrap();
    let inner = "get t where id in (get u where a = 1 select t where b = 2) limit 2";
    let (at, words) = refused(inner);
    assert_eq!(Some(at), inner.find("where b"), "{words}");
    assert!(words.starts_with("`where` is written once"), "{words}");
}

#[test]
fn a_clause_of_a_write_is_written_once() {
    for head in [
        "set t {a: 1}",
        "update t set a = 1",
        "del t",
        "delete from t",
    ] {
        for (word, first, second) in [
            ("where", "where owner = $1", "where id = $2"),
            ("order", "order a", "order b"),
            ("limit", "limit 1", "limit 100"),
            ("returning", "returning a", "returning *"),
            ("require", "require 1", "require 1"),
        ] {
            once(head, first, second, word);
            once(head, &format!("{first} "), second, word);
        }
    }
    for head in ["put t {a: 1}", "insert t {a: 1} if absent", "put t $1"] {
        once(head, "require 1", "require 2", "require");
        once(head, "returning a", "returning b", "returning");
        once(head, "returning a require 1", "returning b", "returning");
    }
}

/// `lookup` ends the clauses above it: one after it is its collection's,
/// written once at each level.
#[test]
fn a_clause_is_written_once_a_level() {
    parse(
        "get o where a = 1 select a order a limit 1 offset 1 \
         lookup i on o_id where b = 2 select b order b limit 2 offset 2 required \
         lookup p on id = p_id where c = 3 select c order c limit 3 offset 3 required",
    )
    .unwrap();
    for (word, first, second) in [
        ("where", "where a = 1", "where b = 2"),
        ("select", "select a", "select b"),
        ("order", "order a", "order b"),
        ("limit", "limit 1", "limit 2"),
        ("offset", "offset 1", "offset 2"),
        ("required", "required", "required"),
        ("group", "select a, count(*) as n group a", "group b"),
    ] {
        once("get o where z = 0 lookup i on o_id", first, second, word);
        once(
            "get o lookup i on o_id where z = 0 lookup p on id = p_id",
            first,
            second,
            word,
        );
    }
    once(
        "get o lookup i on o_id select a, count(*) as n group a",
        "having n > 1",
        "having n > 2",
        "having",
    );
    let (_, words) = refused("get o lookup i on o_id where a = 1 require 1");
    assert!(words.starts_with("`require` counts the rows"), "{words}");
}

#[test]
fn an_option_is_written_once() {
    for (head, first, second, word) in [
        ("get t near v [1, 0]", "ef 10", "ef 20", "ef"),
        ("get t near v [1, 0] ef 10", "exact", "exact", "exact"),
        ("get t match b 'x'", "fuzzy 0", "fuzzy 2", "fuzzy"),
        ("get t match b 'x' fuzzy", "prefix", "prefix", "prefix"),
        ("get t near v $1 match b 'x' fuse", "k 1", "k 2", "k"),
        (
            "get t near v $1 match b 'x' fuse k 1",
            "candidates 5",
            "candidates 6",
            "candidates",
        ),
        (
            "alter collection t add x text",
            "required",
            "required",
            "required",
        ),
        (
            "alter collection t add x text",
            "nocase",
            "nocase",
            "nocase",
        ),
        (
            "alter collection t add x text",
            "collate und",
            "collate tr",
            "collate",
        ),
    ] {
        once(head, first, second, word);
    }
    // An index's parameters, by either name of the two that have two.
    for (args, word) in [
        ("@hnsw(cosine, m=8, m=16)", "m"),
        ("@hnsw(ef_c=64, l2, ef_construction=128)", "ef_construction"),
        ("@hnsw(ef_search=64, ef=128)", "ef"),
        ("@hnsw(quant=bit, quant=int8)", "quant"),
        ("@text(k1=1, b=1, k1=2)", "k1"),
        ("@text(b=0, b=1)", "b"),
        ("@text(chars, chars)", "chars"),
        ("@text(accents, chars, Accents)", "accents"),
        ("@text(prefix=4, prefix_max=6)", "prefix_max"),
        ("@text(prefix_min=2, prefix_min=3)", "prefix_min"),
    ] {
        for text in [
            format!("create collection t (f text {args})"),
            format!("create index on t (f) {args}"),
        ] {
            let (_, words) = refused(&text);
            let says = format!("`{word}` is written once");
            assert!(words.starts_with(&says), "{text}: {words}");
        }
    }
    let (_, words) = refused("create collection t (v vector<3> @hnsw(cosine, m=8, l2))");
    assert_eq!(words, "an index measures by one metric");
    let (_, words) = refused("create index on t using hnsw (v vector_l2_ops) with (m = 8, M = 16)");
    assert_eq!(words, "`m` is written once");
}

/// Where the first one goes: the words name the form that holds both.
#[test]
fn the_refusal_says_where_the_second_goes() {
    for (text, says) in [
        (
            "del t where owner = $1 where id = $2",
            "`where` is written once: its conditions go together, `<a> and <b>`",
        ),
        (
            "get t order a order b desc",
            "`order` is written once: what it names goes in one list, `<a>, <b>`",
        ),
        ("get t limit 5 limit 10", "`limit` is written once"),
        // Two statements on two lines, mostly.
        (
            "get t select a\nselect id from u",
            "`select` is written once: its names go in one list, and a `;` ends a statement \
             before the next",
        ),
        // Inside a bracket of SQL's list, whose `from` is past it.
        (
            "select a in (get u where c = 1 where d = 2 select b) as z from t",
            "`where` is written once: its conditions go together, `<a> and <b>`",
        ),
    ] {
        assert_eq!(refused(text).1, says, "{text}");
    }
}

/// A definition stored when a second clause took the first's place reads as
/// it was defined -- the digest its record holds is that tree's -- so its
/// database opens with it whole; a new one is refused, at the word.
#[cfg(feature = "statements")]
#[test]
fn a_stored_definition_reads_the_last_as_it_did() {
    use fennec_ql::{definition, stored_definition};
    for (twice, last) in [
        (
            "get t where a = 1 where b = 2 limit 1 limit 5 select a select b",
            "get t where b = 2 limit 5 select b",
        ),
        (
            "del t where owner = 1 where id = 2 require 1 require 2",
            "del t where id = 2 require 2",
        ),
        // `order` added its keys to the first's.
        (
            "get t select a order a order b desc",
            "get t select a order a, b desc",
        ),
        (
            "get t select a near v [1, 0] ef 10 ef 20 limit 3",
            "get t select a near v [1, 0] ef 20 limit 3",
        ),
        (
            "get t select a lookup u on k select c where c = 1 where d = 2",
            "get t select a lookup u on k select c where d = 2",
        ),
        (
            "insert t {a: 1} returning a returning b",
            "insert t {a: 1} returning b",
        ),
    ] {
        let text = |body: &str| format!("create statement s() public scans as {body}");
        let (digest, _) =
            stored_definition(&text(twice)).unwrap_or_else(|e| panic!("{twice}: {e}"));
        let want = definition(&text(last)).unwrap().digest().unwrap();
        assert_eq!(digest, want, "{twice}");
        let e = definition(&text(twice)).unwrap_err().to_string();
        assert!(e.contains("is written once"), "{twice}: {e}");
        // Read afresh after it, a text is refused again.
        assert!(parse(twice).is_err(), "{twice}");
    }
}

/// A document's fields, an insert's columns and an `update`'s names: the
/// last stood for all of them, so of two increments of one field one was
/// lost, and a path before its field was.
#[test]
fn a_field_of_a_document_is_written_once() {
    let twice = "was given twice";
    let after = "goes before a path into it";
    for (text, field, second, says) in [
        ("put t {a: 7, a: 8}", "a", 13, twice),
        ("insert t {a: 1}, {b: 2, c: 3, b: 4}", "b", 30, twice),
        ("set t {w: w + 1, w: w + 5} where id = 1", "w", 17, twice),
        ("put t {id: 9, \"id\": 10}", "id", 14, twice),
        ("put t {j.k: 1, j.k: 2}", "j.k", 15, twice),
        ("put t {j.k: 1, j: {k: 2}}", "j", 15, after),
        ("set t {j.k.l: 1, a: 1, j.k: null}", "j.k", 23, after),
        (
            "insert t {a: 1} if absent else set {b: 1, b: 2}",
            "b",
            42,
            twice,
        ),
        ("update t set a = 1, b = 2, a = 3", "a", 27, twice),
        ("update t set j.k = 1, j = null", "j", 22, after),
        ("insert into t (a, b, a) values (1, 2, 3)", "a", 21, twice),
        (
            "insert into t (a) values (1) on conflict (a) do update set b = 1, b = excluded.b",
            "b",
            66,
            twice,
        ),
        ("insert into t values {a: 1, a: 2}", "a", 28, twice),
    ] {
        assert_eq!(
            refused(text),
            (second, format!("field `{field}` {says}")),
            "{text}"
        );
    }
    for text in [
        // Another document's, a name another begins with, an inner object's.
        "put t {a: 1}, {a: 2}",
        "put t {a: 1, ab: 2, a_b: 3, A: 4}",
        "put t {j.k: 1, j.l: 2, jk: 3, j.kk: 4}",
        "put t {j: {k: 1}, k: 2}",
        // An object's own: its members' names, a `.` in one no path.
        "put t {j: {\"a.b\": 1, a: 2}}",
        "insert into t (a, b) values (1, 2), (3, 4)",
        // A path writes into what its field was given before it: the one
        // way a key takes an expression in a new object.
        "set t {j: {}, j.at: now(), j.n: n + 1} where id = 1",
        "update t set j = null, j.k.l = 1, j.k.m = 2",
    ] {
        parse(text).unwrap_or_else(|e| panic!("{text}: {e}"));
    }
}

/// However many fields there are, and wherever the two stand: past those
/// read one by one a set is asked for all.
#[test]
fn a_wide_document_is_held_to_it_too() {
    let of = |names: &[String]| {
        let pairs: Vec<_> = names.iter().map(|n| format!("{n}: 1")).collect();
        format!("put t {{{}}}", pairs.join(", "))
    };
    let wide: Vec<String> = (0..300).map(|i| format!("f{i}")).collect();
    parse(&of(&wide)).unwrap();
    for (n, m) in [(0, 299), (15, 16), (16, 17), (298, 299), (40, 250)] {
        for (first, second, lost) in [
            ("x", "x", true),
            ("x.y.z", "x", true),
            ("x.y.z", "x.y", true),
            ("x", "x.y", false),
            ("x.y", "x.y.z", false),
            ("x.y", "x.z", false),
        ] {
            let mut names = wide.clone();
            names.extend(["x-a", "xa", "x0"].map(|n| format!("\"{n}\"")));
            names[n] = first.into();
            names[m] = second.into();
            let read = parse(&of(&names));
            assert_eq!(read.is_err(), lost, "{n} {m} {first} {second}: {read:?}");
            if let Err(e) = read {
                let e = e.to_string();
                assert!(e.contains(&format!("field `{second}` ")), "{e}");
            }
        }
    }
    // A text of a hundred thousand fields is read in one pass, not each
    // beside every other: hours, were it so for ten times as many.
    let many: Vec<String> = (0..100_000).map(|i| format!("g{i}")).collect();
    let took = |names: &[String]| {
        let from = std::time::Instant::now();
        parse(&of(names)).unwrap();
        from.elapsed()
    };
    let long = 10 * took(&many) + std::time::Duration::from_secs(2);
    // And so is a path of as many keys beside twenty: each field it leads into
    // is hashed from its start, and all of 60 000 were gigabytes. Those past
    // the 64 a path may have are in none that is written, so a field given
    // over what comes after them is refused by the first there is.
    let path = |keys: usize| vec!["a"; keys].join(".");
    let beside = |more: &[String]| [&many[..20], more].concat();
    let took = took(&beside(&[path(60_000)]));
    assert!(
        took < long,
        "{took:?}, where ten times a list's and two seconds are {long:?}"
    );
    for (keys, over, lost) in [
        (65, 1, true),
        (65, 64, true),
        (66, 65, false),
        (64, 63, true),
    ] {
        let read = parse(&of(&beside(&[path(keys), path(over)])));
        assert_eq!(read.is_err(), lost, "{over} of {keys}: {read:?}");
    }
}

/// An aggregate folds one value, under a `filter` too, whose `case` was
/// written round the last of two and the first passed over.
#[test]
fn a_filtered_aggregate_folds_one_value() {
    for (call, why) in [
        ("sum(a, b)", "an aggregate takes one value"),
        ("avg(a, b)", "an aggregate takes one value"),
        ("max(a, b)", "`min` and `max` fold one value over the rows"),
        // Refused as it is read.
        ("count(a, b)", "expected `)`, found `b`"),
        ("count(distinct a, b)", "expected `)`, found `,`"),
    ] {
        for text in [
            format!("get t select {call} as x"),
            format!("get t select {call} filter (where c = 1) as x"),
            format!("get t group c select c, {call} filter (where a > 0) as x"),
        ] {
            let e = parse(&text).expect_err(&text).to_string();
            assert!(e.contains(why), "{text}: {e}");
        }
    }
    for text in [
        "get t select count(*) filter (where c = 1) as n",
        "get t select count(distinct a) filter (where c = 1) as n, sum(a + b) filter (where c) as s",
    ] {
        parse(text).unwrap_or_else(|e| panic!("{text}: {e}"));
    }
}

/// SQL's `create table`: its `id` once, one order a column, its case fold
/// beside it, and `null` not beside `not null`, as PostgreSQL reads one.
#[test]
fn a_table_says_each_thing_once() {
    for (text, says) in [
        (
            "create table t (id text, id int primary key, a int)",
            "duplicate field `id`",
        ),
        (
            "create table t (a text collate und collate tr)",
            "`collate` is written once",
        ),
        (
            "create table t (a text collate tr nocase)",
            "expected `)`, found `nocase`",
        ),
        (
            "create table t (a text collate tr collate \"C\")",
            "`collate` is written once",
        ),
        (
            "create table t (a int not null null)",
            "a column is `null` or `not null`",
        ),
        (
            "create table t (a int null unique not null, b int)",
            "a column is `null` or `not null`",
        ),
    ] {
        assert_eq!(refused(text).1, says, "{text}");
    }
    parse("create table t (id int primary key, a int null, b text collate tr not null)").unwrap();
    let both = "create table t (a text collate nocase collate tr)";
    assert_eq!(
        parse(both).unwrap(),
        parse("create table t (a citext collate tr)").unwrap()
    );
}
