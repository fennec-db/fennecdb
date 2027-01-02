# AGENTS.md

fennec-core's prepared blocks and pinned reads (`Database::prepare` in `prepared.rs`, `Database::pin` in `pinned.rs`), the handover, maintenance beside the database and compaction (`handover.rs`, `maintenance.rs`, `garbage.rs`) the floors of the id index and the documents' maps (`IdIndex`, `DocMap` in `store.rs`) and a replaced file's release in steps (`fs/release.rs`, its helpers in `fs.rs`) -- for code in `crates/fennec-core/src/engine/`; the rest of fennec-core's rules are in [its AGENTS.md](../../AGENTS.md), the rules every change meets in the root's [AGENTS.md](../../../../AGENTS.md). It is written from CLAUDE.md by `make agents-md`: edit that one.

## Invariants

### The engine's lock and blocks

**[A block's documents are built beside the
readers](../../../../docs/design/engine.md#prepared-blocks)** (`Database::prepare`,
`early_put`), taken only where the collection holds the schema `Arc` they
were built against; all else is decided under the write lock. A hook that
may change a document keeps `Hook::rewrites` true, its payload encoded after
it.

**[A long read is pinned, and read with no lock held](../../../../docs/design/engine.md#pinned-reads)**
(`Database::pin`), sharing nothing a write changes in place; it declines a
read an index answers, and a pinned index refuses (`PINNED_OUT`), so a
stray read reruns under the lock. An image sent is one
(`Database::pin_image`), each record's sum made as it is written out, and
so is a digest (`Database::pin_digest`), never declined, every document
walked once the lock is let go. A
stream's seed is one (`sse::seed`), read
a page at a time, its scope bound under the pin's lock and its inner `get`s
answered on the pin (`Pinned::answer_subqueries`), the ring held back to it
till the first look (`hold_changes`); it reads again under the lock where
the ring passed it or an image was adopted (`Database::adoptions`), as
every look reseeds -- a long answer there pinned by its ids
(`Database::pin_rows`). A look answering
them again pins what they read and the rows written since alone
(`Database::pin_lists`, `sse::look`), the shape where they moved.

### Storage

**[A write past the module's memory is refused, never a
trap.](../../../../docs/design/browser-module.md#past-the-memory)** The
browser module's allocator holds a 4 MiB reserve once its memory is 16 MiB
(fennec-wasm's `Reserve`, counted in pages): an allocation the memory cannot
grow for is made from it, and the module is short (`room.rs`) until a call
into it takes the reserve back. Meanwhile each further document of a `put`
or a `set` (`room_for`, before its id is handed out), each collection made
and every block that adds, as it lands (`land`), is refused and put back;
what only takes away, and the database's own collections, land. What reads a statement or its
parameters -- fennec-ql's lexer and parser, the JSON reader, then
`fennec_abi::prepare` -- asks `read_on` as it goes, refused once the call
gave the reserve up. What doubles past the reserve falls back rather than
trap: a segment is sealed short (`land_sealed`), the id index and the
documents' maps keep an id apart (`doubled_or_short`), the token
list and a block's frames (`frames_hold`) grow by `try_reserve` or the
statement is refused -- a structure that comes to double past 4 MiB in the module owes
the same. So are asked before they grow: a graph's arrays for the nodes a
`put` or a `set` places, to a power of two of nodes, and a `@hash` table
for their keys, a `put` once, a `set` only where a table is full or it
writes a graph's field (`batch_holds`, `row_holds`), a statement's
list of documents -- of a few only once short (`docs_list`) -- and a
block's record (`exactly`), the journal's records
and the image a compact makes into it (fennec-wasm's `JournalSink`, a drain
handing its buffer over; a sink keeping nothing counts it), the graph a
load, a compact or `create index` builds -- arrays, arena chunks, rows
(`VectorIndex::try_reserve`, `room::list`) -- and its record's room,
refused where that ask leaves the module short, the image's own parts
and each chunk handed out (fennec-wasm's `Chunks`), and a snapshot refused so
throws in the page, never an image cut short (`fennec_snapshot_chunks`). What
those and the indexes a first read builds (`hash_of`, `stops`, kept
unbuilt by `or_build`; the keys an ordered or a point index sorts and its
sort's spare asked at once, `sorted::keys_room`) make a
little at a time comes from the reserve: each stops once short at the next
collection, row or key (`stops`, the reserve taken again where the call
grew past 16 MiB; a load takes it from its start where its image would),
a load answering -1, never 1, which `restore` takes
for no database. A load replaces the database, emptied before it begins
and by any refusal (`emptied`, `took`), never a swap holding both. A read's answer is an error (`rows_array_into`) and
`boxed` answers null (`#len`), never an abort. `fennec_alloc` hands out the
system's memory, never the reserve's, so a text or a seed the memory cannot
hold is refused before it runs (`roomIn`). In a Durable Object's module, where any caller
who reads may ask it, what a read makes of its rows is asked too: once the
reserve was given up it is refused at its next row, group or value
(`room::holds_more`), its lists and its body's are asked before they are made
(`room::holding`, `ordering`, `counts`, `one_more`; [what still stops
it](../../../../docs/design/js-client.md#an-objects-own-module)), a long body's
values for the copies its statement says it makes of them (`Asked::copies`,
`engine::copies`: none of an `in`'s list, a `del` by its keys being the way back),
and the map of ids far apart before a row of them is written (`ids_hold`). A block
that adds is refused where what is held, or what is stored in the place of the
records held (`stored_and_held`), and the ids' lists an opening makes again
(`lists_again`) leave no room to open the database again in that memory
(`opens_again`), or its text's words none (`readable`, which builds
them there): what a write answered is in opens again and is searched. An
opening makes nothing beside itself (`links`, a vector a time), and a compact
lets go of what it builds again before it copies a record (`room_in_place`), the
way back from a refusal. `web/fennec.sync.test.js` holds a
seed and a write past a capped memory, `web/fennec.test.js` a statement
read past it, a module at 4 GiB, and an answer, a compact, a table and a
graph a `put` or a `set` grows, a graph's compact, a snapshot's graph
record only the reserve has room for, its copy and a chunk past it, a load
at eight memories past it and one refused part way.
A guard asks
only where what it guards can grow; one on a path every read or write of a
kind takes is measured in the module against the module without it, both
orders, before it lands.

**[Writes are handed over to the mapped file.](../../../../docs/design/storage.md#handover)**
Past `HANDOVER_AT` or `HANDOVER_DOCS`, `Database::hand_over` points the
stores at it, never with a block open, the file the same byte for byte; on
Windows at a view laid past the last, a mapping of many views let go of
on a thread, not under the write lock (`map::Teardown`).

**[A lone `create index` or `compact` runs beside the database](../../../../docs/design/storage.md#maintenance-beside-the-database)**
(`Database::maintain`): every write must pass `Database::note`, a compact
held to the writes acknowledged at each of its seams by a model
(`compact_model_tests`); a schema change meanwhile fails it -- but for a
collection made meanwhile, which a compact's rewrite [carries](../../../../docs/design/storage.md#a-collection-made-meanwhile):
taken at its next look, a round's or the finish's, as a collection none of
its parts is (`Database::made_beside`; never by the ids handed out since,
which a primary gives again below a replica's next), its schema and counter
written after the image and its documents copied as the writes made
meanwhile are, and a drop after them where it went again, before a
collection made again under its name (`Beside::let_go_of`), which has
another id unless a replica's primary gave the same one again between two
looks, where the part reads as altered (`BesidePart::held_by`); an alter or a
drop of one it began with, or an alter of one made meanwhile once taken and
not dropped by the finish, refuses it in the words it always had, and a
round drops what it drained only where that refusal is certain
(`Beside::changed`) -- and an image adopted meanwhile marks every tail
changed (`Tails::all_changed`) and [ends a
compact](../../../../docs/design/storage.md#an-image-ends-a-compact) at its
next look, read with no lock held (`Replaced`): its stop in the graph
phase, as its rewrite begins (`begin_beside`), before each collection and
every `ASK_EVERY` bytes it reads, copies or writes -- a collection's
records through one `Asked`, a long write in pieces, a copy in turn's
walk of the old file and read back of each bucket (`ImageOut::go_on`,
never taken for a scratch file that failed), a round's chunks -- around
each sync or settle, before each step of reading the side file in
(`fs::touch`'s stop), each round and the swap, the shipped cadence held
by tests of its own (`store::ship_looks`): its side file removed, the
stores it took of the old file let go of, the database not failed, told
by what it returns (`ended_by_image`), never by an image adopted since. A
look costs a compare where no image came. Under the read lock it takes
only what it reads from and its tail's token, never a document out of the
file: a build's store as a pin takes it (`Store::pinned`), charged to the
pins' budget only while it is read (`Taken`), a compact's graph by graph;
a rewrite's cloned, its records in the file shared, uncharged -- the store
the swap puts in place, held the whole rewrite. The copy is read with no
lock held (`IndexCopy::read`), and the writes made meanwhile during a
graph's build or a file's rewrite are caught up in rounds, looked up
under the read lock and read after it (`catch_up_graphs`, `catch_up`),
the write lock taking the last round's few: a graph's links costing
`GRAPH_HELD` at most (`link_cost`: by dimensions, `m` and
`ef_construction`, a saturating `u64`), past which -- or where a round's
chunk or the last round's writes may take a graph past its nodes, asked
before any is linked (`past_nodes`) -- a compact keeps the graph and names
it (`KeptGraph`) and `create index` is refused; a rewrite's
bounded by the rounds' pace alone. Every collection is asked before any
graph is placed. Each hold is timed and handed back
(`Database::maintain_held`), and a server's log names the longest and
each graph kept.

**[A worn graph is rebuilt.](../../../../docs/design/hnsw.md#worn-graphs)**
Once its tombstones outnumber its live nodes, `GRAPH_WORN_FLOOR` of them
at least (`VectorIndex::worn`: two counts, no node read),
`Database::rebuild_worn` builds it again as a compact's graph phase does
(`graphs_online`), without the rewrite and within its bounds: a graph
behind its writes, unread or past its nodes is kept, and it alone tried
again only once as many writes as its tombstones have landed
(`VectorIndex::worn_due`); a refusal places none. The record a compact
beside the database wrote of the graph it replaces is dead from then
(`Persisted::kept`); one under the lock notes none. It runs where
compacts run, never on the graph keeper's thread: a server's compacter
after each compact look, a replica's too, the native library's
`Compactor` where no compact is due; every `compact` rebuilds each worn
graph, whatever it names. Whatever lets the database go stops a rebuild
at its next step, placing no graph (`rebuild_worn_until`), and a host's
compact in its graph phase, which then writes nothing and never begins
its rewrite (`compact_when_due_until`) -- a rewrite begun runs to its end,
but for an image adopted meanwhile -- each stop latched in
`graphs_online`, a word taken back holding, a server's heard from its
pickup, taken back before its look or not: the `Compactor`'s drop, a
tenant's release or close, a shutdown (`held::let_go`,
`held::stops_since`).

**[A file compacts itself once half of it is dead](../../../../docs/design/storage.md#compaction)**
and 64 MB: `CompactPolicy` is the one rule, run beside the database by
`Compactor` or `fennec_http::link` (`--auto-compact`), on replicas too.
A compact renumbers no place and is refused for nothing a document holds:
one it cannot read is copied as it is, a graph it cannot rebuild kept
([dropped places](../../../../docs/design/storage.md#dropped-places)); a
copy reads each primary's write as it was made (`Schema::read_written`),
refusing one made by other places. From the first store it changes until
each points at the new file, a panic, a store refusing or a file the sink
cannot map fails the database (`compact_unwound`, `repoint`); a refusal the
server's compaction meets again is logged once and counted. A compact
[asks its volume for its room](../../../../docs/design/storage.md#a-compact-asks-for-its-room)
before it writes -- its graph phase, its side file, under the lock before
any store changes (`Database::room_to_compact`, `Sink::free_bytes`, which
every sink wrapping a file's passes on) -- the file it writes, bounded
from the counts kept, never `kept`, which an open zeroes: the collections
it names live, every other whole, each one's index behind its counter and
its graphs' records (`Database::compact_room`, `Store::image_bound`,
`VectorIndex::record_bound`, each tested to hold what is written), and an
eighth more, 16 MiB at least or the file's size; short of it, refused as
`Error::Io` naming both (`NO_ROOM`, 507), nothing written and the database
not failed, logged once by its kind. A volume that does not say compacts
as before.

The file a compact, a checkpoint or an adopted image replaced is [let go
of in steps](../../../../docs/design/storage.md#a-replaced-file-let-go-of-in-steps)
on Linux and Android (`fs::release`, `fs.rs`'s helpers): the sink's
handle of it goes to one thread, which cuts it 32 MiB a step, each
`ftruncate` fsynced, 50 ms apart, and closes it -- never under a mapping,
a read past the cut being `SIGBUS`: only once no `Mapping` of it is left
(each notes its file as it is made and goes: the stores', a pin's, a
seed's, an image going out), the file has no name left, and a write lease
says no other open of it stands, here or in another process (`F_SETLEASE`,
let go of at once; refused 5 s, it is closed as it is). The lease is
trusted only on a file system known to count every open and mapping of
the file, an allow-list by `fstatfs`'s kind, never a deny-list
(`counted`: ext2/3/4, XFS, Btrfs, F2FS; overlayfs counts no mapping whose
descriptor closed, its reader `SIGBUS`), elsewhere the file closed as it
is; and a read-only open keeps its descriptor while its mapping lives
(`Mapping::reading`). Where a volume has less room left than the files
waiting on it hold together and 1 GiB beside (`RESERVE`: the writes'
room between two looks), they go at once until the rest fits, the room
asked again after each close, never credited with the file's length (a
file another open holds frees nothing); and a file that would take the
queue past 8 GiB is closed as it is unless it is alone (`HELD_MOST`). A
failure closes the file as it stands, said once on stderr, and never
fails the database. A tenant's delete, a `--force` restore, backup or
`.save`, a failed compact's side file, its scratch file, a leftover an
open sweeps and a pruned archive image go the same way
(`fs::remove_in_steps`, `fs::rename_over`), and so does a new way of
letting go of a large file. Closed whole on a file system mounted with
`discard`, its discards held every read and fsync on the volume, 0.25 s a
gigabyte. A stop abandons it to the process's end, `fennec backup` and
`restore` alone waiting (`fs::releases_settled`), their lock let go of
first; a crash leaves an unlinked inode the file system frees.
`fs::release`'s tests and `tests/release.rs` hold it, a pin held across a
compact, a mapping noted nowhere and a read-only open among them, run in
Docker on overlayfs and on ext4 where the list changes. A test asks after
a file through a [watch](../../../../docs/design/storage.md#a-replaced-file-let-go-of-in-steps)
made while the file has its name (`fs::ReleaseWatch`), which keeps it open
once let go of, its number no other file's; never by inode number, the
next file's once it is closed. Built where debug assertions are, and in
fennec-core's own tests: nothing of it is on a release binary's path.

What holds a set of ids [takes room for those ids, never for the ones
between](../../../../docs/design/storage.md#ids-far-apart): an id is any
number to 2^63 - 1 its writer gives. The id index's and a `DocMap`'s array
leaves slots empty only in proportion to what it holds (`in_proportion`:
2^18 slots, or 64 an id), the rest in the map until the rows since pay for
the stretch (`take_over`, asked as the map doubles, and no further than
main's array reached); a rebuild leaves the ids below the floor apart past
the same proportion. The map's ids are sorted by the first walk alone and
kept in order through the writes after it (`Order`): never by each. A
facet's set is bits of 128 bytes a row at most, else a table of blocks
whose hash no writer knows (`Members`). Never size a list or a loop by an
id, a difference of ids or a number a statement gives without asking it
against the rows or a bound first. `Store::allocate_id` hands out none past
2^63 - 1. `tests/far_ids.rs` holds them.

A collection's id index sheds its dead ids alike, in memory: its array is a
suffix of main's -- the array from id 1 that 0.2.0 kept -- ending where it
ends, or past 2^18 slots within it (above), from a
[floor](../../../../docs/design/storage.md#the-id-floor) a cut raises once
its first half holds no id (`IdIndex::cut_due`, a count taken on to the
first held slot when asked, never a walk), never past the next new id, and
within those slots its sparse map main's, floor and all. The cut runs at a
block's first write to the collection (`Block::remember`) or a replica's
first frame for it since its records landed (`remember_frame`), never
inside a block: a put-back would point an id below it. No write lowers it a
step: an id written below it waits in `under` until a rebuild, or until
that map's buckets and its walks' sorted list (`Under::sorted`, counted at
its most) pass the floor's slots in bytes, asked at every write below it,
and it drops to 1 in main's room (`IdIndex::over_floor`,
`IdIndex::dropped`), a copy paid for by the writes since the cut before it,
one at most a cut. An open, a checkpoint and a compact lay the index out as
main's would, but for the proportion, and cut it by the same rule
(`Store::rebuild_ids`), never as a layout of their own: one past main's
reach moved every id into the map under the write lock, 1.2 s at 10 million
rows. The array's allocation stays within main's room past the floor
(`IdIndex::room`, `grow`, `cut`), so the index's bytes are at or under
main's for every order of writes, but for the 8 bytes a sparse id of a
walk's order and, past 2^18 slots, the map of the ids kept out. A lookup in
the array stays a subtraction and a compare, and a walk costs the array and
the ids outside it, those below the floor read from a list sorted once
after each add, which a pin's copy takes as it stands (`Clone for Under`,
charged sorted or not by `Store::pinned_bytes`): adds and walks taking
turns sort them all at every walk, where main sorts nothing, the drop
bounding them at F/8 to F/4 ids below a floor F, 4.6 ms a walk at 114 688,
the most below 600 001. `store::id_floor_tests` drives main's own index
beside it and holds every id read back, the layout main's and the bytes, as
a counting allocator reads them, at or under main's after every write. The
text index's lengths and a graph's nodes (`DocMap`) take [the same
floor](../../../../docs/design/storage.md#the-documents-maps), cut where
the id index is (`Collection::cut_doc_maps`) by the same rule, their array
within main's room and their sparse map main's. An index that comes to keep
a `DocMap` joins `cut_doc_maps`, or its map keeps a slot for every id
again, and asks its cut nowhere else. An id written below the floor waits
in a map apart until that outweighs the floor's slots and the floor drops
to 1. Nothing walks them and their indexes are built anew, so no sorted
list and no rebuild of their own; `store::doc_floor_tests` holds them to
main's map as `id_floor_tests` holds the index, `engine::doc_floor` the
cuts to a block's first write.

**[A file is compacted before it outgrows the page cache](../../../../docs/design/storage.md#compaction-and-the-page-cache)**
(`CompactPolicy::memory`) so its live records fit the cache's room
(`cache::room`): once a third of what it writes is dead and the file
reached `ROOM_SHARE` of that room or the process faults
(`cache::faulting`), its own faults forgotten (`cache::forget_faults`).
Past that room or faulting, a compact copies a collection of 4 MiB live
or more reading the old file [in
turn](../../../../docs/design/storage.md#reading-the-file-in-turn)
(`store::in_turn`, asked by the image under the lock and the side file
beside it, `ImageOut::in_turn`) and writes the bytes the walk by id
writes, the records in id order whatever read them: through buckets of a
quarter of the room, 16 MiB at most, dealt through buffers of 16 MiB
together at most whatever the file (`BUCKETS_MOST`), and a scratch file
`<file>.sorting` made by its open alone, following no link
(`fs::Scratch`), only where the volume holds twice the live bytes --
unlinked at once on a Unix, deleted on close on Windows; else, past 256
buckets, or where the scratch file fails before a byte of the new file is
written (said once), by id. One failing after, or reading back other than
its sum, fails the compact as a write of its new file does.
`tests/in_turn.rs` and `store::in_turn::tests` hold it to the walk by id,
byte for byte. [What it writes past the
cache](../../../../docs/design/storage.md#a-compacts-pages-on-their-way-to-disk)
-- the side file, the scratch file -- goes to disk a step at a time, a
sixteenth of the room, 4 to 64 MiB (`fs::past_step`), a write longer than
a step in pieces, each step its own fdatasync (`fs::Steps`): below the
ceiling on a thread of the system's while the next is written, at it
where the step ends; never `sync_file_range`, whose writes the database's
next fsync flushed. One file's steps at a time: the scratch file is
settled as its deal ends (`Scratch::settle`), the new file before each
deal (`ImageOut::settle`), and the writes under the write lock end no
step (`SideFile::unstepped`). A cgroup reclaims no dirty page: two files'
64 MiB steps held 84 MB dirty in a 512 MB container OOM-killed in a
compact.

**[Dead bytes are whole frames](../../../../docs/design/storage.md#dead-bytes-are-whole-frames)**
Live bytes are the live frames to the byte: a version written over or deleted adds its head and its payload to
`dead_bytes`, through `store::dead_frame` alone; counting a payload alone,
or a writer adding a dead version any other way, leaves its head counted
live, and `Garbage::live`, `fennec_data_bytes` and the compact's trigger
read it high. `store::tests::the_live_bytes_are_the_live_frames_to_the_byte`
holds it through appends, an undone block and every load; a file an older
build wrote counts its dead heads short until its next compact.
