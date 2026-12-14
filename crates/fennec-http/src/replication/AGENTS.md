# AGENTS.md

fennec-http's replication and archives -- what a primary ships and a copy takes, a write's time on a copy and in an archive, a reopened primary's records, a node's tenants archived over one stream, `/_changes`, `Fennec-After`, sealed archives, a replica's comparison with its primary and an archive in a bucket -- for code in `crates/fennec-http/src/replication.rs` and `crates/fennec-http/src/replication/`, which binds the archives (`archive.rs`, `node_archive.rs`, `node_stream.rs`, `seal.rs`, an archive in a bucket's `bucket_line.rs` and `bucket_line/`), the digest (`digest.rs`), `/_changes` (`cdc.rs`, `consumer_write`), a wait for a change (`Hub::reached`), a copy's role and a tenant's close (`Tenants::open_as`, `close`, `followers`), fennec-core's `wal`, `changes_in`, `Database::pin_image` and `adopt_side`, and the comparison `crates/fennec-server/` and fennec-shard's standby router start (`--replica-compare`, `compare::start`, `start_one`) too; the server's own archive (`serve_self`, `Archive::follow_on`) is held by [fennec-server's rule](../../../fennec-server/AGENTS.md) too; the times kept beside a file are [fennec-core's](../../../fennec-core/src/fs/AGENTS.md), the rest of fennec-http's rules in [its AGENTS.md](../../AGENTS.md), the rules every change meets in the root's [AGENTS.md](../../../../AGENTS.md). It is written from CLAUDE.md by `make agents-md`: edit that one.

## Invariants

### Replication and archives

**[Replication ships only what is on disk, by the change counter.](../../../../docs/design/replication.md#replication)**
Every write goes through `wal`, its record moving the counter by its
writes (`writes_in`); the history and a tail's graphs, which move none, are
never sent. A durable write waits for every stream keeping up
(`Feed::wait_sent`, `SENT_WAIT` at most, a lagging one not waited for); a
promotion halts the follower before it forks, and a following database
refuses writes (`Error::ReadOnly`). The follower's session looks at a halt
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
look that the release `fennec-server` still inlines `writes_in` there
(`objdump` of `Feed::push`, built `-C strip=none`), which a third caller
stopped. `Archive::take` archives no write before the latest it holds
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
`--sync 250`.

**[A node's tenants are archived over one stream](../../../../docs/design/replication.md#a-nodes-archive)**
(`fennec_http::node_stream`), a sender on each open tenant's feed:
`Tenants::close` refuses while it has a write left (`Feed::unsent`), and
whatever the stream does that can block sets `Sender::held` first, which
no durable write waits for; a sync waits for no stream
(`replication::unwaited`). Whatever makes, installs, deletes, promotes or
makes a tenant follow touches the stream, and an image on a history not
leading from an archive's end never lands among its changes
(`archive::Took::Diverged`).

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

**[An archive and a backup can be sealed](../../../../docs/design/replication.md#sealed-archives)**
(`seal.rs`, `--key-file`), never the live file. A frame's nonce, as every
key and nonce, is the system's randomness (`crypto::system_random`, read
with no descriptor), the seal refused without it: never the clock, which
only an id may fall back to (`crypto::id_u64`). A file (`FENECSL\x03`) is
sealed under HChaCha20 of its random id under HKDF-Expand of the key
(`seal::FILE_KEYS`), never under the key, whose ChaCha20 keystream in
versions 1 and 2 gives HChaCha20 of it away; each frame's tag over
the tag before it (the first's, the head) and its place; its head names
what it is (`seal::Binding`: role, archive, tenant, its name's numbers),
which every read holds it to (`Archive::held`), one read unopened
vouched for by its first frame (`seal::vouched_in`), `began` held and
`presence` sealed. A frame holds a mebibyte at most (`seal::FRAME`), its
length checked, never cast, a longer batch going out in frames of whole
records; a key file others can read is warned of (`seal::open_key`), never
refused. Versions 1 (0.1.7 to 0.2.0) and 2 still open, an
older segment gone on in by none, an older image or segment read only
before a line's first of version 3, an image of its end an upgraded
archiver seals before writing on -- a node's, each tenant's as it starts,
beside the stream -- where it stands noted once the file is in place
(`Archive::older`, `seal_before_version`, `landed`); only a key that
sealed none is free of their splices: the docs say to change keys. A
later version is refused by its number, and what a tag covers changes
only with the magic's version byte.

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

**[An archive in a bucket is one writer's, by generations claimed with create-only keys no one deletes while they fence.](../../../../docs/design/replication.md#an-archive-in-a-bucket)**
A line in a bucket (`bucket_line.rs`, `bucket_line/`) puts every object
once with `If-None-Match: *` (`objects::Objects`), each data key naming
the generation that put it (`names::Name`), a segment whole, never
appended. The holder of generation `g` holds its claim `gen/<g>.claim` and
renews by creating the next slot under `lease/<g>/`; a candidate takes the
slot after the newest it saw only once 1.1 leases passed on its own boot
clock (`lease::Moment`) since the answer that showed it, and a slot taken for `g + 1` ends `g` for any
candidate (`fence::Watch`). No key a line writes is a proper prefix of
another (`names::tests`): R2 lists such a pair out of byte order, which the
client refuses, and `mem::MemObjects` and the stand-in list as R2 does. An
error a store answers the fence with is kept, and every wait says it
(`Fence::failing`), never swallowed into a silent poll. No claim and no
`.start` is ever deleted, nor a slot of a generation that may live
(`prune::prune`): a deleted
create-only key takes a new create, which a candidate working from an old
view would win. A create answered with an error -- a store's throttling
past the client's patience among them -- is neither taken nor ours
(`Judged::Again`), sent again from its first send. The holder's fence
closes writes at the earlier of its lease's end and the lag bound, which
moves later only as a tick comes or a put returns (`fence::Lag`), and
unmarked reads at the lease's end. A reader takes a generation's writes
only up to where the next began (`read::View::range`), a rollup only
wholly inside it; every key and record it reads is parsed strictly
(`names`, `records`, fuzzed as `bucket_names` and `bucket_records`), every
object held to its listed size and its range before it is placed
(`read::checked`), its local name made from its numbers, read back whole
within `read::CHECKING`, a segment past one PUT's writes only once its
first write's head accounts for it (`read::one_write`). Above 16 MiB a
store keeps no sum: an image takes a time no earlier call named, a large
segment is judged by its bytes read back (`writer`). The transitions are
pure and tested inline (`fence::Lease`, `Watch`, `Lag`), the guarantees
against `mem::MemObjects` and its faults in `tests/bucket_line.rs`; a
change to a key, a record or a transition changes them and the design
file together.
