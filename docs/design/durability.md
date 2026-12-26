# Durability

The long form of the invariants [the root CLAUDE.md](../../CLAUDE.md), [crates/fennec-core/src/fs/CLAUDE.md](../../crates/fennec-core/src/fs/CLAUDE.md), [crates/fennec-http/src/tenants/CLAUDE.md](../../crates/fennec-http/src/tenants/CLAUDE.md) and [crates/fennec-server/CLAUDE.md](../../crates/fennec-server/CLAUDE.md) list under *Durability*: a storage error stopping writes, buffered writes written behind the lock, the sync log, the mode a file is made with and keeps through a rename, a node's tenants each synced on a thread of its own, the power cut that holds the sync log on Linux, and the one shutdown (the last four added after the move). Each section below is a paragraph moved word for word from CLAUDE.md, which keeps its rule in a few sentences and links here; "above" and "below" in them refer to the order the invariants had there, which [README.md](README.md#the-original-order) lists.

## Storage errors

**A storage error stops writes.** Once the sink refuses an append, a sync or a
rewrite, every later write and sync returns `Error::Io` until the file is
reopened (`Database::failure`); reads go on, from memory and from the
mapped file's pages. A page that cannot be read in is the process's end
(`SIGBUS`), not an error -- which is what `--no-mmap` is for on a disk that
fails reads or a network file system -- and a mapped file is only ever
replaced by rename: a copy over it in place took a server down. A failed `fsync` is
never retried -- the kernel may already have dropped the pages -- and
`fennec-server` under `--sync always` reports it (500) instead of the success it
had not yet sent. A refused rename is not such a failure: it wrote
nothing. On Windows another process's handle opened without
`FILE_SHARE_DELETE` -- an indexer's, a backup agent's, a synced folder's --
refuses a rename over the file (std's rename answers
`ERROR_ACCESS_DENIED`, the POSIX call `ERROR_SHARING_VIOLATION`; both are
taken), so `swap_in` tries it, and the open after it, again within one
second, a millisecond's wait doubling up to 50, before it fails the sink as
any failed rename does (`fs::windows::swap`,
[windows.md](windows.md#7-what-else-windows-differs-in), held by
`a_rename_another_handle_refuses_is_tried_again` on CI's Windows job). That fsync runs *outside* the exclusive lock: under it a
write only calls `Database::flush`, which hands back a `Durability` to run once
the lock is released, and `FileSink` writes the bytes there as well (a `write`
under the lock waited out concurrent fsyncs on macOS). The writes the lock
still makes -- the 1 MB buffer's once it is full, a handover's -- take the
sink's disk, which a durability holds through its fsync, so both are put
off while one does (`Sink::syncing`, a `try_lock`): the buffer up to
`WRITE_HELD` (8 MB), a handover to twice its bounds. A ledger's transfer
landing a handover waited out the syncer's `F_FULLFSYNC` of a quarter
second's writes, 52 ms, every request behind it. A durability whose bytes
an earlier fsync already covered runs none, which is the group commit: 268 ->
1 156 durable writes/s over eight clients. A failed one is reported back with
`Database::fail` so the engine stops taking writes. The syncer of `--sync
<ms>` flushes the same way, a database's and each of a node's tenants',
[each on a thread of its own](#a-nodes-syncs) (`sync_now`): the tenants'
held their lock through the fsync, and every read and write of one waited
up to 27 ms a pass on macOS.

A durable write's block is read from the moment it lands, before its
fsync after the lock has run -- by design: on a primary a read, an SSE
stream, a live query and `Fennec-After` see it from then on, and only a
replica, sent what an fsync covered, and `/_changes`, which reads what an
fsync covered, wait for the disk. So is an answer kept with it: a
replayed `Idempotency-Key` was handed back the kept success at once,
before the first try's fsync or its wait for the streams -- a write a
power loss or a failover could take back from a client that held it as
made, and never sent it again (`http.md`, *Idempotency keys*). A request
answering a write another landed now waits for it as that write's answer
does: it asks `Database::durability` -- `flush` on `&self`, under the read
lock alone if that is what it holds, clearing nothing -- and runs it after
its lock. The sink's group commit makes it free where an fsync covered the
bytes and holds it at the disk where one runs; a failed fsync is its
answer. On `&self` the engine notes no error: one the sink gives as the
durability is asked, as one the durability gives, is the caller's to hand
to `Database::fail` once its lock is let go (fennec-http's
`storage_failed`), so the writes stop and the fsync is never tried again.
A sink with the trait's default `flush` runs its sync there, under the
caller's lock, and can fail there; a file's sink cannot, its `flush`
touching nothing. After `Database::fail` a durability is refused as every
write is, and a replay with it, under either `--sync`: the write it
answers may be among what the disk lost.

So is a write's refusal: it is read from what other writes left, from the
moment they land. Under `--sync always` an `insert` of an id another
`insert` had just landed was answered 409 while that one's fsync ran --
the #495 review held the first at `SlowDisk`'s gate and the second was told
"holds a document 7 already" -- and a power loss then took back the row
the client acted on: an insert it never sent again, an id it took for
another's. As were a `@unique` clash, a `create collection`, `create
statement` or `create index` that exists (409), a `require` another's
`del` left unmet (412), a REST write to a collection another dropped (404)
and a `/_changes` consumer's `POST` ahead of one another made (409). A
write refused under its write lock now asks the durability a success would
have waited for (fennec-http's `refusal_durability`: `flush` under the
write lock it holds, `settled` where no error says what it read) and runs
it after the lock (`refused_after`, `refused_under`). An fsync that covered
those writes already runs none, one under way is waited out at the disk,
and a failed one is the answer, a 500, as it is a write's. Under
`--sync <ms>` nothing waits, as no answer does.

Which refusals wait, exactly. An engine error a write meets under its lock
waits unless it is a storage error's (`Io`: its own answer, a durability
after it refused) or a replica's (`ReadOnly`, which says nothing of what a
write left) (`read_from_writes`): on `/query` and `/_call`, keyed or not
(the run's error and a key's failed keep), a REST write as it runs,
`/batch` as one block (a line's stop, and its land's -- a quota's 507), a
`create index` beside the database (its 409), a consumer's write (its
refusal and its error). Besides those: a REST write's refusal as it is
routed under the lock where the schema decided it -- a collection another
dropped (404), a field or a type -- and where the token's rules read
another collection (`scoped_under` with `reaches_out`); an MCP call tool's
403 for a statement made to write since its tool was listed, its 413 past
`--mcp-max-rows` or `--mcp-max-bytes`, and its block's refusal as it lands
(`mcp::open`, `mcp::land`: a quota's 507), on `/query`'s path and the
keyed one alike; a `/_schema/apply` that applies nothing, its plan refused
(409) or finding everything there as declared (`applied: false`, 200),
and its error but a storage error's; a `/batch` run statement by statement,
stopped after a statement was made -- its `completed` statements made
durable before the stop is answered, a failed fsync the 500 in its place --
or before any, waiting as a block's line does. And a held write's answer
at its wait's end, or at a shutdown ending the wait before it began
(`held_answered`, below). What waits for nothing: the memory ceiling's 507
(`over_ceiling`), the server's memory and not what a write left; and a
refusal of the request alone, which no write changes -- a REST write sent
to a path no route takes (404), a body that is no UTF-8 or no JSON (400)
(`api::refusal_read`, which asks the body again on the refusal's path and
counts what it cannot place as read), a token's own rules (a field a rule
withholds, 403), the one refusal of `begin` (a block left open), a `/batch`
holding a compact sent with a key (400). The 422 of a key sent with another
request, found under the lock, waits for none either: it says nothing of
the write (`idempotent::replay`, `http.md`). Refusals asked before the
lock -- a rate's 429, a write `Fennec-Wait` cannot hold -- take none to
begin with. Nor does `fennec mcp --file`'s write tool, whose one caller's
every write was on disk before it was answered. The #497 review found the
second half: a REST write's `{not
json` and an unknown route's 404 had waited out another client's fsync,
and of the first half an MCP call tool's quota at land, its 413 and 403, a
keyed 413, and an apply finding nothing to do -- a second identical apply
answered `applied: false` while the first's fsync was held -- answered at
once. Chosen by error kind for the engine's errors rather than for the few
named, a refusal reading a field another `alter` dropped, a row a scoped
token's rule reads or a quota's bytes waits as well, and none is a path
that succeeds. A rule judged by the answer's status at the edge was the
other way: it could not tell a refusal from a 429 or the 422 of a key sent
with another request, which say nothing of what a write left, and would
have asked the lock again for each.

A held write (`Fennec-Wait`) whose run wrote nothing is answered at its
wait's end with that run's answer, `affected 0` or a `require`'s 412, read
from what other writes left as that run saw it; the wait's end asks its
durability under the read lock (`held_answered`, `Database::durability`), a
sink's error then going to `Database::fail` as a replay's does. A run that
leaves a plan to be held -- `waits::plan` says whether it did -- asks
none: its answer is kept back, and asked at each run a `/query`'s 412
waited at the disk on every look of its group, which held the group's
other requests behind it (the #497 review). One that leaves none, nothing
to look for, is answered at once, as a refusal under the lock is: a keyed
run's and a `/batch`'s went out with no wait before. A shutdown that ends
a wait before it began answers as the wait's end does: returned as it
was, a keyed run's or a `/batch`'s kept-back 412 went out with no
durability. The end's wait is the request's own time, as a write's fsync
is (`waits.md`).

The paths that succeed run nothing new; a refusal asks the sink, the
replay's cost where its bytes are covered (`http.md`, *Idempotency keys*),
and is rare. `tests/server.rs`'s
`a_refusal_is_answered_once_what_it_read_is_on_disk` holds seventeen
refusals, each through its path, to the held fsync -- each answered before
it with the change taken out, the held writes' with the wait's end's
alone -- an apply's refused plan and one applying nothing among them;
`a_quota_refused_at_land_is_answered_once_what_it_read_is_on_disk` a
`/batch`'s and an MCP call tool's quota at land;
`a_refusal_of_the_request_alone_waits_for_no_fsync` a REST write's `{not
json` and an unknown route, answered while the fsync is held;
`a_held_run_asks_no_durability_its_wait_end_does` a held `require`'s two
durabilities, the first write's and its end's, never a third;
`a_batch_stop_after_a_statement_made_is_its_fsync_failure` a stop after a
statement made, on a failing disk, to the 500; and
`a_refusal_read_from_a_write_whose_fsync_failed_is_no_refusal` an
`insert`'s 409 whose reading fsync failed to the 500, with no fsync of its
own. Each fails with its fix taken out.

A file's sink fsyncs, too, what it inherited once (`Disk::inherited`): the
bytes an earlier process left in the file, maybe in the page cache alone
after its crash, are on disk once no fsync of this sink has run, and a
durability that covers nothing appended -- a replay after a restart, of a
key that process landed -- fsynced nothing. Only a durability
(`Sink::flush`) asks for them: a plain `sync`, which the shell runs as it
exits, a read's one-shot run too, would have fsynced for nothing. One that
covers appended bytes fsyncs anyway and clears the flag with it; one that
covers none fsyncs the file itself, beginning no sync log
(`Disk::sync_inherited`) -- through the log's path it made the log's
260 KB on Linux and Android for an app that wrote nothing. So the one
fsync more is paid once an open, by a durability with nothing appended
since: a replay after a restart, `fennec_sync` of an app that has written
nothing since it opened, a `--sync always` statement that appended nothing
(a `set` or `del` matching no row) as the first after the open. The syncer
and a node's tenants flush only what is dirty, and pay nothing; a write
under `--sync <ms>` runs no `Disk::sync` on its path. Every platform
needs it: on Linux an open's `synclog::recover` fsyncs the file only where
a log whose header names this file decodes -- a log missing, torn before
its header or another file's leaves the bytes as they were -- and a macOS
file keeps no log. A primary's open (`Sink::sync_existing`) and a cut of a
torn tail fsync the whole file, and clear the flag.

What an fsync covered is also what the next record claims
([storage.md](storage.md#file-format)): each of these -- `Disk::sync`, its
sync log's durability, `sync_inherited`, `sync_existing`, a cut's, a
rewrite's swap -- stores the file's length in `Disk::durable` once the call
returned, never before, and an append reads it into the record's claim:
the database holds the atomic itself, taken from the sink with it
(`Sink::durable`, `Database::set_sink`), so a server's write reads it
with no call through the sinks wrapped around the file's. So a claim never runs ahead of a completed fsync: a
durability still at the disk claims nothing new, the records appended
meanwhile claiming the point before it; a failed one stores nothing. No
fsync is added for it, and a durability that covers nothing appended runs
none still. A close after it appended something and everything was
covered appends the 8-byte mark (`REC_SYNCED`) unsynced: a durable point the next open need not look for,
lost harmlessly. An open that cuts a torn tail leaves the same mark after
what it keeps, where a record it keeps carries a sum and no whole mark
ends them already (`FileSink::cut`), each step fsynced before the next:
the file first -- the earlier process's pages, which only that fsync
makes durable, and a close's mark ending what the cut keeps -- then the
mark, written over the first bytes the cut takes with a head past the end
of any file after it (in three writes, a zero first and the mark's kind
byte last; four where the open forks the history, the head past the end
on the disk before the history's record), then the cut. Each comes
before what would claim more than the disk holds without it, so the next
open reads the file as the one that cut it did whatever step a power cut
stops -- the records that claimed how far it was durable may have gone
with the tail -- with no sector taken to land whole, which NVMe promises
only of a command within its atomic write unit, which a page written
back to a 512-byte format need not be, and SATA not at all; but in the
window between the zero and the kind byte, where it may be refused, and
where, given a row below the durable point the disk damaged, three shapes
of file have that row cut with the synced ones after it -- the history
the open forks, kept in that window, is not a fourth, the head past the
end no head to a judgment; a write or an fsync of the cut failing there
leaves that window for an open tried again
([storage.md](storage.md#file-format), *What a cut leaves*, *The cut's
order*, *No sector taken whole*). An open hands its durable point to the sink
(`Sink::set_durable`), the appends after it claiming it until an fsync of
their own covers more.

## Writes behind the lock

**Buffered writes are written behind the lock** (`Database::write_behind`,
`Sink::write_behind`). On macOS a `write` that takes a file's dirty pages
past each 8 MB waits for the disk: 1 MB writes appended one after another
took 1.5-2.9 ms every eighth, 2.0-11 ms with the file mapped, and
preallocating 128 MB (`F_PREALLOCATE`) changed nothing. The buffer written
as it outgrew 1 MB, under the write lock, held four readers beside blocks of
1 000 writes 4-6 ms every 8 MB. `write_behind` hands back what writes the
buffer, with no fsync, for the caller to run once it has let the lock go,
as it runs a durability: a server asks after every write that `--sync
always` does not fsync (`flush_for`), the buffer once it holds 64 KB
(`BEHIND_AT`). It passes over a disk a durability holds (`try_lock`), whose
fsync writes the bytes anyway: waiting, a buffered write waited out the
syncer's `F_FULLFSYNC`, a ledger's transfer once 126 ms, where it had
touched no disk before. A sink
asked once leaves its buffer for it from then on, an append writing it
only past `WRITE_HELD`, should the writes behind fall back. A handover writes what is pending, so for a database written behind
it is put off to the next block's start (`hand_over_before`), where the
write behind -- every byte, once a handover is due, but a graph's record
the keeper's durability writes ([hnsw.md](hnsw.md#graphs-in-the-tail)) --
left nothing pending,
and runs at the end of a block only past twice its bounds: written there,
its bytes met the same stall under the lock. A replica and the shell write
as before; the native library writes behind as a server does (below).

## The sync log

**A durable write syncs a log beside the file, not the file**
(`synclog.rs`, Linux and Android). The file only grows, and on ext4 an
fsync of a file whose length changed commits the journal too: in Docker's
VM a 300-byte append and its `fdatasync` took 356 us, the same bytes
written into room the file already had and synced 65 -- why PostgreSQL
fills its WAL segments first. So `FileSink`'s sync writes what the file
took since the last one into `<file>.sync` (the whole name and `.sync`:
with the extension replaced, `x.db` and `x.fennec` shared one, as they
shared `.compacting` and `.beside` -- `fs::beside` names all three), 4 KB
of header and 256 KB of entries written once at full size and never
grown, and syncs that alone (`Tail`). The file is fsynced when an entry
would not fit, a sync holds more than 64 KB, or the sink is new to the
file -- whose bytes an earlier process may have left unsynced -- and the
log then begins a generation from where the file stands. An entry is the
file's bytes at a place, with its generation and a hash, so a cut one
ends the log; the header names the generation, where the file stood
synced, the file's inode, and a hash of the 4 KB before that point, so a
log is applied to its own file alone -- not to one renamed into the place,
even one holding the same bytes -- and the file's device, which never
refuses a log alone ([below](#what-names-the-file)). `create` applies it
before the file is read or mapped (`synclog::recover`), fsyncs the file
and wipes the header, so a file cut below the log's end after that open
is not written over at the next; a log it does not apply it wipes too,
before anything is written, so no log outlives an open to write in
force. So a log that open refuses and cannot write -- of mode 0444, or
another user's -- fails it, the file and the log unwritten: `could not open
<file>: io error: Permission denied (os error 13)` from a server, where up
to 0.2.0 an open went on beside a log it did not apply and its sink
fsynced the file (one it applied failed the open then too). Left in
force, the log could be applied later over a file that moved on, so the
open does not go on without retiring it; the operator removes
`<file>.sync` -- refused, it holds nothing an open would apply; applied,
the file was synced before the wipe -- or makes it writable, as
`file-format.html` tells them. `a_log_an_open_cannot_retire_fails_it`
holds it, skipped where the test runs as root, which opens a file of any
mode to write. Everything that renames a file into a database's place removes
the log first and makes the removal durable -- `swap_in` after syncing
the file it replaces, a restore, a backup unsealed, a tenant's import
(`fs::forget_sync_log`) -- and syncs the directory after the rename
(`fs::sync_dir`; on Windows, which keeps no log, the renamed file
flushed and then its directory, [windows.md](windows.md#3-durability-on-ntfs)), which a tenant's import
missed until the #495 review, as a tenant's create missed fsyncing the
file its open made (`tenants.md`); a clean close syncs
the file and removes it, so a node keeps none beside a closed tenant, and
`Tenants::stats` counts it. The close is the sink's drop, which a process
exiting with the database held never runs: a server's shutdown keeps the
write lock to `process::exit` ([the one shutdown](#the-one-shutdown)) and
a node's leaks its tenants' locks. So 0.2.0, stopped cleanly on Linux --
`docker stop`, under `--sync 250`, `always` and a `--dir` node's open
tenants alike -- left the 260 KB log beside each file it had written, and
`fennec -c`, ending in `process::exit` too, beside each file it wrote.
Nothing was lost -- the next open applied a log the file already held --
but a stopped server left more than its file and `.lock`. The shutdown
now asks for the close after its last sync and checkpoint
(`Database::close_log`, which `Holding` and `Tee` pass on): the file
fsynced, the log removed, and none begun again (`Tail::close` clears
`keeps`). A `--sync always` write's durability, handed out before the
shutdown took the lock and run after it, fsyncs the file rather than begin
a log: one with a write still pending at the close began one again, as did
the first sync of a file that had none yet. `-c` drops its database before
the exit. A storage error leaves the log, which may hold what the file
lacks, and `fennec-shard`'s router catches no signal, so its stop is a
crash and leaves its directory's log. A log that cannot be made is not
tried again until the next open, each try being 260 KB of writes. `open_read_only`
and `fennec verify` read the log's writes over the file and write neither
(`synclog::applied`): after a power loss only a raw copy taken before the
next open may lack the last durable writes. That copy is the file in
memory, refused where it is longer than a `usize` -- armv7 Android's
library, past 4 GiB -- rather than cut to its low bits
([conventions.md](conventions.md#arithmetic)). On macOS
`F_FULLFSYNC` flushes the drive either way, 3.9 ms appended or not, so
there is no log (`ENABLED`; `fs::keep_sync_log` has a test thread keep
one). In Docker a durable update went 624 -> 325 us p50 (`make
roundtrip-bench`), against PostgreSQL's 378; `tests/synclog.rs` crashes
the machine (the process forgotten, the file cut back to the log's
start) through a full log, a sync past an entry, a torn header, a file
renamed in, a second open and two files of one stem, and a recovery
killed partway (`a_recovery_killed_partway_is_applied_again_whole`: the
open in a process of its own, killed by the system at a file size limit
-- `RLIMIT_FSIZE`'s `SIGXFSZ` -- after 0, 1 or 19 of the log's 20 entries
or 5 bytes into the second, then opened again under the header's device
and another, the bytes the kill wrote kept or zeros: every row back and
the header wiped, where a recovery that wiped the header before writing
the entries kept the rows of those the kill let through; on macOS the
kill is the process's, not the writing thread's, so the killed process
waits for it rather than exit first), and holds a database
kept to the exit to `close_log` and a durability run after it
(`a_database_held_to_the_exit_lets_its_log_go`); fennec-server's
`a_clean_stop_leaves_no_sync_log` (`--sync always` and `250`) and
`a_nodes_clean_stop_leaves_no_sync_log`, and fennec-cli's
`the_shell_leaves_no_sync_log`, failed on Linux before the close was
asked, each finding the log after the stop; fennec-core's and
fennec-http's tests pass on Linux, where every file keeps one.

### What names the file

**Its inode and its bytes, not its device** (`synclog::identity`,
`names`, which `recover` and the reader's `applied` both ask). A device
number is the boot's or the mount's, not the file's: a cloud volume
attached again after its node went down, device-mapper minors, NVMe or
SCSI probe order with more than one disk, a dynamic major after a kernel
change, and every file system numbered anonymously -- btrfs subvolumes,
ZFS, NFS, overlayfs -- can bring the same file back under another
`st_dev` after a restart. In Docker Desktop's Linux VM one file in a
container's own layer kept its inode across four stops and starts while
its `st_dev` was 62, then 64 when another container was started first,
then 62 again. The header compared it, so a machine that lost power
before its file was synced and came back with the device renumbered
applied nothing: the open read the file without the writes the log alone
held -- answered durable under `--sync always` -- and the sink's next
generation wrote over the log, so nothing told it.

What the log must never be applied to, and what refuses each without the
device:

- *A file renamed into the place* -- a restore, a backup unsealed, a
  tenant's import, a `compact`'s image: another inode. A rename never
  crosses a file system (`EXDEV`) and two files alive at once on one file
  system never share an inode number, so the file renamed in and the one
  it replaced differ; and every such rename removes the log first
  (`fs::forget_sync_log`). The device of the two was the same: it never
  told them apart. `a_log_is_not_applied_to_a_file_renamed_in` and
  `a_log_naming_another_inode_is_not_applied` hold it.
- *Another database's file copied over the name*, in place (`cp` keeps
  the inode) or after the file was removed: the print, the hash of the
  4 KB before the generation's start seeded with that place, where the
  two differ there. They need not: two databases begun by the same
  synced statement hold the same bytes before a first generation's start
  (the magic and that statement: 24 bytes for `create collection t (n
  int)`), and a log of the one is then applied over the other's bytes
  copied over its name -- under the header's device, as the device never
  refused it either; under another, the other's records past that start
  refuse it (below). A copy over a live database's name is the
  operator's to make with the log removed; `fennec restore` and every
  rename of fennecdb's own remove it first.
  `a_log_names_its_file` and `a_log_whose_print_is_not_the_files_is_not_applied`
  hold the print, the second under the header's device and another.
- *A file an older binary, or this one, cut below the log's end*: the
  header wiped by the open that applied it. The entries themselves are
  whole by their own hashes and follow each other from the generation's
  start, and a file shorter than that start takes none.
- *A file that moved on after an open refused its log*: the inode a vfat
  mount numbered otherwise come back at a later one (below), or a log
  0.2.0 refused for its device and wrote past. A sink writes its own
  header only with its first entry, so a session of one sync, or of syncs
  past an entry, left the refused header in force, and the open that
  named the file again wrote its entries over every write made since --
  a row answered durable gone, or after syncs past an entry the open
  refused as `Corrupt`. An open that writes the file now wipes the header
  of a log it does not apply, before anything is written (`recover`).
  0.2.0 does not, so under another device than the header's -- the case
  0.2.0 refused -- the file's bytes from the generation's start on must
  also be the log's, or zeros where the file lost them (`lost_only`): a
  power cut leaves a part of the bytes the log made durable, and zeros
  where a length reached the disk before them (ext4's unwritten extents,
  XFS's), where another writer's records are other bytes. A cut that left
  other bytes there has its log refused and retired by this build's open.
  Every build before refused it under another device too but left it in
  force, and a boot back under the header's device applied it: the one
  history known in which this build loses what main kept. It needs a file
  system that leaves other bytes past a file's synced end at a cut --
  ext4's `data=writeback` with delayed allocation off, which [the
  rig](#a-power-cut) does not cover -- and the device numbered otherwise
  for one boot that writes nothing and does not close cleanly, then as
  before at the next: main's clean close removes the log too, and a
  boot's writes there main's apply at the next writes over, as above. The
  rig renumbers the disk at two of its cuts, and `synclog.py` says where a
  log is refused so. Under the header's own device that log is applied as
  0.2.0 itself would apply it, over other bytes or none
  (`under_the_headers_own_device_the_log_is_applied_over_other_bytes`,
  which failed with the file held to the log there too).
  `a_log_an_open_refuses_is_retired`, `a_log_refused_and_written_past_is_not_applied`,
  `a_log_refused_past_its_first_entries_is_not_applied` and
  `synclog::tests`' `a_log_an_open_does_not_apply_is_retired` and
  `under_another_device_the_file_is_held_to_the_log` hold it; each failed
  without the wipe or without the check -- 20 rows where 1 was answered,
  and the header still in force -- and the third and the last with a check
  that stops at the log's first entry: the file kept the first three, the
  other binary wrote on after them, and 20 rows came back where 4 were
  answered, its row written over.
- *The file through another name* -- a hard link, the file renamed away
  and back -- which nothing refuses: the log lies beside one name, as a
  lock does ([engine.md](engine.md#single-writer)), and a session through
  another neither applies nor retires it, so the next open by the first
  name, under the header's device, writes it over that session's writes.
- *An inode number given again* -- ext4 hands a removed file's number to
  the next file it makes: on one file system, so under the same device,
  which never refused it. An open that makes a file removes any log
  beside its name, the print refuses another database's bytes where they
  differ before the generation's start, and a copy of this one's -- a
  restore by `rm` and `cp` -- is rolled forward as a `cp` over the file
  in place is, with the device compared or not.
- *A directory copied to another file system*, the file and its log: the
  copy's inode is often the original's -- a fresh file system numbers in
  creation order, and `cp -a` onto a new ext4 gave the copy the original's
  14 -- and its device another, so the file is held to the log's bytes
  too (above). Where the inode is the same and the print matches, the
  copy holds the file's bytes as they stood and the log the writes the
  file lacked, so applying it is what the open would have done on the
  original; where it is not, the copy reads as its own bytes, as before. The device refused that coincidence, and nothing it
  refused was wrong to apply.

The header keeps its layout -- version 2, which 0.2.0 wrote and reads --
and still holds the device, written as before: 0.2.0 compares it, so a
log this build leaves is applied by 0.2.0 on the boot that wrote it, and
a log 0.2.0 left is applied by this build under any device, under another
than its header's only where the file holds the log's bytes or zeros past
its start (above; `compat::`'s fixture logs, written on a macOS volume,
are stamped with their copy's inode alone and opened under the test
machine's device).
`synclog::tests::a_log_is_applied_under_another_device_number` and
`tests/synclog.rs`'s `a_log_is_applied_after_the_device_was_renumbered`
write a header as another boot would -- the device another number, the
header's own hash made again -- and failed before the fix: the reader
found nothing to apply, and an open to write read 0 of the 20 rows written
durably. The Linux rig renumbers the data disk at two of its five cuts
([a power cut](#a-power-cut)).

**What the inode does not cover.** A file system whose inode numbers do
not outlive a mount refuses a log after a reboot as the device did: Linux
numbers a vfat or exfat inode as it reads it (`iunique`) -- in Docker
Desktop's VM a file on a loop-mounted vfat image was inode 116, and 122
once mounted again after another image's files were read; on exfat 125,
then 131 -- and libfuse's high-level API numbers a FUSE file system's
inodes itself unless told `use_ino`. A database on such a file system
under Linux -- a removable card, a stick -- loses what its log alone held
at a power cut, as every Linux file did before this fix; the open that
refused the log retires it, so the mount that numbers the file as before
does not write it over what was written since. Naming the file
there would take what the file and its log share and no rename carries,
such as an id written into both: a new header, which this fix did not
need.

**Lost before this.** From #223 (2026-10-04, which put the device and
the inode into the header to refuse a file renamed in) until this fix,
0.2.0 among them: on Linux and Android, every write a sync log alone held
when the machine went down, where the file's device came back numbered
otherwise. Found on 2026-12-04 by reading, in a review of #715's fix of
the same comparison in `times.rs`; no report from the field.

## Files' modes

**Every file is made its owner's alone, and a file there keeps its mode.**
On a Unix the call that makes a file gives it mode `0600` whatever the
umask (`fs::private`, an `OpenOptions` with the mode), and one that makes a
directory `0700` (`fs::create_dir_private`). Up to 0.2.0 each was the
umask's -- `0644` under the usual 022, `0666` under 000 -- and every user
of the machine read a node's tenants (their rows and the server's `_`
collections), a tenant's records, archives, backups, a restore or an
unseal, and the audit log's refused requests (G14's review). The attacker
is another user of the same machine, without the server's user or root.

What makes them, by crate: fennec-core's `FileSink::create` (the database,
which every server, replica, tenant, router directory, shell, import and
app open), `rewrite_with`'s `.compacting` (a checkpoint, a compact under the
lock, a replica's image, a restore's checkpoint), `SideFile::create`'s
`.beside` (a compact or an index built beside the database, the
auto-compact), `SyncLog::open`; fennec-abi's `lock::take` (`<file>.lock`);
fennec-http's `audit::open`, `instance::write` (`<t>.instance`),
`tenants.rs`' `.follows`, `.quota` and an install's `.importing`,
`Tenants::new`'s directory, `tenant_hooks` (`<t>.hooks`, already `0600`),
`schedule::hint::write`, the archive's directory, images, `began`,
segments and a restore's `.saving` (`fs::copy_private`, `assemble_into`), `backup`'s `.copying` and
`unseal`'s `.saving`, a node archive's root, records and restored directory;
fennec-cli's `.save` and `fennec key` (already `0600`, made with
`create_new`). Not data: `fennec types`' TypeScript, written with the
umask's mode as source code is. The browser's OPFS file is no Unix file;
the module has no `std-fs` and makes none.

Never a `chmod` that narrows a file after its make: between the two,
another user's `open` gets a descriptor that reads everything written
after. The one `fchmod` there is (`mode_like`, below) gives a file made
`0600` the mode of the one it is to replace, before the rename, never a
mode wider than that one's. A side file is made
by its open alone (`fs::create_private`, `O_CREAT | O_EXCL`), which follows
no link put at its name: whatever is there -- a link, a file an earlier
process left, wider under 0.2.0 -- is removed and the file made anew. Opened
through a link, the image went into the file the link named and the mode
set after with it, and the link was renamed over the database; truncated in
place, a file kept its mode and any descriptor on it. A file opened again
where it is there -- the sync log, the lock, a tenant's `.instance` -- takes
`O_NOFOLLOW` instead (`fs::private_beside`), each target's number as its
libc's `fcntl.h` has it -- Linux's by processor, the BSDs' and Apple's,
illumos' -- and a Unix whose number is not listed fails to build: `0`
there, as armv7 Android's library had it, left the open following links
unsaid. `fs::copy_private` copies an image into `create_private`'s handle
and returns it (it was the system's `fs::copy`, which opens its target
through a link, then an open by the name); on Apple's systems it clones an
image whose mode gives its owner read and write and no one else anything
(`cloned`, `fclonefileat`), a clone being made with its source's mode --
a wider image's would be another user's to open until an `fchmod` --
and `CLONE_NOFOLLOW` keeping it off a link at its name: without the flag a
clone follows one that names no file and is made where it points (macOS
26.1), as the system's `fs::copy`, passing none, did. The clone hands back
no descriptor, so its name is opened again with `O_NOFOLLOW` and held to
what the clone made -- one regular file of one name, the process's
(`CLONE_NOOWNERCOPY`: under root, root's), on the image's volume and of
its length -- and to the name (`still_named`), then made `0600` on that
handle where it is not; another file system, volume or a system without
the flags copies. And `swap_in` renames a rewrite's
`.compacting` in through the handle
that wrote it, and a compact's `.beside` and a replica's `.taking` through
the handle that wrote them, which `Sink::adopt` is handed and takes a `dup`
of (an open by the name, as both were, followed a link put there while the
image was written, the `fchmod` and every append after landing in the file
it named; opened with `O_NOFOLLOW`, as `.beside` and `.taking` were until
the review of images taken as they arrive, it took a regular file put at
the name instead, which the stores a replica's image was loaded into do
not map, and renamed it in). A replica's image is held to its name first
in `Database::adopt_side` too, so that one put there is refused before the
sink is asked, the copy as it was and taking writes; refused by the sink,
as a compact's is, the database fails. A side file a crash left -- a
replica's `.taking`, a checkpoint's or a compact's `.compacting`, a
compact's or an index's `.beside`, the shell's `.saving` of a `.save` over
the file, a compact's scratch `.sorting` (`fs::LEFT_BESIDE`), an install's
`.importing` -- is removed by its owner alone: the open that writes the
database (`FileSink::create`, all but `.importing`), and a node as it
starts, under each tenant's lock taken without waiting
(`tenants::sweep_left`, all six), so a tenant no
request opens again keeps none; never a tool that only looks
(`open_read_only`: `--read-only`, `fennec types`), nor one whose tenant's
lock another process holds
([replication.md](replication.md#an-image-taken-as-it-arrives)). Nothing
of this process can be writing one as the open runs: `<file>.lock`, which
a `.save` takes too, refuses a second holder of the file in a process as
in two, and a database rewrites nothing before its open returns. The
removal is an `unlink`, which follows no link: one put at the name goes,
the file it names as it was; a directory there stays, and the next rewrite
of that name fails on it as it did before. A file at one of those names
with a lock file beside it -- `<file>.beside.lock`, held or not -- stays
too, and is said kept at every open that finds it (`fs::remove_left`, the
open's and `sweep_left`'s alike): no writer of ours makes a lock beside a
side file, so one there says the name was opened as a database to be
written -- a user's, beside another, served or stopped -- and a stopped
database is never deleted. Removed, a served one's writer went on writing
a file no name reached (#682's first review; so for a `.taking` since
#680), and a stopped one went with all it held (the second). A crash's own
leftover has no lock file beside it, and goes. The lock file is looked at,
an `lstat`, never opened: a descriptor of a lock this process holds,
opened and closed, would let its record lock go, and another process's
lock is its holder's. The look is fennec-core's alone, made only once
something is at the name, so an open with nothing left makes one `lstat` a
name where it made one `unlink`. The second round asked the lock itself,
through fennec-abi's lock module, which each `lock::hold` handed
fennec-core (`fs::ask_locks_with`, `lock::unless_held`), and took it
without waiting where it was free, for the removal. That removed a stopped
database whose lock file a close had left unlocked --
`fennec-server --file x.fennec.beside` stopped yesterday,
`fennec x.fennec` today -- where a process that took no lock through the
module kept it; it unlinked a file as large as the database under the
module's guard, every hold and let-go in the process waiting on it; and
where no lock file was there it unlinked with no lock held, as the look
does. The look keeps the database and leaves every lock as it was. It lets
by a database at the name never opened to be written -- a copy put there
by hand, which no lock file marks -- and a first open of the name in
another process landing between the look and the `unlink`; and a database
it keeps is still at the name its neighbour's next rewrite of that kind
writes over (`create_private` removes what is there) -- but a compact's
scratch file's: `fs::Scratch` makes `.sorting` by its open alone and
through no link (`create_new` and `private_beside`'s `O_NOFOLLOW`), and
where anything stands at the name leaves it and copies by id
([storage.md](storage.md#reading-the-file-in-turn)), and but a `.save`'s and
a restore's `.saving`, each refused where a database has that name
(`fs::would_keep`; 1.0.0-rc.1's took its place and exited 0, as 0.2.0's
`.save` did). A link is not looked at: whoever writes the file it names keeps
that name, whose lock is beside that file (`lock_path` follows a link) -- one
to the database itself goes as a link. What the open removed or kept it says,
as it says a torn tail's cut (`Database::swept_on_open`: each name, the bytes it
held and whether it was kept, an empty `Vec`, nothing allocated, where nothing
was left), a line each in one set of words (`Swept::said`): fennec-server's log
as it opens its file; a node's as a tenant's open finds one and as `sweep_left`
does at its start; the router's as it opens its directory and its copy of
the global one; the shell's stderr; `fennec mcp --file`'s stderr after its
first line; and `fennec import`'s output among its own lines, each
headed `beside`. The native library says none, as it says no torn tail's
cut: it writes no line an app did not ask for, and `fennec_open` answers a
handle, no notes; saying them is for fennec.h to grow. Until the P6 soak's
second run, a compact's `.beside`, a rewrite's `.compacting` and a
`.save`'s `.saving` stayed until the next writer of the name made it again
-- every release, `.compacting` from 0.1.0, `.beside` from 0.1.5 and
`.saving` in 0.2.0 -- and the soak, killed during a compaction, kept a
1.4 GB `.beside` beside its database through minutes 91 to 102, no compact
running: a crash in a compact doubles the disk a database takes for as
long as no compact runs, and the auto-compact waits for half the file to
be dead. fennec-core's `tests/side_files.rs` kills a compact beside the
database once its side file is made (`compacts_until_killed`, a child
process ending with no destructor run) and holds the file left until the
open that writes, past a read-only open; puts every name at its place
before a mapped, an in-memory and a server's open; and puts a link and a
directory at each, the link removed and its file kept, the directory kept
and the database opened, and each open's `swept_on_open` holds what it
removed, the next open nothing. Its
`a_side_file_with_a_lock_file_beside_it_stays` puts a lock file no process
holds beside a `.beside`, and none beside a `.saving`: the `.beside`
stays, said kept at each open, the `.saving` goes, and once its lock file
is gone the `.beside` goes too. fennec-abi's test of that name holds the
`.beside`'s lock in another process: it stays, said kept, and this
process's hold is refused after the open, the lock its holder's still; let
go, its lock file left, it stays; its lock file gone, it goes, beside a
`.saving` with no lock file, beside which none is made, and a link at
`.taking` to the database itself (a Unix's). Without the look at the lock
file, each fails at its first open. fennec-http's two `sweep_left` tests
put `.compacting`, `.beside` and `.saving` beside a tenant's file and a
linked one's, the first a `.beside` with a held lock beside it, kept; and
fennec-server's `crash.rs`, fennec-shard's `listen.rs` and fennec-cli's
`lock.rs` hold the server's, the router's and the shell's lines, a file
removed and one kept each.
The rename itself goes by the name, so `swap_in` first holds the name to the
handle's file (`still_named`, its device and inode against an `lstat`; on
Windows the volume's serial number and the file's index against the name
opened as no link, since the image review's second round):
another file put there since is renamed over nothing, and the sink fails, as
a failed rename fails it. Each of these needs write access to the
database's directory, which takes the database itself anyway: what they
close is a write, a mode or a rename landing on a file the link names.
`backup`, `unseal` and the small records (`renamed`: an image, `history`,
`began`) hold their side file's name to the handle that wrote it before the
rename, as `swap_in` does, and `unseal` syncs through that handle, where it
opened the name again. What still goes by a name, to the same access, and
SECURITY.md says so: a restore opens its `.saving` again to check and
fork it (`fs::open`, which resolves a link there) and renames it in after
the checkpoint renamed its own image there, and `unseal` reads its `.saving`
again to check it (`fs::open_read_only`), each held to the handle that
wrote it just before the open, so a link put there in that moment is
followed. Closing the restore's takes an open of a database over a handle,
which fennec-core has not; the unseal's check, read from the plaintext in
memory instead, would copy every document, where the mapped open adopts
the image's offset index.

**One way to make a file.** `tools/file_create_check.py` (CI's fmt job,
with `--self-test`) reads `crates/*/src` but fennec-bench's and
fennec-fuzz's through `tools/secret_eq_check.py`'s reader -- comments,
strings and `#[cfg(test)]` items left out -- and refuses `File::create`,
`fs::write`, `.create(..)` and `.create_new(..)` given `true` or a name,
`create_dir`, `create_dir_all`, `DirBuilder`, `fs::copy`, `fs::rename`,
a call of `clonefile`, `clonefileat` or `fclonefileat`,
`UnixListener::bind` and `UnixDatagram::bind` outside the helpers, a
function of `std::fs` imported by its name or another (`use std::fs::{write,
rename as moved}`) found where it is called so, and `File` or `fs` imported
under another name too: an open whose statement puts the mode on it
(`private(` or `private_beside(`) passes, a rename in a function that keeps
the mode (`create_like(` or `mode_like(`) passes, and each other one is in
its `ALLOWED` by file and kind, with why and how many: the helpers' own
`DirBuilder`s and clone, Windows' opens and swap, `fennec key`'s `create_new` with
mode `0600`, `fennec types`' TypeScript, the unwinding checks' scratch
directory, an archive's `renamed` (whose callers made the record by
`create_like`, or `began` by `create_private` where there is none), a
tenant's install (refused where a file has the name), and a directory or a
sidecar moved aside, which takes its own inode and mode with it. A new
`File::create`, or a rename of a new file over another without its mode,
fails the job rather than waiting for a review to see it.

**A file there keeps its mode, through every replacement.** An operator's
`chmod 640` for a backup job must survive a compact, so a side file renamed
over a file takes that file's permission bits before the rename
(`fs::mode_like`, on the side file's open handle -- `fchmod` -- never by a
name a link could have moved): `swap_in` for a checkpoint, a compact under
the lock or beside it and a replica's image (the handle that wrote the
image, the one the sink appends through after), `Archive::restore` (on
the handle `assemble_into` wrote `.saving` through, before its
checkpoint carries the mode on), `backup` and `unseal` into a file, `.save`,
a tenant's records and `<t>.hooks`, the hint. A small record takes it as it
is made (`fs::create_like`), before a byte is written; an image as long as a
database just before its rename. The set-id bits are not copied. A file
0.2.0 made `0644` is opened as it is and keeps `0644` -- fennecdb narrows
nothing under an operator -- which the server page and SECURITY.md say,
with the `chmod` that closes it.

**A group's bits stay with its group** (`fs::kept_mode`). The new file is
in the group a file made there gets -- the process's on Linux, the
directory's on macOS -- not the old file's: nothing is chowned, owner and
group being the rename's. Copied whatever the group, the bits of a database
`chgrp backup` and `chmod 640` went, after the first compaction or the
checkpoint at shutdown, to the server's group (the backup group losing its
read on Linux) or, on macOS, to the directory's -- often `staff`, every
local user (G14's review, F5). So the group's bits are copied only where the
new file's group is the old one's, and cleared otherwise; the owner's and
the others' are copied as they are. A `fchown` of the group back, which an
owner may do to a group it is in, is not made: the batch's rule is that
owner and group are whatever the rename gives, and a server keeping a group
it was never told of would hold a file's access to whatever group it last
saw. The way to keep a group across rewrites is the system's: a directory
of the group, setgid and searchable by it (`chgrp backup /var/lib/fennec &&
chmod g+xs /var/lib/fennec`: the `x` lets the group reach the file, which a
`0700` directory does not), every file made in it then of the group, so the
image is, and keeps the bits. A
file another user owns lends nothing: its owner's mode is copied only where
the old file is the process's user's, as the new one is, so a file put at a
name fennecdb writes -- a link in a shared directory, as below -- never
widens what fennecdb writes there.

**`fennec verify` restores into a directory of its own.** It restored the
archive's end into `<temp>/fennec-verify-<pid>-<n>.fennec`, a name another
user of the machine could put first in `/tmp` as a link to a `0644` file of
theirs in a directory of theirs: the restore resolved the link
(`fs::resolved`, a `readlink` that Linux's `protected_symlinks` does not
stop), took the file's mode and renamed the plaintext over it -- under
root's `FENNEC_KEY_FILE` (the runbook's `fennec verify --tenants`), a sealed
archive's rows -- and the cleanup removed the link alone; without a link, a
file put at `.restoring`'s name lent its `0666`. Every release with
`verify` had the name (v0.1.6 on, `0644` under the usual umask before this
batch). It now makes `fennec-verify-<64 random bits>` in the process's temp
directory, one directory, `0700`, by `mkdir` alone (`fs::create_dir_new`,
never `recursive`, which takes one there), a name taken being tried again
under another, restores into it and removes it whole (`Probe`, as it is
dropped). A verify that never drops it -- killed, or a panic under `fennec`'s
`panic = abort` -- leaves the directory in the temp directory with the
restored plaintext in it, `0700` and its file `0600`: its owner's alone,
whom the key's file let read the archive anyway, until the system's own
cleaning of the temp directory or a hand removes it. `fennec verify` sweeps
none: a removal by name and age in a directory every user writes is a
second way to be led somewhere, for a file no one else can read.

**A sidecar takes its database's mode.** The sync log is removed at every
clean close and rewrite and made again at the next sync, so a mode set on it
once would not last; made `0600` by its open, it then takes the mode of the
file whose bytes it holds (`SyncLog::open`, `kept_mode` from the open
files, an `fchmod` only where the modes differ), so whoever an operator let
read the database reads its log, which a `--read-only` open and `fennec
verify` apply after a power loss. `<file>.lock` made beside a database
there takes of its mode only what a class that may write the database has
(`lock::writers_mode`, when the file is new and empty): the owner's bits,
the group's where the group may write it (and the lock is of its group),
the others' where they may. A group that may only read the database got the
lock's read too, and a reader holding `F_RDLCK` on it refuses the server's
next start, where no reader needs the lock (`--read-only` takes none). One
made first -- before its database -- is `0600`, as the database then is. A
lock is never removed, so a mode set on it lasts.

On Windows a file takes its directory's access list and these change
nothing (`private` compiles to the plain open, `mode_like` to nothing);
a secret's file is `owner_only`'s DACL ([windows.md](windows.md)).

Measured: only a file's making changes. `private` is a flag on the open
that makes the file, `O_EXCL` and `O_NOFOLLOW` flags on it too;
`create_private` adds an `unlink` only where something is at the name, and
`mode_like` an `fstat` and a `stat` to a replacement -- a compact's or a
checkpoint's, against an image's writing -- and an `fchmod` only where the
modes differ; `swap_in` takes the writer's handle where it opened
`.compacting` by name (one `open` fewer), a `dup` of `.beside`'s and
`.taking`'s where it opened them again with `O_NOFOLLOW`, and
`still_named` adds an `fstat` and an `lstat` to each, and to a record's, a
backup's and an unseal's rename. The open that writes a file looks for
four names beside it where it removed one -- five since a compact's scratch
`.sorting` joined them -- four `lstat`s where one
`unlink` was, each failing where nothing was left, a side file's lock file
looked at only where one is there, and the names made in one buffer sized
for the longest -- the perf gate's `file-open`, an open of 100 000 rows,
natively, three runs a side alike, asks the allocator 200 113 times for
3 779 209 bytes against main's 200 114 and 3 779 252: a call and 43 bytes
fewer. (The bytes hang on the length of the temporary directory's name,
the file's path being among them: the second round's runs, made under
another one, read 3 779 623 against 3 779 735. Made by `beside` each, as
#682 first made them, the four names asked nine calls and 882 bytes more
than main there.) Its time is not quoted: the runs were made at a load of
6.3, and a second round's, at 2.4 to 3.3, put both sides inside each
other's spread. The fifth name, `.sorting`, counted against main's four on
macOS (an open of 100 000 rows, as `file-open` makes it, 6 runs a side
alternating, release builds over a bump allocator): 122.47 million
instructions against 122.45 (medians), inside both sides' spread, 122.44-
122.50 and 122.42-122.52; the allocator asked alike, 100 105 calls for
7 450 309 bytes, the names' buffer sized for `.compacting` either way.
Release `fennec-server` on macOS: 4 288 bytes more
`__text` than main's (5 023 616 to 5 027 904), where the second round's
lock module made it 6 144. By symbol, in builds that keep them (4 224
bytes more there): the sweep's own functions 1 836 (`sweep_beside` 764,
`remove_left` 428, the report's drop 336, `Swept::said` 176, `said_swept`
132), the node's `sweep_one` 356, the opens that carry the report 1 928
(`Tenants::open_as` 804, `fs::open_serving` 444, `replication::open_as`
312, the database's drop 228, the rest 140), the server's start 204,
`lock::hold_within` outlined from `serve_dir` 424 fewer (the node's sweep
now takes it at one type), and 123 other symbols, each within 440 bytes,
324 more between them. The file is 16 bytes larger (7 206 608 to
7 206 624), against a file as large as the database a crash in a compact
no longer leaves, a database a user named so no longer unlinked, served or
stopped, and a line for each file that goes or stays. The image a restore
or a consolidating round of an archive with no key starts from (never a
request) is copied by `copy_file_range` on Linux, as `fs::copy` copied it:
std's `io::copy` from a `File` into a
`BufWriter<File>` is its `kernel_copy`, which flushes the empty buffer and
hands both descriptors to the kernel. On APFS it is cloned again, as
`fs::copy` cloned it, where the third round of G14's fixes had copied its
bytes a mebibyte a call: with the fsync a restore runs after, on an
8-core Mac with the one-minute load at 2.9-3.1, 256 MiB took
0.004-0.008 s cloned, three runs, against 0.13-0.27 s copied and
0.008-0.012 s by `fs::copy`; 1 GiB 0.003-0.010 s against 0.55-1.20 s and
0.006-0.013 s (at a load of 6.8-7.1, others' work: 0.003-0.004 s,
0.27-0.34 s and 0.010-0.013 s; 0.004-0.008 s, 0.81-1.98 s and
0.006-0.018 s). An image wider than its owner's, which 0.2.0's archives
hold, is still copied. The clone's code is 1 152 bytes of the `fennec`
shell's `__text` on macOS (2 854 400 to 2 855 552; the file 3 751 920 to
3 752 032 bytes), where `restore`, `archive` and `unseal` run;
`fennec-server`'s file and sections are the same to the byte, and no other
target builds it. The lock's `writers_mode` runs
only for a lock file made, and the log's `kept_mode` only for a log made,
its `fchmod` only where the log's mode is not already its database's. No request opens a file, and the perf gate's `file-open` makes
none; its `file-compact` makes a side file an op. Counted natively on
macOS (`proc_pid_rusage`'s instructions, the kernel's with the process's,
which callgrind does not see), the op with the gate's 10 000 rows took
10.34-10.43 million instructions before, four runs, and 10.40-10.42
million after, inside that spread, its allocations the same (38 calls,
1 086 121 bytes). A `chmod` on every compact, as `mode_like` first did,
took it to 10.50-10.61 million: APFS journals the metadata write, some
100 000 instructions, where the image of a database its owner's alone
has its mode already.
fennec-core's `files_are_made_their_owners_alone_and_keep_their_mode`,
fennec-abi's `a_lock_file_is_made_its_owners_alone_or_as_its_database`,
fennec-http's `tests/modes.rs` and fennec-cli's
`what_the_program_makes_is_its_owners_alone_and_keeps_its_mode` run under
a umask of 022 and 000, each set by `sh` for a child that runs the one
test, since the umask is the process's and the tests beside it on cargo's
threads make files too; each first asserts that a plain create takes the
umask, then every path above, and a file made `0640` written, checkpointed,
compacted, compacted beside, restored over, backed up and unsealed over;
the sync log's mode as its open made it is read before it takes its
database's (`synclog::MADE`, a test's), so the log made without the mode on
its open fails it. fennec-core's `a_groups_read_goes_to_no_other_group`
gives a database a group of the test's user it is not made with (`id -G`;
skipped with its reason printed where the user has none) and `0640`, then
holds its sync log, a checkpoint, a compact and a compact beside to that
group with its bits or to none, and a database in a setgid directory to
both; `a_link_at_a_side_files_name_is_never_followed` puts links at the
sync log's, `.compacting`'s and `.beside`'s names, before each is made and,
for the two images, while each is written (a link put there then was
followed until `swap_in` took the writer's handle), and fennec-http's
`a_link_at_the_sidecars_name_is_never_followed` at `.instance`'s;
fennec-core's `a_copy_of_an_image_is_cloned_where_it_is_its_owners_alone`
copies images `0600`, `0700`, `0644` and `0400` onto nothing, a link to a
file, a link to none and a file left there, holds what the links name
unchanged and unmade and the copy `0600`, the file at the name, open at
its end, and on Apple's systems counts the clones (the first two cloned);
fennec-http's `a_record_is_renamed_in_only_from_the_file_it_wrote` puts a
link and a file at a record's side file once written, and holds the rename
refused. fennec-abi's
`a_lock_file_is_given_only_to_those_who_may_write_its_database` takes a
lock beside databases `0600` to `0666`, of another group, and a link at the
lock's name. fennec-http's `modes::verify_writes_nothing_another_user_reaches`
plants links at the names a verify took, in a child whose `TMPDIR` is the
test's own, and holds the files they name unchanged; `.follows`
(`a_read_replicas_stream_is_no_standby`), `<t>.hooks` written again over
`0640` (`a_tenants_secrets_are_set_listed_and_exported_by_its_admin_alone`),
a node archive's `presence`, `history`, `began` and `restore_all`'s
directory (`a_deleted_tenant_is_no_longer_followed_and_its_archive_is_kept`)
are held through the server's own routes and the archiver.

## A swap half done

**An open that writes a database's file and finds no file at its name finishes the swap a cut left half done with the one image beside the name that reads whole, and refuses otherwise; whatever else would put a file at that name meets the state first** (`fs::finish_swap`, [crates/fennec-core/src/fs/CLAUDE.md](../../crates/fennec-core/src/fs/CLAUDE.md)). Every rewrite puts its new file in place by renaming it over the old one, once it is synced whole: a checkpoint's and a compact's under the lock (`.compacting`, `rewrite_with`), a compact's, an index's and the auto-compact's beside the database (`.beside`, `Sink::side`), a replica's image taken as it arrives (`.taking`, `Sink::image_side`) -- each through `FileSink::swap_in` -- the shell's `.save` over a file (`.saving`, `rename_over`), and a restore, from an archive or a sealed backup (`.saving` too, `Archive::restore`, `unseal`: written at `.restoring`, renamed to `.saving` once it is done). On a Unix that rename is one step, to every other process and to a crash: ext4, XFS and Btrfs journal the directory entry's change as one transaction, APFS commits its metadata copy on write, so after a power cut the name is the old file or the new one, never neither, and `sync_dir` makes it the new one. NTFS logs a rename over a file other handles hold open -- a served database's file is, mapped -- in two steps, and a power cut between them leaves the name gone.

*What lost the database.* The Windows power-cut rig's hunt `hunt-windows-torn` built, at run 47729852024's first cut, the disk a disk that keeps the order of its writes leaves when power fails between two writes of NTFS's own log: the disk as of the last flush, the next logged write whole, nothing after it (`upto:5732`, [windows.md](windows.md#torn-ntfs-log)). A compact was in flight, sent 0.186 s before the cut and never answered. NTFS showed no `t.fennec`, only `t.fennec.beside` -- 23 481 870 bytes, the compact's image, the very file that is `t.fennec` on the control disk, which holds every logged write and passes -- and the lock file; its change journal held the old file's `Rename: old name` and lacked the image's two rename records the control has. Half of the replacing rename was applied. (Why NTFS logs it in two steps is inferred, not measured: with POSIX semantics a rename over a file other handles hold open retires the old file first.) fennec-server 0.2.0's open then logged `opened: C:\d\t.fennec` and `C:\d\t.fennec.beside: removed, 23481870 bytes a process writing C:\d\t.fennec left beside it as it ended`, and `get docs` answered 404: every acknowledged write gone, which lay on the volume until the open ran. `FileSink::create` opened the name to make it where it was missing and then removed every side file beside it.

*What the open does.* It opens the name as an existing file first -- the one `open` it made with `O_CREAT`, made without, so an open that finds its file makes the same calls as before (the perf gate's `file-open`) -- and only where no file has the name asks `fs::finish_swap` before it makes one. That looks at each name of `fs::LEFT_BESIDE` and at a restore's `.restoring`, which the sweep beside a file there does not (`lstat`, the names made in one buffer as the sweep makes them):

- Nothing a writer of the name leaves is there -- a directory, a link and a file with a lock file of its own beside it, a database a user named so, are passed over as the sweep passes them: the new database is made, as before.
- The one swap's image (`.taking`, `.compacting`, `.beside`, `.saving`) that reads whole -- alone, or beside side files of those names that do not -- is renamed into the name. Whole: the signature and the counter's head, its body's length patched in -- an image's writer puts a zero there first and the length last, before its sync -- and within the file, and every record from the head to the file's last byte whole, of a kind this version knows, carrying a sum that holds (`engine::not_whole`: read through the handle that follows no link, a window at a time, a record's sum over a mebibyte at once at most, nothing of a large image held in memory). The rename is held to that handle's file first (`still_named`) and made durable as a swap's: the directory synced (`sync_dir`), on Windows through `windows::swap` -- the file flushed through a handle open to write, then its directory, the rename and the opens tried again while another handle refuses them. The opener is told as of a side file removed (`Swept`, its `taken` set; `Swept::said`): `<side>: renamed to <file>, which was not there: the swap a cut left half done, finished with its image, <n> bytes read whole`, in a server's log, a node's, the router's, the shell's stderr and `fennec import`'s output. A file so renamed in is none its caller made, and a caller that takes back a file its open made judges it by `taken` too: `fennec import`, which removes the file a run that fails made (`there_before`, the one-shot and `--follow`), and a node's create, whose failed sync takes its file back (`Tenants::open_as`). Judged by the look before the open, as the #778 review found, each removed the image the open had just renamed in, every write of it with it. The open then goes on as over any file there: a compact's `.sorting` and the parts beside the image go as beside any file, each said after the image; a sync log beside it is applied only by the inode and print it names (`synclog`) -- the retired file's never, as a swap forgets the log before its rename, the image's own where a hand moved the file aside -- and times are read only beside the file their head names (`times.rs`); the lock file stays. A side file cut at a record's end past the body its head names reads whole too, as nothing in a file says how many records followed (a database of 119 bytes, a checkpoint and a write of two records past it, read whole cut at 98 and at 111 and at no other cut): no half swap leaves one, its image synced whole before its rename, so only a hand does, or a disk that lost what it had synced -- or a writer at a swap's name whose file reads whole before it is done: a restore at `.saving` did, an archive's image copied, its head's length in it, then a record a write, and was taken in cut as it wrote (#782's review), so a restore writes at `.restoring`, which the open never takes in, and renames its file to `.saving` once it is done. Among several side files it takes in nothing the rule of one image did not (below).
- Anything else is refused -- no image that reads whole, two that do, a `.sorting` or a `.restoring` with no image -- naming the file and each side file, whether it reads whole and why not, nothing made and nothing removed (`Error::Corrupt`: `<file> is not there, and beside it <side> (<n> bytes): reads whole; <side> (<n> bytes): does not read whole -- <why>; <side> (<n> bytes): a compact's scratch, no image. More than one reads whole, and a swap renames one image in, never two, so this open made no file there and removed nothing: rename the image that is the database to <file> to open it, or remove what is beside it to begin a new one`; with none whole, `None reads whole, and a swap renames only an image it synced whole`; with a `.sorting` alone, `No swap renames a .sorting in`; a restore's file is said `a restore's file, cut before it was done: never renamed in`, and with no image beside it, `A restore renames its file in only once it is done, as .saving, so this open made no file there and removed nothing: run the restore again, or remove what is beside it to begin a new one`). A `.restoring` beside the one image that reads whole stays where it is, as no sweep knows the name: the restore's next run writes it anew. A person decides, told which one reads whole: the refusal up to #778's edges named the side files and not which, and one that reads whole beside a part was refused, the server not started.

*Why the image is the database.* A swap renames only an image it synced whole, and holds the database's write lock across it: a compact beside the database copies in the writes made while it wrote its image, round by round and the last under the write lock, then patches the head, syncs and renames (`finish_beside`), so the image holds every write acknowledged before the rename began. None is acknowledged after it until it is done: `swap_in` ends with the rename made durable -- on Windows the file and its directory flushed -- and a write after it is answered durable only once a flush covers it, which a disk that keeps the order of its writes keeps only with the rename's second step before it. So where half of the rename stands, the image beside the name holds every acknowledged write, and renaming it in is the swap finished as it would have finished.

*Why the one that reads whole among parts is the swap's.* A swap renames under the database's write lock -- a checkpoint's or a compact's `.compacting` (`rewrite_with`), a compact beside's `.beside` (`finish_beside`), a follower's `.taking` (`swap_in`) -- and another writer may be part way through a side file of its own with none held: a compact beside the database writing its `.beside` round by round, a follower streaming its primary's image into `.taking`. The #778 review ran `checkpoint` and `adopt` inside `maintain_with`'s `during`, each answered, and `a_checkpoint_cut_while_a_compact_beside_wrote_is_finished` builds that state through the engine. A cut in the swap's rename then leaves the swap's image, synced whole, beside the other's part. The part was never renamed -- no swap renames a file it did not sync whole -- and holds nothing acknowledged that the image lacks: a compact beside answers once its own rename is durable, and a follower's image is no client's write. So the one that reads whole is the swap's, taken in; the parts go with the open's sweep after it, each said. Two that read whole are refused: one swap was halved, and nothing says which.

What `not_whole`'s limit -- a side file cut at a record's end past the body its head names reads whole -- does to this: under a cut alone the swap's image reads whole, so a part that passes too makes two, refused -- a refusal where the image could have been taken, never a wrong take-in. A part passes only where its head was whole before its writer's sync: a follower's `.taking`, whose head comes off its primary with the length in it, cut at the image's end before its follow record; a `.beside` or a `.compacting` has its length patched last under the write lock, which no other swap's rename holds at once; a restore's file passes as it is written, which is why it is written at `.restoring`, a name the open never takes in, and is at `.saving` only done. And where a hand removed the file, the one file that reads whole among the rest is the very file the rule of one image took in alone beside the name: the parts change nothing it would take.

*How the open tells a half swap from what else leaves a side file beside a name gone.* By the images alone: a half swap leaves one image that reads whole, beside whatever another writer had not finished, and every other way leaves what the open can tell or what it may take.

| How | What is beside the name | The open |
|---|---|---|
| NTFS's replacing rename half applied at a power cut (POSIX semantics, a served file held open) | the swap's image, whole | taken in, said |
| A classic rename over a file (`MoveFileExW`: FAT32, exFAT, a share; no log) cut between its two directory writes | the image, whole | taken in, said |
| A crash while the image was written, then the database removed by hand | a part of an image (its head unpatched, or past its bytes, or a record cut short, zeroed or stale) | refused |
| A crash after the image was synced and before its rename, then the database removed by hand | the image, whole | taken in, said: the database as the rewrite made it, every write the file held when it began; what the hand meant is a person's to say, and the line says what was done |
| A replica's `.taking` whole before its follow record was appended (a kill between the image and the record), then the database removed by hand | the primary's image, whole, no follow record | taken in, said: a database that follows nothing, a primary's copy a person points at its primary again |
| A half swap of an empty database's checkpoint: no collection, a 25-byte image whose head says no body | the image, its head with no length | refused: no data is at stake, and a person removes it |
| A new database's first open | nothing | made, as before |
| A new replica's first image | its file, made by its open before the image arrives (`.taking` is beside a file) | as before |
| `.save` to a new name, cut before its rename (a rename over no file is one step) | `.saving` whole, or a part | the save finished; a part refused |
| A compact's scratch beside a name gone | `.sorting`, alone or beside an image | alone refused; beside an image whole, removed after it |
| A node's install cut before its rename (`.importing`; an install renames over no file, 409 where one is) | `.importing`, whole or a part, never answered | not looked at by the open; a node's start removes it, as before |
| A swap under the lock (a checkpoint, a compact, an image adopted) halved while a compact beside the database wrote its `.beside` or a follower its `.taking`, no lock held | the swap's image whole, and the other writer's part (a head with no length, or a body cut short) | the image taken in, the part removed after it, each said; refused up to #778's edges, the server not started |
| The same, the follower's `.taking` streamed to its image's end, its follow record not yet written; or two whole images put there by hand | two side files that read whole | refused, each said to read whole |
| `restore --force` over a file, or a restore into a new name, cut in its rename (NTFS's two steps; a classic rename on FAT32, exFAT or a share) | `<file>.saving`, the restored database whole and done | taken in, said; at `<stem>.restoring` (an unsealed backup's `<stem>.tmp`), which no open looked at, an empty database was made beside it and a server came up empty with no line said |
| A restore killed, cut or failed (a change the archive lacks) as it wrote its file, or written and not yet at `.saving`, the name gone | `<file>.restoring`: the archive's image and the writes copied so far, which reads whole from the image's last byte on, or a part | refused, said `a restore's file, cut before it was done`, nothing made: the restore was never answered. The restore run again writes it anew and says so, with no `--force`, where it is all that is beside the name (`fs::restore_left_alone`); beside an image or a compact's scratch, which a refusal keeps, it is refused until given `--force`. Written at `.saving` as #782 first had it, the open took it in as the database, "finished" (the review: 89 704 rows of 300 000, and a failed restore's 0) |
| The same beside the one image that reads whole (a restore `--force` cut over a name a swap had left half done) | the image, and `<file>.restoring` | the image taken in, said; `.restoring` left, as no sweep knows it, for the restore's next run |
| A restore cut as it wrote, beside a file there | `<file>.restoring` | not looked at: the file there is the database, as before the restore; the restore's next run writes it anew |
| A restore cut between its file done and its rename over the file, beside a file there | `<file>.saving`, whole | removed by the next open, as any side file, said |
| A restore cut in its own checkpoint's rename | `<file>.restoring.compacting` (no side name of `<file>`'s) | not looked at by the open of `<file>`; the restore's next run removes it, its open of `.restoring` sweeping |
| `backup` over a file cut in its rename (`--force`; a classic rename, or NTFS's two steps where another handle held the old backup) | `<file>.copying` whole, a backup's file -- sealed, or the database itself | not looked at; the backup was never answered, and run again -- no `--force` where the name is gone -- writes it anew, the part removed said, and renames it; the primary still holds what it copied, and a hand may rename it instead |
| A node's create, install or promotion, `restore` or `backup` without `--force`, or `restore --tenants`, over a name gone beside a whole image | the image | finished under the file's lock, said; the caller answers as for a database there (409; exit 2 "is there already"), a promotion promotes the copy |
| The same over what a refusal kept: a part, two whole images | the side files | refused in the open's words (500; exit 2, "or give --force to replace what is beside it"), kept byte for byte; before, the caller put its file there and the next open removed them |
| `restore --force` or `backup --force` over what a refusal kept | the side files | replaced by the person's word: the file put at the name, the next open removing what is beside it, each said |
| `.save <file>` over a name gone beside a whole image | the image | finished under the file's lock and said, then written over, as `.save` writes over a file there unasked |
| `.save <file>` over what a refusal kept | the side files | refused in the open's words (`could not write it: ...`), kept byte for byte, no file made; before, the save put its file there and the next open removed them, whole images among them (#782's review) |

*A node.* A node lists its tenants by their files, and as it starts removed every side file beside a tenant's name, under the tenant's lock, whether the file was there or not (`sweep_left`): a tenant in the half state lost its image there, before any open, and was no tenant after. Now, under that lock, a tenant whose file is gone has what is beside it judged as its open judges it, first (`tenants::finished`): the image renamed in, the line logged in the open's words, and the tenant listed by its file from then on; a refusal logged once, everything beside it kept, the tenant none until a person decides; `.importing` alone goes as before. A create of a name gone meets what is beside it first, under the tenant's lock and before it puts the name's identity and hook secrets away (`tenants::half_swapped_held`; [tenants.md](tenants.md#scaling-out-by-tenant)): the swap finished, the tenant there -- 409 "already exists", which a router takes as the tenant placed -- or refused in the open's words, 500. Taken by the create's open, as the review found, the image answered as a new tenant holding the old one's rows. An install meets it as a create does, under the lock it holds from before its image is taken, and a promotion of a copy whose file is gone where it answered 404: the swap finished and the copy promoted, or refused in the open's words, which a failing-over router logs with the tenant left where it was placed ([tenants.md](tenants.md#scaling-out-by-tenant)). Any other request for a tenant whose file is gone is answered 404 as before, the open never asked: a node meets the half state at its start and wherever it would make or promote a tenant's file.

*Whatever else puts a file at a database's name.* The open is not the only writer of a name. As #778 left it, a node's install checked `path.exists()` alone, the shell's `restore` and `backup` without `--force` a file at the name, `restore --tenants` the same, and each put its file beside what a refusal had kept for a person; the next open of the name then removed it, a whole image among it. Each now meets the state first, under the file's lock, as a node's create does: `finish_swap` finishes a swap whose image reads whole and the caller answers as for a database there -- an install 409, `restore` and `backup` exit 2 "is there already", `restore --tenants` "is there already: restore into an empty directory" -- the take-in said; what the open refuses refuses the caller in its words (an install 500; `restore` and `backup` exit 2, adding "or give --force to replace what is beside it"), every side file kept. `--force` is the person's word: it replaces what is at the name, and the next open removes what is beside it, each said. A router has no such word: it never writes over a file it cannot account for, and an operator renames or removes what the node kept ([tenants.md](tenants.md#scaling-out-by-tenant)). `.save <file>` writes over a file there unasked by design; over a name gone it meets the state first, as `restore` does, with no `--force` of its own: a whole image is finished and said, then written over as a file there is, and what the open refuses refuses the save in its words (`could not write it: ...`), every side file kept. As #782 first had it, the save wrote by the name alone, and the next open removed what a refusal kept, two whole images among them (the review's). `fennec import` into a new file, a replica's seed, the native library and the router's own file reach the name through the open.

*A restore's file.* A restore -- from an archive (`Archive::restore`) or a sealed backup (`unseal`) -- writes the database at `<file>.restoring`, opens it to fork it and checkpoints it there, syncs it, renames it to `<file>.saving` once it is done, and renames that over the file, holding `<file>.lock` throughout. It wrote `<stem>.restoring` and `<stem>.tmp` (`with_extension`), names no open looks at: a cut in its rename that left the name gone left the restored database there, and the next open made an empty database beside it, a server coming up empty with no line said. #782 first wrote it at `.saving` from the start, and its review showed why that cannot be: a restore's file reads whole long before it is done -- the archive's image is copied with its head's length in it, then a record a write, and `not_whole` passes a file cut at any record's end past the body -- so a restore killed at 1.5 MB was taken in by the next open as the database, "finished", 89 704 rows of 300 000, and one that failed on a change the archive lacked as its image alone, unforked both; a script that restores where no file is and then starts a server served it. Now a whole `.saving` beside a name gone is a restore done, finished as a swap's image is, and said; a `.saving` part is refused; one beside a file there is removed as any side file is. A `.restoring` beside a name gone is never taken in, whole or not: with no image beside it the open refuses it -- "run the restore again" -- where an empty database would stand beside a restore's file; beside the one image that reads whole it stays, for the restore's next run, which writes it anew; beside a file there it is not looked at (`a_restore_cut_in_its_rename_is_finished_by_the_next_open`, a test build cutting it as it wrote, before it was done and before its rename, and a restore failed on a change missing; `fs::swapped::tests::a_restores_file_is_never_taken_in`). `restore` run again writes it anew where it is all that is beside the name, said (`<file>.restoring: a restore's file, cut before it was done (<n> bytes): written anew`): it is that restore's own scratch, never a database, so nothing of it waits for a person, and the open's refusal tells its reader to run the restore again. Refused there too, as the fix round first had it, a restore killed and run again exited 2 until given `--force` -- the flag that writes over a database, which a script that restores and tries again should not need -- where the restore before #782 wrote over its `<stem>.restoring` unasked. Beside an image or a compact's scratch the restore's file is not alone and `restore` refuses in the open's words; `--force` writes it anew. Its rename to `.saving` is a rename to a name beside the same file, made durable by the directory's sync after the rename over the file; a cut before that sync leaves `.restoring` done, refused -- a refusal where the restore could have been taken, never a wrong take-in. `backup` writes `<file>.copying` (table above), which no open looks at: its file is a copy of a running primary's database, which still holds it, and the command run again finishes what a cut left. Up to v0.2.0 that was `<stem>.tmp`, a name of another file's: a backup into `app.fennec` removed the `app.tmp` beside it unsaid -- a database another server had open among them, which went on answering 200 and came up empty at its next start -- and one into `app.sealed` beside it wrote the same side file. Both side files are named by `archive::side_of`: what a cut left there goes by `fs::remove_left`, said there alone and in one line, a restore's file or a backup's, and one with a lock file beside it, a database a user named so, stays, the copy refused naming it -- before the file's lock is taken where nothing is at its name ([engine.md](engine.md#single-writer)) -- (`a_copy_leaves_the_files_beside_its_own_as_they_are`). So is a restore where such a database is at `.saving` (`archive::sides_free`): asked with `.restoring`, before anything is written, and again before the first rename, since a restore takes a while and that rename goes over what is there (`a_database_made_at_a_restores_last_name_as_it_runs_is_kept`). Rejected: `.restoring` in `LEFT_BESIDE` -- a sixth `lstat` at every open of a file that is there, which pays nothing for this; it is looked at by `finish_swap` alone, where the name is gone. A head written with no length until the restore is done: the restore opens its file to fork and checkpoint it, which needs the head, and a file taken in unforked would carry its primary's history.

*Rejected.* The retired swap ([windows.md](windows.md#3-durability-on-ntfs), decision 3): the old file renamed to `.retired`, then the image in -- two renames and their flushes a compact on Windows, and an open must finish or undo a half of either all the same. A marker a swap writes -- a record or a file saying the image is whole: a change to the file format or to what a swap writes, where the image's patched length and its records' sums already say it. Taking a side file in by its size, its date or its name alone: a guess, which a crash's part of an image beside a database removed by hand would win. Making the empty database and leaving the side file: an empty database served where the data lies beside it, which the next writer's sweep removes.

*What it costs.* An open that finds its file: nothing -- the same `open`, `O_CREAT` dropped, the same calls to the allocator. A new database's first open: the `open` that finds no file, six `lstat`s of the side names -- `LEFT_BESIDE`'s five and a restore's `.restoring` -- and one buffer for their names, more than before -- once a database. A node's create: those, and the tenant's lock taken once more before its open takes it -- against the file's and the directory's fsyncs it answers after. An open that takes an image in: every byte of it read once, the rename, its flushes; beside a name gone, every image among the side files is read once -- each opened, read whole or to the first record that fails -- where #778 read one and refused two unread, once a name. An install, a promotion that met no file, `restore` and `backup` without `--force`, `restore --tenants`, a `.save` over a name gone: the six `lstat`s -- a promotion's asked with no lock, then again under the tenant's lock only where something is beside the name -- once each, beside the image they take or the database they write. The browser module: nothing, `finish_swap` is not built for wasm32.

*Tests.* `fs::swapped::tests`: the take-in's rename made durable -- the directory synced once, on Windows the file and its directory flushed (`fs::synced_here`), nothing where nothing is beside a name -- and held to the file read, another put at the image's name between its read and its rename refused, left where it was (`the_take_in_is_durable_and_held_to_the_file_it_read`); each image a swap renames in at its side name, the name gone, opened mapped, in memory and as a server opens it -- every write there, the image gone, `taken` said, the open after a plain one, a look leaving it; the very file a compact beside the database renamed in, with writes made while it ran, at `.beside` with a `.sorting` and the lock file beside it -- every write there, the scratch file removed after the image, the lock kept; a part of an image (cut short, its head unpatched, zeros inside, a byte flipped, empty, no image at all), two images and a `.sorting` alone, each refused by each open, naming both, the files byte for byte, nothing made; a new database, a database a user named so beside a name gone, a file there with an image beside it, a link at a side name and a database's name a link to a file gone, each as before or taken in beside the file the link names. fennec-http's `a_node_finishes_a_tenants_swap_a_cut_left_half_done`, `a_create_meets_a_tenant_a_cut_left_half_swapped_as_there` and `an_open_that_took_an_image_in_takes_nothing_back` (a sync failed after the open took an image in); fennec-cli's `a_failed_import_keeps_the_database_its_open_took_in`, one-shot and `--follow`; fennec-server's `a_server_finishes_the_swap_a_cut_left_half_done`, a `--file` server's and a `--dir` node's log line and every write served. #778's edges: `fs::swapped::tests::the_one_image_that_reads_whole_among_parts_is_taken_in` (`.compacting` whole beside a `.beside` or a `.taking` part, `.beside` whole beside a `.taking` part and `.taking` whole beside a `.beside` part, each with and without a `.sorting`, by each open: taken in, every write there, the parts removed and said, the open after a plain one), `a_checkpoint_cut_while_a_compact_beside_wrote_is_finished` (the state built through the engine), and the refusal test's two images and a part, each side file said whole or not, and a restore's file alone and beside a part; `a_restores_file_is_never_taken_in` (a `.restoring` that reads whole beside a `.compacting` that does: the image taken in, the restore's file left byte for byte); fennec-http's `an_install_meets_a_tenant_a_cut_left_half_swapped`, `a_promotion_meets_a_copy_a_cut_left_half_swapped`, `a_promotion_of_a_name_never_held_leaves_no_lock_file` (with `fs::swapped::tests::anything_beside_is_what_the_look_of_a_name_gone_meets`) and `a_restore_cut_in_its_rename_is_finished_by_the_next_open`; fennec-shard's `a_move_meets_a_target_a_cut_left_half_swapped`; fennec-cli's `a_restore_meets_a_name_a_cut_left_half_swapped`, through the shell and a server's start, a `.restoring` beside a name gone among it (the shell's open and a server's start refuse it; `restore` run again writes it anew, said, where it is alone, refuses it beside a part of an image, and `--force` writes it anew there), `fs::swapped::tests::a_restores_file_alone_is_its_next_runs_to_write_anew`, `a_save_meets_a_name_a_cut_left_half_swapped` (two whole images: the save refused, both byte for byte; one: finished, said, saved over), and `every_tenant_restores_to_a_moment`'s `restore --tenants` into a directory holding a tenant half swapped (a whole image, two). The tests that put side files beside a name to see them removed put the file there first: beside a name gone they are the open's to judge.

## A node's syncs

**A node syncs each tenant on a thread of its own** (`Tenants::sync_every`, `Tenants::sync_each`; fennec-http's `tenants/syncs.rs`). A file's syncer (`run_syncer`) sleeps the interval, flushes under the write lock and fsyncs after it, so a write landing just after a sync took its writes is on disk within the interval and two syncs' own time -- [the power cut](#a-power-cut) holds `--sync 250` to that, a sync allowed 200 ms with the guest's disk in the host's memory: 650 ms. A node's tenants were synced by one pass on `serve_dir`'s loop: every dirty tenant in turn, each flushed under its write lock and fsynced after it, the interval slept from the pass's end (`Tenants::sync_dirty`). A tenant's window was the interval and the whole pass -- every other tenant's flush and fsync, those before it and those after -- so it grew with the tenants a pass synced, and one tenant's slow fsync held up every tenant behind it and the next pass. So did a writer holding one tenant's lock through a spill or a long block, since the pass looked at each under its read lock first, and an idle tenant's close on the loop's thread between passes, a checkpoint of its graphs among it.

**The stall that showed it.** Runs 43696612848 and 43697476087 cut a node of two tenants under `--sync 250` ([below](#a-power-cut)). Its pages came 272 to 282 ms apart at the median, the file guest's 256 to 259 beside them, and a write was handed over 151 to 162 ms after its answer at the median against the file's 132 to 135: each tick carried two tenants' syncs. Once a run the pass stalled. At the first run's second cut `a`'s pages came 717 ms apart and `b`'s 708, in one pass -- `b`'s reader had begun four pages before `a`'s -- the readers' turns 32 and 44 ms at most; at the second run's fifth, 514 and 707 ms, between the 95th and 96th page of each, the turns 42 and 188 ms. Writes were handed over 772 and 734 ms after their answer, past the 650 ms bound, where the file guest's longest over the same runs was 373 ms. Both tenants' gaps stretched in the same pass: the pass was held up, not one tenant's reading. A green run uploads no server log, so what held it -- one tenant's fsync of its file where its sync log began a generation, the runner's disk under `blklogwrites` (the first run's stall came in a boot it logged), the host itself (its reader 188 ms late at the second) -- is not known; what the pass did with it is: every tenant behind it and the next pass waited it out.

**Now.** A thread of the node's (`fennec-syncer`, started before the listener's thread under `--sync <ms>`) wakes every interval and looks at each open tenant under `try_read`: a dirty one not already syncing is queued for a sync thread (`fennec-sync`), one whose lock a writer holds queued unlooked at, and the thread goes back to sleep without waiting for any. A sync thread runs the pass's own sync (`sync_now`): the flush under the tenant's write lock, the fsync after it, no stream waited for, a failed fsync handed to `Database::fail`, so a storage error stops the tenant's writes as before. A thread is made only where more tenants wait than threads are free, at most 16 (`syncs::THREADS`), and waits for the next once its tenant is synced. A tenant still queued or syncing at a tick is passed over (`Tenant::syncing`, let go however its sync ends), so no tenant waits for another's sync, nor two syncs of its own pile up: its next sync comes with the next tick, an interval after the tick that began the last, where a file's comes an interval after its last ended -- a tenant's window is a file's, or less. A slow tenant holds one thread; a writer's long hold of one tenant's lock holds that tenant's thread alone; an idle close and its checkpoint, on the loop's thread, hold no sync. The pass in turn stays for a caller that must see the writes down before it goes on: Windows' shutdown, which syncs before each of its waits (`before_the_deadline`). The shutdown is [the one shutdown](#the-one-shutdown) still: the loop's thread looks at the flag every `LOOK`, ends the held writes and the connections while the syncs go on, then syncs and checkpoints every tenant under locks it keeps to the exit (`Tenants::shutdown_with`); the syncer queues nothing once that began (`shutting_down`), and the shutdown ends the sync threads before it keeps a tenant's lock (`Syncs::close`): nothing more is handed over, what was queued is let go for the shutdown's own sync, and a sync under way is waited for. Left running, one reached for a lock the exit keeps -- handed over by a tick in flight, its look finding the lock taken -- or for the write lock again to note a failed fsync, and waited for good, holding its tenant. A sync's panic, or the syncer's, is caught and stops the node through that shutdown, as the scheduler's does; on the loop's thread it ended the process with no final sync of any tenant.

**Measured** (`make node-sync-bench`: a node of N tenants, each written 100 times a second -- 50 for 64 -- by a process of its own, its pages and its writes' handover read from `/_changes` as the rig reads them, over 20 s; main's build and this one in turns, two rounds, the ranges below; an M1 under macOS, whose `F_FULLFSYNC` takes some 4 ms, its 1-minute load at 28 to 180 from other work throughout -- it never fell under 10 -- so these are the two builds side by side under the same noise, not an idle machine's):

| a node of | pages apart, main: p50 / p99 / max (ms) | this build | handed over, main: p99 / max | this build |
|---|---|---|---|---|
| 2 tenants | 264-270 / 273-323 / 274-336 | 255-256 / 285-348 / 293-355 | 278-302 / 291-360 | 276-286 / 311-373 |
| 8 | 301-304 / 358-381 / 371-397 | 256 / 283-297 / 300-526 | 334-339 / 404-406 | 281-303 / 312-543 |
| 32 | 415-419 / 526-528 / 537-571 | 255-257 / 312-349 / 347-415 | 473-489 / 554-689 | 300-331 / 375-445 |
| 64, 50 writes a second each | 565-614 / 706-1 203 / 729-1 274 | 257-258 / 446-470 / 617-784 | 658-1 095 / 749-1 310 | 414-433 / 651-806 |
| 8, one putting a 17 MB batch a second, each a spill under its lock | 293-297 / 559-631 / 578-659 | 256 / 278-287 / 286-295 | 449-509 / 585-674 | 281-286 / 301-314 |
| 8, one putting 512 KB batches back to back | 308-318 / 368-421 / 391-429 | 256 / 294-301 / 300-324 | 344-398 / 425-464 | 295-298 / 324-358 |

A pass's tenants added to every tenant's gap -- 2 tenants 8 to 15 ms at the median, 8 tenants 45 to 48, 32 tenants 158 to 164 -- and one slow tenant's spill under its lock to every other's p99 (559 to 631 ms); synced each on its own, every tenant's median gap is the interval and a few milliseconds, as a file's, whatever the count or the slow tenant beside it. The slow tenant's own writes waited for its own syncs either way (handed over 1.8 to 2.9 s after their answer with a spill landing each second). The one 526 ms gap at 8 tenants was one run's alone, at a load of 49.

**Rejected.** Syncing a pass's tenants at once and waiting for them all keeps the next pass waiting for the slowest: one slow tenant still holds every other's next sync. A thread for each open tenant, a file's syncer apiece, is a thread for every tenant a node holds open -- thousands -- to give what a few threads give. Each tenant due its own interval after its last sync ended, `run_syncer`'s own count, starts no sync sooner than the tick does: a sync ending within the interval is followed at the next tick, sooner than an interval after its end, and one running past it at the first tick after, sooner again.

**What it costs.** A thread more under `--sync <ms>`, the syncer, and up to 16 sync threads, made only where more tenants wait than threads are free: a node of a few busy tenants holds a few. Each tenant is fsynced once an interval, as a file is, where the pass fsynced it once an interval and a pass: at 32 tenants a page every 255 to 257 ms against 415 to 419, some 60 % more fsyncs a tenant, each covering fewer writes. No write waits on a sync, so the writes go as fast: back to back (`--rate 0`, three writers a tenant, three rounds), a node of 8 tenants took 8 237 to 8 945 writes a second against main's 6 998 to 8 661, and a file's server, whose syncer this leaves as it was, 4 615 to 5 214 against 4 332 to 6 753 -- the spread of a machine at a load of 19 to 86, no difference beyond it. Written back to back, the tenants' tail stays: pages 458 to 470 ms apart at p99 and 556 to 566 at most, against main's 391 to 524 and 429 to 599, at the median 255 to 257 against 287 to 292. Two changes for that tail were measured and left out, a node of 8 tenants written back to back by four writers each, three rounds a pair: the sync thread's look and flush under one write lock, its look under the read lock first waiting behind every writer queued (the lock lets a waiting writer go first) -- pages 369 to 436 ms apart at p99, against 337 to 372 as built -- and a tick that found a tenant syncing made up by its thread as that sync ends, 351 to 1 083 against 357 to 412 without it: neither moved it, the machine's own contention, its load 32 to 60, setting it. The code: 11.6 KB of `__text` on macOS arm64 (4 886 656 to 4 898 304 bytes), and the Linux release binary 8 264 272 to 8 297 040 bytes, its segments rounded to pages.

**Held by** fennec-http's `a_tenant_slow_to_sync_holds_none_of_the_others` -- one tenant's fsync held by the test between its flush and its fsync, the others' writes waited for on their feeds as `/_changes` reads them, a tick passing the held one over -- and `a_tenant_whose_writer_holds_its_lock_holds_none_of_the_others`, the test holding one tenant's write lock as a spill would: each failed at its 30 s bound against the pass in turn run on one thread, and passes. fennec-server's `a_nodes_interval_sync_flushes_each_tenant_in_background` holds the node's start to the syncer: three tenants' writes leave the node's buffer under `--sync 50` with no shutdown and no further write. On the rig, run 43703173704 cut a node of four tenants, each held to the window: pages 248 to 254 ms apart at the median, a write handed over 577 ms after its answer at most ([below](#a-power-cut)).

**A slot busy at the tick.** The tick listed its tenants without waiting for a slot's lock (`open_tenants`, `try_lock().ok()?`), meaning to pass over a slot opening or closing; but a request naming a tenant holds that lock for a moment on its way in (`with_slot`, which takes the registry's mutex beside it), so a tenant a request touched at the instant of a tick was passed over whole, its acknowledged writes on disk an interval or two later than this section says. hunt-sync-disk, an experiment on the [power cut](#a-power-cut)'s rig that was never merged -- the node of four under `--sync 250`, the guest's `fdatasync`s and the syncer's sleeps timed by bpftrace, the data disk's image on the runner's disk or in the host's memory, eight runs (47666713680 to 47669632683) -- found a tenant not synced at a tick at 33 of 11 454 tenant ticks on the disk and 41 of 11 397 in memory (0.29 % and 0.36 %), three times in memory at two ticks in a row, the `fdatasync`s on either side some 12 ms and the syncer's sleeps 250 ms: not the disk. Read against the client's own events, 30 ticks on the disk and 40 in memory passed over a tenant with acknowledged writes waiting, 173 to 728 of them. Run 47669521928, the memory arm's fourth cut, tenant `b`: synced 44.334 s into the guest's clock and next at 45.086; the ticks at 44.584 and 44.835 synced `a`, `c` and `d` and not `b`, 697 acknowledged writes of `b`'s waiting at the second, its pages 784 ms apart and a write handed over 829 ms after its answer, that arm's longest. The trace times no lock, so the other candidate, a tenant still syncing (`Tenant::syncing`), was read from it too: at 56 of the 80 ticks a second count found, the thread that had run the tenant's last sync began another tenant's within 10 ms of the tick or before it, its run over and the mark let go, and at the other 24 that sync's `fdatasync` had ended 220 to 616 ms before the tick, where a page reached its reader 36 ms after its `fdatasync` at the median. Now a tick answers the slots it found busy, and the syncer's thread looks at them again within the interval, 1 ms after the tick and at waits doubling to the next (`look_again`, `syncs::AGAIN`), each a `try_lock`: a slot opening or closing stays passed over and holds up neither the clock nor a sync thread, a tick that finds no slot busy does what it did, and a request's path is as it was -- no lock, no atomic write more. Every look takes a slot whose lock a panic poisoned as it stands (`Slot::look`), as `with_slot` takes it: passed over, its tenant was synced by no tick again, nor counted by `stats` or closed when idle. Rejected: waiting for the slot's lock -- in the tick, a slot opening a large file held every tenant's next tick for seconds; on a sync thread, a node's start opening many tenants at once held the 16 threads while dirty tenants waited -- and a list of the open tenants kept apart from the slots, changed only by an open and a close: a tick's clone of a tenant taken outside its slot's lock lands between a close's look at who holds the tenant (`Arc::strong_count`) and its end, and the sync it starts holds the database past the close while the next request opens the file again, two instances over one file. Held by fennec-http's `a_tenant_whose_slot_a_request_holds_at_the_tick_is_looked_at_again`, the slot held as `get` holds it across a tick, looked at again while held and once let go, which fails where the tick drops the busy slots, as main's did; `the_syncer_looks_again_at_a_busy_slot_before_its_next_tick`, the syncer's own thread at a 2 s interval, the slot let go as the tick marks the other tenant, before that tenant's fsync: on main's syncer the tenant was on disk 2.0 s later, at the next tick, and where the thread never looks again the same; and `a_tenant_whose_slot_a_panic_poisoned_is_synced_at_the_tick`, a slot a request's panic poisoned, still serving its tenant, at a tick -- it fails where a look answers a poisoned slot busy, as main's tick did.

**On the rig since.** Four runs of the same experiment on the fixed server (branch `hunt-node-tick`, never merged: 47679614259, 47679627491, 47680474316 and 47681161681), the node's two arms alone, 20 cuts and 80 tenant loads an arm: no tick passed over a tenant with acknowledged writes waiting whose last sync had ended. The ticks at which a tenant was not synced and none of its syncs was under way, 28 on the disk and 22 in memory, all came before its first acknowledged write or after its load; six more, all on the disk, passed over a tenant still syncing, as the rule says -- two ticks of run 47679627491's fourth cut, `a` and `d` at both and `b` and `c` at the first, 308 to 892 acknowledged writes waiting behind `fdatasync`s of 456 to 557 ms begun at the tick before; the experiment's own count, a tenant's next sync called more than 400 ms after its last ended, was 0 of 5 556 on the disk and 1 of 5 585 in memory, whose pages came 279 ms apart (a sync before its load's matched to a page), where the same script read 34 of 11 617 and 41 of 11 557 in the eight runs before. The syncer looked again after 59 ticks: 48 found the slot free at their first or second look, within 3 ms of the tick, one had looked three times (7 ms) when the power cut came, and 10, at tenants opening as the server started, 11 to 47 s before the first write, looked 4 to 7 times -- two the whole 127 ms, eight until the open ended, 15 to 70 ms after the tick -- the next tick on time. In memory a tenant's pages came 251 ms apart at the median and 314 at most, where the eight runs before had 784, and a write was handed over 344 ms after its answer at most, against 829. On the disk the longest, 800 and 841 ms, are that fourth cut's: every tenant's `fdatasync` begun at one tick took 456 to 557 ms, and the two ticks after it, on time, passed over the tenants still syncing (the six above): the runner's disk, as before. On a laptop (`make node-sync-bench`: 2, 8, 32 and 64 tenants written 100 times a second each, 20 s a run, main's build and this one in turns, two rounds, an M1 under macOS at a 1-minute load of 3.4 to 5.9 from other work) the two builds' pages came 255 to 258 ms apart at the median and 265 to 301 at p99 alike, writes handed over 271 to 302 ms after their answer at p99; main's longest gap was 507 ms at 8 tenants and 516 at 64, a tick passed over on this machine too, where this build's longest was 268, 290, 324 and 327 ms and its longest handover 358 against main's 546.

**A slot held for seconds.** A tick looks at a busy slot again for the rest of its interval and never waits for it, which is enough for a request's moment on it; but a delete, a follow and a router's take-back of a file (`Tenants::reclaim`, an attach's) wait under the tenant's slot for a request still running on it -- `release`, up to `RELEASE_WAIT` (5 s), then a 409 that leaves the tenant open -- and so does a move's last step, its source's delete. Every look found the slot busy meanwhile, and the writes the tenant acknowledged before reached the disk only once the wait ended. On main, a write answered and a delete waiting behind the test's own hold on the tenant, the syncer at 10 ms and at 250 ms: the write was on disk 5.01 and 5.02 s after its answer, the delete having answered 409 first, where this change puts it there 22 and 265 ms after it, the delete still waiting (a probe run beside `a_tenant_whose_slot_a_delete_holds_is_synced_while_it_waits`, below, an M1 at a 1-minute load of 3). Under `--sync 250` a power cut in that wait would take five seconds of acknowledged writes, where [the power cut](#a-power-cut) holds a node to 650 ms; the rig's load deletes nothing, and no run met it. The other holders of a slot wait for no one: `hold_tenant` waits for a file's lock (`hold_within`) only under a slot whose tenant is closed -- an open, a create, a delete past its release, whose tenant's drop synced it -- and a close, which leaves a tenant anything else holds, syncs the tenant it closes itself (the feed's sync, the scheduler's, a checkpoint under the write lock, the drop's). A follow of a copy already following halts its follower under the slot, which may wait out an image's load, but a copy takes no client's writes and its follower syncs what it lands; the admin routes that write a file beside the tenant under its slot -- a quota, its hook secrets, an identity -- hold it for that file's write and fsync; and the calls that set every tenant's checks as a server starts (`check_scoped_writes`, `set_calls`) take its write lock under the slot, a writer's hold, which a sync waits for in any case.

*Now* a release lends its tenant to the syncs for as long as it runs (`Tenants::lend`, `syncs::Lent`): a loan is the slot and a `Weak` of the tenant, in a list beside the sync threads (`Syncs::lent`), and a look that finds a slot's lock taken takes the tenant lent (`Tenants::look_at`) -- the tick, a look again and the pass in turn -- a tick handing it over as it hands an open one. A sync holds the tenant while it runs, so the release, which waits for the tenant's holders to let go, waits that sync out as it waits a request out, and drops the loan before it last counts them, under the loan's lock, where a look takes the tenant: none takes it after, and the close that follows is the tenant's last `Arc`'s, as [the registry's rule](tenants.md#scaling-out-by-tenant) has it. The slot, `with_slot` and a request's path are as they were -- no lock and no atomic write more -- and the loan's lock is a leaf, taken by a release under its slot and by a look with no slot's held. A release waits out at most one sync more, one that took its tenant as the request let go. The pass in turn (`sync_dirty`), Windows' shutdown's before its waits ([windows](windows.md)), listed the open tenants and passed over a slot busy at that instant -- a request's moment on it, a release's wait -- their tenants' acknowledged writes left to the final sync, which the five seconds the system allows may not leave the process to make. It now looks again as a tick at the default interval does, at waits doubling from 1 ms, 127 ms of them in all (`syncs::IN_TURN`), and takes a loan: with no slot busy it does what it did, and a slot an open or a close holds that long costs a pass 127 ms. It counts its waits, not the time since it began: its first look syncs every dirty tenant it finds free, and a first version that counted 250 ms from the pass's start had spent them before any look again wherever those syncs took them -- one slow fsync, or a few tenants' one after another (the runner's `fdatasync`s of 456 to 557 ms, above). The review measured that version: a slot let go 1.6 ms after the pass began, another tenant's sync held 240, 260, 300 and 500 ms, and the pass returned 255 to 516 ms after it began with the let-go tenant's write not on disk; held 50 and 150 ms, it was.

*The shutdown*, its syncs ended (`Syncs::close`), took every slot's lock in turn, so a release waiting under one held the loop there for up to its five seconds: the acknowledged writes of that tenant, and of every tenant after it in the loop, stayed off the disk, the latter taking more meanwhile, their write locks not yet kept. A probe (not committed: six tenants and the held one, a write to each and no syncer, a delete waiting under the held one's slot behind the test's hold on its tenant, each tenant's feed read every millisecond from the shutdown's start), five runs with this change's loop put back to that one: the tenants after the held one in the loop on disk 5.010 to 5.032 s after the shutdown began, those before it 4.6 to 14.0 ms, the held one 5.005 to 5.010 s, the delete having answered 409 first; the review measured the same, 5.011 to 5.026 s and 5.007. It now keeps every slot free as it looks first, its tenant synced and its lock kept as before, and only then waits for each busy one (`Tenants::held_at_the_end`): where the holder lends its tenant -- a release -- the tenant is synced at waits doubling from 1 to 64 ms until the slot is let go, as often as a tick at the default interval would sync it, and the slot is kept within 64 ms of its let-go; a slot whose holder lends nothing -- a request's moment, an open, a close -- is waited for as every slot was. The same probe, five runs: the six on disk 4.6 to 25.2 ms after the shutdown began, the held one 22.6 to 28.3 ms, the delete waiting still (an M1 at a 1-minute load of 2.3 to 2.7). The order changes nothing else: it was the registry's map order, arbitrary, and no holder of a slot takes another slot's lock -- `make_room` and `close_idle` take theirs with none held -- so no order of keeping waits on itself. It costs a `try_lock` in place of a `lock` a slot, and at a busy slot a look along the loans; nothing on a request's path.

*Weighed.* `release` waiting without the slot's lock, the lock the tenant's requests wait on meanwhile: that lock is what keeps one instance per file, so the slot would need a state of its own for a tenant being let go, which every request, a second delete and an open must tell apart and wait out -- a wait and a wake on a request's path. The waiter syncing the tenant itself before it waits and at each of its 5 ms steps: the syncer's policy kept twice, on an admin request's thread -- the interval, which it does not know; `--sync always` and `off`, where it must sync nothing; the `syncing` mark; a sync's panic stopping the node -- and an fsync at every step while the request it waits for writes. The loan keeps every sync the syncer's, at its ticks and on its threads, and adds nothing to a request's path; it costs a list entry and a `Weak` for each release under way, and at a busy slot a lock and a look along a list that is empty but while a release waits: 3 008 bytes of the macOS release `fennec-server`'s `__text` with the pass's looks again (5 204 244 to 5 207 252; the file 7 157 824 to 7 174 336, a 16 KiB page), `look_at` kept out of line, which inlined into its three callers was 576 more. The shutdown's order of slots and the pass's counted waits take it to 3 520 bytes (5 207 764, the file the same page), 512 more than the first version, `lent` and `sync_pending` kept out of line, which inlined were 1 088 more; the tests' holds are a test build's alone. For the shutdown, the pass in turn run before `Syncs::close`: it covers what was acknowledged before the stop, not what the tenants after a busy slot take while the loop waits there -- a server answers on them until their locks are kept -- nor what the held tenant's request writes meanwhile, and it costs every shutdown a pass of its own.

*Held by* fennec-http's `a_tenant_whose_slot_a_delete_holds_is_synced_while_it_waits` -- the syncer at 10 ms, the test's hold on the tenant the request running, a delete waiting behind it: the write on disk while the delete still waits, one the request writes meanwhile too, and the delete done once let go. It fails on main as the delete ends 5.0 s on with the write not on disk, and so where `release` lends nothing or a look takes no loan. `the_pass_in_turn_syncs_a_tenant_a_delete_waits_under` fails with main's `sync_dirty` and where a look takes no loan, and `the_pass_in_turn_looks_again_at_a_slot_a_request_holds` -- the slot held across the pass's first look, the pass held after it (a test's hold, `syncs::held`) for 250 ms as slow syncs hold it, the slot let go meanwhile -- where the pass looks once and where it counts 250 ms from its start. `a_release_waits_out_a_sync_that_took_its_tenant_after_its_count` holds the release between its count of one holder and the loan's withdrawal, where a pass takes the tenant lent and is held in its sync: let go, the release counts the holders again once that sync has ended, its slot holding the tenant still. Returning at its count, it let the delete go on with the sync holding the tenant -- the close no longer the last `Arc`'s, the tenant's drop the sync thread's -- and the test fails; one database per file held even so, the delete's removal waiting for the file's lock (`hold_tenant`). `a_shutdown_keeps_the_free_slots_first_and_syncs_a_tenant_a_delete_waits_under` -- three tenants, the held one the first in the shutdown's order, a delete waiting under its slot, the shutdown's sync of the tenant lent held -- finds every other tenant on disk, then the held one, the delete waiting still. It fails where the shutdown waits for each slot in the registry's order, syncing a tenant lent meanwhile (the first other tenant not on disk), and where it waits for a busy slot syncing nothing lent and with the loop as it was (the shutdown waiting the delete out, 5.10 s on each). The registry is std's `HashMap`, its order a hash's under keys drawn for each process; nothing changes it from the test's pick to the shutdown's look, which the test asserts. The test first named its held tenant before the map had an order and made tenants until one came after it, giving up at 64: the order left the held one last throughout about one run in 620 -- 3 204 of 2 000 000 runs of that loop against std's `HashMap` on arm64, 3 232 on x86_64 (a simulation, not committed) -- and `windows (http)` failed so on 2026-12-14 (run 49192244300); under an order by name, which a hash map may give, it failed every run.

**After the shutdown.** A server exits holding the locks its shutdown keeps ([the one shutdown](#the-one-shutdown)); a process going on past `Tenants::shutdown` -- a test's -- holds databases whose write locks nothing will let go. Dropping the registry then hung for good, 5 runs of 5 with the syncer running, on main too: each tenant's drop took the write lock to sync (`Drop for Tenant`), and the compacter and the sweeper, upgrading their `Weak`s while it waited, parked behind it in `read` -- the process's one of each, every database after them neither compacted nor swept again. The shutdown now marks each tenant it keeps (`Tenant::kept_to_exit`), whose drop syncs nothing: its last sync ran under the lock the shutdown keeps, and no write landed after. The registry's drop says once that it let its tenants go so (`Drop for Tenants`), for a drop by code that is not a test's to be seen; a registry dropped with no shutdown before syncs each tenant as it goes, as ever. Each database is marked before its lock is taken (`held::kept_to_exit`), and the threads working beside the queries -- the compacter, the graph keeper, the sweeper, a linking or warming thread -- pass a marked one over as they upgrade it (`held::beside`), so one something else still holds -- a request or a follower parked at the lock -- parks none of them. A pass that already held the database as the shutdown took its lock waits for it still, as until a server's exit: let go, the lock would let it write after the final sync. *Rejected:* forgetting the slots' tenants on the drop, which kept every database and its file's lock for the process's life, and the compacter met each at its next pass; letting the locks go on the drop, which lets a write land after the final sync. *Costs* an atomic's load as a thread beside the queries upgrades a database, nothing on a request's path. *Held by* fennec-http's `a_registry_dropped_after_its_shutdown_lets_its_tenants_go_as_it_left_them` -- the syncer ticking every millisecond, a hand-over after the shutdown refused, the drop on a thread waited for 60 s at most, which without the mark never returned -- and `a_registry_dropped_without_a_shutdown_syncs_each_tenant`.

## A power cut

**Answered on CI, on Linux too.** `linux-power-cut.yml` is [Windows' power cut](windows.md#the-power-cut)'s counterpart, for what Linux alone does: a durable write there fsyncs [the sync log](#the-sync-log) beside the file and not the file, and the next open puts back what the file lost from it (`synclog::recover`). `tests/synclog.rs` stands in for a crash inside one process -- the process forgotten, the file cut back to the log's start by hand -- and the Windows rig cuts a system that keeps no log, so until this rig no power cut, a kernel's page cache and a disk's lost with it, had reached that path. Seven guests a run, a matrix entry each: one file under `--sync always` on ext4 in each of its three data modes -- `ordered`, as `mkfs.ext4` makes it, `writeback` and `journal` (below) -- and on XFS; one file under `--sync 250` -- the default -- on ext4, held to what that promises (below); and a `--dir` node on ext4 followed by a standby on the runner, of two tenants under `--sync always` and of four under `--sync 250` (below). It runs by hand (`workflow_dispatch`), weekly, and on a push to main touching the durability code -- the paths Windows' runs on, the rig's own files among them, the server's syncer (`fennec-server`'s `durability.rs`), what a primary sends its replicas once an fsync covered it (`replication.rs`) and what `/_changes` hands a consumer as on disk (`cdc.rs`), which the `--sync 250` guest's check reads its syncs from -- never on a pull request, and is not a required check. The node's syncs under `--sync <ms>` are among them: the registry (`tenants.rs`), its sync threads (`tenants/syncs.rs`) and `fennec-server`'s `main.rs`, which starts them ([a node's syncs](#a-nodes-syncs)). A release needs its last run green (RELEASING.md).

**The rig** (`.github/linux-power-cut/`; the load, the check and the replay are `.github/power-cut/`'s, which Windows' rig runs too). The runner's KVM, as Windows'. QEMU runs Ubuntu 24.04's cloud image -- a dated release Canonical keeps, its SHA-256 the one that release's `SHA256SUMS` names, not cached -- set up by cloud-init from a seed disk (`user-data`): one user the host reaches with a key made by the run, nothing installed or upgraded, the timers that would write on their own (apt's, `fstrim`, snapd's) off, every mount of its fstab but the root's `nofail` -- /boot and /boot/efi, which the rig never reads and a boot once failed with ([below](#a-place-taken-and-not-yet-written)) -- and GRUB's recordfail wait -- 30 s at a menu no one sees, after every boot that did not finish -- set to none and put on disk by a clean restart before any cut. The server is this commit's, built as `release.yml` builds the release's (`x86_64-unknown-linux-musl`, the release profile) on a runner beside the guest's first boot and handed over as an artifact: `fennec-server --file /d/t.fennec --http 0.0.0.0:8080 --sync always` (`--sync 250 --cdc` in the default's guest, `--dir /d/n` under `--sync always` or `--sync 250` in the nodes'), its tokens made by the job, copied in as files and read into `FENNEC_HTTP_TOKEN` -- and a node's `FENNEC_ADMIN_TOKEN` and `FENNEC_REPLICATION_TOKEN` -- never printed. `/d` is a disk of its own -- ext4 as `mkfs.ext4` makes it (`data=ordered`), its inode tables and journal written at the making so that nothing initialises behind the cuts, the same mounted `data=writeback` and `data=journal` (`MOUNT_OPTIONS`, held at every mount to what `findmnt` shows, or the cut fails as the rig's: a mount that fell back would test `ordered` under another mode's name), and XFS as `mkfs.xfs` does, a matrix entry each -- and mounted by the rig after each boot, so the journal's recovery is a line the summary keeps (`MOUNT`). Both disks are virtio disks with a write cache the guest must flush (`write-cache=on`: the guest's `queue/write_cache` says `write back`), each image opened `O_DIRECT` on the host, so a guest's flush is the host's `fdatasync` -- of the runner's temporary disk, or for the two `--sync 250` guests of a tmpfs, where their data disk's images and write log are kept so that a sync's own time is the server's and the guest's ([Whose time a sync's is](#a-power-cut), below). A cut is `kill -9` of QEMU: the guest's memory, its page cache and the file system's uncommitted journal go with it, and what the guest handed its disks stays -- but for a write into a cluster QEMU had just allocated in the image and not yet written the table of, a write no flush covered, which a volatile cache may lose too. The rig's own files are synced before the first cut.

**The load and the check** are Windows' (`client.py`, [described there](windows.md#the-power-cut)): five cuts a run, each at a time drawn from 2 to 30 s after the first acknowledgement, seeded by the run, each held to what the check before it found, and each held to landing mid-write: a cut with no write in flight -- none sent before the host's clock read after `kill -9` and left unanswered, the check's `INFLIGHT` lines -- landed between writes and held nothing to one cut short, and fails as the rig's (`RIG`), Windows' cuts too. Under `--sync 250` a write is in flight for well under a millisecond, so a kill may find every writer between two writes by chance (run 43594792647's first cut did, every other check passing), and the cut still held the server to the acknowledged writes no `/_changes` page had covered, which the window checks: there the rule fails only a cut with no write in flight and none of those left (`Check.unsynced`). A denser load would only lower the odds, and counting a write tried just after the kill as in flight would count one that found QEMU gone. What may be beside the file after a cut differs: its `.lock`, unlocked; the sync log (`.sync`); a stopped compact's image, `.beside` or `.compacting`, which the server's open after the cut removes ([above](#files-modes); until #682 the next compact wrote it anew); ext4's `lost+found`; and in a node's directory each tenant's own, its identity (`<t>.instance`) and `schedules.hint`, or the `schedules.hint.writing` it is written again from. And the times (`<file>.times`, [replication.md](replication.md#a-reopened-primarys-records)) only where the server feeds: beside the `--sync 250` guest's file, which `--cdc` keeps a feed of, and beside each of a node's tenants, which keep one for their replicas -- never beside a `--sync always` guest's file, whose server feeds no one and removes them at its open, where they are a file the server does not keep, as any name not listed is. Run 47445368404, the push of 38528a13 and the first after the times came (#715), failed the three guests that feed at their first cut -- `t.fennec.times`, `a file the server does not keep is beside the database` -- on a list that did not know them: the rig's, and the four `--sync always` guests of the same run had none beside their files. Any other file fails the run.

**`--sync 250`, the default.** It does not promise every acknowledged write: the server answers a write before it is on disk, and the syncer (`run_syncer`) sleeps 250 ms after each sync, takes the write lock long enough to take what was written, lets it go and fsyncs. A write landing just after a sync took its writes waits out that sync, the sleep and the next, so a cut may take what was answered within 250 ms and two syncs' time of it, and nothing answered before. The guest's server runs with `--cdc`, which keeps the feed a primary keeps for its replicas and hands a consumer only what an fsync covered (`Tee::flush` marks it durable once the fsync returned): it changes nothing the file holds -- its one cost on disk, an fsync of the file as the open finds it, has nothing to cover after a power cut -- and lets the rig see each sync. A thread of the client reads `/_changes` as a long poll and notes when each page's head came and what it held, before any writer starts. The check holds the database to three things beside a file's (whole documents, a batch all there or none, a keyed write there at most once and replayed where it is). Every write a page held is there, whatever its answer said. Both bounds the syncs are held to come from one number, a sync's own time (`SYNC_OWN`, 200 ms, or the rig's own where it gives one: `--sync-own-ms`): from the syncer's wake after its sleep to its page in the reader's hands -- the writes taken under the lock, the fsync, the page's way to the reader and the reader's turn, as long as a turn takes -- read on the host as a page's arrival less the newest answer among its writes. A page comes a sleep and a sync after the one before, so no acknowledged write may wait for a page more than 250 ms and one sync's own time past the one before it, nor at the cut past the last: 450 ms (`ceiling`), each wait counted from the later of the page that began it and the first acknowledged write that page had not handed over -- a server with nothing to sync hands no page over, so a stretch no write waited through is no late sync (an idle second read as one, in the history below). Nor is the host stalling the reader: of a turn past 100 ms (`READER_TURN`), the part inside a wait is taken off it where the page after it held no acknowledged write sent after its request, so that it may have been on disk when asked for (`stall`) -- *The reader's stall is the host's*, below. A write landing just after a sync took its writes waits out the rest of that sync, the sleep and the next, so an acknowledged write gone was answered no longer before the cut than 250 ms and two syncs' own time: 650 ms (`loss_bound`); the host's clock, read before the kill -- earlier than the guest's end -- and at a write's answer -- later than its landing -- only shortens the span measured. Within the ceiling a loss past the bound is a write no sync took, which the pages coming on time do not show; that is what the bound holds beside it. Both stand against a syncer stopped or stuck, which loses every write since its last page and more each second it stays, and the ceiling against a tick that passes a node's tenant over, its pages two intervals and a sync apart. Neither is set to the runner's disk: the guest's data disk and its write log are in the host's memory (`vm.sh`'s `DISKS`), a sync's own time there the server's and the guest's, and a guest on the runner's disk is given that disk's own, 750 ms -- why, how 200 was chosen and what it leaves to spare, and the numbers before it (a sync allowed 200 ms by the window and 750 by the ceiling, then 750 by both) are *Whose time a sync's is*, below. And at the median the pages must come no more than 350 ms apart, a median sync's own time allowed 100 ms (`SYNC_MEDIAN`), the median taken over the gaps an acknowledged write waited through whole: a few slow syncs leave the median where it was, and a syncer late at every sync -- every 400 ms, whose pages stay under the ceiling and whose losses under the bound -- fails it at every cut, the sensitive rule of the three. None of these numbers is read from the pages being judged. The first version of this check read its bound from them -- the longest of the last four gaps and the gap open at the cut, less 250 ms each, and 50 ms of slack -- and the bound grew with the stall it was to find: #627's review fed it a syncer stopped 3 s before the cut, its acknowledged writes lost from 3.0 s before it, which passed against 3 058 ms, and one syncing every second, its writes lost from 907 ms before the cut, against 1 708 ms. `test_client.py` holds the check to failing both, a syncer every half second, one every 400 ms and one stuck for a second and a half mid-load, a tick that passed a tenant over -- beside turns of 90 ms, and while the reader stalled 300 or 410 ms and the server held its request -- and a write no sync took, and to passing two slow syncs as the second run met them, a reader stalled 400 ms, 450 and 1.5 s with its page on disk, and 400 ms with its page coming 150 ms after the request, two of 190 ms, and the slowest syncs of #772's server in memory -- run 47650231608's fifth cut and two syncs of 700 ms failing it and passing a rig that gives the runner's disk's 750; `ci.yml`'s `fmt` job runs it on every pull request. And what the cut kept is a prefix of the writes: every acknowledged write it took landed after every one it kept, by the change each was answered as (`Fennec-Seq`) -- the open cuts a torn tail at its first damaged record, never one in the middle. The load is a file's without its spills and compacts: a compact's image is fsynced before its rename and makes every write before it durable, which a compact every fifth of a second would have done in the syncer's place, and a spill's 20 MiB page held the reader past the next sync; `--auto-compact`'s compacts run beside it all the same. A sync holds a quarter of a second's writes, past the 64 KiB [the sync log](#the-sync-log) takes, so the file is fsynced itself and the log is exercised by the other guests; a run in which no cut took an acknowledged write fails as the rig's, having held nothing to the window. The two cuts that rebuild the disk as of its last flush stay, though both runs' found just what the plain cuts did (247 and 120 writes gone, then 502 and 589): a plain cut keeps what the guest handed the disk, flushed or not, so only the rebuilt disk holds a page's writes to the flush its fsync asked for -- a sync that wrote and did not flush would pass every plain cut. What three weeks of runs measured against these three numbers, and the two cuts that failed two of them on a slow runner, are the last paragraphs of the history below.

**A node and its standby.** A `--dir` node (`fennec-server --dir /d/n --sync always`) serves two tenants, made through `/_admin/tenants`: `a` takes a file's whole load, and `b` beside it single puts, batches with keyed writes and rewrites -- no spill nor compact to hold them up, so it makes about half as many writes again as `a`. A standby node on the runner (`--replica-of http://127.0.0.1:8080`, through QEMU's port forward, listening on a port the system picked) follows each, made there as the router makes a tenant on both, and a cut leaves it running, its followers dialing the node again until it is back. After a cut, before the node is started, the client reads the standby as the cut left it: each tenant's change (the `Fennec-Seq` of its `/_changes`), its history, and a digest of each row. Then the node opens the files and each tenant is checked as a file is -- every acknowledged write there, each answered as durable under `--sync always` -- and the standby's copy is held to the tenant as it came back: its change no later than the tenant's, each document the tenant's, each rewrite and spill at the tenant's version or before it, each key the tenant's. Its history is the tenant's, or -- every open that cannot show its last writer stopped clean, a power cut's always, forking it where the file came back ([replication.md](replication.md#a-streams-history)) -- one the tenant's lineage forked from at the standby's change or after it, which the tenant itself is asked, as neither id names its parent nor where it forked: a read sent with `Fennec-After` at that change, `Fennec-History` naming that history and `Fennec-Wait` 0, answered 504 otherwise, its own history then a later term of the same lineage (`Check.replica_history`; held equal, as before F3, both node guests failed their first cut, run 49443455756). And it is held near the node's tip: the acknowledged writes above the change it held -- each answered as durable, what a promotion at the cut would have lost -- are counted (`STANDBY`), and the oldest of them answered more than a second before the cut fails the cut as the rig's (`STANDBY_LAG`). A durable write is answered once every stream keeping up has put it into its socket, and a stream that has not within a second is let lag (`SENT_WAIT`), so a standby a second behind is one the node had stopped waiting for -- and one whose check would have held nothing of the node's last second to it. A primary sends a write once an fsync covered it, so it comes back holding every write a replica was sent ([replication.md](replication.md#replication)); a copy ahead of it would be sent an image once it followed again, which would hide the difference, so it is read before the node is back. Then the client waits for the standby to reach the change the check left the tenant at (`Fennec-After`, `Fennec-Wait` 30 s, four times at most) and finds the two the same, row for row. The node holds a tenant's lock while the tenant is open, so the second server is tried over `a.fennec` after the check opened it. A cut that loses the disk's cache checks the rebuilt disk alone: the disk QEMU left, served first, would send the standby writes the rebuilt one never had. The standby is not promoted: a power cut takes the node's sockets with what they had not sent, so a write answered as durable may not have reached it, which a promotion would lose by design ([replication](../../site/content/docs/replication.html), "a machine that dies takes its sockets with it"); the node reopened loses none.

**Held to a kill first.** Before the rig ran them, both checks were run on a laptop against a process killed, which keeps the page cache (`client.py` as the rig runs it, macOS, a debug build). `--sync 250` killed twice lost 7 and 10 acknowledged writes, still in the server's buffer, kept a prefix and passed, its pages one every 261 ms and an acknowledged write handed over 133 ms after its answer at the median, 288 ms at most; the node and its standby passed too. A file cut short after the kill -- what a lost fsync would leave -- failed each: under `--sync 250` naming every write a page had held that was gone, and on the node the acknowledged writes gone, the standby holding writes the tenant had not, and the rows apart.

**What the sync log held.** Before the server opens the file after a cut, `synclog.py` reads the log in the guest as `recover` reads it -- the header's hash, the file's inode, the fingerprint of the 4 KiB before the generation's start, each entry whole by its hash -- and says how many entries the file does not hold as written and how many of their bytes lie past its end: what the open writes back (`SYNCLOG` in the summary), and the device the header was written under where it is not the file's now. The boots after cuts 2 and 3 attach a blank spare disk before the data disk, the others none, so the guest names the data disk vdc at those and vdb at the rest: at cuts 2 and 4, both lost-cache cuts, the log is applied under another device number than it was written under, as a cloud volume attached again or a second disk probed first gives a file after a power cut ([what names the file](#what-names-the-file)); a `--sync always` run where one of the two found a live log and it says no other device fails as the rig's. A cut as a compact ends finds the header wiped, the new file's log begun by the next durable write: both of run 51870467026's `data=journal` guest did, its verdicts all passed, and the run failed for it until then. The guest's page cache holds an append until writeback, 5 to 30 s under the kernel's defaults, so a cut finds the file shorter than what was answered and the log holding the rest; a cut whose log puts nothing back tested the file's own fsync instead, which the log's end (a full log, a sync past an entry, a compact's new file) asks for.

**A disk whose cache was lost**, as on Windows: cuts 2 and 4 rebuild the data disk as of the last flush the guest asked for, from the log `blklogwrites` kept of it since the boot before, and both disks are checked; the root disk stays as QEMU left it -- the database's disk alone loses its cache. A write the server answered under `--sync always` was the sync log's `fdatasync` first, which ext4 and XFS end with the device's flush, so it is before that flush in the log. The logged disk merges no adjacent requests (`request-merging=off`): virtio-blk merges them up to IOV_MAX buffers, 1024, and `blklogwrites` writes a request's log entry as its buffers and two of its own, which `pwritev` refuses past IOV_MAX -- QEMU 8.2's `blk_log_writes_refresh_limits` leaves `max_iov` as its child's. Run 43010736756, the first, met it: four adjacent writes of a compact's image, 256 buffers each, merged into one of 1024, its log entry refused, the guest answered EIO -- the compact answered 500, rightly, every acknowledged write there after the cut -- and the log left with a hole where the entry's place was taken, which the replay's walk stopped at, 4 531 entries of the 34 581 its superblock counted. Replayed, that log would have rebuilt a disk older than its last flush, an acknowledged write gone by the rig's doing; so `replay.py` refuses a log whose count is further past its entries than a queue's depth, or whose first place never written has more entries after it than that -- only writes still in flight can be missing at a kill ([below](#a-place-taken-and-not-yet-written)) -- and a cut whose boot logged a disk's I/O error fails as the rig's (`RIG`), before any check.

**Evidence.** A server that does not open the file after a cut, or a check that fails, keeps the files the cut left as they were before the open -- a copy taken after the mount, before the server starts -- and the file's tail and the sync log's header as hex (`dump.sh`), in the run's uploaded logs. Windows' run 42533808035 kept no file, and its cause was read from the error alone.

**Measured**, run 43012743470 on ext4, the first green. The run took 9 min 56 s from its dispatch; the server's build 1 min 50 s beside it, ready a second after the guest asked, and the guest's job 4 min 53 s. The image downloaded in 3 s (6 s in run 1), the first boot was ready in 55 s, the clean restart in 23 s, and after a cut the guest answered SSH in 13 to 16 s, the server `/_health` 1 s after its start, and each check took 0 to 2 s. The load acknowledged 920 to 1 290 writes a second under `--sync always` with compacts back to back -- Windows' guest 570 -- 22 339 in cut 3's 20.25 s; a spill took 0.47 to 0.60 s and a compact 0.04 to 0.56 s. A compact was in flight at two cuts of five and a spill at four, each whole or not there; 108 850 acknowledged documents were there after the fifth. At four cuts the sync log named the file and held what it lacked -- 83, 48, 26 and 1 entries, 218, 127, 78 and 6 KB past the file's end -- and the open put it back; the fifth, cut 2, came 0.1 s into a compact and found no log, the old file's removed and the new file's not yet begun: the compact's image, synced before its rename, held every write answered. A lost cut's log held 7 031 and 12 072 entries, 3 197 and 5 374 of them flushes, 0.5 and 1.3 GB of writes, replayed in 3 s at most; the writes after the last flush were one and none, as on Windows: `--sync always` flushes so often that little waits in the cache. ext4 printed `recovery complete` at every mount after a cut (printed, not asserted). **XFS**, run 43017158423, beside ext4 green again: after a cut the guest answered SSH in 21 to 22 s and XFS printed `Starting recovery` and `Ending recovery` at every mount (printed, not asserted); the load acknowledged 440 to 990 writes a second, slower as the file grew (a compact took up to 1.8 s and a spill 1.5 s); a compact was in flight at two cuts and a spill at four; and at all five the sync log held what the file lacked -- 5 to 99 entries, 11 to 252 KB past its end -- which the open put back. 133 930 acknowledged documents were there after the fifth. Its lost cuts' logs held 2.2 and 3.1 GB of writes, nothing after the last flush.

**The default mode and the node**, run 43438990710 (dispatched from aff77661, which still carried the arm64 probe; the probe is gone from 911b6ca1), green on all four guests: XFS and ext4 under `--sync always`, ext4 under `--sync 250`, and ext4 under a `--dir` node with its standby. Under `--sync 250` each of the five cuts lost 185, 247, 420, 120 and 259 acknowledged writes. The oldest write gone was answered 84, 114, 173, 57 and 116 ms before its cut: within the first check's bounds, read from the pages (309 to 314 ms), and within the fixed 650 ms that replaced them. Every write `/_changes` had handed over was there, and every cut kept a prefix. Syncs came every 257 to 259 ms at the median (261 to 271 ms at most), the reader's turn 24 to 34 ms at most; an acknowledged write was handed over 133 to 134 ms after its answer at the median, 268 to 273 ms at p99 and 275 to 284 ms at most. On the node, ten tenant checks (two tenants, five cuts, cuts 2 and 4 on the disk as of the last flush) passed: no torn block, no write answered as durable lost. The standby, read as each cut left it, never held a change its tenant lacked: it was behind the node as it came back by 0 to 51 changes (`a`: 51, 45, 0, 0 and 45; `b`: 2, 9, 0, 0 and 9, cut by cut), 40 of each of `a`'s 51 and 45s a spill in flight at the cut, which landed on the node and had not reached the standby; and once the node was back it held the same rows as the tenant within 3.0 s of the check asking, 0.0 s at five of ten. That run did not yet count the acknowledged writes the standby lacked, nor hold it near the tip: both came after it (below). The cuts came 2 to 30 s into the load on a runner's disk; these are five cuts a guest, not a distribution.

**Held to fixed numbers**, run 43462058075, dispatched from d17864c9 -- its window's bound still 350 ms and its median not yet held; the numbers above were set from this run's figures, which pass them -- green on all four guests, every cut with 4 to 6 writes in flight. Under `--sync 250` the cuts, 3.7 to 22 s into the writes, lost 652, 502, 54, 589 and 794 acknowledged writes, the oldest answered 248, 200, 32, 234 and 316 ms before its cut; every write `/_changes` had handed over was there, and every cut kept a prefix. The pages came 257 to 259 ms apart at the median and 261 to 427 ms at most -- the longest early in a cut, the first few syncs after the boot (366 ms between the third cut's first two pages), and for a moment mid-load (427 ms, the fourth) -- the gap open at the fifth cut 302 ms, the reader's turn 20 to 27 ms at most; an acknowledged write was handed over 133 to 143 ms after its answer at the median, 269 to 382 ms at p99 and 275 to 532 ms at most. On the node all ten tenant checks passed, and the standby, read as each cut left it, held every write the node had answered as durable: none was above its change at any cut, so a promotion at any of them would have lost none. It was 0 to 10 changes behind the node as it came back (`a`: 0, 0, 1, 0 and 2; `b`: 1, 0, 4, 0 and 10, cut by cut), writes in flight at the cut that landed on the node, and once the node was back it held the same rows within 3.4 s of the check asking (`a`: 0.0, 0.0, 0.0, 2.0 and 3.4 s; `b`: 0.0 s at all five). Under `--sync always` the sync log held what the file lacked at four ext4 cuts of five, the first finding none, and at all five on XFS. A second run's five cuts a guest, not a distribution.

**ext4's other data modes**, runs 43696612848 and 43697476087, dispatched from b6da7c00 and f5d2c8a3, beside the four guests before them, each green again in both. What each mode changes for a durable write: under `data=ordered` a file's new blocks reach the disk before the journal commits the length that covers them; under `data=writeback` nothing orders the two, so a length may reach the disk before the bytes -- with the kernel's defaults (6.8 here: delayed allocation and `dioread_nolock`) an append's new blocks are unwritten extents until their write completes, so what a cut can leave past the bytes is zeros, which the open cuts as a torn tail, never an earlier file's bytes; and under `data=journal` a file's bytes go through the journal with its metadata, delayed allocation off (`findmnt` shows `nodioread_nolock,nodelalloc,data=journal`). Both passed every check at all ten cuts, rebuilt disks included: every acknowledged write there, no batch half there. Each guest's job took 5 min 49 s to 6 min 42 s, the ordered one's 5 min 53 s and 6 min 41 s. Under `data=writeback` the load acknowledged 828 to 1 163 writes a second -- the ordered guest beside it 500 to 1 869 over the same runs, one runner's disk to the next more than the mode -- a compact in flight at three cuts of the first run and a spill at three. At all ten cuts the sync log held what the file lacked -- 11 to 81 entries, 37 to 197 KB past the file's end -- and the open put it back. At nine the file the disk kept ended where the log's generation began, at its own last fsync, every entry past it; at the tenth it ran 1 302 bytes past that, to a 4 KiB block's end, those bytes not the log's -- as the ordered guest's own fourth cut did, 4 045 bytes -- and the open wrote them over. 199 171 and 182 076 acknowledged documents were there after the fifth; the lost cuts' logs held 0.9 to 3.8 GB of writes, 19 (23.9 MB) after the last flush once, 1 once and none twice. Under `data=journal` the load acknowledged 85 to 373 writes a second, a compact's image and a spill's 20 MiB journaled whole -- a spill took up to 1.8 s and a compact 3.4 s -- with a compact and a spill in flight at all five cuts of the first run; 35 803 and 60 889 acknowledged documents were there after the fifth, and the lost cuts' logs held 0.9 to 2.8 GB, 4 (4.2 MB) and 16 (20.7 MB) writes after the last flush in the first run, none in the second. No cut there left an entry for the open to put back: the log was live at each, naming the file, 3 to 76 entries whole, and the file held every one. A `write()`'s bytes join the journal's running transaction as it returns, and the log's `fdatasync` commits that transaction, the file's bytes with the log's. The summary, which fails a run in which no cut put an entry back as one that never exercised the log, failed the first run so, every check green; under `data=journal` it holds the guest to a cut having found a live log naming the file with entries in it instead (`JOURNALED` in `vm.sh`), the durable writes having gone through it, which the second run passed.

**A node under `--sync 250`**, the same two runs. The node of two tenants and its standby, the node under `--sync 250`: each tick its own pass synced every dirty tenant in turn, its flush under the tenant's write lock and the fsync after it (`Tenants::sync_dirty`, called from `fennec-server`'s main loop), where a file has `run_syncer` -- the node these runs cut, before [each tenant had a thread of its own](#a-nodes-syncs). Each tenant is held to the `--sync 250` guest's check and the standby to the node's; a node's tenants keep the feed `/_changes` reads with the replication token, no `--cdc`. Green at all twenty tenant checks; its job took 7 min 25 s and 7 min 4 s. A tenant acknowledged 1 436 to 2 045 writes a second, and a cut took 39 to 638 of a tenant's acknowledged writes (`a`: 172, 39, 395, 70 and 330, then 393, 435, 70, 570 and 337; `b`: 146, 64, 345, 89 and 345, then 418, 426, 98, 638 and 325), the oldest answered 49 to 292 ms before it; every write a page held was there, and every cut kept a prefix. A tenant's pages came 272 to 282 ms apart at the median -- the file guest's 256 to 259 beside it, a pass syncing two tenants -- and 291 to 380 ms at most, but for one stall a run: at the first run's second cut 717 and 708 ms between pages, both tenants' at once, the reader's turn 44 ms at most, in the boot whose writes `blklogwrites` logged; at the second run's fifth 514 and 707 ms, the reader's turn 188 ms there -- the host's reader late as well as the node. Writes were handed over up to 772 and 734 ms after their answer, past the 650 ms the window allows a loss, so a cut at either stall's end would have failed the check; the file guest's longest over the same runs was 373 ms. A tenant's sync waited for every dirty tenant synced before it in the pass, so a node's window was 250 ms and its pass's own time, which grew with the tenants a pass synced: the bound held two tenants with no slack, and a node of many was not held to it -- which is why each tenant is now synced on a thread of its own ([a node's syncs](#a-nodes-syncs)), the node of four below. The standby, read as each cut left it, held the node's change as it came back at all twenty: the writes it lacked were the cut's losses on the node, none on the node's disk, so a promotion at the cut would have lost just what the node did. Under `--sync <ms>` its lag is read from when a write was on the node's disk, the first page reaching it (`standby_near`): nothing waits for its streams there, and a write is sent once a sync covered it. It held the same rows as each tenant within 1.2 s of being asked; 278 513 and 282 354, then 315 214 and 321 775, acknowledged documents were there after the fifth.

**A node of four, each tenant on a thread of its own**, run 43703173704, dispatched from 7a9793f9 -- run 43702806628 before it failed as the rig's at its first cut, `kept_names` naming `a`'s and `b`'s files alone -- beside the six guests before, each green again. The `dir250` guest serves four tenants (`NODE_TENANTS`, the matrix's `tenants`), `a` taking the whole load and the others `b`'s, each [synced on a thread of its own](#a-nodes-syncs). Green at all twenty tenant checks; its job took 6 min 27 s. A tenant acknowledged 806 to 853 writes a second, the node some 3 300 -- the runner's four processors run four loads beside the guest -- and the cuts, 11 to 20 s into the writes, took 7 to 141 of a tenant's acknowledged writes (`a`: 136, 69, 13, 96 and 141; `b`: 136, 32, 20, 121 and 117; `c`: 135, 55, 7, 121 and 109; `d`: 138, 48, 10, 100 and 120), the oldest answered 27 to 162 ms before its cut; every write a page held was there, and every cut kept a prefix. A tenant's pages came 248 to 254 ms apart at the median -- the file guest's 257 to 258 beside it in the same run, the two tenants' 272 to 282 before -- and 275 to 298 ms at most, but for five gaps of 501 to 530 ms, each one tenant's alone (`c` at the second cut, `d` at the third, `b` at the fourth, `a` and `b` at the fifth), the readers' turns 46 ms at most: two ticks, a sync of that tenant's that had not ended by the next tick, which passes a tenant still syncing over. What held those syncs is not known, a green run keeping no server log; held so, the pass in turn would have held every tenant behind them. A write was handed over 154 to 165 ms after its answer at the median, 304 to 481 ms at p99 and 577 at most, against the two tenants' 772 and 734 before; the file guest's longest in the same run was 279. The standby held the node's change as it came back at nineteen checks and was one change behind it at the twentieth, the writes it lacked none on the node's disk, and held the same rows within 1.4 s of being asked.

**Four runs on main the check failed, read back.** After the runs above and before the four green ones a release counts (46250452135, 46459927613, 46577978952 and 47007479126), the check failed a cut in four runs on main, and nothing recorded them: 43717806979 (2026-11-15), 45205300516 (11-23), 45766561089 and 45788961922 (both 11-26); a fifth, 46243751942 (11-29), failed in the `dir` guest's `apt-get` before its guest was made, no check's verdict. They are read here, on 2026-12-04, from the jobs' logs, which GitHub keeps 90 days, and from the code at each run's commit: a run's artifacts -- the events file that times every request, the server's log, the files a failed cut left -- are kept seven days and were gone, and nothing was run again. No cut of the four lost a write the server had answered for, tore a block or took a write older than the loss bound. Two were the runner's, a stretch of slow syncs held against numbers set from two runs' figures; two were one refusal the engine makes by its rule, met by the load's own first keyed write. No commit fixed any of them, and each can come back, at the odds its paragraph gives. For scale, the logs kept hold 42 runs of the `--sync 250` guest from 43438990710 on, 204 loads judged, and 25 runs of the node of four from 43703173704 on, 124 cuts and 493 tenant loads. Windows' rig has a failed run of its own that nothing recorded, of another kind -- acknowledged writes gone at a cut -- [told there](windows.md#the-power-cut), not traced.

**A slowed syncer that was the runner.** Run 45205300516, the weekly schedule at da41383d, the `--sync 250` guest's third cut: `a slowed syncer: its pages came every 359 ms at the median, past 350 ms`. The cut came 5.7 s into the writes, on the disk rebuilt from the second cut's log: 17 pages, the longest gap 892 ms between the seventh and the eighth, the reader's turn 68 ms at most, an acknowledged write handed over 303 ms after its answer at the median and 1 039 at most. 1 145 acknowledged writes went with the cut, the oldest answered 332 ms before it; what it kept was a prefix, and every write a page held was there. The same job's first two cuts had the pages 262 and 264 ms apart at the median and 431 and 436 at most. The six seconds of that load sat in a slow stretch of the runner's, by what the log holds beside the syncs: the boot after the cut reached the data disk's mount 13.5 s into the guest's clock where the job's three boots before took 11.0, 11.3 and 11.4 -- the second slowest of the 429 boots after a cut in the logs kept, whose median is 11.0 s and 95th percentile 12.7 -- and the server then built its two indexes in 69 ms where it had taken 3 and 6. A guest's kernel a fifth slower to its mount, before any fennec-server runs in it, is no syncer's doing. `run_syncer`, `/_changes` and the rig were the ones that passed 4 h 38 min later at a2a85cd1 (run 45255618463): no commit between the two touched them. One load of 204: the next slowest median is 295 ms, and the 99th percentile 273. The median was set to tell a syncer late at every sync from a few slow syncs, and over a cut this short -- 16 gaps -- on a disk slow from its first sync to its last, it cannot tell the syncer from the disk. Nothing to fix in the server; the rule stands as it was, and has failed so once in 204 loads.

**A sync 1.2 s after the one before, on the node.** Run 45788961922, the push of d8c23d1d (#697), the node of four's fourth cut, tenant `a`: `a late sync: 1 gap(s) past the ceiling of 1000 ms, the longest 1200 ms between pages 60 and 61`. The cut came 21.7 s into the writes, in the boot whose writes `blklogwrites` logged, the gap some 15 s in: 78 pages 253 ms apart at the median, the reader's turn 134 ms at most, and a write handed over 1 713 ms after its answer at most -- two slow syncs back to back: the one before the gap about half a second, that write's wait less the gap, and the one in it between 950 ms and the whole 1 200, the node's clock starting a tenant's next sync at a tick up to 250 ms after its last ended. 369 acknowledged writes went with the cut, the oldest answered 293 ms before it, a prefix kept, and the standby held the node's change as it came back. A guest's check ends at its first failed verdict, so `b`, `c` and `d` were not judged at that cut. It was no compact: `a`'s file grew by the load's 1.5 MB a second through all four cuts -- 44.7, 59.4, 66.9 and 99.2 MB after loads of 29.6, 9.6, 5.2 and 22.2 s -- so none ran, and #698, merged four hours later (a compact's pages written to disk in steps), changed nothing this load did. Nor was it a change to [a node's syncs](#a-nodes-syncs), last touched on 11-21 and green in the runs between. The log shows the runner again: the boot after the cut reached the data disk's mount at 13.0 s where the job's three before took 10.9 to 11.2, and at the job's first cut all four tenants had a write handed over 730 to 737 ms after its answer at once, the readers' turns 90 to 143 ms. And the logs kept show what such a stall is on this rig. At 10 of the 124 cuts a tenant's pages came more than 650 ms apart, and at the nine where all four tenants were judged the stall was in every one of them at once: at seven their longest gaps were within 32 ms of each other (749, 751, 756 and 760 ms at the next run's fourth cut; 646, 647, 651 and 678 at run 46577978952's, two of them short of the 650), and at two, three tenants were within 18 ms of each other and the fourth at 493 and at 650 ms: each tenant has a file and a sync thread of its own, so what holds them together is beneath them, the guest's one disk and its journal or the host. Of the 20 tenant loads with a gap past 700 ms, 14 ran in a boot whose writes were logged and 6 on a rebuilt disk, none on the first cut's plain one. One tenant load of 493: the next longest gap is 802 ms (run 46243751942), and the run after this one, 45825263064 at 3b42f176, passed with the 749 to 760 ms above. The ceiling was set at more than twice the longest gap two runs had shown, 427 ms; the cuts that passed since reached 802 ms on the node and 952 on the single file (run 46141722972), so a second is 48 ms past the worst the runner has done to a server that passed. Nothing to fix in the server; the ceiling stands as it was.

**A second's sync on the node, read from its events.** Run 47588473610, the push of 61d82946 (#759, 2026-12-06), the node of four's fourth cut, tenant `a`: `a late sync: 1 gap(s) past the ceiling of 1000 ms, the longest 1087 ms between pages 78 and 79`, a late sync by #761's rule too, acknowledged writes waiting through the whole gap. The cut came 25.6 s into the writes, in the boot whose writes `blklogwrites` logged; 440 acknowledged writes went with it, the oldest answered 241 ms before it, a prefix kept, and the standby held the node's change as it came back; `b`, `c` and `d` were not judged. Unlike the 11-26 run's, its artifact kept every tenant's events, and they put the second beneath the server. A sync took its writes after the write its page's `Fennec-Next` names was sent and before the one after it was answered, which brackets each flush to under 3 ms at the median: all four tenants' late syncs took theirs at one tick, 19.664 to 19.668 s into the load, 250 ms after the tick before, each 754 to 822 changes -- an interval's writes, as at every tick before -- and each page came 760 to 900 ms after that flush (`b` 760, `d` 887, `a` 889, `c` 897), where over the run's four loads a page came 45 to 49 ms after its flush at the median and 157 ms at most outside this second. The ticks at 19.915, 20.165 and 20.415 passed every tenant over, still syncing, and their next syncs took their writes at one tick again, 20.665 to 20.670, four intervals after the late ones to within 4 ms: the syncer's thread woke on time throughout, and each sync thread was inside its sync past 20.415 -- no page held on its way to the reader. Writes were answered through the second, `b` and `c` 1 431 and 1 469 over it against 1 521 and 1 483 the second before, `a` 1 147 and `d` 833 against some 1 510, but for two stretches of 128 and 115 ms, 19.900 and 20.303 s in, when no tenant was answered -- the only two past 24 ms in the load; the readers' turns were 74 to 109 ms at most. So the write locks were free and the guest's processors ran. What a tenant's sync does after its flush is its own (`sync_now`, `Tee::flush`): the times' entries written into its `.times` file, its sink's `Disk::sync` under its own mutex -- a quarter second's 600 KB, past the sync log's 64 KiB entry, so the file's own `fdatasync`, an ext4 journal commit each -- and `mark_durable`, which wakes `/_changes` and only then marks the tenant for the node's standby stream under the one lock the four share there, the streams' `listeners` (`Feed::tell`, `NodeStreams::touch`): a hold in it comes after the page's wake, so it keeps a sync thread busy and holds no page, and each late sync took its writes at its tick, its thread free; the four share no thread, other lock or file there. What they share is beneath them: one ext4 on the guest's data disk, whose journal commits one transaction at a time and which each `fdatasync` of a grown file waits on, and the disk under it, in that boot `blklogwrites` writing each of the guest's writes into the image and the log on the runner's disk. The two stretches with no answer fit the same journal -- a write's answer under `--sync <ms>` waits for its write behind, whose times' `pwrite` takes a journal handle (`times.rs`) -- but nothing recorded shows it. No compact or spill ran: the load sent none, and the server's own compact, on by default, ran none either -- the disk as the cut left it holds no side file a compact writes (`.compacting`, `.beside`, `.sorting`), and each file grew by its load's bytes through the cut, 60.7 to 62.7 MB (`a`'s 163 283 563 to 225 941 862, `b`'s 161 602 307 to 222 324 794, `c`'s 158 674 650 to 219 623 054, `d`'s 165 376 476 to 227 681 111). The guest's console printed nothing from its login prompt to the cut, the server's log its start lines alone, and the boot after the cut mounted the data disk at 11.1 s. Read through the check below, `c`'s and `d`'s events fail the same cut (1 097 and 1 086 ms) and `b`'s pass (957). How sure: each path of the server's between a tick and a page is excluded by the events, as above, and only the disk beneath is left; whether the guest's journal or the runner's disk under it held the second was not recorded -- nothing in the guest timed its I/O, and the `blklogwrites` log, which times nothing, was removed once replayed. The runner's disk, as *Whose time a sync's is* measured since (below).

**How often, and what it costs.** GitHub keeps the node of four's job logs from its first run, 43703173704, to this one: 37 runs, 178 cuts, 704 tenant loads judged, read from each check's `SYNCS` and `WINDOW` lines. The longest a load's acknowledged write waited to be handed over was 340 ms at the median, 611 at the 90th percentile, 1 047 at the 99th and 1 713 at most (the 11-26 run); 62 loads passed 650 ms, 26 800 and 12 a second, those twelve at five cuts of five runs (45008967696's second, 45469367118's first, 45788961922's fourth, 47578636913's first and this one's fourth), several tenants together at each where more than one was judged. A cut's longest gap between pages, 47567460066's idle second left out, passed 650 ms at 14 of the 178 cuts, 700 at 10, 800 at 3 and a second at 2 (the 11-26 run's 1 200 and this one's 1 087) -- by load 154 at 500 to 599 ms, 23 in the 600s, 22 in the 700s, one at 802, none in the 900s, then the two. Read as one tail falling off, a second is its far end and not another kind of event, and what lies beside it fits that -- the handover figures run on unbroken to 1 713 ms, and this run's unjudged `b` waited 957 -- but among the judged loads nothing lies between 802 and 1 087 ms, and two loads past a second cannot tell the end of one tail from a second kind of event beside it. At the 11 of the 14 where all four tenants were judged, and at this one by its events, the stall was in every tenant at once: their longest gaps within 11 to 32 ms of each other at seven, three within 18 ms and the fourth shorter at three, and at 47567460066's first `b`'s 673 beside the others' 409 to 417 over the same instant. Logged boots carry most of it: a gap past 650 ms at 9 of the 72 cuts whose load ran in a boot `blklogwrites` logged, both past a second among them, against 3 of 37 on the setup's disk and 2 of 69 on a rebuilt one. Once a cut fell at the end of such a wait, and the loss bound failed: run 47375438699, dispatched on #730's branch at 6e85ce57 (12-04), the node's fourth cut, a logged boot -- `b`'s last page came 796 ms before the cut, and `b` lost an acknowledged write answered 837 ms before it, past the window's 650 ms, where the next oldest of the 702 tenant cuts that took writes is 607 (#730's body read it; no design file did); the single file met the same at run 47650231608's fifth cut, 853 ms (below). `a`, judged before it, passed, its last two pages 711 ms apart; `c` and `d` were not judged and the run's files are gone, so whether that stall was every tenant's, as at every cut read whole, is not recorded. That is the cost: under `--sync 250` a write is on disk within the interval and the fsync's time, and when the node's one disk takes a second over an fsync, every tenant's acknowledged writes of that second and the interval before it go with a power cut inside it. The server cannot sync sooner than its disk does; nothing to fix in it, and the ceiling, the window and the verdicts stood as they were -- until the disk was told apart from the rest (*Whose time a sync's is*, below).

**What the check says of it now.** A guest's check ends at its first failed verdict, so the lines that tell a stall every tenant met from one tenant's own were the ones left unwritten, at this run and the 11-26 one. A node's tenant whose longest wait for a page passed the window's 650 ms then -- the ceiling since the bounds were made one -- or whose loss passed the loss bound now reads the other tenants' pages from the events their loads wrote beside its own, and a `NODE` line gives each one's longest wait for a page over the same instant -- by the rule its own are read by, from the later of the page before and the first acknowledged write that page had not handed over, so a tenant with no write waiting is idle, not stalled -- and how many passed 350 ms, the interval and a median sync's own time (`Check.node`): all of them, held beneath every tenant -- each has a file and a sync thread of its own; none, this tenant's own path. It judges nothing, and the run's summary carries it, a failed tenant's too. Over this run's events it reads `a`'s 1 087 ms beside `b`'s 957, `c`'s 1 097 and `d`'s 1 086, every tenant's syncs late at once, and prints nothing at the three cuts before; over 47567460066's, `b`'s 673 beside 411, 409 and 417; and there, under a wait put by hand 0.4 to 1.1 s into `a`'s load, `d`'s idle first second -- its first two pages 1 304 ms apart, its first write answered 1 054 ms in -- reads as the 275 ms that write waited, where the gaps between its pages read it as a sync late. What it cannot tell is the guest's journal from the runner's disk beneath it: a second writer in the guest fsyncing a file of its own (below) would.

**A compact refused at a guest's first cut, twice.** Run 45766561089, the push of c2e27c6d (#694), the XFS guest under `--sync always`, its first cut: ``the server refused a write before the cut: k 400 {"error":"the collections changed while they were compacted; run `compact` again"}``. And run 43717806979 eleven days before, the push of c26a9099 (#671), the `data=writeback` guest, its first cut, the same line. Each time it was the load's fifth `compact`, sent 1.05 and 1.08 s after the load began, the four before it answered in 10 to 11 and 17 to 20 ms. A thread of the load stops at its first refusal and the check counts a refusal before the cut as a violation, so both cuts failed with everything else held: all 32 246 and 15 014 acknowledged writes there and whole, every acknowledged batch whole, every key there once and replayed, the spill whole at a version that may be there. The refusal has one source, `Database::finish_beside`: under the write lock, a rewrite written beside the database takes the file's place only if the collections are the ones it began with -- as many, each with the id it had and no schema change noted on its tail -- and the named statements and the history as they were ([storage.md](storage.md)); fennec-core's `a_compact_beside_refuses_what_changed_under_it` holds it. On one file with no replica and no named statement, that leaves a collection made, dropped or altered, or an index made, between the rewrite's beginning and its swap. The load's statements are `put`s and `compact`, and the server makes one schema change of its own: the keys' collection, `_idempotency`, at the first `Idempotency-Key`'d write of a file's life, in that write's block (`idempotent::ensure`). The rig's setup makes its five collections and no keyed write, so a guest's first load makes it -- the batch thread's fourth request -- and only a first cut can meet this; both were first cuts. That request ordinarily lands in the load's first hundredth of a second, 190 ms before the first `compact` is sent. In these two loads it landed a second in, inside the fifth compact: that much is what the code leaves the refusal to be, and why it came a second late the jobs' logs do not say -- the events file would have, and went with the artifacts. A connection opened a second late would put it there: the load's six threads open theirs together through QEMU's port forward, whose first requests `Load.warm` already tries again for, a SYN sent again waits Linux's one second, and the first spill, sent a second in by the load's own pacing, then holds the lock while the compact and the keyed write wait for it. That is a reading, not a finding; the next such cut's events file settles it, within its week. Not fixed, at 49683904: `ensure` makes the collection at the first keyed write, `finish_beside` refuses a rewrite begun before it -- a client's `compact` with this 400, `--auto-compact`'s with a line in the log and another try five seconds later -- setup makes no keyed write, and the check fails the cut. No write is lost by it, and the compact run again succeeds, as the message says; it has cost two red runs of the 32 on main since 2026-11-13. A keyed write in the rig's setup would take the one schema change out of every load, and leave a refusal in a load the finding the check takes it for; a server making `_idempotency` where no compact is refused for it would spare its users the same 400 at their file's first keyed write. Neither is done here: the first changes what both rigs run and was not run, the second is the engine's. Fixed since, in the engine, as the second: a compact writing its file beside the database carries a collection made while it runs -- taken at its rewrite's next look, its schema and counter written after the image and its rows copied as the writes made meanwhile are -- and is refused only for an alter or a drop of a collection it began with, or an alter of one it took meanwhile and still holds at its end -- as which a replica's compact reads one dropped and made again under the id it had between two of its looks ([storage.md](storage.md#a-collection-made-meanwhile)), so a load's first keyed write no longer refuses a compact in flight, and the rig's setup need make no keyed write of its own. Its client is left as it is: it stops a thread at the first refusal, a compact's among them (`Load.run`), and the check counts one before a cut as a finding, which a compact refused now is -- the load alters and drops nothing. fennec-http's `a_first_keyed_write_while_a_primary_compacts_is_carried_into_its_file` holds the load's case: the first keyed write landed inside a compact, the compact carrying it, the key replayed after and the file opened again holding it.

**The night Windows' installs stalled.** Two runs of [Windows' rig](windows.md#the-power-cut) failed on 2026-12-04 in their guest's install, before any fennec code ran -- no check's verdict, as run 46243751942's `apt-get` here was none -- and this rig is what the image and the package are read from that night: on the same runner image (20261129.15.1) and QEMU package (`1:10.2.1+ds-1ubuntu3.4`), the four guests of run 47445368404 whose logs were kept reached their first command in 20 to 26 s and booted after a cut in 12 to 13 s, as runs 46577978952 and 47007479126 had (18 to 30 s, 12 to 15 s) under the package before it. Those guests ran on runners of their own -- each job is a machine to itself -- so they measure neither stalled job's host: what they show is that the image and the package slow no Linux guest, and that whatever stopped Windows Setup stopped none. The stalled jobs' own hosts kept the usual pace up to the stall, by their own logs, told there. What that rig then learned to tell -- a guest where nothing moves from one that is slow, by QEMU's own counters, with the monitor's state kept -- is told there; this rig's wait is a bound on a boot of seconds and reads no screen.

**An idle second read as a late sync.** Run 47567460066 (the push of 1f049dc1, #754, 2026-12-05), the node of four's first cut, tenant `d`: `a late sync: 1 gap(s) past the ceiling of 1000 ms, the longest 1304 ms between pages 1 and 2` -- its only finding, a prefix kept, 230 acknowledged writes gone, the oldest answered 203 ms before the cut, the standby at the node's change, `a`, `b` and `c` passing; the run's six other guests were green, and this one's four cuts after never ran, a guest's check ending at its first failed verdict. Nothing was late, as the run's kept events show (its artifact, read on 2026-12-06). `d`'s first page came 25.5 ms into the load and held none of its writes: the reader's first request, from change 0, was answered at once with the setup's five `create collection` changes. The writers' first write was sent 1 052 ms into the load and answered 1 029 ms after that page, and the second page came 275 ms after the answer: 247 writes were answered between the two, 227 handed over by the second page 47 to 275 ms after their answers and the other 20 by the next. Over the whole load no acknowledged write waited for a page more than 479 ms (160 at the median, 378 at the 99th percentile), and after the second page no gap passed 417 ms. The second was the client's: the four loads started within 3 ms of each other and every reader had its cursor within 9 ms, but 7 of the 16 writer threads sent their first write about 1.05 s in (one 1.26 s), at one instant across three tenants -- `a`'s rewrites, `b`'s two lanes of single puts and all four of `d`'s, so that `a` and `b` had writes to sync meanwhile and `d` none. A second is TCP's first retransmission of a connection's SYN, so most likely those connections' first SYN was lost on the way through QEMU's port forward and sent again; which side dropped it was not seen, and no thread noted a retry. The check counted the time between two pages whether or not an acknowledged write waited through it, so a tenant with nothing to sync for a second -- a server hands no page over then -- read as a late sync. The rule held at the load's start already, from the first acknowledged write to the first page; it now holds every stretch so: a gap counts from the later of the page that began it and the first acknowledged write that page had not handed over, and a gap past the ceiling that no write waited through whole, nor for more than the ceiling, is named on an `IDLE` line, which the run's summary carries (`Check.waiting`, `Check.window`). The median leaves such a gap out too, as it leaves out every gap no write waited through whole: with a few pages before the cut the idle gap is the median one, and `d`'s events cut 2.75 to 2.83 s into its load -- seven pages, the rig's cut coming 2 to 30 s after `a`'s first answer -- read 396 ms at the median with it, past the 350, and 272 without (#761's review). A cut there at four or six pages still reads 396, with the idle gap or without it: of the two or four gaps after it -- 97 and 396 ms, or those and 272 and 417 -- the median taken is the upper middle one, as by the check before this one: a median of few pages, not the idle gap. And a cut none of whose answers carried its change (`Fennec-Seq`) places no write at a page and holds nothing to either rule: it fails as the rig's. The numbers stayed then: `GAP_CEILING`, `SYNC_OWN`, `SYNC_MEDIAN` and the 650 ms. Judged again from the kept events -- the rows rebuilt as the check found them, every acknowledged write up to the change the node came back at and none after, and the cut's time from the first write lost -- the check as it was prints every line the run's printed for the four tenants (the replica's, the standby's and the probe's aside, which need the guest), and the changed one the same for `a`, `b` and `c`, while `d` passes: `IDLE 1 gap(s) past the ceiling that no acknowledged write waited through whole, the longest 1304 ms between pages 1 and 2, of which one waited 275 ms`, its longest counted gap 417 ms, between pages 5 and 6. The five `--sync 250` loads kept from run 47445368404's first cut, the single file's and the node's, whose verdicts their artifacts do not hold, are judged alike by both rules, their windows alone with the cut at the last answer. Run 45788961922's gap of 1.2 s (above) still fails: a write answered just after the sync before the gap took its writes waited through all of it, 1 713 ms for its page. `test_client.py` holds both: this run's shape (an early page, an idle second, then the load) and writers idle mid-load pass, and so does this run's shape cut 3 s in, whose idle gap would be its median; a syncer stuck at the load's start, stuck after such an idle second, behind a late first page holding none of the writes (the writes it held back waited through the first stretch, though none is that page's), two slow syncs back to back as on 11-26, and one stuck after writes answered while a sync was under way, then none for 1.6 s, each fail -- the last one counting from the page before the gap, not from the first write answered after it -- and answers carrying no change fail as the rig's. Windows' rig runs `--sync always`, where `Check.window` is never reached, so its verdicts are unchanged.

**What the window allowed, to the number, and what the cuts measured** -- as it stood before its two bounds were made one (*Whose time a sync's is*, below). T13 of the 1.0 plan asks that the loss under `--sync 250` be within 250 ms and the fsync's time. The rig holds another thing, and a fixed one (`Check.window`, `client.py`). An acknowledged write gone must have been answered -- the host's clock at its answer -- no more than 650 ms before the cut -- the host's clock before the kill: the interval and two syncs' own time, each allowed 200 ms (`SYNC_OWN`) whatever that cut's syncs took. No acknowledged write may wait for a page more than a second: no page may come more than a second after the later of the page before it and the first acknowledged write that page had not handed over, nor the cut more than a second after the later of the last page and the first write it had not (`GAP_CEILING`); a stretch with no acknowledged write waiting counts for nothing, the one rule judging the load's start, its middle and the cut alike. And the pages come no more than 350 ms apart at the median, over the gaps an acknowledged write waited through whole (`SYNC_MEDIAN`), all of them where none was. Two syncs and not one, because the write that waits longest lands just after a sync took its writes: it waits out the rest of that sync, the sleep and the next sync, and a cut inside the next finds it gone. Fixed and not measured, because a bound read from the pages grew with the stall it was to find (#627's review, above). Against those numbers, over the logs kept: on the single file every one of the 204 cuts took acknowledged writes, the oldest answered 129 ms before its cut at the median, 234 at the 90th percentile, 394 at the 99th and 641 at most (run 43717806979, fifth cut; the next 502) -- 14 past 250 ms, 4 past 350, 2 past 450, none past 650. A cut read from two disks is counted by the one that lost more, and the two differed at one of the 81 read so: at run 45469367118's fourth cut the disk as the guest left it had lost 24 acknowledged writes, the oldest answered 4 ms before the cut, and the one rebuilt as of its last flush 949, from 260 ms before. On the node of four, 491 of the 493 tenant cuts took some, the oldest answered 142 ms before at the median, 253 at the 90th percentile, 454 at the 99th and 607 at most (run 46243751942, second cut, three tenants at 605 to 607 at once) -- 59 past 250 ms, 9 past 400, 5 past 450, 3 past 600, none past 650 (run 47375438699's `b`, a dispatched run's cut not among them, lost one 837 ms old: above). T13's audit read the last three green runs, where the single file's worst was 243, 231 and 181 ms and the node's 257, 254 and 454. The 454 is run 47007479126's first cut, tenant `d`: 885 acknowledged writes gone, its pages 274 ms apart at most and the last of them 418 ms before the cut, the sync open at the cut 168 ms or more past its tick when the power went; a tenant's longest gap in those three runs was 536, 727 and 779 ms. A sync's own time at a cut's median was 5 to 13 ms at 190 of the 204 single-file cuts and 45 ms at most at one that passed, so the plan's words, read as 250 ms and a sync's measured time, would have failed 10 of the 204 single-file cuts by each cut's own median and 9 by a flat 13 ms -- the node's syncer wakes every interval whatever a sync took, so its pages do not show a sync's own time, and 59 of its 491 cuts took a write older than 250 ms; read as one sync allowed its 200 ms, 450 ms in all, they would have failed 2 and 5. So the 650 ms is not slack: two cuts came within 9 and 43 ms of it. And it is held at the instant a cut lands, not at every instant of a load: in 22 of the 204 single-file loads (17 runs of 42) and 51 of the 493 tenant loads (10 runs of 25) some acknowledged write was handed over more than 650 ms after its answer -- 983 and 1 194 ms at most in cuts that passed -- and a cut just before that page's sync ended would have found it gone, older than the bound but for the page's way to the reader. Those are the runner's stalls of the two paragraphs before the last, where the median and the ceiling failed once each; the loss bound failed at none of these cuts, by where they fell, and once since, at a cut that fell at the end of such a wait (above). What there is to choose between: the fixed 650 ms taken as the criterion, T13's words amended to it; a bound nearer the plan's words, which the cuts above would have failed at the counts given; or a rig that tells the disk's stall from the syncer's -- a second writer in the guest fsyncing a file of its own, its gaps read beside the pages' -- which no threshold gives. No threshold was changed then. What was chosen, the last of the three, follows.

**Whose time a sync's is.** Run 47650231608 (the push of 74d01f66, 2026-12-06), the single file's fifth cut: `an acknowledged write answered 853 ms before the cut is gone: past the window's 650 ms` -- the second loss past the window on record, after run 47375438699's 837 ms on the node (above). Its last page held writes answered up to 27.905 s into the load and came 210 ms later; the syncer slept its 250 ms, and the sync after had run 395 ms or more when the cut came at 28.76 s: two syncs' own time of 605 ms or more, where the window allowed 400. Writes were answered at 3 290 a second through the cut, and 14 of that load's 81 syncs took more than 200 ms of their own, where its other four loads had 0 to 2. Read from the pages alone, whose time that was could not be told -- the server's syncer, the guest's ext4, QEMU or the runner's disk -- and the check's two bounds disagreed: the ceiling let a page come a second after the one before, a sync's own time of 750 ms, while the window allowed each of two syncs 200, so a cut in a stretch the ceiling passed could fail the window.

**The experiment.** A branch of its own, `hunt-sync-disk` (never merged): the two `--sync 250` guests, each run twice in one dispatch, the pair differing in one thing -- the data disk's qcow2 image and its write log on the runner's temporary disk (`/mnt`, as main kept them) or in a tmpfs on the host. A job's images and write log held 0.8 GB at most on the file and 1.3 GB on the node by its last cut (`vm.sh`'s `DISKS` lines: every cut's images are kept to the job's end), the write log's sparse 64 GiB only what was written; a tmpfs opens with `O_DIRECT` (Linux 6.6 on), so `cache.direct=on` stayed. In both, bpftrace in the guest timed each `fdatasync`, `fsync` and `clock_nanosleep` of the server's threads at the kernel's tracepoints (`syncs.bt`), on the guest's monotonic clock, its lines sent out over an SSH session of their own as they were printed; the guest's clocks were read against the host's before each load over 30 round trips of one session (0.2 to 0.4 ms each), and each page laid against the last sync whose `fdatasync` had ended before it came. strace was tried first and dropped: tracing nothing but the syncs and the sleeps -- some 12 stops a second -- its guests answered a fifth to two thirds fewer writes than untraced ones in the same run (run 47665565337: 1 904 against 2 418 a second on the file, a node's tenant 364 against 1 040), its ptrace costing what its stops did not. bpftrace stops no thread: run 47666713680, the disk arm also run untraced, answered 2 334 writes a second traced and 2 527 untraced on the file -- the traced file loads spread from 2 183 to 4 292 a second by runner -- and 1 046 against 1 034 on a node's tenant, its pages 258 and 251 ms apart at the median traced, 257 and 252 untraced. NTP was off in the guest: in the first trial run (47663510875) its first sync after each boot stepped the guest's wall clock 400 to 900 ms forward mid-load. Eight runs counted, every job of them green (47666713680, 47666721717, 47667249371, 47667744908, 47667755144, 47668291833, 47669521928, 47669632683), the window's verdicts printed and not failed so that every cut ran; none would have failed. Four trial runs under strace are not counted.

| eight runs, five cuts a job | file, disk | file, memory | node of four, disk | node, memory |
|---|---|---|---|---|
| syncs (pages) | 2 714 | 2 811 | 11 653 | 11 605 |
| a sync's own time on the host, p50 / p99 / max (ms) | 15 / 181 / 677 | 12 / 18 / 23 | 54 / 179 / 554 | 44 / 69 / 94 |
| syncs past 200 ms | 20 (0.74 %) | 0 | 84 (0.72 %) | 0 |
| the guest's `fdatasync` of the file, p50 / p99 / max (ms) | 8 / 165 / 669 | 4 / 9 / 14 | 16 / 144 / 473 | 7 / 22 / 37 |
| `fdatasync`s past 200 ms | 17 | 0 | 28 | 0 |
| the syncer's sleep as it happened, p50 / max (ms) | 250 / 256 | 250 / 257 | 250 / 254 | 250 / 254 |
| a tenant passed over at a tick | -- | -- | 33 (0.29 %) | 41 (0.36 %), 3 at two ticks |
| pages apart, p50 / max (ms) | 258 / 920 | 255 / 268 | 251 / 718 | 251 / 784 |
| a write handed over after its answer, the longest (ms) | 1 026 | 286 | 765 | 829 |
| the oldest write a cut took (ms) | 267 | 235 | 364 | 343 |
| a load's time a cut would take a write older than 650 ms | 0.244 % (7 of 40 loads) | 0 | 0.014 % (4 of 160) | 0.017 % (3 of 160) |
| older than 1 000 / 1 750 ms | 0.004 % / 0 | 0 / 0 | 0 / 0 | 0 / 0 |

A sync's own time on the host is a page's arrival less the newest answer among its writes, the page's way to the reader and the reader's turn in it (a node's four readers, Python on the host, make 36 ms of its median); the guest's `fdatasync` is the kernel's, from the call to its return. The syncer's sleep is a file's from a sync's end to its next call, `wait_tick`'s 200 and 50 ms and the lock, and a node's clock thread's. The last two rows are the share of the load's time, from its first acknowledged write to the cut, during which the oldest acknowledged write no page had handed over was older than the bound: the chance a cut landing then would have failed the window, which needs no cut to land there. Main's run 47650231608, for scale, spent 1.77 % of its five single-file loads so, two of the five at some instant.

**What the trace showed.** On the disk the traced call takes the time: of the pages whose sync's own time passed 200 ms, 19 of 20 on the file and 83 of 84 on the node had an `fdatasync` longer than half of it -- 272 and 191 ms at the median -- the syncer's wake to its first call 0 and 1 ms at the median, and the page in the reader's hands 8 and 37 ms after the `fdatasync` returned. In memory no `fdatasync` passed 37 ms and no sync's own time 94 ms, and no sync passed 200 ms of the 14 416 there: under a tenth of the disk's share, as the rule fixed before the runs asked. The syncer kept its schedule on both: 250 ms of sleep at the median and 257 at most. So the time was the runner's disk -- a guest's flush is the host's `fdatasync` of the image (`cache.direct=on`, `write-cache=on`), which the temporary disk held for up to 669 ms in these runs and 941 ms in the trial -- and not the guest's ext4, its journal or QEMU, which the memory arm keeps and which took 37 ms at most. Each job has a runner of its own, and the stalls came by runner, as the history above found them coming by run: the node's 84 slow syncs in three of its eight disk jobs (35, 29 and 20), the file's 20 in four (14, 2, 2 and 2).

**And one thing that is the server's.** At 0.29 % of a node's tenant syncs on the disk and 0.36 % in memory, a tick did not hand the tenant over though it had writes waiting and its last sync was long done: its next sync came a tick later and its pages 485 to 543 ms apart, and three times in memory two ticks later, 770 to 784 ms -- a write handed over 829 ms after its answer, the memory arm's longest, and the 0.017 % of that arm's load time past 650 ms. Run 47666721717's first cut, tenant `a`: its sync at the tick 2.428 s into the load took 17 ms, its writes were answered at 20 every 20 ms through the next 250, and the tick at 2.679 handed `b`, `c` and `d` over and not `a`, whose next sync came at 2.940. The file's syncer has no such step, and none was seen there. What a tick hands over is what `Tenants::open_tenants` lists, which passes over a slot whose lock (`Slot::held`) another thread holds at that instant -- every request naming the tenant takes it (`with_slot`) -- as it passes over a slot opening or closing, and a tenant whose sync thread is still busy is passed over too (`Tenant::syncing`); the trace, which times no lock, does not tell the two apart. Its cost was that tenant's writes one or two intervals, none of the stalls above, and the ceiling of a second this change's first round kept passed every one -- a sync's own time of 750 ms was sized to pass them. #772 fixed it before this change landed: a tick looks again at a slot it found busy ([a node's syncs](#a-nodes-syncs), *A slot busy at the tick*). On its server -- four runs of the experiment's node arms, 47679614259, 47679627491, 47680474316 and 47681161681 (*On the rig since*, there) -- no tick passed over a tenant with writes waiting whose last sync had ended: in memory a tenant's pages came 251 ms apart at the median, 283 at p99 and 314 at most over 5 516 gaps, and a write was handed over 344 ms after its answer at the longest; on the runner's disk 800 and 841, at one tick whose every `fdatasync` took 456 to 557 ms.

**Main keeps the two guests' disks in memory.** Both `--sync 250` jobs now keep the data disk's images and its write log in a tmpfs of 6 GB (`linux-power-cut.yml`, `vm.sh`'s `DISKS`), the `--sync always` guests on the runner's disk as before. It is still a power cut: the cut is QEMU's kill, which takes the guest's memory, its page cache and its file system's unwritten journal and leaves what QEMU wrote to the image -- the host outlives the guest either way -- and the cuts that rebuild the disk as of its last flush replay the write log, kept beside the image, into an overlay of the image the logged boot began from, as before. What moves is the time a guest's flush takes, and with it the time a sync's own time is held to: the server's and the guest's, not the runner's disk's. What the two guests no longer meet is a disk slow for half a second or a second under a sync in flight, writes landing beside it; the `--sync always` guests meet it on the runner's disk at every cut, and the crates' tests hold that seam on demand -- an append past the buffer while a durability holds the disk (`fs.rs`'s `an_append_past_the_buffer_does_not_wait_out_an_fsync`) and a node's tenant held between its flush and its fsync while the others write and sync (`tenants.rs`'s `a_tenant_slow_to_sync_holds_none_of_the_others`). The tmpfs keeps every cut's images to the job's end and the write log of the boot under way: by the `DISKS` lines `vm.sh` prints after each cut, 0.8 GB at most on the file and 1.3 GB on the node in the eight runs, 1.8 GB on the node in the four after (run 47679627491, whose five loads ran 118 s, some 16 MB a second of load), the host's use then 7 560 of 15 983 MiB, 5 716 of it besides the tmpfs and the guest's 4 GiB among that. Five cuts at the window's 30 s would hold some 2.4 GB, and 2.7 while a lost cut's write log is replayed beside its image: 6 GB leaves 3.3 GB over that, and the host near 4 GB free were it full. This change's first round said some 0.5 GB and sized 4: one image's, not a job's.

**One number for both bounds, the disk's.** `SYNC_OWN`, a sync's own time, is the one number both bounds come from (`client.py`'s `ceiling` and `loss_bound`): a page comes a sleep and a sync after the one before, so the ceiling is 250 ms and one; a write answered just after a sync took its writes waits out the rest of that sync, the sleep and the next, so the loss bound is 250 ms and two. Both stand against a syncer stopped or stuck, which loses every write since its last page and more each second it stays; within the ceiling, a loss past the bound is a write no sync took, which the pages coming on time do not show (`test_client.py`'s `test_a_write_no_sync_took_fails_the_window_alone`); a syncer slowed shows in the median (350 ms, `SYNC_MEDIAN`), the sensitive rule, which stays. The table's two arms differ in nothing but the disk under the guest, so a sync's own time is the disk's as much as the server's, and a rig gives its own where it calls the check (`--sync-own-ms`); `SYNC_OWN`, its default, is the one main's rigs are measured for, the two Linux `--sync 250` guests with their images in memory: 200 ms, a ceiling of 450 ms and a loss bound of 650. `vm.sh` gives none where the data disk's images are in a tmpfs, so the default is the bound there, and `test_client.py` holds it to its 450 and 650 ms as numbers (a literal 200 in `vm.sh`, and a loss bound the tests read from `loss_bound`, were held by nothing: 750 there, or a bound of 850 ms in memory, passed every test). Anywhere else it refuses a `--sync <ms>` guest unless `SYNC_OWN_MS` gives that disk's own -- 750 for the runner's disk, where no `--sync <ms>` guest runs now -- so a guest that lost its tmpfs, or a `findmnt` that read nothing, fails rather than passing at a ceiling of 1 000 ms and a loss bound of 1 750, which none of the 43 passed-over ticks before #772 reached. Windows' rig serves `--sync always` alone and gives none: its last twenty runs on main (45640682284 to 47680268557, 2026-11-25 to 12-06) printed no `WINDOW` and no `SYNCS` line, `Check.window` never reached.

**How 200 was chosen.** Every load of the twelve runs -- the eight above, and for the node the four on #772's server too -- its kept events through the window's rules at each candidate: the loads it would fail, and the share of their load time a cut landing then would fail it (once a wait has passed the ceiling, every instant after; while the oldest acknowledged write no page had handed over is older than the loss bound, that instant). The runner's disk's single file counts run 47666713680's five untraced loads beside the forty.

| `SYNC_OWN`, ms (ceiling / loss bound) | file, memory: 40 loads | node, memory, before #772: 160 | node, memory, #772: 80 | ticks that passed a tenant over before #772, of 43, past the ceiling | file, runner's disk: 45 | node, runner's disk, #772: 80 |
|---|---|---|---|---|---|---|
| 150 (400 / 550) | 0 | 35, 13.0 % | 0 | 43 | 13, 24.6 % | 7, 8.3 % |
| 175 (425 / 600) | 0 | 35, 13.0 % | 0 | 43 | 13, 24.5 % | 4, 3.7 % |
| **200 (450 / 650)** | **0** | **35, 13.0 %** | **0** | **43** | 8, 14.9 % | 4, 3.7 % |
| 225 (475 / 700) | 0 | 35, 13.0 % | 0 | 43 | 8, 14.9 % | 4, 3.7 % |
| 250 (500 / 750) | 0 | 35, 12.9 % | 0 | 42 | 7, 11.6 % | 4, 3.7 % |
| 300 (550 / 850) | 0 | 3, 1.5 % | 0 | 3 | 5, 8.6 % | 4, 3.7 % |
| 500 (750 / 1 250) | 0 | 3, 1.5 % | 0 | 3 | 1, 3.0 % | 2, 1.8 % |
| 750 (1 000 / 1 750) | 0 | 0 | 0 | 0 | 0 | 0 |

Every failure in the table is the ceiling's; the loss bound failed no load at any candidate here. The number sits between what the fixed server does in memory, which the bounds must leave alone, and what the ceiling is there to find. On #772's server a node's tenant's pages came 314 ms apart at most (283 at p99, 297 at p99.9, over 5 516 gaps), a file's 268, and a write was handed over 344 and 286 ms after its answer at the longest. Before it, 43 waits in the 160 node loads in memory were ticks that passed a tenant over -- 40 at one tick, 486 to 542 ms, and 3 at two, 770 to 784 -- and no other wait passed 321 ms. A passed-over tick reads two intervals and the later sync's own time less the earlier's, so the ceiling belongs under 486 and over 314: 200 puts it at 450, 136 ms over the node's longest gap and 182 over the file's -- a sync allowed 200 ms past the interval where the slowest page came 64 and 18 ms past it, three and eleven times that, six times the node's p99 -- and 36 ms under the least passed-over tick. It would let through a passed-over tick after a sync 50 ms slower than the one after it: a swing that wide shows in 2 of the fixed node's 5 516 gaps (187 to 314 ms), and a server that passed ticks over did so five times a run. 250 would have let one of the 43 through (486 ms), 300 all but the three double ones, 750 every one; 150 or 175 would have caught them as well with 86 or 111 ms of room over 314, and this change takes the larger room. The loss bound, 650, has 306 ms over the node's longest handover and 364 over the file's, and is the window's 650 of the history above again. Judged by the head's `Check.window` itself -- each load's kept events, its cut's time, and what the cut took read from its kept check's `WINDOW` line -- all 40 file loads and all 80 node loads on #772's server pass, and 35 of the 160 node loads before #772 fail, each at the ceiling alone and each at a passed-over tick (the longest waits 501 to 784 ms), its `NODE` line naming the tenant: this tenant's alone at 32, another tenant passed over at the same instant at 3.

**A slower runner, and the red chance.** A runner whose in-memory syncs ran 136 ms longer than the slowest of these twelve runs' -- 94 ms on the host at the longest, 36 of it the node's four Python readers' turn -- would fail the node's ceiling, and one 182 ms longer the file's; the loss bound, only two such syncs back to back with a cut between. On main before this change -- the guests on the runner's disk, 650 ms and a second -- a cut had taken a write past 650 ms during 0.244 % of a single file's load and 0.014 % of a node's tenant's in the eight runs' disk arm, and run 47650231608 spent 1.77 % of its five single-file loads so. Now, in memory against 450 and 650 ms: no instant of the 120 loads' 2 129 s on #772's server; on the server before it, 13.0 % of a node's tenant's load time, every second of it after a passed-over tick, the ceiling doing its work. On the runner's disk these bounds would fail 8 of 45 single-file loads (14.9 % of their time) and 4 of 80 on #772's node (3.7 %), at `fdatasync`s of 456 to 669 ms; that disk's own, 750, fails none of its 305 loads, its ceiling 80 ms over the file's longest gap (920 ms). Run 47650231608's fifth cut, 853 ms, and two syncs of 700 ms with a write gone 1.6 s before the cut fail the bounds of memory and pass a rig giving 750 (`test_client.py`).

**The reader's stall is the host's.** Main's first run with these bounds, 47713217506 at 649fb968, was green, and what came nearest the ceiling was the rig. The node's fifth cut: its four tenants' longest waits 406, 406, 406 and 401 ms, each between pages 92 and 93, each reader's turn -- from a page's head to its request for the next -- 400, 396, 395 and 391 ms at most, so that each page came 6 to 11 ms after its reader asked (the gap less the turn, from its `SYNCS` and `WINDOW` lines: the run's events were not kept): a sync done while the reader was not asking waited on disk to be asked for, and the gap counted the stall, 44 ms under the ceiling. Four processes stalled at one instant are the host's, not a tenant's reader's own. The run's other node cuts had turns of 81 to 104 ms at most (cuts 1 and 3), 244 to 250 (cut 2, at one instant whose gaps, 517 to 530 ms between pages 56 and 57 (`d`'s 52 and 53), no write waited through whole: the writers stopped with the readers) and 28 to 31 (cut 4), and waits of 273 to 305 ms; the single file's turns were 24 to 27 ms and its waits 257 to 266. Over the 280 memory loads of the twelve runs above, whose events were kept -- 20 019 pages, 19 739 turns -- the turn was the reader's own work, mostly the page's body parsed (from the head to the page's note, 15 to 21 ms at the median): 22 ms at the median, 28 at p99 and 37 at most on the file; 21, 41 and 50 on #772's node; 16, 32 and 123 on the node before it, the only turns past 100 ms four at one instant of run 47669632683's second cut (118 to 123 ms), whose requests the server held 125 to 148 ms more for their syncs, so that the turn cost nothing. No page of the 280 loads came sooner than 125 ms after its request, and every one held an acknowledged write sent after its request, 46 ms after it at the least: the server held every request, the reader always waiting. At the 41 of the 43 passed-over ticks that were between two pages the turn before the late page was 8 to 28 ms (15 at the median) and the server held the request 465 to 770 ms; one more was the first page's, whose request goes out as the cursor comes, and one ran to the cut.

So a stretch between two pages is held to the ceiling less the part of the reader's turn inside it past 100 ms (`READER_TURN`), where the page after it may have been on disk when asked for: none of its acknowledged writes sent after its request (`client.py`'s `newest`, `stall` and `waits`); the `NODE` line reads the other tenants' waits by the same rule. The host's clock is read just before a write goes out and just before the reader asks, so a write sent after the request landed after it, and a page holding one was synced after the reader asked: the server held the request, and the stretch is the server's whole, however long the turn before it and however soon the page came -- a tick that passed a tenant over while its reader stalled 410 ms reads 508 ms, its page coming 98 ms after the request with 22 of its 127 writes sent after it (`test_client.py`). Taking the stall off where the page came within 100 ms of its request, as the first version of this rule did, read that tick at 198 ms and let it through, on a threshold nothing measured -- no kept page came sooner than 125 ms after its request, every one held; how soon a page comes says how fast the server answered it, on disk or held, and that time is the server's either way: a page on disk that came 360 ms after its request reads 460 ms and fails, the line naming the 300 taken off. Only the excess comes off: `SYNC_OWN` was measured on the host with a turn in it, so a turn taken off whole would count it twice, and taken off whatever the server did would read a tick passed over while the reader stalled 300 ms, the server holding the request 208 ms more, at 308 ms. 100 ms is twice the fixed node's longest turn, about the 81 to 104 of main's first run's cuts 1 and 3, and decides no verdict but a page's that came 350 ms after its request: a stretch the stall is taken off reads its turn's first 100 ms and the page's way from the request. What the events cannot tell apart is a sync late inside a stall that outlasted it -- its page on disk when asked, holding what a stall over syncs on time would leave it, how long it lay there unknown: the check takes the stall off and reads the clock from below there, a tick passed over inside a stall of 600 ms reading 106 ms, the stall named on the line. Neither does it read a stall in the stretch from the last page to the cut, whose request has no time noted: that counts whole, and fails only where the turn ran 450 ms up to the cut. Through the changed check every one of the 43 passed-over ticks reads as before, 486 to 784 ms with nothing taken off, and the same 35 of the 160 loads fail; the 120 loads of the file and of #772's node pass, every line as main's but for the new clauses: nothing is taken off in any of the 280, every page holding a write sent after its request. Run 47713217506's fifth cut would read its stretches between pages 92 and 93 at 106, 110, 111 and 110 ms where its pages held no write sent after their requests, as pages coming 6 to 11 ms after them with the one sync done in a 400 ms turn would (the reader's model in `test_client.py`); a page holding one would read whole, 401 to 406, under the ceiling either way. Its `WINDOW` lines name what was taken off, how soon the page came after its request and when its newest write was sent before it, and its `SYNCS` lines the turns past 100 ms and how many were the reader's stall, so a stall shows in a green run and measures itself.

The median is left as it reads: a stall moves it only once more than half a load's gaps hold one, and no kept load had a stall, main's first run one instant of one in a cut at most; a reader stalled at most of its pages would read as a slowed syncer, its `SYNCS` line counting the stalls. The file's check is the same code: none of its turns has passed 37 ms, so nothing is taken off there yet, and its one reader stalled would be the same host's. The loss bound is untouched: it is read from the cut and the answers, not the pages, and a host stall only shortens the span it holds -- a write's answer noted later, the kill later than the clock read before it; the fifth cut's losses, 240 to 242 ms, were above its other cuts' (6 to 213 ms) and far under 650, the single file's fifth 255. Rejected: a wider `SYNC_OWN`, which lets the passed-over ticks through (*How 200 was chosen*) and still fails a longer stall, its gap growing with it (1 506 ms at a stall of 1.5 s); a reader that asks without a turn, sending its next request before reading the page, which shortens the reader's own work and not the host's stall -- four readers, four processes, stalled at one instant, and at cut 2 the writers with them; and a time the server stamps on a page, when its sync was done, which would tell a sync late inside a stall from one on time -- a change to `/_changes`, the server's.

**arm64 is not cut: its runners have no KVM.** A `ubuntu-24.04-arm` runner is a Hyper-V guest on Neoverse-N2 (Azure's kernel, 7.0.0-1017-azure), which Hyper-V starts at EL1: its kernel says `kvm [1]: HYP mode not available`, and there is no `/dev/kvm`, `modprobe kvm` or not (run 43438990710's probe). QEMU there would emulate the guest instruction by instruction (TCG), a power cut of an emulated machine whose timings, and so whose cuts, are not a real one's; no such guest is run in arm64's name. What arm64 has instead: the release's aarch64 build is the same code, its NEON kernels run in `test (macos-latest)`, and `desktop.yml` drives the released server on `ubuntu-24.04-arm` -- none of them a power cut. A cut of an arm64 guest needs a runner with nested virtualisation -- a larger runner that offers it, or one of the project's own -- or a machine at hand, and is the rest of roadmap row 113.

**Not covered.** ext4's options beyond its data modes -- `data=writeback` with delayed allocation off (`nodelalloc`) or `dioread_lock`, where an append's blocks are allocated as written and a length reaching the disk first can show an earlier file's bytes rather than zeros -- XFS's other options, `nobarrier` on either, and every other file system; `--sync <ms>` but 250, and 250 on XFS or with spills and compacts of the client's own; a node of more than four tenants under `--sync 250` (above), and one whose tenants outnumber its sync threads, each tenant's sync waiting its turn there; a node's archive (`fennec archive --tenants`), the router in front of it, a promotion after a power cut, a standby's own power cut and a single file's replica; the native library; arm64 (above) and other kernels; the root disk's cache; any subset of the writes after the last flush but none of them; on Windows' rig, whose write log is still a file QEMU writes, an entry of that log short of its data with entries beyond it and no place never written before them ([below](#a-place-taken-and-not-yet-written)), replayed as the zeros it reads as; on either rig, that a server waits for its fsync before it answers, which a pass on the rebuilt disk does not show (below); a real disk's firmware -- a flush answered and not done, a sector torn inside a write. As on Windows, the host's own durability, which `kill -9` never tests.

### A place taken and not yet written

**The cut that showed it.** Run 47445368404 (the push of 38528a13, 2026-12-04), the `data=writeback` guest's fourth cut, on the disk rebuilt as of its last flush: `batch 40001046 was acknowledged and is gone`, its one violation, the same cut's disk as QEMU left it passing every check. A compact and a 20 MiB spill were in flight. The times kept are the client's, each stamped once a thread of its one interpreter had read an answer, the spill's thread then encoding its 20 MiB: it noted the batch's answer 55 ms after its send and 3.5 ms before the first broken connection -- and some 9 ms after `kill -9` had returned, by the check's own lines (the clock read at ...791.620 before the kill and ...791.635 after it, the note at ...791.644). So those times say neither how long the server took nor how long before the cut it answered, only that the answer had left the guest when QEMU died. The sync log held 75 entries whole on the disk QEMU left and 73 on the rebuilt one, which lacked the batch and two writes in flight that the other held; and the replay had read `6367 entries whole in the log (its superblock counted 6370)`, 58 writes of 64.0 MB after its last flush dropped, a megabyte each as a compact's are. The cause is the order `blklogwrites` keeps its log in (`block/blklogwrites.c`, QEMU 10.2.1, the runner's): `blk_log_writes_co_log` does the request on the disk and then logs it (`blk_log_writes_co_do_file(&fr); blk_log_writes_co_do_log(&lr);`), and `blk_log_writes_co_do_log` takes the entry's place under the driver's mutex -- `entry_start_sector = s->cur_log_sector`, `s->nr_entries = entry_seq`, `s->cur_log_sector += entry_nr_sectors` -- lets the mutex go, and only then writes the entry there, header and data in one `bdrv_co_pwritev(s->log_file, entry_offset, ...)`, which yields; a flush's entry written, it writes the superblock with `super.nr_entries = cpu_to_le64(s->nr_entries)`, the places taken by then, written or not, and returns, and the guest is answered. QEMU 8.2.2 orders it the same, with no mutex. So while a megabyte's entry is on its way to the log, a flush that took a later place is written, counted and answered, and a kill then leaves zeros where the megabyte's header goes and a whole flush beyond them. `replay.py`'s walk stopped at the first place not whole and replayed up to the last flush before it: a disk older than a flush the guest saw complete, an acknowledged write gone by the rig's doing.

**That order, shown with QEMU itself.** A `qemu-storage-daemon` (10.0.13, Debian 13's, whose `blk_log_writes_co_do_log` is 10.2.1's but for the graph lock's name at the open) exported a disk under `blklogwrites`, its log behind an NBD server written for the purpose, which takes a write of a megabyte or more and neither writes nor answers it. A megabyte's write was sent; 0.3 s later, on another connection, a write of 8 KiB and a flush. The write was answered, then the flush, the megabyte's still unanswered, and the daemon was killed: its log held a superblock counting 5, a write and a flush from before, 2 049 sectors of zeros, the 8 KiB write and its flush. The walk as it was took two entries and replayed the first write alone -- a write its client had been answered for, and for the flush after it, not on that disk -- and the walk as it is reaches the flush and replays both. The flush was answered only once another reply had crossed the log's connection: QEMU's NBD client holds a request already answered behind the one reading the socket (`nbd_recv_coroutines_wake` takes `receive_mutex`, held across the read), so the daemon was sent small writes elsewhere until it answered; a log in a file, as the rig's was, has no such wait. Under load and no hand on the log, the same daemon killed at a random time while tens of connections wrote megabytes and a few wrote 8 KiB and flushed (786 kills, Docker on a laptop): with the log a file as the rig had it, 61 of 400 logs held a place never written with entries beyond it, one of them a whole flush beyond it, and 46 an entry whose header was there and not all its data, entries beyond it too -- `kill -9` ends a thread's `pwritev` between two pages; with the log opened `O_DIRECT`, 85 of 160 held such a place and 11 a whole flush beyond one; with the log behind a `qemu-nbd` of its own, 15 of 226 held such a place, none a flush beyond it and none an entry short of its data. In none of the 786 had the client yet seen the flush beyond the place answered -- its threads read an answer milliseconds late -- so the load alone never made the loss itself; the held megabyte did.

**How far that is shown for the cut that failed.** Its log was not kept -- 784 MiB, removed once replayed -- so the flush beyond the place was never read. What was kept shows it was there. The sync log on the disk QEMU left held 75 entries and the rebuilt disk's 73 (the rig's reading of both; the rebuilt disk's files are kept, and its last entry, 4 969 bytes, holds the eight ids of batch 40001045). The client was answered change 99051 for that batch and 99059 for batch 40001046, the next eight numbers, so the lost batch's record begins entry 74; entries 74 and 75 are 5 619 bytes between them, a batch and the two single puts in flight, which the disk QEMU left held whole and the rebuilt one did not. The sink appends one entry a sync and returns from it only once that entry's `fdatasync` has (`Disk::sync` under the disk's mutex, `Tail::sync`, `SyncLog::append`: `write_all_at`, then `sync_data`), so entry 75 was handed to the guest's kernel only after the `fdatasync` covering the batch had returned -- before the kill. ext4 returns from an `fdatasync` once the data is written and the device has flushed (6.8, the guest's: `ext4_sync_file`'s `file_write_and_wait_range`, then the journal's commit or `blkdev_issue_flush`), and QEMU passes a guest's flush by only where no write has finished since the last flush began (10.2.1's `bdrv_co_flush`, `flushed_gen == current_gen`), a write finishing there only after `blklogwrites` has logged it. So a flush's entry lay whole in the write log after the sync log's write, its superblock written and the guest answered, and the rebuilt disk lacked that write: the walk stopped short of a flush the guest saw complete. The other figures fit. The entries the walk took end 782.9 to 783.1 MiB into a log of 784 MiB or more, so it stopped at a place never written with some 0.9 MiB or more of the log beyond it: a megabyte's place and a later entry's bytes. The count is three past the walk: that megabyte, one write and one flush -- a sync here is the sync log's one write and the device's flush, the log being written over in place (the file the cut left holds an earlier generation's entries past this one's end) -- which makes the count that flush's own number, as the daemon's 5 was. And of the 640 lost-cache cuts in the logs kept -- 565 in 52 runs of this rig, 75 in 38 of Windows' -- the count was past the walk in two, both here: run 43010736756's I/O error (above) and this one; it was equal to the walk in 348 and behind it in 290. So the lost batch was the rig's: by the disks kept and by the order of the sink's, ext4's and QEMU's code, read and not run against that log. What stays open is below the server, a guest kernel or a QEMU answering a flush it had not done. A server that answered a write no fsync covered is not among what this cut can have been -- the batch's own `fdatasync` had returned before the kill, whenever its answer went out -- so the other reading of the count, a superblock written some sixty places late by a flush before the place, has nothing left to explain.

**What a pass on the rebuilt disk does not show.** That disk holds every whole write placed before the last whole flush's entry, and it is not the worst a power cut may leave. A flush's entry is whole in the log before its superblock is written and before the guest is answered, so the last whole flush need not have been answered; and a write's place is before a flush's wherever its request on the disk returned before the flush's did, whether or not the guest had seen it complete when it asked for the flush. So a write a server answered between its write and its `fdatasync`'s return is on the rebuilt disk whenever any flush's entry follows its own -- the journal's, or its own sync's not yet answered -- and under a load that flushes every few milliseconds (that cut's log held 2 762 flushes) that is nearly always. The `lost` verdict then passes: it does not show that a server waits for its fsync, and a cut of the shape that failed here passes from now on whoever is at fault (`test_the_last_whole_flush_need_not_have_been_answered` pins the rule). A `lost` verdict that fails still says what it says -- an answered write no whole flush follows in the log, the server's or what is below it -- and what the rebuilt disk is for is the rest: the file system's recovery and the server's from a disk without its unflushed tail. That no write is answered before the `fdatasync` of its sync-log entry has returned, under `--sync always` with a compact beside the database and a spill in flight and that fsync slowed, is the sink's order (`fs.rs`, `synclog.rs`) and a test fennec-core does not have under that load. It is a follow-up this cut does not owe -- nothing kept of it points at the server -- and nothing in fennec-core was changed here.

**What the replay does now.** Told its log was served whole (`--served`, which Linux's rig passes), the walk goes on past a place never written: zeros where a header is due, then the first sector holding a byte, which is the next written entry's header -- a write or a discard of a sector or more within the disk, or a flush of none at sector 0, no other flag, zeros to the sector's end (`header`) -- the chain from it holding to the log's end, or to a last entry the log ends inside, which is dropped. The whole writes before the last whole flush are replayed, in the log's order, and those whose places hold nothing are left out: each was still on its way to the log at the kill, so the guest never saw it complete and no flush it asked for covered it. A write after the last flush is dropped as before, whole or not. Where an entry's place is in doubt no disk is rebuilt: a sector that is neither such a header nor zeros where one is due, more than 1 024 places never written or more than 1 024 entries after the first -- no write in flight at a kill, a write the log did not take -- or a count more than 1 024 past the entries; and, where the script is not told its log was served whole, a place never written with a whole flush beyond it. That last is Windows' rig, whose log is a file QEMU writes itself: an entry beyond the place may be its header and part of its data (`kill -9` ends a thread's `pwritev` between two pages), and no walk can tell it from a whole one. Walked past, such a megabyte's zeros went onto the disk under the later flush in 3 of the 380 file kills whose counts are kept, where the walk as it was replayed one in 1; stopped at, the place leaves a disk older than a flush the guest may have seen complete. Neither is a disk as of a flush. With no flush beyond the place nothing beyond it is replayed and the disk is the one the walk always rebuilt, so nothing is refused. The script then says `REPLAY could not rebuild the disk as of its last flush: ...; the rig's failure, not the server's; nothing replayed` and fails: either rig's cut ends there as the rig's (`RIG cut N: could not rebuild ...` in the summary; Windows' with exit 3, its rig's own, neither disk checked, which `test_watch.py`'s `Cut` holds -- as its `vm.sh` was, the pipe's status ended the step with a check's exit 1 and no line in the summary, the count's refusal before it too) -- never a pass, never the server's failure. Its output lists the log's last 48 entries and every place never written (`TAIL`), kept with the run's logs, so a failed check after it can be read from the log's own order. `test_replay.py`, run by CI's `fmt` job, holds it over logs written in the format: a flush beyond a place, as the cut's count reads; two places; one at the log's very end; a write beyond a place and no flush after it, dropped; a log that ends inside its last entry; a data sector that reads as a header, inside an entry and where the walk would have to guess; each refusal, the file's among them -- a torn megabyte beyond a place, which a walk going past the place in any log replayed as 1 792 sectors of zeros -- and a place with no flush beyond it, replayed as ever in either kind of log; and forty logs drawn at random with every entry whole, their entries, their summary line and the bytes on the disk the walk's as it was (a log that ends inside its last entry no longer counts that entry in its line; its disk is the same). What no walk can see is an entry whose header is in the log and whose data is not all there, with entries beyond it: its zeros read as data. So Linux's rig hands `blklogwrites` its log through a `qemu-nbd` of the log's own (`log_server`, `--cache=unsafe`, a sparse file as long as no log gets), which the kill of QEMU leaves running: an entry is one NBD write, taken whole or dropped, and the cut waits for that server to end before it reads the log. One kill in each of 12 was then replayed by `replay.py` itself into a fresh disk and read back: every write a client had been answered for before a flush it was answered for was there, byte for byte, and every megabyte replayed whole. The script as it now is went through the same harness again: 12 more kills replayed end to end with `--served`, one of them past a place never written, each disk as promised; 40 kills behind the server, 4 with such a place, none refused; and 240 with the log a file and no `--served`, 44 of them holding a place with entries beyond it and 3 a flush beyond one -- each of the 3 refused in the script's words -- with a torn entry in 26 and replayed in 1, where it lay before any place and the walk as it was replayed it too. Windows' rig still hands it a file: until its log goes behind a server too, after its `vm.sh`'s other changes land (#741), a cut whose log holds a flush beyond a place ends there as the rig's with the script's line (`RIG`, exit 3), and a torn entry with no place before it is replayed as its zeros (not covered, above). That a header reaches the log before its data or with it -- a file's `pwritev` in its buffers' order, the server's one write -- is what the walk's first sector after a place stands on, not the chain: a place holding data and no header is one neither log can hold. Run 47497560954, dispatched from ff36a392, was the rig's first with the log behind its server: green on all seven guests in 22 min 47 s from its dispatch, the three that feed with their times beside their files; its 14 lost-cache cuts' logs, 47 MiB to 3.4 GiB, held no place unwritten, the count equal to the entries in 9 and behind them in 5, each replayed in 12 s at most. Windows' run 47497563500 beside it, on the same script and a log in a file, was green too. Both ran the walk as it went past a place in any log, before it asked to be told how its log was served. Neither cut landed at such a place, as none in 640 had but one: the tests above are what holds the walk, and these runs that nothing else broke.

**A guest that did not boot, once.** Run 47504294859, dispatched from 785eddcc with the walk told how its log was served, was red at its first attempt: six guests passed, and the `data=writeback` one ended at its second cut with `no ssh after 302s (boot2-lost)` -- the boot of the rebuilt disk, after the same cut's disk as QEMU left it had passed its check. It was no verdict on the cut. The serial log shows the guest's own boot failing 5.5 s in, as the fsck of /boot finished: `/dev/disk/by-label/BOOT: Can't lookup blockdev`, `Failed to mount boot.mount`, `Dependency failed for local-fs.target`, then emergency mode and no sshd for the 300 s the rig waits. /boot is a partition of the root disk, which the image's fstab mounts and the rig never reads; the data disk, rebuilt or not, is another device (its label `fennecd`) which no boot mounts, so neither the replay nor the server had a part in it. Why the link was not there for that instant is read from systemd's lines and not seen, the guest's journal of that boot being out of the rig's reach: systemd had found the device and, as the mount failed, stopped the fsck's unit, which is bound to it (the one for /boot/efi stayed): the device was gone from its view too, as when udev withdraws the label's link -- most likely probing the partition again as the fsck let go of it, which opens it to write and, the kill before having left /boot mounted, had its journal to replay. The same three lines in the same order -- /boot's fsck done, its mount begun, /boot/efi's fsck done -- are in the two boots after cuts before it, which mounted. The job run again passed, and Windows' run 47504297265 at the same commit was green; a failure that passes on a rerun is a bug all the same ([reruns](conventions.md#reruns)), and this one was the rig's twice: a boot that depended on a mount nothing uses, and a line that named no cause and no owner. cloud-init now makes every mount of fstab but the root's `nofail`, its device waited for 10 s (`user-data`); `vm.sh boot` holds the restarted guest's `local-fs.target` to requiring no mount but the root's, the fstab a line of the summary (`FSTAB`), and fails as the rig's otherwise; and a wait for SSH that ends without it is `RIG the guest did not boot as far as SSH (...)` in the summary, with the lines that boot's serial log failed at and its last 80 -- no file of the server's was read then, and it is never a cut that lost writes. How a cut is judged did not change. Run 47508272373, dispatched from a5921f4f, was the first with it: green on all seven guests in 23 min 21 s from its dispatch, each one's summary reading `FSTAB / discard,commit=30,errors=remount-ro; /boot defaults,nofail,x-systemd.device-timeout=10s; /boot/efi umask=0077,nofail,x-systemd.device-timeout=10s; local-fs.target requires: -.mount`, and each of the 52 boots it waited for answering over SSH in 12 to 16 s. Whether any of them lost that race no log says -- a green job keeps no serial log -- so the run shows the fstab as made and nothing else broken, not the race met and survived.

## The one shutdown

**Every way a server stops is the one shutdown** (`fennec-server`'s
`durability`). `SIGINT`, `SIGTERM` and `SIGHUP` store `SHUTDOWN` in their
handler, which is all a handler may safely do, and the thread that syncs
-- `run_syncer` over a file, `serve_dir`'s loop over a node's tenants --
sees it within `LOOK`, 200 ms (`wait_tick`): the held writes answered
(`waits::end_all`), what was registered to run first (`before_shutdown`:
`--follow`'s follower stopped with every change it applied on disk, the
traces sent), then the final sync and the checkpoint, the write lock held
to `process::exit`, so no write is answered between the sync and the exit.
Held so, a database is never dropped, so the shutdown asks for what its
drop did to the file, the sync log let go after the sync and checkpoint
(`Database::close_log`, [the sync log](#the-sync-log)); a new step after
the sync comes before it. `close_log` first ends the file with a close's
mark and syncs it, which the drop writes unsynced: the next open finds the
run stopped clean and keeps its history, where one finding no mark forks
it, so no change stream resumes past changes a power loss took
([replication.md](replication.md#a-streams-history)). The syncers slept a whole `--sync` interval before they looked, so
`--sync 5000` exited 5.04 s after the end of its stdin, its lock held
against the app's next open of the file, and `--sync 60000` would have let
docker's SIGKILL, 10 s after its SIGTERM, come before the final sync; the
interval is still counted from the end of the last pass, so a flush comes
as often as it did -- under writes, `--sync 250`'s flushes 260 ms apart
before and after, and an idle `--sync 60000` server 10 ms of CPU in 30 s,
the resolution `ps` reads it at. A failure of what runs beside the
database goes the same way with an exit code (`stop_with`): the HTTP
listener's `serve_on` ending (1), `--follow`'s mirror stopping (1) -- which
exited the process from its own thread and so cut short a shutdown already
under way, whose `before_shutdown` was waiting for it, the sync among what
was cut -- the scheduler's thread ending, a file's or a node's, on a panic
outside any run (1, `stop_failed`: fennec-http hands it a failure, the
server the code; `a_scheduler_s_failure_ends_the_server_with_1`) and a
thread the start cannot make (2, as it exited before). So does a final sync
that fails (1), a file's or a tenant's of a node, which
`Tenants::shutdown_with` counts: up to 1.0.0-rc.1 both exited 0 under their own
`sync error`, the node's last line saying `1 open tenant(s) synced`, and a
supervisor read a clean stop over writes no disk held. A storage error met
before the stop counts as one, whether or not a write waits: what the syncer or
an archive's last flush handed the system and could not fsync leaves nothing
dirty, and was `no pending writes`
(`a_stop_after_a_storage_error_is_no_clean_one`,
`a_node_whose_tenant_s_last_sync_fails_exits_with_a_failure`).
The mirror stores its code (`exit_with`), then tells that wait it has
stopped, so the wait is not its `STOP_WAIT` and the exit cannot come before
the code, and only then asks for the shutdown. Nothing waits before the
code either: the follower returns a failure at once, only a clean stop
waiting for PostgreSQL to let its slot go
([replication.md](replication.md#follow)), and the code is stored before
the line saying why. A first form of that wait ran on a failure too, up to
10 s, and a SIGTERM in it outlasted `STOP_WAIT` and exited 0, with a
checkpoint (`fennec-server`'s
`a_follower_that_fails_stops_the_server_with_its_code_before_it_waits`). A
follower whose thread panics goes the same way -- the release profile
unwinds -- by a guard its thread drops on an unwind too
(`mirror::Ending`), the code stored first: the thread's end let the wait
go and nothing more, and the server served a mirror that no longer moved
and exited 0 at its next shutdown, with a checkpoint
(`a_follower_that_panics_stops_the_server_with_its_code`). The waits before
the final sync run one after another: the held writes' answers
(`HELD_GRACE`, 2 s), the TLS ends (`conn::END_GRACE`, 0.5 s), then what
`before_shutdown` registered, in its order -- the traces' flush (2 s, where
tracing is on), the follower's wait (`STOP_WAIT`, 5 s). Each hook is given
the moment the shutdown began, and the follower's wait counts from there:
the follower began stopping then, at the same flag, beside the waits
before it. Counted from its own start, with `--follow` and tracing the
waits came to 9.7 s with `LOOK`, 0.3 s of docker's 10 left for the final
sync; now it begins 5.2 s after the signal at most
(`the_wait_for_the_follower_counts_from_the_shutdowns_start`). That is
`LOOK` and `STOP_WAIT` alone: the final sync waits besides for the write
lock -- a long statement, or the follower's own batch put where its wait
ran out inside one -- on Windows, past a close, a logoff or the system's
shutdown, for `sync_first`'s two fsyncs where they and the graces outlast
`STOP_WAIT`, and, where the syncer was inside a periodic fsync when the
signal came, for that fsync, the shutdown beginning only once it is
through. A SIGKILL
past the waits cuts the final sync and the checkpoint: what `--sync` left
unsynced, and the graph's image, which the next open links again. A shutdown writes a
checkpoint only once the HTTP thread started (`serving`, unless a stop was
asked for before that thread was: read after it, the flag was a
supervisor's answer to the thread's own `listening on` line 1 time in 200
beside 16 busy loops, and a server that had served kept no graph) and only
when it exits 0 (`checkpoints`), a server's or
a node's (`Tenants::shutdown_with`): a checkpoint rewrote the whole file
then -- it appends each graph that changed now (`Database::keep_graphs`,
[hnsw.md](hnsw.md#graphs-in-the-tail)), a record of the whole graph each,
which a failed start's tries would add up as well -- and the review of #383 measured a file server of 100 000 64-dimension
vectors whose port was held log `checkpoint written` at every failed start,
its inode new and its file 26.4, 28.4, 28.9, 29.3 MB, each graph a part
(the next open still linked 91 691 vectors), a `--dir --replica-of` standby
rewrite its vector tenant at each, which `fennec-node.service`'s
`Restart=on-failure` repeats, and `--follow` make its slot and publication
and copy 200 000 rows within `STOP_WAIT` before it exited 1. A `--follow`
server whose PostgreSQL refused it served before its mirror failed, and
rewrote a file of 6 000 vectors at each of three tries, a new inode each
time: a failure is not a stop asked for, and the graphs `link::keep` appends
as they change keep the next open's linking short without a checkpoint.
So both listeners, `--metrics`' and the HTTP one, are bound straight after
the open -- before the guard `--follow` puts on it, the history settled
(a failed `--promote` had forked and synced its file, 24 bytes, and a first
start as a primary gave its file a history), and anything running beside
the database: the graph keeper, the sweeper, a replica's follower, the
mirror, the stdin thread, a node's tenants. Not before the open, whose
reading of a large file a connection would wait out in the backlog. An open
address without a token is refused with the flags, exit 2, before the open
(`fennec_http::exposed`, which counts an empty token as none). What fails
before anything writes the file or runs beside it -- a flag, the lock, the
open, a port -- exits where it fails, with the exit codes it had: 1 for a
file server's HTTP port, 2 for a node's and for `--metrics`'. It has
written `<file>.lock` (`fennec_abi::lock::hold`, taken before the open and
left on disk, as every server leaves it) and what the open writes, no
more: a file, or a node's directory, made where none was (an empty file is
8 bytes), a torn tail cut, and on Linux and Android a sync log's entries
written back into the file (`synclog::recover`), the writes an earlier
process had made durable. Taken
before the tenants open, a node's port queues the connections that come
while they do: a standby of 400 vector tenants took 1.36 to 1.67 s to
answer, macOS kept 128 connections in its backlog and the rest of a burst
had their SYNs sent again, for up to some 4 s, and through a router a
request waits up to `--upstream-timeout` -- where before they were refused
at once. No request was answered by a half-started node. On a node the
signal handlers are installed once the tenants a standby follows are
open, as before: a SIGTERM while they open stops it at once by the default
action, rather than wait for each to open past a supervisor's grace. What
its followers had applied by then is not lost to the primary: a replica
asks from its file's own position, so the primary sends it again.
Windows raises no `SIGTERM`, and the CRT's `signal` caught Ctrl+C alone:
Ctrl+Break, its `SIGBREAK`, ended the process by the default action, as
closing the console did, with no final sync. There
`install_signal_handlers` is kernel32's `SetConsoleCtrlHandler` in the
CRT's place (`durability/windows.rs`, [windows.md](windows.md#4-stopping-console-events-and-services)),
its handler run on a thread the system makes for it, Ctrl+C turned on
first (`SetConsoleCtrlHandler(NULL, FALSE)`: a process started in a group
of its own begins with it off). Ctrl+C and Ctrl+Break store `SHUTDOWN` and
return. The console's close -- its window shut, or *End Task* --, a logoff
in a user's session and the system's shutdown store a deadline and then
the flag, and hold the handler until the syncer's `process::exit` ends its
thread: their handler's return lets the system end the process at once,
and it waits 5 s for one at most. Those five seconds are the whole
shutdown's, and its waits came first -- the held requests' grace (2 s),
the TLS connections' (0.5 s), the hooks (an OTLP flush of up to 2 s, the
mirror's join) -- 4.7 s with tracing on, so under `--sync <ms>` or `off`
the buffered writes were lost where the system ended the process before
the final sync. Past a deadline the shutdown syncs first: before the
graces, again before the hooks (`windows::sync_first`, a node's tenants
through `before_the_deadline`), then its final sync and checkpoint as
before. Every write acknowledged before the event is on disk within `LOOK`
and an fsync; one acknowledged during the graces reaches it with the next
sync if the process is still there; a checkpoint cut short leaves the file
whole as a failed rewrite does. Ctrl+C and Ctrl+Break, with no timeout,
keep a signal's order. A logoff in session 0, the services', which it
reaches at any user's logoff, is passed on: a server run as a service
outlives it, as the JVM's handler passes it on where its window station is
not visible -- whether a service wrapper's child gets the default handler
a service's own process gets is unverified ([windows.md](windows.md#4-stopping-console-events-and-services)).
Ctrl+Break is the one event a process can send another, to a process
group (`GenerateConsoleCtrlEvent`, the group made by
`CREATE_NEW_PROCESS_GROUP`), so on Windows it is a supervisor's `SIGTERM`
and the tests' (`support::Server::terminate`); a service runs under a
wrapper that sends it, or Ctrl+C, and waits before it kills (WinSW, NSSM).
`durability::windows`' unit tests call the handler as the system would:
each event's flag and deadline, the close's, a user's logoff's and the
shutdown's held until the exit is asked, and a file's writes synced first
only past a deadline; `shutdown.rs` and the rest of the server's tests
stop their servers through it on Windows CI.
`--exit-on-stdin-close` sets the flag (`request_shutdown`) from a thread
that reads stdin to its end. An app
that starts a server for a file it opened holds a pipe on the server's
stdin, and when the app is killed (`kill -9`, a crash) the system closes
the pipe, where no signal would have come: the desktop studio's spike
(#381) found the orphaned server, its parent now pid 1, holding
`<file>.lock`, so the file was refused to the app until its next launch
reaped the server from a registry of pids. Watching the parent's pid was
the alternative: a poll, late by its interval and fooled by a pid used
again, and macOS has no `PR_SET_PDEATHSIG`. What arrives on stdin is read
into a 4 KB buffer and dropped, so a parent's writes never block on a
full pipe and nothing grows; a stdin handed over non-blocking is asked
again every `LOOK` while it answers `WouldBlock`. `/dev/null`, or a stdin
closed before the start, ends at once and so does the server, exit 0,
which a parent that forgot the pipe learns at its first start. A terminal
is refused at the start (exit 2): a server reading one from the background
is stopped whole by `SIGTTIN`, its lock held -- the stuck server the flag
is for -- and in a terminal Ctrl-C makes the same shutdown. So is a
`--jwt-secret-file`, `--policy` or `--jwt-keys` that is stdin
(`is_stdin`: by name or link, since macOS answers a stat of `/dev/fd/0`
over a pipe with the device node's, or by device and inode), before it is
read: read to its end, it would have been the server's end, and a parent
holding the pipe open would have held the read for ever. A way down of
its own, an exit from the stdin thread, would have been a second place to
hold the lock to the exit, and one the `--dir` loop and the follower were
never taught. `tests/stdin.rs` holds a file's and a node's shutdown to
it, a long `--sync` to an exit well inside its interval, a server without
the flag to never reading stdin, `/dev/null`, a terminal with the flag and
without it, and a secret on stdin; `wait_tick`'s tests hold a tick to no
sooner than its interval and a stop to long before it; `tests/start.rs`
holds a file server, a first start as a primary and a standby whose port
is held to an exit that leaves a file of vectors as it was, to the inode
and the byte, a `--follow` server whose source refuses it to an exit 1
with no checkpoint and the same inode, twice, and an open address with no
token to an exit 2 before the file is made; and
`tests/follow.rs` (against PostgreSQL) a held port to no slot or
publication made, and a mirror that cannot go on to an exit 1 through the
shutdown.

## A server whose home is a bucket

**What must hold.** A server started with `--archive-to s3://<bucket>/<prefix>`
answers a write, or a read not marked `Fennec-Read: replica`, only while it
holds its generation of the line in the bucket under a lease, and only while
the bucket is within the lag bound of the writes it answered; past the
lease it answers only a marked read, from its file. Two containers started
from one bucket share no `<file>.lock`, so the lease is the single-writer
rule across machines: [replication.md](replication.md#an-archive-in-a-bucket)
holds the line's own protocol (generations claimed with create-only keys, a
lease renewed by numbered slots, a candidate waiting 1.1 leases), this
section what the server does with it (`crates/fennec-server/src/bucket_home.rs`).

**The start** runs under `<file>.lock` and before the file opens, in the
order of the S3 archive design's section 4.4:

1. the store probed (`Bucket::probe`: a second create-only PUT of one key
   answered 412), a store that writes over a key whatever `If-None-Match`
   says refused (2) before anything of the line is read or made;
2. `fennec-line` read or made, and the fence started (`Fence::start`, a
   sealed line's newest `.start` opened before it claims anything), with
   a client of its own whose patience is one renewal: a slot that cannot be
   had is tried at the next, and the fence's thread never waits out the two
   minutes a data object's put may take;
3. where the file is missing and `--restore-from` names the same line, the
   line restored as it stands, **as a reader, before any want**
   (`Archive::restore_begun`): a live holder goes on taking writes
   meanwhile;
4. the holder asked (`Fence::ask`, `gen/<g>.want`), and waited for -- a
   line every 10 s -- until the fence holds the next generation, handed
   over or its holder silent 1.1 leases. Each of the start's waits -- the
   line's generations read, the holder, the line's end read after the
   claim -- says the store's last error to the fence where one came since
   the line before (`Fence::failing`): a start against R2 on a line of the
   first layout waited on a `gen/` the client refused, saying only that it
   read the generations (replication.md, "No key a line writes is a proper
   prefix of another");
5. the restore caught up to the line's end as the claim read it: the
   segments put since fetched and applied (`Archive::restore_on`), the file
   put in its place (`Restoring::finish`, which forks its history). A file
   that was there is held to that end after the open, which reads it anyway
   (`Held::check`): at it or past it on the line's history goes on, behind
   it or on another history is refused (2). A refusal after the claim ends
   the generation at the line's end, so the next start claims at once;
6. after the open, the engine's fence installed before anything can write
   (`Database::set_fence` with `Gate::writes`), refusing every write until
   the generation's `.start` is put -- the fence opens at the claim, before
   `.start` (B's nit 6), so the gate's own `begun` holds writes until then;
7. once the database is shared and before the sweeper or the scheduler
   runs, `.start` put at the line's end with its latest time and the file's
   history (`LineWriter::begin`), the file put as the line's first image
   where the line holds none (`LineWriter::imaged`), and the threads begun:
   `fennec-archive` reads the server's own stream (`replication::serve_self`
   over C's loopback pair) into batches, `fennec-archive-put` puts them as
   segments every `--archive-every` and rolls them up every ten minutes,
   `fennec-archive-image` takes an image on a pair of its own once the
   writes since the last outweigh it or `--archive-image-every` passed, and
   `fennec-home` notes the lag, answers a want and takes the line back.

While it waits, a candidate does not listen: both listeners bind after the
open, which comes after the claim. A port that cannot be had after the claim
ends the generation (`Held::give_up`).

**The gate** (`Gate`, `fennec_http::Home`) reads three answers off the
fence: `writes` (the lease and the lag bound hold, no want closed it, and
`.start` is put), `reads` (the lease holds and no want closed it) and
`answers` (the lease and the lag bound hold: a want's closing is no reason
to refuse the answer of a write that landed before it, since the handover
puts every such write). The engine asks `writes` as a block lands, so a
write by any path -- a statement, a scheduled one, a hook, the mirror -- is
refused past the fence's end with `Error::ReadOnly`. `handle_home`, beside
`answered_under_lease` in `fennec-http/src/lib.rs`, asks `reads` as an
unmarked request is let in (503 with `Retry-After` past the lease), runs a
request read-only and to come back while `writes` refuses (a write's 403
turned into 503, the reads beside it answered), and asks again as the answer
goes out (`answered_at_home`): a write that landed and is answered past
`answers` is 500 with `"outcome": "unknown"` and the change it landed at,
as a tenant's is under a router's lease (`unknown_outcome` is
`outcome_unknown`'s body, its words given); an unmarked read answered past
`reads` is 503. A marked request runs as it is, its answer asked only where
it replays a kept write. An answer that goes out after a wait is asked
again then: a write held by `Fennec-Wait` (`held_answered`, at its wait's
end and at a shutdown's -- its run wrote nothing, so its answer is a read,
asked of `reads`), and a `/_changes` page that waited for writes. The paths
that do not go through `handle` ask `refused_at_home`: a subscription as it
opens and at the top of each turn after (`sse::Stream::turn`, the step
`sse::serve` takes a turn at a time), ending with an
`error` event, and `/_changes` past its token and again as its page goes
out (a consumer's commit aside: a write, which the engine's fence holds).
`/_ready` answers `reads`, with the state and the generation.

*Found in review:* the first version asked a held write only as each run
was let in and answered, and a stream only as it was seeded again. A held
claim let in before a handover was answered `200 {"affected":0}` 20 s on,
while the new holder held a row it matched, and a stream opened under the
lease stayed open past a handover with keep-alives alone, the old instance
staying up in the lost state. A stream turns at a write, a row's time or a
keep-alive's wait (`--http-keepalive`, 20 s), so it ends within one of
those past the lease: no write of another generation ever reaches it, so
nothing is sent meanwhile but keep-alives. Waking it at the lease's end
was weighed and left: a lapse is a known time, but a handover's close is
not, and a wake would need the home to reach every stream's hub. *Costs*
nothing without a bucket: `held_answered` is cold and asks an `Option`;
`/_changes` asks `refused_at_home` once more, an `Option`'s look; a
stream's turn the same look.

*The write in flight as writes close.* The engine's fence is asked as the
block lands and `answers` as the answer goes out, so a write whose request
is descheduled between the two, the lease's end or the lag bound passing
meanwhile, lands and is answered 500 with `"outcome": "unknown"`, in
`Gate::why`'s words (the lease lapsed, or the bucket so many seconds
behind) -- only a write in flight as one of the two closes writes. It is
the answer by design, not a storage error: nothing calls `Database::fail`,
a fence's refusal as a block lands puts the block back before the sink sees
it (`Database::land`), and the writes after are the gate's 503. Neither 200
nor 503 is true of it: the write is in the file. Past the lease's end it is
in the line only if the holder's next renewal lands before a candidate
takes the line -- a late one that lands opens the fence again, and the
segment put holds the write. Past the lag bound, the lease holding, it
reaches the line as the puts catch up, but a 200 would make it an
answered write further from the bucket than the bound lets one be. Its body
says what a client does: send it again under the same `Idempotency-Key` --
each 503 says when -- which makes it once on either server, or read it back
once a server of the line is ready. `answers` closing at the lag bound as
well as the lease's end is held by fennec-archive's `lag_closes_the_fence`:
the lease holding, the fence answers reads but no write's answer while the
segment's put hangs. CI's `test (ubuntu-24.04-arm)` met it on 14 December
2026 (#868's train) in `holder_cut_off_stops_writing`, which cuts the
holder off from the whole bucket, renewals and puts alike, so either end
may come first (the log does not say which); its first version held every
answer after the first refusal to 503 and read the 500 as a failure. The
test now lets the first refusal be that 500, its body checked and its write
read back from the file by a marked read, and still holds every answer
after it to 503. In `docker run --cpus=3` beside three busy loops (arm64
Linux on an 8 GiB M1, three runs at a time) the first version passed 90
runs of 90 and this one 45 of 45, neither meeting the race; with the window
widened by a 20 ms sleep before `answers` (a local change, never committed)
the first version failed 10 of 15, each with CI's answers -- one 500, then
503 alone -- and this one passed 30 of 30, 22 of them meeting the 500. The
read-back, added in review, passed 6 runs of 6 so widened (natively on
macOS, one at a time), 3 of them meeting the 500. A margin closing writes
before `answers` closes was weighed and left: it would shorten every lease
and the lag bound, and a request starved for longer than the margin meets
the same 500.

**The handover** -- on a want, and in the one shutdown -- closes the gate,
flushes the database so its stream sends its last writes, waits for the
bucket to hold them (the shutdown at most 4 s from its start, within Cloud
Run's 10 s between `SIGTERM` and `SIGKILL`), stops the segments' thread
(the shutdown alone), and only then puts the generation's `.end` at the
change the bucket holds. An `.end` put while a segment's put is still on its
way would end the generation before a segment of it, which a reader of a
generation no later one bounded would then take past its end: so a
shutdown whose segments' thread is still putting puts no `.end` and leaves
the lease to lapse (33 s for the next start), as the design's section 4.4
has it. The segments' thread is idle while the bucket is behind where an
image of writes that outran it is uploading on the receiving thread: the
stop then ends the generation at the change the bucket holds and logs it
with the database's (`a_stop_with_the_bucket_behind_ends_at_what_it_holds`;
the first version of the user's page said such a stop left its lease to
lapse). A kill then puts no `.end`: the next start waits out the lease
and restores the change the bucket holds, the writes the image alone
carried -- answered within the lag bound -- lost with the disk as a stop
loses them; the image, landing once its PUT goes through, lies past the
change the next generation's `.start` ends the killed one at, and no
restore takes it
(`a_kill_with_an_image_uploading_restores_what_the_bucket_held`). After a handover the fence watches for the next claim; where none
comes within 1.1 leases it claims the next generation itself (`How::TookBack`),
and `fennec-home` puts its `.start` at the line's end -- refused unless the
bucket holds this server's writes exactly through it -- and opens the gate.
A server that lost the line says how many of its writes the bucket does
not hold and stays closed: it does not exit, since under a platform that
restarts what exits a restart would ask for the line back.

**Where the code departs from the design.** The design is the brief; the
code wins where they differ, and says so here:

- *An end at what the bucket holds.* A shutdown whose bucket caught up to
  less than the database's change puts its `.end` at what the bucket holds
  (once the segments' thread has stopped), not nothing: the writes past it
  are lost to a new container either way, and the same disk's next start
  ships them under the next generation either way, but the next start does
  not wait out a lease.
- *`--restore-from` alone opens a file that is there.* The design's table
  of 2.4 is the start that claims; without `--archive-to`, or naming another
  line, `--restore-from` restores only where the file is missing, and
  claims nothing (a staging copy, whose history forks). Where that line is
  not there, or holds no image, the start fails (1), as `fennec restore`
  from it does: it said so in the log and started empty, so a move to
  another bucket with the old line's address mistyped served an empty
  database and archived its writes as the new home's first
  (`a_restore_from_a_line_not_there_starts_no_empty_server`). The line both
  flags name -- compared as addresses, a `/` at the end of either aside --
  is the one this server begins where none is there.
- *A missing file with `--archive-to s3://` alone* and a line holding writes
  is refused (2), naming `--restore-from`: downloading a database is the
  user's word, and an empty file would be refused as behind the line.
- *The check of a file that was there* is read from the opened database,
  after the open, not before it: the open reads the file anyway, and a
  second open of a large file doubled the start.
- *The status* is `/_ready`'s body (`state`, `generation`) and the
  `fennec_archive_*` families of `/_metrics`; `/_replication/status` exists
  only with a replication token, which a home in a bucket does not need.
- *A put that failed* keeps its segment's bytes in the writer
  (`LineWriter::flush`); the stream is cut and asked again from what the
  bucket holds once it is put, rather than a batch cut at a record, which
  would take a reader of records' lengths the server does not link.
- *Writes faster than the bucket takes them.* The stream backs up behind
  one put's worth waiting (16 MiB, `Shipping::push`), and past the file's
  ring (`--replication-buffer`, 64 MiB) it is sent the database whole: put
  as an image past the bucket's end and the writer moved to it
  (`LineWriter::imaged`), the writes between left to the image, as a
  directory archive leaves a gap. The first version took that image for a
  stream starting in the wrong place and stopped the server: a bulk load of
  180 MB into the stand-in at 17 MB/s did it in three seconds. Each stream
  is asked from the writer's place with what waited dropped, under the
  writer's lock, so a stream sent again never lands a write twice.
  Between a put held and the ring lie that put's own batch (what came in
  its first `--archive-every`, up to a put's worth), the put's worth
  waiting, the stream's buffered writer and reader (a mebibyte each) and
  the loopback pair the stream runs over, whose buffers each system sizes
  on its own, so how far the writes run ahead before the stream falls
  behind the ring is the writer's pace's and the system's. On Windows (run
  49495860286) they held the 40 MiB that
  `writes_outrunning_the_bucket_go_as_an_image` wrote behind a held put
  (which of them held how much, the log does not say): the stream kept its
  place, its writes went as segments, and the only image was the one taken
  beside them. In a Linux container (`--cpus=3`
  beside three busy loops) whose loopback may grow to 32 MiB (`--sysctl
  net.ipv4.tcp_rmem=4096 131072 33554432`, `tcp_wmem` alike) that test
  failed so in 12 runs of 20, and
  `a_stop_with_the_bucket_behind_ends_at_what_it_holds`, written the same
  way, in 1 of 10; with the system's own sizes the first failed in none of
  20, and with each fsync 20 ms late (an `LD_PRELOAD` stand-in for a slow
  disk) in none of 20, nor with both at once: a slow disk is not what
  fails it, a fast writer beside a large pair is, the held put carrying
  more of the first second's writes. Both
  tests now refuse the segment's put instead of holding it (`outrun` in
  `tests/bucket_home.rs`): the refusal cuts the stream, the writer keeps
  the segment and lets no stream be asked until it is put, and the four
  rings' worth written meanwhile leave the stream asked again behind the
  ring on every system, whatever its pair holds. After it the first failed
  in none of 20 runs under each of the four conditions, the second in none
  of 10 at 32 MiB, and the whole `bucket_home` set in none of 5 at either
  size; the first takes 5 s where it took 37 (the median of 20 runs at the
  system's sizes, the test binary's whole run). Neither fills a batch any
  more, so the put's worth the stream backs up behind is held by an inline
  test of `Shipping` (`a_push_waits_while_a_puts_worth_does` in
  `src/bucket_home.rs`): a push past a put's worth waits until a take makes
  room. With `push` never waiting it fails at once, where the whole
  `bucket_home` set of the servers' tests passes 14 of 14.
- *A file the start restored* is not held to the newest generation's
  history: a restore takes the image's lineage (a directory archive's
  restore takes no `history` file either), and a generation begun on a
  restored file's fork is not on it. The check is for a file that was
  there; the recipe's third start against SeaweedFS was refused before.

**Rejected.**

- *A hidden variable for shorter timings in tests.* The lease's timings are
  constants, a frozen surface the day they ship (the design's 1.2); a
  variable a test sets is one a user finds. `tests/bucket_home.rs` runs the
  server's own timings, each test waiting for an event, the slowest
  (a lease waited out) about 40 s, in parallel.
- *The data and the fence on one client.* A renewal behind a data object's
  two minutes of retries left the want unanswered and a shutdown's `.end`
  waiting past its deadline.
- *The answer's re-check by `writes`.* A want closes `writes`, and a write
  that landed before the want was answered 500 though the handover puts it.

**Nothing on the write path without a bucket** (the design's 7.3): no fence
is installed, so `Database::fenced` returns at its first `if let`; no thread,
pair or feed is made; `Config::home` is `None`, so a request pays one look
at an `Option` in the dispatch (`(None, None)` of `(tenant, home)`), and the
health check's path is split once for both `/_health` and `/_ready`.

**Tests**, each failing under the mutation named: `tests/bucket_home.rs`
(`restore_after_kill`: segments never put; `handover_loses_nothing`: the end
put before the last segment, and a restored file held to the newest
generation's history (its third server, restored from the second);
`writes_outrunning_the_bucket_go_as_an_image`: the stream's image refused; `lost_line_refuses_reads`: unmarked reads
answered whatever the lease; `holder_cut_off_stops_writing`: the lease's end
held by neither writes nor reads; `lag_closes_the_fence`: the lag bound
ignored; `an_image_uploading_holds_no_segment`: the image taken under the
segments' writer; `handed_over_takes_back`: the line never taken back;
`store_ignoring_if_none_match_is_refused`: the probe left out;
`secrets_stay_out_of_logs`: a store's error body logged whole;
`past_a_handover_held_writes_and_streams_are_refused`: a held answer sent
as its run left it, a `/_changes` page asked only as it was let in, and a
stream asking the home only as it is seeded again; `a_stop_with_the_bucket_behind_ends_at_what_it_holds`: no end put
where the bucket is behind;
`a_kill_with_an_image_uploading_restores_what_the_bucket_held`: a restore
that takes an image past its generation's end (`View::holds_image`
unbounded above), the third server holding the killed server's image and
none of the second's writes;
`bucket_flags_are_refused_where_they_cannot_hold`: `--s3-endpoint` taken
alone; `a_start_says_why_it_waits`: the fence's error not kept, against a
line the stand-in lists as R2 does, out of byte order), and `fennec-http`'s `a_bucket_homes_answers_are_asked_again` (the
answer's re-check left out).

**Measured.** The perf gate (`tools/perf_gate.py run --base origin/main
--runs 5` in `rust:1.100.0-alpine` under callgrind, 13 December 2026):
every workload within ±0.02% of instructions an op (`core-group` +0.02%,
`core-near` -0.02%, the HTTP writes `http-put`, `http-patch`,
`http-put-keyed` +0.00%), heap bytes an op +0.00% throughout, every index's
memory +0.00%. The bytes (aarch64-apple-darwin, the release profile, a
symbol diff of unstripped builds, origin/main at 87770a14 against this
change): the stripped server grows by 281 920 bytes, 7 406 128 to
7 688 048; of `__text`'s +225 600, this module 49 KB, `main`'s flags and
start 9 KB, the S3 client (`fennec-bucket`) 32 KB, the line (`bucket_line`:
its reader 23.5 KB, writer 9.5, fence 8.5, keys 6, records 4.5) 52 KB, the
restore's split 7 KB, the HTTP layer's gate, `/_ready` and metrics 9 KB,
and the generic code of `std`, `core` and `alloc` they instantiate 48 KB;
unwind tables, constants and strings the rest. CI's build job measures the
x86_64 musl release server at 9 132 880 bytes against main's 8 751 952.

A durable write's answer (`rust:1.100.0-alpine`, `--cpus=3`, release,
`--sync always`, one client over keep-alive, 5 000 inserts after 500, five
rounds with the sides alternated, the container's load 2.8-3.1): plain p50
155.5-158.2 µs and p99 199.6-215.0; archived into a directory
(`--archive-to <dir>`) p50 175.0-177.0 and p99 213.0-234.2; homed in the
stand-in bucket p50 174.0-181.2 and p99 212.9-309.2. A home in a bucket
costs what the server's own archive costs -- its stream woken by each write
-- and the fence nothing that shows beside it; an earlier run on the commit
before the receive's fix read the same (plain 144-161, directory 171-172,
bucket 170-172 µs at p50).

The restore's replay, the part the design's 5.1 left unmeasured: `fennec
restore` of a directory archive whose image is the empty database, every
write in its segments, three runs each in the same container: 200 000 rows
in 400 blocks of 500 (182.4 MB of segments) in 0.687-0.773 s, 236-265 MB/s;
30 000 one-row inserts (1.67 MB) in 0.059-0.060 s, 500 000 records a second,
28 MB/s. A restore from the stand-in bucket of the bulk database, whose
writes outran the bucket and went as one image, took 183.2 MB in 1.1 s; of
the one-row database (an image at change 25 503 and the 4 498 writes after
it), 1.3 MB in 0.1 s. Replay is then not the part that bounds a start: at
these rates a gigabyte of writes after the image replays in 4-36 s, below
the link's time to fetch it.

### Where each guarantee is held

The S3 design's table of tests (its 9.3), as the tests stand: each guarantee,
the tests that hold it, their files, and where they run. **CI** is every pull
request, against the stand-in S3 server (`fennec_bucket::stand_in`, which lists
in R2's order) or `MemObjects`; **weekly** is `.github/workflows/s3-compat.yml`
against SeaweedFS, `chrislusf/seaweedfs:4.57` by digest, its S3 API checking
signatures against a key pair made for the run; **by hand** is a person with a
store of their own. A test that needs a fault of the stand-in's -- a request
hung, `If-None-Match` ignored, a listing in R2's order -- runs in CI alone: no
real store can be told to make it.

| Guarantee | Test | File | Where |
|---|---|---|---|
| while the archive keeps up, a restore after a crash holds every write answered more than `--archive-every` and a put before the kill | `restore_after_kill` | `crates/fennec-server/tests/bucket_home.rs` | CI, weekly |
| a handover loses no answered write | `handover_loses_nothing` | same | CI, weekly |
| a server that may not hold the line answers no unmarked read | `lost_line_refuses_reads`; `past_a_handover_held_writes_and_streams_are_refused` (a held write, a `/_changes` page, a live query) | same | CI, weekly |
| a second writer is fenced | `holder_cut_off_stops_writing` | `bucket_home.rs`; `crates/fennec-http/tests/bucket_line.rs` | CI |
| the archive never lags past the bound | `lag_closes_the_fence`; `an_image_uploading_holds_no_segment`; `writes_outrunning_the_bucket_go_as_an_image` | `bucket_line.rs`, `bucket_home.rs` | CI |
| a stop ends at what the bucket holds | `a_stop_with_the_bucket_behind_ends_at_what_it_holds` | `bucket_home.rs` | CI |
| a kill while an image uploads restores what the bucket held, and the image landing after is past its generation's end | `a_kill_with_an_image_uploading_restores_what_the_bucket_held` | `bucket_home.rs` | CI |
| a takeover stopped half way ends | `handed_over_takes_back`; `taken_slot_lets_any_claim` | `bucket_line.rs`, `bucket_home.rs` | CI |
| a renewal and a takeover never both win | `slot_race` (in memory, a fifth of the creates throttled); `a_create_only_race_has_one_winner` (eight racers, 25 rounds, on the store) | `bucket_line.rs`; `crates/fennec-bucket/tests/store.rs` | CI; weekly, by hand |
| a stale candidate never wins a live generation | `stale_candidate_meets_412` | `bucket_line.rs` | CI |
| a zombie's late put is never read, its late delete takes nothing needed | `late_put_of_an_ended_generation_is_passed_over`; `late_delete_finds_nothing_needed` | `bucket_line.rs` | CI |
| a generation starts at the line's end, its time held | `start_is_the_lines_end` | `bucket_line.rs` | CI |
| a restore fetches few objects | `restore_reads_rollups` | `bucket_line.rs` | CI |
| a store without conditional writes is refused | `store_ignoring_if_none_match_is_refused`; `the_probe_passes_a_store_that_honours_if_none_match_and_refuses_one_that_does_not` | `bucket_home.rs`, `crates/fennec-cli/tests/bucket.rs`; fennec-bucket's `client.rs` | CI |
| a hostile object is refused, nothing written | `hostile_bucket`; `a_hostile_object_is_refused_by_name_with_nothing_written`; `a_hostile_listing_is_refused` and the rest of `hostile.rs` | `bucket_line.rs`; `bucket.rs`; fennec-bucket | CI; the shell's, weekly too |
| a listing in R2's order is refused, and no key a line writes begins another | `r2s_listing_of_a_key_and_one_it_begins_is_refused`; `names::tests::no_key_is_a_proper_prefix_of_another`; every test above, the stand-in listing as R2 does | fennec-bucket's `hostile.rs`; `bucket_line/names.rs` | CI |
| a wait says why | `a_start_says_why_it_waits`; `an_archiver_says_why_it_waits`; `a_fence_keeps_what_it_waits_on` | `bucket_home.rs`; `bucket.rs`; `bucket_line.rs` | CI |
| a PUT that landed is not written twice; a wrong clock signs | `a_put_that_landed_and_timed_out_is_ours`; `a_wrong_clock_is_corrected_from_the_stores_date` | fennec-bucket's `retries.rs` | CI |
| no secret reaches a log | `secrets_stay_out_of_logs`; `neither_the_secret_nor_the_token_reaches_an_error_or_a_log_line`; `no_secret_the_container_gave_reaches_an_error_or_a_log_line` | `bucket_home.rs`; fennec-bucket | CI |
| the shell's round trip over a bucket | `archive_verify_restore_prune_over_a_bucket`; `a_backup_goes_into_an_object_or_a_line_and_is_restored_from_either`; `an_image_beside_the_stream_of_another_database_is_not_put` | `bucket.rs` | CI, weekly |
| every call of the client on a store | `every_call_against_a_real_store` | `store.rs` | weekly, by hand |
| a listing across a store's pages is whole, and a page that does not say whether it is the last, or cut short says nowhere to go on, is refused | `a_listing_crosses_its_pages` (keys and uploads in pages of two, on the store); `a_listing_asks_for_the_pages_it_is_told`; `a_listing_that_says_nothing_of_its_end_is_refused`, `a_listing_of_uploads_cut_short_names_its_upload_id` | `store.rs`; fennec-bucket's `client.rs`, `xml.rs` | weekly, by hand; CI |
| a container whose disk resets keeps its data | the recipe of `site/content/docs/cloud.html#disk-resets-try` | -- | by hand: SeaweedFS and MinIO, plain and sealed; R2 once |
| no write-path cost without a bucket | the perf gate | `tools/perf_gate.py` | CI |

**How the weekly job points the tests at a store.** `bucket_home.rs` and the
shell's `bucket.rs` take `store()`, as fennec-bucket's `store.rs` takes
`named()`: the store `FENNEC_BUCKET_URL` (`s3://bucket/prefix`),
`FENNEC_BUCKET_ENDPOINT` and the `AWS_*` key pair name, the stand-in where none
is named. Each test takes a line under a prefix of its own (the process, a
count and the time in its name) and deletes nothing of it: the job's store goes
with its runner. A test that needs a fault takes `stand_in()` whatever the
environment says. `tools/s3_compat.py` reads the tests that take `store()`
from the two files, every test of `store.rs` with them, so a test written to
take it is run against the store from the day it lands; it runs them by exact
name and names each that failed or never ran -- a test renamed, a build that
failed -- as an annotation and in the job's summary, exiting 1, and refuses to
run (2) with no store named, where the tests would pass against the stand-in
and say nothing of a store. `tools/test_s3_compat.py` holds its choice and its
reading of libtest's output in CI's fmt job. Rejected: an environment variable
the server reads (a test hook a user would find, as the lease's timings are not
one); a list of the tests in the workflow (one a new test would be missing
from); running the fault tests against the stand-in in the weekly job too (CI
runs them on every pull request).

**Real stores** (14 December 2026). The workflow's steps ran in
`rust:1.100.0-alpine` against SeaweedFS 4.57 in Docker, the store started by
the workflow's own step and checking signatures (an anonymous PUT 403, a signed
one 200): 10 of 10 passed, the race's 25 rounds 133 s of the tests' 185; natively on macOS against the same store, 9 of 9 before
the race was added, and the race alone at 100 rounds. MinIO by hand, Bitnami's legacy build
(`bitnamilegacy/minio:2025.7.23-debian-12-r5`, MinIO
`DEVELOPMENT.2025-07-23T15-54-02Z`, by digest): 10 of 10. The two answer alike
in every test; they differ in two places none reaches:

- *The create-only race.* Eight PUTs with `If-None-Match: *` onto one new key,
  each its own connection, by `curl`: MinIO answers all eight within 0.1 s, one
  200 and seven 412. SeaweedFS answers one 200 at once and the 412s one a
  second, the eighth about 7 s after the first -- its conditional write waits
  on a per-key lock it tries again each second. The outcome is the fence's
  (one winner in each of 100 rounds by the test, as A.3 measured), but a round takes about
  5.5 s there: `a_create_only_race_has_one_winner` runs 25 rounds, about two
  minutes on SeaweedFS and 9 s on MinIO. A fence's own race has two parties, a
  holder and a candidate, so a contested slot on SeaweedFS costs a second.
- *An emptied prefix.* After its keys are deleted, SeaweedFS still lists the
  prefix as a common prefix under a `delimiter`, with no key under it: a
  directory of its filer, which its cleaner let go about two and a half
  minutes later. The client lists with no delimiter.

MinIO's `If-Match` on a deleted key (200, where S3 answers 404 and R2 412,
A.3) is the third difference the design recorded; the fence never sends one.
R2 is run by hand alone, with the owner's keys (the design's A.9, train #855),
which a workflow of this public repository does not hold.

**A listing across its pages** (20 December 2026). The weekly job's set,
`tools/s3_compat.py` against SeaweedFS 4.57 started as the workflow starts it,
natively on macOS: 16 of 16, `a_listing_crosses_its_pages` among them -- seven
keys and six uploads, two of one key, in pages of two, each listed once and in
order and each upload aborted as the walk went. Every test before it listed
less than a page, so the client had read no real store's `IsTruncated`,
continuation token or markers. A raw look by `curl` showed what SeaweedFS
writes: `<IsTruncated>` on every page of both listings, the last key listed as
its continuation token, both markers on a page of uploads cut short, and a page
of up to 10 000 uploads where none is asked for
([crates.md](crates.md#the-bucket-client)).

**The recipe**, as `cloud.html` gives it, the server image built from this
change by the root `Dockerfile` (no release carries the bucket's flags yet):

| Store | Rows after the `docker stop`, after the kill | Ready: first start, after a `docker stop`, after the kill |
|---|---|---|
| SeaweedFS 4.57 | 2, 3 | 7 s, 1 s, 34 s |
| SeaweedFS 4.57, sealed | 2, 3 | 6 s, 0 s, 34 s |
| MinIO (Bitnami's legacy build) | 2, 3 | 0 s, 1 s, 33 s |
| MinIO, sealed | 2, 3 | 1 s, 0 s, 34 s |

The first start's time includes the store's own start; a start after a stop
claims at once, the stop having ended its generation; after the kill it waits
out the lease, 33 s from the last renewal. The recipe's first form killed with
`docker kill` and failed once, sealed on SeaweedFS: the next `docker
run` met the name still taken, `docker rm -f` having raced the kill; the page's
kill is now `docker rm -f -v`, a `SIGKILL` and the removal in one step. A
sealed key is a file the image's user (65534) reads, made into a volume of its
own for the run. Heroku's wrapper image of the page (alpine, its shell reading
`$PORT`) ran against SeaweedFS as a user that is not root: it listened on the
port given, held the line and ended its generation at `docker stop`. The
platforms' own commands -- `gcloud`, `aws`, `az`, `doctl`, `heroku`,
`wrangler` -- were checked against each platform's documentation, not run: no
account here holds them.
