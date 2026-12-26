# The browser module

The long form of the invariants [crates/fennec-core/CLAUDE.md](../../crates/fennec-core/CLAUDE.md) lists under *The browser module*: threads and features, what is core, and the bytes the module holds. Each section below is a paragraph moved word for word from CLAUDE.md, which keeps its rule in a few sentences and links here; "above" and "below" in them refer to the order the invariants had there, which [README.md](README.md#the-original-order) lists.

## No threads in WASM

**Threads are `cfg`'d out of WASM.** The parallel HNSW build path must not enter
the wasm32 target. Likewise wasm32-unknown-unknown has no clock: `now()` reads
the time the module is handed with every statement (`fennec_query`'s last
argument, `db.now`'s `Date.now()`, through `Database::set_clock`) and
errors where it is handed none.

## Index features

**The indexes are features, and a build without one opens a file that
declares it.** `fennec-core`'s `vector`, `text`, `sparse`, `sorted` and
`composite` (an index over several fields, which needs `sorted`; the five
are `indexes`, and with `language` below make `full`, on by default) are
what a browser module may leave out: `make wasm FEATURES="text sorted"`,
`FEATURES=none` for none, and `make wasm-sizes` weighs each (below). What stands in for a missing one is a type of no value with
the real one's methods (`off.rs`: a field of an empty enum), so the engine
compiles unchanged and the compiler drops every path through it; only the
places that make one are `cfg`'d (`Collection::new`,
`reset_index_structures`, `build_index`, the maintenance build). The file
does not change with the build: a collection declaring the index is made
and opened and its documents read and written, a `near` over it measures
every vector and a sparse `near` scores every document, as `exact` does
(below), a `match` over it is refused naming the feature (`not_built`), and
so is a `create index` of its kind -- while one replayed from the log is taken and
not built, since refusing it would refuse the file. A `@sorted` field's
comparisons and orders are the scan's, the same rows, so which types it
takes is the type's answer in both builds (`sorted::orderable`). A graph in
the file is passed over, and a checkpoint without one holds none, which a
full build rebuilds on open like a graph that does not validate. `rerank`
reads vectors out of the store and needs only `text`. The checks for a
missing index ask `EVERY_INDEX` first: the lookup of a field is a loop the
compiler cannot prove ends, and one left in cost the full module 197 bytes
brotli; asked first, `EVERY_INDEX` left it the size it had been before the
features, to the byte. A crate that depends on `fennec-core` names `full`
itself (the workspace takes it without default features), and `fennec-ql`
and `fennec-abi` only as a dev dependency -- in their normal ones it would put
them back into every browser module. Without `composite` an index over several fields is
the scan's, and a unique one is asked by reading the rows, as it was
without `sorted`.
`tests/features.rs` and the unit tests run without them in `make test`,
`web/fennec.test.js` hands files between the full module and the one
`make wasm-lite` makes, both ways, and CI runs clippy over none and each
alone.

**`crates/fennec-wasm/sizes.json` holds what each feature adds and saves, and the module's code by crate.** It is committed from a release's `make wasm-sizes JSON=1`, and the docs' figures of a feature or of the code are held to it to the digit they write (`site/build.py`'s `size_claims`). The module's two ends, every feature and none, are not in it: they are `fennec.wasm`'s and `fennec-min.wasm`'s entries in `tools/size-budgets.json`, which the test job holds to the modules it builds (`make wasm wasm-lite wasm-min`; `make wasm-min` is `--no-default-features` with no feature, the very build `sizes.py` weighs as none), and the pages quote their `measured` to the digit ([below](#the-modules-bytes-held)). Until then `sizes.json` held them too, and `check_claims` held its raw and brotli figures to the built modules within 0.75% either way: two files for one module, which a pull request growing it had to write by `make wasm-sizes JSON=1`, every feature built alone and left out.

## Language features

**The rest of the language is features too, and the smallest module is
211 KB brotli.** `language` is what a page may go without past the
indexes: `geo` (`distance`, `within`, `near` over a point and `@geo`,
which needs `sorted` too), `nocase`, `collate`, `facets`, `highlight`
(which marks what `match` found, so needs `text`) and `analytics` (the
HLL sketches and `bucket`; every other aggregate -- `count`, `sum`,
`avg`, `min`, `max`, `count(distinct)`, `first` and `last` -- and
`having` are in every build). `make wasm-sizes` builds each added to the
module with none (605.0 KB, 210.7 brotli, against 905.3 and 311.5 with
every one) and left out of the full one, brotli added and saved:
`vector` 22.3 and 19.5, `sorted` 8.9 and 23.2 (with `composite`), `composite` 11.1 and 10.5
(beside it), `collate` 8.6 and 8.0, `text` 18.9 and 18.9
(with `fuzzy`, `prefix` and its term table; 5.7 and 7.3 before the first two, 10.9 and 13.0 before the table),
`facets` 3.9 and 3.9, `highlight` 4.1 and 3.6 (beside `text`), `nocase` 2.9 and 2.4, `geo`
2.6 and 5.6 (its index with it), `analytics` 5.5 and 4.9, `sparse` 3.2
and 1.0, the schema check 9.8 and 9.7. The module with every feature is the code
it was (`make size-report BASE=main`: 14 bytes less of it, functions moved
and closures renumbered, brotli within noise), each check for a missing
one behind `crate::FULL`, a `cfg!` of them all as `EVERY_INDEX` is: a
message for a function a missing feature brings, asked before the check,
was 140 bytes of it. The ways a feature goes, each so the compiler sees
the paths dead rather than skipped: a type of no value where a value
would carry it -- `CaseFold` an empty enum without `nocase`, so every
`Option<CaseFold>` is `None` and every folded key, test, order and group
goes with `case.rs`'s fold; `Test::Distance`, `Within` and `Fold::Hll`
`cfg`'d out with their arms -- or the one place that makes one asking the
feature first: `Collation::compare` answers the bytes' order without
`collate`, never asked, and `collate::PARTIAL` takes the chunk machinery
and the module's Latin chunk out with it; `split_facets`, the facet
counts and `mark_plans` behind `cfg!`; `distance`, `within`, `bucket` and
`hll_estimate` left unregistered, a call refused by name
(`missing_function`). A build without one opens every file. A point is
read, written and checked as one, and a radius, a box or `near` over one
refused. A `nocase` or collated field's text compared as written would be
a wrong answer, so every statement over its collection is refused
(`refuse_unbuilt`, asked in `answered` and `answered_select`, which every
read, write, inner `get` and `lookup` level passes), as is a `create
collection` or an `alter` declaring one and `order ... collate`; the
file's other collections answer, and a drop takes the collection away.
`facet`, `highlight` and `snippet` are refused where a select is checked,
at its parse through `fennec_ql`, the sketches where their fold is made. The
parser keeps all of it: its code for these is about 2 KB of the module
(`facet_list` 1.0, a composite's keys 0.8, `collate` 0.3), well under 1 KB
brotli, and the engine's refusal names the feature where a parse error
would not. Measured and left in: `json` -- a path refused and a json
value with it took 0.6 KB brotli off the module with none and nothing off
the full one, since a path is read wherever a field is (the filter's
slots, the aggregate's reader, `order`'s keys, the hash, ordered and
composite keys) and an object is also a document handed as a parameter --
and `@ttl`, 0.7 KB, against refusing every collection whose rows expire.
`tests/features.rs` runs without the indexes (`std-fs,language`) and
without anything in `make test`, opening `tests/language.fennec`, which
only a build with the features can write (`tests/language_file.rs` holds
it to the full build's answers, `FENNEC_WRITE_FIXTURE=1` writes it again);
`web/fennec.test.js` opens the full module's file in the one `make
wasm-min` makes and holds it to each refusal; CI's clippy runs the module
with none, each feature alone and each group, a check of no code made,
about 10 s a set.

## What is core

**What is core, and why one module ships.** What a general-purpose
database is expected to do for any app is core and goes in every module:
storage and FennecQL, the hash, ordered, unique and composite indexes, the
schema check, search -- `match`, `highlight` and `snippet`, facets,
`near` with its graph, `fuse` -- and the standard query features. A
plugin is an extra one kind of app needs: geo, sparse vectors, a
language's collation, `bucket` and the HLL sketches. Held to that rule
the core is about 292 KB brotli and the extras about 20 together (`geo`
5.6, `collate` 8.0, `sparse` 1.0, `bucket` and the sketches 4.9), 6% of
the full module's 311: too little to pay for modules built ahead
for sets of features and a choice of one per page (a Durable Object, which
no page loads, has one of its own: [js-client.md](js-client.md#an-objects-own-module)), let alone a module a
plugin loaded beside the engine, which would carry its own copy of the
standard library's allocator and panic machinery and reach into the write
path, the undo, the file and replication through a boundary. So
`@fennecdb/web` ships the one full module, the features stay for a page
that builds its own and for the tests of the invariant above, and bytes
are won by making the core smaller (below). `count(distinct)`, `having`
and `first`/`last` are standard, and are in the core.

## One copy of a generic

**The browser module holds one copy of a generic where it can.** Every
type a sort, a map or a `collect` is compiled for is its own copy of the
code, and `make size-report` lists them; `WHY=<pattern>` names what pulls
one in. The sorts go through few: ids as `u64`s (`sort_unstable`),
`(DocId, f32)` by `text::best_first` -- which the text index's cursors take
too, as `(position, -ceiling)`, the stable order they had -- and rows by
`order_rows`, which a `lookup` level's order shares (its children in
ascending id first, a tie's order as before; 10 to 30% faster, its own
`(Vec<Value>, DocId)` sort gone). The vector index's candidates keep a
stable sort of their own: through `best_first` a 30 000 x 128 build took
2.5% longer, for 0.4 KB brotli. A collection's indexes by field are
`Fields`, a `Vec` searched by name, as `sorted` and `sparse` were, and the
registry's functions a `Vec` too -- each map was a copy of hashbrown, and
the registry's lowered the name into a new `String` on every call of every
row (17% of two calls a row). Against 11.2 the module lost 28.5 KB, 3.9 KB
brotli. A `str` slice that can panic keeps its panic's formatting of a
`char` -- `escape_debug` and Unicode's tables of what prints: 16.5 KB of
the module with the standard library's `to_lowercase`, `to_uppercase` and
`contains`, which slice that way. So the browser path slices with `get` and
`split_at_checked`, case is `case`'s, and `~` searches the folded bytes;
`make size-report WHY=slice_error_fail` finds a slice that brings it back.
`clippy::string_slice` refuses one in the wasm32 clippy run, and the test
job fails a module holding the panic's text
([below](#the-modules-bytes-held)).

## Size cuts

**The core lost what it held twice or for one use.** With every feature
the module went 689.9 -> 662.3 KB, 229.3 -> 224.2 KB brotli (gzip 277.1
-> 269.8), and with none 431.7 -> 414.5 KB, 145.3 -> 142.4 brotli, after
`count(distinct)`, `first`/`last` and `having` came into every build (3.4
KB of the one with none, 1.2 brotli) and with no feature taken out. A
function `#[inline(always)]` for a caller the module does not link had two
it does: `build_index` (`create index` and `alter`, 2.2 KB, 0.4 brotli)
and `reset_index_structures` (0.6 KB), each inlined natively alone now;
and `facet`, inlined, was called from two arms of `facets` (2.5 KB, 0.5),
one call now. Each export's closure was a `LocalKey::with` and a
`RefCell` borrow of its own, 2.7 KB, 0.7 brotli, until the handles' table
was reached through a pointer (`fennec-wasm`'s `table`: one thread, and no
export calls another); `Parser::err` was ten copies of its `format!` (1.0,
0.3), `Error`'s `Display` a `write!` a kind (0.5); the builtins a type,
vtable, `arity` and `doc` each (0.9, 0.2), one `Builtin` in a table now --
its arity kept in the registry as it is registered, or the second
indirect call took `lower()` over a scan 158 -> 160 ns a row (kept: 156
-> 152). Standard library code a call brought in for one use:
`str::parse::<i64>`, inlined at the JSON reader, the lexer and a date
(1.5 KB with the `Display` of an `i32` a counter's type brought, 0.6
brotli -- `num::parse_i64`, held to `str::parse` over 60 000 strings);
`from_utf8_lossy` (0.8 KB, 0.3: `Utf8Error` names the same sequences, held
to it in `fennec-wasm`'s tests); a float's 8 bytes through
`try_into().unwrap()`, which kept `Debug` formatting and its `PadAdapter`
(1.2 KB, 0.3); `clamp`'s check of its bounds, `usize`'s `Debug`, and a
`char` formatted (0.5). The `in` union's stable sort of ids was there to
find the runs a bucket already gives (2.8 KB, 0.4): one bucket is its own
answer now, up to eight are merged where they end and more sorted
unstable, quicker than it every way (2 runs of 200 random ids 0.5 us
against 1.6, 2 000 runs of 10 166 us against 233). The collections by name are a
`Vec` in the order of their names' `Fx` hashes (`Names`, 2.4 KB, 0.3,
SipHash over text with it) -- searched by the names themselves, every
statement's look-up compared texts and a read by id over 41 collections
went 450 -> 514 ns -- and a load's ids a `Vec` (`ById`, 1.7 KB).
`collect`s into a `Result` -- `near`'s vector and the functions over
vectors, one `Value::floats` now, bytes from a list, a `put $n`'s
documents, a list literal's constants, the folds a group's row takes --
are loops (4.7 KB, 0.9). A derived index is a `OnceCell` in the browser,
which has one thread to wait for (1.0 KB), and the rest is a few hundred
bytes each: `fennec_abi::refused` out of line, the search scratch made at
compile time, the chunks' names a `static`, `count`'s answer made once.
Tried and left out: `best_first` sorted unstable, a total order (1.1 KB,
0.1 brotli, `match ... limit 1000` 1.4% slower);
constructors for an error of a literal (`.into()` is a call already: +0.1
KB, +0.2 brotli); `index_doc` and `index_vectors_batch` out of line
(brotli +70 and +180 bytes); `Tok::describe` making one `String`; LLVM's
inline threshold at 0 and at 25 (+6.9 and +18.8 KB). What is left is each
crate's: `-Zshare-generics` is the default at opt-level "z" already, and
`drop_glue<Statement>`, `Expr` and `Select` and the standard library's
`#[inline]` code are compiled in fennec-ql, fennec-abi and the core each,
6.7 KB no stable flag merges; dlmalloc's 8.5 KB stays, against an
allocator of the module's own under memory a page never gets back.
Measured in turns against main, in process (load 3-5 from another
agent's YCSB through all of it, on both): a put -0.6 to -4.8%, a read by
id -1 to -3%, `in` over a hash index -6 to -22%, `lower()` and
`coalesce()` a row -3 to -4%, `match` -2%, a JSON page of ints -0.4%,
`make subquery-bench`'s union of 2 000 buckets 0.526 -> 0.444 ms; the
module in Node, interleaved over 21 rounds: `near`, a build, a filter,
`match`, a read by id and a page of vectors as JSON within 1.5%, a put
-3.3%, an `in` -6.1%; `make bench` at 30 000 x 128, twelve runs a side
twice, its writes and ANN within 1%. The same source took 19.6 KB of code off
`fennec-server` (2 407.4 -> 2 387.8 KB, `make size-report
BIN=fennec-server`) and 17.5 KB off the shell (1 526.9 -> 1 509.4).

**SQL's bytes, won back without cutting SQL** (row 42). SQL spellings
part 2 grew the module 19.5 KB brotli and SQL is core in every build, so
its parser was made smaller instead, every text reading as the same tree
(`make fennecql-corpus`: 9 815 texts, none changed, none refused or taken
that was not). Raw, gzip and brotli bytes, each against the one before:
`Parser::skip` steps past a token with no copy, where `next` cloned one
for each of 113 callers that dropped it -- a keyword a `String` made and
freed (1 349, 248, 207); in `fennec-ql` the copies and generic
instantiations a loop or `mem::take` does without -- the list's names
`ordinals` copied for every `order by`, the in-place `collect`s of `drop
index` and `create table`, a join's keys cloned, an expression duplicated,
`Vec::remove` and `swap_remove`, `flatten` (804, 396, 189; 644, 204, 157;
496, 300, 28; 753, 262, 383); the lists a word is looked for in one
loop, `among`, where each `iter().any(..)` and `chain` was a copy (555,
252, 374); `create collection` and `create table` ending in one
`collection_of`, and lists read by place rather than by value, each kind of
item an `IntoIter` of its own (1 150, 287, 123); PostgreSQL's types one
text read by a loop, `sqltypes::POSTGRES`, where a `match` compared each
name in code (635, 86, 53); one reader of an index's keys, SQL's with its
flag (228, -1, -47); the refusals' prose shortened, each still naming
the FennecQL to write (400, 161, -109). 7.0 KB, 2.1 KB gzip, 1.3 KB brotli
in all (813.7 -> 806.8, 334.4 -> 332.2, 276.2 -> 274.8 by `make
size-report`). Brotli's own dictionary and window take most of what
shorter refusals save -- a third of their raw bytes reached gzip and none
brotli -- and moves of 0.3 KB either way with the layout alone. Tried and
left out: `Parser::err` inlined (+2.4 KB raw), `Tok::describe`'s fixed
texts made one `String` (83 bytes) and one reader of `if [not] exists`
(88): LLVM had merged them already. Measured against main in turns, eight
runs a side ABBA, each begun at a 1-minute load under 2.5, natively: the
parse 10 to 19% faster (a read by id 814 -> 713 ns, a filtered `get` 1 609
-> 1 309, a SQL join 4 128 -> 3 488, `create table` alone within 1%), the
token no longer copied; parsed and run, a read by id, a filter, a SQL
filter, join and group within 3% either way, and with every function
aligned to 64 bytes on both sides within 0.6% or faster -- the join
+1.7% first, +0.5% aligned. The module in Node, interleaved over 21
rounds: the same statements within 2.2% one order and 4.2% the other,
their signs turning with it.

## Chunked memory

**The browser module grows nothing by doubling past a mebibyte.** Its
memory is never given back, so a peak stays for good. An index's vectors
are `Rows` (`vector.rs`): natively a `Vec`, in the module chunks of about
`ROWS_CHUNK` (1 MiB), a whole number of rows each, reached through where
each starts (`starts`) in a load and one bounds check -- through the
chunks' own `Vec`s a 10 000 x 128 build took 11% longer, and `row` out of
line 5% (`#[inline(always)]`). A segment of documents doubles only up to
the record that seals it (`Store::append`), where it went to 12.7 MB for
8, and the lexer sets aside a token every four bytes up to 65 536 only: a
list of numbers is one token (`Tok::Vector`, in the module too now), and
a `put` of 1 000 768-dim rows had 39 MB set aside for 7 000. 5 000 x 768
written 1 000 a request held 100 MB and holds 58, written as text 130 and
62, 10 000 of them 150 and 84; a put of 200 of them as text went 10.1 ->
7.0 ms, and builds and searches as fast (`make wasm-speed`), for 768
bytes brotli. `web/fennec.test.js` holds an index over three chunks to the
exact search, before and after an image.

A closed database's handle costs a word and is never handed out again
(fennec-wasm's `fennec_open`, reviews 5 #16 and 10 #90). The table held
each slot in line, a database and its journal whole, so a page calling
`restore` in a loop kept every closed one's size; boxed, a closed slot is
`None`, a pointer's size (`a_closed_handle_is_a_word_and_never_reused`,
100 opened and closed: ten thousand ran CI's Miri job past its 30
minutes, which interprets the crate's tests whole). Reusing a closed slot, as review 10 proposed,
would have let a closed `Fennec`, which keeps its handle, reach the
database that took it, a sibling in the same page; the native library
never reuses one either. The box is one pointer more a call; the module
is 30 bytes smaller and 109 brotli larger.

## Past the memory

**A write past the module's memory is refused, never a trap.** A page's
module has the memory its browser lets it grow to and no more, and never
gives any back. A `Vec` the memory cannot grow for calls
`handle_alloc_error`, which aborts -- in WebAssembly a trap, after which
`guarded` stops every database of the module, the page's in-memory data
lost. Under a capped memory (`--wasm-max-mem-pages=512`, 32 MiB) a replica
seeded from a server holding 100 000 rows of 470 bytes trapped at 24 MiB:
the store's segment, doubling from 4 MiB to its 8 MiB bound plus a frame,
asked 8 389 040 bytes the memory had no room for.

So the module's allocator (`Reserve` in fennec-wasm) holds 4 MiB aside once
its memory is 16 MiB, and gives it up for an allocation the system has no
room for, which is then made from it; the engine, told it is short
(`set_short`, `engine/room.rs`), refuses the next document a `put` or a
`set` would write (`room_for`, in `build_docs`, `put_with`'s loop and
`set_row`) and every block that adds as it lands (`land`, by the quota's
`grows`), the block put back as any failed one is. The reserve bounds what
it has to hold to the rest of one document's write, the putting back and
the answer. Each call into a database takes the reserve back first
(`table()`), from the memory the refused block gave back; while it cannot,
every block that adds is refused. Only 4 MiB free in one piece takes it
back (a Durable Object's module lays them where [they lay
before](js-client.md#an-objects-own-module)), and what a refused block gave
back may not be in one piece: under a
memory capped at 64 MiB and filled 500 rows at a time, the first refusal
left the module short for good, deletes or not, before this change and
after -- a page past its memory may have to open its database again to
write. The memory is counted there in pages: at
wasm32's 65 536, 4 GiB, its bytes are a 32-bit `usize`'s 0, and a module
grown there that once gave its reserve up never took it back, refusing
every write that adds from then on. What only takes away lands, and the
database's own `_` collections: a landing the memory stopped empties its
shape and writes its `_sync_shapes` row, as a server's quota lets a tenant
delete its way back.

What reads a statement or its parameters comes before any document is
written, and holds as much as they are again or more: the reserve does not
bound it. Under a memory capped at 32 MiB, a `put` of 8 000 rows of 470
bytes from the builder -- 0.5 MB of text, 3.4 MB of parameters -- at 24 MiB
trapped as its token list doubled to 262 144 places, and one of 19 000 rows
as 8.8 MB of parameters at 23 trapped in the JSON's values, made a few bytes
at a time through the reserve and past it. So the readers -- fennec-ql's
lexer at each token, its parser at each expression, the JSON reader at each
value -- ask `read_on`, refused once the call gave the reserve up
(`SPENT`, set as it is given up and cleared as each call asks it back,
`asked_back`), and `fennec_abi::prepare` asks it once more at its end: the
call asks the reserve back again before it runs the statement. `SHORT`
alone would not do: a module that cannot take its reserve back stays short
from call to call, and reads and deletes, which take little, must run.
Across 90 such writes, `insert` and `put` from 1 000 to 25 000 rows at 17
to 29 MiB of 32, the module trapped 18 times before and none after.

What asks more than the reserve at once falls back where the memory has no
room to double it. A segment is sealed short of 8 MiB and another begun
(`Store::land_sealed`), a `Mark` putting a block that sealed one back as
one that filled it; the id index and the documents' maps leave the module
short and keep the id apart, in the map their ids past the array go to
(`doubled_or_short`), so every write that needs them to grow again is
refused. They grew by what the write needed until review 11 (#104): a copy
of the whole array, which past the reserve the failed doubling had given up
found no room either -- 2^19 rows' index of 4 MiB, a memory capped at 64
MiB filled but for the reserve and 64 KiB, and a one-row `put` trapped
(`web/fennec.test.js`; now refused, the module answering on) -- and short of
it, the copy took the reserve the rest of the call needed. Kept apart, the
id costs a map entry the reserve has room for, natively held by
`an_id_the_array_cannot_grow_to_goes_apart`. A graph's map is asked with
its arrays, where a `put` places nodes (`VectorIndex::try_reserve`) and a
restore fills it (`build_restored`, `DocMap::try_reserve`): restored whole,
a slot a node, it is past the reserve from about a million nodes. The token list and a block's
frames grow by `try_reserve`, the statement refused where they cannot
(`frames_hold`, which keeps room for the claim and the sum `Block::record`
closes the frames with in place): a `put` of 12 000 rows at 39 MiB of 64
trapped as its frames doubled from 4 MiB to 8. Each is asked only in the branch
that grows: asked of every frame, the segment's `Arc` looked at twice, it
cost a 300 000-row seed 2% (1 137 to 1 160 ms at the median). A structure
that comes to double past 4 MiB in the module owes the same.

What the reserve still left able to stop the module, found by the outside
review of 19 December and each met under a capped memory, is now asked of
the memory before it grows, and refused where the memory has no room:

- *A read's answer.* `get tasks` of 16 500 rows of 470 bytes at 23 MiB of
  32 trapped as its JSON doubled, or as `boxed` copied it out. Each row is
  written with 64 KiB of room at least, asked -- twice that, so that the
  rows write 64 KiB before the next ask -- once they come within 64 KiB of
  the answer's end, a look at its length a row (`json::rows_array_into`;
  asked of its capacity too, the look cost 20 000 small rows 1.5%; asked
  for 64 KiB alone, every answer of two rows or more asked again at its
  second row, below): with none, the answer is an error,
  `quota: the module's memory has no room for the answer`, and what the
  statement wrote stands. `boxed` answers null where it has no room, which
  the page reads as that refusal (`#len`), where it aborted.
- *A graph's arrays and a `@hash` table.* The level-0 links, 128 bytes a
  node at `m = 16`, doubled past the memory at 131 072 nodes of 4
  dimensions under 48 MiB; a `@hash` table, which the module keeps whole
  (`maps::Sharded`), at 455 000 keys, 60 MiB of 64. A `put` asks once,
  before any document is written (`batch_holds`) -- a lone document as it is
  written, of the collection looked up for it there: its graphs for every
  node its batch places, and each table for as many keys more as it has
  documents, grown for them now where it has less. A `set` asks for its row
  (`row_holds`), a vector or a key the row holds still asking nothing --
  told by `==` first, and keyed only where `==` finds the two apart -- a
  table only where it is full, a graph only where the collection keeps one.
  Refused, the write is put back. Asked of each
  document, the tables' look cost 100 000 rows put 1 000 at a time 0.6%.
  A graph's arrays grow to a power of two of nodes, as one node at a time
  grows them (`nodes_hold`): grown by what each `put` asked, they doubled at
  multiples of the first `put`'s nodes, and puts of 3 000 vectors were
  refused from 96 000 nodes under 48 MiB with 16 MiB free, where main's
  module grew them at 131 072. The `put` refused is now the one that passes
  131 072, where main's module trapped.
- *A page's journal.* A compact with the journal on built its image by
  doubling, copied it into the journal (`bytes.to_vec()`), and a drain
  joined it and the frames into a third buffer that `boxed` copied again:
  three to four times the image, and at 51 MiB of 64 a trap. The journal
  now keeps its bytes in the buffer a drain answers, room for the drain's
  head before them (fennec-wasm's `Journal`): a compact makes its image
  straight into it (`JournalSink::rewrite_with`), each write asked by
  `try_reserve`, and a drain hands the buffer over, its spare given back. A
  record or an image the memory has no room for is refused before the
  journal takes any of it, `Error::Quota`, which `land` and a compact pass
  on without failing the database: the block is put back, or the compact
  refused, its stores compacted in memory and the journal's frames as they
  were -- records, which an image followed by them reads as the same
  database.
- *A load.* An image of 120 000 rows of 16 dimensions is 15 MB; its load
  builds as much again and more -- the graph's level-0 links, 15 MiB at
  once, its arena's 1 MiB chunks, the lists of rows it builds them from or
  the arrays it reads a graph record into -- and the first read by the
  `@hash` key builds the table whole. Asked only for the links, the load
  was refused at 32 MiB, but the review's sweep of memories met it
  stopping the module under 34 to 43 MiB as the arena took its chunks, and
  at 44 at the first read by key. Each large piece is now asked of the
  memory: the arena's chunks at the rows each will hold
  (`Rows::try_reserve`, through `VectorIndex::try_reserve`), the lists of
  rows (`room::list`), a record's arrays as `Read::new` makes them. What the
  load makes a little at a time comes from the reserve, and it stops once
  the module is short -- at each collection, row and its end, before and
  after a graph record (`room::short`) -- refused: `fennec_load` answers -1
  and empties the database, as it does for collation data it lacks, never
  1, which `restore`'s `loads` takes for bytes that are no database and
  lets go of. A load that gave the reserve up is refused rather than leave
  the module with none. A load replaces the database whole: the module
  empties it before the load begins (`emptied`), and again on any refusal
  (`took`). Loaded into as it stood, a load added the image's collections
  to what the database held under the ids the image gave them -- two
  databases that each made one collection both call it 1, and the
  journal's frames name a collection by its id, so a restore replayed one's
  writes into the other (the ninth review's reading, ours) -- and a load
  refused for its bytes returned with what it had read applied: a frame
  that does not read (the walk), or a vector no graph can be built of (the
  index build after it), left part of the image beside the database, the
  later collections' indexes built empty and the change ring reset, and
  the page threw before any live query ran again (the review's 93 and
  94). The page now runs every live query before it throws, and lets go
  of what `persist` kept at any load (`#take`). The review's atomic swap,
  a load into a database of its own swapped in once whole, was rejected:
  it holds the old database and the new one at once, about twice a load's
  peak where the database held as much as the image, and the targets
  that matter -- `openFile`, a Durable Object's restore, a replica's --
  load into an empty one anyway. Emptied first, the old database's memory
  is the load's to use. A call that begins below 16 MiB holds no reserve:
  the 15 MB image, copied in, left the memory at 15.6 MiB, and the load
  grew past 16 with none, trapping under 16 to 18, 35, 42 to 43.5 and 47
  MiB (steps of 512 KiB). A load takes the reserve from its start where its image, counted
  again for what it builds, brings the memory to 16 MiB, and is refused
  before it takes anything where the memory has no room for it
  (fennec-wasm's `loading`). The first read by key walks the ids rather
  than list them, asks the table before it doubles and stops once the
  module is short (`hash_of`, which with no look at the reserve trapped at
  51 MiB as a key's run grew): refused, the table kept unbuilt, the next
  read builds it again (`Collection::hash`). Met at every memory from 15 to
  80 MiB in steps of 256 KiB, the load is refused to 47 MiB, lands from
  47.25 with the read by key refused to 62.5, and answers it from 62.75;
  never "the module stopped". The other first reads build so too since
  review 3's WASM-2: a text, ordered, sparse or point index and one over
  several fields walk the ids (`build_ids`), stop at the next row once the
  module is short (`stops`) and ask the list they sort from of the memory
  at once (`rows_for`), refused as an answer is; `Derived::or_build` keeps
  none it refused, as `Collection::hash` alone had. Each, over 100 000 rows
  loaded under 64 MiB filled but for the reserve and 64 KiB, stopped the
  module before and is refused now, the next read with room building it
  (`web/fennec.test.js`). What the ordered, point and several-field builds
  make after the walk is held so too (review of #977): the keys an ordered
  or a point index sorts are asked at once, room for a key a row, the rows
  holding none pushed only where the memory has room, and the sort's spare
  is asked so (`sorted::keys_room`, `pushed`, `radix_sort`); the chunks the
  keys go into, the entries again, stop once the module is short and the
  build is refused after them (`Chunked::from_sorted`, `stops`), and an
  index over several fields stops at each key it inserts. A loop out of
  room stops and refuses once, after it: refused at each push, the builds
  were 1.2 KB more of the module. Over 100 000 rows the keys fit in the
  reserve; over 300 000 loaded under 64 MiB filled but for the reserve and
  7 to 19 MiB more (12 to 24 for several fields), the rows fit and the
  keys, doubled past the reserve, stopped the module. Met at every free
  room from 4 to 28 MiB in steps of 2 MiB (to 40 for several fields), each
  build is refused or answers now; an ordered index of ints answers from 16
  MiB free where it needed 20, an index over several fields, the reserve
  no longer spent on its inserts, from 32 where it answered from 26. What
  a build makes in one piece past the 4 MiB reserve -- a text index's table
  of words doubling -- still can: 300 000 distinct words stopped the module
  with 20 to 26 MiB free, the page's; [an object's](js-client.md#an-objects-own-module)
  asks at the write whether the words will fit. The guards cost the module 1 099 bytes, 365
  brotli, and those after the walk 1 392, 214 brotli; natively
  `keys_room` and `pushed` are `true` and a push, the builds as they were
  but for the `Result` they return.
- *A compact of a graph.* A compact rebuilds a graph holding tombstones
  beside the one it replaces (`build_graph`, `create index`'s too), and
  rewrites the image: under 64 MiB, 126 000 rows of 8 dimensions with a
  quarter deleted trapped as the new graph's arrays were reserved, and then
  as the image took the graph's record -- with no journal made whole only
  to be let go of (the `Sink` trait's `rewrite_with`), and a compact of
  documents alone so at 40 MiB of 64. The new graph is asked of the memory
  as a load's is, and stops once the module is short, the graph standing
  as it was. A graph record's room is asked whole as it is made, before
  any of it is written, its lists above level 0 as many as `record_bound`
  counts and those past them asked for as the levels are written
  (`VectorIndex::record_room`, `levels_into`): with no room, or once the
  module is short -- the ask itself giving the reserve up among it -- the
  rewrite is refused, the stores compacted in memory as where the journal
  refuses the image; a sink that keeps nothing counts the image rather than
  make it (`NullSink`, `Counted`). Written on where the ask had taken the
  reserve, the record's halves, made beside it, found neither memory nor
  reserve: under 64 MiB, filled through `fennec_alloc` but for the image's
  chunks and every other KiB, a snapshot of 47 000 to 48 500 nodes of 8
  dimensions stopped the module, which the room asked before the record
  had refused. A snapshot refused so throws in the page:
  `fennec_snapshot_chunks` let the refusal go and the page took the image
  up to that record for the whole one -- stored, every collection after it
  was lost -- and now answers `u32::MAX` (room) or `u32::MAX - 1`, which
  `snapshotChunks` throws (the module's own words in a chunk were 456
  bytes of it more). The image's own parts -- the records' heads and
  schemas, a graph's record copied in from the room asked for it -- grow
  a mebibyte at a time by `try_reserve_exact`, the image refused where one
  has no room (`Chunks::write`): made unasked, under 64 MiB with one free
  block of a mebibyte, a graph's record of 60 000 nodes (7.1 MB) and 4 to
  6 MiB beside it, the rest filled through `fennec_alloc`, the record had
  its room and its copy took the reserve and then stopped the module.
  Each chunk is made in the buffer it is handed out in, its room asked
  (`Chunks::take`), null where there is none, the image let go of with
  it: under 16 MiB, where no reserve is held, the second chunk of a 3 MB
  image past a filled memory stopped the module, and each chunk was made
  once more to be copied there, a mebibyte the module held twice. The
  page holds the image to the length its head says (`snapshotChunks`),
  thrown in the place of its last chunk where it is not: the cut image
  the module handed out before the refusal was answered said its body was
  empty.
- *One statement's documents.* The list of a `put`'s documents, the list
  of those it wrote, and the record a block of several collections is
  copied into as it lands are made by `try_reserve_exact` (`exactly`,
  `Block::record`), the statement refused where they do not fit -- the two
  lists of 16 documents or fewer only where the module is short
  (`docs_list`): while it holds its reserve, which covers them, they are
  made as natively.

Each is compiled into the module alone. What still doubles unasked is
smaller than the reserve or follows one of these: a row wider than every
one before it, the lists a graph's batch links with, a text index's words,
an ordered index, a record's tombstones and aliases as a load reads them --
the reserve covers those to 4 MiB, and past it the module still says to
open the database again. A `put` or a `set` that begins below 16 MiB holds
no reserve for that call: one statement that takes a page's module from
under 16 MiB to its browser's end can still stop it. A mid-call taking of
the reserve where a call grew past 16 MiB was tried and dropped: no
memory of a sweep of 261, nor any test, needed it once loads take it. A replica's apply that the
journal refuses fails the database as a storage error, rather than put the
records back: its cursor and the records it landed before would have to be
told apart. The review's suggestion for the load -- the page asking room
for about the image's size again before it hands the image over, as
`roomIn` asks for a seed -- was tried and dropped: the 15 MB image passed
it at 32 MiB and the load trapped all the same (a vector image's load builds
about twice the image), asking twice its size would refuse images of
documents alone that load, and the 15 MB grown and freed left the module
short after a load that main's module finished with its reserve held.

`fennec_alloc`, the page's buffers, hands out the system's memory and never
the reserve's: a text, a parameter or an image the memory cannot hold is
refused before anything runs (`#write`, `#room`), and a sync's seed asks
whether the memory can grow by its text's bytes before its first write
(`roomIn`, [js-client.md](js-client.md#seeds-in-parts)), the replica left as
it was. Pages grown for that ask stay for the seed that asked. Natively
`Reserve` is the global allocator too, holding no reserve -- only the
module's calls take one -- so a buffer `fennec_alloc` makes with `System`
is freed through the allocator that made it (`fennec_free`, the `Vec`
`fennec_load_owned` makes of it), as in the module: left natively to std's
own allocator, the system's too at run time, Miri read the pair as two
heaps, undefined behaviour (`make miri`).

*What it costs.* The module: 878 201 bytes against 878 214 raw, 364 581
against 364 735 gzip -9, 301 498 against 301 596 brotli -q 11 (main, then
this, `make wasm` on macOS); built without its `#[global_allocator]` the
same tree's is 6 221 bytes larger. 200 000 rows in 1 000-row puts, each module in one
Node process alternately: 490.6 ms on main against 489.9 (median of 11).
A 300 000-row seed of 170 bytes a row from `sync()` to `ready()`: 1 135.0
against 1 143.0 ms (median of 15 alternate rounds, Node on an M1, load
under 2), the module at 85.8 MiB against 84.4 after it. The readers' looks
and the token list's and frames' fallbacks: 879 179 bytes against 878 214
raw, 365 190 against 364 735 gzip -9, 301 937 against 301 596 brotli -q 11;
the same seed 938.1 against 936.5 ms (median of 15 alternate rounds, load
2.5 to 2.9). The allocator's retry written as a loop, its reserve an
`AtomicPtr` -- a static `Sync` with no `unsafe impl` -- and an answer's
buffer made in the block that fills it: 879 140 bytes against 879 179 raw,
365 179 against 365 197 gzip -9, 301 767 against 301 847 brotli -q 11; the
retry handed a closure it called twice was 879 443, the call written twice
879 178. Each is compiled into the module alone: a native build reads
and writes as it did. A page whose memory stays under 16 MiB holds no
reserve and pays nothing.

The review's guards (the list above): the module 879 134 bytes against
882 805 raw, 365 164 against 366 600 gzip -9, 301 849 against 302 858
brotli -q 11 (main, then this, `make wasm` on macOS; Ubuntu 24.04's brotli
1.1.0 and zlib give the same); without the indexes +2 669, +1 037 and
+1 036, with no feature +2 735, +1 104 and +1 064 (`make size-report
BASE=origin/main`). The most of it: the graphs' and tables' looks
(`graphs_hold` 474 bytes, `batch_holds` 195, `hashes_hold` 168, and 345
and 196 in `execute_inner` and `set_row` that call them), the load's
arrays asked (`VectorIndex::try_reserve`, 218), the database a refused
load empties (`took`, 101 more than `missing`), the answer's room
(`String::try_reserve`, 177) and the first read's table kept unbuilt
(`Collection::hash`, 155). It buys a page that writes, compacts, reads,
loads or indexes past its memory a refusal where it lost every database
of the module. The client: 298 499 bytes against 298 920.
The native build is the same code to the byte: the perf gate's program
(`cargo build --release -p fennec-http --example gate --features
fennec-abi/sync`, on macOS) has one `__text`, 3 383 296 bytes, one
SHA-256, on main and with this. In the module, main's and this one
alternately in one Node process, 21 rounds, fastest: 100 000 rows put
1 000 at a time 173.3 against 172.8 ms, a `set` of 20 000 rows 31.4
against 31.4, 10 000 vectors of 16 dimensions put 1 000 at a time 1 120.0
against 1 114.3 (a batch grows its graph's arrays once), five answers of
20 000 rows 71.0 against 71.4 (+0.6%; medians +0.8%). The same rounds of
main against itself differ by 0.1% at most.

The review's second round -- a load, a graph's compact and a graph's
growth at every memory: the module 885 513 bytes against main's 879 134
raw (+6 379), 368 077 against 365 164 gzip -9 (+2 913), 303 971 against
301 849 brotli -q 11 (+2 122); without the indexes +3 756, +1 464 and
+1 391, with no feature +3 813, +1 566 and +1 530 (`make size-report
BASE=origin/main`). Of the round's own +2 708, +1 477 and +1 113: the
arena's chunks asked (`Arena::try_reserve`, 1 292 bytes, a copy for each
of `f32`, `f16` and `int8`), a record's arrays asked (`Read::new`, 507),
the load's rows and checks (`rebuild_indexes_with`, 482), the graph
record's room (`image_into`, 250, and `VectorIndex::record_room`), and the
nodes' growth (`graphs_hold`, 720 with the previous round's). It buys a
page that loads, compacts or grows a graph past its memory a refusal at
every memory a sweep of 261 met, where the previous round's module still
stopped at 62 of them. The native build is still main's to the byte:
the perf gate's program has one `__text`, 3 383 296 bytes, one SHA-256,
with this and on main. In the module, each pair alternately in one Node
process, 21 rounds, both orders averaged -- whichever module a process
loads second read up to 2.5% slower, main's against itself 0.3% at most: against
the previous round, 100 000 rows put 1 000 at a time, a `set` of 20 000
and five answers of 20 000 rows within 0.4%, 10 000 vectors of 16
dimensions put 1 000 at a time 0.7% faster; against main, puts +0.7%,
sets +0.8%, answers +2.2% (the previous round's look at an answer's
length, measured there at +0.6% one way round), vectors 1.2% faster
(fastest of each).

*The guards on the hot paths.* A measurement of 20 December found the
second round's module slower than the module before the guards on four
paths every read or write of a kind takes. Its harness drives each module
through its own `web/fennec.js` in one Node process beside the other, every
workload alternately round by round and each pair both orders round, the
module before the guards beside a copy of itself for the floor; each finding
was traced by a CPU profile and by a build with that guard compiled out.

- *An answer of a few rows*: 2 rows +19%, 10 rows +12%, 100 rows +1.4%, a
  10-row `near` +1.6%. Asked for 64 KiB, an answer was left 64 KiB of room
  and its mark at its length, which its second row passed: every answer of
  two rows or more asked again and grew to 128 KiB by a `realloc` that in
  dlmalloc copies the old 64 KiB whole, 1.2 us an answer. It now asks for
  twice the room, its mark 64 KiB short of the end (`room_for_rows`): an
  answer under 64 KiB asks once, and a long one doubles as before.
- *A `set` on a collection keeping a graph*: +6.3%, 0.5 us a row.
  `row_holds` keyed each graph's vector and each `@hash` field of the row
  and of the version it replaces, by `hash_key` into allocations of their
  own, whether the `set` wrote the field or not. It now compares a vector, a
  text or an int as it is first and keys only what that finds apart
  (`room::kept`; what it finds equal is keyed alike), and asks a table only
  where it is full. By `Value`'s own `==` the comparison was 524 bytes more.
  Compared so at every row, the graph's vector with itself, a `set` by
  `n` still read +0.4 to +2.9% from A (a review's 150 rounds each way), and
  a build with `row_holds` compiled out 0.9 to 2.8% faster than with it:
  the graphs are now asked only where a pair of the `set` writes a graph's
  field (`row_holds`, the pairs' positions in the schema), a field no pair
  writes being the one the row held -- the module registers no hook to
  change it.
- *A `put` of one row*: +2.2%, from its statement's two lists asked by
  `try_reserve_exact`, two and a half times what `Vec::with_capacity`
  takes (a CPU profile), and `batch_holds`, which looked the collection up
  again. The two lists of 16 documents or fewer are made as natively while
  the module holds its reserve, which covers them, and asked once it is
  short (`docs_list`); a lone document's room is asked as it is written, of
  the collection the loop looks up, and only where a table is full or a
  graph may take a node (`doc_holds`). `batch_holds` keeps what it buys: a
  `put` of 20 000 rows 4.5% faster than before the guards, each table grown
  once.
- *A snapshot with a graph*: +0.5%, put down to `record_room`, which walked
  every node's levels, and the ids for their width, before the record was
  made. The room is now asked as the record is made, where its widths are
  known (`serialize_graph_into`), its lists above level 0 counted as
  `record_bound` counts them -- twice the `n / (m - 1)` the levels come to
  on average, and sixteen -- and those past that asked for as the levels
  are written (`levels_into`): about 45 KB more asked of a 10 000-node
  graph's 0.86 MB, and no walk. A build with that ask compiled out measured
  as far from A as the module with it (+0.1 to +0.7%): what is left of the
  +0.5% is not the ask.

The same harness, this module against the one before the guards (A,
caa20a8a) and the second round's (B, main), each pair in one process each
way loaded and each way round: every workload 36 rounds, the quick ones a
review of this round touched 150 rounds more, and those still widest 300
more; rounds run while the one-minute load was over 2.5 left out. Each cell
the median of the runs' paired medians, and their range, beside B against A
as the 20 December runs measured it and A against its copy:

| workload | B against A | this against A | this against B | A's copy against A |
| --- | ---: | ---: | ---: | ---: |
| `get` of 2 rows, ×2 000 | +19.4% | +1.0% (−3.1 to +3.2) | −16.3% | −0.8% (−3.5 to +2.7) |
| `get` of 10 rows, ×2 000 | +12.0% | −0.4% (−1.2 to −0.3) | −9.7% | +0.2% (−1.2 to +2.4) |
| `get` of 100 rows, ×500 | +1.4% | −0.4% (−0.4 to −0.2) | −2.2% | −0.1% (−0.3 to +0.6) |
| `near ... limit 10`, ×300 | +1.6% | +0.4% (+0.3 to +1.2) | −1.1% | −0.0% (−0.3 to +0.1) |
| `set` by key, ×2 000 | −0.8% | −0.4% (−3.8 to +2.5) | −0.9% | −1.5% (−6.0 to +2.3) |
| `set` by key, graph kept, ×2 000 | +6.3% | +0.4% (−2.5 to +2.9) | −5.6% | +0.1% (−4.9 to +2.1) |
| `put` of one row, bare, ×2 000 | +2.2% | +1.0% (−2.4 to +2.8) | −1.4% | −0.8% (−2.3 to +3.2) |
| the same, journaled | +2.2% | +0.9% (−0.8 to +1.6) | −0.6% | −0.8% (−2.8 to +0.7) |
| `put` of 20 000 rows | −4.3% | −4.4% (−4.7 to −4.1) | +0.5% | −0.0% (−0.5 to +0.2) |
| snapshot, 10 000 nodes | +0.5% | +0.5% (+0.4 to +1.0) | +0.2% | −0.0% (−0.3 to +0.2) |
| `compact`, 8 000 rows, journaled | −0.2% | +0.5% (+0.1 to +0.6) | +0.1% | +0.0% (−0.1 to +0.1) |
| `persist` after each of 200 puts | +1.2% | +2.2% (+0.7 to +6.2) | −0.3% | −0.6% (−5.0 to +1.7) |
| first read by key after a load | −0.0% | +0.5% (+0.3 to +0.6) | +0.1% | −0.0% (−0.2 to +0.3) |

Every other workload of the harness -- reads by id and key, answers of 1,
1 000, 5 000 and 20 000 rows, vectors put, loads and restore -- is within A's
copy of A or faster. The four paths are B's again or faster than A: answers
of 2, 10 and 100 rows 16.3%, 9.7% and 2.2% faster than B, a `set` on a
collection keeping a graph 5.6%, `near` 1.1%, a lone `put` 1.4%. What stands
past A's copy -- the snapshot +0.5%, a `compact` +0.5 to +0.6% and the first
read by key +0.5%, each as far from B (+0.1 to +0.2%), and `near` +0.4%
(+0.3 to +1.2), 1.1% faster than B -- is not these guards by the probes: a
build with the snapshot's ask compiled out measured +0.1 to +0.7% from A, one
with all three of the single `put`'s guards compiled out +1.5 to +1.9% (200
rounds each way round), as far as the module with them, and A's own tree
with one inert function added moved the long workloads by 0.4% at most. The
first read's table, asked a key at a time (`hash_of`), and the build paths'
looks were not measured apart. `persist` is a 0.5 ms round trip through the
fake IndexedDB: +1.0% from A in 300 rounds each way, A's copy -0.1% (-1.0
to +1.6). The module: 886 557 bytes against main's 885 513 raw (+1 044),
368 524 against 368 089 gzip -9 (+435), 304 388 against 303 971 brotli
-q 11 (+417); without the indexes +800, +294 and +133, with no feature +824,
+349 and +357 (`make size-report BASE=origin/main`): `serialize_into` +460
with the record's room, the levels' count and the look at the reserve
after each ask (22 bytes), `execute_inner` +420 with the `put`'s lists and
its lone document's look, `hashes_hold` +181, `set_row` +85 with the look at
the fields a `set`'s pairs write, fennec-wasm +74 with the snapshot's
refusal, `image_into` -212. The native build is still main's: the perf
gate's program has one `__text`, 3 383 296 bytes, one SHA-256, built from
main's sources and from this in one target directory.

Capped tests hold what this changed (`web/fennec.test.js`): a snapshot of
47 000 and of 48 000 nodes whose record only the reserve has room for, under
64 MiB, is refused and the database answers on, its image whole once the
memory is given back -- with the look at the reserve after the record's ask
removed the module stops, with the refusal let go of the image is cut
short -- and a `set` that fills a `@hash` table or a graph to its doubling,
the memory filled but for 6 MiB, is refused at the row that would double
it -- with either of `row_holds`' asks removed the module stops. A fold of
a page's stored chunks takes its snapshot after the drain: refused, it
appends the frames drained as they would have been (`persist`, `openFile`'s
flush), where thrown on they were nowhere (`web/fennec.persist.test.js`,
`web/fennec.file.test.js`). Not held by a test: `docs_list`'s look at the
reserve, which matters only to a `put` that begins short with room for its
parse and parameters, made unasked before it, but not for a list of 16
documents or fewer.

*Rejected.* A reserve of a fraction of the memory, which would cover every
doubling: an eighth is 12.5% of what a page past its memory could hold,
taken from the pages it is for. Checking room at each statement for what it
might need: an index's doubling is not known before it is asked for, and a
check that grows the memory grows it for good. Landing a seed in one block,
which would put it back whole: the block's undo held 168.9 MB against 68.7
([js-client.md](js-client.md#seeds-in-parts)). Fallible allocation through
the store and the indexes (`try_reserve` and a `Result` at every push): the
write path of every build for what only the module meets; the arrays
found to double past the reserve take it, the rest the reserve covers. A
check at a call's start for room in proportion to its text and parameters:
a reading takes from about their size to many times it by its shape, a
token a place of the list whatever its text's length, so the check either
refuses what fits or passes what does not.

## The module's bytes held

**What a page downloads is held to a budget, and the module's byte rules
are checked in it.** `tools/size-budgets.json` holds, beside the binaries a
release ships, what a page downloads (`browser`): `fennec.wasm`, the two
test builds `fennec-lite.wasm` and `fennec-min.wasm`, the client modules a
page loads with no build step (`web/fennec.js`, `builder.js`, `http.js`),
an app that connects to a server through `@fennecdb/web/client` bundled by
esbuild (`app-client`), the same app through `@fennecdb/web` (`app`) and
fennec studio's first load (`studio`) -- each in every compression the
docs quote of it: raw bytes, `gzip -9` and `brotli -q 11`, but the
studio's, which is the gzip `fennec-server` sends
([http.md](http.md#the-studios-files-as-gzip)). CI's required test job (`test (ubuntu-latest)`) measures each in the step that holds the
docs' figures to the modules it built (`site/build.py`'s `check_claims`),
once, and hands the figures to `tools/size_budgets.py` (`run_browser`).
A figure past its budget fails, and so does one further under its
`measured` than its room, or an entry whose budget its `measured` does not
give; the failure names the artifact, the compression and the figure and
prints the `measured` and `budget` to write, and a pull request that grows
one past its budget writes them and says what the bytes buy. The table of
every figure goes to the job's log and summary. An entry no run measured
(no `brotli`, no esbuild, a module not built) fails under CI too.
`tools/test_size_budgets.py` (the fmt job) holds the refusals and the
file's entries. The pages quote `fennec.wasm`'s and `fennec-min.wasm`'s
`measured` to the digit as the module's two ends, and the rest of their
figures within 1% of the built files, as before (`size_drifted`).

At this pull request (main `38528a13`, 2026-12-05), in bytes; the module
is the one CI builds, to the byte -- the site workflow's build of that
commit, served as `fennecdb.com/fennec.wasm`, has the same SHA-256 as the
one measured here, and Ubuntu 26.04's `brotli` 1.2.0 and Python's zlib
1.3.1 compress every file to the same bytes as this Mac's 1.2.1 and
1.2.12:

| artifact | raw | budget | gzip | budget | brotli | budget |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `fennec.wasm` | 872 281 | 878 824 | 361 721 | 364 434 | 299 057 | 301 300 |
| `fennec-lite.wasm` | 636 357 | 641 130 | 266 215 | 268 212 | 222 569 | 224 239 |
| `fennec-min.wasm` | 575 072 | 579 386 | 237 297 | 239 077 | 199 101 | 200 595 |
| the client modules | 290 940 | 293 123 | 90 263 | 91 287 | 76 178 | 77 202 |
| `app-client` | 36 211 | 37 235 | 13 096 | 14 120 | 11 862 | 12 886 |
| `app` | | | | | 15 734 | 16 758 |
| studio's first load | | | 76 895 | 77 919 | | |

The 1.0 plan had asked for fixed ceilings instead: the module 865 KB raw,
357 gzip and 295.0 brotli (it is 851.8, 353.2 and 292.0), the lite build
219 brotli (217.4), the one with no feature 195 (194.4), the client
modules 62 (74.4: twelve KB past it, the sync layer and the page's
persistence of the releases since) and the client entry's bundle 14
(11.6). A fixed ceiling holds nothing until a figure reaches it, and the
client was past its own before it was written down; each budget here is
what this commit measures, so the next growth is said where it is made.

The room: 0.75% of `measured` either way, the tolerance `sizes.json` held
the module's two ends to the build with, and never under 1 024 bytes. A
module's compressed sizes move by up to 0.3 KB with the layout of its
bytes alone (two lines of comment at the top of `engine.rs` moved brotli
46 bytes, through the line numbers its panics carry), the docs quote the
small artifacts in whole KB, and 0.75% of the client entry's 11 862 bytes
of brotli is 89. Two unrelated recent commits that touched the client, as
`site/build.py` measures each against its parent: #679 (a page's
persistence) moved the `app` bundle +25 bytes raw, +3 gzip and +0 brotli,
and #551 (a seed's `put` parameter) +0, +0 and +7; studio's first load
moved +162 and +195 bytes of gzip in #665 and #621. Each is inside the KB.
The client modules, which a page loads whole, grew +581 bytes of brotli
in #551, inside the KB, and past it in each sync change since: +3 110 in
#621, +2 769 in #664, +2 679 in #665, +2 373 in #678 and +4 372 in #679 --
each of these five would now have written its measurement and said what
the bytes bought.

Why one file, and this one. The module's two ends had a two-sided budget
already, `sizes.json`'s, and the rest had none: `fennec-lite.wasm`, the
client, the bundles, studio and every gzip figure were held only by the
whole-KB figures the docs quote, which a pull request could move with
them. Grown to hold the rest, `sizes.json` would have kept its writer,
`make wasm-sizes JSON=1`, which builds the module 28 times on the
contributor's machine, and taught it to measure what `site/build.py`
measures a second way (esbuild's bundle, studio's page); a pull request
that grew the module 1% would have run it to write two figures. Beside
the binaries, a contributor reads one failure in the test job, naming the
figure and the two numbers to write, and edits the file the binaries'
budgets are in, judged by the same script. So `sizes.json` lost its two
ends, which would otherwise have held the module twice, and keeps what
each feature adds and saves and the code by crate, written at a release
(RELEASING.md); `wasm_sizes_drift` went with them. The pages' figures of
the two ends are the budgets' `measured` now, and the module with none
moved 194.2 -> 194.4 KB brotli on three pages with that (`sizes.json` had
it at 198 893 bytes, written 2026-11-29).

**The byte rules, checked.** Two pieces of the standard library came into
the module once for one call each and were taken out by hand: a `str`
slice's panic (`core::str::slice_error_fail`, with the formatting of a
`char` and Unicode's tables it brings) and `{}` on a float
(`core::num::flt2dec`, Grisu with Dragon and its bignum behind it). After
`make wasm wasm-lite wasm-min` the test job runs `tools/module_bytes.py`
over the three modules, on each runner of its matrix, its test over small
fixtures first (`tools/test_module_bytes.py`), so CI builds no second
module. A module that ships has no names -- `strip = true`, and the link's
`--compress-relocations` refuses debug information -- so the check reads
bytes each piece puts in it: the slice panic's two messages as 1.100.0
words them ("... is not a char boundary; it is inside ... (bytes ... of
string)", "... is out of bounds for string of length ..."), and
flt2dec's source path (`flt2dec/strategy/`, which its assertions' panics
carry) and any one entry of Grisu's 81 cached powers of ten, each its
64-bit mantissa and two exponents as the module lays them out, 12 bytes.
Each probe was shown against a module with one use planted in
`fennec-core`, built by `make wasm`, checked, and the file put back and
touched:

| `fennec.wasm` | raw | gzip | brotli | `tools/module_bytes.py` |
| --- | ---: | ---: | ---: | --- |
| main (`38528a13`) | 872 281 | 361 721 | 299 057 | passes; so do `fennec-lite.wasm` and `fennec-min.wasm` |
| `Calc::bound` slicing `&name[NEW.len()..]` where it takes `strip_prefix` | 879 667 (+7 386) | 365 112 (+3 391) | 301 992 (+2 935) | fails: both messages, at bytes 807 698 and 791 078; no probe of flt2dec |
| `num::f64_into` writing `format!("{}", x)` for `x > 1e300` | 896 075 (+23 794) | 371 314 (+9 593) | 306 952 (+7 895) | fails: the source path at byte 813 254, Grisu's table 81 of 81 from 893 015; no probe of the slice |

Probes rejected: Dragon's own tables, 10^32 to 10^256 in 32-bit limbs,
which the planted module does not hold (10^16's two limbs it does, and so
does main's, being a `u64` any code may hold); Grisu's mantissas without
their exponents, which any table of powers of ten in 64 bits or more may
hold -- the standard library's parser has one, the 12 KB the crate keeps
out by `num::parse_f64`, which the check would then name as flt2dec.

A toolchain that worded the messages otherwise, moved flt2dec's source or
laid the table out otherwise would pass a module that holds them. So the
check first finds every probe, whole, in the wasm32 `libcore` of the
compiler `rust-toolchain.toml` pins -- its sysroot found as `make wasm`
finds its compiler, `--libcore` naming another -- where the pieces' code
and bytes come from, and fails naming each probe it lacks: in the bump's
own pull request, which plants the two again, as above, and moves the
probe. 1.100.0's `libcore` holds every probe (each message and the path
once, Grisu's entries 81 of 81), as 1.99.1's does; a copy of 1.100.0's
with "is not a char boundary" reworded to as many bytes failed naming that
message, and one with the path renamed and each entry's two exponents
swapped failed naming the path and the table, 81 of 81 missing. A probe
`libcore` holds is one a module calling the piece can carry, not proof it
does: the planted runs above are that, at this toolchain.
`tools/test_module_bytes.py` holds the refusals over small fixtures.

`clippy::string_slice` is denied in the clippy job's wasm32 run and its
loop of feature sets, where `fennec-core`, `fennec-ql`, `fennec-abi` and
`fennec-wasm` compile for the browser. It found six slices, none in the
module that ships (whose bytes, SHA-256 and all, are main's after the
change), each now in the form its crate takes: two `&sel.collection[..]`
in `engine.rs`, `as_str()`, the same code; a webhook condition's
`event.<path>` sliced after `starts_with`, `strip_prefix` now, in
`named::hook_condition_refused`, a `#[cold]` check of a declaration; and
three in `fennec-abi`'s sync, a JSON object's members (`members`, which a
seed and every change event read) and a statement's text by the lexer's
spans (`Sync::write`), now `get` with the refusal the code around each
gives. Indexing a `str` by a range is `get` with a panic on `None` in the
standard library, so the path a run takes is the same checks and the same
branch; the gate's `sync-apply` workload reads change events through
`members`, and the pull request's `perf (instructions)` job counts it.
