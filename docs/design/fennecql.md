# FennecQL and schemas

The long form of the invariants [crates/fennec-ql/CLAUDE.md](../../crates/fennec-ql/CLAUDE.md) lists under *FennecQL and schemas*: SQL's spellings, parameters for counts, inner `get`s, `alter`, json paths, the shell's reading, declared schemas and the corpus that holds every text to the reading it had. Each section below is a paragraph moved word for word from CLAUDE.md, which keeps its rule in a few sentences and links here; "above" and "below" in them refer to the order the invariants had there, which [README.md](README.md#the-original-order) lists.

## SQL spellings

**SQL's spellings are FennecQL, read by the one parser into the same
statements** (`fennec-ql`'s `values`, `on_conflict`, `assignments`,
`worded`, `in_list`; `query::sql_like`; `site/content/docs/sql.html`).
The pg wire, its SQL subset and its `pg_catalog` went on 2026-10-01 and
stay gone; what came back is spelling, with no mode and no second front
end, so HTTP, MCP, the shell, the browser module and the native library
read it alike. `INSERT INTO t (a, b) VALUES (..), (..)` is `insert t
[{a: .., b: ..}]`, `UPDATE t SET a = e` `set t {a: e}`, `x IN (1, 2)` `x
in [1, 2]` (a `(` after `in` took a `get` alone, so no text that parsed
reads otherwise), `x [NOT] BETWEEN a AND b` `[not] (x >= a and x <= b)` --
its `and` read by `worded` before `and_expr` sees one, and its operand a
field or a parameter, copied as one: any expression's copy was `Expr`'s
whole clone, 2 KB of the browser module -- `NOT IN`, `NOT LIKE` `not`
over the test, `IS [NOT] DISTINCT FROM` `!=` and `=`, `IS [NOT] TRUE`
`[not] (x = true)`, `count(x)` the rows where `x` is not null
(`Fold::add` skips a null for `Count` too, `count(*)` being handed `true`),
`'it''s'` a quote (`Tok::Single`), `x = ANY($1)` `x in $1` and `x <>
ALL($1)` `not (x in $1)` (grammar epoch 2, [below](#list-parameters)),
`||` the `+` it lexes to, `NULLS
FIRST`/`LAST` where it says what the order does, `values {..}, {..}` and
`put t {..}, {..}` a list without its brackets, `ON CONFLICT DO NOTHING`
`if absent` and `DO UPDATE SET` `if absent else set`, `excluded.f` made
`new.f` and `<collection>.f` `f`. A conflict target, `ON CONFLICT
(email)`, rides in `Pick::conflict` and the engine takes it only where it
names the one unique key the collection's rows are found by
(`Schema::arbiter`): `if absent` is held by every unique key, so with a
second, or an `id` named beside it, the two would part. The fields of an
insert are named (the parser reads no schema, `id` is no field, an alter
adds last); a row of another arity, `INSERT … SELECT` and `DO UPDATE …
WHERE` are refused naming the FennecQL to write, as are `CREATE TABLE`,
`CREATE INDEX` (a name, no kind), `ALTER`/`DROP TABLE`, `TRUNCATE`,
`BEGIN`/`COMMIT`, `JOIN` and a comma between collections (both ways a
`lookup` runs, its `where` before it), an alias, `SELECT DISTINCT` (outside
`in (select distinct …)`, where it is passed over but beside [a
page](#read-as-it-says)), `EXISTS`, a scalar
subquery, `MATCH(…)`, `@@` and `->>` -- refused without consuming the word
they start at, which the shell's statement cutting reads. A `get` whose
clauses stop at a join or an alias says so before its `check`, whose
refusal of a grouping over the join's columns came first and hid the
hint. An agent eval (row 40) found agents recovered whenever an error named
the FennecQL form and never from ``unknown command `x` ``; on this branch
SQL's first tries went 30–35% -> 61–71%. Past the parser: `rowid` and
`_id` are told `id` (`schema::no_field`), a field a `lookup` level lacks
that the clauses after `lookup` are its collection's, `users.email` that a
field is named bare (`path_of`), `json_extract()` a path,
`contains()`/`starts_with()`/`ends_with()` `like`, and `/_schema?as=fennecql`
and the MCP `schema` tool name the `id` in a comment (`with_id_note`), which
`/_schema/plan` reads past. `like`/`ilike` are calls, as `case` is, so no
walk over an expression grew a variant: `eval` special-cases them
(`sql_like`: a `nocase` field by its fold, as its `=`; `ilike` by
Unicode's full fold, refused without `nocase`; no escape unless named; a
pattern ending in its escape refused whatever the text), and
`Filter::bind` binds one over a text field to `Test::Pattern` through the
out-of-line `apart` arm, so `test` gained no arm. Through `eval` a scan of
100 000 rows by `%99 of%` took 42.8 ms against `~`'s 8.3; bound, 29.0;
with a literal after a `%` found by a byte scan, 10.4. **Two traps
refused.** SQL's `"name"` is a column, FennecQL's text: `where "name" =
'a'` answered every row or none. A double-quoted word is a name where only
a name stands (`ident`, `path`) and text where a value does, and is
refused (`Parser::quoted`) where SQL reads a column and text makes the
answer the same in every row -- never `$1 = "admin"` (a policy's claim)
nor `name = "x"` -- and in SQL's order [wherever a column was
meant](#sqls-other-readings). PostgreSQL's `~` is a regular
expression: a `~` literal anchored (`^a`, `a$`) or holding `.*`/`.+` is
refused pointing at `like` (`regex_like`; 85 `~` literals in the
repository, none refused). `<>` stays `!=`, null and all: it was read so
before any other SQL, and SQL's unknown runs through every `not` above it,
which no rewrite of one comparison carries. The corpus of every FennecQL
text the repository holds -- the docs' blocks, both golden files, the
Rust crates' literals, the web tests' -- parsed on main and on the branch,
4 085 texts: none parsed to another statement, the trap's own tests aside.
`cmp_expr` keeps its frame: the worded tests are out of line (`worded`),
or the depth test's 512 levels outgrew 8 MiB in a debug build; out of
line, 511 parentheses parse in 1 091 KiB of stack in release against
main's 1 187. The browser module grew 20.2 KB, 7.9 KB gzip, 6.7 KB brotli
(733.7, 301.4, 250.5), the one with no feature 19.9 and 6.5: the parser's
SQL forms and their refusals 9.9 KB raw, `like` 2.6 (`sql_like` 1.0,
`like_pattern` 0.8, `bind_pattern` 0.8), the conflict target's check and
the hints past the parser 2.0 (`Schema::arbiter` and `no_field` 1.3, the
engine's calls of them 0.7). The trap's error first found by
`str::contains` brought the standard library's two-way searcher and a
slice's panic, 4.1 KB, where `ends_with` brings none. Part 2 below.

## Written once

**A clause, an option, a field's word, an index's parameter and a field of
a document are each written once.** Until 1.0's candidates a second took the
first's place without a word: every clause loop was `if self.eat_kw("where")
{ filter = Some(self.expr()?) }`, so `del docs where owner = $1 where id =
$2` -- a filter appended to a text that already had one -- deleted any
owner's row, `limit 5 limit 100` gave 100, `@hnsw(cosine, l2)` measured by
`l2`, `set c {w: w + 1, w: w + 5}` was one increment of two, and `order a
order b` alone added up. Named statements' own clauses refused it already
(`` `public` is written once ``), and a last look at what 1.0 would freeze
found the statements' did not: after 1.0 no text a 1.x read can be refused,
so it was then or never.

The clauses are one table, `CLAUSES`, a word and its bit; `Parser::clause`
reads the next one of those the loop takes (`GETS`, `LOOKUPS`, `WRITES`,
`PUTS`, a near's, a match's and a fuse's options, a field's words), holds it
to not being among those seen, and answers it for the loop's `match`. A
clause the language gains is a `Clause`, its word and a place in each mask
that takes it, and cannot be read twice by forgetting to ask. The word is
found by a key of its length and first two letters, compared whole only
where the key matches: compared with each word in turn it cost `ql-parse`
1.6% of its instructions, with the key 0.9%. The refusal stands at the
second word and names the form holding both where there is one: a `where`'s
and a `having`'s conditions go together with `and`, a list's names with a
`,`.

A document's fields are held to it by `Parser::field_once` as each is read:
no field of its name before it, nor a path into it, `{j.k: 1, j: {..}}`
having lost the path. A path after its field writes into what the field was
given and stays, `{j: {}, j.at: now()}` being the one way a key of a new
object takes an expression: an object in a text holds constants alone. The
first 16 are compared one by one, and past those a set is asked for all
(`fields_once`), as a text of 100 000 fields would compare 5 000 million
pairs; the page's module compares them however many they are, 10 000 in a
third of a second, the set being 4.1 KB of it, 1.4 KB by brotli, and a
[Durable Object's](js-client.md#an-objects-own-module) asks the set, any
caller's text being read before it is judged. A path is in the set by each
field it leads into, hashed from its start, the first 64: a path of more keys
(`MAX_PATH_KEYS`) is refused wherever it is written, and one of 50 000 beside
twenty fields, 100 KB, took 5 s. A call's arguments, `call f {a: 1}` or
`CALL f(a => 1)`, are looked for among those before them, past 32 by their
hashes (`maps::Places`): compared each with every other, 130 982 of them, a
megabyte, took a server 61 s before the call was judged. An object's
members are left to `Value::object`, which refused a key
given twice from the start: a `.` in a member's name is no path. Its two
other writers are an insert's columns, `insert into t (a, a)`, and SQL's
`update t set a = 1, a = 2`. A JSON body's fields, which the server read each
beside every other -- 47 s of a thread for the 100 000 keys of 1 MB -- are
looked up past 32 of them too, 0.1 s (`query::Met`). A document's key is moved out of its
token now where it was copied, which paid for most of it: `ql-parse` counts
0.2% more instructions than before the change (149 490 455 to 149 788 033
for 200 rounds of its texts, callgrind, aarch64 musl), a `put` of 1 to 16
fields 4 to 9% fewer, one of 17 to 100 5 to 13% more, and the module is 3.4 KB more, 1.5
KB of it by brotli.

`create table` reads SQL's column words as they come, and refuses what
PostgreSQL does: a second `collate`, but `nocase`, which is no order and
stands beside one, and `null` beside `not null`; and a second column `id`,
which stood for the first. `not null not null` is the same said twice, and
stays.

`sum(a, b) filter (where ..)` folded `b` and passed `a` over, where `sum(a,
b)` is refused: both values stay in the call now, for the check that refuses
it (`query::grouped`).

A stored definition's text reads as it did when it was defined, the last
standing (`crate::stored`, the flag a number past a float's range is read
under too): its record holds the digest of that tree, and an open that read
another, or none, would mark the statement broken. Defining such a text
again is refused, and so is a description listing it (`/_schema/plan` of a
server's own `GET /_schema`), which names the statement. The corpus's entries for these texts are the test's own
(`tests/once.rs`); no text of the docs, the SDKs, the examples or v0.2.0's
frozen corpus writes anything twice.

*Rejected.* Joining two `where`s with `and`: right for a filter appended to
another, wrong for one meant to replace it, and nothing in the text says
which; as a refusal it can still be given that meaning in a 1.x. A warning
beside the answer: no client reads one.

## Read as it says

**A text is read as what it says, or refused saying what to write: never as
the nearest thing it holds.** The last look before 1.0 froze the language
ran every spelling a hand, a template or another database's habit writes, and
found some taken without a word as something else. A refusal can be lifted
in any 1.x, and a text a 1.x read cannot be refused by the next, so each was
refused then or never; three had a right reading at hand and took it. Each
refusal is a query error at its place, made before a statement of the text
runs, and `tests/meant.rs` holds each beside the nearest text that stays.

**A condition is a test** (`Parser::condition`, `tested`). `truthy` holds for
every value but `false`, `null`, 0 and what is empty, so where a test stands
a value held for every row: `del t where b = 'y' or 'z'` deleted them all,
`check $role = 'admin' or 'editor'` let a guest past, and a policy's `owner =
$jwt.sub or $jwt.admin` showed every row to a token whose `admin` was the
text `false`, as some identity providers write a truth. A literal, arithmetic
and a parameter are refused alone at each side of an `and` and an `or`, under
a `not`, and wherever a condition stands: a `where`, a `having`, a `when`, a
`filter (where ..)`, an `exists`, a definition's `check`, a binding's and a
hook's `where`, and with them a policy's rule, a REST `where=`, a
subscription's and an importer's `--where`, which are read by the same parser
(a JOIN's `on` refused them already). `true`, `false` and `null` say what they
are and stay; so do a call and a field alone, `where paid`, whose type the
parser, reading no schema, does not know, and [the page](../../site/content/docs/fennecql-reading.html)
says when one holds. A `$n` alone could have been judged as it runs, by what
it is handed; refused as it is read, a 1.x may still give it that. In a
definition a parameter or a claim says its type, and one declared `bool` is a
test (`Names::tests`), as a bound body's `new.f` is, the row's field. The
walk asks one question of a node just read, whose answer is almost always
that it is no literal, and the refusal is out of line.

**A key reads the row** (`Parser::keyed`): `order by $1` handed `price desc`
answered a page that looked sorted, and `del docs order 'a' desc limit 1`
deleted the first row by its `id`. SQL's quoted column in double quotes was
refused already (`quoted`), and keeps its words. What is refused is what is
one answer over every row (`Expr::same_every_row`): a value alone, a whole
number with no `by`, as FennecQL's `order 1` was a key before SQL's `order by
1` was read, and an expression that names no field, `1 + 1`, `lower('a')`,
`now()`. Taken at first, as `order 1` had always been, `del docs order 1 desc
limit 1` deleted the row of the lowest `id` beside an `order by 1 desc` that
was refused. An aggregate answers by its group, and a function the engine
does not know, an embedder's, may differ a row without a field, a random draw
among them: both stay. After `by` a whole number is an item of the list
(`ordinals`), in a `get` as in SQL's order, and the refusal of one without
says so where the list read so far holds it. The number is its item's name,
read on as a name is: one that only renames a field, `select name as who ..
order by 1`, is that field, by its collation, its fold and its index, where
the item's expression was a key of plain text. A write's `order` and a `lookup`
level's have no list, so there a number with `by` is refused too, and a query
string's `group=1`.

**A key the list names is the list's** (`Select::order_by_items`, asked by
the parser once every clause is read, and by REST's query string). `select id,
price * qty as total from lines order by total limit 1` was put in order by the
field `total` where `lines` has one, and was "not found" where it has none:
SQL's key is the column the list names, and so it was here in a JOIN, under
`distinct`, over groups and by its place, `order by 2`. Read as the field it
answered another row with no word, for good from 1.0.0 on. Now the key is the
item: its expression, or its field where the list only renames one, so an index
walks it as it would the item written out (`order by d` of a `distance(loc, $1)
as d` the point index). A name inside an expression stays a field's (`order
by total + 1`), as in PostgreSQL, and so does one its table qualifies (`from
lines l order by l.total`), a write's and a `lookup` level's. Weighed: refusing
the one name that is both, which no parser can, reading no schema, and which
would have left SQL's commonest report a 404. Over groups a key is the item it
names, and else the item it is (`join::by_item`): `order by count(*)` was
looked for by its label, `count`, so `select s, sum(n) as count .. order by
count(*) desc` came in the order of the sum, and `order by city` beside `city
as town` was no column of the list. It is the item that counts, whatever it is
called, and refused where none does; a `lookup` level's order over its groups
and REST's `order=count(*)` are asked so too.

**SQL pages the row an aggregate answers**, and FennecQL's clauses pick the
rows it folds, so `select count(*) from docs limit 1`, which hands and
generators write by habit, was 1. Refused in SQL's order alone, where no
`order` says which rows are meant: `get docs select avg(km) order at desc
limit 50` is the reading the clauses are for, and answering SQL's as SQL does
would have made one tree mean two things. A plain item beside the aggregate is
told first, in the words it is refused with where there is no `limit`. A query
string says neither order, so `?select=count(*)&limit=1` is refused there too,
as `?count` beside one was, and taken with an `order` (`api::one_row_unpaged`,
of a `lookup` level's list too). `in (select distinct a ..)` passes the word
over, which changes nothing until a `limit` counts the rows it would have made
one: beside a `limit` or an `offset` it is the group it is outside a subquery.
A key its list does not name orders nothing then, the rows made one each
holding no other, and is refused as it is read, as SQL refuses it: the
engine's refusal of it came at the run, naming no `distinct`. Where a ranking
orders the rows the word is passed over still (`join::ranked`): `in (select
distinct doc from chunks match body $1 limit 20)` is the documents of the
twenty best chunks, and as a group, which comes in its keys' order, was the
twenty least of every document that matched, a `near`'s refused for an
aggregate nobody wrote.

**What the lexer takes.** `#` begins a comment, and so began PostgreSQL's `#>`
and `#>>`: `del docs where j #>> '{k}' = 'x'` was `del docs where j`. So did
`#-`, which takes a member out: `update t set j = j #- '{k}' where id = 1`
wrote every row. They are refused in `->>`'s words (`lexer::json_operator`),
`#-` where a quote, a `$` or an `array[` follows it on its line, a path, so
that `#-----` and `#- a note` stay the comments they look like. So is its XOR,
`flags # 4` ([below](#sqls-other-readings)). The two other
readers of a `#` leave them to the lexer: the shell's `Unclosed`, neither
making a comment of it, nor pgvector's `<#>`, and a `--policy` file's
(`access::uncommented`), where `notes read where meta #>> '{owner}' =
$jwt.sub` granted every row with a `meta`. `2026-01-01` with no quotes was
2024, two seconds into 1970; the shape alone is refused, where a number ends
at a `-`, and `2026 - 1 - 1` is the subtraction it says. A letter after a `\`
was the letter, so `C:\Users` lost its `\` and what `json.dumps` wrote for `é`
was stored as `u00e9`: JSON's escapes are read as the JSON reader reads them,
a `\u` by its own code (`json::unicode_escape`), and any other letter or digit
is refused. In single quotes, which nothing that writes JSON puts a text in,
and a path or a pattern stands in, [none is read but
`\\`](#sqls-other-readings): while `\b` and `\f` were JSON's in both,
`'C:\backup\files'`, `C:backupfiles` in v0.2.0, held a backspace and a form
feed in silence, where `'C:\Users'` was refused. In double quotes a mark after
one stays the mark, `\/`, but for `\%` and `\_`,
PostgreSQL's in a pattern: a pattern here has no escape but the one it names,
so `like '50\%'` was `like '50%'` and took `500 euros`. Refused wherever a
text stands, since a text says nothing of what reads it, in words that name
`escape` and `~`.

**What `create table` takes.** SQLite reads a column's type out of any words,
looking for `INT`, `CHAR` or `TEXT` anywhere in them, and so did `create
table`: `email text uniqe` was a text, `a int nto null` an int, and the rule
was lost for good while the answer said the table was made. One word is read
so still, as a SQLite file's column of it imports; several are read where each
is one of SQL's, SQLite's or MySQL's (`sqltypes::declared`, `WORDS`) or the
whole is PostgreSQL's name. A type's parentheses hold numbers, and SQL
Server's and Oracle's word of a length, `nvarchar(max)`, `varchar2(80 byte)`;
a vector's its dimension alone -- `vector(3, f16)` was 32-bit floats -- and a
column's `as (..)` is the computed value `generated always as (..)` was
refused as. SQL Server's `identity`, with `(1, 1)` or alone, is `serial`'s
sequence, a row's `id`'s; any other count is refused, no row being given it.
`fennec import` keeps reading a file's declarations as SQLite does, whatever
they are.

**Units, numbers and names.** `1M` is a month to whoever writes one and was a
minute, so `@ttl(1M)` deleted a row 43 200 times too soon: the lone capital is
refused wherever a duration is written (`Parser::unit`, and `@ttl`, which
counts no months, in words of its own), and the other units mean one thing in
any case. An `@text`'s `prefix` under its `prefix_min`
indexed nothing while every tool showed it set; `b` past 1 took a short
text's score below 0 and its row out of the answer; and `k1` and `b` are kept
to hundredths, a finer number refused where it was rounded ([a number is read
as written](crates.md#limits)). The parser asks these and `declared::index`
of a schema declared in code, and `Schema::decode` none of them, so a file
holding such an index opens. Its schema holds the settings as they act, `b` 1
and no prefix (`TextIndexSpec::resolved`, as an unset `ef_search` is settled
there), so every listing of it is one a text may write: refused its own
`create collection`, a page's replica of a collection listed `b=4` was never
ready. A replica is upgraded before its primary, whose listing says them yet:
the native core reads it as a stored definition's text is read
(`fennec_ql::parse_listed`), and the page, whose module has no such reading,
writes them as they act (`schemaDDL`); one scenario of
`integrations/sync-scenarios.json` holds both. A collection has a name
(`Schema::new`). A
parameter's default is held to its type as the statement is defined, by the
call's own check (`named::Param::read`): refused at the call that left it out,
it was a schedule's failure weeks later. `j.*`, lexed since SQL's `o.*` was,
was the path of a key `*` wherever a path stands: a column of nulls in a list,
a member of that name in a document. It is a token of its own (`Tok::Every`),
which a list alone takes, for a JOIN to say which table's columns it is. A
query string's names and a body's keys meet no lexer and ask the same
(`fennec_ql::no_column`): `DELETE /docs?meta.*=is.null` deleted every row. A
key in quotes, `put docs {"meta.*": 5}`, and one of a document handed as a
parameter stay the key they say, a member named `*`: no row is lost by one,
and a test of every key of every document a `put $1` makes would be on its hot
path for that alone.

**A row being made has no `id`** (`Parser::unmade`). The values of an
`insert` and a `put` are worked out before their row is written, over no row
(`NoRow`), which refuses every field's name but answered `id` with 0:
`insert into m (id, root) values (54, id)`, MySQL's reading of a root folder,
stored 0, an upsert that offers `root = id` wrote 0 over the row held, and in
a body bound to writes a bare `id`, the `new.id` it forgot, stored 0 for each
row. Refused as it is read, the parser knowing which values are a new row's
(`Around::Unmade`), in words that name what to write there, `new.id` and
`old.id` in a bound body. The engine's row still answers 0: refused there,
a definition stored with one would have begun to refuse the writes it is
bound to. An `else set` and a `do update set` write a row that is there, whose
`id` they read, and no `call`'s argument reads a field at all.

In a bound body every other name there is refused as it is read too, saying
`new.p` or `old.p`: `create statement b after insert t as insert log {w: p}`
was taken, and then every insert into `t` was refused by it, "field `p`
cannot be accessed in this context", before whoever wrote next rather than
whoever forgot the `new.`. An `insert` that stands alone is refused as it
runs, to its writer, and so is one in the body of a called, a scheduled or a
hook's statement, at each run: none of those refuses another's write, and
they stay the engine's to refuse.

A stored definition's text reads as it did when it was defined, refusals and
the five changed readings alike (`crate::stored`): [the section
above](#written-once) says why. One defined since reads as any text does now,
and both are records of epoch 4. The digest a record holds, its tree's as it
was defined, tells them apart: its text is read as a stored one, and where that
is another tree, afresh (`fennec_ql::recorded_definition`). With the first
reading for every record, a definition holding a `\u00e9`, a `get`'s `order by
1`, a key the list names, by its place too, or a page's `distinct` in a
subquery was broken as it was made: the server said `defined`, each call was 409, and a bound one's
collection took no write.
The corpus holds an entry for each text of
the repository's that was read and is refused now: `tests/meant.rs`'s own,
Rust templates such as `get t where {}`, and three tests' that v0.2.0's frozen
one holds, `EVERY 1M`, a default `$n int = 1e300` and a key `order 1 + 1`. Of
the five changed readings it shows one, a key the list names, by the texts
written with the change; none the repository held before says any of them. The
epoch stays 4, since what it guards, a stored statement's reading, does not
move, so against a base before 1.0.0 such a text needs its entry alone
(`needs`), and from 1.0.0 on the epoch: there is no third reading to add.
`tests/meant.rs` holds both readings,
afresh and stored, and fennec-core's
`a_record_is_read_back_by_the_reading_its_digest_is_of` a record of each.

*What it costs.* `ql-parse` counts 0.32% more instructions than before the
change (150 694 198 to 151 169 184 for 200 rounds of its texts, callgrind,
aarch64 musl), the question asked of each condition, each side of an `and` and
each key. A time read from a text takes 53% fewer, 1 532 where it took 3 267:
an offset's digits are read where they stand, where a text was made of them.
The browser module is 7.5 KB more, 3.2 KB of it by brotli -- the parser 4.2
KB, the lexer 1.3, the refusals' words 1.3, a time's reading 0.4 -- of which
JSON's escapes are 0.3. A refusal's own `trim_end_matches` of a text had been
10 KB, its searcher and what panics and prints behind it, and a `char` another
printed 0.3: a refusal borrows what the module holds already.

*Rejected.* Reading `create table t (email text nocase)`'s word as FennecQL
does: `required` and `nocase` in SQL's statement are two spellings of one
rule, which a 1.x may still take. A warning beside the answer: no client
reads one.

## SQL's other readings

**What SQL and FennecQL both take and read apart is answered as SQL answers
it, refused, or told on [the page](../../site/content/docs/sql.html).** Some
700 000 statements were drawn beside PostgreSQL and SQLite before 1.0, and each
difference run again by hand: from 1.0.0 an answer cannot change, and a refusal
can be lifted. Where fennecdb's own rule said what SQL does, the answer was
mended; where SQL means another thing, the text is refused here, naming what to
write; and where fennecdb's reading is its own or one of SQL's -- a coalesce's
value and not its type, a date's milliseconds, `lower`'s Unicode -- the page
says it. `tests/meant.rs` holds each refusal beside the nearest text that
stays, and a stored definition's reading of it.

**A double-quoted word is a column to who writes SQL.** `where "name" = 'a'`
was refused ([above](#sql-spellings)); one step from it was not. `update users
set "fullName" = "firstName" || ' ' || "lastName"` wrote `firstName lastName`
into every row, `set nickname = "firstName"` wrote `firstName`, and `delete
from users where lower("email") <> 'x'` or `where "email" <> lower($1)` took
them all: what an ORM's generator writes, since camel case needs the quotes in
PostgreSQL. Two rules, both of `Parser::side`:

- *In either order*, and so in REST's `where=`, an agent's filter and a policy,
  a test is refused where neither of its sides reads a field and one of them is
  worked out of such a text (`reads`): `lower("email") = $1` and `len($1) >
  len("abc")` are one answer for every row, all of them or none. With a field
  on the other side a worked out text is the text it says, `at >=
  timestamp("2026-01-01")`, `tags has lower("Rust")`, `city = "a" || "b"`: the
  first draft refused those too, in a policy and an agent's filter that said
  what they meant. A text alone, in brackets or none, is judged by what stands
  beside it -- on the left by a right side that is `same_every_row`, on the
  right by a left that reads nothing -- so `title = "Rust"` and a policy's
  `$jwt.role = "admin"` stay, and `("status") <> 'paid'`, `"email" = lower($1)`
  and `"qty" = (select max(qty) ..)` do not. Where nothing stands beside it, an
  item of a list, a key, an aggregate's argument or a call that is a whole
  condition, `coalesce("isActive", false)` (`no_call`), it is refused where it
  reads neither a field nor a parameter; `bucket`'s zone and its width are no
  column to anyone and pass (`argument`).
- *In SQL's order* the text is taken where SQL's own reader could take it for
  one -- on the right of a test of a field, where MySQL's and SQLite's habit
  writes it, a bound statement's `new.status` the field it is, and beside a
  claim, which no one compares with a column (`Parser::given_as`) -- and where
  a column cannot stand: an INSERT's values, a `{..}` document, `highlight`'s
  marks, `bucket`'s zone, a `match`. Everywhere else it is refused whatever
  stands beside it: an operand, a call's argument, a `case`'s value, in
  brackets of its own, beside any other parameter, on the left of a test, and
  what `set` gives a field.

A `select`'s list is read before the `from` that says whose order it is in, so
the second rule notes the text (`Parser::column`, its place), and the note is a
refusal once a query, a write's clauses, an upsert's pairs or an `exists` is
known to be in SQL's order (`columns`); each query has its own, an inner
FennecQL `get` in a SQL statement among them. The first rule's is noted beside
it (`Parser::apart`), and both are said where the statement ends, or before
what else would be said of the text (`settled`): twenty places ask, and a way
out of each was weight in the browser module. What the parser pays is one
place kept, where the last such text ended (`Parser::quote`): an expression
that holds one begins before it, and a text without one asks a comparison of
two numbers where an operand ends. *Rejected*: reading `"name"` as the column in SQL's order, which would
make `title = "Rust"` a comparison of two fields and a 1.x may still take
where it is refused; and refusing `title = "Rust"` too, which the docs of
three SDKs, and every shell session, write.

**Single quotes hold no escape but `\\`** (`lexer::escape`). SQL ends `'\'` at
its second quote. A program that writes values into a statement by SQL's rule,
each `'` doubled, relies on it, and `\'` read as a quote let one ending in a
backslash run on into the next: of 3 000 pairs of values drawn from quotes,
backslashes and comment marks, 60 wrote another row, `update t set name = '\',
note = '#' where id = 2` every one. Every other escape there was a path's or a
pattern's letter, `'C:\new'` and `'C:\temp'` as `'C:\backup'`. `\\` stays one
backslash, two to SQL, since every builder writes a `require`'s reason so and a
refusal of it would leave the character no spelling; so a value holding two
loses one, which the page tells, and none ends where its writer did not end it
(`single_quotes_hold_no_escape_but_a_backslashs`, 20 000 pairs). Words that
name the text in single quotes name a parameter where it holds a line's end or
another control character, which they cannot show. The highlighters, which mark
a text and refuse none, end it where they did; the shell's gate
(`lexer::Unclosed`), which says where a statement ends, reads a `\'` both ways
it is written for: read as an escape, `values ('C:\', 1);` took the lines of a
script after it for its text, up to the next quote, and read as SQL reads it
MySQL's `'it\'s'` did, none of them run and none named. The refused statement
ends where it does in either
(`a_backslash_before_a_quote_takes_no_line_after_it`).

**A `#` an expression goes on after is no comment** (`lexer::xor_operator`). It
is PostgreSQL's XOR, and began one here: `where flags # 4 = 0` was `where
flags`, and `set flags = flags # 4 where id = 1` every row's. An ordinary
comment comes first. Refused wherever an XOR could stand, `status int # 0 =
new, 1 = paid` kept a schema file from opening, and `owner = $jwt.sub #
customers and staff` a server from starting, that had opened and started the
day before. So a comment that begins with a word is one whatever it says,
`flags # mask = 0` of two columns too, which the page tells; and refused is an
operand of numbers and `$n` alone -- with a sign, a `~`, brackets, `<<`, `>>`,
`&` or `|` in it, or in quotes -- between a value on its line and what an
expression or a statement goes on with: a comparison, a `,`, a `)`, `in (`, `is
null`, `between`, `like`, a key's direction or a clause's word, and past `and`
or `or` a comparison further along. What follows a comparison is one operand
and no second word (`# 100 = the minimum`), and an operand with nothing after
it names an issue, `# 1234`.

What stands before it decides too. After a number, a `$n` or a claim, a comment
as often says what that means: `status = 1 # 1 = paid` and `owner = $jwt.sub #
1, 2 and 3`. There a comparison, a `,` and a `)` are the comment's and a word
is not, `set flags = $1 # 4 where id = 1`; after a text, a list, `in (1, 2) # 1
= new, 2 = paid`, and what a `limit` or an `offset` counts by every one is.
None is asked of a `create collection` or `table`, their `alter` or a `create
index`, up to its `;` (`xor::declares`), nor of a policy's line past its `for
<role>`. So an XOR is passed over that reads as much like a comment: of
arithmetic, `# 4 / 2 = 1` as `# 24/7`, of a call, before `as` or `union`, one
whose line ends at its operand. `tests/meant.rs` holds 62 comments, each after
a value, a constant, a list, in a schema and in a policy, beside 56 spellings
of the XOR, and the lexer's drawn texts a second reading of the rule, over a
line's words where this one steps over its bytes.

**A key names an item, or a field, and not both** (`join::misread`). `group by
city` beside `upper(city) as city` is the field to SQL and [the item
here](#read-as-it-says), as FennecQL's `group city` is; after `by` it is
refused, naming `group by 1` and another name, asked before a number after `by`
becomes the very name. So does the engine's refusal of a field that is neither
aggregated nor grouped by, met where the item's own expression is the key,
`group by upper(city)`: told to group by the item's name, a writer was sent to
the text refused here. An item that has another field's name cannot be told, no
schema being read, and the page says it. A name its table qualifies, `z.s`, is
the field: as a key, in `having` or as an order over groups its table was
stripped and it read the list's `s`. It is told from the list as [a join's
names](#sql-joins-subqueries-and-schema) are (`join::over_items`): by the item
that is that field, `z.s as town`, or refused.

**A list says what it answers.** `select distinct *` over one table dropped no
row, each having an `id`, and no more did `distinct e.*, e.city`; over a join,
`distinct o.*` answers each parent once and stays. `select from t` answered
every column; `exists (select from ..)` reads none, PostgreSQL's idiom. A name
with no `as` (`Parser::named_by`) is refused where it begins right where a
number or a parameter ends, `0x1F` a column `x1F` of zeros and `at + 30d`
thirty milliseconds named `d`, found by the character before it in the text,
since the lexer that would have to refuse it reads `bucket(at, 1d)`, and
wherever a refusal stands at such a word its words are the unit's, `where at >
now() - 7d`; `4and`, `1offset` and `2as` read as they were meant. And `a
isnull` is PostgreSQL's and SQLite's test, not a name.

**What each item asks of the text is found in a few steps** (`crate::walked`,
counted by the tests alone). Four of the questions above were answered from the
start by every item that asked: the byte a name begins at (`Parser::byte` walks
on from the last one asked for now), what the left side of an `in` reads (asked
once), the item a key names (looked up past the first 32, as the engine looks
its own up) and the pairs of names beside an `exists` or a join's keys (each
query its own, in order). A text twice as long took four times the
instructions, and one of 512 KB, from whoever may ask a server anything, held a
thread of it for 15 s, a list's left side for 43, where it reads in 50 ms.
`what_a_text_s_items_ask_is_walked_once` holds the steps of sixteen such texts
to twice where the text is twice as long. The same walk finds each definition's
own text in a text of many, which 1.0.0-rc.1 found from the text's start.

A join asked the same of its list, in 1.0.0-rc.1 too, and longer: each of
56 000 fields compared with those before it, 500 KB of text, was 19 s of a
thread, and 30 000 of them each named again in an `order by`, every item's label
written out at each, 200 s on a loaded machine. Both read in 0.1 s (`join::Once`,
`join::Listed`, and `Expr::each_field`, which hands a join its names as they
come where `Expr::referenced_fields` told them apart for it again and again).

## SQL joins, subqueries and schema

**A JOIN on a key is a `lookup` answered flat, or one table's `get` with
the other's rows a filter** (`fennec-ql`'s `join.rs`: `relate`,
`correlate`; `Select::flat`, `ResultSet::answered`). SQL's `from orders o
join customers c on c.id = o.customer_id`, `left [outer] join`, `using
(k)` and a comma whose key is in the `where` are read by `tables_after` into
the tables and their `on`s, the statement's clauses parsed as any `get`'s
with qualified names (`o.total`, a path to the lexer), and `relate` makes
of them the statement they mean. Each `on` pairs a column of the joined
table with one of the table joined just before it -- several by `and` are a
key over several fields -- so the tables are a `lookup` chain, the joined
table read by its column as a child key must be (`id`, `@hash`, the lead of
an index over several, which the engine holds it to); its other terms, and
the `where`'s, go to the level of the one table they read. A name no table
qualifies is the first table's: the parser reads no schema, and SQL would
have refused one two tables hold. Where the answer reads one table's
columns and each of its rows is answered once -- the other table found by
its `id`, or `distinct` -- it is that table's `get`, the other's rows `key
in (get ...)` (`semi`), the first table's key read as the joined table's
where the joined table's rows are answered and the first is found by its
`id` (an inner join's rows hold one value in both); an aggregate or
`distinct` otherwise reads both tables' rows and is refused, since over
pairs a row is counted once a match. Otherwise it is the `lookup`, each
level `required` for an inner join, and the answer is SQL's rows: the
select carries a `Flat` -- each column's level, column and SQL's name, the
page -- which no FennecQL text sets, so no text that parsed answers
otherwise; a column worked out of the first table's row under the name of a
field the list answers beside it, `t.n + 1 as n, t.n as was`, has a name of
its own in that row (`worked_out`), where under the one name both answered the
sum; the engine refuses a name two columns would take (`flat_page`:
`select *`'s every `id`), and every JSON writer and the shell render
`answered()` -- the paths of `ResultSet::flatten`, picked and paged
(`picked`) -- after a token's masks have read the levels, which hold each
level's fields to its own collection's rules as the `lookup`'s are. The
order is the first table's, whose rows the chain hangs off; an order by a
joined table's column would order each row's children, and is refused. The
page is the first table's where every level is found by its `id`, at most
one row a parent; otherwise it is cut from the flat rows, the first table
read as far as the page could need (`limit + offset` of them where both
are numbers written, all where a parameter). A `left join`'s table in the
`where` reads the rows it kept with nulls: `o.id is null` (or its key) is
the rows with none, `not (key in (get ...))`; anything else is refused --
one that drops the rows kept with nulls, a comparison with a value, makes
it an inner join, written so, since telling which conditions do was code
for a spelling SQL's own style guides warn of -- as are `right`, `full`
and `cross` joins, an inner join
after a left one, and a condition over two tables other than the key.
`tests/join.rs` holds 720 generated joins -- inner and left, to one row
and to many, a chain of three, filtered, ordered, paged, `distinct`,
`count(*)` -- to rows worked out by nested loops over each table, each
reading reached over 40 times, and fails with the page rule or the
semi-join's once taken out; and three joins to their `lookup` written by
hand, flattened. **A name is told by its table before it is written bare**
(`join::over_items`). Where the joined table's rows are answered the first
table's key is that table's field, `u.id` its `user_id`, and `o.id` its `id`.
Written bare first, every `id` of the statement was that key, an item's name
too: `select distinct o.id, o.user_id .. order by id` came in the order of
`user_id`, `group by u.id, o.id` made the groups of `u.id` alone, `having o.id
> 2` asked `u.id`, and `delete from users where id in (select u.id .. group by
u.id, o.id having count(*) > 1)` took users PostgreSQL keeps. So a group's key,
a name of `having` and an order's key is looked for as SQL would: with no table
before it a name of the list, with one the field, by the name of the item that
is that field (`order by u.id` beside `u.id as who`), and refused where another
item is called what the field is, the engine knowing one table's fields and the
list's names and no table. A `having` reads its keys first, as over one table,
and a name that is a key of either table and another item's too is refused. A
definition stored before keeps its tree. Found by drawing joins whose columns,
aliases and keys share six names beside PostgreSQL 17, and held by 90 000 of
them, of which 40 000 are answered, each with PostgreSQL's rows;
`tests/having.rs` keeps the ones that were not. **An order's name beside
`o.*`** (`join::starred`), with no table before it, was the first table's, as
every such name is: SQL's is the list's first, so `select o.* from users u join
orders o .. order by id` was in the users' order, and `order by created_at` too
where both tables have one, a page of it other rows, with no word of either.
`id` is the listed table's now, which every table has, and so is a `distinct`'s
key, which SQL holds to the list; any other is refused, no schema being read:
name its table. A key `using` pairs is one value in both, and stands.
**`using` after another join** pairs the column SQL merged of those before
it, the first table's, which a chain hanging each table off the one before it
holds only where every join so far is an inner `using` of that column
(`tables_after`, `merged`): after a left one the table before may hold a null
where the first held the value, `sales left join days using (day) left join
visits using (day)` losing each visit of a day `days` has not, and after a join
on another key SQLite takes the first table's and PostgreSQL refuses. Anywhere
else it is refused, saying that SQL pairs the first table's, which a chain
cannot name, and which `on` it can hold: written so it is the user's own, where
naming the first table's is refused for the chain, `name the tables in the
order their keys lead`. An inner join after a left one is refused before,
whatever it pairs: the `on` those words give it was refused for that. And **a key written `is not distinct from`**
pairs a null with a null, which no `lookup` and no list does: it is the tree of
an `=`, so the parser notes its two fields (`Parser::null_safe`, each query's
own), and `relate` and `correlate` refuse one that comes to be a key. **`exists`** (`Parser::exists`, `correlate`) takes the one
equality between a column of its query's table and one qualified by a
table around it as `around in (get inner select col where <the rest>)`,
`not exists` `not` over it, which keeps a row whose key is null as SQL
does; any other correlation is refused. **`= (select ...)`**
(`Parser::scalar`) is the same list where the query answers one row -- an
aggregate with no group, `limit 1` -- and refused where it may answer
several, which SQL refuses at the second. **`select distinct`** is a group
of the list's items, and a list of keys alone with a `group` -- FennecQL's
`select city group city` and SQL's `group by city` with no aggregate, both
refused before -- is that group (`keys_alone`); `order by 2`/`group by 1`
name the list's items (`ordinals`), in SQL's order at first and then
[wherever `by` is written](#read-as-it-says), where a number was a
key the same in every row. **`create table`** (`create_table`,
`sql_column`) maps each type by `fennec_ql::sqltypes`, PostgreSQL's names
and then SQLite's affinity rules, of [several words only a
type's](#read-as-it-says), the table `fennec import` maps its columns
by (`pg::map_oid` and `sqlite::map_decl` call it; each crate's test holds
`create table`'s reading to the import's type by type). A column `id` of
an integer type that is the primary key is the row's id; a primary key on
other columns is `required` and `@unique`, over several an index over
them; `not null` is `required`, which refuses a `null` now -- it took one,
where `fennec types` and the declared schema's `.notNull()` read it never
null -- `unique` `@unique`; a length is not held, as SQLite holds none;
`default`, `references`, `check`, a computed column, a sequence on another
column and a decimal are refused rather than dropped, which would take
writes SQL refuses. **`create [unique] index [name] on t [using m]
(...)`**: btree `@sorted` or an index over several fields, `@unique`, hash
`@hash`, hnsw `@hnsw` by its operator class (pgvector's default
`vector_l2_ops`) and `with (m, ef_construction)`, gin over
`to_tsvector(...)` `@text`; a partial index and ivfflat, gist or brin are
refused. **pgvector's `order by emb <-> $1 limit k`** -- `<->`, `<=>`,
`<#>`, lexed as `Tok::Distance` (`<#>` was a `<` and a comment; the shell's
`Unclosed` reads it so) -- is `near` with `Near::metric`, which the engine
holds to the index's distance (`metric_held`), refusing another with the
operator to write; `_score` is the L2 distance, 1 minus the cosine
distance, and the inner product. The corpus of every FennecQL text main's
tree holds -- the docs' `fennecql` and `sql` blocks and inline code, both
golden files, the brief, every JS, Python, Go, C#, Swift, Kotlin and Dart
string and the Rust crates' literals that begin a statement, with the
review's own texts: 7 620 texts, 15 240 parses with `parse` and
`parse_exact` -- parsed on main and the branch: of the repository's texts
no tree changed and none broke; 34 parse that were refused, 42 are refused
in other words. **The exception, deliberate:** SQL's `order by <n>` and
`group by <n>` in a `select ... from` -- written with `by`; FennecQL's
`order 1` and `group 1` kept their trees, until each was refused
([above](#read-as-it-says)) -- name the list's items, where
main read the number as a key the same in every row, which ordered nothing
and grouped every row as one: never SQL's meaning, and no text of the
repository's writes it. So `select name from users order by 1`, `select
name, n from t order by 2 desc`, `select a, b from t order by 1, 2`,
`select name, age, age * 2 as twice from users order by 2 desc, 3, 1` and
`select status, count(*) from t group by status, 1` parse to other trees --
`order by (1)` is the ordinal as well, as PostgreSQL reads it, its brackets
no node of their own -- and `select * from t order by 2` (a number over
`*`, whose places a parser reading no schema cannot count), `select
count(*) from t group by 1` (an aggregate as a group's key, which SQL
refuses) and a number that names no item -- `order by 0`, `order by -1`,
`order by 3` over two items, each refused by SQL -- are refused where main
parsed them; `select distinct from t`, refused on main for its
`distinct`, is refused in other words.

**What the eval refused after the first pass.** An item's name without
`as` -- `count(*) c` -- is read where the list goes on or ends at `from`
after it (`item_alias`; at the text's end the next line says which, `cut`),
a word no clause or statement begins with (`TAKEN`, the aliases' list). An
aggregate's `filter (where c)` is what `case` leaves of each row --
`count(*) filter (where c)` is `count(case when c then 1 end)`, `sum(x)
filter (...)` `sum(case when c then x end)`, `count(distinct x)` the case
inside the `distinct` -- since every aggregate passes a null over and
`count(*)` alone counts rows; `c` reads nulls as a `where` does. And SQL's
list refused for its own fault, a `from` ahead outside brackets
(`sees_from`), is refused with its own words: read as FennecQL's `select
<collection>`, an unnamed `sum(case ...)` or `count(*) c` was answered that
FennecQL has no `join`, and `meta->>'source'` in the list "expected a
command". Not taken: `?` placeholders (one run of 160, and of #358's 240),
`= (select ...)` over a query that may answer several rows -- exact only
with a check at run time that it answers one at most, PostgreSQL's "more
than one row returned by a subquery used as an expression", which the
engine has no place for -- and `->>`, whose text is not the json value a
path reads (`'5'` against `5`).

**What the review found.** An ungrouped aggregate over a join counted
each row once a match: `items` takes the list out of the select before
`folds` was asked of it, so `select distinct count(*) from users u join
orders o on o.user_email = u.email` took the semi-join and answered 2
where SQLite answers 4, and `count(*)` or `sum` over pairs was refused
with "unknown function" where FOLDED's words belong; `folds` reads the
items now (`items_fold`). A token's `x.*` beside `s.place as code` told it
a field it may not read was there (`Flat::shown`, access.md). An inner
join found by the joined table's `id` read every one of its ids as the
list of an `in (get ...)`, refused past 100 000. The list stays -- a small
joined table answers through the first table's index, `select u.n from
users u join vip v on v.id = u.n` three values of `vip` through `users.n`'s
`@hash` -- and the parser marks where the same join may be read through
the `lookup`'s probe instead (`Flat::probe`), which the engine makes of
the list's reading where it reads it (`Select::probed`): the list's term
taken out and `lookup <c> on id = key required where <its filter>` hung
off the rows, which answer flat as they stand -- a row's match looked up by
its id, whichever table the statement names first and with the joined
table filtered (a `required` level's filter is exact). Made by the parser
beside the list, the probe took a join's parse 2.25 -> 3.0 us. The engine
reads the probe (`answered_top`) at once where the list asks every id of a
table holding
more rows than the bound, which is past it before a row is read, or an
index names more of its rows than the bound and than the probe would read
(`probe_wins`: the bucket's count and the tables' sizes, exact, as
`required`'s side is chosen by); otherwise it tries the list, its ids
listed to one past the bound at most (`distinct_column`), and reads the
probe once that passes -- where no index names a set, a range of a few
rows would have had the probe read every row of the first table. Read as
the probe alone, as the first round of fixes had it, that join to three
rows looked up each of 100 001 users; and the probe drives the table whose
rows are answered, so `select o.total from users u join orders o on
o.user_id = u.id order by u.id` reads `orders` by `user_id` with `users` a
`required` level found by its id. The probe is offered only over a key
its `lookup` takes beside an `id` -- `id`, or an int, float or timestamp
field (`probe_keyed`): a json, text or bool key keeps the list, which `in`
compares as values, and its refusal past the bound, where the probe was
refused as key types that do not match, naming a `lookup` the statement
never wrote. The list tried first lists its ids to one past the bound and
stops a scan there, but hands an index the bound it would have with none
(`matching_ids_to`'s `want`): handed to `filter_candidates`, it lowered
the ordered and composite indexes' range bound to 6.4 million rows, and a
wide range over a collection past 12.8 million was passed over for the
scan. Over HTTP and pinned, `query_json` writes the probe's rows itself:
declined, as a statement holding a `lookup`, the server had `query` answer
the statement again and walk the list a second time
(`fennec-http/tests/join_lists.rs` counts the lists refused past their
bound, `lists_past_bound`). The names are shared (`Arc`) by the copy every
statement holding an `in (get ...)` is answered in, which would otherwise
copy them. A scoped token's join keeps the list alone (access.md). In turns against main and the branch before these fixes, four
runs a side each begun at a load under 3: the join to three rows of `vip`
1.50 us against main's `in (get ...)` reading at 1.44 (2 322 as the probe
alone); 1 000 orders to 100 010 users 123 us in either order (122 as the
probe alone, which refused the other order; `lookup ... required` 147 on
main); `where u.n != 4`, which no index names, 168 against `lookup ...
required where`'s 189 -- 3 061 while the list was tried first; a join's
parse 2.25-2.29 -> 2.42 us. An aggregate, `distinct`, `exists`
and `left join ... is null` -- no row to look a missing match up by --
over a larger joined table still read the list and are refused past it,
never cut. `exists (... limit 0)` was true, and a `limit` there is held to
a number from 1. `int array` mapped to an `int` (`array` read into the
type's words). `--mcp-max-rows` counted a join's parents: it bounds the
flat rows, its `limit` put on the flat page, and the parents to as many as
that page past its offset could need, one flat row each at least -- the
probe of a `required` level stops at the page where there is no `order`
and no facet (`retain_with_children_to`), as every `lookup ... required
limit n` now does, where an 11-row page probed every parent; a join read
without flat rows is bounded as a `get` is. `-0.0` and `0.0` were two
groups, two distinct values, two facet values and two values of
`approx_count_distinct` (`encode_folded`, the group key, which a sketch
hashes): a sketch `hll_accumulate` stored before, merged with one made
after, may count them as two. Left as main has it: `3` and `3.0` under a
json path are two groups and two values of a facet read by the scan, but
one value of a facet a `@hash` index counts, which files a whole float as
the int it equals (`hash_key`) where `encode_key` keeps the two apart. A
LEFT JOIN's `on` condition on a table before it was told to go in the
`where`, which drops the rows; `hnsw with (m = 1)` was clamped, where
pgvector refuses it; and a name only a joined table has, read as the first
table's, read null in every row or failed at the first, and over no rows
not at all. The engine looks every table of a join up, read or not --
`left join nothere o on o.id = s.order` was answered, as SQL refuses an
unknown table -- and holds every column a join names to its table's
fields (`Flat::names`, `join_names`) and refuses one no table has, as SQL
refuses an unknown column -- a key with no table (`on cu.id = cid`), a
LEFT JOIN's `on` term the reading leaves out (`... and o.nosuch = 'x'`
was answered), an item -- and one with no table that another table has
naming it as the statement does (`` `cu.country` names `c`'s ``).
`tests/join.rs` evaluates each table's conditions through FennecQL, so
`fennec-bench`'s `tests/joins_sqlite.rs` holds 1 248 joins, `exists`, `not
exists`, `left join ... is null`, names with no table and aggregates and
`distinct` over pairs to SQLite's answer over rows with nulls in keys and
conditions: 1 008 answered as SQLite does, 240 refused, and the 240 probes
beside a list, answered at once, to the same rows -- the split pinned, on
CI's clippy job (`cargo test -p fennec-bench --test joins_sqlite`).

**What it costs.** The agent eval (`tools/agent-eval`, condition C, two
runs a task and model, B on main the same day): SQL's first try 60% ->
74-75% for haiku and 75% -> 91-94% for sonnet, within three 98% -> 98-100%
and 100%, refused statements 36 -> 7 over 160 runs. The browser module grew
70.6 KB, 29.2 KB gzip, 22.9 KB brotli (802.6, 329.9, 272.9), the test
builds 24.0 and 24.4 KB brotli -- the reviews' fixes 10.8 KB and 3.5 KB
brotli of it, the second's 6.8 and 2.5 (the probe made of the list and
when to read it 3.2 KB, every name held to its table, `required`'s stop
at the page), the third's 0.5 and nothing brotli: `join.rs` 18.0 KB
(`exists`'s `correlate`
2.5 of it), the parser's readings 24.1 (`create table` and `create index`
with their columns and keys about 11, `exists` 1.3, the select's
`distinct`, ordinals, distance and alias 3.7), `sqltypes` 1.9, the flat
rows and the metric in `query` and the engine 4.8, the refusals' text 6.9,
the standard library's instances 4.9. Slimmed from 79 KB and 25.3 KB
brotli: a copy of `Expr::clone` compiled into fennec-ql (2.2 KB, out of the
core now, `Expr::duplicate`), `str::contains` and `rsplit` in the type map
and the operator class bringing the two-way searcher, a slice's panic and
its `char` formatting (about 5.5 KB), the SQL readings out of line (0.4 KB
brotli), the
refusals' text shortened and their `String`s made `&'static str`.
Natively `fennec-server` grew 113 KB, its code 95.2 (fennec-ql 103.6 ->
179.0 at `opt-level = 3`), `fennec-shard` 97 KB, the shell 113 (97 under
`--profile cli`). The parse, ABBA against main, ns, medians of eight runs
a side each run at a load under 3: a row by id 790.6 -> 830.3 (+5.0%), a
filtered `get` 2 369 -> 2 488 (+5.0%), a `set` 1 179 -> 1 189 (+0.9%), a
128-dim `near` 3 606 -> 3 634 (+0.8%), a `put` of 1 000 128-dim rows 2.528
-> 2.525 ms (-0.2%) -- where the code lands: with every function aligned
to 64 bytes on both sides (`-C llvm-args=-align-all-functions=6`) the same
source measured 795.2 -> 791.9 by id (-0.4%), 2 370 -> 2 349 (-0.9%), 1 173
-> 1 177 (+0.3%), 3 623 -> 3 568 (-1.5%) and 2.526 -> 2.519 ms (-0.3%);
the build before the review's fixes measured +1.2% and +1.0% by id and
filtered in its own layout. A first pass was 8% slower by id: every `get`, `set` and `del`
copied its collection's name into the tables an `exists` reads its row
around in (`Around::At` keeps the token's place now), and `scalar_ahead`,
asked of every comparison, was a call. 511 parentheses parse in 995 KiB
of stack against main's 979 (`or_expr`'s and `and_expr`'s frames 16 bytes
larger each): a `format!` in `cmp_expr`'s refusal of a distance outside
`order by` was 16 KiB more, one text now (`DISTANCE`).

## Count parameters

**`limit`, `offset` and `top` take a parameter, read where the plan reads
them** (`query::Count`). A page's size and place are a request's data:
written into the text, each page of a list was a text of its own, which
`/query`'s parse cache (16 shards of 64, a shard emptied when full) kept
apart and parsed again once it was gone, and every client spliced a number
into its statement -- `/_stats/statements` already counted them as one
shape, a literal being a place there. `limit $n`, `offset $n` and a
facet's `top $n` parse to `Count::Param` wherever a number goes: a `get`, a
`lookup` level, an inner `get`, a `set`'s or a `del`'s pick, and a REST
`facet=` (which has no parameters, and says which one it lacks).
`answered_select` holds each to what the number written is held to
(`Select::check_counts`, the inner `get`s' where each is answered,
`page_of` a pick's): a value `as_count` refuses -- a whole number from 0,
a float with no fraction its number, past `usize` every row, where `as`
wrapped a literal `limit 5000000000` to 705 million in the browser module
-- is refused by `count_refused` in the words the literal is (the parser
reads one as an operand, so `limit -1` and `limit "x"` say what a
parameter of -1 or "x" says), and a `top` outside 1 to 10 000 by
`top_in_range`, `check()`'s for a number written. The plan reads it where
it reads the number (`Count::at`): the `@sorted` walk's page, the scan's
stop, `near`'s and `match`'s 10 000 rows, a lookup's page a parent, a
facet's `top`, `explain`'s steps, `query_json`'s page. Bound into a copy of
the select instead, a read by id took 472 -> 710 ns in process; read in
place, 454-468 ns either way (in turns against main), an ordered page 2.63
-> 2.68 us and a hashed filter's 12.8 -> 13.0 us, where a neutral
`#[inline(never)]` on main moved the page 0.8% and taking the check out
left the gap: the code's layout. What judges a statement by its shape
reads the parameter as there -- `count` and an aggregate refuse `offset $1`
as they refuse `offset 5`, a sync replica refuses a synced `limit $1` --
and the pin reads the number it is handed (`Count::of`). Every builder
sends `limit`, `offset` and `top` as parameters (the golden file's texts
changed with them), so do the stores and the studio's grid, and Grafana's
`limit $__max_data_points` is now a statement the server takes. Over 5 000
rows paged at random in sizes of 10 to 50, 1 050 texts written in, the
parse cache held 84.2-84.7% of them, its phase 1.36-1.88 us a request,
against 100% and 0.73-0.84 us as parameters (`make pages-bench`, a
`--features timing` server); pages a second (105-109k at eight clients on
a quiet machine) and `make wasm-speed` stayed within the runs' noise
either way, a parse being a microsecond of a 33 us round trip. The
browser module grew 2 331 bytes, 947 gzip, 791 brotli: the parser's
`count`, the check and its refusal, `top_in_range`.

## Inner gets

**`in (get ...)` is answered before the query, as the list it is.**
`Expr::InSelect` holds an inner `Select`; `Database::answered` (from
`query`, `query_json` and `execute_inner`, and `explain` inside its
plan) runs each inner `get` once, with the statement's parameters, and puts an
`Expr::In` of its one column's values in its place -- so every place a
filter goes, and the planner's "every element resolves or the list goes
to the scan" rule, take it unchanged, and `eval` never meets one. Only
a statement holding one, reading a collection whose rows expire, or
calling `now()` over a collection with an ordered index (`fold_now`,
above) is cloned: the rest costs a look at its filters. A null is left out of the
list; past `MAX_SUBQUERY_VALUES` (100 000) distinct values it is a query
error: an inner `get` with no `limit`, `group` or ranking lists its
matches' ids, as `count` does, and reads its column, the values told
apart by their encodings only once there are more than the bound
(`distinct_column`) -- cut at that many rows, 125 000 `buy` events of
937 users were refused, and told apart as they came, a bucket of 1 967
went 0.15 -> 0.36 ms; one with them is read one row past the bound; past
`MAX_SUBQUERY_DEPTH` (4) refused in the parser and the engine. The inner
`get` selects one column -- a field or one aggregate -- and no `lookup`,
`count` or `require` (`Select::check_subquery`). A scoped token's `scoped()` holds
each inner `get` to the read rules as any `get` (`Scope::inner`), and a
rule's filter may hold one too, answered before each statement as the
list it is (`Scope::bound`, above). A long `in` list is looked up, not walked (`Test::InSet`,
`IN_SET_AT` = 8, over an int, a text, a timestamp or a boolean typed
field and `id`, the values' encodings in a `HashIndex` made at the first
row tested): 2 000 codes over a scan of 200 000 rows took 2 302 ms
compared a value at a time and take 16. One country's 2 000 customers'
orders by `@hash` take 0.83 ms against 0.72 written out; customers with
a rare order 0.20 against `lookup ... required`'s 0.44 (`make
subquery-bench`). The JS builder's `{ f: { in: query } }` renders one
with the outer query's parameters.

A subscription's `where=` may hold one (`GET
/board/changes?where=msg in (get notes select title)`). Its seed is a
`get`, answered as one; each later look tests the rows written since its
cursor by the filter, and `eval` refuses an `InSelect`: before #504 such
a stream sent its seed and ended in `event: error` at the first write to
`board`, under any token. `sse::Reach` answers the shape's inner `get`s
with `Database::answer_subqueries` -- `answer_subquery`, the path
`answered` takes, so the bound, the depth and `check_subquery` are a
query's -- at the seed, and again at a look where one of the collections
they read (at any depth, a scoped token's rules ANDed into them among
them) was written since the stream's change, where a row of one reached
its `@ttl` since they were answered, or, where an inner `get` reads the
time anywhere it makes its list -- its filter, an `order` key, an item, a
group key, `having`, a ranking's vector or text (`access::reads_time`; the
filter's `now()` alone was asked, and `order now() - at limit 5` moved its
list unseen, and then no ranking's, so a `match` whose text was worked out
from `now()` ranked other rows first as the time passed, unseen) -- a second
after the read answering them ended (`sse::CLOCK_EVERY`). Such lists were
answered at every look as first built, and every write anywhere wakes
every stream: a write to any collection ran them again. The second was
first counted from the lock's time, before the answer, so an inner `get`
taking a second or more was due again as it ended, and an idle stream
answered it back to back, its thread never let go; it is counted from
the read's end, a seed's or a look's -- a kept copy's from its pin's
(`Kept::ended`) -- and the row times from when the lists were answered,
as before (`Reach::reaches`, `Reach::due_at`;
`lists_reading_the_time_are_due_a_second_after_their_answer_ended` times
each answer of a one-row inner `get` taking 1.2 s, the next starting a
second or more after the last ended). The moment the next
row of those collections reaches its time is asked as the lists are
answered (`Database::wakes_at`), and the stream sleeps to it, or to the
second's end, as to a row of its own: a note reaching its time takes its
message's rows out then, where it waited for the stream's next keep-alive
(20 s) or the next write -- and asked there, a `@ttl` given the inner
collection later, a write to it, is followed, where the collections that
expired as the stream opened were all it ever followed.

**A stream woken for the time still writes its keep-alive.** The
keep-alive line (`--http-keepalive`, 20 s) was written only where the
stream's wait ran its whole length, and the second those lists hold
makes every wait shorter: a stream whose inner `get` read the time wrote
none (keep-alive 1.5 s, 5 s idle: a plain inner-`get` stream wrote 3, a
clock stream 0), its proxy cut it, and with its client gone its slot
stayed live (`Server::live_streams`) -- it learned of the client only at
its next real change or its token's `exp`, so dead clients held
`--max-streams` slots. A stream woken by its own collection's `@ttl`
more often than the keep-alive, its shape holding none of those rows, or
by writes to other collections, did the same before #504. The stream
keeps the time of its last write to the client (`sse::Stream`'s
`wrote`, stamped in `Stream::turn` as a round waits, so the clock is read once a
round: the old loop read none for a plain stream, and a round costs one
`Instant::now()` more) and writes the keep-alive, flushed, once
`stream_keepalive` passed since it, whatever woke it; held by
`a_stream_reading_the_time_writes_its_keep_alives` and
`a_stream_woken_by_rows_reaching_their_time_writes_its_keep_alives`,
each hearing two keep-alives and then its slot let go once its client
went, both failing on the code before. Both fixes cost fennec-server 384
bytes of `__text` (4 577 920 -> 4 578 304, release) with `sse::now_ms`
out of line; inlined at each of the stream's dozen reads of the time,
the ones counting a list's second from its answer's end among them, they
cost 1 984.

**Where the lists are answered: where a query's would be.** Under the
seed's lock the rules are bound (a scoped token's lists, held to
`MAX_CLAIM_VALUES`) and the shape pinned with its inner `get`s still in
it, so `pin` judges them as it judges a query's (`pinnable` walks them);
on the pin they are answered (`Pinned::answer_subqueries`) and the seed
read, and a pin that reached for an index reruns under the lock, keeping
the lists the pin answered where they still hold (`sse::Kept`: nothing
they read written since, no row of it past its time since they were
answered -- that time theirs, not the lock's, or a note reaching its time
between stayed with no wake -- and a second not passed since the pin's
read ended where they read the time). A look whose lists are due answers
them first, where a query of them would be (`sse::look`): under the
lock the rules are bound, the ids written since the cursor read
(`Database::written_after`), and what
the inner `get`s read pinned as a query of them alone would be, with
only those rows of the stream's collection beside them
(`Database::pin_lists`, `Store::pinned_rows`), the ring held to that
change till the next look; on the pin the lists are answered and the
written rows judged by them as they stood (`Pinned::changes_held`).
Lists too short to pin are answered under the lock and the rows judged
there. Only where the lists moved does the shape run again: under a lock
where they still hold, pinned where a query of the shape would be; or,
written again meanwhile, the whole shape pinned, lists and all, as the
seed is. Pinned whole with the shape as first built, every due look
copied the id index of the stream's collection under the lock, 12 bytes
a row, whether the lists moved or not: a board of a million rows
following ten notes (`msg in (get notes select title)`), a write to a
note every 2 ms that moved no title, took 0.84-1.16 ms of the process's
CPU a write with one stream and 12.0-13.0 ms with eight, the writes' p99
1.24-1.86 ms with eight; answered first, 0.09-0.11 and 0.37-0.43 ms, the
p99 0.14-0.18 ms, where the same build with no read pinned took 0.10-0.12
and 0.43-0.45, the p99 0.16-0.21, and a write beside no stream 0.06 (in
process, 2 000 writes a run, three runs a side in turns, a load under
6). Beside a list a million notes answer, moving at every look (`n <
10`, a note let in each time), the look took 24 ms and its CPU, the
board's writes 200 us apart and their p99 were the same as before, the
scan on the pin either way. Answered under the lock
before the pin, an inner `get` scanning a million notes held every writer
for its scan at the seed and at every write to `notes`: beside a stream
of `msg in (get notes select title where n < 10)` over a million notes,
and writes to `board` 200 us apart, the longest write took 25.4-28.5 ms
while the seed was read (the seed itself 25-29 ms) and 25.7-29.3 ms
while a look answered the list again after a note moved it, against
0.06-0.77 and 0.14-1.62 ms answered on the pin (25 rounds a side over
five runs, the two builds in turns, a load under 5).

**A look tests its rows through a bound filter.** `changes_since`
evaluates the filter a row at a time, and `eval`'s `in` walks its list:
100 000 titles answered, a look over 1 000 changed rows whose messages
no title names took 3.13-3.16 s, the whole list walked for each, where
the filter as a query takes 18 ms, the planner binding a long list to a
set (`Test::InSet`). A stream whose filter reads another collection and
holds a long list (`Lists::of`, `IN_SET_AT`) reads its changes through
`Database::changes_held`, which binds the filter once a look (`Filter`)
and keeps each long list's set from one look to the next (`Lists`), by
the ordinal of its `in` among the long ones, with the schema they were
bound against, a change of it binding them again: the position of each
value in the filter's own list, open-addressed by the hash of its key --
folded where the field is `nocase` -- a byte of the hash beside each
slot, so a key the list does not hold is told so off those bytes alone,
and a value it holds twice filed once, as a hash index files it -- laid
end to end, the copies of a field few values fill would be a run every
key landing in it walks (`Positions`, `Test::Listed`). A write to `board`
and its look took 3.15
ms at the median a value at a time and 1.29-1.33 us held, a look over 1
000 written rows 0.07-0.09 ms where no title names them and 0.23-0.40
where each is named, and the first look after the list is answered,
which makes the set, 2.7-3.3 ms beside the inner `get`'s 5.5 (in
process, 2 000 writes a run, six runs a side in turns). Kept first as
the values beside a hash index of their keys, a stream held 15.3 MB for
100 000 short titles, the index 11.5 of it, and took 1.29-1.42 us,
0.09-0.12 ms, 0.33-0.41 ms and 11.2-11.8 ms; the positions take 1.3 MB,
the filter's
own list beside them as before. Built first with the hash's top half
beside each position, eight bytes a slot, a look over rows the list did
not hold read the 2 MB table and took 0.11-0.13 ms against the index's
0.10, and with the position alone 0.18 against 0.08, each probe reading
a value (a run or two each, under a load of 6 to 10). What a stream keeps is
bounded as its filter is: a set a long `in`, of 100 000 values at most
(an inner `get`'s bound), a stream a slot of `--max-streams`, counted by
no quota, as its answered filter is not. A stream whose filter reads no
other collection reads through `changes_since` as it did, a long list
written in too: a plain stream `where=k in [1, ..., 20]` would bind its
filter at every look. A list answered again is
compared with the last by its values, sorted where the lengths agree
(`sse::same_answer`): an inner `get` with no `order` answers in the order
it reads, which a row moved or a compact changes, and by position the
shape ran again for a list that had not moved.

A write to the inner collection can move the board's rows with no write
to them: where the list moved, the shape runs again and its rows are
diffed by id against those the stream was sent (`enter_and_leave`, as a
scoped token's rule reading another collection is), a row let in sent
and one shut out a deletion -- so a stream whose shape reads another
collection keeps the ids it sent, unscoped too, and is seeded when it
resumes. A reseed at each such write was the other way, and costs a
client every row of the shape where the diff sends the rows that moved;
both run the shape once. A stream whose filter holds no inner `get` has
no `Reach` and runs nothing more at a look. A poll's `ETag` counts the
inner `get`s' collections among what a read reads
(`access::statement_reads`), so a read holding one, untagged before #504
and run at every round, is tagged and answered 304 until a write to
either. A tag names the images the database adopted too (`"48211.1"`, a
replica's): an image can land on the very change a tag names, where the
ring shows no write, and the poll was answered 304 over rows its copy no
longer held.

Measured against main (#506) in instructions retired in the loop
(`proc_pid_rusage`), eight turns a side alternating which went first,
`MallocNanoZone=0`, each run started under a 1-minute load of 6 and
dropped where it ended over it (three runs of 48): a write by id through
`handle` and a plain subscription's look at it, its change read by a
client before the next write (`GET /t/changes?n=gte.0`, 120 000 a run),
104 558 -> 104 018 instructions at the median (101 145-111 646 against
101 576-112 023; the turns' differences -1 895 to +4 558, +431 at their
median); the same with the stream `where=k in [1, ..., 20]`, a long list
written in, 104 728 -> 104 848 (differences -3 904 to +4 147, +102 at
their median); a scoped REST read by id (`GET /t?id=eq.<k>` under `t
read where owner = $jwt.sub`, 600 000 a run) 32 569 -> 32 460
(differences -373 to +255, -85 at their median). As first built, before
the second review, 98 326 -> 99 298 and 35 669 -> 35 720 against #503.
fennec-server's `__text` grew 25 984 bytes against main (4 551 936 ->
4 577 920, release; its file 33 104): by a build keeping its symbols, as
first built the looks and the seed answering on a pin (`judge`, `Reach`,
`seed`, 7.1 KB), the lists a look keeps (`changes_held`, `changed_rows`,
`Lists`, `Taking`, their drops, 12.6 KB), the lists compared as sets
(`same_answer`, 2.7 KB, sorting byte slices as the binary already did:
`sort_by_cached_key` was 5.4 KB of a sort of its own), the inner `get`s'
reads and wake 1 KB; then 2.6 KB more with the second review's -- a look
answering its lists first and running the shape only where they moved
(`Kept`, `pin_shape`, the look's paths, 2.6 KB), the rows written pinned
alone (`pin_lists`, `pinned_within`, `Collection::pinned_with`,
`Store::pinned_rows`, 1.3 KB), the sets as positions (`Positions`,
`Test::Listed`, 1 KB) -- less the lists' drop glue built again in
fennec-http where a stream dropped them (1.7 KB, `Lists` now dropped in
fennec-core alone) and `same_values`' `collect` into an `Option`, a
`try_process` of its own (0.2 KB). A 100 000-value list's look is 1.3 us
where it was 3.15 ms, a scan the lists answer holds no writer, a look
whose lists did not move copies nothing, and a stream keeps 1.3 MB a
list where it kept 15.3: worth the 0.6%. The browser module is the same
size as main's (838 472 bytes): a query's bind hands down `None` where a
look hands its lists, which it never holds there, and the sets, the
pins and the looks are native alone.

## List parameters

**`in $n` is the list written out with a parameter a value.** A team
building over HTTP named its main friction: `get products where id in $1`
handed `[[1, 2]]` was refused (`[` expected), so a cart's ids, known at
run time, were `in [$1, $2, ...]`, one parameter an element, which every
client generated -- a text of its own for every length, which the parse
cache (`POST /query`, 16 shards of 64) kept one of a length and, past
`PARSED_LONGEST` (1 024 bytes, some 150 ids), parsed again at every
request. `x in $1`, `$1` holding a JSON array, parses to
`Expr::InParam(x, 0)` (`Parser::in_list`, `list_param`), the last of
`Expr`'s variants so none before it was renumbered; `not in $1` is `not`
over it. A definition's `$ids` reads as its place, and the canonical tree
writes it as node 15. SQL's list parameter is PostgreSQL's: `x = ANY($1)`
reads as `x in $1`, `x <> ALL($1)` (and `!=`) as `not (x in $1)`
(`Parser::any_param`, out of line and cold, asked only where a word of
three letters follows `=` or `<>`, and taking only `any`/`all`, `(`, one
parameter and `)`), while `x IN ($1)` stays SQL's list of one value, as
SQL reads it. Any other `any(` or `all(` after a comparison -- a list
written out, an inner `get`, a field, `> any`, `= all` -- is refused
naming the `in` to write (`ANY`), its word not read, the shell told where
the text ended inside the parentheses (`cut`): it was a call of a
function no build has, refused only as it ran. The builders still write `in [$1, $2, ...]`, the golden
file unchanged.

It is planned as the list written out. Every planner that read an
`Expr::In`'s items reads them through `Expr::in_list`, which yields an `in
[$1, $2]`'s literals and parameters or an `in $n`'s list alike
(`InItems`): `conjunct_in_sets` (the id, hash and `@unique` indexes'
buckets, and the pin), `Filter::bind` (`Test::In`, `Test::InSet` past
`IN_SET_AT`, a `nocase` field's fold), the composite index's runs, a bare
`in`'s exactness and `names_first`; `explain` names what they took.
`tests/in_param.rs` holds rows and plans equal for both forms over the id,
a `@unique`, a `@hash`, a `nocase` and an `@sorted(g, n)` field, a list of
1 000, an empty one, one holding a null (kept, as `in [$1]` handed null
keeps it, where an inner `get`'s list leaves nulls out), `not in`, a `set`
and a `del` that pick their rows, a select item and a `group`. Anywhere
else -- a select list's item, an `order` key, a stream's test of a written
row, a held write's look among the rows written -- `eval` reads the list
(`param_list`), comparing as `Expr::In` does (`in_same`, the fold
included).

**Where fields are read into slots, a list's place moves with a value's**
(`aggregate::past_slots`). An aggregate's argument and its `filter`, a select
list, `having`, a key of `order` or `group`, and the lists of a `lookup` level
and of a JOIN are worked out over slots, the row's fields or a group's keys
and aggregates, the statement's parameters after them; so a `$n` in one is
moved past the slots (`Reader::lift`, and `Folding`'s two rewrites, a column
over groups and `having`). All three moved an `Expr::Param` and passed over
an `Expr::InParam`, from the list parameter's first day through 1.0.0-rc.1:
`in $1` took the slot of its number for its list. Where the field in it held
a list the answer was wrong with no word -- `count(*) filter (where status in
$1)` beside `count(*) filter (where tags has 'x')` counted the rows whose
`tags` hold their `status`, and `delete from t where id in (select max(id)
from t group by k having min(case when tags has 'no' then 0 when d in $1 then
1 else 2 end) = 1)` took another row than the list named -- and where it held
none the statement was refused, "`in $1` takes a list, and $1 is of type
text". One function moves both now, and a rewrite that renumbers parameters
calls it. The rest of `Expr`'s walks were read for one kind beside the other:
no other moves a place, and one other passed a list over, `Database::exactly`,
which read of a `lookup` level its `filter` alone (`select_needs`): in its
list a list of ints stayed the vector the quick reader makes and was refused
as one, and `filter (where j = $1)` over a json list counted none. It walks
the level's every expression now. `tests/in_param.rs` holds `in $1`, `=
any($1)` and a named statement's argument to the list written out, of texts
and of ints, over a field alone, beside a list field, a text and an int one,
in 20 places an expression over a row stands, 8 over a group and 5 writes,
with indexes and with none; the list of a row that wakes a body to the same.

**Every `in $n` is held to its list before the plan**
(`Statement::lists_held`, asked in `Database::answered`, which every
statement handed parameters passes -- a `/batch`'s line, a call's body
with its arguments, the module's -- walking its filter, select list,
`order`, `lookup` levels, facets, a picked write's keys and an inner
`get`'s at any depth). Left to the filter's `eval` at the first row it
tested, as what `Filter` cannot bind is, a list of none or past the
bound was answered over an empty collection, under `id = 7 and n in $1`
finding no 7, or by a held `del` finding nothing, and refused once a row
was tested: an answer that hung on the data. A statement handed no
parameters walks nothing; one handed some walks what it evaluates row by
row once, in plain loops over one function (`listed_held`): 1.9 KB of the
browser module, where iterators chained into one walk were 8 KB, each
adapter a type of its own; the parser's refusal of every other `any(...)`
is 0.4 KB more, 2.3 KB raw, 1.1 KB gzip and 0.7 KB brotli in all. A
request with no list pays nothing it shows: `= $1` by id 0.38 us in
process and 16-23 us over HTTP (140-145k requests a second, eight
clients) before and after, a 1 000-id `in $1` 40.5 us and 177-181 us
alike (`make lists-bench`, the two builds in turns, twice). `has_subquery` is the inner `get`'s alone,
so the pin, which asks whether another collection is read, sees an `in
$n` as reading none, as a poll's tag (`etag`) does, counting the
collections a read names (`access::statement_reads`). **Put in its place first, as an
inner `get`'s list is, it cost a copy of the statement:** 10 ids by `id`
took 1 353 ns in process against 1 052 written out, and `query_json`, a
server's plain `get`, 397 against 149 -- the `Select`'s clone alone 157;
read where it stands, 1 045 and 100 against 1 070 and 151 (a load of 3
to 10, the figures indicative, the bench's below). `ExactSizeIterator`
for the items was 1.1 KB of the browser module (its `len`'s `assert_eq!`
brought `Debug` for `usize` and `Option<usize>`). The tree holds the place, never
the values: the parse cache's statement serves every list
(`the_parsed_tree_holds_no_value`).

Its numbers are read as written. `expr_needs` names an `in $n`'s
parameter whatever its left side, a json field's or not (`Exactly`):
read the quick way, `[16777217]` is a vector's `f32`s, 16777216, another
row's id, and `[0.1]` 0.100000001. The server reads the body again as
written (`api::exactly`, `/batch`'s lines and `/_call` alike); the
browser module, handed the array apart as a vector (`vectorsApart`),
answers `exact` and the page sends that parameter as JSON (`#run`'s
second call) -- once a text: the page keeps the places the module named
for each (`#asked`, 256 texts, cleared when full) and sends them as JSON
at once after, looked up only where a list of numbers is among the
parameters, so a run with none pays nothing, and a place it names beside
them is added: 10 ids went 14.1-15.2 us a run -> 10.2-11.0, and `= $1`
read 4.7-5.3 us either way (node, 200 000 runs back to back, in turns).
The server reads the parameters `exactly` names a second time at a text's
first request, the rest of the body stepped over unread
(`json::exact_params`), and as written in its one read from then on: the
text's parse-cache entry keeps their places (its hint,
[vector-search.md](vector-search.md#numbers-in)), looked up as the
parameters are reached, after the text -- the lookup the cache made
anyway. Read whole again, a body of 1 000 ids took 18.0-18.3 us, the
quick reading before it 10.4-10.6 (`make lists-bench`'s readings), of a
request's 177-181 us p50. Reading the parameters after the statement
would have every request's body pay for it, and the quick reader telling
whole numbers apart every vector's; a list of texts is read once. A
`Value::Vector` handed to `Database::query` is refused (`refuse_inexact`,
its words naming `in $n`). A call's argument is named
where its parameter is a list (`$ids [int]`) as where it keeps numbers, and
one handed as a parameter (`call f($1)`) is the parameter's -- `exact_args`
asked only the literals written in before, so `call f($1)` handed a json
field's list read it as `f32`s. A writing body's `in $ids` over `id` or
an indexed field narrows its rows (`narrowed`), as `in [$a, $b]` does:
the holes a body is judged with hand it no list.

The list is held to the inner `get`'s bound: past `MAX_SUBQUERY_VALUES`
(100 000) `param_list` refuses it, never cut, and a parameter holding no
list is refused naming the form (`` `in $1` takes a list, and $1 is of
type int: `= $1` compares one value ``). A rule's `in $jwt.rooms` is still
written `in [$k]` before it is parsed and spread by `bind` (`usable` and
`kind_held` unchanged), and SQL's `= any($jwt.rooms)`, which the parser
reads as `in $k`, is made that same `in [$k]` as the rule is read
(`any_as_in`, `<> all` its `not`): one rule however it is spelled, held
by every check, where the parser's own node had none of them, and
`claims_held` refuses one should it come. A rule writing `$1` is refused
at startup as any is; `bind_held` and `Reach::of` take an `in $n` as the
list it holds, and the held writes' `bind` refuses one holding none
(`holdable`), whose every look's test was an error, a `del` finding
nothing held its whole wait.

**Grammar epoch 2.** `x = any($1)` parsed before, as a call of `any`,
which no build has and every run refused, and a definition could store
one (a body's functions are named as it runs): read as `x in $1` now, its
digest is another, so `GRAMMAR_EPOCH` moved and such a definition is
marked broken, to be defined again; one holding any other `any(...)`
after a comparison, refused as it ran, is refused as it is read now, and
marked broken alike. The corpus (`make fennecql-corpus`),
9 726 texts: none of main's reads otherwise; the six that do are this
change's own `= any`/`<> all` texts, and the `in $n` texts parse where
they were refused (Grafana's tests bind `in $syms` themselves, into `[$1,
$2]`). Rejected: a list parameter spread inside `in [$1]`, as a rule's
claim is -- `tags in [$1]` handed a list compares the list whole, and
would have answered otherwise; and a call standing for the list (`in
[spread($1)]`), which every walk would have special-cased by its name and
the canonical tree written as a call.

The browser module grew 2 634 bytes, 1 255 gzip, 814 brotli (811.4,
333.4, 275.6 KB; the test builds without the indexes and with no feature
2.6 KB each): the parser's 0.9 KB (`any_param` 349, `list_param` 181,
`cmp_expr` inlined into `not_expr` 284), `param_list` and its refusals
281, `eval`'s arm 244, `in_list` and its items' `next` 413, `Filter::bind`
150. Handing the operand into `any_param` and back out was 85 bytes more.
`make lists-bench` (100 000 rows, a load of 1.7 at the start, the two
forms in turns, twice): in process, 10 ids by `id` take 0.92-0.96 us
against 0.96 written out, by a `@hash` field 1.96 against 1.83-1.88; 1 000
ids 40.5 against 46.8 us by `id` and 105.6-105.8 against 112.2-112.5 by
the field, the list no `Param` a value read. Over HTTP, one client's p50
and eight clients' requests a second: 10 ids by `id` 26 us and 129.1-129.5k
against 25 us and 129.3-129.8k, by the field 28 us and 121.6-122.6k
against 27-28 us and 120.7-123.7k -- the body read twice for a list of
numbers (the quick way, then as written: 0.5 us) paid for by the shorter
text; 1 000 ids by `id` 179 us and 22.3-24.2k against 287-289 us and
14.5-15.9k, by the field 262-266 us and 14.6-16.0k against 377-383 us and
10.7-11.7k, the text written out past the parse cache's 1 024 bytes and
parsed at every request. The written-out form itself, base against branch
in process, in turns: 10 ids by `id` 1 167 ns either way, by the field
2 208-2 291 against 2 083-2 167, 1 000 by `id` 59.8-59.9 against
59.1-59.3 us -- its plans now read their items through `in_list`, at no
cost.

## Parameters counted

**A text's list holds a value for each place the text names, and none
besides but an empty list** (`fennec_ql::held`), as PostgreSQL, SQLite's
drivers and the builders' own `raw()` hold it. `db.run('insert docs $1',
docs)`, the list one `[..]` short, wrote the first document and answered 1, and
nothing showed it while the list held one; `del docs where a != '$1'`, its `$1`
a text in quotes, deleted every row. Each place is asked, not the highest
alone: the `$2` of `a != '$1' and b > $2` hid the `$1` that is a text, and the
same rows went, where PostgreSQL says it could not tell the type of `$1`. One missing
was refused at the first row that asked for it and answered over none
(`del docs where a = 9 and b = $2`, no row's `a` 9): a refusal that hung on
the rows, and the same compare asks it before one is read.

The count is the whole text's, asked before any of it runs, where a text is
handed a list of its own: `/query`'s body and what MCP's `query` and `write`
make of theirs (`api::alone`), a Durable Object's request (`Asked::alone`,
fennec-wasm's `object.rs`), a page's and an app's `run` as its text is
read (`fennec_abi::prepare`) -- before the native library runs a lone
`compact` or `create index` beside the database, which was asked nothing --
and MCP's `search` of its filter. A query string's `where` and the shell have
no list, and refuse a `$1` (`fennec_ql::named`). Never a statement at a time
in the engine: a text of several names a part of the list in each, and a
call's body, a block's statement and a token's rewritten `put $1` are handed
another's.

An empty list to spare is taken wherever it stands: it holds no document and no
value to pass over in silence, and every release before took it. An app that
hands `insert tasks $1 if absent; set meta {seen: $3} where id = $2` the tasks
it has to add hands it `[]` where it has none, and a client that leaves out the
`put` of nothing is left with a `set` beside the whole list. Which value is one
too many is asked only where the count is not the text's, by the places it names
(`fennec_ql::to_spare`), so a list that fits pays what it paid.

A batch's lines may share one list by our own recipe
([Transfers](../../site/content/docs/fennecql-writing.html)), each naming a
part of it. So **a value a line's text does not name is one that another line
handed an equal list names, or an empty list; else the batch is refused, 400,
before any of it runs**, the refusal saying the line, the place and what to
write. Not asked, `{"query": "insert docs $1", "params": [{..}, {..}]}`, as
short of its `[ ]` as the `run` above, wrote the first document and said
nothing of the second. A line one value short is refused as it was
(`Params::found`), every line before the first runs, since what a batch holding
a `compact` landed stays.

A batch of lines each with a list of its own pays the compare a text pays, a
line (`Query::counted`), and the others are looked at only where a line holds
a value to spare (`fennec_ql::unnamed`). Which of its first 32 places a text
names is kept with the two counts below, which do not say the one it leaves out
(`Params::places`); past those its tokens are read again (`fennec_ql::places`).
The places are gathered by list, an equal list being one of an equal hash, by a
key made anew each time, so each is read once: held to one another, a batch of
`n` lists alike but for their last value would be read `n` times over. A list
of numbers is a vector's `f32`s in one line and as written in another whose text
was asked it so before (`api::Seen`), so a number is hashed by its value, a
whole one as the int it is, and a line holding numbers its `f32`s round is read
again as written (`query::holds_rounded`), one at a time, into a budget of values
of its own. Hashed by the `f32`s, `[16777216]` was `[16777217]` and `[0.1]`
`[0.10000000000000002]`: a value nothing names went by, where the page, which
compares the JSON it writes, refused it. A transfer's three
`set`s sharing one list take 88 000 instructions in process where they took
82 800 with no list asked, and took 130 600 with each text read again for its
places (callgrind); with a list each, 82 260 and 82 250.

A replica's write is asked for a value missing and no more, at `/query` as at
`/batch`, and is told by the key a replica makes for it, `fennec-` and an id
(`idempotent::a_replicas`), the page's and the native library's alike since
0.2.0. A native replica of 0.2.0 or 1.0.0-rc.1 sends one statement to `/query`
with the list its app made, whatever it held past the text's places: its own
library took it, the app was told the write was made, and refused at the server
it is gone. And one of any release sends a text's `set` and `del` each with the
text's whole list and its `insert` with one made of its documents
(`fennec_abi::sync`): `insert notes {body: $1}; set lists {n: n + 1} where id
= $2` goes as two lines handed `["hi"]` and `["hi", 7]`, and no line of an
equal list names the second's `$1`. Today's sends a patch of a row the server
has not answered a second time too, that row's key past the text's list.
Refused, such a write is put back on the device and lost. What an app hands
the text is counted where it is written, by the library's `run`.

Who runs the batch says what its lines are, a page to its module by
`fennec_block` (`Lines`), never the open block, which a batch holding a
`compact` has none of. A page runs each line as a text of its own, which adds
nothing to it; where the module refuses one for a value to spare, the block is
put back, each text asked the places it names and none of it run, the lists
compared (`Fennec.#shared`, `held`), and the batch run again. The places are
kept by text, so from the second time on such a batch is looked at before it
runs, with no call into the module. A batch whose lines name all they are handed
is looked at no more than a text not met before. The lists are compared as `run`
writes them, not as a request's body is written, which refuses an object of a
class: so written, a batch that had run was refused once a text of it had shared
a list. Beside a `compact` each line is read by the module before the first runs,
since what runs stays.

That begin has a number of its own, 5. 0 opens a block whose lines may be handed
what they do not name, since 0.2.0's `fennec.js` and 1.0.0-rc.1's begin every
batch with it: read as the strict one, it refused the transfer below to a page
that still held the older client. Beside a `compact` those open no block and say
nothing, so a line of theirs is a `run` to the module, and is refused what it
does not name.

In thousands of instructions a batch, a transfer's three statements in Node
(`/usr/bin/time -l`, 8 000 batches past the first 500, an M1), the medians of
five runs: with a list each 415 against 413 before any of this, with one list
for the three 440 against 416, and 877 with the texts asked at every batch.

A native replica's text of two writes goes as a `/batch` though one line is
left of it (`insert tasks $1 if absent; set ...`, its `$1` an empty list), the
list being the text's; 0.2.0's and 1.0.0-rc.1's send that line to `/query`.

The places are the text's tokens' (`fennec_ql::parse_naming`), 0.3 KB of the
browser module where a walk of the statement is 2.6: how many from `$1` on,
none left out, and the highest. A server works them out as it parses a text
and keeps them beside one it keeps (`Said`), so a request pays two compares;
which of the first 32 they are it keeps too, and the module, 0.1 KB smaller
without them, does not.
A definition's are its calls', and none of the text's.

## alter collection

**`alter collection` rewrites no document; positions are not places.** A
document is its values in field order, so a field added goes last and a
document written before it ends before its place -- `skip_field` skips
nothing at the end, and the read is `null` (`Schema::read_doc`,
`Store::read_field`, `read_fields`); a rename is the schema alone; a drop
leaves the place in `Schema::dropped`, written as a nameless field of type
tag 12, skipped on read, written as `null`, refused by name, its index
taken off (`Collection::take_indexes`), for the collection's life: a
`compact` makes the value there a `null` and keeps the place
(`schema::reclaim`), since a copy applying its primary's writes reads them
by the places it holds and no record tells it of a compact
([storage.md](storage.md#dropped-places)); until 0.2.0 it took the places
out, and the copies misread every write after it. A
field's position -- what `field_pos` gives and every reader passes -- is
its index in `fields`; its place in a payload is past the dropped ones
before it (`Schema::place`). The store keeps the dropped places
(`Store::set_dropped`, set wherever the schema changes) and works a
place out per read for `read_field`; `read_fields` takes places, worked
out once a query by its callers (`Filter::new`, the aggregate, the
rebuild): worked out a row, the compare took a million-row scan 21.2 ->
21.8 ms. Natively the end is told inside the skip's own tag lookup
(`skip::<true>`); asked in the loop, a scan reading two fields three apart
took 39.1 -> 40.4 ms; the browser module asks the compare, a second copy of
the skip being 1.1 KB of it. After both, five scans of a million rows went
from 1.7% slower to 1.7% faster (21.2 -> 21.6 ms, 36.8 -> 36.2, 39.1 ->
39.3), as the same build with `read_fields` written as before did (+1.3%
to +3.1%) -- where the code lands, not what it does -- and the browser's
1.70 -> 1.71 ms. An alter is record kind 12 -- `[change][field]
[new name][schema]` (`FieldChange`) -- not a kind-5 record with a change
byte, which a binary from before would read as an index added; it counts
one write, rides in a block, and is undone as an index built is
(`Undo::Altered`: the schema before, a dropped field's indexes to put
back). The load keeps a graph restored before it under its field's new
name; a replica applies it through `Collection::alter_fields`, as the
write path does, checking nothing; `changes_in` reads the documents after
it by the schema it made. A field added under a dropped one's name is a new
field: the old values stay in the dropped place. A type change is refused:
it would rewrite every document under the write lock. A compact over a
collection holding a dropped place runs beside the database as any other,
the documents holding a value there written again on the way. A
collection holds `MAX_PLACES` (4 096) places over its life, its dropped
fields' among them: an `add` past them is refused, saying to make the
collection again. An add, a rename and a drop take 0.025,
0.021 and 0.004 ms over a million rows; the browser module grew 12.2 KB,
4.0 KB brotli -- the reading side, which a file from a server needs, and
the writing side, which a page's own database does.

## json fields and paths

**A `json` field holds any value, and a path is a name.**
`DataType::Json` (type tag 14) holds an object (`Value::Object`, value tag
13 -- 11 and 12 being a collation's and a dropped place's, in a number space
the two share), a list or a scalar; a typed field still refuses an object.
An object's members are sorted and unique (`Value::object`: a key twice is
refused, never one of them kept), so a member is found by binary search, two
equal objects encode alike and a hash index files them as one. A field's
name holds no dot (`Schema::new`), so a path -- `meta.source.rank` -- is an
`Expr::Field` whose name `Schema::path_of` splits, and every place a name
went takes it unchanged: `select`'s columns, `order`'s keys, `Fields`, the
planner's equalities and ranges; an `Expr::Path` would have been a variant
for every match over an expression in six crates. A path that leads nowhere
is `null`. `Filter` binds one as a field (`Slot::Path`) and reads it off the
row's bytes (`Store::read_paths`, `codec::decode_path_into`: the members
before the key passed over undecoded, a text into the text its slot held);
the reading is out of line and `matches` inlined natively, since left to the
compiler a scan by a text field went 3.05 -> 3.17 ms with no path in the
filter at all. A path's index is a field of its own beside the fields
(`Schema::paths`), written inside its json field's schema entry, and kept up
from `Document::at`; `Collection::fit_paths` makes the structures match the
schema after an alter or an undo, unbuilt, rather than move them by name.
`@hash` files a whole float as the int it is (`hash_key`), up to 2^63 either
side, and a lookup over json takes only what a bucket answers exactly
(`lookup_key`: not a timestamp, not a list or an object; a `NaN`, which no
json value holds, its own key and found in none);
`@sorted` keys numbers as `f64`s and text by its bytes, numbers first, and
holds apart what it cannot order -- a boolean, a list, an object, an int no
`f64` holds exactly (2^53 + 1) -- answering nothing while it holds one
(`SortedIndex::answers`); `tests/json.rs` holds both to a twin collection
row for row. Nesting is 64 levels and a path 64 keys, refused past either
(`MAX_JSON_DEPTH`, `MAX_PATH_KEYS`), the JSON reader's recursion bounded
with them. A json field keeps a number as written, and a list of numbers
alone is read the quick way, into a vector's `f32`s, by every reader that
has no schema -- the lexer (`Tok::Vector`), a query's parameters, the
browser module's vectors handed apart -- so a vector given to one, or
compared with a path into one, is refused (`json_value`,
`Database::refuse_inexact`) and the caller reads that part again as
written: `Database::exactly` names it (the text, or parameters by place),
walking every place a statement holds a value, each collection by its
own schema (`statement_needs`, `Known`) -- an inner `get` at any depth, a
`lookup` level, a disjunctive facet's filter, `having`, `group`, each
item of the list, an `order` key, a `set`'s values, a comparison under
any call, `case`'s among them. It walked the statement's own filter, list
and `lookup` levels alone, so a point in an inner `get` stayed `f32`s
that `distance` refused as no point (the dispatch example's claim of the
nearest); `exactly_for`, which knows one collection, reads another's
lists as written, slower for a vector and never wrong. Then
`fennec_ql::parse_for` / `parse_exact`, `json::parse_params_exact`,
`/query`, `/batch`, a REST `where=`, and the module, which answers
`"exact": [places]` for `run` to send those as JSON. A statement with no
list of numbers costs the walk of its literals, one into a collection with
no json field a look at its fields: 0.03 us for a `put` of 1 000 128-dim
rows, 14 us with a json field beside the vector, against its 9.0 ms, which
parsed and ran as before natively and in the browser module (`make
wasm-speed`'s `put`). A typed array handed to the module goes as the
numbers it holds, each an `f32` exactly. An object, an HTTP body
(`parse_documents_json`) and an imported `jsonb` cell (`json::parse_json`)
are read exact from the start. Over 100 000 documents a path
filter scans in 5.7 ms against a text field's 4.2, 0.025 ms through `@hash`;
a scan with no json field moved by noise alone. The browser module grew
29.8 KB, 9.6 KB brotli -- 3.7 KB of it reading a list as written, a second
lexer 2.9 KB of that until it took its flag at run time there
(`lex_with`); the standard library's sort for the members (4.1 KB) and a
walk generic over its callback (3.8 KB) were taken out on the way.

## The shell

**The shell runs a statement once nothing after it can go on with it**
(`fennec_ql::reading`, fennec-cli's `Reader`). A statement has no end of its
own -- `del notes` is whole, and so is it with `where id = 3` on the line
under it -- and the shell ran every line whose brackets closed, so that
`del` deleted every row before the `where` was refused. `reading` gives
the statements a `;` or the next statement ended (`whole`) and what is
left: a statement whole so far (`Rest::Last`), or one refused so far
(`Refusal`), at the text's end (`end`) or at what begins no statement
(`begins`: an unknown command, `wher`, a clause past a `;`), which refuses
the statement before it too, `;` or no `;`, since it may have meant to go
on with it -- `del notes; where id = 3` deletes nothing, as `-c` refuses
it. Piped, the next line says whether a refusal stands
(`Refusal::stands`: the same words, not at the end, and where the earlier
one was not at the end, the same `place` -- which a reader that lets go
of the text before shifts, where the words' `position` it cannot), so a
script reads as `-c` and `POST /query` read it. Words that end with what
was found there, `; found end of input`, name the next line's first word
once it is read, and are the same refusal where the parser stood at that
token, or a token past it (`Refusal::read`): held to be another, a value alone
at a line's end never stood refused, and the statement on the next line was
taken into it and dropped with no word said. What is left is a line that ends
where any word may follow, `del notes order by` above an `insert`, whose first
word it takes. A definition refused goes on to the end of its body
(`Refusal::body`, `body_of`), its one statement or its `begin`'s `end`. Read
as statements, the lines under a misspelt `where` ran on the rows, `del notes
where true` among them, and each text 1.0 refuses would have brought that to a
definition v0.2.0 took. The words outside strings, brackets and comments say
where the body ends, with no token made, since the lexer may be what refused
it; an `end` in doubt, a `case`'s or a field's of that name, is none: at worst
the lines to the input's end go with it, and the shell says so. Inside a
`begin` only a line with an `end` is read again (`Refusal::goes_on`): at each
line, the 4 000 after a definition with no `end` took a debug build 178 s of
its processor, and take 0.2 now. A head refused
before its `as`, with a statement on the next line, has no body, and the
statement runs. SQL's functions, procedures, triggers and events are read so
too, each refused at its name, where a pasted one deleted what its body does.
PostgreSQL's `$$` is no quote to the gate, so the statements of a `do $$`
block still run. A text the lexer refuses is read up to that
token (`unlexed`): what stands whole before it is run, and the statement the
token is in, or may go on with, is refused with it, where one date with no
quotes took the statement waiting before it along. The text refused ends
where it did (`Held::Refused`'s length: from the latest line instead, the
lines read inside a string were dropped and the last run alone).
`a_script_piped_writes_what_minus_c_writes` holds that over generated
scripts (`FENNEC_SHELL_CASES` for more). Typed, a read or a schema change
on one line runs at Enter, and a write or a read over lines waits for the
next line: an empty one runs it, a `.` command leaves it waiting, as
`psql`'s meta-commands leave its buffer, and `.quit` or Ctrl-D leaves it
unrun; with no next line to ask, a refusal stands where `limit 1` after
it leaves it standing (`stands_alone`), a definition's once its body has
ended. A paste is read as a pipe, its
next line waiting already (`pending`, a `poll` of 40 ms: iTerm2 paces a
paste about 15 ms apart), an empty line waiting as the line before was
judged is white space (`waiting`), and in a script or a paste a `.`
command -- `.quit` too -- waits behind the statement before it
(`deferred`), as does a statement a `;` ends at a line's end (`take`'s
`hold`): run there, `del notes;` then `where id = 3` deleted every row,
and a `.quit` between `del notes` and its `where` ran the `del` alone.
Bracketed paste is not read: it needs the terminal out of its line mode. A
script runs to its end past a statement refused or failing, a `.` command
not known, given no path or whose work failed, and exits 1 for it there
(`Reader::failed`), as sqlite3 ends one: up to v0.2.0 it exited 0
whatever failed in it, where `-c` over the same text exits 1, and cron was
told that a migration refused half way went well. A session typed at a
terminal exits 0 whatever was refused in it, its user having read it. A
script that stops being text -- a byte that is no UTF-8 -- ends there, 1,
and what waits is not run, since the line that does not read may go on with
it: read as the script's end, one in the `where` under `del notes` had the
`del` delete every row (`a_script_that_does_not_read_runs_nothing_that_waits`).
A new
statement form or lexer syntax owes this: a place in fennec-cli's `kind`
(every statement named, so a new write cannot run at Enter by default); a
mark in `Parser::cut` where the end of the text decides a reading the
parser then backtracks over (the SQL order's list before its `from`,
`alter field f` before its `@`) -- a check at the end of a list that a
next line could satisfy belongs there too; `lexer::Unclosed` taught any
new string, comment or bracket; its words in `body_of` where it holds
statements; and a line in the corpus of
`a_statement_written_over_lines_reads_as_one`, which fails where a
statement written over lines would be refused piped. A `;` is a token
(`Tok::Semi`) that ends a statement in the parser, where it was white
space and `del notes; where id = 3` one statement; a query string's
`select=`, `group=` and `facet=` take one after their list as before.
`lexer::Unclosed` keeps a document of many lines from being parsed again
at each, and `spans` and `reading` place statements in bytes: in
characters, a synced text's second write was sliced a byte early per
letter outside ASCII before it, and the server refused its first. The
shell's code grew 8.6 KB (`__text`, aarch64-apple-darwin; 9.3 in
`make small`): the reader, `reading`, and the lexer out of line once it
had a second caller there (+0.4 KB net) -- `meta` called from two places
went out of line, 2.2 KB, and is called from one. The browser module grew
242 bytes, 52 gzip (brotli within noise); parsing moved by noise alone.

## Declared schemas

**A schema declared in code is checked at every open, in the engine.**
Two front ends compile to one description (`fennec_core::declared`,
versioned JSON: `{"format": 1, "collections": [...] | "fennecql": "...",
"migrations": [...]}`): tables written Drizzle 1.0's way in TypeScript
(`web/schema.js`, its own entry point `@fennecdb/web/schema`, so a page that
declares nothing loads none of it), and FennecQL `create collection` text --
a `schema.fennecql` -- which every SDK hands over with no builder of its own
(`fennec_ql::schema_text`). `declared::plan` compares a database's schemas
with it: what only adds (a collection, a field, an index where there is
none, a path index) comes back as statements; a field the code lacks
(dropped, or renamed? never guessed), a type, a collation or `required`
changed, an index changed or taken off, a required field new to a
collection that exists, are refusals with their resolution; a collection
the code does not declare is left alone. `Mode::Follow` is for a database
another owns -- a replica's server, a client without the right -- where
the code's must be there and the rest is the owner's. `fennec_abi::schema`
runs the migrations not yet recorded (known by their place in the list,
held to their text: one edited after it ran, or a database holding more
than the code lists, is refused), records each in `_migrations (n, text,
at)`, plans and applies the additions, all one block, put back on any
refusal or error; a database holding none of its own collections is made
from the description and records its migrations without running them. A
plan runs the pending migrations in a block put back. `rebuild` is the
migration that changes an index or a collation: the field added again as
declared, `set` from the old, the old dropped, the new renamed. The module
exports `fennec_schema` (feature `schema`, on by default, `make wasm
SCHEMA=0` without; reading the collections' JSON was 8 KB of it, so the
module reads FennecQL alone), the native library `fennec_schema` (plan,
apply, follow, describe), the server `GET /_schema`, `POST /_schema/plan`
(`?mode=follow` for a scoped token) and `/_schema/apply` (the server's
token, under the write lock). `Fennec.open`, `restore` and `openFile`
apply; `sync` follows (the server owns a replica's schema); `connect`
follows, or applies with `migrate: true`; Python's, Go's and .NET's
`schema(...)`, Swift's `Fennec.schema(...)`, Kotlin's and Dart's
`schema(...)` (JNI's `schema`, Dart's worker op) take the text. A `load`
replaces what a database holds (the browser module empties it first), and
the schema is checked again after a restore; `openFile` refuses a
database that holds collections but for one holding only what its schema
made, and nothing since, which it empties first (`untouched`). `integrations/schema-golden.json`
holds declarations, texts and plans (`make schema-golden` writes it
through the module; `fennec-abi`'s tests run every case natively, the JSON
and the FennecQL form of each). The check costs an open of 10 collections
0.09 ms in Node and the module 7.5 KB brotli (8.1 until the plan's two
modes were one const generic and its messages one helper each); `fennec.js` grew 1.8 KB
brotli for the hooks and the check's errors, and `schema.js` is 5.9. `fennec types` reads a
`.fennecql` as it reads a database, and writes Python, Go, C#, Swift,
Kotlin and Dart rows (`--lang`; Kotlin's and Dart's tests compile the
golden file and read a row into it), the tables as code (`--schema`) and the schema as FennecQL
(`--fennecql`); `integrations/types-golden/` holds each for one schema, with the
named statements of [named-statements.md](named-statements.md#what-is-built) typed
beside its collections (slice 6).

## The corpus

**No text that parsed reads as another statement, held in CI by canonical
digest.** `make fennecql-corpus` (`tools/fennecql_corpus.py`, the example
`crates/fennec-ql/examples/corpus.rs`) harvests every FennecQL text the
repository tracks -- the docs' blocks and inline code, the golden files and
the sync's scenarios, the string literals of every SDK's sources and the
crates', and a list written by hand (below) -- and reads each with
`parse`, `parse_exact` and `stored_definition`, the reading whose digest an
open holds a stored record to: for a text `parse` reads as one definition,
and for one `parse` refuses, which the stored reader may still read as an
open reads a definition stored before the refusal. Each statement read is
a word: one a named statement's body may hold (`get`, `put`, `insert`,
`set`, `del` and SQL's spellings of them) the digest of a definition whose
body it is alone, an `explain` its `get`'s, a definition its own
`Definition::digest` and whether it replaces, any other statement -- a
schema change, a listing, `call` -- a hash of its form (below). CI's test
job runs it on every pull request and merge group against `origin/main`,
reading both trees' texts with both trees' builds, and on every run against
every corpus frozen at a tag. A text read otherwise, refused where it
parsed, or one the parser panics on fails it, each printed with what
changed and the `ACCEPTED` entry that would let it through; one that parses
now and was refused, or is refused in other words, is told. The step
against main also fails where a corpus frozen in main is changed or gone
in this checkout (below).

*Why the digest.* The check compared the trees' `Debug` forms. Against
main that held, a field added in the same change kept out of `Debug` by
hand where it held nothing (`Field`'s `beside`, `TextIndexSpec`'s
`accents`, a definition's `after`, `schedule` and `hook`); against a tag
months old, every field added since would differ in every text whose node
has it. `Definition::canonical` writes a field only where it holds
something, under a tag never reused, so a field added that a text does not
use writes nothing and the text's digest is as it was. Checked in the
code: each field goes through a writer that writes nothing for its empty
value (`text`, `opt_text`, `flag`, `num`, `opt_num`, `list`, `names`,
`opt_names`, `opt_count`, `offset`, `opt_expr`, `require`), those written
whole being required ones (a parameter's or a claim's type, `near`'s
vector); an
operator is a byte of its own (`cmp_byte`, `arith_byte`), never its
variant's place; a literal and a type are the file's own encodings, and
the digest is `hll::hash`, which every stored record holds. The claim's other half
did not hold everywhere: `Param`, `Claim`, `Require`, `Schedule`, `Cron`,
`Webhook`, `Place`, a flat row's columns and a join's names were read field
by field, so a field added to one of them and not written would have left
a statement using it at the digest of one that does not -- run by an open
as another tree, unmarked, and invisible to any corpus. Each is now taken
apart whole, as `Select`, `Lookup`, `Pick` and the rest were, so the
compiler refuses a field added until it is written or named as left out
(`replace: _`). No byte moved: this tree reads every text of the frozen
corpus to v0.2.0's digest.

*Statements no definition holds* -- schema changes, listings, `call`;
2 062 of the frozen texts' statements -- have no canonical tree: no record
keeps their text, and a schema is kept in the file's own encoding. Their
word hashes (FNV-1a) a form held to the canonical form's rule: the pretty
`Debug` (`{:#?}`, a field a line), each line that is a struct's named field
holding an empty value left out -- `name: ` and then exactly `None,`,
`false,`, `0,`, `[],`, `"",` or `{},` (`EMPTY`, `empty_field` in the
example) -- and a struct left with no field closed as its name, so a unit
variant given a field that holds nothing reads as it did. A positional
value keeps its line: `Some(0)` is not `Some()`. So does a map's entry,
whatever its key prints as: a struct opens with `Name {`, a map with `{`
(`opens_struct`), and a map's `Text: None,` is what it holds -- dropped as
a field's line, `{Text: None}`, `{Vector: None}` and a map of both hashed
alike (`a_maps_entries_keep_their_lines_whatever_they_hold`). No tree
holds a map today, so no word moved: v0.2.0 frozen again with the change
gave the committed file's sha256. Hashing the plain `Debug`, a `temporary:
bool` added to `Statement::CreateCollection` moved 1 274 texts against main
and 1 248 against the frozen corpus; with the form it moves none, nor does
an `Option` added to `named::Call`, while `drop collection if exists` read
without its `if exists` fails each text holding it. What the form cannot
see: a value going from one empty shape to another (`0` to `None`, a
field's type changed under it), a field taken away that held an empty
value, and a field added whose type writes something where it holds
nothing (an enum whose unused variant is `Hash`, a custom `Debug`): that
one moves every text of its node and fails the step against main in the
pull request adding it, which then writes its `Debug` only where it holds
something, as `Field` and `TextIndexSpec` do. A canonical form of their own
was weighed and left: the example is copied into BASE's tree and built
there, so it calls only what both trees export, and a writer of its own,
compiled against two trees, could take a node apart only with `..`,
passing over every field added -- what the digest is there to see.

*The frozen corpora.* `integrations/fennecql-corpus/v0.2.0.jsonl` holds the
texts v0.2.0's tree held and the hand-written list's, as v0.2.0's own
parser read them. `make fennecql-corpus FREEZE=v0.2.0` writes the tag's
tree from `git archive` into a temporary directory, harvests it, adds the
list, copies this tree's example in and builds the tag's fennec-ql with it
-- the crates were already `fennec-*` at the tag, and the example calls
only what v0.2.0 exports: `parse`, `parse_exact`, `parse_one`,
`stored_definition`, `Definition::digest` and `GRAMMAR_EPOCH` -- with
`CARGO_NET_OFFLINE=true` set by the tool (`build_env`): nothing downloaded.
Of the 12 314 texts read (the tag's 12 114, and 200 of the list's 232 the
tag's tree did not hold) 8 845 are kept, 26 535 readings: a harvested text
one reading of which parsed, and every text of the list, refused or not; a
refusal as `err` alone, its words free to change; `parse_exact`'s and the
stored reading written only where `parse` does not make them (306 and
none); 1.35 MB. Its first line names the tag, its commit, the epoch, 4, and
the counts. A frozen corpus is added and never replaced: `--freeze` refuses
a file that exists, but with `--replace`, which is for a file that has not
landed (v0.2.0's was written again in its own pull request, once the
review changed the `d` words, twice to the same sha256, and once more
when the list gained the texts the parser refuses by name, each earlier
line as it was). A tag's own reading is the one thing no later tree can
produce, and a tree reading otherwise would write its own reading into it.
Nor may a pull request edit or delete one by hand: the step against main
compares each `.jsonl` main holds under `integrations/fennecql-corpus/`
with this checkout's, by git's object id, and fails naming each one
changed or removed (`frozen_changed`); one added is free, as is the list.
CI runs every frozen corpus (`BASE=frozen`) with this tree's build alone,
so the tag is never fetched but to print a failure's forms. A major
version's first tag adds its own beside the last one's, never in its
place: a text a later tree no longer holds -- nine of v0.2.0's already --
is held to the reading its release gave it. And a freeze reads, with the
tag's code, the texts of every corpus frozen at an earlier tag beside its
tree's and the list's (`earlier_corpora`, by version, a release candidate
before its release; `freeze_texts`), so such a text is held from then on
to the later release's reading too -- under 1.x's rules, not 0.x's alone;
the head line's `earlier` counts what each added. A later tag's corpus is
never read: its texts were read by a later grammar.

*The hand-written list.* The repository's texts are what its docs and
tests happened to write: at v0.2.0, three `collections`, three `create
unique index`, two `statements`, one `explain select`, no `alter table` or
`drop table`. `integrations/fennecql-corpus/kinds.txt` holds, a text a
line, at least five of every kind of statement fennec-ql reads, of every
SQL spelling of one and of every SQL word it refuses naming what to write
(`REQUIRED_KINDS`; `test_the_list_holds_five_of_every_kind`), and two at
least of each path by which the parser refuses another statement by name,
naming what to write (`REFUSED_KINDS`;
`test_the_list_holds_two_of_every_refusal_by_name`): `create function`,
`create procedure`, `create or replace` of a routine and of anything but a
statement, `create trigger`, `create extension`, `create temp`,
`temporary` or `unlogged`, `drop function`, `drop procedure`, `drop
trigger`, a leading `join` (`inner`, `left`, `right`, `full`, `cross`) and
a name then `join`, `alter collection`'s `alter`, `modify`, `set`,
`change` or `retype`, an `alter field` to any index but `@ttl` or
`@sorted`, any other change, and `explain` of what is no `get` -- the
statement-level refusals of `Parser::statement`, `create`, `drop`, `alter`
and `explain`; a clause's refusals inside a statement read are not kinds.
232 texts. A kind is a text's first statement's leading words (`kind`),
and the report counts the texts by kind. The step against main reads the
list with both trees; a freeze reads it with the tag's code and keeps
every line, a refusal too, so a text a later release reads that the tag
refused is told and free. A line added reaches a frozen corpus at the next
tag's freeze -- or, as the refusals by name did, its own pull request's
freeze of a corpus that has not landed.

*What lets a change through.* An entry of `ACCEPTED` in the tool, as
`tools/openapi_compat.py`'s `BREAKS`, names one change: the text, both
readings -- `base` and `head`, each `[parse, parse_exact,
stored_definition]` with a refusal's words written `err` -- the pull
request and why. It lets that change alone through: a later change of the
same text fails again, and an entry matching no difference approves
nothing (the report counts them; one may stay as the history of a change).
A failure prints, for each failing text up to 20, its entry ready to paste
and what each reading reads otherwise: the statements' forms' differing
lines, 12 at most a reading (the example run as `corpus forms`, BASE's
build too -- for a frozen corpus the tag's, built from its commit where
this clone has it or can fetch it), a refusal's words, a panic. Where the
forms are alike and a word moved, what moved is the canonical encoding.
Every failing text's entry, those past the 20 too, goes to
`accepted-<BASE>.txt` beside the builds, a line each ready to paste, and
the failure names the file (`entries_path`): a change of precedence failed
56 texts, three rounds of pasting 20.

Against a 0.x BASE -- a 0.x tag's frozen corpus, or main while its version
is below 1.0 (`major`; a candidate of 1.0 among them, whose API carries no promise, as
RELEASING.md's *1.0* says, so that what one shows to be a trap can still be
refused) -- an entry alone
lets through a statement no definition holds read otherwise and a text
refused now whose stored reading holds: 0.x promised nothing. Where a
digest moves -- a `c`, `e` or `s` word read otherwise, word by word, so a
text's `call` read otherwise beside its `get` read alike moves none; or a
definition's stored reading changed or refused, what an open marks broken
-- and where a text a 1.x BASE read is refused at all, the entry passes
only with `GRAMMAR_EPOCH` raised past BASE's and named in it: a major
version, whose comment in `named.rs` names the texts as epochs 2 to 4 did
([compatibility.md](compatibility.md#the-grammar-epoch)). A panic passes
under no entry.

Against a 1.x BASE a statement no definition holds read otherwise -- a `d`
word moved -- passes with the epoch raised so, or with the entry's
`same_meaning`: why the statement means what it meant. The `d` word hashes
a representation, which moves where the tree changed shape and the meaning
did not -- a field renamed -- as where the meaning changed: `drop
collection if exists t` read without its `if exists`, against a main whose
`Cargo.toml` said 1.0.0, passed with its six entries pasted before this
rule, where the contract says a 1.x text is read alike. Nothing in a hash tells the two
apart, so the entry says which, in a field of its own, never the free
`why`: one that says nothing is refused before anything runs
(`entry_errors`), and the summary prints every claim whole, under *The
same meaning, as each entry says*, for the review to judge
(`test_a_statement_read_otherwise_against_a_1x_base_needs_the_epoch_or_its_meaning_kept`,
`test_every_claim_of_the_same_meaning_is_in_the_summary`). The entry a
failure prints against a 1.x BASE holds an empty `same_meaning`, to be
said or dropped for the epoch. A claim lets no digest move and no refusal
through. Under 1.x the epoch stays 4, so no 1.x refuses a text a 1.x
release read or moves a digest of v0.2.0's, and a 1.x statement reads
otherwise only where its entry says, in words a reviewer read, that it
means what it meant. Nothing yet ties a raised epoch to a major version's
number: a guard in `tools/version.py` follows once both changes have
landed.

*What runs, and what it costs.* Each tree's fennec-ql is built unoptimised
-- `release`'s LTO and single codegen unit took minutes a tree -- with
debug information, overflow checks and debug assertions off, so a text
reads as the shipped parser reads it, on a stack of 256 MiB (the depth
test's 512 levels outgrew 8 MiB of a debug build), with this tree's pinned
compiler (`RUSTUP_TOOLCHAIN`: v0.2.0's `rust-toolchain.toml` said
`stable`) and offline. A base commit's tree is built into a target of its
own, `base-<commit>`, the others removed: a tree unpacked from `git
archive` keeps its commit's file times and, a workspace's members being
hashed by their path within it, sits where the last tree sat in cargo's
eyes, so built into one target after a newer tree it was taken as built,
the old reading answered in a tenth of a second
(`test_two_base_trees_are_each_built`). This checkout's own tree was stale
the same way: two checkouts sharing one `$FENNECQL_CORPUS_TARGET` and its
`head`, the second checked out before the first built, the second was
taken as built, and a change failing 6 texts with a target of its own
passed. It is built into `head-<key>`, the key a hash of the checkout's
absolute path (`head_target`;
`test_two_checkouts_sharing_a_target_are_each_built`): no other checkout
shares it, and a checkout's own edits are newer than its build, as cargo
needs. Another checkout's `head-` is left alone, being perhaps mid-build.
The trees are unpacked under the builds' root, `trees/<role>-<pid>`, never
the system's temporary directory: a run killed before it removed its own
-- a SIGKILL -- leaves it for the next run, which removes those whose
process is gone and no live run's (`unpacked`, `clear_leftovers`). Each
build is some 154 MB, under `target/fennecql-corpus/` or
`$FENNECQL_CORPUS_TARGET`: CI's is the runner's temp, since the test job's
cache saves `target/` and two builds were 306 MB of it. The tool's own
tests run in the fmt job and in the test job's ubuntu leg, before the two
steps whose reading and judging they hold: the fmt job is no required
check. Here, at a load of 3 to 4 on 8 cores, a tree built in 7 to 10 s,
the step against main took 24 s from nothing built and 12 s with this
tree's build made, and the frozen step 0.8 s; the first CI runs give the
runner's figure.

*Today.* Against v0.2.0's frozen corpus: 8 845 texts, 26 535 readings,
every one alike. Against main (9d00cffd): 12 607 texts, this tree's and
main's, 37 821 readings, none read otherwise, refused or panicking; 4 told
as parsing now and 4 as refused in other words -- dimensions past their
range that main, newer than this tree's base, refuses. Probes, each made
in a copy of this tree: a `temporary: bool` on
`Statement::CreateCollection` and an `Option` on `named::Call` read alike
against both; `drop collection` with its `if exists` ignored fails 6 texts
against each -- and against a main whose `Cargo.toml` says 1.0.0, its six
entries as printed are refused before anything runs (an empty
`same_meaning`), pasted without `same_meaning` are held, and with one pass,
the six claims printed; an `and` whose right operand binds an `or` fails 56
against each, 20 on the screen and all 56 in `accepted-<BASE>.txt`;
#632's head, which refuses numbers past a float's range, fails 16 texts
against main -- its base and today's -- the 4 definitions among them
keeping their stored reading, and passes both steps with the 16 entries
its failure printed; `>=`'s byte in `cmp_byte` moved from 5 to 6 failed the
frozen step with 370 texts.
