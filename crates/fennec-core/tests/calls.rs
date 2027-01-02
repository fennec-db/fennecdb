//! Named statements called (`docs/design/named-statements.md`, slice 3):
//! a call is one block, judged statement, claims, arguments, `check` and
//! whether it can run, each before the next; its answer is the last
//! statement's; `--call-max-rows` puts back a call that reached for more;
//! and a definition is held to the fields it names and, where it writes,
//! to an index narrowing each statement or its `scans`.

use fennec_core::prelude::*;

const SCHEMA: &str = "create collection accounts (owner text @hash, balance int);
create collection entries (src int, dst int, amount int, by text)";

const TRANSFER: &str = "create statement transfer($from int, $to int, $amount int)
  claims (sub text)
  check $amount > 0 and $from != $to
as begin
  get accounts select id where id = $from and owner = $jwt.sub
    limit 1 require 1 else 'not your account';
  set accounts {balance: balance - $amount} where id = $from and balance >= $amount
    require 1 else 'insufficient funds';
  set accounts {balance: balance + $amount} where id = $to
    require 1 else 'no such account';
  insert entries {src: $from, dst: $to, amount: $amount, by: $jwt.sub}
    returning id, amount
end";

fn run(db: &mut Database, text: &str) -> Result<Response> {
    let mut last = Response::Affected(0);
    for s in fennec_ql::parse(text).expect("parse") {
        last = db.execute(&s)?;
    }
    Ok(last)
}

/// A ledger: alice holds 1 with 100, bob 2 with 50, and `transfer`.
fn ledger() -> Database {
    fennec_ql::install();
    let mut db = Database::new();
    run(&mut db, SCHEMA).unwrap();
    run(
        &mut db,
        "put accounts {owner: 'alice', balance: 100}; put accounts {owner: 'bob', balance: 50}",
    )
    .unwrap();
    run(&mut db, TRANSFER).unwrap();
    db
}

fn balances(db: &Database) -> Vec<Value> {
    let s = fennec_ql::parse_one("get accounts select balance order id").unwrap();
    let r = db.query(&s, &[]).unwrap();
    r.rows()
        .unwrap()
        .rows
        .iter()
        .map(|r| r.values[0].clone())
        .collect()
}

fn entries(db: &Database) -> usize {
    let s = fennec_ql::parse_one("get entries select id").unwrap();
    db.query(&s, &[]).unwrap().rows().unwrap().rows.len()
}

#[test]
fn a_call_is_one_block_answering_its_last_statement() {
    let mut db = ledger();
    let before = db.change_seq();
    let r = run(
        &mut db,
        "call transfer {from: 1, to: 2, amount: 30} as {sub: 'alice'}",
    )
    .unwrap();
    let rows = r.rows().expect("the insert's returning");
    assert_eq!(rows.columns, ["id", "amount"]);
    assert_eq!(rows.rows[0].values[1], Value::Int(30));
    assert_eq!(balances(&db), [Value::Int(70), Value::Int(80)]);
    // Three writes, one block: the counter moves by its writes, at once.
    assert_eq!(db.change_seq(), before + 3);
    // SQL's `CALL` by place, and a parameter's object, are the same call.
    run(
        &mut db,
        "CALL transfer(1, 2, amount => 5) as {sub: 'alice'}",
    )
    .unwrap();
    let by_param = fennec_ql::parse_one("call transfer $1 as $2").unwrap();
    let args = fennec_core::json::parse_json(r#"{"from": 1, "to": 2, "amount": 5}"#).unwrap();
    let claims = fennec_core::json::parse_json(r#"{"sub": "alice"}"#).unwrap();
    db.execute_with(&by_param, &[args, claims]).unwrap();
    assert_eq!(balances(&db), [Value::Int(60), Value::Int(90)]);
    assert_eq!(entries(&db), 3);
}

#[test]
fn a_guard_puts_the_whole_call_back_with_its_reason() {
    let mut db = ledger();
    let before = db.change_seq();
    for (call, reason) in [
        (
            "call transfer {from: 1, to: 2, amount: 500} as {sub: 'alice'}",
            "insufficient funds",
        ),
        (
            "call transfer {from: 1, to: 9, amount: 5} as {sub: 'alice'}",
            "no such account",
        ),
        (
            "call transfer {from: 1, to: 2, amount: 5} as {sub: 'bob'}",
            "not your account",
        ),
    ] {
        let e = run(&mut db, call).unwrap_err();
        assert!(matches!(e, Error::Unmet(_)), "{call}: {e}");
        assert_eq!(e.reason(), Some(reason), "{call}");
    }
    assert_eq!(balances(&db), [Value::Int(100), Value::Int(50)]);
    assert_eq!((entries(&db), db.change_seq()), (0, before));
}

/// A claim missing, `null`, `""`, an empty list or of another type is one
/// the caller lacks: 403, nothing run.
#[test]
fn a_claim_null_empty_or_mistyped_is_missing_and_nothing_runs() {
    let mut db = ledger();
    let before = db.change_seq();
    for claims in [
        "",
        " as {}",
        " as {sub: null}",
        " as {sub: ''}",
        " as {sub: []}",
        " as {sub: 7}",
        " as {sub: ['alice']}",
        " as {sub: {name: 'alice'}}",
        " as {name: 'alice'}",
    ] {
        let text = format!("call transfer {{from: 1, to: 2, amount: 5}}{claims}");
        let e = run(&mut db, &text).unwrap_err();
        assert!(
            matches!(&e, Error::Denied(m) if m.contains("`sub`")),
            "{text}: {e}"
        );
    }
    assert_eq!(balances(&db), [Value::Int(100), Value::Int(50)]);
    assert_eq!(db.change_seq(), before);
}

/// Each argument is read by its parameter's type: one missing, extra,
/// given twice, null or of another type is a query error naming it.
#[test]
fn the_arguments_are_held_to_the_signature() {
    let mut db = ledger();
    let before = db.change_seq();
    for (args, names) in [
        ("{from: 1, to: 2}", "`amount`"),
        ("{from: 1, to: 2, amount: 5, memo: 'x'}", "`memo`"),
        ("{from: 1, to: 2, amount: null}", "`amount`"),
        ("{from: 1, to: 2, amount: 'five'}", "`amount`"),
        ("{from: 1, to: 2, amount: 5.5}", "`amount`"),
    ] {
        let text = format!("call transfer {args} as {{sub: 'alice'}}");
        let e = run(&mut db, &text).unwrap_err();
        assert!(
            matches!(&e, Error::Query(m) if m.contains(names)),
            "{text}: {e}"
        );
    }
    let e = run(&mut db, "CALL transfer(1, 2, 3, 4) as {sub: 'alice'}").unwrap_err();
    assert!(e.to_string().contains("takes 3 arguments"), "{e}");
    let e = run(&mut db, "CALL transfer(1, 2, from => 3) as {sub: 'alice'}").unwrap_err();
    assert!(e.to_string().contains("twice"), "{e}");
    // `check`, last, over values already typed.
    let e = run(
        &mut db,
        "call transfer {from: 1, to: 2, amount: 0} as {sub: 'alice'}",
    )
    .unwrap_err();
    assert!(
        matches!(&e, Error::Query(m) if m.contains("`check`")),
        "{e}"
    );
    // The claims before the arguments: a caller that may never run it is
    // told nothing of its signature.
    let e = run(&mut db, "call transfer {memo: 'x'}").unwrap_err();
    assert!(matches!(e, Error::Denied(_)), "{e}");
    assert_eq!(db.change_seq(), before);
    // A statement no database holds.
    assert_eq!(
        run(&mut db, "call nothing").unwrap_err(),
        Error::NotFound("statement `nothing`".into())
    );
}

/// A call examines at most `--call-max-rows` rows: past it the block is
/// put back and the call refused naming the bound, never answered from
/// the rows it reached.
#[test]
fn a_call_past_its_rows_is_put_back() {
    let mut db = ledger();
    run(
        &mut db,
        "create statement interest() public scans as
           set accounts {balance: balance + 1} where balance >= 0",
    )
    .unwrap();
    db.set_call_max_rows(1);
    let before = db.change_seq();
    let e = run(&mut db, "call interest").unwrap_err();
    assert!(e.to_string().contains("--call-max-rows"), "{e}");
    assert_eq!(balances(&db), [Value::Int(100), Value::Int(50)]);
    assert_eq!(db.change_seq(), before);
    // A transfer reads three rows, one by each of its guards and writes.
    let transfer = "call transfer {from: 1, to: 2, amount: 5} as {sub: 'alice'}";
    assert!(run(&mut db, transfer).is_err());
    db.set_call_max_rows(3);
    run(&mut db, transfer).unwrap();
    run(&mut db, "call interest").unwrap();
    assert_eq!(balances(&db), [Value::Int(96), Value::Int(56)]);
    // The bound is a call's alone: a statement sent alone scans as ever.
    run(
        &mut db,
        "set accounts {balance: balance - 1} where balance >= 0",
    )
    .unwrap();
}

/// A definition names fields its collections hold, and a writing body
/// reads each collection through an index -- or says `scans`.
#[test]
fn a_definition_is_held_to_its_fields_and_its_plan() {
    let mut db = ledger();
    let e = run(
        &mut db,
        "create statement s() public as set accounts {balanse: 0} where id = 1",
    )
    .unwrap_err();
    assert!(e.to_string().contains("holds no field `balanse`"), "{e}");
    // An insert's fields too: a misspelt one was the call's 404, or, bound
    // to another collection's writes, theirs.
    for (body, at, field) in [
        ("insert entries {src: 1, dts: 2}", 1, "dts"),
        (
            "begin insert entries {src: 1}; insert entries [{src: 1}, {dts: 2}] end",
            2,
            "dts",
        ),
    ] {
        for head in ["() public", " after set accounts"] {
            let e = run(&mut db, &format!("create statement s{head} as {body}")).unwrap_err();
            let want = format!(
                "statement `s`, statement {at} of its body: `entries` holds no field `{field}`"
            );
            assert_eq!(e, Error::Query(want), "{head} {body}");
        }
    }
    run(
        &mut db,
        "create statement s0() public as insert entries {id: 1, src: 2, dst: 3, amount: 4}",
    )
    .unwrap();
    run(&mut db, "drop statement s0").unwrap();
    let e = run(
        &mut db,
        "create statement s($b int) public as del accounts where balance = $b",
    )
    .unwrap_err();
    assert!(e.to_string().contains("`scans`"), "{e}");
    for ok in [
        "create statement s1($b int) public scans as del accounts where balance = $b",
        "create statement s2($o text) public as del accounts where owner = $o",
        "create statement s3($b int) as get accounts select id where balance = $b",
        "create statement s4($i int) public as del accounts where id = $i",
    ] {
        run(&mut db, ok).unwrap_or_else(|e| panic!("{ok}: {e}"));
    }
    let list = run(&mut db, "statements").unwrap();
    let names: Vec<_> = list
        .rows()
        .unwrap()
        .rows
        .iter()
        .map(|r| r.values[0].clone())
        .collect();
    assert_eq!(names.len(), 5);
    let d = run(&mut db, "describe statement transfer").unwrap();
    let rs = d.rows().unwrap();
    let at = |c: &str| rs.columns.iter().position(|x| x == c).unwrap();
    let row = &rs.rows[0].values;
    assert_eq!(row[at("writes")], Value::Bool(true));
    assert_eq!(
        row[at("signature")],
        Value::Text("($from int, $to int, $amount int) claims (sub text)".into())
    );
    assert_eq!(row[at("broken")], Value::Null);
}

/// The three ways a comparison is written that its fields' types alone
/// decide, in `text` and in the refusal `why`, each of a `<`.
fn compared(text: &str, why: &str) -> [(String, String); 3] {
    ["<", "=", "!="].map(|op| {
        let (text, why) = (text.replace(" < ", &format!(" {op} ")), why.to_string());
        (text, why.replace("`<`", &format!("`{op}`")))
    })
}

/// A body's comparisons are held to the kinds of their fields as it is
/// defined, an argument and a claim by the type each declares: one of an int
/// with a text reached every row at each call, or none. So is a `check`'s,
/// over those alone: `check $n < '100'` let every call through. A text beside
/// a time is asked at the call, by what it holds, before anything of the body
/// runs.
#[test]
fn a_definition_compares_a_field_with_its_own_kind() {
    let mut db = ledger();
    run(
        &mut db,
        "create collection events (at timestamp @sorted, n int, data json)",
    )
    .unwrap();
    let int = "`balance` is int, and";
    let every = "is text: `<` between them holds for every row or for none";
    let time = "names no time: `at` is compared with an ISO time, `2026-12-25T07:00:00Z`, or \
                epoch milliseconds";
    for (body, at, why) in [
        (
            "($b text) public scans as del accounts where balance < $b",
            1,
            format!("{int} $b {every}"),
        ),
        (
            "() claims (sub text) as get accounts select id where balance < $jwt.sub",
            1,
            format!("{int} $jwt.sub {every}"),
        ),
        (
            "() public scans as begin insert events {n: 1}; del events where at < 'yesterday' end",
            2,
            format!("`yesterday` {time}"),
        ),
        (
            "($n int) public as set events {n: case when n < 'x' then 1 else 2 end} \
             where id = $n",
            1,
            format!("`n` is int, and 'x' {every}"),
        ),
    ] {
        for (body, why) in compared(body, &why) {
            let e = run(&mut db, &format!("create statement s{body}")).unwrap_err();
            let want = format!("statement `s`, statement {at} of its body: {why}");
            assert_eq!(e, Error::Query(want), "{body}");
        }
    }
    let get = "as get accounts select id where id = 1";
    for (check, why) in [
        (
            "($n int) check $n < '100'",
            format!("`$n` is int, and '100' {every}"),
        ),
        (
            "($n int) check '100' > $n * 2 and $n > 0",
            format!(
                "`$n * 2` is a number, and '100' {}",
                every.replace('<', ">")
            ),
        ),
        (
            "($t text) check $t < 5",
            "`$t` is text, and 5 is int: `<` between them holds for every row or for none".into(),
        ),
        (
            "($at timestamp) check $at < 'yesterday'",
            format!("`yesterday` {time}").replace("`at`", "`$at`"),
        ),
        (
            "($n int, $t text) check $n < $t",
            format!("`$n` is int, and $t {every}"),
        ),
        (
            "() claims (level int) check $jwt.level < 'x'",
            format!("`$jwt.level` is int, and 'x' {every}"),
        ),
    ] {
        for (check, why) in compared(check, &why) {
            let e = run(&mut db, &format!("create statement s{check} {get}")).unwrap_err();
            let want = format!("statement `s`, its `check`: {why}");
            assert_eq!(e, Error::Query(want), "{check}");
        }
    }
    // Each value an `in` lists, and what looks into neither a list nor a text.
    for (part, body, why) in [
        (
            "its `check`",
            "($n int) check not $n in [1, '2'] as get accounts select id where id = $n",
            "`$n` is int, and '2' is text: `=` between them holds for every row or for none",
        ),
        (
            "its `check`",
            "($n int) check $n in ['1', '2'] as get accounts select id where id = $n",
            "`$n` is int, and '1' is text: `=` between them holds for every row or for none",
        ),
        (
            "statement 1 of its body",
            "($b text) public scans as del accounts where not balance in [5, $b]",
            "`balance` is int, and $b is text: `=` between them holds for every row or for none",
        ),
        (
            "statement 1 of its body",
            "($b [text]) as get accounts select id where balance in $b",
            "`balance` is int, and $b is [text]: `=` between them holds for every row or for none",
        ),
        (
            "statement 1 of its body",
            "($b int) as get accounts select id where balance has $b",
            "`balance` is int, not a list: `has` finds nothing",
        ),
    ] {
        let e = run(&mut db, &format!("create statement s{body}")).unwrap_err();
        assert_eq!(
            e,
            Error::Query(format!("statement `s`, {part}: {why}")),
            "{body}"
        );
    }
    // An alternative finds nothing, and the other side goes on.
    let either =
        "create statement either($b text) as get accounts select id where balance = $b or \
                  owner = $b";
    run(&mut db, either).unwrap();
    let r = run(&mut db, "call either('alice')").unwrap();
    assert_eq!(r.rows().unwrap().rows.len(), 1);
    run(
        &mut db,
        &format!(
            "create statement s($n int, $t text, $at timestamp) check $n < 100 and $t < 'x' \
             and $at < $t and $at < now() and $at < '2030-01-01' {get};
             create statement j($d json) check $d < 'x' and coalesce($d, 0) < 'x' \
             and lower($d) < 5 {get}"
        ),
    )
    .unwrap();
    run(
        &mut db,
        "create statement kept($n int, $f float, $t text, $at timestamp, $d json) public scans
         as begin
           del events where n < $f and n >= $n and at < $t and data.x < $t and data < $d;
           insert events {n: $n};
           get events select id where at < $at or at between $t and $n
         end",
    )
    .unwrap();
    let count = |db: &mut Database| match run(db, "get events count").unwrap() {
        Response::Rows(rs) => rs.rows[0].values[0].clone(),
        r => panic!("{r:?}"),
    };
    let e = run(&mut db, "call kept(1, 2.5, 'yesterday', now(), 1)").unwrap_err();
    let want = format!("statement `kept`, statement 1 of its body: `yesterday` {time}");
    assert_eq!(e, Error::Query(want));
    assert_eq!(count(&mut db), Value::Int(0));
    run(&mut db, "call kept(1, 2.5, '2026-01-01', now(), 1)").unwrap();
    run(
        &mut db,
        "call kept(1, 2.5, '2026-01-01T00:00:00Z', 0, {k: 1})",
    )
    .unwrap();
    assert_eq!(count(&mut db), Value::Int(2));
}

/// `db`'s file with the called statements `stored` after it, each a text and
/// the collections it depends on, as a version that asked their definitions
/// nothing of today's wrote them.
pub(crate) fn with_stored(db: &Database, stored: &[(&str, &[&str])]) -> Database {
    use fennec_core::codec::{encode_str, put_uvarint};
    let mut file = db.snapshot();
    for (i, (text, depends)) in stored.iter().enumerate() {
        let def = fennec_ql::definition(text).unwrap();
        let mut body = vec![1u8];
        put_uvarint(&mut body, 0);
        put_uvarint(&mut body, db.change_seq() + 1 + i as u64);
        put_uvarint(&mut body, fennec_core::named::GRAMMAR_EPOCH as u64);
        body.extend_from_slice(&def.digest().unwrap().to_le_bytes());
        encode_str(&mut body, &def.name);
        put_uvarint(&mut body, depends.len() as u64);
        for c in *depends {
            encode_str(&mut body, c);
        }
        encode_str(&mut body, text);
        file.extend_from_slice(&fennec_core::engine::record(13, 0, &body));
    }
    let mut db = Database::new();
    db.load(&file).unwrap();
    for s in db.statements().iter() {
        assert_eq!(s.broken, None, "{}", s.name);
    }
    db
}

/// A definition stored before its comparisons were asked opens as it was,
/// and is refused at its call in the words its definition now is, nothing of
/// it run: the rows a purge of it took were never the ones it names.
#[test]
fn a_statement_stored_before_is_held_to_its_kinds_at_its_call() {
    for op in ["<", "=", "!="] {
        let mut db = with_stored(
            &ledger(),
            &[
                (
                    &format!(
                        "create statement purge() public scans as begin insert entries {{src: 1}}; \
                         del accounts where balance {op} 'x' end"
                    ),
                    &["accounts", "entries"],
                ),
                (
                    &format!(
                        "create statement low() as get accounts select id where balance {op} 'x'"
                    ),
                    &["accounts"],
                ),
            ],
        );
        for (name, at) in [("purge", 2), ("low", 1)] {
            let want = format!(
                "statement `{name}`, statement {at} of its body: `balance` is int, and 'x' is \
                 text: `{op}` between them holds for every row or for none"
            );
            // Asked anew each time: what is refused is never kept.
            for _ in 0..2 {
                let e = run(&mut db, &format!("call {name}()")).unwrap_err();
                assert_eq!(e, Error::Query(want.clone()));
            }
            // And told to whoever opens the file.
            assert!(db.miskinded().contains(&want), "{:?}", db.miskinded());
        }
        assert_eq!(db.miskinded().len(), 2);
        assert_eq!((balances(&db).len(), entries(&db)), (2, 0));
        run(&mut db, "drop statement purge; drop statement low").unwrap();
        assert_eq!(db.miskinded(), [""; 0]);
    }
}

/// So is a `check` stored before: `$n < '100'`, an int beside a text, let
/// every call through, to a body that writes and to one that reads. What it
/// compares is of the type its parameter declares, a json one's of any.
#[test]
fn a_check_stored_before_is_held_to_its_kinds_at_its_call() {
    for op in ["<", "=", "!="] {
        let mut db = with_stored(
            &ledger(),
            &[
                (
                    &format!(
                        "create statement credit($n int) public check $n {op} '100' as insert \
                         entries {{amount: $n}}"
                    ),
                    &["entries"],
                ),
                (
                    &format!(
                        "create statement peek($n int) check $n {op} '100' as get accounts select id"
                    ),
                    &["accounts"],
                ),
            ],
        );
        for name in ["credit", "peek"] {
            let want = format!(
                "statement `{name}`, its `check`: `$n` is int, and '100' is text: `{op}` between \
                 them holds for every row or for none"
            );
            for n in ["500", "5"] {
                let e = run(&mut db, &format!("call {name}({n})")).unwrap_err();
                // One that holds for no argument is refused for that first.
                let said = match op {
                    "=" => {
                        format!("statement `{name}`: its `check` does not hold for these arguments")
                    }
                    _ => want.clone(),
                };
                assert_eq!(e, Error::Query(said), "{n}");
            }
            assert!(db.miskinded().contains(&want), "{:?}", db.miskinded());
        }
        assert_eq!((db.miskinded().len(), entries(&db)), (2, 0));
    }
}

/// A text a `check` meets beside a time names one or none by what the call
/// hands it, as one in a body does: `$s > now()` handed `forever` held.
#[test]
fn a_check_s_text_beside_a_time_names_one() {
    let mut db = ledger();
    run(
        &mut db,
        "create statement until($s text) public check $s > now() as insert entries {amount: 1};
         create statement before($s text, $at timestamp) public check $at < $s as insert entries
           {amount: 1};
         create statement any($d json) public check $d < 'x' as insert entries {amount: 1};
         create statement over($d json) public check $d > 5 as insert entries {amount: 1};
         create statement soon($d json) public check $d > now() as insert entries {amount: 1}",
    )
    .unwrap();
    for (call, beside) in [
        ("until('forever')", "now(...)"),
        ("before('forever', 0)", "$at"),
        ("soon('forever')", "now(...)"),
    ] {
        let e = run(&mut db, &format!("call {call}")).unwrap_err();
        let name = call.split('(').next().unwrap();
        let want = format!(
            "statement `{name}`, its `check`: `forever` names no time: `{beside}` is compared \
             with an ISO time, `2026-12-25T07:00:00Z`, or epoch milliseconds"
        );
        assert_eq!(e, Error::Query(want), "{call}");
    }
    assert_eq!(entries(&db), 0);
    // A json parameter is of any kind, as a path into a json field is, and
    // orders as it does: an int below every text, a text past every number.
    for call in [
        "until('2999-01-01')",
        "before('2999-01-01', 0)",
        "soon('2999-01-01')",
        "any(5)",
        "over('x')",
    ] {
        run(&mut db, &format!("call {call}")).unwrap();
    }
    assert_eq!(entries(&db), 5);
}

/// It is asked where the `check` comes to it, as it is worked out: what stands
/// before a comparison in an `or`, an `and` or a `case` decides first, as `$s =
/// ''` does of an argument left out. Asked whole, each of these was refused
/// its own default. A body's filter is, before a row.
#[test]
fn a_check_is_asked_its_kinds_where_it_comes_to_them() {
    let mut db = ledger();
    let refused = |db: &mut Database, call: &str, why: &str| {
        let was = entries(db);
        let e = run(db, call).unwrap_err().to_string();
        assert!(e.contains(why), "{call}: {e}");
        assert_eq!(entries(db), was, "{call}");
    };
    for check in [
        "$s = '' or $s > now()",
        "not ($s != '' and $s < now())",
        "($s = '' or $s > now()) = true",
        "case when $s = '' then true else $s > now() end",
        "case when $s = '' then true when $s > now() then true end",
        "$s = '' or $s > '2020-01-01' and not ($s < now() or $s = 'x')",
    ] {
        let opt = format!(
            "create or replace statement opt($s text = '') public check {check} as insert \
             entries {{amount: 1}}"
        );
        run(&mut db, &opt).unwrap();
        let was = entries(&db);
        for call in ["call opt()", "call opt('2999-01-01')"] {
            run(&mut db, call).unwrap_or_else(|e| panic!("{check}: {call}: {e}"));
        }
        assert_eq!(entries(&db), was + 2, "{check}");
        let none = "statement `opt`, its `check`: `forever` names no time: `now(...)` is";
        refused(&mut db, "call opt('forever')", none);
    }
    run(
        &mut db,
        "create collection visits (at timestamp);
         create statement since($s text = '') as get visits select id where $s = '' or at > \
          $s",
    )
    .unwrap();
    for call in ["call since()", "call since('2020-01-01')"] {
        run(&mut db, call).unwrap_or_else(|e| panic!("{call}: {e}"));
    }
    refused(
        &mut db,
        "call since('forever')",
        "of its body: `forever` names no time: `at`",
    );
    // Nor is what its types refuse, but there: defined, for some calls of it
    // answer, and called so, it is not told to whoever opens the file.
    let low = "create statement low($n int) public check $n > 5 or $n < '100' as insert entries \
               {amount: $n}";
    let mut db = with_stored(&ledger(), &[(low, &["entries"])]);
    run(&mut db, "call low(6)").unwrap();
    let every = "statement `low`, its `check`: `$n` is int, and '100' is text";
    refused(&mut db, "call low(5)", every);
    assert_eq!(db.miskinded(), [""; 0]);
    run(&mut db, &low.replacen("create", "create or replace", 1)).unwrap();
    refused(&mut db, "call low(5)", every);
    // One that answers no call is refused as it is defined: each of an `and`'s
    // terms is to hold.
    let none = low.replace(" or ", " and ").replace("low(", "none(");
    let e = run(&mut db, &none).unwrap_err().to_string();
    assert!(e.contains(&every.replace("`low`", "`none`")), "{e}");
}

/// A body is asked at each call, whatever its definition was: its collection
/// made again under it, the name of its field kept, holds another kind.
/// Mutation: what a body is asked known as its text is read (`Asks`).
#[test]
fn a_body_is_held_to_the_kinds_its_fields_have_at_the_call() {
    for op in ["<", "!="] {
        let mut db = ledger();
        let low =
            format!("create statement low($n int) as get accounts select id where balance {op} $n");
        run(&mut db, &low).unwrap();
        for _ in 0..2 {
            let r = run(&mut db, "call low(100)").unwrap();
            assert_eq!(r.rows().unwrap().rows.len(), 1);
        }
        let again = "drop collection accounts;
                     create collection accounts (owner text @hash, balance text);
                     put accounts {owner: 'alice', balance: '100'}";
        db.begin().unwrap();
        run(&mut db, again).unwrap();
        db.commit().unwrap();
        for _ in 0..2 {
            let e = run(&mut db, "call low(100)").unwrap_err();
            let want = format!(
                "statement `low`, statement 1 of its body: `balance` is text, and $n is int: \
                 `{op}` between them holds for every row or for none"
            );
            assert_eq!(e, Error::Query(want));
        }
        // A block put back gives the field its kind again.
        let mut db = ledger();
        run(&mut db, &low).unwrap();
        run(&mut db, "call low(100)").unwrap();
        db.begin().unwrap();
        run(&mut db, again).unwrap();
        run(&mut db, "call low(100)").unwrap_err();
        db.rollback();
        run(&mut db, "call low(100)").unwrap();
    }
}

/// A json argument is of any kind, and its body is asked by the value each
/// call hands over, whatever the call before it was let through with.
#[test]
fn a_json_argument_is_asked_at_each_call() {
    let mut db = ledger();
    run(
        &mut db,
        "create statement at($b json) as get accounts select id where balance = $b",
    )
    .unwrap();
    let why = "statement `at`, statement 1 of its body: `balance` is int, and $b is text: `=` \
               between them holds for every row or for none";
    for _ in 0..2 {
        run(&mut db, "call at(100)").unwrap();
        let e = run(&mut db, "call at('100')").unwrap_err();
        assert_eq!(e, Error::Query(why.into()));
    }
}

/// `near`, `match` and a `lookup`'s children are charged to a call's rows
/// as a scan's are: none is a way around `--call-max-rows`, each past it
/// a query error naming the bound, never a cut answer.
#[test]
fn near_match_and_a_lookups_children_count_against_a_calls_rows() {
    fennec_ql::install();
    let mut db = Database::new();
    run(
        &mut db,
        "create collection docs (body text @text, v vector<2> @hnsw, owner int @hash);
         create collection owners (name text)",
    )
    .unwrap();
    run(&mut db, "put owners {name: 'a'}").unwrap();
    for i in 0..4 {
        run(
            &mut db,
            &format!("put docs {{body: 'word', v: [1.0, {i}.5], owner: 1}}"),
        )
        .unwrap();
    }
    run(
        &mut db,
        "create statement close() public as get docs select id near v [1.0, 0.0] limit 4;
         create statement worded() public as get docs select id match body 'word' limit 4;
         create statement theirs() public as
           get owners select name lookup docs on owner = id select id",
    )
    .unwrap();
    db.set_call_max_rows(2);
    for name in ["close", "worded", "theirs"] {
        let e = run(&mut db, &format!("call {name}")).unwrap_err();
        assert!(e.to_string().contains("--call-max-rows"), "{name}: {e}");
    }
    // Two for each vector its walk's beam holds, and its four.
    db.set_call_max_rows(12);
    for name in ["close", "worded", "theirs"] {
        run(&mut db, &format!("call {name}")).unwrap_or_else(|e| panic!("{name}: {e}"));
    }
}

/// A list claim is held to the bound a policy holds one to: refused past
/// it, never run with the list cut.
#[test]
fn a_list_claim_past_its_bound_is_refused() {
    let mut db = ledger();
    run(
        &mut db,
        "create statement mine() claims (accounts [int]) as
           get accounts select id order id",
    )
    .unwrap();
    let list = |n: usize| {
        let ids: Vec<String> = (1..=n).map(|i| i.to_string()).collect();
        format!("call mine as {{accounts: [{}]}}", ids.join(", "))
    };
    let e = run(&mut db, &list(fennec_core::named::MAX_CLAIM_VALUES + 1)).unwrap_err();
    assert!(
        matches!(&e, Error::Denied(m) if m.contains("at most 1000 values")),
        "{e}"
    );
    let r = run(&mut db, &list(fennec_core::named::MAX_CLAIM_VALUES)).unwrap();
    assert_eq!(r.rows().unwrap().rows.len(), 2);
}

/// Panics at a document whose `k` is `boom`.
struct Boom;
impl Hook for Boom {
    fn name(&self) -> &str {
        "boom"
    }
    fn rewrites(&self) -> bool {
        false
    }
    fn before_write(&self, _: &Schema, _: WriteOp, doc: &mut Document) -> Result<()> {
        if let Some(Value::Text(t)) = doc.get("k") {
            assert_ne!(t, "boom", "a hook that panics");
        }
        Ok(())
    }
}
impl Plugin for Boom {
    fn name(&self) -> &str {
        "boom"
    }
    fn init(&self, reg: &mut Registry) -> Result<()> {
        reg.register_hook(std::sync::Arc::new(Boom));
        Ok(())
    }
}

/// A call's row bound is the call's alone, a panic unwinding out of its
/// body included: the next plain statement scans as ever, as a server's
/// next request on another connection does.
#[test]
fn a_panic_in_a_call_leaves_no_bound_behind() {
    fennec_ql::install();
    let mut db = Database::new();
    run(&mut db, "create collection ev (k text)").unwrap();
    for _ in 0..3 {
        run(&mut db, "put ev {k: 'calm'}").unwrap();
    }
    run(
        &mut db,
        "create statement boom() public as insert ev {k: 'boom'}",
    )
    .unwrap();
    db.install_plugin(&Boom).unwrap();
    db.set_call_max_rows(1);
    let call = fennec_ql::parse_one("call boom").unwrap();
    let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = db.execute(&call);
    }));
    assert!(unwound.is_err());
    db.rollback();
    let all = fennec_ql::parse_one("get ev select k").unwrap();
    let rows = db.query(&all, &[]).expect("a plain get, no call's bound");
    assert_eq!(rows.rows().unwrap().rows.len(), 3);
    run(&mut db, "set ev {k: 'still'} where k = 'calm'").unwrap();
}

/// A statement whose text reads as another one here is judged as a call is
/// -- its claims, its arguments, `check` -- before it is refused as broken
/// (409): a caller lacking its claims is told nothing of it.
#[test]
fn a_misread_statement_is_refused_in_the_order_of_every_call() {
    use fennec_core::codec::{encode_str, put_uvarint};
    let db = ledger();
    let mut file = db.snapshot();
    let text = "create statement odd($n int) claims (sub text) check $n > 0 as
      get accounts select id where id = $n";
    let digest = fennec_ql::definition(text).unwrap().digest().unwrap();
    let mut body = vec![1u8];
    put_uvarint(&mut body, 0);
    put_uvarint(&mut body, db.change_seq() + 1);
    put_uvarint(&mut body, fennec_core::named::GRAMMAR_EPOCH as u64);
    body.extend_from_slice(&(digest ^ 1).to_le_bytes());
    encode_str(&mut body, "odd");
    put_uvarint(&mut body, 1);
    encode_str(&mut body, "accounts");
    encode_str(&mut body, text);
    // With its checksum, as this version writes a record.
    file.extend_from_slice(&fennec_core::engine::record(13, 0, &body));
    let mut db = Database::new();
    db.load(&file).unwrap();
    let e = run(&mut db, "call odd {n: 1}").unwrap_err();
    assert!(matches!(&e, Error::Denied(m) if m.contains("`sub`")), "{e}");
    let e = run(&mut db, "call odd {n: 1, m: 2} as {sub: 'alice'}").unwrap_err();
    assert!(matches!(&e, Error::Query(m) if m.contains("`m`")), "{e}");
    let e = run(&mut db, "call odd {n: 0} as {sub: 'alice'}").unwrap_err();
    assert!(
        matches!(&e, Error::Query(m) if m.contains("`check`")),
        "{e}"
    );
    let e = run(&mut db, "call odd {n: 1} as {sub: 'alice'}").unwrap_err();
    assert!(
        matches!(&e, Error::Exists(m) if m.contains("reads as another statement")),
        "{e}"
    );
}
