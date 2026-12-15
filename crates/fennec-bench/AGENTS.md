# AGENTS.md

The benchmarks' invariants, for code in `crates/fennec-bench/`, and the perf gate's, for `tools/perf_gate.py`, `crates/fennec-http/examples/gate.rs`, CI's `perf (count)` and `perf (instructions)` jobs and their arm64 leg's, `.github/workflows/perf-holdout.yml` and `perf-release.yml`; the binary budgets' rule binds `tools/size_budgets.py`, CI's build job and its size job (`crates/fennec-wasm/size_report.py`) too, the figures' rule `tools/bench_smoke.py`, `bench-smoke.yml` and `night-base.yml`. The rules every change meets, and where every other area's are, are in the root's [AGENTS.md](../../AGENTS.md). It is written from CLAUDE.md by `make agents-md`: edit that one.

## Invariants

### Benchmarks

**[`make scale-bench` holds fennec-server to pgvector, each over its own protocol.](../../docs/design/benchmarks.md#scale-bench)**
Sides run in turns after idle minutes; a hot run's figure is not one.

**[`make ycsb` is fennecdb as a general database.](../../docs/design/benchmarks.md#ycsb)**
`--verify` checks every answer. Every figure the site quotes as a
measurement is the median of a `(family, cell, metric)` in
`results/<family>.tsv` (run, commit, machine, date, family, cell, metric,
value), appended to, never rewritten (a replaced run named in
`results/superseded.tsv`), and `site/build.py` fails on one it does not hold,
or on a line whose machine is no label its `MACHINES` lists -- never a
host's name, which no writer there falls back to (`env_machine`,
`labelled`, `bench_record.py`);
a figure no run has measured is a `hand` run on `hand-measured`, its commit
the one that first wrote it. The build sweeps README.md, the home page,
benchmarks.html and the `vs-*` pages (`unheld_figures`) and fails on a
figure under no claim: one that is no measurement is a
`figures.NOT_MEASURED` entry saying why, never a pattern loosened to pass.
A bench's figure reaches a results file through `tools/bench_record.py`,
as measured (`FENNECBENCH_RECORD`), never as printed. Every make target
behind a figure -- benchmarks.html#reproduce's and `open-bench` -- is a
step of [`make bench-smoke`](../../docs/design/benchmarks.md#the-smoke-run)
(`tools/bench_smoke.py`, held to the page by `tools/test_bench_smoke.py`),
run at a size of seconds by a Makefile variable or a `FENNECBENCH_*` its
`main` reads, the published default unchanged: `bench-smoke.yml` runs it
weekly, by dispatch on a candidate's commit and on a pull request touching
a bench or an example, holding each to its exit, its results lines in the
schema in a directory of its own, `ycsb --verify` and no panic, never a
time; a new target behind a figure is a step in its pull request. [A release's night](../../docs/design/benchmarks.md#the-night)
(`ycsb/run-ab.sh`) measures the candidate and the release before in turns,
pair by pair, both built by this tree's compiler pin, never one side on
another night; the base's rows go to `results/base/`, which no page's
median reads, and `tools/bench_compare.py` reads a base run only beside
its pair's run at the candidate's commit and fails a cell whose median is
worse than the base's by more than the larger of the two sides' run
spreads and 3%, a cell short of three runs a side never passing, nor a
night with a unit of its nine that has no cell. A file this tree lays
over the base (`laid base`: the compiler's pin, the benches that link the
engine, their `http.rs`) must build against the release before:
`night-base.yml` builds the base on the pull request that changes one,
by the pre-flight's own steps (`run-ab.sh --build-base`), its paths held
to the script's list (`tools/test_night_ab.py`), so a file added to what
is laid gets a path there; its base is the release `tools/release-bins.sh
--tag latest` names, by the one rule `compat.yml` holds this tree to,
never GitHub's Latest flag nor a second copy of the rule. [What a connection or an
open tenant costs](../../docs/design/benchmarks.md#capacity) (`make
capacity-bench`) is read from the server's `/proc` and cgroup, never
`docker stats`, its clients in a container on a network of their own,
never this machine's loopback; a page quotes the median of the runs'
slopes between two sizes measured next to each other, of the cgroup's
charge less its page cache (`kb_cg_held`), never one size divided nor a
cell short of its bar -- every connection or tenant it asked for, no
error (`judged`).

**[A pull request is held to its base in instructions and heap bytes an op, and in I/O to the call.](../../docs/design/benchmarks.md#the-gate)**
CI's `perf (count)` counts each workload of
`crates/fennec-http/examples/gate.rs` under callgrind in the base's static
musl build and the pull request's -- one program, five runs a side, each
tallying what it asked of the allocator -- and `perf (instructions)`, a job
apart, fails a median 1% or more above the base's in instructions -- the
allocator's own functions' self cost counted as the program's tally of
calls at the base's cost a call, never a call line's inclusive cost -- or
in the bytes asked of it: a call's cost moves with the heap's layout, the
calls and bytes with the code. Beside the count, natively, `run` reads
what each kind of index holds for `gate.rs`'s fixed dataset
(`MEMORY_INDEXES`, 100 000 seeded rows on one processor, an index a
write grows apart from its build made over half and written the rest):
the engine's `memory_bytes` and the allocator's live bytes across its
making, off a build of the program of its own (`FENNEC_GATE_MEMORY`) --
the counted build's allocator keeps no live count, which cost workloads
up to 1.2% an op and every regression as much of the bar -- three runs a
side the same to the byte or failing, either figure failing at +2%, and
results holding none where the base's program lists fixtures failing --
judged from the pull request after the one that brought them, whose
base's checker read none; the holdout replays none (`--no-memory`).
`perf (count, arm64)` and `perf (instructions, arm64)` count and judge
the workloads again in the aarch64 musl build on `ubuntu-24.04-arm` --
the NEON strips x86_64 never runs -- the I/O aside, held to x86_64's steps
by the tests: a merge requires them once the owner adds them to the
required checks, their base against itself shown first within 0.2% on
every workload over twenty rounds there (`perf-holdout.yml`'s `arm64`
part, which a workload past it is held out of by name and why, never
the bar raised). Both jobs run the base's copy of
`tools/perf_gate.py`, written from the base's file as git reads it to a
path the pull request tracks nothing at -- this tree's only where git
lists the base's tree without one (`git ls-tree`), never on an error --
for the I/O too, but where the base's `gate.rs` mentions no
`IO_WORKLOADS`, which each job reads with
a `grep` held to `io_checker`, never Python of the change's: only the pull
request that brought them was counted and judged by its own. A workload
the base's `gate.rs` lists that this tree dropped, or that the base did
not run, fails. A cost taken on purpose
is a `PERF_ACCEPTED` entry the pull request adds -- the workload (an
index's fixture, `"metric": "memory_bytes"` or `"live"`), its metric, the
most and why -- never the threshold, the runs, `ALLOCATOR` or a
workload changed to pass. The owner approves each entry and each edit of
the gate's own files, which the judge names: `gate.rs`, the checker, and
whatever of the workflows reaches the two jobs -- the jobs, those they
need and the local actions they use, `ci.yml` outside its `jobs:`, and
any workflow's job its name, or an expression in it, could show as one of
theirs -- read as YAML reads them, comments aside (`workflow_edits`): the
agent merging such a pull request waits for the owner's OK. That OK is the
lock: a pull request editing the workflow is judged by its own, which can
leave the warnings out. A change is counted unless every path is the
site's, the docs', an integration's, `web/`'s, `studio/`'s, `deploy/`'s or Markdown. A workload
runs in process on one thread from a fixed seed, only its loop counted, the
same count run after run but for a draw well inside the threshold (the base
against itself, 0.1% at most), and stands for a claim in the design file's
table: a hot path a page quotes gets one. An I/O workload (`IO_WORKLOADS`)
is sent by `gate.rs` to each side's `fennec-server` under `--sync always`,
the server alone under `strace -f`, counted from its taking the workload's
connection to the driver's next: the syncs that make a file durable and
the writebacks that do not, renames, the calls writing to files and their
bytes, never a socket's or a pipe's, the bytes not yet durable when the
server next begins to write to a socket -- an answer counted where its
call began, every other call where it returned -- the files made,
truncated, linked and unlinked, the calls that failed -- each sync and failure by its call and
file, bytes file by file -- and the database's size after the setup; a
server that sets up io_uring or Linux AIO, or opens a file of the data
directory `O_SYNC`, `O_DSYNC` or `O_DIRECT` or sets its attributes by
`ioctl`, whose writes the calls do not show, is refused, as is a run
counting a file outside it or a call strace did not name the file of, and
a call the trace does not ask for -- a mapping, a store into one -- is one
the gate cannot see. Nothing it
sends or the server writes then is sized by a clock or a draw, so every
run of a side counts the same to the call; a run under its workload's
floor (`IO_FLOORS`: a durable sync a durable write answered, a write
call) fails, and a count that is not the base's, up or down, fails unless
an entry names it, its file, its call and the move, exactly. A release
is held to the tag before it by the same checker, unchanged
(`perf-release.yml`, by dispatch: `base` a release's tag, `head` a ref,
each held to its form in the job's first step, which
`tools/test_release_verify.py` runs): this tree's program on both sides,
both built by the one compiler `rust-toolchain.toml` pins, each binary
read for it; the workloads the tag's own list, this tree's where the tag
is from before the program, never held to nothing there but those whose
loops need what the tag lacks (v0.2.0: `repl-land`, `repl-send`), left out
on both sides by `--cfg fennec_gate_old_base` -- `cargo rustc`'s, to the
example alone, only where the tag has no program of its own and this
tree's does not build there whole, as for the holdout's pairs -- and
named in the table as not at the base, a workload added whose loop needs
anything else v0.2.0 lacks taking the cfg with what it alone uses, which
only a build at the tag finds missing; its job named as
none of the gate's; its table on x86_64 the verdict, taken as it is --
never another target's read for it, nothing of the gate's changed to pass
it; and no I/O, which a tag from before the I/O gate (#677) leaves counted
by no run -- v0.2.0, over the 84 landings between them -- as its text
says; an index's memory is held to the tag's as a workload is, by this
tree's fixtures where the tag has no program, v0.2.0 among them.

**[Two builds' instruction counts](../../docs/design/benchmarks.md#instruction-counts)**
differing by under ~500 a request are read over re-signed copies'
UUIDs or a trace (`make instr-compare`), never from plain pairs: on
macOS the allocator draws its path from a binary's identity.

**[A binary a release ships is held to its budget](../../docs/design/benchmarks.md#binary-sizes)**
(`tools/size-budgets.json`) by the required build job, built as
`release.yml` builds it (x86_64 musl): one past its budget, or 1% under
it or off its `measured`, fails, and the pull request writes the figures
the job prints and says what the bytes buy; the docs quote `measured`,
held within 1% by `site/build.py`. So is what a page downloads, in the
same file (`browser`): the three modules, the client, an app's bundles
of it and studio's first load, in each compression the docs quote, by
the test job's `site/build.py` with the figures it holds the docs to,
never measured twice -- its room 0.75% either way of `measured`, never
under a KB ([long form](../../docs/design/browser-module.md#the-modules-bytes-held)).
What a pull request moves under a budget is read in its size job's
summary (`size_report.py --all`): one table of the module, the two musl
programs, the native library, the web package unpacked and studio's
first load, each against the merge's first parent, both sides built in
the run. It reports and fails on no size -- on its own errors alone, a
side that does not build or a module that is not `make wasm`'s byte for
byte -- writes no comment (its token only reads) and runs in no merge group
([long form](../../docs/design/benchmarks.md#a-pull-requests-bytes)).
