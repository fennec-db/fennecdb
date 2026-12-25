# AGENTS.md

fennec-server's invariants -- every way it stops is the one shutdown, it archives itself over a socket pair, a home in a bucket answers only under its lease, and a start as root becomes its user before it touches a file -- for code in `crates/fennec-server/`; the archive's rule binds fennec-http's `replication::serve_self` and fennec-archive's `Archive::follow_on` too, the bucket's its `Home`, `handle_home`, `answered_at_home`, `held_answered` and `refused_at_home`. A replica's comparison with its primary, which `main` starts (`--replica-compare`, `compare::start`), is fennec-http's: its rule is in [crates/fennec-http/src/replication/AGENTS.md](../fennec-http/src/replication/AGENTS.md), read before changing how the comparison is started. The rules every change meets, and where every other area's are, are in the root's [AGENTS.md](../../AGENTS.md). It is written from CLAUDE.md by `make agents-md`: edit that one.

## Invariants

### Durability

**[Every way a server stops is the one shutdown.](../../docs/design/durability.md#the-one-shutdown)**
A signal's handler -- on Windows every console event's but a service's
logoff's (`SetConsoleCtrlHandler`, Ctrl+C turned on), the close's, a
user's logoff's and the system shutdown's syncing before each wait and
holding until the exit --, `--exit-on-stdin-close`'s end of stdin
(`request_shutdown`) and a failure of what runs beside the database
(`stop_with`, its exit code) set one flag, `SHUTDOWN`; the syncer, a file's
or a node's, looks every `LOOK` whatever `--sync` is, syncs, checkpoints
-- each changed graph appended, the file never rewritten (`keep_graphs`) --
(only once `serving`, and exiting 0, `checkpoints`), lets the sync log go
and ends the file with its close's mark, for its next open to keep its
history (`Database::close_log`: held, the database is never dropped) and exits
holding the write lock, with 1 where the last sync failed or a storage error
had stopped the writes, a tenant's of a node too (`exit_with`). A new way down
sets that flag and never exits on its own. What fails before anything writes the file or runs beside it -- a
flag, the open, a port, both listeners bound straight after the open --
exits where it fails, having written only `<file>.lock` and what the open
does.

### Replication and archives

**[The server archives itself over a socket pair, the stream a replica gets.](../../docs/design/replication.md#the-server-archives-itself)**
`--archive-to <dir>` (`archive_self`) runs `fennec archive`'s own loop and
files (`Archive::follow_on`) on a thread, reading `replication::serve_self`
-- `stream`'s body, no token or listener, never listed, ended by
`conn::ending` nor waited for by a durable write -- over a loopback pair whose accepted end is held to the
connecting one's address (`pair`); an image is pinned on a pair of its own
beside it (`Asking::alone`), never on the writes' stream, its rename
another handle refuses on Windows tried again within the engine's bound
(`fs::rename_tried_again`). Without the flag
none of it runs: no feed is opened for it, no thread, no pair. A directory
archive fences nothing; one that cannot go on stops the server through the
one shutdown, which first flushes the database, waits for the archive to
hold it, then cuts its streams, its session syncing however it ends and a
failed sync ending it, never tried again (`Unsynced`). The file takes a history of its own (`settle_history`), or each stream after
the first is an image the archive refuses.

**[A server whose home is a bucket answers only under its generation's lease, and past it only a marked read.](../../docs/design/durability.md#a-server-whose-home-is-a-bucket)**
`--archive-to s3://` (`bucket_home`) claims a generation of the line
(fennec-archive's `bucket_line::fence`) under `<file>.lock` before the file opens -- the
store probed, a missing file restored as a reader before a live holder is
asked, caught up to the line's end as the claim read it, a file there held
to it -- and puts its `.start` there before any write. A `--restore-from`
line not there fails the start unless it is the one `--archive-to` begins:
no server starts empty for it. The engine refuses a
write past the lease's end or the 30 s lag bound as its block lands
(`Database::set_fence`, `Gate::writes`); `handle_home` refuses an unmarked
request past the lease as it is let in and asks again as its answer goes
out (`answered_at_home`: a landed write past it or the lag bound is
outcome unknown, a read 503), a held write's at its wait's end
(`held_answered`); every other path
an unmarked read takes -- a subscription at each turn, `/_changes` let in and
answered -- asks `refused_at_home`. A want and the one shutdown hand
over: writes closed, the last segment put, then the `.end`, never at a
change the bucket does not hold. Without a bucket no fence, thread or pair
exists. A new path that reads or writes the file meets the gate, held by
`tests/bucket_home.rs` and the design file together.

### Integrations and deploy

**[Started as root, a server becomes its user before it touches a
file.](../../docs/design/integrations.md#the-images-user)** Told one by
`--user` or `FENNEC_USER` (the image's, `65534:65534`), `main` calls
`user::start_as` straight after the arguments: before any file is opened --
the audit log, a secret, the policy, the CAs and `<file>.lock` are each
opened after it, never in the arguments' loop -- and before any thread;
`--ping` and `--mint-token` call `become_user` alone. `become_user` drops
the supplementary groups, the group, then the user, and fails the start
(2) unless the ids are the user's alone and `setuid(0)` fails. The
hand-over before it changes owners alone, through a descriptor of the inode
`user::plan` looked at (`hand_over`), and only of the directory the server
writes in and the database's files in it (`Writes::is_ours`, regular, one
name each); `plan` refuses `/`, a path through a link, a directory on `/`'s
file system or shared, and one holding anything else but `lost+found` --
said, never fatal, and the only thing a refused flag may follow. Started as
another user, the variable is passed over unread and a `--user` it is not is
refused. A file the start opens goes after the drop; a new kind of file in
a data directory is named by `Writes::is_ours`.
