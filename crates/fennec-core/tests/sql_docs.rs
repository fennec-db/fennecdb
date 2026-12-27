//! site/content/docs/sql.html: its session, SQL and FennecQL in the page's
//! order, run as `redis_docs.rs` runs a page -- each `-- → x` the answer it
//! checks -- and each line of its tables held to the FennecQL beside it:
//! `<tr data-same>` the two parse to one statement, `<tr data-refused>` the
//! SQL is refused and the FennecQL parses, `<tr data-typed>` the SQL is refused
//! by the types declared and the FennecQL is not.

use fennec_core::query::{Expr, Statement};

const PAGE: &str = include_str!("../../../site/content/docs/sql.html");

#[test]
fn the_session_runs_and_answers_what_the_page_says() {
    let (statements, checked) = super::redis_docs::run_blocks(PAGE, &["fennecql", "sql"]);
    assert!(
        statements >= 11 && checked >= 10,
        "{statements} run, {checked} checked"
    );
}

/// Each `<tr data-<kind>>` row's `<code>`s, unescaped, in order.
fn rows(kind: &str) -> Vec<Vec<String>> {
    let open = format!("<tr data-{kind}>");
    let mut out = Vec::new();
    let mut rest = PAGE;
    while let Some(at) = rest.find(&open) {
        rest = &rest[at + open.len()..];
        let row = &rest[..rest.find("</tr>").expect("a row ends")];
        let codes = row
            .split("<code>")
            .skip(1)
            .map(|c| {
                c.split("</code>")
                    .next()
                    .unwrap()
                    .replace("&lt;", "<")
                    .replace("&gt;", ">")
                    .replace("&quot;", "\"")
                    .replace("&amp;", "&")
            })
            .collect();
        out.push(codes);
    }
    out
}

/// Each list `e` holds as FennecQL writes one, whatever SQL read it from.
fn unpaired(e: &mut Expr) {
    if let Expr::InSelect(_, sel) = e {
        sel.pairs = false;
        sel.filter.iter_mut().for_each(unpaired);
    }
    e.each_child_mut(&mut unpaired);
}

#[test]
fn each_spelling_is_the_fennecql_beside_it() {
    let same = rows("same");
    assert!(same.len() >= 25, "{} rows", same.len());
    for codes in same {
        let (sql, fennecql) = (&codes[0], &codes[1]);
        let mut a = fennec_ql::parse_one(sql).unwrap_or_else(|e| panic!("{sql}: {e}"));
        // A join read without flat rows carries its names, held to its
        // tables' fields, whether its list may be probed, and that the list is
        // a key SQL pairs, which FennecQL has no words for: set aside.
        match &mut a {
            Statement::Select(s) => {
                if s.flat.as_ref().is_some_and(|f| f.columns.is_empty()) {
                    s.flat = None;
                }
                s.filter.iter_mut().for_each(unpaired);
            }
            Statement::Update { filter, .. } | Statement::Delete { filter, .. } => {
                filter.iter_mut().for_each(unpaired);
            }
            _ => {}
        }
        let b = fennec_ql::parse_one(fennecql).unwrap_or_else(|e| panic!("{fennecql}: {e}"));
        assert_eq!(a, b, "{sql}");
    }
}

/// `<tr data-as>`: the SQL is the FennecQL's statement answered as SQL
/// answers it -- a join's `lookup` flat, pgvector's operator held to the
/// index's distance -- which no FennecQL text asks for.
#[test]
fn each_join_is_the_lookup_beside_it_answered_flat() {
    let rows = rows("as");
    assert!(rows.len() >= 4, "{} rows", rows.len());
    for codes in rows {
        let (sql, fennecql) = (&codes[0], &codes[1]);
        let Statement::Select(mut s) =
            fennec_ql::parse_one(sql).unwrap_or_else(|e| panic!("{sql}: {e}"))
        else {
            panic!("{sql}")
        };
        let asked =
            s.flat.take().is_some() || s.near.as_mut().and_then(|n| n.metric.take()).is_some();
        assert!(asked, "{sql}: neither flat nor pgvector's");
        let b = fennec_ql::parse_one(fennecql).unwrap_or_else(|e| panic!("{fennecql}: {e}"));
        assert_eq!(Statement::Select(s), b, "{sql}");
    }
}

/// `<tr data-typed>`: over the types its last cell tells of, the SQL is read and
/// refused before a row is, and what to write in its place is answered.
#[test]
fn each_refusal_by_the_types_declared_is_refused_and_what_to_write_is_not() {
    let rows = rows("typed");
    assert!(rows.len() >= 6, "{} rows", rows.len());
    fennec_ql::install();
    let made = |t: &str| {
        let mut db = fennec_core::engine::Database::new();
        let u = "create collection u (k text, name text, email text nocase @unique)";
        for text in [t, u] {
            db.execute(&fennec_ql::parse_one(text).unwrap()).unwrap();
        }
        db
    };
    let fields = "n int, paid bool, at timestamp";
    let db = made(&format!("create collection t ({fields}, email text)"));
    for codes in rows {
        let (sql, fennecql) = (&codes[0], &codes[1]);
        let read = |t: &str| fennec_ql::parse_one(t).unwrap_or_else(|e| panic!("{t}: {e}"));
        let said = db.kinds_held(&read(sql), &[]).expect_err(sql).to_string();
        assert!(said.contains(" is "), "{sql}: {said}");
        match fennecql.strip_suffix(", …)") {
            // How to declare the collection for the same text to be let by.
            Some(declared) => {
                let db = made(&format!("{declared}, {fields})"));
                assert_eq!(db.kinds_held(&read(sql), &[]), Ok(()), "{fennecql}");
            }
            None => assert_eq!(db.kinds_held(&read(fennecql), &[]), Ok(()), "{fennecql}"),
        }
    }
}

#[test]
fn each_refusal_is_refused_and_its_fennecql_is_not() {
    let refused = rows("refused");
    assert!(refused.len() >= 15, "{} rows", refused.len());
    for codes in refused {
        let sql = &codes[0];
        assert!(fennec_ql::parse(sql).is_err(), "{sql} parses");
        // The FennecQL to write, where the cell holds a statement rather
        // than a `/batch`.
        let fennecql = &codes[1];
        if !fennecql.starts_with('/') {
            fennec_ql::parse(fennecql).unwrap_or_else(|e| panic!("{fennecql}: {e}"));
        }
    }
}
