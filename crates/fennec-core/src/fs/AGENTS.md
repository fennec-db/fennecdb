# AGENTS.md

fennec-core's durability of a file's writes -- writes behind the lock, the sync log beside the file, the mode a file is made with and the times kept beside it -- for code in `crates/fennec-core/src/fs.rs` and `crates/fennec-core/src/fs/`, which binds the sync log (`synclog.rs`), the times (`times.rs`) and `Database::write_behind` too; a replaced file's release in steps (`fs/release.rs`) is [the engine's](../engine/AGENTS.md), the rest of fennec-core's rules are in [its AGENTS.md](../../AGENTS.md), the rules every change meets in the root's [AGENTS.md](../../../../AGENTS.md). It is written from CLAUDE.md by `make agents-md`: edit that one.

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
(`<file>.times`, `times.rs`): written in place through a mapping, never
grown nor synced as it goes; read only beside the file its head names --
device, inode and a CRC of its first 4 KiB (`times::is`) -- a torn entry
ending its chain. No time is read for a write the file does not hold: the
first entry after an open cuts what runs past the file's end and moves the
epoch on, synced (`Writer::settle`); an open to write whose sink keeps
none (`Sink::keeps_times`, `fs::open_with`) and `forget_sync_log` remove
the file. A new way to write or replace a database's file keeps them or
removes them; `times::tests` hold the cut, a gap, a torn entry and a file
renamed in.
