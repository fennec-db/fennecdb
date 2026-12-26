//! A policy's `call` lines as the server meets them
//! (`docs/design/named-statements.md`, *Authority*): `* call` is refused at
//! the start, and a line naming a statement the database does not hold is
//! logged -- as the server starts, and as a `drop` takes one away -- since
//! a typo grants nothing, silently, otherwise.

use crate::support::*;
use std::time::{Duration, Instant};

const SECRET: &str = "thirty-two bytes and a few more, for HS256";

fn policy(tag: &str, text: &str) -> (String, String) {
    let secret = tmp("calls", &format!("{tag}.secret"));
    std::fs::write(&secret, SECRET).unwrap();
    let policy = tmp("calls", &format!("{tag}.policy"));
    std::fs::write(&policy, text).unwrap();
    (
        secret.to_str().unwrap().to_string(),
        policy.to_str().unwrap().to_string(),
    )
}

#[test]
fn star_call_is_refused_at_the_start() {
    let file = tmp("calls", "star.fennec");
    for (n, (text, why)) in [
        ("* call\n", "`* call` grants no statement"),
        ("* call for admin\n", "`* call` grants no statement"),
        ("transfer read,call\n", "`call` stands alone"),
        ("transfer call where $from = 1\n", "`call` takes no filter"),
        // Behind a mark no editor shows, the line held nothing.
        (
            "\u{feff}ledger append-only\n",
            "the file begins with a byte order mark: save it as UTF-8 without one",
        ),
    ]
    .iter()
    .enumerate()
    {
        let (secret, policy) = policy(&format!("star{n}"), text);
        let log = match try_start(&[
            "--file",
            file.to_str().unwrap(),
            "--http-token",
            "root",
            "--jwt-secret-file",
            &secret,
            "--policy",
            &policy,
        ]) {
            Ok(s) => panic!("{text:?} was taken, port {}", s.port),
            Err(log) => log,
        };
        assert!(
            log.contains(&format!("policy line 1: {why}")),
            "{text:?}: {log}"
        );
    }
}

#[test]
fn a_call_line_naming_no_statement_is_logged() {
    let file = tmp("calls", "logged.fennec");
    let f = file.to_str().unwrap();
    // `mine` defined before the policy is read.
    {
        let server = start(&["--file", f, "--http-token", "root"]);
        let mut http = server.http().with_token("root");
        http.run("create collection notes (owner text @hash, body text)");
        http.run(
            "create statement mine() claims (sub text) as get notes select body where owner = \
             $jwt.sub",
        );
        server.terminate();
    }
    let (secret, policy) = policy("logged", "ghost call\nmine call for reader\n");
    let server = start(&[
        "--file",
        f,
        "--http-token",
        "root",
        "--jwt-secret-file",
        &secret,
        "--policy",
        &policy,
    ]);
    let ghost = "policy line 1 grants calling statement `ghost`";
    let mine = "policy line 2 grants calling statement `mine`";
    assert!(server.logged(ghost, Duration::from_secs(10)));
    assert!(!server.log.lock().unwrap().contains(mine));
    server.http().with_token("root").run("drop statement mine");
    assert!(server.logged(mine, Duration::from_secs(10)));
}

/// So are an `append-only` line naming no collection of the database's,
/// which held nothing while every row of the one it meant was changed, and a
/// rule comparing a field with a value of another kind, by which rows its
/// condition lets through: none, those without the field, or, where nothing
/// holds it, every one.
#[test]
fn a_line_that_holds_nothing_or_gives_no_row_is_logged() {
    let file = tmp("calls", "nothing.fennec");
    let f = file.to_str().unwrap();
    {
        let server = start(&["--file", f, "--http-token", "root"]);
        let mut http = server.http().with_token("root");
        http.run("create collection ledger (amount int, at timestamp, owner text)");
        http.run("create collection held (level float, tags [int], gone bool, name text)");
        server.terminate();
    }
    let (secret, policy) = policy(
        "nothing",
        "ledger read,write where amount <= '3' and (at < '2021' or not (owner > 5))\n\
         ledgr append-only\n\
         held append-only\n\
         held read where level > 3 and level < 9.5 and id < 10 and tags has 2 and name != '3'\n\
         held insert where (level > true) = false\n\
         held read where level not in (3, '4') or level in (3, '4') or level = '3' or gone != 1\n\
         held read where not (tags has '2') or not (level ~ '3%') or not (['2'] has level)\n\
         held read where id not in (get ledger select id where amount <= '3')\n\
         * read where owner != 7 for admin\n",
    );
    let server = start(&[
        "--file",
        f,
        "--http-token",
        "root",
        "--jwt-secret-file",
        &secret,
        "--policy",
        &policy,
    ]);
    // The last of them, the rules in their order.
    let last = "policy line 9: `owner` of `ledger` is a text and 7 is an int: the condition \
                lets every row through";
    assert!(server.logged(last, Duration::from_secs(10)));
    let log = server.log.lock().unwrap().clone();
    let said: Vec<&str> = (log.lines())
        .filter_map(|l| l.find("policy line ").map(|at| &l[at + 12..]))
        .collect();
    assert_eq!(
        said,
        [
            "2: `ledgr append-only` names a collection the database does not hold: it holds \
             nothing until it does",
            "1: `amount` of `ledger` is an int and \"3\" is a text: the condition lets no row \
             through",
            "1: `at` of `ledger` is a timestamp and \"2021\" is a text no time is written as: \
             the condition lets no row through",
            "1: `owner` of `ledger` is a text and 5 is an int: the condition lets through only \
             the rows without `owner`",
            "5: `level` of `held` is a float and true is a bool: the comparison says the same of \
             every row that has `level`",
            "6: `level` of `held` is a float and \"4\" is a text: no row is kept out by it",
            "6: `level` of `held` is a float and \"4\" is a text: no row is found by it",
            "6: `level` of `held` is a float and \"3\" is a text: the condition lets no row \
             through",
            "6: `gone` of `held` is a bool and 1 is an int: the condition lets every row through",
            "7: `tags` of `held` is a [int] and \"2\" is a text: the condition lets every row \
             through",
            "7: `level` of `held` is a float and \"3%\" is a text: the condition lets every row \
             through",
            "7: `level` of `held` is a float and \"2\" is a text: the condition lets every row \
             through",
            "8: `amount` of `ledger` is an int and \"3\" is a text: the condition lets through \
             every row that has `amount`",
            &last["policy line ".len()..],
        ],
        "{log}"
    );
}

/// A tenant made with its schema, as a router makes one, is opened empty
/// first: its open says nothing of the policy's lines, and the schema's
/// landing says those whose statement is still missing. Said at the open
/// too, every line naming a statement was logged at every create -- 8 a
/// match, 400 for 50 matches in the Wickfen spike. Mutation: the open of
/// a file it made logging as any open does.
#[test]
fn a_tenant_made_with_its_schema_logs_only_what_it_still_misses() {
    let dir = tmp("calls", "made-dir");
    std::fs::create_dir_all(&dir).unwrap();
    let (secret, policy) = policy("made", "ring call\nghost call\n");
    let server = start(&[
        "--admin-token",
        "adm",
        "--dir",
        dir.to_str().unwrap(),
        "--jwt-secret-file",
        &secret,
        "--policy",
        &policy,
    ]);
    let mut admin = server.http().with_token("adm");
    assert_eq!(admin.ask("PUT", "/_admin/tenants/acme", "").status, 201);
    let schema = format!(
        "{{\"format\":1,\"fennecql\":{}}}",
        json_string(
            "create collection notes (owner text @hash, body text); create statement ring() \
             claims (sub text) as get notes select body where owner = $jwt.sub"
        )
    );
    let a = admin.ask("POST", "/_admin/tenants/acme/schema", &schema);
    assert_eq!(a.status, 200, "{}", a.body);
    let ghost = "tenant `acme`: policy line 2 grants calling statement `ghost`";
    assert!(server.logged(ghost, Duration::from_secs(10)));
    let log = server.log.lock().unwrap().clone();
    assert!(!log.contains("statement `ring`"), "{log}");
    assert_eq!(log.matches(ghost).count(), 1, "{log}");
}

/// A node says each of those lines once a tenant, however often the tenant
/// is closed idle and opened again at its next request: said at every open,
/// a policy of one typo filled the node's log with it. One made under the
/// name of a tenant deleted is told of anew.
#[test]
fn a_node_says_a_tenant_s_lines_once() {
    let dir = tmp("calls", "once-dir");
    std::fs::create_dir_all(&dir).unwrap();
    let (secret, policy) = policy("once", "ghost call\nledgr append-only\n");
    let server = start(&[
        "--admin-token",
        "adm",
        "--idle-close",
        "1",
        "--dir",
        dir.to_str().unwrap(),
        "--jwt-secret-file",
        &secret,
        "--policy",
        &policy,
    ]);
    let mut admin = server.http().with_token("adm");
    for opens in [2, 1] {
        let made = admin.ask("PUT", "/_admin/tenants/acme", "");
        assert_eq!(made.status, 201, "{}", made.body);
        for _ in 0..opens {
            let until = Instant::now() + Duration::from_secs(60);
            while admin.ask("GET", "/_admin/open", "").body != "[]" {
                assert!(Instant::now() < until, "the tenant is not closed");
                std::thread::sleep(Duration::from_millis(50));
            }
            let read = admin.ask("GET", "/_admin/tenants/acme/lineage", "");
            assert_eq!(read.status, 200, "{}", read.body);
        }
        let gone = admin.ask("DELETE", "/_admin/tenants/acme", "");
        assert_eq!(gone.status, 204, "{}", gone.body);
    }
    let (_, log) = server.terminate();
    for line in [
        "tenant `acme`: policy line 1 grants calling statement `ghost`",
        "tenant `acme`: policy line 2: `ledgr append-only`",
    ] {
        assert_eq!(log.matches(line).count(), 2, "{log}");
    }
}

/// A `call` line naming a scheduled statement is logged, as one naming a
/// statement bound to writes is: the clock runs it, and no call of a
/// token's does. So is a `wake` line naming it, which no write wakes, and
/// either line naming a webhook consumer, whose events run it. The fixture
/// a server's build wrote holds `lapse`, run every 15 minutes, and
/// `stripe_paid`, taking hook `stripe`'s events.
#[test]
fn a_call_line_naming_a_scheduled_or_a_hook_s_statement_is_logged() {
    let file = tmp("calls", "scheduled.fennec");
    std::fs::copy(
        concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../fennec-core/tests/statements.fennec"
        ),
        &file,
    )
    .unwrap();
    let (secret, policy) = policy(
        "scheduled",
        "lapse call\nlapse wake\nstripe_paid call\nstripe_paid wake\n",
    );
    let server = start(&[
        "--file",
        file.to_str().unwrap(),
        "--http-token",
        "root",
        "--jwt-secret-file",
        &secret,
        "--policy",
        &policy,
    ]);
    for line in [
        "policy line 1 grants calling statement `lapse`, which runs by the clock",
        "policy line 2 grants waking statement `lapse`, which runs by the clock",
        "policy line 3 grants calling statement `stripe_paid`, which takes a hook's events",
        "policy line 4 grants waking statement `stripe_paid`, which takes a hook's events",
    ] {
        assert!(server.logged(line, Duration::from_secs(10)), "{line}");
    }
}

/// A statement bound to writes that was stored before what it compares was
/// asked its kinds -- an int beside a text, true of every row -- runs on as it
/// did, so the server says it as it opens the file, a node as it opens the
/// tenant, naming it and why; defined again it is refused, and dropped it is
/// said no more. Mutation: either open not asking.
#[test]
fn a_binding_stored_before_its_kinds_were_asked_is_said_at_the_open() {
    for (op, dir) in [("<", "ordered"), ("!=", "unequal")] {
        said_at_the_open(op, tmp("calls", dir));
    }
}

fn said_at_the_open(op: &str, dir: std::path::PathBuf) {
    use fennec_core::codec::{encode_str, put_uvarint};
    let text = &format!("create statement purge after set docs as del kids where n {op} new.w");
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("acme.fennec");
    let mut db = fennec_core::engine::Database::new();
    for s in fennec_ql::parse(
        "create collection docs (w text); create collection kids (n int @sorted);
         put docs {w: 'a'}; put kids [{n: 1}, {n: 2}]",
    )
    .unwrap()
    {
        db.execute(&s).unwrap();
    }
    // The record a version that defined it wrote: a binding's (op 3) after
    // `set`, its digest its tree's.
    let mut body = vec![3u8];
    put_uvarint(&mut body, 0);
    put_uvarint(&mut body, db.change_seq() + 1);
    put_uvarint(&mut body, fennec_core::named::GRAMMAR_EPOCH as u64);
    let digest = fennec_ql::definition(text).unwrap().digest().unwrap();
    body.extend_from_slice(&digest.to_le_bytes());
    encode_str(&mut body, "purge");
    put_uvarint(&mut body, 1);
    encode_str(&mut body, "docs");
    encode_str(&mut body, "docs");
    body.push(2);
    encode_str(&mut body, text);
    let mut bytes = db.snapshot();
    bytes.extend_from_slice(&fennec_core::engine::record(13, 0, &body));
    std::fs::write(&file, bytes).unwrap();

    let why = &format!(
        "statement `purge`, statement 1 of its body: `n` is int, and new.w is text: `{op}` \
         between them holds for every row or for none: it was defined before this was refused, \
         and is to be defined again"
    );
    let node = start(&["--admin-token", "adm", "--dir", dir.to_str().unwrap()]);
    let mut c = node.http();
    c.query_at("/t/acme", "get kids count").unwrap();
    assert!(node.logged(&format!("tenant `acme`: {why}"), Duration::from_secs(10)));
    assert_eq!(node.terminate().0, 0);

    let f = file.to_str().unwrap();
    let server = start(&["--file", f]);
    assert!(server.logged(why, Duration::from_secs(10)));
    let mut c = server.http();
    c.run("set docs {w: 'b'} where id = 1");
    assert_eq!(count(&c.run("get kids count")), 0, "it ran on");
    let (status, said) = (c.query(&text.replace("create", "create or replace"))).unwrap_err();
    assert_eq!(status, 400, "{said}");
    c.run("drop statement purge");
    assert_eq!(server.terminate().0, 0);
    let (_, log) = start(&["--file", f]).terminate();
    assert!(!log.contains("purge"), "{log}");
}
