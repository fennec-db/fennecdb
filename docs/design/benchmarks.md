# Benchmarks

The long form of the invariants [crates/fennec-bench/CLAUDE.md](../../crates/fennec-bench/CLAUDE.md) lists under *Benchmarks*: what `make scale-bench` and `make ycsb` measure and how, the two regimes `ycsb` runs in a container under a memory limit -- [data larger than memory](#data-larger-than-memory) and [the soak](#the-soak) --, [the night](#the-night) a release candidate is measured beside the release before it, [the smoke run](#the-smoke-run) that keeps every target behind a figure running, [the gate](#the-gate) every pull request's instruction counts are held to, and [the budgets](#binary-sizes) the binaries a release ships are held to. The first two sections are paragraphs moved word for word from CLAUDE.md, which keeps its rule in a few sentences and links here; "above" and "below" in them refer to the order the invariants had there, which [README.md](README.md#the-original-order) lists. [Instruction counts](#instruction-counts) holds no invariant of the code: it is how two builds' counts are read on macOS, which `tools/instr/` runs. [Binary sizes](#binary-sizes) is how the binaries a release ships are measured and held to their budgets, which CI's build job does.

## scale-bench

**`make scale-bench` holds fennec-server to pgvector, each over its own
protocol.** fennec-server is asked over HTTP by a keep-alive client written
in the bench crate (`fennec-bench/src/http.rs`), PostgreSQL by the
`postgres` crate with pgvector-rust's types, with the same vectors and m and
ef_construction, and each side takes its best way: fennec-server keeps its
graph as JSON arrays of rows land (`POST /<collection>`), pgvector builds
after a binary COPY in memory on every core (`parallel_workers`: 768-dim
vectors live in TOAST, and PostgreSQL planned one process for them), reads
its index into its buffers and searches a filter with `iterative_scan`; the
container needs 2 GB of shared memory for that build (`pgvector-up`).
At a million 128-dim vectors fennec-server loads and indexes in 49.6 s against
108.5, on 612 MB of disk against 1 432, its engine counting 738 MB against
PostgreSQL's 1 131 (its container's anonymous memory and the shared memory
of its buffers, from its cgroup; macOS puts fennec-server's physical
footprint at 992), answers a beam of 100 with 99.1% recall in 0.141 ms
against 98.6% in 2.08, a filter keeping 1% in 0.67 ms against 16.1, and
eight clients at 18 852 queries/s against 2 289; at 250 000 x 768, 39.9 s
against 79.9 and 99.8% in 0.431 ms against 98.1% in 4.22 (`site/content/docs/benchmarks-vector.html#scale`). The laptop this was
measured on is a fanless M1 Air, which slows to a third under minutes of
load on every core: a comparison runs its sides in turns (`--only fennec`,
then `--only pg`), each after idle minutes, and a figure from a hot run is
not one.

## YCSB

**`make ycsb` is fennecdb as a general database.** YCSB's core workloads
A-F written in the bench crate (`fennec-bench/src/bin/ycsb.rs`) rather than
run through the Java YCSB, to its definitions: ten fields of 100 random
characters, a read the whole record, an update one field, its scrambled
zipfian (0.99, FNV-hashed over ten billion items), its skewed-latest for
D, scans of 1 to 100 records for E. The key is an integer from 1
(`insertorder=ordered`, no `user` prefix), so each system keys by what it
keys best by: `id`, `INTEGER PRIMARY KEY`, a `bigint` primary key,
`_id`; E's scan is `where id >= $1 limit n`, the id index walked from
the key, no `@sorted`. A key not yet acknowledged is never drawn: an
insert publishes a bound below its key before it takes one (`Keys`).
fennecdb in process against SQLite (a connection a thread, WAL, mapped),
fennec-server over HTTP against PostgreSQL 17 and MongoDB 8, each started
in a container for its turn and removed with its volume, so the VM holds
one at a time; `server-docker` is the same server in a container, which
shows Docker's share -- its network, and an fsync in the VM that is not
macOS's `F_FULLFSYNC`. Durable is an fsync a write in each engine's own
terms (a flush and its durability, `synchronous=FULL` with `fullfsync`,
`synchronous_commit=on`, `j: true`), buffered its default
(`--sync 250`, `NORMAL`, `off`, `j: false`); C writes nothing and runs
once. A server switching modes is stopped with SIGTERM, which syncs: a
kill lost the last 250 ms of the load, and the next update found no row.
Redis 7 (`redis`, redis-rs 1.7.1, a connection a thread) keeps a record
as YCSB's own binding does -- a hash a key, `HGETALL` and `HSET`, every
key in the `_indices` sorted set a scan reads by `ZRANGEBYSCORE` -- but
scored by the key, not a hash of its text, so a scan reads keys in order
as elsewhere, an insert's `HSET` and `ZADD` one `MULTI`/`EXEC` and a
scan's `HGETALL`s one pipeline. Durable is `appendfsync always`,
buffered `everysec`, and `snapshot` -- its image as it comes, RDB
snapshots alone, minutes of writes a crash loses -- a mode of its own
the others pass over (`System::modes`); the default snapshots stay on in
all three, as Redis's persistence page advises. Its container starts
afresh for each load, which ends with a `BGSAVE` and a `BGREWRITEAOF`
run out, so no fork the load made due falls in a cell. After each phase
a container's memory -- `anon` and `shmem` of its cgroup, read through a
container sharing its processes, fennec-server's image having no `cat` --
is a `memory-<phase>` line beside the size. A size read through a
container or a connection of its own -- fennec-server's in Docker, Redis's,
PostgreSQL's -- is read once a cell's clients stop, not every 100 ms
beside them (`System::size_beside`): two `docker run`s a second in the VM
took fennec-server's C at one client from 3.14-3.17 k to 2.33-2.38 k.
benchmarks-ycsb.html's Redis part
sits between `ycsb redis` markers that `site/build.py` takes out until
the results hold a Redis cell, its figures written in from the medians
(`ycsb_redis`); `ycsb/run-redis.sh` is its run, a `--verify` pass first,
under the hardware's label, which it asks for before anything else
(`FENNEC_BENCH_MACHINE`, [below](#ycsb)).
Each cell is 30 s after a 5 s warm-up, and starts once a one-core probe
runs within 4% of its idle time (`cool`), the probe's ratio written with
the cell; the systems take turns with three idle minutes between them.
Latencies go into a log-linear histogram, 64 steps an octave.
`--verify` holds every answer to what was written (`check`): each
thread logs its operations and answers into its own `Vec`, and after the
cell a read must hold, field by field, a value a write that could have
been the last one left (one ended before it and not followed by another
that did, or one overlapping it), and never go back on a read that ended
before it began -- the register is atomic, not merely regular, so the reads
are held in the order they ended -- a scan consecutive keys as far as it
could see, a write one record -- every write logged, since a read under
concurrent writes is judged by every write's span, and nothing compared
in an operation's time. The rule is `src/register.rs`'s, which the soak
holds its hours to as well (below). A pass over all six systems found no mismatch
(`ycsb/verify.tsv`). `results/ycsb.tsv` is the three runs the site
quotes, appended to and never rewritten -- a run's cell measured again
counts as its last line, and a run a later one replaced is named in
`results/superseded.tsv` (family, run, the cell's leading fields) and counts in no median (`ycsb report`, `site/build.py`)
-- and `site/build.py` holds every YCSB figure on the site to its median
there, the full grid row by row.

Every family's results are one schema, `results/<family>.tsv`: run, commit,
machine, date, family, cell, metric, value, a line a value (`ycsb` writes
`<system>:<mode>:<workload>:<threads>` as the cell and each column as a
metric). `site/build.py` takes the median of each `(family, cell, metric)`
and holds every figure with a unit in README.md, the home page,
benchmarks.html and the `vs-*` pages to one (a `CLAIMS` entry, or a
`FIGURES` one for the families other than YCSB); the detail pages carry a
dated "measured at" note. The YCSB runs migrated from the old wide file took
their commit from the first commit that held the line, which is where the
results were committed, not necessarily the build measured. A figure no
recorded run backs is a `hand` run on the machine `hand-measured`, its
commit and date those of when the figure was first published, not of a
build that measured it; the release
candidates' nights replace those rows with measured runs ([the night](#the-night)).
`tools/bench_record.py` appends a run's values in the schema, a bench's
as it measured them (`make requests-bench RECORD=<run id>`). A claim holds
what it names and nothing else: every claim passed while 23 measured figures
stood on those pages under none (the mirror's two latencies, the 4-writer
cells, three nDCG scores, a ratio of sizes that had gone from 21 to 13), so
the build sweeps the pages too (`sweep_report`) and fails on a number
written like a measurement -- a unit of time, size or rate however it is
written (`400 MB/s`, `40 milliseconds`, `3s`, `1,234 ms`), a ratio's, a
score's decimal point, a numeric cell -- that neither a claim's group covers
nor `figures.NOT_MEASURED` names with the reason it is none: a version, a
limit, a setting of the run. The scripts that draw the home page's scenes
are swept for a number with a unit (the hero's log line drew the round
trip's 0.022 ms under no claim beside the page's own held cell), and a
passing build prints the sweep's counts and files, so its log tells a sweep
that found nothing from one that did not run. Out of its reach: a figure
spelled in words, a count with no unit outside a numeric cell, what stands
in code (a flag's value: reading it would ask an entry of every example)
and a number a script computes. A ratio a page draws from two held figures is
computed from them (`figures.RATIOS`), and what a cell did on a day whose
runs were replaced is held to that day's lines, which stay in the file
(`ycsbwas:<date>:...`). Rejected: an allowlist by number alone (the same
`1` is a lease in one sentence and a percentage in the next; an entry is a
pattern over its sentence, and fails once it matches nothing or excuses
nothing), and sweeping every page of the docs at once (the sweep finds
some 500 figures under no claim on benchmarks-requests, -text and -vector
alone, which their dated note covers until a night measures them).
Docker's VM syncs a
write in 0.08-0.10 ms where the Mac's `F_FULLFSYNC` takes 3.9
(`ycsb/fsync.txt`), so the durable server comparison is `server-docker`
against PostgreSQL and MongoDB, all in the VM, the native server beside
them. fennecdb's buffered reads lost to SQLite's after the updates for the
engine's reason, not the harness's: an update writes the record again at
the file's end, the file outgrew the page cache, and a profile put 86% of
a one-thread read on its page coming in (`ycsb/profile-c1.txt`). Runs
`c1`-`c3` measured fennecdb and fennec-server again with the file compacting
itself (below; the harness starts the engine's `Compactor` as an app's
library does, `--no-auto-compact` for neither): C at one thread 30.1k ->
438k against SQLite's 279k, B 30.8k -> 410k, D 62.6k -> 432k, and fennecdb
ahead of SQLite in every in-process cell; the buffered file stood at 3.7-4.0
GB after D, between compacts of a file A grows by 100 MB a second. Official
YCSB 0.17.0 against the same containers came within -14% to +2% of the
harness (`ycsb/calibration/`). Docker's network moves from day to day --
PostgreSQL's C at one client was 3.34 k, 3.00 k and 3.53 k on three -- so
the one-client server cells were measured again on 2026-10-04 with
PostgreSQL beside them in turns, under the same run ids (`c1`-`c3`,
`r1`-`r3`), each cell counting as its run's last line. `make
roundtrip-bench` took the round trip apart: of a 0.29 ms read in Docker
about 0.25 is Docker's port forwarding, the server's part 0.023 ms and
PostgreSQL's bind and execute 0.016, so the published guess that a binary
protocol answers sooner was not the cause; the durable gap was the fsync
of a growing file (the sync log, above): durable A 2.24 k -> 3.27 k at one
client against PostgreSQL's 2.60 k, even at 16. E's scans were
fennec-server's own -- 213-220 us inside for 50 rows, 37 page faults --
and a plain `get` written as JSON from the stored rows (below) took E at
one client 1.03 k -> 1.62 k buffered against 1.34 k, 1.06 k -> 1.82 k
durable against 1.39 k. B, C, D and E were measured again on 2026-10-05,
servers and PostgreSQL in turns under the same ids, run 1 again on a quiet
machine after its idle probe was taken at a load of five; C stays 3.19 k
against 3.66 k, with each server's part of a read under 0.02 of 0.29 ms
and PostgreSQL's own B at 2.65 k beside its C: the rest moves with the VM.
Then every server cell, 1, 4 and 16 clients, was measured in one night,
2026-10-13 (`rx1`-`rx3`: fennec-server natively and in Docker, PostgreSQL,
MongoDB and Redis in turns), superseding the servers' `c`, PostgreSQL's
and MongoDB's `r` runs and the `rd` attempt sized beside the cells: the
server in Docker leads the other three in every cell but buffered C and
F at one client, 3.07 k against PostgreSQL's 3.14 k and 2.07 k against
2.09 k, and Redis in every one.

**A line's machine is a label for the hardware**, never a host's name:
the site publishes it beside every figure, and a host's name is its
owner's to choose. `site/build.py` lists the labels a line may name, each
with what it names (`MACHINES`, beside `RESULTS_COLUMNS`: `m1-air`, an M1
MacBook Air with 8 cores and 8 GiB; `hand-measured`, a figure a page
carried before a run was recorded), and refuses to build on a line of the
families' files or `base/`'s naming any other, its file and line said
(`unlabelled_machines`, `site/test_results.py`): a new machine is a line
added there on purpose. The label is `FENNEC_BENCH_MACHINE`. Every script
that appends to the tree's results -- the soak, the larger-than-memory
run, capacity, the night (its dry run too) and the Redis comparison --
asks for it first, before anything is built, started or asked of Docker,
and refuses one unset, empty, holding more than letters, digits, `.`, `_`
and `-`, this host's name as `hostname` or `hostname -s` prints it, or,
where its lines go to the tree's results (a `crates/fennec-bench/results`
directory or its `base/`), one `MACHINES` does not list, saying what to
set and why (`ycsb/env-check.sh`'s `env_machine`, which each
`--self-test` and `tools/test_night_ab.py` hold, the list read off
build.py's text by `tools/bench_record.py`'s `machines`); each
`--preflight` says it last, its builds made all the same.
`tools/bench_record.py` refuses the tree's results the same, unset or
unlisted, and `make <bench> RECORD=<run>` with no label before its recipe
builds anything (`RECORDED`); `make browser-speed`'s harness, which
appends there with no `RECORD`, asks the same before it reads the load or
launches a browser -- under the target once its module is built -- where
`bench_record.py` is handed its rows only after every cell is measured
([js-client.md](js-client.md#measured-in-real-browsers)); `ycsb` refuses a
line for the tree's results without the label, before its first cell, and
leaves an unlisted one to the build. `bench_record.py` and `ycsb` fall
back to `hostname -s` only for a run by
hand into a file elsewhere, `ycsb.tsv` in the working directory: the
smoke names its machine `smoke`, and a dry run asks for the label as a
run does. Rejected: a fallback the build alone catches, which would leave
a night's lines to be relabelled by hand; a rule on the label's form, or
on `hostname -s` alone, which a Linux host's name, a Mac's `<host>.local`
and a slip of `m1-air` pass. The one rewrite of committed lines:
`soak.tsv`'s 435 and `ycsb_larger.tsv`'s 2 074 named the Mac by its host
name, the scripts having set no label, until the owner had them
relabelled `m1-air` on 2026-12-05 -- nothing else of a line changed, each
file with its third column cut out byte for byte what it was.

A cell can run open loop (`--rate <ops/s>`): each thread keeps a schedule
of send times, an operation every `threads / rate` seconds, the threads'
schedules staggered, and an operation's time runs from when it was due,
not from when it went out, so a stall counts the wait of every operation
queued behind it -- coordinated omission, which a closed loop hides by
slowing its clients down with the server. `seed.rs` measures its writes
so. A test holds it: one 200 ms stall in a second at 1 000 a second puts
the p99 at the stall open loop and leaves it at nothing closed
(`open_loop_counts_the_wait_behind_a_stall`). The closed loop stays the
default and the published grid's.

`ycsb` builds without the rivals' crates (`--no-default-features --bin
ycsb`, the `rivals` feature off): fennecdb in process and fennec-server
alone, from the workspace's own crates, which is what lets
`ycsb/linux-tools.sh` build it for Linux in `rust:1.99.1-alpine` offline,
from the host's registry index, for the two regimes below that run it in a
container.

## Data larger than memory

`ycsb/run-larger-than-memory.sh`, under the hardware's label, which it
asks for first (`FENNEC_BENCH_MACHINE`, [above](#ycsb)), runs YCSB's B, C
and E over live data at
least twice the memory the system may use -- 4 700 000 records, 4.8 GB
live, under `--memory 2g` by default -- durable and buffered, three runs
a cell, every answer held to what was written (`--verify`). Two systems,
in turns: `server-docker`, fennec-server in a container started with
`--memory` and `--memory-swap` the same (a page the limit pushes out is
read again from the file, never swapped; the server's own memory past it
is an OOM kill, not a slow cell), and fennecdb in process, `ycsb` itself
run in a container under the same limit. The file is mapped and there is
no buffer pool: the kernel keeps what fits of it, the rest is read again
from the disk at a major fault, and the derived indexes are on the heap
beside it. What was measured before was a file past the page cache only
through its dead bytes (`compact-bench`'s `docker run --memory 2g`, and
YCSB's files growing between compacts); here the live records alone are
twice the memory. The default was 4 000 000 at first, sized at 1 100 bytes
a record; the dry run measured 1 026 to 1 059, which made 4 000 000 1.92 to
1.96 times 2 GiB and every cell a failure of the criterion three hours in.
4 700 000 x 1 026 bytes is 2.24 times it at the smallest record measured.
The script refuses a size under twice the limit at that record before
anything starts, and after each load `ycsb` reads the live bytes and the
cgroup's own limit and refuses, naming both, when the live bytes are under
twice it: no cell runs over data that would not count.

Each cell's line carries, beside YCSB's figures, its cgroup looked at each
second through the measured window -- by a shell in the server's process
namespace for `server-docker` (`Watch`: one process the run long, where a
`docker run` a look took a quarter of a one-client server's reads), by
`ycsb` reading its own for the process in a container (`Cgroup::own`):
`majflt_s`, the major faults a second over the window, and `majflt_s_max`
in its worst second; `cg_peak`, the most the cgroup was charged, page
cache and all; `anon_peak`, the most of it anonymous -- the heap, the
indexes and, in process, the verify logs; `file_mean`, its files' pages on
average, the mapped database's among them; `limit` and `live`, the live
records' bytes (`fennec_data_bytes`, or the engine's stats in process) --
`limit` being what the cgroup's own `memory.max` says, never the
`--memory` asked for. `failed` and `oom` are on every line under
`--memory`: a cell whose
clients panicked -- a refused request, the server gone -- is a line with
`failed 1`, and `oom 1` where Docker says the kernel killed it for its
memory; a system that failed is a failed line for each cell it would have
run; and a process the kernel killed whole, which can write nothing, has
its cells written failed by `ycsb fill` from the script. No cell asked for
is ever a missing line. A failed cell writes no measured value at all --
no `ops_s 0` a median could take -- and `site/build.py`'s reading of the
results drops every metric of a run's cell marked failed, so a figure
naming the cell never averages it in (`site/test_results.py`).
`mismatches` and `undecided` are the cell's verdict. `ycsb report` takes
them as it takes the rest: a failed run, and one whose live bytes were
under twice its limit (`under_2x`), counts in no median and is counted
apart.

The machine is shared, so the environment is looked at all along, not only
at the start (`ycsb/env-check.sh`, both scripts): before each system's turn
and, through `ycsb --gate`, before each load and each cell, the load must
be down to `QUIET_LOAD` (waited for, `ENV_LOAD_WAIT` s at most) and both
disks must have room -- this host's and Docker's VM's, a container's `df`
on the data volume, since the VM's disk fills on its own -- and while a
step runs both are looked at every `ENV_EVERY` s and the step stopped under
a floor, before a write fails for want of room, which would read as the
server's error. A step the environment cannot take ends the run, its cells
written `env_failed 1`: the environment's failure, counted in the report's
`env` column, never a pass and never `failed`.

What a run needs is looked at before its first command, and nothing is
pulled, fetched or built while it runs (`env_preflight`, both scripts): the
rust image the Dockerfile names, by its digest -- a tag can move -- which
the Linux tools build in; `alpine`, by its digest too (`ENV_ALPINE` in the
scripts, `ALPINE` in `ycsb`, a test holding them to one), which the looks,
verifies, backups and `df` run in, and which the check runs, first, rather
than inspects -- Docker Desktop 29.2.1 answered `docker image inspect` "No
such image" for every image while its VM had idled some minutes, `image
ls` listing them all, and a run answered truly and woke it, the inspects
after it answering truly too; rustup's toolchain and the targets rust-toolchain.toml names,
which a cargo in the tree would fetch; cargo's registry index, which the
tools' build reads offline; `fennecdb-ycsb` built from this tree; and,
last, the label the lines name the machine by, whose absence makes no
build less. Each
is said `ok` or `MISSING` with how to get it, and a run with one missing
starts nothing. Every `docker run` of the scripts and of `ycsb` takes
`--pull never`; the tools build with `--network none`, the host's `ycsb`
with `--offline`.

The image is built by `--preflight` alone, in a window where the network
may be used, as a plain `docker build` builds it, and labelled with the
tree's identity (`com.fennecdb.tree`, `env_files`): a hash of every file git
tracks or sees untracked and unignored, path and bytes as on disk, but the
harness's own crate (its results and logs are what a run writes, and the
server is built from none of it), `.claude/` (out of the build context) and
the root's untracked files (a run's log). Every other file counts, the docs
too -- the server embeds `studio/` and `web/` files, and a list of what it
reads would miss the next -- so a change anywhere else costs a pre-flight,
never a stale server; a commit and a dirty flag would not do, since a run's
own lines dirty the tree. A run builds nothing: it computes the same hash,
refuses an image labelled with another ("built from another tree ...: run
--preflight"), none, or one built without the label (run-redis.sh's, `make
ycsb`'s), and starts every server from the matching image by its id
(`--image sha256:...`), so a build from another checkout moving the tag
while it runs changes nothing it starts. Rejected: building the image at
each run with `docker build --network=none`, which held Docker's build cache
to the online build's layers. BuildKit keys a `RUN` step's cache by its
network mode, so an offline build never reuses an online build's apk layer
and goes to the network for it: the check failed on the machine whose
online build had just succeeded (Docker Desktop 29.2.1, 2026-11-22).

Every container, volume and network a run makes carries its process id
(`p51-<pid>-server`), so that a run never removes another's; the trap stops
the step's own children before the step -- `caffeinate -i` runs the
measurement as its child and passes no signal on, so stopping it alone left
`ycsb` running, writing lines and removing containers by a shared name --
and whatever a bounded docker call was in when the run was stopped: each
call (`env_within`) writes the pids of its command and the watch beside
it into the shell's own directory until it has waited for both, and the
cleanup stops them by those pids wherever the call was made -- the
guard's run in its own shell, held still (`SIGSTOP`) while its children
are stopped, its `df` read into a file rather than through a pipeline
whose subshell would go on to its next call; a watch looks once a second,
so a stopped one leaves no long `sleep`. `--self-test` holds it to that
with toys and no Docker (`env_self_test`), in CI's clippy job: interrupted
under `caffeinate`, and in a docker call that never ends -- its own
shell's before a step, its guard's during one -- every process under the
script then is gone within 30 s; and the pre-flight's build labels the
image with the tree's hash, a run starts its servers by the image's id and
builds nothing, and an image labelled for another tree is refused, nothing
built or started.

In process, the verify logs are the measured process's own memory, under
the limit: `--verify-max` (half the limit, from the script) ends a cell's
measured window once the logs reach it, so they never push the engine's
pages out past what the limit already does, nor the process past it. The
line's `seconds` says how long the window ran; its rate is over those
seconds. The server's logs are `ycsb`'s on the host, outside the
container, and its cells run their full length.

The lines go to `results/ycsb_larger.tsv`, family `ycsb_larger`, a file of
its own rather than a column of `ycsb.tsv`: its cells are named as the
published grid's (`server-docker:durable:B:16`), and both `ycsb report`
and `site/build.py` take the median of every run of a `(family, cell,
metric)` -- a memory-bound run there would join the medians of the runs
that had the page cache to themselves.

At the same size, `ycsb heap` measures the heap a row of each index kind
holds, from the server's own `memory_bytes` (`fennec_memory_bytes`): a
collection of as many rows -- a 16-letter token for `@hash`, an integer for
`@sorted`, eight words of a 10 000-word vocabulary drawn zipfian for
`@text`, a `vector<32>` for `@hnsw(cosine)` -- each index made by `create
index`, measured once no vector waits to be linked
(`fennec_vectors_unlinked`), and dropped with its field before the
next (`heap_drop_after`), the server started again over its file so that
no freed memory of one kind's build is reused by the next; the last kind's
field, the collection's only one by then, is kept, since the engine keeps
one at least: `server-docker:heap:<kind>`, with
`bytes`, `bytes_row`, `build_s`, `rows` and `live`, failed where the
server was killed building it. It runs with no memory limit: `@hnsw` over
millions of vectors is heap that has to fit, and under the cells' 2 GB the
dry run's was killed, which says nothing of how much it takes. Beside the
engine's own accounting (`bytes_row`, what each index's tables hold:
`@sorted` came out at exactly 20.0 bytes a row) the line has what the
kernel charged, the container's anonymous memory changed by the build
(`cg_anon_bytes`, `cg_anon_bytes_row`): the allocator's own and every
buffer the build kept.

The first whole run was on 2026-12-04 from 21:15 to 23:24 UTC, on the
M1 MacBook Air in Docker Desktop's VM (`m1-air`, as its lines name it: the
script asks for the label before it starts, and the build refuses a line
whose machine `MACHINES` does not list -- [above](#ycsb)), from
main at 702268d5, the server's image built from that tree by
`--preflight` (its files `d1e912ba80d0`), the defaults unchanged: 4 700 000
records, `--memory 2g`, three runs, 30 s cells after a 5 s warm-up at 1 and
16 threads, three idle minutes between the turns. The cgroup's
`memory.max` read 2 147 483 648 bytes in every cell; the server counted
4 824 786 339 live bytes after its load, 2.25 times it, and the process in
a container 4.83 to 4.88 GB by the engine's stats. Its lines are
`results/ycsb_larger.tsv`, runs `lm1` to `lm3` and the heap's `lmh`, as
`ycsb` wrote them, and the verdicts `ycsb/verify-larger.tsv`. Each
system's ten cells -- B and E durable and buffered, C buffered alone, at 1
and 16 -- have three runs each, every one with `failed 0` and `oom 0`, no
`env_failed` line and no run under twice its limit, and every verdict 0
mismatches and 0 undecided. Over `fennec_memory_bytes` an index held 139.0 bytes a row as
`@hash`, 20.0 as `@sorted`, 95.3 as `@text` and 323.6 as `@hnsw(cosine)`
over `vector<32>`, the container's anonymous memory growing by 191.0,
18.6, 124.3 and 333.1. One thing failed: after the fourth kind's line the
step sent the drop of `v`, the collection's last field, the server
answered 400 ("`v` is the only field of `kinds`, which keeps one at
least"), and `ycsb heap` panicked, the script saying "the heap's
measurement ended early". Nothing was owed after that point: every kind
had been measured and its line written before the drop, the panic
unwound through `Server`'s drop -- `docker stop`, its container removed,
`remove_volume` -- and the script's cleanup removed every `p51-<pid>-*`
container and volume as it does at every end; Docker listed none of them
afterwards, and the step's scratch directory is never made for a server
in Docker. The drop after the last kind is no longer sent
(`heap_drop_after`, held by `the_heap_step_sends_nothing_the_engine_refuses`,
which sends the step's statements to the engine in process).

What the figures do not say: they are one machine's, the M1 Air's SSD
behind Docker's VM; the server ran in that VM and was asked through
Docker's network, a quarter of a millisecond of every request, as in the
grid; and fennecdb in process beside it is another system's figure, its
threads calling the engine with its verify logs in its own memory, not
the same thing asked another way. The pages set the server's B, durable,
beside the grid's over a million records the page cache held whole, which
were measured on other days, and say so.

Not measured: a machine with a disk slower than this Mac's SSD behind
Docker's VM (a major fault here is the VM's block device on APFS), a
Linux host's page cache without a VM between, workloads A, D and F, and
data larger than memory under the vector index's own arena, which is heap
and has to fit (`An open copies a graph's vectors into the arena`): the
heap figures say how much it takes.

## The soak

`ycsb/run-soak.sh <sync>`, under the hardware's label, which it asks for
first (`FENNEC_BENCH_MACHINE`, [above](#ycsb)), runs `ycsb soak` (`src/soak.rs`, a module of
`ycsb` rather than a program of its own): fennec-server in a container
whose `--memory` (512 MB by default) is under its file's size (1 000 000
records, 1.1 GB live), a second container following it as a replica, for
8 hours a run. First the peak the mix reaches as fast as it is answered,
thirty minutes, and its slowest three minutes in a row
(`slowest_stretch`, `PEAK_STRETCH`; the mean over every minute but the
first said beside it); then the soak open loop at 50% and at 80% of that
slowest stretch, a run each -- the second only where the first's report
passed, unless `KEEP_GOING=1`: eight hours on a known failure tell nothing
more. The peak is long enough for the file to double with the updates and
the server to compact it on its own, which the script says it did
(`peak_compacts`): a rate a soak keeps for eight hours is held through
both, and a rate above what the servers answer while they compact leaves
the loop behind each cycle. Four minutes of a freshly loaded file, their
median minute, measured its best -- 3 214 a second on the second dry run
of 2026-11-23, whose 80% held twelve minutes, until the file passed 1.8 GB
under 512 MB and both servers compacted on their own (the primary at
1 196-1 258 a second meanwhile), and was never held again. The third, of
2026-11-24, took the thirty minutes' mean, 2 617 a second, a sawtooth:
3 228 at a 1 GB file, 2 749 at 2 GB as the primary's own compaction began
(at half the file dead, below), 1 955-2 117 through it (252 s, the
replica's 225 s beside it), 2 892 after. Its 80%, 2 093, stood above what
the 32 connections were answered through the compactions of the two-hour
run, the loop behind and every connection busy -- 1 545-2 167 a second
through the primary's own of 114-322 s and the replica's of 262-344 s,
1 407-1 476 with the backup's 132 s beside one -- so the loop fell up to
15 s a minute behind through each, drained it at 2 450-2 800 a second
only while the compacted file was small, and was behind from minute 46 to
97, 166 s at the most. The slowest three minutes of that peak, 2 011 a
second, set 80% at 1 609, at the rate of the worst compaction's minutes
(1 545-1 604, both servers compacting) and under every other's. Three
minutes is shorter than any of those compactions, so the stretch lies
inside one, and longer than a minute, whose noise alone never sets the
rate. "Back on its schedule" then judges the server, not the arithmetic
of an average.

**P6's result.** Four 8-hour runs passed every criterion, two under
`--sync 250` and two under `--sync always`, each at 50% or 80% of the
slowest three minutes of its own 30-minute peak. Every run had 0 errors
and 0 mismatches, 15 kills each verified clean, and every key read back.
Five of the kills of p6c-s250-80 and of both p6g runs cut a compact. The rows of the runs' starts and
ends are in `results/soak.tsv`; the minute lines are not, at 82 MB.

| run | commit | rate | operations | longest restart (bound 120 s) | replica back within |
|---|---|---|---|---|---|
| p6-s250-50 | 3b42f176 | 1 919/s | 55 266 783 | 3.8 s | |
| p6c-s250-80 | 36e33d08 | 3 020/s | 86 960 886 | 6.8 s | |
| p6g-salways-50 | f78c9e8b | 1 598/s | 46 021 567 | 10.4 s | 11.9 s |
| p6g-salways-80 | f78c9e8b | 2 557/s | 73 634 142 | 5.7 s | 15.1 s (bound 60) |

The two `--sync 250` runs' replicas are not given a figure for coming
back: their rows hold the restart's and the bound's, and the run passed
its bound. The peaks were 4 363/s over 30 minutes, 3 775 at its slowest
(p6c-s250-80), and under `--sync always` 3 830/s, 3 197 at its slowest
(p6g); 80% of 3 197 is 2 557. At 80% under `--sync always` 183 reads
through the replica answered 504 in restarts' catch-ups, counted as down,
not as errors, and the replica compacted 20 times, the longest 65.1 s.

The host is a MacBook Air, 8 cores, 8 GiB, with the servers in Docker
Desktop; the server's limit is the container's `--memory`, set under the
file's size, as above. Other processes took a core or more in 31 of
p6g-salways-50's 480 minutes and 37 of p6g-salways-80's.

**What 80% shows of the host.** At 80% the host is near its limit: 256
of p6g-salways-80's minutes had a steady p99 of 300 ms or more, and the
open loop fell up to 20.5 s behind its schedule. That is not judged, and
the run passed. 50% is the load this host sustains with headroom.

**What the run cannot see.** A server that leaks slower than some 5 MB an
hour over the 8 hours passes: the leak sizes the memory criterion misses
at given shares of the hour, and the late leaks from minute 420 on, are
in "The replica's step" and "The primary's lives pooled" below. The
next run to make is an 8-hour cell with `--kill-every 0`: with no restart
each life is the whole run, so the memory and drift checks see 8 hours
of one process instead of lives of 30 minutes.

**One schedule for every connection.** The open loop's `n`th operation is
due `n / rate` seconds from the start, and each connection takes the next
as it is free (`Shared::next`): an operation waits for a connection only
while every one is busy. With a schedule a connection, as the soak had
until the third dry run, each operation queued behind its own
connection's: 4% of the mix are reads through the replica sent after the
latest write answered, which wait out the primary's next sync (`--sync
250`, a replica is sent only what is on disk) -- some 160 ms each, by the
peak's figures: a median operation of 1.8 ms, 32 connections answered
3 228 times a second (9.9 ms an operation), a p99 of 227 ms that is those
reads' upper quarter -- and every operation behind one on its connection
waited too, while other connections stood idle. At 2 093 a second the
dry run's median operation was 135 ms late in its first minute, the
median connection 0.1-0.6 s behind through its eleventh and its p99 1.4 to
4.7 s on its schedule, against the peak's 227 ms on the same file with
half again the load: none of it the server's, which answered every
operation asked. Each minute's line now says what the servers answered
in, from an operation's send (`own_p50`, `own_p99`, and the reads through
the replica alone, `replica_p50`, `replica_p99`), beside its times from
when it was due: whose wait a tail was.

**The reads through the replica on a lane of their own.** One schedule
for every connection still put the reads through the replica in the pool
every operation shares, and each waits out the primary's next sync,
some 200 ms: by Little's law the 4% of them held about 17 of the 32
connections all the time, and at 80% of a closed-loop peak about 6 were
spare, so a slowdown of 10-15% for 30 s queued every operation for
seconds. Dry run 6's reads through the replica in its compactions were
5.5 s at the p99 from the schedule, its whole class -- primary reads,
writes and searches queued behind them -- while the replica answered
them in 0.44-0.72 s from their send, and no line could say which. They
have connections and a schedule of their own now (`--replica-threads`,
128; `REPLICA_THREADS` in the script; 0 puts them back in the pool): the
pool's open loop at 96% of the rate, the lane's at 4% (`REPLICA_SHARE`),
each with its own lag (`behind_s` the pool's, `r_behind_s` the lane's),
so a replica holding its reads holds them and not the pool, and its
compaction's class is its reads and the lane's backlog behind them. The
replica's compaction windows say what the replica answered them in, from
their send (`r_compact_own_p50`, `r_compact_own_p99`, `p99_r_compact_own`
on the end line), beside the class's p99 from the schedule; how far each
lane fell behind its schedule in their seconds (`rc_r_behind_max_s`,
`rc_behind_max_s`), and the replica's major faults and least page cache
in them (`rc_r_majflt`, `rc_r_file_min`) -- what tells "the server held
the read" from "the loop's queue". The replica runs with `--slow-ms 100`
(`REPLICA_SLOW_MS`), whose log starts after a read's `Fennec-After` wait:
the read's own lock waits and faults, in its log the run keeps. Both
servers take `--max-connections 320`, past the default 100: the pool's
32, the lane's 128 -- each of which reads from the primary from a kill
until the replica is back, then lets that connection go -- the 64
subscriptions, the replica's follow, a backup's and the looks'. The
lane's size is Little's law with room: it holds the rate's 4% times a
read's wait busy -- 24 at 3 000 a second and 0.2 s, 108 at the lane's
first dry run's 9 000 a second and 0.27 s -- and a replica's compaction
doubling the wait must find connections free, or the lane's figures are
its own queue at every second; a lane behind its schedule says so on the
minute's line (`r_behind_s`, `r_behind_max_s`) and in the notes. At the peak, as fast as answered, the pool
runs closed and the lane follows it, its rate each second its share of
what the pool did (`seconds`), a lane more than a second behind moved up
rather than left a backlog to burst through -- as it is too from a
restart until its catch-up ends (below) -- the reads the move skips
dropped, never sent, and counted: the minute's line says the lane's
share of what was answered and the reads dropped (`lane_ops`,
`lane_dropped`), and the peak's `:end` the same over its minutes
(`peak_lane_share` against the 4% the soak's rate asks,
`peak_lane_dropped`), with a line of its own: a peak whose lane could
not keep up measured fewer reads through the replica than a fraction of
it asks. The peak is the rate's
measure, and the lanes change it: in one pool the closed loop's
connections spent most of their time in the reads' wait for the sync,
so the peak was the pool's arithmetic -- 32 connections, 4% of them 200
ms each and 96% a few ms, some 2 700-3 000 a second -- with the primary
idle in part of it; with the lane the pool is the primary's alone, and
the peak, and every fraction of it, rises to what the primary answers.
On the harness's dry run of 2026-11-26 (100 000 records, `--memory
256m`, `--sync 250`, three minutes each, one after the other, the host's
load under 4 at each start) the peak in one pool was 3 235 a second, its
reads through the replica 192 ms at the median and the others 1.6 ms, 25
of the 32 connections in the replica's wait by Little's law, the VM's
load 6.2-6.6; with the lane it was 7 897 (8 623 on a run before it with
a lane of 64), the others 2.9-3.3 ms at the median as the primary did
more, the VM's load 12-16. So a phase at a fraction of the peak now runs
about two and a half times the operations it ran, and a long run's
figures from before the lanes -- its rate, its file's growth and its
compactions -- are not this one's at the same fraction.

The lane costs open files: a connection of the harness's is two (its
socket and the reader's clone of it), and the pool's 32, the lane's 128
twice from a kill until the replica is back, the 64 streams and some 64
beside are some 700 (`fds_needed`), against about 200 in one pool --
past macOS's default soft limit of 256, where every connect fails
(`EMFILE`) and counts as the server's error. `run-soak.sh` raises the
soft limit to what the run holds within the hard limit, and refuses to
start, naming both, where it cannot; `ycsb soak` holds its own limit to
its count before anything starts (exit 2). One file a connection -- the
reader writing through its own socket -- would make it some 420, still
past 256 at a restart: not enough alone, and `http.rs`'s client is every
bench's.

**What a restart's operations waited for.** The fourth dry run of
2026-11-24 -- 120 minutes at 1 240 a second, 80% of its peak's slowest
three minutes (1 551), `--sync 250`, `--memory 512m` -- held every
criterion but three: the eight hours and the last hour's tail, which a
two-hour run has neither of, and its restarts, the operations due in one
5.1 s at the p99 against the longest restart, 2.9 s, and two. The tail
was the kill of minute 60's: its minute's restart p99 5.1 s, the other
two's 2.9 and 2.5. No read goes through the replica from a kill's
announcement until it is back and the restart's grace over (`GRACE`, 5 s
after the server answers again), yet that minute's reads through it took
5.5 s from their send at the p99, the servers' p99 249 ms; the loop was
0.4 s behind as the kill was announced (0.0 at the other two), and the
operations due in the schedule's compact just before it 5.2 s at the p99,
the other compacts' 0.29-0.70 s. The replica had begun a compaction of
its own half a second before the announcement (`compacted, 2060.1 MB ->
1043.4 MB in 25.0s` at 20:10:34) and read its stream's end 4.2 s after
the kill, at the other kills at once: the reads sent through it before
the announcement held the connections one by one, and the restart's
operations waited for one, the server answering again 2.0 s after the
kill. At minute 118 it compacted again, no kill near (2 066.5 MB to
1 041.7 in 21.5 s): reads through it 2.7 s at the p99, the minute's p99
from the schedule 2.2 s, what the servers answered in 261 ms, and every
operation of it steady. So the replica's own compactions are windows now,
read from its compaction thread (fennec-http's `link`, `fennec-compact`)
by a container in its process namespace every 100 ms, as the sampler
reads the primary's syncer (`watch_replica`): at work in anything but a
sleep for half a second, a compaction has begun, from its first look, and
asleep as long it has ended -- the server's look at its files every 5 s
takes milliseconds. Its metrics tell a compaction only at its end (its
`fennec_auto_compactions_total` counted, its `fennec_reclaimable_bytes`
fallen), its log says its time only then, after the reads it held were
counted, and its side file is written only once its graphs are rebuilt
and swapped in under the write lock. A read through the replica waiting
at any moment of one is that compaction's, and so is every operation its
worker takes until back on its schedule (`r_compact_ops`), before a
restart's window and a restart's backlog its worker owes, those due in
the window counted apart (`restart_r_compact_ops`): a restart's
operations are what the restart held. And a restart's reads through the
replica are apart from the primary's operations (`restart_replica_ops`,
`p99_restart_replica`): sent only once the replica is back and the grace
over, they wait out the restart and that, bounded by the longest time
from a kill to their first chance -- its restart, then the longer of
`replica_back_ms` and the grace -- and two seconds: 10.1 s on the dry
run's kills, the primary's 4.9. Its own end line has the two in one
figure, `p99_restart`, held to the primary's bound, and fails as it did.

**The replica's compactions judged on their own.** They were a count
first, their operations put into the compacts' figures, the
hour's `p99_compact_hour` among them, which the last hour is held to its
reference's by -- the dry run's replica compacted in its lines 61 and
118, which no schedule places, so a last hour with one against a
reference without fails a right server, and the other way round hides a
slower compact of the primary's -- and a replica holding its reads 30 s
with every worker waiting showed only in a minute's `replica_p99`. They
are a histogram of their own now, out of the steady and the compacts'
figures (`p99_r_compact` and `r_compact_ops`, on the minute's line and the
end line; `p99_r_compact_hour`, said and never judged), held to a
criterion of their own: their p99 within the longest compaction the watch
saw end -- or the one open at the run's last look, so far (`r_compact_ms`,
`r_compact_open_ms`) -- and two seconds. A read cannot fairly wait longer
than the compaction holding it; one held past it was held by something
else, while the stall itself, a matter of the server's tracked apart, is
said, not failed. A run with none judges nothing and says so. The watch
is held to the replica's counter (`fennec_auto_compactions_total`). A
compaction counts only where its end was seen as the thread going back to
sleep (`r_compacts_watched`): the watch's container gone in one ended it
there and the next began another, one compaction counted twice, the
run's end one more. A window cut by the container's going and the
thread found asleep by the next, by the replica's process, or by the
run's end is said as cut and never counted (`r_compacts_cut`), its reads
keeping the watch's word. One the counter did not move in -- read as it
opens and as it ends -- was none (`r_compacts_false`): the server's look
at its files waits on the replica's lock, a seed landing in one block
after a reconnect, and half a second of that opens a window. Its reads are
held until it settles and counted as they would have been otherwise
(`Classes`, `Hists::held`), the run's last minute taking the watch's word
for one still open. The counter and the watch must agree but for one open
at the last look (`r_compact_open`), which the counter may have counted
before the watch saw its end; a run whose watch never looked fails as not
watched. And `class` does what its comment said: a read through the
compacting replica is the compaction's before a restart its worker still
owes -- at the kill of minute 60 reads went through the replica again 8.1
s after the kill, 15 s before its compaction ended, and one sent by a
worker behind with the restart's backlog was the restart's through the
replica, held to its return (10.1 s) with the backlog's lag and the
compaction's hold in it. Every quantile on a line is written only where
its histogram holds an operation: an empty one wrote 0, and the primary's
restarts passed on a p99 of 0 with none due in one, which a replica's
compaction holding every worker through a kill makes; a kill met on its
schedule with no operation of its own to judge now fails. The thread
watched is told apart by what it waits in. A server has one
`fennec-compact` thread, fennec-http's (`link::keep`, its file's or every
tenant's of a node), which sleeps between its looks; fennec-core's
`Compactor` is so named too, one a file the native library opens
(fennec-ffi) and in-process runs, never a server's, and waits on a futex.
The script lists every thread so named and the watch takes the first seen
in a sleep call, whatever the order -- taking the last, a process running
both would have read as one compaction the run long -- and a test holds
the name to the source that gives it. A replica with no such thread is
said once and looked for every 60 s, not by a container every 5 s, and
the watch's container is on no network. On the fourth dry run's lines,
from before the watch, the new criteria judge nothing of the reads and
find the replica's compactions not watched: a fourth failure, the others
as they were.

**A window is bounded, and so is what it holds.** The review of the
tenth round found a broken watch passing both new criteria: its
container gone in a compaction and `docker run` failing after, the window
stayed open to the run's end, so the reads' bound was hours long, the
counter's count was excused as the one open at the last look, and every
read through the replica meanwhile was the compaction's. A thread that
never slept again passed the same way, and the operations held for the
window grew 24 bytes each, rescanned and moved whole at every operation
under the slot's lock. Now the open window's allowance in both criteria,
its length and its count, holds only where the watch was looking at the
last look (`r_watch` 1 on the last line). A window whose watch stays gone
a minute (`R_WATCH_GONE`: ten containers or more, started again 5 s after each) is
cut at a minute's look, said, never counted, and its operations counted
as if no window had been. A window is held to what a compaction of the
replica's file plausibly takes (`plausible_ms`, `r_compact_bound_ms` on
each line): 500 s a GB of the file, three times the slowest any run
measured (the third dry run's replica, 2.06 GB in 344 s), or four times
the slowest of the primary's compacts on the run a GB (`compact_ms`) where
that is more, and ten minutes at the least. A window the watch sees open
past it, or that ends past it, is cut and fails a criterion of its own
(`r_compacts_overlong`, "no replica compaction open past what its file
plausibly takes"), never an excuse. The held operations of a worker are a
queue in the order they ended: settled from the oldest as soon as its
window's verdict is known, each look asking of one window, and at the
latest at each minute's line; at `HELD_MAX` (2^17, 32 bytes each with
its record nested, 4 MiB a worker, past the bound's length at the soak's
rates) the window is cut and said. The
run's last line settles what is held whichever way the run ends -- the
environment's end lost it before -- by the watch's word where it looks,
as if no window had been where it does not. The window opens before the
counter's base is read: that read waits on the replica's lock up to 10 s,
and reads answered meanwhile took the class they had without the window
(round nine's minute 118 again); the base is the same read either way,
the counter counting at a compaction's end. A counter lower at a window's
end than at its start -- the replica started again in it, its thread
numbered as before -- was read as a rise; it is a reset now, judged by
the count since the restart (`r_compacts_reset`), and a window judged on
a base read before it began, its own read failed (`r_compacts_stale`), or
on no read at its end (`r_compacts_unread`, the watch's word) is counted
and said, in the log and the criterion's line. A watch started again is
looking only once its container lists the threads, not before: a `docker
run` that hangs never does. A last hour with no compact's operation, read
as 0, passed the compacts' half of the last hour's tail against any; with
either hour's figure missing the half is "not judged", the steady half
judged as before.

**A kill in the replica's compaction, and a window the watch lost.** The
fifth dry run (2026-11-25, 386414e8): the peak 2 491 a second at its
slowest, with 39 errors from the compaction lock (a compaction's graph
rebuild held the read lock 5-6 s, being fixed apart); the 120-minute
phase with only its two expected failures, eight hours and the last
hour's tail; the replica's compactions holding 539 816 operations, their
p99 20.8 s of 45.4; the watch 5 by the counter, 5 seen, and 1 window the
counter did not move in. The replica compacts on its own about every 20
minutes (its minutes 20, 40, 60, 79 and 109) and the kills come every 30,
so its kill of minute 60 came with the replica compacting and the loop
15.9 s behind, and all 13 888 operations due in it were the compaction's:
the restarts' line said "p99 ?". It says so now, with the count, and a
kill none of whose operations `p99_restart` holds -- met behind the
schedule, or every one the compaction's -- sets no bound: its 6.0 s had
set the 8.0 s the other kills' operations were held to, their restarts
3.6 and 3.5 s (5.6 now). A compaction a kill's restart meets holds its
reads the restart longer, so its bound is its length and the restart's
span to reads through the replica again (`r_compact_kill_ms`, paired by
whichever of the two is over second, `restart_met`); an eight-hour run
meets it more than once. A window that ended past its bound was counted
as cut as well, and failed the watch's criterion as "cut before their end
was seen": a cut of the reads' window counts nothing now, its end is
judged by the counter like any other, and the bound's criterion alone
fails. A window the watch lost while open -- gone a minute at a look, or
the thread found asleep by the next container (`r_compacts_lost`) -- or
open at the last look with the watch gone fails the watch's criterion
whatever the counter says: a thread that never slept again, its watch
gone with it, left the counter unmoved and passed both. It is judged by
the watch's compaction (`r_since`), not its reads' window, which a look
past the bound or a worker's held may have cut before. The most a worker
held is on each line and the end line (`r_held_max`), the run's distance
from `HELD_MAX`. A watched end can land on one line and its operations on
the next; the order stays, as the workers settle their own into the next
line's figures within ms of the end whatever it is, and no criterion pairs
a line's operations with its count. Read again under the change the fifth
dry run's verdict is the same, its restarts' p99 3.6 s of 5.6.

**The servers ask a token.** Both, and the backup's read-only server, run
with `--http-token` and `--replication-token`, two secrets of the run's
own (32 bytes of `/dev/urandom` each, held in memory), handed to each
container in its environment -- `-e FENNEC_HTTP_TOKEN` with no value, the
docker CLI's own environment carrying it -- never as an argument, which
`ps` shows on the host and in the VM, nor in the log; every request the
harness sends carries the first (`http::bearer`), `fennec backup` reads
the second from its container's environment. A server that asks for no
token answers only a `Host` of this machine's (fennec-http's
`open_refusal`): the replica's follow and `fennec backup` reach the primary
by its container's name on the run's network, and the two-hour dry run of
2026-11-22, its servers open under `--insecure`, had both refused 403 from
the first second -- the replica at change 0 for two hours, every read sent
through it waiting out its wait and answering 504, the backup failed --
while the harness only waited. The servers' `--replication-buffer` is
passed too (64 MiB, the server's default), for the report's memory line.

**The harness's own faults stop the run.** What every minute after would
meet again is not carried for hours: the replica not following within the
first follow's bound (1 800 s), its status naming a refusal by its primary
(`the primary answered 401` or `403`) during that follow or at any
minute's look, an operation or a subscription answered 401 or 403, a
backup refused so (`refused`, `Shared::fault`), and a server not running
during the first follow (both containers looked at every 5 s, an OOM kill
named), before any load has begun. The run stops at once
(`stop_run`): its STOPPED line says why, its volumes are kept and named,
its containers removed, a `:stopped` line written (the report's "ran its
planned minutes" says it), and `ycsb soak` exits 4, on which the script
stops after the peak or the fraction it ran -- `KEEP_GOING` or not --
with exit 4 itself. The script's cleanup goes on past a failing call
(`|| true` on each): under `set -e` the first to fail ended the trap, and
`docker network rm` of the network the soak had removed itself fails, so
the dry run's cleanup named the first soak's kept volumes, then stopped,
leaving the second's unsaid and the tools' volume behind; the self-test's
toy docker fails that call as Docker does, and holds the tools' volume
removed and a stopped soak ending the run with nothing after it.

**An image under the run's memory.** A replica's first follow, and a
backup, are sent an image, which the primary built whole in its heap
under its read lock (fennec-http's replication `stream`:
`Database::snapshot`) and the replica received whole: under a `--memory`
below the file's size -- the soak's premise -- the primary was OOM-killed
the moment its replica first asked. The first short run after the token,
250 000 records (259 MB of file) under `--memory 256m`, lost its primary
0.7 s after the replica started (exit 137, OOM-killed), and the script
stopped 30 s into the peak. Since the image goes out as a pin takes it and
is taken as it arrives (#680), the second dry run's replica followed in
4 s, 1 GB of file under 512 MB, and its backup was taken, restored and
verified.

**What a run keeps of its servers.** Both servers' logs, every life of
the primary's, their lines stamped by Docker, are written into `--logs`
(`LOGS`, beside the run's other files in `$TMPDIR`) as their containers
go, a stopped run's too (`Kit::keep_logs`); and a read the replica
answers 504 -- held past its wait (`Fennec-After`, 5 s) -- is said on the
log with what each server's `/_replication/status` said as it answered
(`Shared::replication_said`). The second dry run of 2026-11-23 counted 40
such reads, every error it had: 7 in the minute after the restart of
minute 60, 32 -- every connection -- as the replica came back after the
kill of minute 90, and 1 at minute 86 as the run's compact ended. In each
every 504 named one change of the replica's (5 562 489, 7 115 618,
6 837 278): it held still for the whole wait, while the reads named
changes the primary had answered up to 2 927 past it. Nothing of the run
said whether the primary's durable change stood still -- under `--sync
250` a replica is sent only what is on disk -- or the replica took
nothing, and the containers' logs went with them.

**A restart's catch-up.** The replica is read again once it says it is
connected and holds the newest change answered before the kill, and the
grace after the server answered is over (`GRACE`, above); but the open loop then
sends the primary its backlog, the restart's length of writes at once,
and a replica that follows at the rate the primary writes is that far
behind until the loop is back on its schedule. The third round's dry
run of 2026-11-26 (2 415 a second, half its peak) had its replica back
517 ms after the server answered, then some 7 000 changes behind (the
primary had sent it 1 310 354, it had applied 1 303 332), past the 5 s a
read through it waits (`Fennec-After`, fennec-http's `AFTER_WAIT`), and
the lane, whose own backlog was moved up only at the peak, sent the
reads due while the server was gone 128 at a time, each waiting for the
newest change: 185 reads answered 504 in the minute after its planned
kill, every error of that minute, and "no error" fails on one. The long
run before the lane had 96 at one kill. So each restart has a catch-up
(`Catch`, `catch_up`): from its window's start until the loop is back on
its schedule (`ON_SCHEDULE_S`, the pool's lag) with reads going through
the replica again, and the replica holds the newest change answered
then and is within half its wait of the primary (`CATCH_LAG_MS`, "A
catch-up's end" below) -- looked at four times a second (`CATCH_EVERY`), the replica's
`/_replication/status` asked from the window's start, before the loop is
back too, until every read sent in it had its wait. A read through the
replica sent in it that a 504 answers is the restart's, `down`
(`Shared::catch_504`), told by its send, not its answer, which comes the
wait after -- but only while the replica is catching up: its change
known to have advanced after the send ("A catch-up's 504, by the change it
answered at" below). A replica whose change stood still the wait through
is stalled, not behind a backlog, and its 504 is an error in a catch-up
too, said as one: before, every 504 sent in a catch-up until the loop was
back counted as down whatever held it, and a stall then passed "no error"
and, a 504 recording no latency, the restarts' and the replica's own
criteria with it. One sent after the catch-up, or with no restart behind
it, stays an error. Its end is the time taken before the status read
that ended it, so that no read sent while that call ran -- its timeouts
10 s -- is the restart's; and a read's send is taken once it is
connected, after a connect that may take 60 s. It is bounded twice
(`CatchMax`): the replica short of that change `--replica-back-max` after
the loop came back ends it, and so does `--catchup-max` after the server
answered again, the loop back or not -- the run's bound on a replica
catching up with a backlog of writes, at its end as here, which holds a
catch-up that keeps advancing but never ends: a loop drains a kill's
backlog in four times as long as the server was gone (at 80% of the
peak), the third round's dry run met its kill of minute 60 166 s behind,
some 11 minutes to drain, and the open loop's own verdict fails only a
loop behind for a whole kill interval. Either ends it with
`catchup_replica_ms` -1, a 504 from there is an error, and "the replica
followed, came back, caught up and holds the rows" fails that restart.
Its lane's schedule is moved up meanwhile, a second behind at the most as
at the peak (`lane_due`): the reads due while the primary was gone, and
those the 504s held the lane behind by, are dropped and counted, never
sent at once into a replica the backlog has put behind. Its line says it
once every read sent in it had its wait: how long the loop took to be
back on its schedule from the server answering again, how long the
replica took from there to hold the change, the reads a 504 answered in
it while the replica's change advanced, the restart's, and the lane's it
moved up -- or which bound passed first, both named on every line, or
that it was cut by the next restart or the run's end. Its figures go on
the line of the minute it was said in, two of one minute adding their
counts and keeping their worst -- -1 over any time, the longer time --
rather than the later's (`figures_onto`), and those said after the last
minute's line, a catch-up the run's end cut or one that ended within its
wait of it, on the end line, which the verdicts read with the minutes'.

**A catch-up's end, within half the replica's wait.** It ended where the
replica held the newest change answered as the loop came back. P6's run
at 80% under `--sync always` (2026-12-02, `p6f-salways-80`, from
4c7f1e14) failed "no error" on 571 reads through the replica answered
504 and "the replica followed" at the looks of minutes 361 and 391, and
248 of the 504s and both looks were a restart's: at every one of its 15
restarts the replica was sent a whole image (the feed, cleared at the
primary's open, serves only a replica at the reopened change, and one cut
a message short is behind it), took 10-20 s with nothing applied, and
held the change of the loop's return with the loop's backlog still ahead
of it -- 5.4-13.8 s behind the primary as 6 of the 15 catch-ups closed
(`p6e-salways-80` 3 of 15 at 5.5-6.9 s; `p6f-salways-50` none, 1.7 s at
the most). The lane's 128 connections, its reads going through the
replica again, then sent their wave: 128 504s after the catch-up of
minute 360 closed 13.8 s behind and 120 after that of minute 390, while
the replica was within its 5 s again 8-11 s later. So the catch-up ends
once the replica also says, in the same status read, that it is within
half its wait of the primary (`lag_ms`, how far behind the primary's
clock the newest write it holds is): a read sent then names a change at
most half the wait ahead of the replica, and is answered within its wait
while the replica applies at half the primary's rate or more -- what the
compact of minute 220 on a loaded host left it (above). At the whole wait
a read sent at the end would have no room for the replica to slow at
all; a 504 past the end at half of it is the replica's own falling below
half the primary's rate, which another window explains or nothing does.
Its bounds are as they were: `--replica-back-max` from the loop's return
and `--catchup-max` from the server answering again, so a replica that
never comes within half its wait fails its restart (`catchup_replica_ms`
-1) and its 504s from there are errors; its line says the replica's lag
as it ended, against the half. `lag_ms` is as the last message the
replica read left it, up to `OVERDUE` (3 s) old between messages, so a
catch-up can end with the replica up to 5.5 s behind: that ends it early,
its 504s after it errors, never one excused. A minute's look in a
catch-up open at the minute's start (`lag_catchup`, `catching_at`) is
the catch-up's to judge, by those bounds, not by `--lag-max`: the replica
is behind the loop's backlog by design until it ends, and the look of
minute 361 above, 13.2 s behind, fell in one. The minute's start, not the
moment the look asks for the replica's status after two containers' looks
and two metrics pages: no line keeps that moment, and a run judged again
from its lines could only take the minute's start for it, marking a look
the harness had not where a catch-up ended in between. The run's lines
from before were judged again from its log and seconds (`--log` and
`--seconds`, `catch_from_seconds`), each catch-up from its own start: a
death's from its time (`the server DIED in minute m, at ... (x s into
it)`), a kill's from the minute whose line the log printed before its
announcement. From its minute's end, as it was first judged again, a
death's -- up to a minute before -- had its replica found holding its
change only from there, the loop's return placed as late and
`--replica-back-max` measured from it: a catch-up the harness failed
passed. Each the log said over ends at the first second, from the one the
replica held its change in, whose `r_lag_ms` is within half the wait --
read a second by `watch_lag` since #711 -- within the same bounds. The
seconds' reads are a second apart, each begun up to 2.5 s before the
second its row is and half a second after (`SECOND_READ`), where the
harness looks four times a second, so every edge is taken where the
harness could not have judged otherwise: the loop's return as early as
the read before the replica held its change allows, the end at its
second's end, and the reads and looks excused only up to the earliest
the harness could have ended it -- the last second whose read says the
replica past half its wait by more than its lag could have fallen back
from since the read before, which rises no faster than time passes
(before, up to the end itself: a replica within half its wait for a
moment no second saw ended the harness's catch-up, and the reads after
were errors). The lag a status says rises faster than that once: it is
the last message's while the stream is quiet, and past `OVERDUE` (3 s)
the quiet's age at once (fennec-http's `Lag::at`; the smoke's seconds
187-188 read 4 ms, then 3 415). A lag found past half the wait stands as
high until a message comes, and from one rises no faster than time; so
only from a read that found it within half the wait, or found none, is
the rise allowed `LAG_STALE_S` (3 s) more -- the false-FAIL side, the
earliest end the sooner. The harness's looks read the same lag, so a
read vouches for the replica past half its wait at its own moment. A 504
the run counted outside every window, sent from the second before the
old end to that earliest end with the replica's change advancing after
its send by the seconds (`advanced_over`, as above), is the restart's,
and each look at a minute's start in it, after the restart began, the
catch-up's; one the run counted late or taken back stays an error, which
the harness, its catch-up longer, might have excused. Before, the
advance was the latest of three seconds at or before the send's against
the same 5 s on: a second keys a read begun up to 2.5 s before it, so an
advance up to some 4.5 s before the send counted, and a stall from just
before it, the seconds around the send missing, was excused where the
harness, its looks answering, called it standing still. A minute with
two restarts -- two deaths, or a death and then the kill due at its end
-- has each catch-up the log says start from its own time, the earliest
left first, as they are said in the order they opened; before, the
second death's time was written over the first's. In `p6f-salways-80`
all 15 ended
1-13 s later, 9.0-31.4 s after the loop's return at the latest against
the bound of 60, and the 248 504s and the looks of minutes 361 and 391
were theirs -- the earliest ends 1.7-3.1 s past the last of the 504s and
12.5-18.5 s past the looks (those of minutes 61, 211, 241 and 421, within
5 s anyway, fell too near an end to be sure of); a run whose seconds have no `r_lag_ms`
(`p6e` and before) is judged as it ended them.

**A catch-up's 504, by the change it answered at.** The rule above first
took the advance from the catch-up's own looks alone (`Shared::r_seen`):
an advance dated by the start of the status read before the one that
found it, and a 504 the restart's only where one was dated within the
wait before it came. P6's smoke under `--sync always` at 50%
(2026-12-02, `smoke-sw2-salways-50`, a build of ee633ec9) failed "no
error" on 9 504s in the catch-up of minute 3 that were the restart's.
The replica was sent a whole image (as above), adopted it some 9 s after
the kill and then answered no status for some 4 s; the lane's 128
connections sent their reads through it from 9.3 s to 13.1 s after the
kill, each waiting its 5 s only once its first look had the database's
read lock, and all 128 came back together 17.6-18.5 s after it, answered
at 703621 or 703627, changes the replica had held 0.5-2.5 s before.
The looks, each over a fresh connection, went unanswered from the
adoption to some 4 s on, and the first answered compared against the
last before the kill: no advance dated within the 5 s before 9 of the
504s, which the looks called standing still, while `watch_lag`, on its
connection kept open, had read 702482 after their sends.
`p6f-salways-80`'s replica, on a host half as loaded, applied 1 300-2 600
changes a second from its adoption, the looks dated an advance within
each 5 s, and all its 2 809 catch-up 504s were held. So a catch-up's 504
is now judged by what the 504 itself proves: the change it answered at
(its body's `seq`, the replica's at its last look) against the least
change a read of the replica's change begun at or after the send found
-- `watch_lag`'s a second and the looks' four (`Shared::r_looks`, the
latest 512 kept, some 100 s) -- which is at least what the replica held
at the send, its change never falling. Past it, the replica advanced
after the send: the restart's. A looks' advance dated within the wait
still counts too. A read begun before the send says only the least the
replica held at it -- a replica that took the image's change just before
the send and stood there through the wait would pass by it -- so it
dates nothing. Where a read begun after the send found the replica at or
past the change the 504 answered at and nothing dates an advance, the
504 is `still`; where no read begun after the send was answered, it is
`unknown` (`Class504::Unknown`, `r504_unknown` on the line), said as such
-- "whether the replica's change advanced after it UNKNOWN" -- apart from
a stall. Both are errors. An unknown one is a replica that answered
neither the read nor any status from the send to the answer, which is
what a wedged replica looks like as much as a busy one, and nothing the
harness holds tells them apart: excused, it would pass a replica that
truly stood still with its status blind, while counted, it fails a busy
one -- the false FAIL, which the next run's files can show for what it
was. A busy replica's kept-open `watch_lag` answers within the wait as
it did through the smoke's 4 s, so an unknown is rare where the replica
works. The run's lines from before are judged again from the 504s file
and the seconds the same way (`from_504s`, `advanced_over`): a catch-up's
504 the run counted standing still or unknown is the restart's where the
first second whose read began at or after the send -- keyed 2.5 s after
it or later, `SECOND_READ` -- found less than the change the 504 answered
at, or less than a later second's read begun and answered within the
wait (by its key and its `r_status_ms`); `down` and `catchup_down` on its
line. The smoke's 9 are the restart's that way, its seconds reading
702482 at second 200 against their 703621; nothing else of it changes.

**The replica's `--sync`.** `start_replica` passed none, so every run's
replica ran fennec-server's default, `--sync 250`, whatever the
primary's; it is passed now (`REPLICA_SYNC`) and said on the run's first
line beside the primary's (`--sync always (the replica's 250, the primary
alone killed)`). It stays 250 in both modes: the soak kills the primary
alone, so the replica's own durability is not what it tests, and what it
does test of the replica -- following, coming back, catching up, holding
the rows -- is the primary's disk and the replica's apply, which an
fsync a message under `--sync always` would only slow: the windows above
and below judge the replica's apply rate, at 80% one thread's fault
latency already (`p6f-salways-80`'s replica applied 2 557 changes a
second at the median with a backlog of 2 s or more and no compaction of
its own beside, at 0.4-0.8 major faults a change).

**A compact's backlog on the replica.** P6's run of 2026-11-28 under
`--sync always` at 50% failed "no error" on 134 reads through the replica
in its minute 221, each answered 504, "change N has not reached this
server in the wait": the schedule's `compact usertable` of minute 220
took 27.7 s on the run's most loaded host (00:14:42-00:15:10Z, its seven
siblings 12.2-17.9 s; Spotlight took 1.0-1.5 cores of this host in 9 of
the 12 minutes before it), the
replica applied at about half the primary's rate in its second half and
fell 4.4-6.3 s behind, past the 5 s a read waits (`AFTER_WAIT`), and it
held every change 6 s after the compact's end: the 504 is the product's
documented answer past the wait, and nothing of the replica stalled. A
restart's catch-up had such reads counted as its own; a compact's were
errors. So a read through the replica a 504 answers outside every
catch-up is the compact's (`Shared::compact_504`) where it was sent in a
compact of the run's (`Hold`, from its ask to its answer) or within
`COMPACT_HOLD` (10 s) of its end, and the replica's change advanced
between two looks: the change the 504 answered at -- the end of its wait,
in its body -- and the replica's status read after it, which the log's
line says beside the primary's, or where those two are one a status a
quarter second later (`CATCH_EVERY`). In minute 221 every one of the 134
found the replica's status past the change its 504 named. Counted to the
compact and not as an error (`compact_504` on the minute's line), it is
the compact's only while the replica answers within its wait again
`COMPACT_HOLD` after the compact's end: a read sent past that, within
the wait, that a 504 answers too is an error and marks the compact as not
back (`Hold::late`). Each compact that held reads is said once every read
it could hold had its answer, with how long after its end the replica
answered within its wait again -- from the latest read it held, 0 where
that was sent before the end -- or -1 (`compact_holds`,
`compact_r_back_ms`), and judged on a line of its own. Every such read
has had its answer once no worker has an operation in flight that began
by the last send the compact judges -- its end, `COMPACT_HOLD` and the
wait after (`Slot::inflight`, as the checker reads it) -- and at the
run's end once the workers' operations have ended: a 504 can come long after its wait,
queued behind a loaded server, and the two statuses read after it take up
to 10 s each. Said at a time alone, 21 s after the compact's end, a read
sent just past its hold and answered after that was lost from its line,
and one saying the replica not back let the compact pass. A 504 outside
every window stays an error, and so does one whose replica's change
stood still through both looks: a stall is not a backlog. Each ask of a
compact is a window of its own, and one the server turns away -- its own
compaction writing beside the file, or any answer but 200 -- is none
(`Shared::hold_refused`): no compact of the run's ran. Opened at the ask
and kept, the window excused the server's own compaction's 504s for 10 s
after a refusal, and for as long as a kill's compact, asked again every
2 s for up to `WAIT_MAX` (540 s), was turned away; `p6-s250-50` had
compacts turned away at its minute 181 and each dry run at 80% two to
four. A read counted to an ask before the server's refusal came is an
error after all, taken back from `compact_504` where no line has taken it
yet: a line may count it twice, never as no error. Ten seconds is
the evidence's: the 504s of minute 221 were sent from 9 s into the
compact to about a second after its end, and the replica held every
change 6 s after it, so 10 s is that catch-up and four to spare, the
read's wait twice -- a replica still past its wait then is slower than
this run's twice over. The primary's own compactions (`--auto-compact`)
were no window then: the harness saw them only at the minute's look, and
a 504 in one stayed an error, said with both statuses; they are now,
watched as the replica's are ("A primary's own compaction's backlog",
below). The replica's own
are, for the reads through it (below): its watch sees each every 100 ms
and its counter settles it. The run's lines from
before were judged again from its log (`ycsb soak report soak.tsv <run>
--log <its log>`, `from_log`): the 504 lines between two minutes' lines
are the later's, and those whose replica's status was past their change
are a compact's where that line or the next counted a compact of the
run's that the server took (`compact`; a line where only the server's own
compacted, or the run's was turned away, counts none) -- at the minute,
their sends unknown, so the 10 s bound is not checked there, the replica
held to the next line saying no 504 and counting no error, and no more
moved from a line than its errors. The log's part read is the attempt
the report judges (`log_504s`): a run id may have several attempts in
one file -- `p6-s250-50` has three -- and the script's log names the run
at each one's start, so the part read is the latest whose minute lines
say the steady p99 the attempt's lines say at every minute they say one,
the harness writing both from one figure: a part lacking one of those
minutes, or saying another p99 at it, is another attempt's, and so is a
part with no minutes. A minute both say is no mark of an attempt: a p99
is its histogram's bucket, some 524 µs apart at 40 ms, so that the
TSV's 3 228 minute lines say 599 p99s, two attempts say one p99 at 167
of the 13 916 minutes both have, and at minute 1 in 14 of their 276
pairs. Matched on the minutes a part shares with the attempt, one of
another attempt's of a single minute was read and passed the judged
attempt's three errors at a compact's line as a compact's 504s. Read
from the first part naming the run, a log whose first attempt's 504s
were a compact's passed a later attempt's connection resets as them. A
log no part of which is the attempt's is not read, nor one whose
attempt's lines say no p99, and the report says so. The run then passes
"no error" and its compact's line, its 480 minutes each in its log at
the p99 its line says; without the log it fails as it did.

**A replica's own compaction's backlog.** P6's run at 80% under `--sync
always` (2026-12-01, `p6e-salways-80`) failed "no error" on 864 reads
through the replica in its minute 274, each answered 504 past its wait:
the replica compacted on its own for 64.9 s as its watch saw it
(09:13:52-09:14:56Z, 2 073 MB to 1 066), with 2.2 cores of this host
taken by other processes -- its 18 other compactions of the phase took
33-57 s with 0.05-0.74 cores beside them, and the replica answered the
reads through it in them in 2.1 s at the p99 at the most, from their
send -- and fell 5-6 s behind by its own `lag_ms`, past the 5 s a read
waits, applying at about the primary's rate throughout. All 864 were
answered between the looks of minutes 273 and 274, so sent in the
watch's window; none after its end; each of the 200 the log printed
found the replica's change past the one its 504 answered at. It is a
compact's backlog with no compact of the run's to excuse it: the server
answered its documented 504 while it applied, and the design already
lets a replica's own compaction hold reads for its whole length,
bounding them by that length and two seconds ("The replica's compactions
judged on their own"), so the same reads passed that criterion and
failed "no error". So a read through the replica a 504 answers outside
every catch-up and every compact of the run's is its own compaction's
(`Shared::r_compact_504`) where it was sent in the watch's window or
within `COMPACT_HOLD` of its end, the replica's change advancing between
the same two looks as a compact's (`compact_504`) -- counted with it
(`r_compact_504` on the minute's line), not as an error -- and only
while the replica answers within its wait again `COMPACT_HOLD` after the
end: a read sent past that, within the wait, that a 504 answers is an
error and marks the compaction not back. Each that held reads is said
once every read it could hold had its answer and judged on a line of its
own ("the replica within its wait 10 s after its own compactions holding
reads", `r_compact_holds`, `r_compact_r_back_ms`), as a compact is. A
window counts only where its counter settles it as a compaction: its end
seen and the counter risen in it (`Shared::r_hold_settle`). The watch
opens one wherever the thread is at work half a second, and the server's
look at its files waiting on the lock is one; the reads' classes take
the watch's word where the counter was not read (`Count::Unread`) and
keep it for a window whose end the watch did not see, but an excuse for
an error takes the counter's alone. The window is open while a 504
comes, before its counter can say, so a 504 is counted to it as it comes
and, where the window settles as none -- unmoved, unread, its end
unseen, or cut by a worker's held, its watch's absence or its bound --
taken back as an error, as a refused compact's are (`held_back`). One
still open as the load stops is watched on (`CompactWatch::runs_on`):
the replica stays up through the end's reads, minutes after, and a
window cut at the stop would take back 504s its counter would have
settled -- in `p6e-salways-80` 1 of the replica's 19 compactions of its
own held reads, and the run's end falling in one would fail a right run
on "no error". The watch goes on while it is open, up to `COMPACT_HOLD`
after the stop -- the bound its 504s are held to -- and an end first
seen by then until it is sure; one ended so is settled by its counter as
any other, said once the watch has ended and judged on its line. One
still at work past that is cut (`Edge::Cut`): a compact of the run's
the end cut ran, and is said and not judged, but a window of the
replica's whose end the watch did not see has no counter's word that it
was a compaction, so its 504s are errors, counted on the end line
(`end_take`), which takes whatever was counted after the last minute's
line -- before, an error counted then, a read in flight as the load
stopped or one taken back, was on no line. A window is settled as one
only on a counter read as it began and as it ended (`Count::fresh`): on
a base read before it (`stale`, the read as it began failed) the counter
may count a compaction the watch missed between the two, which would
excuse 504s in a window where none ran -- the reads' classes take its
word, the 504s do not. The primary's own compactions stayed no window, the harness
seeing them only at the minute's look (since watched, below). Ten seconds is the compact's bound and
holds here: no read sent after the compaction's end was held past its
wait. The run's lines from before were judged again from its log and its
seconds (`--log` and `--seconds`, `r_from_log`): a line's 504s with the
replica's change advancing, less those a compact's took (`from_log`),
are a replica's own compaction's where one the seconds say open
(`r_compacting`), and a line from its end's minute to the next says
counted (`r_compacts_watched`), was open or ended within `COMPACT_HOLD`
in the seconds the line's 504s could have been sent in -- from the wait
before its minute to its end -- the replica held to the next line clean;
and no more is moved from a line than its log printed. The harness
prints its first 200 notes alone (`Shared::note`), and the other 664 of
minute 274 say nothing of what they were: judged again, the run fails
"no error" on those 664, and a run with the harness counting them as
they come judges every one.

**A primary's own compaction's backlog.** P6's run at 80% under `--sync
always` (2026-12-02, `p6f-salways-80`) had its other 323 504s through
the replica in minute 36, as the primary compacted on its own for 29.6 s
(2 060 MB to 1 054) on a slow disk: the VM's flushes took 2.45 ms at the
mean in its write phase, against 0.52-0.98 ms in the run's 23 others,
then 15-23 ms at the new file's fsync and 6-33 ms a discard as 8 GiB of
the old file were let go in 9 s. The replica applies what is on the
primary's disk, on the same disk: it applied some 70% of the primary's
rate through the write phase and a fifth of it through the discards,
fell 8.5 s behind with its change advancing throughout, and was within
its wait again 9 s after the end. Every 504 was sent from 20 s into the
compaction to 2.3 s after its end and found the replica's change past the
one it answered at. No window covered it: the harness saw the primary's
own compactions only at the minute's look. So the primary's compaction
thread is watched as the replica's is (`watch_compactions`, the
`<name>-server-watch` container in the primary's process namespace, its
`CompactWatch` and its counter, the primary's
`fennec_auto_compactions_total` read at each window's edges), and a read
through the replica a 504 answers outside every catch-up, every compact
of the run's and every compaction of the replica's own -- that order, the
first window a read falls in its own -- is the primary's own compaction's
(`p_compact_504`) where it was sent in the watch's window or within
`COMPACT_HOLD` of its end, the replica's change advancing between the
same two looks, and only while the replica answers within its wait again
`COMPACT_HOLD` after the end -- a read sent past that, within the wait,
that a 504 answers is an error and marks the compaction not back -- each
that held reads said once every read it could hold had its answer and
judged on a line of its own ("the replica within its wait 10 s after the
primary's own compactions holding reads", `p_compact_holds`,
`p_compact_r_back_ms`). Its rules are a compact's: the change advancing,
so a stall is an error; the replica back within its wait 10 s after,
the evidence's 9 s and the compact's bound; and a bound on its length,
what a compaction of the primary's file plausibly takes (`plausible_ms`
of its file at the latest look, as the replica's own: 500 s a GB, four
times the run's slowest compact a GB, ten minutes at the least,
`p_bound_ms`) -- a window open past it at a minute's look is cut
(`bound_p_window`), and one that ended past it is none: a thread that
never sleeps again excuses nothing. Either is counted
(`p_compacts_overlong`, `p_compact_bound_ms` the bound at the look) and
fails a line of its own ("no primary compaction open past what its file
plausibly takes"), as the replica's own does: it first only took the
window from its reads, and a thread at work past its bound with no 504 in
it passed. As the replica's own, a window is one only where its counter,
read as it began and as it ended, rose and its end was seen: one lost,
unmoved or read stale is none, its 504s taken back as errors
(`held_back`, `Class504::Back`), and so is one open at a kill. The
watch's container is in the primary's process namespace and ends with
its process at every kill and death: the window open then is cut as it
ends (`container_ended`) and as the restart begins (`p_window_gone`),
whichever comes first, and the next life's watch and its counter start
from nothing. Carried over to the next container, as the replica's is
(the replica outlives its watch's container), a window outlived its
process: the next life's compaction thread, in a namespace of its own,
is numbered as the last one was, and a watch that found it at work and
then asleep saw one compaction from before the kill to the next life's
first end -- its counter, read against the last life's base, rising or
lower and counting one since -- excusing every 504 outside the catch-up
in that span. A counter lower at a window's end than as it began is
never one compaction of the primary's for that reason. The replica's
window has a bound on its watch's absence (`R_WATCH_GONE`); the
primary's needs none, its watch going only with the process or the
thread it watches and cutting the window as it goes. Nothing else of the
run changes with the window: its operations are classed, and its minutes
judged, as before. The watch is said whenever it goes (`watch_gone`) --
in a restart, or in the minute after the primary answered again, as the
primary restarting -- and looked at again 5 s later there, not 60
(`watch_again`): one that finds no compaction thread came before the new
process made it at its database's open, and a kill in a compaction leaves
the file due, which the next life's thread compacts at its first pass, 5
s after its start. Before, a watch that ended or failed to start there
went unsaid for that minute, gone with nothing in the log to say so. A
window past its bound between the last minute's look and the stop -- its
end in its watch's run on, or cut at the stop -- is counted on the end
line (`end_take`, `p_compacts_overlong`, the replica's
`r_compacts_overlong` too) and fails its criterion; before, the end line
carried neither, and the run passed one its log, judged again, fails. A
run's lines from before were judged again from its 504s file and its
primary's log, read beside its seconds (`<name>-server.log`, kept with
them; `p_from_log`): each `<file>: compacted, ... in <s>s` line -- said
as the counter counts one -- is a window from its end less its time to
its end, by the seconds' time of day, and a 504 the run counted outside
every window (and no catch-up took) sent in it or within `COMPACT_HOLD`
of its end, its row's two changes advancing, is its own, where it was
within what its file plausibly takes at every minute's look in it and
at its end, by the run's slowest compact from the same log ended by each
look -- one past it counted, as the harness counts it -- and no read sent
within the wait after its hold was a 504 too, which marks it not back.
Its file is the log's as it began, where the harness's look read it
later and larger, and a compact's time the server's own, where the
harness timed its request: a bound no longer than the harness's. A run
with the primary's log beside its seconds and no 504s file has its
primary's compactions held to that bound alone, which needs no 504; a
run with neither counts none and its criterion is NOT JUDGED, a failure,
as a criterion with nothing to judge by is: before, it passed "nothing
judged", a run that kept nothing of the primary's compactions reading as
one that had none past their bound. Of the runs before, `p6-s250-50`
kept no seconds and `p6c-s250-80` and `p6c-salways-50` seconds from
before the disk was read, which the report does not read, so their
primary's log is not placed: the three, which passed, fail it.
`p6f-salways-80`'s 323 were that compaction's (begun in minute 35), the
latest sent 2.3 s after its end -- the reads answered within their wait
from then, the replica applying faster than the primary wrote; by its
seconds the replica's own lag was past its wait to 9.3 s after the end,
8.5 s at the most: the latest 504's send says when reads were answered
within their wait again, not when the replica's lag was;
its 23 other compactions of its own held none, and at 50% the primary
never compacts on its own (the schedule's compacts keep the file at 2.0
times live at the most).

**Every 504 through the replica, by class.** A line's `errors` did not
say what they were, and the log says the run's first 200 notes alone:
`p6e-salways-80`'s 664 other 504s of minute 274 can be classed from
nothing it kept. So each read through the replica a 504 answered is
classed as it comes (`Class504`, `class_504`) -- held in a window (a
restart's catch-up, a compact of the run's, the replica's own compaction
or the primary's own, the replica's change advancing), standing still in one,
outside every one, late (within the wait after the hold of one that held
reads), taken back (counted to a window that settled as none) or, in a
catch-up, unknown (no read of the replica's change begun after its send
answered) -- and each line counts them by class (`r504_held`,
`r504_still`, `r504_outside`, `r504_late`, `r504_back`,
`r504_unknown`), taken under the lock it takes
its errors with, so that a line's error classes add up to its 504
errors. `--logs` keeps every one in `<run>-504s.tsv`, uncapped: the line
that counted it (`end` for the end line), its send in ns from the start,
the change its 504 answered at, the replica's change in the status read
after it and a quarter second later (read only where the first did not
advance), the replica's `lag_ms` in that status (or the second's read's,
where none was read), its class and the window the class names
(`catchup:<minute>`, `compact:<ask, from 1>`, `own:<window>`,
`primary:<window>`). A read
counted to a window yet to settle keeps its row there too; where the
window settles as none, a row no line took is dropped and each comes
again as `back` on the line that counts it an error -- a line may count
one twice, as its counters may, never as no error. The report judges
the 504s again from the file (`ycsb soak report soak.tsv <run> --504s
<its 504s>`, `from_504s`): a read the run counted in a compact's window
or a server's own compaction's, held or standing still, is the window's where its
row's two changes say the replica advanced and an error where they do
not; a catch-up's held one stays so, by looks no row holds, and one
standing still or unknown is the restart's where the seconds show the
replica's change advancing after its send (`advanced_over`, given
`--seconds`); every other class -- and every window's span and settling
-- stays the run's. Each line's errors,
window counts and classes move by what that changed, the end line's
errors by all of it, and the report says how many it classed again, the
lines whose classes the file does not hold as they say, and those whose
classes count 504s the file holds no row of: only lines with rows are
compared, so a file that lost rows would pass unsaid. Every row is
written whole with its newline, so a last row without one is what a run
stopped mid-write leaves: it is skipped and said -- a number in it may
read cut short -- and a bad row anywhere else refuses the file. A file
the run cannot create or write on is said once on its log and written
no more, the run going on with its lines' counts (`R504Log`): written on
after a failure, a row could be missing from its middle. The cost is
off the workers' path: a 504 pushes its row, 96 bytes, onto a list under
the lock its count already takes, and the minute's line writes the
minute's rows through one buffered write and a flush --
`p6e-salways-80`'s 8 hours had 1 227 504s (864 errors, 363 a catch-up's),
some 70 KB, and its busiest minute's 864 rows, 48 KB, are written in
0.4 ms on this host (a release build, the best of 20).

**Each server's memory a second.** The minute's look is one sample a
minute: the long run's primary read 304 MB of anonymous memory at its
minute 300, and the requested compact that then took about 130 MB more
in seconds OOM-killed it between two looks (`anon-rss` 427 MB at the
kill, 80 MB of dirty pages beside it). Each server's cgroup is now read
once a second by one process the run long (`watch_memory`): a container
in the server's process namespace -- as the look and `ycsb`'s
larger-than-memory cells' `Watch` are -- reading its `memory.stat`
through `/proc/1/root` with the shell's built-ins alone, a fork a second
for `sleep`, charged to its own cgroup and never the server's; a `docker
exec` a look was no option, a sizing loop of one every 100 ms having
slowed a server 30-57%. It ends with the server's processes at a kill or
a death, its last look already read, and is started again a second
after, until the server runs again; its life's figures begin again with
each start of its server's, the replica's found stopped and started
among them. The minute's line takes each
server's most anonymous memory and dirty pages in the minute
(`anon_peak`, `dirty_peak`, `r_anon_peak`, `r_dirty_peak`), its least
page cache (`file_min`, `r_file_min`), the life's most (`anon_peak_life`,
`dirty_peak_life`, the replica's alike) and how many looks there were
(`mem_n`, `r_mem_n`); the replica's major faults and page cache at the
minute's look too (`r_majflt`, `r_cg_file`). A second at a time, the open
loop's lag in each lane is read too, its minute's most on the line
(`behind_max_s`, `r_behind_max_s`), and every second goes to
`<run>-seconds.tsv` in `--logs`: both lags, whether a compaction of the
replica's was open, and both servers' anonymous memory, dirty pages,
page cache and faults.

**The replica's own lag a second.** The minute's `lag_s` reads the
replica's `behind`, the changes the primary told it it made durable less
those it holds, at the look: in `p6e-salways-80`'s minute 274 it read
0-1 while the replica was 5-6 s behind by its own `lag_ms` -- the
backlog sat in the sockets, the primary's `sent` 5 794-13 248 changes
past the replica's change -- and every line said "lag 0.0 s", so the
seconds could not say how the replica fell behind. Its
`/_replication/status` is now read once a second (`watch_lag`) on a
thread of its own, over one connection kept open, its timeouts 2 s, and
`<run>-seconds.tsv` takes its `lag_ms`, its change from the same answer
(`r_lag_ms`, `r_seq`) and how long the read took (`r_status_ms`), each
left empty where the latest read is not the second's; the minute's line
takes the most (`r_lag_ms_max`) and says it beside its `lag_s`. The read
is one GET a second, answered in some 260 bytes of JSON under the
database's read lock and the follower's state lock for an instant each,
and no container: a `docker` call a second is what the memory watch was
built to avoid. On a bounded run at 80% under `--sync always` the read
took 1.2 ms at the median, 2.9 at the p90 and 11.9 at the most, and the
replica's `lag_ms` was 0-301 ms.

**The minute's look spread over the minute, tried and dropped.** At 80%
under `--sync always` the pool's lag rose in each minute's first ten
seconds -- its p90 by second of the minute 1.12 s at second 5, back
under 0.1 s from second 11, and the same profile under 0.03 s at 50% --
and 86 of `p6e-salways-80`'s 219 minutes over 300 ms from the schedule
had their worst lag there: at the minute's start the harness runs the
checker, both servers' look containers and metrics, the replica's status,
the clock probe, `ps` and the sample, one after another. A bounded run
timed each: the checker 1.1-2.3 s of this host's CPU, each look container
0.4-0.6 s, the metrics, status, probe and `ps` 0.1 s together, and the
sample 0.3 s in the first minute and 4.9 s by the eighth -- it reads
20 000 docs from a file outgrowing memory, its cost the server's,
growing with the file. So the checker was made to pass over what was
logged every 10 s of the minute's wait, the look taking only the last
seconds', and the sample was moved to 35 s into the minute, the look
containers and metrics left at the minute, where the memory criteria
read them together. Two bounded runs, a 6-minute peak and 8 minutes at
80% of its slowest three, `--sync always`, before and after: the median
look's most behind in its first 16 s fell from 0.18 s to 0.10 s (range
0.02-1.32 s before, 0.04-0.77 s after), but the moved sample put the pool
2.0 s behind once at 40-45 s, the minutes' p99 from the schedule was not
lower (60 ms-1.3 s before, 77 ms-2.0 s after), and another process took
1.0-1.3 cores in four minutes of the after run. That does not show a
gain, and the change was dropped: the look stays at the minute's start.
P6's `--sync 250` phases were judged with it there, and the modes keep
one look so that they compare like for like. A proof would take runs at
80% long enough for the file to pass 1.5 GB, where the sample takes
seconds, with nothing else building on this host -- and spreading the
sample's doc read over the minute would leave more of its comparisons
skipped for a doc written while it ran.

**The engine's count a look late.** The same run failed the primary's
memory at +5.2% in its life 4: from minutes 137 to 139 its anonymous
memory stepped +7.3 and +8.8 MB and the engine's count
(`fennec_memory_bytes`) +13.9 MB at 140 alone, so that three of the
stretch's last five looks stood higher beyond what the server holds; of
its 16 lives 13 fell, and the engine's count stepped with the anonymous
memory's +11-15 MB steps in the same minute 13 times, a minute later 18
times, and +7 MB alone 23 times. No order of the two reads makes such a
step: the count is computed as the metrics are read, from what the engine
holds, so what it takes while it builds a structure it does not yet hold
-- life 4's docs graph, rebuilt in minute 139 -- is anonymous memory a
look before it is counted. Each server's metrics are read as its look
returns, its `RssAnon` the look's last read, which narrows the early case
and no more. #705 credited each look of a stretch the engine's step at the
next, bounded by what the look took ahead of the count, and named two
shapes a leak could still hide behind; judged over every pair of a run's
lives pooled ("The primary's lives pooled", below), a look a step late is
in 2 of a life's ~22 looks' pairs and the credit moved the pooled medians
-0.5 to +0.6 points against a margin of 3.4, so it went with the
stretches' rise, its open shapes with it
(`the_engines_step_a_look_late_is_no_rise_and_a_leak_still_fails`: the
late step in every life passes, leaks in every life fail).

**The disk apart from the servers.** Under `--sync always` every write
waits for its fsync. The same run's steady p99 by hour was 63, 77, 287,
158, 92, 82, 405 and 129 ms, each high minute one stall of 0.3-3.8 s
while the servers answered their p99 in 27-69 ms, and the last hour
failed its 1.25 times at 1.68: the run had no figure to tell a slow disk
from a slow server. The replica's memory watch -- never killed, the
primary's ends with each kill -- now reads the VM's `/proc/diskstats`
each second beside its cgroup, with the shell's built-ins alone and no
container more (`DISK_LOOK`): its disks' writes, sectors written, time
writing, flushes and time flushing -- and since #708 their discards,
sectors discarded and time discarding, and reads and time reading,
`<run>-seconds.tsv`'s `disk_discards`, `disk_discard_mib`,
`disk_discard_ms`, `disk_reads` and `disk_read_ms` -- a partition counted
in its disk's and
loop, RAM, network, optical, mapped and RAID devices left out. The
servers' fsyncs are flushes of that disk, timed by its kernel apart from
the servers. Each minute's line says a flush's and a write's mean time
over the minute and in its slowest second and the most written in a
second (`disk_n`, `disk_flush_ms`, `disk_flush_ms_max`, `disk_write_ms`,
`disk_write_ms_max`, `disk_mib_max`), `<run>-seconds.tsv` each second's;
the report says them below the verdicts with this host's free disk
(`host_free`, already on every line), never judged: the slowest second's
flush in the minutes whose steady p99 was 300 ms or more against the
others' -- a slow disk shows in both, a slow server in the p99 alone. A
timed write and fsync of a container's own would be a container more and
a sample a look; the kernel's counters are every flush the disk took. The
disk floor stays as it was: the host had some 16 GB free and a run needs
12 (`--disk-floor`, 3 GB).

**The host's disk set apart.** The next run under `--sync always`
(`p6d-salways-50`, 2026-11-29, b1e208d2) failed the same half again, 65 798
us in minutes 61-120 against 117 965 in the last hour, 1.79 times, every
other criterion passing, and its seconds told the stalls apart. Outside
the kills the loop fell a second or more behind 14 times: 11 with the VM's
slowest flush 7-12 times its median second's 0.23 ms while it wrote 2.0-4.9
MiB in those seconds against its median 5.2 -- writes waiting on a slow
disk, not more of them -- the loop 0.5 s behind a second for 2-9 s and its
backlog out in a burst after; 3 (minutes 167, 264 and 286) with the VM
writing 4-56 times its median, the replica's own compactions and a backup's
restore. The seconds whose flush took 4 times the median or longer while
the VM wrote no more than the median, after no burst and in no minute of
the schedule's or the servers' doings (below) -- 65 of the run's 28 811 --
fell in a graph the primary wrote and one the replica wrote once each,
against 2.4 by chance each, in a graph the primary rebuilt once and one
the replica rebuilt never, against 0.9, and in a compact, a compaction of
the replica's, a backup, a sweep or a restart never (1.4, 1.3, 0.5, 0.1
and 0.5 by chance); other processes
on this host took 0.29 cores at their median minute against 0.34 over the
run, the load was 9.6 against 9.7, this host's free disk rose from 16.0 GB
to 17.9, and the server's log is silent at them, its answers' p99 22-68 ms
a minute. They are the disk under Docker Desktop -- the VM's disk image on
this host's APFS -- slowing on its own, and they set apart 7, 5, 6, 4, 2,
4, 4 and 5 minutes by hour: no trend. Its run before (`p6c-salways-50`,
1.68 times) predates the disk's columns.

So the report judges the hours' steady p99 apart from them where a run's
seconds are given (`--seconds <run>-seconds.tsv`, which `run-soak.sh`
passes; `set_apart`, `steady_judged`). A second is the host's where its
flush took 4 times the run's median second or longer (`HOST_FLUSH_X`)
while the VM wrote no more MiB, and took no more flushes where they were
counted (`disk_flushes`, now on every second), than the median second,
nor more discards, nor more MiB of them, in it or the second before
(`disk_discards`, `disk_discard_mib`), and
neither server took more major faults than its median second (the steps
of the file's `majflt` and `r_majflt`) -- a disk the servers asked more
of, writing, reading or freeing a file, is theirs -- with no second of 4 times the
median MiB in the 30 s before it (`HEAVY_X`, `HEAVY_S`: the host may
still be writing a burst back; 97% of the run's seconds wrote at most 1.7
times the median, the loop's catch-ups after its stalls 2.3 times at the
most, its compacts, the replica's compactions and its backups' restores up
to 108 times), and both minutes it may be in quiet: no line counting one
of the schedule's or the servers' doings (`DOINGS`: a restart's
operations, verify or sweep, a compact's, a backup or restore, the
primary's own compaction, and the replica's compaction at the look, open
or counted -- each writes and flushes the disk itself), nor the next line
the operations a replica's compaction held (`DOINGS_NEXT`:
`r_compact_ops` lands on the line after the minute the compaction ran in;
a review found minutes 233 and 346 of that run set apart with the replica
compacting at 70-341 MiB/s, its look on their lines and its operations on
the next). A second's disk figures are the disk's latest second read in
the 2 s before the line's second (`DISK_LATE_S`), so in a minute's first
two seconds they may be the minute before's: both minutes must be quiet,
and a second sets apart only the minute its line is in -- the mapping's
slack keeps a minute judged, never sets one apart. A minute is the host's
where such a second is in it or in the 10 s before it (`SPILL_S`: the
run's longest stall outside the kills lasted 9 s, its backlog falling in
the next minute) and it is quiet. The unit is the minute: a run keeps its
latencies by the minute -- a second's are in no file, and an operation's
due time in none past its histogram -- and an hour's p99 is a figure of
its minutes' histograms, never of their p99s: estimated from each
minute's p50, p99, p99.9 and max, the 2 290 hours of the P6 runs' lines
read 0.22 to 1.19 times the `p99_hour` their lines said. So the harness
writes each minute's steady histogram beside its seconds
(`<run>-minutes.tsv`, a bucket and its count each, some 8 KB a minute),
and the report merges the minutes each hour keeps, the whole hour first
held to its line's `p99_hour`: a file of another attempt's is refused. The
line says each hour's minutes set apart, each with its own p99, and the
hour's p99 over them; with none set apart in any judged hour the hours
are judged as they stand, and so is a run whose seconds are not given,
cannot be read or hold no disk columns -- said, never a panic at a soak's
end -- and a run any judged hour of which has the disk's flush in fewer
than 99% of its seconds (`DISK_KEPT`; that run had it in 99.97-100% of
each hour's): a review blanked the reference hour's flush, so that it set
none apart while the last hour set its own apart, made the last hour's
calm minutes 1.6 times slower, and it passed. A seconds or minutes file's
last line with no newline after it, a run stopped as it wrote, is skipped.

**A freed file's discards.** Docker Desktop mounts the VM's ext4 with
`discard`: a compaction or a backup's restore that frees a file of some 2
GB sends 2 GB of discards to the shared disk in one burst, and the other
server's fsyncs and page-fault reads wait 0.25-0.4 s behind them -- in
`p6d-salways-50`, 14 of the replica's 16 compactions ended within a
second of a pause of the primary's. The watch read no discards and no
reads then, so such a second read as a slow flush with little written:
the host's, by the rule above. A compaction's end in the minute it is
seen in is a doing already (`r_compacting`, `r_compact_open`), but the
replica's compaction is to free its old file in 64 MB steps over a few
seconds after its swap, so that its discards may fall in the next
minute. So the watch reads them each second, and a host second takes no
more discards than the median second -- none, where most take none -- in
it or the second before, the burst's discards completing before the
fsyncs they held up (`a_disk_the_servers_slow_is_never_the_hosts`), and
no more MiB of them: a review found that a 2 GB file freed in a few
large discards passed wherever the usual second took as many small ones,
the column recorded and never read. A stall's second, or the one before,
discarding the usual second's four at 2 000 MiB, or at 0.5 MiB against
its 0.4, is the servers'; at 0.4 MiB it may be the host's. A
second's reads and their mean time are said beside them and not judged:
the servers' major faults stand for what they read. The runs so far have
no discard columns, and are judged without the test.

Nothing passes for that alone. The last hour's minutes set apart are held
to twice the reference hours' median and three (`HOST_MORE`), so that a
disk the server makes slower over the run, its stalls looking like the
host's, fails as they grow (`MORE`); each hour keeps 45 minutes or more
(`CALM_FLOOR`: past a quarter set apart the hour is the disk's, not the
server's; `FEWER`); and they are held by their length, not their count
alone: a review made the last hour's five host minutes 20 s stalls against
the reference's 2 s, and the rule passed, as it would a server whose
fsyncs stall longer and no more often. Where the run kept its minutes'
histograms, the last hour's set-apart minutes' own p99 (`p99_hour_host`)
is held to 4 times the reference hours' median (`HOST_LONGER_X`,
`LONGER`), in one hour against one too -- the host's stalls are no
schedule's; where no reference hour set a minute apart, the last's have
nothing to be held to and the hours are judged as they stand. A flush's
time cannot stand for a stall's length: in a long stall a second no flush
ended in has no flush figure (that run's second 7238, 3.16 s behind).

No run has kept its minutes' histograms, so neither `LONGER` nor the hours
over the minutes left had run on data, and a review put `LONGER` at twice
the reference, as it then was, near 12% false fails by a rough proxy. Each
is calibrated now as well as the runs allow, on `p6d-salways-50`, the one
run with its seconds' disk columns, by its 22 minutes set apart (2, 3, 4,
2, 2, 3, 2 and 4 by hour). An hour's p99 over some of its minutes is
estimated from their p50, p99, p99.9, most and count, each minute's tail
interpolated in log-log and the minutes' tails summed; held to every
rolling `p99_hour` the lines say exactly, the estimate reads 0.71-0.87
times it at a run's median (log sd 0.22-0.40), too loose to stand for a
figure, so each check is calibrated on a ratio of two estimates over
nearly the same minutes, or on an estimate's spread across hours:

- **The minutes left** (`p99_hour_calm`, at `STEADY_X` or one hour's
  1.25x). Each hour's exact `p99_hour` times its estimate over the minutes
  kept against its estimate over all: 0.72-0.94 of the hour's p99. Its
  four hours like the last, drawn four at a time, fail none at 1.75x or
  2x, where the hours as they stand fail 7.8% at 1.75x. Where nothing is
  set apart the two are one, and the steady half's calibration below
  holds; with stalls set apart the minutes left spread less. A proxy and
  one run: `STEADY_X`'s 2.4% is taken as their bound.
- **The stalls' length** (`LONGER`). The set-apart minutes' estimated p99,
  hour by hour from minute 61: 328, 276, 569, 976, 401, 386 and 782 ms,
  their log sd 0.47 -- the host's stalls are no schedule's, so all seven
  hours are drawn, not only the four like the last. A sound last hour
  against the median of three fails 18% at 2x, 11.5% at 2.5x, 3.6% at 3x
  and none at 4x drawn four at a time (the four like the last alone: 12.5%,
  3.9%, 0 and 0); as a lognormal of that spread, 11%, 2.5% and 0.7% at 2x,
  3x and 4x, and 1.8% at 4x one hour against one. The longest set-apart
  minute's p99, the review's proxy, spreads more (22.7%, 8.5% and 3.6% at
  2x, 3x and 4x over the seven hours). One run's seven hours and an
  estimate: 4x is where the model puts it under 1%, and it still fails the
  review's tenfold stalls.
- **Their count** (`MORE`). The seven hours' counts, 3, 4, 2, 2, 3, 2 and
  4, fail no draw of four at +1 or more. Drawn as a host stalling at random
  as often all along -- Poisson at the run's 2.9 an hour, or at 4.6, its
  count by the rule before the faults and the doings -- a sound last hour
  fails 3.3% (2.6%) at +2, 1.4% (1.3%) at +3 and 0.6% (0.6%) at +4: an
  upper bound, the hours spreading less than that (their variance 0.8
  against a mean of 2.9; 2.3 against 4.6 before). +3 holds it near 1%, and
  a last hour that triples a reference of three is still caught about two
  times in five.
- **The floor** (`FEWER`). Sixteen of an hour's minutes set apart, at the
  former rule's 4.6 an hour, in one of four hours: 0.01% of runs. It stays.

A second the VM wrote, flushed or faulted more in, one after a
burst, one that may be in a minute of the run's doings and one whose
flush took under 4 times the median stay judged, as does a server slower
beside a calm disk, the minutes left saying it
(`a_disk_the_servers_slow_is_never_the_hosts`,
`every_doing_of_a_minute_keeps_it_judged`,
`the_hosts_share_growing_and_an_hour_mostly_set_apart_fail`,
`the_hosts_stalls_growing_longer_fail`,
`one_hour_against_one_holds_its_minutes_left_and_its_stalls`,
`an_hour_without_the_disks_flush_is_judged_as_it_stands`,
`a_server_slowing_beside_a_calm_disk_fails_as_it_did`); each condition
removed or inverted fails one of them, and so does each bound moved a step
(3 times the flush, 9 times the burst or 15 s of it, `HOST_MORE` two or
four, `HOST_LONGER_X` 3 or 5, a floor of 44, 98% of the seconds, 0 or 3 s late, the discards of the second alone or of two
before, their MiB at twice the usual), each doing dropped from the list,
and the review's: an hour's most not read again from its own minutes, the
minute of a second one late, the spill forward into the minute before, the
window's missing minutes not checked, the stalls' length held to the
reference hours' longest or shortest rather than their median, and the
minutes left held to `STEADY_X` in one hour against one; with the hours'
median's below (its most or its first hour for it, each threshold a step
either way, three hours to two or four, the hours from minute 1, a kill in
a compact unlike one outside) and the drift's (below).

**The last hour's two halves.** The criterion asks two things of the
last hour against the hours before it, on one line (`judge`): that its
centre did not drift up -- the drift half, the median of its minutes'
`own_p50`, and of the replica's reads' `replica_p50`, against the first
hour like it (below) -- and that its tail did not grow
grossly -- the tail half, its steady p99 and its median compact against
the median of the hours like it. The tail half came first; its
calibration showed it cannot see a drift, and the drift half was added
for that.

**The hours like the last.** One hour against one at 1.25 times is close
to a coin toss on this host. An hour's steady p99 is the length of its
worst 2 s of operations or so, set by a few pauses -- kills' backlogs,
compacts, the host's disk, graph rebuilds -- and within one sound run
under `--sync always` the rolling `p99_hour` went from 35 to 450 ms
(`p6d-salways-50`) and from 31 to 459 ms (`p6c-salways-50`); minutes
61-120 were `p6d-salways-50`'s calmest hour. So the last hour is held to
the median of every earlier hour from minute 61 that holds its schedule
(`same_hours`, `steady_judged`): the same kills, compacts and backups at
the same minutes of the hour, a kill alike whether it lands in a compact
or not -- a kill in a compact cuts it, its operations the restart's, held
apart from the steady figure as a compact's are. Held to the kill in a
compact too, as `same_hour` holds it, P6's schedule -- a kill in a compact
every 90 minutes, a backup every 120 -- repeats every 360 minutes, and an
8-hour run has one such hour; counted so, it has three: lines 61-120,
181-240 and 301-360. The hours with a backup, slower under `--sync always`
(p6d's 146, 333 and 100 ms against 66-118 ms, p6c's 287, 92 and 405 ms
against 77-158 ms), stay apart. With fewer than three such hours
(`SAME_HOURS`) the last is held to one, the earliest with its schedule to
the kill in a compact, at 1.25 times, as before, and the line says so.

The thresholds are calibrated on every 8-hour run sound on every other
criterion: P6's at `--sync 250` of 2026-11-26 (50%) and 2026-11-28 (80%)
and under `--sync always` of 2026-11-28 and 2026-11-29 (the first's 134
errors are a compact's 504s its log tells apart; `p6b-s250-80`, whose kill
of minute 360 found no compact writing, is left out, and with it the
steady half's figures are the same but for one more sound hour failed at
1.25x). Each line's `p99_hour` is the exact steady p99 of the hour ending
at it, before any minute is set apart. A run's four hours like the last
(lines 61, 181, 301 and 421) are taken as exchangeable, each in turn as
the last and the other three as its reference, 16 trials in all; for a
rate finer than a sixteenth, each hour's log deviation from its run's mean
(scaled by the square root of 4/3, the mean being of four) is pooled over
the runs and drawn four at a time, 200 000 times. A drift is injected
growing linearly over the run to +25%, +50% and +100% by the last hour,
each hour scaled at its middle minute:

| steady p99 against the hours' median | 1.25x | 1.5x | 1.75x | 2x | 2.5x |
|---|---|---|---|---|---|
| sound last hours failed, of 16 | 4 | 2 | 1 | 0 | 0 |
| pooled | 26% | 12% | 4.7% | 2.4% | 0.2% |
| a drift to +25% caught, pooled | 37% | 21% | 9% | 4% | 1% |
| to +50% | 46% | 28% | 15% | 8% | 2% |
| to +100% | 60% | 42% | 25% | 15% | 4% |

One hour against one, as before, fails 12 of the 48 ordered pairs of those
hours at 1.25x, 3 at 2x. A drift to +100% by the last hour reads only
1.36x against the median of hours at a fifth, a half and three quarters
of the run (+25%: 1.12x; +50%: 1.22x), and a sound run's hours spread
twice over: no threshold holds the false fails to 5% with useful power.
2x (`STEADY_X`) is the one at 5% or under in both counts, and catches a
last hour that doubled against the run's middle; 1.75x fails one sound
hour of 16 (`p6c-salways-50`'s minutes 181-240 at 1.92x). It bounds a
gross regression of the tail and no more -- 4%, 8% and 15% of the drifts
caught -- and a drift is the drift half's (below).

The compacts' half is held the same way (`compacts_judged`): an hour's
median of some three compacts spreads as widely -- `p6c-salways-50`'s
four hours 140, 131, 123 and 209 ms, `p6d-salways-50`'s 219, 392, 292 and
137 ms. A reference hour with fewer than two compacts is left out of the
median; one hour against one failed 14 of 48 at 1.25x.

| median compact against the hours' median | 1.25x | 1.5x | 1.75x | 2x | 2.5x |
|---|---|---|---|---|---|
| sound last hours failed, of 16 | 5 | 3 | 2 | 1 | 0 |
| pooled | 25% | 17% | 11% | 5.2% | 0.7% |
| drifts to +25%, +50%, +100% caught, pooled | 34, 45, 61% | 21, 26, 38% | 15, 18, 24% | 10, 13, 18% | 2, 5, 9% |

2.5x (`COMPACT_X`) is the threshold at 5% or under; 2x fails
`p6c-s250-80`'s minutes 301-360 at 2.37x. Like the steady p99 at 2x, it
bounds a gross regression of the compacts' tail and no more.

No central figure of the compactions does better. The lines keep each
compact's operations' p99 (`p99_compact`) and none of their p50; the one
central figure of a compaction is its own time (`compact_ms`, from its ask
to its answer). The hour's median compaction time against the first hour
like the last fails 1 of 48 sound pairs at 1.4x (2.0% pooled; 1.3x: 3 and
5.9%) and catches 17%, 39% and 86% of the drifts, where the median compact
at 2.5x catches 2%, 5% and 9%; against the hours' median, 0 of 16 at 1.25x
(4.8%) and 22%, 42% and 72%. But a server getting slower everywhere is the
drift's to catch already (below): beside it as first calibrated, the
compactions' time took the criterion's false fails from 5.0% to 6.8% for
4 points of the +50% drift (81% to 85%), and a compaction's time is not an operation's latency -- it
grows with its file. It is not judged; the median compact at 2.5x stays.

**The drift.** The criterion exists to catch a server whose latency
drifts up over a run, and an hour's p99, its worst 2 s, cannot: a drift
to +100% by the last hour is caught 15% of the time at 2x. The hours'
central figures are far quieter. Over hours 2-8 of the four sound runs
(`p6-s250-50`, `p6c-s250-80`, `p6c-salways-50`, `p6d-salways-50`), the
hour's median minute's p50 -- the open loop's, from each operation's due
time -- moved 1.08, 1.47, 1.16 and 1.08 times from its least hour to its
most; the server's own p50, from each operation's send (`own_p50`), 1.14,
1.33, 1.30 and 1.14 times; its own p99 (`own_p99`) 1.04, 1.06, 1.48 and
1.24 times; and the median minute's p99 1.03, 2.99, 2.40 and 1.50 times --
the hour's p99 twice over and more. So the last hour's median minute's
`own_p50` is held to 1.25 times the first hour's like it, lines 61-120 of
an 8-hour run (`drift_judged`, `DRIFT_X`; `same_hours`' first, never the
first hour, the servers' warming). Each hour's minutes the host's disk
stalled in are set apart where the steady half would set them apart in
those two hours (`as_they_stand`), and the line says both figures, their
ratio, the minutes each median is of and how many were set apart. With no
hour from minute 61 like the last, or no minute's figure in either, it is
not judged, and fails, as the tail half does.

The drift was first the open loop's p50, calibrated by a drift that
scaled every latency alike. A review found that it overstated the
power where only the server gets slower: the open loop's p50 is 1.2-2.2
ms above `own_p50` in every hour of the four runs (by run 1.5, 1.6, 2.1
and 1.8 ms at the mean, 31-49% of it) -- the loop's and the client's
share, flat whatever the server does -- so a drift of the server's own
time moves it by `own_p50`'s share alone, and a probe of `own_p50` doubled
in the last hour, the loop's p50 at 1.20x, passed the run. It is
calibrated now under both models: every latency drifting alike, and the
server's own time alone, the p50 moving by `own_p50`'s share of it (0.53,
0.69, 0.51 and 0.55 by run) and `own_p50` by all of it. Each ordered pair
of a run's four hours like the last is taken as the first and the last
(48), and the hours' log deviations from their run's mean (scaled by the
square root of 4/3) are pooled and drawn two at a time exactly, 16 by 16,
the first at a fifth of the run; a drift grows linearly to +25%, +50% and
+100% by the last hour:

| figure | at | sound pairs failed, of 48 | pooled | every latency: +25 / +50 / +100% caught | the server's own time alone |
|---|---|---|---|---|---|
| p50 | 1.2x | 2 | 5.1% | 45 / 88 / 100% | 21 / 52 / 94% |
| p50 (as first chosen) | 1.25x | 2 | 2.3% | 29 / 81 / 99% | 15 / 36 / 86% |
| p50 | 1.3x | 1 | 1.2% | 18 / 71 / 99% | 9 / 23 / 77% |
| `own_p50` | 1.2x | 4 | 7.0% | 45 / 86 / 100% | 45 / 86 / 100% |
| **`own_p50`** | **1.25x** | **2** | **3.1%** | **34 / 77 / 100%** | **34 / 77 / 100%** |
| `own_p50` | 1.3x | 1 | 1.6% | 23 / 66 / 98% | 23 / 66 / 98% |
| `own_p50` | 1.35x | 0 | 0.4% | 15 / 55 / 96% | 15 / 55 / 96% |
| p50 or `own_p50` | 1.3x | 2 | 2.3% | 27 / 74 / 99% | 24 / 66 / 98% |
| p50 at 1.3x or `own_p50` at 1.25x | | 2 | 3.1% | 35 / 80 / 100% | 34 / 77 / 100% |
| p50 at 1.25x or `own_p50` at 1.3x | | 3 | 3.1% | 32 / 82 / 99% | 25 / 66 / 98% |

The choice is by the server's own time alone: a soak is there to catch
the server, and the loop's and the client's share is no server's.
`own_p50` at 1.25x catches 77% of a +50% drift of it where the p50 at the
same threshold caught 36%, for 3.1% false fails pooled against 2.3%. At
1.3x it is 1.6% for 66%; the aim was 80% of a +50% drift at 5% or under,
and 1.25x is the step nearest it. Two figures together buy nothing here:
the p50 past 1.3x beside it fails no more sound pairs in these 16 hours,
but adds only what the loop's own drift would show, and the p50 at 1.25x
beside `own_p50` at 1.3x catches less of the server's drift than
`own_p50` at 1.25x. Its two sound pairs failed are `p6c-s250-80`'s
minutes 301-360 against 181-240 (1.25x; its own p50 moved from 3.1 to 3.9
ms by hour) and `p6c-salways-50`'s 181-240 against 61-120 (1.30x). The
rate's spread, by a
run bootstrap -- four runs drawn with replacement, their pairs pooled
again, 4 000 times -- is 3.1% at the median, 7.0% at the 90th percentile
and 10.9% at the 95th (the p50 at 1.25x: 2.3%, 5.5% and 8.2%): four runs
pin it loosely. The sound runs' last hours read 0.93x, 0.89x, 1.22x and
1.06x of their first (1.08x with `p6d-salways-50`'s stalls kept). The
first hour like the last, not their median: the hours like the last sit at
a fifth, a half and three quarters of an 8-hour run, so their median is
its middle, and a drift to +25%, +50% and +100% by the last hour reads
1.12x, 1.22x and 1.36x against it, 1.19x, 1.36x and 1.67x against the
first; against the median, no figure at 5% or under catches more than 58%
of the +50% drift (as first calibrated, every latency drifting: the
p50 at 1.2x 2.0% pooled and 20, 58 and 89% caught, `own_p50` at 1.2x 3.0%
and 25, 58 and 86%). The server's own p99 under `--sync 250` is the
syncer's 250 ms wait, which the server's own work growing does not move,
and the median minute's p99 is past 5% at every threshold up to 1.4x.

**The replica's drift.** The reads through the replica, 4% of the mix on
a lane of their own, were held to no hour: nothing judged
`replica_p50` or `replica_p99`, and the median minute's replica p99 over
`p6d-salways-50`'s hours like the last went 28.4, 31.5, 39.1 and 38.5 ms
(1.35x), over `p6c-salways-50`'s 19.3, 41.4, 26.6 and 37.0 ms (1.92x). The
lane is held as the drift is, on the same line: the median of the last
hour's kept minutes' `replica_p50`, each read from its send, at most 1.25
times the first hour like it's (`REPLICA_X`), not judged -- and failed --
where either hour read nothing through it. Calibrated as the drift, a
drift of the replica's own time:

| figure | at | sound pairs failed, of 48 | pooled | +25 / +50 / +100% caught |
|---|---|---|---|---|
| `replica_p50` | 1.2x | 1 | 1.2% | 43 / 94 / 100% |
| **`replica_p50`** | **1.25x** | **0** | **0.4%** | **21 / 88 / 100%** |
| `replica_p50` | 1.3x | 0 | 0.0% | 12 / 79 / 100% |
| `replica_p99` | 1.5x | 3 | 6.6% | 19 / 36 / 66% |
| `replica_p99` | 2x | 1 | 0.8% | 3 / 8 / 22% |

Its spread by the run bootstrap: 0.4% at the median, 1.6% at the 90th
percentile, 3.5% at the 95th. The sound runs' last hours read 0.99x,
0.99x, 1.15x and 1.02x of their first. The p99 spreads too far to hold at
a threshold that catches anything. Under `--sync 250` a read through the
replica waits out the primary's next sync, some 200 ms of its 200-290: there
the figure is the primary's syncer, and the replica's own work drifting
moves it by little; under `--sync always` it is the replica's, 1.3-1.6 ms.

**What the drift misses.** A drift of the tail alone, the centre as it
was, the drift catches no more often than it fails a sound run (3%). The
tail half holds such a drift only grossly: the steady p99 at 2x the hours'
median catches 4%, 8% and 15% of the drifts above, the median compact at
2.5x 2%, 5% and 9%, and a last hour's set-apart stalls four times as long
as the reference hours' fail (`LONGER`); the restarts' and the replica's
other criteria hold their bounds whatever the hours did. So a server whose
fsyncs alone grow slower over the run, its p50 as it was, passes unless
its last hour's p99 doubles the run's middle hours'.

Nor does a median of minutes see a drift in fewer than half of them. On
the four runs' own minutes, the five after each of the last hour's kills
and compacts (minutes 0-4, 20-24, 30-34 and 40-44 of the hour, a third of
it) made 10 times slower read 1.11x, 1.48x, 1.21x and 1.18x by the p50
and 1.14x, 1.21x, 1.42x and 1.30x by `own_p50`; a review's probe with the
p50's minutes so and the hour's p99 at 1.9x passed the run. It is named,
not judged. A check of its own was calibrated -- the median over those
minutes against the same in the first hour like the last -- and costs
false fails for little: by `own_p50` it fails 6.6% pooled at 1.25x, 3.1%
at 1.3x and 0.8% at 1.4x, where at 1.4x it catches 39% of a +50% drift
of the server's own time even confined to those minutes; by the p50, 0.8%
at 1.3x for 23%. The criterion whole already fails a sound run 7.5% of
the time (below). What bounds such a drift: the operations due from each
kill until the loop is back on its schedule are the restart's, held to
its bound (7 s at the p99 under `--sync always`) whatever the hours did;
a compact's operations are the compacts half's, at 2.5x; the replica's
compactions' reads to their own bound; and the minutes after them are
steady, held by the tail at 2x -- a third of an hour 10 times slower
moves its worst 2 s far past twice the run's middle unless their tail
stays as it was, as the probe set it by hand.

**The criterion whole.** Each hour drawn whole -- its every figure's log
deviation from its run's mean, so that what moves together in an hour
moves together -- four at a time, exactly (16 to the fourth), the drift
and the replica against the first of them and the tail against the
median of the first three: a sound run fails 5.5% of the time (the drift
3.1%, the replica 0.4%, the steady tail 2.4%, the compacts 0.7%). The
host's checks only `p6d-salways-50` speaks to, and they are folded in as
independent at the bounds above: `LONGER` at 0.7%, `MORE` at 1.4% and
`FEWER` at 0.01%, the minutes left within the steady tail's. Every check
that can fail it counted, a sound run fails the criterion 7.5% of the
time; its spread by the run bootstrap is 8.0% at the median, 14.7% at the
90th percentile and 19.1% at the 95th. It catches 39%, 90% and 100% of
the drifts where both servers' own time drifts, or every latency does,
and 35%, 77% and 100% where the primary's alone does; the criterion as
first calibrated caught 31%, 81% and 99% of every latency drifting and 18%, 38%
and 87% of the primary's own time alone. Its 5.0% left out the host's
checks and the replica.

**Judged again** from copies of the results and the seconds, against
main's binary (b1e208d2's report, which neither changed), every run of
`soak.tsv`, with `--seconds` where the run kept them: three verdicts flip,
all this criterion's, as before the drift was the server's own.
`p6b-s250-80` fails it by its drift -- its own p50 3 096 us in the last
hour against 2 277 in minutes 61-120, 1.36x, its hours 6-7 a host
disturbance -- where main passed it; the run failed already, its kill of
minute 360 finding no compact writing. The sound runs' drift reads 0.93x,
0.89x, 1.22x and 1.06x by `own_p50` (`p6-s250-50`, `p6c-s250-80`,
`p6c-salways-50`, `p6d-salways-50`; 1.08x without its seconds, which set
3 and 4 minutes apart), and the replica's 0.99x, 0.99x, 1.15x and 1.02x.
`p6d-salways-50` passes it -- its steady p99 117 965 us against the median
of 65 798, 102 236 and 107 479, 1.15x; its median compact 137 363 us
against the median of 219 152, 392 167 and 291 504, 0.47x -- and with it
the run, with its seconds or without. They set apart 2, 3, 4, 2, 2, 3, 2
and 4 minutes by hour (22 of the 37 before: the faults' test keeps 18 of
the 65 host seconds judged, most a few faults above the median, and the
doings 12, in minutes 22, 233 and 346 of the replica's compactions), 4 in
the last hour against 3, 2 and 3, within both bounds (9 since `HOST_MORE`
is three). It kept no minute's histogram, so the hours over the minutes
left and the set-apart minutes' own p99 are not known: the rule decides
from the hours as they stand, and cannot say whether the last hour's calm
minutes or its stalls' length grew. `p6c-salways-50` passes it too, its
own p50 1.22x, its replica 1.15x, 1.57x steady (against the median of
77 070, 158 335 and 82 313 us) and 1.60x in compacts, its seconds holding
no disk columns; the run still fails on its 134 errors without its log.
Every other verdict of the 20 runs is main's.

The drift's and the replica's mutations each fail a test: the open loop's
p50 read for `own_p50`, the drift's or the replica's verdict left out of
the line's, both bounds removed or inverted, the replica's alone removed
or inverted, each threshold a step either way (1.2x, 1.3x), the replica
not judged passed, its p99 read for its p50 and a figure of nothing
counted (`a_slower_server_is_told_by_its_own_p50_not_the_loops`,
`the_replica_drifting_up_over_the_run_fails`); and those before:
the middle, the last or the tail's first hour for the reference, each
case not judged passed, the minutes set apart
kept or set apart where the hours stand as they are, their count said
where none was, and the seconds not read no longer judged as they stand.

**One checker.** `soak.rs` is the driver -- the mix, the schedule, the
kills, the minute's line and the report -- and decides no answer: whether
a read could have been answered so is `src/register.rs`'s alone, the rule
`--verify`'s `check` holds YCSB's cells to (above), moved into a module
both use. A register is a field of a record, the record's being there, a
session's, or a counter; a read over `[s, e]` may answer a write beside it,
one that could have been the last before it, or, where no certain write
ended before it, what the register held. And the register is atomic, not
merely regular: reads do not go back. Once a read answered `v`, a read
that began after it ended may answer another value only from a write that
can be ordered after the first read -- one that ended after it began, or
one never answered -- until a kill, which may take back what the first saw.
A kill is between two reads where the server may have died after the
first began and before the second ended: it dies somewhere in the kill's
window, from when `docker kill` was sent (it lands a moment later; a death
is held as a kill from its own time, the burst of closes its exit made
-- below) to when the server answered again. So a kill sent by the second read's end lets go of
a first read begun before the server was back -- one begun after the kill
was sent saw the process the kill then took, and with it a write the kill
may take; holding it to the kill's send alone failed a right server
whose hot key a read touched in that moment. So two reads during one write cannot answer the new value and then the
old, and after two overlapping writes -- the hot keys' everyday -- the reads
cannot flip between their values: the first that settles on one holds the
rest to it. The checker holds the reads in the order they ended, and keeps
a register's last reads (eight, back to the settling's cutoff: a check
that forgets only ever weakens). A read through the replica is held to the
registers alone, never to the primary's reads before it: it is sent after
the writes answered before it began and may lag the ones answered since.
The soak's mix needed three things YCSB's did not, each in the module with
its tests: a delete (a write of the record's absence), a row a `@ttl`
expired (a write of its absence over the span its time can fall in), and
a write that may not have landed -- one not answered, and one a kill may
have taken (below). Every such write is a value a read may answer, never
one that makes an earlier value impossible. Counters are the module's too:
an increment is not idempotent, so a read must answer at least the certain
increments that ended before it and at most every one begun by its end.
The table of histories in `register.rs`'s tests is run both ways the
module is used -- a cell at once, and settled a minute at a time behind
the reads -- each read alone and, for the atomic rule, each history whole.

**What a kill may take.** Under `--sync always` a write is answered after
its fsync: a `kill -9` takes nothing answered. Under `--sync 250` a write
is answered from the process's buffer, which reaches the kernel -- after
which a kill of the process takes nothing, the kernel surviving it -- at the
first of a write behind after a request once the buffer holds 64 KB (passed
over while a durability holds the disk), an append past the buffer's
bounds, or the syncer's next flush, which writes the buffer before its
fsync. The syncer sleeps 250 ms, then takes the lock, writes and fsyncs: a
write answered just after one flush's write waits out that sync's own time,
the interval, and the next one's lock and write. So it is in the kernel
within 250 ms and two syncs' own time: the window the power-cut rig holds a
cut to (`.github/power-cut/client.py`, 200 ms a sync with the guest's disk in
the host's memory, 650 ms), which also covers the second sync's fsync a kill
does not need. But the rig measured a sync's own time on a GitHub runner,
that disk in its memory, with no compact running; the soak kills
on Docker Desktop's disk, every third kill in a compact, and a slow fsync
keeps answered writes in the process longer. So the bound is a parameter,
`--loss-ms` (`LOSS_MS`), its present value the default, and the run
measures what it bounds: a read after a kill that answered `d` shows a
write gone where the write was answered before the read began, began after
every write of `d` it could have answered ended -- had it landed, the
register could not hold `d` -- and the server had not answered again since
the kill when it was answered (`Registers::gone`). Each such write is
counted once (`lost_writes`) with how long before its kill it was answered
(`lost_ms_max`, the minute's largest, in whole ms rounded up: a gap a
fraction of a ms past the bound, held in ns, reads past it, never as the
bound the report would say the run supports), as the rig's `WINDOW` line
names its first lost write; one past the bound is a mismatch, whose words say by how
much. And each kill's line says whether a compact was writing at it (its
side file, `<file>.beside`, left behind: `kill_compacting`) and whether the
primary's main thread -- its syncer -- was in an fsync then, and for how
long (`kill_sync_ms`): a container in the primary's process namespace
watches `/proc/1/task/1/syscall` every 5 ms from the announced second, and
the kill ends it with the namespace, its last look the thread's state at
the kill. The report prints the run's largest gap beside the bound, and
whether the run supports it or what it suggests (`notes`).

**A death is the server's own, timed by itself.** The eight-hour run of
2026-11-25 lost its primary at 00:56:47.1Z, OOM-killed (Docker's `oom`,
then `die` with exit 137) in the compact the schedule asked at minute
300, which the kill due then waited for (`fence`). The harness then
announced its kill, slept the announced second, sent `docker kill` --
"is not running" -- wrote "the server gone 0.1 s after the kill was
sent", and judged the writes a read after it showed gone from its own
kill: seven mismatches, "a write answered 1213-1269 ms before a kill is
gone, past the 650 ms a kill may take". Its kill was sent no less than a
second after the death -- the announcement came once the fence's compact
had failed on the closed connection, and the announced second after it --
so those writes were answered at most 269 ms before the death, inside the
bound; the gap was the harness's own wait, not writes held in the
process for more than a second, and the 20 minutes of mismatches after
it re-read the same lost writes. A server gone that the run did not kill
is now found as it happens, from Docker's events of the primary's
container -- one `docker events` process the run long, its `die` and
`oom` (`follow_events`), on which the minute's wait wakes, under a shell
that ends it once `ycsb` lets go of its input, a killed `ycsb` too
(`tied`): it writes only on an event, and outlived a killed run until
its next line found no reader. The shell is a process group of its own:
a Ctrl-C in a terminal signals the foreground group, which held `ycsb`,
the shell and `docker events` -- the shell died of it before it could
end the events, which, an asynchronous list's, ignore SIGINT and lived
on; out of the group the shell outlives `ycsb` and ends them -- and by the
container's state at each minute's end and at each kill, before its
announcement and again before `docker kill` is sent (`dead`): a kill
that finds its server dead is not sent, the death stands for it
(`kill_died`), and the server is started again at once, its file
verified, as after a kill (`died`, `restart`). Its line names it: how it
ended (`OOM-killed under --memory 512m (exit 137)`, a signal, or an exit
code, from `docker inspect`'s `OOMKilled` and `ExitCode`), its minute and
its time of day, how long before the kill due -- or after it, in the side
jobs that kill waited for -- what timed it, and its last look a second
(below): anonymous memory and dirty pages, and the life's most. Its time
is the burst of closes its exit made after its last answer
(`death_time`): the process's sockets close in its exit, before Docker
reaps it, and the soak holds 64 streams and its workers' connections
open, so a death closes them all within milliseconds, read on the clock
every write's answer is timed on, the last answer before it bounding it
from below (`death_answer_ms`). Three closes within 20 ms are a death's
(`BURST_CLOSES`, `BURST_SPAN`, ten times the widest spread of the dry
runs below), timed by the first of them; a close
alone -- a stream the server ended, a connection thread's panic, a
refused connect -- is one connection's, the next close of a living
server coming as another connection happens to end, not within the
span, and times nothing. One close timed a death before: a stream the
server ended, then a hang and an OOM kill seconds later, the death timed
at the stream's end and the writes answered from it excused. A life's
answers and closes count from its restart's answer (`Shared::back`):
before, a life that died before a worker answered was timed by the last
death's burst, and every failure since moved to `down`. Docker's own
times -- the `die` event, `FinishedAt` -- are the reap, after the
process's teardown, its sockets' close among it, and on the VM's clock,
which the harness reads through a probe's offset against its own clock
(`Shared::ns`, macOS's `CLOCK_UPTIME_RAW`, never slewed), held to its
round trip, `now()`'s millisecond and 500 ppm since (`clock_err`, NTP's
most) -- never through the wall clock at the run's start, as before:
this Mac's wall clock parted from the harness's by -43 ppm over three
minutes and +5.6 over two, some 60 ms by the 90th minute of a run, of
either sign. The probe kept is the minute's only where its error is the
smaller, or the two disagree past both errors -- the VM's clock stepped
(`Shared::clock`): the minute's probe waits behind whatever the server
is answering, and after a restart behind the loop's backlog its round
trip was seconds (minute 4 of the third round's dry run, its p99 3.4 s),
where the one before took a few ms. Docker's times stand in where no
burst was read, at the latest their reading allows and never before the
last answer: Docker's reap comes after the death, so a time so taken is
never before it, where taken as read it could be half the probe's round
trip early, excusing writes the server held longer than `--loss-ms`.
They are said beside the burst otherwise (`death_docker_ms`), and with
neither the minute's look before it is taken, or the last answer where
that came after it. On the harness's dry run of 2026-11-26 three deaths
sent from outside (`docker kill --signal KILL`, its call's start and end
taken on this host) -- one between minutes, one in the compact the kill
of minute 6 waited for, one in the compact the kill of minute 3 was to
land in -- were each timed inside the 0.23-0.24 s the call took, 9-10 ms
after the last answer before them, and Docker's `die` came 177-185 ms
after; on the review round's, of the same day (six minutes at 2 000 a
second, the host's load 15-30), one sent between minutes
was timed 36 ms into the 0.21 s the call took, 9 ms after the last
answer and no answer read after its close, Docker's `die` 161 ms after;
and on the third round's, through `run-soak.sh` (1 000 000 records,
`--memory 512m`, a peak of three minutes and six at half of it, 2 415 a
second), the planned kill of minute 3 was judged the kill's, its server
last read answering 88 ms after the send and its burst of closes 125 ms
after it, three within 2.1 ms, and a `docker kill` sent from outside in
minute 5 -- the call 1.9 s long -- a death timed by its burst 302 ms
into the call, three within 1.2 ms, 128 ms after its last answer,
Docker's `die` 1 553 ms after it; an attempt before it under `--memory
128m`, its primary OOM-killed by the peak's load, had its three within
0.1 ms, 18 ms after the last answer, Docker's `die` 151 ms after. A
server read answering more than 50 ms after a burst was
alive then: that burst is no death's, and is let go at the next close
(`CLOSE_SLOP`, `Shared::closed`). With the slop at a second, a close
that was no death's -- a client's refused connect, a subscription's, a
connection thread's panic -- with answers to 0.9 s after it and the
server then hung 30 s and OOM-killed, stood for the death, and the
writes answered 29 s before it were excused; 50 ms is five times the
gap the dry run measured, and too short a slop only moves the time to
the next burst, later -- stricter by an answer's few ms, never more
lenient. An answer read after the burst within the slop was written
before the death, which is then taken at that answer: never before the
last answer (`death_late_ms` how late it came). A connect that timed
out is no close (`a_close`): the server may be alive and slow. The death's
window in the checker is the death's time to the server answering
again, so a write a read then shows gone is judged from when the server
went, still held to `--loss-ms`; the failures it cut before it was found
are moved from the errors to `down` (`death_down`), and a compact or a
backup it cut is its (`compact_died`, `backup_died`), each the death's,
never a failure of its own -- told from a compact the kill cut by when
the kill was sent (`kill_sent`, stored before `docker kill`), not by the
restart's window, which the announcement opens a second before it: the
dry run's death in that second was counted as the kill's cut, and its
run held for `WAIT_MAX` on a compact no longer under way, until the wait
for the kill's compact looked at Docker's events too (`compact_wait`).
Docker sets a container's state as it reaps the process, after its
sockets close, so a death in the moment before the send -- an OOM kill
in the very compact the kill was to land in -- is still running to the
looks before it: `docker kill` then finds it not running, or kills
nothing. After Docker's wait the kill reads the server's end
(`gone_before`, `judge_kill`): the kernel's OOM kill (`OOMKilled`, set
from the same event as Docker's `oom`, and cleared at a start), or
`docker kill` finding it not running, make it a death; else it is
judged on the harness's own clock, the one the send is timed on: its
last answer more than the slop before the send and its exit's burst
after that answer and before the send make it a death, timed by itself,
the kill not counted (`kill_died`). A server read answering within the
slop of the send is the kill's -- a planned kill's last answers come up
to its landing, after the send -- and a burst after the send the kill's
own, a server that stopped answering before it hung, not dead. Only
where neither was read is Docker's `FinishedAt` taken, through the
probe's offset and before the send by more than its error. Read through
the wall clock at the run's start, as it was, a planned kill's end, 20
to 200 ms after its send, came before it once the clocks had parted by
more, and an answer read more than the slop after the send -- which was
to overrule it -- almost never came, the kill closing the sockets
within some 40 ms: an 8-hour run whose wall clock was 60 ms behind by
minute 90 would have failed "no server died" on its own kill, and a
drift the other way let a death just before the send pass as the kill. A side job
cut after `kill_sent` waits for that verdict (`kill_judged`, a death's
in `kill_death` first, `cut_by`, 200 s at the most) before it says whose
its cut was -- the death's at once, though it was timed before the
job's ask and is not among the deaths found since, which waited out the
200 s and counted the cut as the kill's. The report counts it as a failure of its own,
apart from the planned kills: "no server died, none OOM-killed" names
each death -- its minute, how it ended, the kill due, what timed it --
with the mismatches and the writes a read showed gone from its line to
the next restart's, each a loss past what `--sync` allows; the schedule's
line counts a kill the death stood for, a compact or backup it cut, with
it, and its restart's verify beside the kills'. Every restart verifies
the file, a death's as a kill's, so the verifies owed are the kills and
the deaths but those a kill found (`(kills + died) - kill_died`): a run
from before this, re-judged, whose deaths' restarts were verified alike,
now passes the count it failed when only the kills were owed -- and
still fails for the death itself.

**The mix**, over 32 connections and a lane of 128 for the reads through
the replica (above): 36% read and 37% update of YCSB's records
(A, its scrambled zipfian) and 4% read of them through the replica, sent
after the latest write answered (`Fennec-After`, the read's start taken
before the change it names is read: every write answered before the read
began is in it) -- the replica answers once it holds it, so its answer is
held to the registers as the primary's is; never across a restart, nor
after one until the replica says it is connected and holds the newest
change answered before the kill (`/_replication/status`; its reconnect
pauses up to 5 s, and the restarted primary first syncs what the killed
process left), those reads going to the primary meanwhile, and the time it
took on the line (`replica_back_ms`, bounded by `--replica-back-max`, 60
s); 2% increment of one of 1 000 counters (`set counters {n: n + 1}`) and
1% read of one; 3% insert of new keys and 3% delete of the oldest
inserted; 2% read of an inserted key; 4% insert into `sessions`, whose
`seen timestamp @ttl(60s)` expires them, and 2% read of them -- by id,
through a filter of 16 ids, and counted (`count`), each held to the
registers: a row is there until its time and gone from it in every read
("every read leaves them out at once"), within a second either way. The
server stamps `seen` and judges the expiry by its own clock, so the VM's
offset from this host cancels; a drift or a step of it within the ttl is
what the second allows for, and each minute a probe (`put clock {id: 1, t:
now()} returning *`) reads the server's clock against this host's
(`clock_off_ms`, `clock_rtt_ms`), marking a move past 200 ms more than the
probes' own round trips (`clock_step`), and against the harness's own,
which Docker's times of a death are read on (`Probe`); 2% `match` on a `@text` body, 2%
`near` on a `vector<16> @hnsw(cosine)` (ten rows), 2% update of a doc. Two
rows for one id, or a row not asked for, is a mismatch.

Beside it 64 subscriptions to `GET /usertable/changes`, a range of 64 keys
each, held to the writes in their range by the change each write was
answered as (`Fennec-Seq`): within a connection the changes rise strictly
from the seed's; each write in the range is in the first event at or past
its change -- a write that may not have landed aside -- and no key is in an
event without a write to it in the changes the event covers; a stream open
past a write in its range for 10 s without reporting it is silent. Each
event's rows are held to the registers over the span from the write that
took its change to when it was read. A deletion of a key outside the
range is passed over: a plain stream judges each id written since its
cursor by its filter alone, as the row stands, and tells one that does
not match as deleted whether or not it ever did (fennec-core's
`Database::changes_since`, "a deliberate looseness": a client deleting a
row it lacks does nothing), so every write outside a range reaches its
stream as one -- the dry run counted each as a key sent twice and a
mismatch, 23.5 million of both in two hours. A row put outside the range
is still a mismatch. A change is known by its number in the primary's
life (`in_life`), turned as a killed server, gone and its file verified,
is started again, each the life of the connection that brought it, read
as that connection was first answered (not at the connect: Docker's
forwarded port takes a connection before the server behind it is there
to answer) -- the connection a worker makes waiting for the server too,
whose life left as the one before counted 4 148 and 4 464 events a key
sent twice in two runs: a kill takes the writes answered from the
server's buffer, and the server started again gives their numbers to the
writes after it. Known by its number alone, an event from
before a kill was held from the start of the write that took its number
after it, and owed that write -- a read ending before it began, "holds no
value written to it", and 7 writes missing in the run that verified the
token. A reconnect -- the server killed --
may replay one thing, the seed: the whole range again, every record of it
there and as written. Each minute a sample of three `match` and three
`near` queries is held to a scan of the same rows: every doc read, `match`
as a filter (`order id`: every row holding a word of the query) against
the docs read holding one, its ranked page among them; `near ... exact`,
the server's own scan, against the ranking over the vectors read, to the
last digits of the f32 sums; and the `@hnsw` walk against `exact` by
recall@10, the run's mean held to 0.925 -- the lowest the site states
(`benchmarks-vector.html`, ef 40 over 1 000 000 x 128), a far harder set
than 20 000 x 16. A doc written while a sample ran is left out of it, from
before its request is sent: under `--sync always` it is visible from when
it lands, before its fsync and its answer.

**The schedule.** `compact usertable` every 20 minutes; every 120 from
minute 45 a backup -- five minutes after a compact, so that the looks its
memory is judged at fit before the server's own compaction (the primary's
memory, below) -- over the replication stream (`fennec backup` into an
archive, its directory made first: into a path that is none it writes a
database file of its own, which `fennec restore` takes for a sealed backup
and refuses without a key) -- in a container of its own, the span its
stream was open in kept, so that the minute's look says whether the
primary streamed its image through it (`backing_up`) -- restored (`fennec restore`), the restored file verified and then
served read-only beside the run, its change number held to the primary's
at the backup's start and 1 000 of the records written so far read from it
and held to the registers as reads over the backup's span (an empty or
stale archive verifies as well as a whole one): a backup counts only when
all of it holds (`backup_stale`, `backup_differs` where it does not); every
30 the server killed (`docker kill --signal KILL`), its file held to its
checksums (`fennec verify`) before it starts again. They queue one behind
another, so a backup due with a compact runs after it; a kill waits for the
queue but every 90 minutes, when it lands in a compact of its own:
announced, then the compact asked, and its side file seen written when
the kill is sent -- `<file>.beside` read through `/proc/1/root` as the
minute's look reads it, a byte or more and written in the last minute,
by a look made while the compact's request was out from its start to its
end (`kill_wait`, `Kit::beside_written`), a second after the announcement
at the soonest. Its request out was not enough: a compact rebuilds each
worn graph before it writes anything (`graphs_rebuilt`), and P6's run of
2026-11-27 at 80% sent its kill of minute 360 once the request had been
out a second -- minute 360 is the schedule's compact's too, and the
kill's compact was asked as that one ended, the docs graph just past its
rebuild's threshold (its 20 646 tombstones dropped in 3.7 s after the
restart) -- and the open after found no side file. The wait is the
announced span's, as the second after the announcement always was: a
death in it is found as one in the kill's announced second, its
operations the restart's. Bounded by `WAIT_MAX`; where no side file is
seen -- the compact ended first, or none was written within the bound --
the kill is sent without and its line says so (`kill_beside_ms` -1;
otherwise how long after its request was sent its side file was seen,
from the request out at the look that saw it -- the latest ask, the
compact asked again 2 s after each time the server's own turned it away
-- to that look's end, a look some 0.5 s of it).
fennec-server compacts
on its own besides (`--auto-compact`) -- at half the file dead: its live
records, 1.0-1.1 GB, never fit the room the cgroup leaves the page cache
(512 MiB less the server's own anonymous memory, 120-200 MB), so the
clause for a file outgrowing the cache (a third dead, `CompactPolicy::memory`)
leaves it to the dead bytes, as it means to, and the third dry run's
compacted at 2 072-2 087 MB each, in 110-322 s (the replica's 225-344 s)
where the file fitting took 3-6 s ([storage.md](storage.md#compaction-and-the-page-cache)):
the live records are copied in id order (`Store::write_live`), each read
where its last update left it, 139-180 thousand major faults a minute
through the peak's against 64-106 thousand before it -- and refuses a
second compact while one writes its file beside the database (`engine/maintenance.rs`): such a refusal is counted apart
(`compact_busy`), never failed -- the file was being compacted -- and the
compact a kill is to land in is asked again until it is taken; a kill must
cut one (`compact_killed` at least the kills in a compact), and find it
writing: its side file left at the kill (`kill_compacting` on the line
after each kill the schedule puts in a compact) -- a compact that ended
just before the kill leaves its request cut all the same. The server's
own compactions are read from its `fennec_auto_compactions_total`, the
minute's count on its line (`auto_compacts`, `r_auto_compacts` for the
replica), and whether one was writing at the minute's look from its side
file written in the last minute (`compacting`, `r_compacting`) -- never by
its being there: a kill leaves the side file of a compact it cut, which
the server started again leaves until its next compact makes it anew, and
the second dry run read the twelve minutes after its kill of minute 90 as
a compaction writing, none running, and judged no memory in them (the
same test says a kill found a compact writing, `kill_compacting`); the
replica's, for the reads through it, from its compaction thread as well
(above). After each restart the keys written in
the 10 s before the kill, or by a write not answered, are read back -- a
sweep that cannot connect or read is counted (`sweep_failed`), never
passed over -- and at the end every key, every counter and every session.

Every wait the run can block on is bounded and named: a docker call (two
minutes unless its own is longer), a kill's wait for the side job before
it and for its compact's side file to be seen written, a server's answer after its start
(`WAIT_MAX`, 540 s), and the end's wait for the side jobs still queued,
the same fence a kill's is -- with a line before each wait that could
outlast the guard with another, the end's two verifies among them -- under
the ten minutes the script's guard gives a
soak whose progress file (`--progress`) gained no line (`ENV_SILENT`):
the guard stops it as hung and the script marks the run
(`<sync>:<fraction>:hung`), which fails the report's dead-man. A soak that
failed a verify -- the file copied aside before the server opens it again,
`failed-m<minute>.fennec` -- or counted a mismatch keeps its volumes past
its end, their names printed and listed for the script's cleanup to leave
(`--kept`). Every name a run makes carries its process id, so that no run
removes another's.

**A minute's line**, `results/soak.tsv`, family `soak`, cell
`<sync>:<fraction>:m<minute>`, appended as the minute ends so that a run
cut short keeps what it measured, each line stamped with the harness's
start (`started`, so a run id used again is told apart: the report judges
the latest attempt) and the primary's `life` (its restarts before it):
`ops`, `ops_s` against `rate`, `idle_workers` (connections that ended no
operation in the minute), `lane_ops` (the replica lane's among them) and
`lane_dropped` (the reads the peak's lane dropped, more than a second
behind); `behind_s`, how far the open loop is behind its
schedule at the minute's end -- the pool's median connection's lag behind
the operation it waits for or works on, none where it is ahead
(`r_behind_s` the replica lane's), and the most of each read a second
(`behind_max_s`, `r_behind_max_s`); `steady_ops`
and their `p50`, `p99`, `p999` and `max` in microseconds, each timed from
when it was due, and `p99_hour`, the steady p99 of the 60 minutes to then,
each written only where there were steady operations: a minute every
connection spent behind its schedule has none, and its quantile written
as 0 read as the run's best minute -- the second dry run's every minute
from 28 to 120 -- and every other quantile on the line and the end line
likewise only where its operations were; `own_p50` and `own_p99`, every
operation's time from its send to its answer, and `replica_p50` and
`replica_p99`, the reads through the replica's alone: what the servers
answered in, the schedule's wait left out; apart from them `restart_ops`
and
`p99_restart`, the operations due from a kill's announcement -- a second
before it, or before a kill in a compact asks its compact -- until the
server answered again and, after it, until their connection was back on
its schedule -- at 80% the open loop's backlog drains for minutes, its waits
the restart's -- of a kill the loop met on its schedule, the reads through
the replica among them apart (`restart_replica_ops`,
`p99_restart_replica`), and
`restart_behind_ops` and `p99_restart_behind` those of a kill it met more
than a second behind (`kill_behind_s`, its lag as the kill was announced,
after the queue the kill waited for), which wait out the backlog first;
and `compact_ops`, `p99_compact` and `p99_compact_hour`,
those due while a compact ran and until back on schedule after it (the
report judges each compact by its line's `p99_compact`, the hour's said
no more); and
apart from all of them the reads through the replica waiting in a
compaction of its own and their workers' backlog (`r_compact_ops`,
`p99_r_compact`, `p99_r_compact_hour`, those due in a restart
`restart_r_compact_ops`; the reads through the replica among them as it
answered them, `r_compact_own_n`, `r_compact_own_p50`,
`r_compact_own_p99`; in the seconds one was open, `rc_seconds`, each
lane's most behind, `rc_behind_max_s` and `rc_r_behind_max_s`, and each
server's faults and least page cache, `rc_majflt`, `rc_file_min`,
`rc_r_majflt`, `rc_r_file_min`), with the compactions the watch on its
compaction thread saw end (`r_compacts_watched`, the longest in ms
`r_compact_ms`; one a restart met, with the restart's span,
`r_compact_kill_ms`), those whose end it did not see (`r_compacts_cut`),
those it lost while they were open (`r_compacts_lost`),
the windows the replica's counter did not move in (`r_compacts_false`),
those found open past their bound (`r_compacts_overlong`, the bound at
the look `r_compact_bound_ms`), those the counter judged across a reset,
on a stale base or on no read (`r_compacts_reset`, `r_compacts_stale`,
`r_compacts_unread`), whether one was open at the look and for how long
(`r_compact_open`, `r_compact_open_ms`) and whether it was watching then
(`r_watch`), and the most a worker held for one before its verdict
(`r_held_max`); the time of the schedule's compact that ended in the minute
(`compact_ms`);
`errors`, `refused` (writes refused by their status) and `down`;
`compact_504`, the reads through the replica a 504 answered in a compact
of the run's or within `COMPACT_HOLD` of its end, its change advancing,
and a compact's `compact_holds` and `compact_r_back_ms` once said ("A
compact's backlog on the replica", above), two of a minute's adding
their counts and keeping their worst, those after the last minute on
`:end` with the rest of `compact_504`; `r_compact_504`,
`r_compact_holds` and `r_compact_r_back_ms` the same of the replica's
own compactions ("A replica's own compaction's backlog"), and
`p_compact_504`, `p_compact_holds` and `p_compact_r_back_ms` of the
primary's own, with `p_compacts_overlong` and `p_compact_bound_ms` ("A
primary's own compaction's backlog"), `:end`'s `p_compacts_overlong` and
`r_compacts_overlong` those past their bound after the last minute's
look; `r504_held`, `r504_still`, `r504_outside`, `r504_late`,
`r504_back` and `r504_unknown`, the reads
through the replica a 504 answered by class, `:end`'s those counted
after the last minute's line ("Every 504 through the replica, by
class"); the disk
under Docker's VM
(`disk_n`, `disk_flush_ms`, `disk_flush_ms_max`, `disk_write_ms`,
`disk_write_ms_max`, `disk_mib_max`, "The disk apart from the servers");
`mismatches`, `lost_writes`, `lost_ms_max`, `backup_differs`; the streams'
`stream_missing`, `stream_twice`, `stream_order`, `stream_late`,
`stream_silent`, `events` and `streams` open; `file`, the database file's
length alone, read through `/proc/1/root` (never the image a compact
writes beside it), and `live`, `fennec_data_bytes`; `compactions` so far,
`auto_compacts`, `r_auto_compacts`, `compacting`, `r_compacting`;
`backing_up`, a backup's stream open at any moment of the primary's look;
`rss_anon`, `memory_bytes`, `seq` (`fennec_change_sequence`), `cg_anon`, `cg_file`, `cg_current`, `majflt`,
`threads`, `fds` and `connections` (`fennec_connections`) of the primary,
`r_rss_anon`, `r_memory_bytes`, `r_threads`, `r_fds`, `r_connections`,
`r_majflt` and `r_cg_file` of the replica; each server's looks a second
(`mem_n`, `anon_peak`, `dirty_peak`, `file_min`, `anon_peak_life`,
`dirty_peak_life`, the replica's `r_`-named alike);
`lag` (`/_replication/status`'s `behind`), `lag_s` (those writes at the
minute's write rate), `r_lag_ms_max` (the replica's own `lag_ms`, read a
second, at its most in the minute; -1 none read), `r_connected` and
`lag_catchup` (1 where a restart's catch-up was open at the minute's
start);
the sample's `match_n`,
`match_differs`, `near_n`, `exact_differs`, `recall_sum` and
`sample_skipped`; `host_free` and `vm_free`, the disk on each side; the
run's doings in the minute (`kill`, `kill_died`, `verify`,
`verify_failed`, `backup`, `restore`, `backup_failed`, `backup_stale`,
`backup_died`, `compact`, `compact_failed`, `compact_busy`,
`compact_killed`, `compact_died`, `restart_ms`, `swept`, `sweep_owed`,
`sweep_failed`) and a kill's parts, each timed apart -- docker's kill and
wait (`kill_ms`), the verify (`verify_ms`) and the server's own part,
`docker start` to answering (`start_ms`) -- with `kill_compacting`,
`kill_beside_ms` (a kill in a compact's, above), `kill_sync_ms` and
`replica_back_ms`; a restart's catch-up ("A restart's
catch-up" above) -- `catchup_on_ms` from the server answering again to
the loop on its schedule, `catchup_replica_ms` from there to the replica
holding the change answered then within half its wait of the primary (-1 past `--replica-back-max` from there
or `--catchup-max` from the server answering again), and, once every read
sent in it had its wait, `catchup_down` and `catchup_moved` -- two of a
minute's adding their counts and keeping their worst, those said after
the last minute on `:end`; `died`, `oom` and `r_died` (a server
gone that the run did not kill, the kernel's OOM kills of it), and a
death's own (`death_oom`, `death_exit`, `death_at_s`, `death_source` --
1 its burst of closes (an older run's first close), 2 Docker's `die`, 3 its `FinishedAt`, 4
the minute's look -- `death_kill_due_s`, `death_announced_ms` (found in
the kill's announced second), `death_answer_ms`, `death_late_ms` (an
answer read after the burst's first close, within `CLOSE_SLOP`), `death_docker_ms`,
`death_down`, `death_anon`, `death_dirty`, `death_sync_ms`); the clock's
`clock_off_ms`, `clock_rtt_ms` and `clock_step`; and what else used the
machine: `load1`, `load5`, `others_host` (this host's other processes, in
cores, by `ps` -- on macOS a decaying average of about the minute, every
process but the run's and Docker's, the three that took the most named on
the log's line for a minute they took a core or more) and `others_vm` (what the VM's CPUs did
beside the two servers' cgroups, from `/proc/stat` and their `cpu.stat`:
the run's own first -- Docker's forwarding of its connections to the
published ports, which Docker Desktop's `initd` does in the VM, the
kernel's vsock work, and the run's look, verify and backup containers --
about a core all through the third dry run, 2.6 times the server's own
CPU for the same `/_health` requests where measured beside one). `:start` says
the run's settings (`replica_threads`, `replication_buffer` and the VM's `cpus` among them) and the load before it (`load_before`), the peak's `:end` its `peak_ops_s` (the mean), `peak_slowest_ops_s` and `peak_slowest_at` (the slowest stretch and its first minute), `peak_auto_compacts`, `peak_lane_share` and `peak_lane_dropped`, `:end` closes a
finished run: totals (the mismatches of the last minutes' reads and events, held only at the end, said apart from the end's read's where the volumes are kept), `swept` against `keys`, the replica's `catchup_s`, the figures of a restart's catch-up said after the last minute's line (`catchup_down`, `catchup_replica_ms` and the rest),
`p99_restart` and `restart_ops`, `p99_restart_replica` and
`restart_replica_ops`, `p99_restart_behind` and
`restart_behind_ops`, `p99_r_compact` and `r_compact_ops`,
`p99_r_compact_own` and `r_compact_own_n`, `r_held_max`,
and `restart_ms_max` over the run, both files verified after
both stopped as a supervisor stops them, and `replica_differs`: the same
read of `usertable`, `counters` and `docs` in id order (`order id`: a page
in storage order would differ after either side compacted) on both once
the replica is at the primary's change, its pages' bytes digested
(`sessions` aside: time, not the position, decides its rows).

**The report**, `ycsb soak report soak.tsv [<run> [--log <its log>] [--seconds <its seconds>] [--504s <its 504s>]]`, judges a run by the
item's exit criterion and what holds it, a line each with the minutes that
broke it: 8 hours and an end line; the planned minutes run; every minute
with operations from every connection (the dead-man: a minute nothing was
answered in, a worker stuck, or a soak the guard stopped as hung); the last
hour's median minute's `own_p50` and its reads through the replica's
`replica_p50` at most 1.25 times the first hour's like it (`drift_judged`,
`DRIFT_X`, `REPLICA_X`, "The drift", above), and its steady p99 at most 2
times the median of the hours before it from
minute 61 that hold the same schedule -- the same kills, in a compact or
not, the same compacts and backups at the same minutes of the hour: lines
61-120, 181-240 and 301-360 of an 8-hour run, against 421-480
(`same_hours`, `STEADY_X`), so that neither a restart's backlog nor a
compact's tail weighs more in one than in the others, and no one hour's
pauses decide it; with fewer than three such hours the earliest holding
the kill in a compact too, at 1.25 times, as before (`same_hour`); each
apart from the minutes the host's disk stalled in where its seconds are
given (`--seconds`, "The hours like the last", [above](#the-soak)) -- and
its compacts' p99, the last hour's median compact at most 2.5 times the
median of those hours' (`compacts_judged`, `hour_compact`, `COMPACT_X`),
the replica's own compactions, on no schedule, out of both figures; a
two-hour run has no such hour and is not judged on it, and neither is an
hour with no operation on its schedule, which has no steady p99 (written
as 0, a last hour behind its schedule passed against any); the compacts'
half has nothing to judge where the hours' schedule asks no compact, a
reference hour holding fewer than two is left out of the median, and
where the last hour or every reference hour holds fewer than two it is
NOT JUDGED and fails.
A compact is a run of lines with compact operations, one of which counted
a compact ended (`compact_p99s`: one the server's own turned away wrote
nothing of the run's, and the compact a kill lands in has its operations
the restart's), its p99 its line's `p99_compact` -- its operations and
their backlog fall on the line after the minute it was asked in, each of
the 23 of P6's run of 2026-11-27 at 80% and the 21 of its run at 50% on
one line -- or the higher of two lines' where they spread, above which
none of their operations' p99 is. The half held the hour's p99 in
compacts to the same hour's until that run at 80% failed it at 3.62x,
1.75 s in minutes 61-120 against 6.34 s in the last hour, with no
compaction grown costlier: its compacts took 14.5-23.4 s throughout, its
live size flat, no graph phase run, and its hours' p99 in compacts were
8.4, 1.75, 2.6, 4.6, 9.1, 2.3, 4.6 and 6.3 s, no trend -- an hour's p99
over its three compacts or so is its worst compact's tail, the reference
hour was the run's quietest, and the last hour's came from one compact at
minute 440 while other processes took 1.6 cores of this host. An hour's
median compact moves with what most of its compacts do and never with
one: the last hour's 1.62 s against minutes 61-120's 1.69 s, 0.96x; its
run at 50%, 0.38 s against 0.38 s, 0.99x. #703 first held the last
hour's median compact to the median of every compact from minute 61 to
the last hour, and a review of it found that reference moved by the
host: that run's busy compacts of minutes 241-401 (2.2-9.3 s, other
processes at 0.5-1.2 cores) lifted it to 2.30 s, where the median of its
quiet ones (under 0.3 cores) is 1.85 s, so that every last-hour compact made 1.75 times
slower still passed at 1.23x and a drift of +50% from minute 61 to the
end at 1.17x. Against minutes 61-120's, the hour the steady half then
held the last to, a slowdown of the last hour's compacts by half failed at
1.44x, three quarters at 1.68x, the +50% drift at 1.35x and a doubling
over the run at 1.64x -- but a sound run's last hour failed one hour
against one 14 times of 48 at 1.25x ("The hours like the last", above).
Against the median of the hours like the last at 2.5 times, as the half
is now, that run passes at 0.75x, a slowdown three and a half times fails
at 2.62x, three times passes at 2.24x, and a doubling over the run passes
at 1.35x (`the_last_hours_compacts_are_held_to_the_same_hours`).
The review measured the other ways too: the last two hours against hours
2-3 fail that run at 2.69x, and a trend over every compact from minute 61
reads 2.08x on the same host's load. An hour holds some three compacts,
and the server's own compaction turns one away now and then (two of the
23 at 50%, minutes 180 and 360); with two, the hour's compact is their
mean (`hour_compact`, the median's middle two): the slower alone would
hold it by one tail, a busy host's, and the quicker alone would pass an
hour whose other compact is slow -- one five times as slow beside one at
the reference fails at 3.00x, one 3.8 times as slow passes at 2.40x. One
compact is one tail, and a reference hour with one or none is left out of
the median; a last hour so, or every reference hour, is not judged, and
the half then fails, as the other criteria do on too few looks. The compacts in
minutes another process took a core or more of this host in are named on
the line and judged as they are, in every hour: a busy host slows the
compacts it is in, so a busy last hour can fail a run and a busy
reference hour can lift the bar -- with three compacts in an hour one of
them decides nothing, and the line names them for a reader to weigh. The
reference hour of P6's run at 50% held two (minutes 61 and 81, at 1.01
and 1.03 cores), its median the quiet one's of minute 101, 0.38 s. The file at most 2.2 times the live bytes every minute; the primary's
memory, killed every 30 minutes so that a leak starts again with each
life: over every pair of a life's quiet looks from its fifth line, all
lives pooled, the median of each pair's lesser rise -- of its `rss_anon`
beyond what the server holds by its own account and of its `rss_anon`
less the feed, a share of the life's `rss_anon` an hour -- under -10%, or
the same of what is beyond alone under +3%, and each life's own median of
it under +50% where the life has 19 quiet looks, twelve lives of ten
quiet looks judged at least and a pass
whose `rss_anon` less the feed followed its engine's own rise by a share
outside 0.65-1.00 NOT JUDGED (`life_slopes`, "The primary's lives pooled",
below) -- what it holds being its engine's
tables and indexes (`memory_bytes`) and its replication feed
(`feed_held`): the records appended since the open, up to
`--replication-buffer`, and the feed's index of them (three `u64`s a
record in vectors grown by doubling, 48 bytes at most, the records counted
by `seq`), a minute's appends its file's growth and a compacted minute the
life's median, the life the records were loaded in full from its first
line -- and the replica's, never killed: the lesser of two rises from the
median of its settled quiet looks in lines 61-120 to the median of the
last hour's, beyond its engine's own (`r_memory_bytes`) and of its
`r_rss_anon`, under 3% of its `r_rss_anon` in lines 61-120, and the
lesser of the two Theil-Sen slopes over the ten-minute medians of those
looks from line 121 on, under 1% of it an hour, and the lesser rise to
the median of its last 30 minutes under the same 3% (`replica_memory`,
"The replica's step", below), a run without an hour from line 61 before
its last NOT JUDGED, a leg short of looks only where no other fails --
each line saying beside it, not
judged, the most its looks a second found: the most anonymous memory and
dirty pages and the minute whose two came nearest `--memory` (`peaks`;
the criterion holds growth, and a server the limit killed fails its own
line) -- a quiet look
being none in a minute a compact ran or was writing at the look
(`begin_beside` clones each store), so that one look in a compaction never
decides, and a settled one none of the five after one of the replica's
compactions (`REPLICA_SETTLE`): the allocator keeps the heap the
compaction let go of while the engine grows back into it. Nor is a look of
the primary's while a backup streamed its image (`backing_up`) one, as a
compaction's is not: the server holds a pinned image of its file for the
stream (`PinnedImage`, `engine/pinned.rs`) -- the usertable's id index,
some 12 MB, the frames' index, the docs graph and up to 8 MB of the open
segment, none of it in `memory_bytes` -- and lets it go as the stream
ends. P6's run of 2026-11-27 at 80% failed this criterion on lives 1, 5,
9 and 13, the most +19.3%, exactly those a backup was asked in (minutes
50, 170, 290 and 410): beyond what the server holds its memory stood 24-30
MB higher in the three minutes each backup streamed (its connections 98 to
99), back the minute it ended, and the server's own compaction a look
after the stream ended the stretch, so that three of its last five
quiet looks were the backup's -- its run at 50% had the backup's one look
in a stretch's middle, +4.2%. Lines from before the stream was said
(`backing_up`) take a backup's looks from the schedule and the server's
connections: from the line after the minute it was asked in to the line
that counted it, those whose server had more connections than the run's
median -- the stream's own, 99 against 98 in both of P6's runs, at
exactly the looks a later line would have named; the line that counted it,
its restore's and its verify's are past the stream, the connections and
the memory back where they stood. #703 first left the whole of that span
out, the line that counted it among it, and lost two lives their tenth
quiet look. So judged again, that run's lives pass, the most +0.3%, all
16 judged; its run at 50% passes as it did, +4.2%. Neither the stretch
nor the life is cut at a backup, and what one leaves behind is judged
backup by backup (`a_backups_looks_are_left_out_of_the_primarys_memory_and_each_backup_is_judged`):
the median of the five quiet looks after its stream in its life, a
compaction between them or not, against the median of the five before
it, under 5% of its `rss_anon` at the five before. A review found the
stretches alone blind to it: in each of the 80% run's four backups the
server's own compaction came two or three looks after the stream
(minutes 55-56, 175-176, 296 and 416), so that a stretch held at most one
look after a backup, and 60 MB kept from each stream's end to its life's
end passed at +0.3%, said only as a step of +61.4 MB across a
compaction; the same 28 MB at 50%, its stretches going on, failed at
+22.8%. Judged backup by backup, all four fail at 80%, the most +46.9%,
and 28 MB fails all four at 80% (the most +22.8%) and at 50% (+19.2%).
Every backup the run counted is judged (`counted_backups`): the k-th
counted is the k-th the schedule asked, its stream the looks that saw one
from its ask to the line that counted it, and one no look saw stream --
streamed, restored and verified between two looks -- is judged from the
minute it was asked, an empty stream there: the five quiet looks before
it at or before that minute, the five after it from the next on. #703
first judged only the streams its looks saw: the fourth dry run of
2026-11-24 asked its one backup at minute 50 and counted it on line 51,
every look at 98 connections, and failed as NOT JUDGED for it, its lives
passing at +1.4%; judged from minute 50 it passes, its backup at +1.7%,
and 8 MB kept from line 51 to the life's end fails it at +7.0%. With one
of the 80% run's four streams hidden by a review (minutes 291-293 at 98
connections, the memory beyond what was held that of minute 290), the
line said 3 of 3 backups judged; it judges 4 of 4 counted, naming the one
judged from the minute it was asked, and 28 MB kept from minute 291 to
the life's end fails it at +15.7%. The line names each backup by the minute it was asked; with
no start line, by the line that counted it, and one no look saw stream is
then placed by nothing and not judged. A backup with fewer than five
quiet looks before or after it in its life is said and not judged, and a
run none of whose counted backups could be fails as NOT JUDGED, as the
other criteria do on too few looks: the third dry run of 2026-11-24
does, its compact of minute 40 counting operations on every line to the
kill of minute 60 (its p99 41 s at minute 50), so that no look after its
backup of minute 50 in that life is quiet -- no minute to ask it at and
no count of looks fits it. The looks after a backup are why it is asked
at minute 45 (`BACKUP_AT`, `--backup-at`). At 50, as P6's runs had it,
the 80% run's server compacted on its own some fifteen minutes after
each of the run's compacts -- minutes 55-56, 175-176, 296 and 416 -- and the
kill of minute 60 ended the life: the backups asked at 50 and 170 had
exactly five quiet looks after their streams (54 and 57-60, 174 and
177-180), the other two six, and a compaction a look longer would have
left a backup unjudged. Asked at 45 on that run's lines, its stream three
looks and counted on the fourth as each of its four was, every backup of
the eight hours has nine quiet looks before it in its life and ten or
eleven after, the five it is judged at all before the server's own
compaction; at 50%, which compacted only on the schedule, ten before and
fourteen after (fifteen and nine at 50). Nothing else of the schedule
falls from four minutes before a backup to fourteen after it -- the
compacts five minutes before and fifteen after, the kills fifteen either
side, one in a compact at 270 among them
(`the_schedule_queues_a_backup_beside_a_compact_and_owes_its_counts`) --
its restore and verify are counted with it, on the line after its
stream, and the hour the last is held to is still lines 61-120. Judging
a backup at fewer looks after it was the other way, and five a side are
what keep one look from deciding (below). The check reaches
across compactions, and a compaction steps the memory beyond what the
server holds: the heap its engine let go of that the allocator kept,
1-10 MB from the five quiet looks before one to the five after in both
runs where the engine's own fell 11-27 MB at it, and 14 MB in the second
dry run's (above). The 80% run's life 6 stood 9.7 MB higher beyond what
it held in the five quiet looks after the server's own compaction of
minute 195 than in the five before, the engine's own 14.5 MB lower and
its anonymous memory 7.9 MB lower. A compaction's step comes with the
engine's own falling under it and the anonymous memory not rising -- it
fell 6-22 MB at those compactions; what a backup leaves behind raises
both. So
a backup is held to the lesser of the two rises -- beyond what the server
holds, and of its anonymous memory less the feed, which the engine's own
growing raises and a compaction's step does not. Each alone fails what
the other lets through
(`a_backup_is_held_to_the_lesser_rise_of_what_is_beyond_and_of_its_anonymous_memory`):
held to its anonymous memory alone, the engine's own growing 8 MB across
a backup and the anonymous memory with it fails at +8.0%, and P6's run at
50% at +8.7%; held to what is beyond alone, a compaction after a backup
letting go of 8 MB of the engine's own fails at +8.0%. P6's backups read at
+1.7% at the most at 80% (beyond what the server holds alone, +2.0 to
+3.2%) and -1.6% at 50%. Taken at each other look of the two runs as
though a backup had streamed there, beyond what the server holds alone
rose 5% or more at 7 of 228 looks at 80% and 16 of 252 at 50%, the
lesser of the two at 2 and 4 -- that step of life 6 at minutes 199-200,
and at 50% life 14's rise of some 7 MB through minutes 433-436, its
anonymous memory with it, which its stretch held to +4.2% from its first
five looks to its last five: five looks a side move more than a stretch
does, and a backup beside such a minute would fail the run. What the
lesser gives up is a leak beside a compaction whose freed heap the
allocator handed back: the anonymous memory's rise falls short of the
leak by what was handed back -- 6-22 MB at those compactions, the
anonymous memory less the feed +2.3 to -4.8 MB over the 80% run's
backups, the rise beyond what it holds +2.7 to +4.3 MB -- and a leak
that much over 5% passes there, the review's 28 MB still failing at
+16.5% at the least. Judged at the single look after a backup instead, against the three
before it, the 80% run's life 9 failed at +6.9%: its look of minute 295
came in the first seconds of the server's own compaction of 35 s, before
its side file was seen, and one look decided -- what the medians of five
are there to prevent. The line says how many looks it left out, and
which, how many of the backups it counted it judged and the most one
rose, and names those at 5% or more, those judged from the minute they
were asked alone and those not judged.
The replica's are not left out: the backup reads the primary. The
replica's memory was first judged in fives against its first five
settled looks from minute 60, and its third dry run of 2026-11-24 failed
at +6.6% of 118 MB on five looks read across one of its compactions
(minutes 104-107 and 114-116), its engine's own figure moving 10-15 MB
from one minute to the next: whence `REPLICA_SETTLE`, and the hours'
medians of "The replica's step" (below).
Judged on `rss_anon` alone, the dry run of 2026-11-22 failed
every life of the primary, the most +75.9%: the feed starts empty at each
open and fills to its 64 MiB at the file's append rate, 3 MB a minute at
80% of the peak (over 20 minutes of a 30-minute life, longer at 50%), its
index some 6% more; with the replica never connected it filled all the
same. Beyond the feed's bytes and the engine's own, the memory was flat
within a megabyte in each life once the feed was full (lives 1-3 at 16.5,
18 and 24 MB, the last a step of 6.7 MB at the compact of minute 100),
growing before that some 0.25 MB a minute with the feed, its index not
counted then (no `seq` on the dry run's lines). A compaction drops what
the engine held of the old file and builds it again, and the heap it let
go of is the allocator's to keep or hand back: the second dry run of
2026-11-23, judged across them, failed one life at +9.4%, its memory
beyond what was held flat at 12-16 MB through minutes 65-80, 26 MB after
the compaction of minutes 81-86 -- the engine's own down from some 60 MB
to 40-48 at it -- and flat again; the other lives' compactions moved it
5 MB at most, and the replica's, never killed, settled at 70-78 MB beyond
its engine's through four compactions of its own. So the primary's
lives were judged between compactions, and are now pooled ("The
primary's lives pooled", below), the largest step across a compaction
said beside the verdict; a run with fewer than twelve lives of ten quiet
looks from their fifth line -- a dry run's four, or the server's own
compactions taking most minutes, which depends on the data and the memory
-- fails the line as "NOT JUDGED, too few lives", each life's quiet and
settled looks and those the server's own compactions took beside it,
never as a leak; threads and descriptors less the
connections open within 2 of their run's median, for both, and the
primary's within 2 from the median of a life's first five looks to its last
five -- a leak of a few a life never leaves a run-wide band -- but a look
over the band by no more than the VM's CPUs less one whose next look,
quiet or in a compaction, is back within its own, said apart: a task the engine cuts in shares runs them on
a thread a CPU but the one that asked, joined before it returns
(`vector::spread` under `std::thread::scope`, `fennec_core::threads`), and
the second dry run failed the primary on one look, minute 17, 7 more on
the VM's 8 CPUs, back the next minute and 0 within each life. The median
is the quiet looks' alone (`quiet_look`, the memory's), and a look in a
compaction, the server's own or the run's, is held to the band and what a
compaction holds while it writes, let go of as it ends: 3 descriptors
(`COMPACTION_FDS`) -- its side file (`<file>.beside`), past the page
cache's room its scratch file (`<file>.sorting`, unlinked and open while
it deals), and on Linux below the step's ceiling the copy of the file's
descriptor a step's fdatasync syncs on a thread of its own, closed once
the thread is joined (`fs::Steps`, since #698), one file's steps at a
time -- and 1 thread, that step's (`COMPACTION_THREADS`). Within a life,
a look in a compaction counts that much less in the last five's median
and as it is in the first five's, the least the life can have grown, and
the other way round for a fall. #700 first left those looks out, and a
review's synthetic runs passed: the replica compacting at every look from
minute 120, a descriptor more a compaction (27 to 87 by the end), judged
on its 119 quiet looks, and with one quiet look in the run on that one;
the primary compacting at all but five looks a half hour, 29 descriptors
more by each life's end, its lives left out and the line saying 0 within
a life. So a server with fewer than ten quiet looks, or fewer than half
its looks, is not judged, nor are the primary's lives where none has ten
settled looks, the line saying how many were: it fails as "NOT JUDGED,
too few looks" where nothing else failed it. P6's run of 2026-11-26 at
50% failed the replica on four looks, minutes 21, 103, 142 and 394, each
in a compaction of its own and 3 descriptors over its median of 9 (those
three at once), 9 again at the next look, and the 80% phase did not run
for it; its lines judged again by the report (`ycsb soak report`) pass
every criterion, the replica's descriptors 9 to 10 at its 457 quiet looks
and 9 to 12 at the 23 in its compactions, all 16 of the primary's lives
judged. A descriptor or a thread a compaction leaves open is at the next
quiet look, and a few a life at the life's last five, against its first
five, past 2; no error -- a
status other than a 2xx is one wherever it falls, and so is a connection
error or a 503 saying when to come back outside a restart's window, which
within one is `down`, and so is one a death cut before it was found,
said (`death_down`), and a read through the replica a 504 answered in a
restart's catch-up while the replica's change advanced (`catchup_down`,
the end line's among them), or in a compact of the run's or within 10 s
of its end while it advanced (`compact_504`), or in the replica's own
compaction or within 10 s of its end while it advanced, its counter
counting it (`r_compact_504`), or so in the primary's own, within its
bound (`p_compact_504`), said; the replica within
its wait again 10 s after the end of each compact of the run's that held
its reads past their wait (`compact_r_back_ms`, -1 not; from the log, the
next line clean), on a line of its own, after each of its own
compactions that did (`r_compact_r_back_ms`), on another, and after each
of the primary's own that did (`p_compact_r_back_ms`), on a third; no mismatch
(and the minutes the VM's clock stepped
said beside it); every stream held and all 64 open each minute; the
replica connected each minute and within 5 s of the primary, but at a
look in a restart's catch-up open at the minute's start, which the
catch-up's bounds judge (`lag_catchup`), its first
follow within 1 800 s, back after each restart within `--replica-back-max`
and holding the change answered as the loop came back on its schedule,
within half its wait of the primary,
within it of that and within `--catchup-max` of the server answering
again (`catchup_replica_ms`, the end line's too), caught up at the end within 300
s, and holding the primary's rows; every
restart within `--restart-max` (120 s) and the restarts' operations' p99
within the longest restart they were due in and two seconds at the
primary, and through the replica within the longest time from a kill to
their first chance -- its restart, then the longer of `replica_back_ms`
and the grace -- and two seconds (a line from before the two were apart
holds both in `p99_restart`, held to the primary's), over the kills the
loop met on its schedule (`kill_behind_s` a second at most), a kill none
of whose operations is among them -- met behind, or every one the
replica's compaction's, said with their count -- setting no bound: at one met behind
it, every operation due waits out the backlog first, which the open
loop's own line judges, and its p99 is said apart (`p99_restart_behind`);
a run whose every kill met the loop behind is "NOT JUDGED" and fails, and
so does one with a kill met on its schedule and no operation due in it
(`restart_ops` 0).
Held to the backlog at the look before a kill, the third dry run's bound
was 119.4 s against a p99 of 145.0 s: its kill of minute 60 waited five
minutes for the schedule's compact, and the loop, 114 s behind at that
look, was 166 s behind at the kill; the kills and verifies
the schedule owes for the run's length (`(minutes - 1) / 30`), its
compacts (one the server's own turned away counting), the kills that cut
a compact and found it writing (`kill_compacting`; one whose side file
was never seen before it, `kill_beside_ms` -1, said so), backups whose
restored records held and restores -- a kill
that found its server dead, a compact or a backup a death cut, counted
with the death, and each death's restart verified beside the kills'; every verify,
backup and restore clean; match and near as a scan; every key read back,
after each restart and at the end; no server died and none was
OOM-killed, each death named -- its minute, how it ended, how long before
the kill due, what timed it -- with the mismatches and the writes a read
showed gone from its line to the next restart's, a failure of its own
apart from the planned kills (above); the reads the replica's own compactions held, and their
workers' backlog, within the longest compaction the watch saw end -- with
the restart's span where a kill's restart met it (`r_compact_kill_ms`) --
or the one open at the last look so far where the watch was looking then,
and two seconds (`p99_r_compact`; none, nothing judged), said beside it
what the replica answered those reads in from their send
(`p99_r_compact_own`), each lane's most behind its schedule and the
replica's faults and least page cache in their seconds; the replica's
compactions as its counter counted them, seen to end at its compaction
thread, but for one open at the last look the watch was looking at -- a
run whose watch never looked fails as not watched, and so does one with a
window the watch lost while open (`r_compacts_lost`) or open at the last
look with the watch gone; no window of the
replica's open past what a compaction of its file plausibly takes
(`r_compacts_overlong`, `r_compact_bound_ms`), nor of the primary's own
past what one of the primary's file does (`p_compacts_overlong`,
`p_compact_bound_ms`, the end line's too; a run's lines from before it
was counted judged again from its primary's log, or NOT JUDGED, a
failure); and the open
loop back on its schedule (`behind_s` a second
at most) at some look of every stretch as long as the kill interval, the
replica lane's too where the run had one (`r_behind_s`: its 4% on a
schedule of its own, which a replica that never keeps up with leaves
behind with the pool on time) -- a
compact's or a restart's backlog drains, at 80% of the peak a kill's in
four times as long as the server was gone, and a loop behind for longer was asked for more than
the server answers, from which on every latency the run writes is its
queue's: the second dry run fell behind at minute 13 and never caught up,
1 656 s behind at its end, from minute 28 every operation a restart's or
a compact's backlog and its p99 of the operations due in a restart
1 640.7 s. A disk short of `--disk-floor` (3 GB) on either side ends the
run as the environment's: the report says so and judges nothing of it
(exit 2), never a pass and never the server's failure. Below the verdicts
it says what the run measured of what was set without one: each kill's
state (a compact writing, an fsync in flight); `--loss-ms` beside the
largest gap of a write a read showed gone, and whether the run supports it
or suggests another; `--restart-max` beside the longest restart and its
parts -- the server's own at the median and at most -- and whether twice
the longest fits it or what twice the longest is; the replica's own
compactions by its counter and as the watch on its compaction thread saw
them, the minutes it did not, and the operations they held; the clock's
offset and
steps; the disk under Docker's VM and this host's free disk ("The disk
apart from the servers"); and the load before the run and the minutes another process took a
core or more on this host, and what the VM did beside the two servers at
the median -- the run's own forwarding and containers -- and the minutes it
did a core more than that: the third dry run named 77 minutes of the VM's
"other processes" at a core or more, the run's own forwarding about a core
every minute. It exits 1 unless every line
passed. Each criterion has a synthetic run of lines that passes it and one
that breaks it alone, and each finding of the reviews a run that breaks it
or a right server's run it passes
(`the_report_passes_a_good_run_and_fails_each_criterion_alone`).

**The replica's step.** P6's run of 2026-11-30 at 50% (p6e-salways-50)
failed the replica's memory at +12.4% of 119 MB, judged then from the
median of its first five settled quiet looks from minute 60 to the median
of every five in a row after between two of its compactions, against 5%.
Every replica of P6's seven runs steps once, +13 to +25 MB beyond its
engine's, at the first compaction or replacement of its file where its
engine's own falls 10-17 MB and the allocator keeps the heap -- that
heap's high-water mark, which later compactions reuse -- and is flat
after it; its anonymous memory does not step with it (-1.9 MB at p6e's,
the +3 to +8 MB at the minute-30 steps hour 1's loading). Six came at
minutes 29-61, before or at that base; p6e's came at minute 91, at the
primary's kill, the replica's file from 1 524 to 1 069 MB and its
engine's own from 59.6 to 32.6 MB with neither `r_compacting` nor
`r_auto_compacts` set, so the base passed or failed a run on the step's
timing: drawn again by hour blocks (below) it failed 17-28% of sound
runs. The replica is now held to the lesser of two rises from the median
of its settled quiet looks in lines 61-120 -- #708's reference hour, the
replica fed by then -- to the median of the last hour's: of what is beyond
its engine's own and of its `r_rss_anon`, as #703 holds a backup of the
primary's. The step raises the first and not the second, the engine's own
growth the second and not the first, and a leak both. A step or a look
a minute late moves an hour's median by a rank of some 47, so #705's
credit is not taken: applied, it moved the rise 0.3 points at most and
the slope 0.04 MB an hour, and no verdict. Beside it, growth that goes on
is held by the lesser of the two Theil-Sen slopes over the ten-minute
medians of those looks from line 121 on (three looks a bin, six bins at
least), which a step in the first 29% of its window does not move:
`REPLICA_RISE` 3% of the anonymous memory in lines 61-120, `REPLICA_SLOPE`
1% of it an hour (`replica_memory`,
`the_replicas_memory_is_its_lesser_rise_from_lines_61_120_and_its_slope_after`).
Neither sees a leak that starts in the last half hour: the last hour's
median is the look of its 30th minute, minute 450 of an 8-hour run, and
the Theil-Sen slope leaves out its last 29% of bins as its first, so a
review's leak of 60 MB an hour from minute 450 passed at +1.2%, of 120 MB
from 455 at +0.0%, and from 440 it took some 15 MB an hour to fail. So
the median of the last 30 minutes' settled quiet looks (`REPLICA_TAIL`)
is held to the same lesser rise against lines 61-120 and the same 3%. On
the seven runs it reads -2.9% to +0.5%, and every half hour from line
121 taken as the last -6.2% to +0.9%.
A pseudo-run is one real run's lines 61-120, its warm-up as it came, and
six plateau hours drawn with replacement -- from every run (pooled) or
from that run's own -- laid on that run's plateau, the six 8-hour runs
and p6e-salways-80's complete hours 2-4 giving 7 warm-ups and 38 plateau
hours; a leak of r MB an hour is added from minute 61 to both figures,
1 000-2 000 draws each (pooled / same run):

| rule | sound runs failed | 1 MB/h caught | 2 MB/h | 5, 10 MB/h | a late step, p6e's / p6c-s250-80's |
|---|---|---|---|---|---|
| then: fives against minutes 60-64, 5% | 27.6 / 16.6% | 89 / 97% | 100% | 100% | any after the base |
| beyond alone, lines 61-120 to the last hour, 5% | 0.5 / 0.0% | 32 / 33% | 100% | 100% | 100 / 100% |
| the lesser rise, 5% | 0.0 / 0.0% | 12 / 7% | 98 / 94% | 100% | 0.0 / 2.2% |
| the lesser rise, 4% | 0.0 / 0.0% | 39 / 44% | 99.7 / 97.6% | 100% | 0.6 / 3.1% |
| the lesser rise, 3% | 0.2 / 0.0% | 63 / 69% | 100% | 100% | 1.2 / 7.3% |
| the lesser rise 3% or the lesser slope 1% an hour | 0.2-0.6 / 0.0% | 64-66 / 69-70% | 100% | 100% | 1.4 / 9.2% |
| the same, or the last 30 minutes' lesser rise 3% | 0.4 / 0.0% | 74 / 74% | 100% | 100% | |

The last row's draws are p6e-salways-80's complete eight hours with the
six, 1 000 a scheme; the last 30 minutes' leg fails no draw the rise or
the slope did not, and a late step's anonymous +1.6 MB is under its
bound. A leak that starts late, caught before the leg and with it
(pooled / same run):

| a leak from minute | 5 MB/h | 10 MB/h | 20 MB/h | 40 MB/h | 60 MB/h | 120 MB/h |
|---|---|---|---|---|---|---|
| 420 | 2 to 33 / 29% | 55 to 85 / 90% | 99 to 100% | 100% | 100% | 100% |
| 440 | 1 to 3 / 0% | 2 to 37 / 38% | 24 to 90 / 94% | 79 to 100% | 96 to 100% | 100% |
| 450 | 1 to 2 / 0% | 1 to 4 / 0% | 2 to 50 / 51% | 9 to 92 / 94% | 23 to 100 / 96% | 38 to 100% |
| 460 | 1 / 0% | 1 to 2 / 0% | 1 to 4 / 0% | 2 to 16 / 18% | 2 to 38 / 45% | 2 to 67 / 62% |

The median of the last 30 minutes is their middle settled quiet look's;
P6's runs held 17-24 there, so a leak that starts in a run's last 15-20
minutes -- from minute 461-466 of 480 -- is seen by no leg at any rate,
6 000 MB an hour among them; half the runs are caught at some 7 MB an hour from minute 420, 13 MB from
440, 20 MB from 450 and 80 MB from 460. A bound of 2% would catch more --
5 MB an hour from 420 53-60% of the time -- at 1.3% of pooled draws
failed. A leg short of its looks -- the last 30 minutes holding under
ten settled quiet looks behind a compaction of the replica's own, the
last hour the same, or fewer than six bins -- is NOT JUDGED only where
no other leg fails: a leak that lifts the last hour is no less one for a
compaction in the last half hour, and the legs that have their looks are
judged first. Each bound is reached unless the figure is under it, so
that a NaN fails it.

The rule takes the last row: 0.5 MB an hour is caught 5-7% of the time,
1 MB 65-70%, 1.5 MB 97-98%, 2 MB and more always; with the slope a leak
of 2 MB an hour from minute 240 is caught 93% of the time, by the rise
alone 79%. Over the 126 ordered pairs of real hours 2-8 of the six runs,
taken as reference and last, the lesser rise is +0.8% at the most, where
what is beyond alone reaches 3% at 6 of the 36 pairs of lines 61-120 and a
later hour, all p6e's. A late step is the
open risk: moved to minutes 180-400, a step whose anonymous memory rises
with it, as p6c-s250-80's (+12.9 MB beyond, +1.6 anonymous), fails 9.2%
of runs at the worst of four places; none of the seven runs stepped after
minute 91, so at the 95% bound of none in seven (some 35%) that is 3.2%
of runs at worst, about 1% at Laplace's one in nine. The lesser gives up
a leak by however much the engine's own count falls between the two
hours where that fall is heap the allocator handed back (8 MB in p6e's,
hour 2 to hour 8), as a leak first served from kept heap does not raise
the anonymous memory; from hour 3 on the engine's own holds at 40-50 MB
in every run. Out of reach: a leak under about 1 MB an hour -- seven
hours of it are 7 MB against hours whose medians move some ±1 MB beyond
the engine's and ±2-3 MB anonymous -- though 1 MB an hour, a third of
the time missed, is 24 MB a day (19% of the plateau) and 168 MB a week.
What the replica covers is the code the two servers share: the engine's
structures and every index's writes through `apply` at the primary's
write rate, the append and its own compactions, and the HTTP read path,
so a leak a write in shared engine code shows at 1-1.5 MB an hour (some
0.3-0.5 B a write at 50%), a leak a read at the 1/11 of the primary's
reads that go through it. Not done here: settling the looks after a
replacement of the replica's file no flag marks (`r_file` 15% smaller),
which moves the rise 0.4 points at most and no verdict, and costs some
runs 10-20% of their looks. A dry run's 120 lines have no hour from line
61 before their last, and are NOT JUDGED, as their p99 is not. Judged
again from the results, every 8-hour run passes, p6e-salways-50 at -1.5%
(what is beyond alone +3.9%) and +0.01% an hour, the seven at -2.6 to
+0.2% and -0.31 to +0.06% an hour, their last 30 minutes at -2.9 to
+0.5%.

**The primary's lives pooled.** P6's run of 2026-12-01 at 80%
(p6e-salways-80) failed the primary's memory, judged then within each
life between compactions -- each stretch of ten quiet looks or more, the
median of its first five to its last five's, the most over the lives
against 5%, the lesser of that and #705's credit -- at +6.4% in its life 4:
the anonymous memory +14 MB at minute 131 (130.2 to 144.2 MB) with the
engine's count flat, after the count's own +8.6 MB at 129, and held
through the compaction of minute 137. One stretch of 97 decided it: drawn
again by lives -- 16 a run, with replacement, from every run (pooled) or
from one run's own, 2 000 draws, the six 8-hour runs and p6e-salways-80's
complete lives 105 in all -- the stretches failed 12.4-13.7% of sound
runs, 47% with that step put in one life of 16 at a random minute, and
caught a leak in every life of 10 MB an hour 31-39% of the time, of 20 MB
35-44%: a stretch is 10-16 looks, its two medians 5-11 minutes apart. A
kill starts a new process, so a leak starts again with each life and is in
every life, where a step of the allocator's is in one. So every pair of a
life's quiet looks from its fifth line, all lives pooled -- some 4 000-4 800
a run -- gives its rise as a share of the life's anonymous memory (the
median of its first five quiet looks) an hour, and the run fails where
the median of each pair's lesser rise, of what is beyond what the server
holds and of its anonymous memory less the feed, is at or over -10% an
hour and the same of what is beyond alone at or over +3%
(`PRIMARY_SLOPE`, `PRIMARY_RISING`, `life_slopes`,
`the_primarys_lives_are_pooled_so_a_leak_in_every_life_fails_and_one_lifes_step_passes`).
What is beyond is a sawtooth in a sound life: within a stretch the engine's
own grows back into heap the allocator kept and what is beyond falls, -10.4
MB an hour at the median of 219 stretches (the runs' -6.5 to -23), the
anonymous memory less the feed rising +64.8 MB an hour; across a compaction
what is beyond steps up +3.4 MB and the anonymous memory less the feed
falls 8.6 MB (128 compactions); the feed is 67.9-68.0 MB at every quiet
look of every P6 run, and moves no slope. Held to what is beyond alone,
pooled, sound runs read +0.8 to +5.7% an hour, the pairs across each
life's first compaction -- the new process's high-water mark -- lifting
it, and a compaction's step 5 MB larger in every life fails it 84.5% of the
time (10 MB 91.6%, 20 MB 95.5%); the lesser of the two pooled medians is
what is beyond's on every run, the anonymous memory's (+5.4 to +15.6% an
hour) never under it. Each pair's lesser takes the anonymous memory's fall
across a compaction instead.

The lesser reads below zero in a sound life, so its bound is below zero.
What is beyond being the anonymous memory less the feed and the engine's
own, a pair's lesser is what is beyond plus whatever the engine's own fell
between the two looks: where the count rose, what is beyond; where it
fell, the anonymous memory less the feed. And that memory follows the
engine's own count only part of the way, either way -- the engine grows
back into heap the allocator kept, and the allocator keeps part of what it
lets go of: over every pair of a life's quiet looks whose count moved 1 MB
or more, the median of the anonymous memory's move over the count's is
0.74 across the seven runs' 112 lives, 0.81 where the count rose and 0.64
where it fell, 111 of the lives between 0 and 1. With the anonymous memory
k of the count, a pair's lesser is (k - 1) times the count's rise or k
times its fall: below zero wherever the count moved. Pooled over the seven
runs, the pairs whose count rose within a stretch (39% of them) read -13.7%
an hour, across a compaction (16%) -1.8%, those whose count fell within a
stretch (10%) -26.3% and across one (35%) -22.2%, so the runs read -13.4
to -16.1% an hour. It is the lives' shape and not the looks' noise: each
stretch replaced by its Theil-Sen lines reads -9.7 to -12.7%, the looks
shuffled within each life -17.9 to -21.6%, and the anonymous memory made
to follow the count whole 0. A memory flat in every respect reads 0 too,
over the bound -- hence the second leg, what is beyond alone under +3%,
which passes it. In P6's runs what is beyond reads 14.7-21.0 points over
the lesser, so a leak that lifts the lesser to -10% has lifted what is
beyond past +3% and the first leg decides; a run whose lives read the two
alike -- its pairs within a stretch, where what is beyond falls,
outnumbering those across a compaction -- would be held by the second, as
the synthetic sawtooth whose anonymous memory is 0.75 of its count both
ways is: it reads -20.8% on both, and passes 10 MB an hour in every life
at -6.2% where 20 MB fails. A change that made the anonymous memory follow
the count whole, an allocator handing back what the engine lets go, would
move a sound run's lesser to about 0, over the bound, its verdict then the
second leg's.

The bounds are the least that keep false fails at or under 3% in both
schemes, the first set on a round figure, by lives drawn again as above,
a leak of L MB an hour added to the anonymous memory from each life's
first line -- the selection's 2 000 draws of 105 lives, of the pool's
legs alone; the rule as it stands is held to one set of figures, over
112 lives, in "Each life on its own, and the share it follows" (pooled /
same run):

| over the 16 lives | bound | sound runs failed | caught at 1, 2, 5, 10, 20, 40 MB/h |
|---|---|---|---|
| then: the most of the stretches' rises | 5% | 13.7 / 12.4% | 14 15 14 39 44 100 / 11 13 12 31 35 82% |
| what is beyond alone, pooled | +8.6%/h | 2.1 / 2.8% | 3 7 36 95 100 100 / 6 14 43 87 100 100% |
| each pair's lesser, pooled | -10.8%/h | 1.9 / 2.9% | 5 11 53 99 100 100 / 7 14 50 96 100 100% |
| each pair's lesser, and what is beyond alone at +3%/h | -10%/h | 1.1 / 1.2% | 2 5 36 96 100 100 / 3 7 36 91 100 100% |

-10 rather than -10.8: seven runs is few, and the nearest sits 2.6 points
from -10.8; with 12 lives -10 fails 1.9-2.3% of sound runs; the shapes
below fare 1-8 points worse at -10.5; and 10 MB an hour is caught 91-96%
of the time against 96-99%. Half the runs are caught at about 6 MB an
hour (3 MB 12-15%, 4 MB 20-24%, 8 MB 77-83%); a leak a write, 2 B a write
56% of the time at 50% of the peak and 89% at 80%, 3 B 95-100%. Fewer
lives fail more sound runs -- by the rule as it stands, 16 lives 0.65 /
1.84%, 12 2.0 / 3.8%, 8 5.7 / 6.4%, 4 13.7 / 15.5%, NOT JUDGED for the
share among them -- so a run with fewer than 12 is not judged: a dry
run's four, as its p99 is not. Shapes no leak makes, 1 200 draws of one run's lives
(the stretches then / what is beyond alone, pooled, at +8.6% / this rule):

| shape | then | beyond alone | this rule |
|---|---|---|---|
| none | 13.2% | 5.8% | 1.4% |
| +14 MB anonymous, the engine flat, in 1 / 2 / 4 lives of 16 | 46.9 / 65.8 / 83.9% | 9.5 / 20.0 / 43.4% | 4.5 / 8.4 / 24.5% |
| a compaction's step 5 / 10 / 20 MB larger in every life | 13.8 / 9.5 / 11.1% | 84.5 / 91.6 / 95.5% | 10.5 / 13.8 / 12.9% |

A step in 8 or 16 of 16 lives fails it 80-100% of the time: a leak of one
event a life. A step taken once early in each life and held passes -- a
third of a life's pairs cross a step at its tenth line, and the median is
the others' -- as memory a process takes once does: recovery after `kill
-9`, `fennec verify`, the first reads' warming, constant within a life and
bounded, once a process. Where the step lands moves the pool's median
only where half its pairs or more cross it, a narrow window: on the flat
synthetic run +8 MB at every life's 15th line passes and at its 22nd
fails. #705's credit moved the pooled medians -0.5 to
+0.6 points on the 8-hour runs, against a margin of 3.4, and was dropped
with the stretches. Out of reach with lives of 30 minutes: a leak under
about 5 MB an hour, 4% an hour -- 3 MB is caught 12-15% of the time, 2 MB
at the rate sound runs fail -- as a life gives some 25 minutes of quiet
looks, 2 MB an hour adds under 1 MB against a sawtooth of ±10 MB, and the
sound runs' centre moves 2.6 points (3.3 MB an hour) between runs; yet
5 MB an hour is 120 MB a day, the primary's whole plateau again each day.
The replica's rule reaches 1-1.5 MB an hour in the code the two share
("The replica's step"); what the primary alone runs -- the HTTP writes and
the commit path ahead of the sink, the replication feed and the backup's
stream, the 64 subscriptions, `match` and `near`, the `@ttl` sweeps and
each kill's open and recovery -- the pooled rule's 5-6 MB alone. The
recommended follow-up, not done here: a cell of its own of the same 8
hours with `--kill-every 0` and `--kill-in-compact-every 0`, its primary
judged by the replica's rule -- the lesser of what is beyond what it holds
and of its anonymous memory less the feed, from lines 61-120 to the last
hour under 3%, and the slope from line 121 under 1% an hour -- which
consecutive lives standing for a primary never killed bring to some 2-3 MB
an hour over four hours and 1 MB over six; its cost one more 8-hour run a
round, or one a week, and no change to P6's kills. Judged again from the
results, every 8-hour run passes at -13.4 to -16.1% an hour (what is
beyond alone +0.8 to +5.7%), p6e-salways-80 at -16.1% (+4.5%) over 16
lives, and p6c-s250-80 now judges 16 lives where its stretches judged 8.

**Each life on its own, and the share it follows.** The pool's median
holds a leak in every life, and passes one in some lives at any rate: a
review's synthetic runs passed main's leak of 1 MB a minute in life 3 at
+0.0% pooled, the life reading +56.1% an hour on its own, +120 MB in one
life (+187.5%), and 40 MB an hour in lives 1, 5, 9 and 13 -- and a leak
set off by an event, recovery after a kill in a compaction or a backup,
is in some lives only. So each life of 19 quiet looks or more is held on
its own too, to the median of its own pairs' lesser rise, failing at +50%
an hour (`PRIMARY_LIFE`, `PRIMARY_LIFE_LOOKS`). P6's 112 lives read
-34.2% to +21.2% (p6c-s250-80's life 8), +17.7% the next (p6-s250-50's
life 14) and +10.3% the third, p6e-salways-80's life 4 under +0.3%; no
draw of sound lives reaches +35%. Exponential tails fitted to the top 5%,
10% and 20% of the lives put a life at or over a bound at:

| bound | a life | a run of 16 lives | of 12 |
|---|---|---|---|
| +35% | 0.11 / 0.20 / 0.08% | 1.70 / 3.17 / 1.29% | 1.28 / 2.39 / 0.97% |
| +45% | 0.03 / 0.07 / 0.02% | 0.52 / 1.18 / 0.36% | 0.39 / 0.89 / 0.27% |
| +50% | 0.02 / 0.05 / 0.01% | 0.29 / 0.72 / 0.19% | 0.22 / 0.54 / 0.14% |

At +35%, the bound first set, the top 10%'s fit put the whole rule's
false fails past 3% (below); +50% is the round bound under it, +45% just
over. P6's lives held 19-25 quiet looks each; a life cut to its first 10,
12 or 15 -- a run that ends inside a life, or one killed more often --
reads at or over +35% in 3.6%, 1.8% and 0.9% of lives and over +50% in
0.9%, 0.9% and none, where cut to 18 none reads over +22.6%: a life of
10-18 looks joins the pool alone, the line saying how many. A NaN fails
each bound rather than passing it: a bound is reached unless the figure
is under it. A leak in some lives, caught (the pool alone / with each
life on its own at +50%; pooled / same run, 2 000 draws):

| leak | the pool | with each life |
|---|---|---|
| 60 MB/h in 1 life of 16 | 6.7 / 8.0% | 11.7 / 12.3% |
| 90 MB/h in 1 life | 8.8 / 9.7% | 61.6 / 60.8% |
| 120 MB/h in 1 life | 9.8 / 11.1% | 100% |
| 40 MB/h in 4 lives | 68.0 / 64.8% | 69.0 / 65.5% |
| 60 MB/h in 4 lives | 85.2 / 83.3% | 87.2 / 85.3% |

A life's own median sits anywhere from -34% to +21% sound, so a leak in
one life is caught surely from some 120 MB an hour, about its anonymous
memory an hour, and under 90 MB little more than the pool does; at +35%
each life caught 60 MB in one life 30-31% of the time, 90 MB always, and
40 MB in four lives 72.5 / 69.8% -- the price of the tail. On the
review's synthetic runs, flat but for the leak, each life on its own
fails 1 MB a minute in life 3 (+56.1%) and +120 MB in one life; 40 MB an
hour in four lives reads +40.3% in each and passes, 60 MB fails.

Where a sound run's lesser sits rests on how much of the engine's own
rise its anonymous memory takes: a synthetic sawtooth that takes `k` of
each minute's 1 MB and 0.64 of each compaction's fall reads -10.9% at 0.81,
-7.4% at 0.87 and -2.8% at 0.95, over -10% from about 0.83, where the
verdict is the second leg's alone, which 5 of the 7 runs read over +3%.
On P6's runs the share where the count rose (the median, over the pooled
pairs whose count rose 1 MB or more, of the anonymous memory less the
feed's move over the count's) is 0.70-0.86, 0.65-0.96 over the draws
(0.5th to 99.5th percentiles), and the draws' lesser rises with it: -19%
at 0.65-0.70, -15% at 0.80-0.85, -11% at 0.90-0.95 (pooled), where 3-36%
of sound draws fail. A leak lifts the share too, by its rate over the count's --
0.08 for 5 MB an hour, 0.15 for 10 -- so no bound that follows the share
can hold a leak: a sawtooth at 0.95 is one at 0.81 leaking 8 MB an hour,
to the byte but for the compactions' minutes. Fitting the share to the
run and judging what is left, the median over every pair of the anonymous
memory less the feed's move less the share of the count's, catches more
of a leak in every life (5 MB an hour 51-56%, 10 MB 99-100%, at its 97th
percentile, +8% an hour) but is held by nothing across a compaction: the
heap a compaction let go of 5 MB larger in every life fails it 61-83% of
the time at +8 to +10% an hour, 10 MB 89-96%, where the lesser fails
8-13% (600 draws of one run's lives); fitting the share into the lesser
instead, what is beyond that share of the count, loses power (10 MB an
hour 80%) and fails the same steps 41-82%. So the share is
measured and said, and a pass outside 0.65-1.00 is NOT JUDGED
(`PRIMARY_FOLLOWS`), the line naming the share against the range -- over
it "a leak, or an allocator the calibration does not cover", under it the
allocator alone, as a leak only raises the share: below it a leak needs
more to lift the lesser, and
above the whole rise the anonymous memory grows by more than the engine
counts -- the sawtooth taking 0.7 of it and leaking 20 MB an hour reads
1.05, and passed both legs at +2.8%. Up to 1.00, what is beyond falls no
faster than the count's rise leaves, and the second leg reads a leak
nearly as it is; the sawtooth at 0.95 passes, by it. A fail stays a fail
at any share. The share is measured where a quarter of the pooled pairs
or more saw the count rise 1 MB, as 46-57% did on each run (30% in a life
at least): a count that steps up and back once a life gives the share of
its passing step.

Nothing a leak leaves alone guards the low end. A review asked for one
-- the share over the pairs whose count fell, which a leak lowers, or the
time term of a fit of the anonymous memory's moves on the count's rises,
its falls and the minutes -- that fails its sawtooth at 0.60 leaking 5-20
MB an hour, at 0.65 leaking 20 and at 0.70 leaking 15, and passes the
compaction's kept heap the first leg's test pins. None can: on that
sawtooth the count grows 1 MB a minute, so a leak of L MB an hour at a
share s is, look for look, the sound sawtooth at s + L/60, but for the
leak through each compaction's minute, 0.25 MB at 15 MB an hour against
a fall of 19 MB. 0.60 leaking 15 MB an hour reads -7.9% at a share of
0.86, the sound sawtooth at 0.87 -7.4% at 0.87; 0.70 leaking 15 -2.1% at
0.96, the sound one at 0.95 -2.8% (the test pins 0.60 leaking 15 within a
point of the sound 0.85). Any figure of the looks reads the two alike,
and the sound ones, at 0.68-0.98, are shares P6's draws reach or nearly.
So the range stands, and on the sawtooth -- its two legs reading alike,
so that the second leg's +3% holds a leak -- these pass it, the share
read beside each:

| sawtooth's share | sound | 5 MB/h | 10 MB/h | 15 MB/h | 20 MB/h | 25 MB/h |
|---|---|---|---|---|---|---|
| 0.60 | NOT JUDGED | passes (0.69) | passes (0.77) | passes (0.86) | passes (0.95) | NOT JUDGED (over 1.00) |
| 0.65 | passes | passes (0.74) | passes (0.82) | passes (0.91) | passes (1.00) | fails |
| 0.70 | passes | passes (0.79) | passes (0.87) | passes (0.96) | NOT JUDGED (1.05) | fails |
| 0.75 | passes | passes (0.84) | passes (0.92) | NOT JUDGED (over 1.00) | fails | fails |

On P6's lives no bound of the share ever decided: the draws NOT JUDGED
for it all read under 0.65, none over 1.00, and 8 MB an hour laid on
every life fails all seven runs, the first leg deciding.

The rule as it stands, over P6's 112 lives -- the six 8-hour runs and the
complete p6e-salways-80 -- 10 000 draws a scheme (pooled / one run's own):

| lives | sound runs failed | NOT JUDGED for the share | each life's tail at +50% (5% / 10% / 20% fits) | in all, by the 10% fit |
|---|---|---|---|---|
| 16 | 0.65 / 1.41% | 0.00 / 0.43% | 0.29 / 0.72 / 0.19% | 1.4 / 2.6% |
| 12 | 1.94 / 2.94% | 0.06 / 0.87% | 0.22 / 0.54 / 0.14% | 2.5 / 4.4% |

In all is the draws' sound runs failed or NOT JUDGED -- no drawn life
reached +50%, so each life adds none of them -- and the chance the most
conservative of the three fits gives that one of the run's lives does,
added. An 8-hour run has 16 lives, as all seven did, and stays under 3%;
one of 12-15, the fewest judged, is at 1.9-2.5% pooled and 2.9-4.4% of a
run's own lives drawn, past it, as 8 lives are at 5.7 / 6.4% before the
tail and 4 at 13.7 / 15.5%. A leak in every life is caught 35.8 / 33.5% of
the time at 5 MB an hour, 81.2 / 75.8% at 8, 95.3 / 91.5% at 10 and always
from 20 (2 000 draws), each life on its own adding none of it.

Not measured: the servers outside Docker's VM (the soak's kill, cgroup and
`/proc` looks are Linux containers'), a primary under a failover (P5's),
and a load the machine shares: the minutes it did are said, not taken
out. A sweep of every key after each restart, rather than of those the kill
could have touched: it would read the whole file through the cgroup's
512 MB sixteen times under load and push the working set out each time,
into the tail the p99 is judged on. An fsync in flight on a thread other
than the primary's main one, where `--sync always` makes them: under it a
kill takes nothing answered, so nothing turns on it.

## Capacity

`make capacity-bench` (`ycsb/run-capacity.sh`, `src/bin/capacity.rs`)
measures what a connection and an open tenant cost fennec-server, which
nothing measured before: the site's one figure, "each is about 50 KB of
memory" (sharding-reference.html, of a connection), was hand text held by
no run, and how many tenants a node holds and where `--max-memory` goes
rested on it. Three parts, each a step of the script, three runs each:

- **connections**: the server over a file of 1 000 rows, a fresh server
  and volume a cell, `--idle-timeout 0`, `--max-connections` the largest
  size and 64; 100, 1 000 and 10 000 connections from the client
  container, each answered once -- a `get` by id -- before it counts, so
  the server has made its thread for it; then held idle, or each sending
  that `get` once a second from a thread of its own, the connections'
  starts spread over the first second, 30 s measured after 5 s. A
  request's time runs from when it was due, not when it went out: a stall
  counts every request it held back. After the reading each connection
  the clients still hold asks once more (`held`, `held_errors`): an idle
  connection the server dropped answered its first request and would
  count nowhere else. `errors` is every refused connect, failed request
  and non-200 answer, the warm-up's and that last ask's too, and the bar
  is held (`judged`): a cell with fewer connections connected or held
  than it asked for, or an error, is written whole with `failed` 1, which
  no median takes, and enters no slope -- at 10 000 as at 100.
- **tenants**: a `--dir` node of 1 000, 5 000 and 10 000 tenants, each the
  copy of one made with 1 000 rows under one kind -- `empty` (no
  collection), `@hash` (a 16-letter token), `@sorted` (an integer),
  `@text` (eight words of a 10 000-word vocabulary, skewed toward the
  common ones), `@hnsw` (a `vector<32>`, cosine) -- installed through `PUT
  /_admin/tenants/<t>/file`, as a router moves a tenant in, from the
  template's image after a shutdown wrote its graph into it. The node
  started again over them, read; each tenant opened by a read through its
  index (`--warm` as it comes), read again. Then three more starts of the
  node over the same files. Under `--max-memory` a tenth of what the open
  tenants held (`/_admin/stats`' `memory`), every tenant opened again in
  turn: each open over the ceiling closes idle tenants first, least
  recently used, and the reading after (`capped_*`) says what the ceiling
  holds the node to -- a node that never held them all, so beside the
  first node's reading it says what the ceiling saves, not what a close
  gives back. Then under an `--idle-close` of twice the first pass's
  opens and the settle and 15 s: every tenant opened and the node read
  (`held_*`; the node's stats after the reading say every tenant was
  still open, `held_open`), then every tenant closed by the idle sweep --
  the same `Tenants::close` as the ceiling's -- and read again
  (`closed_*`, `closed_open` 0). `given_back_kb` is that one process's
  fall, its resident set with every tenant open less the same with none
  (`given_back_anon_kb` the anonymous pages', the heap's), against
  `would_give_kb`, what the tenants held over that process's own reading
  before them (`close_base_*`): the gap is what the process keeps of what
  it grew to -- musl's allocator's, in the image, and the engine's. A cell
  is held to every tenant opened, open at once and closed, and no error.
- **seed**: the server over a file of 1 000 000 rows of `seed-bench`'s shape
  (an int, a short title, an int), loaded from the client container and
  the server started again over it; a replica's stream, `GET
  /items/changes` as `fennec_abi::sync` asks it, read to its seed's last
  part -- a part a mebibyte of rows (`sse::SEED_PART`), each read on a pin
  -- while a shell in the server's process namespace reads its resident set
  and its cgroup ten times a second. The peak of each, and `VmHWM` before
  and after: where the seed raised the high-water mark past the open's,
  the mark after it is the seed's peak to the page.

**A reading** is a shell in the server's process namespace
(`--pid=container:`, `CAP_SYS_PTRACE` to read another user's `/proc/1`),
never `docker stats`, which rounds and mixes what follows. From
`/proc/1/status`: `VmRSS` (`rss_kb`), its anonymous pages `RssAnon`
(`anon_kb`: the heap and the threads' stacks) and file pages `RssFile`
(`file_kb`: the binary and the mapped file's pages read -- none of them
heap, and the kernel can drop them), `VmHWM` and `Threads`; from
`/proc/1/smaps_rollup` the anonymous pages that are 2 MiB huge pages
(`AnonHugePages`, `anon_huge_kb`), and the kernel's transparent huge page
mode (`thp_mode`: 2 `always`, 1 `madvise`, 0 `never`); the descriptors in
`/proc/1/fd`. From the container's cgroup, what a `--memory` limit is
held to: `memory.current` (`cg_kb`) and `memory.stat`'s `anon` (its huge
pages `anon_thp`), `file` (the page cache charged to this cgroup: a page
is charged to the cgroup that first read or wrote it, so a tenant's file
the earlier container installed is mapped here and charged there --
`tenants:hnsw:1000` read 181 KB a tenant mapped and a `cg_file_kb` of 0,
where the capped node, which rewrote the files as it closed tenants, read
166 MB -- and a binary's pages another container read first are not
here either), `kernel` (kernel stacks -- 16 KiB a thread on arm64 --,
page tables and slab, a socket's structures among them) and `sock` (the
sockets' buffers). `cg_held_kb` is the charge less its page cache: the
same whichever container touched a file first, and what the kernel
cannot drop under pressure. The process's set leaves the kernel's part
out; the cgroup's charge holds it. The server's container runs with no
health check, whose `--ping` process would join the cgroup every ten
seconds.

**The figures are slopes.** KB a connection is the reading at the larger
size less the reading at the smaller, over the sizes' difference, between
two sizes a run measured next to each other -- each pair a cell of its
own, `connections:<idle|rate>:slope:100-1000` and `:1000-10000`,
`tenants:<kind>:slope:1000-5000` and `:5000-10000` -- so that a kind the
VM cannot hold at 10 000 still has the pair below it. One size divided
would count the server's own memory into every connection: at 100
connections the server's own 7 MB was most of the 11.5 MB reading. The
line's intercept is its value at none, which is not the server's own
memory: the charge is not linear in connections, a connection above the
base 77 KB at 1 000 and 85 KB at 10 000, and the idle line between them
crosses zero at -5.7 MB against a base of 3.3. Each slope cell holds
`kb_<column>` and `intercept_<column>_kb` for each column above but the
mode -- `rss`, `anon`, `anon_huge`, `file`, `cg`, `cg_held`, `cg_anon`,
`cg_anon_thp`, `cg_file`, `cg_kernel`, `cg_sock` -- with `threads_each`,
`fds_each` and for tenants `kb_engine`, the engine's own count
(`memory_bytes`), so a page's figure is the median of the runs' slopes,
held by `site/build.py` as any other. Which column a page quotes:
`kb_cg_held` for sizing a container's `--memory` -- it holds the kernel
stack and the socket a connection takes, which the process's set does
not, and leaves out the page cache whose charge is circumstance -- with
`kb_file` beside a tenant's as the mapped file's pages it reads, which
the kernel can drop. `capacity report` prints the medians as
`site/build.py` takes them (`results_medians`: of an even number of runs
the upper middle, a run's cell measured again as its last line, a cell
marked `failed` or `env_failed`, or named in `superseded.tsv`, in none),
and each figure the pages quote, `no run measured it` where none did.

**Huge pages.** Docker Desktop's VM runs transparent huge pages
`always`, and a connection's thread has an 8 MiB stack (fennec-http's
`CONNECTION_STACK`) that one can land in whole: `connections:idle:1000`
read 50.5, 54.5, 54.6 and 64.7 MB anonymous in four runs of one image,
6 to 11 huge pages, while `RssAnon` less `AnonHugePages` held at 42.2 to
42.3 MB in the three read both ways. So under `always` a connection
carries about 8 to 22 KB of huge pages, a different number each run, over
about 40 KB of 4 KiB pages, and a host running `madvise` or `never` reads
about the 40. The median
of three damps the spread, not the mode: a page quoting `kb_cg_held`
names the mode it was measured under (`thp_mode`) and the huge pages'
share of it (`kb_cg_anon_thp`). That the server's comment on its stacks
("untouched pages are never resident") does not hold under `always` is
the server's matter, not the harness's.

**Everything in Docker, on a network of the run's own.** The clients run
in a container of their own on `p7-<pid>-net`, made `--internal`, and
reach the server by its container's name: never this machine's loopback,
where many clients' ports ran out on 2026-10-25 and cut every program here
off the network. Both containers get `--ulimit nofile` past twice the
largest size; at a request a second the clients hold a thread a
connection (64 KiB stacks), so the two sides take two threads a
connection of the VM's `kernel.threads-max` (31 330 in Docker Desktop's
4 GiB VM here): a cell past it, less 2 000 for the rest, is written
`skipped` with the ceiling, never run to fail. A tenants cell is estimated
from the size before it -- its cgroup charge over the base, a tenant at
that -- and skipped past four fifths of the VM's memory, its line naming
the estimate and the VM. `capacity` itself runs on both sides: on the
host it starts the containers and reads the server, and the client
containers run its static Linux build from the run's tools volume
(`ycsb/linux-tools.sh`, which builds it beside `ycsb`).

**The script** has `run-larger-than-memory.sh`'s shape and shares its
checks (`ycsb/env-check.sh`): `--preflight` in a window where the network
may be used builds the server's image from this tree, labelled with its
identity; a run pulls, fetches and builds nothing but this tree's tools,
offline, and refuses an image built from another tree. Before each part
the load must be down to `QUIET_LOAD` and both disks must have the run's
need, and while a part runs they are held to a gigabyte: a part the
environment cannot take ends the run, written `env_failed` -- never a
pass and never the server's. Everything it starts is named `p7-<pid>-*`
and removed however it ends. Each part's lines go to `FENNECBENCH_RECORD`
as each cell is measured and are appended to `results/capacity.tsv`
through `tools/bench_record.py` as the part ends -- or as the script is
stopped, the cells measured so far kept, which the reviewer held by hand
(a TERM in the second cell of `CONNS=100,1000` kept the first's 26 lines,
exit 130), not the toys. `--self-test` holds the trap's stops and the
guard to their promises with the toys the other two scripts' use, in
CI's clippy job; the toys write no line of results.

**What it cannot say.** One machine's VM: Docker Desktop's 8-CPU, 4.1 GiB
Linux VM on the M1 Air, kernel 6.12, the server and its clients sharing
its CPUs -- a p99 here is the server's and the clients' scheduling
together, and says nothing of a machine where they are apart. One request,
a `get` by id of a 1 000-row collection, at one rate; a heavier request
holds more of a thread's stack and buffers while it runs. A connection's
memory is its idle cost and its cost at that rate, not under a long
answer or a subscription's stream (`--http-max-streams` counts those
apart), and under the VM's huge page mode (above). Tenants are copies of
one file, all of a kind, each opened by one read: a node's real tenants
differ, and a tenant written to holds what its writes left. The tenant
figure leaves out the mapped file's pages, which the kernel can drop and
a node under pressure reads again (`kb_file` says how many). The seed's
peak is sampled ten times a second, each column's peak its own, not one
moment's; `VmHWM` bounds the process's set exactly but not the cgroup's.
The closes are the idle sweep's: `--max-memory`'s ceiling closes through
the same `Tenants::close`, a few at a time as opens come, which the
harness reads only as where the capped node settles. And the musl
allocator in the image decides what `given_back_kb` is; another build's
allocator would give back otherwise.

**On this machine** every connections cell runs -- 10 000 at a request a
second takes 22 000 threads of the VM's 31 330, and about a gigabyte --
but two tenants cells do not: 10 000 tenants of 1 000 rows under `@text`
and under `@hnsw`. A 1 000-tenant cell reads a tenant at about 433 KB of
the cgroup's charge under `@text` and 349 KB under `@hnsw` (the reviewer's
run), about 4.2 GB and 3.4 GB for 10 000, past four fifths of the VM's
3.9 GB (3.1 GB); the run writes each `skipped` with the estimate its
5 000-tenant cell makes. Without 5 000 in the grid neither kind would have
a slope at all -- one size measured is no figure, and the run says so
(`no slope`) -- so 5 000, which both fit (about 2.2 GB and 1.8 GB), is in
the default grid, and the pages quote 1 000-5 000 for every kind, the
pair each measures here. `@hash` at 263 KB is 2.6 GB at 10 000, under the
four fifths but close, beside nothing else in the VM. A test holds the
default grid to writing every figure the pages quote with these
readings (`the_default_grid_writes_every_quoted_figure_on_this_vm`). A
machine with more memory runs the 10 000 cells as they are, and its
5 000-10 000 slopes beside: every size is a variable (`CONNS`, `TENANTS`,
`KINDS`, `ROWS`, `DIM`, `SEED_ROWS`).

**The full run waits for a quiet night**, every other agent and build
stopped, as `make ycsb`'s do, under the hardware's label, which the
script asks for first ([the machine's label](#ycsb)):

    export FENNEC_BENCH_MACHINE=m1-air  # the hardware's, never the host's name
    make capacity-bench PREFLIGHT=1     # where the network may be used
    nohup make capacity-bench > capacity.log 2>&1 &

It needs the disk the script prints, about 5 GB of the host's and as much
of the VM's -- the tenants' copies at 10 000 the most of it, twice the
181 KB the largest tenant file measured -- and the VM's 4 GiB free of
other containers. It was estimated at about five hours from the reduced
grid below (the tools' build 3 to 8 minutes once, then a run about 5
minutes of connections, 90 of tenants and 2 of the seed); **it took 69
minutes** on the M1 Air ([the base run](#capacity-run)): the tools' build 3
minutes, then a run 21 to 23 minutes, the connections 3 to 4 of them, the
tenants 16 to 17, the seed 1. After it, `./target/release/capacity report
crates/fennec-bench/results/capacity.tsv` prints the medians and each
figure the pages quote, and the pages take them -- server.html's limits,
of a connection, and sharding-reference.html's tenants, of a tenant by
kind -- replacing the hand "about 50 KB", each held by `site/figures.py` to its
median (`fig(file, pattern, "capacity", cell, metric, scale)`, its section
beside the browser's): in server.html a connection idle, at a request a
second and its kernel part, the p99 at 1 000 and 10 000 connections, and the
1 000 000-row seed's bytes, parts and peaks; in sharding-reference.html a
tenant by kind, its `kb_cg_held`, `kb_engine` and `kb_file`. A KB figure is
rounded as the page writes it, never to a scale (`scale` 1); the seed's MiB
are 1 024 of `kb_*`. The six cells of `capacity.rs`'s `QUOTED`, which the
report prints, are the pages' main figures.

<a id="capacity-run"></a>
**The base run**, 2026-12-06 02:38 to 03:47 Turkey time (the rows' dates,
2026-12-05 and 06, are UTC), on `1f049dc1` (main), the M1 Air (`m1-air`)
with Docker Desktop's VM (8 CPUs, 3 918 MiB), with `FENNEC_BENCH_MACHINE`
`m1-air`. Three runs of the whole grid, `cap1` to `cap3`: 5 859 rows, 34
cells, each in all three runs, appended to `results/capacity.tsv` (sha256
`0e2af155a42e0689d10c2d71983bf51ef796644b6463163015fdbade6992a204`, the
file as the run wrote it). Nothing failed: no cell is `failed` or
`env_failed`, and the 10 000-connection cells, idle and at a request a
second, connected and held all 10 000 with 0 `errors`, 0 `held_errors` and 0
`connect_errors` in all three runs. Six rows are `skipped`, as designed:
10 000 tenants under `@text` and under `@hnsw`, in each run. Every other
tenants cell ran, 10 000 of empty, `@hash` and `@sorted` too. The VM's mode
was `always` wherever `thp_mode` was read (2). The pages' main figures, the
median of three runs' slopes of `kb_cg_held`:

| cell | KB | the runs |
|---|---|---|
| `connections:idle:slope:1000-10000` | 71.1 | 70.9, 71.1, 84.6 |
| `connections:rate:slope:1000-10000` | 71.3 | 70.2, 71.3, 84.2 |
| `tenants:empty:slope:1000-5000` | 16.5 | 16.5, 16.5, 17.1 |
| `tenants:hash:slope:1000-5000` | 241.2 | 240.7, 241.2, 241.7 |
| `tenants:sorted:slope:1000-5000` | 51.3 | 51.3, 51.3, 51.8 |
| `tenants:text:slope:1000-5000` | 433.0 | 432.5, 433.0, 434.0 |
| `tenants:hnsw:slope:1000-5000` | 346.3 | 345.9, 346.3, 346.4 |

A connection's first run (`cap1`) is the huge pages the section above describes
(`kb_cg_anon_thp` 13.9 KB against 0 and 0.2): the median is the two runs
without, and a page names the mode. The engine's own count of a tenant
(`kb_engine`) is 0, 160, 31, 357 and 304 KB for the five kinds in the
table's order. The empty, `@hash` and `@sorted` slopes between 5 000 and
10 000 tenants read 17.7, 241.1 and 52.4 KB, within 1.2 KB of the 1 000-5 000
slope. The seed of 1 000 000 rows is 60.6 MB in 58 parts, read to its last in
about 0.4 s: `VmHWM` rose from 44.8 to 61.9 MiB, the anonymous memory peaking
at 27.6 MiB beside 11.6 at rest, sampled six or seven times. The p99 of a
request at a request a second a connection, the clients in the same VM: 3.7
ms at 1 000 connections (the runs from 3.7 to 4.1) and 8.2 ms at 10 000,
whose runs spread from 2.2 to 9.1 ms and whose p99.9 from 9.2 to 133.7 ms: a
figure with its conditions, never a bare one.

**Proven small**, 2026-12-05, on the M1 Air with other agents building
beside it (a load of 3 to 8): what it shows is that every part runs whole,
not the figures. The smallest cell (`CONNS=100 MODES=idle
PARTS=connections RUNS=1`): 100 connections, 0 errors, 107 threads and 107
descriptors against 7 and 7 before, the resident set 11.5 MB against 7.1
(anonymous 6.6 against 2.4), the cgroup 10.5 MB against 3.3, 3.6 of it
the kernel's against 0.7. The reduced grid once (`CONNS=100,1000
TENANTS=10,100 SEED_ROWS=100000 RUNS=1`), 9.5 minutes, 3 of them the
tools' build: 0 errors in every cell; at 1 000 connections 1 007 threads
and 1 007 descriptors, and a connection, between 100 and 1 000, 73.6 KB
anonymous and 28.9 KB of kernel idle (96.3 KB of the cgroup's charge), 57.8
and 28.9 at a request a second (86.4), whose p50, p99 and p99.9 were 1.2,
8.4 and 24.0 ms over 30 000 requests -- the clients beside the server and
the agents' builds in the same CPUs. A tenant of 1 000 rows, between 10
and 100 open, of the cgroup's charge: empty 62 KB, `@sorted` 74, `@hash`
263, `@hnsw` 392, `@text` 456 (the engine's own count, `kb_engine`: 0, 31,
160, 304, 357), and 2 descriptors each, no thread. The capped node at 100
read 25.8 MB under the first node's set under `@hash`, against the 29.7
MB the tenants it had closed held there, and 50.3 of 52.5 under `@hnsw`
-- read then as what the closes gave back, which a difference of two
processes cannot say: the capped one never held them all (the review's
round below measures the fall in one).
A 100 000-row seed went in 6 parts, 5.8 MB, in 103 ms, and
raised the server's high-water mark from 7.7 MB to 14.8 MB. The first
`--max-memory` pass opened sixteen tenants at once and closed none at 10:
each open made room while the others' indexes were not built yet -- a read
after the open builds them -- or were in flight; it opens them in turn
since, and at 10 tenants of `@hash` left 7 open.

**The review's round**, 2026-12-05, the same machine with agents building
beside it (a load of 3 to 8): the smallest cell, then the reduced grid
once more (`CONNS=100,1000 TENANTS=10,50,100 SEED_ROWS=100000 RUNS=1
QUIET_LOAD=8`), 15 minutes, 3 of them the tools' build and 41 s each
tenants cell. Every cell met its bar -- every connection held and
answering after the reading, every tenant open at the reading and closed
after it, 0 errors -- the VM's mode read `always`, and each kind had two
slopes, 10-50 and 50-100. An idle connection between 100 and 1 000 held
86.7 KB of the charge less its page cache, 15.9 KB of it huge pages (57.8
KB anonymous). The one-process fall at 100 tenants, against what the
tenants held over that process's reading before them: `@hash` 21.4 MB of
31.9 (67%), `@sorted` 5.2 of 12.0 (43%), `@text` 40.9 of 54.0 (76%),
`@hnsw` 50.6 of 55.9 (91%), empty 0.7 of 2.7 -- where the first round's
difference of two processes said 87% under `@hash` and 96% under
`@hnsw`: a node that grew keeps more of it than one the ceiling never
let grow. The sweep closed every tenant 16.4 to 16.7 s after the stats
began asking, under a 20 s `--idle-close`.

## The night

`ycsb/run-ab.sh` is a release's night: the candidate against the release
before it -- 1.0's against v0.2.0 -- over every family the pages state,
and `tools/bench_compare.py` is its judge. The bar, which 1.0's plan sets
(P4): every blocking family has three runs of the candidate's commit and
three of the base's, and no cell's median at the candidate is worse than
the base's by more than the larger of the two sides' run spreads and 3%.
The pages' figures are the candidate's alone. The candidate of a night
that counts is the commit that already carries the release's version
(`make version`), not main's head before it: the rows name the commit
measured and land in a later one, and rows of a commit before the bump
name one no release is built from, the nights owed again.

**What is measured.** Nine units, each a command of one bench, in five
families of results:

| unit | bench | family | what the base's side is |
|---|---|---|---|
| `ycsb-fennec` | `ycsb --systems fennec`, the published grid (A-F, durable and buffered, 1/4/16 threads, 1 000 000 records) | `ycsb` | the base's own `ycsb` |
| `ycsb-server` | `ycsb --systems server` | `ycsb` | this tree's `ycsb`, the base's `fennec-server` (`FENNECBENCH_SERVER`) |
| `ycsb-server-docker` | `ycsb --systems server-docker` | `ycsb` | this tree's `ycsb`, the base's image (`--image`, by id) |
| `scale` | `scale 1000000 128 --only fennec` | `vector` | this tree's `scale`, the base's server |
| `beir` | `beir <scifact>`, BEIR's SciFact by its checksum and `beir/embed.mjs`'s vectors | `beir` | this tree's `beir.rs` built against the base's crates |
| `requests` | `requests`, PostgreSQL's address one nothing listens on | `requests` | this tree's `requests.rs` built against the base's crates |
| `roundtrip` | `roundtrip --systems server,server-docker --modes always,250 --measure read,update,scan50` | `requests` | this tree's `roundtrip`, the base's server built with `--features timing` and its image so built |
| `replica` | the `replica` example, 100 000 x 128 | `replication` | this tree's `replica.rs` built against the base's crates |
| `failover` | the `failover` example, 10 trials | `replication` | this tree's `failover.rs` built against the base's crates |

The rivals -- PostgreSQL, MongoDB, Redis, SQLite, pgvector -- are measured
by no command of the night: the bar holds fennecdb to itself at two
commits, and their columns stay as the pages date them.

**One compiler, one harness.** `--preflight` exports each commit with `git
archive` into `WORK` (`~/.cache/fennecdb-ab`), outside the repository: a
tree with no checkout, so no worktree of the repository moves and no build
lands in its `target/`. Over each export it lays this tree's build recipe
-- `rust-toolchain.toml`, the `Dockerfile`, `.dockerignore`,
`tools/image-cargo.sh` -- because v0.2.0's own say `stable` and
`rust:alpine`, whatever those are on the day: both sides are built by this
tree's pin, natively and in the images, as `perf-holdout.yml` builds its
two sides, and the output's second line says which. The images are tagged
`fennecdb-ab:<commit>` and `fennecdb-ab-timing:<commit>` and labelled with
the commit and with the compiler and the recipe's hash; a run starts them
by id, once it found the labels to be its own.

One line of a side's own Dockerfile is kept, its `USER`. v0.2.0's ends
`USER 65534:65534`; this tree's names none, its server becoming
`FENNEC_USER` by itself, a variable v0.2.0's server never reads -- so
this tree's Dockerfile alone ran the base's server as root beside a
candidate that is not, in every cell measured in Docker (YCSB's
`server-docker`, the round trip's). A side whose own Dockerfile names a
user has its images built by this tree's with that line under it
(`WORK/Dockerfile.<side>`, beside the export and no part of what is
built), the user is in the image's label, and an image built without it
is refused: each side's server runs as its release ships it. Whether
root moves a figure was not measured.

A bench that only talks to a server is one program for both sides: the
candidate's build of this tree's `ycsb`, `scale` and `roundtrip`, each
side's server under it, so no build ever opens a file another build wrote
and a difference is the server's. A bench that links the engine cannot be
that -- `requests` makes its file in process with the engine it was built
with, `beir` and the replica's example run the engine in process, the
failover's example is the server crate's own -- so this tree's source of
those five files (`HARNESS_BASE` in the script: `requests.rs` and
`beir.rs` are v0.2.0's own but for the lines for the results and, in
`requests.rs`, the start of its server on a port the system picks, the
two examples but for those and the `Host:` name a request carries, and
`record.rs` is std alone) is built in each export against that side's
crates. They bring the file they take their client from too, `http.rs`
(`HARNESS_BASE_LATE`): `requests` asks it for that start, which
v0.2.0's does not have, and v0.2.0's own `ycsb` asks v0.2.0's for one
this tree's does not have, so the base's `ycsb` is built first, over the
base's own copy, and this tree's is laid before `requests` and `beir`
are built. Left the base's own, as it was at first, the base stopped
building the day `requests.rs` took the new start (715b3141), and the
first pre-flight after it said so (the rehearsal of 7 December 2026:
`this function takes 4 arguments but 3 arguments were supplied`): no CI
job built a base then, and a change to what a harness file asks of
`http.rs` was seen by a pre-flight alone. `night-base.yml` builds it since,
on the pull request that makes the change ([below](#the-bases-build)).
`BASE_HARNESS=own` builds the base's own instead, once a base's benches
write `FENNECBENCH_RECORD`'s lines themselves. YCSB in process is the one
bench each side measures with its own program, since `ycsb` there is the
engine's whole surface; v0.2.0's writes the wide lines of before the
schema, which `bench_record.py --wide` turns into rows as `ycsb` itself
did. What a side was built from -- its commit, the compiler, a hash of the
files laid over it -- is stamped beside its binaries, and a run refuses a
side built from anything else, saying so.

**In turns.** A run measures pairs: one unit by both sides back to back,
the side that goes first changing from one pair to the next, so that what
a second turn inherits from a first -- heat, a warm page cache -- falls on
each side as often. Never the base on one night and the candidate on
another: a pair one side of which failed, or was cut, is measured again
whole, and neither side's rows of it are kept. Before each turn the
machine is idle `GAP` seconds (180), its load is waited down to
`QUIET_LOAD` (4; 15 minutes at the most, then the run ends as the
environment's failure) and the CPU probe is waited down to within 4% of
the idle speed taken once at the run's start (`ycsb probe`, `ycsb cool`;
`PROBE_BASE` carries a night's into the next); `ycsb` holds each of its
cells to that same speed on both sides (`--probe-base`). Not `--gate`'s
per-cell look at the load: v0.2.0's `ycsb` has no such flag, and a wait
one side takes and the other cannot would be a difference of the harness.

**The rows.** A bench's figure reaches a results file as it was measured,
never as it was printed: a 22 us round trip printed `0.022 ms` moves 4.5%
from one digit to the next, past the bar. With `FENNECBENCH_RECORD` naming
a file, `requests`, `roundtrip`, `scale`, `beir` and the two examples
append a line a figure there -- family, cell, metric, the `f64`
(`src/record.rs`) -- and `tools/bench_record.py` appends them in the
schema under a run id: `--run ID -- <command>` runs a bench so (`make
requests-bench RECORD=n1`, and `roundtrip-bench`, `scale-bench`, `beir`,
`replica-bench` the same), `--lines`, `--rows` and `--wide` take a file
written before. A command that failed records nothing. The cells:

| family | cell | metrics |
|---|---|---|
| `requests` | `http:<case>:1_client`, the cases `get_by_id`, `filter_limit_10`, `near_top_10`, `put_row`; `http:least:1_client` | `p50_us`, `p99_us` |
| `requests` | `http:<case>:8_clients` | `ops_s` |
| `requests` | `<system>:<op>` and `<system>:durable_<op>`, the systems `fennec-server-mac` (`-native` off a Mac) and `fennec-server-docker`, the ops `read`, `update`, `scan_50` | `round_trip_us` (the p50), `mean_us`, `p99_us`, `client_cpu_us`, `inside_us` |
| `vector` | `scale_1m_128:fennec-server` | `load_s`, `rows_s`, `memory_mb`, `footprint_mb`, `resident_mb`, `peak_mb`, `disk_mb`, `round_trip_us`, `reopen_linked_s` |
| `vector` | `scale_1m_128:fennec-server:ef<N>`, `:filter_1pct`, `:filter_25pct` | `recall_pct`, `p50_us`, `p99_us` |
| `vector` | `scale_1m_128:fennec-server:8_clients` | `queries_s` |
| `beir` | `scifact:<method>`, a method's printed name in lower case and underscores; `scifact:load` | `ndcg10`, `p50_ms`, `p99_ms`; `load_s` |
| `replication` | `replica:visible_after_primary:sync_always`, `:sync_250` | `p50_us`, `p95_us`, `p99_us` |
| `replication` | `replica:catch_up_<n>_<dim>`, `replica:image_<n>_<dim>`, `replica:restore_<end or middle>_<n>_<dim>` | `primary_wrote_s`, `applied_s`, `writes_s`; `image_mb`, `answered_s`, `first_near_ms`; `restore_s`, `open_ms` |
| `replication` | `failover_kill:sync_<policy>` | `acked_writes_s`, `lost_window_ms`, `lost_writes`, `unanswered_writes` |

A pair's rows are appended once both sides have measured it, the base's
first: the candidate's to `results/<family>.tsv` under `<RUN>-cand-<n>`
and the candidate's commit, the base's to `results/base/<family>.tsv`
under `<RUN>-base-<n>` and the base's (`RUN` is `ab-<the candidate's
commit>` unless given). `results/base/` is how the base's rows stay out
of the pages: `site/build.py` takes its medians from the files directly
in `results/` and reads no directory under it, which a test holds
(`test_the_rows_under_base_count_in_no_median`), so nothing of the base's
can enter a page's median whatever its cells are named. One file with a
side column, or a family of its own, would have had every reader of the
schema learn to leave rows out.

**The pages' figures.** The candidate's rows count in the pages' medians
beside the runs already there, so the change that adds a night's rows
names in `results/superseded.tsv` the earlier runs of each cell the night
measured again -- October's `rx`, `c` and `r` runs, a `hand` row --
`bench_compare.py --supersede` printing the lines. An entry's third field
is the cell's leading fields, whole ones: `server` names a run's
`server:...` cells and not `server-docker:...`, and
`scale_1m_128:fennec-server` leaves the same `hand` run's
`scale_1m_128:pgvector` rows, a rival's, where they are (`site/build.py`,
`ycsb report` and the comparer read an entry so; every entry before was
one field). Under its lines it lists each figure a superseded run held
for which the night has no row -- the round trip's `p50_us` of a durable
update and its `p50_min_us` and `p50_max_us` of a scan, which the bench
records as `round_trip_us`: the same change points those `FIGURES`
entries at the measured metric, or `site/build.py` fails on a figure no
row holds.

**The bar.** `bench_compare.py --base <commit> --candidate <commit>` reads
both sides as the pages read a results file -- a run's cell measured again
its last line, a cell its run marked `failed` in none, a superseded run
left out; a test holds its reading of this tree's results to
`site/build.py`'s medians -- and only the rows at the two commits, a
`-dirty` build's at neither. Of the base's it reads a run only beside its
mate: `<RUN>-base-<n>` counts where `<RUN>-cand-<n>` is a run at the
candidate's commit in the same family's file, and for no cell
`superseded.tsv` names that mate for. `results/base/` keeps the base's
runs of every night -- beside a first candidate, beside the one a fix
made of it, rc.1's under rc.2's -- and read by commit alone they joined
one median and one spread: two nights 10% apart made an 11% bar, under
which a cell 5% worse than its own night's base passed. Never the base on
one night and the candidate on another holds in the reading as in the
running; the runs left out are counted on stderr. A cell is a `(family,
cell, metric)`; a side's figure is the median of its runs, its spread
their range over that median. A metric's direction is its name's (`DIRECTIONS`): operations,
queries, rows and writes a second, nDCG and recall up; a latency, a load
or catch-up time, memory and disk down; a count of the run itself, the
probe, a worst latency and a p95, which no page states, none -- shown with
`--all`, never judged. A cell fails when the candidate's median is worse
than the base's by more than the larger of the two spreads and 3%; with
fewer than three runs on a side, or where the base has it and the
candidate has not, it is `MISSING`, never a pass; one the candidate alone
has is `new`. The exit status is 0 with every judged cell within its bar,
1 with one past it, 3 with none past it and a run missing -- a unit with
no cell judged among them. The units held are the nine above (`UNITS`:
each by its family and the leading field of its cells, `server` or
`server-docker`, `http` or `fennec-server-<where>`, `replica` or
`failover_kill`), the night naming the ones it measured (`--units`): five
files hold nine units, and one neither side measured -- the round trip
beside the requests, the failover beside the replica -- is a cell of
neither side to be found missing, which a look at each file passed.
`--format notes` is the table a release's notes carry, a line a cell by
its headline metric.

**A run.** Resumable by pair: a pair recorded leaves a mark under
`WORK/done`, its run id's and its two commits', and a run started again
measures the pairs still owed and no other, under the same run ids -- a
night cut short goes on the next; another candidate owes every pair.
Refused before anything starts, with what is missing: the label the rows
name the machine by (`FENNEC_BENCH_MACHINE=m1-air`, asked first, a dry
run's too: [above](#ycsb)), an export, a
binary or an image the pre-flight did not make for these commits, this
compiler and this harness, less free disk than the largest unit needs.
While a unit runs, the disks are held to a floor and its output to a line
every `SILENT` seconds (900); a unit that fails either is stopped and the
run ends as the environment's failure, its pairs owed. Everything a run
starts is stopped when it ends, however it ends: the unit's process tree
by pid, taken before the first signal -- `caffeinate` and the bench
stopped alone leave the server the bench started -- its containers by the
run's own names (`ab-<pid>-*`), a bench's files under `WORK/tmp`. Its last
line begins `night-ab: END`, and its status is the comparison's: 0, 1 for
a cell past the bar, 3 with pairs owed, 2 when it was refused.

`--plan` prints every command of a night in order with its estimated
minutes and runs nothing; `ycsb/run-ab.plan` is the default night's,
held by a test, so a change to what a night runs is a diff a reviewer
reads. Three runs a side come to about 16 hours, the waits before each
turn among them: YCSB 10.2 (three systems, 33 cells a system), scale
1.6, BEIR 0.7, requests 0.6, the round trip 1.0, replication 1.7 -- two
nights, the second going on from the first's marks. `--dry` is the whole
path in minutes on tiny sizes, one run a side, its rows in
`WORK/dry/results` and never the tree's. `tools/test_night_ab.py` runs
the script whole on toys -- a repository of two commits, a `cargo`, a
`docker` and benches that write a figure -- through the pre-flight, a
run, a run started again, a side that fails, a stop in the middle, a unit
that hangs, a dry run and each refusal, under dash as CI's `sh` is.

<a id="the-bases-build"></a>
**The base's build is held on the pull request that changes a file laid
over it.** The base is another release's tree with this tree's files over
it, and nothing in `ci.yml` builds that: each of its jobs builds this
tree, where `requests.rs` and the `http.rs` beside it are always one
commit's. So the only build of the laid base was the pre-flight's, on the
night's one machine, and a bench source that asked the base's crates for
what they do not have was found there, after the hours were set aside.
`run-ab.sh --build-base` is the base's part of the pre-flight and no
more: `preflight build base`, the function `--preflight` runs for both
sides, asked for one -- its export, the files laid, `make_side`'s builds
in their order (the server; the base's own `ycsb` over the base's own
`http.rs`; this tree's `requests` and `beir` over this tree's; the two
examples), its images where `FAMILIES` names a unit that runs in one, and
the look at each. Nothing of the candidate, no dataset, and no label
asked for, since no row is written. What it leaves under `WORK` is what
the pre-flight would have: a pre-flight after it finds the base built, by
its stamp, and builds the candidate alone. A step that fails is said by
the release, the step and the files in the export that are this tree's
as it ran (`ms_cargo`, which the pre-flight's builds go through too), the
compiler's lines above it naming the file and the line: a path in the
base's export is a path of this tree's, so the compiler alone names no
release. It ends 0 built, 2 not.

`.github/workflows/night-base.yml` runs it, one job, `night (the base
builds under this tree's files)`: on a pull request that changes a file
the script lays over the base and the native build reads
(`rust-toolchain.toml`, `crates/fennec-bench/src/**`, the two examples),
the script or `env-check.sh`, which it reads, or `tools/release-bins.sh`,
which names the release; weekly, for what comes with time -- a release
published since, the runner's image, the registry the base's locked
crates come from --; and by dispatch, which takes another release
(`base`) or other families (`families`).

The base is the last release by the one rule `compat.yml` holds this tree
to it by: `tools/release-bins.sh --tag latest`, which prints the tag
`latest` resolves to and does nothing else -- the newest published
release in version order up to this tree's version, no draft, no
pre-release, and none tagged at this commit, so a release's own commit is
built against the release before it, which is what RELEASING.md's night
takes as `BASE=<the previous tag>`. A dispatch's `base` goes through the
same call, held to a tag's shape there. GitHub's Latest flag is no part
of it: the job as #790 added it read the flag (`gh release view`), which
`packages.yml`'s `github-latest` keeps on the newest release, while
compat's pick was by version order, so the two named one release only while the flag was on
the newest and the commit no release's own -- a `github-latest` that
failed, or a hand's edit, left the two measuring against different
releases and neither said so. The script's own default names v0.2.0, and
the job passes the release it found whatever the default says; it stays,
since `run-ab.sh` reads `BASE` in every mode, `--plan` and the run
itself among them, which use no network (the pre-flight's window is the
one that may), so a default asked of GitHub would make each of them ask.
`tools/test_release_bins.sh` holds the rule to a list of releases as `gh
release list --json tagName,isDraft,isPrerelease` gives one
(`RELEASES_JSON`, read in place of asking): a draft, a pre-release, a
release above the tree, one tagged at HEAD and the Latest flag on an
older one each passed over, X.Y.Z compared as numbers (v0.2.10 above
v0.2.9), a named tag printed as given, and a `gh` that fails or a list
with no release up to the tree the script's failure with nothing
printed; each of those, taken out of the script one at a time, fails it.
`tools/test_night_ab.py` holds the workflow's paths to the script's
list, read off the script's own words: a file added to what is laid with
no path naming it fails there. The job's summary is the compiler's
errors, each with the file and the line it names, and the script's lines
under them.

The job's verdict is the build's by two lines of its step, and the test
runs the step's script itself, as the workflow holds it, to hold both: a
step that names no shell is `bash -e {0}`, with no pipefail, so the
script's status reaches the step through the pipe to `tee` by `set -o
pipefail` alone -- without it a base that did not build ends 0, green
under a summary that says it did not build --, and the release built is
the one the step found by `BASE=$base` alone. The test runs the script
under `bash -e` in its toy repository, `tools/release-bins.sh` naming the
release and a toy `gh` answering for GitHub: 2 where a step of the base's
build fails, with the compiler's two lines, the step and the files laid
in the summary; the release `release-bins.sh` names built -- not one above
the tree's version, not the one GitHub's Latest is on, and on a release's
own commit the one before --, and not the script's default, which the toy
repository does not hold; a dispatch's release taken with `gh` not asked;
a `gh` that fails, a list with no release up to the tree, or a name that
is no tag's, the step's failure with nothing built. A look that
finds the base's binaries missing ends, alone, on `the lines above say
what failed`: the pre-flight's own remedy there, `run --preflight where
the network may be used`, sent the reader of a red job to the thing the
job stands in for.

It is no required check, as the smoke run is none: a workflow that a path
filter skips reports nothing, and a required check that reports nothing
holds every merge group
([conventions.md](conventions.md#reruns)); it has no `merge_group`
trigger. A red here is read on the pull request that made it, before a
night finds it.

Its cost is one release build of the base: 7 min 15 s on the M1 Air
beside other agents' builds, four jobs (`slot.sh`), measured cold on 7
December 2026 -- the server 1 min 26 s (23 crates), the base's `ycsb`
4 min 01 s (185 crates, the compared systems' clients among them, which
the bench crate links), `requests` and `beir` 36 s, `replica` 1 min 05 s,
`failover` 4 s -- and 713 MB under `WORK`; a runner's minutes are in the
pull request that added the job. Nothing is cached: an entry of the
base's `target/` would be one more in the repository's 10 GB, saved by
main's weekly run alone ([conventions.md](conventions.md#reruns)), for a
job few pull requests start. The same day, with #783's split taken back
in a copy of the script and the base's own `http.rs` under `requests`,
the command ended 2 on the rehearsal's error, `error[E0061]: this
function takes 4 arguments but 3 arguments were supplied`, `-->
crates/fennec-bench/src/bin/requests.rs:412:19`, under it `v0.2.0
(e5d5424e) did not build: cargo build --release --locked -p fennec-bench
--bin requests --bin beir`, and built again, in 1 min 37 s, with the
script as it is.

*What it does not hold.* The base's images and its server with
`--features timing`: the job's `FAMILIES` (`beir requests replica`) names
no family that runs in an image, so `Dockerfile`, `.dockerignore` and
`tools/image-cargo.sh`, which are laid over the base too, are built
against it by the pre-flight alone, or by a dispatch with `families` the
night's: the server built once more natively and twice in a container,
on every pull request that changes a bench, for three files that change
with the image. A file that builds on Linux and not on the night's Mac.
The candidate's side, which is this tree and `ci.yml`'s. Anything
measured.

*Rejected.* A job in `ci.yml`: its `pull_request` and `merge_group`
triggers take no path filter, so every pull request would build a
release it does not touch, or a step would work the paths out. A job in
`bench-smoke.yml`: its filter is the bench crate whole and the browser
module's scripts, none of them `rust-toolchain.toml`, so the build would
run for a results file and not for a compiler. `compat.yml`: weekly and
on a release's tag, a check of a release and not of a change. Running
`--preflight` itself: both sides, both images of each, BEIR's download
and its vectors, for the half that had no job. The cargo commands
written out in the workflow: a second list of what the base is built
from, which the first would leave behind the day it changed. GitHub's
Latest flag as the one rule, `compat.yml` reading it too: a patch cut
from `release/X.Y` would be held to the newest minor the flag is on, not
to the release its tree follows, a run on a release's commit after its
publish to the release itself, and the flag is state a job moves and can
fail to, where the version order is read off the releases and the tree.
The version order copied into the workflow: a second copy of the rule,
which the first would leave behind the day it changed.

Not done by the script: the rivals; a build on another machine or by
another compiler than this tree's; the `superseded.tsv` lines and the
pages, which are a change of their own once a night's rows are in.

## The smoke run

**Every make target behind a figure keeps running.** The site tells a
reader how to reproduce each figure (`benchmarks.html#reproduce`, some 21
make targets), and before 1.0's P9 no workflow ran any of them: of the
bench crate CI ran `joins_sqlite`, `ycsb`'s unit tests and the long
scripts' `--self-test`, so a target that stopped building or running was
found the night a release was measured. `make bench-smoke`
(`tools/bench_smoke.py`) runs each of them, and `open-bench`, at a size
of seconds, a group at a time (`SMOKE=in-process`, `server`, `ycsb`,
`wasm`, or targets by name), and `.github/workflows/bench-smoke.yml` runs
the four groups as four jobs, each one line: `make bench-smoke
SMOKE=<group>`.

**What it holds.** That each script runs, not what it measures. A step is
the target itself -- `make <target>` with the variables that shrink it --
and passes only where:

- it exits 0 and printed no panic, a caught one among them (a `ycsb`
  cell's is caught and marked failed, the run going on);
- the results lines it records, where it records some (`RECORD=` for
  `requests-bench`, `roundtrip-bench`, `scale-bench` and `beir`, `ycsb
  --out`), are in the one schema `tools/bench_record.py` reads -- the
  header, eight fields, a finite number -- of the step's own run id, with
  a cell of each side it compares (`pg_simple:` beside `http:`,
  `scale_2k_32:pgvector` beside `:fennec-server`, each of ycsb's six
  systems) and none marked `failed`; they go to `RECORD_DIR`, a directory
  of the run's own (`target/bench-smoke/results`), never the committed
  results;
- `ycsb --verify` wrote a verdict for its cells and no mismatch in any,
  every operation of every system checked against the model;
- a target whose other side is skipped without a word when nothing
  answers -- `compare`'s and `load-bench`'s PostgreSQL arm -- printed a
  line only that side prints (`PostgreSQL on disk`, `PostgreSQL, COPY`);
- a target whose recipe loops in the shell, which returns the last turn's
  status alone -- `quant-bench`'s three modes, each a process -- printed
  each turn whole (a mode's build, its three beams and its filtered line).

`tools/test_bench_smoke.py`, in ci.yml's fmt job on every change, holds
the steps to the page (a `make` target its table names that no step runs
fails; the one script the table names by its path is none, and is among
what is not run, below),
each variable a step sets to a recipe or a `main` that reads it (one no
one reads would run the step at its published size, or not as asked, and
pass), each check to the input it must refuse, `main` to a stand-in for
make (a status, a panic, a step that should record and wrote nothing, a
stopped step's containers removed), the containers a step names to those
its bench starts, the images run by a tag to the texts that name them,
and the synthetic dataset to its generator, byte for byte.

**What it does not.** No time is held, nor a figure read: the runner is
shared, and a figure measured at two thousand rows is no figure. A small
size leaves out what only a large one reaches -- a table outgrowing itself
at millions of keys (`growth-bench`'s point), a file past the page cache,
a graph past memory, a compaction at half the file dead -- and a cell of
one second is a run of the code, not a measurement of it. The night
(`ycsb/run-ab.sh`, [above](#the-night)) is what measures; its `--dry` runs
its own nine units small, the smoke every target. Not run: the soak
(`ycsb/run-soak.sh`: its server image built from the tree, the
Linux tools built in a container, a peak and a fraction of minutes each,
then `ycsb soak report` judging the run by P6's exit criterion, rates and
memory meant over hours, whose verdict is the script's exit status -- a
smoke of it needs the script to tell its run's failure from its report's
verdict, left for later), the larger-than-memory run
(`ycsb/run-larger-than-memory.sh`, [above](#data-larger-than-memory): the
one recipe the page's table names by a script's path, with figures behind
it -- about four hours at its defaults on a machine doing nothing else,
its server image built from the tree and the Linux tools built in a
container as the soak's, each system's turn in a container under
`--memory`; the script refuses live data under twice that limit and a
machine whose load is over `QUIET_LOAD`, so a smoke of it has a limit, a
size and a load to choose for a shared runner, and is no step yet; what
CI holds of it is `ycsb`'s unit tests, a cell's lines among them, and the
script's `--self-test`, in ci.yml's clippy job, and
`tools/test_bench_smoke.py` reads the table's `make` targets alone, so
nothing here fails when the script stops running), `make
capacity-bench` ([above](#capacity): three runs, 69 minutes on the M1 Air
doing nothing else, everything in Docker, `results/capacity.tsv` behind the
pages' figures; what CI holds of it is `capacity`'s unit tests
and `ycsb/run-capacity.sh --self-test`, in ci.yml's clippy job) and `make
pgvector-up` itself, which the `server` group runs before its first step
needing PostgreSQL (and removes after, unless it was running already).

**The sizes.** Each target gets a size it can be run at small, its
default the published figure's, so that the page's recipe runs byte for
byte as it did -- `make -n <target>` prints the same commands before and
after for every target -- and no measured path changes: where an example
took its size as an argument and the Makefile wrote it in the recipe, the
Makefile names it in a variable (`BENCH_ROWS`, `SEARCH_ROWS`,
`GROWTH_UNIQUE`, ...); where a bench held it in a constant, its `main`
reads it from the environment (`FENNECBENCH_TRANSFERS` for `recon`,
`FENNECBENCH_ROWS` for `load`). What each target takes, and the smoke's:

| target | its size before | results | Docker | the smoke's size | group |
|---|---|---|---|---|---|
| `ycsb` | `YCSB_ARGS` (`--records`, `--seconds`, ...) | `--out`'s rows, `--verify`'s verdicts | PostgreSQL, MongoDB, Redis | 2 000 records, 1 s cells, 1 and 4 threads, six systems, no cooling | ycsb |
| `concurrency-bench` | fixed: 10 000 rows, 2 s and 10 s cells | printed | no | as published (its cells are seconds already) | in-process |
| `recon-bench` | fixed: 500 000 transfers | printed | no | `FENNECBENCH_TRANSFERS=5000` | server |
| `growth-bench` | fixed: 4 000 000 keys, 1 000 000 texts, 1 100 000 and 300 000 vectors | printed | no | `GROWTH_UNIQUE=20000`, `GROWTH_TEXT=5000`, `GROWTH_VECTORS=2000`, `GROWTH_VECTORS_768=1000` | in-process |
| `roundtrip-bench` | `RT_ARGS` | `RECORD`, `requests` | its server image built from the tree, PostgreSQL 17, strace's | `--records 2000 --ops 200` | server |
| `requests-bench` | fixed: 10 000 rows, 2 s cells | `RECORD`, `requests` | PostgreSQL (`pgvector-up`) | as published | server |
| `load-bench` | fixed: 100 000 rows | printed | PostgreSQL (`pgvector-up`) | `FENNECBENCH_ROWS=2000` | server |
| `search-bench` | fixed: 100 000 | printed | no | `SEARCH_ROWS=2000` | in-process |
| `fuzzy-bench` | fixed: 100 000; `BEIR` | printed | no | `FUZZY_ROWS=2000`, the synthetic dataset's words | in-process |
| `beir` | a downloaded dataset | `RECORD`, `beir` | no | the synthetic dataset | in-process |
| `compare` | fixed: 100 000 x 128 | printed | PostgreSQL (`pgvector-up`) | `COMPARE_ROWS=2000`, `COMPARE_DIM=32` | server |
| `scale-bench` | `SCALE_ROWS`, `SCALE_DIM`, `SCALE_ARGS` | `RECORD`, `vector` | PostgreSQL (`pgvector-up`) | 2 000 x 32, 50 queries | server |
| `bench` | fixed: 100 000 x 128 | printed | no | `BENCH_ROWS=2000`, `BENCH_DIM=32` | in-process |
| `sweep` | fixed: 50 000 x 128 | printed | no | `SWEEP_ROWS=2000`, `SWEEP_DIM=32` | in-process |
| `quant-bench` | `QUANT_ROWS`; fixed: 768 dimensions | printed | no | `QUANT_ROWS=4000`, `QUANT_DIM=64` | in-process |
| `small` | none: a build | printed | no | as published | in-process |
| `wasm-sizes` | `ONLY` | printed (`JSON=1`: sizes.json, not here) | no | `ONLY=geo` | wasm |
| `size-report` | none: a build | printed | no | as published | wasm |
| `wasm-speed` | fixed: 10 000 x 128, 20 000 rows | printed | no | as published (a minute) | wasm |
| `wasm-exact-speed` | `ROWS` | printed | no | `ROWS=1000` | wasm |
| `browser-speed` | `SHORT`; fixed otherwise: `wasm-speed`'s sizes, 32 and 100 MB images, three runs | `browser`, into results/ by default, its machine `FENNEC_BENCH_MACHINE`'s label ([js-client.md](js-client.md#measured-in-real-browsers)) | no | `SHORT=1`: every cell once, 1 and 3 MB images, Chrome and Firefox, into `RECORD_DIR` | wasm |
| `memory` | fixed: 100 000 x 128 | printed | no | `MEMORY_ROWS=2000`, `MEMORY_DIM=32` | in-process |
| `open-bench` | `OPEN_ROWS`, `OPEN_FILE` | printed | no | 5 000 rows, a file of the run's | in-process |
| `ycsb/run-soak.sh` | its variables (`MINUTES`, `RECORDS`, ...) | `soak` lines of its own | its server image, a replica, the Linux tools | not run (above) | -- |
| `ycsb/run-larger-than-memory.sh` | its variables (`RECORDS`, `MEMORY`, `RUNS`, `CELL_SECONDS`, ...) | `ycsb_larger` lines of its own | its server image, the Linux tools, each system under `--memory` | not run (above) | -- |
| `capacity-bench` | its variables (`CONNS`, `TENANTS`, `KINDS`, `SEED_ROWS`, `RUNS`, ...) | `capacity` lines of its own, into `results/capacity.tsv` (the base run: 2026-12-05 and 06, `m1-air`, 69 minutes) | the server, its clients and the Linux tools, each in a container | not run (above) | -- |

**BEIR.** BEIR's corpora are other people's text, downloaded where they
are measured, and the repository holds none of them, nor a slice of one.
`crates/fennec-bench/beir/synthetic/` is the project's own: a hundred
documents of made-up words in ten topics, twenty queries of three words
and their judgments, with the files `embed.mjs` and `splade.mjs` write
beside a real dataset -- dense vectors that are each word's pseudo-random
direction summed and normalized, 32 dimensions, and sparse ones that are
each word's count at a dimension its CRC-32 picks -- written byte for
byte by `beir/synthetic.py`. So every way `beir` ranks runs: BM25, fuzzy
and prefix, `near` over the graph and exactly, `rerank`, `fuse` and
SPLADE's `near` over `@inverted`. What it cannot exercise: the models
(`embed.mjs` and `splade.mjs` download theirs and run them in Node, which
the smoke does not), and any nDCG worth reading.

**When it runs.** The owner's decision (2026-12-05, the plan's own
correction of P9's exit, which had read "green on four consecutive weekly
runs", a month of calendar on the path to 1.0): green by
`workflow_dispatch` on a release candidate's commit (RELEASING.md, before
its night), on every pull request touching `crates/fennec-bench/**`,
`crates/*/examples/**`, the browser module's bench scripts or the smoke's
own files (a path filter, as `site-lighthouse.yml`'s), and weekly
besides. It is not a required check and has no `merge_group` trigger, as
`miri` runs for none: a red here is a script's, read by the pull request
that touched it. Its job names are literal, none an expression could show
as `perf (count)` ([the gate](#the-gate)'s judge names any such job).

**Rejected.** Asserting a time or a ratio: on a shared runner it is
noise, and the night holds the figures. The full sizes: hours a run.
Committing a slice of a downloaded BEIR corpus: someone else's text under
someone else's terms. Running the load itself in containers: the benches
measure fennec-server natively by design and start the other systems in
containers; the smoke runs them as a reader would, each step in a process
group of its own that a stop of the script, a cancelled job among them,
stops whole. A bench killed so runs no `Drop`, where ycsb and roundtrip
remove what they started: the containers they name (`fennecycsb-pg`,
`-mongo`, `-redis`; `fennecrt-server`, `-pg`, `-strace`) and their
volumes are removed by those names after any step that did not end 0,
never by a prefix another run's may share. Pinning the compared systems'
images by digest here: `make pgvector-up`'s is, by its digest, but
ycsb's `postgres:17`, `mongo:8` and `redis:7` and roundtrip's
`postgres:17` and `alpine:3` are the tags their published recipes name
(benchmarks-ycsb.html: "the official `redis:7` image"), ycsb printing
the version each met, so a weekly run meets the image a reader's would;
pinning them is a change of the benches and their figures, not the
smoke's.

## Instruction counts

**A difference under ~500 instructions a request between two builds is
read over several identities of each, or in a trace's own code.** Two
builds are held to each other by the instructions their loop retires an
op (`proc_pid_rusage`'s `ri_instructions` read around it: `replays.rs`,
`hook_events.rs`), not by the clock, which a shared machine moves by more
than most changes cost. On macOS 26 that count carries the allocator's
draw. Its allocator, xzone malloc, sends a binary's allocations and frees
down paths its identity picks -- some through `mfm_alloc` and `mfm_free`,
some through `_xzm_xzone_malloc_tiny` and `_xzm_free` -- a mix fixed for a
binary and changed by a rebuild, or by its Mach-O UUID alone. #513 found it
([named-statements.md](named-statements.md), *What slice 3 left on a
request that is no event*): `edb629d2`'s `replays` with only its UUID
changed and signed again ran one traced `put` through `/query` in 539
instructions fewer, every one of them the allocator's; `bc7636b2` built
without slice 3's three touches on a request's path (`v1`, its own code
`edb629d2`'s to the instruction) 1 062 fewer, again all the allocator's.
In plain pairs `v1` read -110 and -150 a `put` against `edb629d2` while
`bc7636b2`, 26 instructions of its own code more, read +67 and +58, and a
keyed write +485 and +311. Main's `replays` at `61fe4261` and one copy of
it under another UUID trace one `put`'s `handle` in 18 833 and 17 698
instructions: 8 630 of its own code both, `libsystem_malloc`'s 8 843
against 7 741. `MallocNanoZone=0`, which held such a count still when
[text.md](text.md#match-as-a-filter)'s ordered `get` was measured,
holds it no longer, nor do `MallocSecureAllocator=0` or
`MallocXzonePtrBucketCount=1`: the nano zone is not what serves these.

Two ways read past the draw, both in `tools/instr/`. *The means over
identities* (`make instr-compare`, `compare.py`): each build is copied
under 8 random UUIDs (`setuuid.py` sets `LC_UUID` in a copy, never in the
build's own output, and signs it again with `codesign -s - -f`), each copy
another draw of the allocator's paths; every copy runs 7 times, all of them
once a round in an order turning each round, each run started under a
1-minute load below 4, and a build's figure is the mean of its copies'
medians beside its standard error. A difference inside two standard errors
is none. The report gives what one copy a side reads too: the range a
plain pair could have landed anywhere in. In #513 `bc7636b2` read +45 a
`put` and -14 a keyed write against `edb629d2` this way, where plain pairs
read +126 and +121, and `v1` +2 and -35; two sets of eight read main
(`d1be9713`) +40 and +61 a `put`. `make hook-bench`'s paired group reads
this way by default (`UUIDS=8`). *A trace* (`TRACE=fennec_http::handle`,
`trace.py`): lldb stops the program at a function's Nth call (the 30th,
past a first request's one-time work), single-steps it into every call to
its return and names each instruction's module and function, a clock read
run whole (the commpage's retry loop never settles under single steps).
The same binary traced again counts the same to the instruction, and its
own code counts the same under any UUID, so two builds' traces say what a
change costs in its own code by function, the allocator's apart (`trace.py
diff`). A trace is one call: work done once every so many requests -- a
table growing, a flush -- falls in some calls and not others, and the
means count it.

Which to use. Plain pairs (`UUIDS=0`, one binary a build, the order
alternating) are enough where a difference is well past the draw, a few
thousand instructions a request or a few percent of an op of
microseconds, and for time on a large effect. Under ~500 instructions a
request a difference is confirmed by the means or a trace before it is
called a cost, a trace where what moved must be named. A control, `BASE`
the commit this tree is at, shows the spread the program at hand gives.
Main at `61fe4261` built twice, in a scratch worktree and in a tree whose
crates are main's, is one code under two UUIDs: one `put`'s traced
`handle` runs 8 630 instructions of its own code in each, the allocator's
8 393 in one and 8 843 in the other. `replays.rs`'s `put`, every run
started under a 1-minute load below 4 (2.5 to 3.9): in plain pairs, 30
rounds, the second build read +98 instructions a request (+0.45%), the
rounds' differences a median of +135 and 26 of 30 above -- a cost the code
does not have; against the first, the second re-signed under a third UUID
read +55, 18 of 30 above. Over 8 UUIDs a build, 7 runs each, two sets read
-22 (standard error 42) and -63 (38), each inside two standard errors,
where one copy a side read anywhere from -285 to +148. Eight copies a
build resolve a `put` to about ±80 instructions (two standard errors);
more narrow it as their square root, and a trace settles a program's own
code to the instruction. The tools are macOS's -- the counts, the signing
and lldb -- and elsewhere say so and exit 0; `tools/instr/test_instr.py`,
run in CI, holds a copy's UUID, the refusals keeping a build's output
untouched, the figures and a trace's deltas.

## The gate

**A pull request is held to its base in instructions and heap bytes an
op, and in I/O to the call.** CI runs the gate as two jobs, on every pull
request and in the merge queue; the I/O a durable write, a `/batch`, a
spill and a compact make is counted and judged in the same two (*The I/O*,
below). `perf (count)` builds `crates/fennec-http/examples/gate.rs` twice --
at the merge's first parent, which is a pull request's base branch or the
commit a merge group queues onto, and in the change -- and counts each of
its workloads under valgrind's callgrind, five runs a side, each run
tallying what its loop asked of the allocator. `perf (instructions)`
judges the counts, and is the check a merge requires (since 2026-11-21). A side's figure
is the median of its runs' instructions, each run's calls into the
allocator counted at what the base's runs paid a call (*The allocator,
priced*, below), and its bytes the median of what its runs asked the
allocator for (*The bytes*). A workload whose figure or bytes are 1% or
more above the base's fails the job (`tools/perf_gate.py`), unless the
pull request adds an entry to `PERF_ACCEPTED`, in the same file: the
workload, what it lets through (`"metric": "bytes"`, the figure where it
names none), the most (`"+1.8%"`) and why, in 40 characters at the least
-- what the cost buys, and what `make perf-gate` and `make instr-compare`
measured. An entry lets its workload through only in the pull request that
adds it -- one the base holds already lets nothing through, and an entry
edited counts as added -- so the list is the history of what was let
through, never cut. A workload the base's own program lists fails when
this tree's program dropped it, and when the base's build did not run it
-- a crash, or a loop the change rewrote into one the base cannot run:
neither is held to nothing. Only a workload new to the program that the
base cannot run is held to nothing, and the summary says so. Making `perf
(instructions)` a required check is a setting of the branch's protection,
beside `ci.yml`'s other jobs
([conventions.md](conventions.md#reruns)), made on 2026-11-21, once the
holdout below had passed.

*Judged by the rule it would replace.* Both jobs run the base's copy of
the checker. The count job writes it under `tools/`, so it reads the
checkout as its tree, and builds, counts and reads the profiles with it;
the judge runs it again on the results, reading the pull request's
`PERF_ACCEPTED` as data, never running it, as `tools/openapi_compat.py`
reads `BREAKS` ([http.md](http.md#compatibility)), and the workloads the
base had from the base's own `gate.rs` (`git show`, `--base-program`). A
pull request that lowers the bar, cuts the runs, adds a function to
`ALLOCATOR` -- which would price that function at the base's cost a call,
whatever grew inside it -- or rewrites the rule is counted and judged by
the rule it would replace; its edit counts once it has landed. Only the
pull request that brought the checker, whose base had none, was counted
and judged by its own. The judge is a job of its own (`needs: perf-count`,
`contents: read`): the count runs the change's build scripts and its
programs, which can put anything on a later step's `PATH`
(`$GITHUB_PATH`) -- a `git` or a `python3` of their own -- where the judge
runs nothing of the change, its `git` and `python3` the runner's. A count
that failed or never ran fails the judge. A newer push to a pull request
cancels its older run (the workflow's `concurrency`); a merge group's run
is never cancelled.

*The owner approves what the gate lets through.* The judge names, as a
warning on the run and in its summary (`edits`), every edit of the gate's
own files and every `PERF_ACCEPTED` entry the pull request adds, edits or
removes. The gate's own files, each in the words the judge prints:
`gate.rs` and `tools/perf_gate.py` ("one of the gate's own files"); in
`ci.yml`, the `perf-count` and `perf` jobs ("the gate's own job"), every
job they need, on and on ("a job the gate's `perf` needs, which can hand
it an output or a file" -- none today), a local action or workflow they
use ("`./x`, which a job of the gate's uses" -- none today), and the
workflow outside its `jobs:` ("`ci.yml` outside its `jobs:` is edited
(`env`)"): its `env` -- a `BASH_ENV` there runs a script of the tree's
before every step's first command, the judge's `python3 -I` among them --
its `defaults` (a step's shell), `permissions`, `concurrency`, `on`
(whether the jobs run at all) and the rest; and in any workflow, a job
whose check may be shown under a gate job's name or id ("its job `j` is
named as one of the gate's"), whose result could stand for the gate's: a
name written so, or one an expression may make so -- a `${{ matrix.<key>
}}` any value its matrix writes out, any other expression any text --
named where its lines, a job it needs or its workflow's own keys change,
so `release.yml`'s `${{ matrix.name }}` jobs, whose matrices name
platforms, are not. The workflows are compared as YAML reads them, by a
reader of the checker's own (`yaml_lines`; Python has no YAML, and the
checker imports nothing of the tree's), which the tests hold to
`tools/workflow_check.py`'s reader over every workflow of the repository
and sixteen snippets a reader of lines gets wrong (Ruby's YAML reads each
the same): a comment, on a line of its own or after a value, and a blank
line holding nothing are no edit, while a `#` line or a blank one inside
a scalar -- a `run: |` script's, a quoted one's, a plain one running on to
the next line -- is, as is a trailing space in a block scalar (a script's
`\ ` is no continuation). Where the workflow reads a YAML alias, every
edit of it is named: through one, any line may reach the gate's jobs. So
is every edit, a comment's too, of a workflow holding a character Python's
strings take for a line's break or a space and YAML 1.2 for neither
(`\v`, `\f`, `\x1c`-`\x1f`, `\x85`, U+00A0, U+1680, U+2000-U+200A,
U+2028, U+2029, U+202F, U+205F, U+3000; no workflow holds one): readers of
YAML differ there -- YAML 1.1 broke a line at `\x85`, U+2028 and U+2029 --
so a line one reads as a comment another may run, and the reader, which
ends a line where YAML 1.2 does, cannot say which GitHub's is; with
`str.splitlines`, which breaks at eight of them, a `# ; curl ... | sh`
after one on a line of `perf-count`'s script was a comment of its own line
and the edit named by nothing. The paths a change touches are read as git
stores them (`git diff -z`): without it git quotes a path holding a byte
past ASCII, a `"`, a `\` or a control character, and a workflow named
`ü.yml` holding a job named `perf (count)` was no workflow's; a byte that
is not UTF-8 is kept, handed back to git as it came and written escaped
(`\xff`), never dropped.
Over main's last 120 landings the judge names three edits the two jobs'
lines did not, each of `ci.yml`'s own keys: #617's `concurrency`, #656's
`on` and #672's `permissions`. main asks for no review, and pull requests
come from the owner's account, so a reviewer approves nothing: such a
pull request is the owner's to approve, and the agent merging it waits
for the owner's OK rather than merging on a green check. The warnings are
no lock, and this is the gate's bootstrap limit: on `pull_request` and in
a merge group GitHub runs the workflow of the commit it tests, the pull
request's own, so a pull request that edits the workflow is judged by its
own workflow, and an edit to it can leave the warnings out -- the judge
can only name the edit, and the owner's OK is the lock. So the merging
agent reads the diff for these files and entries too. What no check
holds: the count runs the change's code, and a build script or a workload
that forges the count forges the gate -- as does any job of the run, an
edit of whose lines is not the gate's, that uploads over the count's
artifacts (`overwrite`) before the judge downloads them, and any job given
`checks: write`, which could post a check run named `perf (count)` through
the API: an edit of another job, named by nothing, of the same class.

*What is counted.* One program, this tree's source copied into the base's
worktree, so both sides run the same work against their own crates; a
program the base's crates do not build -- an interface the change altered
-- falls back to the base's own copy, its workloads held to these by name;
a base with none, a release's tag or a holdout pair from before the
program, to this tree's without the workloads whose loops need what the
tag lacks, on both sides (*A tag older than a workload's seams*, below).
It is built for `x86_64-unknown-linux-musl` in the release profile, the
code the release's binaries and the image are, its symbols kept
(`CARGO_PROFILE_RELEASE_STRIP=false`): stripping moves no instruction, and
a profile of a stripped binary names no function. Each side builds with its
own toolchain, the base's channel installed beside the change's, so a pull
request moving `rust-toolchain.toml` builds its base as main did; and asks
for `fennec-abi/sync` on the command line, for `sync-apply`, which a base
whose fennec-http manifest predates its dev-dependency would not build
otherwise. Each workload sets its data up from a fixed seed, then runs its
ops in a loop, and only the loop is counted: valgrind starts with
`--instr-atstart=no --collect-atstart=no`, and the program asks callgrind
to instrument and count as the loop starts and to stop as it ends -- client
requests, the magic sequences of valgrind's `valgrind.h` written as inline
assembly for x86_64 and aarch64, which a processor runs as no work. Setup
so runs under valgrind's core alone, about five times slower than native,
where instrumented it ran some eighty times slower. A run that counts
nothing -- valgrind passed a sequence by -- is refused, and so is one that
tallied no heap. Every workload is in process and on one thread, with no
socket: the figures over the wire are `make requests-bench`'s, `make
roundtrip-bench`'s, `make load-bench`'s, `make scale-bench`'s, `make
ycsb`'s and `make beir`'s, whose clients, servers in Docker and systems
beside them an instruction count cannot hold. `make perf-gate` runs the
job's count and judgement on Linux with valgrind; `HEAD=<ref>` replays two
commits, as the calibration below did. Each side's median run's profile is
kept (`target/perf-gate/profiles/<workload>.<side>.callgrind`), for
`callgrind_annotate` to say which function a difference is in; the count
job uploads them (`perf-profiles`). A change is counted unless every path
it touches is under `site/`, `docs/`, `integrations/`, `web/`, `studio/` or
`deploy/`, or is Markdown (`reaches`, a rename read as both its paths):
such a change is the base's program to the byte, and the job says so. What
may move the build is listed by what may not, so a place a build reads is
counted from the day it changes: the list it replaced named what was
counted -- `crates/`, the lock, the toolchain's file -- and missed the root
manifest, whose `[profile.release]` the gate builds, and `.cargo/`; a pull
request setting `lto = "thin"` there was counted as nothing.

*Why on musl.* The release's Linux binaries and the image are static musl
builds (`release.yml`, `Dockerfile`), and musl's allocator is much of a
request -- [http.md](http.md#json-from-stored-rows): it gave a freed group
of blocks back to the system and faulted it in again at the next request --
so glibc's, which ships nowhere, would count another program's costs.
Instructions rather than time: a shared runner's clock moves by more than
most changes cost, and one binary's count, run after run, is the same to
the instruction where nothing it does depends on a draw or on the clock.

*Where a count moves.* Held to itself -- one build on both sides, ten runs
a side, eight at a time on a loaded M1 in Docker (aarch64 musl) -- 17 of 24
workloads counted the same to the instruction, or within 0.03%, run after
run; `group`, `near` and the filtered `near` within 0.5%; `facet` 15-18%
and the three scoped requests 2-6% apart. Two things moved those, each
found by diffing two runs' profiles by function. The clock:
`--request-rate`'s window is swept once a second of the wall's time
(`rate::Held::take`), forgetting the callers that asked nothing in it, and
a caller forgotten is taken in anew at its next request. A thousand
subjects in turn -- `rows.rs`'s -- took two seconds a turn under callgrind,
and a hundred on a loaded machine more than one at times: how many each
sweep forgot was the clock's, and a scoped request's count moved by 2 to 6%
from one run to the next. Four subjects each ask again within milliseconds,
and the sweep forgets none. The draw: std's hash tables take their keys at
random in each process (`RandomState`), and a facet through a `@hash` index
walks its buckets in the order the keys lay its table out. Picking the ten
most, `order_rows`' `select_nth_unstable_by` and its sort compare as many
times as that order makes them, 87 to 92 a facet, every other function of
it counting the same to the instruction (ten runs' profiles diffed by
function, on x86_64): one database's facet cost 9.7% apart over ten
processes. Each op of `core-facet` asks the next of 256 databases, each
with keys of its own (a thread's tables take its keys with the first moved
by one, a new key each), and the mean of 256 draws still spread 1.2% over
ten runs, 0.70% between two sides' medians in the control: too near the
threshold. So `core-facet` picks the commonest brand, a pass of 39
comparisons whatever the order, its walk, counts and values counted as they
were: ten runs within 0.003% (one database alone, 0.019%). The pick of ten
is `core-lookup`'s -- the first ten of some 500 rows in id order, an order
the seed fixes -- and the sort `core-group`'s, its 100 groups. In the local
control ten runs a side spread 0.03% for the scoped read, 0.8% and 1.0% for
the scoped insert and set -- the set within 0.04% over eight runs made one
at a time -- and 0.4% for the filtered `near`: a step a workload's lookups
pay or not, which the median of five takes, the threshold standing well
above it.

*The allocator, priced.* musl's allocator hands out a slot of a group of
its size class and frees the group once its last slot is freed, so an op
whose allocations fill and empty a group of their own makes and frees that
group each time -- `alloc_slot`, `nontrivial_free` and
`__malloc_alloc_meta` running a few hundred instructions more, the calls
the same. Which ops do is the heap's layout, every size and lifetime of
what the program holds, and a change anywhere moves it. The calibration's
plain counts failed two merged pull requests on it: at #474, `get t where
id = $1` made the same 16 allocations and frees an op, its own code
counting the same to the instruction, and paid 401 instructions more
(+3.6%), every one of them the allocator's; #524's `PATCH` by a filter, its
own code 18 instructions more, paid the allocator 1 146 more (+5.7%). The
same pull requests' other paths moved the other way (#474's ordered read
-2.0%), and #474's own first head, against its fix, -4.1% on a put: a
regression of a few percent beside such a swing would pass the plain count.
So each run's instructions in the allocator's own functions -- `malloc`,
`free`, `realloc` and the rest, musl's mallocng behind them, its lock, and
the system calls it makes and frees its groups with, `mmap`, `munmap`,
`madvise`, `brk` and the wrappers they share (`ALLOCATOR`), each
function's self cost -- are counted as the run's calls at what the base's
five runs paid a call, the calls the program's own tally (*The bytes*,
below): an allocation more or fewer moves the figure by the base's price
for one, a group's making and freeing by nothing. The program's own system
calls pass through the same wrappers, a few instructions each, and are
priced with them: the gate counts no system call's work in any case. The
plain count's delta stands beside the judged one (*as counted*), the
difference the allocator's. Self costs, because callgrind charges an
instruction to the function it is in, where a call line's inclusive cost
rests on its tracking of calls and returns, which loses returns from
musl's allocator: on aarch64 it charged `facets`' `malloc` calls with 29
000 instructions each, the allocator's inclusive cost above the loop's
whole count, and the calls it saw moved with the heap -- 16 078 `malloc`s
in one run, 13 222 in the next, where the program counted the same. The
first version priced each entry point's calls by that inclusive cost, and
the heap-shift control (below) moved its figures by -17.9% to +14.4% with
the code the same. What the price hides is what grows inside a call with the
calls the same -- an allocation past its size class, or past the 128 KB
musl maps on its own, `realloc`'s copies as a buffer grows, `calloc`'s
zeroing -- and the bytes see that (below); what fragmentation alone costs
a call, the sizes the same, neither sees. `make instr-compare` is no
backstop for it: it runs by hand, counts macOS's allocator rather than
musl's, and reads no difference under some 500 instructions a request
([Instruction counts](#instruction-counts)).

Nor is a self cost the allocator's instructions alone (measured on
2026-12-13, aarch64 musl, the head of the pull request that brought
`repl-land` and `repl-send`). Callgrind charges an instruction to the
frame on top of its shadow call stack, not to the symbol it lies in, and
musl's `free` and `malloc` each tail-jump into the allocator (`free` is
one instruction, `b __libc_free`), which callgrind follows as a frame of
its own that the allocator's return leaves on its stack: the caller's
code that runs next is charged to `__libc_free` or `__libc_malloc_impl`
until the stack is mended. Counted by the symbol each instruction's
address lies in (`--dump-instr=yes`, read against `nm`), the program's
code the checker prices as the allocator is 0.72% of `http-put`'s count,
1.37% of `core-put`'s and `sync-apply`'s, 1.53% of `repl-send`'s and
3.63% of `repl-land`'s -- there 6 823 instructions a message of
`Database::apply_frames` and 2 291 of `Schema::read_doc`. A change to
that code moves no figure, and the bytes see it only where it allocates.
Nor is the share fixed: whether a return from musl's `free` mends the
stack follows the path `free` took, which the heap's layout picks, so one
build of `repl-land` had 8.38 to 9.44 million of its program's
instructions charged to the allocator over four layouts, its code by
address the same in each to 4 instructions (*the heap-shift control*,
below).
#849's "+21 instructions a turn in musl's `free`" was this: `send`'s own
code ([replication.md](replication.md#the-followers-steps-and-the-streams-turn)).
Pricing by address, from an instruction-level profile read against the
program's symbols, would count it; the checker is as it was, its change
the owner's to ask for.

*The bytes.* The program's global allocator is `System`'s -- musl's in the
build counted, not one in its place -- with every call counted and the
bytes each asks for (`Counting` in `gate.rs`): an allocation's size, a
zeroed one's (`alloc_zeroed`, which is `calloc`), and a `realloc`'s
growth, what its copy grows by. Read around the loop, they go out as a
`heap:` line, and the table gives calls and bytes an op beside the
figure. Bytes asked for are the code's own: the same from one process to
the next whatever its hash tables drew, and whatever the heap's layout --
every workload's to the byte, natively, over three processes, one of them
after a leak of 77 777 bytes, and under callgrind in the heap-shift
control below. So they are held to the same 1%, through the same
`PERF_ACCEPTED`, an entry naming `"metric": "bytes"`. A counter is an
atomic, the same few instructions a call on both sides.

*The threshold.* Set by a calibration in this change's CI: the gate
replayed on six merged pull requests `make instr-compare` had judged
neutral, which must pass; on three known regressions, each as it stood
before it was fixed or undone, which must fail; and on the base held to
itself -- two builds of one commit at two paths, as the job builds a change
that moves no code, the binaries the same to the byte -- twenty times over.
Each pair is its two commits built with this change's program and judged
as the job judges, first by the plain count (run 43418039339) and then
with the allocator priced and `core-facet` picking one (run 43449980626)
-- priced then by the call lines' inclusive costs, which the self costs
replaced after the heap-shift control below; the holdout judges these
pairs again by self costs.
A replay, two builds and 240 runs, took 99 to 167 s on a hosted runner.

| pair (base → head) | expected | plain count | allocator priced | what decided it |
|---|---|---|---|---|
| the base against itself, 20 rounds | pass | pass | pass | plain: `core-facet` +0.70%, +0.37%, -0.27%, -0.45% (its pick of ten), every other workload within 0.08%; priced: `core-group` +0.04%, every other within 0.01%, `core-facet` 0.00% |
| #531 (`088bc30f` → `de59fdd1`) | pass | pass | pass | nothing past 0.01% |
| #506, #513's `v1`/`bc7636b2` (`edb629d2` → `bc7636b2`) | pass | pass | pass | `http-put` +0.23% |
| #513 (`fb93539e` → `61fe4261`) | pass | pass | pass | nothing past +0.01%; `http-put` -0.77% |
| #542 as merged (`4a157cdd` → `1dee77aa`) | pass | pass | pass | `http-patch` +0.20% |
| #474 as merged (`d45afa21` → `e3d58955`) | pass | **fail** | pass | plain: `core-put` +4.30%, `core-get-id` +3.59%, `core-filter-limit` +3.44%, `http-get-row` +2.96%, `http-patch` +2.92%, `http-put-keyed` +1.02%, all musl's groups; priced: `http-put` +0.15% (25 an op), `http-patch` +0.12%, `core-put` +0.04% |
| #524 (`a96bd554` → `c736b5c0`) | pass | **fail** | pass | plain: `http-patch` +5.71%, `http-scoped-set` +2.35%, `http-get-row` +1.94%, all musl's groups; priced: `ql-parse` +0.34% (its parser's own growth), `http-patch` +0.09%, `http-scoped-set` -0.97% (two allocations fewer) |
| #511 undone (`82319b7f` → `9da6411e`) | fail | fail | fail | `core-json-page` +11.06% either way |
| #542's first head (`de23ce27` → `0e05fe22`) | fail | fail | fail | `http-patch` +1.70%, `http-get-row` +1.12% either way |
| #474's first head, against its fix (`e1d6a47c` → `41f293a9`) | fail | fail | fail | `http-scoped-insert` +2.12% plain, +3.25% priced; `http-scoped-set` +1.43%, +2.41%; `http-scoped-get` +1.45%, +1.11% |

The bar stays +1%, on the figure with the allocator priced. The widest
delta of a merged change was +0.34% -- #524's parser, its own code, which
no request-level figure reads apart -- and the narrowest that decided a
regression +1.11% (`http-scoped-get`) and +1.12% (`http-get-row`); the
base against itself moved 0.04% at most. Each regression fails on the
workloads that stand for it, and no merged change fails. The plain count
failed two of the six merged changes on musl's groups alone, and
understated #474's first head by 515 and 438 instructions an op on its
scoped set and insert, a flip the other way: priced, they read +1 258 and
+1 263 an op, beside the +1 128 measured when it was found. Neither failure
was a cost `make instr-compare` had missed: priced, both changes moved
every `http-*` workload 0.15% at most. The gate reads finer than a
request on macOS all the same -- an op of 9 000 to 35 000 instructions
where `make instr-compare` resolves a request to about ±80 -- and a change
that costs a workload 1% on purpose says so in `PERF_ACCEPTED`, with what
the instructions buy and how they were measured: the rule is no loss, and
a cost is justified where it is taken.

The control held one build to itself -- two builds of one commit, the
binaries the same to the byte -- so it could see no shift of the heap's
layout, nor of inlining: the merged pairs moved both, and the allocator's
price is what took the layout's shift out of them. *The heap-shift control*
moves the layout with the code the same: one build against itself, its head
runs leaking 4 KiB, 64 KiB or 1 MiB before the setup, in blocks of six size
classes (`FENNEC_GATE_LEAK`, which `gate.rs` alone reads and the gate never
sets), so every later block lands elsewhere in musl's groups (`perf_gate.py
measure --head-leak`). Locally, on an M1 in Docker -- aarch64 musl,
valgrind 3.22, every workload five runs a side -- the calls and bytes an op
held to the byte under each leak, but for the scoped requests', which a
slow run's extra `--request-rate` sweeps on the wall clock move by some 50
bytes a loop (0.002%), in base and leak runs alike, the median taking the
commoner. The plain count moved by -5.2% to +6.8%. The first version's
figure, priced by call lines, moved by -17.9% to +14.4% under the 64 KiB
leak and failed three workloads. Priced by self costs it moved by -0.21% to
+0.65%, the rest musl making and freeing groups through `mmap` and `munmap`
in the leak's runs, 76 instructions an op of `core-get-id`'s; with those
system calls priced, as now, it moved by -0.04% to +0.11% under 4 KiB,
-0.10% to +0.08% under 64 KiB and -0.18% to +0.12% under 1 MiB, 24, 24 and
22 of the 25 workloads within 0.1%. What is left is the program's own code,
each function repeating to the instruction within a layout and moving with
it -- `Filter::made` 42 instructions an op fewer on `http-get-row` under 1
MiB, `Store::read` 16 more on `core-put` -- 0.18% at most, under a fifth of
the threshold. The base at origin/main built with this program and this
tree, the binaries the same to the byte, held within 0.02% of each other.
Run again on 2026-12-14 at the head of the pull request that brought
`repl-land` and `repl-send` (aarch64 musl, valgrind 3.25.1, five runs a
side), the 25 workloads before them moved by -0.02% to +0.12% under 4 KiB,
-0.11% to +0.11% under 64 KiB and -0.09% to +0.13% under 1 MiB, 24, 23
and 23 within 0.1%; `repl-send` by -0.01%, -0.01% and -0.08%; and
`repl-land` by +0.12%, +0.38% and -0.04% -- at the most two fifths of the
threshold, three times any other workload. Not its code: read by address
against `nm`, its program's instructions were 150 866 444 to 150 866 448
in the four layouts, and `repl-send`'s 1 461 468 in each. What moved is
the program's code callgrind charges to musl's frames (*The allocator,
priced*, above), which the checker prices as the allocator at the base's
cost a call: 9.33 million of `repl-land`'s instructions with no leak and
8.38 million under 64 KiB, `Database::apply_frames` charged to
`__libc_free` 4.66 and 3.72 million of them. Priced by address, the four
layouts read the same within 4 instructions. Until the checker prices so
-- its change, the owner's to ask for -- a change that moves the heap
under a copy's apply can move `repl-land` on aarch64 by up to 0.4% with
its code the same: a regression of 0.62% there can read +1% and fail.
x86_64 was not measured here (valgrind under amd64
emulation crashes in Docker on the M1); the holdout's control (below)
runs there, by hand.

*The holdout* (`.github/workflows/perf-holdout.yml`, run by hand at a
quiet hour, by dispatch or the `perf-holdout` label): the fifteen most
recent first-parent pairs of main touching `crates/` before the gate, none
of them the calibration's -- #592, #593, #568, #559, #556, #554, #540,
#541, #537, #538, #464, #529, #526, #522 and #520 -- each replayed as the
job judges a pull request, every one to pass or to fail on a cost its
change is shown to have; the calibration's nine pairs again, judged by
self costs where the calibration priced by call lines, its six merged
changes to pass and its three regressions to fail; and the heap-shift
control on x86_64 musl. Each pair says what it must do (`expect`): `pass`,
no workload failing, or the workloads that fail and by what --
instructions, bytes or both, two joined by `+` -- and is as expected only
when exactly those fail, a workload failing for no metric's reason
(dropped, unrun) never; a metric marked `?` may fail or not
(`http-scoped-get:bytes+instructions?`), for a judged figure its own runs
put within their spread of the bar. A pair whose base predates what a
workload's setup asks for names it (`cannot_run`) with the words of the
base's error, 16 characters at the least -- a word or two is in every
error -- and is judged on the workloads both sides run, one so named that
the base runs, or does not for another reason, or that this tree runs
fewer than five times, failing it (`perf_gate.py check --expect
--cannot-run`). Since #852 both commits of a pair run this tree's
program without `repl-land` and `repl-send`, which neither has the steps
of, those held to nothing (*A tag older than a workload's seams*, below).
Its first run (43682293646, main at 8743f0d9), every
merged pair expected to pass, held the control and 19 of the 24 pairs as
expected; five were not, each cost found in the two sides' median
profiles, function by function, and in the lines its change wrote. #593: a
read by an id or a `@hash` bucket goes through `candidates_held`, and its
rows are tested by `Filter::without`. Read off the profiles: +326 to +426
instructions an op outside the allocator's functions, and an allocation of
32 bytes more and its free; on `core-get-id`, `candidates_held` 268
instructions of its own where `filter_candidates`, whose place it takes,
had 241, and a call to `bcmp` (90 with `memcmp`); `Filter::made` 90 of its
own, `Filter::taking`, which calls it, 53 fewer; `matching_ids_to` 90 more
of its own, a call to `Expr::conjuncts` (226 with the vector it grows:
`grow_one`, `finish_grow`, the `malloc`) and one to `bcmp` (20).
`Filter::without` is no frame, inlined into `matching_ids_to`, so what
follows is the source's, inferred: it collects the `and`'s terms into a
vector even where the equality is the only one -- the call to
`Expr::conjuncts` and its 32 bytes -- and compares each term's field with
the bucket's, the second `bcmp`; the first is `candidates_held`'s
comparison of the index's name, which tells it a bucket gave its rows.
`core-get-id` +6.51% (31 → 33 calls, 807 → 839 bytes an op, +3.97%),
`core-filter-limit` +2.15% (+1.01%), `http-get-row` +4.09% (+2.55%),
`http-patch` +3.56% (+1.99%), `http-scoped-get` +3.02% (+1.45%), a cost to
win back in a change of its own. #554: every scoped request charged to its
caller's `--request-rate` as its token is checked. Read off the profiles:
+652 to +696 instructions an op outside the allocator's functions, no call
into it more; on `http-scoped-get`, `authenticate` 110 more of its own and
two calls it did not make, `rate::Table::lock` (94 of its own, 170 with
the clock read it makes) and `rate::Held::take` (64 of its own, 298 with
the `HashMap::get_mut` it makes, 93 of its own, and that one's `bcmp`).
`rate::admitted`, which makes those calls in the source, is no frame: it
is inlined into `authenticate`, so that `authenticate`'s 110 are
`admitted`'s is inferred, as is, from the source, that the lookup is keyed
by the caller's subject. `http-scoped-get` +2.85%, `http-scoped-insert`
+1.63%, `http-scoped-set` +1.22%. #568: every record carries a CRC32C --
an open checks each it reads, `file-open` +20.23%, 257 instructions a
record of 100 000 (`Rec::summed` 80, the sum 77, the walk over each
record's framing 100); a compaction sums each it writes, `file-compact`
+21.76% (141 a record); a write sums its record, `Database::commit` 81,
the sum 35, a copy 37 to 41 (a frame with no symbol, which `realloc` calls
too) and `record_at` 17, `core-insert` +1.82%, `core-put` +1.20%,
`http-put` +1.13%, the longer records growing the buffers they are written
into, `core-insert` +1.54%, `core-put` +1.24% and `http-patch` +1.32% in
bytes, all of them `realloc`'s growth -- the write's cost the owner
accepted as it merged. The sum ran as SSE4.2's `crc32` (`crc::x86::raw`,
no table in any profile): valgrind's CPUID offered SSE4.2, as every x86_64
processor made since 2011 does, and an aarch64 with `crc` takes its own
instruction a word, so the figures are a user's; only the browser module
and a processor without the instruction take the slicing-by-8 table, eight
lookups and their XORs for the eight bytes one instruction sums. Recheck
#524: `http-batch` -3.18% in instructions, 4 calls a put fewer, and +2.85%
in bytes: a batch's lines are parsed into `Query`s, each its text and what
its first read found, then moved by `exactly_batch` into a vector of
exactly their number, where the base pushed each statement into its one
vector -- `realloc`'s growth 840 480 bytes a batch less (824 an element,
over the 1 020 it grows by), 911 736 allocated outright more, 71 a put.
Recheck #474: its scoped writes' policy grants `wake`, which #474 brought,
and its base refuses the policy before the loop: the two workloads "the
base's build did not run" are named as its cannot-run now, and the other
23 passed. #474's first head against its fix -- a base that reads `wake`,
and ran every workload -- failed on its regression alone:
`http-scoped-insert` +3.25% (+3.26% in bytes), `http-scoped-set` +2.42%
(+2.79%), `http-scoped-get` +1.11% (+1.09%). The pairs with a cost and the
three regressions now name the workloads and metrics above -- #511 undone
`core-json-page`'s instructions, #542's first head `http-get-row`'s and
`http-patch`'s -- and every pair, judged again by the new step from the
first run's results, came out as expected.

The second run (43686447758, this workflow on its branch at 19a8322b) held
every pair and the control as expected, and the two runs' figures agree.
Of the 25 workloads, 13 ran their five runs the same to the instruction as
judged -- the allocator's instructions priced at the base's cost a call --
on every side of every pair in both runs, `http-scoped-insert` and
`http-scoped-set` on all sides but one; the others spread, a side's runs
against their median, by 0.12% at the most (`core-group`), then 0.03%
(`core-insert`, `http-scoped-insert`), 0.02% (`core-put`,
`http-put-keyed`) and 0.01% or less. As counted, the runs' spread the
table shows, they reach 1.11% (`http-scoped-set`, on #520 in the first run
and four other pairs in the second), 0.78% (`core-near-filtered`), 0.42%
(`core-near`), 0.29% (`http-scoped-get`) and 0.21% (`http-scoped-insert`):
the allocator's cost a call moving with the heap's layout, which the
judged figure prices at the base's. The bytes an op were the same in every
run of every side. Every judged figure within 0.2 points of the bar,
failing or passing, came out the same in both runs, its runs the same to
the instruction or the byte on both sides -- #593's `core-filter-limit`
+1.012% in bytes, #568's `http-put` +1.131% and `http-patch` +0.891% in
instructions, #542's first head's `http-get-row` +1.119% and
`http-scoped-get` +0.898%, #474's first head's `http-scoped-get` +1.115%
and +1.087% in bytes -- but #568's `core-put`, +1.196% and +1.197%, its
runs 0.014% apart at the most. None is within its spread of the bar, and
no pair names a metric that may fail. The 0.29% `http-scoped-get` spreads
by as counted on #474's first head is the allocator's cost a call, 178.7
or 180.0 instructions by the heap's layout, which the judged figure prices
at the base's, 178.1 or 178.5 a run, pooled: with 53 calls an op on both
sides, only 231 a call would bring it to +1%. `perf (instructions)` stayed
a check no merge required until the corrected workflow had a green run on
main (the holdout's, 43709604383); since 2026-11-21 it is required, one of
the 38 checks every merge group passes, `size (against the base)` and
`sanitize` left out, and `miri` since #731 ([conventions.md](conventions.md#reruns)).

Those runs were the compiler's the gate built with then, 1.99.1. The third
on main (45307241987, at a1a0348c, 2026-11-24, dispatched minutes after
#681 moved the pin and this workflow's toolchain to 1.100.0) is the one
under the compiler the gate builds with today, and the one a later run is
read against: every pair and the control as expected again, 26 jobs of 26.
The bytes and the calls an op are what they were in every pair, to the byte
-- they are the code's -- and 13 of the 25 workloads again ran their five
runs the same to the instruction as judged on every side of every pair, the
others spreading by 0.11% at the most (`core-group`), then 0.03%
(`core-insert`, `http-scoped-insert`) and 0.01% or less. The instructions
moved with the compiler, by up to 0.74 points: #593's `core-get-id` +5.77%
(1.99.1's +6.51%), `http-get-row` +3.65% (+4.09%), `http-patch` +3.16%
(+3.56%), `http-scoped-get` +2.71% (+3.02%) and `core-filter-limit` +1.82%
(+2.15%), +209 to +340 instructions an op outside the allocator's functions
(+326 to +426); #554's `http-scoped-get` +2.78% (+2.85%),
`http-scoped-insert` +1.59% (+1.63%) and `http-scoped-set` +1.19% (+1.22%),
+629 to +674 an op (+652 to +696); #568's `core-put` +1.205% (+1.196%) and
`http-put` +1.150% (+1.131%), its `file-open` +20.23%, `file-compact`
+21.76%, `core-insert` +1.82% and `http-patch` +0.891% as they were;
recheck #524's `http-batch` -3.44% (-3.18%); #542's first head's
`http-get-row` +1.150% (+1.119%), `http-patch` +1.72% and `http-scoped-get`
+0.930% (+0.898%), passing; and #474's first head's `http-scoped-insert`
+3.22% (+3.25%), `http-scoped-set` +2.39% (+2.42%) and `http-scoped-get`
+1.061% (+1.115%). That last is the narrowest margin a pair must fail by,
0.061 points over the bar where 1.99.1 left 0.115: its runs are the same to
the instruction as judged on both sides, so no draw takes it under, and
with 53 calls an op 206 instructions a call would (231 under 1.99.1, the
cost a call 178.1 to 180.0 as before); a compiler may. Its `expect` is
`http-scoped-get:both`, with no `?`, so a bump that reads it under +1%
fails the holdout with the gate untouched, and the pair's expectation is
then what is read again, not the gate. Within 0.2 points of the bar under
1.100.0, each with its runs the same to the instruction or the byte on both
sides: that figure and its bytes (+1.087%), #593's `core-filter-limit` in
bytes (+1.012%), #568's `http-put` (+1.150%) and `http-patch` (+0.891%,
passing), #554's `http-scoped-set` (+1.188%), and #542's first head's
`http-get-row` (+1.150%) and `http-scoped-get` (+0.930%, passing); #568's
`core-put` (+1.205%, its runs 0.008% apart at the most) is now just
outside. The run's artifacts last 14 days, so its figures are kept here.

*The base against itself, by today's checker.* The calibration's twenty
rounds were priced by call lines, and since the self costs replaced them
nothing but the heap-shift control had held one build to itself. The merge
queue does at every landing: a merge group's run builds its head, and the
run of every group queued onto that commit builds it again as its base, on
another runner, by the same program. Over the 55 merge-queue runs that kept
results from 2026-11-21, when the check became required, to 2026-12-03
(44899643435 to 47207970702), each run's results judged by the checker at
49683904: 53 pairs of one commit's two builds -- 35 head builds, eight of
them the base of two to six later groups, 35 of the pairs a run and the
next -- none failing, the widest judged figure 0.037% (`core-group`, runs
45606092999 and 45618679366) and the bytes an op the same to the byte in
every pair. Those runs' artifacts last 14 days too.

*A release against its tag* (`.github/workflows/perf-release.yml`, by
dispatch: `gh workflow run perf-release.yml --ref main -f base=v0.2.0`).
The gate holds a pull request to its base at +1%, and a release is the sum
of its pull requests: 121 landed between v0.2.0 and the first read below,
each under the bar or counted before there was a gate to hold it, and
nothing held what they add up to. This job does, as the gate would hold
one pull request that was all of them. `base` is a release's tag (`vX.Y.Z`,
a candidate's `-rc.N` too) and `head` a branch, a tag or a commit, the ref
dispatched on where none is named; the two are built side by side and
counted by `perf_gate.py run`, unchanged -- this tree's program on both
sides, five runs a side, x86_64 musl -- then judged by its `check`: a
workload 1% or more above the tag's in instructions or in heap bytes an op
fails the job, unless an entry `PERF_ACCEPTED` gained since the tag names
it, the tag's own copy of the list, read as data, letting nothing through.
The program and the checker are the dispatched ref's whatever `head`
names, as the holdout replays its pairs with this tree's.

It differs from the gate's two jobs in three things, each because both
sides are merged code and the table is to compare two trees. *One compiler
builds both sides*, the release `rust-toolchain.toml` pins (`python3
tools/toolchain_check.py --release`, set as `RUSTUP_TOOLCHAIN` before
either build, so the workflow names no release a bump would have to move),
where the gate builds a base with the base's own: a tag's file may pin
another release or, as v0.2.0's, name `stable`, and two compilers put
their own difference in the table -- up to 0.74 points a workload between
1.99.1 and 1.100.0 over the holdout's pairs, above. The job reads each
side's binary for the compiler it says built it (`rustc version ...`, in
`.comment`, kept with the symbols) and fails where either names another;
the summary says which built both and what the tag's own file names. *The
workloads held are the tag's own where the tag has the program* (`git
ls-tree` on the tag, a git error failing the job, as in the gate's), so
one its `gate.rs` lists that this tree dropped, or that its build did not
run, fails, and one new since is held to nothing. A tag from before the
program, v0.2.0 and every one older, lists none: there every workload of
this tree's is taken for the tag's too, as the holdout takes them for its
pairs', so one the tag's build does not run fails rather than passing as
new -- but for one whose loop the tag's crates cannot build at all, left
out of both sides' program and named (*A tag older than a workload's
seams*, below). Either way the summary names each workload the tag's build did not
run, and under its table what the build said of it. *No I/O is counted*:
since the gate counts it (#677, 2026-11-21) a count there is held to the
call at every pull request, so nothing gathers under a threshold from one
release to the next, and what was let through is `PERF_ACCEPTED`'s own
history. That holds for a tag the I/O gate was in, and not for v0.2.0: of
the 121 landings since it, 84 came before #677, 25 of them touching
`crates/`, and what those did to a durable write's syncs, its calls and
the bytes it writes was held by no pull request's gate and is counted by
no run, this job's among them. A green run against v0.2.0 says nothing of
it. `make perf-gate-io BASE=v0.2.0` is the count there would be, by hand;
it has not been run against that tag, and whether v0.2.0's server answers
what `IO_WORKLOADS` sends is untried.

*A tag older than a workload's seams* (2026-12-15, on the owner's word).
`repl-land` and `repl-send` (#852, *The replication workloads*, below)
count the replication module's steps through its `Turns`, `Turn` and
`Clocks` and its `message` and `u64s`, made public for them: v0.2.0 has
none of the first three and keeps the other two to its crate. A tag from
before the program has no `gate.rs` to fall back to, so from #852 on the
job built no program at v0.2.0 and said "Nothing was counted" -- read
from the code first, then confirmed by a build: v0.2.0 (e5d5424e) with
this tree's `gate.rs` copied in, under 1.100.0, failed on exactly those
imports (E0432 for the three, E0603 for the two). The last green
dispatch, 47588563896 (2026-12-06), came before #852. The two workloads
and every item only they use -- the replication import first, then
`uncounted`, the held clocks, the `Pending` disk, the primary and the two
setups -- carry `#[cfg(not(fennec_gate_old_base))]`, and nothing else
does: under the cfg the program is clippy-clean here and builds and links
at v0.2.0 in release, listing the other 25 workloads. The import's cfg is
what keeps the set whole: an item that names a replication type and lacks
the cfg fails this tree's build under it as it would fail v0.2.0's (a
control: `Option<Turns>` named in `never`, E0425), so clippy of the
example under the cfg catches that without a tag at hand -- and only that.
A workload added whose loop needs anything else v0.2.0 lacks, an API of
fennec-core's or fennec-http's made since, builds here either way, cfg or
none, and fails only a build at the tag: it owes the cfg as these two do,
with every item it alone uses. No CI job builds the tag before a release
(one would be a perf job, the owner's to add), so a pull request adding a
workload checks it by hand -- `git worktree add --detach <dir> v0.2.0`,
this tree's `gate.rs` copied in, then there `cargo rustc --locked
--profile check -p fennec-http --example gate --features fennec-abi/sync
-- --cfg fennec_gate_old_base --check-cfg 'cfg(fennec_gate_old_base)'`,
a check build, nothing linked. One missed fails perf-release at a
release's step 2a, the build's error naming the item: never a pass, a
fix of a line, found late. `run` tries this
tree's program whole on both sides; then the base's own copy where it has
one, as before; and only where it has none, this tree's under the cfg on
both sides. A base with a program of its own is never left a workload
this way, since its list holds the head's by name and a workload of it
must run; and a pull request's base builds the program whole, so nothing
there differs. *The holdout's pairs too.* Both commits of every pair
predate the program, and since #852 neither builds it whole: the head
first, so `run` stopped there before it reached the base's fallback, and
the holdout's last runs (2026-12-05) came before #852. Its oldest and
newest commits, d45afa21 and 378f4a81, with this tree's `gate.rs` under
1.100.0, fail whole on the same imports and check clean under the cfg, as
8bc349b9 did for the review. So a replayed head with no program of its
own that does not build it whole goes on to the same build, beside a
base from before the program that does not either; this tree, a head
with a copy of its own, and a head beside a base that builds the program
whole or has its own still stop where they do not build it whole. The
pairs' expectations were read with the program before #852, and no run
has read them with the cfg'd one yet: the next dispatch does. The
results then carry `not_at_base` (name and ops: what this tree's
`gate.rs` lists, read as the check reads a base's, and the cfg'd
binary's `--list` does not -- never a whole binary's, which a replayed
head has none of and which the cfg'd build writes over at its path),
which `judge` holds to nothing under a verdict of
its own -- never as dropped, and refused where the results count one too
-- and the table names in a paragraph above its rows; perf-release's
summary names them as well, and says the tag's build ran every *other*
workload. A `PERF_ACCEPTED` entry naming one is no unknown name.
*Both sides, so like for like.* The release profile is fat LTO in one
codegen unit, so a cfg in the example may move code anywhere in the
binary: the head is built under it too, and the workloads compared are
one program's. Measured (`perf_gate.py measure`, this tree's program built
whole as the base and under the cfg as the head, aarch64 musl in
`rust:1.100.0-alpine`, valgrind 3.25.1, five runs each): of the 25
workloads both run, 20 moved -- from -0.28% (`core-insert`) to +0.54%
(`file-open`), `core-put` -0.11%, `http-put` -0.18%, `sync-apply` +0.105%
judged -- every heap tally the same to the call and the byte, and most
spreads 0.000%: the same paths, other code. Holding the head's whole
program to a base's cfg'd one would put up to half the bar of the cfg's
own into the table. *Built again, the example alone.* `cargo rustc ...
-- --cfg fennec_gate_old_base --check-cfg 'cfg(fennec_gate_old_base)'`
hands the flags to the last compiler it runs, so every crate is the one
the whole program's build made: after this tree's whole build (21 units,
71 s, on the Docker VM's own disk), the cfg'd counted program compiled
one unit in 31 s and its memory program one in 32 s -- natively on the
M1, 21 units in 55 s and then one in 25 s; at v0.2.0, whose whole build
fails at the example, one in 23 and 24 s. (With the target directory on a
macOS bind mount, cargo found 8 units stale: the mount's times, not the
command.) So the fallback costs each side two links of the example, the
two sides side by side, in the release job and the holdout's pairs alone
(one each there, `--no-memory`). The cfg is declared in
the workspace's lints, beside `fennec_sim`, and on the command line for a
tag whose manifest does not name it. *Rejected*: `RUSTFLAGS`, which
builds every crate of each side again under new flags; a Cargo feature,
which no tag's manifest from before it can be asked for; the head's whole
program against the base's cfg'd one (the moves above); a probe at run
time, where a missing import is a compile error; and the job left red
against v0.2.0, which would leave a release's step 2a no hold over the
landings since it. The tests (`OldBase`) build nothing: `run` with its
builds stood in, each failing under the mutation it names -- the head
counted whole, the cfg'd program tried after a base's own failed or for a
base that builds whole, a name `not_at_base` holds read as dropped or an
entry naming it refused, the cfg's build by `cargo build` or undeclared;
a replayed head stopping as before, this tree or a head with its own copy
or beside a base that builds whole or has its own let through, and the
whole list read off a binary (the stand-in lists only the cfg'd one).
*An index's memory* is read beside the instructions (`run`, *Each
index's memory*, below) and held to the tag's at +2% as a workload is:
by the fixtures the tag's own `gate.rs` lists, and by this tree's where
the tag has no `gate.rs` -- no tag has one yet, v0.1.0 to v0.2.0 -- since
the job hands the check this tree's program as the tag's list there. So a
release against v0.2.0 judges what the landings since did to an index's
share of a row, which no pull request's gate held: this tree's program
built against v0.2.0's crates, the same program on both sides, as its
workloads are. With the fixtures as they first landed, built only, the
review read every figure of v0.2.0 the same as the tree's then but the
graphs' live bytes, 672 more, and `index-text`'s, 320 more, each far
under 2%. Only a tag whose `gate.rs` lists no fixtures -- one from
between the program and the figures, of which there is none -- has each
shown and none judged ("shown: the base's program lists no memory
fixtures").

The table goes to the job's summary and, as `notes.md`, into the
`perf-release` artifact (90 days): a heading, the two commits, the
compiler, the workloads the tag's build did not run and the checker's
table as it prints it, a section a release's notes carry as it is; beside
it `results.json` and each side's median profiles, which name the function
a difference is in. The job is named `against the tag before`, written
out, which no reading takes for `perf (count)` or `perf (instructions)`
(`edits` names a job that could be). Both inputs are typed by whoever
dispatches: they reach the scripts as variables, held to a tag's and a
ref's form in the job's first step
([integrations.md](integrations.md#workflows)), which
`tools/test_release_verify.py` runs over the forms it must take and
refuse -- a range among the refused, `a..b` being two commits where the
count takes one -- with the count's reading of each as one commit, in a
repository it makes: `tools/workflow_check.py` passes the workflow with
that step loosened or gone. On a pull request that
edits the workflow it runs by the `perf-release` label, as the holdout
does by its own: the pull request's merge held to the newest release tag
below it (`git describe`).

*The first read* (2026-12-04, before the workflow: `make perf-gate
BASE=v0.2.0` with `RUSTUP_TOOLCHAIN=1.100.0`, in Docker on an M1 -- main at
49683904 against v0.2.0, e5d5424e, aarch64 musl, valgrind 3.25.1). v0.2.0's
crates build this tree's program and run all 25 workloads, and none is over
the bar in that read; the job's own, below, has one. The nearest is
`file-open`, +0.98%: 14 instructions a record of its 100 000, the walk
and the replay of a record 31 more between them
(`Store::replay_mapped` 13, `record_at` 10, `Walk::next` 6,
`Database::load_from` 2) and the id index's insert 17 fewer. Then
`core-json-page` +0.50%, `core-order` +0.27%, `http-put` +0.25%,
`core-group` +0.10% and `core-near` +0.05%; `core-facet` is the tag's to
two instructions an op, and the other eighteen are under it:
`http-put-keyed` -23.60% (-26.27% in bytes, 50 calls an op fewer),
`file-compact` -9.45%, `core-get-id` -7.22%, `core-filter-limit` -6.26%,
`http-get-row` -4.36%, `http-patch` -3.47%, `http-scoped-get` -3.20%. The
bytes an op grew by 0.34% in `core-lookup` and by 0.01% or less in
`file-open`, `sync-apply` and `file-compact`. That read is aarch64's code;
the job's is x86_64's, the one that ships and the one the bar is read on.

*The job's first run, and its verdict* (47313698581, 2026-12-04, by the
`perf-release` label on the pull request that brought the workflow, #718:
its merge, a1de83dc, main's code at 49683904, held to v0.2.0 as `git
describe` found it, both binaries naming rustc 1.100.0 and the tag's build
running all 25 workloads). **The release is not green against v0.2.0:**
the job fails, as the gate fails, on `file-open` -- 152,624,816
instructions at the tag, 155,127,773 here, +1.64%. That is 25.0 a record
of its 100 000 over the tag's 1,526.2, where +1% is 15.3: 9.8 a record to
win back. By function in the run's two profiles, `Walk::next` +16.0 a
record (`whole_record` inlined into it, and `framed_at`, which the tag
had not), `Store::replay_mapped` +7.0, `record_at` +4.0,
`IdIndex::insert` +1.0 and the load's own loop 3.0 fewer (`load_mapped`'s
151.0, now `load_from`'s 148.0). By landing, each merge group's own count
of it: #670 +14.0 a record (+0.91%, run 43706349189, the collection id a
record names held to one a create gives, in the walk and again in
`record_at`), #672 +5.0, #678 +2.0, #681 +6.0 (the compiler's move to
1.100.0 on the code as it stood), #685 +1.0, and #683, #693 and #702 1.0,
4.0 and 2.0 fewer; the 4.0 those leave of the 25.0 is from before the gate
counted, 2026-11-11 to 11-15, or the compiler's on the tag's own code. No
one of them reached the bar, which is what this job is for. The other 24
workloads pass: 19 under the tag's count (`http-put-keyed` -23.57%,
`file-compact` -9.76%, `core-get-id` -7.11%, `core-filter-limit` -5.94%,
`http-get-row` -4.45%, `http-patch` -3.68%, `http-scoped-get` -3.34%) and
five above it, `core-order` +0.36%, `core-near-filtered` +0.30%,
`core-json-page` +0.24%, `core-near` +0.10% and `core-facet` +0.09%. What
would most likely win `file-open` back -- a record's head is decoded and
its collection id checked twice, by the walk and again by `record_at` --
is unmeasured, and the pull request changed no code for it. Nor does a
`PERF_ACCEPTED` entry let it through: the job stays red against v0.2.0
until a change of its own wins `file-open` back under the bar.

The two reads beside each other: the bytes' deltas are the same to the
hundredth of a point in all 25, being the code's, and the instructions'
agree within 0.5 points in 20 of 25 and stand up to 1.41 apart
(`core-near-filtered`, -1.10% and +0.30%; `core-lookup` 1.29, `core-match`
1.11, `core-fuzzy` 0.69, `file-open` 0.66) -- and apart on the one verdict
there is. That is two targets' code, not two machines' draw: one code on
two runners stays within 0.04% (above), and this run's head build is the
merge queue's own build of 49683904 (47207970702) to 0.031% at the most
(`core-group`), `file-open` to the instruction, the bytes to the byte. So
an aarch64 read on a Mac says which workloads to look at and does not
stand in for the job's: "green against v0.2.0" is this job's table on
x86_64, and nothing else.

*Won back* (2026-12-05, `31191956` and `72fb7481`). An open walks a file
twice -- the survey, for the durable point and each index's last graph,
then the load -- and each walk read every record's head twice:
`whole_record` decoded it through `framed_at` to judge it, the
collection's id held to a create's, and `record_at` decoded it again to
make the record, the id held again. In the job's x86_64 profile of
`file-open` (47334745339), 1,551.3 instructions a record: `get_uvarint`
180.2 of them, four of its ten calls a record those second reads,
`record_at` 226.0 with its calls, `Walk::next` 150.0 of its own. The walk
now makes the record of the head it judged (`Rec::framed`), each check
made once there; `record_at` keeps its own for a record handed whole -- a
replica's apply, a feed's, a block's inner ones -- and its own making of
the record, which made through `Rec::framed` was no longer inlined where
a replica notes a block's records: `sync-apply` 403 instructions an op
dearer on aarch64, none with the copy, which a unit test holds to
`record_at`'s record of every head, a checked one too short for its claim
and sum among them
(`a_walk_makes_each_record_as_record_at_does_and_a_short_one_holds_nothing`).
The same profile has the load copying each data record's collection name
to look the collection up (`load_data`): an allocation and a free a
record, 306.2 instructions with the copy, the table's 2.0 heap calls a
record. The load's `ById` holds the names apart from the collections, and
lends the name now. On aarch64 (`perf_gate.py measure`, five runs a side,
`rust:1.100.0-alpine` in Docker on an M1, valgrind 3.25.1): `file-open`
144,304,474 at main (c135fae2) and 93,229,253 after, -35.39% -- the walk
180 instructions a record fewer, the copy 331 -- its heap calls 200,119
to 119 and its bytes 3,779,191 to 3,679,191 (-2.65%); against v0.2.0
-34.76%; the other 24 workloads within 0.04% of main's. The browser
module, by CI's size job on `84cd4b80` against main (145775978153, brotli
1.2.0): 130 bytes larger (114 of code, `Walk::next` +217 and `load_data`
-110; 16 of data), 90 gzipped, 620 under brotli -- past the report's 0.3
KB of layout noise, where the same 130 bytes read +118 and -41 under
brotli in the module without the indexes and the one without any feature:
brotli's figure here is where the bytes fall more than what they are.
Taken as read, it is 0.2% of the 292.5 KB served, which the site's 292 KB
still names, for 31% of an open's instructions. **The job's count is
green against v0.2.0, on that branch's tree first** (47551112118,
dispatched with `base=v0.2.0` on `72fb7481`, the branch that won it back,
cut before an index's memory was read beside the count (#745), so the run
read none; both binaries naming rustc 1.100.0; 2 minutes 26 seconds, 120
of them the counting): `file-open`
152,624,816 at the tag and 105,080,121 here, -31.15%, 1,050.8
instructions a record where the tag's are 1,526.2 -- 500.5 fewer than the
first run's head (500.2 in the two runs' profiles), the walk 172.0 of
them (`record_at` 162.0 and `get_uvarint` 64.0 fewer, `Walk::next` 54.0
more) and the copy 328.2 (the allocator's 306.2, `load_data`'s own 22.0)
-- its heap calls 200,110 to 119 and its bytes -2.63%. Every workload
passes: 20 under the tag's count and five above it, the most `core-order`
+0.36% (`core-near-filtered` +0.26%, `core-json-page` +0.24%, `core-near`
+0.10%, `core-facet` +0.09%). A guard in `Walk::next`'s error arm, so
that a walk that stops would refuse the counter's head cut short at the
front as a reader's survey (`surveyed`) refuses it, cost 18.0
instructions a record on x86_64, all of them in `Walk::next` (47559609398
on `7664406f`: `file-open` 106,880,139), and was taken out: the walk's
survey stops at that head where `surveyed` refuses it, and an open
refuses the file either way. **And on `main`** (47588563896, 2026-12-06,
dispatched on `main` at `61d82946` with `base=v0.2.0`): green, `file-open`
105,080,121 against the tag's 152,624,833, -31.15%, all 25 workloads ok
-- 19 under the tag's count and six above it, `core-order` +0.36% the
most still and `core-group` +0.02% the sixth -- and the memory's read
with it, each of the nine indexes' `memory_bytes` the tag's to the byte
and its live bytes the tag's but for the 672 and the 320 *An index's
memory* gives (`index-hnsw` and `index-hnsw-bit`, `index-text`). The
first run to read an index's memory was 47577046712, on #759's branch at
`25eecb7a`, the tree `main` took: every verdict the same, and the memory
to the byte.

*Why fennec-http's examples.* The program reaches every crate a request
does and no more. In `fennec-bench`, its bundled SQLite, the MongoDB
driver, tokio, PostgreSQL's and Redis's clients would be built twice a
pull request, which the job's fifteen minutes cannot hold. fennec-http's
examples build its dev-dependency, fennec-tls -- rustls and ring, whose C
the runner's `musl-gcc` compiles (`musl-tools`, as `release.yml` installs
it) -- though no workload links it. valgrind is the runner's package too:
the crates take no dependency.

*The workloads and the claims they stand for.* Each is the path a page's
figure measures; a hot path a page quotes gets one.

| workload | its loop | the claim it stands for |
|---|---|---|
| `core-put` | a row written over by id, its `@hash` bucket moved, into a file | YCSB's updates ([benchmarks-ycsb.html](../../site/content/docs/benchmarks-ycsb.html#ycsb)) |
| `core-insert` | a new row into a file | YCSB's load, and D's and E's inserts |
| `core-get-id` | a row by id of 10 000 | YCSB C's reads by id, 438 k a second at one thread |
| `core-filter-limit` | a `@hash` bucket of some 100 rows, the first ten | a filter with a limit of 10, 0.032 ms over HTTP ([benchmarks-requests.html](../../site/content/docs/benchmarks-requests.html#requests)) |
| `core-order` | a range of a `@sorted` field, the first ten in order | YCSB E's short scans; [`@sorted`](indexes.md#sorted) |
| `core-group` | 10 000 rows grouped by a field of 100 values, counted and summed | an aggregate of 50 000 groups ([benchmarks-requests.html](../../site/content/docs/benchmarks-requests.html#concurrency)) |
| `core-lookup` | ten parents in id order, each with its children through a `@hash` | [`lookup`](lookup-and-aggregates.md#lookup), one bucket probe a parent (`make lookup-bench`) |
| `core-match` | BM25 over two words, the ten best, of 10 000 documents of 30 words | `match … limit 10`, two words: 0.06 ms ([benchmarks-text.html](../../site/content/docs/benchmarks-text.html#text-search)) |
| `core-fuzzy` | a word with a typo, its words within an edit | a word's neighbours, one edit: 14 µs ([benchmarks-text.html](../../site/content/docs/benchmarks-text.html#typos)) |
| `core-facet` | the brands of every row through `@hash`, the commonest picked, over 256 databases in turn | a facet over every row through `@hash`: 0.01 ms ([benchmarks-text.html](../../site/content/docs/benchmarks-text.html#text-search)) |
| `core-near` | the ten nearest of 4 000 64-dim vectors by the graph, a beam of 100 | `near` at a beam of 100 ([benchmarks-vector.html](../../site/content/docs/benchmarks-vector.html#scale), `make sweep`) |
| `core-near-filtered` | the same under a `@hash` filter keeping 1% | a filter keeping 1%: 0.67 ms at a million ([benchmarks-vector.html](../../site/content/docs/benchmarks-vector.html#scale)) |
| `core-json-page` | 1 000 rows of four floats written as JSON off the stored documents | [a plain `get` written from the stored rows](http.md#json-from-stored-rows) (`json_numbers.rs`) |
| `ql-parse` | 34 texts of every kind, SQL's spellings among them, each parsed | every statement's first request, before [the parse cache](http.md#parse-cache) holds it |
| `http-get-row` | `GET /t?id=eq.<id>` through `fennec_http::handle` | a row by id: 0.022 ms over HTTP ([benchmarks-requests.html](../../site/content/docs/benchmarks-requests.html#requests)) |
| `http-patch` | `PATCH /t?id=eq.<id>`, a row written by a filter | REST's writes; [row tags](http.md#row-tags) cost a write by a filter nothing |
| `http-put` | `put` by id through `/query` (`replays.rs`'s `put`) | put a row: 0.022 ms over HTTP ([benchmarks-requests.html](../../site/content/docs/benchmarks-requests.html#requests)) |
| `http-put-keyed` | the same, each with an `Idempotency-Key` of its own | [idempotency keys](http.md#idempotency-keys) (`make replay-bench`) |
| `http-batch` | a `/batch` of 1 000 puts, one block | a `POST /batch` of single puts ([benchmarks-requests.html](../../site/content/docs/benchmarks-requests.html#loading)) |
| `http-scoped-get` | `http-get-row` under a scoped token, `--request-rate` charged | what a scoped caller pays ([access.md](access.md); `rows.rs`'s `scoped`) |
| `http-scoped-set` | a customer's `set` of its own row beside a bound collection | a scoped write waking nothing does main's work ([named-statements.md](named-statements.md); `make wake-bench`) |
| `http-scoped-insert` | a customer's `insert` of a row of its own, the same | the same |
| `file-open` | a file of 100 000 rows opened, no index built | an open ([benchmarks-vector.html](../../site/content/docs/benchmarks-vector.html#against-sqlite-and-pgvector)); [lazy indexes](indexes.md#lazy-indexes) |
| `file-compact` | a file of 10 000 rows each written twice, compacted | [compaction](storage.md#compaction) (`make compact-bench`) |
| `sync-apply` | a replica's sync applying a change of 100 rows over the 1 000 it holds, into a file | rows in changes of 100 cost the replica what a put does ([mobile.html](../../site/content/docs/mobile.html#sync), `make sync-bench`) |
| `repl-land` | a server replica's follower landing a `W` of one 100-row write (`Follower::took_writes`) into its file, no fsync a message | a write readable on a replica 0.04 ms after its answer, and a replica keeping up with a bulk load ([replication.html](../../site/content/docs/replication.html), *What it costs*; `make replica-bench`) |
| `repl-send` | a primary's stream's turns for one write on its disk (`Turns::turn`): the turn that finds it, its `W` written short of the socket, the turn that waits | the same: a write goes to its replicas as it reaches the primary's disk |

*The replication workloads.* `repl-land` and `repl-send` (since
2026-12-13, on the owner's word) count a server's replication by the
steps its two hot paths were split into
([replication.md](replication.md#the-followers-steps-and-the-streams-turn)),
taken with no socket: a copy's follower landing 1 000 `W` messages of one
100-row write each, and a primary's stream's turns for the same writes.
Two workloads, not one: a message's turns cost 1.4% of its landing
(3 489 instructions an op against 251 476, aarch64 musl), so in one
figure a stream 50% dearer would read +0.7% and pass. The primary is the
replication module's own, its writes
through a `Tee` into its feed as `replication::open` makes one, over a
disk that writes nothing and hands each sync back undone (`Pending`),
its history forked by a fixed id so its records are the same bytes run
after run; its writes, the stream's turns that make the copy's messages
and the copy's opening are the setup's. Both read one held moment of the
clocks (`Held`): a stream reads the monotonic clock after each `W` to say
where its disk stands once `ALIVE` has passed, and a run under callgrind
on the system's clock would pass it at a message the machine's load
picked. The copy's messages carry that held time as their writes'
appending (the primary stamps each with its clock as it is pushed),
which the copy's lag is read off. `repl-send` needs one step of the
setup between its ops: a turn sends every write on disk up to a
megabyte, so the setup's writes reach the disk one an op -- the `Tee`'s
sync run without its wait for the streams, which is the writer's
thread's (`replication::unwaited`). That step is out of the count
(`uncounted`): the program asks callgrind to stop collecting around it
and to collect again, as at the loop's ends, and takes what it asked of
the allocator back off the tally, so its free -- the sync's closure,
boxed by the `Tee` -- is no call the workload is priced for (taken back
by nothing, the tally read 9 000 calls for 8 000). It is not
`--toggle-collect` (*Rejected*, below): the setup still runs
uninstrumented, and only that step runs instrumented and uncollected.
Left out, as `repl_turns.rs` leaves them
out: the primary's work, the socket's reads and writes, the stream's
wait (a condvar's) and the copy's fsync (`sync_each` off, a server's
under any `--sync` but `always`). The steps are public for it, hidden
(`#[doc(hidden)]`), as the follower's were. Each counts the same run
after run: over five runs (aarch64 musl, `rust:1.100.0-alpine`, valgrind
3.25.1) `repl-land`'s loop counted 251 475 710 to 251 475 842
instructions and `repl-send`'s 3 488 902 to 3 488 907, a spread of
0.0001%, the heap's tally the same to the call (803.96 calls and 15 020
bytes an op; 8 and 658.6). Across heap layouts `repl-land` reads less
alike on aarch64, by up to 0.38% (*the heap-shift control*, above). A
run of `repl-land` takes some 5 s under
callgrind there and one of `repl-send` 1 s: their five runs a side add
about a minute of callgrind to the count job, which runs four at a
time.

*The I/O.* Callgrind counts no system call: a change that doubled a
durable write's fsyncs, broke a `/batch` into a block a statement, or made
a compaction write more passed the count above. So the count job goes on,
over the same two trees and target directories -- its `run` keeps them
(`--keep`), and `perf_gate.py io` builds fennec-server in each beside the
gate program, the crates both reach built once -- to run each of
`gate.rs`'s `IO_WORKLOADS` against each side's server, three runs a side,
and the judge holds them to the base's by the same checker, the same
`PERF_ACCEPTED` and the same rule for a workload the base had (`check` on a
results file of `"metric": "io"`):

| workload | its requests | what it stands for |
|---|---|---|
| `io-put` | 500 puts of a row of a 530-byte text, each answered before the next | a durable write: its fsync, of the [sync log](durability.md#the-sync-log), the log filling some 450 puts in and the file synced in its place |
| `io-batch` | a `/batch` of 1 000 puts of a 16-byte text, one block of some 24 KB | a block is one fsync however many writes it holds: the group commit |
| `io-spill` | a `/batch` of 2 000 rows of a 9 000-byte text, some 18 MB | a block past 16 MB [spilling into the file](storage.md#spills) before it lands |
| `io-compact` | `compact` of a file of 10 000 rows each written twice | [compaction](storage.md#compaction): the live half written anew and renamed over |

The server runs under `--sync always` -- every answer waits for its
fsync, so nothing is left for a clock to sync -- with `--auto-compact
off`, whose look comes every 5 s by the clock, and `--exit-on-stdin-close`,
so the run's end, or its driver's death, is the one shutdown and no server
outlives it. `gate.rs` is only the client, never traced: `strace -f -y -s 0
--seccomp-bpf` runs the server alone, stopping it at the calls asked for
and no others. The setup goes over one connection, the run's requests over
a second, and the driver's own `GET /_health` over a third once the run is
answered; what is counted is what any thread of the server did between its
taking the second connection and its taking the third (`accept4`, traced
for that), so the start-up and the setup before, and the shutdown's sync
after, are not. Counted, each to the call and each by its name: the syncs
that make a file durable (`fsyncs`) -- `fsync` and `fdatasync` of the file
they name; `syncfs`, which syncs a whole file system, as `(file system)`'s;
`msync`, which names no descriptor, as `(mapped)`'s, and a durability only
with `MS_SYNC` (`MS_ASYNC` asks for nothing the kernel does not do
anyway); `sync`, at the least an fsync of every file, as `(every file)`'s
-- and apart from them the writebacks that make nothing durable
(`writebacks`): `sync_file_range`, whatever its flags, since it flushes
neither the drive's cache nor the file's metadata, arm's
`sync_file_range2`, and an `msync` without `MS_SYNC`. Then renames
(`rename`, `renameat`, `renameat2`); the calls writing to a file (`write`,
`pwrite64`, `writev`, `pwritev`, `pwritev2`, `copy_file_range`,
`sendfile`, `splice`, and `fallocate`, which gives a file room and returns
no bytes) and the bytes they returned; the bytes written to a file and not
yet made durable when the server next began to write to a socket
(`unsynced`, below); the files created (an open with `O_CREAT` or `O_TMPFILE`, whether
or not the file was there, which the trace cannot tell and a run repeats;
`creat`; `mkdir`; `mknod`; `symlink`), truncated (`ftruncate`, `truncate`,
an open with `O_TRUNC`), linked (`link`, `linkat`) and unlinked (`unlink`,
`unlinkat`, `rmdir`); and the calls of all these that failed (`failed`,
their bytes none), each by its call and file. A descriptor is a file
where `-y` names it by a path outside `/dev`, `/proc` and `/sys`, one
unlinked since it was opened by its name and ` (deleted)`, a file of its
own: an answer written to a socket is no file's, nor the server's log, its
stderr, which is the driver's pipe, nor its stdout, `/dev/null`. Beside the
counts, the database file's size once the setup was answered
(`file_before`). The table gives each count in total, fsyncs an answer,
bytes written a byte the client sent and a byte of the file the setup
left, and under it each file's counts by its name in the data directory --
the database, its `.sync` log, the file a compact writes, `.` the
directory -- each sync and each failure by its call.

*What the trace cannot see is refused.* A call strace is not asked for is
a write the gate cannot see, and one a change adds would pass on counts
that never moved; worse, some ways of making a write durable, or of
writing it at another cost, use the very calls the gate counts. So a
server is refused -- the run cannot be judged, in words naming the call,
the file and the flag -- where, anywhere in the trace, the start-up as
much as the stretch, it set up io_uring (its submissions read off a ring by the
kernel, no call each) or Linux AIO (`io_setup`, `io_submit`: submitted in
batches, completed with no call); opened a file of the data directory with
`O_SYNC` or `O_DSYNC` -- or `__O_SYNC` alone, the bit `O_SYNC` adds, which
strace names apart -- whose every write then flushes the device with the
same calls, or `O_DIRECT` (by `fcntl` too), which passes the page cache by
and changes what a byte written costs; wrote with `pwritev2` and
`RWF_SYNC` or `RWF_DSYNC`; set a file's attributes by `ioctl`
(`FS_IOC_SETFLAGS`, `chattr`, whose `FS_SYNC_FL` makes every write
durable, and `FS_IOC_FSSETXATTR`'s `FS_XFLAG_SYNC`) or cloned blocks into
it (`FICLONE`, `FICLONERANGE`, a write no write call shows). One the
kernel refused took nothing and is passed over. A store into a shared,
writable mapping of a file is a write no call shows too, and is not
refused: the mappings are not traced, as *Its time* says why. The
engine's own opens use none of these flags: in `crates/`, `custom_flags`
appears in shipped Unix code only in `fennec-server`'s hand-over of its
files to `--user`, read-only and `O_NOFOLLOW |
O_NONBLOCK`, which only a server started as root runs, never one under
the gate, and otherwise on Windows (`FILE_FLAG_BACKUP_SEMANTICS`) and in
tests (`O_NOCTTY`); no `O_SYNC`, `O_DSYNC`, `O_DIRECT`, `RWF_*`,
`io_setup` or `pwritev2` is named, and no `ioctl`; so the base passes
every refusal, as the rounds that brought them showed: every run of all
four workloads. And every file a counted call names is named within
the data directory: the scratch directory is resolved first (`realpath`)
and the server handed that, since `-y` names a file by its path with every link
resolved -- through a linked work directory every file would have read as
outside it on both sides, and been judged as one -- and a run that counts a
file outside it is refused, naming the call and the path. So is one with a
counted call on a descriptor, or a relative path in a directory, that
strace did not name (`fsync(9) = 0`): dropped, as it was before, it would
have agreed with itself on both sides.

*Exact, so held to the call.* Nothing a workload sends, or the server
writes between those connections, is sized by a clock or a draw. The ids,
values and texts are fixed, and so is the `Host`: `localhost`, not the port
the system picked, whose digits would have moved the bytes sent. Where the
engine writes a time or a draw into a file it moves no count. The sync
log's generation, begun from the clock in nanoseconds where the log is new
(`SyncLog::open`), goes into its header and every entry as eight bytes
whatever it reads, and so does each entry's hash of it; `<file>.lock`
holds the process's id in digits, which a run's number moves, but is
written at the open, before the counted stretch. A record's claim --
where a completed fsync left the file -- is the same place every run when
every write is answered before the next; the idempotency keys' rows, a
`@ttl` read and `now()` are no workload's. So the counts repeat to the
call, and are judged so: every run of a side must count the same -- each
count in total and each file's, and the file after the setup -- or the job
fails naming every run's value of each count that moved; and any count of
this tree's that is not the base's fails, up or down -- fewer fsyncs a
durable write is durability lost -- unless the pull request adds a
`PERF_ACCEPTED` entry naming the workload and the count (`"metric":
"fsyncs"`, `"writebacks"`, `"renames"`, `"writes"`, `"written"`,
`"unsynced"`, `"failed"`, `"creates"`, `"truncates"`, `"links"`,
`"unlinks"` or `"file_before"`) and the move it lets through, which way
and how far: a signed share of the base's count or a signed number
(`"+100%"`, `"+1"`, `"-50%"`). No threshold: a count that holds to the
call has no draw to stand above.

*File by file, call by call.* Fsyncs, writebacks and bytes written are
judged by the file they went to, named within the data directory, which is
the same from run to run, and their entry names it (`"file":
"io.fennec"`); each sync and writeback by its call too -- `` fdatasync of
`io.fennec.sync` `` is one count, `` fsync of `io.fennec.sync` `` another --
and its entry names the call as it names the file (`"call":
"fdatasync"`); the bytes unsynced at an answer by file too, and a failed
call by its call and file -- a failed write in a failed fsync's place is
two moves, where its total was one count that held; write calls, renames
and the files created, truncated, linked and unlinked are judged in
total, an entry letting each through as any count. A change that syncs
the database where it synced its log -- as many fsyncs, each some 356 µs where the log's took 65
([durability.md](durability.md#the-sync-log)) -- or writes to one what it
wrote to the other moves no total, and is what the log exists against. One
that syncs the log with `fsync` where it did with `fdatasync` -- one word,
`sync_data` to `sync_all` -- moves no file's count, and on ext4 adds a
journal commit to every durable put, the cost the log exists to save; a
`syncfs` in its place syncs the whole file system each time; a
`sync_file_range` makes nothing durable. Judged file by file alone, as the
second version was, all three passed; judged by call, each is two counts
that moved, and the last is under `io-put`'s floor too. The table shows
each file's fsyncs summed beside its calls: the sum moves only where a
call's count does, and is not judged twice.

*Answered before it is durable.* Which comes first, a write or its sync,
moves none of the counts above: a server that synced its log before
writing the record into it, and then answered, makes the same writes and
the same syncs as one that wrote, synced and answered -- and a put
answered so is lost to a power cut after the client heard it. So at each
write the server makes to a socket -- an answer: `writev` or another
write call to a socket, or `sendto`, `sendmsg` or `sendmmsg`, the calls
std's `TcpStream::write` makes -- the bytes written to each file of the
data directory since its last durable sync (an `fsync` or `fdatasync` of
the file, a `syncfs` or `sync` of every file) are counted, each byte once, at the first answer after it
was written (`unsynced`, file by file). A rename carries a file's bytes
to its new name, and an unlinked file's are no answer's. Under `--sync
always`, one request in flight, every workload's log record is durable
when its answer goes -- 0 of `io.fennec.sync` in all four -- while the
database's own bytes are not, by design: the sync log holds them
([durability.md](durability.md#the-sync-log)), and the file is synced
only where the log fills. So `io-put` answers 274 260 of the 274 810
bytes it writes into `io.fennec` before they are durable -- all but the
put whose answer followed the file's own fsync -- and `io-batch` its whole
block, 23 883; the spill and the compact sync what they wrote before they
answer, 0. That is the base's own count, judged exactly as any other.
Nothing in the server's threads moves it: the answer is written by the
thread that committed, after its sync returned, with no other request in
flight, and twenty runs of each workload counted it the same (below). The
log synced before its record is written -- one line moved in
`SyncLog::append` -- fails with no entry, every other count of every file
the same (*What fails*).

An answer counts where its call began, every other call where it
returned. strace prints a call's beginning as it stops the thread on the
way in, before the call runs, and its return as it stops it on the way
out; another thread's line can fall between (`<unfinished ...>`, `<...
resumed>`). An answer's bytes reach the client inside the call, and the
driver connects again -- the stretch's end -- once it has read them, so
on a loaded runner (four traced servers, their clients and strace on
four vCPUs) the accept's return can be printed before the answer's:
placed at its return, as round four placed it, the last answer would
fall past the stretch -- `io-batch`'s 23 883 bytes read as none,
`io-put`'s 274 260 as 273 710 -- and runs of a build that changed nothing
would differ on a required check (the twenty runs that agreed ran at a
load near 1). Its beginning comes before its client can connect. The
rest stay at their returns, which no other thread's line moves: an
accept takes its connection as it returns (it began waiting long
before), and the server hands the connection on only after, so a
workload's calls all begin past it, and the setup's last answer begins
before it; a sync makes a file durable as it returns -- placed where it
began, one still running when an answer began would pass for done, and
the two returns' order would decide the count; a write's bytes and a
failure's error are known there; and what the server does for a request
returns before that request's answer begins, on the answering thread in
turn or on one it waited for, which strace let go on only once it had
printed the return. A call the server did not wait for before answering
falls either side of an end in any reading: its runs differ, and the
judge says so. The tests hold each on hand-written lines as strace prints
them -- the last answer resumed after the driver's accept, printed whole
or resumed from its wait, and `io-batch.strace`'s answer so split, count
as resumed before it; the setup's last answer straddling the workload's
accept counts as the setup's; a sync interleaved with other threads'
lines counts as one printed whole, and one still in flight when its
answer began counts its record unsynced whichever return is printed
first -- and the checker before this fails the first and the last. The
captures in `tools/perf_gate_traces/` count the same in both readings,
none holding an answer another thread's line split.

*The file after the setup.* The client sends both sides the same setup,
so the size the database file has once it is answered is the server's: a
change to what the setup writes -- a record's encoding, the schema's, the
file's header -- grows it for the same documents, and that is worth a pull
request saying so. Every run of a side must agree on it, as on a count;
between the sides it is judged as the count it is, its failure naming the
file after the setup, never requests that differed, and an entry lets it
through (`"metric": "file_before"`). Each workload's entry is its own, as
every other count's is: the setups differ -- a collection's schema alone
in three, 4 MB of rows in the compact's -- so one change moves each by its
own share, and an entry for all four would let through a workload whose
setup grew for another reason.

*What an entry lets through.* The move it names, exactly: the counts are
exact, so an entry of `+500` for a move of one would leave room for 499
more, which a later commit of the same pull request, or a merge's, could
take unseen. A number is the move to the call; a share is the move's share
of the base's count to the decimals it gives (`+0.00019%` for 8 bytes of
4 199 800, `+100%` for 1 → 2), and a share of a count of none is none: a
file a side did not sync, synced now, is let through by a number
(`"+1"`), and the verdict says so where a share was given. An entry larger
than its move fails it and is named so (``an entry names the move it
lets through, and `+500` is larger than this one (+1)``). Of several
entries naming one count, each lets through its own move: a `+1` beside a
`+5` lets a move of one or of five through, never three, and a `+1`
beside a `-1` either way by one. The
entries are the instructions' -- added by the pull request, never let
through by the base's, read as data -- and so is the rule for a workload:
one the base's own `gate.rs` lists that this tree dropped, or the base's
server did not run, fails; one new to the program that the base cannot run
is held to nothing. A count that moved past the entries naming it is said
with them (``which its entries (`+1`) do not let through``), and a share
given for a count from none says so besides.

*What a workload sends is this tree's.* Its requests -- `IO_WORKLOADS`'
count, and what each holds -- are not held to the base's program's for a
workload both list: both sides are sent this tree's client's requests,
byte for byte, so a count compares like with like whatever they are, and
the run's floor follows the requests answered. A workload resized or
rewritten is an edit of `gate.rs`, which the judge names for the owner, as
it is for an instruction workload's ops; held to the base's number, a
resize would fail with no entry to say why, and a rewrite that kept the
number -- a row of 200 bytes for one of 530 -- would pass all the same.

*Floors.* Counts that missed would agree with each other: a strace asked
for none of a call, or a `-y` that named no file, counts nothing on both
sides, and every workload would pass. So each workload has a floor
(`IO_FLOORS`), and a run of either side under it fails, whatever an entry
says. Each sends durable writes, one at a time, under `--sync always`,
where a write is answered only once it has synced and one request in
flight shares its sync with none: an fsync an answer at the least -- a
sync that makes a file durable (`fsync`, `fdatasync`, `syncfs`, `sync`,
an `msync` with `MS_SYNC`), never a writeback, so a `sync_file_range` in
a durable write's place falls under it -- and a write call. `io-put`'s
floor is 500 fsyncs and a write call; `io-batch`'s and `io-spill`'s, one
answer each, an fsync and a write call;
`io-compact`'s an fsync, a write call and a rename, the new file renamed
over the old. Under it a durable write was answered before its sync, or
the trace missed a call, and neither is a count to let through. A workload
named nowhere there is held to an fsync and a write call, and one new to
the program, held to nothing, to no floor: one that writes nothing on
purpose names its own.

*By the base's checker but once.* The pull request that brought the I/O
counts was counted and judged by its own checker: its base's `gate.rs`
listed no `IO_WORKLOADS`, and its checker had no `io`. Which checker runs
is the base's program's to say: the base's wherever the base's `gate.rs`
mentions `IO_WORKLOADS`, however it is spelt, this tree's only where it
mentions it nowhere, and a base checker that then cannot count them fails
the step. Both jobs decide it in two lines of shell, no Python of the
change's -- `checker=tools/perf_gate_base.py`, then `grep -q IO_WORKLOADS`
of the base's `gate.rs` setting `checker=tools/perf_gate.py` only where
grep read the file and found none (its exit 1; a file it cannot read
leaves the base's) -- and `tools/test_perf_gate.py` runs each job's own
two lines under bash against programs that list the table, list none, or
name it otherwise, and the committed `gate.rs` itself, and holds their
choice to `io_checker`'s, so the two cannot drift. The first version asked
the base's checker for `io --help` and fell back where it failed: a later
change that dropped or broke `io` would have had every pull request after
it counted and judged by its own. The second ran this tree's `perf_gate.py
io-checker` to decide: a pull request editing it, or the checker's
dispatch, chose the checker that counted and judged it, and the judge job,
whose comment says nothing of the change runs there, ran the pull
request's Python. The command is gone, not kept as a convenience: a local
`make perf-gate-io` counts and judges with this tree's checker anyway, and
a command no job runs would be a second statement of the rule to drift.
The third grepped for `const IO_WORKLOADS` at a line's start: a base whose
table was `pub const`, `pub(crate) const` or `static` read as one with
none, and the pull request after it, and every one after that, was judged
by its own checker. The base's server answers every request the workloads
send, so all four are compared from that first run on, as the gate's own
first run compared every workload its base ran.

*Where the base's checker is written.* Under `tools/`, as
`tools/perf_gate_base.py`: a checker finds the tree it reads as the
directory above its own (`ROOT`), main's too, so outside the checkout it
would read no tree. That path is the pull request's tree's, so the step
that writes it decides by the base alone: it refuses, in words, a change
whose `tools/` is a link or that tracks anything at the path, clears the
path, and writes the base's file as `git show` gives it, this tree's copy
only where `git ls-tree HEAD^1 -- tools/perf_gate.py` lists the base's
tree and no file in it (exit 0, nothing listed); an error of git's --
the tree unreadable, or the file it lists -- fails the step in words.
Round four decided by `git cat-file -e`'s exit 128, which is also git's
answer where the base's `tools` tree cannot be read ("exists on disk, but
not in 'HEAD^1'"): this tree's checker would then have counted and
judged. The base's `gate.rs` is read in the same step and the same way,
into `$RUNNER_TEMP`, before anything of the change runs. From the gate's first version (#619)
the copy was written by a redirection whose failure fell back to this
tree's copy: a
pull request committing a directory at the path made the write fail, its
own checker was copied into the directory, and every later call ran the
directory's `__main__.py` -- the judge too -- and one committing a link to
`/dev/null` took the base's bytes there and ran nothing, no `built=`
written and every judging step skipped, the job green.
`tools/test_perf_gate.py` runs each job's first steps under bash in
scratch repositories: a directory and a link at the path, `tools/` a link,
a base with no checker (this tree's, and only then), a base with no
parent, one whose checker git cannot read, and one whose `tools` tree,
program's directory or program git cannot read -- each but the bootstrap
failing with nothing of the change's run. With the step's `git cat-file
-e`, the unreadable trees took this tree's checker or an empty program:
four of those subtests fail.

*The results kept apart.* The count job keeps the instructions' results
(`perf-results`) before the I/O runs, and the I/O's in an artifact of
their own after (`perf-io-results`), each step running whatever became of
the other (`!cancelled()`): a strace refused, a server's crash, a run
answering fewer requests or a phase past its 300 s leaves the
instructions to be judged, and an instruction count that failed leaves
the I/O to be. The first artifact is never uploaded again -- the second
version re-uploaded both files under its name, `overwrite: true`, which
deletes the first before it uploads, so a second upload that failed lost
both. The judge downloads each apart, into a directory of its own that
holds nothing else it reads -- the base's `gate.rs`, unpacked beside them
in the third version, could have been replaced by an artifact carrying a
file of its name, and with it the choice of checker -- judges each set
whatever became of the other, says which it lacks (`results.json`,
`io.json`), and then fails a count that did not end well. Without strace, `io` and `io-measure` say
so and count nothing -- on a Mac, whose developer runs them in Docker --
but fail under CI (`GITHUB_ACTIONS`); a results file the judge cannot read
is a failure that names it.

*The counts, held to themselves.* One build's server against itself, 20
runs a side -- 40 runs of each workload, in Docker on an M1 (aarch64 musl,
strace 6.19), four at a time while the machine around it ran a load of 20
to 70 -- counted each workload the same to the call and the byte, every
run one line of counts; the build merged with what landed since counted
the same, three runs a side, and so did the tree merged again (with
`train-d`) once each sync was counted by its call and the directory's
changes were counted too, and the tree merged with `train-d` once more,
ten runs a side -- twenty of each workload -- once the bytes unsynced at
an answer and each failure by its call were counted too, and the sends
and `ioctl` traced. x86_64's first runs are CI's: the pull request
that brought the I/O counts changes no server code, so its own run is the
base against itself on x86_64 musl, every workload's line the same on
both sides. Those counts, in total and file by file, each file's syncs by
their call -- no `syncfs`, `sync`, `msync` or writeback in any workload --
as the judgement's table gives them:

| workload | answered | file after setup | fsyncs | an answer | writebacks | renames | created | truncated | linked | unlinked | write calls | bytes written | unsynced at an answer | a byte sent | a byte of the file after setup |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `io-put` | 500 | 32 | 500 | 1.00 | 0 | 0 | 0 | 0 | 0 | 0 | 1 001 | 565 166 | 274 260 | 1.64 | - |
| `io-batch` | 1 | 32 | 1 | 1.00 | 0 | 0 | 0 | 0 | 0 | 0 | 3 | 47 862 | 23 883 | 0.60 | - |
| `io-spill` | 1 | 32 | 1 | 1.00 | 0 | 0 | 0 | 0 | 0 | 0 | 2 | 18 019 912 | 0 | 0.99 | - |
| `io-compact` | 1 | 4 199 800 | 6 | 6.00 | 0 | 1 | 1 | 1 | 0 | 1 | 5 | 2 139 997 | 0 | - | 0.51 |

| workload | file | fsyncs | fsync | fdatasync | bytes written | write calls | unsynced at an answer | renamed to it | created, truncated, linked, unlinked, failed |
|---|---|---:|---:|---:|---:|---:|---:|---:|---|
| `io-put` | `io.fennec` | 1 | 0 | 1 | 274 810 | 500 | 274 260 | 0 | - |
| `io-put` | `io.fennec.sync` | 499 | 0 | 499 | 290 356 | 501 | 0 | 0 | - |
| `io-batch` | `io.fennec` | 0 | 0 | 0 | 23 883 | 1 | 23 883 | 0 | - |
| `io-batch` | `io.fennec.sync` | 1 | 0 | 1 | 23 979 | 2 | 0 | 0 | - |
| `io-spill` | `io.fennec` | 1 | 0 | 1 | 18 019 912 | 2 | 0 | 0 | - |
| `io-compact` | `.` | 2 | 2 | 0 | 0 | 0 | 0 | 0 | - |
| `io-compact` | `io.fennec` | 1 | 0 | 1 | 0 | 0 | 0 | 1 | - |
| `io-compact` | `io.fennec.beside` | 3 | 0 | 3 | 2 139 997 | 5 | 0 | 0 | created 1, truncated 1 |
| `io-compact` | `io.fennec.sync` | 0 | 0 | 0 | 0 | 0 | 0 | 0 | unlinked 1 |

A durable put is one fsync, and its record's bytes written twice -- into
the file and into the log beside it, 550 and 581 bytes a put, the log's
price for the journal commit it saves ([durability.md](durability.md#the-sync-log))
-- until the log fills, some 450 puts in: that put syncs the file in its
place, and the next writes the log's header for a new generation. A
`/batch` of 1 000 is one block and one fsync of the log, its 23 883 bytes
written to the file and again to the log. The spill writes its 16.8 MB
spill record and 1.2 MB land straight into the file and syncs it once,
never the log, which takes no entry past 64 KB. The compact makes its
side file (an open with `O_CREAT` and `O_TRUNC`, a file created and one
truncated), writes the live half into it, 0.51 of the file, and syncs six
times, each an `fdatasync` but the directory's `fsync`s: the new file
three, the old one once -- the log may hold what it lacks, and goes,
durably, before the rename, the one file unlinked -- and the directory
twice, after the log's removal and after the rename. A durable put's log
filling makes no file: the next generation is written over the same one.
One of the six syncs nothing: the image synced, the
first catch-up round (`maintenance.rs`) finds no write made meanwhile --
there is one writer, waiting on the compact -- and syncs the side file
again, an `fdatasync` with nothing written since. Dropping it is a change
of its own; the gate would read it as `io-compact`'s `fdatasync`s of
`io.fennec.beside` 3 → 2, let through by an entry of `"-1"` naming that
file and that call.

*What fails, and what lets it through.* Four builds, each a patch never
committed, against the build they patch, three runs a side, through the
checker as the judge runs it. One `fdatasync` of the database more a
durable write (`FileSink`'s sync): `io-put`'s `fdatasync`s of `io.fennec`
1 → 501, `io-batch`'s 0 → 1 and `io-spill`'s 1 → 2 failed, every run of a
side alike, `io-compact` as it was; an entry each that the pull request
added, naming the file and the call, let them through (`+500`, `+1` -- a
`+100%` of none let nothing through, and said so -- and `+100%`), and the
same entries held by the base failed them again. Eight bytes more in the
schema record `create` writes, which its reading passes over: the file
after the setup 32 → 40 in three workloads and 4 199 800 → 4 199 808 in
the compact's, every count of the runs the same; failed as the file after
the setup, let through by a `file_before` entry of `+8` each, failed again
with the base holding them -- where the first version's checker failed all
four as sides sent other requests, past any entry. The database synced
where its log was (`SyncLog::append` syncing nothing, its caller the
file): `io-put`'s `fdatasync`s of `io.fennec` 1 → 500 and of
`io.fennec.sync` 499 → 0, `io-batch`'s 0 → 1 and 1 → 0, every total the
same -- failed, where the first version's checker, judging totals, passed
all four. The log synced with `fsync` where it was with `fdatasync` (one
word in `SyncLog::append`, `sync_data` to `sync_all`): `io-put`'s
`fdatasync`s of `io.fennec.sync` 499 → 0 and its `fsync`s 0 → 499,
`io-batch`'s 1 → 0 and 0 → 1, every file's count the same -- failed, let
through by the four entries naming each call (`-100%`, `+499`; `-100%`,
`+1`), failed again with the base holding them; the second version's
checker, judging each file's syncs as one count, passed all four on the
same results. A fifth, the log synced before its record is written (one
line moved in `SyncLog::append`: `sync_data` above `write_all_at`), each
put then answered before its record was durable, every other count of
every file the same: `io-put`'s bytes unsynced at an answer of
`io.fennec.sync` 0 → 290 228 -- its 290 356 bytes but the generation's
header, written and synced before the first record -- and `io-batch`'s
0 → 23 915, failed with no entry, let through by an entry of each move
the pull request added and failed again with the base holding them, an
entry one byte larger named as larger than its move; the third version's
checker, which counted no order, passed all four. The four builds'
results judged again by this round's checker came out as they did, every
verdict the same. The `syncfs` and `sync_file_range` swaps and an `msync`
without `MS_SYNC`, which no patch here builds, are held by the tests on
traces as strace prints them, each passed by the second version's
checker.

*Its time.* The runs are short: in Docker on the M1, started at a
1-minute load of 3.98 (4.21 after), a run of `io-put` took 1.1 s, of the
others 0.3 to 0.5 s, and the step's 24 -- four workloads, three runs a
side, four at a time -- 2.5 s (10 s while the machine ran a load of 20).
Those runs traced the syncs, renames and writes alone; the opens, `fcntl`
and the directory's changes traced since are a few calls a run more, not
timed again: the machine's load stayed past 30 for the hour they waited.
What strace prints stands for what it costs -- each line a call the
server stopped at -- so the calls asked for since are weighed by their
lines on the four workloads' traces: the sends, `ioctl`, `mknod` and
`symlink` add 4 lines to 2 178 (0.18%), the start-up's `ioctl` of stdin,
none in the counted stretch. The mappings would have added 4 778 --
`mmap` 4 581, `mremap` 78, `mprotect` 119, nearly all the allocator's,
`io-compact`'s 3 700 among them -- 3.2 times the lines, 1.4 times in the
stretch: refusing a shared, writable mapping of a file of the data
directory would have cost far past a tenth of the step's runs, so the
mappings are not traced (eighty runs, twenty of each workload, took 24 s
with them and 13 s without, a minute apart in the same Docker VM on a
loaded Mac: no timing, but the same way).
What the step pays is the two servers' build. On a hosted runner
`build (release + cli profile)` built fennec-server in 73 s, 53 of them its
own crate and the link, full LTO into one codegen unit; neither tree's
gate program built that, nor fennec-http with its `studio` and `tls`
features, fennec-wire or fennec-import, some 7 s before it, while
fennec-core, fennec-ql, fennec-abi and fennec-tls are the gate program's,
built once. The two sides' links run side by side, each on a thread of
its own. So the step adds an estimated 70 to 85 s a pull request -- an
estimate from those timings and the runs here, not a run of the job.
The workloads are sized for it: 1 000 puts of a 200-byte text, the first
version's, paid twice the fsyncs and never filled the log, and 20 000 rows
of 1 000 bytes, a block of about the spill's size, ten times the
statements to parse and answer.

*Each index's memory.* What an index holds is what `--max-memory`
refuses a write by and what a node's tenants are counted by
(`Database::memory_bytes`), and no job held it: an index whose share of a
row grew 20% passed every one, its growth found by hand (`make memory`,
`make text-memory`, `ycsb heap`) or not at all. `gate.rs` lists a fixture
a kind (`MEMORY_INDEXES`, `gate --list-memory`, apart from `--list`,
which a checker before them reads whole): `index-hash`, `@hash` over a
text, ten rows a key; `index-sorted`, `@sorted` over a number drawn in a
million; `index-composite`, `@sorted` over a text of 100 and such a
number; `index-text`, `@text` over twenty words a row from the
workloads' vocabulary of 5 000, the commoner more common;
`index-fuzzy`, the sorted copy of those words a `fuzzy` match builds,
over the text index built before its first reading; `index-hnsw`,
`@hnsw(cosine, m=16, ef_construction=64)` over 64 dimensions around 40
centres, as `core-near`'s; `index-hnsw-bit`, the same under `quant=bit`;
`index-inverted`, `@inverted` over a `sparse<30000>` of twenty terms a
row, the commoner more common; and `index-geo`, `@geo` over points drawn
on the inhabited band -- 100 000 rows each, as the plan asked, every draw
the seed's. `gate memory NAME` sets the rows up with no such index,
reads `memory_bytes` and the allocator's live bytes -- `Counting` keeps
them, each allocation's size less each free's, a `realloc` by its move
-- makes the index and asks one read of it, so what a first use builds
is built, and reads both again: each figure is the move. An index a
write grows otherwise than its build does is made as a database holds
it: `create index` over existing rows builds `@sorted`, the composite
and `@geo` as exact chunks of 128 (`Chunked::from_sorted`) and shrinks
`@text`'s and `@inverted`'s lists to fit, where a write splits a chunk or
grows a list, so a fixture of those -- and of `@hash`, whose table a
write grows a 256th at a time -- puts the same rows again into a database
of their own, makes the index once half of them are in and puts the rest
into it (`written_into`), and that database takes the plain one's place,
the plain one dropped as it does: its documents leave as the other's
come, and what moves is the index, built over half and written half. The
graphs and `fuzzy`'s words are made over the rows as they stand. `run`
reads every fixture `MEMORY_RUNS` (3) times a side with each side's
memory build (*A build of its own*, below), natively: they are sizes,
which no instrumenting moves, and the graphs, built in seconds natively,
would take minutes under valgrind. The
check (`judge_memory`) fails a figure 2% or more above the base's unless
the pull request adds a PERF_ACCEPTED entry naming the fixture as its
workload and the figure as its metric (`"metric": "live"`), as the bytes
an op are let through; a side whose runs differ by a byte fails, naming
each run's value, as do sides that read other rows, and a fixture the
base's program lists that this tree dropped or the base did not build,
where one new to this tree is held to nothing. The bar stands above no
noise -- the figures are exact -- but at the growth a change must say it
buys: a tenth of the 20% that passed before.

*Why both figures.* `memory_bytes` is the figure a node lives by, but
part of it is an estimate: an ordered index counts its entries at a
quarter again their size, its chunks running between half full and full
-- 20.0 bytes a row for `@sorted` and `@geo`, 40.0 for the composite,
whether the allocator holds 16.3 and 32.4 for them, built, or 23.8 and
47.1, built over half and written half -- so a change to how its chunks
split moves the live bytes and not the figure. With the fixtures built
only, the review gave every chunk `Chunked::insert` starts or splits off
room for 8 x 128 entries and all nine read the same to the byte, the
gate passing it; written half, on the M1, `index-sorted`'s live bytes
went 2 378 121 -> 8 110 473, the composite's 4 711 148 -> 15 987 436 and
`index-geo`'s 2 342 915 -> 7 866 371, each some +240%, `memory_bytes`
the same. The live bytes are
what the program asked the allocator to keep, never what musl's size
classes round it to, which the heap's layout would move: the code's
alone, as the bytes an op are.

*A build of its own.* The live count is an atomic add in every allocator
call -- `alloc`'s, `realloc`'s, `dealloc`'s -- and the counted workloads
call the allocator three to thirty times an op. Kept in the one program
both counts ran, it cost 13 of the 25 workloads 0.5% or more an op on
main's own commit (38528a138c; the review's reading of `perf (count)`
with main's program and with that one: `http-batch` +1.222%, `http-put`
+1.219%, `core-get-id` +0.908%, the median +0.51%), two to seven
instructions a call as the link inlined it. Both sides pay it, so every
regression reads that much smaller against +1%: 150 instructions an op
more on `http-put`, +1.004% under main's program, read +0.992% and
passed. So only a build compiled with `FENNEC_GATE_MEMORY` set keeps it:
`MEMORY_BUILD`, `option_env!`'s constant, guards every touch of `LIVE`,
and `--list-memory` and `memory` with it, which a counted build refuses
(exit 2) -- a constant, so the counted build compiles none of it, its
allocator the one before the memory figures and none of the fixtures in
it (49 664 bytes fewer natively on the M1). A branch on a static in its
place would cost a load and a jump a call, the same order as the count
it spares. rustc writes the variable into the build's dependency file and
cargo builds the program again where it changed (the M1: 32 s each way,
LTO off). `run` builds each side's memory build first, kept as
`gate-memory` beside the binary, then the counted one, which leaves the
target directory's `gate` the program `perf-gate-io` finds built: one
more build of the program a side, the two sides in parallel.

*On one processor.* A graph a batch links in parallel is the graph it
links in turn (`vector::spread`), but each thread keeps scratch of its
own, and which shares it took is the scheduler's. On the M1's eight cores
`index-hnsw` held 45 400 897 live bytes, on one thread 45 527 249, and
`index-hnsw-bit` 22 065 569 against 22 189 873, `memory_bytes` the same,
three runs each: the runner's cores would have been a figure's, and its
scheduler's could have been. So a fixture holds its process to the
processor it starts on (`sched_setaffinity`, Linux, where the gate runs),
and std's `available_parallelism`, which the engine's shares read
(`fennec_core::threads`), counts one. The fuzzer's `one_thread` asks the
same of the engine, but this program is built against the bases the
holdout replays and the tag a release is held to, from before it: a
function they lack would have made the program the base's own, every
workload with it. Elsewhere -- `gate memory` by hand on macOS -- the
graphs' live bytes move with the cores. Natively on the M1, on one
thread, five runs of each fixture read the same to the byte; one run took
0.04 to 0.41 s for the seven that build no graph, 6.1 s for `index-hnsw`
and 8.7 s for `index-hnsw-bit`.

*The figures, and their control.* Each fixture's two moves, and a row's
share of them: on x86_64 musl as the fixtures first landed, every one
built only, and, for the six now written half, on the M1 natively (the
pull request that wrote them was read so before its push; its body holds
x86_64's):

| fixture | `memory_bytes` | a row | live | a row | written half, on the M1: `memory_bytes`, live |
|---|---:|---:|---:|---:|---|
| `index-hash` | 2 256 352 | 22.6 | 2 373 585 | 23.7 | 2 256 352, 2 373 577 |
| `index-sorted` | 2 000 000 | 20.0 | 1 632 057 | 16.3 | 2 000 000, 2 378 121 |
| `index-composite` | 4 000 000 | 40.0 | 3 244 668 | 32.4 | 4 000 000, 4 711 148 |
| `index-text` | 24 109 168 | 241.1 | 23 991 060 | 239.9 | 34 871 296, 34 753 188 |
| `index-fuzzy` | 63 072 | 0.6 | 63 072 | 0.6 | built only |
| `index-hnsw` | 44 405 344 | 444.1 | 45 526 537 | 455.3 | built only |
| `index-hnsw-bit` | 20 538 624 | 205.4 | 22 189 161 | 221.9 | built only |
| `index-inverted` | 26 395 436 | 264.0 | 26 524 573 | 265.2 | 36 574 736, 36 703 865 |
| `index-geo` | 2 000 000 | 20.0 | 1 631 667 | 16.3 | 2 000 000, 2 342 915 |

Written half, the text and sparse indexes hold some 45% more than built
-- the lists a write grows past what they hold -- and the ordered ones
their split chunks' room; the hash table, sized as it grows, the same.
aarch64 musl and the M1 natively read every `memory_bytes` the same and
the live bytes within 712 of x86_64's: `index-hnsw` and `index-hnsw-bit` 712
more, `index-hash` and `index-inverted` 8 fewer -- the two sides of a pull
request are read on one runner. Each written fixture took 0.07 to 0.38 s
a run on the M1, twice the rows put. The control (`perf-holdout.yml`'s `memory`
part): two builds of one commit at two paths, twenty runs a side on a
hosted x86_64 runner (an AMD EPYC 9V74, then a 7763, four processors each), every fixture's
forty runs the same to the byte, in run 47510848227 (6ccce3ad, the
fixtures on the fuzzer's `one_thread`) and in run 47512392024 (7bde86b0,
held to one processor, every fixture built only) alike, the figures of
the one the figures of the other; the written fixtures' control, the same
part run on the commit that wrote them, is in that pull request's body. The arm64 control read every fixture three times a
side in each of its twenty rounds, on four runners of two processor
models: 120 runs each, the same to the byte, in both of its runs, the
same figures again. Its time: on x86_64 the 360 runs of twenty a side,
four at a time, took 445 s and 568 s, so the count's three a side add
some 67 to 85 s to `perf (count)`; on the arm runner three a side took
38 s.

*Bound from the pull request after the one that brought them.* That pull
request was counted and judged by its base's checker, whose `run` read no
memory: no figure of its own could fail it. The next one's base's `run`
reads them and its base's `check` judges them, with no step of the
workflow changed for them -- where the I/O, a step and an artifact of its
own, chose its checker by a grep for one pull request (*By the base's
checker but once*, above). A program the base's crates do not build
falls back to the base's own copy, whose fixtures are then held to these
by name. The holdout's pairs read none (`run --no-memory`): their
`--expect` judges instructions and bytes, and refuses results holding
memory figures. Elsewhere results that hold none where the base's
program lists fixtures fail the check, naming them: a count that lost
them -- `run`'s reading turned off in a refactor, `--no-memory` passed
where it should not be -- would pass every index unjudged, and nothing
else would say so (`MemoryCheck`, `MemoryBuilds`).

*The arm64 leg.* x86_64's count never runs aarch64's code: the NEON strips
of the distance kernels ([crates/fennec-core/CLAUDE.md](../../crates/fennec-core/CLAUDE.md),
"aarch64's strips are NEON, to the same bits"), the CRC instruction a
record's sum takes, the atomics, musl's allocator as aarch64 builds it --
what the M-series, Graviton and phones run. `perf (count, arm64)` is `perf
(count)`'s steps on `ubuntu-24.04-arm`, building the
`aarch64-unknown-linux-musl` target the release ships (`release.yml`), the
I/O aside, x86_64's alone; `perf (instructions, arm64)` judges its results
as `perf (instructions)` judges x86_64's, a job apart, by the base's
checker, the gate's edits named by x86_64's judge alone.
`tools/test_perf_gate.py` holds the two legs' steps to each other but for
the target, the runner and the I/O, and runs the arm64 jobs' first steps
under bash as it runs x86_64's. Both are the gate's own jobs (`JOBS`), an
edit of them named for the owner. On the pull request that brought them
main's checker counted and judged them; it takes `--target`.

*Its control.* Before it could fail a pull request the base was held to
itself on that runner over twenty rounds (`perf-holdout.yml`'s `arm64`
part): four jobs of five rounds, each job two builds of one commit at two
paths, each round five callgrind runs a side of every one of the 25
workloads, judged as the job judges, and `perf_gate.py control` reading
every round. Run 47510837588 (6ccce3ad) and run 47511707998 (7bde86b0,
the program whose counted build still kept the live count, which moved
every workload's count on both sides alike and no round's spread): every
workload's widest judged move over the
twenty rounds under 0.05% -- `core-group` +0.036% and +0.043%,
`core-insert` -0.009% and -0.014%, `core-near` +0.012% in both,
`core-near-filtered` -0.006% and -0.012%, every other 0.009% or less: a
fifth of the 0.2% the plan set, x86_64's own control again. As counted,
before the allocator is priced, `core-near` moved -0.150% and -0.142% and
`core-near-filtered` +0.149% and +0.205%, a side's runs spreading 0.795%
at the most (`core-near-filtered`): the allocator's cost a call with the
heap's layout, which the judged figure prices at the base's. So no
workload is held out (`control --hold-out`, which names one and why,
was not needed). The runners were of two processors, a Neoverse N2 and a
Neoverse V3 (`CPU part` 0xd49 and 0xd84; three jobs and one in the first
run, two and two in the second), valgrind 3.22.0: a workload's median
figure on the V3 stood within 0.026% and 0.039% of the N2's (`core-near`
both times), inside its runs' own spread: the model moved no count. A
change that takes a path by what the processor says at run time is
counted as valgrind reports the processor, on both sides alike. A job's
first round, with both sides' builds, took 115 to 168 s, each round after
it 60 to 93 s, its memory runs among them.

*What it holds and what it cannot.* The same workloads, the same +1%, the
same `PERF_ACCEPTED` -- an entry lets its workload through on both legs --
on aarch64 musl's code. A merge requires it once the owner adds `perf
(count, arm64)` and `perf (instructions, arm64)` to main's required
checks, a setting of the repository's; until then a red arm64 leg says
what a change costs there and blocks no merge. Not its I/O, which is x86_64's; not macOS's or
Windows' arm builds, Apple's allocator, nor what a load costs on one
processor against another, the instructions being the same.

*What it does not catch.* Instructions, not cycles: a cache miss, a
branch mispredicted, memory's bandwidth and a system call's time cost
nothing here, and a change that trades instructions for any of them
passes. The I/O is counted in calls and bytes, not in time: an fsync
slower on one file system than another, a write that waits for the disk,
the kernel writing back a mapped file's pages, and reads -- the file is
mapped, and a read is a page fault no call shows -- are not counted, nor
is a store into a mapped file, which is no call: the engine maps its file
`PROT_READ, MAP_SHARED`, so it stores nothing there, but a change that
mapped it writable is not seen, the mappings not being traced (*Its
time*). A call the trace does not ask for is not seen, and io_uring,
Linux AIO, a flag or an `ioctl` that makes each write durable or direct,
and a call strace named no file of are refused rather than counted. Not traced at all: the
extended attributes' calls (`setxattr` and its kin), metadata no workload
writes, and `fadvise64`, advice -- the engine's one, `SideFile::sync`'s
`POSIX_FADV_DONTNEED`, comes after its fsync -- neither a byte written
nor a sync. `unsynced` is bytes written to files: a file made, renamed or
unlinked and answered before its directory was synced moves no byte, and
is held only by the directory's fsyncs, which are counted by file and
call; and every write to a socket in the stretch is taken for an answer,
as under the workloads, one connection answering, it is. Nothing outside
the counted span is counted -- a server's open, the setup, and the
shutdown's sync -- nor anything the clock runs, `--sync <ms>`'s syncer and
the write behind the lock outside `--sync always` among them
([durability.md](durability.md#writes-behind-the-lock)). Every workload runs on one thread -- an I/O workload
one connection, a request in flight -- so what threads cost -- a lock's
contention, connections side by side and the fsync their writes share, a
batch's vectors linked in parallel -- is not counted. Two targets:
x86_64 musl's code on Linux, which every merge passes, and aarch64 musl's
in the arm64 leg, which no merge requires yet -- the I/O counts were shown
exact on aarch64 musl in Docker, and x86_64's first runs are the pull
request's that brought them, in CI; the arm64 leg counts no I/O -- not
macOS's or Windows' builds -- nor
their I/O: macOS keeps no sync log and flushes the drive by
`F_FULLFSYNC`, Windows flushes the renamed file and its directory
([windows.md](windows.md#3-durability-on-ntfs)) -- nor the browser
module's (wasm32, whose size `make wasm-sizes` and the size job hold). No
workload writes vectors in its loop -- the graph each `near` reads is
linked in its setup, uncounted, and no I/O workload has a vector, so a
graph appended to the file (`link::keep`) or a shutdown's checkpoint is no
count. `repl-land` applies a primary's records as a server's replica
does and `repl-send` takes a primary's stream's turns
([replication.md](replication.md#the-followers-steps-and-the-streams-turn)),
in instructions and bytes alone: none counts what a replica's apply or a
primary's feed writes and syncs, nor a stream's socket and waits;
`sync-apply` is a sync replica's apply. A change on those paths is
measured by hand: `make instr-compare` (`EXAMPLE=repl_turns
MODES=land,send` for replication's), `make sweep`, `make replica-bench`,
`make roundtrip-bench` with `--strace` in `RT_ARGS`.

*Rejected.* A glibc build: it ships nowhere, and its allocator is not
musl's. `--toggle-collect` on the loop's function, valgrind's other way to
count a part: the setup runs instrumented. Every map's hasher fixed under a
`cfg`: the counts would be exact, but the change touches some hundred maps
of shipped code, and needs a measurement of its own that the `cfg` off
costs nothing. The seeds fixed from outside -- `getrandom` refused under a
seccomp filter, so std reads `/dev/urandom`, and a file of fixed bytes
bound over it: no code changes, but a thread's tables take their keys in
the order they are made, so a map added anywhere before a workload's moves
every later one's keys, and a change's count would be one draw from the
same spread, once a build, where five runs and their median read past it.
More databases for `core-facet`'s pick of ten: 4 096 of them still spread
0.29% over five runs, sixteen times the setup. An absolute floor beside the
1% -- a delta failing only past so many instructions an op too -- for the
allocator's swings: they ran 360 to 1 170 instructions an op, past
#542's regression of 219 a read. The allocator left out of the count: an
allocation more would cost only its call. A global allocator of the
program's own, its cost a call fixed, in place of musl's: the build counted
would no longer be the one that ships -- the counting one hands every call
to musl's. For `repl-land`'s share of its code priced as the allocator
(*the heap-shift control*), a parked thread beside it, so musl takes the
locked paths a server's process does: the share moved from `free` to
`malloc` (`Schema::read_doc`'s 2.29 million instructions charged to
`__libc_malloc_impl` became 6.29) and what stayed with `free` still ran
0.20 to 1.24 million over the same four layouts. The count by the pull
request's own checker, as the first
version had it: an entry in `ALLOCATOR` priced a function away in the pull
request that added it. The count and the judgement in one job: the
change's code had run before the judgement, on the same `PATH`. For the
I/O, `strace -c`, the plan's first thought: its table is each call's
total over the process by name -- the start-up, the setup and the shutdown
with the run, a socket's writes and the log's pipe with a file's, no byte
and no file -- so a durable write's fsync would stand among the answers'
writes, and a sync moved from the log to the database would read the same;
counting by descriptor, file and stretch is what holds a run to the call.
The I/O judged in total alone, as the first version had it: an fsync of
the database where the log's was passed. Every call of the fsync family
one count, judged file by file, as the second had it: an `fsync` where an
`fdatasync` was, a `syncfs` and a `sync_file_range` all passed, the last
meeting `io-put`'s floor of 500 though it made nothing durable, and an
`msync` with `MS_ASYNC`, which does nothing, met it too. The bytes not
durable at an answer counted again at every answer -- each file's bytes
since its last sync, at each write to a socket -- rather than once: an
answer written in two calls would count them twice, and the database's
file, left to the sync log by design, would be counted at each of
`io-put`'s 500 answers, a sum that grows as the square of the puts between
the file's syncs and moves with any change to how answers are written.
An entry as a ceiling, as the third version had it -- a `+500` letting a
move of one through -- for exact counts: the room it leaves is a later
change's to take unseen. Tracing the mappings (`mmap`, `mremap`,
`mprotect`) to refuse a shared, writable mapping of a file of the data
directory: 4 778 lines more on the four workloads' 2 178, the allocator's
(*Its time*), for a write the engine does not make -- it maps its file
`PROT_READ, MAP_SHARED` -- and a change would make only by design. Refusing every
open of the data directory rather than reading its flags: the engine
opens and makes files in the counted stretch -- the compact's side file,
the log's next generation -- and those are counts. The file after the setup held
as the requests sent are: a change to what the setup writes failed every
workload, and no entry could let it through. One entry for it across the
four workloads: each setup grows by its own share, and a workload whose
setup grew for another reason would pass with the rest. For the memory
figures: the database's whole `memory_bytes` after the rows and the index
together, which reads an index's growth diluted by its rows' bytes, the
same in both builds; a server's
figures (`make memory`), behind a clock and a socket; the fixtures under
callgrind, minutes of a graph's build for sizes it does not move; the
engine's figure alone, part of it an estimate; a parallel build, the
runner's cores in its live bytes; and a median of runs, where a size
either repeats or is no figure.

## Binary sizes

**What a release ships is measured as it is built, and held to a budget.**
CI's build job (`build (release + cli profile)`, a required check) builds
what `release.yml` puts in the x86_64 Linux tarball -- `fennec` on the
`cli` profile and `fennec-server` on `release`, for
`x86_64-unknown-linux-musl`, static, each in a cargo run of its own, ring's
C built by musl-tools' compiler -- and `make small`, the shell without its
default features, the same way, and holds each file's bytes to
`tools/size-budgets.json` (`tools/size_budgets.py`). An entry carries what
the job measured when it was last written (`measured`) and a budget half a
percent above it, rounded up to a thousand bytes. A binary past its budget
fails the job: the pull request that grew it writes the two figures the
failure prints and says in its body what the bytes buy. One more than 1%
under its budget, or more than 1% from its measurement, fails too, so that
the figures the docs quote stay what ships. The docs quote `measured`, a KB
1024 bytes, and `site/build.py` holds every figure they write within 1% of
it (`binary_facts`): the size table, README's range, the image wherever a
page names it. `tools/test_size_budgets.py`, in the fmt job, holds the
check's refusals and the file's own entries. Where the binaries' bytes went
from v0.1.12 on, crate by crate, is in
[crates.md](crates.md#where-the-binaries-bytes-went), measured by `make
size-report BIN=... BASE=...`.

The image's figure is `fennec-server`'s, in MB of 10^6 bytes: the root
`Dockerfile` builds the same binary with the same toolchain, on Alpine,
and copies it alone into `scratch`. 0.2.0's amd64 image held 8 178 208
bytes where its tarball's `fennec-server` was 8 174 128, 0.05% apart, and
the monitoring (Grafana) job, the one job that builds the image, holds its
binary within 1% of the figure (`--near`). What `docker images` reports is
not it: 23.2 MB for that image under Docker Desktop.

Why these figures. The docs quoted macOS arm64's, to be re-measured by
hand at each release, and they drifted with nothing to stop them: 3357 KB
for `fennec` and 5922 for `fennec-server` (measured 2026-11-02) when 0.2.0
shipped 3616 and 6730 on macOS, and 7.18 MB for an image whose binary was
8.18. A check in CI, which is Linux, cannot hold a Mac's figure, and the
Mac's was never the Linux release's: 0.2.0's `fennec-server` is 8 174 128
bytes for x86_64 musl against 6 891 744 for aarch64-apple-darwin. The musl
build is what a Linux tarball, the `.deb`, the `.rpm` and the image ship,
and a runner builds it to the same bytes each time: the compiler is
pinned, and the paths it writes into panics' locations are the runner's.
The job runs on `ubuntu-24.04`, the runner `release.yml` builds the
tarball on, not `ubuntu-latest`, which became 26.04 in 2026-11: another
release's musl, gcc (ring's C) and linker would measure another binary
than the one that ships, and move every figure the day GitHub moves the
label. Built in an amd64 Ubuntu 24.04 container laid out as a runner is
(`/home/runner/work/fennecdb/fennecdb`, `CARGO_HOME` under
`/home/runner`), main at `38f6a0bc` gave 4 856 592, 8 186 416 and
2 951 680 bytes, and the job's first run on `ubuntu-24.04` (#648) the
same three to the byte; 0.2.0's tarball to them moved `fennec` 4 096
bytes and `fennec-server` 12 288, an ELF file's segments being laid out by
4 KB pages, so a figure moves a page at a time or not at all.

The check's first run on the tree that landed it (#672, 2026-11-15) failed
all three, against figures a day old: `fennec` 4 893 456 bytes (+36 864,
+0.76%), `fennec-server` 8 292 944 (+106 528, +1.30%) and `make small`
2 968 064 (+16 384, +0.56%). In that day 25 pull requests had landed on
main, three of them trains of ten, eight and six branches, none held to a
budget main did not have yet: each had been measured by its own author on
macOS, where a Mach-O file grows a 16 KB page at a time and most of them
read +0. The file was written again from that run. A percent in a day,
with no pull request in which anybody saw it, is what the check is for:
from that landing the job holds each one to what main measures.

The fifth train (#677, 2026-11-21) was the first to meet the budgets in
its own run, and went past two: `fennec` 5 028 624 bytes (+135 168,
+2.76%) and `fennec-server` 8 378 960 (+86 016, +1.04%), with `make small`
2 972 160 (+4 096) inside its own. Built a step of the train at a time on
macOS, the symbols kept, the code it added splits by branch. G14's
PostgreSQL client (verify-full off this machine, SCRAM alone and bound to
TLS, a follower's copy that holds no lock) is 43% of the shell's growth
and 58% of the server's, some 21 KB of `fennec_wire::client` in each. The
sealed format's version 3, which only the shell's `backup`, `archive` and
`restore` hold, is 30% of the shell's, and the SQLite reader 26%; a
schema's names held in a set natively, where a SQLite table may declare
32 767 of them, is all of `make small`'s page. The HTTP edge (a JWKS file
read again with a back-off, an `Idempotency-Key` bound to its caller,
refusals and MCP rates counted by caller) is 29% of the server's, and
db-64's registry that waits on no lock after its shutdown 18%. The file
was written from that run, each budget the one the job printed.

The sixth train (#678, 2026-11-22) took `make small` 544 bytes past its
budget: 2 988 544 bytes, four pages (+16 384, +0.55%) more than its
measurement, where the budget's half a percent left 15 840. `fennec`
(5 049 104, +0.41%) and `fennec-server` (8 411 856, +0.39%) stayed inside
theirs. Built a step at a time on macOS, the symbols kept, the shell
without its default features grew 14 205 bytes of `__TEXT` (code, constants
and strings): G50's read-only reader, which surveys a file by reading it
rather than through a mapping of its whole length, 56%; G14 F5's file
helpers (`create_private`, `copy_private`, `mode_like`, `still_named`) 26%;
the compact that keeps places 16%; the fuzz fix's walk over a damaged tail
3%. G14 F1 and the release fixtures compile nothing into it. Only
`small`'s entry was written from that run.

Rejected: a budget of the measurement itself, which would stop every pull
request that adds a byte and make any two in the merge queue that each
write one conflict; a ceiling 5% above it, the 1.0 plan's for after 1.0,
which would leave the docs' figures free to drift 5% before anything
failed; measuring the image in `release.yml` (`docker image inspect`),
once a release and after the docs have shipped its figure.

What the job costs. It built `make small` and `fennec-server` for the
host (glibc), one after the other: a median of 2.3 minutes over 40 green
runs (2026-11-13 and 14, the slowest 2.7), the two builds about 40 and
80 s of it, the crates from outside the workspace restored from the cache.
Each build is a chain of compiles of one unit (`codegen-units = 1`) ending
in one fat LTO -- 68 s of `fennec-server`'s 85 -- a core's work most of
its time, and the runner has four: the three builds run at once, `make
small` in a target directory of its own, since a second cargo run on the
`cli` profile's waits for the first's lock, and the cache holds the musl
builds' crates from outside the workspace under a key of its own. Its
first run, with nothing in that cache, took 2.2 minutes: the builds 98 s
at once -- `fennec-server` 1 min 38 s, `fennec` 1 min 19 s, `make small`
1 min 8 s, ring's C and rustls compiled for each profile, the three
adding to 4 min 5 s -- and the musl target and musl-tools about 13 s of
the install's 23.

Not built here: `fennec-shard`, which no release ships yet -- its row left
the size table, and it joins this job and the file when `release.yml`
builds it -- nor the release profile's `fennec` with and without its
default features, which ship nowhere and whose rows the table had. What a
page downloads -- the browser module, its two test builds, the client and
studio's first load -- is held in the same file by the test job, which
measures it (`browser`, [browser-module.md](browser-module.md#the-modules-bytes-held)).

## A pull request's bytes

**A pull request's size job writes one table: six artifacts, each in bytes
at its head, at its base, and the difference.** `size (against the base)`
(`ci.yml`; `size_report.py --all`, and `make size-report ALL=1 BASE=main`
is the same report on a desk) builds both sides of the merge -- the base is
its first parent -- and writes to the run's summary:

- the browser module, raw, `gzip -9` and `brotli -q 11`;
- `fennec` and `fennec-server` for `x86_64-unknown-linux-musl`, the
  release's Linux tarball, each stripped;
- the native library's shared file for `x86_64-unknown-linux-gnu`, with
  `jni`, as `integrations/ffi-sizes.sh` builds the row the docs quote;
- what `npm pack` says `@fennecdb/web` unpacks to (`unpackedSize`);
- studio's first load as `fennec-server` sends it, by `site/build.py`'s
  count (`studio_gz_bytes`).

Folded under the table is each build's own report: the module's code by
where it is written, the functions that moved and the two test builds, and
each native build's sections, the files it holds whole and its code by
crate, module and function -- what `make size-report BIN=... BASE=...`
prints. The job fails on nothing but its own errors -- a tool missing, a
side that does not build, a module that is not the shipped one (below):
the budgets stay the build job's and the test job's
([above](#binary-sizes)).

Why a table. A reviewer learned what a change cost from five places, one of
which had a base: this job's module report. The binaries were in the build
job's summary against `measured`, a figure as old as its last writing; the
native library in the two mobile jobs', against nothing; the package's
unpacked size and studio's first load in no summary. And a budget passes
whatever stays under it: 25 pull requests landed a percent in a day with no
run in which anybody read it ([above](#binary-sizes)). A size cost is
measured and justified a pull request at a time, and this is where one is
read.

How each figure is counted.

- The module is built once with its function names, for its code by where
  it is written, and with its custom sections dropped it is the file `make
  wasm` builds, byte for byte: its gzip and brotli are the test job's and
  the docs'. The names are kept by `-Cstrip=debuginfo` given as a flag after
  the profile's own, never by the profile. Cargo hashes a profile into the
  name of every crate's symbols and a target's flags not, and rustc orders a
  build's functions by those names: the module built under
  `CARGO_PROFILE_WASM_STRIP=debuginfo`, the report's until #766, was the
  shipped one's length with 116 408 of its 872 411 bytes elsewhere, its gzip
  361 888 where `make wasm`'s file is 361 819 and its brotli 299 189 for
  299 226 (one tree, on an M1 and in run 47640731857's size and test jobs).
  `--all` builds the head's module once more as the Makefile's `wasm` does
  and fails unless the two are one file (`as_shipped`; 9.8 s on an M1), so
  a Cargo that takes a target's flags into those names too is found by the
  pull request that brings it; the base's is read beside it from the same
  kind of build. Where the caller's environment has `RUSTFLAGS`, which
  Cargo reads in place of every config, the flag goes after them. Rejected:
  the table's rows read off a stripped build of each side, two builds more
  where the check is one, and the folded report then of another file than
  the table's.
- A native build keeps its symbols and is stripped by `strip --strip-all`,
  as `BIN=` builds it: the file is within a fraction of a KB of the
  profile's own strip, and the same build gives the code by crate. A file is
  laid out a page at a time, so the row carries what its code moved by: a
  change of a few hundred bytes reads `0` for the file and `its code +212`
  beside it. Data that moved under a page -- a file it holds whole, a table
  -- is in its folded report alone.
- The difference of a compressed size -- the module's gzip and brotli,
  studio's gzip -- inside 0.3 KB is marked as noise, the report's allowance
  for the layout of the bytes. A count of bytes as they are -- the module's
  raw, a stripped file, the package's sum -- is never marked: nothing moves
  one but a change, and 200 bytes a pull request is the creep the table is
  for.
- Each side is built by its own `rust-toolchain.toml`, the native builds
  too, where `BIN=... BASE=...` builds a base by the head's release: a pull
  request that moves the pin is weighed with the compiler it brings, and the
  summary names both.
- The package is packed dry (`npm pack --dry-run --json`) in a copy of
  `web/` laid out as `make wasm` leaves it -- the module just measured as
  its `fennec.wasm`, the collation and zone tables beside it -- so neither
  tree is written to and a module another build left in `web/` is not the
  one counted. `test_size_report.py` holds the list of what is copied to the
  Makefile's recipe.
- Studio's first load is counted by the head's `site/build.py` over either
  tree: a pull request changing the rule is not read as one changing the
  studio. The rule is what the server sends
  ([http.md](http.md#the-studios-files-as-gzip)), so it is the head's build
  script (`crates/fennec-http/build.rs`) run over each tree's files, the
  base's too, whatever script or compressor the base has: the row is what
  the change to the studio's files weighs, and a change of the compressor
  reads `0` in it, both sides being the head's gzip -- that one moves
  `fennec-server`'s row, and the test job holds the figure itself to its
  budget. The summary says so under its table: the row's label, "as
  `fennec-server` sends it", is the head's column, and the base's is not
  what the base's server sent. A file the script lists and the base lacks
  is the pull request's own, the case the row is for: where the base's page
  does not name it, the base is counted by what it has -- an empty file
  stands in the count's folder for the script to read, and is no entry of
  what is added up -- so a view fetched as it opens reads `0` and a module
  added to the first load reads its bytes. A base the head's script does not count -- one whose
  page names a file the script does not list, or one the base does not
  hold where the script reads it, as a pull request taking a module out or
  moving one between `studio/` and `web/` leaves it -- has no figure: the
  log says which tree and which file, the row reads `--`, and nothing
  fails. So it reads on a machine with no `rustc`.

That a bigger binary shows. `test_size_report.py` holds the table over
figures and no build: each artifact's row, the noise mark at 307 bytes and
not at 308, a file's `0` beside `its code +212`, and `--all` over stand-ins
for the builds, a native build grown 1 500 bytes in the head's tree read in
its row and in its crate's. And once over two built trees, on an M1
(2026-12-06, `make size-report ALL=1 BASE=HEAD`, the tree holding a scratch
change never committed: a 20 000-byte string in `Error`'s `Display` behind
a branch, 639 bytes of comment in `studio/app.js`): the module +20 170 raw,
+17 980 gzip and +15 062 brotli, over the commit's 361 819 and 299 226, the
shipped module's; `fennec` +33 024 and the library +33 024, two of Mach-O's
16 KB pages; `fennec-server` 0, its padding taking the change, with `its
code +8 512` beside it and its report naming `__TEXT,__const` +20 480 and
`studio/app.js` +639 among the files it holds; the package +20 170;
studio's first load +645. That run was before the studio's files went into
the server as gzip (#767): the first load was then each file gzipped by
Python, and `app.js` a file the server held whole. Since, the row is what
the server sends, and the report finds of the studio only its two fonts
among the files a build holds whole.

What it costs. The job that measured the module alone took a median of 98 s
over seven runs (2026-12-05 and 06, 84 to 105 s): six module builds one
after another, about 13 s each with its three compressions. The table is
thirteen builds: three native ones and the module's three a side, and the
head's module once more as it ships. One at a time, cold, the twelve took
433 s on that M1 and the thirteenth 9.8. In CI a profile of a side is a
build beside the others (`--jobs`, the runner's four cores): Cargo locks a
target directory by profile, the three native builds are on three profiles,
and each ends in one LTO of a core; the six native builds begin first, the
module's three a side run beside the last of them, the head's a fourth. The
job's first run (47652658717, #766, nothing cached) took 4 min 3 s: 21 s to
install the musl target and musl-tools, 3 min 36 s for the twelve builds it
then ran and what is read off them -- 2.4 minutes a pull request's run more
than before, of its about 170 job-minutes. Its second (47654795092, the
same twelve on another runner) took 5 min 12 s, 4 min 42 s of it the
builds. The bound is 10 minutes by the workflow's rule over the two: twice
their median is 9 min 15 s, the slower plus two 7 min 12 s; a median past
5 minutes moves it to 15.
On that merge commit the build job, on ubuntu-24.04 with the profile's own
strip, measured `fennec` at 5 164 016 bytes and `fennec-server` at
8 735 568; this job, on ubuntu-latest's 26.04, 5 164 008 and 8 747 848: 8
bytes and 12 280 (0.14%) apart, another runner's C compiler and linker and
another strip, which is why a native build's bytes are read here against
the base's and a budget in the build job's summary.

No cache. One cold `fennec-server` build, by crate (`cargo build --timings`,
that M1): 73.5 s, of whose 112.6 compile seconds the crates from outside
the workspace are 15.3 (14%) and done 11.0 s in, beside `fennec-core`'s
24.0; the binary's LTO alone is 42.1. A cache of the outside crates would
shorten nothing on the path that decides the build's time, and the
workspace's own crates are newer than any cache. It would also need a run
of this job on main to save it -- a pull request's caches are its own
ref's -- and main runs no size job. Nor does the build job's cache serve:
its crates are built with the profile's strip, a profile of its own to
Cargo, and for ubuntu-24.04's compiler.

Rejected: a comment on the pull request, which needs a `pull-requests:
write` token where every job only reads, and which a fork's run could not
write; a run in a merge group, where nobody reads a summary and every entry
of the queue would pay the thirteen builds; ubuntu-24.04, the build job's
runner, on which the module's brotli would be 1.1.0's where the test job
and the docs hold 1.2.0's -- a native build's bytes here are read against
the base's from the same runner, never against the budget; building the
binaries as the release does, stripped by the profile, which gives the
budget's exact bytes and no code by crate, or both builds a side for
both; skipping the builds of a change that reaches none, as the gate's
`reaches` skips its counting -- a rule that is wrong once reports no
difference for a change that made one; and failing on a difference, which
is the budgets' work, with a figure to write when one is passed.
