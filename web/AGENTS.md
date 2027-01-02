# AGENTS.md

The JS client's invariants -- the module and the client entry, Durable Objects and their alarms, live queries -- for code in `web/`. The rules every change meets, and where every other area's are, are in the root's [AGENTS.md](../AGENTS.md). It is written from CLAUDE.md by `make agents-md`: edit that one.

## Invariants

### The JS client and Cloudflare

**[One module and a client entry, by where the queries
run.](../docs/design/js-client.md#the-module-and-the-client)** `fennec-lite` and
`fennec-min` are test builds, never shipped; `web/client.js`
(`@fennecdb/web/client`) is `builder.js` and `http.js` alone
(`web/fennec.client.test.js`), and `FennecHttp` calls `fetch` on its own
(`#request`), never as its method. On a client reading near (`reads:
'nearest'`), `FennecHttp.live`'s streams and polls stay home and its runs
read near. A call hands `only` the names it takes, and another is refused
before anything is read or written
([options](../docs/design/js-client.md#options)): an option gained goes in
its call's list, in `fennec.d.ts` and on its page. A filter, a replica's
document and a call's arguments are an object of fields (`fieldsOf`), never
one that shows none, which read as `{}` was every row, nor a filter one named
by a symbol (`namedIn`). A Durable Object's module is another, in no page
(`make wasm-object`, [an object's own
module](../docs/design/js-client.md#an-objects-own-module)):
`request` answers a body as `fennec-server` answers it, status and bytes, from an envelope of its own (`crates/fennec-wasm/src/object.rs`), and
an answer, a refusal or a limit either gains is a case of
`integrations/cloudflare/parity.test.js`, which holds the two together. A
caller's claims are judged on the statement read, never on its text. What
only that module has is behind `statements` on wasm32, the page's code left to
the byte as it was, and is called from `integrations/cloudflare/module.js`,
never from `web/fennec.js`, whose one opening for it is
`Symbol.for('fennecdb.module')`. What the engine keeps natively alone for the
page's size is asked of it too: a path that decides an answer, and whatever a
caller's rows, body or text -- read before it is judged -- can be written to make
slow, are built there (`any(not(target_arch = "wasm32"), feature = "statements")`),
what it keeps by a caller's keys, words and names hashing by a number its host
draws (`maps::keyed`).

**[A Durable Object keeps a database as a file
would.](../docs/design/js-client.md#durable-objects)** `persist` writes an
image, then a row a flush (`storage.sql`), a new image and the old's drop
in one `transactionSync`; a failed flush rejects every later `persist`, and
stores nothing but where it fails past its commit, which its error says
(`past`, `outcome: 'unknown'`). An image the module refuses fails none: a flush keeps the
writes it drained beside the image due, and appends them to the generation
stored where it is refused, at its first chunk or a later one (`imageOf`,
`b.refused`), as `persist`'s fold in a page does -- but for a state's first image and the one a torn write owes,
which nothing stored can be followed by
(`integrations/cloudflare/test.js`). A row's `id` is where its bytes end, so
an opening reads each row once, and an image row's `image` one more than the
vectors its graphs hold (`insert`); a table of an earlier version, its rows
numbered and `image` 1, is summed (`keptRows`) and always opens. A stored row
is never read as records, which it may begin inside (`indexes` reads whole
drains alone). `copyTo` puts the rows in R2 as they are, a `.fennec` file;
`takeFrom` takes one into an empty object alone, every other call refused
meanwhile, and gives it a history of its own in each image until it is opened
from one (`withFork`). The example opens and restores inside
`blockConcurrencyWhile`.

**[An object's alarm keeps its
database.](../docs/design/js-client.md#alarms)** `schedule` sets one only when
something is due; `maintain` returns a failure as `error`, never a
rejection; every database let go goes through `#retire`, a released one
refusing `restore`. An image is owed for its price once an opening paid it in
rows of writes read and vectors linked (`worth`), a minute after the last at
the soonest and never for writes no opening read: an image stops the database
for 25 ms a megabyte. A vector index made over rows already there has its
image in the flush that makes it (`folds`). A graph worn by vectors written
over is built again only after an image is stored, never because an opening
finds it worn (`s.worn`): cut off as it links, the object opens owing nothing.
A change to when an image is written runs `node rows.mjs prices` before and
after (`ROWS_LIB`).

**[An object says what became of each
request.](../docs/design/js-client.md#a-database-behind-http)** A
`FennecObject` (`integrations/cloudflare/object.js`) answers once what the
request wrote, and what it read of others' writes, is stored. A 503, which
every client sends again whatever it was, is said only where nothing of the
request was kept; a write whose error says `outcome: 'unknown'`, or whose object was reset under it, is a 500 with `outcome: "unknown"`. `front`
sends again only what may run twice -- texts that read by their first word
(`READS`), a poll, a write under a key -- and takes a stub's error for a
request never delivered by its words alone (`UNDELIVERED`), never by
`.overloaded`. A request runs and is drained in one task, its database held
(`#with`); one let go of is closed after its holders, and the next opened
after that (`#retire`). A database its memory refuses is opened in a larger one
(`ROOM`), held to its own, compacted and opened again, or read from there
(`#restored`); what is tried is marked first (`setShort`), so an event cut off
does not try it again on the same bytes for an hour. What an object does not do is refused in words, every
`Fennec-*` and conditional header among it. A change here runs
`object.test.js` by seed (`SEEDS=200`) and beside a `fennec-server` (*every
status, body and header*), and `object.worker.test.js`.

**[A live query learns what changed from the change
ring.](../docs/design/js-client.md#live-queries)** `Query.reads` names each
collection read (`Lives`), `fennec_changes` those written.

**[A seed in parts lands in one task.](../docs/design/js-client.md#seeds-in-parts)**
`FennecSync` holds a seed's parts as the text they came as (`#seedPart`; one
that does not end as this server's do is parsed whole, never taken for the
last, `seedHead`), never in the module, and lands them once the last came, a part at a time
with nothing awaited between the first write and the last (`#landParts`),
never in a block, whose writes the module's memory would keep -- but one
part into a collated collection (`#landSeed`), put back for the data it
lacks; several there fetch it all first. In a file (`openFile`), which
holds each statement as it lands, the shape's row says `LANDING` until the
cursor is written; an open finding it, or a write refused half way,
empties the shape before anything reads it (`#emptyShape`). A seed whose
text the module's memory cannot grow to hold is refused before its first
write, the replica as it was (`roomIn`), and a stream refused for the
module's memory opens again at `setOnline(true)` alone: waiting makes no
room.
**[A page's IndexedDB calls share one connection, and let it go when
asked.](../docs/design/js-client.md#in-real-browsers)** `persist`,
`restore`, `putState` and `getState` reach the store through `inStore`, on
the connection `idb` keeps, never one of their own: left open, theirs
blocked a delete of the database, and closed after each call, the next
took 8 to 10 ms once the page sat idle. It closes on `versionchange`, and
the one a transaction failed on is let go (Firefox refuses its next
requests). A chunk follows its image only over the connection that stored
or read the image, open since (`stored`'s `db`, `inStore`'s `on`): past a
delete of the database or the site's data cleared, the next `persist`
stores an image, as it does after any load the module is handed, landed
or refused (`#take` lets go of `stored`), and after an image refused under another key
(`persistNow`): the database is another, a load replacing it whole and one the
module refused leaving it empty, every live query run again before the
refusal is thrown (but for collation data `loadAsync` fetches: once it
lands or gives up), and the journal holds another's writes or not those
since. A database's `persist`, `restore` and
`openFile` run one after another in call order (`inTurn`), each once the
one before has settled, refused or not: two at once read one chunk
number, and the second chunk was stored over the first; a retry inside
one runs in its turn (`persistNow`), never through `persist`, which would
wait for itself. A database `close`d is refused by each of them not yet
run, by the retry and by one that awaited before it touches the database
or while it loads or checks it (`alive`), naming the close: its image is
empty, and stored it replaced the record and its chunks; nor is an empty
image ever stored (`filled`). A `persist` or `openFile` made
while a `restore` was out -- till the promise it returned settles, let go
of beside its turn -- is refused when that restore was (`restoring`),
unless a later one before it loaded its record: the restore may have
emptied the database. `web/fennec.persist.test.js`,
`web/fennec.file.test.js` and `web/browser/` hold all seven. A change to
these calls or to `idb` runs `web/browser/` in Chrome, Firefox and Safari
before it lands -- every pull request's run has `browsers (safari)` --
and `make file-bench` in Chrome and Firefox against main's. After a trap
a close enters the module no more and throws nothing, its file let go of,
and `openFile` takes a name another database of this worker keeps from
one whose module stopped (`here`), refusing it from one that runs on
([js-client.md](../docs/design/js-client.md#persistence-in-the-page),
`web/fennec.file.test.js`).

**[A sealed chunk opens only after its own, and a replica keeps a store it
cannot restore.](../docs/design/js-client.md#sealed-chunks-in-a-chain)** A
sealed record's tag covers the name it is stored under, its image's
generation, its place and the tag of the record before it (`aad`, version
2, the image's `v`): a page going on from a store cut short never opens
with a chunk it cut, and what remains is a store cut at a record's edge. A
store sealed as version 1 (0.2.0's) restores as it was sealed and the next
`persist` stores an image over it; nothing is sealed so any more, and a
later version is refused by its number. A change to what a tag covers is a
new version beside the old, the old read as before: the page's stored data
is a frozen surface. A `FennecSync` seeds only a key holding nothing: a
store there that does not restore refuses its start, kept as it stands
with its unsent writes (`#loadPersist`), and a tab taking the lead from
one stores nothing there (`#unkept`, `status()`'s `unkept`), reading it
again at its next persist only where IndexedDB failed the read (`unread`);
one taking the lead from a store another tab wrote since it read it stores
an image first (`sameStore`). A replica stores its key only holding the
key's lock (`storeLock`), whatever its url, shapes or `leader`, claims the
store before it reads it (`claim`, a token under an array key) and takes
it over (`#takeStore`) before it leads. Each of its writes reads the token
in its own read/write transaction and stores nothing where it finds
another's or none (`taken`, `unkept`): IndexedDB runs a store's read/write
transactions one at a time, so this holds with no lock manager, where the
last replica started stores the key, and asks nothing of when a lock is
granted. `close` stores what was written before it -- the persist loop
ends in the step it last looks for a write waiting (`#persisting`) --
then lets go of the lock, or after `LET_GO_MS`, past which no persist
starts and `onError` is told. A replica starting on the key, and
`unpersist`, wait for every replica of this page that closed on it to let
go, one closed while they wait too (`letting`, `letGone`), with a lock
manager or none: with none, the next one claimed the store under the
closed one's persist, which stored nothing, and its unsent writes were
lost; another tab's close is not seen there.
A replica is one account's
([js-client.md](../docs/design/js-client.md#one-account)): it keeps the
account of the first token it held in `_sync_account` -- a JWT's `iss` and
`sub` as a digest, any other token the server's own (`accountOf`) --
refuses a start under another before it writes or sends anything, and
takes another's token, from `setToken`, which throws, or the provider, no
more than one never given (`#foreign`); a tab taking the lead from another
account's store stores nothing there and adopts none of its writes. Tabs
elect by the url, a digest of every shape's fingerprint and the account
(`#elect`), never the collections alone: a tab of another filter took the
leader's rows as its own shape's, and one of another account had its writes
sent under the leader's token. No one's tabs elect under one `persist` key,
and the first token any is handed binds them all (`bound`): they move to
its election, a leader leading on till elected or stepping down for one
elected first, the writes they hold sent under it (`#move`). The scenario
file holds the account in both runners.
A key's chunks are `key#` and nine digits
(`isChunk`): nothing reads or deletes another key's records but one named
so, which the docs say to avoid. `unpersist` deletes one key's store,
under its lock (`locks`). `web/fennec.persist.test.js` and
`web/fennec.sync.test.js` hold each.

**[`stored()` holds every write made before
it.](../docs/design/js-client.md#what-a-reload-keeps)** A replica's write
is persisted after it returns, in the background (`#persistSoon`), and its
promise settles with the server's answer, never offline: `stored()` is
what says a reload keeps it. A leader's waits for the persist out, which
goes on once more (`#persistAgain`), tries one that failed again, and
answers a closed replica with how its last ended (`#unstored`); a
follower's asks the leader on the channel its writes went by, after them
(`stored`, answered `kept` by its last ask's id), again of each new
leader and of itself once it leads (`#lead`), and is refused at its
close, as `pushed()` with writes unanswered and `ready()` before the seed
are at the close and after it (`UNPUSHED`). Where the tab stores nothing (`#unkept`) it rejects, a follower's
too where its leader stores nothing under its key (`k`). A write never
waits for its store: the optimistic apply stays synchronous and the
write's promise means the server's answer: its count where that is fewer
than the page's, the rows put back
([js-client.md](../docs/design/js-client.md#a-write-the-server-wrote-fewer-rows-of),
`#unwritten`, the native core's rule), a change's rows and their marks taken
in in one task (`#applyChange`), what a leader relays of a shape one message
after another (`relayed`), a batch still being made told what a write waiting
is, and a new tab handed the rows as the stream last sent them, never as a
write waiting here left them (`#asSent`); an insert `if absent` a line a
document, so that the answer says which the server passed over
([js-client.md](../docs/design/js-client.md#an-insert-if-absent-on-a-replica)).
A write goes by the row's key too only where it names a
temporary id (`byTemporary`, the core's `by_temporary`): beside any other,
an increment lands twice. `web/fennec.sync.test.js` holds each branch.

**[A number from 2^53 on goes out as every
digit.](../docs/design/indexes.md#sorted)** Whatever sends values to a
server as JSON -- `FennecHttp`'s bodies, the sync layer's lines -- writes
them through `jsonOf`, never `JSON.stringify`, whose shortest digits the
server reads as another int: a request's body by `bodyOf`, which notes
them as it normalizes the parameters, and a sync line told by the
module's count of such ints read (`fennec_wide`) around the replica's run
of its write -- so a write marked `ran` sends no value that run did not
read -- the rest walked. The module's parameters go by `JSON.stringify`,
which it reads as JavaScript's doubles (`as_double`). `normalize` itself
notes nothing: the module's builder runs through it. A NaN, an infinity, a
function and a symbol, which JSON writes `null` or leaves out, are refused
wherever a value goes (`sent`: `normalize`, `counted`, `restValue`, the
page's `written`), and so is a BigInt past an `i64`. Any other goes as its
digits, by `jsonOf`, or as a `toJSON` the app gave the type writes it, whose
rows are found by that; to the module with a space ahead, which says that
every int in the text is written so (`#run`, fennec-wasm's `run`). A
replica's id or key given as one is the number its rows are read back with
(`numbered`), and [no write goes by a number a wide id was rounded
to](../docs/design/js-client.md#rounded-ids): the builder refuses an `id` named
by one (`exactId`), and what the sync writes of its own names it in digits
(`writtenId`). [A replica holds every digit of its server's
ints](../docs/design/js-client.md#every-digit), an int64's ends among them:
rows holding a number from 2^53 on (`longIn`) go into the module by the text
they came in (`exactly`), a stream's, an undo's and a new tab's, never by
what `JSON.parse` made of it, nor by that `toJSON`. Kotlin's `Json.write`
and Swift's `ValueEncoder` write an integer as every digit too, or refuse
one past an `i64` before anything is sent, never rounding it -- Kotlin a
`Number` of a kind it does not name by its text (`Json.other`), never by
`toDouble()` -- and Kotlin's `Row.long()` and `int()` and Swift's
`Value.int` answer `null` or `nil` past their type, never one saturated or
wrapped.

**[A client sends a request again only where it cannot have run or may
run twice, and bounds every request in time.](../docs/design/js-client.md#retries)**
`FennecHttp`'s requests go through `#ask`, a stream's head through
`#open`: a 503 or 429 naming its wait goes again after it, never sooner,
unless its body says statements landed (`completed`), a refused connection
too; only a read the builder made (`BUILT`), one sent near or a write under
a key goes again after a reset -- never the caller's `read: true` sent home,
a claim nothing checks. Nothing goes again after the client's own timeout,
the caller's abort or a refusal naming no wait; a 504 home after a handed
position (`{ after }`) goes again unmarked only where its body names where
home stands (`seq`), answered before anything ran. `timeout` bounds the wait
for the head and each between the body's pieces (`textOf`), a stream's its
head alone; the client makes no key. Python's `Client` and `AsyncClient`
keep the same rule (`_send`, `_post`, `_BUILT`).
Go's `Client` (`ask`, `try`, `built`) and .NET's `FennecClient`
(`AskAsync`, `built`) keep it too, a GET -- the change stream's, a
subscription's head, the health check's -- among what may run twice, and
count a send their platform makes on its own as a try: Go's Transport
sends a request carrying an `Idempotency-Key` again itself, given its
body only through `try`'s `GetBody`, refused past the tries; .NET's
handler sends a GET again itself, three times at most, which `AskAsync`
then does not repeat (`ResponseEnded`).
Swift's, Kotlin's and Dart's `FennecRemote` keep it too (`ask`, `asking`,
`_ask`; the builder's reads a `built` copy, never `asRead()`'s), a task, a
coroutine or `withAbort` given up sending nothing again; Kotlin sends what
must go once with its length fixed, which the JVM's `HttpURLConnection`
never sends again on its own.
A replica's transports bound a request's answer, its head and each piece,
by 30 s and a stream's head and each piece by 90 s, past the keepalive
every 20 s, aborting the request past either: `FennecSync`'s `#call` and
`#stream` (`SYNC_BOUNDS`; a body past 64 KiB 30 s more each 64 KiB of its
UTF-8, which `fetch` hides; no clock while the replica takes a piece,
`paced`; the scenarios' runner sets none, as the native core has none),
Kotlin's `Sync.kt`, Dart's `sync.dart`, Swift's `Sync.swift` (90 s both);
and in bytes: an answer and a refused stream's body past 128 MiB, the
native core's `ANSWER_MOST`, are no answer, the read cancelled (`textOf`'s
figure, Kotlin's `held`, Dart's `_body`, Swift's delegate, its requests on
it), and `sseEvents`, the native core and Go's and .NET's subscriptions
end a stream at an event past it, naming it.
A stream's count of attempts starts again only once it stayed open 20 s
(`PROVED_MS`), never at its head or seed: `live()`, `subscribe()`,
`FennecSync` and the native core, the last two held by the scenario file.
An app's callback is called through `heard`, its throw the page's, never
the loop's; `FennecSync` tells `onError` once the shape is cancelled and
its retry asked for. `sseEvents` reads WHATWG's streams; a reader passes
by an event name it does not know.
