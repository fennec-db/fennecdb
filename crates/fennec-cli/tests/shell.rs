//! The shell reading statements written over several lines: piped, given
//! with `-c`, and typed or pasted at a terminal (a pseudo-terminal the test
//! drives). It ran each line whose brackets were closed as it came, so
//! `del notes` with `where id = 3` on the next line deleted every row and
//! then refused the `where`; each test here failed so, but the two that
//! hold what stayed -- `-c` reading a text whole, and a read typed on one
//! line answering at Enter.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_fennec");

/// A directory of its own, removed at the end.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let d =
            std::env::temp_dir().join(format!("fennec-cli-shell-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }

    /// A file holding `notes`: ids 1 to 5, topics 4 3 4 3 4, `posted` 1 to 5.
    fn notes(&self) -> PathBuf {
        let f = self.0.join("notes.fennec");
        let out = c(
            &f,
            "create collection notes (body text, topic int @hash, posted int @sorted) \
             put notes [{body: \"a\", topic: 4, posted: 1}, {body: \"b\", topic: 3, posted: 2}, \
             {body: \"c\", topic: 4, posted: 3}, {body: \"d\", topic: 3, posted: 4}, \
             {body: \"e\", topic: 4, posted: 5}]",
        );
        assert!(out.status.success(), "{}", text(&out.stderr));
        f
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn c(file: &Path, cmd: &str) -> Output {
    Command::new(BIN)
        .arg(file)
        .args(["-c", cmd])
        .output()
        .unwrap()
}

/// `input` piped into the shell over `file`.
fn piped(file: &Path, input: impl AsRef<[u8]>) -> Output {
    use std::io::Write;
    let mut child = Command::new(BIN)
        .arg(file)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_ref())
        .unwrap();
    child.wait_with_output().unwrap()
}

/// The rows of each table printed, each row's cells joined by a space.
fn tables(out: &str) -> Vec<Vec<String>> {
    let lines: Vec<&str> = out.lines().map(|l| l.trim_end_matches('\r')).collect();
    let mut found = Vec::new();
    for (i, l) in lines.iter().enumerate() {
        if !l.is_empty() && l.chars().all(|c| c == '-' || c == ' ') && i > 0 {
            let rows = lines[i + 1..]
                .iter()
                .take_while(|r| !r.starts_with('('))
                .map(|r| r.split_whitespace().collect::<Vec<_>>().join(" "))
                .collect();
            found.push(rows);
        }
    }
    found
}

fn count(file: &Path, filter: &str) -> i64 {
    let out = c(file, &format!("get notes {filter} count"));
    assert!(out.status.success(), "{}", text(&out.stderr));
    tables(&text(&out.stdout))[0][0].parse().unwrap()
}

#[test]
fn a_read_written_over_lines_is_read_whole() {
    let d = Dir::new("read");
    let f = d.notes();
    let out = piped(
        &f,
        "get notes select body\n  where topic = 4\n  order posted desc\n",
    );
    assert_eq!(text(&out.stderr), "");
    assert_eq!(tables(&text(&out.stdout)), [["e", "c", "a"]]);
    // Each line but the last refused by the same check, at its own item:
    // a refusal before the end stands only where it stays in its place.
    let out = piped(
        &f,
        "get notes select topic + 1\n  as a, topic + 2\n  as b\n  order topic limit 1\n",
    );
    assert_eq!(text(&out.stderr), "");
    assert_eq!(tables(&text(&out.stdout)), [["4 5"]]);
}

/// A typed field compared with a value of another kind is refused, the
/// statement before it run and nothing after: `where posted < '3'` and `!=
/// '3'` took every note, and `= '3'` said there was none.
#[test]
fn a_field_beside_another_kind_is_refused() {
    let d = Dir::new("kinds");
    let f = d.notes();
    for (op, left) in [("<", 4), ("!=", 4), ("=", 4)] {
        let out = c(
            &f,
            &format!(
                "del notes where posted = 5; del notes where posted {op} '3'; del notes where id = 1"
            ),
        );
        assert!(!out.status.success());
        assert_eq!(
            text(&out.stderr).trim_end(),
            format!(
                "error: query error: `posted` is int, and '3' is text: `{op}` between them holds \
                 for every row or for none"
            )
        );
        assert_eq!(count(&f, ""), left);
    }
}

/// `require <n> else '<reason>'` over lines: the `else` on the line after
/// the count goes on with it, a write's and a read's, and the refusal
/// leads with the reason; nothing of the write lands.
#[test]
fn a_require_s_reason_on_the_next_line_goes_with_it() {
    let d = Dir::new("reason");
    let f = d.notes();
    let out = piped(
        &f,
        "del notes where topic = 9 require 1\n  else 'no such note'\nget notes\n  where id = 1\n  require 0\n  else \"it's there\"\n",
    );
    let err = text(&out.stderr);
    assert!(
        err.contains("error: unmet: no such note (`del notes` wrote 0 rows, and requires 1)"),
        "{err}"
    );
    assert!(
        err.contains("error: unmet: it's there (`get notes` answered 1 row, and requires 0)"),
        "{err}"
    );
    assert!(!err.contains("begins no statement"), "{err}");
    assert_eq!(count(&f, ""), 5);
}

#[test]
fn a_delete_written_over_lines_deletes_what_it_says() {
    let d = Dir::new("del");
    let f = d.notes();
    let out = piped(&f, "del notes\n  where id = 3\n");
    assert_eq!(text(&out.stderr), "");
    assert_eq!(count(&f, ""), 4);
    assert_eq!(count(&f, "where id = 3"), 0);
}

/// A named statement's definition over lines is one statement: its body's
/// `;`s cut none, and an unended `begin` reads on to its `end`, which no
/// bracket of the lexer's holds open -- the parser's refusal at the text's
/// end does. It is defined whole, and a `call` whose document is on the
/// next line goes with it, run as one statement.
#[test]
fn a_definition_over_lines_reads_as_one_statement() {
    let d = Dir::new("definition");
    let f = d.notes();
    let out = piped(
        &f,
        "create statement mine($t int) claims (sub text) as begin\n  get notes select body \
         where topic = $t;\n  del notes where id = 1 and body = $jwt.sub\nend\ncall mine\n  \
         {t: 4} as {sub: 'nobody'}\nget notes count\ncreate statement open() as begin\n  get \
         notes select body\n",
    );
    let err = text(&out.stderr);
    assert_eq!(
        err.lines().filter(|l| l.starts_with("error:")).count(),
        1,
        "{err}"
    );
    assert!(
        text(&out.stdout).contains("statement `mine` defined"),
        "{err}"
    );
    assert!(!err.contains("begins no statement"), "{err}");
    assert!(
        err.ends_with(
            "a body's statements are cut by `;`, and `end` closes it; found end of input\n"
        ),
        "{err}"
    );
    assert_eq!(tables(&text(&out.stdout)), [["5"]]);
    assert_eq!(count(&f, ""), 5);
}

/// A statement bound to a collection's writes over lines is one statement
/// too -- its events, its collection, its condition and its body each going
/// on with the next line -- read whole and defined once; the write after
/// it wakes it, in its block.
#[test]
fn a_binding_over_lines_reads_as_one_statement() {
    let d = Dir::new("binding");
    let f = d.notes();
    let out = piped(
        &f,
        "create collection log (note int)\ncreate collection counts (n int)\nput counts {n: \
         0}\ncreate statement noted\n  after insert or set\n  notes\n  where new.topic = 4\n  \
         and new.body != ''\nas begin\n  insert log {note: new.id};\n  set counts {n: n + 1} \
         where id = 1\nend\nget notes count\ncreate statement kept after del notes as insert \
         log {note: old.id}\n  \ninsert notes {body: 'f', topic: 4, posted: 6}\nget counts \
         select n\n",
    );
    let err = text(&out.stderr);
    let errors = err.lines().filter(|l| l.starts_with("error:")).count();
    assert_eq!(errors, 0, "{err}");
    assert!(!err.contains("begins no statement"), "{err}");
    assert_eq!(tables(&text(&out.stdout)), [["5"], ["1"]]);
    assert_eq!(count(&f, ""), 6);
}

/// The shell hands no parameters over: a `$1` it is typed is refused, where
/// over no rows it was an answer. A definition's are its calls'.
#[test]
fn a_parameter_the_shell_has_none_for_is_refused() {
    let d = Dir::new("unbound");
    let f = d.notes();
    for sql in [
        "get notes where topic = 99 and posted = $1",
        "del notes where topic = 99 and posted = $1",
        "del notes; get notes where topic = 99 and posted = $1",
    ] {
        let out = c(&f, sql);
        assert!(!out.status.success(), "{sql}");
        let err = text(&out.stderr);
        assert!(err.contains("parameter $1 is not bound"), "{sql}: {err}");
    }
    let out = c(
        &f,
        "create statement by_topic($topic int) as get notes where topic = $topic count; \
         call by_topic {topic: 4}",
    );
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(text(&out.stdout).contains('3'), "{}", text(&out.stdout));
    assert_eq!(count(&f, ""), 5);
}

/// A statement run by the clock, written over lines -- its schedule, its
/// unit on a line of its own, its zone and its body each going on with the
/// next line -- reads whole, and is refused once, in the engine's words:
/// the shell runs no schedule, so takes none; the lines after it run.
#[test]
fn a_schedule_over_lines_reads_as_one_statement() {
    let d = Dir::new("schedule");
    let f = d.notes();
    let out = piped(
        &f,
        "create statement tidy\n  every 1\n  d in\n  'Europe/Berlin'\n  comment 'Tidies'\nas \
         del notes\n  where topic = 4\nget notes count\n",
    );
    let err = text(&out.stderr);
    let errors: Vec<&str> = err.lines().filter(|l| l.starts_with("error:")).collect();
    assert_eq!(errors.len(), 1, "{err}");
    assert!(
        errors[0].contains("no scheduler runs this database's statements"),
        "{err}"
    );
    assert!(!err.contains("begins no statement"), "{err}");
    assert_eq!(tables(&text(&out.stdout)), [["5"]]);
}

/// A webhook consumer written over lines -- its parameter's `from` with no
/// hook yet, `on` at a line's end before its `hook`, its condition and its
/// body each going on with the next line -- reads whole, and is refused
/// once, in the engine's words, until a server takes events (F4's slice
/// 1); the lines after it run.
#[test]
fn a_hook_over_lines_reads_as_one_statement() {
    let d = Dir::new("hook");
    let f = d.notes();
    let out = piped(
        &f,
        "create statement tidy($topic int from event.data.\"topic-id\")\n  on\n  hook stripe \
         where\n  event.type = 'x'\n  comment 'Tidies'\nas del notes\n  where topic = \
         $topic\nget notes count\n",
    );
    let err = text(&out.stderr);
    let errors: Vec<&str> = err.lines().filter(|l| l.starts_with("error:")).collect();
    assert_eq!(errors.len(), 1, "{err}");
    assert!(
        errors[0].contains("no server takes this database's webhook events"),
        "{err}"
    );
    assert!(!err.contains("begins no statement"), "{err}");
    assert_eq!(tables(&text(&out.stdout)), [["5"]]);
}

/// A quoted key left open at a line's end is refused there, as the lexer
/// refuses a control character in a key: the shell's gate closes it at
/// the line's end, where a string would read on, so the line after it is
/// no part of the key and runs (`lexer::Unclosed`).
#[test]
fn a_key_open_at_a_line_s_end_swallows_no_line() {
    let d = Dir::new("open-key");
    let f = d.notes();
    let out = piped(
        &f,
        "create statement s on hook h where event.\"order\nget notes count\n",
    );
    let err = text(&out.stderr);
    let errors: Vec<&str> = err.lines().filter(|l| l.starts_with("error:")).collect();
    assert_eq!(errors.len(), 1, "{err}");
    assert!(errors[0].contains("no control character"), "{err}");
    assert_eq!(tables(&text(&out.stdout)), [["5"]]);
}

/// A script of statements, each over several lines -- a schema, a
/// document, a `set`, a `del` that picks its row, reads -- runs as
/// written, and a blank line between two lines of a statement is white
/// space, as in `-c`.
#[test]
fn a_script_of_statements_over_lines_runs_as_written() {
    let d = Dir::new("script");
    let f = d.0.join("script.fennec");
    let out = piped(
        &f,
        "create collection notes (
  body   text,
  topic  int @hash,
  posted int @sorted
)
put notes [
  {body: \"a\", topic: 4, posted: 1},
  {body: \"b\", topic: 3, posted: 2},
  {body: \"c\", topic: 4, posted: 3}
]
set notes {topic: 9}

  where body = \"b\"
del notes
  where topic = 4
  order posted
  limit 1
get notes select body, topic
  order posted
",
    );
    assert_eq!(text(&out.stderr), "");
    assert_eq!(tables(&text(&out.stdout)), [["b 9", "c 4"]]);
}

/// A `;`, a keyword or a quote inside a string or a comment ends nothing
/// and opens nothing: a comment's apostrophe once kept the shell reading
/// to the end of its input, every statement after it dropped.
#[test]
fn strings_and_comments_hold_no_end() {
    let d = Dir::new("strings");
    let f = d.notes();
    let out = piped(
        &f,
        "put notes {body: \"a; where id = 3\", topic: 7}
put notes {body: 'del notes; -- no', topic: 7}
-- it's a comment; del notes
# a \"quoted\" where
del notes -- the ones of topic 7; it's fine
  where topic = 7
  and body ~ \"where\"
get notes select body where topic = 7
",
    );
    assert_eq!(text(&out.stderr), "");
    assert_eq!(tables(&text(&out.stdout)), [["del notes; -- no"]]);
    assert_eq!(count(&f, ""), 6);
}

/// A word that begins no statement may go on with the statement before
/// it: `wher` for `where` refuses the `del` too, rather than leave it to
/// delete every row.
#[test]
fn a_word_that_begins_no_statement_holds_back_the_one_before() {
    let d = Dir::new("typo");
    let f = d.notes();
    let out = piped(&f, "del notes\nwher id = 3\nget notes count\n");
    let said = text(&out.stderr);
    assert!(said.contains("unknown command `wher`"), "{said}");
    assert!(
        said.contains("not run either") && said.contains("del notes"),
        "{said}"
    );
    assert_eq!(tables(&text(&out.stdout)), [["5"]]);
    // Refused for what was read, the next statement runs.
    let out = piped(&f, "get notes limit \"x\"\nput notes {body: \"f\"}\n");
    let said = text(&out.stderr);
    assert!(said.contains("`limit` takes a whole number"), "{said}");
    assert!(text(&out.stdout).contains("1 records"));
    assert_eq!(count(&f, ""), 6);
}

/// A statement refused at its line's end for what it found there -- the
/// end, and with the next line read that line's first word -- is refused
/// alone, and the statements before and after it run. Held to be another
/// refusal each time, it took the next line for a part of itself, and the
/// statement there was dropped and named nowhere; and what the lexer
/// refuses, a date with no quotes, took the statement before it along.
#[test]
fn the_statements_beside_a_refused_one_run() {
    let d = Dir::new("beside-refused");
    let f = d.notes();
    for (refused, says) in [
        ("del notes where 'topic = 1'", "a value alone is no test"),
        ("get notes where topic = 1 or 2", "a value alone is no test"),
        (
            "del notes order by 'topic' limit 1",
            "a value alone is no key",
        ),
        ("get notes order by 'topic'", "a value alone is no key"),
        (
            "select count(*) from notes limit 1",
            "`limit` beside an aggregate",
        ),
        ("insert into notes", "an insert names its fields"),
        ("create collection extra", "expected `(`"),
        ("put notes {posted: 2026-01-01}", "is a subtraction here"),
        ("put notes {body: 'C:\\Users'}", "unknown escape `\\U`"),
        ("get notes where topic = ?", "unexpected character `?`"),
    ] {
        let out = piped(
            &f,
            format!(
                "put notes {{body: \"before\"}}\n{refused}\nput notes {{body: \"after\"}}\n\
                 put notes {{body: \"last\"}}\n"
            ),
        );
        let said = text(&out.stderr);
        assert!(said.contains(says), "{refused}: {said}");
        let errors = said.lines().filter(|l| l.starts_with("error:"));
        assert_eq!(errors.count(), 1, "{refused}: {said}");
        for body in ["before", "after", "last"] {
            let made = count(&f, &format!("where body = \"{body}\""));
            assert_eq!(made, 1, "{refused}: {body}");
        }
        c(&f, "del notes where body in ['before', 'after', 'last']");
        assert_eq!(count(&f, ""), 5, "{refused}");
    }
    // What it refused begins no statement: the one before it, which it may
    // go on with, is not run either, and named.
    let out = piped(&f, "del notes\n? id = 3\nget notes count\n");
    let said = text(&out.stderr);
    assert!(said.contains("unexpected character `?`"), "{said}");
    assert!(said.contains("not run either, since `?` may go on with it: del notes"));
    assert_eq!(tables(&text(&out.stdout)), [["5"]]);
}

/// A definition refused takes its body with it, to its `end`: read as
/// statements of their own, the lines under the one refused ran on the rows,
/// and so did the whole body of a definition whose `as` was forgotten.
#[test]
fn the_body_of_a_refused_definition_is_not_run() {
    let d = Dir::new("refused-body");
    let f = d.notes();
    let rest = ";\n  del notes where true;\n  set notes {topic: 9} where true;\nend";
    let begun = "create or replace statement tidy($t int) public as begin\n  ";
    for (script, says) in [
        ("create statement tidy()\ndel notes".to_string(), "follows `as`"),
        (
            "create statement tidy()\nbegin\n  del notes;\n  del notes;\nend;".into(),
            "follows `as`",
        ),
        (
            "create statement tidy after insert notes\ndel notes where true;".into(),
            "a bound statement's body follows",
        ),
        (
            format!("{begun}del notes wher topic = $t{rest}"),
            "found `wher`",
        ),
        (
            format!("{begun}del notes where topic = $t\n  del notes where true{rest}"),
            "are cut by `;`",
        ),
        (
            format!("{begun}del notes where 'topic = 1'{rest};"),
            "a value alone is no test",
        ),
        (
            format!("{begun}put notes {{posted: 2026-01-01}}{rest}"),
            "is a subtraction here",
        ),
        (
            format!("create statement tidy($t text) public\n  check $t = 'a' or 'b'\n  as begin\n  del notes where true{rest}"),
            "a value alone is no test",
        ),
        (
            format!("create trigger tidy after insert on notes\nbegin\n  delete from notes{rest};"),
            "trigger",
        ),
        (
            "create procedure tidy()\nas\ndelete from notes;".into(),
            "a routine here is a named statement",
        ),
        (
            "create function tidy() returns trigger as $$\ndeclare\n  n int;\nbegin\n  delete from notes;\n  delete from notes;\nend $$ language plpgsql;".into(),
            "a routine here is a named statement",
        ),
        (
            "create trigger tidy after insert on notes\nfor each row execute function tidy();".into(),
            "a trigger here is a statement",
        ),
    ] {
        let out = piped(
            &f,
            format!("put notes {{body: \"before\"}}\n{script}\nput notes {{body: \"after\"}}\n"),
        );
        let said = text(&out.stderr);
        assert!(said.contains(says), "{script}: {said}");
        let errors = said.lines().filter(|l| l.starts_with("error:"));
        assert_eq!(errors.count(), 1, "{script}: {said}");
        for body in ["before", "after"] {
            let made = count(&f, &format!("where body = \"{body}\""));
            assert_eq!(made, 1, "{script}: {body}");
        }
        c(&f, "del notes where body in ['before', 'after']");
        assert_eq!(count(&f, "where topic != 9"), 5, "{script}");
        assert!(!said.contains("not run either"), "{script}: {said}");
    }
    // With no `end` the rest of the script may be its body's, and is said
    // not to have run.
    let out = piped(
        &f,
        format!("{begun}del notes wher topic = $t;\n  del notes where true;\nput notes {{body: \"after\"}}\n"),
    );
    let said = text(&out.stderr);
    assert!(said.contains("found `wher`"), "{said}");
    let rest = "not run either: the lines after it, read as the rest of its definition";
    assert!(said.contains(rest), "{said}");
    assert_eq!(count(&f, ""), 5);
}

/// The lines a definition with no `end` takes along are passed over: each
/// read again with all before it, these took minutes.
#[test]
fn a_definition_with_no_end_takes_a_long_script_along_at_once() {
    let d = Dir::new("no-end");
    let f = d.notes();
    let put = "put notes {body: \"a line as long as a script's are\", topic: 1}\n";
    let script = format!(
        "create statement tidy() as begin\n  del notes wher topic = 1;\n{}",
        put.repeat(4000)
    );
    let before = std::time::Instant::now();
    let out = piped(&f, &script);
    let took = before.elapsed();
    let said = text(&out.stderr);
    assert!(said.contains("not run either: the lines after"), "{said}");
    assert_eq!(count(&f, ""), 5);
    assert!(took.as_secs() < 60, "{took:?}");
}

/// After a refused statement, a statement whose string runs over lines is
/// read whole: the refusal ended where its own text did, and the lines read
/// inside the string were dropped with it, the last run alone as `del
/// notes`.
#[test]
fn a_string_over_lines_after_a_refusal_is_read_whole() {
    let d = Dir::new("refused-string");
    let f = d.notes();
    let out = piped(
        &f,
        "get notes limit \"x\"\nput notes {body: \"a note of two lines:\ndel notes -- the end\"}\n",
    );
    assert!(text(&out.stderr).contains("`limit` takes a whole number"));
    assert_eq!(count(&f, ""), 6);
    assert_eq!(count(&f, "where body ~ \"the end\""), 1);
}

/// A `\'` in single quotes is refused, and the statement holding it alone: it
/// ends one text, `'C:\'`, and is a quote in another, `'it\'s'`, as MySQL
/// writes it. Read one way alone, the other took the lines after it for its
/// text, up to the next quote: of the statements in them none ran, and none
/// was named.
#[test]
fn a_backslash_before_a_quote_takes_no_line_after_it() {
    let d = Dir::new("backslash-quote");
    let f = d.notes();
    for refused in [
        r"insert into notes (body, topic) values ('C:\', 1);",
        r"insert into notes (body, topic) values ('C:\', 1), ('D:\', 2);",
        r"insert into notes (body, topic) values ('it\'s', 1);",
        r"insert into notes (body, topic) values ('it\'s', 1), ('a \'b\'', 2);",
        r"put notes {body: 'it\'s', topic: 1}",
        r"put notes {body: 'C:\'}",
        r"del notes where body = 'C:\' or body = 'it''s'",
        "insert into notes (body) values ('two lines of \\'it\\'\nand its end');",
        "insert into notes (body) values ('two lines, and \nC:\\');",
    ] {
        let out = piped(
            &f,
            format!(
                "insert into notes (body) values ('before');\n{refused}\n\
                 insert into notes (body) values ('after');\n\
                 insert into notes (body) values ('last');\nget notes count\n"
            ),
        );
        let said = text(&out.stderr);
        assert!(!out.status.success(), "{refused}");
        assert!(
            said.contains("`\\'`") || said.contains(r"\\"),
            "{refused}: {said}"
        );
        let errors = said.lines().filter(|l| l.starts_with("error:"));
        assert_eq!(errors.count(), 1, "{refused}: {said}");
        assert_eq!(tables(&text(&out.stdout)), [["8"]], "{refused}: {said}");
        c(&f, "del notes where body in ['before', 'after', 'last']");
        assert_eq!(count(&f, ""), 5, "{refused}");
    }
    // A definition's body ends at its `end` past either.
    for held in [r"'C:\'", r"'it\'s'"] {
        let out = piped(
            &f,
            format!(
                "create statement s() as begin\n  insert into notes (body) values ({held});\n  \
                 del notes where topic = 4;\nend\nget notes count\n"
            ),
        );
        assert_eq!(
            tables(&text(&out.stdout)),
            [["5"]],
            "{held}: {}",
            text(&out.stderr)
        );
        assert_eq!(count(&f, ""), 5, "{held}");
    }
    // One written as SQL has it holds its lines, as ever.
    let out = piped(
        &f,
        "insert into notes (body, topic) values ('a backslash, \\\\, and \n''its'' line', 9);\n",
    );
    assert_eq!(text(&out.stderr), "");
    let held = tables(&text(
        &c(&f, "get notes select body where topic = 9").stdout,
    ));
    assert_eq!(held.len(), 1);
    assert_eq!(count(&f, ""), 6);
}

/// A `;` ends a statement, and a clause written past it holds the
/// statement back, as `-c` refuses the two: `del notes; where id = 3` on
/// one line deletes nothing, piped (here), typed and pasted (below).
#[test]
fn a_clause_past_a_semicolon_holds_its_statement_back() {
    let d = Dir::new("semicolon");
    let f = d.notes();
    let out = piped(&f, "del notes; where id = 3\nget notes count\n");
    let said = text(&out.stderr);
    assert!(said.contains("unknown command `where`"), "{said}");
    assert!(said.contains("not run either"), "{said}");
    assert_eq!(tables(&text(&out.stdout)), [["5"]]);
    // A `;` at a line's end ends the statement there, and a clause on the
    // next line still holds it back: it waits for that line, as any
    // statement piped does.
    let out = piped(&f, "del notes;\nwhere id = 3\nget notes count\n");
    let said = text(&out.stderr);
    assert!(said.contains("unknown command `where`"), "{said}");
    assert!(said.contains("not run either"), "{said}");
    assert_eq!(tables(&text(&out.stdout)), [["5"]]);
    let out = piped(&f, "del notes where id = 3;\nget notes count\n");
    assert_eq!(text(&out.stderr), "");
    assert_eq!(tables(&text(&out.stdout)), [["4"]]);
}

/// `.quit` in a script waits behind the statement before it, as every
/// `.` command does there: the `del` it interrupts deletes the one row its
/// `where` names, a `put` before it is kept, and nothing read past it runs.
#[test]
fn a_quit_in_a_script_waits_behind_the_write_it_interrupts() {
    let d = Dir::new("quit");
    let f = d.notes();
    let out = piped(&f, "del notes\n.quit\n  where id = 3\nget notes count\n");
    assert_eq!(text(&out.stderr), "");
    assert!(text(&out.stdout).contains("1 records"));
    assert!(tables(&text(&out.stdout)).is_empty());
    assert_eq!((count(&f, ""), count(&f, "where id = 3")), (4, 0));
    let out = piped(&f, "put notes {body: \"kept\"}\n.quit\n");
    assert_eq!(text(&out.stderr), "");
    let out = piped(
        &f,
        "put notes {body: \"too\"}\n.quit\nput notes {body: \"past\"}\n",
    );
    assert_eq!(text(&out.stderr), "");
    assert_eq!(count(&f, "where body = \"kept\" or body = \"too\""), 2);
    assert_eq!(count(&f, "where body = \"past\""), 0);
}

/// A `.` command between a write and the line that goes on with it waits
/// behind the write in a script, as it does typed: the `del` deletes one
/// row, and `.tables` answers after it.
#[test]
fn a_dot_command_in_a_script_waits_behind_the_write_it_interrupts() {
    let d = Dir::new("dot");
    let f = d.notes();
    let out = piped(&f, "del notes\n.tables\n  where id = 3\nget notes count\n");
    assert_eq!(text(&out.stderr), "");
    let said = text(&out.stdout);
    let (del, tables_at) = (
        said.find("1 records").unwrap(),
        said.find("notes\n").unwrap(),
    );
    assert!(del < tables_at, "{said}");
    assert_eq!(tables(&said), [["4"]]);
}

/// Scripts generated from statements of every kind, each written over
/// lines cut between its words -- with blank lines, comments holding `;`
/// and quotes, strings over lines holding `;`, `--` and keywords, `.`
/// commands between the lines -- and statements refused for what they
/// read between them: piped, the database ends as `-c` leaves it given the
/// same statements less the refused ones.
#[test]
fn a_script_piped_writes_what_minus_c_writes() {
    let d = Dir::new("fuzz");
    let seed = d.notes();
    let mut x = 0x2545_F491_4F6C_DD1Du64;
    let mut rnd = |n: usize| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        (x % n as u64) as usize
    };
    let bits = [
        "a",
        ";",
        " where id = 3",
        " -- x",
        "'",
        "\n",
        "del notes",
        "#",
        " ",
    ];
    // FENNEC_SHELL_CASES=5000 for a wider look.
    let cases = std::env::var("FENNEC_SHELL_CASES").map_or(200, |n| n.parse().unwrap());
    for case in 0..cases {
        let (mut piped_text, mut whole_text) = (String::new(), String::new());
        for _ in 0..1 + rnd(6) {
            let refused = rnd(5) == 0;
            let words: Vec<String> = match (refused, rnd(5 + usize::from(refused))) {
                (true, 0) => ["get", "notes", "limit", "\"x\""].map(String::from).into(),
                (true, 1) => ["set", "notes", "{topic: 1}", "where", "id", "=", "=", "2"]
                    .map(String::from)
                    .into(),
                // Refused for what the text's end, or the next statement's
                // first word, does not go on with; and by the lexer.
                (true, 2) => ["del", "notes", "where", "id", "=", "1", "or", "'x'"]
                    .map(String::from)
                    .into(),
                (true, 3) => ["insert", "into", "notes"].map(String::from).into(),
                // A definition, whose body's statements are none of the
                // script's: a word misspelt in it, a `;` or its `as` left
                // out, and an `end` that is a `case`'s.
                (true, 4) => {
                    let body = "begin del notes WHER topic = 1; set notes {topic: 7} where true; \
                                del notes where topic = case when true then 7 end; del notes end";
                    let slip = rnd(4);
                    let body = match slip {
                        0 => body.replace("WHER", "wher"),
                        1 => body.replace("WHER", "where").replacen(';', "", 1),
                        2 => body.replace("WHER", "where"),
                        _ => "del notes".into(),
                    };
                    let mut words = vec!["create", "statement", "s()", "public"];
                    words.extend((slip < 2).then_some("as"));
                    words.extend(body.split_whitespace());
                    words.into_iter().map(String::from).collect()
                }
                (true, _) => ["put", "notes", "{body: \"n\", posted: 2026-01-01}"]
                    .map(String::from)
                    .into(),
                (false, 0) => {
                    let s: String = (0..rnd(6)).map(|_| bits[rnd(bits.len())]).collect();
                    let doc = format!("{{body: \"{s}\", topic: {}}}", rnd(5));
                    vec!["put".into(), "notes".into(), doc]
                }
                (false, 1) => ["set", "notes", &format!("{{topic: {}}}", rnd(5))]
                    .into_iter()
                    .map(String::from)
                    .chain(["where", "id", "=", &rnd(9).to_string()].map(String::from))
                    .collect(),
                (false, 2) => ["del", "notes", "where", "id", "=", &rnd(9).to_string()]
                    .map(String::from)
                    .into(),
                (false, 3) => [
                    "del",
                    "notes",
                    "where",
                    "topic",
                    "=",
                    &rnd(5).to_string(),
                    "order",
                    "posted",
                    "limit",
                    "1",
                ]
                .map(String::from)
                .into(),
                (false, _) => ["get", "notes", "select", "body", "where", "topic", "="]
                    .into_iter()
                    .map(String::from)
                    .chain([rnd(5).to_string()])
                    .collect(),
            };
            // The statement over lines, with what goes between them.
            let mut unit = String::new();
            for (i, w) in words.iter().enumerate() {
                if i > 0 {
                    unit.push_str(match rnd(8) {
                        0 => "\n  ",
                        1 => "\n\n  ",
                        2 => " -- it's; del notes\n  ",
                        3 => "\n.tables\n  ",
                        _ => " ",
                    });
                }
                unit.push_str(w);
            }
            piped_text.push_str(&unit);
            piped_text.push('\n');
            if !refused {
                let kept: Vec<&str> = unit.lines().filter(|l| *l != ".tables").collect();
                whole_text.push_str(&kept.join("\n"));
                whole_text.push_str(["\n", ";\n", " "][rnd(3)]);
            }
        }
        let (a, b) = (d.0.join("a.fennec"), d.0.join("b.fennec"));
        std::fs::copy(&seed, &a).unwrap();
        std::fs::copy(&seed, &b).unwrap();
        piped(&a, &piped_text);
        if !whole_text.trim().is_empty() {
            let out = c(&b, &whole_text);
            assert!(out.status.success(), "{whole_text}\n{}", text(&out.stderr));
        }
        let rows = |f: &Path| text(&c(f, "get notes select id, body, topic order id").stdout);
        assert_eq!(
            tables(&rows(&a)),
            tables(&rows(&b)),
            "case {case}, piped:\n{piped_text}\n-c:\n{whole_text}"
        );
    }
}

/// A script runs to its end past what of it fails -- a statement refused or
/// failing, a word that begins none, a `.` command not known, given no path
/// or whose work fails -- and exits 1 for it, wherever in it that was: 0
/// told cron that a seed whose `put` was refused had seeded. One that failed
/// nowhere exits 0. Typed, a session exits 0 whatever was refused, as the
/// tests of `pty::Shell` end theirs.
#[test]
fn a_script_that_failed_anywhere_exits_1_at_its_end() {
    let d = Dir::new("failed");
    let put = "put notes {body: \"z\", topic: 9}";
    for (fails, says) in [
        ("put nosuch {a: 1}", "error: not found"),
        ("put nosuch {a: 1};", "error: not found"),
        ("get notes require 9", "error: unmet"),
        ("get notes whre id = 1", "error: "),
        (".nosuch", "unknown command `.nosuch`"),
        (".save", "usage: .save <path>"),
        (".save no/such/dir/x.fennec", "could not write it"),
    ] {
        for script in [
            format!("{fails}\n{put}\n"),
            format!("{put}\n{fails}\n"),
            format!("{put}\n{fails}\n.quit\ndel notes\n"),
        ] {
            let f = d.notes();
            let out = piped(&f, &script);
            let err = text(&out.stderr);
            assert_eq!(out.status.code(), Some(1), "{script}{err}");
            assert!(err.contains(says), "{script}{err}");
            assert_eq!(count(&f, "where topic = 9"), 1, "{script}{err}");
            std::fs::remove_file(&f).unwrap();
        }
    }
    // Words that begin no statement hold back the one before them, which
    // they may go on with.
    let f = d.notes();
    let out = piped(&f, format!("{put}\nnonsense, this\n{put}\n"));
    let err = text(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{err}");
    assert!(err.contains("not run either, since `nonsense,`"), "{err}");
    assert_eq!(count(&f, "where topic = 9"), 1, "{err}");
    for script in ["", ".tables\n", ".quit\n", &format!("{put}\nget notes\n")] {
        let out = piped(&f, script);
        assert_eq!(out.status.code(), Some(0), "{script}{}", text(&out.stderr));
    }
}

/// A script that stops being text -- a byte that is no UTF-8 -- says so,
/// exits 1 and runs none of the statement that waits, which the line may
/// have gone on with: taken for the script's end, the `where` under `del
/// notes` left out, every row was deleted.
#[test]
fn a_script_that_does_not_read_runs_nothing_that_waits() {
    let d = Dir::new("unread");
    let f = d.notes();
    let out = piped(
        &f,
        b"put notes {topic: 9}\ndel notes\n  where body = \"\xff\"\nput notes {topic: 8}\n",
    );
    let err = text(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{err}");
    assert!(
        err.contains("error: the script could not be read") && err.contains("not run: del notes"),
        "{err}"
    );
    assert_eq!((count(&f, ""), count(&f, "where topic = 9")), (6, 1));
}

/// `-c` reads its text whole, as `POST /query` does -- a statement over
/// lines is one -- and a `;` ends a statement there too: no clause goes on
/// past it, so a `del notes;` with a `where` after it is refused rather
/// than read as one.
#[test]
fn minus_c_reads_its_text_whole() {
    let d = Dir::new("c");
    let f = d.notes();
    let out = c(
        &f,
        "get notes select body\n  where topic = 4\n  order posted desc",
    );
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(tables(&text(&out.stdout)), [["e", "c", "a"]]);
    let out = c(&f, "del notes\n  where id = 3");
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert_eq!(count(&f, ""), 4);
    let out = c(&f, "del notes; where id = 2");
    assert!(!out.status.success());
    assert!(text(&out.stderr).contains("unknown command `where`"));
    assert_eq!(count(&f, ""), 4);
}

/// A statement given bare after the file, as `sqlite3 app.db 'select ...'`
/// takes one, is refused and shown its place: the last word was the file, so
/// `fennec app.fennec 'get notes'` made an empty file named `get notes`,
/// answered nothing and exited 0. So is a second `-c`, whose first text ran
/// nowhere, and a second file of `fennec types`, which typed the last alone.
#[test]
fn a_word_past_the_file_is_refused_and_makes_no_file() {
    let d = Dir::new("words");
    let f = d.notes();
    let before = std::fs::read(&f).unwrap();
    let ran = |args: &[&str]| {
        let out = Command::new(BIN)
            .current_dir(&d.0)
            .args(args)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(2),
            "{args:?}: {}",
            text(&out.stderr)
        );
        assert_eq!(text(&out.stdout), "", "{args:?}");
        text(&out.stderr)
    };
    let file = "notes.fennec";
    for args in [
        &[file, "get notes"][..],
        &[file, "get notes", "-c", "del notes"],
        &["-c", "del notes", file, "get notes"],
        &["--read-only", file, "get notes"],
    ] {
        let said = ran(args);
        assert!(
            said.contains("extra argument: get notes") && said.contains("-c"),
            "{args:?}: {said}"
        );
    }
    let said = ran(&[file, "-c", "del notes", "--command", "get notes"]);
    assert!(said.contains("--command a second time"), "{said}");
    let said = ran(&["types", file, "other.fennec"]);
    assert!(said.contains("extra argument: other.fennec"), "{said}");
    // Nothing ran, and nothing was made beside the file.
    assert_eq!(std::fs::read(&f).unwrap(), before);
    let mut names: Vec<String> = std::fs::read_dir(&d.0)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.retain(|n| n != "notes.fennec.lock");
    assert_eq!(names, [file]);
}

/// The shell leaves no sync log beside a file it wrote (Linux and Android,
/// `fennec-core`'s `synclog.rs`): `-c` ends in `process::exit`, which drops
/// nothing, and the database's drop is what removes the log its sync began
/// -- every `-c` that wrote left 260 KB beside the file. A script piped to
/// its end returns from `main`, its database dropped.
#[test]
fn the_shell_leaves_no_sync_log() {
    let d = Dir::new("synclog");
    let f = d.notes();
    let log = PathBuf::from(format!("{}.sync", f.display()));
    assert!(!log.exists(), "`-c` left {}", log.display());
    let out = piped(&f, "put notes {body: \"f\", topic: 1, posted: 6}\n");
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(!log.exists(), "a script left {}", log.display());
    assert_eq!(count(&f, ""), 6);
}

/// Typed at a terminal: a read on one line answers at Enter; a write waits
/// for the next line, which goes on with it -- a `.` command between them
/// leaves it waiting -- and an empty line runs it; a line that begins no
/// statement after a read that ran says why; `.quit` leaves a write that
/// waits unrun.
#[cfg(unix)]
#[test]
fn typed_a_read_answers_at_enter_and_a_write_waits_for_its_next_line() {
    let d = Dir::new("typed");
    let f = d.notes();
    let mut t = pty::Shell::start(&f);
    t.typed("get notes count\n");
    t.wait_for("(1 rows", 1);
    t.typed("del notes\n");
    t.typed(".tables\n");
    t.typed("  where id = 3\n");
    t.typed("\n");
    t.typed("get notes count\n");
    t.wait_for("(1 rows", 2);
    t.typed("get notes select body\n");
    t.typed("  where topic = 4\n");
    t.typed("put notes {body: \"z\"}\n");
    t.typed(".quit\n");
    let out = t.end();
    assert!(out.contains("1 records"), "{out}");
    assert!(out.contains("not run: put notes {body: \"z\"}"), "{out}");
    let counts: Vec<Vec<String>> = tables(&out)
        .into_iter()
        .filter(|t| t.len() == 1 && t[0].parse::<i64>().is_ok())
        .collect();
    assert_eq!(counts, [["5"], ["4"]], "{out}");
    assert!(
        out.contains("`where` begins no statement: the one before it ran as its line ended"),
        "{out}"
    );
    assert_eq!(count(&f, ""), 4);
}

/// Typed, a value alone at a line's end waits for the next line, whose
/// comparison makes a test of it; and a line the lexer refuses runs the
/// write that waited before it, or says that it was not run.
#[cfg(unix)]
#[test]
fn typed_a_value_waits_for_its_comparison_and_a_refused_line_for_none() {
    let d = Dir::new("typed-value");
    let f = d.notes();
    let mut t = pty::Shell::start(&f);
    t.typed("get notes where 3\n");
    t.typed("  = id count\n");
    t.typed("\n");
    t.wait_for("(1 rows", 1);
    t.typed("put notes {body: \"z\"}\n");
    t.typed("put notes {posted: 2026-01-01}\n");
    t.wait_for("is a subtraction here", 1);
    t.typed("get notes count\n");
    t.wait_for("(1 rows", 2);
    t.typed("del notes\n");
    t.typed("  where posted < 2026-01-01\n");
    t.wait_for("is a subtraction here", 2);
    t.typed("get notes count\n");
    t.wait_for("(1 rows", 3);
    t.typed(".quit\n");
    let out = t.end();
    let counts: Vec<Vec<String>> = tables(&out)
        .into_iter()
        .filter(|t| t.len() == 1 && t[0].parse::<i64>().is_ok())
        .collect();
    assert_eq!(counts, [["1"], ["6"], ["6"]], "{out}");
    assert_eq!(count(&f, "where body = \"z\""), 1);
}

/// Typed, a definition refused waits for its body's end as a piped one does,
/// and none of it runs: a paste a terminal delivers slowly is read as typed.
#[cfg(unix)]
#[test]
fn typed_a_refused_definition_takes_its_body_along() {
    let d = Dir::new("typed-body");
    let f = d.notes();
    let mut t = pty::Shell::start(&f);
    t.typed("create statement tidy() as begin del notes wher topic = 1;\n");
    t.typed("  del notes where true;\n");
    t.typed("  del notes where true;\n");
    t.typed("end;\n");
    t.wait_for("found `wher`", 1);
    t.typed("get notes count\n");
    t.wait_for("(1 rows", 1);
    t.typed(".quit\n");
    let out = t.end();
    assert_eq!(out.matches("error: query error").count(), 1, "{out}");
    assert_eq!(count(&f, ""), 5);
}

/// Pasted, the lines come at once: a statement over several lines is read
/// whole as a pipe's is, and the paste's last statement runs at the empty
/// line after it.
#[cfg(unix)]
#[test]
fn pasted_statements_over_lines_run_as_written() {
    let d = Dir::new("pasted");
    let f = d.notes();
    let mut t = pty::Shell::start(&f);
    t.pasted("get notes select body\n  where topic = 4\n  order posted desc\ndel notes\n  where id = 2\n");
    t.typed("\n");
    t.typed("get notes count\n");
    t.wait_for("(1 rows", 1);
    t.typed(".quit\n");
    let out = t.end();
    assert!(!out.contains("error"), "{out}");
    assert_eq!(tables(&out)[0], ["e", "c", "a"], "{out}");
    assert_eq!(count(&f, ""), 4);
    assert_eq!(count(&f, "where id = 2"), 0);
}

/// `del notes; where id = 3` typed or pasted on one line deletes nothing,
/// as piped; and a paste's `.` command between a write and the line that
/// goes on with it waits behind the write.
#[cfg(unix)]
#[test]
fn pasted_or_typed_a_clause_past_a_semicolon_and_a_dot_command_hold() {
    let d = Dir::new("pasted-holds");
    let f = d.notes();
    let mut t = pty::Shell::start(&f);
    t.typed("del notes; where id = 3\n");
    t.pasted("del notes; where id = 3\nget notes count\n");
    t.pasted("del notes;\nwhere id = 2\n");
    t.pasted("del notes\n.tables\n  where id = 4\n");
    t.typed("\n");
    t.typed("get notes count\n");
    t.wait_for("(1 rows", 2);
    t.typed(".quit\n");
    let out = t.end();
    assert_eq!(out.matches("not run either").count(), 3, "{out}");
    let counts: Vec<Vec<String>> = tables(&out)
        .into_iter()
        .filter(|t| t.len() == 1 && t[0].parse::<i64>().is_ok())
        .collect();
    assert_eq!(counts, [["5"], ["4"]], "{out}");
    let (del, listed) = (
        out.find("1 records").unwrap(),
        out.rfind("\nnotes\n").unwrap(),
    );
    assert!(del < listed, "{out}");
    assert_eq!(count(&f, "where id = 4"), 0);
    assert_eq!(count(&f, "where id = 2"), 1);
}

/// Typed, a definition's `begin` reads on, line by line, to the `end`
/// that closes it, which runs at its Enter; a body of one statement may go
/// on with the next line, as a write may, and waits for an empty one.
#[cfg(unix)]
#[test]
fn typed_a_definition_reads_on_to_its_end() {
    let d = Dir::new("typed-definition");
    let f = d.notes();
    let mut t = pty::Shell::start(&f);
    t.typed("create statement mine($t int) claims (sub text) as begin\n");
    t.typed("  get notes select body where topic = $t;\n");
    t.typed("  del notes where id = 1 and body = $jwt.sub\n");
    t.typed("end\n");
    t.wait_for("statement `mine` defined", 1);
    t.typed("create statement purge() public as del notes\n");
    t.typed("  where id = 1\n");
    t.typed("\n");
    t.wait_for("statement `purge` defined", 1);
    t.typed("get notes count\n");
    t.wait_for("(1 rows", 1);
    // `describe statement` at its line's end waits for the name, which
    // makes it a named statement's description, rather than describe the
    // collection `statement` at Enter.
    t.typed("describe statement\n");
    t.typed("transfer\n");
    t.typed("\n");
    t.wait_for("statement `transfer`", 1);
    t.typed(".quit\n");
    let out = t.end();
    assert!(!out.contains("collection `statement`"), "{out}");
    assert_eq!(out.matches("` defined").count(), 2, "{out}");
    assert!(!out.contains("begins no statement"), "{out}");
    assert_eq!(count(&f, ""), 5);
}

/// A pasted `.quit` between a write and its `where` waits behind the
/// write, which the empty line typed after the paste runs, and then quits.
#[cfg(unix)]
#[test]
fn a_pasted_quit_waits_behind_the_write_it_interrupts() {
    let d = Dir::new("pasted-quit");
    let f = d.notes();
    let mut t = pty::Shell::start(&f);
    t.pasted("del notes\n.quit\n  where id = 3\n");
    t.typed_last("\n");
    let out = t.end();
    assert!(out.contains("1 records"), "{out}");
    assert_eq!((count(&f, ""), count(&f, "where id = 3")), (4, 0));
}

/// A paste that comes in pieces: the blank line that came with `del
/// notes` is white space, though the piece holding its `where` comes only
/// once the shell has read the blank line and found nothing after it --
/// iTerm2 paces a paste so. Asked of the blank line alone, it was Enter
/// typed, and every row was deleted. And after a refused statement, a
/// pasted string over lines is read whole.
#[cfg(unix)]
#[test]
fn a_paste_in_pieces_keeps_its_blank_line_white_space() {
    let d = Dir::new("pieces");
    let f = d.notes();
    let mut t = pty::Shell::start(&f);
    t.pasted("del notes\n\n");
    t.pasted("  where id = 3\n");
    t.typed("\n");
    t.pasted(
        "get notes limit \"x\"\nput notes {body: \"a note of two lines:\ndel notes -- the end\"}\n",
    );
    t.typed("\n");
    t.typed(".quit\n");
    let out = t.end();
    assert!(out.contains("1 records"), "{out}");
    assert_eq!(count(&f, ""), 5);
    assert_eq!(count(&f, "where id = 3"), 0);
    assert_eq!(count(&f, "where body ~ \"the end\""), 1);
}

/// A pseudo-terminal the shell is started on, as a user's terminal: lines
/// typed one after another, each once the shell has asked for it, or
/// pasted in one write.
#[cfg(unix)]
mod pty {
    use std::fs::File;
    use std::io::{Read, Write};
    use std::os::fd::FromRawFd;
    use std::path::Path;
    use std::process::{Child, Command, Stdio};
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::{Duration, Instant};

    extern "C" {
        fn posix_openpt(flags: i32) -> i32;
        fn grantpt(fd: i32) -> i32;
        fn unlockpt(fd: i32) -> i32;
        fn ptsname(fd: i32) -> *const std::ffi::c_char;
    }
    const O_RDWR: i32 = 2;
    #[cfg(target_vendor = "apple")]
    const O_NOCTTY: i32 = 0x20000;
    #[cfg(not(target_vendor = "apple"))]
    const O_NOCTTY: i32 = 0o400;
    /// `ptsname` answers in a buffer of its own: one test at a time.
    static OPENING: Mutex<()> = Mutex::new(());
    /// How long anything that must happen may take: a bound, never a pace.
    const WITHIN: Duration = Duration::from_secs(60);

    pub struct Shell {
        master: File,
        child: Child,
        out: Arc<(Mutex<String>, Condvar)>,
        reader: std::thread::JoinHandle<()>,
        prompts: usize,
    }

    impl Shell {
        pub fn start(file: &Path) -> Shell {
            let (master, slave) = {
                let _one = OPENING.lock().unwrap();
                // SAFETY: plain calls on a descriptor this function owns.
                let m = unsafe { posix_openpt(O_RDWR | O_NOCTTY) };
                assert!(m >= 0, "{}", std::io::Error::last_os_error());
                // SAFETY: as above, a call on `m` alone.
                assert_eq!(unsafe { grantpt(m) }, 0);
                // SAFETY: as above, a call on `m` alone.
                assert_eq!(unsafe { unlockpt(m) }, 0);
                // SAFETY: `ptsname` answers a C string, read before the
                // next call under the lock.
                let name = unsafe { std::ffi::CStr::from_ptr(ptsname(m)) }
                    .to_str()
                    .unwrap()
                    .to_owned();
                // SAFETY: `m` is open and owned by nothing else.
                let master = unsafe { File::from_raw_fd(m) };
                use std::os::unix::fs::OpenOptionsExt;
                let slave = std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .custom_flags(O_NOCTTY)
                    .open(name)
                    .unwrap();
                (master, slave)
            };
            let child = Command::new(super::BIN)
                .arg(file)
                .stdin(Stdio::from(slave.try_clone().unwrap()))
                .stdout(Stdio::from(slave.try_clone().unwrap()))
                .stderr(Stdio::from(slave))
                .spawn()
                .unwrap();
            let out = Arc::new((Mutex::new(String::new()), Condvar::new()));
            let (sink, mut from) = (out.clone(), master.try_clone().unwrap());
            let reader = std::thread::spawn(move || {
                let mut buf = [0u8; 4096];
                // The end of the shell's output reads as an error on Linux
                // (EIO) and as an end on macOS.
                while let Ok(n @ 1..) = from.read(&mut buf) {
                    let (text, said) = &*sink;
                    text.lock()
                        .unwrap()
                        .push_str(&String::from_utf8_lossy(&buf[..n]));
                    said.notify_all();
                }
            });
            let mut shell = Shell {
                master,
                child,
                out,
                reader,
                prompts: 0,
            };
            shell.prompt();
            shell
        }

        /// Waits until `needle` has been written `times` times.
        pub fn wait_for(&self, needle: &str, times: usize) {
            self.until(|out| out.matches(needle).count() >= times);
        }

        fn until(&self, done: impl Fn(&str) -> bool) {
            let deadline = Instant::now() + super::pty::WITHIN;
            let (text, said) = &*self.out;
            let mut out = text.lock().unwrap();
            while !done(&out) {
                let left = deadline.saturating_duration_since(Instant::now());
                assert!(!left.is_zero(), "waited in vain; the shell wrote:\n{out}");
                out = said.wait_timeout(out, left).unwrap().0;
            }
        }

        /// Waits for the shell to ask for its next line.
        fn prompt(&mut self) {
            self.prompts += 1;
            let n = self.prompts;
            self.until(|out| out.matches("fennec> ").count() + out.matches("  ... ").count() >= n);
        }

        /// A line typed once the shell asks for it.
        pub fn typed(&mut self, line: &str) {
            self.master.write_all(line.as_bytes()).unwrap();
            if !line.starts_with(".quit") {
                self.prompt();
            }
        }

        /// A line typed after which the shell quits, asking for no other.
        pub fn typed_last(&mut self, line: &str) {
            self.master.write_all(line.as_bytes()).unwrap();
        }

        /// Lines pasted, in one write.
        pub fn pasted(&mut self, lines: &str) {
            self.master.write_all(lines.as_bytes()).unwrap();
            for _ in 0..lines.matches('\n').count() {
                self.prompt();
            }
        }

        /// What the shell wrote, once it has quit and its terminal has
        /// handed over the last of it.
        pub fn end(mut self) -> String {
            let status = self.child.wait().unwrap();
            assert!(status.success(), "{status}");
            self.reader.join().unwrap();
            let (text, _) = &*self.out;
            let out = text.lock().unwrap().replace('\r', "");
            out
        }
    }
}

/// `.help` gives the scheduled form beside the called and the bound ones,
/// and where it is defined: a server's clock runs it, never the shell.
#[test]
fn the_help_gives_the_scheduled_form() {
    let d = Dir::new("help");
    let out = piped(&d.0.join("help.fennec"), ".help\n");
    let help = text(&out.stdout);
    assert!(
        help.contains("statement <name> every 1h | at '0 3 * * *' [in 'Europe/Berlin']"),
        "{help}"
    );
    assert!(help.contains("defined on a server, never here"), "{help}");
}

/// `.help` gives a webhook consumer's form beside them, what its parameters
/// read and where its events come: a server takes them, never the shell,
/// which refuses the definition.
#[test]
fn the_help_gives_the_webhook_consumer_s_form() {
    let d = Dir::new("help-hook");
    let out = piped(&d.0.join("help.fennec"), ".help\n");
    let help = text(&out.stdout);
    assert!(
        help.contains("statement <name>($id text from event.data.object.id, ...)"),
        "{help}"
    );
    assert!(
        help.contains("on hook <hook> [where event.type = '...']"),
        "{help}"
    );
    assert!(
        help.contains("/_hooks/<hook> once; defined on a server"),
        "{help}"
    );
}

/// The shell holds a file for a session and runs no schedule: a file
/// whose slot is due -- `tick`, every hour, defined a day ago -- takes the
/// shell's reads and writes and keeps its slot due, unmarked, for the
/// server that next writes it.
#[test]
fn the_shell_runs_no_schedule() {
    let d = Dir::new("scheduled");
    let f = d.0.join("ticks.fennec");
    {
        fennec_ql::install();
        let mut db = fennec_core::fs::open(&f).unwrap();
        db.allow_schedules();
        let now = fennec_core::time::now_ms().unwrap();
        db.set_clock(Some(now - 25 * 3_600_000));
        for q in [
            "create collection ticks (slot timestamp, n int)",
            "create statement tick every 1h as insert ticks {slot: slot(), n: 1}",
        ] {
            db.execute(&fennec_ql::parse_one(q).unwrap()).unwrap();
        }
        if let Some(sync) = db.flush().unwrap() {
            sync().unwrap();
        }
    }
    let out = c(&f, "put ticks {n: 2}");
    assert!(out.status.success(), "{}", text(&out.stderr));
    let out = c(&f, "get ticks count");
    assert_eq!(tables(&text(&out.stdout)), [["1"]]);
    let db = fennec_core::fs::open(&f).unwrap();
    assert!(db.last_mark("tick").is_none() && db.pending().is_empty());
    let due = db.due(fennec_core::time::now_ms().unwrap());
    assert!(due[0].run.is_some(), "still due");
}
