//! The lists a `/batch`'s lines are handed, held to what its texts name.

use fennec_core::query::{Params, Statement};
use fennec_core::value::Value;
use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher};

/// A line of a batch, as [`unnamed`] looks at it: its text and statement, the
/// places the text names and the list it is handed.
pub struct Line<'a> {
    pub text: &'a str,
    pub stmt: &'a Statement,
    pub named: Params,
    pub params: &'a [Value],
}

/// The first value of a batch no text of it names, its line and its place in
/// that line's list, both from 0. `insert docs $1` handed `[a, b]`, the list
/// one `[ ]` short, wrote `a` and said nothing of `b`, which `/query` refuses.
///
/// A line may be handed more than its own text names in two ways. Another
/// line was handed an equal list and names the rest: a text of several
/// statements sent a line each, its list beside every one of them. Or the rest
/// is an empty list: what is left of such a text once its `put` of no documents
/// was left out.
///
/// Asked only of a batch one of whose lines holds a value to spare
/// (`Params::all`), none of its lines missing one (`Params::found`). An equal
/// list is one of an equal hash, by a key made anew each time, which no list
/// can be made to meet: each is read once, where a batch of many lists alike
/// but for their last value, each held to every other, would be read as many
/// times over as it has lines.
#[cold]
#[inline(never)]
pub fn unnamed(lines: &[Line<'_>]) -> Option<(usize, usize)> {
    // Each list, and which of its places some line it was handed to names.
    let mut lists: HashMap<u64, Vec<bool>> = HashMap::new();
    let mut each = Vec::with_capacity(lines.len());
    for l in lines {
        let mut h = lists.hasher().build_hasher();
        list_into(&mut h, l.params);
        let list = h.finish();
        let named = lists
            .entry(list)
            .or_insert_with(|| vec![false; l.params.len()]);
        if l.named.all(l.params.len()) {
            named.fill(true);
        } else if let Some(places) = l.named.places() {
            for (i, n) in (0..u32::BITS).zip(named) {
                *n |= places >> i & 1 == 1;
            }
        } else {
            // Kept nowhere, of a text parsed before: its tokens are read.
            let places = crate::parser::places(l.text, std::slice::from_ref(l.stmt));
            for i in places.unwrap_or_default() {
                if let Some(n) = named.get_mut(i) {
                    *n = true;
                }
            }
        }
        each.push(list);
    }
    lines
        .iter()
        .zip(each)
        .enumerate()
        .find_map(|(at, (l, list))| {
            let mut values = l.params.iter().zip(lists.get(&list)?);
            Some((at, values.position(|(v, named)| !named && !none(v))?))
        })
}

/// A list of nothing, as JSON's `[]` is read.
fn none(v: &Value) -> bool {
    match v {
        Value::List(l) => l.is_empty(),
        Value::Vector(l) => l.is_empty(),
        _ => false,
    }
}

fn list_into(h: &mut impl Hasher, list: &[Value]) {
    h.write_usize(list.len());
    list.iter().for_each(|v| value_into(h, v));
}

/// `v` as its list is told from another by. The numbers of a list by their
/// `f32`s: one text's list is read into a vector's and the same list, beside
/// another text, as written (`api::Seen::hint`).
fn value_into(h: &mut impl Hasher, v: &Value) {
    let number = |h: &mut _, f: f32| Hasher::write_u32(h, f.to_bits());
    match v {
        Value::Vector(l) => {
            h.write_u8(1);
            h.write_usize(l.len());
            l.iter().for_each(|f| number(h, *f));
        }
        Value::List(l) => {
            h.write_u8(1);
            h.write_usize(l.len());
            for v in l {
                match v {
                    Value::Int(n) => number(h, *n as f32),
                    Value::Float(f) => number(h, *f as f32),
                    v => value_into(h, v),
                }
            }
        }
        Value::Object(members) => {
            h.write_u8(2);
            h.write_usize(members.len());
            for (k, v) in members {
                text_into(h, k);
                value_into(h, v);
            }
        }
        Value::Text(t) => {
            h.write_u8(3);
            text_into(h, t);
        }
        Value::Int(n) => {
            h.write_u8(4);
            h.write_i64(*n);
        }
        Value::Float(f) => {
            h.write_u8(5);
            h.write_u64(f.to_bits());
        }
        Value::Null => h.write_u8(6),
        Value::Bool(b) => h.write(&[7, u8::from(*b)]),
        // What no JSON is read into, by hand too: written with `Debug`, it was
        // 3.5 KB of the server.
        Value::Timestamp(at) => {
            h.write_u8(8);
            h.write_i64(*at);
        }
        Value::Bytes(b) => {
            h.write_u8(9);
            h.write_usize(b.len());
            h.write(b);
        }
        Value::Sparse(n, at) => {
            h.write_u8(10);
            h.write_u32(*n);
            h.write_usize(at.len());
            for (i, f) in at {
                h.write_u32(*i);
                number(h, *f);
            }
        }
    }
}

fn text_into(h: &mut impl Hasher, t: &str) {
    h.write_usize(t.len());
    h.write(t.as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use fennec_core::json;

    /// The line and the place `unnamed` tells of a batch of texts and the
    /// JSON of their lists, each read as a server reads it.
    fn told(batch: &[(&str, &str)]) -> Option<(usize, usize)> {
        let read = |exact: bool| {
            let lines: Vec<_> = (batch.iter())
                .map(|(text, params)| {
                    let (stmt, named) = crate::parse_one_naming(text).unwrap();
                    let params = match exact {
                        true => json::parse_params_exact(params),
                        false => json::parse_params(params),
                    };
                    (*text, stmt, named, params.unwrap())
                })
                .collect();
            let lines: Vec<_> = (lines.iter())
                .map(|(text, stmt, named, params)| Line {
                    text,
                    stmt,
                    named: *named,
                    params,
                })
                .collect();
            unnamed(&lines)
        };
        let quick = read(false);
        assert_eq!(read(true), quick, "{batch:?}, as written");
        quick
    }

    #[test]
    fn a_line_holds_what_it_or_a_line_of_its_list_names() {
        // Its own, and another's where the lists are equal.
        assert_eq!(told(&[("insert t {a: $1, b: $2}", "[1, 2]")]), None);
        let (debit, credit) = (
            "set t {n: n - $3} where id = $1",
            "set t {n: n + $3} where id = $2",
        );
        let list = r#"["ada", "bob", 30]"#;
        assert_eq!(told(&[(debit, list), (credit, list)]), None);
        assert_eq!(told(&[(credit, list), (debit, list)]), None);
        // Alone, beside one of another list, and beside one that names no
        // more: the first line and the first of its places.
        assert_eq!(told(&[(debit, list)]), Some((0, 1)));
        let other = r#"["ada", "bob", 31]"#;
        assert_eq!(told(&[(debit, list), (credit, other)]), Some((0, 1)));
        assert_eq!(
            told(&[("get t", "[]"), (debit, list), (debit, list)]),
            Some((1, 1))
        );
        // A list one `[ ]` short.
        let docs = r#"[{"a": 1}, {"a": 2}, {"a": 3}]"#;
        assert_eq!(told(&[("insert t $1", docs)]), Some((0, 1)));
        assert_eq!(
            told(&[("insert t $1", docs), ("insert u $1", docs)]),
            Some((0, 1))
        );
        assert_eq!(
            told(&[("insert t $1", docs), ("insert u $3", docs)]),
            Some((0, 1))
        );
        // A `$n` in quotes names nothing, nor one a definition's call does.
        assert_eq!(
            told(&[("del t where s != '$1' and a > $2", r#"["x", 1]"#)]),
            Some((0, 0))
        );
        #[cfg(feature = "statements")]
        assert_eq!(
            told(&[(
                "create statement s($a int) as get t select a where a = $1",
                "[1]"
            )]),
            Some((0, 0))
        );
    }

    /// Past the places kept beside a text (`Params::places`) too.
    #[test]
    fn a_line_names_a_place_past_those_kept() {
        let text = |from: usize, to: usize| {
            let named: Vec<String> = (from..=to).map(|i| format!("${i}")).collect();
            format!("get t where a in [{}]", named.join(", "))
        };
        let list = format!("{:?}", (1..=40).collect::<Vec<_>>());
        for cut in [1, 20, 31, 32, 33, 39] {
            let (a, b) = (text(1, cut), text(cut + 1, 40));
            assert_eq!(told(&[(&a, &list), (&b, &list)]), None, "{cut}");
            assert_eq!(told(&[(&a, &list)]), Some((0, cut)), "{cut}");
            assert_eq!(told(&[(&b, &list)]), Some((0, 0)), "{cut}");
        }
    }

    /// What a `put` of no documents leaves behind once its line was left
    /// out: its empty list, and no other value of nothing.
    #[test]
    fn an_empty_list_is_no_one_s_to_name() {
        let set = "set t {a: $3} where id = $2";
        assert_eq!(told(&[(set, "[[], 1, 2]")]), None);
        assert_eq!(told(&[(set, "[[], 1, 2, [], []]")]), None);
        for nothing in ["{}", "null", r#""""#, "0", "false", "[[]]", "[0]"] {
            assert_eq!(
                told(&[(set, &format!("[{nothing}, 1, 2]"))]),
                Some((0, 0)),
                "{nothing}"
            );
        }
    }

    /// Two lists are one where each value is, however deep, and a list of
    /// numbers whichever way its line read it.
    #[test]
    fn an_equal_list_is_equal_to_its_end() {
        let (a, b) = ("get t where a = $1", "get t where b = $2");
        let one = r#"[[0.1, 2, 16777216], {"k": [1, {"z": null}], "m": "v"}]"#;
        assert_eq!(told(&[(a, one), (b, one)]), None);
        for other in [
            r#"[[0.1, 2, 16777216], {"k": [1, {"z": false}], "m": "v"}]"#,
            r#"[[0.1, 2, 16777216], {"k": [1, {"z": null}], "m": "w"}]"#,
            r#"[[0.1, 2, 16777216], {"k": [1, {"y": null}], "m": "v"}]"#,
            r#"[[0.1, 2, 16777218], {"k": [1, {"z": null}], "m": "v"}]"#,
            r#"[[0.1, 2], {"k": [1, {"z": null}], "m": "v"}]"#,
            r#"[[0.1, 2, 16777216], {"k": [1, {"z": null}], "m": "v"}, 1]"#,
        ] {
            assert_eq!(told(&[(a, one), (b, other)]), Some((0, 1)), "{other}");
        }
        // The same quick read of two lists, one of them as written.
        let (quick, written) = (json::parse_params(one), json::parse_params_exact(one));
        let (quick, written) = (quick.unwrap(), written.unwrap());
        assert_ne!(quick, written);
        let (sa, na) = crate::parse_one_naming(a).unwrap();
        let (sb, nb) = crate::parse_one_naming(b).unwrap();
        fn line<'a>(
            text: &'a str,
            stmt: &'a Statement,
            named: Params,
            params: &'a [Value],
        ) -> Line<'a> {
            Line {
                text,
                stmt,
                named,
                params,
            }
        }
        let both = [line(a, &sa, na, &quick), line(b, &sb, nb, &written)];
        assert_eq!(unnamed(&both), None);
        // And of what no JSON is read into, by what it holds.
        for (one, other) in [
            (Value::Timestamp(1), Value::Timestamp(2)),
            (Value::Timestamp(1), Value::Int(1)),
            (Value::Bytes(vec![1]), Value::Bytes(vec![1, 0])),
            (Value::Bytes(b"a".to_vec()), Value::Text("a".into())),
            (
                Value::Sparse(3, vec![(1, 0.5)]),
                Value::Sparse(3, vec![(2, 0.5)]),
            ),
            (Value::Null, Value::Bool(false)),
            (Value::Bool(true), Value::Bool(false)),
        ] {
            let (one, other) = ([Value::Int(1), one], [Value::Int(1), other]);
            let same = [line(a, &sa, na, &one), line(b, &sb, nb, &one)];
            assert_eq!(unnamed(&same), None, "{one:?}");
            let apart = [line(a, &sa, na, &one), line(b, &sb, nb, &other)];
            assert_eq!(unnamed(&apart), Some((0, 1)), "{one:?}, {other:?}");
        }
    }
}
