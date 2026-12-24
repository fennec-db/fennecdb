# Examples

One app, **Notes**, in every language fennecdb speaks, so they can be read
side by side. Each folder is a small working app with a README: what it
shows, what it needs, the commands to run it, and the ten lines that matter.

Every example has the same collection,

```
create collection notes (
  title text,
  body  text @text,
  tags  [text],
  done  bool @hash,
  at    timestamp @sorted,
  embed vector<64> @hnsw(cosine)
)
```

declared in code: `fennecTable` from `@fennecdb/web/schema` in TypeScript, a
`schema.fennecql` handed to the SDK's `schema(...)` everywhere else. Each
creates notes, searches them with `match`, filters them by tag or by
`done`, orders them by date, and ranks them by `near` and `fuse` over the
same four seeded notes. Where the platform has one, a live query redraws
the list after every change; a local engine keeps its notes across
restarts.

| Example | Language | Kind | What it shows | Run |
| --- | --- | --- | --- | --- |
| [`web-local`](web-local) | TypeScript, Vite | local | the engine in the page, kept in IndexedDB; a live list and a search box | `npm install && npm run dev` |
| [`react`](react) | React, TypeScript | local, or synced | `useLiveQuery`; one line in `src/db.ts` switches the page's database for a replica `sync()`ed with a server | `npm install && npm run dev` |
| [`node-server`](node-server) | Node, TypeScript | server | `@fennecdb/web/client`: the builder over HTTP and live queries on the server, no WebAssembly | `npm install && npm start` |
| [`python`](python) | Python | server | the `fennecdb` client and its builder; the change stream as `watch`; a LangChain store | `python notes.py` |
| [`go`](go) | Go | server | the Go SDK, rows into structs, a subscription | `go mod tidy && go run .` |
| [`dotnet`](dotnet) | C#, .NET 8 | server | `FennecDb`, rows into records, `SubscribeAsync` | `dotnet run` |
| [`rust`](rust) | Rust | local | `fennec-core` embedded in a CLI, FennecQL with parameters | `cargo run` |
| [`swift`](swift) | Swift, SwiftUI | local | a macOS app (the same views on iOS) over a file in Application Support, `LiveQuery`; a CLI | `swift run NotesApp` |
| [`kotlin-android`](kotlin-android) | Kotlin, Compose | local | an Android app over a file in `filesDir`, a live `Flow`; a JVM CLI | `gradle :app:installDebug` |
| [`flutter`](flutter) | Dart, Flutter | local | a Flutter app over a file in Application Support, `StreamBuilder` over a live query | `flutter run` |
| [`shop`](shop) | Next.js, TypeScript | server | not the Notes app: a desert-gear shop of 10 000 products -- category pages with facets, search with highlights, carts under scoped tokens, a checkout that cannot oversell -- with its tests, Lighthouse scores and load test | `npm install && npm run db`, then `npm run seed && npm run build && npm start` |
| [`mcp-agent`](mcp-agent) | Node, the Anthropic SDK | MCP | not the Notes app: Claude with fennecdb's MCP tools over `fennec mcp`, recalling across runs what it was told | `npm install && node agent.mjs "..."` |
| [`ledger`](ledger) | Node, TypeScript | server | not the Notes app: a double-entry payments ledger on a tenant node -- transfers, refunds and holds as guarded `/batch` blocks with idempotency keys, an append-only journal, reconciliation, the journal streamed to a sink, scoped and tenant-bound tokens -- held by 16 clients' 20 000 operations, a `kill -9` under load and its security tests, an operator console | `npm install && npm run db`, then `npm run setup && npm start` |
| [`saas`](saas) | Node, TypeScript | server | not the Notes app: Trellis, a team workspace -- sign-up, sessions and single sign-on owned by the app, a tenant per organisation behind `fennec-shard` on three nodes with replicas, roles and teams as per-operation and field grants and list claims, live boards and search under each person's token -- held by its token attacks, a role matrix against the router, a tenant moved and a node killed under load, and measured | `npm install && npm run dev` |
| [`wickfen`](wickfen) | Node, TypeScript, the browser | server, and a replica | not the Notes app: Wickfen, a game of lanterns in a night fen for two or four people at once, with no game server -- its rules are statements bound to writes (`kindle` judges an order in its own block, `ring` resolves a round in the bell's), the round's bell a held `call` the server's clock wakes, two bellhouses ringing each bell once, orders hidden by policy on live streams until the bell reveals them (a rule reading another collection), a tenant per match made by a held quorum claim behind `fennec-shard`, and each page a `sync()` replica whose order is an optimistic `insertNew` put back with the rule's reason; spectators in a second region reading a match's read replica placed when the first arrives, each match settled once into a month's season under an idempotency key and the result screen reading the season after that write (`Fennec-After`), *Live now* one `partial` query across every match tenant, and a match's tenant deleted an hour after -- held by its rules against a model over 300 games, the bell, replicas in Node, a role matrix, matchmaking, spectators abroad, a load test behind a proxy losing 5% of answers, a node killed under live matches and the page in Chrome (an order given offline kept in IndexedDB across a reload and sent once, two tabs on one leader, the store deleted after a match); its measurements one `npm run bench`, the page's connection budget over HTTP/1.1 and HTTP/2 among them, the gaps it found listed | `npm install && npm run dev` |
| [`analytics`](analytics) | Node, TypeScript | server | not the Notes app: Kestrel, product analytics on a tenant node -- a 572-byte tracker, beacons written once with idempotency keys into an append-only `@ttl` collection, rollups kept exactly once from `/_changes`, a dashboard of SVG charts reading raw events for a day and rollups past it (`bucket`, `count(distinct)`, disjunctive facets, a funnel, retention, a poll-based live "now"), tenant-bound tokens, and a market data view (bars and VWAP by `first`/`last` and `bucket`) -- with its correctness, security and Lighthouse tests and measurements at 10 million events | `npm install && npm run db`, then `npm run setup && npm run build && npm start` |
| [`dispatch`](dispatch) | Next.js, TypeScript | server | not the Notes app: Plover, courier dispatch -- a delivery company a tenant behind `fennec-shard` with its plan's quota, orders as jobs claimed by the nearest courier under a lease (or held at the server with `Fennec-Wait` until one comes), couriers on a live map of a generated city (`geo`, `near`, `@ttl`), `nocase` emails, `@unique(company, code)`, `@sorted(courier, delivered_at desc)`, couriers and customers under scoped tokens, Insights and a Grafana dashboard -- held by 50 couriers claiming at once, a courier killed under its lease, two companies' quotas side by side and its security tests; the gaps it found listed | `npm install && npm run cluster`, then `npm run setup && npm run simulate` and `npm run dev` |
| [`collab`](collab) | Node, TypeScript | server | not the Notes app: Rookery, a live workshop wall -- a room a tenant behind `fennec-shard`, its board a browser replica with keyed, optimistic, offline writes (`sync`, `persist`, `insertNew`), cards face down to everyone but their author by a field read grant until one named statement reveals them, dots spent by a statement bound to the write or the write refused, undo as compare-and-set (`require n` for a group), a refused card edit merged word by word from a pending store that outlives a reload, `inc()` +1s merged from every replica, live cursors, `If-Match` settings -- held by its board tests (eight-way edits, sixteen dots on five, offline queues, lost answers, a reveal at its change), a security matrix of 39 operations by six identities, operations tests (a room moved and a node killed under eight replicas, writes resent past the keys' TTL, the streams quota), real Chrome where `CHROME_PATH` names it (drags drawn live, offline drops, a reload mid-queue and one from the service worker, one stream for three tabs, the six-connection budget, a closed tab's refusal) and a load test of twenty people offline in turns; `npm run bench` for the measurements; the gaps it found listed | `npm install && npm run dev` |
| [`recipes`](recipes) | Node, shell | server | not the Notes app: what a backend platform bundles, done with `fennec-server` and a standard service -- [auth](https://fennecdb.com/docs/auth) (a stand-in identity provider, a JWKS kept fresh, the flags that hold a token to its application, a policy, a tenant claim), [files](https://fennecdb.com/docs/files) (presigned S3 or R2 links after a scoped read, the object deleted with its row) and [functions](https://fennecdb.com/docs/functions) (a Worker, a job queue, a signed webhook) -- each script a run the docs paste, held to them by `make recipes-test` | `npm install` (the node demos), then `sh auth.sh`, `node files-demo.mjs` (Docker), `node functions-demo.mjs` |
| [`integrations/cloudflare/example`](../integrations/cloudflare/example) | JavaScript | Durable Object | a database kept in a Durable Object's storage (`@fennecdb/cloudflare`); not the Notes app | `npx wrangler dev` |

*Server* means the example talks to a `fennec-server` over HTTP; start one
first:

```sh
fennec-server --file notes.fennec --http 127.0.0.1:8080 --http-token secret
```

A release binary is on the [releases page](https://github.com/fennec-db/fennecdb/releases),
or `cargo build --release -p fennec-server` builds one here. Every example
reads `FENNEC_URL` and `FENNEC_TOKEN`; `secret` is a development default,
never one to deploy.

## The toy embedding

`near` and `fuse` need vectors, and a real model is a download no example
should start with. So each example computes a **toy embedding**: character
trigrams (of the UTF-8 bytes) hashed with FNV-1a into 64 dimensions,
normalised. It matches spelling, not meaning -- "istanbul trip" finds the
note about flights to Istanbul because they share letters -- and every
example computes the same vectors to the bit (each smoke test checks
`embed("hello")`). A real app puts a model where `embed` is: transformers.js
in a page, an embeddings API on a server, Core ML or ONNX on a device -- and
declares `vector<N>` with that model's `N`.

## Versions, and this repository's build

Each Notes example depends on the published packages at the release's
version (`make version` moves them with every other package), so at a
version npm does not have yet it installs once that is published. The larger
apps, their lock files committed, name a published one, moved by hand: none
of npm's is older than 0.2.0, the first under this name. CI runs every one on
what this checkout builds instead, each its own way: npm packs of `web/`
and `integrations/react`, `PYTHONPATH`, a Go `replace`, a .NET project
reference (`-p:FennecLocal`), Cargo paths, SwiftPM's local package
(`FENNEC_LOCAL=1`), a Gradle composite build (`FENNEC_LOCAL=1`) and pub's
overrides.

```sh
make examples-test                        # every example whose toolchain is here
examples/run-tests.sh python go rust      # some of them
SHOP_LIGHTHOUSE=1 examples/run-tests.sh shop   # the shop, its Lighthouse budgets too
```

Each runs its `smoke`: create, search, filter, a live update where the
platform has one, a reopen where the engine is local. Every server a run
starts listens on a port the system picks and is found by the line it
logs (`listening on: http://<address>`), so two runs, or a run beside
another suite or a server on the usual ports, never meet on one. The SwiftUI and
Compose apps and the Flutter app are built in CI (on macOS, and on Ubuntu
with the Android SDK); their headless parts run there and here.
