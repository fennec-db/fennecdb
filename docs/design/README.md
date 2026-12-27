# Design notes

The long form of the invariants in [CLAUDE.md](../../CLAUDE.md) and the area files its [index](../../CLAUDE.md#area-invariants) lists, each beside the code its rules bind: what each measured, the alternatives it rejected and how it came to be. Those files keep each invariant's rule in a few sentences and link to its section here, and the paragraphs under the headings in these files were moved word for word from the root CLAUDE.md, when it held every rule, but for two facts the review of the move corrected: the collate generator's path in [text.md](text.md#collations) and `fennec-abi` beside `fennec-ql` in [browser-module.md](browser-module.md#index-features). An invariant added or changed is written in both, in the same pull request.

The invariants were written as one sequence, and "above" and "below" in them refer to that sequence, not to the file a paragraph is in now: [the original order](#the-original-order) lists it, each with the file that holds it. The files below are in the order of the first invariant each holds.

## Files

- [crates.md](crates.md) -- zero dependencies, limits that error rather than truncate -- how deep a value read off the bytes nests, a SQLite file's lengths -- the build profiles, where the binaries' bytes went since v0.1.12, what each shipped artifact is stripped by and its symbols, the release's Linux and Mac binaries and archives and its Windows zips rebuilt as the same bytes, on two runners at every release, and the pinned toolchain
- [storage.md](storage.md) -- the mapped file, the handover of writes to it, a block's spills, compaction, the file format and the bytes a row a fixed corpus is pinned to
- [engine.md](engine.md) -- the single writer, a block's documents built beside the readers, long reads pinned, a block as one record, and the model every write and index is held to
- [durability.md](durability.md) -- a storage error stopping writes, buffered writes written behind the lock, the sync log, a node's tenants each synced on a thread of its own, the power cuts that hold it on Linux -- `--sync always`, `--sync 250`'s window and a node with its standby -- and the one shutdown, and a server whose home is a bucket answering only under its generation's lease
- [replication.md](replication.md) -- replication, a node's tenants archived over one stream, the server's own archive, `/_changes`, `Fennec-After`, sealed archives and `--follow`
- [tenants.md](tenants.md) -- scaling out by tenant, the router's directory, moves, failovers and leases, and replicas tried again
- [regions.md](regions.md) -- regions and zones, a region's own directory, and the global entry
- [read-replicas.md](read-replicas.md) -- a tenant's read replicas in other regions, the reads marked for them, and reading one's own writes across a failover
- [access.md](access.md) -- scoped tokens, field lists, rules reading another collection, the server's own collections, a token bound to its tenant, whom a token is for, a token past its `exp`, empty tokens and short ones
- [quotas.md](quotas.md) -- a tenant's quotas, how the sync meets them, a scoped caller's request rate, and the wait every 503 names
- [http.md](http.md) -- the studio, MCP, open servers, idempotency keys, the audit log, request ids, traces, metrics, statement counts, the parse cache, the escaped characters a JSON text says, what a route takes and refuses, a refusal's words, JSON written from stored rows, row tags and conditional writes, compressed answers, seeds in parts, connections no thread is made for, a body's ceiling, chunked bodies, TLS served, slow clients, closed streams and HTTPS dialed, the OpenAPI document and its compatibility
- [hnsw.md](hnsw.md) -- the graph as derived data, its records, its restore and open, its linking, vectors written again, and a worn graph rebuilt
- [benchmarks.md](benchmarks.md) -- what `make scale-bench` and `make ycsb` measure and how, the night a release candidate is measured beside the release before it and the bar it is held to, the smoke run that keeps every target behind a figure running, how two builds' instruction counts are read on macOS, the gate every pull request's instructions and heap bytes are held to, its workloads and the claims they stand for, how the binaries a release ships are measured and held to their budgets, and the one table a pull request's bytes are read in
- [writes.md](writes.md) -- `insert` and `put`, arithmetic in `set`, `require`, upserts, picked writes, an `order` by expression and `returning`
- [fennecql.md](fennecql.md) -- SQL's spellings, its joins, subqueries and schema, parameters for counts, inner `get`s, `alter`, json paths, the shell's reading and declared schemas
- [waits.md](waits.md) -- `Fennec-Wait`, the writes that wake held ones, the bids that settle a row, and the leader's looks
- [indexes.md](indexes.md) -- `@unique`, two indexes on a field, hash buckets and tables, `@ttl`, what reaches an index, bound filters, `@sorted`, composite indexes, lazy builds, `--warm` and `@geo`
- [browser-module.md](browser-module.md) -- threads and features, what is core, and the bytes the module holds
- [vector-search.md](vector-search.md) -- the distance kernels, vectors as numbers, quantized codes, filtered `near` and sparse vectors
- [js-client.md](js-client.md) -- the module and the client entry, what a call reads of its options and values, how the page persists a database and chains its sealed chunks, live queries, how a replica writes the server's rows and lands a seed in parts, Durable Objects, their alarms and a whole database behind HTTP in one, and what the HTTP clients send again
- [text.md](text.md) -- collations, `nocase`, `match`, the one logarithm its scores take and `match` as a filter, the text index, `fuzzy` and `prefix`, `rerank`, `fuse`, `highlight()` and facets
- [lookup-and-aggregates.md](lookup-and-aggregates.md) -- `lookup`, `required`, keys of several fields, folded levels, select-list expressions, HyperLogLog and time zones
- [native-and-sync.md](native-and-sync.md) -- `fennec-ffi`, the sans-IO sync core, what a replica makes of a later server's schema and what 1.x owes it, the scenario file both sync runners are held to and a seed's parts kept in the replica's file
- [router.md](router.md) -- the router's CORS, its pooled connections, the cuts a failover makes, the leading router's and its followers', queries across tenants, and what an admin route takes
- [integrations.md](integrations.md) -- `integrations/`, what an SDK does with what it is given and what a later server says, and how its types grow in 1.x, the Grafana data source, the desktop app, the `deploy/` kit and its chaos drill, the install channels (Homebrew, `install.sh`, `.deb` and `.rpm`), the image's user: a server started as root hands its volume over and drops root before it touches a file, the workflows' pinned actions, permissions and secrets, and the Flutter plugin's archive
- [simulation.md](simulation.md) -- the deterministic simulator: a seed one run, held to it by two processes' hashes of every event, action and disk, keyed draws, the plan and its shrinking, a failing seed pinned, the cfg no release is built with, every run healed and settled before its end checks, and the sync subject, its oracle and H1

The conventions hold no invariant of the code, and are listed apart:

- [compatibility.md](compatibility.md) -- what 1.x freezes (the file, FennecQL, the API, `fennec.h`, the JS types, the SDKs, the sync protocol, CLI flags, metrics, release assets), the check that holds each, the upgrade order, the grammar epoch and the support window
- [conventions.md](conventions.md) -- where tests live and which run alone, a test that fails on one run, Chrome's launch, the clock, ports, the docs a change a user meets owes, how a binary reads its arguments and variables, the fuzzing of every parser of untrusted bytes and the arithmetic it is held to, and how a secret is compared and a primitive held to its vectors
- [security.md](security.md) -- the threat model: every trust boundary the area files keep as rules, ordered in one table -- what it protects, who attacks it, the code that enforces it, the test that proves it and what is not defended -- held to the code by `tools/security_md_check.py`; the scope an outside review of the hand-written cryptography, authentication and parsers would take, its open questions, the decision on an outside audit, and what the internal review in its place found and its fixes closed

A proposal holds no invariant until it is built, and is listed apart:

- [named-statements.md](named-statements.md) -- FennecQL defined once in a database and called by name with typed arguments and an authority of its own: its storage, its authority model against `SECURITY DEFINER`'s, its surfaces -- HTTP, the SDKs, MCP's tools, the studio and the shell -- and the slices that built it; and write-bound statements (F2), run in the block of the write that woke them, built in six slices; and scheduled statements (F3), run by the primary that may write the file, once a slot, the run and its slot's mark one block, built in six slices; and webhook consumers (F4), a statement taking another service's signed events at `/_hooks/<name>`, verified before anything is read and taken once by the event's key, its writes and the key one block, built in six slices
- [tenants.md](tenants.md#a-detached-copy-taken-back-by-its-identity) -- a replica's identity kept in the directory, so a copy detached as its node was failed over is taken back or followed over by it, and a region of three nodes failed over twice gives every tenant its copy back with no operator (proposed for 1.0)
- [windows.md](windows.md) -- what Windows still lacks after its single writer (#453), designed in seven decisions and five slices, the first two built: the file mapped in views laid end to end in a placeholder, fennec-core's suite on Windows CI (slice 2), a file a view still maps replaced by std's rename, which no view refuses as the experiment on CI found (slice 1), a rename made durable on NTFS and one another handle refuses tried again (slice 1), every console event the one shutdown, the server's tests on Windows CI, and a release installed by `install.ps1` from a checksummed zip

## The original order

1. [Zero dependencies is a hard rule](crates.md#zero-dependencies)
2. [No buffer pool of its own, and the file is mapped](storage.md#the-mapped-file)
3. [A mapped database hands what it writes over to its file](storage.md#handover)
4. [A block that outgrows 16 MB spills into the file before it lands](storage.md#spills)
5. [Single writer, and readers beside it](engine.md#single-writer)
6. [A block's documents are built beside the readers](engine.md#prepared-blocks)
7. [A long read is pinned, and read with no lock held](engine.md#pinned-reads)
8. [Every write is a block, and a block is one record](engine.md#blocks)
9. [A storage error stops writes](durability.md#storage-errors)
10. [Buffered writes are written behind the lock](durability.md#writes-behind-the-lock)
11. [A durable write syncs a log beside the file, not the file](durability.md#the-sync-log)
12. [Replication ships only what is on disk, numbered by the change counter](replication.md#replication)
13. [A node's tenants are archived over one stream](replication.md#a-nodes-archive)
14. [Scaling out is by tenant, one file each](tenants.md#scaling-out-by-tenant)
15. [A node is in a region and a zone, and a tenant in its node's region](regions.md#regions-and-zones)
16. [A region may keep its own directory, and leases and fails over inside itself](regions.md#region-directories)
17. [One URL reaches every region: a Worker learns each tenant's home from the routers](regions.md#the-global-entry)
18. [A tenant may keep read replicas in other regions, which a router near them answers the reads its clients mark from](read-replicas.md#marked-reads)
19. [A scoped token is held to its rules at every level, twice for writes](access.md#scoped-tokens)
20. [A read rule may name the fields it shows, and a field it withholds is held out of what a statement does, not only of its rows](access.md#field-lists)
21. [A rule may read another collection, answered before each statement](access.md#rules-reading-another-collection)
22. [A token is bound to the tenant it names](access.md#tenant-binding)
23. [An empty token is no token](access.md#empty-tokens)
24. [A tenant is held to its quota by its node, a block as it lands](quotas.md#tenant-quotas)
25. [fennec studio is a page with no authority of its own](http.md#studio)
26. [An agent's MCP tool is a statement, held to the token as `/query` is](http.md#mcp)
27. [A server's `create index` and `compact` run beside the database](storage.md#maintenance-beside-the-database)
28. [A file compacts itself once half of it is dead](storage.md#compaction)
29. [A file is compacted before it outgrows the page cache](storage.md#compaction-and-the-page-cache)
30. [File format](storage.md#file-format)
31. [The HNSW graph is derived data, not a cache](hnsw.md#the-graph-is-derived)
32. [A restore gives back the arena it had, to the bit](hnsw.md#restored-arena)
33. [A graph record is laid out flat](hnsw.md#flat-graph-records)
34. [A batch links in parallel, into the graph it would link in turn](hnsw.md#parallel-linking)
35. [The upper layers are walked with a beam](hnsw.md#upper-layer-beam)
36. [`make scale-bench` holds fennec-server to pgvector, each over its own protocol](benchmarks.md#scale-bench)
37. [`make ycsb` is fennecdb as a general database](benchmarks.md#ycsb)
38. [A block's `put`s link their vectors together](hnsw.md#block-linking)
39. [A server answers before its graph is linked](hnsw.md#deferred-linking)
40. [A server keeps its graphs in its file](hnsw.md#graphs-in-the-tail)
41. [`/_changes` reads the writes on disk, documents and all](replication.md#change-data-capture)
42. [An `Idempotency-Key` makes a write once](http.md#idempotency-keys)
43. [A read can wait for a write on a replica](replication.md#fennec-after)
44. [`insert` never writes over; `put` does](writes.md#insert-and-put)
45. [SQL's spellings are FennecQL, read by the one parser into the same statements](fennecql.md#sql-spellings)
46. [A `set` reads the row it writes, and every write says what it did](writes.md#arithmetic-in-set)
47. [`require <n>` makes a write's count a condition](writes.md#require)
48. [`limit`, `offset` and `top` take a parameter, read where the plan reads them](fennecql.md#count-parameters)
49. [`put ... if absent else set {..}` is an upsert; `put <c> $n` takes its documents from a parameter](writes.md#upserts)
50. [A `set` or a `del` picks its rows with `order` and `limit`, and `returning` answers them](writes.md#picked-writes)
51. [A key of `order` may be an expression](writes.md#order-by-expression)
52. [A `put` answers the rows it wrote with `returning`](writes.md#put-returning)
53. [`Fennec-Wait` holds a `set` or a `del` that writes nothing until it can](waits.md#fennec-wait)
54. [A write wakes the held writes that read what it wrote, and a row several groups would take goes to the one ranking it first](waits.md#waking-held-writes)
55. [One held request looks for every group, and a group that found nothing looks among the rows written since](waits.md#the-leaders-looks)
56. [`@unique` is a `@hash` that asks its bucket before a write](indexes.md#unique)
57. [A `@hash` bucket holds its ids ascending, in runs](indexes.md#hash-buckets)
58. [A hash index's table grows a 256th at a time, and a text index's terms too](indexes.md#sharded-tables)
59. [`in (get ...)` is answered before the query, as the list it is](fennecql.md#inner-gets)
60. [`@ttl` is an ordered index whose rows expire, and every read leaves them out at once](indexes.md#ttl)
61. [`alter collection` rewrites no document; positions are not places](fennecql.md#alter-collection)
62. [A `json` field holds any value, and a path is a name](fennecql.md#json-fields-and-paths)
63. [A vector written again is one node](hnsw.md#aliases)
64. [Natively the table that finds a copy grows from its own slots](hnsw.md#the-copies-table)
65. [A graph record carries the halves the copies table is made from](hnsw.md#halves)
66. [The browser module hashes as a native build does, and takes the halves](hnsw.md#halves-in-the-browser)
67. [An archive and a backup can be sealed](replication.md#sealed-archives)
68. [Refusals and schema changes are logged; a refusal waits](http.md#audit)
69. [Every request has an id, in its answer and in every line it wrote](http.md#request-ids)
70. [A request is a trace, sent over OTLP](http.md#traces)
71. [Limits error, they do not truncate](crates.md#limits)
72. [Threads are `cfg`'d out of WASM](browser-module.md#no-threads-in-wasm)
73. [The wasm32 build has SIMD, and its kernels match the scalar ones bit for bit](vector-search.md#simd)
74. [aarch64's strips are written out as well, to the same bits](vector-search.md#neon)
75. [The indexes are features, and a build without one opens a file that declares it](browser-module.md#index-features)
76. [The rest of the language is features too, and the smallest module is 149 KB brotli](browser-module.md#language-features)
77. [What is core, and why one module ships](browser-module.md#what-is-core)
78. [One module and a client entry, by where the queries run, and a test build](js-client.md#the-module-and-the-client)
79. [The browser module holds one copy of a generic where it can](browser-module.md#one-copy-of-a-generic)
80. [The core lost what it held twice or for one use](browser-module.md#size-cuts)
81. [A vector goes out as its `f32`s](vector-search.md#vectors-out)
82. [A number is read four ways, each exact, or refused past an `f64`'s range](vector-search.md#numbers-in)
83. [A vector parameter goes into the module as `f32`s](vector-search.md#vector-parameters)
84. [A quantized index holds codes, and `near` orders by the documents' vectors](vector-search.md#quantized-indexes)
85. [A bit code is a residual's signs, from a centre the index learned](vector-search.md#bit-codes)
86. [Filtered `near` needs its fallback](vector-search.md#filtered-near)
87. [Only an `and` chain reaches an index](indexes.md#index-reach)
88. [A filter is bound to its collection once a query](indexes.md#bound-filters)
89. [`@sorted` must give the scan's answer, row for row](indexes.md#sorted)
90. [An index over several fields is its parts' bytes laid end to end](indexes.md#composite-indexes)
91. [`collate und` and `collate tr` are ICU's orders, a query's or a field's](text.md#collations)
92. [`nocase` is a text compared by its case fold wherever it is compared](text.md#nocase)
93. [`lookup` chains, and the chain is still positional](lookup-and-aggregates.md#lookup-chains)
94. [`lookup` is one bucket probe per parent, not a join](lookup-and-aggregates.md#lookup)
95. [`required` is the other half, and it is a pass](lookup-and-aggregates.md#required)
96. [A `lookup` over a key of several fields is a run of an index over several fields](lookup-and-aggregates.md#lookup-over-several-fields)
97. [A `lookup` level may fold its children, and a `lookup` hangs off groups](lookup-and-aggregates.md#folded-levels)
98. [`match` prunes with MaxScore](text.md#maxscore)
99. [`@text` is word-boundary matching unless told otherwise](text.md#tokenizer)
100. [The text index is derived data as well, but it is not persisted](text.md#text-index-is-derived)
101. [A text index's word is 9 bytes of a table, 16 of a term, and its bytes](text.md#term-table)
102. [`match ... fuzzy` and `prefix` walk a sorted copy of the index's words](text.md#fuzzy-and-prefix)
103. [An open builds no hash, text, ordered or sparse index](indexes.md#lazy-indexes)
104. [An open of a file with a graph copies its vectors, and that is most of it](hnsw.md#opening-a-graph)
105. [A server warms what an open left for the first read](indexes.md#warm)
106. [`rerank` deliberately uses no index](text.md#rerank)
107. [`fuse` adds ranks, not scores](text.md#fuse)
108. [`highlight()` reads the text again; `facet` counts beside the rows](text.md#highlight-and-facet)
109. [A disjunctive facet's filter is split where the filter is written](text.md#disjunctive-facets)
110. [An item of a select list is an expression, and an aggregate folds one](lookup-and-aggregates.md#select-expressions)
111. [`approx_count_distinct` is HyperLogLog, and `having` keeps groups](lookup-and-aggregates.md#hyperloglog-and-having)
112. [`bucket(at, 1d, 'Europe/Berlin')` reads a zone's clock](lookup-and-aggregates.md#time-zones)
113. [`sparse<N>` is pgvector's `sparsevec`, and `@inverted` answers exactly](vector-search.md#sparse-vectors)
114. [A point is two `f64`s on Redis's sphere, and `@geo` is Morton keys in the ordered index's chunks](indexes.md#geo)
115. [`--follow` confirms nothing that is not on disk](replication.md#follow)
116. [`/_metrics` counts at the edge, a shard per thread](http.md#metrics)
117. [`/_stats/statements` counts by shape, a tenant's apart](http.md#statement-counts)
118. [A statement is parsed once, and an answer goes out in one write](http.md#parse-cache)
119. [The shell runs a statement once nothing after it can go on with it](fennecql.md#the-shell)
120. [A plain `get` is written as JSON from the stored documents](http.md#json-from-stored-rows)
121. [A Durable Object keeps a database as a file would](js-client.md#durable-objects)
122. [An object's alarm keeps its database](js-client.md#alarms)
123. [The browser module grows nothing by doubling past a mebibyte](browser-module.md#chunked-memory)
124. [A live query learns what a write changed from the change ring](js-client.md#live-queries)
125. [An app keeps its database through `fennec-ffi`](native-and-sync.md#the-native-library)
126. [A replica's sync is a state machine; the network is the binding's](native-and-sync.md#sync-core)
127. [The browser's sync and the native core are held to one scenario file](native-and-sync.md#sync-scenarios)
128. [A tenant's quota is a refusal where waiting makes no room, a wait the server names otherwise](quotas.md#quotas-in-the-sync)
129. [Every 503 says when to come back, in its body too](quotas.md#retry-after-in-bodies)
130. [The router tells a page one CORS rule, its own](router.md#cors)
131. [The router looks at a pooled connection before it writes, and sends a request again only where the node cannot have run it or may run it twice](router.md#pooled-connections)
132. [A failover ends what the router has out to the node for the tenants it moved](router.md#failover-cuts)
133. [A query across tenants is the router's admin's, merged by what the request says](router.md#queries-across-tenants)
134. [A schema declared in code is checked at every open, in the engine](fennecql.md#declared-schemas)
135. [`integrations/` may use outside packages; the crates may not](integrations.md#integrations)
136. [Grafana's data source binds a dashboard's values; it never splices them](integrations.md#grafana)
137. [`deploy/` is the kit for running regions, held to the binaries by two checks](integrations.md#deploy)
138. [Profiles differ on purpose](crates.md#profiles)
139. [A JOIN on a key is a `lookup` answered flat, or one table's `get` with the other's rows a filter](fennecql.md#sql-joins-subqueries-and-schema) (added after the move, under *FennecQL and schemas*)
140. [A replica whose attach failed is tried again, and a file the router left on a node is reported](tenants.md#replicas-tried-again) (added after the move, under *Tenants and leases*)
141. [A connection no thread can be made for is answered 503, as one past the ceiling is](http.md#connections-without-a-thread) (added after the move, under *The HTTP server*)
142. [Every way a server stops is the one shutdown](durability.md#the-one-shutdown) (added after the move, under *Durability*)
143. [A release is installed from its own files, each checked before it is used](integrations.md#install-channels) (added after the move, under *Integrations and deploy*)
144. [The desktop app is a window on a studio a `fennec-server` serves, one server per file](integrations.md#studio-desktop) (added after the move, under *Integrations and deploy*)
145. [A token is taken only from the issuers, for the audiences and clients, a server was told](access.md#whom-a-token-is-for) (added after the move, under *Access*)
146. [A chunked body grows as it comes, held to the ceiling](http.md#chunked-bodies) (added after the move, under *The HTTP server*)
147. [`--tls-cert` and `--tls-key` make a listener HTTPS alone](http.md#tls) (added after the move, under *The HTTP server*)
148. [A field keeps one index, and a text field `@text` beside a `@hash`, `@unique` or `@sorted`](indexes.md#two-indexes-on-a-field) (added after the move, under *Indexes*)
149. [Every HTTP dial takes HTTPS by its URL](http.md#dialing-https) (added after the move, under *The HTTP server*)
150. [Beside `order`, `count` or an aggregate, `match` is a filter: the rows its ranking scores above zero](text.md#match-as-a-filter) (added after the move, under *Text*)
151. [A collection whose name starts with `_` is the server's, out of every rule's reach](access.md#the-servers-own-collections) (added after the move, under *Access*)
152. [The OpenAPI document is held to the routes](http.md#openapi) (added after the move, under *The HTTP server*)
153. [A client sends a request again only where it cannot have run or may run twice, and bounds every request in time](js-client.md#retries) (added after the move, under *The JS client and Cloudflare*)
154. [A scoped caller is held to `--request-rate` before anything runs](quotas.md#a-callers-request-rate) (added after the move, under *Quotas and retries*)
155. [Started as root, a server becomes its user before it touches a file](integrations.md#the-images-user) (added after the move, under *Integrations and deploy*)
155. [An answer past `--http-gzip` goes as gzip where its client takes it, never one carrying a tag](http.md#compressed-answers) (added after the move, under *The HTTP server*)
156. [A server that asks for no token answers only under this machine's name, and a page only of its own origin or `--http-cors`'s](http.md#open-servers) (added after the move, under *Access*)
157. [`make chaos` breaks a region by seed, one fault at a time, and holds its history to an oracle](integrations.md#the-chaos-drill) (added after the move, under *Integrations and deploy*)
158. [A pull request is held to its base in instructions and heap bytes an op, and in I/O to the call](benchmarks.md#the-gate) (added after the move, under *Benchmarks*)
159. [A seed goes in parts, read a page at a time](http.md#seeds-in-parts) (added after the move, under *The HTTP server*)
160. [A seed's parts wait in the replica's file and land in one block](native-and-sync.md#seeds-in-parts) (added after the move, under *The native library and sync*)
161. [A seed in parts lands in one task](js-client.md#seeds-in-parts) (added after the move, under *The JS client and Cloudflare*)
162. [A request is read in time, and an answer written in time](http.md#slow-clients) (added after the move, under *The HTTP server*)
163. [The compiler CI tests with is the one that ships](crates.md#toolchain) (added after the move, under *The crates*)
164. [A workflow runs actions pinned by commit, and a job that writes builds nothing](integrations.md#workflows) (added after the move, under *Integrations and deploy*)
165. [A body is held to the ceiling its head earns](http.md#a-bodys-ceiling) (added after the move, under *The HTTP server*)
166. [A write form or an index kind the engine gains is drawn in `tests/model.rs`](engine.md#the-model) (added after the move, under *Writes*)
167. [A token taken past loopback is 32 bytes at least](access.md#short-tokens) (added after the move, under *Access*)
168. [A token past its `exp` is told so by a code, and no other refusal is](access.md#expired-tokens) (added after the move, under *Access*)
169. [A value read off the bytes nests no deeper than JSON's limit](crates.md#how-deep-a-value-nests) (added after the move, under *Storage*)
170. [A SQLite file's lengths are held to the file before anything is allocated, and its walk reaches a page once](crates.md#a-sqlite-files-lengths) (added after the move, under *Imports*)
171. [The Flutter plugin ships each platform's library once, and no symbolic link](integrations.md#flutter-plugin) (added after the move, under *Integrations and deploy*)
172. [A node syncs each tenant on a thread of its own](durability.md#a-nodes-syncs) (added after the move, under *Durability*)
173. [A sealed chunk opens only after its own, and a replica keeps a store it cannot restore](js-client.md#sealed-chunks-in-a-chain) (added after the move, under *The JS client and Cloudflare*)
174. [A worn graph is rebuilt](hnsw.md#worn-graphs) (added after the move, under *Storage*)
175. [What ships is stripped, its symbols beside it](crates.md#stripping-and-debug-info) (added after the move, under *The crates*)
176. [The server archives itself over a socket pair, the stream a replica gets](replication.md#the-server-archives-itself) (added after the move, under *Replication and archives*)
177. [An archive in a bucket is one writer's, by generations claimed with create-only keys no one deletes while they fence](replication.md#an-archive-in-a-bucket) (added after the move, under *Replication and archives*)
178. [A seed is one run](simulation.md#a-seed-is-one-run) (added after the move, under *Simulation*)
179. [A failing seed is a bug, the code's or the oracle's, never a seed skipped](simulation.md#a-failing-seed-is-a-bug) (added after the move, under *Simulation*)
180. [`--cfg fennec_sim` never reaches a release](simulation.md#the-cfg-never-reaches-a-release) (added after the move, under *Simulation*)
181. [Every run ends healed and settled](simulation.md#every-run-ends-healed-and-settled) (added after the move, under *Simulation*)
182. [A sync's event or action kind is drawn in the simulator](simulation.md#the-sync-subject) (added after the move, under *The native library and sync*)
183. [A server whose home is a bucket answers only under its generation's lease, and past it only a marked read](durability.md#a-server-whose-home-is-a-bucket) (added after the move, under *Replication and archives*)
184. [A stream's client is watched as it waits](http.md#closed-streams) (added after the move, under *The HTTP server*)
185. [A body reads into at most `max_values` values](http.md#a-bodys-values) (added after the move, under *The HTTP server*)
186. [An object says what became of each request](js-client.md#a-database-behind-http) (added after the move, under *The JS client and Cloudflare*)
187. [One `ln` on every target](text.md#one-ln-on-every-target) (added after the move, under *Text*)
