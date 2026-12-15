# AGENTS.md

fennec-core's durability of a file's writes -- writes behind the lock, the sync log beside the file, the mode a file is made with and the times kept beside it -- for code in `crates/fennec-core/src/fs.rs` and `crates/fennec-core/src/fs/`, which binds the sync log (`synclog.rs`), the times (`times.rs`), `Database::write_behind` and, in fennec-http, the `Tee` and its feed's notes (`replication.rs`: `Tee::flush`, `Tee::write_behind`, `Tee::note_now`, `Feed::note`, `Feed::write_noted`, `FileTimes::end`) too; a replaced file's release in steps (`fs/release.rs`) is [the engine's](../engine/AGENTS.md), the rest of fennec-core's rules are in [its AGENTS.md](../../AGENTS.md), the rules every change meets in the root's [AGENTS.md](../../../../AGENTS.md). It is written from CLAUDE.md by `make agents-md`: edit that one.

## Invariants

### Durability

**[Buffered writes are written behind the lock](../../../../docs/design/durability.md#writes-behind-the-lock)**
(`Database::write_behind`), asked after every write no fsync follows.

**[A durable write syncs a log beside the file, not the file](../../../../docs/design/durability.md#the-sync-log)**
(Linux and Android, `synclog.rs`), applied by inode and print, never by
device alone, and spent by any open to write. Whatever renames a file into a
database's place gives it that file's mode (`fs::mode_like`), removes the
log first, durably (`fs::forget_sync_log`), and syncs the directory after
(`fs::sync_dir`, which on Windows flushes the renamed file, then its
directory). [An open to write that finds no file at its
name](../../../../docs/design/durability.md#a-swap-half-done) -- NTFS's
replacing rename half applied at a cut -- renames in the one swap's image
beside it that reads whole, durably so, its log left to the inode it names,
and says so (`fs::finish_swap`, `engine::not_whole`, `Swept::taken`), the
parts other writers left beside it swept after it, a file its caller never
made: an import or a node's create that fails after it takes nothing back
(`there_before`, `half_swapped`); else -- none or two that read whole, a
`.sorting` alone -- it refuses, saying of each side file whether it reads
whole and why not, making and removing nothing; one finding its file pays
nothing for it. Whatever else would put a file at a database's name meets
that state first, under the file's lock: a node's create, install and
promotion, `restore` and `backup` without `--force`, `restore --tenants`,
`.save` -- an image that reads whole the database there, what a refusal
kept kept and the caller refused in the open's words. A file that reads
whole long before it is done is never written at a swap's name: a
restore's is written at `<file>.restoring`, which the open of a name gone
refuses and never takes in and only its restore run again writes anew
unasked, alone beside the name (`restore_left_alone`), and renamed to
`<file>.saving` once done. [Every file is made `0600`, a directory `0700`, by the call
that makes it](../../../../docs/design/durability.md#files-modes)
(`fs::private`), never narrowed after; a log made takes its database's
mode and a lock its writers' bits, a group's only in its group
(`fs::kept_mode`). A clean close removes the log once
the file is synced, and begins none after: what exits holding a database it
never drops -- a server's shutdown -- asks for it (`Database::close_log`,
which first ends the file with its close's mark, synced), and a sink
around a file's passes it on, as it does the file's own fsync that a
server's run note takes, beginning no log (`Sink::sync_direct`). An open
of a file that did not stop clean puts the history it forks on disk before
it hands the sink over, within the cut's mark's write where it cuts
(`FileSink::cut`'s `then`), and the close marks the file after it
(`MARK_AT_CLOSE`): [replication's rule](../../../fennec-http/src/replication/CLAUDE.md).

**[A record's time is kept beside its file, and names it](../../../../docs/design/replication.md#a-reopened-primarys-records)**
(`<file>.times`, `times.rs`): written in place with `pwrite`, never through
a writable mapping -- a store a full disk cannot place is a `SIGBUS` --
never grown nor synced as it goes, and read through a read-only mapping. A
note's entries are written after the database's lock -- a `pwrite` waits on
the journal a commit holds -- by whoever then writes the file, before that
write (`times::Writes`); under it only where the sink writes the file there
(`Tee::note_now`: a sync, a rewrite, an image adopted, a close) and where a
replaced file's times begin or a feed started again goes on
(`Feed::replaced`, `Writer::again`). Each entry goes out in one `Writes`
alone, never written again with other words (`Writer::writes`): they reach
the file in any order, before or after the bytes they time -- a durability
writes every writer's pending bytes -- and one that never does is a gap.
Read only beside the file its head names -- device, inode and a CRC of up
to its first 4 KiB as the file stood when they began, a new database's
8-byte signature (`times::is`) -- a torn entry ending its chain, and an entry
only where the file holds the bytes it was noted after, where its appends
then ended (`Mark::held_by`): a write a crash lost lends its time to no
record of other bytes at its place, whoever wrote it, and to none made
after an open of this binary. An open to write reads every slot, keeps the
newest entry that counts and that the file holds, and moves the epoch past
every one the ring holds before the database serves, so no entry past the
one it keeps counts again -- past the file's end, past a gap, on its way
from a writer before (`times::kept`). An entry counts by its number and its
epoch together, the head naming the epoch of each life kept at or before
its base (`times::Lives`): the head an open writes counts nothing the one
it found did not, whichever of the two a power cut leaves, with whatever
pages of the ring. Every promise of theirs rests on the database's own
fsync of its file as its open found it, before the times are opened
(`open_as`'s `sync_existing`): the next open finds the file holding every
byte a head's print or an entry kept names. A database's own open
(`Writer::open`, from `open_as`) syncs once, before anything is appended:
its head, after writing it, wherever a head was there -- kept or begun
over, whichever file that head names: it may be one an open wrote and
died before syncing, and one that names another file may be this file's,
a device's number being its boot's or its mount's (`times::device`), back
to name it with every entry it counted -- and their directory, before
writing in them, where none was, made by it or left so by an open killed
before that sync: times a writer's failed write ended were unlinked with
no sync, and came back at a power cut after the write a kill lost was
made again, its entry held. Nothing syncs under the database's lock,
whose opens say that they are (`Writer::replaced`, from `Feed::replaced`
and a feed started with no writer): times begun beside a file renamed in,
which no head on the disk names by its inode, or made there, sync
nothing, and a writer its own process
starts again reads no ring and syncs nothing (`Writer::again`, a
follower's image adopted). A failed fsync ends them as a failed write
does, never asked again. An error writing
them ends them, the file removed under the notes' lock, never the
database's writes (`FileTimes::end`); at a database's own open, which
could not open, make or settle them, removed durably before it serves,
the directory synced where none were there too -- a writer's failed
write unlinked them unsynced -- the open failing, naming them, where they
cannot be removed or that sync fails (`times::remove_durably`). An open
to write whose sink keeps
none removes them durably, failing, naming them, where it cannot -- a
writer of the file's group in a directory it may not write -- and before
it writes; none there, it syncs nothing. Both take a name no file can
have -- too long, `<file>.times` beside a name of 250 bytes or more --
for none there, with no sync (`fs::no_such_name`). In a build that keeps none at all -- a
32-bit one, Windows's -- every open to write does, whatever its sink
answers (`Sink::keeps_times`, `fs::forget_times_unless_kept`), and
`forget_sync_log` removes them with no directory sync, their head's name
and their entries' bytes keeping them from another file: both by their
name (`fs::beside`), in every build, nothing naming `times.rs` where it is
not built, and an open that only reads removes nothing. A release from
before the times (v0.2.0 and earlier) keeps none, leaves them and settles
nothing: where it makes the last record noted before a kill again byte for
byte at the same place, the lost writes' entries hold and time what lies at
their numbers -- a record made again by its earlier attempt's time, a
record of other bytes before it, as long, by the lost write's, another
write's time. That is the one limit, and its remedy the operator's: after
such a release has written a file, `<file>.times` is removed before a later
server opens it (`times.rs`, *what they cannot settle*). An open of this
tree that keeps none meets it only where it found none because a writer's
failed write ended them with no sync, before a kill, and a power cut
after its writes undoes that unlink. A new way to
write or replace a database's file keeps them or removes them, says where
its appends end after (`Sink::appended_end`), and opens them under the
database's lock by `Writer::replaced` alone, where that syncs nothing;
`times::tests` hold the cut, a gap, a torn entry, an entry ahead of its
bytes, a file renamed in, notes written in either order or never, an entry
past a gap and one of an epoch before, what each open syncs, a device
numbered anew and back, and kills, power cuts and reopens by seed against
a disk that keeps any version of each page since its last fsync, in a
machine that numbers its devices anew
(`no_history_of_kills_and_power_cuts_gives_a_write_anothers_time`),
times an open ended and the power cut after its writes
(`times_an_open_could_not_open_are_gone_before_it_serves`), times a
writer ended, made anew by the next open
(`times_a_writer_ended_are_gone_once_an_open_makes_them_anew`), and once
an open that cannot make them removes them
(`times_a_writer_ended_are_gone_before_an_open_that_cannot_make_them_serves`), a base moved
back, an entry past the database's last write, one outside its slot and a
ring grown;
`fs::tests` and fennec-http's `replication::tests` where the appends end
after a cut, a rewrite and an image adopted, the writes after each timed, a
note's entries out of the times until its durability or its write behind
runs, a note that cannot be written, no fsync of the times under the lock,
the file synced before an open opens them
(`an_open_syncs_its_file_before_it_opens_the_times`), an open that cannot
remove them, or make their removal durable, failing (`an_open_whose_times_cannot_be_removed_fails_rather_than_serves`,
`an_open_that_keeps_no_times_and_cannot_remove_them_fails`,
`..._cannot_make_their_removal_durable_fails`,
`a_removal_the_directory_cannot_make_durable_fails_the_open`), an open
keeping none removing them
(`an_open_whose_sink_keeps_no_times_removes_them`), and a name with no
room for them opening (`side_files`' and `replication::tests`'
`a_file_whose_name_leaves_no_room_for_its_times_...`).
