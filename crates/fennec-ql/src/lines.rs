//! The lists texts are handed, held to what the texts name: a text's own, and
//! those of a `/batch`'s lines.

use fennec_core::error::{Error, Result};
use fennec_core::query::{holds_rounded, spare, Params, Statement};
use fennec_core::value::Value;
use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher};

/// A list of a text's own, held to a value for each place the text `named` and
/// none besides. `insert docs $1` handed `[a, b]` wrote `a` and said nothing of
/// `b`; `del docs where s != '$1'`, whose `$1` is a text, took every row, and
/// counted by the highest `$n` alone the `$2` of `s != '$1' and a > $2` hid it;
/// and one too few was an error at the first row that asked for it, and an
/// answer over none. Asked of a whole text, by each way in that is handed one
/// with a list of its own -- `/query`, MCP, a page's and an app's run -- and
/// never of one of its statements, which name each a part of it.
///
/// An empty list to spare is taken: it holds no row and no value to pass over
/// in silence, and an app that always hands its text a list, of nothing too,
/// wrote what it meant before.
#[inline]
pub fn held(text: &str, stmts: &[Statement], named: Params, params: &[Value]) -> Result<()> {
    match named.all(params.len()) {
        true => Ok(()),
        false => miscounted(text, stmts, named, params),
    }
}

#[cold]
#[inline(never)]
fn miscounted(text: &str, stmts: &[Statement], named: Params, params: &[Value]) -> Result<()> {
    match to_spare(text, stmts, named, params) {
        Some(at) => Err(Error::Query(spare(params.len(), at, stmts, false))),
        None => named.found(params.len()),
    }
}

/// The first value of a text's own list the text does not name, from 0, but an
/// empty list ([`held`]).
pub fn to_spare(text: &str, stmts: &[Statement], named: Params, params: &[Value]) -> Option<usize> {
    let mut of = vec![false; params.len()];
    name_in(&mut of, text, stmts, named);
    first(params, &of)
}

/// Marks in `of`, the places of a list, those `text` names.
fn name_in(of: &mut [bool], text: &str, stmts: &[Statement], named: Params) {
    if let Some(places) = named.places() {
        for (i, n) in (0..u32::BITS).zip(of) {
            *n |= places >> i & 1 == 1;
        }
        return;
    }
    // Kept nowhere, of a text parsed before: its tokens are read.
    for i in crate::parser::places(text, stmts).unwrap_or_default() {
        if let Some(n) = of.get_mut(i) {
            *n = true;
        }
    }
}

/// The first of `params` that is not `named` and is no empty list.
fn first(params: &[Value], named: &[bool]) -> Option<usize> {
    let mut values = params.iter().zip(named);
    values.position(|(v, named)| !named && !none(v))
}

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
/// is an empty list, as a text's own may hold ([`held`]).
///
/// Asked only of a batch one of whose lines holds a value to spare
/// (`Params::all`), none of its lines missing one (`Params::found`). An equal
/// list is one of an equal hash, by a key made anew each time, which no list
/// can be made to meet: each is read once, where a batch of many lists alike
/// but for their last value, each held to every other, would be read as many
/// times over as it has lines.
///
/// `written` reads a line's list again as its body writes it, asked of one
/// holding numbers as the `f32`s they round to (`holds_rounded`): by those
/// `[16777216]` was `[16777217]`, and a value nothing names went by. One at a
/// time and none kept: so read, a number takes eight times what it does in a
/// vector.
#[cold]
#[inline(never)]
pub fn unnamed(
    lines: &[Line<'_>],
    written: &dyn Fn(usize) -> Option<Vec<Value>>,
) -> Option<(usize, usize)> {
    // Each list, and which of its places some line it was handed to names.
    let mut lists: HashMap<u64, Vec<bool>> = HashMap::new();
    let mut each = Vec::with_capacity(lines.len());
    for (at, l) in lines.iter().enumerate() {
        let again = match l.params.iter().any(holds_rounded) {
            true => written(at),
            false => None,
        };
        let mut h = lists.hasher().build_hasher();
        list_into(&mut h, again.as_deref().unwrap_or(l.params));
        let list = h.finish();
        let named = lists
            .entry(list)
            .or_insert_with(|| vec![false; l.params.len()]);
        match l.named.all(l.params.len()) {
            true => named.fill(true),
            false => name_in(named, l.text, std::slice::from_ref(l.stmt), l.named),
        }
        each.push(list);
    }
    let mut each = lines.iter().zip(each).enumerate();
    each.find_map(|(at, (l, list))| Some((at, first(l.params, lists.get(&list)?)?)))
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

/// `v` as its list is told from another by. A number by its value, a whole one
/// the int it is however it is held, as JavaScript writes it: ints written
/// alone are read into a vector's `f32`s, and as written beside a text whose
/// last request asked it (`api::Seen::hint`).
fn value_into(h: &mut impl Hasher, v: &Value) {
    fn float_into(h: &mut impl Hasher, f: f64) {
        // Under 2^53, whose every int an `f64` is.
        if f.abs() < 9_007_199_254_740_992.0 && f as i64 as f64 == f {
            return int_into(h, f as i64);
        }
        h.write_u8(5);
        h.write_u64(f.to_bits());
    }
    fn int_into(h: &mut impl Hasher, n: i64) {
        h.write_u8(4);
        h.write_i64(n);
    }
    match v {
        Value::Vector(l) => {
            h.write_u8(1);
            h.write_usize(l.len());
            l.iter().for_each(|f| float_into(h, f64::from(*f)));
        }
        Value::List(l) => {
            h.write_u8(1);
            list_into(h, l);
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
        Value::Int(n) => int_into(h, *n),
        Value::Float(f) => float_into(h, *f),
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
                h.write_u32(f.to_bits());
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
            let written = |at: usize| json::parse_params_exact(batch.get(at)?.1).ok();
            unnamed(&lines, &written)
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

    /// An empty list, and no other value of nothing.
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

    /// A text's own list is held to its places in the same way, the refusal
    /// naming the first value that is one too many and what is missing told
    /// once none is.
    #[test]
    fn a_text_s_own_list_may_hold_an_empty_list_to_spare() {
        let says = |text: &str, params: &str| {
            let (stmts, named) = crate::parse_naming(text).unwrap();
            let params = json::parse_params(params).unwrap();
            match held(text, &stmts, named, &params) {
                Ok(()) => String::new(),
                Err(e) => e.to_string(),
            }
        };
        let set = "set t {n: n + $3} where id = $2";
        let both = "set t {n: n + $3} where id = $2; del u where id = $2";
        for text in [set, both] {
            for taken in ["[[], 7, 1]", "[[], 7, 1, []]"] {
                assert_eq!(says(text, taken), "", "{text}: {taken}");
            }
            for (list, spare) in [
                ("[0, 7, 1]", 1),
                ("[[], 7, 1, null]", 4),
                ("[[], 7, 1, [], [[]]]", 5),
            ] {
                let why = format!("given and the text does not name `${spare}`: in quotes");
                let said = says(text, list);
                assert!(said.contains(&why), "{text}: {list}: {said}");
            }
            let said = says(text, "[[], 7]");
            assert!(said.contains("parameter $3 is not bound"), "{said}");
        }
        assert_eq!(says("get t", "[[]]"), "");
        assert_eq!(says("insert t $1", r#"[[{"a": 1}], []]"#), "");
        let two = says("insert t $1", r#"[{"a": 1}, [], {"a": 2}]"#);
        assert!(
            two.contains("does not name `$3`: a list of documents"),
            "{two}"
        );
        // Past the places kept beside a text (`Params::places`) too.
        let wide: Vec<String> = (2..=40).map(|i| format!("${i}")).collect();
        let wide = format!("get t where a in [{}]", wide.join(", "));
        let list = |first: &str| format!("[{first}{}]", ", 1".repeat(39));
        assert_eq!(says(&wide, &list("[]")), "");
        assert!(says(&wide, &list("0")).contains("does not name `$1`"));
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
        // By its numbers as written, which two lists read into `f32`s share.
        for (one, other) in [
            ("16777216", "16777217"),
            ("1234567890123", "1234567890124"),
            ("0.1", "0.10000000000000002"),
            ("1", "1.00000001"),
            ("9007199254740992", "9007199254740993"),
        ] {
            for nest in ["[N]", "[[N, 1]]", r#"[{"k": [N, 0.5]}]"#] {
                let [x, y] = [one, other].map(|n| format!("[{}, 7]", nest.replace('N', n)));
                assert_eq!(told(&[(a, &x), (b, &x)]), None, "{x}");
                assert_eq!(told(&[(a, &x), (b, &y)]), Some((0, 1)), "{x}, {y}");
            }
        }
        // And one number however it is spelled.
        for (one, other) in [("[1, 2.5]", "[1.0, 2.50]"), ("[0, 3]", "[-0.0, 3e0]")] {
            let (x, y) = (format!("[{one}, 7]"), format!("[{other}, 7.0]"));
            assert_eq!(told(&[(a, &x), (b, &y)]), None, "{x}, {y}");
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
        let again = |_: usize| Some(written.clone());
        assert_eq!(unnamed(&both, &again), None);
        let unnamed = |lines: &[Line<'_>]| unnamed(lines, &|_| None);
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
