# fennecdb

# The wasm32 target comes with rustup. Homebrew's cargo has no wasm32 std
# library, so ~/.cargo/bin is preferred when it is present.
CARGO ?= $(shell test -x $(HOME)/.cargo/bin/cargo && echo $(HOME)/.cargo/bin/cargo || echo cargo)
PORT ?= 8787
SITE_PORT ?= 8788
WASM_OUT = target/wasm32-unknown-unknown/wasm/fennec_wasm.wasm
# What the browser module is built with: every feature unless named --
# `make wasm FEATURES="text sorted geo"`, FEATURES=indexes or language for a
# group, FEATURES=none for none of them (fennec-core's Cargo.toml says what
# each is, `make wasm-sizes` weighs each). The check a schema declared in
# code opens with comes with any set, unless SCHEMA=0: 7.5 KB brotli for a
# page whose code declares none.
FEATURES ?=
# `make test`'s logs, counted for the tests that skipped themselves (tools/skips_check.py)
SKIPS = python3 tools/skips_check.py
SCHEMA ?= 1
# `make studio-desktop STUDIO_SERVER=0.2.0`: the server the desktop app bundles
# is that release's, not built from this checkout. A release's version, and
# nothing else: make expands `$(shell ...)` in a value given on its command line,
# so whatever passes one on (desktop.yml's signing job) checks it first, and
# get-server.sh refuses what is not a version once it has it.
STUDIO_SERVER ?=
WASM_FEATURES = $(if $(FEATURES)$(filter 0,$(SCHEMA)),--no-default-features --features "$(if $(filter none,$(FEATURES)),,$(if $(FEATURES),$(FEATURES),full)) $(if $(filter 0,$(SCHEMA)),,schema)",)

.PHONY: all test test-js sim sim-test upgrade-check compat-check openapi-lint openapi-check openapi-golden api-check api-golden bucket-layout-golden sync-scenarios-check float-test fennecql-corpus fuzz fuzz-smoke fuzz-toolchain fuzz-seeds sanitize miri miri-toolchain builder-golden docs-builder schema-golden types types-check docs-types ffi ffi-bench sync-bench swift-test kotlin-test dart-test wasm wasm-lite wasm-min wasm-object wasm-sizes wasm-speed wasm-exact-speed size-report packages version agents-md studio-test browser-test studio-desktop studio-desktop-dist studio-desktop-test studio-highlight statements-bench gzip-bench replay-bench hook-bench perf-gate perf-gate-io instr-compare file-bench browser-speed web serve server node shard shard-bench schedule-bench quota-bench request-rate-bench fence-bench tls-bench tls-dial-bench policy-bench wake-bench jwt-bench replica-bench node-archive-bench node-sync-bench concurrency-bench requests-bench mcp-bench pages-bench recon-bench seed-bench roundtrip-bench load-bench maintenance-bench churn-bench compact-bench open-bench opens-bench reopen-bench quant-bench scale-bench ycsb mirror-bench counters-bench queue-bench nearest-bench geo-bench small bench sweep collate-bench subquery-bench composite-bench lookup-bench ttl-bench growth-bench search-bench fuzzy-bench text-memory nocase-bench analytics-bench lists-bench stress-test enospc-test
	python-test go-test dotnet-test languages-test examples-test recipes-test react-test langchain-test ai-sdk-test mcp-test cloudflare-test cloudflare-bench entry-bench \
	compare beir import-test follow-bench \
	pgvector-up pgvector-down pgvector-tls docker docker-run docker-compact docker-down grafana-check slow-client-check deploy-check drill chaos memory clean \
	site site-serve site-deploy packaging-test

all: test wasm

## Rust first: `cargo test` also builds the `fennec-server` binary, and the sync
## tests on the JS side run against it (they skip themselves without it).
## Then fennec-core made without its indexes, as a small browser module is,
## and without the rest of the language too: the smallest module there is.
## fennec-bench has no tests, and SQLite's C source and the postgres client
## under it are the heaviest thing a build compiles; the examples are
## measurement programs, a fifth of what `cargo test` compiled. Clippy's
## --all-targets checks both, so neither rots.
## The sync scenarios' reports go first, so a runner that did not run this
## time leaves none for sync-scenarios-check to find.
test:
	@rm -rf target/sync-scenarios target/skips
	$(SKIPS) tee target/skips/rust-1.log -- $(CARGO) test --workspace --exclude fennec-bench --lib --bins --tests
	$(SKIPS) tee target/skips/rust-2.log -- $(CARGO) test --workspace --exclude fennec-bench --doc
	$(SKIPS) tee target/skips/rust-3.log -- $(CARGO) test -p fennec-core --no-default-features --features std-fs,language --lib --test features
	$(SKIPS) tee target/skips/rust-4.log -- $(CARGO) test -p fennec-core --no-default-features --features std-fs --lib --test features
	@$(MAKE) --no-print-directory test-js
	@if [ -f web/fennec.wasm ] && command -v node >/dev/null 2>&1; then $(MAKE) --no-print-directory sync-scenarios-check; fi
	@python3 tools/skips_check.py check target/skips/*.log

## JS tests. node's own runner; no dependencies. The spec reporter ends a
## failing run with each failing test's name and assertion: Node 22's
## default away from a terminal is TAP, a failure among a thousand lines.
##   fennec.test.js      query builder (end-to-end too when wasm is present)
##   fennec.sync.test.js sync layer -- against a real `fennec-server --http` server;
##                     skipped when `web/fennec.wasm` or the binary is missing (a failure under CI)
##   fennec.sync.scenarios.test.js  integrations/sync-scenarios.json against
##                     FennecSync, over a scripted transport
##   fennec.persist.test.js  incremental persistence, over an in-memory IndexedDB
##   fennec.file.test.js  a database kept in an OPFS file, over in-memory files,
##                     and handed to and from a real `fennec-server`
##   fennec.schema.test.js a schema declared in code (web/schema.js): what it
##                     declares, the check at an open, migrations, fennec types --schema
##   fennec.client.test.js @fennecdb/web/client: the modules it reaches hold no
##                     engine, and its live queries over a scripted server
##   fennec.replicas.test.js connect(url, { reads: 'nearest' }) against real
##                     nodes and routers: reads answered by a read replica,
##                     after the client's writes, and a live query's runs
##                     after the change its stream at home told of;
##                     skipped without the binaries
##   fennec.https.test.js FennecHttp against fennec-server --tls-cert: reached
##                     with NODE_EXTRA_CA_CERTS naming the test CA, refused
##                     without it; skipped without the binary
##   fennec.compat.test.js  each release's page restored by this client: its
##                     IndexedDB image and chunks, sealed or not, and its OPFS
##                     file (crates/fennec-core/tests/compat/)
##   studio/test/statements.test.mjs  fennec studio's statements: every value a
##                     parameter, every name one FennecQL writes, its first load
##                     under 120 KB gzipped and holding nothing of the playground's
##   studio/test/transport.test.mjs  the studio's two ways to a database answer
##                     alike: a real fennec-server and the module in the page (the
##                     playground's), statement for statement; skipped when
##                     `web/fennec.wasm` or the binary is missing
test-js:
	@if command -v node >/dev/null 2>&1; then \
		$(SKIPS) tee target/skips/js.log -- node --test --test-reporter=spec web/fennec.test.js web/fennec.sync.test.js web/fennec.sync.scenarios.test.js web/fennec.persist.test.js web/fennec.file.test.js web/fennec.schema.test.js web/fennec.client.test.js web/fennec.replicas.test.js web/fennec.https.test.js web/fennec.compat.test.js studio/test/statements.test.mjs studio/test/transport.test.mjs; \
	else \
		echo "node not found -- JS tests skipped"; \
	fi

## Both runners of integrations/sync-scenarios.json -- the native core's
## (fennec-abi's tests/scenarios.rs) and FennecSync's
## (web/fennec.sync.scenarios.test.js) -- passed every scenario: each writes
## what passed to target/sync-scenarios/, and a skip fails here
sync-scenarios-check:
	node integrations/sync-scenarios-check.mjs

## The three float tests `make test` leaves out (#[ignore]), on every core:
## every f32 written as std's `{}` writes it and 10^8 random f64s so
## (num.rs; FENNEC_FLOATS=n for another count), every f32 read back through
## an f64 (json.rs) -- the hand-written formatter and reader held to the
## standard library's, which a toolchain can move. A toolchain bump carries
## them (docs/design/crates.md#toolchain); float-tests.yml runs them weekly.
## The three are listed first: one renamed would otherwise pass unrun.
float_tests := num::tests::every_f32_is_written_as_display_writes_it \
	num::tests::many_f64s_are_written_as_display_writes_them \
	json::tests::every_f32_reads_back_through_an_f64
float-test:
	@n=$$($(CARGO) test -q -p fennec-core --release --lib -- --ignored --exact --list $(float_tests) | grep -c ': test$$'); \
	if [ "$$n" != 3 ]; then echo "float-test: $$n of the three tests found: renamed? (Makefile)" >&2; exit 1; fi
	$(CARGO) test -p fennec-core --release --lib -- --ignored --exact $(float_tests)

## integrations/builder-golden.json written again from the JS builder's
## answers: the text and parameters the Python, Go and .NET builders are
## held to (web/golden.mjs holds the chains; fennec.test.js checks the file)
builder-golden:
	node web/golden.mjs

## The SDKs' tests of the site's builder tabs written again: each
## Go, .NET, Swift, Kotlin and Dart tab as the page shows it, which that
## SDK's tests run (site/builder_tabs.py; its --check runs the JavaScript
## and Python tabs and fails while these are behind the pages)
docs-builder:
	python3 site/builder_tabs.py --write

## fennec studio in a headless Chrome (puppeteer-core, studio/'s one dev
## dependency) against the debug fennec-server: the server token's browse,
## sort, filter, edit, insert and delete, one user's rows alone, and a scroll
## through 100 000 rows with no long task; then the site's playground, the
## studio over a database in the page, from site/dist as this builds it.
## Chrome is CHROME_PATH, else the one puppeteer keeps in ~/.cache/puppeteer
studio-test: wasm
	$(CARGO) build -p fennec-server -p fennec-shard
	python3 site/build.py
	cd studio && npm ci --no-audit --no-fund --loglevel=error && npm run e2e

## fennec studio as a desktop app (beta; macOS on Apple silicon, see
## integrations/studio-desktop/README.md): the server and the `fennec` shell it
## bundles built from this checkout (scripts/get-server.sh; STUDIO_SERVER=0.2.0
## downloads that release's asset, which holds both, instead and checks its
## SHA-256 against the release's SHA256SUMS), then the unsigned .app and .dmg,
## in build/ and artifacts/ there.
## The toolchain (Electrobun's Hutch, its Bun and runtime) is fetched into
## .hutch-home/ in that directory on first use: nothing is installed globally
## and no shell file is touched. With ELECTROBUN_DEVELOPER_ID set (and the
## notarization secrets the README lists) it signs and notarizes too.
studio-desktop:
	cd integrations/studio-desktop && npm ci --ignore-scripts --no-audit --no-fund --loglevel=error
	CARGO=$(CARGO) integrations/studio-desktop/scripts/get-server.sh '$(STUDIO_SERVER)'
	cd integrations/studio-desktop && npm run icon && npm run build

## The desktop app as it is downloaded: the stable build (above) unpacked,
## signed ad hoc as a whole and put in a DMG beside a link to /Applications,
## artifacts/dist/fennec-studio-macos-arm64.dmg there (scripts/dist.sh says
## why it ships unpacked), then that DMG held as it ships
## (scripts/checks/dist.mjs): its signature, no test hook, and the app
## launched from the image's read-only mount and from a copy, and quit, the
## copy unchanged by the run. desktop.yml attaches it to a release.
studio-desktop-dist: studio-desktop
	cd integrations/studio-desktop && sh scripts/dist.sh
	cd integrations/studio-desktop && node scripts/checks/dist.mjs

## The desktop app's checks: the DMG as it ships (above), then the release
## build held to carrying none of the test hooks, the sources type-checked and
## the unit tests run
## (names, the remote probe, wording, the token hand-off script, the server's
## environment, a token and its address, get-server.sh, the signing
## switches, the Hutch pin, a server's arguments, the figures of /_metrics,
## and the real server and shell from bin/ started, backed up and restored
## through the app's own code), then the test variant, the same app with the
## hooks and an identifier of its own, is built and driven through every
## scripted check (integrations/studio-desktop/scripts/checks): open, edit,
## close and reopen a file, a file another program holds, a server that dies,
## the app killed, the sandbox, every window held to where it is, what a window
## keeps, saved servers and the Keychain, a new database, a database served
## and its token, backups and restores, a file from Finder.
## Needs a window server (a logged-in Mac); logs of a failure are in $$SD_DIR
## (default: fennec-desktop-checks under the temp directory). It leaves the
## test variant (build-test/) a program LaunchServices may offer for a .fennec
## file, and deletes ~/Library/Application Support/dev.fennecdb.studio.test, its
## own folder, before it starts; a real install's is never read or written.
studio-desktop-test: studio-desktop-dist
	cd integrations/studio-desktop && npm run typecheck && npm run test:unit
	cd integrations/studio-desktop && FENNEC_DESKTOP_TEST_BUILD=1 npm run build
	cd integrations/studio-desktop && npm run checks

## studio/highlight.js and the Grafana data source's copy written again:
## site/highlight.js with build.py's FennecQL rules in it, the query editors'
## colours (site/test_highlight.py refuses a copy that is not this)
studio-highlight:
	python3 site/build.py --studio-highlight

## each AGENTS.md written again from the CLAUDE.md beside it, the root's
## and every area file its index lists: the same text under its own title
## (tools/agents_md.py; CI runs it with --check)
agents-md:
	python3 tools/agents_md.py

## integrations/schema-golden.json written again: each declaration's
## description, from web/schema.js, and each plan, from the engine (the
## module: make wasm first). crates/fennec-abi runs every plan case natively.
schema-golden:
	node web/schema-golden.mjs

## The OpenAPI documents fennec-server serves at /_openapi.json -- a file's server
## and a tenant node as its test fetched them, the router's beside them --
## linted by Redocly's CLI (npx), skipping what this API does on purpose:
## /{collection}/all beside /_call/{statement} (a collection's name never
## starts with `_`), /_studio/ (the page's address), a route whose
## refusals are its `default`, and components the three documents share
openapi-lint:
	$(CARGO) test -p fennec-server --test all openapi::
	npx --yes @redocly/cli@1.25.0 lint --skip-rule no-ambiguous-paths \
	  --skip-rule no-path-trailing-slash --skip-rule operation-4xx-response \
	  --skip-rule no-unused-components \
	  target/tmp/openapi/file.json target/tmp/openapi/node.json target/tmp/openapi/router.json

## The REST API only grows: the three documents held to the baseline in
## integrations/openapi/ by this checkout's checker, and to BASE's (origin/main)
## by BASE's checker, as CI holds them -- an operation, a status, a field or a
## way in removed, a parameter or field made required, a request type narrowed
## or a token asked where none was fails, unless tools/openapi_compat.py's
## BREAKS names it (docs/design/http.md#compatibility)
openapi-check:
	$(CARGO) test -p fennec-server --test all openapi::
	python3 tools/openapi_compat.py
	@base='$(or $(BASE),origin/main)'; \
	if git cat-file -e "$$base:tools/openapi_compat.py" 2>/dev/null; then \
	  git show "$$base:tools/openapi_compat.py" > target/tmp/openapi/compat-base.py && \
	  python3 -I target/tmp/openapi/compat-base.py --root '$(CURDIR)' --base-ref "$$base" \
	    --breaks-from tools/openapi_compat.py; \
	else echo "$$base has no tools/openapi_compat.py yet: no base pass"; fi

## integrations/openapi/ written again from the documents the server serves,
## refused where they break what the baseline holds and BREAKS names not
openapi-golden:
	$(CARGO) test -p fennec-server --test all openapi::
	python3 tools/openapi_compat.py --write

## fennec.h's prototypes and macros, the exports of web/fennec.d.ts,
## client.d.ts and schema.d.ts and of integrations/react/index.d.ts, the flags
## and exit codes of fennec, fennec-server and fennec-shard and the metrics
## the server and the router serve, held to the baselines in
## integrations/api-golden/ (frozen at the 1.0 tag): a removed or changed one
## fails unless tools/api_compat.py's BREAKS names it, and every dump is held
## to BASE's (origin/main). The sources' dumps must be what the sources
## dump to; the CLI's and the metrics' what the binaries give, which their
## crates' tests/api_golden.rs hold under `cargo test` (make test), not here.
## `make api-golden` after an addition. First the checker's own tests, then
## BASE's checker over the same sources, as CI's `test` job runs it
## (docs/design/compatibility.md)
api-check:
	python3 tools/test_api_compat.py
	python3 tools/api_compat.py
	@base='$(or $(BASE),origin/main)'; \
	if git cat-file -e "$$base:tools/api_compat.py" 2>/dev/null; then \
	  mkdir -p target/tmp && git show "$$base:tools/api_compat.py" > target/tmp/api_compat_base.py && \
	  python3 -I target/tmp/api_compat_base.py --root '$(CURDIR)' --base-ref "$$base" \
	    --breaks-from tools/api_compat.py; \
	else echo "$$base has no tools/api_compat.py yet: no base pass"; fi

## integrations/api-golden/ written again: fennec.h's and the JS types' dumps
## from the sources, the CLI's and the metrics' from the binaries themselves,
## which the tests/api_golden.rs of fennec-shard, fennec-server and fennec-cli
## write into target/api-golden (the router's first: the server's test holds
## every metric name the sources declare to both dumps); refused where a dump
## breaks what the baseline holds and BREAKS names it not. After every change
## of a surface. Frozen at the 1.0 tag: tools/api_compat.py --freeze 1.0
## (RELEASING.md)
api-golden:
	@rm -rf target/api-golden && mkdir -p target/api-golden
	FENNEC_API_GOLDEN='$(CURDIR)/target/api-golden' $(CARGO) test -p fennec-shard --test all api_golden::
	FENNEC_API_GOLDEN='$(CURDIR)/target/api-golden' $(CARGO) test -p fennec-server --test all api_golden::
	FENNEC_API_GOLDEN='$(CURDIR)/target/api-golden' $(CARGO) test -p fennec-cli --test api_golden
	python3 tools/api_compat.py --write --built target/api-golden

## crates/fennec-archive/tests/bucket_layout.golden written again: the keys
## and records a scripted line and a scripted node's root write, plain and
## sealed, which `cargo test` holds them to; a line of it changed or gone is a
## break (docs/design/compatibility.md). The fixture beside it,
## tests/bucket-v1/, is written only where it is not there: every later
## build reads it as it was written
bucket-layout-golden:
	FENNEC_BUCKET_LAYOUT=write $(CARGO) test -p fennec-archive --test all bucket_layout::a_line

## web/fennec.d.ts held to web/fennec.js -- every export and method declared --
## and to what a caller writes, under tsc --strict; then the docs' examples
types-check:
	cd web/types && npm ci --no-audit --no-fund --loglevel=error && npm test

## Every TypeScript example in the docs (site/content, data-lang="ts")
## type-checked under tsc --strict against the client's declarations
docs-types:
	cd web/types && npm ci --no-audit --no-fund --loglevel=error && npm run docs

## TypeScript declarations from the schema: make types FILE=data.fennec
types:
	@test -n "$(FILE)" || (echo "usage: make types FILE=data.fennec"; exit 1)
	@$(CARGO) run -q --release -p fennec-cli -- types $(FILE) -o web/fennec-schema.d.ts

## Builds WASM for the browser and copies it under web/
#
# No wasm-opt step, and that is measured rather than assumed. On this module
# `-Oz` (binaryen 132) takes the raw file from 520 396 to 443 345 bytes, but
# the bytes it removes are ones the compressor was already removing -- both
# served sizes come out *worse*: gzip 186 401 -> 188 737, brotli 153 937 ->
# 156 820, and `-Os`, `-O2` and `-O3` within 0.3 KB of that. What is served
# is compressed, so the step costs ~2 900 bytes on every load to buy back
# 0.1 ms of a cold `WebAssembly.compile` (1.04 ms against 0.94 in Node 26's
# V8). Any network at all makes that a losing trade. It was the same trade
# at 334 KB, before the text index. The size comes from `[profile.wasm]` in
# Cargo.toml instead: opt-level "z", LTO, one codegen unit, panics that
# abort, symbols stripped -- and the link's `--compress-relocations`
# (.cargo/config.toml).
#
# Pass by pass at 441 KB, most of what any pass took was binaryen writing
# the module back: every one, a pass with nothing to do included, took 36.8
# KB and 2.3 KB brotli, which were the linker's padded LEBs, and which the
# link now leaves out itself. Beyond that only `--duplicate-function-
# elimination` took 0.4 KB brotli and a handful of passes under 0.1;
# `--merge-similar-functions`, `--reorder-functions` and `--local-cse` gave
# some of it back, and `--inlining` added 16.6 KB. opt-level "s" is 20%
# faster (`make wasm-speed`) for 16.4 KB more brotli, 12%.
#
# Its output goes first, here and in the three below: they share one, and a
# compile that failed -- its exit lost in the pipe -- left the module built
# before to be copied under this one's name, the object's as the page's.
wasm:
	@rm -f $(WASM_OUT)
	@$(CARGO) build -p fennec-wasm --target wasm32-unknown-unknown --profile wasm $(WASM_FEATURES) 2>&1 | tail -2 || \
		(echo "the wasm32 target may be missing: rustup target add wasm32-unknown-unknown"; exit 1)
	@cp $(WASM_OUT) web/fennec.wasm
	@mkdir -p web/collate && rm -f web/collate/*.bin && cp crates/fennec-core/src/collate/*.bin web/collate/
	@cp crates/fennec-core/src/tz/zones.bin web/collate/
	@echo "web/fennec.wasm  $$(wc -c < web/fennec.wasm) bytes"

## The module made without the indexes or the schema check (as `make wasm
## FEATURES=language SCHEMA=0`), for web/fennec.test.js to hand files between
## it and the full one, both ways. A test build: no package or release ships
## it, since a page either runs its queries on a server (@fennecdb/web/client)
## or takes the full module.
wasm-lite:
	@rm -f $(WASM_OUT)
	@$(CARGO) build -p fennec-wasm --target wasm32-unknown-unknown --profile wasm --no-default-features --features language 2>&1 | tail -2
	@cp $(WASM_OUT) web/fennec-lite.wasm
	@echo "web/fennec-lite.wasm  $$(wc -c < web/fennec-lite.wasm) bytes"

## The module made with no feature at all (as `make wasm FEATURES=none
## SCHEMA=0`), the smallest there is: web/fennec.test.js opens the full
## one's files in it and holds it to refusing what it lacks. A test build,
## shipped by nothing, as wasm-lite.
wasm-min:
	@rm -f $(WASM_OUT)
	@$(CARGO) build -p fennec-wasm --target wasm32-unknown-unknown --profile wasm --no-default-features 2>&1 | tail -2
	@cp $(WASM_OUT) web/fennec-min.wasm
	@echo "web/fennec-min.wasm  $$(wc -c < web/fennec-min.wasm) bytes"

## The module a Durable Object runs (integrations/cloudflare/fennec.wasm,
## which its package ships and no page loads): the browser's with named
## statements, a server's answer to a request's body and what a database is
## held to (crates/fennec-wasm/src/object.rs), its memory the host's to make
## and to bound. The flags past `--` are this link's alone, beside the
## config's; the linker refuses `--initial-memory`, the 32 pages
## web/fennec.js makes that memory with, once the module's data outgrows it.
wasm-object:
	@rm -f $(WASM_OUT)
	@$(CARGO) rustc -p fennec-wasm --lib --crate-type cdylib --target wasm32-unknown-unknown --profile wasm --features object -- \
		-C link-arg=--import-memory -C link-arg=--export-memory -C link-arg=--initial-memory=2097152 2>&1 | tail -2
	@cp $(WASM_OUT) integrations/cloudflare/fennec.wasm
	@echo "integrations/cloudflare/fennec.wasm  $$(wc -c < integrations/cloudflare/fennec.wasm) bytes"

## What counting a statement by its shape costs (/_stats/statements,
## pg_stat_statements): a million each, by one thread and by eight.
statements-bench:
	$(CARGO) run --release -p fennec-http --example statements

## What compressing an answer costs (--http-gzip): rows as /query writes
## them, one row to a 300 000-row seed, and noise, in MB/s and what each
## shrank to; DUMP=dir also writes the inputs for another compressor
## (docs/design/http.md#the-compressor).
gzip-bench:
	$(CARGO) run --release -p fennec-http --example gzip $(if $(DUMP),-- --dump '$(DUMP)')

## What an Idempotency-Key costs a write through handle, and a replay's wait
## for its key's block to be durable: MODE=put|keyed|replay, one a process
## (crates/fennec-http/examples/replays.rs).
replay-bench:
	$(CARGO) run --release -p fennec-http --example replays -- $(or $(MODE),replay)

## What a webhook event costs through `handle` (crates/fennec-http/examples/
## hook_events.rs), MODE one mode a process, N requests: event (a Stripe
## event taken and fsynced), keyed (its `set` under an Idempotency-Key, --sync
## always), put (that `set` plain, --sync always), buffered (--sync 250),
## duplicate (answered from its key), forged (the one 401), verify4k and
## verify64k (Hooks::verify alone; 9 000 each unless given), and beside0,
## beside10 and beside100 (buffered writes' median and p99 beside 0, 10 and
## 100 events a second; a million). Without MODE, every mode in turns and
## replays.rs's put and keyed against BASE (origin/main), PAIRS (7) rounds of
## each -- on macOS each build over UUIDS (8) copies of it under random UUIDs
## (UUIDS=0: one binary a build, plain pairs; see instr-compare) -- each run
## once the 1-minute load is under QUIET (2.5), ONLY=paired, hooks or beside
## for those: medians to OUT (target/hook-bench/results.txt), progress to its
## .log; an hour or so on an idle machine
## (crates/fennec-http/examples/hook_bench.py)
hook-bench:
ifneq ($(MODE),)
	$(CARGO) run --release -p fennec-http --example hook_events -- $(MODE) $(N)
else
	python3 crates/fennec-http/examples/hook_bench.py --cargo '$(CARGO)' --base '$(or $(BASE),origin/main)' \
	  --pairs $(or $(PAIRS),7) --quiet $(or $(QUIET),2.5) $(if $(UUIDS),--uuids $(UUIDS)) \
	  $(if $(ONLY),--only '$(ONLY)') $(if $(OUT),--out '$(OUT)')
endif

## This tree against BASE's (origin/main) in instructions and heap bytes an
## op under callgrind: what CI's `perf (instructions)` job holds every pull
## request to. Each workload of crates/fennec-http/examples/gate.rs, the one
## program built on both sides, RUNS (5) times a build, JOBS at a time;
## a median 1% or more above the base's, in instructions or bytes, fails
## unless the pull request adds a PERF_ACCEPTED entry (tools/perf_gate.py);
## beside them, natively, each index's memory over the program's fixed rows,
## read off a build of its own (FENNEC_GATE_MEMORY), three runs a side,
## failing at +2%. HEAD=<ref> replays two
## commits; TARGET=x86_64-unknown-linux-musl builds as CI does
## (aarch64-unknown-linux-musl as its arm64 leg does). Linux with
## valgrind: on macOS, in Docker. Scratch in target/perf-gate, BASE's
## worktree kept with KEEP=1 (docs/design/benchmarks.md#the-gate)
perf-gate:
	python3 tools/perf_gate.py run --cargo '$(CARGO)' --base '$(or $(BASE),origin/main)' \
	  $(if $(HEAD),--head '$(HEAD)') $(if $(TARGET),--target '$(TARGET)') --runs $(or $(RUNS),5) \
	  $(if $(JOBS),--jobs $(JOBS)) $(if $(KEEP),--keep)

## The I/O half of the gate, which CI's `perf (instructions)` job also
## judges: this tree's fennec-server and BASE's (origin/main), built in
## perf-gate's trees and target directories (KEEP=1 there leaves them),
## each sent the I/O workloads of crates/fennec-http/examples/gate.rs by
## this tree's program under `strace -f` -- the server's fsyncs, renames
## and bytes written to files, RUNS (3) times a side -- and any count
## that is not the base's fails unless the pull request adds a
## PERF_ACCEPTED entry naming it. HEAD=<ref> and TARGET as perf-gate.
## Linux with strace: on macOS, in Docker (docs/design/benchmarks.md#the-gate)
perf-gate-io:
	python3 tools/perf_gate.py io --cargo '$(CARGO)' --base '$(or $(BASE),origin/main)' \
	  $(if $(HEAD),--head '$(HEAD)') $(if $(TARGET),--target '$(TARGET)') --runs $(or $(RUNS),3) \
	  $(if $(JOBS),--jobs $(JOBS)) $(if $(KEEP),--keep)

## This tree's build against BASE's (origin/main) in instructions an op, on
## macOS: the allocator there takes paths a binary's identity picks, moving a
## request by hundreds of instructions with the code unchanged, so each build
## runs as UUIDS (8) copies under random UUIDs, signed again, ROUNDS (7) runs
## each, and is read as the mean of their medians. EXAMPLE (replays) of PKG
## (fennec-http), MODES (put,keyed) a run each, ARGS after the mode, PATTERN
## the figure's line (PKG=fennec-core EXAMPLE=json_numbers
## MODES=e15,wide,small,frac,ints: a page of numbers written as JSON;
## PKG=fennec-core EXAMPLE=orders MODES=order-int,order-float,scan-float,
## group-float,group-int,group-list,hash-list: values compared and keyed
## over 100 000 rows, a list's in a group and a `@hash` too; EXAMPLE=rows
## MODES=get,row,patch,patch-row,if-match: a row by id read and written
## over REST, by a filter and by its path, and under `If-Match`;
## MODES=scoped,token,get: that read under a scoped token, one of 1 000
## subjects in turn, under the server's token and under none;
## EXAMPLE=served MODES=file,node,put,pipelined: a request through a served
## connection, read off a socket and answered on it, of a file's server and
## a tenant node, a row written by its path, 16 requests written at once);
## TRACE=fennec_http::handle also counts one call (HIT, the 30th) by
## function under lldb, the program's own code apart from the allocator's.
## UUIDS=0 for plain pairs. Each run once the 1-minute load is under QUIET
## (4); results to OUT (target/instr/results.txt), scratch in WORK
## (target/instr): the binaries removed unless KEEP=1, BASE's worktree and
## build unless KEEP_BASE=1 (tools/instr/compare.py;
## docs/design/benchmarks.md#instruction-counts)
# A comma `$(or ...)` would read as its arguments' separator.
instr_modes := put,keyed
instr-compare:
	python3 tools/instr/compare.py --cargo '$(CARGO)' --base '$(or $(BASE),origin/main)' \
	  --package '$(or $(PKG),fennec-http)' --example '$(or $(EXAMPLE),replays)' --modes '$(or $(MODES),$(instr_modes))' \
	  --uuids $(or $(UUIDS),8) --rounds $(or $(ROUNDS),7) --quiet $(or $(QUIET),4) $(if $(ARGS),--args '$(ARGS)') \
	  $(if $(PATTERN),--pattern '$(PATTERN)') $(if $(TRACE),--trace '$(TRACE)' --hit $(or $(HIT),30)) \
	  $(if $(WORK),--work '$(WORK)') $(if $(OUT),--out '$(OUT)') $(if $(KEEP),--keep) $(if $(KEEP_BASE),--keep-base)

## The browser module's size with every feature, with none, with each alone
## and with every one but each: raw, gzip -9 and brotli -q 11, in KB, and
## what each adds and saves. ONLY="geo collate" for those alone; JSON=1
## also writes crates/fennec-wasm/sizes.json, which site/build.py holds the docs to.
wasm-sizes:
	@ONLY="$(ONLY)" python3 crates/fennec-wasm/sizes.py $(if $(JSON),--json)

## How fast the browser module is, in Node: an HNSW build, `near`, a filter
## and an order, `match`, a page of vectors as JSON. A list of .wasm files
## holds builds of it side by side: node crates/fennec-wasm/speed.mjs a.wasm b.wasm
wasm-speed: wasm
	@node crates/fennec-wasm/speed.mjs

## `near` in the build without the indexes, which has no graph and measures every
## vector: 1 000, 10 000 and 50 000 rows of 128 and 384 dimensions, against
## the full module's walk and its own exact scan (ROWS=10000 for one size)
wasm-exact-speed: wasm wasm-lite
	@node crates/fennec-wasm/exact.mjs

## Where the browser module's bytes go: raw, gzip and brotli, its code by
## crate, module and part of the standard library, the largest functions and
## the generics whose copies weigh most. BASE=<git ref> builds that commit in
## a worktree beside it and shows what changed: make size-report BASE=main.
## WHY=<pattern> names the first of fennec's functions on each way to the
## functions matching it: make size-report WHY=flt2dec. BIN=fennec|fennec-server|
## fennec-shard|fennec-ffi (several: BIN="fennec-server fennec") reports those
## native builds' sections and code by crate instead, and with BASE= what moved
## by crate, module and function, the base built by the head's pinned compiler.
## FEATURES="text geo" measures the module built with those alone (none: none),
## or a native build: BIN=fennec-server FEATURES=none is the server without TLS.
## TARGET=<triple> builds BIN's for it (x86_64-unknown-linux-musl is the
## release's Linux tarball). ALL=1 is what CI's size job writes for a pull
## request: one table of six artifacts in bytes -- the module, fennec and
## fennec-server (for TARGET), the native library, what npm pack says
## @fennecdb/web unpacks to and studio's first load -- against BASE's, each
## side built by its own rust-toolchain.toml, and each build's report under
## it: make size-report ALL=1 BASE=main. JOBS=<n> runs n of its thirteen
## builds at once (one unless told: each ends in an LTO of a core and
## gigabytes). The module it measures is the one `make wasm` builds, byte for
## byte, its function names kept beside it: ALL=1 builds this tree's once
## more without them and fails unless the two are one file
size-report:
	@python3 crates/fennec-wasm/size_report.py $(BASE) $(if $(ALL),--all) $(if $(WHY),--why '$(WHY)') $(if $(BIN),--bin '$(BIN)') $(if $(FEATURES),--features '$(if $(filter none,$(FEATURES)),,$(FEATURES))') $(if $(TARGET),--target '$(TARGET)') $(if $(JOBS),--jobs '$(JOBS)')

## Every FennecQL text the repository holds -- the docs' blocks and inline
## code, the golden files, the sources' strings, the hand-written list --
## this tree's and BASE's, read by both trees with `parse`, `parse_exact`
## and `stored_definition`, a statement a named statement may hold by its
## canonical digest (tools/fennecql_corpus.py, the example
## crates/fennec-ql/examples/corpus.rs): fails where a text that parsed
## reads as another statement, is refused or panics, printing what changed
## (docs/design/fennecql.md#the-corpus). BASE=v0.2.0 holds this tree to the
## texts frozen at the tag, as its own parser read them
## (integrations/fennecql-corpus/v0.2.0.jsonl), BASE=frozen to every frozen
## corpus; FREEZE=<tag> adds a tag's from its tree and the earlier frozen
## corpora's texts, never replacing one. A failure writes every entry to
## paste beside the builds. CI runs BASE=origin/main and BASE=frozen.
## make fennecql-corpus BASE=origin/main
fennecql-corpus:
	@python3 tools/fennecql_corpus.py $(if $(FREEZE),--freeze $(FREEZE),$(if $(filter frozen,$(BASE)),--frozen,$(or $(BASE),origin/main)))

# The fuzzer's nightly, a date: AddressSanitizer is a nightly flag and Miri
# a nightly's component, and only the fuzz targets, the sanitized tests
# (`make sanitize`), the interpreted ones (`make miri`) and the jobs running
# them take one (ci.yml's fuzz-smoke, sanitize and miri, fuzz.yml). Moved
# forward in a pull request of its own.
FUZZ_NIGHTLY ?= nightly-2026-11-01
FUZZ_SECONDS ?=
# Flags for each run, CI's: `--corpus none`, and the weekly run's
# `--private` (a finding says its recipe alone) and `--seed`.
FUZZ_FLAGS ?=
ASAN ?= 0
FUZZ_HOST = $(shell $(CARGO) -vV | sed -n 's/^host: //p')
# AddressSanitizer, and LLVM's coverage counters on every edge, which the
# fuzzer reads to keep the inputs reaching new ones (crates/fennec-fuzz/src/cover.rs).
# std's hash keys are fixed by the binary's own `getrandom` on Linux, which
# std references weakly, so it binds at the static link: no flag of ours
# (crates/fennec-fuzz/src/main.rs).
FUZZ_RUSTFLAGS = -Zsanitizer=address -Cpasses=sancov-module -Cllvm-args=-sanitizer-coverage-level=3 -Cllvm-args=-sanitizer-coverage-inline-8bit-counters
FUZZ_BIN = $(if $(filter 1,$(ASAN)),target/$(FUZZ_HOST)/fuzz/fennec-fuzz,target/fuzz/fennec-fuzz)

## The fuzzer (crates/fennec-fuzz, docs/design/conventions.md#fuzzing): its
## targets listed; TARGET=<name> runs one -- FUZZ_SECONDS long, else until it
## finds something -- its corpus kept in target/fuzz/corpus/<name>, what it
## finds in target/fuzz/crashes (`fennec-fuzz replay <name> <file>` runs it
## again, `fennec-fuzz reproduce <name> <recipe>` makes a CI finding's input
## from the recipe it said). ASAN=1 builds it with AddressSanitizer and the
## coverage counters that guide it, on FUZZ_NIGHTLY (`make fuzz-toolchain`);
## without, a plain build mutates its seeds unguided
fuzz: fuzz-seeds
ifeq ($(ASAN),1)
	RUSTFLAGS="$(FUZZ_RUSTFLAGS)" $(CARGO) +$(FUZZ_NIGHTLY) build -p fennec-fuzz --profile fuzz --target $(FUZZ_HOST)
else
	$(CARGO) build -p fennec-fuzz --profile fuzz
endif
	@if [ -z "$(TARGET)" ]; then $(FUZZ_BIN) list; else $(FUZZ_BIN) run $(TARGET) $(if $(FUZZ_SECONDS),--seconds $(FUZZ_SECONDS)) $(FUZZ_FLAGS); fi

## Every target of the fuzzer for a count of runs its own (`--smoke`, about
## 30 s each on CI) under AddressSanitizer, guided by coverage, from the
## repository's seeds alone: CI's fuzz-smoke job. A count, never a time: a
## commit's smoke hands each the same inputs on any machine of a platform,
## and ends on the same line; six minutes of CPU time end one failing,
## named. FUZZ_SECONDS=N runs each that long instead; SMOKE_ASAN=0 a plain
## build
SMOKE_ASAN ?= 1
fuzz-smoke:
	@$(MAKE) --no-print-directory fuzz ASAN=$(SMOKE_ASAN)
	@bin=$(if $(filter 1,$(SMOKE_ASAN)),target/$(FUZZ_HOST)/fuzz/fennec-fuzz,target/fuzz/fennec-fuzz); \
	for t in $$($$bin names); do $$bin run $$t $(if $(FUZZ_SECONDS),--seconds $(FUZZ_SECONDS),--smoke) --corpus none $(FUZZ_FLAGS) || exit 1; done

## The tests of fennec-ffi, fennec-abi and fennec-core -- the C ABI an
## app's pointers and lengths reach, the file's mapping, the kernels, the
## arenas -- under AddressSanitizer on FUZZ_NIGHTLY (`make fuzz-toolchain`):
## CI's sanitize job (docs/design/conventions.md#sanitizers). For the host's
## triple, as the fuzzer is built, so build scripts and proc macros run
## uninstrumented; a report ends the run, failed. Leaks are not looked for
## (SANITIZE_ASAN_OPTIONS): the engine's tests forget a database on purpose,
## as a killed process leaves one
SANITIZE_RUSTFLAGS = -Zsanitizer=address
SANITIZE_ASAN_OPTIONS ?= detect_leaks=0
# The tests held to the standard library's own Unicode, which a nightly
# moves ahead of the pinned release's: they fail on a new Unicode by design,
# for the case tables to be written again (src/case.rs, tests/nocase.rs),
# and say nothing of memory.
SANITIZE_SKIP = --skip case::tests::the_tables_are_the_standard_library_s \
	--skip case::tests::the_unlike_runs_are_the_standard_library_s \
	--skip nocase::the_fold_is_python_s_casefold_at_every_code_point
sanitize:
	RUSTFLAGS="$(SANITIZE_RUSTFLAGS)" ASAN_OPTIONS="$(SANITIZE_ASAN_OPTIONS)" \
	  $(CARGO) +$(FUZZ_NIGHTLY) test --profile sanitize --target $(FUZZ_HOST) --no-fail-fast \
	  -p fennec-ffi -p fennec-abi -p fennec-core --lib --tests -- $(SANITIZE_SKIP)

## The tests Miri can run of the crates' `unsafe` code -- fennec-core's CRC
## instruction, lanes, kernels and arenas, what fennec-abi reads of a
## caller's buffers, the buffers a page hands fennec-wasm's exports and an
## app fennec-ffi's C ABI -- interpreted on FUZZ_NIGHTLY (`make
## miri-toolchain`) for x86_64-unknown-linux-gnu, and fennec-core's again
## for aarch64-unknown-linux-gnu, on any host: CI's miri job
## (docs/design/conventions.md#miri). tools/miri.sh names each test, what
## is left out and why; a report ends the run, failed
miri:
	@CARGO="$(CARGO)" NIGHTLY=$(FUZZ_NIGHTLY) sh tools/miri.sh

## FUZZ_NIGHTLY with Miri and the standard library's source, which Miri
## builds its own library from, for each target at its first run
miri-toolchain:
	rustup toolchain install $(FUZZ_NIGHTLY) --profile minimal --component miri --component rust-src

## FUZZ_NIGHTLY, the one nightly the fuzzer is built with
fuzz-toolchain:
	rustup toolchain install $(FUZZ_NIGHTLY) --profile minimal

## The fuzzer's seeds the repository holds as text: every FennecQL text of
## tools/fennecql_corpus.py, a JSON line each
fuzz-seeds:
	@mkdir -p target/fuzz/seeds
	@python3 tools/fennecql_corpus.py --list > target/fuzz/seeds/fennecql.jsonl

## The deterministic simulator (crates/fennec-sim, docs/design/simulation.md):
## the real sync, request path and engine on one thread, under a scheduler
## that owns the network, the clocks and the disks. Seeds FIRST (1) to
## FIRST+SEEDS-1 (500), what a pull request's `sim` job runs, and each of
## crates/fennec-sim/seeds/SUBJECT.txt, of each subject -- sync, follow
## (a primary, its stream and a copy) and compare -- or SUBJECT's alone,
## every seed run twice, a process a run, JOBS (2) at a time, the two hashes
## held equal; STEPS (3000) events each. SEED=k runs one of SUBJECT (sync),
## TRACE=1 with every event and action,
## SHRINK=1 shrinks a failing one within SIM_SHRINK_SECS (120); PLAN=<file>
## replays the plan a failure printed. Under --cfg fennec_sim, which every
## crate that ships refuses, in target/sim since a RUSTFLAGS change rebuilds
## everything, `-p fennec-sim` alone: a release with debug assertions and
## overflow checks, as model.yml builds the model, without LTO
SIM_ENV = RUSTFLAGS="--cfg fennec_sim" CARGO_TARGET_DIR=target/sim \
	CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 \
	CARGO_PROFILE_RELEASE_STRIP=false CARGO_PROFILE_RELEASE_DEBUG=line-tables-only \
	CARGO_PROFILE_RELEASE_DEBUG_ASSERTIONS=true CARGO_PROFILE_RELEASE_OVERFLOW_CHECKS=true
SIM_BIN = target/sim/release/fennec-sim
# SEEDS has chaos's default below: only one given here counts.
SIM_SEEDS = $(if $(filter command line environment,$(origin SEEDS)),$(SEEDS),500)
SIM_SUBJECTS = sync follow compare
SIM_ARGS = --subject $(or $(SUBJECT),sync) --steps $(or $(STEPS),3000)
sim:
	$(SIM_ENV) $(CARGO) build --release -p fennec-sim
	@SIM_COMMIT=$$(git rev-parse --short HEAD 2>/dev/null); export SIM_COMMIT; \
	if [ -n "$(PLAN)" ] && [ -n "$(TRACE)" ]; then $(SIM_BIN) one --plan '$(PLAN)' --check --trace; \
	elif [ -n "$(PLAN)" ]; then $(SIM_BIN) run $(SIM_ARGS) --plan '$(PLAN)' --jobs 2; \
	elif [ -n "$(SEED)" ] && [ -n "$(SHRINK)" ]; then $(SIM_BIN) shrink $(SIM_ARGS) --seed $(SEED); \
	elif [ -n "$(SEED)" ] && [ -n "$(TRACE)" ]; then $(SIM_BIN) one $(SIM_ARGS) --seed $(SEED) --check --trace; \
	elif [ -n "$(SEED)" ]; then $(SIM_BIN) run $(SIM_ARGS) --first $(SEED) --seeds 1 --jobs 2; \
	else failed=0; for s in $(or $(SUBJECT),$(SIM_SUBJECTS)); do \
	  $(SIM_BIN) run --subject $$s --steps $(or $(STEPS),3000) --first $(or $(FIRST),1) --seeds $(SIM_SEEDS) \
	    --jobs $(or $(JOBS),2) --pinned crates/fennec-sim/seeds/$$s.txt $(if $(PROGRESS),--progress) || failed=1; \
	done; exit $$failed; fi

## fennec-sim's unit tests under --cfg fennec_sim (its draws, queue, disk,
## clocks, network and plans), in the build `make sim` makes: CI's `sim`
## job runs them before the seeds
sim-test:
	$(SIM_ENV) $(CARGO) test --release -p fennec-sim --lib

## PyPI's fennecdb and npm's @fennecdb/web, @fennecdb/react and
## @fennecdb/cloudflare, whose module is its own, as a release
## publishes them, installed into a project and a venv of their own and
## used (PYTHON=... picks the interpreter; it wants 3.10 or newer), and
## NuGet's FennecDb where the .NET SDK is installed.
packages: wasm wasm-object
	@integrations/packages.sh
	@if command -v dotnet >/dev/null 2>&1; then integrations/dotnet/package.sh; \
	else echo "dotnet not found: FennecDb (NuGet) not checked"; fi

## One version wherever a release reads it: make version V=0.1.5, or
## V=1.0.0-rc.1 for a release candidate, written in each ecosystem's
## spelling of one. Refused while the release it moves on from has no
## fixture set (compat-fixtures); a candidate has none
version:
	@python3 tools/version.py $(or $(V),$(error V=<version> is required))

## A release's fixture set, from its tag alone: its fennec-server, fennec,
## module and engine built in a scratch directory (deleted after; BIN=<dir>
## keeps the binaries instead) and run into
## crates/fennec-core/tests/compat/v$(V)/, the files they write and the
## answers they gave, which every later build's compat:: tests open
## (RELEASING.md, step 7), by the programs MANIFEST.json names. A further
## set of the tag is `write <bin-dir> .../v$(V)+2` with BIN's programs.
## macOS or Linux: the builds about ten minutes, the writes about twelve
compat-fixtures:
	@test -n "$(V)" || (echo "V=<version> is required: make compat-fixtures V=0.2.0"; exit 1)
	@bin=$${BIN:-$$(mktemp -d)}; \
		python3 tools/compat_fixtures.py build v$(V) "$$bin" && \
		python3 tools/compat_fixtures.py write "$$bin" crates/fennec-core/tests/compat/v$(V); \
		status=$$?; if [ -z "$(BIN)" ]; then rm -rf "$$bin"; fi; exit $$status

## A page's database kept in real browsers (web/browser/run.mjs): persist,
## restore and openFile against the engine's own IndexedDB, WebCrypto and
## origin private file system, the page reloaded in the middle of a
## persist's transaction and at each step of a file's flush, a quota
## passed. BROWSERS="chrome firefox safari" (Chrome alone by default):
## Chrome and Firefox through puppeteer-core (CHROME_PATH, FIREFOX_PATH),
## Safari through safaridriver once `sudo safaridriver --enable` allowed it
browser-test: wasm
	@if [ "$(BROWSERS)" != safari ]; then cd web/browser && npm ci --no-audit --no-fund --loglevel=error; fi
	node web/browser/run.mjs $(or $(BROWSERS),chrome)

## What keeping a database costs a page: IndexedDB (persist) against an
## OPFS file (openFile), 32 MB, in a worker of headless Chrome --
## BROWSER=safari opens Safari instead, BROWSER=firefox runs Firefox.
file-bench: wasm
	@python3 crates/fennec-bench/browser/serve.py

## How fast the browser module answers in real browsers: `make wasm-speed`'s
## work (crates/fennec-wasm/workload.mjs) in a worker, and a 32 and a 100 MB
## image kept (persist, openFile) and restored from IndexedDB and from an
## OPFS file, each restore in a page loaded afresh, to its first query's
## answer -- three runs a cell, in headless Chrome and Firefox
## (crates/fennec-bench/browser/speed.py), appended to
## crates/fennec-bench/results/browser.tsv, each run its own id (RECORD=<id>,
## the time's by default) and its machine FENNEC_BENCH_MACHINE=<the
## hardware's label, as m1-air>, which the harness asks for first, once the
## module is built and before it reads the load or launches a browser:
## tools/bench_record.py refuses the tree's results a line without one
## site/build.py's MACHINES lists, and is handed the rows only after every
## cell is measured. Not started over a load of QUIET_LOAD (1.5).
## SHORT=1 runs every cell once at a size of seconds, recording only into
## RECORD_DIR; BROWSERS=chrome or firefox runs one (Safari is no column yet).
browser-speed: wasm
	@python3 crates/fennec-bench/browser/speed.py --browsers '$(or $(BROWSERS),chrome firefox)' \
	  $(if $(SHORT),--short) $(if $(RECORD),--record '$(RECORD)') $(if $(RECORD_DIR),--results '$(RECORD_DIR)')

## Serves the browser demo locally
serve: wasm
	@echo ""
	@echo "  ->  http://localhost:$(PORT)"
	@echo ""
	@cd web && python3 -m http.server $(PORT)

## The server over ./data.fennec, HTTP on 127.0.0.1:8080 unless HTTP=addr
## names another (a token: make server TOKEN=secret)
server:
	$(CARGO) run --release -p fennec-server -- --http $(or $(HTTP),127.0.0.1:8080) --file data.fennec \
	  --sync 250 $(if $(TOKEN),--http-token $(TOKEN),)

## A tenant node: one file per tenant under ./tenants, HTTP only.
## make node HTTP=127.0.0.1:8081 ADMIN=secret
node:
	$(CARGO) run --release -p fennec-server -- --dir tenants --http $(or $(HTTP),127.0.0.1:8081) \
	  --admin-token $(or $(ADMIN),$(error ADMIN=<token> is required)) --sync 250

## The router in front of the nodes; the directory lives in ./shard.fennec.
shard:
	$(CARGO) run --release -p fennec-shard -- --listen 127.0.0.1:8090 --directory shard.fennec

## What the router adds per request, how long a tenant move takes, and a
## query across 100 tenants against asking each (ARGS=latency or fanout
## for that part alone; ARGS=standby a standby router's request against
## the primary's; ARGS=regions a region keeping its own directory failing
## a node over while cut off from the global router, at leases of 1 and 5 s;
## ARGS=failovers a pair's failover and one across two nodes alone).
shard-bench:
	$(CARGO) run --release -p fennec-shard --example overhead -- $(or $(ARGS),100000 128)

## What a tenant's quota costs: a put held to a limit in process, and a
## tenant with every quota against one with none over HTTP, in turns
## (crates/fennec-http/examples/quotas.rs)
quota-bench:
	$(CARGO) run --release -p fennec-http --example quotas -- 20000

## What scoped callers' requests cost a server asked from CLIENTS (8)
## keep-alive connections at once for SECS (3) seconds, --request-rate's
## table among it: a row by id as one of 1 000 subjects in turn
## (MODE=scoped) or under the server's token (MODE=token), its rate and
## p50/p99; one process, a connection a client
## (crates/fennec-http/examples/request_rate.rs)
request-rate-bench:
	$(CARGO) run --release -p fennec-http --example request_rate -- $(or $(MODE),scoped) $(or $(CLIENTS),8) $(or $(SECS),3)

## How late a tenant node runs its tenants' scheduled statements: ten
## thousand tenants due at once, each opened, run and closed in turn -- a
## purge finding nothing, an insert, an insert under --sync always -- and
## how long a start with no hint takes to learn them
## (crates/fennec-http/examples/schedules.rs; ARGS="1000 empty" one part)
schedule-bench:
	$(CARGO) run --release -p fennec-http --example schedules -- $(or $(ARGS),10000)

## What a node's lease costs a write: a lone put in process with no fence
## and with a lease's, in turns, and Lease::allows alone
## (crates/fennec-http/examples/fence.rs)
fence-bench:
	$(CARGO) run --release -p fennec-http --example fence -- $(or $(ARGS),201)

## What HTTPS served by fennec-server costs, a row by id kept alive and a
## connection a request, and plain HTTP and HTTPS held to BASE=<another
## fennec-server> in turns, each round once the load is under 2.5
## (crates/fennec-http/examples/tls.rs)
tls-bench:
	$(CARGO) build --release -p fennec-server
	$(CARGO) run --release -p fennec-http --example tls -- target/release/fennec-server $(BASE)

## What the router dialing its nodes over TLS costs: a row by id relayed to
## a node over HTTPS and over plain HTTP, the plain relay held to
## BASE=<another fennec-shard> in turns, and a lease round and a dial over
## each, every round once the load is under QUIET (2.5), the clients run
## RUN seconds a turn (3) (crates/fennec-shard/examples/tls_dial.rs)
tls-dial-bench:
	$(CARGO) build --release -p fennec-shard -p fennec-server
	$(CARGO) run --release -p fennec-shard --example tls_dial -- target/release/fennec-shard \
	  target/release/fennec-server $(or $(BASE),-) $(or $(ROUNDS),5) $(or $(RUN),3) $(or $(QUIET),2.5)

## What a scoped write's rules cost: a `set` under the server's token and
## under a policy of a plain rule, a field list, a transition, a field
## list answering its row and a rule reading another collection, and a read
## by id under three of them, in process and over HTTP, in turns; ARGS="20000
## plain,reach" names sides, ARGS=streams a write beside scoped streams,
## ARGS=ranges an ordered index's range under a rule ordering by a claim
## (crates/fennec-http/examples/policy.rs)
policy-bench:
	$(CARGO) run --release -p fennec-http --example policy -- $(or $(ARGS),20000)

## What a statement bound to writes costs a scoped token's write, through
## fennec_http::handle in process: a write to a collection no statement is
## bound to, scoped and the server's, and a write waking one under the
## server's token and a customer's granted `wake`, in turns; ARGS="OPS
## ROUNDS" (crates/fennec-http/examples/wakes.rs)
wake-bench:
	$(CARGO) run --release -p fennec-http --example wakes -- $(or $(ARGS),20000 9)

## What checking a JSON Web Token costs, HS256, RS256 and ES256 in turns: the
## signature alone, a token's first check and one found among those verified
## (crates/fennec-http/examples/jwt.rs)
jwt-bench:
	$(CARGO) run --release -p fennec-http --example jwt -- $(or $(ARGS),300)

## RECORD=<run id> appends a bench's figures to
## crates/fennec-bench/results/<family>.tsv under that run id, each as
## measured, its machine FENNEC_BENCH_MACHINE=<the hardware's label, as
## m1-air>, refused without one before the recipe builds anything, and
## with one site/build.py's MACHINES does not list before the bench runs
## (tools/bench_record.py, FENNECBENCH_RECORD): replica-bench,
## requests-bench, roundtrip-bench, beir and scale-bench take it, in the
## one schema `ycsb` writes; without it they only print. A release's night
## measures the same benches at two commits
## (crates/fennec-bench/ycsb/run-ab.sh, docs/design/benchmarks.md#the-night).
## RECORD_DIR=<dir> appends to that directory instead (`make bench-smoke`'s).
RECORDED = $(if $(RECORD),$(if $(strip $(RECORD_DIR)$(FENNEC_BENCH_MACHINE)),,$(error RECORD=$(RECORD) appends to crates/fennec-bench/results: set FENNEC_BENCH_MACHINE to the hardware's label (m1-air; site/build.py's MACHINES lists them) and never this host's name. Nothing was built))python3 tools/bench_record.py --run $(RECORD) $(if $(RECORD_DIR),--results '$(RECORD_DIR)' )-- ,)

## Replication: a replica's lag under each sync policy, how fast it
## catches up and starts from an image, and what a failover loses.
## RECORD=<run id>: the figures to results/replication.tsv.
replica-bench:
	$(CARGO) build --release -p fennec-server
	$(RECORDED)$(CARGO) run --release -p fennec-http --example replica -- 100000 128
	$(RECORDED)$(CARGO) run --release -p fennec-server --example failover -- 10

## Every tenant of a node archived: a node of 1 000 tenants, 10 of them
## written and one of 64 MB, with no archiver, a tenant's own stream each
## and the node's one stream of every tenant -- the node's and the
## archiver's memory, threads, descriptors and CPU, the writes' round trips
## as the first images are taken and after, and a node restarted
## (ARGS="tenants active seconds sync way big_mb";
## crates/fennec-archive/examples/node_archive.rs); then the syncer's passes and
## a tenant's close under --sync 250 beside each way of archiving
## (PASSES="way seconds big_mb"; crates/fennec-http/examples/node_archive_passes.rs)
node-archive-bench:
	$(CARGO) build --release -p fennec-server -p fennec-cli
	$(CARGO) run --release -p fennec-archive --example node_archive -- $(or $(ARGS),1000 10 20 always)
	$(CARGO) run --release -p fennec-http --example node_archive_passes -- $(or $(PASSES),node 20 32)

## A --dir node's window under --sync 250, as the power-cut rig reads it: a
## node of each of TENANTS (2,8,32,64) tenants, every one written RATE (100)
## times a second, its pages' gaps and its writes' handover read from
## /_changes; HEAVY=spill,batch the first tenant slow to sync beside the
## rest, FILE=1 a file's server too, SECONDS (20) a run. This tree's release
## build against BASE_BIN (another build's fennec-server, copied aside) in
## turns, ROUNDS (2) of each, each run once the 1-minute load is under QUIET
## (4): one line a run to OUT (target/node-syncs/results.jsonl), the medians
## to its .log (crates/fennec-http/examples/node_syncs.py;
## docs/design/durability.md#a-nodes-syncs)
node_sync_tenants := 2,8,32,64
node-sync-bench:
	$(CARGO) build --release -p fennec-server
	python3 crates/fennec-http/examples/node_syncs.py $(if $(BASE_BIN),--base '$(BASE_BIN)') \
	  --tenants '$(or $(TENANTS),$(node_sync_tenants))' --rate $(or $(RATE),100) --seconds $(or $(SECONDS),20) \
	  --heavy '$(or $(HEAVY),none)' --rounds $(or $(ROUNDS),2) --quiet $(or $(QUIET),4) \
	  $(if $(FILE),--file) $(if $(OUT),--out '$(OUT)')

## Writers and readers at once, fennecdb against SQLite in one process:
## durable and buffered writes from 1, 4 and 16 threads, and reads alone,
## beside writers and beside blocks of 1 000 writes (a /batch's). ARGS=blocks
## the reads beside blocks alone, three times (NOPREP=1: the block's puts
## built under the write lock); ARGS=long the writers beside long reads.
concurrency-bench:
	$(CARGO) run --release -p fennec-bench --bin concurrency -- $(ARGS)

## A `set` of a constant against one of `n + 1`, over 100 000 rows and
## one row by id; 16 threads and 16 HTTP clients each incrementing one key
## 10 000 times, which must end at 160 000 (`set c {n: n + 1}`).
counters-bench:
	$(CARGO) build --release -p fennec-server
	$(CARGO) run --release -p fennec-bench --bin counters

## Points over a million rows, crowded round cities and spread evenly
## (crates/fennec-bench/src/bin/geo.rs): radii of 100 m to 100 km, the ten
## nearest within 50 km and anywhere -- through @geo and by the scan, against
## PostGIS's GiST and Redis's GEOSEARCH in Docker, each in turn -- the index's
## build, a put with it and without, and GEODIST held to distance().
## GEO_ARGS: --rows N --queries Q --only fennec,pg,redis --dist cities,uniform
geo-bench:
	$(CARGO) run --release -p fennec-bench --bin geo -- --pause 60 $(GEO_ARGS)

## A job queue's claim over a million jobs (JOBS=200000 for fewer): one
## worker's claim of ten through @sorted and through a scan, 16 threads
## and 16 HTTP clients claiming and acking every job, and the read,
## compare-and-set and read back a client sends without `returning`; then
## a claim held until a job comes (Fennec-Wait) against polling -- a job's
## pickup, a delayed one's, 100 and 1 000 held on an empty queue, a busy
## queue beside held claims, a put of another collection beside claims held
## (`held other`), one job to 10, 100 and 1 000 claims held, each its own
## group (`held contested`), one order to as many couriers each claiming the
## order nearest it (`held nearest`). QUEUE_ARGS="held busy" runs one part.
queue-bench:
	$(CARGO) build --release -p fennec-server
	$(CARGO) run --release -p fennec-bench --bin queue -- $(QUEUE_ARGS)

## Claiming the nearest ready order over HTTP, 1, 16 and 50 claimers at
## once: one statement (order distance(...) limit 1 returning id, and an
## inner get's near) against the dispatch example's read and /batch.
## ORDERS and CLAIMS shrink it.
nearest-bench:
	$(CARGO) build --release -p fennec-server
	$(CARGO) run --release -p fennec-bench --bin nearest

## A sync's seed beside the writes: single inserts at SEED_RATE a second
## (1000; 0 back to back) for 10 s, alone and beside a subscriber seeded
## over and over from a shape of SEED_ROWS (1 000 000), each kept through
## its first look and 100 ms after -- the writes' p99
## and longest, timed from when each was due, and each seed's time
## (crates/fennec-bench/src/bin/seed.rs; FENNEC_SERVER=<bin> another build).
seed-bench:
	$(CARGO) build --release -p fennec-server
	$(CARGO) run --release -p fennec-bench --bin seed

## A ledger's reconciliation beside its transfers: four clients sending
## transfer batches for 10 s, alone and beside a /batch of reads a second
## over a million journal entries -- their rate, p99 and longest wait
## (crates/fennec-bench/src/bin/recon.rs; FENNEC_SERVER=<bin> another build,
## FENNECBENCH_TRANSFERS=5000 a journal of 10 000).
recon-bench:
	$(CARGO) build --release -p fennec-server
	$(CARGO) run --release -p fennec-bench --bin recon

## What one request costs over the wire: a row by id, a filter, a near and a
## put, over fennec-server's HTTP (POST /query, kept alive) and PostgreSQL's
## extended and simple protocols, one client at a time and eight at once,
## against fennec-server started here and PostgreSQL + pgvector (`make
## pgvector-up` first, skipped without it). RECORD=<run id>: the figures to
## results/requests.tsv.
requests-bench:
	$(CARGO) build --release -p fennec-server
	$(BENCH_PG) $(RECORDED)$(CARGO) run --release -p fennec-bench --bin requests

## An MCP tool call against the /query it runs: in process, and one client's
## round trip to a release fennec-server --mcp
mcp-bench:
	$(CARGO) build --release -p fennec-server
	$(CARGO) run --release -p fennec-bench --bin mcp

## A paged read whose size and place change each request, limit and offset
## written into the text against sent as parameters
## (crates/fennec-bench/src/bin/pages.rs): once against the release server,
## once against one built with `--features timing`, whose GET /_timing has
## the parse cache's misses
pages-bench:
	$(CARGO) build --release -p fennec-server
	$(CARGO) build --release -p fennec-server --features timing --target-dir target/timing
	$(CARGO) run --release -p fennec-bench --bin pages
	FENNECBENCH_SERVER=target/timing/release/fennec-server $(CARGO) run --release -p fennec-bench --bin pages

## One client's round trip taken apart (crates/fennec-bench/src/bin/roundtrip.rs):
## YCSB's read by key and update of a field against fennec-server natively and
## in Docker -- built with `--features timing`, whose GET /_timing has each
## phase inside it -- and PostgreSQL 17 in Docker, its bind and execute
## logged. RT_ARGS: --systems server,server-docker,pg --modes always,250
## --records 100000 --ops 20000 --strace (the servers' system calls an op)
## --measure read,update,scan50 (scanN: N records from a key, with the bytes,
## packets and page faults of the container an op). RECORD=<run id>: the
## figures to results/requests.tsv.
roundtrip-bench:
	$(CARGO) build --release -p fennec-server --features timing --target-dir target/timing
	$(CARGO) build --release -p fennec-bench --bin roundtrip
	docker build --build-arg FEATURES=timing -t fennecdb-timing .
	printf 'FROM alpine:3\nRUN apk add --no-cache strace\n' | docker build -t fennec-strace -
	$(RECORDED)./target/release/roundtrip $(RT_ARGS)

## What loading 100 000 rows costs each way a client can send them: in
## process, and over HTTP as a REST array, a /batch and a /query put of
## 1 000, with the vector index kept and without, then read back a page at
## a time; PostgreSQL's COPY and INSERT beside them (`make pgvector-up`
## first, skipped without it). FENNECBENCH_ROWS=2000 loads fewer.
load-bench:
	$(CARGO) build --release -p fennec-server
	$(BENCH_PG) $(CARGO) run --release -p fennec-bench --bin load

## When size comes first: no import, abort instead of panic unwinding.
## TARGET=x86_64-unknown-linux-musl builds it as CI's build job does, which
## holds its size to tools/size-budgets.json.
small:
	@$(CARGO) build --profile cli -p fennec-cli --no-default-features $(if $(TARGET),--target $(TARGET))
	@f="$${CARGO_TARGET_DIR:-target}/$(if $(TARGET),$(TARGET)/)cli/fennec"; echo "$$f  $$(wc -c < "$$f") bytes"

## Scale measurement (clustered embedding distribution). --uniform gives
## the pathological case. BENCH_ROWS and BENCH_DIM shrink it.
BENCH_ROWS ?= 100000
BENCH_DIM ?= 128
bench:
	$(CARGO) run --release -p fennec-core --example bench -- $(BENCH_ROWS) $(BENCH_DIM)

## Comparison against SQLite and PostgreSQL.
## For the PostgreSQL arm, first: make pgvector-up. COMPARE_ROWS and
## COMPARE_DIM shrink it.
COMPARE_ROWS ?= 100000
COMPARE_DIM ?= 128
compare:
	$(BENCH_PG) $(CARGO) run --release -p fennec-bench -- $(COMPARE_ROWS) $(COMPARE_DIM)

## Retrieval quality on BEIR, nDCG@10 for every way of ranking ten documents:
##   make beir BEIR=path/to/scifact
## The directory is one of BEIR's zips unpacked, with the vectors
## crates/fennec-bench/beir/embed.mjs writes beside it (npm install there once);
## without them BM25 alone is scored. FENNECBENCH_TEXT=chars (or prefix=6)
## gives the text index its options. RECORD=<run id>: the figures to
## results/beir.tsv.
beir:
	@test -n "$(BEIR)" || (echo "usage: make beir BEIR=<dataset dir> (vectors: crates/fennec-bench/beir/embed.mjs; SPLADE, optional: splade.mjs)"; exit 1)
	$(RECORDED)$(CARGO) run --release -p fennec-bench --bin beir -- $(BEIR)

## The LangChain and LlamaIndex vector stores against their frameworks' own
## tests: fennec-server built and started here, the tests from a python:3.13
## container (Docker). The integrations may use outside packages; the
## crates may not.
python-test:
	integrations/python/run-tests.sh

## The native library an app links (crates/fennec-ffi), in the ffi profile:
## for this machine, or TARGET=aarch64-linux-android and the like (the
## toolchain's linker for it on the PATH, the NDK's for Android). The size
## printed is the shared library's, stripped as the profile strips it --
## built alone, since beside the static library and the rlib its link-time
## optimisation left it 4% larger. JNI=1 adds the Kotlin binding's functions.
FFI_TARGET = $(or $(TARGET),$(shell rustc -vV | sed -n 's/^host: //p'))
ffi:
	@$(CARGO) rustc -q -p fennec-ffi --lib --profile ffi --target $(FFI_TARGET) $(if $(JNI),--features jni) --crate-type cdylib
	@for f in target/$(FFI_TARGET)/ffi/libfennec_ffi.dylib target/$(FFI_TARGET)/ffi/libfennec_ffi.so; do \
		test -f $$f && echo "$$f  $$(wc -c < $$f) bytes"; done; true

## A call through the native library against the same work through
## fennec-server's HTTP handler in process: an open, a put, a near
ffi-bench:
	$(CARGO) run --release -p fennec-ffi --example ffi_bench

## What the sync core (fennec_abi::sync) costs a change it applies, against
## the same rows put straight into the engine: a text row, a 128-dim row
## under HNSW, changes of one and of 100, a seed of 10 000
sync-bench:
	$(CARGO) run --release -p fennec-abi --example sync_bench

## The Swift package (Package.swift, integrations/swift) on macOS: the
## XCFramework's macOS slice for this machine, then swift test -- the
## engine, the builder over every golden case, live queries, a replica
## against a fennec-server the tests start -- and the tests again with
## Swift's cooperative pool cut to one thread (test-strict.sh)
swift-test:
	integrations/swift/run-tests.sh

## The Kotlin library's JVM tests (integrations/kotlin): the native library
## built for Linux with its JNI functions and the server the sync tests
## start, then JUnit under Gradle -- in rust and gradle:8-jdk17 containers
## unless this is Linux with Gradle
kotlin-test:
	integrations/kotlin/run-tests.sh

## The Dart package's tests (integrations/dart): the native library for
## this machine and the server the sync tests start, then dart test
## against them -- and flutter test for the plugin where Flutter is
## installed
dart-test:
	integrations/dart/run-tests.sh

## The Go SDK (integrations/go) against fennec-server processes its tests
## start: a primary, a replica of it and a node of tenants
go-test:
	@$(CARGO) build -q -p fennec-server
	cd integrations/go && go vet ./... && go test -count=1 ./...

## The .NET SDK (integrations/dotnet) the same way, with the .NET on the
## machine or, on Linux without one, from the dotnet/sdk:8.0 image
dotnet-test:
	integrations/dotnet/run-tests.sh

## The docs' example for each language over HTTP, against a real
## fennec-server: Python (the fennecdb client), Java, PHP and Ruby from
## containers of their own (Docker), JavaScript, Go, C# and Rust with the
## Node, Go, .NET and Rust on the machine; then the docs' statements held to
## those programs and the HTTP page's curl tab run as written (Python 3)
languages-test:
	integrations/languages/run-tests.sh

## The Notes examples (examples/) on this checkout's build, each its smoke
## test: Node, Python, Go, .NET, Rust and the Swift CLI with the toolchains
## on the machine, Kotlin's JVM CLI in Docker unless this is Linux with
## Gradle, Flutter (or its logic under plain Dart) where installed.
## E=python go for some of them
examples-test:
	examples/run-tests.sh $(E)

## The recipes of the docs (auth, files in S3 or R2, functions and webhooks) against
## this checkout's fennec-server and web/: each demo's output held to
## examples/recipes/golden/ and the golden to the pages that paste it. The files
## recipe needs Docker (an S3-compatible store), the Worker's part wrangler (CI
## installs it pinned); RECIPES_UPDATE=1 writes the golden again.
recipes-test:
	examples/run-tests.sh recipes

## useLiveQuery for React, against a stand-in and a real fennec-server + replica
## (needs `make wasm`)
react-test:
	@$(CARGO) build -q -p fennec-server
	cd integrations/react && npm ci --no-audit --no-fund --loglevel=error && npm test

## The LangChain.js vector store over a database in the page and over
## fennec-server's HTTP endpoint (needs `make wasm`)
langchain-test:
	@$(CARGO) build -q -p fennec-server
	cd integrations/langchain && npm ci --no-audit --no-fund --loglevel=error && npm test

## The MCP server held to the official TypeScript client over Streamable HTTP
## and stdio, in both eras, with the configurations the docs give; then the
## example agent's tools, run without its model
mcp-test:
	@$(CARGO) build -q -p fennec-server -p fennec-cli
	cd integrations/mcp && npm ci --no-audit --no-fund --loglevel=error && npm test
	cd examples/mcp-agent && npm ci --no-audit --no-fund --loglevel=error && \
	    d=$$(mktemp -d) && FENNEC_BIN=$(CURDIR)/target/debug/fennec FENNEC_FILE=$$d/agent.fennec node agent.mjs --check; \
	    s=$$?; rm -rf "$$d"; exit $$s

## Retrieval for the Vercel AI SDK against its own mock models (needs `make wasm`)
ai-sdk-test:
	cd integrations/ai-sdk && npm ci --no-audit --no-fund --loglevel=error && npm test

## A database kept in a Durable Object's storage: persist, restore, and
## storage that fails part way, against stand-ins for a SQLite-backed and a
## key-value backed object; then the example Worker under `wrangler dev`,
## stopped and started again (needs `make wasm`); then the global entry
## (entry/) under `wrangler dev` in front of two regions' fennec-shard
## routers and fennec-server nodes, and in front of stand-ins. The object's
## module is built first, its export's own tests run natively and its answers
## held to a fennec-server's (parity.test.js; SEED and ROUNDS for another
## list of random statements)
cloudflare-test: wasm-object
	$(CARGO) test -p fennec-wasm --features object --lib
	$(CARGO) build -p fennec-server -p fennec-shard
	cd integrations/cloudflare && npm ci --no-audit --no-fund --loglevel=error && npm test

## A Durable Object's first answer after an eviction: the example Worker
## under `wrangler dev`, loaded, restarted, and its first `near` timed
## against the ones after it (needs `make wasm`; SIZES=1000,10000 to choose);
## then the rows a write and a checkpoint cost (rows.mjs) and what a
## restore holds at its peak (memory.mjs; ROWS=50000)
cloudflare-bench:
	cd integrations/cloudflare && npm ci --no-audit --no-fund --loglevel=error && node coldstart.mjs && node rows.mjs && node memory.mjs

## What the global entry adds to a request under `wrangler dev`: a read by
## id through it -- the tenant's home heard, in the colo's cache, never
## heard (a relay) -- against the router asked directly, in turns
## (integrations/cloudflare/entry/bench.mjs; N=2000 ROUNDS=6 to choose)
entry-bench:
	$(CARGO) build --release -p fennec-server -p fennec-shard
	cd integrations/cloudflare && npm ci --no-audit --no-fund --loglevel=error && BUILD=release node entry/bench.mjs

## What `order ... collate tr` costs over a million Turkish names, in fennecdb
## and (after `make pgvector-up`) in PostgreSQL under ICU's tr-x-icu
collate-bench:
	$(BENCH_PG) $(CARGO) run --release -p fennec-bench --bin collate

## Verifies the import's PostgreSQL arm and `--follow` against a live server,
## TLS on in it: every `#[ignore]`d test of fennec-import's tests/pg.rs and
## tests/follow.rs and of fennec-server's tests/follow.rs. CI's `postgres`
## job runs its two cargo lines against a service container started as
## `pgvector-up` starts this server, and fails unless each test ran and
## passed. The tests are handed the server's URL (PG_URL) whatever the
## caller's FENNEC_TEST_PG_URL names, so PG_PORT moves them with it. A
## failure prints the end of the server's log before it goes.
import-test: pgvector-up
	@$(MAKE) pgvector-tls && export FENNEC_TEST_PG_URL="$(PG_URL)" && \
	  $(CARGO) test -p fennec-import --test all -- --ignored pg:: follow:: && \
	  $(CARGO) test -p fennec-server --test all -- --ignored follow::; \
	  status=$$?; [ $$status -eq 0 ] || docker logs --tail 100 fennecbench-pg; \
	  $(MAKE) pgvector-down; exit $$status

## `fennec import --follow` against a live server: commit-to-visible latency,
## how fast a burst drains, how long a cut stream takes to come back.
## Needs `make pgvector-up` first, whose address, read back from Docker, it
## is handed as FENNEC_TEST_PG_URL where the caller set none.
follow-bench:
	FENNEC_TEST_PG_URL="$${FENNEC_TEST_PG_URL:-$(PG_URL)}" $(CARGO) run --release -p fennec-import --example follow -- 10000 384

## `fennec-server --follow` serving what it follows: commit to a subscriber of
## the collection, and a server killed while the table is written to,
## started again. Needs `make pgvector-up` first, handed on as for
## follow-bench.
mirror-bench:
	$(CARGO) build --release -p fennec-server
	FENNEC_TEST_PG_URL="$${FENNEC_TEST_PG_URL:-$(PG_URL)}" $(CARGO) run --release -p fennec-server --example mirror -- 10000

## PostgreSQL 17 with pgvector 0.8.7, by the digest of the tag's index
## (linux/amd64 and linux/arm64): ci.yml's `postgres` service names it too,
## so CI and a developer's run start the same server, and a new one is a
## change to both made on purpose. `make import-test
## PG_IMAGE=pgvector/pgvector:pg18` tries another.
PG_IMAGE ?= pgvector/pgvector:0.8.7-pg17@sha256:b513c48566e4777cd3370451400000c78eda6a08131d68f4c31d4a76f27bd8fd

## The host port `pgvector-up` publishes its server on: 55432, which the
## tests, the examples and the benchmarks dial unless told another
## (FENNEC_TEST_PG_URL; FENNECBENCH_PG), or 0 for one Docker picks. A fixed
## one is a developer's machine's alone: 55432 lies in the range Linux gives
## outgoing connections (32768 to 60999), and a CI runner found it taken
## (ci.yml's `postgres` job, whose service takes a port Docker picks, as
## the bench smoke's `make pgvector-up PG_PORT=0` does:
## docs/design/conventions.md, Ports). PG_URL is the server's address as
## Docker published it, read back in a recipe's shell. PG_PORT is make's
## command line's alone (`make import-test PG_PORT=0`), not `?=`: it is a
## name other projects' environments export, and a server one of them moved
## is a benchmark's PostgreSQL arm skipped.
PG_PORT = 55432
PG_URL = postgres://postgres:fennec@127.0.0.1:$$(docker port fennecbench-pg 5432/tcp | sed -n '1s/.*://p')/fennecbench

## A recipe line's prefix for a bench that compares against `pgvector-up`'s
## server: FENNECBENCH_PG as the caller set it, else the address Docker
## published that server on, read back before the bench starts -- 55432 as
## a person starts it, the port Docker picked under `PG_PORT=0` -- and
## unset where none runs, the bench then dialling its default and skipping
## its PostgreSQL arm when nothing answers.
BENCH_PG = [ -n "$${FENNECBENCH_PG:-}" ] || { p=$$(docker port fennecbench-pg 5432/tcp 2>/dev/null | sed -n '1s/.*://p'); \
  [ -z "$$p" ] || export FENNECBENCH_PG="postgres://postgres:fennec@127.0.0.1:$$p/fennecbench"; };

## Starts PostgreSQL with pgvector for the comparison. `wal_level=logical`
## is for `fennec import --follow` and its tests; it changes what is logged
## for updates and deletes, not how the compared reads run.
## --shm-size: a parallel HNSW build holds its graph in dynamic shared
## memory, up to maintenance_work_mem, which scale-bench sets to 1 800 MB so
## that its graphs build in memory.
## Ready once it answers over TCP, asked 120 times a second apart at most:
## the image first runs a server of its own on the socket alone, for its
## setup, and stops it, so a `pg_isready` over the socket could take that
## one for this.
pgvector-up:
	docker run -d --name fennecbench-pg --rm \
	  -e POSTGRES_PASSWORD=fennec -e POSTGRES_DB=fennecbench \
	  -p $(PG_PORT):5432 --shm-size=2g $(PG_IMAGE) \
	  -c shared_buffers=1GB -c maintenance_work_mem=1GB \
	  -c max_parallel_workers_per_gather=0 -c wal_level=logical
	@echo "waiting for it to become ready..."
	@n=0; until docker exec fennecbench-pg pg_isready -h 127.0.0.1 -U postgres -d fennecbench >/dev/null 2>&1; do \
	  n=$$((n + 1)); if [ $$n -ge 120 ]; then docker logs fennecbench-pg; echo "not ready after $$n tries"; exit 1; fi; \
	  sleep 1; done
	@echo "$(PG_URL)"

## Removes the server with its data: the image keeps PostgreSQL's data
## directory in an anonymous volume, which `--rm` removes with a container
## that exits, not with one `docker rm` takes running -- without `-v` one
## was left behind at every up and down, five of them 2.7 GB on one machine.
pgvector-down:
	-docker rm -f -v fennecbench-pg

## TLS on in the server `make pgvector-up` started (PG=<container> another),
## with fennec-wire's test certificates -- a CA of their own, `localhost` --
## for `make import-test`'s TLS test. Off in `pgvector-up` itself: a libpq
## client's `prefer` would take it, and the benchmarks' figures with it.
## The reload is a signal the server takes in its own time, so this ends
## once a session over TCP is encrypted: a certificate the server refused
## fails here, not in the test.
PG ?= fennecbench-pg
pgvector-tls:
	@docker cp crates/fennec-wire/tests/certs/server.pem $(PG):/var/lib/postgresql/server.pem
	@docker cp crates/fennec-wire/tests/certs/server.key $(PG):/var/lib/postgresql/server.key
	@docker exec $(PG) sh -c 'chown postgres:postgres /var/lib/postgresql/server.* && chmod 600 /var/lib/postgresql/server.key'
	@docker exec $(PG) psql -qU postgres -d postgres \
	  -c "alter system set ssl_cert_file = '/var/lib/postgresql/server.pem'" \
	  -c "alter system set ssl_key_file = '/var/lib/postgresql/server.key'" \
	  -c "alter system set ssl = on" -c "select pg_reload_conf()" >/dev/null
	@n=0; until docker exec $(PG) psql -qAtX "host=127.0.0.1 sslmode=require user=postgres dbname=postgres" -c "select 1" >/dev/null 2>&1; do \
	  n=$$((n + 1)); if [ $$n -ge 30 ]; then docker logs --tail 20 $(PG); echo "TLS not on in $(PG) after $$n tries"; exit 1; fi; \
	  sleep 1; done

## Builds the server image (static with musl, ~7 MB)
docker:
	docker build -t fennecdb .

## Starts the container: make docker-run TOKEN=<32 bytes or more>, such as
## openssl rand -hex 32 makes: the server listens on 0.0.0.0 inside it.
## The memory limit must be at least 3x the data file (compact peak).
docker-run: docker
	@test -n "$(TOKEN)" || (echo 'token required, 32 bytes or more: make docker-run TOKEN=$$(openssl rand -hex 32)'; exit 1)
	docker run -d --name fennecdb --restart unless-stopped \
	  -p 127.0.0.1:8080:8080 -v fennecdata:/data \
	  -e FENNEC_HTTP_TOKEN=$(TOKEN) --memory 1g --memory-swap 1g fennecdb
	@echo "http://127.0.0.1:8080"

## Compacts the running container's file: what deletes and rewrites left
## dead goes, and every graph holding tombstones is built again.
docker-compact:
	@test -n "$(TOKEN)" || (echo "token required: make docker-compact TOKEN=<the container's token>"; exit 1)
	curl -fsS -H 'Authorization: Bearer $(TOKEN)' -d '{"query": "compact"}' \
	  http://127.0.0.1:8080/query

docker-down:
	-docker rm -f fennecdb

## Slow clients against a release fennec-server, bounded and on loopback:
## 2 x MAX (50) clients for SECS (300) trickling a head, a body, or asking
## answers and reading none, each cut at its bound (--header-timeout,
## --write-timeout) and coming back, a refusal waiting its Retry-After,
## beside one client asking a request every 50 ms on a kept-alive
## connection, which must see no failure and a p99 under 1 s
## (tools/slow_client_check.py; docs/design/http.md#slow-clients). The
## server ends with the script (--exit-on-stdin-close), which is killed on
## the way out. Run it on a quiet machine: the p99 is a time
slow-client-check:
	$(CARGO) build --release -p fennec-server
	@python3 tools/slow_client_check.py --server target/release/fennec-server \
	  --max $(or $(MAX),50) --secs $(or $(SECS),300) & pid=$$!; \
	  trap 'kill $$pid 2>/dev/null' EXIT INT TERM; wait $$pid

## The "fennecdb data" Grafana dashboards end to end (Docker): monitoring/'s
## compose with fennec-server and Grafana's fennecdb-datasource built from this
## checkout, under a project of its own (the recipe's shell's pid in its
## name) and on loopback ports Docker picks (0), read back with `docker
## compose port`, so it runs beside a stack already up and beside another
## check; every panel's query and the variables' asked of
## Grafana's /api/ds/query, through the Infinity data source and through the
## plugin, and held to fennec-server's own answer, the plugin's alert rule
## evaluated; then down with its volumes, whatever happened
GRAFANA_CHECK = FENNEC_HTTP_TOKEN=grafana-check-data-token-of-32-bytes \
	FENNEC_METRICS_TOKEN=grafana-check-scrape-token-of-32-bytes \
	FENNEC_JWT_SECRET=grafana-check-secret-of-32-bytes-at-least \
	FENNEC_PORT=0 GRAFANA_PORT=0 PROMETHEUS_PORT=0 \
	docker compose -p fennec-grafana-check-$$$$ -f monitoring/docker-compose.yml
grafana-check:
	@$(GRAFANA_CHECK) up -d --build && \
	  GRAFANA_URL=http://$$($(GRAFANA_CHECK) port grafana 3000) \
	  FENNEC_URL=http://$$($(GRAFANA_CHECK) port fennecdb 8080) FENNEC_HTTP_TOKEN=grafana-check-data-token-of-32-bytes \
	    sh -c 'node monitoring/grafana/check.mjs && node monitoring/grafana/check-plugin.mjs'; \
	  status=$$?; \
	  if [ $$status -ne 0 ]; then $(GRAFANA_CHECK) logs --no-color --tail 60; fi; \
	  $(GRAFANA_CHECK) down -v --remove-orphans; exit $$status

## deploy/: the alert rules checked and their tests run by promtool, the
## tunnel's rules asked of cloudflared's own matcher (a tenant's paths
## through, every other path and a tenant's replication stream 404), the
## script the images build their binaries with (tools/image-cargo.sh) held
## to a tree older than its last build and to a unit compiled from other
## bytes, then the systemd units under a real systemd (Docker, privileged):
## two machines, every unit installed as deploy/RUNBOOK.md installs it, checked
## by `systemd-analyze verify`, started and used -- a region, two nodes and
## a tenant made through the global router, its tokens on no command line
## and no environment readable by another role, its limits and sandbox in
## force, a stop that syncs, a node's sealed root written into SeaweedFS by
## its archiver while its tenant is written and restored row for row, a
## standby archiver taking the root, another address of the node refused,
## the node moved by the runbook's lines (both archivers stopped, one
## started with --node-moved until it holds, the other its standby taking
## the root after it without), the standby router promoted by the units --
## then all removed
PROMTOOL = docker run --rm -v "$(CURDIR)/deploy/alerts:/a:ro" -w /a --entrypoint promtool prom/prometheus:v3.15.0
deploy-check:
	$(PROMTOOL) check rules fennecdb.rules.yml
	$(PROMTOOL) test rules fennecdb.rules.test.yml
	python3 deploy/test/ingress.py
	python3 deploy/test/image_cargo.py
	docker build -f deploy/Dockerfile --target systemd -t fennec-kit-systemd .
	python3 deploy/test/units.py

## The failover drill (Docker): two regions -- a router keeping each one's
## directory and its standby, two nodes in two zones, an archiver a node --
## behind the global router and its standby; writers record every write
## answered while a node is killed and brought back, a region's router is
## killed and its standby promoted, the global routers are cut off, and a
## tenant is restored from its archive to a moment (the rows answered by then,
## and the one after them only where its answer never came); every answered
## write is read back (lost = 0) and the times printed. No fixed port,
## everything removed after. Its judgments' tests run first, with no Docker.
## DRILL_LEASE, DRILL_TENANTS, DRILL_RATE, DRILL_KEEP=1, DRILL_JSON=<path>
drill:
	python3 deploy/drill/test_drill.py
	docker build -f deploy/Dockerfile --target kit -t fennec-kit .
	python3 deploy/drill/drill.py

## The drill's seeded faults (Docker): a region of three nodes, its router
## and standby, every container held to --cpus and --memory, clients writing
## and reading registers and appending rows while a schedule drawn from each
## seed kills and pauses nodes, delays, drops and cuts links between a router
## and a node and between two nodes (tc netem), kills a node again mid
## catch-up, fails a move's source over and jumps a node's clock (a test
## build's, `test-clock`), each fault drawn again until it lands. After each
## fault heals every replica's rows are held to its primary's; at the end the
## history is held to the YCSB register checker, every write and append
## answered found -- but one a failover lost while its replica was behind,
## the window the design names, counted -- and no tenant written by two
## primaries at once (deploy/drill/oracle.py). The driver runs in a container
## too, removed with everything else however the run ends.
## SEEDS (3) seeds from SEED0 (1), CHAOS_MINUTES (3) of faults each, at a
## lease of CHAOS_LEASE (5) s; CHAOS_OUT=<dir> keeps each seed's result, and a
## failure's history and logs; CHAOS_KEEP=1 leaves a failed seed's containers
SEEDS ?= 3
SEED0 ?= 1
CHAOS_MINUTES ?= 3
chaos:
	python3 deploy/drill/test_oracle.py
	docker build -f deploy/Dockerfile --target chaos -t fennec-kit-chaos .
	SEEDS=$(SEEDS) SEED0=$(SEED0) CHAOS_MINUTES=$(CHAOS_MINUTES) python3 deploy/drill/chaos.py

## A file under updates, compacted on its own or not: YCSB's 1 KB records,
## a field updated at a time while a thread reads whole records, the file's
## size, the reads' latency during and after each compact, the major faults,
## the page cache's room and how long a swap held the write lock, a line a
## second; at the end the update rate in 100 ms buckets while a compact ran,
## its median and its worst, and the bytes written a byte updated.
## COMPACT_ARGS, e.g. "--updates 5000000 --mode durable --writers 16 --auto
## off", "--memory off" for half the file dead alone, or "--series <file>"
## for every bucket, the writers' lock waits and the faults beside it.
COMPACT_ARGS ?= --records 1000000 --updates 5000000
compact-bench:
	$(CARGO) build --release -p fennec-core --example compaction
	./target/release/examples/compaction $(COMPACT_ARGS)

## What `create index` and `compact` cost the readers and writers of a
## running database: under the write lock, then beside it; and the heap
## and the read lock a graph keeper's save takes, its graph clean and with
## a fifth of its vectors written again.
maintenance-bench:
	$(CARGO) run --release -p fennec-core --example maintenance -- 100000 128

## A vector collection written over -- 20 000 x 16 updated 500 000 times, the
## P6 soak's `docs` -- with nothing rebuilding its graph, then with a keeper
## rebuilding it beside the writer once its tombstones outnumber its live
## nodes: the graph's nodes, heap and record, each rebuild's time and holds
## of the lock, and at each look recall@10 of 200 `near`s against `exact`
## and their p50 and p99 (crates/fennec-core/examples/churn.rs; CHURN_DIM
## dimensions, 16 unless set, past 16 spanned by 16 hashed numbers;
## CHURN_RATE updates a second, 2 000 unless set; about five minutes at 16).
## A rebuild the writer outran ends its run, exit status 3: at 768
## dimensions 2 000 a second did, 500 did not (CHURN_RATE=500).
CHURN_DIM ?= 16
CHURN_RATE ?= 2000
churn-bench:
	$(CARGO) build --release -p fennec-core --example churn
	./target/release/examples/churn 20000 500000 $(CHURN_DIM) none 0
	./target/release/examples/churn 20000 500000 $(CHURN_DIM) rebuild $(CHURN_RATE)

## `highlight()`, `snippet()` and `facet` over 100 000 documents: a row's
## marks against `match` alone, a facet by the buckets and by the scan, and
## the text index's build and `match` -- which must not move -- against a
## build from before them (the program runs there too, the rest `n/a`).
## SEARCH_ROWS shrinks it.
SEARCH_ROWS ?= 100000
search-bench:
	$(CARGO) run --release -p fennec-core --example search -- $(SEARCH_ROWS)

## `match ... fuzzy` and `match ... prefix` over 100 000 documents of
## made-up words: the sorted words' build and size, the walk alone at one
## edit and two, and a query plain, with a typo and half typed. BEIR=<dir>
## times the walk over that dataset's words as well; FUZZY_ROWS shrinks it.
FUZZY_ROWS ?= 100000
fuzzy-bench:
	$(CARGO) run --release -p fennec-core --example fuzzy -- $(FUZZY_ROWS) $(BEIR)

## What a text index holds, counted by the allocator: a tenant's 200 notes
## of 30 words over a Zipf vocabulary and of made-up words, the bytes asked
## for, the allocations, musl's slots for them and `memory_bytes`.
## BEIR="<dir> <dir>": those datasets' corpora instead.
text-memory:
	$(CARGO) run --release -p fennec-core --example textmem -- $(if $(BEIR),beir $(BEIR))

## A `nocase` field against a plain one over 100 000 rows: a put asking
## `@unique`, an equality by the index and by the scan, `~`, an order, a
## group and a facet (crates/fennec-core/examples/nocase.rs)
nocase-bench:
	$(CARGO) run --release -p fennec-core --example nocase -- $(ARGS)

## An index over several fields: a million posts over 10 000 owners, the
## latest twenty of one owner and a feed over ten, through `@sorted(owner,
## created desc)` against `created @sorted`, `owner @hash` and the scan; a
## lone put beside each; `@unique(org, slug)` against `@unique` on the two
## joined; and the ordered index's own reads and writes (`sorted`), whose
## chunks the index shares (crates/fennec-core/examples/composite.rs).
composite-bench:
	$(CARGO) build --release -p fennec-core --example composite
	./target/release/examples/composite all 1000000 10000
	./target/release/examples/composite sorted 1000000

## A `lookup` over a key of several fields: a tenant's 20 shops x 3 orders x
## 5 lines, `on (org, shop) = (org, id)` through `@sorted(org, shop, at
## desc)` against the key joined into one `@hash` text field, the tenant left
## out of a `@hash` key, and that key walked through an index it leads; and
## `required` counted from the children's side (crates/fennec-core/examples/
## lookups.rs). ARGS="all 500 2": 500 orders a shop. ARGS=single: the
## `@hash` key alone, for a build from before the feature. ARGS=shared:
## parents sharing a key -- `required` and a level's `where` passing none of
## its children, three levels -- beside keys each parent's own.
lookup-bench:
	$(CARGO) build --release -p fennec-core --example lookups
	./target/release/examples/lookups $(if $(ARGS),$(ARGS),all)

## `in $1` -- one parameter holding the list -- against the same list
## written out with a parameter a value, `in [$1, $2, ...]`, for 10 and
## 1 000 ids by `id` and by a `@hash` field of 100 000 rows: in process, and
## over fennec-server's HTTP, one client and eight
## (crates/fennec-bench/src/bin/lists.rs).
lists-bench:
	$(CARGO) build --release -p fennec-server
	$(CARGO) run --release -p fennec-bench --bin lists

## `in (get ...)` against the same `in [..]` written out, and against the
## `lookup ... required` that asks the same question from the other side:
## 20 000 customers and 200 000 orders.
subquery-bench:
	$(CARGO) run --release -p fennec-core --example subquery -- 20000

## Expressions, `group` by several keys and by `bucket`, `count(distinct)`,
## `first`/`last`: a million events and a million ticks, each question as one
## query against the queries a client sent before; then the fixed aggregates
## of before (`ARGS=old` asks only those, for another commit; `ARGS=writes`
## and `ARGS=folds` the write and lookup-fold parts).
analytics-bench:
	$(CARGO) run --release -p fennec-core --example analytics -- $(ARGS)

## `@ttl`: reads of a million rows half past their time against the same
## rows with no expiry and with the expiry written out by hand, then a
## sweep of 100 000 expired rows out of a file, the write lock held a batch;
## the sweep through a @hash field of five values over 10 000 000 rows, and a
## lone put and del beside such a field.
ttl-bench:
	$(CARGO) build --release -p fennec-core --example expiry
	./target/release/examples/expiry reads 1000000
	./target/release/examples/expiry sweep 100000 1000
	./target/release/examples/expiry hash 10000000 20000 1000
	./target/release/examples/expiry writes 1000000

## Indexes as they grow, a put at a time, each timed -- p50, p99, p99.99,
## the longest and every one past a bound, where a table that outgrew itself
## moved every key (crates/fennec-core/examples/growth.rs): a @unique field's
## 4 000 000 entries, then the index built after an open, a read by it and a
## lookup in it; a @text field taking 4 new terms a row to 4 million terms,
## then its build and `match`; and vectors under @hnsw, 1.1 million of 128
## dimensions and 300 000 of 768, then the first put after an open and
## `near` (GROWTH=unique, text or vector for one; the vectors take about ten
## minutes, and 600 000 of 768 outgrew an 8 GB machine's memory).
## GROWTH_UNIQUE, GROWTH_TEXT, GROWTH_VECTORS and GROWTH_VECTORS_768 shrink
## each.
GROWTH ?= unique text vector
GROWTH_UNIQUE ?= 4000000
GROWTH_TEXT ?= 1000000
GROWTH_VECTORS ?= 1100000
GROWTH_VECTORS_768 ?= 300000
growth-bench:
	$(CARGO) build --release -p fennec-core --example growth
	$(if $(filter unique,$(GROWTH)),./target/release/examples/growth unique $(GROWTH_UNIQUE))
	$(if $(filter text,$(GROWTH)),./target/release/examples/growth text $(GROWTH_TEXT) 4)
	$(if $(filter vector,$(GROWTH)),./target/release/examples/growth vector 128 $(GROWTH_VECTORS))
	$(if $(filter vector,$(GROWTH)),./target/release/examples/growth vector 768 $(GROWTH_VECTORS_768))

## What opening a file costs, read into memory or mapped: a 1 GB file of
## 2.3 million rows, written once, then opened each way in a process of its
## own. OPEN_ROWS=23000000 makes it 10 GB.
OPEN_ROWS ?= 2300000
OPEN_FILE ?= target/open-$(OPEN_ROWS).fennec
open-bench:
	$(CARGO) build --release -p fennec-core --example open
	test -f $(OPEN_FILE) || ./target/release/examples/open write $(OPEN_FILE) $(OPEN_ROWS) 400 hs
	./target/release/examples/open open $(OPEN_FILE) read
	./target/release/examples/open open $(OPEN_FILE) mapped

## What opening a checkpointed file costs, and the first read after it, each
## the median of many opens in one process: 1 000 and 100 000 rows of 128
## dimensions with their graph, and a million rows with none. The files are
## written once by the build that runs it.
opens-bench:
	$(CARGO) build --release -p fennec-core --example opens
	test -f target/opens-1k.fennec || ./target/release/examples/opens write target/opens-1k.fennec 1000 128
	test -f target/opens-100k.fennec || ./target/release/examples/opens write target/opens-100k.fennec 100000 128
	test -f target/opens-1m.fennec || ./target/release/examples/opens write target/opens-1m.fennec 1000000 0
	./target/release/examples/opens open target/opens-1k.fennec 200
	./target/release/examples/opens open target/opens-100k.fennec 40
	./target/release/examples/opens open target/opens-1m.fennec 20

## What a crash costs the next open: 100 000 x 768 written and never
## checkpointed, so every vector is in the tail, then opened as a server did
## (linked first) and does (linked beside the queries), alone and with two
## clients sending a near every 20 ms. Then written as a server keeps its
## graphs in the file, and crashed a row before the next one was due: the
## most a crash can leave to link. Each open is a process of its own.
REOPEN_ROWS ?= 100000
REOPEN_FILE ?= target/reopen-$(REOPEN_ROWS).fennec
REOPEN_KEPT ?= target/reopen-$(REOPEN_ROWS)-kept.fennec
reopen-bench:
	$(CARGO) build --release -p fennec-core --example reopen
	test -f $(REOPEN_FILE) || ./target/release/examples/reopen write $(REOPEN_FILE) $(REOPEN_ROWS) 768
	./target/release/examples/reopen open $(REOPEN_FILE) linked
	./target/release/examples/reopen open $(REOPEN_FILE) deferred
	./target/release/examples/reopen open $(REOPEN_FILE) deferred 2 20
	test -f $(REOPEN_KEPT) || ./target/release/examples/reopen write $(REOPEN_KEPT) $(REOPEN_ROWS) 768 worst
	./target/release/examples/reopen open $(REOPEN_KEPT) deferred

## Quantized vector indexes against full vectors: the arena, the heap,
## recall@10, latency and the documents' vectors read at beams of 100, 200
## and 400, and over a filtered set of 3 000 rows. QUANT_ROWS=1000000 is the
## million the docs quote; each mode runs in a process of its own.
## QUANT_DIM another dimension than 768.
QUANT_ROWS ?= 100000
QUANT_DIM ?= 768
quant-bench:
	$(CARGO) build --release -p fennec-core --example quant
	for m in none int8 bit; do ./target/release/examples/quant $(QUANT_ROWS) $(QUANT_DIM) $$m --rank 32 --filter 3000; done

## fennec-server over HTTP against PostgreSQL + pgvector over its own wire, at
## scale (make pgvector-up first): the load and the index, memory, disk,
## recall@10 and latency at beams of 40, 100 and 200, and eight clients'
## throughput. SCALE_ROWS x SCALE_DIM, a million 128-dim vectors unless
## given; SCALE_ARGS=--after builds fennec-server's index once the rows are
## in, SCALE_ARGS="--only fennec" (or pg) runs one side, for running them in
## turns after idle minutes. RECORD=<run id>: the figures to
## results/vector.tsv.
SCALE_ROWS ?= 1000000
SCALE_DIM ?= 128
scale-bench:
	$(CARGO) build --release -p fennec-server -p fennec-bench --bin fennec-server --bin scale
	$(BENCH_PG) $(RECORDED)./target/release/scale $(SCALE_ROWS) $(SCALE_DIM) $(SCALE_ARGS)

## YCSB's core workloads A-F (crates/fennec-bench/src/bin/ycsb.rs): fennecdb in
## process against SQLite, fennec-server over HTTP against PostgreSQL 17,
## MongoDB 8 and Redis 7, each in a container the bench starts and removes in
## its turn. 1 000 000 records, 1/4/16 threads, durable and buffered (and
## Redis's snapshots alone, `snapshot`), 30 s a cell after a 5 s warm-up,
## each cell after the CPU has cooled; a line a cell into ycsb.tsv,
## `./target/release/ycsb report ycsb.tsv` the medians. Narrow it with
## YCSB_ARGS, e.g. "--records 100000 --systems fennec,sqlite --workloads AC
## --threads 1,16 --runs 3". --systems server-docker runs the server in a
## container too, from `docker build -t fennecdb-ycsb .`.
## crates/fennec-bench/ycsb/run-redis.sh is the Redis comparison's run;
## run-larger-than-memory.sh and run-soak.sh beside it run `ycsb` and the
## server in containers under a memory limit (docs/design/benchmarks.md).
## Lines into crates/fennec-bench/results/ (`--out`, each of those
## scripts) name the machine FENNEC_BENCH_MACHINE=<the hardware's label,
## as m1-air>, which each asks for before it starts.
ycsb:
	$(CARGO) build --release -p fennec-server -p fennec-bench --bin fennec-server --bin ycsb
	./target/release/ycsb $(YCSB_ARGS)

## What a connection and an open tenant cost fennec-server, everything in
## Docker, its clients in a container of their own on a network of their
## own: the server's memory (its resident set, anonymous and file-backed
## apart, and its cgroup's charge, kernel and sockets apart), threads,
## descriptors and a request's p99 at 100, 1 000 and 10 000 connections,
## idle and at a request a second each; RSS with 1 000, 5 000 and 10 000
## open tenants on a --dir node, empty and under @hash, @sorted, @text and
## @hnsw, what --max-memory holds a node to and what closing tenants gives
## back; a 1 000 000-row sync seed's peak. Three runs into
## results/capacity.tsv under FENNEC_BENCH_MACHINE=<the hardware's label,
## as m1-air>, which it asks for first: 69 minutes on a quiet M1 Air
## (8 GiB, Docker Desktop's VM), after `make capacity-bench PREFLIGHT=1` where the network may
## be used
## (crates/fennec-bench/ycsb/run-capacity.sh,
## docs/design/benchmarks.md#capacity). CONNS, TENANTS, KINDS, SEED_ROWS,
## PARTS and RUNS narrow it; `./target/release/capacity report
## crates/fennec-bench/results/capacity.tsv` the medians and the slopes
.PHONY: capacity-bench
capacity-bench:
	sh crates/fennec-bench/ycsb/run-capacity.sh $(if $(PREFLIGHT),--preflight)

## Memory footprint (for calibrating --max-memory); MEMORY_ROWS and
## MEMORY_DIM shrink it.
MEMORY_ROWS ?= 100000
MEMORY_DIM ?= 128
memory:
	$(CARGO) run --release -p fennec-core --example memory -- $(MEMORY_ROWS) $(MEMORY_DIM)

## ef / recall trade-off; SWEEP_ROWS and SWEEP_DIM shrink it.
SWEEP_ROWS ?= 50000
SWEEP_DIM ?= 128
sweep:
	$(CARGO) run --release -p fennec-core --example sweep -- $(SWEEP_ROWS) $(SWEEP_DIM)

## Every target behind a figure the site publishes (benchmarks.html#reproduce
## and open-bench) run at a size of seconds, as .github/workflows/bench-smoke.yml
## runs it: each exits 0, writes its results lines in the schema into
## SMOKE_DIR (never the committed results), and ycsb's --verify finds no
## mismatch; no time is held (tools/bench_smoke.py). SMOKE=in-process, server,
## ycsb or wasm for one group, or targets by name; server and ycsb need Docker.
## MAKE_COMMAND, not MAKE: a recipe naming $(MAKE) runs under `make -n` too.
SMOKE_DIR ?= target/bench-smoke
.PHONY: bench-smoke
bench-smoke:
	python3 tools/bench_smoke.py --make '$(MAKE_COMMAND)' --out '$(SMOKE_DIR)' $(SMOKE)

## The website and the documentation. Plain static files, stdlib-only
## generator; the live console on the home page needs `make wasm` first.
site: wasm wasm-lite wasm-min
	python3 site/build.py

## Same, on http://localhost:8788
site-serve: wasm wasm-lite wasm-min
	python3 site/build.py --serve --port $(SITE_PORT)

## The ways to install a release that are not a registry: site/install.sh
## against a release of its own served from localhost (its checksum, its
## refusals, a copy cut short, and on a Mac the app's DMG through --app), and
## the Homebrew formula held to its script.
## CI's `packaging` job also makes the .deb and .rpm of the latest release
## and installs them in Debian and Fedora containers (tools/linux-packages-
## check.sh, which needs Docker).
packaging-test:
	sh site/test_install.sh
	python3 tools/test_homebrew_formula.py
	python3 tools/homebrew-formula.py --check packaging/homebrew/Formula/fennecdb.rb

## The upgrade's order for named statements (RELEASING.md): a replica and an
## archiver built before record kind 13 meet a primary's first `create
## statement` and stop in words, never misreading it; the old `fennec
## verify` and `fennec restore` refuse what the old archiver kept, the old
## server the file this tree's restore wrote; an old router refuses a
## schema declaring a statement (400); a move onto an old node fails and
## leaves the tenant on its source; and an old node, naming no file's
## identity, answers a reclaim 404 and keeps the file, which this tree's
## router reports; and an old router creates, replicates, moves and deletes
## a tenant on this tree's nodes (tools/upgrade-order.sh). Then a binding,
## kind 13's op 3, defined by this tree's primary over /query: a replica,
## an archiver, `fennec restore`, the server and a move's node built before
## the op stop at it in words, the tenant left on its source; and the
## server, a replica and `fennec types` refuse fennec-core's
## tests/statements.fennec. Then a schedule and its mark, ops 4 and 5, in
## that fixture: the server, a replica, an archiver and `fennec types` built
## before them refuse it in words, and this tree's server opens it; and one
## defined by this tree's primary over /query: a replica, an archiver,
## `fennec restore` and the server built before the ops stop at it in words.
## Then a webhook consumer, op 6, and an event it took, in that fixture: the
## server, a replica, an archiver and `fennec types` built before it refuse
## it in words, and this tree's server opens it. Then record checksums: a
## replica, an archiver, `fennec verify`, the server and `fennec types`
## built before them stop in words at this tree's first record, and this
## tree's replica follows a primary from before and its server opens that
## primary's file; the cases above run CK_BASE's binaries in this tree's
## place, a binary from before stopping at the checksum first. Then a sealed
## frame bound to its file: CK_BASE's `fennec restore` and `verify` refuse a
## backup and an archive this tree sealed, which this tree's read.
## Builds BASE -- 12d6f8db^, the last main before the kind, unless given --
## OP3_BASE -- b73ce4ca, the last before op 3 -- OP4_BASE -- cd907d6c, the
## last before op 4 -- OP6_BASE -- 6fb28002, the last before op 6 -- and
## CK_BASE -- f29a44a7, the last before checksums -- in scratch worktrees:
## minutes. Not in CI: compat-check drives each line against the last
## release, which reads every kind, op and the checksums, and follows an
## https:// primary; this keeps what only a reader from before 0.2.0 shows.
upgrade-check:
	$(CARGO) build -p fennec-server -p fennec-cli -p fennec-shard
	CARGO=$(CARGO) bash tools/upgrade-order.sh $(CURDIR)/target/debug $(or $(BASE),12d6f8db^)

## Two releases' processes beside each other: this tree's fennec-server,
## fennec and fennec-shard against a published release's, OLD (a tag;
## `latest`, the default, is the published release highest in version order
## up to this tree's, asked of GitHub with gh; OLD=v0.2.0 the one whose
## files and copies every 1.x reads: compat.yml runs both), through
## tools/compat-matrix.sh: replication both ways, archives and backups plain
## and sealed, the values 0.2.0 wrote that this tree does not read whole, a
## router over nodes of the other release, a rolling upgrade of a router
## and a node pair under durable writes, each write classed and read back,
## a dropped field across a compact both ways round, and every line of
## RELEASING.md's upgrade list: the old archiver, `fennec` and server
## reading what a new primary wrote, the old replica of an https:// primary,
## a file's and a node's, the old node pair's standby and tenant replica of
## a new primary node, a tenant's schema of the newest statements read by
## the old router, moved onto an old node and placed on one, its schedule
## run there, the router's hook secrets copied onto old nodes, the hook
## answered there, a sealed file of this tree refused in words with every
## file as it was, the old `fennec backup` into one named by this tree, and
## `<file>.times` left as it was -- of 0.2.0; of a release from 1.0.0-rc.1
## on, that each of its exceptions is gone
## (docs/design/compatibility.md#the-compatibility-matrix). The harness's
## own tests run first. The release's fennec-server and fennec come from its
## tarball, checked against its SHA256SUMS by site/install.sh
## (OLD_ASSETS_DIR, a directory holding the two files, in place of `gh
## release download`); its fennec-shard, which no release ships, is built
## from the tag's sources into target/compat-shard (SHARD_TARGET_DIR), kept
## (tools/release-bins.sh). compat.yml runs it weekly, on release tags and
## by dispatch: minutes. Needs curl, jq, openssl and python3, and gh unless
## OLD_ASSETS_DIR holds the release's files and this clone its tag.
compat-check:
	bash tools/compat-matrix.sh --self-test
	bash tools/test_release_bins.sh
	$(CARGO) build -p fennec-server -p fennec-cli -p fennec-shard
	CARGO=$(CARGO) bash tools/release-bins.sh $(or $(OLD),latest) $(CURDIR)/target/compat-old
	bash tools/compat-matrix.sh $(CURDIR)/target/compat-old $(CURDIR)/target/debug

## Publishes to Cloudflare Workers (fennecdb.com). Needs `wrangler login`
## or CLOUDFLARE_API_TOKEN; CI does the same thing on a push to main.
site-deploy: site
	npx wrangler deploy

clean:
	$(CARGO) clean
	rm -f web/fennec.wasm web/fennec-lite.wasm web/fennec-min.wasm integrations/cloudflare/fennec.wasm
	rm -rf web/collate site/dist

## The Rust and JS suites ITER (20) times in `docker run --cpus=3` beside BUSY
## (3) busy loops, GitHub's three-core runner, the way a flake reproduces
## (docs/design/conventions.md#reruns). CRATE=fennec-ql: that crate's tests
## alone; TIMEOUT seconds (43200), CPUS, IMAGE (the pinned rust image) and
## LOGDIR (under /tmp) as tools/stress-test.sh says. Needs Docker.
stress-test:
	ITER="$(ITER)" CRATE="$(CRATE)" TIMEOUT="$(TIMEOUT)" BUSY="$(BUSY)" CPUS="$(CPUS)" IMAGE="$(IMAGE)" LOGDIR="$(LOGDIR)" ./tools/stress-test.sh

## The full-disk tests (crates/fennec-server/tests/small_fs.rs), where the
## kernel itself answers ENOSPC: a server's writes refused once its volume
## fills, every answered one kept, and its compact on its own refused before
## it writes. In a Linux container of the pinned rust image on a 256 MiB
## tmpfs FENNEC_SMALL_FS names, the sources read-only, the cargo home and
## target directory in the Docker volume fennec-enospc-<arch>, kept for the
## next run. CI's Linux test job runs them on a tmpfs of its own. Needs
## Docker
ENOSPC_IMAGE = rust:1.100.0-bookworm@sha256:ade39a710ef85f3506cffcfec3e8a24ba090badef1dff2fb798f71d878833fea
enospc-test:
	docker run --rm --init --tmpfs /small:size=256m \
	  -v "$(CURDIR)":/src:ro -v fennec-enospc-$$(uname -m):/cache -w /src \
	  -e CARGO_HOME=/cache/cargo -e CARGO_TARGET_DIR=/cache/target -e CARGO_TERM_COLOR=never \
	  -e RUSTUP_TOOLCHAIN=$$(python3 tools/toolchain_check.py --release) -e FENNEC_SMALL_FS=/small \
	  $(ENOSPC_IMAGE) cargo test --locked -p fennec-server --test all small_fs:: -- --test-threads 1
