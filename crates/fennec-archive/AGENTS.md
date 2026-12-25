# AGENTS.md

fennec-archive's invariants -- sealed archives and backups, and an archive in a bucket held by one writer -- for code in `crates/fennec-archive/`: the archive into a directory (`src/archive.rs`), a node's (`src/node_archive.rs`, into a bucket `src/node_archive/bucket.rs`), the seal (`src/seal.rs`) and a line in a bucket (`src/bucket_line.rs`, `src/bucket_line/`), which sit above fennec-http and bind the randomness, the keys and the store they take from it (`crypto::system_random`, `crypto::id_u64`, `objects::Objects`, `lease::Moment`) too. What the archive takes from a primary's stream -- a write's time, the order of its images, a node's stream and a history it does not lead from -- is [replication's](../fennec-http/src/replication/AGENTS.md), the server's own archive and home in a bucket [fennec-server's](../fennec-server/AGENTS.md), the rules every change meets the root's [AGENTS.md](../../AGENTS.md). It is written from CLAUDE.md by `make agents-md`: edit that one.

## Invariants

### Replication and archives

**[An archive and a backup can be sealed](../../docs/design/replication.md#sealed-archives)**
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
`presence` sealed. An archive is sealed whole or not at all: whatever is
about to write one, an archiver or a backup, is held first to the kind of
what is there (`Archive::history`, `alike`), a node's root to its key before
the node is dialled (`node_archive::held_to_key`). A frame holds a mebibyte at
most (`seal::FRAME`), its length checked, never cast, a longer batch going
out in frames of whole records; a key file others can read is warned of
(`seal::open_key`), never refused. Versions 1 (0.1.7 to 0.2.0) and 2 still
open, an older segment gone on in by none, an older image or segment read only
before a line's first of version 3, an image of its end an upgraded
archiver seals before writing on -- a node's, each tenant's as it starts,
beside the stream -- where it stands noted once the file is in place
(`Archive::older`, `seal_before_version`, `landed`); only a key that
sealed none is free of their splices: the docs say to change keys. A
later version is refused by its number, and what a tag covers changes
only with the magic's version byte.

**[An archive in a bucket is one writer's, by generations claimed with create-only keys no one deletes while they fence.](../../docs/design/replication.md#an-archive-in-a-bucket)**
A line in a bucket (`bucket_line.rs`, `bucket_line/`) puts every object
once with `If-None-Match: *` (`objects::Objects`), each data key naming
the generation that put it (`names::Name`), a segment whole, never
appended. The holder of generation `g` holds its claim `gen/<g>.claim` and
renews by creating the next slot under `lease/<g>/`; a candidate takes the
slot after the newest it saw -- on a line its key opens alone, tried
before it claims anything (`fence::opens`) -- only once 1.1 leases passed on its own boot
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
only up to where the generation above it on the line's chain began -- the
`.start` naming it `after` (`read::View::range`), a `.start` off the chain
read as nothing -- a rollup only wholly inside it; a change missing is
refused by its number but where an image ends the gap, which a restore
around it passes and a verify names (`Pick::short`, `read::fetch_whole`);
every key and record it reads is parsed strictly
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
file together. Every key and record a scripted line writes, plain and
sealed, is held to `tests/bucket_layout.golden` (`make
bucket-layout-golden`), a line of it changed or gone a break; and
`tests/bucket-v1/`, written once before 1.0, is read by every later build
as it was written and never written again.

**[A node's tenants in a bucket are fenced by the root's one generation, each tenant's line a line alone.](../../docs/design/replication.md#a-nodes-tenants-in-a-bucket)**
A node's archiver into a bucket (`node_archive::bucket`) holds the fence
of `.node/` (`fence::Fence`, unchanged) and puts nothing in any line but
while it sees that lease held, asked before every put (`Gated`); a
tenant's line takes the root's
generation numbers, its `.start` put before the generation's first
object in it, at the end the generation read for it after its claim and
asked the node from, `after` the head that read found; its `.end` at a
clean stop before the root's manifest and `.end`, which go only once
every put returned. At `SETTLED` after its claim (`root::SETTLED`), when
no earlier generation's record can land, the holder lists every line
again and answers a late `.start` in a line it has not begun with its
own, and a late note that disagrees with the stream with a note once the
stream has said anything of the tenant. A tenant's current line is the highest-numbered that began. A line's
`fennec-line` says its kind, created before any other key of it once no
record of the other kind is found, and a writer refuses a line of another
kind (`Line::open_or_make`). No key under a root is a proper prefix of
another (`root::tests`), and fennec deletes no line record, `.start`,
claim or `fennec-line`. An idle tenant costs no request, nor one the
stream says is gone, and a written one is owed its image until one is
put: its mark taken only as the image is asked for, while reads are
open, and put back where it fails (`images_beside`). A root follows
one node: a holder whose predecessor on the chain of starts named another
node in its claim (`host_with_node`) puts nothing, ends its generation and
refuses naming both (`NodeMoved`, the shell's exit 2), unless told the
node moved (`--node-moved`); a directory's root keeps its node in
`archiving.node`, held so (`NodeArchive::bind_node`). The guarantees
are held in `tests/node_bucket.rs` against `mem::MemObjects`, its layout
by the line's golden and fixture; a change to the root's keys, records or
session changes them and the design file together.
