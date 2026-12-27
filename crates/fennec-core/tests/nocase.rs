//! `nocase`: a text field compared by its case fold.
//!
//! The fold is held to Python's `str.casefold()` at every code point
//! (`casefold.txt`, written by `tools/casefold.py`), and every filter,
//! order, group, facet and unique index over a `nocase` field to a twin
//! collection holding each value's fold -- worked out by that table, not by
//! the fold under test -- in a plain text field, row for row.

use fennec_core::case::{cmp_folded, cmp_to_folded, eq_folded, fold, CaseFold};
use fennec_core::collate::{Collation, TextOrder};

/// Python's fold of every code point it changes.
fn python() -> std::collections::HashMap<u32, String> {
    let mut out = std::collections::HashMap::new();
    for line in include_str!("casefold.txt").lines() {
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        let mut cps = line
            .split(' ')
            .map(|h| u32::from_str_radix(h, 16).expect("hex"));
        let cp = cps.next().expect("a code point");
        let folded: String = cps.map(|c| char::from_u32(c).expect("a char")).collect();
        out.insert(cp, folded);
    }
    out
}

/// What Python's table folds `s` to, a code point at a time -- Unicode's
/// full folding, as `str.casefold()` does -- and with Turkish's two
/// mappings first.
fn reference(table: &std::collections::HashMap<u32, String>, s: &str, f: CaseFold) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match (c, f) {
            ('I', CaseFold::Turkish) => out.push('ı'),
            ('İ', CaseFold::Turkish) => out.push('i'),
            _ => match table.get(&(c as u32)) {
                Some(t) => out.push_str(t),
                None => out.push(c),
            },
        }
    }
    out
}

/// The capitals the toolchain's Unicode (18.0) assigned after the table's
/// (16.0), their small letters with them, which the table leaves alone as
/// unassigned: 17.0's three Latin letters and Beria Erfe's; 18.0's four
/// Latin capitals, the Latin Extended-G capitals and the long s ligature
/// folding to `ss`, each as 18.0's CaseFolding.txt folds it. A toolchain
/// on a Unicode past 18 fails here, naming the code point to look up.
const NEWER: [(u32, u32); 9] = [
    (0xA7CE, 0xA7CE),
    (0xA7D2, 0xA7D2),
    (0xA7D4, 0xA7D4),
    (0xA7DD, 0xA7DD),
    (0xA7E2, 0xA7E2),
    (0xAB6C, 0xAB6D),
    (0x16EA0, 0x16EB8),
    (0x1DF40, 0x1DF7E),
    (0x1DF95, 0x1DF95),
];

#[test]
fn the_fold_is_python_s_casefold_at_every_code_point() {
    let table = python();
    let mut s = String::new();
    for c in (0..0x11_0000).filter_map(char::from_u32) {
        if NEWER.iter().any(|r| (r.0..=r.1).contains(&(c as u32))) {
            continue;
        }
        s.clear();
        s.push(c);
        let want = reference(&table, &s, CaseFold::Unicode);
        let got = fold(&s, CaseFold::Unicode);
        assert_eq!(got, want, "{:#x}", c as u32);
        // A fold is its own fold, and compares as its bytes do.
        assert_eq!(fold(&got, CaseFold::Unicode), got, "{:#x}", c as u32);
        let t = fold(&s, CaseFold::Turkish);
        assert_eq!(
            t,
            reference(&table, &s, CaseFold::Turkish),
            "{:#x}",
            c as u32
        );
        assert_eq!(fold(&t, CaseFold::Turkish), t, "{:#x}", c as u32);
    }
}

#[test]
fn folds_compare_as_their_texts_would() {
    let words = [
        "",
        "a",
        "A",
        "ab",
        "aB",
        "Ab",
        "B",
        "b",
        "straße",
        "STRASSE",
        "strasse",
        "STRAẞE",
        "Straße",
        "ὈΔΥΣΣΕΎΣ",
        "ὀδυσσεύς",
        "ὀδυσσεύσ",
        "ΟΔΟΣ",
        "οδος",
        "İstanbul",
        "istanbul",
        "ISTANBUL",
        "ıstanbul",
        "I\u{307}stanbul",
        "Ꭰ",
        "ꭰ",
        "Ａ",
        "ａ",
        "A",
        "ﬁx",
        "FIX",
        "ǅ",
        "ǆ",
        "Ǆ",
        "z",
        "ζ",
        "Z",
        "kelvin",
        "\u{212A}elvin",
        "zz",
        "\u{0}",
        "a\u{0}",
        "Ilık",
        "ılık",
        "abİ",
        "abI",
        "abı",
        "aSS",
        "aß",
        "a\u{7f}",
        "a\u{80}",
    ];
    for f in [CaseFold::Unicode, CaseFold::Turkish] {
        for a in words {
            for b in words {
                let (x, y) = (fold(a, f), fold(b, f));
                assert_eq!(
                    cmp_folded(a, b, f),
                    x.as_bytes().cmp(y.as_bytes()),
                    "{a:?} {b:?}"
                );
                assert_eq!(
                    cmp_to_folded(a, &y, f),
                    x.as_bytes().cmp(y.as_bytes()),
                    "{a:?} {b:?}"
                );
                assert_eq!(eq_folded(a, b, f), x == y, "{a:?} {b:?}");
            }
        }
    }
}

#[test]
fn what_is_equal_to_what() {
    let eq = |a: &str, b: &str| eq_folded(a, b, CaseFold::Unicode);
    let tr = |a: &str, b: &str| eq_folded(a, b, CaseFold::Turkish);
    assert!(eq("Alice@Example.com", "alice@example.COM"));
    // German: ß, its capital and SS are one.
    assert!(eq("straße", "STRASSE") && eq("STRAẞE", "strasse") && eq("ß", "ẞ"));
    // Greek: a final sigma is a sigma.
    assert!(eq("ΟΔΟΣ", "οδος") && eq("οδος", "οδοσ"));
    // Cherokee, whose capitals came first.
    assert!(eq("ᏣᎳᎩ", "ꮳꮃꭹ"));
    // Width is not case: a full-width letter is its own lowercase's.
    assert!(eq("ＡＢＣ", "ａｂｃ") && !eq("ＡＢＣ", "abc"));
    // Accents are not case, nor is a text written in other code points.
    assert!(!eq("résumé", "resume") && !eq("é", "e\u{301}"));
    // `İ` is `i` and a combining dot, as its decomposed spelling is; `ı`
    // is a letter of its own.
    assert!(eq("İstanbul", "I\u{307}stanbul") && !eq("İstanbul", "istanbul"));
    assert!(eq("ISTANBUL", "istanbul") && !eq("ıstanbul", "istanbul"));
    // Turkish: I is the capital of ı, İ of i.
    assert!(tr("İstanbul", "istanbul") && tr("ISPARTA", "ısparta") && !tr("ISPARTA", "isparta"));
    assert!(tr("IŞIK", "ışık") && !tr("KIZ", "kiz"));
    // Ligatures and titlecase digraphs.
    assert!(eq("ﬁle", "FILE") && eq("ǅemal", "ǆemal") && eq("ǅ", "Ǆ"));
}

// ------------------------------------------------------------ the twin

use fennec_core::prelude::*;
use fennec_core::query::FacetValues;

fn exec(db: &mut Database, sql: &str, params: &[Value]) -> Result<Response> {
    db.execute_with(&fennec_ql::parse_one(sql).expect(sql), params)
}

fn answer(db: &Database, sql: &str, params: &[Value]) -> ResultSet {
    db.query(&fennec_ql::parse_one(sql).expect(sql), params)
        .unwrap_or_else(|e| panic!("{sql}: {e}"))
        .rows()
        .expect("rows")
        .clone()
}

fn ids(rs: &ResultSet) -> Vec<DocId> {
    rs.rows.iter().map(|r| r.id).collect()
}

fn text(v: &Value) -> &str {
    match v {
        Value::Text(t) => t,
        other => panic!("not text: {other:?}"),
    }
}

fn values(rs: &ResultSet) -> Vec<Vec<Value>> {
    rs.rows.iter().map(|r| r.values.clone()).collect()
}

struct Rng(u64);
impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

/// What words are made of: ASCII, Turkish's four I's, German's ß and its
/// capital, Greek with its final sigma, Cherokee in both cases, full-width
/// letters, a ligature, the Kelvin sign, titlecase digraphs, an accent
/// precomposed and combining -- what a fold has to take apart and put
/// together.
const PIECES: [&str; 41] = [
    "a", "b", "z", "Al", "ice", "İ", "ı", "I", "i", "stanbul", "ş", "Ş", "ğ", "straße", "STRASSE",
    "ẞ", "ss", "Σ", "σ", "ς", "οδο", "ΟΔΟ", "Ꭰ", "ꭰ", "Ꮳ", "ꮳ", "Ａ", "ａ", "ﬁ", "FI", "K",
    "\u{212A}", "é", "e\u{301}", "ǅ", "ǆ", "Ǆ", "0", "9", " ", "@x.com",
];

/// A word spelled with each character's case thrown again: `ß` may come
/// out `SS`, `ǅ` as `ǆ` or `Ǆ`, `ς` as `Σ`.
fn respell(rng: &mut Rng, w: &str) -> String {
    let mut out = String::new();
    for c in w.chars() {
        match rng.below(3) {
            0 => out.push(c),
            1 => out.extend(c.to_uppercase()),
            _ => out.extend(c.to_lowercase()),
        }
    }
    out
}

/// A word of `vocab`, respelled.
fn pick(rng: &mut Rng, vocab: &[String]) -> String {
    let i = rng.below(vocab.len());
    respell(rng, &vocab[i])
}

/// A vocabulary of words, each written many ways.
fn vocabulary(rng: &mut Rng, n: usize) -> Vec<String> {
    (0..n)
        .map(|_| {
            let k = 1 + rng.below(3);
            (0..k).map(|_| PIECES[rng.below(PIECES.len())]).collect()
        })
        .collect()
}

/// `nc` holds each text as written in `nocase` fields -- hashed, ordered,
/// neither, and a part of an index over two fields -- and `tw` its fold,
/// by Python's table, in plain ones indexed the same way: the same rows
/// under the same ids. The texts written, in id order, come back with it
/// (empty for a row holding none).
fn twins(rows: usize, seed: u64) -> (Database, Vec<String>, Vec<String>) {
    let mut db = Database::new();
    let table = python();
    exec(
        &mut db,
        "create collection nc (h text nocase @hash, s text nocase @sorted, p text nocase, \
         g int, c text nocase, @sorted(g, c))",
        &[],
    )
    .unwrap();
    exec(
        &mut db,
        "create collection tw (h text @hash, s text @sorted, p text, g int, c text, \
         @sorted(g, c))",
        &[],
    )
    .unwrap();
    let mut rng = Rng(seed);
    let vocab = vocabulary(&mut rng, 60);
    let mut written = Vec::new();
    for i in 0..rows {
        // A row now and then holds no text, which every index files apart.
        let w = match rng.below(40) {
            0 => None,
            _ => Some(pick(&mut rng, &vocab)),
        };
        let g = Value::Int((i % 7) as i64);
        let (a, b) = match &w {
            Some(w) => (
                Value::Text(w.clone()),
                Value::Text(reference(&table, w, CaseFold::Unicode)),
            ),
            None => (Value::Null, Value::Null),
        };
        written.push(w.unwrap_or_default());
        for (coll, v) in [("nc", &a), ("tw", &b)] {
            exec(
                &mut db,
                &format!("put {coll} {{h: $1, s: $1, p: $1, g: $2, c: $1}}"),
                &[v.clone(), g.clone()],
            )
            .unwrap();
        }
    }
    (db, vocab, written)
}

/// Each probe asked of `nc` as written and of `tw` as its fold.
fn probes(rng: &mut Rng, vocab: &[String], n: usize) -> Vec<String> {
    let mut out = Vec::new();
    for _ in 0..n {
        out.push(pick(rng, vocab));
    }
    // And a few no row holds.
    out.extend(["nobody".to_string(), "ẞẞẞ".to_string(), String::new()]);
    out
}

/// `sql` over `nc` with its parameters as written, and over `tw` with
/// their folds: the same ids, in the same order.
fn same_ids(db: &Database, sql: &str, params: &[Value]) {
    let table = python();
    let folded: Vec<Value> = params
        .iter()
        .map(|v| match v {
            Value::Text(t) => Value::Text(reference(&table, t, CaseFold::Unicode)),
            v => v.clone(),
        })
        .collect();
    let a = answer(db, &sql.replace("COLL", "nc"), params);
    let b = answer(db, &sql.replace("COLL", "tw"), &folded);
    assert_eq!(ids(&a), ids(&b), "{sql} {params:?}");
}

#[test]
fn every_filter_and_order_over_a_nocase_field_is_its_fold_s() {
    let (db, vocab, _) = twins(1500, 0x9E37_79B9_7F4A_7C15);
    let mut rng = Rng(42);
    let probes = probes(&mut rng, &vocab, 40);
    let t = |s: &str| Value::Text(s.to_string());
    for f in ["h", "s", "p", "c"] {
        for q in &probes {
            same_ids(&db, &format!("get COLL where {f} = $1"), &[t(q)]);
            same_ids(&db, &format!("get COLL where {f} != $1"), &[t(q)]);
            same_ids(&db, &format!("get COLL where {f} >= $1"), &[t(q)]);
            same_ids(&db, &format!("get COLL where {f} < $1 and g = 3"), &[t(q)]);
            same_ids(&db, &format!("get COLL where g = 3 and {f} = $1"), &[t(q)]);
            // Beside a term its field's type answers, true of every row
            // (`engine::seen`): the equality is then the whole filter, and
            // over a `@hash` field its bucket's rows have been asked it.
            let whole = format!("get COLL where {f} = $1 and not (p < '')");
            same_ids(&db, &whole, &[t(q)]);
        }
        for w in probes.windows(2).step_by(5) {
            same_ids(
                &db,
                &format!("get COLL where {f} > $1 and {f} <= $2"),
                &[t(&w[0]), t(&w[1])],
            );
            same_ids(
                &db,
                &format!("get COLL where {f} in [$1, $2]"),
                &[t(&w[0]), t(&w[1])],
            );
        }
        // A long list, which a row is looked up in.
        let long: Vec<Value> = probes.iter().take(12).map(|q| t(q)).collect();
        let list: Vec<String> = (1..=long.len()).map(|i| format!("${i}")).collect();
        same_ids(
            &db,
            &format!("get COLL where {f} in [{}]", list.join(", ")),
            &long,
        );
        // `~`: the fold holds the needle's fold.
        for needle in ["SS", "ß", "İ", "ΣΣ", "a", "Ꭰ"] {
            same_ids(&db, &format!("get COLL where {f} ~ $1"), &[t(needle)]);
        }
        // The order: the folds', ties by id, both ways, paged, and through
        // the ordered index's and the composite's walks.
        same_ids(&db, &format!("get COLL order {f}"), &[]);
        same_ids(&db, &format!("get COLL order {f} desc"), &[]);
        same_ids(&db, &format!("get COLL order {f} limit 20"), &[]);
        same_ids(
            &db,
            &format!("get COLL order {f} desc limit 20 offset 7"),
            &[],
        );
        same_ids(
            &db,
            &format!("get COLL where g = 3 order {f} limit 15"),
            &[],
        );
        same_ids(
            &db,
            &format!("get COLL where g = 3 order {f} desc limit 15"),
            &[],
        );
        same_ids(&db, &format!("get COLL order {f}, g desc"), &[]);
        same_ids(
            &db,
            &format!("get COLL where g in [1, 4] order {f} limit 30"),
            &[],
        );
    }
    // An inner `get`'s column, in a list the outer field folds.
    same_ids(
        &db,
        "get COLL where h in (get COLL select p where g = 2 limit 5)",
        &[],
    );
    // The probes meet rows written more than one way...
    let spellings = probes
        .iter()
        .map(|q| {
            let hit = answer(&db, "get nc select h where h = $1", &[t(q)]);
            let mut seen: Vec<&str> = hit.rows.iter().map(|r| text(&r.values[0])).collect();
            seen.sort();
            seen.dedup();
            seen.len()
        })
        .max();
    assert!(spellings > Some(3), "{spellings:?}");
    // ...through the indexes, which file every spelling under one key.
    let plan = |sql: &str| -> String {
        let stmt = fennec_ql::parse_one(&format!("explain {sql}")).expect(sql);
        let rs = db.query(&stmt, &[t(&probes[0])]).expect(sql);
        format!("{:?}", rs.rows().expect("rows").rows)
    };
    assert!(plan("get nc where h = $1").contains("the hash index on h, "));
    assert!(plan("get nc where s >= $1").contains("the ordered index on s"));
    assert!(plan("get nc order s limit 5").contains("walked the ordered index on s"));
    assert!(plan("get nc where g = 1 and c = $1").contains("the index on (g, c)"));
}

/// Texts worked out of a `nocase` field without changing it, `$1` and `$2`
/// beside it: each compares as the field does, wherever it is compared.
const CARRIED: [&str; 8] = [
    "p",
    "coalesce(p, '')",
    "coalesce(p, $1)",
    "case when g < 3 then p else $2 end",
    "case when p = $1 then h end",
    "greatest(p, $2)",
    "least(p, $2, h)",
    "coalesce(case when s = $1 then null else least(c, $2) end, '')",
];

/// Every place an expression is worked out, over `nc` as written and over
/// `tw` as its fold: `E` a text of [`CARRIED`], `T` a comparison of one. The
/// answers are one, the fold of what `nc` answers, row for row.
#[test]
fn an_expression_over_a_nocase_field_is_its_fold_s_wherever_it_is_worked_out() {
    let (db, vocab, _) = twins(240, 0x5DEE_CE66_D1CE_4E5B);
    let table = python();
    let mut rng = Rng(77);
    let probes = probes(&mut rng, &vocab, 40);
    let tests = [
        "E = $1",
        "E != $1",
        "$2 = E",
        "E < $1",
        "E >= $2",
        "E = E2",
        "E in [$1, $2]",
        "$1 in [E, c, 'x']",
        "$1 in [E]",
        "E ~ $1",
        "E is null",
        "case when E = $1 then 1 when $2 = E then 2 end = 1",
    ];
    let places = [
        "get COLL where T",
        "get COLL where not T and g < 5",
        "get COLL select g, T as t",
        "get COLL select case when T then g else 0 - 1 end as t",
        "get COLL select sum(case when T then g else 0 end) as s",
        "get COLL select count(*) filter (where T) as n, count(*)",
        "get COLL select g, max(case when T then id end) as i group g",
        "get COLL select T as t, count(*) group t",
        "get COLL select p, count(*) as n group p having count(*) filter (where T) > 1",
        "get COLL order case when T then 0 else 1 end, id desc limit 40",
    ];
    // What takes the text itself: its groups, its distinct values, the
    // smallest and the largest, the first by it, a key's own comparison in
    // `having` and in the list, and its order.
    let texts = [
        "get COLL select E as k, count(*) group k",
        "get COLL select E as k, g, count(*) as n group k, g order n desc, k desc limit 25",
        "get COLL select E as k, count(*) group k having k = $1 or k < $2",
        "get COLL select E as k, min(h) as one, count(*) group k having one = $1",
        "get COLL select count(distinct E) as n, approx_count_distinct(E) as m",
        "get COLL select min(E) as a, max(E) as z",
        "get COLL select g, max(E) as m group g order m desc, g",
        "get COLL select g group g having max(E) >= $1",
        "get COLL select g, coalesce(max(E), '') = $1 as t group g",
        "get COLL select g, coalesce(max(E), 'zz') as m group g order m, g desc",
        "get COLL select first(id by E) as a, last(id by E) as z",
        "get COLL order E limit 30",
        "get COLL order E desc, g limit 30",
    ];
    let mut asked = 0;
    let mut same = |sql: &str, pair: &[String]| {
        let given: Vec<Value> = pair.iter().map(|t| Value::Text(t.clone())).collect();
        let folds: Vec<Value> = (pair.iter())
            .map(|t| Value::Text(reference(&table, t, CaseFold::Unicode)))
            .collect();
        let a = answer(&db, &sql.replace("COLL", "nc"), &given);
        let b = answer(&db, &sql.replace("COLL", "tw"), &folds);
        let every: Vec<usize> = (0..a.columns.len()).collect();
        assert_eq!(ids(&a), ids(&b), "{sql} {pair:?}");
        assert_eq!(folded_rows(&a, &every), values(&b), "{sql} {pair:?}");
        asked += 1;
    };
    for (i, e) in CARRIED.iter().enumerate() {
        let other = CARRIED[(i + 3) % CARRIED.len()];
        for (j, t) in tests.iter().enumerate() {
            let t = t.replace("E2", other).replace('E', e);
            for (k, place) in places.iter().enumerate() {
                let at = (i * 7 + j * 3 + k) % (probes.len() - 1);
                same(&place.replace('T', &t), &probes[at..at + 2]);
            }
        }
        for (k, place) in texts.iter().enumerate() {
            let at = (i * 5 + k) % (probes.len() - 1);
            same(&place.replace('E', e), &probes[at..at + 2]);
        }
    }
    assert_eq!(asked, 8 * (12 * 10 + 13));
}

/// `rs`'s rows with the texts at `keys` made their folds, by Python's
/// table: what `tw` answers.
fn folded_rows(rs: &ResultSet, keys: &[usize]) -> Vec<Vec<Value>> {
    let table = python();
    rs.rows
        .iter()
        .map(|r| {
            r.values
                .iter()
                .enumerate()
                .map(|(i, v)| match (keys.contains(&i), v) {
                    (true, Value::Text(t)) => Value::Text(reference(&table, t, CaseFold::Unicode)),
                    _ => v.clone(),
                })
                .collect()
        })
        .collect()
}

/// The text of the first row, in id order, that holds `fold`.
fn first_holding(written: &[String], fold: &str) -> String {
    let table = python();
    written
        .iter()
        .find(|w| !w.is_empty() && reference(&table, w, CaseFold::Unicode) == fold)
        .cloned()
        .unwrap_or_default()
}

#[test]
fn groups_counts_and_facets_are_the_folds_shown_as_first_written() {
    let (db, _, written) = twins(1200, 0xD1B5_4A32_D192_ED03);
    let table = python();
    for f in ["h", "s", "p", "c"] {
        for (sql, keys) in [
            (format!("get COLL select {f}, count() group {f}"), vec![0]),
            (
                format!("get COLL select {f}, count() as n group {f} order n desc, {f}"),
                vec![0],
            ),
            (
                format!("get COLL select g, {f}, count() where g < 3 group g, {f}"),
                vec![1],
            ),
            (
                format!("get COLL select {f}, count() group {f} having count() > 3"),
                vec![0],
            ),
            (
                format!("get COLL select {f}, min(p), max(s) group {f}"),
                vec![0, 1, 2],
            ),
        ] {
            let a = answer(&db, &sql.replace("COLL", "nc"), &[]);
            let b = answer(&db, &sql.replace("COLL", "tw"), &[]);
            assert_eq!(folded_rows(&a, &keys), values(&b), "{sql}");
            // A group is shown as its first row wrote it.
            if keys == [0] {
                for r in &a.rows {
                    if let Value::Text(k) = &r.values[0] {
                        let fold = reference(&table, k, CaseFold::Unicode);
                        assert_eq!(*k, first_holding(&written, &fold), "{sql}");
                    }
                }
            }
        }
        for sql in [
            format!("get COLL select count(distinct {f}), approx_count_distinct({f})"),
            format!("get COLL select min({f}), max({f})"),
            format!("get COLL select g, count(distinct {f}) group g"),
            format!("get COLL select count() where {f} >= 'k' group {f} count"),
        ] {
            let a = answer(&db, &sql.replace("COLL", "nc"), &[]);
            let b = answer(&db, &sql.replace("COLL", "tw"), &[]);
            assert_eq!(folded_rows(&a, &[0, 1]), values(&b), "{sql}");
        }
        // A facet, through the hash index's buckets and by the scan, over
        // every row and over a filter.
        for sql in [
            format!("get COLL facet {f}"),
            format!("get COLL where g = 2 facet {f}"),
            format!("get COLL where g = 2 facet {f} top 5"),
        ] {
            let a = answer(&db, &sql.replace("COLL", "nc"), &[]);
            let b = answer(&db, &sql.replace("COLL", "tw"), &[]);
            let shown = |fv: &FacetValues| -> Vec<(Value, u64)> {
                fv.values
                    .iter()
                    .map(|(v, n)| match v {
                        Value::Text(t) => {
                            (Value::Text(reference(&table, t, CaseFold::Unicode)), *n)
                        }
                        v => (v.clone(), *n),
                    })
                    .collect()
            };
            assert_eq!(shown(&a.facets[0]), b.facets[0].values, "{sql}");
            if !sql.contains("where") {
                for (v, _) in &a.facets[0].values {
                    if let Value::Text(t) = v {
                        let fold = reference(&table, t, CaseFold::Unicode);
                        assert_eq!(*t, first_holding(&written, &fold), "{sql}");
                    }
                }
            }
        }
    }
}

#[test]
fn a_unique_nocase_field_refuses_another_spelling() {
    let table = python();
    let mut rng = Rng(7);
    let vocab = vocabulary(&mut rng, 40);
    let mut db = Database::new();
    exec(
        &mut db,
        "create collection users (email text nocase @unique, org text nocase, slug text \
         nocase, n int, @unique(org, slug))",
        &[],
    )
    .unwrap();
    let mut held = std::collections::HashSet::new();
    let mut pairs = std::collections::HashSet::new();
    for i in 0..600 {
        let w = pick(&mut rng, &vocab);
        let org = respell(&mut rng, ["Acme", "İzmir", "STRASSE"][i % 3]);
        let slug = pick(&mut rng, &vocab[..8]);
        let fold = reference(&table, &w, CaseFold::Unicode);
        let pair = (
            reference(&table, &org, CaseFold::Unicode),
            reference(&table, &slug, CaseFold::Unicode),
        );
        let r = exec(
            &mut db,
            "insert users {email: $1, org: $2, slug: $3, n: $4}",
            &[
                Value::Text(w.clone()),
                Value::Text(org),
                Value::Text(slug),
                Value::Int(i as i64),
            ],
        );
        let fresh = !held.contains(&fold) && !pairs.contains(&pair);
        match r {
            Ok(_) => {
                assert!(fresh, "{w:?} was taken");
                held.insert(fold);
                pairs.insert(pair);
            }
            Err(Error::Duplicate(m)) => assert!(!fresh, "{w:?} was refused: {m}"),
            Err(e) => panic!("{e}"),
        }
    }
    // The clash names the other row, and a look-up finds it by any
    // spelling.
    let first = answer(&db, "get users select email order id limit 1", &[]);
    let id = first.rows[0].id;
    let email = text(&first.rows[0].values[0]).to_string();
    let shouted: String = email.chars().flat_map(char::to_uppercase).collect();
    let e = exec(
        &mut db,
        "put users {email: $1, n: 0}",
        &[Value::Text(shouted.clone())],
    )
    .unwrap_err();
    // ... and the value as that row holds it, not the spelling written.
    let stored = fennec_core::json::to_string(&Value::Text(email.clone()));
    assert!(
        e.to_string()
            .contains(&format!("document {id} holds {stored} already")),
        "{e}"
    );
    if email != shouted {
        let written = fennec_core::json::to_string(&Value::Text(shouted.clone()));
        assert!(!e.to_string().contains(&written), "{e}");
    }
    // A composite's parts as well.
    let pair = answer(&db, "get users select org, slug order id limit 1", &[]);
    let (org, slug) = (
        text(&pair.rows[0].values[0]).to_string(),
        text(&pair.rows[0].values[1]).to_string(),
    );
    let e = exec(
        &mut db,
        "put users {email: \"another@x\", org: $1, slug: $2, n: 0}",
        &[
            Value::Text(org.to_ascii_uppercase()),
            Value::Text(slug.to_ascii_uppercase()),
        ],
    )
    .unwrap_err();
    let parts = format!(
        "[{}, {}]",
        fennec_core::json::to_string(&Value::Text(org)),
        fennec_core::json::to_string(&Value::Text(slug))
    );
    assert!(e.to_string().contains(&parts), "{e}");
    let found = answer(
        &db,
        "get users where email = $1",
        &[Value::Text(shouted.clone())],
    );
    assert_eq!(ids(&found), vec![id]);
    // `if absent` passes over it, `else set` sets the row holding it.
    let n = exec(
        &mut db,
        "put users {email: $1, n: 0} if absent",
        &[Value::Text(shouted.clone())],
    )
    .unwrap();
    assert_eq!(n, Response::Affected(0));
    exec(
        &mut db,
        "put users {email: $1, n: 0} if absent else set {n: n + 1000}",
        &[Value::Text(shouted)],
    )
    .unwrap();
    let after = answer(
        &db,
        "get users select email, n where id = $1",
        &[Value::Int(id as i64)],
    );
    assert_eq!(
        after.rows[0].values[0],
        Value::Text(email),
        "kept as written"
    );
    assert_eq!(after.rows[0].values[1], Value::Int(1000));
    // An index made over values two rows hold under one fold is refused,
    // naming the value as the first wrote it.
    exec(&mut db, "create collection two (e text nocase)", &[]).unwrap();
    for e in ["Straße@x.com", "STRASSE@X.COM"] {
        exec(&mut db, "put two {e: $1}", &[Value::Text(e.into())]).unwrap();
    }
    let e = exec(&mut db, "create index on two (e) @unique", &[]).unwrap_err();
    assert!(e.to_string().contains("Straße@x.com"), "{e}");
}

#[test]
fn a_lookup_finds_a_nocase_child_by_its_fold() {
    let mut db = Database::new();
    let table = python();
    exec(&mut db, "create collection pa (email text, k int)", &[]).unwrap();
    exec(
        &mut db,
        "create collection ch (email text nocase @hash, n int)",
        &[],
    )
    .unwrap();
    exec(&mut db, "create collection pat (email text, k int)", &[]).unwrap();
    exec(
        &mut db,
        "create collection cht (email text @hash, n int)",
        &[],
    )
    .unwrap();
    let mut rng = Rng(99);
    let vocab = vocabulary(&mut rng, 30);
    for i in 0..300 {
        let w = pick(&mut rng, &vocab);
        let f = Value::Text(reference(&table, &w, CaseFold::Unicode));
        let n = Value::Int(i);
        // The parents hold their keys as written, folded in the twin.
        let (put, twin, key) = match i % 3 {
            0 => (
                "put pa {email: $1, k: $2}",
                "put pat {email: $1, k: $2}",
                "k",
            ),
            _ => (
                "put ch {email: $1, n: $2}",
                "put cht {email: $1, n: $2}",
                "n",
            ),
        };
        let _ = key;
        exec(&mut db, put, &[Value::Text(w), n.clone()]).unwrap();
        exec(&mut db, twin, &[f, n]).unwrap();
    }
    for (a, b) in [
        (
            "get pa lookup ch on email = email",
            "get pat lookup cht on email = email",
        ),
        (
            "get pa lookup ch on email = email required",
            "get pat lookup cht on email = email required",
        ),
        (
            "get pa lookup ch on email = email where n > 100 limit 2",
            "get pat lookup cht on email = email where n > 100 limit 2",
        ),
    ] {
        let x = answer(&db, a, &[]);
        let y = answer(&db, b, &[]);
        let kids = |rs: &ResultSet| -> Vec<Vec<DocId>> {
            rs.nested
                .as_ref()
                .expect("children")
                .groups
                .iter()
                .map(|g| g.iter().map(|r| r.id).collect())
                .collect()
        };
        assert_eq!(ids(&x), ids(&y), "{a}");
        assert_eq!(kids(&x), kids(&y), "{a}");
    }
}

#[test]
fn a_turkish_nocase_field_folds_its_is_as_turkish_does() {
    let table = python();
    let mut db = Database::new();
    exec(
        &mut db,
        "create collection tr (t text collate tr nocase @sorted, h text collate tr nocase @hash)",
        &[],
    )
    .unwrap();
    exec(
        &mut db,
        "create collection trt (t text collate tr @sorted, h text collate tr @hash)",
        &[],
    )
    .unwrap();
    let names = [
        "İstanbul",
        "istanbul",
        "ISTANBUL",
        "ıstanbul",
        "Istanbul",
        "IŞIK",
        "ışık",
        "işik",
        "İnce",
        "ince",
        "INCE",
        "ılık",
        "ILIK",
        "Çağla",
        "ÇAĞLA",
        "çağla",
        "Ömer",
        "ÖMER",
        "Şule",
        "şULE",
        "kız",
        "KIZ",
        "kiz",
        "KİZ",
        "Ilgaz",
        "ılgaz",
        "ILGAZ",
    ];
    let mut rng = Rng(5);
    for i in 0..400 {
        let w = names[(i * 7 + rng.below(3)) % names.len()];
        let f = reference(&table, w, CaseFold::Turkish);
        exec(&mut db, "put tr {t: $1, h: $1}", &[Value::Text(w.into())]).unwrap();
        exec(&mut db, "put trt {t: $1, h: $1}", &[Value::Text(f)]).unwrap();
    }
    let ask = |sql: &str, q: &str| {
        let a = answer(&db, &sql.replace("COLL", "tr"), &[Value::Text(q.into())]);
        let b = answer(
            &db,
            &sql.replace("COLL", "trt"),
            &[Value::Text(reference(&table, q, CaseFold::Turkish))],
        );
        assert_eq!(ids(&a), ids(&b), "{sql} {q}");
        a
    };
    for q in names {
        for f in ["t", "h"] {
            ask(&format!("get COLL where {f} = $1"), q);
            ask(
                &format!("get COLL where {f} >= $1 order {f}, id limit 50"),
                q,
            );
            ask(&format!("get COLL where {f} < $1 order {f} desc"), q);
        }
    }
    // `ISTANBUL` is `ıstanbul` to a Turkish reader, `İstanbul` is
    // `istanbul`, and the two are apart.
    let a = ask("get COLL where t = $1", "ISTANBUL");
    let b = ask("get COLL where h = $1", "istanbul");
    assert!(!a.rows.is_empty() && !b.rows.is_empty());
    assert!(ids(&a).iter().all(|i| !ids(&b).contains(i)));
    // In `tr`'s order, over the folds: `ılık` before `ince`.
    let all = answer(&db, "get tr select t order t", &[]);
    let order: Vec<String> = all
        .rows
        .iter()
        .map(|r| reference(&table, text(&r.values[0]), CaseFold::Turkish))
        .collect();
    let mut sorted = order.clone();
    sorted.sort_by(|x, y| Collation::Turkish.compare(x, y));
    assert_eq!(order, sorted);
}

#[test]
fn the_fold_survives_an_image_and_a_reopen() {
    let (db, vocab, _) = twins(400, 11);
    let mut back = Database::new();
    back.load(&db.snapshot()).unwrap();
    let mut rng = Rng(3);
    for q in probes(&mut rng, &vocab, 10) {
        for f in ["h", "s", "c"] {
            same_ids(
                &back,
                &format!("get COLL where {f} = $1"),
                &[Value::Text(q.clone())],
            );
        }
    }
    let schema = back.collection("nc").unwrap().schema.clone();
    assert!(schema.fields.iter().filter(|f| f.nocase).count() == 4);
}

/// A side of a comparison and the order its texts have: a `nocase` field's
/// folds, a collated one's sorts, and one that is both does each by its
/// language; what is worked out of a field has the field's.
fn sides() -> [(&'static str, TextOrder); 10] {
    let order = |coll, fold| TextOrder { coll, fold };
    let (tr, folds) = (Some(Collation::Turkish), Some(CaseFold::Unicode));
    [
        ("st", order(None, folds)),
        ("city", order(tr, None)),
        ("both", order(tr, Some(CaseFold::Turkish))),
        ("plain", TextOrder::BYTES),
        ("coalesce(st, '')", order(None, folds)),
        ("coalesce(city, st)", order(tr, folds)),
        ("coalesce(st, city)", order(tr, folds)),
        ("greatest(city, 'A')", order(tr, None)),
        ("case when n > 5 then plain else st end", order(None, folds)),
        ("lower(st)", TextOrder::BYTES),
    ]
}

/// `t` with each field it reads as `f` writes it.
fn fields(t: &str, f: impl Fn(&str) -> String) -> String {
    let mut out = String::new();
    for (i, part) in t.split('\'').enumerate() {
        if i % 2 == 1 {
            out.push_str(&format!("'{part}'"));
            continue;
        }
        let mut word = String::new();
        for c in part.chars().chain([' ']) {
            if c.is_ascii_alphanumeric() {
                word.push(c);
                continue;
            }
            match ["st", "city", "both", "plain", "n"].contains(&word.as_str()) {
                true => out.push_str(&f(&word)),
                false => out.push_str(&word),
            }
            word.clear();
            out.push(c);
        }
        out.pop();
    }
    out
}

/// Two sides compare by an order made of both: the fold of whichever has
/// one, the collation of whichever has one, the first's where both do. So `=`
/// answers the same both ways round, over a `nocase` field beside one with a
/// collation alone too, whose bytes decided where it stood first: `where
/// status = city` found a row `where city = status` did not. Asked of every
/// pair of sides, each way round, in every place one is worked out.
#[test]
fn two_sides_compare_by_the_fold_and_the_collation_either_has() {
    let mut db = Database::new();
    for sql in [
        "create collection u (name text)",
        "create collection o (st text nocase, city text collate tr, both text collate tr nocase, \
         plain text, n int, u int @hash, hit bool)",
        "create collection src (st text nocase, city text collate tr, \
         both text collate tr nocase, plain text, n int, r int)",
        "create collection seen (r int, t int)",
        "insert u [{name: 'x'}, {name: 'y'}]",
    ] {
        exec(&mut db, sql, &[]).unwrap();
    }
    let words = [
        "Paid", "paid", "PAID", "Çağan", "çağan", "Dal", "dal", "zar", "ILIK", "ılık", "ilik",
        "İnce", "ince",
    ];
    let mut rng = Rng(0x2D35_8DCC_AA6C_78A5);
    for n in 0..32i64 {
        let mut row = vec![Value::Int(n % 11), Value::Int(1 + n % 2)];
        for _ in 0..4 {
            row.push(match rng.below(12) {
                0 => Value::Null,
                _ => Value::Text(words[rng.below(words.len())].into()),
            });
        }
        let put = "insert o {n: $1, u: $2, st: $3, city: $4, both: $5, plain: $6}";
        exec(&mut db, put, &row).unwrap();
    }
    let all = rows(
        &db,
        "select id, n, st, city, both, plain from o order by id",
    );
    // Each side's own value, which is not what is asked here.
    let sides = sides();
    let mut held: Vec<Vec<Value>> = Vec::new();
    for (side, _) in &sides {
        let of = rows(&db, &format!("select id, {side} as v from o order by id"));
        held.push(of.into_iter().map(|mut r| r.pop().unwrap()).collect());
    }
    let passes = |op: &str, a: &Value, b: &Value, by: TextOrder| match (a, b) {
        (Value::Text(x), Value::Text(y)) => match (op, by.compare(x, y)) {
            ("=" | "<=" | ">=" | "in" | "like", o) if o.is_eq() => true,
            ("!=", o) => o.is_ne(),
            ("<" | "<=", o) => o.is_lt(),
            (">" | ">=", o) => o.is_gt(),
            _ => false,
        },
        (Value::Null, Value::Null) => ["=", "in"].contains(&op),
        _ => op == "!=",
    };
    let trues = |rs: Vec<Vec<Value>>| -> Vec<Value> {
        let holds = |v: &Value| matches!(v, Value::Bool(true)) || *v == Value::Int(1);
        let kept = rs.into_iter().filter(|r| holds(&r[1]));
        kept.map(|mut r| r.swap_remove(0)).collect()
    };
    let mut asked = 0;
    let mut bodies = Vec::new();
    for (i, (a, x)) in sides.iter().enumerate() {
        for (j, (b, y)) in sides.iter().enumerate() {
            let by = TextOrder {
                coll: x.coll.or(y.coll),
                fold: x.fold.or(y.fold),
            };
            for (k, op) in ["=", "!=", "<", "<=", ">", ">=", "in", "like"]
                .into_iter()
                .enumerate()
            {
                let t = match op {
                    "in" => format!("{a} in ('qq', {b})"),
                    "like" => format!("({a} is not null and {b} is not null and {a} like {b})"),
                    op => format!("{a} {op} {b}"),
                };
                let want: Vec<Value> = (0..all.len())
                    .filter(|&r| passes(op, &held[i][r], &held[j][r], by))
                    .map(|r| all[r][0].clone())
                    .collect();
                let place = |n: usize| -> String {
                    let joined = fields(&t, |f| format!("o.{f}"));
                    let largest = fields(&t, |f| format!("max({f})"));
                    match n {
                        0 => format!("select id, true as t from o where {t} order by id"),
                        1 => format!("select id, {t} as t from o order by id"),
                        2 => format!("select id, count(*) filter (where {t}) as t from o group by id order by id"),
                        3 => format!("select id, sum(case when {t} then 1 else 0 end) as t from o group by id order by id"),
                        4 => format!("select id, count(*) as t, st, city, both, plain, n from o group by id, st, city, both, plain, n having {t} order by id"),
                        5 => format!("select id, count(*) as t from o group by id having {largest} order by id"),
                        6 => format!("select id, {largest} as t from o group by id order by id"),
                        7 => format!("select id, {t} as t, count(*) as c from o group by id, t order by id"),
                        8 => format!("select o.id, {joined} as t from u join o on o.u = u.id order by o.id"),
                        9 => format!("select id, true as t from o where id in (select id from o where {t}) order by id"),
                        10 => format!("select id, true as t from o where id in (select max(id) from o group by id having max(case when {t} then 1 else 0 end) = 1) order by id"),
                        _ => format!("select id, true as t from o where not (not {t}) order by id"),
                    }
                };
                // Every place for `=`, three of them for the rest.
                let places: Vec<usize> = match op {
                    "=" => (0..12).collect(),
                    _ => vec![0, 1 + (i + j + k) % 11, 1 + (i * 3 + j + k * 5) % 11],
                };
                for n in places {
                    let sql = place(n);
                    assert_eq!(trues(rows(&db, &sql)), want, "{sql}");
                    asked += 1;
                }
                if !["=", "<", "in"].contains(&op) {
                    continue;
                }
                // An `order`'s key, and what a `set` writes.
                if !want.is_empty() {
                    let sql = format!(
                        "select id, true as t from o order by case when {t} then 0 else 1 end, id \
                         limit {}",
                        want.len()
                    );
                    assert_eq!(trues(rows(&db, &sql)), want, "{sql}");
                }
                exec(&mut db, &format!("set o {{hit: {t}}}"), &[]).unwrap();
                let hit = rows(&db, "select id, hit from o order by id");
                assert_eq!(trues(hit), want, "set o {{hit: {t}}}");
                asked += 2;
                bodies.push((fields(&t, |f| format!("new.{f}")), want));
            }
        }
    }
    assert_eq!(asked, 100 * (12 + 7 * 3 + 3 * 2));
    // In a statement bound to writes, whose condition reads the row and whose
    // body is handed its values.
    #[cfg(feature = "statements")]
    {
        fennec_ql::install();
        let names = ["r", "n", "st", "city", "both", "plain"];
        let row = |r: &Vec<Value>| {
            let of = names.iter().map(|n| n.to_string()).zip(r.iter().cloned());
            Value::object(of.collect()).unwrap()
        };
        let every = Value::List(all.iter().map(row).collect());
        let seen = |db: &mut Database, def: &str| {
            for sql in ["del seen", &format!("create or replace statement w {def}")] {
                exec(db, sql, &[]).unwrap_or_else(|e| panic!("{sql}: {e}"));
            }
            exec(db, "insert src $1", std::slice::from_ref(&every)).unwrap();
            rows(db, "select t, r from seen order by t, r")
        };
        for some in bodies.chunks(10) {
            let docs = some.iter().enumerate().map(|(k, (t, _))| {
                format!("{{r: new.r, t: case when {t} then {k} else 0 - 1 end}}")
            });
            let docs: Vec<String> = docs.collect();
            let def = format!(
                "after insert src scans as insert seen [{}]",
                docs.join(", ")
            );
            let got = seen(&mut db, &def);
            for (k, (t, want)) in some.iter().enumerate() {
                let of = got.iter().filter(|r| r[0] == Value::Int(k as i64));
                let of: Vec<Value> = of.map(|r| r[1].clone()).collect();
                assert_eq!(of, *want, "in a body: {t}");
            }
        }
        for (t, want) in bodies.iter().step_by(3) {
            let def = format!("after insert src where {t} scans as insert seen {{r: new.r, t: 0}}");
            let got = seen(&mut db, &def);
            let of: Vec<Value> = got.into_iter().map(|mut r| r.swap_remove(1)).collect();
            assert_eq!(of, *want, "a binding's condition: {t}");
        }
    }
}

/// The rows of `sql`, each its values.
fn rows(db: &Database, sql: &str) -> Vec<Vec<Value>> {
    values(&answer(db, sql, &[]))
}

/// What the finders of the first week's difference from PostgreSQL and
/// SQLite asked: over a `nocase` field a `where` folded, and the same
/// comparison in the list, in an aggregate or in `having` went by the
/// bytes, a `delete` of all but each group's last row taking one more.
#[test]
fn a_list_an_aggregate_and_having_compare_as_a_where_does() {
    let mut db = Database::new();
    let (b, n) = (Value::Bool, Value::Int);
    let text = |t: &str| Value::Text(t.into());
    exec(
        &mut db,
        "create collection o (status text nocase, total int)",
        &[],
    )
    .unwrap();
    exec(
        &mut db,
        "insert into o (id, status, total) values (1, 'Paid', 10), (2, 'paid', 20), \
         (3, 'open', 5), (4, null, 1)",
        &[],
    )
    .unwrap();
    for (sql, want) in [
        (
            "select count(*) from o where status = 'paid'",
            vec![vec![n(2)]],
        ),
        (
            "select count(*) filter (where status = 'paid') as n from o",
            vec![vec![n(2)]],
        ),
        (
            "select sum(case when status = 'paid' then total else 0 end) as n from o",
            vec![vec![n(30)]],
        ),
        (
            "select status = 'PAID' as k from o where id < 4 order by id",
            vec![vec![b(true)], vec![b(true)], vec![b(false)]],
        ),
        (
            "select status in ('PAID', 'x') as k, status like 'pa%' as l, status ~ 'PAI' as m \
             from o where id in (1, 3) order by id",
            vec![vec![b(true); 3], vec![b(false); 3]],
        ),
        (
            "select status, count(*) as n from o group by status having status = 'PAID'",
            vec![vec![text("Paid"), n(2)]],
        ),
        (
            "select status = 'PAID' as k, count(*) as n from o where status is not null \
             group by k order by k",
            vec![vec![b(false), n(1)], vec![b(true), n(2)]],
        ),
        (
            "select id from o where status is not null \
             order by case when status = 'paid' then 0 else 1 end, id desc limit 1",
            vec![vec![n(2)]],
        ),
    ] {
        assert_eq!(rows(&db, sql), want, "{sql}");
    }
    // Every row but the last of the paid: two of three, as PostgreSQL's
    // citext and SQLite's `collate nocase` take.
    exec(&mut db, "delete from o where id = 4", &[]).unwrap();
    let gone = exec(
        &mut db,
        "delete from o where id not in (select max(id) from o group by status \
         having status = 'PAID')",
        &[],
    )
    .unwrap();
    assert_eq!(gone, Response::Affected(2));
    assert_eq!(rows(&db, "select id from o"), [[n(2)]]);
}

/// The list of a `lookup` level compares its children's fields as they do,
/// and so does the list of a statement called with a value for one; two
/// fields, one of them `nocase`, compare in a list as they do in a `where`.
#[test]
fn a_levels_and_a_called_statements_lists_fold() {
    let mut db = Database::new();
    for sql in [
        "create collection u (name text)",
        "create collection o (user int @hash, status text nocase, word text, total int)",
        "insert into u (id, name) values (1, 'ann'), (2, 'bo')",
        "insert into o (user, status, word, total) values (1, 'Paid', 'PAID', 10), \
         (1, 'paid', 'x', 20), (1, 'open', 'Open', 5), (2, 'PAID', 'paid', 7)",
    ] {
        exec(&mut db, sql, &[]).unwrap();
    }
    let level = "get u select name lookup o on user = id select \
                 count(*) filter (where status = 'paid') as n, \
                 sum(case when coalesce(status, '') = 'PAID' then total else 0 end) as s";
    let kids = |sql: &str| -> Vec<Vec<Value>> {
        let rs = answer(&db, sql, &[]);
        let groups = &rs.nested.as_ref().expect("children").groups;
        groups.iter().map(|g| g[0].values.clone()).collect()
    };
    let n = Value::Int;
    assert_eq!(kids(level), [[n(2), n(30)], [n(1), n(7)]]);
    let kept = "get u select name lookup o on user = id select status, count(*) as n \
                group status having status = 'PAID'";
    assert_eq!(
        kids(kept).iter().map(|k| k[1].clone()).collect::<Vec<_>>(),
        [n(2), n(1)]
    );
    for test in ["status = word", "word = status", "word in (status, 'x')"] {
        let found = rows(&db, &format!("select count(*) from o where {test}"));
        let listed = rows(
            &db,
            &format!("select count(*) filter (where {test}) as n from o"),
        );
        assert_eq!(found, listed, "{test}");
        let want = if test.contains("'x'") { 4 } else { 3 };
        assert_eq!(found, [[n(want)]], "{test}");
    }
    #[cfg(feature = "statements")]
    {
        fennec_ql::install();
        for sql in [
            "create statement same($s text) public scans as get o select status = $s as same, \
             coalesce(word, status) = $s as said order id",
            "create statement paid($s text) public scans as get o select status, \
             count(*) as n group status having status = $s",
        ] {
            exec(&mut db, sql, &[]).unwrap();
        }
        let call = |db: &mut Database, sql: &str| match exec(db, sql, &[]).unwrap() {
            Response::Rows(r) => values(&r),
            other => panic!("{other:?}"),
        };
        // The second column answers `word`, and has `status`'s order: the
        // first of its values that has one, as the first side of an `=` does.
        let b = Value::Bool;
        assert_eq!(
            call(&mut db, "call same {s: 'pAID'}"),
            [
                [b(true), b(true)],
                [b(true), b(false)],
                [b(false), b(false)],
                [b(true), b(true)]
            ]
        );
        let paid = call(&mut db, "call paid {s: 'PAID'}");
        assert_eq!(paid, [[Value::Text("Paid".into()), n(3)]]);
    }
}

/// A constant beside the list an inner `get` answers compares as the list's
/// field does, whatever the inner `get` makes of it without changing it; a
/// field there by its own order alone.
#[test]
fn a_constant_beside_a_subquerys_list_folds_as_its_field_does() {
    let mut db = Database::new();
    for sql in [
        "create collection o (status text nocase, word text)",
        "insert into o (id, status, word) values (1, 'Paid', 'Paid'), (2, 'open', 'OPEN')",
    ] {
        exec(&mut db, sql, &[]).unwrap();
    }
    let ids = |sql: &str| ids(&answer(&db, sql, &[Value::Text("pAID".into())]));
    for list in [
        "select status from o",
        "select distinct status from o",
        "select status as s from o",
        "select max(status) from o",
        "select max(coalesce(status, 'a')) as m from o",
        "select status from o group by status",
        "select status from o order by id limit 1",
        "select coalesce(status, '') as s from o",
        "select first(status by id) as s from o",
    ] {
        for (test, want) in [
            (format!("'PAID' in ({list})"), &[1, 2][..]),
            (format!("$1 in ({list})"), &[1, 2]),
            (format!("not $1 in ({list})"), &[]),
            (format!("$1 not in ({list})"), &[]),
            (format!("coalesce($1, '') in ({list})"), &[1, 2]),
        ] {
            let sql = format!("select id from o where {test} order by id");
            assert_eq!(ids(&sql), want, "{sql}");
        }
    }
    for (test, want) in [
        ("$1 = (select max(status) from o)", &[1, 2][..]),
        ("status in (select word from o)", &[1, 2]),
        // A list that is a text of its own, or a plain field's.
        ("$1 in (select lower(status) as s from o)", &[]),
        ("'paid' in (select lower(status) as s from o)", &[1, 2]),
        ("$1 in (select word from o)", &[]),
        // A plain field on the left goes by its bytes, as its index does.
        ("word in (select status from o)", &[1]),
    ] {
        let sql = format!("select id from o where {test} order by id");
        assert_eq!(ids(&sql), want, "{sql}");
    }
    let gone = "delete from o where 'OPEN' not in (select status from o where id = 1)";
    assert_eq!(exec(&mut db, gone, &[]).unwrap(), Response::Affected(2));
}

/// A side worked out of a `nocase` field without changing it folds as the
/// field does, `||` and `lower` make plain texts, and an `in` list whose left
/// is a constant is an `=` with each of its items.
#[test]
fn what_is_worked_out_of_a_nocase_field_unchanged_folds() {
    let fresh = || {
        let mut db = Database::new();
        exec(
            &mut db,
            "create collection i (email text nocase, alt text nocase, name text)",
            &[],
        )
        .unwrap();
        exec(
            &mut db,
            "insert into i (id, email, alt, name) values (1, 'Ada@x.com', null, 'Ada@x.com'), \
             (2, 'bob@y.org', 'BOB@y.org', 'bob'), (3, 'ADA@X.com', 'z', 'cem')",
            &[],
        )
        .unwrap();
        db
    };
    let db = fresh();
    let found = |test: &str| ids(&answer(&db, &format!("get i where {test} order id"), &[]));
    for test in [
        "email = 'ada@x.com'",
        "coalesce(email, '') = 'ada@x.com'",
        "coalesce(email, alt) = 'ada@x.com'",
        "'ada@x.com' in (email, alt)",
        "not 'ada@x.com' not in (email, alt)",
        "case when id > 0 then email else name end = 'ADA@x.COM'",
        "case when id > 0 then email end in ('ADA@x.COM')",
        "greatest(email, 'aaa') = 'ada@x.com'",
        "least(email, 'zzz') = 'ada@x.com'",
        "coalesce(email, '') like 'ada@%'",
        "coalesce(email, '') ~ 'aDa@'",
    ] {
        assert_eq!(found(test), [1, 3], "{test}");
    }
    for (test, want) in [
        // A plain field among the items goes by its bytes beside a folded
        // one.
        ("'ada@x.com' in (name, alt)", &[][..]),
        ("'Ada@x.com' in (name, alt)", &[1]),
        ("'BOB@Y.ORG' in (name, alt)", &[2]),
        // A text made of the field is a plain one, which is how its bytes
        // are asked for.
        ("email || '' = 'Ada@x.com'", &[1]),
        ("coalesce(email || '', '') = 'Ada@x.com'", &[1]),
        ("lower(email) = 'ada@x.com'", &[1, 3]),
        ("lower(email) = 'Ada@x.com'", &[]),
    ] {
        assert_eq!(found(test), want, "{test}");
    }
    let n = Value::Int;
    for (sql, want) in [
        (
            "select count(distinct coalesce(email, '')) as n from i",
            vec![vec![n(2)]],
        ),
        (
            "select min(id) as id, count(*) as n from i group by coalesce(email, '') order by id",
            vec![vec![n(1), n(2)], vec![n(2), n(1)]],
        ),
        (
            "select id from i order by coalesce(email, ''), id desc",
            vec![vec![n(3)], vec![n(1)], vec![n(2)]],
        ),
        (
            "select count(distinct email || '') as n from i",
            vec![vec![n(3)]],
        ),
    ] {
        assert_eq!(rows(&db, sql), want, "{sql}");
    }
    // In what is written too: the row of `Ada@x.com` stays.
    let mut db = fresh();
    let gone = "delete from i where coalesce(email, '') <> 'ada@x.com'";
    assert_eq!(exec(&mut db, gone, &[]).unwrap(), Response::Affected(1));
    let mut db = fresh();
    let set = "update i set name = case when coalesce(email, '') = 'ada@x.com' then 'a' \
               else 'b' end, alt = greatest(alt, 'BOB@Y.ORA')";
    assert_eq!(exec(&mut db, set, &[]).unwrap(), Response::Affected(3));
    let text = |t: &str| Value::Text(t.into());
    assert_eq!(
        rows(&db, "select name, alt from i order by id"),
        [
            [text("a"), text("BOB@Y.ORA")],
            [text("b"), text("BOB@y.org")],
            [text("a"), text("z")],
        ]
    );
    // A path into a json field named as a row beside this one is read, `new`,
    // is that field's, with no fold of its own.
    for sql in [
        "create collection p (new json, status text nocase)",
        "put p {new: {status: 'Paid'}, status: 'Paid'}",
    ] {
        exec(&mut db, sql, &[]).unwrap();
    }
    for (test, want) in [("status", 1), ("new.status", 0)] {
        let sql = format!("select count(*) from p where coalesce({test}, '') = 'PAID'");
        assert_eq!(rows(&db, &sql), [[n(want)]], "{sql}");
    }
    // A program's own in `greatest`'s place answers over such a field too, and
    // in no other's: with `lower` replaced the two chose by the bytes.
    let own = |_: &[Value]| -> fennec_core::error::Result<Value> { Ok(Value::Text("own".into())) };
    let chosen = "select greatest(alt, 'BOB@Z') as g, least(alt, 'BOB@Z') as l from i where id = 2";
    let want = [[text("BOB@Z"), text("BOB@y.org")]];
    assert_eq!(rows(&db, chosen), want);
    db.registry_mut()
        .register_fn("Lower", std::sync::Arc::new(own))
        .unwrap();
    assert_eq!(
        rows(&db, "select lower(alt) as l from i where id = 2"),
        [[text("own")]]
    );
    assert_eq!(rows(&db, chosen), want);
    db.registry_mut()
        .register_fn("Greatest", std::sync::Arc::new(own))
        .unwrap();
    assert_eq!(
        rows(&db, "select greatest(alt, 'x') as g from i where id = 1"),
        [[text("own")]]
    );
}

/// The records a primary appends, as its feed would pass them on.
#[derive(Clone, Default)]
struct Tap(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl Sink for Tap {
    fn append(&mut self, _: &[u8]) -> Result<()> {
        Ok(())
    }
    fn record(&mut self, _: u64, bytes: &[u8]) -> Result<()> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(())
    }
    fn rewrite(&mut self, _: &[u8]) -> Result<()> {
        Ok(())
    }
}

#[test]
fn a_field_added_nocase_folds_on_the_primary_and_its_replica() {
    let tap = Tap::default();
    let mut primary = Database::with_sink(Box::new(tap.clone()));
    exec(&mut primary, "create collection users (n int)", &[]).unwrap();
    exec(&mut primary, "put users [{n: 1}, {n: 2}]", &[]).unwrap();
    // A field added with its index: the rows before it hold no value.
    exec(
        &mut primary,
        "alter collection users add field email text nocase @unique",
        &[],
    )
    .unwrap();
    let t = |s: &str| Value::Text(s.into());
    exec(
        &mut primary,
        "put users {n: 3, email: $1}",
        &[t("Straße@Example.com")],
    )
    .unwrap();
    let e = exec(
        &mut primary,
        "put users {n: 4, email: $1}",
        &[t("STRASSE@example.COM")],
    )
    .unwrap_err();
    assert!(matches!(e, Error::Duplicate(_)), "{e}");
    exec(
        &mut primary,
        "put users {n: 4, email: $1}",
        &[t("ömer@x.com")],
    )
    .unwrap();
    // Compacted, the documents are written again and the fold holds.
    exec(&mut primary, "compact", &[]).unwrap();

    let mut replica = Database::new();
    replica.follow(vec![(1, 0)]).unwrap();
    let records = tap.0.lock().unwrap().clone();
    replica.apply(&records).unwrap();
    for db in [&primary, &replica] {
        for (q, want) in [
            ("strasse@example.com", vec![3]),
            ("ÖMER@X.COM", vec![4]),
            ("nobody", vec![]),
        ] {
            let rs = answer(db, "get users select n where email = $1", &[t(q)]);
            let got: Vec<i64> = rs
                .rows
                .iter()
                .map(|r| match r.values[0] {
                    Value::Int(n) => n,
                    _ => -1,
                })
                .collect();
            assert_eq!(got, want, "{q}");
        }
    }
    assert!(replica.collection("users").unwrap().schema.fields[1].nocase);
}
