# AGENTS.md

FennecQL's invariants -- SQL's spellings and joins, parameters, inner `get`s, `alter`, json paths, the shell, declared schemas and named statements -- for code in `crates/fennec-ql/` and the statements fennec-core runs for it. The rules every change meets, and where every other area's are, are in the root's [AGENTS.md](../../AGENTS.md). It is written from CLAUDE.md by `make agents-md`: edit that one.

## Invariants

### FennecQL and schemas

**[SQL's spellings are FennecQL, read by the one
parser](../../docs/design/fennecql.md#sql-spellings)** into the same statements:
no mode, no second front end, no pg wire. What has no FennecQL meaning is
refused naming the FennecQL to write, without consuming its word; `"name"`
where SQL reads a column (`Parser::quoted`) and a regex-like `~`
(`regex_like`) are refused, `<>` stays `!=`. The parser holds every tree
it builds to [`MAX_EXPR_DEPTH`](../../docs/design/crates.md#limits) as it
builds it -- a node a level, an operator stacked over what it follows
(`Parser::sink`, `Parser::under`), a `(` no level but a frame held to the
limit with them (`Parser::deepen`) -- and what lays terms out again after
it counts them: `using`, a facet's, the query string and a token's rules
in `query::AndChain`, a token's over an inner `get` measured where it
stands (`Scope::inner`), a join's within the room left under its `get`,
a chain where it fits and balanced past it (`join::joined`,
`Parser::laid_out`). Past it refused in `TOO_DEEP`'s words, never a tree
a reader overflows on, and a new builder of an `Expr` from a caller's
input owes the same.
[Each thing is written once](../../docs/design/fennecql.md#written-once)
-- a clause, an option of one, a field's word, an index's parameter, a
field of a document, before any path into it -- a second refused, never the
last taken: a new clause is a `Clause` with its word in `CLAUSES` and a
place in the masks of the loops taking it, read by `Parser::clause`, never
an `eat_kw` in a loop; a stored definition's text reads as it did
(`crate::stored`), and in a description planned against the database that
holds it (`schema_held`, `bound_held`).
[A text is read as it says](../../docs/design/fennecql.md#read-as-it-says),
or refused saying what to write, never as the nearest thing it holds: where
a test stands a value alone is none (`Parser::condition`, never `expr` there),
a key of `order` or `group` reads the row (`Parser::keyed`), `by` before a
number names the list's item, a column's type is a type's words
(`sqltypes::declared`), a letter after a `\` is JSON's escape in double
quotes, single ones holding none but `\\`, and a pattern's `\%` none. [What
SQL reads another way](../../docs/design/fennecql.md#sqls-other-readings) is
answered as SQL answers it, refused, or told on sql.html, never read apart in
silence: a double-quoted word for a column (`Parser::side`, `Parser::columns`),
a key that is a field to SQL and an item here (`join::misread`), PostgreSQL's
`#` (`lexer::xor_operator`), an ordinary comment first: no policy, schema file
or script that read stops reading for one. What each item of a text asks of the
rest is found in a few steps, counted (`crate::walked`). New syntax
taking a value where a test, a name or a unit may be meant owes its refusal
and the nearest text that stays, in `tests/meant.rs`, and `crate::stored`'s
reading of one stored before.

**[No text that parsed reads as another statement, held in CI by canonical
digest.](../../docs/design/fennecql.md#the-corpus)** `make fennecql-corpus`
reads every FennecQL text this tree and main's track, the hand-written
list's among them (`integrations/fennecql-corpus/kinds.txt`, five of every
kind, two of every refusal by name), with both trees, and every corpus
frozen at a tag (`integrations/fennecql-corpus/<tag>.jsonl`, its texts and
the earlier corpora's as the tag's own parser read them, added by
`FREEZE=<tag>`, never replaced, nor changed or removed once main holds it)
with this one; CI's test job runs both. A statement a definition may hold,
and a definition, compare by `Definition::digest`, any other by its form --
its pretty `Debug`, a struct's named field holding `None`, `false`, `0`,
`[]`, `""` or `{}` left out, never a map's entry -- so a field added that
holds nothing moves neither, and `Definition::canonical` takes every node
apart whole, so none is passed over; a field whose `Debug` writes something where it holds nothing owes
one that does not. A text read otherwise, refused or panicking fails; an
`ACCEPTED` entry in the tool names one change by both readings, and a
digest moved, or a refusal of what a 1.x base read, needs `GRAMMAR_EPOCH`
raised too -- a major version; a form a 1.x base read moved needs it or
the entry's `same_meaning`, a claim the summary prints, since a hash of a
form moves with a renamed field as with a changed meaning.

**[A JOIN on a key is a `lookup` answered flat, or one table's `get` with
the other's rows a filter](../../docs/design/fennecql.md#sql-joins-subqueries-and-schema)**
(`join::relate`). The flat rows are `Select::flat`, set by SQL alone and
rendered by `ResultSet::answered` after a token's masks; a join that would
answer otherwise is refused. Read as one table's, its keys, `having` and order
are told apart by their tables before a name is written bare
(`join::over_items`), a definition stored before keeping its tree. Every table
it names is held to a token's read
rules (`Scope::select`) and every name to its table's fields (`Flat::names`,
a `*`'s to what the rules show, `Flat::shown`), read or not; a join found by
`id` whose list passes 100 000 values is read as the `lookup`'s probe
(`Flat::probe`, `Select::probed`). `create table` maps types by
`fennec_ql::sqltypes`, as `fennec import` does; pgvector's `<->` is `near`
held to the index's metric (`Near::metric`); SQL's `order by 1` names the
list's first item, and over rows a key naming an item is the item, whatever
field has its name (`Select::order_by_items`); over groups, a level's and
REST's too, one that names none is the item it is, `count(*)` the one that
counts (`join::by_item`).

**[`limit`, `offset` and `top` take a parameter, read where the plan reads
them](../../docs/design/fennecql.md#count-parameters)** (`Count::at`); a value is
refused as its literal is (`Select::check_counts`). [A text's
list](../../docs/design/fennecql.md#parameters-counted) holds a value for each
place the text names and none besides but an empty list, asked before any of it
runs by each way in handed one, a new one too (`fennec_ql::held`); a line of a
batch may be handed besides what another line of an equal list names
(`fennec_ql::unnamed`), and a replica's write anything
(`idempotent::a_replicas`), all lines asked before the first runs, by who runs
the batch, never by an open block. What a statement makes
for one row -- a `+`'s text, a marked text, a `set`'s copies of the row's
own values -- [is at most 16 MiB](../../docs/design/crates.md#limits)
(`query::MAX_MADE`), a tag 1 024 bytes, and over all its rows 256 MiB past
what it was given (`query::Made`: what its parameters and tags put into
each, what a `set`'s rows grow by), refused before it is made; both are
memory (`Value::held`, 32 bytes a value and its text), never the bytes a
value is written in, and a value the request gives, `new.f` among them, is
as long as it came. A function that answers a number of a long value joins
`query::MEASURES`. A function or an
operator that comes to make a text or a list from others asks the first,
whatever comes to keep a computed value a row or a group the second, and
counts the rows left before it keeps more once told to (`Made::rest_due`).

**[`in (get ...)` is answered before the query, as the list it
is.](../../docs/design/fennecql.md#inner-gets)** `Database::answered` puts an
`Expr::In` in its place on every path -- a stream's shape
`Database::answer_subqueries`, on the pin a query's would take or under a
look's lock, again once what it reads was written or reached its time
(`sse::Reach`) -- so `eval` never meets one.
[`in $n`](../../docs/design/fennecql.md#list-parameters) is its list written
out (`Expr::in_list`), held to it before the plan (`Statement::lists_held`)
and read exactly (`Database::exactly`).

**[`alter collection` rewrites no document; positions are not
places.](../../docs/design/fennecql.md#alter-collection)** A drop keeps its place
for the collection's life: `compact` makes its values `null`s
(`schema::reclaim`) and renumbers nothing, in memory, in the file or on a
copy, which no record tells of a compact
([storage.md](../../docs/design/storage.md#dropped-places)); a field past
`schema::MAX_PLACES` places, dropped ones counted, is refused. `read_fields`
takes places (`Schema::place`), never positions, and wherever the schema
changes the store is told its dropped places (`Store::set_dropped`).

**[A `json` field holds any value, and a path is a
name.](../../docs/design/fennecql.md#json-fields-and-paths)** A field name holds
no dot, so a path is an `Expr::Field`; a list of numbers read with no
schema is `f32`s, so `Database::exactly` must walk every place a statement
holds a value. [Kinds are compared in a json field
alone](../../docs/design/indexes.md#between-kinds): a typed one beside a value
or another field never of its kind -- under `=`, `!=`, an order, `in`, `has`,
`~` or `like` -- is refused, once a statement, by each way a statement comes in
(`Database::kinds_held`; over HTTP `kinds_settled`, which keeps what it let
through by the text, the types declared and the kinds handed over), of the
statement as sent and once a token's rules let it through, never by the engine's
entries, which the rules' own literals pass. Beside another in an `or`, with no
`not` above, one that finds nothing stays an answer. A side made of the
statement's own values is worked out first and what it leaves is asked
(`Asked::both`), so a definition is refused only where each call of it is. What
answers one of several values -- a `coalesce`, a `case`, `greatest`, `least` --
is asked by each (`Asked::arms`): one of the statement's own that another never
equals refuses it beside anything and as a condition, two an order puts apart as
a key of `order` and under `max` and `min`, any two under `greatest` and `least`,
a time and the text of one as a group's key and in a `distinct`; in a list it
stays, and a json path is of any kind. A name there is what the run reads by it,
whatever a list calls something (`Over::column`). A key SQL pairs, a join's or
an `exists`'s (`Select::pairs`), is of two fields that fold their case alike. The
same walk refuses over no rows what any row would: a name a `where` compares
that no field has, a function nobody knows, `expired()` with no `@ttl`. A new
way in owes its line, a function its row in `ANSWERS`, by which it answers its
arguments, a new comparison its arm in `Asked::may`, a new place that ranks its
`Asked::ranks`, a change of a type its `Retyped`.

**[The shell runs a statement once nothing after it can go on with
it](../../docs/design/fennecql.md#the-shell)** (`fennec_ql::reading`). A new
statement form or lexer syntax owes a place in fennec-cli's `kind`, a mark in
`Parser::cut` wherever the text's end decides a reading the parser
backtracks over, `lexer::Unclosed` taught any new string, comment or
bracket, a line in `a_statement_written_over_lines_reads_as_one`'s
corpus, and, one holding statements, its words in `body_of`: refused, its
body's lines never run as statements. A script runs to its end past what of
it failed, and exits 1 for it (`Reader::failed`); a typed session exits 0.

**[A schema declared in code is checked at every open, in the
engine.](../../docs/design/fennecql.md#declared-schemas)** `declared::plan`
plans additions alone, never guessing a rename; `make schema-golden`
writes `integrations/schema-golden.json`.

**[Named statements are records of their database, called with their own
text's authority.](../../docs/design/named-statements.md#what-is-built)**
`create statement`, `drop statement` and `call` parse into
`fennec_core::named`'s trees, boxed so a `Statement` stays a `get`'s size.
A definition is record kind 13 (`engine/stored.rs`), one write `writes_in`
counts, alone or in a block (`Undo::Statements`), kept by every image,
`Beside` and build, applied by a replica and passed over by `/_changes`.
With the feature an open reads its text back (`fennec_ql::install`) by the
reading its digest is of, as a text stored before 1.0's last look or as any
now (`recorded_definition`), and
holds its digest, the quick read's, running the text read as written
(`stored_definition`), a float past its range read as it was stored, an
infinity or 0, where every other text refuses it: every reader of a number
in a text asks `stored_float`, a token's and pgvector's text's.
A schema change's commit holds its `depends`: refused
naming it, or marked broken (`Database::internally`, an apply, an open),
never failing; the mark is derived, never stored. A replacement keeps the
old tree's contract; a writing body reads through an index or says `scans`
(`body_checked`). Whether a call writes is asked under the lock it then
runs under, never of its statement or apart (`call_reads`,
`Database::reads`): a writing body runs in its caller's block under the
write lock (`Database::call`), a reading one over `&Database` (`read_call`,
pinned by `pin_call`), refusing a write and taking no write lock, block or
counter, so replicas, read-only servers, marked reads and cross-tenant
queries answer it. A call is judged statement, claims, arguments, `check`,
broken (`callee`), answers its last statement and is put back past
`--call-max-rows`, its rows its thread's (`call::LEFT`). A scoped token
calls what a `call` line grants (else a missing one's 404; `* call`
refused), as itself (`as` 403), alone in its `/batch`, held to
`--call-rate`; `judge_call` holds the body to `append-only` under the lock,
and `run_as`, the one statement so, runs it outside `within()`, unmasked,
its refusals told (`told_call`), why one could not run a line of the log,
escaped and cut (`audit::not_run`). `POST /_call/<name>` is `call <name> $1`
run as `/query` runs it: a writing one meets a read-only server's 403 after
its judgment (at `/batch` too), a freeze's or lapsed lease's refusal before
it unless this copy reads it. A call is counted, logged and traced as that
shape (`db.stored_procedure.name`), the router's route `call`, never its
name. A sync replica refuses them (`NAMED`); the router reads a tenant's
with the grammar; readers upgrade before a primary defines one
(RELEASING.md, `make upgrade-check`). `$name` is a definition's alone;
`call` and `statements` reserve no word (`NAMED_COMMANDS`, never
`COMMANDS`). The `statements` feature (fennec-core's, fennec-ql's) is
outside `full`, named by the server, the shell and the native library; the
module refuses in its own words, a definition's own path `#[cold]`.
`Definition::canonical` writes a field only where it holds something, an
operator by a byte of its own; reading a stored text otherwise raises
`GRAMMAR_EPOCH`; the corpus (above) holds every text to main's digests
and every frozen corpus's.

**[A write-bound statement runs in the block of the write that woke it,
once a row.](../../docs/design/named-statements.md#write-bound-statements-f2)**
`create statement <n> after insert|set|del <c> [where ...] as ...` is kind
13's op 3, refused by a binary from before, its collection and events
outside the text, read into `Collection::bound`, a mask every change keeps
(`Database::rebind`): an unbound collection pays one byte's look a writing
statement, and `run_one` a length. A bound write asks each row the
conditions as it is written (`Database::bind`, `Woken::keep`), keeping a
passing row's pair alone, a write over an expired row an `insert`;
`run_one` alone runs them, after the statement's rows, hooks and `require`
and before the block lands, rows then names, one `now()`; past `MAX_WOKEN`
rows or `--call-max-rows` (fresh a statement, a call's own in a call) a
write is refused, never cut, its block put back and the binding noted
(`Database::woken`). Depth one: its writes wake none, a binding of its own
collection or a chain is refused at definition, one bound to or writing
a `_` collection by its text (`declared::own`), and none is called. A
broken or unread one, or a build without the feature, refuses the writes it
binds. `Database::unbound` (implied by `internally` and a binding's runs)
wakes and refuses nothing: `--follow`'s mirror, `fennec import`, a declared
migration and the sync's apply run under it, and a new internal writer owes
it; an apply, a restore, a compact and the sweep never reach `run_one`. A
scoped token wakes only what a `wake` line grants it (403, never a skipped
binding, `Hook::waking`, `judge_call`), told its status and `reason` alone
(`told_bound`); every other answer -- the server's token's, `/batch`'s, the
native library's, the shell's -- names it (`binding`,
`Database::refused_by`). What they did is noted on the writing thread
(`Database::take_runs`), taken where `runs_noted` says, out of line, for its counts, slow line,
spans and audit, and described (`statements`, `GET /_schema`) to the
server's token alone. `@ttl` and `after del` refuse each other; a replacement
keeps collection, events and kinds of write (a `put` makes and sets).

**[A scheduled statement runs once a slot, by the primary that may write
its file.](../../docs/design/named-statements.md#scheduled-statements-f3)**
`every <interval> | at '<cron>' [in '<zone>']` is kind 13's op 4 and a
slot's mark op 5 (`SlotMark`), each one write, refused by a binary from
before. A run's writes and its mark are one block (`Database::run_slot`,
`mark_slot`), its slot asked again under the write lock (`Database::due`);
a run that wrote nothing leaves its mark pending (`Database::pending`),
the latest by order. Only a scheduler's thread runs one -- a file's
(`fennec_http::schedule::watch`) or a node's (`schedule::Node`) -- ending
through `stop_with`; never hold a schedule nothing runs: a database no
scheduler watches refuses a definition (`SCHEDULED_UNRUN`), a node running
none an install of an image holding one, and a server running none says
how many it holds (`schedule::unrun`). A refusal the statement makes marks
its slot, the state's leaves it due (`schedule::Held`), and only the
server's token calls one, marking nothing. A new path running a body owes
its mark in the block, and a new way a file reaches a node the scheduler's
word (`Node::note`, `Node::installed`, `Node::opened`). A run is watched
on the scheduler's thread (`schedule::watched`): `/_stats/statements`
counts it by the shape `schedule <name>`, `/_metrics` by its outcome -- a
landing past a lapsed lease or a failed fsync `unknown`, never `ran` --
and its span is failed with its status and its `else` reason alone, never
the engine's words. Its schedule, next slot, last run and held slot are
described (`statements`, `GET /_schema`) to the server's token alone,
`held` as the scheduler last told it (`Database::set_held_slots`), handed
back to a node's queue before the look closes the tenant; a statement the
schema broke is listed `broken`, which `/_schema/plan` holds to no
dependency.

**[A webhook consumer takes a verified event once, by its
key.](../../docs/design/named-statements.md#webhook-consumers-f4)**
`create statement <n>($p <type> from event.<path>, ...) on hook <h> [where
...] as ...` is kind 13's op 6, its hook's name after its text: one write
`writes_in` counts, refused by a binary from before, never misread; the
module keeps it as the record's tail (`Timing`), reading none of it. The
event's values reach a body through its typed parameters alone
(`named::event_at`, no cast, a key of digits a list's place; 400 where one
is missing or mistyped), its condition -- the event and literals alone --
picking the events it takes. Its key is a value its signature covers,
never an unsigned header (fennec-http's rule): a captured event sent again
is answered from it while it is kept. An event's statements run in name order in
one block with its key's row in `_hook_events` (`<hook>`, `U+001F`, the
key; its own `until`, `@ttl(1ms)`), under one `--call-max-rows`, `now()`
one instant (`Clocked`): `Database::take_event`, or `judge_event` beside
the readers and `take_judged` under the lock, its takers reused only while
the statements' table is the one judged (`Arc::ptr_eq`). The key is looked
up again under the lock; a held one is answered as its first taking was
(`Took::Held`) once that block is as durable and sent as the first's
answer was to be, a second body never run. A statement broken by its body
refuses the events its condition takes, an unread one every event of its
hook (409). No token but the server's calls one, with an event, keeping no
key (`hooked_callee`); a run is the definition's, waking bindings. A file's
server and a tenant node take definitions (`Database::allow_hooks`);
every other way in refuses one (`HOOKED_UNTAKEN`).
`MAX_HOOKED` bounds a hook's statements; `/_changes` passes over
`_hook_events`. What an event ran is noted on its thread, statement by
statement (`Runs::taking`, `HookRuns`), each refused where the event then
failed to land (`unlanded`), for `/_stats/statements`' `hook
<name>`, the slow line's `hook` and a span each, never its key or body; its
hook and whether the server holds its secret (`armed`, asked of the server
as listed, `Database::arm_hooks`, never the file) are described
(`statements`, `GET /_schema`'s `hooks`) to the server's token alone.
