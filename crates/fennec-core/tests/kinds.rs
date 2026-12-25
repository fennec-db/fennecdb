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
//! `3.0` were two groups. The order between kinds is a json field's: a
//! typed one is ordered beside its own kind alone (`Database::kinds_held`),
//! which each way a statement comes in asks, and these tests' own runs,
//! below it, do not.

use fennec_core::prelude::*;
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
/// kind alone, every text was above every time: `j.at > now() - 86400000` found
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

/// `text`, asked its comparisons as a way in asks them, before it runs.
fn held(db: &Database, text: &str, params: &[Value]) -> Result<()> {
    let s = fennec_ql::parse_one(text).unwrap_or_else(|e| panic!("{text}: {e}"));
    db.kinds_held(&s, params)
}

/// Every type a field has, and what may stand beside it under `<`, `<=`,
/// `>` and `>=`: a value of its own kind. One of another is refused, naming
/// both, a literal and a parameter alike, on either side: `del w where n <
/// $1` handed the text `"5"`, as a form sends it, took every row. Below the
/// check the engine still answers, and what the refusal says of the answer
/// holds: every row that is not null, or none.
#[test]
fn a_typed_field_is_ordered_beside_its_kind_alone() {
    fennec_ql::install();
    let mut db = Database::new();
    let rows = "create collection w (b bool, n int, f float, t text, y bytes, at timestamp, \
                v vector<2>, xs [int], s sparse<8>, p geo, j json);
                put w {b: false, n: -9223372036854775807, f: -1.5, t: '', y: '', \
                at: '0001-01-01', v: [-9, 0], xs: [-9], s: '{1:-9}/8', p: [-9, 0], j: null};
                put w {b: true, n: 9223372036854775807, f: 1e300, t: '~~~', y: '~~~', \
                at: '9999-01-01', v: [9, 0], xs: [9, 9], s: '{1:9}/8', p: [9, 0], j: {k: 1}};
                put w {b: null}";
    // Its lists of numbers as written, for the fields that keep them so.
    for s in fennec_ql::parse_exact(rows).unwrap() {
        db.execute(&s).unwrap();
    }
    // Each kind of value: as a parameter, as a literal where the language
    // writes one, and what the refusal calls it.
    let text = |t: &str| Value::Text(t.into());
    let ints = |of: &[i64]| Value::List(of.iter().map(|n| Value::Int(*n)).collect());
    let object = Value::Object(vec![("k".into(), Value::Int(1))]);
    let values = [
        (Value::Bool(true), "true", "bool"),
        (Value::Int(5), "5", "int"),
        (Value::Float(5.5), "5.5", "float"),
        (Value::Timestamp(MS), "", "timestamp"),
        (text("5"), "'5'", "text"),
        (text("2026-01-01"), "'2026-01-01'", "text"),
        (Value::Bytes(vec![1]), "", "bytes"),
        (ints(&[1, 2]), "", "list"),
        (ints(&[1, 256]), "", "list"),
        (Value::Vector(vec![1.0, 2.0]), "[1, 2]", "vector"),
        (object, "", "object"),
    ];
    // The places above of what each type takes: a list bytes too, which the
    // engine reads one of numbers from 0 to 255 beside as the bytes it writes.
    let lists = &[6, 7, 8, 9][..];
    let types = [
        ("b", "bool", &[0][..]),
        ("n", "int", &[1, 2, 3]),
        ("f", "float", &[1, 2, 3]),
        ("t", "text", &[3, 4, 5, 6]),
        ("y", "bytes", &[4, 5, 6, 7, 9]),
        ("at", "timestamp", &[1, 2, 3, 5]),
        ("v", "vector<2>", lists),
        ("xs", "[int]", lists),
        ("s", "sparse<8>", lists),
        ("p", "geo", lists),
        ("j", "json", &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10]),
    ];
    for (field, ty, takes) in types {
        for (i, (v, written, kind)) in values.iter().enumerate() {
            let param = [v.clone()];
            for (op, _) in OPS {
                let mut texts = vec![
                    (format!("{field} {op} $1"), "$1", op),
                    (format!("$1 {op} {field}"), "$1", op),
                ];
                if !written.is_empty() {
                    texts.push((format!("{field} {op} {written}"), written, op));
                }
                for (cond, given, op) in texts {
                    let sql = format!("get w where {cond}");
                    let answer = held(&db, &sql, &param);
                    if matches!(op, "=" | "!=") || takes.contains(&i) {
                        assert_eq!(answer, Ok(()), "{sql} {v:?}");
                        continue;
                    }
                    let given = match *written {
                        "[1, 2]" if given != "$1" => "[1,2]",
                        _ => given,
                    };
                    let why = match (ty, v) {
                        ("timestamp", Value::Text(t)) => format!(
                            "`{t}` names no time: `at` is compared with an ISO time, \
                             `2026-12-25T07:00:00Z`, or epoch milliseconds"
                        ),
                        _ => format!(
                            "`{field}` is {ty}, and {given} is {kind}: `{op}` between them \
                             holds for every row or for none"
                        ),
                    };
                    assert_eq!(answer, Err(Error::Query(why)), "{sql} {v:?}");
                    let n = ids(&db, &sql, &param).len();
                    assert!(n == 0 || n == 2, "{sql} {v:?}: {n} rows");
                }
            }
        }
        // A null orders beside nothing, and refuses nothing.
        let sql = format!("get w where {field} < $1");
        assert_eq!(held(&db, &sql, &[Value::Null]), Ok(()), "{sql}");
        // An `in` is an equality with each of its values.
        let sql = format!("get w where {field} in [true, 5, 'x']");
        assert_eq!(held(&db, &sql, &[]), Ok(()), "{sql}");
    }
}

/// Each place a statement compares in is asked by the fields of the
/// collection it stands over, a function whose answers are of one kind
/// whatever it is given as a field of that kind is, and a column by what it
/// is worked out of, beside a value and beside another; a json path is left
/// to order as it does. A statement over a collection that is not there is
/// refused for that, as it runs.
#[test]
fn every_place_a_statement_compares_in_is_asked() {
    fennec_ql::install();
    let mut db = Database::new();
    run(
        &mut db,
        "create collection w (n int, t text, at timestamp, p geo, j json);
         create collection c (w int @hash, n text)",
    );
    let number = "is a number, and 'x' is text: `<` between them holds for every row or for none";
    let int = "`n` is int, and 'x' is text: `<` between them holds for every row or for none";
    let child = "`n` is text, and 5 is int: `<` between them holds for every row or for none";
    let time = "names no time: `at` is compared with an ISO time, `2026-12-25T07:00:00Z`, or \
                epoch milliseconds";
    for (text, why) in [
        // A filter's, at any depth.
        ("get w where n < 'x'", int.to_string()),
        ("get w where t = 'a' and not (t = 'b' or n < 'x')", int.into()),
        ("get w where (case when n < 'x' then 1 else 0 end) = 1", int.into()),
        ("explain get w where n < 'x'", int.into()),
        ("get w where n < 'x' count", int.into()),
        ("get w where at between 'yesterday' and now()", format!("`yesterday` {time}")),
        ("get w where at between '2026-01-01' and ''", format!("`` {time}")),
        // A list's, a group's, a having's, an order's.
        ("get w select case when n < 'x' then 1 else 0 end as low", int.into()),
        ("get w select sum(case when n < 'x' then 1 else 0 end) as low", int.into()),
        ("get w select count(*) as k group case when n < 'x' then 1 else 0 end", int.into()),
        ("get w select n, count(*) as k group n having n < 'x'", int.into()),
        ("get w select t, max(n) as m group t having m < 'x'", format!("`m` {number}")),
        ("get w select t, count(*) as k group t having k < 'x'", format!("`k` {number}")),
        ("get w select t, sum(n) + 1 as s group t having s < 'x'", format!("`s` {number}")),
        ("get w select t, count(*) as k group t having count(*) < 'x'", format!("`count(...)` {number}")),
        ("get w order case when n < 'x' then 0 else 1 end", int.into()),
        // Another collection's, by its own fields.
        ("get w lookup c on w where n < 5", child.into()),
        ("get w where id in (get c select w where n < 5)", child.into()),
        ("get w select id where n < 5 lookup c on w select n, count(*) as k group n having n < 5", child.into()),
        // A write's.
        ("set w {n: 1} where n < 'x'", int.into()),
        ("set w {t: case when n < 'x' then 'a' else 'b' end}", int.into()),
        ("set w {n: 1} order case when n < 'x' then 0 else 1 end limit 1", int.into()),
        ("del w where n < 'x'", int.into()),
        ("del w where at < 'yesterday'", format!("`yesterday` {time}")),
        ("put w {id: 1, n: 2} if absent else set {n: case when n < 'x' then 1 else n end}", int.into()),
        ("put w {id: 1, n: 2} if absent else set {n: case when new.n < 'x' then 1 else n end}", int.replace("`n`", "`new.n`")),
        ("insert into w (id, n) values (1, 2) on conflict (id) do update set n = case when excluded.n < 'x' then 1 else w.n end", int.replace("`n`", "`new.n`")),
        // A function's whose answer is of one kind.
        ("del w where distance(p, [13, 38]) < 'x'", format!("`distance(...)` {number}")),
        ("get w where len(t) < 'x'", format!("`len(...)` {number}")),
        ("get w select t group t having avg(n) < 'x'", format!("`avg(...)` {number}")),
        ("get w select t group t having max(at) < 'yesterday'", format!("`yesterday` {time}").replace("`at`", "`max(...)`")),
        ("get w where timestamp(j.at) < 'yesterday'", format!("`yesterday` {time}").replace("`at`", "`timestamp(...)`")),
        // Two of a row's own.
        ("get w where n < t", int.replace("'x'", "`t`")),
        ("get w where n * 2 < t + 'x'", format!("`n * 2` {number}").replace("'x' is", "`t + 'x'` is a")),
        ("get w select t, count(*) as k group t having k < t", format!("`k` {number}").replace("'x'", "`t`")),
        ("put w {id: 1, n: 2} if absent else set {n: case when new.n < t then 1 else n end}", int.replace("`n`", "`new.n`").replace("'x'", "`t`")),
    ] {
        assert_eq!(held(&db, text, &[]), Err(Error::Query(why)), "{text}");
    }
    for text in [
        "get w where n < 5 and t < 'x' and at < '2026-01-01' and at < now() and t < now()",
        "get w where j.n < 'x' and j.n < 5 and j < 'x' and j.at < 'yesterday'",
        "get w where n * 2 < len(t) and n < at and at < t and greatest(at, 'x') < 'y'",
        "get w where n < j.n and j.n < t and j < at and coalesce(n, t) < n",
        "get w select t, max(n) as m group t having m < 5 and t < 'x' and max(n) < 5",
        // `n` is a key of the group and a column of its own: left to it.
        "get w select n as k, max(t) as n group k having n < 'x' and n < 5",
        "get w lookup c on w where n < 'x'",
        "get w where id in (get c select w where n < 'x')",
        "put w {id: 1, n: 2} if absent else set {t: case when j.n < 'x' then 'a' else 'b' end}",
        "del nowhere where n < 'x'",
    ] {
        assert_eq!(held(&db, text, &[]), Ok(()), "{text}");
    }
    // A name that is a key's and another column's is of either's kind.
    let both = "get w select n as k, max(t) as n group k having n < true";
    let why = "`n` is a number or a text, and true is bool: `<` between them holds for every \
               row or for none";
    assert_eq!(held(&db, both, &[]), Err(Error::Query(why.into())));
    // A long text is named by its first characters, cut between two.
    let long = Value::Text("ü".repeat(1000));
    let e = held(&db, "get w where at < $1", &[long]).unwrap_err();
    assert_eq!(e, Error::Query(format!("`{}...` {time}", "ü".repeat(40))));
}

/// What is worked out of a row is of the kind its parts tell -- a product a
/// number, a time moved a time, two texts joined a text, a `coalesce` and a
/// `case` one of their values' -- and is ordered beside that kind alone, as
/// a field is: `n * 2 < $1` handed a form's `"5"` was every row. What the
/// refusal says of the answer holds below the check. One whose parts may be
/// of any kind, or are of two, and one that is an error whatever it meets,
/// are left to the run.
#[test]
fn what_is_worked_out_of_a_row_is_ordered_beside_its_own_kind() {
    fennec_ql::install();
    let mut db = Database::new();
    run(
        &mut db,
        "create collection w (n int, f float, t text, at timestamp, b bool, v vector<2>, j json);
         put w [{n: 1, f: 1.5, t: 'a', at: '2026-01-01', b: true, v: [1, 2], j: {n: 5, t: 'k'}}, \
         {n: 9, f: 0.5, t: 'z', at: '2025-01-01', b: false, v: [3, 4], j: {n: 0, t: ''}}]",
    );
    // Beside what it is, and beside another kind.
    let numbers = (
        ["5", "0.5", "now()"],
        ["'5'", "true", "'2026-01-01'"],
        "a number",
    );
    let times = (
        ["5", "'2026-01-01'", "now()"],
        ["'yesterday'", "true", "''"],
        "a time",
    );
    let texts = (["'m'", "'5'", "now()"], ["5", "true", "0.5"], "a text");
    let truths = (["true", "false", "null"], ["5", "'x'", "now()"], "a bool");
    let kind = |v: &str| match v {
        "true" => "bool",
        "5" => "int",
        "0.5" => "float",
        "now()" => "timestamp",
        _ => "text",
    };
    for (side, called, (takes, refuses, is)) in [
        ("n * 2", "n * 2", numbers),
        ("n / f", "n / f", numbers),
        ("n + 0", "n + 0", numbers),
        ("-n", "-n", numbers),
        ("(n + 1) * 2", "(...) * 2", numbers),
        ("now() - at", "now(...) - at", numbers),
        ("j.n + 1", "j.n + 1", numbers),
        ("j.n * j.n", "j.n * j.n", numbers),
        ("coalesce(n, 0)", "coalesce(...)", numbers),
        ("greatest(n, f)", "greatest(...)", numbers),
        ("least(n, null, 3)", "least(...)", numbers),
        ("case when b then n else 0 end", "case ... end", numbers),
        (
            "case when n < 5 then n when b then f else 1 end",
            "case ... end",
            numbers,
        ),
        ("norm(v) + 1", "norm(...) + 1", numbers),
        ("bucket(n, 1d)", "bucket(...)", numbers),
        ("at + 1000", "at + 1000", times),
        ("1000 + at", "1000 + at", times),
        ("at - n", "at - n", times),
        ("bucket(at, 1d)", "bucket(...)", times),
        ("bucket(at, 1d, 'Europe/Berlin')", "bucket(...)", times),
        ("coalesce(at, now())", "coalesce(...)", times),
        ("t + 'x'", "t + 'x'", texts),
        ("j.t + 'x'", "j.t + 'x'", texts),
        ("lower(t)", "lower(...)", texts),
        ("coalesce(upper(t), '')", "coalesce(...)", texts),
        ("(n = 1)", "(...)", truths),
        ("coalesce(b, false)", "coalesce(...)", truths),
    ] {
        for (op, _) in OPS {
            for v in takes {
                let sql = format!("get w where {side} {op} {v}");
                assert_eq!(held(&db, &sql, &[]), Ok(()), "{sql}");
            }
            for v in refuses {
                let sql = format!("get w where {side} {op} {v}");
                // The time of now, a value once the statement runs, is
                // handed over here as the one it is.
                let param = [Value::Timestamp(MS)];
                let (sql, given) = match v {
                    "now()" => (sql.replace("now()", "$1"), "$1"),
                    v => (sql, v),
                };
                let answer = held(&db, &sql, &param);
                if matches!(op, "=" | "!=") {
                    assert_eq!(answer, Ok(()), "{sql}");
                    continue;
                }
                let why = match (is, v.strip_prefix('\'')) {
                    ("a time", Some(t)) => format!(
                        "`{}` names no time: `{called}` is compared with an ISO time, \
                         `2026-12-25T07:00:00Z`, or epoch milliseconds",
                        t.trim_end_matches('\'')
                    ),
                    _ => format!(
                        "`{called}` is {is}, and {given} is {}: `{op}` between them holds for \
                         every row or for none",
                        kind(v)
                    ),
                };
                assert_eq!(answer, Err(Error::Query(why)), "{sql}");
                let n = ids(&db, &sql, &param).len();
                assert!(n == 0 || n == 2, "{sql}: {n} rows");
            }
        }
    }
    // The value's side is worked out too: a `coalesce` of a parameter is what
    // it was handed, a text's a text.
    let text = "get w where n < coalesce($1, 5) select id";
    let why = "`n` is int, and `coalesce(...)` is a text: `<` between them holds for every row \
               or for none";
    let five = [Value::Text("5".into())];
    assert_eq!(held(&db, text, &five), Err(Error::Query(why.into())));
    assert_eq!(ids(&db, text, &five).len(), 2);
    for v in [Value::Int(5), Value::Null, Value::Timestamp(5)] {
        assert_eq!(held(&db, text, &[v]), Ok(()));
    }
    for text in [
        "get w where j.n < 'x' and coalesce(j.n, 0) < 'x' and lower(j.t) < 5",
        "get w where coalesce(n, t) < 'x' and coalesce(n, t) < 5 and greatest(at, 'x') < 'y'",
        "get w where n * 2 < len(t) and n + 1 < f",
        "get w where nope + 1 < 'x' and bucket(nope, 1d) < 'x'",
        "get w where t + 1 < 'x' and at * 2 < 5 and null + 1 < 'x'",
    ] {
        assert_eq!(held(&db, text, &[]), Ok(()), "{text}");
    }
}

/// Two columns are refused an order between them where the engine answers it
/// by their kinds, every row or none, and let stand where it reads what they
/// hold, a text beside a time and a list of numbers beside bytes among them:
/// the check's table of kinds is the engine's own order.
#[test]
fn two_columns_are_ordered_where_the_engine_reads_what_they_hold() {
    fennec_ql::install();
    let mut db = Database::new();
    run(
        &mut db,
        "create collection w (b bool, n int, f float, at timestamp, t text, y bytes, l [int])",
    );
    // A lower and a higher value a column, those of two that are read beside
    // each other apart as one column's are; a row for each choice of them.
    let of = [
        ("b", "bool", ["false", "true"]),
        ("n", "int", ["1", "9"]),
        ("f", "float", ["1.5", "9.5"]),
        ("at", "timestamp", ["1", "9"]),
        (
            "t",
            "text",
            ["'1970-01-01T00:00:00.001Z'", "'1970-01-01T00:00:00.009Z'"],
        ),
        (
            "y",
            "bytes",
            ["'1970-01-01T00:00:00.001Z'", "'1970-01-01T00:00:00.009Z'"],
        ),
        ("l", "[int]", ["[1]", "[99]"]),
    ];
    let every = 1usize << of.len();
    let rows: Vec<String> = (0..every)
        .map(|row| {
            let held = of.iter().enumerate();
            let fields: Vec<String> = held
                .map(|(i, (name, _, two))| format!("{name}: {}", two[row >> i & 1]))
                .collect();
            format!("{{{}}}", fields.join(", "))
        })
        .collect();
    run(&mut db, &format!("put w [{}]", rows.join(", ")));
    let mut refused = 0;
    for (a, is, _) in of {
        for (b, and, _) in of.iter().filter(|(b, ..)| *b != a) {
            for op in ["<", "<=", ">", ">="] {
                let sql = format!("get w where {a} {op} {b} select id");
                let n = ids(&db, &sql, &[]).len();
                let want = match n == 0 || n == every {
                    false => Ok(()),
                    true => Err(Error::Query(format!(
                        "`{a}` is {is}, and `{b}` is {and}: `{op}` between them holds for \
                         every row or for none"
                    ))),
                };
                refused += usize::from(want.is_err());
                assert_eq!(held(&db, &sql, &[]), want, "{sql}: {n} rows of {every}");
            }
        }
    }
    // A bool's with each, a number's with a text, bytes and a list, a time's
    // with bytes and a list, a text's with a list: both ways, by each order.
    assert_eq!(refused, (6 + 2 * 3 + 2 + 1) * 2 * 4);
}

/// Each function the language calls answers a kind the check knows, or one
/// of its arguments': one added with neither (`ANSWERS`, `Asked::kinds`)
/// would be ordered beside anything, every row or none.
#[test]
fn every_function_s_answer_is_of_a_kind_the_check_knows() {
    fennec_ql::install();
    let mut db = Database::new();
    run(&mut db, "create collection w (n int)");
    let mut names = db.registry().function_names();
    names.extend(fennec_core::query::AGGREGATES.map(String::from));
    names.extend(["case", "like", "ilike", "slot", "expired"].map(String::from));
    assert!(names.len() > 20, "{names:?}");
    for name in names {
        let n = || Expr::Field("n".into());
        let call = Expr::Call(name.clone(), vec![n(), n(), n()]);
        // Beside an object, which no function answers.
        let object = Expr::Lit(Value::Object(vec![("k".into(), Value::Int(1))]));
        let asked = Statement::Select(Select {
            collection: "w".into(),
            filter: Some(Expr::Cmp(CmpOp::Lt, Box::new(call), Box::new(object))),
            ..Select::default()
        });
        let e = db.kinds_held(&asked, &[]).expect_err(&name).to_string();
        assert!(e.contains("is object: `<` between them"), "{name}: {e}");
    }
}
