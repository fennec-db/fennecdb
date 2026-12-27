# Replication and archives

The long form of the invariants [crates/fennec-http/src/replication/CLAUDE.md](../../crates/fennec-http/src/replication/CLAUDE.md) (moved there from `crates/fennec-http/CLAUDE.md` to make room, beside `replication.rs` and `replication/`, with the comparison's from `crates/fennec-server/CLAUDE.md`, its code fennec-http's since #834) and [crates/fennec-import/CLAUDE.md](../../crates/fennec-import/CLAUDE.md) list under *Replication and archives*: replication, a write's time on a copy and in an archive, a reopened primary's records, a node's tenants archived over one stream, `/_changes`, `Fennec-After`, sealed archives, a replica's comparison with its primary and `--follow`, and [crates/fennec-server/CLAUDE.md](../../crates/fennec-server/CLAUDE.md) the server's own archive; and the times kept beside a file, which [crates/fennec-core/src/fs/CLAUDE.md](../../crates/fennec-core/src/fs/CLAUDE.md) lists under *Durability*. Each section below is a paragraph moved word for word from CLAUDE.md, which keeps its rule in a few sentences and links here; "above" and "below" in them refer to the order the invariants had there, which [README.md](README.md#the-original-order) lists.

## Replication

**Replication ships only what is on disk, numbered by the change counter.**
A primary (`--replication-token`) writes through a `Tee`
(`fennec-http/src/replication.rs`): a write's record enters a bounded feed in
memory as it is appended, and is sent once an fsync has covered it -- so a
primary back from a crash holds every write any replica was sent. A replica
applies them with `Database::apply`, which does the write path's index upkeep
and hands each record on to its own sink with `Sink::record(seq, ..)`: its
change counter matches the primary's write for write, and its file reopens
where it stopped. A record is handed on as a block lands, whole in memory
first, and one that fails or a panic stops part way is put back whole,
with every record after it not landed, never half of it served; the follower catches the panic with the lock
held, as a write it could not apply, and connects again for an image --
or stops, where the panic came from the sink call on and failed the copy
([engine.md](engine.md#blocks)). So every write goes through `wal`, and a record moves the
counter by the writes it holds (a block's, `writes_in`); a record that moved
no counter would leave every replica one change off. The
history (record kind 8, `History`) moves none, as a graph a server keeps in
the tail does, and neither is sent. A promotion forks the history, a replica is continued only from a position
the primary's history passed through and sent an image otherwise, and a
following database refuses writes (`Error::ReadOnly`, 403). A promotion
halts the follower before it forks, and a follower reconnecting to a
primary that is gone walks away from the dial at the halt
(`fennec_http::dial::connect_unless`: the lookup and the connect on a
thread of their own, the stop flag looked at every 10 ms, the stream
handed to `halt` before its request goes out): waited for, the halt took
the connect's 5 s where the dead machine's address swallowed packets, and
as long as the resolver took to refuse its name -- the tail of a failover
in V5's drill on CI; `tests/replication.rs` holds a promotion beside a
lookup that never ends (30 s on main, the 5 s of the dial's bound with the
dial not walked away from) and beside a primary that takes the connection
and never answers (the follower's 10 s of silence where the stream reached
`halt` only with the head). The session looks at the halt before each
message it reads (`Follower::session`), as an archiver's looks at its
stop (`archive.rs`, `node_archive.rs`), and never at the socket's cut
alone: the cut was a `shutdown` through a duplicate of the socket
(`try_clone`; through the session's own handle since 2026-12-05, below),
which on Unix shares the socket, every read after it
reading its end, and on Windows (`WSADuplicateSocket`) ended a read already
waiting but not one begun after it -- that read read on, the primary's
keep-alive every 2 s (`ALIVE`) keeping it short of its 10 s of silence. A
follower between two reads at the halt -- landing a write, its fsync under
`--sync always`, or not yet back at its read -- so followed on for good,
and the halt waited for it for good: five runs of `windows (http)` between
2026-11-08 and 11-13 hung until cancelled, 1 to 6 hours each, every one in
a test halting a follower just after a write landed on it
(`a_stream_and_changes_sent_after_a_write_wait_for_it_on_a_replica`, which
halts three times; a restarted replica; a compaction beside a replica; a
copy taking an image) or promoting one
(`node_archive::a_promoted_tenant_is_archived_on_its_new_history_without_an_image`).
On Unix it never showed: of 4 500 runs of the first under load, on macOS
and in Docker on Linux, none hung. Now a halt between reads ends the
session at once, and one whose look came just before the cut ends it after
the next message: a keep-alive at most 2 s on from a live primary, or
the session's 10 s of silence (`SILENCE`) from a stalled one. `tests/replication.rs`'
`a_halt_ends_a_follower_held_between_two_reads` holds a follower in its
hello's callback, past its read, until the cut has reached the primary's
side of a relay between them, then lets it go; with a cut that leaves later
reads alone, as Windows' does (on macOS, `Shutdown::Write` in its place),
the loop as it was read on and the test failed at its 20 s, the hung test
failing at its first halt, and fennec-http's whole suite hung where
Windows' had, in `node_archive`'s promotion (and in `dials`' replica over
HTTPS, halted as it follows). With the loop looking at the flag every one
passes under that stand-in but the promotion beside a primary that never
answers, which asks the cut to end a read already waiting: Windows' does,
the test passing there, and `Shutdown::Write` does not. The tests' halts
are bounded (`halt`, 20 s) and a stream's first event is read within 30 s
as a whole (`first_event`), so a hang fails in seconds naming what did not
end. Rejected: cancelling the read on Windows
at each turn of the halt's wait (`CancelIoEx`, as `conn::end_all` ends a
TLS connection's) -- Windows' own call, behind `tls` today, for a read the
flag ends within one message; and a read timeout under `ALIVE` -- a wake
for every follower, every second, to look at a flag the primary's next
message brings it to anyway.

**The cut goes through the session's own socket, never a duplicate**
(`replication::Link`, `Follower::conn`, `Receiver::handle`). The dial runs
on a `fennec-dial` thread of its own and hands its socket over
(`dial::connect_unless`); the session then took a `try_clone` of it for
`halt` on its own thread, before its request went out, and another for its
`Receiver` once the request had (`Upstream::request`). On Windows a
`try_clone` is `WSADuplicateSocketW`: a `SOCKET` of its own, whose Winsock
state is its own -- a timeout set through one bounded none of a TLS
session's reads ([windows.md](windows.md#7-what-else-windows-differs-in),
7g). `windows (http)` run 47526926985 (2026-12-05, a pull request touching
no Rust; its base and its next head passed) failed
`a_halt_ends_a_follower_held_between_two_reads` at its 20 s: the relay
between the follower and its primary never saw the follower's side end
after the halt had set its flag and shut the duplicate. The halt dropped
what the shutdown answered, so the run cannot tell a refusal from a cut
answered and lost. The reading taken -- a cut through the duplicate that
reached nothing, refused or acting on the duplicate alone -- was read from
the code and that log before any run had seen one: there is no Windows
machine but CI's, and off Windows the cut cannot miss, a `dup` sharing the
socket whole. The
test alone passed 500 runs of 500 on macOS and 500 of 500 in Docker on
Linux, `--cpus=3` beside three busy loops, before the change, after it,
and again once the halt kept what its cut answered. A mutation does not
stand in for the failure: with `halt`'s shutdown dropped the test fails on
macOS at the same line with the same words, in 20.04 s on main's code and
20.05 s on this, which shows the test notices a cut that reaches nothing
and nothing of whether the change makes one reach; with a duplicate put
back in `halt`'s slot it passes on macOS in 0.06 s. Off Windows only
`replication::tests::a_halts_cut_is_the_sessions_own_socket` tells the two
apart, by the handle: the halt's is shared with the session's stream, one
holder with a `try_clone` in its place, and its shutdown answers Ok. What
watches Windows itself: the halt keeps what its shutdown answered
(`Follower::cut`: Ok, the error, or no socket to cut), and the relay test
names it when the cut never comes, so a failure again says which it was;
and `replication::tests::what_a_cut_through_a_dials_duplicate_reaches`
dials 200 times through each handle as a session does -- through
`connect_unless`, a byte out and one back, the cut between two reads, the
far side's read of the end -- holding the session's own handle to cut
every time, a duplicate taken as the dial returns too off Windows, and on
Windows printing what each cut through a duplicate answered and reached
(`windows (http)`'s printed step), a miss given `SILENCE` and the
duplicate let go at its second. Its first run there saw the refusal
(`windows (http)`, run 47557610168, 2026-12-05, at 11a90566): of the 158
cuts made through a duplicate before it was let go, 2 -- the 63rd and the
158th, the log's dials 125 and 315, which it numbers over both handles --
answered `WSAENOTCONN` (os error 10057) and the far side read no end in
10 s, though the connection was alive (cut again through the dial's own
handle, it answered Ok and the far side read its end); the other 156
answered Ok and reached it, as did every one of the 200 through the dial's
own handle. A later step of the job ran the test again in the library's
whole suite, its output captured: the 324 tests finished in 16.61 s, where
two misses take 20, so at most one of that execution's 200 cuts through a
duplicate missed. That is a rate seen in one run and no bound on it -- a run
printing no miss takes nothing from it, as one green relay run shows
nothing of a failure seen once -- and the mechanism seen, not the relay's
failure traced to it: that run's halt kept no answer.
Now a plain connection's socket is held in an `Arc` the session reads
through and the halt shuts, and a TLS session's is its own already
(`fennec_tls::TlsStream::socket`, as `conn.rs` keys a TLS connection's for
the one shutdown): no `try_clone` is left in a stream, two duplications
fewer a session -- the halt's and the `Receiver`'s -- for an `Arc` a
session and a pointer's load a read. The cut's answer is kept as a code,
the OS's or one of `Follower::cut`'s own, in an atomic a halt stores and a
test words: 192 bytes of `fennec-server`'s text on macOS arm64, where
words made at the halt were 704 bytes and the `io::Result` kept behind a
mutex 576 bytes. Rejected: reading the cut's error and cutting again, or
waiting for the duplicate's state to settle -- a poll on Winsock's state
for a cut the session's own handle makes in one call.

A durable
write is answered once every stream has written it into its socket
(`Feed::wait_sent` in the `Tee`'s durability, `SENT_WAIT` a second at
most, a stream that missed it `lagging` and not waited for until it
catches up): sent after the answer, a write answered in the moment before
was lost when the primary died -- a node of the SaaS example killed under
eight writers lost one in 3 of 60 runs on main, none in 120 since -- and
a socket's bytes reach the replica after the process is killed, though
not after the machine dies. Lag is 0.04 ms p50 under `--sync always`
(0.14 before the wait) and at most 283 ms under `--sync 250`, durable
writes 254 a second against 246; ten failovers under `always` lost no
acknowledged write, each promoting a replica that kept up. That is the
promise and all of it: none the replica was sent. A replica lagging,
reconnecting or failed is waited for not at all, and a promotion asks no
position, so one not connected, or behind, as its primary is lost is
promoted where it stands, without the writes its primary answered
meanwhile -- and on a plain-HTTP hop whoever can reach it can cut the
stream and hold it there. It is watched (`connected`, `behind` and
`last_contact_ms` in a replica's status, `fennec_replica_*` and a node's
`fennec_copies_*` in `/_metrics`, the kit's alerts on each) and a
tenant's promotion says what its copy knew ([tenants.md](tenants.md),
`replication::Heard`); the site said a failover under `--sync always`
lost none, from 0.1.5, until the review's second round (G14, area D).
"Sent" is handed to the primary's kernel, which a machine lost takes
with it; and a stream sent an image is waited for from the image's flush
(`sending_standby`), so the writes answered between it and the replica's
adoption of the image -- its check and load, which a halt walks away
from -- are lost to a promotion then, the copy saying `connected` false.
`behind` counts from what the primary last said of its disk: a keep-alive
every `ALIVE` (2 s), which a stream sent only once it had caught up, so a
replica as far behind as the feed's buffer -- its reads slower than the
writes, its socket full -- read `behind` 0, and so did a node's
`fennec_copies_behind`, a promotion's answer and the router's line, and
`FennecTenantCopiesBehind` never fired on it. A stream behind now sends
one after the writes it sends once `ALIVE` has passed since it last told
(`Turns::told`; the review's third round): 33 bytes every 2 s a
lagging stream, a stream that has sent every write on disk saying
nothing. It looks, at the clock once a `W` message and at the feed's
`durable` once `ALIVE` has passed, after `Feed::sent` has let the writes
waiting on that `W` go, and sends the keep-alive in a flush of its own --
a `write` every 2 s, none a `W` -- so a `--sync always` write waits for
neither: nothing on a request's path. The third round sent it in the
`W`'s flush, where such a write waited on the look and, every 2 s, on the
keep-alive's bytes; the fourth moved both after `Feed::sent`. Writes in
the sockets between a stream and its copy neither side counts, a
keep-alive waiting behind them: a copy reads its lag off their stamps
([below](#a-copys-lag)). Every
replica since 0.1.5 reads a keep-alive between any two messages, and an
archiver syncs its segment on one, as it does every
250 ms while it takes writes. `connected` is true until a read fails: a
primary's process killed ends the stream at once, its machine lost or cut
off only after `SILENCE` (10 s) -- past a 5 s lease's lapse -- so a
router reads `last_contact_ms` beside it ([tenants.md](tenants.md)). An archive (`fennec archive`,
`fennec-archive/src/archive.rs`) is the same stream written to files, each write
with the time the primary appended it -- an archive of a copy too, [below](#a-writes-time); `fennec restore` is an image plus the
archived writes up to a time or a change, forked -- a fennecdb file is exactly
that, so a restore is a concatenation checked by opening it. An archive
takes images of its own end (`Archive::consolidate`, `--image-every`, an
hour): it kept its first image for good, and a restore replayed every write
since. The segment being written ends at the next write after one, so
`prune` (`--keep`) lets go of whole segments -- in the open segment the
writes before an image stayed until it reached 64 MB. `fennec verify` reads
an archive as a restore would. A segment is closed and fsynced before the
next begins and an image renamed into place, so a sync tool's copy, taken
a file at a time while the archive writes, is the archive up to a moment:
fennecdb speaks no S3, and S3 and R2 are reached with `rclone`.

*What a primary waited for, said.* A primary did not say which streams
its durable writes waited for: a stream let lag after a write's whole
`SENT_WAIT` was told apart only by a test asking `Feed::waited_out`, and an
operator learned that a write had been answered before a replica held it
from nothing it served -- the second outside review (12-19) asked that a
replica's sent, applied and durable places be kept apart and shown. Each
replica of a primary's `/_replication/status` says `waited`, whether a
durable write waits for its stream now: a sender neither `lagging` nor
`Sender::held` (`Feed::waits_for`, `Sender::waited`). The streams it
lists are those of `/_replication` -- a replica's, an archiver's, a read
replica's, a file's or a tenant's -- and `waited` is false for one let lag
until it has sent every write on disk, and for one sent an image: listed
before it is a sender, the image's flush making it one. Neither the
server's own archive, never a sender, nor the node's stream of every
tenant, the one stream `held` is set for, is listed. A stream's `image`,
listed before `waited` was, says how it began and stays so once the
image is out (`Stream::image`, set as it is listed): cleared at the
image's flush, it would have changed a field's meaning that the 1.x
rule freezes, and `waited` already tells a stream an image is on its way
to. `/_metrics` counts the syncs that waited one out,
`fennec_replication_sent_waits_timed_out_total` beside `fennec_replicas`
wherever a feed is -- a primary, every replica, `--cdc`, a router's
directory: `Feed::waited_out`, the atomic `sent_in` already added to as
it let a stream lag. A sync is a `--sync always` write's, or a `--sync
<ms>` pass's, which waits for the streams as a write does
(`Durability`, never `unwaited` on a file's syncer, a node's passes
being `unwaited`) with no answer held by it: the count is of streams let lag, a write answered meanwhile maybe
not on the replica either way. Both are read where they are asked -- the
status copies its list of streams out and takes the senders' lock once a
stream, the scrape loads the atomic -- and nothing was added to `Sender`
or `Feed`: `Sender::waited_for`, which a durable write's wait reads, is
the text it was, `waited` written beside it rather than shared with it.
The name says what is counted, as `fennec_replica_*` names a replica's
own and `fennec_copies_*` a node's sums. A `--dir` node counts its
tenants' under the same name, so that one alert reads a file primary and
a node: the process's count (`SENT_WAITS_OUT`, `sent_waits_timed_out`),
added to beside the feed's where a wait timed out, a second after its
write, as `standing`'s comparisons are counted for the process. The open
tenants' feeds summed at a scrape were rejected: the sum would go back as
a tenant closes and its feed with it, which a counter may not. A
tenant's streams are in its own status (`/t/<tenant>/_replication/status`),
which is the same code. A replica's own status already kept its places
apart: `seq` the last change it applied, which its reads see, `durable`
the last its disk holds synced (`Feed::durable`, moved by the sink's
sync), which a power loss leaves it and its own replicas are sent, and
`primary_durable` its primary's disk as the stream last said; the
primary's `sent` for it is a fourth: written into the connection between
them, not yet read. Nothing a replica says goes back up the stream: its
`durable` is its own, and a primary's `waited` and `--sync always` are
its connection's, never the replica's disk.

*Over TLS.* A primary serving HTTPS (`--tls-cert`) is followed at
`https://host:port` (`--replica-of`, a tenant's follow, `fennec backup`
and `archive`): the stream is the same bytes in a TLS session
(`dial::Stream`, [http.md](http.md#dialing-https)), the primary's
certificate held to `--tls-ca` or Mozilla's roots before the request -- the
token in it -- goes out. The dial's handshake is inside `CONNECT`'s 5 s and
on `connect_unless`'s thread, so a halt still walks away from it; the
socket beneath the session is what `halt` shuts. Nothing the primary does
changes: `Feed::wait_sent` waits for a stream to have written a write into
its connection, which over TLS is into the session's records and their
send (`Conn::write_or_hold`, slice 2), `SENT_WAIT` bounds it as before, and
a stream whose send would block marks itself `Sender::held` first, as
plain.

A segment is made in three calls -- the file, its magic, its first write
(`Archive::take`) -- so a copy or a crash between them finds one holding no
write, and before the magic one that is only a start of it, empty included
(sealed, of the seal's, or its head frame cut short). Such a segment holds
no write (`entries`), so a copy whose last segment it is verifies and
restores to the segment before; and the archiver opening the archive to go
on removes a last segment holding no write (`position`), the directory
synced before it goes on in the one before: brought back by a crash, the
removed one would hold no write with segments after it, which `verify`
refuses by name -- only the last segment may hold none. `consolidate` reads
the archive's end from the segment before it too (`last_write`). Refused as no segment, a cut magic made a copy "not an archive
segment" (`a_copy_taken_while_the_archive_writes_restores_or_says_why_not`,
once in CI; in a three-core container beside three busy loops 1 run of
1 300, and 0 of 1 000 since; with the window widened by a 2 ms sleep between
the file and its magic, 18 of 100 and 0 of 100), failed an image of the
archive's end taken then (`consolidate`), and kept an archiver stopped there
from going on. Left in place, a segment holding no write had the archiver go
on from its last image, taking the writes after it again into a segment of
their own, and an image sent then put the next segment after one cut short,
which no `verify` passes. Making a segment under a temporary name and
renaming it in was not taken: a rename can still leave a last segment
holding only its magic, which needs `position`'s walk back all the same, and
an archive written before needs the lenient read all the same -- two
mechanisms and an fsync for each segment made, where one rule does.

*A round's own file.* `consolidate` assembles the archive's end -- its
last image and the writes after it -- in a file beside them and takes the
database it opens to as the image. Every round assembled in one name,
`consolidating.fennec`, removed after with its failure let go of: on
Windows a copier holding it as a round ended -- a sync tool, an indexer,
`fs::copy`'s `CopyFileExW`, sharing no deletion (32) -- kept it there, the
next sync copied a stale file the size of the database, and the round
after could not write over it and took no image (#526 had the test of a
copy taken while the archive writes accept that refusal on Windows). Now
a round assembles in `consolidating-<end>.fennec`, named by the change it
reaches -- or, where a file of that name stays, the first
`consolidating-<end>-<k>.fennec` that does not (`scratch_name`) -- and
reads it back through the handle that wrote it (`assemble_into`), never
opening it again by its name: on Windows that handle writes it from its
making (`fs::copy_private`), where a copier holding it between `fs::copy` and an
open after kept the round's appends, and its read -- an open of a
database asks to write (`fs::open_in_memory`) -- from it. On a Unix the
image is cloned on APFS where it is its owner's alone and copied by
`copy_file_range` on Linux (docs/design/durability.md#files-modes), and
nothing changes but the name. What rounds left goes as a
round begins and as an archiver opens the archive to write
(`Archive::sweep`, in `writer`, never while a round runs beside it),
`consolidating.fennec` among it, and a file that will not go is said in
the log once, the rounds naming theirs past it. The copy test takes every
image on every system again, and
`a_round_consolidates_in_a_file_of_its_own_and_sweeps_what_others_left`
plants what rounds left -- on Windows one held as a copier holds it, under
the round's own name -- and finds the image taken and every one gone once
let go of (in the `windows (http)` job, the held one said in the log
once). Its code is in `fennec-server`'s 832 bytes more of `__text`
([http.md](http.md#connections-without-a-thread)).

**A restart reads a copy's role from its file.** An open makes a file
follow only where the follow asks it to (`demote`) or where it has no
history yet; otherwise a file whose history says it takes writes stays a
primary's, `.follows` or not -- a promotion whose removal of `.follows`
a crash lost must stay one ([tenants.md](tenants.md)). So the record
saying a file follows is on disk before anything counts on it. A follow
syncs it before it is answered (`Tenants::open_as`), and an image comes
with it: `Follower::session` appends the record to the image's bytes
before `adopt` writes them, fsyncs them and renames them into place, and
`follow` then appends nothing. Both records were once left in the sink's
buffer, for a write behind, which a copy writes only as it applies its
primary's writes. A copy made to follow and then waiting for its image
writes nothing, so a kill then lost the record. The restart opened the old
primary's file as a primary's, with no follower and nothing in the log,
while the router counted it the tenant's replica. `make chaos`'s catch-up
fault found this in five runs on 2026-11-13 -- CI's seeds 1003 and 2001
to 2003, a laptop's 902 -- each a node killed
within seconds of the router's repair having its old primary's files
follow, over a link throttled to 256 or 512 kbit/s
([integrations.md](integrations.md#the-chaos-drill)). An image's
record was a window only until the copy's first write applied after it.
`tenants::tests`' `a_follow_answered_has_its_file_say_it_follows` and
`tests/replication.rs`' `an_image_a_copy_took_says_on_disk_that_it_follows`
each copy the file as a kill leaves it, the page cache without the
process's buffer, and open it again; each fails without its half of the
fix. The cost is one fsync more for each follow that changes what a file
is, some 30 bytes more in an image's own rename, and 768 bytes of
`fennec-server`'s `__text` (4 818 432 to 4 819 200, 16 bytes on the file;
macOS arm64, release). The image's buffer is
grown by the record alone: a `Vec` grown its own way took twice a large
image's size.

*What a replica reads of its primary.* Whoever answers at the address a
replica follows -- or stands between them where the hop is plain HTTP --
sends what they like, and the reader of a stream (a follower, `fennec
archive`, `fennec backup`, a node's archiver) holds every byte of it to
what a primary of this code sends, refusing the rest in words; the
internal review G14 (area D, 2026-11-15) found four ways it did not. Each
is held by a stand-in at the primary's address in fennec-http's
`tests/primaries.rs`, and for a tenant node -- its read answered, its
admin's promotion completed and the node stopped on SIGTERM within 10 s
after each -- in fennec-server's.

- *A message is held to its kind's bound before its body is read, and
  grown as it comes* (`read_kind`). An image and writes are `LONGEST`, a
  terabyte: an image is the whole database, and a block's record goes
  alone however long it is -- past 16 MB a block spills into its primary's
  file, and the feed sends it whole (`landed_block`), so nothing smaller
  bounds it. A hello, a keep-alive and an end are `SHORT`, a mebibyte: a
  keep-alive is 24 bytes, and a hello's lineage an entry of 18 bytes at
  the most for each promotion its database had, some 58 000 of them. A
  node's stream of every tenant adds a name's 256 bytes to each
  (`node_sends`). A kind no primary sends is refused at its head, as it
  was at its body. The body was `vec![0; len]` for any length to a
  terabyte, allocated before a byte of it came: Linux's overcommit
  refuses an allocation past memory and swap, and std answers a refused
  one by aborting the process, so nine bytes killed a node with every
  tenant it held, and its supervisor's restart followed the same stream.
  On macOS the terabyte was mapped lazily and its read refused (EINVAL);
  the unit test's reader was asked to fill 1 099 511 627 776 bytes for 3
  MiB sent. Now a body is first given `FIRST` (2 MiB and 16 bytes) at the
  most and doubles, to its length and no further, as its bytes fill it,
  and a message cut short says so with its length. Each allocation is
  asked with `try_reserve_exact`, a refusal an error naming the kind, the
  length and the bytes asked for (`grown`): with `reserve_exact` a refused
  one still aborted a node, `fennec archive` or `fennec backup` once a
  peer sent enough bytes (the review's second round); the image's room
  for the record saying it follows is asked so too (`loaded`, the third
  round), where `reserve_exact` copied the image whole into a buffer
  aborting on a refusal. What `Database::load` allocates as it reads the
  image -- its documents, its indexes -- still aborts the process on a
  refusal: the engine has no fallible path for a load, and an image taken
  whole is a database's size by its primary's word. A growth holds the
  bytes that came and the buffer twice as long the allocator moves them
  into -- three times what came at the most -- and a message read whole
  has held twice its length at the most, not the "twice what came" this
  first said: measured by an allocator counting the reading thread's
  bytes, a growth counted as the move it may be (`tests/message_peak.rs`,
  a binary of its own), an image of 40 MiB held 72 MiB at the most, 1.80
  times it; one a byte past `FIRST` doubled twice, 2.00 times; and a
  terabyte announced with 3 MiB sent, refused as cut short, 6 MiB, three
  times the `FIRST` that had come as it grew. The follower's image then
  takes the record saying it follows, one more growth of the image's
  length (`loaded`). A stream's writes in one message where no
  record goes alone -- `MESSAGE` of records and a time for each, fewer
  bytes than its record -- are under `FIRST`, so a steady stream's message
  is still one zeroed allocation of its length and one `read_exact`, the
  code it was but a match on its kind and a comparison
  (`a_message_is_held_in_its_length_and_its_kind_bound` holds the
  capacity to the length). Past it, an image is copied as it doubles and
  zeroed as it grows -- once its length over, beside its transfer, its
  checks and its load.
- *A `W` message's count of writes is held to its bytes.* `16 + 8 * n`
  wrapped in a release build for a count of 2^61, a body of 32 bytes
  passed, and the times were collected 2^61 of them: a panic of the
  follower's thread -- in a debug build the multiplication's own -- and in
  `fennec archive`, built with `panic = abort`, the process's end. The
  check is `node_archive`'s, which had it already: `checked_mul`,
  `checked_add`, past the body refused naming the count. `fennec backup`
  reads a hello and an image alone, and met the terabyte.
- *The answer's head is held to the server's bound for a request's*
  (`MAX_HEADER_BYTES`, 64 KiB), each line read by the server's own reader
  (`http::read_line`) with what is left of it: the status line was read
  to its newline however long, and a header line measured only once its
  newline came, so a stand-in sending a line with no end, a byte in each
  `SILENCE`, grew a replica's memory for as long as it liked -- the test's
  stand-in wrote 64 MiB of a status line into one. A line two bytes at the
  least, the count of header lines is held by the bytes, as a request's
  is; a line runs a buffer's fill past the bound at the most before it
  is refused.
- *The body is read out of the chunks a proxy put it into* (`past_head`,
  `http::answer::Body`). A stream's answer has no length and ends with
  its connection, and what speaks HTTP/1.1 between the two -- a
  platform's front, a service mesh, Caddy, nginx -- puts such a body
  into chunks. The head's `X-Accel-Buffering: no` was there for such a
  proxy and its `Transfer-Encoding` was not read, so the first chunk's
  size was taken for a message -- `a message of a kind none is sent of
  (55)` in 1.0.0-rc.1, `a message longer than any database` in 0.2.0 --
  the replica asking again for good, an archive never begun, and `fennec
  backup https://db.example.com`, as the cloud page has it, refused. The
  framing is held as a bucket's answer's is (`http::answer`, one reader
  for both), the last chunk is the stream's end, a refusal's words are
  read out of it too, and any other coding is refused by its name. What
  a proxy may write beside its chunks, extensions, is held to 16 KiB
  past the data it stands beside, not to 16 KiB of a stream's life,
  which 4 096 events spent; and a read that a signal ended is asked
  again where it stood, a stopped process going on in the middle of a
  size line having read the rest of it for the whole. A replica, a
  node's archiver, `fennec archive`, `fennec backup` and the digest a
  replica asks for all begin there, and the server's own pipe, which has
  none. The digest's head asks nginx to let it by as the streams' heads
  do (`X-Accel-Buffering: no`): held to the walk's end, it named a
  change the copy had passed, and eleven comparisons of fourteen were
  passed over under writes. A stream that comes as it is pays a test of
  an `Option` a read, nothing that could be counted a write (6 001
  instructions before, 5 988 after; 6 014 in chunks). Tried through a
  real nginx, on its defaults too, and a real Caddy. Held by
  `a_replica_follows_through_a_proxy_that_answers_in_chunks`,
  fennec-archive's
  `a_node_behind_a_proxy_that_answers_in_chunks_is_archived_and_backed_up`,
  `a_stream_in_chunks_reads_as_it_comes`,
  `a_read_a_signal_ended_loses_nothing_of_the_framing`,
  `a_coding_no_reader_takes_off_is_named` and the fuzzer's `stream`.
- *A panic anywhere in a session is that session's failure*
  (`Follower::session_caught`), caught in words, logged as a broken
  stream is (`replication: a panic in the session: ...; connecting
  again`) and in the status's `error`. It was caught around `apply`
  alone: one in the framing, an image's check and load, its adoption or
  a hello's callback ended the thread, and `ended` stayed false -- the
  line setting it was at the end of `run`, which a panic skips -- so the
  copy served what it held for good, `running` said it ran, a tenant's
  close kept it open, and a halt waited for ever: a promotion's; a
  release's, holding the tenant's slot, behind which every later `get` of
  the tenant waited, connection threads piling up to the cap, and the
  node's shutdown, which takes every slot, never completed. The thread
  now says its end as a guard's drop (`Ends`), whichever way it ends. A
  panic that changed nothing of the copy -- the framing, an image's check,
  the image loaded into a database of its own before the lock, a hello's
  callback -- is a session that failed: the follower connects again after
  its back-off. One that may have left the copy part way through a change
  the engine does not put back itself -- an image adopted (its file
  replaced, then its memory), its history followed, this server's feed
  started on it, a message's times, its flush and its fsync -- unwinds
  through `Changing`, made before the write lock so it drops after it,
  which fails the database in words (`Database::fail`: "a panic as the
  follower adopted its primary's image: the copy's file and memory may
  disagree, ..."): no write lands on the copy, a promotion's fork is
  refused with those words (500), its status's `error` names the panic,
  and the loop stops, as after its disk failed; opened again, the copy is
  its file's. A panic in `apply` is the engine's, which puts back what did
  not land or fails the database from the sink call on, as before. No
  panic of the image path is reached by a primary's bytes in a release
  build -- `check_records` and `load` are the `image` target's -- but one
  was in a debug build: a `debug_assert` that the image is at the change
  its hello said, now a refusal before the image replaces anything. The
  tests force one through a hook a database already has, a watcher whose
  `notify` panics, which `adopt` calls last, under the lock, and one
  through a hello's callback.
- *A halt waits on the thread's end as an event* (a `Condvar` `wait`; it
  looked every 50 ms), and every place the thread can be is bounded: a
  read of the primary ends at the cut -- on Unix at once, on Windows at
  once where it waited already -- and one begun after the cut ends at its
  next byte, the read looking at the halt before each read of the socket
  (`Watched`, an atomic's load beside a system call), or at `SILENCE`, the
  10 s every read has, from a primary gone silent; a connect is walked
  away from within 10 ms, the back-off within 20; else the thread is
  landing one message under the lock, an image's load and adoption among
  them, and its fsync. A primary sending a byte in each `SILENCE` kept a
  Windows read begun after the cut, and the halt, going for as long as it
  liked. A promotion and a tenant's release end within that, and a `get`
  of the tenant and the node's shutdown, which wait for the slot a release
  holds as it halts. `tests/primaries.rs` in fennec-server holds a primary
  gone silent in the middle of a message, the follower blocked reading it:
  its promotion answers at once. That passes without `Watched` on Unix,
  where the cut ends the read; `replication::tests::a_halt_a_read_in_a_message_missed_ends_at_the_next_byte`
  holds `Watched` itself on every platform: a halt come after the look
  between messages and its cut missed -- the flag alone, as Windows' cut is
  to a read begun after it -- a primary sending a byte every 20 ms, and the
  thread's end waited for `SILENCE`; with `Watched`'s look taken out it
  read on and the test failed at its bound (the review's second round, run
  so before the look went back).
- *A halt is looked at past the socket's reads too* (`Follower::halted`):
  as an image has arrived, and once it is loaded, before `Changing`. The
  bound above held an image's `check_records`, `load` and adoption whole --
  minutes for many gigabytes -- for a promotion, a release under the
  tenant's slot, every `get` behind it and the node's shutdown. Walked away
  from, the copy holds what it held and follows on from there once
  started again. A halt that comes while the check and load are under way
  still waits for them -- nothing looks inside `load`, minutes for many
  gigabytes -- and walks away at the second look, before the adoption.
  What a halt can still wait for besides is an adoption begun: the
  image written over the copy's file and synced, a write of the image's
  length, then the copy's memory pointed at it; or one message landing
  and its fsync. `a_halt_as_an_image_arrives_or_is_loaded_takes_none_of_it`
  has the halt come at each look (a test's seam, `halt_at`, which sets the
  flag at that look and is compiled into tests alone), the thread ending
  with the copy at change 0 and no image taken; with either look taken
  out, the follower took the image and the test failed.
- *A peer's words reach a log line and the status's `error` cut and
  escaped* (`peer_words`): the first 200 characters, as Rust writes a
  string -- a newline `\n`, an escape character `\u{1b}`, a quote `\"` --
  and the bytes there were where that is not all. An `E` message's text
  (a mebibyte, any bytes) and a refusal's body (64 KiB) went in as they
  came, while the status line was cut to 80: whoever answers at a
  primary's address, or stands on a plain-HTTP hop before it, wrote lines
  of its own into the log and a mebibyte into it and the status at every
  reconnect. One helper at every place a peer's bytes reach either -- a
  primary's `E` (`decode`), a node's (`node_archive`), a refusal's body
  (`answered`: a follower's, an archiver's, a backup's, a node archiver's)
  and a status line (`read_head`); `a_peers_words_are_cut_and_escaped`
  holds each with a mebibyte holding a newline, an escape and quotes. A
  router's log of a node's answers and the errors it answers with -- `said`,
  a promotion's refusal, every `{status}: {body}` of a node's -- went in as
  they came too, from anyone at a node's address or on a plain-HTTP hop;
  they go through it now (`peer_words_within`, fennec-shard's `words`, the
  third round), cut at 2 000 characters rather than 200: a node's refusal
  is shown whole, the lineage one a failover meets 313 bytes, whose `force`
  a cut at 200 took off (fennec-shard's
  `a_standby_that_never_synced_is_promoted_by_force_alone_and_its_read_replica_follows`
  failed so). `a_nodes_words_are_cut_and_escaped` holds `said`, `words`
  and `expect` to it.

The stream's framing is a parser of untrusted bytes, fuzzed as one: the
`stream` target ([conventions.md](conventions.md#fuzzing)) hands
`read_answer` -- the head, each message held to its bound, decoded -- a
replica's stream and a node's, whole or a few bytes a read, its seeds a
primary's answer, a node's, a refusal and the two findings above. An
image its hello promised, accepted as the follower accepts one (`loaded`,
the follower's own path: its records' sums, the record saying it follows,
the load, the change its hello said), is adopted by a copy mapped as a
server's -- its sink an in-memory one that hands the rewritten bytes back
as the mapping -- so `Database::adopt`'s `repoint` walks the image's
records and `rebind` binds its statements, which no target reached before
(the review's second round, where it was suspected and not settled), and
every collection of the copy is read after (`an_answers_image_is_adopted_by_a_mapped_copy`
holds the path to the adoption). The seeds' answer holds such an image.

### The follower's steps and the stream's turn

Both ends of a stream are a shell of I/O around steps that take a
message, or decide one, with no socket and no clock of their own, so
that a simulation can drive the real code one event at a time on a
network and clocks it owns (the simulation design's wave 1, track 1C;
its later waves call these steps).

**The follower.** `Follower::session` is the I/O: the dial
(`connect_unless`), the request, each message read (`Receiver::receive`),
and the halt's look between messages. Each message it reads goes to a
step on `Follower`, `#[doc(hidden)] pub` -- fennec-http's Rust API is no
frozen surface ([compatibility.md](compatibility.md)), but hidden all the
same:

- `took_hello`: the refusal of a primary of another lineage than the copy
  was told it follows (`expect`); where no image is promised, the check
  that the copy stands where it asked from, its `follow` of the primary's
  history, and the copy connected (`Lag::connected`, the status, the
  hello's callback told `Said::Taken`). It answers a `Greeted`: whether an
  image comes, and what the image's step needs of the hello.
- `took_image`: the image's bytes read off a reader -- the session's
  socket, or bytes a simulation hands it -- into the file beside the
  copy's as they come (`arrived`); the halt's two looks, as it has
  arrived and once it is loaded; `loaded`, `adopt_by`, `follow`, this
  server's feed's lineage and start; then the copy connected as above.
  `false` where a halt came.
- `took_writes`: the refusal of a first write that is not the next, the
  apply under the write lock with a waiting comparison's pin
  (`Follower::land`, unchanged in `standing.rs`), the times to this
  server's feed (`sent_times`), the flush and fsync under `--sync
  always` (`sync_each`), and `Lag::wrote`; it answers the change the copy
  holds, which the next keep-alive is read against.
- `took_alive`: `Lag::alive`, the copy listening since the session says.

`session` calls them in the order the messages come, as its body ran
before. `catch_unwind` stays around `land` and `Changing` around each
change of the copy, inside the steps; the session's panic stays caught
around the whole (`session_caught`); the halt's looks stay where they
were in that order, between messages in the session and between the
image's arrival, load and adoption in `took_image`.

Two places differ from the simulation design's list. It put
`Lag::connected` in `took_hello`; with an image the copy is connected
only once the image is adopted, so each of the two steps ends with it.
And it listed `took_image` as the load and the adoption, the image's
arrival the session's; the arrival is in the step, from a reader, since
what has arrived (`Arrived`) is the session's own type and a reader is
what a simulation can hand it.

**Their time.** A step reads its time through `Clocks` -- the wall
clock's milliseconds (`at_ms`), which stamps and a copy's lag are counted
in, and the monotonic clock's `Instant` (`moment`), which a copy's
contact and a stream's `ALIVE` are -- where its code read the system's,
never once before it: a copy's lag is read once a message is applied and
synced, and once a hello's image is loaded and adopted. A time read before
`took_writes` would have read every message's lag short by its apply and
its fsync, and one before `took_image` a copy's by the image's load,
which is what it is behind by. A server's are `SystemClocks`, inlined to
the reads they stand for. The design named the monotonic one a `Moment`;
it is an `Instant`, as the status reads it (`contact.elapsed()`), which a
simulation makes from its run's start -- not `lease::Moment`, the boot
clock, private to `lease.rs`.

**The stream.** `send`, the body of a replica's stream and the server's
own archive's (`stream`, `serve_self`), judges where its reader stands,
pins an image where it needs one, waits for the disk to hold it, writes
the head, the hello and the image, then takes its turns. The image's
wait is a step of its own (`image_waits`): none once the disk holds the
image's change, `Wait::Disk` until then, and an end past `DURABLE_WAIT`,
answered 503. Each turn's decision is `Turns::turn`, given the feed, the
clocks and the shutdown's look; it does no I/O and answers a `Turn`:

- `Writes`: a `W` of the records after the cursor, from the ring or,
  where the ring let go of the place, the file (`FileTail`), plain where
  the reader reads no sums;
- `Alive`: a keep-alive, after a `W` once `ALIVE` has passed since the
  last and the disk is ahead of the cursor, or after a wait that found no
  write (`Turns::told` once it is out);
- `Wait(Wait::Write)`: every write on disk sent -- `Feed::sent`, caught
  up, said first -- and the feed's wait, `ALIVE` at most, which the
  shutdown ends (`Wait::on`);
- `End(why)`: the shutdown's, which says nothing, or an `E` -- a record
  that does not read, a place neither the ring nor the file holds, a
  feed started over, a database closing.

Its caller writes and flushes each message, says a `W` is out
(`Turns::wrote`: the cursor moved, `Feed::sent`), keeps the status's list
of streams and waits. Every look is where the loop before the split had
it: after a `W`, the keep-alive's look comes before the shutdown's, and a
place found in the file is read at once, after the shutdown's look alone.
The turn is public but hidden, as the follower's steps are -- `Turns`,
`Turn`, `Wait`, `Feed::epoch`, `Feed::sending_standby`, and the encoding
of a message (`message`, `u64s`) -- since the perf gate's `repl-send`
takes a stream's turns from an example, outside the crate
([benchmarks.md](benchmarks.md#the-gate)). Its reader of the file,
`FileTail`, is public only as `Turns::new`'s argument, its fields the
crate's: a caller outside hands it none.

**The feed's waits.** A durable write's wait for its streams and a hook's
for a standby are a decision and a condvar: `Feed::sent_by(upto, late)`
-- every stream keeping up has sent `upto`, or, `late`, those that have
not are marked lagging and counted -- and `Feed::standby_sent_by(upto)`.
`wait_sent` and `standby_sent` call them on the senders their lock holds
(`sent_in`, `standby_in`), and read the clock only once a stream is
waited for, as before: a write no stream holds up reads it once. A
simulation holds a write's answer until `sent_by` says so. `Tee::new(file,
feed)` makes the sink `open` wraps a file's in, and a simulation's disk
alike.

*What holds them.* The replication tests that were there hold most of the
steps: with `Feed::sent_by` marking no stream lagging, its `wait_sent`
never waiting, `standby_sent_by` always done, no keep-alive after a `W`
when behind, `took_image` looking at no halt once the image is loaded, or
`took_writes` handing its feed no times, fennec-http's tests fail. Six
places none held: the keep-alive after a wait that found nothing; the
turn's mark that a stream has caught up (`feed.sent(.., true)` where it
finds nothing to send), the one call that has a stream that lagged waited
for again, without which a durable write under `--sync always` would be
answered before that stream had sent it for the rest of its life; the
image's wait for the disk; the lineage refusal; the refusal of a hello to
a copy that moved while it connected; and the refusal of a write out of
turn. Inline tests now take the steps without a socket, on clocks the
test moves by hand -- a primary writing through `Tee::new` into its feed,
the stream's turns over it, a copy's hello and writes through its steps,
the shape the simulation drives them in -- and fail under each of those
six (`a_stream_and_a_copy_take_their_steps_without_a_socket`,
`a_copys_steps_refuse_another_lineage_and_a_write_out_of_turn`,
`an_image_waits_for_the_disk_by_its_clock`,
`a_writes_wait_for_its_streams_is_decided_by_sent_by`).

*What it costs.* No gate workload ran either path when they were split,
and a gate edit needs the owner's word, so a counting example of their
own came first, in a commit alone so that `tools/instr/compare.py` builds
it at both sides:
`crates/fennec-http/examples/repl_turns.rs`, a primary and a copy in one
process over loopback. `land` has a copy's follower land N `W` messages of
one 100-row record each, played back from a recorded stream; `send` has a
primary's stream send N writes, one `W` each as it reaches the disk under
`--sync always`, to a client reading them. Each counts the process over
the messages less what the example's own threads retired
(`PROC_PIDTHREADCOUNTS`). Counted whole, `send` held the writer's
`F_FULLFSYNC`, and its kernel's part moved the figure from 36 000 to
151 000 instructions a message from one run to the next.

`make instr-compare PKG=fennec-http EXAMPLE=repl_turns MODES=land,send`
against that commit (8 identities, 7 rounds, each run begun under a load
of 4)
read `land` +753 instructions a message of 320 740 (+0.23%, SE 2 376) and
`send` +357 of 34 558 (+1.03%, SE 216): both inside two standard errors.
`send` swings by 5% within one identity, because a turn's kernel part, its
write and its wakes, races the writer. So the stream's thread and the
follower's were counted under callgrind too (aarch64 musl, in Docker,
three runs a side, user space alone). The follower lands a message in
269 212 instructions before the split and 269 180 after. The stream
first took 3 496 a message where the loop took 3 410: `Wait::on`, called
out of line, cost 54 of them, and is inlined now as the wait was before.
After that, 3 455 against 3 423 in one session, and 3 450 against 3 420
(+30.5) counted again by function, three runs a side. 8 to 12 are the
stream's own code -- the dispatch on what the last turn did and the
`Turn` value, the turn's code counted under `Feed::next` where the loop's
was under `send` (571 232 instructions over a run before, 579 665 to
583 801 after). About 21 were read as musl's `free`, at the same 4 049
mallocs and 4 019 frees. That gap is not how valgrind interleaves the
stream and the writer on one heap, as it was first read: `free` is the
same in each run of a side (529 899 to 529 955 before, 551 156 to 551 346
after), and with the heap's layout moved by the temporary directory's
length (three lengths a side, which moved the allocator's total by up to
14 000) it stayed 16 600 to 18 700 apart.

Nor is it musl's `free`: it is `send`'s own code, which callgrind charged
to `free`. musl's `free` is one instruction, `b __libc_free`, a tail jump
callgrind follows as a frame of its own (`__libc_free'2`); the `ret` lands
back in `send` with that frame still on callgrind's stack, and the code
of `send` that runs next is charged to it. Counted again by the symbol
each instruction's address lies in (`nm`, `--dump-instr=yes`; `repl_turns
send 1000` at `ca08e8db` and at this change's head `a4c2f48b`, built
`strip=none`, aarch64 musl in `rust:1.100.0-alpine`, valgrind 3.25.1,
three runs a side, the stream's thread apart): `__libc_free` is 462 168
to 462 260 instructions over a run before and 462 168 to 462 718 after,
and `Feed::next` 406 842 on both, while callgrind's own charging put
69 743 of `send`'s instructions under `__libc_free'2` before and 90 080
after. `send`, the turn inlined into it, is 269 984 to 270 191 before and
301 738 to 301 863 after -- the stream's whole +31.7 a message: 27 more
of its instructions run once a `W` (249 against 222) and 2 more once a
turn (22 against 20), the `W`'s values moved through the `Turn` value
and the dispatch on what the last turn did. No buffer is held or freed
otherwise: the same allocations, dropped in the same order by the code,
and the allocator's own functions cost the same by address. So about 30
user-space instructions a turn of 3 420, all the step's own, are this
change's cost. Counted again once the wait was
inlined, `make instr-compare`, which counts a turn's kernel part too, read
`send` −14 a message of 34 931 (−0.04%, SE 199).

The same charging reaches the perf gate, which prices the cost callgrind
charges to the allocator's functions, `__libc_free'2` and
`__libc_malloc_impl` among them, as the allocator's calls
([benchmarks.md](benchmarks.md#the-gate), *The allocator, priced*): code
of the program that runs after a tail-jumped `free` or `malloc` is
priced as the allocator, and a change to it goes unseen by the figure,
seen by the bytes only where it allocates.

A durable write's wait, from which the split took `Feed::sent_by`, costs
what it did. In the same callgrind runs the writer's thread counts
789 706 454 instructions before and 789 711 022 after (+4 568 over 2 002
writes, nearly all of it in the allocator, which moves by 16 000 from run
to run), and the flush's closure that `wait_sent` and its `sent_in` are
inlined into counts 119 173 on both sides in two run pairs of three and 72
fewer after in the third. The example prints the writer's own count
too; on macOS (`make instr-compare ... MODES=send PATTERN='^a write, its
wait for the stream among it: ([\d.]+) instructions'`) it read 647 425
before and 626 727 after, −3.20% (SE 5 471), but that count holds the
writer's apply and its `F_FULLFSYNC`, whose kernel part moved a build's
mean over a round between 608 000 and 668 000: the closure holding the
wait, about 60 instructions a write, is callgrind's to count.

Elsewhere nothing moved. The perf gate counted every workload within its
runs' spread (`core-group` +0.04%, its spread 0.08%), and `make
instr-compare`'s own modes, the keyed request path, read `put` −24 (SE 32)
and `keyed` −59 (SE 33). The release `fennec-server` (macOS arm64) has
960 bytes more `__text` -- the steps and the turn as functions of their
own -- and 476 fewer bytes of unwind tables; the file is 16 bytes smaller
and every segment the same size. As CI's size job builds it, x86_64 musl,
it has 2 176 bytes more `.text` (fennec-http's code +2 688: `took_image`
+5 424, `Follower::run` +1 424 and `connected` +1 008, where `adopt_by`,
`arrived` and `loaded` are 3 568 smaller) and 468 fewer of unwind tables;
the stripped file is 4 096 bytes smaller, a page of its layout.

### The simulator

*A replication message is met in the simulator.* The steps above exist
so that `crates/fennec-sim` can drive the real code one event at a time
on a network, disks and clocks it owns ([simulation.md](simulation.md)).
Two of its subjects do (the simulation design's wave 3, track 3A):

- **follow** (`crates/fennec-sim/src/follow.rs`): a primary writing
  through `Tee::new` into its `Feed` over a simulated disk whose flush
  hands back the fsync, as a file's does; its stream, opened by `send`'s
  own judgement of where the copy stands and its hello's body (`judged!`,
  `hello_body!`, reached through `replication::sim::open` and `hello`),
  then `Turns::turn`; and a copy, a `Follower` over a disk of its own,
  taking each message through `took_hello`, `took_image`, `took_writes`
  and `took_alive`. Each message is framed as the stream frames it
  (`message`) and read back as the follower reads it (`decode`). Each
  node's step runs on its own clocks (`Clocks`, the ones the scheduler
  handed the thread).
- **compare** (`crates/fennec-sim/src/compare.rs`): the same three, the
  copy comparing itself as `--replica-compare` does: the primary's answer
  made by `digest::json` at its change S, its head reaching the copy a
  message's delay later -- the copy landing writes meanwhile, past S
  among them -- `Follower::wait_for(S)` as it arrives, and
  `compare::once` with no time to wait once the copy stands at or past
  S, or its wait of 30 s is over.

A durable write's answer is the scheduler's: under the cfg `Tee`'s
durability hands it over (`replication::sim::take`), and the run holds
it until `Feed::sent_by(upto, false)` says the streams keeping up sent
it, or asks it `late` once `SENT_WAIT` of virtual time has passed, which
lets them lag.

**What each draws.** A seed draws `--sync always` or `--sync 250` for
the primary and for the copy; a feed of 1 MiB, or of 8 KiB, too small
for a copy, so the ring lets a chunk go and the copy is sent an image or
told it fell behind; primary crashes and copy crashes, each a process's
or a power loss past the last fsync (a cut, a torn record, zeros); the
streams dropped; partitions and clogs of the link, some past `SILENCE`,
which the copy meets as a primary gone; a message cut part way, an
image's too; a `W` that comes twice, which the copy refuses as out of
turn and asks `image=1` after; delays of 1 to 200 ms, or 1 to 6 s; and
each node's clock offset by up to ten minutes, drifting by up to 200
parts a million and stepped by a second to two hours either way. The
connection's buffers hold 32 KiB, both ends: a stream its link holds up
waits for room, and a durable write waits out `SENT_WAIT`. Half the
writes are over `c`: puts of one row, of several in one record, and of 1
to 7 KB, sets and deletes, with a composite index made and dropped and a
compact now and then. The other half are the model's
([engine.md](engine.md#the-model), wave 4 of the simulation design):
`crates/fennec-sim/src/model.rs` takes `tests/model/draw.rs` by `#[path]`
and draws its steps over its collections `a`, `b` and `t` as the primary
holds them -- every write form, vectors in every kind of graph, `@text`,
`@inverted`, `@geo`, `@ttl` beside `@unique`, blocks, `begin` with
`commit` or `rollback`, alters and index changes, and the sweeper's
deletions -- each run alike by the comparison's primary.

**The oracle**, after each event and at the end of a run healed and
settled:

- *R-step-1, a copy never holds a change its primary does not.* Each
  change is known by the primary's incarnation that wrote it. Wherever
  the copy lands writes or an image, and after every primary crash, each
  change the copy holds is one the primary holds, written by the same
  incarnation, and the copy is never past the primary's change: only
  what is on disk went out.
- *R-step-2, positions move only by applying.* A hello promising no
  image leaves the copy where it asked from; an image leaves it at the
  hello's change; writes `first` to `last`, landed, leave it at `last`,
  and refused, where it was; following, its lineage is its primary's.
- *R-step-3, the lag reads within its windows.* As the copy lands
  writes, `lag_ms` is no more than the delay of the latest message its
  floor sampled, and 100 ms of the scheduler's rounding, short of how
  long, by the primary's clock, the first write the copy lacks has been
  on its disk (0 where it lacks none). Its reading is its clock less
  the floor less the latest stamp it took -- a write it holds, appended
  before that write reached the disk, or a keep-alive that found it
  holding the disk's last write, said before -- and the floor the least
  of its samples, the latest among them: a hello, or a keep-alive the
  copy waited `UNQUEUED` for holding the disk's last write, judged as
  `Lag::alive` judges it (`replication::sim::UNQUEUED`). That sample's
  delay is read against the two clocks' difference now, so a drift or a
  step of either since moves the bound as it moves the reading. Within
  40 s of a step of either clock, two spans of `SKEW_SPAN_MS` and the
  samples after them, or before the floor has taken two samples since
  it -- a stream busy and connected sends none, and a step reads as lag,
  or hides as much of it, until then -- a reading short of that is
  counted as documented, not failed. First written, the bound was the
  longest delay any message had taken in the run, a partition's and a
  clog's holds among them: whatever holds a copy back is a message held,
  so it covered every trail, and a lag read 0 passed every seed.
- *R-end-1, durable writes.* A durable write is answered only once
  every stream keeping up sent it, or late; every write answered so is
  in the primary after any crash, and in the copy once it has caught up.
- *R-end-2, the same state.* Settled, the copy stands at the primary's
  change, its `Database::digest()` and a full scan the primary's. A full
  scan reads every collection the primary writes, the rows a read leaves
  out past their time read apart (`expired()`): each node leaves them
  out by its own clock, and the digest sums every row the store holds.
- *R-end-3, the comparison is exact* (compare). `compare::once` says
  `Differs` exactly where a full scan of the primary at S and of the
  copy at S differ, `Equal` exactly where they agree, and `Skipped`
  where the copy never stood at S: past it at the head, or taken from
  below S to past it by a record of several writes or an image, which
  the follower pins only as a record ends there. The copy's scan at S
  is its own where it stands there at the head, else the engine's --
  the copy's image with the records through S applied
  (`records_through`, `apply`) -- never the pin `once` walks. Two
  injections make the two differ. The twin: the copy follows a primary
  that runs the statements of the one the comparison asks, with another
  value now and then (the spike's `replica.rs`). The lost row: at a
  copy's crash, the bytes of a record it landed alone are taken from
  its file before it opens again, as a compact that dropped a row would
  leave it, so that it stands one change short and takes the next
  record again over what it holds -- a row's record, never an `alter`'s
  or an index's, whose loss would leave the copy another schema than
  its primary's, which no compact does (seed 364, once the model's
  writes were drawn). So the comparison subject holds
  R-step-2 and R-end-3, never R-step-1 or R-end-2, which its injections
  break by design.

**Where the code and the design differed.** The design had the stream
"through its turn step"; the judgement of where a reader stands and the
hello, before the first turn, were `send`'s own body, socket and all, so
a simulation would have judged with a copy of them and tested its copy.
They are macros now (`judged!`, `hello_body!`), which `send` and the
cfg's `sim::open` and `sim::hello` both expand, with
`sim::image_waits`, `sim::decode` and `sim::stopped`, a stream's end
off the senders a durable write waits for. `Follower::lag_ms` read its
contact's `elapsed()`, the system's monotonic clock against a moment of
the run's: under the cfg it reads the run's (`time::instant()`), and
`a_copys_lag_reads_the_runs_clock` holds it. The design's R-step-3 named
"the true age of the last write the copy holds"; the code's lag is how
far the copy trails its primary's disk -- 0 holding its last write,
however old that write is -- so the check is held to that. And the
spike's lost row took a record's bytes anywhere: a copy standing one
change short inside a record of several writes is no place a copy
stands, and the primary's feed takes the place (`serves`) where its
turn refuses it (`next`, "connect again for an image"), so the copy,
which asks for an image only after a refused write, asks again without
one for good. A copy lands records whole and a power loss cuts a torn
record whole, so nothing but the injection stands it there; the
injection takes a record only where the copy's last landed alone, so
that one short is where a record of the primary's ends. The answer's
head reached the copy in the event that made it at first, the copy
standing at S or below: the twin keeps step with the primary the copy
follows, so the copy was never past S at the head, and the follower's
settling of a comparison there as passed over never ran (0 of 1 487
comparisons over seeds 1 to 100). Its head now crosses the link as a
message does.

**What it does not reach.** The simulated primary's feed is never backed
by its file: `Feed::back_with` takes the path of a file on disk, and the
simulated disk is memory, so `Feed::file_tail` finds no file and a
stream's opening never reads one. A restarted primary sends a copy
behind it an image where a server, its feed started after the file's
writes (`replication::open`: `back_with`, `start_opened`), sends the
file's records -- seeds 1 to 100 of follow sent 627 images through 577
primary crashes -- so the file's path, `FileTail` in a stream's opening
and its turns, is met in `replication.rs`'s own tests alone, not under
the simulator's faults. Reaching it would take a disk the simulator
writes to a file and the times beside it.

**Measured** (this Mac, macOS arm64, `make sim`'s build, a release with debug
assertions and overflow checks, two jobs, the machine under other
agents' builds at a load of 4 to 7): `make sim`'s 500 seeds of 3 000
events, each run twice, passed every subject and every seed's two runs
hashed the same -- follow, with its five pinned seeds, in 17.0 s
(179 170 events a second), compare in 21.2 s (142 333), beside the sync
subject's 148.9 s. Over seeds 1 to 100: follow made 80 521 writes,
answered 42 760 durable (68 late, in 27 seeds), crashed the primary 577
times and the copy 469, opened 2 099 sessions and sent 627 images, the
copy refused 209 writes out of turn, and 280 lag readings short of
R-step-3's bound came within a step's window, counted documented;
compare made 531 comparisons `Equal`, 681 `Differs` and 258 `Skipped`,
64 of them past S at the answer's head, 2 084 twin writes and 90 lost
rows.

*Each row catches its mutation* (a copy of the file, built, 100 seeds,
put back and held to it with `cmp`): `Feed::sent_by` answering every
write not late (`!late || ...`) fails 112 of 200 follow seeds by
R-end-1 ("answered before streams keeping up sent it"); `took_writes`
without its refusal of a write out of turn fails 42 of 100 by R-step-2
(writes 38 to 39 "left the copy at 41"); `compare::once` comparing only
across histories (`lineage == theirs.lineage`) fails all 100 compare
seeds by R-end-3 (`Skipped` where `Equal` or `Differs` was owed);
`lag_ms` reading 0 under the cfg fails 183 of 200 follow seeds by
R-step-3 ("the copy's lag reads 0 ms, it trails its primary by 2109 ms,
the latest message its floor sampled took 99 ms"), where the bound first
written, the run's longest delay, failed none of 1 200; and
`Follower::wait_for` pinning a copy that stands past S at the answer's
head fails 40 of 100 compare seeds by R-end-3 (`Differs` where
`Skipped` is owed), none of 100 while the head came in the event that
made the answer. R-step-3 so bound found `Lag` keeping a stamp from
before a step back of the primary's clock (*A copy's lag*): 32 of seeds
1 to 3 000 failed before that fix and none after; seeds 712, 789,
1 085, 1 140 and 1 169 are pinned in `crates/fennec-sim/seeds/follow.txt`,
those below 501 running in every `make sim` already.

*What it costs.* Nothing a release runs. Every hook is under the cfg,
and `send` expands the macros into the tokens it was. As functions of
their own, `#[inline(always)]` into `send`, they moved the release
`fennec-server`'s `__text` by 320 bytes (5 600 084 to 5 600 404) and
`__gcc_except_tab` by 16, the file the same 7 672 800 bytes: the
5-tuple handed back, a pinned image's drop among it, is code of its own
however it is inlined. As macros, `size -m` of the release
`fennec-server` (`cargo build --release -p fennec-server`, macOS arm64,
rustc 1.100.0, base and head in one target directory, the base being
`origin/main`'s `replication.rs`, the one file of this change a release
builds) is the same in every section, and of the file's 7 672 800 bytes
250 differ: 208 in the load commands and `__LINKEDIT` (the UUID and the
signature) and 42 in `__DATA_CONST,__const`, panic locations' line
numbers the added lines moved -- no byte of `__TEXT`. The fix to `Lag`
the simulator found (*A copy's lag*) is a release's own: a compare in a
hello's and a keep-alive's step, which run once a connection and at most
once an `ALIVE` of a stream with nothing to send, and none in a write's
(`Lag::wrote` as it was). Built the same way against the change's
`replication.rs` before it, every section of the release `fennec-server`
is the same size and the file the same 7 672 800 bytes, of which 33 546
differ: 31 365 in `__text`, code moved where a function changed, and the
rest in its unwind, exception and panic tables.

**Rejected.** A copy of `send`'s judgement in the simulator, which would
have tested itself; a test of libtest's per seed, whose threads share a
process's statics; and new words for the plan and the keyed draws: the
subjects read the sync's -- `other` a client's write to the primary,
`restart` the primary's crash, `crash` the copy's, `clock server|app` a
step of the primary's clock or the copy's -- so that `plan.rs` and the
draws stay one list.

### A copy's lag

`behind` -- a copy's status, `fennec_replica_behind`, a node's
`fennec_copies_behind` -- counts writes from what the stream last said of
its primary's disk, and a primary's `sent` is the last write its stream
put into its socket (`Feed::sent`, after the `W`'s flush). Neither sees
the writes between them. A stream keeping up with its disk writes each
write into its socket as an fsync covers it and says nothing more -- a
keep-alive only with nothing to send, or once `ALIVE` has passed with its
disk ahead of it -- and the copy hears of a write only by reading it,
after every message before it. The sockets between them, a primary's
send buffer and a copy's receive buffer -- Linux autotunes them up to 4
and 6 MiB -- hold writes sent as the primary sees them and unheard of as
the copy does. In P6's soak under `--sync always` (2026-11-29), through
Docker's bridge on one loaded host, a 27.7 s compaction slowed the copy's
apply to half the primary's writes: it fell 4.4 to 6.3 s, 3 281 to 4 711
changes, behind for some 20 s, its `behind` and `fennec_replica_behind` 0
throughout and its primary's `sent` its `durable` in 127 of 134 looks,
while reads sent to it with `Fennec-After` were answered 504 past their
5 s. A keep-alive sent more often tells nothing more: it waits in the
same sockets behind the same writes, and once read says what the copy by
then holds.

So a copy reads its lag off the stamps its stream has carried since 0.1.x
(`Lag` in `replication.rs`): each write's time, when its primary appended
it, and a hello's and a keep-alive's, when they were said. Read late, a
write is old by its own stamp. `lag_ms` in a copy's status,
`fennec_replica_lag_seconds` and a node's `fennec_copies_lag_seconds`
(the most of the copies a failover may promote) say how old, by the
primary's clock, the writes the copy held were as it read its last
message -- the newest write applied, or a hello or keep-alive that found
it holding the disk's last write (`Lag::current`), or one that found it
short once it holds the write that one named (`Lag::owed`) -- and, once nothing has
come for `OVERDUE` (3 s, a keep-alive's `ALIVE` and a second), how old
they are now: a copy cut off, its primary stalled or its own reads held
cannot tell what was written meanwhile. Between messages it holds as it
was read, so a copy whose primary writes in bursts, or not at all, reads
the delay its writes came with rather than the gaps between them.

The two clocks are put side by side by the least of (this clock as a
message is read, less the stamp on it) -- the clocks' difference and the
quickest way across, which every age is counted past, so skew is never
taken for lag -- and only over messages that waited behind no write
(`Lag::side_by_side`): a connection's hello, the clock read as it comes,
before any image it promises, and a keep-alive found holding the disk's
last write that the copy waited `UNQUEUED` (1 s, half an `ALIVE`) for,
every message before it read and applied (`listening` in the session). A
stream says a keep-alive only once `ALIVE` has passed with nothing sent,
and one sent while writes still waited in the sockets comes right behind
them -- in the copy's buffer, or a round trip after the last -- so the
copy waited for it nothing to speak of, and it is no sample. The least is
kept over two spans of 10 s (`SKEW_SPAN_MS`, five to ten keep-alives,
the quickest taken), and a span older than two, or the connection
before's floor, is let go only once two samples after it are held
(`Lag::stale`), a hello one of them: a floor still waiting on its second
at a reconnect has it in the hello, and the floor before goes, the
connection before's one sample staying beside the hello in its place. So
a message held up on its way -- a retransmit, a thread not run, a
keep-alive the copy waited `UNQUEUED` for with writes it had just read in
front of it -- is never the floor alone, but on a follower's first
connection until its first keep-alive, when its hello is all there is.
A first connection is every `Follower::new`'s: each start of a copy -- a
server's `--replica-of`, a standby router's -- and each open of a
following tenant on a node; and a primary written more often than every
`ALIVE` sends no keep-alive at all, so on a first connection the hello
may be the floor alone for as long as the connection lasts. A
connection's floor is its own, its primary perhaps another, once two
samples confirm it.

What is left open is a message held up on its way where it is the floor
alone, and two held up where they confirm each other: the lag reads short
by the hello's or the keep-alive's own delay -- the lesser of the two
delays where two are taken -- for as long as the stream stays busy behind
them, a copy reading slower than its primary writes sending none to set it
right. The third review of #706 measured three (lagsim, the copy's clock
7 s behind): a first connection whose hello came 800 ms late, its primary
written every 500 ms and the copy 3 s behind an hour in, read 2 198 ms
against 3 000; a reconnect whose hello and first keep-alive each came
800 ms late, then an hour busy at 3 s, read 2 198 against 3 000; and two
keep-alives each 1.2 s late after a busy spell, then an hour at 4 s, read
2 798 against 4 000. A delay is the message's own, however it came, and
as large: two keep-alives each 5.2 s on their way after a busy spell 4 s
behind, each waited `UNQUEUED` for, left the next hour at 4 s reading 0.
Nothing bounds it: the request's round trip bounds no hello -- before one
the primary may pin an image and wait for its disk -- and a keep-alive is
a sample by the copy's wait for it, not by its time on the way.

A clock stepped, or drifting, on either side is followed within 20 s of a
stream with nothing to send, at the second keep-alive after a busy spell
past the spans, and at a reconnect at once where the primary's clock went
forward; where it went back, at the reconnect's first keep-alive, or, on a
primary that sends none, at the second reconnect after the step, the two
hellos each other's second sample. While the stream stays busy and
connected no sample comes, and a step reads as lag, or hides as much of
it, until then -- which monitoring.html says beside its alert. A copy
restarted behind, or loading an image of a disk that had gone on past it,
cannot tell since when it holds what it holds: the hello's time stands in
(`Lag::guessed`, later than the true one) until the first write read,
older, replaces it; and once it holds the write that hello named as the
disk's last, it is current as of the hello (`Lag::owed`), as of a
keep-alive that found it short likewise.

As first written the floor was every message's, writes' stamps among them,
over two spans of ten minutes, and the review of #706 measured what that
hid (`Lag` driven by hand): a steady 5 s lag read 5 s to its 15th minute
and 0 from its 20th, the floor having become it; a growing one read only
its growth over the window; and after an image -- the hello's clock read
once the image was loaded -- the load's 30 s went into the floor, so a
copy catching up at ten times its primary's rate, 29.9 s behind, read 0.
A copy restarted an hour behind read 1 to 10 s against 3 591 to 3 510:
the hello's time, held as the copy's own, was kept by a `max` over the
older writes after it. A write's stamp is the time it was appended, at or
before it was sent, so none gives a floor below the true one; but a
backlog that lasts gives one above it, and the lag it is there to show
reads 0. The second review (lagsim, `Lag` driven by hand) found the
floor still one message alone where the window had just started over: a
busy spell past two spans let go of the floor before it, so the first
keep-alive after it was the floor alone, and one the copy waited
`UNQUEUED` for behind 4 s of writes, its read held up 1.2 s -- its thread
stalled, its segment sent again -- left the next hour's writes, read 4 s
late, reading 0; and a reconnect's hello read 800 ms late, its stream busy
behind for an hour at 3 s, read 2 198 ms throughout, no keep-alive coming
to set either right while the copy could not keep up. Each now has a
floor beside it until a second sample confirms it, at the cost of a step
back being followed a sample later; a first connection's hello has none,
and while that connection sends no keep-alive the hello alone sets it.
A copy restarted behind by writes older than its hello, its primary idle
since, read the newest write's age, 3 595 008 ms, though it held all its
primary's disk did, until the next keep-alive.

The third review (lagsim again) found that cost larger than the second
round said. A reconnect kept the floor before beside its hello by a
`least` with whatever was older, and only a keep-alive let it go: on a
primary never `ALIVE` without a write, which sends none, a floor from
before its clock stepped back stayed for good. Written every 500 ms, its
clock stepped back 10 s, the copy current and connected again at 2, 3 and
4 minutes and at an hour, it read 10 000 ms at each, where the floor as
the first review left it read 0 -- `FennecReplicaLagging` firing on a copy that was
current, until an idle spell or a restart of the copy. A hello now counts
as the second sample of a floor waiting on one (`Lag::connected`): the
floor before goes, the connection before's one sample stays beside the
hello, and the step is followed at the second reconnect after it
(`a_clock_step_back_on_a_busy_primary_is_followed_at_the_second_reconnect`).
Two hellos held up, each the other's confirmation, hide the lesser of
their delays as a hello and a keep-alive do. The review found too that no
test held the wait a keep-alive is judged by: with `waited >= UNQUEUED`
as `true` every test passed, `a_keep_alive_behind_writes_sets_no_clock`
sending one queued keep-alive a three-minute burst, alone in its span,
which the floor before hides. Two in one span -- after a burst of 300
writes and after 50 more -- confirm each other and let that floor go, and
with the wait not looked at a 4 s lag after them read 2 s
(`two_keep_alives_behind_writes_in_a_span_set_no_clock`). And three ways
of getting `Lag::owed` wrong passed every test: the copy taken as current
as of the named write's stamp alone, not the later of it and the newest
write read; a keep-alive short of the disk noting no `owed`; and the
named write met before a guessed hello's time is replaced, which leaves
the first write's age, an hour, as the copy's. Each has a test now.

The simulator found the step back followed only where the copy was
current (fennec-sim's follow subject, once R-step-3 was held to the delay
of the floor's latest sample, *The simulator* below). A reconnect that
found the copy behind kept `current`, a stamp from before the step, and
the `max`es after it -- a write's, a keep-alive's -- kept it too, until
the primary's clock passed it again: its clock stepped back 88 minutes,
a copy 1.6 s behind read 0 a minute later, through two reconnects
behind (seed 165), 32 seeds of 3 000 so. Absent a step, every stamp a
hello or keep-alive carries is at or after every stamp the copy took
before it -- a write's is read as it is appended, before the message
reads its clock and then its disk -- so one before `current` says the
clock went back: a hello finding the copy short guesses `current` anew
from its stamp, as a restart's does, the first write read replacing it
(`Lag::connected`); a keep-alive finding it holding the disk's last
write sets `current` to its stamp, where a `max` kept the one before;
one finding it short guesses likewise (`Lag::alive`). Writes go as they
did, `current` the later of its own and theirs, a write's stamp before
it being one appended before a keep-alive that found the disk short of
it -- the copy's per-message path is unchanged -- so a busy stream
follows the step at its next hello or keep-alive, as documented. Written
every 500 ms, each write read 3 s late, the primary's clock stepped back
ten minutes, the copy reads 3 s from the first write after its second
reconnect behind, where it read 0 for the ten minutes
(`a_clock_step_back_is_followed_at_reconnects_that_find_the_copy_behind`).

A copy of a copy reads its lag against its first primary's
stamps, each write's time carried on (`Feed::sent_times`), its own
primary's keep-alives against that one's clock: the two clocks' skew,
under NTP milliseconds, is in its lag. It costs two clocks' reads a
message -- `SystemTime::now` as it is read, `Instant::now` before, which
times a keep-alive's wait -- and a few compares, on the copy's thread
beside the apply it follows, nothing on the wire. A primary reads its
clock before its disk for a hello and a keep-alive (`alive`), so the
write a message names is at least the last the disk held at its stamp,
and a copy holding it is current as of that stamp; read the other way, a
write landed between the two reads, a few microseconds apart, was on the
disk by the stamp and not in the message.

`replication::tests::a_lag_in_the_sockets_shows_in_the_copys_lag` holds a
copy's reads (`Follower::read_held`, a `cfg(test)` hold before each read)
while its primary writes every 10 ms: held, its lag reads the quiet
within a second of it once past `OVERDUE`; read a write each 250 ms, the
copy hearing from its primary at every read and its `behind` 0, as P6's
did, it reads each write's age, over a second; let go, a keep-alive on
the caught-up copy sets it back. With the figure 0 it fails at its first
look (4.0 s held, the lag 0), and with only the quiet counted at its
second (the copy 230 writes behind, last heard 79 ms before, its
`behind` and lag 0). Before them the copy, on a history of its own, takes
an image loaded in 1.5 s (`Follower::image_held`) as its primary writes
on, and the lag the hello leaves reads the load; with the hello's clock
read after the load it read 0. The test runs both sides on one clock, so
the skew is held by `Lag`'s own tests, driven by hand with the copy's
clock 7 s behind, 7 s or an hour ahead: writes read 3 s late read 3 s
(`a_copys_lag_reads_the_writes_age_whichever_clock_is_ahead`), a steady
5 s for half an hour and a lag growing a second a minute read whole
(`a_lag_longer_than_any_window_is_read_whole`), a keep-alive read with
the last of minutes of writes 4 s late sets no clock
(`a_keep_alive_behind_writes_sets_no_clock`), nor two in one span
(`two_keep_alives_behind_writes_in_a_span_set_no_clock`), a step back
followed within two spans idle, at the second keep-alive after a busy
spell and at a reconnect's first keep-alive, forward at once
(`a_clock_step_is_followed_once_the_stream_is_idle_or_reconnects`), and
on a primary that sends no keep-alive at the second reconnect
(`a_clock_step_back_on_a_busy_primary_is_followed_at_the_second_reconnect`),
an image's 30 s read as lag and the writes made meanwhile as old as they
are (`an_image_counts_the_time_it_took`), a copy restarted an hour
behind reading its writes' age from the first, and the hello's time once
it holds the write the hello named
(`a_copy_behind_reads_its_writes_age_from_its_first_connection`), the
second review's two through their hour
(`a_lone_keep_alive_after_a_busy_spell_hides_no_lag`,
`a_late_hello_hides_no_lag_beside_the_connection_before`), a
keep-alive finding the copy short, which the copy waited 2 s for, read as
no catching up (`a_keep_alive_short_of_the_disk_hides_no_writes`), and
`Lag::owed` met three ways: by a batch going past the named write, current
as of its newest
(`a_batch_past_the_write_a_hello_named_is_current_as_of_its_newest`), by
a restarted copy's first write, the named one
(`the_first_write_reaching_a_guessed_hellos_last_is_current_as_of_the_hello`),
and by the last write a keep-alive short of the disk named
(`holding_a_short_keep_alives_last_write_counts_from_its_time`). With the
floor taken as 0 every one of them fails but the restarted copy's first
write's; with a keep-alive's wait not looked at (`waited >= UNQUEUED` as
`true`), the two in a span; with the first write's time kept by a `max`,
the restarted copy's and the image's; with the hello's clock read after
the image, the socket test; with the floor before a busy spell let go at
its first keep-alive, the lone keep-alive's and the clock step's; with a
connection's floor let go at the next hello, the late hello's and both
clock steps'; with the floor before kept by a `least` at a hello where it
waits on its second sample, the busy primary's clock step; with a floor
before kept past the second sample, the clock step's; with a keep-alive
short of the disk taken as caught up (`durable <= held` as `true`), the
short keep-alive's; with a write taken as reaching the write a hello or
keep-alive named before it does, that one's, the restarted copy's and the
image's; with the write a hello named never counted, the restarted
copy's, the first write's and the short keep-alive's last write's; with
the copy current as of the named write's stamp alone, no `max` with the
newest write read, the batch's; with a keep-alive short of the disk
noting no `owed`, the short keep-alive's last write's; with the named
write met before a guessed time is replaced, the first write's.

The socket test's phases each wait for the writes they need, never for
the writer's pace, which is its disk's, each write durable before the
next: the copy caught up to where its primary stood as its reads were
let go (the two equal at a look needed one between a write the copy took
and the next the primary made, the writer's 10 ms sleep less the copy's
apply) and its lag there under a second, held past `OVERDUE` until its
primary is 20 writes ahead -- 19 of them in its sockets at least, the
newest maybe still on its way to the disk, which the stream sends only
after -- and read slowly until a write it reads is over a second old
with its primary 10 ahead still, its `behind` at most 1 there. The 10
were asserted at the slow read's first look, 4.3 s into the hold
whatever the writer had made, and
failed once in Windows CI's `windows (http)` (run 49431001930,
2026-12-15): the copy at write 34, 4.2 s old, its `behind` 0, its
primary short of 44 -- under 10 writes in the hold, on a runner whose
system disk, where `%TEMP%` and so the test's file is, stalls fsyncs for
seconds ([the desktop app's probe](integrations.md#studio-desktop)). In
`docker run --cpus=3` beside three busy loops, each write held a uniform
0 to 900 ms before its fsync (a stand-in in the writer, for the
reproduction alone), main's test failed 21 of 30 runs as CI's did (4.0 s
held, 5 to 9 writes waiting at the slow read's first look, the lag 4.25
to 4.28 s, `behind` 0), this one none of 30 (held 6.7 to 11.1 s for its
20, 10 to 15 s a run), and none of 10 with 0 to 2 000 ms (held 14.6 to
22.9 s, 21 to 28 s a run); unslowed, `replication::` passed 30 of 30
runs on each side, 6 to 7 s a run, the hold's 4.0 s finding 296 to 348
writes waiting, so its 20 add nothing there. The slow read's event
alone, the hold as it was, failed 7 of 10 at its bound: read four a
second, a backlog under 10 drains faster than such a writer adds to it
(1 or 2 writes waiting after 60 s, the lag 245 to 601 ms). With only the
quiet counted the slow read waits out its bound (3 of 3, 4 722 to 4 772
writes waiting, last heard 110 to 180 ms before, its `behind` and lag
0).

Caught up, the copy's lag is the newest write's age, which the catch-up
waits to read under a second, so that the slow read's second is a
write's own: until a write is read the lag is the hello's, the image's
1.5 s load, and that alone met the slow read's first look. A copy whose
writes never moved its lag passed every phase -- the hold counts the
quiet from `current`, which a write moves still, and the last phase's
keep-alive sets the lag back. So it did with `Lag::wrote` leaving `read`
as the hello set it (`let _ = at;`, which twelve tests of `Lag` alone
fail), and with the follower never calling it
(`Follower::took_writes`), which no other test in `replication::` sees
(60 of 60 passed): in Docker as above, unslowed, the socket test passed
each 2 of 2 without the wait, the slow read's first look reading 1 504
to 1 511 ms, and fails each 2 of 2 with it, at the catch-up's bound, the
copy at its primary's place and its lag 1 501 to 1 513 ms. The wait asks
for one write read within a second of its append once the copy holds its
primary's place, which a disk stalling fsyncs for seconds now and then
gives within its bound: the lag read there 0 to 7 ms unslowed (10 of 10
passed, 6 to 7 s a run), 197 to 894 ms with each write held 0 to 900 ms
before its fsync (10 of 10, 11 to 15 s), 631 to 930 ms with 0 to 2 000
ms (5 of 5, 20 to 30 s), and 0 to 15 ms with one write in ten held 4 s
(10 of 10, 8 to 29 s, the hold 4.0 to 22.3 s); `replication::` passed 10
of 10 unslowed, 6 to 7 s a run.

The deploy kit alerts on both figures, `FennecReplicaLagging`
(`fennec_replica_lag_seconds`, a standby router or a file's replica) and
`FennecTenantCopiesLagging` (`fennec_copies_lag_seconds`), each past 5 s
for two minutes -- longer than a compaction's stall that clears, as P6's
20 s did -- held by promtool's tests (`deploy/alerts/fennecdb.rules.test.yml`:
9.5 s for two minutes with 0 writes behind fires, 8 s a minute at a time
and 0.2 s do not) and by fennec-shard's `tests/datadog.rs`, which asks that
an alert reads each.

A promotion's answer (`Heard`) and the router's failover line judge a
copy by `connected`, `behind` and `last_contact_ms`, and say nothing of
`lag_ms`. A failover picks no copy by them -- its target is the node's
standby or the tenant's own replica, fixed by placement -- so the lag
changes no choice, and they are left as they are. What they cannot say:
a copy connected, 0 behind and heard from within two keep-alives may
still have had writes waiting in the sockets, which the promotion's halt
leaves unread, and the router's line then says nothing was lost. Adding
`lag_ms` to both is a field more on the answer, which only grows.

Rejected: buffers bounded with `SO_SNDBUF` and `SO_RCVBUF` on the stream
and the follower's dial, so a primary's `sent` stays near what its copy
read and a lagging stream falls behind its disk, where its keep-alives
count it. A buffer hides the lag as long as the lag takes to fill it, its
bytes over the rate the backlog grows, longer the slower that is: P6's
grew some 70 KB/s (900 writes of a kilobyte in 14 s), so to show it
within 2 s the two buffers had to hold some 128 KiB together, which holds
one stream across a 100 ms link to 1.3 MiB/s -- a read replica in
another region below a vector load's rate; and std sets neither, each platform's
`setsockopt` by hand. An acknowledgement: a copy sends none -- the stream
is a `GET`'s answer, the copy silent after its request -- so one is a
protocol change: the primary reading its stream's socket, over TLS
through the session it writes, and a new copy, which upgrades first,
filling the socket of a 0.2.0 primary that never reads it; and it tells
the primary, not the copy whose reads wait. `behind` estimated from the
lag, its rate times the time: `behind` counts writes the primary said it
had, a frozen figure's meaning, where the lag is a figure of its own.

### An image sent as it is read

**An image goes out as a pin takes it, and is written as it is read**
(`Database::pin_image`, `PinnedImage`, `replication::image_message`). A
replica's first follow, one past the feed's buffer, a backup (`fennec
backup`, the stream's `archive=1`), an archiver's image and a node's archive
stream's (`node_stream.rs`) and a move's image (`GET
/_admin/tenants/<t>/file`, `admin::export`) are each the database's image,
and every release from 0.1.5, replication's first, to 0.2.0 built it whole
in the primary's heap under the read lock (`snapshot()`) and wrote it as one
message: a second copy of every live document beside the database, three
for a follower that reads no sums (`plain_unless` copied it again, and
`plain_records` once more inside it). The soak harness found it (P6, round
6): 250 000 records, 259 MB, under a container of 256 MiB, the primary was
killed out of memory 0.7 s after its replica began to follow, twice of two.

Under the read lock `pin_image` runs the image's own writer
(`Database::snapshot_into`) into a `PinnedImage`, which copies every byte
but a collection's documents -- the counter, the history, the schemas,
each collection's index of its frames (a few bytes a row), its graphs, the
statements and their marks -- and takes each collection's documents as
`Store::pinned` takes a pinned read's: the id index copied, 12 bytes a row,
the mapped file and the segments shared. Its length is known then, so the
message's head says it; `PinnedImage::write_to` writes it with no lock
held, each collection's live records read from its pinned store a document
at a time (`Store::write_live`, the walk by id a snapshot's records take
too: a compact past the page cache reads its file in turn through
`Store::compact_live`, which this never calls --
[storage.md](storage.md#reading-the-file-in-turn)), into the
connection's buffer. A record's sum is made as it is written out
(`Framing::Later`: `Summed` marks where a record begins and where its sum
goes, and the writer carries the sum over the bytes between): summed as
taken, every document would be read under the lock. A follower that reads
no sums is sent the image taken plain (`Framing::Plain`: each record's head
framed with its body's length, no claim, no sum -- what `plain_image` makes
of a snapshot), its history record written through `put_record` natively so
that it is framed as the rest are; the browser module writes it as it did.
Nothing a write changes in place is held: an append to the open segment
copies it first (8 MB at most, once an image), and a handover or a compact
lets go of its own hold only, the mapping keeping the file it renamed over;
on Windows a cut of a torn tail at an open waits for the image's view to go,
as for a pinned read's (`cut_refused` names both). A move's image is the
tenant's as it is frozen; an image a node's stream holds until the tenant's
disk covers it (`Pending`) holds the pin, never a copy.

**An image is held to a pace while it goes out** (`replication::Pace`): its
time is `SILENCE` (10 s) and a second more for every 64 KiB its receiver
took (`IMAGE_RATE`), and past it the server ends the stream, its log
saying so (`the image to <peer> ended, <n> of its bytes taken in <s> s: a
server ends an image taken slower than 64 KiB a second`); the receiver,
which reads the same pace, gives its cut the same words
(`taken_of`: `an image cut short of its <len> bytes, <got> taken in <s>
s: ...`, which a replica logs and `fennec backup` and an archiver say). A
pin holds the image until it is out -- each collection's id index, 12
bytes a row, up to 8 MB of the open segment copied, and the disk of the
file a compact renamed over since -- and the socket's write timeout
(`SILENCE`, each write) bounds only a receiver that takes nothing: one
taking a few bytes inside each held the pin for as long as it liked. The
pace is looked at in the writer under the stream's buffer
(`replication::Sending`, node_stream's `Out`), before each write of the
socket, where a slow receiver's write blocks: looked at above the buffer,
a write filling it waited for the receiver to take a mebibyte between two
looks. One clock read a socket write -- a mebibyte, or what the socket
took -- costs nothing beside the write. A minimum rate rather than a deadline for
the whole image, a constant rather than a flag: a receiver keeping it is
never cut however large the image, as a request keeping `conn::MIN_RATE`
is never cut; 64 KiB a second (512 kbit/s) is far below whatever can keep
a copy -- a replica, a backup, an archiver, a move's target, each writing
a disk; a 254 MB image went out in 40 ms on loopback and is taken in under
a second -- and holds a 1 GiB image, a node's largest, to some 4.6 hours,
254 MB to 66 minutes. Nearer a working link's rate, a slow replica's image
would be ended for good, sent and pinned again at every try, which costs
the primary more than one slow send; the server's timeouts
(`--write-timeout`, `--header-timeout`) are a request's and an answer's,
and a flag for this one would be a knob nobody can set better than the
floor. The pace counts what the socket accepted, so what the kernel's
buffers hold at the start is credited as taken, and the receiver is cut
that much later: 3.1 MB on a container's loopback (Linux, 3 CPUs), where
the test's sender ended its image 1.75 s in (its 1 s and 3.1 MB at 4 MiB a
second) and the receiver, reading 512 KiB a second, met the cut 8 s in,
4.2 MB of 16.2 taken. `message_peak`'s
`an_image_taken_slower_than_its_pace_is_ended_and_said_so` holds a pace of
1 s and 4 MiB a second (`set_image_pace`) to an image of 16 MB: taken as
fast as the socket goes it is whole, and a receiver reading 512 KiB a
second is cut, in those words; with the pace taken out (`Pace::kept`
always true) that receiver took the image whole, which fails it.

The bytes are the snapshot's at the image's change, to the last one:
fennec-core's `pinned::a_pinned_image_is_the_snapshot_at_its_pin` holds
`pin_image` to `snapshot()` and `plain_image(snapshot())`, over a database
with every index kind, a graph with tombstones, a field added, a named and a
scheduled statement and a history, its documents in the mapped file and in
memory, written out after deletes, updates, a field added, a statement
defined, a handover and a compact beside it, a few bytes a write and whole.
The follow's numbering and durability are as they were: the image is taken
where `snapshot()` was, at the change judged under the same read lock, and
sent once the feed is durable to it. What it holds is a constant beside 16
bytes a row: `message_peak`'s
`a_primary_sends_an_image_holding_a_constant_however_large_the_database`
counts every thread of the process while an in-process primary sends a
replica its first image -- 1.29 MB at the most for 8 000 rows of a kilobyte
(an image of 8.1 MB), 1.70 for 32 000 (32.5 MB), plain alike, the
connection's 1 MiB buffer among it -- and failed on main's path (12.4 MB
for the first, past its 3 MiB). Over 250 000 rows of a kilobyte, a file of
253 MB and an image of 254 (macOS arm64, release, three rounds, a load of
1.6-1.8; the process's instructions retired less an open's): main's way
held the lock 55-56 ms, held 257 MB more than the open and took 426-430 M
instructions; the pin holds the lock 4.7 ms, holds 6.2 MB more -- 12 bytes
a row of id index, 4 of frames' index, the buffer -- and takes 347-348 M,
the whole image written in 40 ms against 55. Plain, main's held the lock
113-199 ms and 764 MB more, 724-766 M instructions; the pin's 4.7 ms, 6.2
MB, 210-211 M (no sum to make). Rejected: an image spilled into a file
beside the database under the lock and sent from there -- a heap of a
constant, but the lock held for a disk write of the image, longer than the
copy it replaces, the image's bytes written and read twice, and a file a
crash leaves to sweep; the image's stretches held as the browser module
holds them (`Kept`) -- a live image is written a document at a time, so a
piece a document, three times the id index; the frames' index made again
from the pin as the image is written, 4 bytes a row fewer held, for a second
walk of the index under the lock to say the record's length.
fennec-server's code grows 9.6 KB for it (macOS arm64, release, its text
against main's): the pin and its writer, a move's answer, the node stream's
writer; the export writes through the replication stream's own writer
type, whose code the binary holds already -- through one of its own it was
13.4. The browser module is the same size: every change to the image's
writer is native.

What takes the image takes it as it arrives (next section).

### An image taken as it arrives

**Whatever takes an image writes it to disk as it comes, every record held
to its sum as it streams, and adopts it by a rename** (`replication::take_image`,
`Database::from_side`, `Database::adopt_side`). Until this a replica read
its primary's image whole into memory (`read_kind`), checked it there
(`check_records`), loaded it into a database in memory (`loaded`) and
wrote it over its file under the write lock (`adopt`, the sink's
`rewrite`), every document of it held two and three times; `fennec backup`
read it whole, appended its fork record and, sealed, sealed a second copy;
a move's router read the source's answer whole (`Pool::call`) and sent it
as the target's request body, which the target's connection read whole
(to `--max-import`, 1 GiB) and `Tenants::import` replayed in memory before
its rename; an archiver read a hello's image whole, a node's archiver each
tenant's; and an archive's consolidation read its assembled end whole,
loaded it in memory and took a snapshot of it. So a database larger than
the memory of the machine taking it did not follow, back up, move or
consolidate, whatever the primary held.

Each takes it the one way now, a stream's bytes copied into a file as they
are read and checked as they pass (`take_image`: `fennec_core::engine::check_reader`,
`fennec verify`'s check, a stretch and a record's head held at a time;
a stream cut short is `UnexpectedEof`, a halt or a timeout the reader's
own error, damage refused naming the record):

- **A replica** (`Follower::session`, and the `stream` fuzz target's
  `read_answer` over a copy mapped as a server's) writes it into a file
  beside the copy's, `<file>.taking` (`Sink::image_side`: a name of its
  own, never `.beside`, which a replica's own `compact` may be writing
  meanwhile), made by `fs::SideFile` (`create_private`: owner-only, no
  link followed), with no lock held -- reads and the copy's upkeep go on --
  then the record saying the copy follows the hello's lineage after it, and
  syncs it (`arrived`). The copy is loaded from that file as the copy is
  held (`Database::from_side`): mapped, its documents stay where they lie
  and only what an open of the file builds is in memory, read into memory
  where the copy is (`--no-mmap`), an image cut short of a whole record
  refused; held to the hello's change (`loaded`). Under the write lock the
  sink renames it into the copy's place (`Sink::adopt`, as a `compact`
  beside the database puts its file there: given the file's mode, the sync
  log forgotten, the directory synced) and the stores the load built
  stand, their file the copy's now: nothing written under the lock but the
  rename, and nothing walked. What is renamed in is the file the follower
  wrote, the one those stores map: `adopt_side` holds `.taking` to the
  side file's own handle (`still_named`) before the sink is asked, a file
  put there since refused with the copy as it was and taking writes, and
  the sink renames through a `dup` of that handle, never one it opened by
  the name. Until the review, the sink opened `.taking` again with
  `O_NOFOLLOW`, which refused a link but took a regular file put there and
  renamed it in, the copy's file then another than the one its stores read
  (fennec-core's `tests/side_files.rs`,
  `an_image_is_adopted_only_from_the_file_its_follower_wrote`, which fails
  so). A compact beside the database renames `.beside` through its
  writer's handle the same way. On Windows the rename goes by the name and
  the file is opened again by it after (`fs::windows::swap`), so the name
  is held to the handle first by the file's identity -- its volume's
  serial number and its index there, `GetFileInformationByHandle`'s,
  against the name opened as no link for no access -- in `adopt_side`, in
  the sink's `adopt` and in a rewrite's swap (`still_named`, its Windows
  half), a mismatch failing the sink there as on a Unix; until the image
  review's second round nothing held it there but `<file>.lock`, whose
  holder alone writes `.taking` (`Sink::adopt` let its handle be).
  `tests/side_files.rs`' adoption test runs on Windows CI for a file put at
  the name (a link asks a privilege CI's tests lack). An archive's
  records, a backup and an unseal still rename by the name alone there. A
  copy whose sink has no file -- the fuzzer's, a test's; a
  server's copy is a file's -- takes it in memory, grown as it comes.
- **`fennec backup`** writes it into the backup's side file, its fork
  record after it, sealed a frame at a time where it is sealed
  (`seal::Sealing`: a frame held until the next byte or the end says
  whether it is the last, the frames `seal::seal_whole`'s), into an archive's
  directory as an archiver's image (`Archive::add_image_with`), once its
  history leads there from the archive's end (`Archive::leads`,
  [below](#a-nodes-archive)). Its sums are checked now; read whole, a
  backup of a damaged image was written as it came.
- **An archiver's image**, a hello's (`Archive::hello_with`) and each of a
  node's tenants' (`node_archive`, which passes over what an image refused
  part way left unread before the next message, as it passes over a
  tenant's it does not archive), is written into its file as it comes,
  sealed as it goes (`Archive::put_with`); an image of another history
  (`Took::Diverged`) is not read at all.
- **An archive's end** (`Archive::end_image`, `consolidate`, and the image
  a line sealed before version 3 goes on from) is opened mapped through the
  handle its round's file was assembled with (`fs::mapped`) and its image
  written from a pin as it is read (`PinnedImage::write_to`).
- **A move** relays the image through the router as it comes: the
  source's answer read as a body (`Answer::body_reader`) into the target's
  install on a fresh connection (`Pool::call_streamed`, which a body read
  as it goes cannot be sent again on), asked of the frozen source again
  where the target answered 409. The target reads an install that says its
  length as it comes, before any other route (`admin::import`, past
  `open_refusal` alone of what is above it): into `<file>.importing` beside
  the tenant's, checked as it streams, synced, opened from there mapped to
  check it whole as the node opens its tenants, mapped or not
  (`Tenants::import_from`), then renamed into place under
  the tenant's slot (`still_named` first). One refused
  before its body is read whole ends its connection with the answer; a
  chunked install is still read whole, to `--max-import`. The side file is
  the install's own: before it is made the install claims the name in the
  process (`Tenants::claim_import`) and takes `<file>.lock`, which it holds
  through the take, the check and the rename, the file going before the
  lock does. A second install of the name, a create or a reclaim of it, is
  refused at once, its body unread -- 503 naming its wait, never the 409
  that says a file is there, which a router took for one
  ([tenants.md](tenants.md#an-install-under-way-is-no-file-there)); a
  create claims the name as an install does, in the step that looks for
  another's claim, so it never waits on the lock under the slot -- and
  another process holding the lock refuses the install before its body is
  read. Made before the slot was taken, as round 2
  made it, two installs of one name each made `.importing` anew -- removing
  the other's by its name -- and each removed it as it went: on a Unix
  `still_named` turned that into two refusals, but on Windows, where no
  rename is held to its writer's handle, one could rename the other's
  half-written image into the tenant's place. Made under the slot, as
  before round 2, the slot -- every request for the name -- was held for
  the whole transfer. `tests/tenants.rs`'s
  `an_install_under_way_holds_its_name_and_another_is_refused` holds the
  second install and a create to 503 with the first's image half taken,
  the second's body unread, and the first to land whole; round 2's code
  installed the second and refused the first. On Windows the lock holds
  as on a Unix -- taken before the file is made and let go after its
  rename or its removal, it keeps every other install of the name, in
  this process or another, from writing, removing or renaming `.importing`
  meanwhile -- and the rename is held to the install's handle by the
  file's identity too (`still_named`'s Windows half).

What a crash leaves: before the rename, the copy's file as it was and the
image beside it, whole or not, which the next open never reads and the
next open to write the file removes (`FileSink::create`) -- its owner's,
under `<file>.lock`: a primary's, a copy's, an app's or the shell's, never
a tool that only looks (`open_read_only`), nor a file at the name with a
lock file beside it, held or not ([durability.md](durability.md#files-modes));
after the rename, the image
with the record saying the copy follows, which the next start opens as a
copy of the primary's lineage at the image's change -- the image taken
inside its rename, as before. Until the review only a follower starting
removed `.taking`, and a copy started again as a primary kept a file as
large as the database for good; a crash's `.importing` stayed until an
install of the name came again. A node now removes both as it starts
(`tenants::sweep_left`, from `Tenants::new`), each under its tenant's lock
taken without waiting, so one another process holds the lock of -- its
install under way -- stays; for a tenant whose file is a link, beside the
file it leads to, where its open, its install and its lock put them
(`fs::resolved`), which the sweep, looking in the node's directory alone,
missed until the image review's second round
(`a_node_starts_by_removing_what_was_left_beside_a_linked_tenants_file`,
a Unix's) (fennec-core's `tests/side_files.rs`,
`an_image_a_crash_left_goes_as_the_file_is_opened_to_be_written`, mapped,
in memory and a server's open, a read-only one leaving it; fennec-http's
`tests/tenants.rs`,
`a_node_starts_by_removing_what_its_last_process_left_beside_its_tenants`,
one whose tenant's lock is held kept). A torn image, a refused sum, an
image whose records hold their sums but that does not load, an image at
another change than its hello's: the side file goes as it drops, the copy
and its file as they were, to the byte, nothing beside it
(`tests/images_taken.rs`, `an_image_torn_or_refused_leaves_the_copy_as_it_was`);
a halt as the image has arrived or once it is loaded likewise, over a
copy with a file (`replication::tests::a_halt_as_an_image_arrives_or_is_loaded_takes_none_of_it`,
a unit test: its halt comes at a look only a test build can hold). Each
fails with its guard taken out, which the review round showed by running
it so: the hello's change unchecked in `loaded`, the copy adopted an
image of another change; the load's refusal in `Database::from_side`
swallowed, the change check refused the image in its stead (a load that
fails leaves the change at 0), and with both taken out the image was
renamed in; either halt's look taken out of the session, the image was
renamed in. Round 2's wording said
`tests/images_taken.rs` built every one of these states; it built the
torn and the refused image and the crash's files alone. The
follow's order, numbering and durability are as they were: the image is
adopted under the same write lock, its history followed and the copy's own
feed started on it there, and the times a copy keeps for its writes begin
again with the image, as they did.

What each holds is a constant beside what its own open of the image
builds: `tests/message_peak.rs` counts every thread of the process --
primary and taker -- while 8 000 and 32 000 rows of a kilobyte (images of
8.1 and 32.5 MB) are taken: a replica 4.4 and 4.9 MB, `fennec backup` 4.5
and 4.9 into a file, 7.6 and 8.1 sealed, 4.4 and 4.9 into a directory, an
archive's end 1.4 and 2.5 MB; fennec-shard's `tests/move_peak.rs`, the
router and both nodes in one process, 3.4 and 3.9 MB for the move. The
buffers are most of it: the stream's (1 MiB), the check's (1 MiB and 64
KiB), the side file's writer, the primary's own (1 MiB), a sealed frame and
its seal (2 MiB). On the receivers before this each failed at the first
size: the replica held 19.5 MB, the backup 26.5, the archive's end 32.5,
the move 24.5.

A count is of the blocks made while it runs: each block carries the number
of the count it was made in, and one made before it is neither added nor
taken away as it is let go of. Until 2026-11-25 every block let go of was
taken away, and what an earlier test's server let go of in a later count
lowered its peak by as much -- a stream whose follower had gone holds its
1 MiB writer until its second keep-alive's write fails, 4 s on. On macOS
CI one did as the replica took 8 000 rows, read as 3.4 MB where it holds
4.4, and the replica's growth read as 64.12 bytes a row, past its bound of
64; here a backup's or a replica's did as an archive's end of 8 000 rows
was taken, read as 0.35 MB where it holds 1.4. The growth is 20 bytes a
row, the primary's pin (the id index it copies, 12, and the frames' index
it encodes) as the image streams; the copy's open, its id index of 12 a
row, comes once the check's buffers are let go of. `tests/move_peak.rs`
counted the same way and counts so too, a binary's allocator its own: the
8 000 rows' router and nodes serve on through the 32 000 rows' move, and
what they let go of then lowered its peak. Its runs here met none: the
move's peaks read 3 401 098 and 3 881 433 bytes before, 3 401 121 and
3 881 456 after -- 23 bytes of blocks made before the count, let go of
or moved in it, no longer taken away -- its growth 20.01 bytes a row either way, under its bound
of 96.

A follow of 250 000 rows of a kilobyte, a 253 MB file, timed from the
replica's start to its first image, three rounds each (Linux, aarch64,
musl, release, in a container of 3 CPUs; macOS's loopback, 49.7 days up,
stalled every transfer past 16 KB): round 1's replica took it in 1.31-1.48
s and 0.77-1.00 s of CPU, its resident set peaking at 770 MB, 514 MB of it
anonymous; this one in 0.74-0.88 s and 0.34-0.40 s of CPU, peaking at
9.2-9.8 MB, 4.2-5.3 MB anonymous. The image is written once, into its
file as it comes, and opened there by its offset index, where it was read
whole, checked, loaded, written over the file again and every record's
head walked to point the stores at it.

fennec-server's code grows 30.7 KB for it (macOS arm64, release, its text
against round 1's), `fennec` 13.2 KB: the import read as it comes and
checked beside the tenant's file (`Tenants::import_from`,
`admin::import`, about 6.5 KB), `check_reader` now linked where only the
copy's in-memory check was (4.1 KB), the copy's contents taken by one
path for both adoptions (`take_contents`, `from_side`), the follower's
image path, the streaming sealer, and the readers the check reads through.
The copying reader is one type over a `dyn Read` and a copy with no file
takes its image into a plain `Vec`: a reader type per stream, and a
writer of its own for the in-memory image, were each a reader's or a
writer's every method made again. The browser module is the same size,
none of it reaching wasm32.

Still read whole: a sealed archive's base image as a restore or a
consolidating round assembles its end (`read_whole`, then `open_whole`),
and a segment, 64 MiB at the most, as either reads it; a sealed backup
as `fennec unseal` opens it (`seal::open_whole`); a move across
regions, which the global router relays through the regions' routers as
requests and answers read whole; and an install sent chunked. A node takes
an image of 1 GiB at the most (`max_import`, which no flag sets): a body's
ceiling is judged from its head (the conn rule), whether or not it is read
whole.

### A copy across a compact

**A copy agrees with its primary across a compact because a compact
changes no place** ([storage.md](storage.md#dropped-places)). A compact is
no record: it rewrites the file, marks the feed durable and sends nothing,
so a copy, an archive or a standby holds whatever places it held, and
applies every record after the compact by them. A compact that took a
dropped field's places out -- every release from 0.1.7 to 0.2.0 -- left
each copy reading the collection's later writes one field early. A copy
that compacted itself first -- a server's own compaction runs on a
following database from 0.1.10 -- read them one field late. An archive's restore
from an image before the compact misread them, and so did its images
after. A `--dir` node's standby misread them, and a failover made those
values the tenant's. Kept places, each one's value made a `null`, leave
every copy's documents readable by the primary's places whichever of the
two compacts, and in whatever order.
`tests/replication.rs` holds a copy caught up before its primary's compact,
one behind that catches up across it by the records, one connecting after
it, and one compacting first, each over real replication. `tests/archive.rs`
holds a restore from the image before the compact, its `verify`, and an
image of the archive's own end. fennec-shard's `tests/replicas.rs` holds a
standby and its failover, the promoted copy's file read on its own. The sync
protocol's replicas take rows as values and write them by their own schema
(`fennec_abi::sync`), so no place reaches them; `fennec-abi`'s
`tests/sync.rs` holds one across a drop and a compact on its server.

*A 0.2.0 primary.* Replicas upgrade before primaries, so for as long as a
0.2.0 primary runs, its compact still takes the places out and tells
nobody. A newer copy tells at the primary's next write of that collection:
it reads each write as it was made (`Schema::read_written`), a value at
every place up to the last field and none past it, as every release since
0.1.7 encodes one (`Store::encode_doc` writes a `null` at every dropped
place a field follows), and a write made by other places than the copy
holds -- one value short where the primary took a place out, one over
where the copy did, under a release that compacted it -- is refused by name
before anything reads it: "the primary's writes moved the fields of `x`:
... seed the copy again from its primary". An alter that comes first is
refused alike: it carries the schema after it (record kind 12), whose
dropped places the copy holds to its own, the same or one more for a drop
(`keeps_places`); a `create index` carries the whole schema, held to the
copy's layout as it was. Where no field followed the dropped one, its
place was last in every document, which a write leaves out: the primary's
writes after its compact hold what the copy's would, read alike on both,
and the copy tells at the primary's next alter or `create index` of the
collection instead. A server's follower takes an image of its primary
on a write it cannot apply, and holds what the primary holds from there,
so no value read a field off reaches a copy's file. The check is the end
of the read `apply` makes of every write already, and costs the copy a
comparison a write; a check at the compact itself would need the compact
to say so in the feed, a record kind, which a format change and an older
copy's refusal would bring, for a window 1.0 closes.

*A 0.2.0 copy.* The other way round -- a 1.x primary, a 0.2.0 copy, as a
`--dir` node upgraded first leaves its tenants' standbys on the node not
yet upgraded -- a field dropped on the primary keeps its place, and the
copy's own compact takes it out of the copy's documents: it reads every
later write of the collection a field late, with nothing to check it, and
a failover makes those values the tenant's. The primary cannot tell the
copy's release to refuse the drop: a copy's request names only where it
stands (`since`, `history`, `sums`, `image`, `archive`, `reader`) with its
token, and the hello is the primary's; both are the same in 0.2.0 and 1.x.
The compatibility contract's rule is to drop no field until every node and
every copy runs 1.x, or to run each 0.2.0 copy with `--auto-compact off`
until it does.

An archive does not tell: it keeps the stream's bytes, and a restore is an
image and the writes after it opened (`Archive::restore`, `fs::open`),
which reads a payload by the schema it holds and never refuses one for its
length -- an open reads the documents of an image written before an `add
field`, one value short, as every image has. A restore from an image
taken before a 0.2.0 primary's stripping compact, to a moment after it,
reads the writes after it a field early, as every image the archiver
takes from there does. What an operator does is the compatibility
contract's ([compatibility.md](compatibility.md#a-020-node-and-a-compact)).
`tests/replication.rs`'
`a_copy_of_a_primary_that_took_the_places_out_is_seeded_again_at_its_next_write`
holds a follower of a stripped primary seeded again at the write, and
fennec-core's `compact_places::a_copy_refuses_a_write_made_by_other_places_than_it_holds`
both directions.

## A state digest

**A copy's rows can be compared with its primary's, not only its
position** (`engine/digest.rs`, `Database::digest`). A copy is held by
where it stands: its lineage, its change and each record's sum. Two
copies at one change of one lineage that hold different rows -- an
install that reads a byte-perfect image otherwise, an `apply` that lands
a record wrong, a compact that drops a row -- said nothing until a
harness (`make chaos`, the soak) read both. The digest is what a database
holds, summed: for each collection its rows and the wrapping sum of a
64-bit hash of each row's id and document. A sum of per-row hashes does
not depend on the order the rows were written in, and unlike XOR it does
not cancel: two rows hashing alike -- the same document under two ids,
were the id left out -- count twice rather than vanish. It tells a row
missing, written over or there twice; it is no proof against someone
making two copies sum alike on purpose, since the hash is not keyed, but
it tells a copy gone wrong by accident, which is what is asked of it.
`tests/digest.rs` holds rows written in two orders, a replica, a compact,
an image restored and a file opened from it to one digest, and one byte
of one document, a row missing, a row there twice and two documents
swapped between their ids each to another; `a_collections_digest_is_the_sum_of_its_rows`
fails with XOR in place of the sum, the swap with the id left out of the
hash.

**The hash.** `hll::hash`, the HyperLogLog sketches' hash: each 8-byte
word read little-endian, mixed in by MurmurHash3's finalizer, and the
whole avalanched -- `u64` arithmetic alone, so the same value on x86_64,
aarch64 and wasm32, which a sketch already has to be wherever it was
made. The maps' hash is keyed at random natively and a word at a time in
the browser; the sync log's (`synclog::hash`) is behind `std-fs` and
mixes a word by a multiply and a rotate alone. A third would be one more
to keep alike everywhere. `engine::digest::tests::a_rows_hash_is_the_same_everywhere`
pins two rows' hashes. The browser module leaves the digest out: nothing
there asks it, and compiled in it moved no code byte -- 878 103 bytes
either way -- but reordered the module's functions, gzip 364 340 against
364 309 and brotli 301 350 against 301 222, past the 5 bytes of brotli
the budget had left. The answer carries `"version": 1`: a router
compares two nodes' digests across an upgrade, so what is hashed changes
only with that number, and answers of two versions are not compared.

**What is hashed: the document as a write lays it out now**
(`canonical_into`), not the bytes stored. A compact takes a dropped
field's value out of a document -- a `null` at its place where a field
follows, nothing where it was the last ([storage.md](storage.md#dropped-places))
-- and a copy compacts on its own, so one copy holds the value where
another holds a `null` or nothing: one document in two layouts. The walk
reads each field's value as it is stored, a dropped place before it a
`null`, a field the payload ends before -- added after the row was
written -- a `null`, and a dropped place past the last nothing:
`Store::encode_doc` of the document as read, byte for byte, made without
decoding a value. Every value kept is copied as it was written, by a
compact, a replica's `apply` and an image's install alike. The test
compacts a primary after a drop, checks its stored bytes for row 1 now
differ from its replica's, and their digests agree; hashed as stored, it
fails. Schemas, indexes and the graphs are derived or are not rows, and
named statements and the history are not in it.

**Made on demand, not kept at each write.** Two ways were weighed: (A) a
walk of every document when asked, which costs a write nothing, or (B) a
sum kept up to date at every write, each `put` hashing the document it
wrote and taking the old row's hash out. B's cost was measured before A
was built, on gate.rs's `core-put` shape -- `put t {id, n, k}` written
over in a file of 1 000 rows with `k @hash` -- 200 000 puts a run, three
runs each with and without the two hashes a put over a row would make,
instructions retired counted by `/usr/bin/time -l` on Apple Silicon
(macOS 26), the runs of a mode within 0.15% of each other: a put took
11 773 instructions and B added 1 009 to it, 8.6%. A row's hash alone, id
and document laid out, was 401 instructions at a 7-byte document, 481 at
104 bytes, 1 835 at 1 005 and 6 182 at 4 005. The gate fails a workload
at 1%, so B is past its noise many times over; it would also have to
keep each collection's sum in the file or rebuild it at every open, and
an open builds no index ([indexes.md](indexes.md#lazy-indexes)). So A:
the walk, under a pin (`Database::pin_digest`,
[engine.md](engine.md#pinned-reads)), the id indexes copied under the
read lock and every document read with no lock held. 100 000 rows of
560 bytes (`n int, k text, v vector<128>`) in a mapped file took
0.09-0.10 ms to pin and 92-97 ms to walk, three asks, beside other
builds (load 10 on 8 cores); no write path changed, and the gate counts
nothing new.

**Served** at `GET /_digest` on a file's server, under its token, and at
`GET /_admin/tenants/<t>/digest` on a node, under the admin token,
answering `{version, lineage, seq, collections: {<c>: {rows, digest}}}`
(`fennec-http/src/digest.rs`). Not in `/_admin/stats`: that is scraped
often, and the walk reads every document. A replica answers its own, at
its own change. A move compares its two copies with it before its flip
([tenants.md](tenants.md#a-moves-copies-compared)).

**Not in this change.** A replica comparing its digest with its
primary's on a schedule, which came after it ([A replica compares
itself](#a-replica-compares-itself)). And the harnesses -- `make chaos`'s
oracle, the soak -- which read both copies' rows whole and can move to the
route later.

## A replica compares itself

A replica is held by its position alone -- its lineage, its change and
each record's sum -- and two ways leave one at its primary's position
holding other rows: an `apply` that lands a record wrong, and a compaction,
on either side, that drops a row. Neither said anything; an operator
comparing two `/_digest` answers by hand at one change would have found
it. So every `--replica-compare` seconds (default 3600, 0 off) a replica
compares itself with its primary at one change (`fennec-http`'s
`replication/compare.rs`, which `fennec-server` and `fennec-shard` start,
the follower's half in `replication/standing.rs`).

**At one change, the primary's.** The replica asks `GET
/_replication/digest`, which answers `/_digest`'s document -- `{version,
lineage, seq, collections}` -- at the change S the primary stood at. Its
head names S (`Fennec-Seq`, and `Fennec-History`) as soon as the primary
has pinned its copy, before the walk, which reads every document; the body
follows once the walk is done and ends with the connection
(`digest::kept_answer`), and the replica waits for its copy to stand at S
from the head on (`Follower::ask_digest`). Named in the body alone, after
the walk, S was a change a replica whose lag was shorter than the walk had
passed already, and the comparison was skipped -- under a steady trickle
of writes, nearly every one. A replica at `--replica-compare 1` beside a
writer on one connection for 20 s, release builds on Apple Silicon, the
load 1.5-1.9: 100 000 rows of 500 bytes under `--sync always` were
compared 18 times and skipped none with no writes, 12 and 7 at 10 writes a
second, 0 and 18 at 50; a million rows at the default sync, 14 and 0, 2
and 13, 0 and 15. Named in the head, a copy is past S only where a write
after S lands on it before the head reaches it: the same runs compared
18, 18 and 18 times and 15, 12 and 12, skipping none, every one equal.
The replica is pinned at exactly S by its follower: the follower is its only
writer (a replica sweeps nothing and runs no schedule), so between two of
its primary's records nothing else moves it. A comparison waiting for S
is an atomic the follower loads once a message (`Standing::at`, 0 where
none waits); where one waits, the message's records are walked to the one
that ends at S (`engine::records_through`, counting each record's writes
as `writes_in` does, through `writes_of`: a third caller of `writes_in`
had LTO stop inlining it into `Feed::push`), those up to it landed, the
copy pinned (`pin_digest`, under the write lock the follower holds), and
the rest landed. A copy standing at S as the head comes is pinned at
once under the read lock; one standing past S, or landing past it inside
a record, is passed over (`Stood::Past`), counted as skipped, and asked
again a period later; one that does not reach S within the period, or
five minutes, is skipped too, so a node's round is not held up by one
copy behind. Once the copy is pinned or passed over the follower looks
no more (`Standing::at` back to 0), though the primary's body may be
seconds away. The pin is walked on the comparison's own thread with no
lock held, the follower applying on.

**What is compared.** The answer's `version` against this build's (a
router's rule: no two answers of different versions), its lineage against
the copy's at the pin, then each collection's rows and sum. A difference
is an error line -- the change, both copies' rows and the wrapping sum of
their collections' digests, and each collection that differs with its
rows and digest on each side, 20 at most named -- counted
(`fennec_replica_comparisons_mismatched_total`, and in
`fennec_replica_comparisons_total`) and kept as the last comparison in
`/_replication/status` (`"compared": {seq, at_ms, result}`). Nothing is
repaired: what re-seeds a copy -- its file moved aside, an image taken at
its next start -- loses what the copy held, which an operator decides.

**On the primary, one walk at a time.** `Replication` keeps the last
digest a replica's ask made by (history, change, compacts since the open)
and the lock one walk holds (`digest::Kept`). A compact moves no change,
and one that dropped a row is one of the two things the comparison is
there to find: kept by history and change alone, a quiet primary answered
what it held before the compact until its next write. Replicas asking at
a quiet change cost it one walk; asking at many, one after another, never
one each at once. The first look is under the read lock alone, the second
under the walk's lock, so the ones that waited take what the walk made.

**Which token.** The replica holds the replication token, which reads
every row through the stream already, so `/_replication/digest` takes it
and learns nothing new. Not `/_digest` taking it beside `--http-token`, as
first planned: a 0.2.0 primary answers that path 401 wherever it has an
`--http-token` -- the token is asked before the route -- which a replica
cannot tell from a wrong token, and a tenant's `/t/<t>/_digest` would have
needed the node to ask the replication token on a second path. Under
`/_replication` a tenant's path asks that token already (`route_tenant`),
the route lands in `replication::answer` beside the status, and 0.2.0
answers it `404 {"error": "path `/_replication/digest`"}`, on a file and a
tenant alike (its tenant's path stripped). A replica that meets that body
-- told by it, as a router tells a 0.2.0 node by its admin's 404 -- says
so once and asks no more until it restarts; it follows on. Any other 404
-- a standby node asked for a tenant its primary does not hold yet -- is
said and asked again a period on: taken for an older primary, that copy
was compared no more until its node restarted, though its primary came to
hold the tenant a second later.

**A node's copies.** A `--dir` node's tenants follow through the same
`Follower`, so they are compared too: one thread a node, each open copy
in turn a round (`Tenants::followers`), a line naming its tenant, its
last comparison in `/t/<t>/_replication/status`, and the counts summed as
`fennec_copies_comparisons_*` -- a tenant's follower is let go as it
closes, so per-copy counters would run backwards. Left: an app's replica
(`fennec_abi::sync`, the browser), out of scope, and a region's router's
copy of the global directory (below).

**A router's directory.** A standby router (`fennec-shard --replica-of`)
follows its primary's directory file through the same `Follower`, and a
failover -- the standby promoted -- routes every tenant by that file, so
it is compared as a file's replica is: the same `--replica-compare`
(default 3600, 0 off), the same `fennec_replica_comparisons_*` in the
router's `/_metrics` beside its directory's other `fennec_replica_*`, the
same `"compared"` in its `/_replication/status`, the same error line, and
the same once-told 404 from a 0.2.0 primary router, whose `/_replication`
goes through the one `replication::handle` a file's does. #830 left it
out: its comparison lived in `fennec-server`'s crate, which the router
does not link. It moved into `fennec-http` (`replication::compare`), which
both binaries link, and both start one copy's comparisons through the one
`compare::start_one`; a copy in `fennec-shard` would have been the same
steps twice, to drift apart.

What it holds for a router is its file: every row of every collection
the directory holds, at one change, the same as the primary's. The
digest walks a file's collections by name (`Database::digest`), so one
the directory gains is compared with no list to add it to. Today they
are `nodes`, `tenants`, `pairs`, `replicas`, `quotas`, `regions`,
`scope`, `readers`, `traces`, `lineages`, `leasing`, `leftovers` and
`files`, which a router's open makes, and `hook_sets`, which a tenant's
first webhook set makes; a test holds this list to the collections a
directory makes
(`the_design_names_every_collection_a_directory_compares`). Five of them
the router reads where asked and never maps -- `traces`, `leasing`,
`leftovers`, `files` and `hook_sets` -- so for those the file is all
there is. It does not hold what the standby derives from the others and
keeps in memory alone: its maps, by which it forwards each request, brought up
from the change ring a change at a time (`Directory::catch_up`) or read
again whole (`reload`) as the file moves; and what no file holds -- its
pooled connections, its read replicas' health, a lease's clock, which a
promoted standby starts from the `leasing` record (`Leases::inherited`).
A map that drifted from a file that is right compares equal. That half is
held by the maps' own test -- every change a ring can carry, caught up
and read again, the two compared (`catching_up_gives_the_maps_a_reading_gives`)
-- and by a restart, which reads them whole. Comparing the maps as well
was not taken: it would read them again from the pin at each comparison,
as a reload does (38 ms at 100 000 tenants,
[tenants.md](tenants.md#scaling-out-by-tenant)), and set them beside maps
the follower has moved past the pin meanwhile. A difference found is
re-seeded as any copy is: the standby stopped, its directory file moved
aside, started again, and sent an image. Left: a region's router's copy of the global directory
(`--global-directory`), followed by a `Follower` of its own outside the
router's `Replication`, so with no status or counters to show a
comparison in; it is not compared, and the region's own directory, which
its standbys follow, is.

**What it costs** (`fennec-server` release builds on Apple Silicon,
macOS 26, the load 1.5-2.1 on 8 cores throughout; a Python driver over
HTTP, its steps in the pull request). A replica restarted 250 000
records of ten 250-byte documents behind its primary (2.5 million rows,
a 688 MB file, inside a 1 GiB `--replication-buffer`), timed from its
listener to its status reaching the primary's change, ten runs a mode,
alternated: off (`--replica-compare 0`) median 1.399 s, 1.343-1.700; on
(`1`, a comparison waiting from the first second, every run equal at the
primary's change) median 1.407 s, 1.350-1.539. 1 000 000 one-document
records: off 0.449 s (0.434-0.470), on 0.442 s (0.436-0.449); 20 000
records of ten: off 0.175 s, on 0.173 s -- those two caught up before the
first ask, so they hold only the load a message. The walk, `GET
/_replication/digest` after a write, rows of `n int, k text, v
vector<128>` (559 bytes): 100 000 rows (56 MB a copy) 54-77 ms on the
primary and 36-39 ms on the replica, three asks each; 1 500 000 rows
(839 and 845 MB, the most two copies hold in 2 GiB) 531-584 ms and
500-552 ms; an ask the kept digest answers, 0.12-0.20 ms. The server's
text grew 28 480 bytes (arm64 release, symbols compared with the base's
build): the comparison's steps kept out of line, which inlined into its
thread's closure took 7.5 KB more, no sort of the followers or of the
names (5.8 KB), the answer read through the stream's own reader (3.3 KB).
Naming the change before the walk took 3 968 bytes more of text, 4 328
with the unwind tables: the head written as the walk starts, its
`Fennec-Seq` read and the wait begun from it, the body read a buffer at a
time (`read_to_end` through a `Take` was 1.5 KB more).

**What it costs a router** (release builds on the same machine, the load
2.9 with other builds beside it; a Python driver, its steps in the pull
request). A standby router applies its primary's directory through the
file replica's `Follower`, which since #830 loads one atomic a message
where no comparison waits, the router's too: the comparison adds nothing
to a message, and nothing to a request, no route of the router changed. A
standby restarted behind its primary, timed from its spawn to its status
standing at the primary's change, ten runs a mode rotated, every one
streamed (no image): 100 020 directory changes (a read replica's trace
recorded and taken away 50 000 times) off (`--replica-compare 0`) median
79.5 ms, 76.5-116.3; on (`1`) 79.4 ms, 77.1-81.5; the build before this
change 78.5 ms, 76.0-89.8. 10 000 changes (5 000 tenants placed) off 20.8
ms (19.7-23.0), on 20.7 (18.0-22.3), before 20.3 (17.6-22.4). Each caught
up before the first ask at a second: a comparison waiting while the copy
catches up walks its messages to the change named, as a file's replica
does, measured above. `fennec-shard` grew 16 640 bytes of text, 21 417
with its read-only data and unwind tables (arm64, symbols compared with
the base's build): the comparison's steps, the follower's half of it
(`ask_digest`, `stand_at`, `wait_for`, the head's `Fennec-Seq` read on
its own, `Pinned::digest`), which no router called before, and the flag.
The router has no size budget; the bytes are the check of the file a
failover routes every tenant by. `fennec-server` lost 4 288 bytes of
text, 5 784 in all: the drop code the comparison instantiated in its own
crate (`Box<Pinned>`'s, 1 804 bytes, and what it reached) is
fennec-http's now, which the follower already had.

**Weighed and not taken.**

- *The change named in the body, after the walk.* The first build: one
  answer of a known length, written once the walk was done. Its S was
  older than the walk by the time the replica read it, and a replica
  trails its primary by less than a walk -- by its sync interval, 250 ms
  by default, by a round trip under `--sync always` -- so under writes it
  stood past S nearly every time (a million rows taking 10 writes a
  second: 2 comparisons in 15), and nothing said so but a skipped count. A second request to learn S first would need the
  primary to keep a pin between two requests, its walk started by the
  first; a header sent ahead of the body needs neither.

- *A digest note carried in the stream at S.* The primary would write a
  message holding its digest at a change into every replica's stream, and
  each replica compare as it applies past it. The primary would walk on its
  own schedule whether or not a replica listens, a stream message every
  release and every reader of the stream -- an archive, `fennec archive`,
  a 0.2.0 replica, which stops in words on a message it does not know --
  would have to take; and a copy behind its buffer, sent an image, misses
  the note. Asked by the replica, the primary walks only when asked, at
  most once a change, and nothing on the stream changes.
- *A replica that pauses applying while it walks.* The pin is what lets
  the walk run with no lock: 100 000 rows of 560 bytes walk in 36-77 ms,
  an 840 MB copy's in half a second, and a replica paused that long falls
  that far behind -- in `fennec_replica_lag_seconds`, and in what a failover
  promoting it loses. The pin costs the follower a copy of the id indexes,
  12 bytes a row, under the lock it holds anyway.
- *Comparing on every apply.* A digest kept at every write was measured
  for #825 at 8.6% of a put's instructions ([Made on demand](#a-state-digest));
  a replica keeping one at every apply would pay as much on each record it
  lands, and a primary to compare with would have to keep its own. Once a
  period on a pin costs the apply path one atomic load a message.

## A write's time

**A copy keeps the time its primary appended each write at, and an
archive's times run in order.** A primary's feed stamps each record with
its clock as the `Tee` hands it over (`Feed::push`), and its stream sends
the times beside the records (`W`: the first write, a count, a time for
each record, the records). The follower took the times off the stream and
dropped them (`Message::Writes { first, records, .. }`), and applied the
records, which its own sink's `Tee` stamped with the copy's clock as each
landed: a copy's feed timed every write at the moment the copy applied it,
a replication lag after its primary appended it, and so did everything
read from that feed -- a copy of the copy, the copy's `/_changes` (`at`)
and an archive cut from it: a `--dir` node's `archive --tenants` covers
the tenants the node holds as a copy, and `fennec archive` may be pointed
at a replica. A restore to a moment from such an archive left out writes
the primary had appended, and answered, before that moment, where the docs
promise every one. It was found root-causing a failed failover drill, and
was there from the first release with replication: v0.1.5 to v0.2.0.

The follower now hands the times to its feed after `Database::apply`
(`Feed::sent_times`), under the write lock and before its flush, which is
what makes a record it applied durable, so sendable: no record is sent
before its time is its primary's (a debug assertion holds it). The records
the apply landed are the ring's newest, one entry a record -- a block that
spilled and landed (`land`) is sent as the one record it would have been
(`landed_block`) and applied as one. Where the apply says how many landed
(its `Ok(n)`: every record of the message) they are paired from the last
back, which leaves them right where a ring smaller than one message let go
of the first of them as later ones came in (only `--replication-buffer 0`
or `1` can be). An apply refused part way lands a prefix, the records after the
refused one put back and never handed to the sink, and says nothing: its
records are paired from the first on, where the ring still holds the first,
and otherwise -- under `--replication-buffer 0` or `1` alone, the one
place the rule's "nothing is sent with the copy's own clock" does not
reach -- keep the copy's time until the image the follower connects
again for starts the feed over (`Feed::start`), as any image (`force_image`)
does; the writes after an image take their times as any. A copy of a copy
sends its feed's times, its primary's, so a chain carries the first
primary's times to its end; a promoted copy has no follower, and its own
writes take its own clock from the promotion on.

Rejected: handing the times to the feed before the apply, `push` taking
the next one -- right from the first moment, no window to reason about --
since `push` is a primary's write path, and would look at a list there on
every write. Rejected too: counting the message's records' writes to match
them to the ring by number (`writes_in` a record, as `push` counts them),
which also matches a refused apply's prefix whatever the ring let go of: a
third caller of `writes_in` had the release build's LTO stop inlining it
into `Feed::push`, read off the binary -- 358 instructions and a call
where `main` inlines it in 519 -- a call more on every write a primary
makes. As built, `Feed::push` and each of the `Tee`'s sink methods are the
same instructions as on `main`, addresses aside, every `Feed` and `Tee`
function but the new one (`fennec-server` built with `-C strip=none`,
`objdump` of each symbol, macOS arm64). Nothing in the source says LTO
inlines `writes_in` into `push`, so a change near it -- another caller of
`writes_in` above all -- owes the same look: `objdump -d --demangle` of
the perf gate's program (`gate.rs`, release profile, aarch64 musl) built with `RUSTFLAGS="-C strip=none"`, no
call to `writes_in` inside `Feed::push`. The look holds on aarch64 musl,
in the perf gate's release-profile program, where `writes_in` is inlined
into `Feed::push`; the macOS arm64 release `fennec-server` calls it out
of line (`bl ...writes_in`) at `main` already, as #858's review read it,
so the look is made on the gate's target.

*A moment past a gap.* An archive whose archiver stopped, given a backup
since, holds changes in no segment, and the backup's image after them. A
restore to a moment takes the last write archived by then, and the image
instead where one taken by then is past that write and no segment holds a
change between the two (`Archive::walk`): the writes before the gap are the
older database. Answered by the write alone, `fennec restore --to` now went
back to where the archiver stopped, saying so only by its change number
(`a_moment_past_a_gap_is_answered_by_the_image_that_ends_it`). An image of a
change some segment holds decides nothing: it is timed by the machine that
took it, where the write has the primary's time.

*An archive's times run in order.* With a copy's writes carrying its
primary's times, an archive that follows a copy through its promotion is
timed by two clocks, the old primary's to the fork and the copy's after it,
and a copy whose clock is behind sends writes timed before the ones before
them, as a clock set back does on one machine. A restore to a moment stops
at the first write timed after it, a prefix either way, but `prune` and a
restore to a moment before every write kept read the images' times -- a
consolidated image is timed by its last write (`time_of`) -- as in order:
`prune` took the newest image timed by its cutoff for the base and let go
of the images before it, one of which a restore to a moment inside `--keep`
started from, and that restore answered change 8 after the prune against 3
before it (`archive::tests`' `an_archives_times_run_in_order_across_a_clock_behind`).
Now `Archive::take` archives no write at a time before the latest it
archived (`Writer::latest`, read back from the last segment as the archive
is opened to be written, so an archiver started again goes on from it): a
restore to a moment cuts where it cut, the first write past the moment
being the same, and every time an archive holds runs in order. Rejected:
keeping the feed's times in order instead (the latest in `push`), on a
primary's write path, and lost with the process: a copy promoted after a
restart had no time of its primary's to hold to, where an archive keeps its
latest on disk. The image a hello brings is timed by the archiver's clock
as it takes it, and no earlier than the latest write the archive holds
(`Archive::hello`, `Writer::latest`): by that clock alone, behind the
writes', it was dated before writes it follows, and a `prune` whose cutoff
fell between the two took it for the base and let go of the image a
restore inside `--keep` started from, which then found none to start from
(`a_hellos_image_is_not_dated_before_the_writes_the_archive_holds`).
A stored time is so the time the write was appended or, where the clock
stepped back, the latest one stored before it, which `verify` and a
restore report. The cost: a clock that ran ahead by some time holds
pruning back that long, since every later write and image is stored at
that time until real time passes it, and `prune` keeps the images timed
after its cutoff. A copy's `/_changes`
hands over each write's `at` as its feed holds it -- its primary's, then,
promoted, its own, which may be behind -- a reading of a clock, as on a
primary; a consumer orders by `seq`.

`tests/replication.rs`' `a_replica_and_an_archive_of_it_keep_the_times_its_primary_appended_at`
holds a replica back while its primary writes -- a statement's writes and a
block that spilled and landed -- until the clock is past every time the
primary appended them at, then lets it apply them: the replica's
`/_changes`, a replica's of it and a restore to the moment the primary
appended the last of them, from an archive cut from the replica, each
hold the primary's times, again after an image the primary sends it
(buffer 64 KiB), and promoted the replica times its own write by its
clock. On `main` it fails at its first comparison, every time the
replica's. `replication::tests`' `a_followers_feed_holds_the_times_its_primary_sent`
and `a_followers_records_the_ring_kept_take_their_own_times` hold a
whole message, a refused one's prefix and a ring that let go of a
message's first records. The cost: `fennec-server`'s `__text` 1 024 bytes
more (4 819 520 to 4 820 544, 16 bytes on the file; macOS arm64, release);
a copy's apply walks the records it landed in its ring once more, under the
lock it holds anyway, and an archiver compares a time a write.

## A reopened primary's records

**A primary opened again sends a replica behind it the records its file
holds, each with the time kept beside the file, and nothing without one.**
A primary's feed lived in memory: `Feed::start` emptied it at the open,
and `Feed::serves` held only for a replica at the open's change exactly,
so every replica behind at a restart was sent a whole image. A kill leaves
every replica behind: one cut short in its last message ("failed to fill
whole buffer"), and -- what the soak's notes missed -- every one, however
caught up, behind the writes the dead process had appended and not yet
synced, which the open's `sync_existing` makes durable and counts. In the
P6 soak p6f (`--sync always`, the primary killed every 30 minutes) the
replica took a 1.05 GB image after 15 of 15 restarts at 80% of the load
and about 9 of 15 at 50%: 19-20 s with no apply, the replica 10-15 s
behind after it, reads through it 504.

*A stop that rewrote the file.* The records are what the file holds after
its last image, and a primary holding an `@hnsw` graph wrote an image at
every clean stop: its checkpoint rewrote the file. Every replica and
archive behind the stop was then sent a whole image whatever its times, as
one behind a compaction is, where a primary holding no graph sent the
records and a kill, which writes no checkpoint, kept them. Behind the stop
is no rare place: one stopped or cut off first, and under `--sync <ms>`
one connected to the end, which stands at the last sync before the stop
-- the primary stopped as its last write was answered, under the default
250 ms, the copy stood at 21 where the primary stopped at 26, and took an
image. A stop now appends each changed
graph rather than rewrite the file (`Database::keep_graphs`, a server's
and a node's close of a tenant alike; [hnsw.md](hnsw.md#graphs-in-the-tail),
which has the figures), and the records stay: that copy took the five
records, no image. Windows and 32-bit builds keep no times, and send a
copy behind any restart an image, as before. Held by fennec-server's
`replica::a_replica_behind_a_primary_stopped_holding_a_graph_is_sent_its_writes`,
which counts 1 image with the checkpoint back (and 1 where no times are
kept, CI's Windows jobs).

*The records* are the file's, after its image (`engine::tail_find`,
`tail_read`): the walk starts at the image's end, which its counter header
names, and counts each record's writes as the load does (`writes_of`,
`writes_in`'s count of one record), a land and the spills it names joined into the one block record the feed
held (`landed_block`), the history, a graph and a close's mark passed
over, a kind it does not know ending the walk. Only records on disk are
read (`Feed::durable`; at an open, the open's change), only for a place
before the feed's last start (`Notes::started`) -- the writes of the process
before, which the ring never held -- and only where the history continues,
which `stream` judges first as before. A place inside a record (a block's)
is no replica's; `/_changes` reads from the record holding the write after
its cursor, as from the ring. The file is mapped to be read with no lock
held (`fs::map_to_read`), as long as it is at the look, by `FileTail`, per
stream; the walk to the place is the only cost a reader pays more than the
ring's -- 0.19-0.20 s through a 766 MB file of 3.6 million records after
its image, wherever the place, the times read back in under half a
millisecond and 200 000 records (42 MB) then read in 11 ms (macOS arm64,
the file's pages cached) -- and a stream pays it once. A page of
`/_changes` behind the ring walks from the nearest place a reader reached
before it (`Notes::places`: the last eight, of the feed's epoch and file,
each held to the 8 bytes before it, cleared as the feed starts or its file
is replaced, and one a read begun before that reached never kept,
`Notes::file`), so a consumer paging on walks its page alone and one asking
an old cursor again walks nothing more; a cursor before every place kept
walks from the image's end, as the first page did. Each page found its
place by that walk, 0.19-0.20 s of a core for a 766 MB file however short
the page, in the first build; the times are read back to the cursor at
each page as before, the entries from the newest to it.

*The times* are the honest part. Every `W` carries a time for each
record, and a copy keeps it as the moment its primary appended the write
([above](#a-writes-time)); the file holds none, and the times the dead
process stamped were in its memory alone -- for the unsynced writes, no
replica was ever sent one. Rejected: the file's modification time, or the
open's, as each record's time -- a bound, exact for the last record alone;
the last 64 MiB of a quiet primary spans hours, and a restore to a moment
inside them left their writes out, the defect a write's time was fixed
for, where a copy's `/_changes` now answers 410 rather than a wrong `at`.
Rejected: a time of 0 or "unknown" on the wire, a change of what `W`'s
time means; and a record kind in the `.fennec` file holding them, which an
older binary refuses. So the times go beside the file, `<file>.times`
(`fennec_core::times`): a head and a ring of entries of 56 bytes, written
in place with `pwrite`, never grown -- `[n][last][ms][epoch][end][tail]
[check]`, the writes after entry `n - 1`'s `last` up to its own appended
at `ms`, consecutive records of one millisecond a note hands over one
entry, a gap (`UNKNOWN`) where no time is known, and where the file's
appends stood as it was noted (*whose times they are*, below). `ms` is the
very stamp `Feed::push` put on the record: the feed hands its records'
times over (`Feed::note`) before each write to the file -- the `Tee`'s
flush, sync, close and drop, a rewrite and an image adopted (`adopt`), and
its write-behind where the file's sink hands back a write to run -- its
entries written before the write it precedes, though another writer's may
write its records first (*written after the lock*, below). A record past
the write buffer, written through as it is appended (`FileSink::append`),
and a handover's (`written_through`), which a follower makes in the middle
of an apply, before its records' times are its primary's, reach the file
before any note: a kill then leaves each a gap. Never in
`Feed::push`, whose code is as it was: a follower's records are noted with the times its primary sent, which
`Feed::sent_times` gives them under the lock that applied them, before any
flush. A slot holds an entry bound by its check to its words, the file's
generation and its epoch; a reader takes only a chain of whole entries
leading back from the newest, so one torn by a power cut ends what is
timed there, and a check of zero is a slot never written, read once:
read again 64 times as one caught half way, the first page of slots lost
to a power cut cost an open's walk of the ring 65 536 times 64 rounds,
most of them after a yield. The ring holds `slots_for(--replication-buffer)` entries,
1 024 to 65 536 -- 3.5 MiB beside a file at the default 64 MiB, made
sparse, a tenant's counted by the blocks it holds (`Tenants::disk`). The
head's hint, where a reader starts its walk to the newest entry, is
written every 64 entries and as the writer goes, so the walk is 63
entries at most where a process was killed.

*Whose times they are.* The head names the database file -- device,
inode and a CRC of up to its first 4 KiB as the file stood when the times
began, as the sync log names its file; a database a server made is its
8-byte signature then, so its head names it by device and inode until the
times begin over beside a longer file -- and a reader takes no time from times beside another
file (`times::is`): a file a compact, a restore or a replica's image put
in the place is another, and its writer starts the times over
(`Feed::replaced`, `Feed::start`). The name is no better than the numbers
the system gives a file, and a device's is its boot's or its mount's
(`times::device`): a device-mapper volume, a second disk found in another
order, a file system that numbers its own -- btrfs, overlayfs, NFS -- may
come up under another number, and under the first again later. The times
then read as another file's and begin over, an image for a replica behind
at that restart, as the sync log refuses its file there; what the open
owes the head it begins them over is below (*settled at the open*). And
each entry names the bytes it was noted after (`times::Mark`): `end`,
where the file's appends ended as it was noted -- every record it times
ends at or before it -- and `tail`, the 8 bytes before that point, the
last record's checksum among them. The
`Tee` follows both as it appends: the file's sink says where its appends
end with no lock (`Sink::appended_end`, `origin + appended`, the disk's
lock being held through every fsync), and the `Tee` loads each record's
last word as it passes (`Tee::mark`, `times::tail_after`), which a sink
keeping no times never does. A reader takes an entry only where the file
holds those 8 bytes there (`Mark::held_by`). A file only grows and a crash
cuts its end, so then the file holds every record the entry times as the
process that noted it appended them, and the entry is their time, whoever
reads it. An entry for writes the file lost does not hold once a record
of other bytes takes their place, whoever wrote it, and times nothing: a
reader passes back over it to the newest entry that holds. The same bytes
there are the open's to settle (*settled at the open*, below).

The first build's entries named their writes' numbers alone, and its
review found two ways a write was sent another's time. A note runs before
the write it precedes, so a kill between them -- a write behind the lock
handed out and never run -- left an entry for a write the file does not
hold; the next process's write under that number, written through as it
was appended (a record of a megabyte or more, `FileSink::append`), and
killed before anything noted it, was read back with the lost write's time,
from `/_changes` and by a replica's stream alike, the cut the first note
of an open made never having run. And an open whose sink keeps no times
removes them, but a release from before them leaves them -- a 32-bit or
a Windows build did too, until its opens removed them by their name
(*what the times cannot settle*, below) -- and its write under a lost
write's number took that write's time.
Each is a test now (`a_write_the_kill_lost_after_its_time_was_noted_lends_it_to_no_other`,
`times_a_writer_keeping_none_left_beside_the_file_time_none_of_its_writes`):
the binding taken away fails the second, and with the cut below taken
away too the first. Rejected: the end and checksum of each record an
entry times, which the feed does not know as it notes -- a record's place
in the file is the file's sink's, a land's record is not the block the
feed holds, a follower's claim is its own, and a history record or a graph
comes between -- where the end of the appends at the note, which every
record noted ends at or before, binds them all. What that gives up: a note
binds each run it hands over to bytes not yet written, so a kill between
a note and its write leaves the note's writes untimed, an image for a
reader behind; they were the buffer's, which the kill lost with them, but
for a record written through or a buffer written out under the lock since
the note before.

*Settled at the open.* An open to write settles the times before the
database serves (`Writer::open`, from `Feed::start`; `times::kept`). It
reads every slot once -- 3.5 MiB at the default -- and keeps the newest
entry that counts, whose writes the file has and whose bytes it holds,
wherever in the ring it lies. It writes a head whose base is that entry
and whose epoch is past every epoch the ring holds, syncs the times, and
only then writes a gap for the writes the file holds past the entry kept.
No entry written after the one kept counts again: one noted for a write a
crash lost, one past a gap a `Writes` never written left, one still on
its way from a writer before in this process -- a tenant closed and
opened again before a durability of the one before had run.

Which entries count is the head's to say, by number and epoch together
(`times::counts`, `times::Lives`). Past its base an entry counts only
where it is of the head's own epoch. At or before the base it counts only
where it is of the epoch of the life its number falls in: the head lists,
for each run of entries an open kept, the last of them and the epoch of
the open they were written under -- 249 lives in its 4 KiB, the oldest
let go of with its entries where an open would make more
(`a_head_lets_go_of_the_oldest_life_it_has_no_room_for`). The head an open
writes takes its lives from the head it found, cut at the entry it keeps
(`Lives::kept`), so it counts nothing that head did not, but entries of
its own epoch, and of those the ring holds none and no writer of the
process has one on its way. So whichever of the two heads a power cut
leaves, over whatever pages of the ring, no entry counts that did not
count before the open, and the open is one `pwrite` and one fsync, the
order of the head's page and the ring's pages on the disk of no account:

- killed before the head's write, nothing has changed;
- killed between the write and the fsync, the page cache holds the new
  head: the next open reads it, moves the epoch on again and syncs;
- the power lost before the fsync returns, the disk holds the head found,
  the new one, or one an open before wrote and died before syncing, and
  each page of the ring as it stood at any moment since the last fsync
  that returned. Under the oldest of those heads the entries for lost
  writes count as they did, under a later one fewer do, and the file
  holds none of their bytes -- nothing is appended before an open's fsync
  returns, so nothing has been since the death that lost them -- and the
  next open cuts them as this one would have;
- once the fsync returns, the disk holds the times as the open read them
  under its head: no head before it and no page as it stood before can
  come back, and what is written from there on is of its epoch.

All four rest on the database's own fsync of its file as its open found
it, before the times are opened (`open_as`'s `sync_existing`, which
`Disk::inherited` has a reason of its own for): the head names the file
by the bytes it began with and each entry by those it was noted after,
and "the next open finds the file as this one did" holds only where no
power cut can take a byte of it. Without it the file could come back
shorter than a head's print, the open after it took the head for another
file's and began over unsynced, and once the bytes were made again the
head before named the file again with a lost write's entry: the crash
model with that fsync taken out gave 3 of 200 000 histories a wrong time,
291 with the base also left where it was where the open keeps an entry
before it (`times::kept`) (`an_open_syncs_its_file_before_it_opens_the_times`, which fails
where the fsync is taken out of `open_as` or moved after the times'
open; `an_open_that_keeps_an_entry_before_its_base_moves_the_base_back`).

The fsync runs at every open of a database beside a head, whether the
open cut an entry or not and whichever file the head names: the head it
found may be one an open before wrote to cut an entry and died before
syncing, the disk still holding the head before, and nothing in the page
cache says which. Where no entry holds -- every one is past the file's
end, the ring is of another size, the head begins as one and cannot be
read, the head names another file -- the times start over under a head of
a new generation, which no entry before is checked under, synced the same
way: the head it replaces, back after a power cut, would count every
entry it did. A head that names another file is no exception, since it
may be this file's: it names a device by its number (*whose times they
are*, above), and a machine that comes up with the device numbered anew,
where the open begins the times over, comes up under the first number
again later. The third review's round left that head unsynced, taking a
head that names another file for none of this one's, and the last check
before the change landed found what it cost (below). So a database's own
open asks of no head which file it names before it syncs its own; where
nothing that begins as a head was there -- a file's own zeros, all the
disk holds of it -- it syncs their directory instead (*a writer's failed
write*, below), so it syncs at every open: once where it makes or keeps
them, and where it cannot make them their directory as it removes them,
found or not, but where no file can have their name. A failed fsync is the
open's error, as a failed write is: the times end, the database's writes
go on, and nothing asks for the fsync again
(`an_open_whose_fsync_fails_opens_no_times`). Times a database's open
could not open, make or settle -- no descriptor, no memory for the
mapping, that fsync failed -- are the ones a process before left, never
settled, so they are removed durably before the database serves, the
directory synced, as an open keeping none removes them, and where they
cannot be, or that sync fails, the open fails naming them, with `cannot
remove <file>.times` or `cannot make the removal of <file>.times durable`
(`times::remove_durably`, from `FileTimes::end`).
Removed and left to the file system, as the third review's round did, a
power cut after the database's first durable write -- the write a kill
lost made again byte for byte -- brought back the head before with the
lost write's entry, which held and gave that write the attempt's time
where the file system's fsync of the database leaves a sibling's unlink
to its next commit (btrfs); and an unlink that failed left them to this
process's own readers (`times_an_open_could_not_open_are_gone_before_it_serves`,
`..._could_not_sync_...`,
`an_open_whose_times_cannot_be_removed_fails_rather_than_serves`).

No fsync of the times runs under the database's lock, and what opens
them says which open it is: `Writer::open` a database's own, which holds
no lock anyone waits on, `Writer::replaced` the one made under the write
lock (`Feed::replaced`, `FileTimes::times_from`). Only that one leaves
the times begun over a head naming another file unsynced, and there the
head is another file's whatever the system numbers: a file renamed into
the database's place -- a compact's, a rewrite's, an image adopted -- has
an inode no head was written beside, in the page cache or on the disk, so
the head the times replace (the file before's, or none) names it under no
number of its device, and back after a power cut it is another file's
still, to an open that then syncs its own. A feed started again under
that lock -- a follower's, at the last write of the image it adopted --
goes on with the writer `replaced` opened (`Writer::again`): it reads no
ring and syncs nothing, where opened anew it found its own head and
synced it with every reader and writer of the database waiting. Two
things could still sync there, and neither was seen: a head that begins
as one and cannot be read, and an inode a file system gave again to the
file renamed in -- a head that names the file is settled as any open
settles it, the fsync the lesser harm.

| What opens the times | Lock held | It runs | Fsyncs of the times |
|---|---|---|---|
| A database's open: a server's, a router's, a tenant's (`open_as`, `Feed::start_opened`) | none of the database's, which nothing shares yet; a tenant's own slot of the registry | `Writer::open`; where it fails, `times::remove_durably` | 1 wherever a head was beside the file, kept or begun over, whichever file it names; the directory's 1 where none was, made there or found holding no head; the directory's 1 more where `Writer::open` failed, their removal's, found or not; 0 where no file can have their name |
| A file put in the database's place: a compact, a rewrite, an image adopted (`Tee::rewrite`, `rewrite_with`, `adopt`, then `Feed::replaced`) | the database's write lock | `Writer::replaced` beside a file no head names | 0, where it makes them too |
| A follower's feed started at its adopted image's last write (`Feed::start`) | the database's write lock | `Writer::again`; `Writer::replaced` where the times had ended and it holds no writer | 0 |

(`times::tests`' `an_open_syncs_its_head_wherever_the_one_before_may_be_its_files`
and `a_writer_started_again_goes_on_and_syncs_nothing`, and
`replication::tests`' `what_settles_the_times_under_the_lock_syncs_none`,
which counts the fsyncs a checkpoint making the times and a feed started
again make, none, the directory's a database's first open makes, and the
one a database's open makes beside a head that names another file.)

The second review found the epoch moved only where the walk cut
something: an entry past a gap -- an earlier note's `Writes` never
written, a later one's written, then a kill that lost their records --
kept its epoch, and the next process's record made byte for byte at its
place (a client's retry, an id given again) took the lost one's time
(`an_entry_past_a_gap_never_survives_the_open`). The epoch is moved past
the epochs the ring holds, not the head's alone: a head a power cut lost
leaves entries of the epoch it named, which the next move would count
again (`an_entry_of_a_head_a_power_cut_lost_counts_no_more`). That
round's open synced its head only where it cut an entry, counted an entry
at or before the base whatever its epoch, zeroing the ones of an epoch
before that a moved base would count, and kept the first entry a walk
back from the newest reached. The third review found three histories of
kills, power cuts and reopens it gave a wrong time in, and the crash
model written after it (below) a fourth:

- An open whose walk back ended at a gap past every entry the file held
  kept none and started the times over, under a head it never synced. A
  power cut brought the head before back with every entry it counted, and
  a lost write made again byte for byte took the lost one's time
  (`times_started_over_beside_their_own_file_lend_no_lost_writes_time`,
  `times_started_over_past_the_hint_lend_no_lost_writes_time`,
  `times_begun_over_where_every_entry_is_a_lost_writes_lend_none_its_time`).
  The same open threw away the times before the gap, which held
  (`a_gap_past_every_entry_kept_loses_no_time_before_it`): the entry kept
  is now the newest that holds wherever it lies.
- A head whose base had moved forward reached the disk before the ring it
  counted. A power cut that kept the head's page and not the ring's left,
  under the new base, an entry an earlier open had cut, in the slot of
  the entry noted for the same writes made again
  (`a_head_on_disk_before_its_ring_counts_no_entry_an_open_cut`,
  `a_head_a_power_cut_kept_alone_counts_no_entry_an_open_cut`).
- A `Writes` of a writer two opens back, written after the second open,
  put its entry where the base had passed its number, over the gap the
  first open wrote, and the entry after it then timed writes that had no
  time (`a_note_of_a_writer_two_opens_before_written_late_times_nothing`).
  Whether a server can do it was looked for and not settled. A `Writes`
  lives in the durability or the write behind it was handed to, run by
  the thread that took it from under the database's lock. A file put in
  the place and a feed started again open no second time beside the same
  file: the first begins a generation the `Writes` still out are not
  of, the second goes on with its writer. That leaves a tenant closed and
  opened twice inside one durability's stall, which a close refuses while
  anything holds the tenant or its database (`Tenants::close_with`,
  `Tenant::db_in_use`) and the next open waits out by `<file>.lock`; a
  thread that let go of the database before running what `flush` handed
  it was not ruled out. The times no longer depend on it.
- An open killed between its head's write and the fsync it owed that head
  left a head in the page cache alone. The next open read it, found
  nothing to cut and synced nothing, and a power cut brought back the
  entry the first had cut
  (`an_open_killed_before_its_heads_fsync_leaves_no_cut_entry_to_count_again`).

The lives close the second and the third, an entry of another epoch
counting nowhere, with no zeroing and no second fsync; the fsync at every
open the first and the fourth.

The last check before the change landed found a fifth, behind the one
case that round's open still synced nothing in: a head that names another
file. `times::is` compares the device's number, and that is one boot's or
one mount's. A write is noted, its entry written, and the machine stops
before its record reaches the file, the entry on the disk -- a clean
reboot writes it back, or the power goes with its page written. The next
boot numbers the device anew: the open reads its own head as another
file's, begins the times over and, as it then stood, synced nothing. The
client's retry of the lost write is appended at the same place byte for
byte and made durable. A second hard stop comes before the kernel has
written the new head back, and the next boot has the first number again:
the head before is on the disk, names the file, and counts the lost
write's entry, which the file now holds the bytes of. The retry went out
with the time of the write the first boot lost
(`times_begun_over_under_another_device_number_lend_no_lost_writes_time`).
Its reviewer stated the premise from the kernel's behavior; its second
reader saw it in Docker Desktop's Linux VM, one file of a container's own
layer (overlayfs) keeping its inode across four stops and starts under
device 62, 64 once another container was started first, and 62 again. So
a database's own open syncs the head it begins the times over wherever a
head was there, and the open made under the database's lock, which may
not, is a call of its own (`Writer::replaced`). The model's machines kept
each device's number, so no history of its million had the step; it has
it now (`Op::Renumber`, one history in six, after half its deaths), and
with the fix taken away its default 5 000 seeds find the history (seed
4 331, shortened to twelve steps: the one above, its first stop a kill
and a clean reboot), held as
`a_device_numbered_anew_and_back_brings_no_head_before_back`.

*What the times cannot settle.* All of that is done by a binary that
knows the file. An open to write whose sink keeps no times -- a server
with no replicas, the shell, an app -- removes them and syncs the
directory once it did (`Sink::keeps_times`, `fs::forget_times_unless_kept`),
so a power cut cannot bring back what it removed, and where it cannot
remove them -- a writer of the file's group in a directory only its owner
may write, a sticky one, a handle on Windows that refuses the delete --
or sync the directory after, it fails, naming them, before it writes:
gone on, as it did until the last review, it reached the limit below as
that release does (`an_open_that_keeps_no_times_and_cannot_remove_them_fails`).
Finding none, it syncs nothing, which an app's every open would pay, so a
kill between an open's unlink and its directory's sync is the one window
left to the file system. A name no file can have is none there, for both
removals, with no sync: `<file>.times` beside a database named in 250 to
255 bytes, or within 6 of `PATH_MAX`, which std reads as `InvalidFilename`
(`ENAMETOOLONG` on Linux and macOS, `ERROR_INVALID_NAME` or
`ERROR_FILENAME_EXCED_RANGE` on Windows; `fs::no_such_name`). The round
that made a failed removal the open's took it for one, and refused every
open to write of such a database, which had opened with no times
(`a_file_whose_name_leaves_no_room_for_its_times_...`, in fennec-core's
`side_files` and fennec-http's `replication::tests`). And `forget_sync_log`,
which whatever renames a file into a database's place from outside runs,
removes them too, not durably: the head's name and the entries' bytes keep
them from another file. Both go by the times' name (`fs::beside`), in
every build of this tree: one that keeps no times at all -- a 32-bit one,
Windows's, where `times.rs` is not built -- removes them at every open to
write, whatever its sink answers (fennec-http's `Tee` says it keeps them
in every build), and an open that only reads removes nothing (`fs::tests`'
`an_open_whose_sink_keeps_no_times_removes_them`: the removal taken out
fails it, and so does a sink never asked where the build keeps times;
that a build keeping none asks no sink is CI's `windows (core)` run of
it). A release from before the times (v0.2.0 and earlier) does neither: it
keeps none and leaves them beside the file. Opened after a kill that lost
writes already noted, it cuts nothing, and what it appends there is in
the file when this binary next opens it. An entry for the lost writes
then holds wherever the file ends, at the place the entry was noted at,
in the 8 bytes it was noted after: where that release made the last
record noted before the kill again byte for byte, at the same place. Such
an entry times whatever lies at its writes' numbers. A record made again
byte for byte is given the time of the earlier attempt at it. A record of
other bytes before the last, as long as the one it took the place of, is
given that lost write's time -- another write's, the one wrong time left,
which a mark of 8 bytes cannot tell from the first. Anything else that
release appends there leaves the entry holding nothing. No open can
settle it: an entry is written ahead of the bytes it times, and the file
with those bytes made again is to the byte the file had the kill come a
moment later. The model met this as the most frequent history it failed
at a6ffcdca. It was first ruled a wrong sentence, not a defect -- the text
had said such an entry "times nothing" once another record took the lost
ones' place, whoever wrote it; the wider form, the record of other bytes
before the last, the model met once the first was built into it, in 2 of
800 000 seeds. The ruling since: against a release from before the times
it stays a limit, documented in this form, and against this tree's own
builds that keep none it is closed in code. Those had left the times as
that release does: the removal named `times.rs`'s path and was compiled
out with it. The remedy is the operator's: after a release from before
the times has written a file, remove `<file>.times` before a later server
opens it
(`what_a_binary_keeping_no_times_makes_again_is_given_the_lost_writes_times`).

*Held by a model.* Three reviews in a row each found a history of kills,
power cuts and reopens nobody had thought of, so a machine makes them
(`times::tests`' `no_history_of_kills_and_power_cuts_gives_a_write_anothers_time`):
seeded histories of a times file and its database file -- notes written
in any order, late or never, kills and power cuts between any two steps
and inside an open, a `Writes` or a writer's drop, the kernel's
write-back, the same writes made again, a file renamed in, a binary that
keeps no times and leaves them, as a release from before them does, a
machine that comes up with the file's device numbered anew -- on a disk
that keeps, at a power cut, any version each page had since the last
fsync. Every `pwrite` and fsync of the times goes
through a seam the model follows (`tests::wrote`, `times::synced`), and
every time a reader is given, after each reopen and wherever one looks,
must be the time noted for the record then in the file; a history
nothing has died in must give every noted write within the ring's reach
its time, and the run prints how many reopens kept their times, so the
property is not held by keeping nothing. The one outcome it lets through
is the limit above, exactly: a write a binary keeping no times made in a
lost one's place, before any open of this one had its head on the disk,
given the time noted for the lost one, and only where the file holds the
mark that note's entry was made at -- counted, and let through no more
once an open of this binary has not kept that entry
(`the_model_takes_the_limit_for_what_it_is_and_no_more`).
At a6ffcdca its default 5 000 seeds found the first three histories above
and 300 000 the fourth; at a87045b1, which the last check read, 1 000 000
seeds held with nothing switched off (975 s on four threads, a debug
build on macOS: 2 594 956 reopens kept their times, 46 472 started over
beside their own file, 251 811 found no head naming it, and the limit was
taken 15 978 times), and 300 000 on Linux (ext4 in Docker: 777 268,
13 917 and 75 480; 4 576) -- in machines that never numbered a device
anew, so with no history the fifth could be in. With that step in one
history of six and the fifth closed, 1 000 000 hold at this head (779 s:
2 519 169 kept, 44 236 started over beside their own file, 329 834 found
no head naming it, the opens under another number among them; the limit
14 932 times), and 300 000 on Linux (293 s: 754 591, 13 256 and 98 818;
4 293).
Its author's run at a6ffcdca, every shape it then knew switched off, was
1 500 000 seeds: 3 840 161 kept, 91 317 started over, 408 888 found no
head; with nothing off 958 of 300 000 failed. What it leaves out: two
threads at once and a reader
beside a writer's `pwrite`, an error of a `pwrite` or an fsync, a ring
of another size at the next open, a torn record at the file's end (the
database's open cuts it first), a page torn within itself, a clock that
goes back, `Writer::again`, and an inode given again: ext4 gives a
closed file's inode to the next file made, so that the second of two
files renamed in can be, by device and inode, the one a head still on
the disk names (its first 4 KiB the same, that head's entries hold
wherever the file has their 8 bytes at their places), and the model
holds the files it replaced open so that none is (`Run::gone`); a file
taken out of its place and put back by hand is the same. Nor, as the last
check found and its text now says: every record is one write of 16 bytes,
so an entry's last write past the database's never decides
(`an_entry_past_the_databases_last_write_is_not_kept_where_its_mark_holds`);
a power cut takes a page's version at one of 12 distances back from its
newest, not any (every version picked alike held 200 000 seeds); after a
history's first death nothing asserts that times are kept, the opens that
kept them printed and asserted in two pinned histories alone; the file
never loses a record it held at an open, as `open_as`'s fsync holds it,
so a base moved back never decides; a replacement is a copy of the same
bytes, where a compact writes others at other places; and a binary
keeping no times only appends, never cutting a torn tail. The removal that
ends the times, a ring of another size, an entry outside its slot and a
base moved back are pinned tests, and the model's own find -- an open
syncing only where it cut an entry, 1 history in 30 000 (seed 17781) and
none of the default 5 000 -- is held by
`an_open_killed_before_its_heads_fsync_leaves_no_cut_entry_to_count_again`.

*Never through a writable mapping.* The first build stored its entries
into a shared writable mapping of its sparse file. A store into a page the
file system cannot allocate -- a full disk -- is a `SIGBUS` (the review
showed it on a 4 MiB tmpfs in Docker; APFS did not signal), the process's
end and on a node every tenant's, where a storage error is to stop writes
and no more: a fresh file's pages are all unallocated after the first
start with replicas, a restore, a change of `--replication-buffer`, a
tenant made again. Entries go in with `pwrite` now (`times::Writes`), and
an error is an error: it ends the times -- the writer dropped, the file
removed as far as it can be, a line in the log (`FileTimes::end`) -- and a
reader behind is sent an image as before; the database's writes go on, a
time not being a write
(`times_that_cannot_be_written_are_removed_and_the_writes_go_on`: an open
that cannot make them, a link at their name, which is removed, and the
writes after it). The removal runs under the notes' lock, or a start or a
replacement between opened new times it then took away, and for an error
of the writer then current alone: one a start or a replacement let go of
is no news of the next (`Feed::write_noted`, `Writes::is_of`). The third
review found the test above cited here for both, and it reaches neither:
it fails the open, after which no note is handed out. A note's `pwrite`
is made to fail now (`Writer::refuse_writes`, the writer's descriptor
swapped for one opened to read alone) in
`a_note_that_cannot_be_written_ends_the_times_of_its_writer_alone`: a
note of a writer a replaced file let go of fails late and the times
opened after it stay, then one of the writer the feed holds fails and
the times end, their file removed, the write going on. The error branch
replaced by `let _ = w.write();` fails it, and so does the `is_of` check
replaced by `n.times.is_some()`; the removal moved out from under the
notes' lock fails nothing, a race no test of one thread reaches.

*A writer's failed write.* That removal syncs nothing: it runs under the
notes' lock, or under the database's where `Writer::again` failed at a
feed's start, and the unlink is the file system's to commit -- a write
made durable after it does not commit it everywhere (btrfs). What ends
is times whose head names this file, `again`'s too, and where a kill
follows, an entry already written for a write whose record it lost. The
next open finds none and makes them, and until the round after the
third review's verifiers it synced nothing there: the write made again
byte for byte and durable, a power cut undid the unlink and the making,
the times came back, and the entry held and gave the retry the lost
attempt's time. So a database's own open syncs their directory where it
finds no head -- none there, made by it, or what an open killed before
that sync left -- before it writes in them, and the next open settles
whatever the disk then holds; its error is the open's, as a failed fsync
of its head is, the times then removed durably or the open failing
(`times_a_writer_ended_are_gone_once_an_open_makes_them_anew`: ended by
a note's failed `pwrite` and by `again`'s, made by the next open or found
as a killed one left them, all four gave the retry the lost write's time
at ec4803bb). Taken out, that test fails, with
`an_open_syncs_its_head_...`, `an_open_whose_fsync_fails_opens_no_times`
and `what_settles_the_times_under_the_lock_syncs_none`; run under the
lock too, `Writer::replaced` making them, the first and the last do;
held to times the open made itself, the test's killed half and
`an_open_syncs_its_head_...` do. An open that cannot make them -- the
create refused: no descriptor, no inode, the directory's leave -- fails
before that sync, and until the last round's reader the removal after it
found none and synced nothing: the retry made durable, a power cut undid
the unlink, and the next open kept the lost write's entry (`Some(110)` at
92d81a97). That removal syncs their directory, found or not, its failure
the open's
(`times_a_writer_ended_are_gone_before_an_open_that_cannot_make_them_serves`).
Left to the file system: an open that
keeps none and finds none syncs nothing (*what they cannot settle*), so
such an end, a kill, the shell making the lost write again and a power
cut bring them back to a later server's open, as a release before the
times does.

*Written after the lock.* A note runs under the database's write lock --
a flush's, a write behind's -- and the first `pwrite` build wrote its
entries there, one call an entry, a millisecond of records each: a
primary under `--sync 250` then wrote 2.9% and 10.4% fewer rows than
main's in two pairs, where the mapping's build had written as main's. A
`pwrite` is a system call where a store was none, and it changes the
file's modification time, which on ext4 (the cell's) takes a handle on the
journal an fsync's commit may hold; under the lock every writer waits
with it. So a note only queues its entries in the writer (`Writer::note`,
no system call, and no allocation for two entries or fewer, a note's under
`--sync always`: the second review found the queue handed out at each
note and made again at the next, an allocation a write under the
database's lock and the ring's), and whoever writes the file after the
lock writes them before that write, a note's run of slots in one `pwrite`
(`Writes::write`): the write behind the lock a `Tee` hands out, or the
durability of a flush. Under the lock only where the file is written
there, rare -- the `Tee` itself (`note_now`: a sync, a rewrite, an image
adopted, a close) -- and where the times begin beside a file put in the
place or go on as a feed starts again (`Feed::replaced`, `Writer::again`),
neither of which syncs them (*settled at the open*, above); the open that
does is a database's own, before anything shares it.

Neither the order of two writers' entries nor that of an entry and its
bytes is held. A durability writes every writer's pending appends, so a
record's bytes may reach the file before its entry, and the durabilities
of two writers run after the lock in either order. Neither matters: a
reader takes an entry only where the file holds its bytes, so one ahead of
them waits for them and the next open cuts one whose bytes a kill lost;
and each entry goes out in one `Writes` alone, never written again with
other words (`Writer::writes`), so whichever lands last the slot holds the
entry, and one never written -- a durability dropped unrun, a panic, an
exit holding the lock -- is a gap. The first `pwrite` build extended the
newest entry in place while its millisecond lasted, handed out or not, so
two notes of one millisecond went out as two copies of one slot; the
second review found the older landing last -- two durabilities run in the
other order, or the newer never run -- left the slot short of the writes
the entry after it starts from, and those writes went out with that
entry's time, an hour later on a quiet primary, which a restore to a
moment between then left out
(`two_notes_of_one_millisecond_written_in_the_other_order`,
`a_notes_writes_never_written_are_a_gap`, and through `Database::flush`
and a reopen, `two_durabilities_of_one_millisecond_run_in_the_other_order`).
Rejected: one drain at a time, a mutex in the notes held through each
`pwrite` writing each slot's newest copy. It orders the copies a process
writes, not those a power cut keeps -- the page holding the next entry
kept, the one holding the extension lost -- and it puts every
durability's times behind one lock, a `pwrite` that waits on the journal
holding them all. What it costs: an entry a note, so under `--sync always`
an entry a write where writes of one millisecond shared one, and the ring
at 65 536 holds a minute of 1 000 writes a second. The order kept, the
times before the file's write, decides only what a kill between them
leaves: an entry whose bytes it lost, which the next open cuts, rather
than a record with no time. A writer that could not open removes the file
as well, and what is left where a removal fails times nothing its file
does not hold. Read through a read-only mapping (`times::Map`), which
allocates nothing. Rejected: `fallocate`, which a copy-on-write file
system does not keep from a full disk.

*A gap falls back to today.* The first record with no time -- a missing
file or a foreign one, a torn entry, an entry the file does not hold, a
write written through or let go of by the ring before it was noted --
ends what is sent from the file there:
a stream looks for the place once (`looked`) and otherwise ends with "fell
behind", its replica connecting again and sent an image; `/_changes`
answers 410; a stream that would have nothing timed to send is never begun
(`file_tail`'s probe), or its replica would ask again for ever.

*A place the ring held and let go of* in normal running takes an image as
before. The same path serves it -- one condition, `cursor < started` -- but
then every replica that outran its primary's buffer would be sent records
from the file rather than an image, the behavior many tests across the
crates hold by a small buffer; left for a change of its own.

*Not reached.* A node's stream of every tenant (`node_stream`) reads the
ring alone, so a node's archive is sent each tenant's image after a node's
restart, as before. Windows and 32-bit builds keep no times: their feeds
read nothing from the file, and an open to write of theirs removes a
times file it finds beside it, as any open whose sink keeps none does
(*what the times cannot settle*, above).

*What it costs.* Opened, a feed's writer reads its times through a
mapping it lets go of once the open is settled, and keeps the file's
descriptor: an open tenant of a node with replication holds one
descriptor more -- four on Linux, with its file, its sync log and its
`<tenant>.fennec.lock`, as `deploy/RUNBOOK.md` counts them for a node's
`LimitNOFILE` -- and no mapping, nothing seeded. A write to the
file -- a flush, a sync, a write behind that writes, never the asks that
write nothing -- takes the ring's lock once more under the database's and
queues an entry a millisecond of the records it hands over (`Feed::note`
hands a run of one millisecond over as one; under `--sync always` an
entry a write), held in its `Writes` with no allocation for two or fewer,
and its writer writes them after the lock in one `pwrite`, where the first
build stored each into the mapping with no system call. An open reads
every slot of the ring once beside times that name its file and, beside
any head, syncs them once, as the database's own open has just synced its
file (`sync_existing`). For a full ring of 65 536 entries, release, the pages
cached, the medians of 21 opens in each of three runs, a6ffcdca's open
(synced only where it cut an entry) beside this one's -- macOS arm64 on
APFS, where Rust's `sync_data` is `F_FULLFSYNC`, and Linux aarch64 in
Docker on ext4, where it is `fdatasync`:

| An open | Fsyncs of the times, a6ffcdca | Now | macOS, a6ffcdca | macOS, now | Linux, a6ffcdca | Linux, now |
|---|---:|---:|---:|---:|---:|---:|
| beside a new file, no times there, or the first after they ended | 0 | 1, the directory's, since the round after the third review's | 0.11-0.17 ms | 4.03-4.99 ms | 24-25 us | 0.37-0.43 ms |
| an empty file there, left by an open killed before that sync | 0 | 1, the directory's | 77-80 us, ec4803bb | 4.02-4.07 ms | 35-40 us, ec4803bb | 0.24-0.42 ms |
| a full ring kept, nothing to cut | 0 | 1 | 1.15-1.20 ms | 4.97-4.98 ms | 1.10 ms | 0.85-0.86 ms |
| a full ring kept, an entry cut | 1 | 1 | 5.97 ms | 5.01-5.96 ms | 1.26-1.27 ms | 0.89 ms |
| begun over beside its own file, no entry held | 0 | 1 | 71-81 us | 5.03-5.80 ms | 20-28 us | 0.74-0.75 ms |
| a database's open beside a head that names another file: one put in the place while it was closed, its own under another device number | 0 | 1, since the last check | not timed: the calls of the row above, less the read of the ring | | | |
| under the database's lock: beside a file renamed in; a writer started again | 0 | 0 | not timed | | | |

Beside them, an fsync of the times with their head's page written took
3.99-4.01 ms on the Mac and 65-88 us on Linux, and the database file's
own fsync 3.98-4.00 ms and 0.34-0.39 ms with a record appended since the
last (2 us and 31-32 us with none). So an open beside its own times pays
one fsync more than a6ffcdca's did where that cut nothing: 3.8 ms on a
Mac, as much again as the open's fsync of the file. On Linux the fsync
is under 0.1 ms and the open with it in is quicker than a6ffcdca's was
(why was not looked for), but for the open that begins over: it reads
the whole ring now, 0.65 ms, where it walked back from the newest entry
alone. The times' own open took 49 us when it walked from the hint and
read no more. The directory's sync of an open that finds no head, the
medians of three runs of 21 against ec4803bb's in turns, the same
machines: 4.03-4.99 ms where that open took 0.10-0.12 ms on the Mac,
0.37-0.43 ms where it took 43-45 us on Linux, a directory's sync alone
3.6-4.3 ms and 0.33-0.55 ms, and the kept open, which runs none, as it
was (4.94-4.97 ms against 4.96-4.98, 0.97-1.05 ms against 0.94-1.00 in
the VM's noise). A database's first open that keeps times pays it, the
first after they ended and the first after a death left them holding
no head; no other open, and nothing a write runs. Counted in a primary under `--sync 250` taking 30 000 writes
a second, a note ran 64 times a second (1 505 of 1 600 for write-behinds,
the rest for flushes), 6.1 ms in all over 25 s with the mapping, 8 ns a
write. Its `pwrite`s, counted at the head (`perf stat` of the primary
under `--sync 250` for 16 s, two runs): 1 155 and 1 412 over 337 414 and
335 466 writes, 0.0034 and 0.0042 a write where main's makes none -- 79
and 96 a second at those runs' 22 986 and 22 928 writes a second, 103 and
126 at 30 000 -- a note's entries in one and, where it carries the hint, a
second (`Writes::write`); under `--sync always` one beside each
durability's fsync. The `Tee` loads each record's last word as it passes,
and the file's sink keeps `origin` in main's 88 bytes, its `marks_past` a
word rather than an `Option`.
Paired with main's (f78c9e8b, the cell below, six pairs a mode on a quiet
machine), the review round's last build (c5d522d1) wrote 3.2% fewer rows
under `--sync 250` (lower in five pairs of six: -3.1, -4.0, -6.3, +0.5,
-2.3, -3.9%) and 1.9% fewer under `--sync always` (four of six: -3.0,
-4.5, +0.4, -2.7, -1.8, +0.6%), p50 168-171 µs against 157-169: a cost
the review round did not get back. Rounds of builds in turns under
`--sync 250`, each against main's in its round, did not find it in the
times' work:

| build | what differs from the review round's | rounds | against main | lower in |
|---|---|---:|---:|---|
| d9ca493e, before the review | entries stored into a mapping, bound to nothing | 8 | -0.4% | 5 of 8 |
| the review round's (f2f65348) | -- | 11 | -2.4% | 11 of 11 |
| its `pwrite`s taken out | no entry written | 7 | -3.0% | 7 of 7 |
| no tail followed, no `origin` | entries bound to nothing | 3 | -4.7% | 3 of 3 |
| printing its objects' places at the open | the prints | 4 | -4.9% | 4 of 4 |
| the same binary told to keep no times | no note, no times file | 4 | -3.3% | 4 of 4 |

Taking out the `pwrite`s, the tail each append follows, or every note
leaves a build where it was or lower, and a build that differs only in
what it prints at the open wrote about 2.5% fewer than the one it was made
from: what moved is the build, not its work -- the feed's size was, the
round before. The places printed at the open: the ring's lock (byte 32 of
its 128-byte line) and the database's (16, the primary; 0, the replica)
are where d9ca493e has them; the file's sink (16 against 32) and the `Tee`
(48 against 80; 32 bytes against 24) are not, allocated in another order
once the file's sink is 8 bytes larger. Not found: which of the build's
places costs it.

*Found since: the file's sink out of its allocator class.* Rounds of
builds in turns under `--sync 250`, each against main's in its round,
put the cost in ba23306b: d9ca493e -1.3% (three rounds, lower in two),
ba23306b -5.9%, f2f65348 -3.1%, 23b9ec2b -2.9% (each lower in three of
three); 23b9ec2b as the primary with main's replica -2.4%, so the
primary's. ba23306b gave the file's sink `origin`, 8 bytes, and the `Tee`
the tail it follows, 8 more. The sink went from 88 bytes to 96, from
musl's 96-byte class to its 112-byte one (a release's static binary
allocates with musl, which puts a block of `n` bytes in the smallest
class of `n + 4` or more). Taken out of
the head one at a time (the feed at 216 bytes, below): neither, -5.0%;
without the tail, the sink still 96, -5.8%; without `origin`, +0.1%;
without both, +0.1% (six rounds). With `origin` kept and `marks_past` a
word rather than an `Option<u64>` (`u64::MAX` for a sink no database
loaded, which no durable point passes), the sink is 88 bytes again:
-0.5%, -2.3% and +2.2% in screens of three, four and six rounds, +0.2% in
all. The same sink aligned to a line of its own, 128 bytes, wrote -2.5%
(six rounds): its class, not a line it shares. Why a long-lived block in
another class costs a write what it does not in its own -- the groups
musl keeps for a class, under the lock every `malloc` takes -- is not
shown. The `futex` calls a write of the primary (`perf stat -p` over 16 s
of the load), 85% of them waking musl's malloc lock from every allocating
call site alike, bisect elsewhere -- main's 33.0 (31.3-36.0, four runs),
ba23306b's 33.8, f2f65348's 37.3, 23b9ec2b's 36.3 -- and do not follow
the rows: a build at main's 34.0 wrote 5.1% fewer. The feed is held in
main's class too: a block of 240 bytes with a `OnceLock<Box<_>>` for
`Feed::file`, the 288-byte class, wrote 1.3% fewer than 232 with one
pointer (`OnceBox`) beside the sink at 88 (four rounds). Rounds of three
move by that much: without the tail and `origin`, the feed at 240 wrote
-1.7%, where the table's row above made -4.7%.
`the_file_sink_keeps_mains_size` (fennec-core, Unix) holds the sink to
main's 88 bytes, `the_times_stay_out_of_the_feed` the feed's block to
its class (Linux).
Measured as the second review's round was -- eight rounds a mode, main's
build and 6be94079's each with and without a no-op line at the top of
`main`, the four in turns -- the two builds' mean against main's two
was -0.19% under `--sync 250` (6be94079 lower in four rounds of eight)
and -1.30% under `--sync always` (lower in seven, where an entry a write
is a `pwrite` beside each fsync), against 23b9ec2b's -2.85% and -1.02%.

*Where the times are kept is part of the cost.* The first build of this
change kept the writer in the ring (`Ring::times`, `noted`, `started`),
and rustc laid its 136 bytes out ahead of the fields every write's
`Feed::push` touches -- the chunks, their sizes, the last write -- which
moved from 8-96 bytes past the ring's lock to 144-232 (Linux aarch64):
a 128-byte cache line or two more (Apple's lines; 64-byte ones, two more)
beside the lock's own. The lock passes from writer to writer with the
database's write lock, and every line it touches with it. Under `--sync 250`, where the
writers queue on that lock, that build's primary wrote about 3% fewer rows
than main's: 40 798-42 292 a second against 42 281-43 363, lower in each
of six pairs by 1.6-5.9%, its p50 157-163 us against 152-156 (Docker,
`--cpus=4`: a primary, a replica following it and 8 writers of 100-byte
rows, 20 s after 5 s of warm-up, each run begun under a 1-minute load of
2.5, main and the change in turns). Under `--sync always`, where they wait
on the disk, it wrote 15 501-20 539 against 15 508-20 335, five pairs none
apart by more than 5%. No count showed the gap: in Docker under `--sync
250`, `perf stat` of the primary counted main's system calls of each kind
a write (one `writev` an answer, 0.002 `write`s, 0.0002 `fdatasync`s,
0.08 `mmap`s and `munmap`s), 0.35-0.40 page faults and 1.6-1.8 context
switches a write against main's alike, the same threads, and 2 bytes a
write more written back, the times' own pages; only the `futex` calls
moved, 27-35 a write whichever binary ran, as the writers met on the lock.
Nor did the work: the write path in process took 622-644 ns a write
against main's 623-678 (one thread, whose lines never leave its core),
and `Feed::push` was main's 521 instructions. So the times live beside
the ring (`Feed::file`, `FileTimes`, taken under the ring's lock, never
before it), the ring is main's, and
`push_stays_within_128_bytes_of_the_ring_lock` holds what a write touches
within 128 bytes of the lock: the writer put back in the ring fails it.
Paired again with main's (Docker, `--cpus=3`, the same cell), that build
read as noise -- 0.8% fewer rows under `--sync 250`, more in three pairs
of six -- but those pairs ran beside an 8-hour soak, which a 1-minute
load below 2 at each pair's start did not keep out. On a quiet machine,
fresh builds of both, it wrote 29 304-29 997 rows a second under `--sync
250` against main's 30 096-30 841: 2.6% fewer on average, lower in each of
six pairs, its p50 165-170 us against 160-164; under `--sync always` 1.0%
fewer, more in two pairs of six.

*Where the allocator puts the feed is part of the cost.* What that build's
writes do beyond main's cost nothing the cell could see: the same binary
keeping times and keeping none (an environment variable read at the open
deciding) wrote 2.0% more with them, more in four rounds of five. Nor was
it the notes' code (that build with `Feed::note` emptied: 1.5% fewer than
main's). Half the gap was the replica's, which runs the same binary in
the same three CPUs (that build's primary with main's replica: 1.3%
fewer), and both hold a feed. The times' state held in it
(`OnceLock<FileTimes>`, 200 bytes) took the feed from main's 208 bytes
to 408 (Linux aarch64), which the allocator placed elsewhere: the ring's
lock at byte 80 of a 128-byte line rather than main's 96, beside other
neighbours, in the primary and the replica alike. Behind a box
(`OnceLock<Box<FileTimes>>`, 16 bytes of the feed) its lock is at byte
32, every field a push touches on that line, and the build wrote as
main's: 0.3% more on average over six rounds, fewer in four by at most
1.8% (rounds of main's, that build boxed, that build with its ring
aligned to a line of its own and main's with eleven allocations of
16-500 bytes made before anything else, in turns, each begun under a
1-minute load below 2).
Placing by hand did worse: the ring aligned to 128 bytes
(`#[repr(align(128))]`, as the metrics' shards are) wrote 3.7% fewer,
lower in each of six rounds; and main's own binary moved by 0.7% with
those allocations, more in five rounds of six. So the times stay behind a
box (`the_times_stay_out_of_the_feed`). Paired with main's on a quiet
machine (fresh builds, the cell above, six pairs a mode), the change
wrote 28 962-30 902 rows a second under `--sync 250` against main's
30 068-30 485: 0.7% fewer on average, more in two pairs of six (from 3.9%
fewer to 2.8% more), its p50 160-172 us against 162-165; under `--sync
always` 19 530-20 165 against 19 528-20 431, 1.0% fewer, more in three
pairs (from 4.4% fewer to 0.5% more). Over every round and pair of this
measuring, twenty of the boxed build's came to 0.1% fewer rows than
main's (lower in eleven, the standard error 0.5%), seventeen of the
build before to 2.4% fewer (lower in sixteen).

A reader past the ring: the file mapped, the
entries back to its place (16 bytes each, at most a megabyte at the
default) and a message's bytes. Opened as a primary, a 766 MB file of
3.6 million records took 0.48-0.51 s against main's 0.83-0.88 s, three
runs each (macOS arm64, its pages cached, the 1-minute load under 3): the
times' own open was 49 us in that build and is 5 ms on a Mac now (above),
so main's longer opens are noise this change
did not make, and the resident set after it 828-874 MB against 826-890,
the file's pages. `fennec-server`'s `__text` is 20 736
bytes more (5 124 564 to 5 145 300, macOS arm64, release with its
symbols); the stripped Linux aarch64 musl binary is the same 7 432 448
bytes, the code inside its pages' padding. The x86_64 musl binary a
release ships, as CI's build job measures it, is 65 536 bytes larger than
main's (8 637 264 to 8 702 800, +0.76%; `tools/size-budgets.json`), 4 096
of them the second review's round: the times' writer and reader, the walk
of a file's tail and the feed's reads from it. As the rule above owes, the
release binary was read again: the walk first counted its writes with
`writes_in`, and that third caller had LTO call it from `Feed::push` (364
instructions and a `bl writes_in`); counting with a function of its own
(`writes_of`), `Feed::push` is main's 521 instructions.

`tests/replication.rs` holds a primary killed with a replica behind it by
25 durable writes and a write appended and never synced
(`a_replica_behind_at_its_primarys_kill_goes_on_by_records`), and one whose
last message a relay cut half way
(`a_replica_whose_message_the_kill_cut_goes_on_by_records`): each goes on
with no image, its rows the primary's, and its `/_changes` -- and the
reopened primary's, read from the file -- hand over the times the killed
primary's feed stamped. `a_replica_behind_what_the_file_holds_as_records_takes_an_image`
holds the fallbacks: a place a compact put in the image, the times file
gone, a write lost to a power cut and another written under its number by
a database that keeps no times, a write past the buffer killed before its
entry; each takes one image. The review's round added
`a_write_the_kill_lost_after_its_time_was_noted_lends_it_to_no_other` and
`times_a_writer_keeping_none_left_beside_the_file_time_none_of_its_writes`
(*whose times they are*, above);
`a_replica_behind_a_compacted_primarys_kill_goes_on_by_records`, whose
replica's place is after a compaction -- `Feed::replaced` taken away, the
times named the file before it and it took an image --
`a_file_put_in_the_place_takes_the_times_beside_it_away`, a backup taken
into the place (`forget_sync_log`'s removal taken away, the file stayed),
and `a_spilled_block_goes_from_a_killed_primarys_file_whole`, a block of
18 MiB that spilled and landed, sent from the file as the one record the
feed held; each of the three fails with its code taken away and passed
with it. `times::tests` hold the entries past a file's end cut at the next
open -- and never timing the writes made under their numbers, cut or not
-- gaps, an entry noted ahead of its bytes, a file renamed into the place,
a torn entry, a file grown past the bytes its head names, and the ring's
wrap; fennec-core's `tests/tail.rs` the walk -- every write found where its
record begins, a land read back as the block it was, and a walk from a
place reading nothing before it. Taking the file away (`file_tail`
answering `None`) fails the first two; serving past a gap (no time asked
for), and an open that leaves the times of a writer keeping none, the
third; a time one off the first two. The second review's round added
`times::tests`' `two_notes_of_one_millisecond_written_in_the_other_order`,
`a_notes_writes_never_written_are_a_gap`,
`an_entry_past_a_gap_never_survives_the_open`,
`an_entry_of_an_epoch_before_among_those_kept_times_nothing`,
`a_note_of_a_writer_before_written_after_the_open_times_nothing` and
`an_entry_of_a_head_a_power_cut_lost_counts_no_more`, and
`replication::tests`' `two_durabilities_of_one_millisecond_run_in_the_other_order`,
`a_place_the_file_does_not_hold_is_passed_over` and
`times_that_cannot_be_written_are_removed_and_the_writes_go_on`; and each
claim of this section's code fails one with the code taken away: an entry
extended once handed out, the first two; an entry of another epoch
counted (`times::counts`, past the base or at or before it), the note of
a writer before and the epoch before among those kept; the epoch
moved past the head's alone, the head a power cut lost; `FileTimes::end`
removing nothing, the times that cannot be written; a place's 8 bytes
unread, the place the file does not hold; a place of a file replaced since
kept, `a_page_from_the_file_leaves_its_end_for_the_next`. The third review
found four claims every test passed with their code taken away, and its
round added a test for three: where the file's sink says its appends end,
which every entry is bound to -- `fs::tests`'
`a_sink_says_where_its_appends_end_after_a_cut_and_a_file_put_in_its_place`,
a mark taken there held by the file after a cut, a rewrite and an image
adopted, and `replication::tests`'
`the_writes_of_an_open_that_cut_a_torn_record_keep_their_times` and
`the_writes_after_a_checkpoint_keep_their_times`, the writes made after
each read back with their times (`origin` not set anew in
`FileSink::cut` fails the first two, in `rewrite_with` the first and the
third); the file's records sent on disk only,
`a_record_in_the_file_no_fsync_covered_is_not_sent_from_it`
(`FileTail::next` reading past the feed's durable write); and a note's
entries written after the lock,
`a_flushs_times_are_written_by_its_durability_after_the_lock` and
`a_write_behinds_times_are_written_as_it_runs_after_the_lock`
(`Feed::write_noted` moved under the lock in `Tee::flush`, and in
`Tee::write_behind`). The fourth, a note's `pwrite` failing, is
`a_note_that_cannot_be_written_ends_the_times_of_its_writer_alone` (*never
through a writable mapping*, above); and the stream's own call
of `FileTail::next` is held through that function alone, no test reading a
stream while the file holds a record past the durable write. The order of
an entry and its bytes holds no claim (*written after the lock*, above),
and no test holds it.

The open's own claims (*settled at the open*, above) are held by
`times::tests`, each fsync and each check failing one with its code taken
away, the rest passing:

| Taken away | Fails |
|---|---|
| the kept open's fsync, or the fsync moved before the head's write | `an_open_killed_before_its_heads_fsync_leaves_no_cut_entry_to_count_again`, the three `times_started_over_...` tests, the model; removed, `an_open_syncs_its_head_wherever_the_one_before_may_be_its_files` too |
| the fsync of times begun over, or that fsync moved before the head's write | `times_begun_over_where_every_entry_is_a_lost_writes_lend_none_its_time`, the model; removed, `an_open_syncs_its_head_...` too; moved, the two tests of a device numbered anew (the row below) too |
| that fsync held to a head that names the file, as the third review's round had it: none where a database's own open begins the times over a head naming another file | `times_begun_over_under_another_device_number_lend_no_lost_writes_time`, `a_device_numbered_anew_and_back_brings_no_head_before_back`, `an_open_syncs_its_head_...`, the model (seed 4 331 of its default 5 000), `replication::tests`' `what_settles_the_times_under_the_lock_syncs_none` |
| `open_as` starting its feed as one under the lock is started (`Feed::start` for `start_opened`) | `what_settles_the_times_under_the_lock_syncs_none` |
| either fsync's error let go by | `an_open_whose_fsync_fails_opens_no_times` |
| the fsync held to a head of this ring's size, or to one this binary reads | `an_open_syncs_its_head_...` |
| the open under the lock (`Writer::replaced`) syncing beside a head that names another file, as a database's own does | `an_open_syncs_its_head_...`, `a_writer_started_again_goes_on_and_syncs_nothing`, `what_settles_the_times_under_the_lock_syncs_none` |
| a replaced file's times opened as a database's own are (`Writer::open` in `Feed::replaced`'s place) | `what_settles_the_times_under_the_lock_syncs_none` |
| a feed started again opening its times anew | `what_settles_the_times_under_the_lock_syncs_none` |
| `Writer::again` syncing, never beginning over, or opening beside another file as a database does | `a_writer_started_again_goes_on_and_syncs_nothing` |
| the model's `Renumber` numbering nothing anew | `a_device_numbered_anew_and_back_brings_no_head_before_back` |
| an entry at or before the base counted whatever its epoch | `a_head_a_power_cut_kept_alone_counts_no_entry_an_open_cut`, `a_note_of_a_writer_two_opens_before_written_late_times_nothing`, `an_entry_of_an_epoch_before_among_those_kept_times_nothing`, the model |
| an entry past the base counted by an epoch before the head's | `a_note_of_a_writer_before_written_after_the_open_times_nothing`, `an_entry_an_open_cut_is_not_the_one_the_next_keeps`, the model |
| the lives not cut at the entry kept | `the_lives_an_open_keeps_end_at_the_entry_it_keeps` |
| the oldest life never let go of | `a_head_lets_go_of_the_oldest_life_it_has_no_room_for` |
| a check of the lives a head is read with: their count, their order, the last the base's, the floor | `a_head_whose_lives_no_writer_leaves_is_none` |
| the epoch moved past the ring's and the head's, not its lives' | `an_open_moves_its_epoch_past_every_life_its_head_names` |
| the epoch moved past the head's alone | `an_entry_of_a_head_a_power_cut_lost_counts_no_more` |
| the entry kept found by a walk back from the newest | `a_gap_past_every_entry_kept_loses_no_time_before_it`, `an_entry_numbered_past_any_writers_reach_is_not_kept` |
| an entry that does not count kept | `an_entry_an_open_cut_is_not_the_one_the_next_keeps` |
| no entry kept where the newest is not held | `entries_past_the_files_end_never_time_the_writes_after_it` |
| an entry numbered 2^62 or past it kept | `an_entry_numbered_past_any_writers_reach_is_not_kept` |
| `write_noted`'s error branch (`let _ = w.write();`), or its `is_of` check (`n.times.is_some()`) | `a_note_that_cannot_be_written_ends_the_times_of_its_writer_alone` |

The removal moved out from under the notes' lock in `write_noted` fails
none: two threads' race, which no test here runs. The fuzzer's `tail` and
`times` targets walk a file's tail, read a times file and settle one as an
open does (`times::settled`), as these do
([conventions.md](conventions.md#fuzzing)).

## A node's archive

**A node's tenants are archived over one stream** (`fennec archive
--tenants`, `fennec_http::node_stream` on the node, `node_archive` the
archiver). A tenant's own stream is a connection and a thread on the node
for as long as it runs, one of `--max-connections`, and holds its tenant
open: archived so, a node of 1 000 tenants of ten rows and one of 64 MB held
1 016 threads, 4 011 descriptors and every tenant open for good, against 15,
27 and the 10 written with no archiver -- and at the default 100 connections
could not be archived at all. `POST /_replication/tenants`, with the
replication token, is one connection and one node thread for every tenant:
its body is where each archive under the root stands (`<tenant> <since>
<history> <image>` a line), the node says hello to each tenant it holds (an
image where the place does not lead to its writes) and `G` to each listed
one it does not, and every message is the tenant stream's led by its name.
It sends a tenant's writes from its feed while it is open, and nothing while
it is closed, whose file does not change. It is a sender on each open
tenant's feed as a replica's stream is -- put there as the tenant opens
where its client stands where the file does (`NodeStreams::attach`), and on
the tenants open as it connects, before it reads which tenants there are
(`begin`: read first, a tenant made between was in neither) -- so a `--sync
always` write waits for it, and `Tenants::close` refuses while a sender has
a write left (`Feed::unsent`), syncing a dirty tenant first: closed, its
feed went with it and the writes came again as an image. One stream for
every tenant holds no tenant up for another: its sender carries a flag
(`Sender::held`, `Listener::hold`) set while the stream does what can block
-- a closed tenant read or opened to be looked at, a tenant's lock waited
for (`Listener::read`: waited for unheld, a tenant write-locked as the
stream came to judge it held another's next durable write 1.014 s), an
image's snapshot and its sending, a socket the archiver reads slower than it
fills (written non-blocking, `Out`, the flag set before a write that would
block) -- and a durable write waits for no sender held so
(`Sender::waited_for`); a stream that starts behind, at an image or on the
tenants open as it connects, is lagging until it catches up, and an image
waits for its tenant's disk among the stream's other work (`Pending`, looked
at again every 50 ms) rather than in `DURABLE_WAIT`'s 30 s. Its feed is
among the stream's while it waits, where a close takes it off
(`NodeStreams::detach`) and an open puts another in its place, `attach`
dropping a feed of an earlier opening, and `send_pending` sends only while
it is still there, taking the tenant again otherwise: an image pending
across a close and an open put the dead feed back once sent, the stream read
nothing from it again and the archive stood still -- the node at 8, it at 5
-- until the archiver connected again. Held up the replica's way, every
tenant's next durable write waited out `SENT_WAIT`, 1.008 s, while the
stream opened another tenant. The syncer of `--sync <ms>` and a close sync
waiting for no stream (`replication::unwaited`), since no client's answer
waits on them: waiting, a pass took 5.06 s over five tenants beside a stream
busy elsewhere, the writes of the pass unsynced meanwhile, and a close held
its slot's lock 1.01 s. So an archive of a node is synchronous only while
the stream keeps up, and under load it is not: a write answered while the
stream is held up or behind is on the node's disk and not yet in the
archive, sent once the stream comes back to its tenant -- at worst inside an
image -- and missing from it if that disk is lost first; a replica's own
stream keeps a write's answer waiting up to a second instead.
`tests/node_archive.rs` holds a tenant's open, a tenant's lock, an image's
disk and a full socket each beside another tenant's writes, and fails with
the flag, the held lock wait, a blocked write's hold or the pending image
taken out (a write beside an archiver that stopped reading waited 1.014 s)
-- the unwaited sync is `replication`'s unit test's to hold
(`the_syncers_durability_waits_for_no_stream`), since beside a stream held
up a sync waits for none either way; it asks `Feed::waited_out`, the durable
writes that waited out a stream, rather than a clock, which a runner slowed
by its neighbours fails. Which tenants have news is told: a feed tells as
its writes reach the disk, it starts over or closes (`Feed::tell_with`, held
strongly: a `Weak`'s upgrade was a compare-and-swap on one count every
tenant's sync shared, 139-141 ns a tell from 16 threads against 0.20-0.24),
and a tenant made, installed, deleted, promoted or made to follow touches
the stream; one released while the stream is busy with it (`Next::Gone`) is
looked at again until it is gone or back -- a tenant made again under the
name, writing nothing, gave no notice more -- and the directory is read
again every 10 s for a file put there by hand. With no stream connected a
sync pays two loads, 13 ns a durable advance either way. A closed tenant's
place is where it closed in this process (`Tenants::closed`) or read from
its file (`Tenants::peek`, `open_read_only`), where opening to look took 6.3
ms a tenant, the open fsyncing the file; a closed tenant the stream is told
of is read again, since a holder of its database may have written it after
the close, and one with a non-empty sync log beside it (Linux, after the
machine went down) is opened, the log holding durable writes the file lacks.
The feed keeps the lineage the database last wrote, read off the history
records `Tee::append` passes, and the stream sends it (`L`) before the
writes after a promotion: a promoted standby's archive goes on with no
image. The archiver keeps `<root>/<tenant>/` as `fennec archive` keeps one,
through the same `archive::Writer` the single archiver now writes with; a
segment file is open only while its tenant writes (a thousand would pass a
macOS shell's 256 descriptors), the `history` file is written only when it
moved (a thousand fsyncs a reconnect otherwise), and `archiving.lock` keeps
a second archiver off the root. A tenant the node says is gone -- deleted,
or moved to a node whose archiver takes it up from its image on the same
history -- keeps its archive, and `presence` notes `gone <ms>`, then `back
<ms>` if it returns: a restore to a moment it was away leaves it out, as one
deleted, where forgetting the time away gave the copy from before it left.
The times are the node's clock, as its own writes' are (a tenant it holds
as a copy has its primary's, [above](#a-writes-time)): `G` carries when this
process deleted the tenant (`Tenants::departed`, the last 65 536, kept only
on a node that replicates its tenants and noted once the file is gone: noted
before it, a removal refused had the archive read the tenant gone and back
62 ms later) or else when the stream saw it go, and `back` is the node's
hello -- stamped as the archiver heard, a moment after a delete still
restored the tenant while the stream was busy or the archiver away. A tenant
deleted and made again while the stream was busy is told gone at the delete
before the new copy's hello (`Session::left`), and a line moved aside for a
copy heard of alone, the archiver away meanwhile, is noted gone by that
hello at the latest; `away_at` reads the last line noted by a moment, a
clock set back leaving the times out of order. An image at or before the
archive's end on a history that does not lead from it
(`archive::Took::Diverged`: restored to an earlier moment, or another tenant
of the name) would have landed among changes of the same numbers --
`File::create` of a segment of the same name wrote one over -- so the single
archiver refuses it and the node's moves the line aside to
`<tenant>.<history>` and begins a new one. Past the archive's end no write
lands among those it holds, and up to 1.0.0-rc.1 any image was taken there as
the archive going on: an archiver given another database's primary, further
on than the archive's end, ended the archive on that database's image, so
that a restore to the end gave the one and to a moment before it the other,
and the archive's own primary was refused from then on. `Took::judge` now
tells a database there by the first id of its lineage, which every fork
keeps (`History::forked`): one that begins elsewhere is `Diverged`, and a
fork of the archive's own goes on from its image -- a replica promoted short
of the archive's last writes, refused as long as it is at or before the
archive's end. A history of no lineage names no database and is taken; where
the archive's own names none, an archive of backups alone, the image it ends
on is asked for its (`Archive::ends_on_image`). A directory's archive, a line
in a bucket and a node's root in either judge by the one function
(`a_hello_is_judged_against_a_place`,
`an_archiver_of_another_database_is_refused_wherever_it_stands`,
`a_line_is_refused_another_databases_primary_wherever_it_stands`).
`restore --tenants` to a time takes, of a tenant's lines, the one that began
last by then
(`node_archive::lines`; `Archive::began`, its oldest image's time, which a
`prune` letting that image go writes into `began` first -- written with the
first image it was an fsync more a tenant of the stream's first pass; sealed,
each image's head says it and `began` is held to that, and `presence` is
sealed, [below](#sealed-archives)), and
refuses a moment `--keep` let go of (`Restoring::LetGo`, exit 1) rather than
pass the tenant over as never archived; `verify` and `prune` run on every
line, and `Archive::verify` names a gap an image alone ends. Each reads the
root by `node_archive::root_lines`, which refuses a directory holding
neither a line nor `archiving.node` (exit 1, as a bucket's prefix with no
root is): an empty one -- a disk not mounted -- was read as a root of no
tenants, and its nightly `verify --tenants` passed for good. A restore that
restored no tenant and passed over one archived only from after its moment
exits 1 too, as one database's restore to such a moment does; a node whose
tenants had all left by then held none, which is what its restore gives back,
and that is 0 (`every_tenant_restores_to_a_moment`). One tenant's
archive that does not read is left for an operator and the rest go on, and
so is a tenant whose stream sends a record that fails its checksum or carries
none after ones that do (`Archive::take`, refused as damage): passed over,
said, until the archiver follows the node again
(`a_record_that_fails_its_checksum_passes_over_its_tenant_alone`). Until
the fourth review of #568 that refusal ended the node's stream, and the next
sent the same record: no tenant of the node was archived. The single archiver
makes its stream again, which a record whole in its primary's file then
passes.
Measured with `make node-archive-bench` (1 000 tenants of ten rows and one
of 64 MB, closed when idle, ten written ten times a second from before the
archiver connected and for 20 s after, under `--sync always`, in turns): the
node held 16 threads, 29 descriptors and the 10 written open, 3.9-6.0% of a
core against 4.7-5.1 with no archiver and 7.0-8.0 a stream each; the
archiver a thread and 21 descriptors against 1 001 threads and 2 021; the
writes while the first images were taken, the 64 MB one among them,
14.5-14.7 ms p50, 32-35 p99 and 43-116 at most, where a stream each held
them 176-600 p99 and up to 1.1 s, main's build alike (86-351, up to 994 ms);
after them 12.4-13.8 p50 against 11.8-12.1 with none (`F_FULLFSYNC`); a new
archive's first images, a tenant at a time, 14.8-15.2 s against 11.2-15.5
for a thousand streams; after a restart 2.2-4.6 MB and no tenant open
against 121-157 MB and every one, all 1 001 said hello to in 0.29-0.33 s.
Under `--sync 250` (`node_archive_passes`: eight tenants written every 5 ms,
eight opened, written and closed in turn, one of 32 MB closed) the syncer's
pass took 52 ms p50 beside the node's stream, 91-168 at most -- the
archiver's fsyncs on the same disk -- against 31-33 with none and 65-86 a
stream each, and a close 4.0 ms p50, 15-33 at most, against 3.8-4.0 and
12-25 with none. With no archiver and with a stream each, every figure
stayed main's in ABBA turns (the pass 31.0-31.4 and 67-73 ms p50 on main, a
close 3.6-3.9) -- the pass every dirty tenant synced in turn, as a node
synced them before [each had a thread of its
own](durability.md#a-nodes-syncs), which the example still times. The pending feed, the lock held up and the departures moved
nothing, four turns a side against the build before them: the writes while
the first images were taken 13.9-15.3 ms p50 and 26.7-32.9 p99 against
13.9-14.9 and 29.5-30.6, the first images 14.8-16.8 s against 15.1-16.8, and
with no archiver 11.5-12.1 ms p50 against main's 12.0-12.1. `make
replica-bench`, four turns a side at a load of 10-15 from other work:
`--sync always` lag 0.10-0.15 ms p50 against 0.10-0.11, catch-up 11 128-13
614 writes/s against 11 384-13 857, a restore to the end 7.87-9.09 s against
8.51-9.05, each pair inside its turns' spread -- a replicated write meets a
byte compared in `Tee::append`, a thread-local in its flush and a flag in
`wait_sent`. A node's request path (`make shard-bench ARGS=latency`, a
tenant's read straight to the node) stayed 21.5 us p50 against main's 21.6,
eight turns a side, with the stream's handler out of line and cold (inlined
into the connection loop, four turns a side read 21.5-22.0 against
15.7-21.5: main ran in a 15-16 us mode three times in twelve, this build
never). Nothing below `fennec-http` changed.

*A backup into an archive is held to where the archive ends.* `fennec backup
<primary> <archive-dir>` added its image unasked up to v0.2.0. Another
database's, behind the archive's end or past it, was then the image the next
restore gave; one of the same database, restored to an earlier moment and
written since, had the writes the archive held after it laid over it by a
restore to the end, a database that never was; `verify` found nothing wrong
in either. `Archive::leads` asks before a byte of the image is read what a
line in a bucket asks (`bucket_line::follow::backup_image`): whether the
primary's history holds the one the archive is on at the lower of their two
changes (`History::continues`). So a nightly backup goes on through every
fork an unclean stop makes, and through the promotion of a replica that held
all the archive does; one promoted short of that is refused, its writes past
the fork being other ones. A change the archive holds already is taken again,
and an archive holding no image takes any. The archive's history is its
`history`'s and, where its last image is past every segment, that image's
own too: a backup writes no `history`, so one an archiver left is behind the
backups added since, and an archive of backups alone has none. It is read
off the image's first bytes (`engine::image_front`: the counter's
head and the history's record, which every image begins with; of a sealed
one the first frame, `seal::open_front`), where the image opened whole for
it was the database in memory, `ends_on_image` below among its readers.
Nothing is cut or removed by the asking, an archiver perhaps writing beside
it (`a_backup_into_an_archive_goes_on_from_its_end`). The refusal says to
make the directory (`mkdir`), since a backup to a name with nothing at it is
a file.

*One database's archive and a node's root are directories apart*, as a
bucket keeps them by its line's kind. An archiver or a backup of one database
into a root -- told by its `archiving.node` or its `archiving.lock` -- is
refused before it asks for anything (`Archive::no_root`): the backup went
into the root itself, where no `--tenants` command read it, while `verify
--tenants` went on saying the root whole. A root is begun in no directory
holding an archive's own files (`node_archive::no_databases`), asked before
the root's lock file is made there, which would have marked that archive a
root; one that holds its node's name or a line already is gone on with,
whatever lies beside them
(`a_directory_is_one_databases_archive_or_a_nodes_root`).

An archive's names are made durable before what stands on them, not each
as it is made (`Archive::sync_dir`, through fennec-core's `fs::sync_dir`):
until its directory is synced a crash can lose a file made or renamed in,
or bring one removed back, in any order on some file systems. A new segment
syncs the directory after its magic and before its first write, so its name
lasts as long as its writes do -- an fsync of the file alone left a segment
written for an hour to a crash -- and the names before it are on disk
first: a segment landed without the image a hello brought began after
changes no segment holds and no image ends, which no restore passes, and a
crash before the sync leaves a segment holding no write, which `position`
removes. `prune` syncs before it lets anything go (the image a restore now
starts from, renamed in by a hello or `consolidate` with no sync of its own,
and `began`) and again between the images and the segments, since an image
brought back with the segments after it gone is one `verify` refuses; a
segment brought back holds writes before the oldest image, which a restore
passes over. A history moved with no image is synced at once, the writes
after it going on in the open segment, and an image taken where the
archive held one is synced before the history naming its lineage: landed
alone, that history had the primary send a fork's writes on after the old
lineage's. A first image is not, since an fsync more a tenant made a node's
first pass 44% longer (`keep_began`): a hello's image whose history a crash
lost is read for it where the history file would refuse the primary
(`ends_on_image`; `an_image_whose_history_a_crash_lost_goes_on` leaves
that state by hand and was refused as another database without it), and a
history without its first image asks for one again. That image is held to
its change first, as `verify` holds every image
(`an_image_of_another_change_than_its_name_is_refused`), and a sibling fork
is taken too: a `lineage` move with nothing written after the image leaves
no write of that fork in the archive to mix with the primary's, the state
a crash before that move's sync leaves anyway, and the fork saying hello
later is refused as any is. A restore, a backup and an unsealed file are
synced into place before they return, and a node's root once as it is
made; a tenant's directory is synced into the root by the first segment
written after it was made, once for every tenant made before that sync
(`archive::Parent`), where each tenant's first segment paid two fsyncs on
the one stream thread, the root's beside its own. A round's
`consolidating-<end>.fennec`, the side files and a line moved aside are
not synced, each harmless
brought back or lost, or moved again by the next hello. A directory sync
that fails is known to be retried, as a segment's failed fsync already is:
it fails the step it stands before, and `follow` (`Archive::follow`,
`NodeArchive::follow`, a tenant's hello as the node's stream) connects
again and syncs again from where `position` finds the archive, never going
on past it. The database file stops writes on a failed fsync instead
(`Database::fail`), since a file system may drop what a failed fsync left
and report a retry durable; an archive goes on, and a name a crash then
loses is for `verify` to find. A 1 GiB flat-out `take` of 1 KB records, 17
segments, four turns a side: the sync took 4.75-5.23 ms a segment
(`F_FULLFSYNC`) against
260-290 ms writing one, and the runs 4.40-4.89 s against 4.41-4.82 without
it; a feed pays it each 64 MB or each image taken (`--image-every`, an hour
unless given). On a node (`make node-archive-bench`, its defaults, three
turns a side against main, macOS): every tenant's first image took
14.1-14.8 s against 15.3-15.8, the writes as they were taken 13.9-14.6 ms
at p50 against 14.6-15.3, a reconnect 0.15-0.48 s against 0.13-0.35, the
syncer's passes 46.4-52.6 ms at p50 against 47.4-49.4 and a close 4.0 ms
both, each within the other's spread. With the root synced a tenant, before
`Parent`, the passes were 50.6-53.0 ms against 46.4-49.2 and a reconnect
0.21-0.35 s against 0.12-0.13; traced, the archiver synced nothing in a
reconnect, and in the passes only at each tenant's first segment, sixteen
in their first 0.2 s, so both were noise or that start alone.

## The server archives itself

**The server archives itself over a socket pair, the stream a replica
gets** (`fennec-server --archive-to <dir>`, `fennec_server::archive_self`).
An archive was a second process, `fennec archive`, following the server
over HTTP: a replication token both sides hold, a listener it can reach --
not so behind `--tls-cert` with a public name --, one of
`--max-connections`, and a second machine or container to run in, which
Heroku, App Runner and App Platform do not give. The server runs the
archiver's own code instead, on a thread of its own, `fennec-archive`.

*The stream.* `replication::serve_self` is `stream`'s body (`send`),
entered with no request, token or listener: marked an archiver's (no
promotion takes a write from it, so no hook's answer waits for it,
`Feed::standby_sent`) and read with sums, as `fennec archive` asks. It is
never listed among the replicas `/_replication/status` and `fennec_replicas`
count, and never ended by the shutdown's `conn::ending`: `conn::end_all`
sets it before the shutdown's waits run, so a stream that looked at it was
gone before the archive could take the writes the shutdown syncs. Nor is it
a sender a durable write waits for (`Feed::wait_sent`, which waits for a
replica's stream to send a write before the write is answered, `SENT_WAIT`
at most): both ends of its stream are the server's, so a write it was sent
is kept by nothing a crash of the server spares, and the wait bought an
answer nothing. It cost what *What it costs* below measured before the
stream left the senders (`a_durable_write_waits_for_no_stream_of_its_own`,
its mutation `sending_standby` for it too). It runs
over a loopback pair `archive_self::pair` makes: a listener on
`127.0.0.1:0`, a connection to it, and the end it accepts held to the
address that connection was bound to -- a connection another process made
to the port first is closed, never served -- the listener closed as the
pair returns, both ends `TCP_NODELAY`. Without `--archive-to` none of it
exists: the file is opened with no feed unless replicas or `/_changes` ask
for one, as before, no thread, no pair; the write path is the one it was
(`perf_gate.py`, below). Rejected: a sender on the feed in the process with
no socket, a second consumer of `Feed` beside `stream`, whose layout
`push_stays_within_128_bytes_of_the_ring_lock` and
`the_times_stay_out_of_the_feed` hold -- the pair takes the stream whole and
touches neither -- and HTTP to the server's own `/_replication`, which needs
a token the operator sets, a listener the thread can reach and a slot.

*The archive.* `Archive::follow_on` is `follow`'s loop over a function that
opens a `Receiver` -- `Receiver::of_own` reads the pair's end as a
primary's answer, its head and a refusal in its words -- and `follow` is its
caller with `Upstream::open`: `fennec archive` runs the same code, its
files the same, read by the same `fennec restore`, `verify` and `prune`. A
session syncs what it took however it ends -- a stop, a cut, a record
refused -- where it synced only at a stop before; a stop's own cut is said
as nothing (`follow_loop`). A sync of its segment that fails is never tried
again, at a stop or not (`Unsynced`), as the database's own is not
(`Database::fail`): a failed fsync may let go of the pages it was to write
-- Linux marks them clean -- and one after it succeed over their loss, so a
session going on from the file would count as archived writes its disk does
not hold. It is what the session says over whatever ended the stream
(`ended`): `took.and(synced)` said the stream's end instead, and a stop's
then logged `synced` and exited 0 over it
(`a_failed_sync_ends_the_follow_at_a_stop_too`, its two mutations).
`fennec archive` exits 1 on it, where it connected again.

*Images.* `Own` takes images of the live database beside the writes'
stream, each pinned as a replica's is (`Database::pin_image`) and sent on a
pair of its own that asks for the image alone (`Asking::alone`: the stream
returns once the image is out, never a sender a durable write waits for):
the first as the archive begins (the writes' stream asks for it, as
`fennec archive`'s does), then one once the writes' bytes since the last
outweigh it, and one every `--archive-image-every` once a write came after
the last -- 24 h unless given, Litestream's snapshot interval ("Defaults to
`24h`"). Taken by bytes, a restore never replays more writes than an image
holds, and an image costs no more than the writes since the last did. The
bytes have a floor, a mebibyte (`IMAGE_FLOOR`): without it a database of a
few kilobytes taking a write a second was imaged every few seconds, a file,
an fsync and a name each, to spare a replay that costs milliseconds. The
writes' stream is never made again for an image, so an image of the
database's size never holds the writes' segments up:
`an_image_by_bytes_lets_the_writes_go_on` holds an image half taken, its
side file open, while the writes after it are archived. Once it lands, the
segment being written ends at its next write, as after an image
`consolidate` takes (`roll`), so `prune` lets the writes before it go whole;
`--archive-keep` prunes after each image and every ten minutes besides, as
`fennec archive --keep` does after each of its own. An image is named by a
time after every one named in the process before (`Archive::image_time`,
`timed`): the writes' stream's own and one beside it, pinned at one change
within one millisecond, were one side file written by both. A failed image
is tried again a minute on.
On Windows a record renamed into its place from the side file just
written -- an image, `history`, `began` (`renamed`) -- that another handle
refuses, a scanner's or an indexer's opened on it without
`FILE_SHARE_DELETE`, is tried again within the engine's bound, a second
(`fennec_core::fs::rename_tried_again`, as `swap`'s rename is,
[windows.md 7e](windows.md#7-what-else-windows-differs-in)), before the
image fails. `an_image_by_bytes_lets_the_writes_go_on` failed on CI's
`windows (server) arm` job, its image not there within its 20 s wait, and
134 runs on macOS did not reproduce it. What is known: a failed image is
put off the minute (`IMAGE_RETRY`), past every wait of the test, so any
error on the image's path fails it so -- one image stream refused on
purpose gave the same `not within 20s`. What is a hypothesis: that the
error was a rename refused by Defender's or the indexer's handle, which
the engine already met and waits out (`fs::windows::swap`). So each of the
test's waits names what it waited for and the archive's last error and
line (`Following::wait`): a next failure says what it was. Rejected: a
shorter `IMAGE_RETRY`, which would ask a full disk once a look, where a
refusal that clears in milliseconds is the rename's to wait out; a longer
wait in the test, which hides what failed.

*Its history.* A file an archive follows takes a history of its own at the
start (`settle_history`), as one replicas follow does: on the root's, which
proves nothing past change 0, every stream after the first was sent an
image, which the archive refused as another database's -- a server killed
and started again stopped, exit 1
(`a_killed_servers_archive_goes_on_from_where_it_stands`, its mutation).

*Stopping.* In the one shutdown, before its sync (`durability::before_shutdown`):
the database flushed as the syncer flushes, the fsync after the lock, so the
stream sends what it holds; the archive waited for until it holds that
change, up to `CATCH_UP` (4 s) from the shutdown's start, as the mirror's
wait counts, and after the mirror's own, started first so that a batch it
lands as its follower stops is in the change waited for; its stop flag set
and every stream it reads cut, both its
ends, the server's first (`Cuts`: a stream opened as they are cut sees the
flag under the same lock and is cut as it opens). The server's end is what
ends the read: on Windows a read waiting on a socket goes on waiting when
that socket is shut, so with the archive's end cut alone CI's `windows
(server)` job saw the thread outlive the shutdown's wait and a cut stream
read on; the server's end shut alone passes every test on macOS. Its thread waited for up to `STOP_WAIT` (1 s) as its session
syncs the segment, which the log says (`archive <dir>: stopped at change N,
synced`) once the thread ended `Ok`, `Ending` saying its error otherwise. Under `--sync 60000` nothing reaches the disk before the
shutdown, so nothing reaches the archive before it either:
`the_last_writes_are_archived_in_the_one_shutdown` restores every row from
an archive that took them all there, and restores none with the flush or
the wait taken out. Killed, the server's next start sends the archive what
it lacks from the file, each record with its time (`Feed::file_tail`), no
image.

*Failing.* A directory archive fences nothing: a write is answered whatever
the archive does, and an error is said and the stream made again with the
archiver's backoff. An archive the thread cannot go on with (`InvalidData`:
another line in the directory, a sealed one opened plain or with another
key), a sync of its segment that failed, or a panic stops the server, exit 1, through the one shutdown
(`Ending`, as the mirror's): a server answering with an archive that no
longer moves would say so once, in its log. A file where the directory goes,
or one it is in, is refused with the flags, exit 2, before the file is opened
(`in_the_way`): met as the directory was made, a mistyped path was refused
with the database, its lock and its times made beside it
(`archive_flags_are_refused_where_they_cannot_hold`). A directory this user
may not make is still met there, exit 2 through the one shutdown.

*A bucket.* A directory archive fences nothing; a bucket's line does. This
version ships the bucket as a home: `--archive-to s3://`, `--restore-from`,
`--archive-every` and `/_ready` (`crates/fennec-server/src/bucket_home.rs`),
one server at a time by a numbered generation held under a lease, as
[A home in a bucket](../../site/content/docs/server.html#bucket) says.

*What it costs.* Without the flag, nothing: `make perf-gate` (25
workloads under callgrind, instructions and heap bytes an op, and nine
indexes' memory) moves none by more than 0.02%. With it, under `--sync
always`, in Docker (Debian arm64, `--cpus=4`, rust 1.100.0, a release
build, the server and its clients in one container, 2 000 puts of one
50-byte row a round, five rounds alternating with and without, the
medians, the host's load under 3): one client 0.165 to 0.168 ms at the
median, 0.240 to 0.211 ms at p99, 5 980 to 5 850 writes a second; four
clients 0.368 to 0.364 ms and 0.948 to 1.019 ms, 9 852 to 9 863 a second
-- the archive's thread at work beside the writes, within the rounds'
spread (p99 0.959 to 1.293 ms with it, 0.933 to 0.978 without). While a
durable write still waited for the archive's stream, one client paid 0.162
to 0.206 ms at the median and 6 170 to 4 745 writes a second. The binary
grew 159 744 bytes (+1.86%, 8 592 208 to 8 751 952) as CI's build job
builds it, x86_64 musl; by symbols, kept in a build of each: the archive's
writer and what restore and prune read (`fennec_http::archive`, 71.6 KB),
sealing (`seal` and `crypto`, 13.7 KB), the flags and their refusals
(`fennec_server::main`, 11.9 KB), the thread and its stop (`archive_self`,
7.6 KB) and the std threads, sockets and files they link (about 25 KB),
their unwind tables and strings besides (`.eh_frame`, `.rodata`, 17.5 KB).
The design's estimate, +105.3 KB, was the writer alone on aarch64 Mach-O.

*What it holds* (`crates/fennec-server/tests/archive_self.rs`, each failing
under the mutation it names): the last writes archived in the one shutdown,
plain and sealed, restored to the file's rows (the flush or the wait taken
out of `stop_archive`); a killed server's archive going on from where it
stands, with no image (the file left on the root's history); the writes'
stream opened again after a cut, every write archived once (`follow_loop`
returning at an error); an image by bytes taken beside the writes, which go
on while it is held (`Own::due` without its bytes; the writes' batches and
the image under one lock); an image by the period once writes came, none
while none did (`Own::due` without its period); a durable write waiting
for no stream of the archive's (the own stream among the senders);
`FENNEC_KEY_FILE` sealing it (the variable not read); each refusal at the
start, exit 2, before anything is made (`--sync off`'s taken out); the pair
closing a connection another made to its port first (the address check
taken out, `archive_self::tests`).

## An archive in a bucket

**An archive in a bucket is one writer's, by generations claimed with
create-only keys no one deletes while they fence**
(`fennec_archive::bucket_line`). A server on a platform whose disk resets --
Cloud Run, App Runner, a container rescheduled -- has its archive as its
home, and two containers started from one bucket share no file: the
`<file>.lock` that keeps a second process off a file on one machine keeps
nothing off a bucket. Both would restore, both would write, each one's
writes among the other's. The line in a bucket is the directory archive's
files as objects, each created once, and a fence of create-only keys that
lets one generation write at a time. This change builds the line, its
fence, its writer, its reader and its prune in fennec-http; no binary links
them yet: the server's `--archive-to s3://…` and `--restore-from` take
them in a later change, which installs the fence through
`Database::set_fence` and answers by it.

*The objects.* Under the line's prefix (`names::Name`): `fennec-line`, the
line's id and whether it is sealed, created once by its first writer;
`began`; per generation `g` its claim `gen/<g>.claim`, `gen/<g>.want`,
`gen/<g>.start` (where its writes begin: the line's end as its claim read
it, the latest time a write through it is archived at, its history) and
`gen/<g>.end`; renewal slots `lease/<g>/<9999999999-n>`, numbered down so
a listing of one key is the newest; and the data, each key naming the
generation that put it: `history.g<g>.<n>`, `image-<seq>-<time>.g<g>.fennec`,
`writes-<first>.g<g>.log` and `roll-<first>-<last>.g<g>.log`. Every create
carries `If-None-Match: *` (`objects::Objects`); nothing is appended: a
segment is the writes of one put, whole (`archive::segment_whole`, the
directory segment's encoding as bytes), so the bucket never holds a torn
record. A key a bucket lists is read strictly -- every number all digits,
as wide as written and in its range, the generation's suffix exact, a
rollup's first at or before its last -- and an object's name in a scratch
directory is made from those numbers, never copied from the key
(`Name::local`). The records (`records`) are `key value` lines, a
kilobyte, each key known and said once, each number in its range;
`.start` and `.end` steer a restore and are sealed where the line is, as a
history is, the binding's change the generation's, so another
generation's record put in its place opens as another's.

**No key a line writes is a proper prefix of another**, so every store
lists a line in byte order. R2 does not list by bytes: it lists a key as
if it ended with a byte between `9` (0x39) and `:` (0x3A), measured on
14 December 2026 with probe objects under one prefix, which came back as
`a!`, `a+`, `a,`, `a.`, `a/x`, `a0`, `a9`, `a`, `a:`, `a@`, `aA`, `aZ`,
`a[`, `a_`, `` a` ``, `aa` -- where S3, MinIO and SeaweedFS put `a` first
(`objects::Order`). The two orders differ only where one key is a proper
prefix of another and the longer one's next byte is at or below `9`. The
line's first layout claimed a generation at `gen/<g>`, which its
`.want`, `.start` and `.end` begin with: R2 listed `gen/` as
`gen/0000000001.end`, `gen/0000000001.start`, `gen/0000000001`, the
client refused the listing as out of order (`xml::list_page`), and a
server started on a line that had held one generation waited on `gen/`
for good -- the section 10 recipe's second start against R2, train #855.
The claim became `gen/<g>.claim`: the smallest change that leaves every
form's parse strict, the generations ascending, a generation's records
beside its claim, and every key ending in a fixed-width number or a word
after one that begins no other, the forms each beginning with a letter
of their own (`names::tests::no_key_is_a_proper_prefix_of_another`,
every form at its numbers' bounds, the probe's key and a listing's
start-after among them, sorted alike by both orders). Moving `.start`
and `.end` off the claim's key was the other way, and needed a listing
more for each reader. The client stays strict: a listing out of byte
order is refused, never read in R2's order, since a line's is never out
of it and one that is holds an object no line wrote -- a user's own
under the line's prefix, which the docs say a line does not take. The
stores of the tests list as R2 does by default (`mem::MemObjects`, which
refuses a listing out of byte order as the client does, and the
stand-in S3 server), so a key form a line gains that begins another fails
every test that lists it, not one that asked for R2; a test asks for
bytes where the order itself is what it holds.

**A fence keeps what it waits on.** Every error a store answers the
protocol with -- a listing refused, a create or a `HEAD` that failed --
is kept with its moment before the fence's thread sleeps a poll and tries
again (`Fence::failing`), and every wait says it: a server's start every
10 s ("reading the line's generations; the last try failed: …"), and
`fennec archive` at once and every 10 s after. The recipe's second start
said only that it read the line's generations, every 10 s for minutes;
the refusal took `fennec verify` to find. The errors are the client's,
scrubbed of secrets before any is made.

*What these cost.* Nothing on a request's or a write's path: the keys are
named and listed by the fence's thread, the writer's and a restore's, and
an error is kept only where a store's call failed (a lock and a string,
off every success). `fennec-server` (aarch64-apple-darwin, release, this
change against train #855's head e2555283): `__TEXT`'s sections grow by
2 619 bytes -- `__text` 1 984, unwind tables 556, strings 79 -- and the
file by one 16 KiB page, 7 704 736 to 7 721 264; `fennec` (the `cli`
profile) by 16 bytes. R2's order and `MemObjects`' check are in no
binary.

*The fence.* The holder of `g` holds its claim as slot 0 and takes slot
`n + 1` every renewal (10 s); its lease runs to the first send of the
newest slot it took plus 30 s on the boot clock (`lease::Moment`, which
counts a suspend), a send that timed out and was sent again counted from
its first send, when it may have landed (`fence::Lease`). A candidate finds
the newest slot by a listing of one key, polls the next slot and
`gen/<g>.end`, and once 33 s -- 1.1 leases, the clocks' margin, as the
router's lease waits a tenth beyond a node's -- passed on its own boot
clock since it first saw that slot as the newest, creates the next itself,
for `g + 1` (`fence::Watch`). It first saw the slot when the answer
showing it came, never when it asked: the holder may send the slot while
the look is on its way -- a client retrying for up to two minutes, R2's
reads slow by seconds -- and a wait dated from before that send ends
inside the lease it bought. Dated so, a candidate cut off for 250 ms of a
300 ms lease took the line while the holder's lease ran, both fences open
(`a_slot_is_dated_from_when_it_was_seen`, #848's review). Created: the holder's lease ended before, and
its next renewal meets the slot and learns it lost the line. Refused: the
candidate reads the slot -- the holder's, it watches on from it; one taken
for `g + 1` by another candidate, it claims `g + 1` at once, since a slot
taken for the next generation ends this one whoever took it, and its taker
may have died before claiming. A renewal and a takeover race for one
create-only key, a compare-and-swap with `If-None-Match` alone: a
candidate creating a second object while the holder's renewal was on its
way would leave the holder believing that renewal bought it a lease more.

**A create-only key fences only while it exists**: every store the line
targets creates a deleted key again (AWS's conditional writes, R2's "while
its object exists", MinIO measured). So no claim is ever deleted -- a
candidate working from an old view would claim a number already used --
nor any `.start`, nor any slot of a generation that may live: a deleted
slot takes a new create, and a candidate whose polls were throttled for
minutes and who creates the slot after the one it last saw would win a
number the holder had already renewed through. With every slot kept, a
candidate's create of slot `k` proves the holder never took `k` and never
will, however old its view. Prune lets a generation's slots go only once
it is over -- its `.end`, or its newest slot taken for the next and the
next claimed (`prune::prune`).

**A create the store answers with an error is neither taken nor ours**
(`Judged::Again`). R2 answered some concurrent create-only PUTs to one key
429 Too Many Requests, measured with eight racers a connection each over
100 rounds (13 December 2026): exactly one 200 every round, and in one
round two 429s where the rest were 412. `fennec-bucket` sends a 429 again
after a backoff as it does a 503, but a fence reaches the store through
`Objects` and may meet the error once the client's patience runs out: the
fence sends the create again, from its first send's moment, and reads the
412 or 200 that follows. Read as taken, a throttled renewal would end a
live holder; read as won, two writers would hold one generation.

*The fence's end.* The server's fence closes writes at the earlier of the
lease's end and the lag bound, unmarked reads at the lease's end, and both
once a want is seen (`Fence::writes_open`, `reads_open`); they open at the
claim, before `.start` is put, so its server admits writes only once
`LineWriter::begin` has put it. The lag bound: a
tick each tenth of a renewal notes the newest change the database landed
and the moment, beside the last change a segment's put returned with; the
lag's end is the oldest note still unput plus 30 s, or 30 s from the tick
where none is (`fence::Lag`). It moves later only as a tick comes or a put
returns, so a stalled thread closes the fence on time; the ticks run on a
thread of their own that touches no bucket, apart from the protocol's,
whose requests may hang.

*The handover.* A starting server restores the line as it stands as a
reader, then asks (`Fence::ask`, `gen/<g>.want`); the holder, at its next
want poll (2 s), closes its fence, puts its last segment and creates its
`.end` (`Fence::hand_over`); the candidate claims `g + 1` on seeing it. A
candidate that dies after the handover leaves the old holder watching for
the next claim: none within 33 s, it claims `g + 1` itself at the end it
put (`How::TookBack`); a next generation that began (`.start`) leaves it
out for good, its file behind the line.

*The reader.* A restore lists `gen/`; generation `g`'s writes are read
after its start up to the start of the generation above it on the line's
chain, a generation that never began passed over (`read::View::range`).
Every `.start` names the generation at the head of the chain the read its
holder made after its claim found (`after`, required: a `.start` without
it is damage), and a reader follows the chain down from the newest
`.start`; one off the chain is passed over with every object of its
generation, and an `after` naming a generation that holds no `.start`, or
none below its own, is refused by name. Without it a range ended at the
next `.start` present, and one landing late cut it short: #854's line had
that gap, the review of the node's root found it on `View::range` (14
December 2026). Generation 5 holds from 100, its segment of 201..=300
being resent as its lease lapses; 6 claims, reads 200, and its `.start` is
resent in turn as 6 loses the line; 5's segment lands; 7 claims, finds no
`.start` of 6, reads 300 and begins there; then 6's `.start` lands -- 5's
range was `(100, 200]`, 6's `(200, 300]` holding nothing of 6's, and
201..=300 in no range. Along the chain 7 says `after 5`, 6 is off it, and
5's range runs to 300 (`tests/bucket_line.rs`'s
`a_late_start_is_off_the_chain`, failing with a range bounded by the next
`.start` present). A late `.start` always has nothing of its generation
after it: `begin` waits for its answer before the first object, and that
answer came after the next generation's read, its gate already shut; where
it landed before that read, the next generation names it as the head. The
records are fetched as a range asks for them, the chain from the head down
(`View::start`, `end`), and a holder reads the line's end off the head's
own range (`read::line_end`): a takeover reads a line in the same requests
at one generation or eleven (`node_bucket.rs`'s
`a_takeover_reads_each_line_once`), where fetching every `.start` and
`.end` cost 26 to 31 at eleven against 6 to 11 at one. The newest image whose generation's range holds its
change; the rollups lying wholly in their generation's range -- one
crossing the next start was put by a holder passed over, its segments
serving -- chained from the image's change, a rollup where one covers the
change wanted, the segments listed only after the last rollup of the chain
(`read::select`); a change missing with writes kept after it is a gap,
refused by the change, but where an image ends it (below). A size a listing
says is held before a byte is
read: a rollup to one PUT's writes and its seal's overhead (the writer
rolls no write past it up), `began` to a time's 32 digits, any segment to
a write of 4 GiB (`read::sized`). Each object is fetched, 32 at a time,
into the scratch directory, streamed to disk at `<name>.part`
(`read::fetch`), held to the size its listing said, and a segment or
rollup to its range before it is placed under its directory name: its
seal opened and bound to the line and its first change, every record
whole and summed by the directory's reader (`archive::segment_span` over
`entries`), its last change the one its key or the next object kept says
(`read::checked`). A segment past one PUT's writes is one write's alone,
as the writer puts one: its first bytes -- the seal's head and two frames
-- are held as they come to a first write whose bytes account for the
object (`read::one_write`, `archive::one_write_len`), and refused there,
nothing past them written; so is the newest segment a holder reads the
line's end from (`read::line_end`). The checks read each object back whole,
and its plain copy beside it where the line is sealed, within 64 MiB
together (`read::CHECKING`), one write's segment past it alone, as the
directory's restore after them holds it: checked as each fetch landed,
80 MiB of sealed writes in rollups of 14 MiB held 174.1 MB at once, a
day's 144 rollups a gibibyte; within the budget 65.0 MB
(`message_peak.rs`'s `a_restore_from_a_bucket_checks_what_it_fetched_within_its_budget`,
#848's review). Then the directory code restores it
(`Archive::restore_begun`, each object let go of once applied: on a disk
that is memory the restore holds the image twice at most). A restore goes
on with the segments put since (`Archive::restore_on`): a change missing
before the stop it is given is a gap, refused by the change, whether at
its first segment or after others applied, and so is a damaged segment;
what was applied stays, `Restoring::at` saying where the file stands, a
record cut short by a failed write taken back, and the next call goes on
from there. Every number a
key or an object hands the reader is checked
(`#![deny(clippy::arithmetic_side_effects)]` on `names`, `records` and
`read`): a rollup a hostile bucket named as ending at the counter's end
walked the chain forever, before the chain ended there.

*A gap an image ends.* An archiver away for longer than its primary keeps
writes is sent an image as it comes back and goes on after it, the changes
between its last segment and that image in no object. Nothing in the line says
where that segment ended: a key names a segment's first change alone, and the
reader holds each to the change before the next one. So the line verified no
more, and restored to no moment before the gap either, from the archiver's
return on -- said as damage of the segment -- while a restore to the end,
which begins at the image, went on as before. Where an image stands at the
change before the next segment, `select` now marks the segment `short`
(`Pick::short`) and `read::checked` takes an end at or before that change. A
restore to a moment, whose writes are fetched to the line's end and cut at
it, passes over the gap as a directory's does; one to a change in it is
refused by the first change missing, read off the short segment itself
(`read::ends_at`) before a restore begins its file.
`fetch` answers the gaps it met (`Fetched::gaps`), and a verify fetches the
image each ends at (`read::fetch_whole`), for the directory's own `verify` to
name it. A gap no image ends is refused as it was
(`a_gap_an_image_ends_is_named_and_restored_around`, fennec-cli's
`a_line_whose_archiver_was_away_verifies_and_restores_before_the_gap`).
`read::line_end` takes that image too where it is past the newest segment's
end: a holder killed once it had put one for a gap, the segments before it
not rolled up yet, had the next begin behind it. And a segment that begins inside the pick before it
is picked no more: the newest, whose end nothing says, was fetched beside a
rollup of it alone, two objects of one name in the directory.

*The writer.* `writer::LineWriter::begin` puts `.start` and the
generation's first history, and aborts the uploads in parts an earlier
generation left in progress (a crash mid-image), where R2 would keep them
seven days and AWS until a lifecycle rule (`writer::sweep`); its holder
says what the sweep did or why some were left (`writer::say_swept`) and
sweeps again at `root::SETTLED` after it began (`writer::Resweep`, from
the thread of its images: an archiver's `follow::images_beside`, a
server's whose home is the line `bucket_home::images_beside`, each
generation it begins or takes back), once no request of an earlier
generation can land -- a begin that passed its fence before the claim and
landed after the first sweep stayed until the next generation's, and a
failed abort went unsaid, until an outside review (20 December 2026; the
server's home in its second round, held by fennec-server's
`earlier_generations_uploads_are_swept_again_at_the_settle`, which waits
the 160 s out, and an archiver's by fennec-archive's
`an_archivers_line_sweeps_earlier_generations_uploads_again_at_its_settle`,
its settle `follow::Archiving::settle`); a batch of the stream's writes becomes
segments of at most 16 MiB less 64 KiB of writes, each one PUT judged by
its sum, its bytes kept until it lands and sent again as they were
(`flush`), each write archived at its time or the latest before it, so the
line's times run in order. A single write larger goes alone in parts,
where the store keeps no sum (`Objects::create_with` above 16 MiB): a key
there before the call is read back and judged by its bytes. An image's key
carries a time this writer never named before, so a call after one that
failed once its upload landed writes a new key, never one a store would
call another's for want of a sum (`writer::Images::image`). A rollup is
the segments put since the last, put again as one every ten minutes or as
it reaches a PUT's size; one whose put fails is let go, its segments
serving.

*Where the code differs from the design it was built from.* Rollups hold
one PUT's worth, not 64 MiB, and the segments they cover are kept in
memory, not in `<file>.roll~`: a rollup put whole is judged by its sum and
needs no file beside the database; a restore of D bytes of writes fetches
about D / 16 MiB rollups, 32 at a time. `.start`'s history is the history's
id, the lineage in `history.g<g>.<n>`. `.start` is never pruned: one
deleted widens the range of the generation before it over a passed-over
holder's late objects. `archive.rs` gained, beside `written_into` (the
sealing writer split from the file), `segment_whole` and the restore's
split, `batch_writes` (a batch cut into its records) and `segment_span`
(an object's range, read by the directory's own reader rather than a
second parser of the same bytes).

*What it costs.* Nothing on a request's or a write's path: no binary links
the line yet, and what `archive.rs` gained is on an archive's path alone
(the perf gate, this change's). Linked, measured by a scratch probe that
calls each entry a server would (`Fence::start` and its methods,
`LineWriter`, `Images::image`, `read::restore`, `prune::prune`) over an
`Objects` it cannot see through, `fennec-server` (aarch64-apple-darwin,
release) grows by 132 576 bytes, 7 406 144 to 7 538 720; this change alone,
unlinked, by 48. Measured each alone before two cuts below, over the
probe's floor: `Line`'s open 16.5 KB; the fence 66 KB, the reader's
selection and the line's end with it; the writer 16.6 KB; selection and
fetch 49.6 KB; the directory restore after them 16.7 KB; prune 33 KB --
together 149 104, shared code once. Taken out: three stable sorts of what
a listing already ordered (about 7.5 KB) and six copies of the records'
field parser, one a count of keys (about 6 KB). The design's estimate for
this part, 15 to 20 KB, counted the fence alone; the reader, its fetch 32
at a time, prune and the restore's split are here too, and the server's
size budget rises with the change that links them. The review's fixes --
the fetch's budget, a large segment's head asked as it comes, the sizes
held before a fetch -- took it to 149 120 bytes (7 555 264): 5 632 bytes
of text by a symbol diff of unstripped builds, 5.5 KB of it the fetch's
thread, the rest of the 16 544 the file's 16 KiB pages.

*What it does not cover*, as a node's lease does not: a virtual machine
paused by its host wakes with its boot clock where it stopped, and may land
a write that passed the fence before the pause (its puts are of a
generation that ended, never read; the write's answer can reach a client);
a store that is not strongly consistent, or whose conditional check is not
atomic, lets two writers in -- AWS S3, R2 and SeaweedFS document theirs
atomic; and a hostile bucket can withhold objects or choose among genuine
branches of a sealed line, since the generation is in the key and not in
the seal's binding (a new seal version, not worth it now).

*Tests* (`tests/bucket_line.rs`, against `mem::MemObjects`: a store in
memory whose clients each have faults of their own -- creates throttled,
answers lost after the write ran, a client cut off, puts and deletes held
and let go later, a listing's sizes that lie -- on the boot clock at a
hundredth of the server's timings, each test waiting on an event,
bounded), each failing under the mutation named:
`slot_race` (eight racers, a thousand rounds, a fifth of the creates
throttled: exactly one wins each; a throttled create read as taken),
`stale_candidate_meets_412` (a candidate's HEADs refused while the holder
renews for ten leases and a prune runs beside: every take meets 412, no
live slot deleted; a candidate taking at once, a live generation's slots
let go), `holder_cut_off_stops_writing` (the lease's end not held),
`late_put_of_an_ended_generation_is_passed_over` (a generation read past
the next start; a rollup crossing it kept; an earlier generation's uploads
in progress kept), `late_delete_finds_nothing_needed`
(a claim or a `.start` deleted by prune), `lag_closes_the_fence` (the lag
bound ignored), `start_is_the_lines_end` (the line's end not the claim's
reading; a write timed before the line's latest), `handed_over_takes_back`
(the line never taken back), `taken_slot_lets_any_claim` (a taken slot
ending nothing), `restore_reads_rollups` (a day of one-second segments
restored from 143 rollups and the segments after them; rollups passed
over), `hostile_bucket` (an object not held to its range or its size; a
rollup past a PUT's writes or a `began` past a time's digits fetched; a
segment past a PUT's writes read on past a head showing more, the newest
one too), `a_slot_is_dated_from_when_it_was_seen` (a slot dated from
before the look that saw it),
`an_image_sent_again_takes_a_key_of_its_own` (an image resent under its
key; a large segment not judged by its bytes), and
`a_restore_goes_on_with_the_segments_put_since` (a gap gone on past, at
the first segment or after one applied before a stop; objects kept once
applied; where the file stands noted only once a refusal part way was
answered), and `a_fence_keeps_what_it_waits_on` (a line of the first
layout, listed as R2 lists it, and a claim throttled: the error not kept).
Under R2's order, a line of the first layout fails every test that reads
`gen/` -- `holding` never reached -- with the listing refused as out of
order; `hostile_bucket` holds a user's object that begins a line's key to
the same refusal. The transitions are pure, tested inline with
moments made from milliseconds (`fence::tests`). Under load -- `docker
run --cpus=3` beside three busy loops -- the whole suite passed twenty runs
of twenty, once `late_delete_finds_nothing_needed` waited for the live
generation's first renewal before its prune rather than assuming it, and
twenty of twenty again with the review's fixes and their tests.

**Its layout across releases** (`tests/bucket_layout.rs`, `make
bucket-layout-golden`). The tests above hold what a line does; a key or a
record's field renamed on both the writing and the reading side passes
every one of them, and every later 1.x reads a line a 1.x wrote
([compatibility.md](compatibility.md), its rows on a line and a node's
root). So the layout is held from both sides. The writing side: a scripted
line -- generation 1 a server's, its image, segments and a rollup, a
renewal, an archiver's want and the holder's `.end`; generation 2 the
archiver's, its `.start` naming 1 `after`, then silent; generation 3 a
server's, which took the slot after the newest it saw for 3 and whose
`.start` names 2, after which the archiver's late segment lands past where
3 began -- and a scripted node's root (*A node's tenants in a bucket*,
below), each plain and sealed, written into `mem::MemObjects` by the calls
the archivers make, and every key, in byte order, with each record's
text, an image's or a segment's magic, a history's bytes and what a sealed
object's seal binds it to -- its role by the byte its head holds -- held
to `tests/bucket_layout.golden`. The fence's records are put as the fence
puts them, `fence::take` of `Name`'s key and the record's encoding, each
form once, and `after` and a later generation's start are read off the
line as a holder reads them (`View::below`, `read::line_end`); every id is
given and every time is the script's clock, 2100-01-01 on, so no image's
name moves with the machine's clock (the test writes the layout twice and
compares the two). A line of the golden changed or gone is a break; a line
added is a form the layout gained, written by `make bucket-layout-golden`.
The reading side: `tests/bucket-v1/`, those four stores as this tree wrote
them before 1.0 -- no release had written a line, so 1.0's layout is this
one -- a file a key, loaded into a store by every later build and read:
each line verified, and restored to the end and to eight moments (before
the first image, at it, inside each generation, at a moment the node said
a tenant gone, past the late put), each answer -- the change it stands at,
the image it started from, its rows, or a refusal, not in its words --
held to the `<store>.answers` written with it, the sealed stores opened
with the `key` beside them and with no other. A root's every line's
record and every generation's manifest are read besides, as a create's
conflict and a takeover read them, each field said one by one: verify
and restore read neither, so a field of either renamed on both sides
passed the fixture while it read only those, and a field a later build
adds moves no answer. Each store is written once, where it is not there,
and never again. Under the claim's key renamed on both sides (`.claim` to
`.clam`), and under `.start`'s `after` renamed on both sides, both tests
fail. A run of the fence's own threads, the ids and times the
clock gave it written over in the golden, was rejected: a holder renews on
its own clock, so the slots it leaves are the clock's to number, and a
golden that drops them holds no slot's key; the fence's lag thread sleeps a
tenth of a renewal between its looks, so timings long enough to leave no
renewal make every stop wait that long.

**The shell's generations** (`bucket_line/follow.rs`, `fennec archive
<primary> s3://…`). The archiver is a standby generation: its fence claims
the line once the newest generation is over or its holder was silent 1.1
leases, and it never asks a holder to hand over -- two archivers under
`Restart=always`, each asking as it starts, would hand the line back and
forth. Holding generation `g` from the line's end `E`, it puts `.start` at
`E` on the line's history (the newest history of a generation before `g`)
and asks the primary for its writes from `E`, an image where the line
holds none; an image of a history that does not lead from `E`, or of
another database wherever it stands (`Took::judge`), is refused, and the
generation ended at once (`.end`), so the next start takes the
line without waiting out a lease. A key the line does not open with is
refused before anything is claimed (`fence::opens`, by the newest
`.start`): the claim comes before the line's end is read, so an archiver
given another key claimed a generation, failed at that read again and again,
and held the one with the right key off as a standby for as long as it ran
(`another_key_claims_nothing_of_a_line`); a store that fails, or lists out of
order, is left to the fence, which asks again and says why it waits. What
comes is put as a segment every
second, never before the lease is seen held (`leased`, waiting at most
1.1 leases for a late renewal); a segment that failed is put again first
and the writes waiting cut to those after it (`trim`). Asked to hand over,
it puts its last segment while its lease lasts and its `.end`, and its
fence goes on watching the next claim, taking the line back where none
comes; stopped, it puts its last segment and its `.end`. An image of the
primary is taken on a stream beside, every `--image-every`, and
`--keep`'s prune run after each. That stream is a connection of its own,
which may reach another database at the primary's address -- a load
balancer moved, a primary restored to an earlier moment that it reached
before the stream did -- while the stream stays on the one the line holds:
its image is put only where its history leads from the line's history at
the change the stream received last, both read before the image is asked
for (`images_beside`, the `Followed` pair), and is otherwise refused by
name and asked again in a minute. Put, it was the newest image of a live
generation, the one a restore to the end starts from.
`fennec backup <primary> s3://…` puts its
image under the newest generation that began, where its range holds the
image's change and the image's history leads from the line's end; on a
line no generation began, it claims one, puts the image, and ends it at the
image's change at once. `fennec restore s3://…/<name>.fennec` streams the
object into a directory of its own beside the file, never into memory, and
copies a plain one into place from there; a sealed one has its key and its
role held by its first frame (`seal::vouched_in`) and is then opened whole
in memory, as a sealed file is. `fennec verify s3://…` fetches what a restore from
the oldest image to the end reads, the newest image, and those its gaps end
at; `fennec prune s3://…` holds no lease. fennec-cli's `tests/bucket.rs` holds them
against the stand-in S3 server, `an_archiver_says_why_it_waits` a line R2
lists out of byte order said at once by the archiver's wait; a backup's
claim that waits out 1.1 leases on a failing store says the store's last
error, not another writer's claim.

### A node's tenants in a bucket

**A node's tenants in a bucket are fenced by the root's one generation,
each tenant's line a line alone** (`node_archive::bucket`,
`bucket_line::root`). A fence a line (#854's) is two threads and 36
requests a minute: at the 1 001 tenants a node archive is measured with,
2 002 threads and $1 816 a month on S3 in fence requests alone, where the
node's archive is one connection however many tenants. So one fence holds
the node's root, `P/.node/` -- a line with no data, run by `fence.rs` as
it stands through an `Objects` under that prefix (`root::Under`) -- and
the archiver puts nothing in any line but while it sees that lease held.
Every create and delete in a line, and each part of an upload in parts,
asks first (`node_archive::bucket`'s `Gated`: the fence's status and
`Fence::reads_open`, waited for a lease and a tenth while a renewal is
late), not each op once: one op puts a tenant's `.start`, its history and
a segment, and the gate asked before the first alone would send the
others past the lease where the `.start` came back slowly
(`a_lost_lease_puts_nothing_more`: the `.start` held across the next
claim, nothing of its generation after it). A put the gate refuses shuts
it for good, and so does the fence seeing the root lost: the stream is
let go at the node's next message.

*The layout.* Under the root's prefix: `.node/fennec-line` (`kind node`),
the root's fence keys under `.node/`, `.node/lines/<t>.<n:06>` (tenant
`t`'s `n`-th line, created once before its `fennec-line`: `tenant`,
`made`, `gen`, `history`), `.node/ends/<g:010>` (the manifest of `g`'s
clean stop), `.probe-…`; tenant `t`'s first line at `<t>/`, a later one --
its copy restored to an earlier moment, or another tenant made under the
name -- at `<t>.<n:06>/`, since a bucket renames nothing; in each a line's
keys and `presence-<n:010>.g<g:010>`, the node's word `gone <ms>` or
`back <ms>`, sealed naming the tenant. A tenant's line's `fennec-line`
says `kind tenant`, its tenant and the root's id; its keys carry the
root's generation numbers. No key under a root is a proper prefix of
another: the root's keys begin with `.`, which no tenant's name can, a
label holds no `/`, and every record ends in a number of a fixed width
(`root::tests::no_root_key_is_a_proper_prefix_of_another`, R2's order
against byte order over every form at its bounds, tenants named `gen`,
`lines`, `ends`, `fennec-line`, `0`, `_`, `-` among them). The root's
record could not be `P/fennec-line`: a tenant named `fennec-line` has
`fennec-line/fennec-line`, which R2 lists before it.

*A tenant's line is a line alone.* `fennec restore`, `verify` and `prune`
of `s3://b/P/acme` read it as any line, its ranges its own `.start`s, its
tenant its own `fennec-line`, the seal's binding its own id and tenant
(`read::scratch_archive`): fennec-cli's
`a_nodes_tenants_lines_read_alone_with_the_shell` does it on the stand-in,
listing in R2's order, and on a real store under `tools/s3_compat.py`.

*One kind of writer a line, decided before anything is created.*
`Line::open_or_make` looks for the other kind's record first -- a
database's line beside a root, `.node/fennec-line`; a root beside a line,
`fennec-line`; a tenant's line whose label is another root's prefix,
`<label>/.node/fennec-line` -- and creates nothing where it is there; a
line of another kind is refused (a server never takes a tenant's line as
its home; the archiver passes over a tenant whose prefix holds a server's
line, the rest going on); a record made just now looks again. Two that
truly race each see the other at the second look; both records stay
(fennec deletes no `fennec-line`) and both kinds refuse the prefix at
every start, saying which key to remove by hand. A hundred rounds of the
two released by a barrier never both write (`a_root_and_a_line_never_share_a_prefix`).

*Starts, lazily, along the chain.* A tenant's `.start` of generation `g`
is put just before `g`'s first data object in its line, at the end `g`
read for it after its claim -- the place its body asks the node from --
`after` the head that read found; a tenant `g` never writes to gets
nothing, so a line's records grow with the generations that wrote to it,
not with the archiver's restarts. Its `.end` is put at a clean stop for
every line `g` began, never at a tenant's `G` (a tenant gone and back in
one generation goes on in its line).

*The settle pass.* An ended generation's puts may still land: each was
sent while its lease held, and the client sends again until its patience
(120 s, counted from before the call waits for its credentials) is spent,
each try's connection within 5 s as a whole and the try within 10 s. At
`root::SETTLED`, 160 s after its claim -- 25 s more, for a store applying
what it received -- the holder lists every line's `gen/` and `presence-` once (2 LISTs a line,
**measured**) and answers what landed: a `.start` of an ended generation in
a line it has not begun, by beginning it (its `.start` after the head it
read takes the late one off the chain:
`a_late_start_in_an_idle_line_is_settled`); an upload in parts of an
earlier generation's, begun before the claim and landing after the
takeover's listing, by aborting it in a second sweep of the root
(`node_archive::bucket::images_beside`,
`earlier_generations_uploads_are_swept_at_the_takeover_and_the_settle`);
a last note standing that
disagrees with what the stream said of the tenant since its hello, by a
note saying it (`a_late_gone_is_answered`, `a_late_back_is_answered`) --
once the stream has said anything of the tenant: one not yet made by
`SETTLED`, the node unreachable, or one that has not come to the tenant,
owes the tenant its notes until it does
(`a_late_gone_is_answered_once_the_stream_comes`). A
reader takes the notes in number order, passing over a note of generation
`g` placed after a later generation's (`root::standing`). A line record
landing late names a line that never began -- no `began` -- which every
reader and holder passes over: a tenant's current line is the
highest-numbered that began (`a_late_line_record_is_passed_over`).

*Where a line is idle the guarantee is weaker, and safe for an archiver.*
`g`'s range there stays open, so a late data object of `g` landing after
`g + 1`'s read is read, chained after the line's end; what an archiver
puts is the node's own writes on a history the hello checked, so it
continues the line, and the next generation that writes there bounds it
(`an_idle_tenants_late_put_continues_its_line`). A server's line keeps
the strict rule, and a tenant's line is never a server's home.

*The takeover and the session.* Holding `g`, the archiver lists
`.node/lines/`; after a clean stop it reads every line's place off the
manifest of the generation before, one GET, and opens no line until it
writes there; after a crash it reads each line, 32 at a time: **measured**
12 requests a line at 1, 100 and 1 001 tenants (its `began`,
`fennec-line`, `gen/`, the head's `.start`, the head's images, rollups and
segments and the last segment, its history, its notes, whether it holds an
image), 13 where the line holds a note (the last standing read). It aborts the root's earlier uploads in one listing, says what it did
or why some were left -- an upload left is storage alone, never the
session's failure -- and sweeps again at the settle (below), puts the
root's `.start`, and asks the node from every place in one body, as the
directory's session does. `H` is judged by `Took::judge`, the judgement
`hello_with` and the bucket share; an image on the stream waits in a
scratch file for its put, the files held to 4 GiB (`SCRATCH_MOST`) --
an image larger taken alone -- and the session reads nothing more while
they are past it (`the_image_scratch_is_held_to_its_budget`). The files
are in a directory the generation makes new in `$TMPDIR`, named for the
root and locked while it lives; a generation's start removes the root's
others there whose lock no archiver holds, so what one killed with images
waiting left goes at the next start, and a live one's stays
(`a_killed_archivers_scratch_goes_at_the_next_start`) -- a name made new
rather than one fixed, which another user could make first in a
temporary directory every user writes. A tenant whose record does not
take or whose prefix holds another root's or kind's line is passed over,
the others going on, until the stream is made again; then it is taken
again, the node asked from what its line holds, as the directory's
session reads every archive at each stream
(`a_tenant_passed_over_is_taken_again_with_the_next_stream`). Each
tenant's writes go out as a segment every `put_every` through 32 workers,
a tenant at most one put out at a time (`one_tenants_slow_put_holds_up_no_other`);
the writes received and not put are held to 256 MiB, and the writers'
spills to 64 MiB across tenants, the largest rolled up early
(`the_spill_is_held_to_its_budget`). Besides those, at most 33 objects
are in upload at once -- the 32 workers' and one image's, the images taking
a tenant at a time -- each holding one part buffer, 16 MiB for an object
below 140 GiB (`part_size`; a part grows with the object, 583 MiB at 5 TiB,
out of reach of this alpha's databases): about 528 MiB of part buffers
beside the 256 MiB and the 64 MiB. Every `image_every` the images
beside take each tenant written since its last image, in turn, on a
stream of its own, and an idle one costs a pass the load of its mark. A
written tenant is owed its image until one is put: its mark is taken only
as the image is asked for, while reads are open, and put back where the
image fails, the next pass taking it
(`a_failed_image_is_taken_at_the_next_pass`); a pass that finds reads
closed waits for them, and one they closed under says so and goes on from
that tenant once they open (`a_pass_a_lapse_cuts_goes_on_once_reads_open`:
a pass held in one tenant's image while the root's renewal is held past
the lease, the settle pass done first, since each of its ops asks the
gate a lapse past `wait` shuts for good). A tenant the stream says is gone
from the node is asked nothing, its mark kept for its return: the node
answers 404 for it, and a mark put back at each failure asked the node
and logged a line at every pass for as long as the generation ran
(`a_tenant_gone_from_the_node_is_asked_no_image`). Until 20 December 2026 the
mark was taken before reads were asked and went with an image that
failed, so a lease's moment of lapse or one stream the node refused left
a tenant written once unimaged until it was written again: its restore
replaying every segment since, `keep` letting go of none of them. CI's
`windows (http)` job met it, or the prune test's own count, read after
the write was archived and so missing an image put before it, once in two
weeks as `prune_keeps_records_and_starts` waiting a minute for an image;
that test now waits for an image at its write's change. Stopped, every tenant's writes are
put, every put returns, each begun line's `.end` goes, then the manifest,
then the root's `.end` (`the_roots_end_follows_every_put`). The threads
are the fence's two, the stream, the images beside, a ticker and the 32
workers at any count (`threads_do_not_grow_with_tenants`). The node's
writes have no fence -- it answers them whatever the archiver does -- so
every 10 s the log says the writes taken and the lag, the age by the
node's clock of the oldest write taken and not yet in the bucket, put out
or waiting (`the_lag_is_said`): an operator's measure of the archive's
recovery point.

*The node it follows.* Each claim's host label is the archiver's host, `+`
and the node's host and port (`host_with_node`, no field more). A standby
started with another node's address would follow that one: each tenant of a
name both nodes hold begins a line of its own, the one before it ended there
(`Took::judge`), and the root's others are noted gone, one root holding two
nodes' tenants. So a holder whose predecessor
followed another node refuses (`NodeMoved`, naming both addresses) before
it puts anything: no `.start` of the root, no key in a line, its generation
ended so a right holder takes the root at once. The predecessor is the
head of the root's chain of starts (`Status::Holding`'s `after`), the last
generation that followed the node, not the claim just before: a refusing
generation puts no `.start`, so the next start -- a supervisor's restart,
a second standby -- meets the same predecessor and refuses too, where the
claim just before would name the refusing archiver's own address and let
the second try through (`a_holder_refuses_another_node_unless_told_it_moved`,
whose third generation fails under that mutation). A claim that cannot be
read fails the hold rather than passing the check. `--node-moved`
(`NodeArchiving::node_moved`) lets the holder go on, said in its log; its
`.start` makes it the next holder's predecessor, so the flag is given once
-- kept until the holder says `holding generation`, written after that
`.start`, not `told it moved`, said before its takeover: a takeover failing
between the two leaves the old predecessor, and a restart without the flag
is refused again. Every other archiver of the node is stopped before it
starts, the holder last: a standby left on the old address would take the
root the moment its holder stopped, matching the old predecessor, and
follow an address the node no longer answers at (the runbook's lines, run
by `make deploy-check`).
The shell exits 2 on the refusal -- a refused address, which a restart
meets again -- and the kit's unit stops on it (`RestartPreventExitStatus=2`)
rather than claiming a generation every five seconds. Addresses compare as
the label carries them, host and port: two names of one node are two
addresses, so every archiver of a root, its standbys too, names the node
alike. T1 only warned; the owner's decision after it made the warning a
refusal.

A directory's root had the same hole and nothing that named its node: its
archiver takes `<root>/archiving.lock` and asks the node from each line's
place, and `hello_with` shares `Took::judge`. It now keeps the node's host
and port in `<root>/archiving.node` (`NodeArchive::bind_node`), a name no
tenant's line takes (one moved aside is `<tenant>.<16 hex digits>`),
written whole -- a new file synced, renamed over, the directory synced --
under the root's lock before the node is asked anything, and refuses
another address as the bucket's root does. A root from before has none:
its next start writes it.

*The shell* (T2). `fennec archive --tenants <node> s3://…` runs the session
at the server's timings, its images' scratch in `$TMPDIR`; `restore`,
`verify` and `prune --tenants` take `root::restore_all`, `verify_all` and
`prune_all`; a restore of one tenant's line opens the root at its parent
prefix, lists the tenant's records (one LIST) and reads a later line's
`began`, and says where one began before it goes on -- a courtesy, never a
refusal, nothing said where the root is not there or cannot be read.
`--archive-every` sets `Archiving::put_every` for one database's line and
a root alike, 1 s as the server's, and is refused with a directory, which
syncs every 250 ms. Its cost, recomputed from section 4.1's prices and
counts, did not move: a tenant written every second all month is 2 592 000
segments, 4 320 rollups, 720 images and 720 prunes of about 6 LISTs and 4
GETs, $13.01 on S3 ($11.71 on R2 past its free tier), and $1.34 ($1.21) at
10 s.

*Costs, measured* (`MemObjects` counting each call, 14 December 2026): an
idle root renews at 5.55 to 5.65 requests a renewal -- 33 to 34 a minute at
the server's timings, a lone fence's -- at 1, 100 and 1 001 tenants alike,
and no tenant's line is read; a takeover after a crash reads 12 requests a
line, 13 with a note, after a clean stop none, and the predecessor's claim
once; the settle pass is 2 LISTs a line. A busy
tenant costs what any archive's segments cost, **estimated** at $13.01 a
month on S3 at one segment a second, the server's own line's figure. Each
takeover reads the predecessor's claim once, which the refusal of another
node reads too: no request more.

*Bytes* (arm64, unstripped release builds in one target dir, `size -m` and
`nm -n` extents by module). The session links into `fennec` once the shell
runs it: its stripped `fennec` (`--profile cli`) grew 83 472 bytes, its
`__text` 79 744 -- by symbols the session 39 180, the root 16 228, records
5 172, std's collections over the session's types 19 051. The server links
none of it. T1's +19 968 bytes of the server's `__text` went to the lazy
view, the chain and the line's kind, every one called, and to a stable
sort of a listing's triples, two copies: one sort took 2 560 off, and T2
took the sort out -- a listing is ascending by its keys' bytes and every
number in a key has a fixed width, so newest first is the listing reversed,
each run of equal numbers put back (`read::newest_first`, held to the
stable sort by `read::tests`) -- 3 136 more: 5 600 020 at main, 5 619 988
with T1, 5 614 292 now.

*Layout.* The root's keys and records -- `.node/`'s fence, its `.start`s
naming their predecessor `after`, `.node/lines/`, `.node/ends/`, a
tenant's first line and a later one, their `presence-` notes -- are held
by the line's golden and fixture (*Its layout across releases*, above):
two generations of the root's archiver, the first holding `acme`'s line,
which the node said gone then back, `beta`'s, `beta`'s second, begun on
a history that does not lead from its first, and `gamma`'s, which the
node said gone and never back, a manifest -- its lines' words `back`,
`none` and `gone`, each a form of the record -- and the root's `.end` at
its clean stop; the second renewing once and going on with `acme`'s
line. Restored to a moment, `beta` comes from its first line before its
second began and from its second after, and `acme` at the moment the
node said it gone is passed over, as `gamma` is from then on. Under
`.node/lines/`' `made` renamed on both sides, and under the manifest's
`gone` spelled otherwise on both sides, both tests fail.

*Rejected.* A fence a line with a lease of minutes still grows with
tenants and leaves every tenant unarchived for minutes after a crash; a
sync tool copying a directory has no single writer; one object a round
across tenants is a later optimization, which (b)'s keys leave room for;
reading each line's ranges off the root's `.start`s alone would make no
tenant's line readable without its root. Naming a later line by its
history, as a directory does, would give no order without reading every
line's records: a number is the order, from one listing.

### R2, measured

The S3 design's appendix A.10, in short (its A.9 holds the raw figures). Run
with the owner's token, scoped to one test bucket (location hint `eeur`), from
a home connection in Turkey on 13 and 14 December 2026, before and after train
#855; no workflow of this repository holds R2's keys, so it is run by hand.

- *What R2 answers.* Every conditional as the line needs it: a create-only PUT
  200 and again 412, `If-Match` with a wrong ETag 412 and its own 200, a
  CompleteMultipartUpload with `If-None-Match: *` 412 onto a key there and 200
  onto a new one. `If-Match` on a deleted key is 412, where S3 answers 404 and
  MinIO 200: the fence sends none. Eight racers onto one key, a hundred
  rounds: one 200 every round, and in one round two 429s where the rest were
  412 -- a throttled create, read as neither taken nor ours and sent again
  (above). R2 refuses a signature over `host:443`: the client signs the host
  without a default port. A 4 KiB PUT took 305 ms at the median and 952 at
  p99 from there, a segment's put well inside `--archive-every`'s second.
- *What it lists.* R2 lists a key as if it ended with a byte between `9` and
  `:`, so a key that begins another, its next byte at or below `9`, comes
  after it, where S3, MinIO and SeaweedFS put it first. The line's first
  layout claimed a generation at `gen/<g>`, which its records begin with: the
  client refused R2's listing of `gen/` as out of order, and the section 10
  recipe's second start waited on it for good, saying only that it read the
  generations.
- *The fix.* The claim is `gen/<g>.claim`, so no key a line writes begins
  another and both orders agree on every line; the fence keeps the error it
  waits on and every wait says it; the stand-in and `MemObjects` list in R2's
  order unless a test asks for bytes. The recipe on R2 after it, plain and
  sealed: rows 100, 100, 200 and 200, ready 4 s after a `docker stop` and 38
  to 40 s after a `docker kill`; `fennec verify` of the line fetched and
  checked 11 objects, and `fennec restore` gave a file holding the 200 rows.
- *The client stays strict.* A listing out of byte order is refused, never
  read in R2's order: a line's keys are never out of it, and a listing that is
  holds an object no line wrote under the line's prefix.

## Change data capture

**`/_changes` reads the writes on disk, documents and all** (`cdc.rs`,
`fennec-server --cdc`; a primary's feed with `--replication-token`). A
subscription keeps a query's rows and is reseeded past its ring of ids,
which holds no documents; change data capture has to see every write once.
So it reads the records the feed keeps for replicas (`Feed::changes_after`:
from the record holding the write after the cursor, where a replica is sent
an image) and has the engine read them out a write at a time
(`Database::changes_in`, native only): numbered as the counter numbered
them, each document by its collection's schema as the database knows it or
as a create among the records made it. `since` is the last write a
consumer has and `Fennec-Next` the last one an answer holds; a cursor inside
a block's record goes on after the write it names. `Fennec-Seq` on every
answer is the last write the database holds (`Feed::seq`, read after the
page, so never short of it), on disk or not and of the collections the
stream leaves out: a `Fennec-Next` that has reached it has every write
there is, where an empty page alone could not tell a consumer that had
caught up from one whose writes were not on disk yet, and Kestrel's
worker waited out 600 ms of empty pages to be sure. Only what an fsync
covered is handed over, a cursor the feed no longer reaches is answered 410
with the first `since` it does -- never with writes missing -- one past the
last write 409, and `wait` waits on the feed's `Condvar` for a write. A
scoped token is refused: its filter could not hold back the deletion of a
row it never saw. A consumer with no state of its own has the server keep
where it is (`/_changes/consumers/<name>`, rows of `_consumers`, made by a
`POST` at the last write on disk or the `since` it names -- read from
"now" each time, it missed what came between two reads -- and moved by a
`PATCH` of `since` alone), each write at least once. A `POST` of a
consumer that is there writes nothing and answers 200 with where it
stands, for no `since` or one at or behind it: that is where a new one
starts, as Kafka reads `auto.offset.reset` only for a group with no
committed offset. A `since` ahead of it is 409 naming its place
(`cdc::ahead`): it is a commit sent as a `POST`, as every commit was
before, and answered 200 an older client -- the Python SDK's, the recipes
of the time -- read the same page for ever, told nothing (a review ran
50 identical pages). The `POST` was the commit too, and one with no body moved a
consumer that was there to the last write on disk: a relay or a follower
making its consumer at each start, the natural way to write one, skipped
every write made while it was stopped -- found writing the recipes, whose
pages made a consumer only where `GET /_changes/consumers` listed none.
Answering a consumer that is there 409, as Redis's `XGROUP CREATE`
answers `BUSYGROUP`, was rejected: every caller takes that error for a
success, and one making its consumer from the first write (`{"since":
0}`) would fail every start but the first; a caller that must know it
made the consumer reads 201 from 200. A `PATCH` of a consumer that is not
there is 404, never a make, so a commit racing a `DELETE` makes none
again. Both run under the write lock (`cdc::changed`), which refuses each
on a following database -- its consumers are its primary's, and a `POST`
of one that is there, writing nothing, had passed there, leaving a relay
pointed at a replica to fail at its first commit -- and wait for the file's
durability before the answer even where they wrote nothing, so a consumer
another request made a moment before is not answered as there before its
fsync. Each answers where the consumer stands after it -- a commit past
nothing but cursors writes nothing and leaves it where it was, which
reads the same writes, and answered as sent it named a place no list and
no later `POST` found -- and `Fennec-Seq`, so a read sent after it
(`Fennec-After`) to a replica finds the consumer as it left it. A `since`
is taken up to the last write the database holds (`change_seq` under the
lock), as a read's cursor is (`Tail::Ahead`), not the last on disk: the
feed drops chunks by size whether or not they are on disk, so a 410
names `oldest - 1`, which may be ahead of the disk, and a commit held to
the disk refused the one place the consumer was told to go on from. Taken,
the commit's row lands after it, a read from it waits for the disk, and a
crash hands the writes after it over again, never skips them. On a tenant
node a consumer's write is the tenant's (`consumer_write`): held against a
move's freeze (`Tenant::enter`) and told to come back (503) while the
tenant is frozen or its lease is out, then asked of the lease as it is
answered. Run past the gate, one sent during a move landed on the source
after its export and was lost at the flip, and a make lost so was made
again later at the last write on disk, past every write in between. The
stream leaves `_consumers`' own writes out, and every collection of the
server's own with them -- each whose name starts with `_` (`declared::own`):
`_idempotency`'s keys, `_migrations`' records, `--follow`'s `_follow`, a
hook's keys -- the
cursor going past them, and a `wait` waits on past them rather than answer
nothing at once, while a commit to where nothing but those were written
since the consumer's place writes nothing (`unmoved`, the change ring's
`changed_collections_since`): a sink that committed every answer
committed its own commit's empty answer, 30 000 fsynced writes in a few
idle minutes. What a page or a consumer is asked with is read or refused
(400, `cdc::unread`, `since_in`; [http.md](http.md#what-a-route-takes)): a
page's query string is `since`, `consumer`, `limit` and `wait`, each once,
and a consumer's body `since` alone. With `since` misspelt a page began at
the last write on disk and its reader took every write before it as read,
and `{"sinse": 0}` made a consumer there, past every write it was made for;
`collection=orders` was passed over, each line naming its own. `since`
beside `consumer` is a page read from elsewhere once, the consumer left
where it stands. A consumer is no row, so an `If-Match` on one is refused
rather than passed over ([http.md](http.md#row-tags)). A feed kept for it
alone has no token (`Replication`'s
token is an `Option`: an empty one matched an empty `Bearer`). Keeping it
cost nothing measurable, 16 400 single puts a second over HTTP either way,
and 9 000 rows of 128 dimensions read back at 283 000 a second.

## Fennec-After

**A read can wait for a write on a replica** (`after` in `lib.rs`,
`Hub::reached`). A write's answer carries `Fennec-Seq`, the change it left
the database at -- a field of `Response`, written into the head with no
allocation -- and a request sent with `Fennec-After: <n>` is served once
the database holds change `n`, or answered 504 with where it stands after
`Fennec-Wait` (5 s, 30 at most): never from before the write. A replica's
applied records reach the hub through `Database::apply`'s watcher, so the
wait is the hub's, told of the records landed however `apply` ends -- a
panic after one landed too (`Waking`, [engine.md](engine.md#blocks)) --
and woken by the write that reaches its change alone ([below](#waking-at-the-change)). Held back, a replica answered a read
without the header from before the write and with it after 300 ms, as the
test holds it. It costs the server nothing measurable -- 37 500 puts a
second against 37 700 from a client that does not parse headers -- while
Python's `http.client`, parsing one more, went 18 200 -> 17 900. Only a
request `handle` would take past its token waits (`admitted`: the MCP
endpoint's own checks where it goes there, `authenticate` elsewhere, and
before either `route_tenant`'s token and tenant); a refused one goes on to
`handle` at once, refused and counted by `audit` as any. On a single
database the wait ran first: a guessed token held a thread for up to 30 s,
enough of them every one `--max-connections` allows, and its 504 said
where the database stood. Every other wait already came after its token
-- a held claim is planned only past `authenticate`, `/_changes` and a
subscription ask first, a replication stream its own token, `/_admin/` the
admin token -- and the router forwards what the node refuses at once
(`tests/token_first.rs`, fennec-shard's
`a_refused_token_waits_for_nothing_through_the_router`: each refusal asks
30 s for a write made only once it is in, so one that waited would be the
wait's 504, never 401). A request without the header asks nothing more:
`make requests-bench` in ABBA turns against main kept every p50 and its
rates within 0.5%. A subscription and `/_changes` wait the same way: the
stream in `sse::serve` once its token, its tenant's stream slot and the
database's `--http-max-streams` slot are taken, and before the shape is
read -- a collection the client made may not be on the copy yet -- and
before the head, so its 504 is a read's and a router's replica path sends
it home; `/_changes` once its token, a scoped token's 403 and a feed are
asked, holding a stream slot as its `wait` does. Both came before the
wait: on a single server `GET /t/changes` sent `Fennec-After: 999999` and
`Fennec-Wait: 300` was seeded at once where `/query` was 504 after 0.31 s,
and through a router a stream marked by Go's `Read()` or .NET's
`AsRead()` -- a router sends a marked request near whatever its route --
seeded from a read replica behind the client's own write, or left on the
branch a failover abandoned, and a page's `Fennec-Seq` behind the write
read as every write there is. A stream resumed with `since` waits too:
`since` is the stream's cursor and the header the client's position, and
`since` alone asks no wait -- a primary that lost writes in a failover
never reaches a cursor of the old branch in its history, and reseeds as
before. The server writes no `id:` line, so no client sends
`Last-Event-ID`. A page waits for the change to be in the database, not
on its disk: its `Fennec-Seq` is never behind the write, and the write
comes on a later page once an fsync covers it (`/_changes`' own `wait`
waits for writes after `since`). A marked stream on a copy that has not
caught up, or refused another lineage's primary, is 503 before any of
it, as a read is, and one open as the copy deletes itself ends with the
hub (`release`). Go's `Subscribe` and .NET's `SubscribeAsync` take a
stream's 504 near as a read's (`toldBy`, `SentHome`): home's position
taken and the stream opened home unmarked -- an error, every stream near
after a write lost in a failover was refused for good. `Hub::after_waiting`
counts the requests in the wait, what the tests wait on before the write
comes: `tests/replication.rs` holds a stream, a stream resumed and a page
on a replica whose follower is halted, each seen waiting, then served
with the write, and 504 past the wait; `tests/token_first.rs` each refused
at once with the header, and a good token's stream answered by the wait
(its `ask` reads to the end its head names, so a stream served instead
fails rather than hangs on its keep-alives); fennec-shard's
`a_marked_stream_after_a_write_waits_on_the_replica_or_goes_home` a
stream and a page going home past the replica's wait, and a stream
answered by the replica once it catches up, home cut off; Go's
`TestAStreamAfterAWriteWaitsForItOnAReplica` and .NET's
`AStreamAfterAWriteWaitsForItOnAReplica` a real replica's stream after a
write it cannot hold -- its link to the primary through a proxy the test
cuts -- answered 504, and seeded with it once healed -- each failing with
its wait taken out. A stream's head names where the database stood
as it opened, as an answer does: `Fennec-Seq`, the change its seed is at
or after, and `Fennec-History` where the database has a history of its
own -- read under the lock the shape is parsed under, no lock of its own
-- so a client re-running its reads near while the stream stays home
sends them after an event's `seq` of that history, which a number alone
does not name across a failover (`tests/replication.rs`, a primary's and
its replica's head; `tests/changes.rs`, the root's naming none). The head
carries every answer's CORS headers (`cors::push_into`): it wrote the
origin alone, and a page on another origin could read no header of it.
Without the header a stream and a page look for
it once, as a read does: `make requests-bench` in three ABBA quartets
against main, a row by id 0.021-0.022 ms p50 against 0.022, a put
0.021-0.023 against 0.022-0.027, eight clients' rates inside main's
spread (by id 136-147k a second against 126-145k); a subscription opened
to its seed of a row, its head naming its position, 1 000 opens a side in
each of four ABBA runs a build: over a database with a history of its own
245.2-251.2 us p50 against main's 250.6-254.6 (the root's, no history
written, 248.1-251.6 against 251.0-254.4), and sent after a change the
database holds already 247.8-252.7.

### Waking at the change

A request waiting for a change is listed by it (`Hub::reached`,
`Reaching`) and parked; a write wakes the ones whose change it reached
(`Hub::reach`) and no other -- an image, a load or a compact (`notify`),
a close and the one shutdown wake them all, each left listed
(`Hub::wake_all`), and each looks again at a tenth of a second besides
(`POLL`), as it did: an image adopted at the same change moves no
counter. One its change woke is listed on past every change, so one
whose look finds the change on another history is woken by an image, not
by each write after. Listed before its first look, a request misses no
write: one landing between a look and the park finds it listed, and one
before it is in what the look reads. As first written, a wake of them
all took each off the list, leaving it to its poll: a read woken by an
image landing below its change, then by the write reaching it, was
served 102.5 ms after that write, where main's `Condvar` woke it at the
write (the review of #706). With none waiting a write pays an
atomic's load. They waited on the streams' `Condvar`, each woken by
every write to look again under the database's read lock, and a copy
behind -- what makes reads wait on it -- applies a message a write under
`--sync always`, hundreds a second: in P6's soak (2026-11-29) the copy
fell seconds behind while every read sent to it with `Fennec-After`
waited out its 5 s, and the diagnosis named it a possible amplifier.
`examples/after_waits.rs` measured it, a primary and its copy in one
process, four writers, each write fsynced, N reads waiting on the copy
for a change it never reaches (8 s a round, macOS on 8 cores, two
binaries in ABBA turns, the host's load 7.5 rising to 31 -- builds
beside it, and the 400 threads woken at every write themselves -- so the
rates are noisy and the CPU, the process's own, is the figure):

| reads waiting | woken | copy's writes/s | CPU s/s | involuntary switches/s |
|---|---|---|---|---|
| 0 | every write (main) | 191, 194 | 0.05, 0.06 | 990, 930 |
| 400 | every write (main) | 178, 186 | 1.75, 1.81 | 88 400, 85 800 |
| 0 | at the change | 103, 197 | 0.05, 0.05 | 650, 900 |
| 400 | at the change | 134, 212 | 0.09, 0.09 | 4 670, 4 760 |

Main's 400 reads took 1.7 of a core a copy applying under 200 writes a
second, 24 us a wake; P6's applied 745 a second. Woken at their change
they cost their polls, ten a second each. The tests make the poll two
minutes (`Hub::poll_ms`, `cfg(test)`), so a wake missed is a request not
served in their 20 s rather than one a poll serves.
`sse::tests::a_waiting_read_wakes_at_its_change_alone` holds it: a read
waiting for change 1 000, 200 writes short of it each given 2 ms to wake
it, does not look -- woken by each, it looked 200 times in 3 ms -- and
the change serves it; with the change's wake taken out of `mark`, it is
not served. `a_waiting_read_stays_listed_past_an_image` holds a read
woken by an image landing below its change and served by the write
reaching it -- unlisted by a wake of all, it was not -- and one woken by
its change on another history that looks at none of 200 writes after
and is served by the image that brings it.
`a_read_answered_leaves_nothing_listed` holds the list empty once every
read is answered -- at its change, by an image, past its wait, at its
first look: a request unlisted under its change alone, not past every
change where its wake listed it, stayed listed for good, every later
image, load and close waking it, and every one of the review's tests
passed so.

## A stream's history

**A stream resumes on its history, which an unclean open forks**
(`Database::fork_if_unclean`, `sse::resumes`, `History::holds`). A change
stream (`GET /<c>/changes`) is sent a write before its fsync: under
`--sync <ms>` and `off` by design, and under `always` too in the moment
between the write's commit -- which notes it in the ring and wakes the hub
under the write lock -- and the fsync that runs after the lock
(`Database::flush`'s durability, `refusal_durability` holding a refusal,
not a stream). A power loss can then take changes a stream already had,
and the server, back at an older change, numbers its next writes with
them. Found by the simulator as F3 ([simulation.md](simulation.md#f3-a-servers-lost-changes-numbered-again-under-a-streams-cursor)):
seed 317 came back at 690 from 694, numbered its next writes 691 on, and
an app's stream that stood at 693 resumed with `since=693` at 696 and was
answered from the ring past 693 -- never told of the new 691 to 693,
holding the lost writes and lacking the new ones for good.

*The owner's choice, and the one rejected.* A stream that sends only what
is on disk, as replication ships, would have held every live stream back
by up to `--sync`'s interval (250 ms by default), and under `always` by a
write's fsync; rejected for that latency, under the rule that a feature
costs no performance. Instead a stream's cursor names the server's run, as
`Fennec-History` names a history across a failover, and a resume from
before a lost tail is seeded again. It costs a request and a write nothing.

*The run is the history.* A power loss that took an answered tail is to a
stream what a failover is to a copy on the old branch: the database it
resumes on holds other changes under the numbers it has. So the file's
history forks where the file came back (`History::fork_id` keeping the
lineage), with no record kind of its own: a history record (kind 8,
frozen) and a close's mark (kind 14, frozen) carry it. Before choosing it,
what a fork does to each reader of a primary:

- *Replicas* are shipped only what an fsync covered, so a replica stands at
  or before the change the file came back at, and `History::continues`
  goes on from it as from a promotion's fork; the stream's head hands it
  the new lineage (`judged!`).
- *An archive* (`Archive::hello_with`) is a replica's reader of the same
  feed: it stands at or before the fork, continues, and writes the new
  `history` file once, synced before the writes after it.
- *A line in a bucket* takes a new lineage as a promotion's, a
  `history.g<g>.<n>` object (`Writer::history`, `HISTORY_MOST` 999 999 a
  generation); a bucket home is held to the line's end before its run is
  settled (`Held::check`), as before a `--promote`.
- *A router* keeps the history of a tenant's last failover
  (`Directory::history`), which the copy promoted next must hold; a
  lineage only grows, so it still does.
- *`/_changes`* reads only what an fsync covered (`changes_in`): its
  cursors stand at or before the fork, and no consumer meets it.
- *`Fennec-After`* gains: a client whose write the power loss took, sent
  after it with the history its answer named, is answered 504 at once --
  the change is on no history the server holds -- where it was served from
  a database holding another write under that number.

A router's directory, which only routers follow and only by replication,
takes no run (`settle_history`'s `runs`): no note. Its open forks it where
it did not stop clean, as any open that writes a file does, and the
routers following it go on across the fork as across a promotion.

A stream open across a promotion, or across a follower's hello that
promises no image, goes on: the fork is made at the current change, so the
histories agree up to its cursor and nothing it was sent changes. Its next
resume past the fork, naming the old history, is seeded
(`sse::resumes`).

*When the run changes.* Only at an open that cannot tell its last writer
stopped clean: the file ends neither with a close's mark nor at an image's
end with nothing after it, and holds a record (`Database::stopped_clean`,
from the load's walk: the whole file ends where the last whole mark or the
image does). Every open that writes such a file forks it, before anything
it writes (`Database::fork_if_unclean`, called by `fs`'s writing opens): a
server's, a node's tenant's, a tool's, the native library's. Forked by the
server alone (`settle_run`), the first version of this left the state to
whoever opened the file first: a start that cut a torn tail and stopped
before it settled its run -- an address not yet bound, a bucket home
refused, a plugin that did not load, each `exit::now` -- or the shell or
`fennec import` opening the file and closing it, or writing and closing
it, ended the file with a close's mark, the cut's or the drop's, and the
next start read a clean stop (review of #873, held by
`fs::tests::a_file_that_did_not_stop_clean_forks_at_the_first_open_that_writes_it`).
Forked where the file came back, not after such a tool's writes, which
numbered changes a stream may have had. Where the open cuts a torn tail,
the history record goes in the mark's write, between the mark and the head
past the end (`FileSink::cut`'s `then`): on the disk before the mark's
kind byte is, so no state a power cut leaves of the cut ends with the mark
alone; else it is appended and fsynced (`FileSink::kept`), before the
database takes the sink, and the close marks the file after it though
nothing else was written (`MARK_AT_CLOSE`), so the next open finds a clean
stop on the forked history rather than forking again at every open. A
following file -- a replica's -- forks not: its primary sends it again what
it lost, as it was. A role read off the file goes by the history it held
(`Database::history_found`): a copy made to follow takes its primary's
lineage as the file had it, not a fork no primary holds, which would cost
it a whole image (`tenants::tests::a_file_a_crash_left_follows_the_lineage_it_held`).
A server's `settle_run` takes the open's fork (`forked_on_open`) and forks
no second time; a sink no file is, a simulation's, is forked there. An image alone is a file written whole and renamed into
place -- a tenant moved to another node (`Tenants::import`), a restore, a
writer at rest's compact -- which lost nothing; read as unclean, a move
forked its tenant's history, which a node's archive holds it never does
(`node_archive`'s `a_tenant_moved_between_nodes_goes_on_in_each_nodes_archive`
failed so). A server's stop ends the file with
one after its last sync and checkpoint, and syncs it (`Database::close_log`,
the one shutdown's and a node's for each open tenant); a file's sink
writes one as it is dropped, a tenant's idle close among them. That alone
would not do: a power loss that takes every write of a run -- under `off`,
all of them since the last stop -- leaves the file ending with the last
stop's mark, read as clean, and the history kept whose changes the
streams were sent past. So a server opening a file that did stop clean
writes its history record again and fsyncs it before it serves
(`Database::note_run`), by the file's own fsync (`Sink::sync_direct`): the
log's first sync would have made a read-only tenant's 260 KB sync log at
each of its opens on Linux. A rewrite of a running server's file -- a
checkpoint, a compact under the lock or beside it -- writes the note again
after its image, in the side file it renames into place, so with no fsync
of its own (`Database::note_after_image`), and beside the writes before the
head's patches, which flush what is buffered. The note's cost is its
bytes, 10 at the root's history: once a run, in the file after the gate's
setup (`file_before`, 32 -> 42 in each workload), and once a compact
(`io-compact`'s side file, 2 139 997 -> 2 140 007 bytes written); and a
write call of its own where nothing is buffered as it goes in: a compact
beside an idle database finds its side file flushed by the rounds before,
and `io-compact` counted 5 -> 6 write calls with the note before the
patches as after them. And its fsync: a node opens
an idle-closed tenant on the request that names it, and that request
waits for the note's fsync too. Measured on a 1 000-row file
(`fs::open_serving`, then `note_run`, 200 opens, release): in a Linux
container, the open's p50 116 us and the note's 345 us (fdatasync);
on macOS, 587 us and 4.25 ms (`F_FULLFSYNC`). Held by the sink until the
run's first append, a read-only run would pay none; not built here: the
database counts the note among its appended bytes, where its stores place
the records after it, and every path that lands a write would have to
write it first, under the write lock. A promotion notes
its run as it forks. The file then ends neither with a mark nor at an image while the
run writes it, whatever a power loss takes. A clean stop and start keeps the
history; every `--sync` forks at an unclean open, `always` too, since its
stream also sends before the fsync. A close's mark a power cut tore is
read as unclean -- a fork nobody needed, which costs a stream nothing -- and
so is a crash that lost nothing: a stream at or before the change the file
came back at resumes on the new history as before.

*How the cursor carries it.* The last part of a seed names the history its
`seq` is of after its rows, where it is not the root's:
`{"seq":42,"rows":[...],"history":"2-..."}`. After the rows, so the head a
browser reads a part by without parsing its rows (`seedHead`'s pattern)
and the end that says `more` stay as they were; an older client parses it
as before. A stream resumed with `since` names it back in `Fennec-History`
-- the header a read sent after a write names the write's history in,
already allowed by every CORS rule and exposed on the stream's head -- or after the cursor, `since=<seq>@<history>` -- and
`sse::resumes` goes on from the ring only where `History::holds` that
change, under the lock that reads the subscription: a history up to where
its successor forked, the current one up to now. Else the stream is seeded
as a new one is, the replica letting go of what the server lost. Beside
`Fennec-After` the header is the write's, and the cursor's history is read
after `since` alone: Go's `Subscribe` and .NET's `SubscribeAsync` send
`Fennec-After` with the write's history on a stream near, so a resume of
theirs could name its cursor's history nowhere else, and was seeded again
past any fork -- every resume of a replicated tenant (review of #873). Their
events carry the seed's `History`, which the caller sends back after the
cursor. The sync's runners send the header: a server from before reads
none and resumes as it did, where it refuses a `since` it cannot read as a
number, which a rolling upgrade would meet. A stream resumed from the ring
is not told the history it goes on on: a cursor at the very change a fork
was made at resumes across it naming the history before, and its next
resume, past that history's end, is seeded once more -- a seed a client a
fork, which loses nothing.

*A client that names none* is read as on the root, held up to the change
the first history forked at: it is this database's own, where
`History::continues` takes the root as no proof across databases. That is
the safe reading, not today's: a resume is seeded again where a cursor
may be past a lost tail, which an old client against a server with
replicas (on a history since its first replica) meets at every resume. A
seed is always a server's answer to a resume -- a ring overrun gives one
-- so no client breaks; one from before resumes as it did against a server
that never forked. Read as today instead, every client from before would
keep F3 for good.

*The replica keeps it* per shape in `_sync_history` (`collection`,
`history`, its id the shape's row), written in a seed's block alone: a
field of `_sync_shapes` would have been written with every change's
cursor. The native sync (`fennec_abi::sync`) and the browser's
(`web/fennec.js`) read it as they load and send it where they resume; a
leader tab hands a new tab its seed naming it. Both runners pass one
scenario: a seed naming none resumes naming none, one naming a history
resumes naming it, across a drop and a restart, and a seed naming another
moves it.

*What else reads a stream.* Live queries over a replica follow its stream.
`FennecHttp.live` and `subscribe` open every stream with a seed, and a
scoped token's stream is seeded again at every resume, so neither resumes
past a lost change.

*Held by* `History::holds`' test (`a_stream_resumes_on_what_the_history_still_holds`),
`fs::tests::a_run_stops_clean_only_by_its_close` (a stop's mark, the note
on disk before any write and no sync log begun, a crash's write and a cut
back to the note both unclean),
`fs::tests::a_file_that_did_not_stop_clean_forks_at_the_first_open_that_writes_it`
(a start killed after its cut, a tool's open and close in memory or mapped,
a tool's write and close, each forked where the file came back; every state
a power cut leaves of the cut read as torn still or forked),
`replication::tests::a_run_forks_only_where_its_file_did_not_stop_clean`
(one fork, the open's; a killed start and a tool after it),
`tenants::tests::a_file_a_crash_left_follows_the_lineage_it_held`,
`sse::tests::a_stream_resumed_past_a_lost_tail_is_seeded_again` (the
header, and the history after `since` beside `Fennec-After`), Go's and
.NET's tests of a seed's history, the scenario above in both runners, and
the simulator: the sync subject draws a server's power loss for every seed
again, seed 317 pinned.

## Sealed archives

**An archive and a backup can be sealed** (`seal.rs`, `fennec key`,
`--key-file`). A copy in a bucket is out of reach of the disk's
encryption, so with a key every archive file and a backup file is
ChaCha20-Poly1305 (`crypto.rs`, RFC 8439's vectors, every case of
Wycheproof's, and 2 000 random cases against node:crypto): ChaCha20 over
AES-GCM because it has no secret-indexed tables in software, Poly1305 in
26-bit limbs. Each file is sealed under a key of its own, its frames under
random nonces with the tag before them, their place and last-ness in the
AAD (below); an image, the history and a tenant's presence are sealed whole
(`open_whole` refuses a file cut short), a segment a frame for each batch
of writes, whole records in each and a mebibyte at most, so a crash cuts
off a frame as it cut a record (`open_appended`, the segment's `sealed`
state). A frame's length is under no tag: changed, the bytes then read as
its tag are not it and the frame is refused, unless the length now runs
past the segment's end, which is a frame cut short there and nothing tells
from a crash's -- a verify then counts the bytes from it on as torn, as it
would in a segment whoever can write the archive had cut; so with the
magic's version byte set back to 2 or 1, or the tenant's name made longer,
which reads the first frame from further on, its length past the end: the
file one of no frame, as if cut after its head, a head no tag vouches for,
which no reader holds a file to until a frame opened
(`a_bit_changed_is_refused_unless_a_length_then_runs_past_the_end` walks
every bit of a file; the archive's own test changed its segment's middle
byte, wherever the run's flushes had put it, and failed the run that put a
length there). A file of the other kind than the archive is refused, and
whatever is about to write one -- an archiver, a backup into the directory --
is refused first, held to the kind the archive is by the head of its
`history` or, where it has none, of its newest image (`Archive::history`,
`Archive::alike`). An archive of backups alone has no `history`: an archiver
given no key wrote the rows in the clear beside sealed ones, and a backup,
which looked at nothing, put a plain image into a sealed archive or the
reverse, after which no restore read either
(`an_archive_is_written_sealed_or_plain_as_it_is`). A node's root is held to
its key as a whole before the node is dialled (`node_archive::held_to_key`):
given none, one sealed line refuses it; given one, a line that opens is
enough, a root being sealed whole or not at all, and one that does not open
beside it is its tenant's alone, left as it is. Gone on with, a sealed root
whose archiver lost its key left every tenant it knew as it was and wrote
each new one in the clear, one given another key sealed the new ones apart
from the rest, and no one key verified the root after
(`a_root_is_held_to_its_key_before_anything_is_written`). The refusals name
the flags of both, `--key-file` and a server's `--archive-key-file`
(`archive::KEY_FLAGS`). About
400 MB/s either way on one core. The live file stays plain -- mapped and
read in place -- for the disk to encrypt. A checksum a record was measured
and not taken: hardware CRC32C was 45 ns of an 840 ns put at 530 bytes, 357
at 3 KB, under the write lock, and the browser has no hardware CRC.

**A file is sealed under its own key, and each frame's tag covers the one
before it** (`FENECSL\x03`, `seal::begin`, `seal::Frames`). A file begins
with the magic, its id -- 16 bytes of the system's randomness, refused
without it, as a nonce is -- and what it is (`seal::Binding`, below). Its
frames are sealed under a key of its own, HChaCha20 (`crypto::hchacha20`,
draft-irtf-cfrg-xchacha's construction and vector) of the id under a key
made from the key for that alone -- HKDF-Expand's of the key, never the key
itself (below) -- and each frame's AAD is the tag of the frame before it --
the first frame's, the file's whole head -- then its place and whether it
is the last. Three things 1.0's security review found in version 2 close
so:

- *A frame spliced across a cut.* Version 2's AAD was the file's id, the
  frame's place and its last-ness. A segment's last frames cut while its
  archiver was down, the archiver going on from the last whole frame sealed
  new frames at the places the cut ones had -- often batched otherwise, the
  lengths in the clear -- so an old frame k and a new frame k+1 opened
  together, writes dropped or doubled in the segment's middle. With the tag
  before it in its AAD a frame opens only after the frame it followed, and
  only a run of whole frames from the head does: the old ones or the new,
  which hold the same writes as far as both go (`position` goes on from the
  last whole frame's tag, `open_appended`'s `next`). What remains is a
  file cut at a frame's edge (below).
- *A nonce among every file's.* Every frame of every archive, backup and
  tenant took a random 96-bit nonce under the one key, with no count: a
  repeat -- which gives away the two frames' XOR and Poly1305's key for
  that nonce, every tag under it forgeable -- was a 2^-32 chance at 6.1e9
  frames, about 70 days of 1 000 frames a second, and 0.6% a year at 10^6
  a second across a node's tenants. Under a key of its own a nonce can
  repeat only among one file's frames: 2^-32 at 6.1e9 frames in one file,
  even odds near 3e14. A segment closes at 64 MB of writes, each frame a
  whole record of 8 bytes and more, so it holds at most some 2^23 frames,
  a chance below 2^-50; an image is a frame a mebibyte. Two files share a
  key only where their 128-bit ids do, 2^-32 at 2^48 files. The nonce stays
  random, never a count: a place is sealed again after a cut, as above.
- *A frame's length cast.* `seal_frame` wrote `plain.len() as u32`, and a
  segment sealed each batch of writes as one frame whatever its size: a
  `W` message carries a mebibyte of records at most (`replication::MESSAGE`),
  but a longer record goes alone, so a single record of 4 GiB -- a block's
  writes -- would have written a wrapped length, and nothing after it
  opened. Not reproduced, no test allocating 4 GiB: settled by reading. A
  frame is now a mebibyte at most (`seal::FRAME`, `Frames::seal` refusing
  more, its length checked), a batch going out in frames of whole records,
  and a record longer than a frame in frames of its own, beginning one
  (`Segment::write_by`). A crash between those leaves the record cut short
  after whole frames: `position` cuts it where it began, a frame's end
  (`seal::open_appended_to`), and `verify` counts it as the last segment's
  torn tail (`a_batch_goes_out_in_frames_of_whole_records`, at frames of
  256 bytes).

**A file's key is never made under the key itself** (`seal::FILE_KEYS`,
`Key::of`, `seal::file_key`). Version 3 as first made sealed a file under
HChaCha20(key, id), the id read from the file, while the same key seals
version 1 and 2 frames with ChaCha20 itself -- the one finding of 1.0's
review of version 3 that held it back. A ChaCha20 block is the 20 rounds
over the constants, the key, the counter c and the nonce N with that state
added back; HChaCha20 of c || N is the same rounds' words 0-3 and 12-15 with
nothing added back. So a block's keystream, its words 0-3 less the
constants and 12-15 less (c, N), is HChaCha20(key, c || N): bytes 0-15 and
48-63 of a block of a frame whose plaintext was known -- a string of 127
bytes and more written through the API before an upgrade, or a backup's
first block, its magic, change number and schema -- gave the key of a
version 3 file of id c || N, and whoever could write where archives are
kept, holding a version 1 or 2 file and no key, sealed a whole version 3
file -- any role, archive, tenant, change and rows -- that `unseal`,
`restore` and `restore --tenants` took. `an_older_files_keystream_gives_no_file_key`
does it with a version 2 frame of 64 known bytes: at 4a834627 its forged
image of tenant `xeno`'s at change 99 opened, holding what the forger
chose.

- *What a block under the key had for its input, in versions 1 and 2.*
  Counter 0 under each frame's nonce, Poly1305's one-time key
  (`aead_tag`), and counters 1 to the frame's length in 64-byte blocks
  under it, the keystream (`chacha20_xor`), wrapping at 2^32; the nonce
  12 bytes of the system's randomness -- before 0.2.0, where a descriptor
  ran out, SHA-256 of the clock and the process: never a value anyone
  chose. An opener runs block 0 under any nonce a file names, but only for
  a tag it compares, and opens no keystream before the tag matched: no
  block leaves but those of frames the key sealed. No code bounded a frame
  below 2^32 bytes: `seal_frame` cast its length to `u32` and sealed the
  whole batch, which a record of up to 2^40 bytes could be (`read_message`).
  A constant input whose counter is 2^32 - 1, the review's way, is out of
  their reach only because no frame of 256 GiB was ever sealed, and by the
  nonce's 96 random bits.
- *What version 3's own keys give away.* A file's key runs ChaCha20, so its
  frames' known plaintext gives HChaCha20 of the file's key, which makes
  no key; the key files' keys are made under runs HChaCha20 alone, never
  ChaCha20, so no keystream gives HChaCha20 under it away.
- *So that key is HKDF-Expand's* (RFC 5869, 2.3) of the key, `FILE_KEYS`
  its info, 32 bytes: HMAC-SHA256(key, info || 0x01), the key 32 uniformly
  random bytes, so no Extract. HMAC-SHA256 shares no rounds with ChaCha20:
  what ChaCha20 under the key gives away tells nothing of it, whatever a
  frame's length or nonce, and it is held to RFC 4231's vectors and
  Wycheproof's already (`the_file_keys_key_is_hkdf_expand` holds the
  first block to RFC 5869's SHA-256 cases, so a reader's own HKDF makes
  it). It is made once a key, as the key is read, and a file pays the one
  HChaCha20 it paid.

The derivation's vector, computed apart from this code in Python -- HMAC
and HKDF from its standard library, HChaCha20 written from the draft and
held to its 2.2.1 vector -- is `a_file_key_is_the_one_another_reader_makes`:
the key 00..1f, the id f0..ff, the info `fennecdb sealed file keys,
version 3`, the key files' keys are made under
`b334afb4e085eabd2c6cd511a3ee509a414695c8e2fd8d1f50845a65eb2e47da`, the
file's key `862970b95cd16be8c85c3e3f58f648a77eafd77a3a3a96a3aa0de9fdf0421c09`.

**A file says what it is, and every read holds it to that**
(`seal::Binding`, `Archive::learned`, `Archive::held`). The head names,
under the first frame's tag and so every frame's: the file's role (a
segment, an image, an archive's history, a tenant's presence, a backup),
the archive's id -- 16 bytes of the system's randomness made as the
archive's first sealed file is, and read back from its files' heads after
-- the tenant whose line it is (none for one database's), a segment's
first change, an image's change and time, and an image's archive's start
(`began`). Version 2 bound a file to its id alone, and a write's record
carries no change number -- `writes_in` counts its writes and `entries`
numbers them from the segment's name -- so whoever could write the bucket:

- deleted a middle segment and renamed the next into its name -- one
  beginning at an image's change plus one, which the hourly images make
  common -- and `verify` passed, naming a gap later than where the writes
  went, and a restore to a moment inside it gave a database missing a run
  of writes and holding later ones. A segment's head now says its first
  change, and a name saying another is refused
  (`a_segment_renamed_into_anothers_place_is_refused`);
- copied tenant X's directory, or a line of its moved aside, over tenant
  A's -- every tenant sealed with the one key -- and `restore --tenants`
  wrote X's rows into A's file, which A's tokens then read, or passed A
  over as gone. A tenant's line is read as its tenant's
  (`node_archive::Line::archive`, `Archive::of_tenant`): a file naming
  another is refused by name
  (`a_tenants_archive_copied_over_anothers_is_refused`);
- put an archive's image where a backup was asked for, or a backup in an
  image's place, and each opened as the other: an image has its primary's
  history, a backup a fork of its own. Each is now refused as what it is
  (`an_image_and_a_backup_do_not_stand_in_for_each_other`).

Every reader holds each file it opens -- `verify`, a restore to the end, a
change or a moment, `restore --tenants`, `consolidate`'s assembly, the
archiver going on (`position`, `ends_on_image`), a backup into it
(`leads`) and `unseal` -- and a
directory's files to one another: its sealed files' heads, read without
opening them, must name one archive and one tenant -- the line's, under
`--tenants` -- and their images one start, else nothing of it is read; a
head changed to agree opens nothing, its first frame's tag over it. What
is chosen from a head before its file is read is vouched for by that
file's first frame (`seal::vouched_in`): the archive's id and tenant, from
the first file that has one -- the history's few bytes as a rule -- and
`began`, from the first image's first mebibyte once it is asked for
(`Archive::began_of`). Read from the heads alone, every image's head
edited with the plain `began` chose another line for a restore to a
moment, or passed the tenant over as not yet archived, opening no image
whose tag would refuse it, and the archiver sealed its next images so; it
is refused now (`presence_and_began_edited_are_refused`). The rest need
only agree, each held once it is opened. A
segment cut inside its head, or after it and before a frame, vouches for
nothing and holds no write, and is read as one cut as it was made. A line
read as one database's -- `fennec verify <root>/<tenant>` -- holds its files
to one another, and `verify` says whose they are.

The plain files that choose what a restore reads are sealed or held to the
sealed ones. `began` -- when a line took its first image, written plain by
the prune that lets that image go, which chose the line a restore to a
moment read and whether one before it was refused or passed over -- is in
every image's head, and a plain `began` saying otherwise is refused by name
(`Archive::began`); lost, the images still say it. `presence` -- a tenant
gone and back, which marked a tenant gone, so passed over, by a line
written by hand -- is sealed as the line's other files are
(`Archive::note`, `Archive::presence`); one an archiver before this version
left plain is read only while nothing of its line is sealed in this
version, and an archiver's start seals it first (`Archive::seal_presence`).
So an operator who must mark a tenant gone by hand -- a node lost, its word
never heard -- does it in a plain archive by a line in `presence` as
before, and in a sealed one leaves the tenant's file out of a restore's
output (or moves its lines out of the root): no tool writes a sealed
presence but the archiver.

What none of this covers, and the docs say: a file cut at a frame's edge
opens as the shorter file, which nothing tells from a crash's -- the
archive's own order notices it in any segment but the last (a gap no image
ends, refused; a gap an image ends, named by `verify`), and `verify` says
where the last ends; a middle segment deleted is such a gap; and an older
whole file, or a whole archive or line, put back opens as what it was, the
names and heads holding a file to its place, never to its age. A bucket
that keeps versions or locks objects is what holds an archive to its age.
A plain archive promises nothing against whoever can write it.

*Rejected*: the file's name or path in the AAD, which a sync tool's copy, a
renamed backup or a node archive's directory moved would break where a
sealed file opens wherever it is copied -- the head names the numbers a
name carries, and a tenant, and a reader compares them with the name it
found; a file's key from HKDF alone, an HMAC -- four SHA-256 blocks -- a
file where HChaCha20 is one block's rounds (the key HChaCha20 runs under
is HKDF-Expand's, made once a key); HChaCha20 of the key itself under an
input of its own, the review's way -- a counter word of 2^32 - 1, which a
ChaCha20 block of an older frame reaches only past 256 GiB -- whose
separation rests on no such frame ever sealed and on the nonces'
randomness, where HMAC's rests on nothing a frame did; the frame's place as its nonce,
which a cut sealed again; a tag over the whole file, which an appended
segment cannot keep without writing it again; an id counted by the archive,
which two archivers or two backups under one key would share; a sealed
manifest of an archive's files, which would hold it to its age only where
the manifest itself could not be put back, and an archive's directory can.

*Older files.* Version 2 (`FENECSL\x02`, the id after the magic and every
tag over it and the frame's place, the frames under the key itself, main's
builds from 2026-11-15 and no release) and version 1 (`FENECSL\x01`, no id,
every release from 0.1.7 to 0.2.0) open as they did (`tests/sealed-v1/` and
`tests/sealed-v2/`, an archive and a backup each version's code sealed,
held by `older_sealed_archives_still_open`). Nothing is sealed in either
any more, and a segment an older archiver began is gone on in by none: the
archiver cuts its tail, durably, and its next write begins a version 3
segment after it, and after an image of version 3 of the line's end
(below) -- frames of two versions in one file would open as neither, and
going on in an older one sealed writes bound to nothing. Their
files bind nothing a reader holds them to, so the binding holds only for a
key that never sealed one: whoever holds version 1 files under a key builds
others from their frames, and a version 1 or 2 file of any archive under
the key -- a segment, an image -- reads where it is put, but past a line's
first file of version 3. There an older image or segment is held to where
it stands in the archive's order (`Archive::older`): before the first
image or segment sealed in version 3, by its name -- an image of an
earlier change, or of its change taken earlier, a segment whose writes all
come before it -- it reads; at or past it, it is refused by name. Tenant
xeno's image from before an upgrade, copied into acme's line under a later
change, and xeno's segment named before acme's first image with its writes
running on past it, each restored as acme's at 4a834627 (at changes 6 and
5, `older_files_put_past_a_lines_newer_ones_are_refused`); each is refused
now, and so is a presence sealed in version 1 or 2, which no archiver
wrote.

That first file is an image: an archiver going on in a line an older one
sealed -- or a line of no file of version 3 -- seals an image of version 3
of the line's end before its first segment of version 3
(`Archive::seal_before_version`), assembled from the line's files as the
hourly round takes one and timed after every image the line holds:
one database's archiver as it goes on, a node's for each tenant as it
starts, on the thread beside its stream (`NodeArchive::seal_ends`,
`Archive::seal_end`), or at the tenant's first write where that comes
before the tenant's turn, a write meanwhile waiting for the image being
sealed beside rather than assembling a second (`Archive::sealing`).
Sealed at a tenant's first write, as the second round of this review
made it, a line no write reached after the upgrade held no file of
version 3, and an older image put in meanwhile -- of its end's change
under a later time, or of a later change -- was what that image was at
last assembled from, its rows sealed in and read by every restore past it
(1.0's third review of version 3; at 0abe1d44 the idle line of
`an_idle_lines_upgrade_image_is_sealed_as_the_archiver_starts` held no
image of version 3 20 s after its archiver started). A line moved
aside is not sealed: it takes no write, and a restore to a moment reads
it only before the line after it began, where an image timed at the
upgrade is never the base. Begun with a segment, as
version 3 was first made, the line's first file of version 3 left before
it, in the archive's order, an image of the change before that segment
taken at any time: an older image of that change -- another tenant's or
another database's under the key -- copied in under a later time was the
base of every restore past the upgrade until the first round's image, an
hour on by default, which then sealed it in (1.0's second review of
version 3; at 9865040b a tenant's restore to the end held another
database's notes for 6 of its 8, and with such an image of the change
before it for 5 of its 8, `an_older_image_put_in_after_an_upgrade_is_no_restores_base`).
Now such an image of the end's change stands at or past the upgrade's
image, and is refused; one of an earlier change stands before it, and a
restore past the upgrade starts from it or a later image. Where a line's
first file of version 3 is a segment -- that image let go of by `prune`,
which lets go of every image before it first, or a line with no image --
an older image is refused wherever it stands: put in before that segment
it was the base of a restore to a moment the line no longer held, which
was refused, that segment's writes read on it (at 9865040b a restore to
the change after it held another database's notes for 6 of its 7,
`an_older_image_is_read_only_before_an_image_of_version_3`). A line's
first segment of version 3 that a crash left holding no write, the
image's name lost with it, is removed as the archiver goes on, and the
image sealed then (`an_upgraded_line_goes_on_from_an_image_of_its_end`).
Where a file of version 3 stands is noted once it is in place
(`Archive::landed`, after an image's rename and a segment's create), never
as it is bound: noted so, an image whose write then failed -- a full disk,
on Windows a scanner holding its side file -- left the line taken for one
whose first file of version 3 was that image, so the archiver going on on
the same archive, as `follow` does, sealed none and began the line with a
segment, and after a restart every older image was refused and no restore
past the upgrade had a base (1.0's third review; at 0abe1d44
`an_upgrades_image_that_failed_to_write_is_sealed_as_the_archiver_goes_on`'s
restore to the end was refused: `<image>: an image of change 1, sealed
before version 3, where the first file this archive holds of version 3 is
its segment beginning at change 5, and an older image is read only before
an image of version 3`). The id an archive's first sealed file is made
with is kept as it is made, written or not, rather than the identity
cleared on a failed write: the round beside the stream binds files of the
same line, and one bound under the id before the failure and landed after
a rescan had made another would leave two archives' files in one
directory, which every read refuses. An end that does not restore is
refused as the line's damage before anything of version 3 is written,
naming the ways out: put right what `fennec verify` refuses in it, or
begin a new line, keeping this one for restores to earlier moments -- one
database's by archiving into a new directory, a node's tenant's by moving
its directory aside as `<tenant>.<any name>`, the archiver stopped, after
which the archiver begins the new line with the node's image. One
database's archiver stops on it, a node's passes over that tenant
(`an_upgraded_line_whose_end_does_not_restore_is_refused_as_damaged`). The
image is one assembly a line, once: what the first round would have taken
of it within the hour, about 9 s a GB of database
(`archive::tests::upgrade_image_cost`, by hand in a release build: a line
of 262 144 notes, a sixteenth of them in a segment after its older image,
its image of 266.6 MB assembled, opened, imaged and sealed in 2.06 to 2.38
s over three rounds, 7.7 to 8.9 s a GB, on an 8-core arm64 Mac at a load
of 2.5 to 2.7). One database's archiver spends it on its stream, before it
takes the next write: its primary fills the stream's socket meanwhile,
then waits for it at most `SENT_WAIT` on one durable write, marks it
lagging and answers the writes after without it until it catches up, and a
send held up past `SILENCE` ends the stream, which the archiver makes
again from its end. A node's spends it beside its stream, where the stream
waits only for a tenant written before the pass reaches it. A line this
version's first builds upgraded -- its first file of version 3 a segment;
no release and no build of main wrote one -- reads none of its older
images: restores from its first image of version 3 on, and its archiver,
go on; a `verify`, a restore before that image and, until it holds one,
its round refuse each older image by name, until they are moved out.

No upgrade puts an older file where it is refused. The review read one
as able to: a primary behind its archive sending an image of an earlier
change at the first hello after the upgrade, leaving an older segment
holding writes past a version 3 image. A hello's image of a change before
the archive's end leads from no history the archive is on, whatever its
lineage (`History::continues`), so it is not taken (`Took::Diverged`) --
one database's archiver stops, a node's moves the line aside -- before
anything is written (`a_hello_behind_an_older_line_leaves_it_as_it_was`).
So a refusal names the file and the way out: `<file>: an image of change
7, sealed before version 3, at or past its image of change 7 taken at
<ms>, the first file this archive holds of version 3: no archiver puts it
there, so it is not this archive's. Move it out of the archive's
directory, and the archive is read without it`.

What remains: an older file standing before a line's first of version 3
-- its images and segments before it, which an older file of another line
can be put among, read by a restore to a moment before the upgrade, and
those put in before the upgraded archiver sealed that image, from which it
was assembled -- and every file of a line with none of version 3 -- a line
a node's archiver moved aside before its upgrade, or one whose version 3
files were deleted -- which reads as an older whole line put back does. A line's history sealed in version 1 or 2
reads wherever it is, in place of one of version 3 too: it has no place in
the order, and is read by the archiver going on and by `verify` alone,
never a restore, so all it decides is whether a primary's hello is taken
as leading from the archive. Neither pruning
the older files nor restoring a backup and sealing it again under the same
key ends that -- they are wherever they were copied -- so the way out is a
new key (`fennec key`) sealing everything from then on and a new archive
begun under it, the older files read with the old key while they are kept.
A switch refusing them is not built: under it every archive and backup
0.2.0 sealed would be unreadable. A version past 3 is refused by its number
(`sealed as version 4, which this binary does not open (it opens 1 to 3): a
later fennecdb's`), never read as a plain file: `is_sealed` reads the
magic's first seven bytes, and a role a version 3 head names that this
binary does not know is refused by its number too. A version 3 file is
refused alike by the binaries before it: main's version 2 builds say
`sealed as version 3, which this binary does not open (it opens 1 and 2): a
later fennecdb's`; 0.2.0, which took the magic's whole eight bytes, finds no
sealed file -- `fennec restore today.sealed out.fennec --key-file k` says
`today.sealed: not a sealed file`, `fennec verify` or `restore` of an
archive `<image>: not sealed, where the archive is`, and without a key an
image does not open as a database (`corrupt: invalid fennecdb signature`).
The binaries reading an archive are upgraded before the one writing it.

*Cost*: a file's own key is one HChaCha20 -- a ChaCha20 block's rounds --
as it is begun and as it is opened, and the key it runs under one
HMAC-SHA256 a process, as the key is read (`Key::of`); its head is 66 bytes and its tenant's
name where version 2's was 24, and its first frame's AAD the head, three
Poly1305 blocks more than version 2's and one more for each 16 bytes of
the name; every frame after takes 25 bytes of AAD, the tag before and its
place, as version 2's took the id and its place: nothing more a frame,
and not one byte more a write -- but a batch past a mebibyte, now split,
32 bytes a mebibyte. Measured in one release binary, version 3 against
version 2, each the best of three rounds taken in turn
(`seal::tests::seal_cost`, run by hand), on an M1 shared with others whose
load was 2.9 as it began and 2.0 as it ended (a run beside a load of 9.5
was discarded): 10 000 frames of 1 KiB, a thousand a file, 1.00; of 1 MiB,
1.00 (26.1 s against 26.0, some 400 MB/s); and 10 000 files of one 64-byte
frame each 1.86, 1.0 µs more a file -- the subkey, the longer first AAD
and, on version 3's side of the loop alone, the system's randomness for
the id, which version 2 drew as it began too. Measured with version 3's
first derivation, HChaCha20 under the key itself: a file now runs the same
HChaCha20 under the key HKDF-Expand made once, in `seal_cost`'s loop as in
an archive's. An archive's files are an
image an hour and a segment each 64 MB: nothing a write pays. The seal is
the `fennec` binary's alone -- `fennec-server` reaches no archive and no
seal, and fennec-http is not in the browser module -- and its code grew
by 18.9 KB (`__text` 2 850 944 bytes built from `train-d`, 2 870 272 with
version 3, profile `cli` on macOS arm64; the file 32.4 KB larger): the
binding written and held by every reader, the vouched heads, the chained
frames and the split batch.

**A frame's nonce is the system's randomness, never a fallback**
(`crypto::system_random`), and so is every key and nonce fennecdb makes:
`fennec key`'s, the hooks' stand-in key, SCRAM's client nonce, a sealed
file's id and an archive's. Each was
read from `/dev/urandom`, and where its open failed -- at a busy server's
descriptor limit, EMFILE -- the nonces fell back to SHA-256 of the clock,
the process id, a stack address and a count that began again at each call:
two frames sealed in one tick under one key could take one nonce, which
gives away the XOR of their plaintexts and Poly1305's one-time key, so
both tags could be forged. The randomness is now read with no descriptor
(`crypto/unix.rs`) -- `getrandom` on Linux (glibc 2.25, musl, the kernel's
3.17), `getentropy` on macOS, 256 bytes a call -- and where the system
gives none a seal fails as a write does (`Frames::seal`'s error, the
archive's), a key is not made and a SCRAM sign-in is refused. A nonce is
one call where it was an open, a read and a close: 1.0-1.2 us against
10.7-13.8 on an M1, 200 000 draws three rounds each. A test runs
it with every descriptor taken, and with the system refusing
(`crypto::without_randomness`). `/dev/urandom` stays only where the call is
missing or denied: a kernel before 3.17 (ENOSYS), a seccomp filter that
answers `getrandom` with EPERM while the file stays readable (reproduced in
Docker with a profile returning errno 1; std and the getrandom crate read
EPERM as ENOSYS too), and a Unix neither Linux nor macOS, which no release
is built for; where the file cannot be read either, the seal is refused. Only ids, which must be unique and need not
be secret -- request and trace ids, a hook set's version -- may take the
clock where the system gives nothing (`crypto::id_u64`, a count of the
process's own in place of the one that began again).

**The key file is warned of where others can read it** (`seal::open_key`,
by `conn::open_to`'s rule, `--tls-key`'s): its name and mode on stderr as
`Key::from_file` reads it, on Unix alone, never a refusal -- a container's
secret volume mounts its files 0644 -- where whoever reads it opens every
archive and backup it sealed and seals files that open as theirs. Held
through the command (`fennec-cli`'s `a_key_file_others_can_read_is_warned_of`:
`fennec verify --key-file` of a file of mode 0644 says so, of 0600 says
nothing), so a `Key::from_file` that dropped its log fails it, as the
seal's own test of `open_key`'s words did not.

**A line read as one database's says whose it is.** Only `--tenants`
holds a tenant's line to its directory's name (`Line::archive`), so a line
copied where one database's archive was -- or a node's tenant's moved
there -- restores with `fennec restore <dir>` as that database: its files
agree with one another, and a database's archive names no database. `fennec
verify` and `fennec restore` of such a directory say ``sealed as tenant
`x`'s archive`` (`Verified::tenant`, `Restored::tenant`,
`a_tenants_line_restored_alone_says_whose_it_is`); one database's says
nothing, and SECURITY.md says one database's archive is bound to no name.

## follow

**`--follow` confirms nothing that is not on disk.** `fennec import --follow`
reads a logical replication slot through `pgoutput` and applies every change
through the copy's own mapping (`fennec-import/src/follow.rs`). The slot's
confirmed position only moves past a transaction an fsync has covered, and
every write is a put or a delete by id, so a broken stream or a killed
follower resumes from the slot and replays what it had applied without
changing it. The slot is made before the copy is read, so the stream starts
with changes the copy may already hold; the same idempotence converges them.
What the file alone refuses -- a collection that follows another slot, or
one no follower copied -- is refused before the slot is made
(`follow::fits`), and an error no later start gets past names the slot it
leaves, which keeps the server's WAL, and how to drop it
(`follow::holding`): a server its supervisor starts again and again was told
of it once, by the start that made it.
A `_follow` collection in the file records whether a collection's copy
finished: a copy cut short is made again rather than streamed on top of,
which would lose the rows it never reached. The copy lands its rows as an insert,
as an import without `--follow` does (`load::flush`): an id met twice stops
it, naming the id, the rows of its batch and what to do (`load::repeated`).
Put as they came, a later row was written over the earlier while the count
said that every row had come -- a table keyed by `(tenant, id)` kept one
row of each id two tenants shared -- and so was a row that had taken the
next free id for a NULL one. A row that comes on the stream under an id
another row holds is written over it still, a put being what makes a replay
harmless: the key has to be one row's alone, as import.html says. An update
arrives without its
TOASTed columns -- a `vector(768)` is 3 KB, past the threshold -- so the
follower takes them from its pending writes or the collection; flushing
before each such read cost the batching, 5 900 rows/s against 17 100. The
pending writes are put at `--batch` changes or once their rows hold
`BATCH_BYTES`, 16 MiB, counted as a copy's batch is
([crates.md](crates.md#a-sqlite-files-lengths)), each document moved into
its statement: put at `--batch` changes alone and copied into the
statement beside the pending ones, a transaction of a 4 MiB row and 2 000
of 28 KiB held 377 MB at once, and holds 97 MB now, under five times
`BATCH_BYTES` and its largest row
(`a_follower_holds_its_writes_by_their_bytes_not_their_count`). Commit
to visible: p50 0.16 ms (`make follow-bench`). `fennec-server --follow` runs the
same follower on a thread of the server's, over the database it serves, so
the mirror is served over HTTP and subscriptions with no second process
over the file -- two corrupt it (`fennec-server/src/mirror.rs`). The
importer's options come as `--follow-index` and the rest
(`fennec_import::args`, which `fennec import` reads its own with too), and
one that would be passed over is refused there for both: a second
`--where`, and whatever the parser read past its condition, the parsed `get`
held to one that holds a filter alone (`args::parse_where`), so that a clause
the language gains is refused as `match` and `lookup` now are; and, as the
plan is made, a `--cast` or a `--vector` that names no column, gives one a
second type or names the ids' own (`map::typed_once`). A condition keeps the
rows a `get` finds by it in the whole table imported, in the copy and in the
stream: what it reads of a row is what its field will hold, by the `put`'s own
reading (`Value::coerce`), compared as its field compares
(`load::ImportedRow`). Read as the source gave it -- PostgreSQL's three types
of time and a SQLite `datetime` as their text, or a number -- `created >
1640995200000` kept every row and `<` none, `created = '2022-03-04T10:00:00Z'`
missed the row SQLite spells `2022-03-04 10:00:00`, a cast `bigint` of
milliseconds matched no ISO time, `price / 2` divided an integer where SQLite
stores a `real`'s whole numbers as integers, and a column compared without
case kept its case. Only what a condition reads is worked out, a time once a
row, the `put` taking it as it is: over 200 000 rows of a SQLite table on an M1,
instructions a row of the whole import, `created > '2023-01-01'` over times
kept as text 12 078 -> 13 623, the text it names read beside each row's, and
`n > 499` 11 271 -> 11 461. A text its field cannot hold, one naming no
time, is read as it came: PostgreSQL's `infinity` can be left out (`at !=
'infinity'`), and a row kept with one stops the import as before. What the importer
refuses names `fennec import`'s flags; the server's lines say its own
(`args::follow_flags`: `--follow-cast` for `--cast`), and no refusal of a
follower's advises `--id none`, which it does not take (`Options::follows`).
The
collection takes no write but the follower thread's (a write hook, 403):
the next change from PostgreSQL would write over one, or a copy made again
forget it. The follower stops at the server's shutdown flag, and the
shutdown waits for it (`durability::before_shutdown`, 5 s at most; a copy
still being made stops within `client::LOOK` and is left for the next
start, below) before its checkpoint;
an error it cannot wait out stops the server rather than leave it serving
a mirror that no longer moves -- through the one shutdown, exit code 1
(`durability::stop_with`, [durability.md](durability.md#the-one-shutdown)). This is why the PostgreSQL client is
`fennec-wire`'s, below the importer: in the server it made the importer
depend on the server, which could then not run it. A message's length is
held to PostgreSQL's gigabyte (`proto::MAX_MESSAGE`, its MaxAllocSize)
before anything is allocated, and under it the body's buffer is the
length believed, allocated so its failure is an error (`proto::zeroed`,
as the router's `zeroed`, and for its reasons: no copy at any size, a
lying length costing the pages its bytes reach): a length from the
server, or from anyone on the path (under any `sslmode` short of
`verify-full`), that a system
refused -- one that does not overcommit, Linux's heuristic on a machine
smaller than the gigabyte -- aborted `fennec import`, and `fennec-server
--follow` with everything it served, and is a broken stream now, which
the follower connects again after. The counts a message carries are held
to it too: a column count is an Int16 never negative, read unsigned
(`be_count`: read signed, `0xFFFF` sized a `Vec` by `usize::MAX` and
panicked), and a TRUNCATE's relations are given room for what the
message holds, where its count alone asked for 16 GiB. The reader is the
code it was, `calloc` either way, the loop reading messages the same
instructions in other registers once the refusal's message went out of
line (`refused`: formatted in place, the length was stored to the stack
at every message): over messages in memory, twelve runs a side in ABBA
turns, 120 B 30.2 ns a message against 30.3, 3 500 B 248.4 against
250.0, 64 KiB 8.53 us against 8.61, 2 MiB 58.5 against 58.6. A subscriber hears a PostgreSQL
commit 0.09 ms after it returned at the median, a row inserted with a
vector under HNSW 0.19 ms, p99 4.0 and 3.3 (`make mirror-bench`; the code
before the pg wire went gave 3.7 and 3.7 the same day); a server killed
while the table was written to held every row 370 ms after it started
again. The
follower adds 178 KB to `fennec-server`.

*The copy waits on PostgreSQL with no lock held.* `ensure_copy` decides
under the write lock -- the `_follow` entry read, a stale collection
dropped, the entry written unfinished -- and lets it go; the dial, the
sign-in and the COPY are read with none, and the rows land a batch at a
time, each batch, index and the checkpoint a statement of its own under
the lock (`load::run_locked`, `Land`), the entry marked finished after the
last. Every release with a server that follows held the write lock from
the dial to the last row: `fenec-pg --follow` (v0.1.5, v0.1.6),
`fenec-server --follow` (v0.1.7 to v0.1.12) and `fennec-server --follow`
(v0.2.0), so every request of the server, of any collection, waited on
PostgreSQL for as long as the table took to come -- and for good where
whoever answered at its address sent a byte a little under every 30 s, a
read's timeout; the shutdown takes the same lock, so a SIGTERM never ended
that server either. The dial took std's connect (the system's 75 s and
more, the name's lookup unbounded) and every read of the sign-in 30 s
anew. Now the sign-in is held to one deadline, libpq's `connect_timeout`
(30 s by default; `client::CONNECT_WAIT`): the name looked up on a thread
of its own (`fennec_http::dial::resolve`), each address dialed within what
is left, the TLS handshake (`dial_within`) and every message to the first
`ReadyForQuery` read through `Until`, PBKDF2's own time added back, since
it is this side's. The COPY's socket has a read timeout of `client::LOOK`,
200 ms, and its reads (`Watched`) ask again at each until the stop flag is
set or the server has said nothing for 30 s: a stop or a shutdown ends the
copy within 0.2 s wherever it waits, the copy left unfinished as a kill
leaves one, made again from the start at the next start. A reader sees the
collection fill a batch at a time, its `_follow` entry unfinished until
the end -- what a reader saw before was nothing at all until the copy was
whole, its request waiting the while. A failed copy drops what it landed,
under the lock, as before. The cost is the lock taken once a batch
(`--follow-batch`, 2 000 rows by default) where it was taken once a copy,
and a 200 ms timer on the copy's socket, which a busy copy never meets:
a copy's rows are read and put as they were. fennec-server's
`a_copy_held_up_holds_up_no_request_nor_the_shutdown` holds it at the three
places a stand-in stalls -- a startup never answered, a TLS handshake
begun and never answered, a COPY sending a byte every half second --
each time a write and a read of another collection answered at once and
a SIGTERM ending the server, exit 0, within its wait.

*A keepalive's end is confirmed only where the server is proven.* With
nothing pending, the follower confirmed the end a keepalive named: the
walsender's word for how far its log had gone, which lets a quiet
publication's slot move with the log other tables' writes fill --
PostgreSQL 15 and later skip an empty transaction, so with no change of
its table the slot hears nothing else, and its own subscriber reports the
position received where nothing is pending (`send_feedback`) for that
reason. But a keepalive is anyone's on a path no CA checked, and an end
named past what the stream reached, confirmed, has PostgreSQL skip every
change before it for good: PostgreSQL 17.12, sent a confirm a terabyte
past its log's tip on a slot's stream, set the slot's
`confirmed_flush_lsn` to it, and a row inserted after never came on the
next stream, where one inserted before the confirm did. `pg_recvlogical` never confirms a keepalive's
end: its written and flushed positions are the last XLogData's start, put
on disk. The follower now does as PostgreSQL's subscriber does only on a
proven stream (`WalStream::proven`: this machine, TLS checked against a
CA, or a sign-in bound to the session, `SCRAM-SHA-256-PLUS`), and as
`pg_recvlogical` does on any other, where a quiet table's slot keeps the
server's log until its next change -- the price of a stream someone may be
writing. A commit's end is confirmed once on disk on any stream, as
`pg_recvlogical` confirms what it wrote: on one not proven, whoever can
write a keepalive can write a commit, and the changes before it, which no
rule of the follower's tells from the server's -- only `verify-full` and a
bound sign-in keep that writer out, which is why they are the default
off this machine. Every release with `--follow`, v0.1.5 to v0.2.0, confirmed any
keepalive's end. fennec-import's
`a_keepalive_moves_no_confirmed_position_on_a_stream_not_proven` sends one
naming a terabyte past the commit, over plain text to a name off this
machine (`dial::stand_in`), and holds no status update to it; over
loopback it is confirmed.

*What the client keeps is bounded by what it asked.* A simple query's
answer is held to 100 000 rows (`QUERY_ROWS`; the client's queries read a
catalog for a row or a few, the follower's read-back one row, `limit 1`)
and to `MAX_MESSAGE` of what the rows cost here, 24 bytes a row and a cell
beside their bytes: a null cell is 4 bytes of the server's and 24 of
memory, so a server's answer of a gigabyte of rows held six. A COPY's line
is held to `MAX_MESSAGE`, PostgreSQL's bound of a row, and each byte is
scanned for its end once (`CopyOut::scanned`): a line sent a byte a
message was scanned whole at every message, quadratic, and kept without
bound. Every release since v0.1.0 kept both without bound and scanned so.

*A follower that stops lets its slot go before it returns -- within a
bound, and on a clean stop alone.* It ends the stream as the protocol ends
one (`WalStream::end`): `CopyDone`, then the server's messages read up to
its `ReadyForQuery`, what it still sends of the stream dropped unapplied
and so unconfirmed. The walsender calls `ReplicationSlotRelease` before its
`CommandComplete`, so the slot is free once the answer is in. The follower
used to send `Terminate` and close, which left the slot held until the
walsender next read its socket -- which it does not while it decodes a
transaction, any table's, published or not: a slot streaming from far
behind, or one whose walsender was busy with another table's bulk load,
stayed held for as long as that took. A drop of the slot just after --
what the follower's own note says to do to stop for good -- was refused,
`55006`, "active for PID", and a follower started again at once met its
own slot taken and waited out a retry. CI's `postgres` job met it in 2 of
its first 9 runs (`a_copy_cut_short_is_made_again`, whose second follower
stopped while its walsender decoded the other tests' writes since the
slot's last confirm); beside two busy loops in PostgreSQL's 3-CPU
container the suite failed on it first at run 27, once in 109. Every
release since `--follow` came has the bug: v0.1.5 and v0.1.6 (`fenec
import --follow`, and the server's as `fenec-pg --follow`) through
v0.2.0 (`fennec-server --follow` from v0.1.7) drop the stream with a
`Terminate` alone. It loses nothing; it is fixed on main.

*The bound.* `follow::END_WAIT` is 3 s, and every read of the wait is held
to what is left of it (`client::Until`): before a read that would go to
the socket, the socket is waited on for the rest (a peek, or rustls taking
whole records in), so the rest of a message begun, and bytes already
buffered, no longer wait out the socket's own 30 s timeout a read -- the
first form of the end looked at its deadline before each message only. The
`CopyDone`'s write is held to it too, its socket's write timeout set to
what is left before each try, and the `Terminate` of the close after it is
sent only where the socket takes it at once (`Client::drop`, non-blocking):
at a full send buffer -- a server reading nothing -- the drop's waited a
whole wait more, twice the bound, and on a failure it waited with no bound
at all, before `fennec-server` could store its exit code; the close tells
the server as much once it reads. 3 s and
not 10 because a stop has to have one bound it keeps: `fennec-server`'s
shutdown waits `STOP_WAIT`, 5 s, for its follower to settle and end its
stream, so at 10 s the shutdown cut off any wait past its own 5 s, the
stream closed by the exit, and the follower's bound never held there; at
3 s the settle's fsync has 2 s before it, which `mirror.rs` asserts at
compile time (`END_WAIT` + 1 s < `STOP_WAIT`). `STOP_WAIT` counts from the
shutdown's start, as the follower's stop does -- it looks at the same
flag, within its 200 ms `IDLE_WAIT` -- not from its own: the shutdown's
waits before its final sync run one after another, `HELD_GRACE` 2 s,
`END_GRACE` 0.5 s, the traces' flush 2 s where tracing is on, then the
follower's, and counted from its own start that came after theirs: with
`--follow` and tracing the waits came to 9.7 s with the syncer's `LOOK`,
0.3 s of docker's default 10 s before its SIGKILL left for the final sync
(the first form of this text said 7.5 s, leaving the traces out). Counted
from the shutdown's start the final sync begins 5.2 s after the signal at
most, the rest of the 10 s left to it and the checkpoint, whose cutting
off costs the graph's image, never a write (the repository's
`docker-compose.yml` gives 30 s). `deploy/` runs no `--follow` unit: its servers are `--dir`
nodes (`TimeoutStopSec=120s`), which `--follow` refuses, and its routers
are `fennec-shard`. `fennec import --follow` keeps this bound and no other:
before the wait the rest of a transaction is applied and its fsync made,
and after it the checkpoint rewrites the whole file, none bounded by a
time, so a large transaction or file outlasts docker's 10 s. A SIGKILL
among them loses nothing confirmed -- the follower confirms only what is on
disk, and the checkpoint is a side file renamed into place -- and leaves
the slot to be let go when the walsender next reads. What 3 s waits for:
200 000 rows of a table the slot does not publish, decoded through disk,
held a stop 0.2 s, a million in memory 0.5 to 2 s on a loaded machine; a
longer transaction is not waited for. Past the bound, or once cut, the
follower closes the connection and says so in one line (`Event::SlotHeld`,
the shell's `warning`, the server's `follow:` log line): the slot still
held, which PostgreSQL releases when its walsender next reads the
connection, a drop meeting `55006` until then, which a follower started
again waits out (`retryable`). Where the wait ended otherwise -- the
connection closed or failed, or the server answered with an error
(`client::Unended::Failed`) -- the line says the slot *may* still be held:
a walsender that exits or fails lets it go, a proxy's close or a network's
failure need not have reached it. The shell's second ctrl-c (`stop::AGAIN`)
ends the wait within 50 ms (`client::CUT_LOOK`), the steps before it -- the
rest of a transaction being applied, the settle's fsync -- and the
checkpoint after it still run.

*A signal is no failure.* Linux never restarts a `recv` on a socket with a
timeout, `SA_RESTART` or not (signal(7)), and every socket of the wire
client's has one; `fennec import --follow` runs its follower on the main
thread, where a SIGINT or SIGTERM sent to the process lands, and an idle
follower spends nearly all its time in the 200 ms peek of `WalStream::next`.
That peek returned `EINTR` as an error, the stream was taken for broken --
no `CopyDone`, the slot left held, no warning -- and `run` printed "stream
Interrupted system call (os error 4); again in 500.0ms" before it saw the
stop. macOS restarts the call, so no run here showed it; a reviewer gave
the sockets Linux's behaviour with `siginterrupt` and signalled the
follower's thread, and it failed 3 times in 3; on Linux itself (musl in a
container, the handler installed with `SA_RESTART` as the shell's is, no
`siginterrupt`) `a_signal_is_no_failure_of_the_stream` failed 3 times in 3
with the fix's `Interrupted` arm turned off and passed 3 times in 3 with
it. `Conn::readable`, the one
wait under the idle peek, the end's reads and TLS's, now goes on after an
interruption for what is left of its wait, never failing and never
starting the wait again. Every other call of the client's: `connect` is
std's, which asks again on `EINTR`; every read of a message is `read_exact`
and every write `write_all`, which ask again; a TLS flush asks again
(`Conn::flush`); the end's write and reads go through `Until`, which goes
on for what is left; the drop's `Terminate` is non-blocking and so never
interrupted; the TLS handshake is rustls's `complete_io`, which asks a
read again, its sends restarted by the kernel (the handlers are installed
with `SA_RESTART` and the dial sets no send timeout); the SCRAM nonce's
`getrandom` asks again. The client accepts nothing. Beside it, nothing on
the stop's path takes a signal for a failure: std's `sync_data` and
`sync_all` ask `fsync` again, `thread::sleep` sleeps out what is left, the
checkpoint's file writes are `write_all` and its rename is not
interrupted, and the lock is taken with `F_SETLK`, which never waits.

*A failure waits for nothing.* The first form ended the stream when the
follower stopped on what it read too (a dropped column, a storage error),
up to 10 s, before `run` returned -- and `fennec-server` stores its exit
code (`exit_with(1)`) only when the follower returns. A shutdown already
waiting on the follower (a SIGTERM while the walsender decoded a large
transaction and the final settle's fsync failed; or a SIGTERM in the
10 s after a failure) ran out of its `STOP_WAIT` first and exited 0, with
a checkpoint (`checkpoints`), and with no SIGTERM the server served a
mirror that had stopped moving for those 10 s more. Now only a clean stop
ends the stream so; a failure closes it (its `Terminate` sent only where
the socket takes it at once) and returns at once, and the mirror stores
its code before its log line and before it lets the shutdown's wait go.
A panic of the follower's thread goes the same way: `fennec-server`'s
release profile unwinds, and the thread's end let the shutdown's wait go
and nothing more, so the server served a mirror that no longer moved and
exited 0 at its next shutdown, with a checkpoint; the mirror's guard
(`mirror::Ending`), dropped on an unwind too, stores the code first. On an
error of the connection's the stream is not ended either: the connection
is what broke. A follower killed outright cannot end its stream; one
started meanwhile meets `55006` and retries until the server notices the
connection gone.

*The tests.* Against stand-ins, every run and every time: fennec-import's
`a_stopped_follower_returns_once_its_slot_is_let_go` (applied, confirmed,
`CopyDone` -- never a `Terminate` alone -- and back only after the
server's answer), `a_follower_that_fails_returns_before_it_waits` (no
`CopyDone`, an answer that never comes not waited for: 3 s in that test
without the fix), `a_second_stop_ends_the_wait_and_says_what_holds_the_slot`,
`a_stream_the_server_closed_says_the_slot_may_be_held` ("still held"
before the wording) and `a_signal_is_no_failure_of_the_stream` (SIGUSR1 to
the follower's thread every 5 ms, its calls made to fail with `EINTR` as
Linux's do, from its first confirm through the stop: the stream failed
3 times in 3 with the peek's `EINTR` returned); fennec-wire's
`ending_a_stream_is_bounded` (silent, still sending, and stopped in the
middle of a message with a whole one buffered before it -- 30 s a read
without the bound) and its TLS twin,
`a_signal_neither_fails_nor_lengthens_the_end_of_a_stream` (signals every
2 ms through the end; it passed before too, `read_exact` asking the
interrupted read again against the same deadline, and holds what `Until`
now does itself), and, over a server that reads nothing with both buffers
full, `a_full_send_buffer_holds_the_end_no_longer_than_its_wait` and
`a_drop_never_waits_for_the_server` (both failed before: the end took
twice its wait, and the drop waited until macOS made room some 5 s later);
fennec-server's
`a_follower_that_fails_stops_the_server_with_its_code_before_it_waits`
(a stand-in PostgreSQL whose walsender sends a change the follower cannot
read and never answers a `CopyDone`, SIGTERM sent as the follower ends
its stream: exit 1, no `CopyDone`; with the first form, exit 0),
`a_stopped_server_lets_its_slot_go_before_it_exits` (its log read to the
process's end, the shutdown's own line in it, before it is held to having
no "held at the stop", which the line saying the slot is held and the one
saying it may be both say), and the mirror's
`a_follower_that_panics_stops_the_server_with_its_code` (exit code 0
without the guard) and
`the_wait_for_the_follower_counts_from_the_shutdowns_start` (5 s counted
from its own start, under 3 allowed). Against PostgreSQL,
`a_stopped_follower_lets_its_slot_go` stops a follower once its walsender
has read up to the commit of 200 000 rows of a table the slot does not
publish, decoded through disk (`logical_decoding_work_mem` at its least),
and looks at the slot as the follower returns. It is the end-to-end check,
not the guard: the walsender is busy 159 to 198 ms after that commit and
the follower notices its stop at a random point of its 200 ms
`IDLE_WAIT`, so without the end it passed 5 to 20 % of runs on the
review's Mac, more on faster hardware. With the end the suite passed 153
times in 153 under load. The test has a database of its own: every slot
reads the whole server's log, but one of another database passes over
these rows at a glance (30 ms for half a million) where one of the same
database decodes them (550 ms) -- its first form, a million rows beside
the other tests, held their convergence past its 20 s on a runner whose
walsenders were off the CPU six tenths of the time. `follow::` takes 3.28
to 3.66 s, 3.44 at the median, over 30 runs in a row on a shared Mac (load
average 2.2 to 6.1), where main's took 3.5 to 3.6; the new test 0.9 s
alone. The tests drop each slot right after its follower stopped, and
cut only their own slot's walsender, by `pg_replication_slots.active_pid`:
by `application_name`, `a_broken_stream_loses_nothing` cut every follow
test's stream running beside it; their leading drop of a slot left by an
earlier run is `DROP_REPLICATION_SLOT ... WAIT`, the server's own wait.
fennec-server's `a_server_stopped_or_killed_goes_on_without_losing_a_row`
finds the slot free after a SIGTERM, but its walsender is idle and the
look comes 100 ms after the exit, so it holds only that the stop leaves no
stream open.

TLS to the source (`sslmode`, `fennec_wire::client::SslMode`) is asked
for as libpq asks: an `SSLRequest` before the startup message, so the
user's and the database's names, and SCRAM's exchange, go out only once
the handshake is done -- and under `verify-full` only to the server the
certificate names. The modes are libpq's five but `allow`, with libpq's
rules but for the default: `verify-full` for a host off this machine,
`prefer` only for `localhost` and a loopback address
(`client::on_this_machine`), a mode the string or `PGSSLMODE` names
always winning. libpq's `prefer` everywhere -- v0.2.0's, the first release
with TLS (v0.1.x spoke plain text alone) -- spoke to whoever answered a
connection string copied across a network and checked nothing; the
default is now the one that keeps a stand-in out, a deliberate break
([compatibility.md](compatibility.md#changed-on-purpose-before-10)),
said once at each start (`Url::tls_said`: the shell's `tls` line, the
server's `follow:` log line), and a refusal under it names the cause,
the CAs trusted -- `sslrootcert`'s file, libpq's root file or Mozilla's --
and the ways out, a CA to trust or `sslmode=require`. The rules: `prefer` goes on in plain text on an
`N` and dials again without TLS when the handshake fails (fe-connect.c's
`CONNECTION_FAILED` after it: failing there would keep out no one, since
whoever can break a handshake can as well answer `N`), never after an
error; a CA file makes `require` a `verify-ca` -- `sslrootcert`'s, else
libpq's own `~/.postgresql/root.crt` (`%APPDATA%\postgresql\root.crt` on
Windows), looked for at each dial; `verify-ca` takes a file, never the
public roots, since with every public CA trusted and no name checked any
certificate a public CA signed passes; `sslrootcert=system` (the roots
compiled in, webpki-roots) is `verify-full`'s alone. With no file named
and none at libpq's place, `verify-full` trusts the public roots where
libpq refuses: a static binary in a scratch image has no home and no
store. `prefer` reads no file, where libpq's checks a chain against one
only to go on in plain text if it fails. The answer to the request is one
byte read alone off the socket, so bytes someone put after an `S` go into
the handshake, which refuses them, never into what is read as the
server's (CVE-2021-23222, libpq's). An error in answer is said to be one,
its text never read: it comes before TLS and any password, so anyone in
the path writes it, and shown it would put their words in a log or a
terminal as the server's (libpq stopped showing it in 17.2,
CVE-2024-10977). The same holds after the handshake wherever the server
is not proven (`Client::proven`: this machine, a chain checked against a
CA, or a sign-in bound to the session): an `ErrorResponse`'s own words
are not shown, its SQLSTATE -- held to five digits or capitals -- and this
client's words for it are (`server_error`, `sqlstate_words`). What is
shown of a server's -- an error's words on a proven connection, a column's
name, a cell that does not parse, `server_version` -- goes through
`peer_text`: control and bidirectional characters escaped, cut at 512
bytes (a cell at 64) with the length said; the follower's log lines and
the shell's errors pass through it again, cut at 4 KiB, so a server's
escape sequence never reaches a terminal or a log as one. Every release
since v0.1.0 printed them raw. A build
without the `tls` feature takes `prefer` as plain text and refuses the
rest, as libpq built without SSL does. The wait for the next replication
message is `TlsStream::readable` over TLS: it takes whole records in under
the wait, where a peek at the socket woke for a record holding no
plaintext -- a TLS 1.3 session ticket, a key update -- and left the read
to wait out the socket's 30 s timeout. `make import-test` runs the live
tests with TLS on in the server (`make pgvector-tls`, fennec-wire's test
CA), so every one of them, `--follow`'s included, goes over TLS under
`prefer`, and one under `verify-full`.

SCRAM's iteration count is the server's to choose, and so, under any
`sslmode` short of `verify-full`, whoever stands in for it, and PBKDF2
runs it before the proof goes out: `i=4294967295` was 54 trillion
instructions of PBKDF2 at `fennec-server`'s opt-level 3 and 84 trillion at
the `fennec` binary's z -- more than half an hour of an M1 core even at
its widest, eight a cycle at 3.2 GHz, and some three hours by the CPU
time 2^20 rounds took on this machine shared with other work (2.9 s; 1.2
s keyed, below) -- `fennec import`, or `--follow` connecting again,
waiting on it. The client runs `SCRAM_MIN_ITERATIONS`, 4 096 (RFC 7677's
floor, PostgreSQL's default; below it a proof is cheap to guess from, and
`i=1`, which every release took, makes it four HMACs), to `SCRAM_MAX_ITERATIONS` (2^22, 1 024
times PostgreSQL's `scram_iterations` default of 4 096: 28.6 thousand
million instructions at the bound, 51.5 at opt-level z, which took 6.3 s
and 9.2 s of a core here under a load average past 40) and refuses any
other count as the server-first message is read, however many digits it
has, naming the range and what brings a server under it: the role's
password set again, its verifier made under a lower `scram_iterations` --
`scram_refuses_iterations_past_the_bound` through a stand-in, no proof
sent, and `scram_iterations_are_held_to_their_range` at its edges. A
server set past it -- `scram_iterations`, from PostgreSQL 16, takes 1 to
2^31 - 1 -- is refused by name, where libpq takes any count from 1
(`fe-auth-scram.c`). The bound was 2^20 at first (7.2 thousand million
instructions, 12.9 at z): a hardened setting near a million -- OWASP asks
600 000 rounds of PBKDF2-HMAC-SHA256 -- had barely room under it, and four
times it is still seconds of a core where the most a hostile count can ask
is hours. PBKDF2 hashes the password's HMAC
blocks once (`HmacKey`), each round two compressions where an HMAC made
afresh took four: 6 780 instructions a round where it was 12 641 at
`fennec-server`'s opt-level 3, and 12 250 where it was 19 529 at the
`fennec` binary's opt-level z (`profile.cli`'s for fennec-http) --
instructions retired over 2^20 rounds, the module's code built alone, a
count no load moves.
The exchange's messages are `Scram`'s, the nonce given, so
`scram_rfc7677_exchange` holds them to RFC 7677's example byte for byte,
the proof and the server signature among them; the server signature is
compared by `ct_eq`, as every signature is
([conventions.md](conventions.md#secrets-compared)). The server-first
message is held to RFC 5802: its nonce must begin with the client's and be
longer, and an `m=` extension is refused; the client is driven to verify
the signature by `the_client_refuses_a_server_signature_it_cannot_verify`,
a stand-in sending a wrong one and one sending `AuthenticationOk` in its
place. A password that is not ASCII is PBKDF2's as its UTF-8 bytes, not
SASLprep'd: libpq sends exactly that where its SASLprep refuses a
password, and the verifier a server made of one SASLprep leaves as it is
-- one in NFKC, as one typed nearly always is -- is the same; a password
SASLprep would change (a compatibility character, a non-ASCII space) fails
here where libpq signs in, a gap the docs name and a table of NFKC's
would close.

*Who may ask for the password.* Holding one, the client signs in by
SCRAM-SHA-256 alone (`RequireAuth::default_for`), libpq's
`require_auth=scram-sha-256`: a request for it in clear text (`R3`) or as
MD5 (`R5`) is refused before anything goes out, as is an
`AuthenticationOk` before SCRAM's exchange finished -- a stand-in needs no
password to send one, and taking it proved nothing. Every release since
v0.1.0 answered `R3` with the password under any `sslmode`, so whoever
stood in for the server -- anyone on the path, under `prefer` -- had it.
`require_auth` is libpq's, its rules (`check_expected_areq`): a list of
`password`, `md5`, `gss`, `sspi`, `scram-sha-256` and `none`, all negated
or none, `none` letting a server ask for nothing; MD5 is never spoken.
Without a password a server asking none is taken, as before.

*The sign-in is bound to TLS where the server offers it.* Over TLS the
client takes `SCRAM-SHA-256-PLUS` with `tls-server-end-point` (RFC 5929):
the channel binding is the hash of the certificate it was shown, by the
certificate's own signature hash -- SHA-256 for MD5 and SHA-1, RSA-PSS's by
its parameters, none for Ed25519, refused -- computed in fennec-tls with
rustls's own ring (`server_end_point`, the DER walk bounds-checked and
held by `a_certificate_cut_or_changed_never_panics_the_binding`, and
fuzzed: `crates/fennec-fuzz`'s `certificate` target). A relay under
`require` or `prefer` that passes the offer on shows its own certificate,
so the server's comparison fails and the sign-in with it. One that takes
`-PLUS` out of the offer and dials the server in plain text is not caught:
the client, offered no `-PLUS` over TLS, signs in unbound saying `y,,`
(RFC 5802: it could have bound), and PostgreSQL refuses `y` only on a
connection of its own over TLS (`ssl_in_use`, `read_client_first_message`)
-- so a server whose `pg_hba.conf` takes the role by a `host` line, not
`hostssl` alone, signs the relay in, which then reads the rows and can
write the stream's commits. What keeps that relay out: `verify-full`, where
no certificate but the server's passes (the default off this machine), or
`channel_binding=require` at the client, which refuses a server offering
no `-PLUS` and a connection in plain text; under `require`, `hostssl` alone
at the server too. Under `prefer` `hostssl` does not: the stand-in answers
the client's `SSLRequest` with `N`, takes its sign-in in plain text --
`n,,`, nothing to bind -- and relays it over TLS of its own to the server,
which takes `n,,`, its offer of `-PLUS` never shown to the client. A
stream signed in unbound is not proven, so its keepalives move nothing it
confirms (above). The first form of this section, SECURITY.md and the
import page said a stand-in under `require` got no sign-in it could relay;
the review of the change found the plain-text relay by reading
PostgreSQL's SCRAM, and the three now say what holds. `channel_binding` is libpq's: `prefer` binds where
offered and says `y,,` where no `-PLUS` came over TLS -- a server that did
offer it, its offer taken out on a connection that reaches it over TLS,
refuses -- `require` refuses a server not offering it
(`a_plus_offer_taken_out_is_told_the_client_could_bind`), a connection in
plain text (`channel_binding_required_refuses_a_sign_in_in_plain_text`)
and a sign-in it did not bind, an `AuthenticationOk` with no SCRAM before
it (`channel_binding_required_refuses_a_sign_in_it_did_not_bind`);
`disable` sends `n,,`. A bound sign-in makes the connection proven.
PostgreSQL offers `-PLUS` over TLS from 11 on, so `make import-test`'s
server, TLS on, signs every live test in bound.

**Run on CI.** Those tests -- fennec-import's `tests/pg.rs` (9) and
`tests/follow.rs` (4), fennec-server's `tests/follow.rs` (4), each
`#[ignore]`d for the server it needs -- ran only where a developer had
Docker, so no CI run held this section's invariant until ci.yml's
`postgres (import and --follow)` job, which runs `make import-test`'s two
cargo lines on every pull request, merge-queue run and push to main. Its
server is a service container given what `make pgvector-up` gives its
own: the Makefile's `PG_IMAGE`, PostgreSQL 17.12 with pgvector 0.8.7 by the
digest of the tag's index (amd64 and arm64), and its options,
`-c wal_level=logical` through the service's `command` (the runner's since
2.333.0), but not its port: the host's is one Docker picks, handed to the
tests in `FENNEC_TEST_PG_URL` (`conventions.md`, Ports); `make
pgvector-tls` turns TLS on in it once the checkout holds
the certificates. The job fails unless cargo's two summaries count every
test the three files mark `#[ignore]` passed and none ignored: a filter
that matches nothing once a module is renamed, or a test a feature
compiles out (`verify_full_speaks_tls_to_a_live_server` is `tls`'s),
passes cargo. Either server is ready once `pg_isready` answers over TCP
inside its container -- the service's health check, `pgvector-up`'s loop,
each 120 tries a second apart at most: the image's entrypoint first runs a
server on the socket alone for its setup and stops it, a second of a 9 s
start, and a check over the socket could take that one for the real server
and hand the next statement one shutting down. `make pgvector-tls` ends
once a session over TCP is encrypted, `pg_reload_conf()` being a signal
the server takes in its own time. Nineteen runs of both lines on an Apple
silicon Mac beside other builds (load average 22 to 76) all passed: the 13
in 15 to 103 s, the 4 in 5 to 22 s, every `converge` within 4.3 s of its
20 (six runs timed); the long one is `follow::a_broken_stream_loses_nothing`,
66 connections each under TLS and SCRAM in a debug build.
