# The JS client and Cloudflare

The long form of the invariants [web/CLAUDE.md](../../web/CLAUDE.md) lists under *The JS client and Cloudflare*: the module and the client entry, live queries, Durable Objects, the module of their own and their alarms, and what the HTTP clients send again. Each section below is a paragraph moved word for word from CLAUDE.md, which keeps its rule in a few sentences and links here; "above" and "below" in them refer to the order the invariants had there, which [README.md](README.md#the-original-order) lists.

## The module and the client

**One module and a client entry, by where the queries run, and a test
build.** `@fennecdb/web` ships `fennec.wasm` (every index and the schema
check, 330.8 KB brotli) and `@fennecdb/web/client`, so a user has two
clear choices: queries on a server through the client entry and no
module, or a database in the page or a synced replica through the full
module. `fennec-lite.wasm` (no index, no schema check, 173 KB brotli; `make
wasm-lite`, as `make wasm FEATURES=language SCHEMA=0` now) was shipped
beside it and is a test build now -- built in CI, packed and released by
nothing -- because it holds the invariant above: a build without an index
opens a file that declares one, and `web/fennec.test.js` hands files
between it and the full module both ways. `fennec-min.wasm` (`make
wasm-min`, no feature at all) is the same kind of test build. The client entry is `web/client.js`: the builder (`builder.js`) and the HTTP client
(`http.js`) re-exported, the two modules `fennec.js` imports beside its
glue, persistence and sync. The entry's worth is that it cannot pull in
the engine, sync or storage, not the bytes: a `connect`-only app never
fetched the `.wasm` through `fennec.js` either (only `Fennec.open` does),
and bundling `connect` and a builder query's rows is 8.8 KB brotli
through the entry against 11.7 through `fennec.js` (5.7 against 8.2 when
the entry was made, 7.5 through `fennec.js` before `FennecHttp.live`), whose `Fennec` class a bundler cannot drop -- its static
block is a side effect. `FennecFile`'s look at a name its worker keeps is
a static method for that reason (`FennecFile.here`, which `openFile`
calls): as a static block it kept the class, and all it reaches, in that
bundle -- 50 972 bytes against 48 964, 16 385 brotli against 15 734
(esbuild 0.28, minified, 2026-11-21). `web/fennec.client.test.js` walks the client's imports and fails
if they reach anything but those three files or hold the module's glue,
`FennecSync`, IndexedDB or files. `FennecHttp.live` is `Fennec.live`'s
contract over a server: a subscription to each collection the query reads
of a shape that holds nothing (`select=id&where=false`), every change a
write to it, the query run again on the server; the first rows wait for
every seed, a stream that ends is opened again and its seed runs the
query, and a text names what it reads or is refused -- so `useLiveQuery`
takes `connect()` as it takes `sync()`. A stream is a server thread
(45 to 57 KB resident) and a wake-up at every write -- a write's p50 went
0.26 -> 0.94 ms beside 60 streams and 3.1 beside 500 -- so `{ poll: ms }`
holds none: the query is sent with `If-None-Match` and the server answers
304 without running it while no collection it reads was written (`etag`,
`unchanged` in `fennec-http`, the change ring's
`changed_collections_since`, an inner `get`'s collections among those it
reads; a read of rows that expire or calling `now()` is never tagged), 54 us against 95 for a page
of 24 run. On a client reading near (`reads: 'nearest'`) the streams stay
home, unmarked, and every run -- the first rows too -- is a read near, sent
after the furthest of the client's position and the live query's own
(`AFTER`, kept apart: another client's change is no write of this one's,
which its other reads near would wait for): the furthest its streams named,
each event's `seq` of the history the head names (`Fennec-History`; the
seed's `seq` is at or past the head's `Fennec-Seq`), ordered as the client's
(`later`), so a stream opened again after a failover names the later term
and the old primary's moves nothing -- and the furthest its runs' answers
named, since a marked `/query` read's answer carries where the copy that
answered stood (`cfg.marked`, `At::of` under the read lock it reads under,
at the pin for a pinned read; every SDK takes a marked answer's position
for nothing of the client's): a run the router answered from home, past a
change whose event was still on its way, showed rows the next run sent
after the last event alone could have a replica behind answer without --
`[a,b,b2,c]` -> `[a,b,b2]` -> `[a,b,b2,c]` in review. A run waits a second
on the replica (`Fennec-Wait: 1000`), not the node's five: a replica has a
write once home's fsync covers it, 283 ms behind at most under `--sync 250`,
and a link later, and home answers in a region's round trip; a replica's 504
rests the copy at the router (above), so a replica cut off costs a live
query one second each `RESTING`, not five each change. The second assumes
a primary syncing at `--sync 250` or faster and links under about half a
second: at `--sync 1000` and up every near run misses it and is answered
home (`fallback` rising, the rows a round trip late), right but slower than
reading home, which `sharding-read-replicas.html` says; not an option of `live`, since a
deployment that slow reads home. Home's 504 -- the change lost in a
failover -- sets back whichever position the run was sent after and asks
near again after home's, home unmarked only where that fails too, since an
unmarked answer names nothing -- and so a run after that one may show rows
from before it, left so: it takes a failover that lost writes, whose lost
write the rows lose anyway. A head naming no history -- a server from
before heads named one, or a database never replicated -- sends the runs
home until every stream's head names one again (`bare`, by collection: set
for good, a stream reopened after an upgrade left the live query home):
term-0 positions never pass the client's. The rows are
never older than a change a stream told of or a run showed, and a stream
tells of every change home takes. The polls stay home: a tag is a change of
the copy that answered, and a replica holding that change of its history
(`Fennec-After`) judges it as home does up to where it stands -- behind,
`unchanged` reads a tag past its change as changed and runs the query, rows
older than those shown -- but nothing in a poll names a change home took
since, as a stream's events do, so a replica behind or cut off from home
would answer 304 to a write home holds. `web/fennec.replicas.test.js` holds
it to two routers, two nodes and a read replica that follows its primary
through a proxy parking what the primary sends (`parking`, which counts
what the routers ask the replica's node too), the tenant's `streams` quota
set so the replica's node counts a run held there (`usage.streams`): the
first rows and a change's run held on the replica, answered by it once
released (`fennec_router_replica_reads_total`'s `replica`), one never
released sent home after its second, and the changes after it home at once,
the replica asked once for three (`fallback`), the stream unmarked --
failing at once with the streams' position, its history or the mark taken
out, a stream marked, or the router's rest; runs through the home region's
router at a tenant whose one stream its live query holds answered, failing
with the slot taken first; and scripted tests: two streams' seeds and
changes, one behind another's, the client's own write further, a stream
reopened on the next term, the old primary's change ignored, home's 504
asked near again after home's position and home unmarked after a second, a
marked answer moving the live query's position and not the client's; a
replica behind home answering the run after a home answer -- failing with
answers' positions left out as the review's rows did; a head with no
history and a poll going home, unmarked. `useLiveQuery` passes the client
through and needs nothing. An app's bundle of `connect`, rows and `live`
went 29 684 -> 30 124 bytes, 9 728 -> 9 891 brotli; `http.js` 26 412 ->
29 298, 7 787 -> 8 586 brotli, which took the client the docs quote to 194
KB, 51 brotli, and the studio's first load to 66 KB gzipped.
`db.subscribe(collection, shape, onEvent, { onError, onState })`
keeps a shape over a server -- a seed, then each change -- opened again with
backoff and seeding again, stopped by a refusal that is the same however
often it is asked, as `live` and its poll are (`stands`): a 401, and a 501,
which a database in a Durable Object answers a stream with, asked again every
15 s for good and told each time before. A loop stopped between two tries
ends its wait (`idle`): left to run, it kept a Node program that was done with
its live query alive for the rest of it, up to 15 s or as long as a `poll` or
the server's `Retry-After` said. `sseEvents` is exported with
it, the types beside (`ShapeFilter`, `ShapeEvent`, `SubscribeOptions`; a
sync shape was `Shape` already), and an app bundling `connect`, rows and
`live` went 7 905 -> 8 277 bytes brotli, `FennecHttp` one class a bundler
keeps whole. `db.batch([...], { idempotencyKey })` posts `/batch` -- a
builder query, a text or `[text, params]` a statement -- and a stopped one
throws `FennecError` with `at`, `status` and `completed`; `run` takes a key,
`withIdempotencyKey` makes a copy sharing `seq`, and every SDK has the same
(Go's `Error.At`, .NET's `FennecException.At`, Python's `idempotency_key=`,
the Swift, Kotlin and Dart remotes' `batch`). A replayed answer carries the
database's change as its `Fennec-Seq`, which holds the write. One whose
first was past the 64 KB a server keeps is a note in its place
(`{"idempotent": "the first answer was N bytes, more than is kept"}`,
fennec-http's `idempotent.rs`), and each SDK told it as an answer:
JavaScript's and Go's `batch` as no results, .NET's as a
`KeyNotFoundException` for the `ok` it lacks, a `returning` as one row
holding the note (Python, Go, .NET) or as no rows. So a caller reading
`results[1].rows` broke on the retry alone, the one time nobody tests.
Every SDK's batch hands the note over now, `note` beside its empty results,
since a bulk load reads no answer and one that landed must not fail for one.
A statement's is an error of status 200 whose words say that the write
landed, as the rows it was sent for are not there. Read where the answer
says it is a replay (`Idempotent-Replayed`), so no other answer is looked
at. `Rows<P, {}>`
carries `facets?: Facets`: a `let` keeps its declared type, so a facet
asked after it was lost to the type. The client grew 6 -> 7.4 KB brotli in
an app's bundle. `FennecHttp` calls `fetch` on its
own (`#request`): as its method, a browser's `fetch` throws "Illegal
invocation", which Node's does not. `sync()` opens
the full `./fennec.wasm` unless given `wasm` or `local`. A replica's module
was shipped beside them for a while (text, sparse and sorted, no graph and
no schema check, 154.0 KB) and taken out: it left out too much for 27 KB
brotli -- no graph, so a `near` 2 to 40 times slower (0.27 -> 0.54 ms at
1 000 x 128, 0.68 -> 8.5 at 10 000 x 384, 0.98 -> 40 at 50 000 x 384), no
schema check, `create index @hnsw` refused. Without `vector`,
`near` over a field declaring `@hnsw` is `Database::near_stored`: every
vector read out of the store and measured as the full build's exact
search measures its arena (`vector::search_stored`: made a unit one as
`Arena::push` makes it, halved for f16, the same kernel, the page kept
through `best_first`, ties in id order -- the arena's when its nodes are
in id order), or over codes by `order_exactly` as the full build's exact
search over codes is, a bit index taken to hold its vectors whole while
fewer than `BIT_TRAIN` distinct ones are stored (`stored_hash`); its
tombstones, which count there, are not known here. Without `sparse`, a
sparse `near` takes the `exact` scan. `match` without `text` is refused:
BM25 needs the index's statistics. `web/fennec.test.js` holds the test
build's `near` to the full one's `near ... exact` over 9
declarations, filters and pages, row for row and score for score. The scan
costs the modules without the graph 2.2 KB brotli; in the test build at
10 000 x 128 it takes 2.4 ms against 0.22 through a graph and 0.49 for the
full module's exact scan, at 50 000 x 384 29, 0.75 and 3.9 (`make
wasm-exact-speed`): each
vector is read out of its document and made a unit one per query, four
lengths summed side by side (`flat_sqs4`; 4.3 -> 3.3 ms), where the arena
holds them made. An f16 field's vector goes into the arena as its record
holds it (`VectorIndex::as_held` in `place`): placed as written, cosine
made other unit vectors than an open did, and `near ... exact` scored
differently after a reopen.

## Options

**A call reads each option it is given, or refuses it before anything is
read or written.** JavaScript passes over a name nobody reads, and
TypeScript refuses one in a literal alone, never in an object held in a
variable. So, up to 1.0.0-rc.1, `insert(doc, { ifabsent: true })` wrote over
the row it was to keep, `delete({ where, all: true })` took every row,
`near(field, v, { filter })` showed every owner's, a sync shape's `were` put
the whole collection on the device, and `persist(db, key, { cryptokey })`
stored the image in the clear, which `restore` given the same read back
without a word. One helper holds them (`only`, `web/builder.js`): a call
hands it the names it takes, and the refusal lists them, with the one that
looks meant -- the same letters but for one or two, whatever their case
(`alike`) -- or else where the thing is written instead. A name whose value
is `undefined` is not given. What stands where the options go and holds none
-- a text, a number, a list, a `CryptoKey`, an `AbortSignal` -- is refused by
its kind (`kindOf`), never by its value, which may be the key. An option a
call gains goes in its list, in `fennec.d.ts` and on its page.

Held so: the five writes, `lookup`, `near` and `match`; `run`, `batch` and
`call`, over HTTP and in the page (`here`), where a server's `read` and
`after` are taken and mean nothing; a replica's `batch`, which takes none;
`persist`, `restore`, `openFile` and `putState`; a sync shape; a relation and
a vector's column of a schema in code; and by checks of their own, since they
import nothing of the client, the LangChain store's constructor, `search` and
`delete`, every call of `@fennecdb/cloudflare` and the three functions of the
AI SDK's file to copy (`rag.js`), whose `sources: 'blog'` answered every
source. A refusal's hint goes by
the name it answers (`hints`), never one for all a call does not take:
`near(.., { limit: 5 })` was told that a filter is `where(...)`.
Passed over still, which is the language's custom, where speed, order or a
word is lost and never which rows are written, shown or sealed: `facet`,
`order`, `fuse`, `rerank`, `highlight`, `snippet`, a read's `require`,
`live`; and `connect` and `sync`, to which an app hands its whole
configuration, but for three. `migrate` is `true` or `false` -- the text
`'false'`, as an environment gives it, applied the code's schema to the
server -- `migrate` and `migrations` go with a `schema`, and `sync` refuses a
name near `cryptoKey` where no `cryptoKey` is given.

**A key and a wait are a server's.** A database in the page and a replica
refuse an `idempotencyKey` and a `wait` on every call (`servers`): one
component runs over a server and over them, and dropped there, the second
write under a key was made and a claim held nothing. Over HTTP a builder's
write hands both on beside its `signal` (`heldOf`), where the types gave it
a key no request carried. That type came of two interfaces named
`WriteOptions`, which TypeScript makes one: `run` and `batch` took a
builder's `{ require: 1 }` beside a text and passed it over, the write made
whatever it reached. How a statement is sent is `SendOptions` now, to which
`run`'s and `batch`'s `RunOptions` add `read` and `after`, and
`WriteOptions` the builder's own. A key is a text that is not empty or a
number, `0` among them; `undefined` and `null` are no key; and an empty one,
the `false` of `ready && key`, a NaN and an object are refused rather than
sent bare or as their text (`keyed`). A `cryptoKey` is held the same way
(`sealed`): `''` or `false` stored the image in the clear. And a call of the
page's or a replica's whose `signal` is aborted throws before anything is
run, where a request would not have been sent.

**A filter is an object of fields** (`fieldsOf`) -- a condition, a lookup's
`where`, a shape's, a subscription's -- and so are a replica's document and a
call's arguments and claims. A promise not awaited, a `Map` and a
`URLSearchParams` show no field to one who asks an object for its keys, and
read as `{}` each was no filter, which is every row; on a replica a promise
given `insert` was a row holding nothing but the key made for it. They are
refused; an instance with fields of its own is read as them; and a plain `{}`
(`plain`, of any realm) stays no condition, with `and()` and `or({})`, as a
search form builds them. A field named by a symbol, `{ [Op.or]: [..] }` as
Sequelize writes one, is met by no walk of an object's keys either, and
beside other fields nothing told it from a filter without it: refused in a
condition, a field's operators, a shape, a subscription and a call's
arguments (`namedIn`), an enumerable one alone, since MobX marks its objects
by a hidden one; never in a document or among options, which Immer marks by
one that shows, and where JSON's rule, to leave it out, writes no other row.
`or()` of nothing is refused, since of no conditions none holds: left out as
`and()` is, `or(...teams.map(..))` of a user in no team was every row. `not`
takes one condition, a second refused but for a number, `map`'s place, so
that `conds.map(not)` reads as it did; and `select` refuses an empty list,
which was every field, where a `select()` of nothing asks for them.

**What JSON has no text for is refused wherever a value goes** (`sent`).
`JSON.stringify` writes `null` for a NaN, an infinity, a function and a
symbol, or leaves the member out: an update put a null over the value it
changed, and `del docs where owner != $1` given a function took every row.
The builder meets it in `normalize`, a request's own parameters in
`counted`, a shape in `restValue`, and the page's `run` in `written`, which
refuses an invalid date, an object that shows no fields and a typed array
inside a value too -- the module stored one as an object of its indices,
where a server is sent its numbers. A hole in a list is refused with them,
which `map` skipped and JSON wrote `null`, and a list's element is named by
its place, `e[1]`, with no `null` proposed: a vector holds none. An object
that says how it is written, by a `toJSON` of its own, goes as that answers
(`itself`), asked once as `JSON.stringify` asks: dinero.js's money is a
literal of functions, refused for one of them over HTTP and stored by the
page. What answers `null` there, as a library's invalid day does, is
refused. A stream's rows go to the module as their JSON, which holds nothing
`written` looks for (`PARSED`). A BigInt, which `JSON.stringify` throws at,
is a number where one holds it and its digits past 2^53, or what a `toJSON`
the app gave the type answers (`unsent`, [indexes.md](indexes.md#sorted)).

**What it costs.** An app that connects and reads a query's rows went 37 578
-> 42 168 bytes minified through the client entry, 12 389 -> 13 827 brotli,
and 16 592 -> 18 355 brotli through `@fennecdb/web`; the three modules a page
loads with no build step 320 408 -> 343 303 bytes, 83 760 -> 89 918 brotli,
the insert `if absent` of a replica
([below](#an-insert-if-absent-on-a-replica)) among them; the studio's first
load 78 913 -> 83 083 gzipped (esbuild 0.28.2, `brotli -q 11`, both sides
measured alike). Of the entry's 1 438 brotli the near name's hint is 95, the
kinds 37, and the rest each call's list, its check and its words.

Every `run` of the page meets `written`, so it copies nothing, holds texts,
numbers and booleans in its own loop and calls `odd` for the rest. Over 100
documents of nine fields it takes 94 000 instructions so, 161 000 with a
call a value, 316 000 by `Object.values` and 815 000 by `Object.entries`,
where writing them as JSON takes 258 000; and that JSON searched for a
`null` says nothing of a member it left out. A `put` of those documents went
6.24 -> 6.34 million instructions (+1.5%), a get by id and a `put` of one row
+0.3 to 0.4% each; a body of the 100 for a server -4% and an insert of a
384-dim vector as a list -29%, their lists copied by an index, where `map`
passed over a hole; a builder's query by an object of fields +5% (1 200
instructions, the look for a symbol in it and in an operator's), its other
steps and its writes -6 to -2%, a request of the HTTP client -1 to +1% and one
under a key +4% (900) (instructions retired under Node 26's `--predictable`,
the difference of 3n runs and n, the median of three; the machine was busy, so
counted and never timed).

## What the types say of an answer

**An answer is typed as it comes, and a word a server says is open.**
`web/fennec.d.ts` is written by hand beside the module, and `make types-check`
held it to the module's names and to what a caller writes, never to an answer.
So five of its types said what no answer holds. `FennecHttp.schemas()` was
`{ collections? }` or a list, where a server answers `{ rows }`: read as typed,
a database of two collections had none. A builder's raw `run()` promised
`columns`, which the page's own database alone names, and `columns.length`
threw over HTTP. A batch's `collections` or `describe` line answers
`{ collections }`, no case of `BatchItem`, and its reader took it for a
`message`. `describe()` of a `@geo` field is `{ kind: 'geo' }`, which
`IndexDescription` left out, and a field with no index is `index: null` from a
server, where the type left the member out. Each is typed as it comes, and
`web/types/usage.ts` reads each; from 1.0 on a declaration is held to its text
([conventions.md](conventions.md#api-baselines)), a false one with it.

*Open where a server says it.* `FennecError.quota` and `outcome`,
`LastRun.outcome`, `SchemaRefusal.kind` and a listed field's `collate` are
the words this release knows `| (string & {})`, as `errorCode` was: an editor
offers them, a comparison compiles, and a word of a later server, which the
client hands on as it came, is within its type. *Closed where this client says
it*: `TokenWait.stage` and a subscription's `onState` ship with these types and
never say another, so opening them would tell a caller nothing; what is new
there comes beside them, an `onEnd` and no third state, which would refuse a
`useState<'open' | 'retry'>` handed over as it is. *What is told apart by a
member or a `type`* -- `BatchItem`, `ShapeEvent`, `IndexDescription` -- cannot be
opened without costing every caller the narrowing, so a 1.x may add a case to
one, and the head of `fennec.d.ts` tells a caller to give a switch a `default`.

## Persistence in the page

Not an invariant: the part of CLAUDE.md's *Architecture* on how the browser client keeps a database, moved here word for word, measurements included; CLAUDE.md keeps the journal's and the two-copy image's rules and says that the image and chunks can be sealed.

`persist`/`restore` keep a database in IndexedDB as a file would hold it: an
image, then the writes since as chunks, from the journal `fennec_journal` starts
and `fennec_drain` empties (off until asked for -- a page that never drains would
hold every write). One row persists in 0.18 ms over 32 MB in Chrome, against 92
ms for the image. `openFile` (a dedicated worker) keeps the same bytes as a file
of the origin private file system -- the file `fennec-server` keeps, so each opens
the other's -- and `run` appends each statement's writes and flushes before it
answers: 0.56 ms a row, statement included, and it opens in 20 ms against
IndexedDB's 47 (`make file-bench`; Safari 0.98 and 0.36 ms). A new image
(`compact`, or appended writes past half the image and 64 KB) goes into
`<name>~` and is flushed before the file is written over, so a crash leaves
one of the two whole; `openFile` takes the copy when its image is whole.
`persist(db, key, { cryptoKey })` seals the image and each chunk with
AES-GCM (WebCrypto), a tag over the key, the image's random generation,
the chunk's number and the tag of the record before it -- the image's, for
the first chunk -- so one moved, dropped from the middle, kept from an
image before or put after another chunk than the one it was sealed after is
refused ([below](#sealed-chunks-in-a-chain)); a row persists in 0.16 ms
either way, the 32 MB image in 129 ms against 76. The OPFS file stays
plain: it is `fennec-server`'s.
IndexedDB's transactions are opened with its default durability
(relaxed): a resolved `persist` or `stored()` survives a reload or a browser
crash, a power cut or an operating-system crash may take the last writes, and
`openFile` flushes each one. Nothing asks for `navigator.storage.persist()`
(Firefox asks the user, and an app that wants it makes the one-line call itself):
the origin's storage can be evicted or cleared, IndexedDB and the file
together, so a copy lives elsewhere, on the sync server or in `file.bytes()`.
A database's `persist`, `restore` and `openFile` calls run one after another
in call order (`inTurn`), each once the one before has settled, refused or
not: a `persist` called while another is out stores what was written by its
turn, and one called with none out runs at once, as it always did. One
not yet run when the database is `close`d is refused, naming the close, as
is a `restore` or `openFile` that was awaiting IndexedDB or the file, or
loading it, when it came; a `persist` already storing what it took
finishes. A `persist` or `openFile` made while a `restore` was out -- till
the promise it returned settles -- is refused, naming it, when that
restore fails -- unless a later restore called before it loaded its
record -- and one called once the failure was answered runs, unless a later
restore called before it is still out: that restore decides it as it would
one made while it was out (one that found no record leaves it refused,
naming the earlier failure). A `persist` after a restore that failed as it
loaded stores the database whole as it left it; after one refused before
the load (a wrong `cryptoKey`, a chunk that does not unseal, an IndexedDB
error) a chunk, the record standing.

A module that traps -- `boxed`'s abort where it has no memory left to
answer in, a bound it checks -- is left where it stopped, so every later
call on any database of its instance throws one `FennecError` saying to
open the database again (`guarded`), and the instance is marked stopped
(`halted`). What the error asks for works with nothing called first:
`openFile` of a name a database of this worker keeps (`holding`, by name,
the `FennecFile` keeping it, asked once the file's handle is refused, as
that database holds it) takes it from a database whose module stopped --
its handles closed, nothing flushed or written, since what the trap kept
from the file never reaches it, and the handle asked for again at once --
and refuses it at once, naming this worker, from one that runs on. Before, the name stayed held until
the file's own `close()`, which nothing said to call, and the open was
refused as "open elsewhere (another worker or tab)"; and `Fennec.close()`
called `fennec_close`, threw "the module stopped" and let go of nothing.
A close is total after a trap: `Fennec.close()` marks the database closed
and lets its file go, both handles, entering the module no more and
throwing nothing, and so does `FennecFile.close()`, which a second call
makes do nothing. Closing a live database lets its file go too, flushed,
as the file's `close()` does. A close met on the way out of a failure --
`loads`' trial of a copy beside the file, `openFile`'s schema check --
never takes the place of the error that brought it there: the copy's
refusal names the room it lacked, and a schema refusal its differences
(`web/fennec.file.test.js`). The Cloudflare example's `#retire` closes
the database it lets go of after `release`: thrown there, the retiring
promise rejected, and every call queued on it with "the module stopped";
it now restores, and they run on the database restored from storage
(`integrations/cloudflare/example.test.js`).

### Sealed chunks in a chain

A sealed record's tag covers the tag of the record before it: version 2 of
the seal, the image's `v` (1.0's review, G14). Version 1 -- 0.2.0's, and
this tree's before it -- covered the key, the generation and the place
alone, and a page goes on from a store cut short: it restores what is left
and seals its next chunks at the places of those cut, under the same
generation, so a chunk it cut opened after one it had kept, or one it
sealed since after one it cut, writes dropped or doubled in the middle of
the store. Chained, a store cut short opens only as it stood or as the page
went on from it, never spliced (`web/fennec.persist.test.js`, `a sealed
store cut short opens as it stood or as the page went on, never spliced`).
What remains is a store cut at a record's edge -- the page's latest writes
lost, as in a store whose latest writes were never persisted -- and an
older store put back whole, which nothing a page keeps can tell from the
one it holds. The tags are read off the records as stored, before any
opens, so a restore still opens them side by side; a chunk's AAD grows by
the 16 bytes of the tag. With the replica's refusals below, the client grew
4.0 KB, half of it comments, 1.3 KB gzipped and 1.1 KB brotli (and the
store's lock below more). A chunk's seal and open
take one GHASH block more and a 16-byte copy. In Node over the tests'
IndexedDB, twelve rounds a side taken in turns at a load of 4.5 (another
agent's build), a sealed row persisted in 0.023 ms p50 against main's
0.022 and an image of 20 000 rows with 300 chunks restored in 3.9 ms
against 4.1; in headless Chrome (`make file-bench`, at 3.7 to 3.9) a row
took 0.14 ms against 0.13 and the 32 MB image 132 ms against 128, its
restore moving between 37 and 74 ms either way over three rounds, two of
them at loads of 6.8 to 7.1. A quiet machine's `make file-bench` in Chrome
and Firefox is owed before this lands. The AAD's prefix (`fennecdb/2\0`) differs from
version 1's (`fennecdb\0`) from its ninth byte, so neither reads as the
other whatever the key's name holds, and the image's `v` is in its own AAD:
changed, the image does not open, and a version past 2 is refused by its
number, never read as this one.

The page's stored data is a frozen surface
([compatibility.md](compatibility.md#the-frozen-surfaces)): a store sealed
as version 1 restores, read as it was sealed -- 0.2.0's own store in
`web/fennec.compat.test.js`, one sealed here as 0.2.0 sealed it in `a
store sealed as version 1 restores, and its next persist stores an image
of version 2` -- and the next `persist` stores an image sealed as version 2
over it, its chunks with it: one image more, once, since a chunk sealed
after a version 1 record would cover a tag that record was not sealed to
be followed by. Nothing is sealed as version 1 any more. A client before
this one refuses a store sealed as version 2, its image's tag not opening
under version 1's AAD; what is frozen is a later client reading an earlier
one's store, not the layout.

A replica (`sync({ persist })`) seeds only a key that holds nothing. A
store that is there and does not restore -- sealed with another `cryptoKey`
or none, in the clear where one is given, its bytes changed, a later
client's, an image the module or the code's schema refuses, a read
IndexedDB failed -- refuses the sync, kept as it stands with the writes it
holds unsent (`#loadPersist`). It once took such a store for a cache and
seeded, and its first `persist` stored the seed's image over the store and
the writes in it, which the right key would have sent (1.0's review). No
refusal marks a store replaceable: what cannot be read here cannot be told
to hold nothing -- an image the module refuses under the key that opened
it is a later client's, or a module's bug, never an attacker's, and
collation data a page offline could not fetch is there the next time. A
tab that takes the lead restores the store again for the queue the tab
before it kept; refused, it tells `onError`, leads, and stores nothing
there (`#unkept`). Where the store it restores is another than the one it
read at its start (`sameStore`: the generation, the sizes, the count of
chunks and the last one's tag), its first `persist` stores an image:
before, its chunk took the place of the leader's next, the leader's after
it stayed, and read after it a row the leader had written came back over
this tab's write of it -- chained, that store no longer restored at all. A
tab that reads the store as it stands goes on in chunks, as before
(`web/fennec.sync.test.js`: `a store that does not open under the key
given is kept with its writes, and the right key sends them`, `a tab
taking the lead stores over a store the tab before it wrote since it read
it`, `a tab taking the lead from a store it cannot restore stores nothing
there`).

A leader closed while its own persist was out let go of the lead at once
(the review of this change): the next tab read the store and went on in
chunks from it, then the closed tab's chunk landed in the place of the
next tab's first, and every chunk after it, sealed after a record gone,
refused the store for good -- both tabs' unsent writes lost with it, and
nothing told. `close` now lets go of the store only once what was written
before it is stored (`#letGo`): the persist out, then one for the writes
made while it was out. The second review found those never stored -- the
persist went on again only while the replica was open, and the close ended
its sends, so the next tab took over a store with the first write and not
the second, which no tab sent. A hung IndexedDB call cannot hold the store
for good: past `LET_GO_MS`, 5 s -- a 32 MB image is sealed and stored in
129 ms in Chrome, 418 ms in Safari unsealed -- it is let go of all the
same, no persist is started after the one out, and `onError` is told what
is not stored (`a leader closed while it stores lets go of the store once
its write landed, and the next sends it`, `a leader closed while it stores
stores the writes made meanwhile before it lets go, and the next sends
them`, `a leader whose persist outlasts its close stores nothing once it
let go of the store`). The tests hold the close's timer (`closeHeld`) and
say when the bound passes: the first assumed the persist was let through
within 5 s of real time, and the last waited them out. The third review
found a write lost between the loop's last look for a write waiting and
its end: `#persisting` was cleared in a `finally` a few microtasks after
that look, so a write landing between found a persist out, left itself to
it, and none came -- closed then, the replica let go of the store without
it, nothing told (at two microtasks in a row after the transaction
completed; on main such a write waited for the next). The loop now ends in
the step it last looks, `#persisting` set before it runs and cleared with
that look (`a write made as the persist before it ends is stored before
the close lets go of the store`, at each of 41 microtasks).

What keeps a write from landing after the next replica read the store is a
claim, not the lock. A replica claims the store before it reads it
(`claim`): a random token under `['fennecdb/owner', key]`, an array key, so
no `persist` or `putState` key is it and no key's range of strings reaches
it. Every write a replica makes reads the token in its own read/write
transaction and writes its record only where the token is its own
(`persistNow`'s `owner`); one finding another's, or none, stores nothing,
and the replica stores nothing there from then on, `unkept` and `onError`
saying why (`taken`). IndexedDB runs the read/write transactions over one
store one at a time, each seeing those before it (IndexedDB 3.0, *transaction
scheduling*), so a write runs before a claim -- and the claimer's read,
after its claim, sees it -- or after, and finds the claim: nothing depends
on when a lock manager grants a lock. The fence this replaces asked a flag
where the write made its transaction, after its last await, and held
because every engine registers a transaction as it is made, before a lock
granted later in another tab -- which no specification says (the second
review). The claim costs one small transaction as a replica takes a store
over, and each of its writes one read before its record in the same
transaction, made in the background of the write that made it: in headless
Chrome 158 a chunk's transaction took 0.11 ms p50 alone and 0.14 ms with the
read before it (1 200 of each, in turns, at a load of 4 another agent
made). A plain `persist` reads nothing more.

The election's lock was named by the url and the collections -- by the
url, the shapes' fingerprints and the account now ([One
account](#one-account)) -- so two replicas under one `persist` key -- other
shapes, another url or account, or two tabs with `leader: false` -- each
led and stored there, each chunk after its
own: the store spliced, then never restored. A replica stores its key only
holding the key's own lock (`storeLock`, `fennecdb/persist:<key>`, a name
no election's can be). A tab with no election asks for it as it stands
(`ifAvailable`) before it reads the store at its start, and takes nothing
over: no restore more than before. One an election makes leader asks for
it before it leads and takes the store over first (`#takeStore`, the
restore its lead made before), so the queue the tab before kept is sent
before its own writes. One that finds the lock held stores nothing there,
`status()`'s `unkept` saying so -- a tab with no election leading all the
same, an elected one waiting to lead -- and takes the store over once it
is let go of. The tabs an elected one leads, or will, said nothing while
it waited, their writes reaching no server (the second review): it tells
them why it stores nothing (`#unkeptBy`, an `unkept` message, again to a tab
that says hello or hands it a write), and their `unkept` says it. The
election's lock is always asked for first, so no two tabs wait on each
other. A replica of this page that closed is waited for (`letting`) before
the lock is asked for as it stands: let go of, a lock is free a few
microtasks later, and a sign-out and sign-in under one key found it held.
A lock asked for costs 16 µs in Node, granted and let go of (p50), beside a
restore's milliseconds (`replicas of other shapes under one persist key
store it one at a time`, `with leader: false a second tab stores nothing
under the key till the first lets go`).

Without a lock manager -- outside a secure context, in Safari before 15.4
and Firefox before 96 -- every tab held the key: two tabs on one key each
stored their chunks after their own, a sealed store ended refused for good
and an unsealed one lost writes, while the docs said one at a time stored
it (the second review). The claim holds there too: each tab claims the
store as it starts, so the last one started stores the key and the others
store nothing from then on, their writes still sent (`with no lock manager
two tabs on one key leave a store that restores, the last one started
storing it`). No tab takes the store back once the last one closes: with
nothing to say it closed, one taking a store it found claimed would take
it from a tab still running. A store deleted under a running replica --
`unpersist` with no lock to ask, `indexedDB.deleteDatabase`, the site's
data cleared -- is not stored again by it, its token gone: before, its next
persist stored its image there again. A lock manager given as `locks` must
answer `ifAvailable` with `fn(null)` where the lock is held, as the Web
Locks API does; one that waits instead, written to 0.2.0's contract, holds
a second replica's start until the first lets go
([compatibility.md](compatibility.md#changed-on-purpose-before-10)). A
0.2.0 tab beside this client on one key asks for no lock and reads no
claim, and can still store over this client's chunks.

Without a lock manager a replica closed with its persist out let go of
nothing (`#letGo` had no lock to let go of, and set no `letting`): the
next replica of the page started on the key claimed the store under that
persist, which then stored nothing, and the writes made before the close
-- offline, unsent, the close ending its sends -- were neither stored nor
sent, the closed replica's `onError` alone saying so. The docs said
`close()` stores what was written before it. Found by the collab example's
tests under CI's Node 22, which has no lock manager: a replica closed with
ten writes made offline and one reopened under its key at once held none
of them in 30 of 30 runs, against `fennec-server` and `fake-indexeddb`; 0
of 30 under Node 26's `navigator.locks`; Deno 2.8 and Bun 1.4, neither
with a lock manager, lost them all as Node 22 did, given an IndexedDB
(none has one of its own). With no lock manager a replica now holds the
key by a promise of its own, settled as `#letGo` lets go -- its persist
out stored, or past `LET_GO_MS` -- and one starting on the key waits for
every replica of the page that closed on it (`letting`), as one with a
lock manager waits for the lock. Every one, not the last: with no lock
manager several hold the key at once, and the one storing it, the last
started, may close first -- a sign-out closing two replicas -- so
`letting` is each closer's wait joined to those before it. With a lock
manager a closer took the lock after those before it let go, and the join
waits for nothing more. A close made while the next replica waits is
waited for too. Read once, `letting` was the closes made before the start,
and the review's probe lost a write: X and A open on the key, A started
last and storing it; X closed with its persist out, and C started and
waited for it; A wrote offline and closed with its persist held; X's
persist settled, and C claimed the store under A's, which then stored
nothing (main lost it too). The start and `unpersist` wait again while
`letting` has moved on (`letGone`), so every close made before the claim
is waited for. With a lock manager a closer joins `letting` only holding
the lock, so a start (`#tryStore`) found it held and stored nothing,
losing nothing; it waits there too, and then takes the lock. `unpersist`
waits for `letting` with a lock manager or none: with none it deleted the
store under the persist out, which stored nothing -- the store gone all
the same -- and that replica's `onError` told of writes lost. A close in
another tab is not seen: `letting` is the page's, and one started there
while the closed one's persist is out claims the store first, that persist
storing nothing, `onError` told; only a lock manager waits across tabs.
Nothing is added to a write or a persist: the wait is a start's and the
join a close's, and the client, shipped with its comments, grows by 646
bytes, 226 gzipped and 216 under brotli, `letGone` 197, 85 and 85 of them
(`with no lock manager a replica started on a key a closed one is storing
waits, and sends its writes`, `... a replica whose persist outlasts its
close holds the next one back till the bound`, `... a replica started on a
key waits for every replica of the page that closed on it`, `... a replica
started on a key waits for one of the page closed on it as it waited`,
`with no lock manager unpersist waits for a replica of the page closed
with its persist out`, each with the runtime's `navigator.locks` hidden).
Where it applies: a page outside a secure context, Safari before 15.4,
Firefox before 96, Node 22 (CI's), and Deno and Bun with an IndexedDB
polyfill; a Web Worker has `navigator.locks` where its page would, and a
Cloudflare Worker has no IndexedDB to persist to.

`#unkept` reached `onError` alone: without one, a leader stored nothing
for the rest of its session, after a one-off IndexedDB failure too.
`status()` says it (`unkept`), and a take-over whose read or claim
IndexedDB itself failed -- `unread`, its error marked where `restoreNow`
reads or `claim` writes, never a record that does not open -- reads the
store again at the next persist; one that does not open is kept as it
stands, never read again by that tab (`a tab whose take-over read
IndexedDB failed reads the store again at its next persist`). The start's
refusal said to delete the store, and the only way documented,
`indexedDB.deleteDatabase('fennecdb')`, deleted every account's.
`unpersist(key)` deletes one key's image, chunks and claim under the key's
lock -- asked of the `locks` the replicas were given, or
`navigator.locks` -- refused while a replica keeps it, and lets go of the
shared connection, so every database's next `persist` in this page stores
an image rather than a chunk after one deleted (`unpersist deletes one
key's store, refused while a replica keeps it`). Another page's plain
`persist` of the key is not reached: its connection is its own, and its
next chunk follows an image deleted, which `restore` does not find. A
check that the image is there before each chunk would reach it, at a read
more on every `persist` of every page, for a key one page deletes under
another that writes it; the docs say so instead.

A key's chunks were the records from `key#` to `key#\uffff`: another key
named `key#` and anything -- `notes#archive`, its chunks, a `putState` key
`notes#cursor` -- was among them, so an image stored under `notes` deleted
them, `unpersist('notes')` too, and a restore of `notes` read them as its
chunks (the second review). A chunk's key is `key#` and nine digits
(`chunkKey`); the range is now from `key#000000000` to `key#999999999`, and
what it holds is read as `isChunk` says, since another key's can still be
in it (`notes#1`, `notes#2024`'s chunks). One shape is a chunk's still:
another key whose name is `key#` followed by nine digits is read as this
key's chunk -- restored as one, written over by the chunk of its number,
deleted with the key's -- so the docs say to avoid such names (the third
review). Refused by `persist`, such a key would narrow what it takes, a
surface that only grows
([compatibility.md](compatibility.md#what-grows-what-breaks)). An image
reads the range's keys before it deletes them, one delete where they are
all its own, as they nearly always are, a delete a key otherwise; a
restore reads the keys beside the records (`getAllKeys`). In headless
Chrome 158 (load 2.5 to 4, the two in turns, p50 of eight), a 4 MB
image's transaction took 4.0 ms either way over no chunks, 7.7 ms with one
delete and 9.9 ms with the keys read first over 300, 32.3 and 36.8 ms over
3 000, 73.5 and 77.5 ms over 10 000 -- paid once a fold, a microsecond or
two a chunk before it; a restore's read of 300 chunks took 1.0 ms and 1.4
(forty each).
Deleting at once, the keys read beside to undo the transaction where
another's were among them, took as long: the read is the cost, not the
wait for it. A row's chunk reads nothing more (`a key's image, chunks,
restore and unpersist reach no other key's records`).

The first review's answers grew the client by 7.8 KB, nearly half of it
comments, 2.2 KB gzipped and 1.8 KB brotli, and by 2.2 KB, 0.8 KB gzipped,
minified by esbuild as an app bundles it. The second's grew it by 4.6 KB
more, half of it comments, 1.4 KB gzipped and 1.1 KB brotli (283, 88 and
74 KB where the docs quote it, `site/build.py`), and by 1.3 KB, 0.4 KB
gzipped, minified. The third's grew it by 0.7 KB, nearly all comments,
0.3 KB gzipped and 0.2 KB brotli (284, 88 and 74 KB; 363 KB brotli with
the module), and by 28 bytes minified.

### One account

**A replica is one account's, and tabs share a leader only within one url,
set of shapes and account.** A replica keeps the account of the first
token it holds in `_sync_account`, beside its cursors and its queue, as the
native core does (`fennec_abi::sync::account`, [native-and-sync.md](native-and-sync.md#one-account)):
a JWT's `iss` and `sub`, read without verifying it, as a digest (`jwt:`
and FNV-1a's 64 bits, `accountOf`); any other token is the server's own,
one account whatever its text; no token names none. A start whose token
names another account than the one kept is refused before a write is sent
or a stream opened, and before anything of the replica is written, the
store as it stands with its unsent writes (`start`, before the sync's
collections are made) -- `sync()` asks a `schema`'s plan under the token
first (`checked`), and a tab storing alone claims the store before it reads
it (`claim`), as every replica does; `setToken` with one throws and
takes it no more than one never given, the requests going on under the
token held and the status's error saying why -- or, where a token is
wanted, the ask failed as a provider's that handed over none
(`#foreign`), which `setOnline(true)` asks again; a `tokenProvider`'s
answer of one is that failure, `onError` told. A replica no token was
handed to is bound by the first, written before anything goes under it
(`#bind`). A tab taking the lead from a store another account's tab wrote
stores nothing there and adopts none of its writes (`#takeStore`,
`unkept`).

The election's channel and lock are named by the url, the collections in
order, and a digest of every shape's fingerprint -- the url, the filter
and the projection, as the cursor's guard at `#load` reads them -- and the
account (`#elect`). Named by the url and the collections alone (an outside
review's items 24 and 25), a tab of another filter on one collection
followed the first tab's leader, took its seed as its own shape's -- its
cursor stored under its own fingerprint, so it kept those rows as its own
after it led and across reloads, and never seeded its own -- and a tab of
another account was fed the rows the leader's rules let it read and had its
writes sent under the leader's token, judged by the leader's rules, stamped
with its `sub` and kept in its store; an `Idempotency-Key` is its caller's
(`idempotent.rs`), so a write whose answer was lost, sent again by a next
leader of another account, landed twice. The same origin's scripts can read
either account's IndexedDB and join the channel, so this is no escalation
(SECURITY.md names the origin as the boundary): it is wrong data, silent
and kept, for an honest page with two filters or two accounts open.

A tab started with no token, over a replica none was handed to, elects with
the tabs of no one under its `persist` key (the name's digest takes `\0`
and the key for the account): they share one replica -- one leader sends
their writes with no token and feeds them the rows a server shows anyone,
one store keeps them. The first token handed to any of them binds them all,
as natively a replica started with none is the first token's: the tab binds
(`#bind`), tells the others (`bound`, which binds a tab no token was handed
to) and they move to the account's election (`#move`). Each lets go of the
lock or its ask for it (`#electGen`, counted again by `#elect`: a lock
granted to an election it left asks nothing; taken, the tab led on its
account's channel beside that election's leader, and three tabs never came
to one). Its queue goes with it -- its own writes, those
the store kept and those other tabs handed it -- under the account's token;
a tab that handed one and lives hands it to its new leader again, and the
key, one account's, lands it once. A leader leads on, its streams, sends
and store as they were, till it is elected there (`#elect(true)`, the store
step passed over while it holds the store), or hears of a tab elected
before it (`leader` or `unkept`, which its `hello` asks for, and for no
rows) and steps down
(`#stepDown`): it stores what it holds, ends its streams and lets go of the
store for that tab, which takes its queue over from it. Till then it feeds
no tab (`#relay` is the elected leader's alone). Any other tab follows
(`#follow`): its wait for the store ends (`#storeWait`, an
`AbortController` a wait), a store its old election's step took is let go of
(`#letGoOf`), and it is seeded again by its new leader, which may be further
on than the one it followed; elected before a seed came, it goes on from its
own rows and cursor, which were its old leader's (`moved`).

The first round of this change (a review of it) had a tab elected as no
one's leave that election alone at its first token, dropping the writes
other tabs had handed it on the belief that they held them still: a write
the store kept from a tab that closed, or a tab that closed had handed it,
was lost, which is the usual offline case of a page that starts with no
token and takes its tokens from `tokenProvider`; and every tab of such a
page went on alone with streams of its own -- three tabs, three streams
where one did -- since a follower sends nothing, is refused nothing, and is
asked for no token.

Rejected: a digest of an opaque token as its account, which the plan named
-- `fennec-server` takes one token that is no JWT, its own `--token`, held
to one authority (`Who::Full`) and one caller's keys, so a digest would
refuse a replica its own server's token once rotated, and every scenario
handing `t1` after `t0` (28 of them) would have been another account's; a
caller-named `account` option (that review's item 27), which an app keeping
one `persist` key for every account would leave unset, and which the token
already names; a check of each channel message's fingerprint, which the
name makes needless; tabs with no account running alone from their start,
which would end the shared leader of every page on a server that asks for
no token; no one's election kept by its tabs once bound, its leader the
first account's, which would bind a tab started later with no token, and
two elections of one account where some tabs start with its token; a tab
moving alone, whose writes handed before would go under the first account
by its old leader and under its own by it, twice where they differ; and clearing the queue at another account's token, which loses
the first account's writes its next sign-in would send. The digest costs
14 us for a 352-byte token and 7 us for the election's name of three
shapes in Node 26 (median of seven runs of 20 000, under a load of 4 to 7
other agents made, `accountOf` and `digestOf` copied out of the file), once at a start and at each token
handed over. `fennec.js` grew 183 325 -> 190 419 bytes, 57.3 -> 59.5 KB
gzipped, 49.2 -> 51.0 KB brotli, most of it comments, and 58.1 -> 60.4 KB
minified by esbuild, 21.2 -> 21.9 KB gzipped so: the client a page loads
with it (`tools/size-budgets.json`'s `client`) 299.8 -> 306.9 KB, 93.0 KB
gzipped and 78.3 KB brotli. The browser module did not change by a byte
(885 513 bytes before and after, built at the base and with the change).
The tabs bound together and moving cost `fennec.js` 190 419 -> 193 779
bytes (59 463 -> 60 531 gzipped, 50 990 -> 51 847 brotli), most of it
comments, and 60 797 -> 61 324 bytes minified by esbuild 0.28.2 (22 148 ->
22 323 gzipped so); the client 306 912 -> 310 272 bytes, 95 216 -> 96 249
gzipped and 80 205 -> 81 013 brotli, its budget measured again. Nothing of
it runs on a request or a write: `bound`, a move and a step-down happen
once in a tab's life, at its first token.

### What a reload keeps

A replica's write is applied in the call and queued in its `_sync_queue`,
and the persist that stores the queue runs after it, in the background
(`#persistSoon`). Nothing told the page when that persist ended: the
collab example's browser test reloaded a page right after the tenth drop
of a card, and the server was sent nine (`examples/collab/README.md`, gap
22); the test waited for IndexedDB to go quiet instead.

Two shapes were weighed. (a) A write's promise settling only once its
queue entry is stored as well; (b) `stored()` beside `pushed()`, resolving
once every write made so far is in IndexedDB. (a) cost little where it was
measured: one write at a time, each insert's promise and a `stored()`
asked at once, the time from the write to each, 300 writes after 30 with a
release `fennec-server` on loopback, twice (the pull request names the
scripts): in headless Chrome 159, its timer coarsened to 0.1 ms, the server answered
in 0.7 to 0.9 ms at the median and the store was there 0.7 to 0.9 ms after
the write, 1.7 to 2.3 ms at p99, so (a) would have added a median 0 to 0.2
ms and 1.1 to 1.2 ms at p99; offline the store was there 0.2 ms after the
write (1.5 to 2.0 at p99). Node 26 over `web/idb.fake.js`: 0.37 to 0.46 ms
online and 0.06 to 0.07 offline, (a) adding 0 at the median and 0.16 to
0.29 ms at p99. It was not cost that decided against (a): a write's
promise settles with the server's answer, which never comes offline, so a
page cannot await it -- the example's drop handler does not -- and (a)
says nothing of the store until the network is back, the very case a
reload loses writes in. `stored()` says it at once either way, and asks
nothing of a write: the apply stays synchronous and the write's path is as
it was, the persist's end setting one field more (`#unstored`).

A leader's `stored()` calls `#persistSoon`: with one out that one goes on
once more (`#persistAgain`), so a write made while it was out -- after it
drained the journal -- is stored before `stored()` resolves, and a write
made after the call is stored too, which costs nothing (`persistNow`
returns at once when nothing was written) but the promise's progress where
writes come faster than a persist takes: the review's page writing and
calling `stored()` every `setImmediate` saw the first resolve once its loop
of a second ended, one writing every 1 to 16 ms within 1.2 ms. With none
out it starts one: a
persist that failed is tried again (its drained writes went nowhere, and
the next stores an image), rather than `stored()` being handed a failure
the next write would have mended. Closed, it starts none and answers how
the last persist ended (`#unstored`): resolving there would say a write
was kept that the close's persist failed to store. Where the tab stores
nothing -- the key held by another replica, a store it cannot restore --
it rejects with `unkept`'s reason: the writes are this tab's memory alone.

A follower stores nothing: its writes go to the leader as `op` messages,
which the leader adopts and persists. Its `stored()` posts `stored` with a
fresh id on the same channel after them -- a channel delivers one sender's
messages in order, and the leader handles `op` and `stored` before its
first `await` -- and the leader answers `kept` once its own `stored()`
settled, the failure's message with it. The ask carries the follower's key
(`k`): tabs of one url, shapes and account share a leader whatever they
persist under (the election's name holds no key), and one storing nothing under
that key -- no `persist`, another key, a file -- answers that it stored
nothing there, as it does a failure with an empty message, which `kept`
would read as none. Answered by its own `stored()`, which resolves at once
where it stores nothing, the follower was told stored while IndexedDB held
none of its writes (the review of #915). Every pending call of the follower
resolves on the answer to its last ask, which covers the earlier ones; an
id is needed since every tab hears `kept`, and another follower's answer
may have come before this one's writes reached the leader. A leader that
closed before it answered never answers (its channel is closed), so the
follower asks each new leader again when it announces itself, after
handing it its queue (`leader`), and asks itself when it takes the lead
(`#lead`). Its close rejects what it had out: the leader may store the
writes still, but nothing will tell this replica.

`pagehide` and `visibilitychange` were considered and add nothing: a page
cannot hold its unload for a promise, and the persist already starts in
the write's own call. A page that reloads or navigates itself awaits
`stored()` first; a reload by the user in that millisecond loses the
writes it caught, as before.

`web/fennec.sync.test.js` holds each branch, the store copied at the
moment `stored()` resolved and opened in a fresh IndexedDB as a reload
would (`reloaded`): ten writes offline all come back (`a reload once
stored() resolved keeps every write made before it`; resolving at once,
none did), a follower's write is in the leader's store, the tab that
stores nothing is refused, a failed persist is tried again and a closed
replica answers its failure, and a follower is answered by the next
leader, by itself once it leads, and refused at its close, and refused
where the leader stores nothing under its key or failed with no message --
eleven mutations of the code, each failing a test. The offline-reload test that
waited 50 ms for IndexedDB awaits `stored()` now.

`pushed()` and `ready()` are refused at the close as a follower's
`stored()` is: before, the close let go of their resolvers, so one waiting
at it, `pushed()` asked for after it with writes unanswered and `ready()`
before the seed each waited for good. `pushed()` rejects with
`UNPUSHED`, "closed before its writes were answered", and `ready()` with
"closed before every shape was seeded", its promise handled once where it
is made so a replica closed before its seed, `ready()` never asked for,
raises no unhandled rejection (`a wait at the close or after it is
refused`).

The client grows by 1 840 bytes, 562 gzipped and 452 under brotli -- 75
KB where the docs quote it, 74 before -- of which a third is comments.

### In real browsers

`web/fennec.persist.test.js` and `web/fennec.file.test.js` hold these calls
to in-memory stand-ins, Node having no IndexedDB and no origin private file
system. `web/browser/` (`make browser-test`, the `browsers` jobs in CI) runs
them against each engine's own -- Chrome and Firefox headless through
puppeteer-core, Safari through safaridriver -- in a page that runs its suite
itself (`persist.js`) and loads itself again where a test reloads it, its
state kept between loads by the server that opened it (`run.mjs`). It holds
what it races rather than timing a reload: a persist's transaction is held
open by a read after a read until the page is gone (`holdNextWrite`), and
the worker keeping a file (`file-worker.js`) counts every write, truncate
and flush `openFile` asks of the file system and stops at the one it is
armed for -- a write once half its bytes are in -- busy until the reload
ends it, as a worker the page left in the middle of a flush is. Stopped on
`Atomics.wait` instead, its file was still held 3 s after the reload in
Safari 27, which ends a running worker at once. A reload in the middle of
a chunk's or a new image's transaction loses no acknowledged write, and
the image keeps its chunks or the new one stands alone; a reload at each
of a rewrite's eight steps, and in the middle of an append, keeps every
answered write and empties the copy. Chrome is held to a quota over the
DevTools protocol (`Storage.overrideQuotaForOrigin`) and Firefox by a
preference (a group of origins gets a fifth of
`dom.quotaManager.temporaryStorage.fixedLimit`, never under 10 MiB);
Safari has neither, and its two quota tests are skipped by name. The page
is told the quota, not left to read it: Chrome's
`navigator.storage.estimate()` names 10 GiB whatever it enforces.
The Chrome and Firefox job and the Safari job run on every pull request,
in the merge queue and on main. Safari's ran outside pull requests alone
for a while, to spare the account's 5 macOS slots, which every merge waits
for; but no browsers job is a required check, so a Safari failure seen
only in the merge queue would not have stopped a merge, and the job holds
a slot for 30 s of work (run 43631233253), 18 s of it the suite.

What it found, fixed with it:

- A page reloaded while its worker was busy found its file held: Chrome
  stops a busy worker only 2 s after its page is gone, its sync access
  handles open till then, and `openFile` was refused as open elsewhere for
  1.98 to 2.01 s (Chrome 157). It now asks again for 3 s (`HELD_MS`) before
  it refuses, a file another database of this worker keeps refused at once,
  naming it (`holding`, `FennecFile.here`), or taken from it once its module stopped.
  Firefox and Safari end the worker at once: the file opens 50 to 85 ms
  after the reload in Firefox, about 60 ms in Safari 27.
- Safari names a held file `InvalidStateError`, where the standard, Chrome
  and Firefox say `NoModificationAllowedError`: a second opener was
  handed the DOMException ("The object is in an invalid state.") and never
  waited. `openFile` takes either as the file held elsewhere.
- Every `persist`, `restore`, `putState` and `getState` opened a connection
  and left it open until the collector came, and a delete of the database
  -- or another page's upgrade of it -- waited on all of them
  (`indexedDB.deleteDatabase` was blocked in Chrome). They share one now
  (`idb`), which closes when a delete or an upgrade asks
  (`versionchange`). Closing each call's own instead cost more than it
  fixed: a `persist` of one row after the page sat idle 3 s took 8.1 ms
  in Chrome and 10.2 ms in Firefox, and back to back Firefox's took 0.70
  ms (a `putState` 2.5). The shared one took it from main's 1.8 ms to 1.4
  in Chrome and 4.7 to 1.3 in Firefox after the idle, and from 0.14 to
  0.11 and 0.30 to 0.10 back to back (medians, Chrome 157 and Firefox 160
  on an Apple M1; `make file-bench`'s row after an image, 0.23 to
  0.14).
- Past the quota, Chrome aborts the transaction at its commit, by `abort`
  alone: `putState`, waiting on `error` and `complete`, never answered.
  Firefox refuses the request, whose `error` reaches the transaction
  before the transaction holds it: `persist`'s refusal was `null`. All four
  read the request's error and the abort's (`inStore`). Firefox then
  refused that connection's next transactions and requests
  (InvalidStateError) without saying it closed: the connection a
  transaction failed on is let go, and a call a closed one refuses is
  asked again of another.
- (Found in review.) Deleted under the page -- by a script's
  `indexedDB.deleteDatabase('fennecdb')`, or the browser clearing the
  site's data -- the database took the image `persist` believed stored
  (`stored`), and the next `persist` stored a chunk alone: `restore` found
  no image, and every write persisted since was lost. A chunk now follows
  its image only over the connection that stored the image (or that
  `restore` read it over), open since. A delete asks every connection to
  let go before it goes ahead (`versionchange`), and clearing the site's
  data closes them (a forced close: requests refused at once, `close` told
  after); either way the next `persist` finds another connection and
  stores an image, written to since or not. A chunk sealed while its
  connection ended is stored over no other (`inStore`'s `on`): the image
  is. Dropping the belief on `versionchange` and `close` alone would not
  do: a call between a forced close and its `close` went to a new
  connection and stored its chunk there, as the Node test shows. No
  request is added; after a connection a failed transaction let go -- the
  quota's case -- each database's next `persist` stores an image.
  `putState` and `getState` keep nothing between calls, and an open
  file's size and image end describe a file its sync access handle holds
  alone: nothing else in the origin writes, truncates or removes it
  meanwhile.
- (Found in review; there since chunks came in, v0.1.5.) Two `persist`
  calls on one database, the second made before the first answered, read
  the same `stored` entry: the next chunk's number moved on only once a
  chunk's transaction had landed, so the second chunk was stored under the
  first's number, over it. In the clear, the first's writes were gone from
  what `restore` read (`[1, 3]` restored of `[1, 2, 3]`); sealed, that, or,
  where the first had landed while the second was being sealed, the second
  stored under the next number but sealed with the first's, a record
  `restore` refused -- either until a later `persist` folded the chunks
  into an image. A refused `persist` let one waiting behind it
  store a chunk after the image its writes were missing from, and a
  `persist` made while `restore` was reading stored the empty database's
  image over the one being restored. Each call now runs once the one
  before it on that database has settled (`turns`, `inTurn`): `persist`,
  `restore` and `openFile` alike, since each reads what the one before
  leaves -- the chunk number, the image's connection, the file the
  database is kept in -- and a second `openFile` made meanwhile took the
  database to another file, the first's handles held and never written
  again. A refused call holds up none after it, and `persist`'s retry on
  an ended connection runs inside its own turn (`persistNow`), or it would
  wait for itself. Taking the number when a chunk is drained instead, the
  transactions running side by side, was not enough: a refused chunk
  leaves a gap a later one is stored past, and a sealed record's
  transaction is made when WebCrypto has sealed it, not in call order, so
  an image's delete of its chunks could land after a chunk made after it.
  Nothing is added for a call with none out -- it runs at once, as before
  -- nor any IndexedDB request; a call made while another is out waits for
  that one's commit, where before it raced it. `putState` and `getState`
  keep nothing between calls, and IndexedDB runs one store's transactions
  in the order they were made, which is call order for both: each makes
  its transaction as soon as the shared connection's promise settles. An
  open file's own state (`FennecFile`'s size and image end) is read and
  moved on within one synchronous `flush`. `web/fennec.js` grows 1 250
  bytes, 357 gzip and 311 brotli as served (87 gzip minified, the rest its
  comments), which took the client past the room `site/build.py` leaves
  its quoted sizes: 229, 60 and 71 KB are 232, 61 and 72 now.
  `web/fennec.persist.test.js` and `web/fennec.file.test.js` hold each
  case, and the browser suite's sixteenth test two persists made before
  the first answered, plain and sealed.
- (Found in review of the call order.) A `persist` that ran after
  `db.close()` stored the closed database's image -- empty: the module
  gives no chunks for a handle no database holds -- over the record,
  deleted its chunks, and answered as if it had stored the database;
  `restore` then refused the record as corrupt. The image was taken only
  at the call before the calls took turns; in a turn it could be taken
  later: by one waiting behind a refused `persist`, which owed an image,
  by one of another key waiting behind the first, and by the retry after
  an ended connection. `close` now marks the database (`closed`), and
  `persist`, `restore` and `openFile` refuse it as each begins, the retry
  too, `restore` and `openFile` again after their awaits, before they
  touch the database (`alive`), naming the close: a `restore` reading when
  the close came went on to `emptied`, which opened the closed database
  again, a handle in the module never let go, and an `openFile` asking for
  its file kept the closed database in it, an empty file written its
  empty image and its handles held, so that the next `openFile` of the
  file in that worker was refused at once. A `persist` already storing
  what it took finishes: those bytes are the database before the close.
  An empty image is never stored, whatever the path (`filled`). What else
  a turn reads after an await holds: the chunk number and the image's
  connection are moved within the turn, which no other call shares, the
  sealing key is the call's own, the journal is drained and the image
  taken in one synchronous stretch, and an open file drains nothing from
  a closed database, so its fold never takes an empty image. A database
  closed while kept in a file holds the file until its `close`, as before.
- (Found in the same review; older than the turns, which left it where a
  restore fails.) A `persist` or `openFile` waiting behind a `restore`
  that failed stored what the database held. `restore` empties a
  database holding only what its schema made before it loads
  (`emptied`), so one refused after -- its collation data not fetched,
  say -- left it empty, and that image
  replaced the record the restore was to read; a sealed record restored
  under another key went the same way, the database untouched but not
  the one stored. Each `restore` now notes how it ended, inside its turn
  (`restoring`: `{prev, loaded, failed}`), and a `persist` or `openFile`
  made while one was out is refused when it failed, naming it. A later
  `restore` before it that loaded its record lets it run, the database
  being that record now; one that found none leaves the database as the
  failed one left it, which still counts. A call made once the failure
  was answered runs as any other: its caller has seen it. Refusing every
  call until a `restore` lands was rejected: the sync layer answers a
  refused cache by seeding again and persisting the seed. `web/fennec.js`
  grows 2 404 bytes, 707 gzip and 585 brotli as served (655 and 237 gzip
  minified), which takes the client's quoted sizes from 232, 61 and 72 KB
  to 234, 62 and 73 (72.81 KiB gzip measured). `close` adds a `WeakSet`
  insert, and each call a `WeakSet` and a `WeakMap` lookup and a closure,
  no request; not timed, the machine standing at a load of 10 to 12 on 8
  cores under another session's work. `web/fennec.persist.test.js` and `web/fennec.file.test.js`
  hold each case, failing before; the browser suite's seventeenth and
  eighteenth tests hold a `persist` and a `restore` waiting at the close,
  and a `persist` waiting for a `restore` under another key.
- (A third review; the first older than this work, main doing the same.)
  A `restore` whose load failed left `persist` believing the database it
  had stored still there (`stored`). One holding only what its schema
  made had been given a new handle with no journal on it (`emptied`), so
  every later `persist` of that key drained nothing and answered 0, the
  page's writes stored nowhere and no error said; one holding more is
  emptied by the module when collation data is missing, its journal kept
  with the writes from before the restore, which the next `persist`
  appended to a record another may have replaced, of a database that was
  gone. A `restore` now lets go of `stored` before it loads, and the next
  `persist` starts the journal again and stores an image of what the
  database holds. A close while `restore` or `openFile` fetched the
  collation data the image needs, or checked the code's schema, was
  refused in the load's or the check's words -- "could not load image
  (corrupt or incompatible version)" of a good record, "not found: handle
  N" -- and is now refused naming the close (`alive` after both). No
  caller branches on the load's message: the sync layer takes any refused
  `restore` for a cache to seed again, and a closed replica's `persist` is
  refused, so no close made it store over a good record. A `restore` was
  let go of as its work ended (`restoring`), jobs before the promise its
  caller holds settled, so a `persist` made between counted as made after
  the failure and ran; it is let go of now beside its turn, as that
  promise settles, before its caller's own handlers, whose calls run. Each
  holds a test that fails before: `web/fennec.persist.test.js` (a persist
  after a restore that failed as it loaded, a restore closed under as it
  loads or checks, a restore out until its caller is answered) and
  `web/fennec.file.test.js` (an openFile closed under as it loads or
  checks, which pins its look after the check too); `restore`'s look
  before it reads is pinned as well, a closed database's key holding
  nothing answered `false` without it. `web/fennec.js` grows 1 055 bytes,
  319 gzip and 278 brotli as served (26 gzip minified), the client 73.10
  KiB gzip, 61.92 brotli and 235 KiB raw; a `restore` adds a promise
  reaction and `openFile` two, no request, and `persist` is unchanged.
- (The ninth outside review, items 92 to 94, and our reading of it.) A
  load added the image's collections to what the database held, under the
  ids the image gave them, and a refusal for its bytes left part of the
  image applied (browser-module.md, *A load*): the module now empties the
  database before a load and on any refusal. The page let go of `stored`
  only in `restore`, so a `db.load()` of a persisted database had the next
  `persist` append the loaded database's writes to the record of the one
  before, and a restore replayed them over its image: `#take` lets go of
  it at every load, and runs every live query before it throws, where a
  refused load left them showing a database emptied -- but for a refusal
  for collation data that `loadAsync` and `loadParts` fetch and load
  again (`#loading`): run at it, the live queries read the database
  emptied while the data was fetched and were told their collection was
  not there, with no `onError` a rejection nothing waited for and in
  React the error boundary's, before the rows came. They are marked stale
  there and run once the load lands, or where the fetch gives up
  (web/fennec.test.js, *a load refused for collation data it fetches*). `persistNow` lets go
  of `stored` before it begins the journal again for an image: an image
  the module refused under another key left the first key's record
  followed by a journal that no longer held the writes since its last
  persist, and the next chunk under it lacked them. `openFile` begins the
  journal once the image is in an empty file: begun before an image the
  module refused, it kept every write after with no file to drain it.
  `snapshotChunks` holds the image to the length its head says, thrown in
  the place of its last chunk where it is not, and takes a null chunk (no
  room for it in the module) for the image refused. `restore` no longer
  opens a new handle for a database holding what its schema made
  (`emptied`): the load replaces it in its slot, its change ring's
  capacity kept. Each holds a test that fails with its change undone
  (`web/fennec.test.js`, `web/fennec.persist.test.js`,
  `web/fennec.file.test.js`). The client as served grows 846 bytes, 279
  gzip and 233 brotli (93 328 bytes gzip, past its budget by 147: its
  figure in tools/size-budgets.json and the docs' 90 KB move to 91); the
  module 349 bytes, 245 gzip and 85 brotli. Measured in Node against main
  (the scratchpad's modbench, 40 rounds a side, both orders, each paired
  with a run of one build against itself, the load 2.3 to 2.7 on 8 cores
  and the same from the rounds under 2.5 alone): a snapshot of the read
  database 0.6 and 0.7% faster, its chunks made in the buffer they go out
  in, a copy each fewer; `persist` of 200 puts -0.5 and +1.4% against
  noise of 1.7; a load of a 3.9 ms image -0.3 and +0.2% against 0.6; a
  `restore` 5.3 and 1.0% faster, no handle closed and opened.
- A file past the quota: Chrome's file system throws QuotaExceededError,
  Firefox's writes nothing and says so by its count, which the file now
  names as the origin out of room. Either way the write is refused, every
  later one too, and the file opened again holds every answered write.

### Measured in real browsers

`make file-bench` (`crates/fennec-bench/browser/`: `file.html`,
`file-worker.js`, `serve.py`) measures what keeping a database costs a
page, in one browser a run. How fast the module answers in a page was
measured in Node alone (`make wasm-speed`), and how long a page takes to
get its database back only as file-bench's `restore` right after its
`persist`, in the page that had built the image. `make browser-speed`
(`speed.html`, `speed-worker.js`, `speed.py`, 1.0's P12) measures both in
headless Chrome and Firefox and writes them to
`crates/fennec-bench/results/browser.tsv`, which `site/build.py` reads as
every other family.

**The harness.** `speed.py` serves the repository with `serve.py`'s
server, on port 0, its address read from the socket it bound, and launches
each browser in turn over a profile of its own, found as `run.mjs` and
file-bench find them (`CHROME_PATH`, `FIREFOX_PATH`, the system's,
puppeteer's cache; Firefox on a Mac without one comes from `npm ci` in
`web/browser` and `npx @puppeteer/browsers install firefox@stable --path
~/.cache/puppeteer`: 161.0.1's was a 167 MB download, 527 MB unpacked).
Each browser's files are read before
its first launch (`serve.warm`, [as every browser step's
are](conventions.md#browsers)), so a cold disk's start is not spent inside
the first step's bound. The page asks the server for its step
(`POST /next`), runs it in a dedicated worker -- where a page keeps its
database -- posts what it measured (`POST /result`) and loads itself
again; the server hands out the next step when the answer comes, never
after a time. A step that answers nothing within its bound (900 s, a
hang's and not a measurement's; 120 s short) or whose browser exits is
failed, the browser started again over the same profile, and the run goes
on to the next step. The browser runs in a session of its own, so that a
stop ends its every process; a SIGTERM or SIGHUP to the harness -- the
smoke's stop of a step, a closed terminal -- ends it through its
`finally`s as Ctrl-C does (`serve.ends_on_signals`), which stop the
browser, where the default handler had left it running over its profile.

**The cells.** A row is family `browser`, cell
`<browser>_<version>:<operation>:<size>` (the version the binary's
`--version` gives), metric `ms`:

- `build`, `near`, `filter`, `match`, `json`, `put`, `put_json`: the work
  `make wasm-speed` runs, from `crates/fennec-wasm/workload.mjs`, which
  `speed.mjs` and the worker both import -- no operation is written twice,
  and both hand the module over as bytes. The clock is the workload's own:
  `performance.now()` around each operation, the best of its rounds, a
  `near` the mean of 200 queries, `build` the whole build once.
- `image_idb`, `image_opfs`: the first image of a database loaded from
  file-bench's rows (`image.js`, which `file-worker.js` imports, 61 000
  rows for 32 MB and 190 625 for 100), around `persist` into IndexedDB and
  `openFile` into a file of the origin private file system. The image is
  built once a run and each store is tried on its own, the database loaded
  into a module of its own for each, so that one store's refusal -- 100 MB
  past IndexedDB's quota, say -- fails its own cell and neither fails the
  other's nor drops its time.
- `restore_idb`, `restore_opfs`: that image brought back in a page loaded
  afresh. The clock starts in its worker once `Fennec.open` has
  instantiated an empty module, as `restore` or `openFile` is called, and
  stops when the first query, `get docs count`, has answered -- its count
  held to the rows put, so a load that answered early would fail, not
  measure less. A store that kept no image in a run has its restore
  failed `NoImage` and never handed to a page: the image's cell carries
  why, and a restore of nothing would only say `not found`.

**Why a restore starts from a reload.** In the page that built or stored
the image, the module's memory holds it -- a WebAssembly memory never
shrinks -- and IndexedDB's connection and the file's handles are that
page's, open and warm; a restore there measures a page that never left. A
visitor's restore is the page coming back, so each step runs in a page of
its own, and a restore in one that holds nothing but an empty module. The
module's start is outside the clock: served `no-store`, as the bench
serves it so that a run never takes the run before's module, it is
fetched and compiled at every load, which a visitor's cached module is
not, and it does not grow with the image. What stays warm is the
operating system's page cache, the image written a second before; dropping
it is root's, and a restore after the machine started cold also reads the
disk.

**Runs and failures.** Three runs a cell, each its own run id --
`<RECORD>-<n>`, the time's by default -- which the pages' medians take; the
full run does not start above a one-minute load of `QUIET_LOAD` (1.5). Its
rows go to the tree's results, whose every line names its machine by a
label `site/build.py`'s `MACHINES` lists (`FENNEC_BENCH_MACHINE`,
[benchmarks.md](benchmarks.md#ycsb)): `speed.py` asks for it first, before
it reads the load or launches a browser -- under the target once the
module is built, `wasm` its prerequisite -- since `tools/bench_record.py`,
which refuses the rows without one, is handed them only after every cell
is measured (`test_the_full_run_asks_for_its_label_first`). A run whose
rows go to another directory (`RECORD_DIR`) needs no label, and the short
one never records into the tree's. A
cell that failed is `failed` 1 and `error_<name>` 1 (its message printed),
which no median counts: a 100 MB image a browser cannot keep or restore --
its quota, its memory -- is a finding, its cell carrying the error, never a
smaller image. `SHORT=1` runs every cell once at a size of seconds (1 000
x 128 vectors, 2 000 rows, a 1 and a 3 MB image) and records only into
`RECORD_DIR`, never the committed file: a figure measured small is no
figure. It is a step of `make bench-smoke`'s `wasm` group, each browser's
every cell recorded and none failed (`tools/bench_smoke.py`,
[the smoke run](benchmarks.md#the-smoke-run)).

Safari is no column yet. `serve.py` opens it by name, as file-bench's
`BROWSER=safari` does: in the user's own profile, in a window nothing
here closes, and a step that hangs cannot be ended and its browser started
again. A column of its own needs safaridriver, as `run.mjs` drives it,
which is more than this harness costs today.

The short run took 5 s for both browsers (Chrome 158.0.8127.108, Firefox
161.0.1) on the Apple M1 at a load of 5, three times, each ending the
same: 30 cells, none failed.

**The full run**, 2026-12-05 (UTC), on `1f049dc1` (main), the M1 Air
(`m1-air`, 8 GiB), started under the harness's one-minute load of 1.5:
`make browser-speed`, 3 runs a
cell, headless Chrome 158.0.8127.108 and Firefox 161.0.1 (`browser-m1-air`:
90 rows, 30 cells of three runs, `results/browser.tsv`, sha256
`89b11206db2b9bcdcdc405410e023370a084f6e99a2210aca032e764e2e0aade`, the
file as the run wrote it). It took 64 s for both browsers (Chrome 33 s), the
one-minute load 1.28 at its start and 1.28 to 2.55 at the browsers' ends;
the estimate above, two to three minutes, was high. No cell failed, and
both browsers kept and restored the 100 MB image (101.5 MB, 190 625 rows) in
both stores: each reported a quota of 10.7 to 10.9 GB for the origin, 203 MB
of it held after the two images. The medians, in ms:

| operation | Chrome | Firefox |
|---|---|---|
| `filter` 20 000 rows | 1.675 | 2.18 |
| `match` 20 000 rows | 0.775 | 0.78 |
| `json` page of 200 x 768 | 8.51 | 12.94 |
| `put` 1 000 x 128 | 17.02 | 16.08 |
| `put_json` 1 000 x 128 | 17.14 | 15.86 |
| `near` over 10 000 x 128 | 0.147 | 0.187 |
| `build` 10 000 x 128 | 1 194.7 | 1 245.6 |
| `restore_opfs` 32 / 100 MB | 17.7 / 46.9 | 16.2 / 43.8 |
| `restore_idb` 32 / 100 MB | 25.5 / 69.9 | 112.5 / 362.4 |
| `image_opfs` 32 / 100 MB | 52.3 / 172.4 | 59.2 / 248.6 |
| `image_idb` 32 / 100 MB | 75.9 / 260.6 | 156.3 / 531.7 |

What stands out, and no more than that: a restore from IndexedDB takes
Firefox 4.4 to 5.2 times as long as Chrome, and from OPFS the two are
within 10%; Chrome answers `json`, `filter` and `near` faster, Firefox puts
a little faster, `match` is the same. Firefox's three `build` runs were
1 238.6, 1 245.6 and 1 546.8 ms, its `image_opfs` of 100 MB 184.7, 248.6 and
326.9: the medians are of runs that spread, which no page hides. Why a
browser is faster where it is was not measured. The pages quote these
(`benchmarks-size.html#in-a-browser`, `javascript.html#in-a-page`), each held
by `site/figures.py`; Node's `make wasm-speed` writes no results, so no page
sets its figures beside these, and Safari has no column.

## Durable Objects

**A Durable Object keeps a database as a file would** (`integrations/cloudflare`,
`@fennecdb/cloudflare`). A Worker imports a `.wasm` compiled, and `Fennec.open`
takes the module so -- it read `.instance.exports` off what `instantiate`
gives a module, and the engine could not start in a Worker at all.
`persist` writes an image into `ctx.storage` and then only the writes since
(`journal`/`drain`), until they outgrow half the image and 64 KiB. An object
is billed by the row written ($1 a million), and a SQLite-backed one -- the
only kind a new account makes -- has `storage.sql`: there a generation is a
table, `<key>:<gen>` (`id INTEGER PRIMARY KEY, image, data`: an index is a
row written more), the image's rows under the 2 MB a row takes (`ROW`),
then a row a flush of the writes, and nothing beside them says where the
database stands, so a write is one row. A new image is written and the
tables before dropped in one `transactionSync`: workerd counts a table made
as two rows, one dropped as none and a `DELETE` a row each. The key-value
layout -- values under 128 KiB, a record naming the whole generation
written last -- is kept for an object without `sql`, and read through
it alone: a database an earlier version kept in values on a SQLite-backed
object is moved by restoring through the key-value methods and persisting
(README), not by code. Before, a single-row write was a value, the record
and the example's `setAlarm` (a row too), 3.4 rows; a checkpoint of
10 000 x 128 (5.7 MB) 101 rows and of 50 000 x 128 (27.6 MB) 479, its
128 KiB values and a delete each of the generation before. Now one row, 5
and 16 (`make cloudflare-bench`'s rows.mjs, every storage call counted
under `wrangler dev`). A flush goes out at once unless the one before is
not yet durable (`storage.sync()`); the writes that land meanwhile -- a
Durable Object takes the next request in while one waits -- go out after
it as one: 0.52 rows a write from 8 writers at once, 0.15 from 32, every
`persist` resolving once its own flush is durable and a read's once what
it may have read is. Waited out with a timer, a turn of the event loop for
requests to land, it cost a lone write 3.2 ms p50 against 1.4; this way
2.0-2.3 against the 2.4-3.1 before. A flush that fails leaves the storage
as it was and every `persist` on that database rejecting after: the
example lets it go and the next request restores, where it answered 400
and kept the write in memory for the next image to store. An image the
module refuses -- a vector graph's record past its memory, which since #952
throws at the first chunk rather than cut the image -- failed the flush
so, the writes it had drained nowhere: an object near its memory was
refused every request until it was opened again. A flush now keeps the
writes it drains beside an image due (`whole` no longer lets them go, and
`absorb` keeps them when one is), takes the image's first chunk before its
transaction, and where it is refused appends them to the generation
stored, as `persist`'s fold in a page appends its frames (`imageOf`,
`appendable`); the next flush past the fold tries the image again, and a
`checkpoint` or `maintain` that wrote none says 0. A state's first image,
and the one a write a crash cut owes (`torn`), have nothing stored to
follow and still fail the flush. The writes kept beside an image due are
those drained since the last flush, a request's or a few, held now until
the image is written whole, where they were let go of as the image was
decided. A later chunk the module refuses -- no room for it, or the image
found cut short at its last (`snapshotChunks`) -- is thrown inside the
storage's writes, out of `imageOf`'s reach: it failed the flush still, the
ninth review's second reading found, while the rule and the docs said a
refused image fails none. The flush notes it (`snapshot` sets
`b.refused`) and tells it from a storage error: the SQL transaction has
rolled back, the values' pieces of the generation no record names are
dropped, and the writes held beside the image are appended as at the
first chunk (`integrations/cloudflare/test.js`, a later chunk's refusal,
and the torn write's image still failing). The
example
opens and restores inside `blockConcurrencyWhile` (a cold object sent
requests at once could open an engine each, appending under the same
indices; `wrangler dev` never showed it in a burst of 128),
and keeps its database from its alarm (below); `checkpoint` writes nothing
until the writes since reach `{min}` (64 KiB), and then a new image: a restore takes the graphs in it, where the
vectors written after the last image are linked one after another in the
browser module's one thread, 0.5 to 0.7 ms each of 128 dimensions on
Cloudflare: the first `near` over 15 000 of them took 4.1 s with 5 500
written after the image, 0.15 with all in it. (The docs said linking no
longer cost a start much, 39 ms over 10 000 as written and 47 after a
checkpoint, 50 000 175 and 157: `make cloudflare-bench`, whose generator
went round after 14 470 numbers, so that the vectors after the image were in
its graph already, and a vector written again is linked once. On one Mac
under load the 10 000 took 351 ms so and 7 422 with every vector its own, 204
and 357 with all in the image. It runs under
`wrangler dev` from the example Worker's own `--config`: below the repository
it took the site's `wrangler.jsonc`.) A restore copies each row or value
into the allocation the module keeps the image in as it reads it
(`Fennec.loadParts`, JS only): read whole into a `Map`, joined, and copied
in, a 27.6 MB image held 60 MB of JavaScript beside the module's 42 at
the peak, now 4 (memory.mjs, in Node), and the start of 50 000 rows went
186-196 -> 175 ms. A Worker's isolate has 128 MB with the module's memory,
which grows and never gives back. A checkpoint writes the image a mebibyte
at a time (`fennec_snapshot_chunks`, `snapshotChunks`), each into storage
before the next is made: built into one `Vec` the image doubled as it grew,
old and new side by side, and `boxed` copied it again -- 30 000 x 128 went
from 60 to 128 MB, and goes to 70. Made all at once, the chunks stood
beside the rows until the first was stored: 50 000 x 128 at 73 MB went to
109. So each is made as it is taken (`Chunks::take`), out of the stores'
own bytes held rather than copied (`ImageOut::write_kept`, `Kept`: the
image a load kept, and each segment -- an `Arc` in the module too now,
copied by a write while an image holds it, so the image is the database
as it stood when begun): 83 MB, and a checkpoint of 10 000 x 768 holds no
more than the rows, for 0.6 KB brotli; puts and the image as fast.
`wrangler dev` does not hold a Worker to the 128 MB; [Cloudflare
does](#what-an-object-holds).

### An opening reads each row once

An object is billed by the row read as well, $0.001 a million, and an opening
asked the rows for the sums of their lengths before it read them: `loadParts`
is told how much there is to load first, so that the module takes the image's
memory once. 6 822 rows stored were 13 646 read on Cloudflare (the test night
of 24 December), twice the rows and two of `sqlite_master`. A row's `id`,
which numbered them 1, 2, 3, is where its bytes end now (`insert`): the last
one is the length, checked against the row before it (`keptRows`), and by
workerd's `rowsRead` a database of 105 rows is opened with 109 read for 212,
one of 4 005 with 4 009 for 8 012. In Node 4 000 one-row writes after an image
of 9 MB opened in 56 ms for 66. The table's shape is the one it was. A table
of a version before, or one it wrote on after this, fails the check and is
summed as it was, until its next image; an older version reads one of this
one's, and appends to it, as its `id`s are only ordered.

An image row's `image` was 1 and is one more than the vectors its graphs hold,
the values' record saying the number beside the image's pieces and bytes. The
difference from what the indexes hold once opened is what this opening linked,
which the [rule for images](#what-an-image-is-worth) asks. Read off the stored
records instead, by a walk of their heads, a row that began inside a record --
a flush past 2 MB is cut wherever that falls -- was read as heads: 2 MB of
tabs were blocks in blocks and overflowed the stack, so the opening failed,
and a length of 2^28 kept it for six seconds. Neither had landed. The walk
(`indexes`) reads the module's own drains alone, whole records, one level
deep and never past the bytes there are.

Rows stay at 2 MB (`ROW`) though Cloudflare takes 8 since: an image of 10 MB
would be two rows for six, $0.000004 less, for a buffer four times the size as
a row is cut and as it is read back.

### Copies in R2

The rows are, end to end, a `.fennec` file: an image, then its journal's
records. `copyTo` puts them as one R2 object, which `fennec` and
`fennec-server` open. It reads a row at a time by its `id`, each once the
bucket took the one before, through a `FixedLengthStream` (R2 takes a stream
only of a length it was told): a cursor left open across an `await` reads what
a later write left there, and an image that lands meanwhile drops the table
under it, so the copy begins again from the new one, four times at most. The
bucket holds the object before it until the whole copy is in. 9.1 MB went in
0.3 s under `wrangler dev`, writes and images landing.

`takeFrom` loads a copy into an empty object and stores it as an image. Into an
empty one alone, since it replaces what is there; every other call on the
database is refused meanwhile, a write that ran would be replaced, and an
object holds every other event back as for `restore`. A rejection thrown out
of `blockConcurrencyWhile` resets the object, so the caller catches it in
there.

One copy may be taken into two objects, or into one while the object it was
made of writes on, and both would give their next writes the same change
numbers: the database is given a history of its own, as `fennec restore` gives
a backup ([replication.md](replication.md)). The module has no call for that
(its bytes are not this package's to change), so the image's history record is
written over in JavaScript, by `History::fork_id`'s rule and with its checksum
(`withFork`), in every image until the database is opened from one. A
replica's file says it follows a primary and takes no write, so such a one is
opened again from the image just stored, which says it follows none. Held to
the native shell and to every file of the compatibility set
(`crates/fennec-core/tests/compat/`): a server's, a replica's, a promoted
one's, one cut short.

## An object's own module

**A Durable Object's module answers a request's body as `fennec-server`
answers it.** `make wasm-object` writes `integrations/cloudflare/fennec.wasm`,
which `@fennecdb/cloudflare` ships and no page loads: the browser's module
with fennec-wasm's `object` feature. It has named statements, which the
page's leaves out for their size
([named-statements.md](named-statements.md#the-browser-module-and-embedded)),
a request's body answered in the module (`fennec_request`), what a database is
held to (`fennec_hold`), a schema compared as `POST /_schema/plan?mode=follow`
compares it, and its memory imported, so that its host says how far it may
grow. `integrations/cloudflare/module.js` calls them, which `object.js` alone
loads: a page has no use for them, and its client is main's but for the one
opening they go through (`Symbol.for('fennecdb.module')`, and `Fennec.open`
taking an instance already made), 372 bytes of 350 053, 112 under brotli. In the
crates it is `cfg(all(target_arch = "wasm32", feature = "statements"))`,
which no other build is, and the page's module holds none of it: built from
one path before and after, the two are one file but for where the panics below what
the shared sources gained lie, 442 lines and a column in 928 665 bytes: the code and
every other section are the same to the byte.

*Why the body goes in and the answer comes out.* An object that parsed a
body in JavaScript and ran its text with `run` lost what JavaScript cannot
hold: an int past 2^53 rounded both ways, a list's `1.0` made `1`. Its
statuses and its words were a second reading of the server's besides. The
module reads the bytes the client sent and writes those it is sent, so a
client meets one server wherever its database is. What decides an answer is
shared already -- the parser, the engine, the rows' JSON, the schema's plan,
the count of a text's list and of a batch's (`fennec_ql::held`, `unnamed`) and the
kinds an order is asked of (`Database::kinds_held`), each called where a server calls it;
`fennec-http`'s envelope around it is not, being written into a connection's
buffers under a server's locks, with its headers, spans and counts, on paths
held to instructions an op. So `object.rs` writes the envelope again, and
`parity.test.js` sends one list of requests to a real `fennec-server` and to
the module and compares every status and every byte: 1 369 requests by hand, and
statements written by a seed (`SEED`, `ROUNDS`; 24 seeds of 600 before it was
committed). An answer, a refusal or a limit either side gains is a case there.

What the list found to differ, and stays so: the bytes a compact says it won;
the rows a request may examine, which its calls share, where a server gives each
call `--call-max-rows` of its own; the bytes a database is held to, which are
its live records' and not a file's; the words, never the status, of a parameter
numbered past 2^32, which a 32-bit module cannot count to; a group by an ordered
field over a range of it, which a server counts off the index and the module
from its rows, as `explain` says and `rows` is charged; the key of a caller with
claims whose text does not parse, for which a server looks and the module cannot
(*A key*, below); and what a refusal calls the limit passed, where a server names
its flag, of which an object has none: its class's `limits.answer`
(`json::CEILING`) and `limits.rows`, and of the 100 000 rows of a call that
nothing sets them (`call::SET_BY`). `parity.test.js` has the two names of each
(`CALLED`), and asks for the object's wherever a server says its own. A `match`'s
`_score` was one, in its last digit, until both took one logarithm
([text.md](text.md#one-ln-on-every-target)).

*What the page leaves out for its size is asked of this module again.* The
engine builds some paths natively alone: a page's rows are few and its own
user's, and each was half a kilobyte or more of what it loads. Three of them
decide what a statement is answered, not only how soon, and are built here too:

- *A value an `in` names again is passed over* once the ids found outnumber the
  rows (`Database::candidates_held`). Its bucket laid down each time, `get t
  where k in (get s select k) count`, 51 bytes, 1 000 rows of `s` naming a key
  that 40 000 of `t` hold, asked 64 MiB for 320 MB of ids and stopped the module.
  Of 108 statements by such a key, asked of modules filled until they refused, 51
  stopped them; 91 are answered now and 17 refused, 507.
- *A scan begins at the id its filter names* (`Expr::conjunct_id_floor`). From
  the first row, a page read by its last id was charged each before it: 49 003 of
  50 000, a 400 past `rows`, and 1 070 us where it takes 16.
- *An ordered index is asked with a value of another kind* (`by_kind`, `beside`).
  It stood aside, and each row was tested: 2.5 ms for a text beside an int over
  50 000 rows, now 13 us, and a 404 for a term naming no field where a server
  tested no row and answered none.

2 975 bytes of this module. The random statements found the third, once they
drew a value of another field's kind now and then, and reading for its like the
others. After them 48 000 filters over every kind of index, and 24 000 beside
`match`, `near` and `lookup`, were answered as a server answers them. A path the
engine comes to keep natively alone owes the question.

*Its maps hash by a number its host draws* (`maps::keyed`). wasm32 has no
randomness, so a page's module hashes by a turn and a multiply that anyone can
work out: its rows are its own user's. An object's rows and searches are its
callers', and keys that share that hash are found by the thousand a second.
50 000 rows of them under a `@hash` field, 1.4 MB, were each told from every
other: 1.7 s for the last thousand written, and 14 s for the first read after
every opening, whoever asked it, where as many others take 24 ms; four times the
rows would take sixteen times as long, past what an object may run. So the host
hands sixteen random bytes over before anything is opened (`fennec_bound`), and
what is kept by a caller's keys, words and names -- a `@hash` or `@unique` index, a
group, a `lookup`, a list of words or of names -- hashes by std's SipHash begun with
them, as a server's do by keys of their own: 19 ms. It is 1 240 bytes; a row by its
key takes 5.2 us where it took 5.0, one written 10.8 where 10.5, 1 000 groups of
20 000 rows 9% more, and the index of as many keys is built in 5.8 ms, not 5.4. Three
maps are std's own, whose number wasm32 draws from two addresses and not at random:
an `@inverted` field's dimensions (`SparseIndex`), the rows a `fuse` gathers, and the
lists of a `/batch` (`fennec_ql::unnamed`), which the database's own token alone sends.

*A body is read in the time its length says*, but for five lists below. An object
reads up to 1 MB of any verified caller's, its statement's text too, before it asks
anything of it, and answers nobody else meanwhile. What a page's module does name by
name, its user's being a handful, is done here as natively. An argument's members are
sorted (`Value::object`). Looked up are the names of a body (`query::Met`), of a
document's fields and an `insert`'s columns (`fields_once`), of a list's columns, its
marks and its group's keys (`query::Named`, `Keys`), a call's arguments and the words
of a search read by `prefix` or `fuzzy` (`maps::Places`, which keeps no copy of
them). Each of these took its length squared:

| A text of a megabyte, or near it | compared | looked up |
|---|---|---|
| 82 500 members of an argument, in the other order | 2.2 s | 9 ms |
| as many names in a body that no request has | 4.9 s | 12 ms |
| 50 000 words of a `prefix` search, which a call's budget lets through | 2.5 s | 31 ms |
| `insert t {f0: 1, ..}`, 130 982 fields | 41 s | 35 ms |
| `get t select a as f0, ..`, 95 259 columns | 91 s | 59 ms |
| `call s {f0: 1, ..}`, 130 982 arguments, on a server as well | 61 s | 52 ms |

The last three were read so before a caller's 403, and an event has 30 s of CPU. All
of it is some 15 KB of the module. The tables of the fields, of a call's arguments
and of the words are asked of the memory as they grow, and what they find no room for
is a 507: made unasked, a search of 70 000 words stopped a module of any size filled
to its last row.

Five lists are still compared each with every other, here and on a server:
`select t.f0, .. from t join u on ..` 18 s at 56 000 names, 400 KB;
`select distinct f0, .. from t order by f0, ..` 8.2 at 40 000;
`select distinct a + 1 as f0, ..` 8.0 at 80 000, a megabyte;
`get t select a + 1 as f0, .. group f0, ..` 4.0 at 58 000; and
`select a + 1 as f0, .. order by 1, 2, ..` 3.3 at 45 000. So is a list of many
columns as it runs, which takes its owner's statement: 30 000 of them, 2.8 s.

*A key's rows are in runs here too* (`Bucket`,
[indexes.md](indexes.md#hash-buckets)), since a user's rows share a key: in one
list, as a page keeps them, each row deleted moved all after it: 90 000 of 100 000
took 0.7 s, and 360 000 of 400 000 11. In runs they take 42 and 170 ms, for 3 894
bytes; written, counted and read they cost what they did.

*Claims.* With `claims` -- of a token its host has verified -- a body is one
`call <name> $1`, or `call <name>`, and runs with them; anything else is a 403,
a `/batch` too. It is judged on the statement the parser read, never on the
text: a comment, a second `query` member, a quoted name or an `as` of the
caller's own each write around a text looked at. The arguments come as a
parameter alone, since an app that spliced a user's words into them would have
spliced them into the statement. The caller hears of a statement what a scoped
token hears (`access::judged`, `told_call`). There is no policy to list who may
call what, so a statement that reads no claim is open to every verified caller;
a writing one has to say `public` to be defined so.

*A key* (`Idempotency-Key`) lands with its write in one block, in
`_idempotency`, laid out as a server's, so a file moved to a server goes on
replaying what was made here: a key of the server's own token, behind `0xff`.
A caller's with claims is kept behind `0xfe` and the caller itself -- its
issuer and its subject -- ended by a byte no text holds, where a server writes
sixteen bytes of a digest of the claims its policy names: an object has no
policy, and a caller past a move to one sends a new key. The claims the
statement reads are the request's, as its body is, and hashed with it: named by
them, one key of one caller ran `take`, which reads `sub`, and then `give`,
which reads `org` too, each a 200, where a server answers the second 422.

A body refused as it is read -- a text that does not parse, a list that is not its
text's -- is answered what its key kept, where it kept one of that very request
(`refused_unread`), as on a server ([http.md](http.md#idempotency-keys)): a release
that read it may have landed its write, and its app was told that nothing was made. So
is one the memory has no room to read again, which is the module's own refusal: of 90
`insert`s and `del`s of 2 000 to 400 000 numbers, made in 24 and 32 MiB and sent again
under their keys once those were full, 28 were a 507; none is now, and none ran twice.
What the body was read into is let go of and the reserve taken back before the look,
and the room for a statement's copies (`Asked::copies`) is asked after it: either may
give the reserve up, and a module short of it reads no row, nor a key's. A caller's
with claims is looked for once its text is read, though its list be refused: which
claims its statement reads is part of what its key is kept with, and of a text that
does not parse nobody knows. That one is refused as it is, and never looked for among
the owner's keys.

*What nothing here would run is refused as it is defined*: a statement bound to
writes, one the clock runs, a webhook consumer. A file a server left holding
one opens; a write its bound statements wait for is refused, as in a page, and
the rest go on.

*What a database is held to.* `answer`, a read's bytes, is a server's 413;
`rows` its 400; `data`, the live records' bytes, a 507 in the shape of a
tenant's quota, asked as a block lands. A block that only takes away lands
whatever the bytes, as under a quota (`Landing::grows`), and so does one that
leaves no more than there was: a database restored over its limit is emptied by
the same requests as any other.

What is declared counts as the memory it takes, near enough: a collection 1 KiB
and 128 bytes a field beside its name, a statement 1 KiB and its text five times
(`Database::declared_bytes`), added up again by a block that changes one. Left
out, 2 299 collections of 200 fields filled 64 MiB with `data` at 10 MB, and the
database did not open again. The keys kept are counted apart, to a quarter as
many bytes (`Held::keys`): counted with the rows, a user's 62 551 calls that
changed nothing, each under a key of its own, filled the database, and its owner,
with no row to delete and `_idempotency` the database's own, could write nothing
for a day.

That quarter is shared, since no key goes before its day is over. Half is the
database's own token's, some 15 600 keys at 10 MB, half its callers' with claims,
some 9 300, and of theirs one caller has a tenth, some 1 000: with one share for
all, 45 calls of one user whose answers were 55 KB each filled it, and until the
next day no key was taken of another user's or the owner's. Each is counted by its
frame, by who wrote the key (`Tally`), in the module and stored nowhere: a walk of
the keys as the first is kept after an opening, 4 ms for 19 000, and again where
some went or were put back. Past its share a write under a key is refused in words
that name the share, and one without is made. A caller is who its token says it is:
one who can sign up again has another tenth, up to the callers' half.

*Its memory.* A Worker's isolate holds 128 MB, the module's memory among them,
which grows and never gives back, and one past it ends every object beside it.
Bounded, the module meets its own end first. It refuses what it can in words,
from 4 MiB it holds aside ([browser-module.md](browser-module.md#past-the-memory)),
and stops where one allocation asks for more than that at once. It takes them
as its memory passes 16 MiB, in the middle of a call too (`Reserve::reach`),
where the page's module takes them as a call begins: taken so here, a database of
5.5 MB opened under 16, and its first heavy read grew from there to the end of 64
in one call and stopped it, at every opening again. They are aligned to 8, as every
piece the module's allocator hands out is, and so go back where they lay
(`RESERVE_LAYOUT`). Aligned to 16, as the page's are, they were cut out of a longer
piece, and given up fitted there no more once each side had a neighbour: a module
filled until it refused, 30 000 rows deleted, took one list of 300 KB, refused, and
then refused every write of a row until 30 000 more were deleted.
`memory` is 24 MiB at the least: filled until it was refused and then asked what
an application asks, 42 ways, under 20 MiB it stopped 24 times, one filling it.

*What is stored opens again in the memory it was written in.* A block that adds
is refused 8 MiB short of the end, and short of what an opening lists the ids in
again (`opens_again`, `Database::lists_again`), 16 bytes a row of the largest
collection, from what is held or from what an opening would hold, whichever
is more: a load holds what is stored whole as it makes the rest, doubles
its lists beside all of it, where the writes doubled them beside half, and lays
the ids out again beside the ids. Filled to the end by writes each answered 200, a
database of 2 097 000 rows of an int, 19.9 MB, stopped the module that loaded it,
and with 8 bytes a row kept one of 1 899 000 did not open. What is held is
counted as it is handed out and given back (`Reserve::counts`), against the bound
its host says (`fennec_bound`): a load begins anew, so what a heavy statement left
the memory grown to, or in pieces, says nothing of it. Asked as one free piece of
8 MiB, a database of 10 MB refused every small write after one statement that
wrote 20 000 rows again, until it was opened again. A load is asked at each record as well
(`room::reads_on`), and refused in words where it has no room. `parity.test.js`
fills 32 MiB seven ways, each opened again from its journal; by script sixteen
shapes were, at 24, 32, 48 and 64 MiB.

What is stored may be far more than what is held of it: a vector written over
stays in the image's graph and in the log after it, its row in the log alone. So an
opening is counted as what is held with the bytes stored in the place of the
records held (`Database::stored_and_held`), lengths the engine keeps already: 1 to
2 % of a small write, 4 to 11 beside 100 collections, compared in turn. Counted by
what is held alone, 3 000 rows of 768 dimensions written over 10 750 times, opened
again at each refusal, came to 42 MB stored that 64 MiB no longer opened, each write
answered 200. Held against the height of each opening, over vectors, text, integers,
five indexes and kilobyte rows, that sum was from 3 MB under it to 7 over, and the
least memory that opened them 7 to 7.6 MB past the height, inside the 8 MiB. It
holds because an opening makes nothing beside itself: a graph's vectors are read a
row at a time (`room::links`), where a list of them all was 9.2 MB of 61.

*Ids far apart*, a clock's or a random number's, given by whoever writes the rows,
lie in a map and not in the array: 25 bytes a place, and it doubles in one piece.
Doubled unasked it stopped a module of 24 MiB at 229 000 rows of an integer and one
of 64 at 458 000, at the same `insert` after each opening, where as many whose ids
are handed out are refused. Asked for alone, 64 MiB took 837 634 rows, each answered
200, and their map stopped the module that opened them: the smaller ones it had
doubled through lay in pieces behind it, its own size again. So the map is asked for
before the first row of a statement is written (`Store::room_for`), with what an
opening takes to double it so (`apart_holds`), and as a block lands its whole size is
counted again (`lists_again`). 24 and 32 MiB take 225 847 such rows of an integer
now, 48 and 64 take 451 694, a 507 past them, and each opens again; by script eight
schemas of them did at 24, 32, 48 and 64 MiB, and so did 90 loads of 15 000 to
230 000 of them beside rows of five other kinds, from their journal and from an
image. An index of words keeps its texts' lengths by id in another map, which an
opening does not make, asked for as the words are (`TextIndex::insert`). And a read
that walks such ids puts them in order first, in pieces where the memory has no list
of them all beside its own (`IdIndex::in_pieces`): full, `get t count` stopped a
module of 451 000 rows.

A map keeps its size when a row leaves it, and is counted whole all the same. Without
the places no row is in, 64 MiB took 1 064 000 rows whose ids are handed out beside
58 000 of these, and their journal did not open again in it. What that costs is the
room a delete would make. Three tables that filled 32 MiB had 60 000 of their rows
deleted by ten thousands. One of 225 847 rows with a `@hash` field took a hundred
more after the first ten thousand and none after the rest; one of 202 000 with a
`@text` field and one of 114 000 with vectors took none; and each refused a `compact`.
Opened again, each takes rows, and the one with vectors a `compact`. A graph's map of
its nodes alone is counted without those places (`store::map_again`): with them,
60 000 of 71 000 rows with vectors deleted made room for no write in 24 MiB.

*And there is a way back.* A database refused is given room by a `del` and a
`compact`, so a compact is made in the room there is (`room::room_in_place`): the
graphs it builds again are let go of before the live records are copied and the
graphs built, and where that is not enough so are the indexes a read builds again.
With the old graph standing until the new was whole, 18 000 rows of 128 dimensions
written over were refused a compact, and one after a `del` of 75 000 of 300 000 rows
of an integer stopped the module. Rows of a kilobyte have nothing to let go of:
10 000 written over until 52 MB were stored are refused a compact, after a `del` of
half too, and only a new image, without the dead rows, gives the room back, which
`maintain` takes long before. A graph the memory cannot build again after all stops
the module, and its host opens the database as it is stored, the compact not made:
to answer without its vectors would be to answer wrongly. An image with no room for
a graph's record is whole without it, the graph built at the next opening.

*What is stored can be searched.* A text's words are read off its rows by the first
search after an opening, and take several times what the text does: a table of sixty
words a row, never searched, stopped the module at its first `match` at 27 000 rows.
So a block that adds asks whether the words would fit (`Database::readable`), by the
most they come to: 8 times the rows' bytes, 18 where no space parts them, as often
again for each prefix. Where that does not fit they are built, at the write, and
counted as held from then on: one write after an opening takes what the first search
would have, 1.3 s at 10 MB of text, 0.2 to 0.5 for shorter ones, and a write whose
words have no room is refused, 507. An object's table of words grows by a quarter,
asked first, where the page's doubles. Filled to 10 MB, or to where they were
refused, with sentences, names, words of their own, prefixes, Chinese and long
texts, each was searched, opened again and searched.

*And read by each of its keys.* An opening builds no index of keys either, nor does
a `put` after it, so an object asleep between its writes counted them as nothing:
with two `@hash` fields and a `@sorted` one it took 565 000 rows, each answered 200,
where one awake was refused at 229 000, and from then on every `get`, `set` and `del`
by a key was a 507, opened again or compacted. The same ask counts them
(`Collection::unread_keys`): a table's places and 64 bytes a row, an ordered index's
entries, and the texts among the keys; and beside them what the largest makes on its
way and 16 bytes a row for the pieces an opening leaves, built or not, since the next
opening builds them again. An ordered index reads its rows one at a time here
(`sorted_of`) and a table is made whole (`hash_of`), where the list of every row's
value, 40 bytes a row in one piece, and the halves a table doubled through had no
room beside two tables that did. Asleep or awake, that table is refused at 229 000
rows now. By script eighteen schemas were filled at 24, 32, 40 and 64 MiB, awake and
opened again every few writes, to the last row there was room for, and read just
opened by each index in either order. Short of the end the ask builds nothing: over
8.8 MB of rows under four indexes the first insert after an opening took 33 ms, its
`@unique` table's, where it had taken 45, and those after it 23 us and 22 before.

A `@unique` table is built by the first write that asks it for a clash, and now
before the write asks for room (`room::uniques`): full to its last place near the
memory's end, it doubled at the first key and stopped the module at the same `put`
after each opening. The lists of an `@inverted` field's dimensions, one each, are asked for
too (`room::dimensions`).

A read met the end more often than a write. Each block that adds asks before it
grows, while a read held what it made of its rows unasked: 65 798 orders, each
with its shop's 1 000 items, copied the items for every order until the module
stopped, under 64 MiB and under 96, and any caller who reads could send it. In
this module a read asks as well (`room::holds_more`): what it examines, then
each row, group or value it keeps, refused, 507, once the 4 MiB were given up;
and what it makes at once before it is made -- a collection's ids, the keys of
an order, the places it sorts, a facet's values, a group's folds, the list an `in` holds
and the keys it is looked up by, a key's ids and the lists of the body itself
(`room::holding`, `ordering`, `counts`, `ids_of`, `one_more`,
`Folding::fold_all`). One refusal may leave the module *short*, no 4 MiB of it in
one piece to hold aside again: the next read then had nothing to be refused from,
and stopped at its first text. Short, it is asked for 64 KiB in one piece before
each row, a delete too (`takes_away`). `parity.test.js` fills modules of 24 MiB
until they refuse and asks eleven statements of each in turn, none of which may
stop it; without these asks they did.

What a schema or a text of many definitions is read into asked nothing either:
its collections, a collection's fields and a text's statements are lists that
double past 4 MiB at some thousands of entries, and the collections themselves
were made one after the other until their block landed. Which requests stopped
the module went by how full it was: 12 000 collections did over 2 MB of rows
and were refused over none and over 4; in the next build they did over 5 to 7.
Each list is asked at each entry now (`one_more`, in `declared.rs` and the
parser), and each collection as a document is (`room_for`,
`Names::holds_one_more`, in the page's module too). Ten such requests over
twelve fills of 24 MiB: 12 of the 120 stopped the module (December 2026), and
none does.

*A long body's values are asked for as often as its statement copies them*, before
it runs (`Asked::copies`), where those copies come to more than the 3 MiB the
reserve holds: a value takes 16 bytes, eight times a body of `1,1,1`, and each copy
is made whole with nothing asked between. A call holds three, an argument as its
kind reads it, bound to its name, and as its field keeps it. Another statement says
how many it holds (`engine::copies`): one for each time it names the value, one more
as a field's kind reads it, a third in a `set` for the record beside the row's own,
and none of the list of an `in`, which is looked up where it lies. Unasked, one
`call` of 985 KB stopped a module filled to anything from 55 to 97 %; asked for
three whatever the statement was, a `del` by 70 000 keys was refused in a full one,
whose way back it is. Now 32 and 64 MiB filled to their last row run it. By script
twelve statements each carried a list of 985 KB, of `1`, of `1.5`, of `""` and of ints
of 18 digits, over 60 000 rows in every memory a quarter of a MiB apart from 24 to
64: each was answered or refused, but for one below. The asking is 1 to 3 % of a long
write and nothing of an `in`.

*So is what a batch's lists are told apart with*, where a line of it holds a value to
spare: a table as long as the batch, up to 57 bytes a line in one piece and half as
much beside it as it doubles. Unasked, 29 000 lines of 0.95 MB that a module of 64 MiB
nearly full had read stopped it there, and 39 000 one of 32 with nothing in it.

Each statement alone, over a database of 10 MB opened again from the same
storage and asked three small reads first -- 65 798 orders under five indexes,
one of them of words, and 30 000 items; then 19 094 rows of 128 dimensions --
held to an object's `answer` of 1 MB, `rows` of a million and `data` of 10 MB:

| Statement | 32 MiB | 64 MiB | 96 MiB |
|---|---|---|---|
| a row by its key, 1 000 rows, the newest 50, a count and a sum by customer, 3 items each for 1 000 orders, `in (get ...)` of every id | answered | answered | answered |
| a search for 20, fuzzy or not, 10 000 marked, `in $1` of 100 000 | 507 | answered | answered |
| the first 5 by a text or an expression, a facet by a text, distinct texts counted, one a group | 507 | answered | answered |
| a count by a text no two rows share, the first 5 | 507 | 507 | answered |
| every row, in an order or not | 413 | 413 | 413 |
| every order with its shop's 1 000 items, or as a join | 507 | 507 | 507 |
| the same, the first 200 | 507 | 507 | 413 |
| 20 000 rows put again | 507 | answered | answered |
| 20 000 rows, or 5 000 in a batch, past `data` | 507 | 507 | 507 |
| every row set, a `compact` | 507 | 507 | answered |
| every row deleted, the half, the collection dropped | answered | answered | answered |
| every row deleted, `returning` them | 507 | 507 | answered |
| a `@hash` or a `@sorted` index made, no 8 MiB left beside it at 32 | 507 | answered | answered |
| an `@hnsw` made over the vectors, `int8` | answered | answered | answered |
| an `@hnsw` made over the vectors as they are | 507 | answered | answered |
| a row, a text or a million numbers of some 9 MB | 507 | 507 | 507, answered |

What is refused has written nothing, the next statement is answered, and the
rows are those stored, hashed; so they are, opened again, after a stop. The
indexes of the orders take 35 MiB once read: under 32 the index of words is
never made, and every search is refused. A refusal costs what the statement did
until it, and what takes every row out of the index of words is slow whether it
is refused or not: `set` of every order's text took 17 s of processor to its
refusal under 64 MiB and 11 to its answer under 96, a `del` of them all 10 s
under either, where a `set` of a field with no index took half a second.

A write into a `@text` field asks as its words go in (`Shard::takes`,
`takes_doc`), only where a list is full: the table of words, 4.7 MB at 393 000,
grows in one piece, and the lists of the words every row holds all at one
row. With 262 000 rows of three words, 6.4 MB stored, each insert had stopped the
module, and after each opening the first one did again. A word left out for want
of room refuses its write, whose document leaves the index whole; where putting a
row back, or taking one away, finds no room, the index is let go of and built
again by the next search (`Collection::texts_whole`).

*What still stops it*, met by filling and asking, left as it is. Each took a body
near 1 MB or a memory filled to its last row, most both, and none of them loses
what was answered:

- *A text whose lists are written out in it.* The parser doubles a list as it reads
  it, asked of nothing. 985 KB of `get t where k in ('a', ..)`, `where n in (1.5, ..)`,
  `where id in ($1, $2, ..)`, `select f0, ..`, `order f0, ..`, `facet f0, ..` or
  `get t; get t; ..` stopped a module of 48 MiB with 10 MB of rows, the last one of 64
  as well, a caller's before its 403 too; and over 30 000 rows lists of names stopped
  memories from 30 MiB (`highlight(f0), ..`) to 61 (`facet f0, ..`). As a parameter a
  list is asked for.
- *A plain `match` of very many words*, whose cursors are made unasked: 985 KB of them
  in a module of 24, 32, 48 or 64 MiB filled to its last row, and 60 000, in a caller's
  `call` too, at 24. A `prefix` or a `fuzzy` one is refused.
- *A record near 2 MB*, made three times on its way into the log, over 60 000 rows: a
  list of 985 KB of `1.5` in an `insert .. if absent else set` or a call's `set`, in
  memories from 37.5 to 39.5 MiB, and from 30.75 to 36.75 by the first statement after
  an opening, before the index of its `where` was built. And a call's list read back
  by `returning`, were it for the `id` alone: 985 KB of `""`, `[]` or `{}` at 50 to
  57 MiB, and of `1` in a `set` at 57 to 64. And 985 KB of `1` in a `set .. limit 3`
  after forty bodies as long, by how the heap lay: 3 of 40 modules of 64 MiB.
- *Many rows put back at once* where a table or a graph is full to its last place: a
  `del .. require n` whose count was not met, over 41 250 rows of a graph in 24 MiB, or
  229 376 of a `@unique` field in 64. A `del` that holds is not put back.
- *A `compact` of rows whose ids lie far apart*, some of them deleted: 392 000 left of
  451 694 stopped 60 MiB and 64. Its copy's map doubles between the records copied,
  and found no piece as long.
- *With no limit on `rows` and `data`*, a text of 985 KB set into every row, at 24 and
  32 MiB, and `k in ('a', ..)` over a million rows at 64.

A module that stopped is dropped with whatever it held: every later call throws,
nothing of it can be stored (`persist` throws too), and the database is opened
again from what was, which holds every write answered before it.

*What it weighs.* 1 370 166 bytes, 599 310 as gzip and 495 827 as brotli,
against 928 665, 387 121 and 319 997 of the page's: named statements, a
request's reading and its answer's writing, and every language's order (159 KB,
which a page fetches as it needs it). An object's memory begins at the 2 MiB its
host makes, the page's at 1.2. Compiled in 1.7 ms and opened in 1.2, the page's
in 1.5 and 0.8, the least of 25 processes in Node 26 on a laptop. Asking a text's
places and an order's kinds is 0.2 to 0.4 us of a request of 4.6 to 7.5, a row by
its key to ten in an order, and 2 of the 57 a batch of ten reads takes.

## Alarms

**An object's alarm keeps its database** (`maintain`, `schedule`, `due`
in `integrations/cloudflare`). A server sweeps `@ttl`, compacts and keeps
its graphs on threads; an object has one alarm, a row written each time
it is set and a wake-up -- a restore, if it was evicted -- each time it
rings. The example set one after every first write and checkpointed past
64 KiB of writes, and nothing deleted a row past its time: read past, kept
for good. `schedule`, after a write, sets the alarm only once something is
due -- a row that will expire, an image owed -- `quiet` (5 s) after the
write at the soonest, leaving one set no later than `every` (60 s) after
that, and asks nothing where one rings that soon (`due` is 8 us a write in
the module, 29 beside 100 000 rows that expire, a put 5); a write that
brings nothing due and every read set none, so an idle object costs
nothing. `maintain` deletes the rows `grace` (60 s, the server's `GRACE`,
so a reaper reading `expired()` as often sees each) past their time,
10 000 a call in statements of 1 000 -- `del c where expired() and f <= $1
order f limit $2`, which walks the `@ttl` index to the batch, so the module
took no export and not a byte (`Database::expired` and `sweep` are native
only): 0.46 ms a batch over 100 000 rows, an alarm's 10 000 holding the
object about 5 ms -- and sets the alarm again at once past the bound;
writes a new image once the writes since reach half the image and 64 KiB,
or half of what storage holds is dead and a mebibyte, which the writes'
size alone does not see (the module's dead record bytes less those it held
as the stored image was taken, `deadAtImage`: an image holds the live
records alone, and every write after lands in both), so an alarm woken to
sweep stores its deletes, one row, and no image -- under a mebibyte an
image of a churning 70 KB was three rows a sweep where the deletes were
one; and sets the alarm for the next row's time and grace, no sooner than
`every` after the sweep, or none, the alarm that rang forgotten either way
(kept, `schedule` took it for one still set and set none again). A failure
to set it -- `getAlarm`, read on every alarm that wakes an evicted object,
or `setAlarm` -- is `maintain`'s `error`, its work stored, never a
rejection: thrown, the example's handler let the database go as for a
storage failure (below). The names its statements write are the lexer's
(`\p{Alphabetic}`, then `\p{N}` too): ASCII alone, a `müşteri` was never
swept. A year past 9999 is written `10000-01-01T00:00:00Z` and one
before year 0 `-001-01-01T00:00:00Z`, four wide with its sign, which
`Date.parse` reads as `NaN`: the alarm was set at `NaN`, and a row of year
-1 past its time passed its whole collection over. Both are read in
ECMAScript's six-digit form; a time past any date JavaScript has is taken
as due now for a row past its time and passed over for a living one. Taken at
a quarter of the image, rewrites of 1 000 128-dim rows a request, a row
each, brought an 11 MB image, 8 rows, every 6; at half, where `persist` folds, the
images are as many as before, and a request folds only past the whole image
once `schedule` ran (`BACKSTOP`), so the alarm takes them and no request
waits. Under `wrangler dev` (rows.mjs, every storage call counted, in ABBA
turns against main): 30 bursts of 20 single-row writes over 10 000 x 128,
a second apart, 600 rows against 651-652; 12 bursts of 500 rows 19 against
100; 20 000 rows past their time deleted in two alarms, a row each. The
module never gives memory back and holds every record version written
since its open (20 000 x 128 restored held 18 MB, 74 after its titles were
set thrice and its vectors once): once its dead record bytes reach half
of what it holds, between 4 and 16 MiB, `maintain` makes sure storage holds
an image without them and answers `reload`, once a database, and the
example restores a new module -- 50 000 x 128, three in five expired, held
42.7 MB through two sweeps, 51.6 at the image the third owed and 19.2
restored (memory.mjs, in Node). Every database the example lets go -- a
reload, writes not stored, a `maintain` that failed -- goes one way
(`#retire`): calls arriving wait while those holding it finish, a write
on its way to storage among them, then it is `release`d -- nothing of it
stored after, resolved once its flush under way has settled -- closed, and
another restored. `release` remembers the database (a `WeakSet`), not only
its state: one never kept, or restored from empty storage, had none to
mark, and a `persist` after made one afresh and wrote an image over the
generation stored; `restore` into a released one is refused, where it
made a state anew. Let go of at once, as the alarm's handler first did when
`maintain` threw with storage sound, it lost answered writes: a request's
flush waited to be durable and another's waited behind it, the next
request restored a second database and wrote id 3, the first then stored
the waiting write as id 3 too, and the next restore read the first's. And
a refused `persist`, `checkpoint` or `maintain` on a failed or released
database answers only once no flush of it is under way, so a caller that
drops it and restores -- the README's alarm, a request's write not stored
-- reads all it stored and is alone: refused at once, it answered while a KV
flush still put its pieces, which would land after that restore. `example.test.js` drives the
example's class in Node over the storage stand-in (`module.registerHooks`
giving it `cloudflare:workers` and the compiled `.wasm`), holding a flush
at `sync` to put the alarm between two requests' writes; it fails on the
code before, and with the wait for the holders taken out. A `compact` in the module rebuilds every
graph holding tombstones and builds its image whole, and gives nothing back.
A restore reads each of its statements to its end: left at the first row,
one held the table and a new image's `DROP TABLE` was refused under
node:sqlite. The first `near` after a restart, a lone write's p50
(2.00-2.07 ms against 1.96-2.35) and a restore's memory moved by noise
alone. `make cloudflare-test` holds the rules to the fakes -- storage
failing after every operation of a sweep's flush and of its image included
-- and the example under `wrangler dev`, on the port it says it bound
(`--port 0`, `Ready on`; dev.mjs, which rows.mjs and coldstart.mjs start
it through too): an idle object setting no alarm, 350 rows swept over four
alarms and kept across a restart, an image by the rule and none without
it, a reload. wrangler is started with no colour and its line read past
the escapes besides -- under FORCE_COLOR the address sat between them,
and the harness waited for good -- a start that ends before the line
fails, and an `after` hook ends any wrangler a test cut short by its
timeout left, which held the test process open.

### What an image is worth

An image was written once the writes since outgrew half of the last, whatever
they cost to read. An object that sleeps between its writes -- after ten
seconds without a request, on Cloudflare -- opens its database for each, and
a database of 10 MB took 5 000 updates of a kilobyte to reach half, read again
at every opening: the reads were four fifths of its bill.

The contract this was written to asks for an image once the rows of writes
cost more to read at one opening than an image to write. A row written costs a
thousand read, so that is 4 000 to 9 000 rows, which half the image mostly
comes before. The openings add up, though: with a write each, they have read
n²/2 rows by the n-th, and the least bill is an image where that is the
image's own price, at n = sqrt(2 x 1000 x P), P its rows, two for its table and
one for the alarm that writes it (`worth`): 89, 110 and 134 rows at 1, 5 and
10 MB. By then an image and the reads cost the same, a tenth of a row written
for each write between them.

What counts is what this object's opening paid (`s.paid`), not what is
stored: awake all day, a database's rows are read by nobody, and an image for
them would stop it for 25 ms a megabyte and save nothing. It needs no count
kept in storage, which would be a row written to save reads. Several writes an
opening bring the image sooner than the least bill asks, by the square root of
their number, for at most 6 % of what the writes cost.

`node rows.mjs prices` runs the library over the stand-in, which counts rows as
workerd does, a month of updates of a kilobyte, in dollars, before and now:

| updates a day | 10 | 100 | 1 000 | 10 000 |
| --- | ---: | ---: | ---: | ---: |
| 1 MB, asleep between them | 0.00045 -> 0.00033 | 0.0045 -> 0.0033 | 0.045 -> 0.033 | 0.447 -> 0.328 |
| 5 MB | 0.00099 -> 0.00033 | 0.0099 -> 0.0033 | 0.099 -> 0.033 | 0.991 -> 0.333 |
| 10 MB | 0.00164 -> 0.00034 | 0.0164 -> 0.0034 | 0.164 -> 0.034 | 1.635 -> 0.339 |
| 1 MB, awake all day | 0.00031 -> 0.00031 | 0.0030 -> 0.0031 | 0.030 -> 0.030 | 0.303 -> 0.303 |
| 10 MB, awake all day | 0.00031 -> 0.00032 | 0.0031 -> 0.0031 | 0.030 -> 0.030 | 0.301 -> 0.301 |

The updates' own rows are 0.0003, 0.003, 0.03 and 0.30 of each. The images are
2.3 to 3.3 a month at 10 updates a day and 75 to 108 a day at 10 000, which stop
a database of 1 MB for 3 s of the day and one of 10 for 19, in the alarm; awake
all day and opened once each morning, one a day at most is owed so.

A vector written after the image is linked into its graph again at each
opening, 0.5 to 0.7 ms of 128 dimensions on Cloudflare: 880 added 0.45 s to a
start, 5 500 3.9 and 9 900 6.9, in 6, 28 and 51 rows, which a rule counting rows
never saw. The object's memory for that long, at $12.50 a million GB-seconds,
costs about a row read, and a vector counts for one. How many an opening
linked is the difference from the image's graphs, or, for vectors written over
ones there, how many documents of the collection the writes' bytes could be;
those linked since it opened count too, as the next opening would link them.

An index made over rows already there is worse: no graph of it is stored, so
every opening links every vector, 4.3 s for 10 000 and 16 for 20 000 on
Cloudflare, 0.3 once an image was written. The flush that makes one (`folds`,
by the record among its writes) is an image, whoever keeps the object's
alarm: one reset before it rang would take as long to find out.

Where an image is owed for its price alone, it waits until `every` (60 s) after
the last, and one the module refuses is asked for again only by the next
opening. An object calls `schedule` once after `restore` for all this: one
only read never flushes, and paid for its writes at every opening for good.

### A graph worn by rewrites

A vector written over stays in its index's graph, retired, and an image holds
the graph with it ([hnsw.md](hnsw.md#worn-graphs)). A server builds such a
graph again on a thread, the browser module at a `compact` alone, and nothing
in an object ever asked for one. 10 000 vectors of 128 dimensions, 4 000 of
them written over before each new image and opening, in Node: the image grew
from 6 MB to 24.5 after 32 000, the module opened from it from 14.5 to 54, and
it held 112 as an image was made. The reload `maintain` asks for gives back
dead records, not these.

So `maintain` compacts a collection whose graph holds three quarters as many
retired vectors as live, a thousand at least, and asks for a reload: 57 to 61
MB at most, 14.5 after. A graph is judged as an image is taken, and built again
once that image is stored, never because an opening found it worn: an object
cut off as it links -- an alarm has 30 s of CPU -- is opened from an image that
owes nothing, and tries again only at its next. It links every live vector at
once, no more than a third more of them than were written over, and the object
answers nothing meanwhile, 4.3 s for 10 000 of 128 dimensions by the test
night's index of as many. By CPU time in Node, 5 000 of 768 take as long as
10 000 of 128 and 3 000 of 1 536 the same, so `rebuild` counts a vector for
(512 + its dimensions) / 640, and stops at 12 000. The arena's bytes over a
vector's give the number retired (`stats()`), but by `quant=bit`, whose graph
is left as it is.

Judged at half as many instead, the peaks were 62 and 58 MB for the same, 84
for 76 at 3 000 of 768, and 106 for 122 at 5 000 of 768, with twice the pauses.
Compacting without the image before it came to 108 MB for 106 at 5 000 of 768,
as the image leaves the room the new graph takes.

### What an object holds

The docs said about 60 000 rows of 128 dimensions an object, or 12 000 of 768,
from what the module held in Node once written, 97 and 102 MB. Cloudflare
refuted it on 24 December. Objects of one class share an isolate, 2.4 on
average of 1 000 awake and nine at most, 7.6 and 24 of 4 000, and where it
overflows every database in it is opened again. And a database is written
over, not only written: 20 000 rows of 128 came to 138 MB of module in four
minutes of updates, 60 000 of a kilobyte to 156, and 30 000 of a kilobyte, 31
MB stored, to 91. Isolates past 128 MB answered on, so the limit is not
sharp, and nothing may be planned past it.

The bench misled as well. Its generator multiplied past 2^53 and went round
after 14 470 numbers, so its 10 000 vectors, and its 50 000, were 5 265, and
the index keeps a vector written again once
([hnsw.md](hnsw.md)): figures of memory.mjs above this section are of those.
It wrote 1 000 rows a request, which for 768 dimensions are 9 MB of JSON the
module holds beside the rows. `held` draws every vector anew and writes 100 a
request, then opens the database again and writes every row over, 50 a request
and one a quarter of a second by the object's clock, an alarm rung whenever
it is due. In MB:

| rows | the image | restored | written | then a checkpoint | written over once, the most |
| --- | ---: | ---: | ---: | ---: | ---: |
| 10 000 x 128 | 6 | 14 | 31 | 33 | 46 |
| 20 000 x 128 | 12 | 32 | 43 | 55 | 83 |
| 30 000 x 128 | 18 | 44 | 55 | 73 |  |
| 50 000 x 128 | 30 | 70 | 113 | 113 |  |
| 60 000 x 128 | 36 | 83 | 113 | 134 |  |
| 3 000 x 768 | 9 | 25 | 39 | 43 | 86 |
| 5 000 x 768 | 16 | 37 | 54 | 63 | 103 |
| 10 000 x 768 | 32 | 70 | 107 | 111 | 187 |
| 12 000 x 768 | 38 | 83 | 107 | 134 | 208 |
| 10 000 of a kilobyte | 10 | 16 | 32 | 32 | 38 |
| 30 000 of a kilobyte | 30 | 37 | 58 | 77 | 90 |
| 60 000 of an application's, four indexes | 6 | 19 | 34 | 39 | 48 |

So the docs say 10 MB: 10 000 of 128, whose most over 20 000 updates is 57 to
61 MB, 3 000 of 768, 76 to 86, and 60 000 of an application's rows. That
leaves room for a neighbour, for the JavaScript and for an answer, which the
module makes whole: a table of 20 MB read by one statement took it from 28 to
118 MB. Most of what an image adds to vectors is their graph's record, made
whole with the retired ones in it. Past 20 000 vectors the last column is not
taken: a graph of more than 12 000, or 6 000 of 768, is not built again by
itself, and grows with every vector written over. The application's text draws
on twenty words; one of 5 000 opened at 38 MB with its indexes read for 30.

## A database behind HTTP

**An object says what became of each request.** `FennecObject` and `front`
(`integrations/cloudflare/object.js` and `front.js`, what both say in
`answers.js`) make a Durable Object a whole database behind HTTP, at the path
a tenant node serves one, `/t/<name>/...`. The module answers a request's body
whole (`fennec_request`), as `fennec-server` answers it; the object holds the
database and stores what was written; the Worker in front checks who asks and
finds the object. What is left to get wrong is what a client is told, and
each of these was met first, or found by a test, before it was a rule.

*A 503 over a write that was kept.* Every official client sends a request
again on a 503 naming a wait, a write with no key among them
([below](#retries)). The Worker this one began as answered 503 wherever a
stub threw: of 52 writes refused as their object was killed on Cloudflare, 32
had been stored, and each would have been made a second time. So `later` (503)
is said only where nothing of the request was kept -- the database did not
open, the flush failed before its commit or was rolled back, the request
waited behind one that did, the runtime never delivered it -- and anything
else is `unknown`: a 500 with `outcome: "unknown"`, as a server answers a write
whose fsync failed, which nothing sends again by itself. `persist` rejects
alike either way, so the library marks an error of the `sync` after a commit,
and of whatever waited on it (`past`, `outcome: 'unknown'`), as the HTTP
clients' errors are marked: past the commit the rows may be there. The object
marked them itself at first, by a storage of its own around the real one, and
missed two paths: a module that stopped between the commit and the answer, and
`takeFrom`, whose image was in and whose caller was told to send the copy
again. A read
behind such a flush is a 503 all the same, having made nothing, and so is a
write behind it, which the library never wrote; but a key sent again while its
first try is in that flush is answered with the first try's fate, `unknown`:
its error comes as the library's own, the storage's its `cause`, and read as
a failure of its own it was told nothing had been kept.

*What a stub throws* says only that no answer came. `.overloaded` proves
nothing: Cloudflare sets it on an object reset for its CPU time as well, whose
request ran. Two messages do say that a request was never handed over
(`UNDELIVERED`), and are read by their words; the runtime sends an undelivered
call again by itself for up to 10 s, but only where it holds the body, so
`front` hands it whole, never as a stream, and reads the object's answer whole
too, since one cut after its head would reach a client as a success. `front`
sends again, to a new stub, what may run twice: a write under a key and a
request that only reads, three times in all, 150 and 600 ms apart. Which texts
read is told by the first word, as the parser tells it (`READS`; `explain`
takes a read alone), and a `call` is not among them, but where the request is a
poll (`If-None-Match`), which the object refuses if what it names writes. One
reset for having taken 30 s of CPU goes once: it would take them again.

*Two requests between two awaits.* A Durable Object takes the next request in
while one waits, so three rules keep them apart. A request runs on the module,
and what it wrote is drained, in one task (`#run`): drained a task later, the
first of two writes took the second's along in its flush, and where that flush
failed past its commit the second was a 503 though it was stored, for its
client to make twice. A database is found open, held and handed to a request in one task too
(`#with`): given back to the caller first, a trap came in between, and the
requests beside it each ran on a module that had stopped, told that they had
stopped it. And a database let go of (`#retire`) -- its writes not stored, its
module stopped or worn -- is closed once its holders are done and its flushes
settled, and the next opened after that: opened beside it, the next read
storage before the last had written, and gave a write the id of one already
answered. An opening runs in `blockConcurrencyWhile`, its failure carried out
of the callback: thrown in there, it resets the object, and the requests
waiting are told nothing.

*A name is a URL's.* A read of a name spelt wrong made an object whose first
`persist` stored an image, three rows and a table for good; a database nobody
wrote to stores nothing (`empty`).

*The alarm* is set after a write (`schedule`), in `waitUntil`, the answer not
waiting for it, and at the first request of a database opened again: one only
read since has an image owed that no write sees to, or lost its alarm to a
reset. Not as it opens: an alarm that woke the object reads none set
(`getAlarm` answers null while it rings), and another was set beside it for
the work it was about to do.

*What an object does not do* it refuses in words: a server's other paths with
501 rather than 404, which a client of the REST paths reads as a row that is
not there, and every `Fennec-*` and conditional header. Passed over, a
`Fennec-Wait` came back at once as if there were nothing to take, and a write
sent as conditional was made as one that is not. An object gives no `ETag` and
no `Fennec-History`, so a poll always runs, and a client has nothing to hand
back as another's position. The serverless page lists what is refused, and what
to do in its place.

*Over its binding* a Worker asks an object with no `front` between, by the
official client whose `fetch` is a stub's, a new one each time
(`example-object/binding.js`). What goes again is then the client's rule alone
([below](#retries)), and it knows a read by its builder where `front` knows one by
its text's first word: `run('get ..')` is sent once, whatever its caller says of
it. Of an object that was reset it throws what the stub threw, with no status and
no outcome: an object calls a write `unknown` itself where its storage failed past
the commit, but one that is gone says nothing, and only `front` says it in its
place. So the README tells whoever catches such an error that the request may have
run. `object.worker.test.js` resets the object under each first try of the README's
own example, and `object.test.js` has the storage fail under the client.

*A memory its database outgrew.* A write is held to what opens again in the
memory it was written in (`opens_again`), the bytes stored among it. While only
what is held was counted, 3 000 vectors of 768 dimensions, written over by
fifties for four days, were 31.5 MB of rows which 64 MiB refused at every
opening: every request answered 500 for good, a `del` and a `drop` among them.
The rule holds for that one now, which opens in 56 MiB, but it is measured and
not proven, and a database may come larger than its memory by other ways: a
class's `memory` lowered. So one refused is opened in 112 MiB
(`#restored`, `ROOM`) and there compacted, stored and opened again. The module is
told both (`fennec_bound`): a write is held to the memory the database is to open
in, a read and a compact to the one it is in. Told its own alone, the module
refused the compact it was opened there for. 112 leaves an isolate's 128 MB some
10 for the code, the glue and two rows on their way: 3 000 vectors of 768
dimensions in 60 MB of rows took 94 MiB to be compacted, 18 000 of 128 took 107. It has not been run on Cloudflare, where the memory refused has
to be given back before the larger is filled.

An event has 30 s of CPU, and a compact cut off would be begun again by every
request. What each linking takes is reckoned first, 0.7 ms a vector of 128
dimensions as measured there; past 20 s of it (`SPEND`) the image is stored
with its graphs, which the next opening then need not link, the request is
answered from the larger memory and the alarm compacts. An alarm that woke the object
opened it twice in its own event, so it compacts in the next, set for at once
(`#maintained`). A row in a table of its
own (`fennec:short`) holds how many bytes were refused, so the next opening does
not try the small memory again, and how often a compact of them was begun and when:
cut off -- by its time, a deploy, a neighbour -- it is begun again an hour after the
last, by the alarm or an opening, four times in all (`TRIES`, `PAUSE`); other bytes
are tried anew. Begun once for good, a database of 16.9 MB that compacts to 6.6 took
no more writes. The net sets its alarm through the library's record of it
(`alarmBy`) and asks what is due once it is done: set over it, the alarm for rows
past their `@ttl` was lost until the next request. What is alive may be more than the
memory holds: the object goes on in the larger one, its writes refused by the
module's bound and what takes away landing, and opens in its own again once
enough is gone. On an M1 beside other work the first took 11 s of CPU, the 18 000
vectors 18 s for the first answer.

`maintain` has the same end earlier: an image due that the module has no room for
(`refused`) is made in the larger memory by the alarm, before an opening fails.
Asked for a reload instead, the database opened again with all it had held, and
the next request's alarm asked again.

*Who may ask.* `front` compares the SHA-256 digests of the two tokens to
their ends, and takes one under 32 bytes, a server's least past loopback, for
none. A user's claims go on in a header of the Worker's own (`Fennec-Claims`),
refused where a client sends it. They only take away: a caller with claims may
call named statements and nothing else. It may call every one: an object has no
policy, so a statement that reads no claim answers every user alike, which the
page says in bold. The engine refuses to define a write that reads none unless
it says it is `public`; a read it takes.

*The limits* are for a database of 10 MB. An object answers one request at a
time, so `rows` is how long the others wait: a million examined were 0.26 to
0.28 s of CPU counted by a number, 0.35 ordered by a field with no index, 0.46
grouped and 0.59 by words inside a text (60 000 rows of 63 bytes, the median of
seven, Node on an M1), and 10 MB is 158 000 such rows. `memory` is half an
isolate, which objects of one class share and are all reset past. An opening is
the module, 0.3 ms of CPU once compiled, and the restore: 3 ms of CPU at 1 MB,
11 at 5 and 22 at 10, 175 500 rows of 57 bytes, and 1 to 4 more with 200
single-row writes after the image (the median of nine, over node:sqlite).

*Which 507* a program tells by one name. `data` and the keys' shares are `quota:
"bytes"`, in the body and in `Fennec-Quota`, as a tenant's quota is; the module's
memory is a 507 with neither, as a server's is past `--max-memory`, and without
the kind a `/batch` says before other words (`stopped_as`): `quota: the module's
memory ..` named one where there is none. No name was made up for it: a quota's is
for good ([compatibility.md](compatibility.md)), and a server has none to go by.
`object.test.js` brings each about, the shares of the keys among them.

*How it is held.* `object.test.js` runs the class in Node over a stand-in for
the runtime (`actors.js`): instances, an output gate, a reset that keeps what
was not confirmed or loses it, an alarm tried again, storage that fails at a
commit, a sync or a read. A test sends 90 requests to it and to a real
`fennec-server`, and compares every status, body and header but the history and
the tag, of which an object gives none. By seed (`SEEDS=`, `SEED=`), clients
unchanged write through `front` while all of that happens at once, and at the
end each write answered as made is there once, each refused as not made is not,
and each unknown one is there once or not at all: 3 000 seeds were 112 955,
698 and 8 861 writes over 6 581 resets and 35 745 openings. The module stops before
or after any export it is asked by, 5 037 times there, refuses an image and
takes copies in: stopped at a request alone, as it was at first, the seeds passed with
a write past its commit answered 503, and with a copy so answered. Seed 5120 made
one twice, by the simulation's own doing: it rang the alarm set for the day a
key is kept between two tries of one request, which are 150 ms apart, so no day
passes there now over a keyed write still out. Each rule here was then broken
in a scratch copy, one at a time, and a test failed for every one but `release`
before the close, which is the library's way of letting go and nothing a test
can tell here: every holder's flush has settled by then.
`object.worker.test.js` runs both under
`wrangler dev`: the JavaScript and the Python client, unchanged, answered call
by call as by a server; the object reset by `ctx.abort` as its answer was to go
and as its write was handed over; 480 writes by eight writers through resets
and clients that left. What neither has is a machine of Cloudflare's going:
`ctx.abort` stands for it.

## Live queries

**A live query learns what a write changed from the change ring.**
`Fennec.live` and `FennecSync.live` share one `Lives` (`web/fennec.js`): a
query's rows now, and again once a collection it reads is written --
`Query.reads` names them, each `lookup`'s and inner `in` query's too, `null`
for a `raw` holding a `get`, and a text names them with `{collections}` or
runs after every write. Which collections were written is
`fennec_changes(since)`, `Database::changed_collections_since`: a block's
writes reach the ring as it lands, so one put back names nothing, a schema
change names its collection, and a drop answers `None` -- everything --
since a dropped collection has no name left (a name kept for each would be
kept for good). A statement's answer does not carry it: asked once in a
microtask after the task that wrote (a replica: at the next frame, a seed
landing in chunks), it costs a write nothing -- a write no live query reads
about 2 us in Node, the module 33 bytes, `make wasm-speed`'s `put` as it
was. A `load` (`restore`, `openFile`) runs every live query, since the
image's counter may be the cursor's. The client grew 1.9 KB gzip.

## The server's rows

Not an invariant, but what a change to how a replica writes rows keeps: a
sync's replica writes the rows its streams hand it -- a seed's, a change's,
and its own rows again when the server's schema changed (`#puts` in
`web/fennec.js`) -- as `put <c> $1`, a chunk of the rows the one parameter,
where it wrote the builder's `insert`, a text of `{f: $n, ...}` documents, a
parameter a value. Both are `put`, which writes over a held id -- the
builder's `.insert()` sends `put` -- so a row that stayed keeps its vector's
node, and what `#reconcile` and `#deleteLocal` do before the write, taking
out the temporary rows a key matched and the ids a seed lacks, is as it was;
a replica's collection declares a `@unique` field `@hash` either way
(`schemaDDL`). The module reads a parameter's documents as a body's
(`Database::document_of`): each member through `doc_field`, made its
field's type by `set_field`, as `build_docs` makes a literal document's, and
a list of numbers below the top of a parameter as written (`json::parse_value_at`),
so the rows and the refusals are the same. `web/fennec.test.js` writes the
rows a stream's text parses to both ways -- a whole number past 2^53, a json
field's numbers and a wide one in it, a time, a point, a sparse vector, an
`[int]` holding 16777217, a `[float]` holding 0.1, bytes, a vector holding
`-0` and a subnormal, nulls, a field left out, `@unique`, `@hnsw` -- holds
the two images to the byte, and the refusals of a held unique value, a
vector of another dimension, an int past 64 bits, a field not there and a
byte past 255 to their words.

<a id="every-digit"></a>**A replica holds every digit of its server's ints.**
`JSON.parse` keeps the nearest a double is of an int past 2^53, and the module
read that, so a replica held 9007199254740992 where its server held
9007199254740993: a filter by the BigInt found the row on the server and not
here, and an update by it changed the server's row and answered 0. An int
within 512 of an int64's end rounds to 2^63 or -2^63, whose shortest digits are
past an int64: the replica's own field refused the row, and its stream ended at
it and opened again at each backoff for good. So a part of a seed, or a change,
one of whose rows holds a number from 2^53 on is read a second time for the
module (`exactly`): each int of 16 digits or more, where a value stands in the
text, is marked as a text of its digits behind half a surrogate pair, which no
UTF-8 holds and so no text of a server's, the text is parsed, and the run that
writes the rows takes the marks off their JSON (`EXACT`), a space ahead of it
telling the module that every int is written in full; a vector beside them goes
apart as before. Where a row's own text holds such digits between commas or
brackets, as one holding JSON does, the mark's quote ends that text and the
parse fails, always; the texts are then passed over one by one. All else in the
page reads the rows `JSON.parse` made, by whose numbers a replica finds its
own: an id past 2^53 is still the number it rounds to, in every digit of that
number, one past an int64 the end itself.

<a id="rounded-ids"></a>**No write goes by a rounded id.** The number a row
shows for an id past 2^53 is its neighbours' too. With rows under 2^60 and
2^60 + 1, as a table has them whose first row came with such an id, each later
one the highest and one more, the page held the second alone, under the number
2^60, and its `where('id', row.id).delete()` deleted the first on the server; a
`put` of the row read wrote over it. So the builder's texts refuse a `Number`
from 2^53 on where a write names an `id`: any condition on it, `!=` and a range
too, and a document's (`exactId`). Over HTTP the same number came from the same
rounding, so both clients refuse it, and the studio, whose grid also goes by
offsets past such a row. A read by it goes as it did, and so does a statement
the app wrote itself. What the replica writes of its own accord, by the numbers
it keeps its rows' ids as, is not asked (`own`).

Two ids that round alike are still one row in the page. `#landParts` counts the
rows a seed brought against the ids it held, which costs a comparison a part,
and `onError` is told once how many are missing. A change that brings one such
row over another is not told of: the replica keeps no digits of an id, and
asking by the shape's key whether the row held is the same one would take a row
whose key was edited for another. Keeping the ids apart -- a `BigInt` in every
set, step and record that holds one -- is left for a 1.x release, which the
frozen API allows: what a row shows stays the number.

*What writes rows it read back does so by their text.* What a refused write
puts back, what a second refusal leaves for the write behind it (`#rebase`),
the rows kept while a collection is made again and the parts a new tab is
handed were read out of the module and written as JavaScript held them. Each
goes by the text the module answered (`TEXT`): rounded there, a refused
write left its rows with other digits than the server's until their next
change. A change relayed to another tab carries its text beside its rows,
which a tab of an earlier release reads as it did.

*What it costs.* Only the ids and the fields that hold ints are looked at
(`longIn`), the id by its name: read with the others by a computed one, it made
the look eight times as dear. Counted over a seed of 50 000 rows of a text key,
a text, a time, an int, a float and a bool, kept from a server and replayed
into a replica in Node (`--predictable --single-threaded`, whole process less
the same with an empty seed, medians of seven alternated): 3 639.8 M
instructions before and 3 638.6 M after with no wide int; one in the 50 000
rows +2.4%, its part of the seven read again; one in every row +17.7%; none,
beside a json field of nine values looked through, +2.4%. A seed of 10 000
rows, a vector of 128 dimensions in each: +1.4% with none, less than two runs
differ by, and +29.6% with one in every row, the vectors apart as `f32`s still;
with those sent as JSON beside the marks, as the first form of this did,
+91.1%.

*Weighed.* A reviver, which newer browsers hand each number's source
(`context.source`), reads the same digits: 21 ms a MiB of a seed against 4
marked and parsed, +75.4% on the seed wide in every row, and nothing in a
browser without it. Asked of every text with 16 digits in a row, it was
+11.1% on the seed with no wide int, dates, times in milliseconds and
fractions being such runs or nearly. BigInts in the rows would be written by
an app's own `toJSON`, a text to an int field, and are what a tab of an
earlier release cannot write.

Held by `web/fennec.sync.test.js`, with each way a row reaches a replica, by
a filter with every digit, and an app's `toJSON` given half way.

A collection with a `vector<N>` or `bytes` field keeps the builder's text
(`APART`). The text hands a list of numbers that is a parameter of its own
to the module as `f32`s (`vectorsApart`); inside `$1` a vector is digits the
module reads a number at a time and rounds to an `f32` -- the same `f32`s,
as JavaScript's and Rust's roundings of a double agree -- at a cost: rows of
a 32-dim vector took 1.7x as long that way (a 300 000-row seed's 743 ms ->
1 296), 128-dim 2.4x and 512 bytes a row 1.6x, where 4 and 8 dims went
faster as a parameter and 16 as fast. `[int]` and `[float]` go by the parameter: the text
hands them apart too, but a list of numbers keeps them as written, so the
module makes a marked one the list of its numbers again and asks for an
unmarked one as JSON (`Refused::Exact`), and rows of a 16-element `[int]`
took 2.3x as long by the text, of a `[float]` 2.2x.

A chunk is 500 rows, as the builder's text's was. It bounds what a statement
holds at once, in the page's heap and in the module's memory, which never
shrinks. Of 300 000 rows of a text, a float and a json field, 1 000 a
statement was as fast as 500 and left the module at 38 MB against 29; 2 000
to 10 000 were up to 2.3% slower, and the page's peak 27 to 61 MB higher.

Measured in Node 26 on an M1 at a load of 2 of its 8 cores, a process
a run, the median of three: a seed handed to `sync()` as one event of a
stand-in `fetch`, from the event to `ready()`, `web/fennec.js` of `main`
against the parameter's:

| rows of | 10 000 | 100 000 | 300 000 | peak RSS at 300 000 | the module at 300 000 |
|---|---|---|---|---|---|
| a text, a float and a json field | 46 -> 29 ms | 295 -> 192 | 825 -> 550 | 373 -> 379 MB | 29 -> 29 MB |
| a text, a float, an int, a time, a bool | 59 -> 39 | 400 -> 265 | 1 135 -> 767 | 460 -> 465 | 46 -> 29 |
| a text and a point | 55 -> 27 | 357 -> 163 | 994 -> 468 | 368 -> 379 | 28 -> 29 |
| a text and a 32-dim vector (the text kept) | 58 -> 58 | 390 -> 386 | 1 133 -> 1 122 | 886 -> 886 | 78 -> 78 |

The peak RSS rose 5 to 11 MB at 300 000 rows -- the page's heap, which it
gives back; the module's memory, which it keeps, was within 1 MB of
`main`'s or 17 MB below it -- and went down below that, 217 -> 188 MB and
238 -> 217 at 100 000. The write alone, apart from the event's parse and
the rest of a seed, went 1.7x as fast for the first row type (748 -> 429
ms at 300 000) and 2.6x for points (917 -> 353).

## An insert if absent on a replica

**A replica sends an insert `if absent` as one, a line a document, and
answers how many the server wrote.** `FennecSync` dropped the option: the
line went out a bare `put`, and a lock another held was written over, on the
server and on the device. Now a document whose id, or the shape's key, a row
of the replica holds is passed over there at once, as the server passes over
it. The server passes over more: a row outside the shapes, or made since,
holds an id or a `@unique` value the replica knows nothing of. The row the
replica made for such a document is no row of the server's, so no change
ever tells it so; the write's own answer does, and it is a count. A count of
several documents does not say which, so each goes as a line of its own
(`#applyAbsent`), one `/batch` under one key and one block. A document's
undo step names its line, and a line answered 0 has its step undone as a
refused write's is, the undos of the writes behind it told
(`#unwritten`, `#rebase`), but where the server sent that id since. The
promise answers how many lines wrote, 0 or 1 for a lock, which its caller
awaits; until then the page shows the row, as it shows any optimistic write.
The lock's name is a `@unique` field, since that is what a server's `if
absent` looks at beside the id: under `@hash`, two replicas each took it.

An answer relayed to a tab that follows carries its body for this. A leader
of 1.0.0-rc.1, whose election this version's tabs share (v0.2.0's has another
name), relays none: the write rejects then, its rows taken back, the stream
bringing those the server holds (`UNSAID`). It answered the replica's own
count, and a lock another held was taken for taken.

The server says as little of a write whose answer passed the 64 KB it keeps,
some 4 400 documents: sent again under its key, the first answer lost, it is
answered with a note in that answer's place
(`{"idempotent":"the first answer was 66023 bytes, more than is kept"}`). Read
as one result without a count, every line of it was taken for written, and a
row the server had passed over stood on the page until a whole seed. The write
rejects, as over a leader that relays no body (`UNKEPT`).

What is written behind such an insert goes to the server as it is written,
and by the row's key only where it names the temporary id
([native-and-sync.md](native-and-sync.md#sync-core)): by the key beside it, a
delete of `owner = 'b'` behind a lock not taken deleted a's. By that id it
still does, the id saying nothing else of the row; the page says to await the
lock first. Weighed and not built: taking the key out of the lines queued
behind an insert that wrote nothing, in both runners, a leader rewriting its
followers' stored texts for it, for the one write that is left.

`require n` beside several documents would be asked of each line, so it is
all of them or 0, and refused otherwise. A document naming neither its id
nor the shape's key waits for the server, as every insert does.
`integrations/sync-scenarios.json` holds both runners to it: the option
sent, a held row passed over, a `require` unmet here and there, and what the
server alone passed over taken back, of one document and of several. They
differ in what the caller is told. The native core's write answers at once,
so its count is the replica's ([native-and-sync.md](native-and-sync.md#sync-core)),
where a page's promise waits for the server's. Weighed: refusing the option
on a replica, one line that a 1.x could have lifted. But the docs teach the
option for a lock, the types give it on a replica's builder, and `insertNew`
in its place answers a held row with an error to catch where this answers 0.

## A write the server wrote fewer rows of

**A write's promise answers the server's count where that is the lesser, the
rows put back.** The rule and the form an undo keeps it in are the native
core's ([native-and-sync.md](native-and-sync.md#unwritten)); `#unwritten` holds
both it and the insert `if absent` above. Before, a page under a
policy that shows every row and lets an account write its own was told 1 of a
delete of another's, and went on without the row. The same of a row whose own
`id` is past 2^53, written by the number it reads as, which the builder refuses
since ([above](#rounded-ids)); by the id's own digits, a `BigInt`, the server's
row is written, and the promise answers the replica's count, 0, the change
coming with the stream. Only the lesser of the two is ever answered: a shape holds a part of
the server's rows, and a count past the replica's says nothing of what the page
shows. `batch` answers its statements, as it did.

The put back is a refused write's (`#undo`, `#rebase`) and is made as one is,
not in a block of its own: `persist` stores a task's writes in one chunk, and
under `openFile` a page that ended between two of them finds the write still
queued, sends it again under its key and is answered the same: the write leaves
the queue last (`#landed`). Taken out before the row its insert had made was
marked answered, it left a page that ended in between a row of no write, there
for good where the shape does not hold it. A tab that
follows is relayed the answer's body and holds its own undo to it; the tab that
leads does so for its own writes alone. Behind a leader of 1.0.0-rc.1, which
relays none, nothing is put back at the answer, as before, and what the stream
did not name goes back as it passes the write (`#dropPassed`).

The rows a landed write changed wait for their stream's word, and the last write
to land waits as it is, its undo and its rows (`#last`), put among the others a
row at a time only once something asks after them (`#untold`). Its own change
mostly comes next, naming the rows as the write had them, and then none ever is.
Put there as it landed, an object a row, a batch of 20 with its answer and its
change cost a warm page 7.6% more instructions than before any was held; now
1.9%.

**A tab that opens is handed the rows as the leader's stream last sent them**
(`#asSent`), not as they stand there: what the leader's writes did, waiting,
landed and untold or of a batch still being made, is undone in a block over the
replica, the rows read in it, and the block let go. Handed as they stood, a
delete the server then refused or filtered away was gone from the new tab for
good, since the write, and so what puts it back, is the leader's alone; and as
every tab hears the answer to a hello, a third tab opening made a second one
wrong that had been right. A tab asks every 400 ms until it has rows, and a
leader busy undoing a long queue for the first ask finds the next ones waiting:
each answered in turn, 1 000 writes of 200 rows stood the leading tab still for
16 s and more. An ask says when it was made, and one from before the shapes it
names were last handed out is passed over (`handed`), those rows being on their
way to every tab: the queue is undone once, 2 to 5 s there. By a clock set back
since no ask is passed over.

**A change is taken in in one task**, its marks and its rows (`#applyChange`):
the rows' statements were awaited one by one and marked as the server's after,
and an answer handled in between put back the rows the change was of, a row it
deleted for good. A row that waits for its collation's data breaks the task all
the same; the change is then taken in again from its start, a write made
meanwhile over its rows marked too. What comes after it waits: in the tab that
leads its stream is read no further, and in one that follows the leader's
messages of a shape are taken in one after another (`relayed`). Taken in as they
came, a newer change of the row landed while the older one waited, which then
wrote its own over it, for good.

**A batch still being made is told as a write waiting is.** `batch` awaits its
function, which may await something of its own: the batch's statements are on
show then and in no queue. What the stream sends of their rows is marked in
their undos (`#heard`), what an undone write leaves of them is a statement of no
line before theirs (`#rebase`), and a seed keeps the rows they made
(`#landParts`). Told of none, the batch refused, or its function thrown out of,
put an older row back over the server's, and a refused insert's row, for good.

## Seeds in parts

**A seed in parts lands in one task.** A seed past a mebibyte comes in
parts ([http.md](http.md#seeds-in-parts)), and the browser's replica holds
them until the last as the text each came as (`#seedPart`), then lands
them in the task the last one came in (`#landParts`): each part parsed in
turn, its rows written 500 a statement as a seed's always were
([The server's rows](#the-servers-rows)), then what the replica holds and
the seed does not deleted, but the rows of writes not yet answered, and
the cursor written. A part held is read by its head alone (`seedHead`), and
only where its text ends as this server's does before the last,
`],"more":true}`; any other is parsed whole, the last among them, which lands
as it was parsed there. Taken for the last by any other end, a part a later
server wrote a member after `more` in landed as the seed: 2 069 rows of
6 000, `ready` and with a cursor. JavaScript runs a task at a time, and nothing is
awaited from the first write to the last, so no read, write or live query
of the page -- each its own task, a live query's run a frame's or a
timer's -- comes between them, and a stream that ends before the last
part leaves the replica as it was: its parts go with it (`#cancel`), and
the stream opened again seeds from its start. A part out of turn ends the
stream, as natively. `FennecHttp.subscribe` hands each part as it came
(`part`, `more`), and `live` runs its query once the last came.

The parts wait in the page, not in the module: the module's memory is the
replica's and never shrinks ([browser-module.md](browser-module.md#chunked-memory)),
and a part written into the replica would go through `persist`'s journal
only to be deleted. Nor in IndexedDB: its reads are awaited, and the
landing, which may await nothing, would read every part back first --
the seed whole in the page again. So the page holds the seed's text till
it lands, 46.7 MB for 300 000 rows of 155 bytes, and gives it back to the
collector after; what it no longer holds is the seed parsed whole, which
was most of its peak.

Not one block either, though a block would make the landing one record:
a block keeps every write it makes until it lands -- its frames, doubling
as they grow, and an undo a write -- in the module's memory, which never
gives them back. Landed in one block, a 300 000-row seed left the module at
168.9 MB against 68.7 without one, and a 5 000-row seed of one part at 5.0
against 3.8. Without it, a replica in a file (`openFile`), which flushes
each statement as it lands, keeps the first writes of a landing a page
ended half way through. So there the landing writes the shape's row first,
its cursor `LANDING` (-1, no change of the server's), and its last write
puts the seed's change there: a replica opened with `LANDING` in a shape's
row deletes the shape's rows but those of writes not yet answered before
anything reads them, and seeds it again whole (`start`, `#emptyShape`).
Elsewhere no mark is written: `persist` drains what a task wrote after it,
into one chunk stored in one transaction, so a landing reaches IndexedDB
whole or not at all, and the mark's write -- a statement the module had
not compiled yet at the first seed -- took 1.2 ms of a 5 000-row seed's
28. A statement refused half way -- a value a `@unique` field of the
replica's holds -- empties the shape at once, before the error ends the
stream. Whether a collection is collated is noted with its schema
(`collatedIn`), not asked of `describe()` at each seed, which took
0.3 ms of the same seed.

A collated field's statement is refused where the module lacks the
collation data its text needs, and that data is fetched, which is awaited.
So a seed of several parts into a collection with a collated field fetches
every chunk first (`collation('all')`, 190 KB once); a seed of one part
there lands in a block (`#landSeed`), put back whole where a statement is
refused, the chunks it named fetched and the seed landed again, as it did
-- only what it names. A module built without the schema check has no
`describe()` to name a collated field by (`#described`); a statement
refused half way there empties the shape, as a refused one does, and the
chunks it named fetched, the seed lands again. The leader tab hands each part to the others as it
came (`{t: 'seed', data}`), and a tab that missed one waits for the seed
begun again; a new tab is handed what the leader holds as a seed in parts
of 2 000 rows (`HELLO_ROWS`), posted in one task, so it lands them as one.
It asks for them once it has a collection for them to land in, and names the
shapes it has none of (`{t: 'hello', c}`, `#hello`), every 400 ms until they
came. Asked for as the tab opened, they came before its own `GET
/collections` was answered and told `onError` "not found: collection `tasks`"
in every second tab a page opened; passed over there, as those another tab
asked for are, they were every shape's rows posted to every tab each 400 ms
for as long as one tab had a collection it could not make. A tab of an earlier
release names no shape, and is handed them all.

Measured in Node 26 on an M1 (load under 3), a process a run: a seed of
155-byte rows handed to `sync()` by a stand-in `fetch` -- one event before,
the server's parts after -- from the stream to `ready()`, the module's
memory after and the process's peak from `/usr/bin/time -l`, six runs a
side in ABBA turns:

| seed | time | the module | the page's peak footprint | resident peak |
| --- | ---: | ---: | ---: | ---: |
| 100 000 rows (15 parts) | 310 -> 298 ms | 24.8 -> 24.8 MB | 190.2 -> 127.3 MB | 222.5 -> 164.7 MB |
| 300 000 rows (45 parts) | 882 -> 856 ms | 68.7 -> 68.7 MB | 366.9 -> 260.4 MB | 393.0 -> 293.3 MB |

**A seed the module's memory cannot hold is refused before it lands.**
Past the memory the module refuses a write rather than trap
([browser-module.md](browser-module.md#past-the-memory)), but a landing
refused half way empties its shape and leaves the memory, which never
shrinks, holding the dead rows of the parts that landed. So `#landSeed`
first asks whether the memory can grow by the seed's text's bytes
(`roomIn`: allocated through `fennec_alloc`, which never takes the module's
reserve, a gibibyte a piece, and freed): a row stored, its indexes with
it, holds about as many bytes as its text or more -- 300 000 rows of 155
bytes, 46.7 MB of text, held 68.7 MB -- so a seed the memory cannot grow
that far is past it. Refused so, `onError` is handed an error naming the
seed's size and the module's memory, and the replica keeps its rows, its
cursor and its writes not yet answered. One that passes and still runs out is refused by
the module at the statement that ran out, and its shape emptied, as any
statement refused half way empties it. Under a memory capped at 32 MiB,
`web/fennec.sync.test.js` holds both: 45.4 MiB of rows refused before any
lands, and 40 000 rows of a 256-dim vector -- 20 MiB of text, 40 of `f32`s
-- refused as they land, the shape emptied. The pages the ask grows stay
for the seed: from `sync()` to `ready()`, 300 000 rows of 170 bytes left
main's module at 75.8 MiB asked so against 84.4 not asked.

A stream refused for the memory -- the seed's refusal or the module's,
`pastMemory` -- opens again at `setOnline(true)` alone: waiting makes no
room, and each try fetched the whole shape again, once a second where it
connected first (`attempt` is 0 again at every connect), 45 MiB a second
in the test before it waited.

## Retries

**A client sends a request again only where it cannot have run or may run
twice, and bounds every request in time.** `FennecHttp` (`web/http.js`,
`#ask`) and Python's `Client` and `AsyncClient`
(`integrations/python/fennecdb/__init__.py`, `_send` and `_post`) keep
the rule the router keeps toward its nodes
([router.md](router.md#pooled-connections)), which is Go `net/http`'s.
Swift's, Kotlin's and Dart's `FennecRemote` keep it too (`ask`, `asking`,
`_ask`), over HTTP stacks that send again on their own (below).

*Cannot have run:* an answer that says nothing ran -- a 503, every one of
which names its wait ([quotas.md](quotas.md#retry-after-in-bodies)), the
`Fennec-Unserved` one a server answers at its ceiling among them, and a
tenant's 429 where waiting makes room (`retry_after_ms`); and a connection
refused, which sent nothing (Node's `fetch` says so as `cause.code`
`ECONNREFUSED`; a browser's says nothing it can be told by, and its
refusals go as resets do; `asyncio.open_connection`, refused at each of a
host's addresses, joins their words in one `OSError` -- "Multiple
exceptions: ..." -- which `_refused` takes for a refusal where every error
in it is one). Python also takes a request it could not hand the system
whole as unsent, as the router judges a write by its `Stage`:
`conn.request` writes a bytes body with the head in one `sendall`, which
fails only before the last byte. Any such request goes again, after the
wait the server names -- `retry_after_ms` before `Retry-After`, whole
seconds, before the body's `retry_after`, which a page whose CORS exposes
no header still reads -- and never sooner. Never a 429 or a 503 whose body
says statements of a batch were made (`completed` above 0): a `/batch`
holding a `compact` runs a statement at a time, and sent again whole its
first statements were made twice. The server answers no stop after a
landing so ([quotas.md](quotas.md#retry-after-in-bodies)); the clients
hold to it whatever they are told.

*May run twice:* a read the client knows to be one, and a write under an
`Idempotency-Key`, which the server answers as the first try was, a repeat
while the first is under way waiting for it
([http.md](http.md#idempotency-keys)). A read the client knows: one the
builder made, marked by the builder itself apart from the caller's `read`
-- `BUILT` in JS's `READ` and in a batch of builder queries alone, Python's
`_BUILT`, the `read` its builder hands `Client` and `AsyncClient` -- one
sent near (`Fennec-Read: replica`), which every server runs read-only
([read-replicas.md](read-replicas.md#marked-reads)), and Python's `GET`s of
the change stream. The caller's `{ read: true }` (`read=True`) sent home is
none: a claim nothing checks, and `db.call("history", read=True)` stops
being a read once the statement is made to log a row, which sent again it
logs twice. It keeps what it meant -- a text a client reading near sends
near -- and grants no resend. These alone go again after a reset or a
dropped connection, which a write may have landed before; anything else's
error is the caller's. A refusal naming no wait -- a quota waiting makes no
room for, any 4xx, a 500, `outcome: "unknown"` among them -- never goes
again, nor a request the caller's `signal` gave up, nor one past the
client's own timeout (below).

*A 504 after a handed position:* a request given `{ after: { seq,
history } }` -- another client's write's position -- and sent home is asked
again unmarked on a 504 only where the body names where home stands
(`seq`, the server's `after` refusal, answered before the statement ran).
A read near goes again on any 504, since every server runs it read-only;
home, `{ after }` reaches a write or a call that writes as well, and a
gateway's 504 in front of the node -- the Cloudflare front's, nginx's --
names nothing and may have cut off a write that ran: thrown, as the same
write without `{ after }` is. In review, a write handed `{ after }` and
answered a bare 504 was sent twice with no key.
`web/fennec.replicas.test.js` (*a 504 home after a handed position*)
holds both: sent once on a gateway's 504, plain or JSON naming no `seq`,
and again unmarked on the server's own, the caller's position untouched --
failing with the condition back to any 504.

**So the rule sends nothing again that the server could make twice.** A
request goes again only where the server said nothing ran, where nothing
reached it, or where running it again ends as the first run did: a read,
or a write whose key the server holds -- `--idempotency-ttl`, a day, after
which a key is gone and a write under it is made anew. On by default: the
project is alpha, and no caller relies on a 503 reaching it. `retry:
false` (`retry=False`) turns it off; the tests of the error's shape do
(`web/fennec.test.js`).

The bounds are three tries and 10 s of waits between them unless given
(`{ retry: { attempts, maxWait } }`, `Retry(attempts, max_wait)`): the
server's wait, or 250 ms doubling where it names none, 30% jitter on top
so a server back up is not met by every client at once -- the sync
layer's backoff ([the sync's quotas](quotas.md#quotas-in-the-sync)) --
the jitter cut to what is left of the ceiling. A wait past what is left is
not waited: the refusal is thrown at once with its `retryAfter`, the
caller's to schedule. Past either bound the last answer or error is
thrown as it came.

**The client makes no key.** A caller that wants a write sent again after
a reset passes its own (`idempotencyKey`, `idempotency_key`), one it can
send again after a restart too. The first version made one where asked
(`{ retry: { idempotencyKeys: true } }`, `Retry(idempotency_keys=True)`),
off by default since a key is not free -- a row of `_idempotency` written
in the write's block and kept a day, 16 200 single puts a second against
18 300 without. Dropped: a key the client makes dies with its process, so
the write a caller most needs made once -- the one it sends again after a
crash -- was never covered; it could not tell a text that writes from one
that reads without the parser, nor a `compact`, which the server refuses a
key (400), but by its first word; and it cost the client entry 112 bytes
brotli.

**The timeout bounds the wait for an answer's head, and each wait between
the pieces of its body** -- not the whole: 30 s unless given (`{ timeout
}` in ms, Python's `timeout` in seconds as before), a held write's
`Fennec-Wait` on top of the head's. Bounded whole, as the first version
had it, a read longer than the timeout failed however steadily it came,
and was run three times; a `compact` or a `create index` past it threw
`TimeoutError` while it ran on to its end. Nothing goes again after the
client's own timeout, a read neither: past it the server may still be
running the request, and three tries of a read it took 30 s over ran it
three times. A statement that runs long before it answers is sent through
a client given a longer `timeout`. A server sending a byte at a time holds
a request only while it keeps sending: one that stops is given up the
timeout after its last piece.

`fetch` bounds nothing of its own. `FennecHttp` aborts its fetch, the
body's read included, with a `DOMException` named `TimeoutError`
(`bounded`'s `late`), as `AbortSignal.timeout` does -- which cannot be
stopped at a stream's head, nor started again at a piece of a body:
`bounded`'s clock starts again (`tick`) as `textOf` reads each piece through
the body's reader, where `res.text()` hands nothing over until the last. A
stream's (`live`, `subscribe`, `#open`) is timed to its head alone, its
body running as long as it is read; `AbortSignal.any`, to join the
caller's signal, is Safari 17.4's, so `bounded` joins them by hand and
lets the caller's go at the end -- a live query opens one a stream, and
each reconnect would leave a listener behind. Python's `Client` gives the
connect and each wait for the head what is left of the head's deadline
(`_bound`), then the timeout to each wait of the body, which `read` meets
a piece at a time; a `settimeout`, a system call (0.3 us), is made only
where the one set is a millisecond off. `changes`, `consumers`,
`move_consumer` and `forget_consumer` went through `urlopen`, a connection
each; they go over the thread's kept connection now, bounded and retried
alike, a `PATCH` and a `DELETE` as writes. `AsyncClient` bounds the
connect, the head and a body the loop holds whole with it by one
`wait_for`, as it bounded its whole exchange before, and a body still to
come by a timer the loop holds (`_Idle`), started again at each piece,
which lets the connection go as it fires: `wait_for` made a task a wait
before 3.12.

`AsyncClient` used to send any request once more over a fresh connection
when its kept one failed, which made a write the server had read and
answered twice; it now lets go of a kept stream the loop found ended
(`_gone`) before a request goes, as `Client` asks its socket (`_closed`),
and sends again by the rule alone. Asking the socket too was 1 us a
request more, for a loop blocked past the server's close alone: the loop
reads a close as it comes whenever it waits.

Streams and polls keep their own loops and take the server's wait as a
floor: a stream opened again waits `max(backoff, retryAfter)`, and a
poll's round goes through `#ask`, sent again after a reset where its query
is a builder's.

**Go's and .NET's clients keep the rule** (`integrations/go/retry.go`,
`ask` and `try`; `integrations/dotnet/FennecDb/Retry.cs`, `AskAsync`), by
the same bounds: `WithRetry(fennecdb.Retry{Attempts, MaxWait})` and
`WithoutRetry()`, `FennecClientOptions.Retry` (`new Retry { Attempts,
MaxWait }`) and `Retry = null`. The builder marks its reads itself -- Go's
`built`, set by `sendRead`, .NET's `built` from `RunReadAsync` -- never by
`Read()` or `AsRead()`, the caller's claim. A GET -- `Changes`, a
subscription's head, `Health` -- is a read by its route, and may run twice
as Python's `changes` may. A refusal is told by the system's error: Go's
`syscall.ECONNREFUSED`, Windows' 10061 its own, and .NET's
`SocketError.ConnectionRefused` anywhere in the exception's chain. Each try
has a context or token of its own, made from the caller's: the head is
bounded by the timeout (a held wait on top), each read of the body by the
timeout again -- Go's `gaps`, its timer `Reset` at each read; .NET's
`BodyAsync`, `CancelAfter` at each read -- and a stream's (`Subscribe`,
`SubscribeAsync`) by its head alone, which had no bound but the caller's.
The client's own timeout is told from the caller's end by what ended the
try: Go's `errLate`, which `errors.Is` takes for `context.DeadlineExceeded`
as it took the context's before; .NET's a `TaskCanceledException` around a
`TimeoutException`, as `HttpClient.Timeout` throws it.

**A send the platform makes on its own is a try.** Go's `net/http`
Transport sends a request again itself on a pooled connection that ended
under it: any request where nothing was written, and, written whole, one it
takes for idempotent -- a GET, or one carrying an `Idempotency-Key` whose
body it can take again (`GetBody`, which `http.NewRequest` sets for a
`bytes.Reader`): the router's rule, which is Go's. Uncounted, and under
`WithoutRetry` too, a keyed write went out as often as its pooled
connections died under it, and with the client's loop on top up to three
times that. `try` gives the Transport the body again only through a
`GetBody` of its own, which counts the send as a try and refuses one past
the tries (`errSpent`); a body not yet read when the connection ended --
nothing written -- goes without it, sending nothing that ran. A GET has no
body to hold it by: the Transport may still send one once more for each
pooled connection that died under it, a read, which `WithoutRetry` does
not stop. .NET's `SocketsHttpHandler` sends a request without content again
itself, any method, where the server closed the connection before a byte
of the answer (`_canRetry`), three times at most
(`MaxConnectionFailureRetries`), a fresh connection or a pooled one; never
one with content, which every POST of the client has (`ByteArrayContent`).
A GET whose connection the server closed so has gone out four times when
`AskAsync` sees it (`HttpRequestError.ResponseEnded` before its head), and
goes no more: sent again by the loop, it went out up to twelve times. The
tests run the clients against a stub that answers its n-th request by a
script over real connections -- a reset with linger 0, a close, a refused
port, a head that never comes, a body in pieces -- each on port 0
(`retry_test.go`, `RetryTests.cs`): `TestTheTransportsOwnResendIsATry`
fails with `GetBody` left uncounted, the keyed write sent twice under
`WithoutRetry`, and `AGetTheHandlerSentAgainIsNotSentAgainHere` counts the
handler's four sends, a fifth without the `ResponseEnded` check.

Their cost, measured against a server answering at once in-process, five
rounds alternated, begun under a load of 1.8 on 8 cores (medians): Go's
builder read 41.56 -> 41.60 us, `Exec` 39.84 -> 39.89 us and a 256 KB
answer 149.8 -> 149.3 us, within the noise, with 3 allocations a request
more (the try's context with its cause, its timer, `GetBody`), about 50 B;
.NET's builder read 49.2 -> 49.9 us and `ExecAsync` 39.9 -> 40.4 us, 1%,
240 and 310 B a request more (`AskAsync`'s and `BodyAsync`'s state, the
try's token source, the request's maker), and a 256 KB answer 1 475 ->
1 323 us and 2.11 -> 1.84 MB: a body of a length the server gave is read
into one array of it, where `ReadAsByteArrayAsync` copied it out of a
buffer. A Go program reading through the builder grew 8 904 466 ->
8 941 986 bytes, `FennecDb.dll` 159 744 -> 167 936.

Cost, measured against a server answering at once, rounds alternated:
`FennecHttp.run` of a builder read 5.00 -> 5.83 us over a `fetch`
answering in-process as the first version had it (an `AbortController`, a
timer and an `async` frame a request), and 5.26 -> 5.27 us from there with
the body read a piece at a time: its clock moved at each piece, the timer
set again only as it fires -- set again at each piece, 5.65 us, 7% more.
Python's `Client.query` 60.6 -> 61.6 us and `AsyncClient.query` 58.6 ->
60.0 us over a socket to another process as the first version had it, and
70.7 -> 71.0 us and 58.1 -> 57.9 us from there against a Python server
answering at once, within the noise: `AsyncClient` reads a body the loop
holds whole already within the head's bound, as before (`_exchange`), and
leaves one still to come to `_body` and its timer -- every body read so
cost 3.5 us, 6%. `web/http.js` grew 9 894 -> 11 792 bytes minified,
3 642 -> 4 411 brotli; an app bundling `connect` and a query's rows
through the client entry 34 137 -> 36 032 bytes, 11 052 -> 11 794 brotli
-- the first version's 11 788, of which the keys gone, the shorter
messages and `#send`'s own parse gone took back 116 bytes and the clock
between a body's pieces cost 122. The modules as served, which carry their
comments, 57 -> 58 KB brotli.

**Swift, Kotlin and Dart keep the rule over HTTP stacks of their
platforms', each measured for what it sends again on its own** against a
stub that reads a request whole and resets the connection, fresh or kept:

- URLSession sends a POST once: a reset or a connection closed before the
  answer is `networkConnectionLost`, a refusal `cannotConnectToHost`, the
  client's own timeout `timedOut`. A GET it sends again on its own over a
  kept connection, which `FennecRemote` sends none of. `timeoutInterval`
  bounds each wait for a piece of the answer -- its head, then each gap of
  its body -- which is the timeout as `FennecHttp` has it; a held write's
  wait goes on top of each, not of the head alone. A cancelled task throws
  `CancellationError`, and `Task.sleep` ends a wait at the cancel.
- The JVM's `HttpURLConnection` sends a POST whose body it buffered again
  on its own once the answer's head fails -- a reset, a connection closed
  before it -- over a fresh connection or a kept one alike
  (`sun.net.http.retryPost`, read once for the process): a keyless write
  the server ran was made twice. Streamed with its length fixed
  (`setFixedLengthStreamingMode`) it never is, nor by Android's
  `HttpURLConnection` (OkHttp), which sends again only a body it holds.
  Streamed, though, the JVM asks a kept connection whether the server
  closed it before using it, by a read with a 1 ms timeout
  (`HttpClient.available()`): over a kept connection to a stub, in the
  gradle:8-jdk17 container, 63 us a POST buffered, 2.4 ms streamed; 186 us
  either way with keep-alive off. So only what must go once is streamed --
  a write without a key, a text sent home, a batch -- and a builder read,
  one sent near or a write under a key goes buffered, which the JVM may
  send once more after a reset: what the rule lets them do anyway, an
  uncounted try. Android's OkHttp makes the same 1 ms check before every
  POST over a kept connection, streamed or not (`isHealthy`, read in its
  source, not measured here), so there streaming costs nothing. A request
  that must go once costs the JVM that millisecond over a kept connection
  where it was made twice before at a reset. The JVM-only alternative,
  `java.net.http`, is not on Android, bounds no gap of a body, and would be
  a second transport. Measured on OpenJDK 21 (macOS), 2 000 keyless
  inserts over one kept connection to a release `fennec-server`: 1 537 us
  median streamed, 60 us buffered, 192 us through `java.net.http` set to
  HTTP/1.1, which sends a POST, PUT or DELETE once after a reset but a GET
  again, and left at its default HTTP/2 asks every plain-http request to
  upgrade (h2c). Not taken: Android compiles the same sources, so it would
  be a transport interface with two implementations, change stream and
  cancel included, for one platform's keyless writes, which a key makes
  buffered. `readTimeout` bounds each read, `connectTimeout` the
  connect; a coroutine cancelled closes the connection and throws
  `CancellationException`, never an `IOException`, and `delay` ends a wait
  at it; a blocking call's thread interrupted is given up alike
  (`InterruptedIOException`).
- `dart:io`'s `HttpClient` sends nothing again on its own, and bounds
  nothing but the connect (`connectionTimeout`, said as a
  `SocketException` with no OS error, taken for the client's own timeout):
  `close().timeout` bounds the head, aborting the request, and
  `Stream.timeout` each gap of the body. A `Future` cannot be cancelled, so
  a copy holds what gives its requests up: `withAbort(future)` aborts the
  one under way and ends a wait between tries. A refusal is the
  platform's ECONNREFUSED: 61 on Apple's, 111 on Linux and Android, 10061
  on Windows. The bounds are a `RetryPolicy`, not a `Retry`:
  `package:test` exports a `Retry` of its own, and a test importing both
  named neither.

The bounds are `FennecHttp`'s -- three tries, 10 s of waits, a 30 s
timeout -- Swift's in seconds (`FennecRemote.Retry(attempts:maxWait:)`),
Kotlin's in milliseconds (`FennecRemote.Retry(attempts, maxWait)`), Dart's
`Duration`s, given to `Fennec.connect` with `timeout`; `retry: nil`
(`null`) sends nothing again. Swift's and Kotlin's timeout was 60 s a
read before, Kotlin's connect 10 s, and Dart's requests had no bound but
the connect's. The builder's reads go through a copy of their own
(`built`), never `asRead()`'s, a claim nothing checks at home. Dart's two
timers cost nothing measured: a POST and its answer over a kept
connection to a server in the same process, rounds alternated, a median
of 63.1 us unbounded and 63.3-64.1 us bounded, within the noise. Swift's
loop adds no I/O, and URLSession bounded each wait before too, by 60 s.

Each SDK's tests (`RetryTests.swift`, `RetryTest.kt`, `retry_test.dart`)
run against a scripted server on loopback, port 0. A refusal is made of a
port held as the local end of a live connection: a connect to it is
refused, and once the client says it is waiting (`pausing`, the tests'
probe) a listener binds beside it (`SO_REUSEPORT`), the port never free
in between. A socket bound but not listening will not do: macOS answers a
connect to it with nothing, and the connect waits out its timeout. Dart's
first connect is sent there by `IOOverrides`. Taking streaming mode away
fails Kotlin's keyless write and its `asRead()` text: the JVM sent each
twice.

**A replica's transports are bounded too, and a stream's count of
attempts starts again only once it stayed open 20 s.** `FennecSync`'s
requests and streams carried the close's signal alone: a proxy that took a
request and never answered, or a connection left half-open as the network
changed, held the queue -- every write behind the stalled one -- or the
shape until the page's online event or a reload (the fifth outside
review's 29, beside Dart's, which #954 bounded). Now `#call` gives an
answer's head 30 s and each piece of its body 30 s (`textOf`), and
`#stream` a stream's head and each piece 90 s, past four keepalives:
Kotlin's 30 s and 90 s, Dart's. Past either the request is aborted
(`bounded`'s `TimeoutError`): a write goes again under its key, a stream
opens again from its cursor. `fetch` shows nothing of a body's upload, so
the head of a write whose body passes 64 KiB is given 30 s more for each
64 KiB of it -- what Dart gives each piece it sends, summed -- rather than
a bound a slow uplink would cut a large write at every try; a body of
64 KiB or less is given the 30 s alone, as Dart's is. Its bytes are its
UTF-8, counted only where a third of its UTF-16 units passes a piece. The
first cut gave every write a bound more, `Math.ceil` being 1 for any body,
and counted UTF-16 units (the outside review of #968). A stream's clock
runs only while a piece is waited for (`paced`): what is bounded is the
server's silence, never the seconds a seed's part takes to land -- a
collated seed of several parts fetches its collation's data before its
first write. A tick past any end holds it as the piece comes, setting no
timer: `bounded`'s timer, due no later, sets itself again for what is left
once a tick moves the end. Stopped by `end(true)` instead, each piece
cleared a timer and set another. The scenarios' runner sets no bound
(`Symbol.for('fennecdb.sync.bounds')`, the tests' seam): the native core
bounds nothing, its bindings' transports do, and the script holds neither.
`fennec.sync.test.js` meets each bound in milliseconds: a head that never
comes, a stream silent after its seed, a write whose answer never comes,
a stream whose keepalives hold it open past its bound, a seed whose
collation's data comes past it, and a small write cut at its bound and a
large one not, each against a timer due between (timers in one loop fire
in the order they are due).

The count of a stream's attempts started again at the stream's head in
`FennecSync` and the native core, and at its first seed or change in
`live()` and `subscribe()`; either way a shape the server refuses only
once the stream is open -- a seed's look past a limit, a lapsed lease, a
proxy that answers 200 and cuts -- was opened again every 250 ms for as
long as the cause lasted, its query run or its shape fetched whole each
time (reviews 34 and 69). One rule now holds all four: the count starts
again once a stream stayed open 20 s (`PROVED_MS`), one keepalive. The two
runners the scenario file holds ask for a timer of that long at a 200
where the count stands past 0 -- the core a `wait`, `FennecSync` a
`setTimeout` -- which resets it where the same stream is still open; the
HTTP client, which no scenario holds and whose loop is its own, compares
`performance.now()` at the stream's end and sets no timer. A keepalive
comment was not taken for the proof: the server writes one only after 20 s
with nothing else, so a busy stream has none. An `error` event naming
`retry_after` -- past a bucket home's lease -- is waited that long in every
runner, as the 503 its open would meet is (`streamError`'s `retryAfter`).

An app's callback is called through `heard` (`web/http.js`): a throw out of
it is the page's, handed to `reportError` (or a microtask's throw, where
there is none, as in Node), never the loop's. An `onError` that threw
left `live()`'s stream stopped for good, an unhandled rejection beside it,
and `FennecSync`'s shape with its stream set, never opened again; an
`onEvent` or `onState` that threw was taken for the stream's error, and
the shape seeded again (review 70). `FennecSync` tells `onError` once the
shape is cancelled and its retry asked for. `live()` takes the history a
seed's last part names over the head's, for the seed and every change
after it: read under a later lock than the head's, it may be past it
(review 72).

`sseEvents` reads a stream as WHATWG's "Parsing an event stream" does: a
line ends at `\r\n`, `\n` or a lone `\r` (a `\r` ending a piece ends its
line at once, and a `\n` starting the next piece is dropped: held for the
next piece, an event a lone `\r` ended came only with the stream's next
write), a value loses one leading space rather than being trimmed,
`data:` lines are joined by `\n`, an event named by no `event:` is a
`message`, and one with no `data:` line is none (review 79). fennec's events are one named line of JSON each, which read
the same; but the function is exported and the docs said it takes any
stream, and other services' nameless events were dropped. `live()`,
`subscribe()` and `FennecSync` pass by a name they do not know. The native
core's reader (`fennec_abi::sync::sse`), fed only fennec's own streams,
was left as it is.

**A replica's answers and every stream's events are read to a figure.**
`FennecSync` reads a request's answer and a refused stream's body to 128
MiB (`textOf`'s `most`, `ANSWER_MOST`), the native core's figure: past it
the read is cancelled and the answer is none, status 0 (`ANSWER_PAST`), a
write sent again under its key, a stream opened again with its status
naming it. `sseEvents` ends a stream at an event held past it -- the
events before it yielded, a `FennecError`, `an event past 128 MiB`,
thrown and the body cancelled -- so `live()`, `subscribe()` and
`FennecSync` meet it alike. It counts the event's UTF-16 units, never more
than its UTF-8 bytes, so it never ends a stream the byte figure takes.
`FennecHttp`'s own answers, a query's, are read whole, as every SDK reads
them: a figure there would be an option of the API (1.x). Why the figure,
and the server's largest event under it:
[native-and-sync.md](native-and-sync.md#answers-held-to-a-figure).
Cost, main's modules and these in nine alternated rounds at a load near 5
(other builds), medians: `sseEvents` over a seed of 50 MB in 16 KB pieces
18.69 ms before and 18.90 after, over 200 000 change events 86.45 and
84.85; `textOf` over 100 000 answers of 14 bytes 142.07 and 144.20 ms,
the rounds overlapping. The client as served grew 318 367 -> 319 563
bytes, 99 089 -> 99 522 gzip and 83 232 -> 83 578 brotli, and an app
bundling `connect` through the client entry 229 bytes, 111 brotli.

Cost, rounds of main and of this alternated on 8 cores under a load of 2
to 3 (other builds), medians: `sseEvents` over a seed of 20, 50 and 100 MB
in 16 KB pieces 5.92, 25.4 and 40.1 ms before and 5.92, 25.5 and 40.0
after; over 200 000 change events 74.1 ms before and 71.4 after. Read by
the general field parser alone they cost 75.3 against 72.8, 13 ns an
event, so fennec's own `data: ` and `event: ` lines are read with one
slice before it. A replica's request pays its bound 1.05 us, 2.88 -> 3.93
us over a `fetch` answering in-process (an `AbortController`, a timer,
`textOf`'s reader), where a write is a round trip to the server and the
module's apply. The client as served grew 311 987 -> 317 886 bytes,
96 830 -> 98 887 gzip and 81 544 -> 83 094 brotli -- 1 458 bytes of it
code, minified, the rest the comments that say why -- and an app bundling
`connect` through the client entry 36 631 -> 37 348 bytes, 11 993 -> about
12 294 brotli.

The review's round, seven rounds of the first cut, of this and of the
first cut's code again alternated under a load of 1.5 to 1.9, medians: a
replica's request over a `fetch` answering in-process took 2.77 us on
main, 3.81 at the first cut and 3.51 now, its bound +0.74 us -- the first
cut's 60 s for every write was cut back to 30 s by `textOf`'s first tick,
its timer set twice. `paced` costs a stream 0.16 us a piece (200 000
one-event pieces read through it in 142.2 ms, plain in 109.2), where
clearing a timer and setting another at each cost 0.47 (202.3 ms).
Reading a lone `\r` at once moved nothing for fennec's streams, which
carry none: seeds of 20, 50 and 100 MB 7.25, 20.3 and 40.1 ms before and
7.07, 20.1 and 40.3 after, the same code again 6.72, 20.2 and 40.8;
200 000 change events 109.1, 109.3 and 109.5. The client grew 317 886 ->
318 367 bytes, 98 887 -> 99 089 gzip and 83 094 -> 83 232 brotli, 47
bytes of it code, minified, and an app through the client entry by 1
byte.
