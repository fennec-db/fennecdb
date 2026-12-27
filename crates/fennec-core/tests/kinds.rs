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
//! typed one is compared with its own kind alone (`Database::kinds_held`),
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
    let r = match db.query(&s, params) {
        // A list of numbers beside a field that keeps them as written, read
        // so as a server reads it again.
        Err(e) if e.to_string().contains("hand it over as written") => {
            let exact = fennec_ql::parse_exact(text).unwrap().remove(0);
            db.query(&exact, params)
        }
        r => r,
    };
    let r = r.unwrap_or_else(|e| panic!("{text}: {e}"));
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

/// Every type a field has, and what may be compared with it: a value of its
/// own kind. One of another is refused, naming both, a literal and a
/// parameter alike, on either side: `del w where n < $1` and `n != $1` handed
/// the text `"5"`, as a form sends it, took every row, and `get w where n =
/// $1` none, without a word. Below the check the engine still answers, and
/// what the refusal says of the answer holds: every row, or none, a null's
/// row aside, which is before nothing and unlike everything.
#[test]
fn a_typed_field_is_compared_with_its_kind_alone() {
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
        (Value::Sparse(8, vec![(1, 9.0)]), "", "sparse"),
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
        ("s", "sparse<8>", &[11]),
        ("p", "geo", lists),
        ("j", "json", &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11]),
    ];
    let no_time = |t: &str| {
        format!(
            "`{t}` names no time: `at` is compared with an ISO time, `2026-12-25T07:00:00Z`, or \
             epoch milliseconds"
        )
    };
    let between = |field: &str, ty: &str, given: &str, kind: &str, op: &str| {
        format!(
            "`{field}` is {ty}, and {given} is {kind}: `{op}` between them holds for every row \
             or for none"
        )
    };
    for (field, ty, takes) in types {
        for (i, (v, written, kind)) in values.iter().enumerate() {
            let param = [v.clone()];
            for (op, _) in OPS {
                let mut texts = vec![
                    (format!("{field} {op} $1"), "$1"),
                    (format!("$1 {op} {field}"), "$1"),
                ];
                if !written.is_empty() {
                    texts.push((format!("{field} {op} {written}"), written));
                }
                for (cond, given) in texts {
                    let sql = format!("get w where {cond}");
                    let answer = held(&db, &sql, &param);
                    if takes.contains(&i) {
                        assert_eq!(answer, Ok(()), "{sql} {v:?}");
                        continue;
                    }
                    let given = match given {
                        "[1, 2]" => "[1,2]",
                        given => given,
                    };
                    let why = match (ty, v) {
                        ("timestamp", Value::Text(t)) => no_time(t),
                        _ => between(field, ty, given, kind, op),
                    };
                    assert_eq!(answer, Err(Error::Query(why)), "{sql} {v:?}");
                    let n = ids(&db, &sql, &param).len();
                    let alike = match op {
                        "=" => n == 0,
                        "!=" => n == 3,
                        _ => n == 0 || n == 2,
                    };
                    assert!(alike, "{sql} {v:?}: {n} rows");
                }
            }
            // An `in` is an equality with each value it lists, a list handed
            // over whole or written: one of another kind is a row not found,
            // or not kept out.
            let listed = [Value::List(vec![v.clone()])];
            for not in ["", "not "] {
                let mut texts = vec![
                    (format!("{not}{field} in $1"), &listed),
                    (format!("{not}{field} in [$1]"), &param),
                ];
                if !written.is_empty() {
                    texts.push((format!("{not}{field} in [{written}]"), &param));
                }
                for (cond, params) in texts {
                    let sql = format!("get w where {cond}");
                    let answer = held(&db, &sql, params);
                    if takes.contains(&i) {
                        assert_eq!(answer, Ok(()), "{sql} {v:?}");
                        continue;
                    }
                    let said = fennec_core::json::to_string(v);
                    let given = match (cond.ends_with("in $1"), v) {
                        (true, Value::Text(t)) => format!("'{t}' in $1"),
                        (true, _) => format!("{said} in $1"),
                        _ if cond.ends_with("[$1]") => "$1".to_string(),
                        _ => written.replace(", ", ","),
                    };
                    let why = match (ty, v) {
                        ("timestamp", Value::Text(t)) => no_time(t),
                        _ => between(field, ty, &given, kind, "="),
                    };
                    assert_eq!(answer, Err(Error::Query(why)), "{sql} {v:?}");
                    // A list in a list is read as written where it runs.
                    if matches!(v, Value::Vector(_)) {
                        continue;
                    }
                    let n = ids(&db, &sql, params).len();
                    assert_eq!(n, [0, 3][usize::from(!not.is_empty())], "{sql} {v:?}");
                }
            }
        }
        // A null is compared with any, and refuses nothing.
        for cond in ["< $1", "= $1", "!= $1", "in [$1]", "in $2", "in [null, $1]"] {
            let sql = format!("get w where {field} {cond}");
            let nulls = [Value::Null, Value::List(vec![Value::Null])];
            assert_eq!(held(&db, &sql, &nulls), Ok(()), "{sql}");
        }
    }
}

/// A list is equal to one of its length whose every item may be equal to its
/// own: of another length than a vector's or a point's, or holding a value of
/// a kind its items never are, it is no row's. By order it goes as far as its
/// first item, but a vector, which is compared with numbers alone: any other
/// list, an empty one too, is after every vector. An order between two lists is
/// said to go by kind and no more, for a row's empty list is before any.
#[test]
fn a_list_is_compared_with_one_of_its_own_items() {
    fennec_ql::install();
    let mut db = Database::new();
    let rows = "create collection w (v vector<2>, w vector<3>, xs [int], ts [text], ats [timestamp], \
                p geo);
                put w {v: [1, 2], w: [1, 2, 3], xs: [1, 2], ts: ['a'], ats: ['2026-01-01'], p: [1, 2]};
                put w {v: [3, 4], w: [3, 4, 5], xs: [], ts: [], ats: [], p: [3, 4]}";
    for s in fennec_ql::parse_exact(rows).unwrap() {
        db.execute(&s).unwrap();
    }
    let tail = "between them holds for every row or for none";
    let kinds = "between them goes by their kinds, not by what they hold";
    let time = "names no time: `ats` is compared with an ISO time, `2026-12-25T07:00:00Z`, or \
                epoch milliseconds";
    for (cond, why) in [
        (
            "v = [1]",
            format!("`v` is vector<2>, and [1] is vector: `=` {tail}"),
        ),
        (
            "v != []",
            format!("`v` is vector<2>, and [] is list: `!=` {tail}"),
        ),
        (
            "v = ['a', 1]",
            format!("`v` is vector<2>, and 'a' in [\"a\",1] is text: `=` {tail}"),
        ),
        (
            "v = w",
            format!("`v` is vector<2>, and `w` is vector<3>: `=` {tail}"),
        ),
        (
            "p = [1, 2, 3]",
            format!("`p` is geo, and [1,2,3] is vector: `=` {tail}"),
        ),
        (
            "p = v",
            format!("`p` is geo, and `v` is vector<2>: `=` {tail}"),
        ),
        (
            "xs != v",
            format!("`xs` is [int], and `v` is vector<2>: `!=` {tail}"),
        ),
        (
            "p = w",
            format!("`p` is geo, and `w` is vector<3>: `=` {tail}"),
        ),
        (
            "xs = ['5']",
            format!("`xs` is [int], and '5' in [\"5\"] is text: `=` {tail}"),
        ),
        (
            "xs != [5, '5']",
            format!("`xs` is [int], and '5' in [5,\"5\"] is text: `!=` {tail}"),
        ),
        (
            "ts = [1, 2]",
            format!("`ts` is [text], and [1,2] is vector: `=` {tail}"),
        ),
        ("ats = ['soon']", format!("`soon` {time}")),
        (
            "xs < ['5']",
            format!("`xs` is [int], and '5' in [\"5\"] is text: `<` {kinds}"),
        ),
        (
            "ts < [5]",
            format!("`ts` is [text], and [5] is vector: `<` {kinds}"),
        ),
        (
            "v < []",
            format!("`v` is vector<2>, and [] is list: `<` {kinds}"),
        ),
        (
            "v >= [1, 'a']",
            format!("`v` is vector<2>, and [1,\"a\"] is list: `>=` {kinds}"),
        ),
        (
            "v < [null]",
            format!("`v` is vector<2>, and [null] is list: `<` {kinds}"),
        ),
        (
            "not v in [[1, 2], [1]]",
            format!("`v` is vector<2>, and [1] is vector: `=` {tail}"),
        ),
    ] {
        let sql = format!("get w where {cond}");
        assert_eq!(held(&db, &sql, &[]), Err(Error::Query(why)), "{sql}");
        // An order between a list and one of other items is a row's by its
        // being empty: `[]` before `[5]`, and `['a']` after it.
        let n = ids(&db, &sql, &[]).len();
        let some = cond.contains(" in ") || cond == "ts < [5]";
        assert!(n == 0 || n == 2 || some, "{sql}: {n} rows");
    }
    for cond in [
        "v = [1, 2] and p = [1, 2] and xs = [1, 2] and ts = ['a'] and ats = ['2026-01-01']",
        "v = v and p = p and ats = xs and xs = [] and ts = [] and ats = [0]",
        // Two lists of kinds apart are equal where both are empty.
        "xs = ts and ts != ats",
        "xs < [5, '5'] and xs < [] and v < [1] and v < w",
        "v in [[1, 2], [1]] and xs in [[], [1]] and ts in [['a'], []]",
    ] {
        let sql = format!("get w where {cond}");
        assert_eq!(held(&db, &sql, &[]), Ok(()), "{sql}");
    }
}

/// Refused wherever it stands but beside another in an `or`: a value of
/// another kind finds nothing there, and the other side goes on. So `n = $1
/// or t = $1`, one word looked for in two columns, is an answer whichever it
/// is handed; under a `not` it is not, where a value of another kind is each
/// row's, nor in an `or` whose every side finds nothing. Each is refused, or
/// answered, over no row as over two.
#[test]
fn a_value_of_another_kind_is_let_by_beside_another_in_an_or() {
    fennec_ql::install();
    let mut empty = Database::new();
    let made = "create collection w (n int, t text, b bool, at timestamp @sorted, xs [int], \
                ts [text], y bytes, v vector<2>, s sparse<8>, p geo, j json);
                create collection c (w int @hash, n text)";
    run(&mut empty, made);
    let mut db = Database::new();
    run(&mut db, made);
    let rows = "put w [{n: 5, t: '5', b: true, at: '2026-01-01', xs: [5], ts: ['5'], y: '5', \
                v: [5, 5], s: '{1:5}/8', p: [5, 5], j: {n: 5, t: '5'}}, \
                {n: 6, t: '6', b: false, at: '2025-01-01', xs: [6], ts: ['6'], y: '6', \
                v: [6, 6], s: '{1:6}/8', p: [6, 6], j: {n: 6, t: '6'}}]";
    for s in fennec_ql::parse_exact(rows).unwrap() {
        db.execute(&s).unwrap();
    }
    let int = "`n` is int, and '5' is text: `=` between them holds for every row or for none";
    let not = int.replace("`=`", "`!=`");
    let bool = "`b` is bool, and 1 is int: `=` between them holds for every row or for none";
    let time = "`soon` names no time: `at` is compared with an ISO time, `2026-12-25T07:00:00Z`, \
                or epoch milliseconds";
    // What each finds below the check: every row, or none.
    for (cond, why, every) in [
        ("n = '5'", int, false),
        ("'5' = n", int, false),
        ("n = '5' and t = '5'", int, false),
        ("t = '5' and n = '5'", int, false),
        ("n != '5'", &not, true),
        ("n <> '5'", &not, true),
        ("n is distinct from '5'", &not, true),
        ("not n = '5'", int, true),
        ("not (n = '5' and t = 'x')", int, true),
        ("b = 1", bool, false),
        ("b != 1", &bool.replace("`=`", "`!=`"), true),
        ("n is true", "`n` is int, and true is bool: `=` between them holds for every row or for none", false),
        ("n is not true", "`n` is int, and true is bool: `=` between them holds for every row or for none", true),
        ("at = 'soon'", time, false),
        ("at != 'soon'", time, true),
        ("id = '5'", &int.replace("`n`", "`id`"), false),
        ("ts = '5'", "`ts` is [text], and '5' is text: `=` between them holds for every row or for none", false),
        ("s = '{1:5}/8'", "`s` is sparse<8>, and '{1:5}/8' is text: `=` between them holds for every row or for none", false),
        ("n = t", &int.replace("'5'", "`t`"), false),
        ("n in ['5']", int, false),
        ("n in ('5')", int, false),
        ("n in ['5', '6']", int, false),
        ("not n in ['5']", int, true),
        ("n not in ('5', '6')", int, true),
        ("t in (get w select t where n = '5')", int, false),
        ("not t in (get w select t where n = '5')", int, true),
        // No side of it finds a row.
        ("n = '5' or n = '6'", int, false),
        ("n = '5' or b = 1", int, false),
        ("n = '5' or (b = 1 and t = '5')", int, false),
        ("(n = '5' or b = 1) and t = '5'", int, false),
        ("t = '5' and (n = '5' or n in ['6'])", int, false),
        ("n = '5' or n = '6' or n = '7' or b = 1", int, false),
        // Every row whatever stands beside it.
        ("n != '5' or t = '9'", &not, true),
        ("t = '9' or n != '5'", &not, true),
        ("not n = '5' or t = '9'", int, true),
        ("t = '9' or not n in ['5']", int, true),
        // An `or` no answer goes on by: under a `not`, or compared itself.
        ("not (n = '5' or t = '9')", int, true),
        ("not (t = '9' or (n = '5' and t = '5'))", int, true),
        ("(n = '5') = false", int, true),
        ("(n = '5' or t = '9') is not true", int, true),
        ("(n = '5' or t = '9') = false", int, true),
        ("(n = '5') is null", int, false),
        ("case when n = '5' then false else true end", int, true),
        ("case when t = '9' then false else n = '5' end", int, false),
        ("t = '9' or case when n = '5' then false else true end", int, true),
        ("not case when n = '5' or t = '9' then true else false end", int, true),
        ("coalesce(n = '5', false)", int, false),
        ("greatest(n = '5', false)", int, false),
    ] {
        let sql = format!("get w where {cond}");
        for db in [&empty, &db] {
            let why = Err(Error::Query(why.into()));
            assert_eq!(held(db, &sql, &[]), why, "{sql}");
        }
        let n = ids(&db, &sql, &[]).len();
        assert_eq!(n, if every { 2 } else { 0 }, "{sql}");
    }
    // SQL's `= any($1)` is an `in $1`.
    for (cond, n) in [("n = any($1)", 0), ("n <> all($1)", 2)] {
        let (sql, five) = (format!("get w where {cond}"), ["5".into()]);
        let list = [Value::List(five.map(Value::Text).to_vec())];
        let why = int.replace("'5'", "'5' in $1");
        assert_eq!(held(&db, &sql, &list), Err(Error::Query(why)), "{sql}");
        assert_eq!(ids(&db, &sql, &list).len(), n, "{sql}");
    }
    // One value looked for in two columns, whichever kind it is of.
    let two = "get w where n = $1 or t = $1";
    for (v, want) in [
        (Value::Int(5), &[1][..]),
        (Value::Text("5".into()), &[1]),
        (Value::Text("x".into()), &[]),
        (Value::Null, &[]),
    ] {
        assert_eq!(held(&db, two, std::slice::from_ref(&v)), Ok(()), "{v:?}");
        assert_eq!(ids(&db, two, std::slice::from_ref(&v)), want, "{v:?}");
    }
    let why = "`n` is int, and $1 is bool: `=` between them holds for every row or for none";
    let neither = held(&db, two, &[Value::Bool(true)]);
    assert_eq!(neither, Err(Error::Query(why.into())));
    for (cond, want) in [
        ("n = '5' or t = '5'", &[1][..]),
        ("t = '5' or n = '5'", &[1]),
        ("t = '6' and (n = '5' or t = '6')", &[2]),
        ("(n = '5' and t = '5') or t = '6'", &[2]),
        ("n = '5' or (n = '6' or t = '6')", &[2]),
        ("(n = '5' or n = '6') or t = '6'", &[2]),
        ("n = '5' or b = 1 or t = '6'", &[2]),
        ("n = '5' or n is null or t = '6'", &[2]),
        ("n = '5' or not t = '5'", &[2]),
        ("n = '5' or j.n = '5'", &[]),
        ("n = '5' or coalesce(t, '') = '5'", &[1]),
        ("n = '5' or id in (get w select id where t = '5')", &[1]),
        ("t in (get w select t where n = '5' or t = '5')", &[1]),
        ("not t in (get w select t where n = '5' or t = '5')", &[2]),
        ("n in ['5'] or t in ['5']", &[1]),
        ("n in ['5', 6] or t = 'x'", &[2]),
        ("n in [] or b = 1", &[]),
        ("at = 'soon' or t = '5'", &[1]),
        (
            "case when n = '5' or t = '5' then true else false end",
            &[1],
        ),
        ("(n = '5' or t = '5') and not (n = 6 or t = 'x')", &[1]),
    ] {
        let sql = format!("get w where {cond}");
        assert_eq!(held(&empty, &sql, &[]), Ok(()), "{sql}");
        assert_eq!(held(&db, &sql, &[]), Ok(()), "{sql}");
        assert_eq!(ids(&db, &sql, &[]), want, "{sql}");
    }
    // Its order says every row or none beside another side too.
    let e = held(&db, "get w where n < '5' or t = '5'", &[]).unwrap_err();
    assert_eq!(e, Error::Query(int.replace("`=`", "`<`")));
}

/// A mixed list is the `or` of its values: one that may be met is a row found,
/// whatever stands beside it, and a list no value of which may be is refused by
/// its first. Under a `not`, `not in` or a comparison of it, each is asked: one
/// of another kind keeps no row out. `has` over a list handed over is read so.
#[test]
fn a_mixed_list_is_the_or_it_stands_for() {
    fennec_ql::install();
    let mut db = Database::new();
    run(
        &mut db,
        "create collection w (n int, at timestamp, j json);
         put w [{n: 5, at: '2026-01-01', j: 5}, {n: 6, at: '2025-01-01', j: 'x'}]",
    );
    let text = |t: &str| Value::Text(t.into());
    let list = |v: &[Value]| Value::List(v.to_vec());
    let mixed = [list(&[Value::Int(5), text("5")])];
    let none = [list(&[text("5"), Value::Bool(true)])];
    let int = "`n` is int, and '5' is text: `=` between them holds for every row or for none";
    let listed = int.replace("'5'", "'5' in $1");
    let time = "`soon` names no time: `at` is compared with an ISO time, `2026-12-25T07:00:00Z`, \
                or epoch milliseconds";
    for (cond, params, want) in [
        ("n in [5, '5']", &mixed, &[1][..]),
        ("n in ('5', 5)", &mixed, &[1]),
        ("id in [2, '2'] and n > 0", &mixed, &[2]),
        ("n in $1", &mixed, &[1]),
        ("n = any($1)", &mixed, &[1]),
        ("[5, '5'] has n", &mixed, &[1]),
        ("$1 has n", &mixed, &[1]),
        ("n in [null, '5']", &mixed, &[]),
        ("n in []", &mixed, &[]),
        ("[] has n", &mixed, &[]),
        ("at in ['soon', '2026-01-01']", &mixed, &[1]),
        ("j in [5, '5'] and not j in ['5', true]", &mixed, &[1]),
        (
            "case when n in [5, '5'] then true else false end",
            &mixed,
            &[1],
        ),
        ("n in [5, '5'] or n = 'x'", &mixed, &[1]),
    ] {
        let sql = format!("get w where {cond}");
        assert_eq!(held(&db, &sql, params), Ok(()), "{sql}");
        assert_eq!(ids(&db, &sql, params), want, "{sql}");
    }
    for (cond, params, why) in [
        ("n not in (5, '5')", &mixed, int),
        ("not n in [5, '5']", &mixed, int),
        ("not n in $1", &mixed, &listed),
        ("n <> all($1)", &mixed, &listed),
        ("not $1 has n", &mixed, &listed.replace("`=`", "`has`")),
        ("(n in [5, '5']) = true", &mixed, int),
        ("(n in [5, '5']) is null", &mixed, int),
        ("not (n in [5, '5'] or n = 6)", &mixed, int),
        // None of them may be met.
        ("n in ['5', true]", &mixed, int),
        ("n in $1", &none, &listed),
        ("$1 has n", &none, &listed.replace("`=`", "`has`")),
        ("n in ['5', '6'] or n in ['7']", &mixed, int),
        ("at in ['soon', 'later']", &mixed, time),
    ] {
        let sql = format!("get w where {cond}");
        let why = Err(Error::Query(why.into()));
        assert_eq!(held(&db, &sql, params), why, "{sql}");
    }
}

/// What a json field holds may be any value, however deep it nests: no
/// comparison with one is refused for what stands beside it, by any operator, a
/// row's own value handed back least of all. Its items' items were asked as
/// numbers, and `j = [['x', 1], [true]]` was refused beside the row holding it.
#[test]
fn json_is_compared_with_any_value_however_deep() {
    fennec_ql::install();
    let mut db = Database::new();
    run(&mut db, "create collection c (j json, n int)");
    let text = |t: &str| Value::Text(t.into());
    let list = |v: &[Value]| Value::List(v.to_vec());
    let object = |v: Value| Value::Object(vec![("a".into(), v)]);
    let point = list(&[Value::Int(0), Value::Float(0.5)]);
    let values = [
        text("x"),
        Value::Int(1),
        Value::Bool(true),
        list(&[text("x")]),
        list(&[Value::Bool(true), Value::Null]),
        list(&[point.clone(), point.clone()]),
        list(&[list(&[point.clone(), point.clone()])]),
        list(&[
            list(&[text("x"), Value::Int(1)]),
            list(&[Value::Bool(true)]),
        ]),
        list(&[
            list(&[list(&[list(&[text("x")]), Value::Int(1)])]),
            object(text("x")),
        ]),
        list(&[object(list(&[list(&[text("x")])])), list(&[])]),
        object(list(&[list(&[text("x")]), Value::Int(5)])),
        Value::Timestamp(MS),
        Value::Bytes(vec![1]),
        Value::Sparse(8, vec![(1, 9.0)]),
        list(&[
            Value::Vector(vec![1.0]),
            Value::Timestamp(MS),
            Value::Bytes(vec![1]),
        ]),
    ];
    let mut rows = 0;
    for v in &values[..11] {
        with(&mut db, "put c {j: $1}", std::slice::from_ref(v)).unwrap();
        rows += 1;
        let handed = [v.clone(), list(std::slice::from_ref(v))];
        let own = |of: &str| ids(&db, &format!("get c where {of}"), &handed);
        // A row's own value finds it.
        for of in ["j = $1", "j in [$1]", "j in $2", "$2 has j"] {
            assert_eq!(own(of), [rows], "{of} {v:?}");
        }
    }
    for side in [
        "j",
        "j.a",
        "coalesce(j, 1)",
        "case when n is null then j else 5 end",
    ] {
        for v in &values {
            let handed = [v.clone(), list(std::slice::from_ref(v))];
            for cond in [
                "{} = $1",
                "$1 = {}",
                "{} != $1",
                "{} < $1",
                "$1 <= {}",
                "{} > $1",
                "{} >= $1",
                "{} in [$1]",
                "not {} in [$1, 5]",
                "{} in $2",
                "not {} in $2",
                "{} has $1",
                "not {} has $1",
                "$2 has {}",
                "not $2 has {}",
            ] {
                let sql = format!("get c where {}", cond.replace("{}", side));
                assert_eq!(held(&db, &sql, &handed), Ok(()), "{sql} {v:?}");
            }
        }
    }
    // What is beside it is refused for itself: `5` looks into nothing.
    let no = "5 is int, not a list: `has` finds nothing";
    assert_eq!(
        held(&db, "get c where 5 has j", &[]),
        Err(Error::Query(no.into()))
    );
    // Beside what a definition declares too, a list of any items among it.
    for side in ["j", "j.a", "coalesce(j, 1)"] {
        for ty in [
            "int",
            "text",
            "bool",
            "timestamp",
            "bytes",
            "geo",
            "json",
            "vector<2>",
            "sparse<3>",
            "[int]",
            "[float]",
            "[text]",
            "[bool]",
            "[timestamp]",
            "[bytes]",
        ] {
            for cond in [
                "{} = $v",
                "{} != $v",
                "$v < {}",
                "{} >= $v",
                "{} has $v",
                "not {} in [$v]",
            ] {
                let cond = cond.replace("{}", side);
                let def = format!("create statement s($v {ty}) as get c select id where {cond}");
                run(&mut db, &def);
                run(&mut db, "drop statement s");
            }
        }
    }
}

/// A side of an `or` or an `and`, or a `case`'s condition, made of the
/// statement's own values alone is worked out first, and what it leaves is asked
/// where the whole stands: `$1 = '' or at >= $1`, a filter a caller leaves out,
/// was refused where it was, for `''` names no time.
#[test]
fn a_filter_left_out_is_asked_nothing() {
    fennec_ql::install();
    let made = "create collection w (n int, t text, at timestamp, j json);
                create collection c (n text)";
    let mut empty = Database::new();
    run(&mut empty, made);
    let mut db = Database::new();
    run(&mut db, made);
    run(
        &mut db,
        "put w [{n: 5, t: '5', at: '2026-01-01', j: 5}, {n: 6, t: 'x', at: '2025-01-01', j: 'x'}]",
    );
    let text = |t: &str| Value::Text(t.into());
    let (all, none): (&[u64], &[u64]) = (&[1, 2], &[]);
    // Each handed what leaves its filter out, and then what does not.
    for (cond, out, of, given, found) in [
        (
            "$1 = '' or at >= $1",
            text(""),
            all,
            text("2025-06-01"),
            &[1][..],
        ),
        (
            "$1 = '' or at = $1",
            text(""),
            all,
            text("2025-01-01"),
            &[2],
        ),
        (
            "$1 = '' or at != $1",
            text(""),
            all,
            text("2025-01-01"),
            &[1],
        ),
        ("$1 = '' or n != $1", text(""), all, Value::Int(5), &[2]),
        ("$1 = '' or n > $1", text(""), all, Value::Int(5), &[2]),
        ("$1 = '' or not n = $1", text(""), all, Value::Int(5), &[2]),
        ("$1 = '' or n = $1", text(""), all, Value::Int(5), &[1]),
        (
            "$1 = 'all' or n in [$1, 7]",
            text("all"),
            all,
            Value::Int(6),
            &[2],
        ),
        (
            "$1 is null or n >= $1",
            Value::Null,
            all,
            Value::Int(6),
            &[2],
        ),
        (
            "coalesce($1, '') = '' or at > $1",
            Value::Null,
            all,
            text("2025-06-01"),
            &[1],
        ),
        (
            "len($1) = 0 or at > $1",
            text(""),
            all,
            text("2025-06-01"),
            &[1],
        ),
        // The value's side last, and both halves of a range.
        (
            "at >= $1 or $1 = ''",
            text(""),
            all,
            text("2025-06-01"),
            &[1],
        ),
        (
            "($1 = '' or at >= $1) and ($1 = '' or at < $1)",
            text(""),
            all,
            text("2025-06-01"),
            none,
        ),
        (
            "($1 = '' or $1 = 'all') or n != $1",
            text("all"),
            all,
            Value::Int(5),
            &[2],
        ),
        (
            "$1 = '' or ($1 = 'all' or n != $1)",
            text("all"),
            all,
            Value::Int(5),
            &[2],
        ),
        // By an `and`, a `not` and a `case`.
        (
            "not ($1 != '' and at < $1)",
            text(""),
            all,
            text("2025-06-01"),
            &[1],
        ),
        (
            "$1 != '' and at >= $1",
            text(""),
            none,
            text("2025-06-01"),
            &[1],
        ),
        (
            "at >= $1 and $1 != ''",
            text(""),
            none,
            text("2025-06-01"),
            &[1],
        ),
        (
            "not ($1 = '' or at < $1)",
            text(""),
            none,
            text("2025-06-01"),
            &[1],
        ),
        (
            "case when $1 = '' then true else at >= $1 end",
            text(""),
            all,
            text("2025-06-01"),
            &[1],
        ),
        (
            "case when $1 != '' then n != $1 else true end",
            text(""),
            all,
            Value::Int(5),
            &[2],
        ),
        (
            "case when n = 5 then true when $1 = '' then true else at > $1 end",
            text(""),
            all,
            text("2025-06-01"),
            &[1],
        ),
        // One beside another that a type decides: what is left goes on by it.
        (
            "$1 = '' or n = $1 or t = $1",
            text(""),
            all,
            text("5"),
            &[1],
        ),
        (
            "n = $1 or $1 = '' or t = $1",
            text(""),
            all,
            text("x"),
            &[2],
        ),
        ("$1 = '' or j != $1", text(""), all, text("x"), &[1]),
        (
            "$1 = '' or id in (get w select id where n > $1)",
            text(""),
            all,
            Value::Int(5),
            &[2],
        ),
    ] {
        let sql = format!("get w where {cond}");
        for (v, want) in [(out, of), (given, found)] {
            let v = [v];
            for db in [&empty, &db] {
                assert_eq!(held(db, &sql, &v), Ok(()), "{sql} {v:?}");
            }
            assert_eq!(ids(&db, &sql, &v), want, "{sql} {v:?}");
        }
    }
    // What is left stands where the `or` did: by itself it is refused as it is.
    let int = "`n` is int, and $1 is text: `=` between them holds for every row or for none";
    let time = "`x` names no time: `at` is compared with an ISO time, `2026-12-25T07:00:00Z`, or \
                epoch milliseconds";
    let like = "`n` is int, not a text: `like` finds nothing";
    for (cond, v, why) in [
        ("$1 = '' or at >= $1", "x", time),
        ("$1 = '' or n = $1", "x", int),
        ("n = $1 or $1 = ''", "x", int),
        ("$1 = '' or n != $1", "x", &int.replace("`=`", "`!=`")),
        ("($1 = '' or n = $1) and t = 'x'", "x", int),
        ("t = 'x' and ($1 = '' or n = $1)", "x", int),
        ("not ($1 != '' and at < $1)", "x", time),
        ("$1 != '' and at >= $1", "x", time),
        ("case when $1 = '' then true else at >= $1 end", "x", time),
        ("case when $1 = 'x' then n = $1 else true end", "x", int),
        ("1 = 0 or n = $1", "x", int),
        ("false or n = $1", "x", int),
        // What is an error where it is written first is one whatever follows it.
        ("n like $1 or $1 = 'x'", "x", like),
        ("$1 = 'y' or n like $1", "x", like),
        // An own side that cannot be worked out leaves the other as it stood.
        ("$1 + 1 = 2 or n != $1", "x", &int.replace("`=`", "`!=`")),
    ] {
        let sql = format!("get w where {cond}");
        for db in [&empty, &db] {
            let why = Err(Error::Query(why.into()));
            assert_eq!(held(db, &sql, &[text(v)]), why, "{sql} {v}");
        }
    }
    // Beside another alternative it goes on, and by itself it does not: both by
    // one text and one value's kind, so neither is kept for the other.
    use fennec_core::engine::Compares;
    let s = fennec_ql::parse_one("get w where ($1 = 1 and n = 5) or t = $1").unwrap();
    let kept = Compares::kept(std::slice::from_ref(&s));
    let why = "`t` is text, and $1 is int: `=` between them holds for every row or for none";
    for _ in 0..2 {
        assert_eq!(db.kinds_settled(kept, &s, &[Value::Int(1)]), Ok(()));
        let e = db.kinds_settled(kept, &s, &[Value::Int(2)]);
        assert_eq!(e, Err(Error::Query(why.into())));
    }
    // One of literals alone, as a tool writes it.
    let own = "get w where 1 = 1 and (true or n = '5') and not (1 = 2 and n != '5')";
    assert_eq!(held(&db, own, &[]), Ok(()));
    assert_eq!(ids(&db, own, &[]), all);
}

/// A condition drawn at random: its text, and what it comes to where it is made
/// of its statement's own values alone.
enum Drawn {
    Row(&'static str),
    Own(&'static str, bool),
    And(Box<Drawn>, Box<Drawn>),
    Or(Box<Drawn>, Box<Drawn>),
    Not(Box<Drawn>),
    Case(Box<Drawn>, Box<Drawn>, Box<Drawn>),
}

impl Drawn {
    fn of(r: &mut Rng, own: &[(&'static str, bool)], row: &[&'static str], deep: u64) -> Drawn {
        let next = |r: &mut Rng| Box::new(Drawn::of(r, own, row, deep - 1));
        match if deep == 0 { 0 } else { r.below(8) } {
            0 | 1 if r.below(3) == 0 => {
                let (text, is) = own[r.below(own.len() as u64) as usize];
                Drawn::Own(text, is)
            }
            0 | 1 => Drawn::Row(row[r.below(row.len() as u64) as usize]),
            2 | 3 => Drawn::And(next(r), next(r)),
            4 | 5 => Drawn::Or(next(r), next(r)),
            6 => Drawn::Not(next(r)),
            _ => Drawn::Case(next(r), next(r), next(r)),
        }
    }

    fn text(&self) -> String {
        match self {
            Drawn::Row(t) | Drawn::Own(t, _) => format!("({t})"),
            Drawn::And(a, b) => format!("({} and {})", a.text(), b.text()),
            Drawn::Or(a, b) => format!("({} or {})", a.text(), b.text()),
            Drawn::Not(a) => format!("(not {})", a.text()),
            Drawn::Case(c, a, b) => {
                let (c, a, b) = (c.text(), a.text(), b.text());
                format!("(case when {c} then {a} else {b} end)")
            }
        }
    }

    /// What it comes to, where all of it is made of the statement's own values.
    fn is(&self) -> Option<bool> {
        Some(match self {
            Drawn::Row(_) => return None,
            Drawn::Own(_, is) => *is,
            Drawn::And(a, b) => a.is()? & b.is()?,
            Drawn::Or(a, b) => a.is()? | b.is()?,
            Drawn::Not(a) => !a.is()?,
            Drawn::Case(c, a, b) => match (c.is()?, a.is()?, b.is()?) {
                (true, a, _) => a,
                (_, _, b) => b,
            },
        })
    }

    /// Its text with each side made of the statement's own values taken out as
    /// it decides or does not, by hand: what is then left to ask, or what the
    /// whole comes to. A `case`'s value stays in one, where it stands by itself.
    fn left(&self) -> std::result::Result<String, bool> {
        if let Some(is) = self.is() {
            return Err(is);
        }
        let alone = |t: String| format!("(case when n is null then {t} end)");
        match self {
            Drawn::Row(t) => Ok(format!("({t})")),
            Drawn::Own(_, is) => Err(*is),
            Drawn::And(a, b) => match (a.left(), b.left()) {
                (Err(false), _) | (_, Err(false)) => Err(false),
                (Err(true), left) | (left, Err(true)) => left,
                (Ok(a), Ok(b)) => Ok(format!("({a} and {b})")),
            },
            Drawn::Or(a, b) => match (a.left(), b.left()) {
                (Err(true), _) | (_, Err(true)) => Err(true),
                (Err(false), left) | (left, Err(false)) => left,
                (Ok(a), Ok(b)) => Ok(format!("({a} or {b})")),
            },
            Drawn::Not(a) => a.left().map(|a| format!("(not {a})")).map_err(|is| !is),
            Drawn::Case(c, a, b) => {
                let value = |v: &Drawn| alone(v.left().unwrap_or("true".into()));
                match c.left() {
                    Err(is) => Ok(value(if is { a } else { b })),
                    Ok(c) => {
                        let left = |v: &Drawn| v.left().unwrap_or("true".into());
                        Ok(format!(
                            "(case when {c} then {} else {} end)",
                            left(a),
                            left(b)
                        ))
                    }
                }
            }
        }
    }
}

/// Whatever is made of them, a condition is asked what is left once its sides
/// made of the statement's own values are worked out: as the same condition is
/// with those taken out by hand, over no rows as over three, and as it is kept.
#[test]
fn what_is_left_of_a_condition_is_what_is_asked() {
    use fennec_core::engine::Compares;
    fennec_ql::install();
    let made = "create collection w (n int, t text, at timestamp, xs [int], j json)";
    let mut empty = Database::new();
    run(&mut empty, made);
    let mut db = Database::new();
    run(&mut db, made);
    run(
        &mut db,
        "put w [{n: 5, t: 'a', xs: [5], j: 5}, {n: 6, t: '5', at: 0}, {}]",
    );
    let row = [
        "n = $1",
        "n != $1",
        "n < $2",
        "n = $2",
        "t = $1",
        "t != $2",
        "t = 'a'",
        "at >= $1",
        "at != 'soon'",
        "n in ['a', 5]",
        "n in ['a']",
        "n in $3",
        "xs has $1",
        "xs has 5",
        "j = $1",
        "j != 'a'",
        "n is null",
        "t > $1",
        "n + 1 = $1",
        "n like 'a'",
        "nope(n)",
        "zip = 5",
        "n != $4",
    ];
    let mut r = Rng(0x2545_f491_4f6c_dd1d);
    let (mut refused, mut asked) = (0, 0);
    let handed = |first: &str| {
        let list = Value::List(vec![Value::Text("5".into())]);
        [Value::Text(first.into()), Value::Int(5), list, Value::Null]
    };
    for first in ["", "a", "2026-01-01"] {
        let params = handed(first);
        let own = [
            ("$1 = ''", first.is_empty()),
            ("$1 != ''", !first.is_empty()),
            ("$1 = 'a'", first == "a"),
            ("$2 > 4", true),
            ("$1 is null", false),
            ("len($1) = 0", first.is_empty()),
            ("$1 in ('', 'a')", first.is_empty() || first == "a"),
            ("true", true),
            ("1 = 2", false),
            ("$4 = 5", false),
            ("$4 = true", false),
            ("coalesce($4, true)", true),
        ];
        for _ in 0..4_000 {
            let drawn = Drawn::of(&mut r, &own, &row, 4);
            let text = format!("get w select id where {}", drawn.text());
            let s = fennec_ql::parse_one(&text).unwrap_or_else(|e| panic!("{text}: {e}"));
            let verdict = db.kinds_held(&s, &params);
            assert_eq!(empty.kinds_held(&s, &params), verdict, "{text}");
            // Kept by its text and their kinds, whichever values came before.
            let kept = Compares::kept(std::slice::from_ref(&s));
            for of in [first, "", "a", "2026-01-01", first] {
                let of = handed(of);
                let held = db.kinds_held(&s, &of);
                assert_eq!(db.kinds_settled(kept, &s, &of), held, "{text} {of:?}");
            }
            // What is let by is no error at any row it comes to.
            if verdict.is_ok() {
                assert_eq!(db.query(&s, &params).err(), None, "{text}");
            }
            // What is an error where it is come to is one whatever is after it:
            // what is passed over by hand says less there.
            let left = drawn.left();
            let by_hand = match &left {
                Err(_) => Ok(()),
                Ok(left) => held(&db, &format!("get w select id where {left}"), &params),
            };
            let fails = |e: &Error| {
                let any = ["`like` finds nothing", "function `nope`", "field `zip`"];
                any.iter().any(|w| e.to_string().contains(w))
            };
            match &verdict {
                Err(e) if fails(e) && by_hand.is_ok() => continue,
                _ => assert_eq!(verdict.is_err(), by_hand.is_err(), "{text} {left:?}"),
            }
            asked += 1;
            refused += usize::from(verdict.is_err());
        }
    }
    assert!(
        refused * 5 > asked && refused * 5 < asked * 4,
        "{refused} of {asked}"
    );
}

/// A list a definition declares is refused as it is defined by the kind of its
/// items, beside a list, a vector, a point and bytes alike, where none a call
/// hands over could be met but an empty one. How long one is and what it holds is
/// asked at the call, as the statement it stands for asks it of that list.
/// `xs = $v` over an `[int]` was defined with a `[text]` and answered no row
/// whatever it was handed, and a point met a list of one number.
#[test]
fn a_declared_list_is_refused_by_the_kind_of_its_items() {
    fennec_ql::install();
    let mut db = Database::new();
    run(
        &mut db,
        "create collection l (xs [int], fs [float], ts [text], bs [bool], ats [timestamp],
           ys [bytes], y bytes, v vector<2>, p geo, n int, t text, b bool, at timestamp)",
    );
    let rows = "put l [{xs: [1, 0], fs: [1, 0.5], ts: ['a', 'b'], bs: [true, false], \
                ats: [5, 6], ys: [[97], [98]], y: [1, 0], v: [1, 0], p: [1, 0], n: 1, t: 'a', \
                b: true, at: 5}, {}]";
    db.execute(&fennec_ql::parse_exact(rows).unwrap()[0])
        .unwrap();
    let bytes = |b: &[u8]| Value::Bytes(b.into());
    let text = |t: &str| Value::Text(t.into());
    let (int, float, at) = (Value::Int, Value::Float, Value::Timestamp);
    // Lists of each type: of two items, as the fields hold, and what no field
    // holds for its length or for its values.
    let declared: [(&str, Vec<Vec<Value>>); 6] = [
        (
            "[int]",
            vec![vec![int(1), int(0)], vec![int(300)], vec![int(1); 3]],
        ),
        (
            "[float]",
            vec![vec![float(1.0), float(0.5)], vec![float(0.25)]],
        ),
        (
            "[text]",
            vec![
                vec![text("a"), text("b")],
                vec![text("2026-01-01"), text("2026-01-02")],
                vec![text("soon")],
            ],
        ),
        ("[bool]", vec![vec![Value::Bool(true), Value::Bool(false)]]),
        ("[timestamp]", vec![vec![at(5), at(6)], vec![at(MS)]]),
        ("[bytes]", vec![vec![bytes(b"a"), bytes(b"b")]]),
    ];
    let numbers = &["[int]", "[float]", "[timestamp]"][..];
    let texts = &["[text]", "[timestamp]", "[bytes]"][..];
    let times = &["[int]", "[float]", "[timestamp]", "[text]"][..];
    let whole = [
        "{} = $v",
        "{} != $v",
        "$v = {}",
        "not {} = $v",
        "{} in [$v]",
        "{} not in [$v]",
    ];
    let order = ["{} < $v", "{} >= $v", "$v < {}"];
    let one = ["{} in $v", "$v has {}", "not {} in $v"];
    let beside: Vec<&str> = whole.into_iter().chain(order).collect();
    let fields: [(&str, &str, &[&str], &[&str]); 13] = [
        ("xs", "[int]", numbers, &beside),
        ("fs", "[float]", numbers, &beside),
        ("ts", "[text]", texts, &beside),
        ("bs", "[bool]", &["[bool]"], &beside),
        ("ats", "[timestamp]", times, &beside),
        ("ys", "[bytes]", &["[bytes]", "[text]"], &beside),
        // Whole numbers, as JSON writes them.
        ("y", "bytes", &["[int]"], &beside),
        ("v", "vector<2>", &["[int]", "[float]"], &beside),
        ("p", "geo", numbers, &beside),
        ("n", "int", numbers, &one),
        ("t", "text", texts, &one),
        ("b", "bool", &["[bool]"], &one),
        ("at", "timestamp", times, &one),
    ];
    let (mut met, mut asked) = (0, 0);
    for (field, ty, may, conds) in fields {
        for (of, lists) in &declared {
            for cond in conds {
                let cond = cond.replace("{}", field);
                let sql = format!("create statement s($v {of}) as get l select id where {cond}");
                let defined = with(&mut db, &sql, &[]).map(drop);
                if !may.contains(of) {
                    let why = defined.expect_err(&sql).to_string();
                    let kinds = match cond.starts_with("$v has") {
                        true => format!("`$v` is {of}, and `{field}` is {ty}: `has` between"),
                        false => format!("`{field}` is {ty}, and $v is {of}: `"),
                    };
                    assert!(why.contains(&kinds), "{sql}: {why}");
                    // And so is each statement it stands for.
                    for list in lists {
                        let text = format!("get l select id where {}", cond.replace("$v", "$1"));
                        let list = Value::List(list.clone());
                        assert!(held(&db, &text, &[list]).is_err(), "{sql}");
                    }
                    continue;
                }
                assert_eq!(defined, Ok(()), "{sql}");
                let mut some = false;
                for list in lists {
                    let list = [Value::List(list.clone())];
                    let text = format!("get l select id where {}", cond.replace("$v", "$1"));
                    let by_itself = held(&db, &text, &list);
                    let call = with(&mut db, "call s($1)", &list);
                    assert_eq!(call.is_ok(), by_itself.is_ok(), "{sql}: {list:?}");
                    if let (Ok(r), Ok(())) = (&call, &by_itself) {
                        let rows = r.rows().unwrap().rows.len();
                        assert_eq!(rows, answer(&db, &text, &list).rows.len(), "{sql}");
                        some = true;
                    }
                    asked += usize::from(call.is_err());
                }
                assert!(some, "{sql}: no list it is handed answers");
                met += 1;
                run(&mut db, "drop statement s");
            }
        }
    }
    assert!(
        met > 200 && asked > 50,
        "{met} defined, {asked} refused at the call"
    );
    // In words that say which: the item kinds as declared, and at the call what
    // it was handed.
    for (cond, ty, why) in [
        (
            "xs = $v",
            "[text]",
            "`xs` is [int], and $v is [text]: `=` between them holds for every row or for none",
        ),
        (
            "y = $v",
            "[float]",
            "`y` is bytes, and $v is [float]: `=` between them holds for every row or for none",
        ),
        (
            "v < $v",
            "[bool]",
            "`v` is vector<2>, and $v is [bool]: `<` between them goes by their kinds, not by \
             what they hold",
        ),
    ] {
        let sql = format!("create statement s($v {ty}) as get l select id where {cond}");
        let why = format!("statement `s`, statement 1 of its body: {why}");
        assert_eq!(with(&mut db, &sql, &[]), Err(Error::Query(why)));
    }
}

/// A definition is refused only where each call of it is, whatever it is
/// handed, and one a call of which is refused is asked at the call: each drawn
/// condition, a body's and a `check`'s, stored as it is and called with values
/// of its parameters' types.
#[test]
fn a_definition_is_refused_where_each_call_of_it_is() {
    fennec_ql::install();
    let mut db = Database::new();
    run(
        &mut db,
        "create collection w (n int, t text, at timestamp, xs [int], j json);
         put w [{n: 5, t: 'a', xs: [5], j: 5}, {n: 6, t: '5', at: 0}, {}]",
    );
    let own = [
        "$a = ''",
        "$a != ''",
        "$b > 4",
        "$a is null",
        "1 = 2",
        "true",
        "$b < 100",
    ];
    let row = [
        "n = $a",
        "n != $a",
        "n < $b",
        "n != $b",
        "t = $a",
        "t != $b",
        "at >= $a",
        "at != 'soon'",
        "n in ['a', $b]",
        "n in $c",
        "t in $c",
        "xs = $c",
        "xs has $a",
        "j = $a",
        "j != $c",
        "n is null",
        "n like $a",
        "nope(n)",
        "n != $d",
        "at < $d",
        "t = $d",
    ];
    // A `check`'s, of the values it is handed and no row, some refused by type.
    let asked = [
        "$b < 'x'",
        "$a = 5",
        "$a >= now()",
        "$b != $a",
        "$d < 'x'",
        "$b in ['1', '2']",
        "$c has 5",
        "$a like 'x'",
        "$b like 'x'",
        "$a < 'b'",
    ];
    let calls = [
        ("'', 5", "''"),
        ("'', 200", "5"),
        ("'a', 5", "null"),
        ("'a', 2", "'x'"),
        ("'2026-01-01', 5", "true"),
        ("'2026-01-01', 2", "'2026-01-01'"),
        ("'', 2", "[1, 'a']"),
        ("'a', 200", "5"),
    ];
    let mut r = Rng(0x9E37_79B9_7F4A_7C15);
    for check in [false, true] {
        let own: Vec<_> = own.iter().map(|t| (*t, true)).collect();
        let row = if check { &asked[..] } else { &row[..] };
        let texts: Vec<String> = (0..1_500)
            .map(|i| {
                let cond = Drawn::of(&mut r, &own, row, 3).text();
                let of = format!("create statement s{i}($a text, $b int, $c [text], $d json)");
                match check {
                    false => format!("{of} as get w select id where {cond}"),
                    true => format!("{of} check {cond} as get w select id"),
                }
            })
            .collect();
        let depends: &[&str] = &["w"];
        let stored: Vec<_> = texts.iter().map(|t| (t.as_str(), depends)).collect();
        // As an older version stored them: asked nothing.
        let mut old = crate::calls::with_stored(&db, &stored);
        let told = old.miskinded();
        let (mut refused, mut some) = (0, 0);
        for (i, text) in texts.iter().enumerate() {
            let s = fennec_ql::parse_one(text).unwrap_or_else(|e| panic!("{text}: {e}"));
            db.begin().unwrap();
            let defined = db.execute(&s).map(drop);
            let mut answered = 0;
            for (ab, d) in calls {
                let sql = format!("call s{i}({ab}, ['5'], {d})");
                let call = fennec_ql::parse_one(&sql).unwrap();
                let was = old.execute(&call);
                answered += usize::from(was.is_ok());
                if defined.is_ok() {
                    // One stored before is asked no less than one defined now.
                    assert_eq!(db.execute(&call), was, "{text}: {sql}");
                }
            }
            db.rollback();
            if let Err(e) = &defined {
                assert_eq!(answered, 0, "{text}: {e}");
                let Error::Query(why) = e else {
                    panic!("{text}: {e}")
                };
                assert!(told.contains(why), "{text}: {why}");
                refused += 1;
            } else {
                some += usize::from(answered > 0 && answered < calls.len());
            }
        }
        assert_eq!(told.len(), refused);
        assert!(
            refused > 200 && some > 200,
            "{refused} refused, {some} some"
        );
    }
    // A function nobody knows, where a call may leave it out and where none does.
    let of = "create statement s($a text = '') check";
    let get = "as get w select id";
    run(
        &mut db,
        &format!("{of} $a = '' or nope($a) {get}; call s()"),
    );
    let e = with(&mut db, "call s('x')", &[]).unwrap_err().to_string();
    assert!(e.contains("unknown function `nope`"), "{e}");
    run(&mut db, "drop statement s");
    for check in [
        "nope($a)",
        "$a = 'x' and nope($a)",
        "not nope($a) or nope('x')",
    ] {
        let e = with(&mut db, &format!("{of} {check} {get}"), &[]);
        let why = "statement `s`, its `check`: unknown function `nope`";
        assert_eq!(e, Err(Error::Query(why.into())), "{check}");
    }
}

/// What any row refuses, whatever it holds, is refused over none, in its words:
/// a name a `where` compares that no field has, a function nobody knows, and
/// `expired()` where no row expires. A test over an empty database passed, and
/// the first row broke it.
#[test]
fn what_any_row_refuses_is_refused_over_none() {
    fennec_ql::install();
    let made = |c: &str| {
        format!(
            "create collection {c} (n int, t text, j json, w int @hash);
             create collection {c}k (w int @hash, n int, k text);
             create collection {c}t (n int, until timestamp @ttl(1h))"
        )
    };
    let mut db = Database::new();
    run(&mut db, &made("e"));
    run(&mut db, &made("f"));
    run(
        &mut db,
        "put f [{n: 1, t: 'a', w: 1}, {n: 2, t: 'b', w: 2}]; put fk [{w: 1, n: 1}, {w: 2, n: 5}];
         put ft {n: 1, until: '2000-01-01'}",
    );
    // Asked first over the rows: its words are the ones to say over none.
    let of = |db: &Database, text: &str| {
        let s = fennec_ql::parse_one(text).unwrap_or_else(|e| panic!("{text}: {e}"));
        db.query(&s, &[]).err()
    };
    let places = [
        "get {c} where {e}",
        "get {c} where t = 'a' and {e}",
        "get {c} where not {e}",
        "get {c} where {e} count",
        "explain get {c} where {e}",
        "get {c} where {e} lookup {c}k on w",
        "get {c} lookup {c}k on w where {e}",
        "get {c} where n in (get {c}k select n where {e})",
        "get {c} facet n where {e}",
        "get {c} where {e} or 'x' = 'y'",
    ];
    for e in [
        "nope = 1",
        "nope != 1",
        "1 < nope",
        "nope.x = 1",
        "n.x = 1",
        "n = nope",
        "nope + 1 > 5",
        "coalesce(nope, 1) = 1",
        "nope in [1, 2]",
        "nope in []",
        "nope has 1",
        "nope ~ 'x'",
        "nope like 'x'",
        "nope(n)",
        "nope(n) = 1",
        "contains(n, 'x')",
        "expired()",
    ] {
        for place in places {
            let text = |c: &str| place.replace("{c}", c).replace("{e}", e);
            let said = of(&db, &text("f")).unwrap_or_else(|| panic!("{}: answered", text("f")));
            for c in ["f", "e"] {
                assert_eq!(
                    held(&db, &text(c), &[]),
                    Err(said_of(&said, c)),
                    "{}",
                    text(c)
                );
            }
            assert_eq!(of(&db, &text("e")), None, "{}", text("e"));
        }
    }
    // A write's rows are picked so too.
    for text in [
        "del e where nope = 1",
        "set e {n: 1} where nope = 1",
        "set e {n: 1} where nope(n)",
    ] {
        assert!(held(&db, text, &[]).is_err(), "{text}");
    }
    // A select list's function too, and an order's and a group's.
    for text in [
        "get e select nope(n) as x",
        "get e select sum(nope(n)) as x",
        "get e order nope(n)",
        "get e group nope(n) select count(*) as k",
        "get e select n, count(*) as k group n having nope(k)",
    ] {
        let why = Error::Query("unknown function `nope`".into());
        assert_eq!(held(&db, text, &[]), Err(why), "{text}");
    }
    // Every name there is stays one, and what another refuses is left to it.
    for text in [
        "get et where expired()",
        "get et where expired() and n = 1",
        "del et where expired()",
        "get e where id = 1 and j.x.y = 1 and n = 1",
        "get e select n as m, count(*) as k group n having k > 1 and m = 1",
        "get e select count(distinct n) as d, count(*) filter (where n = 1) as k",
        "get nowhere where nope = 1 and nope(n) and expired()",
        "put e {id: 1} if absent else set {n: case when new.n = 1 then n else 2 end}",
        // Asked nothing: neither is a comparison.
        "get e where nope is null",
        "get e where nope",
    ] {
        assert_eq!(held(&db, text, &[]), Ok(()), "{text}");
    }
    // A JOIN's names are held to its tables' for themselves, over none too, in
    // words that say how to write one: as they were, an inner `get` it is read as
    // among them, and one of its own collection's asked as any is.
    for (text, why) in [
        (
            "select a.n from e a join ek b on b.w = a.w where nope = 1",
            Ok(()),
        ),
        (
            "select a.n from e a join ek b on b.w = a.w where k = 'x'",
            Ok(()),
        ),
        (
            "select a.n from e a join ek b on b.w = a.w where b.nope = 1 and a.t = 'x'",
            Ok(()),
        ),
        (
            "select a.n from e a join ek b on b.w = a.w where a.n in (select n from et where nope = 1)",
            Err(Error::NotFound("field `nope`".into())),
        ),
    ] {
        assert_eq!(held(&db, text, &[]), why, "{text}");
        let e = of(&db, text);
        let def = format!("create statement s() as {text}");
        let e = match (why, e) {
            (Ok(()), Some(Error::Query(e))) => e,
            (Err(_), None) => "`et` holds no field `nope`".into(),
            r => panic!("{text}: {r:?}"),
        };
        let why = format!("statement `s`, statement 1 of its body: {e}");
        assert_eq!(with(&mut db, &def, &[]), Err(Error::Query(why)), "{text}");
    }
    let path = "select a.n from e a join ek b on b.w = a.w where a.n.x = 1";
    let over = of(&db, &path.replace(" e ", " f ").replace(" ek ", " fk "));
    assert_eq!(Some(held(&db, path, &[]).unwrap_err()), over);
    // A function an embedder registers is one.
    let nope = |_: &[Value]| Ok(Value::Bool(true));
    (db.registry_mut())
        .register_fn("nope", std::sync::Arc::new(nope))
        .unwrap();
    assert_eq!(held(&db, "get e where nope(n)", &[]), Ok(()));
}

/// `said` of a statement over `f` or its own collections, as one over `c`'s.
fn said_of(said: &Error, c: &str) -> Error {
    match said {
        Error::NotFound(m) => Error::NotFound(m.replace("`fk`", &format!("`{c}k`"))),
        e => e.clone(),
    }
}

/// `in (get ...)` of two kinds is an `in` of such values, whatever the inner
/// `get` finds: refused where its column's type and what is looked for in it
/// share none, but beside another in an `or`. `not id in (get b select name)`
/// took every row. What is worked out, a path and a json field may be of any
/// kind, and a collection that is not there is refused for that.
#[test]
fn an_inner_get_answers_values_of_its_column_s_kind() {
    fennec_ql::install();
    let made = "create collection a (n int, t text, at timestamp, j json, xs [int]);
                create collection b (name text, aid int @hash, x float, at timestamp, y bytes, \
                                     tags [text], j json)";
    let mut empty = Database::new();
    run(&mut empty, made);
    let mut db = Database::new();
    run(&mut db, made);
    run(
        &mut db,
        "put a [{n: 1, t: '1', at: '2026-01-01', j: 1}, {n: 2, t: 'b', at: '2025-01-01', j: 'b'}];
         put b [{name: '1', aid: 1, x: 2.0, at: '2026-01-01', j: 1}, {name: 'y', aid: 9, j: 'y'}]",
    );
    let not = |a: &str, ty: &str, b: &str, and: &str| {
        format!("{a} is {ty}, and `{b}` is {and}: `=` between them holds for every row or for none")
    };
    let id = not("`id`", "int", "b.name", "text");
    // What each finds, were it run: none, or every row that is left it.
    for (text, why, found) in [
        ("get a where id in (get b select name)", &id, 0),
        ("get a where not id in (get b select name)", &id, 2),
        (
            "select id from a where id not in (select name from b)",
            &id,
            2,
        ),
        (
            "get a where id in (get b select name where x > 1 order x limit 1)",
            &id,
            0,
        ),
        (
            "get a where t = '1' and not id in (get b select name)",
            &id,
            1,
        ),
        (
            "get a where not (id in (get b select name) or t = '9')",
            &id,
            2,
        ),
        // A JOIN that names no column of the other table, and one of its key.
        (
            "select a.id from a join b on b.name = a.id",
            &not("`name`", "text", "a.id", "int"),
            0,
        ),
        (
            "select id from a where exists (select 1 from b where b.name = a.id)",
            &id,
            0,
        ),
        (
            "select id from a where not exists (select 1 from b where b.name = a.id)",
            &id,
            2,
        ),
        (
            "get a where t in (get b select id)",
            &not("`t`", "text", "b.id", "int"),
            0,
        ),
        (
            "get a where t in (get b select x)",
            &not("`t`", "text", "b.x", "float"),
            0,
        ),
        (
            "get a where n + 1 in (get b select name)",
            &not("`n + 1`", "a number", "b.name", "text"),
            0,
        ),
        (
            "get a where t in (get b select tags)",
            &not("`t`", "text", "b.tags", "[text]"),
            0,
        ),
        // Its own rows are held to their kinds as any are.
        (
            "get a where '5' in (get b select aid)",
            &"`b.aid` is int, and '5' is text: `=` between them holds for every row or for none"
                .to_string(),
            0,
        ),
    ] {
        for db in [&empty, &db] {
            assert_eq!(
                held(db, text, &[]),
                Err(Error::Query(why.clone())),
                "{text}"
            );
        }
        assert_eq!(ids(&db, text, &[]).len(), found, "{text}");
    }
    let del = "del a where not id in (get b select name)";
    assert_eq!(held(&empty, del, &[]), Err(Error::Query(id.clone())));
    for (text, want) in [
        ("get a where id in (get b select aid)", &[1][..]),
        ("get a where id in (get b select x)", &[2]),
        ("get a where t in (get b select name)", &[1]),
        (
            "get a where at in (get b select at) and at in (get b select at where name = '1')",
            &[1],
        ),
        ("get a where t in (get b select y)", &[]),
        ("get a where xs in (get b select tags)", &[]),
        // An alternative.
        ("get a where id in (get b select name) or t = '1'", &[1]),
        (
            "get a where id in (get b select name) or t in (get b select name)",
            &[1],
        ),
        // Of any kind, or of one not known.
        ("get a where not id in (get b select j)", &[2]),
        ("get a where not j in (get b select name)", &[1, 2]),
        ("get a where not id in (get b select j.k)", &[1, 2]),
        (
            "get a where not id in (get b select max(name) as m)",
            &[1, 2],
        ),
        (
            "get a where not id in (get b select name + 'x' as name)",
            &[1, 2],
        ),
        ("select a.id from a join b on b.aid = a.id", &[1]),
    ] {
        for db in [&empty, &db] {
            assert_eq!(held(db, text, &[]), Ok(()), "{text}");
        }
        assert_eq!(ids(&db, text, &[]), want, "{text}");
    }
    assert_eq!(
        held(&db, "get a where id in (get nowhere select name)", &[]),
        Ok(())
    );
}

/// `has` looks into a list for a value of its items' kind, `~`, `like` and
/// `ilike` into a text for another: over a field that holds none, or for a
/// value none is, `has` and `~` are true of no row, and refused as `=` is.
/// `like` is an error at the first row it meets, and so refused before one is
/// read: over no row it answered none.
#[test]
fn what_a_field_never_holds_is_not_looked_for_in_it() {
    fennec_ql::install();
    let mut empty = Database::new();
    let made = "create collection w (n int, t text, b bool, at timestamp, xs [int], ts [text], \
                ats [timestamp], y bytes, v vector<2>, s sparse<8>, p geo, j json)";
    run(&mut empty, made);
    let mut db = Database::new();
    run(&mut db, made);
    let row = "put w {n: 5, t: '5', b: true, at: '2026-01-01', xs: [5], ts: ['5'], \
               ats: ['2026-01-01'], y: '5', v: [5, 5], s: '{1:5}/8', p: [5, 5], \
               j: {xs: [5, '5'], t: '5', n: 5}}";
    for s in fennec_ql::parse_exact(row).unwrap() {
        db.execute(&s).unwrap();
    }
    let tail = "holds for every row or for none";
    let no = |what: &str, is: &str, wanted: &str, op: &str| {
        format!("{what} is {is}, not {wanted}: `{op}` finds nothing")
    };
    for (cond, why) in [
        ("n has 5", no("`n`", "int", "a list", "has")),
        ("t has '5'", no("`t`", "text", "a list", "has")),
        ("y has 53", no("`y`", "bytes", "a list", "has")),
        ("v has 5", no("`v`", "vector<2>", "a list", "has")),
        ("s has 5", no("`s`", "sparse<8>", "a list", "has")),
        (
            "lower(t) has '5'",
            no("`lower(...)`", "a text", "a list", "has"),
        ),
        ("5 has n", no("5", "int", "a list", "has")),
        (
            "[5, 6] has n",
            no("[5,6]", "vector", "a list", "has") + "; write `n in [5,6]`",
        ),
        (
            "xs has '5'",
            format!("`xs` is [int], and '5' is text: `has` between them {tail}"),
        ),
        (
            "ts has 5",
            format!("`ts` is [text], and 5 is int: `has` between them {tail}"),
        ),
        (
            "p has '5'",
            format!("`p` is geo, and '5' is text: `has` between them {tail}"),
        ),
        (
            "xs has t",
            format!("`xs` is [int], and `t` is text: `has` between them {tail}"),
        ),
        (
            "xs has ['5']",
            format!("`xs` is [int], and [\"5\"] is list: `has` between them {tail}"),
        ),
        (
            "['a'] has n",
            format!("`n` is int, and 'a' in [\"a\"] is text: `has` between them {tail}"),
        ),
        (
            "ats has 'soon'",
            "`soon` names no time: `ats` is compared with an ISO time, \
                            `2026-12-25T07:00:00Z`, or epoch milliseconds"
                .to_string(),
        ),
        ("n ~ '5'", no("`n`", "int", "a text", "~")),
        ("y ~ '5'", no("`y`", "bytes", "a text", "~")),
        ("at ~ '2026'", no("`at`", "timestamp", "a text", "~")),
        ("ts ~ '5'", no("`ts`", "[text]", "a text", "~")),
        ("t ~ 5", no("5", "int", "a text", "~")),
        ("t ~ n", no("`n`", "int", "a text", "~")),
        ("n * 2 ~ '5'", no("`n * 2`", "a number", "a text", "~")),
    ] {
        for (sql, n) in [
            (format!("get w where {cond}"), 0),
            (format!("get w where not {cond}"), 1),
            (
                format!("get w where t = '5' and not (b = false or {cond})"),
                1,
            ),
        ] {
            for db in [&empty, &db] {
                assert_eq!(held(db, &sql, &[]), Err(Error::Query(why.clone())), "{sql}");
            }
            assert_eq!(ids(&db, &sql, &[]).len(), n, "{sql}");
        }
        // Beside another in an `or`, nothing found.
        let sql = format!("get w where {cond} or t = '5'");
        assert_eq!(held(&db, &sql, &[]), Ok(()), "{sql}");
        assert_eq!(ids(&db, &sql, &[]), [1], "{sql}");
    }
    for cond in [
        "xs has 5 and xs has 5.0 and ts has '5' and ats has '2026-01-01' and ats has 0",
        "p has 5 and xs has n and ts has t and ats has at and ats has t",
        "j has 5 and j.xs has '5' and j.xs has n and xs has j.n and j has 'x'",
        "xs has null and ts has null and n has null and n ~ null and null ~ t",
        "n has $2 and n ~ $2 and $2 ~ t and like(n, $2) and n ilike null",
        "['5'] has t and $1 has n and $2 has n",
        "t ~ '5' and t ~ t and j ~ '5' and j.t ~ t and j.n ~ '5' and t ~ j.t",
        "coalesce(xs, ['a']) has 'a' and coalesce(j.t, 'a') ~ 'a'",
    ] {
        let sql = format!("get w where {cond}");
        let params = [Value::List(vec![Value::Int(5), Value::Null]), Value::Null];
        assert_eq!(held(&db, &sql, &params), Ok(()), "{sql}");
    }
    for (cond, what, is, op) in [
        ("n like '5'", "`n`", "int", "like"),
        ("y like '5%'", "`y`", "bytes", "like"),
        ("at like '2026%'", "`at`", "timestamp", "like"),
        ("t like 5", "5", "int", "like"),
        ("n ilike '5'", "`n`", "int", "ilike"),
        ("n * 2 like '5'", "`n * 2`", "a number", "like"),
        ("t like '5%' escape 5", "5", "int", "like"),
    ] {
        let why = no(what, is, "a text", op);
        for sql in [
            format!("get w where {cond}"),
            format!("get w where not {cond}"),
            // It finds nothing in an `or` either: the run stops at it.
            format!("get w where {cond} or t = '5'"),
        ] {
            for db in [&empty, &db] {
                assert_eq!(held(db, &sql, &[]), Err(Error::Query(why.clone())), "{sql}");
            }
            assert_eq!(ids(&empty, &sql, &[]), [0; 0], "{sql}");
            let s = fennec_ql::parse_one(&sql).unwrap();
            let said = db.query(&s, &[]).unwrap_err().to_string();
            assert!(said.contains("`like` takes text"), "{sql}: {said}");
        }
    }
    let texts = "get w where t like '5%' and j.t like '5%' and j like '5%' and t like null and \
                 t like t and lower(t) like '5%' and t like '5%' escape '!' and null like t";
    assert_eq!(held(&db, texts, &[]), Ok(()));
}

/// Each place a statement compares in is asked by the fields of the
/// collection it stands over, a function whose answers are of one kind
/// whatever it is given as a field of that kind is, and a column by what it
/// is worked out of, beside a value and beside another; a json path is left
/// to compare as it does. A statement over a collection that is not there is
/// refused for that, as it runs. Each is asked an `=` as it is a `<`.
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
        // The same places hold an `=`.
        let equal = (text.replace(" < ", " = "), why.replace("`<`", "`=`"));
        assert_eq!(held(&db, text, &[]), Err(Error::Query(why)), "{text}");
        if equal.0 != text {
            let (text, why) = equal;
            assert_eq!(held(&db, &text, &[]), Err(Error::Query(why)), "{text}");
        }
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
        for op in [" < ", " = ", " != "] {
            let text = text.replace(" < ", op);
            assert_eq!(held(&db, &text, &[]), Ok(()), "{text}");
        }
    }
    // A name that is a key's and another column's is of either's kind.
    let both = "get w select n as k, max(t) as n group k having n < true";
    let why = "`n` is a number or a text, and true is bool: `<` between them goes by their \
               kinds, not by what they hold";
    assert_eq!(held(&db, both, &[]), Err(Error::Query(why.into())));
    // A long text is named by its first characters, cut between two.
    let long = Value::Text("ü".repeat(1000));
    let e = held(&db, "get w where at < $1", &[long]).unwrap_err();
    assert_eq!(e, Error::Query(format!("`{}...` {time}", "ü".repeat(40))));
}

/// What is worked out of a row is of the kind its parts tell -- a product a
/// number, a time moved a time, two texts joined a text, a `coalesce` and a
/// `case` one of their values' -- and is compared with that kind alone, as a
/// field is: `n * 2 < $1` handed a form's `"5"` was every row. What the
/// refusal says of the answer holds below the check. One whose parts may be
/// of any kind, or are of two, and one that is an error whatever it meets,
/// are left to the run.
#[test]
fn what_is_worked_out_of_a_row_is_compared_with_its_own_kind() {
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
        "get w where t + 1 < 'x' and at * 2 < 5 and null + 1 < 'x'",
    ] {
        for op in [" < ", " = ", " != "] {
            let text = text.replace(" < ", op);
            assert_eq!(held(&db, &text, &[]), Ok(()), "{text}");
        }
    }
}

/// Two columns are refused a comparison between them where the engine answers
/// it by their kinds, every row or none, and let stand where it reads what
/// they hold, a text beside a time and a list of numbers beside bytes among
/// them: the check's table of kinds is the engine's own order.
#[test]
fn two_columns_are_compared_where_the_engine_reads_what_they_hold() {
    fennec_ql::install();
    let mut db = Database::new();
    run(
        &mut db,
        "create collection w (b bool, n int, f float, at timestamp, t text, y bytes, l [int], \
         v vector<24>)",
    );
    // A lower and a higher value a column, those of two that are read beside
    // each other apart as one column's are; a row for each choice of them.
    // The two of a column are each the others' own, or none is equal to one.
    let bytes = "[49, 57, 55, 48, 45, 48, 49, 45, 48, 49, 84, 48, 48, 58, 48, 48, 58, 48, 48, 46, \
                 48, 48, 49, 90]";
    let high = "[99, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]";
    let of = [
        ("b", "bool", ["false", "true"]),
        ("n", "int", ["1", "9"]),
        ("f", "float", ["1", "9.5"]),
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
        ("l", "[int]", [bytes, "[99]"]),
        ("v", "vector<24>", [bytes, high]),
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
    // Its lists as written, for the `[int]`.
    for s in fennec_ql::parse_exact(&format!("put w [{}]", rows.join(", "))).unwrap() {
        db.execute(&s).unwrap();
    }
    let mut refused = 0;
    for (a, is, _) in of {
        for (b, and, _) in of.iter().filter(|(b, ..)| *b != a) {
            for op in ["<", "<=", ">", ">=", "=", "!="] {
                let sql = format!("get w where {a} {op} {b} select id");
                let n = ids(&db, &sql, &[]).len();
                // An order beside two of a list's kinds is said to go by them.
                let lists = |ty: &str| ty == "[int]" || ty == "vector<24>";
                let goes = match lists(is) && lists(and) && !matches!(op, "=" | "!=") {
                    true => "goes by their kinds, not by what they hold",
                    false => "holds for every row or for none",
                };
                let want = match n == 0 || n == every {
                    false => Ok(()),
                    true => Err(Error::Query(format!(
                        "`{a}` is {is}, and `{b}` is {and}: `{op}` between them {goes}"
                    ))),
                };
                refused += usize::from(want.is_err());
                assert_eq!(held(&db, &sql, &[]), want, "{sql}: {n} rows of {every}");
            }
        }
    }
    // A bool's with each, a number's with a text, bytes, a list and a vector, a
    // time's with bytes and the two, a text's with the two, a list's with a
    // vector: both ways, by each operator.
    assert_eq!(refused, (7 + 2 * 4 + 3 + 2 + 1) * 2 * 6);
}

/// A `lookup`'s `on` is an equality of two typed fields, and refused where
/// they share no kind, over no row as over any: `lookup b on tn = id`, a text
/// and an int. (A JOIN that names no column of the other table is read as `in
/// (get ...)`, whose values a run brings.)
#[test]
fn a_lookup_s_on_is_of_two_fields_of_one_kind() {
    fennec_ql::install();
    let mut db = Database::new();
    run(
        &mut db,
        "create collection a (n int, t text, b bool, at timestamp);
         create collection b (tn text @hash, aid int @hash, x int, y text, @sorted(y, x))",
    );
    for (text, why) in [
        ("get a lookup b on tn = id", "`id` is int, `b.tn` is text"),
        ("get a lookup b on tn = n", "`n` is int, `b.tn` is text"),
        ("get a lookup b on aid = t", "`t` is text, `b.aid` is int"),
        ("get a lookup b on aid = b", "`b` is bool, `b.aid` is int"),
        (
            "get a lookup b on tn = at",
            "`at` is timestamp, `b.tn` is text",
        ),
        (
            "get a lookup b on (y, x) = (t, b)",
            "`b` is bool, `b.x` is int",
        ),
        (
            "select a.t, b.x from a join b on b.tn = a.id",
            "`id` is int, `b.tn` is text",
        ),
    ] {
        let s = fennec_ql::parse_one(text).unwrap_or_else(|e| panic!("{text}: {e}"));
        let why = format!("`lookup` key types do not match: {why}");
        assert_eq!(db.query(&s, &[]).unwrap_err(), Error::Type(why), "{text}");
    }
    for text in [
        "get a lookup b on aid = id",
        "get a lookup b on aid = at",
        "get a lookup b on tn = t",
        "get a lookup b on (y, x) = (t, n)",
    ] {
        assert_eq!(answer(&db, text, &[]).rows.len(), 0, "{text}");
    }
}

/// Each function the language calls answers a kind the check knows, or its
/// arguments': one added with no row in the check's table (`ANSWERS`) would
/// be compared with anything, every row or none.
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

/// What a text was let through with is kept by the text, the kinds it was
/// handed and the types its fields have (`Database::kinds_settled`), and is
/// what asking anew answers, whatever changes between two asks: the values,
/// the schema, a block put back, another database.
#[test]
fn a_verdict_kept_is_the_one_asked_anew() {
    use fennec_core::engine::Compares;
    let text = |t: &str| Value::Text(t.into());
    let list = |v: Vec<Value>| Value::List(v);
    let handed: Vec<Vec<Value>> = [
        Value::Null,
        Value::Bool(true),
        Value::Int(5),
        Value::Float(0.5),
        text("5"),
        text("soon"),
        text("2026-01-01"),
        Value::Bytes(vec![1]),
        Value::Vector(vec![1.0, 2.0]),
        Value::Vector(vec![1.0]),
        Value::Vector(vec![]),
        list(vec![]),
        list(vec![Value::Int(1), Value::Int(2)]),
        list(vec![Value::Int(300)]),
        list(vec![text("a"), text("b")]),
        list(vec![text("a"), Value::Int(1)]),
        list(vec![text("2026-01-01"), text("soon")]),
        list(vec![Value::Null, Value::Int(1)]),
        Value::Object(vec![("a".into(), Value::Int(1))]),
    ]
    .into_iter()
    .flat_map(|v| [vec![v.clone()], vec![v, Value::Int(5)]])
    .chain([vec![], vec![Value::Int(5); 15], vec![Value::Int(5); 16]])
    .collect();
    let read: Vec<(Compares, Statement)> = [
        "get w where n = $1",
        "del w where n != $1",
        "get w where at < $1",
        "get w where t = $1 or n = $1",
        "get w where not (t = $1 or n = $1)",
        "get w where v = $1",
        "get w where h = $1",
        "get w where xs = $1",
        "get w where n in $1",
        "get w where at in $1 or n in $1",
        "get w where not t in ($1, 'x')",
        "get w where xs has $1",
        "get w where $1 has n",
        "get w where t ~ $1 and n = $2",
        "get w where j = $1",
        "set w {n: case when n = $1 then 1 else 0 end}",
        "put w {n: $1}",
        // By what the statement's own values come to, and beside it.
        "get w where $1 = '5' or n = $1",
        "get w where at >= $1 or $1 is null",
        "get w where ($1 = 5 and n = 5) or t = $1",
        "get w where n != $1 or not $1 > 1",
        "del w where case when $1 = 5 then true else t != $1 end",
        "get w where $2 = 5 and n = $1",
        "get w where n in [5, $1]",
        "get w where not n in [5, $1]",
        // By the fields there are, a function a collection of `@ttl` has, and
        // another column's type.
        "get w where n = 5 and zip = $1",
        "get w where zip in ()",
        "del w where expired()",
        "get w where not n in (get w select t)",
    ]
    .iter()
    .map(|t| fennec_ql::parse_one(t).unwrap())
    .map(|s| (Compares::kept(std::slice::from_ref(&s)), s))
    .collect();
    let compares = |t: &str| Compares::once(&fennec_ql::parse_one(t).unwrap()).any();
    assert!(compares("get w where n is null or n = 1") && !compares("get w where n is null"));
    let asked = |db: &Database, after: &str| {
        for (text, s) in &read {
            for params in &handed {
                // As it is first met, and as it was kept.
                for _ in 0..2 {
                    let kept = db.kinds_settled(*text, s, params);
                    assert_eq!(kept, db.kinds_held(s, params), "{after}: {s:?} {params:?}");
                }
            }
        }
    };
    let schema =
        "create collection w (n int, t text, at timestamp, v vector<2>, h bytes, xs [int], j json)";
    let mut db = Database::new();
    asked(&db, "with no collection");
    run(&mut db, schema);
    asked(&db, "as made");
    for change in [
        "alter collection w rename t to s; alter collection w rename n to t",
        "alter collection w drop j; alter collection w add j text",
        "alter collection w add n text",
        "alter collection w add zip int",
        "alter collection w drop zip",
        "create index on w (at) @ttl(1h)",
        "alter collection w alter field at @sorted",
        "alter collection w alter field at @ttl(2h)",
        "drop collection w",
        "create collection w (t int, n text)",
    ] {
        db.begin().unwrap();
        run(&mut db, change);
        asked(&db, change);
        db.rollback();
        asked(&db, "put back");
        run(&mut db, change);
        asked(&db, change);
    }
    let mut other = Database::new();
    run(&mut other, schema);
    asked(&other, "of another database");
    let mut opened = Database::new();
    opened.load(&other.snapshot()).unwrap();
    asked(&opened, "as opened");
    asked(&db, "of the first again");
}
