//! What a scoped token's rule holds a comparison to its value's kind with
//! (`fennec_http::access`, `kind_held`) is read by the type its field is
//! declared where a filter is bound and planned (`engine::seen`), to the
//! rows it is true of written out.

use fennec_core::collate::TextOrder;
use fennec_core::plugin::Registry;
use fennec_core::prelude::*;
use fennec_core::query::{eval, truthy, EvalCtx, RowAccess};

fn run(db: &mut Database, text: &str) {
    for s in fennec_ql::parse(text).unwrap_or_else(|e| panic!("{text}: {e}")) {
        db.execute(&s).unwrap_or_else(|e| panic!("{text}: {e}"));
    }
}

fn with(db: &mut Database, text: &str, params: &[Value]) -> Result<Response> {
    db.execute_with(&fennec_ql::parse_one(text).unwrap(), params)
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
    let times = [1_767_225_600_000, 1_609_459_200_000, 0, -62_167_219_200_000]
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
