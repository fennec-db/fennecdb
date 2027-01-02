//! Texts that were read, without a word, as something other than what they
//! say: a value where a test stands, PostgreSQL's `#>>` as a comment, a
//! misspelt `unique` as part of a type, a date with no quotes as two
//! subtractions. Each is refused, saying what to write, or read as it says;
//! beside each the nearest text that keeps its reading, and a stored
//! definition's, which reads as it did when it was defined. Each text here
//! that an earlier parser read has its entry in `tools/fennecql_corpus.py`.

use crate::once::refused;
use fennec_core::prelude::*;
use fennec_ql::{parse, parse_exact, parse_one};

fn read(text: &str) -> Vec<Statement> {
    // As written too, which refuses and reads a text alike.
    parse_exact(text).unwrap_or_else(|e| panic!("{text}: {e}"));
    parse(text).unwrap_or_else(|e| panic!("{text}: {e}"))
}

/// The two texts are one statement.
fn alike(text: &str, other: &str) {
    assert_eq!(read(text), read(other), "{text}");
}

/// A database of three rows, and what is left of them after `text` is asked
/// to run: each refused text is refused whole, before its first statement.
fn rows_after(text: &str) -> usize {
    let mut db = Database::new();
    let mut run = |text: &str| -> fennec_core::error::Result<()> {
        for s in &parse(text)? {
            db.execute(s)?;
        }
        Ok(())
    };
    run("create collection docs (a int, b text, j json)").unwrap();
    run("insert docs {a: 1, b: 'x'}, {a: 2, b: 'y'}, {a: 3, b: 'z'}").unwrap();
    let _ = run(text);
    match db.query(&parse_one("get docs").unwrap(), &[]).unwrap() {
        Response::Rows(r) => r.rows.len(),
        r => panic!("{r:?}"),
    }
}

const ALONE: &str = "a value alone is no test: write `<a> = ";

/// The values a condition took for a test, each as its refusal writes it.
const VALUES: [(&str, &str); 11] = [
    ("\"z\"", "\"z\"`, or `z` where a field is meant"),
    ("'z'", "\"z\"`"),
    ("'a = 1'", "\"a = 1\"`"),
    ("0", "0`"),
    ("-2.5", "-2.5`"),
    ("('z')", "\"z\"`"),
    ("[1, 2]", "<value>`"),
    ("['x']", "<value>`"),
    ("{a: 1}", "<value>`"),
    ("a + 1", "<value>`"),
    ("$2", "$2`, or `$2 = true`"),
];

/// Every place a condition stands, `?` in each.
const PLACES: [&str; 19] = [
    "del t where ?",
    "del t where b = 1 or ?",
    "del t where ? or b = 1",
    "del t where b = 1 and ?",
    "del t where ? and b = 1",
    "del t where not ?",
    "del t where (b = 1 or ?) and c = 2",
    "set t {a: 1} where b = 1 or ?",
    "get t where ? select a",
    "get t select a, count(*) group a having ?",
    "get t select case when ? then 1 end as x",
    "get t select count(*) filter (where ?) as n",
    "get t select b = 1 or ? as x",
    "get t lookup u on t_id where ?",
    "get t lookup u on t_id select k, count(*) group k having ?",
    "get t where id in (get u where ? select t_id)",
    "select * from t join u on u.t_id = t.id where t.b = 1 or ?",
    "get t where exists (select 1 from u where u.t_id = t.id and ?)",
    "get t where exists (select 1 from u where ?)",
];

/// A value alone held for every row, `0`, `""` and `[]` aside, so the
/// English `or` was every row's: `where b = "y" or "z"` deleted a table.
#[test]
fn a_value_alone_is_no_test() {
    for place in PLACES {
        for (value, said) in VALUES {
            let text = place.replace('?', value);
            let (_, words) = refused(&text);
            assert!(
                words.starts_with(&format!("{ALONE}{said}; found ")),
                "{text}: {words}"
            );
        }
        // A field alone, whose type its schema knows, and a call; a
        // comparison; and what says it is a truth.
        for test in [
            "ready",
            "j.paid",
            "within(loc, $1)",
            "coalesce(ready, false)",
            "b = 'z'",
            "$2 = true",
            "a + 1 > 2",
            "b in ['y', 'z']",
            "b is null",
            "not ready",
            "true",
            "false",
            "null",
        ] {
            // An `exists` takes no test but of the collections it reads, and
            // a `having` none but of its groups.
            if !place.contains("exists") && !place.contains("having") {
                read(&place.replace('?', test));
            }
        }
    }
    for test in ["count(*) > 1", "a", "a = 'z' or count(*) = 1", "not a"] {
        read(&format!("get t select a, count(*) group a having {test}"));
    }
    // The words whole, placed past the value.
    let text = "del t where b = \"y\" or \"z\"";
    assert_eq!(
        refused(text),
        (
            text.len(),
            format!("{ALONE}\"z\"`, or `z` where a field is meant; found end of input")
        )
    );
    let text = "del t where $2 and b = 1";
    let (at, words) = refused(text);
    assert_eq!(Some(at), text.find("and"), "{words}");
    assert_eq!(words, format!("{ALONE}$2`, or `$2 = true`; found `and`"));
    // What a `near`, a `match` and a `rerank` are given is a value, and a
    // condition after it has its `where`.
    for (given, clause) in [
        ("match b 'x'", "a = 1"),
        ("near v [1, 0]", "a = 1"),
        ("near v $1", "a = 1"),
        ("match b 'x' rerank v $1", "a = 1"),
    ] {
        for word in ["and", "or"] {
            let (at, words) = refused(&format!("get t {given} {word} {clause}"));
            assert_eq!(at, "get t ".len() + given.len() + 1, "{given}: {words}");
            let says = format!("a condition goes in a `where`; found `{word}`");
            assert_eq!(words, says, "{given}");
        }
        read(&format!("get t {given} where {clause}"));
    }
    // Nothing of a text refused has run, a statement before it neither.
    for cond in ["b = 'y' or 'z'", "'a = 1'", "1", "a + 1"] {
        assert_eq!(rows_after(&format!("del docs where {cond}")), 3);
        let after = format!("del docs where a = 1; del docs where {cond}");
        assert_eq!(rows_after(&after), 3, "{after}");
    }
    assert_eq!(rows_after("del docs where b = 'y' or b = 'z'"), 1);
}

/// In a definition a parameter or a claim declared `bool` is a test, as a
/// row's `new.f` and an event's field are, and one of another type is a
/// value as anywhere.
#[cfg(feature = "statements")]
#[test]
fn a_definitions_bool_is_a_test() {
    let named = |ty: &str, cond: &str| {
        [
            format!("create statement s($a {ty}) check {cond} as get t select a"),
            format!("create statement s($a {ty}) as get t where {cond} select a"),
        ]
    };
    for cond in ["$a", "not $a", "$a and 1 = 1", "1 = 1 or $a"] {
        for text in named("bool", cond) {
            read(&text);
        }
        for ty in ["text", "int", "json", "[bool]"] {
            for text in named(ty, cond) {
                let (_, words) = refused(&text);
                assert!(
                    words.starts_with(&format!("{ALONE}<value>`, or declare it `bool`; found ")),
                    "{text}: {words}"
                );
            }
        }
    }
    let claimed = |ty: &str| {
        format!(
            "create statement s($n int) claims (sub text, admin {ty}) as get t where owner = \
             $jwt.sub or $jwt.admin select a"
        )
    };
    read(&claimed("bool"));
    let (_, words) = refused(&claimed("text"));
    assert!(words.contains("or declare it `bool`"), "{words}");
    // The English `or` in a guard answered everyone.
    let (_, words) = refused(
        "create statement s($role text) check $role = 'admin' or 'editor' as get t select a",
    );
    assert_eq!(words, format!("{ALONE}\"editor\"`; found `as`"));
    // A row's field and an event's are fields.
    read("create statement s after insert t where new.paid as insert u {a: 1}");
    read("create statement s after insert t as set u {a: 1} where id = new.u and new.paid");
    read("create statement s on hook h where event.livemode as insert t {a: 1}");
    let checked = |check: &str| {
        format!(
            "create statement s($id text from event.id, $live bool from event.livemode) on hook h \
             check {check} as insert t {{a: $id}}"
        )
    };
    read(&checked("$live"));
    for check in ["$id", "'x'"] {
        let (_, words) = refused(&checked(check));
        assert!(words.starts_with(ALONE), "{check}: {words}");
    }
    for on in ["after insert t", "on hook h"] {
        let text = format!("create statement s {on} where 'x' as insert u {{a: 1}}");
        let (_, words) = refused(&text);
        assert!(words.starts_with(ALONE), "{text}: {words}");
    }
}

/// Typed at the end of a line, a value may be the first half of a test: the
/// shell waits for the next line, which holds the other.
#[test]
fn a_value_at_a_lines_end_waits_for_the_next() {
    for (line, next) in [
        ("get t where 1", "= a"),
        ("get t where a = 1 or $2", "= true"),
        ("get t where not a + 1", "> 3"),
        ("get t select a order $1", "* a"),
        ("get t order by 1", "select a"),
        ("select count(*) from t limit 1", "group by a"),
    ] {
        let fennec_ql::Rest::Refused(r) = fennec_ql::reading(line).rest else {
            panic!("{line}: not refused")
        };
        assert!(r.end && !r.stands_alone(line), "{line}: {r:?}");
        read(&format!("{line}\n{next}"));
        // A `;` after it says there is no more.
        let fennec_ql::Rest::Refused(r) = fennec_ql::reading(&format!("{line};")).rest else {
            panic!("{line}: not refused")
        };
        assert!(r.stands_alone(&format!("{line};")), "{line}: {r:?}");
    }
}

/// A refusal at a line's end that says what it found there found the end,
/// and with a line more the first word of that line: one refusal, so it
/// stands, and the statement on the next line is read on its own. Taken for
/// another, it never stood, and that statement was dropped without a word.
#[test]
fn a_refusal_stands_whatever_the_next_line_begins_with() {
    use fennec_ql::{reading, Rest};
    let refusal = |text: &str| match reading(text).rest {
        Rest::Refused(r) => r,
        r => panic!("{text}: {r:?}"),
    };
    for line in [
        "del notes where 'a = 1'",
        "get notes where 0",
        "get notes where a = 1 or 'z'",
        "get notes order by 'a'",
        "get notes order by 1",
        "del notes order by 1",
        "select count(*) from notes limit 1",
        "create table u (email text uniqe)",
        // Refused so before, their next line taken with them.
        "insert into notes",
        "create collection u",
        "create table u",
        "create index on notes",
        "set notes",
        "del notes require",
    ] {
        let first = refusal(line);
        for next in ["insert notes {a: 2}", "del notes where a = 2", "get notes"] {
            let later = refusal(&format!("{line}\n{next}\n"));
            // SQL's `insert into notes select ..` is one statement.
            let one = line == "insert into notes" && next == "get notes";
            assert_eq!(first.stands(&later), !one, "{line}: {first:?} {later:?}");
        }
        // At the end of the text still, a line more may mend it; one that
        // is no matter of the end stands as it is.
        let noted = refusal(&format!("{line}\n-- a note\n"));
        assert_eq!(first.stands(&noted), !first.end, "{line}: {first:?}");
    }
    // What the next line's words were read into is another refusal.
    for (line, next) in [
        ("get t select a,", "b, 5"),
        ("get t where 1", "= a or 2 x"),
        ("get t where a = 1 or 'z'", "= b or 'z' x"),
    ] {
        assert!(!refusal(line).stands(&refusal(&format!("{line}\n{next}"))));
    }
}

/// A text the lexer refuses is refused from the statement it stands in, or
/// may go on with: what stands whole before it is read, where the lexer's
/// refusal took the whole text.
#[test]
fn a_statement_before_what_the_lexer_refuses_is_whole() {
    use fennec_ql::{reading, Rest};
    for (refused, says) in [
        ("insert t {at: 2026-01-01}", "is a subtraction here"),
        ("insert t {b: 'C:\\Users'}", "unknown escape `\\U`"),
        ("get t where b = 'ş\\d' and c = 'x'", "unknown escape `\\d`"),
        ("del t where (j #>> '{k}') = 'x'", "is read by a path"),
        ("get t where a = ?", "unexpected character `?`"),
        ("insert t {b: 'x", "unterminated string"),
    ] {
        for (before, whole) in [
            ("", 0),
            ("insert t {b: 'ş'}\n", 1),
            ("insert t {b: 'ş'}; get t;\n", 2),
        ] {
            let text = format!("{before}{refused}");
            let r = reading(&text);
            assert_eq!(r.whole.len(), whole, "{text}: {r:?}");
            assert!(r.whole.last().is_none_or(|w| w.1 == before.len()));
            let Rest::Refused(f) = r.rest else {
                panic!("{text}")
            };
            assert_eq!((f.at, f.begins), (before.len(), None), "{text}");
            assert!(f.error.to_string().contains(says), "{text}: {}", f.error);
            assert_eq!(f.error, parse(&text).unwrap_err(), "{text}");
        }
    }
    // What it refused may go on with the statement before it, or with the
    // clause it was in: never that statement run alone.
    for (text, at, begins) in [
        ("del t\nwhere at < 2026-01-01", 0, None),
        ("del t where j #>> '{k}' = 'x'", 0, Some(14)),
        ("del t\n?", 0, Some(6)),
        ("get t; del t; ? id = 3", 7, Some(14)),
        // The token refused begins before its place where a word runs into it.
        ("get t; del t where j#>>'{k}' = 'x'", 7, None),
        ("get t; del t where event.\"k\n", 7, None),
        ("get t;del t;?", 6, Some(12)),
        ("get t; del t?", 7, None),
        ("del t\nwher at < 2026-01-01", 0, Some(6)),
    ] {
        let Rest::Refused(f) = reading(text).rest else {
            panic!("{text}")
        };
        assert_eq!((f.at, f.begins), (at, begins), "{text}");
    }
    // Refused for something before it, a text is told that.
    let Rest::Refused(f) = reading("get t; get t limit \"x\"; insert t {at: 2026-01-01}").rest
    else {
        panic!()
    };
    assert_eq!(f.at, 7);
    assert!(f.error.to_string().contains("`limit` takes a whole number"));
}

/// A definition refused goes on to the end of its body, whatever it was
/// refused for: the lines after it are its own, where the shell ran them.
#[cfg(feature = "statements")]
#[test]
fn a_refused_definition_goes_on_to_its_end() {
    use fennec_ql::{reading, Body, Rest};
    let refusal = |text: &str| match reading(text).rest {
        Rest::Refused(r) => r,
        r => panic!("{text}: {r:?}"),
    };
    let body = |text: &str| refusal(text).body;
    let head = "create statement s($a int) public as begin\n  del t wher a = $a;\n";
    // The body has not begun, or its `begin` has no `end`.
    for text in [
        "create statement s()",
        "create or replace statement s($a int) clams (sub text)\n  check $a > 0",
        "create statement s after\n  insert t\n  where a",
        "create trigger g after insert,\n  update on t",
        "create trigger g instead of\n  delete on t",
        "create trigger g on t for\n  insert",
        "create event e on schedule every 1 hour do",
        "create function f() returns int as $$\ndeclare n int;",
        "create function f() returns int as $$\ndeclare n int;\nbegin\n  delete from t;",
        "create procedure p() begin\n  begin\n    delete from t;\n  end;\n  delete from t;",
        "create statement s() as claims (sub text) as",
        "create statement s() as claims (sub text) as begin\n  del t where a = 1;",
        "create statement s after insert t",
        "create statement s()\nbegin\n  del t where a = 1;",
        "create statement call() as begin\n  del t where a = 1;",
        "create procedure p()\nas",
        "create trigger g before\n  insert on t\n  begin delete from t;",
        // The word misspelt is the one it begins with, or its `begin`.
        "creat statement s() as begin\n  del t where a = 1;",
        "statement s() as",
        "create statement s() as bgein",
        "create statement s() as bgein\n  del t where a = 1;",
        "create statement s insert t where a = 1 as begin\n  del t where a = 1;",
        "get t;\ndel t\ncreat statement s() as begin\n  del t where a = 1;",
        head,
    ] {
        assert!(body(text).is_open(), "{text}");
    }
    // What is no `end` of the body: a `case`'s, a field's, and in a string,
    // a bracket or a comment.
    for more in [
        "del t where true;",
        "set t {b: case when a then 1 else 2 end} where true;",
        "get t select case when a then 1 else 2\n  end as b;",
        "get t select case when a then 1 end;",
        "get t order end;",
        "get t select start, end;",
        "get t select start,\n  end;",
        "get t where b = $end;",
        "get t where b > new.end;",
        "insert t {start: 1, end: 2};",
        "insert t {start: 1,\n  end: 2\n};",
        "get end;",
        "insert t {b: 'one\nend;\n'};",
        "get t select start, -- and\n  end;",
        "delete from t; end if;",
        "del t where true; -- end;",
        "del t where true; #end;",
        "del t where true # and it is the\n -- end;\n",
    ] {
        let text = format!("{head}  {more}");
        assert_eq!(body(&text), Body::Begun, "{text}");
        for end in [
            "end",
            "end;",
            "END ;\n",
            "end -- of it",
            "end;\ndel t;",
            "end\ndel t",
        ] {
            let text = format!("{head}  {more}\n{end}");
            assert_eq!(body(&text), Body::Whole, "{text}");
        }
    }
    // Ended on its own line, and with no `;` before its `end`.
    for text in [
        "create statement s() as begin del t wher a = 1; del t where b = 2 end",
        "create statement s() as begin del t wher a = 1 end;\ndel t",
        "create statement s() as begin del t wher a in (1, 2) end",
        "create statement s() as begin del t wher a = 'x' end",
        "create statement s() as begin get t wher a = 1 count end",
        "create statement s() as begin wher end",
        "create statement s() as begin end",
        // One statement is its whole body, whatever follows it.
        "create statement s() as del t wher a = 1",
        "create statement begin() as del t wher a = 1",
        "create statement s() as dle t",
        "create statement s() as (get t)",
        "create statement s() as\ndel t wher a = 1",
        "create statement s() clams (sub text) as\ndel t where true",
        "create statement s() del t",
        "create statement s() az del t",
        "create statement s()\ndel t",
        "statement s() as\ndel t where true",
        "create statement s after insert t\nset t {a: 1}",
        "create procedure p()\nas\ndelete from t",
        "create trigger g after insert on t for each row\ndelete from t",
        "create trigger g after insert on t for each row delete from t",
        "create event e on schedule every 1 hour do\n  delete from t;",
        "create or replace procedure p is\nbegin\n  delete from t;\nend p;",
        "create function f() returns int as $f$\nbegin\n  delete from t;\nend\n$f$ language plpgsql;",
        "create statement s() as nto begin\n  del t;\nend",
        "create procedure p() begin\n  case a when 1 then delete from t; end case;\nend;",
        "create function f() returns int as $$\nbegin\n  delete from t;\nend $$ language plpgsql;",
        // And no definition goes on.
        "del t wher a = 1",
        "create collection t (a int) begin",
        "get t select a as x begin",
    ] {
        assert_eq!(body(text), Body::Whole, "{text}");
    }
    // A text the lexer refuses is read so too, before its place and after.
    for (at, end) in [("2026-01-01", ""), ("?", "\nend"), ("'\\d'", "\nend;")] {
        let text =
            format!("create statement s() as begin\n  del t where at < {at};\n  del t;{end}");
        let open = body(&text) == Body::Begun;
        assert_eq!(open, end.is_empty(), "{text}");
    }
    // A head refused before its `as`, and then another statement.
    let broken = "create statement s on hook h where event.\"k";
    for text in [
        broken,
        "create statement s($a int) clams (sub text)",
        "create trigger g after insert on t for each row execute function f();",
        "create function f() returns int as 'delete from t' language sql;",
        "create function f() returns int as $f$ delete from t; $f$ language sql;",
    ] {
        let text = format!("{text}\n");
        assert_eq!(body(&text), Body::Open, "{text}");
        let next = format!("{text}get t\n");
        assert_eq!(body(&next), Body::Missing, "{text}");
        assert!(refusal(&text).stands(&refusal(&next)), "{text}");
        assert_eq!(body(&format!("{text}as get t\n")), Body::Whole, "{text}");
        let begun = format!("{text}as begin\nget t;\n");
        assert_eq!(body(&begun), Body::Begun, "{begun}");
    }
    // It stands once its end is read, and one with none never does.
    let line = |text: &str| refusal(text).stands(&refusal(&format!("{text}\ndel t;\n")));
    assert!(!line(head) && !line("create statement s()"));
    for text in [
        &format!("{head}end;"),
        "create statement s()\ndel t",
        "create statement s() as dle t",
        "create trigger g after insert on t for each row delete from t",
        "create trigger g after insert on t for each row execute function f();",
    ] {
        assert!(line(text), "{text}");
        // Typed, with no next line to ask, its body is waited for too.
        let whole = body(text) == Body::Whole;
        assert_eq!(refusal(text).stands_alone(text), whole, "{text}");
    }
    assert!(!refusal(head).stands_alone(head));
    // Inside its `begin`, a line with no `end` of its own is not read.
    for (text, more, on) in [
        (head, "  del t where true;\n", true),
        (head, "  insert t {start: 1, end: 2}; -- end;\n", true),
        (head, "  get t order end;\n", false),
        (head, "End;\n", false),
        ("create statement s()", "  clams (sub text)\n", false),
        ("create statement s() as dle", "  t\n", false),
        ("create statement s() az del t", "  where a = 1\n", false),
    ] {
        assert_eq!(refusal(text).goes_on(more), on, "{text}{more}");
    }
}

/// `#` begins a comment, and PostgreSQL's `#>`, `#>>` and `#-` began one too:
/// `del docs where j #>> '{k}' = 'x'` was `del docs where j`, every row that
/// has a `j`, and `update t set j = j #- '{k}' where id = 1` wrote them all.
#[test]
fn a_hash_arrow_is_no_comment() {
    for op in ["#>>", "#>", "#-"] {
        for text in [
            format!("del docs where j {op} '{{k}}' = 'x'"),
            format!("del docs where j{op}'{{k}}' = 'x'"),
            format!("get docs select a {op} '{{k}}'"),
        ] {
            let (at, words) = refused(&text);
            assert_eq!(Some(at), text.find('#'), "{text}: {words}");
            assert!(
                words.starts_with("a json field's member is read by a path: `meta.source`, not ")
                    && words.contains("`meta#>>'{source}'`"),
                "{text}: {words}"
            );
        }
    }
    assert_eq!(rows_after("del docs where a #>> '1' = 'x'"), 3);
    assert_eq!(rows_after("del docs where a #- '{k}' = '{}'"), 3);
    for path in [
        "$1",
        "\"{k}\"",
        "  '{k}'",
        "\t$path",
        "array['k']",
        "ARRAY['k', 'l']",
    ] {
        for text in [
            format!("update t set j = j #-{path} where id = 1"),
            format!("get t where (j #- {path}) = 1"),
        ] {
            let (at, words) = refused(&text);
            assert_eq!(Some(at), text.find('#'), "{text}: {words}");
        }
    }
    // Any other `#` begins its comment, and pgvector's `<#>` is no `#`.
    alike("get docs where a = 1 # the first", "get docs where a = 1");
    alike(
        "get docs # > 1\n where a = 1 ## > x",
        "get docs where a = 1",
    );
    alike("get docs where b = '#>'", "get docs where b = \"#>\"");
    // A `#-` before anything but a path is the comment it looks like: a rule
    // under a heading, a note of a list.
    for note in [
        "#-----",
        "#- the first",
        "#-",
        "#- ",
        "#-- 'x'",
        "#- - $1",
        "#-1",
    ] {
        alike(
            &format!("get docs {note}\n where a = 1"),
            "get docs where a = 1",
        );
    }
    read("select id from t order by v <#> '[1, 0]' limit 2");
    // The shell reads on to the end of the statement either way, and the
    // refusal stands.
    let mut gate = fennec_ql::lexer::Unclosed::default();
    gate.feed("get docs where (j #>> '{k}'");
    assert!(gate.is_open());
    gate.feed(" = 'x')\n");
    assert!(!gate.is_open());
    for (text, open) in [
        ("get docs where (j #- '{k}'", true),
        ("get docs where (j #-  $1)", false),
        ("get docs where a = 1 #- it's (a note", false),
        ("get docs #- 'a text", true),
    ] {
        let mut gate = fennec_ql::lexer::Unclosed::default();
        gate.feed(text);
        assert_eq!(gate.is_open(), open, "{text}");
    }
}

/// PostgreSQL's `#` between two values is its XOR, and began a comment here:
/// `where flags # 4 = 0` was `where flags`, and an update by it every row's.
/// Refused is an operand of numbers and `$n` alone, after a value of the row,
/// that an expression or a statement goes on after.
#[test]
fn a_hash_before_a_number_an_expression_goes_on_after_is_no_comment() {
    for text in [
        "del docs where flags # 4 = 0",
        "update t set flags = flags # 4 where id = 1",
        "update t set flags = flags # 4, name = 'x' where id = 1",
        "select id, flags # 4, a from t",
        "get t where flags#4=0",
        "get t where flags\t#\t$1 <> 0",
        "get t where şifre # 4 == 0",
        "get t where t.flags # 4 >= 0",
        "get t where (flags # 4) = 0",
        "update t set flags = ((flags # 4))\nwhere id = 1",
        "get t where (flags + 1) # 4 > 0",
        "get t where abs(flags) # 4 != 0",
        "get t where flags # 4 and id = 1",
        "get t where flags # 4 OR id > 1",
        "del t where flags # 4 order id limit 1",
        "del t where flags # 4 LIMIT 1",
        "del t where flags # 4 Returning *",
        "select a from t where flags # 4 offset 5",
        "select id from t order by flags # 4 desc limit 10",
        "select id from t order by flags # 4 asc, a limit 10",
        "select id from t group by flags # 4 having count(*) > 1",
        "delete from t where a and flags # 4 group by b",
        "delete from t where flags # (1 << 2) = 0",
        "update t set flags = flags # (1 << 2) where id = 1",
        "update t set flags = flags # (4) where id = 1",
        "get t where flags # ((4)) = 0",
        "get t where flags # -1 = 0",
        "get t where flags # - 1 = 0",
        "get t where flags # ~4 = 0",
        "get t where flags # +4 = 0",
        "get t where flags # '4' = 0",
        "get t where flags # 1.5 = 0",
        "get t where flags # 4 & 1 = 0",
        "get t where flags # 4 | $2 = 0",
        "get t where flags # 4 >> 1 = 0",
        "get t where flags # 4 in (1, 2)",
        "get t where flags # 4 not in (1, 2)",
        "get t where flags # 4 is null",
        "get t where flags # 4 is not null",
        "get t where flags # 4 is distinct from 3",
        "get t where flags # 4 between 1 and 2",
        "get t where flags # 4 like 'x y'",
        "get t where flags # 4 not like 'x'",
        "get t where flags # 4 = a",
        "get t where flags # 4 = -a and b = 1",
        "get t where flags # 4 = power(2, 3)",
        "get t where flags # 4 = (select max(a) from u)",
        "get t where flags # 4 <> \"x\"",
        "get t where flags # 4 =\n 0",
        // After a number or a parameter, before a word no comment says there.
        "update t set flags = $1 # 4 where id = 1",
        "update t set flags = 8 # (4) where id = 1",
        "update t set flags = ($1 # 4) where id = 1",
        "del t where flags = $1 # 4 and id = 2",
        "del t where flags = $1 # 4 or id = 2",
        "del t where flags = $1 # 4 limit 1",
        "get t where flags = $1 # 4 order by id",
    ] {
        let (at, words) = refused(text);
        assert_eq!(Some(at), text.chars().position(|c| c == '#'), "{text}");
        assert_eq!(
            words,
            "`#` begins a comment, and the rest of this line would be one: there is no XOR, and \
             such a comment goes on a line of its own",
            "{text}"
        );
    }
    assert_eq!(rows_after("del docs where a # 4 = 0"), 3);
    assert_eq!(rows_after("delete from docs where a # (1 << 2) = 0"), 3);
}

/// What a comment holds past its `#`, as people write them after a line's
/// value: a word first, whatever it says, or a number with nothing an
/// expression says after it.
const NOTES: [&str; 62] = [
    "# the first",
    "# and it is the last",
    "# and b = 1",
    "# order by b",
    "# yes, all of them",
    "# important!",
    "# note: b = 1",
    "# TODO(ada): page this",
    "# TODO(ada): staff too",
    "# customers and staff",
    "# EUR and more",
    "# owner = the user",
    "# draft | sent | paid",
    "# price * qty",
    "# created_at + 30 days",
    "# lower(name)",
    "# now() when made",
    "# page (the first)",
    "# read/write",
    "# b - the other",
    "# b -> c",
    "# user::id",
    "# orders[0]",
    "# newest, then oldest",
    "# in (1, 2)",
    "# b is null",
    "# or a = 1",
    "# \"a\" = b",
    "# `a` = b",
    "# 'x' = b",
    "# (b = 1)",
    // Two columns, told on the page on SQL.
    "# mask = 0",
    "# t.mask != 0",
    "# mask",
    // A number, and no expression.
    "# 1234",
    "# $1",
    "# -1",
    "# (4)",
    "# 4 of them",
    "# 4th = last",
    "# 50kg = 1",
    "# 50% of them",
    "# 5 % off",
    "# 1.5 MB",
    "# 24/7",
    "# 1-5",
    "# 1 - 5",
    "# 1..5",
    "# 1 to 5",
    "# 1) first",
    "# 1: first",
    "# 1. first",
    "# 1; first",
    "# 2026-12-27: was 50",
    "# 4 + 1 = 5",
    "# 1 => paid",
    "# 100 = the minimum",
    "# 1 is paid",
    "# 4 in all",
    "# 4 and more",
    "# 4 or 5",
    "# 1 and 2 = both of them",
];

/// An ordinary comment is one after a value too, and what follows a constant
/// is about it, `status = 1 # 1 = paid`: refused where an XOR could stand, a
/// policy and a schema file that opened did not.
#[test]
fn an_ordinary_comment_stays_one() {
    let others = [
        "#",
        "##",
        "## 4 = 0",
        "# > 1",
        "# >= 0",
        "# #123",
        "# ----- the rest",
        "# 1 =! 2",
    ];
    for note in NOTES.iter().chain(&others) {
        for text in [
            // After a value of the row, a constant's end and a word's.
            format!("get docs where paid {note}\n and a = 1 limit 2"),
            format!("get docs where paid {note}\r\n and a = 1 limit 2"),
            format!("get docs where paid and a = 1 {note}\n limit 2"),
            format!("get docs where {note}\n paid and a = 1 limit 2"),
            format!("get docs where paid and {note}\n a = 1 limit 2"),
            format!("get docs where paid and a = 1 limit 2 {note}"),
        ] {
            alike(&text, "get docs where paid and a = 1 limit 2");
        }
    }
    // Beside a constant or a list of them, what it means.
    for note in [
        "# 1 = paid",
        "# 1 = paid, 2 = shipped",
        "# 1, 2 and 3",
        "# 1, 2, 3",
        "# 4 = 0",
    ] {
        for (text, same) in [
            ("get t where s = 1 ?\n limit 2", "get t where s = 1 limit 2"),
            (
                "get t where s = 'x' ?\n limit 2",
                "get t where s = 'x' limit 2",
            ),
            (
                "get t where s = true ?\n limit 2",
                "get t where s = true limit 2",
            ),
            (
                "get t where s = $1 ?\n limit 2",
                "get t where s = $1 limit 2",
            ),
            (
                "get t where s in (1, 2) ?\n limit 2",
                "get t where s in (1, 2) limit 2",
            ),
            (
                "get t where s in [1, 2] ?\n limit 2",
                "get t where s in [1, 2] limit 2",
            ),
            (
                "get t where s in (\n1,\n2) ?\n limit 2",
                "get t where s in (1, 2) limit 2",
            ),
            (
                "insert into t (s) values (1) ?\n, (2)",
                "insert into t (s) values (1), (2)",
            ),
            (
                "get t order a desc ?\n limit 2",
                "get t order a desc limit 2",
            ),
            ("get t limit 100 ?", "get t limit 100"),
            ("get t limit $1 offset 100 ?", "get t limit $1 offset 100"),
        ] {
            alike(&text.replace('?', note), same);
        }
    }
    for note in [
        "# 100, as the page shows",
        "# 100 order lines",
        "# 1 and b = 2",
    ] {
        alike(&format!("get t limit 100 {note}"), "get t limit 100");
        alike(
            &format!("get t limit $1 {note}\n offset 10 {note}"),
            "get t limit $1 offset 10",
        );
    }
    for text in [
        "get docs where a = 1\n# 4 = 0\n limit 2",
        "get docs where a = 1\n  # b = 0\n limit 2",
        "# b = 0\nget docs where a = 1 limit 2",
        "get docs where a = # 4 = 0\n 1 limit 2",
        "get docs where a = 1 -- # 4 = 0\n limit 2",
    ] {
        alike(text, "get docs where a = 1 limit 2");
    }
    alike(
        "get docs where a in [1, # 4,\n 2]",
        "get docs where a in [1, 2]",
    );
    alike(
        "get docs where b = 'a # 4 = 0'",
        "get docs where b = \"a # 4 = 0\"",
    );
}

/// A schema's lines say what each field holds, `status int # 0 = new, 1 =
/// paid`: no comment there is an XOR, in a file `fennec types` reads, a
/// description's FennecQL and a statement alike.
#[test]
fn a_comment_in_a_schema_stays_one() {
    let numbers = [
        "# 0 = new, 1 = paid, 2 = shipped",
        "# 1, 2 or 3",
        "# 4 = 0",
        "# 1 = yes",
        "# (4) = 0",
    ];
    for note in NOTES.iter().chain(&numbers) {
        for (file, same) in [
            (
                "create collection orders (\n  s int ?\n, t text @hash ?\n) ?\n",
                "create collection orders (s int, t text @hash)",
            ),
            (
                "create collection a (n int);\ncreate collection b (\n  v vector<3> ?\n);",
                "create collection a (n int); create collection b (v vector<3>)",
            ),
        ] {
            let file = file.replace('?', note);
            let read = fennec_ql::schema_text(&file).unwrap_or_else(|e| panic!("{file}: {e}"));
            assert_eq!(read, fennec_ql::schema_text(same).unwrap(), "{file}");
        }
        for (text, same) in [
            (
                "CREATE TABLE t (\n  id serial primary key,\n  s int ?\n)",
                "create table t (id serial primary key, s int)",
            ),
            (
                "alter collection t add field s int ?\n",
                "alter collection t add field s int",
            ),
            ("create index on t (s) ? \n", "create index on t (s)"),
            (
                "CREATE UNIQUE INDEX t_s ON t (s) ?",
                "create unique index t_s on t (s)",
            ),
        ] {
            alike(&text.replace('?', note), same);
        }
    }
    // Past its `;`, a statement of its own.
    let text = "create collection a (s int # 4 = 0\n); del a where s # 4 = 0";
    assert_eq!(Some(refused(text).0), text.rfind('#'));
}

/// A column's type is the words before its rules, and only a type's: read
/// as SQLite reads any declaration, a misspelt `unique` was a part of the
/// type, and the rule was lost while the answer said `created`.
#[test]
fn a_columns_type_is_a_types_words() {
    let of = |column: &str| format!("create table t (a int, {column})");
    for (column, ty) in [
        ("email text uniqe", "text uniqe"),
        ("code text primry key", "text primry key"),
        ("code text key", "text key"),
        ("n int nto null", "int nto"),
        ("n int reference b(id)", "int reference b"),
        ("n int chekc (n > 0)", "int chekc"),
        ("n int defualt (5)", "int defualt"),
        ("email text nocase", "text nocase"),
        ("n int hidden", "int hidden"),
        ("n int banana split", "int banana split"),
        (
            "n timestamp on update current_timestamp",
            "timestamp on update current_timestamp",
        ),
        ("n interval day", "interval day"),
        ("n banana serial", "banana serial"),
        ("n text comment", "text comment"),
    ] {
        assert_eq!(
            refused(&of(column)).1,
            format!(
                "`{ty}` is no type here: `int`, `float`, `text`, `bool`, `timestamp`, `bytea`, \
                 `jsonb`, `vector(n)`, an array `text[]`, and after it `not null`, `unique`, \
                 `primary key`"
            ),
            "{column}"
        );
    }
    // MySQL's words after a decimal leave it what it is.
    assert!(refused(&of("price decimal(10, 2) unsigned not null"))
        .1
        .starts_with("`decimal unsigned`: fennecdb has no decimal"));
    // A computed column, SQLite's and MySQL's short form of the one refused
    // as `generated always as (a * 2) stored`.
    for column in [
        "n int as (a * 2) stored",
        "n int as (a * 2) virtual",
        "n int as (a * 2)",
        "n int not null as (a * 2)",
        "n int generated always as (a * 2) stored",
    ] {
        assert!(
            refused(&of(column))
                .1
                .starts_with("a field holds its type, `not null`"),
            "{column}"
        );
    }
    let numbers = "a type's parentheses hold numbers, a vector's its dimension alone: \
                   `varchar(80)`, `vector(3)`, `halfvec(3)`";
    for column in [
        "v vector(3, f16)",
        "v vector(3, 5)",
        "v vector(foo 3 bar)",
        "v halfvec(3, 3)",
        "v sparsevec(9, 1)",
        "n int(banana, split)",
        "n text((1))",
        "n varchar(80 bytes)",
    ] {
        assert_eq!(refused(&of(column)).1, numbers, "{column}");
    }
    // One word is read as a SQLite file's column of it imports, and several
    // where each is a type's.
    for (column, same) in [
        ("n tinyint", "n int"),
        ("n int unsigned", "n int"),
        ("n bigint(20) unsigned zerofill not null", "n int not null"),
        ("n unsigned big int", "n int"),
        ("n double precision", "n float"),
        ("n float unsigned", "n float"),
        ("n varying character(255)", "n text"),
        ("n national character varying(80)", "n text"),
        ("n long varchar", "n text"),
        ("n varchar(80) binary", "n text"),
        ("n nchar varying(80)", "n text"),
        ("n character large object", "n text"),
        // SQL Server's and Oracle's lengths.
        ("n nvarchar(max)", "n text"),
        ("n varchar2(80 byte)", "n text"),
        ("n varchar(80 CHAR) not null", "n text not null"),
        ("n mediumtext", "n text"),
        ("n datetime(6)", "n timestamp"),
        ("n timestamp(3) with time zone", "n timestamp"),
        ("n nvarchar(30) collate nocase", "n citext"),
        ("n float(24)", "n float"),
        ("v vector(3)", "v vector<3>"),
        ("v halfvec(3)", "v vector<3, f16>"),
        ("v sparsevec(9)", "v sparse<9>"),
        ("n integer array", "n int[]"),
        ("n int[3]", "n int[]"),
    ] {
        alike(&of(column), &of(same));
    }
    read("create table t (id bigserial primary key, n int)");
    read("create table t (id int generated by default as identity primary key, n int)");
    // SQL Server's `identity`, which counts from 1 by 1 unless told, as a
    // row's `id` does; no other column counts, and no other count is kept.
    let plain = "create table t (id int primary key, a int)";
    for identity in [
        "int identity(1,1) primary key",
        "int IDENTITY (1, 1) not null primary key",
        "bigint not null identity primary key",
        "int primary key identity(1, 1)",
    ] {
        alike(&format!("create table t (id {identity}, a int)"), plain);
    }
    for (columns, says) in [
        (
            "id int identity(100, 5) primary key, a int",
            "an `id` counts from 1 by 1: `identity(1, 1)`",
        ),
        (
            "id int identity(1, 5) primary key, a int",
            "an `id` counts from 1 by 1: `identity(1, 1)`",
        ),
        (
            "a int identity(1, 1), b int",
            "a sequence counts a row's `id` alone: a column `id`, the primary key, is it",
        ),
        // MySQL's `char byte` is its `binary`: bytes, and no text.
        ("a char(1) byte", "`char byte` is no type here"),
    ] {
        let (_, words) = refused(&format!("create table t ({columns})"));
        assert!(words.starts_with(says), "{columns}: {words}");
    }
}

/// `2026-01-01` with no quotes was 2024, two seconds into 1970.
#[test]
fn a_date_with_no_quotes_is_refused() {
    for (head, date, tail) in [
        ("put t {at: ", "2026-01-01", "}"),
        ("get t where at >= ", "2026-01-31", " and a = 1"),
        ("get t where at > ", "1999-12-31", "T10:00"),
        ("set t {n: 1 + ", "2026-01-01", "}"),
        ("get t where n in [", "2026-01-01", ", 5]"),
    ] {
        let text = format!("{head}{date}{tail}");
        assert_eq!(
            refused(&text),
            (
                head.len(),
                format!("`{date}` is a subtraction here: a date is written in quotes, '{date}'")
            ),
            "{text}"
        );
        read(&format!(
            "{head}'{date}'{}",
            tail.trim_start_matches("T10:00")
        ));
    }
    // A subtraction says so by its spaces, and any other shape is one.
    alike("put t {n: 2026 - 1 - 1}", "put t {n: 2026-1-1}");
    for n in [
        "2026-01",
        "2026-1-01",
        "12026-01-01",
        "2026-01-011",
        "-2026-01-01",
        "x-01-01",
    ] {
        read(&format!("set t {{n: {n}}}"));
    }
}

/// A letter after a `\` in double quotes is JSON's escape, or none: read as
/// the letter, what `json.dumps` wrote for `é` was stored as `u00e9`, and
/// `C:\Users` lost its `\`.
#[test]
fn an_escape_is_jsons_or_refused() {
    let text = |t: &str| {
        // As a json object's too.
        read(&format!("put t {{a: {{b: \"{t}\"}}}}"));
        let Statement::Put { docs, .. } = parse_one(&format!("put t {{a: \"{t}\"}}")).unwrap()
        else {
            panic!("{t}")
        };
        match &docs[0][0].1 {
            Expr::Lit(Value::Text(s)) => s.clone(),
            v => panic!("{t}: {v:?}"),
        }
    };
    for (escaped, says) in [
        (r"caf\u00e9", "café"),
        (r"\u011f\u00FC", "ğü"),
        (r"\ud83e\udd8a.", "🦊."),
        (r"\uD83E\uDD8A", "🦊"),
        // Half a pair is no character, and the one after it reads on.
        (r"\ud83ea", "\u{FFFD}a"),
        (r"\ud83e\u0041", "\u{FFFD}A"),
        (r"\udd8a\ud83e", "\u{FFFD}\u{FFFD}"),
        (r"\n\t\r\0", "\n\t\r\0"),
        (r"x\by\f", "x\u{8}y\u{c}"),
        (r"\u0000\u001f", "\0\u{1f}"),
        // A mark after one is the mark, as it was, but for a pattern's two.
        (r#"\"\/\-\.\'"#, "\"/-.'"),
        (r"C:\\Users\\new", r"C:\Users\new"),
    ] {
        assert_eq!(text(escaped), says, "{escaped}");
        // As JSON reads the same text, where it reads it.
        if let Ok(Value::Text(json)) = fennec_core::json::parse(&format!("\"{escaped}\"")) {
            assert_eq!(json, says, "{escaped}");
        }
    }
    for (escaped, letter) in [
        (r"C:\Users", 'U'),
        (r"\d+", 'd'),
        (r"\1", '1'),
        (r"\é", 'é'),
        (r"\x41", 'x'),
        (r"\v", 'v'),
        (r"\u12", 'u'),
        (r"\u00g9", 'u'),
        (r"\u{e9}", 'u'),
        (r"\u+0e9", 'u'),
        (r"\u", 'u'),
    ] {
        for (head, tail, hint) in [
            ("put t {a: 'x ", "'}", SINGLE),
            ("put t {a: {b: \"ş", "\"}}", ""),
        ] {
            let text = format!("{head}{escaped}{tail}");
            let at = head.chars().count() + escaped.chars().position(|c| c == '\\').unwrap();
            assert_eq!(refused(&text), (at, unknown(letter, hint)), "{text}");
        }
    }
}

/// What an escape no text holds is refused with, `hint` after it.
fn unknown(letter: char, hint: &str) -> String {
    format!("unknown escape `\\{letter}`: a backslash itself is written `\\\\`{hint}")
}

/// The words single quotes add: how each other escape is written.
const SINGLE: &str = ", and single quotes hold no other: write `''` for a quote, `\"a\\nb\"` for \
                      a line's end, or a parameter";

/// SQL's single quotes hold no escape, so a program quotes its values for
/// them by doubling the `'`. `\'` was a quote here, and `'\'`, a backslash to
/// SQL, ran on into the next value, whose text was the statement's:
/// `name = '\', note = '#' where id = 2` wrote every row. Every other escape was
/// a path's or a pattern's letter: `'C:\new'`, `'C:\temp'`, `'C:\backup'`. Only
/// `\\` is read, a backslash, as every client's builder writes one.
#[test]
fn single_quotes_hold_no_escape_but_a_backslashs() {
    for (head, tail) in [
        ("put t {a: '", "'}"),
        ("put t {a: ['ş', 'x", "']}"),
        ("put t {a: {b: 'x", "'}}"),
        ("update t set a = '", "' where id = 1"),
        ("insert into t (a) values ('", "')"),
        ("get t where a like '%", "'"),
        ("del t where a = 1 require 1 else '", "'"),
    ] {
        for (text, after) in [
            (r"it\'s", '\''),
            (r"\", '\''),
            (r"C:\new", 'n'),
            (r"C:\temp\new", 't'),
            (r"a\rb", 'r'),
            (r"a\0", '0'),
            (r#"say \"no\""#, '"'),
            (r"a\/b", '/'),
            (r"caf\u00e9", 'u'),
            (r"C:\backup\files", 'b'),
            (r"C:\files", 'f'),
            (r"@a\.b", '.'),
            (r"a\ b", ' '),
            (r"C:\\a\b", 'b'),
        ] {
            let whole = format!("{head}{text}{tail}");
            // The text's own quote, for the `\` that ends it.
            let after = match text.ends_with('\\') {
                true => tail.chars().next().unwrap(),
                false => after,
            };
            let first = text.replace(r"\\", "..").find('\\').unwrap();
            let at = head.chars().count() + first;
            assert_eq!(refused(&whole), (at, unknown(after, SINGLE)), "{whole}");
        }
    }
    // What the words say to write.
    alike("put t {a: 'it''s'}", r#"put t {a: "it's"}"#);
    alike(r"put t {a: 'C:\\new\\'}", r#"put t {a: "C:\\new\\"}"#);
    let Statement::Put { docs, .. } = parse_one(r"put t {a: '\\'}").unwrap() else {
        panic!()
    };
    assert_eq!(docs[0][0].1, Expr::Lit(Value::Text("\\".into())));

    // Values drawn from what a text's end is made of, quoted by SQL's rule: a
    // statement of two either is refused or sets those two on that row.
    let marks = [
        "\\",
        "'",
        "\"",
        "#",
        "--",
        " ",
        ",",
        "note",
        " = ",
        "where id = 1",
        "\n",
        "é",
    ];
    let mut x = 0x9E37_79B9_7F4A_7C15u64;
    let mut draw = || -> String {
        let mut rnd = || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 8) as usize
        };
        (0..rnd() % 5).map(|_| marks[rnd() % marks.len()]).collect()
    };
    let (mut taken, mut held) = (0, 0);
    for _ in 0..20_000 {
        let (name, note) = (draw(), draw());
        let quoted = |v: &str| format!("'{}'", v.replace('\'', "''"));
        let text = format!(
            "update t set name = {}, note = {} where id = 2",
            quoted(&name),
            quoted(&note)
        );
        held += usize::from(name.contains('\\') || note.contains('\\'));
        // Two backslashes are one here, and one is refused.
        if text.replace(r"\\", "").contains('\\') {
            assert!(parse(&text).is_err(), "{text}");
            continue;
        }
        taken += 1;
        let one = |v: &str| v.replace(r"\\", "\\");
        let Ok(Statement::Update { set, filter, .. }) = parse_one(&text) else {
            panic!("{text}")
        };
        let of = |n: &str, v: &str| (n.to_string(), Expr::Lit(Value::Text(one(v))));
        assert_eq!(set, [of("name", &name), of("note", &note)], "{text}");
        assert_eq!(filter, parse_filter("id = 2"), "{text}");
    }
    assert!(taken > 5_000 && held > 5_000, "{taken} {held}");
}

/// The condition `text` reads as.
fn parse_filter(text: &str) -> Option<Expr> {
    match parse_one(&format!("get t where {text}")).unwrap() {
        Statement::Select(s) => s.filter,
        s => panic!("{s:?}"),
    }
}

/// What a double-quoted `name` is refused with where a column was meant.
fn no_text(name: &str) -> String {
    format!(
        "`{name}`, not \"{name}\": double quotes make text here, the same in every row; \
         '{name}' for the text"
    )
}

/// Each text refused at the double-quoted word named beside it.
fn quoted(texts: &[(&str, &str)]) {
    for (text, name) in texts {
        let (at, words) = refused(text);
        let word = format!("\"{name}\"");
        assert_eq!(Some(at), text.find(&word), "{text}: {words}");
        assert_eq!(words, no_text(name), "{text}");
    }
}

/// Each text reads as it does with its double quotes single.
fn stay(texts: &[&str]) {
    for text in texts {
        alike(text, &text.replace('"', "'"));
    }
}

/// A double-quoted word is a column to who writes SQL, and text here:
/// `update users set "fullName" = "firstName" || ' ' || "lastName"` wrote
/// `firstName lastName` into every row. In SQL's order one is text on the
/// right of a comparison with a field, in an INSERT's values, in a document
/// and where nothing else may stand, and is refused everywhere else.
#[test]
fn a_double_quoted_word_is_no_text_where_sql_reads_a_column() {
    quoted(&[
        // The whole value of a SET, an update's and an upsert's.
        ("update t set nickname = \"firstName\"", "firstName"),
        ("update t set a = 1, b = \"c\", d = 2 where id = 1", "c"),
        (
            "insert into t (a) values (1) on conflict (a) do update set b = \"c\"",
            "c",
        ),
        // An operand.
        (
            "update t set \"fullName\" = \"firstName\" || ' ' || \"lastName\"",
            "firstName",
        ),
        ("update t set a = b || \"c\"", "c"),
        ("update t set a = b + 2 * \"c\"", "c"),
        ("update t set a = \"c\" - 1", "c"),
        ("update t set a = -\"c\"", "c"),
        ("select a / \"b\" as c from t", "b"),
        ("select \"a\" from t", "a"),
        ("select distinct \"a\" from t", "a"),
        ("select distinct \"a\", b from t", "a"),
        ("select a from t where a = b || \"c\"", "c"),
        ("select a from t where a in (b, c || \"d\")", "d"),
        (
            "insert into t (a) values (1) on conflict (a) do update set b = excluded.b || \"c\"",
            "c",
        ),
        // A call's argument, a `case`'s value.
        ("update t set a = coalesce(b, \"c\")", "c"),
        ("update t set a = lower(\"c\") where id = 1", "c"),
        ("select coalesce(a, \"b\") as c from t", "b"),
        ("select max(coalesce(a, \"b\")) as c from t", "b"),
        (
            "select a, count(*) as n from t group by a, coalesce(b, \"c\")",
            "c",
        ),
        ("select a from t order by coalesce(a, \"b\")", "b"),
        (
            "select a, count(*) as n from t group by a having n > coalesce(a, \"b\")",
            "b",
        ),
        (
            "update t set a = case when b = 1 then \"c\" else d end",
            "c",
        ),
        (
            "update t set a = case when b = 1 then d else \"c\" end",
            "c",
        ),
        ("select case when a = 1 then \"b\" end as c from t", "b"),
        // In brackets of its own.
        ("update t set a = (\"c\")", "c"),
        ("delete from t where a <> (\"c\")", "c"),
        ("delete from t where a <> ((\"c\"))", "c"),
        // An item of a list beside no field, a text beside a parameter, and
        // one on the left.
        ("delete from t where $1 not in ('a', \"c\")", "c"),
        ("delete from t where $1 <> \"c\"", "c"),
        ("delete from t where \"c\" <> a", "c"),
        ("delete from t where \"c\" not in (a, b)", "c"),
        ("delete from t where \"c\" not like a", "c"),
        (
            "select t.a from t join u on u.t_id = t.id and u.a = coalesce(t.a, \"c\")",
            "c",
        ),
        // In every query of SQL's order, wherever it stands, its FennecQL's
        // clauses too.
        (
            "delete from t where id in (select t_id from u where a = b || \"c\")",
            "c",
        ),
        (
            "get t where id in (select t_id from u where a = b || \"c\")",
            "c",
        ),
        (
            "get t where exists (select 1 from u where u.t_id = t.id and u.a = u.b || \"c\")",
            "c",
        ),
        ("select a from t lookup u on t_id where a = b || \"c\"", "c"),
        ("update t set {a: 1} where a = b || \"c\"", "c"),
    ]);
    stay(&[
        "select id from t where a = \"b\"",
        "delete from t where a <> \"b\" and c in (\"d\", \"e\") or c not in (\"f\")",
        "update t set a = 1 where a like \"b%\" and a not like \"b!%\" escape \"!\"",
        "select id from t where a between \"b\" and \"c\" and a is distinct from \"d\"",
        "select id from t where a has \"b\" and c ~ \"d\"",
        "select id from t where lower(a) = \"b\" and lower(a) in (\"b\", \"c\")",
        "select a, count(*) as n from t group by a having max(b) = \"c\"",
        "select count(*) filter (where a = \"b\") as n from t",
        "select case when a = \"b\" then 1 else 0 end as n from t",
        "select t.id from t join u on u.t_id = t.id and u.a = \"b\"",
        "select id from t where tags = [\"a\", \"b\"] or j = {k: \"a\", l: [\"b\"]}",
        // Where a text alone may stand.
        "select bucket(at, 1d, \"Europe/Berlin\") as day, count(*) as n from t group by day",
        "select highlight(b, \"<b>\", \"</b>\") from t match b \"rust\"",
        "select id from t where a = 1 limit 1 require 1 else \"none\"",
        "update t set a = 1 where id = 1 require 1 else \"none\"",
        // A row there is not yet, and FennecQL's own document.
        "insert into t (a, b) values (\"x\", lower(\"Y\") || \"z\"), ((\"x\"), \"y\")",
        "insert into t {a: lower(\"X\"), b: \"x\" + \"y\"} on conflict (a) do update set b = 1",
        "update t set {a: \"x\", b: lower(\"X\") + \"y\"} where id = 1",
        // A query of FennecQL's order inside one of SQL's.
        "select id from t where id in (get u where a = case when b = 1 then \"c\" else \"d\" end \
         select t_id)",
    ]);
}

/// In either order a side of a condition, an item of a list or a key that
/// reads neither a field nor a parameter is one value for every row: `del t
/// where lower("email") <> 'x'` took them all. Holding a double-quoted text
/// it is refused, and one alone beside such a side.
#[test]
fn a_double_quoted_word_beside_no_field_is_refused() {
    quoted(&[
        ("get t where lower(\"email\") = $1", "email"),
        ("del t where lower(\"email\") <> 'x'", "email"),
        ("del t where \"email\" <> lower($1)", "email"),
        ("delete from t where \"email\" <> lower($1)", "email"),
        ("get t where \"email\" = 'x'", "email"),
        ("get t where \"email\" = $1", "email"),
        ("get t where 'x' = \"email\"", "email"),
        ("get t where \"qty\" = (select max(qty) from u)", "qty"),
        ("get t where (select max(qty) from u) = \"qty\"", "qty"),
        (
            "get t where (select max(qty) from u) = lower(\"qty\")",
            "qty",
        ),
        ("get t where (\"status\") <> 'paid'", "status"),
        ("get t where ((\"status\")) is null", "status"),
        ("get t where \"status\" is distinct from $1", "status"),
        ("get t where \"at\" < now()", "at"),
        ("get t where now() > \"at\"", "at"),
        ("get t where \"a\" + \"b\" is not null", "a"),
        ("get t where len($1) > len(\"abc\")", "abc"),
        ("get t where lower(\"a\") is distinct from $1", "a"),
        ("get t where lower(\"a\") is true", "a"),
        ("get t where $1 = 'x' + \"b\"", "b"),
        ("get t where \"id\" in $1", "id"),
        ("get t where \"id\" = any($1)", "id"),
        ("get t where \"id\" in (1, lower($1))", "id"),
        ("get t where \"id\" in (get u select t_id)", "id"),
        ("get t where lower(\"a\") not in ('b', $1)", "a"),
        // Said still where a query is read after it.
        ("get t where lower(\"a\") = $1 and id in (get u)", "a"),
        (
            "get t where lower(\"a\") = $1 or b = (get u select max(c))",
            "a",
        ),
        (
            "get t where lower(\"a\") = 'b' or b in (select c from u)",
            "a",
        ),
        (
            "del t where lower(\"a\") <> $1 and not exists (select from u where u.t_id = t.id)",
            "a",
        ),
        ("get t where 'x' in (\"a\", b)", "a"),
        ("get t where 'x' in ('y', lower(\"b\"))", "b"),
        ("get t where \"a\" like lower($1)", "a"),
        ("get t where lower(\"a\") not like $1", "a"),
        ("get t where 'b%' like 'b!%' escape lower(\"c\")", "c"),
        ("get t where \"a\" ~ lower($1)", "a"),
        ("get t where $1 ~ lower(\"b\")", "b"),
        ("get t where \"a\" has 'x'", "a"),
        ("get t where $1 has lower(\"b\")", "b"),
        ("get t where $1 between lower(\"b\") and 'x'", "b"),
        ("get t where $1 between 'x' and lower(\"b\")", "b"),
        (
            "get t where bucket(\"at\", 1d, \"Europe/Berlin\") = 0",
            "at",
        ),
        // A call that is the whole test.
        ("get t where coalesce(\"isActive\", false)", "isActive"),
        ("del t where a = \"x\" and coalesce(\"b\", false)", "b"),
        ("del t where not (coalesce(\"b\", false)) or a = 1", "b"),
        (
            "get t select count(*) filter (where coalesce(\"b\", false)) as n",
            "b",
        ),
        // An item of a list, an aggregate's argument, a key.
        ("get t select lower(\"a\") as b", "a"),
        ("get t select (\"a\") as b", "a"),
        ("get t select 'x' + \"a\" as b", "a"),
        ("get t select max(\"a\") as b", "a"),
        ("get t select max(lower(\"a\")) as b", "a"),
        ("get t select count(distinct lower(\"a\")) as b", "a"),
        ("get t select last(a by \"at\") as b", "at"),
        (
            "get t select a, count(*) group a having max(lower(\"b\")) = 'x'",
            "b",
        ),
        ("get t order lower(\"a\")", "a"),
        ("get t order (\"a\") desc", "a"),
        ("get t select count(*) as n group lower(\"a\")", "a"),
        ("get t lookup u on k where lower(\"a\") = $1", "a"),
        ("set t {a: case when lower(\"b\") = 'x' then 1 end}", "b"),
        ("set t {a: 1} where lower(\"b\") = $1", "b"),
    ]);
    stay(&[
        // Beside a side that reads a field or a parameter, on either side of
        // it, and in brackets.
        "get t where a = \"b\" or \"b\" <> a or a = (\"b\")",
        "get t where $1 = \"admin\" or $1 in (\"admin\", \"owner\")",
        "get t where lower($1) = \"admin\" or coalesce($1, \"\") = \"\" or a = $1",
        "get t where \"ada\" in (a, b) and tags has \"x\" and len(a) > 1",
        "get t where lower(a) = \"b\" and a = b + \"c\" and within(loc, $1)",
        "get t where a = \"x\" and coalesce(b, false) and coalesce($1, \"y\")",
        // Worked out of texts beside a field, on either side of it.
        "get t where at >= timestamp(\"2026-01-01\") and at < timestamp(\"2026-02-01\")",
        "get t where at between timestamp(\"2026-01-01\") and timestamp(\"2026-01-31\")",
        "get t where tags has lower(\"Rust\") and len(name) > len(\"abc\")",
        "get t where city = \"a\" + \"b\" or a in ('x', lower(\"B\"))",
        "get t where a like \"b\" + '%' and a not like 'b!%' escape lower(\"!\")",
        "get t where a ~ lower(\"B\") and a is distinct from lower(\"C\")",
        "del t where lower(\"Ada\") = name or lower(\"Ada\") in (name, nick)",
        "del t where lower(\"Ada\") is not distinct from name and \"a\" + \"b\" like name",
        "set t {n: 1} where at < timestamp(\"2026-01-01\")",
        // Worked out of a field, whatever stands in it.
        "get t select first + \" \" + last as full, case when total >= 100 then \"large\" \
         else \"small\" end as size",
        "get t select coalesce(a, \"none\") as b, count(*) as n group b",
        "get t order coalesce(b, \"z\"), a desc",
        // What a document says it holds.
        "put t {slug: lower(\"Ada\"), full: \"a\" + \"b\", k: (\"c\"), j: {l: [\"d\"]}}",
        "set t {slug: lower(\"Ada\"), n: len(\"abc\")} where a = \"b\"",
        "insert t [{a: lower(\"X\")}] if absent else set {a: \"y\" + \"z\"}",
        "get t where tags = [\"a\"] and j = {a: \"b\"}",
        "get t match b \"rust\" + \" wasm\" select snippet(b, 9, \"..\")",
        // Where a text alone may stand.
        "get t where at >= bucket(now(), 1d, \"Europe/Berlin\") and b = 1",
        "select a from t where at >= bucket(now(), \"1d\", \"Europe/Berlin\") and b = 1",
        // Nothing a double-quoted word stands in.
        "get t where lower('a') = $1 and now() > 5",
    ]);
    // A list on its own, a query string's `select=` or `group=`, ends no
    // statement.
    for list in [
        "a, case when lower(\"b\") = 'x' then 1 end as c",
        "count(*) filter (where lower(\"b\") = 'x' and a in (get u)) as n",
        "coalesce(a, 1) as c, lower(\"b\") as d",
    ] {
        let words = fennec_ql::parse_select_list(list).unwrap_err().to_string();
        assert!(words.ends_with(&no_text("b")), "{list}: {words}");
    }
    let words = fennec_ql::parse_group_list("a, lower(\"b\")").unwrap_err();
    assert!(words.to_string().ends_with(&no_text("b")), "{words}");
    // A word holding what single quotes escape is told as they hold it, and one
    // they cannot hold as a parameter.
    let (_, words) = refused(r#"get t where lower("it's \\ x") = $1"#);
    assert!(words.ends_with(r"; 'it''s \\ x' for the text"), "{words}");
    for text in [
        r#"update t set note = note || "\nmore" where id = 1"#,
        "update t set note = note || \"\nmore\" where id = 1",
        r#"get t where lower("a\tb") = $1"#,
    ] {
        assert_eq!(
            refused(text).1,
            "double quotes make text here, the same in every row; a parameter, `$1`, for the text",
            "{text}"
        );
    }
}

/// In SQL's order a text on the right is one beside a field, which a bound
/// statement's `new.status` is, and beside a claim, which no one compares with a
/// column; beside a parameter it stays SQL's quoted column.
#[cfg(feature = "statements")]
#[test]
fn a_place_is_a_field_and_a_claim_keeps_its_text() {
    let bound = "create statement s after set orders as ";
    let claims = "create statement s($x text) claims (role text, roles [text]) as ";
    for (head, body) in [
        (
            bound,
            "update stats set n = n + 1 where id = new.sid and new.status = \"paid\"",
        ),
        (
            bound,
            "update stats set n = 1 where id = new.sid and old.status <> \"paid\"",
        ),
        (
            bound,
            "delete from stats where id = new.sid and new.status in (\"paid\", \"done\")",
        ),
        (
            bound,
            "delete from stats where id = new.sid and lower(new.status) like \"p%\"",
        ),
        (
            bound,
            "del stats where id = new.sid and lower(\"PAID\") = new.status",
        ),
        (
            claims,
            "delete from t where id = 1 and $jwt.role = \"admin\"",
        ),
        (
            claims,
            "delete from t where id = 1 and $jwt.role in (\"admin\", \"staff\")",
        ),
        (
            claims,
            "delete from t where id = 1 and lower($jwt.role) = \"admin\"",
        ),
        (
            claims,
            "delete from t where id = 1 and $jwt.roles has \"admin\"",
        ),
        (
            claims,
            "del t where id = 1 and $jwt.role = \"admin\" and $x = \"a\"",
        ),
    ] {
        stay(&[&format!("{head}{body}")]);
    }
    quoted(&[
        (
            &format!("{claims}delete from t where id = 1 and $x <> \"c\""),
            "c",
        ),
        (
            &format!("{claims}delete from t where id = 1 and $1 <> \"c\""),
            "c",
        ),
        (
            &format!("{claims}delete from t where \"role\" = $jwt.role"),
            "role",
        ),
        (
            &format!("{claims}del t where id = 1 and $jwt.role = lower(\"c\")"),
            "c",
        ),
        (
            &format!("{bound}delete from t where \"status\" = new.status"),
            "status",
        ),
        (
            &format!("{bound}del t where \"status\" = new.status"),
            "status",
        ),
        (
            &format!("{bound}update t set a = \"b\" where id = new.sid"),
            "b",
        ),
        (
            &format!("{bound}update t set a = new.b || \"c\" where id = new.sid"),
            "c",
        ),
    ]);
    // A policy's parameters are claims, in SQL's order too.
    let shares = "get _ where id in (select note from shares where $1 = \"admin\")";
    assert!(fennec_ql::parse_claims(shares).is_ok());
    quoted(&[(shares, "admin")]);
}

/// PostgreSQL's `\%` and `\_` in a pattern, which has no escape here but the
/// one it names: read as the mark, `like '50\%'` took `500 euros`.
#[test]
fn a_patterns_mark_takes_no_backslash() {
    let mut db = Database::new();
    db.execute(&parse_one("create collection t (b text)").unwrap())
        .unwrap();
    let rows = "insert t [{b: '50%'}, {b: '500 euros'}, {b: 'a_b'}, {b: 'axb'}, {b: 'a\\\\_b'}]";
    db.execute(&parse_one(rows).unwrap()).unwrap();
    for (mark, text) in [
        ('%', r"get t where b like '50\%'"),
        ('%', r"del t where b not like '%\%%'"),
        ('_', r#"get t where b ilike "a\_b""#),
        ('_', r"get t where b = 'a\_b'"),
        ('_', r"insert t {b: 'a\_b'}"),
    ] {
        let (at, words) = refused(text);
        assert_eq!(at, text.find('\\').unwrap(), "{text}");
        let says = format!(
            "unknown escape `\\{mark}`: a backslash itself is written `\\\\`, and a pattern has no \
             escape but the one it names: `like '50!%' escape '!'`, or `~ '50%'`, which finds a \
             text as it is"
        );
        assert_eq!(words, says, "{text}");
    }
    // What the words say to write finds the mark alone.
    for (filter, want) in [
        ("like '50!%' escape '!'", vec!["50%"]),
        (r"like '50\\%' escape '\\'", vec!["50%"]),
        ("~ '50%'", vec!["50%"]),
        ("like 'a!_b' escape '!'", vec!["a_b"]),
        ("~ 'a_b'", vec!["a_b"]),
        (r"~ '\\_'", vec![r"a\_b"]),
        ("like '50%'", vec!["50%", "500 euros"]),
    ] {
        let sel = parse_one(&format!("get t select b where b {filter}")).unwrap();
        let Response::Rows(r) = db.query(&sel, &[]).unwrap() else {
            panic!("{filter}")
        };
        let found: Vec<_> = r
            .rows
            .iter()
            .map(|r| r.values[0].as_text().unwrap())
            .collect();
        assert_eq!(found, want, "{filter}");
    }
    // A definition stored with one reads as it did.
    #[cfg(feature = "statements")]
    {
        let of =
            |mark: &str| format!("create statement s() as get t select b where b like '50{mark}'");
        let e = fennec_ql::definition(&of(r"\%")).unwrap_err().to_string();
        assert!(e.contains(r"unknown escape `\%`"), "{e}");
        let stored = |text: &str| fennec_ql::stored_definition(text).unwrap().0;
        assert_eq!(stored(&of(r"\%")), stored(&of("%")));
    }
}

/// `1M` is a month to whoever wrote it, and was a minute.
#[test]
fn a_capital_m_is_no_minute() {
    // An expiry counts no months, and names the units it takes.
    let expiry = "unknown unit `M` in @ttl: ms, s, m, h or d";
    let width = "M`: `m` is a minute, `mo` a month";
    for (head, tail, says) in [
        ("create collection t (at timestamp @ttl(1", "))", expiry),
        ("alter collection t alter field at @ttl(30", ")", expiry),
        ("get t select bucket(at, 1", ") as m", width),
        ("get t select count(*) group bucket(at, 15", ")", width),
    ] {
        let (_, words) = refused(&format!("{head}M{tail}"));
        assert!(words.ends_with(says), "{words}");
        read(&format!("{head}m{tail}"));
        // Every other unit in capitals is the one unit it names.
        alike(&format!("{head}H{tail}"), &format!("{head}h{tail}"));
        alike(&format!("{head}D{tail}"), &format!("{head}d{tail}"));
    }
    alike(
        "get t select bucket(at, 1MO) as m",
        "get t select bucket(at, 1mo) as m",
    );
    #[cfg(feature = "statements")]
    {
        let every = |iv: &str| format!("create statement s every {iv} as del t where a = 1");
        assert_eq!(
            refused(&every("1M")),
            (25, "`1M`: `m` is a minute, `mo` a month".into())
        );
        read(&every("1m"));
        read(&every("1MO"));
    }
}

/// A field that is itself the end expires its row a millisecond past it, the
/// least an expiry takes: one of no time, or of none past zero, says so.
#[test]
fn an_expiry_takes_a_time_past_zero() {
    let end = "a field that is itself the end";
    let bare = |found: &str| {
        format!(
            "@ttl takes how long a row lives past its timestamp, `@ttl(30m)`, and {end} \
             `@ttl(1ms)`; found {found}"
        )
    };
    let zero =
        |n: &str| format!("@ttl takes a duration past zero, not {n}: {end} takes `@ttl(1ms)`");
    for (head, tail, next) in [
        ("create collection t (at timestamp ", ")", "`)`"),
        ("create collection t (at timestamp ", ", n int)", "`,`"),
        ("alter collection t alter field at ", "", "end of input"),
        ("create index on t (at) ", "", "end of input"),
    ] {
        for (ttl, says) in [
            ("@ttl", bare(next)),
            ("@ttl(0s)", zero("0s")),
            ("@ttl(-5m)", zero("-5m")),
        ] {
            let (_, words) = refused(&format!("{head}{ttl}{tail}"));
            assert_eq!(words, says, "{head}{ttl}{tail}");
        }
        read(&format!("{head}@ttl(1ms){tail}"));
    }
}

const SAME: &str = "a value alone is no key, the same in every row: name the field";

/// A key that is one value orders nothing: a sort column handed as a
/// parameter answered a page that looked sorted, and picked the row a `del
/// ... limit 1` deletes.
#[test]
fn a_value_alone_is_no_key() {
    for clause in [
        "order ?",
        "order by ?",
        "order a, ? desc",
        "order by ? desc",
    ] {
        for head in [
            "get t select a",
            "del t where b = 1",
            "set t {a: 1}",
            "get t lookup u on t_id",
        ] {
            for value in ["'a'", "$1", "null", "true", "1.5", "[1]", "('a')"] {
                let text = format!("{head} {}", clause.replace('?', value));
                let (_, words) = refused(&text);
                assert!(words.starts_with(SAME), "{text}: {words}");
            }
            read(&format!("{head} {}", clause.replace('?', "a")));
            // An expression that reads the row is a key, and one that reads
            // no field of it is a value alone; a `lookup` level's keys are
            // fields.
            for key in ["a + 1", "lower(b)", "$1 * a", "a is null", "drawn(1)"] {
                if !head.contains("lookup") {
                    read(&format!("{head} {}", clause.replace('?', key)));
                }
            }
            for key in [
                "1 + 1",
                "lower('x')",
                "$1 * 2",
                "now()",
                "1 = 1",
                "case when $1 = 'a' then 1 else 2 end",
                "distance($1, $2)",
            ] {
                let text = format!("{head} {}", clause.replace('?', key));
                let (_, words) = refused(&text);
                assert!(words.starts_with(SAME), "{text}: {words}");
            }
        }
    }
    for value in ["'b'", "$1", "null"] {
        for text in [
            format!("get t select count(*) group {value}"),
            format!("select count(*) from t group by {value}"),
            format!("get t lookup u on t_id select count(*) group {value}"),
        ] {
            let (_, words) = refused(&text);
            assert!(words.starts_with(SAME), "{text}: {words}");
        }
        fennec_ql::parse_group_list(value).unwrap_err();
    }
    // SQL's quoted column keeps its own words, and pgvector's distance its
    // reading.
    assert!(refused("get t select a order \"a\"")
        .1
        .contains("double quotes make text"));
    read("select id from t order by v <-> $1 limit 2");
    read("select id from t order by $1 <-> v limit 2");
    // A whole number is an item of the list where `by` says so, and a write
    // has none, nor a `lookup` level.
    for text in [
        "del t order by 1 desc limit 1",
        "del t order 1 desc limit 1",
        "set t {a: 1} order 1 limit 1",
        "get t lookup u on t_id select a order by 1",
        "get t lookup u on t_id select a order 1",
        "get t lookup u on t_id select count(*) group by 1",
        "get t order 1",
        "get t select a order 2",
        "get t select a order 0",
        "get t select count(*) as n group 1",
        "get t select a, count(*) as n group 2",
    ] {
        let (_, words) = refused(text);
        assert!(
            words.starts_with(SAME) && !words.contains("or write"),
            "{text}: {words}"
        );
    }
    // With no `by`, the item it may have meant is said.
    for (text, by) in [
        ("get t select a, b order 2 desc", "order by 2` for item 2"),
        ("get t select a, b order a, 1", "order by 1` for item 1"),
        ("select a, b from t order 2", "order by 2` for item 2"),
        (
            "get t select count(*) as n order 1",
            "order by 1` for item 1",
        ),
        (
            "get t select a, count(*) as n group 1",
            "group by 1` for item 1",
        ),
    ] {
        let (_, words) = refused(text);
        let says = format!("{SAME}, or write `{by} of the list");
        assert!(words.starts_with(&says), "{text}: {words}");
    }
    // A query string's `group=` has no list beside it.
    for keys in ["by 1", "1", "a, 1"] {
        assert!(fennec_ql::parse_group_list(keys).is_err(), "{keys}");
    }
    // A group's aggregates are no field of a row's, and no value alone.
    read("get t select a, count(*) as n group a order count(*) desc");
}

/// `by` says a number is the list's item, in a `get` as in SQL's order; and
/// a definition stored with one keeps the key it was read as.
#[test]
fn a_number_after_by_is_an_item_of_the_list() {
    for (numbered, named) in [
        ("select a order by 1 desc", "select a order a desc"),
        ("order by 2 select a, b", "order b select a, b"),
        (
            "select a, a * b as c order by 2, 1",
            "select a, a * b as c order a * b, a",
        ),
        (
            "select b, count(*) as n group by 1 order by 2 desc",
            "select b, count(*) as n group b order n desc",
        ),
        (
            "select lower(b) as l, count(*) group by 1",
            "select lower(b) as l, count(*) group l",
        ),
        // One that renames a field is that field, its collation and its fold
        // with it, and is looked for once.
        (
            "select a, b as who order by 2",
            "select a, b as who order b",
        ),
        (
            "select b as a, a as b order by 1, 2 desc",
            "select b as a, a as b order b, a desc",
        ),
        (
            "select j.k as k order by 1 collate tr",
            "select j.k as k order j.k collate tr",
        ),
    ] {
        // `order a` after a list that renames `a` is the item `a`.
        let written = parse_one(&format!("get t {named}")).unwrap();
        let read = parse_one(&format!("get t {numbered}")).unwrap();
        let (Statement::Select(mut read), Statement::Select(mut written)) = (read, written) else {
            panic!("{numbered}")
        };
        if named.starts_with("select b as a") {
            let fields = |s: &fennec_core::query::Select| -> Vec<String> {
                s.order.iter().map(|k| k.field.clone()).collect()
            };
            assert_eq!(fields(&read), ["b", "a"], "{numbered}");
            (read.order, written.order) = (Vec::new(), Vec::new());
        }
        assert_eq!(read, written, "{numbered}");
    }
    alike(
        "select distinct lower(a) as l from t order by 1",
        "select distinct lower(a) as l from t order by l",
    );
    alike(
        "select o.a as who from o join p on p.id = o.p_id and p.b = 1 order by 1",
        "select o.a as who from o join p on p.id = o.p_id and p.b = 1 order by who",
    );
    #[cfg(feature = "statements")]
    {
        let of = |by: &str| format!("create statement s() as get t select a order {by}1 desc");
        let stored = fennec_ql::stored_definition(&of("by ")).unwrap().0;
        assert_eq!(stored, fennec_ql::stored_definition(&of("")).unwrap().0);
        let afresh = fennec_ql::definition(&of("by ")).unwrap().digest().unwrap();
        assert_ne!(stored, afresh);
        // A renamed field's by its number was a key of what it works out.
        let text = "create statement s() as select a as b from t order by 1";
        let (before, _) = fennec_ql::stored_definition(text).unwrap();
        let afresh = fennec_ql::definition(text).unwrap().digest().unwrap();
        assert_ne!(before, afresh);
        for digest in [before, afresh] {
            let (read, _) = fennec_ql::recorded_definition(text, digest).unwrap();
            assert_eq!(read, digest);
        }
    }
    for (clauses, says) in [
        (
            "select a order by 2",
            "names an item of the list by its place, and the list holds 1",
        ),
        (
            "select a order by 0",
            "names an item of the list by its place, and the list holds 1",
        ),
        (
            "order by 1",
            "names an item of the list by its place, and `*` names none",
        ),
    ] {
        let text = format!("get t {clauses}");
        let (_, words) = refused(&text);
        assert!(words.contains(says), "{text}: {words}");
    }
}

/// A key of `order` that names an item of the list is the item, whatever
/// field has its name, as in SQL: read as the field, `select id, price * qty
/// as total from lines order by total limit 1` answered another row where
/// `lines` has a `total`. A definition stored with one reads as it did.
#[test]
fn a_key_naming_an_item_of_the_list_is_the_item() {
    let keys = |text: &str| -> Vec<(String, bool)> {
        match read(text).as_slice() {
            [Statement::Select(s)] => {
                let key = |s: &fennec_core::query::Sort| (s.field.clone(), s.expr.is_some());
                s.order.iter().map(key).collect()
            }
            other => panic!("{text}: {other:?}"),
        }
    };
    for (named, written) in [
        (
            "select a, a * b as c order c desc",
            "select a, a * b as c order a * b desc",
        ),
        (
            "order by c, a select a, a * b as c",
            "select a, a * b as c order a * b, a",
        ),
        (
            "select lower(b) as b order b collate tr",
            "select lower(b) as b order lower(b) collate tr",
        ),
        ("select j.k as k order k", "select j.k as k order j.k"),
        (
            "select a as c order c limit 3",
            "select a as c order a limit 3",
        ),
    ] {
        alike(&format!("get t {named}"), &format!("get t {written}"));
    }
    alike(
        "select id, x.a * x.b as c from t x order by c",
        "get t select id, a * b as c order a * b",
    );
    alike(
        "select id from t where a in (select a * 2 as b from t order by b limit 3)",
        "get t select id where a in (get t select a * 2 as b order a * 2 limit 3)",
    );
    let field = |f: &str| (f.to_string(), false);
    // Each the item's field, looked for once; a name its table qualifies is
    // the table's, and one inside an expression a field's.
    assert_eq!(
        keys("get t select a as b, b as a order a, b"),
        [field("b"), field("a")]
    );
    assert_eq!(
        keys("select x.a as b, x.b as a from t x order by x.a, a"),
        [field("a"), field("b")]
    );
    assert_eq!(
        keys("get t select a * 2 as b order a, id"),
        [field("a"), field("id")]
    );
    let text = "get t select a * 2 as b order b + 1";
    match read(text).as_slice() {
        [Statement::Select(s)] => {
            let mut names = Vec::new();
            s.order[0]
                .expr
                .as_ref()
                .unwrap()
                .referenced_fields(&mut names);
            assert_eq!(names, ["b"]);
        }
        other => panic!("{other:?}"),
    }
    // Over groups, `distinct`'s among them, a key names the column.
    assert_eq!(
        keys("get t select a, max(b) as b group a order b, a"),
        [field("b"), field("a")]
    );
    assert_eq!(
        keys("select distinct a * 2 as b from t order by b"),
        [field("b")]
    );
    #[cfg(feature = "statements")]
    {
        let text = "create statement s() as get t select a * 2 as b order b desc";
        let (before, _) = fennec_ql::stored_definition(text).unwrap();
        let afresh = fennec_ql::definition(text).unwrap().digest().unwrap();
        assert_ne!(before, afresh);
        for digest in [before, afresh] {
            assert_eq!(
                fennec_ql::recorded_definition(text, digest).unwrap().0,
                digest
            );
        }
    }
}

/// A key that names an item of the list and is a field to SQL: `select
/// upper(status) as status, count(*) .. group by status` groups by the field
/// there, and here by the item, two rows of `Paid` and `PAID` one. A name its
/// table qualifies is no item at all, and was one: `group by z.s`, `order by
/// z.a` and `having z.total > 100` read the item the list calls so.
#[test]
fn a_key_that_is_a_field_to_sql_is_no_other_item() {
    for (text, key, n) in [
        (
            "select upper(status) as status, count(*) as n from t group by status",
            "status",
            1,
        ),
        (
            "select count(*) as n, len(a) as a from t group by b, a order by a",
            "a",
            2,
        ),
        (
            "get t select bucket(at, 1h) as at, count(*) group by at",
            "at",
            1,
        ),
        ("select j.k as j, count(*) as n from t group by j", "j", 1),
        (
            "select lower(z.a) as a, count(*) as n from t z group by a",
            "a",
            1,
        ),
    ] {
        let (at, words) = refused(text);
        assert_eq!(
            Some(at),
            text.rfind(&format!(" {key}")).map(|i| i + 1),
            "{text}"
        );
        assert_eq!(
            words,
            format!(
                "`group by {key}` is the field to SQL, and here the list's `{key}`: write \
                 `group by {n}` for the item, or give it another name to group by the field"
            ),
            "{text}"
        );
    }
    for (text, key, name) in [
        (
            "select lower(z.s) as s, count(*) as n from t z group by z.s",
            "z.s",
            "s",
        ),
        (
            "select z.b as s, count(*) as n from t z group by z.b, z.s",
            "z.s",
            "s",
        ),
        (
            "select z.s, max(z.b) as a from t as z group by z.s order by z.a",
            "z.a",
            "a",
        ),
        (
            "select z.s, sum(z.total) as total from t z group by z.s having z.total > 100",
            "z.total",
            "total",
        ),
        (
            "select t.s, sum(t.a) as a from t t group by t.s having n > 1 and lower(t.a) = 'x'",
            "t.a",
            "a",
        ),
        (
            "select distinct lower(z.a) as a from t z order by z.a",
            "z.a",
            "a",
        ),
        (
            "select o.k, count(*) as at from o join p on p.id = o.p_id group by o.k order by o.at",
            "o.at",
            "at",
        ),
    ] {
        let (at, words) = refused(text);
        assert_eq!(Some(at), text.rfind(key), "{text}: {words}");
        assert_eq!(
            words,
            format!(
                "`{key}` is the field, and `{name}` names another item of the list: give the item \
                 another name"
            ),
            "{text}"
        );
    }
    // An item grouped by as it is written is told its place: told its name, it
    // was the one refused above.
    for (text, by, field) in [
        (
            "select upper(status) as status, count(*) as n from t group by upper(status)",
            "group by 1",
            "status",
        ),
        (
            "select count(*) as n, len(z.a) as a from t z group by len(z.a)",
            "group by 2",
            "a",
        ),
        (
            "get t select b, upper(a) as c, count(*) group b, upper(a)",
            "group by 2",
            "a",
        ),
    ] {
        assert_eq!(
            refused(text).1,
            format!(
                "`{field}` is neither aggregated nor grouped by: group by it, or by the item \
                 reading it, `{by}`"
            ),
            "{text}"
        );
    }
    // A `lookup` level's keys name no item by its place.
    let level = "get t lookup u on t_id select upper(a) as b, count(*) group upper(a)";
    assert_eq!(
        refused(level).1,
        "`a` is neither aggregated nor grouped by: group by it, or by the name an item reading it \
         is given with `as`"
    );
    // What the words say to write, and the names that are what they say:
    // FennecQL's `group s`, an item of the field itself, a `having` by the
    // list's own name, a key over rows.
    for text in [
        "select upper(status) as status, count(*) as n from t group by 1",
        "select upper(status) as s, count(*) as n from t group by status",
        "get t select upper(status) as status, count(*) as n group status",
        "select status, count(*) as n from t group by status order by status",
        "select z.status as status, count(*) as n from t z group by z.status order by z.status",
        "select z.status, count(*) as n from t z group by status having z.status != 'x'",
        "select s, sum(total) as total from t group by s having total > 100 order by total",
        "select z.s, sum(z.total) as total from t z group by z.s having sum(z.total) > 100",
        "select lower(b) as a, count(*) as n from t group by a",
        "select z.a + 1 as a from t z order by z.a, a",
        "select p.k, count(*) as n from o join p on p.o_id = o.id group by p.k",
    ] {
        read(text);
    }
}

/// SQL merges the column a `using` pairs into one, the first table's where
/// two have it and what a LEFT JOIN kept, where a join here reads the table
/// just before: `sales s left join days d using (day) left join visits v using
/// (day)` lost each visit of a day `days` has not. Taken where the two are one
/// value, after inner joins by `using` of the same column.
#[test]
fn a_using_after_another_join_pairs_the_same_column() {
    let on = |a: &str, b: &str| {
        format!(
            "`using` after another join pairs the first table's `{}`, which a join here cannot \
             name, hanging off the table just before it: write `on {a} = {b}` where that one is \
             meant",
            &a[2..]
        )
    };
    // An inner join after a left one is refused whatever it pairs, and first:
    // the `on` the words above say to write was refused for it.
    for joins in [
        "left join b using (k) join c using (k)",
        "left join b using (k) inner join c on c.k = b.k",
        "join b using (k) left join c using (k) join d using (k)",
    ] {
        assert_eq!(
            refused(&format!("select a.n from a {joins}")).1,
            "an inner JOIN after a LEFT JOIN drops the rows it kept with nulls: write the inner \
             joins first",
            "{joins}"
        );
    }
    for (joins, a, b) in [
        ("left join b using (k) left join c using (k)", "b.k", "c.k"),
        ("join b on b.id = a.b_id join c using (k)", "b.k", "c.k"),
        ("join b on b.k = a.k join c as z using (k)", "b.k", "z.k"),
        ("join b using (k) join c x using (k, m)", "b.m", "x.m"),
        (
            "join b using (k, m) join c using (k) join d using (m)",
            "c.m",
            "d.m",
        ),
        (
            "join b using (k) left join c using (k) left join d using (k)",
            "c.k",
            "d.k",
        ),
        (", b join c using (k) where b.a_id = a.id", "b.k", "c.k"),
    ] {
        let text = match joins.strip_prefix(',') {
            Some(joins) => format!("select a.n, c.n from a,{joins}"),
            None => format!("select a.n, c.n from a {joins}"),
        };
        assert_eq!(refused(&text).1, on(a, b), "{text}");
    }
    for (joins, named) in [
        ("join b using (k)", "join b on a.k = b.k"),
        (
            "left join b using (k, m)",
            "left join b on a.k = b.k and a.m = b.m",
        ),
        (
            "join b using (k) join c using (k)",
            "join b on a.k = b.k join c on b.k = c.k",
        ),
        (
            "join b using (k, m) join c using (m, k) left join d using (k)",
            "join b on a.k = b.k and a.m = b.m join c on b.m = c.m and b.k = c.k \
             left join d on c.k = d.k",
        ),
    ] {
        alike(
            &format!("select a.n, b.n from a {joins}"),
            &format!("select a.n, b.n from a {named}"),
        );
    }
}

/// A join's key pairs no null with a null, and `is not distinct from` does:
/// read as the key it was the `=` beside it, the rows it is written for left
/// out.
#[test]
fn a_join_pairs_no_null_with_a_null() {
    const WHY: &str = "`is not distinct from` pairs a null with a null, which no key does: write \
                       `=`, and ask for the rows whose key is null apart";
    for text in [
        "select a.n, b.n from a join b on b.k is not distinct from a.k",
        "select a.n, b.n from a left join b on a.k is not distinct from b.k and b.n > 1",
        "select a.n, b.n from a join b on b.m = a.m and b.k is not distinct from a.k",
        "select a.n, b.n from a, b where a.k is not distinct from b.k",
        "select a.n, b.n, c.n from a join b on b.k = a.k join c on c.k is not distinct from b.k",
        "select a.n from a where exists (select 1 from b where b.k is not distinct from a.k)",
        "get a where not exists (select 1 from b where a.k is not distinct from b.k and b.n = 1)",
        "delete from a where id in (select a.id from a join b on a.k is not distinct from b.k)",
    ] {
        assert_eq!(refused(text).1, WHY, "{text}");
    }
    // Anywhere but as a key it is the `=` of a row, a null and a null among
    // them, whatever a join beside it pairs by.
    for (text, same) in [
        (
            "select a.n from a where a.k is not distinct from a.m",
            "select a.n from a where a.k = a.m",
        ),
        (
            "select a.n, b.n from a join b on b.k = a.k and b.m is not distinct from b.n",
            "select a.n, b.n from a join b on b.k = a.k and b.m = b.n",
        ),
        (
            "select a.n, b.n from a, b where a.k = b.k and a.n is not distinct from a.m and b.n is \
             not distinct from $1",
            "select a.n, b.n from a, b where a.k = b.k and a.n = a.m and b.n = $1",
        ),
        (
            "select a.n from a where exists (select 1 from b where b.k = a.k and b.n is not \
             distinct from b.m)",
            "select a.n from a where exists (select 1 from b where b.k = a.k and b.n = b.m)",
        ),
        (
            "get t where a.k is not distinct from b.k; select a.n, b.n from a join b on a.k = b.k",
            "get t where a.k = b.k; select a.n, b.n from a join b on a.k = b.k",
        ),
        // The same two names in a query inside or around it are that one's.
        (
            "select a.n from a join b on a.k = b.k where a.n in (select n from c where a.k is not \
             distinct from b.k)",
            "select a.n from a join b on a.k = b.k where a.n in (select n from c where a.k = b.k)",
        ),
        (
            "select a.n from a where a.k is not distinct from b.k and exists (select 1 from b \
             where b.k = a.k)",
            "select a.n from a where a.k = b.k and exists (select 1 from b where b.k = a.k)",
        ),
    ] {
        alike(text, same);
    }
}

/// `select distinct *` over one table dropped no row, each having an `id`,
/// where SQL drops the rows alike; and a list with nothing in it answered
/// every column.
#[test]
fn a_list_of_whole_rows_drops_none_and_an_empty_one_is_no_list() {
    const ROWS: &str = "every row has an `id`, so `distinct` over whole rows drops none: name \
                        the fields, `select distinct city from users`";
    for text in [
        "select distinct * from t",
        "SELECT DISTINCT * FROM t WHERE a = 1 ORDER BY a LIMIT 3",
        "select distinct * from t as x",
        "select distinct x.* from t x where x.a = 1",
        "select distinct t.* from t t",
        "select distinct t.*, t.a from t t",
        "select distinct a, x.* from t x",
        "select distinct x.*, upper(x.a) as u from t x",
        "select distinct *, highlight(b) from t match b 'x'",
        "get u where id in (select distinct * from t)",
        "select distinct * from t where a in (select distinct b from u)",
    ] {
        let (at, words) = refused(text);
        assert_eq!(words, ROWS, "{text}");
        let word = text.to_lowercase().find("distinct ").unwrap();
        assert_eq!(at, word + 9, "{text}");
    }
    for text in [
        "select from t",
        "SELECT FROM t WHERE a = 1",
        "get u where id in (select from t)",
    ] {
        let (at, words) = refused(text);
        assert_eq!(
            words, "a `select` with nothing in its list: name the fields, or `*` for every one",
            "{text}"
        );
        assert_eq!(Some(at), text.to_lowercase().find("from"), "{text}");
    }
    // Over a join each parent is answered once; an `exists` reads no list; and
    // `get from t` names none.
    for text in [
        "select distinct o.* from orders o join lines l on l.order_id = o.id",
        "select distinct o.a, o.id from orders o",
        "select o.id from orders o where exists (select from lines l where l.order_id = o.id)",
        "select o.id from orders o where not exists (select distinct * from lines l where \
         l.order_id = o.id)",
    ] {
        read(text);
    }
    alike("get from t where a = 1", "get t where a = 1");
}

/// A name with no `as` is the item's, and was what followed a number's last
/// digit, `0x1F` a column `x1F` of zeros and `at + 30d` thirty milliseconds
/// named `d`, and PostgreSQL's test, `a isnull` the field `a` named so.
#[test]
fn an_items_name_is_no_part_of_a_number_and_no_test() {
    const RUNS: &str = "a number ends before a letter: write it whole, and a span of time in \
                        milliseconds, 30 days as `30 * 86400000`";
    const TEST: &str = "a test is `a is null` or `a is not null`, and a column of this name `a as \
                        isnull`";
    for (text, name, why) in [
        // Named with an `as` past it, or where no name stands.
        ("select id, at + 7d as due from t", "d as", RUNS),
        (
            "select lower(a), at + 7d from t where a = 1",
            "d from",
            RUNS,
        ),
        ("get t where at > now() - 7d", "d", RUNS),
        ("get t where at > now() - 7d and b = 1", "d and", RUNS),
        ("select id from t where (at > now() - 7d)", "d)", RUNS),
        ("del t where at < now() - $1d limit 1", "d limit", RUNS),
        (
            "update t set at = now() + 30m where id = 1",
            "m where",
            RUNS,
        ),
        ("get t limit 5x", "x", RUNS),
        ("select id, 0x1F from t", "x1F", RUNS),
        ("select a + 0x10 from t", "x10", RUNS),
        ("select at + 30d from t", "d from", RUNS),
        ("select at + 30d, b from t", "d, b", RUNS),
        ("select 2b, a from t", "b, a", RUNS),
        ("select 1.5kg from t", "kg", RUNS),
        ("select a * 1_000ms from t", "ms", RUNS),
        ("select a + $1x from t", "x from", RUNS),
        ("get t select at + 30d, b", "d, b", RUNS),
        ("select 'ş', a - 7g from t", "g from", RUNS),
        ("select a isnull from t", "isnull", TEST),
        ("select a NOTNULL, b from t", "NOTNULL", TEST),
        ("select count(*) isnull from t", "isnull", TEST),
    ] {
        // `'ş'` answers under no name of its own.
        let text = text.replace("'ş'", "'ş' as s");
        let at = text.rfind(name).map(|b| text[..b].chars().count());
        assert_eq!(refused(&text), (at.unwrap(), why.to_string()), "{text}");
    }
    for (text, same) in [
        ("select 1 x, a from t", "select 1 as x, a from t"),
        ("select a + 30 d from t", "select a + 30 as d from t"),
        ("select a + 30\nd from t", "select a + 30 as d from t"),
        ("select a + $1 x from t", "select a + $1 as x from t"),
        ("select a + 0 as x1F from t", "get t select a + 0 as x1F"),
        ("select a as isnull from t", "get t select a as isnull"),
        (
            "select isnull, notnull as b from t",
            "get t select isnull, notnull as b",
        ),
        (
            "select bucket(at, 1d) d, count(*) from t group by 1",
            "select bucket(at, 1d) as d, \
         count(*) from t group by 1",
        ),
        // Words of a clause read as they were meant.
        (
            "select id from t where a = 4and b = 2 limit 1offset 2",
            "get t where a = 4 and b = 2 \
         limit 1 offset 2 select id",
        ),
        ("select a + 2as b from t", "select a + 2 as b from t"),
    ] {
        alike(text, same);
    }
}

/// SQL pages the one row an aggregate answers, and FennecQL's clauses pick
/// the rows it folds: `select count(*) from docs limit 1` counted one.
#[test]
fn a_page_of_sqls_one_row_is_refused() {
    let page = "`limit` beside an aggregate with no `group` picks the rows it folds, where SQL \
                pages its one row: leave it out";
    for list in ["count(*)", "max(a)", "sum(a) as s, count(*) as n"] {
        for clause in [
            "limit 1",
            "limit $1",
            "offset 1",
            "offset $2",
            "limit 0",
            "limit 5 offset 0",
        ] {
            for text in [
                format!("select {list} from docs {clause}"),
                format!("select {list} from docs where a > 1 {clause}"),
                format!("select {list} from docs d join u on u.id = d.a {clause}"),
            ] {
                let (_, words) = refused(&text);
                assert!(words.starts_with(page), "{text}: {words}");
            }
            // FennecQL's own order picks its rows so, and says so.
            read(&format!("get docs select {list} {clause}"));
            // Groups are rows, and an `order` says which rows are meant.
            read(&format!("select b, {list} from docs group by b {clause}"));
            read(&format!("select {list} from docs order by a desc {clause}"));
        }
        read(&format!("select {list} from docs offset 0"));
    }
    // A list that would be refused with no page is refused for that.
    for page in ["", " limit 1"] {
        let (_, words) = refused(&format!("select a, count(*) from docs{page}"));
        let says = "`a` is neither aggregated nor grouped by";
        assert!(words.contains(says), "{page}: {words}");
    }
    let inner = "select a from docs where a = (select max(a) from docs limit 1)";
    assert!(refused(inner).1.starts_with(page));
    read("select a from docs where a = (select max(a) from docs)");
}

/// `distinct` in a subquery changes nothing until the rows it makes one are
/// counted: with a `limit` it is the group it is outside one.
#[test]
fn a_subquerys_distinct_is_counted_by_its_page() {
    let inner = |list: &str, rest: &str| {
        format!("select a from docs where a in (select {list} from kids {rest})")
    };
    for page in [
        "limit 2",
        "offset 1",
        "limit $1",
        "order by doc limit 2",
        "where n > 1 limit 2",
    ] {
        let grouped = match page.split_once(" limit") {
            Some((before, _)) if before.starts_with("where") => {
                format!("{before} group by doc limit 2")
            }
            _ => format!("group by doc {page}"),
        };
        alike(&inner("distinct doc", page), &inner("doc", &grouped));
    }
    for rest in ["", "where n > 1", "order by doc", "offset 0"] {
        alike(&inner("distinct doc", rest), &inner("doc", rest));
    }
    // Rows made one each hold no field but their list's to order by: SQL
    // refuses the `n` too, and it was passed over with the word.
    let orders = "`distinct` orders by what its list names, and `n` is not in it";
    for text in [
        inner("distinct doc", "order by n desc limit 2"),
        inner("distinct doc", "order by doc, n offset 1"),
        "select distinct doc from kids order by n".into(),
    ] {
        assert_eq!(refused(&text).1, orders, "{text}");
    }
    read(&inner("distinct doc", "order by n desc"));
    read("select distinct doc, n from kids order by n limit 2");
    read("select distinct n + 1 as n from kids order by n");
    // A ranking's page is of its best rows, as it was: a group of a
    // `match`'s rows is in its keys' order, and a `near`'s is refused.
    for page in [
        "near v [1, 0] limit 2",
        "order by v <-> '[1, 0]' limit 2",
        "match t 'fox' limit 2",
        "near v [1, 0] match t 'fox' fuse limit 2",
    ] {
        alike(&inner("distinct doc", page), &inner("doc", page));
    }
    alike(
        &inner("distinct doc", "match t 'fox' order by doc limit 2"),
        &inner("doc", "match t 'fox' group by doc order by doc limit 2"),
    );
    // A definition stored with one passes the word over, as it did.
    #[cfg(feature = "statements")]
    {
        let of = |list: &str| format!("create statement s() scans as {}", inner(list, "limit 2"));
        let digest = |list: &str| fennec_ql::stored_definition(&of(list)).unwrap().0;
        assert_eq!(digest("distinct doc"), digest("doc"));
        let afresh = fennec_ql::definition(&of("distinct doc")).unwrap();
        assert_ne!(digest("doc"), afresh.digest().unwrap());
        let of = |list: &str| {
            let read = inner(list, "order by n limit 2");
            format!("create statement s() scans as {read}")
        };
        let digest = |list: &str| fennec_ql::stored_definition(&of(list)).unwrap().0;
        assert_eq!(digest("distinct doc"), digest("doc"));
    }
    // The answer SQL gives: a list of two, over rows that repeat the first.
    let mut db = Database::new();
    let mut run = |text: &str| {
        let mut last = None;
        for s in &parse(text).unwrap() {
            last = Some(db.execute(s).unwrap());
        }
        last.unwrap()
    };
    run("create collection docs (a int); create collection kids (doc int)");
    run("insert docs {a: 1}, {a: 2}, {a: 3}");
    run("insert kids {doc: 1}, {doc: 1}, {doc: 2}, {doc: 1}, {doc: 3}");
    let Response::Rows(r) = run(&inner("distinct doc", "order by doc limit 2")) else {
        panic!("rows")
    };
    let got: Vec<&Value> = r.rows.iter().map(|r| &r.values[0]).collect();
    assert_eq!(got, [&Value::Int(1), &Value::Int(2)]);
}

/// A default its parameter's type does not take was refused by the call
/// that left it out, a schedule's or a hook's long after.
#[cfg(feature = "statements")]
#[test]
fn a_default_is_its_types() {
    let of = |p: &str| format!("create statement s({p}) as get t where a = $a select a");
    for (p, says) in [
        ("$a int = 'x'", "the default of `a` is int, found text"),
        ("$a int = 1.5", "the default of `a` is int, found float"),
        ("$a text = 5", "the default of `a` is text, found int"),
        ("$a bool = 1", "the default of `a` is bool, found int"),
        ("$a [int] = ['x']", "the default of `a`, [int]: "),
        (
            "$a timestamp = 'yesterday'",
            "the default of `a`, timestamp: invalid timestamp: `yesterday`",
        ),
        ("$a vector<3> = [1, 2]", "the default of `a`, vector<3>: "),
    ] {
        let (at, words) = refused(&of(p));
        assert!(words.starts_with(says), "{p}: {words}");
        assert_eq!(at, "create statement s(".len() + p.len(), "{p}: {words}");
    }
    for p in [
        "$a int = 1",
        "$a int = 2.0",
        "$a float = 1",
        "$a int = null",
        "$a text = ''",
        "$a [int] = [1, 2]",
        "$a [float] = [0.5]",
        "$a timestamp = '2026-01-01'",
        "$a timestamp = 0",
        "$a vector<3> = [1, 2, 3]",
        "$a json = {b: 1}",
    ] {
        read(&of(p));
    }
}

/// `j.*` was the path of a key `*`: a column of nulls, a filter no row
/// passed, and in a document a member of that name.
#[test]
fn a_star_is_a_joins_tables() {
    let no_column = |text: &str, name: &str| {
        assert_eq!(
            refused(text).1,
            format!("`{name}.*` is no column: every one is `*`, a json field's `{name}.k`"),
            "{text}"
        );
    };
    for (clauses, name) in [
        ("select j.*", "j"),
        ("select a, j.k.*", "j.k"),
        ("select j.* as all", "j"),
        ("select lower(j.*) as x", "j"),
        ("select count(j.*)", "j"),
        ("select count(*) group j.*", "j"),
        ("where j.* = 1", "j"),
        ("where a = 1 and not j.k.* is null", "j.k"),
        ("order a, j.* desc", "j"),
        ("facet j.*", "j"),
        ("lookup u on t_id select j.*", "j"),
        (
            "select a lookup u on t_id lookup w on id = w_id select j.*",
            "j",
        ),
    ] {
        no_column(&format!("get t {clauses}"), name);
    }
    for (text, name) in [
        ("select t.* from t", "t"),
        ("select o.* every, a from t o", "o"),
        ("select o.j.* from t o join u on u.id = o.a", "j"),
        ("select o.* as every from t o join u on u.id = o.a", "o"),
        ("set t {a: 1} returning j.*", "j"),
        ("insert t {a: j.*}", "j"),
        ("update t set j.* = 0", "j"),
        ("create index on t (j.*) @hash", "j"),
    ] {
        no_column(text, name);
    }
    for text in ["put t {j.*: 5}", "set t {a: 1, j.*: 0} where a = 1"] {
        let found = "expected a field name, found `j.*`".to_string();
        assert_eq!(Some(refused(text)), text.find("j.*").map(|at| (at, found)));
    }
    fennec_ql::parse_select_list("lower(a) as x, j.*").unwrap_err();
    alike("select o.* from t o", "get t");
    read("select distinct o.* from t o join p on p.o_id = o.id");
    read("select o.* from t o join u on u.id = o.a");
    read("select o.*, u.name as who from t o join u on u.id = o.a");
    read("get t select j, j.k, a as \"every*\"");
    read("set t {a: 1} returning *");
}

/// What `@text(...)` holds is what it was given: a prefix shorter than the
/// shortest indexed is none, `b` is a share of 1, and each number is kept
/// to hundredths.
#[test]
fn a_text_indexs_numbers_are_kept_or_refused() {
    let of = |args: &str| format!("create collection t (body text @text({args}))");
    for (args, says) in [
        (
            "prefix=2",
            "`prefix=2` indexes no prefix: `prefix_min` is 3 unless given",
        ),
        (
            "prefix_max=1",
            "`prefix=1` indexes no prefix: `prefix_min` is 3 unless given",
        ),
        (
            "prefix=4, prefix_min=5",
            "`prefix=4` indexes no prefix: `prefix_min` is 5",
        ),
        (
            "prefix_min=2",
            "`prefix_min` is a `prefix`'s: `@text(prefix=6, prefix_min=2)`",
        ),
        ("b=4", "`b` must be between 0 and 1, got 4"),
        ("b=1.01", "`b` must be between 0 and 1, got 1.01"),
        ("b=-0.1", "`b` must be between 0 and 1, got -0.1"),
        ("k1=100.5", "`k1` must be between 0 and 100, got 100.5"),
        ("k1=1.234", "`k1` is kept to hundredths: 0.75, not 0.756"),
        ("k1=0.001", "`k1` is kept to hundredths: 0.75, not 0.756"),
        ("b=0.756", "`b` is kept to hundredths: 0.75, not 0.756"),
    ] {
        assert_eq!(refused(&of(args)).1, says, "{args}");
        let index = format!("create index on t (body) @text({args})");
        assert_eq!(refused(&index).1, says, "{args}");
    }
    for args in [
        "prefix=0",
        "prefix=0, prefix_min=5",
        "prefix=3",
        "prefix=6, prefix_min=2",
        "prefix=1, prefix_min=1",
        "k1=100, b=1",
        "k1=0, b=0",
    ] {
        read(&of(args));
    }
    // As an older server lists them, for its replica to make: the settings
    // as they act, and refused again in the next text of the thread.
    #[cfg(feature = "statements")]
    for (listed, acts) in [
        ("k1=0.9, b=4", "k1=0.9, b=1"),
        ("k1=0.9, b=0.4, prefix=2", "k1=0.9, b=0.4"),
        ("k1=0.9, b=0.4, prefix=4, prefix_min=5, chars", "chars"),
        (
            "k1=0.9, b=0.4, prefix=6, prefix_min=2",
            "prefix=6, prefix_min=2",
        ),
    ] {
        let made = fennec_ql::parse_listed(&of(listed)).expect(listed);
        assert_eq!([made], read(&of(acts))[..], "{listed}");
        assert_eq!(
            parse(&of(listed)).is_ok(),
            listed.contains("=6"),
            "{listed}"
        );
    }
    // Every hundredth is its own, read back as written.
    for n in 0..=100u16 {
        let text = of(&format!(
            "k1={}.{:02}, b={}.{:02}",
            n / 7,
            n % 100,
            n / 100,
            n % 100
        ));
        let Statement::CreateCollection { schema, .. } = &read(&text)[0] else {
            panic!("{text}")
        };
        let IndexKind::Text(spec) = &schema.fields[0].index else {
            panic!("{text}")
        };
        assert_eq!(
            (spec.k1_pct, spec.b_pct),
            (n / 7 * 100 + n % 100, n),
            "{text}"
        );
    }
}

/// No route and no policy finds a collection with no name.
#[test]
fn a_collection_has_a_name() {
    for text in [
        "create collection \"\" (a int)",
        "create table \"\" (a int)",
    ] {
        let e = parse(text).expect_err(text).to_string();
        assert_eq!(e, "query error: a collection has a name");
    }
    read("create collection \" \" (a int)");
}

/// `||` is read as `+`, and what refuses its two values names both: `j.keys
/// || $1` over two lists was told of a `+`, an operator its text had none of.
#[test]
fn a_refused_plus_is_named_in_both_spellings() {
    let mut db = Database::new();
    for s in parse(
        "create collection docs (n int, b text, j json);
         insert docs {n: 1, b: 'x', j: {keys: ['a']}}",
    )
    .unwrap()
    {
        db.execute(&s).unwrap();
    }
    let mut says = |text: &str| match db.execute(&parse_one(text).unwrap()) {
        Err(e) => e.to_string(),
        Ok(r) => panic!("{text}: {r:?}"),
    };
    let of = |op: &str, found: &str| {
        format!(
            "type error: `{op}` takes numbers, a timestamp and milliseconds, or (`+`) two \
             texts; found {found}"
        )
    };
    for op in ["||", "+"] {
        for (text, found) in [
            (
                format!("set docs {{j.keys: j.keys {op} ['b']}}"),
                "list and list",
            ),
            (format!("set docs {{n: n {op} 'x'}}"), "int and text"),
            (format!("get docs select b {op} n as k"), "text and int"),
        ] {
            assert_eq!(says(&text), of("+` or `||", found), "{text}");
        }
    }
    for op in ["-", "*", "/"] {
        assert_eq!(
            says(&format!("set docs {{n: n {op} 'x'}}")),
            of(op, "int and text")
        );
    }
    alike(
        "get docs select b || 'y' as k",
        "get docs select b + 'y' as k",
    );
}

/// SQL's column default was "expected `)`, found `default`": its refusal
/// says that a field has none, and what does its work.
#[test]
fn a_default_is_told_what_does_it() {
    for (text, name) in [
        ("create collection t (n int default 0)", "n"),
        (
            "create collection t (a int, m text DEFAULT 'x', k int)",
            "m",
        ),
        ("create collection t (n int required default 0)", "n"),
        ("create collection t (n int @sorted default 0, k int)", "n"),
        ("alter collection t add field n int default 0", "n"),
    ] {
        let (at, words) = refused(text);
        assert_eq!(Some(at), text.to_lowercase().find("default"), "{text}");
        assert_eq!(
            words,
            format!(
                "a field has no `default`: write `coalesce({name}, <value>)` where it is read, \
                 or the value in the `insert`"
            ),
            "{text}"
        );
    }
    // What it tells to write, and a field of the word's name.
    read("get t where coalesce(n, 0) = 0 select coalesce(n, 0) as n");
    read("insert t {n: 0}");
    read("create collection t (default int, n int)");
}

/// A mark is read back under its label alone. `highlight(b) as found` was
/// "unknown command `as`", and SQL's list, its `from` after it, was told
/// that `highlight(...)` names no collection.
#[test]
fn a_mark_takes_no_other_name() {
    for (text, name, label) in [
        (
            "get t match b 'x' select highlight(b) as found",
            "as found",
            "highlight(b)",
        ),
        (
            "get t match b 'x' select highlight(b, '<b>', '</b>') AS found, a",
            "AS found",
            "highlight(b)",
        ),
        (
            "get t match b 'x' select a as k, snippet(b, 20) as found",
            "as found",
            "snippet(b)",
        ),
        (
            "get t match b 'x' select *, highlight(b) as found",
            "as found",
            "highlight(b)",
        ),
        (
            "select highlight(b) as found from t match b 'x'",
            "as found",
            "highlight(b)",
        ),
        (
            "select highlight(b) found from t match b 'x'",
            "found",
            "highlight(b)",
        ),
        (
            "select snippet(b, 20) found, a from t match b 'x'",
            "found",
            "snippet(b)",
        ),
    ] {
        let (at, words) = refused(text);
        assert_eq!(Some(at), text.find(name), "{text}: {words}");
        assert_eq!(
            words,
            format!("the column is named `{label}` and takes no other name"),
            "{text}"
        );
    }
    alike(
        "select highlight(b), a k from t match b 'x'",
        "get t match b 'x' select highlight(b), a as k",
    );
    read("get t select highlight(b) match b 'x'");
    // A mark at a line's end leaves the statement as whole as it was: what
    // the next line holds names nothing.
    for text in [
        "get t match b 'x' select highlight(b)",
        "get t match b 'x' select highlight(b);",
        "get t match b 'x' select highlight(b)\ncollections",
    ] {
        assert!(!fennec_ql::reading(text).open, "{text}");
    }
}

/// A `-` after a name is a token of its own, and `has`, `between` and
/// `then` are names: the least int after one was "invalid integer
/// `9223372036854775808`", the number its `-` was taken off, where after
/// `=`, or in a list, it was read.
#[test]
fn the_least_int_is_read_after_any_word() {
    const LEAST: &str = "-9223372036854775808";
    let mut db = Database::new();
    for s in parse_exact(
        "create collection t (n int, l [int]);
         insert t {n: -9223372036854775808, l: [-9223372036854775808, 1]}, {n: 5, l: [5]}",
    )
    .unwrap()
    {
        db.execute(&s).unwrap();
    }
    let mut ids = |text: &str| match db.execute(&parse_one(text).unwrap()) {
        Ok(Response::Rows(r)) => r.rows.iter().map(|r| r.id).collect::<Vec<_>>(),
        r => panic!("{text}: {r:?}"),
    };
    for (cond, want) in [
        ("n = ?", vec![1]),
        ("l has ?", vec![1]),
        ("n between ? and 4", vec![1]),
        ("n not between ? and 4", vec![2]),
        ("n between ? and ?", vec![1]),
        ("n in (?, 5)", vec![1, 2]),
        ("n = 5 or ? = n", vec![1, 2]),
        ("not ? = n", vec![2]),
        ("n = case when n < 0 then ? else 5 end", vec![1, 2]),
        ("n = 5 + ? + -5", vec![1]),
        // Below any int there is, and above it.
        ("n < ?", vec![]),
        ("n >= ?", vec![1, 2]),
    ] {
        // With a space after the `-` too, as any other number takes one.
        for least in [LEAST, "- 9223372036854775808", "-9_223_372_036_854_775_808"] {
            let text = format!("get t where {} order id", cond.replace('?', least));
            assert_eq!(ids(&text), want, "{text}");
        }
        // The value is the one a parameter holds, as any literal's is.
        let text = |v: &str| format!("get t where {} order id", cond.replace('?', v));
        assert_eq!(ids(&text("-9223372036854775807 - 1")), want, "{cond}");
    }
    alike(
        &format!("get t select {LEAST} as k order case when n = 1 then {LEAST} else 2 end"),
        "get t select (-9223372036854775808) as k \
         order case when n = 1 then (-9223372036854775808) else 2 end",
    );
    // What stays refused, in the words it was: the number with no `-` of its
    // own, and any past it.
    for (text, at, number) in [
        (
            "get t where n = 9223372036854775808",
            16,
            "9223372036854775808",
        ),
        (
            "get t where n - 9223372036854775808 = 1",
            16,
            "9223372036854775808",
        ),
        (
            "get t where n -9223372036854775808 = 1",
            15,
            "9223372036854775808",
        ),
        (
            "get t where l has -9223372036854775809",
            19,
            "9223372036854775809",
        ),
        (
            "get t where n = -9223372036854775809",
            16,
            "-9223372036854775809",
        ),
    ] {
        let words = format!("invalid integer `{number}`");
        assert_eq!(refused(text), (at, words), "{text}");
    }
    for text in [
        "get t limit -9223372036854775808",
        "get t match b 'x' fuzzy -9223372036854775808",
    ] {
        parse(text).expect_err(text);
    }
}

/// The row an `insert` or a `put` makes has no id until it is written: `id`
/// in one of its values stored 0, `id + 1` stored 1, and an upsert offering
/// `root = id` wrote 0 over the row held -- where every other field's name
/// there is refused, as PostgreSQL and SQLite refuse this one.
#[test]
fn a_row_being_made_has_no_id_to_read() {
    const WHY: &str = "`id`: the row has no id yet -- write the number, or take the one it is \
                       given with `returning id`";
    for (text, at) in [
        ("insert into m (id, root) values (54, id)", 37),
        ("insert into m (root) values (1), (id + 1)", 34),
        ("insert m {root: id}", 16),
        ("insert into m values {root: id}", 28),
        ("put m {id: 5, root: id}", 20),
        ("put m {a: 1} {root: id}", 20),
        ("put m [{a: 1}, {root: 1 + id}]", 26),
        ("insert m {root: case when a = 1 then id else 2 end}", 37),
        ("insert m {root: coalesce(null, id)} if absent", 31),
        (
            "insert into m (id, root) values (54, id) on conflict (id) do update set root = id",
            37,
        ),
    ] {
        assert_eq!(refused(text), (at, WHY.to_string()), "{text}");
    }
    // The row held has one, and an inner `get` its own; a field of the name
    // is a field, and the id asked for back is the one the row got.
    for text in [
        "insert into m (id, root) values (54, 54) on conflict (id) do update set root = id",
        "insert m {id: 54, root: 54} if absent else set {root: id, was: new.id}",
        "insert m {root: 1} returning id, root",
        "insert m {id: 1}; set m {root: id} where root = id",
        "insert m {id: $1, root: $1}",
        "set m {root: id}",
        "insert m {n: idx}",
    ] {
        read(text);
    }
    // Stored and read back, a number the writer said.
    let mut db = Database::new();
    let mut run =
        |text: &str| -> fennec_core::error::Result<Response> { db.execute(&parse_one(text)?) };
    run("create collection m (root int)").unwrap();
    run("insert m {root: id}").expect_err("a row with no id");
    run("insert into m (id, root) values (54, 54)").unwrap();
    let set =
        "insert into m (id, root) values (54, 1) on conflict (id) do update set root = id + 1";
    run(set).unwrap();
    match run("get m select id, root").unwrap() {
        Response::Rows(r) => {
            assert_eq!(r.rows.len(), 1);
            assert_eq!(r.rows[0].values, [Value::Int(54), Value::Int(55)]);
        }
        r => panic!("{r:?}"),
    }
}

/// In a body bound to writes a bare `id` is the `new.id` its writer forgot:
/// the refusal names it, the `old.id` of a row taken out alike.
#[cfg(feature = "statements")]
#[test]
fn a_bound_bodys_insert_reads_the_id_of_the_row_written() {
    for (event, row) in [
        ("insert", "`new.id`, the id of the row written"),
        ("insert or set", "`new.id`, the id of the row written"),
        ("del", "`old.id`, the id of the row taken out"),
    ] {
        let text = format!("create statement s after {event} m as insert log {{k: id}}");
        let (_, why) = refused(&text);
        assert_eq!(
            why,
            format!("`id`: the row has no id yet -- write {row}"),
            "{text}"
        );
        // One stored before opens, and its body reads as it did.
        fennec_ql::stored_definition(&text).unwrap_or_else(|e| panic!("{text}: {e}"));
    }
    let (_, why) = refused("create statement s() public as insert log {k: id}");
    assert!(why.contains("write the number"), "{why}");
    for text in [
        "create statement s after insert m as insert log {k: new.id}",
        "create statement s after set m as set log {k: id} where k = new.id",
    ] {
        read(text);
    }
}

/// Any other field of the row forgotten so was taken as the statement was
/// defined, and then every write to the collection it is bound to was
/// refused, in words that say nothing of the `new.` it wants.
#[cfg(feature = "statements")]
#[test]
fn a_bound_bodys_insert_reads_no_bare_field() {
    // `~` stands before the name, at the refusal's place.
    for (text, name, row) in [
        ("after insert m as insert log {w: ~p}", "p", "new"),
        ("after insert or set m as insert log {w: ~p}", "p", "new"),
        ("after set m as insert log {w: ~p}", "p", "new"),
        ("after del m as insert log {w: ~p}", "p", "old"),
        (
            "after insert m as insert into log (w) values (~p)",
            "p",
            "new",
        ),
        ("after insert m as insert log {a: 1}, {w: ~p}", "p", "new"),
        ("after insert m as insert log [{a: 1}, {w: ~p}]", "p", "new"),
        (
            "after insert m as insert log {w: new.p || ' ' || ~q}",
            "q",
            "new",
        ),
        ("after insert m as insert log {w: lower(~p)}", "p", "new"),
        (
            "after insert m as insert log {w: ~meta.lang}",
            "meta.lang",
            "new",
        ),
        (
            "after insert m as insert log {w: case when ~n = 1 then 'a' end}",
            "n",
            "new",
        ),
        ("after insert m as insert log {w: ~q} if absent", "q", "new"),
        (
            "after insert m as begin set log {w: p} where k = 1; insert log {w: ~p} end",
            "p",
            "new",
        ),
    ] {
        let text = format!("create statement s {text}");
        let at = text.find('~').expect("a mark");
        let text = text.replace('~', "");
        let why = format!(
            "`{name}`: a row being made has no field to read -- write `{row}.{name}`, or \
             `'{name}'` for the text"
        );
        assert_eq!(refused(&text), (at, why), "{text}");
        // One stored before opens, and reads as it did.
        fennec_ql::stored_definition(&text).unwrap_or_else(|e| panic!("{text}: {e}"));
    }
    // Of a statement that is called, or that a schedule or a hook runs, each run
    // was refused.
    for (text, name) in [
        ("($a int) public as insert log {k: $a, w: ~p}", "p"),
        ("() public as insert into log (w) values (~p)", "p"),
        ("() public as insert log {w: ~new.p}", "new.p"),
        (
            "() public as begin set log {w: p} where k = 1; insert log {w: ~meta.lang}; end",
            "meta.lang",
        ),
        ("every 1h as insert log {w: ~p}", "p"),
        (
            "($ref text from event.id) on hook pay as insert log {k: $ref, w: ~p}",
            "p",
        ),
    ] {
        let text = format!("create statement s {text}");
        let at = text.find('~').expect("a mark");
        let text = text.replace('~', "");
        let why = format!(
            "`{name}`: a row being made has no field to read -- write `'{name}'` for the text, or \
             `${}` for an argument",
            name.split('.').next().unwrap()
        );
        assert_eq!(refused(&text), (at, why), "{text}");
        fennec_ql::stored_definition(&text).unwrap_or_else(|e| panic!("{text}: {e}"));
    }
    // The row a `set` writes over is read, and what an inner `get` reads;
    // a constant, `now()` and the row's own values are no field's name.
    for body in [
        "insert log {k: new.p} if absent",
        "set log {w: p} where k = new.k",
        "begin insert log {k: new.p}; set log {w: p} where k in (get m where p = 1 select k) end",
        "insert log {w: 'p', at: now(), ok: true, n: null}",
        "insert log {w: NEW.p, x: new.meta.lang}",
    ] {
        read(&format!("create statement s after insert m as {body}"));
    }
}

/// A stored definition's text reads as it did when it was defined, whatever
/// is refused of one written now: else the database it is in would open with
/// the statement broken, and a bound one's collection take no write.
#[cfg(feature = "statements")]
#[test]
fn a_stored_definition_reads_as_it_did() {
    use fennec_ql::{definition, stored_definition};
    // Each beside a text of the same tree, where one is written. The three
    // read otherwise now, a number after `by`, a key the list names and a
    // page's `distinct`, are held in their own tests.
    for (body, same) in [
        ("get t where a = 1 or 2 select a", None),
        ("del t where 'a = 1'", None),
        ("get t select a order 'a'", None),
        ("get t select count(*) as n group $1", None),
        (
            "select count(*) from t limit 1",
            Some("get t select count(*) limit 1"),
        ),
        (
            "get t where a = 2026-01-01 select a",
            Some("get t where a = 2026 - 1 - 1 select a"),
        ),
        (
            r"get t where a = '\u00e9\d' select a",
            Some("get t where a = 'u00e9d' select a"),
        ),
        (
            r"get t where a = 'C:\backup\files' select a",
            Some("get t where a = 'C:backupfiles' select a"),
        ),
        (
            r#"get t where a = 'it\'s \"new\"\n\t\r\0\/\.' select a"#,
            Some(r#"get t where a = "it's \"new\"\n\t\r\0/." select a"#),
        ),
        (
            "select upper(a) as a, count(*) as n from t group by a",
            Some("get t select upper(a) as a, count(*) as n group a"),
        ),
        (
            "select lower(z.a) as a, count(*) as n from t z group by z.a having z.a > 'b' order by z.a",
            Some("get t select lower(a) as a, count(*) as n group a having a > 'b' order a"),
        ),
        (
            "select t.a from t left join u using (k) left join v using (k)",
            Some("select t.a from t left join u on t.k = u.k left join v on u.k = v.k"),
        ),
        (
            "select t.a, u.b from t join u on u.k is not distinct from t.k",
            Some("select t.a, u.b from t join u on u.k = t.k"),
        ),
        (
            "select t.a from t where exists (select 1 from u where u.k is not distinct from t.k)",
            Some("select t.a from t where exists (select 1 from u where u.k = t.k)"),
        ),
        (
            "select a + 30d, b isnull from t",
            Some("get t select a + 30 as d, b as isnull"),
        ),
        (
            "get t where lower(\"b\") <> $1 and coalesce(\"c\", false) select a",
            Some("get t where lower('b') <> $1 and coalesce('c', false) select a"),
        ),
        (
            "update t set a = \"b\", c = (\"d\") || lower(\"e\") where id = 1",
            Some("update t set a = 'b', c = 'd' || lower('e') where id = 1"),
        ),
        (
            "get t select a where flags # 4 = 0\n order a",
            Some("get t select a where flags\n order a"),
        ),
        (
            "get t select a where j #>> '{k}' = 'x'\n order a",
            Some("get t select a where j\n order a"),
        ),
        (
            "get t select bucket(at, 1M) as m",
            Some("get t select bucket(at, 1m) as m"),
        ),
        ("get t select j.*, a, j.* as b", None),
        ("get t where j.* = 1 order j.* select a", None),
        ("set t {j.*: 1} where a = 1", None),
        ("select distinct doc from kids order by n", None),
    ] {
        let text = |body: &str| format!("create statement s($p text) public scans as {body}");
        let (digest, _) = stored_definition(&text(body)).unwrap_or_else(|e| panic!("{body}: {e}"));
        if let Some(same) = same {
            let want = definition(&text(same)).unwrap().digest().unwrap();
            assert_eq!(digest, want, "{body}");
        }
        definition(&text(body)).expect_err(body);
    }
    // The signature's parts too.
    for text in [
        "create statement s($p int = 'x') as get t where a = $p select a",
        "create statement s($p text) check $p = 'a' or 'b' as get t select a",
        "create statement s($p text) check $p as get t select a",
        "create statement s every 1M as del t where a = 1",
        "create statement s after insert t where 'x' as insert u {a: 1}",
        "create statement s on hook h where 'x' as insert u {a: 1}",
    ] {
        stored_definition(text).unwrap_or_else(|e| panic!("{text}: {e}"));
        assert!(definition(text).is_err(), "{text}");
    }
    let every = |iv: &str| format!("create statement s every {iv} as del t where a = 1");
    assert_eq!(
        stored_definition(&every("1M")).unwrap().0,
        stored_definition(&every("1m")).unwrap().0
    );
}
