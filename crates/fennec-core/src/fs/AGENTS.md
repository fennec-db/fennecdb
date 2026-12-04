# AGENTS.md

fennec-core's durability of a file's writes -- writes behind the lock, the sync log beside the file, the mode a file is made with and the times kept beside it -- for code in `crates/fennec-core/src/fs.rs` and `crates/fennec-core/src/fs/`, which binds the sync log (`synclog.rs`), the times (`times.rs`), `Database::write_behind` and, in fennec-http, the `Tee` and its feed's notes (`replication.rs`: `Tee::flush`, `Tee::write_behind`, `Tee::note_now`, `Feed::note`, `Feed::write_noted`, `FileTimes::end`) too; a replaced file's release in steps (`fs/release.rs`) is [the engine's](../engine/AGENTS.md), the rest of fennec-core's rules are in [its AGENTS.md](../../AGENTS.md), the rules every change meets in the root's [AGENTS.md](../../../../AGENTS.md). It is written from CLAUDE.md by `make agents-md`: edit that one.

## Invariants

### Durability

**[Buffered writes are written behind the lock](../../../../docs/design/durability.md#writes-behind-the-lock)**
(`Database::write_behind`), asked after every write no fsync follows.

**[A durable write syncs a log beside the file, not the file](../../../../docs/design/durability.md#the-sync-log)**
(Linux and Android, `synclog.rs`). Whatever renames a file into a
database's place gives it that file's mode (`fs::mode_like`), removes the
log first, durably (`fs::forget_sync_log`), and syncs the directory after
(`fs::sync_dir`, which on Windows flushes the renamed file, then its
directory). [Every file is made `0600`, a directory `0700`, by the call
that makes it](../../../../docs/design/durability.md#files-modes)
(`fs::private`), never narrowed after; a log made takes its database's
mode and a lock its writers' bits, a group's only in its group
(`fs::kept_mode`). A clean close removes the log once
the file is synced, and begins none after: what exits holding a database it
never drops -- a server's shutdown -- asks for it (`Database::close_log`),
and a sink around a file's passes it on.

**[A record's time is kept beside its file, and names it](../../../../docs/design/replication.md#a-reopened-primarys-records)**
(`<file>.times`, `times.rs`): written in place with `pwrite`, never
through a writable mapping -- a store a full disk cannot place is a
`SIGBUS` -- never grown nor synced as it goes, and read through a
read-only mapping. A note's entries are written after the database's lock
-- a `pwrite` waits on the journal a commit holds -- by whoever then writes
the file, before that write (`times::Writes`); under it only where the
sink writes the file there (`Tee::note_now`: a sync, a rewrite, an image
adopted, a close) and where an open or a replaced file settles them
(`Writer::open`). Each entry goes out in one `Writes` alone, never written
again with other words (`Writer::writes`): they reach the file in any
order, before or after the bytes they time -- a durability writes every
writer's pending bytes -- and one that never does is a gap. Read only
beside the file its head names -- device, inode and a CRC of its first 4
KiB (`times::is`) -- a torn entry ending its chain, and an entry only
where the file holds the bytes it was noted after, where its appends then
ended (`Mark::held_by`): a write a crash lost lends its time to no write
under its number, whoever wrote it. An open to write reads every slot and
moves the epoch past every one the ring holds before the database serves,
so no entry past the one it keeps counts again -- past the file's end,
past a gap, on its way from a writer before (`times::kept`); an entry of
an epoch before that the new base would count is zeroed and that synced
first, and the head is synced where an entry that counted stops counting.
An error writing them ends them, the file removed under the notes' lock,
never the database's writes (`FileTimes::end`); an open whose sink keeps
none removes them durably (`Sink::keeps_times`, `fs::open_with`), and
`forget_sync_log` removes them with no directory sync, their head's name
and their entries' bytes keeping them from another file. A new way to
write or replace a database's file keeps them or removes them, and says
where its appends end after (`Sink::appended_end`); `times::tests` hold
the cut, a gap, a torn entry, an entry ahead of its bytes, a file renamed
in, notes written in either order or never, an entry past a gap and one
of an epoch before, `fs::tests` and fennec-http's `replication::tests`
where the appends end after a cut, a rewrite and an image adopted, the
writes after each timed, and a note's entries out of the times until its
durability or its write behind runs.
