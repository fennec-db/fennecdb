//! Write-bound statements run (`docs/design/named-statements.md`, F2's
//! slice 3): in the block of the write that woke them, once a row, after
//! the statement's own rows -- rows first, then names -- each condition
//! asked as its row is written; bounded by `MAX_WOKEN` and
//! `--call-max-rows`, refused never cut; depth one, a chain and a binding
//! of its own collection refused at definition; and every writer under
//! `Database::unbound` waking nothing.

use fennec_core::codec::{encode_str, put_uvarint};
use fennec_core::named::{Definition, GRAMMAR_EPOCH, MAX_WOKEN};
use fennec_core::prelude::*;

const SCHEMA: &str = "create collection orders (status text, total int, account int);
create collection accounts (owner text @hash, balance int);
create collection ledger (o int, account int, amount int, at timestamp);
create collection items (n int, k text);
create collection log (kind text, n int, was int, at timestamp);
create collection other (n int, k text @unique)";

const PAID: &str = "create statement paid_ledger
  after set orders where new.status = 'paid' and old.status = 'open'
  comment 'A ledger line and the debit for each order as it is paid'
as begin
  get accounts select id where id = new.account limit 1 require 1 else 'no such account';
  insert ledger {o: new.id, account: new.account, amount: new.total, at: now()};
  set accounts {balance: balance - new.total} where id = new.account
end";

fn database() -> Database {
    fennec_ql::install();
    let mut db = Database::new();
    run(&mut db, SCHEMA).unwrap();
    db
}

/// Each statement of `text` on its own, a block each.
fn run(db: &mut Database, text: &str) -> Result<Response> {
    let mut last = Response::Affected(0);
    for s in fennec_ql::parse(text).expect("parse") {
        last = db.execute(&s)?;
    }
    Ok(last)
}

/// The statements of `text` as one block.
fn block(db: &mut Database, text: &str) -> Result<Vec<Response>> {
    let stmts = fennec_ql::parse(text).expect("parse");
    let pairs: Vec<(&Statement, &[Value])> = stmts.iter().map(|s| (s, &[][..])).collect();
    db.execute_block(&pairs).map_err(|(_, e)| e)
}

/// The rows of a `get`, each its values.
fn rows(db: &mut Database, get: &str) -> Vec<Vec<Value>> {
    match run(db, get).unwrap() {
        Response::Rows(rs) => rs.rows.into_iter().map(|r| r.values).collect(),
        other => panic!("{other:?}"),
    }
}

fn int(n: i64) -> Value {
    Value::Int(n)
}

fn text(t: &str) -> Value {
    Value::Text(t.into())
}

/// `log`'s rows in the order written: kind, n, was.
fn logged(db: &mut Database) -> Vec<(String, Value, Value)> {
    rows(db, "get log select kind, n, was order id")
        .into_iter()
        .map(|r| {
            let Value::Text(k) = &r[0] else {
                panic!("{r:?}")
            };
            (k.clone(), r[1].clone(), r[2].clone())
        })
        .collect()
}

#[test]
fn the_ledger_line_and_the_debit_land_with_the_write_that_paid() {
    let mut db = database();
    run(
        &mut db,
        "put accounts {owner: 'ann', balance: 100};
         put orders [{status: 'open', total: 30, account: 1},
                     {status: 'open', total: 5, account: 99},
                     {status: 'new', total: 7, account: 1}]",
    )
    .unwrap();
    run(&mut db, PAID).unwrap();
    let before = db.change_seq();
    run(&mut db, "set orders {status: 'paid'} where id = 1").unwrap();
    // The order, the ledger line and the debit: one block, three writes.
    assert_eq!(db.change_seq(), before + 3);
    assert_eq!(
        rows(&mut db, "get ledger select o, account, amount"),
        [[int(1), int(1), int(30)]]
    );
    assert_eq!(rows(&mut db, "get accounts select balance"), [[int(70)]]);
    // A row the condition does not pass wakes nothing: `new` was not
    // `open`, and a `set` of another field leaves `status` as it was.
    run(&mut db, "set orders {status: 'paid'} where id = 3").unwrap();
    run(&mut db, "set orders {total: 31} where id = 1").unwrap();
    assert_eq!(rows(&mut db, "get ledger select o").len(), 1);
    assert_eq!(db.woken(), None);

    // A guard refusing: 412 with its reason, the block put back whole --
    // the writer's row and every write before it in the block.
    let seq = db.change_seq();
    let e = block(
        &mut db,
        "put accounts {owner: 'bob', balance: 1}; set orders {status: 'paid'} where id = 2",
    )
    .unwrap_err();
    assert!(matches!(&e, Error::Unmet(_)), "{e}");
    assert_eq!(e.reason(), Some("no such account"), "{e}");
    assert_eq!(db.woken(), Some("paid_ledger"), "the binding noted");
    assert_eq!(db.change_seq(), seq, "nothing landed");
    assert_eq!(
        rows(&mut db, "get orders select status where id = 2"),
        [[text("open")]]
    );
    assert_eq!(rows(&mut db, "get accounts select id").len(), 1);
    // The next statement begins with no note.
    run(&mut db, "put accounts {owner: 'cy', balance: 1}").unwrap();
    assert_eq!(db.woken(), None);
}

#[test]
fn each_event_reads_new_and_old_as_it_has_them() {
    let mut db = database();
    run(
        &mut db,
        "create statement made after insert items as insert log {kind: 'insert', n: new.n};
         create statement changed after set items as insert log {kind: 'set', n: new.n, was: old.n};
         create statement gone after del items as insert log {kind: 'del', was: old.n}",
    )
    .unwrap();
    assert_eq!(db.collection("items").unwrap().bound, 7);
    run(&mut db, "insert items {n: 1}").unwrap(); // id 1
    run(&mut db, "put items {n: 2}").unwrap(); // id 2, no id named
    run(&mut db, "put items {id: 1, n: 5}").unwrap(); // a live row written over
    run(&mut db, "put items {id: 9, n: 3}").unwrap(); // an id not held
                                                      // An upsert making a row and setting one in one statement.
    run(
        &mut db,
        "put items [{id: 1, n: 1}, {id: 10, n: 4}] if absent else set {n: n + new.n}",
    )
    .unwrap();
    run(&mut db, "set items {n: n * 10} where id = 2").unwrap();
    run(&mut db, "del items where id = 9").unwrap();
    let null = Value::Null;
    assert_eq!(
        logged(&mut db),
        [
            ("insert".into(), int(1), null.clone()),
            ("insert".into(), int(2), null.clone()),
            ("set".into(), int(5), int(1)),
            ("insert".into(), int(3), null.clone()),
            ("set".into(), int(6), int(5)),
            ("insert".into(), int(4), null.clone()),
            ("set".into(), int(20), int(2)),
            ("del".into(), null.clone(), int(3)),
        ]
    );
}

#[test]
fn rows_run_in_the_order_written_and_on_a_row_its_bindings_by_name() {
    let mut db = database();
    run(
        &mut db,
        "create statement zz after insert or set items as insert log {kind: 'zz', n: new.n};
         create statement aa after insert or set items as insert log {kind: 'aa', n: new.n}",
    )
    .unwrap();
    run(&mut db, "put items [{n: 1}, {n: 2}]").unwrap();
    let kinds = |db: &mut Database| -> Vec<(String, Value)> {
        logged(db).into_iter().map(|(k, n, _)| (k, n)).collect()
    };
    assert_eq!(
        kinds(&mut db),
        [
            ("aa".into(), int(1)),
            ("zz".into(), int(1)),
            ("aa".into(), int(2)),
            ("zz".into(), int(2)),
        ]
    );
    // A picked `set` wakes its rows in its pick's order.
    run(&mut db, "del log where n >= 0").unwrap();
    run(
        &mut db,
        "set items {n: n + 10} where n >= 0 order n desc limit 2",
    )
    .unwrap();
    assert_eq!(
        kinds(&mut db),
        [
            ("aa".into(), int(12)),
            ("zz".into(), int(12)),
            ("aa".into(), int(11)),
            ("zz".into(), int(11)),
        ]
    );
}

#[test]
fn a_put_over_an_expired_row_is_a_row_made() {
    let mut db = database();
    run(
        &mut db,
        "create collection sess (at timestamp @ttl(1m), n int);
         create statement opened after insert sess as insert log {kind: 'insert', n: new.n};
         create statement moved after set sess as insert log {kind: 'set', n: new.n, was: old.n}",
    )
    .unwrap();
    let t0 = 1_800_000_000_000;
    db.set_clock(Some(t0));
    run(&mut db, "put sess {id: 1, at: now(), n: 1}").unwrap();
    run(&mut db, "put sess {id: 1, at: now(), n: 2}").unwrap();
    // Two minutes on, the row is gone to every read, and a `put` naming
    // its id makes one: an `insert`, with no `old.`.
    db.set_clock(Some(t0 + 120_000));
    run(&mut db, "put sess {id: 1, at: now(), n: 3}").unwrap();
    assert_eq!(
        logged(&mut db),
        [
            ("insert".into(), int(1), Value::Null),
            ("set".into(), int(2), int(1)),
            ("insert".into(), int(3), Value::Null),
        ]
    );
}

#[cfg(feature = "nocase")]
#[test]
fn a_condition_over_a_nocase_field_wakes_where_a_get_finds() {
    let mut db = database();
    run(
        &mut db,
        "create collection users (email text nocase, n int);
         create statement signed after insert users where new.email = 'ANN@X.IO'
         as insert log {kind: 'signed', n: new.n}",
    )
    .unwrap();
    run(&mut db, "insert users {email: 'ann@x.io', n: 1}").unwrap();
    run(&mut db, "insert users {email: 'bob@x.io', n: 2}").unwrap();
    assert_eq!(
        rows(&mut db, "get users select n where email = 'ANN@X.IO'"),
        [[int(1)]]
    );
    assert_eq!(rows(&mut db, "get log select n"), [[int(1)]]);
}

/// A body is handed `new.f` and `old.f` as values, and compares each as its
/// field does wherever it stands: in what it inserts and sets, in a filter,
/// in an inner `get`'s, in a guard. It went by the bytes under a condition
/// that folds: `case when new.status = 'PAID' then ..` took the other branch
/// of the row its `where` had woken it for.
#[cfg(feature = "nocase")]
#[test]
fn a_body_compares_a_nocase_value_as_its_condition_does() {
    let mut db = database();
    run(
        &mut db,
        "create collection o (status text nocase, was text nocase, n int);
         create collection seen (kind text, listed bool, top text, n int);
         create collection tally (kind text @hash, n int);
         insert tally [{kind: 'paid', n: 0}, {kind: 'PAID', n: 0}];
         create statement paid after insert or set o where coalesce(new.status, '') = 'PAID'
         scans as begin
           get tally select kind where new.status = 'PAID' and new.status = new.was
             require 2 else 'the guard went by the bytes';
           insert seen {kind: case when new.status = 'PAID' then 'folded' else 'bytes' end,
             listed: 'PAID' in (new.status, 'x'), top: greatest(new.status, 'OPEN'), n: new.n};
           set seen {n: case when coalesce(new.status, '') = 'PAID' then n + 100 else n end}
             where n = new.n and kind in (get tally select 'folded' as k
               where case when 'PAID' = new.status then true else false end);
           set tally {n: n + 1} where kind = new.status
         end",
    )
    .unwrap();
    run(&mut db, "insert o {status: 'paid', was: 'Paid', n: 1}").unwrap();
    run(&mut db, "insert o {status: 'open', was: 'open', n: 2}").unwrap();
    run(
        &mut db,
        "set o {status: 'pAID', was: 'paid', n: 3} where n = 2",
    )
    .unwrap();
    let folded = |top: &str, n: i64| vec![text("folded"), Value::Bool(true), text(top), int(n)];
    assert_eq!(
        rows(&mut db, "get seen select kind, listed, top, n order n"),
        [folded("paid", 101), folded("pAID", 103)]
    );
    // Beside a field of the rows it reads, by that field, as any parameter
    // is: a plain one by its bytes, and through its index.
    assert_eq!(
        rows(&mut db, "get tally select kind, n order kind"),
        [[text("PAID"), int(0)], [text("paid"), int(1)]]
    );
}

/// A value the row hands a body goes by the field of the rows it stands
/// beside, as any value there does, however either is wrapped: `kind =
/// new.st` went by a plain `kind`'s bytes and `kind = coalesce(new.st, '')` by
/// `new.st`'s fold, one test with two answers.
#[cfg(feature = "nocase")]
#[test]
fn a_value_beside_a_field_a_body_reads_goes_by_that_field() {
    const TESTS: [&str; 30] = [
        "kind = new.st",
        "new.st = kind",
        "kind != new.st",
        "coalesce(kind, '') = new.st",
        "new.st = coalesce(kind, '')",
        "kind = coalesce(new.st, '')",
        "coalesce(new.st, '') = coalesce(kind, '')",
        "not kind != coalesce(new.st, '')",
        "kind < coalesce(new.st, '')",
        "kind >= coalesce(new.st, '') and coalesce(new.st, '') >= kind",
        "kind between new.st and coalesce(new.st, '')",
        "kind = greatest(new.st, '')",
        "least(new.st, 'zz') = kind",
        "kind = case when new.n > 0 then new.st else 'q' end",
        "case when coalesce(new.st, '') = kind then true else false end",
        "kind in (new.st, 'q')",
        "kind in ('q', coalesce(new.st, ''))",
        "kind in (least(new.st, 'zz'), 'q')",
        "new.st in ('q', kind)",
        "coalesce(new.st, '') in (kind, 'q')",
        "greatest(new.st, '') in ('q', kind)",
        "kind like coalesce(new.st, '')",
        "new.st like kind",
        "lower(kind) = coalesce(new.st, '')",
        "new.tags has coalesce(kind, '')",
        "coalesce(kind, new.st) = 'PAID'",
        "greatest(kind, new.st) = kind",
        "case when new.n > 0 then kind else new.st end = 'PAID'",
        "kind = case when z then 'q' else new.st end",
        "kind in (case when z then 'q' else new.st end, 'q')",
    ];
    for declared in [
        "kind text",
        "kind text @hash",
        // Each statement then asks its rows how their fields compare.
        "kind text, other text nocase",
        "kind text @sorted, other text nocase",
        "kind text collate tr",
        "kind text nocase",
        "kind text nocase @sorted",
    ] {
        let mut db = database();
        run(
            &mut db,
            &format!(
                "create collection inv (st text nocase, n int, tags [text]);
                 create collection tally ({declared}, z bool, a bool, b bool, c bool);
                 insert tally [{{kind: 'PAID'}}, {{kind: 'paid'}}, {{kind: 'Paid'}}, {{kind: 'x'}},
                   {{kind: 'open'}}]"
            ),
        )
        .unwrap();
        for test in TESTS {
            // Found by its rows, worked out over them, and over their groups.
            let def = format!(
                "create or replace statement b after insert inv scans as begin
                   set tally {{a: true}} where {test};
                   set tally {{b: {test}}} where true;
                   set tally {{c: true}} where id in
                     (get tally select max(id) as m group id, kind, z having {test})
                 end"
            );
            run(&mut db, &def).unwrap_or_else(|e| panic!("{def}: {e}"));
            for st in ["Paid", "PAID", "open", "none"] {
                run(&mut db, "set tally {a: false, b: false, c: false}").unwrap();
                run(
                    &mut db,
                    &format!("insert inv {{st: '{st}', n: 1, tags: ['{st}', 'q']}}"),
                )
                .unwrap();
                // Beside a constant the field alone says how the two compare.
                let there = test
                    .replace("new.tags", &format!("['{st}', 'q']"))
                    .replace("new.st", &format!("'{st}'"))
                    .replace("new.n", "1");
                let want = rows(&mut db, &format!("get tally select {there} as t order id"));
                let got = rows(&mut db, "get tally select a, b, c order id");
                let want: Vec<Vec<Value>> = want.iter().map(|r| vec![r[0].clone(); 3]).collect();
                assert_eq!(got, want, "`{declared}`, `{test}`, new.st '{st}'");
            }
        }
        // The list an inner `get` answers is of a field of the rows it reads,
        // which a value beside it goes by, as `exists` of an `=` with it does.
        for test in [
            "new.st in (get tally select kind)",
            "coalesce(new.st, '') in (get tally select kind)",
            "greatest(new.st, '') in (get tally select coalesce(kind, '') as k)",
        ] {
            let def = format!(
                "create or replace statement b after insert inv scans as
                 set tally {{a: true}} where id = 1 and {test}"
            );
            run(&mut db, &def).unwrap_or_else(|e| panic!("{def}: {e}"));
            for st in ["pAID", "Paid", "open", "none"] {
                run(&mut db, "set tally {a: false}").unwrap();
                run(&mut db, &format!("insert inv {{st: '{st}', n: 1}}")).unwrap();
                let there = format!("get tally select id where kind = '{st}'");
                let want = !rows(&mut db, &there).is_empty();
                assert_eq!(
                    rows(&mut db, "get tally select a where id = 1"),
                    [[Value::Bool(want)]],
                    "`{declared}`, `{test}`, new.st '{st}'"
                );
            }
        }
    }
    // Beside a constant, or another of the row's values, it goes by its own,
    // whatever field of the rows a `case` asks before it answers it.
    let mut db = database();
    run(
        &mut db,
        "create collection inv (st text nocase, plain text);
         create collection tally (a bool, b bool, c bool, d bool);
         create collection cases (z bool, hit bool);
         insert cases [{z: true}, {z: false}];
         create statement b after insert inv as insert tally {
           a: coalesce(new.st, '') = 'PAID', b: new.plain = new.st,
           c: new.plain in ('q', coalesce(new.st, '')), d: new.st in (new.plain, 'q')};
         create statement c after insert inv scans as
           set cases {hit: case when z then new.st else 'q' end = 'PAID'} where true;
         insert inv {st: 'Paid', plain: 'paid'}",
    )
    .unwrap();
    assert_eq!(
        rows(&mut db, "get tally select a, b, c, d"),
        [vec![Value::Bool(true); 4]]
    );
    assert_eq!(
        rows(&mut db, "get cases select hit order id"),
        [[Value::Bool(true)], [Value::Bool(false)]]
    );
}

/// A binding's condition and its body are held to the kinds of the fields
/// they compare as it is defined, `new.f` and `old.f` by the
/// field's own type, beside a literal in what its body writes too:
/// `new.total < '100'` woke it for each row, or for none.
#[test]
fn a_binding_compares_a_field_with_its_own_kind() {
    let mut db = database();
    let every = "is text: `<` between them holds for every row or for none";
    for (text, why) in [
        (
            "after set orders where old.total < '100' as insert log {n: new.id}",
            format!("statement `s`, its `where`: `old.total` is int, and '100' {every}"),
        ),
        (
            "after insert orders where new.status = 'paid' as set items {n: 1} where n < new.status",
            format!("statement `s`, statement 1 of its body: `n` is int, and new.status {every}"),
        ),
        (
            "after set orders where new.total * 2 < 'x' as insert log {n: new.id}",
            format!("statement `s`, its `where`: `new.total * 2` is a number, and 'x' {every}"),
        ),
        (
            "after insert orders as insert log {n: case when new.total < 'x' then 1 else 2 end}",
            format!("statement `s`, statement 1 of its body: `new.total` is int, and 'x' {every}"),
        ),
        (
            "after set orders as set items {n: case when 'x' > old.total + 1 then 1 else 2 end} \
             where n = new.total",
            format!(
                "statement `s`, statement 1 of its body: `old.total + 1` is a number, and 'x' {}",
                every.replace('<', ">")
            ),
        ),
        (
            "after set orders as insert log {n: case when new.total < new.status then 1 else 2 end}",
            format!(
                "statement `s`, statement 1 of its body: `new.total` is int, and new.status {every}"
            ),
        ),
    ] {
        for op in ["<", "=", "!="] {
            let text = text.replace(" < ", &format!(" {op} "));
            let e = run(&mut db, &format!("create statement s {text}")).unwrap_err();
            assert_eq!(e, Error::Query(why.replace("`<`", &format!("`{op}`"))), "{text}");
        }
    }
    run(
        &mut db,
        "create statement s after set orders where new.total < old.total and new.total > 5 \
         and old.status < 'x' as del ledger where id = new.id and at < now() \
         and amount < old.total",
    )
    .unwrap();
    // Two places of one kind beside each other, and a path into a json field.
    run(
        &mut db,
        "create statement p after set orders as insert log {n: case when new.total < 5 and
           new.status < 'x' and new.total < old.total then 1 else 2 end};
         create collection notes (j json);
         create statement q after insert notes where new.j.n < 'x' as insert log {n: case when
           new.j.n < 'x' and new.j.n < 5 and coalesce(new.j.n, 0) < 'x' then 1 else 2 end}",
    )
    .unwrap();
}

/// A `set` of a body whose value no row could take is refused at the first
/// row it would write, as it was where its definition was taken, and over
/// none it passes: refused before a row is read, as any other statement's
/// is, it was each write that wakes it after an upgrade. What it wakes, a
/// call and the statement sent alone keep that rule.
#[test]
fn a_bound_set_no_row_could_take_is_refused_at_the_first_row_it_would_write() {
    let mut db = database();
    run(
        &mut db,
        "put orders {status: 'open', total: 1}; create statement s after set orders as insert \
         other {n: new.total}",
    )
    .unwrap();
    let none = "where id = 99";
    for (set, why) in [
        (
            "{n: 'x'}",
            Error::Type("field `n`: expected int, found text".into()),
        ),
        (
            "{n: new.status}",
            Error::Type("field `n`: expected int, found text".into()),
        ),
        ("{n: 1 / 0}", Error::Query("division by zero".into())),
    ] {
        for rows in [
            none,
            "where id > 9 order id limit 1",
            "where id = 99 require 0",
        ] {
            run(&mut db, "drop statement s").unwrap();
            let s = format!("create statement s after set orders as set log {set} {rows}");
            run(&mut db, &s).unwrap();
            let before = db.change_seq();
            let wrote = run(&mut db, "set orders {total: 2} where id = 1");
            assert_eq!(wrote, Ok(Response::Affected(1)), "{s}");
            assert_eq!(db.change_seq(), before + 1, "{s}");
        }
        // The one row it would write: the write that woke it put back.
        run(&mut db, "put log {id: 99, n: 9, kind: 'k'}").unwrap();
        run(&mut db, "drop statement s").unwrap();
        let s = format!("set log {set} {none}");
        run(
            &mut db,
            &format!("create statement s after set orders as {s}"),
        )
        .unwrap();
        let e = run(&mut db, "set orders {total: 3} where id = 1").unwrap_err();
        assert_eq!((e, db.woken()), (why.clone(), Some("s")), "{set}");
        assert_eq!(rows(&mut db, "get orders select total"), [[int(2)]]);
        run(&mut db, "del log where id = 99").unwrap();
        // Sent alone and called, over no rows too.
        if !set.contains("new.") {
            assert_eq!(run(&mut db, &s), Err(why.clone()), "{set}");
            run(&mut db, &format!("create statement c() public as {s}")).unwrap();
            assert_eq!(run(&mut db, "call c"), Err(why), "{set}");
            run(&mut db, "drop statement c").unwrap();
        }
    }
    // A function nobody knows is no row's to find: refused as it is defined.
    let e = run(
        &mut db,
        "create statement c() public as set log {n: nofn(1)} where id = 99",
    );
    let why = "statement `c`, statement 1 of its body: unknown function `nofn`";
    assert_eq!(e, Err(Error::Query(why.into())));
    let e = run(
        &mut db,
        "create or replace statement s after set orders as set log {n: nofn(1)} where id = 99",
    );
    assert_eq!(e, Err(Error::Query(why.replace("`c`", "`s`"))));
    // Its guard counts the rows it finds, none, whatever its values are.
    run(&mut db, "drop statement s").unwrap();
    run(
        &mut db,
        "create statement s after set orders as set log {n: 'x'} where id = 99 require 1 else 'no'",
    )
    .unwrap();
    let e = run(&mut db, "set orders {total: 3} where id = 1").unwrap_err();
    assert!(
        matches!(&e, Error::Unmet(_)) && e.reason() == Some("no"),
        "{e}"
    );
}

#[test]
fn a_write_past_max_woken_rows_is_refused_whole() {
    let mut db = database();
    run(
        &mut db,
        "create statement counted after insert items where new.n > 0
         as insert log {kind: 'c', n: new.n}",
    )
    .unwrap();
    let docs = |n: usize, k: i64| -> String {
        let one = format!("{{n: {k}}}");
        format!("put items [{}]", vec![one; n].join(", "))
    };
    // A row passing no condition counts for nothing.
    run(&mut db, &docs(MAX_WOKEN + 5, 0)).unwrap();
    let seq = db.change_seq();
    let e = run(&mut db, &docs(MAX_WOKEN + 1, 1)).unwrap_err();
    assert!(e.to_string().contains("at most 10000 rows"), "{e}");
    assert_eq!(db.change_seq(), seq, "nothing landed");
    assert_eq!(rows(&mut db, "get log count").len(), 1);
    run(&mut db, &docs(MAX_WOKEN, 1)).unwrap();
    let n = rows(&mut db, "get log count");
    assert_eq!(n, [[int(MAX_WOKEN as i64)]]);
}

#[test]
fn the_runs_of_a_statement_share_one_row_budget_and_a_call_s_its_own() {
    let mut db = database();
    run(
        &mut db,
        "put accounts {owner: 'ann', balance: 0};
         create statement tally after insert items as begin
           get accounts select id where id = 1 limit 1 require 1;
           set accounts {balance: balance + 1} where id = 1
         end;
         create statement one() public as begin
           get accounts select id where id = 1 limit 1;
           insert items {n: 1}
         end",
    )
    .unwrap();
    // Each run examines two rows: a statement waking one fits two, and
    // one waking two is refused, put back whole.
    db.set_call_max_rows(2);
    run(&mut db, "insert items {n: 1}").unwrap();
    let seq = db.change_seq();
    let e = run(&mut db, "put items [{n: 1}, {n: 2}]").unwrap_err();
    assert!(e.to_string().contains("--call-max-rows"), "{e}");
    assert_eq!(db.change_seq(), seq);
    // Fresh for each statement a client sends, in one block too.
    block(&mut db, "insert items {n: 1}; insert items {n: 1}").unwrap();
    assert_eq!(rows(&mut db, "get accounts select balance"), [[int(3)]]);
    // Inside a call, what the call has left: its own read and the
    // binding's two are three.
    let e = run(&mut db, "call one").unwrap_err();
    assert!(e.to_string().contains("--call-max-rows"), "{e}");
    db.set_call_max_rows(3);
    run(&mut db, "call one").unwrap();
    assert_eq!(rows(&mut db, "get accounts select balance"), [[int(4)]]);
    // And a plain statement after, as ever.
    run(&mut db, "set items {n: 2} where n >= 0").unwrap();
}

#[test]
fn every_run_of_a_write_reads_one_now() {
    let mut db = database();
    // A clock that moves at every reading: the registry's `now` replaced.
    let tick = std::sync::Arc::new(std::sync::atomic::AtomicI64::new(1_800_000_000_000));
    let t = std::sync::Arc::clone(&tick);
    let now = move |_: &[Value]| -> Result<Value> {
        Ok(Value::Timestamp(
            t.fetch_add(1, std::sync::atomic::Ordering::SeqCst),
        ))
    };
    db.registry_mut()
        .register_fn("Now", std::sync::Arc::new(now))
        .unwrap();
    run(
        &mut db,
        "insert log {kind: 'w', at: now()}; insert log {kind: 'w', at: now()}",
    )
    .unwrap();
    let at = rows(&mut db, "get log select at");
    assert_ne!(at[0], at[1], "the clock moves");
    run(
        &mut db,
        "del log where n >= 0 or n = null;
         create statement stamped after insert items where new.n >= 0
         as insert log {kind: 's', at: now()}",
    )
    .unwrap();
    run(&mut db, "put items [{n: 1}, {n: 2}, {n: 3}, {n: 4}]").unwrap();
    let at = rows(&mut db, "get log select at where kind = 's'");
    assert_eq!(at.len(), 4);
    assert!(at.iter().all(|r| r == &at[0]), "one time: {at:?}");
}

#[test]
fn a_binding_writes_nothing_it_is_bound_to_and_no_chain_is_made() {
    let mut db = database();
    let e = run(
        &mut db,
        "create statement own after insert items as set items {n: 1} where id = new.id",
    )
    .unwrap_err();
    assert!(
        e.to_string().contains("is bound to `items` and writes it"),
        "{e}"
    );
    // A binding writing a collection another is bound to, in both orders.
    run(
        &mut db,
        "create statement mk after insert items as insert log {kind: 'mk', n: new.n}",
    )
    .unwrap();
    let e = run(
        &mut db,
        "create statement next after insert log as insert ledger {o: new.n}",
    )
    .unwrap_err();
    assert!(e.to_string().contains("which `mk` writes"), "{e}");
    run(&mut db, "drop statement mk").unwrap();
    run(
        &mut db,
        "create statement next after insert log as insert ledger {o: new.n}",
    )
    .unwrap();
    let e = run(
        &mut db,
        "create statement mk after insert items as insert log {kind: 'mk', n: new.n}",
    )
    .unwrap_err();
    assert!(e.to_string().contains("which `next` is bound to"), "{e}");
    // A callable statement's writes wake bindings: it is no binding.
    run(
        &mut db,
        "create statement logs($n int) public as insert log {kind: 'call', n: $n}",
    )
    .unwrap();
    run(&mut db, "call logs(4)").unwrap();
    assert_eq!(rows(&mut db, "get ledger select o"), [[int(4)]]);
}

/// A kind-13 record of op 3, written by hand: a binding another build
/// made, which no definition here would.
fn bound_record(name: &str, text: &str, collection: &str, events: u8, change: u64) -> Vec<u8> {
    let mut body = vec![3u8];
    put_uvarint(&mut body, 0);
    put_uvarint(&mut body, change);
    put_uvarint(&mut body, GRAMMAR_EPOCH as u64);
    let digest = fennec_ql::definition(text).unwrap().digest().unwrap();
    body.extend_from_slice(&digest.to_le_bytes());
    encode_str(&mut body, name);
    put_uvarint(&mut body, 1);
    encode_str(&mut body, collection);
    encode_str(&mut body, collection);
    body.push(events);
    encode_str(&mut body, text);
    // As this version writes a record, with its checksum: a file it
    // wrote holds none without one after one with.
    fennec_core::engine::record(13, 0, &body)
}

/// Depth one: a binding's writes wake nothing, a chain a file holds --
/// another build's -- included.
#[test]
fn a_binding_s_writes_wake_nothing() {
    let mut db = database();
    run(
        &mut db,
        "create statement mk after insert items as insert log {kind: 'mk', n: new.n}",
    )
    .unwrap();
    let mut file = db.snapshot();
    let next = "create statement next after insert log as insert ledger {o: new.n}";
    file.extend(bound_record("next", next, "log", 1, db.change_seq() + 1));
    let mut db = Database::new();
    db.load(&file).unwrap();
    let next = db.statements().get("next").cloned().expect("read back");
    assert!(next.tree.is_some() && next.broken.is_none());
    run(&mut db, "insert items {n: 7}").unwrap();
    assert_eq!(rows(&mut db, "get log select n"), [[int(7)]]);
    assert!(rows(&mut db, "get ledger select o").is_empty(), "depth one");
    // A write of its own wakes it.
    run(&mut db, "insert log {kind: 'own', n: 8}").unwrap();
    assert_eq!(rows(&mut db, "get ledger select o"), [[int(8)]]);
}

#[test]
fn an_unbound_writer_and_a_replica_wake_nothing() {
    let mut db = database();
    run(
        &mut db,
        "create statement mk after insert or set items as insert log {kind: 'mk', n: new.n}",
    )
    .unwrap();
    let image = db.snapshot();
    let from = db.change_seq();
    let records = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    struct Keep(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
    impl Sink for Keep {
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
    db.set_sink(Box::new(Keep(records.clone())));
    db.unbound(|db| run(db, "insert items {n: 1}; set items {n: 2} where id = 1"))
        .unwrap();
    db.internally(|db| run(db, "insert items {n: 3}")).unwrap();
    assert!(logged(&mut db).is_empty(), "unbound");
    // Given back as it ends: the next write wakes it.
    run(&mut db, "insert items {n: 4}").unwrap();
    assert_eq!(logged(&mut db).len(), 1);
    // Given back on a panic too.
    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        db.unbound(|_| panic!("a writer that panics"))
    }));
    assert!(panicked.is_err());
    run(&mut db, "insert items {n: 5}").unwrap();
    assert_eq!(logged(&mut db).len(), 2);

    // A replica applies the records, derived rows and all, and runs
    // nothing: its log is its primary's.
    let mut replica = Database::new();
    replica.load(&image).unwrap();
    assert_eq!(replica.change_seq(), from);
    replica.apply(&records.lock().unwrap()).unwrap();
    assert_eq!(logged(&mut replica), logged(&mut db));
    assert_eq!(replica.change_seq(), db.change_seq());
}

/// A hook refusing a binding -- where a policy meets one -- refuses the
/// write before the binding runs, its block put back. A write whose rows
/// reach a binding by its event and pass none of its condition asks it
/// with no rows, so a policy may judge a writer whatever a condition
/// reading what the writer is not shown answered; one reaching none is
/// asked nothing.
#[test]
fn a_hook_refusing_a_wake_puts_the_write_back() {
    static UNPASSED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    struct NoWake;
    impl Hook for NoWake {
        fn name(&self) -> &str {
            "no-wake"
        }
        fn rewrites(&self) -> bool {
            false
        }
        fn waking(&self, binding: &Definition, rows: usize) -> Result<()> {
            if rows == 0 {
                UNPASSED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                return Ok(());
            }
            let (name, n) = (&binding.name, binding.body.len());
            Err(Error::Denied(format!("`{name}` of {n} for {rows} rows")))
        }
    }
    impl Plugin for NoWake {
        fn name(&self) -> &str {
            "no-wake"
        }
        fn init(&self, reg: &mut Registry) -> Result<()> {
            reg.register_hook(std::sync::Arc::new(NoWake));
            Ok(())
        }
    }
    let mut db = database();
    run(
        &mut db,
        "create statement mk after insert items where new.n > 0
         as insert log {kind: 'mk', n: new.n}",
    )
    .unwrap();
    db.install_plugin(&NoWake).unwrap();
    let seq = db.change_seq();
    let e = run(&mut db, "put items [{n: 1}, {n: 0}, {n: 2}]").unwrap_err();
    assert_eq!(e, Error::Denied("`mk` of 1 for 2 rows".into()));
    assert_eq!(db.woken(), Some("mk"));
    assert_eq!(db.change_seq(), seq);
    // A row reaching `mk` and passing no condition: asked with none.
    let unpassed = || UNPASSED.load(std::sync::atomic::Ordering::Relaxed);
    assert_eq!(unpassed(), 0);
    run(&mut db, "put items {n: 0}").unwrap();
    assert_eq!(unpassed(), 1);
    // A write of another event reaches no binding, and is asked nothing.
    run(&mut db, "del items where n = 0").unwrap();
    assert_eq!(unpassed(), 1);
}

/// A hook judging its writer (`Hook::writer_only`, a scoped token's rules)
/// is passed over by a binding's writes -- its text's authority, never its
/// writer's -- and meets the writer's own, before the runs and after
/// them; every other hook meets both.
#[test]
fn a_hook_judging_its_writer_is_passed_over_by_a_binding_s_writes() {
    struct Refuse {
        writer_only: bool,
    }
    impl Hook for Refuse {
        fn name(&self) -> &str {
            match self.writer_only {
                true => "writer",
                false => "every",
            }
        }
        fn rewrites(&self) -> bool {
            false
        }
        fn writer_only(&self) -> bool {
            self.writer_only
        }
        fn before_write(&self, schema: &Schema, _op: WriteOp, _doc: &mut Document) -> Result<()> {
            match schema.name == "log" {
                true => Err(Error::Denied(format!("{} refuses log", Hook::name(self)))),
                false => Ok(()),
            }
        }
    }
    impl Plugin for Refuse {
        fn name(&self) -> &str {
            Hook::name(self)
        }
        fn init(&self, reg: &mut Registry) -> Result<()> {
            let writer_only = self.writer_only;
            reg.register_hook(std::sync::Arc::new(Refuse { writer_only }));
            Ok(())
        }
    }
    let mut db = database();
    run(
        &mut db,
        "create statement mk after insert items where new.n > 0
         as insert log {kind: 'mk', n: new.n}",
    )
    .unwrap();
    db.install_plugin(&Refuse { writer_only: true }).unwrap();
    // The writer's own write to `log` meets it.
    let e = run(&mut db, "insert log {kind: 'own', n: 1}").unwrap_err();
    assert_eq!(e, Error::Denied("writer refuses log".into()));
    // The binding's does not.
    run(&mut db, "put items [{n: 1}, {n: 2}]").unwrap();
    assert_eq!(rows(&mut db, "get log where kind = 'mk'").len(), 2);
    // And it is in place again after the runs.
    let e = run(&mut db, "insert log {kind: 'own', n: 3}").unwrap_err();
    assert_eq!(e, Error::Denied("writer refuses log".into()));
    // A hook judging what is written meets the binding's writes: the
    // write is put back whole.
    db.install_plugin(&Refuse { writer_only: false }).unwrap();
    let seq = db.change_seq();
    let e = run(&mut db, "put items {n: 4}").unwrap_err();
    assert_eq!(e, Error::Denied("every refuses log".into()));
    assert_eq!(db.woken(), Some("mk"));
    assert_eq!(db.change_seq(), seq);
}

/// What a collection no statement is bound to pays: no row asked, none
/// kept, over every write form, while another collection is bound.
#[test]
fn a_write_to_an_unbound_collection_keeps_no_row() {
    let mut db = database();
    run(&mut db, PAID).unwrap();
    run(
        &mut db,
        "create statement mk after insert or set or del items as insert log {kind: 'mk'}",
    )
    .unwrap();
    let before = Database::bound_counts();
    for w in [
        "insert other {n: 1, k: 'a'}",
        "put other {n: 2, k: 'b'}",
        "put other {id: 1, n: 3, k: 'a'}",
        "put other {n: 4, k: 'a'} if absent else set {n: n + new.n}",
        "insert other {n: 5, k: 'c'} if absent returning id",
        "set other {n: 6} where id = 2",
        "set other {n: n + 1} where n > 0 order n limit 1 returning id",
        "del other where id = 2",
        "del other where n > 0 order n limit 1 returning id",
        "put other [{n: 1, k: 'x'}, {n: 2, k: 'y'}]",
        "set other {n: 0} where n >= 0",
        "del other where n >= 0",
    ] {
        run(&mut db, w).unwrap_or_else(|e| panic!("{w}: {e}"));
    }
    assert_eq!(Database::bound_counts(), before, "nothing asked or kept");
    // And the bound collection's statements, against it.
    run(&mut db, "insert items {n: 1}").unwrap();
    assert_eq!(Database::bound_counts(), (before.0 + 1, before.1 + 1));
}

/// A `set` over many rows asks each its condition and keeps the few that
/// pass, never a pair a row.
#[test]
fn a_set_over_many_rows_keeps_the_few_that_pass() {
    let mut db = database();
    let docs = (0..20_000)
        .map(|i| format!("{{status: 'open', total: {i}, account: 1}}"))
        .collect::<Vec<_>>()
        .join(", ");
    run(&mut db, &format!("put orders [{docs}]")).unwrap();
    run(&mut db, "put accounts {owner: 'ann', balance: 0}").unwrap();
    run(&mut db, PAID).unwrap();
    let (asked, kept) = Database::bound_counts();
    run(
        &mut db,
        "set orders {status: case when total < 5 then 'paid' else 'open' end} where total >= 0",
    )
    .unwrap_or_else(|e| panic!("{e}"));
    let (asked2, kept2) = Database::bound_counts();
    assert_eq!((asked2 - asked, kept2 - kept), (20_000, 5));
    assert_eq!(rows(&mut db, "get ledger count"), [[int(5)]]);
    assert_eq!(rows(&mut db, "get accounts select balance"), [[int(-10)]]);
}

/// The rows a write keeps for its bindings stand in memory until its end,
/// where the file holds them in a tenth of it or less: what a `set` made
/// them grow by there is held to 256 MiB, as what it writes is. 240 rows
/// given 40 000 empty texts each are 40 KB a row written, and 1.3 MB kept.
#[test]
fn rows_kept_for_a_binding_are_counted_in_memory() {
    fennec_ql::install();
    let mut db = Database::new();
    run(&mut db, "create collection t (n int, m json)").unwrap();
    run(&mut db, "create collection log (n int)").unwrap();
    for n in 1..=240 {
        run(&mut db, &format!("put t {{n: {n}}}")).unwrap();
    }
    let light = [Value::List(vec![text(""); 40_000])];
    let set =
        |db: &mut Database, sql: &str| db.execute_with(&fennec_ql::parse_one(sql).unwrap(), &light);
    set(&mut db, "set t {m: $1}").expect("written, none kept");
    run(&mut db, "set t {m: null}").unwrap();
    run(
        &mut db,
        "create statement noted after set t as begin insert log {n: new.n} end",
    )
    .unwrap();
    let said = set(&mut db, "set t {m: $1}").unwrap_err().to_string();
    assert!(said.contains("at most 256 MiB over its rows"), "{said}");
    assert_eq!(
        rows(&mut db, "get t select count() where m is null"),
        [[int(240)]]
    );
    set(&mut db, "set t {m: $1} where n <= 100").expect("fewer rows");
    assert_eq!(rows(&mut db, "get log select count()"), [[int(100)]]);
}
