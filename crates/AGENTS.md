# AGENTS.md

The conventions that bind code under `crates/`. The rules every change meets, and where every other area's are, are in the root's [AGENTS.md](../AGENTS.md). It is written from CLAUDE.md by `make agents-md`: edit that one.

Beside the crates the root's diagram draws, `fennec-bucket` is the S3 client an archive writes a bucket with (SigV4, requests bounded in time, multipart, a stand-in S3 server behind `stand-in`), on fennec-http alone (`tools/deps_check.py`'s `WITHIN`) and linked by no binary yet ([crates.md](../docs/design/crates.md#the-bucket-client)).

## Invariants

### Conventions

**[Unit tests live inline](../docs/design/conventions.md#test-binaries)**
(`#[cfg(test)] mod tests`); cross-crate and protocol tests in
`crates/*/tests/`, a file each, one binary a crate through `tests/all.rs`
(`autotests = false`: a new file needs its `mod` line). A test reading the
process's own counts (`/_metrics`, the statements'), one whose servers hold
many threads, one whose time CI holds (fennec-core's `tests/model/`) and one
opening the audit log (`tests/audit.rs`, `tests/refusals.rs`) are each a
`[[test]]` of its own, the other tests' servers asking with no refusal
wait (`audit::set_delay(0)`). Measurement programs (`examples/`,
`fennec-bench`) are wired to `make`, not CI, but the perf gate's workloads
(`fennec-http/examples/gate.rs`); an example that is a check -- fennec-ql's
`corpus` -- runs in CI's test job, and `ycsb`'s unit tests, which judge its
long runs, in the clippy job.

**[Every parser of untrusted bytes is fuzzed](../docs/design/conventions.md#fuzzing)**
by `crates/fennec-fuzz`, the repository's own mutator under ASan (`make
fuzz` lists the targets; CI's `fuzz-smoke` runs each by count, `fuzz.yml`
weekly for half an hour and on to 10 million runs, `--min-runs`, which
`tools/fuzz_state.py` adds up for a release by the code each target
reaches, found from `targets.rs`, never listed): a new parser owes its
target and `fuzz.yml`'s matrix line, a finding a regression test in its
own crate, and a job failing in its fuzz step, at any code, a line of
`fennec-fuzz/cleared.txt`, open till then. `fennecql` and `http` hold
every expression tree a statement holds to the limit, its places found by
`targets::roots`, which takes every variant and field of `Statement` and
what it holds apart, as fennec-core's walks of a select take it
(`Select::each_tree`, which `Expr::depth` measures an inner `get` by,
`lists_held`, `max_param`, `reads_vectors`, `named`'s `Depends`, and its
filters' `has_subquery`, `calls_now`, `each_filter_mut`) and access's
(`holds_get`, `reads_time`): one the language gains does not compile there
until it is walked or named `_`, and a place walked owes its test
(`targets::tests`, fennec-core's `query::tests::PLACES`). [A parser's
arithmetic](../docs/design/conventions.md#arithmetic) is held to clippy's
`arithmetic_side_effects`, denied at a parser module's top or on a mixed
one's reading functions (that file lists the parsers still owed it): each
sum bounded by a check before it and said so under its own statement's
allow, never a loop's or a function's, or checked into the reader's
refusal, never saturated or wrapped where a wrap is wrong data; a new
parser takes the deny. A length or count it reads is read whole into a
`usize` (`codec::len_at!`, `codec::saturated`), never `as usize`, which a
32-bit build cuts (`web/fennec.test.js` runs that arm in the module), and
a varint's tenth byte holds its 64th bit alone. The json target holds
every string a text says to `char::decode_utf16` of its units: [a `\u`
escape is a UTF-16 unit, and a pair of them one
character](../docs/design/http.md#escaped-characters), read out of line
(`json::surrogate`) or every other escape pays for it, a lone or reversed
half U+FFFD, never a refusal, as a file's text is read as it holds it; and
to RFC 8259's strings: a character under U+0020 written raw, an unknown
escape and a `\u` not of four hex digits are refused naming their byte
(`json::unwritten`), looked for in the string's one scan and its escape's
arm, never a pass of their own -- the target panics on a string it took
holding one, and another JSON decoder in the crates refuses them too.

**[Every `unsafe` block says why it is sound.](../docs/design/conventions.md#unsafe-code)**
A `// SAFETY:` comment above each `unsafe` block and `unsafe impl`, or above
the statement it is, names what guarantees it -- for a C ABI the contract
fennec.h and its `# Safety` sections write, never "the caller guarantees"
alone -- and an unsafe operation in an `unsafe fn` is in a block of its
own. Clippy's `undocumented_unsafe_blocks` and rustc's
`unsafe_op_in_unsafe_fn`, denied in the root Cargo.toml's
`[workspace.lints]`, which every crate takes, hold it where code compiles;
`tools/lints_check.py` (CI's fmt job) reads every `.rs` file whatever its
`cfg`. [Unsafe code is only where it is
allowed](../docs/design/conventions.md#where-unsafe-code-is-allowed): each
library's and binary's root denies rustc's `unsafe_code` (forbids it in a
crate with none; fennec-ffi and fennec-wasm, C ABIs, allow it there), the
module or item holding a site allows it under a `//` comment saying what
for, not its SAFETY one, and `tools/unsafe_count.py` (CI's fmt job) holds
that whatever the `cfg`, and each crate's count of sites (exports, a
`#[no_mangle]` or `#[export_name]`, among them) and allows to its table,
which a new one changes. [fennec-ffi's, fennec-abi's and fennec-core's tests run under
ASan](../docs/design/conventions.md#sanitizers) (`make sanitize`, CI's
`sanitize`, no required check, never a merge group's): every unsafe site
they hold is reached by one, and a new site owes its test. [Miri
interprets](../docs/design/conventions.md#miri) the tests of the sites
that call nothing outside Rust, fennec-wasm's among them (`make miri`,
CI's `miri`, run as `sanitize` is): such a site owes a test Miri finishes
in seconds, named in `tools/miri.sh` with whatever is left out and why.

**[A secret is compared by `crypto::ct_eq` alone](../docs/design/conventions.md#secrets-compared)**
-- a token, a mark, a MAC, a signature, a proof, a password -- never by
`==` or `!=`, which leave at the first byte that differs:
`tools/secret_eq_check.py` (CI's fmt job) refuses one on an operand so
named in `crates/*/src` outside tests, each operand read whole, a name
that is no secret allowed with why and how many times. A primitive we
write is held to its RFC's vectors, every one, to every case of Project
Wycheproof's file for it where there is one (committed unchanged, an
`acceptable` case to the answer chosen for its kind), and where a key
meets its block to another implementation's, each test's count of cases
held; one ring has, to ring both ways over seeded random inputs too
(fennec-bench's `tests/crypto_ring.rs`, in CI's clippy job), which a new
one joins. `SECURITY.md` is held to the tree the same way, by
`tools/security_md_check.py` (CI's fmt job): a flag, path, link or primitive
it names that is gone fails, and so does any kind of check counting zero.
[A secret's bytes are wiped as what holds them is
dropped](../docs/design/security.md#secrets-wiped-from-memory), by
`crypto::wipe` alone -- volatile stores, which no optimizer drops as dead,
then a compiler fence; never a `zeroize` crate -- through `Sha256`'s
`Drop`, the key types' and `crypto::Secret`'s, the type for one held as
text: a value keeping a key, a token or a hook's secret past the request
that brought it is one of them, never `Copy`, a buffer one is read,
decoded or written into wiped before it is freed and made with room for
it where it would grow; `tests/wipe.rs` reads each holder's block as the
allocator takes it back, a release build's too, and the lib tests'
allocator (`crypto::freed`) every block of bytes a path lets go. Each
wipe, a holder's or one a function makes of a buffer of its own, owes a
case that fails with it taken out: a block looked for by a secret no
other case makes, a run on the stack noted where it was wiped
(`crypto::left`, fennec-wire's `client::tests::left`, in a test build
alone).

**[A file is made by `fennec_core::fs`'s helpers, its owner's alone](../docs/design/durability.md#files-modes)**
-- `private` on the open of a file its operator names, which goes through
a link there as a database's open does (`fs::resolved`); `private_beside`
(`O_NOFOLLOW`, each target's number, a Unix without one failing to build)
on a file opened again beside a database; `create_private`,
`create_like` (`O_EXCL`) or `copy_private` (a clone with `CLONE_NOFOLLOW`
on Apple's systems, of a file its owner's alone) for a side file written
whole, these following no link at their name, an archive's records, a
backup, an unseal, a compact's swap and a replica's image held to their
writer's handle before their rename (`still_named`, the handle
`Sink::adopt` is handed), one a crash left beside a database removed by its
owner alone (`fs::LEFT_BESIDE`'s `.taking`, `.compacting`, `.beside`,
`.saving` and a compact's scratch `.sorting`, which `fs::Scratch` makes
`O_EXCL` through no link, leaving whatever stands there, and unlinks at
once or on Windows deletes on close, by the open that writes it, a
link there unlinked, never followed; those and `.importing` by a node
under the tenant's lock, `sweep_left`; a backup's `.copying` and a restore's
`.restoring` by the next copy into the name, `archive::side_of`; beside a
database's name gone, only
once `fs::finish_swap` has finished the swap or refused), never one with a `.lock` beside
it, held or not, which no
writer of ours makes there -- a database a user named so -- looked at,
never opened (`fs::remove_left`), each removal and each file so kept said
(`Database::swept_on_open`, `Swept::said`: a server's, a node's and the
router's log, the shell's stderr); `create_dir_private` or
`create_dir_new` for a directory -- `0600`, a directory `0700`, whatever
the umask, from the call that makes it, or for a clone, which takes its
source's owner-only mode, on its handle before it is handed back: never a
`chmod` by name.
A file renamed over another is given that one's mode before the rename, by
an `fchmod` of its open handle (`mode_like`), a group's bits only where it
is of that group, nothing from a file another user owns; nothing is
chowned. `tools/file_create_check.py` (CI's fmt job) refuses
`File::create`, `fs::write`, `.create(..)`, `create_dir_all`, `fs::copy`,
a clone, an `fs::rename` in a function giving no mode and the like, by any
name a `use` gives them, in `crates/*/src` outside tests, fennec-bench and
fennec-fuzz, an exception allowed with why and how many times.
