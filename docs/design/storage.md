# Storage

The long form of the invariants [crates/fennec-core/CLAUDE.md](../../crates/fennec-core/CLAUDE.md) lists under *Storage*: the mapped file, the handover of writes to it, a block's spills, compaction and the file format; the rules of the handover, of maintenance beside the database and of compaction are in [crates/fennec-core/src/engine/CLAUDE.md](../../crates/fennec-core/src/engine/CLAUDE.md), beside `handover.rs`, `maintenance.rs` and `garbage.rs`. Each section below is a paragraph moved word for word from CLAUDE.md, which keeps its rule in a few sentences and links here; "above" and "below" in them refer to the order the invariants had there, which [README.md](README.md#the-original-order) lists.

## The mapped file

**No buffer pool of its own, and the file is mapped.** The byte sequence on
disk and in memory are the same format, so a read decodes straight over the
bytes -- there is no eviction policy, no dirty pages and no cache of fennecdb's
own. "Page cache" is the operating system's, which keeps the mapped file's
pages and starts cold after a restart, as for any file; it was called "no page
cache" here before, which read as nothing being cached.
`fs::open` maps the file where the target maps files -- a 64-bit Unix or
Windows -- so the documents stay in it and the process holds what it derived from them: the
offset index, the hash, ordered and text indexes, the graph, and the
documents written since the open until it hands them over to the file
(below). A 1 GB file of 2.3 million rows with a hash and an ordered
index holds 188 MB that way against 1 095 read into memory, and its
`compact` peaks at 236 MB against 2 012; a 10 GB file opens on an 8 GB
machine, which read it cannot. On Windows a file is mapped where its
volume renames over a file other handles hold open (NTFS, ReFS) and is no
share (`fs::mappable`); on FAT32, exFAT or a share it is read into memory,
a view there refusing the rename a rewrite makes, or a read error through
one ending the process
([windows.md](windows.md#1-the-mapped-file-on-windows)).
`fs::open_in_memory` (`fennec-server --no-mmap`,
which reaches a replicated file and a `--dir` node's tenants as well) is the
other way, for a network file system or to have `--max-memory` cover the
data. In the browser `store::Base` is the image a load was handed
(`fennec_load_owned`, `Database::load_mapped`): the module keeps it and
reads the documents out of it, as a server reads its file, where it copied
each into a segment -- 10 000 rows of 768 dimensions restored held 97 MB,
and hold 66, for 0.7 KB brotli; the load is up to 12% quicker and the
first build of each derived index after it 2 to 6% slower, which grows the
memory past the image the copy let go of: a load and its first three reads
took 28.7 ms against 28.8. A
new file is mapped from the start. A rewrite -- `checkpoint`,
`compact`, an image adopted -- writes the new file and points the stores at
it (`Database::repoint`), so the old one is let go of; a compact over a
mapped file never copies a record into memory, on a server either, and
rebuilds no index but a graph holding tombstones, since the documents are
the same ones. An image this database writes records where each
collection's data went (`image_into`'s `placed`), and each store works its
new places out from its own (`Store::relocate_image`, `relocate_live`):
walking the new file's record heads read the whole of it back, 1.8 to 2.3 s
of a 1 GB checkpoint under the write lock, against 19 ms. Only an adopted
image, written elsewhere, is walked.

## Handover

**A mapped database hands what it writes over to its file.** A block's
record goes into the file as it lands, and the stores held its documents in
their segments besides, until a restart or a compact: 250 000 768-dim rows
loaded into a server, the engine counted 1 592 MB against 818 for the same
file started again. Once the documents since the last handover amount to
`HANDOVER_AT` (16 MB), 65 536 records or 16 384 writes
(`HANDOVER_DOCS`: its pause is a document's work each, about 17 ns, and 16
MB of rows of a text and an int were 930 000 of them, the write lock held
16 to 17.5 ms; at 65 536 writes 0.82-0.89 ms, and at 16 384 0.26-0.31, a
block's p99 under the lock 1.04 -> 0.45 ms and its mean as it was), `Database::hand_over` has the sink
write what is pending (`Sink::written_through`) and each store point the
documents it holds at their places in the file and let its segments go
(`Store::hand_over`): 820 MB after that load. One due while a durability
fsyncs the file is put off to the first write landing after it, up to
twice the bounds (`Sink::syncing`): it writes into the file, and waited
out the fsync with the write lock held (below). Where each record went is
noted as it lands (`handover::Landed`: a data record's body, each of a
block record's), so nothing of the file is read, and a store takes its runs
in only when they account for every frame its segments hold, in order --
frames a compact built in memory stay, and with them the ones after. Nothing
is handed over while a block is open, whose writes are in no record yet.
The file is the same byte for byte, and so is the image a checkpoint writes
from it (`tests/handover.rs`). The write lock is held 1 ms for 16 MB of
768-dim documents and 2 ms of 128-dim ones; 3.9 and 8.5 at 64 MB. The file
is mapped with room past its end (`Mapping::with_room`: its length again, a
gigabyte at the least, address space alone) and the mapping grows over the
appends, which Linux and macOS both show through a mapping made before them,
so readers keep the pages they touched; only a file outgrowing it is mapped
anew. Windows maps no room past a file -- a section keeps the size it was
made at, and a read-only one is no larger than its file -- so the room is a
placeholder (`VirtualAlloc2`) the file's views are laid in end to end: the
open's, then at each handover past them the file's pages from the page the
last one ends at (`Mapping::cover`: the placeholder split, a section and a
view, `MapViewOfFile3`), the stores' addresses kept and a view's last page
showing what later writes put there, CI found; where the system has no
placeholders, before Windows 10 1803, the file is mapped whole and anew at
each handover, as one outgrowing its room is; and a mapping of more than 16
views dropped lets them go on a thread of its own, an `UnmapViewOfFile`
each, rather than under the write lock (`map::Teardown`,
[windows.md](windows.md#built-in-slice-2)). Whether the heap goes back to the system is the allocator's call:
musl's and glibc's unmap a large block when it is freed, so the process
holds what the engine counts (250 000 x 768 with no graph: 6 MB of
anonymous memory against 777), while macOS's keeps hundreds of megabytes of
freed large blocks in a cache of its own, which its footprint counts (998
to 1 288 MB after the 250 000 x 768 load; 823 with `MallocSpaceEfficient=1`).
So a large block's buffers are let go of as it lands (`Database::spare`),
where a COPY of 50 000 768-dim rows kept its 154 MB of frames until the next
write, and a record the sink's buffer cannot hold is written where it lies
rather than copied into it.

## Spills

**A block that outgrows 16 MB spills into the file before it lands.** Held
back until it landed, a block's frames were in memory twice, in its record
and in the stores: 250 000 768-dim rows in one block peaked at 2 389 MB of
anonymous memory on Linux against the 820 they left, blocks of 50 000 at
1 144. Once the frames a block holds amount to `SPILL_AT` (16 MB),
`run_one` has it spill after the statement (`Database::spill`): the frames
are appended as a spill record (kind 10, a block record's body), and each
store takes its frames in from there with the records that landed before
the block (`Store::hand_over_keeping`) -- the block's mark for it becomes
where it stood then, those taken in (`Mark::spilled`), and each document
the block overwrote is pointed at where it is in the file now
(`store::Moved`), so a rollback puts it back. The block lands as a land
record (kind 11) naming its spills by where their bodies are, then its
writes since the last; a load applies a spill only where a land names it,
and cuts off the spills a file ends with. A land names its spills in the
order the block wrote them, each once: one naming a spill at or before the
one it named before it is refused as its parts are read (`land_parts`), by
a load and by a walk of the file's tail -- taken twice, a spill's writes
were replayed and counted twice, the change counter past the writes the
file holds, and named out of order they were replayed in the land's, an
earlier write over a later ([conventions](conventions.md#arithmetic)). A rollback, a lapsed lease or a
crash leaves them dead in the file until a compact. The land never travels:
the sink is handed the spills' bodies (`Sink::land`), and a primary's feed
sends the block as the one block record it would have been
(`landed_block`), which a replica applies whole. A spill that cannot be
made (`Store::would_hand_over` refuses its frames) stops the block's
spills, which lands holding them as before. A `set` and an upsert are asked
after each row they set too (`update_rows`, `put`'s `else set`), the one
statement that writes far more than it is given: `set t {b: a}` over 25 000
rows of 10 KB held 2.0 GB by its end, and holds 0.19. Each row is whole by
then and in its indexes, and an upsert has linked the vectors of the
documents before the row it sets (`link_written`), so that none it has yet
to link lies in the file (`Store::wrote_after`). What a statement refused
later spilled is dead in the file, as a rolled-back block's is. With them the peaks were 904 and
888 MB (in process, in a `rust:alpine` container), and the one block
without a graph loaded in 3.8 s against 8.6. A binary from before refuses
kinds 10 and 11. The browser module writes no spill, and reading them cost
it 1.5 KB, 0.5 KB brotli.

## Maintenance beside the database

**A server's `create index` and `compact` run beside the database**
(`Database::maintain`, `engine/maintenance.rs`): under the read lock it takes
only what the build reads from -- a collection's store as a pin takes it, a
compact's for one graph at a time -- reads the documents from that with no
lock held, builds with none, and takes the write lock only to apply the last of the writes made
meanwhile and put the result in place ([the graphs off the
lock](#the-graphs-off-the-lock), below). Those writes
are known exactly, not from the change ring a long build would overflow: every
write passes through `Database::note`, which hands the id to the `Tail` of each
maintenance on that collection -- so a write path that skipped `note` would
leave a built index missing it. A schema change there (another index, a drop)
fails the maintenance rather than installing what no longer fits. At 100 000 x
128 reads waited at most 21 ms through an HNSW build and 30 ms through a compact
(file rewrite included), against the full ~20 s under the write lock. Over a
mapped file a compact copies no record: the graphs holding tombstones are
rebuilt beside the database, their vectors read with no lock held, then each
store is cloned under the read lock --
the records in the old file and the sealed segments shared (`SegmentBytes` is
an `Arc`, in the browser module too now), the index copied, each graph's
record written, held once: streamed into the side file after its field's
name and let go of there (`Beside::write`, [hnsw.md](hnsw.md#graphs-in-the-tail)) -- the live
records written into `<file>.beside` with no lock held and fsynced, and
the clones relocated onto it without reading it back (`relocate_live`). Under
the write lock only the documents written meanwhile go in, as a data record
inside the image, whose header then takes the counter as it stands, and the
side file is renamed into place (`Sink::adopt`, through a primary's `Tee`
too). What they superseded stays in the new file, dead, for the next compact.
At 1.8 million x 128, a 1.1 GB file, writes waited at most 24 ms against 1.22
s, for a peak of +67 MB; cloning the segments rather than sharing them held
the read lock 508 ms and took +1.16 GB. One side file at a time; a collection
dropped or altered meanwhile fails it, and so does a named statement
defined or dropped, while one made meanwhile is carried
([below](#a-collection-made-meanwhile)); a scheduled statement's mark
(kind 13, op 5) does not,
kept beside the statements' table rather than in it: the swap writes each
schedule's last mark as it stands then (`last_marks`;
`Statements::defines_as` asks the definitions alone,
[named-statements.md](named-statements.md#what-f3-has-built)).
Only a lone statement takes this path; a batch, the shell and `execute`
hold the lock.

### A collection made meanwhile

**A collection made while a compact writes its file beside the database
is carried into the new file** (`Database::made_beside`,
`engine/maintenance.rs`). The finish compared the collections with the ones
the rewrite began with -- as many, each with its id and no schema change
on its tail -- so one made meanwhile refused the compact as an alter does,
though nothing the image held had changed. A server makes collections of
its own as it goes (`declared::OWN`): the keys' collection, `_idempotency`,
at a file's first `Idempotency-Key`'d write, in that write's block
(`idempotent::ensure`), and the others where they are first needed -- a
`/_changes` consumer's cursors, a webhook consumer's keys, `--follow`'s
slots, a declared schema's migrations. A client that changed no schema had its
`compact` refused, a 400, and `--auto-compact` logged the refusal and tried
again 5 s later; the power-cut rig met it twice, at a guest's first cut,
where the load's first keyed write landed inside its fifth compact
([durability.md](durability.md#a-power-cut)). A replica's own compact met
it where its primary made one.

Now the rewrite looks for them where it drains its tails: at each round,
under the read lock, and at the finish, under the write lock. Every part
it holds then is a collection the database holds -- a drop or an alter is
noted on the part's tail, and its drain says so -- so as many collections
as parts tells that none was made, a compare, and where one was, the
collections none of the parts is are the ones, their ids looked up among
the parts' sorted. It first went by the ids handed out since the last
look, the database's next id against the one that look saw: a primary that
compacted a dropped collection away and opened its file again hands that
id out once more, below the next id a replica keeps -- the highest it
applied -- and the replica's own compact missed the collection and was
refused as before while it stood. Each is taken there as a part of the rewrite, a fresh store
with its collection's counter and dropped places, watched from then on as
the others are, and its schema and counter go into the side file after
what is there (`made_into`): the records a file holds of a collection made
after others, which an image's body takes as well, so nothing of the
format or of what a record means changes, and the image's header counts
none of them. Every document it holds was written meanwhile, so it is
copied as the writes made meanwhile are: by the round, its ids taken under
the read lock and its documents looked up there 4 096 at a time and copied
with no lock held -- or under the write lock where it was made after the
last round. A collection made, taken and dropped before the compact ends
-- a staging collection, or `ensure` making `_idempotency` again over keys
kept as text -- has a drop written after its records where the compact
learns of it, and before any collection made again under its name
(`Beside::let_go_of`): an open takes a drop by its collection's name, so
one written after the second's records dropped the second. Its tail goes
there, nothing writing under its id again. That is the collection made
again under another id, as every one this database hands out is. A replica
takes its primary's ids, and a primary that compacted the dropped
collection away and opened its file again hands that id out once more:
dropped and made again between two looks, the collection is back under the
same name and the same id, the part finds it held (`BesidePart::held_by`
asks by both), and its tail, which the drop marked for good, reads as an
alter does. The compact is then refused as for one altered, not carried:
no write is lost, and the next compact begins with the collection as it
stands.

What the image holds is not carried so, and still refuses the compact in
the words it always had: a collection the compact began with altered or
dropped meanwhile -- an alter rewrites no document, and the image holds
its records as the schema before it read them, the graph phase's graphs
built on it; a drop would leave the whole of it dead in the new file for
the next compact -- and one made meanwhile, altered once a look took it and
not dropped by the finish. A round that finds one so altered passes it by
and copies what it drained of the others; one that finds a collection the
compact began with changed copies nothing more, what it drained lost, and
says so (`Beside::changed`), which the finish refuses whatever it finds
then. A round first stopped at the altered one as well, leaving the
refusal to the finish, and a drop of it before then let the finish take a
file without what that round had drained: a staging collection made,
loaded, indexed once the first round took it and dropped after the last
cost the others every write between the two rounds, acknowledged, on the
primary and in its file, its replica holding them. A
client's own schema change during its compact is a retry, as it was; so
is the server's own alter of its collection, `_idempotency`'s expiry moved
at the first keyed write after a restart with another `--idempotency-ttl`,
once a restart.

What was weighed against it. The compact running again by itself when
what changed was a collection made: a second rewrite, 2.1 s a gigabyte, for
one row, and a tenant making collections as it goes refused at every try.
The server making its collections before a compact may start, or holding
their making until it ends: `ensure` runs in the write's block under the
write lock, so a keyed write would wait out a compact of seconds, and no
write waits on a compact by the root's durability rules; making them at an
open writes a record where a read-only open or a replica may not; and a
client's `create collection` would still be refused. The finish alone
taking every collection made: its documents copied under the write lock
however many were written to it meanwhile -- `_idempotency` holds a row a
keyed write -- where the rounds bound what the lock copies by their pace.

The write path is as it was: `Database::note` is untouched, and a write
during a compact hands its id to the tails of its collection, one more on
the list for each collection made meanwhile that a look took. A round where
none was made asks the compare; one made costs its id list under the read
lock, a few nanoseconds an id, and its documents what a round's writes
cost. The finish asks each part's collection by its name, one probe
(`BesidePart::held_by`): asked by its id, a walk of the order for each
part, the swap of a file of 3 000 collections with two rows each held the
write lock 140-183 ms against 15-23 before, and 24-32 against 10-14 at
1 000 -- by name 16-32 and 10-13, seven compacts each of two interleaved
passes, a release build. What a compact runs per record -- the image's write, a round's copy
-- is unchanged, so `make compact-bench` was not run. Held by
`engine::maintenance`'s tests -- made where the rewrite looks, as the image
is written, between two rounds and after them, copied under the write lock
only then; dropped at a round's look, in the middle of the round copying
it and at the finish, made again or not, the one made again between two
rounds taken by the second; altered once taken, and altered between two
rounds, the others' writes then copied, and dropped before the finish or
not -- by `tests/mapped.rs` against a twin compacted under
the lock, over a file mapped and one read in, the alters and drops that
still refuse beside it, by `tests/replica.rs`'s replica compacting while
its primary makes a collection under an id it handed out again, and by
fennec-http's replication test of a
primary's first keyed write landing mid-compact, its replica's own compact
carrying what the primary made meanwhile.

The whole of it is held to the writes it acknowledged by a model
(`engine/maintenance/compact_model_tests.rs`), which keeps every row a
write acknowledged, the fields its collection had then and the highest id
each collection gave, never reading them from the database, and holds a
compact, an open and a replica's applying to the change counter the
database said after the writer's last turn. A seed draws a file -- two
collections of 300 rows written over, deleted from and one altered, each
with no index, `@unique`, `@sorted` or a graph, or nothing at all -- and
compacts it three times: twice beside a writer stepping in where the
compact holds no lock (`seamed`), and once alone. The writer steps in at
every seam of the graph phase, met where a graph holds tombstones --
`begin`, its copy's `read`, each round's `round` -- writing a graph's rows
first so that a round has links to make (a rebuild's `finish` is no
compact's: nothing is met between a compact's last round and
`finish_graphs`), and at one seam in three of the rewrite: `rewriting`,
the image's looks as it is written, `written`, each round's `catch up`,
`chunk` and `caught up`, `hand over`, `handed over`, and every other seed
`swapped`. A step puts, deletes, makes a collection -- past two of a
round's 4 096-row chunks at times -- drops one and makes it again under
its name, alters one the compact began with or one made meanwhile, writes
past `CATCH_UP_DONE` so that another round runs (at each round's end, one
seed in 13), rolls a block back or lands one past 16 MB. On a replica the
steps run on its primary and each record is applied as it landed, the
primary at times dropping its newest collection, compacting and opening
its file again so that the id goes out once more; one turn in 50 the
replica takes its primary's image in place of the turn's records, as one
too far behind does -- rows no tail was told of -- through the file beside
its own (`Database::adopt_side`) or in memory (`adopt`). Each compact
swaps or is refused in the words a schema change gets, and either way the
database, its file as the compact left it, and the file opened again,
written on and opened once more hold every acknowledged row field by
field, each graph every row's vector and no other document
(`VectorIndex::holds`, not a search; the hash and ordered indexes are not
read), each collection's next id past those it gave, the change counter,
no side file beside it, and nothing running on beside the database
(`Database::maintaining`, which a tail left on the list holds true and
`compact_due` false for good); a test of its own drives the case above --
a collection made again under its name and its id between two looks -- to
the refusal. A run of 20 seeds or more also fails unless compacts swapped
and were refused, one in four seeds at least swapped carrying a write that
landed once its parts were taken, and, with graphs, the writer stepped in
at each of the graph phase's seams. `cargo test` runs 40 seeds a side: on
a primary 84 compacts swapped, 42 of them carrying a write, and 36
refused, the writer at `begin`, `read` and `round` 19, 17 and 12 times; on
a replica 70, 30 and 50, the writer at them 20, 19 and 15 times, and 23
images taken. That is 13 s of one core of a debug build for a primary's
and 14 for a replica's -- its graphs narrow (`m` 4, `ef_construction`
16), where the default's width cost a seed with a graph seconds at every
open and graph phase (seed 7: 46 s, now 1.7) -- and adds 4.4 s to `cargo
test -p fennec-core --lib` here: 119.5 s with it against 115.1 without on
the means of three runs each, interleaved, each begun at a 1-minute load
of 2.2 to 2.5 with nothing else running (116.4, 121.9 and 120.1 s with
it; 118.0, 113.7 and 113.5 without), 36 s more of the suite's 755 s of
CPU; the slowest run with it 8.4 s past the quickest without.
`.github/workflows/model.yml` runs 1 000 a side in each job of its weekly
run, 8 000 a side a week in each build. `FENNEC_COMPACT_MODEL_SEEDS`,
`_FIRST` and `_SEED` choose them, and a failing seed prints what differed,
the steps before it and the line that runs it again -- a panic its message
and the line alone. Its first run, against #738's head, took 2 790 seeds a
side and found nothing, nor did 2 000 a side at opt-level 2 here, nor
1 000 a side from seed 5 000 after its review (162 s on two cores; 1 954
and 1 633 compacts swapped, 1 046 and 1 367 refused, 524 images taken).
Each of these mutants fails within the default seeds: no drop
written for a collection made and dropped meanwhile (`Beside::let_go_of`,
the first run's: a primary's seed 3, a replica's 6), a finish copying none
of the last round's writes (seed 0), a refused compact leaving its side
file on disk (seed 0, by that check alone) or the database marked as
writing one (seed 0), a replica's applied writes kept from the compact's
tails (`apply` noting the change ring alone: a replica's seed 0, the
primary's 40 passing); and four the model passed before its review: a
round leaving the tail of a collection made and dropped meanwhile on the
list (seed 1, by `maintaining` alone), an image adopted that marks no tail
(`Tails::all_changed`: a replica's seed 12 -- adopted after the turn's
records, the image held no row the replica lacked), a compact refusing
whatever it has to carry (by the count alone: none of the 80 beside the
writer swapped carrying a write), and a graph round linking none of the
writes it looked up (seed 3).

### The graphs off the lock

**A maintenance reads no document from the file under the lock.** Until
this change a compact rebuilt each graph holding tombstones from its
documents' vectors read under the read lock (`begin_graphs`,
`Store::read_field` a document at a time), and `create index` read its
field so (`begin_index`) -- every release that maintained beside the
database, 0.1.5 to 0.2.0; #684 made the rewrite past the page cache fast
and left this phase as it stood. Past the page cache each read is a fault.
In the P6 soak's dry run 5 -- a server and its replica in containers of
512 MB, `--sync 250`, a 2 GB file of 1 GB live, 20 000 `docs` of a
`vector<16> @hnsw` among a million records -- each compact held its
server's read lock 5-6 s: its writers and its syncer waited behind it,
and `RwLock`, which holds a new reader behind a waiting writer, held
every reader too. On the primary `durable` stood still, so the replica,
which is sent only what is on disk, received nothing, and the reads
waiting on it for a write (`Fennec-After`, 5 s) were answered 504, 14 and
25 in the two compactions' minutes; on the replica the follower waited at
its write lock, and every read behind it. The log said 3.9-17.1 ms under
the write lock: the swap's alone. The graph phase runs before the
rewrite, so its faults were the docs' records pushed out by the million
records' reads and writes, not by the compact's own read.

Now the read lock takes only what is read from: the collection's store
as a pinned read takes it (`Store::pinned`, `maintenance::Taken`) -- the
records in the file and the segments shared, the id index copied, 12
bytes a row, 240 KB for the soak's docs, and the stretches of the file an
image writes from left out, which a read by id never asks for and a
mapped tail of single writes holds 16 bytes of a write (`Store::clone`,
which the first cut took, copied them) -- and the tail's token. Its id
index is charged to the pins' budget while it is held, as a pin's is
(`PIN_BUDGET`): a long read that would take the budget past it runs under
the lock meanwhile, and the maintenance itself never declines, since
reading under the lock is what held the soak's server. So it is held
while it is read, and no longer: a compact takes each graph's store and
token just before that graph's read (`begin_graph`, the graphs named
first by `graphs_rebuilt`) and lets the store go, its charge with it,
once the vectors are read, before the graph is built. The second cut
took every collection's at once, and a collection's charge stood through
the builds of every graph before its own -- minutes of them. The charge
is the id index's capacity, 12 to 24 bytes a row, against a budget of
256 MiB no flag changes: past 5.6 to 11 million rows, fewer with other
pins open, every long read of a collection whose graph was still to come
ran under the lock for that while -- the stall pins are there to
prevent. A probe with the budget at one and a half collections' id
indexes saw a pin admitted before the compact, declined during its read
and admitted after. Counted without declining pins, the charge would
have let the pins past the memory the budget bounds; held through the
read alone, it bounds it, and a pin is declined only while a graph's
vectors are read, never through a build. The
rewrite's stores are another matter: each is cloned whole, uncharged, as
the store the swap puts in place, held through the whole rewrite --
charged, it would decline long reads for as long. The values are
read from that store with no lock held (`IndexCopy::read`). A record
there never moves: the file is only appended to, a compact's swap renames
a new file over it while the store keeps its mapping (on Windows its
views), and a write to a segment it shares copies it first
(`Arc::make_mut`) -- read into memory alike. The graph is built, then
caught up with the writes made meanwhile in rounds (`catch_up_graphs`),
as the rewrite's are copied: a round's ids drained from every tail at
once, their documents looked up 4 096 at a time under the read lock
(`Store::snapshot`) and read after it (`store::field_at`), each linked
with no lock held -- taken out and put back for a compact, as
`finish_graphs` took them, and for `create index` a node holding the
vector already kept, as `finish_index` keeps it. A round whose links cost
less than 64 at 768 dimensions (`GRAPH_DONE`) ends them, 16 at most. A
chunk that may take the graph past the nodes a graph holds
(`vector::MAX_NODES`, each write counted as a node: `past_nodes`) links
none of it, and the graph is refused (`Built::Refused`) -- a compact
keeps it as it stands, `create index` is refused naming the field -- as
the write lock refuses the last round's ([crates.md,
limits](crates.md#limits)); linked, its last node met `alloc_links`'
assert.

**The write lock links what 128 links at 768 dimensions cost, at most**
(`GRAPH_HELD`), the graphs' together: what was written during the last
round. A link costs about its dimensions and 64 more, times its
`ef_construction` over 200 and its `m` over 16 (`link_cost`), so that is
128 links at 768, 66 at 1 536, 33 at 3 072 and 1 331 at 16 at the
defaults, and at 768 dimensions 64 at `ef_construction` 400, 32 at 800,
32 at `m` 32 with 400 and 10 at `m` 48 with 800 (`held_links`). A single link took, at the median into a graph of 20 000
vectors (`VectorIndex::insert` timed alone, a document written over and a
new one a thousand times each, one core of an M-series Mac, three runs a
dimension, each begun under a load below 4), 0.08 ms at 16 dimensions,
0.15 at 128, 0.38 at 384, 0.82-0.89 at 768, 1.80 at 1 536 and 3.7 at
3 072, and 1.14 ms into one of 100 000 x 768 (the half millisecond a
vector a 100 000 x 768 build takes is its eight cores' wall time, not a
link's). The model is over by a fifth at 128 and 384 and under by as much
at 1 536 and 3 072, where each dimension costs a little more, so the
bound holds every writer 85-125 ms into 20 000 vectors at any of those
dimensions, about a third more into 100 000 -- under the 0.19-0.31 s the
rewrite's copy holds the soak's file. The second cut counted links alone,
128 whatever the dimensions: 230 ms at 1 536, 470 at 3 072 and 10 at 16.
The third counted dimensions alone, whatever the graph's settings, and an
insert searches every layer with a beam of `ef_construction`, measuring
each node's neighbours, up to `m` of them: into 20 000 x 768, one core,
release build, the median link of 600 took 0.91 ms at `m` 16 and
`ef_construction` 200, 1.47 at 16 and 400, 2.34 at 16 and 800, 3.65 at
32 and 400 and 7.87 at 48 and 800 -- 1.6, 2.6, 4.0 and 8.6 times the
default's, so 128 links held every writer 1.0 s at 48 and 800. The
product of the two ratios puts them at 2, 4, 4 and 12: a hair under at
32 and 400 (4.0 against 4.01), over the rest by 24-56%, so the bound
holds every writer 75-117 ms at each, against 116 at the defaults. Below
the defaults a link is counted at theirs, never less, as nothing was
timed there; past those timed the product is the guess, and `m`'s pruning
may cost it more than linearly where it is wide and the beam narrow. The
cost and its products are `u64`s, saturating: a 32-bit `usize` -- armv7
Android compacts beside its database too -- wrapped past 5.2 million ids
at 768 dimensions, and a round past it read as cheap. A graph whose one
link costs more than the whole bound -- at 768 dimensions `m` times
`ef_construction` past 409 600, `m` 16 with an `ef_construction` past
25 600 -- links none under the write lock: any vector written during its
last round keeps it, or refuses its `create index`.
Linking the last ones as a batch (`insert_batch`) instead was not taken:
its nodes do not see one another, so it is not the graph the rounds and
the read lock link in turn, and it is faster only by the cores a server
has. Where the links keep up with the vectors written, each round costs
less than the one before and the last leaves less than 64's worth; twice
that is room for a burst, and past it the writes outran the rounds. With
no bound the write lock linked whatever the 16th round left, without end
where they did. Past it a compact keeps the graph as it stands,
tombstones and all, for the next compact, and says so (`KeptGraph`, below);
`create index` is refused, its words saying why (`fell_behind`). A kept
graph misses no write: it is the live graph, which every write since the
copy reached as it landed. During a sustained ingest of vectors -- the
rounds link on one core, about 1 000 a second at 768 dimensions -- every
compact may keep it, and its tombstones grow until a quieter one.

**A rewrite's last copy has no such bound.** Its rounds shrink where a
write cost its writer more under the write lock than a round's copy of it
costs with none, and the write lock copies what was written during the
last round and during what follows it before the swap. This section said
the margin was the write's parse and encoding; but a server builds and
encodes a block's `put`s of `PREPARE_AT` (16) documents or more before the
write lock, a `POST /<name>`'s, `/query`'s or `/batch`'s
(`Database::prepare`, fennec-http's `early_put`), and asked whether into a
collection with no index such a write costs the lock no more than its
copy, so that the rounds need not shrink at all, it was measured
(`bulkhold`, a scratch program over `Database::maintain_held`: the soak's
2 GB file in `docker run --cpus 3`, its page cache dropped, each run begun
under a 1-minute load below 4, the rounds and the handover timed by a
patch that changes nothing else; beside the compact a writer putting
1 000 new 1 KB rows a block into the million records' collection, which
has no index but the id, built and encoded under the read lock and
landed under the write lock as a server lands them):

| writer | memory | rounds' rows | handover | the swap's rows | the swap |
|---|---|---|---|---|---|
| 10 000 rows/s | 512 MB | 119 000, 4 000, 0 | 20 ms | 0 | 6.6 ms |
| 20 000 rows/s | 512 MB | 207 000, 21 000, 0 | 184 ms | 4 000 | 25.6 ms |
| 30 000 rows/s | 2 GB | 257-362 000, 28-75 000, 3-16 000, ... | 48 ms | 2 000-4 000 | 10-29 ms |
| as fast as it went, 43 000-50 000 rows/s | 2 GB | 0.91-1.06 M, 259-299 000, 66-82 000, 17-24 000, 3-5 000, ... | 9.2-10.6 s | 549 000-621 000 | 3.8-6.4 s |
| as fast as it went | 512 MB | 666 000, then killed for memory | | | |

One run each at 10 000 and 20 000 rows a second and in 512 MB as fast as
it went, two at 30 000 and three as fast as it went in 2 GB, a run begun
under a load of 13 left out. The 1 000-row rounds after the shrinking
ones are a block a round, which `CATCH_UP_DONE` (1 000) does not end, so
the 16 rounds run out, at 10 to 45 ms each.

The rounds shrink: each copied a third of the one before or less, a
write still costing its writer under the lock several times its copy --
appended, put in the id index and noted -- with its documents built
before it. What does not shrink is the handover after them
(`Beside::hand_over`): no lock held, it points each store at the rows the
rounds copied into the side file, which the stores hold in memory until
then -- 1.46-1.70 GB of anonymous memory at the peak in the fastest runs,
and in 512 MB the first round's 666 000 rows were the end of the process.
Every write made during it the swap copies under the write lock: 9-11 s
of a writer's pace became 3.8-6.4 s with every writer and reader held
(the writer's own longest hold, under the same memory, was 3.3-6.3 s).
So it was on main too. A bound needs a design of its own: a compact
cannot keep the old file as it keeps a graph, and refused past a bound it
would be refused at every try beside a steady ingest, the file growing.
Handing the copies over round by round, which would bound both the
memory they hold and what the swap is left, is the likelier way, and is
left for later. A link
costs as much as the one the write that made it paid, and a block's puts
link on every core (`link_batch`), so a graph's rounds may not shrink at
all. A document a round cannot look up or read leaves a compact's graph as it
stood, as one the copy cannot read does, and refuses `create index`
(`BuiltIndex::broken`); one the rewrite cannot look up fails the compact,
whose new file would be without it. An index over several fields reads
its keys from a pinned store too; the other indexes' builds take
milliseconds and catch up under the write lock as before, each write a
read of a record just written.

**A compact of several collections asks every one before it places any
graph.** Asked as each was placed, a compact whose second collection was
dropped, altered or given an index by a second `create index` meanwhile
put the first's rebuilt graph in place and then refused -- and a round
had already drained the first's tail before it met the second's change,
so the graph lacked a write: a probe's held document 200's old vector,
which the graph keeper would then have saved. Every tail is drained
(`drain` hands back each, `None` for a changed one), a round meeting a
change ends the rounds, and `finish_graphs` refuses before it places
anything.

The graph kept is the one the read lock built, link for link, where the
writes made meanwhile land in one round; one written in two rounds leaves
a tombstone more, for the next compact. `maintenance::tests` hold it: a
writer gets through mid-read and between a round's lookups and its links
(`try_write` in a test seam, which fails while the thread holds the read
lock -- the read moved back under the lock fails it), a hundred documents
written over, one deleted and one made reach the graph, byte for byte the
graph the old way builds on the same seed (the copy as it stood linked as
a batch, the writes in id order after it), every live document's vector
and no other, as a rebuild at the end holds them -- in memory and over a
mapped file, its documents in the file and its writes since in memory;
with no write, a compact beside the database rebuilds the graph a compact
under the lock does, byte for byte. A document written in two rounds
holds its last vector; one written again unchanged keeps one node, and
one written with another's vector joins that node, as the read lock
built them; a block put back meanwhile reaches no graph; a second `create
index` beside the first refuses it, placing nothing; a compact of two
collections, the second dropped, altered or indexed once its graph's
store was taken, places no graph and leaves the first's as the writes
left it (asked one at a time, it fails), dropped before is refused as its
store is taken, and altered before both are rebuilt; a document a round
cannot read, or cannot look up (`Store::snapshot` refusing it), keeps the
graph and names it, the other collection's rebuilt; at 1 613 left at 2
dimensions a compact places its graph and `create index` its index, at
1 614 the compact keeps the graph as the writes left it, naming it, and
`create index` is refused -- at 201 and 202 so with `ef_construction`
1 600, and at 100 and 101 with `m` 32 too, `held_links` asked at the
settings timed, below the defaults, past the whole bound and at the widest
a schema takes, and a cost of `usize::MAX` links saturating; of two
collections left 900 each, the first's
graph is placed and the second's kept, the bound spent across them; and a
compact of three collections holds one collection's charge on the pins'
budget at each graph's read and none in its rounds, a long read pinned
beside each under a budget the three together would pass -- at the
second cut's head the first read held all three and the pin was
declined.

Every hold is timed (`Holds`, one `Instant` a hold) and handed back by the
maintenance that held them (`Database::maintain_held`,
`compact_when_due_in`): read off the database after it, as the first cut's
`last_holds` was, a `create index` finishing between gave its holds for
the compact's. The build's copy -- a compact's longest, one a graph --
its rounds' longest and its put in place, and a compact's file's copy,
rounds' longest and swap. With them the graphs a compact kept as they
stood (`Holds::kept`, each a `KeptGraph`: its collection, field and why,
`KeptFor` -- the writes its last round left, a document unread, or its
writes past the nodes a graph holds), since
nothing else says one was kept: the answer to `compact` carries no holds,
and a kept graph answers as it did. `--auto-compact`'s line and the one a
`compact` or `create index` sent as a statement writes are one shape
(`link::said_beside`): `<what>: <done> in <took>, the lock held <longest>
at most (<each hold>)`, then ``; graph `<collection>.<field>` kept, <n>
behind`` (or `a document unread`, or `its writes would pass 4294967295
nodes`) for each graph kept, `--auto-compact`
naming the file or tenant, a statement itself and its request id after.

*Measured* (`graphhold`, a scratch program over `Database::maintain`:
the soak's shape -- a million 1 KB records each written over once at a
random key and the 20 000 docs 50 000 times, 2 088 MB of 1 028 live, the
graph 50 000 tombstones -- opened in `docker run --memory 512m --cpus 3`
after the VM's page cache was dropped, beside it a writer (95% records,
5% docs) and a reader by id, each at a steady rate and its latency taken
from when its op was due, and a syncer every 250 ms, as `--sync 250`; a
compact begun 20 s in; main, its holds timed by a patch that changes
nothing else, against this change, in ABBA order, each run started under
a 1-minute load of 4). At 300 writes and 600 reads a second, which the
container keeps up with, six runs a side:

| | main | this change |
|---|---|---|
| the build's copy (read lock) | 933-2 474 ms | 12.5-27.8 ms |
| its rounds' longest (read lock) | -- | 0.9-3.1 ms |
| its put in place (write lock) | 9.8-21.8 ms | 6.0-12.5 ms |
| the file's copy (read lock) | 208-307 ms | 191-244 ms |
| the file's rounds' longest (read lock) | 55-124 ms | 60-163 ms |
| the swap (write lock) | 1.9-3.6 ms | 2.5-6.5 ms |
| a writer's longest wait for the lock | 0.93-2.47 s (median 2.33) | 0.19-1.14 s (0.50) |
| a reader's longest wait | 0.93-2.78 s (2.33) | 0.24-0.43 s (0.28) |
| the syncer's longest wait | 0.69-2.24 s (2.08) | 0.09-0.84 s (0.45) |
| a write's latency at most | 1.16-4.49 s (3.12) | 0.23-2.47 s (1.30) |
| the compact | 11.9-17.0 s (14.3) | 12.1-20.3 s (16.7) |
| peak anonymous memory | 125-143 MB | 133-138 MB |

At 1 500 and 1 500 a second, past what the container keeps up with (four
runs a side): the build's copy 1 020-2 881 ms against 12.8-16.7, a
writer's longest wait 1.02-2.88 s against 0.36-0.73, a reader's 1.16-3.03
against 0.36-0.72, the compact 14.4-20.2 s against 16.4-22.6, with 6 100-11
050 writes during it against 9 800-13 370.

What waits now is the workload's own: a read or a write that faults
under the lock holds it as long. Outside any compact the same runs'
writer waited up to 0.07-0.75 s on either side, and held the lock itself
up to 15-91 ms (74-193 during a compact, which reads the file beside it);
the syncer held it 0.1 ms at most. The compact takes a little longer by
what it no longer stops: the writes and reads go on beside its reads, and
it reads beside their faults. The file's copy -- `begin_beside` cloning
the million records' id index, 12 MB, under the read lock in a container
short of memory -- is now the longest hold, 0.19-0.31 s, on main as here;
it is the next to take off the lock.

Taken as a pinned read takes it rather than cloned whole, the build's
store holds the read lock 0.8-2.6 ms where the clone held it 13.0-18.2:
the same runs, four a side against the clone, in ABBA and then BAAB
order, each begun under a 1-minute load of 2.5 to 4 -- the clone copied
the docs' stretches of the file as well as their id index. The rest moved
with the runs alone: the rounds' longest 1.2-1.8 ms against 0.7-1.2, the
put in place 6.0-10.5 against 6.3-8.4, the file's copy 186-244 ms against
191-229, the swap 3.7-6.0 against 3.0-3.6, the compact 12.1-20.0 s
against 13.1-16.4, a writer's longest wait 0.18-1.25 s against 0.59-1.71
and a reader's 0.24-0.91 against 0.25-0.79 -- the workload's own faults
and the file's copy -- and peak anonymous memory 133-139 MB against
128-143. Nothing on a write's path moved:
copies of the gate's `core-put` and `file-open`, counted over 16
identities a build against main (`make instr-compare`'s means), read -40
instructions an op (standard error 32) and +0.26% (standard error 0.74%),
each inside two standard errors; the first cut read +44 (23) and -0.56%,
a compact beside the database of 5 000 vectors of 8 -0.07%, and a traced
`put` ran 12 instructions more of its own code, in `HashIndex::add`, which
this change does not touch.

## Compaction

**A file compacts itself once half of it is dead** (`engine/garbage.rs`).
An update appends the whole record and leaves the version it replaced dead
until a `compact`, which nothing ran on its own: under YCSB's updates a
million 1 KB records grew a buffered file to 4.7-6.5 GB on an 8 GB machine,
a live record a few to a page among dead ones, and one read in five waited
for the disk (C at one thread 30.1k ops/s, 443k over the file freshly
loaded). `Database::garbage` is the file's bytes as written (`appended`)
against the live records' (`Store::live_bytes`, `total_bytes - dead_bytes`,
which the stores counted as writes landed already and an image's index
carries: [whole frames](#dead-bytes-are-whole-frames)) and
what the last compact kept besides the documents (`kept`: schemas,
counters, graphs, the file less every record the stores hold -- the
versions a compact beside the writes copied and saw written over are dead,
and counted as kept they left a 307 KB file of 53 KB of rows not due
again; and a graph's record leaves it once a rebuild drops the graph it
holds, [worn graphs](hnsw.md#worn-graphs)) -- a sum over the collections, nothing added to the write
path: a lone put, put over and del measured 570/700/532 ns in memory either
way, and 666/797/595 against 660/785/593 over a mapped file, inside the base
build's own spread. `CompactPolicy` is the one rule (half the file dead and
64 MB, `compact_due`), `compact_when_due` a look under the read lock and a
compact beside the database, `Compactor` a thread that looks every 5 s;
what lets the database go -- the `Compactor`'s drop, a tenant's release, a
shutdown -- stops a host's compact in its graph phase, writing nothing
(`compact_when_due_until`, [worn graphs](hnsw.md#worn-graphs)). The
look waits for a write under way: under `try_read` 10 looks in 12 runs of
`make compact-bench` found the lock taken and put a due compact off 5 s,
the file growing 100-160 MB a second meanwhile.
`fennec_http::link` runs one thread over every database the process serves
(`--auto-compact <ratio>|off`, default 0.5), apart from the graph keeper so
its graphs do not wait out a compact of a gigabyte; the native library
starts a `Compactor` a file (`FENNEC_OPEN_NO_AUTO_COMPACT`); a replica and a
following tenant compact too, since `may_write` lets a compact run there and
their files grow with every update sent, and an image adopted during a
maintenance marks every tail changed (`Tails::all_changed`), or a replica's
compact put back what it copied before the image -- and ends a compact at
its next look ([an image ends a compact](#an-image-ends-a-compact)). The
browser has no thread: `snapshot` writes the live records alone, so a
page's persisted image drops
them, and its memory keeps them until it reloads. The swap was the cost:
the writes made during a 4-6 s compact of a 1 GB file, 200 000 records, were
copied under the write lock (409-811 ms); they are copied in rounds before
it, the ids drained from the tails at once and their documents looked up
4 096 at a time under the read lock and copied after it (`Store::snapshot`:
a payload in the file by its place, which an append never moves, one in
memory copied out; 95-245 us held at the median, 3.1 ms at most) -- copied
under it, one round of 408 708 held the readers 592 ms behind the waiting
writer, and with its pages touched first a writer at 170-180k updates a
second ran at 1.5-37k through the worst 100 ms of a 1.2 GB file's compact,
83-144k now -- until a round finds fewer than 1 000. The rounds' frames are
handed over to the side file before the swap (`Beside::hand_over`; left to
the first write after it, 400 MB under the write lock, 158 ms), every page
of the new file is asked for 16 MB at a time ahead of its reads and read in
before it (`fs::touch`, `MADV_WILLNEED`, Windows' `PrefetchVirtualMemory`: a fault at a time a 1.2 GB file
took 3.0-3.3 s on this 8 GB Mac, the writer beside it at 11-15k, and its
pages were out of memory again by the swap, the 2 s after it at 21-39k;
asked for, 0.6-0.8 s and 90-150k; left to the readers, the read p50 went 2
-> 100 us for two seconds), and the stores it replaces are dropped after the
lock (their unmapping was 10-15 ms of it); the file they mapped is let go
of a step at a time once nothing maps it ([a replaced file let go of in
steps](#a-replaced-file-let-go-of-in-steps)). Under the lock: the last few ids,
the side file's fsync and the rename, 6.1-12.6 ms over a 1 GB file and
13.7-15.7 durable (`make compact-bench`: 5M updates of a field over a
million 1 KB records from one writer, buffered, the file 1.03 -> 2.1-3.0 ->
1.1-1.6 GB three or four times where it reached 6.2 GB without, and after
the updates 435k reads/s from the first second where the 6.2 GB file
started at 19k and took 25 s to 400k). Over nine runs each in turns, the
median 100 ms of a compact went 27.1k -> 30.6k, its worst 1.1k -> 3.6k, a
compact 10.9 -> 7.8 s, the reads during it p99 2.3-6.5 -> 1.3-5.3 ms; at
250 000 records, whose file fits, 143k -> 153k, the worst 16.9k -> 129k
against 180k with none, a compact 1.0 -> 0.3 s, the reads p99 0.5-1.3 ->
0.14-0.35 ms and 52 -> 18 ms at most. Paced to half and to a quarter of its
speed a compact left the writer where it was (30-35k) and took 56 and 95 s
against 10; at utility QoS its reads were throttled behind the writer's and
it took 138 s; with its side file uncached (`F_NOCACHE`) in a compact that
began once the file had outgrown the cache (below), or at utility QoS for
the CPU alone, nothing moved. A database
read into memory compacts beside itself too, the live records copied into
fresh segments with no lock held; it used to copy them under the read lock
and build every index again, though the indexes are keyed by id.

A compact walks a collection's ids four times -- `Store::live_len` for the
data record's length, `image_index`, which asks `live_len` again, and
`write_live` -- and each takes every id's location from the walk itself
(`IdIndex::walk`), as `Store::compacted` and the copy in turn's buckets
do; `relocate_live` and the copy's `places` walk the dense slots
themselves. Each walk took the ids alone and looked each one up again: 64
instructions a row of the perf gate's `file-compact` as CI counts it
(x86_64 musl), 36 of them `live_len`'s, 12 `image_index`'s and 16
`write_live`'s. `file-compact` went 7.74 -> 7.10 million (-8.3%; aarch64
-7.4%), `core-lookup` 0.9% under main (aarch64 0.1%), and no other
workload above main's by more than 2 instructions an op. The walk's
`next` walks the dense slots and nothing else while they last, the
sparse ids asked for out of line (`Apart::next`), and the walks that give
the ids alone (`Store::iter_ids`, `ids`) are the same walk.
`store::tests::the_walk_gives_each_id_its_location_in_the_order_ids_came`
holds it to the walk before, a lookup an id, and a program writing one
file through checkpoints and each kind of compact -- under the lock,
beside the database, in turn -- wrote main's files, byte for byte. How
the sparse part hands its pair back moved the walks by as much as the
lookups: a `Loc` by value came back through memory, and every caller's
loop stored each dense slot's location there too (-7.1%, aarch64 -6.2%);
handed the walk's parts rather than its place, the slots stayed in
registers that x86_64's loops then spilled (-6.6%, aarch64 -7.1%); by
reference the pair comes back in registers. The code shrank: built as
CI's build job builds them, `.text` lost 5 568 bytes of `fennec`, 2 880
of `fennec-server` and 5 536 of `make small`'s, each file 4 096 bytes
smaller; the browser module grew 161 bytes raw, its gzip and brotli
inside the noise (+3, +28).

### A compact asks for its room

**A compact asks its volume for its room before it writes**
(`Database::room_to_compact`, `engine/garbage.rs`). It writes its new file
beside the old one, which stands until the swap, so it needs the new
file's bytes free (`Database::compact_room`): what `image_into` writes,
bounded from the counts the database keeps (below). Nothing
asked before an outside review found it on 19 December: a compact that
could not fit wrote its side file until the volume was full and then
removed it -- a server's compacter tried again at every look, 5 s apart --
and meanwhile the database's own append, or its sync log's, could meet the
full volume, a storage error that stops every write until the file is
opened again (the root's *A storage error stops writes*). On a 256 MiB
tmpfs, 32 MiB live and 64 MiB dead with 28 MiB free, that is what
happened: `could not compact: io error: No space left on device`, then a
writer beside it answered `No space left on device` and `sync error`
(`small_fs::an_auto_compact_with_no_room_is_refused_before_it_writes_and_writes_go_on`
with the check taken out).

It asks three times, one `statvfs` each: before its graph phase
(`graphs_rebuilt`), since a compact refused after it rebuilt every graph
with a tombstone for a rewrite it could not write, at every look; again as
its side file is made (`begin_beside`), since the graph phase can take 50 s
at 100 000 x 768 while writes land; and under the lock before any store
changes (`Database::compact`), where a new file the disk filled fails the
database. Short of the room it is refused as `Error::Io` beginning
`NO_ROOM` and naming the bytes it needs and the bytes free -- the one error
type carries its numbers in its words, as `Unmet`'s count does -- nothing
written beside the file and the database not failed; a server answers it
507 (`api::status_of`), and its compacter counts and logs it as every
refusal (`fennec_auto_compactions_refused_total`, logged once while one
for room stands, by its kind: its numbers move with every write, and
compared whole they logged it at every look, 5 s apart, under 20 writes a
second -- `link::refusal_kind`) and asks again at the next look, which
costs the `statvfs` alone.

Beyond the new file it keeps an eighth of it free, 16 MiB at least
(`ROOM_LEAST`): the writes made meanwhile land in the old file as they
come and in the new one as the compact catches up, and a compact takes
about 2.1 s a gigabyte, so the eighth holds a steady 30 MB/s of writes
through it and grows with the file as the compact's time does. A fixed
reserve such as `fs::release`'s gigabyte (the room between two looks) would
refuse every compact on a volume of a few gigabytes, and the file there
then grows until the volume is full anyway: a refused compact gives back
nothing. The price is a compact that would have fit by a few MiB refused:
with the check out, the same test's first shape -- 8 MiB live on 16 MiB
free -- compacted to 8.9 MB in 0.16 s, where the rule asks about 18 MB.
Where the new file is smaller than 16 MiB, it keeps the file's size free
instead: a 2 MiB app database half dead on a phone's last 10 MiB was
refused at every look, the file growing, where its compact writes 1 MiB in
about 2 ms.

The new file is bounded from what the database counts, no record read,
since a short count is the failure the check is for. A first version
asked the live records and what the last compact kept beside them
(`Garbage::kept`, the writes `CompactPolicy::due_in` counts), and the
review of its pull request found it short twice, each meeting `ENOSPC`
under the lock on a 256 MiB tmpfs, which fails the database. A `compact
small` copies every other collection whole, dead records and all
(`image_into`'s `image_len`): with `big` 32 MiB live and 64 MiB dead it
asked 50.3 MB and wrote 96.1. And `kept` is 0 after an open, so the first
compact after one counted neither the index behind each collection's
counter nor the graphs' records: 6 000 000 ints asked 79.6 MB with the
reserve and wrote 80.8. So each collection counts its data record -- live
where it is compacted, whole where not -- and its index's most
(`Store::image_bound`): an entry's three varints, the steps of the ids and
the lengths each bounded by Jensen's inequality over `1 + log2(x) / 7`, a
varint's bytes at most and concave, from the counter and the data's
bytes, a live entry's place a byte and a whole one's as wide as the
record. At 150 000 small ints it asks 1.84 MB for a file of 1.78 (the
first version 1.33). Each graph counts its record's most
(`VectorIndex::record_bound`): every level-0 list at its longest, `m0`
links, and the lists above it twice the `n / (m - 1)` its levels average
and sixteen more, since a compact under the lock rebuilds a graph with
tombstones, drawing levels afresh, and links what waited -- 0.34 MB
asked for a file of 0.27 at 3 000 x 4, where the first version asked 0.07,
the graph never in the file before. Exact counts were the other way: a
walk of every collection's index and every graph's lists under the read
lock, as long as the rewrite's own, three times a compact. Held by
`an_image_bound_holds_what_the_image_writes` (five shapes of store, live
and whole), `a_record_bound_holds_the_record_and_its_rebuild` (`m` 2 to
16, worn and rebuilt) and the two `room_tests` that compact for real and
compare the file: each fails with its term taken out.

The volume is asked through the file's directory, opened for the asking
alone (`fs::free_in`; on Windows with no access asked, backup semantics),
never through the sink's own handle, whose lock a durability holds through
its fsync, nor by opening the database's file again, which on Windows a
rename over it would meet. Every sink that wraps a file's passes
`Sink::free_bytes` on (`lock::Holding`, `replication::Tee`), held by
`a_sink_holding_its_lock_passes_every_call_on`; one that cannot say --
the browser module's, where it is `cfg`'d out, a sink in memory, a file
system `fstatvfs` does not answer -- compacts as it always did. The same
`statvfs` is `/_metrics`' `fennec_disk_free_bytes`, a scrape's, for the
file's volume or `--dir`'s: the kit installs no node exporter, and its
alerts read it (`FennecDiskFilling`, the last hour's pace full within four
hours) beside the refusals (`FennecCompactionsRefused`, refused at look
after look for 20 minutes).

Held by `engine::garbage::room_tests` (an injected volume, `fs::FREE`: a
byte short of the room refused under the lock and beside the database,
before its graph phase and again at its side file, nothing beside the
file, no compaction counted and writes going on; to the byte, it runs),
`link::tests::a_compact_with_no_room_is_refused_counted_and_logged_once`
(a write between two looks, the room asked moved, logged once), and on a
real full disk by `tests/small_fs.rs` -- `make enospc-test` in
Docker on a 256 MiB tmpfs, CI's Linux test job on one it mounts -- which
also holds a full disk under `--sync always`: the write the kernel refused
and every one after it refused, reads answered, and every answered write
there after a restart, each row whole.
What it costs: one `free_in` -- the directory's open, `fstatfs` and close
-- took 10.6 us on an M-series Mac's APFS (the best of five runs of 100 000
calls), so a compact beside the database pays two, about 21 us under the
read lock, and one under the lock one, under the write lock it holds
through its rewrite anyway; nothing is on a write's path. `make compact-bench` at its smallest, `--records 250000
--updates 1000000 --after 5`, three runs a side alternating with main
(load 1.9-3.1 on 8 cores): the compact after the updates, 1 292 MB to
257 MB, took 0.50 and 0.35 s on main and 0.33, 0.36 s here, the write lock
held 9.5 and 13.0 ms against 11.2 and 16.1 -- the noise of a 10 ms hold; the
other runs' compacts began during the updates and compare with nothing.

### An image ends a compact

**An image adopted while a compact runs beside the database ends the
compact at its next look** (`Replaced`, `engine/maintenance.rs`), nothing
of it kept: its side file removed, the stores it took of the old file let
go of -- and with them the old file's mapping, which the file's release in
steps waits for ([below](#a-replaced-file-let-go-of-in-steps)) -- and the
database not failed. A replica's compact is the one it meets: its primary
sends an image where it no longer holds the writes the copy missed, and
the image replaces every collection whatever their names
(`Database::take_contents`).

The compact used to learn it at its end. The adoption marks every tail
changed, and a tail is read where a round drains it under the read lock
(`catch_up`, `graph_round`): a rewrite's first round comes once its new
file is written whole, so the compact wrote a side file as large as the
compacted one from the file the image had replaced, and only then was
refused ("the collections changed while they were compacted"). In the P6
soak (p6f, `--sync always`, the primary killed every 30 minutes at 80% of
its load), the replica took an image at every restart, and at 10 of 15 its
own compact of 2 GB was running: begun 19 to 32 s before the kill, it ran
41 to 61 s, ending 20 and 34 s past the image at the two restarts read
closely, and while one ran the replica's catch-up after the image applied
2 139 changes a second against 2 557 with none beside it.

Now the images adopted are counted where the compact reads them with no
lock held (`Tails::images`, made at the first compact's ask so a database
that never compacts beside itself allocates nothing), and each compact
takes the count as it begins (`Database::replaced`). A look is an atomic
load and a compare, and where no image came that is all it costs; the
write path pays nothing. The compact asks:

- in the graph phase, where its stop is asked -- every `STOP_EVERY`
  documents read, between a graph's batches, before each round, under
  the write lock before a graph is placed -- and where a graph's
  collection is gone as its copy is taken, which an image may have taken
  with it;
- as the rewrite begins, under the read lock, before each graph's record
  is taken (`Database::begin_beside`): an adoption waiting on the write
  lock the graph phase placed its last graph under gets it first, and the
  graphs of the image's database -- 75 MB of the soak's -- were written out
  before the first look after;
- in the rewrite, before each collection and every `ASK_EVERY` (1 MiB) of
  what it reads, copies or writes: a collection's dropped values
  reclaimed, or one held in memory copied whole (`Store::reclaim`,
  `Store::compacted`, told the bytes read); a collection's records written
  into the side file through one `Asked`, which looks every `ASK_EVERY`
  bytes whichever record they fall in and writes a long one in pieces up
  to each look -- the index of their frames, about 4 bytes a document (40
  MB at 10 million) written once its walk in memory is done, the data, and
  each graph's record, the P6 soak's worn graph one write of 75 MB. An
  `Asked` made anew for each record let two looks come as much as 2 MiB
  apart, and the index went out unasked;
- in a copy in turn, before its scratch file is made and the side file
  settled for the deal -- past the page cache on Linux that settle is the
  side file's sync, which waits for the step under way and syncs up to 64
  MiB more -- every `LOOK_EVERY` (1 MiB) of the old file it walks, dead
  records or live, which writes nothing into the side file while it deals
  into its scratch file (`ImageOut::go_on`, `Store::each_standing`),
  before the scratch file's sync, before each bucket is read back from it
  and every megabyte of the read back;
- around the side file's sync -- past the page cache seconds of it, after
  which every page of the side file was read in for nothing -- and before
  each 16 MB step of that reading in (`fs::touch`'s stop: 600 MB of it ran
  0.3-0.4 s past an image adopted as it began);
- at each round of catching up, before each chunk of 4 096 documents and
  every megabyte of them copied and written -- a replica's first round
  holds every change applied while the side file was written, 10^5 at the
  soak's pace -- and before the round's sync;
- before the handover, under the write lock before the swap, and before
  each step of reading the new file in once it is in place, past the page
  cache, which an image adopted since replaced.

What runs on past a look is a sync under way -- the side file's, a
round's, the scratch file's -- a 16 MB step of reading in, a record longer
than a megabyte read back from the scratch file whole, and a walk of a
collection's index before its copy, which reads no record (`live_len`,
`image_index`). A named statement's record, its text, is asked at the sync
that follows. A deal or a bucket's read back ended so is never taken for a
scratch file that failed: the walk by id that follows one would copy the
old file all over again. The graph phase's look is the stop's own, so a
compact told to stop and one whose database was replaced end at the same
places; told by the image, it says so (`replaced_while_compacted`) rather
than end in silence as a stop does, and a server's compacter logs it in a
line of its own, not counted as a refusal. The server tells it by what
the compact returned (`ended_by_image`, `link::compact`): told at first by
the count of images adopted since the compact began, any refusal after an
image read as the image's -- a side file the disk refused as one came in,
the volume at its fullest then, holding the old file, the image coming in
and the side file at once.

Every look is held by a test that adopts an image there and finds the
compact ended at it, and every point just before a look by one that finds
the next look ended it
(`an_image_adopted_while_a_replica_compacts_ends_the_compact_at_its_next_look`
and the two beside it, `link::tests`, `store::in_turn::tests`): each look
taken out, its test fails. The unit tests look every 4 KiB, a few of their
records, so that the looks are met; the shipped mebibyte of `ASK_EVERY`
and `LOOK_EVERY` is held by tests that ask for it (`store::ship_looks`):
a rewrite of 4 MiB looks exactly a mebibyte apart, from its first record
to its last (`a_rewrite_looks_every_mebibyte_it_writes_as_shipped`), and
a walk of 6.3 MiB six times, three of them before its first live record.
A test adopting at a look taken under a lock -- `copy` under the read
lock, `swap` and the last writes' `framed` and `copied` under the write
lock -- finds the lock taken: `copy` and `swap` are held by the point
before each, and the last writes' looks are the rounds' own, which no
image passes once `swap` has.

Measured with a program (not kept) adopting an image, as a replica's
follower does (`adopt_side`), into a mapped, following file of 1.2 GB --
600 000 records of 1 KB written twice -- while `compact` runs beside it,
its pages in the cache, on this 8 GB Mac with the 1-minute load under 4,
main and this change taking turns, three runs each: walked by id, the
image 0.42-0.48 s in, the compact ended 0.33-0.51 s after it before
(0.07-0.13 CPU s, 25 000-37 000 faults that read the disk) and
0.023-0.031 s after (0.02-0.03 CPU s, 204 faults at most); copied in turn
(a room of 256 MiB assumed), the image 0.53-1.10 s in, 1.21-1.60 s before
(0.35-0.40 CPU s) and 0.021-0.045 s after (0.02-0.04 CPU s). Before, the
time is the rest of the rewrite, which scales with the file and the disk
-- the soak's replica, 2 GB in a container, ran 20-34 s past its image;
after, a megabyte of copying, walking or writing, or a 16 MB step of
reading in, past the image at most, and a sync where one was under way.
Three of the looks were found by measuring: asked at each buffer a deal
wrote alone, a file's dead first half wrote none, and the compact ran
1.3-1.7 s past the image; asked before the side file's sync alone, an
image adopted during the sync or the reading in after it left 0.3-0.4 s
and 20 000-34 000 such faults. The rest were found by a review that
followed each stretch between two looks: a round of catching up copied
and synced every change applied while the side file was written, a copy
in turn read a bucket back and synced its scratch file unasked, and a
graph's record was one write; a second found the index of the frames
written unasked, the side file settled unasked before a deal, and every
graph of the image's database written out as the rewrite began. A
compact no image ends runs as before:
eight runs each way of the same file, no image, by id 0.102 s of user CPU
at the median before and 0.108 after (0.100-0.117 and 0.100-0.120), 0.209
and 0.205 of system, and in turn 0.262 and 0.260 of user, 0.367 and 0.370
of system. `fennec-server`'s code grew 7.3 KB (5 004.5 -> 5 011.8 KB,
`make size-report BIN=fennec-server`: `fennec_core` 6.6 KB, `fennec_http`
0.7) -- 2.7 KB of it the looks the review added, among them a second
native copy of `Store::compacted` and `Store::reclaim`, which take what
they ask -- its stripped binary 32 bytes; the browser module, which
compacts under the lock and asks nothing, 72 bytes raw, its gzip and
brotli inside the noise (+117, -76). With the second review's looks the
stripped `fennec-server` is still 32 bytes over main's (7 322 576 ->
7 322 608, both built here with the pinned 1.100.0); they are code of the
side file's rewrite alone, which the browser module does not build.

Rejected: reading the tails at those looks, under the read lock -- the
graph phase asks its stop under the write lock as well, where a read lock
would wait on itself; a lock the adoption takes to wait for the compact,
or to tell it -- the adoption, which holds the write lock, waited out the
rest of a rewrite, or both waited on each other; asking a host's stop in
the rewrite as well -- a close would then end a rewrite begun, which the
[worn graphs'](hnsw.md#worn-graphs) rule lets run to its end; and every
refusal of a compact turned into this one once an image was adopted, in
the engine or in the server's log -- a side file the disk refused would
then read as the image's, and a look dropped from the graph phase would go
unseen, its refusal at the round saying the same; a variant of `Error` of
its own for the image's end -- the browser module carries every variant's
drop, `Clone` and `Display` (`Error::Unmet`'s 1.3 KB), and the C ABI and
the HTTP status would grow a case for an end no caller asks for: it stays
the query error it was, its words told apart where they are made.

### Dead bytes are whole frames

A version written over or deleted adds its whole frame to `dead_bytes`,
head and payload, the head's length worked out from the id and the
payload's length as `put_uvarint` writes them, each the shortest
(`store::dead_frame`). So `Store::live_bytes`, `total_bytes - dead_bytes`,
is the live frames to the byte -- what a compact writes of the documents,
`Garbage::live`, and `fennec_data_bytes` (`CollectionStats::live_bytes`),
read at a scrape with no walk of the index: through appends, a block put
back, the walks a load makes in memory and in the file and an image's
index (`store::tests::the_live_bytes_are_the_live_frames_to_the_byte`),
and over HTTP against what a compact keeps (fennec-server's
`the_data_bytes_are_the_live_records`). Through 0.2.0 a version written
over or deleted left its payload's length alone, its head of 3 bytes or
more counted live -- that test's 250 rows of 3 409 bytes, 200 of them
written over three times and 50 deleted, read as 5 628 -- and
`fennec_data_bytes` (`fenec_data_bytes` from 0.1.5 to 0.1.12) said
`CollectionStats::bytes`, every record dead or alive, where its help and
the monitoring page said the live ones: a P6 soak's server said 1 907 MiB
of a 1 950 MiB file just before it compacted at half dead, and the page's
alert, `dead / (data + dead) > 0.5`, could not fire.
`CollectionStats::bytes` keeps its meaning, every record's bytes, which
the browser module's `stats()` answers as `bytes` and @fennecdb/cloudflare
reads as what the module holds (`held`); the shell's `.stats` says the
live and the dead apart, as the studio's sidebar does.

An image an older build wrote carries the payload count in its index,
which an open takes (`adopt_index`): such a file's live bytes are high by
its dead versions' heads until its next compact, where a walk of the frames
counts them whole. `Store::live_len` still walks the index for the length
`write_live` writes: a file's frame may hold a varint longer than the
shortest, which no writer here makes and `dead_frame` would count short,
and a length that is off makes the record after the data one unreadable.
What it costs: a put over a row runs 14 instructions more of fennec's own
code, all in `Store::append_onto` (the 530th put of `replays` traced by
function against main, `make instr-compare TRACE=fennec_http::handle`:
9 104 -> 9 118 of the request's 17 983). Over eight identities a side,
`put` read +57 instructions a request (+0.27%) and `batch`, 100 rows
written over a request, +2 611 (+0.26%), each inside two standard errors.
A varint's length is protobuf's `(log2 * 9 + 73) / 64`
(`store::varint_len`), an add and a shift: with `div_ceil(7)`, which
divides, the put's own code was 29 more, and `after`, which an image's
index asks once a document as it is written and as an open takes it, is
cheaper by as much. The browser module grew 91 bytes, `dead_frame` held
once there (`inline(never)`), where a copy in each of its three callers
grew it 141; on aarch64 macOS fennec-server's code grew 128 bytes and
`fennec`'s shrank 128, both files the same size to the byte. CI's perf
job holds the cost.

### The id floor

**A collection's id index sheds its dead ids alike, in memory.** The
index (`IdIndex`, `store.rs`) is a dense array of locations, 12 bytes a
slot, beside a map for the ids too far from it. Through 0.2.0 the array
spanned id 1 to the highest id, so a collection whose ids climb while its
oldest rows go -- `sessions` under `@ttl`, a queue, an outbox -- held a
slot for every id it ever gave: at 55 ids a second, 57 MB a day for a
few thousand live rows. Nothing gave it back while the process lived: a
compact's relocation kept the array. An open laid ids past the gap from 1
out in the map, which holds the live ids alone, so the leak was one
process's life.

Now the array is a suffix of that array -- main's, below -- ending where
it ends and starting at a floor, at first 1, `dense[id - floor]`: a
lookup is still a subtraction and a compare (`IdIndex::slot`), and the
sparse map holds the ids main's holds, under main's floor of its own
(`sparse_floor`). So for the 2^18 slots an array spans whatever it holds;
past them it ends within main's, the ids it leaves out in the map
([Ids far apart](#ids-far-apart)). The floor rises only by a cut, once the array's first half holds
no location: the empty run it starts with is half of it or more
(`IdIndex::cut_due`). The cut drops that run up to the first held slot,
so each slot is cut once and no more are moved than are cut, and never
past the next new id, which a block put back lowers below the slots its
writes grew the array to: those are the next new rows'. The held slots
of the first half are counted as writes into them land (`front`); where
none it counts is held when a cut is asked, the count is taken on from
where it stopped to the first held slot (`IdIndex::counted_empty`), each
slot looked at once between two cuts: a walk to the first held slot,
asked after every delete of it, walked the run behind it again each time
a row written there was deleted, the middle slot looked at as each new
row grew the array cost an open of a file 11 instructions a row,
counting at every block's first write a block of one new row 18 a row,
and counting the first half whole after an open 0.1 ms of a million
rows' 1.07. An array of fewer than 128 slots is not cut (`CUT_FROM`): a
small table's lowest ids are the ones written again, and cut at two
slots, a table of two rows whose first is deleted and put again kept it
in the map.

**Main's room.** The index's allocations are never more than main's for
the same writes, in any order: its array's capacity, 12 bytes a slot,
and each map's buckets for its capacity, a `(DocId, Loc)` and a control
byte each and a group of control bytes (`map_bytes`). Two things are over:
past 2^18 slots, the map of the ids kept out of the array where main's
room, doubled, would have held them, a few hundred bytes to 50 an id; and
the sparse ids in order, 8 bytes each and 16 at the most, which a walk
leaves behind it where main's made them anew at each. At a floor of 1 the
array is main's, its allocation too. Above it the index keeps main's
array's allocation, `room`, as `Vec` grows it from the same writes --
twice the room or the length asked, 4 slots at least -- and grows its own
array as `Vec` would, but never past main's room beyond the floor
(`IdIndex::grow`). Growing from where a cut or a relay left it, the array
outgrew main's: one of 1 000 slots laid out at a drop doubled to 2 000
for the next row where main's 1 024 held it, 24 000 bytes against 12 288,
and counted so, 165 of 12 000 judgements over 200 seeds of the test
below were above main's, 1.885 times at worst. Main's room is kept with
no test of its own: main's grows only where its end passes it, so past
this array's room too, which `Vec` asks of each write past the end
anyway; the next id's insert asks that compare and goes out of line only
where the array grows. A cut keeps the allocation where it lies within
main's room past the new floor -- a queue's, its rows' doubling -- and
lays the array again in that room where it does not; room of more
than eight times what is left, which no queue's doubling leaves and a
drop's array from 1 does, is given back. So the floor's slots are free,
in bytes, for the ids written below it.

**Never inside a block.** The cut runs at a block's first write to a
collection (`Block::remember` asks `Store::cut_ids_before`), where the
block before it has landed or been put back and nothing of this one is in
the store, and on a replica at the first frame for a collection since its
records last landed (`remember_frame`), where no record held unlanded
writes it. A cut inside a block would meet its deletes: put back, a
deleted row's id points below the raised floor. Asked at the end of the
block that made it due, the cut needed the collection looked up by its
number; at the first write the store is in hand. A block's first write
asks it with the mark taken before the write, so the floor never passes
an id the write may have been handed already, which a refusal hands out
again.

**Below the floor.** No write lowers the floor a step. An id written
below it -- only an id from outside, every new one is the highest given
plus 1 -- is kept in a map of its own (`under`) until an open, a
checkpoint or a compact takes it back in. Every walk gives those ids
first (`IdIndex::walk`, and `in_turn::places`, which lays them before the
dense slots): every walk gives the ids ascending, as main's does. A
checkpoint's and a compact's relocation lays the index out first, and so
meets one only where that left it apart, the array out of proportion to
its rows with it in ([Ids far apart](#ids-far-apart)): `relocate` moves
those first, in the ids' order. A walk gives them from its sparse part, out of line, and then hands the
dense slots to its own loop (`Walk::next`): given a slot at a time by the
sparse part, a walk of a million ids took 17% longer while any id was
below the floor; it takes 2.05 ms with five there as with none.

**Their walk.** The walk takes them from a list of them and their
locations, sorted once after each add, at the first walk reaching them,
and kept until the next add (`Under::sorted`, `Sorted`), from its place
found by halving, so a walk
costs the array and the ids below the floor, read in turn, and a scan
from an id the halving and what it gives. Sorted at every walk, as a
first version had them, their ids made every scan pay for them again
until a rebuild or the drop: a walk of 829 000 ids, 229 375 of them
below a floor of 600 001, took 8.2 ms where laid out from 1 it took 1.8
(the third review's measure, release, an M1). Sorted once, it takes 1.76
ms, where laid out from 1 it takes 1.81, and the first walk after an id
is added 8.2 to 8.4, the sort's; with 114 688 below the floor, the most
this round's drop leaves there, 1.49 against 1.62, the first 4.6; a scan
from an id near the floor reaches its first in 41 ns (the index alone,
release, the same M1, quiet, the best of seven walks, three runs; ids
below the floor put in by hand at 229 375, past where the drop now
comes). With the ids alone in the list and each location looked up in
the map, a walk took 6.4 ms, a hash and a probe an id. A write over one
of them writes its location in the list too, and a delete empties it,
the walk passing over it, each by halving; let go at each, the rest
would be sorted again by the scan after each of a queue's dead letters
taken out. No write below the floor waits on the list: an add lets it
go, and the next walk sorts it, once. An ordered map in their place was
the other way: a tree's code in every binary for a path seldom taken --
one for the sparse map made the browser module 4.4 KB larger -- and a
lookup of one of them a walk down the tree, where the hash is one probe.

**Sorted once after each add.** So adds and walks taking turns sort them
all at every walk: the walk after the u-th add sorts u ids, about
u² log u over u adds, where main's walk sorts nothing. The drop bounds
it: F/8 to F/4 ids lie below a floor F before it drops, so a step costs
the sort of that many at most -- 4.6 ms with 114 688 below a floor of
600 001, the most the drop leaves there, and 8.2 to 8.4 with 229 375,
the most it leaves below 1 200 001 (the figures above) -- no worse than
the first version, which sorted at every walk whatever was added. An
order kept as each add lands -- a tree, or the list merged at each add
-- would take it away, and is not made: the path is seldom taken, and
the full browser module stands about a hundred bytes inside
`site/build.py`'s tolerance of `sizes.json`.

**A copy takes the list as it stands** (`Clone for Under`): a pin's
copy of the index (`Store::pinned`), and a compact's beside the
database, walk the list they were handed. Copied without it, as the
fourth round had it, every long read a server pinned -- each clones the
index -- sorted the ids again in its copy, 8.2 ms against the walk's 1.8
at 229 375 (the fourth review's reading of the figures above), and the
pin's charge left out the 20 bytes an id its walk then allocated. A pin
of an index whose list an add let go still sorts its own at its first
walk, outside the lock, and the pin's charge counts that list at the
map's length as it counts one copied sorted (`Store::pinned_bytes`):
sorted in the index as the pin is taken, the sort would hold the writers
under the lock the pin is there to let go of. The list's length is the
index's, so a copy is held to the bytes the index is.

**Their room.** The map is apart from the one past the end so that its
room is theirs: in one map, 252 ids below a floor took a map of 649 far
ids past its doubling, 2 048 buckets where main's held 1 024. Once its
box, its buckets and its list's room take more bytes than the floor's
slots, 12 a slot, the floor drops to 1 in one step, main's array laid
out in main's room, each id into its slot (`IdIndex::over_floor`,
`IdIndex::dropped`): the index then never holds more than main's while
ids lie below the floor. The list is sorted at a walk, a read, which asks
no drop, so it is counted before it is there and at its most, an id and
a location, 20 bytes, for each id the map has room for. The bound holds
because the check at the map's last growth counted the buckets' full
capacity: the map's capacity is the buckets' whole where it grows, the
only write that adds to its bytes, which asks the drop at once, and the
list never holds more ids than those buckets have room for. A delete
since may leave a tombstone, which hashbrown counts out of the capacity
(`room` in `over_floor`) but not out of its buckets, so a later write's
check may count a room shorter than the list; the bytes the growth's
check counted still hold them. It is asked at
every write below the floor, a write over one of them too: hashbrown
makes room before it looks, and 448 ids filling 512 buckets under a floor
of 2 001, 21 864 bytes with their box and their list's room, took 1 024
buckets at a write over one of them, 43 624 bytes where the floor saved
24 000. The map and the list hold about 49 to 97 bytes an id -- 25 a
bucket at 8/7 to 16/7 buckets an id, and the list's 20 for each of one
to two ids' room an id -- so the floor drops once an eighth to a quarter
of its ids are written below it. Counted by
the ids alone, a map whose deletes left half its room to tombstones could
double past the slots: hashbrown grows a map whose ids fill half its
room. Dropped to the lowest id below it rather than to 1, the next writes
below dropped it again, each copying the array, as many times as an
eighth fits into the floor.

**What the drop costs.** It writes main's array whole under the write
lock -- the floor's empty slots, the array after them, each id below the
floor into its slot -- into main's room, while the array it replaces is
still allocated: at its peak the index holds both, up to twice main's
array, 402 MB at ten million rows where main's holds 201. It comes after
F/8 to F/4 writes below a floor F, whatever the array's length: it
weighs the map against the floor's slots, not against the array. So a
floor cut early and held by a live row stays where it is as the table
grows, and a few writes below it copy the whole array: 100 of 200 rows
deleted early, the floor cut to 101, the table grown to ten million rows
with row 101 live, so never cut again -- a dead letter holding a queue's
start (`queues.html`) has this shape -- and 15 puts of ids below 101
copy ten million slots (29 by the trigger the third review read, which
counted no list). That copy took 5.5 ms by the third review's measure and 10.7
to 11.5 by this round's (the index alone, ten million slots, a release
build on an M1, the time of the one write, three runs), most of it the
fresh allocation's pages. A drop with many ids below its floor takes
longer, the map's ids put into their slots in hash order: 4.9 ms at a
million rows and 44 to 65 ms at ten million, 229 377 ids below a floor
of 600 001 and 1 835 009 below one of 6 000 001 (a store's write,
native, medians of 11 and of 3 over three runs, by the trigger the third
review read; this round's drops at 114 689 and 917 505). Main's own
growth at those sizes copies nothing: the
allocator remaps a large array's pages, 0.02 to 0.19 ms at 2^20 rows and
0.004 at 2^23. So the drop is a stall main does not have.

What bounds it is what bounds `Vec`'s doubling: the writes since the cut
before it. The floor is above 1 only after a cut, a running one or a
rebuild's, and a drop leaves it at 1, so a drop follows a cut of its own,
one at most a cut. A cut needs the array's first half empty, so it leaves
the floor at half of main's array at least, F - 1 >= L/2 for main's L
slots then, from wherever the floor stood; where the next new id holds it
lower, the slots past that id are a block's put back, grown by its
writes. The drop copies main's array as it stands, its L slots and those
it gained since: the writes below the floor, an eighth of F at least, pay
for the 2F, sixteen slots each, and each slot gained since was a new row, or
an id within the gap past the end, that main's array grew by and zeroed
too. The next drop needs the next cut, and that cut the first half of
the array empty again. A write past main's reach moved the whole index
paid for by nothing: 41 ms at a million rows and 1.20 s at ten million
(below).

**What a cut costs.** A cut moves the live rows down, within the
allocation (`drain`) or into a new one (`relay`): a queue holding ten
million live rows copies about ten million slots at each cut, one for
about every ten million deletes, 6 to 12 ms (the third review's measure,
and 5.5 to 12.6 by this round's, the index alone, release, the same M1).
Main has no such stall, but
neither does it give the memory back: its array keeps a slot for every id
it gave. Each slot a cut moves is matched by one it drops, the first half
at least, each a row deleted since the cut before or an id never given.

**Open, checkpoint, compact.** Each lays the index out as main's would
and cuts it by the running cut's rule (`Store::rebuild_ids`,
`IdIndex::rebuild`). An open and a compact lay the ids out with main's
own code -- the array from 1, an id past the gap from its end in the map
-- and a checkpoint takes the ids below the floor back in; then, where
main's first half holds no id, the floor goes to the first one, never
past the next new id, and the array is laid again in an allocation of its
length. A floor with nothing below it is never lowered: a checkpoint
would put the floor's empty slots back for nothing. Where an id below it
lies in main's first half, the floor is 1 and the array main's, in main's
room: a long-lived row at the array's start holds the floor there, as on
main. So no rebuild leaves a small floor: taken back from the floor down
while each lay within the gap of the one above, ids below it left a
floor of 2, and one write of id 1 copied the array. Cut whatever its
length, the run copied the array for a single slot: an open of a million
rows whose id 1 was deleted took 1.65 ms where main's took 1.07, and each
checkpoint after the oldest row's delete copied it again (15.7 ms at 10
million rows); cut by the half rule, that open takes main's time, 0.92 ms
against 0.93 (native, the median of 31).

**No layout past main's reach.** A second version laid the array out
from an open's or a compact's lowest id where that lay past the gap from
1, which main's array never reaches and main's open put in its map. It
held that array to twice the most ids it held, and laid the index out as
main's, every id moved into the map (`as_mains`), at a write it could not
take so. It made a queue's index after an open smaller than main's, 36 KB
against 111 KB for 3 000 live rows -- but that is not the leak, which an
open never had -- and it cost. The move took 41 ms at a million rows and
1.20 s at ten million, under the write lock, holding about 540 MB at once:
a queue of 10 000 rows from 10 001, reopened, whose blocks deleted 3 000
and inserted 3 000, made it at its fourth block, and so did an insert
after `@ttl`'s expiry, any id below the floor and a pending row at 2^52,
every tenant's attach and every compact in memory arming it again, where
main did that work at its open. Nor was its growth main's: a compact of
100 rows from 10 001, then ids two apart, doubled to 102 400 slots by
25 651 ids, 1.23 MB against main's map's 820 KB. Laid out as main's,
those ids are in the map. Mid-service the index moves the live rows at a
cut and main's array whole at a drop, each paid for by the writes since
the cut before it (above).

**What it costs.** An id written below a raised floor reads through a
map -- a hash, where main had a slot -- until the next open, checkpoint
or compact, or the drop. Memory is never above main's (above).
`store::id_floor_tests::the_id_index_holds_every_workload_under_mains_memory_and_reads_back`
holds it: a store, a model knowing only the live ids and the next id
`allocate_id` gives, and main's index -- its code as it stood, its map
hashing with the store's keys, so that the same ids in the same order
take the same room -- driven side by side through phases drawn from a
seed: queues and `@ttl` sweeps, stacks and outboxes beside long-lived
rows, batches deleted in each order, ids from outside ascending,
descending and at random, ids past the end a stride apart (2, 64, 1 000,
3 600, 4 095 to 4 097 and 10 000), a pending row at 2^52 beside a
primary's rows, blocks put back (a refused descending delete of the
oldest rows among them), reseeds, clones, checkpoints in memory and on
the file, compacts in memory, opens and relocations, and ids below a
raised floor written and deleted in no order with walks between, their
map grown with tombstones in it and their list holding ids deleted since
it was sorted. After every write, and after the walks that sort the
list, the index's bytes are at or under main's, and the sparse ids'
order beside them within 17 an id; its end main's, its room
main's at a floor of 1 and main's room past the floor above it, its
sparse map main's to its room and its floor -- where main's array spans
more than 2^18 slots its end within main's, and the bytes under main's
but for the map of the ids kept out, which main's room may have held
already; after each phase every live
id reads back, in order from any id, and at each block's first write the
empty run the array starts with is under half of it. Its 40 seeds of 60
phases pass by default, in 30 s of a debug build, and 1 000 with
`FENNEC_ID_FLOOR_SEEDS` in 15 minutes (`FENNEC_ID_FLOOR_SEED` runs the
one a failure names), 5 889 cuts, 1 143 160 ids written below a floor and
1 299 drops among them.

The bytes on both sides are the allocator's: fennec-core's unit tests
run under a counting allocator of their own, a count a thread
(`id_floor_tests::Counting`), and a map's bytes are what its clone asks
of it, hashbrown allocating the clone with the map's buckets (held by a
test of its own against a map's bytes counted as it was built). Counted
by the code's own `map_bytes`, as both sides were, a `map_bytes` halved
passed every test, the drop and the test's figure halved alike, and a
drop judged by the ids below the floor, not their map's room, passed all
but the write over one of them: the seeds made no map with tombstones in
it. Each now fails the property test at its default seeds (seed 2), the
second the write over one of them too. A sparse map's floor set to the
array's floor or to the top of the ids, or not taken from the next id
where the map was emptied, failed it and four tests beside it; growth
past main's room failed it, a cut keeping room past main's it and five
tests, and a drop in an allocation of its length it and four (each at
7e453643, before the counting allocator). Tests of their own hold the
reviews' cases: the queue reopened past the gap, the compact followed by
ids two apart, the drop's room, a rebuild's floor, a write over an id
below the floor, a walk over ids deleted below it, and a pin's copy
walking the list its index sorted, its length kept where a sort would
have dropped a deleted id, and the pin's charge the same whether the
list was sorted yet or not (`a_pin_walks_the_list_its_index_sorted`).

A `sessions`-like churn, 1 million ids given and 3 000 live at any time,
in a queue and in `@ttl` sweeps of 55: main's index 12 582 912 bytes at
its peak and at the end, 111 268 and 111 460 after an open; this one's
138 648 and 133 032 at its peak, 131 064 and 95 712 at the end, and
main's after an open. Its array grows within main's room past the floor
from where a cut laid it, so it holds up to four times the live rows
where the room for twice them was kept whole (98 304 bytes).

The perf gate's 25 workloads, against main as CI counts them (x86_64
musl, callgrind, five runs a side): none more than 0.05% dearer --
`core-facet` 27 instructions an op of 63 132, `core-get-id` 3 of 11 016
-- and `file-open` 0.13% and `core-filter-limit` 0.34% cheaper. An
insert hands back the location it wrote over (`IdIndex::insert`), which
a write's frame (`land_frame`) and an open's (`replay_noting`,
`replay_mapped`) count the version it leaves dead from: each asked
`get` first, a lookup in line before the call, where the floor
subtracted and two maps asked past the end where main asked one, 2
instructions a row, `file-open` 0.13% dearer than main; without that
lookup it is 2 a row cheaper. A lookup
reads its location by reference (`IdIndex::get_ref`): a `Loc` handed back
by value out of line came back through a stack slot, where the dense
slot's was merged into it, 3 instructions a row of `core-group`. `under`
is boxed while it holds an id: in line, its 48 bytes made a collection
488 bytes, and `Names::at`, a binary search of the collections by name,
stepped by 520 bytes, which LLVM multiplies by a shift and two adds where
it multiplied 440 at once, three instructions a step: `http-put-keyed`
0.21% and `core-get-id` 0.19% dearer than main, against 0.01% cheaper and
0.03% dearer boxed. Three costs a first version paid are gone: the middle
slot looked at as each new row grew the array, the first half counted at
every block's first write (`front` above), and a call to look a new
row's id up in two empty maps, 21 instructions a row (`IdIndex::get`
asks whether either holds an id first); `IdIndex::relocate` keeps the
sparse map's part in line, where handed to a function of their own its
`f` lived in memory through the slots' loop, 4 instructions a row of a
compact.

As CI's x86_64 musl build makes them, `fennec` and `make small`'s are
no larger, their code 1 408 and 1 696 bytes more within the page each
ends in, and `fennec-server` two pages, 8 192 bytes (its code 2 304,
its unwind tables 1 472 and its exception tables 448 more), within every
budget. The browser module, every feature, is 869 457 bytes, 297 901
brotli: 0.74% and 0.71% over the figures `sizes.json` holds, within
`site/build.py`'s 0.75%; the walks' list, its locations and an insert
handing back the old one added 2 140 bytes and 512 brotli of that. The
module with no feature is 0.32% and 0.39% over. What the bytes buy: a climbing
collection's index the size of its live rows, held to main's allocation
by its room. The rare paths -- the maps' lookups, an id written below the
floor, the growth past the room, the cut, the drop and the rebuild -- are
out of line so that the many places a lookup is inlined do not each carry
them: a first version with them in line made `fennec` 16 KB larger.

**Why this design.** #696 tried one dense window that lowered, rebased and
cut both its ends, with two remembered holes and a look that moved the
array to the largest run. Each of its first five reviews found an order of
writes nobody had tried, and the sixth's property test five more on the way
-- a block of pushes and pops put back walking a run once a row, a batch
walking past an older hole, a write a quarter of the array below the floor
and its delete copying the array a pair, an emptied array restarted at the
old end spanning to it from every id written downward, a bound left unknown
after a swap -- and the last review judged it not worth its 540 lines and 8
to 16 KB. A paged array, reviewed on paper, met the same kind of pathology
in its window's rules. Every one came from a write moving the window; here
a write moves the floor only by a cut, up, or the drop to 1, in one step
that the writes below it paid for, and a rebuild lays the index out as
main's.

### Ids far apart

**What holds a set of ids takes room for the ids it holds, never for the
ones between them.** An id is any number from 1 to 2^63 - 1 its writer
gives it: an app's snowflake ids, a clock's milliseconds, a page's rows not
yet sent (from 2^52 on), or a caller's choice of the worst. Three places
took a slot or a bit an id instead.

*The array of the id index and of the documents' maps* grew over a gap of up
to 4 096 ids (`MAX_DENSE_GAP`) whatever it held already, so rows 4 096 ids
apart took 48 KB of the id index each, and 16 KB of each documents' map
beside it: a `put` of 20 000 of them, 600 KB of JSON, passed 512 MB and the
process was gone. Now an array of more than 2^18 slots (`DENSE_FREE`, 3 MB)
leaves no slot empty past 64 for each id held (`in_proportion`): such an id
goes into the map beside it, as one past the gap always did. 64 slots are
768 bytes, what a `put` of a row of one int takes at its peak, so the index
at most doubles a request's memory: the `put` above peaks at 34 MB. A new
row's id, the slot after the last, leaves none empty and is never asked.
The rows a collection gains pay for a stretch that was out of proportion,
so the map's doubling looks whether the array may take it back in
(`IdIndex::take_over`, `DocMap::take_over`): without it, 100 000 rows a
hundred ids apart, an import of the rows left of ten million, put every row
after them into the map for good. It takes back what lies within the gap
of its end, or within `reach`, the last id main's array would have gone on
to: with the gap asked alone, 18 of 3 000 rows 1 000 ids apart deleted just
past the end left a hole no later look got over, and the 200 000 rows that
came after, next to one another, stayed in the map. Never past main's end,
so the array is no larger than it was: rows from ten million on beside a
thousand from 1 are in the map as they were, whatever their number. And
only as the map doubles: a write that would grow the array over an id
waiting in the map goes there too. Taking those in at each such write
looked through the whole map for it, 0.5 us a row of a load in no order.
The browser module's documents' maps are left to theirs, a lookup slower.

*The map's ids in order.* A walk collected the map's ids and sorted them
before it gave the first. Few collections had any there; with rows 65 to
4 096 ids apart in it, `get t limit 20` over a million rows took 5 to 9 ms
for 0.011, a queue's `set ... limit 1` 8.5 for 0.002, and a request's row
budget, charged for slots, saw neither. So the first walk that reaches them
leaves them in order (`IdIndex::order`, a `Bucket` of runs, what a `@hash`
value's ids are kept in: [indexes.md](indexes.md#hash-buckets)), and each
walk after starts at its place, found by halving. A new row's id is
appended. One written or deleted among the others is put in its run,
0.07 us among 100 000, for as long as walks read the list: once a sixteenth of it has
changed with no walk between it is let go of, what those cost by then being
about what sorting it again does, so a load in no order after a scan pays
one sort at most. The browser module keeps one list, all of which a change
in the middle moves, and lets it go after 16. The ids alone, each looked up
in the map as the walk gives it: with the locations beside them, as the
list of the ids below the floor has them, every `set` would have had its
place to find. An app's snowflake ids, in the map always, gain most: a page
of 20 of 100 000, 1 600 us before, 2.5; put one and claim one 1 246, 2.8.
The first walk after an open still sorts them, 0.4 ms at 100 000 and 6 at a
million, once.

*The map's hash.* A map's probe is what an array's slot gave: `match` reads
a document's length for each posting, a filtered `near` its node, an
index's rows their locations. SipHash was most of it. The three maps of ids
hash an id by a multiply (`maps::IdKeys`), the halves of the product xored,
and by a second and half a turn, with a number drawn at random for each map
so that no writer chooses ids that fall together; the browser module and a
simulation have no randomness to draw. The second came with 1.0.0: ids a
stride apart leave the first product a stride apart too, and for one drawn
number in some fifty that stride came back on itself after a few steps, so
that a hit looked at two of the map's groups of buckets or more. Over 1 500
drawn numbers and a table seven eighths full, ids 4 096 apart looked at 15
groups a hit and 15 a miss at the worst number, and one after another at 5
and 16; over 60 000 and a full table, at 25 and 57. With the second multiply
no number of the 1 500 passed 1.1 and 2.6 at any of nine strides. A map draws
once and is one for as long as its database is open, so a server met it by
its luck at the open and kept it. The median number paid for it: ids laid
evenly, as an unmultiplied stride lays them, collide less than ids thrown at
random, 1.0 groups a hit and 1.6 a miss against 1.1 and 2.0. That is two
instructions a lookup: a `get` by an id outside the arrays 7 335 to 7 341, an
insert 0.2% more, an open 1.2 to 2.0% a row, a scan 0.5 to 0.8% (100 000
rows, an M1); ids of 1..N, which lie in the arrays, pay nothing. A test of
one drawn number a stride had failed one CI run in a hundred, which is how it
was found. So rows in the map before and after this gained: at
snowflake ids `match` 1 115 -> 665 us, a filtered one 808 -> 408, a
filtered `near` 30 -> 19, a `count` by a `@sorted` range 429 -> 144 to 208.

What is left of the cost, over rows 300 ids apart (60 000 of them, `match`
and `near` of ten): `match` of a word 690 us for 690, of three 1 545 for
1 425; `match` under a `@hash` filter 415 for 318, `near` under it 18 for
15; a `count` of half the rows by the sorted field 205 for 89, a location
each. The rest is quicker than it was, the slots between no longer
walked nor held in the cache: a facet 3.3 ms for 9.2, a `group` by the scan
5.7 for 15.9, a computed column over every row 15.7 for 26. 200 000 such
rows, two hashed fields and a sorted one, take 128 MB for 911. At ids next
to one another, up to 64 apart, nothing moved in the index: an insert is 1
instruction more, 7 with a gap.

Over rows 100 ids apart, 300 000 of them, a check with a harness of its own
(an M1, the wall time of a request over HTTP) found slower than main:

| read | against main |
|---|---|
| `facet n ranges [..]` under a `@hash` filter | 2.3 times, 0.40 to 0.92 ms |
| the same under `match` | 2 times |
| `count` under a filter no index answers, by the scan | +21% |
| `count` of half the rows by a `@sorted` range, of a tenth | +18%, +11% |
| `count` by a `@hash` field | +14% |
| a page under a `@hash` filter, a facet by `@hash`, `match` under a filter | about +10% |
| `near` under a filter | +2 to +6% |

and quicker a bare `count` by 39%, an `order` by the scan 14, a `group` 6, a
`compact` 30, in 499 MB for 634. The facet by ranges asks its set of every
entry of the sorted index, and a filter's rows are few over many ids: a set
of blocks, a probe each, where main's was a bit each. So it is with ids 10
apart too, the one read there that moved: `match` with `facet n ranges` over
a million rows 1.75 ms for 1.17. At 1 000 apart, 100 000 rows, that facet
takes 21% longer, reads through an index up to 7, and the scans 70% less, in
219 MB for 2 349.

*A rebuild of the id index* -- an open's, a checkpoint's, a compact's --
took every id below the floor back into the array, from the lowest: a queue
whose ids had climbed to 10^9 and one old row written again were 12 GB at
the next checkpoint. They stay apart where the array would be out of
proportion, and a relocation walks them there.

*A facet's set*, asked of an index's entries, was a bit an id up to the
largest: 2 000 rows and one of 2^52 asked for 562 TB, and the process
aborted -- a server's every tenant, by a read a scoped token may send; the
browser module cut the id to 32 bits, set a bit past the end and trapped.
`Members` holds the bits between the set's first and last where they take
128 bytes a row at most, else a table of the blocks of 64 ids the rows lie
in, 32 to 64 bytes a row, its hash drawn for each table so that no writer
chooses where ids fall. Over 200 000 rows 5 000 ids apart, a hashed facet
of half of them took 5.6 ms for 8.3, of a tenth 1.9 for 4.8 -- the zeroed
bits it no longer touches -- and of ids from 10^9 on 0.8 for 3.2; over ids
next to one another it is the code it was, 9.3 ms for 9.6 over a million
rows. Searching the set's sorted ids instead was 35 to 50 ns an entry, up
to ten times main's.

*The last id.* A collection given 2^63 - 1 handed the next row 2^63, read
back as `-9223372036854775808`, a number no statement could name it by, and
one a file's or a primary's record gave 2^64 - 2 ran out of numbers. A new
row past the last is refused (`Store::allocate_id`), as SQLite's
`AUTOINCREMENT` refuses one, and its block put back; a row given an `id` of
its own still goes in.

`far_ids.rs` holds each through the engine, a replica, an open and a
compact among them, `store.rs`'s and `members.rs`'s own tests the counts.
Found sound beside them, each tried with the largest value it takes:
`limit`, `offset` and `top`, written or a parameter's, in a page, a
`lookup`, a group and REST; `ef`, `ef_search`, `ef_construction`, `fuse k`,
candidates; `bucket`'s and `@ttl`'s widths; a radius, a box; a snippet's
words; the sparse index's windows and dimensions, a `match`'s bitmap (words
no more than postings); `/_changes`'s and the held writes' numbers. `m` is
taken as written: at its largest, 32 767, a node's links are 256 KB, which
whoever writes the schema chooses.

### The documents' maps

**The text index's lengths and a graph's nodes shed their dead ids
too.** Each keeps a number for each document it indexes in a `DocMap`
(`store.rs`): a document's term count for BM25, its node one up for the
graph. It is laid out as the id index was through 0.2.0 -- a dense array
from id 1, 4 bytes a slot, and a map for ids past the gap from its end --
so it leaked as that index did: a collection whose ids climb while its
oldest rows go kept a slot in each for every id it ever gave. 500 live
rows while 20 000 ids were given, one in and the oldest out, held 131 072
bytes in each map where the live rows' slots take 2 000; with the floor
each held 4 192 to 7 072 (`engine::doc_floor`, below). A graph rebuilt
once its tombstones outnumber its live nodes starts a fresh map, which
lays those ids out in its map past the gap, so its nodes' map leaked only
between rebuilds; the text index's lengths leaked for the process's life,
and so did a graph's where nothing rebuilt it: a native database with no
compactor, a page that never compacts.

Now each map's array has a floor, the id floor's design where it fits.
The array is a suffix of main's, ending where it ends -- past 2^18 slots
within it, [Ids far apart](#ids-far-apart) --: `dense[id -
floor]`, a lookup a subtraction and a compare (`DocMap::get`), the
sparse map main's -- the ids it holds, the same inserts and deletes, a
sparse number the array grows over left in it until its id is written
again, as main's did. The floor rises only by a cut, once the array's
first half holds no number, the empty run it starts with dropped up to
the first held slot past that half and never past the next new id
(`DocMap::cut_before`), the first half's held slots a count kept as
writes land and taken on to the first held slot when a cut is asked
(`front`, `counted_empty`), arrays under `CUT_FROM`, 128 slots, never
cut. The array grows within main's room past the floor and a cut keeps
its allocation only within it (`DocMap::grow`, `DocMap::cut`, `room`). An
id written below the floor goes in a map of its own (`under`) until that
map's buckets cost more than the floor's slots, 4 bytes each,
asked at every write below it; then the floor drops to 1 in one step,
main's array laid out in main's room (`DocMap::over_floor`,
`DocMap::dropped`). The map takes 17 bytes a bucket, 19 to 39 an id, so
the drop comes after a tenth to a fifth of the floor's ids are written
below it, paid for as the id index's is: the floor is above 1 only after
a cut, which left it at half of main's array at least.

**Never inside a block.** The engine asks the cut where it asks the id
index's: at a block's first write to the collection, the mark's next id
its bound (`Block::remember`), and at a replica's first frame for it
since its records landed (`Block::remember_frame`), each built text
index's lengths and each graph's nodes (`Collection::cut_doc_maps`). A
block put back writes each number it took out back where it was, so a
cut inside one would have put the oldest rows' numbers below the floor at
every refused delete of them. A collection with neither index pays the
look at two empty lists a block; one with them a load and a compare a
map, `front` holding a held slot between cuts. An index that comes to
keep a `DocMap` joins `cut_doc_maps`: left out, its map is never cut and
keeps a slot for every id again; cut anywhere else, a put-back may write
below its floor.

**Simpler than the id floor where its owners let it be.** Nothing walks a
`DocMap`: the ids below the floor need no sorted list, and a pin never
copies one. Nothing lays it out again: each index is built anew from the
documents or the graph's record at an open, a compact keeps a text index
as it stands and a graph or builds the graph again, and a worn graph's
rebuild starts a fresh map. So it has no rebuild of its own: the ids
below its floor wait in `under` for the drop or the index's next build,
a hash probe each where main read a slot. Its ids are its index's
documents, which are the store's, so its cuts follow the store's queue;
where a field is in few rows, its own first half rules it.

**What it costs.** Memory is never above main's (below). A lookup
subtracts the floor where main's subtracted 1, a load more, and a miss
past the end asks whether either map holds an id before it probes one
(`DocMap::get`); an insert or a delete into the first half adds or takes
one from its count. A cut copies the live slots, 4 bytes each, once the
first half is empty, so each slot moves once for each run of deletes as
long as the live rows; a drop copies main's array whole, 40 MB at ten
million slots, after a tenth to a fifth of the floor's ids were written
below it. Ids below the floor kept in the sparse map would grow it past
main's doubling, as they did the id index's (above), so they are kept
apart here too. A cut asked at the delete that empties the first half would
need no engine call, but a refused delete of the oldest rows put back
would write each of them below the floor, and a drop would follow. A cut
asked only where the id index cuts misses a map whose own first half
empties first -- a field few rows hold, a row without it at the store's
start -- and an open lays the id index out anew where the maps keep
theirs.

Timings, release builds on this M1, main's and this one in turns, each run
begun under a load of 3 and one whose load rose past 3.3 dropped:
`make search-bench`, 100 000 documents, the text index built by the first
`match` in 141.0 to 146.6 ms, 141.5 the median of four, against main's
140.4 to 141.7, 141.4 of five; `match limit 10` 0.054 to 0.055 ms a query
against 0.056, and one run 0.072 whose `match` with `highlight()` beside
it took 0.070, where the work is the same and more -- a core, not the
code; `match` over the 2.5% a `@hash` filter keeps 0.162 to 0.164 against
0.164 to 0.165. `make bench`, 100 000 vectors of 128 dimensions, its
writes 4.68, 3.54 and 3.36 s against main's 4.84, 3.64 and 3.33 in the
same turns, `near` at p50 0.109, 0.073 and 0.065 ms against 0.111, 0.078
and 0.059: the machine's drift from turn to turn, not either build's.

The browser module, every feature, is 872 209 bytes, 299 001 brotli
(`make wasm-sizes JSON=1`), 2 752 and 962 more than main's 869 457 and
298 039, 0.32% each: its code 2 641 bytes more, 1 782 of them the
store's, the engine's call 250, the copies of hashbrown's and `Vec`'s
generics the map below the floor and the cut take 547. `text` alone adds 2 461 bytes and 984 brotli more than it
did, `vector` alone 2 572 and 809, and the module with none is main's to
the byte raw, 8 bytes more brotli, panic locations' line numbers. The
docs' figures of the module moved with it: 353 KB gzipped and 292 KB
brotli where main's 351.9 and 291.1 were still quoted as 349 and 289,
within the 1% the site's build allows, which this passed. `fennec-server` as this M1
builds it (aarch64-apple-darwin, release) is main's 7 306 032 bytes, its
code 4 864 bytes more within the pages it ends in and its unwind and
exception tables 436. CI's build job, x86_64 musl, measured `fennec`
5 147 504 bytes, 8 192 more than main's 5 139 312 (+0.16%, two pages,
2 504 past its budget, written again in `tools/size-budgets.json`),
`fennec-server` 8 608 464 and `make small` 3 058 248, a page each
(+4 096, +0.05% and +0.13%); the native library 4 176 to 4 728 bytes
more on Linux and Android, 32 on aarch64-apple-darwin, 4 104 and 8 208
on x86_64 iOS and macOS, and a 16 KiB page on aarch64 iOS and its
simulator (`integrations/ffi-sizes.md`, written again from the run).
What the bytes buy: a climbing collection's text and vector indexes the
size of their live rows, as its id index is -- an `@ttl` collection with
vectors, or a queue with `@text`, no longer grows 4 bytes in each for
every id it ever gave.

A `sessions`-like churn, a million ids given and 3 000 live at any time,
in a queue and in `@ttl` sweeps of 55: main's map 4 194 304 bytes at its
peak and at the end; this one's 46 144 and 41 776 at its peak, 42 304 and
36 304 at the end -- up to four times the live rows' slots, as the id
index's array, grown within main's room from where a cut laid it. That
is a process that gave every id since the first. An index built at an
open, from the 3 000 rows left, finds their ids past the reach of its
empty array, as main's did, and holds them in its sparse map for good:
no cut is due in an array that holds nothing. Its bytes are main's to
the byte (`a_sessions_map_built_at_an_open_is_mains`, opened at 500 000
ids): 69 640 as the text index is built and shrunk, 139 272 once the
map's tombstones grow it, 23 to 46 bytes a row; a graph's restore 4
bytes a node more, the array's room it reserves first and never fills.

**Tests.** `store::doc_floor_tests` drives a `DocMap`, a model of the
numbers alone and main's map itself -- its code as it stood at a2e8dd4c,
its map hashing with the same keys -- side by side through 40 phases a
seed, a block at a time as an index's owner drives it, the cut asked at
each block's first write: queues of 50 to 1 550 rows, stacks, the oldest
rows deleted in one block in each order, ids from outside below the
floor, under the next id, a stride past the end, 0 and 2^52, rows
written over, blocks put back, room reserved and given back, maps
cleared. After every write the map's bytes are at or under main's as
`id_floor_tests`' counting allocator reads them, its end main's, its room
main's at a floor of 1 and main's room past the floor above it, its sparse
map main's to its room and its count main's -- past 2^18 slots its end
within main's, the bytes under main's but for that map's; after each phase every id
reads back from both and the map's entries are the model's. Its 40 seeds
make 3 474 cuts, write 37 096 ids below a floor and drop 10 floors, in 40
s of a debug build; `FENNEC_DOC_FLOOR_SEEDS` runs more,
`FENNEC_DOC_FLOOR_SEED` the one a failure names. Tests of their own hold
a queue's cut and its drop in main's room, a sparse number the array grew
over moved into the map below a floor raised past it, the oracle's
reading of a churned map, the `sessions` churn above and the map an open
builds of it, main's byte for byte.
`engine::doc_floor` holds the engine's side: no cut inside a block; a
block put back after deletes that would have cut writing nothing below a
floor, held while the block is open, a write after the deletes where a
cut asked at every write would find the first half empty, and once it is
put back, its fifty deletes fewer than a drop takes back so that a cut
made inside it would still stand; a cut stopping at the next new id,
where a block of inserts put back left the arrays longer than the ids
given; a replica cutting at no frame inside a refused record; a row
written below the floor reading back from both maps; and the measure
above, each map within four times the live rows' slots past the first
cuts.

Each of these, applied alone, fails them at the default seeds: growth
past main's room (the property test), no drop and the drop's map counted
at half its bytes (it and the queue's test), a cut keeping room past
main's (it, the queue's, the `sessions` churn and the engine's measure).
A sparse number left in the sparse map as its id goes below the floor
passed the property test's seeds, which never wrote an id the array had
grown over once the floor passed it; the test written for it fails. A
cut asked inside `DocMap::remove` fails the put-back test, the queue's
test, no cut inside a block, the replica's and the next id's; a cut
asked at every write's `remember` fails the put-back test and no cut
inside a block; each of the put-back test's two floors assertions, the
other taken out, fails it under each of those two. The put-back test
first deleted 900 of 1 000 rows oldest last and looked only once the
block was put back, and both passed it: the 900 numbers put back below
a floor of 901 dropped it to 1, the layout as before, and the first half
emptied only at the block's last write. A cut dropping the empty run to
the array's end, past the next new id, fails the next id's test alone:
the ids handed out again went below a floor of 2 001, toward a drop.

### Dropped places

**A compact keeps every place a collection's documents hold.** `alter
collection x drop field b` leaves `b`'s place in the documents
([fennecql.md](fennecql.md#alter-collection)), and every write after it
puts a one-byte `null` there, or nothing where no field follows it. A
compact makes the value at each dropped place that `null`, and leaves out
the dropped places a document ends with, as a write does; every other
value is copied as its bytes stand, at the place it stood
(`schema::reclaim`). It renumbers nothing: the schema's `dropped` list
stays for the collection's life, in memory, in the file and on every copy.
The reclaim rides on the copy every compact makes of the live records: in
memory into the fresh segments (`Store::compacted`), and over a mapped
file by writing again, into the store's segments, only the documents
holding a value at a dropped place, before the rewrite streams the live
records into the new file and points the store at it (`Store::reclaim`,
`relocate_live`). It does so under the lock and beside the database alike,
so a compact over a collection holding a dropped place runs beside the
database as every other compact does; one used to hold the write lock
throughout. The store notes the places it reclaimed (`Store::cleared`, in
memory alone): the compacts after the first walk no document for them, as
none walked once the places were taken out, until a drop adds a place or
the process starts again.

*The two bugs.* A compact took the places out (`strip_dropped`) from 0.1.7,
the release that brought `drop field`, to 0.2.0, and emptied the list.
That went wrong two ways. *Refused part way:* it stripped one collection
at a time, in memory as it went, so a document no decoder reads in a later
collection -- a damaged value the open let through (read unchecked below
a claim), or, once the depth was bounded after 0.2.0, a value nesting past
`codec::MAX_DEPTH` that 0.2.0 wrote through a `[[json]]` field
([crates.md](crates.md#how-deep-a-value-nests)) -- refused it with the
earlier collections renumbered in memory and the file not rewritten. The
writes after it were encoded by the renumbered places: a later `put x {a:
10, c: 30, d: 40}` read `[10, 30, 40]` in the process and `[10, 40, null]`
after a reopen and on a replica. The server's own compaction (`--auto-compact`,
from 0.1.10) met the same refusal every five seconds, logging it each
time. *Succeeded, telling no copy:* a compact
appends no record. A copy caught up before it kept the places, and read
every later write of the collection one field early. A copy that
compacted itself first (`may_write` lets a following database compact, and
a server's compaction runs on one) read its primary's later writes one
field late, `[10, null, 30]`. An archive restored from an image taken
before the compact, with the writes after it, misread them, and so did
every image the archive took after. A `--dir` node's standby misread them,
and after a failover the misread values were the tenant's. Nothing was
loud until the primary's next `create index`, whose record carries the
whole schema and failed the copy's layout check (`Database::apply`). A
copy now reads each write as it was made, and refuses one made by other
places than it holds ([replication.md](replication.md#a-copy-across-a-compact)).

*What a compact meets that it cannot read.* A compact is refused for
nothing a document holds, and fails only as storage fails:

- The reclaim reads a document as far as its last dropped place, a value
  at a time (`skip_value`). One it cannot read that far is copied as it
  is, and is refused where it is read, in the same words, after the compact
  as before.
- A graph holding tombstones is built again from every document's vector
  (`build_graph` under the lock, `begin_graph` and `finish_graphs` beside
  the database). A document it cannot read leaves the graph as it stands,
  tombstones and all, answering as it did; a graph built without the
  document would not. No file brings such a document to it today: an open
  reads every vector a graph holds, past every value before it, and
  refuses the file, as `create index`, a write and a replica's apply do
  (`compact_places::a_vector_past_a_value_none_reads_is_refused_at_the_open`).
  So the engine's own test puts one in a store
  (`maintenance::tests::a_graph_a_compact_cannot_rebuild_stays_as_it_stood`),
  where each path used to refuse the compact: under the lock part way, the
  collections before it compacted.
- Nothing else in a compact decodes a document. The rewrite copies payloads
  by their locations, whose one refusal is a location outside its segment
  or the mapped file: a damaged store, which every read of that row meets
  too, and which fails the database (below).

The browser module's compact is `execute`'s, under the lock. The copy it
built beside the page, and every index over it built again
(`begin_compact`, `finish_compact`), refused a compact for a document any
index could not read. Nothing reached it, since fennec-wasm calls no
`maintain`, and it is gone.

*Why places are never renumbered.* A copy applies its primary's records by
the places it holds, and a compact is no record. The ways rejected:

- A record that carries the strip to every copy. It costs nothing a write,
  but every copy then runs a full rewrite as it applies it, an open must
  replay it idempotently, and a copy must never strip on its own. It is a
  new record kind besides, which an older copy refuses.
- A layout number in every write: bytes on every write, and a new kind of
  data record.
- Seeding every copy again after a stripping compact. That sends an image
  to each copy, and leaves a window while standbys are seeding, which a
  failover inside it would lose.
- The first fix (branch `compact-refused-midway`): every stripped store,
  and every graph, built before any is put in place. It mended the refusal
  part way and left the copies misreading. It also held the data twice at
  the peak, every rebuilt graph a second time, and in the browser that
  peak is never given back.

Kept places mend both bugs with no format change: 0.2.0 reads every file
this writes.

*What it costs.* A byte a document for each dropped place a field
follows, for the collection's life, and a value every read of such a field
passes. Counted (`crates/fennec-core/examples/places.rs`, macOS, the
instructions an op over 8 identities a build, 7 runs each,
[benchmarks.md](benchmarks.md#instruction-counts)) against main's build
over the same rows stripped as its compact left them -- `x (a int, b text,
c int, d text)`, 100 000 rows read into memory, `b` dropped and the
collection compacted:

| | stripped (main) | kept (this) | |
|---|---|---|---|
| bytes a document, 1 / 4 / 16 text fields dropped | 43.04 | 44.04 / 47.04 / 59.04 | +1 a place |
| a get by id | 13 419 | 13 446 | inside the draw |
| a scan by `c` with a limit, every row read | 43.92 M | 45.75 M | +4.17%, 18 a row |
| a plain `get` of 100 rows as JSON | 234 082 | 238 783 | +2.01%, 47 a row |
| a put over a row | 11 959 | 12 038 | +79, +0.66% |

A read passing a dropped place as any value calls the skip for it, 34
instructions of its frame and its match and 10 of the loop's by a trace:
the scan paid 44 a row (+8.7%). A `null` passed by its byte
(`codec::skip_passing`) is a compare and an add. A filter over a
collection holding a dropped place before a field it reads reads its
fields out of line with its paths (`Store::read_fields_passing`, a second
copy of the reader), through the branch every filter takes for its paths
already: 18 a row. `Schema::read_doc` passes only dropped places in its
skip, so it passes them so at no cost to another collection: a put's read
of the row it writes over took the put from +119 to +53 and +79 in two
counts, the rest the
`null` it writes, each field's place worked out and a byte more framed and
copied. Asked anywhere every collection's rows go
through -- in the reader's loop, or in the JSON writer's, where a page of
another collection paid 150 instructions held as a bool across its rows
and 518 asked of the collection -- the test cost every other collection's
reads, so the JSON writer passes a dropped place as any value. With no
dropped place, the same reads and the put counted inside the draw of
main's (-81, -403, +33, -12). A compact:

| | stripped (main) | kept (this) | |
|---|---|---|---|
| `x` beside the database, a tenth of its rows written over, after a compact in the same process | 81.12 M | 81.49 M | +0.46%: a byte more a row to copy |
| the same, the first after an open | 82.87 M | 103.82 M | +25.3%: the walk, 209 a row |
| the perf gate's `file-compact`, no dropped place | 10.50 M | 10.51 M | inside the draw; `p`'s too (+77 of 81.09 M) |
| two collections a field dropped each, 2 x 500 000 rows mapped, under the lock, peak footprint above the open | 2 480 M, 44.8 MB | 2 053 M, 37.7 MB | the first after the drop |
| the same, 2 x 200 000 rows read into memory | 729 M, 7.3 MB | 570 M, 7.2 MB | |

The first compact after a drop writes the documents holding a value at the
place again, where the strip wrote every document again. The first after
an open walks every document of a collection holding a dropped place, a
value at a time as far as its last one, copying nothing where it finds
only `null`s (`schema::reclaims`); building the copy to compare took that
compact to +47%; walked, +25%. Beside the database the walk holds no
lock: the server's compaction and the native library's `Compactor`, and a
`compact` a server or the native library is sent alone
(`Database::maintain`). The shell's `compact`, and `Database::compact`
wherever a program calls it, walks under the write lock. The browser
module has no walk: its compact, under the lock, builds every document of
such a collection again as the reclaim would leave it (`schema::reclaim`
in `Store::compacted`), kept where it changed, once after a drop or an
open.
The store notes the places it reclaimed, so the compacts
after it walk nothing; an open forgets them, the note being in no file.

*Aggregates, orders, and what an open reads.* An aggregate's fields and
its group keys, and an order's keys, passed a dropped place as any value
too, which this change's review found; counted as above, over
`x (a int, b text, k int, v int)`, 100 000 rows in 100 groups by `k`, `b`
dropped and compacted, and over `x`'s rows ordered by `c`:

| | stripped (main) | kept, read as any value | kept, read passing | |
|---|---|---|---|---|
| `get x select k, count(*), sum(v) group k` | 90.25 M | 94.66 M | 91.46 M | +1.33%, 12 a row (passed as any value: +4.88%, 44) |
| the same, no field ever dropped (`p`) | 90.25 M | 90.26 M | 90.26 M | +134, inside 2 SE (±6 055) |
| `get x order c limit 10` | 60.68 M | 66.28 M | 60.28 M | -0.66%, -4 a row (passed as any value: +9.23%, 56) |
| the same, `p` | 60.68 M | 60.68 M | 60.68 M | +3, inside 2 SE (±2 399) |

Each now picks its reader once a query, as a filter does. The aggregate's
(`aggregate::Reader::passing`) calls `Store::read_fields_passing` where a
dropped place comes before a field it reads: a flag asked a row, which a
flag in place of the lengths of its paths and computed values pays for
(`Reader::more`). Out of line in a wrapper of its own, the second reader
cost 34 instructions a row by a trace, all a passed `null` saves. The rest
of the aggregate's 12 a row is the compare a passed value of any other
kind pays, and the payload a byte longer. An order picks at its call
(`order_ids_of`): `order_ids_passing`, a copy of its own out of line, or
`order_ids` as it was. Any test or copy beside the loop inside `order_ids`
-- a second loop, a generic copy, the original inlined beside a call out
of line -- moved its registers and took 1 to 11 instructions a row from
every other collection's order. The passing copy inlines its reader
(`Store::read_field_in`), a call a row fewer than `order_ids` makes of
`read_field`, and counts below main.

Every other reader of a field past a dropped place passes it as any value,
about 34 instructions a row a place: a page's columns (as many rows as its
limit), a facet's field, a `lookup`'s key, and what is read once a process
-- each vector an open copies into a graph's arena (`Store::field_at`),
and the field an index is built from at the first read after an open or a
server's warm-up. Counted once a process, plainly, three runs a side
(millions against the allocator's hundreds):

| | stripped (main) | kept | |
|---|---|---|---|
| a hash index of `c int @hash` built from 100 000 documents (`Database::warm`) | 131.39 M | 134.35 M | +2.26%, 30 a row |
| the same, `p` | 127.70 M | 127.66 M | -0.03% |
| the open, read into memory, of 100 000 rows `x (a int, b text, v vector<8> @hnsw(cosine))` checkpointed with its graph | 123.93 M | 130.22 M | +5.07%, 63 a row |
| the same, `p` | 125.11 M | 125.07 M | -0.03% |

Each is paid once a process, a few per cent of what that build or open
costs whole, so neither keeps a second copy of its reader: a server warms
an index once, and opens a file once. A `--dir` node pays it again at each
open of a tenant it had closed, a collection's index or graph at a time.

*How many places.* A collection holds `schema::MAX_PLACES`, 4 096, over
its life: its fields and its dropped ones. An `alter ... add field` past
them is refused, and so is a `create` declaring more fields, a declared
schema too. The refusal says to make the collection again -- create
another and copy the rows into it -- which is rid of the places, or,
where the fields alone fill them, that making it again keeps them.
PostgreSQL's dropped columns count toward
its 1 600 the same way; 4 096 is MySQL's column count, past SQLite's
default 2 000, so a table `fennec import` copies fits. A file holding more
places -- 0.2.0 had no bound -- opens as it is (`Schema::decode` counts
none): no read refuses what a write took. Its collection takes every alter
that adds no place, a rename and a drop: the count is held where
`Schema::new` asks for it -- a `create`, a declared schema, an import --
and on an add (`places_full`); an alter's check of the fields it leaves
counts none (`Schema::checked`). A rename first went through
`Schema::new`, which refused it on a collection of 4 097 fields ("declares
4097 fields") though it adds no place
(`compact_places::a_collection_past_the_bound_takes_every_alter_but_an_add`,
a schema of 4 097 fields made whole, as 0.2.0's parser made one, and one of
4 094 and four dropped places). A copy takes its primary's schema as it
comes.

*The rest of a compact.*

- From the first store a compact changes until every store points at the
  new file, a panic fails the database (`compact_unwound`), as one landing
  a block does through `unwound`. A server takes a lock a panic poisoned as
  it stands, and stores half pointed at the new file would read a
  handover's records at the old one's places.
- Beside the database nothing changes before the side file takes the
  file's place. From there to the last store, a panic fails the database
  too (`adopted_beside`).
- A rewritten file the sink cannot map (`Sink::remapped`: the file's length
  unread, the mapping refused) fails the database as well. `repoint`
  answered `Ok` there, and the stores read on from the old file's mapping,
  which they hold. The next handover then read the records appended to the
  new file at their places in the old one. A checkpoint and an adopted
  image reach `repoint` too, and fail alike.
- Under the lock, the stores are compacted one collection at a time before
  the rewrite (in memory into fresh segments, over a mapped file the
  reclaimed documents written again), and the only refusal there is a
  location outside its segment or the file. Met at a later collection, it
  left the stores before it compacted, their counters and their records'
  places ahead of the file -- over a mapped file, frames the file never
  held, which no handover then took in. It fails the database now
  (`Database::storage`), as the rewrite's own copy of that record already
  did: writes stop until the file is opened again, which reads back what
  the file holds, and a server's compaction asks no failed database again
  (`compact_due`). No write makes such a location, so a test puts one
  where the store is read (`unwinding`'s `refused`). Beside the database
  the copies are the maintenance's own: the same refusal leaves the
  database as it was, and the compact refused.
- A refusal the server's compaction meets at every look is counted in
  `fennec_auto_compactions_refused_total` each time, and logged once in its
  words, until the words change or a compact runs (`link::refusal_is_news`).
  It was logged every five seconds for as long as it stood. Left after
  this change: a damaged location met beside the database, which reads of
  that row meet too; a side file the disk refuses (`Error::Io`, the disk
  full); and a schema changed during the compact, which the next look gets
  past. An image adopted during it is no refusal: the compact ends at its
  next look and the line says so ([an image ends a
  compact](#an-image-ends-a-compact)). None is what a document holds. The native
  library's `Compactor` keeps no log, and tries again at its next look.

## Compaction and the page cache

**A file is compacted before it outgrows the page cache** (`cache.rs`,
`CompactPolicy::memory`, `due_in`). There is no cache of fennecdb's own, so
what the reads need in memory is the file's pages holding a live record --
and under updates at uniform keys that is every page until a compact: a
million 1 KB records updated until the file stood at 2.1 GB left one on
every 16 KB page and 94% of 4 KB ones (a simulation of the bench's keys).
Past the cache every read and update waits for the disk in turn, whatever
is dead: in a container held to 2 GB (`docker run --memory 2g`), at half
the file dead, the file stood over 2 GB 69-74% of the time and 5M updates
took 358-511 s, 3.5-4.1k a second at the median 100 ms against 79k while
it fitted, 0.81-0.90M major faults, compacts of 38-99 s; on this Mac beside
1 GB wired by a ballast (`mlock`), 82-535 s. So a file is compacted too
once a third of what the compact writes is dead -- four bytes written a
byte updated at most, against two -- where its live records fit the room
the page cache has for it (`cache::room`) and either the file has reached
three quarters of that room (`ROOM_SHARE`) or the process takes 500 major
faults a second (`cache::faulting`, `getrusage`, over a second or more).
The room is exact on Linux -- `MemAvailable`, and a cgroup's limit less
what the group holds that is not file pages, from its own group up -- and
not on macOS, whose figure (physical memory less the apps', wired and
compressed pages) grows under the pressure as it compresses the apps:
2.4-2.9 GB while a 1.5 GB file was read from the disk at 5-7k faults a
second. On Windows it is `GlobalMemoryStatusEx`'s available memory, the
standby list among it as `MemAvailable` counts the cache, and a job's
memory limit at most, a container's; Windows counts no fault that waited
for the disk apart from the rest, so `cache::faulting` says `false` there
and the room alone decides
([windows.md](windows.md#7-what-else-windows-differs-in), 7j). The faults are the macOS half: beside the ballast, the rule
without them took 226-361 s, with them 191-260. A compact's own
faults -- the old file's records read, the new file read in -- are
forgotten once it is done (`cache::forget_faults`): counted, the next
look found the process faulting, and a 1.6 GB file that took none was
compacted every 6 s. A compact whose old and new files would not fit
together, or that starts while the process faults, writes the new one past
the cache (`SideFile::past_cache`: `F_NOCACHE`, or put on disk and
`POSIX_FADV_DONTNEED` a sixteenth of the room at a time, since written
pages stay until they are on disk -- [a compact's pages on their way to
disk](#a-compacts-pages-on-their-way-to-disk); none on Windows, whose `FILE_FLAG_NO_BUFFERING` asks for writes
the image's writer does not align) and reads it in after the swap rather than before: through the
cache its pages pushed out the old file's, which the reads need until the
swap, and the writer ran at 5-6k updates a second through a compact, 8k
with the pages dropped once the image was written, 18-25k dropped as it
went; read in before the swap, the writer ran at 6.2k a second through
a compact and the swap held the lock 24-60 ms, after it 18.6k and 6-14 ms.
With all of it the container's 5M updates took 80-100 s against 358-511,
the file at most 1.9 GB, 34-39k major faults against 0.81-0.90M, compacts
of 3-6 s, the reads during them p99 0.44-0.49 ms against 4.6-6.5 (max
113-517 ms against 220-534: a read meeting the new file as it comes in
after the swap), for 3.0-3.2 bytes written a byte updated against 1.9-2.0;
on the Mac, 191-260 s against 82-535 and 3.3-3.6 bytes written a byte --
macOS gives a growing file more of the machine as it compresses the apps,
which main's 82 s run had and its 535 s one did not, and a file kept small
is not given it: steadier, never the best case. A file that fits moves
nothing: 250 000 records (29-31 s, the median 100 ms 174-181k, through a
compact 153-156k), YCSB A, B and F in process (with the memory free A at
16 threads 82-92k -> 133k, the rest within the runs' spread; beside a 1
GB ballast on a quiet machine, against the same build with `memory` off,
two ABBA quartets, A at 1 thread 50-99k -> 101-148k and at 16 47-60k ->
72-127k, B at 16 197-460k -> 475-576k, F at 1 78-90k -> 111-202k and at
16 71-83k -> 102-115k, B at 1 313-476k against 412-477k -- one pair
beside other agents' builds had A at 1 at 29.7k -> 24.1k),
`make concurrency-bench` and `make requests-bench` in ABBA turns as on
main, the browser module byte for byte (`cache.rs` is `std-fs`'s). Rejected: `MADV_RANDOM` (Linux reads 128 KB
around a fault, the neighbours the next reads want: 806-811 s, 561-608
with the rule), a look every second rather than 5 s (13 compacts for 10,
3.8 bytes written a byte, no faster), writing an update over its old
record (its torn write is no torn tail to cut but a corrupt record mid-file,
and a pin, a handover's `Landed`, the sync log, a replica's apply and the
archive all take the file as only growing), dropping the pages only dead
records hold (none, by the count above), a compact ordering the records by
heat (a uniform workload has none; YCSB's hottest quarter of 16 KB pages
takes 77% of reads in id order against 96% by heat, which matters only
once the live records outgrow memory, and E's scans want id order).

### A compact's pages on their way to disk

**What a compact writes past the page cache goes to disk a sixteenth of the
room at a time** (`fs::past_step`, `fs::Steps`). A page a process writes
stays in memory until it is on disk, and a cgroup, whose limit counts it,
cannot reclaim it before: a written page holds the container as an
anonymous one does until its writeback ends. The side file past the cache
(`SideFile::past_cache`) and the scratch file a compact reads the file in
turn through ([below](#reading-the-file-in-turn)) were synced and their
pages dropped every 64 MiB whatever the room, and the scratch file's last
stretch, less than that, never: the read back let each bucket go
(`POSIX_FADV_DONTNEED`), which drops no dirty page, while the side file
filled its first 64 MiB. The P6 soak's primary, in a container of 512 MB
holding 417 MiB of its own, was OOM-killed in a requested compact with 84
MB of `file_dirty` in its cgroup and 15 MiB of clean file pages left to
reclaim -- its two files' steps at once, a sampler a second having seen
64 MiB on an earlier compact.

Now a step is a sixteenth of what `cache::room` gives -- the memory the
page cache has, a cgroup's limit less what its processes hold that is not
file pages -- between 4 and 64 MiB; a write longer than a step, a bucket
copied in turn among them (16 MiB), goes in pieces; and the scratch file is
settled -- every page on disk and dropped -- as its deal ends
(`Scratch::settle`), before the side file takes a byte of the bucket read
back, and the side file before each deal (`ImageOut::settle`), before the
scratch file takes a byte: one file's steps at a time. Left, the side
file's last step stood dirty beside the scratch file's two where two
collections past the in-turn floor were copied, three sixteenths of the
room. On Linux and Android, below the ceiling, each step's fdatasync runs
on a thread of its own while the compact writes the next, and is waited for
as that one ends, the pages then on disk dropped (`POSIX_FADV_DONTNEED`): a
step dirty and one on its way at most, an eighth of the room, the disk
writing one while the compact fills the next. At the ceiling, from a GiB of
room or with none known, each step is synced where it ends, as every 64 MiB
step was before the steps followed the room: a step dirty at most, a
sixteenth of the room or less, and the compact as fast as it was (below) --
on a thread it took 4% longer there, for a bound that room does not need.
The thread is the system's (`pthread_create`), running the fdatasync alone,
rather than std's (`std::thread::Builder`), whose packet, spawn hooks, name
and output capture no sync uses: the steps on std's grew the shell's code 3
264 bytes and took the binary a page past its budget ([binary
sizes](benchmarks.md#binary-sizes)); on the system's, each step function
kept once and their io errors made the crate's in one place (`fs::failed`),
1 280, and no binary a release ships grew a byte (x86_64 musl, built as CI
builds them). The thread makes its fdatasync again where a signal cuts it
short (EINTR), as std's `sync_data` does for a step synced where it ends
(`cvt_r`): a sync over NFS or FUSE is long enough to meet one, and the
compact failed with it where an inline step went on. One failing with no
error number fails with EIO, never as a success (`fs::sync_failure`). That
took the shell's code 64 bytes more, 1 344 in all, and its binary and
every other a release ships none (x86_64 musl, as above). A
file dropped with a step under way -- a failed compact's -- joins the
step's thread first (`Steps`' drop), so none outlives the compact. The
writes a rewrite beside the database makes under the
write lock, the last round's (`Database::finish_beside`), end no step
(`SideFile::unstepped`): the sync after them puts them on disk at once,
where each step past the first waited for the one before it under the lock,
sixteen fdatasyncs at the 4 MiB floor where 64 MiB took one. The in-turn
copy's buffers take a quarter of the same room at most (`in_turn::budget`),
so from 64 MiB of room up its buffers and its pages on their way together
stay under half of it, the rest left to the old file's pages, which the
reads need until the swap. The floor keeps a step a run of large requests
the disk takes whole and the steps few, 256 a GiB, a thread and an
fdatasync each; the ceiling is the step as it was, reached from a GiB of
room. Where no thread or descriptor can be had, a step is synced where it
ends, and a file dropped mid-step -- a compact that failed -- waits its
fdatasync out. macOS writes both files past the cache (`F_NOCACHE`) and
Windows through it, as before: neither steps.

*Not a write's durability.* None of these files is the sink's -- the side
file is synced whole before its swap, under no lock (`SideFile::sync`), and
the scratch file is unlinked -- so a step takes no lock of the database's
and never the sink's disk: `Sink::syncing`, a `try_lock` of it, says no
durability for one, and a write's buffer or a handover is put off for none,
as before. What a step can hold up is a write's own fsync on the same
volume, which flushes the disk's cache of whatever reached it unflushed and
shares the journal's commits: each step's fdatasync flushes what the step
wrote itself, so a write's fsync meets a step's at most where main's met
64 MiB.

*Measured* (a scratch program over `Database::maintain`, the compact beside
the database, its cgroup's `memory.stat` read every 5 ms; `docker run
--cpus=3 --memory 512m --memory-swap 512m`, Linux 6.12 aarch64 in macOS's
Docker, an ext4 volume; the 1-minute load under 4 at each run's start,
main and this change in ABBA turns, a run the load rose past 5 in left
out; a million 1 KB documents each updated once at a random key, 2.04 GB,
1.02 live). With 300 MiB held by the process, as the soak's server held its
indexes -- `cache::room` 186-190 MB, a step of 11.9 MiB -- main left 33-41
MiB dirty or on their way at the peak, this change 15-23; with 11 MiB held
-- 491 MB of room, a step of 30.7 MiB -- main left the soak's 80, this
change 34-37. The kernel throttles a cgroup's writer by a share of what it
could hold of the file, clean pages counted, which is all that kept main's
peak under its 64 MiB steps of two files; at 190 MB of room it holds this
change's under its two steps too, 64 MiB steps on the same thread peaking
at 15-22, and the sixteenth is the bound where it allows more.

The compact alone took 4.75 s at the median on main and 4.95 with this
change, 43 and 41 runs in six sessions: this change's median 1.7-4.7%
above main's in four quiet sessions and 4.7% below in a fifth; with writes
beside it 2.5-2.9% above. Steps of 64 MiB on the same thread took as long
as a sixteenth's (4.80 s at the median against 4.77 and main's 4.59, ten
runs each), and main's own 64 MiB steps synced where they end, with the
scratch file settled and the writes cut at the steps, as long as main
(4.64 s against 4.60, six runs each): what costs is a step's fdatasync
running beside the compact's writes, the price of the bound, which an
fdatasync where each step ends pays several times over (below). On macOS,
whose files are written past the cache as before and step nowhere, the
code is main's: 4.2-11.2 s on main and 8.2-12.1 with this change, six runs
each, the spread of a laptop's disk.

Every step above ran on a thread, as this change first had them at every
room; from a GiB of room up a step is synced where it ends. Measured again
so, in the same container and data, main and this change in ABBA and BAAB
turns, a run whose 1-minute load was 5 or more at its start or its end
left out: with 1536 MiB, 11 of them held -- `cache::room` 1495-1504 MB, a
step of 64 MiB -- the compact took 6.77 s at the median with this change
and 6.89 on main, twelve runs each (5.93-9.38 and 5.72-8.86), the pages
waiting for the disk peaking at 64 MiB against main's 88-90, main's
scratch file's last stretch dirty beside the side file's first step. With
512 MiB, 300 of them held -- 190 MB of room, a step of 11.9 MiB, on the
system's thread -- 5.57 s against main's 5.27, thirteen and twelve runs
(4.93-7.75 and 4.77-7.13; in the quietest of three rounds, 5.27 against
5.19), the peak 13-22 MiB against 35-48: the price of the bound where
memory is tight, as above.

The writes beside it. With a write made durable every 2 ms (`--sync
always`, a kilobyte a write into [the sync log](durability.md#the-sync-log)),
its fsync took 19.9-24.2 ms at p99 during main's compacts and 9.2-19.4
during this change's, 27-64 ms and 29-60 at the most, the compacts
4.03-4.28 s and 4.15-4.31 (one of 5.39). With writes buffered and synced
every 250 ms (`--sync 250`, the default, the file's own fdatasync), the
syncs took 1.1-17.8 ms at the median beside main's compacts and 1.5-3.3
beside this change's, twelve runs each in three sessions, the compacts
4.59 and 4.71 s at the median. Of the eight runs a side whose every sync
was timed, a sync took 41-90 ms during six of main's compacts, as one met
a 64 MiB fdatasync, and during one of this change's, 73 ms in its last
fifth of a second; none took 40 during the other seven. The first sync
after the swap took 79-154 ms in each of this change's eight runs so timed
and 99-120 in six of main's eight -- as long with steps of 64 MiB, and
with the scratch file's last step left to the kernel as main left it: the
swap's, every step's fdatasync waited for before it, which this change
does not touch.

*Rejected.* `sync_file_range` -- `WRITE` for a step, `WAIT_BEFORE` for the
one before, no journal commit, as first built: the same peaks, but nothing
flushed the disk's cache of the compact's writes but the next fsync on the
volume, the database's own. With writes synced every 250 ms its syncs took
53-64 ms at the median beside the compact against main's 3-5, and the
compact 6.42-9.10 s against 6.09-7.38; beside a durable write every 2 ms,
4.70-4.93 s on main against 5.15-5.41. The same with each step waited for
whole (`WAIT_BEFORE | WRITE | WAIT_AFTER`, a step at most): 15 MiB at the
peak, 4.59-5.35 s alone against 4.23-4.55 pipelined, the disk idle while
the compact filled a step. An fdatasync each step where it ends, as main's
64 MiB steps were synced: 5.79-6.90 s alone against 4.79-5.20 with
`sync_file_range`, the compact idle while the disk wrote. A step of a
thirty-second of the room: 9.4 MiB dirty at the peak, the syncs and the
compact as a sixteenth's -- twice the threads and fdatasyncs for a bound
the room already allows. Letting go of only the stretches a step synced,
never a page the next one dirtied -- `POSIX_FADV_DONTNEED` starts a dirty
page's writeback and, failing to drop it, drains every CPU's page lists to
try again -- for the time above: no faster, 5.13 s at the median against
4.97 letting go of the whole file and 4.89 on main, eight runs each.
Leaving the pages to the kernel's dirty
throttling, as main did: the 80 MiB above. The kernel counts the clean
pages a cgroup could drop as room for dirty ones, and a compact reading
the old file fills the cache with just those.

### A replaced file let go of in steps

**The file a rewrite replaced is emptied a step at a time, then closed**
(`fs::release`, Linux and Android, on ext4, XFS, Btrfs and F2FS). A compact, a checkpoint or an image a
replica adopts renames a new file over the database's, and the old one,
unlinked, went with its last handle: the sink's, closed at the swap, or the
last mapping of it, a store's dropped after the lock or a pin's. On a file
system mounted with `discard` -- Docker Desktop's VM mounts its ext4 so
(`/dev/vda1 /data ext4 rw,relatime,discard`), as some distributions and
cloud images do -- that close freed every block at once, and ext4 sends
their discards as the journal commits, the commit waiting on them
(`submit_bio_wait`): every fsync behind that commit, and every read the
disk queued behind the discards, waited. The P6 soak's `--sync always`
server paused whole for 0.25 to 0.4 s, every connection on a futex behind
the thread holding the write lock or the sink's disk, which sat in D state
on a page fault (`folio_wait_bit_common`) or the sync log's fsync; 14 of
16 compacts of its replica, on the same disk, ended within a second of a
pause of the primary. In a bounded repro -- the server `--sync always` in
512 MB, 600 000 records and a 20 000-row `@hnsw` collection, 1 000
requests a second on 32 connections -- 1.5 GB freed on the same disk
paused it 252-351 ms, 1 GB 257 ms, and the primary's own `compact
usertable` (758 -> 630 MB), whose old file and side files went with 960
MB of discards, 233 ms: about 0.25 s a gigabyte. RocksDB meets the same
with its deleted files (`DeleteScheduler`, truncated by
`bytes_max_delete_chunk`).

Now the sink hands the old file's handle to `fs::release` at the swap, and
one thread -- the system's (`pthread_create`, as a compact's steps'),
detached, made when there is a file and ending when there is none -- cuts
it `STEP` at a time with `ftruncate`, each step fsynced so that its
discards go out in a commit of their own rather than with the next steps'
at the database's next sync, `PACE` apart, one step a pace whatever the
number of files, and closes it once a step is left. Nothing is held
across a step: the swap's push of the handle is a `statx`, a `statfs`, a
lock and a push under the write lock, where the close was. Where the
thread cannot be made the file is closed as before, and said; on macOS
and Windows it always is -- APFS and NTFS issue no discard as a file
goes, trimming later on their own.

*Room.* What the files waiting hold on a volume is judged against the
room it has left, together, once a look (`fstatfs`, `Room`): where they
hold more than it has left but `RESERVE`, 1 GiB, they are closed at
once, the oldest first, until what is left fits -- a write refused for
room is a storage error, which stops every write until the database is
opened again, where a pause is a pause. Judged against the one file
taking the step, as it first was, a thousand deleted tenants of 100 MB
each passed on a disk with room for any one of them, and the queue held
100 GB back for the 160 s it takes at 640 MiB a second -- on the nearly
full disk that is often why tenants are deleted. Judged with no reserve,
as the second version was, the queue could hold back all but the
volume's last bytes (70 MB waiting with 80 MB left), and a fast writer
could fill those between two looks -- a pace, a step's fsync and the
closes before it. The reserve is that room: a gigabyte is about half a
second of a sequential write on an NVMe disk. A volume with less to
spare lets its files go as they went before any of this, a pause rather
than a refusal. After a close the next file on its volume asks the room
again before it is judged: credited with the closed file's length
instead, a look counted room no close gave, a file another open still
holds freeing nothing as it is closed here -- on a 290 MB ext4 loop
mount with 109 MiB free and four files of 40 MiB waiting, the two
oldest were closed under another's open, the free space stayed as it
was, and that look counted 80 MiB back. A volume is its device number,
which Btrfs gives each subvolume of a pool, and its `f_fsid` too, the
subvolume's id folded in (seen on a loop mount: its top level and two
subvolumes, three devices, three ids, one free count): files on two
subvolumes of one pool are judged apart, each against the whole pool's
room, and may hold back up to twice what it has to spare. The pool's
own id takes the subvolume's to unfold, from an ioctl of Btrfs' own or
Linux 6.10's `statx`; no key a `statfs` gives alone, so it is left so.
And past `HELD_MOST`, 8 GiB, a file is closed as it is unless it is the
only one: a compact's file, the case all this is for, goes in steps
whatever its size, and the queue holds no more than 13 s of steps and,
every file in it past a step, 256 descriptors -- a quarter of the 1 024
a shell gives a process, the share `accept`'s held refusals keep to. A
file past it goes as it went before, each delete's discards with its
own request rather than in one burst. The room is asked through
`fstatfs` on every target, `fstatfs64` on a 32-bit glibc or bionic one,
whose plain call has 32-bit counts: 32-bit Android asks it too, where
the first version asked `fstatvfs` on 64-bit targets alone.

*Errors.* A step's `ftruncate` or fsync that fails, a lease refused
otherwise than by another open, a thread that cannot be made: the file
is closed as it stands, the database going on as it did before any of
this, and a line on stderr says so, the same line once. None is counted
in `/_metrics`: no counter there is about a file let go of, and a new
name is a surface 1.x keeps ([compatibility.md](compatibility.md)).

*Never under a mapping.* A page of a mapping past its file's end is the
process's end to read (`SIGBUS`), and the old file stays mapped after the
swap by whatever read it: the stores until they are dropped after the
lock, a pin (`Database::pin`, [pinned reads](engine.md#pinned-reads)) --
a long read, a stream's seed, an image a replica or a backup takes
(`pin_image`) -- for as long as it runs. Each holds the mapping by an
`Arc` (`store::Base`), and its last drop is the `munmap`; so every
`Mapping` notes its file's device and inode in a list as it is made and
takes them out after its `munmap` (`release::mapping`, `unmapped`), and the
thread cuts nothing while the list names the file, looking again with a
backoff to one look every 5 s. A pin held across a compact is the test
(`tests/release.rs`): the thread looks and waits, the old file's length
unchanged as `/proc/self/fd` shows it, the pin reads every page; once the
pin goes, the file is cut in steps. With the wait taken out the pin's
read was `SIGBUS`. Rejected: a token each mapping of the sink's file held,
dropped with the last -- the side file's mapping, which the stores read
after an image is adopted, is made before the file is the sink's, and a
mapping made any other way (a read-only open, an archive's end) would
have held none; and `/proc/self/maps`, which over overlayfs names the
inode beneath the overlay, not the one the handle's `fstat` names.

*Never under another open.* Another process may hold the old file too: a
`fennec --read-only`, `fennec mcp --read-only` or `fennec types` maps it
(they take no lock, [single writer](engine.md#single-writer)), and a `cp`
of the file reads it -- cut, the first is `SIGBUS` and the second a copy
cut short, where before both read the file as it stood. A write lease is
granted only where no other open of the inode stands (`F_SETLEASE`,
`F_WRLCK`: Linux 5.3's counts of the opens to read and to write, a
mapping's open among them until it goes), so the thread takes one and
lets it go at once, and cuts only after one was granted; nothing can open
the file after, no name leading to it, but through `/proc/<pid>/fd`.
Refused for 5 s once no mapping holds it, the file is closed as it is,
its space then the other holder's to free, as before; a file the
server's user does not own, or leases turned off: closed as it is at
once. A file a hard link still names (`st_nlink` above 0) is no file to
free, and closed; one a step would take whole, too.

*Only where the lease counts every open.* A lease counts the opens of
the inode it is asked on, and a mapping counts as the open it was made
through for as long as it lives -- on a file system whose mapping holds
that file. Overlayfs does not: it points a mapping at the file beneath
it, so a reader that mapped the file and closed its descriptor, as
`open_read_only` did, is in no count of the overlay's inode. An
independent review's repro (Docker, kernel 6.12.72): a child opened the
file to read, mapped it and closed the descriptor; the parent unlinked it
and asked for the lease. On overlay it was granted and the child died of
`SIGBUS` at the first `ftruncate`; on ext4 and tmpfs it was refused, and
on overlay too while the child kept its descriptor. Its Rust test, a
mapping noted nowhere made through an open since closed, took 0 steps on
ext4 and 7 then `SIGBUS` on overlay. So both sides changed:

- a file is cut only on a file system whose lease is known to count
  every open and mapping of it, by `fstatfs`'s `f_type` (`counted`):
  ext2/3/4, XFS, Btrfs and F2FS (Android's `/data`), block file systems
  whose mapping holds the file it was made through. An allow-list, not
  a deny-list of overlayfs: a file system that stacks on another or
  keeps its own counts (NFS, FUSE, SMB, 9p, virtiofs) may grant a lease
  beside a reader, and the next nobody named would be cut under its
  readers; one left off is closed as it is, which costs a pause on a
  `discard` mount and never a reader. tmpfs is left off too: it
  discards nothing, so a step there only holds memory back. A file
  removed or renamed over is asked before it is opened to write
  (`to_release`): on overlayfs that open would copy a lower layer's file
  up whole;
- a read-only open keeps its descriptor for as long as its mapping lives
  (`Mapping::reading`), so a lease sees it wherever leases are granted.

`fs::release`'s tests hold both, run in Docker on its overlay root and on
an ext4 volume: a mapping noted nowhere is never cut under (ext4: the
lease refused, the file closed as it is after 5 s; overlay: closed at
once), and a read-only open's descriptor stands beside its mapping and
the lease is refused while it lives. The same tests passed on XFS, Btrfs
and F2FS loop mounts and on tmpfs in a privileged container (kernel
6.12.72): on each of the three the lease was refused beside the mapping
noted nowhere, and the file closed as it was after 5 s.

*A test's record.* What a test asks of a file's release -- whether the
file was handed over, in how many steps it went, how many looks found it
mapped -- is a watch's (`fs::ReleaseWatch`), made from the file's
metadata while it still has its name, before the swap, the rename or the
removal hands it over. A record kept by inode number, as one was, is not
its file's: once the file is closed its number is free, and ext4 gives it
to the next file made in the directory -- the very next one, beside a
file let go of in 7 steps -- whose own release, however small, began by
forgetting whatever was noted under that number. Tests that held a copy
of the descriptor (the same open, which the lease does not count) kept
the number theirs; one that cannot -- a rename or a removal opens the
file itself -- waited on a record another test's file had erased:
fennec-http's restore over a file waited its whole minute and failed in
a merge group (#781's, run 47823115806), among some 370 tests of one
process making and letting go of files. So a watch knows its file by
device, inode and birth time -- a file given the number of a watched one
that was closed unhanded is another -- keeps its own record, out of any
list another file's could push it from, and keeps the file open once it
is let go of, a step's bytes at most by then, until the test drops it:
meanwhile no other file is given its number. Its handover is noted as
`release` is called, so a restore or a delete that hands nothing over
fails its test at once, where the wait took a minute to say so. It is
built only where tests run -- debug assertions, and fennec-core's own
tests in any profile -- so a release binary carries none of it, and it
replaced the list of the last 64 files let go of and its forgetting,
which only tests read; under `cargo test --release` outside fennec-core's
own tests no watch can be made, and the tests that wait through one skip
those waits. Measured in Docker on an ext4 volume, three busy loops beside
on `--cpus=3`: on main, a record was gone once the first file made after
its file in the directory, which took its number, was let go of; with the
watch's keeping taken out, the second file made took it. fennec-http's lib
tests, main's and the watch's in turns for two hours, 119 runs each:
none failed on either side, the race main lost in CI rarer than that. The
watch's two tests 500 runs: 3 failures of the identity test while it
closed its file in the tick it was made in, none once it waited for a
later birth. With the rename and the removal handing nothing over, main's
two tests waited 60 s each and said "never let go of"; the watch's failed
in 0.21 s, saying the file was not handed over. A release build's
`release` is cheaper by what it no longer keeps -- a large file closed as
it is 730 ns a call on main, 495 here, with 64 records kept first; a
one-byte file 1 795 against 1 755 (aarch64, in turns) -- and fennec-server
and fennec are 24 bytes smaller (aarch64-musl). A test that looks for
the file's own descriptors (`tests/release.rs`, by device and inode
through `/proc/self/fd`) looks only while something holds the file: the
watch, then a second open of it made through the watch's descriptor, so
that the watch's closing it is seen while the number is still the
file's. Looked for once the watch went, a file made in between took the
number and, held open, read as the old file never closed: in each of 3
runs where a file of another directory was made there, and in 6 runs of
60 beside a test making files (none in another 60); held, none in 50
runs of the first and 180 of the second, 60 of them beside two busy
loops. Rejected: a longer wait
or a retry, which leave the record
erased; skipping the forgetting for a small file, which hands a test an
older file's record under a new file's number; a test binary of their
own, where two tests of one process still let go of files beside each
other; and copying the queued descriptor out of `/proc/self/fd`, a race
with the thread.

*Every way a large file goes.* The compact's swap (`FileSink::swap_in`,
which a checkpoint, a compact under the lock or beside the database, a
replica's image adopted -- `Database::adopt`, `adopt_side`, a reseed's
too -- and the native library's and a tenant's all take); a deleted
tenant's file, a move's source after its flip among them
(`fs::remove_in_steps`, which opens it before the unlink); a file `fennec
restore`, `fennec backup` or `fennec unseal --force` renames over, and the
shell's `.save` (`fs::rename_over`); a failed compact's side file and the
scratch file of a compact in turn ([reading the file in
turn](#reading-the-file-in-turn)), each as large as what it holds, through
a copy of their descriptor; a leftover an open sweeps (`remove_left`: a
`.compacting`, `.beside`, `.taking` or `.saving` as large as the
database, which a node's tenant opened while the others serve would free
on their disk); and an archive's pruned image. An archive's segment (64
MiB at most) and the sync log (260 KB) go as they did.

*A stop, a crash.* A stop abandons what is left: the server's one shutdown
([durability.md](durability.md#the-one-shutdown)) neither waits for the
thread nor asks it anything, and the process's end closes the handle, the
rest of the file freed then in one go -- the moment no request is waiting.
`fennec backup` and `fennec restore`, whose rename let go of a file a
moment before they exit, wait for it, a minute at most
(`fs::releases_settled`). A crash or a kill mid-release leaves an unlinked
inode, which the kernel frees as the process ends, or the file system at
its next mount after a power cut (ext4's orphan list); no name leads to it,
and nothing opens it again.

*Step and pace.* Chosen in the repro above, a 1.5 GB file written on the
same disk and let go of from a shell beside the server a step at a time,
each an `ftruncate` and an fsync (`dd seek=... conv=fsync`), as the thread
does: once, and in steps of 64, 32 and 16 MiB 50 ms apart, three of each
in turns, on a machine running nothing else. The most the load's sends
fell behind their schedule while it went: freed at once 62-136 ms;
stepped 19-27 ms (64 MiB, 1.6 s for the 1.5 GB), 20-28 (32 MiB, 2.8 s)
and 26-36 (16 MiB, 5.2 s), against 30 at the most outside the frees --
each at the run's own noise. An earlier run beside another agent's
benchmark had the same order: at once 82-636 ms, stepped 28-37, 20-201
(the 201 in a write's wake) and 10-30. So 32 MiB every 50 ms: 2 GB goes
in about 3.5 s, near the 3 s of the diagnosis's prototype (64 MiB every
100 ms, no fsync of its own, the server behind by 112 ms; every 50 ms,
70), a step's discards half of its; a smaller step bought nothing the
noise shows and holds the space longer.

*Measured* (the repro above, `docker run --memory 512m`, each compact of
its file 655-663 MB into 626-631, on Docker Desktop's VM disk mounted with `discard`; beside it a second
server, as a replica on the same disk is, `--sync 250 --auto-compact
off`, 1.2 million rows of which nine in ten were then deleted, a 1.24 GB
file compacted into 127 MB; the second's `compact usertable` 20 s into the load and the
primary's own four times, 60 s apart; this machine running nothing else,
main and this change in ABAB turns). The most the load's sends fell
behind their schedule in the 8 s after each compact answered: the
second's free of its 1.24 GB file 535 and 613 ms on main, 56 and 26 with
this change; the primary's own compacts 251-396 ms on main (eight), 11-88
with this change (eight), against at most 26-80 ms outside every compact
in the same runs. The device's time discarding was the same (main
357-702 ms a compact, this change 282-631), spread over 2.6-3.7 s from the
swap rather than one burst; diskstats counted more sectors discarded with
the steps (3.1-3.9 GB a compact against 1.2-1.4), in the same time. The
compacts themselves took as long: the primary's 3.5-6.7 s on main and
3.9-5.3 with this change, the second's 1.9-2.1. With the second's file at
1.50 GB (1.45 million rows, compacted into 153 MB), its free 406 ms on
main and the primary's compacts 243-317; with this change 62, 255 and 65
ms, the primary's 22-117 -- three runs other programs' load shared, the
lag outside every compact up to 209-581 ms against 26-80 in the quiet
runs; in the 255 ms the device spent 342 ms of 800 discarding: a device
slowed by the rest of the machine meets even 32 MiB steps.

### Reading the file in turn

**A compact of a file past the page cache reads it in turn, and writes
what a compact by id writes** (`store::in_turn`). The new file lays each
collection's live records in id order, so `Store::write_live` walked the id
index and copied each record from wherever its last write had put it:
after updates at keys drawn at random, a page of the mapped file at a time,
at random. Past the page cache each was a read from the disk -- the P6
soak's dry run 3, a server in a container of 512 MB over a 2 GB file of
1.0-1.1 GB live, took 110-344 s a compact at 139-180k major faults a
minute, the writer at 1 500-2 000 ops/s meanwhile, against 3-6 s where the
file fitted. Every release that mapped the file compacted so, 0.1.5 to
0.2.0. Now, where the file is past the room `cache::room` gives it or the
process waits for the disk (`cache::faulting`) -- the rule the side file
is written past the cache by -- and the collection holds 4 MiB live or
more (`in_turn::FROM`), the records are read from the old file's start to
its end and put in id order on the way, in the same bytes.

Each record's place in the new data record is known before a byte of it
is read: the frames are laid in id order, each where the one before it
ends, so a walk of the id index sums them (`Store::buckets`) and cuts them
into buckets of ids, each at most the budget -- a quarter of the room,
between 4 and 16 MiB (`in_turn::budget`) -- or one record longer than it.
Then one pass over the store's frames as they stand, the mapped stretches
by their place in the file and then the segments in turn, keeps each frame
the id index points at (`each_standing`) and deals it into its bucket's
stretch of a scratch file beside the database, through a buffer a bucket:
the budget shared out between them, 64 KiB to 1 MiB each, 256 buckets at
the most (`BUCKETS_MOST`, below). The scratch
file is laid out as the data record is, a bucket's stretch where its frames
go in the record and as long, its frames in the order they were read.
Then each bucket in turn is read back into one buffer, each frame put at
its place by its id (`Places`: a slot of the id index's dense span each,
and the bucket's run of the sparse ids, sorted once a store and found by
halving -- a scan of the sparse map a bucket was buckets times sparse ids),
and the buffer written into the new file. Where
one bucket holds the collection, no scratch file is made: the frames are
put in their places in the buffer as they are read (`in_memory`). The new
file is the one a compact by id writes, byte for byte, so nothing that
reads it changes: the image's index, `relocate_live`, an open, a scan, a
replica. The choice is `Store::compact_live`'s, which a compact's data
record is written through, and it is made by the out (`ImageOut::in_turn`,
which a rewrite's image under the lock and a compact's side file beside the
database answer, and nothing else): a snapshot's out asks nothing, and an
image a pin sends (`pin_image`) is written out by `Store::write_live`, the
walk by id, which asks nothing. The two are methods apart on purpose:
with the check inside `write_live`, inlined or not, the walk's loop kept
one register fewer and reloaded the out from the stack every record --
19 000 to 25 000 instructions more of 5.67 million for a pinned image of
10 000 rows (macOS's counts) -- and with it apart the loop is main's,
instruction for instruction.

*What it holds.* In memory, the buckets' buffers while the records are
dealt -- the budget shared out between them, each at least 64 KiB, so 16
MiB together at the most whatever the file: at most 256 buckets
(`BUCKETS_MOST`, 16 MiB over 64 KiB), past which -- 4 GiB of live records
in a collection at the most budget, 1 GiB at the least -- the records are
walked by id, nothing made. The bound is the deal's own: this change's
second round gave each bucket 64 KiB past 256 of them, which held 1/256 of
the live bytes -- 400 MiB for 100 GB of documents of 100 KB, a memory the
room the budget is cut from never weighed -- and a smaller buffer a bucket
writes the scratch file a smaller piece at a time, at random between the
buckets; a pass over the file for each 256 buckets is the window rejected
below. Then one bucket's buffer, 4 bytes a slot of its span of the id
index and a read buffer of 1 MiB while they are read back. The budget's ceiling is measured (below): buckets
of 64 MiB took the process's anonymous memory to 76-78 MB, of 32 MiB to
44-46, of 16 MiB to 28-30, where the walk by id peaks (27-29), and the
time no further than the runs' spread -- 5.0-8.1, 5.2-7.9 and 4.6-6.6 s.
The first round's list of the live records by place held 16 bytes a
document more, 16 MB a million. On the disk, the
collection's live bytes once, for as long as its record is written, one
collection at a time: the scratch file is made only where the volume gives
twice the live bytes and 64 MiB beside what is written so far -- the
scratch, the data record still to come, the records after it and the
writes landing meanwhile (`fstatvfs`, `fstatfs`, Windows'
`FILE_FS_FULL_SIZE_INFORMATION`) -- and the records are walked by id
otherwise, as they are where it cannot be made or the volume cannot be
asked. The room is a snapshot, asked as the scratch file is made: a node
compacting several tenants at once, each on its own thread, can pass it
for each, as can a volume another program fills meanwhile. Then the
scratch file's write the disk refuses ends the deal, and the records are
walked by id (*Its failures*, below), the scratch file's room given back
as it closes before a record of the walk is written. A scratch file is written and read past the page cache as a side
file past it is (`F_NOCACHE`; on Linux on disk and its pages dropped a step
at a time and as its deal ends, [below](#a-compacts-pages-on-their-way-to-disk),
each bucket's dropped once read back): its pages would push out the old
file's, which the reads need until the swap.

*Its name.* The scratch file is `<file>.sorting` -- `data.fennec.sorting`
beside `data.fennec` -- made by its open alone (`O_CREAT | O_EXCL`,
`create_new`) and through no link (`O_NOFOLLOW` on a Unix), then unlinked
at once on a Unix, and on Windows opened to be deleted as its last handle
closes (`FILE_FLAG_DELETE_ON_CLOSE`): a crash leaves nothing beside the
file, the process's end closing the handle. What can leave it is a power
cut on Windows, or a kill in the instant between a Unix's open and its
unlink, which leaves it empty: `.sorting` is among `fs::LEFT_BESIDE`, which
the open that writes the file and a node starting remove
([durability.md](durability.md#files-modes)). Whatever stands at the name
as a compact starts is left as it is and the records are walked by id: a
database a user named so, whose lock `fs::remove_left` keeps it by, held or
not, a link, on Windows another compact's held open. This change's second
round made the file by `fs::create_private`, which on a Unix removes what
stands at its name first, as a side file written whole may -- a user's
database so named too, its lock held beside it.

*Its failures.* A walk that does not meet every live record as the id index
has it -- a frame that does not read, a record outside the stretches and
the segments, as a pinned store's, which keeps no stretch -- leaves the
records to the walk by id, nothing of the new file written yet. So does a
scratch file that fails before a byte of the new file is written -- a
write or a read refused while the records are dealt or the first bucket is
read back, or that bucket read back otherwise than it was written: nothing
of the database's own file was touched, so the compact goes on by id,
said on stderr once a database and failure (`walked_by_id`, a line as a
server's log writes one), where this change's second round failed the
compact, and under the lock the database with it. Once the first bucket is
written into the new file, a write or a read of the scratch file that fails
fails the compact as a write of its new file does: beside the database,
the compact alone, the side file removed, the database writing on; under
the lock (a batch's, the shell's), the database too, as every rewrite
failing there does (`Database::storage`). A bucket the scratch file gives
back otherwise than it was written -- each bucket's frames summed as they
are dealt and again as they are read back (CRC32C), each frame held to its
id's length and place, the length before it is added to, as a length read
off a failing disk may be any number and its sum overflowed into a panic
under the lock (`compact_unwound`) -- is such a failure, `Error::Io`, never
a record copied wrong. Beside the database the reading and the scratch file
are the side file's, with no lock held; under the lock, the lock's as the
walk by id was.

`store::in_turn`'s unit tests hold the copy to the walk by id byte for byte
over a store reading from two stretches of a mapped file and two segments
-- ids rewritten within a stretch, from one to the next and into memory,
deleted, written again, four past the dense array out of their order, one
longer than a bucket -- in buckets of one record each up to one in memory,
and over 188 sparse ids, each more than 4 096 past the one before, in three
buckets of them and more; a store past `BUCKETS_MOST` buckets and a pinned
store, whose walk misses its mapped records, to the walk by id with nothing
written; a file and a link at the scratch file's name to the walk by id,
each left as it was; and a scratch file refusing a write, or handing back
the first bucket with a flipped byte or a length of `u64::MAX` less one,
to the walk by id, and the second bucket so to a failed copy, none leaving
its name. `tests/in_turn.rs` holds a compact in turn to one by id byte for
byte under the lock and beside the database, over an image, a spilled
block, a tail taken in from the file and writes in memory, a broken scratch
file before the new file is written to the file a compact by id writes,
and one after to the failures above, each test in a directory of its own
that goes as it ends. Twenty-six mutations each fail at least one: the
segments left out of the walk, a place one off, a record dealt into the
next bucket, the sums not compared, a bucket's last buffer never written, a
head's length one off, the sparse ids' places unsorted, the buckets written
out last first, a head put one byte on, a payload never put in memory, the
rule's `or` an `and`, the 4 MiB floor dropped, `compact_live` never asking,
a compact under the lock or beside the database calling `write_live`
instead, the side file never asked or never asking, the image under the
lock never asking, the scratch file left at its name, a walk that missed a
record copied all the same, the bound on the buckets dropped, a scratch
file failing in the deal or in the first bucket failing the compact, a
bucket's run of sparse ids taken from the first sparse id, the scratch
file made by `create_private`, and a length read back summed before it is
held to the index's.

*Measured* (a scratch program over `Database::maintain`, the compact
beside the database; `docker run --cpus=3`, Linux aarch64 under macOS's
Docker, the 1-minute load under 3 at each run's start, main and this
change in ABBA order). A file of a million documents of 1 KB, each
updated once at a random key: 2.04 GB, 1.02 live. In a container of 512
MB, past the room: by id, 44.9-51.1 s over 10 runs, 526 000-531 000 major
faults, the process's anonymous memory peaking at 27-29 MB and the
volume's use at 977 MB over the old file (the new one); in turn, with
buckets of 16 MiB, 4.6-6.6 s over 10 runs, 1 550-2 630 major faults, 28-30
MB, 1 921-1 945 MB (the scratch file beside the new one). Of a compact in
turn, dealing the records took 2.9-3.2 s and reading the buckets back and
writing them 1.7-1.9 (16 MiB). A scratch file left to the kernel's
writeback, against one synced and its pages dropped every 64 MB: 5.0-8.5
s against 5.0-6.5, the writeback stalling the deal (2.6-5.0 s against
2.8-3.2). Half a million such documents in a container of 2.5 GB, which
fits: 1.1-2.1 s on main, 1.0-2.8 on this change, by id both, no fault, 16
MB. Both compacts' files are the same bytes (`cmp`, every pair), so are
their images' indexes (4 001 502 and 2 000 758 bytes), their opens (a
warm open 2.7-6.3 ms, the small one 1.5-2.0, by either binary) and their
scans: a scan of the large one in id order took 74-76 ms where the read
before had left it in the page cache and 283-736 ms where it had left less
of it, by either binary on either file; the small one 35-38 ms. `fennec-server`
(aarch64 macOS, release) grew 16 592 bytes, the browser module none (863
088 bytes: `store::in_turn` and `fs::Scratch` are a 64-bit Unix's and
Windows' with `std-fs`). The perf gate's `file-compact` shape (10 000
rows, under `FROM`), counted by a copy of it on macOS, gave 10.21 million
instructions on both, heap bytes equal, and a pinned image of the same
rows 5.65 million against 5.68.

*Rejected.* Laying the new file in the order the records stood in the old
one (this change's first round): the copy read the file in turn and needed
no scratch file, but the file kept the order of the last writes -- a scan
in id order of a million records past the page cache took 2.0-31.7 s
against 0.21-0.59, the image's index 7.75 MB against 4.00 (a place out of
id order 4-5 varint bytes, not 1), a warm open 4.7-6.3 ms against 3.5-3.7,
and the list of the live records by place 16 bytes a document beside 8
more to index them, 46-53 MB of anonymous memory against 27-30. A list of
the live records sorted by place, to read only the pages holding one: 16
bytes a document where the walk of the frames holds nothing, and it reads
dead pages alike once updates have left a live record on most. A pass over
the file a window of ids at a time: sixteen passes of 2 GB for 64 MB
windows. The scratch file's bytes put at their places as they are dealt,
the file then copied out whole: written at random, a page past the cache is
read back to be written again. A scratch file a bucket: a descriptor each,
past a few hundred buckets more than a process may hold, and a name each
to leave.

## File format

**File format** (see README *File format*): every record is
`[kind][collection-id][length][body]`. The length is written even for an empty
body and the reader **must** consume it, or the stray byte is read as the next
record kind. A last record a crash cut short is cut off the file on open
(`Database::load` says where, `fs::open` and `replication::open` cut; on
Windows, which cuts no file a view maps, the open lets the database and its
views go, cuts and opens again, `fs::windows::cut_and_open`): only
skipped, it swallowed the next append, an acknowledged write lost on the open
after. Only past the checkpoint image, though: an image is renamed into place
whole, so a record cut short inside it -- or an image longer than the file --
is refused as corrupt; cut there as a torn tail is, one flipped bit deleted
every record after it. Nor is a tear ever inside a record: a data record's
frames (`[op][id][length][payload]` each) reach the replay whole by the
record's length, and past the durable point by its sum, so a frame running
past its record's end is damage, refused as a replica's apply refuses it
("a write record cut short", `Store::replay_noting` and `replay_mapped`),
and where a feed counts a record's writes (`writes_in`), whose add of a
length near 2^64 wrapped back into the record in a release build.
The replay stopped there as at a torn tail, as it did before records had
lengths, and the frames after it vanished while the open went on with the
records after them (found in the review of the fuzzer's pull request,
`a_frame_running_past_its_record_is_refused_where_a_file_is_opened_and_applied`).
A frame's op is a put (1) or a del (2), and the replay refuses any other
by its byte and the frame's place in the file ("unknown write op 3 at
4096") before the frame changes anything: a later version's op, or damage
below the durable point, which the replay reads unchecked, is never read
as another. It matches the op once (`Store::replay_noting`,
`replay_mapped`), each arm counting the version it leaves dead as well as
the frame itself, and counts no more than before (instructions from
`proc_pid_rusage` under a bump allocator, medians of 6 runs): `file-open`'s
100 000 rows mapped -0.02%, read into memory -1.5% (`copy_frame` tests
`active`'s seal inline, where `active` whole in both arms was a call a
frame, +1.3%), and a del through `Store::append` -3.4%, its dead count
taken from `remove`'s answer instead of a second lookup. The browser
module grew 400 bytes, fennec-server's code some 690. A replica's apply
refuses one before the frame lands (`Database::apply_frames`, "a write op
3 is neither a put nor a del"), so `Store::land_frame` is only ever handed
a put or a del, its other arm a `debug_assert`. An image's index,
which a mapped open takes in the place of the walk (`Store::adopt_index`),
reads no op: it names each live document's payload, whatever else the
record holds. A checkpoint's record holds its frames as they stand,
deletes and versions written over among them, counted in the index's
`dead` (`Store::write_image`); only a compact's holds puts alone
(`write_live`). So a new op comes behind a new mark on the index, which a
build that does not know it leaves to the walk (the id counter's index,
below).
Every release from 0.1.0 through 0.2.0 replayed such a frame as one that
changed nothing: it counted the version before it dead while the index
still pointed at it, counted itself live, and the next compact dropped it
with no word (`store::tests::an_unknown_op_is_refused_by_its_byte`,
`an_unknown_op_in_the_file_is_refused_by_its_byte`; through a record of
its own, a block's, a spill's and a land's, each refusal naming the
frame's place in the file, in
`a_frame_of_an_op_neither_a_put_nor_a_del_is_refused_where_a_file_is_opened_and_applied`).
A replica before 0.2.0 landed one in its store as an open replayed it
(v0.1.12's `apply_frames` handed it to `Store::append`), and took the row
out of its indexes besides (`unindex_doc(old, None)`) while the store
still held it. 0.2.0's apply refuses it
(`a_frame_that_does_not_read_changes_nothing`).
A tool that only looks (`fennec types`) opens with
`fs::open_read_only`, which cuts, creates and writes nothing: a server's
append in flight looks torn from outside. Zeros to the end of the
file are a torn tail too when they start at a record's head (`zero_tail`),
cut the same way: Windows power-cut run 42533808035, its disk's cache lost
at the cut, came back with a file its server refused, "unknown record kind
0". NTFS journals a file's length, not its bytes, so an append's new length
can reach the disk before the bytes do -- a flush of the volume's log
commits it, and the `.beside` image of the compact in flight, flushed
beside the file, may have been one -- and after the cut the append reads as
zeros, bytes the file claims and the disk never took (ext4's
`data=writeback` can do the same). The run kept no file, so this is the
cause read from the error, not seen. Such an append was never answered as
durable: `--sync always` answers after the file's own `FlushFileBuffers`,
which writes its bytes. No kind is 0, so a zero head is no record; the
zeros are cut only where they run to the end and start at that head
itself: at the image's end (`body_end`; an image is renamed into place
whole, whatever its last byte), or after a byte that is not zero. A zero
byte before the head may be the previous record's own last byte -- a
document ending in a 0 or a `false` -- or the disk's zeros starting inside
that record: its length fits the file, so it reads as whole, and the
rule's first version (#559 as first pushed), which cut any zero head with
zeros to the end, opened a file whose 8 000-byte text, zeroed from the
4 KiB page after its head, read back as 4 001 NULs. Neither can be told
from the other, so both are refused; so are zeros then any other byte, and
a zero head inside the image. An unknown kind's refusal names the byte it starts
at, the image's too, so the next such failure says where.

**Checksums.** Every record this version writes into a file ends in a
claim and a CRC32C: `[kind | 0x80 | (w-1)<<5][collection][length][body]
[claim][sum]` -- the kind in the low five bits (`KIND`), the claim's width
`w`, 1 to 4 bytes (`CLAIM_MAX`), in the two above (`WIDTH`), the high bit
saying the record carries both (`CHECKED`), the length counting them, and
the sum covering the head, the body and the claim (`framed_claiming`,
`Summed` and `put_record` write one, `crc.rs` sums). Every top-level record
carries them -- an image's, a block's, a spill's, a land's, a graph's, the
history's, a close's mark -- but the counter's fixed-width head, which is
patched in place and only ever written by a rewrite renamed into place
whole; the records inside a block, a spill or a land carry none, the one
around them covering them. An image's data record is written a stretch of
its store at a time through `Summed`, its sum carried over each stretch, so
the image is still never a second copy of the data.

*The claim, and the durable point.* A record's claim says how far its file
was durable when it was appended: 0 for nothing known, or one more than how
many pages (`CLAIM_UNIT`, 4 096 bytes, rounded up) before the record's first
byte every byte was covered by an fsync that had completed -- the file's or
the sync log's (`Disk::sync`, `sync_inherited`, `sync_existing` store the
file's length in `Disk::durable` once the call returned) -- or by the point
the open found (`Sink::set_durable`). The append reads that point -- an
atomic the durability stores from behind the lock, which the database
takes from the sink as it takes the sink (`Sink::durable`,
`Database::set_sink`) and reads with no call through it, `claim_of` --
and writes it; nothing more is written and nothing synced. A claim
rounded down from its own record may point up to a page before the file's
start, where an fsync covered less than a page: it claims nothing. A
record within a mebibyte of the last fsync claims in one byte (two reach
256 MiB back): under `--sync always` every record claims every byte before
it, and under the default `--sync 250` the syncer moves the point four
times a second. A claim counted in bytes took two or three bytes for a
record more than 254 bytes past the last fsync -- most, between periodic
syncs; counted in pages the open checks a page more at most. The claim is
in the trailer, its width in the kind byte: a walk reads a record's head
alone, never its last page, and an image's data record, its body streamed
before its sum is known, writes its claim there too (0). The browser
module claims nothing (its page writes the file and journal whole, with no
fsync of the module's), and checks every record past the image.

The file's durable point D is the claim of the newest record whose sum
holds, the image's end where none says more (an image is synced before it
is renamed into place). The open finds it on the walk over the heads that
already ran before the load for each index's last graph (`last_graphs`,
now `survey`): it keeps the last 16 checked records past the image
(`RECENT`) and one every 16 MiB of them (`SAMPLE`), and sums them from the
newest back until one holds -- the last record, or the last few, where a
power cut took more. A claim is a page behind an earlier one's at most (it
is rounded down from its own record's start), so the newest whole one is
the point to a page. The walk passes over a record of no sum after one
with, whatever its kind: the load judges it (below). Taken as a graph's,
stale bytes past the point starting with a 4 refused the open where their
field did not read as a name ("varint ended early", "invalid utf8": 2 or
3 of 300 random stale tails in the third review), and passed over the
index's last graph where it did. A file's sink closing after it appended something and
an fsync covered everything appends a mark saying so (`REC_SYNCED`, kind 14, 8
bytes, its body empty and its claim 1; `FileSink`'s drop, with no fsync of
its own: lost, the claims before it stand), so a clean stop's next open
checks nothing; a file opened and closed with nothing written gains no
byte. The mark is no write, never sent to a follower.

*What an open checks, and why that is enough.* Records ending at or below D
are read as the image is, unchecked: an fsync that completed covered them
before the record claiming D was appended, and a power cut takes only what
no completed fsync covered. Past D the open holds each record to its sum,
but a graph a later one of its index replaces, which the load never reads
(in the browser, which restores each graph it meets, each is). What it
reads that it did not: the records past D, the window since the last
completed fsync, and the survey's last record or few. Damage at rest below
D -- a bit the disk flipped in a record it held -- is `fennec verify`'s to
find, never the open's: it holds every record to its sum (`check_records`;
`check_reader` streamed, a record summed as it is read rather than the image
held whole), of an archive's images and, given a file (`fennec verify
data.fennec`), of the file. An open that meets damage below D anyway -- a head no record
reads from stops its walk there -- refuses it as damage, by the record that
claims past it (below).

Measured on this 8 GB M1 (`make open-bench`'s writer, `examples/open.rs`:
1 GB written as a server that never checkpointed leaves it, every record
past the image; main's build over the file written without sums, this one
over the same documents claimed as `--sync always` claims them, over main's
file -- checking nothing, the noise -- and over a file claiming nothing, the
worst case, every record checked; medians of seven, the file read into the
cache before each open or copied past it with `F_NOCACHE` for a read from
the disk, three for a read into memory from the disk and for 400-byte
documents from the disk): 1 GB of 64 KB documents opened mapped in 14.4 ms
against main's 15.7 cached (this build over main's file 13.1), and in 1 529
against 1 490 from the disk (1 562); read into memory in 329 against 326
cached, 595 against 716 from the disk. 1 GB of 400-byte documents, 1.2%
larger with five bytes more a record: mapped 466 ms against 454 cached
(449), 2 769 against 2 759 from the disk (2 327); read 773 against 746
cached (699), 933 against 917 from the disk (928). The rows from the disk
move by about 15% between runs of one build -- this build over main's file
read 2 327 and main 2 759 -- so 595 against 716 is no speedup, and none of
them a cost: within the noise. Claiming nothing, the 64 KB file opened in
124 ms cached and 3 761 from the disk -- every page of the tail read, as
the first version of this change read every file -- and the 400-byte one
in 491 and 2 801 mapped, 866 read.

*Cut, or refused.* Past D, damage -- a record failing its sum, or a head no
record reads from: zeros, stale bytes, a record of no sum after checked
ones, a counter's head anywhere but the front, a head naming a collection
no create gives (`u32::MAX` on, `whole_record`, whose length fits), a
plain one (`0a ff ff ff ff 0f 05`, a newline read as a kind) as well as a
checked one whose record fails its sum -- is judged by what follows it
(`judge_after`). A whole record after it, by its sum, whose claim is
past the damage says an fsync covered the damaged bytes before that
record was appended: they were on the disk and changed since, and the
open is refused, naming both ("the record at 1234 fails its checksum, and
the whole record at 5678 says the file was durable past it"; "no whole
record starts at 1234, and ..."), the file left as it is. None found, the
damage is in bytes written since the last completed fsync, which a power
cut loses in any order -- a record's later page lost and a later record's
kept, a hole -- and the file is cut there, with everything after it, said
by the open (`Database::cut_on_open`, the server logging the bytes, the
offset and the records cut; on Windows, where the open lets the file's
views go, cuts and opens again, the cut is carried over that second open,
which finds nothing to cut -- dropped there, every test of the cut said
`None` on Windows alone). Under `--sync always` a write is answered once
the fsync covering it returned, and the next record claims past it, so a
write answered as durable is cut only where nothing after it says so: the
disk's damage to the last record it synced reads as a torn tail, and so
does a head whose length was damaged past the end (below). The log says
what the open knows -- "a torn tail: no whole record after it says a sync
covered it" -- where it said "none of it a write answered as durable",
which those two make false.

*What a cut leaves.* The open that cuts leaves a close's mark after what
it keeps (`REC_SYNCED`, its claim its own start; `FileSink::cut`,
`Database::cut_to`): every byte before the mark was read by that open --
below D unchecked, past it held to its sums -- and is durable before the
mark is, and the mark says so, so the next open finds D at the cut and
reads the file as the open that cut it did. The
records claiming D are most often the newest whole ones, past the damage,
and they go with the tail: unmarked, as every version from v0.2.0, which
brought the claims, cut until the fix (2026-11-22), the next open found
the file durable only as far as the records left claimed, held the ones
between that point and the cut to their sums, and judged what failed: a
row the disk had flipped a bit of below D, read unchecked by the open
that cut, was cut then as a torn tail with every record after it, synced
ones. v0.2.0's `torn-wide.fennec` is that file -- its first open cuts
2 307 463 bytes (23 records) back to 194 119, and unmarked the next cut
5 358 more, two synced rows -- silently on a Unix, while on Windows, whose
open cuts and opens again at once (`cut_and_open`), the second open
refused it ("cut short again"; CI's four Windows jobs on the sixth
train). Only where a record the open keeps carries a sum
(`Database::marks_cut`, found from the front at the cut, the first record
past the counter in a file this version wrote): in a file of no sums --
a version before checksums wrote it, its torn tail cut -- no claim decides
what an open reads, and the mark would be the first record that version
refuses. Nor where a mark whole by its sum already ends the records kept
-- a close's, or the one a cut a crash stopped left (below): it claims
them as the cut's would, and the cut is the length's alone, after an
fsync that makes a close's mark, written unsynced, durable first. The mark is
the record v0.2.0's closes write, and its survey takes the mark's claim
for D as this one's does, so a v0.2.0 binary reads a cut file as this
build does. An open that cuts nothing runs none of it.
The browser module reads no claim, checking every record past the image,
so its own cut (`openFile`'s truncate) needs no mark and makes none: it
reads a file a native open cut and marked as it read the file before the
cut (refused, both, where a whole record claims past a row failing its
sum; unmarked, it took the cut file by cutting the two synced rows too).

*The cut's order.* Each step is fsynced before the next: the pages one
fsync covers reach the disk in no set order, the file's length among them.
1. The file is fsynced: the pages the earlier process never synced, which
the open read from the page cache after a crash of the process alone, the
torn tail with them, and a close's mark that ends what the cut keeps,
which a close writes unsynced. 2. Marked, the mark is written over the
torn record's first eight bytes, in place, and right after it a head whose
length runs past any file (`engine::CUT_SHORT`, 11 bytes: the head of a
block 2^63 - 1 bytes long), in three writes, each fsynced, wherever the
cut falls in a sector: a zero over the torn record's kind byte, the other
18 bytes, then the mark's kind byte, so the head at the cut is the torn
record's, a zero or the whole mark, never a mix, whatever a power cut
keeps of each write (*No sector taken whole*, below). Where the open
forks the history (the file did not stop clean, `fork_if_unclean`), its
record goes between the mark and the head past the end, which then has a
write of its own after the zero's: four writes, the head past the end
on the disk before the record is (the window, below). 3. The file is cut
after the mark (`set_len(whole + 8)`, which grows it back where the tail
was shorter than what step 2 wrote) and fsynced. Unmarked -- a file of no
sums, or a whole mark already ending what is kept -- the cut is step 1 and
step 3.

A power cut leaves, before step 1 returns, the file the earlier crash
left, nothing of the cut on the disk: the next open is a cutting open
again. After step 1, the torn file the open read, durable, which the next
open cuts as this one did. Inside step 2, that until the zero is on the
disk, then the window below until the mark's kind byte is. After step 2,
the mark and the head past the end: the next open finds D at the cut, the
mark's claim, reads every record before it as this open read them, and
stops its walk at the head as at any torn tail -- nothing of the torn
record after the mark read or judged, whatever it holds -- cutting right
after the mark and marking nothing (a whole mark ends what it keeps).
Inside step 3 that, or the file cut and marked; after it, the file cut and
marked. Unmarked, the torn file with what it keeps durable, or the file
cut. Each opens, every way a file opens, as the open that cut it read it,
cutting nothing it kept, and every open that writes leaves it as the
uninterrupted cut does: the bytes kept and one mark. A write or an fsync of the cut that fails fails the
open, nothing after it written; an open tried again reads the file as the
page cache holds it -- what the failed step wrote among it, the mark
perhaps, which may never reach the disk -- and goes on from there, as
every reopen after a failed fsync takes the page cache's word for bytes
the disk may not hold ([durability.md](durability.md#storage-errors): the
kernel may have dropped the pages, and a failed fsync is never retried):
that general case, which the cut neither widens nor closes but in one
state. A failure once the zero is written -- its fsync, the write of the
other 18 bytes or of the mark's kind byte (step 2's second and third
writes), or the fsync after either -- leaves the zero where an open tried again reads it, durable once its own fsync ran,
and the kind byte perhaps not: that open reads the window's state below
with no power cut, refused or, in the window's cases, cutting the flipped
row and the synced rows after it. A failed cut (step 3) leaves the mark
whole and durable, read as after step 2.

What came before. The mark alone in one write (57f77b58): torn across a
sector's end, its first bytes and the torn record's next framed a head
anew, and with `83 01 ff ff 7f` there (a data head whose length runs past
the end) the next open cut the flipped row and the synced row after it
in `torn-wide`'s shape; whole, the walk went on after it into the torn
record's bytes, and a record there whole by its sum -- a client's text
can be one -- was read as a write. A single zero after the mark stopped
the walk but judged what followed it, refusing the open where a record
there claimed past the zero: a client's text so made, or a later spill of
a dead block an fsync covered. And a close's mark, unsynced, could lose to
the shorter length of the cut after it, which the next open then judged
from the kept records' claims alone: the flipped row and those after it
cut.

One window is left, inside step 2: between the zero and the mark's kind
byte. The zero stops the walk at the cut, so D is the claim of the records
kept alone, and what follows the zero is judged, never read
(`judge_after`). Where that is the cutting open's D -- the torn record ran
past the end or did not frame, or nothing past it claimed more -- the open
reads the file as the open that cut it did and cuts at the zero, or is
refused where a whole record after the zero claims past it (a later spill
of a dead block an fsync covered; a client's text so made). Where the
records past the cut raised D and a row between the two points fails its
sum (`torn-wide`'s shape), that row is judged across what follows the
zero: refused where a record there claims past it -- the records past the
torn record, still on the disk until step 3 ("the record at 289 fails its
checksum, and the whole record at 5692 says the file was durable past it",
the test's) -- and cut, with every record after it, synced ones, where the
judgment reaches none. It reaches none in two ways, three files the test
holds to this window (`window_case`). Every record claiming past the row
-- one, in each file built -- has its head under the bytes the cut
writes, which take it (19, and a fork's record where the open forks: 38
with one fork in the history's lineage, each fork more 9 to 18 bytes
more): the dead spill whose head the zero is (a block that
spilled just after an fsync and never landed: the row and the three synced
after it cut, "a dead spill"), or the one record after a torn record
shorter than those bytes, whose head the others write over (a row of no
text, 13 bytes, torn, then one row, the only record claiming the fsync
past the flipped row: the row and the synced one after it cut, "a torn
record shorter than the cut writes, then one record"). Or the torn
record's own bytes, a client's text, are made a record whole by its sum
that claims nothing and then a head whose length runs past the end: found
before the cut's other 18 bytes reach it, that record sends the judgment
on to the head, where it stops short of the records that claim past the
row (the row and the synced one after it cut).

A fork's record was a fourth way, and the general one, until this
change's review found it: every open of a primary's file that did not
stop clean forks the history (`fork_if_unclean`), and the cut keeps that
record between the mark and the head past the end. Whole by its sum and
claiming nothing, it was the record the look past the zero found, and the
head after it, read as a torn tail, ended the judgment there: in
`torn-wide`'s shape itself, no crafted text, dead spill or short record
needed, the row and the synced rows after it were cut at every cut that
forked, and after a failed fsync in the window (above) with no power cut
at all. Before this change it was so where the cut's 38 bytes crossed a
sector's end, 37 cuts in 512. Now the head past the end is a plain head,
of no sum (`engine::CUT_SHORT`): the walk reads it as it read the checked
one, its length past any file, but a judgment takes it for no record's
head, so the record before it ends nowhere and the look goes on past
both; and it goes on the disk in a write of its own before the record
does, since written with it a power cut could keep the record whole and
nothing of the head, the torn record's next bytes after the record then
read as a head that may end it. Forking, the window's cases are the three
above, the bytes the cut writes over the records past the torn one longer
by the record's. The test holds each file of a flipped row again with
the fork (its id fixed under test, `OPEN_FORK_ID`), held to the rows each
open reads and where it cuts: with the head checked and written with the
record, 295 opens of 4 of those 7 files failed, `torn-wide` as written
among them, each reading 1 row of 3.

So a cut of synced rows needs all of a row the disk damaged below D, a
crash that tore the tail, and a power cut in the window -- three fsyncs,
about 10 ms here, four where the open forks -- or a write or an fsync
failing there (above): at every marked cut now, where it was the cuts
whose bytes crossed a sector's end while a cut inside a sector wrote them
in one write, 18 in 512 with no fork, 37 with one fork in the lineage
(*No sector taken whole*). Closing it needs a judgment that stops at
the cut's zero rather than looking past it: a byte no head of this version
is, which a judgment reaching it refuses -- a change to how an open judges
any damaged file, not made here.

*No sector taken whole.* The cut takes no sector to land whole, which a
disk need not do for a write made through the page cache. NVMe promises it
of one command: a write no longer than the drive's atomic write unit for a
power failure (AWUPF, one logical block where the drive says no more) that
crosses no atomic boundary lands whole or not at all. The cut's bytes
reach the drive as the writeback of the page that holds them, 4 KiB, which
on a 512-byte format is eight blocks: past an AWUPF of one block, a
command the promise says nothing of. It covers the page only on a 4 KiB
format, or where the drive's AWUPF is 4 KiB or more and the page goes as
one command. SATA's standard promises nothing of a sector a power cut
stops. SQLite assumes a sector is written linearly, from one end, so that
a power cut keeps a part of it at its front or its back, and that a write
changes no byte outside it (its powersafe overwrite): what the cut now
assumes, the test building each write torn from either end. Until this
change (2026-12-21) a cut inside a 512-byte sector wrote its 19 bytes in one
write, taken to land whole as NVMe's promise was read. Torn so, that write
was kept in part as a write across a sector's end can be, with no zero
before it: a front of the mark and the torn record's next bytes framing a
head anew, or the mark whole and nothing of the head past the end -- the
states 57f77b58 left (*What came before*). The next open could cut the
flipped row and the synced rows after it in `torn-wide`'s shape, or read a
record of the torn record's bytes whole by its sum as a write, with no row
the disk damaged at all. The test as it now is, which tears every write
from either end, run over that cut (each of its files cut inside a sector)
failed 395 opens of 8 of its 14 files: 55 read a client's text crafted
into the torn record as a write, 280 cut the flipped row and the synced
rows after it, and 60 were refused. So every marked cut takes the three
writes, which hold under such a tear: a byte alone is kept or not; until
the mark's kind byte is on the disk the walk stops at the zero, whatever
part of the 18 bytes after it landed, and once it is those bytes are there
whole before it. What it costs: two writes and two fsyncs more at an open
that cuts, three where it forks, and at no other (*Measured*, below), and
the window above at every marked cut rather than at 18 in 512 (37
forking), where a power cut has the next open refuse the file or, with a
row the disk damaged below D, cut synced rows in the window's three
shapes. No state of it reads a client's text as a write.

On Windows a view another process maps of the file refuses the cut itself
(step 3; `cut_refused`, `SetEndOfFile`'s `ERROR_USER_MAPPED_FILE`, the
message naming the views): marked, the mark and the head past the end
are on the disk by then over the torn record's first bytes, the length
kept, and the open once the views go reads that file as above, cutting
right after the mark; unmarked, nothing was written.

Measured (rusage's instruction counter and the wall clock, arm64 macOS,
a release build of each tree, 3 rounds of 15 opens of an APFS clone of
each file, the three binaries alternating, medians of the rounds' medians,
the 1-minute load under 2.5 at the start and 2.1 at the end, 2026-11-22),
the cut's first form (1a4f8e5b) -> the last round's (57f77b58) -> this
one: an open cutting a torn last row off a file of 24 rows, the cut inside
a sector, takes 1.276 M -> 1.427 M -> 1.427 M instructions mapped (1.234 M
-> 1.389 M -> 1.407 M read into memory), of 10 024 rows 4.437 M -> 4.680 M
-> 4.683 M (4.904 M -> 5.183 M -> 5.187 M), and 4.9 ms -> 12.6 ms ->
12.9 ms of wall time on the 24 rows mapped: the 19 bytes written cost what
the 8 did. The cut 3 bytes before a sector's end, two writes and two
fsyncs more: 1.256 M -> 1.415 M -> 1.672 M (1.228 M -> 1.392 M -> 1.655 M),
4.434 M -> 4.694 M -> 4.965 M (4.917 M -> 5.192 M -> 5.468 M), and 5.0 ms
-> 12.7 ms -> 19.9 ms (6.8 ms -> 14.4 ms -> 22.4 ms on the 10 024), each
`F_FULLFSYNC` about 4 ms here, in 18 cuts of 512. One cutting a torn
record right after a close's mark, the length's alone, with the fsync
before it now: 1.262 M -> 1.154 M -> 1.288 M (1.241 M -> 1.128 M ->
1.265 M), 4.284 M -> 4.175 M -> 4.418 M (4.771 M -> 4.654 M -> 4.887 M),
and 4.6 ms -> 4.5 ms -> 8.5 ms. Each on an open only a crash leaves a
tail for; the files without a tail open in the same count (560 k -> 560 k
-> 561 k, 3.234 M -> 3.232 M -> 3.230 M mapped). The first form had cost
133 k-145 k over no mark (602 k -> 736 k on its own files of 24 rows).
`fennec-server`'s `__text` 4 974 592 -> 4 975 232 bytes (+640, +1 728
over no mark; the release build, arm64 macOS; the file the same
7 123 776): what it costs that no file a power cut leaves of the cut is
read otherwise but in the window; the browser module the same 862 018
bytes, none of it built there.
Measured again for the three writes at every marked cut (rusage's
instruction counter, which counts the kernel's too, and the wall clock,
arm64 macOS, release builds of main at e203d87e, of main again under
another name as the control and of this tree, each open over an APFS clone
of its file, the three binaries alternating, 5 rounds of 25 opens, medians
of the rounds' medians, the 1-minute load 1.45 at the start and 1.68 at
the end, 2026-12-22): an open cutting a torn last row off a file of 24
rows, the cut 100 bytes into a sector and the history it forks in the
mark's second write, takes 1.768 M -> 2.041 M instructions mapped (+273 k;
the control -1 k) and 1.741 M -> 2.005 M read into memory (+264 k), of
10 024 rows 12.356 M -> 12.632 M (+275 k; the control -3 k) and 12.666 M
-> 12.928 M (+262 k; +5 k), and 12.0 ms -> 19.1 ms of wall time on the 24
rows mapped, 17.6 ms -> 23.8 ms on the 10 024: two writes and two
`F_FULLFSYNC`s more, about 3.5 ms each here. The files without a tail open
in the count the control does, within 5 k (705 k -> 701 k, 9.632 M ->
9.631 M mapped). An open only a crash leaves a tail for pays it, once. A
run at a load of 2.46 to 2.30 gave the same, +258 k to +288 k with the
control within 14 k; one beside it whose control moved 265 k was
discarded. A binary linking the open has 192 bytes less `__text`
(1 957 360 -> 1 957 168, the harness's, the release build), the one
write's branch gone; the browser module builds none of it.
The fork's write of its own, after review (the same harness and fixtures,
release builds of the three writes at a4862336, of them again under
another name as the control and of this, 5 rounds of 25 opens, the
1-minute load 2.37 to 2.71, and again 2.06 to 2.10, 2026-12-22): an open
cutting a torn last row off 24 rows, forking, takes +124 k to +135 k
instructions more, mapped and read into memory, of 10 024 rows +134 k to
+146 k, the control within 19 k, and 3.2 to 4.8 ms more wall time (20.7
-> 25.5 ms on the 24 rows mapped): one write and one `F_FULLFSYNC` more,
at an open that cuts and forks, once after a crash. The files without a
tail open in the count the control does, and the harness's `__text` is
the same 1 957 232 bytes.
Held by
`a_cut_a_power_cut_stops_at_any_step_opens_as_the_cutting_open_read_it`
(fs.rs: from the steps each way an open writes took, every file a power
cut after each may leave -- each write after the last fsync lost, whole,
its length alone, or split at every byte either way, inside a sector as
across one's end, and before the first fsync bytes the earlier process
never synced lost too -- of 14 files: one torn as `torn-wide` is and one
whose kept rows no fsync covered, torn long and short, the torn record's
bytes from its ninth as written, `83 01 ff ff 7f`, a record whole by its
sum claiming its own start from its ninth byte and from its tenth, and one
claiming nothing, that head after it; a dead spill; a torn record of 13
bytes, a row of no text, then the one record claiming past a flipped row;
a close's mark, then a torn record. Where in a sector each is cut is
nothing to a cut of three writes at every place: until it was, the files
were built inside a sector and 3 and 12 bytes before a sector's end, 30 of
them. 486 files a power cut may leave -- 13 stopped in the zero's write,
432 in the rest's and 13 in the mark's kind byte's, each of the three held
to be stopped in at every marked cut -- each opened every way, read-only
too: each as the cutting open read it, but in the window above, where 850
opens were refused, and its three cases cut, 40 opens of the crafted
record, 160 of the dead spill and 110 of the record after the short torn
one (62 files, each after the zero's fsync, the other 18 bytes over that
record's head kept whole or in part), each case held to be reached. The
7 files of a flipped row are cut again by an open that forks, its id
fixed: 21 files, 997 states, those forking stopped 7 in the zero's write,
146 in the head past the end's, 337 in the rest's and 7 in the kind
byte's, each write held to be stopped in; each opened every way as the
cutting open read it by its rows and its cut, but in the window, where
1 760 opens were refused and the same three cases cut, 5 opens of the
crafted record, 345 of the dead spill and 340 of the record after the
short torn one (138 files); 30.3 s where it took 17.5 s. With the head
past the end checked and written with the fork's record, 295 opens of 4
of the 7 failed, each reading 1 row of 3 (the window, above). Over
the one write a cut inside a sector made before, 395 opens of 8 of the 14
files failed (*No sector taken whole*). On 57f77b58's cut 679 opens of 52
of the 27 files then built failed: the record whole at the torn record's
ninth byte read as a write after the mark, inside a sector too; the mark
torn across a sector's end cutting the flipped and the synced rows or
refusing the open; and the length cut after a close's mark kept with the
mark lost, the flipped row and the four after it cut. On the cut's first
form an earlier form of the test read lost bytes as zeros and cut the
synced rows),
`a_file_an_open_cut_opens_again_as_that_open_read_it` (a file torn as
`torn-wide` is, cut by each way an open writes and opened again by every
way, read-only too) and
`torn_wide_cut_by_an_open_opens_again_as_that_open_read_it` (the fixture
itself, answering as v0.2.0 did after each).

*Framed first, a byte at a time last.* What follows the damage is read
record by record where it can be. A record whose head frames -- a kind this
version knows, a length that fits the file -- and whose sum fails holds the
damage inside it, and the judgment goes on at its end, a head at a time,
as long as that end reads as one more record (the file's end, zeros to it,
or a head that frames or runs past it): a hole in 4 MiB of vectors costs
the records after it, not their bytes. A record whose head or length runs
past the end of the file is a torn tail, whatever came before it, cut as a
version before cut it with nothing after it looked at. Only a head that
does not frame, short of the end, is looked past a byte at a time -- every
version before refused those -- for the next record whole by its sum: one
summed only where its head frames, its claim is none or one this version
could have written after D (no more than 16 pages under it,
`CLAIM_SLACK`: a claim is rounded down a page, and a process after a power
cut claims from the point its open found), and its end reads as one more;
from the first whole one the judgment frames again. A long one is checked
without reading its bytes again: the look keeps the sum of the bytes from
where it began to every 4 KiB past it (`STRIDE`), and a record's sum is the
one at its end less the one at its start carried over its length, a
multiplication in the polynomial's field for each bit of it
(`crc::crc32c_after`, zlib's `crc32_combine` turned round). Each byte
summed counts against sixteen times the bytes after the damage and 64 MiB;
past that the open is refused ("what follows it could not be judged"), as a
version before refused any head it could not frame, and never for a tear
at the end, which is never looked past. A head of a kind this version does
not know whose record is whole by its sum is a later version's, refused as
before ("unknown record kind 143 at 1234": the message prints the byte,
here a checked record's of kind 15 with a one-byte claim -- a wider claim
prints another byte, 175 for two -- where a plain head of kind 15 reads
"unknown record kind 15"), and so is one naming a collection no create
gives whole by its sum ("a record names collection
4294967295, an id no create gives"): a crash leaves bytes no sum holds,
so a whole record that does not read is damage refused by name, never
cut (`whole_head`, which sums a head of any kind naming any collection).
The fuzz fix's walk, as its second review found, judged such a head as
stale bytes, cutting it and the file there, where a version before
refused it; one of a kind this version knows whose sum fails is judged
as a record failing its sum, from its end, as a version before framed
it, and what the cut takes counts it, as a version before counted it
(`records_from`). An archive's reader sums one the same way
(`checked_claim`): read as a record of no sum, it was cut from its
segment as a power cut's hole, where a version before took it and a
restore refused it as it applied it. In a file whose records so far
carry no sum -- the magic alone, the magic and the counter, or one a
version before checksums wrote -- a checked head of a kind this version
knows naming such a collection is judged as it is past checked records,
by its sum, where it is the file's tail: its frame ends the file, or
zeros run from its end to the file's (`zero_tail` from where its length
says it ends). A version before read it as the file's first checked
record and cut it torn where its sum failed. Until the fuzz fix's third
review the load judged a stopped walk only once a record had carried a
sum, and refused such a file by the collection the head names, where a
crash's stale bytes start at a record's head on a block's boundary
(`a_torn_tail_naming_an_unmade_collection_is_cut_in_a_file_of_no_sums`).
Whole by its sum it is refused by name, and so is one anywhere else,
plain records after it, whatever its sum, the file left as it is:
nothing in such a file says where a crash's tail begins, and judged,
it would be cut with every plain record after it. A version before cut
it so, and so did the third review's first fix, which judged such a
head wherever it framed; its check found it, and the decision taken is
to refuse it there, as the fuzz fix's walk did before that review. A
checked head whose varint does not read is refused, as every version
refused it there, and so is one of a kind this version does not know,
whatever its sum ("unknown record kind 143 at 1234" at the end of such
a file, its sum failing): a later version's kind is refused by its
number, a decision taken too, for the same reason. Otherwise a file
with no record carrying a sum keeps the old rule: a record cut short at
the end or zeros from a head (`zero_tail`, above) cut, any other stop
refused, a counter's head past the front among them, which read as one
moved the image's end.

The second version of this change looked past every damage a byte at a
time, summing every head that framed, within four times the bytes it looked
over and 64 MiB. The review found the bytes of vectors and of binary or
compressed bodies read as heads at about one byte in twenty, some with
lengths of megabytes: a `put` of 8 000 `vector<64>` rows cut 1.2 MB into
its 2 MB record was refused, where main cut it, and so was a page of zeros
inside a 1 MB unsynced record of them. Over a head lost before 4 MiB of
`vector<64>` rows (`a_head_lost_before_vectors_is_judged_by_the_records_
after_them`), 2 196 heads framed and passed the claim and the end's test,
225 of them past 16 KiB: summed one by one, 133 MB before the work allowed
ran out, 120 of them holding all but 2 MB of it; checked from the kept sums,
9 MB in all, 4 MB of it the sums kept, and the record after the vectors
found in 17 ms on this M1 (24 ms with the kind tested by two branches, a
coin each over a vector's bytes, before the bits of `HEADS`). A tear
(`a_tear_inside_a_large_vector_record_is_cut`, 3 MiB into 4 MiB) and a hole
in an unsynced record of vectors (`a_page_lost_inside_an_unsynced_vector_
record_is_cut`) are framed past, not looked through; the same hole where
the record after it claims past it (`..._synced_vector_record_refuses_the_
open`) is refused. The open checks such a record only where it ends past
D, which a claim makes a page short of its own record: a record wholly
below D is read as the image is, its damage `fennec verify`'s to find.

The first version of this change refused any record failing its sum with a
whole record after it, and stopped at the first head no record read from,
cutting there without looking past it. Its review found both wrong: a power
cut whose cache wrote the unflushed pages out of order -- a hole in one
record, a later one kept -- left a server that would not start, though it
lost nothing it answered; and zeros across a record's head in the middle of
a 202-row file cut it to one row, where main refused. The claim tells the
two apart; nothing else in a file does (`a_hole_in_an_unsynced_record_
before_a_whole_one_is_cut`, `a_page_lost_across_heads_before_a_claim_past_
it_refuses_the_open`, `..._past_the_durable_point_is_cut`). Rejected: a mark
appended after each fsync naming how far the file was durable (~20 bytes a
write under `--sync always`, where the next record's claim says it in one);
a length written beside the file (`<file>.synced`), another file a backup,
a restore and a rename must keep in step; the claim in the head, written
before an image's streamed body ends; the tail checked whole, which read
every page of 1 GB of 64 KB documents from the disk in 4.1 s against main's
1.5.

*What the judgment leaves.* A head damaged into one whose length runs past
the end reads as a torn tail and is cut, records after it unseen, as every
version before cut it; one damaged into a wrong length that fits, ending
by chance where a head frames, is framed past, the bytes it spans not
looked through; a whole record claiming past the damage directly
before a second head that does not frame fails the end's test and is not
counted, a later one counting in its place where there is one. A record
of no sum after checked ones, framed by its length, is below the point a
whole record after it claims, and refused as a flipped bit is. Stale blocks
of an older file -- FAT32, exFAT and ext4's `data=writeback` give a file's
new length its old blocks -- may hold that file's whole records past the
damage, their sums their own and their claims passing by chance: the open
then refuses where it could have cut, never the other way. That is not
rare. The third review put stale pages taken from a file written with
frequent syncs over the lost ones, past a power cut's point: 219 to 228 of
300 cuts were refused -- the stale file's records whole by their sums,
their claims past the damage -- and none lost a byte a sync had covered;
main refused about as often, any head it could not frame. Such a refusal
is the file left as it is, for a restore from the archive or a replica. A
seed for the sum written in each file would tell them apart, but every
file would need it from its first byte (one never compacted has no image
to carry it), a replica and an archiver would sum each record anew rather
than carry their primary's sum on, and a restore would sum every record of
the archive anew under the file's: a field in every header and a sum more
on every replica's write, for refusals that lose nothing. Not done.

*Which records carry one: the kind's bit, record by record.* A file a
version before wrote has none, and its records load as they read; once
this version appends to such a file, it holds both until its next compact
writes it anew. After a record carrying a sum, every record carries one: a
record with none after one with is a checked record whose high bit flipped,
which read so would take its claim and sum as its body -- refused ("the
record at 1234 carries no checksum, after records that do"). A replica of a
primary from before frames each record it takes as this version does
(below), and an archiver does the same (*Every reader of records*), so
this version never writes a file mixed the other way -- a restore
assembles one from an archive's image and segments. Before the archiver
did, the third review found a rolling upgrade's archiver -- upgraded first,
following a primary from before -- consolidating its first image as this
version writes one, checked, then keeping the primary's plain records
after it: an image and two plain `put`s opened at the image's end, two
writes short, so the restore ("the restored file is at change 2, not
4"), `verify` and every consolidation after it failed, and went on failing
after the primary was upgraded; a replica from before promoted did the
same. A test that met it (fennec-import's mirror, a plain record written
by hand after a snapshot) had been changed to write a checked one; it now
holds the open to the cut as well. The open's rule stays: read as a write,
a stale `2` past the point -- in a file whose tail no fsync covered --
would drop a collection. What a
one-bit flag leaves: the first checked record after a version before's (or
a file's first record) with its bit flipped reads as unchecked, nothing
before it to say otherwise; its claim and sum are then read as the end of
its body, which a data record's frames or a schema's decode may refuse and
may not. `fennec verify` does not find it either. Rejected: a flag in the
counter's head or a version byte for the whole file -- the four magics stay
as they are, a file's appends after an open of an old one would have gone
unchecked until a compact, and a file with no image (a new one, never
compacted) has no head to carry it; new kinds numbered 14 to 26, a `match`
arm each where the bit is one mask.

*What a binary from before does, and what it is sent.* It frames a checked
record by its length, which counts the claim and the sum, and refuses its
kind in words ("unknown record kind 131 at 8"; v0.1.12: "unknown record
kind 131"), never reading the sum as a record. A file this version wrote to
opens in no binary from before, so a rollback after the first write is a
rollback onto an older file (RELEASING.md). Its followers keep following,
though: a follower of this version says it reads sums (`sums=1` on
`/_replication`, and on a node's `POST /_replication/tenants`); one that
does not -- every one from before -- is sent each record with its claim and
sum taken off and its kind's bits cleared (`plain_records`), and an image as
a version before wrote it (`plain_image`, its counter's length patched;
`replication::plain_unless`). Its bytes are otherwise the primary's, so a
replica from before lands them, an archiver from before counts a block's
writes as it did and takes its images, its `fennec verify` and `fennec
restore` read what it kept, and the server from before opens the file its
restore wrote (`make upgrade-check`). What stays one way: a tenant moved
onto a node from before is refused at its install, its file being this
version's (the tenant stays on its source); and a replica from before
promoted is a primary writing records with none, which this version's
replicas and archivers of it take, each framing them anew.

*A replica's records.* A replica's `apply` holds each record its primary
sends to its sum before landing it ("a record of the primary's at 1234
fails its checksum"). The claim it came with is the primary's, of the
primary's file: the replica writes its own into the record before landing
it (`land_applied`) -- in place where it fits the record's width, else 0,
and the sum carried on from the head and body's rather than summed again
(`crc32c(head_body, claim)`: a CRC's state is its value) -- so a replica
that synced nothing never claims its file durable past what it synced
(`a_replica_claims_its_own_file_durable_never_its_primarys`). A record from
a primary from before, carrying none, is framed afresh with the replica's
claim, so a replica's file is checked from its first record and stays so
when it is promoted.

A record whose claim changed goes to the file as its parts -- the head and
body as they came, then the claim and the sum -- and they are appended
under one lock (`FileSink::record_parts`): the buffer's, or the disk's for
a record the buffer cannot hold, so that no durability writes the file
between them. A replica's syncer takes its durability under the database's
lock and runs it after, beside the next write, and the point it stores is
where the bytes it wrote end. Appended a part at a time, as the third
review's round had it, a sync could write out a record's head and body
alone and store that point, inside the record; every record after it then
claimed it, and a power cut that took the trailer alone -- whose bytes no
fsync covered -- refused the open ("fails its checksum, and the whole
record at ... says the file was durable past it") where it should cut. The
fourth review reproduced it by hand: the durable point at the end of a
20 KB record's body and its trailer zeroed, refused; at the record's start,
cut. `a_record_in_parts_is_never_split_by_a_sync` appends 20 000 records in
parts beside a thread that syncs as fast as it can, and holds every point a
sync stored to a record's end: the loop over the parts failed it in each of
five runs, the lock in none of fifteen. Every other record is appended
whole (`Sink::append`), and the durable point is a record's end by that.

*Every reader of records.* `archive::entries` judges a segment's records,
and an archiver writes them so that it can: `Archive::take` writes each
record it is sent as the segment's own (`claimed_into`), as a replica's
land does -- held to its sum, refused where it fails ("the primary's write
12: a record that fails its checksum"), and refused where it carries none
after one that did on the same stream ("... carries no checksum, after
records that do"): a primary writes all of its records with a sum or none,
so that is a checked record whose high bit flipped, its claim and sum read
as its body's end where it was framed anew. Each is damage
(`InvalidData`): the single archiver makes its stream again, and a node's
passes over that tenant alone until it follows the node again
([replication.md](replication.md#a-nodes-archive)). Its
claim is the segment's -- how far the archiver's fsyncs of the segment had
reached as it was appended (`Segment::durable`, set as each `sync_data`
returns; nothing on a segment the archiver went on with after a restart
until its first sync, which covers what the process before left) -- in
place where it fits the record's width, its sum carried on, and framed
anew otherwise, a primary from before's plain records among them. A
segment then holds no record without a sum after one with, so neither
does an image its consolidation writes nor a file a restore assembles;
`an_archiver_following_a_primary_from_before_checksums_restores_it_whole`
and `an_image_from_a_promoted_replica_from_before_checksums_restores`
hold a restore, a `verify` and two consolidations to every write, and
`make upgrade-check` this tree's archiver of a primary from before.

So a reader -- `fennec verify`, `restore`, a moment's read -- judges
damage in a segment as an open judges a file's (`judge_after`, `Laid {
prefix: 8, durable: D }`, D the newest claim of a whole record before
the damage): refused where a whole record after it says the segment was
synced past it ("the record at 1234 is damaged, and the whole record at
5678 says the segment was synced past it"), and otherwise a power cut's
hole in what the archiver had not synced, cut, the segment's end there
(`a_reader_cuts_a_hole_in_what_the_archiver_had_not_synced`). A record of
no sum after one with -- stale bytes, or a flipped bit, read as a write
that would have moved every number after it -- is damage too. Until the third
review an archiver kept the primary's records as sent, their claims the
primary's file's, and a reader judged by any whole record after the damage:
until the archiver started again and cut it, a power cut's hole in its
last unsynced writes refused every restore and `verify`, and so did a
copy of the archive taken then (the third review's LOW). The archiver
itself, resuming after a crash (`Archive::position`), still cuts the
damage of the segment it goes on with and everything after it, logged,
and fetches those writes again from its primary. A judgment there goes by
heads past a record that frames, a byte at a time only past a head that
does not, a candidate held to an entry's time before it (under 2^48 ms)
as well; and a record whose head or length runs past the segment's end is
that segment's end, nothing of it looked at -- looked through, a segment
ending in 256 KiB of vectors' `f32`s cut short was refused, so an archiver
killed mid-append left `fennec verify`, `restore` and `last_write`
refusing what main took as the segment's end
(`a_large_record_cut_short_ends_a_segment`, 4 MiB of them). `fennec
verify` holds every record of each image to its sum as well
(`check_records`), the one reader that reads an image whole. A sealed
segment's frame is covered by its tag already, and its plaintext's records
are judged as a plain segment's, their claims counted in its plaintext. A
restore copies a segment's records as they are: their claims the
segment's, they claim less than the restored file holds, which is synced
whole before it is renamed into place.

*What only looks.* `fennec verify data.fennec` and `fs::open_read_only`
(`fennec types`) write nothing, the sync log beside the file among it: on
Linux, after the machine went down, a durable write's bytes may be in the
log alone until an open to write puts them back (`synclog::recover`), and
read as the file stood they were a torn tail, or damage their sums
refused. Both read the file with the log's entries put back in memory
(`fs::read_with_sync_log`, `synclog::applied`: the same entries `recover`
writes, read where they differ from the file), the log and the file left as
they were (`a_reader_that_writes_nothing_reads_the_log`); with no log
naming the file, `verify` streams it and the open maps it, as before. Where
a log puts something back, the file is read whole into memory, `verify`'s
included: as much memory as the file for that one read, after the machine
went down and before a server or the library opened the file again -- an
open into memory (`fs::open_in_memory`) holds as much. A reader putting
the log's entries over the file as it streams would spare `verify` that;
not built, the case being that window alone. A
close's mark torn by a power cut after the close is cut by the next open
and not said as a cut (`torn_mark`): it was no write, and every byte
before it was durable (`a_torn_close_mark_is_cut_unsaid`).

*What a reader maps.* `fs::open_read_only` takes no lock (root CLAUDE.md,
*Single writer*), so a server may open the file while the reader walks it,
and a server opening a file after a crash cuts its torn tail
(`FileSink::cut`): a page of a mapping wholly past a file's end is the
process's end to read (`SIGBUS`), the reader's alone, no byte of the file
harmed. An open cuts where its walk stops, at a record failing its sum
that ends past the durable point the survey found, or where the spills the
walk ends with start (`load_records`' `whole`) -- never before the record
holding that point, nor before a run of spills, the close's marks among
them, reaching it. So on a Unix the reader first surveys the file by
reading it, a mebibyte at a time, never through a mapping
(`engine::surveyed`): the survey's own walk over the heads, stopping where
it stops, finding the same graphs, newest records and samples and so the
same durable point, which its load takes in the place of a walk of the
mapping (`Database::load_surveyed`) -- the heads are walked once, as
before -- and the runs of spills, with where a record starts kept every 64
KiB. It maps the file up to the last such start at or before the point,
rounded down to 64 KiB, the largest page of a system it maps on, and reads
the rest into memory of its own laid over the mapping's pages
(`Mapping::reading`: anonymous memory `MAP_FIXED` over them before
anything reads them, made read-only once read). What its walk reads past
the point is that copy, which no cut reaches, and a file cut by then is
covered as far as it was read; the load then covers the mapping only to
the records it took (`Mapping::cover`). What it read holds whatever the
file does after: cut, appended to, or replaced by a rename, which leaves
the reader the old file, whose pages its mapping keeps. What it reads
into memory has no bound but the file's: every byte past the point, and
the record holding it whole however large -- a graph a server kept in the
tail, a block's record of up to 16 MB, the spills of a block still open.
A server's file under `--sync always` is durable to within a page of its
end, so the copy is the last 64 KiB to 128 KiB and that record; under a
periodic sync (a server's default, 250 ms) the writes since the last one
too; under `--sync off`, running or after a crash, every write since the
server opened the file or last wrote it anew, a compact or a checkpoint,
until its shutdown syncs it; after a crash, the torn tail. A file no
sync ever claimed past its image -- a library's, written and let go of
with no `sync` -- is read whole past the image, and whole where it has
none, as one with a sync log beside it always was (`read_with_sync_log`). A file with nothing past its image -- what a
compact, a checkpoint, `.save` and a backup write -- is mapped whole, none
of it read: no cut lands inside an image (a walk stopping there refuses
the open), so the point no open cuts before is never short of the image's
end, and the file's length with nothing past it, its last page mapped
rather than read. Until 2026-11-21 that point was the last 64 KiB start at
or before it, which with no record after the image's last is that
record's start, of a collection with no graph its data: about the whole
file read into memory (`a_reader_maps_a_file_with_nothing_past_its_image_whole`
holds a `.save`'s and a checkpoint's to their length and to no byte of
their rows read, which before was every byte of them). The open is
cheaper for its survey, which walks a buffer read a mebibyte at a time
where it faulted mapped pages in (rusage's instruction counter, arm64
macOS, five runs a side, medians, 2026-11-21): the perf gate's `file-open`
file -- 100 000 rows, 6.56 MB, written with no `sync`, so read whole --
150.13 M -> 147.13 M instructions (-2.0%); the same rows synced and closed,
68 KB read, 139.98 M -> 134.90 M (-3.6%); with 4 KiB written past the
close, 72 KB read, 140.01 M -> 134.95 M; with 16 MiB past it, 16.4 MB
read, 297.29 M -> 294.39 M (-1.0%). What the copy costs is the gap
between those savings: nothing a run tells from its spread for 4 KiB,
about 2.2 M instructions for 16 MiB and 2.1 M for the 6.5 MB read whole --
and the bytes it holds, in memory of its own rather than the page cache.
A file with nothing past its image, mapped whole since its point is its
length, reads none: a `.save` of 100 000 rows of 1 KB in one collection
with no index, 102 475 488 bytes, read its data record into memory and
now reads nothing -- 70.70 M -> 16.18 M instructions (-77%), the
footprint the open added 103.4 MB -> 1.3 MB, the process's peak
footprint 104.5 MB -> 2.3 MB and its maxrss 105.8 MB -> 3.7 MB (the same
counter and runs, a release build of each tree, load 2.37 at the start
and the end, 2026-11-21).
`tests/reader.rs` holds the survey to the walk's and the point to the
open's cut over a file torn at every 4 093rd byte of its tail, cut short
or zeroed to its end -- an image with a graph, graphs in the tail, spills
landed and put back, records of 200 KiB -- and
`a_reader_that_looked_before_a_cut_walks_what_it_read` stops a reader
between its look and its walk, cuts the file with a server's open and
walks: mapped at its length, as the reader was until 2026-11-21, its walk
summed the torn record's pages past the cut and the process ended. A
byte-range lock on the file was the other way, read-held by the reader
across its load and write-taken by the cut: a server's start would wait
for a reader's load, or fail beside it, and a POSIX record lock is let go
of by any close of the file in its process. On Windows the reader maps the
file at its length still: its view refuses the cut
(`ERROR_USER_MAPPED_FILE`), so a server opening a file a crash left torn
fails by name until the reader is gone ([windows.md](windows.md)) -- not
changed here, no Windows build being at hand to try a view ending where a
copy begins.

*The sum.* CRC32C: the instructions compute it -- aarch64's `crc32c`, in
every Apple chip's target and found at run time elsewhere, and x86_64's
SSE4.2 `crc32`, found at run time -- three lanes at once over a stretch of
48 KiB, joined by two multiplications in the polynomial's field (one
instruction waits three cycles for the one before), and a record's last 7
bytes in three instructions rather than seven. On this M1 one 1 GiB buffer sums in 49 ms (22 GB/s, three lanes),
the same bytes as 400-byte records in 75 ms (14 GB/s) and as 60-byte ones
in 62 ms. Elsewhere,
wasm32 among them, eight tables a step (slicing-by-8), made at the first
use rather than carried as 8 KiB of the module: a table a byte, a byte a
step, made a 100-document `put` in the module 6 us slower than main's
(134 against 128), each lookup waiting on the one before, about 7 cycles a
byte. Each way is held to a bitwise CRC over every length around a word
and a stretch (`crc::tests`), the x86_64 one under Rosetta. Rejected: the
sync log's 64-bit multiply hash, which promises no burst it finds; xxHash
or a 64-bit CRC, code of our own on every target, never an instruction.

*What it costs.* A write sums its record once, as it lands, and its claim
is a load of an atomic and one byte: five bytes a record past main's
(1.2% of a file of 400-byte documents). Counted by `make instr-compare`'s way (tools/instr/compare.py: 8 re-signed
identities a build, 7 runs each, `replays.rs` through `handle`, main's
binary built with this branch's example), a lone `put` took 21 391
instructions against main's 21 236, +155 (+0.73%, outside two standard
errors): the first version measured +96 for the sum alone, the rest the
claim's -- the durable point loaded through the sink, its pages counted,
its byte written and summed. Measured again after the second review,
+217 (21 407 against 21 190, +1.02%, SE 41) -- the same code in another
draw of the allocator, each build moving about 70 between runs -- and
+50 against the build before it (inside two standard errors); a trace
of one `put`'s `handle` (`TRACE=fennec_http::handle`) counts that
review's change at -3 instructions of fennecdb's own code: the claim
reads the durable point from the database's own atomic, where it called
through the sink -- `replays.rs`'s one, a server's three
(`Holding`, `Tee`, the file's). A keyed `put` (a block of two writes) +242
(+0.29%, just outside two), and a `put` of 100 documents in one record
(`replays.rs`'s `batch`) -1 576 of 1 010 811 (inside two). The third
review put 130 to 150 of a lone `put`'s instructions in this change's own
code, 30 to 40 of them removable with the format as it is; taken out --
the claim written as a store of four bytes and the length cut back, where
`extend_from_slice(&claim[..w])` called `memcpy`; a lone record appended
as main appended it, where every append went through a loop over its
parts (`record_parts`, a replica's, alone loops now, under one lock); `crc32c` inlined --
its own code is 38 instructions fewer a lone `put` than the build before
by a trace of one `put`'s `handle` (the append's loop over one part -21,
`crc32c`'s call -20 less 15 inlined into `commit`, the sink's `record` -9,
a store for the `memcpy` -3), -41 by the plain counts (inside two standard errors). A lone
`put` measured +192 against main (21 370 against 21 178, +0.91%, SE 29),
and the trace counts fennecdb's own code at +118 against main's (`commit`
+101, `record_at` +13, `note_record` +3; the allocator's draw -254 there). A keyed `put` +337 (+0.40%, SE 82), its own code +171:
the block's record framed around its claim and summed (`framed_claiming`
+150, `frame_into` -57). The fourth review's round frames a block record
in place: its length counted from its heads first, the frames copied once
after its head, where main and the rounds before copied them into a body
and the body into the record, one allocation more. A keyed `put` then
measured -292 against main (83 568 against 83 860, -0.35%, SE 77) and a
lone `put`, whose path it leaves as it was, +196 (21 365 against 21 169,
+0.93%, SE 40); the trace counts the keyed `put`'s own code at +170
(`commit` +107 with the length counted, the claim and sum's `closed` +74,
`frame_into` -57) and a call each of `malloc`, `free` and `memcpy` fewer,
the allocator's paths for that allocation and the body's copy gone. The
claim is
what bounds the open: without it the 64 KB file read from the disk took
3.8 s against 1.5. In the browser module, in
Node (medians of 15 interleaved rounds), a lone `put` took 3.84 us against
main's 3.81 and a `put` of 100 documents 131.9 against 131.4 -- inside
their quartiles; the first version's 1.5% did not show again beside it
(131.2), each record summed once (`Block::record`; the journal's sink
appends it as it came). The module grew 6 607 bytes, 846 118 to 852 725
(344.5 KB gzip, 284.8 brotli): the first version's 2 168 -- `crc.rs` 758,
the sum's writers and the tables' builder -- 2 287 for what the first
review found missing, the look for a whole record past damage (`whole_at`,
`whole_after`, `judge`: 707), the walk that stops rather than refuses
(`Walk::next`, +434), the claim's writing and reading (`framed_claiming`,
`Rec`), the cut said (`Cut`) and 480 of data, the refusals' words; and
2 152 (+1 370 gzip, +840 brotli) for the second's: the judgment framed
first (`judge_after` 758, `head_at` 449, `Judging`'s claim and end tests
277), the sums a look keeps and the field's multiplication, now in every
build (`Judging::sum` 347, `sum_to` 331, `crc::mul` 86), the load's new
branches (`load_from` +318), less the look it replaced (`whole_at`,
`whole_after`: -707). A table of the field's squares made once, where
they are now made as each length needs them, was 220 bytes more for its
lock, a 256-byte table of the kind bytes 224 more than its 32 bytes of
bits, and a `take_while` over the trailing zeros 118 more than a loop.
The third review's round added 36 (852 761), `crc32c` inlined where it is
called; what it added for the archive and the survey is native alone. The
fourth's added 63 (852 824; 344.6 KB gzip, 285.1 brotli): the block
record's length counted from its heads, less `Laid`'s `None` branches; the
claim and sum's writer (`closed`) is left to the compiler, which, told to
inline it into both callers, made the module 51 bytes larger still. The browser opens files a server wrote (`openFile`), so it
judges damage as a server does; the survey, the downgrade to a follower and
`fennec verify`'s stream are native alone. A compact of that 1 GB file to
0.9 GB, its image summed in three lanes as it is written, took 561 to 944 ms
against main's 574 to 1 072: no difference out of the noise.

The archive judges its segments' heads with the same `zero_tail`
(`archive::entries`): a zero tail is cut where 11 zeros were read as a
write each, and any other zero head is refused once, where a run with a
byte after it was scanned again at each 11 zeros (a MiB of them, 9.8 s). A
sealed segment's frames (`seal::open_frames`) cut a frame head of zeros to
the end as a frame cut short; zeros inside a frame fail its tag. Judged
only at a head that reads as no kind, so a walk's known records pay
nothing; the browser module grew 369 bytes (845 749 to 846 118): 259 for
the cut and the refusals' offsets, 31 of them the image's, and 110 for the
byte before a zero head and `Walk`'s `edge` (a check that indexes the byte
before took 140, one that sets aside `Walk` and judges the head in the load
131).

The change counter record (kind 6) is at the front and fixed width;
the id counter (kind 7) exists so `compact` cannot hand out a deleted id again,
and in an image carries behind the counter the index of the data record right
after it (`Store::image_index`) -- each live document's id, payload length and
place, 4 bytes a document -- which a mapped open takes (`adopt_index`) rather
than walking the frames' heads, a chain of cache misses: 100 000 x 128 opened
in 8.4 ms against 14.4, and every reader of the record reads the counter
alone. Behind its documents the index says where each 16 384 of them end --
the byte, the id and the place the next share counts from, 24 bytes each,
and their number (`FRAMES_SPLIT`) -- and an open reads the shares on every
core, each into its own stretch of the dense id array (`adopt_shares`). Read
in turn through `get_uvarint` and `insert`, the index was 9.5 ms of a
million rows' open; a byte read inline and the next id pushed onto the dense
array (`push_above`), 4.8; in shares, a million rows of no vector open in
1.3 ms against 10.3 (`make opens-bench`). Ids that would leave the array a
quarter empty or reach the sparse map are read in turn, as `insert` places
them, and so is an index whose shares do not read as it says. A binary that
knows only `FRAMES_MARK` walks the record of a `FRAMES_SPLIT` image, as it
walks one with no index.

The mark is also what keeps a data op a later version adds refused rather
than misread. `adopt_index` reads no frame's op: a frame's head is the chain
of cache misses the index is there to skip (5.5 of a 14.2 ms open at
100 000 x 128, `Store::image_index`), and reading each op would give that
back. So under a mark this build knows, a frame of an op it does not is
read as the put an entry says it is, or not at all, where the walk refuses
it by its byte and its place ("unknown write op 3 at 4096", above). A version that adds an op
writes its images' index under a mark of its own, the next number:
`adopt_index` passes over a first byte it does not know (`false`, the store
untouched), the open walks the record (`replay_mapped`, `load_from`'s other
arm), mapped or read-only, and the walk refuses the frame; read into
memory, a load walks every record whatever the mark. A put's op turned into
another by damage inside an image is not seen by the index either, as a
payload moved within the record is not: an image is read unchecked, and
`fennec verify` holds it to its sums
(`an_image_index_under_a_mark_this_build_does_not_know_leaves_its_record_to_the_walk`).

Read into memory, a load copies each frame as it stands into the
segment `append` would put it in (`replay_noting`): framed afresh into a `Vec`
of its own first and copied again, it was 17 of a 25 ms load, now 9.6;
the history (kind 8) and a graph a server keeps in the tail (kind 4) are the
appended records that are not writes; a block (kind 9) holds a record for
each of its writes: a data record, or a create's, a drop's, an index's,
an alter's (kind 12) or a named statement's (kind 13, defined or dropped,
[named-statements.md](named-statements.md#what-is-built), or a scheduled
one's slot marked, [F3](named-statements.md#what-f3-has-built); a webhook
consumer's definition is op 6, its hook's name after its text,
[F4](named-statements.md#what-f4-has-built)), which an image writes again
after the collections, each schedule's last mark alone.
A head is written in one place (`head`, the counter's `image_head` aside)
and read in two: a record handed whole -- a feed's, a block's -- by
`record_at`, and a file's by a `Walk` -- a load, a repoint and the search
for the last graphs each wrote their own once -- which reads the
counter's fixed-width head as `record_at` does, reads every other head
once where it judges it (`whole_record`, through `framed_at`), and stops
at a record cut short for its caller to judge, making the record of the
one read (`Rec::framed`, a copy of `record_at`'s making, held to it by a
unit test over every width of claim and a checked record too short for
its claim and sum: `record_at` made through it was no longer inlined
where a replica notes a block's records, `sync-apply` 0.02% dearer).
The walk read each head twice, to judge it and again by `record_at` to
make the record, the collection's id held to a create's in each, until
the release's count found the open 1.64% dearer than v0.2.0's
([benchmarks.md](benchmarks.md#the-gate), *Won back*).

## Bytes a row

**A fixed corpus's file is pinned to its bytes.** Once 1.0 freezes the
format ([compatibility.md](compatibility.md#the-frozen-surfaces)), a byte
every row pays can no longer be taken out without a format change, so the
bytes are measured and held before: `tests/file_bytes.rs` writes two
corpora through `fs::open`, closes each as `fennec_close` closes an app's
database (the graphs saved to the tail, a sync, the drop and its closing
mark), opens it again and compacts it, and holds the file at each point to
its exact length, the bytes each kind of record takes, and an FNV-1a digest
of the whole. The records are read by the test itself, off the bytes, not
through the engine. It runs in the full build (`tests/all.rs`) and in the
builds without the indexes and without any feature (`tests/features.rs`,
`make test`'s third and fourth commands), whose files are the full build's
less the graph's records -- a file declaring indexes a build lacks is
written, opened and compacted alike -- each with its own digest
(`without_graph`).

**The corpora.** `items`: 10 000 documents of one shape, in ten blocks of
1 000 (`put items $1`) -- `sku text @hash` (12 bytes), `price int @sorted`
(100 to 99 999), `body text @text` (6 to 20 words of 48) and `v
vector<128> @hnsw(cosine, m=8, ef_construction=16)`, every number from a
splitmix64 seeded in the test and every component one an `f32` holds
exactly. `kinds`: the kinds a 1.0 file may hold that `items` leaves out --
`@unique`, an index over several fields (`@sorted(org, at desc)`), `@geo`,
`sparse<1000> @inverted`, `@ttl(1d)`, a `json` field, an `int8` index over
32 dimensions, an unindexed `vector<16, f16>`, a `float`, a `bytes`, a
`bool` and a `[text]` field, a null (every seventh row's `float`) and a
`text collate tr nocase @hash @text` -- 600 rows in two blocks, the second
in one block with 40 rows of a second collection (a block record, the two
data records inside it unchecked), then the rows of one `org` written
over, those of another given one vector (one node, the rest its aliases),
those of a third deleted: dead versions, `del` frames, a graph's
tombstones and aliases before the compact, which reclaims them and
rebuilds the graph. Then the records no row writes: an index added
(`create index`), a field dropped (its place left in the schema), a
collection created, written and dropped, and a named statement. So
between them the corpora write every type tag, 0 to 18, both write ops,
and every record kind but three. `kinds` runs opened mapped and read into
memory, to the same pins. It needs `geo` (a build without it refuses
`@geo` where it is declared), so the build without any feature runs `items`
alone. Left out, and why: a history (kind 8), which only a fork writes --
a replica promoted, a file restored to a point; a spill (10) and the land
that takes it (11), which only a block past `SPILL_AT`, 16 MB, writes -- a
corpus that size would put the debug run past seconds, and
`tests/spill.rs` holds their mechanics; `quant=bit`, which codes nothing
before 2 048 vectors and whose k-means would add seconds to a debug run;
and the other values of a byte the corpora write once in a schema -- a
`@unique` over several fields, `collate und`, `cosine`'s siblings --
which change no length.

The HNSW parameters are the corpus's cost, not the defaults: at `m=16,
ef_construction=200` the debug build linked the 10 000 vectors in 45-54 s
wall (CPU in the debug build's distance kernels, `vector::neon::strips` and
`four` at the top of a `sample`), at `m=8, ef_construction=16` in 9 s, under
a load of 6 to 15 on this 8-core Mac (31 s of CPU); the test takes 11 s in
all there at a load of 7 to 10, 15 s built for x86_64 under Rosetta, and
its builds without the graph 0.4 to 0.8 s. No idle machine was to be had
for these: a stress test held it. The default's graph is in the table below,
measured on the same corpus.

**Bytes a row, `items`** (10 000 rows; the values themselves are 614.8 a
row: the vector's 512, the key's 12, the price's 2.9 as its zigzag
varint, the body's 87.8):

| What holds them | Written | Closed, opened again | Compacted |
| --- | ---: | ---: | ---: |
| The signature | 8 | 8 | 8 |
| The change counter's head (an image's) | -- | -- | 17 |
| The schema's record | 54 | 54 | 54 |
| Values | 6 147 698 | 6 147 698 | 6 147 698 |
| Each value's type tag (4 a row) | 40 000 | 40 000 | 40 000 |
| The vector's dimension in each document (2 a row) | 20 000 | 20 000 | 20 000 |
| The texts' lengths (2.1 a row) | 21 223 | 21 223 | 21 223 |
| The frames' heads, `[op][id][length]` (5.0 a row) | 49 873 | 49 873 | 49 873 |
| The data records' heads, claims and CRCs | 100 (10 records) | 100 | 11 (one) |
| The id counter and the image's frame index (4.0 a row) | -- | -- | 40 048 |
| The graph at `m=8, ef_construction=16` (40.2 a row) | -- | 401 809 | 401 809 |
| The closing mark | -- | 8 | -- |
| **The file** | **6 278 956** | **6 680 773** | **6 720 741** |
| **A row** | **627.9** | **668.1** | **672.1** |
| A row, at the default `m=16, ef_construction=200` (graph 667 217, 66.7 a row) | 627.9 | 694.6 | 698.6 |

So what a row pays past its values is 13.1 bytes as written in blocks of
1 000 -- 2.1% -- and 57.3 once compacted with the graph (83.8 at the
default parameters), 40.2 of them the graph's. Written one row a statement,
as a server's single `put`s are, each row is a record of its own and pays
its head (4 bytes here: kind, collection, a two-byte length), claim (1) and
CRC (4) besides: 9 more. A graph node is 12 bytes of arrays -- its
document's id (4), flags (1), level (1), level-0 length (2) and its hash
half (4, [hnsw.md](hnsw.md#halves)) -- and its lists: 28.2 bytes at `m=8`,
54.7 at `m=16`.

**`kinds`**: 235 853 bytes written (736 frames: 641 puts, 66 rows written
again, 29 deleted; 345 data records, 340 of them inside the block), 263 728
closed with its graph (27 867 bytes, its tombstones' vectors among them)
and opened again, 224 309 compacted: 611 rows (571 of `kinds`, 40 of
`notes`) at 367.1 bytes each, the graph 39.6 a `kinds` row, the frame
index 4.1 a row. The block's 340 rows go in as a data record each inside
it, not one a collection: a record head of 3 or 4 bytes a row, 1 320
bytes, where two records would take 9 (below).

**What is the format's and what is a platform's.** The digests are pinned
because nothing a platform does reaches these bytes, each found so and held
by CI's runners -- Linux x86_64 and arm64, macOS arm64, Windows x86_64 and
arm64 (`windows (core)`), and macOS x86_64 under Rosetta (run by hand for
this table, and by CI's Rosetta job outside pull requests):

- A graph's levels are drawn from `Rng`, seeded per index, through `f32::ln`
  -- the platform's `logf`, which glibc, Apple's libm and the UCRT round
  differently in the last place. Replayed from the seed, the first 10 000
  draws (every node of both corpora, and the kinds graph rebuilt at the
  compact) come no nearer than 311 `f32` ULPs to a level's boundary, so no
  `logf` within a few ULPs draws another level. This is the one place a
  libm reaches the file: a change to the seed, the draws or `level_mult`
  replays them (the check is a dozen lines: floor(-ln(r) / ln(m)) for each
  draw, its distance from the nearest whole number in ULPs) before it
  trusts the digest.
- The distances the linking compares are the scalar strips' bits on every
  target: x86_64 compiles the strips (Rust contracts no multiply and add
  into a fused one), aarch64's NEON keeps their order
  ([vector-search.md](vector-search.md#neon)), and the cosine norm is a
  square root, rounded exactly everywhere.
- A batch links on every core into the graph it would link in turn
  ([hnsw.md](hnsw.md#parallel-linking)): CI's two to four cores and this
  Mac's eight write the same lists. One core does not: there a batch
  goes in a node at a time (`insert_batch_by`, `link_pending`), each node
  linked into the graph of every node before it, where on two cores or
  more a batch's candidates are found against the graph before the batch
  -- a graph past 1 024 nodes (`PARALLEL_FROM`) comes out another, as
  in the browser module, which links on one thread. `items`'s graph is 403 423 bytes linked on one core
  against 401 799 (the file 1 624 bytes longer closed and compacted, the
  same on Linux arm64 under `taskset -c 0` and on this Mac under
  `one_thread`), so both are pinned and the test takes the one the
  machine's core count gives (`one_core`, read as fennec-core reads it,
  a container's quota and affinity among it). `kinds`'s graph, under
  1 024 nodes, is linked a node at a time on any count.
- A claim counts in pages of `CLAIM_UNIT`, 4 096 bytes, whatever the
  system's page is (16 KiB on Apple silicon, a 64 KiB allocation granularity
  on Windows); nothing in the file reads the system's. Nothing is synced but
  where the test asks, so every record claims what the open found, nothing,
  and the claims move with no thread's timing.
- The drop writes the closing mark only where every byte is durable by
  then. Linux's fsyncs a file whose sync log it lets go (`let_log_go`),
  macOS's and Windows' fsync nothing, so a file written after its last sync
  ends with the mark on Linux and without it elsewhere -- the next open
  checking the records the mark would have spared it. The test syncs after
  its last write, as `fennec_close` does before its drop, so every platform
  writes the mark.
- The mapping never sets the length: Unix maps room past the end without
  growing the file, Windows maps views of the file's own length; a volume
  Windows does not map is read into memory, and `kinds` opened so writes
  the same bytes.
- What goes beside the file -- the lock, the sync log, the times -- is not
  in it.
- A server writes what this test does not: its keeper appends a graph to
  the tail on its own clock (`link::keep`, every 5 s, past 10 000 changes)
  and a deferred open links where an app's restores, so a served file's
  length is the keeper's timing as well as the format's. The corpus is an
  app's: an embedded open appends nothing of its own.

**What a change that moves a length owes.** The new pins in
`tests/file_bytes.rs`, in the same pull request -- a failure prints every
pin as it now stands, ready to paste under the field its build and machine
give: the builds without the graph `without_graph` (`cargo test -p
fennec-core --no-default-features --features std-fs,language --test
features file_bytes`), one core `one_core` (`taskset -c 0` on Linux, or
`docker run --cpus=1`) -- and this table's figures,
with the reason in the pull request and a line here. A change that moves no
length but a byte (the digest alone) owes the same. Mutated, the test fails
where it should: a graph record's document ids always 8 bytes moved the
graph 40 000 bytes and every length after the close; the closing mark
claiming 2 rather than 1 moved no length and no part, and the digests
caught it; a `float` and a null each written a byte longer, the readers
left as they were -- which passed before `kinds` held either -- moved
`kinds`'s file 605 bytes as written.

**Overheads a row that look cuttable**, measured here and left for the
owner, not cut: after 1.0 the document's and the frame's cannot be cut
without a format change, while the graph and the frame index can -- a new
graph version an older binary rebuilds from, a new `FRAMES_*` mark it walks
past.

- The vector's dimension in every document, 2 bytes a row at 128 (3 past
  16 383), which its field's type fixes: 20 000 bytes here, 0.3% of the
  file. Each typed value's tag is the same kind of byte (4 a row here), but
  carries `null` and the dropped places, so cutting it needs a null bitmap.
- In an image every frame is a put in ascending id order, so its op byte and
  its id (1 + 2 bytes a row here) say what the order already does; the
  frame's layout is the write path's too.
- The frame index repeats each payload's length the frame's head holds (2
  bytes a row), on purpose: the open reads it rather than walk the heads
  (`Store::image_index`).
- A graph node's document id is 4 bytes where every id under 65 536 fits 2,
  and ascends in node order; its flags (0 to 2) and its level (under 32)
  take a byte each where one holds both; its level-0 length is a `u16`
  where `2m` up to 254 fits a byte; an alias's document and the aliases'
  count are 8 bytes whatever the widths: up to 4 bytes a node of the 40
  here.
- A block across collections writes each row as a data record of its own
  inside it, one frame each: a record head of 3 or 4 bytes a row (`kinds`'s
  340 rows, 1 320 bytes, where a record a collection would take 9). Not
  frozen: a block's inner data record is applied as any is, frame by
  frame (`apply_frames`), so a writer may group them after 1.0.
