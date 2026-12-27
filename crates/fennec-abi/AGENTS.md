# AGENTS.md

The invariants of what both C ABIs are handed -- a vector marked exact -- and of the sync -- a replica's sync as a state machine and the scenario file both runners are held to -- for code in `crates/fennec-abi/`. The rules every change meets, and where every other area's are, are in the root's [AGENTS.md](../../AGENTS.md). It is written from CLAUDE.md by `make agents-md`: edit that one.

## Invariants

### Vector parameters

**[A vector marked exact is a list of numbers as it
came.](../../docs/design/vector-search.md#vector-parameters)** A vector
handed apart with its place's top bit set (`EXACT`) holds the numbers its
sender was handed, each one an `f32` holds: an `[int]`, `[float]` or
`[timestamp]` takes it without asking for JSON (`exact_noting`), whole
`f32`s short of 2^24 as the vector, any other as the list of its numbers.
An unmarked one, as an older binding hands it, and a marked one bound for
a json field, an `in $n` or a path are asked for as JSON (`Refused::Exact`).
A binding marks only a typed `f32` array, ints of at most 2^24 and doubles
an `f32` holds (Swift's `Fennec.vector`, Kotlin's `Values.exact`, Dart's
`exactVector`, `vectorsApart`), or a list stores a rounding as written.
Whether a collection's fields keep numbers is its flag, set with its
schema wherever that changes (`Collection::numbers`, `set_schema`; a debug
build holds it to the fields at every look): natively a `put` into one
with none is answered at a look (`Database::exactly_needs`).

### The native library and sync

**[A replica's sync is a state machine; the network is the
binding's.](../../docs/design/native-and-sync.md#sync-core)** `fennec_abi::sync`
does no I/O: a binding feeds it events in turn and performs its actions.
Its configuration, a shape and a signal are read whole or refused
(`shape::only`): a member passed over was rows on a device its app never
asked for; and `seed` is 32 hexadecimal digits, since the writes' keys are
drawn from it.
Only `fennec-ffi` turns on `fennec-abi`'s `sync` feature; the browser module
has none of it. What a write did here and its answer counts fewer rows of is
put back in the block it leaves the queue in, no refusal told
([native-and-sync.md](../../docs/design/native-and-sync.md#unwritten),
`unwritten`): a step of an undo says the rows it changed and its lines
(`count`), or that it is an insert, written whole (`whole`); any other, what
an undone write left it, is run with one that is. A row goes back to what the
stream last sent of it, never to what a write of ours the server took made of
it, which no change may ever name: a landed write's rows are held (`Untold`)
until a change names them or the stream passes the write, and are put back
then too (`drop_passed`). What an undone write read is handed to every write
waiting over the row, not the next alone (`rebase`). A queue read from the file
may have been an earlier release's meanwhile, which tells no write of a
temporary row it takes away: a start does (`forget_gone`).
A replica is one account's
([native-and-sync.md](../../docs/design/native-and-sync.md#one-account)):
`Sync::start` reads `_sync_account` before it writes anything and refuses
a token of another account than the one kept, the file as it stands; a
token of another handed over (`Sync::handed`) is taken no more than one
never given, the status saying why (`account::FOREIGN`), never an error a
binding's queue would drop. A stream answered 200 while its count of
attempts stands past 0 asks for a `wait` of `PROVED_MS` (20 s), which
starts the count again where that stream is still open: never at the head,
a shape refused past it opened again every 250 ms (web/CLAUDE.md's retry
rule, `crates/fennec-sim` taking that wait past the backoff's ceiling).
A replica reads 128 MiB of one answer at most (`ANSWER_MOST`, the server's
largest event under it): `sse::Frames` ends a stream at an event held past
it (`EVENT_PAST`), and a body fed to `Sync::response` or `Sync::opened`
past it is no answer (`ANSWER_PAST`), as each binding's transport reads it
(web/CLAUDE.md's retry rule); the scenario file's `answer_most` is it.

**[Both sync runners are held to one scenario
file.](../../docs/design/native-and-sync.md#sync-scenarios)** A behaviour of
either changes in `integrations/sync-scenarios.json` first;
`make sync-scenarios-check` fails unless both ran every scenario. A server
may be a release ahead of both, and no word of its `GET /collections` stops a
shape ([beside a later
server](../../docs/design/native-and-sync.md#beside-a-later-server)): each
collection is made alone, in a block put back where it is refused, of the
pieces its client reads (`shape::read`, the page's `schemaDDL` and `#create`),
a thousand tried at most (`TRIES`), the rest told once. One that cannot be
made waits alone (`Shape::held`), and what the listing says of a collection is
the status's error until a listing takes it back, never in a connection's
place (`Shape::unmade`, `lacks`). A type, an index kind, a setting or a
collation the server gains owes what that section lists: the release that
learns it makes such a collection again at its first start, and a field the
server fills is listed with a `default`. A seed says nothing of the schema:
after one, but the first of a collection just made, and after rows the replica
refused, the listing is looked at once more, one request for every shape, and
the collection made again only where it makes another text ([unsure of its
schema](../../docs/design/native-and-sync.md#unsure-of-its-schema)).

**[A sync's event or action kind is drawn in the
simulator.](../../docs/design/simulation.md#the-sync-subject)**
`crates/fennec-sim`'s sync subject feeds `Sync` its events -- answers, a
stream's opening, refused or not, bytes and end, timers, `online` signals,
a token or `token_failed`, the app's writes; `stop` is not drawn yet, the
scenario file alone meeting it -- and performs every action it hands
back, a token's ask among them, under faults: one it does not know fails
its run. A new kind changes `integrations/sync-scenarios.json` first, then
the simulator.

**[A seed's parts wait in the replica's file and land in one
block.](../../docs/design/native-and-sync.md#seeds-in-parts)** Each part
but the last is a row of `_sync_seed`, kept in a block of its own as it
came (`Sync::seed`); the last lands them all, a part's documents in memory
at a time, with the cursor in one block (`Sync::land`), which spills past
16 MB. A part out of turn ends the stream; a drop's parts are deleted at
the next event (`Sync::sweep`), an open's at the start: nothing reads a
shape half seeded, and nothing of one is left behind.
