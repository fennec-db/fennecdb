# The native library and sync

The long form of the invariants [crates/fennec-ffi/CLAUDE.md](../../crates/fennec-ffi/CLAUDE.md) and [crates/fennec-abi/CLAUDE.md](../../crates/fennec-abi/CLAUDE.md) list under *The native library and sync*: `fennec-ffi`, the sans-IO sync core and the scenario file both sync runners are held to. Each section below is a paragraph moved word for word from CLAUDE.md, which keeps its rule in a few sentences and links here; "above" and "below" in them refer to the order the invariants had there, which [README.md](README.md#the-original-order) lists.

## The native library

**An app keeps its database through `fennec-ffi`.** The engine as a native
library -- a cdylib and a staticlib, zero dependencies, its header
`include/fennec.h` written by hand and held to the exports by a test -- for
the Swift (`integrations/swift`, `Package.swift` at the root since SwiftPM
fetches a package by its repository), Kotlin (`integrations/kotlin`) and
Dart/Flutter (`integrations/dart`) bindings -- Maven Central's
`com.fennecdb:fennecdb` and `com.fennecdb:fennecdb-android`, Kotlin package
`com.fennecdb`, the JNI symbols `Java_com_fennecdb_FennecNative_*` with it.
A text is answered through
`fennec-abi`, the code the browser module answers through too -- prepare,
the exact pass, the block, the answer's JSON, the change notice -- so a page
and an app get the same bytes; out of the module's crate the optimizer at
`opt-level = "z"` kept those functions out of line (+762 bytes), and
`#[inline(always)]` left the module 161 bytes larger and 216 smaller in
brotli. A handle is a number into a table of `Arc`s, never a pointer: a use
after close finds nothing, and a call holds its database while it runs. A
read takes the shared lock -- a long one only to pin what it reads, and
reads with none held, as a server's does (`Database::pin`; a text of
several reads is one pin) -- a write the exclusive one, a lone `create
index` or `compact` runs beside the database (`Database::maintain`), and a
write's fsync runs once the lock is let go (`Database::flush`'s
`Durability`, a failure to `Database::fail`), as a server's do. Every call
runs under `catch_unwind` and returns a code -- an `Error`'s kind 1-10, 14
(`FENNEC_UNMET`) or 15 (`FENNEC_QUOTA`), or `FENNEC_PANIC`, `FENNEC_MISUSE`,
`FENNEC_LOCKED` -- with the error's JSON, so
the library is built in the `ffi` profile, which unwinds. A pointer handed
over with a length is read for that length, and a NULL with a length is
refused as misuse wherever one goes -- text, the vectors and an event's
bytes alike (`text`, `bytes`), naming what it found null. Up to 0.2.0 the
vectors and an event's bytes read one as none (fennec.h said so), so a C
caller's bug was taken as no data: a stream's piece lost, an event in it
with it, whose change a later change's `seq` then passed over, the replica
missing it until its next seed; a vector parameter left null for a `put`
to store. No binding hands one over -- Swift a buffer's base and count,
Dart at least a byte, JNI a `Vec`'s -- and `tests/bounds.rs` holds the
refusal ([compatibility.md](compatibility.md#what-10-refuses-that-v020-took)).
So is a bit `fennec_open` does not know (`no fennec_open flag 0x8`), as an
unknown schema mode and sync event already were: a 1.x will add a flag, and
a library that took every bit would answer as if it kept the promise.
`params` is a JSON array or refused (`json::PARAMS_LIST`), a value for each
place the text names and none besides but an empty list (`fennec_ql::held`,
[fennecql.md](fennecql.md#parameters-counted)): an object was `$1`'s value,
which no row's `a` equals, so `del docs where a != $1` took them all. A panic leaves
the database as a failed write does, as a server's does
([engine.md](engine.md#blocks)): the lock it poisoned is taken as it
stands, and the write side is `fennec_abi::held::Writing`, which puts back
a block left open between statements -- `run_text`'s, a sync's `remake`
-- before the lock is let go and the next call takes it. `<file>.lock` is
held while a file is open (a checkpoint renames a new file over the
database, which a lock on it would not survive): a second open, here or in
an app extension, is refused -- by a record lock (`fcntl`'s `F_SETLK`), the
process's, and a list of this process's lock files; on Windows by
`LockFileEx`'s over one byte ([engine.md](engine.md#single-writer)). An `flock` was the open
file's, which a child spawned meanwhile shares until its exec: a close and
an open again beside a thread spawning children were refused 48-66 times
in 3 000, and once in CI's `swift test`, whose servers start beside the
other tests. Every write is fsynced unless
`FENNEC_OPEN_NO_SYNC`; `fennec_flush` is `Database::write_out`, the buffer
written with no fsync; `fennec_close` saves a graph once the file grew three
times its record since its last save, and syncs. A handle opened so writes
its buffer behind the lock as a server does (`Native::after`, `behind`):
`Database::write_behind` is asked after every write no fsync follows --
what a sync applies from its server, on either kind of handle, among them
(a fsynced handle so asked then hands over at a block's start, as a server
written behind does) -- and what it hands back runs once the lock is let
go, a failure the call's error and `Database::fail`'s, so the writes stop. Written under the
lock as it outgrew a mebibyte, a read by id beside texts of 1 000 128-dim
rows waited 0.24-0.25 ms p50, 2.30-4.44 at p99 and 12.9-61.3 at most, read
267-296k times a second beside a writer's 640-705k rows; behind it,
0.14-0.19, 1.15-1.28 and 1.33-1.86, 341-354k reads and 678-717k rows
(`ffi_bench beside`, twelve runs a side in ABBA turns at loads of 1.8-2.5).
A fsynced handle's bytes were the durability's already, written with no
lock held: beside fsynced texts a read waited 0.13-0.15 ms, 1.19-1.36 and
1.22-1.68 either way (`beside durable`). What either still writes under the
lock is a record of a mebibyte or more, where it lies (a server's too), and
on a fsynced handle the record a handover lands with. A lone buffered put
is 2.71 us p50 either way over sixteen runs a side, the mean 3.17 against
3.21 inside the runs' 2.27-3.27 and 2.63-3.73 (`ffi_bench put`), and `make
ffi-bench`'s put beside a graph 4.4 us p50 either way over ten, `near` and
the open as they were: written behind, the buffer goes out in writes of 64
KB rather than of a mebibyte. `open_wrapped` takes a wrap for the file's
sink, at which `tests/behind.rs` holds the write behind or fails it, and
the library's code grew 512 bytes. The Kotlin binding's JNI
functions are the library's (feature `jni`), four entries of the JNI table
by hand, a call one `byte[]` -- its code, its JSON -- and text as UTF-8
bytes, since JNI's modified UTF-8 splits an emoji. The code and the JSON
are copied into the array where they lie, two regions of it (`answer`):
laid end to end in a `Vec` first, as up to 0.2.0, an answer was copied once
more and held twice beside the C text, a 100 MB answer 200 MB of the
app's native memory as it went over, where the JVM's heap holds the
`byte[]` and the `String` either way (1.0's review). Measured on
HotSpot 17 (arm64, Docker on an M1, `JniBench` run by hand, three runs a
side in turns at loads of 2.0-2.7, medians of nine): the version's 5 bytes
39.4-39.6 ns before and 40.7-41.6 after, a call of the table more where a
malloc of 6 bytes was; `fennec_changes`' answer 136-151 against 128-131; a
`get` of a 16-byte row 4.08-4.12 us either way, of 2 000 bytes 11.8-12.4
against 11.3-11.7, of a megabyte 3.78-3.80 ms against 3.58-4.10, the JVM's
collections of its array and `String` the spread. The library's size did
not move (3 291 672 bytes either way, aarch64 Linux with JNI). A `byte[]`'s length is
a Java `int`: an answer it cannot hold, 2 GiB or more with its code, is a
query error naming its length (`array_len`), what the statement wrote
standing. Up to 0.2.0 (from 0.1.8) the length was cast to the `int`
unchecked, so such an answer went over as a negative length -- an
exception the VM threw where Kotlin reads a code -- or, from 4 GiB, as its length past a multiple of 4
GiB, the answer cut to it (1.0's review); the unit test holds the check on
the length, as no test allocates 2 GiB. Below the check the VM may refuse
the array itself: HotSpot makes no `byte[]` of `i32::MAX - 1` or
`i32::MAX` bytes, and ART none past its heap, so those answers come back as
the `OutOfMemoryError` `NewByteArray` throws, never cut short. The JNI functions' own work --
reading their arrays, making the answer -- ran outside `call`'s
`catch_unwind`, and a panic leaving an `extern "system"` function aborts
the process: each now runs under one (`guarded`), a panic answered as
`call` answers one, `FENNEC_PANIC` and its message; a stand-in `JNIEnv` of
the two table entries an answer takes holds both without a JVM
(`crates/fennec-ffi/src/jni.rs`'s tests, which `cargo test -p fennec-ffi`
builds without the feature). Each binding runs its
calls off the main thread (a dispatch queue, `Dispatchers.IO`, a worker
isolate a database), sends a vector as its `f32` bytes and a json field's
`exact` refusal again as JSON, holds its builder to every golden case, and
has live queries as `Lives` has them, the looks of a burst gathered a frame
(16 ms) and taken once no write is under way. Dart's worker runs a
database's calls one at a time, so a read there waits for the whole of
`warm`, a durable write's fsync or a `checkpoint`, which Swift's
concurrent queue and `Dispatchers.IO` run beside it, and writes arriving
together share no fsync; the library allows more, a handle being good on
any isolate, and a second isolate for reads is a 1.x item, measured
first. Stopped at the close, the worker answers a call made after it, or
waiting at it -- sent behind the close, its answer never to come from the
isolate killed -- as the library answers a closed handle, misuse
(`Worker.stop`); before, each waited for good, as did the replica's
`refresh`, `ready` and `pushed` and a live query listened after the close,
which end refused now too. Swift's and Kotlin's `close()` waits the
library calls under way out, as each said it did: every call is counted
in with the closed check in one critical section -- Swift's lock, Kotlin's
one `AtomicLong` of the calls, the writes among them and the close begun,
a call let in by a compare-and-set (`enter`, `leave`) -- and the close lets
the file go once none is left, a call made after it began refused as the
library refuses a closed handle's, misuse ("the database was closed").
Checked apart from the count, as both did up to 0.2.0, a call let in as
the close began reached the handle after `fennec_close` and was refused,
"the database was closed" or "no database is open under handle N" (1.0's
review): memory stayed safe, the call holding its database's
`Arc`, but the caller got an error the close said it would not. The count
of writes a live query's look waits out is the same word in Kotlin, so a
write's call costs the two atomic operations it did, a quiet one (a live
query's run) and `changes`, `sync`, `flush`, `checkpoint`, `warm` and
`schema` two more; Swift's write takes the lock twice where it took it
three times, a quiet call twice where once. A replica's close cancels its
token provider still at work: Swift keeps the provider's `Task` and
cancels it as the sync stops, Kotlin runs it in a scope the replica cancels
-- a provider's own `withTimeout` is answered as any failure, so a
cancellation is never taken for the close -- where each went on after the
close, a provider waiting on a sign-in holding the replica and, in Kotlin,
its closed database; Dart's `Future` cannot be cancelled, and a late
answer goes nowhere, as everywhere. `aCloseWaitsForTheCallsUnderWay`,
`aCallRacingACloseIsAnsweredOrRefusedAsClosed` and
`aTokenProviderAtWorkIsCancelledByTheClose` hold them in both suites, the
first holding a call under way through `enter` and asserting the file
still held (`locked`) while the close waits. Kotlin's close waits through
an interrupt and sets it again once it is done (`uninterruptibly`), its
wait for the calls, a second close's for the first and the replica's stop
for its queue alike: a library call always ends, so the wait does. Cut
short by an interrupt -- a worker of an executor shut down with
`shutdownNow`, a test's timeout -- the close threw before `fennec_close`
with the close marked begun, so every close after it returned at once and
the file stayed locked to the process, and the replica's stop, its
`InterruptedException` swallowed, let the close past while its queue was
still in the library (the pull request's review,
`anInterruptedCloseStillLetsTheFileGo`). Swift's replica reads its status
only before it stops (`reload`), where a `refresh()` after the close
reached the closed handle and was refused, the stale status answered. A
wait on the replica at its stop or after it ends there: Swift's stop
finished the watchers it found, but `pushed()` after the close, a write
pending, asked for its `statuses()` watcher once the stop was over and
waited for good, so the stop sets `stopped` under the watchers' lock and a
watcher asked for after it is finished at once, the status then its one
(`statuses`, `refusals`; `ready` and `pushed` return). Kotlin's status is
a `StateFlow`, which never ends, and its stop ended no wait: `ready` and
`pushed` at the close waited for good, a `refresh` the stopped queue
dropped (`shutdownNow`) too, and one after it threw the executor's
`RejectedExecutionException`; each is refused now as a call after the
close is, misuse "the database was closed", once the stop has run
(`untilStopped`, `ended`). The browser's `pushed()` and `ready()` are
refused at a replica's close and after it alike
([js-client](js-client.md#what-a-reload-keeps)). A test in each holds it
(`aWaitBegunAfterTheCloseEnds`, `aWaitAtOrAfterTheCloseIsRefusedAsClosed`,
`a wait at the close or after it is refused`), each failing without the
fix: Swift's past its time limit, the browser's past its runner's
timeout, Kotlin's on the executor's refusal and on its wait at the close,
which a bound ends. And a close waits for no listener. Swift's stop ended the
streams still iterated under the lock each one's end takes (`onTermination`),
so a screen that showed the status held the close, and the file, for good: it
takes them out under the lock and ends them past it. Dart's waited for its two
controllers' ends, which come once every listener has had its own: an `await
for` that closed the database from its body, or a paused listener, never has.
Kotlin's flows are collected on whichever thread their dispatcher names, the
sync's own under `Dispatchers.Unconfined`, and a close from there waited for the
queue it stood on: it stops the replica where it stands, what the engine had
still asked for left undone. A test in each closes from a listener
(`aCloseEndsTheStreamsStillListenedTo`, `a close comes back while the app still
listens, from its loop too`, `aCloseFromACollectorOfTheStatusComesBack`). The
libraries are built alone
(`cargo rustc --crate-type cdylib`): beside the staticlib and rlib, LTO left
the shared one 4% larger. 3.73 MB stripped on aarch64-apple-darwin, 4.31 on
x86_64 Linux with JNI (CI's figures, `integrations/ffi-sizes.md`, held by
`site/build.py`; where the bytes went since v0.1.8 is
[below](#where-the-librarys-bytes-went)), the sync (below) 165 and 198 KB
of them, measured by hand
when the libraries were 1.68 and 1.88 MB (written 2026-10-02, and by no run
since: mobile.html dates it beside the figure); a buffered put of a 128-dim vector 4.6 us against
the server handler's 23.2, a fsynced one 4.0 ms on an M1, `near` 97.8 us
against 151.4 (`make ffi-bench`). The XCFramework is assembled by hand
(`build-xcframework.sh`), so the Command Line Tools build every slice; a
release's zip is built before its tag (`swift-binary.yml`), since the tag's
`Package.swift` must name its checksum. Swift links a static library; the
Flutter plugin vendors shared ones (`--dynamic`): on iOS a
`FennecFFI.xcframework` of `FennecFFI.framework`s (install name
`@rpath/FennecFFI.framework/FennecFFI`), which Dart opens as
`FennecFFI.framework/FennecFFI`, and on macOS that XCFramework's macOS
framework binary as a plain `libfennec_ffi.dylib` beside it, which Dart
opens by name
([integrations.md](integrations.md#flutter-plugin)): a static one kept
whole with `-force_load` had the Runner link a file CocoaPods' "Copy
XCFrameworks" phase makes with no order declared against it, and `flutter
build ios` failed on it. Every slice is built for iOS 15 and macOS 11 on,
macOS 11 the lowest aarch64-apple-darwin builds for: an app on the library
alone, through `fennec.h`, asked for macOS 11, where the slices said 12.
`Package.swift` and the pods declare the same. The package had declared
macOS 12 for `URLSession`'s async `data(for:)`, which the SDK back-deploys
to 10.15 (an `@_alwaysEmitIntoClient` overload in Foundation's interface,
the macOS 26.2 SDK's among them): its sources and tests typecheck at macOS
11 as they are.
Linux's is a release's tarball for x86_64 and aarch64 with
glibc, the shared library with the JNI functions, the static one without,
`fennec.h` and two pkg-config files, held to glibc 2.34 and run there before
it is kept ([integrations.md](integrations.md#install-channels)); the JVM's
jar loads that file on Linux.

### Where the library's bytes went

The plan that asked where the library's bytes went (B10) had it grow "from
about 1.68 MB to about 3.03 MB". Both figures are aarch64-apple-darwin's
shared library, stripped, but neither is v0.1.12's. 1.68 is the figure
mobile.html quoted from 2026-10-02, measured by hand the day v0.1.8 was cut
and still on the page at v0.1.12: v0.1.8's own macOS arm64 slice (the
`FenecFFIDynamic.xcframework` it released) is 1 759 104 bytes, 1.68 MiB,
and v0.1.12's is 2 570 240. 3.03 is v0.2.0's, in decimal megabytes as
`integrations/ffi-sizes.sh` prints a size (2.89 MiB; v0.1.8's is 1.76 MB):
its slice is 3 033 680 bytes, and CI's first figure
(`integrations/ffi-sizes.md`, 2026-11-13) 3 034 720. So the growth here
runs from v0.1.8, with v0.1.12 and v0.2.0 as columns: `make size-report
BIN=fennec-ffi BASE=v0.1.8`, then `BASE=v0.1.12`
and `BASE=v0.2.0`, at this tree (train-i, #754, at `1f049dc1`). One
compiler built every side -- rustc 1.100.0, the head's pinned release --
each build kept its symbols and was then stripped by `strip -x`, so a
difference is the code's. A module three levels deep (`engine::stored`)
and a sum over functions are the same builds' functions as the report's
`measure_native` reads them, grouped further by hand, as
[crates.md](crates.md#where-the-binaries-bytes-went) did for the server and
the shell. The releases' slices -- a framework's binary, linked by the
compiler of their day -- are within 0.7% of the same code built here:

| bytes | v0.1.8 | v0.1.12 | v0.2.0 | this tree |
| --- | ---: | ---: | ---: | ---: |
| the library, as the report builds it | 1 759 704 | 2 587 608 | 3 051 272 | 3 183 848 |
| the release's macOS arm64 slice | 1 759 104 | 2 570 240 | 3 033 680 | |

The tables are aarch64-apple-darwin's, the machine the reports ran on; iOS's
arm64 slice is the same code linked for another platform (2 566 432 ->
3 042 696 bytes, v0.1.12's release to v0.2.0's). Android's and Linux's
libraries, with the JNI functions, were not split: this Mac has no NDK,
Docker on it is an arm64 machine, whose Linux library CI does not measure,
and x86_64 Linux's under emulation was not tried beside the benchmarks
below. The x86_64 slices grew more, macOS Intel's 1 877 680 -> 3 310 976
bytes from v0.1.8's release to v0.2.0's against arm64's 1 759 104 ->
3 033 680, which no table here splits.

The library grew 1 424 144 bytes: 827 904 to v0.1.12, 463 664 more to
v0.2.0 and 132 576 since. Its code by crate is 79.6% of that; with its
unwind tables and the time zones' table, 94.1% is named below. From
v0.1.12 (+596 240) the code is 82.5% and with the unwind tables 95.2%.

| KB | v0.1.8 | v0.1.12 | v0.2.0 | this tree | growth, bytes | what it gained |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| fennec_core | 618.2 | 1 018.6 | 1 249.7 | 1 348.6 | +747 900 | To v0.1.12 (+410 052): composite indexes (`composite` 17 KB and the engine's plans: #273, #293), the analytics aggregates and a `lookup` that folds (`engine::aggregate` 38 KB, `query` +38 KB: #241, #297, #356, #367), `match` with `fuzzy` and the text index's own table of words (`text`, `text::terms`, `fuzzy` +25 KB: #303, #319), reads pinned beside a block (`engine::pinned` 12 KB: #256, #304), a graph grown and kept at an open (`vector` +32 KB: #260, #265, #267), `@geo` (#261), `nocase` (#275), facets (#207), the zones' rules (`tz`, #297). To v0.2.0 (+236 584): named statements and their records (`named` 56 KB, `engine::stored` 28 KB, `engine::call` 26 KB: #423-#443), schedules (`engine::due` 14 KB, #485), write-bound statements (`engine::bound` 11 KB, #472) and webhooks (`engine::hooked`, #498) -- 140 KB in all; a block undone through a panic (`rewind`, #475, #512), the records' checksum (#568), exact lists and every kind's order (`json`, `value`, `codec`: #511, #520, #524, #529). Since (+101 264): a compact in turns beside the database (`engine::maintenance` +30 KB, `store` +27 KB: #684, #692, #698, #702, #707, #713), a worn graph rebuilt and a vector's components held (`vector` +11 KB: #693, #694), the load's walk over a damaged tail (`load_from` +12 KB, #678), file modes and a stepped release (`fs`: #678, #709) |
| fennec_ql | 65.7 | 179.9 | 255.5 | 254.8 | +193 684 | To v0.1.12 (+116 924): SQL's spellings (#356, #367), 58 KB in the functions only they reach (`join`, the `sql_*` readers, `create_table`, `tables_after`); statements over lines (#354), composite indexes' and aggregates' grammar (#273, #241). To v0.2.0 (+77 404): named statements' definitions -- `create statement`, `call`, the bound, scheduled and hooked statements (#423, #466, #484, #496) -- 56 KB, and exact lists (#524). Since: nothing |
| core | 215.3 | 275.0 | 299.7 | 308.7 | +95 720 | The standard library's generics, for the new code's types: drop glue (`core::ptr` +78 KB), sorts (`core::slice::sort` +14 KB) |
| fennec_abi | 107.6 | 132.6 | 168.1 | 176.9 | +70 972 | The sync (+41 KB): its quotas' refusals (#274) by v0.1.12, a refused write's rows held until the server has sent them (`heard`, `touched_by`: #456) by v0.2.0, since then a token's expiry told apart (#621) and a seed in parts (`seed` 11 KB, #665). The answers (+27 KB): exact lists (`read`, `exact_needed`: #524); the file lock (`lock`, 2 KB: #414, #420, #453) |
| alloc | 31.8 | 40.8 | 43.2 | 43.7 | +12 200 | Generics: `Vec`, `Arc`, strings |
| fennec_ffi | 56.9 | 77.1 | 71.3 | 65.4 | +8 720 | To v0.1.12 the writes behind the lock and the compaction's calls (#216, #238, #258, #316), +20.7 KB; since, 12 KB less (`fennec_ffi::query` -21 KB) |
| std | 51.3 | 54.0 | 55.0 | 57.2 | +6 012 | Paths, files, threads |
| hashbrown | 12.7 | 8.2 | 9.8 | 11.1 | -1 628 | |
| the rest of the code | | | | | +48 | |
| **code** (`__text`) | 1 235.4 | 1 862.1 | 2 228.2 | 2 342.4 | +1 133 628 | |
| unwind and exception tables | 196.7 | 293.9 | 347.7 | 368.1 | +175 428 | The code's own: `ffi` unwinds, a call's panic caught at the boundary ([above](#the-native-library)): `__eh_frame` +105 264, `__gcc_except_tab` +53 524, `__unwind_info` +16 640 |
| the time zones' table | -- | 29.8 | 29.8 | 29.8 | +30 562 | `tz/zones.bin`, the zones' rules since 2000 that `bucket(at, 1d, 'Europe/Berlin')` reads (#297), embedded in every native build |
| left | | | | | +84 526 | |

Left (5.9%): the rest of the code's constants (`__TEXT,__const`, +37 294
beyond the zones), vtables and other relocated pointers
(`__DATA_CONST,__const`, +21 096), panic messages and other strings
(`__cstring`, +16 031), the file's own tables and page padding (+8 521),
data and stubs (+1 584). The collation tables, 155.3 KB, did not change.
`engine` itself, 229 440 bytes of fennec_core's growth, grew in some 300
functions, none by more than 15 608 bytes (`candidates_held`, a filter's
rows picked from its indexes, `filter_candidates` in 5 184 at v0.1.8).

What a build could leave out: the library names fennec-core's `full`, and
fennec-abi's `sync` turns on `statements` to name the statements it
refuses ([below](#sync-core)), so an app gets every feature. Behind a
feature are the composite indexes (`composite`), `@geo`, `nocase`,
facets, the analytics aggregates (`analytics`), `fuzzy` (`text`) and the
named statements (`statements`: 140 KB of fennec_core and 56 KB of the
parser; without it the sync could not name what it refuses). In every
build: SQL's spellings ([fennecql.md](fennecql.md)), the
compaction, pinned reads, a block undone through a panic, the checksums,
exact numbers, the zones' table and the sync -- and the unwind tables,
which the library keeps on purpose.

**No crate of the library is built for size: the two that could be cost
what an app does.** A profile sets a crate's opt-level, not a module's
(`#[optimize(size)]` is unstable in rustc 1.100.0). fennec-core runs every
call, its cold parts -- the named statements' 140 KB, the compaction, the
zones -- in the crate with the engine; fennec-ffi is the root, the opt-level
the link-time optimisation runs at, and its entry points; the standard
library comes built. That left the parser and fennec-abi, each tried at
`opt-level = "z"` in `[profile.ffi]` (a `--config` file naming
`[profile.ffi.package.<crate>]`), the library stripped by the profile:

| at `z` | the library, bytes | saved | what it cost |
| --- | ---: | ---: | --- |
| (as it ships) | 3 183 840 | | |
| fennec-ql | 3 052 688 | 131 152 (4.1%) | the parser's code halved (fennec_ql 254.8 -> 128.7 KB); a put 16-21% slower in four rounds of five, reads beside a writer 24% fewer: every call's text is parsed (`fennec_abi::prepare`; `fennec.h` has no prepared statement) |
| fennec-abi | 3 085 680 | 98 160 (3.1%) | its own code 176.9 -> 107.9 KB and 26.7 KB of fennec-core's it instantiates (`declared`); a replica's change of one text row 17-29% slower, of 100 rows 11-22%, a text seed 5-10%, the benchmark's root held at 3 as the library's is |
| both | 2 937 904 | 245 936 (7.7%) | both |

The benchmarks were built in the `ffi` profile as each build's library was
(`cargo build --profile ffi -p fennec-ffi --example ffi_bench`, `-p
fennec-abi --example sync_bench`: `make ffi-bench` and `make sync-bench`
build `release`, which `[profile.ffi]`'s overrides do not reach) and run in
six rounds, the four builds' runs of each benchmark side by side, their
order turned each round, each run started under a one-minute load of 3
(2.13 to 2.99 at the starts; a Docker VM of another session's took three
cores as they began), on this Mac. In rounds 2 to 6 the library's `put
alone` took 2.42-2.46 us at the median with the parser built for size
against 2.00-2.42 as it ships, every round slower but one (1.16-1.21 times
the same round's), and reads beside a writer 268-275 k/s against 347-367;
with fennec-abi built for size the sync's change of one text row took
3.3-3.4 us against 2.9 in every round, a row of a 100-row change 1.0
against 0.9, a seed of 10 000 text rows 14.2-14.5 ms against 13.1-13.7 and
of 128-dim rows 69.5-72.4 against 67.2-68.9, while the library's own
calls stayed within their spread (`put alone` 1.96-2.38 us). Round 1 ran
its first two builds, the shipped one's and the parser's, 2-3 times slower
than every later round -- `put alone` 6.17 and 7.08 us, the sync
benchmark's engine-alone row 2.9 us against 1.5-1.7 -- so no figure was
read from it. The override of fennec-abi reached `sync_bench` too, an
example of that crate and so the link's root (`cargo build -v` gives it
`-C opt-level=z`), where the library's root, fennec-ffi, stays at 3. Built
again with its root held at 3 (`cargo rustc --profile ffi -p fennec-abi
--example sync_bench --config <file> -- -C opt-level=3`) and run in seven
rounds beside the shipped build and the one above (loads of 1.85 to 2.30
at the starts; round 1, slower for all three, set aside), the change of
one text row took 3.3-3.6 us against 2.8-2.9 as it ships, 1.17-1.29 times
the same round's (with the root at `z` 3.3-3.4, 1.14-1.21 times), a row of
a 100-row change 1.0-1.1 against 0.9 and a text seed 14.0-15.0 ms against
13.2-13.8: the cost is fennec-abi's own. A win is taken only inside the
runs' own spread: none was. What would make one is the cold code in a
crate of its own -- the named statements' definitions and records, SQL's
spellings -- or a per-function opt-level once Rust has one.

## Sync core

**A replica's sync is a state machine; the network is the binding's.**
iOS (ATS) and Android refuse cleartext HTTP by default and a server sits
behind TLS, which fennecdb's own client does not speak and should not: the
platform's client has the trust store, proxies, pinning and power
management. So `fennec_abi::sync` does no I/O -- a binding feeds it events
(`Sync::response`, `opened`, `bytes`, `closed`, `timer`, `signal`; FFI
`fennec_sync_feed`) and performs the JSON actions it hands back (`request`,
`stream`, `cancel`, `wait`, `token`, `changed`, `refused`, `status`) with
`URLSession`, `HttpURLConnection` (Android's and the JVM's, one loop for
both) or `dart:io`'s `HttpClient`, every event handed to the core in turn on
one serial queue so a stream's bytes stay in order and no action outruns
its cancel. What it is handed at its start and in a signal is read whole or
refused (`shape::only`): a member it does not take, a `token` or a flag of
another type, a signal that says nothing, a shape's `select` of no field or
a field's `{}`. A shape's
`were` was no filter, so every row landed on the device, and `{"onlin":
false}` left the sync online, each told nothing. The `seed` is 32
hexadecimal digits or the start is refused (`SEED`): what was missing or not
hexadecimal counted as 0, so two devices drew one `Idempotency-Key` for
their first writes, the second told its own was used for another request,
and one device started again was answered its earlier writes, its later ones
lost with a status saying all was well. That a start needs a new one cannot
be seen from here, so fennec.h says it; a seed of the library's own can come
in a 1.x, a missing one being refused. Porting `FennecSync` would have been
three more copies of the optimistic writes, the key reconciliation and the
cursors, tested apiece; here the logic is once, held to the scenario file
(below), and each
binding's loop is a page. A write
through `fennec_query` to a shape's collection is the sync's
(`Sync::claims`, `write`): applied to the replica with what puts it back,
and queued with an `Idempotency-Key`, in one block; DDL over a synced
collection is refused, a collection with no shape is the app's own. A
named statement -- `call`, `create statement`, `drop statement` -- is
refused whatever the text holds beside it (`NAMED`), before any of it is
applied or queued: a replica holds its shapes' rows, not its server's
statements, so a call would run against the replica's part of the rows
and a definition would be one the server never had; the app calls the
server, and what the call wrote comes back through the streams
([named-statements.md](named-statements.md)). In the browser the module,
built without them, refuses each as it reads the text, and a sync's
replica (`local`) tells it in the core's words (`Fennec#run`), a scenario
holding both. What
`FennecSync` holds in memory is in the file, written in the blocks it
describes: `_sync_shapes` (cursors), `_sync_queue` (unanswered writes, their
keys and undo), `_sync_temps` (rows under temporary ids), `_sync_schema` (what
each collection was made of). Writes go one at
a time in order; 0/408/429/5xx retry with backoff (250 ms doubling to 15 s,
30% jitter) or the `retry_after` a quota names where longer, 401 asks for
a token -- `{"do":"token","code":..,"had_token":B,"attempt":N}`, the code
the server named (`token_expired` where the token's `exp` passed), whether
the refused request carried a token and the asks in a row since the server
last took the token held, after 1 s doubling to 60 s where the token handed
over was refused too, the status's `token` naming the same three and where
the ask stands -- `delayed`, `asked`, `failed`, said from the ask itself so
that no fault set since, a stream's end offline, hides it -- a 401 to a
request sent with a token since replaced sent again with the new one,
unasked, one ask out at a time -- the binding answering it with a token or
with `{"token_failed":".."}`, its provider called once at a time, and with
no bound on its time, a token the app hands over itself getting the sync
going where it never returns -- and `{"online":true}` asking again only
after the second
([access.md](access.md#expired-tokens)) -- a
507 naming a tenant's quota and any other 4xx are a refusal put
back (below). A
replica reopened sends its queue before opening its streams. An update or a
delete naming an unanswered insert's temporary id, which the server never saw,
reaches the server's copy by its key as well (`fennec_ql::spans` keeps each
statement's own text for the `/batch` lines, an insert rendered as the builders
render it, every value a parameter), in a line after its own: `id` in its
filter and a number from 2^52 on beside it (`by_temporary`, the browser's
`byTemporary`). Any other goes as it is written alone, the insert before it
landed by then. Sent by the key beside every write that reached such a row, as
both runners did up to 1.0.0-rc.1, the page's increment by another field landed
twice -- its replica at 2, the server at 3 -- and behind an insert the server
refused, or passed over, for a key another row holds, a write of either's
reached that row. A `require` that reaches such a row is refused whatever names
it, though one line would count it: tried lifted, a guarded edit behind an
insert the server refused came back refused for its own reason, and the example
board of `examples/collab` told a writer that someone else had edited a card
nobody had. A patch that reads its row, `n + 1`, goes by the key in the text it
came in, up to its filter (`unfiltered`), its parameters in their places; the
core sent the first line alone, which finds nothing by such an id, and an app's
increment was lost. A range over ids, `id > 5`, names none and finds the
server's copy as it stands. An insert the shape does not hold loses its
temporary row once a stream passes the write's `Fennec-Seq`; a seed writes over
and deletes the rest, keeping unanswered writes' rows, rather than clearing
first (a row that stayed keeps its vector's node). The row of an insert answered
after the seed was taken stays too, its copy on the way, unless the seed names
another history than the shape stood on (`forked`): a server that came back at
an older change has the insert in that seed or has lost it, and as it numbers
its next writes from there, the row stood until it had made as many as it lost.
A change with `"schema": true`, or rows naming a
field the replica has not got, has the collection made again from `GET
/collections`, its rows kept in the fields left (`remake`), and the shape
seeded whole (`Shape::fresh`): applied as they came, the rows of an alter
failed the put and the stream retried the same change for good. Kept is what
the collection made again takes: a field of another type now comes with the
seed, and a `required` some row held has no value for is asked of no write
until the collection is next made, the server refusing one without it as it
does beside a `default`. Put back as they were the core's were refused, the
block with them, and tried again at every backoff, so a `required` field
renamed on the server stopped every shape and every write of a native replica
for good; left to the seed with every row that lacked it, it emptied the
collection of an app that went offline before the seed landed, `seeded` still
true. What is kept beside the collection is the listing's own text
(`_sync_schema`), so no look makes it again for that `required` alone. The
schema is asked for at once,
since the rows are of a change it was read before; again before a seed of the
shape landed, rows and listing disagree whatever is asked, and it waits the
stream's backoff, the status saying which name the server did not list
(`Sync::refresh`, `#refresh`): a stand-in server whose rows held a member its
listing did not was asked 207 times in 1.8 s, and nothing said so.

An insert `if absent` goes a line a document (`Sync::if_absent`), under the
word the app wrote, `put` or `insert`, as the page's does. A document whose
id, or the shape's key, a row of the replica holds is passed over there at
once, and the count the write answers says so: it was the documents given, so
a lock held was told taken. The server passes over more -- a row outside the
shapes, or made since, holds an id or a `@unique` value the replica knows
nothing of -- and its answer counts each line. The row made here for one it
did not write is taken back as a refused write's is, but where the server sent
that id since ([below](#unwritten)): no change ever
names a row that was never the server's, so one under an id of its own stayed
on the device for good. An answer that says nothing of its lines, the note a
server keeps in place of one past 64 KB, takes back every row made here, the
stream bringing those the server wrote. A `require` beside several documents
is all of them or 0, and refused otherwise: a line can be asked for its own
count alone. A write of no documents, a list an app handed over empty, answers
0 and sends nothing, as the page's does: written out, `insert tasks []` or an
empty `/batch`, the server refused it (400), and the app was told of a write
it lost.

<a id="unwritten"></a>**What a write did here and the server did not is put
back at its answer.** A policy filters another's row out of a `set` or a `del`
as out of a read, and the server answers a 200 that counts none. No row
changed, so no change ever names one: a replica under ann's token, which reads
every note and writes her own, went on without bob's note once she deleted it,
or with it changed, until its next whole seed, each write told made. A row
another client changed or deleted meanwhile falls out the same way, its change
on the way. So the undo of a `set`, a `del` and an upsert keeps what the answer
is held to, `"count":[R,F,L]`: the rows it changed here, and the first and the
last of the lines it went as, two where it names a row by its temporary id,
their counts together. Where those lines say fewer, its rows go back as a
refused write's do, but for the ids the server sent since, in the block that
takes the write out of `_sync_queue`, and the writes behind it are told as
behind a refusal (`unwritten`, `#unwritten`; `rebase` below). The count does
not say which row, so every row of the statement goes back. As many or more
puts nothing back at the answer, since a shape holds a part of the server's
rows, nor does an answer that says no count, a note in a long one's place among
them. An answer lost and the write sent again under its key brings the first
answer, and the same is done, after a restart too, the undo being in the file.

A statement that wrote none leaves its rows as it found them. One that wrote
some leaves them **as the stream last sent them**, since what the server did
write of a row comes only where the row shows something else than that. A
stream held to a token's rules knows what it sent (`Seen`): under a read rule
that names fields it leaves out a row that shows what it last showed, and a
row made and deleted between two of its looks it tells of never. A batch that
ticked ann's note and then unticked every note she sees was one row short; put
back to what its own first line had made of it, hers stood ticked for good,
the server's unticked and named by no change. A row a batch made and a short
delete of it took stood as long, or until the next change of its collection
where its id was temporary. So such a row goes back through every step the
write has over it, the first of them last, and where an earlier write of ours
that landed had changed it, untold as yet, through that write's before them. A
row an insert the server took made is left as it is, its copy on the way: gone
at the answer, it blinked.

**A row a landed write changed waits for its stream's word**, whatever the
answer counted (`Untold`, `#untold`): it is held with the undo of the first
write over it, whose reading of it is what the stream last sent, until a change
names it or a seed lands (`heard`), or the stream passes the write's
`Fennec-Seq` and has not named it (`drop_passed`, `#dropPassed`). It shows on
the server what the stream last sent of it then, and is put back to that. This
is what a count cannot say: a `set` of all a shape holds reached as many rows
there, one of them outside the shape, and the row it had not reached stood
changed until the next whole seed (10 of 1 500 seeds of one tab under a policy,
15 of 1 500 natively; none now). It is kept in memory alone, no write of the
file the dearer for it: a stream opened again names every row written since its
cursor, and one held to a token's rules, which may leave some out, is seeded
whole. No stream names the row the server did not write, though: an app closed
after such an answer, before its stream passed the write, goes on with that row
as the write left it where the stream resumes, on a server that asks for no
token or under the server's own, until a change names the row or a seed lands.
The rows are kept in the order the stream passes them, so that a change looks
at the first: looked through whole, 3 000 writes told of after the last of them
had landed cost the page a sixth more, and 4 000 made offline the native core
nearly two thirds more an answer. That is the order they landed in, but for a
write whose answer named no change, which no stream passes, and for a server
back at an older change after a power loss, its numbers lower than those of the
writes it lost: kept as they landed, one such row held back all of the writes
behind it. A row is held once: written again before its stream passed it, it
keeps its place, and moves on to its last write's as that place comes up
(`pass_at`, `lineUp`), so that one written each second, which its stream has
nothing to say of, adds nothing. A stream with nothing to send says nothing, though, not that it
passed: such a row stands until the next change of its collection comes, as the
temporary row of an insert the shape does not hold does.

A document `if absent` is 0 rows: its own line says whether it was written.
Any other insert is written whole or refused; its step says so (`whole`) and
its answer is not read. A step that says neither changed nothing here, or is
what an undone write left this one to put back (`rebase`), and is run with any
step of the write over the row that is: that step alone would leave the row as
the undone write had it. An insert `if absent` passed over behind a refused
delete of its id ran its own step alone, and the row the server holds was gone
from the device for good.

A write an earlier release queued keeps no count and is held to none. An
earlier release that opens this one's queue reads `c`, `del`, `put` and `kept`
of a step and keeps the rest as it writes the undo again; its own `rebase`
leaves a step that says neither, as this one's does. A queue was handed both
ways between this and 1.0.0-rc.1, and in the page 0.2.0, and back. Those take a
temporary row away as the server's copy comes and tell no write waiting over it,
so its undo holds a row there is no more. A write refused then, or answered a row
short, put it back beside the server's copy for good, after the app had deleted
that one too, and in the place of a row made since under the same id. So a start
marks as gone, in each undo that holds it, a temporary row that no record of
`_sync_temps` names and the replica does not hold (`forget_gone`,
`#forgetGone`). One it holds is of a page that ended between a write and its
rows' records, and goes with its write; an id past the 2^32 from 2^52 is a
server's own (`TEMP_END`), a clock's, `ms * 4096 + n`, or a snowflake's, and no
temporary one: taken for one, a delete refused after a restart left the row off
the device, and a page handed none of them to a second tab. The counts are kept
beside the undo in memory (`Op::counts`, `op.counts`) and read from its text at
a start alone: looked for in the text at each answer they cost the native
library 4% of an update of 500 rows, and the undo parsed for them the page 1.2%
of an update of one; an answer of counts alone is read as it stands
(`counted`), 1.1% of a batch of 100 where it was parsed. No refusal is told,
the server having refused nothing: a live query shows the row back, and the
page's promise answers the server's count. An app that must know asks for it
with `require`.

A refusal
puts back what the replica held before the write, but never over what the
server sent since: each id a change names -- a row as it is now, or an id
deleted -- and for a seed every id but the temporary rows it keeps joins
the `kept` of every unanswered write's undo steps over that collection
(`Sync::heard`, `#heard`), and the undo leaves those ids alone. Of a write of
several steps each keeps its own ids of them (`keep_in`, `keptIn`): an insert `if
absent` is a step a document, and every id in each was their square, 425 MB of
undo at 5 000 documents whose rows came before their answer, and a page out of
memory. A seed
marks more than the ids it holds or deletes: a row a waiting delete took
away is held no longer, so a seed lacking it would not name it, and the
delete refused (a 412, a 403) put it back for good -- on every reconnect
of a scoped stream, which is seeded again whole. Before, an `insertNew` refused with a 409 for
an id whose server row the stream had brought first deleted that row (the
undo deleted the ids the insert made, unchecked), and an update refused
after a change wrote the stale row back over the server's. Its collection may
have been made again since the write, a field of another type or gone: the
rows that no longer fit are left as they are, the shape's seed on its way over
them, every other step of the undo run, and the write leaves the queue all the
same (`Sync::refused`; the page's undo goes a step at a time too). The core ran
the undo whole or not at all, in the block that takes the write out of
`_sync_queue`: the app was told of a refusal, and the write stayed in the file,
each start sending it again -- refused again, or landed on the day the server
no longer refused it. A write's ids
are read from its undo the first time rows come while it waits and kept
beside it (`Op::touched`), so a change reaching none of them rewrites
nothing; one that does rewrites that write's `_sync_queue` row in the
change's own block, so a restart refuses with the same undo. An id no change
names is a temporary one: its row goes as the server's copy comes, found by its
key, or as the stream passes an insert the shape does not hold, and what a
waiting write would put back of it is marked then (`drop_temps`,
`#dropTemps`). A title set at once after its row was made, refused once the
server's copy stood in the row's place, wrote the temporary row back beside it,
in the file with it, until the next whole seed. Two waiting
writes over one row: the second read it as the first left it, which the
server never held, so the first's refusal gives every write waiting over each
of its rows a step of its own, run last, putting the row back as it is
once the refusal is undone (`Sync::rebase`, `#rebase`). It was the next
write's alone, the one after having read that one's row, right if it lands;
but that one had read it of the refused write, and the step went with it as it
landed. An insert refused, an update of all counting as many rows as here and a
delete of all a row short brought the refused insert's row back for good,
restarts and all, and so did a refusal behind a refusal with a landed write
between them. A row an undone write puts back by such a step (`"left":true`)
was handed so to every write waiting then, and the ones made since read it so:
it is handed on no further, or 1 000 edits of one row, each refused, wrote
the queue again 1 000 times. With no write
waiting, nor a row of one that landed untold, a change pays a look at two empty
lists (`make sync-bench` has none). With `rebase` it costs the native library 17 KB of code, the file
2 753 408 -> 2 786 448 bytes on aarch64-apple-darwin (two 16 KiB pages),
and the browser module nothing: it has no sync. A one-row change
costs 18.4 us against 7.1 for the same put alone, rows in changes of 100
3.8 us either way, a 128-dim row under HNSW 482 against 465, a seed of 10
000 rows 72 ms against 44 (`make sync-bench`). It adds about 165 KB to the
native library (when it was 1.51 -> 1.68 MB on aarch64-apple-darwin, 1.68 -> 1.88 on
x86_64 Linux), about 77 KB of it the sync's own code -- and the browser module is built without it:
`fennec-abi`'s `sync` feature, which only `fennec-ffi` turns on. It turns
on fennec-ql's `statements`, to read the named statements it refuses: the
native library names them anyway, so the refusal is its only cost, 128
bytes of code and 208 of its words on aarch64-apple-darwin (the library
2 720 304 bytes either way), and a sync built without them would tell the
parser's "this module is built without them" instead of its own. Compiled
in as dead code, it still moved LLVM's inlining and left the module 155
bytes larger; off, the module is the size it was, 512 400 bytes. Dart's is
`Fennec.openSynced`, since a static `sync` cannot sit beside the instance's
fsync `sync()`.

**A binding bounds its requests and streams in time, and gives up by
aborting.** The core sends one write at a time and keeps a shape's stream
until the binding says it closed, timing neither out: a request with no
answer held every write behind it, a stream with no head its shape. Kotlin
bounds the connect at 10 s and each read at 30 s for a request, 90 s for a
stream (`readTimeout`); Swift each wait at 90 s
(`timeoutIntervalForRequest`); Dart each piece of a request's body, sent
or read, and its head once the body went at 30 s, and a stream's head and
pieces at 90 s (`_send`, `_body`, the stream's `Stream.timeout`), the
connect at 10 s -- the server's keepalive comes every 20 s, so 90 s is
past four. Past a bound the request is aborted and
its connection closed: a write is status 0, sent again under its key after
the backoff and answered as the first time if the first reached the
server, and a stream is closed, opened again from its cursor. Dart's
earlier bound covered the head alone and aborted nothing: it dropped the
request from its table, left the socket open until the server answered or
the replica stopped, and read the body unbounded, a stalled one holding
the queue. A body read cancelled closes its connection, which `HttpClient`
cannot reuse with a body unread. The bounds are on a gap, not the whole:
a body trickling a piece inside each is held, as `FennecRemote` and
Kotlin's `readTimeout` hold it; its bytes are held to a figure
([below](#answers-held-to-a-figure)). An upload is bounded so too: a body past 64 KiB goes
a piece at a time, each flushed within the bound of the one before --
`flush` completes once the socket took the piece, so it waits as the
network drains -- and the last goes with the close, the head's bound
starting from it; 64 KiB in 30 s is 17 kbit/s, under EDGE's uplink. A
body of one piece or less goes as before, with the close. The first
round bounded the close whole, which covers the upload, the server's work
and the head together: a write of a mebibyte over a 256 kbit/s uplink
takes 33 s, so it was cut on every try and never landed while the uplink
stayed slow, every write behind it waiting; a 32 MB body to a socket read
without pause was cut at a 3 s bound with 21 of its 32 MiB read. Kotlin's
`readTimeout` starts once its body is written, its socket's writes
unbounded. What the kernel's send buffer holds once the last piece went
still crosses the uplink inside the head's bound, as it does inside
Kotlin's: a buffer of a mebibyte drains in 30 s at 280 kbit/s. A piece's
flush is raced with the request's `done`, which an abort -- the replica
stopping -- fails at once: alone, the flush it cut waited out the bound,
a timer outliving the close by up to 30 s. A stream is marked before it
connects (`_opening`): the core cancels a stream it dropped -- `setOnline(false)`, which an app
calls as it leaves the screen -- and a cancel coming while it connects,
which found nothing to cancel, takes the mark, so once connected it is
aborted unsent. Opened anyway, it was a stream the core no longer knew,
kept open by the keepalive beside the one `setOnline(true)` opens, holding
the radio and a place in a tenant's quota of streams; Kotlin registers its
connection before its thread starts. The browser's `FennecSync` bounds its
requests and streams with the same numbers
([js-client.md](js-client.md#retries)).
`transport_test.dart` holds Dart's against a stub on loopback in front of
a server, the bounds shortened (`openSyncedBounded`): a schemas' read
never answered (its connection closed, asked again, the status's error 0),
a stream with no head and then a 503 whose body stalls (both closed, a
third opened), a write whose body stalls after its head (sent again under
the same key, pushed, the row on the server once), a stream cancelled
while a gated `connectionFactory` holds its connect (the connection closed
with no byte sent), the replica used after its close, and a write of a
mebibyte over a connection `connectionFactory` paces at 512 KiB/s
(`_Paced`) under a bound of 1 s, which lands on its first try and,
stopped after a quarter, is cut at the bound and lands from the next try
under its key; with the close bounded whole, neither lands. Taking out
the abort, the body's bound, a piece's bound or the cancel's check fails
its test. The bounds cost about a microsecond a request, the timer over
the head and each piece: a POST and its answer over a kept connection to
a server in the same process, read as `_request` read them before and as
the first round's `_head` and `_body` read them, rounds of 5 000
alternated, AOT on an arm64 Mac at a 1-minute load near 3 -- a median of
62.29 us before and 62.74 after over seven rounds, 47.46 and 48.67 over
two in a faster stretch. A write's round trip to a server is
milliseconds, and the app does not wait for it: its write returns once
the replica holds it. A body of one piece or less goes as it went: a POST
of 200 bytes to a server on an isolate of its own, `_open` and `_send` as
they are against the first round's, eleven rounds of 5 000 alternated in
both orders at a load near 2.3, a median of 75.17 us before and 75.07
after. A body past it pays its pieces, 4 to 6 us each, every flush a
write to the socket and a turn of the event loop: a mebibyte, rounds of
200, 2 860 us before and 2 917 after over four steady rounds, medians of
2 926 and 3 016 over eleven, +2 to 3% on loopback; it takes 84 ms to
cross 100 Mbit/s, where the pieces are 0.1%, and they are what lands it
over a slow uplink. `_open` adds a body of one piece itself and returns
the request alone: returned with its body as a record, a request of 200
bytes cost 1.2 us more. A generator paced by a timer re-armed at each
piece cost a mebibyte 50 us where the flushes cost 87, the two measured
in one run; its timer and generator were judged not worth 37 us a
mebibyte. The worker's closed check
costs a call nothing measured: 30 000 `changes(0)` a round, 7.15 us
before and 7.11 after over seven rounds, 5.48 and 5.51 over three.

**A stream's count of attempts starts again only once it stayed open
20 s** (`PROVED_MS`, one keepalive). A 200 while the count stands past 0
asks for a `wait` that long -- no new action kind: a binding performs it as
any timer, and the simulator takes it past the backoff's ceiling -- which
resets the count where the stream it was asked for is still open; one that
ended first leaves it to run out unheard. Reset at the head, as it was, a
shape the server refuses only once the stream is open -- a seed's look past
a limit (an inner `get` of more than 100 000 values), a storage error, a
proxy that answers 200 and cuts -- was opened every 250-325 ms and seeded
whole each time, three or four streams a second a device; reset at a seed
or change, as `web/http.js`'s `live()` had it, it looped the same (the
fifth and seventh outside reviews, 34 and 69). A keepalive comment would
not do for the proof: the server writes one only after 20 s with nothing
else, so a busy stream never has one. Asked only past 0, a stream opened at
its first try asks for no timer, and the scenarios but the four that open a
stream again kept their waits. An error event naming `retry_after` -- past
a bucket home's lease -- is waited that long, as the 503 its open would
meet is. The browser's side, and the transports' bounds, are in
[js-client.md](js-client.md#retries).

### Beside a later server

**A listing that names what this release does not read stops no shape.** An
app's replica is upgraded with the app, after its server, and `GET
/collections` is where the server's growth meets it: a column type, an index
kind, a setting of one, a collation, an index over several fields of a form
there was none of. One such word refused the listing whole, and every
collection was made of it in one go: no shape's stream opened, a write to
another collection stayed in the queue, and an app installed that day had no
collection at all. The page dropped a collection before it made it again, so
it was left with none, and its stored image with it.

So a collection is made alone, in a block of its own (`Sync::make`, the
page's `#create`): one that cannot be made at all -- the server lists it no
more, or a field of it twice -- keeps its rows and is asked for again after
the backoff, the status saying why, the other shapes and every write going on
(`kick`). The wait is its own, the shapes that stand still sharing one
(`Shape::held`): with one wait for every listing, a collection the server never
had kept a change of any other's schema off the device for up to 15 s. What the
listing says is kept apart from a connection's fault
(`Shape::unmade`, `Sync::listing`): in one slot with it, the next stream that
opened and the next write answered took it back, and an app whose server never
had one of its collections read `offline` with no error 18 seconds of 24. Only
a listing takes it back; a connection's fault and a refusal show over it, and
the next listing that fails over them. And its schema is read as it is listed, whole; only where that is
refused, a piece at a time (`shape::read`, `schemaDDL`), each kept where its
line reads with it:

| listed, and not read | made |
| --- | --- |
| a type, `decimal(12, 2)`, one of no text, or none | `json`, which holds a value as it came |
| a collation, `de`, or one of no text | `und`; none in a module built without collations |
| a setting of an index, or its value: `stem=en`, `quant=int4` | the index with those that read, so `match` and `near` go on |
| an index's kind, `trigram` | no index: its rows are found by a scan |
| a vector index's metric, `hamming` | no index: by another metric `near` ranks wrong |
| a setting of an expiry, `ttl(1h, grace=5m)`, or a second one in the collection | `@sorted`: read without it, it may hide a row the server still has, and the server's deletes come all the same |
| an index over several fields, its kind, a part or a second one over the same | no index |
| a `required` field listed with a `default` | asked for by no write here, the server filling it: an app written before the field had its own insert refused by its own replica |
| an `indexes` that is no list | passed over |
| a field's name that is no identifier, `order-date` | nothing: the collection stands still, its rows kept and the reason said, since the rows would name the field at every seed and no text of the app's could |

The core asks its parser (`fennec_ql::parse_listed`, which holds a create to
every rule the engine does); the page makes the line in a block put back,
since a module built without a feature refuses its words only as they run. A
field's line is asked alone, under one name for all, so a wide collection is
read in one pass and fields declared alike in one try; an index over several
fields is asked beside those it names and the indexes before it. A thousand
lines of a collection are asked at most (`TRIES`), what is left going as what
does not read: a listing of 100 000 indexes no client knows held an app's
thread 50 seconds and a page's 216, each asked beside every line before it. What
was left out is told once, as the collection is made: each piece as the
server lists it, the first twenty (`TOLD`) and how many more, and that a release of the app with a later client reads it
(`onError`; the status's error too, until a listing leaves nothing out,
`Shape::lacks`: it stayed after the collection was whole again, and went at the
first stream that dropped while it was not). A server of the replica's
own release or an earlier one lists nothing it does not read, and its
collection is made of the one text it always was, asked once.

It is 6 752 bytes of the native library for armv7 Android, 12 304 for x86_64
macOS and 16 for aarch64 macOS (3 514 848 -> 3 514 864), whose 16 KiB pages
had room for its 9.5 KB of code; and 0.8 KB brotli of a page's bundle that
syncs (33 153 -> 34 011 bytes, minified by esbuild). No event but a schema's
pays: a change of one row was 80 649 instructions of the library's before and
80 613 after, a write and its answer 562 758 and 563 249, a seed of 10 000
rows 215.8 and 215.4 million, and in node 20 000 changes 6.46 and 6.45
billion.

Rejected: that collection alone refused -- it is the app's main one, dead
from the server's next `create index` on; an unknown field left out -- its
rows name it, and the schema is asked for again at every seed; a text in
json's place, which refuses the number, the list or the object a type to come
may go out as; an index left out for one setting of it, since `match` on the
device answered an error from the day the server's gained `stem=en`.

**What 1.x owes a replica of an earlier 1.x.**

- A release that learns a word makes a collection kept without it again at
  its first start: that release reads `GET /collections` once over a file an
  earlier one wrote, telling it by a mark of its own beside the sync's
  collections, and makes again each collection the listing now reads
  otherwise than the text `_sync_schema` keeps of it
  ([below](#unsure-of-its-schema)). Until then, or until a seed has the
  listing looked at, the field stays `json` and the index is not there, though
  its library knows both: a collection held is not asked for at a start.
- A server goes on listing what an earlier one listed in the same words. An
  index's settings in another order, or a default it left out written out, is
  another text to every replica, and each makes the collection again and is
  sent it whole once more. `crates/fennec-http/tests/listing.rs` holds the
  words of every type, index, setting and member there is, and grows by those
  a release adds.
- A field the server fills when a write leaves it out is listed with a
  `default`, whatever fills it: that member, and not `required`, is what an
  older replica reads.
- A field's name is letters, digits and `_`, whatever a later parser takes:
  a replica of an earlier release stands still over any other.
- A type's values go out as JSON an older replica holds as they are: a
  decimal as a text, `"12.50"`, since a JSON number is a double where it is
  read, and 12345678901234567.89 came as 12345678901234568.
- A field held as `json` compares and orders as the JSON it came as,
  `"12.50"` before `"9.50"`: a page of the docs that gives a new type an
  order says so of an app not yet released with it.

### Unsure of its schema

**A seed says nothing of the schema, so once one landed the listing is looked
at once more.** A replica makes its collection of `GET /collections` and opens
its stream after it; from there a change of the schema is told by the stream
(`"schema": true`), and the collection is made again (`Sync::refresh`, the
page's `#refresh`). A change that comes between the listing and the stream is
told by nothing. A migration makes several in a row: its first has every
replica ask for the listing, and its second lands before the streams opened.
The replica went without the second's index until the next change of the
schema, its `match` refused on the device, or, where the second gave a field
another type, had its seed refused at every backoff for good. And a stream
that goes on from its cursor is not always told either: past the server's
change ring, after the server's restart and, for a scoped token, at every
resume, it is answered by a seed, so a device that was away while an index
was made went without it as well. An app in a store cannot be mended after.

A shape is **unsure** once a seed landed, but the first of a collection just
made, whose listing is milliseconds old where its stream opened with it and
has not dropped since: every app's first start would ask twice. It is unsure,
too, once the replica refused rows of its stream for anything but its storage
or the module's memory. `Sync::look` (`#unsure`) then asks for the listing
once for all the shapes unsure, when none is being seeded that would be next.
No stream, no other shape and no write waits for the answer, but the stream of
the shape refused, which opens again after it, whatever it is; an ask that
fails, or lists what the replica cannot make, is made again as the first is,
after its backoff, its `retry_after` or the next token.

What is compared is what the two listings make: the text the collection was
made of beside the text this one makes (`shape::Read`, `schemaDDL`), never
the listing's bytes, which may hold more than this release reads. Alike,
nothing is made: a row no listing makes room for is refused at each backoff,
and its 50 000 neighbours are not sent again each time. Otherwise the
collection is made again of the listing in hand, no second request, and its
shape sent whole, a seed that is looked at in turn. A change that says
`schema` where the listing makes the same text makes nothing again either;
its shape is sent whole, as it always was. An answer serves the shapes that
wanted it as it was asked for (`asked`): one asked for before a change said
the schema changed, or before another seed landed, may be from before it, and
the listing is asked for again.

- *Two answers by turns.* Two nodes of a rolling upgrade behind one address
  may list one schema in two ways, and each comparison would have the shape
  sent whole again. So every second one in a row that differs is asked again
  after the backoff (250 ms, 500 ms, ... 15 s), `onError` and the status
  saying that `tasks` is asked for again after a wait, since the server lists
  its schema otherwise from one answer to the next. The stream stays open
  meanwhile and its changes land; one that agrees ends the row.
- *Until its next seed lands, a collection made again is kept at change 0.*
  Its rows were put back without the fields whose type changed, and the
  cursor held may be past the change that did it: an app opened again before
  the seed resumed from there and was sent none of them. From 0 the server
  sends all of them. `seeded` stays as it was, so the app reads what it reads
  while it runs.
- *What it was made of is kept beside it*, in `_sync_schema` (`collection`,
  `made`, `sure`), in the block that made it, and `sure` goes to false in the
  block a seed lands in and back once a listing agreed: an app that ended in
  between asks as it opens. A replica an older client wrote holds no text, so
  its collections are made again once, at its next seed.
- *In the page a tab that follows compares nothing*: its rows are its
  leader's, which asks, and hands it the schema (`{t: 'schema'}`) where the
  collection was made again.

What is asked: at a first start the one listing it always was; at a start that
resumes, a change and a write nothing; after the seeds a refresh or a resume
brought, one for all of them -- a second where a seed took longer than the
answer to the others'. The scenario file counts them.

Measured beside a server, twelve at a time, twenty times over: beside a
migration of two fields and two indexes, a statement after the other, 44 of
240 devices ended without its schema with the native library, and 80 of 240
pages; beside one that gives a field another type 26 of 240 devices and 2 of
240 pages never landed a seed again. Of three devices each, closed as an index
was made and opened again past the ring, after the server's restart and under
a scoped token, none had it, nor had a page offline meanwhile. The simulator's
app, an index coming and going beside its faults, ended 41 of 404 seeds so
([S-end-5](simulation.md#the-sync-subject)). With the look no device, no page
and no seed did. A device asked for the listing 3.6 and 3.1 times beside those
migrations and a page 3.2 and 3.3, where they had asked twice; a replica of
twenty shapes under a scoped token asks once to three times as its streams
come back.

A change, a write and its answer, and a seed cost what they did: a change of
one row 80 427 and 80 542 instructions of the library's, where two runs of one
library are 300 apart, a seed of 10 000 rows 215 and 216 million, and in node
20 000 changes 6.46 and 6.47 billion. A start reads and makes one collection
more: 3.69 -> 3.79 million instructions for a first start of two shapes and
2.13 -> 2.25 for one that goes on, 51.8 -> 52.4 for a page's; a stream seeded
again with 100 rows 2.87 -> 3.15, the listing it asks for read. The look is
3.4 KB of the native library for armv7 Android, a page of memory of it for
macOS, 4 KB on x86_64 and 16 KB on aarch64 (3 514 864 -> 3 531 376 bytes), and
0.5 KB brotli of a page's bundle that syncs (33 998 -> 34 504 bytes).

Rejected. *The listing asked for again after the seed came and before it
lands*: exact, and no window is left, but every start would hold its rows back
for one more answer. *At every start*: a request a start of every app, for a
change almost none had. *A number of the schema in the seed*: exact, and
nothing is asked; a later server may write one, and a later client pass its
look over by it, but beside a server that writes none, or behind an address
of two, a replica needs the look all the same. *`Fennec-Seq` on the listing*:
it tells that a change came between the listing and the seed, not that one was
of the schema, and a server that is written to always has one. *The stream
dropped while the listing differs by turns*: up to 15 s of rows each time, and
where the two answered strictly by turns it never ended. *The schemas compared
rather than the texts*: the page's `schemas()` names no collation and no
`required`, and an index the app made in its replica (`db.local`) would be a
difference for good. *A look of a tab's own that follows*: its rows would lack
what the collection made again left out, and no seed comes to it.

### Answers held to a figure

**A replica reads 128 MiB of one answer at most, and the server writes no
event past it.** The figure is `fennec_abi::ANSWER_MOST`, one for every
transport. A request's answer -- the schemas' read, a write's -- and a
refused stream's body past it are no answer: the read is cancelled, its
connection let go, and the core is told status 0, `an answer past 128
MiB`, so a write goes again under its key after the backoff and a stream
opens again (Kotlin's `held`, Swift's delegate, Dart's `_body`, the
browser's `textOf`). A stream's event past it ends the stream there, `an
event past 128 MiB`, the events before it applied, and the stream opens
again from its cursor after the backoff: the core's `sse::Frames` holds
what one event holds at once -- its name, its `data:` so far and the line
not yet ended -- for whatever binding feeds it, `sseEvents` the same in
the page (in UTF-16 units, never more than the bytes), and Go's and
.NET's subscriptions too (`lineOf`, `Lines`), which read the same stream.
The core holds a body fed to it to the figure again (`Sync::response`,
`Sync::opened`), so a binding that read one whole still meets the same
rule. `integrations/sync-scenarios.json` names the figure (`answer_most`)
and holds both runners to an event that never ends, a write answered past
it and a stream refused past it; each binding's tests hold its transport,
the figure shortened (`openSyncedBounded`'s `answer`, Kotlin's
`answerMost`, Swift's `Replica.answerMost`, .NET's `EventMost`, Go's
`eventMost`).

Read whole, an answer from a broken or hostile server, or a proxy's error
page, grew until the app ran out of memory, and the server a replica syncs
with is a boundary SECURITY.md names (the sixth outside review's 30). A
figure under the largest event the server writes would end a good shape's
stream at every open and open it again for good (the eighth review's 69),
so the figure sits above the server's largest, which it now has:

- a seed's part is `SEED_PART` (a mebibyte) and one row, and a row whose
  JSON alone takes its part past the figure is not sent: the stream ends
  at it with an `error` naming the row and a `retry_after` of 300 s
  ([http.md](http.md#seeds-in-parts)). No body bounds a row's JSON: a
  body is 64 MiB at most (`Config::max_body`), and a row of plain text is
  written back about as long -- one put with a body of 67 108 834 bytes
  was a seed event of 67 108 857 -- but a control byte goes out
  `\u0001`, six bytes for one, a quote or a newline two: one put of
  23 000 021 bytes, a string of 23 MB of `\x01`, was a row of
  138 000 042 bytes of JSON. `set`s grow a row past any body, and a row
  written by the shell, an app's own database or an import (a node's
  image, to 1 GiB) came through no body at all;
- changes are the rows written past a stream's cursor, up to the ring's
  4 096 marks by default and 64 times that while a seed holds it, of any
  width: a put of 4 096 rows of 768-dimension vectors, its body 33 058 239
  bytes, was one change event of 32 753 286 (the ninth review's 81 had
  estimated 37 MB). Changes whose event would pass the figure are sent as
  a seed in parts instead ([http.md](http.md#seeds-in-parts)), which the
  replica lands as one block as it lands a change ([below](#seeds-in-parts));
- a replica's own requests are a write at a time and the schemas, answered
  in kilobytes.

128 MiB is twice the largest body fennec-server takes, so a row one put
wrote of text that needs no escape reaches every replica, and a page's
JavaScript holds an event of it as one string and its join (V8's longest
is 2^29 - 24 units). What it does not cover: a single row whose JSON
passes it -- six times escaped from a body of 23 MB, grown so by later
`set`s, or written outside a body -- reaches no replica. The server does
not send it: its seed ends at it with an `error` naming the row, `row 42's
JSON passes the 128 MiB a client reads of an event`, and every replica
waits the 300 s its `retry_after` says before it opens the stream again,
as it waits a lease's (the scenario file's `retry_after` case), the
status saying it; `subscribe()`, `live()` and Go's and .NET's
subscriptions end with that error. Sent, every client read 128 MiB of
it, ended the stream with only the figure named and opened it again at
the backoff's 15 s, the server reading and sending the seed up to it each
time, for good -- the loop the eighth review's 69 warned of, which the
figure's own review found: a row of 23 MB of control bytes, delivered
before the figure, was refused at every open.

Rejected for the row past the figure: a figure above every row one put
can write -- six times the body's 64 MiB and a part, 385 MiB, past what a
page holds as one string and its join, and still under a row `set`s grew
or a file's; a write refused whose row's JSON would pass it -- a new limit
of the file format and of every write path, the engine's, which reads no
JSON, measuring each document's escapes; and the row sent all the same,
the loop above. 300 s: a person's write shortening or deleting the row is
minutes away, and at the backoff's 15 s a shape of 1 GB before the row
was sent 67 MB a second to each replica; five minutes is a twentieth of
it, and an hour (`RETRY_AFTER_MAX_MS`) left a row fixed unsynced for one.

Rejected: a figure of 16 MiB for a request's answer apart from the
stream's (the sixth review's suggestion) -- two figures to keep in seven
runners for answers a replica never sees past kilobytes; an option to set
the figure (an SDK's API grows, and 1.x keeps it; a later release may add
one); changes split into parts with `more`, as a seed's are -- the sync
protocol grows, and a client from before them applies each part alone, a
block seen half; and the server's change left unbounded, the clients'
figure then under no largest event.

What it costs: one sum and comparison a piece (`textOf`, `held`, `_body`,
the delegate) and an event (`Frames`, `sseEvents`); the server one
comparison of an event's length it already has. Measured on an M-series
Mac beside other agents' builds, main's build and this one alternated,
none of it past the noise: `make sync-bench`'s text row, six rounds a side
at a 1-minute load of 4 to 5, a change of one row 4.2 us before and 3.65
after, of 100 rows 1.2 and 1.15 us a row, a seed of 10 000 rows 17.6 and
16.9 ms (medians; the same build's rounds spread 3.0 to 4.9 us); the
server's turn telling a one-row change ([http.md](http.md#seeds-in-parts)),
707 and 686 ns; in the page, `sseEvents` over a seed of 50 MB in 16 KB
pieces 18.69 and 18.90 ms, over 200 000 change events 86.45 and 84.85,
`textOf` over 100 000 small answers 1.42 and 1.44 us each, nine rounds
alternated at a load near 5 ([js-client.md](js-client.md#retries)). The client
(`fennec.js`, `builder.js` and `http.js`, as a page loads them) grew 1 196
bytes, 433 gzipped and 346 by brotli (319 563, 99 522 and 83 578, under
their budgets); an app bundled through `@fennecdb/web/client` 229 bytes,
111 by brotli. Dart's `_body` now gathers in a `BytesBuilder` rather than
a `List<int>`, which held eight bytes a byte.

### One account

**A replica is one account's: a start or a token of another is refused.**
`Sync::start` reads `_sync_account` before it writes anything: a start
whose token names another account than the one kept is an error, the file
as it stands with its queue, for that account's next start to send; one
the replica holds none for -- never handed a token, or made before this --
binds it, in the block that makes the sync's collections. A token handed
over later (`{"token":..}`, `Sync::handed`) naming another account is taken
no more than one never given: nothing is sent under it, the streams go on
under the token held, and the status says so -- where a token is wanted, as
the ask failed (`Stage::Failed`, `{"online":true}` asking again), the
provider's answer and the app's own alike, since a binding's `setToken`
goes to the sync's queue and cannot throw back; otherwise as its error
(`Sync::foreign`, `account::FOREIGN`). The first token of a replica started
with none binds it before anything goes under it.

An account is read as the server tells tokens apart (`sync::account::of`):
a JWT -- three parts, the middle one a JSON object -- is its `iss` and
`sub`, read without verifying it, as a digest (`jwt:` and FNV-1a's 64
bits), so a token refreshed is its account's whatever its `exp`; any other
token is the server's own, one account whatever its text, since
`fennec-server` takes one token that is no JWT and holds it to one
authority; no token names none. The base64url reader is the module's own,
held to every length, padded or not, and to bytes outside its alphabet; a
JSON payload goes through the core's reader. The page reads tokens the
same (`accountOf`, [js-client.md](js-client.md#one-account)), and the
scenario file holds both (`a replica is its token's account...`, `the
server's own token is one account...`). Before (an outside review's items
27 and 28), a file reopened under another account's token sent the first
account's queue under it and kept its rows: a shape's fingerprint guards
the cursor and not the queue, so another filter reseeded and still sent
the old writes. The read costs 1.8 us for a 280-byte JWT (release build,
median of seven runs of 20 000 on aarch64-apple-darwin, beside a load of 4
other agents made), once at a start and at each token handed over, nothing
on a request; the library's code grew 4 288 bytes (`__text` 2 429 528 ->
2 433 816), its file not at all (3 233 488 bytes, 16 KiB pages).

An account is coarser than the server's caller, at a cost taken knowingly.
The server judges a write, and keys its `Idempotency-Key`, by the whole
authority of its token (`Scope::authority`: `iss`, `sub`, the tenant and
role claims and every claim a rule reads): two tokens of one `sub` with
other roles are one account here, so a replica keeps its queue across a
role refreshed, a page's tabs of both share a leader, each write judged by
the role of the token it goes under, and one whose answer was lost, sent
again under the other, can land twice. And every opaque token is one
account: a file synced to one server under its `--token`, its writes
unsent, and started against another under that server's own sends them
there, since the url is no part of the account -- a file or `persist` key
per server is the app's, as one per account is. A finer account would
refuse a replica the token it was refreshed to, another role the same
person was granted, or its server's token rotated.

## Sync scenarios

**The browser's sync and the native core are held to one scenario file.**
Moving `FennecSync` onto `fennec_abi::sync` was measured at +21 KB brotli of
the browser module, so the two are written apart, and
`integrations/sync-scenarios.json` says what both do: 208 scenarios, each a
script of shapes, app writes and server events -- a seed, a change, a
stream dropped, the status each write's request is answered with, a restart,
over what an earlier release left in the file too, a seed past the horizon, a
seed in parts and a stream dropped between them, the network's signal, a
token, a provider that failed or
never returns and the app's own token meanwhile, a stop, an answer held
back until the script releases it (a stream's open or
`GET /collections` answered after a token was handed over; given to no one
once its stream was cancelled, as a fetch aborted rejects -- a stand-in that
opened it kept a stream no shape held, which the next event went to) --
with what the replica, reads run on it,
the queue, the requests sent (method, path, body, the idempotency key
reused or new), the timers, the refusals, the status's error and its token
are after every step, each runner failing a scenario whose sync asks for a
token while an ask is out, and calling a provider once at a time, as every
binding calls it.
`crates/fennec-abi/tests/scenarios.rs` drives the sans-IO core through it,
and `web/fennec.sync.scenarios.test.js` drives `FennecSync` through a fetch
and a clock the script plays -- every body it answers thrown away at an
abort, as a real fetch throws it away: a stand-in that kept its bodies hid a
stream refused at its open whose body was read after the stream was
cancelled, told nothing on Node's own fetch -- its replica persisted over an in-memory
IndexedDB so a restart is a page opened again; each writes the names that
passed to `target/sync-scenarios/`, and `make sync-scenarios-check` (in
`make test` where the module is built, and its own CI step) fails unless
both ran every one -- under `CI` the JS runner fails rather than skip
without `web/fennec.wasm`. A behaviour of either changes in the file first.
A step's values are the builders' texts, so a write's fields are written
in alphabetical order (the native runner's JSON sorts them, JavaScript
keeps them as given); `<name>` binds a value made at run time -- a key, an
`Idempotency-Key` -- and `@name` is a fixture. Where the platforms differ
on purpose a scenario says why in `differs` and a step holds
`expect_js`/`expect_native`. What is left between them is
the platforms': a JS write's promise settles with the server's answer
where a native write returns once kept, JS has `batch()` where a native
text of several statements is one write, tabs elect a leader, and the
browser fetches collation chunks. Bringing the browser to the core fixed
what it got wrong: a network failure or a 5xx put a write back, an update
or a delete of an unanswered insert went by the temporary id the server
never saw, an insert the shape did not hold kept its row until the next
seed, a seed cleared the collection and every pending row with it, a
write made offline was gone with the page, and each tab sent its own
writes. Its state is now the core's, in the replica: `_sync_shapes`,
`_sync_queue`, `_sync_temps` and `_sync_schema` (and natively `_sync_seed`, a
seed's parts: [Seeds in parts](#seeds-in-parts)), stored the moment a write is made
(`persist`'s journal, or the file of an `openFile`d `local`); a follower
tab applies its write and hands it to the leader, which keeps it in its
own queue and tells every tab the answer, and a tab taking the lead reads
the queue its predecessor stored (`#lead`, through a `sibling` database).
`fennec-http`'s CORS allows `Idempotency-Key` and exposes `Fennec-Seq`,
without which a page on another origin could not send the one or read the
other. `fennec.js` grew 113.3 -> 132.5 KB, 31.1 -> 35.8 KB brotli -- 3.1 KB
of it code, the rest the comments -- and the browser module did not change
by a byte.

*A shape's list quotes a text a server would read as another*
(`sync::shape::listed`, `web/fennec.js`'s `listed`). A shape's `in` goes as
`in.(open,new)`, which the server split at every comma: `in: ['Doe, Jane']`
followed the rows of `Doe` and of `Jane` and none of its own, in both
runners alike. Such a text goes in double quotes, `\` before each quote and
backslash in it, which the server reads as PostgREST does
([http.md](http.md#what-a-route-takes)). A server from before the quotes
looks for a text with them on, and an app's clients meet it until it is
upgraded, so a text is quoted only where that server read another of it
anyway: one that holds a comma, one with a blank at an end, and the list's
first where it begins with a bracket or its last where it ends with one,
which that server cut off. This server reads another of three more, which
are quoted for it: a text that begins with a quote; the empty text where it
is all the list holds, `in.()` being a list of nothing; and the texts whose
brackets do not pair in them where they read two ways, which it refuses --
`f(a` before `b)`, one text or two, and `a)` before `(b`, a list and the
next. Every other goes bare, as `Smith (Jr)` does before another text and
`a) first` after one. fennec-http's
`a_shapes_list_goes_between_the_releases` holds each release's lists to each
release's reading, one scenario both runners to the same quotes, and
`web/fennec.sync.test.js` a replica of a live server.

*A shape's `like` is SQL's pattern, its `contains` and `~` a text anywhere*,
as the query string's are, where all three were contains. The pattern is
FennecQL's, with no escape, so both runners write a `\` before each `\` and
`*` of it, which the query string would read as its own.

*A text compared with a whole `json` field is the value JSON reads in it.* A
shape of `{rank: '5'}` over `rank json` follows the rows of the number 5:
the query string has no type to read `rank=eq.5` by, and a shape is written
into one before the client has read the server's schema. Written `"5"` it
would be the text there and, over a `text` field, a text with quotes. Left
so and said on the page: quoting it takes the schema at every stream's
opening in both runners, and a replica kept under the old filter would go on
from its cursor with the other rows in it; such a field nearly always holds
an object, and a path into one is no shape's filter.

## Seeds in parts

**A seed's parts wait in the replica's file and land in one block.** A
seed past a mebibyte comes in parts ([http.md](http.md#seeds-in-parts)).
The core read one seed as one event: the stream's buffer held its line
whole, it was parsed whole into documents, and the documents were written
in one block -- a 300 000-row seed of 155-byte rows took the process to a
542 MB footprint. Now each part but the last is kept as it came, a row of
`_sync_seed` (`collection`, `part`, `rows`: its text) written in a block of
its own (`Sync::seed`), so the stream's buffer holds a part. The last part
lands them all in one block (`Sync::land`), the cursor in it: each kept
part read back and parsed in turn, its rows written over the shape's
collection, so a part's documents are in memory at a time; then what the
replica holds and the seed does not deleted, but the rows of writes not
yet answered, the temporary rows the seed answered dropped, and the parts
deleted. The block spills past 16 MB ([storage.md](storage.md#spills));
what it holds is what any block of those rows holds -- the rows in the
store until it lands, no handover with a block open, and their undo.

Nothing reads half a seed: the parts are in a collection of the sync's
own, which no shape and no app reads, and the rows land in one block, which
a read sees whole or not at all. A part out of turn -- not the next, or of
another change -- is an error, which ends the stream; the stream opened
again is seeded from its start, at the change it then reads. A stream that
drops mid-seed leaves the rows as they were: its parts are deleted at the
next event (`Sync::sweep`, `loose`), and any an earlier process left as
the replica opens (`Sync::start`). A write the app makes while parts come
is applied at once and queued, in a block of its own, and the landing keeps
its row as a seed always kept one. A part is not resumed: the rows after a
dropped stream's last part are of a pin that is gone, and a seed's
deletions are told only by the whole of it.

Rejected: the parts held in memory (the seed whole again, in a process an
operating system may end for it); each part landed as it came (a read
between two would see half a seed, and a drop would leave it); the rows
written to a collection of their own and swapped in at the end (the store
holds no rename of a collection, and the rows would be written twice
anyway).

Measured on an M1 (load under 2.5): a seed fed to the core over a file in
64 KB pieces, as a binding hands them, the buffer written behind after
each, as `fennec-ffi` does -- one event before, parts after -- from the
first byte to the seed landed, the process's peak from `/usr/bin/time -l`,
six runs a side in ABBA turns:

| seed | time | peak footprint | resident peak |
| --- | ---: | ---: | ---: |
| 100 000 rows (15.5 MB) | 214.0 -> 205.9 ms | 193.4 -> 96.5 MB | 223.6 -> 98.3 MB |
| 300 000 rows (46.7 MB) | 679.0 -> 628.8 ms | 542.3 -> 182.3 MB | 711.0 -> 217.5 MB |

What is left is the block's: the rows in the store and their undo. A seed
of one part is one event as before: `make sync-bench`'s seed of 10 000 rows
took 15.0 and 13.7 ms before, 13.6 and 13.8 after (a text row), 71.8 and
68.7 against 69.1 and 68.9 (a 128-dim vector under HNSW).
