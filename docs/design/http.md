# The HTTP server

The long form of the invariants [crates/fennec-http/CLAUDE.md](../../crates/fennec-http/CLAUDE.md), [crates/fennec-http/src/mcp/CLAUDE.md](../../crates/fennec-http/src/mcp/CLAUDE.md) (MCP's, moved there to make room), [crates/fennec-http/src/conn/CLAUDE.md](../../crates/fennec-http/src/conn/CLAUDE.md) (a connection's, moved there for the same reason, beside `conn.rs` and `conn/`) and [studio/CLAUDE.md](../../studio/CLAUDE.md) list under *The HTTP server*: the studio, MCP, idempotency keys, the audit log, request ids, traces, metrics, statement counts, the parse cache, JSON written from stored rows, connections no thread is made for, a body's ceiling, chunked bodies and slow clients (each added after the move), the OpenAPI document and the compatibility it is held to, compressed answers and the studio's files as gzip (each added after it too) -- and the open server's rule its CLAUDE.md lists under *Access* (added after the move as well), beside MCP's guard it grew from. Each section below is a paragraph moved word for word from CLAUDE.md, which keeps its rule in a few sentences and links here; "above" and "below" in them refer to the order the invariants had there, which [README.md](README.md#the-original-order) lists.

## Studio

**fennec studio is a page with no authority of its own** (`studio/`,
`fennec_http::studio`, `--studio` on `fennec-server` and `fennec-shard`; off,
`/_studio/` is a 404 as an unknown path is). Plain ES modules and CSS with
no build step, importing `web/client.js` as any page would; the files are
embedded by `include_bytes!` under fennec-http's `studio` feature, which the
two binaries turn on and the shell does not: +210 KB of each release binary
on aarch64-apple-darwin, the files 193 KB of it, and the later views 116
KB more of `fennec-server` and 99 of `fennec-shard`, their files 106 KB
-- raw, until each file was embedded as the gzip the build makes, a
quarter of a megabyte off each binary ([below](#the-studios-files-as-gzip)).
They are served before any token is asked, with a strict CSP (`script-src 'self'`, no inline script,
`connect-src 'self'` and the one `--studio-connect` origin, which is
checked to be an origin since it is written into a header), `DENY` framing,
the page `no-store` and the rest revalidated by an `ETag` of the bytes sent;
the names are not hashed, since the modules import each other by name. The
token is pasted into the page, kept in its tab's `sessionStorage` and sent
as a client sends it, so the server's scope rewrite holds the grid, the
counts and the facets to a scoped token's rows. Every statement is written
in `studio/statements.js` -- the later views' in `statements-views.js`,
a webhook consumer's test event in `statements-event.js` -- under the
same rules: values as parameters, a name refused unless it is one
FennecQL writes, the typed `where` held inside parentheses it cannot
close; writes are `/batch`es under an `Idempotency-Key`, a cell's `set ...
where id = $2 require 1`, so a row deleted meanwhile is a 412. `GET
/_whoami` is what it shows a token by: `open`, `full` or `scoped` with the
rules that apply to it, the filter as the policy writes it
(`Scope::summary_into`). The grid reads 100 rows a block, the block after
one in id order by `id > $last`, a jump or an order by offset, and draws
only the rows in view: a scroll down 100 000 rows and back took no long task,
the longest frame 18.7 ms in headless Chrome. Its first load is 71 KB of JS
and CSS gzipped (`site/build.py` holds the docs to it), served uncompressed
until the build gzipped the files: 76 955 bytes sent of 238 740 since.
The query editor, the schema, the live rows and the admin view are modules
fetched the first time each opens (`app.js`'s `LOAD`, their stylesheet
`views.css`): 23, 25, 18 and 20 KB gzipped with what they share, none of
it on the first load (`statements.test.mjs` holds both, each view under
24 000 bytes but the schema view, under 25 000 since it listed the scheduled
statements' clocks, 23 819 to 24 202, [named-statements.md](named-statements.md#what-f3-has-built);
listing the webhook consumers took it to 24 908, and their test event,
which would have taken it to 25 292, is a module of its own fetched when
Test event is first clicked, `statements-event.js`, 1 966 bytes held under
2 500, [named-statements.md](named-statements.md#what-f4-has-built)). The editor runs
the text as typed -- cut at each `;` outside strings and comments, one
statement to `/query`, several one `/batch` -- and shows the status,
`Fennec-Seq`, `X-Request-Id` (exposed to CORS for it) and `explain` of a
`get`; it is coloured by `studio/highlight.js`, `site/highlight.js` with
build.py's rules written in (`make studio-highlight`;
`site/test_highlight.py` refuses a stale copy), whose mirror is text
nodes, never `innerHTML`. The schema view shows a collection as the
engine writes it (`GET /_schema?as=fennecql`) and every change as its
statement and `/_schema/plan` of the collection as it would be; a drop
runs once its name is typed, and a text box's `change` on blur no longer
asks the plan again, which held the apply button back. The live view is a
subscription of the typed shape, refused past 10 000 rows: the seed comes
in parts the server never holds whole ([Seeds in parts](#seeds-in-parts)),
but the view keeps every row it shows and orders them again at each
write, so the bound is the page's; the admin view, for the server's token, reads
`/_stats/statements`, `/_metrics` and on a router `/_shard/tenants?bytes`
(each node's `/_admin/sizes`). The site's playground is the same studio
over a database in the page: every view reads through `state.db`, one
surface -- `run`, `batch` and `subscribe` as `FennecHttp` has them,
`request(path)` for an answer shown whole, `stats()` -- which
`connect.js`'s `Remote` answers over HTTP (its `request` the views'
`kit.js` code, fetched with them) and `local.js`'s `Local` from the
browser module in a dedicated worker (`worker.js`), as a server would
(`engine.js`): `/query`, `/batch` as one block over calls
(`Fennec.batch`, the module's `fennec_block`), `/_schema` and
`?as=fennecql` (`Fennec.describe`, `fennec_schema` modes 3 and 4),
`/_schema/plan` (the JSON description written as FennecQL, which alone
the module reads), every refusal with the status `api::status_of` gives
-- a parse's message kept whole, as a server keeps it -- and a
subscription as a `Fennec.live` of the shape whose differences are the
change. The token, the tenant, the admin view and the file's sizes are
left out rather than faked, "Running in your browser." where the token
was, with Keep it in this browser (`persist`, off by default) and Reset
data. `studio/test/transport.test.mjs` sends the same statements, batches,
schema requests and a subscription's writes to a debug fennec-server and to
the module and holds every answer equal; a server's change also names as
deleted a written row its shape never held, which a view passes over, and
the test drops those. `site/build.py` serves the studio's own files in
`dist/studio/`, minified and named by their hash with every import
rewritten, the page `studio/index.html` with `data-mode="local"`, which
`app.js` takes to wait for `site/playground.js` to call `local(db,
{examples, first})`, and `local.css`; the playground frames it between the
site's header and footer, since both stylesheets name `.top`, `.btn` and
`--sun`, and `_headers` lets the site alone frame `/studio/*`. A
server's first load names none of it (`statements.test.mjs`) and grew
1.1 KB gzipped for `Remote` and the branches; the module 3.4 KB, 1.0 KB
brotli, `describe` 1.5 KB of it. The playground's studio is 72 KB of JS
and CSS gzipped beside the module's 200 KB brotli, its first answer
150 ms after the page is asked for with the cache off on this machine and
1.6 s over a throttled 4G, Lighthouse 98, 100, 100 on a phone.
`make studio-test` runs it in Chrome (puppeteer-core, `studio/`'s one dev
dependency) against a debug server, a tenant node and a router; on macOS
Chrome 148's new headless mode never answered puppeteer's clicks, so the
harness prefers the headless shell, and it builds the site and drives the
playground as well (`local.test.mjs`). Before a process's first launch the
harness reads Chrome's own files through (`warm`): on a fresh GitHub runner
a cold launch faulted its binary in for 5 to 20 s of the 30 puppeteer waits
for its endpoint, and once past them every e2e test failed in its hook;
read first, 457 MB in 2.5 to 13 s, the launch took 0.2 to 1.6. The shop's
and Kestrel's Lighthouse steps read Chrome so too
(`examples/{shop,analytics}/scripts/warm-chrome.mjs`, run first by
`lighthouse.sh`): Lighthouse's chrome-launcher waits 25 s (50 polls of 500
ms) for Chrome's endpoint, and the shop's job once failed in its first
launch of Chrome, 25.4 s after its last test passed, `waiting for dynamic
debugging port in chrome-err.log` with Chrome still running. The log holds
no more, so GitHub's disk is the cause that fits, not one proved. In a
Debian container of three cores with its page cache dropped and its reads
of the disk held to 80 a second (a cgroup's `io.max`, which Chrome's page
faults of some 77 KB each feel and a sequential read of mebibytes hardly
does) that launch failed with that error after 27.8 s in two runs, took
16.0 s at 150 a second and 7.7 at 300 (1.0 unthrottled); reading Chromium
first took 4.7, 2.5 and 1.2 s and the launch after it 5.6, 3.0 and 1.5
(the libraries Chrome links from outside its directory are not read). The
router run's one timeout did not come back in twelve runs at a load of 27 (busy
loops on every core, three suites at once); a run filtered by name charges
its first test with the `before` hook's 100 000-row seed, about 10 s, which
is the hook's and not the router's.

An app embedding the studio -- the desktop app's window on the
`fennec-server` it started for a file (#381) -- hands it a session as
`window.fennecHost.session`, `{server, token, tenant}`, frozen and written
by a preload before the modules run. The preload defines it only where
`location.origin` is the origin the app started or connected to, and names
that origin as `server`: a preload runs in every document the window
loads, and a page of another origin -- a redirect's, a proxy's sign-in
page -- would read the token from it, which no check of the studio's can
stop. Keeping the token from other origins is the app's; the studio's own
check refuses only a session naming a server other than the page's. A
preload in an isolated world -- Electron's under its default context
isolation -- defines nothing the page sees: there it goes through
`contextBridge.exposeInMainWorld`, whose copy must pass `Object.isFrozen`.
`connect.js` reads it once as it loads, and only a plain object, since an
element with the id `fennecHost` is `window.fennecHost` too by named access,
its fields read once each, so a getter cannot answer one way to the check
and another to the use; takes the session only frozen and naming the
page's own origin, so the studio sends its token to no server but the one
that served the page; and keeps nothing under a host: `save` writes
nothing and a session in `sessionStorage` is not read. The spike's preload
had written `sessionStorage["fennec-studio"]` for `saved()` to find, a
private contract on a key that put the token in storage. `app.js` shows no
Sign out and no sign-in form under a host: a refused token or a session it
cannot take is said on a page of its own, since a token typed there would
be a connection the app never sees; the expiry's toasts and a 401
(`explain`) say to connect again from the app. The first load grew from
66.3 to 67.3 KB gzipped. `e2e.test.mjs` holds it with a page that defines
`fennecHost` before the document's scripts, as a preload does: the session
taken and taken again on a reload, its token in no storage, another
token's session in `sessionStorage` passed over, a refused token, and a
session for another origin or not frozen sending no request.

The desktop app also serves a file to other apps and backs it up, with
nothing of the format written by the app: a new file is made by a server
started on it for a moment, an image is `fennec backup`'s, a file from one is
`fennec restore`'s (the shell is bundled beside the server). A served
database's window is a window on that server, handed the same session, so a
file has one server of the app's at a time, and `<file>.lock` turns away
another program's. Its token is made once and kept in the Keychain sealed for
the file's path, reaching the server in its environment as a window's does;
the server watches its stdin like every other the app starts, so it stops
with the app, and a relaunch lists it stopped rather than starting it: a
login item would outlive the app with nobody holding its stdin and its token
where launchd reads it. Every server the app starts carries a replication
token in its environment and `--replication-buffer 1`, since a backup speaks
the replication stream and takes an image, not the writes a lagging replica
is sent (under `--sync off`, which refuses the token, a backup is refused). A
port asked for is refused when anything answers on 127.0.0.1 there: the server
binds with SO_REUSEADDR, under which macOS let a second server bind
127.0.0.1:P beside a first's 0.0.0.0:P, and the app reaches its servers on
127.0.0.1 with the token. `fennec restore` wrote over the file at its output
while a server served it (exit 0), so the app restores into a name of its own
and puts the result in place with `link`, which refuses a name that is taken.

### The studio's files as gzip

**A studio file goes as its build's gzip, under that gzip's own tag**
([studio/CLAUDE.md](../../studio/CLAUDE.md); `crates/fennec-http/build.rs`,
`studio.rs`, `gzip/deflate.rs`'s `compress_best`, `gzip/inflate.rs`). Every
file was embedded raw -- 389 377 bytes, two fonts among them -- and every
answer but the page's carried an `ETag`, which [the rule
above](#compressed-answers) keeps from gzip: a first load sent 238 740 bytes
(the page, its stylesheet and the twelve modules it preloads) to a browser
that takes gzip on every request, and both binaries carried every byte.

`build.rs`, the workspace's first build script, lists the files (`FILES`,
moved there from `studio.rs`'s table), gzips each with the crate's own
deflate taken by `#[path]` (no crate, by the zero-dependencies rule; the
compressor moved to `gzip/deflate.rs` so that it names nothing of the
crate), inflates each member back with the crate's own inflater and fails
the build unless it is the file, and embeds the gzip alone with the two
tags and the file's length (`OUT_DIR/studio.rs`, which `studio.rs`
includes). A file gzip does not shrink -- the two woff2 fonts, compressed
already -- is embedded and sent as it is, to everyone, under one tag and no
`Vary`. Without the `studio` feature the script embeds nothing: the shell
carries no file and no inflater.

**The build's search.** A request's compressor (greedy, a chain of 8, a
match of 32 taken at once) gave the first load 83 221 bytes, past the
80 000 it was to come under. `compress_best` is zlib level 9's search on
the same blocks and codes: lazy matching (`deflate_slow`'s: a match is
written only once the next position has found none longer), a chain of
4 096 candidates (1 024 past a match of 32), a match taken at once only at
258, every position hashed and no step over a run of misses. Over the 23
files it shrinks: 119 189 bytes, against `gzip -9`'s 119 144 (Python's
zlib) and the request compressor's 128 515; the first load 76 955 against
76 895 and 83 221. It took 5.5 ms for the first load's 238 740 bytes on an
M-series core (the request's compressor 1.8 ms; load average 5.4, an
emulated build beside it), some 11 ms for every file, once a build.

**The identity, inflated once and kept.** A client whose `Accept-Encoding`
takes no gzip -- none sent, `gzip;q=0`, `identity` alone -- is sent the
file, never a 406: RFC 9110 lets identity always be sent, and a 406 would
have given a `curl` without `--compressed`, a script or a proxy that strips
the header no file at all. The inflater (`gzip/inflate.rs`, RFC 1951 and
1952, one table a code as deep as its longest length) ran 327 MB/s over the
studio's files on an M-series core: `builder.js`, 74 667 bytes, in 263 to
272 us, against 1.2 us for the copy main's answer made of a file's bytes.
An inflate a request would have made such a client's request some 200
times the work main's copy was, so each file's identity is inflated the
first time a client taking no gzip asks for it and kept (`Studio::identity`,
a `OnceLock` a file): every later answer is written from it. It costs at
most the files' own 369 265 bytes of heap, file by file, and only in a
process such a client has asked; a browser never does, every one sending
`gzip`.

**What a request pays.** Neither representation is copied into its answer:
`studio::Answer` is the answer's head and the file it sends, the embedded
gzip or the kept identity, written from where it is in the one `writev`
every answer makes (`Response::write_body`). Main copied the file into each
answer (`to_vec`), and so did this change's first form: a large allocation
a request, which musl's malloc -- a release's static binary's -- maps and
unmaps for the larger files. `strace -c` over 400 rounds of the first
load's thirteen files: main made 7.3 `mmap`s and as many `munmap`s a round,
with 54 page faults; the first form, its identities kept, 9.1 and 56 --
mallocng lets go of a size class's emptied group while another of the class
has room (`okay_to_free`), and the kept copies were of the answers' sizes.
A client taking no gzip was 1.5% to 2.1% under main in four benches, behind
in 32 of their 33 rounds, though it ran 3% fewer instructions (callgrind:
26 480 a request against 27 284), and without `Vary` it was still 1.5%
under: the allocator, not the header's 23 bytes, as the first form's text
had it. Written from where they are kept, 400 rounds map nothing and fault
0.02 times a request, and a request runs 22 959 instructions taking no gzip
and 28 347 taking gzip, against main's 27 284 and 31 065. Held by
fennec-http's `message_peak` test
(`a_studio_file_is_answered_holding_no_copy_of_it`: under 4 KB held for
`builder.js`'s 74 667 bytes, where a copy held 77 039).

Nor does it depend on `--http-gzip` or on `gzip::local`: both weigh a
deflate's time against the bytes it saves, where this deflate was the
build's and the identity would cost an inflate; on loopback the browser
inflates the first load's 77 KB in well under a millisecond. A `HEAD` is
answered with the head of the representation its `Accept-Encoding` selects,
the gzip's length where gzip is taken, and a 304 with no `Content-Encoding`
(RFC 9110 15.4.5: a 304 carries no representation's metadata but its tag
and `Vary`). Measured in Docker (rust:1.100.0-alpine, arm64, an M-series Mac
whose load average was 4.0 to 4.7 over the run, other agents building; 0.2
to 1.7 in the container): main's `fennec-server`, the first form and this
one, each serving `--studio` on loopback, a client of 2 keep-alive
connections turning from one server to the next every 5 s, eight rounds,
the order rotated each round, asking the first load's thirteen files in
turn. The medians: a client taking no gzip 44 276 requests a second against
main's 39 919 (+10.9%, ahead in 8 of 8 rounds; the first form 39 307,
-1.5%); one taking gzip 45 358 against 39 742 (+14.1%, 8 of 8; the first
form +12.6%); a font, which goes as it is to both, 45 394 against 45 103
(+0.6%). `Vary` is a flag in the answer's padding
(`Response::vary_encoding`), as `no_transform` is, where an `extra` was two
allocations, and the studio sizes its header list once. Main with an empty
build script was within 0.3% of main on all three in the first form's
bench: the build script moves nothing.

**Tags.** Each representation has its own strong tag, both written by the
build into the table, so `Studio::new` hashes nothing at a start: the
identity's is the FNV-1a of the file, the tag main sent, so a cache keeping
the identity keeps it; the gzip's, the FNV-1a of the gzip's own bytes. A
conditional request is answered by the tag of the representation its
`Accept-Encoding` selects: the gzip's tag sent by a client taking gzip is a
304, the identity's sent by it a 200 with the gzip (another representation
was cached), and so the other way. Every answer of a gzipped file, a 304's
too, says `Vary: Accept-Encoding`, so a cache between never hands the gzip
to a client that took none. Rejected: Apache's `"<tag>-gzip"`, the
identity's tag with a suffix (its bug 45023, [Tags stay with their
bodies](#tags-stay-with-their-bodies)): it would name the gzip by the file,
so a change of the compressor -- other gzip bytes of the same file -- would
leave the old tag on new bytes.

**The frozen surface.** The studio's files are not frozen
([compatibility.md](compatibility.md#not-frozen)), and this change only
grows what a client meets all the same: a client that sends no
`Accept-Encoding`, or takes no gzip, is sent each file's bytes as before,
under the tag main sent; one that takes gzip is sent the gzip it asked for.
`crates/fennec-server/tests/studio.rs`'s
`the_studio_sends_each_file_as_its_gzip_or_itself` holds it for every file,
under the default `--http-gzip` and `off`: the identity answer the file, the
gzip answer the embedded bytes, inflated by Python's zlib to the file (an
inflater not ours, as a browser's is), each tag its own representation's,
the four conditional requests, `HEAD`, `Vary`, and the first load at most
86 000 bytes (80 000 until the client's refusals of what it cannot read,
[js-client.md](js-client.md#options), took the modules the page shares with
it from 78 913 to 83 528; `tools/size-budgets.json` holds the figure itself);
`the_studio_is_served_with_its_headers` holds the identity answers as main
sent them.

**The inflater's input.** It reads only the members `build.rs` made in the
same build, each inflated with it there and held to its file before it is
embedded: bytes this crate made, not untrusted ones, so no fuzz target is
owed ([crates/CLAUDE.md](../../crates/CLAUDE.md), *Every parser of untrusted
bytes is fuzzed*). It refuses rather than panics all the same, every read
bounded: `inflate.rs`'s tests hand it every cut of a member and a flipped
bit at every byte of it, and members Python's zlib wrote with every kind of
block -- stored, fixed codes, Huffman alone, run-length, levels 1 and 9 --
and a header with a name, a comment, an extra field and its CRC.

**The image's build.** `tools/image-cargo.sh` refused a workspace crate's
build script until it held what one reads when it runs, which cargo tracks
by mtime alone ([windows.md](windows.md) met it first). The script leaves a
copy of every file it read in `OUT_DIR/read/<path from the workspace's
root>`, its own sources on every run, and the check holds each run a build
names to the build context file by file: a run cargo kept from other bytes
fails naming the file, a script leaving no copy is refused
(`deploy/test/image_cargo.py`; with the comparison taken out, the stale run
built and passed).

**Counted as sent.** `site/build.py` counted the first load as `gzip -9`
would make it, "as a proxy in front would send it"; it now counts what the
server sends: it compiles `build.rs` with the pinned `rustc` and runs it as
cargo does, into a folder of its own (some 2 s), and adds up the page's and
its files' embedded bytes. Without a `rustc` the figure is reported
unverified, as a brotli figure is without `brotli`. The size report counts
a pull request's base by it too (`studio_sent(repo)`,
[benchmarks.md](benchmarks.md#a-pull-requests-bytes)), and by the head's
script, not the base's: the script runs in a folder laid out as a
repository, its own sources the head's -- it reads them again as it runs,
and a base from before it has none -- and the files it lists copies of the
tree counted, so nothing is written into that tree. The list is read from
`FILES` and held to what the script then embeds. A file of it that a base
lacks -- one the pull request adds -- is stood in for by an empty file in
that folder and left out of what is added up: 12 of the 25 are on no first
load, and a base refused for any of them left the row without a base in
every pull request adding a file to the studio. A tree whose page names a
file the list does not hold, or one the tree lacks where the list reads
it, is refused by the tree and the file before anything is compiled; so is
the head's own tree lacking any file of its list.

**Rejected.** Compressing each answer on its way out: 1.8 ms of a request's
deflate a first load, and the tag rule above. The gzip files committed to
the repository: a binary diff and a regeneration through cargo at every
edit of the studio, which is plain files with no build step. Compressing in
a `const` (no heap, and an interpreter some thousand times slower than the
build script) or a proc-macro (a crate of its own, whose reads the image's
check does not follow). Brotli: no compressor of ours, and every client
takes gzip.

**The sizes.** Built as CI's build job builds a release's binaries --
x86_64-unknown-linux-musl, `cargo build --release` of each package alone,
in an ubuntu:24.04 container with rustup's 1.100.0 and apt's musl-tools,
which gave main's `fennec-server` the 8 735 568 bytes CI's job measured to
the byte -- `fennec-server` went from 8 735 568 to 8 510 288 bytes
(-225 280, -2.6%) and `fennec-shard` from 7 434 128 to 7 221 136
(-212 992, -2.9%; no CI job builds it for musl). The files went from
389 377 bytes embedded to 139 301 (-250 076); the rest is what was added:
the inflater some 11.4 KB of code (`Table::new` 1 050 bytes, `symbols`
3 144, and the `OnceLock`'s first fill, into which the member's header,
the blocks and the trailer are inlined, 7 159), the table's paths and
tags, and the segments' alignment, which moves these binaries in 4 KB
steps.

## MCP

**An agent's MCP tool is a statement, held to the token as `/query` is**
(`fennec_http::mcp`, `fennec-server --mcp`, `fennec mcp`). One `answer`
serves the stateless 2026-07-28 revision -- its version and the client's
capabilities in every request's `_meta`, `server/discover`, no session --
and the handshake revisions 2025-11-25, 2025-06-18 and 2025-03-26 (an
`initialize`), without a session either: the official TypeScript client
of October 2026 opens in the old era unless told. Streamable HTTP is
`POST /_mcp`, its underscore keeping it out of a collection's way as
`/_metrics`'s does (a tenant's `/t/<t>/_mcp`, which a router forwards as any
tenant path; GET and DELETE 405, a batch refused, an answer one JSON
object, never a stream), with the 2026-07-28 headers held to the body
(`-32020`); stdio is `fennec mcp --file` (`serve_lines`) and `--url`
(`bridge`, the token from `FENNEC_TOKEN`, never argv). The tools are
`schema`, `search` (`match`, its `fuzzy` and `prefix` too, `near` or
`fuse`, a snippet in `**bold**`),
`query`, `get`; `write` with `--mcp-write` (put, insert, set and del:
never a schema change, a compact or a `call`, by any token); a
`call_<name>` tool for each named statement the token may call, one that
writes under `--mcp-write`, typed by its signature and its answer, called
as `call <name> $1` through `/query`'s path with its answer held to the
bounds where that path answers it -- a write's in a block put back past
them before it lands (`mcp::bounded_call`, `mcp::land`;
[named-statements.md](named-statements.md#what-is-built)); `remember`, `recall`
and `forget` with `--mcp-memory`, whose collection `remember` makes at the
first memory (`memory_schema`: `expires timestamp @ttl(1ms)` for a
memory's own expiry, the vector field added at the first vector). A
filter a model writes is parsed alone, `get <c> where <raw>`, and refused
unless the `Select` is the bare one with a filter (its `PartialEq`), its
condition put into a statement built here, never its text; names are
checked against FennecQL's rule, values are parameters. A read past
`--mcp-max-rows` is asked for one row more and refused (413), one past
`--mcp-max-bytes` refused, never cut: a model told nothing of the cut
takes half an answer for the whole. Refusals are the tool's result with
`isError` and `/query`'s status, which a model corrects from; an unknown
tool or a malformed call is JSON-RPC's error. The origin is asked before
the token, and a server with no token answers only a `Host` naming
localhost or an address, which a rebound DNS name cannot -- the check
every route of such a server makes now ([below](#open-servers)), MCP's
own asking the origin of a server with a token too. A served
session reads pinned and writes through `handle_query` (read-only mode,
quotas, the ceiling, the fsync); a local one (`Run::local`) runs under the
lock -- a function pointer, not a flag, since a flag kept `/query`'s path
in the shell: `fennec mcp` added 243 KB to `fennec` with it (`maintain_with`
alone 24 KB) and 130 KB without, `fennec-server` 97 KB, `fennec-shard` and
the browser module not a byte. `<file>.lock` (`fennec_abi::lock`, moved
from fennec-ffi) is taken by `fennec mcp --file`, `fennec-server --file`, the
native library and the shell alike, so any two refuse each other
([engine.md](engine.md#single-writer)). Calls are held to
`--mcp-calls-per-sec` by a scoped token's issuer and subject or the
caller's address, in the database it calls (`mcp::admitted_at`), counted in
`fennec_mcp_tool_calls_total` once a process serves MCP, and a write
tool's call is an `mcp` line of the audit log. Keyed by `sub` alone, one
subject shared a bucket across every tenant of a node and with another
issuer's user of its name (the G14 review); the database is its address in
the process, so a tenant closed and another opened in its place shares no
spent bucket for more than the second a bucket holds. The map keeps 4 096
callers and, full, lets go first every bucket full again -- one a new
caller would get, so forgetting it forgives nothing -- then the one called
longest ago (`room_for_one`), a scan of the map as a caller new to a full
one comes, where it was cleared whole and a client calling as that many
subjects forgave its own spent bucket with the rest. `mcp/mod.rs`'s
`a_callers_rate_is_its_own_in_each_database_and_a_full_map_forgives_no_one`
holds both, its clock given. A row by id costs
3.8 us through the `query` tool against `/query`'s 1.2 in process, 21.9
against 17.7 us p50 over HTTP, a search 1-2% more (`make mcp-bench`);
a server without `--mcp` pays a comparison a request, and `make
requests-bench` in eight runs in turns against main moved inside its
own spread (a row by id 0.027 against 0.028 ms p50).
`integrations/mcp` holds it to `@modelcontextprotocol/client` in both
eras over both transports, with every configuration `mcp.html` gives
(`make mcp-test`).

**What a tool's schemas say, and what an answer is held to.** A client
checks a `call_` tool's answer by its `outputSchema` and fails the whole
call past it -- the TypeScript client throws `-32602`, Python's session a
`RuntimeError` -- so the model gets nothing for an answer the server wrote:
the schema admits every answer (`type_schema`, `Way::Out`). A list's
elements are `null` too at every depth whatever the list's `required`,
since the engine holds `["a", null]` in a required `[text]`
(`Value::coerce_as`); a timestamp is text with no `format`, since a year
past 9999 is written in five digits, which `date-time` refuses; a nullable
point is typed. The refusal (`Outcome::result_into`) is admitted beside the
answer, its members optional and `"anyOf":[{"required":["rows"]},
{"required":["error","status"]}]` in place of `required`: the revision's
"MUST conform" makes no exception for `isError`, though both official
clients check a success alone. Rejected: no `structuredContent` on a
refusal, which drops what `mcp.html` promises and the clients read, and
`rows: []` beside it, which reads as an empty answer. An argument's schema
may be narrower than the call's reading -- no client checks one -- but says
what it reads: a timestamp as ISO 8601 text or epoch milliseconds, both of
which `Value::coerce` takes. `integrations/mcp` checks every `call_` result,
success and refusal, with the client's own AJV, formats asserted.

**A vector, a first memory, a flag.** A component is made the `f32` the
field holds and refused naming its element where that is no number --
`1e300` made an infinity, which `remember`'s insert wrote into its text as
`null` and `/query` refused as one, after the vector field was added. An
int is never past it. `remember` decides from the schema as it stands
after each make, which another call's may have changed since it looked:
two first memories with vectors, the second's `alter` refused as the
field's duplicate (409), go on in the field of the same dimension, one of
another refused naming it; a `create ... if not exists` another's memory
made first without the field is followed by the `alter`. A flag of another
type than `bool` is refused, never read as `false`.

**A tenant's write told to come back.** On a tenant node a request runs
read-only while its tenant is frozen or its lease lapsed, a write refused
there turned into a 503 (`handle_admitted`) -- by the transport's status,
which for `/_mcp` is a 200 whatever its tools answer: the model was told
the server was in read-only mode, and an agent gave up for the seconds a
move or a failover takes. A tool's write is answered as `/query`'s is
(`tools::come_back`), inside its result: a 403 is the 503 that says to call
again in a second, where nothing of the request landed. A server whose
home is a bucket runs a write read-only past its lease or its archive's
lag bound as well (`handle_home`), and its tool's 403 is the 503 in the
home's words (`Home::writes`). Not a write the server's mode or its
client's mark ran read-only: a marked write's 403 says to send it without
`Fennec-Read`, as `/query`'s does, never told to come back, where the
router would send it to the same replica again: written first to turn
every tenant's 403 into the 503, a marked write on a read replica's copy
looped on it. The tenant is handed down from the route (`handle_for`,
`Ctx::tenant`): one argument more on `handle`'s path, rather than a
thread-local set and cleared on every tenant request. A write whose
lease lapses while it runs is refused by the engine's fence, and the
transport's answer is asked of the lease after (`answered_under_lease`,
`answered_at_home`), which reads the request as a write and says its
outcome is unknown, the tool's 503 never shown: safe, nothing landed. The
audit's `mcp` line names the tenant, as a schema change's does; no line
names a caller beyond its address and request id. Its fields are an array
on the stack sliced to two or three (`counted`): built as a `Vec`, an
allocation and its free a call, an audited write tool cost 1% more on a
tenant node (#966's independent check); the array gives it back, 1 548 ±
727 instructions of 157 500 a call there and 903 ± 625 of 146 600 on a
file's server, twelve re-signed identities each of main, main again and
the change. Every other request moved inside two standard errors (-0.17%
to +0.58%, a `GET` of a row, a `/query` read and write, a `get` tool and an
unaudited `write`), where main against itself moved up to +0.39%.

**No key.** `/_mcp` refuses a request carrying `Idempotency-Key` before
anything runs (400, `-32600`): a tool's write goes through `/query`'s path
with no header and keeps none, and the router and the entry Worker send a
POST carrying one again past a cut connection (`replayable`), which would
make a cut `remember`, `write` or writing `call_` twice. Forwarding the
header was rejected: a host sends the headers of its configuration on every
call, so every later write would be a 422 or the first one's replay. The
JSON-RPC id is no key either: a retry of 2026-07-28's multi-round trip
takes a new one. Refused now, a key is a 1.x growth -- a `_meta` member
`com.fennecdb/idempotencyKey` on `tools/call`, if asked for.

**A message is one shape, and a handshake names its client.** A message
naming a `method` beside a `result` or an `error` is refused (400,
`-32600`, `read`): JSON-RPC 2.0 and MCP's base protocol make a request and
a response two shapes, and one carrying both was run as the request, where
a proxy or an auditor sorting messages by `result` takes it for an answer.
An `initialize` names its `protocolVersion`, a string, the client's
`capabilities`, an object, and its `clientInfo`, an object whose `name` and
`version` are strings, or is refused (`-32602`), as the 2025-11-25
lifecycle requires them: a missing version was read as none and given the
newest revision, so a broken client had a handshake where its error was
owed. A version well formed and not served keeps the newest's answer, the
lifecycle's own rule. Both narrow what `/_mcp` takes and were made before
1.0 ([compatibility.md](compatibility.md#what-10-refuses-that-v020-took));
every official client sends the three members, `integrations/mcp`'s among
them.

**The bridge holds its server to bounds, in bytes and in time.** `fennec
mcp --url` reads what answers at its URL through `http::answer`, the reader
the bucket's client has and `bucket_answer` fuzzes: a head within 16 KiB
and 100 fields; a body by its length or its chunks and at most
`LINE_MOST`'s 64 MiB -- the endpoint's body ceiling, which a message in has
as a line -- refused by its length before a byte of it is read; chunks'
extensions and trailers read to their end within the head's bound; a `204`
or a `304` ending at its head. Its own reader grew a body as it came with
no ceiling, read one with no length to the connection's close -- a `204`
kept alive was waited on for ever -- left a chunked answer's trailers
unread, ignored the CRLF after a chunk and took a line of the head whole
before counting it (the outside reviews' 55, 56, 188.3 and 189.1-189.4).
A body with neither a length nor chunks is refused, not read to the close:
fennec-server frames every answer, and one read to its close could be as
long as its sender liked and a cut one pass for whole. An informational
answer before it -- a front's `103`, a `100` sent unasked -- is read past
within the head's bounds, as RFC 9110 §15.2 has a client read one whether
it asked or not, and as the shared reader now reads one for the bucket
too: refused, a call that had run was answered as one that may not have,
and dropped. A `101` is refused: the bridge asks for no upgrade. Every read and write on its connection waits `bridge::IDLE`, 60
s, between two bytes -- the official TypeScript client's own default for a
request, so a host waiting as long as it does by default has given up on
the call by then: with no timeout a server gone after it took a request,
its host down and no reset sent, held the bridge and every message behind
it until the host was started again (56; 188.4 the write, which a server
reading nothing held as long). Between two bytes, not over the answer: a
large one read slowly is read. A flag for it was rejected, a flag more for
a bound no one has asked to move. A message it read no answer to -- the
answer refused, the server silent, the connection cut -- is answered as
its error (`-32603`) naming why, the connection let go and the message
never sent again, saying the call may have run (`Failed::Unanswered`);
only a connection never made says it could not reach the server. An
answer is relayed as JSON-RPC 2.0's when its `jsonrpc` is `"2.0"`, where a
`jsonrpc` member of any value was, and as one line, each CR and LF a space
(`one_line`): stdio has a message a line, and in a text that parsed each is
whitespace between tokens, since the reader refuses one raw in a string.
Writing the value out again was rejected, since a number past an `i64`
reads back as a float; matching the answer's id too, since the server's
refusal of a message it could not read carries none (189.5). The bounds
cost `fennec`'s code 5.9 KB on aarch64 macOS (`http::answer`'s reader made
for the bridge's connection, the bucket's being another type), the
stripped file 32 bytes; fennec-server's code 512 bytes for the message and
`initialize` checks, its file not a byte.

**A line is read no further than its bound.** stdio's 64 MiB was counted
once the whole line had been read, so a line with no newline grew as long
as its sender wrote (55's notes, 188.2, 191.1). Both stdio readers,
`serve_lines` and the bridge, read through `line_within`: it stops at 64
MiB, knows a line past them by a byte after them still unread -- read into
the line, that byte doubled the buffer to 128 MiB for a message refused --,
answers the line as one past the bound -- the server's `-32600`, the
bridge's `-32603`, neither knowing the id it held -- and reads its rest a
buffer at a time to its `\n`, keeping none of it, so the next line is
served. `message_peak`'s
`a_stdio_line_past_its_bound_holds_no_more_than_its_bound` holds it: a
line of 192 MiB with no `\n`, read off a source holding none of it, held
100 671 488 bytes at the most on its reading thread, 1.5 times the bound
-- the buffer's growth to 64 MiB counted with the half it moves from --
where a byte read past the bound held 201 334 784, three times it. The
bridge's own test of a line past it
(`a_line_past_its_bound_is_not_sent_and_the_next_is`) has its server read
only the line after it.

**A token in the clear is said.** Over `http://` to a host that is not
this machine -- `localhost` or a loopback address -- the bridge says once on
stderr that its token crosses the network unencrypted
(`Upstream::plain_past_loopback`), as the bucket says its plain endpoint
(188.1). Refusing it, as the bucket refuses a session token over plain
HTTP, was rejected: no other bearer client here refuses one, and a TLS
front on a private network is the user's to know of.

## Open servers

**A server that asks for no token answers only under this machine's name,
and a page only of its own origin or `--http-cors`'s** (`cors::foreign`,
`open_refusal` in `serve_connection`, fennec-shard's `connection` and
`forwarded_headers`; added after the move, under *Access*). Open is no
`--http-token` and no JSON Web Tokens: `fennec-server --file x.fennec` as
the Quickstart starts it, and a tenant node given `--admin-token` alone,
whose tenants' data answers anyone. Such a server ran whatever reached it
with every right, and two kinds of page reached it from a browser. A page
on any site sends `fetch("http://127.0.0.1:8080/query", {method: "POST",
mode: "no-cors", body: '{"query":"drop collection users"}'})`: a simple
request, `text/plain`, no preflight. Its answer is opaque to the page, its
write runs; CORS only added headers to an answer a handler had already
made, and `/query` parsed any body whatever its type. And a page whose DNS
name its owner rebinds to 127.0.0.1 after it loaded is on the server's
origin as the browser sees it: it reads every answer, and a same-origin
`GET` carries no `Origin` at all, so the `Host` it sends -- its own name --
is the one thing that tells it apart. MCP's endpoint had the check alone,
for its binding asks it of every connection.

So every request of an open server is asked, in the connection's loop
before a route is chosen, a tenant looked up, a body parsed or a lock
taken: a `Host` that is neither `localhost` (a subdomain of it, the
trailing dot, any case) nor an IP literal (bracketed, an IPv6 one, with
nothing after its bracket but a port: `[::1]evil.example` names no
address) is refused, and so is an `Origin` that is neither the one
`--http-cors` names (`*` names every one) nor the server's own -- its
authority the `Host`, its scheme `https` where the listener speaks TLS and
`http` where it does not, for `http://localhost`, port 80's page, is
another origin than an HTTPS listener's on 443 reached as `localhost`,
whose `Host` names the same authority -- `null` among them. Both
are one 403 naming the check, with the CORS headers so that an allowed
page reaching the server by another name reads why; the words are MCP's,
which tell what to do: reach it as localhost or by its address, or give it
`--http-token`. A request with no `Origin` -- curl, every SDK, another
server, Node's `fetch` -- is no page's and passes on a local `Host`, and
one with no `Host` (HTTP/1.0) is no browser's. An address cannot be
rebound, and a name under `localhost` is this machine's in every browser,
which answers it without asking DNS (RFC 6761); a server reached by any
other name -- a container's service name, a tunnel's, a LAN name -- takes
a token. The `Host` part holds under `--insecure` too: the Quickstart's
`docker run ... --insecure` publishes the port to this machine, which a
rebound page reaches as well as any.

Two answers come first, for they read nothing: `/_health`, a constant,
which an orchestrator's probe asks by whatever name it holds, and a
preflight `--http-cors` lets in, the headers every answer carries. Every
other path waits for the check, the static ones too -- the studio's files
and the OpenAPI document hold no data, but leaving them out would make the
rule a list of paths to keep, and they are asked from this machine or
under a token anyway. `/_admin/`, `/_replication` and a hook's event carry
a credential of their own, and are held to it all the same: a router, a
replica or a webhook's sender reaching an open server by a name of its
own reaches its data so too, so the rule is the whole server's -- a token
there. A `--metrics` listener answers its scrape to the admin token too,
so one given `--admin-token` is not open; on the main listener the admin
token opens `/_admin/` alone and changes nothing.

A server with a token asks neither. A page sends no `Authorization` to
another origin without a preflight, which CORS refuses but for
`--http-cors`'s origin, and a rebound page does not hold the token: no
check of either kind stops anything there that the token does not, and a
server reached as `db.example.com` behind a TLS terminator is the usual
way to reach one. MCP keeps asking the origin of every server, as before
-- its scheme too now, so a page calling `/_mcp` on its own origin through
a TLS terminator in front of a plain listener names that origin with
`--http-cors`. A server with a token pays one comparison a request; an
open one 29 ns for an SDK's request with no `Origin` and 54 with its own
(best of five runs of twenty million, release, the headers an SDK sends,
load under 2 on 8 cores), against a `/query` row by id's 17.7 us p50 over
HTTP: 0.2-0.3%. That is one pass over the headers (`looked`), each name
told by its length before its letters, `Host`, `Origin` and
`X-Forwarded-Host` found in it: asked by name in turn, the three were 46
ns, where `Host` and `Origin` alone had been 32. `local_host` compares the
`.localhost` suffix in place; lowering a copy, as MCP's did, was 10 ns of
it. The browser module holds none of it: the check is fennec-http's.

The router is held the same where it asks no `--token`: its `/_shard/`
names every node's admin token, runs a query across every tenant and
deletes them, all of it answered to anyone on loopback before. It is asked
on every request before it is routed: its own routes by its own
`--http-cors`, a forward's `Host` always, and a forward's `Origin` by the
rule its page is told -- the router's `--http-cors` where it has one, else
the node's, which the node asks itself and its answer carries through (a
page calling a tenant through such a router by the nodes' CORS alone, as
`router.rs`'s preflight test does, kept working). With a token it asks a
page nothing, as a server with one does, and a forward's node judges it:
the router sends the node an `Origin` unless it answers for it
([router.md](router.md#cors)), the node's own address as `Host`, which a
proxy in front of a node may route by, and the `Host` its client reached
it by as `X-Forwarded-Host`.

That last closed what the first version of this rule left open: a router
with a token in front of nodes with none answered a rebound page's `GET`
through it -- a tenant's rows, its streams, `/_changes` -- the node seeing
the router's name for it, never the page's, and the router asking a page
nothing (a write was refused already, its `Origin` going on to the node).
Sending the client's `Host` as the node's `Host` would have closed it and
broken a node behind a proxy routing by name; the router sends it beside
it instead, and an open node asks `X-Forwarded-Host` as it asks `Host`,
every one of its values and every name in each one's list. The header
needs no mark to be believed, the router's or another's: it can only add a
refusal. A request naming this machine in both passes as it did with
`Host` alone; one carrying a name of another refuses itself, whoever sent
it -- a client sending it straight to an open node gains nothing it would
not have had without it. What would lift a refusal is a forward that
named this machine for a page that reached the router by another name,
and the router never sends one: it drops whatever the client sent under
the name and puts its own in place (`forwarded_headers`), so a rebound
page, which being same-origin may send any header, cannot name
`localhost` there. A router relaying to another region's router sends the
name its client used, and that router keeps it only on a request bearing
the mark of the `--token` they share (`audit::request`, the relay's
`relayed`), any other replaced as a client's is. The gap is never closed
at the router by reading a client's headers -- "no `Authorization`, so ask
the `Host`" -- for a rebound page sets whichever it likes.

That still left the network itself in (the G14 review, finding 1): a
router with `--token` listening past loopback in front of an open node --
`make node`'s recipe on the router's machine, or a node in a private
network given `--insecure` to bind there -- forwarded `GET /t/acme/notes`
with no `Authorization` and `Host: localhost` from any peer: the router
asks a forward no token, the node took the client's own `localhost` for
this machine's name, and every tenant answered, writes included, though
no one had said `--insecure` for that. The host check holds off a page,
never a peer, which names any host it likes. So the party that knows its
listener decides, and the node holds the line where a router does not.
A router whose listener is not loopback alone and that was not started
`--insecure` forwards nothing to a node that asks no data token
(fennec-shard's `Router::open_node`): 403 naming the node and the fix,
counted (`fennec_router_open_node_refusals_total`) and said in its log once
a node. It learns it from the node's `GET /_admin/stats`, which says
`no_token` now, and of a node from before, which says nothing there, from
its `GET /_whoami` asked with no token: v0.2.0 answers `"kind":"open"`
where it asks none and its 401 where it asks one (`Router::word_of`). It
asks as the node is added, and of a node it has not asked since it
started -- one its directory held, one a standby's directory brought -- at
the first request to it, before that request goes, one ask a node at a
time (`ask_now`), a request meeting it answered 503 with `Retry-After: 1`
as the ask goes on, never waiting for it: each waiting on a lock the ask
held, every request to the node queued behind a call bounded by
`--upstream-timeout` alone, against fennec-shard's rule that no lock is held across a
call to a node (the review of the fixes' second and third rounds); a node
that said so is asked again by a refused request
once its word is 10 s old, so one given a token since is reached with no
router started again. Not known is not forwarded to: a node that does not
say -- its stats refusing the admin token recorded for it, or not
answering -- is answered 503 naming it, `Retry-After: 1`, said in the log
once as it stops saying, and asked again by the first request a second
later; one that said it asks none and then
says nothing stays refused. Not known meant forwarded in the first shape
(the review of the G14 fixes, finding C): the first request went on while
a thread asked, a node whose ask failed went back to not known, and a node
saying nothing of `no_token` was taken for one asking a token -- so a
v0.2.0 node asking none behind a new router, the routers upgraded first,
and a node running `--insecure` itself whose stats failed after its admin
token changed, answered whoever reached the router. A read replica's copy
on a node not known to ask a token is passed by, the marked read going
home, and its node asked on a thread beside it (`open_copy`). And
the router says what it listens on under its mark: one bound on loopback
alone marks a request no other router relayed and the global entry named
no client of with `audit::router_mark_local`, an HMAC of the node's admin
token over other words, which a mark seen on the wire cannot be turned
into; every other forward carries the mark it always did. An open node
answers a marked request only under that second mark or its own
`--insecure` (`open_refusal`, `audit::routed_past_loopback`), so a router
from before, or a new one past loopback, reaches it no further than the
operator said: `--insecure` on the router lets the router forward, and on
the node lets the node answer, each operator's word for its own
listener. The local recipe -- `make shard` and `make node` on 127.0.0.1 --
works as it did with no flag: the router is loopback alone, its marks say
so. A relayed request, and one the global entry sent, came from past this
machine whatever the router listens on, and goes with the first mark. Not
closed: a router on loopback behind a proxy or a tunnel on its machine
(nginx, `cloudflared`) is reached by the network through it, as an open
server behind one is (above); its nodes take a token there, as the docs
say. The class is judged of the address each listener is bound on
(`serve_on`), `0.0.0.0` and `[::]` past loopback, and before a router
serves it is past loopback. A node from before does not ask a
mark's class: behind a new router listening past loopback it is held by
the router, by its `/_whoami`; behind one on loopback it answers as it
did. A router from before sends the first mark alone, so a new node asking
no token refuses what it forwards, from loopback too, unless the node runs
`--insecure`: routers upgrade before nodes ([compatibility.md](compatibility.md#upgrade-order)). The class costs
nothing on a node with a token -- `open_refusal` returns before it -- and
on an open node two thread-local loads; the router, one load where it is
loopback alone or `--insecure`, two where it guards, and a node's second
mark compared only where the first is not the one sent.
`tests/cors.rs`'s `a_router_past_loopback_reaches_no_node_that_takes_no_token`
holds the four cases, the operator of neither, the node, the router and
both saying `--insecure`, on a router bound on `0.0.0.0` and reached on
127.0.0.1; the recipe's `a_token_router_tells_an_open_node_the_name_its_client_reached_it_by`
stays as it was. Against a node the test scripts (`scripted`): a node from
before asking none refused, one asking a token forwarded, each asked its
stats and then its `/_whoami`
(`a_router_past_loopback_asks_a_node_from_before_whether_it_is_open`); a
node not asked is asked before the first request goes, refused where it
asks none, 503 where its stats refuse the admin token, and one asking a
token asked once (`a_router_past_loopback_forwards_to_no_node_it_could_not_ask`);
an open node's word held inside its 10 s, asked again past it -- the period
set to nothing -- and kept where the node then says nothing
(`a_router_past_loopback_asks_an_open_node_again_once_its_word_is_old`);
a marked read passing a copy on a node not asked, and then one asking
none, for home (`a_marked_read_goes_to_no_copy_on_a_node_past_loopback_could_not_tell_is_closed`);
and a request meeting a node's ask out, its stats' answer held by the
node, answered 503 with `Retry-After` while the first waits, the node
asked once (`a_request_meeting_a_nodes_ask_out_waits_for_none`; before,
it waited out the held ask).
Each waits for the scripted node's requests, not a time. Before, the first
two were answered 200 by the scripted node, and the marked read by the
copy; the third needs the period this made a setting
(`Config::open_asked_again`).

`X-Forwarded-Host` rather than RFC 7239's `Forwarded: host=`, the
standard's own: one value where `Forwarded` is a list of hops, each a list
of quoted pairs, parsed on every request of an open server; and it is the
one a proxy in front of a node sends of its own -- Caddy and Traefik by
default, nginx where its configuration says `proxy_set_header
X-Forwarded-Host $host` -- so the rule meets theirs too: an open server
behind such a proxy is reached by the proxy's public name, and refuses it
as it would refuse it as its `Host`. A proxy that rewrites the `Host` and
sends no such header, nginx's default, hides the page's name from the
server: an open server behind it answers a rebound page through it, so a
server reached past this machine, behind a proxy or not, takes a token,
as the docs say -- a node too wherever its router's clients reach the
router by a name other than this machine's (the kit gives every node one,
`deploy/env/node.env`). A forward costs one compare a header more, the
`Host` looked up and one push, into a list now made once at its full
length, room for the router's mark beside it: an SDK's request's headers
are sorted in 73 ns where they took 97, the list collected having grown
as it filled (best of five runs of ten million, release, load 2 on 8
cores).

The harnesses met it where they reached an open server by a name: the
language tests' containers reached the Quickstart's server as
`host.docker.internal`, and reach it by the address Docker's
`host-gateway` stands for now; every crate's raw requests wrote a
placeholder `Host` (`t`, `x`, `bench`), `localhost` now. No test page in a
browser calls an open server from another origin: the studio's, the
examples' and the integrations' servers have tokens, and Node's `fetch`
sends no `Origin`.

## Idempotency keys

**An `Idempotency-Key` makes a write once** (`idempotent.rs`). A `put`
with no id makes a row each time, so a retry after a timeout wrote it
twice. A keyed REST write, `/query` or `/batch` runs as a block under the
write lock, and its answer is kept in the same block as a row of
`_idempotency` -- the key its caller's for a scoped token, and the
request's hash beside it -- so the write and its key land together, a
second request with the key waits for the lock and is handed the answer
(`Idempotent-Replayed`), the key with another request is 422, a failed
write keeps none, and a `compact`, which cannot be put back, takes none.
Kept for `--idempotency-ttl` (a day): `at` is `@ttl`, so a key past its
time is out of every read and the sweeper deletes it; the change stream
leaves them out.
The 422 says what a request is, its method, path and body to the byte, and
that a retry with a new time in its body is another, which is what differs
in practice: "a key is for one" left that to be found out.
A write without a key is rendered after the lock as before; with one, 16
200 single puts a second over HTTP against 18 300 -- with its statements
parsed each time and the collection made if missing every time, 14 600.

A `/query` or a `/batch` refused as it is read -- a text that does not parse, a
list that is not its text's -- is asked first for the answer its key kept
(`refused_unread`). The write's first try may have met an older release, which
read the body and landed it: the answer lost on the way and the server upgraded
in between, the client's own retry was told 400 of a write that was made, and an
app that takes 400 for "not written" writes it again under another key. The answer
is given of the very request alone, the caller, the method, the path and the body
those the key is kept for; a key of another request gives the refusal, not the
422, since nothing of this one ran. A refusal alone asks it, under a read lock, and
one that came with no key asks nothing.

A request has one key: a write with two `Idempotency-Key` fields is 400
(`two Idempotency-Key fields`), as one with two `Authorization`s is. The
first was kept and the second passed over, so where a proxy put its own
before the client's, the client's retry, which came without the proxy's or
under another, made the write twice.

**A key is stamped, judged and swept by its database's clock**
(`idempotent::now_ms`, `sweep::pass_held`). `keep` stamps a key's `at`,
and `answered` judges its age, by `Database::now_ms` -- the time
`set_clock` gave the database where it gave one, the system's otherwise --
which is the clock the `@ttl` read that finds the key cuts its rows by. Both read `SystemTime` before,
while that read went by the database's. A release sets no served
database's clock, so there the two are one and nothing a release does
changes. But a database whose clock is moved alone stamped a key by one
clock and looked for it by the other: `test-clock`'s, which `make chaos`
jumps by up to 30 days ahead or back (`Tenants::set_clocks`), and a
simulation's. Ahead, a key was past its time for the look its resend
made: the write ran again, and an insert on a `@unique` key was refused
409, its client told a write the server held was refused (the simulation
spike's F1, in 185 of its 200 seeds; the drill sends no key and never met
it). And a key's age was the system's: a key whose database's clock moved
on past its time was still replayed. The spike's first patch stamped and
judged by `fennec_core::time::now_ms`, which mended its own build, whose
seam is that function, but not `test-clock`'s, whose shift is each
database's `set_clock`: a resend two days ahead was still 409.
`tests/idempotency.rs`'s `a_key_is_stamped_and_judged_by_its_databases_clock`
sends a keyed insert into a `@unique` key two days ahead, and two days
behind, and sends it again: replayed both times, where the system's stamp
answered the resend two days ahead 409; `a_key_lapses_by_its_databases_clock`
holds a key two days behind to that clock's day: moved on a day and a
minute, the key is a new request, where the system's stamp replayed it. And
the sweeper deletes a key by that clock too: `sweep::pass_held` reads
`Database::now_ms` under the read lock its `expired` look takes. It read
the system's, as `test_clock.rs` said of it, so on a database set behind
the system's it deleted rows its reads still answered -- every `@ttl` row
so, and, once keys were stamped by the database's clock, a key as early
as the shift, at its next pass for a day or more: a resend after that ran
again, 409 on a `@unique` key (#843's review). The test above runs a pass
before each resend; sweep.rs's `a_pass_judges_a_row_by_its_databases_clock`
holds a plain `@ttl` row to it: two days behind, a row a read answers
stays, and two days ahead, one a read leaves out goes. Under `test-clock`
every `@ttl` row is now swept as its reads leave it out; a release sets no
served database's clock, and its sweep reads the system's as before. Each
read is the system's clock behind one branch on the database's `clock`:
a release `fennec-server` (aarch64 macOS, `size -m`) grows 56 bytes of
unwind tables for the key's stamp (`__eh_frame` +48, `__unwind_info` +8),
its `__text` kept at 5 272 852 bytes, and with the sweep's read besides,
its `__text` is 64 bytes smaller and `__gcc_except_tab` 4 larger: 4 bytes
fewer in all, the file the same 7 240 592. CI's size job read the key's
stamp on the x86_64 musl server at +64 bytes of `.text` (`.eh_frame` +24,
`.eh_frame_hdr` +8), the stripped file the same size. `make instr-compare`
read a keyed write at +10.7 instructions of 65 781 and a write without a
key at +0.4 of 21 334, both inside two standard errors (8 identities a
build, 7 rounds, load about 2); the sweep runs on a thread of its own once
a minute, on no request's path.

**A key is its caller's** (`Scope::authority`). It was the subject's,
`sub` alone (the G14 review): another issuer's user of the same `sub` --
two identity providers taken, each with its `vera` -- or the same
subject's token of another team or role was replayed an answer kept for
the first, its `returning` rows those of a team the second token cannot
read. A caller is now everything of its token that decides what it may
do: its issuer and subject, the claims naming its tenants and its roles
(`--jwt-tenant-claim`, `--jwt-role-claim`), and every claim a rule reads,
each value as JSON, an absent one told from a `null`, under SHA-256; the
server's own token is one caller, as before. Two tokens of one caller name one key, and a token of
another issuer or other rights another, which runs the write as a key
seen for the first time does. The names are worked out once a policy
(`authority_claims`, in the `Lines` every scope shares), and the digest
only where a key is sent, once a token: kept with the claims of a token
the server keeps verified (`access::Verified`), so a token's keyed writes
after its first pay a load for it. Made at each keyed write, it cost a
scoped keyed `set` 9 700 instructions of 94 000 (the review of the G14
fixes, measured; `make replay-bench MODE=scoped-keyed`). A write without
a key asks nothing new, and the statement cache, a row's tag and the
token cache read nothing of it -- none hashes a token on a request's
path. `tests/idempotency.rs`'s
`a_key_is_replayed_only_to_a_caller_of_the_same_authority` holds another
team, another issuer and a role, each of them run and never replayed.

**A key's caller is 16 bytes of the digest, and the key is bytes**
(`idempotent::key`, `access::AUTHORITY_LEN`). `key bytes @hash` holds a
first byte saying whose a key is -- `0xff` the server's token, `0xfe` a
scoped caller, whose 16 bytes of the SHA-256 follow -- and then the key as
the header gave it. Neither byte begins a text, so the server's keys and a
caller's never meet, a caller's being of one width, and the hash index's
UTF-8 test of a bytes key (`codec::key_bytes_tag`) fails at its first
byte, some 40 instructions a lookup. 128 bits: two callers name one with a chance of 2^-128 a
pair, 2^-65 that any two of a server's 2^32 callers do; a token whose
claims were ground to name a given caller's needs 2^128 SHA-256s, and the
claims are its issuer's to sign. The first form kept the caller as the
digest's 32 hex digits where the subject had been, a `text` key: with
`replays`' 5-letter `sub` and keys `k-<n>`, the `_idempotency` row of a
scoped keyed `set` passed the 64 bytes `Store::encode_doc` begins a record
in (a realloc to 128 and a copy) and every copy of the key -- the key's
own, the lookup's, the hash index's, the `put`'s and the document's --
went to a larger block: +2 532 instructions a request against the base
(SipHash +174, `malloc` +1 233, `memcpy` and the system +568 in one
traced call). In 17 bytes the row stays under 64 for that bench's keys,
and the lookup is handed the key's value as `Key` holds it rather than a
copy, one allocation a keyed write fewer, the server token's too; a
subject of an identity provider's length (30 characters) took more than
17 bytes in the base already. A collection whose `key` is not `bytes` --
any server's from before -- is made again at the first keyed write, as
one from before the expiry is, so a key sent before the upgrade, the
server token's among them, runs again if it is sent again after it
within its day.

What the 17 bytes still cost -- 11 more than `bench` and its separator,
hashed three times, tested for UTF-8 three times, and the key's copies
and encodings in 32-byte blocks where the base's fit in 16 -- a scoped
keyed `set` read +1 200 instructions a request against the base
(`replays`, 8 identities a build, 7 runs each). The keyed write pays it
back: `keep`'s `del` of the row a key had, for a key sent again after
its time, ran at every keyed write, and a `del` finding nothing is a
statement the engine runs whole -- its filter copied and bound to the
parameter, the collection found by name, the bucket looked up, the copy
dropped: in one traced call of a scoped keyed `set`, 5 515 instructions
of its own code, 7 386 of the allocator's and 884 of the system's. It
runs now only where the look under the same write
lock found a row (`Key::absent`, set by `answered`; every path asks
`replay` under the lock it then keeps the key in, and a key whose look
found none is written over by no one before `keep`); and the expiry's
text is written only to make or move the collection, a `format!` a
write before. A look under an expiry the write then moves is not
believed: a server started again with a longer `--idempotency-ttl`
brings back, as its first keyed write moves the expiry (`ensure`, `alter
field at @ttl`), the rows past the old one the sweeper has not reached
-- its first pass comes a minute after the start -- which that write's
look, made before the move, did not see; with the `del` skipped, a key
brought back so was two live rows, the older answering its retries with
its own answer, or a 422 for the write that landed (the review of the
fixes' second and third rounds). `ensure` says whether it moved the
expiry, and the `del` runs on that write. `tests/idempotency.rs`'s
`a_key_a_longer_ttl_brings_back_is_written_over` opens the file again
two minutes on (the database's clock) under an hour's keys: one row for
the key, the retry handed the new answer; with the `del` skipped, 422.
Against train-d, the mean of each build's 8 identities:

| instructions a request | train-d | 32 hex digits | 16 bytes | and no `del` |
|---|---|---|---|---|
| `keyed` (the server's token) | 80 411.9 | -24.9 | -116.6 | -14 846.3 |
| `scoped` (no key) | 35 656.2 | -21.5 | -21.7 | -84.3 |
| `scoped-keyed`, `sub` `bench` | 93 925.8 | +2 472.7 | +1 200.4 | -13 939.7 |
| `scoped-keyed`, a 30-character `sub` | 96 634.5 | +37.9 | -1 407.0 | -16 389.0 |

Two standard errors are 84 to 199 instructions in every row; `scoped`
sends no key, and every figure of its row is inside them. Counted again
with the `del` on the write that moves the expiry (the same way, under a
load of 2.5): `keyed` 65 670.6 against 46ae74f3's 65 612.6 (+58.0, two
standard errors 147) and train-d's 80 365.4, and `scoped-keyed` 79 985.8
against 79 992.7 (-6.9, 125) and 93 908.5: the table holds, the `del`
running on the one write a restart's longer expiry moves.

**A replay answers only once the first try's record is as durable, and as
sent, as its answer was to be** (`idempotent::replay`,
`Database::durability`). The block lands under the write lock and its
fsync (`--sync always`), and on a primary its wait for the streams
(`Feed::wait_sent`), run after the lock -- but the key's row is read from
the moment the block lands. So a second request with the key -- a
client's retry, or the router's replay of a cut connection, which
`replayable` sends again because it is keyed -- arriving between the two
was answered the kept success at once: a power loss before the fsync, or
a failover to a standby the block had not been sent, took the write back
from a client that held it as made and would never send it again. Found
reviewing the F4 design; every path that finds a key had it -- a REST
write, `/query` and `/_call/<name>` of a writing statement (`keyed_query`),
`/batch`, and a call kept by a writing statement since made to read,
answered under the read lock (`read_call`); a tenant's routes are these
same paths, and MCP's tools send no key, its endpoint refusing one
([MCP](#mcp)). Now each, finding a kept answer
under `--sync always`, asks the database for its durability under the
lock it holds -- the read lock does, as `save_graphs` does: `flush`'s
first half on `&self`, clearing nothing -- and runs it once the lock is
let go, as a write's answer does (`await_durable`). It covers everything
appended, the key's block among it: an fsync that covered it already
makes it run none (the group commit), and one under way it waits out at
the disk, held by that fsync; on a primary the `Tee` then waits for every
stream keeping up to send it, `SENT_WAIT` at most, a lagging one not
waited for. A failed fsync is its answer -- the first try's 500 -- and an
error the sink gives as the durability is asked, which the engine on
`&self` cannot note, goes to `Database::fail` once the lock is let go
(`storage_failed`), as a durability's does: the writes stop, and the
fsync is never tried again. Under `--sync <ms>` a first try's answer
waits for no fsync, and a replay for none; the 422 of a key sent with
another request says nothing of the write and waits for nothing.

After a storage error a replay is the refusal every write meets, a 500,
under either `--sync`, asked before anything else
(`Database::refuse_if_failed`): the row is still in memory, and was handed
out as a success before, but the write it answers may be among what the
disk lost -- a failed fsync, or under `--sync <ms>` a failed write of the
buffer it went out in -- and whether it is, no one here knows; under
`--sync <ms>` a replay was answered the kept success until the review of
this change. That 500 says the
outcome is unknown, as a first try's failed fsync says it and as a
tenant's write answered after its lease lapsed says it in words
(`answered_under_lease`, `"outcome": "unknown"`): neither made nor
refused, the write is there once the file opens again or it is not, and
the client reads it back then rather than take it as made.

A replay is the answer of a write, whichever path finds its key, and on a
tenant it is asked of the lease as that write's answer is
(`answered_under_lease`): a key a writing call kept, found once its
statement was made to read by the read path (`read_call`), sets
`metrics::wrote` as the write paths do before their replays, so a lapsed
node answers it `outcome: unknown` rather than the kept 200 -- which it
had handed back as a read's, run read-only under the lapse, where the
tenant may have been failed over without the write (`tenants.md`,
*Scaling out by tenant*). A write's refusal waits as its success does
too, the 409 of an id another write holds among them (`durability.md`,
*Storage errors*); the 422 of a key sent with another request still waits
for nothing.

A key an earlier process landed is in the file and may not be on the
disk, that process having crashed before its fsync: a file sink's
durability fsyncs what it inherited once, though it covers nothing
appended, with the file's own fsync and no sync log (`durability.md`,
*Storage errors*).

The other design was a position: the engine keeping the change through
which the file is durable (`durable_through`, moved after each fsync, a
condvar beside it) and the `_idempotency` row the change of its block, a
replay waiting for the one to pass the other. It needs a field in every
kept row and a wait on another request's progress -- a first try whose
thread died between its land and its durability leaves no one to move the
position, and the replay waits out its bound. Running a durability of its
own needs neither: the sink's `synced` and the feed's sent marks are the
positions already, and the replay waits on nothing but the disk and the
streams. It may fsync writes landed after the key's; a replay is rare and
the fsync is shared.

`tests/server.rs` holds every path to it on a disk whose fsync the test
holds (`SlowDisk`): the replay's durability begins and waits, never its
answer, until the first try's fsync is let go
(`a_replay_is_answered_once_its_first_tries_fsync_is_done`), and where the
fsync fails the replay and every send after it are 500, the replay's
durability failing as the disk's failure sticks, with no fsync of its own
(`a_replay_of_a_write_whose_fsync_failed_is_no_success`); after
`Database::fail` a replay is 500 under either `--sync`
(`a_replay_after_a_storage_error_is_no_success_under_either_sync`); and a
key a process killed in its durability, before the fsync, left in the file
-- the test binary run again as that process -- is replayed by a server
opening the file only once the file's durability ran
(`a_key_a_killed_process_landed_is_replayed_once_on_disk`), which fsyncs
what it left (fs.rs's
`a_servers_first_durability_fsyncs_what_a_killed_process_left`, from
`open_serving`, no sync log begun). lib.rs's
`a_replay_waits_for_the_streams_as_its_first_try` holds a replay to a
stream connected after the first answer, short of the block: it waits its
`SENT_WAIT` (`waited_out`), and once the stream lags no longer; and
`a_tenants_replay_waits_for_the_nodes_stream_as_its_first_try` a tenant
node's to the node's stream of every tenant: not waited for while it is
held up on another tenant (`Sender::held`), waited for once it keeps up
short of the block. Each fails with its path's wait taken out.

A write without a key and a keyed first try run no new code in
fennec-http. Each durability of theirs runs `Disk::sync` with one more
argument: where its bytes are covered, a test of it (and of `inherited`
where it is asked); where it fsyncs, a store clearing the flag. A write
under `--sync <ms>` runs no `Disk::sync` on its path at all.
Counted in process around the loop alone (`make replay-bench`'s example
reads `proc_pid_rusage` before and after it; nine runs a side in turns,
20 000 requests each, loads below 1.5, `MallocNanoZone=0`), a write
without a key (`put`, `--sync <ms>`) is 22 238 instructions and 4 409
cycles a request on main, 22 157 and 4 416 here -- each side's runs
spread over 177 to 249 instructions a request, the pairs' differences
from -172 to +88, their median -78. A keyed first try is 85 036 against
84 980 (the median pair -12). A replay of a key already on disk under
`--sync always` is 44 264 against 45 196, +852 instructions and +199
cycles a request (+1.9%), 2 696 -> 2 756 ns: asking the sink for its
durability -- a boxed closure, two `Arc`s, the sink's and the disk's
mutexes, the trace's span -- to find it covered. The whole process's
count, which the first run of the timing read +227 instructions a write
without a key, moves by up to 6 million over 20 000 requests from one run
of a build to the next: the process's start, its setup and its end.

## Audit

**Refusals and schema changes are logged; a refusal waits**
(`fennec_http::audit`, `--audit`, `--auth-delay`). A JSON line an event: an
HTTP 401, a token-less server's 403 for where a request came from, a
statement whose shape starts with
`create`/`drop`/`alter`/`compact` -- found where `statements::record` shapes
every statement, so no literal reaches the log -- and a
`/_admin/` or `/_shard/` request that changes something. Who is a
thread-local set as the connection starts, a connection being a thread. A
refusal waits 100 ms, doubled for each more from its address within a
minute, 5 s at most, and only a token verified clears the count
(`audit::verified`): called where a token is compared or a JWT's signature
checked and found good -- `authenticate`'s server token and JWT,
`admin::handle`, `metrics::allowed`, `Replication::authorized`, a tenant's
replication token in `route_tenant`, the router's `refused` -- and nowhere
else, asking the table only when an address has one (`FAILING`): the
hooks cost a request 5.4 ns in process, 5.7 with a token verified, where
reading the answer -- `Authorization` looked for among the headers -- took
5.8 and 8.6. It was inferred from the answer, any status
but 401 to a request carrying `Authorization`, and most answers verify
nothing: an unknown path's 404 on a node or the router, `/_studio/`, an
open `/_metrics` or `/_shard/`, `POST /_whoami`'s 405, a body past
`max_body` refused 413 (from its head: [a body's ceiling](#a-bodys-ceiling)),
a `--metrics` listener's 404, `/_admin/` off, a preflight the router
forwarded, and every answer of a server that asks for no token but holds a
replication or an admin one (`Who::Full` there verifies nothing) -- a
client guessing tokens sent `GET /nosuch` between its guesses and never
waited past the first 100 ms. A good token answered 400, 403, 404, 409 or
412 was verified all the same, and clears. Behind the router the node
verifies and the router keeps the count, so `verified` under the router's
mark sets a thread-local instead, which the answer's head carries as
`Fennec-Verified: 1` (`audit::push_verified`, in `Response::write` and a
subscription's and a replication stream's heads), taken as it is written
and reset as each request is read, so the request before on a pooled
connection says nothing of the next; the router drops it from what it
sends on and clears its client's count on it alone. Against main in
three ABBA rounds (`make requests-bench` with and without a token, `make
shard-bench`'s latency, a node and the router asked with a data token and
a JWT; one side of twelve left out, the machine's load past 6 from other
builds), every median stayed inside the runs' spread. `tests/audit.rs` (fennec-http) and `tests/refusals.rs`
(fennec-shard) send a guessed token to each of those answers and hold the
count where it was, a good token to the others and see it cleared, and
fail with the inference put back.

An `admin` line is the route's that answered the request, never the
target's text (`audit::admin_route`). Each router chooses a route from
the path's decoded segments, empty ones skipped, and the arm that takes
`/_admin/` -- `route_tenant`'s, and an image's import, answered before
it -- and the router's two `/_shard/` arms mark the request as they take
it, a bit of the flags (`BOUND`) that `audit::http` reads and lets go
of as it writes the line. Only a server under a router's mark starts each
request's flags again (`audit::begin`); on a node with no
`--admin-token`, whose `/_admin/` still marks the 404 it answers,
`audit::http` letting go is all that keeps the mark from the next request
on the connection, so every arm that marks reaches it. The audit read
`/_admin/` or `/_shard/` at the start of the target as sent: with the
admin token, `DELETE //_admin/tenants/<t>`, `/%5Fadmin/...`,
`/_admin%2Ftenants%2F<t>` and the router's `//_shard/...` and
`/%5Fshard/...` ran and wrote no line (outside review 17, 182 and 181).
It also told the read a router's query across tenants sends each node by
a path ending `/query`, whatever its method, so `PUT` and `DELETE
/_admin/tenants/query` -- a tenant may be named `query` -- and a hook
named `query` wrote none. That read now takes the mark back in its own
arm, `POST` in its pattern (`audit::admin_read`). Splitting `req.path`
again in the audit was turned down: `route_tenant` rewrites it, so
`/t/<t>/_admin/x` would have been an admin line. Decoding the target was
turned down too: it costs an allocation for each audited write. The line's
`path` is still the target as sent, as every line's is. A request refused
before a route is chosen writes no admin line, since no route answered
it: `open_refusal`'s 403 and a router's without `--token`. Before, a path
alone wrote one there, and a file's server wrote one for `PUT /_admin/x`,
a path it has no route for. Such a refusal is its `refused` line instead
(`audit::refused_foreign`), whatever its path, as the rule asks of a
refusal: judged by the route alone, a page of another origin or a
rebound name writing at `/_admin/` or `/_shard/` left no line anywhere,
where the text's look had written an admin one (the review of #959). The
line names the 403's words as its `reason` and carries `http_status`,
which tells it from a token's 401. It does not wait and is not in
`fennec_refused_total`: the wait slows guesses, and a name or an origin
is no secret to guess; the count is of tokens refused. A 401 is its
`refused` line, as before. A node's stream
of every tenant is chosen by its first segment the same way (review 17,
184): `starts_with("/_replication")` sent `/_replicationX` to it, and
`//_replication/tenants` to `route_tenant`'s 404. The first segment is
made with no `Vec` (`Request::first_segment`): asked of `segments()`, it
allocated on every request whose path starts with an underscore, past
`own_path`'s look, and cost a node's `/_admin/` request 700 to 1000
instructions, 1.8 to 2.5% (callgrind, the review of #959), a router's
per-tenant read of a query across tenants among them.
`tests/logs.rs`'s `an_admin_line_is_the_routes_whatever_its_path_spells`
(fennec-server) sends each spelling, the reads that stay unwritten, a
tenant's path naming `_admin`, a streamed import and both replication
paths, and holds the lines to the routes. `tests/admin_lines.rs`
(fennec-shard) does the same for the router's. Each fails with its mark
taken out, with the read's mark kept, or with the text's look put back.
`a_request_refused_before_any_route_is_a_refused_line` (fennec-server)
sends a node asking no token for its tenants two `/_admin/` writes, a
tenant's query and a streamed import from another origin, and
`a_routers_refusal_before_any_route_is_a_refused_line` (fennec-shard) a
token-less router two `/_shard/` writes; each holds the `refused` lines
to the requests and finds no `admin` line among them, and fails with
`refused_foreign` writing nothing.
`an_admin_mark_is_its_requests_alone` sends a node with no
`--admin-token` an `/_admin/` request and then a tenant's on the same
connection, and fails with `audit::http` letting go of `HOOKED` alone.
A data request pays nothing measurable for it. `audit::http` now reads
the flags once, where it read them once or twice, and its four compares
of the path are gone. A tenant's path still passes the stream's look at
one byte. On macOS, `make instr-compare EXAMPLE=served
MODES=file,node,put,pipelined` against main (8 identities a build, 7
rounds, the load under 2.8) read a request through a served connection at
+0.14% on a file's server, -0.31% on a node, -0.11% for a node's `PUT`
and -0.22% pipelined, each inside 2 SE. Those modes send no `/_admin/`
request, and it was that request the `Vec` of `segments()` cost
(above). With `first_segment`, a node's `/_admin/` request measured
against main on macOS -- 9 re-signed identities a build, 16 requests a
write on one connection, the median of 7 rounds of 2000 each, the load
at 3.0 at most, beside a control of main's own code under identities of
its own -- read `POST /_admin/tenants/<t>/query` at +91 +/- 338
instructions (1 SE, +0.12%; the control -190 +/- 275), `GET
/_admin/tenants` at -1 094 +/- 1 342 (the control +1 243 +/- 2 252) and a
tenant's get at +302 +/- 251 (the control +450 +/- 221): each inside
what the same code read.

The count is an address's, and a kind's (`audit::Kind`): a good token
clears the count of refusals of its own kind alone. It was every count of
the address, so a client holding any good token -- a JWT an app hands every
user among them -- cleared its own count between guesses at another (the
G14 review, finding 3): one request with its own JWT after each guess at
the server's or the admin's token, and every guess waited the first 100
ms, never the doubling to 5 s. Two kinds: a token the server holds -- its
own, the admin's, a replication or a scrape's, the router's -- and a JSON
Web Token. A JWT verified starts the JWTs' count again
(`audit::verified_jwt`), any other the tokens' (`verified`). A refusal is a
token's where its value could have been one: `admin::refused`, the
replication tokens', a scrape's (`metrics::allowed`), and `authenticate`'s
where the server holds a token and the value is not shaped as a JWT --
two dots -- unless the token is so shaped too; any other of
`authenticate`'s is a JWT's, a missing token's among them, which guesses
nothing (`refused_as`, read as the 401 is counted). A value with two dots
equals no token without two, so a guess shaped to be counted as a JWT's
can never be the server's token, and a JWT an app refreshes still clears
its user's expiry the way it did. Behind a router the node says which:
`Fennec-Verified: jwt` for a JWT verified, `1` for a token as before, and
on a 401 refused as a JWT's `Fennec-Refused: jwt`, both read and dropped
by the router (`answer_out`, the second off a 401 alone, one comparison a
header there); a router counting every node's 401 as a token's would have
left a JWT app's users behind one address -- a NAT, an office -- waiting
longer at each expiry within a minute, their good tokens clearing nothing
of it. A router from before takes `jwt` for `1`, and passes
`Fennec-Refused` on. The success path asks the table as before -- only
while a count is held -- and a refusal counts one key: `would_wait`, which
tests read, the longest of an address's counts. `tests/audit.rs`'s
`a_good_jwt_clears_no_count_of_guesses_at_a_servers_token` interleaves
guesses at the data and the admin token with the guesser's own good JWT and
holds the doubled waits, and a JWT-only server's refused JWT cleared by a
good one.
An IPv6 address is counted by its /64 (`audit::counted_ip`, the hooks'
count's key too): a /64 is the least a network is given -- the prefix
SLAAC hands a link's hosts their addresses from, what a provider gives a
customer, or more -- and every one of its 2^64 addresses is theirs to send
from, so counted by the whole address a client guessing tokens started
each new one at the first 100 ms. Hosts sharing a /64 share its count, as those behind a NAT
share an IPv4 address's, and a token verified from any of them clears it.
The table keeps 10 000 counts (`audit::ADDRESSES`) and, full, lets the one
refused longest ago go as a new address comes (`Table::count`): it was
cleared whole there, and a client sending from that many addresses forgave
every count with it, its own guessing address's among them. The order is a
queue of each refusal's key and time, a place passed over where its time is
no longer its count's and those passed over let go once they are more than
half as many as the counts (`Table::kept`) -- three places looked at a
refusal on the whole, where a scan for the oldest was a pass over 10 000
counts for each new address, under the lock every verified token takes
while any count is held; the one refusal that sweeps looks at them all, its
tail measured in [access.md](access.md#short-tokens). Its buffer holds 16 384 places of 48 bytes at
most, 768 KiB beside a full table's 10 000 counts of 56 bytes in 16 384
buckets (some 900 KiB, as before); swept at twice the counts it reached
32 768. A new address is not made to
wait the longest instead, as one past the hooks' full table is
([named-statements.md](named-statements.md#verifying-an-event)): an app's
clients whose tokens expired together are each a 401 of their own, and each
would wait 5 s before it learned to refresh. The success path is as it was:
a verified token asks the table only while a count is held, and then masks
its address before the lock. `ipv6_refusals_count_by_their_64` (through a
server on `[::1]` too, where the machine has IPv6) and
`a_full_failure_table_keeps_its_counts` in `tests/audit.rs`, and
`audit.rs`'s `a_full_table_lets_its_oldest_count_go`, fail without it; past
loopback a token is 32 bytes besides ([access.md](access.md#short-tokens)),
so the wait is no longer all that stands between a guess and a short one.
Behind `fennec-shard` every request came from the router's address -- four
forged tokens made a fifth client's expired one wait 1.6 s, and any good
token cleared the attacker's count -- so the router waits out a refusal
itself, by its client's address (`forward` calls `audit::http`), and a node
waits none for a request bearing `Fennec-Router: <address> <mark>`, the mark
16 bytes of an HMAC of its admin token (`audit::router_mark`,
`Config::router_mark`), the address the log's `peer` (the router `via`):
the router drops the header from what a client sends, and a node believes
it from no one else. At the router the count is one across every node.
The mark is a value fixed for each node, sent on every forwarded request,
and in the clear over an `http://` hop: whoever reads that hop holds it,
and with it a request to the node skips the node's wait after a refused
token and names any address as its client in the node's audit lines --
and, of a router on loopback alone, its second mark lets an open node
answer it. It opens no `/_admin/` and no `/_shard/`. So the hop between a
router and its nodes is `https://` wherever the network between them is
not trusted, which is the node's URL's to say ([Dialing HTTPS](#dialing-https));
binding the mark to each request, as the entry's is bound to its address
and time, was weighed against an HMAC a request at the node and left for
a hop that needs no TLS (the G14 review, a known finding).
Behind the global entry the router's peer is Cloudflare's address, so with
`--entry-token` it counts, clears, logs and names onwards the address the
entry's `Fennec-Client` names (`audit::entry`, `NAMED`; under *One URL
reaches every region*). As two headers and the whole HMAC it added 2.5 us to the 22 a request
through the router took; as one, with the forwarded headers borrowed
rather than cloned and written without `format!` (`Pool::send`), 0.85 us
on average over four turns against main, inside its spread of 21.2-23.0. A browser's preflight is
answered 204 before any token is asked, where `--http-cors` lets its origin
in (`cors_allows`): authenticated first, it was 401 and a page on another
origin could send nothing.
Reads and writes are no events, but for an MCP write tool's call (`mcp`)
and a quota's refusal (`quota`), above, and a scoped writer's write a
statement bound to it refused: for want of a `wake` grant (`unwoken`), or
by its guard or a bound (`bound`), each naming the binding the writer is
not told ([named-statements.md](named-statements.md#what-f2-has-built));
a bound statement's `schema` line names the collection and events it binds
(`bound_collection`, `bound_events`). A test that opens the log is a
`[[test]]`
of its own: the log and the counts are the process's.

## Request ids

**Every request has an id, in its answer and in every line it wrote**
(`fennec_http::request_id`). Taken from `X-Request-Id` when it is printable
ASCII of at most 128 bytes, made otherwise -- 16 hex characters,
SplitMix64's finalizer over a key read from the system once a process, the
thread's number and its count of requests, so no system call a request --
and set as a thread-local where the request is read, as the audit log's
peer is: `Response::write`, a subscription's and a replication stream's
head send it, `audit::line` writes it as `request_id`, and `log!` ends a
line with `request_id=<id>` while one is set. The slow statements are JSON
lines on stderr through `audit::line` (`event` `slow`, `duration_ms`,
`kind`, `tenant`, `statement`), so one parser reads both logs, and every
line has a `level`; an admin event's status is `http_status`, since
Datadog takes a `status` for the level. `--slow-ms 0` logs every statement,
as PostgreSQL's `log_min_duration_statement = 0`. The router takes the
client's id or makes one, drops the client's header, and `Pool::send` sends
the thread's id with every request to a node, which takes it as its own;
the router's answer carries its own id in place of the node's. An id costs 15 ns
to make and 12 to keep a client's; in `make requests-bench`, eight
runs in ABBA turns a minute apart, one client's p50 stayed 0.016-0.022 ms
for a row by id either way, and eight clients' medians moved -12% to +6%
by case with no sign shared -- the runs' own spread, the machine busy with
other builds. `fennec_refused_total` (and the router's
`fennec_router_refused_total`) count the 401s the audit log names.
`monitoring/datadog/` holds the Agent's `conf.yaml` (OpenMetrics check,
`namespace: fennecdb`, `raw_metric_prefix: fennec_`), `pipeline.json` and
`dashboard.json`: `fennec-shard`'s `tests/datadog.rs` scrapes a primary, its
replica, a tenant node and a router in process and fails on a metric the
check keeps or the dashboard asks for that none of them sends, and
`fennec-server`'s `tests/logs.rs` on an attribute the pipeline or the
dashboard reads that no real line has.

## Traces

**A request is a trace, sent over OTLP** (`fennec_http::trace`,
`--otlp-endpoint`, `--otlp-header`, `--trace-sample`, the standard `OTEL_*`
variables). A W3C `traceparent` is continued -- a sampled parent followed
whatever the ratio (`parentbased`), `tracestate` passed on unchanged -- and
a trace with none starts at the ratio, its id's low 56 bits against it
(`TraceIdRatioBased`, so a router and its nodes keep the same traces). The
trace is a thread-local, as the request id is: `begin` where a request is
read past the health check, the scrape, the preflight and the studio's
files (most of the requests and none of the time), `end` once the answer is
written, `discard` before a subscription or a replication stream takes the
connection over (its spans would be held for as long as it lasts), a trace
64 spans at most. The spans are the waits: the server span (`http.route` a
template, `db.query.text` the statement's shape from `statements::record`,
never a value -- a REST target's query string holds words the shape keeps,
so it has its route alone -- `fennec.request_id`, `fennec.tenant`),
`lock.wait` in `held::read`/`write`, `execute`, `durability` in
`await_durable` holding the `Tee`'s `fsync` and `replication.wait_sent`,
`fennec.wait_for_write` for `Fennec-After`, and the router's `forward`, a
client span whose id `Pool::send` sends the node as its `traceparent` --
the client's dropped from the forwarded headers while the router traces,
passed through as they came while it does not. Every start and end is a
read of the wall clock (`now_unix`), as OpenTelemetry's Go, Rust and
Python SDKs take theirs: a request's children were timed by the monotonic
clock from an anchor of both, two reads that land past 100 us apart about
once in 45 000 and up to 83 ms beside load, so two requests of one process
-- a router's `forward` and the node's span under it -- were each off by
their own; a step of the clock shows inside a span, macOS reads it in
microseconds, and a read costs what the monotonic one did. A server span
ends once its answer is written, so a node's outlasts the router's
`forward` by its write: `fennec-shard`'s test held the whole span inside the
forward and failed 22 runs of 203 in three cores beside six busy loops,
the node ending 82 us to 1.3 ms after; it holds the start and every span
the node ended before writing, none of 300 failing. A finished trace goes
into a queue (`OTEL_BSP_MAX_QUEUE_SIZE`, 2 048 spans) under a mutex held for a
push, the exporter taking it whole in one swap; full, the spans are dropped
and counted (`fennec_trace_spans_dropped_total{reason}`), so a request never
waits on the collector, and a thread posts it every second or at 512 spans
as OTLP/HTTP JSON written with `json::escape_into` and a client of a page,
the connection kept alive, a post bounded by `OTEL_EXPORTER_OTLP_TIMEOUT`.
An `https://` endpoint is dialed over TLS (`dial::tls_of`) and a `grpc`
protocol is refused at the start: the endpoint may as well be a collector on
loopback -- the OpenTelemetry Collector, the Datadog Agent's OTLP receiver --
forwarding over TLS. Off, each hook is one relaxed load: in `make requests-bench`,
six runs in turns against main, one client's p50 stayed 0.022, 0.034, 0.059
and 0.022 ms (main 0.022, 0.033, 0.059, 0.021) and eight clients' medians
inside the runs' spread; on at 100% to a sink on loopback 0.022, 0.034,
0.060 and 0.024, eight clients 2 to 9% fewer requests a second, the
exporter's JSON a core of the eight. `fennec-server` grew 49.7 KB,
`fennec-shard` 82.7 KB (aarch64-apple-darwin), and the browser module not by
a byte: nothing below `fennec-http` changed. `fennec-server`'s
`tests/tracing.rs` holds the spans an in-process receiver (`tests/otlp.rs`)
is sent to OTLP's JSON, their parents and attributes, a ratio of 0 to
nothing but a sampled parent's trace, and a collector that hangs or is down
to costing no request its time; `fennec-shard`'s, a `[[test]]` of its own
since tracing is the process's, a trace through the router into the node.

A scheduled statement's run is no request, and a trace of its own on the
scheduler's thread: `begin_run` to `end_run`, its root span `schedule
<name>` ([named-statements.md](named-statements.md#scheduled-statements-f3),
slice 5), its outcome `fennec.outcome`, failed with its status and its
`else` reason, or a 500 where whether it landed is unknown -- a lapsed
lease's landing, a failed fsync -- as a client's write is answered. Both
kinds share one start (`start`: the id, the sampling, the reset) and one
finish (`finish`, the root's last attributes a closure): the run's copies
of them were a kilobyte of the server.

A webhook event is its request's trace
([named-statements.md](named-statements.md#webhook-consumers-f4), slice 5):
its span names the hook (`fennec.hook`) and what the event came to
(`fennec.outcome`, the metrics' outcomes), and each statement the event ran
is a child, `hook <name>`, timed by the engine as a binding's runs are
(`Database::take_runs`' `taking`) -- the same writer as a binding's spans
(`trace::ran_spans`), so the two kinds are one code, the refusing one failed
with its status and its `else` reason. Never the event's key or a value of
its body. `http.route` templates the hook's name as it does a call's,
`/_hooks/{name}` whatever word the name is.

## Metrics

**`/_metrics` counts at the edge, a shard per thread.** A statement is timed
around `handle`, from arrival to answer, so
the lock wait and the `--sync always` fsync are in it; whether it wrote is a
thread-local set where the write lock is taken (`metrics::wrote`), since a
connection is a thread running one statement at a time. The counters are
sixteen 128-byte-aligned shards handed to threads in turn: eight threads
counting into one set cost 720 ns a statement, 6.7 ns with the shards. The
path has an underscore because a collection may be called `metrics`.
`--metrics <addr>` is a listener for it alone that never attaches a watcher
-- a second one would take the HTTP endpoint's subscription wake-ups -- and a
tenant node publishes counts of its tenants, never a tenant's collection
names. The router counts its own the same way (`fennec-shard/src/metrics.rs`,
over `fennec_http::metrics::Timings`): requests by route and status class, a
forwarded one's time at its node, the nodes it could not reach and its moves,
never a tenant in a label, nor a statement's name -- a tenant's named
statement called by its path (`/t/<tenant>/_call/<name>`) is the route
`call`, the rest of a tenant's `tenant` ([named-statements.md](named-statements.md#what-is-built),
slice 4) -- 13.3 ns a request with eight threads counting,
beside the 17 µs the router adds. A subscription is timed to its head, and a
standby's replication stream only counted: both last as long as their
client. The node and the router alike count a request before its answer is
written, so a client holding its answer finds it in the next scrape: the
router counted after the write, and `entry.test.js` read eu's router a
relayed request short and then one over (CI) -- 8 runs of 10 with the
router's thread held 5 to 10 ms past the write, none once it counts first
(`fennec_shard::metrics::counted`). The router times a request once its
answer is written, as before: count, clock and histogram all moved ahead of
the write took its added p50 up 0.1 us, the count alone nothing measurable.

The scheduler's four families (`fennec_scheduled_*`,
[named-statements.md](named-statements.md#scheduled-statements-f3), slice 5)
are the exception to a shard a thread: one thread a process counts them --
a file's scheduler or a node's -- so they are one set of atomics, nothing
contending for them. They are written only once a look was made
(`schedule::LOOKED`), so a server that never held a schedule scrapes the
bytes it did before them.

The client timeouts (`fennec_client_timeouts_total`, the router's
`fennec_router_client_timeouts_total`, [Slow clients](#slow-clients)) are
in the shards too, counted on the connection's thread where its bound ran
out, before a 408 is written. Each is a connection's once, so one set of
atomics would have done, as the failed handshakes' is one; a shard costs
no more and asks no exception.

A tenant's open streams (`fennec_tenants_streams`,
`fennec_tenants_streams_max`) are read at the scrape where each tenant
counts them for its quota report -- its quota's count of subscriptions and
waits for changes where a quota of streams is set, its hub's subscriptions
where none is (`Tenant::streams`) -- so a request pays nothing for them.
Rookery's design meant to count a room's streams from `/_metrics` and found
nothing there by tenant (its gap 23): a label naming the tenant would be a
series for each of thousands of tenants, and the name the admin API's to
tell, so the node gauges them together and at the most one tenant holds --
what a quota of streams is measured against, as `fennec_copies_behind` is
the most any copy trails -- and a tenant's own are its report's
`usage.streams`, which the router relays (`/_shard/tenants/<t>/quota`). The
router counts none of its own: a tenant's streams reach its node through
whichever router a client dialed, so a router's count would be its part of
each tenant's.

### Memory as the system counts it

`--max-memory` holds the database's footprint (`Database::memory_bytes`,
`fennec_memory_bytes`), which is not what a machine or a container counts:
an allocator's slack, a graph build's buffers and a statement's own memory
sit outside it -- a node's tenant of 1 000 rows under a `@hash` held 241
KB of its container against 160 counted (`make capacity-bench`,
sharding-reference.html#tenant-memory). An outside review of the docs
(19 December 2026) asked for limits managed by RSS instead. The footprint
stays what refuses writes: RSS does not fall as rows are deleted -- an
allocator keeps much of what is freed for its next allocation -- so a
ceiling on RSS, once met, would refuse writes that no `del` could make
room for, where the footprint falls with what a delete gives back. What
was missing was the figure to watch beside it, and `/_metrics` had none.

Every exposition's head (`metrics::head`, the router's too) now writes
three gauges, asked of the system at the scrape and never between -- a
timer would be a thread a process for a figure only a scrape reads:

- `fennec_process_resident_memory_bytes`: `/proc/self/statm`'s resident
  pages times the page size on Linux (the one line of seven numbers the
  kernel writes without walking the mappings, as `status` and `smaps` do),
  `task_info`'s `MACH_TASK_BASIC_INFO` on macOS (declared by hand, as
  `cache.rs`'s other calls of the system are), and the working set from
  `K32GetProcessMemoryInfo` on Windows, which kernel32 exports so nothing
  else is linked. Each includes the pages of the mapped file the process
  has read, the system's to take back. The name is Prometheus's process
  collector's, `process_resident_memory_bytes`, under the `fennec_` every
  family carries, as `fennec_start_time_seconds` is.
- `fennec_cgroup_memory_bytes` and `fennec_cgroup_memory_limit_bytes`: in
  a cgroup v2, `memory.current` less `memory.stat`'s `file`, and
  `memory.max`, of the group whose limit leaves the least room from the
  process's own up to the root (`cache::charge`) -- the walk
  `cache::room` makes to time a compaction (engine's "A file is compacted
  before it outgrows the page cache"), now one function both read
  (`cgroup::bound`), so the group an alert watches is the one the
  compaction's room was read from. With no limit up the tree, the
  process's own group's charge and no limit. The page cache is left out
  because the kernel reclaims it before the OOM killer runs: what is left
  is what meets the limit. cAdvisor's working set leaves out only the
  inactive file pages; the active ones are dropped too before a kill, and
  `room` already counted it this way. `file` counts tmpfs and shared
  memory too, which the kernel cannot drop without swap; a database on
  tmpfs is not what these are for. cgroup v1, which `room` still reads,
  is not read here: a host on it shows neither gauge, and one can be
  added beside the v2 walk if such hosts ask.

The cgroup's two families are declared in every scrape, on every machine,
and sampled where read: the limit only where one is set, neither outside a
cgroup v2. Written only where read, a scrape on a Mac or in CI's runner
(a cgroup v2 with no limit) would declare neither, and both the alert
rules' check (`fennec-shard/tests/datadog.rs`, every metric a rule reads
declared by a scrape) and the API dumps (every family declared with its
labels) would hold a different surface on each machine; the dumps take
these two without a sample (`api_dump::SAMPLED_WHERE_READ`), as they carry
no label. The deploy kit's `FennecMemoryNearLimit` fires on the charge past
nine tenths of the limit for five minutes, never where either is absent.

Tested: `fennec-http/tests/resident.rs`, a binary of its own, maps 128 MiB
of the system (not the allocator, which may zero a block, and on macOS kept
one freed, the gauge unmoved) and holds the gauge under a quarter of it
above where it was while unwritten, at three quarters more once a byte of
every page is written, and three quarters less once unmapped -- failing
when statm's first field (the size) is read, when the pages are not
multiplied by the page size, and on macOS when `virtual_size` or
`resident_size_max` is read; `cache::tests::the_charge_is_the_binding_group_s_less_its_page_cache`
over a tree of files, failing when the page cache is not taken off, or when
the group with the least limit, or the most room, is taken for the least
room. The sanitized tests (`make sanitize`, conventions.md#sanitizers) run
none of fennec-http's, so `cache::tests::the_resident_memory_is_what_the_system_tells_of_the_process`
reaches the calls of the system in fennec-core's own: `resident` read
between two readings of the same counter by another reader
(`/proc/self/status`'s `VmRSS`, `ps` on macOS) and holding it within half
and twice them, as the binary's other tests allocate beside it, and the
charge, where the process's group is charged, at least half its own
anonymous pages -- failing on Linux (in Docker) when the pages are not
multiplied by the page size, when statm's size is read, or when a charged
group reads as none, and on macOS when `virtual_size` is read or the count
is one short of the struct.

Cost: a scrape asks each figure once, and nothing else runs or counts --
no request or write pays anything. On macOS (arm64, release) `task_info`
took 0.65 to 0.84 µs a call, and a scrape of a fresh file's server went
from 69.7 to 72.5 µs at the median, its body from 9 555 to 10 432 bytes
(eight rounds of 2 000 scrapes over one keep-alive connection, the two
builds in turns, a Python client, the machine's load about 3 of 8 cores).
On Linux, in Docker's VM on the same Mac (aarch64), `statm` took 1.7 to
3.4 µs a call and the cgroup's walk 15 to 32 µs, most of it the kernel
writing `memory.stat` -- the same with `--memory 1g` and without. Together
about 22 µs: on Linux, where the containers these are for run, a scrape
as long as macOS's would take some 30% longer, not 4%, still paid by the
scrape alone. The
release binaries grew by their code alone: fennec-server's `__text` by
448 bytes on macOS (the file by 128), fennec-shard's by 512 (the file by
16 KiB, one step of the segment's page alignment); the browser module
holds none of it, `cache` being `std-fs`'s.

## Statement counts

**`/_stats/statements` counts by shape, a tenant's apart.** Every
statement is also counted by its text with each literal and parameter as
`$n` and a list of literals alone as one (`fennec_http::statements::shape`)
-- over HTTP by the FennecQL of `/query` and `/batch`, noted as
`api::parse_query` reads it (`statements::text`), since the strings of the
JSON would all have been one shape. A call is `call <name> $1` however it
came (`statements::call`, by `POST /_call/<name>` too), and a request held
by `Fennec-Wait` is counted as its last run, each run forgetting what the
one before noted, its rows too (`statements::clear`): its time is every
run's, its rows the answering run's alone, since a run before it wrote
nothing and was put back, a held `/batch`'s reads in it answered to no one
([named-statements.md](named-statements.md#what-is-built), slice 4). The counts are shards a thread each
behind a mutex only a reader of the whole also takes, 5 000 shapes at most,
the least called forgotten: 0.34 us for a statement of 87 bytes, against the
2.2 us its parse takes (`make statements-bench`). A shape is made only as
far as the 1 000 bytes an entry keeps of it, which is as far as two can be
told apart where they are shown: shaped whole, a `put` of 1 000 128-dim
rows spent 1.7 ms of its 12.6 there. They need what reads the data without a JWT's scope, or the admin
token -- a shape names every collection -- and a tenant node keeps each
tenant's apart (`statements::View`): its own under `/t/<tenant>/`, every
tenant's, named, to the admin alone. The shapes the server counts of its own
-- a scheduled run's `schedule <name>`, a binding's `after <name>` -- are
keyed apart from every text a client sends (`statements::own_key`, the
shape's hash taken on over `0xfe`, a byte no UTF-8 text holds): keyed by the
shape alone, a client's `schedule purge`, a parse error, added to the
runs' errors. A webhook event's statements are `hook <name>` alike, a call
each event a statement ran, its rows its last statement's and an error
where it refused the event; the request's own shape, `POST /_hooks/<hook>`,
holds their time too, as a writer's holds its bindings'.

## Parse cache

**A statement is parsed once, and an answer goes out in one write.**
`POST /query` keeps what `api::parse_query` parsed by the text's hash, 16
shards of at most 64, a shard emptied when full and a text over 1 KB,
which holds its literals, never kept; a JWT's scope is ANDed into a copy
(`Arc::unwrap_or_clone`), never into the shared one. An HTTP answer goes
out in one `writev`, its head written without `format!`: head and body
apart put the head in a packet of its own on a socket that sends at once,
and cost a second send each answer. One client asking a row by id over
10 000 x 128 went 40.4k -> 47.1k requests a second, and eight 14 to 20%
more (`make requests-bench`). The router writes the answer it forwards
the same way (`answer_out`, `http::write_parts`): its added p50 went 23.6
-> 20.6-20.8 us (`make shard-bench ARGS=latency`). Over TLS the parts go
into the session as one plaintext, so an answer under 16 KiB is one record,
and the records out in one `writev` ([TLS](#tls)). FennecQL's lexer walks a text's bytes,
reading a character whole only outside ASCII and a number where it stands,
and a list of numbers alone becomes its vector without an expression each
(`numbers_in_brackets`): a query holding a 128-dim vector parsed in 16.9 us
and takes 6.2, a row by id 1.1 and takes 0.9. Natively the lexer reads a
list of numbers alone at once, into the vector the parser would make of it
(`Tok::Vector`, `tokenize_vectors`), each number in the one pass that finds
its end (`num::clinger`, the JSON reader's), and not after `in`, whose list
keeps its integers and `f64`s: a token a number and a comma, and each
number's text read for its end, for a `_` and for its value, a `put` of
1 000 128-dim rows parsed in 5.4 ms, now 2.4, and
`a_list_read_as_a_vector_parses_as_its_tokens_did` holds 20 000 generated
texts to the token-at-a-time parse. The browser module reads such a list
into a vector too, at once, each number the general way, for its memory
rather than the time: read a token a number, a `put` of 1 000 768-dim rows
as text took it from 58 to 130 MB, which it never gives back. The text is sliced with
`get`: an index that can panic brought 2.7 KB brotli of a `char`'s
formatting back into the browser module, which is 1 KB smaller instead.
`the_byte_walk_reads_as_the_char_walk_did` holds the tokens, positions and
errors to the old lexer's over 40 000 generated texts.

## Escaped characters

**A `\u` escape is a UTF-16 unit, and a pair of them one character.**
fennec-core's JSON reader (`json::parse_string`) reads every JSON text a
server, the native library and the browser module are handed -- a `/query`
body and its parameters, a REST document, `/batch`'s lines, `/_call`'s, an
MCP tool's arguments, the router's bodies, an imported `json` or `jsonb`
cell -- and a character past the Basic Multilingual Plane escaped in one is
its UTF-16 pair (RFC 8259, section 7): `\ud83d\ude00` is U+1F600. Python's
`json.dumps` (`ensure_ascii`, on by default) and .NET's `Utf8JsonWriter`
(its default encoder, in upper case) write every such character so, PHP's
`json_encode` and `jq -a` too; JavaScript, Go, Swift, Kotlin and Dart send
it as its UTF-8 bytes. The reader decoded each `\u` alone, a half is no
character, and each became U+FFFD: every emoji the Python and .NET SDKs
sent was stored as two U+FFFD, through a parameter, a document, a batch or
a tool's arguments, and no error said so (an outside review's finding). A
high half followed by `\u` and a low one is the character they make, read
out of line (`json::surrogate`) where `char::from_u32` finds no character.
`an_escaped_surrogate_pair_is_one_character` reads every 97th character
from U+10000 to U+10FFFF escaped as its pair, lower case and upper, in a
key, a value, a document and a parameter; the Python and .NET suites send
one as a parameter and in a REST document and read it back
(`test_a_character_past_the_bmp_reads_back_as_itself`,
`ACharacterPastTheBmpReadsBackAsItself`), and both failed against the
reader before.

*A lone half is U+FFFD, not an error.* A high half with no low one after
it, a low one alone, the two in the wrong order: each reads as U+FFFD, and
what follows is read on its own, a refusal of a broken escape after it too.
Go's `encoding/json` reads one so; `serde_json` refuses it, and
JavaScript's and Python's readers keep it, which a Rust `String` cannot
hold. The reader is the one that reads what a file or another system holds
-- a PostgreSQL `json` column checks a `\u` escape for its four digits
alone and keeps the text as written, so an import and `--follow` meet a
lone half as a cell holds it -- and what a file holds is read as it is, the
root's rule for a vector's components: a broken character there is U+FFFD,
not a refused import or a stopped mirror. Refusing it on the write paths
alone was weighed and not done. A client's lone half comes from a string
cut between its halves -- JavaScript's `JSON.stringify` writes one as its
escape since ES2019, Python's `json.dumps` a `str` holding one from
`surrogateescape` -- where the text was broken before it was sent. How
strict the reader is was decided before 1.0, as the [compatibility
rule](compatibility.md) lets a surface narrow only then, and a lone half
stays U+FFFD: of what RFC 8259 leaves a reader to decide, it is the one a
standard writer makes, JavaScript's and Python's from a string their caller
holds, so a 400 for it would refuse a body an SDK wrote; and the same
function reads an imported cell, so the reader would carry a flag naming
whom it reads for. What no writer makes is refused (below).

*A string is read as RFC 8259 writes it.* A character under U+0020 written
raw inside a string, an escape other than RFC 8259's eight (`\"`, `\\`,
`\/`, `\b`, `\f`, `\n`, `\r`, `\t`) and `\u`, and a `\u` not followed by
four hex digits are refused, each a query error -- 400 over HTTP --
naming what was found and its byte, as a number past a float's range is
named (`json::unwritten`): ``unknown escape `\q` at byte 12 in a JSON
string``, ``unescaped control character `\u0009` at byte 5 in a JSON
string``, ``invalid \u escape `\u+041` at byte 7 in a JSON string: it takes
four hex digits``. A `\u` with fewer than four bytes left in the text is
that last refusal too, where it was "truncated" with no byte, and what was
found ends short of a quote, a `\` or a control character after the escape's
own `\`: `{"a":"\u12"}` names `\u12` at byte 6, not `\u12"}`. Up to
v0.2.0 the reader took all three: `\q` was `q`, a
raw tab a tab, and `\u+041` an `A`, its four digits read by
`u32::from_str_radix`, which takes a sign (found by the independent check of
the pair's decoding). RFC 8259 lets a parser take such text (section 9), but
a body one reader takes and another refuses is read two ways on its path --
a proxy, a router or a client's own check refusing what the server stored,
or the reverse -- and no writer needs it: every official client escapes
every character under U+0020 and writes no other escape. JavaScript's
`JSON.stringify` (ECMA-262's `QuoteJSONString`) in `web/` and the
JavaScript tabs, whose bodies `site/builder_tabs.py` reads back with
`JSON.parse`, which refuses a raw one; Python's `json.dumps`, which escapes
them `ensure_ascii` or not (`fennecdb/__init__.py`'s bodies); Go's
`encoding/json` and .NET's `Utf8JsonWriter`; and the writers of Swift
(`Value.swift`), Kotlin (`Json.quote`) and Dart (`quote` in `values.dart`),
which escape each by hand. Each of those five languages' docs-builder test
sends U+0000, U+0001, a tab, both line ends and U+001F and holds the body
to their escapes (`escapes: every character a literal escapes, in a
filter`). fennec-core's writer escapes them too (`escape_into`), so nothing
a server, the native library or the module writes and reads back holds
one, and a PostgreSQL `json` or `jsonb` cell holds none: its own reader
refuses all three. Between tokens the reader still steps over any Unicode
space, where RFC 8259 names four: no valid text reads two ways by it.
`a_string_is_read_as_rfc_8259_writes_one` refuses each of the three through
every entry -- a value, a key, a document, a parameter, a listed one -- at
its byte, reads each escape it takes, and every ASCII byte and characters
past ASCII at each place of a string as themselves, a control character
refused there; the json fuzz target panics on a string a text it took
holds that RFC 8259 does not write, and failed at its 14th run, a seed
holding a raw tab, against the reader before. The other
decoders in the crates read the same: fennec-bench's BEIR reader stops the
run naming the line, fennec-bucket's credentials reader refused all three
already (`container.rs`), and the rest -- fennec-abi's `skip`, fennec-shard's
`fanout::scan`, fennec-core's `named`, fennec-http's `statements` and
`openapi` -- step over a string's escapes and decode nothing, its text read
by fennec-core where it is read: the router's scanner takes a key as its
bytes only where it holds no `\` and no control character, and hands any
other to fennec-core's reader (`scan::key_text`), which refuses a raw one
as it refuses an unknown escape -- it took one before, its key then matching
no member's name.

*What the strictness costs.* The three are looked for where the reader
looked already: a control character in a run's scan, which ends at a byte
of one table of the three (`ENDS_RUN`) -- one test a byte, where the
quote's and the `\`'s were two -- and an escape in its arm, which reads a
byte where it decoded a character, and four digits through one fold
(`hex4`, the low half's too) where `from_str_radix` read them; a refusal is
out of line (`unwritten`). Measured on an M-series Mac by instructions
retired and cycles, a read of each body 100 times (a `/query` body 200 000
times) against the reader before, the setup's count taken off, five
rounds, the reader before built twice under two names as the control
(within 0.32 % of instructions and 0.5 % of cycles of itself): 1 000 documents of
raw UTF-8 and no escape, 772 KB, read in 17.91 M instructions before and
16.52 M after (-7.8 %; cycles -7.7 %); the same as `json.dumps` writes
them, every character past ASCII escaped, 952 KB, 32.67 M to 29.65 M
(-9.3 %; cycles -4.8 %); a 96-byte `/query` body 5 119 to 4 981 (-2.7 %;
cycles -2.0 %); 1 000 documents of twenty 2-byte strings and their keys,
252 KB, 34.09 M to 33.99 M (-0.3 %; cycles +0.2 %, the control's +0.4 %); a string of 200 000
escapes, a space after every four, 20.39 M to 17.23 M (-15.5 %; cycles
-18.5 %). Three other scans were measured and not kept. The control
characters' range tested beside the two compares cost a byte one more:
+7.8 % instructions and +10.8 % cycles on the first body. Eight bytes at a
time, by the bit tests the writer escapes by (`needs_escape`) and the first
byte found by its bit, read the first body in 25.7 % fewer instructions,
but a string of a few bytes, or none between two escapes, paid a word's
tests for it: 13 % more cycles on the short strings and on the escapes. A
byte at a time to the eighth and words after kept most of that, -23.8 % on
the first body, and still cost the short strings 1.35 % more instructions
and 1.6 % more cycles. No shape of a body reads slower by the table. The
browser module grew 806 bytes, 368 of them data -- the table's 256 and
the refusals' words -- 301 gzip and none brotli, within what the layout
alone moves (`make size-report`); the test build without the indexes 281
brotli, its budget measured again (`tools/size-budgets.json`). Naming a
`\u` with fewer than four bytes left at its byte -- the slice's `get` and
the fold one chain to the one refusal, the "truncated" refusal's words gone
-- moved no body's read past the control's noise, five rounds again: the
`/query` body 4 981.0 to 4 981.1 instructions, the escapes 17.237 M to
17.239 M (+0.008 %, the control +0.007 %), cycles within the control's
1.35 %; and the module is 51 bytes smaller.

*What it costs.* The pair is read where the reader found no character, in a
function of its own handed the bytes after the escape: read inline, or
handed the text and the place, the function's registers moved and every
escape of any other character -- `\n` and `\"` among them -- took two
instructions more. Measured on an M-series Mac by instructions retired, a
read of each body 100 times against the reader before (`/usr/bin/time -l`,
the setup's count taken off): 1 000 documents of raw UTF-8, 1.0 MB with
three escapes each, 21.03 M to 21.02 M instructions a read (-0.04 %, two
binaries of one source differing by about +-0.15 %); the same written as
`json.dumps` writes them, 1.3 MB, 76 `\u` escapes a document, 28 of them
the halves of 14 pairs, 38.27 M to 36.85 M (-3.6 %; cycles -3 to -6 %),
each pair one 4-byte character where it was two of 3; those with no
character past the BMP, every escape one unit, 32.70 M to 32.60 M (-0.1 %;
cycles +0.5 to 1 %); a 116-byte escaped `/query` body with two emoji,
8 246 to 8 052 (-2.3 %). A text of 200 000 escapes, a space after every
four, reads in 35.18 M instructions to 34.78 M (-1.1 %) and 0.9 % more
cycles, the loop's registers laid out anew. The browser module grew 288
bytes, 153 brotli. The json fuzz target holds every string a text
it read says to the standard library's decode of its UTF-16 units
(`char::decode_utf16`, a lone half U+FFFD), and what it read written with
every character past ASCII escaped to reading back as itself: its round
trip alone, whose writer escapes none, never met a pair, and the reader
before failed it within 32 runs.

## The path of a request

A request's path is decoded as a query value is (`http::percent_decode`):
`%XX` is a byte and `+` a space. A name holding `+` or a space, a
consumer's, goes into the path and into `?consumer=` alike and is read the
same in both; the entry Worker decodes so (`entry.js`), and a client sends a
literal `+` as `%2B`.

## What a route takes

**A route reads what it is sent, or refuses it** (400), before anything is
written: a parameter of the query string or a member of the body it does not
know, one given twice, and a value it cannot take. HTTP asks for nothing of
the kind, and up to 1.0.0-rc.1 what no route read was passed over, a filter,
a limit or a guard its caller believed was held. Each of these answered 200:
`DELETE /t?status=eq.old&limit=1` deleted every old row, and `DELETE
/t?where=owner = 1 require 1` every row of the owner; `{"query": "del ..",
"dry_run": true}` deleted, and so did `POST /query?dry_run=true`; `"params":
{"owner": 1}`, read as the one parameter, made `owner != $1` true of every
row; a `/near` whose body said `filter`, other vector databases' name for
it, showed every owner's rows; `limit=1&limit=3` answered three;
`/_changes?sinse=0` began at the last write, and its reader took every write
before it as read. 1.0 freezes what a request is taken for, so what it takes
in silence today it could never refuse again; what it refuses, a 1.x may
still come to read.

*The rule, and what it leaves.* A route that writes refuses all of it but a
`DELETE`'s body, which HTTP gives no meaning and some libraries send with
every request (`{}`, `null`): its rows are its path's or its query string's,
and without either it is refused, whatever the body says. `DELETE
/_stats/statements` passes over a query string as well, counts alone being
lost. A route that reads refuses what would drop a filter or a limit of
rows. A status read -- `/_stats/statements`, `/_digest`, `/collections`,
`/_metrics`, `/_whoami`, a node's lists -- answers whole and shows it, and
passes over a query string, as a load balancer's probe may carry one. So is
a header no route knows passed over:
proxies add theirs, and HTTP has a server ignore them. `If-Unmodified-Since`
holds nothing here and `Prefer` asks for nothing, which the reference says
beside `If-Match`. An unknown `Fennec-` header is passed over too, though
the name is ours: refused, a client from after 1.0 could not talk to a
server from before it. What a router and its nodes send each other passes
over a member it does not know for the same reason ([OpenAPI](#openapi)).

*And let in from a page* (`cors::headers`, the entry Worker's
`corsHeaders`). A page on another origin sends a header only where its
browser was told it may, by the answer to a preflight. Up to 1.0.0-rc.1 that
answer named each header a page might send, one a release
(`Idempotency-Key`, `Fennec-Read`, MCP's three), so a page could send
neither `X-Request-Id` nor `traceparent`, which the server reads and
[Monitoring](../../site/content/docs/monitoring.html) tells callers to send,
nor any a later client would: the request failed in the browser where the
same one by hand was a 200. A 1.0 server in someone's hands never learns a
name, so `Access-Control-Allow-Headers` ends in `*`, and
`Access-Control-Expose-Headers` with it: a router puts its lists in the place
of a node's, so a page behind a 1.0 router reads a later node's header by the
router's `*` alone. The wildcard does not cover `Authorization`, which stays
named, nor a page sending credentials, by which no answer here is read (none
says `Access-Control-Allow-Credentials`); the other names stay for a browser
that knows no wildcard. Whose page may ask is `--http-cors`'s alone, as it
was, and what such a page now sends any other client could send before. Six
bytes an answer under the flag, none without it. Held by
`a_page_sends_and_reads_a_header_nobody_here_knows`, fennec-shard's
`a_header_only_a_later_node_knows_is_a_pages_through_the_router` and
`entry.test.js`, which holds the Worker's lists to a router's.

*What asks for nothing is not refused.* A client that writes its defaults
out sends `"sql": null` or `""` beside a `query`, any member of a near
`null`, `"match_fuzzy": false` with no `match`, and `"params": {}`, or `[]`
to `/_call`, where its language has one empty table for a list and an object
(Lua's, R's, PHP's): each is none given (`one_text`, `given`,
`listed_params`, `call_params`), as a bare `?` is no query string. A `$1`
under empty `params` is an unbound parameter, refused, so nothing runs by
it.

*One rule, a line a route.* A route whose query string is a short list names
it: `api::parameters(req, "/_changes", &PAGE)`; one that takes none says
where its options go (`api::no_parameters`); one whose parameter is one word
reads it by `api::one_word`. `GET /<name>` tells its filters from its clauses
in the walk that reads them (`conditions`), and refuses there a clause given
twice; the filters and `where=` may come again, each an `and`. A write by a
filter takes no clause (`clause_of_a_write`): FennecQL's own `set` and `del`
pick their rows with `order` and `limit`, and REST may gain them, but the
words were dropped while the write ran. `where=` is a condition alone: what
was parsed is compared whole with a `get` of nothing else (`lone_condition`),
so a clause FennecQL gains later is refused with no line here, where each was
named before, and `require` was not. A `/query` body, and a `/batch` line,
is its text and its `params`: the members it read are counted against those
it holds (`parse_query`), a member given twice being the JSON reader's
refusal already, so nothing is walked again and the names are looked at only
to word the refusal (`one_text`). Each refusal names what was read and
what to write, a `lookup` level's filter as it was sent
(`reviews.stars=not.eq.old`), and one a request earns by its names alone
waits for no other write's fsync (`refusal_read`).

*An operator reads its field's kind* (`test`). `has` looks into a list,
`like`, `ilike` and `contains` into a text, a `json` field holding either.
Over a field of another kind each was true of no row and so, behind a
`not.`, of every one: `DELETE /t?n=not.like.1` over an `int`, or
`tags=not.in.(a)` over a list, deleted the collection. FennecQL's operator
meets no schema as it is parsed, and is asked its kinds as the statement is
about to run ([indexes.md](indexes.md#between-kinds)); here the type is in
hand as the filter is read.

*`like` is SQL's* (`text_test`). Up to 1.0.0-rc.1 `like.` was FennecQL's
`~`, contains, one word with two meanings once FennecQL had taken SQL's:
`name=like.old%25` found no row and `not.like.old%25` was every one. It is
`name like 'old%'` now, `ilike.` with it, and `contains.` is what `like.`
was, one compare a request each. It was changed rather than kept and
documented because after 1.0 neither word could move, and rather than
refused because a pattern is what the word means to whoever writes it. The
pattern goes in a URL, which FennecQL's `escape` has no room in, so a `\`
makes the `%`, `_`, `*` or `\` after it itself, PostgREST's escape and
PostgreSQL's; before anything else it is refused, those two reading it as
the character and FennecQL as a backslash. A `*` alone is refused: PostgREST
reads it as `%`, to spare the `%25`, and looked for as a star it would be a
pattern of no row. A sync client escapes what its shape's `like`, which is
FennecQL's and has no escape, holds of the two. Any of the three with
nothing after it, what an unset variable leaves, is refused as an empty list
is: every text holds the empty one, so `DELETE /t?title=like.` was every
row, and the empty text is written `eq.`.

*The shorthand gives up the words kept for operators* (`bare`). `?name=v1.2`
is an equality, no operator standing before the dot, and so was
`?title=fts.red`, with the text `fts.red`: no row, and a word no 1.x could
have come to read. The operators PostgREST has and this server has not, and
FennecQL's `between`, are one list (`KEPT`), each refused over a field that
may hold such a text -- any other refuses the value by its own kind, a list
saying `has` -- and so is one of ours before a bracket, `eq(any)`; the text
itself goes after `eq.`. An operator a 1.x adds takes its word from that
list, or it changes what a text of 1.0's was looked for as.

*A field goes before the paths into it* (`check_fields`). An object's
members are in no order (RFC 8259), and the engine writes a document's in
turn: `{"j.a": 1, "j": {"b": 2}}` stored `{"b": 2}`, and the same object
turned round both. The names go by their dots, those of one depth as they
came (`by_depth`), looked at only where a path was met, so a body with none
pays a flag. A list a depth moves them, not the standard library's stable
sort: made for this one list, its code was 42 KB of the server.

*A list is written as PostgREST's* (`listed`): `in.(a,"b,c")`, a comma, a
bracket or a blank in double quotes the value's own, `\"` a quote and `\\` a
backslash. Split at every comma, `not.in.("old","new")` named the two texts
with their quotes on, which no row holds, and a `DELETE` took every row; and
a shape's `in` of `Doe, Jane` followed the rows of `Doe` and of `Jane`, so
both sync clients quote such a text now ([Sync
scenarios](native-and-sync.md#sync-scenarios)). A backslash before any other
character is refused, since PostgREST reads it as that character and JSON as
an escape. An empty item beside others, `in.(a,,b)`, is the empty text still,
which is how every sync client sends one; alone it is refused, being a list
of nothing as often.

*A bracket in a bare value is the value's, where that can be told*
(`two_ways`). The list's own are its first and its last. The replicas of
0.2.0 and 1.0.0-rc.1 quote nothing: they send `Smith (Jr)` and `a) first` as
they are, their servers split at the commas and cut whatever brackets the
list began or ended with, and a list refused here ends such a replica's
whole subscription, every other name's rows with it. So what those servers
read rightly is read so still, and `Smith (Jr)` at the list's end, which
they cut, as itself. Refused is what reads two ways, by the brackets that do
not pair in their value: one value opens what a later one closes,
`in.(f(a,b),c)`, two texts or three; one is closed and another opened with
nothing between them, `in.(old),(new)`, a list and the next; and at an end
of the list one may be the list's own, written twice, `in.(old,new))`. So is
a list of one value that begins with one: a template that brackets a list
twice, `not.in.((old))`, was read as the list within, and read as the one
text it would be every row.

Held by fennec-http's `tests/api.rs` (`a_write_by_a_filter_takes_no_clause`,
`a_where_holds_no_clause_past_its_condition`,
`a_clause_of_the_query_string_is_given_once`,
`a_statement_s_body_holds_its_text_and_its_parameters_alone`,
`a_list_of_the_query_string_is_read_as_it_is_quoted`,
`an_operator_is_refused_over_a_field_of_another_kind`,
`like_is_a_pattern_and_contains_a_part`,
`a_word_kept_for_an_operator_is_no_text`,
`a_field_goes_before_the_paths_into_it`,
`a_near_s_body_is_read_whole_or_refused` and those beside them),
`tests/cdc.rs`, `tests/changes.rs` and `tests/schema.rs`, each naming what
stays taken beside what is refused; by `api.rs`'s
`a_shapes_list_goes_between_the_releases`, which reads every list of up to
three of 23 texts as an older replica sends it and as this one does; and by
`tests/openapi.rs`, which sends each body the document closes a member it
does not know.

*What it costs.* A compare where a name was read already, and no second
walk. One call of `handle_for` stepped in both builds
(`tools/instr/trace.py`), in instructions of the program's own code: a read
by id through `/query` 14 203 -> 14 227, a `put` of five fields 17 801 ->
17 820, `GET /t/<id>` 12 638 -> 12 634, `GET /t?id=eq.<id>` 14 872 ->
14 925, a `PATCH` by the same filter 17 355 -> 17 415, one naming a path
18 889 -> 19 063, a `PUT` of a row 26 409 -> 26 448, a `POST` of one 14 673
-> 14 718, a list of five texts 13 473 -> 13 567. Whole, from the request's
bytes to the answer, 16 processes of each build in turns, each of those
moved by +0.05 to +0.22%, the path's by +0.57% -- its names put in order --
and within two standard errors a page of 20 rows asked with five clauses
(+0.06%), a list of 100 ids (-0.14%) and a `/batch` of 100 reads or 100
`put`s (+0.09%). `fennec-server`'s release binary grew 7 971 056 ->
8 004 160 bytes on aarch64 macOS: 17 152 of code, 8 192 of the document's
and the refusals' text, for refusals the API could not add once it is
frozen.

## A refusal's words

**A body's `error` is the engine's message, its kind left to the status, but
a name that is not there, or is there already, is told after its kind**
(`api::words`). A 404 said ``collection `note` `` and a 409 ``collection
`notes` ``: the status told the two apart, and whoever prints an error's
words alone could not. Every SDK's error prints those, and an agent is
handed a tool's text; someone writing a program against a running server,
with nothing but its pages and its clients, lost time to it. The two kinds
whose message is a bare name, `NotFound` and `Exists`, go out as a batch and
the shell have always said them, ``not found: collection `note` `` and
``already exists: collection `notes` ``, at every way in: `/query`,
`/_call`, the REST routes, a stream's head, `/_schema/apply`, a path no
route takes, MCP's tools and what a router says of an engine's error. The
other kinds' messages are sentences and stay as they were: `type error: `
before one says nothing its status does not. The words of a refusal may
change in any 1.x, as the reference says; a program reads the status, or an
SDK's code.

*A sentence takes no kind before it* (`is_sentence`). Three refusals of
these two kinds are sentences, of which the kind says what is not so: a
statement that is broken and a write that would wake one (409, "already
exists: statement `pay` is broken"), and a write a statement bound to it
refused, as a scoped token is told it (404 or 409, by what the binding met).
They go out as they are. A batch and the shell, which say every error's
kind, say it before these too.

*A kind is said once, and is one of what happened.* The parser asks an
engine's checks and passes their refusals on with the place in the text, and
it wrote them whole: `get t group a` was `query error: position 13: query
error: ...` in the shell and over HTTP, and a key given twice in an object
`query error: position 22: type error: ...`. Its words are the check's alone
now (`parser::Words`, `Error::message`). And a field named twice in one
`create collection` was `already exists: duplicate field`, a 409 where the
schema came whole (`/_schema/apply`), though nothing is there: it is a query
error, a 400, as the parser's own of `create table t (id int, id int)`. An
`alter collection ... add` of a field the collection holds stays a 409.

*Who reads the words.* Two readers of ours tell an answer by them. A global
router told a tenant its region holds already by `already exists` anywhere
in a 409 (`region::EXISTS`), which an engine's refusal may begin with now,
so it reads the tenant's name before them
([regions.md](regions.md#region-directories)). And a replica knows 0.2.0 by
its 404 for `/_replication/digest`, whose words stay as that release writes
them (`compare::OLDER`). The database in a page answers the studio in a
server's words (`studio/engine.js`), and the studio, which began every 409
with "A value is taken", leaves it to the words to say what is there.

Two more were published and cannot be mended: the LangChain and LlamaIndex
stores of `fennecdb` 0.2.0 and 1.0.0-rc.1 take a 404 for an empty store by
words that begin ``collection ` ``, so over this server a search, a `get` or
a `delete` in a store nothing was written to raises. No form of the words
suits every published store -- LangChain.js's takes nothing after the name,
Python's nothing before it -- and whoever prints an error is served by its
kind for all of 1.x, so the kind stays; the stores of this tree read the
first name the words quote, and the pages say to upgrade the package with
the server.

*What it costs.* Nothing where nothing is refused: an answer that is one
formats a kind and its message, a few dozen bytes, once.

Held by fennec-http's `tests/words.rs`, each way in beside the batch's words
and the sentences beside them, fennec-shard's
`a_tenant_is_its_regions_by_its_own_name`, and the studio's
`transport.test.mjs`, which holds the page's answers to a server's.

## JSON from stored rows

**A plain `get` is written as JSON from the stored documents**
(`Database::query_json`). Fields alone, in the order the payload holds
them -- `select *` and most lists, with no `match`, `near`, `lookup`,
`facet`, aggregate or `count` -- are answered over HTTP by writing each
row's bytes out as JSON under the read lock, a text escaped where it lies
(`codec::text_at`), rather than decoded into a `Value` each, rendered after
the lock and dropped; anything else returns `None` and goes through `query`.
It must write byte for byte what `json::rows_array_into` writes of
`query`'s rows (`tests/query_json.rs`: every type, a field added after a
document, a dropped one, a mapped file, rows past their time). In the
container, musl's allocator gives a freed group of blocks back to the
system and faults it in again at the next request: a YCSB scan of 50 1 KB
records took 37 page faults and 213-220 us inside fennec-server, a read by
id a page mapped and unmapped while its columns were `Vec`s -- so the
columns sit in an array on the stack, and an answer's body is the
connection's spare buffer (`http::spare_body`, given back after the
`writev`, up to 1 MB): no fault, 50-60 us, and a read by id 22.4 -> 17.7
(`make roundtrip-bench`, `--measure scan50`). In process a 1 KB row took
0.95 us to decode, a field a look-up and a skip of the fields before it,
and 1.17 to write out; `select` reads a row in one pass now (`one_pass`,
0.43), `json::escape_into` tests eight bytes at a time (`needs_escape`,
0.39), and `query_json` takes 0.46 for both. The browser module's scan of
100 such rows went 0.355 -> 0.254 ms for 353 bytes brotli; `make
load-bench`'s pages read back 165.8k -> 212.0k rows a second.

*Its frame is aligned to a cache line.* The columns' array is
`align(128)`, a line on Apple's cores, so the compiler aligns
`query_json`'s frame, and the slots of its callees lie on the same lines
whatever the frames above it hold. F2's slice 4 grew `run_query`'s frame
32 bytes, and a page of 20 as a `POST /query` over HTTP went +5% under
the server's token, +3.7% `plain` and +5.5% `reach` (7 pairs), `fields`,
answered through `query`, +0.2%: the same bytes in the same one `writev`,
and over a client and its server 278 thousand instructions a request on
both, all on the performance cores, but 78 thousand cycles against 73.
`sample` put the time in `query_json`, 170 samples against main's 31, at
the load of `codec::text_at`'s answer: its 16-byte store of the text's
pointer and length lay across two lines, which a load right after cannot
take from the store queue, and waited for it to reach the cache, once a
text field. Padding `run_query` 32 bytes more gave main's cycles back;
aligning the frame did too, and kept them with `run_query` padded 16 bytes:
the prologue's mask and stack probe are a few instructions a read, and
in-process counts through `handle` now stand for the HTTP path, whose
stack above the handler differs. Natively alone (`query_json` is not built
for wasm32).

## Row tags

**A row's tag is its JSON as its reader is shown it, and a write's
preconditions are judged under the lock that writes it** (`conditional.rs`,
`row_into`, `rest_run`). `GET /<name>/<id>` answers the row as an object
and its tag in `ETag`; a `PATCH`, `PUT` or `DELETE` of `/<name>/<id>`
sent with `If-Match` or `If-None-Match` (RFC 9110, section 13) is written
only where the row meets them, else 412 and nothing written. Before, no
route read or wrote a row by its id: a client read `?id=eq.<id>`, wrote
by the same filter, and the last writer won -- a second client's write
from what it had read silently undid the first's. HTTP's own header names,
as the owner's rule for headers has them: a proxy, a browser's cache and a
generated client know them, where a `Fennec-` header of our own would mean
the same to nothing.

*Atomic: the look and the write are under one lock.* `rest_write` takes
the write lock, the replay of an `Idempotency-Key` is asked first -- a
retry of a conditional write that was made is answered as the first time,
never the 412 its own write would now earn -- and `rest_run` then reads the
row's tag under that lock, before a keyed write's block opens, and runs the
write under the same guard: no write lands between the look and the
write. Of eight clients sending a write under one tag at once, exactly one
is made, round after round (`of_writes_under_one_tag_at_once_one_is_made`).
A refusal is read from what other writes left, so under `--sync always` it
waits for their fsync as such a refusal does (`refused_under`), and keeps
no key. Two other ways were weighed. A look under the read lock before the
write lock is a race: a write lands between. The engine's own parts -- the
write's `where` naming every field as it was read, `require 1` making its
count the condition -- say the same only where an equality compares as
the row's bytes do -- a float's `-0` and `0` are one key, a `NaN` equals a
`NaN` whatever its bits, a vector is compared by its `f32`s -- and a field
a read rule withholds from a token cannot be named in its `where` at all;
the `GET` would still need a tag to hand out. One read of the row by id
under the lock (`looked`) costs what a read by id costs, and asks nothing
new of the engine.

*What the tag is: the row's JSON as the reader is shown it.* It must change
whenever the row does and be the same on a replica and after a restart for
the same row. No change number is kept by row: the store keeps a location
(`Loc`, 12 bytes) by id, a change number would be 8 bytes more a row in
memory, and would be the same on a replica only if an image carried one a
row -- an image's rows hold none, and a replica made from one would tag
every row by the image's change. A hash of the content is the same wherever
the content is. Of the stored document's bytes it would hold what the
reader is not shown: a field a read rule withholds -- whose change would
move the tag, telling the token of a write to it, and whose value a token
could guess offline against the tag where it has few values (a status, a
flag, a small number) -- and a field `alter collection drop field` left in
every row until it is written again. So the tag hashes the very bytes the
`GET` answers beside it, `row_into`'s, one function for the read and for
the write's look: the stored document written out as JSON
(`Database::query_json`) for a token no field is withheld from, else the
row with the withheld fields held out (`shown`), which `query_json` writes
as `rows_array_into` does, byte for byte (`tests/query_json.rs`). A scoped
token's tag is of its own view: a write to a field withheld from it leaves
its tag as it was, and its writes under it go on
(`a_scoped_tag_tells_nothing_of_a_withheld_field`) -- its writes reach no
field it is not shown (`fields::write`), so no write of another to such a
field is lost by it. Refusing to tag where a field is withheld was the
other way, and kept the feature from every such token for nothing. A
change of what a row is shown as with no write -- a field added, `null` in
the rows before it -- moves its tag, and a client's next write is 412 and
reads it again. A content's tag lets a write that leaves the row as it was
leave its tag: a write under that tag after it is made, and loses nothing
(`a_write_leaving_the_row_as_it_was_leaves_its_tag`).

*SipHash-2-4, 128 bits, a fixed key.* SHA-256, which a poll's scoped tag
takes (`content_tag`), cost 7 430 instructions a row of 66 bytes in
software -- a third of the read of that row by id, 23 200 -- and 50 300 a
row of 1 KB (`examples/rows.rs`'s `sha`). SipHash-2-4 with its 128-bit
output costs about 3.3 instructions a byte and 460 more (`tag`: 676 a row
of 66 bytes, 3 797 one of 1 026, the loop's own work in both), written on
the stack (`Tag`): first written into a `String` a digit at a time through
`char::from_digit`, it took 1 900 instructions of its 2 200. Its key is the
reference implementation's test key, fixed, so a row has one tag on every
server and after every restart, and the vectors it is tested against are
the reference's (`siphash128_holds_to_the_reference_vectors`, its rounds
held to std's SipHash-2-4 besides). It needs no secret: what it hashes is
what its reader is answered beside it. What a key-less hash gives up is
being a signature: a writer of the row could look for a content of the
same tag -- no shortcut is known for SipHash with its key known, a
collision of 128 bits is 2^64 tries -- and so pass its own write off as no
change, which writing the old value back does too. Working the tag out only
where a request asks for it (`If-None-Match`) was the other way to keep its
cost off a read, and leaves a client nothing to send in `If-Match`.

*The rest of the routes' answers.* A missing row is 404 to a `GET` whatever
its preconditions, as RFC 9110 (13.2.1) has a server answer what it would
without them where that is no success; a write's 2xx without them is
judged, so `If-Match: *` on a missing row is 412. A row a token's rules
hide from it, and a row past its `@ttl`, which every read leaves out, are
answered as a missing one -- the same 404, the same 412 and its words
(`a_row_a_rule_hides_is_answered_as_a_missing_one`,
`a_row_past_its_ttl_is_no_row`): the look reads the row as the `GET`
does. Without a precondition, a `PATCH` of a missing row answers
`{"updated":0}` and a `DELETE` `{"deleted":0}`, as the filter's routes
do. A `PUT` writes the body as the row (`put`), a field it leaves out
gone, and always looks: 201 where it made the row, 200 over it; under
`If-None-Match: *` it is an `insert`, which the look before it refuses
(412) where the row is there, so it never writes over one -- of eight
clients making one row so at once, one is made, every other 412
(`of_puts_making_one_row_at_once_one_is_made`), as of eight deleting one
under its tag one deletes it (`of_deletes_under_one_tag_at_once_one_is_made`).
A conditional `PATCH` or `PUT` answers the row's tag as the write left it,
worked out under the lock -- after it, another write could have moved it,
and the client's next write would carry a tag it never read -- a second
read by id; a delete answers none. A replay of a keyed one answers the
first try's status and body, which `_idempotency` keeps, not its `ETag`.
`/<name>/<id>` takes no query string, its tag the whole row's, and an id
is digits alone, so `/all`, `/near` and `/changes` stay the routes they
were. The router forwards both headers as any other; CORS lets a page send
`If-Match` and `PUT`.

*A scoped token's conditional write is a `PATCH` or a `DELETE`.* A `PUT`
names its row's id, and a scoped token never puts one (`access`'s `put`:
an insert without `id` alone), since a put writes over a row, every field
it leaves out gone, a row the token cannot see among them. So a scoped
token's `PUT /<name>/<id>` is 403 whatever its preconditions, over a row
and a missing one alike, refused as the statement is scoped, before the
look (`a_scoped_put_is_refused_whatever_its_precondition`), its words
naming the routes it has (`put_row_refused`). A first draft of this
section had it 409 under `If-None-Match: *`, which no scoped token ever
reached. Letting a scoped `PUT` through where its row is one the token may
update and every field it would drop is one it may write was the other
way: a second rule of what a put may do, for a route `PATCH` already
serves -- a `PATCH` naming every field is the same write.

*Nowhere else.* `If-Match` and `If-None-Match` hold a write to the row
`/<name>/<id>` names; a write that names none is never made as though it
were held. On a write by a filter, `/all` or `POST /<name>`, either is
400, read before the lock in one pass over the headers (`off_write`); a
`/_schema` plan or apply too, a consumer of `/_changes` and every write
under a node's `/_admin/` or a router's `/_shard/` (`asked`), where a tenant
deleted under an `If-Match` was gone whatever the header named. `/query`, `/batch` and `/_call` returned
before that check, so `POST /query` with a `set` under `If-Match: "nope"`
wrote: they refuse `If-Match` whatever they run, and `If-None-Match`
where they write -- on a read it is the poll's (`content_tag`, `etag`),
which a call that reads answers too. One pass over the headers at the top
of each (`Preconditions::of`), a byte of each header looked at, its
result the read's poll asks again instead of a second scan
(`a_precondition_on_a_statement_is_refused`).

*Every line of a header is read.* RFC 9110 (5.3) reads a field sent on
several lines as their values joined by commas, and a proxy may split a
list so or join one. Kept by its last line, `If-Match: "<the row's tag>"`
then `If-Match: "x"` was 412 over the very row it named, and
`If-None-Match` naming the row on its first line let a write over it.
`Preconditions` keeps which of the two were sent and reads every line of
one where it judges it (`every_line_of_a_precondition_counts`).

*A list that does not read.* It names no row, which is safe for `If-Match`
-- 412, nothing written -- and the opposite for `If-None-Match`, whose write
goes through where no tag matches: `If-None-Match: "*"`, a create that never
writes over as a client quoting every tag spells it, wrote over the row, and
so did `true`, `%2A` and a tag without its quotes. A write's
`If-None-Match` is `*` alone or tags in double quotes, each line read whole
(`reads`), or 400
(`an_if_none_match_that_is_no_list_is_refused_on_a_write`). `"*"` is a tag by
the standard's letter, and refused all the same: no row's tag is one, each
being 32 hex digits. A `GET`'s reads as before: a list that names nothing is
answered with the row.

*`Cache-Control: no-transform` beside a row's tag.* A proxy compressing an
answer changes its bytes, and Cloudflare's edge weakens a strong `ETag` it
compresses to `W/"..."` unless the zone's Respect Strong ETags, a cache
rule, is on. `If-Match` compares strongly, so a page behind the entry
Worker read a weak tag and was refused (412) every conditional write. Every
answer carrying a row's tag -- the `GET`'s 200 and 304, a conditional
write's -- says `no-transform`, which Cloudflare does not compress
(its *Content compression* page). Accepting a weak tag for `If-Match` was
the other way, and is what RFC 9110 forbids: a weak tag names a body only
as equivalent, and a write held to one could pass over a change. The
header is a flag of `Response` (`no_transform`), in the padding after
`status`, written as `seq` is: an `extra` was two allocations an answer.

*What it costs, and what it cost nothing.* Counted in process through
`handle` (`make instr-compare EXAMPLE=rows MODES=get,row,patch,patch-row,if-match`,
`examples/rows.rs`: 500 rows of an int and a 40-byte text, 20 000 requests
a run; each build -- main at `66f3e8eb` with the example copied in, and
this branch -- over 8 identities of 7 runs each, `--bin`, loads under 4),
in instructions a request:

| | main | branch | |
| --- | ---: | ---: | --- |
| `GET /t?id=eq.<id>` | 24 549 | 24 586 | +37, inside two standard errors |
| `PATCH /t?id=eq.<id>` | 29 101 | 29 100 | -1, inside two standard errors |
| a row by id: `GET /t/<id>`, main's `?id=eq.<id>` | 24 597 | 19 288 | -21.6%, the tag in it |
| `PATCH /t/<id>`, main's `?id=eq.<id>` | 29 125 | 27 599 | -5.2% |
| `PATCH /t/<id>` under `If-Match`, main's plain | 29 124 | 48 822 | +19 698: two reads under the lock |

With a text of 1 000 bytes, a row of 1 026: `?id=eq.<id>` 28 033 against
27 980 (inside two standard errors), the row by its path 28 000 -> 25 949
(-7.3%, its tag 3 800 of it), and a write under `If-Match` 66 914 against
main's plain 34 546. A row's read is cheaper by its path than by a filter
(no query string read into a filter, the document written as JSON where
it lies, `query_json`, rather than decoded and rendered), and that pays for
its tag. The routes cost the paths before them nothing: a trace of one
call of each (`TRACE`, `trace.py diff`) has a read by a filter 13
instructions of its own code past main's, a write by a filter 14 --
`route`'s test of a second segment, `handle`'s of the headers for a
precondition, one byte of each, and `rest_write`'s of the row a write
names. They cost that only once these were out of the way: the path read
on every write for a row's name (`api::row_name`, 150 instructions) is
read on the row's route alone; the look and the tag after are out of line
(`looked`, `tag_after`), where in `rest_run` a write by a filter carried
the row's statement, a kilobyte, in its frame; the body is read in one
place for the three writes that take one, where read in each arm
`document` was no longer inlined into `route` (+20); the tag is pushed onto
the answer where it lies, not moved through a `match`; and `rest_run` is
generic over what it asks of a row (`Asks`), a write naming none running
it for `NoRow`, every look folded away -- the row's ask carried through it
as an `Option` left `rest_run` 34 instructions of its own past main's, and
a write by a filter +100 over eight identities a build, outside two
standard errors. Before those, over the same eight identities, a write by
a filter was +480 instructions (+1.65%) and a read by one +344 (+1.41%). A
conditional write is the two reads of its row under the write lock, a look
and a tag, opt-in: the write lock is held that much longer, which a client
asking for the check pays and no other write does.

*A statement runs where it was made.* It is 800 bytes, and a REST request's
was handed to `scoped_under` and back for a token that has no rules, then
out of `Database::answered` twice, a `Cow` whichever it held. `rest_scoped`
makes it what its token may run in place, `api::route`'s answer stays where
it was made, and a statement made anew -- its collection's rows expire, an
inner `get` answered -- goes into a slot of its caller's. A box, which needs
no slot, was four blocks and 1.9 KB of heap more a keyed write, the `get` of
its key being one of those. In instructions a request, by
[the gate](benchmarks.md#the-gate)'s count on aarch64 musl against main
before the change: `http-get-row` 17 532 -> 16 175, `http-patch`
18 570 -> 17 345, `http-scoped-get` 21 684 -> 21 402, `core-get-id`
9 799 -> 9 448, with what [the kinds' check](indexes.md#between-kinds) and
the parameters' count ask in it, which alone had put the first three 1.3 to
2.3% past main's.

*Its size.* fennec-server's release binary, stripped, 6 792 432 bytes on
main and 6 809 024 here: +16 592 (+0.24%; macOS arm64, its text in 16 KiB
pages). Its code, by symbol, +18 496 bytes: the second copy of `rest_run`,
the row's (`row_run`, 5 780 -- the price of a write by a filter costing
nothing), the row's read and tag (`row_into` 1 852, `row_read` 988,
`row_tag` 932), the hash (`conditional::tag` 1 116), the precondition
lists and headers (`listed` 948, `which` 668), `PUT`'s route (`put_row`
1 032), the look (`looked` 848) and the OpenAPI rows (756). Two cuts
held it there: one header scan out of line for both asks (`which`, 700
bytes a copy) and the id read by `num::parse_i64` rather than
`str::parse` (300).

*What the second pass cost* -- the statement routes' refusal, every line
read, `no-transform`. Three builds side by side through `handle`
(`compare.py --bin`, 8 identities of 7 runs each, loads under 4): main at
`b361a668` (the rows example copied in, its `tag` mode taken out), this
section's first version (`78c35fdd`) and this one, in instructions a
request:

| | main | first | now | |
| --- | ---: | ---: | ---: | --- |
| `GET /t/<id>`, main's `?id=eq.<id>` | 24 613 | 19 350 | 19 297 | -21.6% on main, -53 on the first: inside two standard errors |
| `PATCH /t/<id>`, main's `?id=eq.<id>` | 29 176 | 27 560 | 27 544 | -5.6% on main |
| `PATCH /t/<id>` under `If-Match`, main's plain | 29 104 | 48 734 | 48 898 | +164 on the first (+0.34%), at two standard errors: the lines read again where judged |
| `put` through `/query` (`replays.rs`) | 21 167 | 21 112 | 21 159 | -7 on main, inside two standard errors |
| `put` under an `Idempotency-Key` | 83 701 | 83 626 | 83 759 | +58 on main, inside two standard errors |

The `/query` and `/batch` look is one pass over the headers, a byte of
each and a name compared where it is an `i` -- `Idempotency-Key` among
them -- and a `/query` read asks its poll's header only where that pass
found it, a scan fewer. `no-transform` is a flag set where the tag is
pushed; its 29 bytes are written into the head with the answer, past
`handle`, beside the tag's own. fennec-server's release binary is
6 809 024 bytes in both versions, the same 16 KiB pages: its `__text`
+1 280 bytes (`put_row_refused`, `off_row`, the line scans), its
`__const` +4 096 (the refusals' words and the OpenAPI document's headers,
some 1 200 bytes, the rest the section's alignment).

## Compressed answers

**An answer past `--http-gzip` goes as gzip where its client takes it,
never one carrying a tag** (`gzip.rs`, `gzip::encode`, `gzip::Stream`).
An answer of `--http-gzip`'s bytes or more (1 400 by default), JSON,
NDJSON or text, says `Vary: Accept-Encoding`; it goes as gzip (RFC 1952)
where the request's `Accept-Encoding` names `gzip` or `x-gzip` with a
weight above zero, or `*` with gzip unnamed (`gzip::accepts`), its client
is not on the server's host or a private network (`gzip::local`, unless
`--http-gzip-local`), and the compressed body is the shorter. It is
compressed after the books -- its time in `/_metrics` and the statement
counts is its statement's, as the `writev`'s is -- and goes out in the one
`writev` every answer does, its `Content-Length` the compressed one. An
answer carrying an `ETag` -- a row's, with its `no-transform`, a read's
poll -- goes as it is, as does a `HEAD` (its length is
the identity's) and an archive's or a backup's pages
(`application/octet-stream`). A subscription's stream is one gzip member,
each event deflated alone and ended with a sync flush, so its client reads
it whole as it arrives and the stream keeps nothing between events but
the member's CRC and length. The deflate is fennecdb's own (RFC 1951): no
crate, not even a test's. The global entry (a Cloudflare Worker) passes
such an answer on with its `Content-Encoding` and `Content-Length` as the
router wrote them: checked under a real workerd, whose `fetch()` decodes the
body for the Worker and re-encodes it for a client taking gzip, so the
client reads the origin's bytes, a length of its own and each stream event
as it is flushed (`entry.test.js`). A studio file is no answer of this
rule's: it is the gzip the build made, under that gzip's own tag, whatever
`--http-gzip` says ([The studio's files as gzip](#the-studios-files-as-gzip)).

### What is compressed, and for whom

The answers that compress are the ones that are text: a `/query` page of
rows, a seed, `/_changes`' NDJSON, the OpenAPI document. A body under
1 400 bytes and its head are one TCP segment either way (1 460 bytes of
payload at Ethernet's MTU), so compressing it saves no packet, and its
fixed cost -- the tables, the block's two codes, some 4 to 7 us on an M1
for 158 to 1 483 bytes -- is the largest share of what it saves; Express
and Fastify start at 1 KiB, Tomcat and Spring at 2 KiB. Under the bytes an
answer costs one compare and nothing else: `encode` is the length test,
its body `#[cold]`.

Who takes gzip decides most of it: browsers, Go's `net/http`, Node's
`fetch`, `URLSession`, OkHttp, Dart's `HttpClient`, `requests` and
`httpx` send `Accept-Encoding: gzip` on their own and inflate what comes,
so a server compressing for every client that asks would compress for an
app on its own host and a service on its own network too. Measured end to
end -- `fennec-server` on an M1, a Python client inflating with zlib, the
link loopback or a proxy sending the server's bytes on at a set rate, the
median of 5 (`get users limit N` over rows of 155 bytes; a seed the whole
collection's):

| link | `/query`, 1 000 rows (150 KB) | `/query`, 10 000 rows (1.5 MB) | seed, 100 000 rows (15.4 MB) | seed, 300 000 rows (46.5 MB) |
| --- | ---: | ---: | ---: | ---: |
| loopback | 0.71 -> 1.29 ms (0.55x) | 5.31 -> 10.93 ms (0.49x) | 82 -> 131 ms (0.62x) | 246 -> 394 ms (0.63x) |
| 1 Gbit | 1.67 -> 1.58 ms (1.05x) | 12.8 -> 11.4 ms (1.12x) | 187 -> 140 ms (1.33x) | |
| 200 Mbit | 6.59 -> 1.72 ms (3.8x) | 61.8 -> 13.9 ms (4.4x) | 709 -> 234 ms (3.0x) | 2 096 -> 732 ms (2.9x) |
| 50 Mbit | 25.2 -> 6.3 ms (4.0x) | 246 -> 48.6 ms (5.1x) | 2 580 -> 615 ms (4.2x) | 7 673 -> 1 732 ms (4.4x) |

(identity -> gzip; the bytes on the wire 5.25x, 5.46x, 5.54x and 5.59x
fewer.) Compressing breaks even at about 1 Gbit and doubles the time on
loopback: a client on the server's host, or on a LAN or a cloud network
at 10 Gbit and up, would only wait longer for its answer, and the server
spend 3.5 ms of CPU a megabyte doing it. So such a client -- loopback, RFC
1918, link-local and IPv6's unique local addresses, judged on the client
a router names or the global entry named (`audit::client_ip`), never the
router's own address -- is answered as it is, as it was before
compression, and every other one in gzip: a browser or a phone across the
internet, at 4 to 5 times the speed at 50 Mbit. CGNAT's 100.64/10 is not
local: a carrier's or a VPN's over the internet. `--http-gzip-local`
compresses for local clients too, behind a load balancer that compresses
nothing (AWS's ALB) or over a slow private link; `--http-gzip off`
compresses for none.

Rejected: compressing for every client that asks (the loopback row, an
app's own host and network made slower by default); off by default (every
browser and phone across the internet left at a fifth of the speed,
for the sake of clients the address tells apart); measuring each
connection's round trip (`TCP_INFO`'s `tcpi_rtt`, macOS's
`TCP_CONNECTION_INFO` in whole milliseconds, Windows' `SIO_TCP_INFO`): the
truest signal of a fast link, but three platforms' socket options for what
the address says nearly as well, and a router's node would see the
router's.

### Tags stay with their bodies

A strong `ETag` names one representation, its content coding with it (RFC
9110 8.8.3), and `If-Match` compares it strongly: a row's tag is its JSON
as sent ([Row tags](#row-tags)), which a gzip body is not. A tagged
answer is never compressed rather than given a tag of its own per coding
-- Apache's `"<tag>-gzip"`, which then failed every `If-None-Match` that
sent it back until the server learned to strip it (its bug 45023): a row
by id is one row, mostly under the bytes anyway, and a poll's 304 has no
body to compress. A representation stored encoded is the other case, not an
exception: a studio file's gzip is made once, at the build, and its tag is
its own bytes' hash, so the tag still names the body sent
([The studio's files as gzip](#the-studios-files-as-gzip)); the rule above
is unchanged for every answer compressed on its way out.

### A stream

A seed is an event inside the stream, so `Content-Encoding` covers the
whole stream: the head says `Content-Encoding: gzip` and `Vary:
Accept-Encoding` (a stream sent as it is says no `Vary`: nothing keeps a
`no-cache` stream), the member's header goes with it, and each event,
the keep-alive's comment too, is a piece of the member (`Events::send`):
deflated alone where it is `--http-gzip`'s bytes or more, in stored
blocks under them, and ended with the empty stored block zlib's
`Z_SYNC_FLUSH` writes, 5 bytes, so an inflater has every bit of the event
the moment it arrives and hands it on. After a stored block too, which
ends on a byte already: Go's `compress/flate` copies a stored block into
its window and hands it on only at the next flush, so a change sent
stored alone waited in a Go client for the event after, where Python's
and Node's zlib handed it on at once (found with `net/http` against the
server; `gzip`'s test holds every piece to the mark). No window is carried from one event to the
next: zlib's streaming deflate keeps 256 KB a stream for its window and
hash chains, where a stream here keeps 8 bytes, the CRC and the length,
and the tables a seed is compressed with (sized to it: 24 KB for a 2 KB
event, 320 KB at most) are let go as it is sent -- a part's, for a seed in
parts, each part an event deflated alone ([Seeds in parts](#seeds-in-parts)),
so a stream's tables are at most a part's whatever its seed. A live event of a few
rows loses the window's matches against the seed, and one under the bytes
is stored -- a change is mostly small, and a stored piece costs 5 bytes.
The stream's end writes the member's end (`Drop for Events`): Node's zlib
and Go's `gzip.Reader` read a member cut short as an error. Not after a
failed write, though: a client stalled past `stream_write_timeout` would
hold the stream's slot for another timeout's worth of a write it will not
read. Measured
(`fennec-server --http-gzip-local`, a Python client per stream, the
server's RSS from `ps` after every stream had its seed and then 5
changes):

| streams | seed | identity | gzip |
| ---: | ---: | ---: | ---: |
| 200 | 88 KB | +122 KB a stream, +126 after the changes | +134 KB, +146 |
| 100 | 897 KB | +608 KB, +618 | +679 KB, +698 |

The 10-20% more is the allocator keeping the seed's freed tables per
thread (each stream is one), not the stream: what a stream holds of the
compression between events is its 8 bytes.

### The compressor

LZ77 over hash chains of 4 bytes: a 2^15-entry head table at most (sized
to the input, from 256), each position's predecessor in a 32 KiB ring,
up to 8 candidates looked at, greedy, a match of 32 taken at once, the
positions inside a match of 6 or fewer hashed too and those of a longer
one skipped (zlib's fast levels' trade), and a run with nothing found
stepping on faster (LZ4's and Snappy's, so a base64 field is stored, not
searched byte by byte). Each 16 384 symbols are a block, written as
whichever of a dynamic Huffman code, the fixed code and stored blocks is
the shortest: code lengths by Moffat and Katajainen's in-place method,
held to 15 bits (7 for the code-length code) by folding the longest down
until Kraft's sum is one again (miniz's `enforce_max_code_size`), at
least two codes in each. CRC-32 is slice-by-8 (1.9 GB/s), its tables made
at compile time. `make gzip-bench` (`examples/gzip.rs`), on an M1, best
of 15, against the system's zlib through Python (`zlib.compressobj`, the
time of the call):

| input | bytes | ours | zlib -1 | zlib -6 |
| --- | ---: | ---: | ---: | ---: |
| 10 rows | 1 483 | 3.25x, 205 MB/s | 3.05x, 115 MB/s | 3.42x, 91 MB/s |
| 1 000 rows | 151 232 | 5.28x, 283 MB/s | 4.54x, 286 MB/s | 5.79x, 108 MB/s |
| 10 000 rows | 1 532 185 | 5.50x, 287 MB/s | 4.71x, 273 MB/s | 6.05x, 108 MB/s |
| 300 000 rows | 46 858 979 | 5.64x, 297 MB/s | 4.83x, 277 MB/s | 6.17x, 111 MB/s |
| noise | 1 048 576 | 1.00x, 620 MB/s | 1.00x, 61 MB/s | 1.00x, 59 MB/s |

zlib -1's speed at nearer -6's size. Of the knobs, on 10 000 rows: 4
candidates rather than 8, 11% faster for 3% more bytes; hashing inside
matches up to 16 bytes rather than 6, 0.1% fewer bytes for 13% of the
speed; taking a match at once from 64 rather than 32, 0.3% more bytes and
4% slower. Rejected: flate2 or miniz_oxide (zero dependencies, not even a
test's: the tests inflate with Python's zlib, an inflater not ours, over
random, repetitive, incompressible and mixed inputs and every block
boundary, and a stream piece by piece); zlib -6's lazy matching and longer
chains, 9% fewer bytes than ours at 38% of the speed; Brotli and zstd,
which `net/http`, OkHttp and Dart's client do not inflate on their own.

### BREACH

BREACH (2013) reads a secret out of a compressed body that also reflects
what an attacker sent: with the victim's credentials sent for them
(cookies), it makes the victim's browser ask again and again, each time
with a guess, and watches the encrypted answer's length shrink where the
guess matches the secret. Its classic target, a CSRF token or session id
in the page, is not in fennecdb's answers: a token travels in
`Authorization`, never echoed, and HTTP/1.1's headers are never
compressed; an attacker's page cannot make a browser send a bearer token
the way it sends a cookie, so it cannot repeat a victim's request at will.
Where it could still apply is in the data: one answer holding rows an
attacker can write and rows they cannot read -- a collection shared by
users, read under one token -- watched on the wire by an attacker who can
also make the victim read again. So: each live event is compressed alone,
never with another event's window, so an attacker's write lands in its own
piece and no other row's bytes shorten it; a tagged answer -- a poll, a
row -- is never compressed; and `--http-gzip off` is the switch for a
deployment where one read mixes attacker-written rows with secrets and an
attacker may watch its clients' traffic. A seed or a whole `/query` page
still compresses rows together: a reseed forced by overflowing the change
ring would take thousands of writes a guess.

### Through the router and the entry

The router forwards the client's `Accept-Encoding` with its other headers
and passes `Content-Encoding`, `Vary` and the node's body back as they
came, its `Content-Length` the compressed body's; it reads no forwarded
body it relays, and its own answers -- refusals, a merge across tenants --
go as they are. The node judges a client by the address the router names
in `Fennec-Router` (or the entry named in `Fennec-Client`), so a client
across the internet behind a router on the node's own network is
compressed for and one beside the router is not (`tests/gzip.rs` in
fennec-shard). The global entry passes the router's answer on with its
headers (`passed`): Cloudflare's runtime inflates a body a Worker's
`fetch` received and compresses it again by the `Content-Encoding` the
answer says, for the client's own `Accept-Encoding` -- the edge's to
choose.

### Cost

An answer under the bytes: one compare. `make instr-compare` against main
(8 re-signed identities a build, 7 rounds each):

| | main | gzip | |
| --- | ---: | ---: | --- |
| `GET /t?id=eq.<id>` (`rows get`) | 24 677 | 24 630 | -48, inside two standard errors |
| `GET /t/<id>` (`rows row`) | 19 366 | 19 367 | +1, inside two standard errors |
| `put` through `/query` (`replays put`) | 21 201 | 21 194 | -7, inside two standard errors |
| `put` under an `Idempotency-Key` (`replays keyed`) | 83 800 | 83 814 | +14, inside two standard errors |

The server's release binary grows 33 056 bytes (+0.48%, 6 842 080 to
6 875 136 on macOS arm64): `__text` +27 008, `__const` +8 192 (the CRC's
tables). The browser module holds none of it.

## Seeds in parts

**A seed goes in parts, read a page at a time.** A stream's seed was one
event: the server read the shape, decoded every row, wrote their JSON,
copied it into the event's text and deflated that, all of it held at once,
and the client parsed and wrote the event whole. A 300 000-row seed of
155-byte rows (46.7 MB of JSON) took the server's physical footprint from
6.5 to 207.8 MB while it was sent, and every stream seeding at once held
its own. Now a seed past `SEED_PART` (1 MiB) of rows is several `seed`
events of the same `seq`:

```text
event: seed
data: {"seq":42,"rows":[...],"more":true}

event: seed
data: {"seq":42,"part":1,"rows":[...]}
```

`part` is there past the first, `more` before the last, and a seed under a
mebibyte is the one event it always was. The rows are read a page at a time
(`sse::send_seed`): the shape's statement with `id > $1` ANDed in after its
own terms -- a scan starts from it (`Expr::conjunct_id_floor`) -- and `limit
$2`, one statement whose parameters each page's are, so a filter holding a
long list is never copied a page. The first page is 1 000 rows; each after
it is sized to the room left in the part by the bytes a row took -- the
rows' so far, or the last page's where those were wider -- 64 to 65 536
rows. Each row is written straight into the part's event text, which is
sent once it passes the mebibyte and another row follows (`Part::push`):
a part is a mebibyte and one row at most ([below](#a-part-and-a-row)).
The gzip of a stream deflates each event alone, as it always did ([A
stream](#a-stream)).

Where the rows are read from is where the whole seed was:

- **The pin** ([engine.md](engine.md#pinned-reads)): a shape the pin takes
  is read on it a page at a time with no lock held, as its one read was.
  The pin lives until the last part is sent, rather than until the read
  ended: its copy of the id index (12 bytes a row) and the segments it
  shares are held through the sending, as the change ring already was.
  Before the last part, as before the one event, the lock is asked whether
  the ring still reaches back to the pin's change and no image was adopted
  since; where not, the seed is read again under the lock.
- **The lock**: a shape an index answers, a short one, or one read again,
  was read whole under the lock, its rows decoded there. Now the lock reads
  its first 1 000 rows and one past them; a shape that short is sent from
  that answer. A longer one has its ids read under the lock and those rows
  pinned (`Database::pin_rows`, 12 bytes a row of the answer, not of the
  collection), the hold taken under the same lock, and is read on that pin
  a page at a time as a pinned shape is: the lock holds what it held to
  read the ids, and no row's JSON. Past the pins' budget, or where a page
  of that pin reached for an index, it is read whole under the lock, as
  every seed was.

A seed read again after parts of it went out -- the ring passed its pin --
is sent from its start, its first part without `part`: a client lets go of
the parts it holds whenever a part without `part` comes, so the server may
begin a seed anew at any point and the client never lands a mix. A part
whose number is not the next is a stream to end, opened again and seeded
from its start. No part is resumed: the parts after a dropped stream's last
are of a pin that is gone, and a stream opened again is seeded whole at the
change it then reads.

The parts are sent by the stream's step, which a server's thread and a
simulation share: `sse::Opened::start` seeds a stream as it begins, and
`sse::Stream::turn` seeds it again where its look says so, each through
`seed` and `send_seed` into the sink its caller hands it (`sse::Out`) --
the thread's socket, through the stream's gzip member where its client
takes gzip (`Events`), or a simulation's buffer, which its network
delivers from. The thread keeps the socket, the stream's slots and its
waits; the step reads the time through the clocks it is handed
(`replication::Clocks`, a server's `sse::ServerClocks`), where the thread
read the system's. Each part goes into the sink as it fills and the next
page is read after it, as it was written to the socket before the step
was split out. A step handing its events back instead, as the stream of
replication's turns hands back its writes, would hold a seed's every part
until the last page was read -- the seed whole again, which the parts are
there to prevent -- or would leave off between two parts, the pin, the
page's place and the part's sizing held across calls.

Rejected: building the parts from the whole answer (the rows decoded at
once were most of the footprint); a page of ids read under the lock and
its rows read under the lock a page at a time, the lock let go between
(the pages would be of different moments); a page per `offset` (each would
scan from the start, a 300 000-row seed's pages 45 times over); resuming a
dropped stream's seed from its last id (the rows past it would be of
another change than the ones before, and only a reseed tells their
deletions).

Measured on an M1 at loads of 1.9 to 3.5 (other work on the machine), a
fresh `fennec-server --sync off` a run over a file of 155-byte rows (a
name, an email, an age, a city, a bio of words), the seed of the whole
collection read to its last byte by a Python client on loopback, the
server's footprint sampled every millisecond (`proc_pid_rusage`), the old
binary against the new in ABBA turns, six runs a side:

| seed | identity | gzip | the server's footprint at its peak (idle) | its resident peak (idle) |
| --- | ---: | ---: | ---: | ---: |
| 100 000 rows (15.5 MB, 15 parts) | 91.7 -> 51.0 ms | 173.1 -> 111.8 ms | 70.3 -> 9.0 MB (2.5) | 104.6 -> 22.6 MB (15.2) |
| 300 000 rows (46.7 MB, 45 parts) | 285.5 -> 144.5 ms | 453.0 -> 314.4 ms | 207.8 -> 14.5 MB (6.5) | 295.5 -> 49.6 MB (40.8) |

A seed takes as long to send as the rows it holds, but its first byte no
longer waits for its last row's JSON: the parts are read while the ones
before them are on the wire. Through a proxy sending the server's bytes at
a set rate (four runs a side): at 200 Mbit 169 -> 130 ms for 100 000 rows
in gzip, 457 -> 314 for 300 000 (again at a load under 3), 641 -> 621 and
1 944 -> 1 868 as they are; at 50 Mbit in gzip 450 -> 417 and 1 317 ->
1 247. In gzip the parts
are 2.59 MB on the wire for 100 000 rows either way, 7.76 -> 7.79 MB for
300 000 (+0.4%: each part's first 32 KB find no window behind them). The
resident peak counts the file's mapped pages the read touched, the same
either way. The server's release binary grows 16 528 bytes (6 941 776 to
6 958 304 on macOS arm64).

The writes beside a seed are as they were: the pin and the ring's hold are
taken as before, and the lock path holds its lock for no longer -- the
ids, rather than the rows decoded and written as JSON. `make seed-bench`
(single writes at 1 000 a second beside a subscriber seeded over and over
from a million rows, 57 MB a seed, now 57 parts; two turns a side, ABBA,
at a load under 3): the writes beside the seeds 0.73 and 0.72 ms at p99
before, 0.57 and 0.58 after, 5.6 and 5.3 ms at most against 5.1 and 5.1,
and the seeds themselves 283 and 279 ms at their median against 217 and
218, so 32 seeds in the run where 26 were.

### A part and a row

**A part is a mebibyte of rows and one row at most.** The part was checked
once a page -- the whole answer's every 64 rows -- and each page sized by
the bytes of the rows before it, so a shape whose rows grow wider by id
made parts of any size: 1 000 rows of 100 bytes, then rows of 10 KB, read
a second page of 9 485 rows into one part of about 95 MB, held as its text
and its gzip at once, the footprint parts were built to end (the eighth
outside review, #80). Now each row asks before it is written whether the
part is full (`Part::push`), and is sent in the next part where it is:
every part but the last ends past the mebibyte by less than its last row.
The page after one of wider rows is sized by that page's bytes a row, not
the average with the narrow ones (`next_page`). The first page of wider
rows is still sized by the rows before it and held decoded: a page is read
by `limit`, before its rows' bytes are known, so a jump in width costs one
page of them, and the pages after it are sized by the wide. The part's
text was reserved a mebibyte and an eighth as it began, for every seed --
a live query's of 40 bytes among them (#84). It is now reserved as the
first row of a page is written, by the bytes that row took (`Part::room`):
the part's whole room where the page's rows reach it or more pages follow,
else the page's rows alone. Reserved once the text passed 64 KiB, as the
review proposed, a seed of 800 rows (130 KB) took 4% longer and one of
5 000 rows 1.4%: the text doubled to 64 KiB and was copied into the room.
Held by
`a_seed_whose_rows_grow_wider_keeps_each_part_to_a_part_and_a_row`, on each
path a seed is read by (the shape's pin, the rows the lock answered, the
whole answer under the lock), `a_part_holds_a_part_and_a_row_at_most` and
`a_seeds_next_page_is_sized_by_its_widest_rows`.

The rows are written in a loop that asks only whether the part is full,
the send outside it: asked beside each row with the send in the same loop,
a seed of 5 000 rows took 15 instructions a row more.

Measured in process through the stream's step (`Opened::start` into a sink
counting the bytes: the socket and the client out of it), main's build and
this one in ABAB turns, seven rounds, the two runs of main's a round the
same-code control, at a load of 2.2 to 2.4 on an M1 (macOS 26), and the
instructions an op by macOS's `time -l` (a run of N ops less one of none);
each figure main's, then this one's:

| seed | time (paired median; control) | instructions | allocated a seed | its peak |
| --- | ---: | ---: | ---: | ---: |
| 1 000 rows of 110 bytes, then 3 000 of 10 KB (30 MB) | 10.6-10.7 -> 7.7-7.9 ms (0.727; 1.008) | 128-133 -> 119 M | 106.5 -> 33.4 MB | 68.4 -> 31.8 MB |
| 800 rows (130 KB, read whole) | 184-186 -> 184-187 us (1.004; 1.006) | 3.374 -> 3.374 M | 1.49 MB -> 454 KB | 1.42 MB -> 383 KB |
| a live query's (`where=false`) | 10.9 -> 10.7-11.1 us (1.000; 1.004) | 221 -> 221 k | 1.18 MB -> 5.0 KB | 1.18 MB -> 4.3 KB |
| 5 000 rows (827 KB, the lock's pin) | 1.56 -> 1.56-1.65 ms (0.998; 0.999) | 28.02 -> 27.78 M | 4.56 -> 4.56 MB | 2.52 -> 2.52 MB |
| 100 000 rows (16.9 MB, the shape's pin) | 24.2-27.7 -> 24.4 ms (0.947; 0.957) | 448-451 -> 447-452 M | 42.1 -> 42.3 MB | 4.41 -> 4.39 MB |

The widening seed's 31.8 MB left is the first page of wide rows, decoded:
sized by the narrow ones, it is read whole, and the parts it is sent in
are a mebibyte and a row each.

**No event passes the figure every client reads.** A replica, `sseEvents`
and Go's and .NET's subscriptions read 128 MiB of one event (fennec-abi's
`ANSWER_MOST`, [native-and-sync.md](native-and-sync.md#answers-held-to-a-figure))
and end the stream past it, so the server sends none past it. A seed's
part is `SEED_PART` and a row, and a row is as long as its JSON: a body
of 64 MiB bounds no row -- control bytes go out `\u0001`, six bytes for
one, so a put of 23 MB of them was a row of 138 MB of JSON, and `set`s
grow a row past any body. A part a row took past the figure is not sent:
the part's rows are checked against it once it is full (`Part::push`,
once a part, not a row), and the stream ends at it with an `error`
naming the row and a `retry_after` of 300 s (`row_past`), which every
replica waits as it waits a lease's
([native-and-sync.md](native-and-sync.md#answers-held-to-a-figure)).
Sent, every client read 128 MiB of it, ended the stream and opened it
again at its backoff, for good, told only the figure (the review of the
pull request that set the figure). The check costs a comparison a part:
30 rounds of 100 000 rows of about 50 bytes pushed into parts counted
2 698 945 890 instructions retired with it and 2 698 942 046 without
(`time -l`, medians of eight runs each alternated, an M-series Mac), the
same build's middle six runs 49 000 apart. Changes are the rows written past the
stream's cursor, as many as the ring holds, of any width: where their
event would pass the figure they go as a seed in parts of the change
they reach (`Stream::change`, `Told::Past`), counted as an overrun, which
a client lands as one block, as it lands a change -- a block is still
seen whole or not at all. A put of 4 096 rows of 768-dimension vectors is
one change event of 32.8 MB, a quarter of the figure. Rejected: changes in
parts of their own, `more` as a seed's has it, which grow the sync
protocol, and a client from before them would apply each part alone; and
the change's rows read a page at a time into the one event across sends
(the ninth outside review's 81), which bounds the server's memory, not
the event a client holds. The server still writes a change's text before
it knows its length, as it did; past the figure that text is dropped for
the seed. A turn telling a one-row change costs what it did: in process
(`Stream::turn` into a `Vec`, a put before each, 20 000 a round, nine
rounds a run, the first dropped), main's build and this one in twelve
pairs alternated at a 1-minute load of 3 to 4 on an M-series Mac, a median
of 707 ns before and 686 after, the pairs' ratio 0.96, where main's own
runs split in two gave 659 and 738.

### Seeds counted

**Every seed is counted, by why** (`fennec_stream_seeds_total{reason}`,
`sse::Seeded`): `open`, a stream opened with no cursor; `resume`, one
opened at a `since` it could not go on from -- its history no longer holds
it ([replication.md](replication.md#a-streams-history)) -- or one whose
rows must be known to tell its deletions, a scoped token's or one whose
shape reads another collection, seeded at every resume all the same;
`overrun`, the change ring no longer reaching back to a stream's cursor
-- a client resuming after more writes than `--changes` holds among
them -- or a seed's pinned read the writes passed, read again; `image`,
an image a replica adopted under the stream or its seed. Once a seed, as
its first read is picked, and again for each read again the ring or an
image made. The ring's hold bounds the
writes beside a seed, not its time: a seed its client takes slower than
the hold's bound (`HELD_TIMES` the ring's capacity, 262 144 writes at the
default) is sent whole all the same, its first look finds its cursor past
the ring, and it is sent again, round after round, while the writes
outrun the client -- nothing lost, the link and the pins spent, and before
the counter nothing said of it (the seventh outside review, #74). A rising
`overrun` beside steady writes is that client, or `--changes` too small
for the writes. Held by the tests each reason has: `a_short_seed_is_one_event`,
`a_stream_resumed_past_a_lost_tail_is_seeded_again`,
`a_stale_cursor_is_reseeded` and
`a_seed_the_ring_overran_is_read_again_under_the_lock`,
`an_image_adopted_at_a_streams_change_reseeds_it` and
`an_image_adopted_while_a_seed_is_read_is_read_again`. A stream its client
takes nothing of is let go at `stream_write_timeout`, counted as a client's
`write` timeout and its `--max-streams` slot given back
(`a_stream_its_client_takes_nothing_of_is_let_go`).

### An event written once

**A change event is written as one text, its rows' JSON straight into
it** (`sse::change_event`, `api::push_rows_json`), as a seed's part is. The
rows were written into a string of their own (`rows_json`), copied into
the change's (`change_json`) and that into the event's (`event`'s
`format!`): three copies of a block's rows, two alive at once, on every
stream the block was told to (the eighth outside review, #81). An expiry's
change and an `error` event are written so too. Measured as the seeds
above, a stream over 1 000 rows, each op a write (not timed) and the turn
telling it:

| change | time (paired median; control) | instructions an op, the write's among them | allocations | allocated | peak |
| --- | ---: | ---: | ---: | ---: | ---: |
| one row (151 bytes) | 1 000 -> 792 ns (0.791; 1.000) | 37.1-37.9 -> 33.1-33.8 k | 18 -> 13 | 1 446 -> 762 B | 959 -> 646 B |
| a live query's (`where=false&select=id`) | 583 -> 375 ns (0.656; 1.000) | 31.0-31.2 -> 26.7-27.3 k | 13 -> 8 | 468 -> 308 B | 262 -> 186 B |
| 100 rows (8.3 KB) | 31.2 -> 30.3 us (0.969; 1.005) | 2.115 -> 2.090-2.104 M | 325 -> 320 | 89.8 -> 41.0 KB | 55.2 -> 34.0 KB |

With the parts, the seeds counted and the resumed stream's images above,
`fennec-server`'s release binary is the same 7 755 872 bytes, its `__text`
192 bytes more (macOS arm64).

## Connections without a thread

**A connection no thread can be made for is answered 503, as one past the
ceiling is** (`fennec_http::accept`). Every connection is a thread, and past
the system's thread limit -- macOS's 2 048 a process, a cgroup's
`pids.max`, systemd's `TasksMax=`, `ulimit -u` -- `thread::Builder::spawn`
fails and drops the closure it could not run, and the stream inside it
closed with nothing said. Its client had sent its request and read
`Connection reset by peer`; through the router a write fared worse:
written whole, its connection ended before a byte of an answer, which is
what a node that ran it and went down looks like, so `replayable` had it
answered 502, "did not answer", where the node had run nothing (#372 found
it, fennec-shard's test binary at 2 047 threads). Both accept loops, the
node's -- the HTTP endpoint, `--metrics`, a `--dir` node, and with them MCP,
replication and the node's archive streams, which are its paths -- and the
router's, now spawn through `accept::spawn`: the stream goes into the
closure in a `Handed`, whose drop, where the closure never ran, puts it in
a thread-local of the thread that called `spawn` -- which is where std
drops a closure it made no thread for -- for `spawn` to hand back. Safe
where a raw descriptor taken out and made a stream again would not be, and
nothing more on the way: no `try_clone` (a `dup` a connection) and no
allocation. `accept::refuse` answers it on the accepting thread as the
ceiling's refusal is answered, which goes the same way now: 503,
`Retry-After: 1`, `{"error", "retry_after"}`, the CORS headers and
`Fennec-Unserved: no_thread` (or `ceiling`), the router's mark
(`Fennec-Shard: 1`) on its own. A pooled connection has its thread already.

The router passes a node's 503 on as the node's answer, as it passes every
503 that is not a cut's (`forward`) -- once it reads it: it wrote a
request's head and body in two `write`s (`exchange`), and a node that had
answered the connection and closed it before the head arrived had Linux
take the reset its closed socket sent the head back inside the head's own
`write`, the body's then failing EPIPE, unsent, the 503 unread in the
buffer and the write told 502 (CI; in Docker's Linux, three cores beside
six busy loops, 809 and 853 puts of 20 000 through a router, 11 to 37% of
`Pool::send`s, a send in 30 000 idle). Head and body go in one `writev`
now (`http::write_parts`), and a write that fails on a connection made for
the request reads what answer has arrived (`answer_waiting`, a peek, then
the head as any): an answer in before the request went out whole is the
node's to a request it never read whole, so it ran nothing -- a body past
what one `writev` takes meets the reset after its first bytes. Only a
status of 400 or more: a fennec node answers a request it has not read
whole only to refuse it (400, 411, 413, 431, the 503 unserved), never a 2xx
or a 401, reading the whole body before it asks the token or runs a byte,
so a 200 there is a peer claiming what it cannot have done and the request
stays unsent. A failover's cut that meets the head there is a cut of a
request unsent (`unsent_cut`), its last byte never gone out: counted sent
whole, an unkeyed write was told 502 that could go to the new primary. Not
on a pooled connection, whose waiting byte may be no answer of this
request's and whose failure goes on to a fresh one. A write that fails
leaves the request's last byte unsent, though not that its call took none
of its bytes: Linux takes none, and macOS's `dofilewrite` answers EPIPE
with -1 where part of the call went out. Either holds the small write
alone: 0 of 30 000 sends failed under that load with one, the other or
both, and 0 of 40 000 puts through a router with both. A router drops a
node's `Fennec-Unserved` from what it forwards: the router's own
connection was served, and a client of it, the global entry among them,
reads the mark as the router's. A router relaying to a region's routers
(`relay_send`, `call_routers_by`) and the global entry (`judged`'s
`unserved`) send a request a router answered marked on to the next
router, whatever the request -- it never ran there -- that router not
noted as the one that answered last, its 503 the answer only where every
router gives one; taken for any router's answer, a router at its thread
limit kept every request, where a reset of its connection had sent a read
on to the standby beside it. A standby's 409 refusing a `/_shard/` change
is passed over the same way, marked `Fennec-Follows`
([regions.md](regions.md#the-global-entry)): asked after a busy primary
and taken for the answer, it held every later change of the entry's
isolate at the standby.

On a TLS listener ([TLS](#tls)) the refusal is no 503: an answer there is
a handshake's away, and the accepting thread runs none -- a key exchange
and a signature cost it the time of hundreds of accepts, and a client
trickling its `ClientHello` would hold every connection behind it. Nor does
the lingering thread run one for it: one thread doing every refusal's
cryptography is a queue of its own, filling at the moment the process is
out of threads or room. What goes out is `fennec_tls::REFUSAL`, a fatal
`internal_error` alert written in the clear before any handshake -- seven
bytes, non-blocking, the one answer TLS has before keys are agreed --
through the same path (`accept::refuse_tls`, `no_thread`'s `None`): held
and read off by the lingering thread, counted by `reason`, said in the log.
Its client reports the alert ("tlsv1 alert internal error", rustls's
`AlertReceived(InternalError)`) and knows it sent nothing, no application
data going before a handshake ends, so any request may go again, as one
marked `Fennec-Unserved` may. What it cannot carry is `Retry-After`, and
the global entry, to which a Worker's failed `fetch` is any network error,
takes it for a request that may have run: a router behind the entry
fronted over TLS by Cloudflare's edge rather than itself keeps the 503.

The socket is made non-blocking before the write: the accepting thread is
every connection's, and a client that reads nothing must not hold it. The
answer, a few hundred bytes into a new socket's empty send buffer, goes out
whole in one write all the same, and where it would not it is let go of. The
request is not waited for -- the answer does not hang on it -- and the
socket is not closed with the answer either (below). Each is counted --
`fennec_connections_refused_total` and the router's
`fennec_router_connections_refused_total`, by `reason`,
`ceiling` or `no_thread`, the ceiling's counted nowhere before, neither in
`fennec_router_requests_total` -- and one with no thread is said in the log
a minute apart at most by the monotonic clock (a wall clock set back held
it silent), naming the limits to raise, its peer looked up only then and
the line carrying the answer's request id; one whose stream a std would
not give back -- none does -- is counted and said as well, closed
unanswered, and a debug build's assertion. `FennecNoThreadForConnection`
pages on any, since the process's other threads, a router's lease grants
among them, meet the same limit; a scrape is a connection too, so `up`
falls to 0 beside it.

A refusal was closed with its answer, what had arrived read off first, up
to 64 KiB, so the close was no reset for a request already in. A request
still on its way met a socket that was gone, and one arriving between the
read and the close was unread at it: each system answered both with a
reset (Linux's `TCPAbortOnData` and `TCPAbortOnClose`). A client writing
its request in one `write` read the answer before it all the same, both
systems handing a socket's received bytes over before its error -- but not
always on macOS, where a client writing 200 us after its connect read the
reset before the answer 58 times in 116 247 refusals. A client writing its
head and body apart -- Python's `http.client`, and with it `requests` and
every library on `urllib3` -- had the reset come back between the two, the
body's `write` failed `EPIPE`, and it reported the connection broken
without reading the 503 waiting for it. A review counted 3 343 resets and
130 503s in some 36 000 requests from 300 clients against a `--dir` node
at `--max-connections 100`. Reproduced with 300 `http.client` threads for
10 s, a `get` each, against such a node: on Linux (Docker, three cores)
16 376 refusals were read as 1 356 503s, 14 999 broken pipes and 21
resets, beside 12 400 `TCPAbortOnData` and 30 `TCPAbortOnClose` (another
run: 26 016 as 2 968, 23 026 and 22); on macOS 40 194 as 3 732, 36 361
and 101; through a router at its own ceiling of 100, `put`s, 19 467 as
918, 18 529 and 20. A Rust client writing head and body 200 us apart,
reconnecting 5 ms after each 503, had 498 bodies fail `EPIPE` in 125 911
refusals on macOS and 692 (`EPIPE`, `ECONNRESET`) in 110 796 on Linux. A
router in front of the node at its ceiling read every refusal the node
sent it, before and now: its one `writev`, and the answer read after a
failed write, already held it -- no 502 in runs of 1 107 to 69 677
refused requests, on macOS and on Linux beside six busy loops, but where
macOS ran out of ports (`EADDRNOTAVAIL` dialling the node), a 502 the
router answers for a request it never sent. Run such loads inside a Linux
container, its own network namespace and ports: on the host's loopback
the refused connections' 16 000 sockets in `TIME_WAIT` held macOS's whole
ephemeral range (49152-65535, `TIME_WAIT` 30 s), and every other
connection the machine made failed with them.

Now `refuse` shuts the socket's writing after the answer -- the client
reads the answer and its end -- and hands the stream to the process's one
lingering thread (`accept::linger`, `hold`), which reads off what arrives
until the client ends or resets the connection, then closes it: nothing
unread, the client gone, no reset is sent. A client that does neither is
held 2 s (`LINGER`), and read off up to 1 MiB (`LINGER_DRAIN`), past which
a body still coming meets the reset, after the answer, as a body past what
one `writev` takes met it for the router. std has no `poll`, so the thread
reads each held socket again after a pause doubling from 1 ms to 64 ms
(`FIRST_LOOK`, `LONGEST_LOOK`) -- a client that reads its answer ends the
connection within a look or two -- and waits on a condition variable while
it holds none. It is made as an accept loop starts (`accept::ready`), so a
process at its thread limit has it for the refusals it can make no thread
for; where it could not be made, a refusal is closed as before, and so is
one whose answer did not go out whole. At most 512 are handed over or held
(`LINGERING`, `HOLDING`), a descriptor each, or a quarter of the
descriptors the process may open where that is fewer (`most_held`, the
soft `RLIMIT_NOFILE`, read once: macOS gives a process 256 unless raised, a
Linux shell 1 024), so clients that never end their connections cost 512
descriptors for 2 s, not the process's limit; past that a refusal is closed
at once, as before (`refuse_at_once`). The deploy kit's units count the
512 in their `LimitNOFILE`.
In the same runs: on Linux 13 406 refusals read as 13 406 503s and nothing
else, `TCPAbortOnData` and `TCPAbortOnClose` 0 (another run: 22 424 of
22 424); on macOS 32 063 of 32 063; through the router at its ceiling
15 789 of 15 789; the Rust client's split writes failed none of 117 073
(macOS) and of 53 821 (Linux, beside six busy loops). The held connections
peaked at 199 to 206 under `http.client` clients, whose threads end a
connection slowly; the Rust client's 300 threads beside six busy loops on
three cores held up to 417, and in one run passed 512 for 136 refusals of
59 627, the throttled cgroup running the lingering thread rarely -- those
closed as before, no client of them reading a reset. Held to 256 by a
container's 1 024 descriptors, the `http.client` clients read 13 714 of
13 714 refusals, as at 512 (11 075 of 11 075).

The listen queue is the other place a refused connection was lost. std's
`TcpListener::bind` asks 128, and the Rust client's reconnecting threads
overflowed it on Linux 451 to 961 times an 8 s run (`ListenOverflows`):
Linux drops the handshake's last segment and the client's request with it,
and the client sends both again after a retransmission's wait. Not a
reset -- Linux sends one there only under `tcp_abort_on_overflow` -- but a
wait before the 503. Both accept loops listen again with a queue of 1 024
(`accept::widen`), which each system holds to its own ceiling:
`net.core.somaxconn`, 4 096 on Linux since 5.4, and `kern.ipc.somaxconn`,
128 on macOS, where nothing changes unless it is raised. The same runs
overflowed it none. Winsock answers a second `listen` with success and
leaves the queue as it was, as its page says: of 300 connections made at
once to a listener nothing accepts, 128 or 129 were queued behind std's
`listen` and one more after a second one of 1 024 on the runner (fennec-server's
`tests/windows.rs`, [windows.md](windows.md#7-what-else-windows-differs-in)),
so `widen` listens again on Unix alone and a Windows listener keeps std's
128. A flood past the queue is the kernel's to answer
(SYN cookies). What remains a reset: past 512 held, a refusal with no
lingering thread or whose answer did not go out whole, a body past 1 MiB
or a client still writing after 2 s -- and a node from before this, in a
rolling upgrade, closes every refusal at once, which the router's one
`writev` and its read after a failed write still answer.

A test makes the next spawns fail (`Server::fail_spawns`,
`Router::fail_spawns`, `#[doc(hidden)]`) by asking for a stack of 2 EiB,
which no address space maps: macOS, glibc and musl each refused 2^50 to
2^62 with EAGAIN, the error at the thread limit, where 2^46 was mapped;
reaching the real limit would fail every other test's threads in the
process. A connection pays one relaxed load for it. fennec-http's
`a_connection_with_no_thread_is_answered_503_and_told_when_to_come_back`,
fennec-shard's `no_thread.rs` -- a write through the router answered the
node's 503 and not run, where it was a 502; the router's own; a relay
asking the region's next router -- `upstream`'s
`a_node_refusing_a_connection_as_it_takes_it_is_answered_by_its_refusal`
(2 000 sends to a stand-in node that closes each refusal at once,
`accept::refuse_at_once`, `#[doc(hidden)]`: with both of the router's
fixes taken out it failed 10 runs of 10 on Linux beside six busy loops,
with either alone none of 5; a stand-in holding its refusals, `refuse`,
resets nothing, and passed with both out) and
`an_answer_in_before_the_body_went_out_whole_is_the_answer` (64 MiB,
failing without the read after the write), `entry.test.js`'s router that
refused the connection passed over, and `accept`'s unit tests -- the
stream given back; an end, not a reset, after the answer, held and closed
at once, the latter failing without the accepting thread's read off: 10
of 10 on Linux, `EPIPE` left after the end the shut writing sent first,
and every run on macOS, `ECONNRESET` after the answer -- each fail with
its part taken out. So do `accept`'s
`a_request_after_the_refusal_is_read_off_not_reset`, fennec-http's
`a_request_written_after_the_ceilings_refusal_is_read_off_not_reset` and
fennec-shard's
`a_request_written_after_the_routers_refusal_is_read_off_not_reset`:
three refused connections each, read to the answer's end -- where the
refusal closed the socket, it had closed it by then -- then written a
head and a 512 KiB body apart and ended, each over when it has no peer,
its end acknowledged or reset, and then asked for the error a reset
leaves (`take_error`). The body is larger than a send buffer, macOS's
128 KiB and Linux's first 16 KiB, so written to a socket that is gone its
`write` waits for room that never comes and the reset ends it: closed
with the answer, the first connection failed every run on both systems,
`EPIPE` or `ECONNRESET`. A body that fit failed on Linux each time and on
macOS 136 to 350 times in 1 000 connections, the reset taken in as it
came -- a thousand connections a test, which no test should open on a
host. A test waits for no time: the connection's end comes either way.
The counts by reason, a delta of one each and none of
the other, are `refused_counts.rs`'s in fennec-http and fennec-shard, each a
`[[test]]` of its own, the count being the process's.

In ABBA turns against main at loads of 1.95-2.97, the machine moving
between two modes run by run on either build, the accept loop alone
changed: `make requests-bench`, three quartets, every figure inside the
runs' spread, no request's path having changed -- a row by id 0.022 ms p50
against 0.0235 (0.022-0.025 and 0.020-0.025), eight clients 146.1k a
second against 136.2k (133.7-147.3k and 133.3-148.7k), a put 0.023 ms
either way and 128.3k against 123.1k (118.2-130.9k and 119.3-128.5k).
Both benches keep their connection alive, so they meet the accept loop
once: a connection a request -- connect, `GET /`, read to the close, 5 000
a turn, three ABBA quartets from one process -- took 75.55 us p50 against
75.95 (74.7-77.1 and 73.2-76.4). With the router's one `writev` and the
mark, `make shard-bench ARGS=latency`, six quartets at loads of 2.5-2.97:
a request through the router 42.2 us p50 against 42.1 (42.0-42.6 and
39.5-42.4; the quartets' differences 0 to +0.3 us, one +1.55 over main's
39.5), the node asked directly 20.1 against 20.6 (19.8-21.6 and
20.2-21.6), so the added p50 read 22.05 against 21.1 -- the node's move,
whose path did not change, not the router's; a `GET`'s head went in one
`write` before as well, its empty body writing nothing. `fennec-server`'s
`__text` grew 4 032 bytes and `fennec-shard`'s 6 720 (aarch64-apple-darwin):
`refuse`, `no_thread`, its lines and the family, the relays' and the
early answer's code. Nothing below `fennec-http` changed, and the browser
module is the same to the byte.

The lingering thread and the wider queue touch no served connection: a
loop's start makes the thread and listens again, and a refusal shuts the
socket's writing and hands it over where it read and closed. In ABBA
turns against main under the ceiling, 5 s each, three quartets in Docker's
Linux on three cores: 32 clients kept alive, `get`s, 230.3-246.4k a second
against 196.1-243.4k, p50 27-29 us against 20-29; a connection a request,
eight clients, 15 868-16 084 a second against 14 635-16 233 in the first
two quartets (the third slowed both, 8 614 and 13 890 against 9 212 and
15 735), p50 296-300 us against 293-303. On macOS, 32 clients kept alive at
loads of 6.6 to 16: 124.1-165.2k against 131.6-158.7k, p50 115-201 us
against 132-225. `fennec-server`'s `__text` grew 5 632 bytes and
`fennec-shard`'s 5 632 (aarch64-apple-darwin): `linger`, `hold`, `ready`,
`most_held` and `widen`; a refusal reads the descriptor limit once.

**A connection's place under the ceiling is given back by a drop.** The
count `--max-connections` reads was taken as a connection was accepted
and given back by a line after its work in the closure its thread ran
(`counter.fetch_sub`, the router's `live.fetch_sub`). A panic on that
thread -- `fennec-server`'s `release` profile unwinds a connection's thread
alone, the process going on ([crates.md](crates.md#profiles)) -- skipped
the line: the place was kept for good, and once as many connections had
panicked as the ceiling allows, every connection after was refused 503.
Now the place is an `accept::Slot`, taken by `Slot::take` -- the same two
atomic operations a refusal took, the count's `Arc` cloned only for one
admitted, as before -- and given back by its drop: bound in
`serve_connection` (the router's `connection`) after the socket, so it is
given back before the socket closes on every way out, a panic's unwinding
too, and a client that saw its connection close finds its place free;
dropped with the closure where no thread is made for it, which replaces
the accepting thread's own `fetch_sub` there. Every other count taken
around a connection was a guard already -- `fennec_connections`
(`metrics::Connection`), a tenant's requests, streams and held writes
(`quota::Slot`), a subscription's place (`sse`'s `StreamSlot`), the TLS
connections the shutdown ends (`conn`'s open list, forgotten in
`Secured`'s drop) -- but for a held request's: `fennec_held_requests` and
what a shutdown waits for are an `Answering` now, and a held request a
panic unwinds leaves its group as `Ticket`'s drop
([waits.md](waits.md#fennec-wait)). `server.rs`'s
`a_connection_whose_handling_panics_gives_its_slot_back` -- five
connections at a ceiling of one, each panicking in a hook as its write
lands, each closed unanswered, then a request answered 200 -- failed at
its second connection, a 503, with the drop skipped on unwinding, and
`accept`'s `a_slot_is_given_back_however_its_thread_ends` holds the slot
served, unwound and never spawned. A request pays nothing for it: the
guard is a connection's, and `make instr-compare EXAMPLE=replays` against
main read a `put` through `handle` -30.8 instructions (-0.14%, SE 43.1)
and a keyed one +58.7 (+0.07%, SE 65.5), each inside two standard errors.
With the archive's round file ([replication.md](replication.md#replication),
*A round's own file*) `fennec-server`'s `__text` grew 832 bytes and
`fennec-shard`'s 1 024 (aarch64-apple-darwin): the slot's moves and
drops, the held request's, the sweep and its line.

**A file's server counts a subscription apart, under `--http-max-streams`
alone.** `Config::max_streams` said so from the first commit -- "sharing a
single ceiling would let `max_connections` subscribers close the server to
ordinary requests" -- and the server reference too, but a stream kept its
connection's `Slot` for its whole life beside its `StreamSlot`, in every
release from 0.1.0 to 0.2.0: the two ceilings were one, a default server's
64 subscribers held 64 of its 100 connections, and in the P6 soak a
primary's 64 subscriptions, 32 workers and its replica's stream held 97, its
status probes, each on a connection of its own, refused 503 `too many
connections`. Now `serve_connection` hands a file's server's subscription
its slot by value (`sse::serve`'s `connection`), which drops it once
`Hub::reserve` gave the stream its own place, before the `Fennec-After`
wait and the head: a value moved in goes back once whichever way the
stream ends -- a refusal's return, a panic's unwinding -- never twice, and
before the socket closes, which `serve_connection` holds still. A
subscription refused at `--http-max-streams` held its connection alone,
given back as it ends. A server's threads are `--max-connections` and
`--http-max-streams` at most -- where `--http-max-streams` bounds them: at
0 (unlimited, through the flag or `Config { max_streams: 0 }`) `Hub::reserve`
refuses none, so a stream keeps its slot (`serve_connection`'s
`cfg.max_streams > 0` guard), or its threads would be under no ceiling at
all, where `--max-connections` bounded them before
(`an_unbounded_stream_stays_under_the_connection_ceiling`). A tenant node's
stream keeps its slot, as the
docs said of a node: `--http-max-streams` is each tenant's hub's, so
handed back the node's threads were the connections and 64 for every
tenant, which no flag bounds, where `--max-connections` is the bound every
tenant shares, its quarter a tenant's default `streams` quota
([quotas.md](quotas.md#tenant-quotas)) and the regions' alert reading
`fennec_connections` against it. The other connections that last are
connections on either server, as their docs say: a replica's or an
archiver's stream ([replication.md](replication.md#a-nodes-archive)), a
`/_changes` wait and a held write (`Fennec-Wait`, 30 s at most each,
[waits.md](waits.md#fennec-wait)); MCP opens no stream (`GET /_mcp` is
405). `fennec_connections` still counts every connection open, a
subscription too: on a file's server it may pass `--max-connections` by the
streams, which the monitoring page says; no metric was renamed.
`server.rs`'s `subscriptions_are_counted_apart_from_connections` (two
streams at a ceiling of two, then two connections kept alive and a third
refused), `the_stream_ceiling_refuses_past_it`,
`a_subscriptions_end_gives_its_stream_slot_back` and
`a_panic_in_a_stream_gives_back_what_it_holds` (a shape's function
panicking on the row a write brings) hold it, each ceiling read exactly
after, which a slot given back twice would have moved; `tenants.rs`'s
`a_tenants_stream_is_one_of_the_nodes_connections` holds the node's. A
request pays nothing: the slot moves at a connection's start and a
stream's, outside the loop a request runs. `fennec-server`'s `__text` grew
320 bytes (aarch64-apple-darwin), its file not at all.

**A tenant's stream is held to its quota of streams, not to
`--http-max-streams` besides.** On a node `--http-max-streams` is each
tenant's hub's, and a tenant's stream was held to it after its quota: a
plan's quota of 160 streams, the router's `PUT /_shard/tenants/<t>/quota`,
was taken and could not be reached, the 65th stream refused 503 `too many
subscriptions`, the node's, rather than the quota's 429 (the Rookery and
Wickfen spikes, a room of 60 people at two streams each). The quota is the
bound a node's tenants are sized by -- its own, else
`--tenant-max-streams`, else a quarter of `--max-connections`
([quotas.md](quotas.md#tenant-quotas)) -- and a tenant's stream keeps its
place under `--max-connections`, the bound on every tenant's threads: the
hub's 64 bounded no thread those two did not, and only ever cut a quota
above it. So `serve_connection` hands `sse::serve` the hub's `ceiling`:
none where the tenant's quota slot counts the stream (`quota::Slot::
counts`), `--http-max-streams` where its quota bounds no stream -- set to 0
for it, or a node with `--max-connections 0` and no `--tenant-max-streams`
-- as on a file's server. Refusing such a quota at placement instead,
naming the node's flag, would have had an operator raise
`--http-max-streams` on every node to sell a plan, and lifted the bound of
every tenant without one with it. On a default node nothing changes: a
quarter of 100 connections is 25 streams, under the hub's 64; a node with
`--max-connections` past 256 and no `--tenant-max-streams` lets a tenant
reach its quarter, which the quota's own rule meant it to. The choice is
made once a stream, as it opens, not on a request's path.
`quotas.rs`'s `a_tenant_s_quota_of_streams_is_reached_past_the_node_s_max_streams`
holds it: four streams at a quota of four under a hub of two, the fifth
the quota's 429, and a tenant with no quota refused the hub's 503 at its
third.

## A body's ceiling

**A body is held to the ceiling its head earns** (`body_ceiling`,
`http::read_head`, `http::Head::body`, `admin::is_import`,
`admin::carries`). A request is read in two steps: its head, the framing
judged with it (`chunked_framing`, a `Content-Length` parsed), then its
body, to a ceiling the head is judged to earn before a byte of the body is
read. Every request's is `max_body`, 64 MiB, but one: a tenant node with
`--admin-token` reads an image's import, `PUT /_admin/tenants/<t>/file`,
to `max_import`, 1 GiB, where its `Authorization` carries the admin token
-- compared in constant time as `admin::handle` compares it, the route read
off the path as `handle` routes it, `//_admin/tenants/x/file` too, with
nothing allocated. An import carrying another token, or none, is refused
from its head with the 401 its route answers (`WWW-Authenticate: Bearer`),
logged and waited out as every refusal of a token is (`audit::http`; by
the router's client where the router forwarded it), a trace as it was
when its body was read first (`trace::begin` and `end` around the wait,
as `route_tenant`'s refusals have theirs), and its connection ended as a
refused one is (`accept::end_refused`): its body is never read. The node's
OpenAPI document says so in its description: a body past 64 MiB is 413,
by its length before a byte of it is read, chunked at the chunk passing
it, and the import reads to 1 GiB only carrying the admin token -- the
413 is the `default` refusal every operation lists, the import's 401 its
own, and neither says when it comes.

Before, a node with an admin token read every request's body to the larger
ceiling, from any peer, before its path was looked at, and `route_tenant`
refused a data request past `max_body` only once it had it whole: a body
of a gibibyte a request, a hundred connections at once, from a peer with
no token at all. Memory was taken only as bytes came -- a length's
`vec![0; len]` is the system's zero pages, a chunked body grows a step of
64 KiB at a time ([chunked bodies](#chunked-bodies)) -- so the peer paid
for each byte in bandwidth; but SECURITY.md promises a body bounded by
`max_body` before it is read, and two tests wrote the old reading down
(`tests/audit.rs`'s "read whole, and refused before its token is looked
at", `tests/tenants.rs`'s chunked statement "read whole and refused").
Now a body past `max_body` is 413 from its head -- by its length before a
byte of it is read, chunked at the size that would pass it -- `/_admin/`'s
other routes with the token among them, which read to the import's
ceiling before. `only_an_import_carrying_the_admin_token_is_read_past_the_data_ceiling`
declares a gibibyte, by its length and in one chunk, sends 64 KiB of it
with no token, a guess and the token without `Bearer`, and reads each
401 (against the old reading it waited out its 20 s read); holds every
other route past `max_body` by a byte to 413 from its head; and installs
an image past `max_body` carrying the token, by its length and chunked, as
a tenant that answers. `tests/audit.rs` sends the import a guess, the
node's data token and a tenant's JWT -- the last two good where they
belong -- each declaring the import's ceiling with 2 KiB of it sent, and
holds each to a 401 answered with its body unread and counted, the next
refusal waiting twice as long; and the token read past `max_body`.
fennec-server's `tests/tracing.rs` holds the refused import to its span:
its route, the client's parent, 401, and the wait inside it.
`route_tenant`'s and `admin_query`'s checks after the read, which no body
past `max_body` reaches now, are gone.

Left as it was: a move across regions sends the image to the receiving
region's router (`PUT /_shard/tenants/<t>/file`, `region::move_across`),
which reads every request to its `--max-body`, 64 MiB by default, so an
image past it moves within a region but not across one without raising
that router's ceiling for every route.

Rejected: a ceiling by route alone, the import's for any `PUT
.../file`, which leaves the gibibyte to whoever names the path; and the
token looked at after the body, as before, which is the hole. A new route
reading past `max_body` is judged in `body_ceiling`, from its head, never
by a ceiling raised for every request and refused after.

What it costs a request: `read_request` is `read_head` and `Head::body`
now, the same work in another order -- the framing judged and the
`Request` built before the body is read, the body moved into it after --
and `body_ceiling` asks a node's request its method alone unless it is a
`PUT`, whose path it walks with nothing allocated. `served.rs` (`make
instr-compare EXAMPLE=served`) counts a request through a served
connection, read off a socket and answered on it, where `replays.rs` and
`rows.rs` count `handle` alone.

Instruction counts, `make instr-compare EXAMPLE=served` (`BIN` main's
`served`, built from origin/main f104d32e with this branch's `served.rs`
copied in, against this branch's; 8 re-signed identities a build, 7 rounds,
each run started under a 1-minute load of 4, macOS arm64, rustc 1.99.1),
instructions a request, the mean of each build's 8 identities' medians:

| mode | main | this branch | difference | SE | |
|---|---|---|---|---|---|
| `file` | 128 702.0 | 129 117.4 | +415.4 (+0.32%) | 304.1 | inside 2 SE |
| `node` | 135 693.2 | 135 700.2 | +6.9 (+0.01%) | 205.3 | inside 2 SE |
| `put` | 154 821.4 | 154 936.4 | +115.0 (+0.07%) | 188.5 | inside 2 SE |
| `pipelined` | 74 136.9 | 74 383.1 | +246.1 (+0.33%) | 181.7 | inside 2 SE |

Every difference is inside 2 standard errors, so none reads as a change
the method can tell from its noise; the bound it can see is about 2 SE,
±363 to ±608 instructions a request, the same order as the 500 the
method's rule names.

## A body's values

**A body reads into at most `max_values` values** (`Config::max_values`,
`fennec_core::engine::Values`, `read_on`, `api::past_values`; decision
197.4). [A body's ceiling](#a-bodys-ceiling) bounds the bytes a request
sends, not what reading them makes: a JSON value is a 32-byte `Value` and
`0,` is two bytes of text, so a body within 64 MiB read into sixteen times
its length, and more where a tree was copied. On origin/main e203d87e4,
fennec-server in Docker under a 3 GiB cap, a fresh process a case, its
`VmHWM` read after the answer, a 64 MiB body of `[0,0,..]` (33.5 M values)
peaked at:

| route | peak |
|---|---|
| `/query`, the zeros as parameters | 1 116 740 kB, answered 200 |
| `/query`, one list parameter `[[0,..]]` | 2 163 800 kB |
| `/batch`, 64 lines of them | 1 132 620 kB, answered 200 |
| REST `POST /t`, a `json` field holding them | OOM-killed at 3 GiB |
| MCP `query`, `write`, `write` of a list parameter | OOM-killed at 3 GiB |

A hundred such requests at once, which `--max-connections` lets in, is no
server's memory.

### The count

Each run of a request reads into one budget on its thread, installed at
the top of `serve_connection`'s `run` (`values`), and around the routes
answered before it that read a body: a node's `/_admin/` routes
(`route_tenant`, a tenant's `/_admin/tenants/<t>/query` among them) and
`/_changes` (a consumer's `since`). It is never held over a stream, whose
thread reads on for as long as the stream lasts and would spend it. The
budget is 4 194 304 (`4 << 20`, `fennec_http::MAX_VALUES`) by
default, one value for every 16 bytes of `max_body`'s 64 MiB, 128 MiB of
32-byte values. It is counted down at the hooks the browser module already
asks its memory reserve at (`engine/room.rs`): natively `read_on` is a
thread-local countdown, `u64::MAX` on a thread handed none, and refuses at
0 in words beginning `PAST_VALUES` (`the body reads into more than 4194304
values, the ceiling is 4194304`).

- JSON: the value at the top of a text (`parse`, `parse_json`, a
  parameter read again, `exact_params`), each element of a list and each
  member of a document (`parse_array_at`, `array_at_places`,
  `parse_members`: `[[],[],..]` is a value an element), each document of a
  list of them a REST write sends (`parse_documents_json`: `[{},{},..]`
  was 22 M empty rows from 64 MiB, read in 607 MB with nothing charged,
  until a review found it), each number of a
  list `exact_numbers` reads as written, and a vector's `f32`s one for
  every eight (`numbers`), an `f32` an eighth of a `Value`.
- FennecQL: every token the lexer pushes (`room`), every expression the
  parser reads (`Parser::expr`), a vector literal's `f32`s one for every
  eight (`numbers_at`) -- one for every two where a long `put`'s text keeps
  each number as written too (`Kept`, eight bytes more, which a `json`
  field then takes as a `Value` each, `read_listed`) -- and a list read as
  written a value a number (`values_at`).
- A quick reading of a list that gives it up -- a string among the
  numbers, a rounding a whole `f32` would hide -- gives back what it charged
  (`Charged`, on every way out by its drop), and the general reading
  charges each element once: without it a mixed list was charged twice.

The countdown is asked seldom, where its cost was the measure
(below): a list's elements and a document's members sixty-four at a time,
by the low bits of the length the `Vec` keeps anyway, the rest at its end
(`owed`, `owed_rest`); a text's tokens and expressions sixteen ahead, so a
text is charged up to fifteen of each more than it holds; a quick list's
numbers sixteen values at a time (`Charged::every`, `rest`). The count is
exact for JSON -- `n` values read, the `n + 1`th refused -- and a refusal
comes at most sixty-three elements of a list late, a list's own memory
then at most that past the budget.

One budget covers what the run reads, never reset inside it, since both
trees are held at once where a thing is read twice: `/batch`'s every line
(`parse_batch` holds them all), an MCP message and the `/query` its tool
sends with the arguments written back out (`write_served`, `query`,
`write_local`) -- so a tool's arguments count twice.

A `/query` parameter read again as written, a `json` field's list, gives
back what its first, quick reading charged before it is read again
(`api::read_again`, by `json::charged` of the value it replaces): counted
once, as the one reading as written a warm request makes of it at once.
Charged twice, a text's first request -- no hint left yet in the parse
cache (`exactly_in`) -- was refused from about half the budget where the
same body was taken once a smaller request had left the hint: the count
was the cache's, not the request's, and a client does not send a 413
again. Both readings are held for the moment the second is made, the first
a vector at an eighth of a value a number. `json::charged` is what a
reading charged at most -- a vector the general reading made of a list had
each number charged -- so a give-back never passes what was charged. A
statement's text the parse cache holds is charged when it is parsed, not
when the cache hands it over: what a request reads into is what it makes,
and a hit makes nothing. A held write's every run (`Fennec-Wait`,
`rate::again(&run)`) reads its body again into a budget of its own: one
budget a request refused the second run of a write that fit.

What the engine reads of its own reads into none: a named statement's
stored text, read again at an open, an adoption, a replica's apply and its
own definition (`fennec_ql::stored_definition`, under `Values::unbounded`),
so no read refuses what a write took, and no stored statement is refused
inside a larger request. A thread a request does not run on -- a replica's
apply, an archive, a schedule, the shell, the native library -- is handed
no budget and refused nothing.

The router's query across tenants (`POST /_shard/query`) reads its body
into a budget of its own (`fanout::Limits::max_values`, the same
`MAX_VALUES`): its `params` are read whole there to know they read, before
they go to every node as they came, and past it the query is 413 before a
tenant is asked. The router's other bodies are an admin's small requests
and its nodes' answers, read whole.

The browser module's `read_on` is the
reserve's, as it was: the countdown is `cfg`'d out of it, and the module
grows nothing.

### The refusal

413, as a body past `max_body` is (`api::status_of`, by the words'
beginning, beside `RUNS_WAIT`'s 429): nothing has run, so nothing is
written and no `Idempotency-Key` keeps the answer -- sent again with what
fits under the same key, the write is made. A refusal by the request's own
size waits for no fsync of another's write (`api::refusal_read` answers
false before it would read the body again, into no budget at all). The
parse's words are passed through as they are (`api::unparsed`), where every
other parse error is worded `query error: ...` again; a `/batch` line's
refusal ends `(batch line N)` rather than beginning with it. An MCP message
past it is a 413 whose body is a JSON-RPC error, `-32600` beside the other
refusals of a message; a tool whose `/query` passes it is the tool's 413
(`Outcome::Refused`), as rows past `--mcp-max-rows` are. A webhook's event
past it is 413 too (`hooks.rs`, `tenant_hooks::object`), where any other
body that is no JSON object is 400.

Held by fennec-http's `tests/values.rs` (`/query` read to the value and
refused at the next, `/batch` across lines naming the line, a REST `json`
document, a `put` text and a statement's literal list refused with no
write and no key kept, a held write woken and run again within a budget
that one budget a request would have refused, a named statement whose
stored text read again in a budget would have broken, a list of empty
documents, a `json` field's parameter its text's first request reads twice
taken as a warm one is, a consumer's body and a node's
`/_admin/tenants/<t>/query`), fennec-shard's
`a_request_says_each_thing_once_and_nothing_else`,
`mcp::a_message_past_the_budget_of_values_is_413`, `api::tests`'
`values_past_the_budget_are_413_and_read_nothing_of_the_database`,
fennec-core's `json::tests::a_budget_*`, `documents_are_a_value_each` and
`charged_is_what_the_reading_charged`, fennec-ql's `tests/values.rs`, and
the `json` fuzz target, which reads every input under a budget of 16 too
and holds it to what it reads with none, or to the budget's refusal, and
what it read within the budget to the values it holds (`json::charged`):
a reader making values it never charged, as the documents were, fails it.

### MCP's copies

A tool's `params` are borrowed from its arguments (`tools::params`), and
`query_body` and `query` write them from the slice (`params_into`), where
each made a `Value::List` copy to write. At 16 MB of `[0,..]` (8.0 M
values), measured with the decision: `write` 787 -> 538 MB, `write` of a
list parameter 1 286 -> 1 038 MB; `query` stays at 787 MB. Its pin copies
nothing (`Database::pin` takes `&[Value]`): what `query` holds is the
message's tree and the tree its `/query` reads, which the budget charges
twice.

### What it costs

Parsing alone, `vbench` (a crate in the author's scratch, not the
repository's) over the readers as a server calls them, built twice with the
workspace's release profile against origin/main e842749f6 and this branch,
four re-signed identities of each binary (macOS 26's allocator moves with a
binary's identity), interleaved, two rounds, the minimum of 11 runs each,
the mean over identities ± its standard error; macOS arm64, rustc 1.100.0,
a 1-minute load of 1.7 on an otherwise idle machine:

| what is read | main | this branch | difference |
|---|---|---|---|
| `[0,0,..]` as parameters, 100 000 values | 12.48 ns/value | 13.21 | +0.74 (+5.9%) |
| the same as a `/query` body (`api::parse_query`) | 12.48 ns/value | 13.22 | +0.74 (+5.9%) |
| 1 000 documents of a 1 536-float vector, one parameter | 33.26 ns/value | 33.90 | +0.64 (+1.9%) |
| 10 000 documents of 1 KiB, one parameter | 536.9 ns/document | 537.7 | +0.8 (+0.2%) |
| a small `/query` body, `get t where id = $1`, `[42]` | 241.4 ns/body | 245.1 | +3.7 (+1.5%) |
| a `put` text of 1 000 rows, 4 fields each (`parse_one`) | 688.3 ns/row | 705.9 | +17.6 (+2.6%) |
| a `put` text's vector literal of 100 000 zeros | 4.56 ns/value | 4.93 | +0.36 (+8.0%) |

Every standard error is under 1% of its difference; a copy of main's binary
re-signed as a control read within 0.02 ns a value of it. The decision
accepted about +0.8 ns a value and +7 ns a small body, measured with a
countdown in `parse_value_at`. Asked once a value, the thread-local -- a
call on macOS -- cost +1.24 ns a value on `[0,0,..]` (+10%) and +7.4 ns a
small body here; a counter of its own, charging sixteen at a time, +1.0
and +5.4; the length's low bits, +0.74 and +3.7. Charging a list once at
its end alone cost +0.3 -- what the loop's test costs is most of the rest
-- but bounds nothing while one list grows, so it was not kept.

The review's fixes cost one test of a list's length a document of a list
(`owed`), counted in instructions retired (macOS `/usr/bin/time -l`), which
another agent's load beside the count does not move: 100 000 empty
documents 262.27 -> 265.30 instructions a document (+1.2%), 10 000
documents of four members 5 535 -> 5 537 (a re-signed copy of the same
build read 5 550), a lone document and `[0,..]` as parameters the same.
`api::read_again` runs only where a parameter is read again. Size,
`__TEXT,__text`: fennec-server +1 408 bytes, fennec-shard +1 216, the
router now linking the budget's guard.

The figures above are the readers' alone. Installing the budget and giving
the thread its own back is a cost of every request, outside
`fennec_http::handle`, so CI's `perf` jobs, which call it, do not see it. An
independent check of the branch did, with a harness of its own that installs
the budget as `run` does (`get t where id = $1` over 10 000 rows, 16 800
instructions and 1.0 us a request through `handle`): +110 instructions
(+0.65%). Single-stepped, one request (macOS arm64; the allocator's share,
which follows a binary's identity, left out) was 115 instructions over
main's: 33 the install and the restore, 35 the two readers', 47 inside
`_tlv_get_addr`, a call a lookup of a thread-local on macOS, where Linux
reads a register. The values left and the ceiling the refusal names were a
thread-local each, so four of the six lookups were the install's and the
restore's. In one (`Budget`) each finds it once: 83 instructions over
main's, 20 of them the install and the restore, 28 inside the lookups.
Counted over a run (six re-signed identities a build, 10 sweeps, the mean of
two builds of each code and its standard error, the second holding one
function more as a control of the layout):

| a request through `handle`, the budget installed | main | two thread-locals | one |
|---|---|---|---|
| `/query` by key, the server's token | 16 821 instructions | +130 ± 27 | +54 ± 29 (+0.3%) |
| `GET /t?id=eq.N`, the server's token | 21 888 | +86 ± 33 | +40 ± 34 |
| `/query` by key, a scoped token | 26 819 | +110 ± 29 | +85 ± 25 |
| `GET /t?id=eq.N`, a scoped token | 27 623 | +81 ± 32 | +53 ± 42 |

In time the two are not told apart: +11.3 ± 2.9 and +13.4 ± 3.2 ns on
the first row's 999 ns, where the check found a rebuild alone to move a
build by up to 10 ns. The ceiling is not left to the `Config` instead: the
refusal is worded under `json.rs`, the lexer and the parser, which are
handed none.

### What a bulk loader meets

The bound narrows the largest honest request of small documents. A body
reaches 4 194 304 values before 64 MiB where a value takes under 16 bytes of
it: a document of four members is five values in a list (`POST /<name>`, or
the one parameter of `put <name> $1`), 838 860 of them a request -- a 49 MB
body of 1.2 M documents of 41 bytes, 201 on main in 0.95 s at a 1 252 MB
peak, is 413 in 0.28 s at 329 MB with nothing written -- and twenty-six as a
client's builder writes an `insert`, `{id: $1, name: $2, ..}`: eighteen
tokens, four expressions and four parameters, 161 000 a request. The owner
accepted a loader that splits, and the HTTP reference's *Bulk loads over
HTTP* says at what. Every official client sends the list it is handed as
one request and splits none. LangChain's and LlamaIndex's `add` write an
embedding a document, whose bytes come first: `add_texts` of 32 floats and
an empty text was taken under a budget of its body's bytes divided by 16
(at 8 floats, and at 16 with no text, it was not). `fennec import` and
`fennec-server --follow` read rows and write the database in their own
process, on threads handed no budget, 2 000 rows or 16 MiB a `put`
(`fennec_import::DEFAULT_BATCH`, `BATCH_BYTES`).

What it bounds, the decision's harness again (fennec-server built by the
repository's Dockerfile, aarch64 musl, under `docker --memory 3g`, a fresh
process a case, `VmHWM` after the answer): main's figures are origin/main
e203d87e4's, this branch's built at its head.

| a 64 MiB body | main | this branch |
|---|---|---|
| `/query`, `[0,..]` as parameters | 1 116 740 kB, 200 | 198 264 kB, 413 |
| `/query`, `["a",..]` | 893 944 kB | 273 808 kB, 413 |
| `/query`, `[{},..]` | 768 208 kB | 198 804 kB, 413 |
| `/query`, one list parameter `[[[0,..]]]` | 2 163 800 kB | 198 444 kB, 413 |
| `/query`, one vector parameter `[[0,..]]`, 33.5 M `f32`s | 330 296 kB, 200 | 330 272 kB, 200 |
| `/batch`, 64 lines of `[0,..]` | 1 132 620 kB, 200 | 198 716 kB, 413 at line 9 |
| REST `POST /t`, a field no schema holds, `[0,..]` | 198 868 kB, 400 | 197 848 kB, 413 |
| REST `POST /t`, a `json` field's `[0,..]` | OOM-killed at 3 GiB | 198 592 kB, 413 |
| MCP `query`, `write`, `write` of a list parameter | OOM-killed at 3 GiB | 198 276 to 198 480 kB, 413 (`-32600`) |
| a `put` text's `json` literal `[0,..]` | 784 224 kB at 16 MB | 296 748 kB, 413 |
| a `get` text comparing a `json` field to `[0,..]` | 534 344 kB at 16 MB | 331 956 kB, 413 |

A vector at the ceiling still fits: its 33.5 M `f32`s are 4.19 M values,
and it reads as it did. The bodies of real data read as before: 10 000
documents of 1 KiB, 71 476 -> 71 880 kB as `POST /t` and 72 652 -> 71 728
as `/query`'s `put t $1`; 1 000 documents of a 1 536-float vector, 53 404 ->
53 436 kB and 102 748 -> 103 712.

Size: fennec-server, `make size-report BIN=fennec-server` against
origin/main e842749f6, +1 619 bytes (`__TEXT,__text` +1 472), fennec_core
+1 696 and fennec_http +584 bytes, fennec_ql -1 260. The browser module,
`make wasm` on both trees, is 893 458 bytes either way, its code the same:
the two differ only in the line numbers its panics name.

### Rejected

- A budget of the body's bytes times a factor: it refuses small dense
  bodies that cost nothing, and at the ceiling still lets a body read into
  sixteen times itself unless the factor is tiny. The default is stated
  against the ceiling instead, `max_body / 16`.
- Cutting MCP's copies alone: `/query` with no MCP is 1.07 GiB at 64 MiB,
  a REST `json` put past 3 GiB. Kept as a complement.
- A default of 8 388 608, a value for every 8 bytes: no float vector at the
  ceiling refused, but a REST `json` put about 790 MiB a request, near the
  1 GiB container the Dockerfile suggests. A `Config` value away.
- A lower body ceiling, 16 MiB: it shrinks honest bulk vector puts, 194 MB
  at 64 MiB, for nothing.
- A `Value` of 16 bytes natively: engine-wide, and it halves the cost
  alone.
- Counting at each `Vec`'s growth, its capacity in values: fewer
  thread-local reads and the memory held to the byte, but every push site
  touched. The fallback were the per-value countdown too slow.
- The budget passed through the readers (a reader struct): no thread-local,
  but every json.rs and fennec-ql signature rewritten.
- A budget of MCP's own: charging the message and its `/query` matches the
  two trees held at once.
- A gate on memory in flight across requests: it bounds concurrency too,
  but needs accounting across threads; a 1.x follow-up, with
  `--tenant-max-requests` an operator's bound today.
- A flag: fennec-server takes none for the body ceiling either; one added
  later only grows the surface.

## Chunked bodies

**A chunked body grows as it comes, held to the ceiling; a
framing read two ways is refused** (`http::read_chunked`, `http::read_onto`,
`http::chunked_framing`). A request's body came by its `Content-Length`
alone, `Transfer-Encoding: chunked` refused with 411, and a team whose
clients sat behind a proxy that re-chunks every body could not reach a
server at all (roadmap row 76). `read_request` now decodes one into the
same `Vec` its length would have filled, before any route looks at the
request, so `/query`, `/batch`, `/_call`, MCP, `/_admin`, `/_replication`
and the consumers' `POST` and `PATCH` read it as they read any body, an
`Idempotency-Key` digests the same bytes either way, and the slow log and a
statement's shape see the statement and never its framing.

What bounds it, each before a byte is allocated: a size is 1 to 16 hex
digits (`MAX_SIZE_DIGITS`, any `u64`) on a line of at most 1 KiB, its CRLF
and extensions included (`MAX_CHUNK_LINE`), else 400; the size is held to
what is left under the ceiling the request's head earns (`max_body`, or an
image's import carrying the admin token, [a body's
ceiling](#a-bodys-ceiling))
before the chunk is read, 413 the moment one would pass it -- a size of
`ffffffffffffffff` with no byte behind it is refused, never reserved -- and
a size within it is believed no further than its bytes come: `read_onto`
grows the buffer a step of 64 KiB (`BODY_STEP`) at a time, each step
zeroed and read into with one `read_exact`, its room doubling as a `Vec`'s
does but never past the ceiling, so a 40 MB body under 64 does not reserve
80. The first version reserved and zeroed each chunk's declared size
before a byte of it came, and the review's unauthenticated request of
about 80 bytes ending in `3fffffff` had a node of a 1 GiB `--max-body` take
up a gibibyte a connection (RSS from 5 MB to 241-371 MB), the router the
same under its own ceiling; a `Content-Length` of as much took up nothing,
its `vec![0; len]` the system's zero pages, each taken up only as a byte
reaches it, as the router's relay of a node's answer (`zeroed`) and a
replica's message are. A step costs its memset and a read of 64 KiB at
most where a chunk was one read; `a_declared_chunk_grows_the_body_only_as_its_bytes_come`
holds the buffer to a step for a gibibyte declared and ten bytes sent, and
to twice the bytes and a step after more. `fennec mcp`'s bridge read a
server's answer through the same function until it took `http::answer`'s
reader, held to a ceiling ([MCP](#mcp)).
Extensions are read past and trailers
read and dropped, the two together at most 64 KiB (`MAX_HEADER_BYTES`,
431): without a bound on them, a body of one-byte chunks each carrying a
kilobyte of extension has 64 MB of body read 64 GB off the wire, Go's
CVE-2023-39326. A trailer is never a header: one naming a token or a
length after the body would change a head already read. A body of
one-byte chunks with sizes alone is legal and costs its framing, at most
21 bytes a byte of body, read and never kept.

The rest is request smuggling's, the way a server in front and this one
could frame one request two ways, so that the bytes one sent as the next
request are the other's body (RFC 9112 §6.1, §6.3, §2.2, §5.1-5.2). Each is
refused, and the connection ended after the refusal as every refusal of a
request's head is, so nothing after it is read as a request: a `Content-Length` beside
a `Transfer-Encoding` (400, where the RFC lets a server take the coding and
close); `chunked` named twice or not last (400); a coding but `chunked`,
`gzip, chunked` among them (501: decoded, a coded body would go on still
coded); any coding in HTTP/1.0 (400); a bare LF or bare CR anywhere in the
head or the framing, which the head's reader had read as a line's end (400,
no client of the repository's sends one); a line folded onto the one
before (obs-fold) and whitespace between a field's name and its colon, both
of which `trim` had read as a header (400); a field's name that is not a
token, or a value holding a control character (400, RFC 9110 §5.1, §5.5),
a value trimmed of SP and HTAB alone (OWS, §5.6.3) -- `str::trim`, which
strips Unicode's whitespace, read `\x0bchunked`, `chunked\x0c` and
`chunked\u{a0}` as `chunked`, and kept `Transfer-Encoding\x0b` as a header
of no meaning, where main had refused all four with 411 (the review's), so
a space no server in front reads as one is now part of the value: a coding
`chunked\u{a0}` is 501 as any other, a length `5\u{a0}` 400 as any word
but digits; `a_header_disguised_past_sp_and_htab_is_refused` holds each; two `Content-Length`s that
differ, or one that is not digits alone -- `usize`'s parse took `+5` (400).
A chunk's data must be followed by exactly CRLF, so a size smaller than its
data is 400 rather than the rest read as the next request; what follows the
trailers' empty line is the next request's, left in the reader, which
`a_kept_alive_connection_reads_on_right_after_the_trailers` holds with a
chunked, a plain, a chunked and a plain request in one write.

The head is read one way too (outside reviews 6, 17 and 20: 49, 50, 179,
180, 181a, 212.4b, 212.5). The request line is a method, a target and a
version between single SPs, the version `HTTP/1.1` or `HTTP/1.0` as
written (`request_line`, RFC 9112 §3, §2.3): `split_whitespace` took a
fourth word, runs of spaces, and a tab, a VT, an FF, a NEL or a no-break
space as a separator, which a server in front reads as part of the
target, and any version, `http/1.1` and `HTTP/9.9` among them. A control
byte anywhere in the line, a fourth part or an empty one is 400, another
`HTTP/x.y` 505 (HTTP/2's preface, `PRI * HTTP/2.0`, among them); a byte
past ASCII is still the target's, as curl sends a path it was given in
UTF-8. A request names one `Host` (RFC 9112 §3.2): two, alike or not, in
either version, or one no authority is -- empty, or holding a byte Go's
`httpguts.ValidHostHeader` refuses or a comma, legal in a registered name,
held by none, and what a server joining two fields into one writes -- is
400, and so is an HTTP/1.1 request naming none; HTTP/1.0 may name none,
as the open server's check takes it ([open servers](#open-servers)).
`Request::header` reads the first of two where a server in front may take
the last: an open server's check asked every one (`cors::looked`) and
failed closed, but the router forwarded the first as `X-Forwarded-Host`.
A second `Authorization` is 400 for the same reason: the router forwards
both and the node reads the first, so no token was checked in one place
and used in another here, but a proxy in front that judges the last
would. `Connection` is every field's every token (RFC 9112 §9.6): `close`
anywhere ends the connection, then `keep-alive` keeps it, then the
version's default; the first field compared whole kept `keep-alive,
close` and `close, TE` open, a thread held till the client left or
`--http-keepalive` ran out. A path holding `%2F` (either case) is 400
before any route (`decoded`): decoded, it cut a segment where a server
reading the path as it came -- a proxy's or a WAF's path rule,
cloudflared's ingress, the global entry -- saw none, and the fronts had
each copied the decoder to meet it, for `/t/acme%2F_replication` was a
tenant's replication stream to the node. No name a route takes from a
segment holds a `/` -- a collection, a tenant, a named statement, a hook,
a row's id; a CDC consumer's may, and its path answered 404 already
(Python's `_seg` sends the `/` as `%2F`, cut into four segments). Every
other `%XX` decodes as before: `/%5Fadmin` is `/_admin` to every route
and the audit (`audit::admin_route`), a query's value keeps its slash,
and `+` is a space in the path as in a query, the entry decoding alike.
Refusing the slash where `read_head` decodes it asks one comparison, in
the `%` arm alone; splitting first and decoding a segment at a time would
have reshaped `Request::path` and every reader of its prefix. The head,
its last CRLF counted, is at most 64 KiB (431): asked before the empty
line alone, the ceiling and a byte was taken. Each is refused with the
head, the connection ended as below; `http::tests` holds each
(`a_request_line_is_three_parts_between_single_spaces`,
`a_request_names_one_valid_host_and_one_authorization`,
`close_in_any_connection_field_ends_the_connection`,
`a_path_holding_an_encoded_slash_is_refused`,
`a_head_of_the_ceiling_is_read_and_a_byte_past_it_is_431`), read whole and
a byte a read alike. Every client of the repository already sent one
`Host`; a test's request naming none is HTTP/1.0's now
(`open_servers::ask`). They narrow what the HTTP API took, `/t/acme%2Fnotes`
and an HTTP/1.1 request with no `Host` answered 200 before, so they came
before 1.0 ([compatibility.md](compatibility.md#what-10-refuses-that-v020-took)).

Each check sits in bytes the reader scans already: the line's bytes once
for a control, where `split_whitespace` decoded each character; a field's
name told by its length before its letters (`match k.len()`), one jump
where three comparisons in turn were; a `Host`'s few bytes once more,
`Connection`'s value told whole before it is cut into tokens, and the
slash in the `%` arm. Asked as `any` and `all` ask, byte by byte through a
chain of ranges, the checks cost a GET of the nine headers Node's `fetch`
sends 900 instructions of the reader's 31 675 -- the line's control scan
some 300, the `Host`'s 370, `Connection`'s split 380 -- a `/query` POST
880 and a short pipelined GET 350 (`/usr/bin/time -l` on an M1, a
request read again and again off one `BufReader`, as a kept-alive
connection reads it, two counts' difference over 200 000 requests). So
the scans are folded with no early way out, which the compiler checks a
vector at a time, and a name's and a `Host`'s bytes are read through a
256-entry table (`TCHAR`, `HOST_BYTES`); done so to the name and value
scans every header already paid, the reader is cheaper than before the
checks: 30 245 instructions for that GET against 31 675 (-4.5%), 32 073
for the POST against 33 594 (-4.5%), 7 917 for a GET of 16 pipelined on
one connection against 7 965 (-0.6%) -- the mean of three runs of each
binary signed under three identities, whose allocator's choices shift a
count by up to 150 -- main built twice under two names agreeing within 4.
The code grows 4.6 KB: the release `fennec-server`'s `__text` from
5 660 628 bytes to 5 665 236 (aarch64-apple-darwin; its file the same
7 755 872 bytes, padded to a page), two 256-byte tables among its
constants. A request whose name or value holds a control byte is scanned
whole before its 400, where `any` stopped at the byte: a refusal, which
ends the connection anyway.

How the connection ends after such a refusal is `accept::end_refused`'s,
on the server and the router alike, and is the 503's of a connection no
thread is made for: the answer written whole, the write side shut, the
stream handed to the lingering thread (`accept::linger`) to read off what
the client still sends -- 1 MiB and 2 s at most -- until it ends the
connection, or, where that thread is not running or holds `most_held`,
what has arrived read off and the socket closed. The first version closed
the socket after the answer, as every refusal of a head had: a body the
refusal left unread had the system reset the connection, and a client
still writing it, or not yet reading, met the reset in place of the
answer. The merge queue found it once a header holding a control was
refused with the head rather than by its route after the body was read:
`idempotency::a_key_holding_a_control_character_is_refused` got
`ECONNRESET`. `a_refusal_of_the_head_is_read_whole_while_its_body_is_unread`
and the router's twin write a head refused, then 512 KiB of body, then
read: before, the body's write failed `EPIPE` and the answer's read
`ECONNRESET`; after, each of three refusals reads its 400 or 413 whole,
held thirty times beside four busy loops. A refusal past the head -- a
chunk past the ceiling, a malformed size -- ends the same way, with
whatever of its body follows read off.

The router decodes and forwards with a `Content-Length` rather than refuse
or stream: it already reads every request through fennec-http's
`read_request`, so it decodes with no code of its own; `forwarded_headers`
drops `Transfer-Encoding`, `TE` and `Trailer` as hop-by-hop and every
forward writes its own length, so a node never meets a chunked body; and
`replayable` and `Stage` resend a request only with its body in hand, which
a body streamed on as it came would not be -- the global entry streams a
long body to one router for that reason and refuses one with no length past
a mebibyte, which stays so. A body is read whole on both sides anyway: a
statement runs once all of it is in.

One catch the tests found: the three lookups after the headers became one
pass over them, and a pass that kept the last `Connection` kept a test
proxy's `keep-alive` where the lookup had found its `close` put ahead of
it, and its copies waited on a connection that never closed
(`read_replicas`). The pass keeps the first, as the lookup did.

A plain request pays for none of it. In turns against main, one kept-alive
client asking `POST /query` with a `Content-Length` body and six headers,
100 000 requests a run after 2 000 to warm, eight rounds, the order swapped
each round, each run begun and ended under a load of 2.5 (none discarded):
main 48 541-49 780 requests a second (median 49 057), p50 20.54-20.79 us
(median 20.62); this change 48 750-49 090 (median 48 977), p50 20.67-20.71
(20.67) -- the medians 0.2% apart inside main's own spread, the p50s one
tick of macOS's 41.7 ns clock apart. `fennec-server`'s `__text` grew 4 800
bytes and `fennec-shard`'s 7 360 (aarch64-apple-darwin): the decoder, the
framing's checks and their refusals' words. The browser module carries no fennec-http and is the same
to the byte. The review's fixes -- a name held to a token's bytes and a
value to no control, the buffer grown a step at a time -- were timed the
same way against main (its base, `d308d398`), eight rounds under a load
of 2.5 (three runs discarded and redone): p50 medians 21.19 us for main
and 21.29 for the fix, main's own runs 19.42-30.12; requests a second
spread too far that evening to read (main 20 763-50 857, medians 41 733
and 47 045). `fennec-server`'s `__text` is 6 016 bytes over main's with
them, where 4 800 was before.

## An answer's ceiling

**A read's answer past `--http-max-answer-bytes` (256 MiB by default) is
refused 413 as it is written, never cut.** An answer is built whole in
memory before it goes -- one `writev`, its length in its head ([parse
cache](#parse-cache)) -- and a `get` with no `limit` over a large
collection built all of it, each request in flight its own: a scoped token
allowed to read a big collection drove the process's memory to
`--max-connections` times the collection's JSON with parallel requests
(review 6 #51), and `--max-memory` bounds what the data grows to, not an
answer. A default page size was rejected: it cuts a `get` that asked for
everything, a wrong answer believed, against the root's *Limits error, they
do not truncate*. So the ceiling refuses, with the bound, the flag (a
Durable Object's module, which has none, its class's `limits.answer`) and how
to page in its words -- `limit` and `offset`, or by id (`where id > <the
last id> order id limit <n>`) -- the status the MCP tools' bytes and the
router's fan-out already answer an answer past their bytes with
(`api::status_of` reads the words' start, `json::PAST_ANSWER`). `0` is no
ceiling.

**The counted writer.** Its count is the answer's own length, which every
write into it keeps anyway: `json::rows_array_within` and
`Database::query_json_within` look at `out.len()` after each row and stop
at the first row past the ceiling, so a refused answer holds the ceiling
and one row of memory -- a row's `lookup` children with it -- not the
collection, and the row it stopped at, a document of up to 4 GiB, is the
step past it. A finished answer is held to the byte (`rows_body`,
`render_batch`, the last `]`): an answer of exactly the ceiling's bytes
goes whole, one a byte longer is refused
(`tests/answer_ceiling.rs`, on every way a read is answered, for the
server's token and a scoped one). A count kept beside the writes was
rejected: it is a second sum of what the length already says. The
values a statement answers as rows (`query`'s `ResultSet`) are read before
the writer runs and stay in memory until it refuses; only a byte budget in
the engine's read would bound those, and none is proposed: a plain `get`,
the shape a client asks for everything with, never decodes its rows into
values ([JSON from stored rows](#json-from-stored-rows)), so its refusal
holds the ceiling alone.

**Every read's answer passes it**: a `get` written from the stored
documents (`/query`, `GET /<name>`, a call's last statement), rows answered
as values (`api::render`, `render_any`), `GET /<name>/<id>` (held to its
object, the `[` and `]` it is written in left out), a named statement's call
(`/_call`, `call` at `/query`, whose refusal `access::told_call` passes on:
it names the caller's own answer's size and nothing of its rows) and a
batch's reads, held together, refused as a stop at the line that passed the
ceiling (`completed`, `at`). A write's answer -- `returning`'s rows, a
`POST /<name>?returning=` -- is answered whole (`answer_most`): it is what
the write landed, and a refusal after the block landed would tell a write
that happened as one that did not. Holding one before it lands means
rendering under the write lock, in a block of its own, as an MCP call tool's
write is (`mcp::land`); not done. A stream's event (`sse::change_event`)
is not held -- what one write put, or where a live list moves the rows that
enter and leave it with that write (`enter_and_leave`), every row it gains
-- nor is a seed, which goes in parts ([seeds in parts](#seeds-in-parts)),
nor `/_changes`, a page of at most its `limit` of writes, which a cursor
continues.

**A batch that writes holds its read lines** -- a read, or a call whose
statement reads (`reads_line`, a call's asked under the lock) -- to the
ceiling, its writes' rows left out of the count (`render_batch`'s `held`).
Its answer is written as a batch's always was: once its block landed and
the lock was let go, a keyed one's under the lock to be kept with its key.
A read line past the ceiling ends it in the stop form every batch cut short
takes (`landed_past`): 413, `completed` every statement of the batch, `at`
that line, the ceiling named, and words saying the writes landed and only
that line's rows went unsent -- a client reads a refusal of those rows,
never a batch to send again; a keyed batch's replay is that stop, its
writes made once. Written after the block landed with no ceiling, as the
first cut wrote it, a write that wrote nothing (`del t where id = -1`)
beside `get t` read any collection whole, a scoped token allowed one write
right among its reads reading past the ceiling in parallel. A second cut
wrote the answer under the write lock before the block landed, to put the
block back past the ceiling and answer nothing made: an independent check
timed a lone `set` sent on a second connection behind a `/batch` of a
`set` and a 1 000-row `get` (four re-signed copies a build, 1 500 pairs
each) at 182.0 µs against main's 105.8 sent 30 µs behind, 154.6 against
69.9 sent 60 µs behind -- every writer held 76 to 85 µs longer while a
read's rows were written, the hold growing with the read. Rejected for
that: its client learned nothing landed where this one learns its writes
did and its read was refused, and no writer waits on a read's answer.
Timed again with the check's harness, main, the second cut and this one
side by side (four re-signed copies each, three passes of 1 500 pairs,
shuffled, started under a load of 2.5): the `set` sent 30 µs behind waited
519.8 µs behind main's batch, 782.9 behind the second cut's and 503.6
behind this one's -- main's; in another run main's two sets of copies gave
454.8 and 464.6 and this one 460.7. That night's times ran four times the
check's, the second cut's added hold with them. Instructions a request in
the same three-way run (eight copies a group, seven rounds), the second
cut and this one against main: a `/batch` of one `set` -38 (SE 163) and
+200 (SE 179), of a `set` and a read by id +376 (SE 208) and +340 (SE
277), of two reads +214 (SE 236) and +364 (SE 256), of a `set` and a
1 000-row `get` +899 (SE 267) and +1 075 (SE 346, +0.04%) -- each pair
within its errors: the cost accepted for the limit, unmoved. The PR grew
`fennec-server`'s `__text` 5 824 bytes and its stripped file 32
(aarch64-apple-darwin, release), 128 bytes less than the second cut.
A held batch (`Fennec-Wait`) whose writes wrote nothing is put back and its
answer written under the lock, as main writes it there: past the ceiling it
is refused at once, not held, nothing of it made (`batch_past`). A batch
whose lines land one by one -- one holding a `compact`, the server's
token's alone -- is answered as a block is, every line made. `render_batch`
takes its predicate through a pointer: generic, each caller's copy grew
`fennec-server` by some 700 bytes.

**MCP's tools share the writer.** `tools::rows` -- the `search`, `query`,
`get` and `recall` tools' answers -- writes through it to
`--mcp-max-bytes`, and `mcp::past_answer`, a call tool's answer judged
before its block lands, writes to that bound and no further where it wrote
the whole answer with `render_any` to measure it (review 7 #52): an answer
ten times the bound stops at the bound and a row, `more than N bytes`. A
call tool's plain `get` is written to the lesser of the two bounds
(`mcp::answer_most`), its stop told in the tool's words (`past_writer`).

**The default, measured** (`get <c> limit <n>` written as the server
writes it, release build, December 2026): 10 000 YCSB records of ten
100-byte fields are 10.8 MiB, 100 000 of them -- what `--call-max-rows`
lets a call examine -- 108.0 MiB; 100 000 rows of an int and 40 bytes 6.7
MiB; 10 000 rows -- `near`'s ranking cap -- with a 384-dimension vector
each 45.0 MiB, 768 dimensions 90.8 MiB, 1 536 dimensions 182.6 MiB, and
0.4 MiB each with the vector left out. 256 MiB refuses none of these: a
ranking at its cap with the vectors today's embedding models give, and
100 000 records, are answers a client asks for in one piece, and a ceiling
that refused them would refuse what v0.2.0 answered for no gain in safety.
64 MiB, the first cut's -- the request body's ceiling (`--max-body`) and the
router's fan-out's (`--fanout-max-bytes`) -- refused the 768-dimension
ranking at its cap and 100 000 records, and was rejected for that. Past
256 MiB is an export, which pages; at the default 100 connections, reads in
flight hold 25.6 GiB of answers at the most where nothing bounded them, and
an operator whose clients take more sets it higher (`0`: none), one with
less memory lower. Chosen before 1.0, since a ceiling on by default added
after it would refuse what a 1.x release answered.

**The router holds a node's answer whole up to the same ceiling**
([router.md](router.md#an-answer-held-whole)): it reads one under its own
`--http-max-answer-bytes` whole to forward it, a second copy beside the
node's, and copies one past it as it comes, never refusing it: a write's
answer the router refused told a write that landed as one that did not.

**Cost.** A comparison of the length the writes keep, a row: what a
request pays, counted with `proc_pid_rusage` through a served connection
(an example of `fennec-http`, `answers`, client and server one process),
main built once and run as two builds, base and a same-code control, each
under six re-signed identities, five rounds, a run started under a load of
4 (`tools/instr/compare.py --bin`; Apple M-series, macOS 26). A read by id
(`get t where id = $1`, of 1 000): main 119 180 instructions, the control
+1 114 (+0.93%), this +806 (+0.68%) -- inside the control's own draw. A
1 000-row `get` written from the stored documents: control -188 (-0.01%),
this +3 345 (+0.20%, SE 478), about three instructions a row: the one cost
measured, the check itself. 1 000 rows answered as values (`get t select
s, n`): control -4 058 (-0.14%), this -3 382 (-0.12%). A subscription's
change event, a `PUT` and its event read: control -597 (-0.31%), this
-2 309 (-1.19%), inside two standard errors of the control's. `fennec-server`'s `__text`
grew 1 408 bytes and `fennec-shard`'s 3 392 (aarch64-apple-darwin, the
release profile; `answer_out`'s check is inlined where it is), the stripped
files 16 and 0; the browser module, whose writer keeps no ceiling, 16 bytes
raw and 4 fewer under gzip -9.

**An independent check**, its own harness (a std-only client process
counting the server process's instructions with `proc_pid_rusage`; main's
and the second cut's release builds, eight re-signed copies of main as
base and control and eight of the head, three to seven rounds, December
2026): a read by id, a row by its id over REST, a page of 20, 1 000 rows
as values or over REST, a stream's change event and a lone `set` moved by
nothing the control does not; a 1 000-row plain `get` (1.48 M
instructions) +3 500 (SE 157, +0.24%), the control -72 -- about 3.5
instructions a row, the check itself; a write `/batch` of one `set` (96 k)
+287 (SE 142, +0.30%) and of a `set` and a read by id (118 k) +421 (SE 203,
+0.36%), the controls -126 and +48. Both are accepted as the limit's cost.
The router's instructions a forward did not move, and forwarding a
24.7 MB answer it held 25.2 MiB whole and 1.8 MiB copied. A `get` of
100 000 1 KB rows (103 MB) peaked at 105.0 MiB on main and 71.2 MiB refused
under the first cut's 64 MiB: the ceiling, a row and the allocator's
slack. The lock hold it measured is in the batch paragraph above.

## TLS

**`--tls-cert` and `--tls-key` make a listener HTTPS alone, each handshake
on its connection's thread** (`fennec_http::conn`). fennec-server's HTTP
listener, a `--dir` node's and the router's take a certificate chain and
its key (PEM; PKCS#8, PKCS#1 or SEC1), both or neither, read and matched
at the start -- a file unread, unparsed or a key not the certificate's is
refused (2) before anything is opened (`conn::from_flags`), so a server
told to speak HTTPS never falls back to plain HTTP -- and read again as
they change ([Renewal](#renewal)). With them the listener
speaks TLS 1.2 and 1.3 through `fennec-tls` (rustls with ring,
[crates.md](crates.md#tls-the-one-exception)), ALPN `http/1.1` alone (a
client offering only `h2` is refused in the handshake rather than answered
in a protocol it did not ask for), no client certificate asked for, and its
line says `listening on: https://<address>` for a harness to find. A proxy
in front is no longer needed; one still works.

*Where the handshake runs.* On the connection's own thread, first thing,
never on the accepting one: the accept loop is every connection's, a full
handshake -- an ECDHE and a signature -- is most of what a new connection
costs (eight clients asking a request a connection were answered 15 531
times a second over TLS and 35 448 in plain HTTP, `make tls-bench`), an
accept a few microseconds, and a client trickling its
`ClientHello` would hold every connection behind it. It is bounded as a
whole, `Tls::handshake` (10 s) from the thread's start, by
`Server::accept_within`, which reads and writes each record itself with the
socket's timeout the time left: rustls's `complete_io` reads again inside
one call, so a timeout set once for it bounded each read, and a client
sending a byte a little inside it held its thread as long as it liked
(`accept_within_bounds_the_whole_handshake`). A stalled handshake holds its
own thread and slot under `--max-connections`, as an idle plain connection
holds them under `--idle-timeout`, and no other
(`a_stalled_handshake_holds_up_no_other`).

*A timeout put back after the peer may have gone is left.* A TLS 1.3
server sends its session tickets after the client's `Finished`, and a
client that writes its request and closes at once has its kernel answer
them with a reset. macOS refuses any option on a socket shut both ways
with EINVAL, so the reset landing between the tickets and the timeouts put
back after the handshake failed a handshake already done -- "Invalid
argument (os error 22)", the request unread: 13 runs in 40 of
`a_client_closing_right_after_its_handshake_is_read` (300 connections a
run) beside twelve busy loops, and `tests/dials.rs` on CI's macOS runner.
A read or a write on such a socket returns at once, what is left to read
and then the end or the reset, so a timeout has nothing to bound there:
`handshake_by`, `TlsStream::readable` and fennec-http's
`conn::unless_gone` take EINVAL, ECONNRESET or ENOTCONN from setting one as
set, and the next read tells the end. After it none of 40 failed. A 2 ms
pause forced before the timeouts went back failed the first handshake
before the change; after it, all 300 clients' bytes were read.

*A plain request to it* is looked at before rustls reads a byte: a peek at
the first, 0x16 for a handshake's record, a capital letter for a method.
rustls answers a method with an alert, which a plain client prints as a
garbled answer; it gets `400` naming `https://` (`conn::PLAIN_TO_TLS`), in
the clear, ended as a refused connection is (`end_refused`). `fennec-server
--ping` -- Docker's `HEALTHCHECK`, which names no flag -- asks again over
TLS on that answer, the certificate unchecked: a local probe of liveness,
carrying no token and reading `{"ok":true}`.

*Refused connections* -- past `--max-connections`, or with no thread --
are told `fennec_tls::REFUSAL`, an alert in the clear, not a 503
([Connections without a thread](#connections-without-a-thread)).

*One reader, one writer, one session.* A route reads the request through
a `BufReader` and writes its answers, both before over a `TcpStream` and a
`dup` of it. A TLS session is one state both need, so both now borrow one
`Conn`, read and written through `&Conn` as std reads and writes a
`&TcpStream`: `Conn::Plain` is the socket itself, `Conn::Tls` the session
in a `RefCell` -- every read and write is the connection's own thread's and
none nests in another -- beside a handle of the socket for what is asked
of it while the session may be borrowed: its options, its address, and the
router's `poll` of a held request's client. The session's own handle,
shared: a `dup`'s timeouts are its own on Windows ([Slow
clients](#slow-clients)). `sse`, `replication` and
`node_stream` take `&mut &Conn` where they took `&mut TcpStream`, their
bodies unchanged. The node's archive stream writes non-blocking and marks
itself held where a write would block (`Sender::held`,
[replication.md](replication.md#a-nodes-archive)); over TLS the plaintext
goes into records at once and only their sending can block, so it is that
which `Conn::write_or_hold` finishes under the hold. A held request's
client is looked at for its end (`waits`' `gone`): a peek read a
`close_notify` as bytes, a client still there, so a TLS one takes in what
arrived (`TlsStream::peer_gone`). The router's watch of a held request's
client (`answered_or_gone`) `poll`s the socket beneath and reads what moved
through the session (`Conn::peer`, `TlsStream::peer`): a `close_notify` or
an end is the client's end, passed on to the node; plaintext is a next
request; a reset, or a record the session refuses, the client gone.
Peeked as a plain socket is, the `close_notify` read as bytes of a next
request, the router stopped watching, and a claim whose client had ended
took a job answered to nobody
([router.md](router.md#pooled-connections)).

*A failed handshake leaves a trace.* `/_metrics` counts it by reason,
`fennec_tls_handshakes_failed_total` (the router's
`fennec_router_tls_handshakes_failed_total`): `timeout`, `closed` (a TCP
probe among them), `alert` (the client's, most often its refusal of the
certificate; `fennec_tls::Error::Alert`, told apart from the rest of
`Handshake` for this), `protocol`, and `plain_http`. No label names a
tenant: a handshake comes before any request. One process-wide counter a
reason rather than a shard a thread, as `/_metrics`' requests have: a
failure is a connection's once, after a handshake's milliseconds, and the
refusals `accept` counts are kept so too. The log says one a minute apart
at most (`conn::failed`), naming the client's address and what failed: a
scan or a client given the wrong CA would write a line a connection.
Before, a failed or timed-out handshake was dropped where it failed, with
no line, count or audit entry.

*Every end on purpose is a `close_notify`.* A TLS client reads a TCP end
with none as a stream cut short (rustls's `UnexpectedEof`), so an end the
server meant -- an answer with `Connection: close`, a kept-alive
connection's end or idle timeout, an SSE stream's or a replica's -- sends
one: `Secured`'s `Drop`, made non-blocking first, so a client reading
nothing holds no thread at its end; one the socket has no room for is let
go of. Not after a write failed (`Secured::noted`) nor where the caller
cut the connection (`Conn::cut`, the router relaying a stream its node
broke off): what went out may stop short, and a `close_notify` would vouch
for it. rustls queues it after what a write left unsent, so it reaches the
client only behind the whole answer. Every answer of the server's own
states its length; the streams are framed. The one shutdown ends them too
(`conn::end_all`, beside `waits::end_all`): each open TLS connection's read
side is shut, so one waiting for its next request reads its end, and a
stream waiting on its hub or its feed is woken by the waker it set
(`Conn::on_ending`) and looks at `conn::ending()`; each thread then sends
its own `close_notify`, its session its own, and the shutdown waits up to
`END_GRACE` (500 ms) for them. The open connections are listed by
descriptor, each let go of under the list's lock before it closes, so a
shutdown never shuts a descriptor a new connection took
(`every_tls_end_is_a_close_notify_the_shutdown_s_too`). Before, only a
refused request's end sent one. A handshake under way is waited for too:
TLS 1.3 ends the client's handshake once it has the server's `Finished`,
the server's only once it reads the client's, so a client can begin its
session -- a request to send, an answer to read -- while the server's
thread is still in `Tls::handshake`, not yet listed. A connection is
counted from the peek that saw its record's first byte (0x16) until it is
listed (`open::Shaking`, an atomic beside the list), `end_all` waiting
until both are empty, up to its grace: a client that sent that byte and
stalls holds every shutdown `END_GRACE` at most. One listed after the
shutdown has begun has its read side shut too, by whichever of
`open::note` and `open::shut_reading` takes the list's lock second --
`note` where `shut_reading` ran first, seeing `ending()` through the lock
-- and ends as the others do, its `close_notify` sent. A handshake that
would begin after the shutdown does not (`Shaking::begin`, sequentially
consistent with `end_all`'s store: either it sees the shutdown or the wait
sees its count), its socket closed before a byte of the server's, so no
client has a session the exit cuts. A connection still in the peek is not
counted: the server has written it nothing, so its client has no session
to cut, and the exit closes it -- or its first byte, come after the
shutdown began, is refused as above. Counted from before the peek, as the
count first was, a TCP connection that had sent nothing -- a scan, a
balancer's connection made ahead -- held every shutdown its whole grace,
where the wait had ended about 2 ms after the list emptied. Nothing is shut
in the middle of a handshake: macOS's read shutdown discards the bytes
queued, and Winsock resets a connection bytes arrive on after it, either
of which would lose the client's `Finished`. What a client sent that the
server had not read when its read side was shut -- a request sent right
after its `Finished`, or, on a listed connection, as the shutdown came --
goes by the platform: Linux serves it, then sends `close_notify`, if it
had arrived by the connection thread's next read -- a read side shut
answers an empty queue with an end, so a request still on the wire goes
unanswered, `close_notify` and then a reset; macOS discards it, the
connection ending with its `close_notify` and no answer; Windows resets
the connection, as the exit reset it before.

Before, such a connection was neither listed nor waited for, and the exit
ended it with a TCP end alone:
`every_tls_end_is_a_close_notify_the_shutdown_s_too` failed once in a
merge group on CI's macOS runner (#681): the connection it dials just
before the `SIGTERM` had a server thread that took the client's `Finished`
after the syncer's look had begun the shutdown. On this Mac beside busy
loops it passed 700 runs of 700; its processes at background QoS
(`taskpolicy -c background`, eight at a time, twelve busy loops) it failed
36 times in 64, each at that connection, and after, never there in 400
(once at the stream, its `close_notify` later than `END_GRACE`).
fennec-http's `tls_ending`, a binary of its own (the shutdown is the
process's, never undone), holds the handshake's end by events alone: a
listed connection, one whose client's `Finished` a relay holds, and one
that has sent nothing, its peek bounded past the shutdown's; `end_all` on
a thread of its own with a bound only a failure meets (60 s), the order
asserted by a channel -- the shutdown has not returned once the listed
connection has read its `close_notify`; the relay lets the `Finished` go,
the held connection reads its own, and the shutdown returns under its
bound, the silent connection not waited for -- and then neither the silent
connection's first byte nor a new connection's gets a handshake. With no
count it failed 4 runs of 4, at the held connection (no `close_notify`
before its idle timeout); with the count taken before the peek 4 of 4, the
shutdown held to its bound by the silent connection; after, it passed 500
runs of 500 beside twelve busy loops, eight at a time, and 300 of 300 with
its processes at background QoS. It replaced a fennec-server test that
held the relay until the shutdown had woken a stream and stood on
`END_GRACE` as the stream does -- 19 failures in 160 at background QoS,
none with the grace made 5 s -- timing the grace, which is not the
property. The count is three atomic operations a TLS handshake, beside its
milliseconds, and nothing on a plain connection; the release
`fennec-server` was 7 223 184 bytes either way. On Windows the list
keys a socket's `SOCKET` (`conn/windows.rs`), and a shut read side wakes no
thread blocked reading it -- a connection waiting for its request was cut
by the exit with a reset -- so the socket's pending I/O is cancelled after the
shutdown (`CancelIoEx`; std makes every socket overlapped), the read after
it meeting the shut side. The cancel takes every request on the socket,
not its read alone: a send blocked on a slow reader fails too, and an
answer in the middle of its write is cut there, with no `close_notify`,
where on Unix it goes on through the grace. And Winsock resets a TCP
connection shut for receiving with bytes queued that the server had not
read, or arriving after (`SD_RECEIVE`): a client that had sent a request
the server had not read reads a reset, not a `close_notify`
([windows.md](windows.md#7-what-else-windows-differs-in), 7g).

*The key's file.* On Unix a key file open to more than its owner is said
at the start, its path and mode, never a byte of it (`conn::warn_if_open`),
by PostgreSQL's rule for its own key: its owner's alone, or its group's to
read where root owns it. Warned, not refused as PostgreSQL and OpenSSH
refuse: a Kubernetes secret volume mounts its files 0644 and Docker's
secrets are 0444 unless told otherwise, inside a container no other user
shares, and a server that would not start there would be worked around
with a `chmod` in an entrypoint or a proxy's key rather than kept closed.
On Windows a file has no mode that says it, and inherits its directory's
ACL, which `C:\ProgramData` opens to the machine's users: the warning
reads the key's DACL (`owner_only::open_to`), an entry letting Everyone,
Authenticated Users or Users read it -- none denying it before -- naming
the key and the group, never a byte of it
([windows.md](windows.md#7-what-else-windows-differs-in), 7h).

*One write.* An answer's head and body went in one `writev`
([Parse cache](#parse-cache)); over TLS they go into the session as one
plaintext (`Write::write_vectored`, which rustls's writer takes as one
payload), so an answer under 16 KiB is one record, and the records it made
go out in one `writev` (rustls's own queue, 64 records a call). rustls's
`Stream::write` took a slice a record and, having taken nothing -- a write
of nothing -- went on to read, waiting for the peer to send:
`fennec-tls`'s `Write` never reads, sends what an earlier write left
queued first, and leaves a failure sending what it took to the next call
or `flush`, as rustls has it, the plaintext being taken
(`a_vectored_write_sends_its_slices_and_never_reads`). Rejected (an
outside review's, 20 December 2026): returning that failure from the
write. An error says nothing was taken, so `write_all` and `write_parts`,
which write again on `Interrupted`, would send the plaintext twice;
`write_or_hold`, which holds a non-blocking stream on an `Ok` that left
records queued (`has_unsent`), would end a node stream on the trailing
`WouldBlock` whenever its reader fell a socket's buffer behind; and a send
timeout's `EAGAIN` would fail a write that had taken its bytes. No failure
is lost: every caller ends a send with a `flush`, `write_or_hold`'s
blocking one or a read that sends first, where the socket's error comes
again (`a_write_that_would_block_takes_its_plaintext`). A socket that
takes no byte of a record is `WriteZero`, never a loop sending nothing for
good (`a_socket_taking_nothing_is_write_zero_never_a_spin`): rustls
returns 0 only with nothing queued, and a `writev` of bytes takes one, so
the compare, one a `writev`, guards only a day neither holds. A stream --
SSE, the replica's, the router relaying a node's -- writes an event a
record, sent as it is written.

*`--metrics` speaks TLS too*, with the same certificate. Its listener is
apart so a scrape need not reach the data, often on a private address,
where plain would do; but a server told to speak HTTPS keeps no port
plain, so the token a scrape sends (the HTTP endpoint's) never travels in
the clear and no configuration has a plain port nobody asked for.
Prometheus takes `scheme: https` and a `ca_file`; the Datadog Agent's
OpenMetrics check `tls_verify` and `tls_ca_cert`.

*Plain HTTP costs what it did.* Without the `tls` feature `conn::Tls` and
the session's type are enums of no variant: `Conn` is one variant wide,
its size the descriptor's, every `match` on it a branch the compiler drops.
With it, a plain connection is a match per read and write and no
allocation (the session is boxed, a TLS connection's alone), and has one
`dup` fewer than the reader and writer apart took. Measured against
main's tree in turns (`make tls-bench BASE=...`, macOS arm64, each round
begun under a 1-minute load of 2.5, the turns rotated, medians of 7, 9
and 7 rounds): a row by id kept alive at a p50 of 21.0 / 21.2, 20.9 /
21.1 and 20.9 / 21.0 us, 150 845 / 150 426, 154 304 / 153 736 and 153 458
/ 151 046 requests a second over eight clients, and 36 215 / 35 448,
36 497 / 35 330 and 35 893 / 36 075 connections a second -- main's
first, each within what a run moves by. Both built without `tls`, so
neither carries rustls's code, the two were the same: 20.9 / 20.9 us,
154 121 / 154 286 requests and 35 673 / 36 167 connections a second.

*What it costs.* Kept alive, HTTPS asked a row by id at a p50 of 22.5 to
23.0 us against 21.0 to 21.2 in plain HTTP, and 143 980 to 147 350
requests a second over eight clients against 150 426 to 153 736 (the
three runs above): a record sealed and opened each way. A connection a
request, 15 348 to 15 531 a second against 35 330 to 36 075: the
handshake.
`fennec-server`, release, macOS arm64, went 5777 -> 5922 KB (+145 KB:
rustls's server half beside the client the importer took, and the
listener's own code); `fennec-shard`, which took no TLS before, 4256 ->
5113 KB (+857 KB, rustls, ring and Mozilla's roots whole), the price of
serving its clients with no proxy in front. Built without `tls` the server
is 4741 -> 4758 KB, one 16 KB page for `Conn`. The review's watch through
the session, handshake counts, `close_notify` ends and key warning cost
`fennec-server` 64 bytes (6 064 080 -> 6 064 144, inside its pages) and
`fennec-shard` one 16 KB page (5 235 408 -> 5 251 968); the plain path
gained a discriminant test in the router's watch and a relaxed load in a
stream's wait, nothing on a request's.

*Renewal* takes no restart: the files are read again as they change
([below](#renewal)). What fennecdb dials takes HTTPS by its URL
([below](#dialing-https)).

## Renewal

**The pair is read again as its files change, and served to the
connections accepted after** (`conn/renewal.rs`). Before, `--tls-cert`
and `--tls-key` were read once, at the start, and every renewal took a
restart -- which ends every stream, held write and replica's connection
-- with public certificates heading for lifetimes of weeks.

*What notices a change.* The accept loops, as a connection comes: each
TLS accept asks `Tls::served` for the pair to hand the connection's
thread, and that begins a look at the files once in `LOOK_EVERY` (a
second) at most -- a `stat` of each, its links followed -- and nothing in
between: an `Instant::now()` and an uncontended lock an accept. The look
runs on a thread begun for it, one at a time (`Renewal::look`), and the
accept that began it waits for it `LOOK_WITHIN` (100 ms) at most -- a
look the storage answers is a thread's start and two `stat`s, well under
a millisecond -- so its connection is served what the look read. A
listener that accepts nothing does nothing, and the first connection after
hours of none looks at once. Never a handshake: the connection's thread is
handed the pair it was accepted under (`Served`, an `Arc` of rustls's
config, which the handshake took from the `Tls` before), and no file's
I/O is done under the accept loops' lock. What is compared is each file's stamp --
device and inode, length, modified time and, on Unix, ctime, which
neither `touch -d` nor `cp -p` can set back; on Windows, which std names
no file index for, its creation and write times -- because every way a
certificate is renewed moves one of them:

- certbot writes the renewal to new files in `archive/<name>/` and
  retargets each link in `live/<name>/` to them: another inode;
- a Kubernetes secret volume writes a new timestamped directory and swaps
  its `..data` link to it, the files' own links (`tls.crt ->
  ..data/tls.crt`) untouched: followed, another inode -- the stamp of the
  link itself (`symlink_metadata`) would never have moved;
- an atomic writer, or an operator's `mv`, renames a new file into place:
  another inode; on Windows, where NTFS gives a file renamed over another
  that other's creation time (its tunnelling), a write time of its own,
  the renewal being written weeks after the file it replaces;
- an operator's `cp` over the file writes it in place: the same inode, a
  new length as it is written and a new ctime.

*A change is read once it has stood still for a look*
(`renewal::decide`): where the look before saw the same stamps, or where
every file's ctime is at least a look old. A copy in progress changes
look to look and is not judged half written; a pair whose certificate has
been swapped and whose key is about to be is judged once both stand. A
pair renewed hours before the first connection after it is judged at that
connection, by its times. A file missing has no time, and is judged once
two looks saw it missing; a clock set back puts the files' times ahead of
it, and they are judged at the next look rather than waited on until the
clock catches up. So while connections come, one accepted two seconds
after the last change is served what the files hold -- a second for the
change to stand, and up to a second more for the look that judges it
(measured 1.25 to 1.54 s, an accept every 50 ms) -- and one before is
served the pair before, valid still (certificates are renewed weeks
before they lapse); after a quiet spell, the first connection is.

*A pair that cannot be served* -- the certificate replaced and the key not
yet, a file half written, a PEM that does not parse, a key that is not the
certificate's -- leaves the pair served before served, said in the log
and counted in `fennec_tls_reloads_total{outcome="failed"}` (the router's
`fennec_router_tls_reloads_total`) once a change, never once a look, and
the files are read again when they next change. One that could not be read
-- an error opening it, which says nothing of what it holds: a process out
of descriptors, a file renamed away as it was opened -- is read again at
every look until it reads, said and counted once. A change whose bytes
are the pair served -- a `touch`, a `chmod`, the same files copied again
-- loads nothing and counts nothing (a hash of the bytes served is kept).
A pair that could not be read and then reads, and does not serve, is said
and counted again, for what it holds. The parse is rustls's, on the
look's thread: one that panicked is a pair that does not serve
(`catch_unwind`), said and counted, and any other panic ends that look
alone (`Renewal::look_now`): its end is taken as any look's, the next one
runs, and it reads the files again as it reads files that could not be
read, whether or not they moved -- a look that panicked once it had marked
a change judged, before reading it, left that change unread until the
files changed again -- a pair already said not to serve said and counted
again. Held by renewal.rs's unit tests
`a_look_that_panics_is_over_and_the_next_one_runs` and
`a_change_a_look_panicked_judging_is_read_again`, the look made to panic
there by a fault only a test build has (`panic_judging`, `cfg(test)`). A
count moves under the accept loops' lock with the look's end, so a count
seen is a pair the accepts after take.
`outcome="loaded"` counts the pairs taken, each said in the log. An
operator alerts on `increase(fennec_tls_reloads_total{outcome="failed"}[1h]) > 0`:
a renewal that will not be served before the certificate in use lapses.
The counts are the listener's (`Tls::reloads`), the HTTP listener's and
`--metrics`' one pair shared by both, so the files are looked at and a
change said once.

*Storage that stops answering holds up no accept.* A `stat` or a read of
a file on storage that does not answer -- a hard-mounted network file
system gone quiet, or a FIFO at the path, which the test uses -- on the
accepting thread, as this change first had it, stopped the listener
accepting until it answered, and `--metrics` with it, the two sharing one
`Tls`: the review saw two dials time out at their 3 s while a FIFO's read
waited, where before reloads the accept path made no file system call. On
its own thread it holds up the accept that began it for `LOOK_WITHIN`,
served the pair before, and no other: no look begins while one is under
way, the listeners serve the pair they have, and the look ends, its
outcome taken as any look's, once the files answer. A process at its
thread limit begins no look, and looks a second later
(`a_look_no_thread_can_be_made_for_is_begun_a_second_later`, the thread
refused by a stack no address space holds, as `accept::FailSpawns`
refuses one, by a fault only a test build has: `refuse_look`).

*Open connections keep their session*: rustls's session holds the config
it began with, and nothing ends a connection on a change. A stream or a
replica's connection runs on under the certificate it began with,
however long, as every TLS server's does.

*Rejected.* `SIGHUP`, as nginx and PostgreSQL reload: it is one of the one
shutdown's signals ([durability.md](durability.md#the-one-shutdown),
server.html), and reading it as a reload would change what a documented
signal does; a renewal hook would also have to name the process, where
the files' own change is the event. A thread of its own looking each
second: an idle server woken once a second for nothing, where a thread
begun by an accept for its look wakes nothing while nothing connects. The
look on the accepting thread: storage that stops answering stopped both
listeners (above). A `stat` a handshake: two system
calls a connection for an event of once in weeks. inotify and kqueue: a
system interface each, unsafe calls in a crate with no dependency to make
them, and a watch on a link's target misses the link retargeted. The
modified time alone: `cp -p` keeps it, and a file system keeping whole
seconds gave a copy in place the time it had. A handshake reading the pair
from a lock the look swaps: a handshake could wait on it, and every
handshake would contend for it.

*What it costs.* A TLS accept takes an `Instant::now()`, an uncontended
lock and a clone of the config's `Arc` (one more reference count each way
than the handshake took alone), and a look once a second while
connections come -- a thread begun and waited for, two `stat`s on it:
25 to 32 us on the accepting thread where two `stat`s on it took 3.4 us,
an accept that does not look 52 ns where it took 56 (a test's loop of
`Tls::served`, debug, macOS arm64, under a load of 2, this tree and the
look on the accepting thread in turns, two rounds of seven each) -- and
a read and a parse once a change. The thread's 22 us more once a second
is 0.002 % of the accepting thread's time, far under the spread of `make
tls-bench`'s rounds below (14 578 to 15 627 handshakes a second), which
was not run again for it. A plain accept
takes nothing more: `cfg.tls` is `None`, the `Option` the connection's
thread tested before is tested on the accepting one, and the connection's
closure carries an `Option<Served>` -- 24 bytes in the allocation it had,
none without the `tls` feature, where `Served` is an empty enum.
Measured against main's tree in turns (`make tls-bench BASE=<main's
fennec-server>`, which holds HTTPS to the base too since; macOS arm64,
seven rounds, each begun under a 1-minute load of 2.5 beside other
builds, its turns at 2.3 to 3.5, rotated; medians, main's first): a
connection a request over TLS -- a full handshake each -- 15 063 /
15 425 a second, main's rounds 14 578 to 15 627 and this tree's 15 194
to 15 519, within what a run moves by; kept alive over TLS 146 097 /
146 630 requests a second at a p50 of 23.3 / 23.2 us; plain HTTP 35 773
/ 35 746 connections and 152 598 / 152 438 requests a second at 21.3 /
21.2 us. `fennec-server`, release, macOS arm64, 7 372 288 -> 7 388 816
bytes: 2 880 of code, 335 of strings and 464 of unwind tables, which
took one more 16 KB page; `fennec-shard` 6 312 224 -> 6 312 240.

*Held by* fennec-http's `a_renewed_certificate_is_served_without_a_restart`
(a secret volume's `..data` swapped and certbot's links retargeted on
Unix, a pair renamed into place, a copy in place; a connection opened
before answering throughout; a `touch` loading nothing) and
`a_broken_renewal_keeps_the_old_certificate` (the certificate before its
key, half a PEM, a key not the certificate's, a key missing looked at
twice and counted once, then the pair fixed), each certificate told by its
channel binding (`server_end_point`, the hash of its bytes), and their
twins for the router in fennec-shard's `tests/tls.rs`; `renewal::decide`
by its unit tests on a clock they set (a copy in progress, a renewal hours
old, a file missing, a clock set back). The tests look at every accept
(`Tls::looking_every(ZERO)`), so none waits out a second. Each renewal a
test makes is written, never copied, at a write time other than the
file's it replaces (`renamed_in`, `Pair::renew`, written again until the
file system's clock gives it one): on Windows, where a rename into place
keeps the creation time and the fixtures are of one length, a copy kept
its fixture's write time -- one tick's for fixtures checked out together
-- and a file written within a tick (15.6 ms) of the one it replaced had
that one's, so no look judged the renewal and four tests failed there;
the stamp's Windows branch built on macOS failed them alike over HFS+,
which keeps whole seconds. Each part
was held by a mutation of it: the accept loops never looking failed both
tests and both twins; the stamp's links left unfollowed
(`symlink_metadata`) failed at the `..data` swap -- certbot's own
retargeting is seen either way, its link renamed over being another
inode; the stamp the inode alone failed at the copy in place and at half
a PEM; no hash of the pair served counted the `touch` as a load; the
once-a-change guard dropped counted the missing key at each look; the
wait for a change to stand still dropped, or an unread pair not read
again, failed `decide`'s tests; a scrape handed no `Tls`, the node's or
the router's, failed the counts; a look marked under way before its
refused thread's return failed
`a_look_no_thread_can_be_made_for_is_begun_a_second_later`, its mark
cleared only by a look that returned failed both panic tests, and a
panicked look's files not marked unread failed
`a_change_a_look_panicked_judging_is_read_again`.

## Slow clients

**A request is read in time, and an answer written in time**
(`conn::Paced`, `fennec_tls::TlsStream::read_by`, `Config::header_timeout`,
`Config::write_timeout`; the router's connections alike). A connection was
bounded by `--idle-timeout` a read at a time alone: a head or a body
trickled a byte inside it, or an answer its client never read, held the
connection's thread and its `--max-connections` slot as long as the client
liked, on a node and on the router -- only a TLS handshake was bounded as a
whole ([TLS](#tls)). Now:

- *A request comes within `--header-timeout` (10 s) of its first byte and
  a second more for every KiB that came* (`conn::MIN_RATE`), its head's
  bytes and its body's alike: a deadline that grows as the bytes come, so
  a client at 1 KiB a second or more is never cut, however long its
  request, and a trickle is cut once the clock spends more than its bytes
  earn. It is Apache's `mod_reqtimeout` model (`MinRate`), which earns
  from the first byte too, here at twice its floor of 500 bytes a second
  and with ten seconds where Apache gives twenty. Apache times the head
  and the body apart, the body's clock started again at its first byte
  and the head's capped at 40 s; here one deadline runs from the request's
  first byte, and the head is bounded by its size, 64 KiB at most: whole
  within 74 s. A chunked body is held alike, its framing's bytes earning
  as its data's do. Past the deadline the request is 408, as one cut off
  by the idle timeout was, and the connection ended as a refused one is
  (`end_refused`), its slot given back. The idle timeout still bounds each
  read: a silence past it mid-request is 408, and the wait for a request's
  first byte is its alone.
- *A write of an answer waits `--write-timeout` (30 s) at most for its
  client to take any of it*: `SO_SNDTIMEO`, set once a connection, so an
  answer pays nothing for it. A blocking `send` that waited so long
  returns what went in, or fails where nothing did: the write that filled
  the socket's buffers returns, the next fails, and the connection ends --
  a client that reads nothing is let go within twice the timeout, one
  reading a little at a time is not cut. A stream sets its own
  (`Config::stream_write_timeout`, replication's `SILENCE`) and ends the
  connection after it; the router's relay of a node's stream is held to
  the router's.

The first version held a request's first 64 KiB -- its head and its
body's start -- to `--header-timeout` alone, those bytes earning nothing,
and only a body past them to the rate: for its first ten seconds a request
had to come at 6.4 KiB a second, where the rate said one. A mobile replica
on a 32 to 64 kbit/s link (4 to 8 KB a second) pushing a 100 KiB write was
cut at ten seconds, and its outbox, which retries a 408 and sends its
writes in order, stalled on that write at every retry. Earning from the
first byte gives up the head's bound of ten seconds: a client keeping the
rate may spend 74 s on a head of 64 KiB, a slot as long as a body that
slow held already.

*Where the bound is kept.* `Paced` is the reader under the connection's
`BufReader`, told each request is next (`waiting`). A request's first read
is a plain read under the idle timeout, as before, and returns as the
request's first bytes come. The clock is read at a read past it alone: the
request's second read, which follows its first at once -- the parse of
what the first brought between them -- starts its time (`Pace::Due`), and
the socket's read timeout is then set to the time left, set again only
where a wait could run past the deadline by more than an eighth of
`--header-timeout`, or where the request's bytes made the time left grow
well past the wait set; the idle timeout is put back at the next request's
first read. A request its first read takes whole -- head and body within
the 8 KiB the `BufReader` reads at once -- or a next one already in the
buffer, reads no clock and sets no timeout: no more than before. A larger
request, or one of several reads, pays a clock read a read and about two
`setsockopt`s. A bound past what `Instant` can name -- a timeout of
centuries, which `+` panics at -- is none (`checked_add`), the idle
timeout's alone. Release builds on macOS arm64, stripped, against main
at its pinned toolchain: `fennec-server` 6 908 256 -> 6 924 800 bytes
(+16 544, one 16 KB page), `fennec-shard` 6 013 824 -> 6 046 960
(+33 136, two). The code under them is 4.2 KB more without TLS and 9.8 KB
with it, `read_by` and the first record's clock among it (`__text` of
`served.rs`'s and `routed.rs`'s builds); the rest is pages, which a
segment grows by whole.

*Over TLS.* rustls's `Stream::read` reads the socket again inside one call
until a record is whole, so a timeout set for a read bounds each of those
reads, never the record: a peer sending a record a byte inside the timeout
held one `read` as long as it liked, before a request's first plaintext as
after it -- the handshake met the same. `TlsStream::read_by` reads a
record's first part under the socket's own timeout, as `read` does, and
each part after it within the time left -- `By::Within` the request's time
from its first part where no request has begun, `By::At` a request's
deadline after -- the socket's timeout put back after, the part that came
kept in rustls's buffer; plaintext already there is read with no read of
the socket. A request over TLS runs from its first record's first part:
`read_by` reads the clock there and leaves its `By::Within` as `By::At`
that moment and the timeout, from which `Paced` runs the request. Started
at the second read, as a plain request's is, a first record trickled for
nine seconds earned nine more, and HTTPS kept a weaker promise than plain
HTTP. A record's bytes earn as they come (`read_by`'s `rate`), where its
plaintext counts only once the record is whole: held to the bound alone, a
16 KiB record had to come at 1.6 KiB a second. A request whose first
record is not whole in its time has had no byte read: its connection ends
with nothing written, as a silence before a request's first byte does;
one cut later is 408. Where the idle timeout is nearer than the request's
deadline, a record is whole within it, earning nothing: a silence's bound.

*One handle, never two.* A TLS connection's timeouts and modes are set on
the handle its session reads and writes through: `Conn::Tls` keeps the
session's own socket (`fennec_tls::TlsStream::socket`, one
`Arc<TcpStream>`), never a `dup`, so nothing rests on what two handles of
one socket share. On Unix a `dup` shares the open file description and the
socket, timeouts and `O_NONBLOCK` alike. On Windows std's `try_clone` is
`WSADuplicateSocketW` and `WSASocketW`, a `SOCKET` of its own, and the
`SO_RCVTIMEO` that bounds a blocking `recv` held that handle's calls
alone, whatever the `WSADuplicateSocket` page says of state held in common
-- the request-time test below says so, and `clone_probe` is there to name
it -- and `SO_SNDTIMEO`, its sending twin, is taken to be so too. The first
version made a `dup` before the handshake and set every timeout through it,
while the handshake set and cleared its own on the session's handle: on
Windows a session's reads and writes ran under no timeout once it was done. An idle TLS connection was
held until its client left; a request silent past its time was answered
when its bytes came (`a_requests_time_over_tls_runs_from_its_first_records_first_part`
answered 200 at 7.5 s on `windows (http)`, three runs of three, where 408
was owed at 5 s, and passed with the one handle: `windows (http)` green in
#672's run 44896135886); `--write-timeout` and a stream's write timeout bounded none
of the session's writes; and where Windows keeps the non-blocking mode a
handle's too -- which `clone_probe`, below, says -- neither did the node's
archive stream's (`write_or_hold`) nor the one a connection's end sends its
`close_notify` under. `read_by`'s own timeouts, set on the session's handle,
held: the trickle tests passed there. The dialing side set its options
through the session's socket already (`dial::Stream::socket`,
`TlsStream::get_ref`). A follower's halt shuts its socket down from another
thread, through a duplicate until 2026-12-05 and through the session's own
handle since ([replication.md](replication.md#replication)): a shutdown
was taken to be the socket's, not a handle's option, and on Windows a
duplicate's was then seen refused (`WSAENOTCONN`) in 2 of 158 cuts, a rate
seen once; through the duplicate it ended a read already waiting, not one
begun after it, which is why the follower looks at its flag; the router's
cut shuts the session's own descriptor, on Unix alone. The one shutdown's `SD_RECEIVE` and
`CancelIoEx` (`end_all`, `conn/windows.rs`) act on the socket and its file
object, which a duplicate shares -- they ended a read through the other
handle -- and act on the one handle now. A setter needs no borrow of the
session's `RefCell`: the handle is beside it, so a setter run while a read
or a write holds the session -- `write_or_hold`'s blocking flush sets the
mode so -- is no panic. Rejected: each option set on both handles, the
session's reached through the `RefCell`, a borrow at every setter; and a
`ManuallyDrop` view of the session's raw handle, unsafe and per platform
where an `Arc` is neither. A TLS connection has one descriptor where it had
two, and one `getpeername` before its handshake, for a failure's line,
where it had a `dup` and its `close`; a request's path makes the calls it
made. Tests: `tests/tls.rs`'s
`a_silence_over_tls_ends_the_connection_at_the_idle_timeout` (after a
handshake and between requests: ended by the server, never by the client's
own 30 s), `an_unread_answer_over_tls_is_let_go_at_the_write_timeout` (as
`an_unread_answer_frees_its_slot` over TLS: the one slot served again) and
the request's time above, each failure saying what `clone_probe` found --
on a loopback pair, whether a read timeout and the non-blocking mode set
through a `try_clone` bound a read through the original -- and the timing
test the process's `fennec_client_timeouts_total` too, so a red run names
the platform's fact; `tests/dials.rs`'s
`a_dialed_connections_timeouts_bound_its_session` (a dial's read and write
timeouts against a server sending and reading nothing); fennec-tls's
`what_is_set_through_the_socket_bounds_the_session` (Linux's and macOS's
test jobs: no Windows job runs fennec-tls's own). On macOS, where a `dup`
shares both, each timing passes before the change and after; Windows is
told by CI's `windows (http)`, which runs fennec-http's. So the one handle
is held on every platform by the handles' numbers, which a `dup` cannot
share: fennec-tls's test compares `socket()`'s with `get_ref()`'s, a
dial's and an accept's, and conn.rs's
`a_tls_connections_socket_is_its_sessions_own_handle` a served
connection's `Conn::socket` with its session's `get_ref`.

*Counted.* `fennec_client_timeouts_total{reason}`, the router's
`fennec_router_client_timeouts_total`, counts each connection so ended by
the bound it ran past, named by its flag: `header` (the request's time --
over TLS a first record not whole too), `idle` (a request silent part
way), `write` (a write its client took nothing of: `--write-timeout`, or a
stream's own bound, an event stream's `stream_write_timeout` or a node
stream's `SILENCE`). Each is counted where its bound is found run out --
`Paced`'s reads, `&Conn`'s writes and `write_or_hold`'s blocking one -- on
the connection's thread, in its shard ([Metrics](#metrics)), before a 408
is written: a cut is a connection's once. A connection silent between
requests is closed uncounted, keep-alive's and no client's slowness. A
write's `WouldBlock` is its timeout's: a served socket blocks, and a
stream writing without blocking goes through `write_or_hold`, whose first
write would block as often as its client is behind. A process counts its
node's and its router's connections alike, as its refusals.

Rejected: a deadline from the `Content-Length` declared, which hands a
client declaring a gibibyte twelve days before its body's first byte and
leaves a chunked body unbounded -- the bytes that came earn the time
instead; a deadline looked at between reads with no timeout set, which a
read waiting out the idle timeout overshoots by as much -- 70 s, not 10;
a bound on the whole request (Node's `requestTimeout`), which cuts a large
upload on a slow link where a rate lets it through; a head bounded apart,
as Apache's 40 s, which its size bounds already; a request's first 64 KiB
earning nothing, the first version, above; and a deadline on a whole
answer, which would cut a gibibyte image moved across regions over a slow
link: a client that keeps reading, however slowly, is not cut, as a
stream's is not. A cap of connections a peer address, which bounds what a
client with bandwidth to spend can hold, is not done: these bounds hold
each connection to its request's time, not a client to its share of the
slots.

Tests: `tests/server.rs`'s `a_trickled_head_is_cut_at_its_deadline` (a
header a byte every 50 ms, each inside the 60 s idle timeout: 408 at the
600 ms asked, and the slot of a ceiling of one served again),
`a_trickled_body_is_cut` (a body trickled from its start, cut at the
request's time; a KiB of it sent at once, a second later; one of 10 KiB
coming at twice the rate, its first 2 KiB at once, read whole and
answered with seconds to spare, where the first version cut it at the
600 ms), `an_unread_answer_frees_its_slot` (forty answers of a mebibyte
asked and none read: the slot served again once a write took nothing for
the 300 ms asked) and `a_header_timeout_past_the_clock_is_none`
(`Duration::MAX`, a mebibyte's body answered); `tests/tls.rs`'s
`a_trickled_head_over_tls_is_cut_at_its_deadline` (a record a byte: 408),
`a_record_trickled_in_parts_is_cut_at_the_requests_time` (a request's one
record a byte every 50 ms through a proxy: ended unanswered at the 600 ms
asked, where rustls's read lasted the six seconds the record took) and
`a_requests_time_over_tls_runs_from_its_first_records_first_part` (a first
record's first byte, 3 s of nothing, then its rest: the request cut at
the 5 s asked, 408, before the rest of its head goes at 7.5 s, where a
time started at the record's end answered it 200); fennec-tls's
`read_by_bounds_a_record_that_comes_in_parts` (a record of some 220 bytes
a byte every 50 ms, each well inside the socket's ten seconds: cut at the
400 ms asked, its `By::Within` left `At` the bound from its first part,
then read whole once the rest came, its first part kept) and
`read_by_earns_a_records_time_by_its_bytes` (150 bytes of a record at
once and the rest held: cut no sooner than the 400 ms and the 750 ms they
earned at 200 a second). `tests/refused_counts.rs`, a binary apart, counts
a trickled head under `header`, a half head on a server with no
`--header-timeout` under `idle` and forty unread answers under `write`,
each once and the others not. fennec-shard's `tests/slow_clients.rs` holds
the router to `tests/server.rs`'s three, by name, and its
`tests/refused_counts.rs` counts its trickled head. Before, a byte every
50 ms was never cut, each read inside the idle timeout, and the unread
answers held the one slot until their client went.

*Under load.* `make slow-client-check` (`tools/slow_client_check.py`)
runs a release `fennec-server` on loopback at `--max-connections 50` and,
for five minutes, twice as many clients holding connections badly -- a
third trickling a head a byte every half second, a third a body declared a
mebibyte, a third asking forty 1 MiB answers and reading none -- each back
as soon as it is cut, a refusal (503) after its `Retry-After`, beside one
client asking a row every 50 ms on a connection kept alive from the start.
It fails on that client's failure or a p99 past a second, and on a
trickler living past its bound or answered other than 408; its server and
its loops end with it (`--exit-on-stdin-close`, the Makefile's trap). Two
runs, both on macOS arm64. The first, written down on 2026-11-13, was the
first version's -- before a request earned its time from its first byte,
and before the bounds landed (#672, 2026-11-21) -- under a 1-minute load
of 30 to 50 from other sessions' builds: the kept-alive client 5 298
requests, p50 0.3 ms, p99 9.0 ms, none failed; 625 heads and 569 bodies
cut at 10.0 to 10.1 s, each 408; 50 readers let go at 60.6 to 60.8 s,
twice the write timeout; 15 257 refusals met, a fresh connection every 5 s
refused 57 times of 59. The second (2026-12-06) is the landed code's, main
at `61d82946`, the 1-minute load 1.9 at its end: the kept-alive client
5 322 requests, p50 0.3 ms, p99 0.6 ms, 2.1 ms at most, none failed; 559
heads cut at 10.5 s and 505 bodies at 10.5 to 10.6 s, each 408; 63 readers
let go at 60.1 to 61.3 s; 15 290 refusals met, a fresh connection refused
58 times of 59. The half second between the two runs' cuts is the
earning's on a quiet machine, and by a narrow margin, though a byte every
half second earns 2 ms a second. A request is cut where a read returns,
which is at the next byte while the wait set cannot run past the bound by
more than an eighth of `--header-timeout` (*Where the bound is kept*); the
first version's ten seconds, by its cuts, ran out as a trickler's 21st
byte came, the one its count puts at 10.0 s, and a head's bound is now
10.07 s, ten seconds and what its 72 bytes earn. That byte leaves later
than counted: a turn of the trickler's loop, a byte and a `recv` bounded
at half a second, took 501.8 to 502.0 ms for four head tricklers against a
release build of that code, each byte's time kept, the 1-minute load 2.0
to 2.1, so the 21st left 10.04 s in, 30 to 34 ms inside the bound, and each
was answered 408 as its 22nd came, at 10.54 s. A turn past some 503.5 ms
-- 10.07 s over twenty -- puts the 21st byte past the bound and the cut
back at 10.1 s: with the `recv` bounded at 0.503 s, a turn 504.8 to
505.0 ms, the same build answered 408 at 10.10 s. So a later run of this
code under load may read 10.1 s, as the first version's did, and is no
regression: the two runs differ in their load as in their code. A probe
sending as the check's tricklers do, six connections against a release
build of that code, read the gaps so: a head a byte every half second
answered 408 at 10.54 s, its bound at 10.07 s; a byte every 0.3 s, at
10.27 s against 10.08; every 0.05 s, at 10.28 s against 10.24. A slot a
cut frees goes to whoever asks first, mostly the trickler cut from it --
these bounds hold a connection to its request's time, not a client to its
share of the slots.

Instruction counts, `make instr-compare` over `--bin` builds of
`served.rs` (fennec-http) and `routed.rs` (fennec-shard: a tenant's row by
id through a router in front of a node), each against origin/main f104d32e
with this branch's example copied in; 8 re-signed identities a build, 7
rounds, each run started under a 1-minute load of 4, macOS arm64, rustc
1.99.1; instructions a request, the mean of each build's 8 identities'
medians:

| program, mode | main | this branch | difference | SE | |
|---|---|---|---|---|---|
| `served` `file` | 119 269.4 | 120 703.4 | +1 434.0 (+1.20%) | 1 136.9 | inside 2 SE |
| `served` `node` | 124 584.1 | 124 579.4 | -4.7 (-0.00%) | 254.6 | inside 2 SE |
| `served` `put` | 145 641.3 | 146 069.5 | +428.2 (+0.29%) | 245.0 | inside 2 SE |
| `served` `pipelined` | 76 673.0 | 76 810.9 | +137.9 (+0.18%) | 245.3 | inside 2 SE |
| `routed` `read` | 287 584.2 | 288 338.8 | +754.6 (+0.26%) | 768.1 | inside 2 SE |
| `routed` `pipelined` | 244 535.4 | 245 214.4 | +679.0 (+0.28%) | 437.3 | inside 2 SE |

Every difference is inside 2 standard errors. `file` is noisy: its two
builds' identities spread 118 000.7 to 122 835.4 (main) and 118 330.8 to
124 049.6 (this branch), the SE 1 136.9, so its +1.20% is not a figure the
run supports as a cost; the other five modes, with SEs of 245 to 768, read
-0.00% to +0.29%.

## Closed streams

**A stream's client is watched as it waits** (`conn::watch`, `sse::serve`,
`Hub::wait`; the router's `upstream::Answer::relay`). A stream's thread
waits on its hub's `Condvar` between events, and a socket wakes no
`Condvar`: a client that closed its stream was found at the server's next
write to it, the keep-alive line `--http-keepalive` writes 20 s after the
last. Until then the stream held its thread, its place under
`--http-max-streams` and its place in its tenant's quota of streams.
Through `fennec-shard` it was longer: the router's thread blocked reading
the node's stream, so it found its client gone only as it wrote the node's
next keep-alive line, and the node found the router's connection gone at
its own write after that. examples/collab met it (gap 21): a stream closed
with nothing written left its room's quota of two full for 61 s, a third
replica told `quota: "streams"` meanwhile and backing off to 18.5 s
between its tries.

**On a node, one thread watches every waiting stream.** The watcher is the
process's, begun with its first stream: a `poll` (`WSAPoll` on Windows) of
every armed stream's socket and of its bell, with no timeout. A socket that
moves -- its end, its reset, bytes -- is disarmed, out of the next `poll`;
its stream's flag is set and its stream's group of the hub stirred
(`Hub::stir`: a hub's streams wait 32 to a `Condvar`, filled in order, and
a stir tells its stream's group alone; a stream woken there for another
waits on, and a write, a close and the shutdown end every wait -- see "A
close wave" below). The stream reads its flag in
`Hub::wait` under the lock the stirring takes, so a move before its wait
began is not slept through, and once woken looks at its client without
waiting, on its own thread: `Conn::peer`, a peek of a plain socket, a TLS
session's records read in (`fennec_tls::TlsStream::peer`), whose
`close_notify` is the end it is. Its end or its reset ends the stream.
Bytes of a next request -- a client there, which a client gone sends none
of -- leave it watched no more, its end found at a write as before: the
bytes stay unread, and the socket armed again would wake the watcher at
once, every round. Records with no plaintext (a key update) are taken in,
and the socket is armed again (`Watch::again`). Over TLS the session is
looked at once before the socket is first armed: a `close_notify` that
came in the read that brought the request is in the session, and the
socket shows nothing more for a `poll` to wake at. Sent back to back with
the request, it left a stream its place till its keep-alive line in one
trial of two (found in review); the relay looks first for the same reason.
The look is once a stream over TLS, 0.65 us on an M1 (a quiet session's
`TlsStream::peer`, 100 000 in a release build, three runs of 0.65 to
0.99 us), never on an event's path.

A stream that begins, ends or is armed again rings the bell -- a pipe; on
Windows, whose `WSAPoll` takes sockets alone, a datagram between two
loopback sockets connected to each other -- for the watcher to `poll` the
list again. A ring writes only where the bell is not rung already
(`Watcher::rung`), cleared once the bell is read off and before the list
is read again, so a ring that wrote nothing was made after a change the
next read of the list sees, and a pipe holds a byte or two at most: its
write never blocks. A ring that did not go out (`Bell::ring` says whether
it did) clears the flag again, so the next ring tries: on Windows a
datagram's `send` refused once left it set, no ring after it wrote, and
every stream begun, watched again or ended since waited on some other
socket to move for the list to be read again -- one ending under a `poll`
for that `poll` to end (found in review;
`a_ring_that_did_not_go_out_is_tried_again_at_the_next`, a watcher of the
test's own whose ring is made to fail once). A full pipe already holds a
ring, and is a ring sent.

**A socket is out of the `poll` before it closes.** A stream that ends
while a `poll` holds its descriptor rings and waits that round out before
its `Watch` is let go (`Watcher::forget`), and the `Watch` drops before the
connection: closed under a `poll`, its number taken by the next connection
would be watched in its stead, and that connection's moves woken the wrong
stream. The wait is only where the round under way took the socket in
(`Entry::polled`): a stream that ended because its socket moved was
disarmed, and waits for nothing. The wait is bounded: every 10 ms
(`AGAIN`) the stream rings again until the round ends. Its own ring may
not have gone out -- on Windows a datagram's `send` refused -- and the
retry at the next ring helped only a stream that came after: with no
other stream to ring and no socket to move, the round never ended, and
the ending stream's thread and its places under `--http-max-streams` and
in its tenant's quota were held with it (found after wave BJ;
`a_watch_whose_own_ring_failed_is_let_go`, its ring made to fail with its
socket in the `poll`, waited out the test's minute before the bound). A
round ends within microseconds of a ring that went out, and a ring while
the bell is still unheard writes nothing, so a round that is slow to end
costs a flag's swap each 10 ms; idle, nothing waits, so no timer runs. A
wake runs on the watcher's thread
under its lock, so what it reaches -- a hub, a relay's node connection --
is still there; none blocks. A watcher whose `poll` fails (other than
interrupted) says so and ends; every stream then is found at its next
write, as before, and nothing waits for a round that cannot come.

**The router's relay is watched by the same thread.** Its relay's
thread sits in a read of the node's stream (`io::copy`), which no socket
of the client's wakes. Its client's socket is watched as a node's stream's
is (`upstream::Answer::relay`), and its wake cuts the node's connection as
a failover's cut does (`Flight::end_stream`, `Flight::cut`): shut down both
ways, which ends the read, under the flight's word, so the descriptor is
not closed under the shutdown. The relay then looks at its client as
`answered_or_gone` looks at a held request's (`upstream::looked`): its end
or its reset is `Relayed::Left`, the client's connection ended with no
`close_notify` (`Conn::cut`); the node reads the router's end and lets the
stream go as its own watcher wakes it. A client that sent bytes on its
stream and is there -- over TLS a record with no plaintext too, which a
node takes in and watches on -- has its stream ended all the same, an
error, to open again: an SSE client sends none, and the read the cut ended
cannot be taken back. The wake cuts before anything is looked at, on the
watcher's thread, which must not block on a session another thread writes
through. On Windows, where a flight keeps no descriptor to shut
(`Flight::shut`, as for a failover's cut), the relay finds its client gone
at its next write, as before.

**An end is taken for gone, a half-close too.** A client that shut its
writing and reads on cannot be told from one that closed (a TCP FIN
either way): a stream ends at either. HTTP clients do not half-close a
request whose answer they read, and Go's server and nginx read the same
end as a client gone. The router's held requests pass a client's end on
to the node instead, a half-close of their own (`answered_or_gone`): a
claim answered to nobody costs the job it took, where a stream ended early
costs its client a reconnect it would make anyway.

**Rejected.** A thread a stream reading its socket: twice the threads, and
`--max-connections` is threads. A timed wait, the stream looking at its
socket every so often: a wakeup a stream an interval, a thousand idle
streams a thousand, and a close found an interval late. The stream waiting
in a `poll` of its own socket and a pipe of its hub's: a write would ring
every stream's pipe -- or one pipe all of them read, which none can empty
for the others. A duplicate of the descriptor for the watcher: the
connection then closes only when the watcher lets its copy go, the FIN
held, and on Windows a duplicate is its own handle (see the TLS rule). A `poll`
of the node and the client in the relay's own thread before each read,
built first: the router's CPU an event relayed went from 14.7 and 15.3 us
to 17.7 and 17.4 (30 000 events through one stream, macOS, two runs each),
a `poll` an event where the read alone was its wait. `epoll` and `kqueue`: the
list is rebuilt for a `poll` only as streams begin and end, and a system
call each per platform more would hold nothing a `poll` misses.

**What it costs.** Measured with release builds of this change and of its
base, each a `--dir` node (`--sync off`) and a router in front of it on an
M1 (macOS 26), every server on port 0, the load average under 3.5 for the
figures kept and two pairs run at 4.3 to 7.9 discarded. A stream closed
right after its seed, nothing written to it, at the default keep-alive
(20 s): the next stream of a tenant whose quota of streams is one was
admitted 40.0 s later at the node, three trials, and 80.0 s through the
router (the first keep-alive line after a close is taken in by the
socket, the second fails); with the watch, 0.17 to 0.32 ms at the node and
0.33 to 0.45 ms through the router, the next stream's own open included.
An event's path: 30 000 writes to the node over one kept-alive connection,
32 streams on the node and one through the router, the processes' CPU
read before and after: the router's an event relayed 16.36 us before and
16.34 after (and 14.68, 15.34 before against 16.34 after in runs a few
minutes apart), the node's 22.25 s against 21.76 and 22.07 -- no change
the runs can tell from their spread. Idle, those 33 streams for 30 s: no
CPU either way past top's 0.01 s, and idle wakeups alike (the node 4 to 17
in either build, the router 1 to 3). Size: fennec-server's `__text` 8 448
bytes more and its file one 16 KiB page, fennec-shard's `__text` 7 680
bytes more and its file 64 bytes (aarch64, `size -m`).

**A close wave stirs its streams' groups, not the hub.** Stirring the
hub, as #919 did, told its one `Condvar`: every waiting stream woke at each
client's move and ran a turn, its look at the change ring under the
database's lock, to find nothing. A hub's streams now wait 32 to a
`Condvar` (`Hub::join`, the first group with room), a stir tells its
stream's group alone, and a wait a stir for another stream woke goes on to
its time (`Mark::told` moves only at a write, a close or the shutdown); a
write tells each group one waits in, so a hub with no stream makes no call
where it told its `Condvar` at every write. Measured with release builds of
main at f8f70853 (#919) and of the groups on an M1 (macOS 26): a `--dir`
node, `--sync off`, one tenant, 1 000 streams of one collection (one hub)
from one client process on loopback, never more than 1 003 connections
open; three runs of each build in turns, each begun at a load under 3.5
(1.4 to 2.8 at its rounds). Each run took five rounds of: five writes with
no wave; 100 streams half-closed at once with nothing written, the node's
CPU in the second after (`proc_pid_rusage`, the idle rate taken off) and
each end the node wrote read by its client -- the node reads the FIN a
close sends, and the client reads when the stream's place was freed; a
reconnect of 100; 100 half-closed at once with a write right behind them,
that write's event timed at the last of the other 900 streams against the
same run's 25 writes with no wave; a reconnect of 100. Minimum, median and
maximum of each build's 15 waves:

| | main f8f70853 | groups of 32 |
|---|---|---|
| node CPU a close | 734 / 1 564 / 2 778 us | 135 / 174 / 437 us |
| the last end read, after the first shutdown | 10.4 / 27.5 / 40.5 ms | 3.8 / 7.4 / 10.2 ms |
| the write behind a wave: its last event less the run's median with no wave | -1.5 / +5.3 / +23.8 ms, 6 of 15 inside the run's range | -0.6 / +0.8 / +16.9 ms, 10 of 15 inside |
| a write with no wave: node CPU, its last event (medians) | 89.6 ms, 18.1 ms | 67.9 ms, 15.8 ms |
| a reconnect of 100: node CPU, the last seeded (medians) | 44.9 ms, 17.9 ms | 42.0 ms, 17.9 ms |

A write with no wave spread 2.6 to 12.1 ms within one run, so one write
behind a wave weighs little against it: the groups' +16.9 ms came in a run
whose writes with no wave took 9.4 to 17.5 ms, and their two other runs'
waves fell between -0.6 and +2.6 ms. Before #919 (d6a69c95) a close cost
nothing when it came, its stream found at its next keep-alive line: the
first place of a wave came back 21.1 s after it in each run (a probe
every 2 s).

**Why 32.** A scratch build taking its group size from the environment,
two runs of each size in turns, the same harness: groups of 1, 8 and 32
cost a close 168, 162 and 190 us of the node's CPU (medians), the write
behind a wave +0.1, +1.2 and +0.7 ms (at most +1.3, +3.4 and +2.1), and a
write with no wave 85.5, 72.1 and 69.8 ms of CPU, its last event 18.8,
16.1 and 16.1 ms. What a close costs is its own stream's end -- its wake,
its look at the socket, the watcher's round, the close -- not the wakes of
its group, while a `Condvar` a stream makes a write call 1 000 times and
costs what the hub's one `Condvar` did. Why groups make a write's fan-out
cheaper than one `Condvar` is not measured here. Tried first and not kept:
one `Condvar` whose stirs only the moved stream answered, the others
waking to wait on -- 130.1, -1.9 and 34.1 ms of CPU for 100 closes, the
write behind them 20.1, 9.6 and 24.0 ms at its last stream, since each
stir of a wave woke again every thread back in its wait.

**A stir's test counts the wakes a ring made.**
`a_stir_wakes_its_group_and_ends_its_streams_wait_alone` waits 64 streams
in two groups, stirs one and counts the waits woken. It counted every
return of a wait, and on 19 December a Windows runner's stir "woke 96 of 64
streams' waits" (`windows (http)`, job 155976408184, one failure in 30 runs
of that job since the test came with #925; none in the Linux and macOS
jobs). Rust's `Condvar` on Windows is `WaitOnAddress`, which Microsoft
documents as allowed to return with nothing told, and the base's test
counted every return. The log holds the count alone; 96 is consistent with
the stir's 32 and one such return of each of the 64 waits: the base's test
with every wait woken once before the stir, nothing told, and its first
look after the stir 15.6 ms later (a Windows `Sleep(1)`), failed with "woke
96 of 64" on an M1; looked at sooner, it failed with 48, 64 or 65, a count
whose snapshot of begun and woken waits came out whole before the stir's
wakes were in. Another split fits the log too and is not ruled out: the
stir's wake of its group's address returning the other group's 32 waits as
well, which would be a Windows stir waking threads of other groups. No test
here can tell that from the platform's own wakes; the test holds what the
code rings, and the close wave's saving on Windows is not measured. Not a
wait's time -- its waits are two minutes and the count came within the
look's minute -- nor a group placed otherwise: `Hub::join` fills groups by
count alone. The job took 120 s because the assertion failed inside
`thread::scope`, which joins the 63 waits left before the panic goes on. A
count of waits begun held a second such failure: it passes `n` at a
platform's wake, and a look for it equal to `n` would have waited its
minute out.

The test now counts what the code rings. A group's `Condvar` sits in a
module of its own (`bell::Bell`), so nothing else in `sse.rs` reaches it:
every wake of a group, a stir's, a write's or one written anywhere else, is
`Bell::notify_all`, which in test builds counts its rings and takes the
waits on it then as owed. A wait that comes back, under the hub's lock,
with its bell rung since it began came back to a ring, any other to none: a
stream holds the hub's lock whenever it is not in its wait, so a wait a
ring reached comes back to it however the platform woke it. The one wake
not counted is the test's own, as the platform's (`Bell::platform_wake`,
test builds alone). Counted first where a group was told (`Group::tell`), a
stir that told its group and woke another group's `Condvar` directly
passed, the other group's 32 waits taken for the platform's, where the base
had failed it; written so now, that wake is a ring, and the test fails. The
test waits for every wait a ring reached to be back (`owed`), so a ring of
another group is counted, not raced; reads each group's waits under the
lock for "every stream waiting"; wakes every wait itself before the stir
and the other group's as the stir rings, as the platform may; and holds
that the stir rang its group alone, woke each of its waits -- the stirred
stream's too, unless a platform's wake brought it to its flag first -- and
none of the other group's, and ended that stream's wait alone, its own ring
the one wake its group had after it. A failed assertion closes the hub
(`Hub::close`), so the test ends then. It fails with the stir ringing every
group, ringing none, ringing its group and waking the other's `Condvar`
directly (the review's mutation, which the head before this passed in
0.01 s), a wait ended at any wake, every stream on the first group's
`Condvar`, one group a hub, and a bell that counts a ring and wakes no one,
each in a second but a missing ring, which fails at the look's minute
(61 s; 121 s where the close rings no one either). In `docker run --cpus=3`
beside four busy loops (Linux, aarch64) the base's test passed 300 runs of
300 -- Linux's futex `Condvar` made no such wake there -- and failed both
runs with the platform's wakes injected, 120 s each; this test passed 1 000
of 1 000, the platform's wakes in each. The release build's code is
unchanged: `Bell` holds the `Condvar` alone and its calls are the
`Condvar`'s, and fennec-http's release assembly (one codegen unit,
aarch64), base and this, holds the same 2 842 functions and 609 346
instructions, none differing once labels, constants' and exception tables'
numbers, symbols' hashes and impls' indices are taken out and `Arc<Bell>`'s
`drop_slow` is read as `Arc<Condvar>`'s, the one name that moved -- so the
close wave was not measured again.

## Dialing HTTPS

**Every HTTP dial takes HTTPS by its URL** (`fennec_http::dial`). An
address dialed over TLS says so, `https://host:port` where a plain one is
`host:port` (`dial::tls_of`), and one module dials both: a replica's
follower and `fennec backup`/`archive` (`replication::Upstream`), a node's
archive stream (`node_archive`), a tenant following its primary at the
router's word, the router's pool -- every forward, relay to a region's
routers, query across tenants, `/_admin/` call, health probe and lease
grant (`fennec_shard::upstream::dial`) -- the OTLP exporter
(`trace::Endpoint`) and the `fennec mcp --url` bridge. `--follow` is
PostgreSQL's wire, fennec-wire's, TLS since slice 1. Nothing else in the
crates dials: `/_metrics` is scraped, never pushed, and the Datadog kit
reads the scrape.

*The handshake is the dial's last step, bounded.* `dial::connect`, the
router's `dial` and `connect_watching` connect, then `dial::secure` runs
`fennec_tls::Client::dial_within`: the whole handshake inside the dial's own
bound (`replication::CONNECT`'s 5 s, the pool's connect bound, the
exporter's timeout), each read and write waiting the time left, as
`Server::accept_within` bounds an accept -- rustls's `complete_io` bounded
each read, and a server trickling a byte short of it held a lease grant as
long as it liked (`dial_within_bounds_the_whole_handshake`,
`a_handshake_never_answered_is_a_timeout_at_the_dial_s_bound`). The
router's dial holds its lookup, each connect and the handshake to one
deadline (`dial_over`): each given the whole bound, a lease grant to a node
slow at all three took three times its own. A forward's connect
(`connect_watching`) gives the handshake what is left of its try's
deadline, and looks for a failover of its tenant's bucket (`Pool::moved`)
before the handshake writes the connection's first byte and again where
it fails, as it does after a connect: a node stalling its handshake as its
tenant is failed over holds the forward no longer than a connect to it
would, and the forward goes back to the directory (`Ended::Moved`). Nothing of
the caller's goes before the handshake ends, so a certificate refused --
an unknown issuer, another name -- is refused before a byte of a request,
its token among them: the server reads the client's alert (counted under
`alert` in `fennec_tls_handshakes_failed_total`) and no request
(`a_name_the_certificate_does_not_hold_is_refused_before_a_byte_is_sent`,
`a_replica_follows_its_primary_over_https`). The name held to the
certificate is the URL's host, sent as SNI; ALPN offers `http/1.1`.

*Whom it trusts.* Mozilla's roots, compiled in (`webpki-roots`), or with
`--tls-ca <pem>` -- on `fennec-server`, `fennec-shard`, and `fennec backup`,
`archive` and `mcp` -- that file's CAs in their place, never beside them:
a cluster on a private CA is not also reachable by whatever a public CA
signs for an address of its network. One flag a binary rather than one a
URL: every dial of a process has one trust (`dial::trust_ca`, set as the
flags are read, before any dial), one `fennec_tls::Client` whose session
cache resumes a session across connections to one server. A refusal under
Mozilla's roots says `--tls-ca` names a private CA. No client certificate
is sent; a node knows its router by the admin token, as before.

*A stream is either.* `dial::Stream` is `Plain(TcpStream)` or a boxed
`TlsStream`, `Read` and `Write`, `socket()` for options, `poll` and the
shutdowns: a replica's halt and a failover's cut shut the socket beneath
the session, and the thread reading through it meets its end. Without
the `tls` feature the TLS variant is a type of no value, as `conn::Conn`'s
is. A request's head and body go in as one plaintext
(`http::write_parts`, `Write::write_vectored`), one record under 16 KiB
and its records one `writev`, flushed once; that flush tells a failure to
send what the session took, so a request that never left is still told
unsent. A connection kept is looked at through its session (`open`,
`Stream::peer`): a session ticket or key update is no answer, a
`close_notify` -- the node's idle timeout, which slice 2's server sends --
the end it is. A held request watches the node's socket for its answer,
and over TLS reads what moved as TLS before it stops watching its client:
a fresh connection's session tickets arrive as its first request waits,
and taken for the answer, the head's read waited on and a client's end
went unpassed (`a_held_request_watches_its_client_past_the_session_s_tickets`).
The client's end is passed on as a `close_notify` and the socket shut for
writing (`Stream::end_writing`), which the node reads through its session.

*The router's pool is generic over the transport.* Its connection,
exchange and an answer's reads are `Conn<S>`, `exchange<S>` and
`body_over<S>` over `upstream::Wire`, implemented by `TcpStream` and by
`dial::Stream` (its TLS variant, there): a node's pool entry
(`upstream::Kept`) reads the scheme off the address once, as it is made,
and keeps where the `host:port` its `Host` names begins, and a request
takes both with its first pooled connection under the one lock it took
before (`Pool::first`), a match on the transport a request where there was
none, and none a read, write, flush or look. A plain request runs the
code it ran before TLS; an answer's reader is matched once a body read
(`upstream::Reader`), a stream's once a read. The first version held
`dial::Stream` in the pool, a match at every read, write and flush, a
look's match and a prefix test or two for `Host`: a relay's requests a
second 2.1% under main's in the review's nine rounds (-2.4% to +0.6% a
round), and 0.5 to 2.4% under in every round of an earlier five.

*The router's addresses carry the scheme.* A node recorded at
`https://host:port` is dialed over TLS; `http://host:port` is recorded bare,
as before (`node_addr`); a region's routers and a copy's `follows` are URLs
already, and `dial::url_of` writes a node's (`https://` kept, `http://`
before a bare one) where a node is told whom to follow. The pool's key is
the address as recorded, so a node's TLS connections are kept apart from
any plain ones, and `Host` is the authority alone. A field beside the
address (`tls: true`) was the alternative: a router from before -- a
standby following the directory, a binary rolled back -- reads a
directory's unknown field as nothing and would dial the node in plain HTTP,
the node's admin token in its first request, where a scheme it cannot
resolve sends nothing. That is the upgrade's order (RELEASING.md, `make
upgrade-check`): every router -- each region's, each standby -- and every
node a tenant may follow from before a node is recorded at `https://`.
An older router fails to resolve such an address, so it relays nothing to
the node and grants it no lease (its lease lapses, and with a standby it is
failed over); an older node refuses to follow an `https://` primary
(`--replica-of names a node`), taking nothing.

*What it holds.* The pool's rules are the transport's, not the socket's:
a pooled connection looked at first, a resend judged by `Stage`, the cut
by the descriptor under its word (`ANSWERING`, `CLOSED` before the close
-- the session's socket closes as its `Conn` drops, after its flight is
marked), each over TLS as in plain HTTP (`a_cut_ends_a_request_out_over_tls`,
`a_tls_connection_is_kept_and_let_go_of_at_its_close_notify`); a node
whose handshake fails was sent nothing, `Stage::Unsent`, the router's 503.
A replica's `Feed::wait_sent`, `SENT_WAIT` and `Sender::held` are the
primary's side and unchanged: what the stream writes it writes through
`&Conn`, over TLS since slice 2. `a_router_relays_leases_and_fails_over_nodes_serving_https`
runs three leasing nodes on HTTPS under a router: a tenant made, written
and read through it, its copy following over TLS, a lease round, then
its node cut off, failed over and written again.

*What it costs.* `make tls-dial-bench BASE=<main's fennec-shard>`, macOS
arm64, five rounds each begun under a 1-minute load of 2.5, the turns
rotated, a row by id relayed through the router to a `--dir` node, eight
clients kept alive: main's router 70 493 requests a second at a p50 of
42.5 us, this tree's over the same plain node 69 983 at 42.7 us, and over
the node serving HTTPS 67 632 at 46.3 us -- a record sealed and opened each
way on the router's link. Those plain figures were the first version's,
`dial::Stream` in the pool; the generic pool's ([above](#dialing-https)),
nine rounds of 10 s each begun under a load of 1.5, are in the PR. A lease
round over three nodes, its connections kept, p50 61.0 us plain
and 61.1 over TLS (p99 88.0 and 103.5); a dial alone, the lookup, connect
and handshake a grant to a node with no kept connection pays first, 31 us
plain and 595 us over TLS -- against a lease's seconds and a grant's third
of one, nothing a round waits on. `fennec-shard` grew 5 251 968 -> 5 550 256
bytes (+291 KB: rustls's client half, webpki's verifier and Mozilla's roots,
the router's first dial over TLS), `fennec-server` and `fennec` one 16 KB
page each (6 064 144 -> 6 080 672, 4 459 632 -> 4 476 176), the client half
being theirs already for `--follow` and `fennec import`.

## OpenAPI

**The OpenAPI document is held to the routes** (`fennec_http::openapi`,
`GET /_openapi.json` on a file's server, a tenant node and `fennec-shard`).
An OpenAPI 3.1 description of every REST route is part of the API, not an
extra: what Swagger UI, Redoc and an SDK generator read, and what a client's
contract test checks itself against. It names each route's parameters, the
query string's clauses, its body (a statement and its `params`, a
document, a description), its answers and the refusal's `{"error": ...}`
with a 503's `retry_after` and `Retry-After`, the headers that carry
meaning (`Idempotency-Key`, `Fennec-Wait`, `Fennec-After`,
`Fennec-History`, `Fennec-Read`, `If-None-Match`, `X-Request-Id`, a hook's
signature headers), the bearer schemes a server takes (its token, a scoped
JSON Web Token, a node's admin token, the replication token, a router's
`--token`) and a subscription as `text/event-stream`.

*One table, written once.* `OPS` holds a row a route: method, path, where it
is served (a file's server, a node's root, a router's root, below a
tenant), its id, tag, summary, the flags it is served under
(`x-fennec-flag`, and below a tenant where they differ), whether its GET
answers HEAD, the token it takes, its query and header parameters by their
component's name, its body and its answer. `build` writes the paths from
it, a node's and a router's tenant routes under `/t/{tenant}` with their
ids prefixed (`tenantQuery`: a node holds `/_whoami` and each tenant's
both, a router `/_replication`; a tenant's operation has one id through
either, so a client written from a node's document calls a router); the
components -- schemes, parameters, headers, schemas, the refusals -- are one
JSON string written by hand. No serde: the crate's own escaping, as every
answer is written. A document is built the first time it is asked, once a
process (`OnceLock`): 75 KB for a file's server, 98 KB for a node, 77 KB
for a router at its version 4.

*An answer is open, and says so.* What a 1.x adds to an answer -- a member, a
word, a form -- a client made from 1.0's document has to take, and such a
client reads the document more strictly than its keywords say: OpenAPI
Generator, which the reference names, takes an object that says nothing of
`additionalProperties` for a closed one, holds a value to its `enum`, and
refuses an answer that is two alternatives of a `oneOf` at once. Read so, 8 of
26 answers of a live server were refused as they were: `Answer` was `Rows`,
`Faceted` or `Outcome`, and the last two, two open objects requiring nothing,
were both every write's, a batch's and a facet's, whose `affected`, `ok` and
`results` neither named; and with one member more, 14 of 20 answers of the
other routes. So every object an answer holds writes `additionalProperties:
true`, one described in words alone too, but for one: `facets` is a map by the
field's name, each member a list of counts, and a facet of another shape comes
as a member of its own beside it. No answer has an `enum`, its words
told in the description with that a later server may name others; and the
alternatives of a `oneOf` differ by their JSON type -- `Answer` is a list or one
object, `AnswerObject`, which lists what any of its forms holds -- or each
requires members of its own, as `SchemaRefused`'s plan and its `Error` do: a
1.x adds no `error` to a plan. A request's body stays closed, its enums with
it, since there the server refuses what it does not know.
`an_answer_takes_what_a_later_server_adds` holds the three documents to it, and
fennec-server's `every_kind_of_answer_is_one_the_document_says_with_room_for_more`
the answers, each as it is and with a member more. None of it is a break by
the check ([below](#compatibility)), the document's version as it was, 2 KB
more of a document no request but its own pays for. Rejected: `anyOf`, which
fits every answer, and by which a reader taking the first that fits reads each
write as `Faceted`, that has no `affected`; and a schema of its own for
`/batch`, thirteen breaks.

*No token, the admin routes marked.* The document is the binary's, the same
for every server of its kind whatever its flags or its data, so it reveals
nothing the source and the docs do not, and asks no token, as `/_health`
and the studio's files ask none; it is answered before tracing and the
routing, as they are, and after the CORS preflight, which is every path's
(above it, a page's preflight for the document was its 405), under
`--http-cors`'s headers so Swagger UI on another origin reads it. Its
`info.version` is the document's own (`DOCUMENT_VERSION`), never the
build's: a version is what a scan matches against advisories, and `GET /`
names it only to a token; it moves by hand where an operation's contract
changes. A node's `/_admin/` routes are described, each naming the `admin`
scheme, not hidden from a caller without that token: a document that varied
by caller is one neither Swagger UI nor a generator expects, and would hide
no route. A route served only under a flag says so instead of leaving the
document to vary by flags, as each place serves it: a file's `/_changes`
under `--cdc`, a node's tenants' under `--replication-token` (`--cdc`
refuses `--dir`); a file's hook under `--hooks`, a tenant's under
`--admin-token`, whose routes set its secrets (`--hooks` refuses `--dir`
too); every `/_admin/` route under `--admin-token` (404 without), the
lease's with `--lease` beside it; `--mcp`, `--studio` and
`--replication-token` where they are.

*HEAD where it is answered.* A GET answering HEAD lists a `head` operation
beside it, its status and headers with no body (`Op::head`). A document
saying "a GET answers HEAD too" was false: the change feed and its
consumers, a replica's stream and status, a subscription and every
`/_admin/` read answer GET alone, 404 to a HEAD.

*The router serves its own, from the same table.* `fennec-shard`'s
document is what a tenant's client calls through it: each tenant's routes
below `/t/{tenant}`, which it forwards as bytes to the node, and the
router's own at its root -- `/_metrics` (its `--token`, the `router`
scheme, none where it holds none), `/_studio/`, `/_replication` (its
directory's stream to a standby, under `--replication-token`) and the
document itself. Relaying a node's was rejected: a node call and its token
for a document the router's own binary already holds, of the same version.
Its `/_shard/` routes are its admin's, in the sharding reference, and left
out.

*Held to the routes by tests, not by a table the dispatcher reads.* One
table the dispatcher and the document both read was rejected: the
dispatcher is a sequence of checks across `serve_connection`,
`route_tenant`, `handle`, `api::route`, `admin::handle`, `cdc::route`,
`replication::handle`, `node_stream::handle` and the router's
`connection`, whose order carries meaning (the health check before a
token, the studio before the routing, a hook's signature before its tenant
is looked up), and matching a table on every request is work the hot path
never paid. Instead:

- `every_route_the_server_matches_is_documented` (fennec-http) reads
  fennec-http's and fennec-shard's sources, tests and comment lines cut,
  string and char literals told from code, for every form a dispatcher
  matches by: a slice pattern against a request's segments -- a
  `(Method::X | .., [..])` arm, the arms of a `match` on them, a
  `matches!`, a `let .. else` or `if let`, an `== [..]` (a
  `req.method == Method::X &&` before it read as its method), each
  alternative of `[..] | [..]` and of `"a" | "b"` a route of its own -- a
  segment by its index (`.first()`, `.get(n)`, `.last()` against
  `Some(&"x")`, compared or matched), and a path (`path == "/_x"`,
  `starts_with`, `strip_prefix`, `path.contains`). An expression is the
  segments where it calls `segments()` or names what a `let` gave them.
  Each pattern is looked for where its code serves it (`REGIONS`, by file,
  then function, then a call in it): `serve_connection` a file's root and a
  node's until it calls `route_tenant`, then a file's and a tenant's;
  `route_tenant`, `admin.rs` (below `_admin`) and `node_stream.rs` a node's
  root; `replication.rs` a file's, a tenant's and a router's; `studio.rs`
  every root; fennec-shard a router's root, its admin (below `_shard`)
  left out. Every place needs its row: a file's row never covers a route a
  node alone serves. A literal never stands for a placeholder -- a new
  `/word` is no collection's path -- and a name stands for one alone;
  `t/<t>/..` is a tenant's route, and a node's or a router's path whose
  first segment is any (`.get(2)` of `/t/<t>/_hooks`) too; a HEAD needs a
  GET listing HEAD. `UNDOCUMENTED` names what is left out and why
  (`_timing`, a measurement build's; `_shard`, the router's admin).
  `the_scan_finds_a_route_left_out_in_every_form` feeds the scan a snippet
  a form, each reporting its undocumented route and passing a documented
  one beside it. A route in another form teaches the scan that form: a
  `match req.method` inside a handler a path elsewhere reached is one it
  cannot place, so `DELETE /_stats/statements` was found by reading.
- `tests/openapi.rs` (fennec-server) starts a file's server and a tenant
  node under every flag a route is served with, fetches the document each
  serves, makes the fixtures its paths name, and sends every operation --
  its answer's head, and its body where that is JSON of a length, so a
  stream's head is enough -- each answered neither 404 nor 405, by a status
  the document lists and a JSON that fits its schema there (`unsaid`: the
  keywords the document writes, a `oneOf` met by one alternative and no
  more), a body the document closes sent once more
  with a member it does not list; with no token, each operation whose
  `security` asks one is 401 and one asking none is not (a hook's lists its
  own 401, its signature's, and is); a GET listing no HEAD answers HEAD 404 or 405; a
  page's preflight for the document is 204 with the CORS headers.
  fennec-shard's `tests/openapi.rs` holds a router in front of a node to
  the router's document the same way, a 502 or a 503 refused too (a
  forward that never ran would hold nothing). The server's test leaves the
  documents in `CARGO_TARGET_TMPDIR/openapi/`, the router's beside them,
  for `make openapi-lint`: Redocly's CLI (npx, pinned) against OpenAPI
  3.1's schema, in CI's test job. Its skipped rules are what the API does
  on purpose: `/{collection}/all` beside `/_call/{statement}`, `/_studio/`
  (the page's address), a route whose refusals are its `default`,
  components the three documents share.
- `every_document_is_openapi_3_1` reads each document with
  `fennec_core::json` and holds it to the shape: `openapi` 3.1.0, its own
  version, an `operationId` of its own and responses on every operation,
  each path's placeholders its path parameters, every `$ref` resolving.

*Its cost.* Every other request pays one comparison of its path with
`/_openapi.json` (`openapi::asked`, a length compared first), before a
segment is made; nothing else on a request's way changed. `make
instr-compare` (replays, 8 identities a build, 7 rounds) read `put`
21 144.8 -> 21 079.5 instructions an op (-0.31%, the layout's: the example
calls `handle`, below the connection's loop) and `keyed` 83 739.3 ->
83 760.6 (+0.03%, inside 2 SE). `fennec-server`'s release binary grew
6 742 400 -> 6 792 400 bytes (+49 KB): `__text` +11 KB (the writer and the
answer), `__const` +33 KB (the table's strings and the components), for an
answer the API owes and no request pays. The review's round -- the router's
own rows, HEAD and the flags per place, `near`'s body, the document's own
version, the document after the preflight (the same two compares, swapped)
-- moved it 6 792 400 -> 6 792 432 bytes: `__DATA_CONST.__const` +1 664
(each row's `head` and `tenant_flag`), the rest tens of bytes either way;
the scan and the tests are tests alone.

## Compatibility

**The REST API only grows** (`tools/openapi_compat.py`, the baseline in
`integrations/openapi/`, `fennec_http::openapi::Deprecated`). A client
written against one release's documents keeps working against every later
one: a route keeps its method and path, takes what it took, asks no more
than it asked, and answers what it answered. What is new comes beside
what was. Removing or changing what a client relies on is caught in CI,
made on purpose, and announced first with HTTP's own headers.

*The baseline.* `make openapi-golden` writes the three documents a file's
server, a tenant node and a router serve -- as fennec-server's
`tests/openapi.rs` fetched them, the router's beside them in
`target/tmp/openapi/` -- into `integrations/openapi/{file,node,router}.json`,
indented and in the document's own order, so a pull request's diff shows
which operation moved (about 260 KB of text for the three; one line a
document would make every change a one-line diff no one reads). An
addition passes the check and is written into the baseline in the same
pull request: a baseline left behind fails (`the document changed ... run
make openapi-golden`), or an operation added and taken away again before
the next baseline would never have been held.

*What breaks.* `tools/openapi_compat.py` reads both documents with the
standard library alone (tools/ may take Python; the crates take nothing,
and oasdiff, which does this in Go, would be a toolchain CI pins for one
step) and compares them operation by operation, keyed by method and path
with the placeholders unnamed (a placeholder renamed is the same route, its
rename a break of its own), every `$ref` followed, every part of an `allOf`
met into one schema (`meet`: the tighter bound of each kind, the types and
values both take, a field both parts list held to both -- the first part's
alone was the first form, and let a tighter bound in a later part through)
and a `oneOf`'s alternatives each matched to the closest of the other
side's:

- an operation removed, or its method or path changed (an operation
  whose id stays is named as moved); its `operationId` or a path
  parameter renamed, which a generated client names its method and its
  arguments by; a flag added to those it is served under (`x-fennec-flag`,
  each needed: one always served now under `--studio`, or `--admin-token`
  grown to `--admin-token --lease`), the operation removed for every server
  started without it, which answers 404;
- a parameter, a request body or a body field that became required, or a
  required one added;
- a parameter or a request body field removed: nothing is refused, but a
  field the server no longer reads is one a client's request now means
  nothing by, a `select` or an `ef` silently dropped;
- a request type narrowed, a path parameter's as a query parameter's: a
  type, an enum's value, a bound (`minimum`, `maxLength`, `maxItems` ...),
  a `format` (but `int32` to `int64` and `float` to `double`, which take
  more), a `multipleOf` (but a divisor of the old), a `oneOf`'s
  alternative, `additionalProperties` closed or given a schema where any
  field was taken, a parameter's `style` or `explode`; and a `pattern`
  changed at all: whether one regular expression takes less than another
  cannot be told in general, so a pattern loosened is named in `BREAKS` as
  a narrowed one is, the failure saying so;
- a `default` changed or dropped. The documents write none -- what a
  parameter left out means is its description's words, which no checker
  reads -- and none is written for the check's sake: a default changing
  is a change of behaviour, named in `BREAKS` by hand, and one a document
  states later is held;
- a documented response status removed (one a range takes -- `200` into
  `2XX` -- is not); a response field removed (every path an answer may
  hold, a `oneOf`'s alternatives together, so `Read` losing `Faceted`
  loses `count` and `facets`), a response header or media type removed, a
  response field's or header's type changed (a client parsing an `integer`
  meets a `string`, or a `null`), or a field or header that was required
  no longer (`Unavailable`'s `retry_after`, required through its `allOf`: a
  client reading it on every 503 would meet one without);
- a security requirement added to an operation that took none (a `security:
  []`, or a `{}` among its ways), a way of authenticating it took no
  longer taken -- an old way is still taken where a new one asks some of its
  schemes, each for some of its scopes, or none -- or asking more scopes,
  and a security scheme an operation uses defined otherwise: its `type`,
  `scheme` (in any case), `in` or `name`, an OAuth flow's URL or scope.
  A client authenticates by the definition, not its name; the change is
  one entry a scheme (`securitySchemes <name>`), whichever operations ask
  it.

Additions pass: an operation, an optional parameter or field, a response
status, field or header, a field made required in an answer, a status
taken into its range, an enum's value, a bound loosened, a type or format
widened (an `integer` taken as a `number`, `int32` as `int64`), an
alternative, a requirement made optional, a flag no longer needed, a way of
authenticating added, a scope or a token no longer asked, `deprecated`, a
description, the version. `tools/test_openapi_compat.py` holds each of
them, break and addition, on documents of its own, each break's test
failing on the checker before it saw that break, and holds the committed
baseline to itself.

*What a body says.* Every request body is described from its handler's
parse: a hook's scheme and secrets (`Hook`, a field it does not know
refused, so `additionalProperties: false`), a set of them whole
(`HookSecrets`), a lease's grant (`LeaseGrant`, `ms` and `epoch`
required), a promotion, a follow and a reclaim (`Instances`, `Lineage`),
the node's stream (`text/plain`, a line a tenant: `<tenant> <since>
<history> <image>`; it was written as a JSON object, which no client ever
sent) and an update's fields (`Fields`, one at least). A body whose route
refuses a member it does not know ([What a route takes](#what-a-route-takes))
is closed in the document too (`additionalProperties: false`: `Query`,
`Call`, `Near`, `Description`, `Quota`, a consumer's), `Query` as two whole
objects, one for each name of its text, so that a body holding both fits
neither; fennec-server's `tests/openapi.rs` sends each closed body with a
member `nosuch` and holds the 400 to name it, and each answer's status, media
type and JSON to what the document says of them. The media type came last: a
replica's stream was `application/octet-stream` in the document and
`application/x-fennec-replication` on the wire, so a client that takes a body
by its type refused it, and the 202 with no body that `/_mcp` answers a
notification stood in no document. Version 5 says both. The bodies a router and
a node send each other (`Promote`, `Follow`, `LeaseGrant`, `Reclaim`) are open
on purpose, and say so: a router is upgraded before its nodes, and what a
newer one adds an older one passes over. So is every answer, each of its
objects but the map `facets` saying so ([OpenAPI](#openapi)): a client reads
past a member it does not know. Seven of a node's
26 bodies were a bare `{"type": "object"}` before, and a hook's event `{}`,
in which a field made required or removed showed nothing. A body taking any field -- a
document (`Document`, `Fields`) or a hook's event (`Event`) -- stays open
on purpose (`additionalProperties: true`), its description saying so: the
check holds it to being an object, and the collection's schema, not the
document, holds its fields.

*A break on purpose.* It is an entry of `BREAKS` in the checker: the kind
(`file`, `node`, `router`), the operation and the change as the failure
printed them -- the failure prints the entry to paste -- the reason, which
says what a caller does instead, and the document `version` it goes out
in. An entry allows its break only while the built document's
`info.version` is the entry's and a whole number greater than the
baseline's: a break moves `DOCUMENT_VERSION` (`openapi.rs`), which the
OpenAPI rule already kept "moved by hand where an operation's contract
changes", forward, and an entry stays as the history of breaks, binding
nothing once its version is past. The first form compared the two with
`!=`: a version moved back to an old entry's let that entry allow its break
again. A version going back, or one that is no whole number, now fails of
itself (`backwards`), against either baseline, a break or none. A marker on the table's row was the other place considered and
rejected: a removed operation has no row to carry it, and the checker is
where the entry is read. A break is never allowed by writing the baseline
again: `--write` refuses one `BREAKS` does not name, and CI's test job
holds the documents to main's baseline too (`--base-ref FETCH_HEAD`, main
fetched at depth 1; a merge group's main is the queue's base), so a
baseline written by hand past a break fails there, its message saying the
committed baseline was written again past it. That pass runs main's own
checker (`git show FETCH_HEAD:tools/openapi_compat.py`, run `python3 -I`),
the pull request's holding the committed baseline: a pull request changing
what the checker sees -- its `breaks()`, its `BASELINE` -- weakens its own
pass alone, never main's. main's reads the pull request's `BREAKS` as data
(`--breaks-from`: the file parsed, the assignment's literal read by
`ast.literal_eval`, nothing of it run), since a break on purpose is named
there; `BREAKS` stays a literal for it, which a test holds. A checker a
pull request makes stricter is held by its own pass, one made looser by
main's until it lands; until main has a checker, the base pass holds
nothing. The workflow is the pull request's too: this guards against a
checker changed by mistake, read in review as code, not against one who
edits CI on purpose. `make openapi-check` runs both passes as CI does,
against `BASE` (origin/main). Every failure names which
document, which comparison (the committed baseline, or the base branch's),
the operation, the change and what was there; a ref naming no commit is
an error, a base with no baseline (the pull request that brought it) holds
nothing.

*Deprecation.* An operation on its way out is deprecated first: its row's
`deprecated` is a `Deprecated` -- when (seconds since the epoch), the
sunset where a date is set, and the docs' page saying what replaces it.
The document writes `deprecated: true`, OpenAPI's own mark that Swagger UI
and the generators show, `x-fennec-sunset` as an ISO date, and the three
headers on the operation's answer, inline, so a document deprecating
nothing is the one it was to the byte. The route answers RFC 9745's
`Deprecation: @<seconds>`, RFC 8594's `Sunset` as an IMF-fixdate where a
date is set, and `Link: <page>; rel="deprecation"; type="text/html"`: the
standard headers rather than a `Fennec-*` one, which a proxy, a client
library or a log search already knows. Its handler marks its own answer
with the `pub const` its row names (`Deprecated::mark`); a stream writing
its own head adds `Deprecated::headers` there. The dispatcher looking the
request up in the table on the way out was rejected: it is the table match
the OpenAPI section above rejected for routing, a cost every request would
pay once any route is deprecated, where this way only the deprecated
route's answer does. fennec-server's and fennec-shard's
`tests/openapi.rs` hold the two together from the wire: each operation is
sent with its token, its body and, for a hook, its sender's signature
(`signed`, the event a statement `on hook` takes), so its handler answers
it -- a 401 fails the test, being the one refusal made before a handler
with what the run sends -- and an operation the document marks answers
`Deprecation` whatever its status, no other operation ever; the router
relays a node's answer as it came. The first form let every status from
400 on through unmarked, which would have passed a deprecated route whose
handler marked only its successes. `a_deprecated_route_answers_the_rfcs_headers`
holds the header writer to RFC 9110's own IMF-fixdate example, and
`a_deprecated_row_is_marked_in_the_document` a test table's rows to the
document, a tenant's copy and a HEAD among them, and each served document
to `OPS` the same way (`marks_as_its_table`: every operation marked as its
row is, as many marks as rows deprecate), so the first real deprecation is
held by it rather than failing it; nothing in `OPS` is deprecated yet. A
page on another origin reads the three headers: they are in
`Access-Control-Expose-Headers` (`cors::headers`, and the entry Worker's
copy, held to a router's by its test), none being CORS-safelisted, so a
page's client warns of a route going. The list is one constant string
written on every answer under `--http-cors`; 27 bytes more on each is its
cost, nothing computed. What a deprecation does not mark is a refusal
made before the handler: a token missing or wrong, an event not
verifying, a 503 for a connection no thread took. A deprecated route is
removed no sooner than its sunset, named in the release's notes
(RELEASING.md).

*No version in the path.* `/v1/` was rejected: a prefix would double every
route a version, the router's and the entry Worker's matching with them,
for a promise "only grows" already keeps; HTTP has the standard headers
for the one thing a version prefix would announce, a route going.

*Its cost.* Nothing on a request's way: no route but a deprecated one runs
a line of it, and none is deprecated. `make instr-compare` (replays, 8
identities a build, 7 rounds, against main at `66f3e8eb`) read `put`
21 164.8 -> 21 111.2 instructions an op (-53.6, SE 36.5) and `keyed`
83 761.1 -> 83 794.6 (+33.5, SE 107.4), each inside two standard errors:
the allocator's draw. `fennec-server`'s release binary went 6 792 432 ->
6 792 464 bytes (+32): `__text` +2 048 (the writer of a deprecation and the
IMF-fixdate, which `build` reaches; `mark` and `headers` are linked only
once a handler calls them), `__DATA_CONST.__const` +2 976 (each row's
`deprecated`, some 40 bytes beside 67 rows) and `__cstring` +169, inside
the pages the `__TEXT` segment had. The documents served were the same
bytes. A review's second pass -- every request body described, a hook's
event signed in the tests, the deprecation headers exposed -- added 4 096
bytes to `__TEXT.__const` (the bodies' schemas in the components) and 64 to
`__text`, inside the same pages again: the release binary stayed 6 792 464
bytes. It grew each document by 4.7 KB, written once a process, and an
answer under `--http-cors` by the 27 bytes of the three names; the checker's
new comparisons run on the documents alone. The check is a CI step of under
a second over the documents `make openapi-lint` already wrote, main's
checker a second pass over the same; the baseline is 260 KB of text in the
tree, about 10 KB a document as git compresses it.
