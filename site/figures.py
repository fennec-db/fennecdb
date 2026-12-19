"""The figures the site quotes as measurements, each held by `build.py` to
the median of a `(family, cell, metric)` in crates/fennec-bench/results/.

A figure is `(file, pattern, family, cell, metric, scale)`: the pattern's
one group is the number as the page writes it (spaces and commas of a
thousands separator dropped), `scale` what takes the page's unit to the
metric's (a page's `ms` over a `_us` metric is 1000, a `k` over `ops_s` is
1000). A figure the YCSB results hold is a `ycsb:` fact of `CLAIMS` in
build.py instead, and a size of this build a `kb` one; what is here is the
rest. Where no run is recorded behind a figure yet it is held to a `hand`
row (machine `hand-measured`, its commit the one that first wrote the figure
into a page) until a release candidate's night measures it.

`RATIOS` are the ratios a page draws from two held figures, computed from
them, and `NOT_MEASURED` what build.py's sweep of the headline pages
(`unheld_figures`) would take for a measured figure and is none, each entry
with its reason.
"""

import re

NUM = r"([\d][\d   .]*?)"

BH = "site/content/docs/benchmarks.html"
IX = "site/content/index.html"
RM = "README.md"
VP = "site/content/docs/vs-postgres.html"
VS = "site/content/docs/vs-sqlite.html"
VG = "site/content/docs/vs-pglite.html"
BR = "site/content/docs/benchmarks-requests.html"

FIGURES = []


def fig(file, pattern, family, cell, metric, scale=1):
    FIGURES.append((file, pattern, family, cell, metric, scale))


def td(label, *cells):
    """A table row by its first cell's text, up to the cell a figure is in."""
    return rf"<td>{label}</td>" + "".join(cells)


# ---- a request to fennec-server (benchmarks-requests.html#requests)
fig(IX, r"A row by id over HTTP in " + NUM + r" ms", "requests", "http:get_by_id:1_client", "p50_us", 1000)
fig(IX, r"A row by id over HTTP</dt><dd><b>" + NUM + r" ms", "requests", "http:get_by_id:1_client", "p50_us", 1000)
fig(IX, r"Rows by id, eight clients at once</dt><dd><b>" + NUM + r"/s", "requests", "http:get_by_id:8_clients", "ops_s")
# the hero's scene draws the same round trip in its terminal's log
fig("site/hero.js", r"GET /menu/\$\{id\}   200   " + NUM + r" ms`", "requests", "http:get_by_id:1_client", "p50_us", 1000)
for label, cell in (("a row by id", "get_by_id"), ("a filter, limit 10", "filter_limit_10"), ("put a row", "put_row")):
    fig(BH, rf"<td>{label}</td><td class=\"n\"><b>{NUM} ms</b>", "requests", f"http:{cell}:1_client", "p50_us", 1000)
    fig(BH, rf"<td>{label}</td><td class=\"n\"><b>[\d.]+ ms</b></td><td class=\"n\">{NUM}/s", "requests", f"http:{cell}:8_clients", "ops_s")

# ---- a read by key taken apart (the round-trip table)
# ---- many writers and the readers beside them (benchmarks-requests.html#concurrency)
CW = "concurrency"
fig(BH, r"durable writes/s, 1 / 16 writers</td><td class=\"n\">" + NUM + r" / <b>", CW, "fennec:durable_writes:1_writer", "writes_s")
fig(BH, r"durable writes/s, 1 / 16 writers</td><td class=\"n\">\d+ / <b>" + NUM + r"</b>", CW, "fennec:durable_writes:16_writers", "writes_s")
fig(BH, r"durable writes/s, 1 / 16 writers</td><td class=\"n\">[^<]*<b>[\d ]+</b></td><td class=\"n\">" + NUM + r" / ", CW, "sqlite:durable_writes:1_writer", "writes_s")
fig(BH, r"durable writes/s, 1 / 16 writers</td><td class=\"n\">[^<]*<b>[\d ]+</b></td><td class=\"n\">\d+ / " + NUM + r"</td>", CW, "sqlite:durable_writes:16_writers", "writes_s")
fig(IX, r"<b>" + NUM + r" → \d+/s</b>", CW, "fennec:durable_writes:1_writer", "writes_s")
fig(IX, r"<b>\d+ → " + NUM + r"/s</b>", CW, "fennec:durable_writes:16_writers", "writes_s")
fig(IX, r"SQLite " + NUM + r" → \d+<", CW, "sqlite:durable_writes:1_writer", "writes_s")
fig(IX, r"SQLite \d+ → " + NUM + r"<", CW, "sqlite:durable_writes:16_writers", "writes_s")
fig(BH, r"reads/s from 4 threads, beside 4 writers</td><td class=\"n\"><b>" + NUM + r" k</b>", CW, "fennec:reads_4_threads:beside_4_writers", "reads_s", 1000)
fig(BH, r"reads/s from 4 threads, beside 4 writers</td><td class=\"n\"><b>[\d ]+ k</b></td><td class=\"n\">" + NUM + r" k", CW, "sqlite:reads_4_threads:beside_4_writers", "reads_s", 1000)
fig(BH, r"beside blocks of 1 000 writes</td><td class=\"n\"><b>" + NUM + r" k</b>", CW, "fennec:reads_4_threads:beside_write_blocks", "reads_s", 1000)
fig(BH, r"beside blocks of 1 000 writes</td><td class=\"n\"><b>[\d ]+ k</b></td><td class=\"n\">" + NUM + r" k", CW, "sqlite:reads_4_threads:beside_write_blocks", "reads_s", 1000)
fig(IX, r"Rows read beside four writers</dt><dd><b>" + NUM + r"/s", CW, "fennec:reads_4_threads:beside_4_writers", "reads_s")
fig(IX, r"Rows read beside four writers</dt><dd><b>[\d ]+/s</b><span>SQLite " + NUM + r"</span>", CW, "sqlite:reads_4_threads:beside_4_writers", "reads_s")
fig(VS, r"beside 4 writers</td><td class=\"n\"><b>" + NUM + r" k</b>, p99", CW, "fennec:reads_4_threads:beside_4_writers", "reads_s", 1000)
fig(VS, r"beside 4 writers</td><td class=\"n\"><b>[\d ]+ k</b>, p99 " + NUM + r" µs", CW, "fennec:reads_4_threads:beside_4_writers", "p99_us")
fig(VS, r"beside 4 writers</td><td class=\"n\"><b>[\d ]+ k</b>, p99 [\d.]+ µs</td><td class=\"n\">" + NUM + r" k, p99", CW, "sqlite:reads_4_threads:beside_4_writers", "reads_s", 1000)
fig(VS, r"beside 4 writers</td><td class=\"n\"><b>[\d ]+ k</b>, p99 [\d.]+ µs</td><td class=\"n\">[\d ]+ k, p99 " + NUM + r" µs", CW, "sqlite:reads_4_threads:beside_4_writers", "p99_us")
fig(VS, r"beside blocks of 1 000 writes</td><td class=\"n\"><b>" + NUM + r" k</b>, p99", CW, "fennec:reads_4_threads:beside_write_blocks", "reads_s", 1000)
fig(VS, r"beside blocks of 1 000 writes</td><td class=\"n\"><b>[\d ]+ k</b>, p99 " + NUM + r" µs", CW, "fennec:reads_4_threads:beside_write_blocks", "p99_us")
fig(VS, r"the longest " + NUM + r"[–-][\d.]+ ms</td><td class=\"n\">630", CW, "fennec:reads_4_threads:beside_write_blocks", "longest_min_us", 1000)
fig(VS, r"the longest [\d.]+[–-]" + NUM + r" ms</td><td class=\"n\">630", CW, "fennec:reads_4_threads:beside_write_blocks", "longest_max_us", 1000)
fig(VS, r"630 k, p99 " + NUM + r" µs", CW, "sqlite:reads_4_threads:beside_write_blocks", "p99_us")
fig(VS, r"630 k, p99 [\d.]+ µs, the longest " + NUM + r"[–-]", CW, "sqlite:reads_4_threads:beside_write_blocks", "longest_min_us", 1000)
fig(VS, r"630 k, p99 [\d.]+ µs, the longest [\d.]+[–-]" + NUM + r" ms", CW, "sqlite:reads_4_threads:beside_write_blocks", "longest_max_us", 1000)
fig(VS, r"the block holds the lock about " + NUM + r" ms", CW, "fennec:write_block:lock_held", "us", 1000)
# The comparison page's row of writers, 1 / 4 / 16 on each side, the line
# that opens the page with two of them, and SQLite's reads beside the
# blocks, which the patterns above only anchored on.
WRITERS = r"durable writes/s, 1 / 4 / 16 writers</td><td class=\"n\">"
THEIRS = WRITERS + r"\d+ / \d+ / <b>\d+</b></td><td class=\"n\">"
fig(VS, WRITERS + NUM + r" / \d+ / <b>", CW, "fennec:durable_writes:1_writer", "writes_s")
fig(VS, WRITERS + r"\d+ / " + NUM + r" / <b>", CW, "fennec:durable_writes:4_writers", "writes_s")
fig(VS, WRITERS + r"\d+ / \d+ / <b>" + NUM + r"</b>", CW, "fennec:durable_writes:16_writers", "writes_s")
fig(VS, THEIRS + NUM + r" / \d+ / \d+</td>", CW, "sqlite:durable_writes:1_writer", "writes_s")
fig(VS, THEIRS + r"\d+ / " + NUM + r" / \d+</td>", CW, "sqlite:durable_writes:4_writers", "writes_s")
fig(VS, THEIRS + r"\d+ / \d+ / " + NUM + r"</td>", CW, "sqlite:durable_writes:16_writers", "writes_s")
fig(VS, r"syncs, " + NUM + r" a second from 16 writers", CW, "fennec:durable_writes:16_writers", "writes_s")
fig(VS, r"from 16 writers against SQLite's " + NUM + r", and readers", CW, "sqlite:durable_writes:16_writers", "writes_s")
fig(VS, r"the longest [\d.]+[–-][\d.]+ ms</td><td class=\"n\">" + NUM + r" k, p99", CW, "sqlite:reads_4_threads:beside_write_blocks", "reads_s", 1000)

# ---- replicas, tenants and sync
RP = "replication"
fig(BH, r"<code>--sync always</code></td><td class=\"n\"><b>" + NUM + r" ms", RP, "replica:visible_after_primary:sync_always", "p50_us", 1000)
fig(BH, r"standby after the router answered it, p50 \(p99 " + NUM + r" ms\)", RP, "tenant_standby:visible_after_router", "p99_us", 1000)
fig(BH, r"standby after the router answered it, p50 \(p99 [\d.]+ ms\)</td><td class=\"n\"><b>" + NUM + r" ms", RP, "tenant_standby:visible_after_router", "p50_us", 1000)
fig(IX, r"A tenant's copy behind its primary</dt><dd><b>" + NUM + r" ms", RP, "tenant_standby:visible_after_router", "p50_us", 1000)
fig(IX, r"median, p99 " + NUM + r"</span>", RP, "tenant_standby:visible_after_router", "p99_us", 1000)
fig(BH, r"the medians of three rounds</td><td class=\"n\"><b>" + NUM + r"[–-]", RP, "failover:20_tenants", "median_min_ms")
fig(BH, r"the medians of three rounds</td><td class=\"n\"><b>[\d.]+[–-]" + NUM + r" ms", RP, "failover:20_tenants", "median_max_ms")
fig(IX, r"20 in " + NUM + r"[–-][\d.]+ ms", RP, "failover:20_tenants", "median_min_ms")
fig(IX, r"20 in [\d.]+[–-]" + NUM + r" ms", RP, "failover:20_tenants", "median_max_ms")
fig(BH, r"a " + NUM + r" MB tenant moved to another node", RP, "tenant_move", "tenant_mb")
fig(IX, r"A " + NUM + r" MB tenant moved", RP, "tenant_move", "tenant_mb")
fig(BH, r"MB tenant moved to another node</td><td class=\"n\"><b>under " + NUM + r" s", RP, "tenant_move", "under_s")
fig(IX, r"<b>under " + NUM + r" s</b></dd></div>\n      <div><dt>Tenants", RP, "tenant_move", "under_s")
fig(IX, r"<b>" + NUM + r"[–-][\d.]+ s</b><span>10 tenants", RP, "failover:region_cut_off", "min_s")
fig(IX, r"<b>[\d.]+[–-]" + NUM + r" s</b><span>10 tenants", RP, "failover:region_cut_off", "max_s")
fig(BH, r"the same put alone " + NUM + r" µs", RP, "sync_core:put_alone", "us")
fig(BH, r"in process \(the same put alone [\d.]+ µs\)</td><td class=\"n\"><b>" + NUM + r" µs", RP, "sync_core:apply_one_row", "us")
fig(RM, r"Frankfurt to Singapore is " + NUM + r" ms", RP, "read_replica:frankfurt_singapore", "rtt_ms")

# ---- text search (benchmarks-text.html)
TX = "text"
fig(BH, r"takes " + NUM + r" ms, a facet", TX, "match:100000_docs_30_words", "ms")
fig(BH, r"a facet over every row through <code>@hash</code> " + NUM + r" ms", TX, "facet:hash_100000_rows", "ms")
fig(BH, r"FiQA's 135 500 are found in " + NUM + r" µs", TX, "fuzzy:fiqa_one_edit", "us")
fig(IX, r"A <code>match</code> over 100 000 documents</dt><dd><b>" + NUM + r" ms", TX, "match:100000_docs_30_words", "ms")
fig(IX, r"FiQA&rsquo;s 135 500</dt><dd><b>" + NUM + r" µs", TX, "fuzzy:fiqa_one_edit", "us")
fig(IX, r"one edit; " + NUM + r" µs at two", TX, "fuzzy:fiqa_two_edits", "us")
fig(IX, r"A facet over every row, through <code>@hash</code></dt><dd><b>" + NUM + r" ms", TX, "facet:hash_100000_rows", "ms")
fig(IX, r"A row&rsquo;s marks cost\s+" + NUM + r" to [\d.]+ µs", TX, "highlight:marks_per_row", "min_us")
fig(IX, r"A row&rsquo;s marks cost\s+[\d.]+ to " + NUM + r" µs", TX, "highlight:marks_per_row", "max_us")
# Retrieval quality (`make beir`, benchmarks-text.html#typos): a score has
# no unit, and is a measurement all the same.
fig(IX, r"takes its nDCG@10 from " + NUM + r" back to", TX, "beir_scifact:match:typo", "ndcg_at_10")
fig(IX, r"nDCG@10 from [\d.]+ back to " + NUM + r",", TX, "beir_scifact:match_fuzzy:typo", "ndcg_at_10")
fig(IX, r"queries as written score " + NUM + r"\.\s", TX, "beir_scifact:match:as_written", "ndcg_at_10")

# ---- live queries
LV = "live"
fig(IX, r"run again</dt><dd><b>" + NUM + r" ms", LV, "todos_page_50_of_1000_to_3000:rerun", "ms")
fig(IX, r"A write no live query reads</dt><dd><b>about " + NUM + r" µs", LV, "write_no_live_query_reads", "us")

# ---- vectors at scale (benchmarks-vector.html#scale)
VC = "vector"
fig(VP, td("load and index", r"<td class=\"n\"><b>" + NUM + r" s</b>"), VC, "scale_1m_128:fennec-server", "load_s")
fig(VP, td("load and index", r"<td class=\"n\"><b>[\d.]+ s</b></td><td class=\"n\">" + NUM + r" s"), VC, "scale_1m_128:pgvector", "load_s")
fig(VP, td("memory the server holds", r"<td class=\"n\"><b>" + NUM + r" MB</b>"), VC, "scale_1m_128:fennec-server", "memory_mb")
fig(VP, td("memory the server holds", r"<td class=\"n\"><b>[\d ]+ MB</b></td><td class=\"n\">" + NUM + r" MB"), VC, "scale_1m_128:pgvector", "memory_mb")
fig(VP, td("disk", r"<td class=\"n\"><b>" + NUM + r" MB</b>"), VC, "scale_1m_128:fennec-server", "disk_mb")
fig(VP, td("disk", r"<td class=\"n\"><b>[\d ]+ MB</b></td><td class=\"n\">" + NUM + r" MB"), VC, "scale_1m_128:pgvector", "disk_mb")
fig(VP, r"ef 100: recall@10, p50</td><td class=\"n\"><b>" + NUM + r"%", VC, "scale_1m_128:fennec-server:ef100", "recall_pct")
fig(VP, r"ef 100: recall@10, p50</td><td class=\"n\"><b>[\d.]+%, " + NUM + r" ms", VC, "scale_1m_128:fennec-server:ef100", "p50_us", 1000)
fig(VP, r"ef 100: recall@10, p50</td><td class=\"n\"><b>[\d.]+%, [\d.]+ ms</b></td><td class=\"n\">" + NUM + r"%", VC, "scale_1m_128:pgvector:ef100", "recall_pct")
fig(VP, r"ef 100: recall@10, p50</td><td class=\"n\"><b>[\d.]+%, [\d.]+ ms</b></td><td class=\"n\">[\d.]+%, " + NUM + r" ms", VC, "scale_1m_128:pgvector:ef100", "p50_us", 1000)
fig(VP, r"a filter keeping 1%, ef 100</td><td class=\"n\"><b>" + NUM + r"%", VC, "scale_1m_128:fennec-server:filter_1pct", "recall_pct")
fig(VP, r"a filter keeping 1%, ef 100</td><td class=\"n\"><b>[\d.]+%, " + NUM + r" ms", VC, "scale_1m_128:fennec-server:filter_1pct", "p50_us", 1000)
fig(VP, r"a filter keeping 1%, ef 100</td><td class=\"n\"><b>[\d.]+%, [\d.]+ ms</b></td><td class=\"n\">" + NUM + r"%", VC, "scale_1m_128:pgvector:filter_1pct", "recall_pct")
fig(VP, r"a filter keeping 1%, ef 100</td><td class=\"n\"><b>[\d.]+%, [\d.]+ ms</b></td><td class=\"n\">[\d.]+%, " + NUM + r" ms", VC, "scale_1m_128:pgvector:filter_1pct", "p50_us", 1000)
fig(VP, r"8 clients, ef 100</td><td class=\"n\"><b>" + NUM + r" queries/s", VC, "scale_1m_128:fennec-server:8_clients", "queries_s")
fig(VP, r"8 clients, ef 100</td><td class=\"n\"><b>[\d ]+ queries/s</b></td><td class=\"n\">" + NUM + r" queries/s", VC, "scale_1m_128:pgvector:8_clients", "queries_s")
fig(VP, r"<code>COPY</code>\)</td><td class=\"n\"><b>" + NUM + r" rows/s", VC, "load_100000_rows:fennec-server", "rows_s")
fig(VP, r"<code>COPY</code>\)</td><td class=\"n\"><b>[\d ]+ rows/s</b></td><td class=\"n\">" + NUM + r" rows/s", VC, "load_100000_rows:pgvector", "rows_s")
fig(RM, r"nearest ten at " + NUM + r"% recall", VC, "scale_1m_128:fennec-server:ef100", "recall_pct")
fig(RM, r"recall in " + NUM + r" ms,\s+against", VC, "scale_1m_128:fennec-server:ef100", "p50_us", 1000)
fig(RM, r"against pgvector's " + NUM + r"% in", VC, "scale_1m_128:pgvector:ef100", "recall_pct")
fig(RM, r"against pgvector's [\d.]+% in " + NUM + r"\s+\(\[At scale", VC, "scale_1m_128:pgvector:ef100", "p50_us", 1000)
fig(BH, r"answers the nearest ten at " + NUM + r"% recall", VC, "scale_1m_128:fennec-server:ef100", "recall_pct")
fig(BH, r"recall in " + NUM + r" ms, pgvector", VC, "scale_1m_128:fennec-server:ef100", "p50_us", 1000)
fig(BH, r"pgvector\s+at " + NUM + r"% in", VC, "scale_1m_128:pgvector:ef100", "recall_pct")
fig(BH, r"pgvector\s+at [\d.]+% in " + NUM + r" ms", VC, "scale_1m_128:pgvector:ef100", "p50_us", 1000)
fig(VP, r"An empty query's round trip was\s+" + NUM + r" to\s+[\d.]+ ms to PostgreSQL", VC, "empty_query:postgres", "min_us", 1000)
fig(VP, r"An empty query's round trip was\s+[\d.]+ to\s+" + NUM + r" ms to PostgreSQL", VC, "empty_query:postgres", "max_us", 1000)
fig(VP, r"to PostgreSQL and\s+" + NUM + r" to\s+[\d.]+ ms to fennec-server", VC, "empty_query:fennec-server", "min_us", 1000)
fig(VP, r"to PostgreSQL and\s+[\d.]+ to\s+" + NUM + r" ms to fennec-server", VC, "empty_query:fennec-server", "max_us", 1000)

# ---- one process against SQLite, 100 000 x 128 (benchmarks-vector.html)
SQ = "vs_sqlite"
fig(VS, r"data write, no index</td><td class=\"n\"><b>" + NUM + r" k rows/s", SQ, "fennec:data_write_no_index", "rows_s", 1000)
fig(VS, r"data write, no index</td><td class=\"n\"><b>[\d ]+ k rows/s</b></td><td class=\"n\">" + NUM + r" k/s", SQ, "sqlite:data_write_no_index", "rows_s", 1000)
fig(VS, r"disk size</td><td class=\"n\"><b>" + NUM + r" MB", SQ, "fennec:disk_size", "mb")
fig(VS, r"disk size</td><td class=\"n\"><b>[\d.]+ MB</b></td><td class=\"n\">" + NUM + r" MB", SQ, "sqlite:disk_size", "mb")
fig(VS, r"scalar filter, indexed</td><td class=\"n\"><b>" + NUM + r" ms", SQ, "fennec:scalar_filter_indexed", "us", 1000)
fig(VS, r"scalar filter, indexed</td><td class=\"n\"><b>[\d.]+ ms</b></td><td class=\"n\">" + NUM + r" ms", SQ, "sqlite:scalar_filter_indexed", "us", 1000)
fig(VS, r"vector top-10, exact</td><td class=\"n\"><b>" + NUM + r" ms", SQ, "fennec:vector_top10_exact", "us", 1000)
fig(VS, r"vector top-10, exact</td><td class=\"n\"><b>[\d.]+ ms</b></td><td class=\"n\">" + NUM + r" ms", SQ, "sqlite:vector_top10_exact", "us", 1000)
fig(VS, r"vector top-10, approximate</td><td class=\"n\"><b>" + NUM + r" ms", SQ, "fennec:vector_top10_approx", "us", 1000)
fig(BH, r"a file opened, then a read by id[^<]*(?:<a [^>]*>[^<]*</a>)?\)</td><td class=\"n\">" + NUM + r" ms", SQ, "fennec:open_then_read_by_id", "us", 1000)
fig(BH, r"the same, then a vector top-10</td><td class=\"n\"><b>" + NUM + r" ms", SQ, "fennec:open_then_vector_top10", "us", 1000)
fig(VS, r"open, then a read by id</td><td class=\"n\">" + NUM + r" ms", SQ, "fennec:open_then_read_by_id", "us", 1000)
fig(VS, r"open, then a read by id</td><td class=\"n\">[\d.]+ ms</td><td class=\"n\"><b>" + NUM + r" ms", SQ, "sqlite:open_then_read_by_id", "us", 1000)
fig(VS, r"open, then a vector top-10</td><td class=\"n\"><b>" + NUM + r" ms", SQ, "fennec:open_then_vector_top10", "us", 1000)
fig(VS, r"open, then a vector top-10</td><td class=\"n\"><b>[\d.]+ ms</b></td><td class=\"n\">" + NUM + r" ms, exact", SQ, "sqlite:open_then_vector_top10", "us", 1000)

# ---- sizes of what the page loads, and others' files (benchmarks-size.html)
SZ = "size"
fig(VG, td("PGlite 0.5.8: <code>pglite.wasm</code>", r"<td class=\"n\">" + NUM + r" KB"), SZ, "pglite_0.5.8:pglite.wasm", "brotli_kb")
fig(VG, td("PGlite 0.5.8: <code>pglite.wasm</code>", r"<td class=\"n\">[\d ]+ KB</td><td class=\"n\">" + NUM + r" KB"), SZ, "pglite_0.5.8:pglite.wasm", "gzip_kb")
fig(VG, td("… <code>pglite.data</code>", r"<td class=\"n\">" + NUM + r" KB"), SZ, "pglite_0.5.8:pglite.data", "brotli_kb")
fig(VG, td("… <code>pglite.data</code>", r"<td class=\"n\">[\d ]+ KB</td><td class=\"n\">" + NUM + r" KB"), SZ, "pglite_0.5.8:pglite.data", "gzip_kb")
fig(VG, td("… <code>initdb.wasm</code>", r"<td class=\"n\">" + NUM + r" KB"), SZ, "pglite_0.5.8:initdb.wasm", "brotli_kb")
fig(VG, td("… <code>initdb.wasm</code>", r"<td class=\"n\">[\d ]+ KB</td><td class=\"n\">" + NUM + r" KB"), SZ, "pglite_0.5.8:initdb.wasm", "gzip_kb")
fig(VG, td("PGlite 0.5.8, the three", r"<td class=\"n\">" + NUM + r" KB"), SZ, "pglite_0.5.8:the_three", "brotli_kb")
fig(VG, td("PGlite 0.5.8, the three", r"<td class=\"n\">[\d ]+ KB</td><td class=\"n\">" + NUM + r" KB"), SZ, "pglite_0.5.8:the_three", "gzip_kb")
fig(VG, r"<td>" + NUM + r" KB, before pgvector", SZ, "pglite_0.5.8:the_three", "brotli_kb")
fig(VG, r"pgvector adds</b> a\s+" + NUM + r" KB\s+archive", SZ, "pgvector:archive", "gzip_kb")
fig(VG, r"extensions page gives " + NUM + r" KB", SZ, "pgvector:extensions_page", "kb")
fig(VG, r"0\.0\.9, " + NUM + r" bytes", SZ, "pgvector:archive", "bytes")
fig(VS, td("SQLite's official build, <code>sqlite3.wasm</code> 3.53.4-build2", r"<td class=\"n\">" + NUM + r" KB"), SZ, "sqlite3.wasm_3.53.4-build2", "brotli_kb")
fig(VS, td("SQLite's official build, <code>sqlite3.wasm</code> 3.53.4-build2", r"<td class=\"n\">[\d ]+ KB</td><td class=\"n\">" + NUM + r" KB"), SZ, "sqlite3.wasm_3.53.4-build2", "gzip_kb")
fig(VS, r"<td>" + NUM + r" KB, without sqlite-vec", SZ, "sqlite3.wasm_3.53.4-build2", "brotli_kb")
# The binaries a release ships and the image are sizes of this build: CI's
# build job measures them into tools/size-budgets.json, and CLAIMS holds the
# pages to it (`kb_bin_*`, `mb_image`, build.py's `binary_facts`). Their
# hand rows in results/size.tsv are superseded by it.

# ---- the seed's stream (README)
SD = "seed"
fig(RM, r"a 100 000-row seed in " + NUM + r" s rather", SD, "seed_100000_rows:compressed_50mbit", "s")
fig(RM, r"rather than " + NUM + r" at 50 Mbit", SD, "seed_100000_rows:plain_50mbit", "s")

# ---- a read by key taken apart (benchmarks-requests.html#requests): the
# table's own figures, and the ones `rt:` facts of CLAIMS read back
for col, cell in ((1, "fennec-server-mac:read"), (2, "fennec-server-docker:read"), (3, "postgres-docker:read")):
    skip = r'<td class="n">[^<]*(?:<[^>]+>[^<]*)*?</td>' * (col - 1)
    fig(BR, r'<tr><td>round trip, p50</td>' + skip + r'<td class="n">(?:<b>)?' + NUM + r" ms", "requests", cell, "round_trip_us", 1000)
    fig(BR, r'<tr><td>inside the server</td>' + skip + r'<td class="n">' + NUM + r" ms", "requests", cell, "inside_us", 1000)
    fig(BR, r'<tr><td>the client\'s CPU</td>' + skip + r'<td class="n">' + NUM + r" ms", "requests", cell, "client_cpu_us", 1000)
fig(BR, r'<tr><td>a durable update, p50</td><td class="n">' + NUM + r" ms \(", "requests", "fennec-server-mac:durable_update", "p50_us", 1000)
fig(BR, r'<tr><td>a durable update, p50</td><td class="n">[^\n]*?</td><td class="n"><b>' + NUM + r" ms", "requests", "fennec-server-docker:durable_update", "p50_us", 1000)
fig(BR, r'<tr><td>a durable update, p50</td><td class="n">[^\n]*?</td><td class="n"><b>[^<]*</b>(?:<br>)?<small>[^<]*</small></td><td class="n">' + NUM + r" ms", "requests", "postgres-docker:durable_update", "p50_us", 1000)
fig(BR, r'<tr><td>a scan of 50 records, p50</td><td class="n">&nbsp;</td><td class="n"><b>' + NUM + r"[-–]", "requests", "fennec-server-docker:scan_50", "p50_min_us", 1000)
fig(BR, r'<tr><td>a scan of 50 records, p50</td><td class="n">&nbsp;</td><td class="n"><b>[\d.]+[-–]' + NUM + r" ms", "requests", "fennec-server-docker:scan_50", "p50_max_us", 1000)
fig(BR, r'<tr><td>a scan of 50 records, p50</td><td class="n">&nbsp;</td><td class="n"><b>[^<]*</b><br><small>[^<]*</small></td><td class="n">' + NUM + r" ms", "requests", "postgres-docker:scan_50", "p50_us", 1000)

# The comparison page's line on where a read's time goes, from the same rows.
fig(VP, r"own part of a read is " + NUM + r" ms\s+of a", "requests", "fennec-server-docker:read", "inside_us", 1000)
fig(VP, r"ms\s+of a " + NUM + r" ms round trip and PostgreSQL's", "requests", "fennec-server-docker:read", "round_trip_us", 1000)
fig(VP, r"round trip and PostgreSQL's " + NUM + r" ms, and the rest", "requests", "postgres-docker:read", "inside_us", 1000)

# ---- a table PostgreSQL feeds (import.html#serving): `make mirror-bench`
# and `make follow-bench`, and the home page's scene, which draws the first
FW = "follow"
fig(IX, r"From a commit in PostgreSQL to a subscriber</dt><dd><b>" + NUM + r" ms", FW, "mirror:commit_to_subscriber:update_title", "p50_ms")
fig(IX, r"From a commit to visible in the file</dt><dd><b>" + NUM + r" ms", FW, "follow:commit_to_visible:one_row_transaction", "p50_ms")
fig("site/motion.js", r"mono\(c, '" + NUM + r" ms', 792, 300,", FW, "mirror:commit_to_subscriber:update_title", "p50_ms")

# ---- answers in gzip (http-reference.html#gzip): how many times fewer
# bytes go over the wire, the least and the most of the four answers
# measured (docs/design/http.md#what-is-compressed-and-for-whom)
GZ = "gzip"
fig(RM, r"compressor of its own \(" + NUM + r" to \d+ times smaller", GZ, "query_1000_rows", "times_fewer_bytes")
fig(RM, r"compressor of its own \(\d+ to " + NUM + r" times smaller", GZ, "seed_300000_rows", "times_fewer_bytes")

# ---- YCSB figures, held to the cells of results/ycsb.tsv (a `ycsb:` fact
# is thousands of operations a second, a `ycsbms:` one a latency in ms)
YCSB = []
K = r"([\d.]+) k"


def ycsb(file, pattern, system, mode, wl, threads, fact="ycsb"):
    suffix = ":slowest_p99" if fact == "ycsbms" else ""
    YCSB.append((file, pattern, f"{fact}:{system}:{mode}:{wl}:{threads}{suffix}"))


def cells(file, label, pairs, mode, wl, threads, bold_first=True):
    """A table row of `label`: its k figures, in the order of `pairs`'
    systems, each held to its own cell."""
    cell = r'<td class="n">(?:<b>)?[\d.]+ k(?:</b>)?</td>'
    for i, system in enumerate(pairs):
        ycsb(file, rf'<td>{re.escape(label)}</td>' + cell * i + r'<td class="n">(?:<b>)?' + K, system, mode, wl, threads)


INPROC = ("fennec", "sqlite")
WIRE = ("server-docker", "pg", "mongo")
cells(BH, "B, 95% reads, 16 threads, buffered", INPROC, "buffered", "B", "16")
cells(BH, "C, reads, one thread, after the updates", INPROC, "buffered", "C", "1")
cells(BH, "A, 50% updates, 16 threads, durable", INPROC, "durable", "A", "16")
cells(VS, "B, 95% reads, 16 threads, buffered", INPROC, "buffered", "B", "16")
cells(VS, "C, reads, one thread, after the updates", INPROC, "buffered", "C", "1")
cells(VS, "A, 50% updates, 16 threads, durable", INPROC, "durable", "A", "16")
cells(BH, "B, 95% reads, 16 clients", WIRE, "durable", "B", "16")
cells(BH, "A, 50% updates, 16 clients", WIRE, "durable", "A", "16")
cells(BH, "A, 50% updates, one client", WIRE, "durable", "A", "1")
PGWIRE = ("server-docker", "pg")
cells(VP, "B, 95% reads, 16 clients", PGWIRE, "durable", "B", "16")
cells(VP, "A, 50% updates, 16 clients", PGWIRE, "durable", "A", "16")
cells(VP, "A, 50% updates, one client", PGWIRE, "durable", "A", "1")
cells(VP, "B, 95% reads, one client", PGWIRE, "durable", "B", "1")
cells(VP, "E, scans of 1 to 100 rows, one client", PGWIRE, "durable", "E", "1")
cells(VP, "C, reads alone, one client, buffered", PGWIRE, "buffered", "C", "1")
ycsb(VP, r"its median now\s+" + K, "pg", "buffered", "C", "1")
ycsb(VP, r"fennec-server leads C,\s+" + K + r" against", "server-docker", "buffered", "C", "16")
ycsb(VP, r"fennec-server leads C,\s+[\d.]+ k against " + K, "pg", "buffered", "C", "16")
ycsb(VS, r"SQLite read " + K + r"\.", "sqlite", "buffered", "C", "1")
ycsb(IX, r"<b>" + K + r" ops/s</b><span>p99 [\d.]+ ms; Redis", "server-docker", "buffered", "C", "16")
ycsb(IX, r"<span>p99 " + r"([\d.]+) ms; Redis", "server-docker", "buffered", "C", "16", "ycsbms")
ycsb(IX, r"Redis " + K + r", p99 [\d.]+ ms; both", "redis", "buffered", "C", "16")
ycsb(IX, r"Redis [\d.]+ k, p99 ([\d.]+) ms; both", "redis", "buffered", "C", "16", "ycsbms")
ycsb(IX, r"B over HTTP, 16 clients, durable</dt><dd><b>" + K + r" ops/s", "server-docker", "durable", "B", "16")
ycsb(IX, r"<span>Redis " + K + r", PostgreSQL", "redis", "durable", "B", "16")
ycsb(IX, r"PostgreSQL " + K + r", both in Docker", "pg", "durable", "B", "16")
ycsb(RM, r"workloads in process, fennecdb does B with 16 threads at " + K + r" operations a", "fennec", "buffered", "B", "16")
ycsb(RM, r"second against SQLite's " + K + r", and C", "sqlite", "buffered", "B", "16")
ycsb(RM, r"and C on one thread at " + K + r" against", "fennec", "buffered", "C", "1")
ycsb(RM, r"^" + K + r", its file compacted", "sqlite", "buffered", "C", "1")
ycsb(RM, r"at 16 clients, durable, at " + K + r" against", "server-docker", "durable", "B", "16")
ycsb(RM, r"PostgreSQL's " + K + r", both in Docker", "pg", "durable", "B", "16")


# ---- what a cell did on a day whose runs a later night replaced
# (`ycsbwas:<date>:...`, build.py's `ycsb_was_facts`): the median of that
# day's runs, which results/ycsb.tsv still holds
def ycsb_was(file, pattern, date, system, mode, wl, threads):
    YCSB.append((file, pattern, f"ycsbwas:{date}:{system}:{mode}:{wl}:{threads}"))


ycsb_was(VS, r"C at\s+one thread read " + K + r" after the updates", "2026-10-03", "fennec", "buffered", "C", "1")
ycsb_was(VP, r"C at one client\s+did " + K + r" on 2026-10-05", "2026-10-05", "pg", "buffered", "C", "1")

# ---- live data larger than memory (benchmarks-ycsb.html#larger-than-memory):
# results/ycsb_larger.tsv, which ycsb/run-larger-than-memory.sh writes -- a
# family of its own, so that no median of the grid takes a run that read
# from the disk. Sizes in decimal GB and MB, as the YCSB page writes them.
YC = "site/content/docs/benchmarks-ycsb.html"
SV = "site/content/docs/server.html"
LM = "ycsb_larger"
LM_LOAD = "server-docker:durable:load:1"
# The live records' bytes and the cgroup's own limit, as `ycsb` read them
# after the server's load, before its first cell.
LM_SIZE = "server-docker:durable:B:1"


def res(family, cell, metric, scale=1):
    """A `res:` fact as build.py's `res_fact` names it, for a ratio."""
    return f"res:{family}|{cell}|{metric}|{scale}"


fig(YC, r"do not fit: " + NUM + r" of them", LM, LM_LOAD, "records")
fig(YC, r"<b>" + NUM + r" GB live</b>", LM, LM_SIZE, "live", 1e9)
fig(YC, r"was <b>" + NUM + r" GB</b>", LM, LM_SIZE, "limit", 1e9)
fig(BH, r"memory:</b> " + NUM + r" records", LM, LM_LOAD, "records")
fig(BH, r"records, " + NUM + r" GB live", LM, LM_SIZE, "live", 1e9)
fig(BH, r"included, was " + NUM + r" GB\.", LM, LM_SIZE, "limit", 1e9)
fig(BH, r"durable, at " + NUM + r" k\s+operations a second, reading", LM, "server-docker:durable:B:16", "ops_s", 1000)
fig(BH, r"disk at\s+" + NUM + r" major faults a second", LM, "server-docker:durable:B:16", "majflt_s")
fig(BH, r"its own memory " + NUM + r" MB at most", LM, "server-docker:durable:B:16", "anon_peak", 1e6)
# Each cell's row: its operations a second, the p99 of a read (B, C) or a
# scan (E) under it, its major faults a second and the most anonymous
# memory its container held. C writes nothing, and one mode measures it.
for system, who in (("server-docker", "client"), ("fennec", "thread")):
    for wl, op in (("B", "read"), ("C", "read"), ("E", "scan")):
        for mode in ("buffered",) if wl == "C" else ("durable", "buffered"):
            for threads in ("1", "16"):
                cell = f"{system}:{mode}:{wl}:{threads}"
                row = rf'<td>{wl}, {mode}, {threads} {who}{"" if threads == "1" else "s"}</td><td class="n">'
                fig(YC, row + NUM + r" k<br>", LM, cell, "ops_s", 1000)
                fig(YC, row + rf"[\d.]+ k<br><small>{op} p99 " + NUM + r" ms<", LM, cell, f"{op.upper()}_p99", 1000)
                fig(YC, row + r'.*?</td><td class="n">' + NUM + r"</td>", LM, cell, "majflt_s")
                fig(YC, row + r'.*?</td><td class="n">[\d ]+</td><td class="n">' + NUM + r" MB<", LM, cell,
                    "anon_peak", 1e6)
# What the same server did over the grid's million records, set beside it.
fig(YC, r"days; here " + NUM + r" k and", LM, "server-docker:durable:B:1", "ops_s", 1000)
fig(YC, r"days; here [\d.]+ k and " + NUM + r" k\.", LM, "server-docker:durable:B:16", "ops_s", 1000)
ycsb(YC, r"B durable at " + K + r" at one client", "server-docker", "durable", "B", "1")
ycsb(YC, r"B durable at [\d.]+ k at one client and " + K + r" at 16,", "server-docker", "durable", "B", "16")
# The heap a row of each index kind (`ycsb heap`): the server's own count
# and, beside it, what the container's anonymous memory grew by.
HEAP_KINDS = (
    ("hash", "<code>@hash</code>, a 16-letter token", "count, ", " bytes a row as <code>@hash</code>"),
    ("sorted", "<code>@sorted</code>, an integer", r"token,\s+", " as <code>@sorted</code>"),
    ("text", "<code>@text</code>, eight words of a 10 000-word vocabulary", r"integer,\s+", " as <code>@text</code>"),
    ("hnsw", "<code>@hnsw(cosine)</code>, a <code>vector&lt;32&gt;</code>", r"words and\s+",
     r" as <code>@hnsw\(cosine\)</code>"),
)
fig(YC, r"the same " + NUM + r" rows:", LM, "server-docker:heap:hash", "rows")
fig(SV, r"Over " + NUM + r" rows an index held", LM, "server-docker:heap:hash", "rows")
for kind, label, before, after in HEAP_KINDS:
    row = rf'<td>{re.escape(label)}</td><td class="n">'
    fig(YC, row + NUM + r"</td>", LM, f"server-docker:heap:{kind}", "bytes_row")
    fig(YC, row + r'[\d.]+</td><td class="n">' + NUM + r"</td>", LM, f"server-docker:heap:{kind}", "cg_anon_bytes_row")
    fig(SV, before + NUM + after, LM, f"server-docker:heap:{kind}", "bytes_row")

# ---- the browser module in real browsers (benchmarks-size.html#in-a-browser,
# javascript.html#in-a-page): `make browser-speed`, a cell a browser. The
# browser's version is part of the cell's name, so a newer browser's rows
# are other cells: the pages go on quoting, and being held to, the version
# they name until they are rewritten and `superseded.tsv` retires its run.
BS = "site/content/docs/benchmarks-size.html"
JS = "site/content/docs/javascript.html"
CHROME = "chrome_158.0.8127.108"
FIREFOX = "firefox_161.0.1"


def browser_row(file, label, operation, unit="ms", scale=1):
    """A row of two columns, Chrome's then Firefox's, each the median of its
    cell's `ms` (`scale` 1000 where the page writes seconds)."""
    fig(file, rf'<td>{label}</td><td class="n">{NUM} {unit}</td>', "browser", f"{CHROME}:{operation}", "ms", scale)
    fig(file, rf'<td>{label}</td><td class="n">[^<]*</td><td class="n">{NUM} {unit}</td>', "browser", f"{FIREFOX}:{operation}", "ms", scale)


# what both pages say; the database's own operations first, vectors after
for _file in (BS, JS):
    browser_row(_file, r"a filter and an order[^<]*?20 000 rows", "filter:20000_rows")
    browser_row(_file, r"a <code>match</code>[^<]*?20 000 texts", "match:20000_rows")
    browser_row(_file, r"restore (?:a )?32 MB (?:database )?from OPFS", "restore_opfs:32_mb")
    browser_row(_file, r"restore (?:a )?32 MB (?:database )?from IndexedDB", "restore_idb:32_mb")
    browser_row(_file, r"restore (?:a )?100 MB (?:database )?from OPFS", "restore_opfs:100_mb")
    browser_row(_file, r"restore (?:a )?100 MB (?:database )?from IndexedDB", "restore_idb:100_mb")
# what the benchmarks page alone says
browser_row(BS, r"a page of 200 rows of 768 numbers, as JSON", "json:200x768")
browser_row(BS, r"a <code>put</code> of 1 000 rows of 128 numbers", "put:1000x128")
browser_row(BS, r"the same, a <code>json</code> field beside", "put_json:1000x128")
browser_row(BS, r"a <code>near</code> over 10 000 vectors of 128", "near:10000x128")
browser_row(BS, r"the graph built over 10 000 vectors of 128", "build:10000x128", "s", 1000)
browser_row(BS, r"the first 32 MB image into OPFS", "image_opfs:32_mb")
browser_row(BS, r"the first 32 MB image into IndexedDB", "image_idb:32_mb")
browser_row(BS, r"the first 100 MB image into OPFS", "image_opfs:100_mb")
browser_row(BS, r"the first 100 MB image into IndexedDB", "image_idb:100_mb")
fig(BS, r"IndexedDB took Chrome " + NUM + r" ms and Firefox", "browser", f"{CHROME}:restore_idb:100_mb", "ms")
fig(BS, r"ms and Firefox " + NUM + r" ms\.", "browser", f"{FIREFOX}:restore_idb:100_mb", "ms")

# ---- what a connection, a tenant and a seed cost fennec-server
# (server.html#connection-memory, sharding-reference.html#tenant-memory):
# `make capacity-bench`, in a Linux VM on the M1 Air. A KB is the kernel's
# (1 024 bytes), so a page's MiB is 1 024 of them. A figure is the median of
# the runs' slopes -- a connection's between 1 000 and 10 000, a tenant's
# between 1 000 and 5 000 -- of the cgroup's charge less its page cache
# (`kb_cg_held`), docs/design/benchmarks.md#capacity.
SR = "site/content/docs/sharding-reference.html"
CAP = "capacity"
IDLE, RATE = "connections:idle:slope:1000-10000", "connections:rate:slope:1000-10000"
fig(SV, r"connection took " + NUM + r" KB of its container's memory", CAP, IDLE, "kb_cg_held")
fig(SV, r"and " + NUM + r" KB again while it sent", CAP, RATE, "kb_cg_held")
fig(SV, r"Each is " + NUM + r" thread and \d+ descriptor", CAP, IDLE, "threads_each")
fig(SV, r"thread and " + NUM + r" descriptor", CAP, IDLE, "fds_each")
fig(SV, r"had " + NUM + r" KB of a connection's figure in huge pages", CAP, IDLE, "kb_cg_anon_thp")
fig(SV, r"the seed took " + NUM + r" ms,", CAP, "seed:1000000", "seed_ms")
fig(SR, r"and " + NUM + r"\s+descriptors and \d+ threads", CAP, "tenants:empty:slope:1000-5000", "fds_each")
fig(SR, r"descriptors and " + NUM + r" threads", CAP, "tenants:empty:slope:1000-5000", "threads_each")
fig(SV, NUM + r" KB of it is the kernel's", CAP, IDLE, "kb_cg_kernel")
fig(SR, r"each is " + NUM + r" KB of memory, <a", CAP, IDLE, "kb_cg_held")
# the 99th percentile of a request at a request a second a connection, 30 s
fig(SV, r"was\s+" + NUM + r" ms at 100 connections", CAP, "connections:rate:100", "p99_us", 1000)
fig(SV, r"connections, " + NUM + r" ms at 1 000 and", CAP, "connections:rate:1000", "p99_us", 1000)
fig(SV, r"and " + NUM + r" ms at 10 000, the median", CAP, "connections:rate:10000", "p99_us", 1000)
fig(SV, r"took " + NUM + r" ms at 100, ", CAP, "connections:rate:100", "p50_us", 1000)
fig(SV, r"ms at 100, " + NUM + r" at 1 000 and", CAP, "connections:rate:1000", "p50_us", 1000)
fig(SV, r"at 1 000 and " + NUM + r" at\s+10 000", CAP, "connections:rate:10000", "p50_us", 1000)
# a seed of 1 000 000 rows
SEED = "seed:1000000"
fig(SV, r"a stream of " + NUM + r" MB in \d+ parts", CAP, SEED, "bytes", 1000000)
fig(SV, r"MB in " + NUM + r" parts", CAP, SEED, "parts")
fig(SV, r"went from\s+" + NUM + r" to [\d.]+ MiB", CAP, SEED, "base_hwm_kb", 1024)
fig(SV, r"went from\s+[\d.]+ to " + NUM + r" MiB", CAP, SEED, "after_hwm_kb", 1024)
fig(SV, r"peaking at " + NUM + r" MiB beside", CAP, SEED, "peak_anon_kb", 1024)
fig(SV, r"MiB beside " + NUM + r" at\s+rest", CAP, SEED, "base_anon_kb", 1024)
fig(SV, NUM + r" MiB of the high-water mark", CAP, SEED, "after_file_kb", 1024)
# a tenant of 1 000 rows by what it indexes: the container's charge, the
# engine's own count (what --max-memory reads), its file's mapped pages
for _kind, _label in (("empty", "no collection"), ("hash", "<code>@hash</code>"), ("sorted", "<code>@sorted</code>"),
                      ("text", "<code>@text</code>"), ("hnsw", "<code>@hnsw</code>, <code>vector&lt;32&gt;</code>")):
    for _metric, _skip in (("kb_cg_held", 0), ("kb_engine", 1), ("kb_file", 2)):
        fig(SR, rf'<td>{_label}</td>' + r'<td class="n">[\d.]+</td>' * _skip + rf'<td class="n">{NUM}</td>', CAP,
            f"tenants:{_kind}:slope:1000-5000", _metric)


# ---- ratios of two held figures, `(file, pattern, kind, over, under)`:
# `lead_pct` how far the first fact is ahead of the second in percent,
# `times` the first over the second (build.py's `ratio_facts`)
RATIOS = [
    (VP, r"where PostgreSQL leads,</b> by (\d+)% at one\s+client", "lead_pct",
     "ycsb:pg:buffered:C:1", "ycsb:server-docker:buffered:C:1"),
    (VP, r"and F by (\d+)%:", "lead_pct", "ycsb:pg:buffered:F:1", "ycsb:server-docker:buffered:F:1"),
    (VG, r"PGlite's files are about (\d+) times fennecdb's module", "times",
     "res:size|pglite_0.5.8:the_three|brotli_kb|1", "kb_br"),
    (YC, r"(\d+\.\d+) times the memory", "times", res(LM, LM_SIZE, "live", 1e9), res(LM, LM_SIZE, "limit", 1e9)),
]

# ---- what the sweep takes for a measured figure and is none:
# `(file, pattern, why)`, the pattern's group, or its whole match where it
# has none, the text excused. An entry that matches nothing, or whose
# figure a claim has since taken, fails the build like a stale claim.
NOT_MEASURED = []


def not_measured(files, pattern, why):
    for file in ((files,) if isinstance(files, str) else files):
        NOT_MEASURED.append((file, pattern, why))


VERSION = "a version of another program, not a figure of a run"
not_measured(RM, r"glibc (2\.38) and WebKitGTK", VERSION)
not_measured(RM, r"WebKitGTK (4\.1)\)", VERSION)
not_measured(RM, r"glibc (2\.34)\+", VERSION)
not_measured(RM, r"against Redis (7\.4),", VERSION)
not_measured(IX, r"Redis (7\.4) in Docker", VERSION)
not_measured(RM, r"OpenAPI (3\.1) document", VERSION)
not_measured(VS, r"SQLite (3\.53)[ ,]", VERSION)
not_measured(RM, r"asked for after 1 s doubling to 60 s",
             "what a replica does with a refused token, its schedule of asking again")
not_measured(RM, r"\[1 000 requests a second\]", "a limit an operator sets (--request-rate)")
not_measured(RM, r"\[32 bytes at least\]", "a limit: the least length of a token taken past loopback")
not_measured(RM, r"alike: 10 s from its first byte", "a limit: the time a request is read in")
not_measured(RM, r"never more than about (31) s of answered writes off the bucket",
             "a bound: a home in a bucket's lag bound (30 s) and its one-second tick, constants of the code")
not_measured(RM, r"a stop that waits up to (4) s for the bucket",
             "a limit: the time a home in a bucket's stop gives the bucket to catch up, a constant of the code")
not_measured("site/motion.js", r"waits twice the last, 5 s at most",
             "a limit: the longest a request refused for its token is made to wait (--auth-delay)")
SETTING = "a setting of the run beside it, not its result: "
not_measured(RM, r"network, 1 KB records", SETTING + "YCSB's record size")
not_measured(IX, r"records of 1 KB,", SETTING + "YCSB's record size")
not_measured(RM, r"at (50) Mbit\)", SETTING + "the rate of the link the seed was timed over")
not_measured(IX, r"a lease of 1 s<", SETTING + "the lease the failover was timed under")
not_measured(IX, r"<dd><b>(20) in [\d.]+", SETTING + "how many tenants were failed over")
MIX = "YCSB's definition of the workload, its share of reads or updates"
not_measured((BH, VP, VS), r"<td>B, (95)% reads", MIX)
not_measured((BH, VP, VS), r"<td>A, (50)% updates", MIX)
not_measured(VP, r"a filter keeping (1)%, ef 100", SETTING + "the share of the rows the filter keeps")
not_measured((VP, VS), r"[Ee]ach cell 30 s after a 5 s\s+warm-up", SETTING + "a cell's length and its warm-up")
not_measured(VP, r"<code>shared_buffers</code> 1 GB", SETTING + "PostgreSQL's configuration")
not_measured(VP, r"virtual\s+machine \(4 GB, 8 CPUs", SETTING + "the size of Docker's virtual machine")
not_measured(VS, r"with a 30 s busy timeout", SETTING + "SQLite's configuration")
not_measured(VS, r"(100)% branch coverage", "SQLite's own claim about its tests, cited beside it")
not_measured(VS, r"k1 = 1\.2 and\s+b = 0\.75", "FTS5's constants, as its documentation gives them")
not_measured(VG, r'"under 3MB gzipped"', "PGlite's own figure, quoted from the page linked beside it")
not_measured((VG, VS), r"[Aa] KB is 1 024 bytes", "the definition of the unit the table is in")
