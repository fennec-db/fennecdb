# AGENTS.md

The deterministic simulator's invariants, for code in `crates/fennec-sim/`; its cfg rule binds every `cfg(fennec_sim)` seam and each shipped crate's root too. The rules every change meets, and where every other area's are, are in the root's [AGENTS.md](../../AGENTS.md). It is written from CLAUDE.md by `make agents-md`: edit that one.

`fennec-sim` runs the real sync (`fennec_abi::sync::Sync`), request path (`fennec_http::handle`) and engine on one thread under a scheduler that owns the network, the clocks and the disks: `make sim` (seeds 1 to 500 of each subject, each run twice; `SEED=`, `TRACE=1`, `SHRINK=1`, `PLAN=`), CI's `sim` job and `sim.yml` weekly. `src/sync.rs` is the sync subject, `src/follow.rs` replication's -- a primary, its stream and a copy -- and `src/compare.rs` their comparison, `src/model.rs` the model's draw (`crates/fennec-core/tests/model/draw.rs` by `#[path]`) their writes come from, `src/oracle.rs` the checks, `src/run.rs` the runner, `src/shrink.rs` the shrinker ([simulation.md](../../docs/design/simulation.md)).

## Invariants

### Simulation

**[A seed is one run.](../../docs/design/simulation.md#a-seed-is-one-run)**
At one commit and platform a seed replays to the same hash. Every seed
runs twice, each run a process of its own (`fennec-sim run`), and the two
hashes -- every event, every action, and every disk's bytes at the end --
are equal, or the seed fails as "not deterministic", the runner naming the
first line where the traces part, or the disk. Nothing a run steps reads a
clock, a thread or randomness the scheduler did not hand it (each node's
clocks through `time::sim`, the network's choices keyed draws of the seed,
`one_thread`), nor waits: a blocking wait it reaches panics
(`time::sim::never_blocks`), and the runner kills a run silent for 5 s as
blocked. A seed is never a libtest test, whose threads share one process.

**[A failing seed is a bug, the code's or the oracle's, never a seed
skipped.](../../docs/design/simulation.md#a-failing-seed-is-a-bug)** Its fix
pins the seed in `seeds/<subject>.txt`, which every `make sim` runs, and a
sync failure adds a scenario to `integrations/sync-scenarios.json` from the
skeleton the shrinker prints. A check is never loosened and a documented
window never widened to pass one, as model.rs's divergence and `make
chaos`'s `documented`: a violation inside a window -- a key resent past
`--idempotency-ttl` -- is counted and named.

**[`--cfg fennec_sim` never reaches a
release.](../../docs/design/simulation.md#the-cfg-never-reaches-a-release)**
The Makefile's `sim` targets set it, building `-p fennec-sim` in
`target/sim`, and CI's `sim` job and clippy's cfg step, each in a target
directory of its own. Every crate that ships refuses it at its root
(`compile_error!`), whichever of cargo's rustflags sources passed it, as the
clippy job's step holds; no crate names `fennec-sim` (`tools/deps_check.py`),
and without the cfg its library is empty and its binary says how to build
it. Code not taken under it is the release's, token for token: a seam a
change adds owes its `size -m` beside the base's.

**[Every run ends healed and
settled.](../../docs/design/simulation.md#every-run-ends-healed-and-settled)**
Faults stop -- the plan's and each message's keyed draws
(`Faults::calm`), one fired after failing the run -- the network heals, a
crashed node opens again and is told it is online, and the run is held to
progress -- fewer writes pending each ten
minutes of virtual time, up to 48 hours -- never to a fixed time, until
nothing is pending, every stream has caught up and nothing but pumps is
left to happen; only then are the end checks made.
