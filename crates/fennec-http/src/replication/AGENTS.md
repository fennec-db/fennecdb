# AGENTS.md

fennec-http's replication and archives -- what a primary ships and a copy takes, a write's time on a copy and in an archive, a reopened primary's records, a node's tenants archived over one stream, `/_changes`, `Fennec-After` and a replica's comparison with its primary -- for code in `crates/fennec-http/src/replication.rs` and `crates/fennec-http/src/replication/`, which binds a node's stream (`node_stream.rs`), what fennec-archive takes from a stream (`crates/fennec-archive/src/archive.rs`, `node_archive.rs`), the digest (`digest.rs`), `/_changes` (`cdc.rs`, `consumer_write`), a wait for a change (`Hub::reached`), a copy's role and a tenant's close (`Tenants::open_as`, `close`, `followers`), a stream's resume and seed (`sse::resumes`, `Part`), a server's run in its file (`Database::stopped_clean`, `note_run`, `close_log`) and the sync's history (`fennec_abi::sync`, `web/fennec.js`), fennec-core's `wal`, `changes_in`, `Database::pin_image` and `adopt_side`, and the comparison `crates/fennec-server/` and fennec-shard's standby router start (`--replica-compare`, `compare::start`, `start_one`) too; the server's own archive (`serve_self`, `Archive::follow_on`) is held by [fennec-server's rule](../../../fennec-server/AGENTS.md) too, sealed archives and an archive in a bucket by [fennec-archive's](../../../fennec-archive/AGENTS.md); the times kept beside a file are [fennec-core's](../../../fennec-core/src/fs/AGENTS.md), the rest of fennec-http's rules in [its AGENTS.md](../../AGENTS.md), the rules every change meets in the root's [AGENTS.md](../../../../AGENTS.md). It is written from CLAUDE.md by `make agents-md`: edit that one.

## Invariants

### Replication and archives

**[Replication ships only what is on disk, by the change counter.](../../../../docs/design/replication.md#replication)**
Every write goes through `wal`, its record moving the counter by its
writes (`writes_in`); the history and a tail's graphs, which move none, are
never sent. A durable write waits for every stream keeping up
(`Feed::wait_sent`, `SENT_WAIT` at most, a lagging one not waited for),
the primary's status saying which it waits for now (`waited`,
`Feed::waits_for`) and its scrape counting each sync that waited one out
(`fennec_replication_sent_waits_timed_out_total`; a `--dir` node's the
process's, `SENT_WAITS_OUT`, never its open tenants' summed), read off
what the wait keeps, a write's way adding only a timed-out wait's count; a
promotion halts the follower before it forks, and a following database
refuses writes (`Error::ReadOnly`). `POST /_replication/promote` reads
nothing past its path and refuses what is sent there (400, `promoting`),
nothing taking a promotion back; a tenant's, and a follow, come from a
router, upgraded before its nodes: a member they do not know is passed
over, one they do of another kind refused (`admin::members`,
[what a route takes](../../../../docs/design/router.md#what-an-admin-route-takes)).
The follower's session looks at a halt
before each message it reads, as an archiver's does, never at the
socket's cut alone: on Windows a cut ends only a read already waiting. A
panic in a session is its failure (`Follower::session_caught`), one
applying the primary's records caught with the lock held, one past them
failing the copy (`Changing`); the thread says its end however it comes
(`Ends`), which a halt waits on. A message is held to its kind's bound
before a byte of it is read, and grown as it comes (`read_kind`). The
session looks at a halt as an image has arrived and once it is loaded,
before `Changing` (`Follower::halted`); a message's growth is asked with
`try_reserve_exact`, refused in words (`read_kind`); a peer's words reach
a log line or the status cut and escaped (`peer_words`). A stream says
where its disk
stands every `ALIVE`, behind as caught up (`Turns::told`), which a
copy's `behind` counts from. A
restart reads a copy's role from its file: one made to follow says so on
disk before the follow is answered (`Tenants::open_as` syncs it), and an
image is taken with the record saying it inside its rename. [An image goes
out as a pin takes it](../../../../docs/design/replication.md#an-image-sent-as-it-is-read)
(`Database::pin_image`: a follow's, a backup's, an archive's, a move's),
written as it is read, no lock held (`image_message`), its bytes
`snapshot()`'s at its change (fennec-core's `tests/pinned.rs`), ended
below 64 KiB/s past `SILENCE` (`Pace`), [and is taken as it
arrives](../../../../docs/design/replication.md#an-image-taken-as-it-arrives),
written to disk and checked as it streams (`take_image`) -- a copy's
beside its file, renamed in by its sink (`Database::adopt_side`), one torn
or refused leaving the file as it was (`tests/images_taken.rs`): never held
whole, each side's heap a constant beside its indexes
(`tests/message_peak.rs`, fennec-shard's `move_peak.rs`).

**[A copy keeps the time its primary appended each write at, and an
archive's times run in order.](../../../../docs/design/replication.md#a-writes-time)**
A follower hands the times a `W` message carries to its feed for the
records it landed (`Feed::sent_times`), under the write lock and before
its flush, so nothing is sent with the copy's own clock -- not to a copy of
it, its `/_changes` nor an archive cut from it -- but the landed prefix of
an apply refused part way under `--replication-buffer 0` or `1`, until the
next image; a promoted copy times its own writes. Never in `Feed::push`: a
primary's write path stays the code it was, and a change near it owes a
look that `writes_in` is still inlined there on aarch64 musl, in the perf
gate's release-profile program (`objdump -d` of `Feed::push`, built `-C
strip=none`), which a third caller stopped; macOS arm64's release
`fennec-server` calls it out of line already. `Archive::take` archives no write before the latest it holds
(`Writer::latest`), nor `hello` an image before it: `prune` reads image
times as in order.

**[A primary opened again sends the records its file holds, each timed.](../../../../docs/design/replication.md#a-reopened-primarys-records)**
A place before the feed's last start (`Notes::started`) is read from the
file after its image (`Feed::file_tail`, from the nearest place a reader
reached, `Notes::places`), on disk only, each record sent with the time
`<file>.times` keeps for it and none past the first it keeps none for: a
gap, its reader sent an image or a 410 as before, a stream with nothing
timed to send never begun. Times are noted at a flush, sync or write
behind, bound to where the appends end (`Feed::note`, `Tee::mark`), never
in `Feed::push`; a place the ring let go of takes an image. They sit behind
one pointer beside the ring (`Feed::file`), never in the `Ring` nor inline
in the feed. A change to what the feed holds owes
`push_stays_within_128_bytes_of_the_ring_lock`,
`the_times_stay_out_of_the_feed` and a run paired with main's under
`--sync 250`. A stop rewrites no file: a server's checkpoint and a node's
close of a tenant append each changed graph (`Database::keep_graphs`),
where an image took the records out and cost every reader behind the stop
an image (fennec-server's `tests/replica.rs`).

**[A node's tenants are archived over one stream](../../../../docs/design/replication.md#a-nodes-archive)**
(`fennec_http::node_stream`), a sender on each open tenant's feed:
`Tenants::close` refuses while it has a write left (`Feed::unsent`), and
whatever the stream does that can block sets `Sender::held` first, which
no durable write waits for; a sync waits for no stream
(`replication::unwaited`). Whatever makes, installs, deletes, promotes or
makes a tenant follow touches the stream, and an image on a history not
leading from an archive's end never lands among its changes, the stream's
(`archive::Took::Diverged`) or a backup's (`Archive::leads`), nor another
database's after them, told by its lineage's first id wherever an archive is
kept (`Took::judge`). A root that
holds neither a line nor its node's name is none, never one of no tenants
(`node_archive::root_lines`), and no directory is a root and one database's
archive both (`Archive::no_root`, `node_archive::no_databases`).

**[`/_changes` reads the writes on disk, documents and all](../../../../docs/design/replication.md#change-data-capture)**
(`Database::changes_in`): only what an fsync covered, never with writes
missing (410); a scoped token is refused. A consumer is made by a `POST`,
which never moves one that is there (200 at its place, 409 for a `since`
ahead of it), and moved by a `PATCH` alone, which makes none
(`cdc::make`, `cdc::commit`); on a tenant each is a write held against a
move and the lease (`consumer_write`).

**[A read can wait for a write on a replica](../../../../docs/design/replication.md#fennec-after)**
(`Hub::reached`): served once the database holds that change or 504
after `Fennec-Wait` (30 s at most), never before. Every wait comes after
its token (`admitted`), a stream's before its head.

**[A stream resumes on its history, which an unclean open forks.](../../../../docs/design/replication.md#a-streams-history)**
A change stream is sent a write before its fsync, under every `--sync`, so
every open that writes a file ending neither with a close's mark nor at an
image (`Database::stopped_clean`) -- a tool's, a start that stops before it
serves -- forks its history where the file came back, before anything it
writes: inside the cut of a torn tail, after its mark, or appended and
fsynced, the close marking it after (`fs::FileSink::cut`, `kept`,
`MARK_AT_CLOSE`). A following file forks not, and a role read off the file
goes by the history it held (`history_found`). A server then notes its run,
fsynced before it serves (`Database::note_run`, the file's own fsync: no
sync log begun), again after each rewrite's image (`note_after_image`) and
at a promotion; a stop ends the file with the mark, synced (`close_log`).
A seed's last part names its history after its rows; a stream resumed
goes on only where the history it names -- `since=<seq>@<history>`, or
`Fennec-History` beside no `Fennec-After` -- holds that change
(`sse::resumes`, `History::holds`: none named is the root's, up to its
first fork), and is seeded again otherwise; a stream open across a
promotion goes on, its next resume past the fork is seeded. The sync keeps it per shape in
`_sync_history`, written by seeds alone, and sends it back
(`fennec_abi::sync`, `web/fennec.js`), both runners held to one scenario.
Never answer a resume from the ring on a cursor no history holds.

**[A replica compares its digest with its primary's at one change.](../../../../docs/design/replication.md#a-replica-compares-itself)**
Every `--replica-compare` seconds (`compare::start`; 0, none) a replica --
a file's, or a standby router's directory (`compare::start_one`) -- and
each copy a `--dir` node holds (`Tenants::followers`), asks its
primary's `GET /_replication/digest` with the replication token, and is
pinned at exactly the change the answer's head names before the primary
walks (`digest::kept_answer`) by its follower, its only writer, between
two of its primary's records (`Follower::stand_at`, `land`,
`engine::records_through`). The walk runs on the comparison's thread,
never on the apply path, which loads one atomic a message where none
waits. A copy past that change is skipped and counted, never compared
where it stands; a difference is an error line naming both digests, the
change and each collection that differs, counted
(`fennec_replica_comparisons_*`, a node's `fennec_copies_comparisons_*`)
and shown in `/_replication/status`, never repaired; 0.2.0's 404, told by
its body, is said once and not asked again, any other asked again. The
primary walks one at a time, keeping its last digest by history, change
and compacts (`digest::Kept`). Whatever else comes to write a replica's
copy is held to the pin first.

**[A replication message is met in the simulator.](../../../../docs/design/replication.md#the-simulator)**
The follower's handling of a message is its steps (`took_hello`,
`took_image`, `took_writes`, `took_alive`), and the stream's its opening
(`judged!`, `hello_body!`) and its turn (`Turns::turn`), which the threads
and `crates/fennec-sim`'s follow and compare subjects both run, each given
its time (`Clocks`). A durable write's wait for its streams is
`Feed::sent_by`'s decision, the scheduler's under the cfg
(`replication::sim::take`). A new message kind or step is sent by the
simulated primary and met under its faults, and no step reads a clock or
waits itself.
