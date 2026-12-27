# Conventions

The long form of the test and docs conventions [CLAUDE.md](../../CLAUDE.md) lists under *Conventions*: where tests live and which run alone, a test that fails on one run, a browser's launch and a page's reload, the clock, ports, what a change a user meets owes the docs, the fuzzing of every parser of untrusted bytes, why each `unsafe` block is sound and where unsafe code is allowed, the sanitized and interpreted tests that hold it, and how a secret is compared and a primitive held to its vectors. They hold no invariant of the code, so [README.md](README.md#the-original-order) does not number them. Each section below is a bullet moved word for word from CLAUDE.md, which keeps its rule in a sentence or two; those on test binaries, fuzzing, unsafe code and secrets are now kept by [crates/CLAUDE.md](../../crates/CLAUDE.md).

## Test binaries

Unit tests live inline in `#[cfg(test)] mod tests`; cross-crate and
protocol tests in `crates/*/tests/`, a file each, gathered into one binary
a crate by `tests/all.rs` (`autotests = false`: a new file needs its `mod`
line there, or it is never built). A test reading the process's own
counts, `/_metrics` or the statements', is a `[[test]]` of its own; so is
one whose servers hold many threads (past macOS's 2 048 a process, a
server answers 503 to whichever test asked), and so are `fennec-http`'s
`tests/audit.rs` and `fennec-shard`'s `tests/refusals.rs`: the wait after a
refusal is the process's, so the other tests' servers ask with none
(`audit::set_delay(0)` in their helpers). So is a test whose time CI
holds, fennec-core's model (`tests/model/main.rs`): among the crate's
other tests its threads shared the runner with theirs, and the time CI's
test job holds to a minute was theirs as much as its own
([engine.md](engine.md#the-model)). Measurement programs are each
crate's `examples/` and `fennec-bench`'s binaries, wired to `make` targets,
not to CI -- but for the perf gate's workloads
(`crates/fennec-http/examples/gate.rs`), which CI counts in instructions on
every pull request ([benchmarks.md](benchmarks.md#the-gate)).
An example that is a check rather than a measurement runs in
CI: fennec-ql's `corpus`, which `make fennecql-corpus` builds in this tree
and in main's from an archive of it, run by the test job's two steps on
the ubuntu runner -- against main, and against every corpus frozen at a
tag (`integrations/fennecql-corpus/`) -- its reader held by
`tools/test_fennecql_corpus.py` in the fmt job and in the test job's
ubuntu leg, before the steps ([fennecql.md](fennecql.md#the-corpus)). It is an example, not a test,
because it is built in two trees, BASE's taking this tree's file as it
stands; its own tests (`test = true`), which only this tree builds, run
with fennec-ql's. A measurement program's own unit tests are checks too,
where a long run is judged by them: `ycsb`'s -- the register checker
`--verify` and the soak hold every answer to (`src/register.rs`), the
soak's report on synthetic runs, a larger-than-memory cell's lines -- run in
the clippy job beside the bench crate's SQL joins test (`cargo test -p
fennec-bench --bin ycsb`), so that the hours a soak takes are never spent
on a checker nothing ran; and so do the long runs' scripts' own
self-tests (`run-soak.sh --self-test`, `run-larger-than-memory.sh
--self-test`), which hold their traps and guard to their promises with
toys and no Docker.

## Skips

A suite that skips itself when `web/fennec.wasm`, `web/fennec-lite.wasm`,
`web/fennec-min.wasm` or a binary cargo builds is missing is right on a
developer's machine and wrong on CI: about 120 JS tests in ten suites once
skipped there, and a job that built nothing reported green. Under `CI` a
missing prerequisite throws (`web/ci-prereq.mjs`'s `needs`, called after the
suite finds what it needs, as `studio/test/transport.test.mjs` already did),
and a Rust test that skips for a missing program (`fixture!` in
`fennec-import/tests/sqlite.rs`, the inflater in `fennec-http/src/gzip.rs`)
panics. What `make test` cannot run -- the tests that need a live PostgreSQL, which
CI's `postgres (import and --follow)` job runs and fails unless every one
passed (`replication.md`), and the exhaustive float sweeps, run by hand -- is counted: `make test` copies node's spec
reporter and each cargo run to `target/skips/`, and `tools/skips_check.py`
fails a job whose `skipped` or `ignored` sum passes
`tools/skips-allowlist.json`'s count for its runner (`Linux`, `macOS`;
`RUNNER_OS`), each entry carrying its reason. A platform where a suite cannot
run gets an entry, never a silent skip. A log that parsed nothing (no node
`skipped N` line, no cargo `test result:` line) fails under CI as well, so a
changed reporter cannot read as zero skips. `CI` means set and non-empty, in
Rust, JS and Python alike. The program-dependent checks in
`fennec-cli/src/types.rs` assert `python3` under CI (both images ship it);
`swiftc`, `dart` and `gofmt` stay deliberately uncounted: the test job
installs none of them (a Mac image has swiftc, an Ubuntu one not), and a developer's machine
without one skips only that language's syntax check of a generated file. The Windows jobs run `cargo test`
by hand, outside `make test`, and are not counted yet.

The guard is held by taking the module away, since a run that built it
never meets it: PR #604 tried it on one suite by hand, and no CI run had
`web/fennec.wasm` missing. The last step of `test (ubuntu-latest)` that
reads the module moves it aside, runs `make test-js` -- `make test`'s own
JS command, so a suite it gains is held with the rest -- and passes only if
that fails, a suite saying `CI needs web/fennec.wasm (make wasm)`, with
node's summary saying `skipped 0`; then the module is put back. The suites
that read no module run whole again beside the ones that throw, which is
its cost, some ten seconds. Its first run, before it landed, found one
suite that skipped before it failed: `web/fennec.file.test.js` asked for
the module where it asks for the binaries, after its first 23 tests, and
node reported those skipped before the suite failed at that line; it asks
before its first test now. Not held so: the modules without the indexes
(`fennec-lite.wasm`, `fennec-min.wasm`) and the binaries, each asked for
by the same `needs`. Outside `make test`, `integrations/cloudflare/`'s
`example.test.js`, `entry.test.js` and `worker.test.js` throw under CI
without what they need; its `test.js` and the React, LangChain.js and AI
SDK suites the integrations job runs still skip themselves there, with no
guard and no count, as the Grafana data source's Go test of a live server
does.

## Reruns

A test that fails and passes on a rerun is a bug, the test's or the
code's: reproduce it -- in a loop, under load (`docker run --cpus=3`
beside busy loops is GitHub's three-core runner) -- and fix it, never
retry it away or lengthen a sleep. A test waits for an event, not for a
time: it holds what it races (`Replica.setOnline(false)` before a write it
reads back, a call held under way across a burst, a disk's fsync held at a
gate) and bounds only the wait for something that must happen. A CI log
names every failing test with its assertion (cargo's and `swift test`'s
own output, Gradle's `testLogging`, `dart test`'s GitHub reporter, `node
--test --test-reporter=spec`); a failing mobile job uploads
`test-reports-android` or `test-results-apple` (the simulator's
`.xcresult`).

`make stress-test` is that reproduction as a target (`tools/stress-test.sh`):
the Rust suites (`cargo test --workspace --exclude fennec-bench`, or one crate
with `CRATE=`) and the JS tests (`node --test web/*.test.js`, on the node 22 CI
runs, from nodejs.org's tarball checked against its pinned SHASUMS256, not
Debian's 18) `ITER=` times (20), inside
`docker run --cpus=3` beside three busy loops, in the rust image of
`rust-toolchain.toml`'s release by digest (`IMAGE=`). Everything runs in the
container, load included: many loopback clients on the host once exhausted
its ports and cut every agent off the API. The script starts every busy loop
and kills it by PID on every way out (exit, Ctrl-C, a failure), and kills
its container by name if interrupted. The cargo home, the target directory
and a copy of the sources (made by content, as `tools/image-cargo.sh` does,
so an older checkout is not taken for built) live in a Docker volume
named for the architecture and the image's digest
(`fennec-stress-<arch>-<digest>`) and locked while a run uses it, so the
iterations rebuild nothing and two runs do not race; `docker volume rm` of it
clears it. An iteration runs every test binary (`--no-fail-fast`); the run
stops after the first iteration that fails, keeps that
iteration's log (the directory is printed) and names the iteration and the
failing tests; a passing iteration's log is dropped. `TIMEOUT=` (seconds,
43200) bounds the build and the whole run. It is a measurement run by hand or on a quiet
night, not a CI job; a test it fails is fixed in the test or the code,
never retried.

Its run on main at `61d82946` (2026-12-06, alone on an M1 MacBook Air with
8 GiB; the defaults: the Rust suites and the JS tests, `--cpus=3` beside
three busy loops, arm64 Linux in Docker) passed all 20 iterations, each
taking 1 598 to 1 620 s, 32 137 s in all, 8 hours 56 minutes. The default
time is that run's, `TIMEOUT=43200`: the default until then, 14 400 s, would
have ended it in its ninth iteration, exit 2 and no verdict on the suites.
That is one machine and one night: it shows no test of those suites failing
often under that load there, and excludes little else -- a test failing one
run in twenty passes all twenty about one night in three, so a flake that
rare or rarer may be there still, as may one that needs x86_64, Windows or
a browser.

`tools/ci_flakes.py -n 50` is the ledger: the failed jobs of the last 50
completed `ci.yml` runs on main and in the merge queue, each with its failing
step and whether a later commit fixed it (a pull request that passed again
with changed files, a later push or scheduled run touching a source file the
failing job's area owns or a pull request's branch updated; every conclusion
but success, skipped and cancelled counts, a timeout too). A failure that
passed again with the same files is a flake and counts, whatever its cause.
A run cancelled after a job in it failed counts by that job: the merge
queue's lander cancels a dropped group's run once a required check in it
failed, to give the runners back, and GitHub then records the run as
`cancelled` while the job stays `failure`, so a ledger that left out every
cancelled run never saw the group fail. A cancelled run is read by its jobs,
only down to the window's end: one with a failed job is a failed run, listed
and judged like any other, one with none is neither in the window nor a later
pass, and a job that succeeded in a run cancelled afterwards did pass. Three
such runs were hidden on 2026-12-07: 47558659197 (pr-754, the waiting-read
flake of `sse.rs`), 47823115806 (pr-781, a test race over a release record's
inode number) and 47827913229 (pr-781, Windows out of dynamic ports); the
tool's own 2026-12-07 reading of `failed runs 1 ... without a fixing commit 0`
was that blindness. A job's conclusion `cancelled` is three
things, told apart by the annotations GitHub wrote on its check run
(`gh api repos/<repo>/check-runs/<job id>/annotations`, the job's
`databaseId`), which the owner decided on 2026-12-07 and the tool reads for
the cancelled jobs of the runs in the window that did not succeed, one call a
job: "The job has exceeded the maximum execution time of 10m0s" is a job ended
by its own limit, a failure judged like any other (a job over `timeout-minutes`
is recorded `cancelled`, never `timed_out`, so a suite that hangs, the worst
flake there is, was invisible); "The job was not acquired by Runner of type
hosted even after multiple attempts" is a job never given a runner, no
failure as nothing of the tree ran, but it drops a merge group, so it is
counted on a line of its own and never among "without a fixing commit";
"The run was canceled by @<login>." (the lander's cancellation of a dropped
group) or a superseded run is cancelled from outside and counts for nothing.
A cancelled job with none of these (annotations gone, the call refused) is
judged as no failure and listed as unread, so that silence is no reading. A
pull request that lands inside a train has no later run of its own under its
queue branch, so a failure of its kind stays "open" for ever: that is the
rule's limit, and such a row is corrected by hand. A failed call of
GitHub's API (5xx) is asked again twice, as the cancelled runs' jobs made one
call in every few likely; a call that still fails (a run's jobs, the list of
runs) stops the tool with exit code 2 and a line naming it, not a traceback.

A correction by hand is an entry of `CORRECTED_BY_HAND` in the tool, keyed by
run id and job name, with its date, whose word it is, what fixes the failure
and why the rule cannot see it. It is the owner's decision, never the tool's
or an agent's, and adding one needs the owner's word, as a `PERF_ACCEPTED`
entry does. The row prints as corrected by hand with that text, is counted on
its own (in the summary line and in `--json`) and is not among "without a
fixing commit"; an entry naming a run or job that is no failure in the window
changes nothing. There are four. Three are of pull request #781 (the owner's word
of 2026-12-07: "781 elle duzenlenebilir"): its two merge groups of before and
its Windows job ended by its ten-minute limit (fixed by #784, which gave it
fifteen, landed in train #787). The fourth is #754's `test (ubuntu-latest)`
of run 47558659197, `sse::tests::a_waiting_read_stays_listed_past_an_image`
giving a woken read 2 ms to look, fixed by #757, a pull request of its own,
so that #754 passing again unchanged reads as a rerun: the owner's word of
2026-12-07, "Bekleyenleri oneriden devam et", by the recommendation put to
them.
The 1.0 plan's budget is none without a fixing commit.

**`ci.yml` runs on a pull request, in the merge queue, twice a day on main
and on a push to main that moved a cache's key.** main moves only through the
merge queue, and a merge group's head is the commit main then holds, so a run
on every push tested it a second time (14 landings in 14 hours on 2026-11-14,
three runs of about 28 jobs each, merge groups dropped at the queue's
60-minute timeout behind the backlog; the account runs 20 jobs, 5 on macOS).
A push to main starts the workflow only when an input of a cache changed, or
`ci.yml`: a run on main is the only one whose caches other branches' runs
restore (GitHub's caches are read from the run's own ref or the default
branch's; a pull request's is its merge ref's, a merge group's its queue
branch's). The caches and their inputs, each in `paths`: the 21 cargo `actions/cache`
steps by `hashFiles('**/Cargo.lock', 'rust-toolchain.toml')` (the Unicode
table's by its pinned version in the file), `sanitize`'s by the nightly the
Makefile names (`FUZZ_NIGHTLY`) as well, so no stable build's entry is
restored under it -- the Makefile being no path, a new nightly's entry is
saved by main's next scheduled run; `setup-node`'s npm cache by the
Grafana plugin's `package-lock.json`; `setup-go`'s by its `go.sum`, and
`go.mod` for the Go version; the Flutter caches by the version pinned in
`ci.yml`; `setup-gradle`'s key is the job and the commit, not a file's hash,
and only main writes it, so the Gradle build files (`**/*.gradle`,
`**/*.gradle.kts`, `**/gradle.properties`) are listed for what it holds, not
for its key (no `gradle-wrapper.properties` or `libs.versions.toml` exists
today: add either to `paths` when one does). The merge group's run is a
commit's whole run; its jobs finish after it merges as long as nothing cancels
them (observed on #651 and #652: they finished minutes after the merge). The `schedule` (04:17 and 16:17 UTC)
is main's periodic whole run: the badge, runner and base images that drift,
the ledger's view of main, and the backstop for an evicted cache (unused for 7
days, the 10 GB limit). Jobs gated on the event: `test (macos x86_64,
Rosetta)` runs on everything but a pull request, so on the schedule, and `size
(against the base)` only on a pull request.

**Every cache is restored by every run and saved by a run on main alone, and
what main saves is small.** A cache saved on a pull request's ref is read by
no other run, so each pull request that missed a key saved a private copy and
pushed main's entries out of the 10 GB: at 01:15Z on 2026-11-15 the repository
held 49 entries, 11.31 GiB (pull-request refs 35 entries, 7.18 GiB; main 12,
3.36 GiB; merge groups 0.24 GiB), and main's Gradle entry was gone within
about 1.5 hours, so 6 of the Android job's 50 runs restored it. Now the 21
cargo steps and the Unicode table are `actions/cache/restore` with a
`restore-keys` fallback (a pull request that moves `Cargo.lock` restores the
last entry) and an `actions/cache/save` step at the job's end under
`github.ref == 'refs/heads/main'`, keyed by the restore step's
`cache-primary-key` and skipped on an exact hit. `setup-node`'s and
`setup-go`'s `cache` and `subosito/flutter-action`'s save from any ref and
have no read-only switch, so the Grafana job's npm (`~/.npm`) and Go
(`~/go/pkg/mod`, `~/.cache/go-build`) caches are the same restore and save
pair over the paths the actions used, and the Flutter caches are gone.
`setup-gradle` writes only on main by its own default (`cache-read-only`).
`desktop.yml`'s Cargo and Hutch caches and `site.yml`'s are the same pair
(`site-lighthouse.yml`, which runs on pull requests alone, restores only).
`desktop.yml` and `site.yml` run on main by their own paths filters, the
caches' inputs among them, and `desktop.yml` gained a schedule, Monday and
Thursday at 05:41 UTC, so that an entry evicted or unused for 7 days is saved
again. The cargo keys moved to a `v2-` prefix so that no run restores the
unpruned entries through `restore-keys`. Each holds the toolchain's hash
before the lock's (`v2-<runner>-<job>-<rust-toolchain.toml>-<Cargo.lock>`)
and restores only under its own toolchain's prefix: every unit's hash holds
the compiler's version, so nothing of another release's entry is a build's
to use. With the two hashed together and `restore-keys` the job alone, the
first run of Rust 1.100.0 restored 1.99.1's entries, and the prune kept
their registry crates -- `deps/`, `.fingerprint/`, `build/ring-<hash>/`, a
layout the new Cargo reads none of -- into every save after: by the
review's count about 1 GiB of the repository's 10 GB, and another
generation each bump.

*What main keeps of `target/`.* A checkout's files carry new times, so cargo
builds the workspace's crates again whatever `target/` holds; what a restored
`target/` saves is the crates from outside the workspace, and the workspace's
test binaries and debug info were most of every entry.
`tools/ci_prune_target.sh` runs on main just before a save. Cargo 1.100
keeps each unit in a directory of its own, `<profile>/build/<package>/<hash>/`
-- outputs and dep-info in `out/`, the fingerprint in `fingerprint/`, a build
script's run in `run/` -- so the script keeps a package whole where any of
its units' dep-info (`out/*.d`) names a file under the registry or a git
checkout, a build script's run (ring's C objects) among it, removes every
other package whole, `incremental/`, `examples/` and the workspace's copied
binaries, and removes `deps/` and `.fingerprint/`, where Cargo before 1.100
kept every unit. Measured on a local `target/` under 1.100.0 (CI's clippy
steps, fennec-core's, -ql's, -abi's and fennec-http's tests, the Windows
target's check), with a 1.99.1 build of fennec-tls's crates beside it as a
restored entry held one: 4 281 MiB unpruned (`incremental/` 3 152, `build/`
987, `examples/` 230, the 1.99.1 generation 41); the script before this
layout left 328 MiB, 40 of them the 1.99.1 generation; this one 287 MiB,
none of it, and the next build compiled 5 crates, every one the workspace's.
Before 1.100, on a build of the fennec-server and fennec-import tests: 822
MiB to 59 MiB, and the next build compiled only the workspace's own crates,
none of rustls, ring or libc (mtimes are kept, as the cache's tar keeps
them; a copy that does not keep them makes cargo rebuild everything). An
entry was then 0 to 47 MiB, but for the
clippy job's 373 MiB (it checks the Windows target too), against 15 to 801 MiB
before (`ubuntu-latest-cargo` 801, `ubuntu-24.04-arm` 643, `macos-latest` 522,
`clippy` 440 MiB). Four of the 21 are 0 MiB because fennec-core and the C
library have no crate from outside the workspace: they were 15 to 31 MiB of
workspace objects. Nor did the cache save time in those jobs: a hit and a
miss of `windows (http)` took 242 and 241 s, of `test (ubuntu-latest)` 962 and
940 s (runs 43648331326, 43644153745, 43638860592), because the workspace is
what takes the time.

*Flutter, Go and the rest.* The SDK's entry was 2.0 GiB on macOS and 1.6 GiB
on Linux, and restoring it saved 28 s (35 s against 63 s) on macOS and 16 s
(13 s against 29 s) on Linux of a download (run 43663494522), under 3% of
either job; it is not cached, nor is the pub cache (25 to 30 MiB). The Go
cache is 436 MiB, the npm one 93 MiB, `desktop.yml`'s Hutch caches 68 to 98
MiB a system (435 MiB in all) and Gradle's 2.1 GiB (setup-gradle's entries:
dependencies 1090, transforms 656, wrapper zips 179, the distribution 130
MiB, measured with `cache-read-only: false` on the job as it was before the
wrapper above: the Gradle User Home it keeps now is of that order, not
measured).

*The set main will hold*, measured on a test branch that saved as main does
(run 43665618926): about 1.0 GiB of cargo entries, 0.44 GiB Go, 0.09 GiB npm,
0.43 GiB Hutch and 2.1 GiB Gradle, about 4.1 GiB in some 40 entries, against
about 11 GiB projected for the same keys unpruned with the Flutter SDKs. A key
change leaves the old entries until they age out, so for a while the
repository holds both, up to 7.4 GiB with main's 3.36 GiB: under the 10 GB.

Which `ci.yml` jobs are required checks is a repository setting (classic
branch protection on main, not the merge queue's ruleset). All of them are
-- 33 checks since 2026-12-15, 38 from 2026-11-21 -- but the Mac jobs
([below](#the-mac-jobs)), `size (against the base)` (`size
(browser module)` until it weighed the binaries too,
[benchmarks.md](benchmarks.md#a-pull-requests-bytes)), which only
runs on a pull request and so would never report in the merge queue, and
`sanitize` ([below](#sanitizers)), whose verdict rests on a dated nightly
and a sanitizer's runtime, which a runner image can break with no change of
ours -- a kernel laying out more of the address space at random than the
sanitizer's shadow memory leaves room for has done so to ASan before -- and
a merge queue held by that holds every change (a red `sanitize` is read and
fixed in a change of its own, and a release waits for a green one:
RELEASING.md), and `miri` ([below](#miri)) beside it, the same nightly's
interpreter, read and waited for as `sanitize` is, and the gate's arm64
leg, `perf (count, arm64)` and `perf (instructions, arm64)`, until the
owner requires it ([benchmarks.md](benchmarks.md#the-gate)), and `symbols
(macOS)`, the Macs' symbols built for a release's sake on a scarce runner,
which nothing waits for ([crates.md](crates.md#stripping-and-debug-info));
and a job is left out
until it has passed on main: a new job
until the merge group that brought it has. `perf (instructions)` was left
out until the gate's holdout had a green run on main, and is required since
2026-11-21 ([benchmarks.md](benchmarks.md#the-gate)). A job skipped by an `if:` reports success
and can be required (the Rosetta job was one, skipped on a pull request); a
whole workflow skipped by a path or branch filter reports nothing, its checks
stay pending, and a required check of one blocks a merge it should not, so
`ci.yml`'s `pull_request` and `merge_group` triggers take no filter (its
`push` has a path filter, which no required check is read from). GitHub's
"Troubleshooting required status checks" says both. `size (against the base)`
is left out because a required check that never reports in the merge queue
holds every group. The list is kept by hand, the setting being no file: a
new job is added once its first group is green, and a required job that is
renamed is taken out before the pull request renaming it is queued and
added under its new name once that has landed, since a required check no
job reports holds every group too, the old name in the renaming group and
the new one in every other. With every job
required, a merge group lands when its last job ends and a red job drops
it, a flaky one's too, so the queue builds two groups at a time and waits
180 minutes for a group's checks (the ruleset's `max_entries_to_build` and
`check_response_timeout_minutes`): the account runs 20 jobs at once, a run
is about 35, and a group timed out at 60 behind other pull requests' runs
(#605 and #645 on 2026-11-14).

<a id="the-mac-jobs"></a>**The Mac jobs are no required checks**, since
15 December (the owner's choice): `test (macos-latest)`, `test (macos
x86_64, Rosetta)`, `browsers (safari)`, `mobile (Swift, iOS,
XCFramework)` and `mobile (the Flutter plugin as pub.dev gets it)`.
GitHub's macOS arm64 runners were short for days at a time in December
(the annotation "not acquired by Runner ... capacity constraints"), and a
required Mac job that never got a runner dropped every group it was in:
#887 left the queue twice on 15 December for no failure of its own. Each
still runs on every pull request, in every merge group that keeps it, and
in main's scheduled runs, so a Mac-only failure -- an Apple slice past its
ceiling, the Flutter plugin's archive, Safari -- is still seen; it is read
on the pull request before the change is queued, as a red optional job
merges silently otherwise.

A merge group runs three Mac jobs of six, since 14 December: the account
gets five macOS runners at once and a group asked for six, and #871 left
the queue six times in eight hours, its Mac jobs never given a runner though
no other run of the account held one. The Rosetta job, Flutter's and
Safari's take `if: github.event_name != 'merge_group'` and report success
there, as a required check may. `test (macos-latest)` stays, and so do
`symbols (macOS)` and iOS's job, which hold a release's archives to their
ceilings (`tools/test_size_check.py` refuses an `if` on a packing job, a
skipped one holding nothing). A pull request still runs every Mac job, and
main's scheduled run twice a day does too, so what two pull requests break
together in the three left out is found within twelve hours of landing
rather than before it (the owner's choice).

The mobile jobs upload build products nothing downloads
(`fennecdb-android`, `fennecdb-xcframework`) with `continue-on-error`: an
upload that fails on GitHub's side does not fail a job whose tests passed
(#590 and #591 lost merge-queue runs to one). The test-report uploads run
only when a step failed, and no step retries a test.

The Android job's Gradle takes what it can from setup-gradle's cache of the
Gradle User Home, which only main's runs write: the plugins and
dependencies, and the distributions its wrappers unpacked -- 8.10.2 for the
Kotlin builds, through a wrapper the job writes with the runner's own Gradle
(offline, the download held to Gradle's published sum), and 9.5.0 for the
app `flutter create` makes. setup-gradle's `gradle-version: 8.10.2` had kept
that distribution under a key of its own beside the entry, and asked
services.gradle.org for its list of versions every run: of the job's 50
runs on 2026-11-14, the 6 that restored main's Gradle User Home each
downloaded 8.10.2 again. Its six failures on a fetch from 2026-11-08 to
11-11 -- the Kotlin plugin from the plugin portal, and five times Gradle
9.3.1 for the Flutter app from GitHub's releases, a 504 -- were each in a
run that restored nothing, which is most runs: an entry written for a pull
request or a merge group is read by no other run, and main's was gone within
about an hour and a half, so each of main's four runs that day began
empty. The repository's caches then stood at 10.3 GB against GitHub's 10,
7 GB of it in two merge groups' entries, 3.6 GB of that the Flutter SDK for
Linux and for macOS, which both mobile jobs cache on every ref that misses.
A step after the builds, `What Gradle fetched`, names each distribution
unpacked and each plugin fetched, and counts the artifacts written after the
restore, so a run's log says whether the cache served it.

The NDK and CMake the Flutter builds ask for are put in the SDK by a step of
their own before them, not by the build. Flutter 3.50.0's Gradle plugin runs
sdkmanager for `flutter.ndkVersion` (28.2.13676358, r28c) when the SDK lacks
it, and the runner's image (ubuntu-26.04) does not have it: each run
downloaded its 722 MB zip in the middle of `flutter build apk`, and AGP
then fetched CMake 3.22.1 for the empty native project Flutter adds. On 2026-12-16 a merge
group (#913's, run 49869114705) failed there: sdkmanager unpacked a zip
that came back short ("Error reading Zip content from a
SeekableByteChannel"), checking nothing before it did. The step holds each
zip to a SHA-256 written in the workflow -- taken from a download whose
SHA-1 matched the one Google's `repository2-3.xml` gives -- tries a
download three times at most, and checks the unpacked tree's
`source.properties` names the version; then it sets
`android.builder.sdkDownload=false` in the Gradle User Home, so AGP
fetches no SDK package in either build. Flutter's own sdkmanager call is
skipped while the NDK it names is there, and a Flutter raise whose
`FlutterExtension.kt` names another fails the step, naming it, until the
raise pins that zip and its sum. A retried download is not a retried
test: a zip that does not hold its sum is never unpacked. Cached instead,
the NDK would be an entry of the order of its zip in a repository whose
caches already ran past GitHub's 10 GB (above), for a download of 2 to 13 s
in the runs read, of a job of about ten minutes; the image's own NDK
(`ANDROID_NDK_LATEST_HOME`, which the AAR builds use) would have meant
rewriting the `ndkVersion` of every app `flutter create` makes, and moved
whenever the image did.

## Browsers

A step that launches a browser reads its own files first, or a cold
runner's disk spends 5 to 20 s of the launcher's wait (`waiting for
dynamic debugging port`): the studio's harness (`warm`),
`examples/{shop,analytics}/scripts/warm-chrome.mjs`,
`web/browser/run.mjs` (Chrome's and Firefox's, `warm`) and
`crates/fennec-bench/browser/serve.py`'s `launch` (file-bench's and
browser-speed's, `warm`) do; a longer wait only moves the bound.

A test of what a page keeps across a reload (`web/browser/`) has the page
run its suite itself, its state kept between loads by the server that
opened it: a reload is the page's own `location.reload()`, and the one
suite runs under puppeteer and under safaridriver alike. It holds what it
reloads in the middle of until the page is gone -- a persist's transaction
by a read after a read, a worker's flush by keeping the worker busy, which
every engine ends with its page (one waiting on `Atomics.wait` Safari did
not) -- never catching it with a timer. A test a
browser cannot run is skipped by name in `run.mjs`'s `SKIPS`, with why --
Safari's quota tests, no driver setting its quota -- and any other skip
fails the run, as does a listed one that ran.

A `waitForFunction` predicate returns `null` for what is not on the page
yet and never throws. Puppeteer starts the page's poller with `void
poller.start()`, so a throw -- `document.querySelector('.ed')` is `null`
until the query editor, a module fetched by its first use, is mounted --
is a `pageerror` and not a failed wait: the polling ends and the wait runs
out its timeout with nothing said of why. That was the studio's `cell`
after a call form's submit: the test's own call answered before the editor
had mounted, 5 runs in 100 on one core (`docker run --cpus=1`) and none in
84 with the root checked.

A test whose subject is not the pointer makes its write through the page
(`examples/collab`'s `nudge`, the replica's own update), never by a drag
in a window it has just opened: Chrome now and then takes the first
pointer events sent to such a window as at its corner. Rookery's
connection-budget test dragged a card in its third window: the page saw
the press at (0, 0) on the header and the moves on from there, nothing
was written, and its wait for the write in the queue ran out (CI on #942;
3 runs in 40 of that test alone, `--cpus=3` beside two busy loops, none
in 80 writing through the replica). The card's place on the page was
right before and after, and a move sent later landed where it was sent.

## The clock

A test reads the clock from below. A sleep never ends early, so `took >=
wait` holds on any machine, while a bound from above measures it: macOS
gives a QoS-clamped job's timers hundreds of milliseconds of leeway
(`taskpolicy -c background` tries it). Where the time is the property -- a
held request answered before its wait, a node that stops once its lease is
out -- the bound is what it stands against, with seconds to spare: half
the wait, the lease the node reports it has left. Elsewhere the test
asserts the event, the count or the order: the wait a refusal would take
(`audit::would_wait`), a grant queued behind another
(`Router::grants_waiting`), the grants a node took while another hangs
(`Router::round_grants`). A timeout a test gives its servers or clients
bounds every request they make, not just the one it is about (a router's
upstream timeout of 600 ms failed a tenant's create at background QoS).

## Ports

A server a test or a harness starts listens on port 0 (`--http
127.0.0.1:0`, `--listen 127.0.0.1:0`, Node's `listen(0)`) and is found by
the `listening on: http://<address>` line on stderr of fennec-server and
fennec-shard (their usage names it, `fennec-shard`'s `tests/listen.rs` holds
it): a fixed port, or one found free and handed over, met another suite's
server. A router is told its nodes by the addresses they said. A test
stops a server as a supervisor does, with `SIGTERM`, on Windows with
Ctrl+Break to its process group -- the harness starts each in a group of
its own (`CREATE_NEW_PROCESS_GROUP`), on the console it shares with them
-- and kills one with `SIGKILL`, on Windows `TerminateProcess`
(fennec-server's `support::Server::signal`). Only a site
whose address is needed before it binds -- a Next.js build renders it, the
database's CORS names it, a bench times its start or starts it again under
clients that keep its address (below) -- or a program that takes its port
on its command line and names none it chose -- safaridriver, whose `-p 0`
is a default port of its own -- takes a port the system picks, held by a
stand-in listener until the moment it starts (`examples/shop`,
`examples/dispatch`'s `ci.sh`, `web/browser/run.mjs`, fennec-bench's
`http::Held`).

A container a job or a harness starts is published on a host port Docker
picks, read back from Docker and handed to whatever dials it. CI run
47445368223 (a push to main, 2026-12-04) lost its `postgres (import and
--follow)` job in "Initialize containers", before a step of ours ran:
`failed to bind host port 0.0.0.0:55432/tcp: address already in use`. The
service asked for `55432:5432`, `make pgvector-up`'s port, and 55432 lies
in the range Linux gives outgoing connections by default (32768 to 60999),
so any socket on the runner that had dialled out could hold it; which one
did the log does not say, the image's pull having ended four seconds
before. The service now names the container's port alone (`ports: -
5432`) and the job hands its tests the one Docker published
(`job.services.postgres.ports['5432']`) in `FENNEC_TEST_PG_URL`, which
every one of them reads and none skips without: a test that cannot
connect panics. Nothing is tried again. `make grafana-check`
(`FENNEC_PORT=0`, read back with `docker compose port`) and
`tools/compat_fixtures.py` (`-p 127.0.0.1::5432`, `docker port`) already
did so. A fixed port stays where a person starts the container and types
its address: `make pgvector-up`'s 55432 (`PG_PORT`; 0 is one Docker
picks, and the URL the target prints is read back from Docker either
way), `make docker-run`'s 8080 and the compose files' defaults.

The benchmarks hold to both, and `bench-smoke.yml` runs their short forms
on a Linux runner. A fennec-server a bench starts natively listens on port
0 and is found by its line (fennec-bench's `http::start_fennec` and
`start_at`), read within 120 s, the bound of the connect loop it replaced:
one that ends first or says nothing in time is a panic with every line it
wrote. The line is one whose address parses (`http::listening_on`): the
usage names the line too, and a server refusing a flag -- another commit's
build named by `FENNECBENCH_SERVER` that lacks one a bench passes -- writes
its usage and ends, which taken for the line made `<address>` the server's
and failed the bench on an unwrap, its refusal never shown. Its stderr is
read off after the line on a thread of its own, since a server writing
into a pipe nobody reads stops once the pipe is full. Two timed paths take a native server's start in -- `ycsb`'s load of
its `server` and `scale`'s reopen -- and there the start now ends at the
line, 3.3 ms after the spawn at the median of 40 starts on an empty file,
where the loop's connect tried every 20 ms took 27.7: about 24 ms of a
load `results/ycsb.tsv` has at 6.5 to 9.2 s, 0.4% of the shortest where
the runs spread over 40%, and inside the reopen's own 50 ms poll. A
container a bench starts outside what it times is published on a port
Docker picks and read back (`http::published`, bounded the same):
`ycsb`'s PostgreSQL and MongoDB, `roundtrip`'s PostgreSQL and server,
`geo`'s PostgreSQL and Redis, the soak's server of a restored backup and
`ycsb/calibration/run.sh`'s two. Two kinds keep a port the system picked,
held by a stand-in listener until they start (`http::Held`). One is a
container started inside what its bench times: `ycsb` times a load from
before its server's start in Docker and its Redis's, where a `docker port`
-- 17 ms at the median, 134 ms at the most of 20, on Docker Desktop 29 on
the Mac this was written on -- would be timed with it, and with it the
readiness poll's first try moved. The other is a container started again
under clients that keep its address: the soak kills its primary and starts
it with `docker start`, inside the restart it times (its replica too,
where it finds it stopped), and Docker picks
another port at every start of a container that asked it for one (three
starts of one container, three ports). `ycsb`'s server is held again
between a stop and its next start, and takes another the system picks
where something took it meanwhile; the soak's is held by nothing from a
kill to its restart, where its clients must meet a refused connect and not
a stand-in that never answers -- the window a fixed port had too. `make
pgvector-up` keeps 55432 for a person, who types it; the smoke starts it
with `PG_PORT=0`, and the targets of the benches that dial it
(`requests-bench`, `load-bench`, `compare`, `scale-bench`,
`collate-bench`) hand them the address Docker published as
`FENNECBENCH_PG` (the Makefile's `BENCH_PG`), which each of them reads,
`scale` since this move; `follow-bench` and `mirror-bench` hand it to
their examples as `FENNEC_TEST_PG_URL`, where the caller named none.
`tools/test_bench_smoke.py` holds that no bench names a host port in any of
Docker's spellings (`-p 55432:5432`, `"55432:5432"`,
`"127.0.0.1:55432:{port}"`; host port 0 or none is one Docker picks), that
none reads a port off a listener of its own outside its tests but
`http::Held`, which keeps it -- a port found free under any name -- and
that every target whose comment says it needs `pgvector-up` hands the
address on. The ports are the system's, not the containers' names: each
bench's are fixed and removed before a start, so two runs of one bench at
once remove each other's.

An address a test means nothing to listen on is `127.0.0.1:1`, which no
system hands out, never a port picked and let go of: Linux hands a free
port out at random, and a listener of a test running beside it took it. A
router meant to find its node refused forwarded to another test's router
(`fennec-shard`'s `cors.rs`, once in 50 runs), and a relay meant for a
region whose routers refuse it was answered by one naming its own node
(`unsent.rs`, once in 300 runs of `unsent::`; none in 600 on port 1), each
in Docker's Linux, three cores beside six busy loops. The router's unit
tests kept one (`src/lib.rs`'s `refusing`, and `src/upstream.rs`,
`tests/metrics.rs` and `tests/lease_stalls.rs` alike): a write a failover
cut went again to its new node's port, there taken by a listener of the
same binary -- the test's own next one, which took the connection and never
answered, so the router, the request gone out whole, rightly answered the
502 saying it may have run after the upstream timeout's 10 seconds; or
another test's router, whose 503 it passed on -- where the test wants the
router's own answer to a refused dial. That was once in the merge queue's
arm runner, and once in 400 runs of the crate's unit tests as above, none
in 400 on port 1; with the ephemeral range narrowed to 100 ports, a fresh
container a run, the two tests that dial it failed in 70 of 400 runs and
in none of 200 on port 1. In Docker's Linux a
port let go of came back from a `bind` to port 0 17 times in 100 000, and
none while a connection its listener accepted was open or closing, so a
stand-in node closed after it answered keeps its port while the test holds
that connection or has just closed it.

A Python server a test starts binds without the resolver. CI run 47369108230
(`windows (release zip, x86_64)`, pull request #719, 2026-12-04) failed at
`site/test_install.ps1` with "the test server wrote no port in 30 s", the
pull request's change a version tool. `HTTPServer.server_bind` calls
`socket.getfqdn` on the address it bound, a reverse lookup of 127.0.0.1
through the machine's resolver that nothing in these tests reads: the same
server took 35 s to bind on a developer's Mac, where the wait was for a name
and not for the port. Every Python server a test or a tool of ours starts
(`site/test_install.sh` and `.ps1`, `tools/release-bins.sh`,
`deploy/drill/test_drill.py`, `crates/fennec-bench/browser/serve.py`) is a
`ThreadingHTTPServer` whose `server_bind` is `TCPServer`'s, setting
`server_name` and `server_port` from the bound address; no wait was
lengthened. With `socket.getfqdn` patched to sleep 5 s the stock class takes
5 s to bind and this one under a millisecond. `site/build.py --serve` binds a
plain `socketserver.TCPServer`, which never looks the name up, and the
Makefile's `python3 -m http.server` is a developer's convenience.

## Docs a change owes

A change that adds or alters something a user meets says so where a user
looks, in the same pull request: its reference page under
`site/content/docs/`; README's feature table and the links beside it; the
home page (`site/content/index.html`) and the docs index when a visitor
would pick fennecdb for the feature; and the SDK lists (`languages.html`,
`mobile.html`, `sharding-read-replicas.html`'s SDK paragraph, `integrations.html`'s)
when an SDK changes. A section added or changed is found by its words
alone until the site's search vector cache has its vector: after sections
change, commit the next `site` deploy's `search-embeddings` artifact as
`site/search-embeddings.json` (`gh run download <run> -n
search-embeddings`) where it differs.

## Fuzzing

Every parser of bytes a process takes from outside is fuzzed:
`crates/fennec-fuzz`, a target each -- `http` (`http::read_request`, a
request's head and its body by length or chunked, pipelined, read whole or
a few bytes at a time as a slow client sends them), `json`
(`json::parse_json`, `parse`, a page's documents and a query's parameters,
and what parses written back and read as itself), `fennecql` (`parse` and
`parse_exact` over the repository's FennecQL corpus,
`tools/fennecql_corpus.py --list`, and each text as a query string's
lists, `parse_select_list`, `parse_group_list` and `parse_facet_list`),
`codec` (a value's and a type's encoding decoded, skipped, read by a path
and as a document's fields, and
a value read written back as its bytes), `image` (a `.fennec` file opened
read into memory and mapped as a server opens it -- an image's data record
taken from the index it wrote of its frames, `Store::adopt_index`, in shares
on threads past 16 384 documents, any other replayed in place,
`replay_mapped` -- each read whole, its indexes built and its vectors
linked, and its records applied as a replica applies a primary's; the
first byte of an input says whether its records are summed anew, so an
open reads what a record holds rather than stopping at its sum),
`sqlite` (`fennec import`'s reader over a file), `certificate`
(fennec-tls's walk of the certificate a PostgreSQL server shows to its
signature algorithm, which picks a channel binding's hash, RFC 5929: the
file itself, `src/end_point.rs`, compiled into the fuzzer by `#[path]`,
since fennec-tls is rustls and ring and the fuzzer takes nothing from
outside the workspace; its seeds are fennec-wire's test certificates and
a certificate's shape for each signature algorithm the walk tells
apart) and `stream` (a primary's
answer as a replica, `fennec archive` and `fennec backup` read it --
`replication::past_head`, out of a proxy's chunks too, each message held to its kind's bound,
`read_message`, and decoded, `Receiver::receive`, an image its hello
promised taken as the follower takes one, `loaded`, and adopted by a copy
mapped as a server's, `Database::adopt`'s `repoint` and `rebind` -- and a
node's stream of every tenant as its archiver reads it, whole or a few
bytes a read; its
seeds hold the two findings that came before it, a count of writes
wrapping its message and writes of a terabyte announced,
[replication.md](replication.md#replication)), `tail` (a `.fennec` file's
records after its image walked as a reopened primary walks them to send
a replica behind it -- `engine::tail_find`, `tail_find_from`, `tail_read`,
a land joined with the spills it names into one block record -- the walk
from a place it reached held to the walk from the image's end) and
`times` (`<file>.times` read beside the database file's bytes as a
reopened primary reads it: `Head::decode`, the newest entry from the
hint, `read_slot`, each entry held to the bytes it names; the first byte
says whether its head's CRC and its entries' checks are made anew,
`times::resum`, so that a mutation reaches past them,
[replication.md](replication.md#a-reopened-primarys-records)), `tz`
(the zone table `bucket(at, 1d, 'Europe/Berlin')` reads, which the browser
module is handed by the page, `add_chunk`: `Table::parse`, a zone found by
its name, and asked at the input's three times and both ends of an `i64`
what `bucket` and a schedule ask -- its offset, the stretch of one offset
around the time, the first instant whose clock reads it, and a quarter
hour's, an hour's, a day's, a week's, a month's and a year's bucket,
`tz::asked`; its seeds the table the build carries, whole under eight
zones' names and as a table of each zone alone, which a mutation reaches
through, and Berlin's of one cut inside each part and altered where a
count, a place, a rule or a time is read,
[lookup-and-aggregates.md](lookup-and-aggregates.md#time-zones)) and
`collate` (a chunk of `collate und`'s tables, which the browser module is
handed by the page as it is the zone table, `add_chunk`: `Table::parse`,
and asked what a comparison asks of it -- for each character of a text its
entry, the elements of one that expands and the entry of the characters
after it that sort as one with it, and the entries of each range's first
and last code point, `collate::asked`; its seeds every chunk the build
carries, whole with a text of its script, `tr`'s tailoring read as a chunk,
and Cyrillic's, which holds every section, cut inside each and altered
where a count, a word or a number is read, [text.md](text.md#collations)),
`bucket_answer` (a store's answers as the S3 client reads them, one after
another on a connection kept alive, whole or a few bytes at a time:
`fennec_bucket::answer`'s `read_head`, held to 16 KiB and 100 fields, and
its body by length or chunks held to the most the request takes,
`framing` and `read_body`, what it read held to what the client relies
on) and `bucket_xml` (the XML a store answers with: a ListObjectsV2 page,
its keys inside the prefix and each after the one before, an upload's id,
a completed upload's `200` that may hold an `<Error>`, a ListMultipartUploads
page, cut short naming both its markers, each page saying whether it is the
last and each key or id it lists holding no control character, an error
reduced to its code and message, text unescaped,
[crates.md](crates.md#the-bucket-client)), `bucket_records` (a line in a
bucket's records -- `fennec-line`, a claim, a slot, a want, a start and an
end, each written back and read as itself -- and a segment or rollup
fetched from a bucket held to its range as a restore holds it before
placing it, `bucket_line::read::checked`, plain and sealed: its sealed
seeds kept as files, their nonces the system's) and `bucket_names` (a key
a bucket lists read as a line's, written back to itself, its name in a
scratch directory made of its numbers,
[replication.md](replication.md#an-archive-in-a-bucket)).
`make fuzz` lists them, `make fuzz TARGET=<name>` runs one; a new parser of
untrusted bytes gets its target in the pull request that adds it, and
`.github/workflows/fuzz.yml`'s matrix its name, which the crate's tests
hold to the registry.

*Every tree a statement holds is measured.* `fennecql` and `http` hand
each statement they read to `trees_held` (`src/targets.rs`), which asks
`Expr::depth` of the root of every expression tree in it and fails past
`MAX_EXPR_DEPTH`: however a tree was made -- the parser as it counts, a
join's terms laid out again, `using`, a query string's pairs -- one past
the limit is the next reader's overflow ([crates.md](crates.md#limits)),
found here rather than by a connection's stack. The places are
`targets::roots`': a `match` of every `Statement` variant with no `_` arm,
and every struct it holds taken apart with no `..` -- a select and its
clauses' types, a `lookup` level, a write's `Pick` and its `order` keys, a
named statement's `Definition`, its `Binding` and its `Webhook`, a call's
`Args`, a schema, its fields and their index kinds -- so a variant or a
field the language gains does not compile there until the walk takes its
tree or names it `_`. Named `_`: a name, a number, a type, an index's
settings, and a literal's or a parameter's default `Value`, held to a limit
of its own ([crates.md](crates.md#how-deep-a-value-nests)); the types below
those are not taken apart. The engine's `Filter`, `Test` and `Chain` are
made from a statement as it runs, and no statement holds one. An inner
`get`'s trees are measured within the tree around it, by `Expr::depth`
through `Select::each_tree` in fennec-core: so the roots `roots` finds in a
select are compared with `each_tree`'s, and a clause that walk leaves out
fails the first select holding one rather than standing unmeasured under
an `in`. #781's walk took a select, a write's values and its filter, and
nothing else: a named
statement's `check`, its binding's and its hook's condition and its body, a
call's arguments and claims, and a `set`'s or a `del`'s `order` keys went
unlooked at, where the parser's own debug assertion stood at each top-level
expression, so nothing is known to have passed. Each place, #781's too,
has a test handing it a tree of 513 levels built by hand, one the parser
would refuse (`targets::tests`), each failing with its place taken out of
the walk, and a seed and the words reaching it. The walk meets each root
once and a select's once more, by `each_tree`, the two lists sorted by
address to be compared: linear in the statement but for that sort, k log k
in a select of k roots. Over the corpus's 10 280 statements, in the
fuzz profile without ASan, it takes 59 ns a statement where #781's took 31
(73 against 48 at another reading, the same difference), and parsing one
2 675: some 1% more of a `fennecql` run, which parses and walks each text
twice.

*A select's own walks are taken apart too.* `each_tree` named a select's
fields one by one, so a field a select gained was found missing there only
at run time, by that comparison, and only in a fuzzing run. It now takes
the select apart as `roots` does, with no `..`, and with it every type it
reads an expression of -- `Near`, `Match`, `Rerank`, `Mark`, `Facet`, each
`lookup` level, a `Column`, an `order` key -- so the field does not
compile there either.
The comparison stays: it holds a field named `_` there that `roots` walks.
The walks of a select that must stay in step with it are taken apart the
same way, each naming `_` what it leaves out and why: `lists_held` (not
`near`'s, `match`'s or `rerank`'s, answered once whatever the rows),
`max_param` (not a disjunctive facet's filter, terms of the select's own,
nor a `lookup` level's `order`, an expression there refused by `check`),
`reads_vectors` (neither of those, nor `match`'s words, `rerank`'s vector,
measured against a vector field's, or a highlight's tags) and `named`'s
`Depends::select`, the names a definition depends on, with the helpers
they read through: `Lookup::list_exprs`, a level's list for three of
them, takes its columns apart, and `Depends::sorts` its order keys. The
walks of a select's filters -- its `where`, a disjunctive facet's (which
`has_subquery` leaves, terms of the `where`) and each level's -- take it
apart too, naming `_` every place that is no filter of rows:
`has_subquery`, `calls_now` and `each_filter_mut`, which hands each filter
to what ANDs a token's rules, `@ttl`'s expiry and an inner `get`'s list
into it, so that a filter a select gained, missed there, would select
rows a token's rules hide. So do two in fennec-http's access: `holds_get`,
which refuses at startup an inner `get` standing outside a rule's inner
`get`'s `where`, and `reads_time`, whether a stream's inner `get` reads
the time.
`each_tree` and the first three are held to one select holding an
expression at all 22 places, a two-level `lookup`'s among them
(`query::tests::PLACES`): `each_tree` meets each once and in that order,
each of the three asks, a place at a time, the places the table says, and
a walk of a place taken out fails naming it (the rerank's in `each_tree`,
a facet's filter in `lists_held`, a `lookup` level's filter in
`max_param`, each tried). The filters' walks are held to the table's last
two columns and `each_filter_mut` to the filters it hands over, in order
(`the_walks_of_the_filters_ask_the_places_they_say`), access's two to a
table of their own (`holds_get_and_reads_time_ask_the_places_they_say`),
a place taken out of each failing it (tried). A field added to `Select`
fails to compile at the eleven patterns that take it apart (`cargo
check`, tried): these ten and the one of `named`'s digest of a definition
(`Canon`), which took it apart already; one added to a `Column` or an
order key at every walk reading one, `list_exprs` and `Depends::sorts`
among them.

*Where a pattern stands is a cost.* A pattern binding a field takes its
address where it stands. Bound at a walk's top, a field handed on after
calls to `f` was an address the browser module held in a local across
them -- WebAssembly has no register to work an address out again in --
12 bytes of `each_tree` and 4 of `lists_held`. So `each_tree`'s pattern
stands after the walks of `near`, `match`, `rerank`, the highlights and
the facets, which take those through `self` and are named `_` in it, and
`lists_held`'s names `lookup` `_`, walked last through `self`, as do
`each_filter_mut`'s (4 bytes) and `calls_now`'s (its length, the address
worked out before the facets were asked): the module's code is then the
base's byte for byte, its data differing only in the line numbers the
panics of `query.rs` carry. Natively the registers are another matter:
in the native library (`fennec-ffi`'s profile, symbols kept, built on
macOS from the base's two files and then from these) every function is
the base's size on aarch64, seven holding other registers or an order of
their own -- `max_param`, `reads_vectors`, `each_tree` and four it is
inlined into -- and on x86-64 every one but `Select::reads_vectors`, 16
bytes shorter in nops alone, one compare moved within a block; both
libraries are the base's length. CI's size job, on x86-64 Linux, read the
first push's: the native library 48 bytes shorter, all in
`Select::max_param`, `fennec` and `fennec-server` main's length.

Left as they were, and so not held by the compiler: the statement-level
walks (`Statement::lists_held`, `max_param`, `reads_vectors`), which still
end in a `_` arm, and the planner's `select_needs` (`Database::exactly`),
which asks a `lookup` level's filter alone, its list, keys, `having` and
`order` not, for no reason written: taken apart, those would be named `_`
with none to give, or walked, a change of behaviour of their own. So is
what asks a select for what it needs of it by name rather than walking
the places it holds: the engine's run of it, the checks of its shape
(`picked_among`'s, `pinnable`'s) and access's `fields::hold`, which
guards each use of a withheld field clause by clause, rewriting some;
a field a select gains meets those as its feature is written.
`reads_time`, taken apart, first asked no ranking's vector or text, for
no reason written either: a `match` whose text a function worked out from
`now()` ranked other rows first as the time passed, and the stream holding
it in an inner `get` was answered again only at a write to what it read.
It asks each now, `near`'s vector, `match`'s text and `rerank`'s vector
taken apart as `holds_get` takes them, `fuse` named `_` with its numbers
(`an_inner_get_ranking_by_the_time_is_answered_as_time_passes`, fennec-http's
`tests/changes.rs`: such a list answered again each second, one ranked by
no clock only as its stream opened; with the rankings named `_` again, it
fails waiting for the first). A stream asks it once, as it opens, so a
stream's look pays nothing for it.

*The fuzzer is the repository's own.* A mutator of its own
(`src/mutate.rs`: a bit flipped, a byte or a word set to a value on an
edge, bytes inserted, dropped, copied or repeated ten thousand times, a
length written as fennecdb's varint or SQLite's at an edge, a run of digits
made another number, a token of the target's or of its seeds put in, two
inputs spliced), guided by the coverage LLVM's sanitizer coverage counts
on every edge of the code it compiles (`-Cpasses=sancov-module
-Cllvm-args=-sanitizer-coverage-inline-8bit-counters`): each instrumented
module hands its counters to `__sanitizer_cov_8bit_counters_init`, the one
function of libFuzzer's runtime the instrumentation calls, written in
`src/cover.rs`, and an input reaching a counter's bucket of counts (AFL's:
1, 2, 3, 4-7, ... 128-255) for the first time is kept. libFuzzer through
`cargo fuzz` would have been a crate from outside the workspace in a
crate of it, which the zero-dependency rule
([crates.md](crates.md#zero-dependencies)) keeps out; what the fuzzer
needs of it is these few hundred lines. It runs under AddressSanitizer,
a nightly flag (`-Zsanitizer=address`), so the build that fuzzes takes the
Makefile's `FUZZ_NIGHTLY`, a date, and only it and the jobs running it do;
a plain build of the same targets runs in `cargo test` (`tests/all.rs`:
each over its seeds and 300 of their mutations), unguided and unsanitized.
The fuzz profile keeps every check a debug build makes, so an overflow that
wraps in a release build is a panic, a finding.

*Whatever ends a run keeps its input* (`src/guard.rs`). A panic is caught
around the run, and one the code under it caught and went on from is noted
by the panic hook: either ends the fuzzer, the input written to
`target/fuzz/crashes/`. A stack overflow, a failed allocation and
AddressSanitizer's report end in `abort` -- ASan told so by
`__asan_default_options` -- whose handler writes the input from where the
run left it with nothing but system calls. A run past `--timeout-ms`
(30 s of wall time: at 10 s a machine at a load of 40 took a 2.5 s input
for a hang) is written the same way by the handler of a timer the run
sets (`setitimer`, `SIGALRM`) -- a watchdog thread beside the runs ran
code the coverage counts, below -- an allocation past
`--max-alloc-mb` (2 GiB) aborts before it is made: a length read off the
input and allocated before it met the input. A run is on a thread of a
server's connection's stack, 8 MiB (`RUN_STACK`), so what overflows here
overflows there. `fennec-fuzz replay <target> <file>` runs one again.

*A run is its seed's, so a finding is made again from its recipe.* A run
hands its target each input of its start -- the target's seeds and what a
corpus directory holds, in order, once -- then a mutation of one the corpus
holds, the corpus taking each input that reached new coverage (`Inputs`).
Nothing else is read: no clock, and coverage only as which runs the corpus
took, so a seed, the start and the runs kept make the same inputs again, on
another machine and in a build that counts no coverage; the fuzzer's own
edges are taken as seen by a mutator of their own, which draws nothing from
the run's. Whatever ends a run -- a panic, an abort's handler, the
timer's -- says its recipe (`guard::say_recipe`, with system calls alone):
the target, the run, the input's length and FNV hash, and the command that
makes it again, `fennec-fuzz reproduce <target> --seed N --start HASH
[--corpus DIR] --run N --fnv HASH --kept RUNS`, the start's fingerprint
telling another checkout's seeds apart and the runs kept written as steps
in base 36. `reproduce` checks both hashes, writes the input and runs it as
`replay` does. `tests/all.rs` holds each part: a panic's recipe read back
and made into its input, an abort's from its handler in a child process,
a run's input following the runs kept before it, and every target's start
the same bytes in two processes -- the `image` target's seeds are files
the engine writes, which must hold no clock, path or hash map's order --
and a run past its timeout, from the timer's handler.

*What a run reaches is the same in every process of a platform*, so a
count of runs from a seed keeps the same inputs wherever it runs, and
`make fuzz-smoke` -- each target for a count of its own (`Target::smoke`,
`--smoke`), from the repository's seeds alone (`--corpus none`) -- ends
each target on the same line on every runner: the runs, the seed, the
corpus's size and fingerprint, the edges (the time on the line before).
Four things made one process keep an input another did not, found by
running a target twice for the same count and comparing those lines --
`codec` kept 597 inputs in one process and 601 in the next over 20 000
runs, `image` 1 052 and 1 040 over 15 000, its seeds alone reaching 13 298
edges in one and 13 301 in the other. std's hash maps were keyed at random
in each process, and a map's probes are code the counters count: the
binary takes std's call for keys (`CCRandomGenerateBytes` on Apple's
systems; `getrandom` on Linux, which std calls through its `weak!` macro,
a symbol of `extern_weak` linkage that the static link binds to the
binary's own) and hands back the same bytes each time, and a run
says where it could not (`guard::KEYS_FIXED`); with keys drawn at random
`codec` stayed the same and `image` did not. The engine's tasks cut in
shares over threads -- an image's index of its frames, a graph's lists,
its copies table, a batch's links -- bumped the same counters unlocked,
losing counts as the scheduler had it: the fuzzer holds them to the
thread that asked (`fennec_core::one_thread`, each share the same work
either way, [hnsw.md](hnsw.md#parallel-linking)), which `image` needed
with the keys fixed. A watchdog thread woke beside the runs, its code
counted in whichever run was in flight: a timer now. And progress was said
every five seconds, a clock's comparison counted in the next run: where a
count bounds the run it is said by the count. The platform's own code
differs -- a commit's smoke is the same on every Linux runner and on
every Mac, not on both -- and the counts were set from CI's runner, about
30 s each under ASan; `certificate`'s, 300 000, from its CPU time under ASan
on a Mac beside the six's own smokes in the same run (19.8 s, where theirs
took 13.2 to 29.5 s, 20.2 at the median), until CI's smoke says its own;
`tz`'s, 200 000, likewise from the other ten's in one run at a load near 3
(6.2 to 36.4 s, 16.7 at the median; its 200 000 took 19.6 s);
`collate`'s, 200 000, beside `tz`'s in one build at a load near 2.5
(16.7 s of CPU, `tz`'s 16.0; CI's runner gave `tz` 12.3 s at #837);
`stream`'s from a plain build's CPU time beside
`http`'s (3.9 s for 120 000 runs of each on a Mac), then measured under
ASan on the pinned nightly once it adopted the images it accepts: 34.8 s
on a Mac (34.1 s of CPU) for 120 000 beside `http`'s 24.5 s for the same
count, 1.42 times it -- some 43 s where CI's runner gives `http` its 30. With
a seed of records without sums (the review's third round), 120 000 took
32.1 s (31.6 of CPU), past every other target's 11.8 to 25.2 s in the same
build on the same Mac: its count is 90 000, which that run passed at 24 s
(80 000 at 21.4 s, 100 000 at 26.6), inside `http`'s 25.2, until CI's
smoke says its own. Nor does a target read the wall clock: the `image`
target's databases read a fixed time as now (`set_clock`), where a
`@ttl` collection's read asked the system's for its cutoff, a row alive
in one run and expired in a later one. A count still needs a bound in
time, or a commit slowing every run ends at the job's timeout naming no
target: `--smoke` caps each target at six minutes of CPU time
(`SMOKE_CAP`, twelve times its 30 s on CI and three times the most a Mac
under ASan spent, `http`'s 110 s; nine targets just under it end inside
the job's 57 minutes with the build, and of the twelve there are, slowed
alike, `fennecql` meets its cap first, at 8.2 times its 44 s on CI, the
twelve then 37 minutes at most: ci.yml's comment on the job), by a timer of the process's CPU
time (`ITIMER_PROF`) set once, whose handler says the target and the run
it reached and exits 4. A bound, never a pass; CPU time, which a machine
others load lengthens less than the clock (`http` 375 s by the clock and
110 s of CPU at a load of 70 to 200, 150 s and 104 s near 15). Two tests
hold it: a child past a cap of 300 ms ends so, and `--smoke` -- the flag
`make fuzz-smoke` passes, read by `run_options` in the library rather
than the binary -- gives each target its count and arms the timer, read
off it by a run (`guard::cap_left`). The timers are stopped as `fuzz`
returns or unwinds (a guard's drop): a fuzzer whose own thread panicked
skipped the line after the join that stopped the cap, and a test binary
went on under it.

*A finding is a regression test in its own crate*, the input's bytes or
the file made by hand, failing before the fix. The pull request that added
the fuzzer fixed what was known of these parsers then -- a value nested
100 000 levels deep ([crates.md](crates.md#how-deep-a-value-nests)), a
SQLite file whose b-tree loops, whose cell declares 2^62 bytes, or whose
column's type follows a space of two bytes
([crates.md](crates.md#a-sqlite-files-lengths)) -- and what the `image`
target found in its first half hour: a file's schema holding an index
over several fields with no part, whose first part the plan of a `get`
read (`tests/composite.rs`); a frame putting an id no write gives
(`store::written_id`, `tests/damage.rs`) -- document 0, which the id
index's dense array grew over and indexed at -1, and `u64::MAX`, past
which the next id wrapped to 0; a frame's length near 2^64, added
unchecked past the replay's test (`tests/damage.rs`); a graph record
counting 2^32 nodes over a few bytes, whose arrays asked for 32 GiB
before a node was read (`vector::tests`); and a sparse vector read back
with the last `u32` as an index, whose pgvector form overflowed adding
one, now refused by the decoder, an entry being below its dimension
wherever a write puts one (`codec::tests`).

Its review found more, each fixed in that pull request with its test. A
vector field's `m` and dimension were read from a file as written, so 77
bytes declaring `@hnsw` with an `m` of 2^40 had the open killed asking for
2^41 links a node: a schema read off the bytes is held to the language's
ranges ([crates.md](crates.md#limits), *A file's schema is held to the
same ranges*), a graph record's own `m` too. A frame running past its data
record stopped the replay as at a torn tail, the record's frames after it
dropped with no word: refused, as the apply refuses it
([storage.md](storage.md#file-format)). And the `image` target did not
run the open a server runs, mapped: it does now, where the index an image
writes of its frames took `u64::MAX` as an id, its next id overflowing
(`store::tests`). Ten minutes of `image` with the mapped open under ASan
(95 089 runs) and three of `codec` (181 725) found nothing more. One was
left for a decision: JSON's reader took a number past a double's range,
`1e400`, as infinity, which its writer writes as `null` -- no crash, and
the `json` target held its round trip to finite values until it was
decided. It is refused now, naming it
([vector-search.md](vector-search.md#numbers-in)), and the round trip
holds every value read.

CI's smoke was red from the day the fuzzer landed, red or green by its
runner's speed as 30 s reached a finding or not: three runs on two
commits failed, a fourth passed. It had found a point 64 lists down read
as a value 65 levels deep (`codec`,
[crates.md](crates.md#how-deep-a-value-nests)), and a record naming
collection `u32::MAX`, whose `cid + 1` overflowed in the open and in a
replica's apply (`image`, `tests/damage.rs`): a record's collection is now
one a create gives, below the last `u32`, or the record is damage --
one past `u32` among them, which `as u32` had read as another
collection's -- and a create in a file that gave the last id is refused.
Its review found the first version of that refusal where a record's head
is read (`record_at`), past the walk's judgment of a head: stale bytes
past the durable point reading as one (`0a ff ff ff ff 0f 05 hello`, and
checked as kind 3) refused the open a version before cut. The walk judges
the id where it judges a head (`whole_record`, `head_at`), so such a head
is damage, cut past the durable point and refused before it
(`persist::stale_bytes_past_the_durable_point_are_judged_as_damage`); and
the other refusals the fix added -- a point's level, a stored vector's
count -- an open meets only in a record its walk kept, a torn one cut
before a byte of its documents is read
(`persist::a_torn_tail_is_cut_before_its_documents_are_read`), a sparse
vector's numbers in no open at all.
Making the smoke reproducible found one more, a stored vector's count
multiplied unchecked where an open restoring a graph reads the
documents' vectors (`store::tests`), and a sparse vector's dimension went
the way of the collection's id (`codec::tests`). Each finding's input is a
seed of its target since (`crates/fennec-fuzz/seeds/<target>/`), every run
handing it over again. Ten minutes each of `codec` and `image` under ASan
and three of every other target, a round a seed, found nothing more: two
rounds with the first two fixed (`codec` 1 807 846 and 1 143 649 runs,
`image` 641 173 and 347 255), then with every fix, going on from their
corpus (`codec` 1 408 861, `image` 342 251) and from the seeds alone
(542 458 and 134 768, on a machine others held at a load of 20 to 100).
Two runs of `make fuzz-smoke` in a row, one at a load near 100 and one
near 20, ended each target on the same line.

*CI* runs each target for its count of runs under ASan on every pull
request and push (ci.yml's `fuzz-smoke`, `make fuzz-smoke`), about 30 s
each on its runner, and for 30 minutes each on Sundays (`fuzz.yml`), by
the clock and on until 10 million runs (`--min-runs`, below), from a seed
of each week's own (the run's number), to look where the smoke does not.
The repository is public, and so are a job's log and its artifacts for 90
days, while SECURITY.md asks a finding be reported privately. The smoke's
inputs are its commit's, which anyone makes again with `make fuzz-smoke`:
it says a panic's message and where it was raised, and ASan's report, and
keeps no input and no corpus. The weekly run's are its week's: it keeps no
input and no corpus, and says no message and no backtrace (`--private`;
ASan's report goes into a file of the runner's, `ASAN_OPTIONS=log_path`),
only the recipe and the commit, from which a maintainer makes the input
again on a machine of their own. The first version kept a finding's input
and backtrace as the job's artifact, and carried the weekly corpus from
week to week in the Actions cache: inputs no maintainer holds, which no
recipe could make again. And it gave the smoke 30 s, so its inputs were
its runner's. Each week starts from the repository's seeds instead, its
seed the run's number, so each week's mutations are its own. Not yet
fuzzed, after 1.0: a sealed archive's and a backup's frames (`seal.rs`),
an archive's segments, PostgreSQL's messages and `pgoutput`
(`fennec-wire`), a JWT and a JWKS (`access`), the sync's messages through
the native library and the browser module, and IndexedDB's chunks.

*Each target's runs are counted since its code last changed*, 10 million
and no finding open being the 1.0 plan's G5. Half an hour left eight
short on 13 December (run 49144170041): `image` 2 290 617 runs, `stream`
2 955 319, `http` 3 448 807, `json` 3 578 795, `fennecql` 3 729 618,
`sqlite` 4 189 927, `codec` 4 343 095, `bucket_xml` 7 833 538; the other
six made 13.1 to 40.7 million, and the three that came after it took 12.3
to 16.7 s for their smoke on CI (#889's merge group), as fast as `tz`,
which made 29.6 million. Adding a target's runs up across weeks while its
code stays the same costs no minutes, but the code each of the eight
reaches changed in every one of the seven weeks before (fennec-core's
sources in 3 to 28 merges a week, `git log --first-parent`): a week's runs
are all a target has. So each weekly run goes on past its half hour until
10 million (`--min-runs`: no run ends before its count, whatever the clock
says), a count rather than a time sized to a guess of the runner's speed.
Of the twenty on 24 December (run 51630367430) eleven took their half hour
and seven 43 (`bucket_xml`) to 137 minutes (`image`). `json` had made
9 720 747 runs when it was cancelled after 264 minutes, 624 a second, each
reading its text eleven times; `sync_stream` 2 831 578, 181 a second from
its first hour on, which is fifteen hours for 10 million where a hosted
job has six. A run of `json` reads its text eight times since, the round
trip taking a reader's answer rather than reading again (16 and 34% less
CPU over 60 000 runs of two seeds), and one of `sync_stream` cuts the
first 64 pieces of its stream and gives the rest whole
(`SYNC_STREAM_PIECES`; a seed's stream is 371 bytes at most, so a cut
later than byte 64 times the piece is all that is lost), 2.0 to 2.9 times
the runs a second from a grown corpus, both side by side on an M1 over
seven seeds. The next run (51670403293, 25 December) made every count:
`sync_stream` in 11 356 s, 881 a second, `json` in 8 688 s, 1 151 a
second, `sqlite` in 152 minutes, `stream` in 128, `image` in 120. Each job
has 350 minutes, a hosted job's six hours less ten, and a week is about
1 400 runner minutes where half an hour each was some 540 (fourteen jobs
took 31.4 to 32.2 minutes, 446 in all). `gh workflow run fuzz.yml -f
target=json` runs one target's job alone. `tools/fuzz_state.py` says each
target's count for a commit (RELEASING.md's 1.0 check 8): it reads every
completed run of `fuzz.yml` and every attempt of each (`filter=all`: by
default GitHub lists a run's last attempt alone, and a job run again would
hide what the one before found), keeps the jobs of runs whose commit is
that one or behind it and whose target's code there is that commit's, and
adds up the runs each said, a seed's once. A job that failed in its fuzz
step is open, at any code and however many runs came after, until a line
of `crates/fennec-fuzz/cleared.txt` at the commit names it: a finding at
earlier code, which nothing says the change since fixed -- the first
weekly run's `image` finding (run 43707916592, 15 November) was one: made
again at its commit, 7bfdc094, on an aarch64 Mac from the x86-64 runner's
recipe, it was an add overflowing where an open read a create record
naming collection `u32::MAX`, which the merge after it had fixed
(f2699712 in #670, `unmade_collection`, found by bisecting the input's
replay), and its line says so -- and
a failure saying no finding, a process killed past its memory (a leak
grows unreported, `detect_leaks=0`) or a runner lost, alike. A maintainer
makes a finding's input at the commit its run tested (`fennec-fuzz
reproduce` refuses another commit's seeds or mutator), replays it on the
one to be tagged (`fennec-fuzz replay`), reads a silent failure's log, and
names the job in the ledger, saying how. The first version read the last
12 runs and only listed a finding at earlier code: three months on it was
out of that window, its log GitHub's for 90 days, and a release could pass
with a finding nobody had made again; nor did a silent failure at the
commit's own code fail it, which runs three to six times longer make
likelier. A job that failed before its fuzzer ran (the toolchain's step)
counts nothing and is not open. A target's code is found, never listed by hand,
which a target calling another crate would leave stale: the items of
`targets.rs` its registry entry reaches, name by name with comments and
literals blanked, the crates their paths name and fennec-core, whose
prelude the file takes whole; each such crate's manifest, `build.rs` and
`src/`, and those of every workspace crate it depends on, optional ones
too; a file a `#[path]` module compiles; the workspace's manifest, whose
`[workspace.dependencies]` say the features each crate is built with, and
the fuzzer's profile; and the fuzzer's own sources --
its hash at a commit `git ls-tree`'s over those paths there. A name an
item shares with a local only takes more in, and a line at column 0 the
reading cannot place is refused, so it errs only toward more code. At
413a7c26 it tells six codes apart: fennec-core alone (`json`, `tz`,
`collate`), with fennec-ql (`fennecql`, `codec`, `image`, `tail`,
`times`), the server (`http`, `certificate`), the importer (`sqlite`), the
archive (`stream`, `bucket_records`, `bucket_names`) and the S3 client
(`bucket_answer`, `bucket_xml`, `bucket_credentials`), so a change to the
server leaves `image`'s count standing. Seeds, tests and docs are not
code, nor is the toolchain: a release's own run is on its commit. Read at run 49144170041's commit it gives that run's counts back;
at 413a7c26 every target is at 0, the code of each having changed on 14
December. `tools/test_fuzz_state.py` holds it, in CI's fmt job.

## Arithmetic

*Why.* A parser of untrusted bytes counts with what it read: a length, an
offset, a count of items. In a release build `+`, `-` and `*` on integers
wrap silently, so a length read off the wire or a file near `2^64` adds to
an offset and comes out small and valid-looking, and the read goes on over
the wrong bytes. Rust's cryptocurrency clients learned it as a bug class of
its own, and hold their parsers to clippy's `arithmetic_side_effects`.
Here the `fuzz` profile checks overflow (`overflow-checks = true`), so the
fuzzer finds an overflow its inputs reach, as it found `pos + len` in a
replay and `n * 4` in a vector's read ([fuzzing](#fuzzing)); the release
profile does not, so a release binary meets any other one silently.

*The rule.* The parsers of untrusted bytes hold their arithmetic to
`arithmetic_side_effects`: denied at a module's top where the module is a
parser (`codec.rs`, `schema.rs`, `json.rs`, `num.rs`, `times.rs`, fennec-http's
`http.rs` and `http/answer.rs`, fennec-ql's `lexer.rs`, a compact's reader
`store/in_turn.rs`, fennec-bucket's `answer.rs` and `xml.rs`),
on each reading function where the module mixes reading with other work
(the store's frame and image-index readers: `uvarint`, `index_entry`,
`adopt_in_turn`, `adopt_shares`, `adopt_index`, `frames_fit`, `payload`,
`replay_noting`, `replay_mapped`, `read_fields_in`, `read_vector_into`;
the engine's record readers, the named statements' and the history's
decoders, the graph record's reader, a sparse vector's text and the
collation chunks' reader, listed below). Each finding is resolved by what
is true of it, never by a blanket allow:

- *Bounded.* A sum of values held below a limit a check before it set:
  the plain operator, the check and the bound said beside it, under an
  `#[allow]` on that statement alone -- a `let`, a call, an `if` whose
  body only refuses, a block around an assignment, or a match arm whose
  guard is the bound; a function's only where the sum is its one
  (`Schema::width`). An allow over a loop or a function covered sums of
  other bounds and left the body unlinted: the review added `id + len as
  u64` in `replay_noting`'s loop, `n * 24 + *pos` in `Schema::decode` and
  `b.len() * 3 + 7` in `percent_decode`, and clippy passed. Held a
  statement at a time, a sum added in each of 21 of the functions those
  allows covered fails it. The attributes and blocks change no code: on
  x86_64 fennec-core's readers are main's instruction for instruction,
  but where a sum became checked (`replay_mapped`, its refusal moved) or
  a rewrite was taken (`adopt_index`, 8 fewer). Most are a place in a slice stepping past
  a byte the reader just found there, at most the slice's length, which
  `isize::MAX` bounds, or a level added under `MAX_DEPTH`.
  Helpers that read a byte and stepped past it, and added a level or
  refused it, read better and cost the browser module 533 bytes (`make
  size-report`: `skip_at` +147, `decode_index` +100, `type_at` +63): the
  code keeps its shapes and says the bound.
  Where a rewrite with no arithmetic reads as well and costs nothing, it is
  taken: a trailer's `content[at - 1]` is `content[..at].last()`, a hex
  digit `to_digit(16)`, an image index's last four bytes
  `split_last_chunk`.
- *Checked.* An operation hostile bytes can overflow becomes `checked_*`
  and the reader's own refusal (`Error::Corrupt` naming the place, or the
  HTTP status): never `saturating_*` or `wrapping_*` where a wrap would be
  wrong data. A saturating one stays only where saturation is the meaning:
  a judgment's budget of work (`judge_after`), which a file past `2^60`
  bytes would have wrapped to almost none, and an open's change counter,
  whose `u64::MAX` -- the sum's or past it -- is the refusal's own mark.
- *Wrapping by design.* A wrap that is the algorithm's is `wrapping_*`,
  said so: the zigzag's sign mask (`codec::unzigzag`), and a sparse
  vector's index steps (`TAG_SPARSE`), which the encoder takes with
  `wrapping_sub` so that entries out of order round-trip.

Each `checked_*` a hostile input reaches has a test that builds the input
by hand and asserts the refusal. An open whose change counter, read off the
image's head, and the writes after the image sum past `2^64` -- or to
`u64::MAX`, which leaves the next write no number -- is refused as damage
(`tests/damage.rs`,
`a_change_counter_leaving_no_number_is_refused_where_a_file_is_opened`):
before, the sum panicked in a debug build and in a release one wrapped,
the open going on from a counter of 0, below every change number the file
had given; at `u64::MAX` the next write's number wrapped. The sum is
saturated where the walk sets the counter and a counter at `u64::MAX`
refused as the walk ends: checked where it was set, the refusal's way out,
with the walk's tables still held, laid `load_from`'s loop out anew on
x86_64 -- 10 instructions a record, `file-open` +0.95% in CI's `perf
(instructions)`, where aarch64 had read -0.54% -- and as it is the loop is
main's but for its stack slots' order, three instructions more an open.
No write takes the counter there either: a block, a record written out of
one and a replica's applied record whose last change number would reach
`u64::MAX` are refused before the file holds any of it (`engine::numbered`;
`a_write_leaving_the_counter_no_number_is_refused`), the block put back.
Refused at the open alone, a file one write took to `u64::MAX` was refused
at its next open, and the write after it wrapped the counter. Its cost,
counted by the gate's program on aarch64: 6 instructions a block --
`core-put` +0.04%, `core-insert` +0.07%, `http-put` +0.04%, the other
writes +0.01 to +0.03% -- and `file-open` 3 instructions an open. A mapped
record's place and length are summed checked
(`store::tests::a_mapped_record_summing_past_2_64_is_outside_the_file`):
the engine frames a record inside the file before it hands it over, so no
file reaches it, but the sum panicked in a debug build and in a release one
came out as an end before the start. A chunked body's room under
`max_body` is a checked subtraction rather than one the loop's earlier
chunks bound. A land naming one spill twice is refused as its parts are
read (`engine::land_parts`), by a load and by a walk of the file's tail
(`engine::tests::a_land_naming_a_spill_twice_is_refused`): main opened a
file of a create and a spilled delete whose land named the spill twice at
change 3, two writes in it, and the tail's walk sent a replica the delete
twice in its block. The load's count of the tail's writes, which the
change counter is made of, was then held only to the land's names times
the spill's frames, which a file of tens of gigabytes takes past 2^64.
A land names its spills where the block wrote them, in turn
(`handover::land_record`), so one naming a spill at or before the one
named before it is no writer's: refused, each spill counts once, and the
count is at most the file's length. Named out of that order, main replayed
the spills in the land's: a land naming two puts of one row, `n = 1` then
`n = 2`, the other way round opened at change 3 with `n = 1`, the earlier
write over the later, and the tail's walk sent them to a replica in that
order (`a_land_naming_spills_out_of_their_order_is_refused`). Refused
where the land's parts are read, a function of its own, rather than
where a land takes its spills: taken out of the list there as it was
named (`swap_remove`), a spill laid `load_records`' loop out anew --
`load_from` 57 instructions longer on x86_64, its registers moved
throughout -- and the land's check costs `land_parts` 28 instructions
(x86_64) and 22 (aarch64), run once a land.

*The survey* (clippy 0.1.100, `cargo clippy --workspace --
-W clippy::arithmetic_side_effects`, libraries and binaries, each site
once), by the module each fuzz target drives:

| Module | Target | Findings | Held here |
|---|---|---:|---|
| fennec-http `http.rs` | `http` | 30 | 20 bounded (main's four `at + step` one now), 1 checked, 6 rewritten |
| `codec.rs` | `codec` | 27 | 26 bounded, 1 wrapping by design |
| `schema.rs` | `codec`, `image` | 28 | 28 bounded |
| `store.rs`, its readers | `image` | 52 of 212 | 48 bounded, 1 checked, 3 rewritten |
| `engine.rs`, its 40 readers | `image`, `tail` | 128 of 280 | 125 bounded (one by a refusal), 3 rewritten; the counter's 1 checked, 1 saturating |
| `store/in_turn.rs` | (a compact's) | 65 | 65 bounded |
| `times.rs` | `times` | 43 | 41 bounded, 1 checked, 1 rewritten |
| `json.rs` | `json` | 63 | 62 bounded, 1 rewritten (`numbers`' two `j + 1` one now) |
| `num.rs`, the numbers the JSON reader and the lexer find, and the floats every answer writes | `json`, `fennecql` | 136 | 131 bounded (`clinger`'s significant digits in a `usize`, its fraction held to 2^14 places; the writer's 36 by a float's widths), 5 rewritten; the digits' shift of the power 1 checked |
| `tz.rs`, the zone table's reader and the clock worked out from it | `tz` (the browser module's table, handed by the page) | 38 | 35 bounded, 3 checked (a rule's start, a transition, a change past an end of time) |
| `collate.rs`, the chunks' reader: `uvarint` and `Table`'s `impl`, `parse` and the lookups | `collate` (the browser module's chunks, handed by the page) | 16 of 25 | 14 bounded, 1 checked (a word's sum), 1 rewritten (the zigzag, `codec::unzigzag`) |
| fennec-http `replication.rs`, `node_stream.rs`, fennec-archive `node_archive.rs`, their readers | `stream` | 31 of 66 | 31 bounded |
| fennec-import `sqlite.rs` | `sqlite` | 110 | 102 bounded, 8 rewritten |
| fennec-wire `proto.rs`, `client.rs`'s readers | (PostgreSQL's messages, not fuzzed) | 34 of 40 | 23 bounded, 11 rewritten |
| fennec-ql `lexer.rs` | `fennecql` | 121 | 116 bounded, 5 rewritten (a test's `i + 1`, into 3 inlined helpers) |
| fennec-ql `parser.rs`, `join.rs` | `fennecql` | 123 + 13 (and 1 without `statements`) | 135 bounded (`past_params`' two `i + 1` one now), 1 checked, 1 rewritten |
| `vector.rs`, the graph record's reader | `image` | 32 of 210 (the 29 and `steps_into`'s, `steps_any`'s and `fill_in_turn`'s) | 30 bounded (one by a refusal), 2 rewritten |
| `engine/stored.rs`, its decoders | `image` | 4 of 11 (and 1 without `statements`) | 4 bounded (5) |
| `history.rs`, `History::parse` and `continues` | `image` | 3 | 3 bounded |
| `sparse.rs`'s `parse` | (a sparse vector given as text) | 9 of 43 (and `uint`'s) | 9 bounded |
| fennec-tls `end_point.rs` | `certificate` | 0 | -- |

804 in all, past the 300 one pull request was to take: the first held the
file format's value and schema readers, the store's frame and image-index
readers and the HTTP framing (137 sites), and the change counter's sum.

The second held 200 more, every one bounded by what the readers check
before they add: the engine's record readers -- the walk (`record_at`,
`whole_record`, `framed_at`, `Rec::framed`, `records_from`), the judgment
of damage (`head_at`, `whole_head`, `judge_after` and `Judging`'s sums,
`torn_mark`), the survey of a mapped file and a read one (`survey`,
`surveyed`, `Window::bytes`, `reader_survey`), the open (`load_records`,
`load_schema`, `load_block`, `load_data`, `Database::restore_graph`), the tail's
walk (`tail_step`, `tail_read`, `writes_in`, `writes_of`, `frames_in`,
`landed_block`, `ChangeWalk`), a replica's apply (`apply_records`,
`land_applied`, `apply_schema`, `apply_frames`), the archive's and the
follower's (`check_records`, `check_reader`, `claimed_into`,
`checked_claim`, `plain_image`, `Rec::claimed_at`), each denied on its
function or its `impl`, readers with no finding among them (`each_inner`,
`land_parts`, `tail_find`, `tail_walk`, `plain_records`, `zero_tail`,
`Walk`, `changes_in`, `repoint_at`); the named statements' and schedules' decoders
(`stored::decode`, `decode_mark`, `Timing::decode` in both builds), the
history's (`History::parse`, `continues`); and `store/in_turn.rs`, denied
at its top. Most are a place past a byte just read or a length held to
what is left (`frames_in`, `framed_at`), a claim's width of 1 to 4 bytes
and the sum's 4 (`record_at`'s trailer), a head that fits ending past its
claim and sum (`Judging::sum`, `claim`, `whole_head`), a count of records
or writes each a byte of the bytes at least (`check_records`,
`writes_in`, `survey`), or, in a compact's reader, a `u32` place and a
`u32` length summed in a 64-bit build (`Region::frame`) and at most 256
buckets of 16 MiB or one record (`through_scratch`'s scratch file, below
2^41). One was bounded only by a refusal: a load's count of the tail's
writes (`load_records`' `seq_seen`, the change counter's part) held to the
file's bytes needs each spill counted once, and a land naming one spill
twice -- which no writer makes, each spill named by the block that wrote
it -- was replayed and counted once for each name (above). Rewritten, with
no sum left: the zeros a judgment's bytes end in, taken off by a slice's
pattern (`judge_after`: `while let [rest @ .., 0]`), and a test's reader
slicing `[at..][..n]` (`reader_survey`). Every other site keeps main's
expression under its allow, and the code is main's: fennec-core's release
assembly (`cargo rustc --release --lib --features statements -- --emit
asm`, both trees, registers, stack slots and labels blanked) differs in
no function on x86_64 or aarch64 but `land_parts` (the land's check),
`judge_after` on aarch64 (2 instructions more a judgment, before its
loop), `Window::bytes` on x86_64 (two instructions in another order) and
`reader_survey`'s closure (10 and 11 fewer). Four shapes that read the
same moved the code and were taken back: a sum named once by a `let` and
used twice (`Region::frame`'s `at + p`, which grew `compact_live` by 12
instructions on x86_64, and `Judging::sum`'s, `sum_to`'s and
`claimed_into`'s), a fixed-width slice as `[at..][..8]` (`plain_image`, 7
more), a slot taken before its push (`load_data`, 26 fewer, its layout
moved), and a `checked_sub` stepping back over the zeros (`judge_after`,
19 more on x86_64: a bounds check its loop had not needed). A sum in an
`if`'s condition whose body does more than refuse is a `let` in a block
of the condition, so that it is still asked only where the test before it
passed (`Window::bytes`); as a `let` before the `if`, it moved 2
instructions on aarch64.

Left for the next one: `num.rs` and FennecQL's parser (`parser.rs`,
`join.rs`), both held since (below). Not a finding of this lint,
and left with them: a cast that truncates (`as usize` of a `u64` length on
wasm32, clippy's `cast_possible_truncation`), and a varint's tenth byte,
whose bits past the 64th were dropped rather than refused -- an encoding no
writer makes, which read as a value a shorter one also writes. Both held
since, with `num.rs`'s writer and the lexer's kept lists (*The last
leftovers*, below).

The JSON reader and FennecQL's lexer took their deny after it (184 sites),
each at its module's top: `json.rs` writes JSON too, and its writer's
eleven sums -- a reserve, a digit's place, a level's count -- are as
plainly bounded, so the module is held whole, a reading function added
later with it. Every sum is bounded and none checked, as no text reaches
past its own length: a place stepping past what a test found there -- a
byte, a character, a word `expect_word` matched, the three bytes of a
`<->` -- a byte past the text's end at most (`skip_value` past a final
backslash, `member_at` past a `:` it does not look at), a level under
`MAX_JSON_DEPTH`, or a count of what the text holds: the lexer's
characters, braces and lists, a kept list's numbers, the shell gate's
brackets, which the shell feeds what its buffer holds, making the gate
anew with it (`Reader::keep`). A sum in the test of an `if` or a `while`
whose body sums on -- `lex_with`'s `i + 1` in a comment's, an escape's, a
string run's, a number's and its fraction's -- is taken into a helper
holding it alone, inlined always (`byte_after`, `after_is`,
`digit_after`): moved into a `let` instead, the same expression, the tests
laid `tokenize`'s loop out anew on x86_64, its registers reassigned in the
four functions holding it (-11 to +1 instructions each), and as closures,
which the browser module kept out of line, they were 103 bytes of it. As
it is, fennec-core and fennec-ql are main's instruction for instruction on
x86_64 and aarch64 (each crate's release assembly built with this tree's
file and with main's: fennec-core's 2 959 and 2 967 functions alike,
fennec-ql's 411), and the browser module is 22 bytes more, in the
fraction's and the escape's tests (`cargo build -p fennec-wasm --profile
wasm`, 877 962 against 877 940 bytes). Both are held by a test reading
every cut of texts that reach every arm, head and tail, through every
reader -- in a test build, whose overflow checks panic at a sum past its
bound
(`json::tests::a_text_cut_anywhere_is_read_or_refused_by_every_reader`,
`lexer::tests::a_text_cut_anywhere_is_lexed_or_refused_every_way`). They
fail where `skip_value`'s arm ending a value at a close at depth 0 is
dropped (`[7, [0.5]]` read again at 0 and 2: `attempt to subtract with
overflow`), where a name's dot reads on with no byte after it (`a.` at the
text's end) or `byte_after` takes a last backslash for an escape (an index
out of bounds), and where a kept list's slot counts one number more (a
slice past `nums`); main's code passes them, as nothing here was reached.
FennecQL's corpus reads alike (`make fennecql-corpus`: 13 833 texts, 41
499 readings against main, 8 845 frozen at v0.2.0). What the two hand on
was not held then, and the survey had no row for it until this one's review:
the numbers they find are read by `num.rs` (`clinger`, `parse_i64`,
`read_f64`, `hides_rounding`, the general path's `convert` and `exact`
under them: 100 of its 136 sites, the other 36 its writer's), the lexer's
tokens by fennec-ql's `parser.rs` and `join.rs`. One of those sums wrapped
on a text. Natively, `clinger` counts a number's fraction digits down in an
`i32` (`e10`) and its significant digits in a `u32` (`sig`), a digit at a
time, and sends a number of more than 19 digits to the general path only
after the loop: `[0.`, 2^32 + 4 zeros and `1]` reads as `[1e-5]` in a
release build, where the general path refuses it as below a float's range,
and a test build panics from 2^31 + 1 fraction digits; `sig` wraps past
2^32 significant digits the same way. `fennec-server` does not reach it,
a body held to 64 MiB and an image's import to 1 GiB; the router reaches
it only from its admin's ask, past a `--max-body` raised to 4 GiB, and a
caller of the native library or the crate with a text that long. It was
held with `num.rs`'s deny, where its cost on the path every vector's
numbers take was measured (below). Not a finding of this lint, and left
then: a list kept as written (`lexer::Kept`) counts its numbers in its
slot's low 32 bits and its place among the lists in the high 32, so a list
keeping 2^32 numbers, or the 2^32nd list -- a text of 8 GiB or more --
would carry into the other half; a text past 8 GiB is refused since (*The
last leftovers*, below).

The numbers the two hand on took theirs next, with the zone table's
reader (138 sites). `num.rs` writes every float the server sends as well,
and denies the lint on each reading function or `impl` (`parse_i64`,
`parse_f64`, `read_f64`, `read`, `convert`, `divided`, `div128`, `near`,
`rounded`, `exact`, `Big`, `assemble`, `pow5_bits`, `fix`, `pow5`,
`inv_pow5`, `clinger`, `hides_rounding`), its writer's 36 sums left then
(held since, *The last leftovers*, below): 95
bounded -- a place past a digit just found, a mantissa of 19 digits at
most, a power within the tables', a bit count of a 64- or 128-bit word, a
remainder under 2^32 -- and 5 rewritten. `clinger`'s counts no longer
wrap. Its significant digits are counted in a `usize`, which no text's
length passes, and a fraction's digits are the places it ends past its
start, held to 2^14 (`FRACTION`): past 1 024 of them no exponent of three
digits brings a number back to a power the fast path takes, so a longer
fraction is the general path's, which reads it exactly -- `[0.`, 2^32 + 4
zeros and `1]` refused as below a float's range where main read `[1e-5]`.
A test build holds the power in an `i16` (`Power`), whose width a fraction
of 2^16 + 5 digits reaches as one of 2^32 + 5 reached main's `i32`:
without the test of `FRACTION`, `0.`, 65 540 zeros and `1` reads as
`1e-5` (`a_fraction_past_the_power_s_width_is_read_by_the_general_path`),
and counted down a digit at a time, as main counted it, the test build
panics at the 32 769th. Counted in a `u16`, the significant digits panic
at the 65 536th of
`a_number_of_2_16_significant_digits_is_read_by_the_general_path`, and
counted wrapping they read as the number its low digits make; main's
`u32` passes it, its 2^32 digits no unit test's to hold. The general path
counts the digits' shift of the power from 0 and adds the exponent once,
checked (`a_power_past_an_i64_is_a_number_past_the_range`): counted on
from the exponent, an `i64` was passed only by a text of 2^62 digits,
which `isize::MAX` does not rule out, and main's test build panicked at
the count's step, `lead`'s sum and `-e10`. Rewritten, with no sum: `lead`
compared with the digits' bounds rather than summed, `-e10` tested in
place (`DIVIDED..0`), and `exact` handed the power past the number's first
digit, which `convert` has bounded, rather than the exponent less the
fraction's length and the digits dropped past 800, which no type bounds.

Its cost was the question: every component of a vector written as JSON or
as a literal comes through `clinger`. Built for release with main's two
files and with these (`cargo rustc -p fennec-core --release --lib
--target <t> -- --emit asm`, and fennec-ql's, labels, registers, stack
slots and symbols' hashes blanked), fennec-core differs on x86_64 and
aarch64 in five functions of the numbers and fennec-ql in two, each where
`clinger` or `convert` is inlined, and every other function of both is
main's but `tz.rs`'s (below). A fraction's digit is an instruction
cheaper, its power's decrement gone (the loop of 18 instructions on
x86_64 and 13 on aarch64 is 17 and 12), and a number with a fraction
takes its places in about one more: on x86_64 a vector's component of 8
fraction digits is 7 fewer. `json::numbers`, the vector's reader, is 7
and 4 instructions shorter, `parse_exact_at` 9 and 4, the lexer's
`numbers_at` 5 and 2, `read` 10 and 14 (the general path, its checked add
an `add` and a `jo` a number on x86_64), `parse_exact` 1 longer and 2
shorter, `exact`, cold, 4 longer and 4 shorter, `divided` laid out anew.
No microbenchmark of the reader's own was there: a scratch program reading
a vector of 1 536 floats as JSON (`json::parse`) and as a statement's
literal (`lexer::tokenize_vectors`), 400 reads a round, the median of 15
rounds, 20 runs a side alternating (aarch64, the load about 2), read it as
`f32`s write it, 9 digits, in 23 608 ns against 23 412 (+0.8%) and 26 304
against 26 208 (+0.4%), and as JavaScript writes `f64`s, 17 digits, in
51 111 against 51 914 (-1.5%) and 56 813 against 57 041 (-0.4%). Those
are a build's layout as much as its code: two builds of this `num.rs`
whose `tz.rs` differed in `YEARS` alone read the `f32`s 0.3% faster than
main's and 1.0% slower.

`tz.rs` denies the lint at its top: natively its table is built in, but
the browser module is handed it by the page (`add_chunk`), and the zone's
clock is worked out from what it read. 35 bounded -- the header's places,
counts of a byte each laid end to end, a name's place past what `at`
found, a month's days, a time's year -- and 3 checked. A rule's start and
each transition, seconds a varint holds times 1 000 on from the header's
`kept`, are checked: past an `i64` the entry is no zone, as one whose
bytes run past the table is (`a_zone_whose_times_pass_an_i64_is_no_zone`),
where main's test build panicked and its release build wrapped them -- a
rule 2^62 seconds on from 1970 read as from 1970, the second of two
transitions 9e15 seconds apart as 14 million years before 1970 -- and read
the zone's times by them. The names' count is read before the place past it, which on wasm32
wrapped for a names offset two short of `u32::MAX` before the count's read
refused it. And a rule's change for a year at an end of time is past an
`i64` of milliseconds -- the last change of 292 278 994 is after
`i64::MAX` -- where main's test build panicked at the instant's sum for
every time within a year of either end; its release build wrapped the
change to near the other end, where it read as past every time too, so
its answers were these (main's code under this tree's tests, built for
release, fails `a_zone_whose_times_pass_an_i64_is_no_zone` alone). The
instant is `PAST` there,
`i64::MIN`, the mark of no change `Rules::rule_changes` keeps, which no
change is, each a whole second, and `Rule::offset_at` reads it as either
end's: the year's other change decides alone
(`a_rule_s_changes_past_an_end_of_time_are_past_every_time`, a northern
and a southern rule at both ends, Berlin's and Sydney's at the last). A
year within 2^28 of year 0 sums in an `i64` as main did, a `const`
assertion holding its days to the sum's bound, and past it `far` sums in
an `i128`, exactly: checked a step at a time, a change whose day's
midnight is past an end but whose time brings it back was `PAST`
(`an_instant_is_past_an_end_exactly_where_an_i64_ends`). The first shape
was an `Option` worked out in an `i128` for every year, and made Berlin's
offset at a time in no order, a piece worked out for nearly each, 6.8%
dearer (231.9 ns against 217.1, aarch64): the product and the `i128`'s
test after the loop where main folded the product into it, about 5%, and a test
and a branch wherever a change is read (`rule_changes` 23 instructions
longer on both, `Zone::piece` 15 and 14). As it is, `When::instant` alone
differs on the clock's path, 11 and 3 instructions longer for the year's
test (`far` 25 and 18 more, cold), and the offset takes 218.1 ns against
217.0 (+0.5%), within the 1% a layout moves. A transition's seconds are
held to a thousandth of an `i64` by a guard and the add checked: a
`checked_mul` was a 128-bit product in the browser module, 38 bytes more.
The browser module (`cargo build -p fennec-wasm --target
wasm32-unknown-unknown --profile wasm`, as `make wasm`) is 878 259 bytes
against main's 878 103, `gzip -9` +48 and `brotli -q 11` +111: `far` 129
bytes, `zone_of` 56 and `When::instant` 38 more, `read` 59 and `exact` 18
fewer (`clinger` is native alone). Its fuzz target, `tz`, came after
([fuzzing](#fuzzing)): its seeds reach the three checked sums, a rule's
start 2^62 seconds on, a transition 2^63 - 1 seconds on and the times kept
from near `i64::MAX`, each read as no zone, and every run asks both ends of
an `i64`, where a rule's change is `PAST`. Eleven minutes of it under ASan
on the Makefile's `FUZZ_NIGHTLY` (`fennec-fuzz run tz --seconds 660`, on a
Mac beside builds and tests, at a load of 6 to 18: 3 342 283 runs, 352
inputs kept, 1 760 edges) found nothing. Its way in, `tz::asked`, is built for the fuzzer
alone, behind fennec-core's `fuzz` feature: compiled beside `zone_of` and
`bucket` it was a second caller of `Table::find` and
`Zone::first_at_or_after`, which they inline as their one caller's, and
the compiler made each a call, natively and in the browser module (168
bytes); pinned inline, `Table::zone`, then `Table::rule`, moved out in
turn. A package's build takes only its own features, and fennec-fuzz
alone names it: built without it, fennec-core's release assembly is,
function for function, what it was before `asked` (aarch64 and x86_64),
and the browser module's every function its size.

The graph record's reader, the times file and a sparse vector's text took
their deny in a pull request of their own (84 sites). In `vector.rs` each
reading function or its `impl` is denied (`graph_varint`, `Read`,
`upper_lists`, `Cursor`, the links' step sums `steps_into` and
`steps_any`, `restore_graph`, `build_restored`, `fill_restored` and the
browser's `fill_in_turn`): 30 bounded -- a place past a byte just read, a
node under the record's count, which a quarter of the body holds and
natively `MAX_NODES`, a link's steps of 4 bytes at most summed fewer than
2^32 times -- and 2 rewritten, a place past a slice taken by a checked end
set to that end (`Cursor::take`, a bit index's centres). Two change what
runs. The walk finding where each share of level 0's lists starts
(`lists_in_shares`) summed the lists' lengths, a width byte's worth of
steps each, with nothing holding the place to the record, a list of one
link read with no test at all: a share starting past the record is refused
there now, so a share's 2 048 lists end under 2^25 past it, in a `usize`
of 32 bits too. Main refused the same record later, as the share took its
lists; a list ending past the record refused at once was two instructions
a node, the share's test is two a share (a cut inside level 0's lists in
`a_flat_graph_record_restores_as_the_varint_one_did`, refused by both). And
a restored arena's share of `FILL_SHARE * dim` slots passes a 32-bit
`usize` from 2^22 dimensions on (armv7, the Android library): a
`vector<4194304>` field's graph made it 0, other dimensions past 2^22 a
share of the wrong length, and the open panicked (`chunks_mut` of 0, a node
past the count) or built the graph again (more shares than the fill
counted). A share is now `FILL_SHARE` nodes or the count, whichever is
fewer, so its slots are at most the arena's checked length, and a 64-bit
build's chunks are main's; no 64-bit test reaches the 32-bit sum. A graph
of no node, whose share that would make 0, is filled in turn, over nothing
(`fill_restored`'s guard asks for an arena of a slot rather than a
dimension), where main's shares filled none: both an empty arena. Left
beside it then, not this lint's, and taken since: the arena's
`reserve_exact` of count times `dim` floats, which on a 32-bit build
panicked past `isize::MAX` bytes before a vector was read, and
`reserve` in turn, a code arena's, its product unchecked. Natively both
are asked of the allocator now, `try_reserve_exact` and `try_reserve`
(`Arena::try_reserve`, its products checked), and an arena none gives is
a graph built again, as every record the restore cannot take is; the
browser module's `bit` codes were left as they were then, and are asked
of it too since (`bit_words`, [hnsw.md](hnsw.md#restored-arena)). Left beside them, and taken
after: level 0's lists, a `vec![0; count * m0]` sized by the record's own
`m` before its spec is held to the field's, which may declare `MAX_M`
itself, so a record of 32 KiB at it asked past a 32-bit build's
`isize::MAX` bytes and one of a megabyte 68 GB of any. They are asked
through `zeroed` now, the same zeroed allocation with its refusal
answered, on every target, the browser module's too, and refused they are
a graph built again. `times.rs` takes the deny at its top, its writer counting
with the head the reader took: 41 bounded -- a slot's place by the length
a head was held to (`Head::size`), a slot's words 8 to 48 past it, the
last write noted below the one a note is given (`Writer::note`'s return
before its sum) -- 1 rewritten, the fuzzer's word by `first_chunk`, and 1 checked: the ring a
writer is opened with, refused (`InvalidInput`) at no slot or more than a
`usize` counts the bytes of, before anything is made
(`times::tests::a_ring_of_no_slot_or_past_a_usize_is_refused`). With
main's writer no slot panicked in either build, the first entry's place
divided by zero; past a `usize` a debug build panicked at the size's sum,
and a release one wrapped it: at `u64::MAX` short of the head, whose read
failed the mapping's assert, and at `usize::MAX / 56` to 4 080 bytes, the
writer going on under a head no reader takes, every time it noted lost to
the replicas and `/_changes`. `sparse::parse` and its number reader
`uint` are denied on their functions, 9 bounded: the
reader's place at most the text's length and 3 -- a step past a byte that
may be missing is taken three times at most before a token brings it back
-- an index's minus one under its arm's guard, a number of 19 digits at
most. Built for release with main's three files and with these, after
#818 (`cargo rustc -p fennec-core --release --lib --target <t> -- --emit
asm`, labels, constants' numbers, registers and stack slots blanked),
fennec-core differs on x86_64 and aarch64 in `Read::lists` (the share's
test, its blocks laid out anew: +14 and +6 instructions, a node's path as
long as main's), the share's closure (-9, -8), `build_restored` (the
fill's share inlined: -26, -24), `Writer::opened` (the ring's test: +7,
-1), `Map::new` out of line on both (38 instructions, a call once a writer
opens, where main inlined it into `Writer::opened`; `Times::read` keeps it
inlined), `kept` as `Writer::opened` instantiates it (the same
instructions, one moved), `Writer::note` on x86_64 alone (+4, in the one
note in 64 that stores the hint, laid out anew), `Cursor::links` on
aarch64 in its registers alone, and the fuzzer's own entries
(`read_bytes`, `settled`'s walk, `resum`, `renamed`); everything else is
main's. Four shapes that read the same moved code and were taken back: a
tombstone's place set to its checked end (`Read::varint`, +12 on x86_64),
the mapping's guard checked (`Map::word`, 3 more a load inlined into every
slot's read, `read_slot` +58), a head's words as `[at..][..8]`
(`Head::read`, its closure no longer inlined) and an entry's bytes by
`as_chunks_mut` (`Entry::bytes`). The browser module (`cargo build -p
fennec-wasm --target wasm32-unknown-unknown --profile wasm`, as `make wasm`)
is main's 878 103 bytes, its code section byte for byte; 137 bytes of its
data differ, the panics' line numbers, `gzip -9` +4 and `brotli -q 11`
-174 (before #818, against 877 940 bytes: +1 and +371, comment lines alone
moving them as much).

The stream's readers, the SQLite reader and the PostgreSQL client's took
theirs next (175 sites). `sqlite.rs` and the wire's framing
(`proto.rs`) are parsers whole, the SQLite reader's `CREATE TABLE` text
and defaults with its pages and records, and deny it at their top;
fennec-http's `replication.rs`, fennec-archive's `node_archive.rs` and the wire's
`client.rs` mix reading with a feed, a session or a connection, and deny
it on each reading function or `impl`: a primary's and a node's messages
(`read_head`, `kind_head`, `kind_body`, `read_kind`, `grown`, `decode`,
`Receiver::receive`, `past_head`, `taken_of`, `passed_over`, `arrived`,
`loaded`, `read_answer`, `read_each`, `peer_words_within`), a follower's
session and the lag its primary's stamps set (`Follower::session`,
`Lag`), the feed's answers to a reader's place and the times a `W`
carries (`serves`, `next`, `changes_after`, `file_tail`, `sent_times`),
a PostgreSQL server's words (`peer_text`, `field`, `server_error`,
`be_count`, `be_i32`, `row_description`, `data_row`, `Scram::last`,
`ServerFinal::verify`, `scram_iterations`, `mechanisms`, `query`,
`parse_lsn`, `WalStream::next`, `wal_message`, `CopyOut::next_line_until`,
`watched`) and a connection string's escapes (`decode`). Every sum is
bounded and none checked: no input reaches past what a test before it
found -- a place past the bytes a varint, a value's length or a quote
took, a page's header of 100 bytes at most and a usable part of 480 at
least (`local_len`), a `u16`'s count of columns, a ring's place below its
last change, which no write leaves at `u64::MAX` (`engine::numbered`),
two `u64` stamps apart in an `i128`, or a tally of messages or bytes read
off a stream, 2^64 of which never come. A record's value is a place and a
length below 2^62 summed, below 2^64 in the 64-bit builds the import ships
in, where the serial type's `as usize` keeps every bit.

19 sums are rewritten with none, each taking less code than the sum on
x86_64: a slice's first chunk where `[at..at + n]` was in the wire
(`be_count`, `be_i32`, a `RowDescription`'s 18 bytes, `wal_message`), a
`DataRow`'s cell as the bytes from its place on, a percent escape's digits
as the bytes after the `%`, windows of two tokens for `WITHOUT ROWID`, a
`starts_with` for a comment's opening and a doubled quote, the bytes after
a place for a digit after `_` and a cast's type, and a page's usable part
named once (`Pager::open`). Others that read as well were taken back, as
they moved the code: `[at..]`'s first chunk for the stream's `u64_at`, 2
instructions more a call and in `decode`; for the SQLite page's `be16`
and `be32`, a cell's payload and an overflow page's part (`Walk::next`
laid out anew, the chain no longer inlined into it); for a record's
integer, float, text and blob (`record` 16 more, an integer one more
each); `[len_at..][..4]` for a message's length (`send_query` 13 more);
the times a node's `W` carries as `step_by(8)`, and in a `let`, which
moved `node_archive`'s `receive` 13 and then 5; and in the `CREATE TABLE`
text a slice pattern for a name's quotes, windows for `PRIMARY KEY`, the
tokens from a place on for a column's constraints, a `starts_with` for a
name's doubled quote and the bytes after a place in the tokens
(`Table::new` 54 more, `tokens` 40). As it is, fennec-http is main's instruction for
instruction on x86_64 (`cargo rustc --release --lib --target
x86_64-apple-darwin -- --emit asm`, both trees, labels and symbols'
hashes blanked: 3 068 functions alike), fennec-import differs in
`Pager::open`'s order alone and in five functions of the text's reading,
each fewer (`without_rowid` 9, `strip_comments` 5, `tokens` 5, `cast` 3,
`number` 2), and fennec-wire in `query` (11 fewer) and the escapes'
`decode` (7). On aarch64 fennec-import differs in the same six, `tokens`
15 more, `strip_comments` 3, `cast` and `Pager::open` 1, `number` 8 fewer
and `without_rowid` 2: a table's `CREATE TABLE` text is read once, as its
reader opens. An allow holds one statement but in two shapes, each over
sums of one bound: `node_archive`'s `W` arm, whose one sum is its times'
places, held to the body by the `checked_mul` and `checked_add` before it
(taken into a `let`, it moved `receive`'s stack slots), and
`constraints`' three `if`s, whose bodies set a field from a token past
`k` under the condition's bound, `k` below the tokens' count. A blob's
arm in `tokens` was a third, its allow taken for its guard's `i + 1`, and
covered five sums of other bounds: a sum the review added in the arm
passed clippy. The guard's sum is `after_is`'s now, a helper holding it
alone, inlined always as the lexer's are, and each sum in the arm is held
where it is; `b[i..].get(1)`, with no sum, read as well and grew `tokens`
by 19 instructions on x86_64 and 18 on aarch64. Each refusal is the
sum's:
`a_value_past_its_record_is_refused` (a text of (2^63 - 13) / 2 bytes, a
float and an integer cut short) and
`a_cell_or_a_column_past_the_body_is_an_error` (a `DataRow`'s cell of
`i32::MAX` bytes with 3 of them, a column 17 bytes short) hold it, and
each panics where the place is sliced unchecked. Left in those modules,
no reader's: the feed's ring as a write pushes to it (`Feed::push`,
`note`), a sender's messages and pace, the backoffs, deadlines and
counters of a loop, a startup packet's length and a clock's microseconds
-- 35 sites in fennec-http, 6 in the wire.

FennecQL's parser took its deny after them (137 sites: 123 in
`parser.rs` and 1 more without `statements`, 13 in `join.rs`), each
module at its top: `parser.rs` is a parser whole, its tests' module
allowing it as the lexer's does, and `join.rs` lays out a statement's
`from` as the parser read it, every function of it reading that tree.
135 are bounded, none by a check added: a place among the tokens a few on
from one a `get` or a `peek` found -- the last token is `Eof`, which
`skip` never steps past -- or back over a token just stepped past; a
level of the tree under `MAX_EXPR_DEPTH`, each step down tested before it
is taken (`deepen`, `parenthesized`, `sink`, `stand`, a run of `-`s,
`filter`'s `case`), a `lookup` chain under `MAX_LOOKUP_DEPTH`, a subquery
under `MAX_SUBQUERY_DEPTH`; a table's place below their count, which a
join holds to 9; or a count of what the text holds: brackets, `-`s, a
table's keys, vectors. Two of those counts held to no bound in main:
a listing (`parse_one_listing`, a `put`'s documents handed on as written)
counted its vectors and those a document gave in a `u32` each, and 2^32
vectors no document gave -- a text of 16 GiB -- wrapped them equal, the
listing taken for whole and each document handed another's numbers as
written; it counts the vectors no document gave in one `usize` now, as
the tokens are counted
(`parser::tests::a_listing_counts_its_vectors_past_2_32`). 1 is checked:
a `>` where a value stands was read for PostgreSQL's `->>` by the token
before it, and a query string's list begins with one at place 0 --
`?select=>` or `?group=>`, two bytes -- where main panicked, a debug
build at the subtraction and a release one indexing `usize::MAX`, the
request's thread ended. The token before is `checked_sub`'s, none at
place 0, and the `>` refused as no value
(`a_gt_where_a_list_begins_is_no_value`); the `fennecql` target reads
every text as the three lists now, which the fuzzer reached only through
the `http` target's query strings. 1 is rewritten: `regex_like`'s last
byte, `b.last()` matched by its pattern.

Each sum keeps main's expression under its own statement's allow. A read
a token ahead in an `if`'s condition whose body reads on is a `let` in a
block of the condition, after the test before it (`create index`'s
`to_tsvector`, `count(distinct`, `filter (where`, `in (get`, a filter's
table in `relate`), and `put`'s loop's `match` holds one allow over its
scrutinee's `self.i + 1` and an arm's `self.i += 1`, each a place past a
token found there. Taken back as they moved the code: a helper holding
the read a token ahead, inlined always, as the lexer's are (`after`),
which laid out anew the functions reading through it whatever its shape
(`select_list` 12 instructions more on x86_64 and 33 on aarch64); the
listing's counts as two `usize`s, which grew `Parser` by 8 bytes and moved
every field after them; `pairs`' count taken off as a subtraction of the
bool (3 instructions more on x86_64); `relate`'s test as a `let` before
the `if` (aarch64's `relate` laid out anew, 2 instructions fewer but a
value its loop held in a register reloaded from the stack after its
calls, and 4 bytes off it in the browser module); and two comparisons of an `Option`, the token
before a `>` and `regex_like`'s last byte, which the browser module made
through `PartialEq` out of line (`eq` 46 bytes, `primary` 34 more,
`compared` 12). As it is, fennec-ql's release assembly (`cargo rustc -p
fennec-ql --release --lib --target <t> -- --emit asm`, this tree's and
main's, labels, local symbols and symbols' hashes blanked, a closure's
index in its name renamed) is main's in 402 of 411 functions on
x86_64-apple-darwin and aarch64-apple-darwin, and the other 9 take fewer
instructions or as many: `past_params` 6 and 5 fewer (its `$n` summed
once), `primary` 1 fewer on both (the token before a `>` by its pattern),
`pairs` 1 fewer on both, `parse_one_listing` the same and 1 fewer (its
test of one count against 0), and `parse`, `reading`,
`parse_select_list`, `parse_group_list` and `parse_facet_list` the same
instructions, a `Noting`'s fields stored in another order: 87
516 to 87 508 instructions on x86_64, 77 478 to 77 470 on aarch64. The
browser module (`cargo build -p fennec-wasm --target
wasm32-unknown-unknown --profile wasm`) is 878 103 to 878 071 bytes, its
code section main's size -- `primary` 2 bytes more, the place before
checked, and `get` 2 fewer -- and its data 32 bytes fewer, the two
panics' places gone; `gzip -9` +18, `brotli -q 11` +149. It is held by a
test reading every text of the corpus's `kinds.txt` and eight that reach
arms it holds few of, cut at every character, head and tail, through
every reader -- `parse`, `parse_exact`, a listing, a query string's three
lists, the shell's `reading` -- in a test build, whose overflow checks
panic at a sum past its bound
(`parser::tests::a_text_cut_anywhere_is_read_or_refused_by_every_reader`):
it fails where `skip` steps past `Eof` (an index out of bounds), where
`key_operand` gives back a level it did not take (`attempt to subtract
with overflow`) and where the token before a `>` is read at place 0.
FennecQL's corpus reads alike (`make fennecql-corpus`: 13 851 texts, 41
553 readings against main; 8 845 frozen at v0.2.0, 26 535 readings).

*The last leftovers.* The four the paragraphs above left took one pull
request after them, each held the way the readers were.

`num.rs`'s writer, which writes every float an answer holds, took its 36
sums' allows a statement at a time, each bound said beside its sum: a
float's own widths (52 and 11 bits, 23 and 8), its binary exponent from
-1 076 to 969, `q` from 0 to 290 and 751 and `i` from 1 to 325 (the
multipliers' tables), `j` from 118 to 125, `vr` and `vp` under 2^62 (`mv`,
under 2^55, scaled by at most 100), a `u64`'s 20 digits, 19 removed at
most. Every exponent's range was worked out for both widths with the
extreme mantissas (a script mirroring `shortest` in exact integers). None
needed a check, so the module denies the lint at its top, the readers'
sixteen function-level denies folded into it, and the code is the base's:
fennec-core's release assembly (`cargo rustc -p fennec-core --release
--lib --features statements --target <t> -- --emit asm`, both trees,
labels, symbols' hashes and anonymous constants' names blanked, registers
and stack slots kept) differs in no function on aarch64-apple-darwin or
x86_64-apple-darwin, `float_into`, which holds `shortest` and the rest
inlined, 906 and 962 instructions on each. The small product's test, an
`if` whose body sums on, is a `let` in a block of its condition, as
`Window::bytes`'s; `shortest`'s and `mul_shift`'s results a `let` returned.
A sum added in `float_into` or `shortest` fails clippy.

A varint's tenth byte above 1 is refused by every reader of outside bytes,
as each refuses a varint past 64 bits: `codec::get_uvarint` (`varint
overflow`), and through it the image index's `store::uvarint`, the graph
record's `graph_varint` past its three bytes, every value, schema, record,
history and named statement's reader and fennec-archive's archive;
`engine::head_at`, a judgment's look at a head (no head), and
`engine::check_reader`, the stream's (`fennec verify`, a replica's copied
image: a bad length); and the collation chunks' reader, which the page
hands the browser module (no chunk), its varint a function of its own.
`tz.rs`'s reads nine bytes at most already, its numbers under 2^63, and
SQLite's varint is nine bytes by its format, the ninth all eight bits.
`case.rs`'s table, built in, and the text index's words, which the index
wrote, are no outside bytes. Each reader's test reads `u64::MAX`, whose
tenth byte is 1, and refuses a tenth byte of 2 (`tz.rs`'s: `i64::MAX` in
nine bytes, and a tenth refused): `a_varint_s_tenth_byte_holds_its_64th_bit_alone`
(codec), `an_index_varint_s_tenth_byte_holds_its_64th_bit_alone`,
`a_graph_varint_s_tenth_byte_holds_its_64th_bit_alone`,
`a_length_s_tenth_byte_holds_its_64th_bit_alone` (`head_at` and
`check_reader`), `a_chunk_s_number_has_a_64th_bit_and_no_more`,
`a_table_s_number_is_nine_bytes_at_most`; each fails with its reader's test
taken back, `head_at`'s and `check_reader`'s each alone. A read refuses
what it took, no write makes anything new: the fuzz targets' 447 seeds, run
once each with every such refusal counted (a build counting them, not
kept), reach none, and the v0.2.0 files, `file_bytes.rs`'s corpus and every
test reading a file read as they did.

The tenth byte is tested at the top of the loop, which keeps its own test
past 63 bits: bounded so, the compiler lays the ten bytes out in turn as it
did, and the test is the tenth's alone. `get_uvarint` is 125 instructions
to 126 on aarch64 and 157 to 157 on x86_64, its first nine bytes the base's;
`head_at` 188 to 190 and 270 to 270, the tenth's `tbnz` on its high bit a
`cmp` and a `b.hi`. Ended at the tenth byte instead, the loop was kept a
loop, 64 instructions where the ten laid out took 125, a test and a branch
more a byte. The chunks' reader keeps its test in its loop, a compare a
byte of a chunk, once a chunk: read after a loop of the nine bytes before
it, the compiler laid the nine out, 137 instructions more natively.
`check_reader` reads a byte at a time from a stream, its test where it
refused an eleventh (-2 and +16 instructions).

The browser module, built for size, keeps each loop a loop, and there the
bound past 63 bits was a second test a byte that the tenth's leaves
nothing to refuse: a tenth byte is refused or ends the varint, so no byte
is read at a shift past 63. Under `cfg(target_family = "wasm")`
`get_uvarint` and `head_at` are built without it, and the chunks' reader
takes its shifts from `collate::shifts`, `(0..64).step_by(7)` natively and
unbounded there (`iter::successors`, a counter once compiled): each loop
asks the tenth's test alone, beside the byte's own end. The module, built
by `make wasm` and measured as `site/build.py` measures it, is 878 154
bytes against #838's 878 415 (-261), `gzip -9` 364 570 against 364 691
(-121) and `brotli -q 11` 301 340 against 301 317 (+23, the layout's: the
functions past the one that went are numbered anew, and `brotli -q 9` is
-45, `zstd -19` -100); against main before the tenth's test, 878 223, 364
377 and 301 136, it is -69, +193 and +204, the graph entry's refusal and
the `bit` arena's among it. By function (`make size-report`'s names):
`get_uvarint` 259 bytes to 230 (212 on main), `head_at` 485 to 468 (456),
the chunks' table read, its reader inlined, 243 to 171 (222), and
`StepBy<Range<i32>>::next`, 82 bytes it shared with `tz.rs`'s reader, gone,
`tz::varint` taking it inlined, 205 to 145. The test build without the
indexes is 642 107, 268 824 and 224 722 against main's 642 364, 268 799 and
224 957, the one with no feature 580 801, 239 863 and 201 047 against 580
864, 239 754 and 200 955. Of the shapes tried on the readers alone, built
as the module is: the tenth's test asked on the varint's last byte and the
bound kept, 298 bytes where the loop without the bound is 265 and the loop
with both 293; nine bytes in a loop and the tenth after, 438, the nine laid
out; for the chunks' reader `(0..).step_by(7)`, 159, and
`(0..).map(|i| 7 * i)`, 170, where `successors` is 144. Natively nothing is compiled
differently: fennec-core's release assembly (`cargo rustc -p fennec-core
--release --lib --target <t> -- --emit asm`) is the base's byte for byte on
aarch64-apple-darwin and x86_64-apple-darwin, `get_uvarint` 126 and 157
instructions and `head_at` 190 and 270 as above, and the lines the
module's panics carry are the base's (`shifts` past every function the
module ships). The five tests above that read through these readers pass
with each reader's module arm compiled natively -- the `cfg`s turned for a
run, not kept -- and all five fail with the tenth's test then taken out,
the arm's one bound. The module's own test runs `get_uvarint`'s arm
(`web/fennec.test.js`, *a varint's tenth byte holds its 64th bit alone in
the module*): an int whose zigzag's tenth byte is 1 reads as `i64::MAX`,
and a tenth byte of 2 and one going on to an eleventh are refused; with the
tenth's test taken out of the module, the 2 is read. A file of 200 000
documents -- five ints, a text and a float each, an 11.5 MB image -- read in
the module under Node 26, ten rounds after two, the two builds in turn:
its load took 4.39 ms at the median against #838's 4.43 (4.30 to 4.65
against 4.35 to 4.58), and a scan comparing the last int of each 15.85
against 16.70 (15.75 to 16.37 against 16.67 to 17.58), a byte's test
fewer 5% of the scan; two runs more, the first with the order turned,
gave the scan 15.77 and 15.73 against 16.74 and 16.63, the load the same.

A cast that truncates was surveyed in the modules the table above names
(clippy 0.1.100's `cast_possible_truncation`, `cargo clippy -p fennec-core
-p fennec-ql --lib --features fennec-core/statements -- -W
clippy::cast_possible_truncation`, natively and for wasm32-unknown-unknown,
and fennec-http's, fennec-import's, fennec-wire's, fennec-abi's and
fennec-tls's), each `as usize` of a `u64` once. Two builds have a 32-bit
`usize`: the browser module and armv7 Android's native library, both of
fennec-core (fennec-abi has none); the server, the router and the shell
ship for 64-bit targets alone, where the cast keeps every bit:

| Module | Target | `u64` `as usize` | Held here |
|---|---|---:|---|
| `codec.rs` | `codec`, `image` | 17 | 16 read whole: a text's, the bytes', a vector's and a sparse vector's length, a list's and an object's count, a key's, a path's; 1 after its own test (`get_usize`) |
| `schema.rs` | `codec`, `image` | 3 | 3 read whole: the fields, an index's parts, a `json` field's paths |
| `store.rs`, its readers | `image` | 18 of 48 | 3 read whole (`replay_noting`'s and `replay_mapped`'s payloads, a vector's floats); 15 bounded: 7 by a count held to a third of the bytes (`adopt_shares`), 2 by the record's length (`adopt_index`), 4 places the store adopted inside the mapped file (`each`, `payload`, `write_image`, `image`), 2 its own segments' bytes (`landed_places`); `frames_fit` built for 64-bit targets alone |
| `engine.rs`, its readers | `image`, `tail`, `stream` | 21 of 31 | 5 read whole (a land's spills, a block's frames in a walk, an apply and a change walk, a record's length), 7 saturated (the image's and the tail's lengths, a claim's reach twice, a graph field's name in a survey); 9 bounded, held to the bytes before (`framed_at`, `head_at`, `surveyed`'s three, a spill's length, a stream's chunk), an error's offset, a test's reader |
| `vector.rs`, the graph record's reader | `image` | 14 | 9 read whole (the dimension, `m`, the `ef`s, the centres, the count, the top level, a node's levels, a list's length), 3 compared or read whole (a link past the count, a list's last, the aliases' count); 2 bounded, numbers of 2 to 4 bytes |
| `store/in_turn.rs` | (a compact's) | 9 | 9 bounded: the store's own stretches inside the mapped file, a bucket of 16 MiB or one record |
| `times.rs` | `times` | 6 | 1 refused past its bound: a head's print, at most the 4 KiB `identity_of` takes, where it was a buffer as long as the file it named; 5 bounded, slots under a head held to a size a `usize` counts and the database's length |
| `engine/stored.rs` | `image` | 1 | 1 read whole |
| `num.rs` | `json`, `fennecql` | 1 | 1 bounded, a power under 26 |
| `json.rs`, `tz.rs`, `history.rs`, `sparse.rs`'s `parse`, fennec-ql's `lexer.rs`, `parser.rs`, `join.rs` | | 0 | -- |
| fennec-http `http.rs`, `replication.rs`; fennec-archive `node_archive.rs`, `archive.rs`; fennec-import `sqlite.rs`; fennec-wire | `http`, `stream`, `sqlite` | 5, 3, 0 | 64-bit builds alone |
| `synclog.rs`, the `<file>.sync` an open reads beside its file | (none: the log is the database's own) | 13 (and a `u32`'s) | 7 refused past a `usize`: `applied`'s copy of the file in memory -- its length, an entry's place and end, `in_memory`; 1 saturated (`lost_only`'s file past an entry); 5 bounded, the head's room three times, the print's 4 KiB and the log's own size; an entry's length a `u32`, whole in any `usize` |
| fennec-ffi `jni.rs` | (an app's calls: armv7 Android's library) | 0 (3 of an `i32`) | none cuts: a `byte[]`'s length the VM gives, made 0 or more, under 2^31; `i32::MAX`; a test's stand-in VM |

A length or count read as a varint goes through `codec::len_at!`: where a
`usize` is narrower than a `u64`, `get_usize`, which refuses one past it
(`varint overflow`), every site calling it where it called `get_uvarint`;
in a 64-bit build `get_uvarint(..)? as usize` as written. One summed
saturating or held to the bytes after it goes through `codec::saturated`,
`usize::MAX` past a `usize`, which every such caller refuses as one past
the end. fennec-core's release assembly differs from the base's in no
function these reach on aarch64 or x86_64 but `times::is`, the print's
bound. Two shapes that read as well were taken back: `get_usize` itself at
every site, inlined in a 64-bit build -- its `Result` handed on moved the
callers' stack slots (`replay_mapped`, `replay_noting`, `Schema::decode`),
laid out `decode_at`'s error paths anew and took `load_from`, a graph's
restore inlined into it, 48 instructions more (aarch64); and the macro as a
block with a `let`, a stack slot more in `Schema::decode`. Built for
wasm32-wasip1 and run under node's WASI, the codec's readers read a text of
2^32 + 3 bytes with three there as `"abc"`, bytes, a vector and a
half-precision one of 2^32 + 1 as one, a list and an object of 2^32 + 1
items as one, a key past them as skipped and a sparse vector's entries as
one -- values a 64-bit build refuses -- and refuse each now (a scratch
program, not kept). fennec-core's tests do not build for wasm32, so the
module's own test runs the macro's 32-bit arm (`web/fennec.test.js`, *a
length past 2^32 read off the bytes is refused in the module*): a checked
record appended to the module's image, its text claiming 2^32 + 3 bytes
with three there, or its frame 2^32 + 9 with nine, is refused, where the
arm turned back to `as usize` answered `"abc"` and the nine bytes. The
`ok` arm, a graph record's, no test sees there: a record refused is a graph
built again, which answers as the restored one did. A graph record's
entry, a node's place plus one cut by `as u32` -- not a `usize`, so not
in the survey -- read 2^32 + 1 as node 0 in every build, the graph restored
around an entry its record never named; refused since
(`a_graph_record_s_entry_past_a_u32_is_refused`), a compare an open: 3
instructions more in `load_from`, the restore inlined there, on aarch64
and 4 on x86_64, every other function the same. The
browser module (`cargo build -p fennec-wasm --target wasm32-unknown-unknown
--profile wasm`, measured as `site/build.py` measures it) is 878 315 bytes
against the base's 878 223, +92, `gzip -9` +237 and `brotli -q 11` +122
(+347 before the entry's refusal, 14 bytes: brotli moves a few hundred with
the layout alone): the varints' tests 97 bytes (`get_uvarint` +47,
`head_at` +29, the chunks' reader +21), where the module, its loops kept
loops, asks the tenth's test of every byte; the casts 21 fewer, each site's
call of `get_usize` shorter than its call of `get_uvarint` and the cast
after it (`decode_at` and `skip_at` -21, `Schema::decode` -20), but for a
`Result<usize>`'s `ok`, the graph record's, +51; the writer's attributes
and the lexer's bound none. That passed the module's gzip budget, which had
57 bytes of room, and its brotli's: `tools/size-budgets.json` took the
figures measured before the entry's refusal (gzip 364 616, brotli 301 483),
each budget 0.75% above.

A list kept as written counted into its slot's halves is refused past
8 GiB where the lexer reads a `put` or an `insert` with its lists kept
(`lexer::KEPT_TEXT`, `tokenize_kept`), naming the bound, as a limit is: a
number and what parts it from the next take a byte each at least and a
list's brackets two, so neither 2^32 numbers in a list nor 2^32 + 1 lists
fit in 8 GiB. A server alone keeps a text's lists (`parse_one_listing`,
past 1 KiB); the native library, the module and the shell parse one with
none kept, and no count to carry. No body a server takes comes near it
unless `--max-body` raises it that far; the limits page names it, held to the constant and to
`a_put_s_text_is_counted_to_8_gib_and_refused_past`, which drives it where
it is decided, at 8 GiB and a byte past (no test makes a text of 8 GiB).
It costs a `put`'s text a compare: fennec-ql's release assembly differs
from the base's in `parse_one_listing` alone, the test inlined into it
(+9 instructions on aarch64, -40 on x86_64, laid out anew), and the
refusal's own function, made out of line: its `format!` in line took
`num::parse_i64` out of `parse_one_listing`, a call where it was inlined.
That is the path of a text the server does not keep parsed, past 1 KiB,
which no workload of the perf gate's sends.

The collation chunks' reader, a parser of bytes the page hands the
browser module as it hands the zone table, which #837 left, is held now.
`uvarint` and `Table`'s `impl` -- `parse` and the lookups that read
places off a table, `range`, `contraction_at`, `search`, `contraction`,
`more` -- deny the lint: 16 of `collate.rs`'s 25 findings, the other 9
the comparator's, over code points and its own tables. 14 bounded: a
place past the byte `get` found, the word `stride` back in `w`, a
range's or a contraction's words under its count (every caller's test),
a binary search's halves, and an entry's or an expansion's place -- a
32-bit target's `w` under 2^30 words, an entry's `at` under 2^31 without
`UNIFORM`, a code point's distance from its range's start under 2^21. 1
rewritten: the zigzag, `codec::unzigzag`, the same instructions. 1
checked: a word is the one a record back plus the difference read, and a
difference near `i64::MAX` took that sum past an `i64` -- a panic in a
test build, and in a release build a wrap below 0 that `u32::try_from`
then refused. It is `checked_add`, refused as a word past a `u32` is
(`a_word_s_difference_past_an_i64_is_refused`, a difference of
`i64::MAX` from a word of 5, which panics with the sum unchecked). Its
fuzz target, `collate`, came with it ([fuzzing](#fuzzing)): a chunk read
as `add_chunk` reads one and asked what a comparison asks of it, through
`collate::asked`, built for the fuzzer alone as `tz::asked` is; a seed of
Cyrillic's with its second range's first difference `i64::MAX` reaches
the sum, and with the sum unchecked the target's plain run of its seeds
panics at the 25th. Eleven minutes of it under ASan on the Makefile's
`FUZZ_NIGHTLY` (`fennec-fuzz run collate --seconds 660`, on a Mac beside
builds and tests at a load of 2 to 3.3: 7 024 840 runs, 344 inputs kept,
1 502 edges) found nothing. The check is `parse`'s alone, once a word as a
chunk is read: 1 instruction more on aarch64 and 4 on x86_64 (`adds` and
the overflow's flag beside the `u32`'s test), every other function of
fennec-core's release assembly the base's (`cargo rustc -p fennec-core
--release --lib --features statements --target <t> -- --emit asm`,
labels blanked, compared by function). The browser module (`cargo build
-p fennec-wasm --target wasm32-unknown-unknown --profile wasm`) is
878 432 bytes against the base's 878 415, +17, `gzip -9` +4 and `brotli
-q 11` +183, which the layout alone moves by a few hundred.

The sync log (`synclog.rs`), read beside its file by every open that
writes it (`recover`) and every reader that writes nothing (`applied`:
`open_read_only`, `fennec verify`), was not in that survey: a file the
database writes for itself, but one a crash tears and anyone who can
write its directory can put there. Of its 14 casts, 13 are of a `u64`
(the table's row); the entry's length is a `u32`, whole in any `usize`.
Linux and Android keep the log (`ENABLED`), so armv7 Android's native
library reads it with a 32-bit `usize`, and two readers cut there.
`lost_only`, which asks under another device than the header's whether
the file holds only the log's bytes or zeros, compared each entry on the
file's length past it as a `usize`: a file 4 GiB and 5 bytes past an
entry compared 5 bytes, and a log another writer had moved on from was
taken as the file's. It is `codec::saturated` now, the entry's length
where the file's passes a `usize`. `applied` holds the file in memory
with the log put back, and kept the low bits of the file's length and of
an entry's place and end: a copy of the file's first bytes, an entry past
4 GiB written over its start, handed to the reader as the file. Each is
refused past a `usize` (`in_memory`, `io::ErrorKind::FileTooLarge`): a
32-bit process holds no copy that long, and reads no such file where no
log names it either. Not the walk's end, as at a torn entry: the copy
would lack what the next open that writes puts back (`recover`, whose
places are the file's own, never a `usize`). A knob of the test build's
(`HELD`) holds each place to its refusal at a few bytes
(`a_copy_past_a_usize_is_refused`): with the entry's end or the file's
length cast again, the copy is answered. Between 2 and 4 GiB a 32-bit
copy is past `isize::MAX` and its allocation panics, as it did, rather
than cut; refusing it too wants `try_reserve`, which a 64-bit build would
pay for, and is left. The rest are bounded: the header's room (`HEAD`)
three times, the print's 4 KiB (`fingerprint`) and the log's own size
(`SyncLog::open`). The header's `base` is held to the file's length by
`names` before any of them. The entry's sum with its head (`ENTRY_HEAD +
len`, not a cast) passes a 32-bit `usize` from a length of 2^32 - 32: a
release build's wrap to an end before its start `get` refused, but a
build with overflow checks panicked. It is `checked_add`, the walk's end
there on every profile, as at a torn entry; `log.get(ENTRY_HEAD..)` and
then `get(..len)`, which adds nothing, laid `applied` out anew on x86_64,
18 instructions longer. fennec-core's release assembly is the base's in
every function of the log, on aarch64 and on x86_64: a 64-bit target's
`usize::try_from` of a `u64` cannot fail, `in_memory` is `as usize`
there, and the sum of a `u32` and 32 cannot pass a `usize`.

fennec-ffi's `jni.rs` has 3 casts, none of a `u64` and none that cuts on
armv7: the length of a `byte[]` the VM hands a call, a `jsize` made 0 or
more before the cast (`.max(0)`), under 2^31; `MOST`, `i32::MAX`; and a
test's stand-in VM, natively. A length the other way, to the VM, is
`array_len`'s, refused past an `int` since 1.0's review. clippy's
`cast_possible_truncation` for armv7 (`cargo clippy -p fennec-ffi
--features jni --lib --target armv7-linux-androideabi -- -W
clippy::cast_possible_truncation`) names none of them, and of the sync
log's the five bounded alone; its three other findings there narrow no
length read off bytes (a first generation's nanoseconds to a `u64`, an
entry's length written as a `u32` under `ENTRY_MAX`, a refusal's code to
a byte).

*Later.* With every parser held, the release profile's `overflow-checks`
was to be the next step: a panic where a wrap would have gone on, caught
as a connection's panic is, once its cost on the gate's workloads and the
binaries' sizes was measured in a pull request of its own.

*Not in a release build.* That pull request (#822: `overflow-checks =
true` in `[profile.release]`, which `cli`, `ffi` and `wasm` inherit)
measured it on arm64, x86_64's jobs cancelled in their queue, and it was
not taken. The gate's check of CI's `perf (count, arm64)` figures against
main failed six workloads: `file-open` +6.87%, `core-group` +5.86%,
`file-compact` +4.37%, `core-json-page` +2.05%, `core-lookup` +1.72%,
`ql-parse` +1.14%, with `core-near` at +1.00% and the writes from +0.05
to +0.31%; no heap byte moved. fennec-core holds 1 495 checks then (872
additions, 320 subtractions, 245 multiplications; `cargo rustc
--release -p fennec-core --lib --features statements -- --emit asm` on
aarch64-apple-darwin, 5 148 instructions more of 449 235), but the
largest moves are where LTO lays code out once functions grow:
`framed_at` taken out of the open's loop, `decode_at` out of
`read_fields`, and in `core-group` `codec::encode`'s symbol +5.0 M of its
own (+75%), where the group map's probe now sits (`hash_one`, `bcmp`,
called from `Folding::fold` in base), while `encode` is the same with
checks and without in the crate's assembly before LTO. The rest are
checks in hot loops (`replay_mapped` 16, `float_into` 15, `pow5` 4,
`order_rows`' comparator 2). Marking a few sites `wrapping_*` would not
win that back. The size job read `fennec-server` +102 400 bytes (+1.2%:
its code +17 344, the rest each check's panic location in `.data.rel.ro`
and its relocation), `fennec` +73 728, `libfennec_ffi.so` +66 152 and the
browser module +44 400 raw (+5.1%), +13 584 under brotli (+4.5%), and the
build job's budgets failed `fennec`, `fennec-server` and `small`.
fennec-core's own tests pass under the release profile with the checks
(`cargo test --release -p fennec-core --lib`, 484): no test sum
overflows. So a release build wraps, and the readers' own checks refuse
an overflow: `arithmetic_side_effects` on each parser, the `fuzz`
profile's checks for what its inputs reach, the test profiles' for what
the tests reach.

## Unsafe code

Every `unsafe` block and `unsafe impl` says why it is sound, in a `//
SAFETY:` comment on the lines above it or above the statement holding it
(attributes may stand between): what the caller or the code around it
guarantees, by name, that makes each access in bounds, aligned and alive
for as long as it is used. For the C ABIs that is the contract written for
the caller -- fennec.h's *Pointers and lengths*, each function's `# Safety`
section, `fennec-wasm`'s memory contract -- for a mapping the file's
length and the lock that keeps another process from cutting it, for a
system call the layout of the struct it writes. A comment that restates
the operation, or says "the caller guarantees" without saying where that
is written, is not one.

Two checks hold it, each where the other cannot reach. Clippy's
`undocumented_unsafe_blocks` is denied in the root Cargo.toml's
`[workspace.lints.clippy]`, which every crate takes by `[lints] workspace
= true` -- `tools/lints_check.py` fails a member of the workspace that does
not, a new crate too -- so every clippy run CI makes refuses a site without
one in the code it compiles: the workspace's, wasm32's and each feature
set's, part of Windows', the JNI functions' and `test-clock`'s. That is
x86_64 Linux, wasm32 and Windows' check. The scanner below counts 371
`unsafe` blocks and impls in the repository's 484 `.rs` files (2026-11-21,
after the 79 blocks `unsafe_op_in_unsafe_fn` added, the merges after them
-- the fifth train's counting allocator of fennec-import's tests among
them -- and a reader's mapping laid over, `Mapping::reading`), and a
review found about 48 of them, when they were 255, compiled
in none of those runs -- aarch64's NEON kernels, prefetch and CRC
instructions, Apple's system calls (the page cache's `F_NOCACHE`,
`vm_statistics64`, `rusage_info_v4`, the lease's clock), the macOS-only
examples, Windows' TLS and tests. So `tools/lints_check.py`, in CI's fmt
job, also reads every `.rs` file the repository holds, whatever its `cfg`,
comments, strings and characters masked, and refuses an `unsafe` block or
`unsafe impl` with no comment saying `SAFETY:` where clippy reads one: on
the lines just above it, blank lines skipped, or above the statement it is
-- itself, or a `let`, `static` or `const` whose value it is -- attributes
included, and never above the `fn` of a body the block opens the line of.
It is a reader of text, never a compiler, and so reads only where the
comment is, never whether it is true. Where it and clippy differ, its
header says, each case run through both: it is stricter only for a block
deeper in a statement on a later line -- an argument of a call, a term of
a sum -- whose comment above the statement clippy takes and it does not.
`tools/test_lints_check.py` holds it to a case of each kind it refuses and
each place it reads a comment from, and, its last case, to the
repository's own files, which is how CI's fmt job runs it.

What neither check sees are the forms that are unsafe with no `unsafe`
written, which edition 2021 allows. A plain `extern` block -- `extern "C"
{ ... }`, Windows' `extern "system"`, 73 of them in 48 files (2026-11-21):
`mmap`, `signal`, `pthread_kill`, `proc_pid_rusage`, `CreateFileMappingW`
-- declares what the linker will bind by name alone, and a declaration
whose signature is not the function's is undefined behaviour at its first
call. `#[no_mangle]` -- 50 of them, the C ABIs' exports -- names a symbol
another object of the program may define too. Neither asks a reason: clippy's lint is about blocks, and
the scanner reads the keyword, which these do not carry. Since 2026-12-12
`tools/unsafe_count.py` ([below](#where-unsafe-code-is-allowed)) counts
each export, so a new one changes its crate's row, but asks no reason
either. rustc's
`missing_unsafe_on_extern` and `unsafe_attr_outside_unsafe` (edition 2024's
rules, allowed by default in 2021) would have each written `unsafe extern
"C"` and `#[unsafe(no_mangle)]`, which the scanner would then hold to a
`SAFETY:` comment as it holds a block. Denying both in
`[workspace.lints.rust]`, and the scanner reading those forms, is the next
step; no lint's level changed with this paragraph. The scanner reads no
`unsafe extern` block, `unsafe trait` or `#[unsafe(..)]` either, of which
the tree has none; a macro's body it reads as text, so a block in one is
held like any other (`jni.rs`'s), and the repository uses no outside
macro. An unsafe operation in an `unsafe fn` is rustc's to refuse outside
a block, on every target CI compiles -- x86_64 Linux, wasm32, arm64 macOS,
x86_64 and arm64 Windows -- which leaves the Unix that is neither Linux nor
Apple's, whose fallback (`lock.rs`) holds no `unsafe fn`.

An unsafe operation in an `unsafe fn` goes in a block of its own, which
says why it is sound like any other: rustc's `unsafe_op_in_unsafe_fn`,
denied in `[workspace.lints.rust]`, is a lint of the compiler, not of
clippy, so every build for every target refuses one outside a block --
the release's for macOS, Linux on ARM and Windows, the mobile jobs', a
developer's -- and the scanner holds that block's comment whatever builds
it. Turned on on 2026-11-15, it moved the C ABIs' raw reads and writes --
fennec-wasm's exports, fennec-ffi's and every JNI function -- into blocks,
79 of them, each with its comment. `fennec-server`'s `__TEXT` and the
browser module's code section stayed byte for byte what they were; the
native library's code kept its size and its instructions, but for the
registers two functions take -- `fennec_schema` and `fennec_sync_feed`,
whose answer closures are bound before their `call` now, which a block
around a closure passed inline would cover whole -- one value kept on the
stack there rather than in a register, a load a call.

When the lint was turned on (2026-11-15) the crates held 236 `unsafe`
blocks and impls, 127 of them commented -- most of the rest in tests,
examples and fennec-ffi's callers of its own ABI -- and writing the reasons
down found three that had none. `fennec_alloc` made a `Layout` of any
length the page asked for, unchecked: past `isize::MAX`, 2 GiB on wasm32,
that is undefined behaviour, and `fennec_load_owned` then took the block as
a `Vec`; it answers a null now. `boxed` copied an answer through the null a
failed allocation answers, address 0 in a module, the bottom of its stack:
it aborts now, and the page's `#write` throws on a null rather than write
there. And `fennec_schema` read its text as UTF-8 before it looked at the
mode, where fennec.h says `FENNEC_SCHEMA_DESCRIBE` leaves it unread: it
answers the description first now. Each has its test, the first and last
aborting on the standard library's precondition checks before the fix.

### Where unsafe code is allowed

The two lints above say why each site is sound; neither says where a site
may be. Before 2026-12-08 nothing kept `unsafe` out of a crate or a module
that had none, and nothing said how much there was. Rust's cryptocurrency
clients -- Zebra, Reth, Solana's and Sui's validators -- keep theirs to
named places, forbidding it in the crates that need none, so that a
reviewer meets every new one; this takes that.

- **A crate that holds no unsafe code forbids it.** fennec-ql (its
  library, its test binary and its `corpus` example) and fennec-tls write
  `#![forbid(unsafe_code)]` at their root: a forbid cannot be allowed
  again further in, so a module there cannot opt out. Each was read whole,
  tests and examples included; neither holds a site.
- **Every other crate's library and binaries deny it at their root** --
  `src/lib.rs`, `src/main.rs`, each of fennec-bench's `src/bin/*.rs` --
  with `#![deny(unsafe_code)]`, and allow it only on the module or the item
  that holds unsafe code, each `#[allow(unsafe_code)]` under a `//` comment
  saying what the code is for -- its own, not a `// SAFETY:` paragraph
  beside it, which says why the code is sound. rustc's `unsafe_code` is a
  lint of the compiler, so every build refuses a new `unsafe` block,
  `unsafe fn`, `unsafe impl` or `#[no_mangle]` anywhere else, clippy's run
  or not.
- **The two C ABI crates allow it at their root.** fennec-ffi and
  fennec-wasm are their exports: every one `#[no_mangle]`, which the lint
  counts as unsafe code, most reading the pointers the caller hands them.
  An allow on each of fennec-wasm's 24 exports and fennec-ffi's 25 would
  say the same thing 49 times; their root says it once, and their rows
  count them (`exports`), so a new one is in the diff as a new block is.

An allow is a file's own `#![allow(unsafe_code)]` where the file is about
what its unsafe code does -- a platform's calls (`fs.rs`, `cache.rs`,
`owner_only.rs`, `user.rs`, the `windows.rs` files, the randomness of
`crypto/unix.rs`), the mapped file, a counting allocator in a test of heap
bytes, the fuzzer's guard and coverage hooks -- and the item's otherwise:
the function, `impl` or inline module holding the site, in a module about
something else. So a 20 000-line `engine.rs` allows one `Drop` and not
itself, and `vector.rs` its ten NEON entry points, a prefetch, a row read
unchecked, a `set_len` and a zeroed allocation (`zeroed`) rather than the
HNSW graph around them. Tests
and examples are crate roots of their own, compiled by no root's deny --
104 of them besides fennec-ql's two, which forbid it, the perf gate's
`fennec-http/examples/gate.rs` among them -- and their unsafe code is
counting allocators, `getrusage`, a pty, a console's events and the C ABI
called as an app calls it: they are counted, below, not denied, so a new
site in one compiles and the count alone refuses it. A test module a
library takes in by `#[path]` (fennec-import's `tests/held.rs`) is the
library's, and allows its own. A workspace-wide `unsafe_code = "deny"` in
`[workspace.lints.rust]` was the shorter way and was not taken: it
reaches every target, gate.rs too, which only its owner changes. A
`#![deny(unsafe_code)]` at each of the other roots would have left
gate.rs alone, and was not taken either: a deny in 103 files and an allow
in each of the 38 files of theirs that hold unsafe code, churn for what
the count already holds.

Where a module held one or two system calls the preference was to move
them into the module holding that platform's calls rather than allow a
new place. None was moved: `times.rs`'s `mmap` of its ring is sound by
`times.rs`'s own invariants (the file's length, set by its writer under
the lock), which a move to `fs.rs` would have taken away from it;
`accept.rs`'s `ended` (`WSAIoctl`) is a test's question kept beside the
refusal it asks about; fennec-cli's `pending` (`poll` on stdin) and
fennec-server's Unix `install_signal_handlers` have no module of their
platform's calls in their crate but one about another subject. Each is an
item's allow instead, the narrowest there is.

`tools/unsafe_count.py`, in CI's fmt job through
`tools/test_unsafe_count.py`, holds the rest. The compiler sees only the
`cfg` a build keeps, and no build CI makes keeps every one -- an Android
phone's, Windows' release -- so it reads every `.rs` file under
`crates/`, as `tools/lints_check.py` does (`lints_check.mask`), and refuses
a site of a library or binary that no allow reaches: an Android build or
Windows' release would. It refuses an allow with no comment beside it
saying what for: the `//` lines right above it, or one after it on its
line, less any SAFETY paragraph among them -- from a line saying `SAFETY:`
to an empty line or the last -- which says why the code is sound. Clippy
reads that paragraph right above an `unsafe impl`'s attributes, so
`times.rs`'s two allows there have their what-for above it; until
2026-12-12 the tool read only the line right above an allow, took the
SAFETY paragraph's last line for theirs, and would have let an allow whose
only comment was a SAFETY one pass. It refuses an allow on a module
declared by name (`#[allow(unsafe_code)] mod x;`, whose file it cannot see
into: the file says it), a root that does not deny, a root-wide allow
outside the two ABI crates, and a crate with none that does not forbid. And it counts each crate's unsafe blocks, `unsafe fn`s,
`unsafe impl`s, exports and allows, tests and examples included, and holds
them to its table, `COUNTS`: a pull request that adds a site or a place
changes its crate's row in the same diff. An export is a `#[no_mangle]` or
`#[export_name]` -- written plain, as `#[unsafe(..)]` or in a `cfg_attr`
-- which the lint counts as unsafe code with no `unsafe` written; read
from every attribute of the masked source, it is held to an allow as a
block is, an item's allow reaching one written above it too. Until
2026-12-12 the table had no column for exports, so a new one in fennec-ffi
or fennec-wasm, whose roots allow it, changed no row. A kind the table has
no column for -- an `unsafe trait`, an `unsafe extern` block, the lint's
other forms with no `unsafe` written (`#[link_section]`, `global_asm!`),
an `#[unsafe(..)]` attribute that is no export, none of which the tree
holds -- is refused until it has one; a function pointer's type (`unsafe
extern "C" fn(..)`) is no unsafe code and is not counted.

At 2026-12-12 (blocks, fns, impls, exports; the library's and binaries',
then the tests' and examples'), with the allows each crate's table row
counts:

| crate | library and binaries | tests and examples | allows |
|---|---|---|---|
| fennec-core | 99, 4, 7, 0 | 19, 14, 5, 0 | 34 |
| fennec-ffi | 87, 33, 0, 25 | 52, 0, 0, 0 | 1 (root) |
| fennec-http | 47, 7, 1, 0 | 28, 13, 3, 0 | 17 |
| fennec-wasm | 27, 7, 0, 21 | 0 | 1 (root) |
| fennec-fuzz | 19, 8, 1, 4 | 0 | 5 |
| fennec-server | 10, 0, 0, 0 | 13, 0, 0, 0 | 3 |
| fennec-abi | 8, 0, 0, 0 | 0 | 2 |
| fennec-shard | 7, 0, 0, 0 | 15, 7, 1, 0 | 6 |
| fennec-import | 6, 4, 1, 0 (`held.rs`) | 0 | 2 |
| fennec-cli | 3, 0, 0, 0 | 8, 0, 0, 0 | 2 |
| fennec-bench | 3, 0, 0, 0 | 0 | 3 |
| fennec-wire | 3, 0, 0, 0 | 2, 0, 0, 0 | 2 |
| fennec-ql, fennec-tls | 0 (forbidden) | 0 | 0 |

456 blocks, 97 `unsafe fn`s, 19 `unsafe impl`s and 50 exports in all (the
C ABIs' and fennec-fuzz's coverage, sanitizer and randomness hooks); the
blocks and impls are the 475 `tools/lints_check.py` holds to their
comments. The
places allowed (`python3 tools/unsafe_count.py --list` prints each with its
comment): whole files -- fennec-core's `fs.rs`, `fs/release.rs`,
`fs/windows.rs`, `fs/windows/map.rs`, `cache.rs` and
`store/id_floor_tests.rs`; fennec-http's `conn/windows.rs`,
`crypto/unix.rs`, `crypto/windows.rs`, `lease/windows.rs` and
`owner_only.rs`; fennec-server's `durability/windows.rs` and `user.rs`;
fennec-cli's `stop.rs`; fennec-fuzz's `cover.rs` and `guard.rs`;
fennec-import's `tests/held.rs`; and the roots of fennec-ffi and
fennec-wasm. Items -- in fennec-core, `crc.rs`'s `raw`, `engine.rs`'s
`Drop for Lists`, `json.rs`'s `int_into`, `num.rs`'s `float_into`,
`store.rs`'s `adopt_shares`, `times.rs`'s `Map` (its two `unsafe impl`s
and three `impl`s), `value.rs`'s `held`, `held_copy`, `each_held`, `mod
tops` and `mod halves`, and `vector.rs`'s `dot`, `l2_sq`, `prefetch`,
`dots4`, `l2s4`, `dots4_hf`, `l2s4_hf`, `distance_hf`, `distance_hh`,
`dot_i8`, `l2_i8`, `row`, `fill_restored` and `zeroed`; fennec-abi's two `mod
record`s (Unix's, Windows'); fennec-http's `accept.rs` `widen`,
`open_files` and `ended`, `conn.rs`'s `shut_reading`, `crypto.rs`'s
`wiped` (a secret's wipe) and the lib tests' allocator `mod freed`,
`lease.rs`'s `mod boot` and its test of it, `seal.rs`'s test of a file's
frames dropped in place, `replication.rs`'s `OnceBox` and its `Drop`, and
a Windows test of `tenants.rs`; fennec-shard's `upstream.rs` `shut`,
`peek_now`, `answered_or_gone`, `readable`, `zeroed` and a test's `deaf`;
fennec-wire's `proto.rs` `zeroed` and a test's `fixed_buffer`;
fennec-import's `follow.rs` test `mod interrupt`; fennec-server's
`durability.rs` `install_signal_handlers`; fennec-cli's `pending`;
fennec-fuzz's `fixed_bytes` and its two `#[no_mangle]` stand-ins for the
system's randomness; and fennec-bench's `rusage`, `major_faults` and
`load_average`.

They are attributes the compiler reads and drops. Every size CI's size
job read on the pull request that added them is the base's -- `fennec`,
`fennec-server`, the native library, the npm package, studio and the
browser module's raw length -- and the module built at that pull request
and at its base (`--profile wasm`) has the same code section, byte for
byte: no instruction changed. Not every byte is the base's: a panic's
location records its line, and the lines the allows and their comments
add move the lines below them, so 367 bytes of the module's data section
differ, each a line number moved by the lines added above it (2 to 26),
and its gzip and brotli sizes moved by 4 and 114 bytes, inside the job's
noise.

A mapping's bytes are a `&[u8]` (`fs::Mapping::as_ref`), so two things
must hold of them while a slice lives: no byte of it is on a page past the
file's end, which a read ends the process at (`SIGBUS`), and no byte of it
changes. A database's mapping covers the file's length when it is made and
grows only over bytes written (`FileSink::written_through`). The one cut, a
torn tail at the open, takes the bytes past it out of the mapping before
the file is cut (`FileSink::cut`, `a_cut_takes_the_bytes_past_it_out_of_the_mapping`):
until 2026-11-15 it left them covered, a slice of the mapping spanning
pages past the file's end until the first handover, and the first appends
after the cut landed in its bytes in place. No read reached them -- no
record points past the cut, the cut runs before the open returns the
database, and the appends were read from memory until a handover covered
them anew -- but no slice may span them either. Appends land past what the
mapping covers, and a rewrite renames a new file over the old (root
CLAUDE.md, *A mapped file is replaced only by rename*). The one write in
place is a compact's beside the database: the counter's head patched into
its side file under the write lock (`finish_beside`), after `Beside::write`
mapped that file and pointed the compact's stores at it. Those stores are
the compact's alone until the swap, which comes after the patch, all on
the one thread that runs it, and no slice of the mapping outlives the read
that took it (the touch of every page ends before), so no read meets those
bytes as they change. Another process writing the file is what the
`<file>.lock` every opener of a file to write takes keeps out (root
CLAUDE.md, *Single writer*); a process ignoring it can end a reader with
`SIGBUS`. A reader that takes no lock (`open_read_only`: `fennec types`,
`--read-only`) reads the file as it stood at its open, and a server opening
it after a crash cuts a torn tail under it. So the reader maps the file only
up to where no open to write it cuts it, a point it finds by reading the
file, never through a mapping, and reads the rest into memory laid over the
mapping's own pages (`Mapping::reading`; storage.md's *What a reader maps*):
its open's walk and every slice it takes after read pages no cut takes, or
its own copy. `a_reader_that_looked_before_a_cut_walks_what_it_read` stops
a reader between its look at the file and its walk, cuts the file under it
with a server's open, and walks: mapped at its length, the walk ended the
process (`SIGBUS`). Its open covers the mapping only to the records it took
(`Mapping::cover` once the load returns,
`a_reader_is_covered_to_the_records_its_open_took`). Until 2026-11-21 it
mapped the file at its length and walked it there, a server's open cutting
it in the middle of that walk ending the reader, and until 2026-11-15 it
kept the length for its life, every slice spanning the pages past the
file's new end once a server had cut it. On Windows the reader maps the file at
its length still: its view refuses the cut (`ERROR_USER_MAPPED_FILE`), the
server's open failing by name until the reader is gone
([windows.md](windows.md)); its mapping is views laid end to end, which
only grow (`fs::windows::map`), and its own cut drops the database and its
views first (`cut_and_open`).

## Sanitizers

The crates whose `unsafe` code an app's or a page's pointers reach run
their tests under AddressSanitizer: `make sanitize`, CI's `sanitize` job
on x86_64-unknown-linux-gnu, is `cargo test -p fennec-ffi -p fennec-abi -p
fennec-core --lib --tests` built with `-Zsanitizer=address` on the
Makefile's `FUZZ_NIGHTLY`, the fuzzer's dated nightly, for the host's
triple, so build scripts and proc macros run uninstrumented (the nightly is
only here, in `fuzz-smoke` and in `fuzz.yml`), in the `sanitize` profile:
the test profile's checks -- debug assertions, overflow checks, the
standard library's preconditions -- at opt-level 1, as ASan's own
documentation advises. A report -- a read or write past a block, after its
free, a double free -- ends that test binary, failed, the others run on
(`--no-fail-fast`) and the run fails at its end. Three tests are skipped
(`SANITIZE_SKIP`): those held to the standard library's own Unicode, which
a nightly moves ahead of the pinned release's -- they fail on a new
Unicode by design, for the case tables to be written again (`case.rs`,
`tests/nocase.rs`), and say nothing of memory.
`fennec-ffi`'s `tests/bounds.rs` calls each function of the C ABI at its
edges -- a length of 0, a NULL with the largest length a `size_t` holds,
a buffer exactly as long as it says, a heap block of that length alone or
one whose bytes past the length change the answer if read, a vector
claiming more `f32`s than its block holds, a place past the parameters, a
handle no database holds, every mode, kind and status past the last -- so
a read past a block is a report rather than a wrong answer.

Every unsafe site of the three crates that the job's target compiles is
reached by a test it runs, checked by a probe never committed: each site
noted its number in a file the first time a process reached it, over the
same tests on macOS (`make sanitize`'s run, ASan or not, reaches the
same paths), and each Linux-only site by its macOS twin's path -- the
`posix_fadvise` a compact past the page cache asks where macOS asks
`F_NOCACHE`, the `fcntl` lock's struct, the CRC's SSE 4.2 path where macOS
takes the ARM one. What the job does not reach: Windows' sites (the
mapping in views, the lock's kernel32 calls), the browser module's
(`vector::simd` is safe Rust; `Rows::row` and fennec-wasm's exports are
wasm32's, which has no ASan, and run natively only in fennec-wasm's own
tests), the `flock` lock of a Unix that is neither Linux nor Apple's, and
the JNI functions, which need a JVM; aarch64's NEON kernels, prefetch and
CRC instructions run under it on Apple silicon (`make sanitize`), not in
CI's x86_64 leg.

Leaks are not looked for (`detect_leaks=0`): a leak is no undefined
behaviour, the engine's tests forget a database on purpose as a killed
process leaves one (`fs::tests`), and LeakSanitizer does not run on Apple
silicon, where the rest of the job is run again by hand. Nor does the job
hold the binaries' own unsafe code -- fennec-http's sockets, `poll`,
`getrandom` and file ACLs, fennec-server's signals and user switch,
fennec-shard's and the shell's -- which the clippy lint holds to its
comments alone; uninitialized reads (MemorySanitizer) and data races
(ThreadSanitizer), each a build of the standard library of its own; doc
tests; or what Miri checks of aliasing and provenance, which follows.
It runs for a pull request, a push to main, the schedule and a dispatch,
never for a merge group, where nothing waits for a check that is not
required. Its first step looks at the files a pull request or a push
changed against the commit it starts from and skips the tests -- the job
still reporting success -- where none is under `crates/`, the Makefile, a
manifest or the lock file, `rust-toolchain.toml`, `.cargo/` or `ci.yml`;
the schedule and a dispatch run them whatever changed. A pull request
merges past a red one (it is no required check, [above](#reruns)), and a
release waits for a green one at its commit (RELEASING.md).

Its first run, on an M-series Mac on 2026-11-15, found nothing: 1 000
tests, no report. Built at opt-level 1 they ran no longer than the
unsanitized debug build's: fennec-core's unit tests 54 s against 79,
`tests/all.rs` 198 against 258, the machine shared with other builds (a
load of 35 to 46 through the sanitized run); the build took 104 s. In CI's
test job the same binaries, unsanitized, take 3.5 minutes (60 s and 146
s), so the job, the nightly's install and the build with it, is bounded at
30 minutes and expected within 15. It restores the cargo cache as every job
of `ci.yml` does, saved by main's runs alone ([above](#reruns)), keyed by
the job and the nightly's date beside `Cargo.lock` and
`rust-toolchain.toml`: what it restores was built by that nightly with
AddressSanitizer's flags, the registry's crates among it, and never a
stable build's `target/`. The nightly itself is installed each run.

## Miri

The `unsafe` code that calls nothing outside Rust runs its tests under
Miri, the interpreter a nightly ships: `make miri` (`tools/miri.sh`), CI's
`miri` job, is `cargo miri test` on the Makefile's `FUZZ_NIGHTLY`, the
fuzzer's dated nightly with its `miri` and `rust-src` components (`make
miri-toolchain`). Where AddressSanitizer watches a compiled program's
blocks, Miri reads each step against the language's rules: a pointer used
past what it was made from or beside a reference that claims its place
(Stacked Borrows), memory read before it was written, a value no type
holds, two threads at one place with no lock between them, a block never
freed. A report ends the run, failed. It needs no CPU of its target, so
both legs run on any host, CI's x86-64 runner and a Mac alike:

- **x86_64-unknown-linux-gnu**, built with `-Ctarget-feature=+sse4.2`:
  fennec-core's CRC instruction, the lanes of `value::held` and
  `held_copy`, a graph's arena restored a share at a time, the number
  writers' unchecked digits and a stream's lists (`--lib` and `--test
  all`'s `changes::held_lists`), the codec, which the plan names though it
  holds no `unsafe` block; fennec-abi's reading of the vectors and lists a
  caller hands beside the JSON; fennec-wasm's exports, called natively as a
  page calls them, each buffer `fennec_alloc`'s own
  (`a_pages_buffers_go_through_the_exports`, whose loads adopt an image's
  index, `store::adopt_shares`); fennec-http's wipe, its run of `u64`s and
  each holder's drop (`--lib` and `--test wipe`, the tests named `wipe`);
  and fennec-ffi's C ABI, each function at
  its edges (`tests/bounds.rs`, as under ASan), `fennec_open` at what it
  refuses before it opens a file.
- **aarch64-unknown-linux-gnu**, built with `-Ctarget-feature=+crc`:
  fennec-core's own again where aarch64 writes its own -- the CRC
  instruction, `held`'s lanes, the NEON kernels held to the scalar strips.

The target feature is named to the build because Miri's CPU has none a
build did not name: detection at run time finds nothing, and the CRC's
table would answer where the instruction is what the test is for. Miri's
floats are the host's (`-Zmiri-deterministic-floats`): left alone it adds
an error in the last place to what Rust leaves unspecified (`powi`, the
transcendental functions), which the tests holding our numbers to the
standard library's bit for bit are written against
(`codec::tests::half_precision_roundtrip` takes 2^-24 from `powi`) and
which says nothing of memory. Every crate's tests run isolated -- no file,
no clock, no variable of the machine's -- but fennec-ffi's, which see the
clock (`-Zmiri-disable-isolation`): the native library asks the time a
schema is compared at.

*What it reaches*, of the 475 `unsafe` blocks and impls `tools/lints_check.py`
counts, 287 outside tests, examples, benchmarks and the fuzzer, found as
the sanitized tests' sites were, by a probe never committed (each site
said its number the first time a process reached it):

| Module | Sites | Miri runs a test through |
|---|---|---|
| fennec-core `crc.rs` | 3 | 2: the instruction on each target. Not its detection at run time on an aarch64 built without `crc`, which an interpreter's CPU never answers. |
| fennec-core `value.rs` | 9 | 6: `held` and `held_copy`, x86-64's lanes, aarch64's `reach`. Not aarch64's `copy_reach` (2), whose store is `vst1q_u8_x4`, an intrinsic Miri has no model of, nor wasm32's (1). |
| fennec-core `vector.rs` | 13 | 11: every NEON kernel's call, the arena's `set_len` after its shares. Not `prefetch`, an instruction written in assembly, nor `Rows::row`, wasm32's. |
| fennec-core `engine.rs`, `json.rs`, `num.rs`, `store.rs` | 4 | 4. |
| fennec-core `fs.rs`, `fs/release.rs`, `cache.rs`, `times.rs` | 41 | 0: the mapping, the times' among them, `fcntl`, `fstatfs`, `getrusage`, Mach's calls. Miri maps no file and calls no function it has no model of. |
| fennec-core `fs/windows.rs`, `fs/windows/map.rs` | 31 | 0: Windows'. |
| fennec-wasm `lib.rs` | 27 | 27, its tests' own 14 among them. |
| fennec-ffi `lib.rs` | 32 | 31. Not `fennec_open`'s write of its handle, which follows an open: the file is locked (`F_SETLK`) and mapped. Its read of the path and its write of the answer are reached by what it refuses first. |
| fennec-ffi `jni.rs` | 55 | 12, by its unit tests over a function table of their own. The rest need a JVM. |
| fennec-abi `lock.rs` | 8 | 0: `fcntl`, `flock`, kernel32. |
| fennec-http `crypto.rs` | 3 | 3: `wipe`'s view of a run as `u64`s and its two volatile stores (`crypto::wiped`), at every offset and length (`crypto::tests::wipe_zeros_the_run_it_is_given_and_nothing_beside`), through a file's frames dropped in place (fennec-archive's `seal::tests::frames_wipe_their_key_as_they_drop`) and through each holder's drop, read back by `tests/wipe.rs`'s own allocator, whose first form read a block's unwritten bytes, which Miri refused. |
| fennec-http, fennec-server, fennec-shard, fennec-wire, fennec-import, the shell | 61 | 0: sockets, `poll`, `getrandom`, signals, ACLs, the user switch. Seven call nothing outside Rust and are not run either: the box a feed sets once and reads with no lock (`OnceBox` in `fennec-http/src/replication.rs`, three), in a crate the run does not take, and the buffer a message's or an answer's length allocates (`zeroed` in `fennec-wire/src/proto.rs` and `fennec-shard/src/upstream.rs`), whose one test each builds 20 MiB a byte at a time and asks the allocator for a gibibyte or a petabyte, which an interpreter would take. |

*What it leaves out* is named in `tools/miri.sh`, each test with its
reason beside it, and falls under three heads. What Miri cannot run:
whatever locks or maps a file or asks the kernel, so every test over a
file; on aarch64 a graph's walk, which prefetches (`prfm`), and
`held_copy`'s lanes. What no test of a native build reaches: the browser
module's wasm32 paths, the JNI functions past their unit tests. And the
sweeps, which take an interpreter some hundreds of times what they take a
CPU: the CRC against its definition over 245 KiB (210 s interpreted for
aarch64 on an M-series Mac and 290 for x86-64, and its lanes are safe
code -- the `unsafe` is the call, which `the_published_values` makes), the
f32, f16, int8 and four-at-a-time kernels at every length to 70 over 10 to
30 rounds (past 240 s each), `held` and `held_copy` at every place of 79
lengths (past 600 s), five of the codec's and the JSON reader's (past
100 s each), the JSON reader's texts cut at every character through
every reader (about 900 s of CI's runner: the `json::` filter picked it
up when it was written, and the job's 7 minutes became 21, then ran past
its bound of 30), and a list of 100 000 strings read into a request's
budget of values (818 s there, about 8 ms an element, picked up by the
same filter). The test job runs those
compiled; for Miri a quick test of the same code stands in -- the sweeps'
own bodies handed a strip and its tail once
(`f32_and_f16_kernels_match_at_a_strip_and_its_tail`,
`four_at_a_time_is_one_at_a_time_at_a_strip_and_its_tail`), the lanes at a
block's ends (`a_block_is_held_through_the_lanes_as_its_components_answer`,
`a_block_is_copied_through_the_lanes_as_its_components_answer`) -- so a
new site of `unsafe` code Miri can run owes a test Miri finishes in
seconds, named in `tools/miri.sh`. A test whose size is a count sweeps
fewer of the same cases under `cfg!(miri)`, in the test itself, where the
full count says nothing more of memory: two the `json::` filter picked up
as they were written do, `an_escaped_surrogate_pair_is_one_character`
(10 816 characters compiled, 38 interpreted: a stride, and the ends of each
half's range), which took 409 to 518 s of CI's runner of 22 December 2026,
near half the job's 17 to 21 minutes, and
`a_string_is_read_as_rfc_8259_writes_one` (every ASCII character at every
place of six lengths compiled, six of them at two lengths interpreted), 76
to 100 s. A test over a file is split the same
way where part of it opens none: `fennec_open`'s one test was skipped
whole at first, and with it the only reads of that function's path and
writes of its answer, two of its three sites, which a review found. The
four calls it refuses before it locks anything -- no path, a NULL with the
largest length, no handle, a path that is not UTF-8 -- are a test of their
own (`an_open_is_refused_before_it_touches_a_file`), named beside the
skip; a path read one byte too long there, which the test job's build
passes, is Miri's report. A name there that no test bears any more
fails the run before any test of its crate is interpreted: a renamed test
is not left out in silence.

Its first run, on an M-series Mac on 2026-12-04, found nothing: 80 tests,
no report, in 208 s and, the machine busier, 246, the two libraries Miri
builds for itself 26 s each before them. CI's first (run 47387585434) took
8 minutes 17 seconds, the nightly's install 9 s of them and each library
23: fennec-core's x86-64 leg three and a half minutes, its aarch64 leg two,
the other three crates a minute between them. It is no required check, for
`sanitize`'s reason
([above](#reruns)) and one more -- Miri builds those libraries from sources
crates.io serves at each run -- and it runs as `sanitize` does: for a pull
request, a push to main, the schedule and a dispatch, never for a merge
group, skipping its tests where a change touches no crate, `tools/miri.sh`,
the Makefile, a manifest or `ci.yml`. Bounded at 30 minutes, expected
within 10: nothing is cached, the nightly, Miri and its libraries
installed and built each run, under a minute of it.
A release waits for a green one at its commit (RELEASING.md).

## Coverage

`.github/workflows/coverage.yml` runs weekly (Wednesday 03:41 UTC) and by
hand (`gh workflow run coverage.yml`), never on a pull request or a push. It
builds the workspace with `-C instrument-coverage` (the `llvm-tools-preview`
rustup component, not a crate: the workspace takes no dependency), runs
`make test`'s three Rust invocations, merges the counters with
`llvm-profdata` and exports them with `llvm-cov export`;
`tools/coverage_report.py` writes the tables, published as the
`coverage-report` artifact for 90 days (`coverage.md`,
`coverage-summary.json`) and in the run's summary: lines, regions and
functions per crate, and a second table, *Trust boundaries*, for the modules
that parse bytes from outside the process. It leaves out the doctests
(rustdoc's coverage is a nightly flag), the JS and browser tests, and the
PostgreSQL arm's `#[ignore]` tests, which need services the job lacks, so a
module those tests alone reach shows less than it has.

*The figure is information, not a gate.* No threshold is applied anywhere,
by the tool or the workflow: a percentage measures how much code ran, not
whether its behaviour is right, and a bar such as 85% would be arbitrary and
steer toward tests that execute lines without asserting anything. What
guards the boundary modules is their fuzz targets ([Fuzzing](#fuzzing)); the
report shows where a target or a test reaches little. The sanitized
tests and the interpreted ones are [above](#sanitizers).

*The boundary list is data at the top of `tools/coverage_report.py`*
(`BOUNDARIES`): each module with one line saying what untrusted bytes it
reads. The engine's load path is `store.rs` (`replay`, `replay_mapped`,
`adopt_index`) and `fs.rs` (`open`, `open_with`), each a file row with a row
beneath it for those functions' regions and the number that ran (the export
gives a function's regions, not its lines). A listed path that is gone fails
the tool, so a rename cannot drop a row; `python3 -I tools/coverage_report.py
--check-paths` checks it, and `tools/test_coverage_report.py` (CI's fmt job)
holds the tables' numbers. A new parser of untrusted bytes is listed there
beside its fuzz target.

## Secrets compared

A token, a mark, a MAC, a signature or a password is compared by
`fennec_http::crypto::ct_eq` alone, never by `==` or `!=`: those leave at
the first byte that differs, so the time an answer takes says how much of
a guess was right, and a guess can be grown a byte at a time. `ct_eq` ORs
every byte's difference into one accumulator, its lengths compared first
(a length is no secret here), and reads the accumulator through
`core::hint::black_box`: what is asked of it hidden, the optimizer cannot
end the loop at the first difference, as one it took for a comparison it
may (`bcmp`). `black_box` is a best effort, as its documentation says.
The loop compiles to what it was, vectorised, its one branch on the count
(aarch64, opt-level 3), and the accumulator's store and load are what is
added: five instructions a call out of line, two where `authenticate`
inlines it -- one `handle` call under the server's token traced in main's
build and this one (`make instr-compare EXAMPLE=rows MODES=token
TRACE=fennec_http::handle`'s binaries, `trace.py diff`), the program's own
code 15 399 instructions against 15 401, the allocator's and the system's
share apart, which a binary's identity moves. There were
three such loops, the same bytes for bytes -- `crypto::ct_eq`, fennec-http's
`constant_eq` and a copy of it in fennec-shard -- and one is left, which
every bearer token (the server's, the admin's, the replication token, the
router's `--token` and `/_metrics`'), the router's mark on a forwarded
request, the global entry's mark, a hook's signatures, an HS256 JWT's MAC,
the AEAD's tag, RS256's encoded message and SCRAM's server signature go
through. The router compared tokens with `==` in three places, none an
attacker could time -- a node's admin token against `--entry-token` as the
node is added, behind `--token`, and at the start one flag's token against
another's -- and goes through `ct_eq` there too: a rule without exceptions
is one a reviewer need not weigh. SCRAM's server signature is fresh each
exchange, so no guess grows by it; it goes through `ct_eq` for the same
reason.

`tools/secret_eq_check.py`, in CI's fmt job, holds it. It reads every
`.rs` file under `crates/*/src`, comments blanked, strings and characters
made literals of their length, and what each `#[cfg(test)]` is on left
out -- an item, a statement, a field, a variant, a match arm or an
argument, to its `;`, its `,` (an item's generics and `where` clause hold
`,`s of their own), its block's `}` or the bracket closing around it, and
all a `#![cfg(test)]` is inside -- the cfg read as Rust reads it,
`all(feature = "x", test)` a test's and `any(test, unix)` not. Each `==`
and `!=` is read with both operands whole, as Rust binds them: paths,
fields, calls, indexes, `?`, `::<..>`, macros, prefixes and the operators
binding tighter (`+`, `^`, `as`), a closure's parameters ending one. It is
refused where an operand names a value whose name holds `token`,
`secret`, `mark`, `signature` or `password`, or has `sig`, `mac`, `hmac` or
`proof` (or their plural) as a whole part between its `_`s -- inside a
word they are `signal`, `design` and `machine` -- a static's name among
them (`ADMIN_TOKEN.get()`). A type or a variant names no value, and a part
of an operand ending in `.len()`, `.is_empty()`, `.is_some()` or
`.is_none()` no secret's bytes; a comparison one side of which is literals
and constants alone is held to a value the binary carries, never to a
guess -- but a static read through a method is no constant, and an
operand the reader cannot read whole is never public. What is left and is
no secret -- a select list's marks, a schedule's time mark, the router
pool's tenant marks (a keyed hash of a name), a maintenance's tail number,
a snippet's window of tokens -- is in its `ALLOWED`, by file and the
comparison as written, with why and how many times the file has it: one
more of the same text is a comparison nobody weighed, refused, and one
fewer a stale pass, refused too. `--self-test` holds the reader to its own
cases, every shape below among them. It goes by names: a tripwire, never a
proof, and a secret under another name (`got`, `want`) is its reviewer's
to see.

The check's first form had blind spots its review found. It ended a test's
item at a `;` or a block alone, so a `#[cfg(test)]` field ran on past its
struct's `}` and blanked the code after it -- fennec-core's
`fs::windows::map::calls()`, `fs.rs`'s `thread_local!` and the end of
`FileSink::over`, fennec-http's scheduler `Queue` -- and read an operand
it could not parse (`x.parse::<u32>()? == token`, `S { .. } == token`) as
public; it took a static's SCREAMING name for a constant's, matched no
`sig`, `mac`, `hmac` or `proof`, and let a second comparison through by the
text of a first. Read now, none of that code compares a secret, and of the
crates' comparisons only the snippet's, read across its `+` as
`at + tokens == n`, reads otherwise. Reading operands whole costs the scan
its tokens: 2.6 s of a core over the crates' 8.4 MB where it was 2.2, a
comment or a literal with no newline blanked by a multiplication rather
than a substitution.

A primitive we write is held to its RFC's vectors, every one, each test's
count of cases held so none is skipped unseen: where the test writes its
cases, by the length its array's type states (a counter over such an
array could not fail, and none is kept); where a file holds them, by the
lines it read, each kind counted. SHA-256 is held to FIPS 180-4's
examples; HMAC-SHA-256 to RFC 4231's seven cases (`hmac_rfc4231_all`;
`HmacKey` with its message in parts too); PBKDF2-HMAC-SHA-256 to RFC 7914's
c = 1 and c = 80 000 (`pbkdf2_sha256_vectors`, the first 32 bytes of the 64
it asks: its first block, which no length asked after it changes); both,
where a key meets SHA-256's 64-byte block, which no RFC vector does, to
Python's standard library's -- HMAC keys and PBKDF2 passwords of 0, 63, 64
and 65 bytes, and salts of 60 to 63 whose INT(1) ends the inner hash's
second block or crosses into its third
(`hmac_and_pbkdf2_where_a_key_meets_the_block`, `hmac_pbkdf2_vectors.txt`,
the command printing every line in its header, the 64-byte key's HMAC
checked against OpenSSL's too): a key of 64 bytes is the padded block as it
is, and hashing it -- `>=` for the `>` in `HmacKey::new` -- passed every
RFC vector and fails this test alone; ChaCha20, Poly1305 and the
AEAD to RFC 8439's appendix A whole -- A.1's five block functions, A.2's
three encryptions, A.3's eleven Poly1305 tags with #5 to #11 the carries
and reductions 26-bit limbs get wrong, A.4's three one-time keys and A.5's
decryption (`chacha20_rfc8439_appendix_a`, `poly1305_rfc8439_appendix_a`,
`aead_rfc8439_appendix_a`, read from `rfc8439_vectors.txt`, each hex dump
of the RFC's text read as bytes and held to its own ASCII column as it was
made); HChaCha20, a sealed file's own key, to draft-irtf-cfrg-xchacha's
vector (`hchacha20_draft_irtf_cfrg_xchacha`), and the key it runs under --
HKDF-Expand's first block, one HMAC -- to RFC 5869's three SHA-256 cases
and the whole derivation to a vector computed apart in Python
(`the_file_keys_key_is_hkdf_expand`, `a_file_key_is_the_one_another_reader_makes`);
RS256 at each end of the keys
`RsaKey::new` takes -- 2048 bits with e = 3, 8192 with a 64-bit exponent --
and just past each -- 2047 bits, as many bytes as 2048, 8200, an exponent
of 65 bits -- refused,
every key and signature OpenSSL's, the commands beside the test
(`rs256_at_each_end_of_the_keys_it_takes`, `rsa_bounds_vectors.txt`), where
Wycheproof stops at 4096; ES256 to Wycheproof's (`tests/es256.rs`); and
SCRAM's client half,
fennec-wire's, to RFC 7677's exchange byte for byte, its nonce a parameter
of `Scram` so the RFC's can be given (`scram_rfc7677_exchange`). Each
vector is read from its RFC's text or computed by another implementation,
never written from memory, and every one passed as first run: no primitive
was wrong. RFC 4231's case 6 had
stood in the old test as "case 3".

Every primitive Project Wycheproof has a file for is held to every case of
it too. Six files of C2SP/wycheproof's `testvectors_v1/`, at one commit,
are committed unchanged in `fennec-http/tests/wycheproof/` with their
licence -- its README names the commit, each file's SHA-256 and how one is
updated: on purpose, in a change of its own, never in passing -- and run by
`tests/wycheproof.rs`; ES256's is `tests/es256/`'s. ChaCha20-Poly1305's 325
(`aead_wycheproof`): a valid case sealed gives its ciphertext and tag and
opened gives its message back, Poly1305's edge cases of a one-time key's
limbs, carrying sums and the final addition among them; the 60 tags with
bits changed are refused, the bytes left as they came, and the 9 nonces
not of 12 bytes by the type the primitives take, `&[u8; 12]`.
RSASSA-PKCS1-v1_5 with SHA-256's 776, at 2048, 3072 and 4096 bits
(`rsa_pkcs1_sha256_wycheproof_2048` and on), each key read from its JWK as
`--jwt-keys` reads one: the 24 valid verify, those of three e = 3 keys
among them, and the 749 invalid are refused -- forged paddings, BER
encodings, lengths up to 2^64 - 1, other hashes, PSS, and signatures of 0,
1, 2, n - 1, n, n + 1 and no bytes. `RsaKey` makes the message's encoding
and compares it whole, as RFC 8017 verifies (8.2.2), so none of a padding
a lenient parser would read -- where an e = 3 key lets anyone forge
(Bleichenbacher, 2006) -- is read at all. HMAC-SHA-256's 174
(`hmac_sha256_wycheproof`): keys of 16, 32 and 65 bytes, tags of 256 bits
and of 128 as the router's and the entry's marks are cut, each compared by
`ct_eq`. PBKDF2-HMAC-SHA-256's 60 (`pbkdf2_sha256_wycheproof`), passwords
of 0 to 257 bytes, UTF-8 or not: a case asking 16 or 32 bytes is held to
them all, one asking 42, 64 or 65 to its first 32 -- block 1, all
`pbkdf2_sha256` makes, the bytes past it made from an INT(2) or INT(3)
nothing in fennecdb asks for. An `acceptable` case is held to an answer
chosen for its kind, never let go either way, and a kind the files did not
hold fails its test until one is chosen. They hold one, `MissingNull`, an
RSA DigestInfo without the NULL parameters of its algorithm: refused, as
RFC 8017's EMSA-PKCS1-v1_5 writes the NULL for SHA-256 (9.2's note 1, and
appendix B.1's exception to SHA-2's parameters being left out) and its
verification compares encodings; Wycheproof calls such signatures invalid,
taken by some libraries for old signers' sake, and an RS256 token is an
identity provider's of today. Each test names every case answered
otherwise at once, never only the first, and holds its count of cases to
the file's `numberOfTests` and each result's to what the file held.

Every case agreed as first run: no primitive was wrong. Mutations show what
the files hold: an RSA encoding judged by its first two bytes and its hash
alone, as a parser finding the hash would judge it, is taken in 182 or 183
cases of each file, each named; a tag compared on 15 of its 16 bytes in
12; Poly1305's carry into h1 at a block's end dropped fails 255 of the 256
valid. One step neither RFC 8439's appendix nor Wycheproof's file reaches
is Poly1305's last carry, h0's into h1 once h4's overflow is folded back in
as 5: dropped, every vector of both still passed. It is reached where the
sum before s is added is j * 2^26 + i, i from 0 to 4, held as that plus p,
so a key and a last block solved for each other give it at once; four
such, their tags a big-integer Poly1305's and OpenSSL's alike, hold it
(`poly1305_last_carry`). The six files are 1.16 MB, included in the test
binary; their tests take 2.5 s of a core in `cargo test`'s build on an
Apple M1, 1.6 s of the clock beside each other: PBKDF2's 58 cases of 4 096
rounds and one of 80 000 are 1.6 s, the RSA files 0.8, the AEAD's and
HMAC's 0.01.

Every primitive ring has is held to ring too, over inputs no list of
vectors names: `crates/fennec-bench/tests/crypto_ring.rs` draws them from a
SplitMix64 seeded with `FENNEC_RING_SEED` (default `0x2026_1219_f3cc_0001`)
and the family's number, and checks both ways -- each side computing what
the other did, or checking what the other made, and refusing it changed.
SHA-256, whole and in parts at every length around a block's (20 000
cases); HMAC-SHA-256 with keys of 0 to 200 bytes and its tag checked by
ring, a bit of it flipped or it cut short refused by both (10 000);
PBKDF2's first block at 1 to 64 iterations and one in ten past 1 000, its
output checked by `pbkdf2::verify` (600); HKDF-Expand's first block, as a
sealed file's key is made, and after Extract (10 000); ChaCha20-Poly1305
sealed by each and opened by the other, then refused with its tag, its
ciphertext, its nonce, its aad or its key changed, ours leaving the bytes
as they came (8 000); RS256 at 2048, 2056, 2560, 3072, 4096, 4100, 5000,
6144 and 8192 bits and exponents of 3, 17, 65537 and 2^32 - 5, signatures
ring makes as the test runs with the keys it signs with (16 a key, five
keys of 2048 to 4096 bits) and OpenSSL's for the rest (five a key, made
once by `crypto_ring/rsa.mjs`: ring makes no RSA key, and signs only with
2048, 3072 or 4096 bits and an exponent from 65537), each refused by both
changed eleven to thirteen ways -- a bit of it or of the message, n - s,
s + n where it fits the modulus's length (OpenSSL's 45 give 16, a floor
the test holds), cut at either end, a zero before it, 0, 1, n - 1, n, random bytes,
another key's; ES256 with 16 keys ring makes and 256 signatures, `(r, n - s)`
taken by both (JWS asks for no low S: security.md's open question 4) and
thirteen changes refused by both, a bit of the key's among them. An
exponent past ring's 33 bits, which `RsaKey` takes to 64, is the one
place the two answer apart by design: held as such, no signature compared.
`FENNEC_RING_SCALE=N` runs N times the cases; the defaults take 14.6 s of
a core in a debug build on an Apple M1, 6.3 s of the clock beside each
other, and CI's clippy job runs it beside `joins_sqlite`, the bench crate
being where a crate from outside may be named (`tools/deps_check.py`). It
lives there and not in fennec-tls, which takes ring already, because
fennec-tls's tests reaching fennec-http, which takes fennec-tls behind
`tls`, would build fennec-tls twice for its own unit tests wherever the
workspace turns that feature on. HChaCha20 stays on its vector: ring does
not expose it. ring's randomness is its own (its fixed-randomness helpers
are deprecated), so a failure names its case whole in hexadecimal. The
mutations it was tried with: a 64-byte HMAC key hashed (`>=` for `>` in
`HmacKey::new`) fails HMAC's, PBKDF2's and HKDF's; the AEAD padding a
16-byte multiple with 16 zeros fails the AEAD's; `RsaKey::new` refusing e
= 3 fails RS256's at its OpenSSL keys of e = 3, which no Wycheproof file
holds past one case; a 65-byte ES256 signature read by its first 64
fails ES256's. Dropping the Montgomery product's last subtraction in
`RsaKey::mont` failed nothing at the default scale: no draw reached a
product whose answer it changes.

## API baselines

`fennec.h`, `web/fennec.d.ts`, `web/client.d.ts`, `web/schema.d.ts` and
`integrations/react/index.d.ts` (the last two since just before 1.0: 47
exports of `@fennecdb/web/schema` and five of `@fennecdb/react` were in no
dump, and a break there passed unseen), the flags and exit codes of
`fennec`, `fennec-server` and `fennec-shard`, and the metrics the server and
the router serve are held to the dumps in `integrations/api-golden/` by
`tools/api_compat.py` (`make api-check`; CI's `test` job runs it as a step,
this checkout's copy and main's, BREAKS read from the pull request's as
data, as `tools/openapi_compat.py`'s are; the fmt job runs the checker's own
tests). The dumps always are what the sources dump to: a dump that is not
fails, saying `make api-golden`, so an addition is committed with its dump
and a later pull request cannot remove it unseen. The pull request's dumps are compared with main's, dump against
dump: every entry of main's is in the pull request's, unless a `BREAKS`
entry names that difference, which also catches a dump edited smaller by
hand. An entry names one change: the surface, the symbol, the kind of
change and the digests of the declaration before and after (the failure
prints the entry to paste), so it approves no other change of that symbol.
What 1.0 changes is the rule for `BREAKS`: `integrations/api-golden/frozen.json`
says `null` until `python3 tools/api_compat.py --freeze 1.0` (once, at the
tag; it needs the dumps current and no entry for a release not made), and
until then an entry's release is `"1.0"`; after it, a break is a major
version above the frozen one, and `make version` refuses 1.0.0 or later while
the baselines are not frozen. *What grew is a minor's.* A declaration, its
heading or a member changed so that every caller goes on compiling -- an
aggregate more in `Aggregate`, an option of `require()`, a member of a batch
line's answer, a parameter widened -- is "changed" to a scanner that compares
text, and an entry for it that named 1.1 was refused: of 41 ordinary additions
tried under the frozen rule 30 were, 20 of which broke no caller, and the only
way in was an entry saying 2.0, which is false. So an entry of a later minor
is taken where its change is one of those three and its reason starts with
`grows: ` and says what was compiled (`grows: 'stddev' joins Aggregate;
web/types/usage.ts and the docs' examples compile`), the word alone being
refused. The scanner takes the word on trust, and review reads it: a return
widened, an option made required or a union's case dropped is no growth,
whatever it is called; a union an answer holds that gains a case is, a caller
having been told that one may
([compatibility.md](compatibility.md#the-frozen-surfaces)). What is removed,
reordered or made of another kind, and every change of the header, the CLI
and the metrics, takes no such entry
(`test_a_minor_takes_a_declaration_that_grew_and_nothing_else`). Nor does an
overload dropped beside one added, which a count of them took for one that
changed: the one that grew keeps its parameters' names, a call leaving out
what comes after them, and where none that came is so, one was removed
(`test_an_overload_dropped_beside_one_added_is_no_growth`). One of other types
under the same names is review's to see. A candidate of 1.0.0 is written without the
freeze (`tools/version.py`'s `guard`): by semver's order `1.0.0-rc.N` comes
before 1.0.0, it carries no promise, and the freeze is the 1.0 tag's own
step, so what holds a candidate's API is this check on its commit; a later
version's candidate (`1.0.1-rc.1`, `1.1.0-rc.1`) comes after the freeze and
is refused without it, as its release is. Refusing a candidate until the
freeze was the alternative: the baselines would have been frozen before
the first candidate, and a break a candidate then showed to be needed
would have been a major version above 1.0. The header is read
as macros (one under an `#if` carries its condition) and prototypes (return
type, each parameter's type and name, in order; whitespace and comments do
not count). The `.d.ts` files are read by
the checker's own scanner, not by `tsc`, so the check needs no `npm ci` and
runs as plain Python: every export is a record, a class's, interface's,
enum's or namespace's members are grouped by name, and a declaration is
compared as written, so any change to one -- narrowed parameter, widened
return, optional member made required, overload dropped or reordered --
fails, and a harmless widening is named in `BREAKS` too, a minor's from 1.0
on. Overloads are held
in the order written, since the first that fits is the one resolved; one
added anywhere passes. What the scanner does not know it refuses with exit 2,
never skips: `export { a as b }`, `export * from`, `export default`, a
namespace sharing a name with a function or class, and in `fennec.h` a
`typedef`, `struct`, `union` or `enum`, a function-like macro and a
prototype under an `#if`. A change that needs one of them teaches the
scanner in a pull request of its own first, because main's copy of the
checker judges the next pull request and would refuse the form. It cannot see a type's meaning through the names it uses,
a non-exported helper's body, or a new required member of an interface a
caller implements, an overload added in front of another; `make types-check` holds that the declarations still
compile and match `web/fennec.js`. The SDKs' dumps need outside tools
(Kotlin's binary-compatibility-validator, swift-api-digester, .NET's
PublicApiAnalyzers, `apidiff`) and come in 1.0.x.

The CLI's and the metrics' dumps (`cli-<binary>.json`,
`metrics-<binary>.json`) are the binaries' own, made by each binary's
crate's `tests/api_golden.rs` (fennec-server's `tests/api_dump.rs` holds
how, for the three) and held there byte for byte under `cargo test`, which
`make test` runs in every leg of the required `test` job; the checker reads
them and never makes them, and `make api-golden` has the tests write them
into `target/api-golden` (`FENNEC_API_GOLDEN`) for `--write --built` to
judge and copy. A command's flags are the dash-led words of its `--help`
that its parser takes, each asked of the binary: `<flag> --help <no such
flag>` is refused naming the flag where the parser does not know it,
prints the help and exits 0 for a switch, and is refused where the flag
takes a value, which `--help` is not -- so a probe never runs
the binary, and a flag's arity is the parser's, not the help's words. Each
flag of a command is then asked as the value of one that takes any, and must
be refused so ([below](#what-a-binary-is-given)): the test fails for one a
help's options do not list, which would be taken for a value.
That holds because every binary and subcommand reads its whole command
line, refusing a flag it does not read or a value missing, before it
makes, opens, reads or locks anything a flag names: the router opened
`--audit`'s file as the flag was read, so its probe left a file named
`--help`, and the router, the backup family and `fennec mcp` read
`--tls-ca`'s. The shell's subcommands go further: every refusal of the
line -- the arguments, a flag the command needs, a URL, a token not given,
a sealed backup's key -- comes before a file a flag names (`--tls-ca`'s,
`--key-file`'s) is read or a lock is taken, held by fennec-cli's
`every_refusal_comes_before_a_file_a_flag_names` beside an unreadable
`--tls-ca` or `--key-file`; only whether the file a backup or a restore
writes is there already (2 without `--force`) is asked under its lock, so
nothing makes it between the asking and the rename. The router reads its
CAs and opens its audit log before it starts tracing, as fennec-server
does. Each probe runs in an empty directory of its own, which it
must leave empty, and its answer must carry no system error (`(os
error`, a file named `--help` read). A command reads, and its help names,
its own flags alone: `fennec key`, `verify` and `prune` shared `backup`'s
parser and help, so each took and ignored the family's eleven flags and
the dump froze them. The subcommands are those the helps name (`fennec
import ...`), found from help to help. A literal in the crate's sources
that is a flag's whole spelling and no help shows fails the test, so no
flag is taken unseen by the dump; `fennec-server`'s `--follow-<option>`
flags, made at run time from fennec-import's `args::OPTIONS` where no scan
sees them, are held to that list instead, each a flag of the server's help
and dump taking a value, as `fennec import`'s are. Removing a flag, or
turning a switch into a flag taking a value or the reverse, is a break;
the words of its help line are not held, so a value read in other units is
not seen. The exit codes are each binary's `exit::Code` (`src/exit.rs`)
with its meaning: every exit goes through `exit::now` or a subcommand
returning a `Code`, and the test refuses any other way out of the process
in the crate's sources, read as tokens with comments and literals aside
-- `std::process::exit` or `abort` by any path (spaced out, `r#exit`), a
`use` taking either in under any name, or `process`'s every name (`*`), or
the module under another (`process as p`, `{self as p}`), an `ExitCode`,
the binary's `main()` returning a value (an `Err` exits 1 with no `Code`),
each seeded in fennec-cli's `every_way_out_but_exit_now_is_refused` -- and
a variant `Code::ALL` leaves out. Its lexer is the literal scan's
(`api_dump::not_code`): every comment, string and char form Rust has, a
nested `/* */` and a raw byte or C string (`br#"..."#`, `cr"..."`) among
them, which it once read as a plain string, an exit after one unseen. The scheduler hands the server a failure
(`fn()`), never a number, so no code is decided outside it, and
fennec-server's `a_scheduler_s_failure_ends_the_server_with_1` holds that
stop to 1, a file's server and a node's, through a test build's fault
(`FENNEC_TEST_SCHEDULER_PANIC`) behind the `test-clock` feature, which
`tools/release_features_check.py` and release.yml's `+test-clock` check
hold out of a release: no failure a release can meet ends that thread on
demand. Behind `debug_assertions` it was live in every debug server
(`cargo run`, the web tests'), and `cargo test --release` waited for it in
vain; built without the feature a server reads no such variable
(`a_build_without_test_clock_has_no_scheduler_fault`), and CI's `test` job
runs the test built with it, by name. A code means what the code
does: 2 is a line refused before anything ran, 1 the work failing. A script
piped to the shell exits 1 where any of it failed, once it has run to its
end; a session typed at a terminal exits 0. `fennec types` exits 1 for a file
it cannot read or parse and an `-o` it cannot write, as the shell does for a
file it cannot open, and 2 for an `-o` that is a database; `fennec key` 1
when the system gives it no randomness, as for a key it cannot write;
`verify`, `prune` and `restore --tenants` 1 for a root they cannot read or
that is none, as for one archive; and the router 2 for a lock file it cannot
make, as for a directory it cannot open, keeping 1 for a lock another holds. A
code removed or its meaning reworded is a break; one added grows the dump. The metrics are the
families the binaries' scrapes show, each with its type and every label a
sample carries (a histogram's `le` aside), over configurations that between
them show every family: a file's primary with `--hooks`, `--mcp`, a
schedule and `--replication-token`, its replica once in contact, and a
`--dir` node replicating; a router with `--replicas` and `--auto-failover`
over a node in a region taking leases and a node it cannot reach, and its
standby. A family with no sample fails the test, its labels unknown, and
the server's test holds every `fennec_` literal of fennec-http's,
fennec-server's and fennec-shard's sources to a dump (`fennec_router_` the
router's, every other the server's), refusing a name built at run time:
a family a configuration does not show, or a new one, fails there. A
metric removed or renamed, its type changed, or a label of it removed or
added is a break; a metric added passes. A label added passed until just
before 1.0, a selector naming the labels it had still matching -- but a rule
that divides one metric by another, or holds each series to a bound, goes by
every label: `fennec_cgroup_memory_bytes / fennec_cgroup_memory_limit_bytes >
0.9`, which `deploy/alerts/` ships, said nothing at 95% of the limit once the
first had a label the second had not (promtool). No metric had ever gained
one, 58 of the server's 77 having none, so the promise cost nothing to make: a
new dimension is a new metric, beside the old one.

## What a binary is given

**A command line and its variables are read as they were written, or
refused.** `fennec_abi::given` reads them for the three binaries alike -- in
fennec-abi beside `lock`, which each links in every build -- and every refusal
is a line and exit 2, before a database is opened or made, and before any
other file the line has the start make: `fennec-server` opens `--audit`'s log,
and starts the exporter's thread, once the whole line is taken, as the router
does, where a line refused for a later flag had left a log. What only the disk
can say, a `--dir` that is a file or an archive's directory that cannot be
made, comes after. What a start as root hands over (`user::start_as`) comes
before most of them; it makes nothing, and the next start hands over the same.
From 1.0 a flag or a value taken is taken for good
([compatibility.md](compatibility.md)), so what was taken for something else
than it said was refused before it.

- *A variable is its text, or refused* (`variable`, `secret`, `token`).
  `std::env::var(name).ok()` reads one that is not UTF-8 as one not set, and
  each of these was a door left open or a copy in the clear: a
  `FENNEC_HTTP_TOKEN` or `FENNEC_SHARD_TOKEN` of raw bytes, a
  `FENNEC_KEY_FILE`, an `AWS_ENDPOINT_URL` whose archive went to AWS. A reader
  that takes a function of several (`Bucket::open`,
  `trace::Options::settings`, `Url::parse`) is handed `given::reading`'s. They
  are read after the arguments and a probe, each where its flag was not given:
  `--version`, `--help` and a container's `--ping` inherit a server's
  environment and use none of it. The host's name in a lock file or a claim is
  a label, and is not held to it. A token is held to what a request can carry
  as well ([access.md](access.md#empty-tokens)).
- *An argument that is not text is told by its place* (`arguments`): the flag
  it follows, or its number, where `std::env::args` panicked with it whole.
  Its bytes are not said, nor a word before it that is not spelled as a flag:
  `--jwt-secret "$(openssl rand 32)"` would have put the secret in a journal,
  and `fennec import postgres://app:p\xe9@db/app` the password.
- *A flag is no other flag's value* (`value`): `--http-token $TOKEN
  --http-read-only` with TOKEN unset made a token of that name and served
  writes, `fennec import ... -f $OUT --dry-run` imported into a file named
  `--dry-run`. Only a word that is one of the command's own flags whole is
  refused, since a random token, a file or a statement may begin with a dash;
  the shell's `-c` is left out, `-c -V` being a statement, and its page says
  to quote what it is given. Which words are flags is read off the help's
  option lines (`lists`; the backup family's off its own `reads`), rather than
  kept as a second list: the dumps ([above](#api-baselines)) hold the help to
  the parser.
- *A flag that holds one thing is refused a second time* (`again`), by a
  table in each binary, `HOLD_ONE`, the flag and why. Of a second `--policy`,
  `--hooks`, `--jwt-keys`, `--tls-ca` (in every binary that dials),
  `--archive-to`, `--restore-from`, `--http-cors` or `--studio-connect` the
  first was dropped, of a second `--audit` the second. *The later of any other flag is
  taken*, on purpose: the kit's units put `$FENNEC_NODE_FLAGS` after their
  own flags, and examples/collab's cluster a node's after the cluster's, so
  a rule refusing every repeat was not taken. `--jwt-secret` and
  `--jwt-secret-file` replace each other so, and a token's second value its
  first. The shell's `-c`, one flag of two spellings, is refused a second time
  by its own arm, and so are `--follow-table` and `--follow-where`, `fennec
  import`'s `--table`, `--where` and `--source-where`, and a word past the
  shell's file (`fennec app.fennec 'get docs'`, which made a file so named).
- *A file or an address that is none is refused with the line* (`filled`,
  `on_disk`, `fennec_http::Listen::malformed`). `--dir ''` served the
  directory the process stood in; an empty `--file` or `--directory` left
  `.lock` made, and an address with no port or an empty name of `--follow`'s
  the database, each with another exit code. `:memory:`, SQLite's name for a
  database in memory, was a file so named -- a test suite moved over from
  SQLite would have kept its rows from one run to the next -- and is refused
  by the servers, the shell, `fennec mcp --file`, `fennec import --file` and
  the native library's `fennec_open`, in the same words, so a 1.x may still
  give it that meaning; a file so named is reached by its path,
  `./:memory:`.
- *A secret's file is its secret, or refused* (`unmarked`): a byte order mark
  before the text, which Windows PowerShell's `-Encoding utf8` writes, Notepad
  can and few editors show, was taken into a JWT secret or a hook's, which
  then verified nothing their senders sign, and nothing said why. Refused
  naming the file -- of a hook its line, which never says a word of itself --
  and not passed over, since a secret made from such a file elsewhere may hold
  the mark; a set of hooks a node kept is read as it was taken. A PEM file's
  mark is passed over instead (fennec-tls's `read_file`): PEM lets text stand
  before the first `-----BEGIN` line, which the mark hid, so that a `--tls-ca`
  bundle's first CA was trusted by no dial.
- *A number is read as written, or refused naming its range* (`mib`,
  `seconds`, `duration`, and `mcp::rows` for the two that take an agent's
  rows): MiB shifted into bytes past 2^64 kept their low bits, so 16 EiB and 1
  was a ceiling of 1 MiB; seconds past an `i64` of milliseconds kept an
  `Idempotency-Key` for no time, and as the router's `--upstream-timeout` or
  `--fanout-timeout`, past what a clock holds, were a panic at each request to
  a node and no answer; and `7ü`, cut a byte before its end, was a panic.
  `--call-rate` and `--mcp-calls-per-sec` past 4 294 967 295 are that many,
  which no caller reaches.

Each binary's own tests hold it: `tests/start.rs`, `tokens.rs` and
`version.rs` in fennec-server, `listen.rs`, `tokens.rs` and `version.rs` in
fennec-shard, `api_golden.rs`, `tokens.rs`, `mcp.rs` and `version.rs` in
fennec-cli, and `given`'s unit tests the reading itself.

## Security policy

`SECURITY.md` is what a reporter and an operator act on, so it is held to
the tree by `tools/security_md_check.py`, in CI's fmt job beside
`tools/secret_eq_check.py` (its fixtures: `tools/test_security_md_check.py`).
It fails on a `--flag` the file names that the argument parser of the binary
it says it of does not read (`"--flag" =>` in fennec-server's, fennec-shard's
or fennec-cli's sources, outside comments and the `#[cfg(test)] mod`; any of
the three where no binary is named near the flag), a path or a
link's anchor it names that is not in the repository, a primitive of its
list of in-tree cryptography whose function is gone (or one the file stopped
naming), a missing "Supported versions" section or acknowledgement in working
days, and a missing "A security release" section in `RELEASING.md`. It
also searches `SECURITY.md`, `crates/*/src` and `site/content/docs` for
phrases once true and since false -- `no TLS` first, which fennec-tls made
untrue and which a comment, a help text and a page went on saying -- outside `ALLOWED`: the messages a build made without
the `tls` feature gives, each an entry with its reason, an entry that finds
nothing refused. It prints how many things it checked of each kind (332 when
written: 26 flags, 47 paths and anchors, 7 primitives, 249 files searched,
3 promises) and fails when any one kind is zero, not only the total: the
files searched alone would let a file stripped of every flag, path and link
pass. Each primitive's needle is its own declaration (`pub fn sha256(`), so a
test function of a like name does not hold it. What a line scan cannot tell
is in the tool's header.

The same program holds the threat model,
[security.md](security.md#the-boundaries), and SECURITY.md's decision on an
outside audit -- "no outside audit has been made", linked to
[its section](security.md#an-outside-audit), a sentence claiming one
refused. It reads the table of boundaries row by row: an enforcing item,
`path::item`, defined at its path outside the test module (a method's
type defined or implemented there); a cited test a test at its path that
CI builds and runs -- a Rust `#[test]`, never `#[ignore]`d, its file a
`mod` of `tests/all.rs` or a `[[test]]`, a JS `test(` by its title, a
Python or shell test by its name; each row a test or the words "no test";
15 rows at the least, the plan's G2; every link read from `docs/design/`.
A Rust item or test, and a primitive's needle, is found in code alone:
`tools/secret_eq_check.py`'s reader blanks the comments, strings and
characters (nested block comments, raw strings and a lifetime told from a
character, as Rust reads them) and every item a `#[cfg(test)]` is on, and
the declaration is anchored where Rust's grammar puts an item -- after a
`{`, `}`, `;` or an attribute's `]`, then its visibility and qualifiers.
Until then it matched `fn|struct|... <name>` anywhere before the test
module: a row citing a renamed item passed while a comment or a string
named it, and in the 102 Rust files the table cites that pattern matched
189 places in comments, strings and test-only items and 155 in types and
generics (`&'static str`, `*const T`, `<const N: bool>`), none of them a
cited item's only mention, so the counts are unchanged; and it missed a
`static mut`. Lexing alone would leave the types, and anchoring alone a
block comment or a raw string spanning lines; the reader was there,
tested by its own self-test. What the check proves is that each name
exists where its row cites it, not that the test exercises the boundary
or would fail without its enforcement: that is the row's claim, and the
reviewers' to judge ([security.md](security.md)).
It runs in the one step it ran in, a sibling program buying nothing but a
second line in CI: the threat model's paths, anchors and flags are read
by SECURITY.md's own functions. When the table was written it counted 825
things (41 boundaries, 141 enforcing items, 107 cited tests, 175 of the
threat model's paths and anchors, 18 of its flags, 4 promises), and named
the 9 rows saying "no test" on a line of their own, as it does on every
run: what no test proves is listed, never passed over. After the internal
review's fixes (#677, #678, #679) were written into the rows it counts 937
(41 boundaries, 175 enforcing items, 160 cited tests, 182 of the threat
model's paths and anchors, 20 of its flags, 4 promises) and names 10: a
release's provenance left the list, its jobs' permissions now held by
`tools/workflow_check.py` and its files' attestations by
`tools/release-verify.sh`, each with its tests, and two rows joined it
for what the review found no test of (a forged `Commit`'s end on a
PostgreSQL stream not proven; the system's randomness answering
nothing).

The policy itself: 0.x has no advisories, CVEs or patch releases, a fix
lands on `main` and the pull request says which releases had the bug; from
1.0.0 the latest 1.x minor and the previous one for 6 months after the next
ships, a `release/1.N` branch cut when a backport needs one, a report
acknowledged within 3 working days. The steps are `RELEASING.md`'s "A
security release", written and not yet rehearsed.
