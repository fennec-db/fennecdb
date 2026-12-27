# The engine's lock and blocks

The long form of the invariants [the root CLAUDE.md](../../CLAUDE.md) and [crates/fennec-core/CLAUDE.md](../../crates/fennec-core/CLAUDE.md) list under *The engine's lock and blocks*: the single writer, a block's documents built beside the readers, long reads pinned, and a block as one record. Each section below is a paragraph moved word for word from CLAUDE.md, which keeps its rule in a few sentences and links here; "above" and "below" in them refer to the order the invariants had there, which [README.md](README.md#the-original-order) lists.

## Single writer

**Single writer, and readers beside it.** Reads take a shared lock
(`Database::query`), writes the exclusive one (`execute_with`), and a block
of writes (`begin` .. `commit`) is open only under the write lock of
whoever opened it: a `/batch`, a keyed write, the browser module's `run` of
several. So a read lock finds no block open and reads what has landed, and
`fennec_http::held` is only the lock taken whole past a poisoned one. A pg
transaction once left its block open between statements, parked for
readers (`leave_block`, `park`, savepoints); with the pg wire gone that
machinery went, since nothing else leaves a block open. What one writer
costs readers is measured against SQLite in one process (`make
concurrency-bench`): four threads read 7.1M rows/s by id alone, 701k beside four writers, and
2.0M beside blocks of 1 000 writes landing back to back, p99 2.5 us and the
longest 0.5-1.2 ms, where SQLite's WAL reads the last commit meanwhile,
630k/s, p99 59 us and 0.4-1.9 ms at most -- a block's documents built beside
the readers and its buffer written behind the lock (both below); built under
it, 76-292k/s, p99 0.52-1.48 ms and 5.5-6.2 at most in the same session (213k
and 4.8 quoted before), and before the handover counted writes the longest was
17.4, a handover of 930 000 small documents. Durable writes gain from the fsync outside the
lock: 252 -> 516 writes/s from 1 to 16 writers, SQLite's 248 -> 258. Two processes opening the same file corrupts
it, which is why everything that writes one -- the HTTP endpoint, a
replica's follower, the graph keeper, `--follow`'s mirror -- is a thread
of `fennec-server`, never a binary of its own. A `/batch` whose every
statement reads (`read_batch`) is one snapshot, as the native library's
`fennec_abi::query` is: every read at the one change `Fennec-Seq` names, a
`require` stopping it with 412 and `at`. It took the write lock as every
batch did, then the read lock once for all of them (reads by id with no
transfer waiting, 18 waits past 50 ms -> 2), and a long one is pinned now
(below). Where a writer waits, the std lock holds new readers behind it on
macOS and Linux alike, so a read under the lock beside a busy writer waits
as before.

**What takes `<file>.lock`.** A process that opens a file to write it, or
renames a database file into its place, takes `<file>.lock` first
(`fennec_abi::lock::hold`: a record lock, the process's, and a list of this
process's lock files, [native-and-sync.md](native-and-sync.md#the-native-library)),
and is refused while another holds it: `fennec-server --file`, the native
library, `fennec mcp --file`, and the shell -- `fennec <file>` typed, `-c`,
piped or a script, a read too since the lock is taken at the open --
`fennec import` into a file (one-shot and `--follow`), `fennec backup` into a
file and `fennec restore` into one (a rename over the file, its sync log
removed first, which a server with it open would have gone on writing past
and lost), and `.save <path>`, which writes beside the file and renames
over it, as a mapped file is replaced, and is refused over the session's
own file. The shell took none up to 0.1.12: beside a `fennec-server --file
x.fennec`, `fennec x.fennec -c 'put ...'` printed `1 records` and exited 0;
the server, which reads its file only at its open, never saw the row, and
its next writes were appended at its own end of the file, over the
shell's. A shell write of 300 bytes followed by two short server writes
left the tail of the shell's body behind them, and the next open, the
shell's or a server's, refused the file (`corrupt: unknown record kind
120`, the `x`s read as a kind): one write lost, then the file. Since the
holder writes its id and program into the lock file as it takes the lock,
a refusal names it -- `x.fennec is open in another process (fennec-server,
pid 4242)` -- from the system's `F_GETLK` and that line, the line taken
only where its id is the one the system names (under a holder of an older
release, which writes none, the line an earlier holder left would name the
wrong program), and the file is opened to ask only once it is known not to
be this process's own, since closing a descriptor of it lets this
process's lock go. The lock, the naming, `--read-only` and `.save`'s
rename are 10.2 KB of code in the smallest `fennec` (`make small`, 16.7 KB
of file on arm64 macOS, whose pages are 16 KB). A tool that only looks takes none and
writes nothing: `fennec --read-only`, `fennec mcp --read-only` and `fennec
types` open with `fs::open_read_only`, which reads the file at its length
at the open, passes a record a server is in the middle of appending over
as a torn tail, cuts nothing and plays no sync log -- the file only grows
and is replaced only by rename, so the bytes it read are never written
under it; it reads the file as it stood at the open. The one exception is
a server opening the file after a crash, which cuts a torn tail: the
reader maps the file only up to where no such cut reaches, found by
reading it, and holds what lies past that in memory of its own, so neither
its open's walk nor a slice it takes after meets the cut
([storage.md](storage.md#file-format), *What a reader maps*); on Windows
the reader's view refuses the cut, the server's open failing by name
until the reader is gone ([conventions.md](conventions.md#unsafe-code)). The shell refuses a
write there before the engine sees it: handed over, the read-only sink's
refusal was a storage error, after which every write said so.

**A test's look, and the open that takes no lock.** fennec-server's tests
look at a file a server they started may still be writing as those tools
do: `support::documents`, which `interval_sync_flushes_in_background` polls
while its server writes, opens with `fs::open_read_only`. Until 2026-12-15
it opened with `fs::open`, a second writer of the served file holding no
lock. A running server has not marked its file closed, so a look wrote a
fork of the history into it, and a look that met a record half appended
took it for a crash's torn tail and cut it. Windows refuses that cut while
the server maps the file (`ERROR_USER_MAPPED_FILE`, os error 1224), which
failed that test on a `windows (server) arm` runner (run 49495860286, on a
pull request that changed only the site); Linux and macOS take it. Measured
by a scratch test the tree does not keep, on arm64 Linux in `docker run --cpus=3` beside three busy loops, a server
under `--sync 50` taking 400 puts of 16 KB rows one after another while
the test opened its file in a loop: opened to write, in 5 runs of 5 the
looks met a torn tail 1 to 4 times and wrote 2 or 3 forks, the server's
next sync failed (`io error: failed to fill whole buffer`), it refused
every write after (500, *writes are refused after a storage error*)
having answered 25 to 53, and its file read none of them once it stopped;
opened read-only, in 30 runs of 30 the server took all 400 and its file
read all 400, the 5 726 looks of 20 of them meeting a torn tail 28 times.
`a_look_at_a_live_servers_file_leaves_it_as_it_was` holds the look to the
file's bytes as they were and the server's next write to landing whole.
The lock is never `fs::open`'s own: fennec-core takes none, its callers
take it (`fennec_abi::lock::hold`), so a Rust program embedding
fennec-core that opens with `fs::open`, as
[embedding.html](../../site/content/docs/embedding.html) shows and
`examples/rust` does, takes none either, and beside a served file it
writes it as those looks did. That page says so to the embedder (*One
process per file*: no lock file, no advisory locking, "the single-writer
rule is yours to keep"): the open takes no lock by a documented contract,
and an open that took one would change that contract, a decision of its
own.

**A node's tenants, the router's directory, and links.** A `--dir` node
took no lock, so `fennec T/acme.fennec -c 'put ...'` beside it printed
`1 records`, and the node's next two writes left the file unreadable
(`corrupt: unknown record kind 120`), as a `--file` server's had. Each
tenant's open now takes its lock (`Tenants::open_as`, `hold_tenant`) and
hands it to the database's sink (`lock::Holding`, through the open's
`Wrap`; inside the `Tee` where the node replicates), so it is let go when
the database is, by whoever drops it last -- the registry, a follower, a
linking thread -- and never while one of them could still write: held by
the `Tenant`, a follower writing on after the registry let the tenant go
would have written a file the lock no longer kept. `Holding` passes every
`Sink` method on, the defaults too, since a default left in place runs its
own body rather than the file's (`a_sink_holding_its_lock_passes_every_call_on`).
A tenant's install (`import`) holds it across the rename, and a delete
across the removal, so neither lands under a shell or an app that has the
name open; both are refused while one does, and so is the open, the holder
named. The refusal is a 503 with its wait, in its body too: nothing ran, and
the holder lets go without the caller, most often the node this one was
started after, which gives its port up and then syncs what it holds. It was
a 500, a server's fault, so that each request a restart met while the old
process went down failed for good, where every client waits a 503 out, and
so did a router's move onto a name held at its target, whose install's 503 it
waits out within `--upstream-timeout`, the source frozen meanwhile. The router
needed no word of its own for it: it passes a tenant's 503 on with its wait,
reads a marked read's as the replica not serving, home then, and counts no
node gone for one -- its lease and its looks ask no tenant's file -- and a
query across tenants says the wait where every tenant that failed says one
(`a_tenant_to_come_back_for_is_the_query_s_wait`). An open that met its file
held is said in the log once until the tenant opens (`Tenants::said_held`),
since the node's own opens, for a schedule and for its stream to an archive,
pass over a 503 without a word. `fennec-server --file` refuses its start, exit
1, as before: it has nothing else to serve. The lock file of a deleted tenant
stays: removed, a process
that opened it before the removal and locked it after would hold a lock no
later opener sees. A create's and a promotion's look beside a name gone
hold it too ([durability.md](durability.md#a-swap-half-done)), a
promotion only where something is beside the name: none is made for a
name the node never held ([tenants.md](tenants.md#scaling-out-by-tenant)).
In this process the lock is a database of the tenant not let go of yet,
a second over the file as corrupting, so an open, a delete or an install
waits up to `RELEASE_WAIT` for it to go (`lock::hold_within`,
woken by each lock's drop): a follower's thread ending, a linking slice or
the graph keeper's append holds the database a moment after the registry
let the tenant go, and the open that follows a close, a delete or a follow
was refused for nothing (`a_reopen_waits_for_what_still_holds_the_database`,
its holder kept at a gate until the open is seen waiting,
`lock::waiting_for`). Another process's hold is refused at once. What holds
a database for longer -- a compact or a warm-up beside the queries, for
their whole run -- keeps its tenant from closing (`Tenant::db_in_use`):
closed when idle or for memory meanwhile, the database outlived the tenant
with its lock, and every request's open waited the 5 s and answered 500. A
delete or a follow meanwhile waits the same 5 s for it, then is refused. A
`fennec restore --tenants` holds each file it writes across its check and
its rename, as an install does. An in-process
"restart" in `lease_stalls.rs`, which leaked its registry with its
followers and opened another over the same files, now opens it over a copy,
as a restarted process finds them. Measured with 500 tenants on an M1,
alternating with main: a tenant's first request, its open, 126-153 us p50
against 98-118 (the hold is 32-36 us, 20 of them the lock file's open; a
truncate, a look-up of the program's name at each hold and a `canonicalize`
made it 50-58, the last 20 us alone), the requests to open tenants
53.5-54.5 us either way, and one descriptor more an open tenant (1 006
against 506 for 500 on macOS, where a tenant keeps no sync log; three on
Linux against two). Again on the final code, the file's open alone
(`open_serving` of 500 small files, with and without the lock, rounds
alternating): 47.8-55.9 us p50 against 24.7-26.1, the hold 23-28 of it.
Most of the hold is the lock file's `open`, 17-18 us on this Mac with or
without `O_CREAT`, which no other way of taking the lock avoids: the lock
cannot live on the database file, which a checkpoint renames over, and a
lock kept past the tenant's close would refuse the shell a tenant the node
is not using. `fennec-shard` holds its directory file's lock, and
a region's copy of the global directory's, for the life of the process, as
`fennec-server --file` does.

A file opened through a symbolic link is the file the link leads to
(`fs::resolved`, which the sink's open and `lock_path` both ask): a symbolic
link in the file's place is followed to what it names, links to links too,
one `lstat` where it is none -- a directory reached through a link needs
nothing, since the files beside go through the same link. The sink keeps
the resolved path, so a checkpoint and a compact rename their image over the
file and the link stays a link; so do a restore, a backup, `.save` and a
tenant's install. Before, the lock was named past the link but the sink
renamed over the link itself (#420's review): after `fennec-server --file
link.fennec` compacted, `link.fennec` was a regular file, a shell over it took
that file's lock beside the server, wrote, and the file ended `corrupt:
unknown record kind 120` (`a_file_served_through_a_link_stays_one_file_across_a_compact`).
Not `canonicalize`: 20 us more an open, and an error for a file not made
yet. A hard link
is a name of its own and takes a lock of its own: no name tells the two
apart. A record lock does not reach across a file system that does not pass
it on: a process inside a Docker Desktop container and one on the Mac over
a bind mount of the file each took the lock (reproduced in #414's review), as two machines
over a network file system that keeps no locks would.

On Windows the lock is `LockFileEx`'s, exclusive and not waited for, over
one byte 1 GiB into `<file>.lock` (where SQLite locks there too), declared
from kernel32 in `lock.rs` since the crates take no `windows-sys`. Up to
#453 `hold` took none there, so a second `fennec-server --file` over a
served file opened it and both wrote it. std's `File::try_lock` was not
taken: it locks the whole file, and a Windows lock is mandatory, so a
refused opener could not read the holder's line. The byte past it leaves
the line readable; Windows names no holder, so a refusal names the line's.
A Windows lock is the handle's rather than the process's: a second handle
is refused in this process too, and closing one lets no other's go, so
`key_at` opens the lock file again (for no access, as std's `metadata`
does) to read its volume and file index for `LOCKED`, which a wait for a
holder here and a refusal naming this process still need. A drop unlocks
before the close, since a lock a close leaves is let go when the system
gets to it; a process's death lets it go as its handles close. The program
is named without `.exe`, so a refusal tells a server from a shell as it
does elsewhere. Checked in CI on `windows-latest` (`windows (single
writer)`): the lock in one process and in another closed or killed
(`another_process_is_refused_while_one_holds_it`, which fails on Windows
without it), and fennec-cli's `tests/lock.rs`, a second server and the
shell beside a served file, a compact and a checkpoint renamed over the
file the server's own handle has open, and a restore over a closed one; a
reader's handle open across the rename is not run there, held by no handle
fennec opens setting `share_mode`, so each keeps std's
`FILE_SHARE_DELETE`.

That rename is std's, which on Windows replaces the target with POSIX
semantics where the file system has them (NTFS, ReFS; FAT32 and exFAT
have none, so a compact or a checkpoint there fails, loudly, and the
server's start says so, `fs::volume`), so a handle open on the old file --
the sink's own, a `--read-only` reader's -- does not refuse it, nor does a
read-only view of it, in this process or another (windows.md's experiment,
asserted on CI). `MoveFileEx` with `MOVEFILE_REPLACE_EXISTING` refuses a
target open elsewhere, and a checkpoint refused would stop every write.
Its `MOVEFILE_WRITE_THROUGH` is what `sync_dir` gives on Windows since
windows.md's first slice: the renamed file flushed and then its directory,
each through a handle opened with `FILE_FLAG_BACKUP_SEMANTICS`, an open
refused for access, or for sharing past a second, and a directory's flush
refused for access taken as nothing to flush, as `fsync` of the directory
gives on a Unix. A rename another
process's handle refuses -- one opened without `FILE_SHARE_DELETE` -- is
tried again, with the open after it, within one second before the sink
fails (`fs::windows::swap`). The file is mapped there since windows.md's
second slice, in views laid end to end in a placeholder, and a view
refuses no rename over its file, so mapping needed no other swap; a
compact and a `create index` run beside the database there too
(`Database::maintain`), and the page cache's room is
`GlobalMemoryStatusEx`'s. The one shutdown takes the console's events
there (the third slice), and a secret's file -- `fennec key`'s, a tenant's
`<t>.hooks` -- is its owner's alone by a protected DACL where a Unix makes
it `0600` (the fourth). What Windows lacks besides, none of it the single
writer's: the sync log (Linux and Android alone by design) and a release
build. Their design, in slices, is [windows.md](windows.md).

`fennec restore` and `fennec backup` into a file renamed theirs over
whatever had the name, a database written since included, and exited 0:
under the lock, one there already is refused now (exit 2, the file as it
was) unless `--force` says to replace it.

**What a lock file is left beside.** A lock file is never removed: no path
in the tree removes one, and a `FileLock`'s drop closes it and keeps it.
`take` makes the file (`open` with `O_CREAT`, `create(true)` on Windows) and
then locks it, `F_SETLK` or `LockFileEx`, not waiting. Removed by a holder as
it let go, a process that opened it before the removal and locked it after
-- in the moment between its `open` and its lock -- would hold a lock on a
file no name leads to, and the next opener, making the name anew, a second:
two writers over one database, what the lock is for. No holder looks again,
once it holds the lock, at whether the name still names the file it locked,
and the releases out there never will; making removal safe is that look in
every holder, a change to the protocol. So a holder makes the lock file only
where a write follows, and asks first what can refuse the write. A promotion
of a name gone looks beside it with no lock ([tenants.md](tenants.md#scaling-out-by-tenant)).
`fennec backup`, `fennec restore`, a tenant's in `restore --tenants` and
`fennec import`, `--follow` too, into a name with nothing at it -- no file,
no link, nothing a swap left beside it (`held::anything_at`,
`fs::anything_beside`: eight `lstat`s), `--force` given or not -- ask their
source before the lock: the primary's answer read up to the image's length
(`archive::backup_from`), the restore worked out off the archive
(`Archive::plan`: the change or the moment held, an image to start from,
every segment read, the writes from the image to the stop in them as the
copy takes them, the image's first frame opened with the key and its head
held to the archive -- a mebibyte at most, the image read whole only as it
is copied), a sealed backup opened whole with its key and held to a
backup's role (`archive::open_sealed`), the import's source opened and its
plan made, a follower's server reached, signed in to and asked for its
`wal_level`, the table, its plan and whether the publication and the slot
are there and fit, nothing made on it (`follow::ask`). A copy looks before
any of it at the names it goes through, a backup's `.copying`, a restore's
`.restoring` and `.saving`, and is refused where one is a database a user
named so (`archive::sides_free`, in the words `side_of` refuses it in under
the lock), as `.save` is at its `.saving`, looked at before its lock. The
second halves (`backup_into`, `restore_planned`, `unseal_into`,
the load, `follow::run_asked`, which makes the publication and the slot)
write under the lock as before. Each took the lock first before, and a primary
unreached, a token refused, an archive with no image or without the change
or the moment asked for, a change in a gap between two archivers' runs, a
wrong key or none, a tenant's line with no image, a SQLite file or a
PostgreSQL not there, followed or not, left `<file>.lock` beside no file
(`a_write_its_source_refuses_leaves_no_lock_file`, thirteen refusals, each
naming its lock file on the code before; the gap, which needs an archiver
stopped past a primary's buffer, in fennec-http's
`an_archiver_stopped_goes_on_and_one_behind_takes_an_image`, the plan's
refusal and no `.restoring` begun; a copy refused at its side file's name,
`a_copy_refused_for_a_database_at_its_side_name_leaves_no_lock_file`, a
`.save`, `a_save_refused_for_a_database_at_its_side_name_leaves_it`). Where
something is at the name, the lock comes first as before: a file held is
refused naming its holder, and one there unasked (exit 2) before a primary
or an archive is asked. In the
window the source opens, a second process opening the name -- a shell, an
app, a node -- is no longer refused: it makes the file and writes it, and
the look under the lock meets it as a file there before, the copy refused
(exit 2; a tenant's, "there already") and the import appending to it as to
a file the user had, never removing it. `--force` replaces what was at the
name when it was given; where nothing was, a file made meanwhile is refused
the same way (exit 2, "was made while the backup read its source"), never
replaced unseen -- the reason it took the lock first before
(`a_file_made_while_a_backup_asks_its_primary_is_never_written_over`, a
relay holding the primary's answer while a shell writes the name, with and
without `--force`; on the code before, the shell was refused). One still
holding the lock when the source is done refuses the copy, named
(`a_name_held_with_nothing_at_it_is_refused_once_its_source_is_asked`). A
follower's publication or slot made by another between its look and its
making is refused as PostgreSQL refuses it, under the lock: the open of a
new file is all that runs between.

What still leaves a lock file beside no file is a write begun under the lock
it needs, the lock file the name's for its next try, as a deleted tenant's
is: a tenant's install refused as it takes its image (400: cut short, an
image that does not load, a schedule on a node that runs none) -- the lock
holds `<t>.fennec.importing` from its first byte against another process's
install of the name and a node's sweep as it starts, and nothing in the
image is judged before it is taken; taken only for the rename, on Windows,
where no rename is held to its writer's handle, an install could rename
another's half-written image into the tenant's place --; a backup, a restore
or a `.save` failing as it writes (a stream cut, a segment the plan read and
the copy does not, an image sealed before version 3 whose key is first tried
as it is copied, a disk full); an import failing once its open made the
file, which it removes as one it made, a value its field cannot hold and an
id met twice among them: only the rows say so, and asked first every import
would read its source twice, and hold every id it met in memory; a tenant's
open or create that made its file and could not make it durable
(`take_back_made`), and a delete; the open of a server, a router's
directory, the shell, `mcp --file` or an app
failing as it makes its file; and a node's start sweeping a side file beside
a name no lock file is beside -- which no holder of this protocol leaves, the
lock file made before the side file -- under the lock it makes to look.

## Prepared blocks

**A block's documents are built beside the readers** (`engine/prepared.rs`,
`Database::prepare`). A block holds the write lock from its first write to
its record, and a block of 1 000 single puts held it 0.45 ms p50 on this
Mac, 1.3 at p99, every reader waiting. Sampled (`sample`, 1 kHz), the time
under the lock was the schema copied whole for each statement (17%), each
document built from its pairs and parameters and each value made its field's
type (20%), its payload encoded with every value copied first (12%), the
document freed once written (10%), the collection looked up by name five
times a statement (8%), each frame made in a `Vec` of its own and copied
twice (6%), the record and the handovers (6%). Natively the schema is an
`Arc` (`SchemaCell`, a plain value in the browser, its module 80 bytes
smaller raw and 95 larger brotli, the layout's noise), each value encoded
where it lies (`encode_doc_into`), the frame written once into the block's
frames and copied from there into the segment (`Store::append_onto`), the
hooks borrowed and the collection looked up once -- which took a lone put in
memory from 599-618 to 412-431 ns, 687-691 to 482 under `@hash`, a `del`
705-714 to 617-626 (`make ttl-bench`'s `writes`, in turns), and a writer
with no fsync from 1.47-1.49M to 1.78-1.91M a second. Then `prepare`, under the
read lock, builds and encodes the documents of every `put` among a block's
statements into one buffer for the block -- buffers of its own a statement
were three allocations each, a quarter of what they saved -- and the block
takes them (`execute_prepared`; `execute_ready` for a `/batch` run a
statement at a time, `fennec_http::held::prepared`) where its collection
holds the very schema they were built against: the preparation holds the
`Arc`, so any change copies it and `Arc::ptr_eq` fails, and the `put` builds
its own as it always did. Everything the database decides -- the id, an
insert over a held id, `@unique`, `if absent`, the hooks, the indexes, the
record -- is decided under the lock as before, so the file is the same byte
for byte (`tests/prepared.rs`, against twins built under the lock). A hook
that may change a document (`Hook::rewrites`, true unless it says not;
`Check` and the mirror's `Guard` judge only) has its payload encoded after
it. The documents written are freed after the lock, with the preparation. A
preparation a panic left half way is let go of as the next statement starts
(`disarm`): taken, a block that came after it wrote another's documents. A
server prepares a `/batch` or a `/query` whose `put`s write `PREPARE_AT`
(16) documents or more: fewer spend more on the read lock and the buffers
than they take off. The lock is held 0.14-0.15 ms p50 for the block,
0.38-0.39 at p99 and 0.44-0.50 at most over 10 000 blocks, against
0.31-0.35, 0.59-0.73 and 4.6-50 built under it with the rest of the change; a writer
alone lands 1.6% fewer blocks prepared than built under the lock (the read
lock, the buffers, the documents cold again), and a fifth more than on
main. A REST insert prepares too (`early_put`): its body is read with no
lock held, against its collection's schema `Arc` taken under the read
lock, its documents built under a second where that `Arc` is still the
collection's, and the write lock takes both where the collection holds
that very schema (`Early::holds`), routing the body again under it
otherwise -- a field added, the collection made again, a vector field
made json are read and built again (fennec-http's
`a_rest_insert_whose_schema_moved_before_the_lock_is_read_again`, which
fails with the check taken out). Under the write lock a body of 1 000
rows was read, checked and built: a reader by id beside such inserts back
to back waited out holds of 0.40-0.47 ms p50 and 0.62-0.78 at p99 for rows
of a text and an int, 0.07-0.08 and 0.30-0.34 now, and of 3.25-3.73 and
4.35-5.49 ms for rows with a 128-dim vector, 0.18-0.21 and 1.26-1.74 now,
the writer as fast (`make concurrency-bench ARGS=rest`, in turns), and
`make load-bench`'s REST arrays went in at 212-221k rows a second against
216-217k, for 5.3 KB of `fennec-server`'s code. A body under `EARLY_AT`
(1 KB) with fewer `{` than 16 is read under the lock as before: read
first, a read lock, the schema's count and a look-up more took a row 1.11
-> 1.14-1.16 us in process. A token whose
rules read another collection is bound under the write lock, so its
insert routes there. The native library prepares a text's `put`s as well
(`fennec_abi::execute_ready`): the lists a json field keeps are read first
(`exact_noting`, which notes whether it read anything anew -- returned
beside the error, the `bool` grew the browser module's `fennec_query` 48
bytes), again under the write lock only where a write landed meanwhile,
and the preparation is let go of where that read anything anew. An app's
read by id beside texts of 1 000 128-dim rows waited 0.24-0.40 ms p50
against 0.81-1.07, read 209-275k times a second against 108-143k (`make
ffi-bench`'s `beside`), the p99 3.2-7.0 ms either way: the native library
wrote its buffer under the lock as it filled, and writes it behind the lock
now (below). A lone buffered put is what
it was (1.96 us p50 against 1.94, the mean 2.25 either way, `ffi_bench put`
in turns), and the library's code 6.5 KB more. The shell has nothing
reading beside it and builds under its lock. Rejected: a pin
taken as each block starts, for the readers to read the database as it
stood -- it copies the id index, 12 bytes a row, 0.25-0.37 ms over a
million rows, as long as the block and growing with the collection, and a
read an index answers would still wait; a copy-on-write id index in chunks
to make that pin cheap, a pointer more on every read by id; the whole block
run beside the readers, applied under the lock as a list of effects -- a
read in a block sees the block's writes, a `set` reads the row it writes,
`require` and `@unique` count under the single writer, so every read path
would have consulted an overlay of the block's writes; readers handed the
block's undo log to read the rows as they were, which reads by id alone
could use.

## Pinned reads

**A long read is pinned, and read with no lock held** (`engine/pinned.rs`,
`Database::pin`). Under the read lock a write waited for every read, so a
long one held them all: a ledger's reconciliation (a read-only `/batch`
of three aggregates over a million entries, 140-200 ms) held transfers up
to 187-512 ms, 36 past 50 ms in ten seconds (`make recon-bench`), and an
aggregate of 50 000 groups over a million events four writers' puts --
and every read by id behind a waiting one -- for its 0.8 s (`make
concurrency-bench ARGS=long`). `pin`, under the read lock, takes what a read
of the documents alone needs into a `Database` of its own: each
collection's schema and its store as `Store::pinned` takes it -- the
segments and the mapped file shared, the id index copied, 12 bytes a row,
the stretches left out (an image's, which a read never writes) -- and the
read runs on that with no lock held, the database as it stood at the pin.
Nothing a write changes in place is shared: an append to a segment the pin
holds copies it first (`Arc::make_mut`, 8 MB at most, once a pin), a
handover or a compact lets go of its own hold only, and a checkpoint or a
compact renames its file over the one the pin maps, which the mapping
keeps. The pin took 0.26 to 0.87 ms over a million rows, and the read as
long as it took under the lock (151.9 ms against 151.4, 664 against
668); the writes beside it waited at most 2.5-10.8 ms, what they wait
beside no long read (handovers, the segment's copy), against 118-854 ms,
and the reconciliation's transfers 5.4-29 ms and none past 50 in three
runs of four. The fourth met a 385 ms stall, of the kind both servers met
in the bench's first round, which runs no reconciliation (118-223 ms):
the journal's `@unique` index growing its table whole as it passed 1.8
million entries, and `--warm` building an index the bench's warm-up had
not read as the round began (both below). With those gone, three runs:
1.9-10.4 ms, none past 50. The indexes are
not taken: a hash index's map, an ordered index's chunks, a text index's
postings change in place, and a copy under the lock costs what the read
spares -- a shared one, copied by the first write to touch it, would have
that write wait instead, a ledger's `@unique` over its entries a million
keys -- while a read an index answers is short anyway: a `lookup` among
them, whose levels keep a key's answer once working it out tested more than
64 children, however many rows share the key, and test a smaller key's
again a row ([lookup-and-aggregates.md](lookup-and-aggregates.md#lookup)),
costs its buckets and its rows and not their product, which a level that
tested them once a row was, under the lock. So `pin` declines a read an index would answer --
an equality or `in` over a `@hash` field, a range or a one-key `order`
over a `@sorted` one, a facet the buckets or the ranges count, an inner
`get` on a hashed field, `expired()`, `match`, `near`, `lookup` -- and one
reading fewer than `PIN_AT` (10 000) rows by its shape (a page with no
`order`, a read by id, a `count` of everything, a statement alone let go
before its filter is walked), which run under the lock as before; every
index of a pinned collection is there by name and refuses (`PINNED_OUT`),
so a read let through by mistake is answered `None` by `Pinned` and run
again under the lock, the whole batch, never planned without the index
(`a_read_that_reaches_for_an_index_is_answered_none`). Readers taking the
lock in slices were not an option: a slice's end lets a write change the
answer. Copy-on-write indexes and a chunked id index would make the pin
O(chunks) and let an index read be pinned, for a pointer more on every
lookup and a copy of a chunk on the first write to each a pin holds; the
pin's copy is a hundredth of the scan it spares, so it stays the flat
copy. A database's pins hold `PIN_BUDGET` (256 MB) of id indexes at most,
past which a read runs under the lock. The server pins a lone read
(`/query`, its JSON path too) and a read-only `/batch`, and asks every
read: a short one declined costs 25 to 40 ns, a read by id 573 in process
and 17 to 24 us over HTTP (`make requests-bench` the same in turns); `tests/pinned.rs`
holds every pinned answer to the lock's at the pin, past deletes, updates
of indexed fields, an alter, a drop, a compact under the lock and beside,
a checkpoint, a handover a write, and three writers and a compactor
beside three readers. A call of a named statement whose body reads is
pinned as its body is, judged once (`pin_call`, `Pinned::read_call`), the
pin holding the table of statements as it stood, which a definition never
changes in place; its rows are bounded on its own thread, never in the
database the pin and the readers beside it share
([named-statements.md](named-statements.md#calls)). The browser module has
one thread and none of it: not a byte of it changed.

A digest is pinned as an image is (`Database::pin_digest`,
`Pinned::digest`): every collection's id index copied under the read lock,
0.09-0.10 ms for 100 000 rows, and every document walked with no lock
held, 92-97 ms of them at 560 bytes a row
([replication.md](replication.md#a-state-digest)). Never declined, nor held
to `PIN_BUDGET`: what it would decline to is the walk under the lock, every
writer waiting it out. A server takes the lock for the pin alone
(`fennec_http::digest::json`); `tests/digests.rs` asks the route while a
reader holds the lock, which a digest taken under the write lock never
answers.

A stream's seed is pinned too (`sse::seed`), and read on the pin a page at
a time, the pin held until its last part is sent
([http.md](http.md#seeds-in-parts)); a seed the lock answers past a page
pins the rows of the ids it read there (`Database::pin_rows`) and is read
so too. Read under the lock, the seed
of a large shape held every writer for its scan and encoding: single
writes at 1 000 a second beside a subscriber seeded over and over from a
million rows, 57 MB of JSON a seed (`make seed-bench`, writes timed from
when each was due, each stream kept through its first look and 100 ms
after, three turns against the build before, the load under 2.5) took
212-231 ms at p99 and 242-261 at most, half of them past 50 ms, against
0.55-0.59 ms alone. The seed's `get` is pinned under the lock
its rules are bound under -- a scoped token's lists answered there, and
the shape's own inner `get`s left in the statement `pin` judges, which
walks them as it walks a query's, and answered on the pin
(`Pinned::answer_subqueries`), so the scope and the lists the first look
judges its changes by are the pin's moment, and an inner `get` scanning
a million rows holds no writer for its scan -- its rows masked through the pin's schemas and
`Seen` told of them after, and the seed names the pin's change: the
stream's first look reads the changes after it, so a write landing during
the read is in no seed and in the next change, once
(`a_write_made_while_a_seed_is_read_lands_and_follows_it`, which a seed
taking the lock again fails at its write). Pinned, the same writes took
0.72-0.80 ms at p99 and 3.5-5.0 at most, the first look after each seed
-- every write made during it read under the lock -- included, none past
50, and a seed 260-267 ms at its median, as under the lock (256-273). The
first measure closed each stream at its seed's last byte, before that
look: 0.80-0.83 ms at p99 then. The writes beside a long
seed are what the change ring must hold: one client's single writes back
to back, 46 000 a second, passed its 4 096 marks in under a tenth of a
second, and the stream, behind the horizon at its first look, was seeded
again -- pinned again, as long as the writes outran it; read again under
the lock where the ring had passed its change, a seed took 1.66 s against
0.59 under the lock alone (one run, before the hold). So under the same lock the ring
is held back to the seed's change (`ChangeLog::hold`,
`Database::hold_changes`): while a hold names a change, the mark of a write
after it is not dropped, the ring growing past its capacity to `HELD_TIMES`
(64) it, 6 MB at the default and `HELD_MOST` (24 MB) at most, and the
hold goes at the stream's first look, the next write dropping what is past
the capacity and giving the room back. A write into a ring with room asks
nothing more; one into a full ring reads an atomic. Past the bound the
seed is read again under the lock rather than sent
(`a_seed_the_ring_overran_is_read_again_under_the_lock`). The hold goes at
the first look, not with the stream: kept to the stream's end, an idle
stream held the ring at its bound for as long as it stayed open
(`a_stream_lets_the_ring_go_at_its_first_look`). An image adopted while
the seed is read (`Database::adopt`, a replica taking its primary's
image) replaced what the pin reads, and may land on the pin's very
change, where neither the ring nor the counter shows it: the seed holds
`Database::adoptions` after its read to the count at the pin and is read
again under the lock where it moved, and every look of a stream holds it
to the count its seed was at, reseeding where it moved -- a hole streams
had before their seeds were pinned, an image adopted at the cursor's
change (`an_image_adopted_while_a_seed_is_read_is_read_again`,
`an_image_adopted_at_a_streams_change_reseeds_it`). A stream resumed at
its cursor, sent no seed, is held to the count read under the lock that
judged its `since` (`sse::Opened::open`): read again as it started, under a
lock of its own, an image adopted between the two at the cursor's change
was taken for one it had been sent, and the rows it replaced never told
(`an_image_adopted_as_a_resumed_stream_starts_seeds_it_again`). Back to back,
the writes then went on beside the seeds at 46 500-49 300 a second, the
longest 12-29 ms, against 4 600-10 100 and 550-1 284 ms under the lock, and
a seed took 716-863 ms at its median against 531-1 346: it shares the cores
with eight times the writes. A shape an index answers, or one of fewer than `PIN_AT` rows, is
read under the lock as before. A look whose inner `get`s or rules reading
another collection are due again (`sse::look`) answers the lists first,
where a query of them would be: under the lock the rules bound, the ids
written since the stream's cursor read (`Database::written_after`), what
the inner `get`s read pinned with only those rows of the stream's
collection beside them (`Database::pin_lists`, `Store::pinned_rows`),
and the ring held back to that change till the next look; on the pin the
lists answered and the rows judged as they stood
(`Pinned::changes_held`). The shape runs again only where the lists
moved (`enter_and_leave`), under a lock where they still hold
(`sse::Kept`), pinned as a query of it would be. Pinned whole with the
shape, a due look copied the id index of a million rows under the lock
at every write to ten notes it read, moved or not: 0.84-1.16 ms of the
process's CPU a write beside one stream, where answering the ten first
takes 0.09-0.11, the write's own 0.06 among it
([fennecql.md](fennecql.md#inner-gets)). Where a pin declines,
or reached for an index, all of it runs under the lock, as a query's
does. The
browser module's code is the same to the byte: the hold is native, and its
`record` drops a mark as it did.

## Blocks

**Every write is a block, and a block is one record.** `execute_with` runs a
write as a block of one (`Database::execute_block` runs several, `begin`,
`commit` and `rollback` hold one open): `wal` and `note` hold its frames and
ids back (`Block`), and `commit` appends them as one record -- within one
collection a data record of as many frames, which a binary from before
blocks reads, across collections a `REC_BLOCK` (kind 9) of one data record a
write -- and only then notes them, so a crash, a replica and a subscriber
see all of it or none. A block that fails is undone in memory: each id it
wrote is pointed back to where its record was (`Store::point`) and
`Store::rewind` cuts each store back to its `Mark`, the documents it wrote
are unindexed and the versions before them indexed again, and the ids it
handed out are handed out again. A record is numbered by its last write, `writes_in` counts them, and
whatever counts records -- the replication feed, the archive,
`apply_records` -- counts that way; a restore to a change inside a block
stops before it. A compact cannot be undone, so it is refused in a block
(`Statement::fits_block`), and a `/batch` holding one runs each statement
on its own. A schema change is undone as a write is: the
block's log (`Undo`) holds a collection made, which goes, a collection
dropped -- kept whole until the block lands, then let go -- which comes
back where it stood, and an index built, which goes. It lands inside the
block's record (kind 9) as the record it is on its own, and a lone one as
that record alone, so only a block mixing one with other writes is new to
a binary from before 0.1.5, which refuses it as corrupt. Undone in one pass
the last write first, the collection a write is of is looked up by id, not
kept: a drop and a create of the same name in one block are two
collections. It cost the browser module 3.0 KB, 0.6 KB brotli, the
removal of an index from each of the five maps most of it; draining the
log rather than popping it was 0.5 KB more. A `/batch`, a keyed write
and the browser module's `run` of several are one block. A block is put back a write at
a time, the last first, each the inverse of what it did: 3.0 ms for 50 000
writes, where finding each id's first write by searching took 402 ms, and
a sort was 4.6 KB of the browser module. The buffers are kept from one block to the next (`Block::cleared`),
the record's header written into room left before the frames: allocated
anew they took a lone `put` from 832 to 985 ns; kept, a put cost 841
against the 829 before blocks, a `del` 648 against 634.

**A panic mid-write leaves the database as a failed write does.**
`fennec-server` unwinds a connection's panic alone, and takes a lock it
poisoned as it stands (`fennec_http::held`), so whatever the panic left is
what every later request meets. It left two things. `put` and `set` took
the registry out of the database, so that the rows' functions could be
called while `&mut self` wrote them, and put it back after the statement:
a panic in a hook or a function -- a scoped token's `Check`, a quota's, a
`where` calling one -- skipped the put-back, and every later write on the
server or tenant met an empty registry, no `Check`, no function. And the
block it ran in stayed open, half its writes in memory: the next reader
took them as landed, and the next lone statement ran in it
(`execute_with` runs a statement in a block it finds open), its own writes
never landing either. Now the registry is lent (`Lent`), given back on a
return and by the loan's drop where a panic unwinds first; `execute_with`,
`execute_block` and `commit` (`whole`) put back the block a panic finds
open, whoever opened it -- the panic unwinds through its opener too, which
never commits it -- and let go of the rows it woke; a block `commit` took
out to land is held by `Unlanded` for a panic in a check the server
plugged in (the fence, a quota) up to the sink call. The fail point is the
sink call, not the append: from it (`Database::handing`, which marks
`landing`) through the record's notes for the handover, the block's notes
on the feed, the watcher and the handover to the block's end, a panic
stops writes as a storage error does (`Database::fail`, from `unwound`)
and leaves the block's writes in memory. The file may hold the record,
part of it or none, and until the notes loop ends the counter is behind
it: put back there, as the first cut of this did for a panic past the
sink's write, the next block was numbered from the counter and took the
change numbers the record in the file held already -- a replica sent two
records under one number, a reopen counting one of them. Failed, nothing
lands before the file is opened again and counted. A block the server
opened and left between statements -- a keyed write's, a REST write's, an
MCP call's -- is put back by `held::Writing` as the write lock drops,
before anyone else takes it; the native library takes its write lock
through the same guard (`fennec_abi::held`), for `run_text`'s block and a
sync's `remake`, whose panic between statements is caught at the C
boundary. `internally` gives its flag back on a panic as `unbound` does.
`tests/unwinding.rs`, `engine/unwinding.rs` (a panic at each point of a
landing, before the sink call, at it, at the record's notes, in the notes
loop and at the block's end, each file opened again), `access.rs`'s
`a_panicking_write_leaves_the_rules_in_force` and both `held.rs`'s tests
hold it: before, the scoped token's write after another connection's panic
landed (201) where its policy refuses it (403).

Each guard is forgotten on the way out, so its drop runs on an unwind
alone: a lone `put` measured 349 ns against main's 357, a `set` 565
against 570, a scan calling `lower()` a row the same 144 ns. The browser
module aborts on a panic, so a guard's drop is no code there; the module
grew 97 bytes (30 gzipped), the record's checks moved into `land`, and
24 more (6) for the `landing` mark, set and cleared around the sink call.
Rejected: the registry shared (`Arc`), never taken out, 0.2 KB of the
module for derefs it has no use for; given back as a drop on every path
rather than a swap, 0.1 KB; `catch_unwind` around each write, 0.4 KB as
`unbound`'s was; the database failed on any panic, which would let one
connection's panic stop every write until a restart; and a poisoned lock
put right by the next to take it, which a reader taking it first would
read past.

**A write records what undoes it before it changes anything, and a panic
part way puts it back whole.** The block's log is what a put-back reads, so
each write writes its entry (`Block::remember`: the collection's mark, once
a block, and where the id's record was) before it changes anything that
entry puts back. A `put` remembers each document as its id is decided --
before the hooks, which may panic, so an id handed out is handed out again
with the mark, and before the row it writes over leaves the indexes -- and
forgets the entry again where the document is passed over: kept, an `if
absent` passing over many rows left one each. A refusal -- a hook's,
`@unique`'s -- keeps its entry, which puts back nothing: it ends the
statement, whose block is put back. A hook may change a document's fields,
never its id (`Hook::before_write`): the entry holds the id the write was
handed, and a write whose id a hook changed is refused (`Error::Plugin`,
`ask_hooks`, a comparison a hook), a `set`'s too, in a native build: the
browser module registers no hook -- `fennec-wasm` installs no plugin, and
a page reaches none -- and leaves the check and its words out, 305 bytes
of it. Followed, as it was, a
`put`'s frame went into the store under the hook's id while its block
put back the other, so that row read `Corrupt` past the store's mark till
the next open, and a `set` put its row into the indexes under the hook's
id (`tests/blocks.rs`, `a_hook_changing_a_documents_id_is_refused`). Then
the row written over leaves the indexes whose field changes (`unindex_doc`), the
frame is appended, the document goes into the scalar indexes
(`index_scalar`), and after the statement's documents their vectors go into
the graph in a batch or are left waiting (`index_written`), the batch
linked first where a document writes over a row it holds or lets one go
past its time ([writes.md](writes.md#insert-and-put)). A `set` -- an
upsert's too -- reads its row, asks the hooks and `@unique`, remembers,
then the same: the row out, the frame, the document in, its vector first
(`index_doc`). A `del` -- a sweep's, a `put`'s over an expired row --
remembers as it reads the row, before the hooks, its entry putting back
nothing where a refusal ends the statement: no second look at the row is
paid for it. Up to this, `put` and `set` appended, indexed, then remembered,
and `del` took the row out of the indexes and appended before it did:
a panic in `index_scalar` -- the sorted words', in #501's report -- left
the block holding neither the mark nor the document, so the put-back undid
nothing. The row stayed in memory, read by `get` and in its `@hash`
bucket, in no record and gone at the next open, the counter not moved and
the `@text` index never holding it, and every later write panicking the
same way left another; a panic taking the row written over out of the
indexes left those of its entries already taken out, out. The put-back is
by difference -- the document out of the indexes its field changed in, the
version before back into those -- which holds only for a write that ended.
So while a panic unwinds (`std::thread::panicking()`, in a build whose
panics unwind: the browser module aborts on one and holds none of it),
the block's last write is put back whole (`Collection::put_back_torn`): the
row the store held at the panic -- the one written over where the frame
was not yet appended -- taken out of every index, the row before it too,
then that row put back in. Each removal passes over an entry that is not
there: a bucket's, the ordered chunks', the text index's `drop_doc` and
its lengths, the graph's `remove` did already; the sparse index's count of
documents fell by one at every removal, held or not, and falls now only
where a list held the document, which is counted as the first of its lists
takes it in -- in a build whose panics unwind alone (`sparse::TORN`): no
other removal meets a document a list does not hold, so the browser module
counts as it did. The writes before it in the block ended, and are put back by
difference as before. The sorted words are let go of first, sorted again
by the next loose `match` ([text.md](text.md#fuzzy-and-prefix)): #501's
panic left a chunk holding no word, and the put-back of the block's
earlier writes, taking their words out of the copy, read that chunk and
panicked again. A second panic while one unwinds aborts the process, the
server's too, whose profile unwinds: accepted, as Rust gives no other
choice, and made rare -- what the put-back reads, it reads in a shape no
panic between two entries leaves unreadable. An index's own structure a
panic leaves inconsistent inside one of its operations -- a shard of the
text table resizing, a bucket's run splitting -- is put back as far as its
removal can read it. In the graph, a node placed or taken off the waiting
and not yet linked is a tombstone after the put-back, linked by nothing and
measured by no search, `link_pending` passing over a waiting one; the
row's vector is placed again, as an id written twice in a block is.
`sweep` opens its block under `whole` now, as a statement does: a panic in
it was put back only by the server's `held::Writing`. `engine/unwinding.rs`'s
`a_panic_anywhere_in_a_write_puts_its_block_back_whole` panics at 28 points
-- as each index takes the row in or out (`@unique` with `@text` beside it,
`@hash`, `@sorted`, `@ttl`, `@text`, the graph, `@inverted`, `@geo`, one
over two fields), part way into the text index's terms, its sorted words
(leaving #501's empty chunk) and the sparse index's dimensions, and as the
graph places a vector, leaves one waiting and links the waiting -- in an
insert, a `put` over a row, a `set`, a `del` and an upsert, each alone and
after a write that went well in a block: the rows, every index's entries
and the answers each gives, the next id, the counter, the feed and the file
opened again are what they were before the block, each index's entries
those an open builds, and the write is taken again. On main 170 of its 280
cases failed and the sorted words' aborted the test binary; remembered
first but put back by difference, the 76 a panic stopped as the row
written over left the indexes failed, and the words' aborted. A write
pays nothing for it: the entry is the one it made before, made sooner, and
`set` and `del` take the store's mark only where a block is open. Counted
in process over a database in a file -- `insert`, `set` by id and `del` by
id, 50 000 each into a collection under `@unique`, `@hash`, `@sorted` and
`@text`, a run the median of nine rounds and its loop's instructions an op
(`proc_pid_rusage`, `MallocNanoZone=0`), main's build and this one's in
turns, seven pairs, each run started under a 1-minute load of 6, which
stood at 3.8-5.4 throughout: `insert` 22 257.7 instructions an op against
22 382.4 (-0.56%), `set` by id 44 416.5 against 44 434.3 (-0.04%), `del`
by id 359 994.0 against 360 100.9 (-0.03%), every pair of each lower; the
time 1 581 ns against 1 606, 3 137 against 3 175 and 42.0 us against 42.5
(a `del` here is its text index's lists, every row sharing their words).
The browser module, which aborts on a panic and holds no put-back, grew
211 bytes (gzip and brotli within their noise): 198 the entry made before
the hooks and forgotten where a document is passed over (`execute_inner`
+194, the two `remember`s -20, `set_row` and `erase` +24), and 13
`ask_hooks`, the one loop of the hooks a `put` and a `set` share, without
the id's check: with it, and its refusal's words, the module took 305
bytes more. The sparse index's count is kept by what its lists held only
where panics unwind (`sparse::TORN`), which in the module took 52 bytes
more; `fennec-server` 1.6 KB of code, the put-back of a write a panic
stopped.
Rejected: the collection's derived indexes let go of on a panic, rebuilt
from the rows by the next read -- whole whatever the panic left inside an
index, but a text index of a million rows is rebuilt at 16 us a row by the
next `match`, a `@unique` one under the next write's lock, and #501's
panic, met by every write bringing a word new to the field, would have
rebuilt them for each; how far a write got kept as it goes, an instruction
or more an index on every write for the put-back of a panic alone; and
every write of the block put back whole, each re-linking its vector.

**A replica's records land as blocks do.** `Database::apply` opened no
block: a record's frames went into the stores and their indexes one by
one, the record went to the sink, and its vectors waited in a batch going
on over the records after it, linked as it ended. So #505 left it out: a
panic in a record's upkeep of the indexes -- #501's, in the sorted words
-- left part of the record in memory, the row in the store and in some of
its indexes, in no record and the counter not moved, and the replica
answered every read from it until the next open; so did a record refused
part way, a block's write to a collection the replica does not hold, its
writes before the refusal left in. Now each frame is remembered before it
changes anything, as a write is (`Block::remember_frame`: the store's
mark and where the id's record was, the row read from there), and each
schema change as the write path's is: a collection made or dropped (`Undo::Created`,
`Undo::Dropped`, kept until the record lands), its fields changed
(`Undo::Altered`), a statement record's table and mark
(`keep_statement`), and an index record (`Undo::Reindexed`, native alone:
the schema before and the indexes it built taken off -- or, where it
builds every index again, those it let go of put back whole). A record
lands once it is whole in memory, its vectors linked, as a block's are
before its record is written (`land_applied`): one whose vectors wait in
the batch waits with them, and lands with the records before it as the
batch is linked, each handed to the sink in turn (`handing`) and its
writes noted -- linked a record at a time, a stream of single `put`s
would lose the batch's candidates found on every core. An error puts back
every record not landed; a panic before a record's sink call does too, the
last write whole (`put_back_torn`, `apply_unwound` under `unwinding`, as
`whole` is a block's). The records landed before stay. An error's
put-back asks for the last write whole too, though none is torn today:
`torn` reaches only the last entry, and acts on a frame's alone, which is
read whole before its entry with nothing after it that can fail, and a
schema change's entry puts back all it built whatever `torn` says. It is
kept so that a step that can fail, added after a frame's entry, puts its
row back whole rather than index it twice, at the cost of an error's
put-back alone (its last frame taken out of every index and put in
again). As #512 first had it, its reason was an error part way into a
schema change's indexes, which `torn` never reached.

Each record's entries are a stretch of the log of their own, its stores
marked anew before its first write to each (`Applied`, a store marked
more than once taken back to each mark, the latest first), so that the
records from any one on are put back alone. The sink's refusal of a
record puts back it and every record after it, and stops writes, as a
primary's refused block is put back; from a record's sink call through
its notes a panic fails the database, that record whole in memory and the
file holding it or not, as a block landing does, and the records after
it, which never reached the sink, are put back (`Handing`, a guard that
drops on the refusal's return and the panic's unwind). As #512 was first
written the whole log was let go of there, and the records after the one
refused, or in the sink's hands -- up to a batch of them, their vectors
waiting together -- stayed in memory, in no record and on no feed, served
by the failed replica until it was opened again. A record landed is the
replica's like any other: a panic before the next one's sink call puts
back that one and those after it, and the replica goes on, failing
nothing (`landing` is let go of as each record's notes end). The watcher
is told of the records landed however `apply` ends (`Waking`, a guard
that drops as it returns and on the unwind, once the records not landed
are put back): told as it returned alone, a panic after a record landed
-- before the next one's sink call, in a later batch's linking -- woke no
one for the records landed before it, noted and counted, and a reader
waiting on the replica for one of them (`Fennec-After`, a subscriber)
waited on, the next `apply` beginning past them. Still once an `apply`:
a record's cost is the same.

A frame is read whole before it changes anything -- the row it writes
over from where the store holds it, its own from its payload, its op a
put or a del -- so one that does not read is refused with nothing of it
made, its record put back by the log. Read from the store once the frame
was in, a payload that did not read was refused with the row it wrote
over still in its indexes, which the put-back indexed again, its words
counted twice in the text indexes; an op of neither was taken, the row
taken out of its indexes and the store still holding it. Decoded from
the frame, the row is no longer looked up in the store a second time.

An index record that builds every index again (`Reindexed`'s `kept`)
holds the collection's indexes, its HNSW graphs among them, until it
lands, while it builds them all anew: its peak is about twice the
collection's indexes. Only an older primary writes such a record -- every
index record a primary writes now adds an index, or drops one over several
fields, which a replica builds or lets go of alone -- so they are kept
whole to put back rather than built a third time where it does not land.

The log is the
spare block's -- its marks, entries and notes, which the next block's
`begin` takes and clears, and no block opens while a replica applies
(`apply` refuses to run in one) -- read by the block's put-back
(`rewind`). A `Block` of its own, taken from the spare and given back for
every `apply` a follower makes, moved hundreds of bytes a record for
buffers `apply` never fills, and its notes would have waited for a
commit; a log of the database's own, a field beside the spare, was 57
bytes of the browser module, which links no `apply`.

Chosen over failing the database at a panic in `apply`, which is simpler:
a failed database refuses writes but answers reads from memory
(`Database::failure`: what every client was told so far), so a replica
failed holding half a record would serve it until reopened, and refusing
its reads too would be a rule of its own beside a storage error's. And a
follower recovers from a write it could not apply already: it connects
again and is sent an image (`force_image`), which a record put back joins.
The follower takes a panic out of `apply` as it takes its error, caught
with the lock held (`Follower::session`): let through, the panic ended
the follower's thread with nothing in the log and the lock poisoned, the
copy taking nothing more, and `halt` -- a promotion's first step -- waited
for that thread for good.

`engine/unwinding.rs`'s `a_panic_anywhere_in_applying_a_record_puts_it_back_whole`
applies an insert, a `put` over a row, a `set`, a `del` and an upsert,
each alone, after the record of a `put` to a second collection whose
vector waits on the batch, in one block record with that `put`, and after
the records of three such `put`s, whose vectors wait together and go into
the graph one after another, with a panic at each point a record reaches
-- each index taking the row in or out, part way into the text index's
terms, its sorted words and the sparse index's dimensions, the graph
placing the first vector of a batch and the second, the first linked (a
batch linked half way), the record whole, the sink call's start -- 580
cases: the rows, every index, the ids, the counter, the feed and the
schemas are as before, the records applied again are the primary's, and
so is the file opened again. On main 404 of them fail (279 of the 405
the test first held).
`a_panic_applying_a_schema_change_puts_it_back_whole` does so for an
index made (part way into its terms), one over two fields made and
dropped, a field added, dropped and renamed, a collection dropped and
made, and an index record building every index again, alone and after a
record waiting on the batch (on main the 4 whose panic falls part way
into the terms fail); `a_panic_landing_an_applied_record_fails_the_replica`
holds each record of each of the four ways in turn to a panic at its sink
call's start, in it, at the handover's note and at its notes: the
records before it landed, it whole in memory and the replica failed --
but at the call's start, which puts it back and fails nothing -- and those
after it put back, the file opened again holding what the sink took (32
cases: 16 failed as #512 was first written, every one on main);
`a_refused_record_is_put_back_with_every_record_after_it` refuses each
record in turn (8 cases, each failing as first written and on main);
`records_making_and_dropping_a_collection_are_put_back_from_any_one_on`
does the same over eight records in one `apply` landing in three groups
-- a `put` to `u` and one to `t`, `x` made with a graph and `@text`, a
block writing `x`, `u` and `x`, a `put` to `u` and one to `x`, `x` dropped
and a `put` to `u` -- each refused, panicking before its sink call and in
it (24 cases): the records before it as they landed, it whole where the
sink had it, a collection made after it taken off and one dropped back,
the replica failed but before the sink call, the log empty, the watcher
told of the records landed, and the rest applied again the primary's
state; `a_panic_after_a_record_landed_wakes_whoever_waits_for_it` the
first of two records landed and the second's panic before its sink call
(it and 14 of the 24 failed without `Waking`);
`a_frame_that_does_not_read_changes_nothing` a payload that is no document
and an op of neither, alone and after a frame that read, and alone `t`'s
graph counting no change: read after the frame went into the store, the
payload's frame was put back as a torn write, the rows and indexes as
before but its row placed in the graph again, so that the rest of the
test failed only with the reading first and `torn` both undone;
`a_record_refused_part_way_is_put_back_whole` a block's write to a
collection the replica does not hold; and `tests/replication.rs`'s
`a_panic_applying_a_write_ends_the_follower_and_never_its_halt` the
follower, whose halt waited 20 s and more without the catch (on main the
copy took the panic as nothing, its thread ended),
and `a_copy_that_could_not_apply_a_write_takes_an_image_and_goes_on` a
copy whose `items2` is not its primary's: the primary's index record on
it is refused after the writes before it, which are put back, and the
copy connects again, takes an image and follows on, the primary's copy.

A record applied pays nothing for it. Counted in process over a database
in a file -- 50 000 lone `put` records of a collection under `@unique`,
`@hash`, `@sorted` and `@text`, applied a record an `apply` and 1 000 an
`apply`, a run the median of nine rounds and its loop's instructions a
record (`proc_pid_rusage`, `MallocNanoZone=0`), main's build and this
one's in turns, seven pairs, each run started under a 1-minute load below
6 (4.7-5.9): a record an `apply` 14 059.7 instructions against 14 632.8
(-3.9%), 1 000 an `apply` 13 139.0 against 13 650.2 (-3.7%), every pair of
each lower; with a 16-dimension `@hnsw` field, 1 000 an `apply` and five
rounds, 715 664 against 715 714, the graph's linking on every core, each
pair within 0.3% either way. A record's own marks, the guard over its
landing and its row read from the frame rather than looked up again in
the store cost nothing there: as first written, measured in another
harness (load 3.2-5.9), a record an `apply` took 13 115.7 against
13 611.2, 1 000 an `apply` 12 375.3 against 12 735.1. The time a record
under that load was main's within its noise (1 062 and 1 011 ns against
1 060 and 1 007); in the two quietest pairs as first written (load
3.2-3.5) 1 074 and 1 096 ns against 1 099 and 1 130 a record an `apply`,
1 011 and 1 030 against 1 060 and 1 034 a thousand. The put-back's
entries alone cost 181 and 299 instructions a record (13 792.1 and
13 034.5, three runs each, the frame made again as before): a frame taken
into the store as the record holds it (`Store::append_frame`), where
`Store::append` made it again in a `Vec` of its own, gives back more, 676
and 659. The browser module links no `apply` and carries none of it --
none of its messages is in the module, `Undo::Reindexed` is native alone,
a statement's put-back behind `statements`, which the module is built
without: 838 714 bytes against main's 838 722 (brotli 286 468 against
286 434). Its data is as first written (838 643), one function inlined
otherwise, 71 bytes longer. `Waking` costs nothing measurable either:
the same kind of harness over three builds (main, the PR before the
guard and with it), each 8 copies under random UUIDs of 7 runs
(`tools/instr/compare.py`), each run started under a 1-minute load below
4 (1.75-3.44), read 13 229.4 instructions a record an `apply` with the
guard against 13 217.7 without (SE 27.6 for the difference) and
12 371.4 against 12 370.1 a thousand an `apply` (SE 20.3), main's
13 727.8 and 12 798.7.

## The model

**A write form or an index kind the engine gains is drawn in
`tests/model.rs`.** It is held to the model and an index to the scan over
its twin, in both builds, and a divergence the model finds is fixed with a
test of its own beside the code's others -- or is the model's, fixed there
-- never by drawing less. Its first runs found two bugs and its first
vector beside `@ttl` and `@unique` a third.

`tests/model/` holds blocks, and every other write, to a model of the
rows, a `BTreeMap` a collection: seeded runs of `put`, `insert`, upserts,
`set` and `del` picking rows with `order` and `limit`, `require` and
`returning`; blocks that land, blocks refused part way and blocks rolled
back; alters, indexes made and dropped, compacts, checkpoints, `@ttl` moved
by `set_clock` and its sweep; reopens, and the file cut at a step's end --
there, zeros after it, the record after it torn or zeroed from inside. Each
answer, every row after each step, each record a step appends, what an open
takes of a cut file and the change counter -- a row a write, a schema
change one, taken back with the file and never reused -- are held to the
model's, and every index's answer to the scan's over a twin field holding
the same values (as `tests/nan.rs` holds them), in the build with every
index and in the one without them (`tests/features.rs`). A divergence
names its seed, its step and what differed, the command that runs it again
as the weekly run builds it -- a release with debug assertions and overflow
checks -- and the steps it shrinks to (`shrink`, halves then single steps,
a statement of a block at a time). `make test` runs 200 seeds of 1 000
steps in each build; `.github/workflows/model.yml` 1 000 seeds of 100 000
in each, a week, seeds no run took before, each named as it starts and as
it ends (`FENNEC_MODEL_PROGRESS=1`), so a job that hangs names its seed.

It is five files, one of 3 796 lines until the simulator
([simulation.md](simulation.md)) needed its draw: `mod.rs` the test, at
`model::the_engine_answers_as_its_model`, the name model.yml runs it by;
`draw.rs` the collections, the statements and their FennecQL, and the
generator; `model.rs` the model; `world.rs` the database over a file in
memory, each step held to the model; `run.rs` a seed's run, its shrink and
its report. `draw.rs` reads fennec-core's public API alone, so that a crate
outside takes it by `#[path]` and draws the same statements. What it draws
against is a `Known`, which the model is: a collection's fields and rows,
the clock, the rows a read sees, how many a filter reaches (a guard's
`require`), and a statement run on a clone (the count a `require` meets,
and a block's next statement drawn against the ones before it). Whether the
build answers `match` or points is asked of the `Known` too, since a `cfg!`
in the file reads the features of the crate compiling it: in the simulator
none of fennec-core's, and rustc's `unexpected_cfgs` besides.
`stands_alone` holds the file to that as the module compiles, a constant
that fails the build where `draw.rs` names `super::`, `crate::`,
`fennec_ql`, `cfg!` or `#[cfg` outside a comment, so no run changes; a
test would have joined the runs `model::` filters. Scanning the 59 KB
costs some 0.37 s of rustc a build of the module (`rustc --emit
metadata` of the check alone: 0.40 s, 0.03 s without it; 470 KB still
under rustc's bound on a constant's evaluation), where comparing each word
at each byte passed that bound. Each file was moved whole from `model.rs`
on a line of its own and the five lines joined before the split cut each
down, so `git log --follow` and `git blame` reach `model.rs`'s history
from any of them. The split changed no run: a digest of each seed's steps
as FennecQL and of every answer the engine was held to was the same before
and after for `make test`'s 200 seeds in each build and for model.yml's
shard 0 of its fifth run (seeds 5 000 to 5 124, 100 000 steps each), and
the 200 with every index, the digest's patch in both, retired 548.5 G and
549.1 G instructions before, 549.7 G and 549.4 G after.

The simulator draws from it (wave 4 of [simulation.md](simulation.md)):
`crates/fennec-sim/src/model.rs` takes `draw.rs` by `#[path]`, and half the
writes of the replication subjects' primary are the model's steps -- its
statements, blocks, `begin` with `commit` or `rollback`, alters, index
changes and sweeps, the world's other steps left to the plan's faults --
while the sync subject's app takes its generator, its documents and its
filters' shapes. A write form the model gains so reaches replication and
the sync with no second list. The collections a run makes moved into
`draw.rs` for it (`collections`, `create`): `groups` names their fields,
and a simulator making its own would have every write naming a field it
lacked refused, unseen. There its `Known` is `Seen`, the model's
collections as the primary holds them at the draw, read rather than
predicted, since the oracle compares two real databases: the schema an
`alter` left them, their rows -- those past their time read apart -- and
the node's clock. Its `land` counts from the rows as they stand, and a
write moves no row on, so a block's later statements are drawn against
the rows before it, and a `require` counted wrong is a refusal, which the
primary meets as any other; a change of a collection moves its schema
on, and a drop or a rename its rows' fields, so the statements after it
name the fields it left. The move draws nothing new in the model's runs: its
collections are the same values, and `make test`'s 200 seeds pass as
before.

Vectors are drawn in every kind of graph: `b`'s four twins, over `f32`s,
int8 codes, bit codes and halves (`vector<3, f16>`), and `t`'s, beside its
`@ttl` and `@unique`. `near` is read through the graph and exactly, to a
limit and over a filter's rows, each answer held to the rows it may answer
-- each scored by its own vector's cosine, the scores the best those rows
have -- and the graph's to the exact one's, to the bit; a limit leaves
ties to either, so there the scores are compared, not the ids. After every
step each graph holds a document for every row holding its vector, as
`Database::stats` counts them, and none other. Now and then a graph run
fills a collection of its own, `z`, in one block: `FENNEC_MODEL_GRAPH`
vectors in a `put` (48 in `make test`, 2 200 in the weekly run, past the
1 024 nodes from which `insert_batch` links in parallel and the 2 048 a bit
index learns its centres from), a second `put` writing some rows again --
one twice -- and some new into the graph the first made, rows deleted,
each graph searched to a limit over most rows, few or all, through the
graph and exactly, and `z` emptied. Over thousands of vectors the graph
may miss a neighbour, so there it is held to the rows and their own
scores, and the exact search to the best scores. A run of 2 200 costs some
1.2 G instructions, so a larger run is drawn as much less often: one in
1 000 steps at 48, one in some 22 000 at 2 200, four or five a weekly
seed, where one in 1 000 took 8 weekly seeds of 10 000 steps from 56.5 G
instructions to 154.1 G.

What it costs (`/usr/bin/time -l`, instructions retired): `make test`'s
200 seeds of 1 000 steps, in the debug build, 423.1 G with every index and
336.5 G without, 88 and 71 s of CPU here, where before the vectors in
every kind of graph, the reads over them, the graph runs, the documents
of a `put` meeting each other and the graphs' counts they took 321.9 G
and 298.6 G, 65 and 63 s. On CI it was not within a minute everywhere.
The test prints no time, so its own is read from a job's log two ways:
libtest starts its tests in the order of their names, one as another
ends, and says when one has run a minute, and the two readings agree to
0.1 s in the 28 logs holding both. Over main's last 12 green merge groups
and 4 green scheduled runs (2026-11-28 to 12-03), with every index --
its binary's other tests running beside it on the same vCPUs -- it took
31 to 71 s on `ubuntu-latest`'s four, past a minute in 7 of the 16, each
a run whose whole binary took 240 to 262 s where the others' took 122 to
198: the runner's speed that run, not the seeds, which are every run's;
29 to 52 s on `ubuntu-24.04-arm`; 33 to 62 s on `macos-latest`'s three,
past a minute once. Without the indexes, its binary's 23 other tests
done in their first two seconds, 13 to 31 s, 12 to 21 s and 14 to 27 s.
The jobs that run `cargo test` themselves, the build with every index
alone: `windows (core)` 32 to 87 s, 7 of 16 past a minute, its arm
runner 29 to 51 s, and macOS under Rosetta 50 to 89 s, 13 of 15 past
one. One run of each macOS job drew a machine of five threads or more,
where the order gives only a least time (18 s, and 9 s without the
indexes; 27 s under Rosetta) and no notice came. Nothing held the test
to a time: a minute was where libtest said so, no step's bound. In the
weekly run's build one seed of 100 000 steps
takes 78.1 G and 7.8 s of CPU here, where it took 63.1 G and 6.7 s: a
job's 125 seeds, some 31 a thread, are four minutes of this machine's
CPU a thread, ten to twenty on a runner's slower vCPUs with the build, of
the 180 a job may take.

Now it is held to a minute (the 1.0 plan's T8), and runs alone for it, a
binary of its own (`tests/model/main.rs`, a `[[test]]` of Cargo.toml's)
where `tests/all.rs` held it among the crate's other tests: there its
threads shared the runner with theirs, and its time was the runner's that
run as much as its own -- the 71 s above beside a binary that took 240 to
262 s whole. In `docker run --cpus=3` beside three busy loops (the
conventions' GitHub runner) the binary took 528.7 s whole and the model
104.8 s of it, where alone it took 62.4 to 63.4 s; now the binary takes
458.2 s and the model after it 53.1 s, 511.3 s the two, and the model
alone 52.4 to 52.9 s. Without the indexes it stays in `tests/features.rs`,
whose other tests are done in their first two seconds. A run that passes
appends a line to the file `FENNEC_MODEL_TIMES` names -- its build, seeds,
steps, threads and seconds -- and CI's test job names one for `make test`:
the step after puts each run in the job's summary, warns where one took
past three quarters of a minute, and fails where either build's 200 seeds
of 1 000 steps wrote no time or took a minute or more. The test job is
one the merge queue requires on each of its three runners,
`ubuntu-latest`, `ubuntu-24.04-arm` and `macos-latest`, so a run of a
minute there drops a merge group. That is a bound from above on a time,
which [conventions.md](conventions.md#the-clock) keeps for a time that is
the property, as this one is the plan's, with seconds to spare. The
step's first runs (15 December) took 35.54 s on `ubuntu-latest` and 23.19
s on its arm runner, and 25.07 and 16.28 s without the indexes, where
before, alone in all but name, the build without them took 13 to 31 s on
`ubuntu-latest`, 12 to 21 s on its arm runner and 14 to 27 s on macOS
(above); `windows (core)`, which holds no time, ran the binary in 34 s.
Beside three busy loops on three CPUs, the harshest setting the
conventions measure in, it is 52.4 to 52.9 s, and 39.7 to 39.8 s without
the indexes (49.0 s before): seven seconds to spare where the runners
give twenty-four or more, which is why a run past 45 s is a warning, a
runner come that close shown before one fails a landing.

It was made cheaper too, drawing what it drew: a digest of each seed's
steps as FennecQL, and so of the model each step was drawn against, was
the same before and after for `make test`'s 200 seeds in each build. The
state check after every step built each row's values, each cloned out of
the model's row, to hold the engine's `get` to them, and parsed its five
reads again: `rows_are` now holds the engine's rows where the model keeps
them, reading a row beside the fields in the order of their names in one
pass -- searching the row for each field cost what building the values had
-- and builds them only to tell a divergence, as `held_as` told it; each
way of breaking the engine's answer, a value, an id, a row too many or too
few, a column, the order, still diverges as `state`, the `expired()`
read's too. The reads are parsed once a world: their texts hold no vector,
so no schema changes what they parse to. A statement run on the model kept
a clone of all four collections to put back where it stops part way, and
keeps its own collection and the counter, all `apply` changes; and a
write's record was looked for in a copy of the whole file, which is read
in place; and a row's `at` is looked up only where a ttl makes it matter.
`make test`'s 200 seeds on one thread here, the debug build
(`/usr/bin/time -l`): 419.0 G instructions and 46.8 s of CPU before, 358.9
G and 38.2 s after, with every index; 334.9 G and 34.8 s before, 276.0 G
and 29.4 s after, without.

Its first runs found two bugs, each fixed with a test of its own: a `set`
refused a `@unique` value a row past its time held, which a `put` took
([writes.md](writes.md#arithmetic-in-set)), and a `put` writing one row
twice linked its first document's vector over the row
([writes.md](writes.md#insert-and-put)). A review found a third, a `put`
letting go of a row past its time it had written itself, its vector
waiting for the batch (also [writes.md](writes.md#insert-and-put)), which
the model then could not draw: `t` held no vector. Given one, and a
generator whose later documents of a `put` now and then take an earlier
one's id or `@unique` value and whose writes name ids rows lately left,
200 seeds of 1 000 steps still saw nothing: the vector showed only once
the row's id held a row again, without a vector, before a compact or an
open rebuilt the graph, and a `near` over `t` came by. Holding each
graph's count to the rows after every step found it in the seventh seed,
shrunk to the statement alone.
