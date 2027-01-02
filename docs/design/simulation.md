# Deterministic simulation

The long form of the invariants [crates/fennec-sim/CLAUDE.md](../../crates/fennec-sim/CLAUDE.md) lists under *Simulation*, and of [crates/fennec-abi/CLAUDE.md](../../crates/fennec-abi/CLAUDE.md)'s *A sync's event or action kind is drawn in the simulator*. Its design was written on 13 December 2026 as the brief of four waves; wave 1 landed the seams (#847), the idempotency key's clock (#843) and replication's steps (#849), and wave 2's first track built the crate, its runner and oracle and the sync subject, which this file describes as built, and its second fennec-http's hooks for the simulator (wave 2B, [the seams](#the-seams)); wave 2C made `sse.rs`'s stream a step (#860), and wave 3's track 3B put the sync subject on it, with a server that asks for tokens, holds its tenant to its rates and loses what no fsync covered ([the sync subject](#the-sync-subject)), which found F3.

## Why a simulator

fennecdb's distributed paths keep their correctness rules in prose and in
tests that each pin one interleaving: a replica ships only what is on disk,
a block lands whole, a write is made once by its key, a seed lands in one
block. Those tests are the scenario file, the process tests on port 0,
replication's `halt_at` hooks, `lagsim` and `make chaos`, which runs one
fault at a time against real containers, so a seed does not replay byte
for byte. Nothing explored thousands of interleavings from a seed that
replays exactly.

`crates/fennec-sim` does. It runs the real code on one thread under a
discrete-event scheduler that owns the network, the clocks and the disks
(FoundationDB's simulation, TigerBeetle's VOPR): the sync's state machine
(`fennec_abi::sync::Sync`), unchanged; the server's request path
(`fennec_http::handle`); the engine (`Database`) over a simulated `Sink`.
From wave 3 it runs the replication follower's steps and the primary's
stream turn (#849), and the digest comparison.

Three scopes were weighed: the sync alone, which costs nothing since its
core is sans-I/O already but misses replication; the sync, the follower
and the comparison, recommended in that order; and everything, the router
included, whose 24 754 lines, 36 thread spawns and 86 clock reads want a
refactor of `promote_on`, `Pool::cut` and the lease before any value. Tenant
moves, router failover and leases wait for the owner's word after a month
of the first waves' runs (wave 5). Never in scope: performance, which the
perf gate holds, and the OS's file layer, which the power-cut workflows
hold against real kernels.

### The seams

A rustc cfg, `--cfg fennec_sim`, swaps the few reads a release must not pay
for (see [the cfg](#the-cfg-never-reaches-a-release)): `time::now_ms` and
`time::instant` read the clocks the scheduler handed the thread
(`time::sim::set`), `maps::Keys` hashes with Fx as wasm32's does, and a
blocking wait a subject reaches calls `time::sim::never_blocks`, which
panics. Everything else is sans-I/O already or became so: the sync takes its
timers and its randomness from its binding, `fennec_http::handle` is
socket-free, and the follower's and the stream's per-message logic are
steps taking their input and their time (#849). Traits threaded through
every type (`Clock`, `Net`, `Fs`), Cargo features, and a facade over
`std::thread`, `std::sync` and `std::net` were the rejected alternatives:
too invasive, unified into releases by Cargo, or touching every rule's
code.

**fennec-http's hooks** (wave 2B) are seams of the same kind, under the
cfg alone. `Tee::flush`'s durability hands a durable write's wait for its
streams to the scheduler (`replication::sim::take`, a `thread_local` list
of the feed and the write) in place of `Feed::wait_sent`: on one thread no
stream could send the write while its answer waited, so every durable
write would stall a `SENT_WAIT` and mark its streams lagging. The scheduler
holds the answer until `Feed::sent_by(upto, false)` holds, or asks it late
once `SENT_WAIT` of the node's time has passed -- the condvar loop's own
decision, taken from it in #849; a durability no answer waits on
(`unwaited`, the syncer's) hands nothing over. `fresh_id` draws from the
run where the thread was handed a draw (`replication::sim::ids`,
splitmix64's sequence from a seed), the system's randomness on any other
thread. Each blocking wait the subjects reach calls `never_blocks` just
before it would block: `Feed::wait` -- which the stream's wait for a
write and an image's for the disk (`Wait::on`) both are since #849 --
`wait_sent`'s and `standby_sent`'s condvar loops, and
`Follower::stand_at`'s, which a comparison asked with no time to wait
never reaches. They call it through a wrapper returning `()`
(`replication::sim::never_blocks`): the core's `!` would have the compiler
call the wait after it unreachable code under the cfg. `Follower::wait_for`
and `digest::json` are `#[doc(hidden)] pub`, for the comparison subject.

Replication's wall clock is not a cfg seam: `replication::now_ms` -- a
write's time in its feed (`Feed::push`), a hello's and a keep-alive's, a
copy's lag -- and a comparison's end read `fennec_core::time::now_ms` in
every build. Their values are stamps and lag, data a run's trace and disks
hold, never a judgement; a judgement, as a token's `exp`, moves under the
cfg alone (wave 3). Measured on the release `fennec-server`
(aarch64-apple-darwin, rustc 1.100.0), each side built in one tree: the
cfg branches left every section the size it was and no byte of `__TEXT`
changed -- 250 bytes differ, 16 of the UUID, 42 of panic locations' line
numbers in `__DATA_CONST,__const`, 192 of the signature. The routed clock
costs 64 bytes of `__text` (5 645 972 to 5 646 036), 8 of `__unwind_info`
and 56 of `__eh_frame`, the file the same 7 721 264 bytes. In `Feed::push`,
which every write a primary or a copy appends passes, the clock's reading
went from a branch on the epoch to both readings and a select, clamped at
0: 14 instructions where there were 9, the system's clock called as
before; the follower's thread now calls the core's clock out of line.
The perf gate counted it where a write meets it (aarch64 musl in Docker,
callgrind, five runs a side): `repl-land`, a copy landing a write through
its own feed, went from 251 476 to 251 481 instructions an op, those 5 and
no allocation more (804 calls, 15 020 bytes); `repl-send`, the stream's
turn, stayed at 3 489, and every other workload within its runs' spread.

**Wave 3B's seams** move the reads that judge by a clock on the sync
subject's path. A token's `exp` is judged by `access::unix_now`, which
reads `fennec_core::time::now_ms` under the cfg: `authenticate` read the
system's clock itself -- the design had taken it for `unix_now`'s -- and
calls `unix_now` now, which `Access::mint` reads too. The tenant's rates in
`quota.rs` (`write`, `write_wait`, `charge_rows`, `charge`) read
`fennec_core::time::instant()` (`quota::moment`), and so does a caller's
`--request-rate` (`rate::Table::lock`, the table `--call-rate` counts in
too), which the design did not name and seed 245 found: read from the
system's clock, a scoped token's bucket refilled by the microseconds a
run's seconds took. `time::instant()` is `Instant::now()` in every other
build, inlined. Under the cfg alone, `sse::SEED_PART` is 1 KiB, short of a
page of 64 of the run's rows, and `fennec_http::caller` hands a stream's
opening its caller, as the connection's loop does before `sse::serve`;
fennec-abi's `TOKEN_BACKOFF_MAX_MS` is public for the simulator's bound on
a wait, as `BACKOFF_MAX_MS` is. Measured on the release `fennec-server`
(aarch64-apple-darwin, rustc 1.100.0), each side built in one tree, this
change's files and then main's in their place: every section the size it
was, the file 7 672 800 bytes either way; 282 bytes differ -- 16 of the
UUID, 192 of the signature, 69 of panic locations' line numbers in
`__DATA_CONST,__const`, and 5 of `__text`, where one function keeps the
`Instant` it read in another stack slot (`sp+0x168` for `sp+0x20`, three
instructions' operands, no instruction more). The perf gate (aarch64 musl
in Docker, callgrind, five runs a side) counted every `http-*` workload and
`sync-apply` as it was -- `http-scoped-get`, which `--request-rate`
charges, 21 857 instructions an op either way, `sync-apply` 1 947 602 --
and `http-put-keyed` 50 760 against 50 761, within its runs' spread of
0.01%; no heap byte more anywhere.

## A seed is one run

At one commit and platform a seed replays to the same hash (TigerBeetle's
identity of a run; FoundationDB's caveat on build environments). What would
make two runs differ, and what removes each:

| Source | Removed by |
|---|---|
| Threads | One thread: `fennec_core::one_thread()` in every run, and no host thread (`Follower::run`, `compare::start`, `Compactor::start`) started; their bodies are events |
| Time | Each node's wall and monotonic clocks, handed to the thread before its event (`clock.rs`, `time::sim::set`); the scheduler never sleeps |
| Randomness | The sync's `Rng` seeded through its config from the seed and the incarnation, as a binding seeds it from its secure source; every choice of the network and the disks a keyed draw of the seed |
| `HashMap` order | `maps::Keys` is Fx under the cfg; a std set whose order reaches a file is sorted (H1, below); the simulator's own maps are `BTreeMap`s |
| Process-wide state | Every run is a process of its own: fennec-http's parse and hint caches, `rate`'s tables and `held`'s registries carry nothing from one run to the next |
| Ties | The queue is ordered by (virtual time, insertion number) |
| The OS | The disk is a `Sink`, the network the scheduler's queue |

**The check, kept forever.** Every seed runs twice, each run a process of
its own: `fennec-sim run` starts itself, `fennec-sim one`, once a run, two a
seed, `--jobs` at a time. The two hashes must be equal: FoundationDB's
unseed, made stronger, since the hash (FNV-1a) covers every event and every
action said in the trace, and at the run's end every disk's bytes, so an
order that reaches a file and no event still differs. Two processes have
different `RandomState` keys and different addresses, so every seed is
checked across processes, not a sample. A mismatch fails the seed as "not
deterministic": the runner runs it twice more with every line kept and
names the first where the traces part, or, where they agree line for line,
the disk the two runs part on. A seed that fails in one process and passes
in the other is nondeterministic, never a pass -- but where the check it
failed is one the first run alone makes (S-step-3): that is the seed's
failure, reported and shrunk as one (`run::judge`). libtest never runs a seed:
its threads would share one process's statics, so the pinned seeds are a
data file the binary reads (`seeds/<subject>.txt`); the crate's unit tests
(`make sim-test`) hold its draws, queue, disk, clocks, network and plans.

**Blocking is held three ways.** Each wait the subjects reach panics under
the cfg (`never_blocks`), which the run reports with its file and line; the
runner kills a run that says nothing for 5 s of real time -- a child says
how far it is every 1 024 events -- or one past 50 times its expected time,
or one whose simulated clock stands still over 65 536 events, as "blocked",
with the last line it said; and each run reports its slowest step and its
kind, so a wait shorter than the watchdog's shows first. What is expected of
a run is its steps' time or its events' as it says them, whichever is more:
its settling is bounded in simulated time alone (S-end-1's 48 hours), and
held to its steps' 40 s, 27 seeds of the first weekly run failed as blocked
(run 50471825659, 19 December) of which each settles -- seed 1002827 in
261 097 events and 2.4 simulated hours, its caller held to few requests a
second, where its 6 000 steps were expected to take 16 000 events.

**Keyed draws and the plan.** A seed first draws its fault set (swarm
testing: each seed leaves some kinds of fault out, so the others meet more
often) and its plan: the top-level events with their times -- the app's
writes, another client's, crashes and power losses, partitions, clock
steps, stream drops, swizzled clogs, flaps, schema changes, compacts and
restarts. The network's choices are not drawn from that stream. Each is a
keyed draw: splitmix64 of the seed and a key -- what is decided, the
connection's incarnation, the message's id, its leg or its send. A loss, a
delay, a cut or a duplicate depends on which message it is, not on how many
draws came before, so deleting a plan entry renumbers only the later
messages on the connections it used. An entry's own faults (an fsync that
fails, where a power loss cuts) are keyed by the entry's id, its place in
the plan the seed drew, and stay its own whatever else is deleted.

**Replay.** `make sim SEED=<n> TRACE=1` prints every event (virtual time,
node, kind, payload) and every action the code handed back, in one fresh
process as each of CI's runs of that seed was, closing with the hash and
the verdict. `PLAN=<file>` replays a plan a failure printed, twice in two
processes, or with `TRACE=1` once with every line.

**Shrinking** (`make sim SEED=<n> SHRINK=1`, and every failure the runner
reports) works in two stages within `SIM_SHRINK_SECS` (120 by default), each
candidate a run of its own process. The plan: its entries deleted in halves,
then quarters, down to single ones, a candidate kept only if it fails the
same check (the failure's `what`, as model.rs keys a divergence). Then the
choices (Hypothesis's idea): each fault the shrunk plan still meets is
turned off by an override the keyed draw consults first, those kept that
still fail. What is left prints as a plan `PLAN=<file>` replays, and for the
sync as a scenario skeleton.

**Measured** on this Mac (Apple M-series, 8 cores, the release build with
debug assertions and overflow checks), 13 December 2026, under other
sessions' load of 4 to 13, and again on 14 December, at load 5 to 9, once
the liveness phase's faults stopped (fewer events: a run settles sooner):

| Run | Result |
|---|---|
| `make sim`: seeds 1-500 × 3 000 events, each run twice, 2 jobs | 0 failed, 0 not deterministic; 5 728 200 events in 144.6 s, 39 608 events a second (13 December, faults still drawn in the liveness phase: 6 606 964 events in 124.6 s) |
| H1's sort taken out (`hit.sort_unstable()`), the same seeds | 185 of 500 not deterministic: 176 with traces agreeing line for line and the app's disk differing, 9 whose two traced reruns wrote the same order (196 of 500 on 13 December) |
| A `SystemTime` read in the delay draw (`subsec_micros() % 2`), seeds 1-20 | 20 of 20 not deterministic, the first at trace line 8 (`server arrive` at 156 ms against 157) |
| The same read as `subsec_nanos() % 2` | 0 of 20: macOS's wall clock has microsecond grain, so the draw never moved. A mutation that never fires shows nothing, and is checked by a run that does |
| `Faults::calm` taken out of the liveness phase | 467 of 500 fail "fault after the faults stopped", in both runs |
| S-step-3 failing every time it runs (`if true \|\| rows(..) != ..`), seeds 1-2 | 2 of 2 fail "file differs" in the first run, with their tails; one shrunk, in under a second of its 20, from 1 136 entries to 2 and a scenario skeleton (before `run::judge`, both read as not deterministic) |

## A failing seed is a bug

A failing seed is a bug of the code or of the oracle, never a seed skipped:
the rule `tests/model.rs` keeps for a divergence and `make chaos` for what
is outside its `documented` windows. Its fix pins the seed in
`seeds/<subject>.txt` (`<seed> <steps> <the issue or pull request>`), which
every `make sim`, every pull request's `sim` job and every `sim.yml` shard
runs. A sync failure also adds a scenario to
`integrations/sync-scenarios.json`, from the skeleton the shrinker prints,
so the browser's `FennecSync`, which the simulator cannot run, meets it too.

**Documented windows.** A violation inside one is counted (`documented=` on
the run's line) and named in the trace, never failed, and a window is never
widened to pass a seed.

- *An idempotency key's lifetime* (`--idempotency-ttl`, a day by default).
  A write whose answer was lost and which is resent after its key's time is
  run again: a duplicate row, or a 409 on a `@unique` key the sync reports as
  a refusal. The oracle judges it by the server's clock: each key's first
  run, and each resend at or past the TTL later, which a step of the
  server's wall clock past a day makes (the plan steps clocks by an hour to
  30 days, as `chaos.py`'s clock fault does). The rows of a write so resent
  are left out of the end's checks and its refusal is counted. This is F2
  of the design: the sync page does not state the window, an owner question.
- *`--sync <ms>`'s and `off`'s window*
  ([server.html](../../site/content/docs/server.html), `--sync`): a power
  loss takes the writes answered since the last fsync. A keyed write the
  server answered at a change past the one it came back at is gone; once
  its answer has reached the app, then or later, it is counted and its
  rows are left out of the end's checks (`World::lost_tail`). Drawn for
  every seed since F3's fix ([below](#f3-a-servers-lost-changes-numbered-again-under-a-streams-cursor)).
  Under `always` there is no window: a write is answered once it is on
  disk and a replay once all the database holds is, so a 200 the cut took
  fails the run, its answer delivered or not. Read as a window there, a
  server answering before its fsync passed every seed (the table below).
- *A stream that missed `SENT_WAIT`* under `--sync always`: matters once
  failover is in scope (wave 5).

**Bugs of the harness**, each first read as the code's. The spike found
three: the run declared settled before the stream had delivered the last
change; a fixed liveness bound failing healthy runs with long backlogs (now
progress, [below](#every-run-ends-healed-and-settled)); a binary rebuilt
under a running campaign. Building the crate found three more: the queue's
order read from `_sync_queue` by a field it does not have (its rows' ids
are the order); that order read while the replica was failed by an fsync
error, whose file keeps the head its memory has answered until it is opened
again; and the swizzle's clog times drawn apart rather than one after
another, so an unclog could come before its clog -- found as a panic
under F1's revert, reported with its file and line since. Review found two
more: the liveness phase dropped the plan's entries but drew each
message's faults on, so liveness was judged under them (now
`Faults::calm`, and a fault fired there fails the run); and S-step-3's
failure, made in a seed's first run alone, read as two runs parting, so it
went unshrunk and without its tail (now `run::judge`). Track 3B's first
runs found two in one seed, 245: a caller's `--request-rate` bucket read
the system's clock (`rate::Table::lock`), which the run never handed, so a
scoped token's thousand requests of the run's time were refused 429 for
good and its tokens expired between the sync's waits -- a seam now
([above](#the-seams)); and under `--sync off` the setup was never synced,
so a power loss took the collection with every row and the run went on
against a server answering 404 for `tasks` -- the setup is synced now, as
the file a server starts on holds its collection. Seed 245 is pinned.

**F1 found again.** With the fix of #843 reverted in a scratch copy
(`idempotent::now_ms` reading `SystemTime` while the key's `@ttl` read cuts
by the database's clock, the simulation's), seeds 1-500 × 3 000 events:
462 of 500 failed, 450 with a 409 refusal of a write the server held and 8
with an acknowledged delete undone (4 more were the swizzle bug above). The
spike had counted 185 of 200. Rerun once the liveness phase's faults
stopped: 500 of 500 caught, 442 refused, 10 a delete undone, and 48 not
deterministic, their traces agreeing and the server's disk differing, the
key's time read off the real clock.

**Track 3B's runs**, 14 December, this Mac under other sessions' load of 17
to 69, the subject on the real stream with tokens, quotas and the server's
power loss, 3 000 events a seed, each mutation in a scratch copy restored
after and checked with `cmp`:

| Run | Result |
|---|---|
| Seeds 1-500 and the pinned 245, each run twice, 3 jobs | 0 failed, 0 not deterministic; 6 049 368 events in 254.0 s, and the same events after review's fixes below (145.6 s, load 4 to 10) |
| What they met, seeds 1-500 run once | tokens handed over in 225 seeds (863), 401s in 136 (746), the tenant's 429s in 232 (33 279), power losses of the server in 57 (157), changes lost in 38 (1 502), a documented window in 56 (447) |
| F1 reverted (`idempotent::now_ms` reading `SystemTime`), seeds 1-100 | 99 of 100 caught: 87 refused 409 for a key the server held, 2 an acknowledged write lost, 1 a stale write, 9 not deterministic |
| A quota refilling by the system's clock (`quota::moment` as `Instant::now()`) | 65 of 100: 58 writes pending ten minutes without progress, refused for their quota, 6 blocked, 1 not deterministic -- every seed that met the tenant's 429 in the true run (49) among them |
| A token judged by the system's clock (`unix_now`'s seam taken out) | 29 of 100, all by the token's check (`a request carrying a token whose exp is 1800000030, at 1800000030 by the server's clock: answered 200`) -- the 29 seeds whose true run met a 401 |
| `--request-rate` by the system's clock (`rate::Table::lock` as `Instant::now()`) | 35 of 100: 29 writes pending ten minutes without progress, refused 429 by the caller's rate (`this server takes 20 a second from one caller`), 6 blocked. Before the rate was drawn, with the default 1 000 a second alone, it caught none of 100: the run's requests of a real second stayed under it |
| `--sync always` answering before its fsync (`flush_for`'s `sync_on_write` branch as `write_behind`), seeds 1-100 | 5 of 100, each `lost write` at the restart: every seed whose server lost its power under `always` (3, 24, 31, 57, 84). With the oracle reading such a write as `--sync`'s window, as review found it, 0 |
| A network wait of 20 s at least (`Sync::wait`'s base `.max(20_000)`), seeds 1-100 | 39 of 100: the 38 seeds whose server asks for no token by S-step-5 (`a wait of 25 791 ms, past 19501`), and seed 99 blocked. With the token's backoff ceiling in every seed's bound, as review found it, 1 (99, blocked) |
| The network backoff's ceiling raised fourfold, seeds 1-500; growing 16 times as fast to 60 s, seeds 1-100 | none caught, under either bound: a seed's 3 000 events seldom fail a request more than twice running, and the true runs' longest wait over seeds 1-500 is 6 156 ms without a token, 6 200 ms with one |

## The cfg never reaches a release

`--cfg fennec_sim` is a rustc cfg, not a Cargo feature (the owner's
decision, 13 December): no manifest can name it, so feature unification can
never carry it into a release, as it could carry `test-clock`, which needed
`tools/release_features_check.py` for that reason. The Makefile's `sim` and
`sim-test` alone set it, in `target/sim`, since a RUSTFLAGS change rebuilds
everything; they build `-p fennec-sim` alone, never the workspace.

Every crate that ships refuses it at its root: `crates/fennec-server`,
`fennec-shard` (the router), `fennec-cli`, `fennec-ffi` and `fennec-wasm`
each hold `#[cfg(fennec_sim)] compile_error!`. A grep of a workflow for
`RUSTFLAGS` would not do: the cfg reaches rustc by any of four sources
(`CARGO_ENCODED_RUSTFLAGS`, `RUSTFLAGS`, `target.<..>.rustflags`,
`build.rustflags`), and the guard holds whichever. ci.yml's clippy job, a
required check, builds the five under the cfg and holds each to its guard's
words; that step stays there rather than in the `sim` job, which is not
required for its first four weeks: the guard is the release's rule, never
one a pull request may merge red. `tools/deps_check.py` holds that no crate
names `fennec-sim` by any kind of dependency (`UNNAMED`) and that it names
fennec-core, -ql, -abi and -http and nothing else (`WITHIN`).

Without the cfg the library is empty (`#![cfg(fennec_sim)]` at its root),
and the binary is not: a binary whose only `main` a cfg removed fails with
E0601, and CI's `cargo clippy --workspace --all-targets` and `cargo test
--workspace --bins` build every member's binaries without the cfg. So
`src/main.rs` holds two `main`s, the runner under the cfg and one that says
it is built by `make sim` alone and exits 2.

Code not taken under the cfg is the release's, token for token. Wave 1
measured it: the seams left `fennec-server`'s `__TEXT,__text` byte for byte
the same, 115 bytes differing in all, none in code (a panic location's line,
load commands, the UUID, the signature). A change adding a seam states its
`size -m` beside its base's. The H1 sort below is not a seam: it is in every
build that has the sync, the native library and the module's none (the
browser module has no `sync` feature); the release `fennec-server` takes
fennec-abi without `sync`, and its `size -m` was the same before and after
this change, section by section.

## Every run ends healed and settled

The fault phase ends after the seed's count of events (`STEPS`, 3 000 on a
pull request, 6 000 weekly) and the events due at that instant, or for a
replayed plan at the time it names. Then the liveness phase: faults stop
(the plan's entries left are dropped, and each message's keyed faults -- a
loss, a duplicate, a long delay, a cut, a quota's refusal -- are drawn at
none, `Faults::calm`), the network heals, a crashed or
failed replica is opened again, the app is told it is online, and a pump
runs every 10 s of virtual time. The run is bounded by progress, not by a
time: each ten minutes of virtual time fewer writes must be pending than
before, or none, up to 48 hours. A time bound alone failed healthy runs
whose queues drained slowly under 20% long delays (the spike's second
harness bug). The run is settled once nothing is pending, the stream of the
current incarnation has caught up to the server's change, and nothing but
pumps is left to happen; the end checks are made then. A fault that fired
in the liveness phase fails the run ("fault after the faults stopped")
before them: the first harness of this crate dropped the plan's entries
alone, and seeds went on losing requests, cutting streams and refusing
writes for their quota long after the phase began, liveness judged under
faults the rule says have stopped.

## The sync subject

The first subject: an app's replica syncing. The simulated server is a real
`Database` on a simulated disk reached through `fennec_http::handle` for
`/collections`, `/query` and `/batch`, with the host a server asking for no
token answers under, so the real idempotency table (`idempotent::answered`,
`keep`), the real block per request and the real error-to-status mapping
are in the loop. Its change stream is `sse.rs`'s own step (wave 2C, #860;
wave 3's track 3B put the subject on it): a stream's request is taken from
its token as the connection's loop takes it (`fennec_http::caller`), read
off by `sse::Opened::open`, refused there with the refusal as its head, or
begun by `Opened::start`, its seed written into the network; then each
pump -- a request's, the liveness phase's -- and each wake of its wait (a
keep-alive's, a token's `exp`) takes its `Stream::turn` on the server's
clocks, whose `Turn::Wait` says where it stands, and `Turn::End` closes it
after its last bytes. The model it replaced -- `Database::changes_since`
framed by hand, seeds cut into parts by the harness -- is gone, and with it
what the model did not do: a scoped stream seeded again at every resume,
the deletions it tells only of rows it was sent, a stream ended at its
token's `exp`. A seed comes in parts as `sse.rs` cuts them: past
`SEED_PART`, 1 KiB under the cfg, a part a KiB and a row. Its collection
and rows are the scenario file's (`tasks (key, title, status, priority)`,
rows a, b and c), so a failure's skeleton is a scenario's.

**The server's deployment** is drawn with the seed's faults and kept in
the liveness phase, as a deployment's choices are, not faults:

- *A token.* Two seeds in five run a server that asks for none. The others
  run `--http-token`, which the harness's own requests carry, and an
  issuer's HS256 tokens (`--jwt-secret`, the policy `tasks read,write` or a
  narrower one, below, the subject `app`), each living 30 s, 5 minutes or an
  hour of the server's clock: the issuer mints by it, as `--mint-token` does.
  Half the time the sync starts with a token, else its first request is
  refused 401 for having none. Each `token` action asks the issuer, one ask
  out at a time, answered 1 to 300 ms later with a token; with `token_failed`
  (0, 5% or 20% of asks, and every ask while the app is partitioned); or
  with a token the server refuses (0, 5% or 20%): signed with another key,
  or minted expired. A token expires in use, a stream ends at its `exp`
  with `token_expired`, and a step of the server's clock ahead expires at
  once the tokens it passes.
- *The tenant's rates*, held by the real `quota.rs` as a tenant node holds
  each of its requests (`quota::within`, `Database::set_limit` with
  `quota::limit`): none, 2 or 10 rows a second, and none or 2 KiB a
  second. A write past a bucket is 429 naming its wait, which refills by
  the run's time. A rows or bytes quota is not drawn: its 507 is a
  refusal, which the app's writes, valid by construction, may not meet
  (S-end-4). And a scoped caller's `--request-rate`, the default 1 000 a
  second or 20, which a sync's burst meets as `rate::admitted`'s 429.
- *`--sync`*: `always` (`Config::sync_on_write`), 250 or 1 000 ms (the
  syncer's tick, at the interval where a request may have dirtied the
  file), or `off`, flushed as `fennec-server` flushes; a clean stop syncs.
  The setup is synced before the run: the file a server starts on holds
  its collection.

The app writes its own rows, numbered by `priority` from 100, by the
model's draw ([engine.md](engine.md#the-model), wave 4), its generator
seeded by the plan entry's draws: puts of one document, or of two or three
a quarter of the time, `insert` a fifth of the time; sets and deletes whose
filter takes the model's shapes over the rows the app holds -- `=`, `!=`,
`<`, `in`, `between`, `is null`, `and`, `or`, `not` -- behind `priority >=
100`, which the fixtures' and the other client's rows are not, so a queued
write holds many rows a reseed reaches together (H1's reach); and a delete
of one row. Which rows a write reaches is read as the model reads a filter
(`F::eval`), which the model's runs hold to the engine. The model's
statements themselves are not drawn: they name its own collections, which
the scenario file's is not, they pick rows with `order` and `limit` and
answer them, which a synced write may not (`PICKED`), and some are refused
by design, which the app's may not be (S-end-4). Each write goes through
`Sync::write`, then an fsync as the
native library's handle makes one before it answers; a write whose fsync
fails is in doubt and the app is opened again within a second. Another
client writes rows of its own in and out of the shape and, in 0, 20% or
50% of its writes as the seed draws it (`Faults::shared`), one of the
app's rows: its title, its status in or out of the shape, or its delete,
while the app's own writes over that row may wait in its queue -- the race
of two clients over one row the scenario file pins a step at a time
(*two clients set one row, one of them offline* and the two after it), here
under every fault. And in half the seeds a tenth, a fifth or a half of the
app's sets and deletes name one of the other client's rows beside its own
(`Faults::others`): where the server asks for a token its policy shows every
row and lets the app write its own alone (`POLICY_OWN`), so the answer counts
fewer rows than the replica changed and no change ever says which. S-end-2
judges it: over the core before
[a write's count was held to the replica's](native-and-sync.md#unwritten) two
of the first 100 seeds (29 and 82) ended with a replica that was not the
server's shape. None of `seeds/sync.txt`'s draws it. A row written there and
back, or refused and written again, it does not judge: the app makes no batch
and is refused nothing, and a token's stream sends every row anew as it opens
again, which mends what an answer had left wrong. The scenario file holds those.

The faults: requests lost, answers lost and requests run twice as a
proxy's retry runs them (0, 2% or 10% each); delays of 1 to 200 ms, or 1 to
6 s (0, 5% or 20%); a stream cut part way through what it sends (0, 5% or
20%), its bytes in pieces of 1 to 64; partitions that fail fast; the
network's links (requests up, answers down, the stream) clogged one by one
and unclogged in another order (FoundationDB's swizzle-clogging), what a
clogged link carries held, a binding's 10 s timeout meeting what is held
longer; process crashes and power losses past the last fsync (a cut, a torn
record, zeros after it or in its place); failed fsyncs (3%); the server's
streams dropped; `online` flaps; index creates and drops; compacts;
server restarts, which empty the change ring and the tenant's buckets (a
scoped caller's `--request-rate` bucket outlives one: `rate.rs`'s table is
the process's, keyed by the database's address, which the run keeps),
half of them a power loss where the seed's server may lose its power,
which cuts what no fsync covered -- `--sync <ms>`'s last interval, `off`'s every write
since the file was written whole -- drawn for every seed since F3's fix
([below](#f3-a-servers-lost-changes-numbered-again-under-a-streams-cursor)),
a clean restart ending the file with its close's mark and each restart
settling the server's run as `fennec-server` does (`replication::settle_run`);
the issuer's failures and bad tokens above; each node's clock offset by up
to 10 minutes, drifting by up to 200 parts a million, and stepped an hour
to 30 days ahead or back. The injected 503s and 429s of the first harness
are gone: the tenant's 429s are its buckets'.

**The rule.** The subject feeds `Sync` its events -- an answer, a stream's
opening as the server answers it (200, or its refusal: a 401 for a token,
the scenario file's `stream_status`), its bytes and its end, a timer, the
network's `online` signal, the issuer's token or `token_failed`, the app's
writes -- and performs every action it hands back, a `token` ask among
them. An action it does not know fails its run (S-step-5), as does a
`token` action where the server asks for none. One kind the scenario file
meets is not drawn yet: the `stop` signal (a scenario's one step). A new
event or action kind changes the scenario file first, where both runners
meet it, then the simulator.

### The oracle

After each event:

- **S-step-1, no panic.** A run is caught whole, and a panic is its failure,
  with its message, its file and line, and the run's last 80 lines.
- **S-step-2, bounded work.** An event hands back at most 64 actions, and
  the queue never holds more than 200 000 events; the watchdog above.
- **S-step-3, the file is the replica.** Every 25 events for each 64 KiB of
  the file, in a seed's first run alone (the second is there for the hash,
  and the check changes nothing its trace sees), the replica's disk bytes are
  opened -- an open reads them all: every 25 events whatever the length, seed
  1000411's half a million events took 213 s of an M1 where they take 6.7,
  and were blocked past 645 on GitHub's runner --: the same rows as the
  live replica, and as many writes in `_sync_queue` as `Sync::status` says
  are pending. Its failure in the first run, the second passing, is the
  seed's failure, reported with its tail and its plan shrunk, never two
  runs parting (`run::judge`).
- **S-step-4, nothing reads a shape half seeded.** While `_sync_seed` holds
  parts of a seed after a stream's bytes, the shape's rows are as they were
  before them; after an open, no `_sync_seed` row is left.
- **S-step-5, actions are well formed.** Each is a known `do`; a write is
  sent under an idempotency key, one at a time, the first of the queue's
  (where the replica is not failed); a wait is at most the network's
  backoff's ceiling (`BACKOFF_MAX_MS`), the token's (`TOKEN_BACKOFF_MAX_MS`)
  where the server asks for one, or the longest the server named
  (`retry_after_ms`), with its 30% jitter; no action names an id the core
  cancelled; one token ask is out at a time,
  and none where the server asks for no token.
- **A token's `exp`**, the rule of
  [access's CLAUDE.md](../../crates/fennec-http/src/access/CLAUDE.md) (*A
  token past its `exp` is told so by a code, and no other refusal is*):
  every answer to a request or a stream's opening that carried a token the
  issuer signed with the server's key is 401 `token_expired` exactly where
  the server's clock, as the scheduler handed it, has passed the token's
  `exp`; a stream's turn ends with `token_expired` exactly at or past it
  (`World::judged`, `World::turn`). A server judging by another clock --
  the system's -- takes a token the run's time has passed.

At the end, settled:

- **S-end-1, liveness.** Nothing pending, the replica not failed, a stream
  open and caught up to the server's change, every shape connected, no row
  under a temporary id, `_sync_seed` empty, and `_sync_queue` too: an
  answered write left in the replica's file is sent again by its next start,
  and nothing pending says so
  (`an_answered_write_left_in_the_file_fails_the_end`).
- **S-end-2, convergence.** The replica's rows are the server's answer to
  the shape's query, projected to its fields.
- **S-end-3, acknowledged writes.** Every acknowledged write reached the
  server once, and each row the app alone writes ends as its last
  acknowledged write left it, a delete included; a write in doubt may have
  landed or not, never twice, until a delete acknowledged after it, which
  is the row's end either way; a write resent past its key's lifetime, and
  one acknowledged and lost to the server's power loss under `--sync <ms>`
  or `off`, are the documented windows above, each on the rows its own
  write reached, found by the key the sync queued it under, never by its
  text, which the model's filters draw again over other rows
  (`a_window_falls_on_the_rows_of_its_own_write`); under `always` a write
  the server answered 200 and its power loss took fails the run at the
  restart (`World::lost_tail`). A row the other client's write changed
  ends at the last write the server ran, whoever made it: its writes, the
  app's and the other's, folded in the order the server ran them -- a put
  makes the row, a set writes it only where it is, a delete ends it
  (`Land`) -- and the app's last write over it ran, but in doubt. The
  app's write runs at the first 200 under its key, a replay of the answer
  no run; a power loss forgets every run past the change it kept, the
  app's write sent again running anew
  (`a_shared_row_ends_at_the_last_write_the_server_ran`). A write of the
  other client's that reached no row -- the app's put still queued, or the
  row gone -- changed nothing and leaves the row to the rule above, and a
  race is counted only where the other client changed a row an app write
  waited over, that write run after it
  (`a_race_is_a_change_a_waiting_app_write_runs_after`).
  The rule judges only the end: what the replica showed in between, the
  other's value while its own write waited, is the scenario file's.
- **S-end-4, no refusal.** The app's writes are valid by construction, so a
  `refused` action fails the run, but inside a documented window.
- **S-end-5, the schema.** The replica's collection is made as the server's
  is, statement for statement (`declared::create`), whichever index was made
  or dropped, or taken back by the server's power loss, while no stream stood
  to say so ([unsure of its
  schema](native-and-sync.md#unsure-of-its-schema)). One changed while the app
  held no seed yet is the documented window of a first start, whose listing
  is not asked for twice. Over the core before it looked, 41 of 404 seeds
  failed this, each an index that came or went as the stream was down and its
  resume was answered by a seed; the same 41 over one that looked only after
  a change of the schema and after rows it refused, and none over one that
  looks after every seed. Seed 7 is pinned.
- **Determinism**, the two runs' hashes, made by the runner.

### H1: an order of a std set reached the replica's file

`Sync::heard`'s `Sent::AllBut` branch, which a reseed takes, collected the
ids it reached of a queued write from `mine`, a `HashSet<DocId>` under std's
random keys, and `keep_in` appended them in that order to the `kept` of the
write's undo, which `_sync_queue` keeps on disk. Two processes wrote two
orders of one state. Nothing reads the order as meaning, so it was no
product bug, but it was nondeterminism the trace alone would not see, which
is why a run's hash covers every disk's bytes. The ids are sorted; fennec-abi's
`a_reseed_keeps_a_queued_writes_rows_ascending` holds it with 32 rows of a
queued write -- two come ascending half the time without the sort -- and
fails with the sort taken out. The scenario file and both runners pass
unchanged: the browser's runner keeps a JS `Set`'s insertion order, and the
change moves no outcome. A write's rows are one ascending list since
(`Op::touched`), sorted as it is made: there is no set left to sort here, nor
in H2.

### H2: a refused write's rows reached the next write's undo in a std set's order

Found by seed 80 once the app's writes were the model's draw (wave 4): the
two processes' traces agreed line for line and their app disks parted, in
one `_sync_queue` row's undo. A write the server refuses has its rows put
back, and the next queued write over each of them gets a step of its undo
(`Sync::rebase`) that puts back each row as it is now, or deletes it where
it is gone: here three rows an insert of three documents had made, listed
from a `HashSet<DocId>` -- descending in one process, ascending in the
other. Nothing reads the order, as with H1, but the file is the replica's.
The ids are sorted; fennec-abi's
`a_refused_writes_rows_reach_the_next_ascending` holds it with 32 rows an
insert made and a set over them queued behind it, and fails with the sort
taken out; seed 80 is pinned in `seeds/sync.txt`. The app's draw before
wave 4 put one document at a time, so a refused write left at most one row
gone, and no seed could reach it. The browser's runner keeps a JS `Set`'s
insertion order, and the change moves no outcome: the scenario file and
both runners pass unchanged.

### F3: a server's lost changes numbered again under a stream's cursor

Found by seed 317 (an open server, `--sync off`, five power losses of the
server), on 14 December, among the first 500 seeds the subject ran with a
server's power loss drawn under every `--sync`. A power loss takes what no
fsync covered, and the server comes back at an older change: 694 to 690.
Its next writes take the numbers it lost, for other writes. A stream's
cursor is a change number and nothing else: the app's stream had been sent
the lost changes and stood at 693. It resumed with `since=693` once the
server had written up to 696, and `sse.rs` answered from the ring past
693, which held the new 694 to 696 and none of the new 691 to 693 -- among
them the app's own delete of a row, sent again after the loss. The replica
kept the row for good, and S-end-2 failed. Had the server stood below the
cursor at the resume, the stream would have been seeded again (`since >
seq`); it did not, as a server busy with other writes will not.

It is the code's, not the harness's: `fennec-server` under `--sync <ms>`
(250 by default) or `off` answers a write and sends it down its streams
before the fsync, and a stream's position names no run of the server. A
scoped token's stream is immune, seeded again at every resume
(`sse::Opened::start`), and so is replication, which ships only what is on
disk. Every unscoped stream is not: an app or a page on the server's token,
a server asking for none, a live query. Under `--sync always` the window is
a write's time between its append and its fsync, which the simulator, on
one thread, cannot reach.

The owner chose a stream's cursor naming the server's run, as
`Fennec-History` names a history across a failover, over a stream sending
only what is on disk, which would have delayed every live stream by up to
`--sync`'s interval. Fixed so ([replication.md](replication.md#a-streams-history)):
a server opening a file that did not stop clean forks its history where it
came back, a seed names its history, and a stream resumed past the fork is
seeded again. Under `--sync always` the stream also sends before the fsync,
so every `--sync` forks at an unclean open. `World::restart` now draws a
server's power loss for every seed, ends a clean restart's file with its
close's mark (`Database::close_log`) and settles each run as the server
does (`replication::settle_run`, the fork's id drawn from the run); seed
317 is pinned. In its trace the server forks at each of its five power
losses -- `restarted at 694, power=Some(At): ... now 690, history
21830c844381863c` -- and the app's stream, resumed with `since=693` naming
the history before that fork, is seeded again at 701.

## Where it lives and how it is run

`crates/fennec-sim`, `publish = false`, like `crates/fennec-fuzz`: one crate,
since the subjects span three crates and the scheduler, disk, network and
oracle are shared. `src/lib.rs` holds the scheduler's queue, the keyed draws,
the hash and the subjects' table; `disk.rs`, `net.rs` and `clock.rs` the
disk, the network and the clocks; `plan.rs` the plan and its text;
`sync.rs`, `follow.rs` and `compare.rs` the subjects; `model.rs` the
model's draw, `tests/model/draw.rs` taken by `#[path]`, and what it draws
against; `oracle.rs` the checks and the run's log; `run.rs` the runner and
a run; `shrink.rs` the shrinker; `main.rs` the two `main`s.

```text
make sim                        # seeds 1-500 and the pinned ones, each run twice (CI's run)
make sim SEED=17 STEPS=3000     # one seed, twice, its verdict
make sim SEED=17 TRACE=1        # every event and action, in one process
make sim SEED=17 SHRINK=1       # the plan shrunk, within SIM_SHRINK_SECS (120)
make sim PLAN=<file>            # a plan a failure printed
make sim SEEDS=5000 FIRST=1000 JOBS=4 PROGRESS=1
make sim-test                   # the crate's unit tests under the cfg
```

`make sim` builds a release with debug assertions and overflow checks, as
`model.yml` builds the model, without LTO: the build dominates a run of a
few hundred seeds. A failure prints its seed, the replay command, the commit
(`SIM_COMMIT`, which the Makefile sets) and platform, the seed's fault set,
the run's last 80 lines, the plan shrunk and its scenario skeleton.

**In CI.** ci.yml's `sim` job lints fennec-sim and fennec-http under the
cfg, runs fennec-http's hooks' tests there (its lib's `::simulation::`
modules, failing where the filter matches none: under the cfg the lib's
tests that run streams on threads reach a wait that panics, as a
simulation would) and fennec-sim's unit tests, and runs seeds 1 to 500 and
the pinned ones on every core of the runner, the same set for every pull
request, so a red run is the pull request's. It is not a required check
for its first four weeks, then the owner adds it to the merge queue's
ruleset (the owner's decision, 13 December); until then it skips merge
groups and changes touching no crate.
It takes no cargo cache: fennec-sim takes nothing from a registry, and a
checkout's crates build again whatever `target/` holds.
`.github/workflows/sim.yml` runs weekly: 8 shards of 1 000 seeds of 6 000
events from the run's number times a million, so no two runs repeat, and
`workflow_dispatch` with `first`; a failing shard uploads its log and each
failing seed's whole trace -- synthetic data, a public artifact (the owner's
decision). Its first run's 2 000 seeds a shard took 24 to 45 minutes, and
with the failing seeds' traces after them past the job's hour, so a shard
runs half of them.

## What is left

- **Wave 3**'s other tracks: the follower subject and the comparison
  subject over #849's steps (3A), and `tests/model.rs` split so its draw is
  shared (3C).
- **A backoff's growth**: S-step-5's bound holds a wait long at once, never
  a backoff grown past its ceiling, which no seed reaches (the table
  above); a seed failing a request many times running would.
- **Not drawn yet**: a 503 naming its wait -- a move's, a failover's, the
  connection ceiling's -- since the first harness's injected ones went:
  the sync's branch is the 429's, which the tenant's buckets reach; the
  `stop` signal; a rows or bytes quota, whose 507 the app's writes, valid
  by construction, may not meet; a streams quota's 429 at an opening,
  which wants a stream the server holds after its client went.
- **Wave 5**: tenant moves, router failover and leases, on the owner's word.
