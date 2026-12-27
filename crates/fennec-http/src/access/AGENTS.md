# AGENTS.md

fennec-http's access -- scoped tokens and their rules, field lists, the server's own collections, tenant binding, whom a token is for and its expiry -- for code in `crates/fennec-http/src/access.rs` and `crates/fennec-http/src/access/`, which binds fennec-core's hooks (`plugin::Hook`, `Check`), its `Filter` -- the order it tests an `and`'s terms in -- and its own collections' names (`declared::OWN`) too, and how a replica's sync reads a 401 (`fennec_abi::sync`, `web/fennec.js`); the rest of fennec-http's rules are in [its AGENTS.md](../../AGENTS.md), the rules every change meets in the root's [AGENTS.md](../../../../AGENTS.md). It is written from CLAUDE.md by `make agents-md`: edit that one.

## Invariants

### Access

**[A scoped token is held to its rules at every level, twice for
writes.](../../../../docs/design/access.md#scoped-tokens)** A new path that runs a
statement must go through `scoped()` or it reads everything. The rules are
tested before any term of the caller's: ANDed in first wherever they meet
one (`access::and`), so a term that fails never runs over a row they hide,
and an upsert's row is judged before its `else set` reads it
(`Hook::before_upsert`). The order is fennec-core's to keep: it tests an
`and`'s terms that may fail as written, each after every term before it
(`Filter::bind`, `Test::And`, `Chain`, `Filter::without`), only a
term that cannot fail (`Test::rank`) moving ahead of them, and `@ttl`'s
`alive` first (`answer_filter`); a planner ordering terms by cost must keep
it, or a failing term is an oracle again. `explain` is the server
token's (403): a plan counts rows before the rules hold them. A scoped
write outside `within()` goes unchecked, so only a named statement's call runs
one there (`run_as`), and a binding's writes, which the `Check` hook passes
over (`Hook::writer_only`) once `Hook::waking` judged it -- a row passing
its condition or not where that reads a field the token is not shown
(`Scope::reads_unshown`): a `wake` line
grants it (`* wake` refused), its body reaches no `append-only` collection
(403, the audit's `unwoken` line naming it), its runs charged to
`--call-rate` (`calls::charge_runs`), and `judge_call` holds a body to the
same. A write over a row meets `before_overwrite` with the
row as it was, judging `update(a, b)` and transitions (`new.`, granting
`update` alone); a field no rule granting `update` names is refused
before any row is read (`Scope::assignable`), a `set`'s and an upsert's
`else set`, so the answer is never a row's; `append-only` binds every scoped token. Scoped, a stream
tells deletions only of ids it sent, a poll's tag digests its answer
(`content_tag`) and `match` scores its rows alone (`Match::within`); the
algorithm is the key's, never the token's, and a header naming `crit`,
whatever it lists, is refused before the signature (`Access::check`, [no
extension is understood](../../../../docs/design/access.md#a-header-naming-crit)).
A claim held as `null`, `""` or
a value its rule cannot compare (`usable`) is one the token lacks: its rule
does not apply, binding no filter. A claim a rule compares by -- in an order,
a `!=`, and under a `not` an `=`, an `in` or a list claim's `has` -- and a
value the rule writes in an order (once, as the policy is read,
`hold_written`) hold the other side to their kind under any number of `not`s
(`kind_held`, `listed_held`), a row with no value answering as the rule
written out; the engine reads the edges a field's type answers away as it
binds a filter (`engine::edges`), so no row is asked them. The log names a
declared field of another kind than its rule's value, and which rows the
condition lets through
(`miskinded`, `calls::log_unheld`), as it does an `append-only` line naming no
collection, a tenant's lines once (`Access::unsaid`); an inner `get`'s rules
are bound for the `not`s it stands under (`hold`). To a write's rule a field
the row leaves out is `null` and one its collection does not have a 404, as to
a read's (`read`): a `!=` over a misspelt name let in every row; a rule that
cannot answer admits nothing, and keeps out nothing another admits
(`Unanswered`). What a rule fixes, a field or a path, is filled in where a
document leaves it out and never written over (`gives`). A rule's list of
numbers is kept as written, so a row is asked a rule through `over`, never
`eval` alone. Refused at
startup, each a line read as less than it says: a claim inside a text
(`unquoted`), a whole grant beside its field list, anything but one
collection's name or `*` (`one_collection`), a list of roles (`role_of`) and a
byte order mark; and a claim in a
call or arithmetic (`like`'s pattern aside) or compared in order inside a
value (`claims_held`), an inner `get` standing anywhere but under `and`,
`or` and `not` -- `(... in (get ...)) = false`, a call's argument, which
has no `not` to bind it by -- or in an inner `get` anywhere but its `where`
(`inner_gets`), a policy writing its own `$<n>`, and a clause after a
rule's `where`, which no rule applies (`rule`). A tenant claim
naming no tenant reaches none; a `sub` of `""`, or one no string, is no
subject, a refusal needing one saying which (`sub_not_text`).

**[A field a read rule withholds is held out of what a statement
does.](../../../../docs/design/access.md#field-lists)** `fields::hold` and
`fields::write` guard or refuse (403) each use of it before the rules are
ANDed in, by the rows the use reaches (`Reach`: a disjunctive facet's, its
own filter's), a level let read one for the rule its `where` holds then held
to the rows showing it, ahead of every term of the `where` (`View::narrow`),
a rule reading another collection held by no `where` (`View::holdable`).
A name is what the engine reads at its place: an `order` key a column of the
list over groups alone (`View::ordered`), a group's key and a `having`'s name
by fennec-core's own `group_keys` and `having_folds` (`View::folded`); and a
rule is asked of a row's fields, never of a column the list gives a field's
name (`View::answer`). A field a `set` names that its row withholds is judged
as one it changes, whatever the row holds, and before a path into it is
written (`Scope::guesses`, `Scope::unread`, `Hook::before_path`). A withheld
field is `null` in a row (`Scope::shown`), absent from every schema
answer (`Scope::shown_schema`) and refused by name as a missing one -- over
REST before the route's word on its type is told, by what the request says
alone, whatever the clause, the value or the schema (`rules_refuse`): a
clause or a body's member that names a field joins `api::fields_read`, and
a field picked for a token is one it is shown (`shown_fields`) -- and a
stream sends no row a write left showing the same (`sse::Seen`). A
stream's own `select` opens nothing a rule withholds: its digests are kept
wherever a read rule of its token names fields of the collection
(`Scope::withholds`), not only where a column is masked, and a live
query's stream (`where=false`) digests its rows as shown, sending none
(`a_streams_own_select_opens_nothing_a_rule_withholds`, in `sse::tests`
and `tests/fields.rs`): their ids alone read, each digested off its
stored bytes (`Scope::stored_rows`), a field no rule admitting the row
lists a `null`'s byte by the test a masked row takes (`admitted`), never
read whole and masked
(`a_live_query_digests_what_its_token_is_shown_off_the_stored_bytes`).

**[A rule may read another collection, answered before each
statement.](../../../../docs/design/access.md#rules-reading-another-collection)**
Its `in` lists are answered under each lock (`Scope::bound`), the scope
`Check`, the mask and streams use; a list past `MAX_CLAIM_VALUES` is
refused naming its rule, never cut, nor made of the rows read before the
bound stopped its `get`, nor of a group's one value where `in` tells its
values apart -- a `nocase` or json field is read row by row (`listed`,
`grouped_whole`) -- and rules reading each other's collections, a `*` rule
reading one, `new.` or `expired()` in one, or a ranking in one, a page and
not a set (`ranking`), are refused at startup (`ring`, `inner_gets`). A stream's filter reading another collection -- a rule's, or the
shape's own inner `get`, any token's -- is answered again at each look
after a write to what it reads, once a row of it reached its `@ttl`, or
a second after the read answering it ended where it reads the time -- the
stream wakes for both (`sse::Reach`), and writes its keep-alive once one
passed with nothing written, whatever woke it -- on a pin where a query of
it would be (`sse::look`); the shape runs again only where it moved, its
rows sent as a diff against those it was sent (`enter_and_leave`).

**[A collection whose name starts with `_` is the server's, out of every
rule's reach.](../../../../docs/design/access.md#the-servers-own-collections)**
`*` reaches every other (`access::covers`, `declared::own`); a rule naming
or reading one is refused at startup, and a scoped token is answered as
for a missing collection on every route -- as for any it is granted
nothing on, whatever a REST request's route read of the schemas its path
and each `lookup` level name (`path_refusal`), a subscription's inner
`get` held to the rules (`Scope::subscribed`). The server's token reads
them, and `scoped()` refuses its statement making, changing, compacting
or writing one (`access::own_refused`), as the schema routes a
description declaring one (`own_described`, off the body, before the
write rate) or a migration still to run reaching one (`own_migrations`,
under the lock; one recorded is not asked). The server
writes its own through the engine, never a statement; a new one is
`_`-named and listed in `declared::OWN`.

**[A token is bound to the tenant it
names.](../../../../docs/design/access.md#tenant-binding)** `route_tenant` asks it,
and no route below `/t/<t>/` may skip it -- a hook's event alone, whose
signature it asks in the token's place, against that tenant's secrets,
before the tenant is looked up; every tenant's database installs the
`Check` hook (`Tenants::check_scoped_writes`).

**[A token is taken only from the issuers, for the audiences and clients,
a server was told.](../../../../docs/design/access.md#whom-a-token-is-for)**
`Demands::whom` asks `iss`, `aud` and `azp` (else `client_id`) in
`Access::check`, which refuses an `exp` or an `nbf` that is no number
beside it, after the signature and before a token is kept, so every
route meets it through `authenticate`; a refusal is 401 naming the check,
never the token's value, as its audit line does (`audit::refusal`), and
clears no wait. A server told none takes every token its keys sign (said at
the start under `--jwt-keys`); a `--jwt-*` flag without keys is refused. A policy names top-level claims alone, quoted
where not a word (`claim_name`): a path into a nested object, or an
unquoted name running into `-` or `:`, is refused at startup, never read; a
role is the word after the last `for` or a quoted name (`role_of`).

**[A token past its `exp` is told so by a code, and no other refusal
is.](../../../../docs/design/access.md#expired-tokens)** A request whose
token's `exp` passed is answered 401 `{"error":"the token has
expired","code":"token_expired"}` (`refusal_code`, in `authenticate`), and
a stream ended at the `exp` says the same (`sse::EXPIRED`); the `exp` is
asked after the signature and whom the token is for (`Access::verify`), so
the code is told only of a token this server took until then. A client
reads the code alone, never the words, and no 401 is a sign-out: the
server keeps no list of revoked tokens, so an app asks its issuer at every
one and signs out where the issuer refuses. So a replica's sync hands its
provider the code, whether the refused request carried a token and the
asks in a row since the server took the token held -- a 2xx or a stream
opened, never a 408, 429 or 5xx (`TokenRefusal`, the token action's
`code`, `had_token`, `attempt`) -- asks once while it waits, after 1 s
doubling to 60 s where the token handed over was refused too, a wait the
same token handed over again does not end (an expiry starting at 1 only
for the token the server took last or the first handed over since, never
for one already refused for its expiry), one ask out at a time -- a
binding calls its provider once at a time, bounding none, and answers with
the token or `{"token_failed":..}`, which the status's `token` tells in
every SDK (its stage, said from the ask: no fault set since hides it) --
again at `{"online":true}` only after that, nothing once stopped, and
sends a request refused for a token since replaced again, unasked
(`fennec_abi::sync`, `web/fennec.js`, held by the scenario file); a
replica is one account's, its key or path naming it; every SDK names the
code `errorCode`.

**[An empty token is no token.](../../../../docs/design/access.md#empty-tokens)**
The three binaries read every variable but a host's name, a label, through
`fennec_abi::given`, never `std::env::var(..).ok()`: set empty it is unset,
set to what is not text it is refused, never taken for one not set. A token
flag, a JWT secret's file or a key file given empty is refused at the start,
as are a token no request can carry (`given::carried`: white space at
either end, a control character) and a secret's file behind a byte order mark
(`given::unmarked`), none of them saying the value; a library constructor
takes an empty token as none (`Config::settled`).

**[A token taken past loopback is 32 bytes at least.](../../../../docs/design/access.md#short-tokens)**
`fennec-server` and `fennec-shard` refuse at the start, before anything is
opened, a token shorter than `TOKEN_MIN` where a listener taking it binds
past loopback (`fennec_http::short_token`), naming the flag, its variable
and the minimum: `--http-token` and `--admin-token` on `--http` and
`--metrics`, `--replication-token` on `--http`, the router's `--token`,
`--entry-token` and `--replication-token` on `--listen`. A new token flag
joins those lists. Loopback is judged of the addresses the listener is
bound on, its name looked up once (`fennec_http::Listen`), never bound by
its text again, and a name not looked up is past loopback. On loopback any
length is taken (`make server TOKEN=secret`), one shorter warned of once,
at the first request a proxy or a router sent (`kept_short`, `proxied`: a
load and a branch a request, nothing refused), as is a hook's secret
shorter (`Hook::short`); `--insecure` waives nothing.
