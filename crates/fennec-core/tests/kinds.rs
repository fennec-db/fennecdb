//! Values of two kinds order by kind, but for the numbers -- an int, a
//! float and a time, by their true values -- and a text and bytes, by their
//! bytes (`Value::cmp_value`). A time equalled a text that read as it
//! before, while the int equal to the time ranked below that text: no
//! order, and `order coalesce(t, j)` over a time field and a json one
//! holding ints and ISO texts panicked in the standard library's sort. A
//! comparison still reads a text beside a time as the time it names
//! (`Value::cmp_read`), whichever side either came from -- a literal, a
//! parameter, a json field's ISO text, a text field's -- through the scan
//! and every index alike. And a group, a distinct count, a facet and a
//! sketch tell apart only what `cmp_value` does: a json field's `3` and
//! `3.0` were two groups. What holds a comparison to its value's kind is
//! read by the type its field is declared (`engine::seen`), to the rows it
//! is true of written out.

use fennec_core::collate::TextOrder;
use fennec_core::plugin::Registry;
use fennec_core::prelude::*;
use fennec_core::query::{eval, truthy, EvalCtx, RowAccess};
use fennec_core::time::format_iso;
use std::cmp::Ordering;

fn run(db: &mut Database, text: &str) -> Response {
    let mut last = Response::Affected(0);
    for s in fennec_ql::parse(text).unwrap_or_else(|e| panic!("{text}: {e}")) {
        last = db.execute(&s).unwrap_or_else(|e| panic!("{text}: {e}"));
    }
    last
}

fn with(db: &mut Database, text: &str, params: &[Value]) -> Result<Response> {
    db.execute_with(&fennec_ql::parse_one(text).unwrap(), params)
}

fn answer(db: &Database, text: &str, params: &[Value]) -> ResultSet {
    let s = fennec_ql::parse_one(text).unwrap_or_else(|e| panic!("{text}: {e}"));
    let r = db
        .query(&s, params)
        .unwrap_or_else(|e| panic!("{text}: {e}"));
    r.rows().unwrap().clone()
}

fn ids(db: &Database, text: &str, params: &[Value]) -> Vec<u64> {
    let mut out: Vec<u64> = answer(db, text, params).rows.iter().map(|r| r.id).collect();
    out.sort_unstable();
    out
}

fn count(db: &Database, text: &str) -> Value {
    answer(db, text, &[]).rows[0].values[0].clone()
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// 2026-01-01T00:00:00Z.
const MS: i64 = 1_767_225_600_000;

/// Where a value of the order below goes, worked out apart from
/// `cmp_value`: `null` first, then the numbers by value -- an int and a
/// time as their milliseconds, a half as itself, twice over so all are
/// ints -- then the texts by their bytes.
fn place(v: &Value) -> (u8, i128, Vec<u8>) {
    match v {
        Value::Null => (0, 0, vec![]),
        Value::Int(i) | Value::Timestamp(i) => (2, 2 * *i as i128, vec![]),
        Value::Float(f) => {
            assert_eq!(f.fract(), 0.5, "{f}");
            (2, (2.0 * f) as i128, vec![])
        }
        Value::Text(t) => (3, 0, t.as_bytes().to_vec()),
        v => panic!("{v:?}"),
    }
}

/// `order coalesce(t, j)` over a time field and a json one holding ints,
/// halves and the ISO texts of the same instants: the panic's rows, of
/// 1 191 to 2 530 rows a run. Every run answers, in the order worked out
/// apart -- every number below every text, ties in id order -- both ways.
#[test]
fn an_order_over_a_time_and_json_texts_is_one_order() {
    fennec_ql::install();
    let mut r = Rng(0x9e37_79b9_7f4a_7c15);
    for run_no in 0..60 {
        let mut db = Database::new();
        run(&mut db, "create collection e (t timestamp, j json)");
        let n = 1_191 + r.below(1_340);
        let mut docs = Vec::new();
        for _ in 0..n {
            let at = MS + r.below(20) as i64 - 10;
            let t = match r.below(3) {
                0 => Value::Timestamp(at),
                _ => Value::Null,
            };
            let j = match r.below(5) {
                0 => Value::Int(at),
                1 => Value::Float(at as f64 + 0.5),
                2 => Value::Text(format_iso(at)),
                3 => Value::Text(fennec_core::time::format_pg(at)),
                _ => Value::Null,
            };
            docs.push(Value::Object(vec![("j".into(), j), ("t".into(), t)]));
        }
        with(&mut db, "put e $1", &[Value::List(docs)]).unwrap();
        for (dir, flip) in [("", false), (" desc", true)] {
            let text = format!("get e select t, j order coalesce(t, j){dir}");
            let rows = answer(&db, &text, &[]).rows;
            assert_eq!(rows.len() as u64, n, "{text}");
            let key = |row: &Row| match &row.values[0] {
                Value::Null => row.values[1].clone(),
                t => t.clone(),
            };
            let mut want: Vec<(Value, u64)> = rows.iter().map(|r| (key(r), r.id)).collect();
            want.sort_by(|a, b| {
                let o = place(&a.0).cmp(&place(&b.0));
                let o = if flip { o.reverse() } else { o };
                o.then(a.1.cmp(&b.1))
            });
            let got: Vec<u64> = rows.iter().map(|r| r.id).collect();
            let want: Vec<u64> = want.iter().map(|w| w.1).collect();
            assert_eq!(got, want, "run {run_no}: {text}");
        }
    }
}

/// Whether an operator holds of an order.
type Holds = fn(Ordering) -> bool;

const OPS: [(&str, Holds); 6] = [
    ("=", |o| o == Ordering::Equal),
    ("!=", |o| o != Ordering::Equal),
    ("<", |o| o == Ordering::Less),
    ("<=", |o| o != Ordering::Greater),
    (">", |o| o == Ordering::Greater),
    (">=", |o| o != Ordering::Less),
];

/// A text written beside a time field -- a literal, a parameter, an item
/// of `in`, `has`'s item over a list of times -- is read as the time it
/// names, through the scan, a `@hash`, a `@sorted`, an index over several
/// fields and an expression alike; a text naming no time is above every
/// time. A text read off a row is read so too: a json field's ISO text
/// equals its time.
#[test]
fn a_text_written_beside_a_time_is_read_as_the_time() {
    fennec_ql::install();
    let mut db = Database::new();
    run(
        &mut db,
        "create collection w (t timestamp, th timestamp @hash, ts timestamp @sorted, \
         tc timestamp, z int, tl [timestamp], j json, @sorted(tc, z))",
    );
    let at = |i: i64| MS + i * 500;
    for i in 0..12 {
        let t = match i {
            11 => Value::Null,
            i => Value::Timestamp(at(i)),
        };
        let doc = "put w {t: $1, th: $1, ts: $1, tc: $1, z: 1, tl: $2, j: $3}";
        let list = Value::List(vec![t.clone(), Value::Timestamp(at(20))]);
        let j = Value::Text(format_iso(at(i)));
        with(&mut db, doc, &[t, list, j]).unwrap();
    }
    let fields = ["t", "th", "ts", "tc", "t + 0"];
    // The texts a time is written as, each the time `at(4)` but the last
    // two, which read as no time.
    let iso = format_iso(at(4));
    let texts = [
        iso.clone(),
        iso.replace('T', " "),
        iso.replace('Z', "+00:00"),
        fennec_core::time::format_pg(at(4)),
        "abc".to_string(),
        String::new(),
    ];
    for written in &texts {
        let time = fennec_core::time::parse(written).ok();
        for (op, holds) in OPS {
            // A time below every text naming none; row 12 holds no time,
            // a `null`, which is only ever unequal.
            let want: Vec<u64> = (1..=12u64)
                .filter(|&id| match (id, time) {
                    (12, _) => op == "!=",
                    (_, Some(ms)) => holds(at(id as i64 - 1).cmp(&ms)),
                    (_, None) => holds(Ordering::Less),
                })
                .collect();
            for f in fields {
                let lit = format!("get w where {f} {op} {}", quoted(written));
                assert_eq!(ids(&db, &lit, &[]), want, "{lit}");
                let param = format!("get w where {f} {op} $1");
                let p = [Value::Text(written.clone())];
                assert_eq!(ids(&db, &param, &p), want, "{param} {written}");
                let turned = format!("get w where $1 {} {f}", turn(op));
                assert_eq!(ids(&db, &turned, &p), want, "{turned} {written}");
            }
        }
        let want = match time {
            Some(_) => vec![5u64],
            None => vec![],
        };
        for f in fields {
            let text = format!("get w where {f} in [{}, \"zzz\"]", quoted(written));
            assert_eq!(ids(&db, &text, &[]), want, "{text}");
            let text = format!("get w where {f} in $1");
            let list = Value::List(vec![Value::Text(written.clone())]);
            assert_eq!(ids(&db, &text, &[list]), want, "{text} {written}");
        }
        let text = format!("get w where tl has {}", quoted(written));
        assert_eq!(ids(&db, &text, &[]), want, "{text}");
        let text = format!("get w where coalesce(tl, []) has {}", quoted(written));
        assert_eq!(ids(&db, &text, &[]), want, "{text}");
    }
    // A long list, which a filter looks a row up in.
    let long: Vec<Value> = (0..20).map(|i| Value::Text(format_iso(at(i)))).collect();
    for f in ["t", "th", "ts", "tc"] {
        let text = format!("get w where {f} in $1");
        let got = ids(&db, &text, &[Value::List(long.clone())]);
        assert_eq!(got, (1..=11).collect::<Vec<u64>>(), "{text}");
    }
    // A json field's ISO text is the time it names beside a time, either
    // side.
    let every: Vec<u64> = (1..=11).collect();
    for text in [
        "get w where t = j",
        "get w where j = t",
        "get w where j <= t",
    ] {
        assert_eq!(ids(&db, text, &[]), every, "{text}");
    }
    assert_eq!(ids(&db, "get w where t < j", &[]), Vec::<u64>::new());
    let now = [Value::Timestamp(at(4))];
    assert_eq!(ids(&db, "get w where j = $1", &now), [5]);
    assert_eq!(
        ids(&db, "get w where $1 < j", &now),
        (6..=12).collect::<Vec<_>>()
    );
    // `case` and `having` read a written text as a time too.
    let text = format!(
        "get w where t != null select case when t >= {} then 1 else 0 end as late",
        quoted(&iso)
    );
    let late: i64 = answer(&db, &text, &[])
        .rows
        .iter()
        .map(|r| match r.values[0] {
            Value::Int(n) => n,
            ref v => panic!("{v:?}"),
        })
        .sum();
    assert_eq!(late, 7, "{text}");
    let text = format!(
        "get w group z select z, max(t) as m having max(t) > {}",
        quoted(&iso)
    );
    assert_eq!(answer(&db, &text, &[]).rows.len(), 1, "{text}");
}

fn quoted(t: &str) -> String {
    format!("\"{t}\"")
}

/// `a op b` as `b turned a`.
fn turn(op: &str) -> &str {
    match op {
        "<" => ">",
        "<=" => ">=",
        ">" => "<",
        ">=" => "<=",
        o => o,
    }
}

/// What `cmp_value` finds equal is one group, one distinct value, one
/// sketched, one facet value and one `@unique` value: a json field's `3`
/// and `3.0`, `[3]` and `[3.0]`, a time and the int of its milliseconds,
/// bytes and the text of them. Through a `@hash` too.
#[test]
fn what_equals_is_one_group() {
    fennec_ql::install();
    let mut db = Database::new();
    run(
        &mut db,
        "create collection g (j json, jh json @hash, k text);
         create collection u (j json @unique);
         create collection cu (j json, z int, @unique(j, z));
         create collection x (t timestamp, b bytes, s text)",
    );
    let values = [
        Value::Int(3),
        Value::Float(3.0),
        Value::Float(3.5),
        Value::List(vec![Value::Int(3)]),
        Value::List(vec![Value::Float(3.0)]),
        Value::Text("3".into()),
        Value::Int(MS),
        Value::Float(MS as f64),
        Value::Text(format_iso(MS)),
        Value::Null,
    ];
    for v in &values {
        with(
            &mut db,
            "put g {j: $1, jh: $1, k: \"a\"}",
            std::slice::from_ref(v),
        )
        .unwrap();
    }
    for f in ["j", "jh"] {
        let text = format!("get g where {f} != null select {f}, count(*) as n group {f}");
        let mut got: Vec<Value> = answer(&db, &text, &[])
            .rows
            .iter()
            .map(|r| r.values[1].clone())
            .collect();
        got.sort_by(|a, b| a.cmp_value(b));
        let two = Value::Int(2);
        let one = Value::Int(1);
        assert_eq!(
            got,
            [one.clone(), one.clone(), one, two.clone(), two.clone(), two],
            "{text}"
        );
        for text in [
            format!("get g select count(distinct {f}) as n"),
            format!("get g select approx_count_distinct({f}) as n"),
            format!("get g select hll_estimate(hll_accumulate({f})) as n"),
        ] {
            assert_eq!(count(&db, &text), Value::Int(6), "{text}");
        }
        let text = format!("get g facet {f} limit 0");
        let facet = &answer(&db, &text, &[]).facets[0].values;
        let three = facet
            .iter()
            .find(|v| v.0.cmp_value(&Value::Int(3)) == Ordering::Equal)
            .unwrap_or_else(|| panic!("{text}: {facet:?}"));
        assert_eq!(three.1, 4, "{text}: {facet:?}");
        let held = facet.iter().filter(|v| !v.0.is_null()).count();
        assert_eq!(held, 5, "{text}: {facet:?}");
        // A time finds the numbers of its milliseconds and the text naming
        // it, a json `@hash` stepping aside for the scan: one value to `=`,
        // three to a group, as the order has them.
        let text = format!("get g where {f} = $1");
        assert_eq!(
            ids(&db, &text, &[Value::Timestamp(MS)]),
            [7, 8, 9],
            "{text}"
        );
    }
    let r = answer(&db, "get g group k select k, count(distinct j) as n", &[]);
    assert_eq!(r.rows[0].values[1], Value::Int(6));
    // `@unique` holds one of each, alone and beside another field.
    for (a, b) in [
        (Value::Int(3), Value::Float(3.0)),
        (
            Value::List(vec![Value::Int(3)]),
            Value::List(vec![Value::Float(3.0)]),
        ),
    ] {
        run(&mut db, "del u; del cu");
        with(&mut db, "put u {j: $1}", std::slice::from_ref(&a)).unwrap();
        let e = with(&mut db, "put u {j: $1}", std::slice::from_ref(&b)).unwrap_err();
        assert!(e.to_string().contains("unique"), "{e}");
        with(&mut db, "put cu {j: $1, z: 1}", std::slice::from_ref(&a)).unwrap();
        let e = with(&mut db, "put cu {j: $1, z: 1}", std::slice::from_ref(&b)).unwrap_err();
        assert!(e.to_string().contains("unique"), "{e}");
    }
    // A time and the int of its milliseconds, bytes and the text of them:
    // equal, and one value however they meet.
    with(
        &mut db,
        "put x {t: $1, b: $2}",
        &[Value::Timestamp(0), Value::Bytes(b"a".to_vec())],
    )
    .unwrap();
    with(&mut db, "put x {s: \"a\"}", &[]).unwrap();
    for text in [
        "get x select count(distinct coalesce(t, 0)) as n",
        "get x select count(distinct coalesce(b, s)) as n",
        "get x select approx_count_distinct(coalesce(t, 0)) as n",
    ] {
        assert_eq!(count(&db, text), Value::Int(1), "{text}");
    }
    let text = "get x select coalesce(t, 0) as k, count(*) as n group k";
    assert_eq!(answer(&db, text, &[]).rows.len(), 1, "{text}");
}

/// A json path's ISO text beside a time -- `now()` less a span, which the
/// parser folds to a time, a parameter, a time field -- is the time it
/// names, through the scan, a `@sorted` and a `@hash` on the path alike, an
/// ISO text a time was written into the field as among them. Ordered by
/// kind alone, every text was above every time: `j.at > now() - 1d` found
/// the rows of a week ago, and `t = j.at` none.
#[test]
fn a_json_time_compares_as_the_time_through_every_index() {
    fennec_ql::install();
    let hour = 3_600_000;
    let now = MS + 30 * 24 * hour;
    let iso = |ms: i64| Value::Text(format_iso(ms));
    let at = |v: Value| Value::Object(vec![("at".into(), v)]);
    for index in ["", "@sorted", "@hash"] {
        let mut db = Database::new();
        db.set_clock(Some(now));
        run(&mut db, "create collection c (t timestamp, j json)");
        if !index.is_empty() {
            run(&mut db, &format!("create index on c (j.at) {index}"));
        }
        let rows = [
            (Value::Timestamp(now - hour), at(iso(now - hour))),
            (
                Value::Timestamp(now - 168 * hour),
                at(iso(now - 168 * hour)),
            ),
            // A time written into a json field, which keeps its ISO text.
            (Value::Null, at(Value::Timestamp(now - hour / 2))),
            (Value::Null, at(iso(now - 168 * hour))),
        ];
        for (t, j) in rows {
            with(&mut db, "put c {t: $1, j: $2}", &[t, j]).unwrap();
        }
        let hour_ago = [Value::Timestamp(now - hour)];
        let cases: [(&str, &[Value], &[u64]); 11] = [
            ("get c where j.at > now() - 86400000", &[], &[1, 3]),
            ("get c where now() - 86400000 < j.at", &[], &[1, 3]),
            ("get c where j.at < now() - 86400000", &[], &[2, 4]),
            ("get c where j.at = $1", &hour_ago, &[1]),
            ("get c where $1 = j.at", &hour_ago, &[1]),
            ("get c where j.at in [$1]", &hour_ago, &[1]),
            ("get c where j.at >= $1", &hour_ago, &[1, 3]),
            ("get c where t = j.at", &[], &[1, 2]),
            ("get c where j.at = t", &[], &[1, 2]),
            (
                "get c where coalesce(t, j.at) > now() - 9000000",
                &[],
                &[1, 3],
            ),
            (
                "get c where coalesce(t, j.at) < now() - 9000000",
                &[],
                &[2, 4],
            ),
        ];
        for (text, params, want) in cases {
            assert_eq!(ids(&db, text, params), want, "{index}: {text}");
        }
    }
}

/// A comparison answers alike wherever it stands and whichever side each
/// value is on: a filter, a select list's item, an aggregate's `filter`, a
/// `having` -- whose fields reach the comparison as values lifted off the
/// group's rows, which once read as a statement's own.
#[test]
fn a_comparison_answers_alike_wherever_it_stands() {
    fennec_ql::install();
    let mut db = Database::new();
    run(
        &mut db,
        "create collection s (t timestamp, j json, x text, k int)",
    );
    let iso = |ms: i64| Value::Text(format_iso(ms));
    let text = |t: &str| Value::Text(t.into());
    let pg = Value::Text(fennec_core::time::format_pg(MS));
    let rows = [
        (Value::Timestamp(MS), iso(MS), iso(MS)),
        (Value::Timestamp(MS), iso(MS + 1000), pg),
        (Value::Timestamp(MS + 5000), iso(MS), text("abc")),
        (
            Value::Timestamp(MS),
            text("abc"),
            text(&format_iso(MS).replace('T', " ")),
        ),
        (Value::Timestamp(MS), Value::Int(MS), text("2026-01-01")),
        (Value::Null, iso(MS), Value::Null),
        (Value::Timestamp(MS - 1), Value::Null, iso(MS + 1)),
        (
            Value::Timestamp(MS + 1),
            Value::Float(MS as f64 + 0.5),
            text(""),
        ),
    ];
    for (k, (t, j, x)) in rows.into_iter().enumerate() {
        let doc = "put s {t: $1, j: $2, x: $3, k: $4}";
        with(&mut db, doc, &[t, j, x, Value::Int(k as i64 + 1)]).unwrap();
    }
    assert_eq!(ids(&db, "get s where t = j", &[]), [1, 5]);
    // Row 6's two nulls are equal, as a filter has them.
    assert_eq!(ids(&db, "get s where t = x", &[]), [1, 2, 4, 5, 6]);
    let selected = |text: &str, params: &[Value]| -> Vec<u64> {
        let mut out: Vec<u64> = answer(&db, text, params)
            .rows
            .iter()
            .filter(|r| r.values[0] == Value::Bool(true))
            .map(|r| r.id)
            .collect();
        out.sort_unstable();
        out
    };
    let counted = |text: &str, params: &[Value]| -> usize {
        match answer(&db, text, params).rows[0].values[0] {
            Value::Int(n) => n as usize,
            ref v => panic!("{text}: {v:?}"),
        }
    };
    let having = |text: &str, params: &[Value]| -> Vec<u64> {
        let mut out: Vec<u64> = answer(&db, text, params)
            .rows
            .iter()
            .map(|r| match r.values[0] {
                Value::Int(k) => k as u64,
                ref v => panic!("{text}: {v:?}"),
            })
            .collect();
        out.sort_unstable();
        out
    };
    let time = [Value::Timestamp(MS)];
    let pairs: [(&str, &str, &[Value]); 5] = [
        ("t", "j", &[]),
        ("t", "x", &[]),
        ("j", "x", &[]),
        ("j", "$1", &time),
        ("x", "$1", &time),
    ];
    for (a, b, params) in pairs {
        let agg = |e: &str| match e.starts_with('$') {
            true => e.to_string(),
            false => format!("max({e})"),
        };
        for (op, _) in OPS {
            let back = turn(op);
            let want = ids(&db, &format!("get s where {a} {op} {b}"), params);
            let forms = [
                (
                    "where, turned",
                    ids(&db, &format!("get s where {b} {back} {a}"), params),
                ),
                (
                    "select",
                    selected(&format!("get s select {a} {op} {b} as v"), params),
                ),
                (
                    "select, turned",
                    selected(&format!("get s select {b} {back} {a} as v"), params),
                ),
                (
                    "having",
                    having(
                        &format!("get s group k select k having {} {op} {}", agg(a), agg(b)),
                        params,
                    ),
                ),
                (
                    "having, turned",
                    having(
                        &format!("get s group k select k having {} {back} {}", agg(b), agg(a)),
                        params,
                    ),
                ),
            ];
            for (form, got) in forms {
                assert_eq!(got, want, "{a} {op} {b}, {form}");
            }
            for (x, o, y) in [(a, op, b), (b, back, a)] {
                let text = format!("get s select count(*) filter (where {x} {o} {y}) as n");
                assert_eq!(counted(&text, params), want.len(), "{text}");
            }
        }
    }
}

/// A text field beside a time reads its every spelling of it -- ISO, a
/// space for the `T`, an offset, PostgreSQL's, a date -- through the scan,
/// a `@hash`, a `@sorted` and an index over several fields alike: the
/// `@hash` filed the ISO text alone, and found that one where the scan
/// found them all.
#[test]
fn a_text_field_meets_a_time_alike_through_every_index() {
    fennec_ql::install();
    let mut db = Database::new();
    run(
        &mut db,
        "create collection x (s text, sh text @hash, ss text @sorted, sc text, z int, \
         @sorted(sc, z))",
    );
    let iso = format_iso(MS);
    let spellings = [
        iso.clone(),
        iso.replace('T', " "),
        iso.replace('Z', "+00:00"),
        fennec_core::time::format_pg(MS),
        "2026-01-01".to_string(),
        format_iso(MS + 1000),
        format_iso(MS - 1000),
        "abc".to_string(),
        String::new(),
    ];
    for s in &spellings {
        let doc = "put x {s: $1, sh: $1, ss: $1, sc: $1, z: 1}";
        with(&mut db, doc, &[Value::Text(s.clone())]).unwrap();
    }
    let time = [Value::Timestamp(MS)];
    for (op, holds) in OPS {
        let want: Vec<u64> = spellings
            .iter()
            .zip(1u64..)
            .filter(|(s, _)| match fennec_core::time::parse(s) {
                Ok(ms) => holds(ms.cmp(&MS)),
                // Above every time.
                Err(_) => holds(Ordering::Greater),
            })
            .map(|(_, id)| id)
            .collect();
        for f in ["s", "sh", "ss", "sc"] {
            let text = format!("get x where {f} {op} $1");
            assert_eq!(ids(&db, &text, &time), want, "{text}");
            let text = format!("get x where $1 {} {f}", turn(op));
            assert_eq!(ids(&db, &text, &time), want, "{text}");
        }
    }
    // `in`, short and long: a set keyed by the field's texts holds no time.
    let mut list = vec![Value::Timestamp(MS)];
    list.extend((1..10).map(|i| Value::Timestamp(MS + i * 7_000)));
    for f in ["s", "sh", "ss", "sc"] {
        for n in [1, list.len()] {
            let text = format!("get x where {f} in $1");
            let got = ids(&db, &text, &[Value::List(list[..n].to_vec())]);
            assert_eq!(got, [1, 2, 3, 4, 5], "{text} ({n})");
        }
    }
}

/// `greatest` and `least` choose as a comparison does: a text beside a
/// time is the time it names, as main chose. examples/analytics keeps a
/// symbol's latest quote with this `set`, `$2` the tick's time as ISO
/// text; chosen by kind, the text always won, `at` went back when a batch
/// came out of order, and the next batch's `case when at <= $2` took a
/// stale price.
#[test]
fn greatest_and_least_read_a_text_beside_a_time() {
    fennec_ql::install();
    let mut db = Database::new();
    run(
        &mut db,
        "create collection q (sym text @unique, px float, at timestamp, since timestamp, j json)",
    );
    let at = |m: i64| MS + m * 60_000;
    let iso = |m: i64| Value::Text(format_iso(at(m)));
    let first = "put q {sym: 'A', px: 10.0, at: $1, since: $1, j: $2}";
    with(&mut db, first, &[Value::Timestamp(at(10)), iso(10)]).unwrap();
    let tick = "set q {px: case when at <= $2 then $3 else px end, at: greatest(at, $2), \
                since: least(since, $2)} where sym = $1";
    let quote = |db: &Database| {
        answer(db, "get q select px, at, since", &[]).rows[0]
            .values
            .clone()
    };
    // Ticks of minutes 8, 9, 11 and 10, each its minute's price: the two
    // before the first and the last come out of order and leave the price
    // and the time as they were, the earliest kept by `least`.
    let ticks = [
        (8, 10.0, 10, 8),
        (9, 10.0, 10, 8),
        (11, 11.0, 11, 8),
        (10, 11.0, 11, 8),
    ];
    for (m, px, latest, earliest) in ticks {
        let p = [Value::Text("A".into()), iso(m), Value::Float(m as f64)];
        with(&mut db, tick, &p).unwrap();
        let want = [
            Value::Float(px),
            Value::Timestamp(at(latest)),
            Value::Timestamp(at(earliest)),
        ];
        assert_eq!(quote(&db), want, "the tick of minute {m}");
    }
    // Beside a row's time, an ISO text is the time it names; one naming no
    // time stays a text, above every time; a tie keeps the first; a null
    // is passed over. A json field's ISO text beside a time is read alike.
    let pick = "get q select greatest(at, $1) as a, least(at, $1) as b, greatest(j, $2) as c, \
                least(j, $2) as d";
    let t = Value::Timestamp;
    let cases = [
        (iso(5), t(at(12)), [t(at(11)), iso(5), t(at(12)), iso(10)]),
        (iso(20), t(at(3)), [iso(20), t(at(11)), iso(10), t(at(3))]),
        (iso(11), t(at(10)), [t(at(11)), t(at(11)), iso(10), iso(10)]),
        (
            Value::Text("abc".into()),
            Value::Null,
            [Value::Text("abc".into()), t(at(11)), iso(10), iso(10)],
        ),
    ];
    for (p1, p2, want) in cases {
        let got = answer(&db, pick, &[p1.clone(), p2.clone()]).rows[0]
            .values
            .clone();
        assert_eq!(got, want, "{p1:?} {p2:?}");
    }
    // Two texts still go by their bytes; `order`, `min` and `max` over
    // rows go by kind (`an_order_over_a_time_and_json_texts_is_one_order`).
    let texts = "get q select greatest('b', 'a') as a, least('b', 'a') as b";
    assert_eq!(
        answer(&db, texts, &[]).rows[0].values,
        [Value::Text("b".into()), Value::Text("a".into())]
    );
}

/// `x op v`.
fn cmp(x: &Expr, op: CmpOp, v: Value) -> Expr {
    Expr::Cmp(op, Box::new(x.clone()), Box::new(Expr::Lit(v)))
}

fn both(a: Expr, b: Expr) -> Expr {
    Expr::And(Box::new(a), Box::new(b))
}

fn either(a: Expr, b: Expr) -> Expr {
    Expr::Or(Box::new(a), Box::new(b))
}

fn not(a: Expr) -> Expr {
    Expr::Not(Box::new(a))
}

/// What a rule holds a comparison of `x` to a kind with
/// (`fennec_http::access`): the kind's lower edge and its upper, and what
/// ranks past each, for a bool, a number, a text and a text that reads as a
/// time.
fn edges(x: &Expr) -> [[Expr; 4]; 4] {
    use CmpOp::{Ge, Gt, Le, Lt};
    let text = |t: &str| Value::Text(t.into());
    let past = || Value::Bytes(vec![0xFF]);
    let (yes, year) = (|| Value::Bool(true), "0000-01-01");
    [
        [
            cmp(x, Ge, Value::Bool(false)),
            cmp(x, Le, yes()),
            cmp(x, Lt, Value::Bool(false)),
            cmp(x, Gt, yes()),
        ],
        [
            cmp(x, Gt, yes()),
            cmp(x, Lt, text("")),
            cmp(x, Le, yes()),
            cmp(x, Ge, text("")),
        ],
        [
            cmp(x, Ge, text("")),
            cmp(x, Lt, past()),
            cmp(x, Lt, text("")),
            cmp(x, Ge, past()),
        ],
        [
            either(cmp(x, Ge, text("")), cmp(x, Ge, text(year))),
            cmp(x, Lt, past()),
            both(cmp(x, Lt, text("")), cmp(x, Lt, text(year))),
            cmp(x, Ge, past()),
        ],
    ]
}

/// A row as its statement wrote it, read by name alone.
struct Told<'a>(DocId, &'a [(&'a str, Value)], &'a Schema);

impl RowAccess for Told<'_> {
    fn id(&self) -> DocId {
        self.0
    }
    fn field(&mut self, name: &str) -> Result<Value> {
        if name == "id" {
            return Ok(Value::Int(self.0 as i64));
        }
        let at = |n: &str| (self.1.iter().find(|(f, _)| *f == n)).map(|(_, v)| v.clone());
        Ok(match name.split_once('.') {
            None => at(name),
            Some((j, key)) => at(j).and_then(|v| match v {
                Value::Object(m) => m.into_iter().find(|(k, _)| k == key).map(|(_, v)| v),
                _ => None,
            }),
        }
        .unwrap_or(Value::Null))
    }
    fn text_order(&self, name: &str) -> TextOrder {
        (self.2.field(name)).map_or(TextOrder::BYTES, |f| f.text_order())
    }
}

/// A filter is bound and planned as [`fennec_core::engine::seen`] reads it
/// -- a comparison without the edge beside it that its field's type answers,
/// a time's two edges as the one that says both -- to the rows the filter
/// written out is true of, each worked out here from what the row was given:
/// over a field of every type and a json path, values of every kind in it
/// and none, every operator with a value of every kind on either side,
/// beside an edge of every kind in an `and`, an `or` and under a `not`, and
/// with another term around them; by the scan, an ordered index and one
/// over several fields, the rows and their count.
#[test]
fn an_edge_read_by_its_field_s_type_finds_the_rows_it_is_true_of() {
    use fennec_core::engine::seen;
    fennec_ql::install();
    let text = |t: &str| Value::Text(t.into());
    let texts = ["", "-1", "!x", "3", "2021", "2021-01-01", "z", "\u{10ffff}"];
    let mut kinds: Vec<Value> = texts.map(text).to_vec();
    kinds.extend([false, true].map(Value::Bool));
    kinds.extend([Value::Int(-1), Value::Int(3), Value::Float(2.5)]);
    kinds.extend([
        Value::List(vec![Value::Int(3)]),
        Value::List(vec![text("3")]),
        Value::List(vec![]),
        Value::Object(vec![]),
    ]);
    let kinds: Vec<Value> = (kinds.into_iter())
        .map(|v| Value::Object(vec![("v".into(), v)]))
        .collect();
    // The last two times are before the year 0, which no text names.
    let times = [MS, 1_609_459_200_000, 0, -62_167_219_200_000]
        .into_iter()
        .chain([-62_167_219_200_001, i64::MIN]);
    let floats = [f64::NEG_INFINITY, -0.5, 0.0, 2.5, 3.0, f64::NAN];
    let bytes = [&b""[..], b"3", b"\xFE", b"\xFF", b"\xFF\x01"];
    let fields: [(&str, &str, Vec<Value>); 8] = [
        (
            "i",
            "int",
            [i64::MIN, -1, 0, 3, i64::MAX].map(Value::Int).to_vec(),
        ),
        ("f", "float", floats.map(Value::Float).to_vec()),
        ("t", "text", texts.map(text).to_vec()),
        ("n", "text nocase", texts.map(text).to_vec()),
        ("at", "timestamp", times.map(Value::Timestamp).collect()),
        ("b", "bool", [false, true].map(Value::Bool).to_vec()),
        (
            "y",
            "bytes",
            bytes.map(|b| Value::Bytes(b.to_vec())).to_vec(),
        ),
        ("j", "json", kinds),
    ];
    let declared: String = (fields.iter())
        .map(|(n, ty, _)| format!("{n} {ty}, "))
        .collect();
    let mut db = Database::new();
    let ordered = ["i", "f", "t", "n", "at"];
    let several = ordered.map(|n| format!(", @sorted(k, {n})")).join("");
    for (c, more) in [("plain", ""), ("sorted", ""), ("keyed", several.as_str())] {
        run(
            &mut db,
            &format!("create collection {c} ({declared}k int{more})"),
        );
    }
    for n in ordered.into_iter().chain(["j.v"]) {
        run(&mut db, &format!("create index on sorted ({n}) @sorted"));
    }
    // Each value of a field in a row, beside the others', and then none.
    let most = fields.iter().map(|f| f.2.len()).max().unwrap();
    let rows: Vec<Vec<(&str, Value)>> = (0..=most)
        .map(|r| {
            let given = |(n, _, vs): &(&'static str, &str, Vec<Value>)| {
                (*n, vs.get(r).cloned().unwrap_or(Value::Null))
            };
            fields
                .iter()
                .map(given)
                .chain([("k", Value::Int(1))])
                .collect()
        })
        .collect();
    for c in ["plain", "sorted", "keyed"] {
        for row in &rows {
            let row = row
                .iter()
                .map(|(n, v)| (n.to_string(), v.clone()))
                .collect();
            with(&mut db, &format!("put {c} $1"), &[Value::Object(row)]).unwrap();
        }
    }
    let schema = db.collection("plain").unwrap().schema.clone();
    let registry = Registry::default();
    let ctx = EvalCtx {
        params: &[],
        registry: &registry,
        clock: None,
    };
    let holds = |e: &Expr| -> Vec<u64> {
        let of = |r: &usize| {
            let mut row = Told(*r as DocId + 1, &rows[*r], &schema);
            truthy(&eval(e, &mut row, &ctx).unwrap())
        };
        (0..rows.len()).filter(of).map(|r| r as u64 + 1).collect()
    };
    let get = |c: &str, what: &str| match fennec_ql::parse_one(&format!("get {c} {what}")) {
        Ok(Statement::Select(sel)) => sel,
        s => panic!("{s:?}"),
    };
    let gets = ["plain", "sorted", "keyed"].map(|c| (c, get(c, "select id"), get(c, "count")));
    let found = |get: &Select, e: &Expr| -> ResultSet {
        let filter = Some(e.clone());
        let get = Statement::Select(Select {
            filter,
            ..get.clone()
        });
        db.query(&get, &[]).unwrap().rows().unwrap().clone()
    };
    let name = |n: &str| Expr::Field(n.into());
    let values = [
        Value::Bool(true),
        Value::Int(3),
        Value::Float(2.5),
        text("3"),
        text(""),
        text("2021-01-01"),
    ];
    use CmpOp::{Eq, Ge, Gt, Le, Lt, Ne};
    let (mut asked, mut less) = (0, std::collections::BTreeMap::new());
    for (nth, x) in ["i", "f", "t", "n", "at", "b", "y", "j.v", "id"]
        .iter()
        .enumerate()
    {
        let x = name(x);
        for (v, op) in values
            .iter()
            .flat_map(|v| [Lt, Le, Gt, Ge, Eq, Ne].map(|op| (v, op)))
        {
            let one = || match nth % 2 {
                0 => cmp(&x, op, v.clone()),
                _ => Expr::Cmp(op, Box::new(Expr::Lit(v.clone())), Box::new(x.clone())),
            };
            for [floor, ceiling, under, over] in edges(&x) {
                let past = || either(under.clone(), over.clone());
                let few = || cmp(&name("id"), Le, Value::Int(4));
                for e in [
                    both(one(), floor.clone()),
                    both(one(), ceiling.clone()),
                    both(one(), not(past())),
                    not(either(one(), under.clone())),
                    not(either(one(), over.clone())),
                    not(either(one(), past())),
                    both(both(one(), floor), few()),
                    either(both(one(), ceiling), few()),
                    both(few(), not(either(one(), past()))),
                ] {
                    let want = holds(&e);
                    let read = seen(&schema, &e);
                    assert_eq!(holds(read), want, "{e:?} as {read:?}");
                    asked += 1;
                    let field = less.entry(nth).or_insert(0);
                    *field += (read != &e) as usize;
                    // One in eleven run whole, each field, operator, kind
                    // and place among them.
                    if asked % 11 != 0 {
                        continue;
                    }
                    let keyed = both(cmp(&name("k"), Eq, Value::Int(1)), e.clone());
                    for (c, rows, count) in &gets {
                        let e = if *c == "keyed" { &keyed } else { &e };
                        let rows = found(rows, e).rows;
                        let mut got: Vec<u64> = rows.iter().map(|r| r.id).collect();
                        got.sort_unstable();
                        assert_eq!(got, want, "{c}: {e:?}");
                        let n = &found(count, e).rows[0].values[0];
                        assert_eq!(*n, Value::Int(want.len() as i64), "{c}: {e:?}");
                    }
                }
            }
        }
    }
    // An edge is let go over each field whose type answers it, and asked of
    // every value of a path, which has no type.
    let typed = [0, 1, 2, 3, 4, 5, 8].iter().all(|n| less[n] > 0);
    assert!(typed && less[&7] == 0, "{less:?} of {asked}");
}
