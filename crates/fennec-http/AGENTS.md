# AGENTS.md

fennec-http's invariants -- quotas, the HTTP server and held writes -- for code in `crates/fennec-http/`. Access -- scoped tokens and their rules, field lists, the server's own collections, tenant binding, whom a token is for and its expiry -- is in [src/access/AGENTS.md](src/access/AGENTS.md), beside its code (`src/access.rs`, `src/access/`): read it before changing either, or a path a token's statement takes. A connection's rules -- the thread it gets or its 503, the HTTPS listener, the time a request and an answer have, a body's ceiling and chunked bodies -- are in [src/conn/AGENTS.md](src/conn/AGENTS.md), beside `src/conn.rs` and `src/conn/`: read it before changing how a connection is accepted, read or written. A node's syncs are in [src/tenants/AGENTS.md](src/tenants/AGENTS.md), beside `src/tenants/syncs.rs`: read it before changing them. Replication and archives -- what a primary ships and a copy takes, a write's time, a reopened primary's records, a node's archive stream, `/_changes`, `Fennec-After` and a replica's comparison with its primary -- are in [src/replication/AGENTS.md](src/replication/AGENTS.md), beside `src/replication.rs` and `src/replication/`: read it before changing either, `node_stream.rs`, `digest.rs` or `cdc.rs`. The archive and the seal moved out of this crate into `crates/fennec-archive`, above it, with their rules ([its AGENTS.md](../fennec-archive/AGENTS.md)): read them before changing `crypto`, `objects`, `lease` or the replication stream they take. The rules every change meets, and where every other area's are, are in the root's [AGENTS.md](../../AGENTS.md). It is written from CLAUDE.md by `make agents-md`: edit that one.

## Invariants

### Quotas and retries

**[A tenant is held to its quota by its node, a block as it
lands.](../../docs/design/quotas.md#tenant-quotas)** A block or spill past
its bytes or rows is put back (507) as it lands (`Database::set_limit`),
one only taking away let through; a refusal names the bound alone, and a
rate charges a request's own thread alone (`writing_here`). The router
enforces nothing but sends the quota to the tenant's node, standby,
replica, a move's target before the flip and a promoted copy.

**[A quota is a refusal where waiting makes no room, a wait the server
names otherwise.](../../docs/design/quotas.md#quotas-in-the-sync)** A synced
507 naming a `quota` is put back; a retry waits `retry_after_ms` where
longer than its backoff.

**[A scoped caller is held to `--request-rate` before anything
runs.](../../docs/design/quotas.md#a-callers-request-rate)** Charged once
a request, as `authenticate` verifies its token with its database
(`rate::admitted`), never a held write's run again (`rate::again`). Its
request examines at most `--request-max-rows` rows, a `/batch`'s
together ([rows](../../docs/design/quotas.md#a-requests-rows)): the
guard `examined` takes in `handle_for`, at an MCP tool call, around a
subscription's seed and at each of its turns, charged where a call's rows
are (`examine`), a statement the work it does: a scan by its length, never
a row; each facet pass, over a set its rows, or its index's entries at 128
a row where testing them is the less work (`entries_cost`); an exact
`near`'s vectors, a sparse one's once for 32 of the query's dimensions; a
walk by id of [ids far apart](../../docs/design/quotas.md#ids-far-apart), a
row more for 128 empty slots a row (`Database::apart`); a row's value
compared with [a list no set holds](../../docs/design/quotas.md#a-long-list),
32 values a row (`call::compared`); a row by
[the weight](../../docs/design/quotas.md#a-rows-weight) of what is evaluated of
it, worked out once a pass, before it runs, and one for a statement of ordinary
size (fennec-core's `engine/weigh.rs`): a clause that evaluates anything a row,
a group or a child is weighed there and charged `examine(rows * weight)`
(`Database::weighed`), a filter as its parts are reached (`Test::Weighed`);
[what a row's own values take](../../docs/design/quotas.md#a-rows-own-bytes) as
they are read: a test, a function or a path that reads one to its end tells
its length (`call::told`, `Filter::told`, `Store::read_paths_told`), and what
holds one until the answer is charged its bytes (`call::kept`), an `order`
those of its keys and [comparing
them](../../docs/design/quotas.md#what-an-order-compares) (`call::Ordered`); a
parameter named again its bytes (`weigh::repeated`), and a dense `near`
[its beam](../../docs/design/quotas.md#a-near-by-its-beam), before it is
walked; a `match`'s ranking and a sparse `near`'s walk the
postings they read, told once a turn (fennec-core's `text/charge.rs`), whole
lists where they are read whole (`match` as a filter, a sparse `near` that
sums, which is walked where they do not fit the rows left), and of
[32 lists or more](../../docs/design/quotas.md#a-wide-query) the list heads
it looked at where they are more, 32 a row (`charge::Wide`), a narrower walk
the machine code it ran; what a `match` does besides, of whatever length,
past one allowance a budget and never one a statement (`call::SPARE`): its
text, `fuzzy`'s walks of the dictionary, and the rows asked how a word typed
with accents is spelled, by a ranking and by `highlight()` (`charge::Asked`);
a point walk's tests. What repeating a word or a value would multiply is
taken out for every caller instead, held by a count
([a word](../../docs/design/quotas.md#a-word-repeated)). 400 past it, a write put back, never cut. A held write's
runs share one budget (`examined_across`), each look held to its bound apart.
A call's body is held to `--call-max-rows` alone and hands the rest back
(`call::LEFT`); the server's token is not held. A charge rises in 1.x only for
a statement that holds a core past ten seconds inside the default bound or
takes more memory than an answer may, never for one that takes less
([charged too little](../../docs/design/quotas.md#charged-too-little)).

**[Every 503 says when to come back, in its body
too.](../../docs/design/quotas.md#retry-after-in-bodies)** Write one with
`Response::retry_after`, a tenant's file held elsewhere one too
(`hold_tenant`); a 429 says its wait to the millisecond too
(`retry_after_ms`, `Response::retry_after_ms`), and a router passes a
node's wait on (`fennec_shard`'s `relayed`). Nothing that landed is told to come back: a
`/batch` stopped after a statement was applied is never a 503 nor a 429
naming its wait (`answered_under_lease`'s `wrote`, `batch_stop`'s 409),
which a client sends again whole.

### The HTTP server

**[An `Idempotency-Key` makes a write
once.](../../docs/design/http.md#idempotency-keys)** The write and its key's
`_idempotency` row are one block, the key its caller's for a scoped
token (`Scope::authority`), the key with another request 422 and two keys
400; a failed write or a `compact` keeps none. Every path asks `idempotent::replay` under
the write lock it then keeps the key in: `keep` deletes no row where that
look found none (`Key::absent`) under the expiry it keeps (`ensure` moving
none). A replay answers only once the first try's record is as durable and
sent as its answer was to be: under `--sync always` every path that finds
a key runs `Database::durability` after its lock (`idempotent::replay`),
and a failed fsync is its answer, never the kept success; after a storage
error a replay is the refusal under either `--sync`, its outcome unknown.
A replay is a write's answer on every path, a call made to read's and a body
that no longer reads (`refused_unread`) too (`metrics::wrote`), asked of a
tenant's lease (`answered_under_lease`).

**[Refusals and schema changes are logged; a refusal
waits.](../../docs/design/http.md#audit)** Only `audit::verified_as`,
where a token checks out, clears its kind's wait (`audit::Kind`); a new
check must call it, and nothing infers it from an answer. A node believes `Fennec-Router` from the router alone.
A tenant named past `~`, a router's stand-in for one it does not place
([router.md](../../docs/design/router.md#tenants-it-does-not-place)), is
asked every credential as one held, then answered 404 before
`Tenants::get` (`route_tenant`): no file of its name opens.
A refusal is counted by its address, an IPv6 one's /64
(`audit::counted_ip`, the hooks' count's key too), in a table that, full,
lets the count refused longest ago go (`audit::ADDRESSES`): never every
count at once. An `admin` line is the route's that answered, marked as
it is chosen from the decoded segments (`audit::admin_route`:
`route_tenant`'s `/_admin/`, an import's, the router's `/_shard/` arms),
never read off the target's text; a new admin route marks itself and
reaches `audit::http`, which lets the mark go, and a `POST` that reads
takes it back in its own arm (`audit::admin_read`). A request refused
before any route -- `open_refusal`'s 403, a token-less router's -- is a
`refused` line (`audit::refused_foreign`) whatever its path, a new such
refusal too.

**[Every request has an id, in its answer and every line it
wrote.](../../docs/design/http.md#request-ids)** `tests/datadog.rs` and
`tests/logs.rs` hold `monitoring/datadog/` to what is sent.

**[A request is a trace, sent over OTLP.](../../docs/design/http.md#traces)** A
thread-local from `begin` to `end` -- a scheduled run's from `begin_run` to
`end_run`, one `start` and `finish` for both -- `discard`ed before a stream
takes the connection over; a span names a statement's shape, never a value
-- a binding's or an event's statement a child by its name (`ran_spans`),
never the event's key or body -- and a request never waits on the
collector.

**[`/_metrics` counts at the edge, a shard per
thread.](../../docs/design/http.md#metrics)** Timed around `handle`, counted
before the answer is written; no label names a tenant or its collections,
and `--metrics` attaches no watcher. The scheduler's families are written
only once a look was made (`schedule::LOOKED`), a server holding no
schedule scraping the bytes it did, and are one set of atomics: one thread
a process counts them; the hooks' once a hooks file was read
(`hooks::SERVING`). The process's memory is asked of the system at the
scrape, never between (`process_memory`), the cgroup's families declared on
every machine and sampled in a cgroup v2 alone: the API dumps and the alert
rules' check hold them so.

**[`/_stats/statements` counts by shape, a tenant's
apart.](../../docs/design/http.md#statement-counts)** Literals are `$n`
(`statements::shape`), a quoted key kept as written; a shape the server
counts of its own -- `schedule <name>`, `after <name>`, `hook <name>` -- is
keyed where no client's text is (`statements::own_key`). A shape names every collection,
so they take what reads the data unscoped or the admin token; on a tenant
node a tenant reads its own, and every tenant's, named, are the admin's
alone.

**[A webhook is verified by its signature before anything of it is read,
and every refusal before is one 401.](../../docs/design/named-statements.md#verifying-an-event)**
`POST /_hooks/<name>`, on a file's server under `--hooks`, and a node's
`/t/<t>/_hooks/<name>`, asked in `route_tenant` before the tenant is looked
up against its secrets in the node's memory (`tenant_hooks::Store`) and held
after its open to the set it holds then (`Store::is_current`), is the
one route running a statement without a token, judged before
`authenticate`: `hooks::verified` reads the scheme from the headers
present (each once, one `t`, `webhook-*` or Svix's `svix-*`, never both)
and checks two HMAC-SHA256s always (`crypto::HmacKey`, `ct_eq` with
every signature through `compared`, `v1` alone, the process's random key
for a secret missing, never verifying) over the raw body, as far as the
widest hook's ceiling, and the timestamp it signs, within the hook's
tolerance and ceiling, before the body is parsed, a tenant opened or a
lock taken. Every failure before -- headers, scheme, tolerance, ceiling, no
such tenant or hook, the signature -- is one 401 after the same work, its
check named in the log, the audit's `refused` line and
`fennec_hook_unverified_total` alone; it waits by the hooks' own count, by
the address and the name the decoded path names (`hooks::failed`, `hooks::named`) -- a router forwarding the
node's 401 with no `WWW-Authenticate` too (`audit::hook_forwarded`) -- and
a verified event never calls `audit::verified`. A secret is a hooks file's
or a tenant's `<t>.hooks` (fennec-shard's rule), never the database's, an
archive's, a log's, a trace's or an answer's but `hook-secrets`'. An
event's key is a value its signature covers -- GitHub's its body's digest,
never `X-GitHub-Delivery`, which nothing signs (`key delivery` refused at
the start and at a hook's `PUT`; a set 0.2.0 kept with it reads whole,
that hook's verified events refused 409 naming `key body`, listed not
armed, `Hook::delivery`, `Store::armed`) -- kept more than twice the
tolerance and `SKEW_MS`. A sender is
told 2xx only once its event
is durable whatever `--sync` says (`hooks::taken` flushes as `--sync
always` does), and a standby is sent it (`Feed::standby_sent`, an archiver's
or a read replica's stream none, each saying so on its request; else 503),
or where resending changes nothing, a replay no sooner than its first try,
a standby sent its key's block (`HeldKey::seq`); a tenant's asked of its
lease after (`answered_under_lease`, 500 `outcome: unknown`). Any other
answer is the refusal's status, told as a scoped caller is
(`hooks::told`), never a 410 or a 3xx.

**[A statement is parsed once, and an answer goes out in one
write.](../../docs/design/http.md#parse-cache)** A JWT's scope is ANDed into a
copy, never the cached parse; an answer is one `writev`
(`http::write_parts`), over TLS one plaintext whose records go in one. A
read's answer is written by the counted writer (`json::rows_array_within`,
`Database::query_json_within`), refused 413 past `--http-max-answer-bytes`
as it passes it, never cut ([its ceiling](../../docs/design/http.md#an-answers-ceiling));
a write's is answered whole, a batch's read lines held beside its writes
once its block landed and the lock was let go, past it the stop saying its
writes landed (`reads_line`, `landed_past`): no writer waits on a batch's
answer but a keyed one's, kept with its key, and a held one's, put back.
A new way to answer a read's rows writes through it.

**[A text's lists are read as written at once from its second
request.](../../docs/design/vector-search.md#numbers-in)** Its parse-cache
entry, or a long text's hash (`api::HINTS`), keeps the places its last
request read again (`Cached::hint`), held to `Database::exactly` each
request, a whole list read so given back as the quick read's vector
(`value::whole_vector`): no value depends on a hint, whatever text or
tenant left it. A hint keeps at most 4 096 places, a shard of long texts'
16 384 (`HINT_PLACES`, `HINT_BUDGET`); a page's documents' lists are read
again alone (`fennec_ql::read_listed`).

**[A seed goes in parts, read a page at a time.](../../docs/design/http.md#seeds-in-parts)**
Past `SEED_PART` bytes of rows a seed is several `seed` events of one
`seq` (`part` past the first, `more` before the last), each `SEED_PART`
and one row at most (`Part::push`), each page read on
a pin with no lock held (`sse::send_seed`) -- the shape's own, or the rows
the lock's answer names (`Database::pin_rows`) -- so no stream holds a
seed whole, but past the pins' budget a seed is read whole under the lock
(`Source::Whole`), its parts cut from that answer; one read again after parts of it went out is sent from its
start, its first part without `part`, which a client takes as the seed
begun anew. No event passes fennec-abi's `ANSWER_MOST` (128 MiB), what
every client reads of one: changes whose event would are sent as a seed
in parts instead (`Stream::change`, `Told::Past`), never as change parts,
which would grow the sync protocol; a row whose JSON alone passes it --
one put's control bytes, six bytes each, or a row `set`s grew -- ends its
seed with an `error` naming the row and a `retry_after` (`row_past`),
never sent for every client to read the figure of and open again.

**[A plain `get` is written as JSON from the stored
documents.](../../docs/design/http.md#json-from-stored-rows)**
`Database::query_json` must match `query` through `json::rows_array_into`
byte for byte (`tests/query_json.rs`).

**[A row's tag is its JSON as its reader is shown it, and a write's
preconditions are judged under the lock that writes it.](../../docs/design/http.md#row-tags)**
`GET /<name>/<id>` answers `ETag`, `conditional::tag` of the bytes it
answers, which `row_into` writes, the one way for a read and a write: a
field a read rule withholds is in no tag. `If-Match` and `If-None-Match`,
every line of each one list (`Preconditions`), on `PATCH`, `PUT` or
`DELETE /<name>/<id>` are judged in `rest_run` (`looked`) under the write
lock that then writes, before its block opens -- never on a read lock
before it -- a refusal 412, nothing written, waiting as one read from
others' writes does. A write's `If-None-Match` that is no list is 400
(`reads`): naming nothing, it let the write through. Elsewhere they are
refused (400), never passed over: on a write by a filter, `/all`, `POST
/<name>`, `/_schema`, a `/_changes` consumer, a node's `/_admin/` or a
router's `/_shard/`; at `/query`, `/batch` and `/_call`, `If-Match`
whatever they run, `If-None-Match` where they write (a read's is its poll).
A scoped token's conditional write is a `PATCH` or `DELETE`: its `PUT`
names the id, 403 whatever it asks
(`put_row_refused`), the server token's alone. A conditional write's
`ETag` is worked out under the lock (`tag_after`); an answer carrying a
row's tag says `Cache-Control: no-transform` (`Response::no_transform`),
or a proxy compressing it weakens the tag `If-Match` compares strongly.

**[An answer past `--http-gzip` goes as gzip where its client takes it,
never one carrying a tag.](../../docs/design/http.md#compressed-answers)**
JSON, NDJSON or text that long says `Vary: Accept-Encoding`, gzipped where
`gzip::wanted` (taken, the named client not local) and it shrinks, in one
`writev`; never with an `ETag` (but a studio file's) or `no-transform`, nor
a `HEAD`. A stream is one member, each event deflated alone and sync-flushed
(`gzip::Stream`), nothing kept between. Deflate is ours.

**[Every HTTP dial takes HTTPS by its URL.](../../docs/design/http.md#dialing-https)**
`https://host:port` -- a primary, a node, a region's router, the OTLP
collector, `fennec backup` and `mcp --url` -- is dialed over TLS
(`dial::tls_of`), its handshake inside the dial and bounded
(`dial_within`), so a refused certificate sends nothing; the CAs are
Mozilla's or `--tls-ca`'s, never both. A node's scheme is in its address,
never a field an older router would skip (RELEASING.md).

**[The OpenAPI document is held to the routes.](../../docs/design/http.md#openapi)**
`GET /_openapi.json` is written once a process from one table
(`openapi::OPS`), the binary's whatever the flags, so it asks no token
and names no build (`DOCUMENT_VERSION`). Every object of an answer but the map
`facets` says it is open, and no answer has an `enum`. A route gets its row in the same
change: `every_route_the_server_matches_is_documented` reads every route
fennec-http's and fennec-shard's dispatchers match and finds each in the
table at every place its code serves it (`REGIONS`: a new routing function
gets its region), a route in a form the scan does not read teaching it that
form; fennec-server's and fennec-shard's `tests/openapi.rs` send every
operation a file's server, a tenant node and a router list, none answered
404 or 405, each whose `security` asks a token 401 without one, a HEAD
only where listed. [The API only grows](../../docs/design/http.md#compatibility):
`tools/openapi_compat.py` holds the three documents to
`integrations/openapi/`, and main's copy of it to main's, reading the
change's `BREAKS` as data (CI's test job, `make openapi-check`); an
addition writes the baseline again in its change (`make openapi-golden`),
and a break -- an operation, a status, a field or a way in removed, an id or
a path parameter renamed, a flag added, a field made required or answered
no longer always, a request type narrowed, a token or scope asked where
none was -- is named in its `BREAKS`, a literal, with its reason and moves
`DOCUMENT_VERSION`, a whole number, forward, never let through by writing
the baseline alone. [What a route takes](../../docs/design/http.md#what-a-route-takes)
it reads or refuses (400), before anything is written: a parameter or a
member it does not know, or one given twice, a line a route
(`api::parameters`, `no_parameters`; a body's members in its parse), an
unknown header, a `DELETE`'s body and a status read's query string alone
passed over. A body is described from its handler's
parse, closed where that is, `tests/openapi.rs` sending each closed one a
member it does not know; one taking any field, or sent between a router
and its nodes, is open on purpose and says so; the documents state no
default. A route leaving is deprecated first: its row's `deprecated` is a
`pub const` `Deprecated` its handler marks every answer with
(`Deprecated::mark`: `Deprecation`, `Sunset`, `Link`, exposed to CORS), no
dispatcher looking for one; the `tests/openapi.rs` pair send each
operation so its handler answers it (its token, a hook's signature) and
hold each answer's mark to the document.

**[A server that asks for no token answers only under this machine's
name, and a page only of its own origin or
`--http-cors`'s.](../../docs/design/http.md#open-servers)** Without
`--http-token` and JWTs (`open_refusal`), `cors::foreign` refuses (403),
before routing but for `/_health` and an allowed preflight, a `Host` or
`X-Forwarded-Host` (only refusing) not localhost's nor an IP, and an
`Origin` not its own, scheme and all, nor `--http-cors`'s, and, unless
`--insecure`, a router's forward past loopback
(`audit::routed_past_loopback`); the router's is fennec-shard's.

### Held writes

**[`Fennec-Wait` holds a `set` or a `del` that writes nothing until it
can](../../docs/design/waits.md#fennec-wait)** (`fennec_http::waits`, 30 s at
most), each run `handle` whole, token and all; a `put`, or the time read
but as a field against `now()` plus or minus integers or parameters, is
refused (`holdable`), and a REST write (`off_write`). A call is held by its body, an `insert` refused, and
whether it wrote is asked of the database (`waits::Mark`), never its last
statement's answer; a binding's unmet `require` (`Database::woken`) is
answered at once, never held. At its wait's end it runs once more where
a write landed or its moment came since its last run (`waits::Ran`,
`Next::Due`), so it never answers what the database no longer holds; a
shutdown answers its last. Its answer at its wait's end, or a
shutdown's, waits for the disk as a refusal does (`held_answered`), its
runs for none (`waits::plan`). The builders refuse `wait` on a database in
the page (`LOCAL_WAIT`).

**[A write wakes the held writes reading what it wrote, a row going to the
group ranking it first](../../docs/design/waits.md#waking-held-writes)**
(`Waits::wrote`, `waits::settle`). A landing that cannot name its
collections wakes every group (`None`). The order binds held requests
alone: a run out of every group -- a request's first, or one at its
wait's end (`Ticket::leave_to_run`) -- takes what it finds as an unheld
request does, and a head given that row finds nothing and keeps its
place (`Ticket::again`), never a row lost.

**[One held request looks for every group, and a group finding nothing
looks among the rows written since](../../docs/design/waits.md#the-leaders-looks)**
(`waits::look_all`): a look among the rows written must pick as the whole
pick does, which runs wherever that is not shown -- a load, a compact, a
maintenance or a schema mark moves `epoch` (`wrote(None)`).
