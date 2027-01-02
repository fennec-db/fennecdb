# Access

The long form of the invariants [crates/fennec-http/src/access/CLAUDE.md](../../crates/fennec-http/src/access/CLAUDE.md) lists under *Access* (moved there from `crates/fennec-http/CLAUDE.md` to make room, beside `access.rs` and `access/`): scoped tokens, field lists, rules reading another collection, the server's own collections, a token bound to its tenant, whom a token is for, expired tokens, empty tokens and short ones. Each section below but *The server's own collections*, *Whom a token is for*, *Expired tokens* and *Short tokens*, added after the move, is a paragraph moved word for word from CLAUDE.md, which keeps its rule in a few sentences and links here; "above" and "below" in them refer to the order the invariants had there, which [README.md](README.md#the-original-order) lists.

## Scoped tokens

**A scoped token is held to its rules at every level, twice for writes**
(`fennec-http/src/access.rs`). A JWT's policy filter is ANDed into the statement
-- the `where`, each `lookup` level, a subscription's shape and every inner
`get` in any of them (a subscription's through `Scope::subscribed`) -- so a
new path that runs a statement must go through `scoped()` or it reads
everything. Writes
also get `WITH CHECK`: the `Check` write hook tests every document a put or a
set writes against the filter, found through a thread-local set by `within()`
around the execution -- a scoped write executed outside `within` goes
unchecked. A named statement's call is that path's first instance:
`access::run_as` runs its body with no scope installed, since the
statement's text is its authority, once `Scope::rewrite` found it granted
and `access::judge_call` held it, under the lock, to its claims, to
`append-only` and to the bindings it may wake
([named-statements.md](named-statements.md#authority)). A statement bound
to writes is the second, and there are no others: its writes run inside the
writer's `within()`, scope and all, but the engine runs them over the hooks
that do not judge their writer (`Hook::writer_only`, which `Check` says it
is), swapped in around the runs, once `Hook::waking` let it wake -- a `wake`
line granting it, its body updating or deleting in no `append-only`
collection, its runs charged to `--call-rate`, and asked whether a row
passed the condition or not where the condition reads a field the token is
not shown (`Scope::reads_unshown`), or its 403 told the token that field
([named-statements.md](named-statements.md#a-bindings-authority)). The
tests of each take each part out: a granted binding's line lands at every
way in with nothing granted on `ledger`, an ungranted one's write lands
nothing, an `append-only` reach is refused, and the rate's 429 and 400. A
scoped subscription keeps the ids it sent and reports deletions
only for those; the unscoped shape's "a changed id that does not match is a
deletion" would hand every user everyone's ids. A scoped stream of a shape
that holds nothing (`where=false`, what `FennecHttp.live` opens) follows the
token's own filter instead, its ids kept server side and never sent, and a
write to one, or one leaving, is a change naming no row: ANDed with the
filter the shape matched nothing and a scoped live query never ran again,
and told of every write it would have had the moments of other users'. A
stream is ended at its token's `exp` (`Scope::expires_ms`, the keep-alive
wait bounded by it) with `event: error` and `{"error":"the token has
expired","status":401,"code":"token_expired"}` ([below](#expired-tokens)),
which every client takes as a refused request -- `FennecHttp.live` and
`subscribe` stop with a `FennecError` of status 401 and that `code`, the
sync layer asks for a token as expired (a scenario), Go's stream ends with an
`*Error` of 401, .NET's with `Event.Status`: a stream opened two seconds
before `exp` delivered a change written four after, while the token's `get`
was 401. A scoped read's poll tag is a digest of its answer (`content_tag`,
the query run every time): the change counter's tag, and a 304 answered
unrun, told it when anyone wrote to what it reads. The counter itself is
public, the owner's choice of 16 December: `Fennec-Seq` on a read call's,
a `/batch`'s and a write's answer, and every stream event's `seq`, count
every write of the database or tenant, those a scoped token cannot read
too, so the token learns how many writes landed between two of its answers
and about when, never which row or field. A count a token of its own was
rejected: `Fennec-After`, a replica's position and a stream's resume all
read the one counter, and a gap in it says less than the row it was for,
which the field rule above holds back. The algorithm is the key's,
never the token's: `--jwt-keys` reads a JWKS file, `oct` keys for HS256 and
`RSA` keys (2048 to 8192 bits, counted from the modulus's top bit,
where v0.1.7 to v0.2.0 counted whole bytes and took 2041;
`crypto::RsaKey`, 64-bit limbs: 166 us a check in
32-bit ones, 38 now; held to every case of Wycheproof's 2048-, 3072- and
4096-bit files, `tests/wycheproof.rs`) for an identity provider's RS256
and `EC` keys on P-256 for its ES256 (below), a `kid` picking the key; an
RSA modulus taken for an HS256 secret would sign anything. The file is
read again as it changes, looked at once a second, which is the rotation.
Its time is kept only once a read of it took, so a file read half-written
in place is read again once whole even under the same time; the read is
one request's, the others going on with the keys as they are (`look`, a
`try_lock`, never a wait); and a file that does not parse is read again
as its time moves, or a minute after the read that failed
(`JWKS_FAILED_AGAIN`): read again each second, it cost a request a read a
second for as long as it failed, under the mutex every look takes -- on a
slow mount, a stall a second, and the request in the next second waiting
behind it (the review of the G14 fixes). A rotation written in place under
one time is taken a minute late; the docs say to replace the file by a
rename. The minute is a parse's alone: a file that could not be read --
an error opening or reading it, a process out of descriptors under load,
a mount gone stale -- says nothing of what it holds, and is read again at
the next look, said once a modification time (`Seen::unread`). Held back
the minute as the first shape held it, a rotation renamed in under a new
time and met by such an error was taken a minute late, its new key's
tokens refused and a key it took out verifying that long (the review of
the fixes' second and third rounds).
`access::tests::a_jwks_read_half_written_is_read_again_once_whole`
holds the minute and the moved time with its clock given,
`a_jwks_file_that_could_not_be_read_is_read_at_the_next_look` a directory
in the file's place and the rotation under the time that look met, taken
at the next look (before, a minute later), and
`tests/access.rs`'s `a_jwks_file_rotated_by_a_rename_is_read_through_a_request`
a rotation, a broken file and the next through a server's requests.
A verified token is kept by its text (`verified`, 16 shards of 256,
emptied when the keys change, `exp` asked each time): 0.27 us against 2.9
for HS256.
A token naming no `exp` is refused (`Demands::require_exp`,
`--jwt-require-exp off` takes it), and `--jwt-max-age` bounds how far ahead
one may lie; `mint` stamps an hour on claims naming none. Grants are
`read`, `insert`, `update` and `delete` (`write` the three, bits in
`Rule::ops`), `update(a, b)` the update of those fields alone
(`Rule::fields`): `update` on `accounts` let a ledger's app token `set
accounts {balance: balance + 500000}` and change an account's kind too,
and `WITH CHECK` saw only the row after. A write over a row is judged by
the fields that differ, as encodings (`Scope::overwrites`, through the
hook's `before_overwrite`, which the engine calls with the row as it was
-- a `set`'s and a `put`'s over an id, the old row read before the hooks
rather than after, so no read more): each must be one granting rule's,
that rule admitting the row before and after; a policy naming no field
list judges nothing there, and an unscoped write meets an empty hook
list or a thread-local found empty. A field no rule granting the token
`update` names -- one with no list names every field -- is refused before
the statement runs (`Scope::assignable`), a `set`'s and an upsert's `else
set`, whatever the rows and whatever the value: judged by the rows alone,
wickfen's bell, granted `update(settled_seq, settled_history) where phase =
"over"`, set `round` on a match in play and was answered 200 with nothing
written, the rule's rows not holding it, and on an over match 403 -- the
answer told by a row's state (finding F11). PostgreSQL's column privileges
refuse `UPDATE ... SET` of a column not granted the same way, `SET kind =
kind` too. A field some rule names is judged by the rows still, a value a
row holds changing nothing there; and a row no rule granting `update`
admits is one the `set` never finds, answered 200 with `affected` 0 as
PostgreSQL's `UPDATE` passes over a row its `USING` keeps out -- rookery's
gap 20, kept: a token told 403 there would learn which rows its `where`
reached beyond its rules, and `require` makes the count a refusal. The
look costs a scoped `set` under `update(run_at, n)` 23 ns of its 2.2 us in
process (`make policy-bench`'s `fields`, two rounds each way on a quiet
machine), one under a rule naming no field nothing measurable; one pass
over the rules marking keys in a bitmask was no faster within the noise,
and was not kept. And the `Check` hook takes the write's op: an insert held to
the rules granting it, an update found and checked by its own, a delete
found by its own; an update and a delete need read beside them, an insert
none, so a client appends to a stream it cannot see. `<c> append-only`, a
line of no filter and no role, takes updates and deletes from every
scoped token whatever its rules say -- a rule naming them there is refused
at startup -- and not from the server's token, which keeps corrections,
erasure and `@ttl`'s sweep: in the schema it would bind the operator too,
a format change for an invariant whoever holds the file can break anyway.
A rule's filter naming `new.<field>` is a transition (`Rule::transition`):
`new.` reads the row as the write leaves it, as in an upsert's `else set`,
a bare name the row as it stands, and the rule is true or not of the two
together (`Pair`). One filter asked of each row could not say which way a
row may go: under examples/dispatch's `status = "ready" or status =
"cancelled"` a customer took a cancelled order back and moved one to the
queue's head, and a courier delivered a ready order nobody claimed. It
grants `update` alone, refused at startup beside any other grant. A write
over a row is the token's when one rule naming every field it changes
admits the change, a transition by the pair, any other by each row;
rules with no field list and no transition still widen each other a half
each, as PostgreSQL's permissive policies, and a transition lends no half.
A `set` picks a transition's rows by `Rule::before`, the filter with each
term naming `new.` taken as true or false by the `not`s above it
(`relaxed`), so it admits every row the pair could -- held to that over
every filter of three levels and every assignment of 0, 1 and null by
a test -- and `before_write` leaves an update to `before_overwrite`, with
the row before, where a transition grants it. `returning` answers rows
held to the read rules as the write leaves them: a `del`'s picked through
them as they stood, a `set`'s through their terms over fields it does not
write, the rest taken as passing (`Scope::answerable`) and asked of each
row as written by `Hook::answering`, which the engine's `returned` calls
-- a row the token may not read refuses the statement (403), as
PostgreSQL makes its `SELECT` policies `WITH CHECK` options on an
`UPDATE ... RETURNING`'s new row, an error rather than a row dropped
unseen.
ANDed in whole, the read rules judged the row before: a courier, who
reads the orders they carry, claiming a ready order with `returning *`
took nothing and was told nothing. `Scope::admits` asks the rules one
after another rather than making the `or` of their filters, which copied
each, twice an update: a scoped `set` cost 1.6-1.9 us over the server
token's in process against 2.2-2.9 on main, a field list 2.3-2.8 against
3.0-3.7, a transition 2.2-2.6, answering its row 4.1-4.9 against 4.6-5.6;
over HTTP 5.0 us of 45 under a plain rule, 5.7-5.9 a field list, 6.1-6.8
a transition and 8.7-9.3 answering, main's 5.1, 5.8-6.0 and 8.5-9.0 (`make
policy-bench`, three runs each in turns). Run once more on 2026-12-19 (main
after #925, an Apple M1 with 8 GiB, macOS 26.7, the load 2.0 as it began),
the server token's `set` took 25.2 us over HTTP, 3.0 more under a plain
rule, 3.5 a field list, 3.8 a transition and 4.8 answering; in process
0.68, 1.05, 0.93 and 1.79 us more than its 1.21: the figures
http-access.html quotes. The browser module registers no
hook and has the `answering` loop `cfg`'d out: the size it was.
A list claim goes after `in` (`room in $jwt.rooms` is read as `in
[$jwt.rooms]`, which `bind` spreads; SQL's `room = any($jwt.rooms)`, which
the parser reads as `in $k`, is made that same `in [$k]` as the rule is
read (`any_as_in`), and `<> all(..)` its `not`, so both spellings are one
rule held by every check -- the parser's own node had none of them, and
`claims_held` refuses one should it come), more than `MAX_CLAIM_VALUES` (1 000)
refuses the token, and claims are read exact (`json::parse_json`): a list
of numbers read the quick way was `f32`s, team 123456789 matching
123456792. A `match` the token reads through a filter is `Match::within`:
BM25's count, mean length and document frequencies over the rows its
filter selects (`TextIndex::search_within`), but those with no word in the
field, which no index holds (counted until #1029, three rows scored 0.825 and
with four more nulls 1.407 where they score 0.652 alone), so a score is the one a
collection of those rows alone gives -- alice's memo went 9.87 -> 4.79
once bob wrote 200 holding the word -- 0.16 -> 0.24 ms for 2.5% of 100
000 rows; the browser module leaves the counting out.

**A line that would be read as less than it says is refused** (`rule`,
`one_collection`, `role_of`, `unquoted`, `Access::with`). Each of these
started the server in silence. `owner = "$jwt.sub"`, every template's habit,
compared the rows with the text left where the claim was replaced: alice's
row was stored with the owner `$1` and bob read and deleted it, and `!=` read
every row. `read,read(title)` let go of the list and showed every field, as
`update(amount),write` changed every one: which was meant is not for the
server to guess, as it is not of `append-only` beside a grant of `update`,
and two lines still widen each other. `ledger,docs append-only`, `"ledger"
append-only`, `ledger: append-only`, `ledger* append-only` and
`public.ledger append-only` were each one collection of that name, so the
ledgers' rows were changed and deleted. A line's collection is a name's
letters, digits, `_` and `-`, as a declared schema makes one, or `*` alone,
which reaches one FennecQL made with another character in quotes too; told
apart by what a list or a pattern is written with, the next spelling would
have held nothing in silence. `docs read for admin,editor` was one role of
that name, which no token holds, and granted nobody anything: a role written
with a comma, a `;`, a `|` or a quote, or as `*`, is refused outside double
quotes. And behind a byte order mark, which few editors show and some on
Windows write, the first line's collection began with the mark, an
`append-only` there holding nothing (the hooks file refused one already).
All stop the start, naming the line and what to write. What the start cannot
refuse, a policy being read before the collections are made, the log says
once they are looked for (`calls::log_unheld`, as of a `call` line naming no
statement: at the start, as a tenant opens or its schema lands): an
`append-only` line whose collection the database does not hold, since
`ledgr append-only` left the ledger open to every `set` and `del`. A node
says each once a tenant (`Access::unsaid`): a tenant closed idle opens at its
next request, and said at every open, one typo filled the node's log.

**A rule's list of numbers is read as written** (`parse_exact` in `rule`,
`over`). A statement's text is read the quick way, a list of numbers a
vector's `f32`s, and again as written where a field that is no vector is
handed one (`fennec_ql::parse_for`), which a policy, read before any
collection is made, cannot ask. Read the quick way, `distance(loc, [13, 38])
<= 1000`, `tags = [1, 2]` and `[1, 3] has level` each started the server, and
every read and write held to the rule was refused, under 0.2.0 and 1.0.0-rc.1
alike. As written, a list beside a vector field is the `f32`s it writes
wherever the rule is asked: the engine reads one so where it binds a filter
(`value::compared_vector`), and over a row written or masked, where a rule is
worked out by `eval`, `over` does, since a vector is equal to no list and
`vec != [0, 0]` would let in the rows it keeps out.

**A field no collection has is no `null` to a write** (`access::read`). A
row about to be written is asked a rule's fields by name, and one the row
left out was `null` -- a declared field's answer -- whether or not its
collection had it. So a rule that denies failed open where its field was
misspelt: `notes insert where ownr != 'ann'`, `where lockd is null` and `not
(ownr = 'ann')` let in each row they were to keep out, where a read under the
same rule was 404 at the first row it reached. A write is 404 there too now,
naming the field, as a path into a field that is no json is the read's 400.
The schema is asked only where the document holds no value there, so a write
whose row holds what its rule reads costs what it did.

A rule that cannot answer admits nothing, and keeps out nothing another
admits (`Unanswered`). `* insert where tenant = $jwt.tid` beside `events
insert where kind = "click"` refused every event, whose collection has no
`tenant`, or took it where the lines stood the other way round. The first
such error is the write's refusal where no rule admits the row, so a field
misspelt is still told of.

**A path a rule fixes is filled in where it is left out, and never written
over** (`pinned`, `gives`). `notes write where owner = $jwt.sub` gives a
document that leaves out `owner` the caller's, and one naming bob is refused.
Under `meta.owner = $jwt.sub` the document was asked for a field of that
name, which none has, and `meta: {owner: "bob"}` was stored as alice's and
answered 200, under 0.2.0 and 1.0.0-rc.1. It is asked at the path now, in the
object it gives: another's is 403, and only what a call makes, not known
before it runs, still takes the path.

**A claim names someone or is not there** (`usable`). A rule naming a
claim the token lacked did not apply, but one the token held as `null` was
bound as it came: `owner = $jwt.sub` became `owner = null`, which
FennecQL's `=` holds of a null (`compare`), so a token an app minted with
`"sub": null` for an anonymous user read, `set` and deleted every row with
no owner -- every row written before `alter collection notes add field
owner text` -- through `/query`, REST, `/batch`, a subscription and MCP,
reached another collection's rows through a rule's inner `get`, took a
transition's update, and inserted rows pinned `owner: null` that `WITH
CHECK` passed. A `null` in a list claim read the rows `room in [...]`
found with no room, and `""` the rows an app stored with no owner as
`""`. Such a claim is now one the token lacks: `null`, `""`, an object, a
list where the rule reads one value, or a list holding any of those -- a
rule reads a list in an `in`'s list and as the list `has` looks in alone
(`Rule::lists`, from `read_alone`), and `[]` is a list of none there. The
rule naming it does not apply. Rules only grant, as PostgreSQL's
permissive policies do, and the stricter judgement of field lists and
transitions (`Scope::overwrites`) weighs only the rules that apply, among
which rules with no field list still widen each other, so a rule left out
grants nothing of its own. It can still take away from another rule that
reads its collection: an inner `get` is held to the token's rules there,
so where those are left out its list is empty, and `author not in (get
bans select author)` beside `bans read where viewer = $jwt.sub` admits
every post to a token without `sub` -- as it did to one lacking the claim
before, nothing new, but a deny list is written to fail closed: name the
claim in the rule whose `not in` it is (`author not in (get bans select
author where viewer = $jwt.sub)`), so that a token without it has no rule
there at all, and give the token a rule reading `bans`, or the list is
empty whatever it holds; an allow list (`in`) fails closed either way.
Refusing the token (401) was the other way, not taken: an anonymous
user's token reads `board read` as one without `sub` does. Neither was
leaving the bad values out of a list: a shorter list admits more under
`not in`. A number and a bool stay values: `=` and `in` never take one
kind for another (`cmp_value` is not `Equal` across kinds), so `"sub": 7`
matches no text owner. The tenant claim is the one whose absence widens
(`--jwt-unbound-tenants`): held as `null`, `""` or a value naming no
tenant it reached every tenant there, and reaches none now. A `sub` of
`""` kept its Idempotency-Keys under the server token's own, whose answer
it was replayed: it is no subject (400). A policy's own `$<n>` stood for
whichever claim the rewrite to parameters numbered so -- `d = $3` after
three claims for the third, after fewer for none, which panicked every
request under the rule -- and is refused at startup wherever it stands.
`tests/claim_values.rs`, MCP's
`a_null_subject_s_agent_reads_and_writes_no_ones_rows` and
`tests/tenants.rs`'s unbound case fail without it. Binding a token's
rules (`Access::scope`, every request) went 329 -> 339 ns for `owner =
$jwt.sub`, 1 091 -> 1 122 for two rules and 2 619 -> 2 636 for a list of
50 rooms (medians of 15 runs in turns); `make policy-bench`'s plain side
over the server token's was +2.2-4.4 us a `set`, +2.5-4.4 a row and
+2.5-4.7 a page on main, +2.2-4.6, +2.5-3.9 and +2.7-4.8 with it (six
runs each in turns, the machine loaded: the spread is the load's).

**A rule is its `where`** (`rule`). A policy line's filter is parsed as
the statement `get _ where <filter>` would be, and the rule kept its
`where` alone: a clause after it -- `limit`, `order`, `match`, a list,
`group ... having` -- parsed and was dropped, so `posts read where a = 1
match body "x"` granted every row of `a = 1`, wider than written, and an
inner `get` in a `having` there read a collection no check at startup saw,
`_users` among them. Since #623 anything after the `where` but the role is
refused at startup, naming the line
(`an_inner_get_inside_a_value_is_refused_at_startup`): the select parsed
must be `get _` and its filter, nothing else set.

**A subject is a string** (`Access::scope`, `Scope::sub_not_text`). RFC
7519 makes `sub` a StringOrURI, and a text that is not empty alone names a
token's subject: the owner of its Idempotency-Keys (`idempotent::key`),
whom `--request-rate` and `--call-rate` count (`rate::keyed`, beside its
issuer), whose MCP calls `--mcp-calls-per-sec` counts, and `/_whoami`'s
`sub`. A number is not made one by its digits: `42`, `42.0` and `4.2e1`
are one number and three texts, and an issuer writing ids past 2^53 as JSON
numbers -- JavaScript's -- hands two accounts one, so keys and counts kept
by a number's text would part one user or join two. A token whose `sub` is
a number, a bool, a list or an object is taken as before, and names no
subject: its rules read the claim as it holds it (`owner = $jwt.sub` is
`owner = 42`, matching no owner stored as the text `"42"`), it is counted
with every token of its issuer naming none, and its Idempotency-Key is
refused (400). That refusal said what a token with no `sub` at all is
told, "needs a token with a subject (`sub`)", and sent vulpes, whose
tokens carried its numeric account ids in `sub`, looking for a claim its
tokens had; it now names the claim and says it must be a string, with a
numeric id's spelling, `"42"` (`idempotent::SUB_NOT_TEXT`). The claims are
asked on that refusal alone, so a request pays nothing for it. Refusing
such a token (401) was not taken: its rules bind the number and serve it
today wherever nothing needs a subject, and turning it away would refuse
working apps for a claim's spelling. vulpes now mints the account as its
decimal text in `sub` and the number in a claim of its own (`user`), which
its rules compare with the number fields.

**A comparison with a claim holds the other side to the claim's kind**
(`Kind`, `kind_held`, `listed_held`, `claims_held`). Values of two kinds
order by kind (`cmp_value`'s type rank), every bool below every number and
every number below every text, so `level <= $jwt.clearance` given the text
`"top"` read every row of an `int` level, and `name >= $jwt.from` given `5`
every name; and none is equal to one of another, so `level != $jwt.no` and
`level not in $jwt.hidden` given texts read every row there is, those they
deny among them. The scope is bound per token with no schema at hand, and a
`compare` ordering nothing across kinds would part the scan from
`@sorted`'s ranges, so `bind_held` ANDs in the edges of the claim's kind,
past which every other kind ranks: `> true` and `< ""` for a number, `>= ""`
and `<` the byte `0xFF` for a text (above every text, whose UTF-8 never holds
it, and below every kind ranked above texts, bytes ranking with them; a
vector literal, the next kind, is refused beside a json field), `<= true` for
a bool, below which a `null` alone ranks. A value of another kind is then
neither below the claim nor above it, and no other value than it. An order
lets the kinds on one side through and is held on that side; a `!=`, and
under a `not` an `=`, an `in` or a list claim's `has`, lets both through and
is held on both, a list to each kind it holds. `=`, `in` and `has` find their
own alone and ask nothing more. Polarity: ANDed in under a `not`, the guard
became an `or` -- `not (score > $jwt.max)` admitted every text and list over a json
field, which the bare comparison left out -- so under an odd number of `not`s
it is `cmp or <of another kind>`, which the `not` turns into `not cmp and not
<of another kind>` (`bind_held`, `Kind::under`, `Kind::over`). A row with no
value is of no kind, passes no edge and answers as the rule written out, as
the server token's `not (level > 5)` admits it (#415's review: a guard
negated whole held those rows out). A `!=` over a call, `lower(state) !=
$jwt.state`, is left as it is written: the call would be worked out three
times a row. So is what a row's own list or text is asked, `not (blocked has
$jwt.uid)` and `not (name ~ $jwt.uid)`: no comparison tells of what kind a
list's values are, and over a `[int]` the claim `"7"` keeps no row out, as in
0.2.0, which the page says. An inner `get`'s filter stands where its `in`
does, so under `not ... in` a row of another kind is in its list and held
out -- and the read rules of the collection an inner `get` reads, ANDed into it
(`Scope::held`), are bound for where it stands too: `hold` takes the rules
bound for an odd number of `not`s under `not ... in`, which a token whose
policy has an inner `get` gets beside the others at `scope`. Bound only for
a place standing alone, `posts read where author not in (get bans select
author)` under `bans read where severity >= $jwt.min` shrank its list by
the ban of a `"high"` severity and read that author's post, which main held
out. Counting the `not`s holds only where nothing else negates the
`get`, so a rule's inner `get` stands under `and`, `or` and `not` alone
(`inner_gets`): a value has no `not` to count, and `messages read where
(room in (get bans select room)) = false` -- a deny list spelled without
one -- bound `bans read where sev >= $jwt.min` as an allow list's, the ban
of `"high"` left its list, and a token whose `min` is 3 read that room's
messages, `[three, two]` where `not (room in (get bans select room))`
answers `[three]` (`!= true`, `coalesce(...) = false` and `case when ...
then false else true end` alike; v0.2.0, the first release binding by the
`not`s -- v0.1.11 and v0.1.12 bound a rule one way wherever it stood). An
inner `get` anywhere else -- a comparison, `is null`, an `in`'s list or
left side, arithmetic, a call's argument, a `case` -- is refused at
startup, naming the line, and so is one anywhere in an inner `get` but its
`where`, which no list is answered from: the engine answers a `where`'s
alone, and one in `having` or a computed column failed every statement of
its token (`eval`, 400), its collection read by no check at startup. A
deny list is written `not (... in (get ...))`
(`an_inner_get_inside_a_value_is_refused_at_startup`). Reading `= false`
and `!= true` as a `not` was the other way, not taken: a value has no
polarity in general -- `case`, `coalesce`, a comparison with a field -- and
a rule read two ways is one more way for them to part. A comparison is
held only where it is a condition, under `and`, `or`
and `not`, so one used as a value -- `(level <= $jwt.c) = false`, a
`case`'s condition -- is refused at startup, and so is a claim inside a call
or arithmetic, whose result's kind no rule can know until it runs:
`least(level, "top")` is the level (every number ranking below every text),
so `least(level, $jwt.c) = level` admitted every row, and `lower(5)` hands
the comparison whatever it hands. SQL's `like` and `ilike` are calls in the
tree (`not like` a `not` over one) but compare in no order, so a bare claim
as the pattern or the escape is taken -- refused, `path like $jwt.home` no
longer started, naming a call the policy never wrote -- and one as the text
matched, or inside a call there, is not. Folding a call over claims alone
at bind was the other way, not taken: the functions are the database's,
plugins among them, and a mixed one (`least(level, ...)`) would be refused
anyway. Times: a text claim that reads as a time is a time's kind too, as
`cmp_read` compares a time with a text by reading it, so its lower edge
must take a time from year 0 (`"0000-01-01"`) as well as every text --
with `""` alone no time passed, `at <= $jwt.until` given
`"2026-07-01T00:00:00Z"` matching nothing, and with `"0000-01-01"` alone a
text field's `""`, `"-1"` and `"0.9"` were held out of `day <=
"2026-01-01"`. An int and a time order alike against every value but a
text that reads as a time, so no edge ANDed in says both, and the scope
holds no schema to choose by: the edge is `other >= "" or other >=
"0000-01-01"`, which the engine reads as the side the field's declared type
does (`engine::edges`, indexes.md) -- the second for a `timestamp` field, the
first for any other, json among them, whose times are their ISO texts -- so
an ordered index says it as a key. A time field's values before year 0 are
held out of such a rule; a text that reads as no time leaves a time field
nothing. A typed field's edges are true of every value it holds or of none:
`@sorted`'s range and an index over several fields take one as no bound or
none (`SortedIndex::by_kind`, indexes.md), so the range stays exact, and no
row is asked one a type answers (below): without it a scoped count over 20
001 of 200 000 rows went 44 us -> 790 us in process, 216 us -> 1 ms over
HTTP; with it the rule costs +0.35 us a read over main's, what any second
comparison costs (`level > -1` the same), and a `get` no longer copies its
rules' filter a second time to see that there was one (`Scope::filtered`),
which the rewrite had paid with every rule (`make policy-bench
ARGS=ranges`, three runs in turns). Over `(team, level) @sorted`, `team =
$jwt.team and level <= $jwt.c` read every row of its span until the index
over several fields took the verdict too: a count over 5 000 of 200 000
rows 285 us against the server token's 0.85, 1.3 us after; a page of 20
+1.9 us -> +0.55 (three runs in turns, load 2.1 on 8 cores).
`tests/ordered_claims.rs` holds it: the review of #408's wrapped claims, ISO
claims, json, `nocase` and collated indexes against a scan, plans, counts,
`not`s, rows with no value, `like` patterns, text fields under a time
claim, indexes over several fields and deny lists.

**A value the rule writes is held as a claim of its kind is, in an order**
(`hold_written`, `kind_held`). Claims alone were, and a policy's own text
failed open: `docs read,delete where level <= '3'` over an int read and
deleted every row, `insert where level <= '3'` let in a level of 99, `tier >=
5` read every text, and `at < '2021'`, a year alone being no time, every time.
A number in quotes is a habit and a year alone how people write a date, where
the same texts in a claim gave no row. A literal meets the edges of its own
kind now, under a `not` too, so over a field declared of another kind it gives
none, and beside one of its own what it gave. Four are left as written. Two
literals, whose order is no row's. A number beside a `distance`, `cosine`,
`l2`, `dot` or `len`, which is a number whatever the row holds (`measured`) and
which an index over the point answers alone, where the edge would work the
distance out again. An order inside a value, `(level <= '3') = false`, which
has no polarity to hold it by (above): there a claim is refused at startup and
a literal is not, since `case when level > 3 then ...` is a rule whose kinds
agree more often than not, and what a policy means by it cannot be told until
a collection says what `level` is. And a denial, `level != '3'` or `level not
in ('3')`, which over an int denies nothing, as in 0.2.0: `status !=
'draft'` is what such a rule nearly always says, and held on both sides, as a
claim's is, each is a dozen allocations of every request that asks it. A
claim's kind comes with each token, and nothing can tell of it; the rule's own
is one text for every token, and the log tells of it.

The log names each field a rule compares with a value of another kind, its
line, both kinds and which rows the condition then lets through -- none, all,
or only those without the field -- once a collection says what the field is
(`miskinded`, beside the lines above).
`a_rule_s_own_value_is_held_as_a_claim_is` holds eight values against seven
declared types, each comparison, each side and a `not`, to the plain
comparison where the kinds agree and to nothing where they do not, and the
log's words to the same table (`alike`). One thing passes beside a text, a
claim or the rule's own: a list of numbers from 0 to 255, which a comparison
reads as bytes and bytes rank with texts (`tags > 'a'` over `[1, 2]`), the one
shape a list has no edge for.

**A rule costs what it asks, and a request the rules it asks.** The policy's
own values are held once, as the policy is read, as they stand and as they are
under a `not` (`Rule::held`), and a rule that names no claim shares its filter
with every request (`Held::Policy`). A token's claims are bound into a rule by
the first that asks it (`Held::Claims`), once a request: a token is made anew
for each, which reads a collection or two of those its rules name, and bound as
it was made a policy of seven rules cost each request all seven, one `!=` held
to its claim's kind 4 400 instructions of whatever was read. And an edge a
field's declared type answers is asked of no row: the engine reads it away
where it binds and plans the filter (`engine::edges`, indexes.md). Asked of
each, it was 227 instructions a row, as beside a claim it had been since
v0.1.11.

| Instructions | main | each edge asked | now |
|---|---|---|---|
| 1 000 rows as JSON, `level <= 5000` | 8.51 M | 8.72 M | 8.48 M |
| the same, `level <= $jwt.c` | 8.73 M | 8.73 M | 8.49 M |
| the same, `at < '2099-01-01'` | 8.63 M | 8.82 M | 8.79 M |
| a count of the 1 000, `level <= 5000` | 638 k | 864 k | 617 k |
| the same, `level <= $jwt.c` | 861 k | 861 k | 618 k |
| the same, `at < '2099-01-01'` | 761 k | 954 k | 925 k |
| the same, `at < $jwt.t` | 950 k | 950 k | 930 k |
| a row by id, `owner = $jwt.sub` | 69.8 k | 69.7 k | 52.3 k |
| the same, `level <= 5000` | 71.1 k | 71.0 k | 49.9 k |
| the same, `at < '2099-01-01'` | 73.1 k | 87.9 k | 58.1 k |
| the same, `level != $jwt.no` | 63.7 k | 64.0 k | 55.9 k |
| a `set` by id, `owner = $jwt.sub` | 80.1 k | 80.3 k | 62.9 k |
| an insert under it | 61.6 k | 61.8 k | 43.6 k |

In process through `handle`, as macOS counts them, the median of five runs of
each build in turns, an Apple M1, under a policy of seven rules by claims and
under the same with three by values. What the server's own token asks of a
thousand rows, a row by id or a `set` is what it was: single-stepped
(`tools/instr/trace.py`), a row by id takes 24 fewer of the server's own
instructions, and one with a second term beside the id 58 more, of 14 000.

A `Bound` is made for each rule a token has at every request, so what it
holds is asked of the heap each time: the policy's own collection, field
lists and text are shared (`Arc`), a filter with claims in it is a pointer
until it is bound, and the list has room for the policy's rules where they are
under four, not a `Vec`'s first four. By the gate's workloads, heap bytes and
allocations a request: a row by id under `t read` 2 000 in 49 on main and
1 423 in 47 now, a scoped `set` 4 130 in 138 and 3 839 in 122, a scoped insert
3 750 in 100 and 3 459 in 84. With the lists copied and the filters in place
it was 2 288, 4 318 and 3 938, and the gate failed all three.

What stays is a time's. `at < '2099-01-01'` keeps `at >= "0000-01-01"` beside
it, as a claim's did: to every comparison there is a time before year 0 is an
int, and passes no edge an int does not, so no type answers it, and it is 165
instructions a row, a fifth of a count and 2% of a row read out. By id the
rule was 14 800 more than main's, 10 800 of them the copy of the statement its
`or` was folded in, and its drop. It takes 8 300 beyond an int's now, where
main's takes 1 900, the reading of its text as a time as the filter is bound:
the edge's is read there too, a rule's text being a text until a field says
otherwise, and the rest is the nodes the edge adds to the statement.

**The rules are asked before the caller's terms, and a plan is the server
token's** (`access::and`, `Hook::before_upsert`, `Scope::rewrite_with`).
The engine binds an `and` as written (`Filter::bind` keeps `Test::And(a,
b)`), asks `a` first, stops at its first false and hands up its first error
(`Filter::test`, `eval`, `test_each`), which `/query` answers 400 with its
message. Every rule was ANDed in after the caller's `where`: `restrict`
built `and(filter, rule)` for a `get`, each `lookup` level, each inner
`get`, a facet's rest and a subscription's shape, `reaping` the `expired`
grant's the same, and a `set` or `del` its rules -- `returning`'s read
rules among them -- after its filter. So a term of the caller's that fails
ran over rows the rules hide: under `notes read,write where owner =
$jwt.sub`, alice's `get notes where id = $1 and 1 / (case when body >= $2
then 0 else 1 end) = 1` with `[17, "m"]` took bob's row 17 from the id
index and divided over it before `owner` was compared, answered 400 where
his body is past `"m"` and 200 `[]` where not, a binary search reading any
field of any row out of the two; an int past 64 bits and a float past its
range failed alike, and a `set`, a `del`, a `lookup` level, an inner `get`,
REST's `?where=`, a stream's seed and MCP's `query` all ran the same
filter. Field lists had closed it for a withheld field (`(showing_f and
term)`, *Field lists* below); a row's rules never were. Now every rule goes
first wherever a caller's terms meet one -- `and(rule, filter)` in
`restrict`, `reaping` and a write's rules, `returning`'s read rules beside
the write's, a rule's own inner `get` held to the read rules (`hold`) and
an inner `get`'s column guard (`fields`) -- and a held write, whose every
run is `handle` whole, and whose looks test the statement as `scoped()`
made it, takes the same order. An upsert's `else set` was the one place a
caller's expression met a row no filter found: the row holding a `@unique`
value its document holds, any row's, set by `set_row`, which worked the
values out over it (`updated`) before `before_write` and
`before_overwrite` judged it -- `put notes {email: "bob@x"} if absent else
set {n: 1 / (case when body >= "m" then 0 else 1 end)}` was 400 or 403 by
bob's body. The engine now hands the hooks that row first
(`Hook::before_upsert`, natively; the browser module registers none), and
`Check` asks it of the update rules (`Check::updatable`), the test
`before_overwrite` makes after it, where a `put` naming an id still meets
it alone. PostgreSQL orders a row security policy's quals before a query's
own for the same reason, letting a function through ahead of them only
where it is marked `LEAKPROOF`; nothing here is marked, so nothing goes
ahead. The plans are what they were but for a tie: `filter_candidates`
takes a strictly smaller set and keeps the first on a tie, so where the
rule's index and the caller's find as many rows, the rule's now answers,
the same rows read; ranges and indexes over several fields are taken by
the collection's order, not the filter's. `tests/ordered_claims.rs` holds a
scoped read's plan to the server token's with the claim written in, and
`tests/rules_first.rs` the answers: each form above, the upsert, REST, a
stream and MCP answer alike whichever side of the pivot bob's row is.
What the order costs is measured, not reasoned. A row both sides admit
pays both either way; a row the rule refuses no longer pays the caller's
terms; a row the caller's terms refuse pays the rule first, about 10 ns a
row in the engine. Over 100 000 rows of five owners, rules first, a scoped
count by a term matching one row of the rule's `owner` bucket went 712 ->
924 us, the rule asked again of each row its own bucket gave -- which the
engine no longer asks (indexes.md, *Bound filters*): 595 us now, against
main's 711, and every other read of the bucket faster too, a page of 20 711
-> 602 us; where the statement's own index gave the rows the rule refuses
four in five first, 8.6 -> 7.1 us, an `in` 20.7 -> 18.6. One shape paid: a
full scan under a rule no index answers that admits most rows, `published
= true or author = $jwt.sub` over posts nine in ten published, by a term of
the statement's matching few, the rule now asked of every row -- 3.74 ->
4.87 ms over 100 000 rows (+30%), 4.39 -> 4.99 for a term matching half,
3.68 -> 4.90 for a page of 20 (two runs in turns, load under 2; a third
over 2 left out). Asking a caller's plain comparison before the rule, as
PostgreSQL asks a `LEAKPROOF` operator, would take it back, but a
comparison that fails for what a row holds, a `like` over a json number or a
division by a field's zero, does at the first it reaches (indexes.md, *Bound
filters*), which
tells whether a hidden row got there; the rewrite holds no schema to tell
those apart (`scoped()`), so it writes the rules first, and the engine,
which binds with the schema, took the cost back (*The engine keeps the
order*, below). A rule an index answers -- an equality over an `@hash`
field, whose bucket the engine then reads -- had no such cost.

**The engine keeps the order** (`Filter::bind`, `Test::And`, `Chain`,
`Filter::without`, `answer_filter`). That the rules run first is the
engine's to keep as much as the rewrite's: `access::and` writes them
first, and a term then runs only over the rows the terms before it pass
while the engine binds an `and` as written (`Test::And(a, b)`), asks `a`
first and stops at its first false (`Filter::test`), tests the rows a
bucket gave without its equality but the other terms in their order
(`Filter::without`), and asks `@ttl`'s `alive` ahead of all of them. A
planner ordering terms by cost or selectivity, as PostgreSQL orders a
scan's quals, would move a caller's failing term ahead of the rules and
give the oracle back with every test of access passing, since none of
them reads the engine's order. So the access rule names fennec-core's
`Filter`, the root's index says access binds it, and fennec-core's *A
filter is bound to its collection once a query* says which terms may
move; `tests/and_terms.rs` holds them.

What may move is a term that cannot fail. The bound filter evaluates only
what it cannot bind (`Test::Eval`): a field or a path the schema does not
read, a parameter not sent or an `in $n` given no list, arithmetic over
constants (`n = 9223372036854775807 + 1`), a `like` pattern ending in its
escape, a point or a box that is none, a call, two fields compared. Every
other test compares a value the row holds with one bound once a query --
a known field, `id` or readable path against a literal or a sent `$n` of
any kind, `nocase`, a collation and `null` among them; an `in` list, and
`in $n` bound to one; `has`, `is null`, `~`; a `like()` pattern
`bind_pattern` takes; a geo call with a valid point or box -- and fails
over no row, so where it runs shows in the time a row takes and nowhere
else. `Chain` lays an `and`'s terms out (`Filter::new`,
`Filter::without`): of those before the first that may fail
(`Test::rank`), each single test first and then each `or`, each kind in
its order; from that one on, each where it was written. A term that may
fail is asked of the rows it was, after the same terms, and fails or not
as it did: the answers and the failures are the written filter's, which
`tests/and_terms.rs` holds each layout to (the filter under `not (not
...)`, which binds as it stands). The expression the planner reads is
untouched, so no index and no tie moves; a stream's look binds as
written, its kept sets paired with its lists in the order bound.

A term that cannot fail does not go ahead of every term that may, only
of those before the first: the term that may fail can be a rule's. A
rule may compare a call over a field (`lower(team) = $jwt.team`, which
`claims_held` takes, the claim outside the call) or arithmetic over
fields, and those fail over a row whose value they cannot take. A
caller's `body >= "m"` moved ahead of such a term would choose which
hidden rows reach it -- the oracle again, read through the rule.
`a_term_that_cannot_fail_stays_behind_one_that_may` holds `1 / (n - 3) >
0 and n != 3` failing as written, which a hoisted `n != 3` answers.

`@ttl`'s `alive` went in last (`answer_filter` ANDed `not (field <= now -
ttl)` after the filter, `changes_since` likewise, `changes_held` asked it
after the bound filter, and a stream's expiry step ANDed its window after
the shape), so a term failing by a field ran over a row past its time and
not yet swept that the rules admit, and told a token without the
`expired` grant what it held -- low, since the token could read the row
until it expired. It goes first now in all four (indexes.md, *@ttl*):
one comparison that cannot fail, of a field the filter reads, no
equality, `in` or range, so no plan moves. `tests/ttl.rs` holds a `get`,
a count, a `set`, a `del` and both change readers to it, and
`a_stream_s_shape_never_runs_over_a_row_long_past_its_time` a stream's
seed and step, its window most of the collection so the step scans.

What the layout took back, measured as the rest of this section was --
`Database::query` alone over 100 000 rows, medians of six runs taken in
turns, each the median of 15 rounds, the load under 2 on 8 cores; main's
engine with the rule last, then this branch's with the rules first,
before `Chain` and with it, in us a statement: the scan under `published =
true or author = $jwt.sub`, posts nine in ten published, counting by a
term matching one row 3 766 -> 4 818 -> 3 596, by one matching half 4 847
-> 5 773 -> 4 669, a page of 20 3 727 -> 4 841 -> 3 531 -- each below
main's, the rule's `or` asked only of the rows the term passes, as main
asked it. Over the rule's `owner` bucket of 20 000, a count by a term
matching one row 746 -> 654 -> 626 and by one matching half 996 -> 707 ->
719 (the runs of either branch fell at 600-650 and 700-750 alike), a page
of 20 30.9 -> 30.4 -> 30.4 and a count by `~` 1 498 -> 1 499 -> 1 494; the
statement's own bucket of 20 under the rule 5.72 -> 4.98 -> 5.03, and a
row by id beside it 4.21 -> 4.14 -> 4.17. A layout is made once a query.
The browser module lays its filters out too, though it holds no rules,
so that a filter is tested alike wherever it runs: 595 bytes of it,
written as two `and`s rather than a list of tests, which was 199 more.

A scoped `explain` ran through the same rewrite, and its plan counted what
an index chose before the rules held it: `filter: {index}, {n} rows`, the
full scan's `{tested} of {total}`, an index over several fields' and
`near`'s lines (`tests/access.rs` had alice's plan of `where owner = "bob"`
show bob's row count, asserting only that it was not empty); only
`match`'s line was held back (`Match::within`, text.md). Holding the counts
back would not do: which index a plan names is a comparison of two counts,
since the planner takes the smaller set, so under `owner = $jwt.sub` with
alice holding one note, `explain get notes where email = $1` named
`email`'s index exactly where no row held the address. So
`Scope::rewrite_with` refuses `Statement::Explain` (403, "`explain` is the
server token's: a plan counts rows this token's rules hide from it") once
it is held to the rules as its `get` would be -- a collection the token is
granted nothing on is missing (404) for its `explain` as for its `get`,
the server's own among them -- on every route, each through `scoped()`:
`/query`, `/batch` and MCP's `query`. Whatever runs as the server's token
(`Who::Full`) keeps it. A plan worked out over the token's rows alone was the other way, not
taken: a second planner, its choices still comparisons of what the rules
hide. A test needing a scoped statement's plan explains the statement as
`Scope::rewrite` leaves it, in process (`tests/ordered_claims.rs`,
`tests/access.rs`). The studio's plan tab and Grafana's Explain show the
refusal's message.

### What a tie of `near` tells

Rows of one vector are one node of the graph, numbered when the first of them
was written, by whomever, and a search leaves nodes at one distance in the order
of their numbers (`vector::nearest`, `search_layer`). So a token held to its own
rows that writes `[-1, 0]` and then `[1, 0]` and asks `near emb [0, 1]` is
answered the second first where a row it may not read held `[1, 0]` before
either: it learns one vector it guessed whole, which for an embedding is a text
guessed whole. A drawn search for what a withheld value tells found it (#1029,
two files alike but for that vector); `match`, `rerank`, `near` over
`@inverted` and an order by a distance put a tie by `id` and tell nothing. Left
for after 1.0: a tie by the lowest id among the rows the search may answer,
before its `limit`. A walk's heaps do not know those, a node's rows being asked
of `accept` past the walk, so it is no line's change; the order of a tie is
therefore no promise of 1.0's
([compatibility](../../site/content/docs/compatibility.html)), and
[the page](../../site/content/docs/http-access.html#near-ties) says what it tells.

### ES256, and the algorithms still refused

An `EC` key on P-256 verifies ES256 (`crypto::P256Key`,
`crypto/p256.rs`), RFC 7518's ECDSA with SHA-256, its signature the 64
bytes `R || S` and never DER. Before it a JWKS's EC keys were passed over:
a provider signing with one -- Supabase Auth's EC signing keys, the auth
recipes' table found -- could only be used by making it an RSA key, and a
file mixing the two kinds verified only the RSA key's tokens. Written
without a dependency, as `RsaKey` is: field elements and scalars are four
64-bit limbs in Montgomery form under one `Modulus` (p and n, its
constants worked out by `const fn` from the modulus alone), points are
Jacobian, and `u1·G + u2·Q` is Shamir's trick over an addition that asks
first whether its two points share an x -- a doubling or infinity, which
the formulas get wrong and the trick meets (`G + Q` is `2G` for Q = G and
infinity for Q = -G, both tried by signing in the module's tests). A key's
coordinates are 32 bytes each, below p and on the curve, or the file is
refused, as a short RSA key refuses it (a file whose malformed EC key
was passed over before no longer loads, and a reload keeps the keys read
last); r and s lie in [1, n), and R's x is reduced mod n before it is
compared. Nothing runs in constant time: a public key and a signature are
public. It is held to every case of Project Wycheproof's
`ecdsa_secp256r1_sha256_p1363_test.json` (262: 173 valid, 89 invalid, none
acceptable, committed with its licence in `fennec-http/tests/es256/`, the
nine groups giving their key in hex alone included -- they are the ones
whose R has an x past n), RFC 7515's A.3, and tokens node:crypto signed
(`tests/es256/tokens.mjs`) taken over HTTP and refused once changed.
Dropping the reduction of x, the doubling branch or the range check of r
and s each fails the vectors.

A check costs 145 us against RS256's 37 in the same run, a token's first
`scope` 149 against 42, one found in `verified` 0.35 (`make jwt-bench`,
Apple M1): a field multiplication is 21 ns, a doubling 0.21 us, an addition
0.33, and a verification 256 doublings, some 192 additions and two
inversions of 6 us each. A window method, additions with an affine point
or a reduction using p's special form would take a share of that off, each
at the price of code a reader has to take on trust, and `verified` already
makes it once a token on each server: a client sends one token for its
lifetime, and only a server with more than 4 096 live tokens -- a shard
emptied as it fills -- checks one again. It made fennec-server's code and
constants 10.2 KB larger (`__TEXT` 4 289 588 -> 4 299 816 bytes), the file
16.5 KB, Mach-O's 16 KiB pages rounding it.

Still refused, with `only HS256, RS256 and ES256 tokens are accepted`:
EdDSA, which is a second curve (2^255 - 19) and SHA-512, neither here; PS256,
whose RSA is `RsaKey`'s but whose padding is MGF1's; and RS384, RS512,
ES384 and ES512, which need SHA-384 or SHA-512, and the last two P-384's
and P-521's fields besides. OpenID Connect makes RS256 the algorithm every
provider must offer, and the providers whose keys a server is likely to
read sign with RS256 or ES256; each other one is added when a provider a
user meets signs with nothing else, held to its own vectors as these are.

### A header naming `crit`

RFC 7515 4.1.11 has a JWS's `crit` list the header parameters that are
extensions its reader must understand, and a reader that does not
understand one refuse the token. This server understands none, so a token
whose header has a `crit` member is refused, whatever it holds -- a list
of extensions, of registered names, an empty list (which the RFC forbids),
a string, `null` -- 401 with `the token's header names crit: this server
understands no extension` (`Access::check`). Read past, the one extension
in use, RFC 7797's `"b64": false`, would have the signature cover the
payload as its bytes, where the server reads it as base64url: the issuer
signed one thing and the server took another. No provider this server
names on the auth page puts `crit` in an access token.

It is asked right after `alg`, before the signature, as `alg` is: the
refusal says nothing of the keys or the demands a server was given, and a
token no key signed is refused for it as soon. It costs a look along the
header's members, two to four in a token, on a token's first check alone
(a token kept among those verified is not read again). `make jwt-bench`'s
program, built from the base and from the change in one worktree and run
in turns four times at a load near 2.7 on an Apple M1, the median of the
runs' medians: a first HS256 check 2.71 us before and after, where the
look would show most; RS256 39.15 and 39.29, ES256 131.79 and 132.60,
while their signatures alone, code the change does not touch, moved by as
much (ES256's 129.95 and 129.73) -- the binary's layout, not the look.
fennec-server's `__text` grew 192 bytes, its file not at all.
Held by `a_token_whose_header_names_crit_is_refused` (HS256, each spelling)
and `tests/es256.rs`'s `a_token_naming_crit_is_refused_whatever_signed_it`
(ES256 and RS256 tokens node:crypto signed with `crit`, and the same keys'
tokens without it taken), and over HTTP by
`a_server_takes_es256_tokens_and_refuses_them_changed`; the `jwt` fuzz
target asserts that no token it takes has one. Refusing tokens after 1.0
would narrow a frozen surface, so it landed before.

## Field lists

**A read rule may name the fields it shows, and a field it withholds is
held out of what a statement does, not only of its rows**
(`fennec-http/src/access/fields.rs`). `read(pickup, run_at)` grants the
rows its filter admits with those fields and `id`
(`Rule::read_fields`); a row shows the union of the fields of the read
rules admitting it, the rest `null` (`Scope::shown`, asked of each row
over its own columns -- the fields the rules read appended to the list
where it leaves them out, `Level::added`, and taken off after), in
`/query`, `/batch`, REST, each `lookup` level by its own collection's
rules, `returning`, a stream's seed and changes and the MCP tools. A field
no rule grants is not there: dropped from `select *`, from `describe`,
`/collections`, `/_schema` and MCP `schema` (`Scope::shown_schema`), and
refused by name (403) as a name the collection lacks is, so a name tried
says nothing -- a SQL join's `x.*` too, whose names the engine checks for
a clash before the levels are masked: `hold` hands it what each level
shows (`Flat::shown`), where `s.place as code` beside `x.*` was refused as
two columns named `code` and `as nosuch` answered; and every other name a
join writes, which the engine holds to its tables' fields (`Flat::names`),
is held here first -- a LEFT JOIN's `on` term the reading leaves out was
answered naming a withheld field and refused naming a missing one -- with
the engine's refusal of a name written with no table naming no other
table's field. Every table a join names is held to the read rules
(`Scope::select`, refused as a collection the token is granted nothing on
does not exist), whether its reading reads it or not: a LEFT JOIN whose
`on` term the reading leaves out made no inner `get` for the rules to
reach, and the engine's check of the join's names told a token holding
`stops read` alone that `orders` has a `dropoff` and no `nosuch` -- 200
against 400 -- where a plain join of `orders` was 404, as for a table no
database holds. A scoped token's join keeps its list alone (`Flat::probe`
cleared): the probe the engine reads past the list's 100 000 values hangs
a level off the rows that the token's masks, made for the list's one
level, would not reach, so such a join is refused past them. Masking alone leaked the field through everything else a
statement does with it: `where dropoff = $1` answered the order going
there, `order dropoff` sorted the doors, `{n: dropoff}` wrote one into a
field the token reads, `1 / n` failed with an error naming the division.
So `fields::hold` and `fields::write` run before the rules are ANDed in:
each `where` term reading a field a row may not show becomes
`(showing_f and term)`, `showing_f` the `or` of the filters of the rules
granting it (`View::guard`) -- false, under any `not`, wherever the row
does not show it, and never worked out there since `and` stops at the
first false (the bound `Filter` and `eval` alike) -- in a `get`, a `set`,
a `del`, a `lookup` level, a facet's rest and an inner `get`, whose column
is listed from the rows showing it; `order`, `group`, `having`, `facet`,
an aggregate, `match`, `near`, `rerank`, a highlight, a `lookup` key (both
sides) and a `set`'s or upsert's values are refused (403, naming the
field) unless every row they reach shows it (`View::open`): every read
rule grants it, or one granting it has no filter or one whose `and` terms
are each an `and` term of the statement's own `where`, parameters bound
(`Reach::holds`, structural: a courier's `where courier = $1` is their
rule's `courier = $jwt.sub`) -- nothing finer is proved. The terms are the
policy's: what holds a comparison in one to its value's kind (`kind_held`),
which no caller knows to write, is left out of the match (`as_written`).

**Two files that differ only in what a token is not shown answer it alike**:
the status, the rows and their order, the counts, the tag, the words of a
refusal. Every rule below is for that, and
`drawn_statements_tell_nothing_of_what_a_token_is_not_shown` asks it of two
such nodes, by 900 statements over columns that are called as fields are. Told
all the same: that a `@unique` value or an id is taken; how many writes landed
(`Fennec-Seq`, [above](#scoped-tokens)); time; which rows a rule's own filter
admits, whatever field it reads; a field every read rule grants, to an update
rule that reaches rows no read rule does (below); a field's kind, to a token
granted `insert` whose value does not fit it; and the kind of what stands on
the way of a path a `set` writes, to one that may change the `json` field on a
row that withholds it (`update(meta)` beside `read(title)`): refusing it would
refuse a write the policy grants, and PostgreSQL 17 asks no `SELECT` for `SET
meta['k']['z'] = ..` either, and names the scalar in its way.

**An `order` key is held as the engine reads it** (`View::ordered`): a
field's, but over groups, where a key names a column of the list. Rows are put
in order by what each holds, and the engine looks a name up among the
collection's fields, `order fee` and an expression's `fee` alike, never among
the names the list gives what it works out. The rules took any name the list
had for the list's column and held it to what that column reads, so `get
orders select id, pickup as fee order fee` passed for an order by `pickup` and
answered the rows in the order of a `fee` the token may not read; `order case
when fee > 600 then 0 else 1 end limit 1` told on which side of 600 it stands,
and halving read an int to the unit in some twenty statements, over `/query`,
REST (`select=id,upper(pickup) as fee&order=fee`), SQL's `order by`, an inner
`get` and a list that folds (`max(pickup) as fee order fee + 0`), in 0.2.0 and
1.0.0-rc.1. An expression's names are fields, refused as a field withheld is.
A bare key naming the list's column is the column now, before the rules see it
(`Select::order_by_items`, [fennecql.md](fennecql.md#read-as-it-says)), and is
held to what it reads.

**A rule is asked of a row's fields, never of a column that has a field's
name** (`View::answer`). The mask asks the rules' filters of the answered
row's own columns, and looked a rule's field up among them by a name the list
may give to anything. Under `notes read(title)` beside `notes read(title,
secret) where owner = $jwt.sub`, `select 'u1' as owner, secret from notes`
answered every note's `secret` -- in FennecQL's order, over a JOIN, over REST
(`select=upper(title) as owner,secret`), and by an object where the rule reads
a path (`{o: 'u1'} as meta` under `meta.o = $jwt.sub`) -- in 0.2.0 and
1.0.0-rc.1; and `select title as owner, secret` withheld the token's own. A
field whose name the list gives away comes in a column of its own now, worked
out under a name no statement can write (`.owner`: an alias holds no dot), and
is taken off after with the rest of `Level::added`. Refusing the name instead
refuses `title as owner`, which reads nothing withheld, for what a policy
happens to read. Which columns a list makes is told as the engine reads it, a
highlight by its label and then a computed column by its name, each once
(`Made`), so that a field called `highlight(title)` beside that highlight,
which was shown as the highlight, is withheld as any is. An inner `get`'s one
column was held by its name too: `in (get notes select title as secret)` left
out the title of each row that shows no `secret`, and `as x` was refused as a
field nobody has.

**Over groups a name is the column's only where the engine reads the column**
(`View::folded`). A `group` and a `having` passed over any name the list had,
wherever it stood. The engine reads a key that is a column's whole name as
that column and any other off the row, and a name a `having` writes by itself
as a key's or a column's, but one inside an aggregate as the rows' field. So
`select id, count(*) as secret from notes group by id having max(secret) > 30`
told a withheld int to the unit by halving, `count(*) as secret, title group
title, secret + 0` how many notes of a title hold one value, and `count(*) as
meta group meta.o` answered a row for each value of a withheld path, at a
`lookup` level and over REST too, in 0.2.0 and 1.0.0-rc.1. What is read of the
rows is told by the functions the run reads it by, `group_keys` and
`having_folds` (fennec-core's `query.rs`), rather than by a reading of the
rules' own: three such readings had come apart from the engine's.

**A statement's own inner `get`s are held before a rule's stands beside them**
(`Scope::select`), wherever they stand (`Scope::inner_held`). A `where` over a
field some rows withhold takes the filter of the rule that shows it, which may
read another collection by fields the token is shown nowhere: the policy's
own, held once a token. Held again as the caller's, it refused `get kids where
note = 1` for a field of `teams` the statement does not name, by every route
that holds a statement before the lock, its rules unanswered yet -- `/query`,
`/batch`, MCP -- where REST answered it, in 0.2.0 and 1.0.0-rc.1. And the
engine answers no inner `get` in a list, a key, a `having` or a `set`'s value,
refusing it at the first row that comes to it, but asks the kinds it compares
before, of the statement as it was sent: `n in (get pay select n) as c` told a
token granted nothing on `pay` that it is there and what its field holds.
Those are held to the rules too now, a collection a token is granted nothing
on missing there as anywhere.

**A `set` is no guess at what its row withholds** (`Scope::guesses`,
`Scope::unread`). A write over a row is judged by the fields that differ, so
under `notes read(title)` and `notes update(title)` beside `notes read,update
where owner = $jwt.sub`, `set notes {owner: 'bob'} where id = 2` was 200 where
the note was bob's and 403 where it was not, in 0.2.0 and 1.0.0-rc.1 -- a name
or a PIN by a request a guess, nothing written to show for it. A field the
statement names that its row withholds is judged as one that differs, whatever
the row holds; over a row that shows it, a value it holds changes nothing, as
before. And a path is written into what stands there: `set notes {meta.k.x:
1}` was refused by the engine, "`meta.k` holds int, not an object", before any
rule was asked. The engine hands a hook the row of a `set` that writes a path
before it works its values out (`Hook::before_path`; an upsert's was handed
over already, `before_upsert`), and a field the row withholds and no rule lets
the token change there is refused whatever it holds.

**What a rule's inner `get` lists is held by no `where`** (`View::holdable`).
A rule whose filter reads another collection is, once that is read, the `in`
list it came to. REST holds a read under the lock that answered the rules, so
under `notes read(title, secret) where owner in (get teams select who where
flag)`, `GET /notes?select=max(secret)&owner=in.(zed)` was 200 where the list
was `['zed']` and 403 where it was not, in 0.2.0 and 1.0.0-rc.1: a list the
token is shown nowhere, confirmed by a guess. No such rule is taken for one
the `where` holds, by any route: `/query` never took one, holding a statement
first with its rules unanswered. The rule's own `get`, written out in the
`where` word for word, is not taken for it either, and the refusal says so
where it said to write it.

A level let read a field so is then held to the rows that show it, ahead of
every term of its `where` (`View::narrow`): the one rule's terms, each asked
once, where the `where` holds them all, else the `or` of the rules granting
the field, since whether the one admits a row the other shows is no answer of
this token's. The `where` alone did not hold it there. Its term over a field
the row does not show is `(showing_f and term)`, false of the row, and so true
of it under the rule's own `not`, where the rule filters by a field another
grants on some rows: beside `pay read(name, seen)`, `pay read(amount) where
dept not in ("board")` and `pay read(dept) where owner = $jwt.sub`, `select
max(amount)` with `where dept not in ("board")` answered the board's in 0.2.0
and 1.0.0-rc.1, an `order amount` named its row and a `set`, under `pay
update(seen)`, copied it into a field the token reads. Two more went the same
way, each in 0.2.0 too: a term that fails, written ahead of the rule's, ran
over the rows kept out and told their values by failing, and a `match` over a
field some rows withhold was scored over every row's words. And a disjunctive
facet reaches the rows of its own filter, the `where` less its conditions on
the facet's field: up to 1.0.0-rc.1 the whole `where` was asked, so under
`read(dept) where dept = $jwt.dept` a `get staff where dept = "ops" facet
dept disjunctive` passed for a read of one's own department and answered
every department's name and count
(`a_disjunctive_facet_counts_the_rows_that_show_it`). The text of a `match`
beside one is asked of the facet's rows too: held to the `where` alone, under
`read(title, state, body) where state = 'open'`, `where state = 'open' match
body 'red' facet state disjunctive` counted the posts of every other state
whose withheld `body` holds the word, in 0.2.0 and 1.0.0-rc.1
(`a_disjunctive_facet_beside_a_match_counts_no_hidden_word`). A computed column
over one is `case when showing_f then <it> end`, null and never worked out
where hidden. Writes reach the rows they reached: a field every read rule
grants is as exposed to an update rule wider than the read rules as every
field was before field lists. A stream keeps a digest of each row as sent
(`sse::Seen`) and sends no row a write left showing the same, which would
tell it when a hidden field changed, as the scoped poll's content tag
keeps it from a poll. PostgreSQL's column privileges are a role's, the
same on every row, and refuse a statement naming the column, `SELECT *`
included; a per-row column is a view of `CASE WHEN` columns, whose
`WHERE` reads `NULL` where this reads false. A token none of whose rules
name fields takes the path it took (`Scope::fielded`, one bool a
statement, its mask `None`, its plain `get`s through `query_json`): in
eight ABBA turns against main a scoped `set` in process took 1 988 ns
against 1 981, over HTTP 26.9-27.2 us against 26.8-27.1, and `make
requests-bench` stayed at 0.022 ms a row by id either way. The mask goes
out beside the statement (`rewrite_with`'s out-parameter): returned in a
pair, the kilobyte `Statement` was copied twice more, 1 990 -> 2 060 ns.
One whose rules do name fields pays its rules over each row answered:
a row by id 2.12 -> 2.75 us in process and a page of twenty 12.6 -> 15.1
(0.13 us a row), over HTTP 26.0 -> 28.0 and 34.4 -> 39.5 us, the rest of
that the stored-bytes path a masked `get` gives up. Each attack is
a test of `tests/fields.rs` (and `mcp.rs`), every one failing with its
part of the holding taken out. Native only: the browser module is the
same to the byte.

**A list of many names is no work for a thread.** A statement of 500 KB names
30 000 columns, keys or terms, and any token may send one. Each was looked for
among the others (the columns the list makes, the groups' columns, the fields
the `where` lets a level read), or had the rule's filter looked for among all
of the `where`'s terms once more. By a token with field lists, in a release
build on an Apple M1 and the server's own CPU: a field beside 30 000
worked-out columns took 4.5 s, 25 000 terms over a withheld field 3.3 s in
1.0.0-rc.1 and 6.4 after it, a sum of 30 000 names nobody has 1.5 s and then
40, where a token without such lists had each answer in 0.08 s at most. Past
32 names they are looked up (`Made`, `Once`, the engine's own `Named`), a
rule's filter is asked of a `where` once (`Reach::holds`), and the fields no
rule lists are noted once for all (`View::open`): 0.10 s at most, by either
token (`a_statement_of_many_names_is_no_work_for_a_thread`; what is held stays
the same on both sides of the 32, `a_long_list_is_held_as_a_short_one_is`).

What the names' mend costs, in instructions a statement run in process, 14 000
to 118 000 of them, both trees' release builds under one allocator that costs
alike: a token none of whose rules name fields, 0.1% of a page of twenty rows,
0.3% of a row by id, 0.6% of a list that groups and 0.8% of a `set` by id; one
whose rules do, 0.4% of the page, 0.3% of the row, 0.9% of a list that groups
under a `having` and 2.3% of the `set`, 358 instructions, over half of them
asking whether a row may withhold the field it names. A name that collides
pays for its field's own column, 19% of the page.

**REST asks the rules before a field's type** (`rules_refuse`, in
`path_refusal`; `api::fields_read`). A route reads a value by the type of the
field beside it, and a clause by the names the schema has, before the rules
are asked of the statement it makes. So a refusal of its own told a token what
the rules keep: `?salary=eq.x` was `400`, an integer expected, beside the `403`
of `?salary=eq.5`; `?salary=has.x`, `like.x` and an `in.` named its type each
in its way; `?salary.k=eq.1` and `order=salary.k` were 403 where it held json
and 404 or 400 where it did not; and `?nosuch=eq.1` was 404, not there, where
a statement naming either is one 403. Now where the route or the rules refuse
a scoped token's request, the rules' own answer to it is looked for first, in
what it says and never in the schema: the collections it names, as before
([below](#the-servers-own-collections)); whether the token may do there what
its method does, an insert's token being told nothing by a filter of a `GET`;
the fields a `PATCH` sets (`Scope::assignable`); then each name its clauses
read, in their order -- a filter's, `select`, `order`, `group`, `facet` and
`where`, a level's and both sides of its key, `returning`, `/near`'s `field`,
`match_field`, `select` and `where`, a subscription's -- the first that no read
rule shows answered as `/query` answers it, whatever the value, the operator,
the clause or the type, the field there or not. A request the route takes goes
to the rules as it did and pays nothing; a refused one is read a second time,
into a budget of values of its own, past which it is a 413 and no name in it
goes unasked, a read's with the lock let go. That reading is one: whether a
level groups, and the names a list gives its columns, are found once a request
and each collection's rules once, for a head under 64 KiB holds 3 900
`kids.order=doc`, or 1 500 columns with an `order` naming each. Looked for again
a key, the first took 4.5 s of a debug build and the second spent the request's
budget of values at its 349th; 13 ms and 47 ms now, `order` by those columns
answered as well as refused (`a_crowded_head_is_read_once`). A body is read again only
where a rule lists what may be set or shown, and a chain past 8 levels or with
one collection twice is told so first, in the engine's words. Two alternatives
were weighed: asking the
rules inside the route's own reading, a test a name for every request it takes;
and routing a scoped token's request over the schema it is shown, one read of
the schema a request and 404 where 403 is told today. `/near` picks the field
it is not told among those the token is shown (`shown_fields`), where it named
the withheld one or told of several; a live query's `select`, which no row is
sent by, is held to the rules before it is let go of; and REST takes a column
of a grouped list by the name `as` gave it as a key of `order`, as FennecQL
and a level's `order` do, where it took it only if the collection had a field
of that name, and so told that it had. What a write's body tells is as it was:
a token granted `insert` names any field, and a value its type does not hold is
refused naming the type, as the value would be stored. Held by
`a_rest_request_tells_nothing_of_a_field_it_may_not_read`, which asks every
clause of a field of each type and of none, and by the tests beside it. Looked
for further by asking 232 statements, FennecQL's, SQL's and REST's, of twelve
tenants alike but for a field the token is never shown -- its values, its
type, whether it is there: 61 told two of them apart before, an `order` by a
column's name, an alias over groups in REST and a live query's `select` among
them, and none does now, nor any of 274 over tenants that differ only in the
rows withholding a field, where 23 did.

**A stream's own `select` opens nothing a rule withholds**
(`Scope::withholds`, `sse::Seen`). The digests were kept only where a
stream's rows were masked (`digests: shows(&view).is_some()`), and a mask
is made only for a column some row may not show: a `select` naming fields
every read rule grants leaves none, so such a stream kept no digest and
was sent every write to a row it read -- one changing only withheld
fields among them, whose arrival, its time and its `seq`, told the token
when they changed. Wickfen's spike found it on 2026-12-15 (F1): a
keeper's replica shaping `board` as a `select` of its public fields was
sent hex 1 again 4 ms after another keeper's order kindled it, its `heat`
and `by` withheld and every field it showed the same, and so knew where
they kindled before the bell; the same stream with no `select`, which the
mask held, heard nothing till then. A live query's stream (`where=false`,
`select=id`, what `FennecHttp.live` opens) leaked alike, every write to a
row in reach waking it. The condition is now the rules': digests wherever
a read rule of the token over the collection names the fields it shows,
whatever the `select` -- per collection, not the scope's `fielded`, which
a field list over another collection sets -- and a live query's stream
digests its rows as the token is shown them, sending none of them; with
ids alone, every digest an id's, it would never be woken again. Narrower
was weighed: "a field outside the list may be withheld" is this answer
wherever a rule names fields, since its list withholds every field it
leaves out, those an `alter` adds later among them, and asking the schema
for a rule that happens to list every field saves a hash on a policy no
one writes. The digest is of the row as sent, so a write to a field the
token is shown and the `select` leaves out is not sent either: the client
chose not to hear it. A stream whose token is withheld nothing of the
collection -- the server's, or a scope with no field list over it -- keeps
no digest and is sent every write to its rows, as before: it chose its
fields and may read the rest. A row entering or leaving what the rules let
a stream read is told as before: one leaving drops its digest
(`Seen::left`), so it is sent again when it comes back showing what it
showed, and through another collection (`sse::Reach`) every row the shape
holds again is offered and only those whose digest moved are sent
(`enter_and_leave`). Every other way a scoped token reads a stream takes
this path or none: `/_changes` refuses one (403), a replica's shape
stream is `/<collection>/changes` as any client's (`fennec_abi::sync`,
`web/fennec.js`), and the router passes `Authorization` through, the node
judging the token. Held by `a_streams_own_select_opens_nothing_a_rule_withholds`
-- in `sse::tests` turn by turn, the withheld write looked at alone (a
select, whole rows, a live query, the server's select and a token
fielded over another collection), and over HTTP in `tests/fields.rs`,
with `a_row_entering_and_leaving_reach_is_told_through_a_select` -- and
by `web/fennec.sync.test.js`'s replica of a select of shown fields; each
fails with the old condition back, the live query's with its ids alone
again.

**A live query's digest is of the stored bytes it is shown**
(`Scope::stored_rows`, `Store::field_bytes`). As the leak above was closed,
a live query's stream read its rows whole and masked them to digest them,
every text and vector a row shows copied out, encoded again and hashed by
std's SipHash (keyed 0); the owner took that cost on 16 December on the
condition that a follow-up brought it down. The stream now reads its rows'
ids, as before, and stamps each where it is read -- under the lock, or on
the pin a seed's pages are read from -- with the digest of the stored bytes
of the fields its token is shown, no value decoded: every field a read rule
grants, in the schema's order, and a `null`'s byte for one no rule
admitting the row lists, by the test a masked row takes (`fields::admitted`),
so the digest moves exactly where the masked row would. A field its payload
ends before, added since the row was written, is a `null`'s byte too, what
a write of it now holds there (as `engine::digest::canonical_into` lays a
row out), so a withheld write rewriting an old row moves nothing. The rules
are asked of a row only where one shows a field another does not, reading
the fields their filters name; the places are worked out once a schema,
held by its `Arc`, which a change copies, so a field added while the
stream stands is digested from then on -- and the first write to each row
after it moves that row's digest, a field more, whatever it wrote, as a
row read whole anew did: told the schema changed, the stream is told once
more of each row written. Every digest -- a `select`'s and
whole rows' too -- is folded by rapidhash's construction under keys drawn
at random once a process (`sse::fold`): SipHash took 0.29 ns a byte, this
0.036, 1 157 against 144 ns at 4 KB. Weighed and left: a `select` of the
shown fields, decoded, which still copies each value out and needs the
mask where rules differ; a write's own changed fields, which no write
keeps -- the change ring holds ids, and a field set there would cost every
write for a stream's sake -- and a digest kept by the engine a row, which
every write would pay too. Held by
`a_live_query_digests_what_its_token_is_shown_off_the_stored_bytes`
(`sse::tests`: a keeper shown five fields, a courier three and more on a
row it owns by a rule listing them, an owner two and the whole of a row it
owns, a 5 000-byte note changed a byte in its lanes and in its last word, a
field added before the streams opened and one while they stood, a thousand
rows more seeding each by pages of a pin), `a_digest_folds_every_byte` and
`Store::field_bytes`'s case in `a_payload_ends_early_and_a_dropped_place_is_passed_over`;
each fails with its part taken out: a field the payload ends before read as
nothing, a field never hidden, every one hidden, a rule listing none not
showing all, the lanes skipped, the ids alone digested, a `select`'s first
value alone, the places kept across a schema.

Its cost, in process (a scratch bench driving `Opened::start` and
`Stream::turn`, 20 000 turns a side, 9 rounds; main's condition, the leak's
fix and this one built alike and run in turns, two passes, load 3.3-4.9 of
others' work on the 8-core Mac; Wickfen's eight shown fields of ten, then
with a shown note of 1 000 or 4 000 bytes; the courier's two rules, one
showing all of a row it owns, here none). Ns a turn after a shown write /
after a withheld one, and ms a seed of 10 000 rows:

| | main (leaks) | the leak's fix | now |
| --- | --- | --- | --- |
| keeper live query, 8 fields | 583-585 / 575-580 / 0.65-0.69 | 1 921-1 929 / 1 657-1 705 / 3.65-3.71 | 724-730 / 468-477 / 1.42-1.44 |
| the same, 1 KB shown more | 581-612 / 577-598 / 0.68 | 2 591-2 608 / 2 330-2 473 / 8.78-11.23 | 814-853 / 561-563 / 2.17-2.22 |
| the same, 4 KB shown more | 589-598 / 588-597 / 0.69-0.70 | 3 696-3 739 / 3 418-3 443 / 20.66-20.86 | 951-978 / 690-691 / 3.54 |
| courier live query, 8 fields | 582-584 / 575-583 / 0.65-0.66 | 2 148-2 182 / 1 875-1 952 / 4.84-4.93 | 947-960 / 683-697 / 3.05-3.06 |
| the same, 4 KB shown more | 585-599 / 590-601 / 0.65-0.67 | 3 991-4 003 / 3 701-3 718 / 21.85-21.86 | 1 157-1 169 / 893-905 / 5.11-5.12 |
| keeper `select` of 8 fields | 1 725-1 731 / 1 703-1 710 / 3.90-3.94 | 1 780-1 798 / 1 254-1 292 / 5.05-5.12 | 1 727-1 761 / 1 213-1 235 / 4.33-4.34 |
| keeper whole rows, 4 KB shown more | 5 094-5 106 / 3 580-3 590 / 31.39-32.10 | 5 004-5 055 / 3 431-3 433 / 31.32-31.35 | 3 813-3 955 / 2 255-2 265 / 19.61-19.64 |
| server's `select` (untouched) | 1 661-1 701 / 1 654-1 666 / 3.60-3.65 | 1 598-1 607 / 1 563-1 597 / 3.60-3.67 | 1 609-1 644 / 1 600-1 632 / 3.60-3.61 |

Main's live query is woken by the withheld write, the leak; the others are
not. A live query's shown write costs about 140 ns more than main's -- the
row's payload looked up and its fields' bytes folded -- and 60 more for each
KB shown, where the fix's cost 1 340 and 450; its withheld write no longer
sends the event main's did, and costs less. Its seed is about 75 ns a row
more than main's, and 50-80 more for each KB, where the fix's was 300 and
430. The fix's second pass at 1 KB met a burst of load: its seeds there are
high (11.23 against 8.78). A `select`'s turn is back
at main's, and its seed 40 ns a row over it where the fix's was 115: what
its digest still costs, sound only as a hash of the row it sends. Over HTTP
(main's release `fennec-server` at ddaaa694, the fix's and this one's, a
keeper's open to its last seed part, 9 rounds in turns, two passes, load
3.7-4.9) a live query's seed of 10 000 rows took 1.45-1.50, 2.10-2.13 and
3.47-3.50 ms with a shown text of 100, 1 000 and 4 000 bytes, against the
fix's 3.46-3.48, 7.10-7.24 and 18.55-18.81 and main's 1.05-1.18;
`select=hex,state` 2.84-3.88 against 3.14-4.23 and 2.68-3.68.
fennec-server's `__text` grew 5 824 bytes over the fix's (5 622 612 ->
5 628 436, aarch64 macOS release), its file 32: the reader, the fold and
the stored row's rule test. The perf gate counts none of it: no workload
opens a subscription (`repl-send` is a replica's stream), and its scoped
ones hold no field list. Native only: the browser module has no streams,
and `Store::field_bytes` is not built for it.

## Rules reading another collection

**A rule may read another collection, answered before each statement**
(`access.rs`: `inner_gets`, `ring`, `Scope::held`, `Scope::bound`).
`positions read where courier in (get orders select courier where
customer = $jwt.sub and ...)` lets a customer read the courier carrying
their order; a rule took no `in (get ...)`, since `admits` tests a lone
document inside the `Check` hook, where no query runs (`eval` refuses an
`InSelect`). `$jwt` binds inside the inner `get`'s `where`, and nowhere
else in it (`max_param` of the rest, at startup); the inner `get` is held
to the token's read rules on its collection once a token (`held`, from the
rules as bound: none granting `read` is `false`, no rows, as PostgreSQL's
RLS gives a policy's subquery none of a table no policy grants -- refused
as missing, it would fail every read of `positions`). Rules reading each
other's collections at any depth and whatever their roles, a `*` rule
reading one, `new.` or `expired()` inside one, are refused at startup
(`ring`), and so is an inner `get` standing anywhere but under `and`, `or`
and `not`, or in an inner `get` anywhere but its `where` (`inner_gets`;
*An ordered comparison against a claim* above). Under the lock that runs
a statement, the rules of the
collections it reads or writes (`statement_reads`) are answered as the
`in` lists they are (`bound`, through lib.rs's `scoped_under` and
`run_bound`): the statement then holds lists the engine reads as any, and
`within` installs the bound scope, so `Check` -- an insert's document, an
update's pair, a transition's, an upsert's row written over, `answering`
-- tests by them; and the mask (`fields::hold`'s `showing_f` guards and
`case` wraps, made by `rewrite_with` over the bound rules) and its
application (`Scope::shown`, called on the bound scope), a stream's view
and digests, are the bound scope's too: a rule naming fields that reads
another collection shows each row the fields of the rules admitting it as
their lists stand, where unanswered `eval` refuses the `InSelect` and the
rule admits no row asked of alone (`tests/reach.rs` fails with either the
statement's or the stream's bound scope taken out). The inner `get`'s own
fields are the policy's, not held to the token's field lists: its list is
never shown, only what it admits. The rewrite before the lock stays, with the rules
unanswered: it refuses a scoped schema change before `Database::maintain`
could build it beside the database, and it is what a held write is planned
from (`waits::plan`), so its look reads what the rule reads and a write
there wakes it. A `/batch` answers them for each line (a claim, then the
read the claim opened, one round trip), a read loop and a read batch again
for each lock they take, the MCP tools as `/query`. The list is held to
`MAX_CLAIM_VALUES` and refused past it, never cut (`listed`: the inner
`get` read up to 1 002 rows, and read again only where that bound, not the
`get`'s own `limit`, stopped the read -- a plain one, one field and no
page, grouped by its field for its distinct values (grouped every time, a
`set` under such a rule took 4.5 -> 5.1 us); one that pages or computes
its column as far as the engine reads a statement's own inner `get` of
that kind, `MAX_SUBQUERY_VALUES` rows, refused past them as the engine
refuses one, and refused without reading on where the rows read already
hold more values than the bound; one that groups read once, to
`MAX_SUBQUERY_VALUES` groups, both bounds asked of that one answer, its
values first). Before #623 every form but the plain one was its first
1 002 rows: under `limit 5000`, `offset 1`, `group
room, n` or `select lower(room) as r`, 1 003 memberships of one room and
then one of another were a list of the first room, and the token was shown
nothing of the second -- closed, and wrong -- and 2 003 rows of 1 001 rooms
a list of one rather than a refusal (`tests/reach.rs`,
`a_rule_s_list_is_not_cut_at_its_first_rows`). Negated, the same cut
failed open: a deny list, `not (room in (get bans select room where user =
$jwt.sub limit 5000))` (or the same `in` `= false`, since refused at
startup), read as 1 003 bans of
one room's alone held out that room, and the token read the messages of a
second room it had banned (`a_deny_list_is_not_cut_open`, `[three, two]`
where its rule admits `[three]`); `hold` binds an inner `get`'s rules for
the `not`s it stands under, not the length of its list. A plain `get`'s
re-read was grouped by its field whatever the field, and a group is the
values its key finds equal: a `nocase` field's key is its case fold, so
`R2` and `r2` were one group, which kept the first row's spelling, where
`in` compares by the collation of the field on its left -- and a claim
there by the list's field's
([text.md](text.md#where-it-is-worked-out)). Under `not (room
in (get bans select room where user = $jwt.sub))`, `bans.room` `nocase`
and `messages.room`
not, 1 003 bans of `R2` beside one of `r2` held out the room `R2` alone,
and the token read `r2`'s messages
(`a_deny_list_over_a_folded_field_keeps_every_spelling`, `[lower, three]`
where the rule admits `[three]`; a Turkish fold, `nocase collate tr`,
joined `KIR` and `kır` alike). A json field's key takes a number as the
number it is, `[1.0]` and `[1]` one group, where `in` reads a list of ints
from 0 to 255 beside bytes as the bytes it writes and a list of floats as
none: a deny list of both over a `bytes` field held out neither once read
again (`a_deny_list_of_json_values_keeps_each_as_written`). Such a field
-- `nocase`, json, or a path into one -- is now read again row by row, as
a `get` that pages or computes its column is, its values told apart by
their encodings (`grouped_whole`, asked of the schema on a re-read alone);
every other field holds one kind, whose group is the values `=` finds
equal, and is grouped as before -- `collate und` and `collate tr` alone
fold nothing, their equality the bytes'. Read so, a `nocase` list over
more than 100 000 rows is refused where grouped it was answered, and costs
more: counted around `Scope::bound` (`proc_pid_rusage`, a scratch program,
medians of nine), a `nocase` list of one room over 1 003 rows went 3.21 M
-> 4.37 M instructions a statement, and over 100 000 rows 110.8 M -> 204.5
M, the price of a list kept whole. A ranking answers its best rows,
`MAX_MATCH_ROWS` or `MAX_NEAR_ROWS` where it names no `limit`, not every
row its filter holds: under `not (room in (get bans select room where user
= $jwt.sub match reason "spam"))`, 10 001 bans were their top 10 000, and
the token read the room of the one ranked last. `match` with no `order` or
aggregate, loose or not, `near`, `fuse` and `rerank` in a rule's inner
`get` are refused where the policy is read (`inner_gets`, `ranking`),
naming its line, so a server holding one stops at its start rather than
serve a page as a set; `match` beside an `order` or an aggregate is a
filter, every row it scores above zero, with no ceiling (`matched_rows`),
and stays
(`a_ranking_in_a_rule_s_inner_get_is_refused_at_startup` reads 10 001
bans so, whole). What a re-read costs a statement, counted the same way:
read row by row it stops at `MAX_SUBQUERY_VALUES` rows, 204.4 M
instructions (11.2 ms here) over 100 000 rows of one room, against 4.38 M
over 1 003, and a plain field's grouped re-read folds every row of its
filter with no bound of rows at all, 110.6 M over 100 000 rows, some 1 100
a row. A `group` form stops at 100 000 groups, which bound the groups and
not the rows folded into them, and is read once: a grouped read folds
every row of its filter and works out every group before its page is cut
(`aggregate`: `selected_ids`, `fold`, `rows`, then `page`), so the first
read #623 made of it, to 1 002 groups, cost nearly what its re-read to
100 001 did. Read once, 100 000 groups of a row each cost 0.60 G
instructions where read twice they cost 1.14 G, 1 004 groups 6.4 M where
14.8 M, and 100 001 groups, refused, 0.60 G where 1.13 G (this branch
built before and after the change, medians of nine, two runs each, the
load at 24 to 57; that pair read the 100 000 rows row by row in 224 M).
One refusal costs more: a list whose first 1 002 groups already held more
than 1 000 values was refused after the first read, its other groups
never sorted nor made rows, and over 100 000 groups of a room each it
costs 0.61 G where it cost 0.54 G, a list refused on every statement of
its token either way. None of these figures is the most a list can cost:
a `group` form and a plain list read grouped are bounded in groups or
values, not in the rows they read, so a filter of a million rows folds a
million, and a re-read row by row with `order` sorts every row of its
filter before it takes its 100 001, unless an ordered index on that field
walks it to its page (`walk_order`). The bound is on values, not on the
rows a filter holds: a token whose rule's filter holds many rows pays for
them in every statement, and is served better by a narrower filter or the
membership kept in the rows. The refusal names the rule,
by its collection and its filter as the policy writes it -- which
`/_whoami` shows the token too -- beside the inner `get` and the bound
(`past_bound`), where it named the inner collection alone; `distinct`
stops at the first value past the bound, since kept in order each of 100
000 values read again shifted the ones before. Under the policy bench's
`reach` side it costs the call answering a rule's lists,
`Scope::bound_over`, +37 of its own 11 681 instructions (one call traced in
each build, `tools/instr/trace.py`; the allocator's 55 mallocs and 42 frees
the same in both, its paths the binary's draw). The bound stays a list
claim's 1 000, not a statement's 100 000: a statement's own `in (get ...)`
is a cost its sender takes on for it, where a rule's list is made before
every statement of its token -- each line of a `/batch`, each look of a
stream after a write to what it reads -- and tested against every row the
statement reads and every document it writes. Counted in instructions
(`proc_pid_rusage` around `Scope::bound` in a scratch program, the load
standing at 30 to 40, which a count does not see), a rule's list of 2
values cost a statement 32 114, of 100 values 296 067 and of 1 000
2 842 625 -- some 2 800 a value -- and the engine's own inner `get` of
1 000, 10 000 and 100 000 values cost its statement 3.8 M, 38.0 M and
391.3 M, which a rule held to that bound would add to every statement of
its token. Past 1 000 the membership belongs in the rows -- a collection a
room, a tenant -- or in a statement's own `in (get ...)`. A scoped stream
of a collection whose rules reach out
(`sse::Reach`) binds them again under a look's lock where a collection
they read was written since its change, where a row of one reached its
`@ttl` since they were answered -- the stream wakes for it, as for a row
of its own (`Reach::next`) -- or a second after the read answering them
ended (`CLOCK_EVERY`, woken for too) where an inner `get` reads the time
anywhere it makes its list (`access::reads_time`); runs the
shape where the list moved and diffs by id
against what it sent (`enter_and_leave`), a row leaving a deletion only of
a row it was sent: a customer's stream gains the courier as the order is
claimed and loses them at the delivery, no write to `positions` between.
The subscriber's own inner `get`s take the same path, any token's: held
to the rules (`Scope::subscribed`), then answered with the rules of the
collections they read (`bound_over`, under the lock) and by the engine
(`Database::answer_subqueries`) on a pin where a query of them would be,
beside the writers, a write to an inner collection a reason to look again
([fennecql.md](fennecql.md#inner-gets)).
Before #504 a stream holding one ended at its first change, `eval`
refusing the `InSelect` ([fennecql.md](fennecql.md#inner-gets)).
It costs one inner `get` a statement -- `make policy-bench`, a crew's
bucket of two: a `set` 2.1 us over a plain rule in process, 4.1 against
2.0, a read by id 1.7 (3.9 against 2.2), over HTTP 4.7 and 4.3 us of 32.0
and 30.6 -- and a stream one at each write to what its rules read: beside
10 and 100 scoped streams a write, half of them to `orders`, took 162 us
and 1.89 ms of the process's CPU against 129 us and 1.65 ms under a rule
naming the courier as a claim (`ARGS=streams`), every scoped stream
looking at every write either way; examples/dispatch's beat, which writes
`orders`, beside 50 customers following `positions` so took 1.94 ms
against 0.69 with the courier's point on the order, so Plover keeps
`courier_loc` and reads the courier's name through such a rule, its code
withheld by a field list (`ARGS=beats`). A token with no such rule runs
as it did: `Who::reaches_out` is a field read and the rest is untouched
-- the policy bench's common sides in four ABBA quartets against main on
a quiet machine, a `set` in process 1 313-1 335 ns against 1 312-1 327
under the server's token and 1 975-2 012 against 1 976-2 014 under a
plain rule, over HTTP 25.1-25.4 us p50 against 24.8-25.3 and a read by
id 23.7-23.9 either way; `make requests-bench` in three quartets, one
client the same to the microsecond and eight inside the spread. A read
in process moved 1-1.5% either way as the bench's own functions were
laid out (the server token's reaches nothing this changed, only
`Database::query`), and nothing below fennec-http changed: the browser
module is the same to the byte.

## The server's own collections

**A collection whose name starts with `_` is the server's, out of every
rule's reach** (`access::covers`, `access::own_refused`, `path_refusal`,
`own_declared`, `fennec_core::declared::own` and `OWN`). The server keeps
its bookkeeping in collections of its file: `_idempotency` (each
`Idempotency-Key` under its caller, with the answer kept for it),
`_consumers` (`/_changes`' cursors), `_migrations` (the migrations a
schema declared in code ran), `--follow`'s `_follow`, a webhook consumer's
`_hook_events` (F4, an event's key a row, `Database::take_event`), and in a synced replica's
own file `_sync_shapes`, `_sync_queue`, `_sync_temps` and `_sync_seed`
(the parts of a seed held aside until its last). Most surfaces
held them out already by the name's `_` (`declared::own`): the description
`/_schema` writes, `fennec types`, MCP's listing, a named statement's or a
binding's body, the row quota. A rule did not: `*` matched every name
(`r.collection.is_none_or(..)`, at eleven places), so a token whose policy
held an unfiltered `* read` -- `for dashboard` in the docs' own example --
read `get _idempotency`, every other subject's keys and the answers kept
for them, and listed the collections in `collections` and `GET
/collections`; one whose `*` granted `delete` took bob's key, and his
resent payment ran again; one granting `insert` planted a key under
another subject, whose request was then answered as done and never ran.
The server's token was held to nothing there either: `create collection
_idempotency (key int @hash, at timestamp @ttl(1d))`, its expiry the one
`idempotent::ensure` asks for, was kept, and every keyed write after it
failed on the key's type; `alter collection _idempotency alter field at
@sorted` made `ensure` drop the collection and make it again, every key
gone and every retry run twice; `/_schema/apply` did the same through a
description declaring one or a migration naming one. And since the row
quota counts the app's collections alone (`Database::documents`), a
tenant's app storing rows in a `_`-named collection of its own escaped its
quota.

The set is the prefix, not a list. `declared::own` was the rule every
other surface asked, the docs say `_` names are the database's own
(`fennecql.html`), and a list in `access.rs` would have left `_follow` and
`_migrations` -- made by fennec-import and fennec-abi, which fennec-http
does not name -- in reach, and every collection added later a line to
forget, which is how F4's design came to say `_hook_events` was held out
of a `*` rule "as `_idempotency` is" while neither was. `declared::OWN`
names the ones made today, each owner's constant pointing at it
(`idempotent::KEYS`, `cdc::CONSUMERS`, `follow::MARKER`, `engine::HOOK_EVENTS`, the sync's), for
the tests to walk and the docs to name; no check reads it. So:

- *Rules.* Every place a rule is matched to a collection asks
  `covers` -- `granted`, `filtered`, `readable`, `known`, `transitions`,
  `overwrites`, `admits`, the field views, `returning`'s refusal text and
  `ring` -- where `*` covers a name only if its first byte is not `_`. A
  rule naming one, an inner `get` of a rule reading one at any depth, and
  an `append-only` line naming one are refused at startup (`Access::with`),
  so no rule grants anything there and a token's scope never names one: it
  is a collection the token is granted nothing on, which does not exist
  for it -- 404 with the text a collection no database holds is answered
  with, `not found: collection \`_idempotency\``, on `/query`, `/batch`,
  REST, a subscription, a `lookup` level, a join's table, an inner `get` and
  MCP's tools, and left out of `collections`, `GET /`, `/collections`, `/_schema`
  (and `?as=fennecql`), a follow plan, which finds it missing, and MCP's
  `schema`.
- *A REST request's refusal* is its collections' (`path_refusal`, in
  `handle`, `rest_write` and `sse::Opened::open`), then [its
  fields'](#field-lists): the route reads the schema of
  each collection the request names -- its path's, and a `GET`'s every
  `lookup` level, left to right -- before the token's rules are asked, and
  a filter, a `select` or a level's `on`, `parent`, `select` or `order`
  naming a field the collection lacks answered so -- `GET
  /_follow?nosuch=eq.1` said `field \`nosuch\` in collection
  \`_follow\``, where `_none` was `collection \`_none\``; `GET
  /notes?lookup=_follow` asked for `_follow.on` (400) where `lookup=_none`
  was 404, and `_follow.on=nosuch` named the field it lacked where `on=key`
  was the plain 404, a field-name oracle, an ordinary collection the token
  was granted nothing on leaking the same way. Where the route or the
  rules refuse a request naming a collection the token is granted nothing
  on, it is answered as one no database holds -- the first such in the
  route's order (`rest_collections`), a function of the request and the
  rules alone, whatever the database holds -- every such collection, not
  the server's alone, as a `get` of it already was. A `where=`'s inner
  `get` is read by no route, and the rules answer it; a subscription's was
  not held to them at all -- its shape had the stream's own collection's
  rules ANDed in, and `GET /notes/changes?where=t in (get secrets select
  key)` read every row of `secrets` and streamed the notes it matched, a
  collection the token was granted nothing on or rows its rules kept from
  it -- and is now held as a statement's (`Scope::subscribed`, at the
  stream's start and each rebinding). Asked of a refusal alone,
  not before the route: a request the route takes meets the rules, which
  answer the same, and asked of every request it cost a scoped REST read
  some 240 instructions (0.5%) -- splitting the path and walking the rules
  -- measured as below. It reads nothing the writes made, so under
  `--sync always` it waits for no fsync (`refused_under`'s `read`).
- *The server's token* reads them -- an operator debugging a replay reads
  `_idempotency` -- and runs no statement making, changing or writing one:
  `create`, `alter`, `drop`, `create index` or `compact` of one, an
  `insert`, `put`, `set` or `del` (`own_written`), refused 403 by
  `scoped()`, which every
  statement passes, `run_query`'s shared parse for that token too, and a
  REST write to one by its path where the route refused it first; a
  `/batch` holding one runs none of its lines. `/_schema/plan` and
  `/_schema/apply` (a tenant's schema the router makes among them) refuse a description declaring one or a
  migration still to run reaching one (`own_declared`) before anything is
  planned, since a migration runs as that token's statement. The first
  is read off the body (`own_described`): `apply` asks it before the
  write rate, so it is never counted a write and a tenant past its rate
  is told the 403 it earned; then the rate, whose 429 takes no lock;
  then, under the lock, the second (`own_migrations`), so a tenant past
  its rate sending such a migration hears the 429 first: whether a
  migration is still to run is the record's, which a parse of the body
  cannot tell, and read under a read lock before the rate it cost 1.4 KB
  of `fennec-server` (`unrecorded` through `query`, beside `schema`'s
  read of it through `execute_with`) for a refusal a tenant past its rate
  meets. Still to
  run: asked under the write lock the plan or apply takes, of the
  migrations `_migrations` has not recorded (`fennec_abi::unrecorded`,
  which a test holds to `fennec_abi::schema`'s own reading of the record),
  and of none where the
  database holds none of its own collections, which records the list
  unrun. Asked of every one, as first built, a list holding one that ran
  before this rule -- a `drop collection _old`, as the list only grows --
  was refused at every plan after it. So the migration record starts over
  in a new file, or a new tenant: no route resets it. A `compact` of the
  whole file compacts them with the rest, as the file's own compaction
  does; one naming one is held to the rule with the other statements. `--mcp-memory` naming one is
  refused at the start, every `remember` otherwise refused.
- *The server's own writes* go through the engine, never a client's
  statement, and are untouched: `idempotent::keep` and `ensure`, cdc's
  cursors, `fennec_abi::schema`'s `_migrations`, the mirror's `_follow`,
  `@ttl`'s sweep. The refusal is in fennec-http, not the engine, for that:
  each of those runs `execute` with FennecQL of its own, and the native
  library and the browser module own their database whole, an app's code
  the only writer of its `_sync_*` and `_migrations` -- an engine refusal
  would want a second door for each, and the module would carry it.
- *`/_changes`* passes over every one by its `_` (it named `_consumers`,
  `_idempotency` and `_hook_events`): a migration's record and `_follow`'s
  were sent. `unmoved` takes a commit past nothing but
  their writes as moving nothing, as the stream reads nothing there.
- *Statement counts* name every collection, and are read by the server's
  or the admin token alone (`/_stats/statements`): a scoped token's
  refused `get _idempotency` is counted under its shape there, which no
  scoped token reads.

Why 404 to a scoped token and 403 to the server's: a scoped token is told
nothing of what it may not reach -- its answer is the one a name that is
nowhere gets, byte for byte (`tests/own.rs` compares each route's answer
with `_none`'s) -- while the server's token reads the collection and is
told why it may not change it.

Cost, in instructions retired in the loop (`proc_pid_rusage`, as
examples/replays.rs counts them) over 200 000 requests through
`fennec_http::handle` in process, the median of six runs a side taken in
turns against main, `MallocNanoZone=0`, the machine's load under 3: a
scoped `get` by id 45 258 -> 45 174 under rules naming their collections
and 38 501 -> 38 469 under a `*` rule; a scoped `set` 55 212 -> 54 898 and
54 573 -> 54 533; a scoped REST read by id 45 616 -> 45 462 and 39 192 ->
39 009; the server token's `put` 28 656 -> 28 800, inside what a process's
hash seeds move it -- in the same turns a build without the check retired
28 787 beside main's 28 617 and this one's 28 721 -- cycles within 0.7%
either way. The review's fixes run on refusals, a subscription's start
and the schema routes alone, and add an arm to `own_written`'s match.
Against main with #498, fennec-server's code grew 6.8 KB (`__text`
4 484 800 -> 4 491 776 bytes, release, the review's fixes 3.6 KB of it)
and its file 32 bytes (6 444 672 -> 6 444 704), the segment's slack
taking the rest; the browser module is the same to the byte (837 802
bytes, `cmp` identical), `fennec_abi::unrecorded` native alone -- read
through `fennec_abi::schema` it grew the module 135 bytes, 62 inlined.

`tests/own.rs` -- every verb by every route through an unfiltered `*`
rule, a REST read's `lookup` levels and a `where=`'s and a subscription's
inner `get` among them, each answer compared with a missing collection's
and the rows held unread and unwritten, a resent keyed write still
replayed; an ordinary collection a policy grants nothing on answered the
same; a migration the database recorded not asked again; the listings
and schemas; the startup refusals; the server's token's refusals by every
route, a `/batch`, a description and a migration; keyed writes, their
replays and their sweep under a `*` rule after the server's token tried to
make `_idempotency` -- `tests/cdc.rs`' `the_servers_own_collections_are_left_out`,
`tests/mcp.rs`' `the_servers_own_collections_are_no_agents` (each tool's
answer, `search`'s among them, compared byte for byte with a missing
collection's), `tests/access.rs`'
`a_subscriptions_inner_get_reads_only_what_the_token_may`,
fennec-server's `a_memory_collection_of_the_servers_own_is_refused_at_the_start`
and `declared.rs`' test of `OWN` fail without it; the keyed writes' test
holds the server's own path to working beside it, as `tests/idempotency.rs`
does.

## Tenant binding

**A token is bound to the tenant it names** (`Scope::reaches`,
`route_tenant`). The policy is the node's, not a tenant's, so `owner =
$jwt.sub` matched alice's rows in every tenant's file: a token minted for
one tenant read and subscribed to every other, on its node and through the
router. On a `--dir` node a JWT reaches `/t/<t>/` only when its tenant
claim (`--jwt-tenant-claim`, `tenant`) names `<t>`, a text or a list
holding it; one naming none is 403 unless `--jwt-unbound-tenants`. It is
asked once in `route_tenant`, before the tenant is looked up -- so a
refusal says nothing of which tenants exist -- and every route below the
prefix passes there: a new one cannot skip it. The router forwards
`Authorization` and holds no keys, so the node enforces it. A tenant is
created with its schema through the router (`PUT /_shard/tenants/<t>
{schema}`, FennecQL text read before anything is placed, applied on the
node by `POST /_admin/tenants/<t>/schema` with the admin token the router
holds, once the lease names the tenant, and the tenant taken back off the
node and the directory when refused): applying it took the nodes'
`--http-token`, which reaches every tenant, so the app creating tenants
held it. A tenant's
database installs the `Check` hook as a single one does
(`Tenants::check_scoped_writes`, from `Server::with_tenants`): none did,
and a scoped write to a tenant went unchecked. Once installed it stays:
a panic on one connection's write took the registry it lives in out of
the database and never put it back, and every later scoped write on the
server or tenant went unchecked (*A panic mid-write* in
[engine.md](engine.md#blocks)).

## Whom a token is for

**A token is taken only from the issuers, for the audiences and clients, a
server was told** (`Demands::whom`, `--jwt-issuer`, `--jwt-audience`,
`--jwt-client`). A good signature says who issued a token, not whom for:
an identity provider's keys sign every token it issues, and the recipes for
Clerk, Auth0, Supabase Auth, Cognito and Cloudflare Access found each
signing for more than one app under one set of keys -- a Cloudflare Access
team's keys sign every application's token, a Cognito pool's every app
client's, an Auth0 tenant's every API's and every application's ID tokens,
and Firebase's every project's there is -- so a token a user was given for
another app read this database under its policy. The policy could pin it
(`'<tag>' in $jwt.aud` in every rule), which a rule forgotten, or a new
one, left open, and nothing pinned the issuer. Told issuers, `iss` must be
one of them; told audiences, `aud`, a text or a list (RFC 7519 allows
both), must hold one; told clients, `azp` must be one of them or, where the
token names no `azp`, `client_id`. The two lists are independent, not
pairs: any issuer told with any audience told, which a policy whose
providers must each keep to their own audience pins in its rules
(`$jwt.iss = ... and '...' in $jwt.aud`); pairs in the flags were one more
syntax for the rare server trusting two providers. Cognito's access tokens
carry the app client's id in `client_id` and no `aud` unless the app asked
for one bound to a resource server, whose identifier `aud` then holds, so
`--jwt-audience <client id>` alone would refuse them; its ID tokens carry
the client's id in `aud`. Auth0's, Keycloak's and Clerk's name the party in
`azp` (Clerk's session tokens have no `aud`; `azp` is the page's origin,
left out where the request carried no `Origin`, and such a token is
refused under `--jwt-client`). A token naming both is judged by `azp`, the
party it was issued to: the order is the claims', not a match on either.
Okta's `cid` and other names stay a rule's (`$jwt.cid = "..."`), which
applies to no token lacking the claim; a fourth spelling in the flag was
not worth guessing at. Compared as written, as RFC 7519 compares a
StringOrURI: `https://idp.example` is not `https://idp.example/` (Auth0's
issuer ends in `/`), and a server that trimmed slashes or cases would take
an issuer that differed. An empty text names nothing: a server told `""`
takes no token rather than one whose claim is empty, the flags given empty
are refused at the start (`told` in fennec-server's main), and a library
`Demands` holding one refuses every token. Asked once a token, in
`Access::check` after the signature -- so a token no key signed is told
nothing of what the server takes -- and before it is kept in `verified`: a
kept token passed them, the demands fixed with the `Access` (`demanding`
lets the kept ones go). Every route reaches `Access::scope` through
lib.rs's `authenticate` -- `/query`, REST, `/batch`, a subscription, MCP,
`/_whoami`, a held write each time it runs -- and fennec-shard verifies no
token, forwarding `Authorization` to the node that does. A refusal is 401
naming the check (`NO_ISSUER`, `NO_AUDIENCE`, `NO_CLIENT`), never the
value the token holds, which its sender knows and a log or proxy between
need not; `authenticate` hands the same text to the audit log
(`audit::refusal`, let go by `audit::request` as the next request begins),
whose `refused` line names it as `reason`, and a refused token clears no
wait (`audit::verified` is called only on a scope). Told none, a server
asks three `is_empty`s of a token's first check and takes what it took;
told some, the first check scans the token's claims once more beside its
signature's 2.9 us (HS256), 38 (RS256) or 145 (ES256), and a kept token,
every request after a client's first, pays nothing. `--mint-token` stamps the first
issuer, audience and client told on claims naming none, as it stamps
`exp`, and an `exp` no further ahead than `--jwt-max-age` (an hour's was
refused by the server minting it): it mints no token it would refuse.

Beside the three, a token's `exp` and `nbf` are asked to be numbers, as RFC
7519 has them, whatever the server was told: 401 `the token's nbf is not a
number`. A text, a list or a `null` there was read as no such claim, so a
token whose `nbf` was an hour ahead as a text was taken now, and one whose
`exp` had passed as a text for good under `--jwt-require-exp off`,
`--jwt-max-age` with it (by default it was refused as one with no `exp`). A
look at two claims, once a token, before it is kept (`numbered`,
`a_token_s_times_are_numbers`); `--mint-token` asks it of the claims it is
given, and prints no such token.

Where the flags are needed and where they are not enough, the docs say by
issuer, and the server says one: `--jwt-keys` with no `--jwt-issuer` is a
warning on stderr at the start, not a refusal, since keys of the app's own
sign for it alone. Firebase is the case it is for: Google signs every
Firebase project's ID tokens with one set of keys, and a server keyed with
them and told no issuer took a token minted in anyone's project, its claims
whatever that project's owner wrote. Issuers that let whoever asks name the
audience -- Google's identity tokens (`gcloud auth print-identity-token
--audiences`, any account), GitHub Actions' (`core.getIDToken(audience)`,
any workflow on GitHub), a cluster's projected service account tokens (the
pod spec names it) -- are where the issuer and the audience say only that
some account of that issuer asked for a token for this database: the rules
pin whose (`sub`, `azp`, `repository`). Every `--jwt-*` flag but the keys'
is refused where no `--jwt-secret` or `--jwt-keys` is given: taken and
ignored, a server told `--jwt-audience` with no keys looked held to it.

`for <role>` reads the claim `--jwt-role-claim` names (`Demands::role_claim`,
`role` unless told), a text or a list holding the role as `role` was, so a
server told nothing reads roles as before; told another, `role` is a claim
like any other there, and `/_whoami` answers the roles the server read
(`roles`, from the claim and the configured name a `Scope` holds by two
reference counts, read only there), which the studio shows where it showed
the token's own `role`. A rule's role is the word after its last `for`
standing alone (`role_of`), or a name in double quotes (`for "Account
Admin"`): cut at the letters `for` wherever they stood, `for
platform-admins` lost its role's own and `for information-security` was
refused at startup, which provider group names made likelier. Cognito puts
groups in `cognito:groups`, Auth0 a namespaced URL. A policy names such a
claim in double quotes (`$jwt."cognito:groups"`,
`$jwt."https://example.com/roles"`, `claim_name`), a `.`, `:`, `/` or `#`
inside part of the name: comments are cut at the first `#` outside quotes
(`uncommented`), where the first `#` anywhere cut `$jwt."https://example.com/#user"`
and a filter's `'#general'` -- but not at PostgreSQL's `#>`, nor between the
line's `where` and its `for <role>` at its XOR, `flags # 4 = 0`, left for the
filter's parser to [refuse](fennecql.md#read-as-it-says): cut there, `where
meta #>> '{owner}' = $jwt.sub` was `where meta`. What a rule's comment says is
cut as ever, `# customers and staff` and `# 1, 2 and 3`, by [the one
test](fennecql.md#sqls-other-readings) FennecQL's comments meet: a first
draft of it refused a word before an `and`, and a server whose policy held
such a line did not start. `$jwt.<name>` takes letters, digits and `_` as
it did, and one running into `-` or `:` (`$jwt.x-hasura-user-id`) is
refused saying to quote it: it parsed as the claim `x` minus fields, a
filter no one wrote. A path into a nested object (`$jwt.app_metadata.role`)
is refused at startup rather than read: Supabase and Auth0 keep what a
user edits of themselves (`user_metadata`) beside what only the app may
(`app_metadata`), one word apart in a rule, and a path into the wrong one
is a user granting themselves rows; a claim at the top of the token is one
the provider was told to sign there. Before this a path parsed as
`$1.role`, a FennecQL error naming nothing of the cause. A quoted name holds
no `\`: a token's member names are read unescaped, and a policy that could
escape one would be read two ways. A tenant claim named `""` is refused at
the start, and a library's `Demands` holding one binds every token to no
tenant: read as a claim no token holds, it left every token unbound, which
`--jwt-unbound-tenants` took for every tenant. `tests/providers.rs` in
fennec-http (every route, a refused token's 401 holding the check and not
the value, `aud` as a text and a list, a client by `azp` or `client_id`, a
role from a URL-named list, quoted claims in read and write rules, and the
same server told nothing taking every token), `access.rs`'s tests (near
spellings of an issuer or audience, a duplicated member, roles holding
`for`, a `#` in quotes, `-` and `:`, the roles `/_whoami` names, a minted
token's age), `tests/audit.rs` (a signed token for another audience clears
no wait, on a node's every route) and fennec-server's `tests/providers.rs`
(the flags on the binary, `--mint-token`, the flags given empty or without
keys, the warning, a refusal's audit line and a nested claim refused at
the start) fail without it.

## Expired tokens

**A token past its `exp` is told so by a code, and no other refusal is.**
A replica's sync was told a token that ran out and every other 401 alike:
a request's 401 named the check in words, the stream ended at the `exp`
with `{"error":"the token has expired","status":401}`, and
`fennec_sync_feed` handed both to the binding as `{"do":"token"}`. vulpes,
an offline app on the native library whose proxy mints five-minute HS256
tokens a device, dropped the stream's last frame in its proxy so that a
device would not take every token's end for a sign-out. A request whose
token's `exp` passed is now answered 401 `{"error":"the token has
expired","code":"token_expired"}` (`access::refusal_code`, read where
`authenticate` builds the refusal, `Response::coded`), and the stream's
last event says the same (`sse::EXPIRED`,
`{"error":..,"status":401,"code":"token_expired"}`). Every other 401 names
no code: a signature no key makes, a `kid` no key has, an issuer, audience
or client not taken, a token not valid yet (`nbf`), one with no `exp` or
one further ahead than `--jwt-max-age`, a malformed one, none -- and the
empty one, which is none ([below](#empty-tokens)). The `exp` is asked after
the signature and whom the token is for (`Access::verify`), so the code is
told only of a token this server took until then: a forged token past its
`exp` is refused for its signature, and one for another audience for that,
the code telling a sender of a token no key here made nothing it did not
know.

**A 401 alone is never a sign-out.** The first form of this told an app
to refresh at `token_expired` and sign out -- deleting the replica -- at
any other 401, and the second to sign out where a token just minted was
refused again. The server keeps no list of revoked tokens, so only the
issuer knows that a session ended: an app asks it for a fresh token at
every 401, whatever the code, and signs out where it refuses to issue one.
A fresh token cures an expiry, a token signed with a key the server has
since dropped (a replica offline past a rotation), a request sent before
any token was handed over, and every expiry from a v0.2.0 server, which
names no code. It cures nothing that minting does not change: a key the
server has not fetched yet (`no key has the token's kid` until the
refresh job's next run, every five minutes in
[auth.html](../../site/content/docs/auth.html)), an `nbf` its clock has not
reached, an issuer, audience or client it does not take. Those a token
minted again at once meets the same -- the "refused again" the second form
signed out at, for a lag a minute would have ended -- and the sync waits
them out (below). The guidance is the same everywhere it is given
(auth.html, sync.html, mobile.html, `fennec.h`, `fennec.d.ts`, the
bindings' READMEs and `TokenRefusal`'s comments).

**A replica is one account's.** Its `persist` key or file path names the
account, and it is never opened for another. Kept through a sign-out for
its writes' sake, a replica opened under one key for every account would,
on a browser two people share, have sent the first's queue under the
second's token and shown the second the first's rows: `sync({persist:
'tasks', token: B})` restored what A left. Both syncs hold it now: a
replica keeps the account of the first token it held -- a JWT's `iss` and
`sub`, read unverified, any other token the server's own -- and a start or
a token of another is refused, the replica kept as it stands
([native-and-sync.md](native-and-sync.md#one-account),
[js-client.md](js-client.md#one-account)). Signing out closes the replica
and keeps it, for that account's next sign-in to send under the keys its
writes kept; deleting it loses them.

**The provider is handed a value, not a flag.** A bool frozen at 1.0 could
carry neither "no token was sent" nor a later code, nor how many tokens
were tried. So the core's action is `{"do":"token","code":..|null,
"had_token":B,"attempt":N}` and every binding hands its provider a
`TokenRefusal` of the same three -- `errorCode`, `hadToken`, `attempt` --
and `expired`, derived from the code: a Swift struct, a Kotlin class that
is not a data class (a `copy` and `componentN`s would freeze its shape), a
Dart class and, in the browser, a frozen object. `attempt` counts the asks
in a row since the server last took the token held (`token_asks`,
`#tokenAsks`): a 2xx to a request carrying it, or a stream it opened
(`answered`). Nothing else resets it. A 408, a 429 or a 5xx may come before
a token is read -- the 503 at the connection ceiling, a router's while a
tenant moves -- and reset there, a fresh token refused, then a 503, then
refused again was a first ask again, the wait (below) never reached. A
code the core does not know is passed on as it came, so a later server's
code reaches an app without a new core. The status says the same while a
token is wanted (below), for an app that hands its tokens over with a
signal rather than a provider.

**A token refused again is asked for again after a wait.** Where the token
handed over at the last ask is refused too, the next ask comes after 1 s
doubling to 60 s, 30% jitter on top (`TOKEN_BACKOFF_MS`, the same numbers
in `#wantToken`), a wait the network's coming back keeps, as it keeps a
server's `retry_after`: the network says nothing of why a token was
refused. A second is the soonest a token minted again could fare better --
an `nbf` a clock or two ahead -- and a minute between asks is what a fleet
of devices can put to an issuer's token endpoint for as long as a key is
not fetched or an audience is wrong, a fix landing within a minute. The
network's own backoff, 250 ms to 15 s, would have asked four times a
minute a device; and with no wait at all, a provider that hands over a
token at every ask, reading no `attempt`, looped -- a 401, a token, a 401
-- at the network's speed. The wait is the core's, held by the scenario
file, rather than each provider's: the provider no longer decides
anything from `attempt`, which a provider written for the second form
ignored.

**An expiry of a token that was good is no escalation.** A fresh token
cures an expiry however many were asked for before, so `token_expired`
started the count at 1 again and asked at once: a token handed over while
the replica was offline may run out before it is sent, and counted as
refused again it would have waited and, under the second form, signed the
user out. That held for every token, one minted expired among them: where
the server's clock runs ahead of the issuer's by a token's lifetime, or an
issuer sets `exp` wrong, every token arrives expired, and each was asked
for at once -- a 401, an issuer's call, a resend, a 401: an issuer's call a
round trip from every device, never a wait (the third review's probe, four
tokens refused for their expiry at the stream's open, was told `attempt` 1
each time). So an expiry starts the count over only for a token that was
good: the one the server took last (`taken`, `#taken`: a 2xx to a request
carrying it, or a stream it opened), which ran out in use, and the first
one handed over since (`untaken`, `#untaken`; the token started with,
before the server took any), which may have run out before it was sent.
Any later token refused for its expiry counts, and the next ask waits; so
does the token already refused for its expiry, handed back as it was
(`expired_gen`, `#expiredGen`) -- a provider reading a cached token by a
clock behind the server's, a token the server took before. A clock ahead
by a token's lifetime is asked at 1 s, 2, 4, ... to a minute, the token
started with and the first after the last one taken asked at once.

**The token just refused, handed over again, keeps the wait.** A token
handed over before the wait for a second ask ran out ended it, as what the
ask would have brought -- the same token too, so an app handing its cached
token back at the status's `errorCode` skipped every wait and resent at the
network's speed. The same token handed over while the wait runs
(`Stage::Delayed`, the page's `#stage`) leaves it running; another token
ends it, as the same one does once the ask is out -- the provider's
answer, which refused again counts.

**A provider that failed is asked again, and one call is out at a time.**
A provider that throws -- its issuer out of reach with the network -- hands
over nothing, and the sync waited for a token no one would ask for again.
`{"online":true}` asks again: the platform's network signal, the page's
`online` event and the bindings' `resume()` at the foreground, which each
binding already sends; not while the wait before an ask runs, which is the
server's refusal. The first form of this asked again wherever the provider
was asked and nothing came, the core unable to tell a provider that failed
from one still at work: each `online` or `resume()` meanwhile started
another call to the issuer, and the late call's token ended the wait the
first one's refusal began. So a binding answers each ask -- with the
token, or with `{"token_failed":"<why>"}` where its provider threw or
handed over an empty token -- and the core asks again at `{"online":true}`
only after the second (`Stage::Failed`; the page's `#tokenFailed`). A
binding calls its provider once at a time besides (`providing`, the page's
`#providing`): the app's own token, handed over and refused while the
provider is at work, makes the core ask again, and that ask is the call's
to answer. The signal was not taken at first: each binding would have had
to send it, through `fennec.h`, and an app's own `setToken` flow has no
failure to tell. Both hold still, and are the price: the three bindings
send it, and an app with no provider, which never fails, goes on at the
token it hands over -- as does a binding written against the earlier
actions, which sends no `token_failed`. A sync stopped asks nothing
(`ask` returns once `stopped`, as `#ask` once `#closed`): an
`{"online":true}` after a stop called a provider for a token no one would
send.

**A provider's failure is told in the status.** Only the page told an app
that its provider threw (`onError`); Swift's `try?`, Kotlin's `runCatching`
and Dart's `onError: (_) {}` swallowed it, the status saying the sync
waited for a token, not that none would come. Every SDK says it now in the
status, its `token` failed and its error `the token provider failed:
<why>` -- written once by the core for the three native bindings from
`{"token_failed":..}`, by `#tokenFailed` in the page, and scenarios hold
both. The status, since every SDK has one (`status()`, Swift's, Kotlin's
and Dart's `SyncStatus`) and only the page an error callback: a callback
in each native SDK would have been three APIs more to freeze at 1.0, told
once, where the status says it until the sync goes on. The page still
hands what the provider threw to `onError`, as it hands every error in the
background -- once the status says the failure: the other way round, a
handler that threw left the ask out for good, and `setOnline(true)` asked
nothing. An empty token is a failure too: the page took it for nothing
handed over and said nothing, and a binding handed it to the core, which
sent the requests with no token, to be refused again.

**While a token is wanted, the status is the token's.** The status has a
member of its own for it, `token`: null while the sync waits on none,
otherwise its `stage` -- `delayed` while the wait before the next ask runs,
`asked` once the provider is asked and no token has come, `failed` where
it threw or handed over none -- and the code, `had_token` and `attempt`
the ask said or, delayed, will say (the core's
`{"stage","code","had_token","attempt"}`; `TokenWait` in every SDK, its
`refusal` the `TokenRefusal`). The first form of this said it in the
status's error alone -- its message, `code`, `had_token` and `attempt`,
the two null during the wait -- set as a fault when the ask was made and
when the provider failed, and any fault set after was written over it: a
stream ending, as streams end offline, where providers fail, left "the
subscription to `tasks` ended: …", the code and the ask's members gone,
while nothing was sent (the fourth review's probes in both runners: a
write's 401 and then the stream dropped, and a 401, the provider's failure
and then a drop). An app reading the error for a failure, or handing its
tokens over at the ask by the status, as sync.html told it to, missed it
and stalled. Nothing about the token is kept as a fault now: `status` says
both from where the ask stands (`want`, `Stage`; the page's `#want`,
`#stage`, `#tokenWhy`), the error the token's -- its message by the stage,
its code the 401's -- whatever failed since, and a stage, since a message
is no contract to freeze. A fault set meanwhile is cleared with the token,
as it was. `delayed` carries the refusal too, where the first form said
none: the stage says what the nulls did, that the provider has not been
asked, and an app at `delayed` hands over nothing -- or another token,
which ends the wait.

**A provider must return.** Nothing bounds a provider's time: it may wait
on a sign-in, an issuer's own retries or a person, and a bound the sync
chose would cut those short or, longer than they take, still leave the app
waiting on a call it cannot see. So a provider that never returns holds
the sync -- `token` `asked`, the one call out, which `resume()`,
`setOnline(true)` and a later refusal call no second time -- and the rule
is the app's, said in sync.html, mobile.html, `fennec.d.ts`, `fennec.h`
and each SDK's README: time out the requests to the issuer, and throw. The
app's own token, handed over meanwhile, gets the sync going whatever the
stage (`signal`, `setToken`); the call still out answers the next ask
when it returns, as a call at work always has.

**A 401 to a token since replaced is no refusal of the token held.** Each
request and stream remembers the token it carried (`Sync::carried`, a
number bumped at each other token handed over; `#carried` in the page), and
a 401 to one sent before the token now held is sent again with that one,
the binding asked nothing (`token_refused`): counted, a write's 401 that
crossed the handover would have made the next ask wait. The same token
handed over again keeps its number, so its refusal is asked about rather
than sent again unasked, which would loop. And a 401 while a token is
already asked for asks nothing more (`want_token` returns while `paused`,
as `#wantToken` did): a stream's end at the `exp` beside a write's 401 is
one question, and asked twice it would count as a token refused again. A
stream that ends while a token is wanted begins no backoff either: nothing
is sent while the sync waits for a token, and the core never began one
there (`retry_stream` returns while `paused`), where the page did -- the
token opened every other stream at once and that one after its backoff.
The page does as the core does now (`#stream`), the token opening it as it
opens the stream a 401 ended.

The code is a member of the body, beside the words: the words are a
person's and may be put otherwise, and a page on another origin reads a
header only where CORS exposes it, while a binding hands the sync core a
body, not headers. `WWW-Authenticate: Bearer error="invalid_token"` (RFC
6750) was the standard's way and was not taken: its `invalid_token` names
an expired, a revoked and a malformed token alike. The core reads the code
alone (`said`), as `web/fennec.js` does: an older server's stream end, the
words without the code, has no code. A separate `do` was not taken either:
each binding switches on `do` and passes over what it does not know, so a
binding written against the earlier actions -- vulpes's, over `fennec.h` --
would have skipped it and left its replica waiting for a token no one was
asked for; reading `do` alone it asks for one at every 401, as it did.

**Every SDK names the body's code `errorCode`.** `code` was taken: Go's
`Error.Code` and .NET's `FennecException.Code` are the status's name
(`unauthorized`), Swift's `FennecError.code`, Kotlin's and Dart's
`FennecException.code` the library's own error kind. So the server's
member is `errorCode` in JavaScript, Swift, Kotlin and Dart (`FennecError`,
`FennecException`, the sync statuses, `TokenRefusal`), `error_code` in
Python and `ErrorCode` in Go and .NET (a stream's error event's too: Go's
through `errorOf`, .NET's `Event.ErrorCode`) -- the name the AWS and Azure
SDKs give a service's code beside the HTTP status. None changes a field
that was there; JavaScript's `FennecError.code`, added in the same pull
request, became `errorCode` before it shipped.

**A stream refused at its open is read before it is cancelled.** The page's
sync first cancelled such a stream, then read its body: on a real fetch the
abort throws the body away, so the provider was told no code
(`#stream`). The body is read first now, the stream's turn checked again,
then cancelled; and the scenario runner's fetch throws a body away at an
abort as a real one does (`answered`), so this class fails there.

Nothing is measured beside it: the stream asks the time where it did, at
the head of each look, the event a constant 23 bytes longer written once a
stream; a request pays nothing until it is refused, and a refusal compares
its words with one constant; the sync notes a token's number at each send,
a branch, and the wait is a timer it asks for only at a token refused
again. `access.rs`'s `only_an_expired_token_is_told_by_its_code` (a
forged, early, malformed, empty and foreign-audience token past its `exp`
or not), `tests/access.rs`'s
`an_expired_token_is_told_by_its_code_and_no_other_refusal_is` (a request,
a stream's open, `/_whoami`) and `a_subscription_ends_when_its_token_expires`
(the stream's end), the core's `a_refusal_code_is_read_from_the_body_alone`,
twenty-seven scenarios both runners play (a stream ended at the `exp` with
the code and without it, a write and a stream's open and `GET /collections`
refused for an expiry, a replica started with no token, a token refused
again asked for after a wait and the count starting over at a 2xx but not
a 503, the wait doubling to its cap, a stream that opens starting the count
over, an expiry after a token handed over offline asked for at once, the
same token handed back refused for its expiry again, fresh tokens each
refused for their expiry asked for after a wait and a token the server
took starting the count over, the same token handed over again during the
wait keeping it, a write's and a stream's 401 to a token since replaced
sent again unasked, a stream's open and `GET /collections` answered 401
after the token was replaced -- an answer the runners hold back -- the same
token handed over again while a write is out, a second 401 while asked, a
provider that failed named by the status and asked again when the network
comes back but never while its ask is out, a token asked for once whatever
the network says, a sync stopped asking nothing, a stream ended while a
token is asked for, during the wait before an ask and after the provider
failed waiting for it and leaving the status the token's, a provider that
never returns held until the app's own token, a code no client knows; each
runner fails a scenario whose sync asks again while an ask is out, and
calls a provider once at a time, as every binding does),
`web/fennec.client.test.js` (`errorCode` on a refusal and a stream's end),
`web/fennec.sync.test.js`'s replicas against a server (an expiry at the
stream's end and at its open on Node's own fetch, a forged token refused
twice, the second ask no sooner than a second later, the provider's failure
in the status -- already when `onError` is told -- and asked again at
`setOnline(true)`, a provider at work called once while the app's own token
is refused, none sent), each binding's provider against a server (Swift,
Kotlin, Dart: a provider that threw named by the status and asked again at
`resume()`, the status's `token` failed, then asked after the wait before
`attempt` 2, a provider at work called once while `resume()` and the app's
own token, refused, ask again) and each SDK's refusal naming its code fail
without it.

## Empty tokens

**An empty token is no token.** Every check reads a request carrying no
`Authorization` as the empty token (`unwrap_or("")` before the constant-time
compare), so an empty token configured matched everyone: an empty
`FENNEC_SHARD_TOKEN` -- an environment file's line left blank -- opened
`/_shard/` and passed the router's check against a public address with no
token, and an empty `--admin-token` opened `/_admin/`. Every token and key
variable is read by one helper in the three binaries, set and empty being
unset (`fennec_abi::given::secret`, `token`), and every token flag given
empty is refused at the start (`--http-token "$TOKEN"` with `TOKEN` unset),
as is an empty JWT secret's file; the library holds an embedder to the same
-- `Config::settled` in each `Server` constructor, `Router::assemble`,
`Replication::new` and `Tenants::replication_token` take an empty token for
none. The archiver's `FENNEC_REPLICATION_TOKEN` is unset when empty and its
`--token` refused, and an empty key file (`--key-file`, `FENNEC_KEY_FILE`)
is refused, never none, which would write an archive in the clear.
`tests/tokens.rs` in fennec-server, fennec-shard and fennec-cli and
fennec-http's `tests/empty_tokens.rs` fail without it. A node also reads
`--admin-token` from `FENNEC_ADMIN_TOKEN` and a router `--replication-token`
from `FENNEC_SHARD_REPLICATION_TOKEN`, the two that had no variable, so no
token need be on a command line `ps` shows.

**Nor is one that is not text, or that no request can carry.** A variable of
raw bytes was read as one not set (`std::env::var(..).ok()`): with
`FENNEC_HTTP_TOKEN="$(openssl rand 32)"`, its `-hex` left out, a server on
loopback asked no request for a token. A token ending in white space -- a
Kubernetes secret made with `echo`, the line's end in it -- is one no request
carries, an `Authorization` line's value ending before it: the start said
`[token]`, and the right token was 401 with every other. Both are refused at
the start (2), the second as a flag too (`given::carried`), as is one holding
a control character, whose request is 400, and one that begins in white
space: a request can carry it, and `curl` does, but every SDK sends a token
without the white space around it
([integrations.md](integrations.md#what-an-sdk-is-given)), so the server that
held it answered each of them 401. The shell is held to the same for
the token it sends, though a server holding `T` took `--token 'T '`, its space
passed over: `FENNEC_REPLICATION_TOKEN` names one token to a node and to its
archiver, and is read one way by both. A JWT secret and the entry's token are
keys, whose signer may hold the same bytes: they are held to being text alone,
and a secret in a file (`--jwt-secret-file`, a hook's, an archive's key) to
beginning with no byte order mark, which an editor saves and shows no one
(`given::unmarked`, [conventions.md](conventions.md#what-a-binary-is-given)):
taken with it, the right token was 401, `the token's signature does not
match`. The variables are read after the arguments, each where no flag was
given for it ([conventions.md](conventions.md#what-a-binary-is-given)).
`tests/tokens.rs` in fennec-server, fennec-shard and fennec-cli fail without
it.

## Short tokens

**A token taken past loopback is 32 bytes at least.** The wait after a
refusal ([http.md](http.md#audit)) is the one brake on guessing a token
online, and it is an address's: 100 ms doubled to 5 s for one address, the
first 100 ms again for the next. Past loopback the guesses come from as many
addresses as a client holds -- an IPv6 /64 is one count now, but a cloud
account or a botnet holds thousands of addresses apart -- and every token flag took any
length: `--http-token secret`, six bytes of a word, falls to a dictionary at
any of those rates, where the JWT secret beside it was held to 32 bytes from
the start (`access::SHORT`). So `fennec-server` and `fennec-shard` refuse at
the start (2), before the file or the directory is opened, a token shorter
than `fennec_http::TOKEN_MIN` (32 bytes) where a listener taking it binds an
address past loopback (`fennec_http::short_token`, of the addresses the
listener is bound on, below): the data and admin tokens on `--http` and `--metrics`,
whose scrape takes both (`metrics::allowed`), the replication token on
`--http` alone, and the router's `--token`, `--entry-token` -- the key of
the entry's mark, which a guess of it forges for any address -- and
`--replication-token` on `--listen`. The refusal names the flag beside
the variable it is also read from (`--http-token (FENNEC_HTTP_TOKEN) is
shorter than 32 bytes, ...`): an environment file's value is as short as a
command line's. `openssl rand -hex 32`, which the refusal and the kit's env
files suggest, makes 64 characters; 32 bytes of anything a person would
type are past a guess at 5 s an address.

Loopback is judged of the addresses the listener is bound on. Each
listener's name is looked up once, as the flags are read
(`fennec_http::Listen::look_up`): the token lengths and `exposed` are judged
of the addresses that lookup answered, and the listener is bound on those
same addresses (`Listen::bind`, `TcpListener::bind(&addrs[..])`;
`Router::bind_on` in fennec-shard). Judged of the flag's text
(`is_remote`) and bound by it again, a name was looked up twice, the second
answer the one bound, and a lookup that failed was taken for loopback: a
short token passed for a name the resolver did not answer at the judgment
and answered with a public address at the bind. A name that cannot be
looked up is judged past loopback now (`Listen::past_loopback`), so a
short token on it is refused, the refusal saying first that the name was
not looked up -- what went wrong, which a refusal naming the length alone
hid; it binds nothing (`binds_past_loopback`), the lookup's error the
bind's. Made as the flags are read, the lookup moved in file mode, whose
listeners are bound after the open (a connection would wait in the backlog
through it): a name the resolver did not answer as the server started -- a
boot before DNS is up -- was looked up again at the bind and could be bound
there, and now fails the start whatever the token, a unit's
`Restart=on-failure` starting it again. The kit's units give `--http` and
`--listen` an address, and start after `network-online.target`. A node
binds before any tenant opens and the router after its directory's open,
so theirs moved by little.

On loopback any length is taken, for a listener this machine alone
reaches: `make server TOKEN=secret`, the README's first server, runs as it
is, as does every test's `secret` on 127.0.0.1. Behind a proxy or a router
it is reached from past this machine, and 32 bytes are owed there too: a
TLS proxy in front of a server on 127.0.0.1
(`site/content/docs/server.html#behind-a-proxy`), or a public router
relaying to nodes on 127.0.0.1, hands the listener the length was judged by every
guess the Internet sends -- and behind a plain proxy each refusal is counted
by the proxy's 127.0.0.1, the connection's peer, which only a router's and
the entry's marks name otherwise ([http.md](http.md#audit)), so any client's
good token clears the one count every guess shares. The flags cannot tell
such a deployment from a laptop's, so the server says so: the lengths are
judged once, at the start, and where one was taken short on loopback
(`fennec_http::kept_short`) the first request carrying `Forwarded`,
`X-Forwarded-For` or `X-Forwarded-Host` -- what Caddy and Traefik send of
their own, nginx where told, and the router on every forward
(`cors::FORWARDED_HOST`) -- logs one warning naming the flags
(`fennec_http::proxied`). A server whose tokens are long pays a relaxed load
and a branch a request for it, the look at the headers out of line
(`#[cold]`), and the flag is let go by the warning, so a short one's
server pays the same after it. Warned, never refused: a client may send
the headers itself, and nginx's plain `proxy_pass` sends none, so a header
is a hint about the deployment, never a judgment of the request.
`--insecure` waives nothing: it lets a server listen past loopback with no
token, which its name says, where a short token looks like protection and
is not. The library leaves its embedder's tokens alone -- `Server::bind`
and `Router::bind` refuse no token past loopback, as before, and a short
one is the embedder's to choose, as `insecure` is.

A webhook's secret has no minimum, and is warned of the same way: a hook
whose secret is shorter than 32 bytes as its file or its `PUT` gave it
(`Hook::short`) is said at the start where `--http` is past loopback,
naming the hook, joins the tokens' warning on loopback, and, set for a
tenant through `PUT /_admin/tenants/<t>/hooks/<h>` or its whole set
through `hook-secrets`, is said in the node's log as it is set
(`tenant_hooks::said_short`) -- never the secret. Not refused: Stripe's and
Svix's secrets are their senders' to make, and a refusal would leave a hook
with none until the sender's settings changed; GitHub's is a person's
choice, which can be a word, and a word is guessed offline from one event
it signed, whatever waits online. Counted as the sender shows it, `whsec_`
and all: a Standard Webhooks key of 24 bytes, Svix's, is 38 bytes shown,
and counted decoded every Svix secret would be warned of.

The failure table that waits a guess out costs a tail of its own: a
refusal looks at three places of its queue on the whole (`Table::kept`),
but the one that finds the queue past half as many again as the counts
sweeps all of it -- 15 002 places of a full table, a lookup in the counts
each -- under the table's one mutex, which every verified token takes
while a count is held, once every 5 000 refusals at most. Measured on a
copy of its structures, the rounds ending in that refusal against the same
rounds stopped one short: 4.4 million instructions a sweep (`/usr/bin/time
-l`, two pairs within 0.3%), some 290 a place, the SipHash of the key
most of it: under a millisecond at two instructions a cycle and 3 GHz,
an estimate rather than a timing, the machine it was counted on too
loaded to time it.

Rejected: *16 bytes*, the plan's other option -- 16 random bytes hold, but
16 bytes of a word do not, and the minimum is met by people choosing a
token, not by a generator; 32 is the JWT secret's already. *A token's
entropy* read from its characters: a guess about a guess. *Loopback held
too*: every local test, `make server TOKEN=secret` and the docs' first runs
would need 32 bytes for no attacker. *The router refusing a node's short
admin token* as `PUT /_shard/nodes` records it: a node past loopback
refuses its own as it starts, so the router never holds one that is short
there.

It changed the CLI contract before 1.0 froze it (the 1.0 plan's G51): a
deployment that listened past loopback with a shorter token stops at the
start, its log naming the flag. The kit's own already made theirs long
(`secrets.token_hex(16)` in the drill and `deploy/test/units.py`,
`token_urlsafe(32)` in the power-cut rigs, 32 random bytes in the desktop
app); the language and Python integration runs, `make grafana-check` and the
compose files' examples were given 32 bytes or more. `tests/tokens.rs` in
fennec-server (each flag and its variable past loopback, exiting 2, the
data and admin tokens refused on `--metrics` alone past it, a name not
looked up judged past loopback, 32 bytes passing on an address no machine
holds, short ones on loopback, the warning through a proxy once, each
header first to a server of its own, and never for long tokens) and in
fennec-shard (its three likewise, and the router's warning at each header),
`a_short_secret_is_warned_of_and_taken` and
`a_tenants_short_secret_is_said_as_it_is_set` in fennec-server's
`tests/hooks.rs`, and `a_token_past_loopback_is_32_bytes_at_least`,
`a_name_not_looked_up_is_judged_past_loopback` and
`the_address_bound_is_the_one_judged` in fennec-http's `lib.rs`, fail
without it. Each server test strips the `FENNEC_*_TOKEN` variables it
inherited (`support::without_tokens`): one a developer's shell exports
stood in for a flag a test left out.
