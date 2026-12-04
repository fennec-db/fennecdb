# AGENTS.md

fennec-http's invariants -- replication and archives, quotas, the HTTP server and held writes -- for code in `crates/fennec-http/`. Access -- scoped tokens and their rules, field lists, the server's own collections, tenant binding, whom a token is for and its expiry -- is in [src/access/AGENTS.md](src/access/AGENTS.md), beside its code (`src/access.rs`, `src/access/`): read it before changing either, or a path a token's statement takes. A connection's rules -- the thread it gets or its 503, the HTTPS listener, the time a request and an answer have, a body's ceiling and chunked bodies -- are in [src/conn/AGENTS.md](src/conn/AGENTS.md), beside `src/conn.rs` and `src/conn/`: read it before changing how a connection is accepted, read or written. A node's syncs are in [src/tenants/AGENTS.md](src/tenants/AGENTS.md), beside `src/tenants/syncs.rs`: read it before changing them. The rules every change meets, and where every other area's are, are in the root's [AGENTS.md](../../AGENTS.md). It is written from CLAUDE.md by `make agents-md`: edit that one.

## Invariants

### Replication and archives

**[Replication ships only what is on disk, by the change counter.](../../docs/design/replication.md#replication)**
Every write goes through `wal`, its record moving the counter by its
writes (`writes_in`); the history and a tail's graphs, which move none, are
never sent. A durable write waits for every stream keeping up
(`Feed::wait_sent`, `SENT_WAIT` at most, a lagging one not waited for); a
promotion halts the follower before it forks, and a following database
refuses writes (`Error::ReadOnly`). The follower's session looks at a halt
before each message it reads, as an archiver's does, never at the
socket's cut alone: on Windows a cut ends only a read already waiting. A
panic in a session is its failure (`Follower::session_caught`), one
applying the primary's records caught with the lock held, one past them
failing the copy (`Changing`); the thread says its end however it comes
(`Ends`), which a halt waits on. A message is held to its kind's bound
before a byte of it is read, and grown as it comes (`read_kind`). The
session looks at a halt as an image has arrived and once it is loaded,
before `Changing` (`Follower::halted`); a message's growth is asked with
`try_reserve_exact`, refused in words (`read_kind`); a peer's words reach
a log line or the status cut and escaped (`peer_words`). A stream says
where its disk
stands every `ALIVE`, behind as caught up (`stream`'s `told`), which a
copy's `behind` counts from. A
restart reads a copy's role from its file: one made to follow says so on
disk before the follow is answered (`Tenants::open_as` syncs it), and an
image is taken with the record saying it inside its rename. [An image goes
out as a pin takes it](../../docs/design/replication.md#an-image-sent-as-it-is-read)
(`Database::pin_image`: a follow's, a backup's, an archive's, a move's),
written as it is read, no lock held (`image_message`), its bytes
`snapshot()`'s at its change (fennec-core's `tests/pinned.rs`), ended
below 64 KiB/s past `SILENCE` (`Pace`), [and is taken as it
arrives](../../docs/design/replication.md#an-image-taken-as-it-arrives),
written to disk and checked as it streams (`take_image`) -- a copy's
beside its file, renamed in by its sink (`Database::adopt_side`), one torn
or refused leaving the file as it was (`tests/images_taken.rs`): never held
whole, each side's heap a constant beside its indexes
(`tests/message_peak.rs`, fennec-shard's `move_peak.rs`).

**[A copy keeps the time its primary appended each write at, and an
archive's times run in order.](../../docs/design/replication.md#a-writes-time)**
A follower hands the times a `W` message carries to its feed for the
records it landed (`Feed::sent_times`), under the write lock and before
its flush, so nothing is sent with the copy's own clock -- not to a copy of
it, its `/_changes` nor an archive cut from it -- but the landed prefix of
an apply refused part way under `--replication-buffer 0` or `1`, until the
next image; a promoted copy times its own writes. Never in `Feed::push`: a
primary's write path stays the code it was, and a change near it owes a
look that the release `fennec-server` still inlines `writes_in` there
(`objdump` of `Feed::push`, built `-C strip=none`), which a third caller
stopped. `Archive::take` archives no write before the latest it holds
(`Writer::latest`), nor `hello` an image before it: `prune` reads image
times as in order.

**[A primary opened again sends the records its file holds, each timed.](../../docs/design/replication.md#a-reopened-primarys-records)**
A place before the feed's last start (`Notes::started`) is read from the
file after its image (`Feed::file_tail`, from the nearest place a reader
reached, `Notes::places`), on disk only, each record sent with the time
`<file>.times` keeps for it and none past the first it keeps none for: a
gap, its reader sent an image or a 410 as before, a stream with nothing
timed to send never begun. Times are noted at a flush, sync or write
behind, bound to where the appends end (`Feed::note`, `Tee::mark`), never
in `Feed::push`; a place the ring let go of takes an image. They sit behind
one pointer beside the ring (`Feed::file`), never in the `Ring` nor inline
in the feed. A change to what the feed holds owes
`push_stays_within_128_bytes_of_the_ring_lock`,
`the_times_stay_out_of_the_feed` and a run paired with main's under
`--sync 250`.

**[A node's tenants are archived over one stream](../../docs/design/replication.md#a-nodes-archive)**
(`fennec_http::node_stream`), a sender on each open tenant's feed:
`Tenants::close` refuses while it has a write left (`Feed::unsent`), and
whatever the stream does that can block sets `Sender::held` first, which
no durable write waits for; a sync waits for no stream
(`replication::unwaited`). Whatever makes, installs, deletes, promotes or
makes a tenant follow touches the stream, and an image on a history not
leading from an archive's end never lands among its changes
(`archive::Took::Diverged`).

**[`/_changes` reads the writes on disk, documents and all](../../docs/design/replication.md#change-data-capture)**
(`Database::changes_in`): only what an fsync covered, never with writes
missing (410); a scoped token is refused. A consumer is made by a `POST`,
which never moves one that is there (200 at its place, 409 for a `since`
ahead of it), and moved by a `PATCH` alone, which makes none
(`cdc::make`, `cdc::commit`); on a tenant each is a write held against a
move and the lease (`consumer_write`).

**[A read can wait for a write on a replica](../../docs/design/replication.md#fennec-after)**
(`Hub::reached`): served once the database holds that change or 504
after `Fennec-Wait` (30 s at most), never before. Every wait comes after
its token (`admitted`), a stream's before its head.

**[An archive and a backup can be sealed](../../docs/design/replication.md#sealed-archives)**
(`seal.rs`, `--key-file`), never the live file. A frame's nonce, as every
key and nonce, is the system's randomness (`crypto::system_random`, read
with no descriptor), the seal refused without it: never the clock, which
only an id may fall back to (`crypto::id_u64`). A file (`FENECSL\x03`) is
sealed under HChaCha20 of its random id under HKDF-Expand of the key
(`seal::FILE_KEYS`), never under the key, whose ChaCha20 keystream in
versions 1 and 2 gives HChaCha20 of it away; each frame's tag over
the tag before it (the first's, the head) and its place; its head names
what it is (`seal::Binding`: role, archive, tenant, its name's numbers),
which every read holds it to (`Archive::held`), one read unopened
vouched for by its first frame (`seal::vouched_in`), `began` held and
`presence` sealed. A frame holds a mebibyte at most (`seal::FRAME`), its
length checked, never cast, a longer batch going out in frames of whole
records; a key file others can read is warned of (`seal::open_key`), never
refused. Versions 1 (0.1.7 to 0.2.0) and 2 still open, an
older segment gone on in by none, an older image or segment read only
before a line's first of version 3, an image of its end an upgraded
archiver seals before writing on -- a node's, each tenant's as it starts,
beside the stream -- where it stands noted once the file is in place
(`Archive::older`, `seal_before_version`, `landed`); only a key that
sealed none is free of their splices: the docs say to change keys. A
later version is refused by its number, and what a tag covers changes
only with the magic's version byte.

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
(`rate::admitted`), never a held write's run again (`rate::again`).

**[Every 503 says when to come back, in its body
too.](../../docs/design/quotas.md#retry-after-in-bodies)** Write one with
`Response::retry_after`. Nothing that landed is told to come back: a
`/batch` stopped after a statement was applied is never a 503 nor a 429
naming its wait (`answered_under_lease`'s `wrote`, `batch_stop`'s 409),
which a client sends again whole.

### The HTTP server

**[An `Idempotency-Key` makes a write
once.](../../docs/design/http.md#idempotency-keys)** The write and its key's
`_idempotency` row are one block, the key its caller's for a scoped
token (`Scope::authority`) and the key with another request 422; a failed
write or a `compact` keeps none. Every path asks `idempotent::replay` under
the write lock it then keeps the key in: `keep` deletes no row where that
look found none (`Key::absent`) under the expiry it keeps (`ensure` moving
none). A replay answers only once the first try's record is as durable and
sent as its answer was to be: under `--sync always` every path that finds
a key runs `Database::durability` after its lock (`idempotent::replay`),
and a failed fsync is its answer, never the kept success; after a storage
error a replay is the refusal under either `--sync`, its outcome unknown.
A replay is a write's answer on every path, a call made to read's too
(`metrics::wrote`), asked of a tenant's lease (`answered_under_lease`).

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
count at once.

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
(`hooks::SERVING`).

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
always` does), and a standby holds it (`Feed::standby_sent`, an archiver's
or a read replica's stream none, each saying so on its request; else 503),
or where resending changes nothing, a replay no sooner than its first try,
a standby holding its key's block (`HeldKey::seq`); a tenant's asked of its
lease after (`answered_under_lease`, 500 `outcome: unknown`). Any other
answer is the refusal's status, told as a scoped caller is
(`hooks::told`), never a 410 or a 3xx.

**[A statement is parsed once, and an answer goes out in one
write.](../../docs/design/http.md#parse-cache)** A JWT's scope is ANDed into a
copy, never the cached parse; an answer is one `writev`
(`http::write_parts`), over TLS one plaintext whose records go in one.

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
`seq` (`part` past the first, `more` before the last), each page read on
a pin with no lock held (`sse::send_seed`) -- the shape's own, or the rows
the lock's answer names (`Database::pin_rows`) -- so no stream holds a
seed whole; one read again after parts of it went out is sent from its
start, its first part without `part`, which a client takes as the seed
begun anew.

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
others' writes does. Elsewhere they are refused (400), never passed over:
on a write by a filter, `/all`, `POST /<name>` or `/_schema`; at `/query`,
`/batch` and `/_call`, `If-Match` whatever they run, `If-None-Match` where
they write (a read's is its poll). A scoped token's conditional write is a
`PATCH` or `DELETE`: its `PUT` names the id, 403 whatever it asks
(`put_row_refused`), the server token's alone. A conditional write's
`ETag` is worked out under the lock (`tag_after`); an answer carrying a
row's tag says `Cache-Control: no-transform` (`Response::no_transform`),
or a proxy compressing it weakens the tag `If-Match` compares strongly.

**[An answer past `--http-gzip` goes as gzip where its client takes it,
never one carrying a tag.](../../docs/design/http.md#compressed-answers)**
JSON, NDJSON or text that long says `Vary: Accept-Encoding`, gzipped where
`gzip::wanted` (taken, the named client not local) and it shrinks, still one
`writev`; never with an `ETag` or `no-transform`, nor a `HEAD`. A stream is
one member, each event deflated alone and sync-flushed (`gzip::Stream`):
nothing kept between events. The deflate is ours, no crate.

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
and names no build (`DOCUMENT_VERSION`). A route gets its row in the same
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
the baseline alone. A body is described from its handler's parse, one
taking any field open on purpose and saying so; the documents state no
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
refused (`holdable`). A call is held by its body, an `insert` refused, and
whether it wrote is asked of the database (`waits::Mark`), never its last
statement's answer; a binding's unmet `require` (`Database::woken`) is
answered at once, never held. Its answer at its wait's end, or a
shutdown's, waits for the disk as a refusal does (`held_answered`), its
runs for none (`waits::plan`). The builders refuse `wait` on a database in
the page (`LOCAL_WAIT`).

**[A write wakes the held writes reading what it wrote, a row going to the
group ranking it first](../../docs/design/waits.md#waking-held-writes)**
(`Waits::wrote`, `waits::settle`). A landing that cannot name its
collections wakes every group (`None`).

**[One held request looks for every group, and a group finding nothing
looks among the rows written since](../../docs/design/waits.md#the-leaders-looks)**
(`waits::look_all`): a look among the rows written must pick as the whole
pick does, which runs wherever that is not shown -- a load, a compact, a
maintenance or a schema mark moves `epoch` (`wrote(None)`).
