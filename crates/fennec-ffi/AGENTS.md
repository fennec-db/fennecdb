# AGENTS.md

The native library's invariant, for code in `crates/fennec-ffi/`. The rules every change meets, and where every other area's are, are in the root's [AGENTS.md](../../AGENTS.md). It is written from CLAUDE.md by `make agents-md`: edit that one.

## Invariants

### The native library and sync

**[An app keeps its database through
`fennec-ffi`.](../../docs/design/native-and-sync.md#the-native-library)** A text
is answered through `fennec-abi` to the browser module's bytes. A handle
indexes a table of `Arc`s, never a pointer; every call returns a code under
`catch_unwind`, built in the unwinding `ffi` profile; a test holds the
hand-written `include/fennec.h` to the exports. A NULL with a length is
refused as misuse wherever a pointer goes (`text`, `bytes`), never read
as none. As a server's, a long read
pins and the fsync and a buffered write go after the lock
(`Native::after`); JNI passes text as UTF-8 bytes, runs each function's
own work under `catch_unwind` too (`guarded`), writes an answer's code and
bytes into its one `byte[]` where they lie, never through a copy
(`answer`), and answers what no `byte[]`
holds as a query error, never a length cast to an `int` (`array_len`);
`<file>.lock` is an `fcntl` record lock (Windows: `LockFileEx`), never
`flock`.
