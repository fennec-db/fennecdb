# Quotas and retries

The long form of the invariants [crates/fennec-http/CLAUDE.md](../../crates/fennec-http/CLAUDE.md) lists under *Quotas and retries*: a tenant's quotas, how the sync meets them, a scoped caller's request rate, and the wait every 503 names. Each section below is a paragraph moved word for word from CLAUDE.md, which keeps its rule in a few sentences and links here; "above" and "below" in them refer to the order the invariants had there, which [README.md](README.md#the-original-order) lists.

## Tenant quotas

**A tenant is held to its quota by its node, a block as it lands**
(`fennec_http::quota`, `fennec_core::engine::limit`). A node's tenants
share its disk, memory and threads, and only `--max-connections` and
`--max-memory` bounded them together. The node's flags
(`--tenant-max-bytes`, `-rows`, `-streams`, `-requests`,
`--tenant-writes-per-sec`, `--tenant-write-bytes-per-sec`) are every
tenant's, and a tenant's own set (`PUT /_admin/tenants/<t>/quota`, kept as
`<t>.quota` beside its file, written beside and renamed) goes over them, 0
for none. The file's bytes (`appended`, no system call) and the rows of
its collections (`Database::documents`, the `_`-named being the server's)
are asked as each block lands (`Database::set_limit`, a `Landing`): the
record's length is known to the byte there, so a block that would take the
file past its quota is put back as a failed one is, 507 -- asked before
the write ran, one `set` over every row would double a file at 99% of it
-- and so is each spill of a block past 16 MB, before it is written, or
every refused block left its spills dead in the file past the quota. A
block that only takes away (`grows` false: deletes, a drop, the server's
own rows, a keyed `del`'s key among them) always lands and a `compact`
always runs, and a file within a quarter of its quota is compacted by the
node once an eighth of the quota is dead (`link::quota_policy`), where the
policy every file has waits for 64 MB and a tenant at a 10 MB quota would
have deleted to no avail. Streams (subscriptions, `/_changes` waits,
`Fennec-After` waits -- once `after` has looked and must wait, its `slot`
taken then: taken for every request sent with the header, a tenant whose
live queries' subscriptions filled its quota, 25 of a default node's
connections, had every read after a write the node held refused 429, each
run of a live query reading near and every SDK's read-your-writes read
that reached home, `tests/quotas.rs` failing with the slot taken first;
a request without the header looks once as before: `make requests-bench`
in three ABBA quartets under the bench lock at loads of 3.4-4.9, a row by
id 0.022 ms p50 in every run either way, eight clients 143.6-147.2k a
second against main's 143.9-147.4k, a put 0.022-0.023 ms and 124.9-129.2k
against 0.022-0.023 and 127.5-128.6k, one branch run at a load of 4.7 left
out), held writes (`held`, `Fennec-Wait`'s: a plan sizes how
many workers wait apart from how many dashboards stream, and counted
together forty couriers waiting left a dispatcher's map no stream to open)
and requests in flight are counters a request takes in `serve_connection`,
`respond` and `handle_tenant`, only where the quota is set; rows and bytes
written a second are token buckets a second deep, a write let through
where it is known to be one (`quota::writing`, a thread-local as
`access::within` is) while a row's worth is left, and charged by the limit
as it lands -- the record's writes to the app's collections
(`Landing::writes`, `Database::app_writes`: an `Idempotency-Key`'s row is
the server's), on a request's own thread alone (`writing_here`: the sweep,
a compact, a replica's apply are the node's) -- so a write larger than a
second's worth goes through, the next waits its debt out, and a write that
wrote nothing costs nothing: taken as a write started, 45 claims held at
once by a fleet on a small plan were refused for `writes` before any for
being held. A held claim the rate refuses as it is to run stays held
(`Ticket::pause`, `rated_out`, `Held::write_wait`) and runs once a row's
worth is back, rather than come back at the end of every group. 429 with
`Retry-After` in whole seconds rounded up, as HTTP has it, and
`retry_after_ms` the wait itself (`quota::millis`): a bucket of 600 a
second refills a row in 1.7 ms, and fifty couriers told a second waited
fifty seconds between them. On a `--dir` node that sets neither
`--tenant-max-streams` nor `--tenant-max-held`, each is a quarter of
`--max-connections` (`quota::shared`, logged at the start): every stream
and held write is a connection and its thread, `--http-max-streams` counts
a database's own -- each tenant's on a node, not all of theirs together --
and nothing counted a tenant's held writes, so a hundred workers of one
tenant took every connection of a default node and its neighbours were
answered 503. A tenant's stream its quota counts is held to the quota
alone, not to `--http-max-streams` too, which bounds a tenant whose quota
bounds no stream ([http.md](http.md#connections-without-a-thread)): a
quota of 160 above the hub's 64 was taken and could not be reached.
Every refusal carries `Fennec-Quota`
and `"quota"` (with `"retry_after"`, a rate's `"retry_after_ms"` too, which
SDKs reading no header take),
and `quota::noted` counts it by quota (`fennec_quota_refused_total`, never
a tenant label) and logs it as an audit `quota` event; its message names
the bound, never what the tenant holds, so a scoped user is told the
tenant is full and not how many rows the others make. Left out: memory
(`memory_bytes` counts what has been built, which a read changes), a
statement's time (the engine stops no scan) and rows per collection. The
router enforces nothing -- it parses no query, and a tenant lives on one
node -- but keeps each tenant's quota in its directory's `quotas` and
sends it to the tenant's node, standby and replica, to a move's target
before the flip, and to a promoted copy again. A `PUT` replaces the set
whole, `{}` leaving every kind the node's, and one with no body, read as `{}`
until 1.0, is refused (400, `Set::parse`): `curl -d "$QUOTA"` with the
variable unset lifted a tenant's limits and said 200. The file beside the
tenant's is read as it was, an empty one as nothing set, so that no tenant
that opened stays shut. The tests hold eight
writers to a file's quota and eight to a rows quota exactly, and a tenant
at its streams or requests quota beside another answered, by what each is
answered. A lone put held to bytes and rows took 593 ns against 566 in
process, and 618 with the bytes bucket's mutex and clock besides; over
HTTP a tenant with every quota answered as one with none, reads 20.9 us
either way and writes 23.7 against 23.6 (`make quota-bench`, in turns).
And a tenant with none costs nothing measurable: against main in ABBA
turns, `make requests-bench`'s one client stayed 0.021-0.022 ms a row by
id and 0.020-0.023 a put (main 0.022-0.029 and 0.022-0.029), eight
clients' 137-144k and 115-121k a second inside main's 122-143k and
89-153k; `make shard-bench`'s tenant request 19.5-21.7 us straight to the
node and 43.7-46.0 through the router, main 19.9-21.8 and 43.6-45.7, in
twelve runs before the machine grew busy. The limit is native only, as the
fence is: the browser module grew 63 bytes, the new error's words, and
brotli made it 49 smaller.

## Quotas in the sync

**A tenant's quota is a refusal where waiting makes no room, a wait the
server names otherwise.** A synced write a tenant node refused 507 for its
quota of `bytes` or `rows` was retried as a 5xx: room comes only from
deletes, and writes go in order, so every write after it -- the delete
that would make the room among them, which the engine lands on a tenant
past its quota (`engine/limit.rs`) -- waited behind it for good, and the
app was never told. A 507 whose body names a `quota` is a refusal now
(`Sync::on_answer`, `#pump`): put back, `refused` and `onRefused` told
with the quota, the queue going on; one naming none -- `--max-memory`'s,
which a handover or an idle tenant's close brings back under, or a
proxy's -- is waited out as a 5xx. A retried answer's `retry_after_ms`,
the wait itself where the body says it, or its `retry_after` otherwise, is
waited where it is longer than the backoff (a scenario holds both runners
to a 2 ms wait waited as the backoff's 250 and a 900 ms one as itself; every
SDK's error reads the milliseconds first, Go's and .NET's as a duration), never cut to the backoff's 15
s and an hour at most (`RETRY_AFTER_MAX_MS`: a browser's `setTimeout`
fires at once past 2^31 ms), the 30% jitter on top, since a bucket tells
every client it refused in one moment the same wait. A stream a 429 of
`streams` refuses waits the same way, its shape not `connected`: the
status reads `offline`, as for the network, its error naming the quota
(`error.quota`, JS `status()[i].quota`) rather than a state of its own --
why a replica is not live is the error's to say, as a 401's is. `online`
forgets the backoff but keeps a server's wait (each timer flagged, the
third member of `Sync::timers`, `#wait`'s `server`) and lets the streams
open past a write held so. Both runners read the body, not the headers:
`Sync::response` is handed a body, a header would be a parameter more
through the C ABI and three bindings, and a page on another origin reads
`Retry-After` only where CORS lists it -- so every 503 says it in its body
too (below). Five scenarios hold both runners to it, and the Swift,
Kotlin, Dart and browser tests a real tenant node at its rows quota: the
insert refused naming `rows`, the keyed delete behind it landing.
`fennec.js` grew 99.4 -> 102.4 KB, 27.0 -> 27.9 KB brotli, 0.26 KB of
that code (minified, 12.2 -> 12.5 KB); the native library's code 2.3 KB,
its file 16 bytes on aarch64-apple-darwin; the browser module not by a
byte, the sync being outside it.

## A caller's request rate

**A scoped caller is held to `--request-rate` before anything runs**
(`fennec_http::rate`). A tenant's quotas bound the tenant as a whole, and
`--call-rate` only a named statement's calls: one user of an app, holding
a scoped token, could ask a node for reads, writes, subscriptions and
MCP as fast as one connection goes -- some 45 000 a second for a row by
id -- and take the node from every neighbour. `--request-rate` (1 000 a
second unless told, 0 for none) is a token bucket per caller per
database: the caller a scoped token's issuer and subject
(`Scope::caller`), as `--call-rate`'s is -- a `sub` is unique only within
its issuer's, and names a person within its tenant alone -- and the
database the request runs in, a tenant's own on a node, its file's
`Database` by address. A token naming no `sub` is counted with every
other of its issuer's there.

*Where it is charged.* In `authenticate`, as a scoped token checks out
and only where the request's database is handed in: `handle` (every
route of a file's server and of a tenant -- REST, `/query`, `/batch`,
`/_call`, `/_schema`), MCP's endpoint (`mcp::admit`), a subscription as it
opens (once, however long it streams) and `/_whoami`. The checks asked
again with no database charge nothing -- a tenant's binding before its
lookup (`route_tenant`), a `Fennec-After` request's before its wait
(`admitted`), so a request waiting for a write is charged once, as
`handle` takes it after the wait -- and neither does a held write's run
after its first (`rate::again`, set by `respond` around it): a client's
one request held through ten wakes would otherwise spend eleven of its
second, and be answered 429 at the run past them, the rows it waited for
found. Not charged: `/_changes`, which refuses a scoped token (403) before
it reads anything; a node's root `/_whoami`, which reads no database; the
admin, replication and hook routes, which take no scoped token. The 429
goes back as `authenticate`'s refusal, before the request's body is
parsed, a statement planned or a lock taken: nothing ran, so the clients'
rule sends it again after the wait ([js-client.md](js-client.md#retries)),
and a replica's sync waits it out as any 429 (`Sync::on_answer`). Its body
says the wait to the millisecond (`retry_after_ms`), beside `Retry-After`
in whole seconds and `retry_after`: a bucket of 1 000 a second refills a
request in a millisecond, and a client told a second waits a thousand
times too long. Never `completed`: nothing landed. The token was
verified, so the refusal waits for nothing (`audit::verified`) and writes
no audit line -- a caller past its rate is the one client the log would
fill with lines -- but is counted (`fennec_request_rate_refused_total`)
for an operator to see a bound biting.

*How it composes.* A call is a request and a call: charged to
`--request-rate` as its token is verified, then to `--call-rate` once its
statement is parsed, two buckets, so a `--request-rate` below
`--call-rate` bounds calls at it, and a request its call's bucket refuses
has still spent its request. An MCP POST is a request, its `tools/call`
also charged to `--mcp-calls-per-sec` (`mcp::admitted`, by subject, the
server's token by address) -- a model's turn, rarer and costlier than a
request. A tenant's quotas (`requests` in flight, `writes` a second, ...)
bound the tenant whatever its callers do; this bounds each caller inside
it. Behind a router a tenant's requests are counted on the node that
answers them, the router enforcing nothing and passing the 429 and its
headers through as it passes every answer; a marked read a tenant's
read replica answers is counted there, in that copy's database.

*The default.* 1 000 a second is ten times `--call-rate`'s 100 (a call is
a write path, a request most often a read), and a bucket holds a second's
worth: a page opening with fifty requests, a search box asking at every
keystroke and a dozen live queries stay under a tenth of it, while a
caller in a loop gets a fiftieth of what one connection can ask. A service
asking more says so with `--request-rate 0`, or asks with the server's
token, which is never held.

*One token for a backend.* A backend that holds one scoped token for every
user it serves is one caller: its users' requests share one bucket, and
past 1 000 a second all of them are answered 429. The ledger example's
server is one: its CI tests drive sixteen clients through the app's one
backend token as fast as it goes, and on a fast runner met the bound (#573,
which runs that node with `--request-rate 0`). That is the
bound as written: behind one token the server cannot tell the users apart.
The ways out are the operator's -- a token for each user (each its own
caller, held to its own rules), `--request-rate` raised to the backend's
peak or `0`, or the server's token where the backend needs no rules --
and `fennec_request_rate_refused_total` rising is the sign it bites. Not
built: a bound a token's role names (a rate for a role, or a role left
unheld), more configuration for a case the flag already answers; it waits
for an operator whose one server holds both a backend's token and its
users' own, where neither a raised flag nor `0` fits both.

*The table.* `--call-rate` kept its callers in one `Mutex`, asked only by
a call; asked by every scoped request, one lock would be a line every
core's requests pass through in turn. Both rates' tables are cut into
sixteen locks by the key (`rate::Table`), as the verified tokens' cache
is, a lock held for a lookup and a few floats. The key is built on the
stack -- the database's address, the issuer, a nul, the subject --
where `--call-rate`'s was a `String` formatted for each call. Each lock's
callers are one map, swept once a window of those who did not ask for
one, their buckets full again by then (`Held::take`'s `retain`, some tens
of microseconds over a few thousand entries, for the one request that
comes upon it). `--call-rate`'s were two generations a turn apart, every
caller's entry moved from the older map to the newer as it next called: a
hash, a free and the newer map grown again by doubling, for each caller
every second, which the first trace of a scoped request caught (+4 561
instructions in that one call, 2 915 of them the allocator's). The map
hashes with a 128-bit multiply fold under a seed `RandomState` draws for
each lock (`Seeded`): SipHash took some 290 instructions a 40-byte key,
more than the rest of the charge, and a key is a signed token's issuer and
subject, a lock holding a few thousand at most, so a seed no client sees is
defence enough against keys chosen to meet. A bucket's time is seconds
since its lock's map was made, an `f64`: one clock read and one
subtraction a charge, where `Instant`s took three, each a `timespec`'s
carry. `--request-rate`'s table holds 65 536 callers (some 100 bytes
each, 6.5 MB at the full), and past that lets a new caller through
unheld, where `--call-rate`'s 16 384 make a newcomer wait for the sweep:
a bound on by default must not turn a busy server's next user away for
the table's size, nor let a holder of many tokens fill it and refuse
everyone else, and a caller still counting is never forgotten, so none
resets its own bucket by flooding either.

*Out of scope.* Requests with no token, and those of the server's own
token, are not counted by address: there is no anonymous or per-IP limit.
A server that asks for no token answers whoever reaches it, and one that
asks has refused a client without one before any rate is asked (401, the
wait after a refused token slowing a guesser); limiting addresses is the
proxy's or the CDN's in front, which sees them before a connection is a
thread here. Only `/_mcp` holds the server's token's callers by address,
for its own tool calls.

*What it costs.* Instructions a request through `handle`, a row by id
(`make instr-compare EXAMPLE=rows MODES=scoped,token,get`, each build as
eight re-signed identities of seven runs, the mean of their medians): a
scoped token, one of 1 000 subjects in turn, 31 347 on main and 31 931
here, +584 (+1.9%, SE 73), where the first cut -- SipHash, `Instant`s and
two generations -- was +783; the server's token 26 247 and 26 292 (+44, SE
64) and a server asking none 24 664 and 24 607 (-57, SE 67), each inside
two standard errors: they pass `rate::admitted` by. The +584 is the
caller's key (some 110), the lock and its clock (some 90 and the
system's mutex), the hash and the probe, the bucket's floats. Under load,
eight keep-alive connections asking a server in the same process for
three seconds (`make request-rate-bench`, ABBA turns, each started under
a load of 3, none discarded), scoped requests went 57 544 a second at
the median of nine runs against main's 57 800 (-0.44%; head 56 743-57 948,
main 57 034-58 071, main's own runs 1.8% apart), p50 135.8 against 135.0
us and p99 253 against 249; the server's token 57 955 against 57 925 in
six runs each. Sixteen threads on eight cores there, every one busy: what
a request costs in CPU shows whole, and the half a percent is the +584
instructions, not threads waiting on one another at the locks.

## A request's rows

**A scoped caller's request examines at most `--request-max-rows` rows**
(10 000 000 unless told, 0 for none), its statements together -- a
`/batch`'s share one budget -- counted where a call's are (`examine`: a
scan, an index or an ordered walk handing rows over, a `lookup`'s probes,
`near`'s rows) and refused past it as a query error, 400, naming the bound
and the flag (a Durable Object's module, which has none, its class's
`limits.rows`); a write it stopped is put back as any statement's error puts
it back, and nothing is cut. `--request-rate` bounds how often one caller
asks, `--mcp-max-rows` and `--http-max-answer-bytes` what an answer
holds; nothing bounded what one request reads to make it. A read token
could ask for ten unindexed facets over a million rows (815 ms of a core,
charged nothing), a thousand facets on json paths over 100 000 rows from
a 20 KB statement (7.5 s), a `match` of a word every row holds (20 ms
for 10 rows, the walk bounded only by the index), an exact `near` over a
million vectors (charged its 10 rows).

*Where it is held.* `fennec_core::engine::examined_at_most` sets this
thread's budget (`call::LEFT`, with the bound it counts down from and
whose it is, `call::CAP`, for the refusal's words) until its guard is
dropped -- on a return and an unwinding panic alike -- and sets a flag the
process keeps (`call::ARMED`): until a budget was ever taken, `examine` is
the one relaxed load it was, and from then on a read of the thread's rows
left. The server takes it once a
token checks out as scoped (`fennec_http::examined`): in `handle_for`,
for every route under it (REST, `/query`, `/batch`, `/_call`, `/_schema`,
each tenant's on a node), at an MCP tool call (the endpoint is judged
before `handle_for`), around a subscription's seed and at each of its
turns. The server's token and an open server are not held, as
`--request-rate` and `--call-rate` hold them not: studio, migrations, an
operator's analytics and the router's queries across tenants run with
it. A held write (`Fennec-Wait`) is one request however often it runs:
`respond` holds `examined_across` over its runs, and each run's guard
starts from the rows the one before left -- given the bound at every run,
a `set` over an unindexed field held 30 s scanned it again at each wake.
Its looks run on whichever held request's thread leads the looking, for
every group, so each is held to the bound its group's runs were
(`request_bound`, kept in its `Plan`; a scoped caller's and the server's
token's of one shape wait apart), a look of its own: past it the look is
the error its run meets, and is refused for. A subscription's look at
each turn is a request of its own, and so is a seed again (a guard over
each call: one over the whole turn put its drop at every way out of it,
2 KB of the server): its look answers its filter's inner `get` again and
binds the token's rules again where it must, each a scan where no index
narrows it, and was uncharged at every write to the collection it reads,
by anyone; past the bound the turn's `error` event ends the stream.

*A call inside it.* A call's body, a scheduled run's and each run of the
statements bound to a write are held to `--call-max-rows` alone while
they run (`Database::bounded`, `Bound`), and hand the request back the
rows it had as they end: a named statement runs with its own text's
authority and the bound its operator chose, and a call's rows are not
the request's. `in_call` tells the runs a write wakes inside a call's
body -- which share the call's budget -- from those of a request's
statement, which take one of their own.

*What it counts that a call's bound did not.* Each facet pass, before it
runs: the rows of its set where it reads a field (a scan's facet, a
`ranges` facet, a path's); a hash index's values where it counts every
row off its buckets, an ordered index's ranges where it counts every row
off two searches each, and over a set the less work of two
([below](#a-facet-over-a-set)). Ten unindexed facets over a million rows
are charged 10 000 001 with their page. An unfiltered exact `near` its
vectors, before it measures them (the full build's `ix.len()`, a build's without
the graph, a point's `near` and a sparse field's every row), its hits
after as any `near`'s; a sparse field's `near` through `@inverted` the
postings its dimensions' lists hold where it sums them, before it does, a
dimension every vector has being a scan, and
[those its walk reads](#a-sparse-near-is-charged-what-it-reads) where it
walks them (`SparseIndex::search_held`);
a point index's walk the rows it tested against its filter and passed
by, up to an eighth of the collection before it gives up. A `match` the
documents it reads off its words' lists, in place of the hits it returned:
[what its ranking reads](#a-match-is-charged-what-it-reads), or every one
its lists hold -- a `fuzzy` or `prefix` word's variants' among them, a
word written twice once -- where it is a filter (`TextIndex::scored`),
charged before the walk; rerank's candidates and fuse's vector side are
charged as they were. A query of many words or dimensions
[the work it takes besides](#a-wide-query).

*The figures* (a release server over 1M-row collections, a scoped
token under `* read`, an M-series core; times the server's minimum over
1-3 runs at a load of 1.8-2.5, the rows independent of load). Ordinary
statements are charged 1 (a get by id) to about 100 100 (a page at offset
100 000, a `lookup` on a page of 100 parents with 1 000-child buckets);
a filtered `near` 10 010; a page of 10 with a `@hash` facet 1 000. The
heaviest ordinary shape is charged 1 000 000 -- a count, a `group` or an
unindexed scan of every row, 43-65 ms -- and the heaviest plausible one 2
000 000-2 200 000, a `required` lookup over every parent (125-156 ms). At
43-97 ns a charged row, 10 000 000 is 0.4-1 s of a core: the scale of
Supabase's statement timeouts for its `anon` and `authenticated` roles (3
s and 8 s), with an answer that is the same on every run, on a replica
and in a test.

*A scan is charged by its length.* A pass asks the rows left once
(`matching_ids_to`): one whose rows -- the collection's, or the
candidates an index named -- fit them runs the loop every statement
outside a budget runs; one that would test every row it names past them
is refused before it reads one; and only a scan a `limit` or an `id >`
may stop sooner, over more rows than are left, counts in its loop
(`test_each`'s `HELD`), stopping one row past the bound. A call's scan had
paid a `take(room + 1)` a row, and a scoped token's then did: 5
instructions a tested row, +0.69% of a scan of a million rows as an
independent harness counted it on the server and +0.46% on the engine
alone (its rows' filter read a field further in), which wall time hid in
the layout's 3%. The `limit` is asked where a row matched rather than of
every row, 3 instructions a row less for every scan, so that the loop
that counts takes one less than the uncounted one had. By that harness (a
million rows, eight identities a build, four rounds) a scan is 0.41% fewer
instructions than main's and one of 200 000 candidates 0.27%, a scoped
token's the server's token's to 0.00%; its cycles read 1.3 to 1.9% more,
0.9 to 1.2 with main's loop left as it was: where the code lies. Rejected:
asking every 1 024 rows, as whether they have passed is a question a row
too, and it refuses later.

<a id="a-facet-over-a-set"></a>*A facet over a set does the less work of
two, and is charged that work* (`Database::entries_pay`, `entries_cost`). A
hash index tests every id of every bucket against the set, one entry a row
of the collection, `null` filed too; an ordered one the entries its ranges
hold; and the set's own rows can be read instead. Over a million rows of
twelve fields in memory a row's read and count took 96 ns, an entry's test
0.85 and a value read back off its key 52 to 97, so the entries are tested
only where there are fewer than 128 of them a row of the set past the
values. Before, the entries were tested whatever the set: 0.86 ms a facet
beside an owner's 1 000 rows of the million, 0.06 now, and 52 ms against
0.25 over a field of a million values. Charged its values, a `/batch` of ten
thousand such facets on a seven-valued field was 90 000 rows for some
fifteen seconds of a core; charged every entry, a named statement asking one
beside an owner's page was refused every token at the bound a call has
unless told, over any collection past 100 000 rows. Tested, the entries are
charged a row for each 128, which take as long as reading one, and a row for
each value (a `ranges` facet's bounds), never more than the set's rows; the
way taken is the cheaper one whatever is left. Charged the set's rows, which
an earlier form was, statements of several facets were refused a call at the
default bound for what main answered in under a millisecond: eight over
20 000 of 100 000 rows (0.8 ms), four over 30 000, two over 49 000 (a second
independent recheck's finding). Charged each entry, and
the rows read where the entries did not fit the rows left, a statement of
several facets was held to the collection's size: four over 10 000 rows, 0.3
to 1 ms, were refused a call at the default bound over 40 000, 70 000, 80
000 and 90 000 rows and answered over 60 000, 100 000 and 200 000, in four
times main's time at 100 000 where they fell back to the rows (an
independent recheck's finding;
`a_call_with_several_facets_is_answered_whatever_the_collection_holds`). The
browser module, which holds no budget, tests the entries as it did.

<a id="a-match-is-charged-what-it-reads"></a>*A `match` is charged what it
reads* (`text/charge.rs`). A ranking prunes: once its page is full of rows
better than a common word alone can make, that word's list drives the walk
no longer, and is looked up in once a document of the rarer ones. Charged
its lists whole before the walk, `match body 'common w17' limit 10` over a
million rows was 1 001 000 rows and refused a call at the default bound,
where main answers it in 0.4 ms having read 11 008. So a ranking is charged
each posting a list still driving hands it and each lookup in one that no
longer does, never more in all than its lists hold; a list that `fuzzy` or
`prefix` merges with others is read whole, and charged before the merge; and
over a scoped token's rows, where BM25 counts how many of them hold each
word (`held_by`), the shorter of the two lists that count walks, before it
does: a thousand words over a million rows would count a billion. A word
alone in every row, whose rows all tie, is read to its end, 20 ms a million,
and refused as it was. A lookup counts one, as a posting does: a binary
search over a million ids took 48 ns where its documents were 11 apart and
120 where they were a thousand (1.2 us over ten million, and then few),
beside a row's read, 96.

Nothing is counted a posting: a cursor's place is how far its list was read,
so the walk is told of them once a turn, `TURN` (1 024) documents shared
among the driving lists, and asks the budget there. It is refused at most a
turn past the bound, and a turn's documents are each looked up in every list
that drives no longer, so by as many more for each of those: at the worst
seen 977 rows for one word and 2 036 with a word every row holds beside it
(`a_ranking_past_its_budget_stops_within_a_turn`); a hundred such words,
100 846, are a [wide query](#a-wide-query), whose turn is told by the lists it
looks at. A lookup adds one to a number, beside a search of twenty steps. The loop is
made twice, over a `Tally` that does this (`TextIndex::held`) and over one
that does nothing, so a `match` no budget holds -- the server's token's, an
open server's -- runs the loop it ran, in line with its caller as it was. In
instructions a query against main (in process, the median of five processes,
whose own spread is under 0.2%), without a budget and under one: two words
over 10 000 documents of 30, -3.9% and -3.2%; five words -3.7% and -2.7%;
twenty -2.9% and -2.0%; a typo `fuzzy` 0.0% and -2.9%; a `prefix` -0.1% and
-2.1%; a common word beside a rare one over 200 000 documents -4.5% and
-4.1%, and alone, read to its end, -4.9% and -4.6%. No work was taken out of
it: that is how the compiler laid the loop out, as main with a branch in it
that never runs read +0.6% to +1.8%, and wall time, -1.6% to +2.1% without a
budget, moved by up to 3% there too. Rejected: the lists' lengths, above;
asking the budget at every document, a question a row, as a scan's was; and
the driving lists' postings alone: a hundred common words beside one in 90
000 rows would be nine million lookups for 90 000 rows.

<a id="asked-apart"></a>*Of two loops the same, one guessed wrong twice as
often.* Under a budget a ranking took fewer instructions than without one and
more cycles: over a million documents 10.0% more for two words of middling
frequency and 4.9% for five, nothing for one word, in 24 copies of the walk
placed 2 KB apart (in process on an M1, performance cores, each query's least
of its rounds, four processes; the unbudgeted walk against itself within
0.1%). Apple's own counters put it all in slots discarded after a branch
guessed wrong, 24.0% against 18.4%, and their samples in one branch, 77% of
them: whether a driving list holds the document. Where two lists are merged
that is a coin's toss for the first and the first's answer turned round for
the second, which a processor learns from the branches it just took -- if a
hit's looks unlike a miss's. The M1 keeps of a branch where it goes and bits 2
to 5 of where it stands. In the unbudgeted loop the jump of a miss and that of
a hit stood 68 bytes apart, in the budget's 64, to one place: the same to it,
so the second was guessed anew. One `nop` between the two took it from +8.0%
to -0.5%. The budget's walk asks the lists after the first hit in a loop of
their own (`Tally::APART`), a branch apart wherever the code lies: two words
are +0.4% of the unbudgeted walk's cycles then, five -0.8%, one -0.1% (four
processes of 24 copies; it was +10.0%, +4.9%, +0.2%), for up to 3.2% more
instructions than the budget's walk took, at twenty words. Over HTTP (a
release server, a million rows, two layouts of two identities a build, five
rounds) a scoped token's two words took 7.8% fewer cycles than before and
11.6% less time (246 us), five 4.7% and 6.8%, and the server's token's the
same instructions to 0.01%. All of it on an Apple M1: no x86-64 server and no
other arm64 one was measured, and no perf gate workload runs a budgeted
ranking. Where a processor tells the two jumps apart already, a scoped token
pays the instructions, 2.7% more than before at twenty words, and gains
nothing. The unbudgeted loop is left the instructions it was, and takes the
same luck at each compiler. Rejected: the `nop`, right for
one compiler; the counting moved, which was not the cost; the list whose head
is the next document kept as the heads are read and taken from there, 7% fewer
cycles for five words and 20% for twenty without a budget too, a change to a
loop no budget holds and so one of its own. In about one placement in fifty,
main's loop, this one and that one alike, a process runs a copy 5% to 35%
slower whole; the one sampled guessed no branch worse: found, not explained,
and not this.

<a id="a-sparse-near-is-charged-what-it-reads"></a>*A sparse `near` is charged
what it reads.* Through `@inverted` it sums its dimensions' lists where their
postings are dense in the ids they span, one in 256 or more, and walks them
with MaxScore where they are not. Charged the lists whole before either, a
call at the default bound was refused one dimension all of a million vectors
have beside one a thousand have, 1 001 000 postings, for what the walk answers
in 0.2 ms having read ten thousand. The walk is told what it reads by the text
ranking's `Tally`, which asks of a cursor its place and its list
(`charge::Place`), and is refused within a turn of the bound as a ranking is
(`a_walk_past_its_budget_stops_within_a_turn`): 10 744 of those 1 001 000,
4 242 for two dimensions of middling frequency, 75 779 for thirty, the means
of a dozen to sixty queries each. The summing reads every posting, and is
charged them first.

*Lists that do not fit the rows left are walked however dense*
(`SparseIndex::search_held`). Ids counted from 1, as the engine gives them, are
always dense beside a common dimension, so without this the query above was
answered only of a collection whose ids lie far apart: one more row at id
10^12, holding that dimension, had the same call answered. The rows are the
summing's to the bit (`a_budget_changes_no_answer_and_refuses_what_is_past_it`,
`a_call_ranking_a_common_dimension_beside_a_rare_one_is_answered`). A query of
many lists is walked as one of few is, and charged
[the heads it looks at](#a-wide-query): before, one of more than 64 that did not
fit was refused unwalked. Without a budget such lists are summed as they were, 3.0 ms where the
walk would take 0.2: whether they are dense says nothing of how much a walk
would leave unread, and what would is a change to every sparse `near`, one of
its own.

*What no budget holds is compiled as it was* (`SparseIndex::search`), the same
machine code but for its way out, asked by one arm of the engine's question
and by `search_held` to sum, which finds the lists twice for it. Two shapes
before it were not. The summing called from two places was no longer made in
line, asked the filter through a pointer a document and took 16% to 23% more
cycles a request of 0.14 to 0.18 ms, which only a server's own measurement
showed. Both walks and the summing in one function had the loops no budget
holds laid out anew, a hit reached by a jump back, for the same instructions:
1.8% more cycles for five dimensions, 0.9% for thirty and 4.9% for 65 (in
process on an M1, a million vectors with ids a thousand apart, each query's
least of its rounds, the mean of four placements of each build). As it is:
+0.1%, 0.0% and +0.5%, main's own placements 0.7%, 0.2% and 1.3% apart. A
bench that runs a budget's walk of a query between two without one still reads
+1.3% for five, and +0.1% with none between: two copies of a loop where main
ran one. Over HTTP (release servers, two layouts of two identities a build,
five rounds) the server's token's `near` is within 0.2% of main's instructions
and its cycles read -2.3% to +1.3%, five far dimensions +0.1%, by set of
queries. Counting costs a budget's walk 1% to 3% of main's cycles. The walk's
lists are not [asked apart](#asked-apart): apart the budget's took 1.5% to
3.5% more, not fewer.

<a id="a-wide-query"></a>*A wide query is charged the work its documents do not
tell.* The walk looks for each document at the head of every list that drives
it, whichever holds it, so what a posting costs grows with the lists: 21 ns at
two, 98 at 64, 2.1 us at a thousand and 27 at ten thousand (in process, words no
document shares, an M1). Charged its postings alone, a scoped token's `match` of
1 000 words, each in 1 000 of a million documents, took 3.4 s over HTTP for a
tenth of its 10 000 000 rows, a sparse `near` of 1 000 dimensions far apart 2.7,
and 30 000 words 26 s for 300 000 rows; a request's body holds millions. So
under a budget a walk of 32 lists or more (`charge::WIDE`, `charge::Wide`) is
charged each turn its postings, or, where they are more, a row for each 32 heads
it looked at (`HEADS`), a lookup in a list that drives no longer counted as four
(`LOOKUP`, 5 to 20 ns): a head takes 1.5 to 3.4 ns, a row's read 96. Both of
those are refused after 1.1 s now. The larger of the two, not their sum: a
posting's charge covers the first of the heads already, and of real text a
document holds several of a long query's words, each a posting, so the sum
charged twice what main answers in 5 ms. Queries of Zipf's words over 100 000
documents of 40 are charged what they were up to a hundred words, 2% more at
200, 32% at 400 and twice at a thousand, where a charged row had come to take
184 ns; a row takes 19 to 56 now, and 50 to 87 of words no document shares, from
32 lists to ten thousand. The bound is asked every 32 768 heads, or every
sixteen documents where those are more, so ten thousand words are refused a call
after 9 ms and a request after 0.8 s. A turn told by the cursors' places, as a
narrow walk's is, was a document long there: a thousand of Zipf's words take 145
ms under a budget where they took 239.

*What a query takes before its walk* was charged nothing: a word no document
holds costs 109 to 200 ns to read and look up, 100 000 of them 11 ms, and a
word's walk of the dictionary is 24 us at one edit and 240 to 470 at two over a
million words. So a budget is told that too (`charge::Budget`,
`Database::worked`), before it is done: of a query's text (`TextIndex::reading`)
a row for four bytes, for each term an index of prefixes and `accents` reads of a
word; and for each word a walk is made for (`TextIndex::walked`), 8 times the
fourth root of the index's words at one edit, 4 times the square root at two,
within 1.6 of what 1 000 to a million random words, English's 234 000 and numbers
took. `highlight()` reads the query again, and is charged again.

<a id="a-dictionary-walk-is-told-by-its-size"></a>*A dictionary's walk is told by
its size, not by what it visits.* One that ends at once, no word of the index
near, is charged as one that reaches hundreds: 90 words of 9 to 12 letters by
`fuzzy` over a million serial numbers, 0.24 ms, are 104 000 rows past the 64
walks a budget leaves, and a call refuses them at the bound it has unless told;
it takes about ninety words of nine letters, or 360 to 600 of five to eight, over
such a dictionary. The walk (`fuzzy.rs`, `Walk::node`) holds no count of its
nodes: an addition a node is every `fuzzy`'s, a budget or none, and a second copy
of the walk that counts is its code again, 3.8 KB of it `node`'s. Left as it is,
since it can be loosened in 1.x; `--call-max-rows` answers them meanwhile.

<a id="a-word-repeated"></a>*A word a query repeats is found by its hash.* Read
loosely, each word of a query was looked for among the distinct ones before it by
a walk of them (`loose_read`): 100 000 distinct words 8.8 s, and 20 000 followed
by one letter 13.3 million times, a body of 26.7 MB, 150.6 s, for a server's
token as for a scoped one, whose budget had been charged the distinct words'
square alone (the independent check's finding). Past 32 distinct words
(`maps::FEW`) each is looked up by its hash (`maps::Places`), so reading is a pass over the
words: 56 ns one, whether 2 000 are distinct or 32, 111 ns a row charged of
one-letter words and 210 of 200 000 distinct ones, and the square is charged no
more, as nothing takes it: that body is answered in 0.9 s over HTTP, the same
rows. A query of fewer runs the walk it ran, 25 words by `fuzzy` within 2% of
what they took. The page's module keeps the walk alone
(`a_repeated_word_is_looked_for_among_few`, by the words compared). Of the rest a
query's text goes through, its plain reading and `highlight()`'s words were in
maps already, a loose word's variants are merged once a distinct word, a filter's
lists once a word and past the 32nd sort charged, and a sparse vector naming a
dimension twice is refused.

*A budget leaves the first of it uncharged, all its statements together*
(`engine/call.rs`, `SPARE`): 4 096 rows and 64 walks of a dictionary, a query of
some 25 words read twice, by its ranking and `highlight()`, 0.4 ms and 30 over a
million words. A held write's runs share it as they do the rows, and a call has
its own. The first form left them out of each statement, 512 bytes and 32 walks,
and a `/batch` repeats a statement: 200 matches of 46 words by `fuzzy` over a
million distinct ones, 110 KB, took 4.2 s within 5 000 rows, and a body holds a
hundred thousand (the review's finding). They are refused after 1.1 s now at the
default bound, and after 22 ms at that one
(`a_request_s_short_matches_share_what_is_left_uncharged`).

*A word typed with accents* is asked of the rows a scoped token reads until one
holds it so (`TextIndex::holds`), down its whole list where none does: each time
the query holds it, twice where it is read loosely, and again by `highlight()`,
which reads and tests a row to ask it. Charged in a long query alone, a statement
of 155 bytes, nine such words by `fuzzy` with their marks, took 0.76 s over
another's million rows for under 200, and twenty in a `/batch` 15 s within 5 000
(the review's finding). So the rows are charged however short the query, 1 024 at
a time as they are asked (`charge::Asked`): `highlight()`'s a row each, as a
scan's are, 26 ns with a filter of one field; a ranking's, a search of the rows
the token reads, a row for 96 over the log2 of their number -- 1.9 ns each of ten
rows, 5.2 of a thousand, 13 of half a million -- which is 53 to 71 ns a row. Those
statements are refused after 0.29 s at the default bound and 1 ms at 5 000
(`a_spelling_asked_of_rows_a_token_does_not_read_is_charged`). A list is handed
to the question whole (`text::Reads`) rather than a row at a time, so that the
counting is none a row: a million rows asked are 1.9 ms where main took 3.5.
Walking the shorter of the two lists instead would leave a ranking's asking next
to nothing, and is an option in 1.x: `highlight()` holds no list of the rows it
may read.

A filter (`match` beside `count`, `order`, an aggregate or a `facet`) over ids
far apart lays its lists end to end and sorts them whenever they pass the
documents the index holds, a sort a list at the worst: 1 000 words of a document
each beside one all of 100 000 hold took 0.15 to 0.86 s, as its words' map
ordered them. Under a budget 32 lists or more are put together from the rarest,
1.2 ms, and the sorts past the 32nd charged a row for twelve ids
(`charge::Sorts`).

*A sparse `near`* looks its dimensions up, 10 ns each, a row for eight past 32;
and sums a look at every list twice a window of 65 536 ids, charged where that is
more than its postings. A row charged for either took 48 to 123 ns.

*An exact one* passes the query's dimensions at every vector (`sparse::dot`), and
is charged its rows once for every 32 of them (`DIMS_A_ROW`), a filter's rows
too. A dimension took 3.6 to 4 ns in the server and 0.8 to 1 in a harness, where
the charge was first set at 128: the loop moved one list or the other a step, and
the compiler had made the step a choice of values, each waiting on the entry the
last one read, or a jump, by what it stood in. The query's list is now passed in
a loop of its own, which no compiler can make that choice of: 1 270 dimensions
over 200 000 vectors of ten 0.12 s over HTTP where they took 1.03. What a
dimension takes is then by the vector: 0.3 ns where it holds a dozen, and 6 where
it holds as many as the query, a jump guessed wrong at each turn between the two
(192 beside vectors of 150, 1.1 us more than one dimension's). So 32, a row's 96
ns at half of that, which charges a query far wider than its vectors ten times
what it takes: it can loosen in 1.x. A filter's rows are read from its list,
where every row of the collection was asked whether the list held it: 200 of 200
000 1.05 -> 0.15 ms, and 70 -> 0.14 of ids a thousand apart.

<a id="ids-far-apart"></a>*Ids far apart.* The id index is an array with a slot
for every id, up to 4 096 empty ones between two rows (`store.rs`,
`MAX_DENSE_GAP`), and a pass that walks the rows by id looks at each: 0.35 ns a
slot, so that a row of ids a thousand apart takes a scan 0.36 us where it takes
19 ns of ids counted from 1, and ten times that where the array is not in memory
-- 12 KB a row of it, 12 GB for a million rows, on a machine of 8: 3.7 us a row,
which is what an exact sparse `near` was seen to take (the independent check's
finding). It is every such pass's: a page or a scan by id, an aggregate, a
`group` or an `order` by the scan, a facet no index answers, a `near`'s filter no
index answers. An exact dense `near` reads its vectors where they lie together
and takes 3.5 ns a row at any distance, and an index's rows are looked up. So
under a budget each row of such a pass is charged one more for every 128 slots
there are a row (`Database::apart`), 45 to 66 ns each; ids less than 128 apart on
average are charged what they were
(`a_walk_of_ids_far_apart_is_charged_what_it_passes`). Since, the array spans
2^18 slots, or 64 a row, before a gap leaves an id to the map beside it
([storage.md](storage.md#ids-far-apart)), so ids written far apart are charged
only in a collection of a few thousand rows; the charge stays for the slots
rows deleted leave in the middle of the array, which no cut gives back.

<a id="a-long-list"></a>*A long `in` list* is a set, looked up once a row, where
its values and the field are of one type of int, text, time or boolean. A float
field's, a path's, or a list of texts that holds a number is compared a value at
a time, 2.3 to 5.3 ns each, and one beside an expression evaluated so, 26 ns: a
thousand floats over a million rows took 2.4 s for a row each. Under a budget the
values a row's is compared with, up to the one it is, are charged a row for 32
past the first 32, an evaluated one as eight (`call::compared`; `Test::Singly`,
bound only where a budget holds the thread, so that no other scan asks anything),
73 to 164 ns a row (`a_list_compared_a_value_at_a_time_is_charged_them`), and what
each list leaves so uncharged is told of [the row](#a-rows-own-bytes): a thousand
lists of 63 were none of them past their first 32. A list
over a `@hash` field reads a bucket a value, and one that repeated a value laid
its bucket down again each time before the ids were made one: `in ('a', 'a',
...)`, 7 KB of a value half a million rows hold, was 4 GB of ids, whoever asked.
Natively, once the buckets hold more ids than there are rows, which only a
repeated value makes them, each is read once: a thousand times one that 20 000
rows hold, 247 ms before, is 4
(`a_value_repeated_in_a_list_reads_its_bucket_once`, by the room the ids took).

<a id="a-rows-weight"></a>*A row is charged by the weight of what it is asked*
(`engine/weigh.rs`). A row was charged one whatever a statement asked of it, which
left minutes inside the default bound (an independent recheck's figures): an `or`
of a thousand equalities took 9 us a row, ten of them over a million rows in one
`/batch` 94 s; a thousand aggregates 22, a hundred computed columns 6; and a
condition of a hundred thousand terms reading a 10 MB parameter 69 s for one row.
So under a budget the expressions a statement evaluates are weighed once a pass,
before it runs, in units of 3 ns, 32 of them a row's read of 96 (`weigh::ROW`), and
each row of the pass is charged the rows read in that time. Under 128 units
(`FREE`) it weighs what it did, one; past them the whole of its units over 32.

| Asked of a row | units | taken |
|---|---|---|
| a comparison of a filter, its `or` or `and` with it | 3 | 9 ns, 12 of a text |
| `~`, `like` | 6, 8 and a third of the pattern's bytes | 24 ns |
| an operator evaluated; a value or a parameter; a field read by its name | 3; 2; 12 | 70 ns `n + 1 = 0`, 130 `n + m * 2 - 1 = -7` |
| a function called | 20 | 100 ns `coalesce(n, 1) = -1`, 190 `lower(s) = 'x'` |
| an aggregate; a `count(distinct ...)`; a group's key | 1; 32; 12 and 4 each | 2 ns; 110 to 270; 40 to 180 |
| a column of a page, and one read alone, a `lookup` level's | 3; 6 | 20 ns, and 90 |
| a key of an `order`, a field's; a value held until the answer | 24; 8 | 90 ns |
| a group's key or aggregate answered | 16 | 100 bytes of memory |

Each pass is weighed for its own rows: a filter for those an index left it, the
aggregates, computed columns and keys for the rows it kept, `having` and what is
worked out of aggregates for the groups, a level's list for its children, a
`set`'s values for the rows it writes. Weighed, the statement of a thousand
alternatives is charged 65 rows a row, a thousand sums 33, a hundred computed
columns 51, and `order` by a hundred expressions 32.

*What a charged row takes*, by shape, in process on an M1. Past `FREE`, and past
what a row's own bytes are left ([below](#a-rows-own-bytes)), 40 to 290 ns: four
hundred nested functions, ten thousand pairs of a `case`, a thousand lists of 63
values, a thousand paths behind an equality no row holds, a thousand searches of
texts of 100 bytes to 40 KB, five hundred joins of a megabyte. Short of both a row
is charged one, for 0.6 us of a hundred `max(<text>)`, 0.9 of twenty paths, and 1.1
to 1.6 of a kilobyte searched once, `ilike` the slowest. So ten million rows, the
bound a request has unless told, are 0.4 to 3 s of a core past the free weight. Just
within it they are up to 16 s for one clause, and the clauses add up, each left its
own: 37 s of a filter, an `order` and a computed column
([charged too little](#charged-too-little)).

*A filter is charged by the part a row reached* (`weigh::weighed`,
`Test::Weighed`). An `and` stops at the first term a row fails, and an `or` at the
first it passes. Charged whole before the scan, `n = 7 and <a thousand
alternatives>` would be 65 rows a row for what one comparison answers, and a call at
its default bound refused it over 1 500 rows, 30 us of a core. So a filter of 128
units or more is taken in parts of 64 or a little over, some twenty terms, and each
charges its rows where a row reaches it, 2 ns beside the part's 200: that
filter over 100 000 rows is charged 100 419. A narrower one, and every filter no
budget holds, binds to the tests it did. An expression no filter binds -- `n + 1 =
0`, a call -- is counted whole, so an `and` inside one counts what it may stop
short of. `case` alone is told apart, a value looked up in a hundred `when`s being
how many are written: its first eight pairs are weighed with it, and the rest are
told of eight at a time as a row reaches them (`query::case_told`). They were
charged so, each eight with their first row let go of, and eight pairs of `when
false then 1` are under one: ten thousand of them held a core 160 us for each row
charged (`what_is_light_alone_is_charged_together`).

*What weighs nothing.* Of the 4 783 statements reading or writing rows that the
docs, examples and tests held at v0.2.0 (`integrations/fennecql-corpus`) half ask
three nodes of a row in their filter, 99.9% no more than 22 and the widest 43, in
their lists no more than 29 and in their keys 7. What weighs one: 42 comparisons,
a list of any 21 fields, 18 and a value worked out of them, seven of the last,
three distinct counts beside others, five keys. The one group an ungrouped list
answers is charged past seven aggregates, ten of them 5 rows in all. At
`--call-max-rows` as it is unless told, 100 000, what is refused took 1 ms of main's
time or more, but where a parameter of a megabyte is read again a dozen times, 0.5
to 0.7
(`a_statement_of_ordinary_size_weighs_one`,
`a_wide_filter_is_charged_what_each_row_reached`).

<a id="a-rows-own-bytes"></a>*What a row's own values take is told as they are read*
(`call::told`). A weight worked out before the rows are read knows how often a text
is searched, and not how long it is: a thousand `s ~ 'zq'` over texts of 4 KB, a
statement of 17 KB from a caller who may only read, took 18 us for each row
charged, and a thousand paths into an object of fifty keys half a millisecond,
since a filter reads its paths before it asks any test. So under a budget what
reads a value to its end says so, in the units of the weight, and the row is
charged those past the first 320 (`call::OWN`): a kilobyte of its texts read,
folded and searched once. Each pass is left that of each row anew.

| Told of a row | units |
|---|---|
| a text searched by `~` | 1 for 4 bytes passed or found the same as the needle's |
| SQL's `like` | 1 a step, and for 4 bytes passed looking for a letter |
| a text made the key of a set, or folded for one | 1 for 6 bytes, for 3 |
| a list looked through | 5 a value |
| a path into a json field, but one alone in a group or an aggregate | 6, 4 for each member before it, and 1 for 2 bytes of a list or an object among them |
| a text copied into an expression, joined, or read by a function | 1 for 64 bytes each time |
| a text marked by `snippet()` or `highlight()` | 2 a byte |
| two rows' keys compared by an `order` | [as far as they are the same](#what-an-order-compares) |
| members moved by a `set` of a path to make room for a new one | 1 for 2 |
| a group's key, a value of `count(distinct ...)`, from half a kilobyte | 1 a byte |
| the pairs of a `case` past its eighth, a list's values compared one at a time | what they weigh, 1 each |

A text worked out is as long as what it was made of, whatever makes it: `$1 + '' +
''` was weighed as a sum, a number, and five hundred joins of 4 MB were 2 GB copied
for each row at the charge of one of them. Now a join is told what it copies. A
value held until the statement is answered is charged as memory, a row for 128
bytes from half a kilobyte on and nothing of a row's own left out: a computed
column, a group's `max` (`call::kept`).

*What the telling costs a row*, 2% of a scan's cycles or thereabouts, is one question
where the value is ordinary: whether it is long. A text is told of from the length
on at which the filter's searches of it come to a kilobyte
(`weigh::telling`): 1 024 bytes for one `~`, less by as many as there are and by how
often each goes back. A field an expression reads is told from a kilobyte; the steps
of a `like` as it goes back over the text, not a character at a time; a pass's paths
together, from half of a row's own on (`call::FEW`). One path alone in a list or an
`order` is so told, and charged past the first 78 members before it: the last of five
hundred is 53 rows a row, for 6 us. One alone in a group or an aggregate never is:
told of, a group by one took 2.7% more cycles, and it takes less than the value it is
in read whole, which is a row's own read ([charged too little](#charged-too-little)). Telling of every text searched and every
path read, `like` over names of 16 bytes took 7% more instructions and 6.5% more
cycles, one path 8 and 2, and an `order` by one up to 10 and 4. Now, over twenty thousand to a
million rows, against main: a
scan by `~`, `like`, a list of texts, one path or five takes 0.7% fewer cycles to 2.1%
more, an aggregate or a group 2.0% fewer to 1.8% more, a page in order from 42% fewer
to 2.5% more, the most by texts of 4 KB, of which 1.9 with no budget for 0.1% more
instructions, a computed column 1.2 to 2.4% more, the most by `len` of texts of
300 bytes. Of three alignments of the code each moved these by up to one.

What no budget holds asks nothing: a filter binds to the tests it did, and an
expression reads its row by an access of its own (`StoreRow`'s `TOLD`); asked of each
field read whoever called, `case` took 2% more. Over the same rows it takes from 4.6%
fewer cycles to 2.4% more where nothing it runs is new, for 0.5% fewer instructions to
1.7% more. (`a_long_text_is_charged_each_time_it_is_searched`,
`a_path_is_charged_its_walk`, `a_text_worked_out_is_charged_its_length`,
`marking_a_text_is_charged_its_length`, `a_set_of_many_paths_is_charged_what_it_moves`).

<a id="a-parameter-read-again"></a>*A parameter is charged its bytes where they are
read.* Evaluated, it is copied: a unit for 64 bytes of text and one more for a
function to read them, two for a value of a list and nine for a text's, one for
four components of a vector. `len($1)` over 1 MB is some thousand rows a row.
Compared with a field a filter binds it costs a row what the two have in common.
But a plan copies it for each term that names it, and makes a set of a list for
each `in`: five hundred terms over one of 10 MB were 5 GB of a server's memory, for
one row. So before anything is planned a statement is charged a row for each 128
bytes of the parameters it reads again, the first reading its body's own
(`weigh::repeated`): none under 128 KB together. A group's columns and its `having`
read them where they were laid out once for all the groups: copied for each, as
they were, `n in $1 group by n` over 3 000 ids was 35 ms of copies, and charged them
570 000 rows (`a_groups_parameters_are_laid_out_once`). What is evaluated once and
over no row -- the vector of a `near`, a document's value, a call's argument, a
`set`'s that reads no field -- is charged its weight once (`call::once`)
(`a_long_parameter_is_charged_each_time_it_is_read`).

*A text's length twice over.* `~` compared its needle at every place of the text,
the two's lengths multiplied: `$1 ~ $2` of 1 MB of one letter and half as many, 275
billion comparisons for one row. A needle of 64 bytes or more is now found by the
standard library's searcher, for every caller, natively, in a filter's test and in
an expression, by a `nocase` field's folds too: 4 ms. A shorter one, and SQL's
`like`, whose `_` that searcher does not know, still go back over the text, up to 63
times its length; under a budget they are charged the steps they take, as they take
them, however short: a `like` of 59 letters and another over a megabyte of the
first, 270 ms, was eleven thousand rows and is two million
(`query::pattern_told`, `found_told`,
`a_pattern_met_in_part_is_charged_its_steps`).

<a id="a-near-by-its-beam"></a>*A `near` is charged its beam* (`weigh::walk`) before
its walk, where it was charged the rows it answered: `ef 1000000 limit 1` took 65 ms
of 300 000 vectors for one. The walk holds no count of what it measured, and one
kept would be every `near`'s, built or asked; the beam says it as closely, 0.2 to
0.4 us for each it holds at 32 dimensions and 0.6 to 1.3 at 768, the neighbours
each brings measured with it. So 2 rows for each of the first 128, which is every
`near` at the `ef` 100 an index has unless told: 200 rows more than its page, for 40
to 150 us. Past them one, and one more for each 128 dimensions; no beam is wider
than its graph; and a page wider than `ef` widens it, a `limit 1000` 2 128 rows at
32 dimensions where it was 1 000. A charged row takes 150 to 270 ns, 720 at the
default beam of 768 dimensions. Vectors not linked yet are each measured by every
`near`, and charged a quarter of the rows that takes, so that a call is not refused
for the minute its collection is loaded. A filtered `near` whose walk came up short
finds the rest of its set a row at a time, charged now, and an exact one is charged
its vectors once more for each 2 048 of their dimensions
(`a_near_is_charged_its_beam`).

*Beside them.* A count by `bucket` read off an ordered index was charged nothing,
37 ns an entry: the entries it reads, by what each is told, a third of a row with
one count (`a_count_off_an_ordered_index_is_charged_its_entries`). The children of a
key found once are copied for each parent after the first, and charged a row for
four: a hundred million of them were twenty thousand rows
(`children_shared_by_many_rows_are_charged_to_each`).

<a id="a-pages-keys"></a>*A page in order holds its own keys* (`order_first`), for
every caller, natively. `order` by a hundred expressions over a million rows with
`limit 10` held each key of each row, 3.2 GB, and by two texts of a kilobyte named
twice 4.3 KB a row. Now four pages of rows and as many reads of 1 024 are held; then
the page is picked out of them, the rest let go of, and a row that comes after its
last is let go of as it is read. The rows held stay in the order they came, so the
answer is the whole order's front, ties by id among them
(`a_page_is_the_front_of_the_whole_order`). Two such texts over 100 000 rows hold
9.5 MB where they held 428 (`a_page_in_order_holds_a_run_of_rows`, which counts them).

*Its work is done once* (`a_page_in_order_is_picked_once`, which counts comparisons).
A page put in order again after each 4 MB of texts, as it first was, was sorted as
often as the rows had runs: from the page at offset 1 000 on, 11 to 54% more
instructions than main's, whose every key was held. Now a page is cut to only where
it pays (`cut_from`), the page counted with its offset, and past that every row's keys
are held and put in order at once, as they were:

| What is ordered by | The rows are at least |
|---|---|
| texts, expressions' values, more than 8 MB of rows | 24 times the page (`PART`); 50 on macOS where no budget holds the statement (`APPLE_PART`) |
| the same by several keys, whose 32 bytes each are past 8 MB alone | what four pages and four reads are a fourth of (`is_cut`): 17 times the page of 200 000 rows, 16 of a million, 18 of 120 000; 50 on macOS with no budget |
| numbers, by more than four fields or worked out, past 8 MB | the same, on macOS too |
| json paths | 24 times the page, 50 on macOS with no budget, and only once 8 MB of what they hold is read |
| up to four numbers | never |

*macOS is another measure, with no budget,* because there a page cut that deep takes
longer than one put in order whole. On an M1, over 200 000 texts of a kilobyte (4 KB: 120 000), cycles
against main's by the rows a page is one of:

| | 1/100 | 1/50 | 1/40 | 1/33 | 1/25 | 1/18 |
|---|---|---|---|---|---|---|
| 1 KB | -8.7% | -3.0% | -1.1% | +1.1% | +6.0% | whole |
| 4 KB | -8.0% | -3.7% | -0.8% | +1.2% | +4.5% | whole |
| 1 KB, two keys | -4.0% | -0.1% | +1.3% | +3.1% | +6.5% | +8.6% |
| 1 KB, three keys | -2.8% | +1.1% | +1.9% | +4.1% | +5.7% | +9.6% |

A server that has just started took 14% longer at 1/25. So a fiftieth, one measure for
all of them, though texts of 300 bytes pay to a twenty-fifth and past: 11% fewer cycles
there, which macOS leaves. In a Linux container on the same machine a page cut at 1/25
takes 36% less time by texts of a kilobyte, 41 by 4 KB and 11 by 40 bytes, at 1/50 48,
46 and 18, at 1/200 59, 65 and 25, and by two to four keys at 1/18 8 to 21% less (the
120 000 of 4 KB are not cut there, and take main's time to 2%). A budget is
charged what is held, so under one the page is cut where Linux cuts it, up to some 10%
more cycles on macOS: with the fiftieth there too, a call at its default bound was
refused a page a thirtieth deep over 23 500 texts of a kilobyte on a Mac and answered on
Linux, and a row is counted rather than a time taken so that one statement is refused
on every machine or on none.

*A json path is long once it is read to be* (`a_path_is_long_once_it_is_read_to_be`).
Most hold a number or a name, and no schema says which: taken for a long one, a page of
twenty by a number, the highest written last, was cut for nothing, 5% slower on the M1
and 9% on Linux. Now every row's are held as they were until 8 MB of what they hold is
read, and the page cut from then on. By short values an order by one, two or four
paths takes no more instructions than main's and its cycles to 0.4%, and on Linux its
time to 1% but for one path early in an object of fifty, 2% more. Under a
budget, told of a row's paths together from 160 units on, it takes 0.5% fewer
instructions to 4.6% more, past some 25 members, for up to 3.1% fewer cycles, and on
Linux 3% less time to 2% more, that by a path behind a list of a hundred numbers. By
a list of a hundred numbers a page of twenty still takes 24% fewer cycles, 15% less time
on Linux. A list of the rows held, made whether or not one was let go of, was 1.6 MB
mapped anew at each order there, 1% of one by a path: it is made once a row is.

Where most rows come before the page's last -- the last
rows written first -- none is asked of it, and the page is picked again only once 8 MB
(`ROOM`) are held. On the M1 against main, 120 pages at offsets 0 to
100 000 by one to four keys, of texts of 40 bytes to 4 KB, a time, a name and two
numbers: 16% fewer instructions to 0.4% more, and 43% fewer cycles to 1.9% more, the
1.9 by texts of 4 KB for 0.1% more instructions; under a budget 15% fewer to 2.1% more,
and 42% fewer to 2.5% more. The first pages are the faster, since a row let go of is
compared once where picking the page out of all of them takes three. Rejected: a page of
a tenth of the rows cut so, 4 to 8% more instructions.

*A whole order after others.* On macOS a page put in order whole by long texts takes up
to 5% longer once the server has answered pages that are cut, for the same instructions
and not a page fault or a system call's time more: the allocator hands out what those
pages let go of in the order they did, and the next order's texts lie where that puts
them. It is not this change's alone. On main, 20 000 texts of a kilobyte took 7.87 ms on
a fresh server and 8.63 after a `count(distinct ...)` and a `group` by them, and here
7.87; of 4 KB main's went from 10.8 to 11.1 and these to 13.7. Linux shows none. Left:
what any statement leaves the allocator is every other's.

<a id="where-a-frame-lies"></a>*One build's sort took half as long again by where its
frames lay*, no instruction more. On Linux arm64 a page of 200 000 texts of 40 bytes
that is put in order whole took 38.9 ms by `/query` where main took 26.4, and 104
against 91 by texts of a kilobyte, for the same 249.7 million instructions
(callgrind). The same binary took main's time by `/batch` and by a call, whose frames
above the sort are others, and so did the one before it. With the stack moved 32 bytes
at a time through 5 KB, the sort takes 27 ms at 156 places and 32 to 36 at four, two
of them 4 096 bytes apart; on macOS, moved 16, it takes 14.7 ms at 311 of 320 places
and 18 to 28 at nine, a first page 11.3 and 12 to 21. What picks which order
runs (`order_ids_of`) had grown in its caller's frame: out of line it leaves that frame
alone, and each of the three routes takes main's time. `order_ids` stays out of line
too: taken into the other, its loop took one to four more instructions a row. In the
build that left, three pages by 40-byte texts or two numbers read 4 to 7% slower than
main's on the M1 by `/query` and 3 to 8% faster by `/batch`, for the instructions main
takes. Found, not explained, as [the walk of a sparse `near`](#a-wide-query) was: the
places are the same where two texts are compared without `cmp_kinds`, whose frame is
pushed at each, and where the keys are copied beside the sort's frame. A change to any
frame above can bring it back, so an order that reads slower for no instruction more is
read by a second route before it is believed.

<a id="what-an-order-compares"></a>*What putting rows in order takes* is told a budget
as their keys are read (`call::Ordered`): two comparisons a row to pick the page out,
and for each of the page's the logarithm of its length to put it in order. Two texts
are read as far as they are the same, a unit for 256 bytes, and by a language's order,
which reads a letter at a time, for 4; a list or an object 3 a value. So 499 pages by
`($1 + s) collate tr` over a 2 KB parameter, 222 s in one `/batch` of a megabyte for
9 980 000 rows charged, are refused after 0.4 s. How far two are the same is found by
32 of each 1 024 rows put in order, and only where keys as long, the same to their end,
would pass what is a row's own: names and titles are not sampled. Charged by their
length whatever they hold, a hundred thousand texts of a kilobyte in a language's
order, 0.1 s, would be thirteen million rows; compared with the row read before, two
beginnings a row's number chose would be none. A hundred beginnings of 2 KB are more
than 32 rows show, and what the keys take held is then the charge: 0.7 us a row of
it, 7 s in the whole bound.
The keys held past 8 MB are charged a row for 128 bytes, less two rows for each row
read: of a page that stops a few rows short of the end as of one that keeps all
(`an_order_is_charged_what_it_holds_and_compares`).

*What a budget's memory comes to.* Peak bytes a statement allocates, by the row it
is charged (200 000 rows of a value each, in process), and at 10 000 000 of them:

| | a row charged | the whole bound |
|---|---|---|
| `order` by one expression, seven, twenty, no `limit` | 115, 239, 55 | 1.2, 2.4, 0.5 GB |
| the same, `limit 10`, of a million rows | 14, 12, 2 | 0.1 GB |
| `order` by five numbers, by five short texts, no `limit` | 175, 266 | 1.8, 2.7 GB |
| `order` by a text of 1 KB or `upper` of it, no `limit` or a page at the end | 163 | 1.6 GB |
| `order` by a json value of fifty members | 65 | 0.7 GB |
| `group` by a unique field, one sum, five, fourteen, forty | 385, 850, 158, 154 | 3.9, 8.5, 1.6, 1.5 GB |
| `group` by a text of 1 KB | 185 | 1.8 GB |
| seven computed columns, forty | 291, 64 | 2.9, 0.6 GB |
| `count(distinct ...)` | 127 | held to 1 000 000 values a statement, 0.1 GB |

The widest is a collection of ten million rows, no two of a group, folded into five
aggregates each: a statement of ordinary size, which weighs one, at 290 bytes a group
and 110 an aggregate. Over a million such rows it is a tenth of that, whatever the
bound. Texts a statement makes out of what it was given are held apart from this, to
256 MiB over its rows ([crates.md](crates.md#limits)). Every row of the table past
0.3 GB is more than an answer may be ([charged too little](#charged-too-little)). A server that cannot spare it for a
token's request lowers `--request-max-rows`, which holds it in proportion.

*Its size*: the static x86-64 binaries that ship, 72 KB of `fennec-server`'s 9 217, 76
of the shell's 5 703 and 72 of the slim one's 3 199, as CI measured them: the weighing,
what a row's own values are told by, a page picked out of a part of its rows, names
looked up, and the charges where rows are examined, which 1.x may add to only [so
far](#charged-too-little). The browser module, which holds no budget, takes none of it:
95 bytes fewer than main's 902 259, and 104 fewer in the build without the indexes,
since a list, a group, a `having` and an `order` look a name up by one loop where each
held its own.

*Many names are looked up.* Each path a filter or a list names was looked for among
those before it, and each column's name, by the parser and again by the run, before
anything was charged: 100 000 paths took 11 s over one row, as many aggregates 11 to
read and 11 to run, computed columns 50 and 70. A `having` naming each of 100 000
sums took a minute more, a list of as many group keys 14 s, an `order` by them as
long. Natively they are looked up once they are more than 32, for every caller, and
take 40 to 350 ms (`Paths`, `query::Met`, `Named`, `Keys`; `many_paths_are_placed`,
`many_names_are_looked_up`, `many_names_are_told_apart`). All but as many group keys
that no aggregate stands beside, which take 7 s over one row and grow with the square
of the keys still, where one sum beside them takes 0.15
([charged too little](#charged-too-little)). A `set` of 20 000 paths into
one json field copied its value out and in for each, 9 s for a row; each is put in
place now, 0.2 s (`a_member_is_put_in_place_as_the_whole_was`).

*A value `count(distinct ...)` meets is hashed once.* Looked for, put in and moved as
the map grew, a title met once was hashed three times. It goes in a hash index's own
map, which keeps the hash beside the key: 17 to 50% fewer instructions, 17 to 54% fewer
cycles, for every caller, where the values are many, and 1% more of the first where a
million rows hold a few (`a_new_key_is_hashed_once`). This change had read 30% more
cycles there for the same instructions on an M1, in three layouts of the code; it was
where the frame of the loop lay on the stack: the one build, that frame moved 16 bytes
at a time, took 138 to 228 million cycles.

*What pays nothing new.* A `match` or a `near` of under 32 lists, within what its
budget leaves uncharged. That is 25 words of an index of words, or 25 dimensions;
read by `fuzzy`, or over an index of prefixes, a word brings several lists and
fewer pass 32. Over 100 000 and 400 000 documents of twelve of Zipf's words, 25
words drawn alike from their 50 000 are charged what they were, read by `fuzzy`
too -- in the review's corpus 10 224 rows by `fuzzy` where they were 6 604 --
and over `@text(prefix=4)` 57 037 rows where they were 54 862, and 111 530 where
110 942; 40 words there 18% and 26% more, 49 and 53 ns a row where they were 59
and 71. The walk of under 32, and every walk no budget holds, is the machine code
it was: the instructions of `search_charged`, the loose `search`, the budget's
`held` and both of the sparse index's alike in a release server built with this
and without, their literals' addresses apart. A query a budget is told more of
than its text takes a copy of its own for that (`TextIndex::told`). Over HTTP
(200 000 rows, three identities a build, eight or nine rounds, the median
process) 25 words took +0.00% of the instructions and +0.4% of the cycles with a
scoped token, +0.01% and -3.2% with the server's; two words -0.03% and +0.5%,
+0.45% and +0.4%; five by `fuzzy`, which a budget now counts the walks of, +0.2%
and +0.3%; five sparse dimensions +0.1% and +0.3%, and +0.07% and +0.2%; main
against itself 0.1% of the instructions and up to 2.8% of the cycles. Measured
again once a repeated word was looked up (200 000 rows, three layouts of two
identities a build, three to seven rounds, the mean of their medians, instructions
and cycles): 25 words +0.00% and -0.1% scoped, -0.01% and -0.6% the server's; two
by `fuzzy` +0.5% and +0.1%, +0.00% and +0.5%, five +0.2% and -0.0%, -0.1% and
+0.0%; `in` lists of 2, 20 and 900 texts over a `@hash` field -0.7% to -1.2% and
-2.8% to -6.7% either way; a scan by an expression -0.1% and -1%; a scan by a list
of 20 floats, compared one at a time, +0.6% and +1.2% scoped, nothing the
server's.

*Two builds on the way read slower by where things lay*, no instruction more.
One laid `held` elsewhere, 7.8% more cycles at 25 words, and nine `nop`s before it
took them back: a [layout's luck](#asked-apart), so `held` keeps the name, and
with it the place, it had, and the walks beside it are named to come after. In
the other the server's token's sparse `near`, which no budget holds, took 36% more
cycles for five dimensions, all of them slots discarded after a wrong guess
(28% of them against 16%, Apple's counters), wherever the linker put the walk and
its heap's `pop`: its frame began 48 bytes past a cache line, for a budget's guard
sixteen bytes larger in a frame of the request's above it, and 0 or 32 past in
main and each build that did not. `Spare` is two `u32`s, and the guard eight bytes
smaller, for that alone. Found, not explained: a change to any frame above can
bring it back, and an order of the walk that does not care is work of its own.

fennec-server's code is +19.4 KB of 5 705 (1 000 bytes each), the two wide walks
5.6 of it and what reads a query 4.5, and the static x86-64 binaries that ship +28
KB of 9 085, the shell +24 of 5 575 and the slim one +24 of 3 075: a refusal
cannot be added in 1.x, and one walk that counted would have cost every narrow
one. The browser module, which holds no budget and no scoped token, takes none of
it: 271 bytes fewer, the asking of a token's rows, which it held and never ran,
left out.

*Left out.* A heap of the heads in place of the scan: the work taken out rather
than charged. In a stand-alone model of the two loops, a thousand lists no
document shares took 39 ns a document against 2 017, a hundred 27 against 129;
where five lists hold each, a thousand 196 against 2 078 and a hundred 137
against 163, even at 64; and slower under that, eight lists 66 against 40. So it
would be a walk beside the scan's for wide queries, a budget or none, whose
additions must keep their order for the scores' last bits; a charge can loosen
in 1.x, so it is an option there. A limit on a query's words: a refusal of what
a small collection answers in microseconds.

*What it costs.* The server's token's statements pay nothing new in a
process that never took a budget: `call_room()` is `usize::MAX` and
`examine` one relaxed load; once one was taken, a full token's statement
takes one thread-local read a pass, never a row. A scoped token's statements
pay the same and one `examine` a pass; a request two thread-local swaps, and
one more pair for `examined_across`. The first form counted the budgets
alive in one atomic (`call::BOUNDED`), bumped up and down by every scoped
request and read by every statement: one cache line moving between the
connection threads at each request, which a single client's instruction
count cannot show (the review's finding). In a stand-alone model of it
(`rustc -O`, requests of 1.7 us each asking three times, the median of
eleven rounds, twice, at a load of 2.9-3.9), the count took 76 to 125 ns
more a request on six and eight threads (+3.6% to +5.4%) and nothing on one
to four. A flag set once and never cleared is only read after the first
budget, its line shared by every core: -19 to +8 ns against no budget at
all, inside what no budget read against itself (-26 to +11). Measured after
it in instructions a request (`make instr-compare EXAMPLE=rows
MODES=scoped,token,get`, eight identities, seven rounds), against main: a
scoped get +21 (+0.07%), the server's token's +16 (+0.06%), an open server's
-12 (-0.05%); against the count's form -11, -35 and +45; the tree against
itself -83, 0 and -8; each inside two standard errors. Measured for this
change in instructions a request (`make instr-compare EXAMPLE=rows
MODES=scoped,token,get`, eight identities a build, seven rounds, at a load
of 3.3-3.4): a scoped get by id +109 (+0.36%), the server's token's +68
(+0.27%), an open server's +13 (+0.06%), each inside two standard errors;
main against itself read -90, +63 and +9. The browser module, which has no
named statements and so no budget, +48 bytes (-131 brotli, noise): its text
index sums no list, where summed the lists were 0.8 KB of it. With a `match`
charged what it reads it is +87 (+20 brotli, noise; the module without the
indexes +46, as before): a charge there is of no size and the walk is made
once (`text/charge.rs`), where left to fold away the second was 176 more.
fennec-server's code is +6.6 KB of 5 567, 2.5 of it the ranking's second
walk and what it is charged by; its stripped macOS file is +32 bytes, inside
its last page.

*Rejected.* Off by default, documented as advised: 1.x only grows a
frozen surface, so a refusal turned on after 1.0 narrows `/query`, a
major version, while any read token could spend 7.5 s of a core. A
deadline or a statement timeout: the engine has no point to cancel at,
and a refusal by time depends on load and the machine, so replicas, the
simulator and the tests would disagree; the conventions assert counts.
A lower default, 100 000 (`--call-max-rows`'s) or 1 000 000: it refuses
ordinary statements -- the page of 100 parents' `lookup`, the page at
offset 100 000, a count over a million rows. A budget a statement: a
`/batch` would multiply it, bounded by its body alone. A cap on facets a
query (202.3's first form): it bounds the facets, never the rows each
reads, where a charged pass bounds both with no new error. Holding the
server's token: the operator's tools run with it, and the rates hold it
not. The smaller of a call's budget and the request's inside a call: the
call runs with its own text's authority under the bound its operator
chose. Charging in cost units, an index's rows below a scan's (a `@hash`
count 2-3 ns a row against 43): deferred, one row a unit being
predictable. Charging less is open to any 1.x release, where charging more is not
but for [the exception](#charged-too-little).
`@hash` probes of an `in` list: 64 ns a value, 6.4 ms for the 100 000 a
parameter's or an inner `get`'s list holds, and a written one's bounded by its
text.

<a id="charged-too-little"></a>
## What is charged too little at 1.0

A charge is an estimate, and a caller who writes a statement for it finds where it is
short. Were a charge as frozen as the bound it counts against, each such shape would
stand until 2.0, or hold 1.0 back; so [the contract](compatibility.md#not-frozen)
leaves the charge out, and says when it may rise: for a statement that holds a core
for more than ten seconds inside the default bound, or takes more memory than an answer
may (`--http-max-answer-bytes`, 256 MiB), and never for one that takes less. A pull
request that raises one names the shape here, its time or its memory before, and the
release's changelog says it.

Known at 1.0, on one M1, inside the default 10 000 000 rows of a scoped token's
request, each answered 200:

| Shape | A row charged | The whole bound |
|---|---|---|
| a filter, an `order` and a computed column, each just within the weight a clause is left (`FREE`) | 4.1 us | 37 s, ten statements over a million rows in a `/batch` |
| one clause just within it: a kilobyte searched once by `ilike` | 1.6 us | 16 s |
| a row's own read, charged one whatever the row holds: a list of fifty texts; a text of 40 KB; one of a megabyte; one path alone in a group or an aggregate, by the members before it, 12 ns each | 2.8 us; 2 us; 0.05 ms; 5 us of five hundred | 28 s; 20 s; 500 s; 50 s |
| a hundred thousand group keys, no aggregate beside them: 2.7 MB of text, 99 733 rows charged over one row | 71 us, by the square of the keys | 7 s a statement, 3 minutes for the twenty-five a `/batch` of 64 MiB holds |
| `group` by a field no two rows share, with five aggregates; `order` by five short texts, seven computed columns, no `limit` | 850 B; 266, 291 B | 8.5 GB; 2.7, 2.9 GB, of ten million rows |

*A row's own read*, once a pass, is 96 ns where a row holds what rows mostly do. A
caller who may write a document of a megabyte can have it read as often as the bound has
rows. What a row holds is known only as it is read, and a pass that only reads asks its
budget nothing a row; the longest document of a collection, kept as rows are written and
opened, would say which collections need asking. It is a change to every write, and one
of its own. *Sharing one free weight among a row's clauses* would close the first, and
charge statements of ordinary size, a filter beside an `order` and a list, two rows a
row: left, by the owner's decision.

## Retry-After in bodies

**Every 503 says when to come back, in its body too.** A move's or a
failover's 503 carried `Retry-After: 1` as a header alone, and the sync,
which reads bodies, came back after its own 250 and 500 ms where the node
had said a second. `Response::retry_after` writes `{"error",
"retry_after"}` beside the header, as `quota::refusal` writes a 429's: a
write to a frozen tenant or one the lease does not let this node take
(`handle_admitted`, the schema's apply), a held claim on a tenant closed
here, a standby router without its directory, the ceilings of connections
(node and router) and subscriptions (JSON now, plain text before), a node
going down (`Refused::response`, the 503 of a tenant opened during the
shutdown), `/_changes` over a database going, and a connection no thread
could be made for (node and router, [http.md](http.md#connections-without-a-thread)).
Both runners already waited
a 5xx's `retry_after`; two scenarios hold them to a write's 503s of a move
and a lapsed lease, waited a second and not cut short by `online`, and a
stream's 503 from a standby router. Every SDK's error carried a body's
`retry_after` for any status; the Go and .NET tests freeze a tenant on a
real node and read it. A page on another origin reads the router's own
answers -- a standby's 503, a 404, a 502 -- once the router has
`--http-cors` (below).

**A router passes a node's wait on.** The router answered a node's refusal
of a tenant's delete or of a create's schema as a `Fail`, its words alone
(`refusal`, the review of #903): a node's 503 at a delete -- the node going
down, a create of the name under way -- reached the router's caller with no
`Retry-After` and no `retry_after`, where the node had said a second. Its
pool hands back a node's body and not its head, so `relayed` reads the
body: the words as before, and the `code`, the `quota` and the wait
(`retry_after`, `retry_after_ms`) carried, `Retry-After` and
`Fennec-Quota` written from them, a 503 naming no wait -- a proxy's -- told
a second. `fennec-shard`'s
`a_nodes_refusal_is_relayed_with_its_wait_its_quota_and_its_code` holds it
through a node that answers a delete 503. A refusal's path alone, read once
it came: nothing a request that is let through runs changed. A forwarded
request is relayed with its head whole and was never this path.

**A 429 says its wait to the millisecond.** A quota's and
`--request-rate`'s did from the first, but `--call-rate`'s two -- a call
past it (`calls::admitted`) and a write whose runs of statements bound to
it are past it (`charge_runs`, answered by `error_response` and
`batch_stop`) -- said `"retry_after": 1` alone while their words said
"write again in 486 ms": every client reads `retry_after_ms` first, so it
waited the whole second, and a board's two moves of 300 cards were
answered in 2.9 and 4.0 s (the Rookery spike). `Response::retry_after_ms`
writes the three -- the header in whole seconds rounded up, the body's
`retry_after` and `retry_after_ms` -- for `--request-rate`'s and both of
`--call-rate`'s; a runs refusal's milliseconds are read back off its words
(`calls::wait_ms_of`), the one place they are, since an engine `Error`
carries text alone. A refusal's path only: nothing a request that is let
through runs changed. `bound.rs`'s
`a_scoped_writer_s_runs_are_charged_to_its_call_rate`, `named.rs`'s
`a_caller_past_the_rate_waits_and_a_call_past_its_rows_is_put_back` and
`a_batch_stopped_after_a_landing_is_never_told_to_come_back` hold each to
the milliseconds its words name.

**Nothing that landed is told to come back.** A 503, and a 429 naming its
wait, say nothing ran: the JS and Python clients send such a request again
whatever it is ([js-client.md](js-client.md#retries)), as a proxy or a
retry policy may. A `/batch` holding a `compact` runs a statement at a
time, so its stop may come after statements landed, and two answers told
such a batch to come back: `answered_under_lease` turned a stop's 403 into
the move's 503 while the tenant was frozen -- `freeze_as` sets the flag
before it waits for the requests in flight, the batch among them -- and
`batch_stop` answered `--call-rate`'s 429 with its `Retry-After` beside
`completed`. Sent again whole, the first statements were made twice. A 403
is the 503 now only where nothing landed (`wrote`, the lapsed lease's
check), the stop answered as it stands otherwise: the freeze waits for the
request, and the move takes what it wrote. And `batch_stop` answers a 429
or a 503 stop after a statement was applied as a 409 naming no wait, its
words saying the statements from `at` on were not made and are to be sent
alone. A 409 rather than the 429 without its header, since a 429 is a
come-back to the retry policies that read one, a header or not (urllib3's
`status_forcelist`, `go-retryablehttp`'s default), where none resends a
409. `--call-rate` charges a scoped token's runs alone, and a scoped
token's batch is one block, put back whole: no stop of its has a landing
before it today, and the 409 is the rule's, for one that comes to. The
clients hold to the rule from their side too, never sending again a 429 or
a 503 whose body says `completed` is above 0. `lib.rs`'s
`a_frozen_tenant_tells_a_refusal_to_come_back_only_where_nothing_landed`
and `a_batch_stopped_after_a_landing_is_never_told_to_come_back` hold the
server to it.
