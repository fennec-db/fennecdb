#!/usr/bin/env python3
"""Every FennecQL text the repository holds, parsed by this tree and by
another, and the texts a release's own parser read, by this tree:
`make fennecql-corpus BASE=origin/main`, `make fennecql-corpus
BASE=frozen` (docs/design/fennecql.md#the-corpus).

The rule it holds: no text that parsed reads as another statement, nor is
refused. A named statement is stored as its text and read again at every
open, its tree's digest held to the one stored
(docs/design/named-statements.md), so a text read otherwise would be an
API that changed under its callers; FennecQL is frozen through 1.x
(docs/design/compatibility.md).

The texts are harvested from the files git tracks:

- the docs' `<pre data-lang="fennecql">` and `"sql"` blocks, and every inline
  `<code>` that begins a statement (site/content);
- Markdown's ```fennecql and ```sql blocks, and every inline code span that
  begins a statement (docs/, README.md, every CLAUDE.md, each integration's);
- every string of the golden files and the sync's scenarios that begins a
  statement (integrations/*.json);
- every string literal of the Rust, JS, TS, Python, Go, C#, Swift, Kotlin
  and Dart sources that begins a statement, and every inline code span of
  their comments that does;
- each line of `integrations/fennecql-corpus/kinds.txt`, written by hand,
  at least five texts of every kind of statement and every SQL spelling the
  parser reads, and two of every SQL word it refuses by name.

A block is a text whole, and each of its lines that begins a statement a
text of its own. Each text is read by fennec-ql's `corpus` example with
`parse`, `parse_exact` and `stored_definition` -- as an open reads one --
each statement written as a word: a statement a named statement may hold,
and a definition, as its canonical tree's digest (`Definition::digest`);
any other as a hash of its form, its pretty `Debug` with every named field
of a struct holding an empty value left out. Either way a field added
since BASE that a text does not use moves nothing.

BASE is a git ref -- its tree built from `git archive` with this tree's
example copied in, both trees' texts read, and every corpus frozen in it
held to be in this checkout as it is there -- or the name of a corpus
frozen at a tag (`integrations/fennecql-corpus/<tag>.jsonl`): the texts the
tag's tree held, the list's and those of the corpora frozen before it, as
the tag's own parser read them, written once by `--freeze <tag>` and never
replaced. `frozen` is every one of them. The report counts the texts, by
kind, those whose reading changed and those refused now that parsed --
which must be none but those ACCEPTED names -- those the parser panics on,
those that parse now and were refused, and those refused in other words,
and prints every `same_meaning` an entry claims; and for each failing text
what changed, and its ACCEPTED entry ready to paste, every one of them
written to a file beside the builds.

    python3 tools/fennecql_corpus.py origin/main       # against a tree
    python3 tools/fennecql_corpus.py v0.2.0            # against the corpus frozen at it
    python3 tools/fennecql_corpus.py --frozen          # against every frozen corpus
    python3 tools/fennecql_corpus.py --freeze v1.0.0   # write a tag's corpus, by the tag's code
    python3 tools/fennecql_corpus.py --list            # the texts, as JSON lines

The builds go under `target/fennecql-corpus/`, or `$FENNECQL_CORPUS_TARGET`
(CI's, outside the directory its cache saves): this checkout's
`head-<its path's hash>`, a base commit's `base-<commit>`, a tag's
`freeze-<commit>`; the trees unpacked, `trees/<role>-<pid>`; a failure's
entries, `accepted-<BASE>.txt`.
"""

import collections
import difflib
import hashlib
import html
import io
import json
import os
import re
import shutil
import subprocess
import sys
import tarfile

ROOT = os.path.normpath(os.path.join(os.path.dirname(os.path.abspath(__file__)), ".."))
HOME_CARGO = os.path.expanduser("~/.cargo/bin/cargo")
CARGO = os.environ.get("CARGO") or (HOME_CARGO if os.path.exists(HOME_CARGO) else "cargo")
EXAMPLE = os.path.join("crates", "fennec-ql", "examples", "corpus.rs")
FROZEN = os.path.join("integrations", "fennecql-corpus")
# Written by hand, beside the frozen files: the kinds of statement the
# harvest holds few of, five texts each at least (`REQUIRED_KINDS`).
LISTED = "integrations/fennecql-corpus/kinds.txt"

# A change made on purpose, let through by its entry: one change of one
# text, named by the text as harvested and both readings -- `base` and
# `head`, each `[parse, parse_exact, stored_definition]` with a refusal's
# words written `err`, as a failure prints them ready to paste -- the pull
# request and why. An entry lets that change through and no other: a later
# change of the same text fails again, and an entry matching no difference
# approves nothing (it may stay, as the history of a change).
#
# Where a digest moves -- a `c`, `e` or `s` word read otherwise, or a
# definition's stored reading changed or refused, what an open marks broken
# -- and where a text a 1.x BASE read is refused, the entry also names the
# grammar epoch it raised `GRAMMAR_EPOCH` to, past BASE's: a major version
# (docs/design/compatibility.md#the-grammar-epoch), and the epoch's comment
# in crates/fennec-core/src/named.rs names its texts as 2 to 4 did. Against
# a 0.x BASE -- a 0.x tag's frozen corpus, or main before 1.0.0, its
# candidates among them (`major`) -- a refusal whose stored reading holds
# needs no epoch: 0.x promised nothing, nor does a candidate. Nor does a text
# read otherwise afresh whose stored reading holds: a definition made before
# keeps the reading its record's digest is of
# (`fennec_ql::recorded_definition`), which marks none broken. From 1.0.0 on
# there is no third reading to add, and it needs the epoch.
#
# A statement no definition holds read otherwise against a 1.x BASE -- a
# `d` word moved -- is either: the word hashes a tree's form, which moves
# where the tree changed shape and the meaning did not (a field renamed) as
# where the meaning changed (`drop collection if exists t` read without its
# `if exists`), and nothing here tells the two apart. So it passes with the
# epoch raised, as a moved digest does, or with `same_meaning`: why the
# statement means what it meant, a claim of its own -- never `why` -- which
# the summary prints, every one, for a reviewer to read. An empty one is
# refused (`entry_errors`). Against a 0.x BASE an entry alone is enough.
#
#   {"text": "get t where x < 1e400", "base": ["ok c...", "ok c...", "-"],
#    "head": ["err", "err", "-"], "pr": "#632",
#    "why": "an infinity, which JSON writes as null: refused now"}
#   {"text": "drop collection if exists t", "base": ["ok d...", "ok d...", "-"],
#    "head": ["ok d...", "ok d...", "-"], "pr": "#700", "why": "...",
#    "same_meaning": "`if_exists` renamed `exists`: the tree's field, read as before"}
ACCEPTED = [
    {"text": "put t {fs: [1e-400]}", "base": ["ok c4051d1fedcec68ee", "ok c05485bf748ced6ad", "-"], "head": ["err", "err", "-"], "pr": "#632", "why": "a number past a float's range, read before as an infinity or as 0: refused now naming the range"},
    {"text": "create statement big() as get t where x < 1e400 and y > -1e-400 select id", "base": ["ok s5aefe2bf1e46f4cf", "ok s5aefe2bf1e46f4cf", "ok s5aefe2bf1e46f4cf"], "head": ["err", "err", "ok s5aefe2bf1e46f4cf"], "pr": "#632", "why": "a number past a float's range, read before as an infinity or as 0: refused now naming the range; the stored definition reads as it did"},
    {"text": "create statement big() as get t where x < 1e400 select id", "base": ["ok s11545a8501530bd3", "ok s11545a8501530bd3", "ok s11545a8501530bd3"], "head": ["err", "err", "ok s11545a8501530bd3"], "pr": "#632", "why": "a number past a float's range, read before as an infinity or as 0: refused now naming the range; the stored definition reads as it did"},
    {"text": "create statement lists() public as insert t {xs: [1e-400, 1], ys: [2.5e999], z: -1e400}", "base": ["ok s67068334dc466c11", "ok s258f2c1294ef4ba2", "ok s67068334dc466c11"], "head": ["err", "err", "ok s67068334dc466c11"], "pr": "#632", "why": "a number past a float's range, read before as an infinity or as 0: refused now naming the range; the stored definition reads as it did"},
    {"text": "create statement q() as SELECT id FROM t ORDER BY v <#> '[1, 1e400]' LIMIT 2", "base": ["ok se3ae2fdcbd41a508", "ok se3ae2fdcbd41a508", "ok se3ae2fdcbd41a508"], "head": ["err", "err", "ok se3ae2fdcbd41a508"], "pr": "#632", "why": "a number past a float's range, read before as an infinity or as 0: refused now naming the range; the stored definition reads as it did"},
    {"text": "get t where x < 1e400", "base": ["ok cad014cb9665d33d1", "ok cad014cb9665d33d1", "-"], "head": ["err", "err", "-"], "pr": "#632", "why": "a number past a float's range, read before as an infinity or as 0: refused now naming the range"},
    {"text": "get t where x > -1e-400", "base": ["ok cc90141440e5b81dd", "ok cc90141440e5b81dd", "-"], "head": ["err", "err", "-"], "pr": "#632", "why": "a number past a float's range, read before as an infinity or as 0: refused now naming the range"},
    {"text": "put t {x: 2.5E+999}", "base": ["ok ca33cbe334e2c93d8", "ok ca33cbe334e2c93d8", "-"], "head": ["err", "err", "-"], "pr": "#632", "why": "a number past a float's range, read before as an infinity or as 0: refused now naming the range"},
    {"text": "put t {v: [0.5, 1e-999]}", "base": ["ok c0675610c35906d9c", "ok ce100a99b0dc7929e", "-"], "head": ["err", "err", "-"], "pr": "#632", "why": "a number past a float's range, read before as an infinity or as 0: refused now naming the range"},
    {"text": "get t near v [1, -1.8e308] limit 1", "base": ["ok c8ed5902faadf6532", "ok c44cb45bedaa3bc32", "-"], "head": ["err", "err", "-"], "pr": "#632", "why": "a number past a float's range, read before as an infinity or as 0: refused now naming the range"},
    {"text": "get t where x in [1, 1_0e400]", "base": ["ok c69d969548c1b9be4", "ok c69d969548c1b9be4", "-"], "head": ["err", "err", "-"], "pr": "#632", "why": "a number past a float's range, read before as an infinity or as 0: refused now naming the range"},
    {"text": "SELECT id FROM t ORDER BY v <#> '[1, 1e400]' LIMIT 2", "base": ["ok c37a5377a8c3da0a3", "ok c37a5377a8c3da0a3", "-"], "head": ["err", "err", "-"], "pr": "#632", "why": "a number past a float's range, read before as an infinity or as 0: refused now naming the range"},
    {"text": "put t {x: 1e400}", "base": ["ok ca33cbe334e2c93d8", "ok ca33cbe334e2c93d8", "-"], "head": ["err", "err", "-"], "pr": "#632", "why": "a number past a float's range, read before as an infinity or as 0: refused now naming the range"},
    {"text": "put t {x: -1e-400}", "base": ["ok c54855b06b0f291ae", "ok c54855b06b0f291ae", "-"], "head": ["err", "err", "-"], "pr": "#632", "why": "a number past a float's range, read before as an infinity or as 0: refused now naming the range"},
    {"text": "put t {xs: [0.5, 2e999]}", "base": ["ok cb849c38c41074a00", "ok cf71828d404f330a1", "-"], "head": ["err", "err", "-"], "pr": "#632", "why": "a number past a float's range, read before as an infinity or as 0: refused now naming the range"},
    {"text": "get t where x > 1e309", "base": ["ok c0b69f2627a9549bc", "ok c0b69f2627a9549bc", "-"], "head": ["err", "err", "-"], "pr": "#632", "why": "a number past a float's range, read before as an infinity or as 0: refused now naming the range"},
    {"text": "del docs where owner = $1 where id = $2", "base": ["ok c7b5ffe3befbddce3", "ok c7b5ffe3befbddce3", "-"], "head": ["err", "err", "-"], "pr": "#1014", "why": "written twice, the last of the two read before and the first dropped (an `order`'s keys added to it): refused now at the second; a stored definition reads as it did"},
    {"text": "get t where id in (get u where a = 1 select t where b = 2) limit 2", "base": ["ok c2ace8da0272fedea", "ok c2ace8da0272fedea", "-"], "head": ["err", "err", "-"], "pr": "#1014", "why": "written twice, the last of the two read before and the first dropped (an `order`'s keys added to it): refused now at the second; a stored definition reads as it did"},
    {"text": "select a in (get u where c = 1 where d = 2 select b) as z from t", "base": ["ok c7b3ca37c957e552b", "ok c7b3ca37c957e552b", "-"], "head": ["err", "err", "-"], "pr": "#1014", "why": "written twice, the last of the two read before and the first dropped (an `order`'s keys added to it): refused now at the second; a stored definition reads as it did"},
    {"text": "create collection t (v vector<3> @hnsw(cosine, m=8, l2))", "base": ["ok d75c66d5927a72242", "ok d75c66d5927a72242", "-"], "head": ["err", "err", "-"], "pr": "#1014", "why": "written twice, the last of the two read before and the first dropped (an `order`'s keys added to it): refused now at the second; a stored definition reads as it did"},
    {"text": "create index on t using hnsw (v vector_l2_ops) with (m = 8, M = 16)", "base": ["ok d411f5db42a70fbc5", "ok d411f5db42a70fbc5", "-"], "head": ["err", "err", "-"], "pr": "#1014", "why": "written twice, the last of the two read before and the first dropped (an `order`'s keys added to it): refused now at the second; a stored definition reads as it did"},
    {"text": "del t where owner = $1 where id = $2", "base": ["ok c276d73f61aa7f2cf", "ok c276d73f61aa7f2cf", "-"], "head": ["err", "err", "-"], "pr": "#1014", "why": "written twice, the last of the two read before and the first dropped (an `order`'s keys added to it): refused now at the second; a stored definition reads as it did"},
    {"text": "get t order a order b desc", "base": ["ok c45a262441375837b", "ok c45a262441375837b", "-"], "head": ["err", "err", "-"], "pr": "#1014", "why": "written twice, the last of the two read before and the first dropped (an `order`'s keys added to it): refused now at the second; a stored definition reads as it did"},
    {"text": "get t limit 5 limit 10", "base": ["ok c7052b2e01447f086", "ok c7052b2e01447f086", "-"], "head": ["err", "err", "-"], "pr": "#1014", "why": "written twice, the last of the two read before and the first dropped (an `order`'s keys added to it): refused now at the second; a stored definition reads as it did"},
    {"text": "get t where a = 1 where b = 2 limit 1 limit 5 select a select b", "base": ["ok c54f24ed293536900", "ok c54f24ed293536900", "-"], "head": ["err", "err", "-"], "pr": "#1014", "why": "written twice, the last of the two read before and the first dropped (an `order`'s keys added to it): refused now at the second; a stored definition reads as it did"},
    {"text": "del t where owner = 1 where id = 2 require 1 require 2", "base": ["ok c2118271e01fcbbbc", "ok c2118271e01fcbbbc", "-"], "head": ["err", "err", "-"], "pr": "#1014", "why": "written twice, the last of the two read before and the first dropped (an `order`'s keys added to it): refused now at the second; a stored definition reads as it did"},
    {"text": "get t select a order a order b desc", "base": ["ok c9e5fb9e381d61942", "ok c9e5fb9e381d61942", "-"], "head": ["err", "err", "-"], "pr": "#1014", "why": "written twice, the last of the two read before and the first dropped (an `order`'s keys added to it): refused now at the second; a stored definition reads as it did"},
    {"text": "get t select a near v [1, 0] ef 10 ef 20 limit 3", "base": ["ok c090d3b07d09ec9b1", "ok ccbdb4d4467c98fad", "-"], "head": ["err", "err", "-"], "pr": "#1014", "why": "written twice, the last of the two read before and the first dropped (an `order`'s keys added to it): refused now at the second; a stored definition reads as it did"},
    {"text": "get t select a lookup u on k select c where c = 1 where d = 2", "base": ["ok c58a8f85051506abc", "ok c58a8f85051506abc", "-"], "head": ["err", "err", "-"], "pr": "#1014", "why": "written twice, the last of the two read before and the first dropped (an `order`'s keys added to it): refused now at the second; a stored definition reads as it did"},
    {"text": "insert t {a: 1} returning a returning b", "base": ["ok c0050be83532f230a", "ok c0050be83532f230a", "-"], "head": ["err", "err", "-"], "pr": "#1014", "why": "written twice, the last of the two read before and the first dropped (an `order`'s keys added to it): refused now at the second; a stored definition reads as it did"},
    {"text": "put t {a: 7, a: 8}", "base": ["ok c3fe7bfb35d6bdfe0", "ok c3fe7bfb35d6bdfe0", "-"], "head": ["err", "err", "-"], "pr": "#1014", "why": "written twice, the last of the two read before and the first dropped (an `order`'s keys added to it): refused now at the second; a stored definition reads as it did"},
    {"text": "insert t {a: 1}, {b: 2, c: 3, b: 4}", "base": ["ok cd88534e6942731e5", "ok cd88534e6942731e5", "-"], "head": ["err", "err", "-"], "pr": "#1014", "why": "written twice, the last of the two read before and the first dropped (an `order`'s keys added to it): refused now at the second; a stored definition reads as it did"},
    {"text": "set t {w: w + 1, w: w + 5} where id = 1", "base": ["ok c2c94409f689264d1", "ok c2c94409f689264d1", "-"], "head": ["err", "err", "-"], "pr": "#1014", "why": "written twice, the last of the two read before and the first dropped (an `order`'s keys added to it): refused now at the second; a stored definition reads as it did"},
    {"text": "put t {id: 9, \"id\": 10}", "base": ["ok c5c7635ba108af099", "ok c5c7635ba108af099", "-"], "head": ["err", "err", "-"], "pr": "#1014", "why": "written twice, the last of the two read before and the first dropped (an `order`'s keys added to it): refused now at the second; a stored definition reads as it did"},
    {"text": "put t {j.k: 1, j.k: 2}", "base": ["ok cd44fcea444b88d30", "ok cd44fcea444b88d30", "-"], "head": ["err", "err", "-"], "pr": "#1014", "why": "written twice, the last of the two read before and the first dropped (an `order`'s keys added to it): refused now at the second; a stored definition reads as it did"},
    {"text": "put t {j.k: 1, j: {k: 2}}", "base": ["ok c061b1e7acee8f568", "ok c061b1e7acee8f568", "-"], "head": ["err", "err", "-"], "pr": "#1014", "why": "written twice, the last of the two read before and the first dropped (an `order`'s keys added to it): refused now at the second; a stored definition reads as it did"},
    {"text": "set t {j.k.l: 1, a: 1, j.k: null}", "base": ["ok cafc6a770b57a853a", "ok cafc6a770b57a853a", "-"], "head": ["err", "err", "-"], "pr": "#1014", "why": "written twice, the last of the two read before and the first dropped (an `order`'s keys added to it): refused now at the second; a stored definition reads as it did"},
    {"text": "insert t {a: 1} if absent else set {b: 1, b: 2}", "base": ["ok c942ef49f050d47b1", "ok c942ef49f050d47b1", "-"], "head": ["err", "err", "-"], "pr": "#1014", "why": "written twice, the last of the two read before and the first dropped (an `order`'s keys added to it): refused now at the second; a stored definition reads as it did"},
    {"text": "update t set a = 1, b = 2, a = 3", "base": ["ok cfff7640482095334", "ok cfff7640482095334", "-"], "head": ["err", "err", "-"], "pr": "#1014", "why": "written twice, the last of the two read before and the first dropped (an `order`'s keys added to it): refused now at the second; a stored definition reads as it did"},
    {"text": "update t set j.k = 1, j = null", "base": ["ok cd45ace8e267dc972", "ok cd45ace8e267dc972", "-"], "head": ["err", "err", "-"], "pr": "#1014", "why": "written twice, the last of the two read before and the first dropped (an `order`'s keys added to it): refused now at the second; a stored definition reads as it did"},
    {"text": "insert into t (a, b, a) values (1, 2, 3)", "base": ["ok c3dd15b2efb5f6a02", "ok c3dd15b2efb5f6a02", "-"], "head": ["err", "err", "-"], "pr": "#1014", "why": "written twice, the last of the two read before and the first dropped (an `order`'s keys added to it): refused now at the second; a stored definition reads as it did"},
    {"text": "insert into t (a) values (1) on conflict (a) do update set b = 1, b = excluded.b", "base": ["ok cd33f86f9e9a58d01", "ok cd33f86f9e9a58d01", "-"], "head": ["err", "err", "-"], "pr": "#1014", "why": "written twice, the last of the two read before and the first dropped (an `order`'s keys added to it): refused now at the second; a stored definition reads as it did"},
    {"text": "insert into t values {a: 1, a: 2}", "base": ["ok c6da0b48953f6e365", "ok c6da0b48953f6e365", "-"], "head": ["err", "err", "-"], "pr": "#1014", "why": "written twice, the last of the two read before and the first dropped (an `order`'s keys added to it): refused now at the second; a stored definition reads as it did"},
    {"text": "create table t (id text, id int primary key, a int)", "base": ["ok d8c4aa6c1e6aa37c7", "ok d8c4aa6c1e6aa37c7", "-"], "head": ["err", "err", "-"], "pr": "#1014", "why": "written twice, the last of the two read before and the first dropped (an `order`'s keys added to it): refused now at the second; a stored definition reads as it did"},
    {"text": "create table t (a text collate und collate tr)", "base": ["ok d1947136966b6cbca", "ok d1947136966b6cbca", "-"], "head": ["err", "err", "-"], "pr": "#1014", "why": "written twice, the last of the two read before and the first dropped (an `order`'s keys added to it): refused now at the second; a stored definition reads as it did"},
    {"text": "create table t (a text collate tr collate \"C\")", "base": ["ok d1947136966b6cbca", "ok d1947136966b6cbca", "-"], "head": ["err", "err", "-"], "pr": "#1014", "why": "written twice, the last of the two read before and the first dropped (an `order`'s keys added to it): refused now at the second; a stored definition reads as it did"},
    {"text": "create table t (a int not null null)", "base": ["ok dc97ac17cb2d86692", "ok dc97ac17cb2d86692", "-"], "head": ["err", "err", "-"], "pr": "#1014", "why": "written twice, the last of the two read before and the first dropped (an `order`'s keys added to it): refused now at the second; a stored definition reads as it did"},
    {"text": "create table t (a int null unique not null, b int)", "base": ["ok d1bf7b68cf5925022", "ok d1bf7b68cf5925022", "-"], "head": ["err", "err", "-"], "pr": "#1014", "why": "written twice, the last of the two read before and the first dropped (an `order`'s keys added to it): refused now at the second; a stored definition reads as it did"},
    {"text": "set c {w: w + 1, w: w + 5}", "base": ["ok c086f955f3bc06dc1", "ok c086f955f3bc06dc1", "-"], "head": ["err", "err", "-"], "pr": "#1014", "why": "written twice, the last of the two read before and the first dropped (an `order`'s keys added to it): refused now at the second; a stored definition reads as it did"},
    {"text": "update t set a = 1, a = 2", "base": ["ok c1e0c0f80a7936c46", "ok c1e0c0f80a7936c46", "-"], "head": ["err", "err", "-"], "pr": "#1014", "why": "written twice, the last of the two read before and the first dropped (an `order`'s keys added to it): refused now at the second; a stored definition reads as it did"},
    {"text": "del notes where owner = 1 where id = 2", "base": ["ok ce97bc901c702dc73", "ok ce97bc901c702dc73", "-"], "head": ["err", "err", "-"], "pr": "#1014", "why": "written twice, the last of the two read before and the first dropped (an `order`'s keys added to it): refused now at the second; a stored definition reads as it did"},
    {"text": "del notes where owner = 1 where id =\n    2", "base": ["ok ce97bc901c702dc73", "ok ce97bc901c702dc73", "-"], "head": ["err", "err", "-"], "pr": "#1014", "why": "written twice, the last of the two read before and the first dropped (an `order`'s keys added to it): refused now at the second; a stored definition reads as it did"},
    {"text": "set notes {n: n + 1,\n    n: n + 5}", "base": ["ok c2a33d233a168655e", "ok c2a33d233a168655e", "-"], "head": ["err", "err", "-"], "pr": "#1014", "why": "written twice, the last of the two read before and the first dropped (an `order`'s keys added to it): refused now at the second; a stored definition reads as it did"},
    {"text": "create statement put_far($n int = 1e300) public as insert t {n: $n}", "base": ["ok sb950e4def261b48c", "ok sb950e4def261b48c", "ok sb950e4def261b48c"], "head": ["err", "err", "ok sb950e4def261b48c"], "pr": "#1021", "why": "a parameter's default its type does not take was refused by the call that left it out: refused now as it is defined; a stored definition reads as it did"},
    {"text": "get t select count(*) where id = 1 and {}", "base": ["ok c9becf74aa7c0c7be", "ok c9becf74aa7c0c7be", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a value alone where a test stands held for every row, but for 0, `\"\"` and what is empty: refused now"},
    {"text": "get t select m, count(distinct s) as c group by m having {}", "base": ["ok cb9ddf50af595986b", "ok cb9ddf50af595986b", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a value alone where a test stands held for every row, but for 0, `\"\"` and what is empty: refused now"},
    {"text": "get x where {} order id", "base": ["ok c44fab95ebfc85105", "ok c44fab95ebfc85105", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a value alone where a test stands held for every row, but for 0, `\"\"` and what is empty: refused now"},
    {"text": "get x where not ({}) order id", "base": ["ok c60ee90f731938307", "ok c60ee90f731938307", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a value alone where a test stands held for every row, but for 0, `\"\"` and what is empty: refused now"},
    {"text": "get t where {}", "base": ["ok cdb876995b4aecd02", "ok cdb876995b4aecd02", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a value alone where a test stands held for every row, but for 0, `\"\"` and what is empty: refused now"},
    {"text": "get a where {}", "base": ["ok cee3468a27e6ac802", "ok cee3468a27e6ac802", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a value alone where a test stands held for every row, but for 0, `\"\"` and what is empty: refused now"},
    {"text": "get a where ({})", "base": ["ok cee3468a27e6ac802", "ok cee3468a27e6ac802", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a value alone where a test stands held for every row, but for 0, `\"\"` and what is empty: refused now"},
    {"text": "del t where b = \"y\" or \"z\"", "base": ["ok c8f16a635218db0a7", "ok c8f16a635218db0a7", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a value alone where a test stands held for every row, but for 0, `\"\"` and what is empty: refused now"},
    {"text": "del t where $2 and b = 1", "base": ["ok c825526590ed3187f", "ok c825526590ed3187f", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a value alone where a test stands held for every row, but for 0, `\"\"` and what is empty: refused now"},
    {"text": "create statement s($role text) check $role = 'admin' or 'editor' as get t select a", "base": ["ok scd99763203cefadd", "ok scd99763203cefadd", "ok scd99763203cefadd"], "head": ["err", "err", "ok scd99763203cefadd"], "pr": "#1021", "why": "a value alone where a test stands held for every row, but for 0, `\"\"` and what is empty: refused now; a stored definition reads as it did"},
    {"text": "get t where 1", "base": ["ok ce7b5836d9ba521bb", "ok ce7b5836d9ba521bb", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a value alone where a test stands held for every row, but for 0, `\"\"` and what is empty: refused now"},
    {"text": "get t where a = 1 or $2", "base": ["ok cd09f0aeeca12297d", "ok cd09f0aeeca12297d", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a value alone where a test stands held for every row, but for 0, `\"\"` and what is empty: refused now"},
    {"text": "get t where not a + 1", "base": ["ok c35b0a10756170622", "ok c35b0a10756170622", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a value alone where a test stands held for every row, but for 0, `\"\"` and what is empty: refused now"},
    {"text": "get t select a order $1", "base": ["ok cc20f6e090bbd331f", "ok cc20f6e090bbd331f", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a value alone as a key, the same in every row, ordered nothing: refused now"},
    {"text": "get t order by 1", "base": ["ok c491bd6533245c5a0", "ok c491bd6533245c5a0", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a number after `by` was a key the same in every row, and names an item of the list now: refused where there is no list or no such item"},
    {"text": "select count(*) from t limit 1", "base": ["ok c8dc8f16473e82feb", "ok c8dc8f16473e82feb", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a page beside SQL's one row of an aggregate picked the rows it folds, where SQL pages the row: refused now"},
    {"text": "del docs where j #>> '{k}' = 'x'", "base": ["ok cd3bd6f1c66fc0c0a", "ok cd3bd6f1c66fc0c0a", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "PostgreSQL's `#>` and `#>>` began a comment, and the rest of the line was lost: refused now, naming the path"},
    {"text": "del docs where a #>> '1' = 'x'", "base": ["ok c4a6342480f1405d9", "ok c4a6342480f1405d9", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "PostgreSQL's `#>` and `#>>` began a comment, and the rest of the line was lost: refused now, naming the path"},
    {"text": "del t order by 1 desc limit 1", "base": ["ok cbd3b81d89e9d1b1f", "ok cbd3b81d89e9d1b1f", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a number after `by` was a key the same in every row, and names an item of the list now: refused where there is no list or no such item"},
    {"text": "select a order by 1 desc", "base": ["ok c439bc6b76f59347b", "ok c439bc6b76f59347b", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a number after `by` was a key the same in every row, and names an item of the list now: refused where there is no list or no such item"},
    {"text": "select a order by 2", "base": ["ok c0c386560ce0c8efd", "ok c0c386560ce0c8efd", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a number after `by` was a key the same in every row, and names an item of the list now: refused where there is no list or no such item"},
    {"text": "select a order by 0", "base": ["ok ce12006b4ff2b40af", "ok ce12006b4ff2b40af", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a number after `by` was a key the same in every row, and names an item of the list now: refused where there is no list or no such item"},
    {"text": "select count(*) from docs limit 1", "base": ["ok c278b2f233e0c4e33", "ok c278b2f233e0c4e33", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a page beside SQL's one row of an aggregate picked the rows it folds, where SQL pages the row: refused now"},
    {"text": "select a from docs where a = (select max(a) from docs limit 1)", "base": ["ok cc7ee5cd2a2866ff0", "ok cc7ee5cd2a2866ff0", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a page beside SQL's one row of an aggregate picked the rows it folds, where SQL pages the row: refused now"},
    {"text": "select a lookup u on t_id lookup w on id = w_id select j.*", "base": ["ok c5f65f036e936c58a", "ok c5f65f036e936c58a", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "`j.*` was the path of a key `*`, a column of nulls or a member of that name: refused now but as a JOIN's `o.*`"},
    {"text": "select t.* from t", "base": ["ok c849c7cbdec885073", "ok c849c7cbdec885073", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "`j.*` was the path of a key `*`, a column of nulls or a member of that name: refused now but as a JOIN's `o.*`"},
    {"text": "select o.* every, a from t o", "base": ["ok c59a7c4eb7065524f", "ok c59a7c4eb7065524f", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "`j.*` was the path of a key `*`, a column of nulls or a member of that name: refused now but as a JOIN's `o.*`"},
    {"text": "select o.j.* from t o join u on u.id = o.a", "base": ["ok ce5169e717aeafe7c", "ok ce5169e717aeafe7c", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "`j.*` was the path of a key `*`, a column of nulls or a member of that name: refused now but as a JOIN's `o.*`"},
    {"text": "select o.* as every from t o join u on u.id = o.a", "base": ["ok c966cc72a0b0256d4", "ok c966cc72a0b0256d4", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "`j.*` was the path of a key `*`, a column of nulls or a member of that name: refused now but as a JOIN's `o.*`"},
    {"text": "set t {a: 1} returning j.*", "base": ["ok cdc49819acbf44546", "ok cdc49819acbf44546", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "`j.*` was the path of a key `*`, a column of nulls or a member of that name: refused now but as a JOIN's `o.*`"},
    {"text": "insert t {a: j.*}", "base": ["ok c038c1fc133c586db", "ok c038c1fc133c586db", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "`j.*` was the path of a key `*`, a column of nulls or a member of that name: refused now but as a JOIN's `o.*`"},
    {"text": "update t set j.* = 0", "base": ["ok cf5e241a0ea34bac9", "ok cf5e241a0ea34bac9", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "`j.*` was the path of a key `*`, a column of nulls or a member of that name: refused now but as a JOIN's `o.*`"},
    {"text": "create index on t (j.*) @hash", "base": ["ok dd1361e58d023544f", "ok dd1361e58d023544f", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "`j.*` was the path of a key `*`, a column of nulls or a member of that name: refused now but as a JOIN's `o.*`"},
    {"text": "put t {j.*: 5}", "base": ["ok ccaade0f6d1e4eba6", "ok ccaade0f6d1e4eba6", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "`j.*` was the path of a key `*`, a column of nulls or a member of that name: refused now but as a JOIN's `o.*`"},
    {"text": "set t {a: 1, j.*: 0} where a = 1", "base": ["ok c994cde9c01371b1c", "ok c994cde9c01371b1c", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "`j.*` was the path of a key `*`, a column of nulls or a member of that name: refused now but as a JOIN's `o.*`"},
    {"text": "create collection \"\" (a int)", "base": ["ok d90872ce07193a420", "ok d90872ce07193a420", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a collection with an empty name, which no route and no policy names: refused now, and one a file holds opens"},
    {"text": "create table \"\" (a int)", "base": ["ok d90872ce07193a420", "ok d90872ce07193a420", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a collection with an empty name, which no route and no policy names: refused now, and one a file holds opens"},
    {"text": "get t where a = 1 or 2 select a", "base": ["ok cd54e3dd50594baa1", "ok cd54e3dd50594baa1", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a value alone where a test stands held for every row, but for 0, `\"\"` and what is empty: refused now"},
    {"text": "del t where 'a = 1'", "base": ["ok c9f8a0f04490de933", "ok c9f8a0f04490de933", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a value alone where a test stands held for every row, but for 0, `\"\"` and what is empty: refused now"},
    {"text": "get t select a order 'a'", "base": ["ok c1e6b7cb3f54ce77d", "ok c1e6b7cb3f54ce77d", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a value alone as a key, the same in every row, ordered nothing: refused now"},
    {"text": "get t select count(*) as n group $1", "base": ["ok ccc7ec3ed129d471f", "ok ccc7ec3ed129d471f", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a value alone as a key, the same in every row, ordered nothing: refused now"},
    {"text": "get t where a = 2026-01-01 select a", "base": ["ok cd97c6f7911a13383", "ok cd97c6f7911a13383", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a date with no quotes was two subtractions, 2024: refused now, naming the quotes"},
    {"text": "get t where a = '\\u00e9\\d' select a", "base": ["ok c01810381bb9edbf6", "ok c01810381bb9edbf6", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a letter after a `\\` was the letter: JSON's escapes are read now and any other is refused"},
    {"text": "get t select a where j #>> '{k}' = 'x'\n order a", "base": ["ok c34f9c5c568bea504", "ok c34f9c5c568bea504", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "PostgreSQL's `#>` and `#>>` began a comment, and the rest of the line was lost: refused now, naming the path"},
    {"text": "get t select a where j #>> '{k}' = 'x'", "base": ["ok c755f8727ad06b20b", "ok c755f8727ad06b20b", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "PostgreSQL's `#>` and `#>>` began a comment, and the rest of the line was lost: refused now, naming the path"},
    {"text": "get t select bucket(at, 1M) as m", "base": ["ok cc42c028637f1ce23", "ok cc42c028637f1ce23", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a capital `M`, a month to whoever writes one, was a minute: refused now"},
    {"text": "get t select j.*, a, j.* as b", "base": ["ok cf3fb90423ca62036", "ok cf3fb90423ca62036", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "`j.*` was the path of a key `*`, a column of nulls or a member of that name: refused now but as a JOIN's `o.*`"},
    {"text": "get t where j.* = 1 order j.* select a", "base": ["ok c7f5c65b26407f6cb", "ok c7f5c65b26407f6cb", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "`j.*` was the path of a key `*`, a column of nulls or a member of that name: refused now but as a JOIN's `o.*`"},
    {"text": "set t {j.*: 1} where a = 1", "base": ["ok c57b4e13520ad74c0", "ok c57b4e13520ad74c0", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "`j.*` was the path of a key `*`, a column of nulls or a member of that name: refused now but as a JOIN's `o.*`"},
    {"text": "create statement s($p int = 'x') as get t where a = $p select a", "base": ["ok sfdf8abfd354b6894", "ok sfdf8abfd354b6894", "ok sfdf8abfd354b6894"], "head": ["err", "err", "ok sfdf8abfd354b6894"], "pr": "#1021", "why": "a parameter's default its type does not take was refused by the call that left it out: refused now as it is defined; a stored definition reads as it did"},
    {"text": "create statement s($p text) check $p = 'a' or 'b' as get t select a", "base": ["ok sdf3e01635a6f9acc", "ok sdf3e01635a6f9acc", "ok sdf3e01635a6f9acc"], "head": ["err", "err", "ok sdf3e01635a6f9acc"], "pr": "#1021", "why": "a value alone where a test stands held for every row, but for 0, `\"\"` and what is empty: refused now; a stored definition reads as it did"},
    {"text": "create statement s($p text) check $p as get t select a", "base": ["ok sb659c17de3b7b3c1", "ok sb659c17de3b7b3c1", "ok sb659c17de3b7b3c1"], "head": ["err", "err", "ok sb659c17de3b7b3c1"], "pr": "#1021", "why": "a value alone where a test stands held for every row, but for 0, `\"\"` and what is empty: refused now; a stored definition reads as it did"},
    {"text": "create statement s every 1M as del t where a = 1", "base": ["ok sfb49e7c455c525d9", "ok sfb49e7c455c525d9", "ok sfb49e7c455c525d9"], "head": ["err", "err", "ok sfb49e7c455c525d9"], "pr": "#1021", "why": "a capital `M`, a month to whoever writes one, was a minute: refused now; a stored definition reads as it did"},
    {"text": "create statement s after insert t where 'x' as insert u {a: 1}", "base": ["ok s5d6d8a698275ba4b", "ok s5d6d8a698275ba4b", "ok s5d6d8a698275ba4b"], "head": ["err", "err", "ok s5d6d8a698275ba4b"], "pr": "#1021", "why": "a value alone where a test stands held for every row, but for 0, `\"\"` and what is empty: refused now; a stored definition reads as it did"},
    {"text": "create statement s on hook h where 'x' as insert u {a: 1}", "base": ["ok sb35e8135afe425b6", "ok sb35e8135afe425b6", "ok sb35e8135afe425b6"], "head": ["err", "err", "ok sb35e8135afe425b6"], "pr": "#1021", "why": "a value alone where a test stands held for every row, but for 0, `\"\"` and what is empty: refused now; a stored definition reads as it did"},
    {"text": "get tasks where {} select priority", "base": ["ok c3c93bb3f95c0218f", "ok c3c93bb3f95c0218f", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a value alone where a test stands held for every row, but for 0, `\"\"` and what is empty: refused now"},
    {"text": "del tasks where {}", "base": ["ok c747560e1dde84a25", "ok c747560e1dde84a25", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a value alone where a test stands held for every row, but for 0, `\"\"` and what is empty: refused now"},
    {"text": "del t where b = 'y' or 'z'", "base": ["ok c8f16a635218db0a7", "ok c8f16a635218db0a7", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a value alone where a test stands held for every row, but for 0, `\"\"` and what is empty: refused now"},
    {"text": "del docs order 'a' desc limit 1", "base": ["ok c9ced9754938c6366", "ok c9ced9754938c6366", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a value alone as a key, the same in every row, ordered nothing: refused now"},
    {"text": "create table t (email text nocase)", "base": ["ok d884cc29b905563f4", "ok d884cc29b905563f4", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a word that is no type's was read as a part of the column's type, its rule lost: refused now"},
    {"text": "CREATE TABLE t (email text uniqe)", "base": ["ok d884cc29b905563f4", "ok d884cc29b905563f4", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a word that is no type's was read as a part of the column's type, its rule lost: refused now"},
    {"text": "SELECT * FROM t WHERE k = 'a' OR 'b'", "base": ["ok cad4c1b0ba4609e6e", "ok cad4c1b0ba4609e6e", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a value alone where a test stands held for every row, but for 0, `\"\"` and what is empty: refused now"},
    {"text": "SELECT * FROM t WHERE at >= 2026-01-01", "base": ["ok cec7c3a68d280a46a", "ok cec7c3a68d280a46a", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a date with no quotes was two subtractions, 2024: refused now, naming the quotes"},
    {"text": "SELECT count(*) FROM t LIMIT 1", "base": ["ok c8dc8f16473e82feb", "ok c8dc8f16473e82feb", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a page beside SQL's one row of an aggregate picked the rows it folds, where SQL pages the row: refused now"},
    {"text": "SELECT * FROM t ORDER BY $1", "base": ["ok cabe4ed79a4858ff4", "ok cabe4ed79a4858ff4", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a value alone as a key, the same in every row, ordered nothing: refused now"},
    {"text": "create statement put_n($n int) public as insert t {n: $n};\n         create statement put_far($n int = 1e300) public as insert t {n: $n}", "base": ["ok s998a1321084cbe9f sb950e4def261b48c", "ok s998a1321084cbe9f sb950e4def261b48c", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a parameter's default its type does not take was refused by the call that left it out: refused now as it is defined"},
    {"text": "CREATE OR REPLACE STATEMENT lapse_holds EVERY 1M -- each minute\n  COMMENT \"Lapses each hold whose time is up, a thousand a minute\"\nAS BEGIN UPDATE holds SET state = 'lapsed', lapsed_at = now()\n   WHERE (state = 'held') AND until < now() ORDER BY until LIMIT 1000; END", "base": ["ok sb974f80158c81744r", "ok sb974f80158c81744r", "ok sb974f80158c81744r"], "head": ["err", "err", "ok sb974f80158c81744r"], "pr": "#1021", "why": "a capital `M`, a month to whoever writes one, was a minute: refused now; a stored definition reads as it did"},
    {"text": "del notes where 'topic = 1'", "base": ["ok c06fc8dfd9e6399c3", "ok c06fc8dfd9e6399c3", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a value alone where a test stands held for every row, but for 0, `\"\"` and what is empty: refused now"},
    {"text": "get notes where topic = 1 or 2", "base": ["ok cc6b8c5d183bedcf9", "ok cc6b8c5d183bedcf9", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a value alone where a test stands held for every row, but for 0, `\"\"` and what is empty: refused now"},
    {"text": "del notes order by 'topic' limit 1", "base": ["ok c226a154f415113da", "ok c226a154f415113da", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a value alone as a key, the same in every row, ordered nothing: refused now"},
    {"text": "get notes order by 'topic'", "base": ["ok c3c7d27d4a36d059b", "ok c3c7d27d4a36d059b", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a value alone as a key, the same in every row, ordered nothing: refused now"},
    {"text": "select count(*) from notes limit 1", "base": ["ok cda71dd8dd7307234", "ok cda71dd8dd7307234", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a page beside SQL's one row of an aggregate picked the rows it folds, where SQL pages the row: refused now"},
    {"text": "put notes {posted: 2026-01-01}", "base": ["ok cbaa3cff72af2dc00", "ok cbaa3cff72af2dc00", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a date with no quotes was two subtractions, 2024: refused now, naming the quotes"},
    {"text": "put notes {body: 'C:\\Users'}", "base": ["ok c74bd0377f431178c", "ok c74bd0377f431178c", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a letter after a `\\` was the letter: JSON's escapes are read now and any other is refused"},
    {"text": "get notes where 3", "base": ["ok c8c0404692dd35399", "ok c8c0404692dd35399", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a value alone where a test stands held for every row, but for 0, `\"\"` and what is empty: refused now"},
    {"text": "del notes where 'a = 1'", "base": ["ok c72cdd37b00d84446", "ok c72cdd37b00d84446", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a value alone where a test stands held for every row, but for 0, `\"\"` and what is empty: refused now"},
    {"text": "get notes where 0", "base": ["ok c3a16202ac9cde813", "ok c3a16202ac9cde813", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a value alone where a test stands held for every row, but for 0, `\"\"` and what is empty: refused now"},
    {"text": "get notes where a = 1 or 'z'", "base": ["ok ca96aae9da2cb8a48", "ok ca96aae9da2cb8a48", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a value alone where a test stands held for every row, but for 0, `\"\"` and what is empty: refused now"},
    {"text": "get notes order by 'a'", "base": ["ok c1e3604d911def7ef", "ok c1e3604d911def7ef", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a value alone as a key, the same in every row, ordered nothing: refused now"},
    {"text": "get notes order by 1", "base": ["ok c193b831d0f1939b3", "ok c193b831d0f1939b3", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a number after `by` was a key the same in every row, and names an item of the list now: refused where there is no list or no such item"},
    {"text": "del notes order by 1", "base": ["ok c13c819359727e8e5", "ok c13c819359727e8e5", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a number after `by` was a key the same in every row, and names an item of the list now: refused where there is no list or no such item"},
    {"text": "create table u (email text uniqe)", "base": ["ok d925b4372e92067d3", "ok d925b4372e92067d3", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a word that is no type's was read as a part of the column's type, its rule lost: refused now"},
    {"text": "get t where a = 1 or 'z'", "base": ["ok ce0ea06660ae2f419", "ok ce0ea06660ae2f419", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a value alone where a test stands held for every row, but for 0, `\"\"` and what is empty: refused now"},
    {"text": "insert t {at: 2026-01-01}", "base": ["ok c3b62f2c82fd707f3", "ok c3b62f2c82fd707f3", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a date with no quotes was two subtractions, 2024: refused now, naming the quotes"},
    {"text": "insert t {b: 'C:\\Users'}", "base": ["ok c7d6b97025cfdf05c", "ok c7d6b97025cfdf05c", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a letter after a `\\` was the letter: JSON's escapes are read now and any other is refused"},
    {"text": "get t where b = 'ş\\d' and c = 'x'", "base": ["ok c203f587475c0b62c", "ok c203f587475c0b62c", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a letter after a `\\` was the letter: JSON's escapes are read now and any other is refused"},
    {"text": "del t\nwhere at < 2026-01-01", "base": ["ok c6e7627448ec0c28b", "ok c6e7627448ec0c28b", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a date with no quotes was two subtractions, 2024: refused now, naming the quotes"},
    {"text": "del t where j #>> '{k}' = 'x'", "base": ["ok c03c88c6e4beaff05", "ok c03c88c6e4beaff05", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "PostgreSQL's `#>` and `#>>` began a comment, and the rest of the line was lost: refused now, naming the path"},
    {"text": "get t; del t where j#>>'{k}' = 'x'", "base": ["ok c0d0d7db3cb16bb57 c03c88c6e4beaff05", "ok c0d0d7db3cb16bb57 c03c88c6e4beaff05", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "PostgreSQL's `#>` and `#>>` began a comment, and the rest of the line was lost: refused now, naming the path"},
    {"text": "update t set j = j #- '{k}' where id = 1", "base": ["ok cb66c08c04ca7a57f", "ok cb66c08c04ca7a57f", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "PostgreSQL's `#-` before a path began a comment, and the rest of the line was lost: refused now, naming the path"},
    {"text": "del docs where a #- '{k}' = '{}'", "base": ["ok c4a6342480f1405d9", "ok c4a6342480f1405d9", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "PostgreSQL's `#-` before a path began a comment, and the rest of the line was lost: refused now, naming the path"},
    {"text": "get docs #- 'a text", "base": ["ok cd3706dc93ac0a2aa", "ok cd3706dc93ac0a2aa", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "PostgreSQL's `#-` before a path began a comment, and the rest of the line was lost: refused now, naming the path"},
    {"text": "get t lookup u on t_id select count(*) group by 1", "base": ["ok c475708f44405d7d2", "ok c475708f44405d7d2", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a value alone as a key, the same in every row, ordered nothing: refused now"},
    {"text": "select distinct doc from kids order by n", "base": ["ok cf91d2b69742a203a", "ok cf91d2b69742a203a", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a key the list of a `distinct` does not name was the engine's to refuse, as it ran: refused now as it is read"},
    {"text": "del docs order 1 desc limit 1", "base": ["ok c73dc6856b18c3dc4", "ok c73dc6856b18c3dc4", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a number with no `by` as a key, the same in every row, ordered nothing: refused now, naming `by` where the list has such an item"},
    {"text": "get t where b like '50\\%'", "base": ["ok ce94889de9e02c7e8", "ok ce94889de9e02c7e8", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "PostgreSQL's `\\%` and `\\_` in a pattern lost their `\\` and were its `%` and `_`: refused now, naming `escape`"},
    {"text": "del t where b not like '%\\%%'", "base": ["ok c1d018dfd11265756", "ok c1d018dfd11265756", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "PostgreSQL's `\\%` and `\\_` in a pattern lost their `\\` and were its `%` and `_`: refused now, naming `escape`"},
    {"text": "get t where b ilike \"a\\_b\"", "base": ["ok cab9765e9d1607716", "ok cab9765e9d1607716", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "PostgreSQL's `\\%` and `\\_` in a pattern lost their `\\` and were its `%` and `_`: refused now, naming `escape`"},
    {"text": "get t where b = 'a\\_b'", "base": ["ok c2310fdf45bd7473b", "ok c2310fdf45bd7473b", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "PostgreSQL's `\\%` and `\\_` in a pattern lost their `\\` and were its `%` and `_`: refused now, naming `escape`"},
    {"text": "insert t {b: 'a\\_b'}", "base": ["ok cb98ef0e218a5a614", "ok cb98ef0e218a5a614", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "PostgreSQL's `\\%` and `\\_` in a pattern lost their `\\` and were its `%` and `_`: refused now, naming `escape`"},
    {"text": "del t order 1 desc limit 1", "base": ["ok cbd3b81d89e9d1b1f", "ok cbd3b81d89e9d1b1f", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a number with no `by` as a key, the same in every row, ordered nothing: refused now, naming `by` where the list has such an item"},
    {"text": "set t {a: 1} order 1 limit 1", "base": ["ok c25e4f58fac859381", "ok c25e4f58fac859381", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a number with no `by` as a key, the same in every row, ordered nothing: refused now, naming `by` where the list has such an item"},
    {"text": "get t order 1", "base": ["ok c491bd6533245c5a0", "ok c491bd6533245c5a0", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a number with no `by` as a key, the same in every row, ordered nothing: refused now, naming `by` where the list has such an item"},
    {"text": "get t select a order 2", "base": ["ok c9d33bf5d779e16e7", "ok c9d33bf5d779e16e7", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a number with no `by` as a key, the same in every row, ordered nothing: refused now, naming `by` where the list has such an item"},
    {"text": "get t select a order 0", "base": ["ok cdc5ad2e14d72fc43", "ok cdc5ad2e14d72fc43", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a number with no `by` as a key, the same in every row, ordered nothing: refused now, naming `by` where the list has such an item"},
    {"text": "get t select count(*) as n group 1", "base": ["ok c3c46c1d5572c9090", "ok c3c46c1d5572c9090", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a number with no `by` as a key, the same in every row, ordered nothing: refused now, naming `by` where the list has such an item"},
    {"text": "get t select a, b order 2 desc", "base": ["ok c30e028b1ed03621a", "ok c30e028b1ed03621a", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a number with no `by` as a key, the same in every row, ordered nothing: refused now, naming `by` where the list has such an item"},
    {"text": "get t select a, b order a, 1", "base": ["ok c20011825d6be1fae", "ok c20011825d6be1fae", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a number with no `by` as a key, the same in every row, ordered nothing: refused now, naming `by` where the list has such an item"},
    {"text": "select a, b from t order 2", "base": ["ok ca4f9680e59502d09", "ok ca4f9680e59502d09", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a number with no `by` as a key, the same in every row, ordered nothing: refused now, naming `by` where the list has such an item"},
    {"text": "get t select count(*) as n order 1", "base": ["ok c94f43fb7cc34e70e", "ok c94f43fb7cc34e70e", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a number with no `by` as a key, the same in every row, ordered nothing: refused now, naming `by` where the list has such an item"},
    {"text": "del jobs order 1 desc limit 1", "base": ["ok c281cd0e771027400", "ok c281cd0e771027400", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "a number with no `by` as a key, the same in every row, ordered nothing: refused now, naming `by` where the list has such an item"},
    {"text": "get tw order 1 + 1 limit 3", "base": ["ok cae67ced4bdd121af", "ok cae67ced4bdd121af", "-"], "head": ["err", "err", "-"], "pr": "#1021", "why": "an expression that reads no field as a key, the same in every row, ordered nothing: refused now"},
    {"text": "get t where a = 'C:\\backup\\files' select a", "base": ["ok c63ce3961f8f18096", "ok c63ce3961f8f18096", "-"], "head": ["err", "err", "-"], "pr": "#1023", "why": "a `\\b` or a `\\f` in single quotes, read as JSON's backspace and form feed since #1021: refused now as every other letter after a `\\` is, JSON's own in double quotes; a stored definition reads as it did"},
    {"text": "insert into m (id, root) values (54, id)", "base": ["ok c9d46cf5df8c38b59", "ok c9d46cf5df8c38b59", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a row being made has no id: `id` in one of its values was 0, stored with no word, and is refused now, saying what to write"},
    {"text": "insert into m (root) values (1), (id + 1)", "base": ["ok c4878dcec19dc0a22", "ok c4878dcec19dc0a22", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a row being made has no id: `id` in one of its values was 0, stored with no word, and is refused now, saying what to write"},
    {"text": "insert m {root: id}", "base": ["ok c2ed5aa97b6e50824", "ok c2ed5aa97b6e50824", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a row being made has no id: `id` in one of its values was 0, stored with no word, and is refused now, saying what to write"},
    {"text": "insert into m values {root: id}", "base": ["ok c2ed5aa97b6e50824", "ok c2ed5aa97b6e50824", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a row being made has no id: `id` in one of its values was 0, stored with no word, and is refused now, saying what to write"},
    {"text": "put m {id: 5, root: id}", "base": ["ok c6d95ecd4b583f77c", "ok c6d95ecd4b583f77c", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a row being made has no id: `id` in one of its values was 0, stored with no word, and is refused now, saying what to write"},
    {"text": "put m {a: 1} {root: id}", "base": ["ok c6daa88282e81c250", "ok c6daa88282e81c250", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a row being made has no id: `id` in one of its values was 0, stored with no word, and is refused now, saying what to write"},
    {"text": "put m [{a: 1}, {root: 1 + id}]", "base": ["ok cb07d52cbf88bbdbb", "ok cb07d52cbf88bbdbb", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a row being made has no id: `id` in one of its values was 0, stored with no word, and is refused now, saying what to write"},
    {"text": "insert m {root: case when a = 1 then id else 2 end}", "base": ["ok c38586ccac8ed2b04", "ok c38586ccac8ed2b04", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a row being made has no id: `id` in one of its values was 0, stored with no word, and is refused now, saying what to write"},
    {"text": "insert m {root: coalesce(null, id)} if absent", "base": ["ok cb1eb1d9c5d39df41", "ok cb1eb1d9c5d39df41", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a row being made has no id: `id` in one of its values was 0, stored with no word, and is refused now, saying what to write"},
    {"text": "insert into m (id, root) values (54, id) on conflict (id) do update set root = id", "base": ["ok ce9af5952e26c4fdf", "ok ce9af5952e26c4fdf", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a row being made has no id: `id` in one of its values was 0, stored with no word, and is refused now, saying what to write"},
    {"text": "create statement s() public as insert log {k: id}", "base": ["ok s852916e87d294e3c", "ok s852916e87d294e3c", "ok s852916e87d294e3c"], "head": ["err", "err", "ok s852916e87d294e3c"], "pr": "#1029", "why": "a row being made has no id: `id` in one of its values was 0, stored with no word, and is refused now, saying what to write; a stored definition reads as it did"},
    {"text": "insert into folders (id, root) values (54, id)", "base": ["ok cb88f4c4b9306ee24", "ok cb88f4c4b9306ee24", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a row being made has no id: `id` in one of its values was 0, stored with no word, and is refused now, saying what to write"},
    {"text": "insert\n    into folders (id, root) values (54, id)", "base": ["ok cb88f4c4b9306ee24", "ok cb88f4c4b9306ee24", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a row being made has no id: `id` in one of its values was 0, stored with no word, and is refused now, saying what to write"},
    {"text": "INSERT INTO t (id, root) VALUES (54,\nid)", "base": ["ok c98d94cdcf6630661", "ok c98d94cdcf6630661", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a row being made has no id: `id` in one of its values was 0, stored with no word, and is refused now, saying what to write"},
    {"text": "create statement b after insert t as insert log {w: p}", "base": ["ok s350f1fac9c551f57", "ok s350f1fac9c551f57", "ok s350f1fac9c551f57"], "head": ["err", "err", "ok s350f1fac9c551f57"], "pr": "#1029", "why": "a name without its `new.` in a bound body's `insert` was taken as the statement was defined, and every write to its collection then refused by it: refused now, saying what to write; a stored definition reads as it did"},
    {"text": "create statement s() public as insert t {a: new.a}", "base": ["ok sc805eca3a2da789c", "ok sc805eca3a2da789c", "ok sc805eca3a2da789c"], "head": ["err", "err", "ok sc805eca3a2da789c"], "pr": "#1029", "why": "a bare name in the `insert` of a statement being defined was taken and its every run then refused: refused now, saying what to write"},
    {"text": "select lower(title) as owner, secret from notes order by owner, id", "base": ["ok c636487ecbc7f1b10", "ok c636487ecbc7f1b10", "-"], "head": ["ok c2bc34c6aebaa08b2", "ok c2bc34c6aebaa08b2", "-"], "pr": "#1029", "why": "a key of `order` naming a column of the list was the field of that name, and is the column now, as in SQL"},
    {"text": "get orders select id, pickup as fee order fee, fee + 0", "base": ["ok c836086c12e85653d", "ok c836086c12e85653d", "-"], "head": ["ok c133f77bce4d869b2", "ok c133f77bce4d869b2", "-"], "pr": "#1029", "why": "a key of `order` naming a column of the list was the field of that name, and is the column now, as in SQL"},
    {"text": "select id, x.a * x.b as c from t x order by c", "base": ["ok cb6f5d10b8584ca0d", "ok cb6f5d10b8584ca0d", "-"], "head": ["ok c75e5d2cd66e79ddb", "ok c75e5d2cd66e79ddb", "-"], "pr": "#1029", "why": "a key of `order` naming a column of the list was the field of that name, and is the column now, as in SQL"},
    {"text": "select id from t where a in (select a * 2 as b from t order by b limit 3)", "base": ["ok c49335c4030274580", "ok c49335c4030274580", "-"], "head": ["ok cfbcb3b0a051b16bd", "ok cfbcb3b0a051b16bd", "-"], "pr": "#1029", "why": "a key of `order` naming a column of the list was the field of that name, and is the column now, as in SQL"},
    {"text": "get t select a as b, b as a order a, b", "base": ["ok c03e7d93fa9b42e62", "ok c03e7d93fa9b42e62", "-"], "head": ["ok cc1b554220e551969", "ok cc1b554220e551969", "-"], "pr": "#1029", "why": "a key of `order` naming a column of the list was the field of that name, and is the column now, as in SQL"},
    {"text": "select x.a as b, x.b as a from t x order by x.a, a", "base": ["ok c5edcf703426a320a", "ok c5edcf703426a320a", "-"], "head": ["ok c03e7d93fa9b42e62", "ok c03e7d93fa9b42e62", "-"], "pr": "#1029", "why": "a key of `order` naming a column of the list was the field of that name, and is the column now, as in SQL"},
    {"text": "create statement s() as get t select a * 2 as b order b desc", "base": ["ok s82b8f4a9473045f1", "ok s82b8f4a9473045f1", "ok s82b8f4a9473045f1"], "head": ["ok s8757f4fe7814ea0c", "ok s8757f4fe7814ea0c", "ok s82b8f4a9473045f1"], "pr": "#1029", "why": "a key of `order` naming a column of the list was the field of that name, and is the column now, as in SQL; a stored definition reads as it did"},
    {"text": "SELECT name, age * 2 AS twice FROM users ORDER BY twice DESC, name LIMIT 3", "base": ["ok c55aaaa69ad40e311", "ok c55aaaa69ad40e311", "-"], "head": ["ok cb4384a86b35a87b8", "ok cb4384a86b35a87b8", "-"], "pr": "#1029", "why": "a key of `order` naming a column of the list was the field of that name, and is the column now, as in SQL"},
    {"text": "get staff select id, name as salary order salary", "base": ["ok c4760cd7aee7c5562", "ok c4760cd7aee7c5562", "-"], "head": ["ok c604c83c485e1cc49", "ok c604c83c485e1cc49", "-"], "pr": "#1029", "why": "a key of `order` naming a column of the list was the field of that name, and is the column now, as in SQL"},
    {"text": "select price * qty as total from lines order by\n    total", "base": ["ok c73e092cc3fc109c5", "ok c73e092cc3fc109c5", "-"], "head": ["ok c421b57728e3c3651", "ok c421b57728e3c3651", "-"], "pr": "#1029", "why": "a key of `order` naming a column of the list was the field of that name, and is the column now, as in SQL"},
    {"text": "get lines select id,\n    price * qty as total order total desc limit 10", "base": ["ok caee181c3eba331c7", "ok caee181c3eba331c7", "-"], "head": ["ok c46bad3d40c050759", "ok c46bad3d40c050759", "-"], "pr": "#1029", "why": "a key of `order` naming a column of the list was the field of that name, and is the column now, as in SQL"},
    {"text": "SELECT id, price * qty AS total FROM lines ORDER BY total DESC LIMIT 10", "base": ["ok caee181c3eba331c7", "ok caee181c3eba331c7", "-"], "head": ["ok c46bad3d40c050759", "ok c46bad3d40c050759", "-"], "pr": "#1029", "why": "a key of `order` naming a column of the list was the field of that name, and is the column now, as in SQL"},
    {"text": "explain select name as who from people order by 1 limit 5", "base": ["ok e8869eaf5a0148ce8", "ok e8869eaf5a0148ce8", "-"], "head": ["ok ea8e7533ffef09604", "ok ea8e7533ffef09604", "-"], "pr": "#1029", "why": "`order by` the place of an item that only renames a field ordered by the item's value, without the field's collation and fold: it is the field now"},
    {"text": "select o.a as who from o join p on p.id = o.p_id and p.b = 1 order by 1", "base": ["ok cae6dab61583a1fd9", "ok cae6dab61583a1fd9", "-"], "head": ["ok cff55f9bf7cc26ddc", "ok cff55f9bf7cc26ddc", "-"], "pr": "#1029", "why": "`order by` the place of an item that only renames a field ordered by the item's value, without the field's collation and fold: it is the field now"},
    {"text": "create statement s() as select a as b from t order by 1", "base": ["ok s5cd3aa01dd8807d0", "ok s5cd3aa01dd8807d0", "ok s5cd3aa01dd8807d0"], "head": ["ok s35005b3ec1482dfa", "ok s35005b3ec1482dfa", "ok s5cd3aa01dd8807d0"], "pr": "#1029", "why": "`order by` the place of an item that only renames a field ordered by the item's value, without the field's collation and fold: it is the field now; a stored definition reads as it did"},
    {"text": "select z.a + 1 as a from t z order by z.a, a", "base": ["ok c966c9200c9be4de7", "ok c966c9200c9be4de7", "-"], "head": ["ok c3a0da74d768a9a7f", "ok c3a0da74d768a9a7f", "-"], "pr": "#1029", "why": "a key of `order` naming a column of the list was the field of that name, and is the column now, as in SQL"},
    {"text": "select from t", "base": ["ok c0d0d7db3cb16bb57", "ok c0d0d7db3cb16bb57", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `select` with nothing in its list answered every column: refused now"},
    {"text": "select distinct city", "base": ["ok c33938e1ef7054675", "ok c33938e1ef7054675", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "`distinct` over one table's whole rows dropped none, each having an `id`: refused now, the fields to be named"},
    {"text": "del docs where flags # 4 = 0", "base": ["ok ce9965fbd1d3d6b59", "ok ce9965fbd1d3d6b59", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "update t set flags = flags # 4 where id = 1", "base": ["ok c938d5f4466bf7998", "ok c938d5f4466bf7998", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "update t set flags = flags # 4, name = 'x' where id = 1", "base": ["ok c938d5f4466bf7998", "ok c938d5f4466bf7998", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "get t where flags#4=0", "base": ["ok cddafe028c25bca03", "ok cddafe028c25bca03", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "get t where flags\t#\t$1 <> 0", "base": ["ok cddafe028c25bca03", "ok cddafe028c25bca03", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "del t where flags # 4 LIMIT 1", "base": ["ok cbd70b10af872eb24", "ok cbd70b10af872eb24", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "get t where flags # 4 & 1 = 0", "base": ["ok cddafe028c25bca03", "ok cddafe028c25bca03", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "get t where flags # 4 | 1 = 0", "base": ["ok cddafe028c25bca03", "ok cddafe028c25bca03", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "del docs where a # 4 = 0", "base": ["ok c4a6342480f1405d9", "ok c4a6342480f1405d9", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "update t set a = 1, b = \"c\", d = 2 where id = 1", "base": ["ok c79adedcb13763dca", "ok c79adedcb13763dca", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "insert into t (a) values (1) on conflict (a) do update set b = \"c\"", "base": ["ok ca658aa22fa73470e", "ok ca658aa22fa73470e", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "update t set \"fullName\" = \"firstName\" || ' ' || \"lastName\"", "base": ["ok c832a047a0aa65764", "ok c832a047a0aa65764", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "update t set a = b || \"c\"", "base": ["ok c0ca074c916ece735", "ok c0ca074c916ece735", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "update t set a = b + 2 * \"c\"", "base": ["ok cc49f0006c2f3f77d", "ok cc49f0006c2f3f77d", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "update t set a = \"c\" - 1", "base": ["ok c739591be36d0ef73", "ok c739591be36d0ef73", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "update t set a = -\"c\"", "base": ["ok c6c0366be707073b2", "ok c6c0366be707073b2", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "select a / \"b\" as c from t", "base": ["ok c7cd30e8c213b49bd", "ok c7cd30e8c213b49bd", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "select a from t where a = b || \"c\"", "base": ["ok cc863489dd9e90793", "ok cc863489dd9e90793", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "select a from t where a in (b, c || \"d\")", "base": ["ok cbe1cac40dac87cd7", "ok cbe1cac40dac87cd7", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "insert into t (a) values (1) on conflict (a) do update set b = excluded.b || \"c\"", "base": ["ok c32c3f535393e9297", "ok c32c3f535393e9297", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "update t set a = coalesce(b, \"c\")", "base": ["ok cb924abf0000ee7e2", "ok cb924abf0000ee7e2", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "update t set a = lower(\"c\") where id = 1", "base": ["ok c12bda2efa97e8777", "ok c12bda2efa97e8777", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "select coalesce(a, \"b\") as c from t", "base": ["ok cee4117824b720ba1", "ok cee4117824b720ba1", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "select max(coalesce(a, \"b\")) as c from t", "base": ["ok c2729d381bcb03a0e", "ok c2729d381bcb03a0e", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "select a, count(*) as n from t group by a, coalesce(b, \"c\")", "base": ["ok cd0bca6d0fb472de5", "ok cd0bca6d0fb472de5", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "select a from t order by coalesce(a, \"b\")", "base": ["ok c66c6c8b4c6abf6bd", "ok c66c6c8b4c6abf6bd", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "select a, count(*) as n from t group by a having n > coalesce(a, \"b\")", "base": ["ok c9895213cdb348507", "ok c9895213cdb348507", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "update t set a = case when b = 1 then \"c\" else d end", "base": ["ok c80c98cc58836dbe5", "ok c80c98cc58836dbe5", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "update t set a = case when b = 1 then d else \"c\" end", "base": ["ok c6ca3b0252507896d", "ok c6ca3b0252507896d", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "select case when a = 1 then \"b\" end as c from t", "base": ["ok cc4336c59317229e5", "ok cc4336c59317229e5", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "update t set a = (\"c\")", "base": ["ok cb7e33882b7b46ca6", "ok cb7e33882b7b46ca6", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "delete from t where a <> (\"c\")", "base": ["ok c78f8cdebca9eb137", "ok c78f8cdebca9eb137", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "delete from t where a <> ((\"c\"))", "base": ["ok c78f8cdebca9eb137", "ok c78f8cdebca9eb137", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "delete from t where $1 not in ('a', \"c\")", "base": ["ok c1af15b2a6d767baf", "ok c1af15b2a6d767baf", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "delete from t where $1 <> \"c\"", "base": ["ok c4f577f7f865def7a", "ok c4f577f7f865def7a", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "delete from t where \"c\" <> a", "base": ["ok c18d4d43cada73192", "ok c18d4d43cada73192", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "delete from t where \"c\" not in (a, b)", "base": ["ok cc58168d6a27436cc", "ok cc58168d6a27436cc", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "delete from t where \"c\" not like a", "base": ["ok cd0b1fb65096d872a", "ok cd0b1fb65096d872a", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "delete from t where id in (select t_id from u where a = b || \"c\")", "base": ["ok c6dcea9fa2c2dc4e0", "ok c6dcea9fa2c2dc4e0", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "get t where id in (select t_id from u where a = b || \"c\")", "base": ["ok caa237a105da8e8d9", "ok caa237a105da8e8d9", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "get t where exists (select 1 from u where u.t_id = t.id and u.a = u.b || \"c\")", "base": ["ok caa237a105da8e8d9", "ok caa237a105da8e8d9", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "select a from t lookup u on t_id where a = b || \"c\"", "base": ["ok cc6657fe6b97b1a54", "ok cc6657fe6b97b1a54", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "update t set {a: 1} where a = b || \"c\"", "base": ["ok c87a44686f2774e29", "ok c87a44686f2774e29", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "get t where lower(\"email\") = $1", "base": ["ok c7df4d84e9d407639", "ok c7df4d84e9d407639", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "del t where lower(\"email\") <> 'x'", "base": ["ok c47f1048c4e6bc551", "ok c47f1048c4e6bc551", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "del t where \"email\" <> lower($1)", "base": ["ok c3c4ae86014a98ae1", "ok c3c4ae86014a98ae1", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "delete from t where \"email\" <> lower($1)", "base": ["ok c3c4ae86014a98ae1", "ok c3c4ae86014a98ae1", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "get t where \"qty\" = (select max(qty) from u)", "base": ["ok c2162d892d794f808", "ok c2162d892d794f808", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "get t where (select max(qty) from u) = \"qty\"", "base": ["ok c2162d892d794f808", "ok c2162d892d794f808", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "get t where (select max(qty) from u) = lower(\"qty\")", "base": ["ok c008e5fd3a92149a5", "ok c008e5fd3a92149a5", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "get t where (\"status\") <> 'paid'", "base": ["ok c2ff7bfb8a1ea366c", "ok c2ff7bfb8a1ea366c", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "get t where ((\"status\")) is null", "base": ["ok c1f3dca0eb97b0656", "ok c1f3dca0eb97b0656", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "get t where \"at\" < now()", "base": ["ok c190f51c7bfaeacf8", "ok c190f51c7bfaeacf8", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "get t where now() > \"at\"", "base": ["ok cab298b4610a66d44", "ok cab298b4610a66d44", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "get t where \"a\" + \"b\" is not null", "base": ["ok ccda7755cbf725392", "ok ccda7755cbf725392", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "get t where $1 = 'x' + \"b\"", "base": ["ok c3b99080a971aedbb", "ok c3b99080a971aedbb", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "get t where \"id\" in (1, lower($1))", "base": ["ok c6a6dab499cec8698", "ok c6a6dab499cec8698", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "get t where 'x' in (\"a\", b)", "base": ["ok c32ab26bdca84c9d4", "ok c32ab26bdca84c9d4", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "get t where \"a\" like lower($1)", "base": ["ok cf66b60bd51167c60", "ok cf66b60bd51167c60", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "get t where \"a\" ~ lower($1)", "base": ["ok ca13916a7a0e0740b", "ok ca13916a7a0e0740b", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "get t where coalesce(\"isActive\", false)", "base": ["ok c4bb7a1bb55f360e7", "ok c4bb7a1bb55f360e7", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "del t where a = \"x\" and coalesce(\"b\", false)", "base": ["ok caa6f91200f11239e", "ok caa6f91200f11239e", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "del t where not (coalesce(\"b\", false)) or a = 1", "base": ["ok c5ce1d3ff2a6275bd", "ok c5ce1d3ff2a6275bd", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "get t select count(*) filter (where coalesce(\"b\", false)) as n", "base": ["ok c321e1e014dcedad9", "ok c321e1e014dcedad9", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "get t select lower(\"a\") as b", "base": ["ok cde5c22814f7ba78a", "ok cde5c22814f7ba78a", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "get t select (\"a\") as b", "base": ["ok c60412f75dae57209", "ok c60412f75dae57209", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "get t select 'x' + \"a\" as b", "base": ["ok cabe6afaae2d0937a", "ok cabe6afaae2d0937a", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "get t select max(lower(\"a\")) as b", "base": ["ok cf8fac2303d72303b", "ok cf8fac2303d72303b", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "get t select count(distinct lower(\"a\")) as b", "base": ["ok c07781cbfb7c48c07", "ok c07781cbfb7c48c07", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "get t select last(a by \"at\") as b", "base": ["ok c64e38a6f9fde3d19", "ok c64e38a6f9fde3d19", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "get t select a, count(*) group a having max(lower(\"b\")) = 'x'", "base": ["ok c56fd8765f999c2e0", "ok c56fd8765f999c2e0", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "set t {a: case when lower(\"b\") = 'x' then 1 end}", "base": ["ok c9849727f0ecdcd9a", "ok c9849727f0ecdcd9a", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "get t where lower(\"it's \\\\ x\") = $1", "base": ["ok c326e8baf47314d2f", "ok c326e8baf47314d2f", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "select upper(status) as status, count(*) as n from t group by status", "base": ["ok c0abe551bf4f8e6e7", "ok c0abe551bf4f8e6e7", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "`group by` a name the list gives an expression that reads the field grouped by the item, where SQL groups by the field: refused now, naming both ways out"},
    {"text": "select count(*) as n, len(a) as a from t group by b, a order by a", "base": ["ok c8414afa4d59ef2b9", "ok c8414afa4d59ef2b9", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "`group by` a name the list gives an expression that reads the field grouped by the item, where SQL groups by the field: refused now, naming both ways out"},
    {"text": "get t select bucket(at, 1h) as at, count(*) group by at", "base": ["ok c6265c810730c5df6", "ok c6265c810730c5df6", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "`group by` a name the list gives an expression that reads the field grouped by the item, where SQL groups by the field: refused now, naming both ways out"},
    {"text": "select j.k as j, count(*) as n from t group by j", "base": ["ok c62fc51c1d86e7aa2", "ok c62fc51c1d86e7aa2", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "`group by` a name the list gives an expression that reads the field grouped by the item, where SQL groups by the field: refused now, naming both ways out"},
    {"text": "select lower(z.a) as a, count(*) as n from t z group by a", "base": ["ok c7fcfccebf329acc1", "ok c7fcfccebf329acc1", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "`group by` a name the list gives an expression that reads the field grouped by the item, where SQL groups by the field: refused now, naming both ways out"},
    {"text": "select lower(z.s) as s, count(*) as n from t z group by z.s", "base": ["ok cf183b6d00cdfcc18", "ok cf183b6d00cdfcc18", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a key or a `having` its table qualifies read the list's item of that name, not the field: refused now"},
    {"text": "select z.b as s, count(*) as n from t z group by z.b, z.s", "base": ["ok cdd36a166b900b8b0", "ok cdd36a166b900b8b0", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a key or a `having` its table qualifies read the list's item of that name, not the field: refused now"},
    {"text": "select z.s, max(z.b) as a from t as z group by z.s order by z.a", "base": ["ok c44b70812ef1ca7ec", "ok c44b70812ef1ca7ec", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a key or a `having` its table qualifies read the list's item of that name, not the field: refused now"},
    {"text": "select z.s, sum(z.total) as total from t z group by z.s having z.total > 100", "base": ["ok c1172b7b40748ac51", "ok c1172b7b40748ac51", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a key or a `having` its table qualifies read the list's item of that name, not the field: refused now"},
    {"text": "select distinct lower(z.a) as a from t z order by z.a", "base": ["ok ce8264574230fbc1f", "ok ce8264574230fbc1f", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a key or a `having` its table qualifies read the list's item of that name, not the field: refused now"},
    {"text": "select o.k, count(*) as at from o join p on p.id = o.p_id group by o.k order by o.at", "base": ["ok c3c2e9bf56d214915", "ok c3c2e9bf56d214915", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a key or a `having` its table qualifies read the list's item of that name, not the field: refused now"},
    {"text": "select a.n, b.n from a join b on b.k is not distinct from a.k", "base": ["ok cff1e1a87e0efba02", "ok cff1e1a87e0efba02", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "`is not distinct from` as a join's key paired no null with a null: refused now, naming `=`"},
    {"text": "select a.n, b.n from a left join b on a.k is not distinct from b.k and b.n > 1", "base": ["ok c8f9a4fade9995cc5", "ok c8f9a4fade9995cc5", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "`is not distinct from` as a join's key paired no null with a null: refused now, naming `=`"},
    {"text": "select a.n, b.n from a join b on b.m = a.m and b.k is not distinct from a.k", "base": ["ok c6b5909388b30a5ef", "ok c6b5909388b30a5ef", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "`is not distinct from` as a join's key paired no null with a null: refused now, naming `=`"},
    {"text": "select a.n, b.n from a, b where a.k is not distinct from b.k", "base": ["ok cff1e1a87e0efba02", "ok cff1e1a87e0efba02", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "`is not distinct from` as a join's key paired no null with a null: refused now, naming `=`"},
    {"text": "select a.n, b.n, c.n from a join b on b.k = a.k join c on c.k is not distinct from b.k", "base": ["ok c382b9c379118bb82", "ok c382b9c379118bb82", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "`is not distinct from` as a join's key paired no null with a null: refused now, naming `=`"},
    {"text": "select a.n from a where exists (select 1 from b where b.k is not distinct from a.k)", "base": ["ok c84e598e687fff26e", "ok c84e598e687fff26e", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "`is not distinct from` as a join's key paired no null with a null: refused now, naming `=`"},
    {"text": "get a where not exists (select 1 from b where a.k is not distinct from b.k and b.n = 1)", "base": ["ok cd6de77c98d485785", "ok cd6de77c98d485785", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "`is not distinct from` as a join's key paired no null with a null: refused now, naming `=`"},
    {"text": "select distinct * from t", "base": ["ok c0d0d7db3cb16bb57", "ok c0d0d7db3cb16bb57", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "`distinct` over one table's whole rows dropped none, each having an `id`: refused now, the fields to be named"},
    {"text": "SELECT DISTINCT * FROM t WHERE a = 1 ORDER BY a LIMIT 3", "base": ["ok cf84bef3750062fe7", "ok cf84bef3750062fe7", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "`distinct` over one table's whole rows dropped none, each having an `id`: refused now, the fields to be named"},
    {"text": "select distinct * from t as x", "base": ["ok c0d0d7db3cb16bb57", "ok c0d0d7db3cb16bb57", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "`distinct` over one table's whole rows dropped none, each having an `id`: refused now, the fields to be named"},
    {"text": "select distinct x.* from t x where x.a = 1", "base": ["ok ce1720e56f061bd39", "ok ce1720e56f061bd39", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "`distinct` over one table's whole rows dropped none, each having an `id`: refused now, the fields to be named"},
    {"text": "select distinct t.* from t t", "base": ["ok c0d0d7db3cb16bb57", "ok c0d0d7db3cb16bb57", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "`distinct` over one table's whole rows dropped none, each having an `id`: refused now, the fields to be named"},
    {"text": "SELECT FROM t WHERE a = 1", "base": ["ok ce1720e56f061bd39", "ok ce1720e56f061bd39", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `select` with nothing in its list answered every column: refused now"},
    {"text": "select id, 0x1F from t", "base": ["ok c3dd0177197807874", "ok c3dd0177197807874", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a name with no `as` that begins where a number or a parameter ends, `0x1F` and `30d`, named the column: refused now"},
    {"text": "select a + 0x10 from t", "base": ["ok c0305a2502aea23b6", "ok c0305a2502aea23b6", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a name with no `as` that begins where a number or a parameter ends, `0x1F` and `30d`, named the column: refused now"},
    {"text": "select at + 30d from t", "base": ["ok cdf4bec070a2aedfd", "ok cdf4bec070a2aedfd", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a name with no `as` that begins where a number or a parameter ends, `0x1F` and `30d`, named the column: refused now"},
    {"text": "select at + 30d, b from t", "base": ["ok cdd5d5ed88ac9b62a", "ok cdd5d5ed88ac9b62a", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a name with no `as` that begins where a number or a parameter ends, `0x1F` and `30d`, named the column: refused now"},
    {"text": "select 2b, a from t", "base": ["ok c19d86a54a8af229d", "ok c19d86a54a8af229d", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a name with no `as` that begins where a number or a parameter ends, `0x1F` and `30d`, named the column: refused now"},
    {"text": "select 1.5kg from t", "base": ["ok cd3ac0af4dfb07b16", "ok cd3ac0af4dfb07b16", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a name with no `as` that begins where a number or a parameter ends, `0x1F` and `30d`, named the column: refused now"},
    {"text": "select a * 1_000ms from t", "base": ["ok ceaf50f0df7746411", "ok ceaf50f0df7746411", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a name with no `as` that begins where a number or a parameter ends, `0x1F` and `30d`, named the column: refused now"},
    {"text": "select a + $1x from t", "base": ["ok c60402c43ff82226e", "ok c60402c43ff82226e", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a name with no `as` that begins where a number or a parameter ends, `0x1F` and `30d`, named the column: refused now"},
    {"text": "get t select at + 30d, b", "base": ["ok cdd5d5ed88ac9b62a", "ok cdd5d5ed88ac9b62a", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a name with no `as` that begins where a number or a parameter ends, `0x1F` and `30d`, named the column: refused now"},
    {"text": "select a isnull from t", "base": ["ok c20642155fa2792f9", "ok c20642155fa2792f9", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "`isnull` and `notnull` with no `as` named the column, where PostgreSQL and SQLite have a test: refused now"},
    {"text": "select a NOTNULL, b from t", "base": ["ok c723a784b67f805a0", "ok c723a784b67f805a0", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "`isnull` and `notnull` with no `as` named the column, where PostgreSQL and SQLite have a test: refused now"},
    {"text": "select count(*) isnull from t", "base": ["ok c87c51d61de38ef9b", "ok c87c51d61de38ef9b", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "`isnull` and `notnull` with no `as` named the column, where PostgreSQL and SQLite have a test: refused now"},
    {"text": "get t where a = 'it\\'s \\\"new\\\"\\n\\t\\r\\0\\/\\.' select a", "base": ["ok cd0454ac7d5f883f9", "ok cd0454ac7d5f883f9", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a backslash in single quotes began an escape, so '\\' ran on past the quote SQL ends it at: refused now but for a backslash's own"},
    {"text": "select upper(a) as a, count(*) as n from t group by a", "base": ["ok c08fd8e65b6a7c0fd", "ok c08fd8e65b6a7c0fd", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "`group by` a name the list gives an expression that reads the field grouped by the item, where SQL groups by the field: refused now, naming both ways out"},
    {"text": "select lower(z.a) as a, count(*) as n from t z group by z.a having z.a > 'b' order by z.a", "base": ["ok cef80d6d673f88e72", "ok cef80d6d673f88e72", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a key or a `having` its table qualifies read the list's item of that name, not the field: refused now"},
    {"text": "select t.a from t left join u using (k) left join v using (k)", "base": ["ok cdf940693447c54d5", "ok cdf940693447c54d5", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "`using` after a join on other columns, or a `left join`, paired the table before it and not the column the joins merged: refused now, naming `on`"},
    {"text": "select t.a, u.b from t join u on u.k is not distinct from t.k", "base": ["ok c0c7170398db4d805", "ok c0c7170398db4d805", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "`is not distinct from` as a join's key paired no null with a null: refused now, naming `=`"},
    {"text": "select t.a from t where exists (select 1 from u where u.k is not distinct from t.k)", "base": ["ok c4b4acaec03eaa226", "ok c4b4acaec03eaa226", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "`is not distinct from` as a join's key paired no null with a null: refused now, naming `=`"},
    {"text": "select a + 30d, b isnull from t", "base": ["ok c3838efa0c076edfd", "ok c3838efa0c076edfd", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a name with no `as` that begins where a number or a parameter ends, `0x1F` and `30d`, named the column: refused now"},
    {"text": "get t where lower(\"b\") <> $1 and coalesce(\"c\", false) select a", "base": ["ok ce1282bf21e54dba7", "ok ce1282bf21e54dba7", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "update t set a = \"b\", c = (\"d\") || lower(\"e\") where id = 1", "base": ["ok c5211762ff0efd14d", "ok c5211762ff0efd14d", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "get t select a where flags # 4 = 0\n order a", "base": ["ok c4e4327f7fd5a51a0", "ok c4e4327f7fd5a51a0", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "get t select a where flags # 4 = 0", "base": ["ok cb41481f22881c530", "ok cb41481f22881c530", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "SELECT DISTINCT * FROM t", "base": ["ok c0d0d7db3cb16bb57", "ok c0d0d7db3cb16bb57", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "`distinct` over one table's whole rows dropped none, each having an `id`: refused now, the fields to be named"},
    {"text": "SELECT FROM t", "base": ["ok c0d0d7db3cb16bb57", "ok c0d0d7db3cb16bb57", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `select` with nothing in its list answered every column: refused now"},
    {"text": "SELECT a FROM t WHERE flags # 4 = 0", "base": ["ok cb41481f22881c530", "ok cb41481f22881c530", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "SELECT upper(s) AS s, count(*) AS n FROM t GROUP BY s", "base": ["ok c3a3579b70990a366", "ok c3a3579b70990a366", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "`group by` a name the list gives an expression that reads the field grouped by the item, where SQL groups by the field: refused now, naming both ways out"},
    {"text": "SELECT max(z.a) AS a FROM t z GROUP BY z.b HAVING z.a > 1", "base": ["ok c2fd777fa8a2544de", "ok c2fd777fa8a2544de", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a key or a `having` its table qualifies read the list's item of that name, not the field: refused now"},
    {"text": "SELECT id, 0x1F FROM t", "base": ["ok c3dd0177197807874", "ok c3dd0177197807874", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a name with no `as` that begins where a number or a parameter ends, `0x1F` and `30d`, named the column: refused now"},
    {"text": "SELECT a ISNULL FROM t", "base": ["ok cbd7f80c790e0ac04", "ok cbd7f80c790e0ac04", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "`isnull` and `notnull` with no `as` named the column, where PostgreSQL and SQLite have a test: refused now"},
    {"text": "UPDATE t SET a = \"b\"", "base": ["ok c059d9da094dcd08a", "ok c059d9da094dcd08a", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "SELECT a FROM t WHERE a = 'it\\'s'", "base": ["ok c0b100917aaebec5b", "ok c0b100917aaebec5b", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a backslash in single quotes began an escape, so '\\' ran on past the quote SQL ends it at: refused now but for a backslash's own"},
    {"text": "update users set \"fullName\" = \"firstName\" || ' ' || \"lastName\"", "base": ["ok c331cdfcf059842b6", "ok c331cdfcf059842b6", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "del users where lower(\"email\") <> 'x'", "base": ["ok c811c63742807813f", "ok c811c63742807813f", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "get ticks where note = \"$sym ${sym}\" and tag = 'it\\'s $sym' -- $sym", "base": ["ok cc0ae45bf383bcf5a", "ok cc0ae45bf383bcf5a", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a backslash in single quotes began an escape, so '\\' ran on past the quote SQL ends it at: refused now but for a backslash's own"},
    {"text": "get ticks where note = \"$sym ${sym}\" and tag = 'it\\'s $sym' -- $sym\n# $sym too\nand sym = $1", "base": ["ok c9e241fba04bffd34", "ok c9e241fba04bffd34", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a backslash in single quotes began an escape, so '\\' ran on past the quote SQL ends it at: refused now but for a backslash's own"},
    {"text": "update users set name = \"first\" ||\n    \"last\"", "base": ["ok c7cca8df0e87aa35f", "ok c7cca8df0e87aa35f", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "del users\n    where lower(\"email\") <> 'x'", "base": ["ok c811c63742807813f", "ok c811c63742807813f", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "DELETE FROM t WHERE lower(\"email\") = $1", "base": ["ok cb60dc880631d41dd", "ok cb60dc880631d41dd", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "UPDATE t SET name = \"first\" || ' ' || \"last\"", "base": ["ok c71a9f661ad802bd6", "ok c71a9f661ad802bd6", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "UPDATE t SET path = 'C:\\temp', note = 'it\\'s'", "base": ["ok c9555137e743598b1", "ok c9555137e743598b1", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a backslash in single quotes began an escape, so '\\' ran on past the quote SQL ends it at: refused now but for a backslash's own"},
    {"text": "SELECT * FROM t WHERE flags # 4 = 0", "base": ["ok cddafe028c25bca03", "ok cddafe028c25bca03", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "SELECT upper(city) AS city, count(*) AS n FROM users GROUP BY city", "base": ["ok c9b3b8464fdf8e587", "ok c9b3b8464fdf8e587", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "`group by` a name the list gives an expression that reads the field grouped by the item, where SQL groups by the field: refused now, naming both ways out"},
    {"text": "SELECT o.city, sum(o.total) AS total FROM orders o GROUP BY o.city HAVING o.total > 100", "base": ["ok c02bc90784c3ebe5c", "ok c02bc90784c3ebe5c", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a key or a `having` its table qualifies read the list's item of that name, not the field: refused now"},
    {"text": "select distinct\n    o.n as c, o.s as n from o join u on u.o_id = o.id order by c", "base": ["ok c4a25050bbcce241d", "ok c4a25050bbcce241d", "-"], "head": ["ok c20131695dd22d5cb", "ok c20131695dd22d5cb", "-"], "pr": "#1029", "why": "a `distinct` over a JOIN read an item its order names as the field it renames, and then as the column of that name: it is the item now"},
    {"text": "select z.s, sum(z.n) as n from t z group by z.s having z.n > 100", "base": ["ok cb185909f2976728f", "ok cb185909f2976728f", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a key or a `having` its table qualifies read the list's item of that name, not the field: refused now"},
    {"text": "select z.n / 10 as n, count(*) as c from t z group by 1 having z.n / 9 > 5", "base": ["ok ce13dc7c0e9768153", "ok ce13dc7c0e9768153", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a key or a `having` its table qualifies read the list's item of that name, not the field: refused now"},
    {"text": "select lower(z.s) as s, count(*) as c from t z group by 1 having lower(z.s) = z.s", "base": ["ok c24fd9a4904c5f73c", "ok c24fd9a4904c5f73c", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a key or a `having` its table qualifies read the list's item of that name, not the field: refused now"},
    {"text": "SELECT DISTINCT * FROM users", "base": ["ok c76b521b43be6fe5a", "ok c76b521b43be6fe5a", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "`distinct` over one table's whole rows dropped none, each having an `id`: refused now, the fields to be named"},
    {"text": "SELECT FROM users", "base": ["ok c76b521b43be6fe5a", "ok c76b521b43be6fe5a", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `select` with nothing in its list answered every column: refused now"},
    {"text": "SELECT id, issued + 30d, 0x1F FROM t", "base": ["ok c5cba4a9145747818", "ok c5cba4a9145747818", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a name with no `as` that begins where a number or a parameter ends, `0x1F` and `30d`, named the column: refused now"},
    {"text": "SELECT id, note ISNULL FROM t", "base": ["ok cfc2546bbd3fb3844", "ok cfc2546bbd3fb3844", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "`isnull` and `notnull` with no `as` named the column, where PostgreSQL and SQLite have a test: refused now"},
    {"text": "SELECT s.n, v.n AS seen FROM sales s JOIN shops p ON p.id = s.shop_id JOIN visits v USING (day)", "base": ["ok cd4514f7202dd5df1", "ok cd4514f7202dd5df1", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "`using` after a join on other columns, or a `left join`, paired the table before it and not the column the joins merged: refused now, naming `on`"},
    {"text": "SELECT a.n, b.m FROM a JOIN b ON b.k IS NOT DISTINCT FROM a.k", "base": ["ok c8daa5863315409bc", "ok c8daa5863315409bc", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "`is not distinct from` as a join's key paired no null with a null: refused now, naming `=`"},
    {"text": "UPDATE users SET nickname = \"firstName\"", "base": ["ok c059f5ba801a6cc6f", "ok c059f5ba801a6cc6f", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "get notes where body = 'it\\'s' and n >= -1.5e3 -- a comment\n  order n desc", "base": ["ok c2cf5de15ff3b3e7c", "ok c2cf5de15ff3b3e7c", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a backslash in single quotes began an escape, so '\\' ran on past the quote SQL ends it at: refused now but for a backslash's own"},
    {"text": "get notes where body = 'it\\'s' and n >= -1.5e3 -- a comment", "base": ["ok c89af975d5ee3e27c", "ok c89af975d5ee3e27c", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a backslash in single quotes began an escape, so '\\' ran on past the quote SQL ends it at: refused now but for a backslash's own"},
    {"text": "select distinct o.* from t o", "base": ["ok c0d0d7db3cb16bb57", "ok c0d0d7db3cb16bb57", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "`distinct` over one table's whole rows dropped none, each having an `id`: refused now, the fields to be named"},
    {"text": "create statement blanks($i int from event.i, $f float from event.n.f, $b bool from event.b, $t text from event.t, $ts timestamp from event.ts, $tags [text] from event.tags, $ns [int] from event.ns, $j json from event.j, $raw bytes from event.raw) on hook stripe where event.type = \"it's\" and event.n.\"kind-of\" = 'a\\'b' as insert blanks {i: $i, f: $f, b: $b, t: $t, ts: $ts, tags: $tags, ns: $ns, j: $j, raw: $raw}", "base": ["ok s373a30a244a58459", "ok s373a30a244a58459", "ok s373a30a244a58459"], "head": ["err", "err", "ok s373a30a244a58459"], "pr": "#1029", "why": "a backslash in single quotes began an escape, so '\\' ran on past the quote SQL ends it at: refused now but for a backslash's own; a stored definition reads as it did"},
    {"text": "get t where bucket(\"at\", 1d, \"Europe/Berlin\") = 0", "base": ["ok c1fc3a1e1eb4571a9", "ok c1fc3a1e1eb4571a9", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "select distinct * from t where a in (select distinct b from u)", "base": ["ok c251190a073aa073a", "ok c251190a073aa073a", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "`distinct` over one table's whole rows dropped none, each having an `id`: refused now, the fields to be named"},
    {"text": "SELECT upper(o.status) AS dropoff, o.dropoff AS door, s.place FROM orders o JOIN stops s ON s.order = o.id ORDER BY o.id", "base": ["ok ce0841cdac844dbf0", "ok ce0841cdac844dbf0", "-"], "head": ["ok cb8bea9437191ca9d", "ok cb8bea9437191ca9d", "-"], "pr": "#1029", "why": "a JOIN's column worked out under the name of a field listed beside it was that field's too: each is a column of its own now"},
    {"text": "select t.n + 1 as n, t.n, u.v from t join u on u.tid = t.id", "base": ["ok c80aa8e3fb3ab7e52", "ok c80aa8e3fb3ab7e52", "-"], "head": ["ok c059ce8e783ea2f78", "ok c059ce8e783ea2f78", "-"], "pr": "#1029", "why": "a JOIN's column worked out under the name of a field listed beside it was that field's too: each is a column of its own now"},
    {"text": "select t.n + 1 as n, t.n as was, u.v from t join u on u.t_id = t.id", "base": ["ok c709f79fec489a298", "ok c709f79fec489a298", "-"], "head": ["ok cbaaabb28e12d9b01", "ok cbaaabb28e12d9b01", "-"], "pr": "#1029", "why": "a JOIN's column worked out under the name of a field listed beside it was that field's too: each is a column of its own now"},
    {"text": "select t.n + 1 as\n    n, t.n as was, u.v from t join u on u.t_id = t.id", "base": ["ok c709f79fec489a298", "ok c709f79fec489a298", "-"], "head": ["ok cbaaabb28e12d9b01", "ok cbaaabb28e12d9b01", "-"], "pr": "#1029", "why": "a JOIN's column worked out under the name of a field listed beside it was that field's too: each is a column of its own now"},
    {"text": "insert into notes (body, topic) values ('it\\'s', 1);", "base": ["ok cf4e3c263087e03e4", "ok cf4e3c263087e03e4", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a backslash in single quotes began an escape, so '\\' ran on past the quote SQL ends it at: refused now but for a backslash's own"},
    {"text": "insert into notes (body, topic) values ('it\\'s', 1), ('a \\'b\\'', 2);", "base": ["ok c21dade58f2b309c7", "ok c21dade58f2b309c7", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a backslash in single quotes began an escape, so '\\' ran on past the quote SQL ends it at: refused now but for a backslash's own"},
    {"text": "put notes {body: 'it\\'s', topic: 1}", "base": ["ok cdc9846bd107b5d72", "ok cdc9846bd107b5d72", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a backslash in single quotes began an escape, so '\\' ran on past the quote SQL ends it at: refused now but for a backslash's own"},
    {"text": "insert into notes (body) values ('two lines of \\'it\\'\nand its end');", "base": ["ok c701956726c0a4516", "ok c701956726c0a4516", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a backslash in single quotes began an escape, so '\\' ran on past the quote SQL ends it at: refused now but for a backslash's own"},
    {"text": "create statement tidied after insert todos as insert hidden {x: new.id} require 1 else 'don\\'t'", "base": ["ok s4a76b903052d9f4f", "ok s4a76b903052d9f4f", "ok s4a76b903052d9f4f"], "head": ["err", "err", "ok s4a76b903052d9f4f"], "pr": "#1029", "why": "a backslash in single quotes began an escape, so '\\' ran on past the quote SQL ends it at: refused now but for a backslash's own; a stored definition reads as it did"},
    {"text": "create statement noted after set todos as update hidden set x = 2 where id = new.id and \"a\" = lower(\"b\")", "base": ["ok s0af43aa80a61945c", "ok s0af43aa80a61945c", "ok s0af43aa80a61945c"], "head": ["err", "err", "ok s0af43aa80a61945c"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text; a stored definition reads as it did"},
    {"text": "create statement masked after del todos where old.id # 4 = 0\n as insert hidden {x: old.id}", "base": ["ok s6116aeac15cdbc28", "ok s6116aeac15cdbc28", "ok s6116aeac15cdbc28"], "head": ["err", "err", "ok s6116aeac15cdbc28"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now; a stored definition reads as it did"},
    {"text": "create statement nightly every 1d as update todos set title = \"b\" where id = 1", "base": ["ok s6f77c80d0a38105f", "ok s6f77c80d0a38105f", "ok s6f77c80d0a38105f"], "head": ["err", "err", "ok s6f77c80d0a38105f"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text; a stored definition reads as it did"},
    {"text": "create statement taken($t text from event.title) on hook shop scans as update todos set title = \"b\" where title = $t", "base": ["ok s8d9e61968925ca19", "ok s8d9e61968925ca19", "ok s8d9e61968925ca19"], "head": ["err", "err", "ok s8d9e61968925ca19"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text; a stored definition reads as it did"},
    {"text": "get t where şifre # 4 == 0", "base": ["ok c16fa63ea00b69c7b", "ok c16fa63ea00b69c7b", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "get t where t.flags # 4 >= 0", "base": ["ok cad0dddd2095f8784", "ok cad0dddd2095f8784", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "get t where abs(flags) # 4 != 0", "base": ["ok c0694bfb24ea8d71b", "ok c0694bfb24ea8d71b", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "get t where flags # 4 and id = 1", "base": ["ok cddafe028c25bca03", "ok cddafe028c25bca03", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "get t where flags # 4 OR id > 1", "base": ["ok cddafe028c25bca03", "ok cddafe028c25bca03", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "del t where flags # 4 order id limit 1", "base": ["ok cbd70b10af872eb24", "ok cbd70b10af872eb24", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "del t where flags # 4 Returning *", "base": ["ok cbd70b10af872eb24", "ok cbd70b10af872eb24", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "select a from t where flags # 4 offset 5", "base": ["ok cb41481f22881c530", "ok cb41481f22881c530", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "select id from t order by flags # 4 desc limit 10", "base": ["ok cd7595bb9f1d13515", "ok cd7595bb9f1d13515", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "select id from t order by flags # 4 asc, a limit 10", "base": ["ok cd7595bb9f1d13515", "ok cd7595bb9f1d13515", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "delete from t where a and flags # 4 group by b", "base": ["ok c8ab181e3b5da3705", "ok c8ab181e3b5da3705", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "delete from t where flags # (1 << 2) = 0", "base": ["ok cbd70b10af872eb24", "ok cbd70b10af872eb24", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "update t set flags = flags # (1 << 2) where id = 1", "base": ["ok c938d5f4466bf7998", "ok c938d5f4466bf7998", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "update t set flags = flags # (4) where id = 1", "base": ["ok c938d5f4466bf7998", "ok c938d5f4466bf7998", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "get t where flags # ((4)) = 0", "base": ["ok cddafe028c25bca03", "ok cddafe028c25bca03", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "get t where flags # -1 = 0", "base": ["ok cddafe028c25bca03", "ok cddafe028c25bca03", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "get t where flags # - 1 = 0", "base": ["ok cddafe028c25bca03", "ok cddafe028c25bca03", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "get t where flags # ~4 = 0", "base": ["ok cddafe028c25bca03", "ok cddafe028c25bca03", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "get t where flags # +4 = 0", "base": ["ok cddafe028c25bca03", "ok cddafe028c25bca03", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "get t where flags # '4' = 0", "base": ["ok cddafe028c25bca03", "ok cddafe028c25bca03", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "get t where flags # 1.5 = 0", "base": ["ok cddafe028c25bca03", "ok cddafe028c25bca03", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "get t where flags # 4 | $2 = 0", "base": ["ok cddafe028c25bca03", "ok cddafe028c25bca03", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "get t where flags # 4 >> 1 = 0", "base": ["ok cddafe028c25bca03", "ok cddafe028c25bca03", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "get t where flags # 4 in (1, 2)", "base": ["ok cddafe028c25bca03", "ok cddafe028c25bca03", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "get t where flags # 4 not in (1, 2)", "base": ["ok cddafe028c25bca03", "ok cddafe028c25bca03", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "get t where flags # 4 is null", "base": ["ok cddafe028c25bca03", "ok cddafe028c25bca03", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "get t where flags # 4 is not null", "base": ["ok cddafe028c25bca03", "ok cddafe028c25bca03", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "get t where flags # 4 is distinct from 3", "base": ["ok cddafe028c25bca03", "ok cddafe028c25bca03", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "get t where flags # 4 between 1 and 2", "base": ["ok cddafe028c25bca03", "ok cddafe028c25bca03", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "get t where flags # 4 like 'x y'", "base": ["ok cddafe028c25bca03", "ok cddafe028c25bca03", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "get t where flags # 4 not like 'x'", "base": ["ok cddafe028c25bca03", "ok cddafe028c25bca03", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "get t where flags # 4 = a", "base": ["ok cddafe028c25bca03", "ok cddafe028c25bca03", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "get t where flags # 4 = -a and b = 1", "base": ["ok cddafe028c25bca03", "ok cddafe028c25bca03", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "get t where flags # 4 = power(2, 3)", "base": ["ok cddafe028c25bca03", "ok cddafe028c25bca03", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "get t where flags # 4 = (select max(a) from u)", "base": ["ok cddafe028c25bca03", "ok cddafe028c25bca03", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "get t where flags # 4 <> \"x\"", "base": ["ok cddafe028c25bca03", "ok cddafe028c25bca03", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "get t where flags # 4 =", "base": ["ok cddafe028c25bca03", "ok cddafe028c25bca03", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "update t set flags = $1 # 4 where id = 1", "base": ["ok c90fb1f456aad593b", "ok c90fb1f456aad593b", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "update t set flags = 8 # (4) where id = 1", "base": ["ok c655cdf27e1c3bac4", "ok c655cdf27e1c3bac4", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "del t where flags = $1 # 4 and id = 2", "base": ["ok cbc32eff4dc53323b", "ok cbc32eff4dc53323b", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "del t where flags = $1 # 4 or id = 2", "base": ["ok cbc32eff4dc53323b", "ok cbc32eff4dc53323b", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "del t where flags = $1 # 4 limit 1", "base": ["ok cbc32eff4dc53323b", "ok cbc32eff4dc53323b", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "get t where flags = $1 # 4 order by id", "base": ["ok c03bdc10dc5093852", "ok c03bdc10dc5093852", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "delete from docs where a # (1 << 2) = 0", "base": ["ok c4a6342480f1405d9", "ok c4a6342480f1405d9", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "create collection a (s int # 4 = 0\n); del a where s # 4 = 0", "base": ["ok d782dadf03cd44a24 c543c8603c4ee6f60", "ok d782dadf03cd44a24 c543c8603c4ee6f60", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a `#` between two values, PostgreSQL's XOR, began a comment that dropped the rest of its line: refused now"},
    {"text": "get t where len($1) > len(\"abc\")", "base": ["ok cc649aaa7c1b534b0", "ok cc649aaa7c1b534b0", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "get t where lower(\"a\") is distinct from $1", "base": ["ok cd44b040e793009aa", "ok cd44b040e793009aa", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "get t where lower(\"a\") is true", "base": ["ok c5e8e1a76a921f5a0", "ok c5e8e1a76a921f5a0", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "get t where lower(\"a\") not in ('b', $1)", "base": ["ok cbbdea0d18d69da9c", "ok cbbdea0d18d69da9c", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "get t where lower(\"a\") = $1 or b = (get u select max(c))", "base": ["ok ce99759879c64c08b", "ok ce99759879c64c08b", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "get t where lower(\"a\") = 'b' or b in (select c from u)", "base": ["ok c68ea43454d89a64b", "ok c68ea43454d89a64b", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "del t where lower(\"a\") <> $1 and not exists (select from u where u.t_id = t.id)", "base": ["ok c8148c50d65c8f9ca", "ok c8148c50d65c8f9ca", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "get t where 'x' in ('y', lower(\"b\"))", "base": ["ok c82f486d9f3102458", "ok c82f486d9f3102458", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "get t where lower(\"a\") not like $1", "base": ["ok c5c02a29b4b3df23f", "ok c5c02a29b4b3df23f", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "get t where 'b%' like 'b!%' escape lower(\"c\")", "base": ["ok c93818cffe5fe8829", "ok c93818cffe5fe8829", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "get t where $1 ~ lower(\"b\")", "base": ["ok c58ae843331ef03f9", "ok c58ae843331ef03f9", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "get t where $1 has lower(\"b\")", "base": ["ok cc049dfffad0d5db1", "ok cc049dfffad0d5db1", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "get t where $1 between lower(\"b\") and 'x'", "base": ["ok cb91b79bbb440c353", "ok cb91b79bbb440c353", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "get t where $1 between 'x' and lower(\"b\")", "base": ["ok c0581ab8279b91caa", "ok c0581ab8279b91caa", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "get t lookup u on k where lower(\"a\") = $1", "base": ["ok c71f5a4bed127c601", "ok c71f5a4bed127c601", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "set t {a: 1} where lower(\"b\") = $1", "base": ["ok c622116830ef48d86", "ok c622116830ef48d86", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "update t set note = note || \"\\nmore\" where id = 1", "base": ["ok c1cdb2a003338af75", "ok c1cdb2a003338af75", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "update t set note = note || \"\nmore\" where id = 1", "base": ["ok c1cdb2a003338af75", "ok c1cdb2a003338af75", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "get t where lower(\"a\\tb\") = $1", "base": ["ok ceed1a31f9bb80854", "ok ceed1a31f9bb80854", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "get _ where id in (select note from shares where $1 = \"admin\")", "base": ["ok ce17ae7671f88fe35", "ok ce17ae7671f88fe35", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "select distinct t.*, t.a from t t", "base": ["ok ce29b495a20fb27ef", "ok ce29b495a20fb27ef", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "`distinct` over one table's whole rows dropped none, each having an `id`: refused now, the fields to be named"},
    {"text": "select distinct a, x.* from t x", "base": ["ok cfa3225ade15677dd", "ok cfa3225ade15677dd", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "`distinct` over one table's whole rows dropped none, each having an `id`: refused now, the fields to be named"},
    {"text": "select distinct x.*, upper(x.a) as u from t x", "base": ["ok c03b9e0b1888dd7dd", "ok c03b9e0b1888dd7dd", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "`distinct` over one table's whole rows dropped none, each having an `id`: refused now, the fields to be named"},
    {"text": "select distinct *, highlight(b) from t match b 'x'", "base": ["ok c462ec07b5ba81a4d", "ok c462ec07b5ba81a4d", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "`distinct` over one table's whole rows dropped none, each having an `id`: refused now, the fields to be named"},
    {"text": "UPDATE users SET nickname =\n\"firstName\"", "base": ["ok c059f5ba801a6cc6f", "ok c059f5ba801a6cc6f", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a double-quoted text where SQL reads a column was one text for every row: refused now, naming the column, and '..' for the text"},
    {"text": "select id, coalesce(n, '-') as n from w order by n", "base": ["ok cb83de368427cddf3", "ok cb83de368427cddf3", "-"], "head": ["ok ca020dab8dfd3f621", "ok ca020dab8dfd3f621", "-"], "pr": "#1029", "why": "a key of `order` naming a column of the list was the field of that name, and is the column now, as in SQL"},
    {"text": "select id, coalesce(n, '-') as shown from w order by shown", "base": ["ok c91eead8997792128", "ok c91eead8997792128", "-"], "head": ["ok cd96304f07d8a3d89", "ok cd96304f07d8a3d89", "-"], "pr": "#1029", "why": "a key of `order` naming a column of the list was the field of that name, and is the column now, as in SQL"},
    {"text": "select id, coalesce(n + 1, '-') as n from w order by n", "base": ["ok cd89f84a3348c8210", "ok cd89f84a3348c8210", "-"], "head": ["ok cf3f594a421f8a801", "ok cf3f594a421f8a801", "-"], "pr": "#1029", "why": "a key of `order` naming a column of the list was the field of that name, and is the column now, as in SQL"},
    {"text": "select o.user_id / 2 as id, count(*) from users u join orders o on o.user_id = u.id group by 1 order by 1", "base": ["ok c0179a9a0be5cc13a", "ok c0179a9a0be5cc13a", "-"], "head": ["ok c48c92b776794c045", "ok c48c92b776794c045", "-"], "pr": "#1029", "why": "a JOIN read as one table's `get` has the key it is joined on by that table's name, and every `id` was it: each name is told by its table first, and one the list gives to another item is refused"},
    {"text": "select u.id as who, max(o.id) as id from users u join orders o on o.user_id = u.id group by u.id order by u.id", "base": ["ok c16c84250b1a091fe", "ok c16c84250b1a091fe", "-"], "head": ["ok c72d95e766e314860", "ok c72d95e766e314860", "-"], "pr": "#1029", "why": "a JOIN read as one table's `get` has the key it is joined on by that table's name, and every `id` was it: each name is told by its table first, and one the list gives to another item is refused"},
    {"text": "select s as n, count(*) as c, sum(n) as count from t group by s order by count(*) desc, 1", "base": ["ok cadd010d7c2d37c51", "ok cadd010d7c2d37c51", "-"], "head": ["ok caf892dca8cbf7d26", "ok caf892dca8cbf7d26", "-"], "pr": "#1029", "why": "an order over groups by `count(*)` was by the item called `count`, whatever that was: it is the item that counts now, and no column where none does"},
    {"text": "get t select s as n, count(*) as c, sum(n) as count group s order count(*) desc, n", "base": ["ok cadd010d7c2d37c51", "ok cadd010d7c2d37c51", "-"], "head": ["ok caf892dca8cbf7d26", "ok caf892dca8cbf7d26", "-"], "pr": "#1029", "why": "an order over groups by `count(*)` was by the item called `count`, whatever that was: it is the item that counts now, and no column where none does"},
    {"text": "select s as k, max(n) as most from t group by s order by s desc", "base": ["ok c7c66fe5eeb775d24", "ok c7c66fe5eeb775d24", "-"], "head": ["ok cb39fedb73511ddeb", "ok cb39fedb73511ddeb", "-"], "pr": "#1029", "why": "an order over groups by what an item is, and not what it is called, was no column of the list at the run: it is the item now"},
    {"text": "select z.s as k, max(n) as most from t z group by z.s order by z.s desc", "base": ["ok c7c66fe5eeb775d24", "ok c7c66fe5eeb775d24", "-"], "head": ["ok cb39fedb73511ddeb", "ok cb39fedb73511ddeb", "-"], "pr": "#1029", "why": "an order over groups by what an item is, and not what it is called, was no column of the list at the run: it is the item now"},
    {"text": "select z.s as k, max(n) as most from t z group by z.s order by max(z.n) desc", "base": ["ok cbaf3b61591e660f3", "ok cbaf3b61591e660f3", "-"], "head": ["ok c6b60be3cac30d905", "ok c6b60be3cac30d905", "-"], "pr": "#1029", "why": "an order over groups by what an item is, and not what it is called, was no column of the list at the run: it is the item now"},
    {"text": "select z.s as k from t z group by z.s order by s desc", "base": ["ok c28f76ad1cea885db", "ok c28f76ad1cea885db", "-"], "head": ["ok cf2462fe5dd8c3d2c", "ok cf2462fe5dd8c3d2c", "-"], "pr": "#1029", "why": "an order over groups by what an item is, and not what it is called, was no column of the list at the run: it is the item now"},
    {"text": "select s, sum(n) as count from t group by s order by count(*) desc", "base": ["ok cc2ac7385f9c9ea3c", "ok cc2ac7385f9c9ea3c", "-"], "head": ["ok c221ab16b0add1498", "ok c221ab16b0add1498", "-"], "pr": "#1029", "why": "an order over groups by `count(*)` was by the item called `count`, whatever that was: it is the item that counts now, and no column where none does"},
    {"text": "get t select s, sum(n) as count group s order count(*) desc", "base": ["ok cc2ac7385f9c9ea3c", "ok cc2ac7385f9c9ea3c", "-"], "head": ["ok c221ab16b0add1498", "ok c221ab16b0add1498", "-"], "pr": "#1029", "why": "an order over groups by `count(*)` was by the item called `count`, whatever that was: it is the item that counts now, and no column where none does"},
    {"text": "get t select a, count(*) as n group a order count(*) desc", "base": ["ok cfe822126e5672728", "ok cfe822126e5672728", "-"], "head": ["ok cc42f00b02c4a585f", "ok cc42f00b02c4a585f", "-"], "pr": "#1029", "why": "an order over groups by `count(*)` was by the item called `count`, whatever that was: it is the item that counts now, and no column where none does"},
    {"text": "select u.id, count(*) from users u join orders o on o.user_id = u.id group by u.id, o.id", "base": ["ok cbc8119a525b3c51d", "ok cbc8119a525b3c51d", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a JOIN read as one table's `get` has the key it is joined on by that table's name, and every `id` was it: each name is told by its table first, and one the list gives to another item is refused"},
    {"text": "select u.id, count(*) from users u join orders o on o.user_id = u.id group by u.id order by o.id", "base": ["ok caa9582ef4fdb21ef", "ok caa9582ef4fdb21ef", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a JOIN read as one table's `get` has the key it is joined on by that table's name, and every `id` was it: each name is told by its table first, and one the list gives to another item is refused"},
    {"text": "select u.id, count(*) from users u join orders o on o.user_id = u.id group by u.id having o.id > 2", "base": ["ok c94ec4b795b45de94", "ok c94ec4b795b45de94", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a JOIN read as one table's `get` has the key it is joined on by that table's name, and every `id` was it: each name is told by its table first, and one the list gives to another item is refused"},
    {"text": "delete from users where id in (select u.id from users u join orders o on o.user_id = u.id group by u.id, o.id having count(*) > 1)", "base": ["ok c4c528000d86646f0", "ok c4c528000d86646f0", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a JOIN read as one table's `get` has the key it is joined on by that table's name, and every `id` was it: each name is told by its table first, and one the list gives to another item is refused"},
    {"text": "get p lookup c on p_id select v, sum(n) as count group v order count(*) desc", "base": ["ok caea04c922ae1a1b3", "ok caea04c922ae1a1b3", "-"], "head": ["ok c24a4aea80260dbd2", "ok c24a4aea80260dbd2", "-"], "pr": "#1029", "why": "an order over groups by `count(*)` was by the item called `count`, whatever that was: it is the item that counts now, and no column where none does"},
    {"text": "select o.* from u join o on o.user_id = u.id order by id desc limit 2", "base": ["ok cd3f039e42f80daf5", "ok cd3f039e42f80daf5", "-"], "head": ["ok caa1de6ce5b90af76", "ok caa1de6ce5b90af76", "-"], "pr": "#1029", "why": "beside every column of a table after the first, `o.*`, an order's name with no table was the first table's, where SQL's is the list's: `id` is that table's now, and one that may be either's is refused"},
    {"text": "select distinct o.* from u join o on o.user_id = u.id order by id limit 3", "base": ["ok c144166aa63ca432f", "ok c144166aa63ca432f", "-"], "head": ["ok c88867d8a0b35a81f", "ok c88867d8a0b35a81f", "-"], "pr": "#1029", "why": "beside every column of a table after the first, `o.*`, an order's name with no table was the first table's, where SQL's is the list's: `id` is that table's now, and one that may be either's is refused"},
    {"text": "select o.* from u join o on o.user_id = u.id order by n", "base": ["ok cffe713a435d6921a", "ok cffe713a435d6921a", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "beside every column of a table after the first, `o.*`, an order's name with no table was the first table's, where SQL's is the list's: `id` is that table's now, and one that may be either's is refused"},
    {"text": "select\n    u.id, count(*) from users u join orders o on o.user_id = u.id group by\n    u.id, o.id", "base": ["ok cbc8119a525b3c51d", "ok cbc8119a525b3c51d", "-"], "head": ["err", "err", "-"], "pr": "#1029", "why": "a JOIN read as one table's `get` has the key it is joined on by that table's name, and every `id` was it: each name is told by its table first, and one the list gives to another item is refused"},
]

# The words a statement begins with: FennecQL's, SQL's that it reads, and
# those that are refused naming what to write. A text whose first word is
# another is no statement.
WORDS = {
    "get", "select", "put", "insert", "set", "update", "del", "delete", "create",
    "drop", "alter", "explain", "collections", "describe", "compact", "truncate",
    "begin", "start", "commit", "rollback", "call", "statements",
}

# A text's kind, its first statement's leading words: the longest of these
# it begins with, else its first word (`kind`).
KINDS = (
    "create or replace statement", "create unique index", "create statement",
    "create collection", "create table", "create index", "drop statement",
    "drop collection", "drop table", "drop index", "alter collection",
    "alter table", "explain get", "explain select", "describe statement",
    "insert into", "delete from", "start transaction",
)

# The kinds the hand-written list holds five texts of at least: every
# statement fennec-ql reads, every SQL spelling of one, and every SQL word
# it refuses naming what to write.
REQUIRED_KINDS = (
    "get", "put", "insert", "set", "del", "explain get", "collections", "describe",
    "compact", "create collection", "drop collection", "create index",
    "create unique index", "drop index", "alter collection", "create statement",
    "create or replace statement", "drop statement", "statements",
    "describe statement", "call",
    "select", "insert into", "update", "delete from", "explain select",
    "create table", "alter table", "drop table", "call (sql)", "truncate",
    "begin", "start transaction", "commit", "rollback",
)

# The other statements fennec-ql's parser refuses by name, naming what to
# write (`Parser::statement`, `create`, `drop`, `alter`, `explain`): the
# hand-written list holds two texts at least of each path of a refusal,
# where a kind read has many paths to hold. Matched from a text's start.
REFUSED_KINDS = (
    ("create function", r"create\s+function\b"),
    ("create procedure", r"create\s+procedure\b"),
    ("create or replace function", r"create\s+or\s+replace\s+(function|procedure)\b"),
    ("create or replace, no statement", r"create\s+or\s+replace\s+(?!statement\b|function\b|procedure\b)\w"),
    ("create trigger", r"create\s+trigger\b"),
    ("create extension", r"create\s+extension\b"),
    ("create temp table", r"create\s+(temp|temporary|unlogged)\b"),
    ("drop function", r"drop\s+function\b"),
    ("drop procedure", r"drop\s+procedure\b"),
    ("drop trigger", r"drop\s+trigger\b"),
    ("a leading join", r"(join|inner|left|right|full|cross)\b"),
    ("a name, then join", r"(?!(join|inner|left|right|full|cross|outer)\b)[A-Za-z_]\w*\s+join\b"),
    ("alter ... modify", r"alter\s+collection\s+\S+\s+(alter|modify|set|change|retype)\s+(?!(field\s+)?\S+\s*@)"),
    ("alter field @other", r"alter\s+collection\s+\S+\s+alter\s+(field\s+)?\S+\s*@(?!ttl\b|sorted\b)"),
    ("alter collection, another change",
     r"alter\s+collection\s+\S+\s+(?!(add|drop|rename|alter|modify|set|change|retype)\b)\w"),
    ("explain, no get", r"explain\s+(?!get\b|select\b)\w"),
)

SOURCES = {
    ".rs": ('"',),
    ".js": ('"', "'", "`"),
    ".mjs": ('"', "'", "`"),
    ".cjs": ('"', "'", "`"),
    ".ts": ('"', "'", "`"),
    ".tsx": ('"', "'", "`"),
    ".py": ('"', "'"),
    ".go": ('"', "`"),
    ".cs": ('"',),
    ".swift": ('"',),
    ".kt": ('"',),
    ".dart": ('"', "'"),
}

# How much of a failure is printed: the texts shown whole, and the lines of
# each reading's forms that differ.
SHOWN_TEXTS = 20
SHOWN_LINES = 12


def begins_statement(text):
    word = re.match(r"\s*([A-Za-z_]+)", text)
    return bool(word) and word.group(1).lower() in WORDS


def kind(text):
    """A text's kind: the leading words of its first statement, lowered --
    SQL's `CALL f(...)` apart from FennecQL's `call`."""
    words = [w.lower() for w in re.findall(r"[A-Za-z_]+", text)[:4]]
    lead = " ".join(words)
    for k in KINDS:
        if lead == k or lead.startswith(k + " "):
            return k
    if words[:1] == ["call"] and re.match(r"\s*call\s+[A-Za-z_][\w.]*\s*\(", text, re.I):
        return "call (sql)"
    return words[0] if words else ""


def tracked(ref=None, repo=ROOT):
    """The paths git tracks: this checkout's, or a ref's tree."""
    cmd = ["git", "ls-tree", "-r", "-z", "--name-only", ref] if ref else ["git", "ls-files", "-z"]
    out = subprocess.run(cmd, cwd=repo, check=True, stdout=subprocess.PIPE).stdout.decode()
    return [p for p in out.split("\0") if p]


def read(root, path):
    try:
        with open(os.path.join(root, path), encoding="utf-8") as f:
            return f.read()
    except (UnicodeDecodeError, FileNotFoundError, IsADirectoryError):
        return None


def block(add, text, where):
    """A block whole, and each of its lines that begins a statement."""
    add(text, where)
    for line in text.splitlines():
        if begins_statement(line):
            add(line, where)


def spans(add, text, where):
    """Each inline code span, between single backticks, that begins one."""
    for m in re.finditer(r"(?<!`)`([^`\n]+)`(?!`)", text):
        if begins_statement(m.group(1)):
            add(m.group(1), where)


def from_html(add, text, where):
    for m in re.finditer(r'<pre data-lang="(fennecql|sql)"[^>]*>(.*?)</pre>', text, re.S):
        body = re.sub(r"<[^>]+>", "", m.group(2))
        block(add, html.unescape(body), where)
    for m in re.finditer(r"<code>(.*?)</code>", text, re.S):
        code = html.unescape(re.sub(r"<[^>]+>", "", m.group(1)))
        if begins_statement(code):
            add(code, where)


def from_markdown(add, text, where):
    for m in re.finditer(r"^```(fennecql|sql)\s*\n(.*?)^```", text, re.S | re.M):
        block(add, m.group(2), where)
    spans(add, re.sub(r"^```.*?^```", "", text, flags=re.S | re.M), where)


def from_json(add, value, where):
    if isinstance(value, str):
        if begins_statement(value):
            block(add, value, where)
    elif isinstance(value, list):
        for v in value:
            from_json(add, v, where)
    elif isinstance(value, dict):
        for v in value.values():
            from_json(add, v, where)


def from_list(add, text, where):
    """The hand-written list: a text a line, `#` a comment's line. A text
    is kept as written, a refusal too: each line is one."""
    for line in text.splitlines():
        if line.strip() and not line.lstrip().startswith("#"):
            add(line, where)


def unescape(raw, quote):
    """A string literal's text, its common escapes read; a Rust line ending
    in a backslash joined to the next line's text."""
    out, i = [], 0
    while i < len(raw):
        c = raw[i]
        if c == "\\" and i + 1 < len(raw):
            n = raw[i + 1]
            if n == "\n":
                i += 2
                while i < len(raw) and raw[i] in " \t":
                    i += 1
                continue
            out.append({"n": "\n", "t": "\t", "r": "\r", "0": "\0"}.get(n, n))
            i += 2
            continue
        out.append(c)
        i += 1
    return "".join(out)


def from_source(add, text, where, quotes):
    """String literals that begin a statement, and the comments' code spans."""
    rust = where.endswith(".rs")
    i, n = 0, len(text)
    while i < n:
        c = text[i]
        # Comments: a line's, or a block's; their code spans are texts too.
        if text.startswith("//", i) or (c == "#" and where.endswith(".py")):
            end = text.find("\n", i)
            end = n if end < 0 else end
            spans(add, text[i:end], where)
            i = end
            continue
        if text.startswith("/*", i):
            end = text.find("*/", i + 2)
            end = n if end < 0 else end + 2
            spans(add, text[i:end], where)
            i = end
            continue
        # Rust's raw strings: r"..", r#".."#.
        if rust and c == "r" and (i == 0 or not (text[i - 1].isalnum() or text[i - 1] == "_")):
            m = re.match(r'r(#*)"', text[i:])
            if m:
                close = '"' + m.group(1)
                start = i + len(m.group(0))
                end = text.find(close, start)
                if end < 0:
                    break
                body = text[start:end]
                if begins_statement(body):
                    block(add, body, where)
                i = end + len(close)
                continue
        # Rust's character literals and lifetimes hold no statement.
        if c in quotes:
            triple = text.startswith(c * 3, i) and c != "`"
            close = c * 3 if triple else c
            j = i + len(close)
            while j < n:
                if text[j] == "\\" and c != "`":
                    j += 2
                    continue
                if text.startswith(close, j):
                    break
                if not triple and c != "`" and text[j] == "\n" and not rust:
                    break
                j += 1
            body = text[i + len(close):j]
            if begins_statement(body):
                body = body if c == "`" else unescape(body, c)
                block(add, body, where)
            i = j + len(close)
            continue
        i += 1


def harvest(root=ROOT, paths=None):
    """The texts of the files `paths` names under `root`: by default this
    checkout's, as git tracks them."""
    texts, seen = [], set()

    def add(text, where):
        t = text.strip()
        if t and t not in seen:
            seen.add(t)
            texts.append({"text": t, "from": where})

    for path in tracked() if paths is None else paths:
        ext = os.path.splitext(path)[1]
        if path.startswith(("target/", "node_modules/")) or "/node_modules/" in path:
            continue
        if path == LISTED:
            body = read(root, path)
            if body:
                from_list(add, body, path)
        elif ext == ".html" and path.startswith("site/"):
            body = read(root, path)
            if body:
                from_html(add, body, path)
        elif ext == ".md":
            body = read(root, path)
            if body:
                from_markdown(add, body, path)
        elif ext == ".json" and path.startswith("integrations/"):
            body = read(root, path)
            try:
                from_json(add, json.loads(body), path) if body else None
            except ValueError:
                pass
        elif ext in SOURCES and not path.endswith(".min.js"):
            body = read(root, path)
            if body:
                from_source(add, body, path, SOURCES[ext])
    return texts


def merged(*lists):
    """Texts from several harvests, each once, the first's `from` kept."""
    out, seen = [], set()
    for texts in lists:
        for t in texts:
            if t["text"] not in seen:
                seen.add(t["text"])
                out.append(t)
    return out


# ------------------------------------------------------------------ reading


def commit_of(ref, repo=ROOT):
    return subprocess.run(["git", "rev-parse", f"{ref}^{{commit}}"], cwd=repo, check=True,
                          stdout=subprocess.PIPE).stdout.decode().strip()


def extract(ref, into, paths=None, repo=ROOT):
    """`ref`'s tree -- or those of `paths` it holds -- written under `into`
    from `git archive`: no worktree registered, nothing of git's left. Its
    files keep the commit's time, older than any build since: a target is
    a commit's own (`target_for`), never another tree's reused."""
    if paths is not None:
        held = set(subprocess.run(["git", "ls-tree", "--name-only", ref], cwd=repo, check=True,
                                  stdout=subprocess.PIPE).stdout.decode().split("\n"))
        paths = [p for p in paths if p in held]
    out = subprocess.run(["git", "archive", "--format=tar", ref, "--", *(paths or [])],
                         cwd=repo, check=True, stdout=subprocess.PIPE).stdout
    with tarfile.open(fileobj=io.BytesIO(out)) as tar:
        tar.extractall(into, filter="data")


def unpacked(root, role):
    """A directory under the builds' root to unpack a tree into,
    `trees/<role>-<pid>`, empty: a run killed before it removed its own
    leaves it for the next run's `clear_leftovers`, where one in the
    system's temporary directory stayed for good."""
    path = os.path.join(root, "trees", f"{role}-{os.getpid()}")
    shutil.rmtree(path, ignore_errors=True)
    os.makedirs(path)
    return path


def alive(pid):
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    return True


def clear_leftovers(root):
    """The trees runs that are gone left under the builds' root, removed;
    a live run's -- another checkout's, sharing the root -- kept."""
    d = os.path.join(root, "trees")
    for name in os.listdir(d) if os.path.isdir(d) else []:
        m = re.fullmatch(r"[a-z]+-(\d+)", name)
        if m and not alive(int(m.group(1))):
            shutil.rmtree(os.path.join(d, name), ignore_errors=True)


def targets():
    """Where the builds go: `$FENNECQL_CORPUS_TARGET` -- CI's, outside
    the `target/` its cache saves, where two builds were 306 MB more of
    it -- or this checkout's `target/fennecql-corpus`."""
    return os.environ.get("FENNECQL_CORPUS_TARGET") or os.path.join(ROOT, "target", "fennecql-corpus")


def head_target(root, checkout=ROOT):
    """The target a checkout's own tree is built into: `head-<key>`, the
    key a hash of the checkout's absolute path, so no other checkout
    shares it. Two checkouts sharing one `$FENNECQL_CORPUS_TARGET` and one
    `head`, the second written before the first was built, the second was
    taken as built -- cargo's freshness is by file time and by paths within
    the workspace, alike in both -- and a change failing 6 texts passed
    (`test_two_checkouts_sharing_a_target_are_each_built`). One checkout's
    own changes are newer than its build, as cargo needs. Another
    checkout's is left alone: it may be building now."""
    where = os.path.realpath(os.path.abspath(checkout))
    return os.path.join(root, "head-" + hashlib.sha256(where.encode()).hexdigest()[:12])


def target_for(root, role, commit):
    """The target a commit's tree is built into, `<role>-<commit>`, the
    role's others removed. A tree unpacked from `git archive` keeps its
    commit's file times and sits at the path of the last one in cargo's
    eyes (a workspace's members are hashed by their path within it), so
    built into one target after another tree, it was taken as built: the
    last tree's reading, in a tenth of a second."""
    mine = f"{role}-{commit[:12]}"
    if os.path.isdir(root):
        for name in os.listdir(root):
            if name.startswith(role + "-") and name != mine:
                shutil.rmtree(os.path.join(root, name), ignore_errors=True)
    return os.path.join(root, mine)


def toolchain():
    """This tree's pinned compiler, which every tree is built with: a tag
    naming `stable` would otherwise build with whatever that is today."""
    text = read(ROOT, "rust-toolchain.toml") or ""
    m = re.search(r'^channel\s*=\s*"([^"]+)"', text, re.M)
    return m.group(1) if m else None


def build_env(target):
    """A build's environment: unoptimised -- two trees build in a minute,
    where `release`'s LTO took several -- with overflow checks and debug
    assertions off, so a text reads as the released parser reads it; with
    this tree's compiler; and offline, so a tree's build reaches no
    network, whatever its lock file names."""
    env = dict(os.environ, CARGO_TARGET_DIR=target, CARGO_PROFILE_DEV_DEBUG="0",
               CARGO_PROFILE_DEV_OVERFLOW_CHECKS="false",
               CARGO_PROFILE_DEV_DEBUG_ASSERTIONS="false", CARGO_NET_OFFLINE="true")
    channel = toolchain()
    if channel:
        env["RUSTUP_TOOLCHAIN"] = channel
    return env


def build(tree, target, example=None):
    """`tree`'s fennec-ql with this tree's `corpus` example (or `example`),
    the path of the program built."""
    if os.path.abspath(tree) != ROOT or example:
        os.makedirs(os.path.join(tree, os.path.dirname(EXAMPLE)), exist_ok=True)
        shutil.copy(example or os.path.join(ROOT, EXAMPLE), os.path.join(tree, EXAMPLE))
    subprocess.run([CARGO, "build", "-q", "-p", "fennec-ql", "--example", "corpus"],
                   cwd=tree, env=build_env(target), check=True)
    return os.path.join(target, "debug", "examples", "corpus")


def run(exe, texts, forms=False):
    """The grammar's epoch `exe` was built under, and each text's three
    readings by it, in order: words, or (`forms`) each statement's form."""
    data = "\n".join(json.dumps(t["text"], ensure_ascii=False) for t in texts) + "\n"
    args = [exe, "forms"] if forms else [exe]
    out = subprocess.run(args, input=data.encode("utf-8"), stdout=subprocess.PIPE, check=True).stdout
    lines = out.decode().split("\n")
    epoch = int(lines[0].split()[1])
    rows = [tuple(line.split("\t")) for line in lines[1:len(texts) + 1]]
    assert len(rows) == len(texts) and all(len(r) == 3 for r in rows), (len(rows), len(texts))
    return epoch, rows


def unescape_line(s):
    """A reading as the example wrote it on one line, read back."""
    out, i = [], 0
    while i < len(s):
        if s[i] == "\\" and i + 1 < len(s):
            out.append({"t": "\t", "n": "\n", "r": "\r"}.get(s[i + 1], s[i + 1]))
            i += 2
        else:
            out.append(s[i])
            i += 1
    return "".join(out)


def forms_of(reading):
    """A `forms` reading's statements' forms, or None for a refusal."""
    r = unescape_line(reading)
    return r.split("\x1e")[1:] if r.startswith("ok") else None


def cargo_version(tree):
    """The workspace's version in `tree`'s Cargo.toml."""
    m = re.search(r'^version\s*=\s*"([^"]+)"', read(tree, "Cargo.toml") or "", re.M)
    return m.group(1) if m else "0"


def major(version):
    """The major whose contract a version or a tag is held to: `v0.2.0` 0,
    `1.4.2` 1. A candidate of a major's first release is still the major
    before's, `1.0.0-rc.1` 0 and `2.0.0-rc.1` 1: its API carries no promise
    (RELEASING.md, "1.0"), so what a candidate shows to be a trap is refused
    before its release, by an entry, as against any 0.x base --
    `1.1.0-rc.1` comes after 1.0 and is 1."""
    m = re.match(r"v?(\d+)(\.0\.0-)?", version)
    if not m:
        return 0
    return max(int(m.group(1)) - (m.group(2) is not None), 0)


# ------------------------------------------------------------------ a frozen corpus


def frozen_path(name, root=ROOT):
    return os.path.join(root, FROZEN, f"{name}.jsonl")


def frozen_names(root=ROOT):
    """Every corpus frozen under `integrations/fennecql-corpus/`, by name:
    each a tag's, kept for good -- a text a later tree no longer holds is
    still held to the reading the tag gave it."""
    d = os.path.join(root, FROZEN)
    return sorted(f[:-len(".jsonl")] for f in os.listdir(d) if f.endswith(".jsonl")) if os.path.isdir(d) else []


def default_stored(parse):
    """A reading's stored one where the file leaves it out: the definition
    itself, where the text is one alone, else none (`-`)."""
    words = parse.split()
    one = parse.startswith("ok ") and len(words) == 2 and words[1].startswith("s")
    return parse if one else "-"


def norm(reading):
    """A reading as a frozen corpus and an entry keep it: a refusal's words
    are free to change, so any refusal is `err`."""
    return reading if reading.startswith(("ok", "-")) or reading == "panic" else "err"


def frozen_rows(texts, rows, keep=()):
    """The lines of a frozen corpus: each text a reading of which parsed,
    and each text of `keep` (the hand-written list) whatever it read, a
    refusal as `err` alone, `exact` and `stored` only where they are not
    what `parse` makes them."""
    out = []
    for t, (parse, exact, stored) in zip(texts, rows):
        parse, exact, stored = (r if r.startswith(("ok", "-")) else "err" for r in (parse, exact, stored))
        if not any(r.startswith("ok") for r in (parse, exact, stored)) and t["text"] not in keep:
            continue
        line = {"text": t["text"], "from": t["from"], "parse": parse}
        if exact != parse:
            line["exact"] = exact
        if stored != default_stored(parse):
            line["stored"] = stored
        out.append(line)
    return out


def read_frozen(path):
    """A frozen corpus' head, texts and readings."""
    with open(path, encoding="utf-8") as f:
        lines = [json.loads(line) for line in f if line.strip()]
    head, texts, rows = lines[0], [], []
    for line in lines[1:]:
        texts.append({"text": line["text"], "from": line["from"]})
        parse = line["parse"]
        rows.append((parse, line.get("exact", parse), line.get("stored", default_stored(parse))))
    return head, texts, rows


def version_key(name):
    """A tag's place among releases -- `v0.2.0` before `v0.10.0`, a
    release candidate before its release -- or None for a name that is no
    version."""
    m = re.fullmatch(r"v?(\d+)\.(\d+)\.(\d+)(?:-([0-9A-Za-z.-]+))?", name)
    if not m:
        return None
    pre = m.group(4)
    ids = tuple((0, int(x), "") if x.isdigit() else (1, 0, x) for x in pre.split(".")) if pre else ()
    return (int(m.group(1)), int(m.group(2)), int(m.group(3)), 0 if pre else 1, ids)


def earlier_corpora(tag, root=ROOT):
    """The corpora frozen at tags before `tag`, oldest first: a later
    tag's would hold texts read by a later grammar, which the tag's reading
    of them would then hold back."""
    mine = version_key(tag)
    named = [(version_key(n), n) for n in frozen_names(root)]
    return [n for k, n in sorted(x for x in named if x[0] is not None) if mine is not None and k < mine]


def freeze_texts(tree_texts, listed, earlier, root=ROOT):
    """What a freeze reads: the tag's tree's texts, the hand-written list's,
    and the texts each earlier frozen corpus holds that neither does -- the
    texts deleted since, held from now on to the tag's reading too, not to
    an older release's alone. With how many each earlier one added."""
    texts = merged(tree_texts, listed)
    seen = {t["text"] for t in texts}
    added = {}
    for name in earlier:
        _, held, _ = read_frozen(frozen_path(name, root))
        new = [t for t in held if t["text"] not in seen]
        seen.update(t["text"] for t in new)
        texts += new
        added[name] = len(new)
    return texts, added


def may_write(path, replace):
    """A frozen corpus is added, never replaced: once landed, its tag's
    reading is the one thing no later tree can give again."""
    if os.path.exists(path) and not replace:
        sys.exit(f"{path} is frozen: a frozen corpus is added, never replaced "
                 "(--replace only before it lands)")


def freeze(tag, replace=False, into=None):
    """The texts `tag`'s tree holds, the hand-written list's and those of
    the corpora frozen before it, read by `tag`'s own parser, written as
    the corpus frozen at it -- or into `into`, to see a freeze give a
    committed file again."""
    path = into or frozen_path(tag)
    may_write(path, replace)
    commit = commit_of(tag)
    target_root = targets()
    scratch = unpacked(target_root, "freeze")
    try:
        tree = os.path.join(scratch, "tree")
        extract(commit, tree)
        listed = harvest(ROOT, [LISTED])
        texts, earlier = freeze_texts(harvest(tree, tracked(commit)), listed, earlier_corpora(tag))
        exe = build(tree, target_for(target_root, "freeze", commit))
        epoch, rows = run(exe, texts)
    finally:
        shutil.rmtree(scratch, ignore_errors=True)
    kept = frozen_rows(texts, rows, {t["text"] for t in listed})
    head = {"tag": tag, "commit": commit, "epoch": epoch, "texts": len(texts), "kept": len(kept),
            "listed": len(listed),
            "written": f"python3 tools/fennecql_corpus.py --freeze {tag}: the tag's tree's texts "
                       f"and {LISTED}'s, each read by the tag's fennec-ql with this tree's corpus "
                       "example; a harvested text every reading refused is left out"}
    if earlier:
        # The texts each earlier corpus added that the tag's tree and the
        # list did not hold: v0.2.0's, the first, has none to name.
        head["earlier"] = earlier
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, "w", encoding="utf-8") as f:
        for line in [head] + kept:
            f.write(json.dumps(line, ensure_ascii=False, sort_keys=False) + "\n")
    print(f"{path}: {len(kept)} of {len(texts)} texts, epoch {epoch}, {tag} at {commit[:12]}")


# ------------------------------------------------------------------ judging


DIGESTS = ("c", "e", "s")
READINGS = ("parse", "parse_exact", "stored_definition")


def judge(head, base):
    """One reading against the other's: `panic` (it panics, whatever BASE
    did), `same`, `changed` (both parsed), `refused` (it parsed before),
    `parses` (it was refused) or `reworded`."""
    if head == "panic":
        return "panic"
    if head == base:
        return "same"
    h_ok, b_ok = head.startswith("ok"), base.startswith("ok")
    if h_ok and b_ok:
        return "changed"
    if b_ok:
        return "refused"
    if h_ok:
        return "parses"
    # A frozen corpus keeps no refusal's words: any refusal is the same.
    if "err" in (head, base) and norm(head) == norm(base):
        return "same"
    return "reworded"


def digest_word(word):
    return word[:1] in DIGESTS


def moves_digest(head_row, base_row):
    """Whether the change between two rows moves a digest: a `c`, `e` or
    `s` word read otherwise -- word by word, a statement no definition
    holds read otherwise beside one moving nothing -- or a definition's
    stored reading changed or refused: what an open would mark broken."""
    for i, (h, b) in enumerate(zip(head_row, base_row)):
        verdict = judge(h, b)
        if i == 2 and verdict in ("changed", "refused"):
            return True
        if verdict != "changed":
            continue
        hw, bw = h.split()[1:], b.split()[1:]
        if len(hw) != len(bw):
            # Read as another number of statements: none is the one it was.
            if any(digest_word(w) for w in hw + bw):
                return True
            continue
        if any(x != y and (digest_word(x) or digest_word(y)) for x, y in zip(hw, bw)):
            return True
    return False


def entry_key(text, base_row, head_row):
    return (text, tuple(norm(r) for r in base_row), tuple(norm(r) for r in head_row))


def claim(entry):
    """An entry's `same_meaning`, where it says something."""
    said = entry.get("same_meaning")
    return said.strip() if isinstance(said, str) and said.strip() else None


def entry_errors(accepted):
    """What is wrong with entries of ACCEPTED, refused before anything
    runs: a `same_meaning` that says nothing claims nothing."""
    return [f"an ACCEPTED entry's same_meaning says nothing: {json.dumps(a['text'], ensure_ascii=False)[:120]} "
            "-- say why the statement means what it meant, or raise GRAMMAR_EPOCH and name it (`epoch`)"
            for a in accepted if "same_meaning" in a and not claim(a)]


def needs(head_row, base_row, base_major):
    """What lets a change of a text through beside its entry: `epoch` --
    `GRAMMAR_EPOCH` raised past BASE's, where a digest moved (against a 0.x
    BASE its stored reading's alone) or a text a 1.x BASE read is refused --
    `meaning` -- the epoch, or `same_meaning`, where a 1.x BASE's statement
    no definition holds is read otherwise -- or None, the entry alone."""
    verdicts = [judge(x, y) for x, y in zip(head_row, base_row)]
    moved = moves_digest(head_row, base_row)
    if moved and (base_major >= 1 or verdicts[2] in ("changed", "refused")):
        return "epoch"
    if base_major >= 1 and "refused" in verdicts:
        return "epoch"
    if base_major >= 1 and "changed" in verdicts:
        return "meaning"
    return None


def entry_for(text, head_row, base_row, base_major=0):
    """The ACCEPTED entry naming this change, ready to paste: against a 1.x
    BASE, a statement read otherwise asks for its `same_meaning`, which an
    entry may hold only where it says something."""
    entry = {"text": text, "base": [norm(r) for r in base_row], "head": [norm(r) for r in head_row],
             "pr": "#", "why": ""}
    if needs(head_row, base_row, base_major) == "meaning":
        entry["same_meaning"] = ""
    return entry


def compare(texts, head_rows, base_rows, head_epoch, base_epoch, accepted=(), base_major=0):
    """Each text's readings against BASE's, grouped, each as (text, head's
    row, BASE's): `changed`, `refused` and `panics` fail the check unless
    an entry of `accepted` names the change, `parses` and `reworded` are
    told; `unmatched` holds the entries naming no change here, and
    `claimed` (text, claim) every accepted entry's `same_meaning`."""
    entries = {entry_key(a["text"], a["base"], a["head"]): a for a in accepted}
    groups = {k: [] for k in ("changed", "refused", "panics", "parses", "reworded", "accepted", "held",
                              "claimed")}
    used = set()
    same = 0
    for t, h, b in zip(texts, head_rows, base_rows):
        verdicts = [judge(x, y) for x, y in zip(h, b)]
        same += verdicts.count("same")
        if "panic" in verdicts:
            groups["panics"].append((t, h, b))
        elif "changed" in verdicts or "refused" in verdicts:
            key = entry_key(t["text"], b, h)
            entry = entries.get(key)
            if entry:
                used.add(key)
                # A refusal of what a 1.x release read is a break of the
                # contract (compatibility.md): a major version, as a
                # digest moved is; a 1.x statement read otherwise is one
                # unless its meaning is said to be the same.
                need = needs(h, b, base_major)
                raised = head_epoch > base_epoch and entry.get("epoch") == head_epoch
                if need is None or raised or (need == "meaning" and claim(entry)):
                    groups["accepted"].append((t, h, b))
                    if claim(entry):
                        groups["claimed"].append((t, claim(entry)))
                    continue
                groups["held"].append((t, h, b))
            groups["changed" if "changed" in verdicts else "refused"].append((t, h, b))
        elif "parses" in verdicts:
            groups["parses"].append((t, h, b))
        elif "reworded" in verdicts:
            groups["reworded"].append((t, h, b))
    groups["unmatched"] = [a for k, a in entries.items() if k not in used]
    return same, groups


FAILING = ("changed", "refused", "panics")


def failing(groups):
    return [x for k in FAILING for x in groups[k]]


def report(base_name, how, texts, same, groups, out=sys.stdout):
    readings = len(texts) * len(READINGS)
    print(f"## FennecQL's corpus, against `{base_name}`\n", file=out)
    print(f"{how}: {len(texts)} texts, {readings} readings (`parse`, `parse_exact`, "
          f"`stored_definition`): {same} read alike.\n", file=out)
    kinds = collections.Counter(kind(t["text"]) for t in texts)
    print("- by kind: " + ", ".join(f"`{k}` {n}" for k, n in sorted(kinds.items(), key=lambda x: (-x[1], x[0]))),
          file=out)
    print(f"- read otherwise: {len(groups['changed'])}", file=out)
    print(f"- refused now, parsed before: {len(groups['refused'])}", file=out)
    print(f"- the parser panics: {len(groups['panics'])}", file=out)
    print(f"- accepted (ACCEPTED): {len(groups['accepted'])}", file=out)
    if groups["claimed"]:
        print(f"- of them saying the meaning is the same (`same_meaning`): {len(groups['claimed'])}",
              file=out)
    print(f"- parse now, refused before: {len(groups['parses'])}", file=out)
    print(f"- refused in other words: {len(groups['reworded'])}", file=out)
    if groups["unmatched"]:
        print(f"- ACCEPTED entries naming no change here, which approve nothing: "
              f"{len(groups['unmatched'])}", file=out)
    titles = (("changed", "Read otherwise"), ("refused", "Refused now, parsed before"),
              ("panics", "The parser panics"),
              ("held", "In ACCEPTED, but a digest moved, or a text a 1.x release read is refused, "
                       "with no grammar epoch raised past BASE's -- or a 1.x release's statement read "
                       "otherwise with neither the epoch raised nor its `same_meaning` said"),
              ("accepted", "Accepted"), ("parses", "Parse now, refused before"),
              ("reworded", "Refused in other words"))
    for key, title in titles:
        if groups[key]:
            print(f"\n### {title}\n", file=out)
            for t, _, _ in groups[key]:
                print(f"- `{t['from']}`: {json.dumps(t['text'], ensure_ascii=False)[:200]}", file=out)
    # Every claim whole: what a reviewer of the change reads and judges.
    if groups["claimed"]:
        print("\n### The same meaning, as each entry says\n", file=out)
        for t, said in groups["claimed"]:
            print(f"- `{t['from']}`: {json.dumps(t['text'], ensure_ascii=False)[:200]}", file=out)
            print(f"    same_meaning: {said}", file=out)


def differing(was, now, limit=SHOWN_LINES):
    """The lines of two forms that differ, a line of context about them,
    at most `limit`."""
    lines = list(difflib.unified_diff(was.split("\n"), now.split("\n"), lineterm="", n=1))[2:]
    if len(lines) > limit:
        lines = lines[:limit] + [f"... {len(lines) - limit} lines more"]
    return lines


def entries_path(target_root, base_name):
    """Where a failure against `base_name` writes every failing text's
    entry: beside the builds, named by the base."""
    return os.path.join(target_root, "accepted-" + re.sub(r"[^A-Za-z0-9._-]+", "-", base_name) + ".txt")


def explain(fails, head_forms, base_forms, why_no_base=None, out=sys.stdout, entries_to=None, base_major=0):
    """For each failing text, at most `SHOWN_TEXTS`: its entry ready to
    paste, and per reading what changed -- the lines of the statements'
    forms that differ, a refusal's words, a panic. `head_forms` and
    `base_forms` are the texts' `forms` readings (BASE's None where its
    build cannot be had, `why_no_base` saying why). Every failing text's
    entry, those past the screen's too, is written to `entries_to`, a line
    each, ready to paste."""
    print("\n### What changed\n", file=out)
    print("Each failing text, its ACCEPTED entry -- were the change made on purpose -- "
          "and what each reading reads otherwise.\n", file=out)
    if entries_to:
        os.makedirs(os.path.dirname(entries_to) or ".", exist_ok=True)
        with open(entries_to, "w", encoding="utf-8") as f:
            for t, h, b in fails:
                f.write(f"    {json.dumps(entry_for(t['text'], h, b, base_major), ensure_ascii=False)},\n")
        print(f"The entries of every one of the {len(fails)} failing texts, ready to paste: {entries_to}\n",
              file=out)
    for n, (t, h, b) in enumerate(fails[:SHOWN_TEXTS]):
        print(f"- `{t['from']}`: {json.dumps(t['text'], ensure_ascii=False)[:200]}", file=out)
        print(f"    {json.dumps(entry_for(t['text'], h, b, base_major), ensure_ascii=False)},", file=out)
        for i, name in enumerate(READINGS):
            verdict = judge(h[i], b[i])
            if verdict in ("same", "parses", "reworded"):
                continue
            if verdict == "panic":
                print(f"  {name}: the parser panics", file=out)
                continue
            if verdict == "refused":
                print(f"  {name}: refused: {unescape_line(h[i])[len('err '):][:300]}", file=out)
                continue
            now = forms_of(head_forms[n][i]) or []
            was = forms_of(base_forms[n][i]) if base_forms else None
            print(f"  {name}: read otherwise, `{b[i]}` -> `{h[i]}`", file=out)
            if was is None:
                print(f"      BASE's forms not built: {why_no_base}", file=out)
                for line in "\n".join(now).split("\n")[:SHOWN_LINES]:
                    print(f"      {line}", file=out)
                continue
            sep = "\n----- the next statement\n"
            lines = differing(sep.join(was), sep.join(now))
            if not lines:
                print("      the forms are alike: what moved is the canonical encoding "
                      "(`Definition::canonical`)", file=out)
            for line in lines:
                print(f"      {line}", file=out)
    if len(fails) > SHOWN_TEXTS:
        print(f"\n... and {len(fails) - SHOWN_TEXTS} texts more.", file=out)


def tag_exe(head_info, target_root):
    """A frozen corpus' tag's build, to print its forms: its commit, from
    this clone or fetched (a shallow clone lacks it), unpacked and built.
    (None, why) where it cannot be had."""
    commit = head_info["commit"]
    have = subprocess.run(["git", "cat-file", "-e", f"{commit}^{{commit}}"], cwd=ROOT,
                          stderr=subprocess.DEVNULL).returncode == 0
    if not have:
        try:
            have = subprocess.run(["git", "fetch", "-q", "--no-tags", "--depth=1", "origin", commit],
                                  cwd=ROOT, timeout=300, stderr=subprocess.DEVNULL).returncode == 0
        except subprocess.TimeoutExpired:
            have = False
    if not have:
        return None, f"{head_info['tag']}'s commit {commit[:12]} is not in this clone"
    scratch = unpacked(target_root, "tag")
    try:
        tree = os.path.join(scratch, "tree")
        extract(commit, tree)
        return build(tree, target_for(target_root, "base", commit)), None
    finally:
        shutil.rmtree(scratch, ignore_errors=True)


def judged(base_name, how, texts, head, base, base_major, head_exe, base_exe, accepted=None,
           target_root=None):
    """`texts` read by both, reported; whether they fail. `base_exe` is
    BASE's build, or a function giving (build, why not) where it is built
    only to show a failure. A failure's entries go beside the builds."""
    (head_epoch, head_rows), (base_epoch, base_rows) = head, base
    same, groups = compare(texts, head_rows, base_rows, head_epoch, base_epoch,
                           ACCEPTED if accepted is None else accepted, base_major)
    report(base_name, how, texts, same, groups)
    fails = failing(groups)
    entries = entries_path(target_root or targets(), base_name)
    if fails:
        shown = [t for t, _, _ in fails[:SHOWN_TEXTS]]
        _, head_forms = run(head_exe, shown, forms=True)
        exe, why = base_exe() if callable(base_exe) else (base_exe, None)
        base_forms = run(exe, shown, forms=True)[1] if exe else None
        explain(fails, head_forms, base_forms, why, entries_to=entries, base_major=base_major)
    elif os.path.exists(entries):
        # An earlier run's, which no longer names a failure.
        os.remove(entries)
    return bool(fails)


def against_frozen(name, head_exe, target_root):
    head_info, texts, base_rows = read_frozen(frozen_path(name))
    how = (f"frozen at {head_info['tag']} ({head_info['commit'][:12]}), as its own parser "
           f"read them under grammar epoch {head_info['epoch']}")
    return judged(name, how, texts, run(head_exe, texts), (head_info["epoch"], base_rows),
                  major(head_info["tag"]), head_exe, lambda: tag_exe(head_info, target_root),
                  target_root=target_root)


def frozen_changed(commit, root=ROOT):
    """The corpora frozen in `commit` that this checkout holds otherwise or
    not at all, each `(path, "changed" | "removed")`: once landed, a frozen
    corpus is added, never replaced -- `--freeze` refuses to write over one,
    and this a pull request editing or deleting one by hand. Compared by
    git's object id, the checkout's filters applied."""
    out = subprocess.run(["git", "ls-tree", "-r", "-z", commit, "--", FROZEN + "/"], cwd=root, check=True,
                         stdout=subprocess.PIPE).stdout.decode()
    found = []
    for entry in filter(None, out.split("\0")):
        meta, path = entry.split("\t", 1)
        if not path.endswith(".jsonl"):
            continue
        if not os.path.isfile(os.path.join(root, path)):
            found.append((path, "removed"))
            continue
        mine = subprocess.run(["git", "hash-object", "--", path], cwd=root, check=True,
                              stdout=subprocess.PIPE).stdout.decode().strip()
        if mine != meta.split()[2]:
            found.append((path, "changed"))
    return found


def against_tree(base_name, head_exe, target_root):
    """This tree's texts and BASE's -- a change that edits away the texts
    showing it is still read -- by both trees; and every corpus frozen in
    BASE, as BASE holds it."""
    commit = commit_of(base_name)
    kept_otherwise = frozen_changed(commit)
    scratch = unpacked(target_root, "base")
    try:
        tree = os.path.join(scratch, "tree")
        extract(commit, tree)
        texts = merged(harvest(), harvest(tree, tracked(commit)))
        base_exe = build(tree, target_for(target_root, "base", commit))
        version = cargo_version(tree)
    finally:
        shutil.rmtree(scratch, ignore_errors=True)
    how = f"this tree's texts and {base_name}'s ({commit[:12]}, version {version}), read by both"
    failed = judged(base_name, how, texts, run(head_exe, texts), run(base_exe, texts), major(version),
                    head_exe, base_exe, target_root=target_root)
    if kept_otherwise:
        print(f"\n### Frozen corpora {base_name} holds, changed or removed\n")
        print("A frozen corpus is added, never changed or removed: its tag's reading is the one thing "
              "no later tree can give again (a new tag's goes in a file of its own).\n")
        for path, how in kept_otherwise:
            print(f"- `{path}`: {how}")
    return failed or bool(kept_otherwise)


def main():
    args = sys.argv[1:]
    if args and args[0] == "--list":
        for t in harvest():
            print(json.dumps(t, ensure_ascii=False))
        return
    errors = entry_errors(ACCEPTED)
    if errors:
        sys.exit("\n".join(errors))
    target_root = targets()
    clear_leftovers(target_root)
    if args and args[0] == "--freeze":
        freeze(args[1], replace="--replace" in args[2:])
        return
    head_exe = build(ROOT, head_target(target_root))
    if args and args[0] == "--frozen":
        names = frozen_names()
        if not names:
            sys.exit(f"no corpus frozen under {FROZEN}")
        failed = [n for n in names if against_frozen(n, head_exe, target_root)]
    else:
        base_name = args[0] if args else "origin/main"
        if os.path.exists(frozen_path(base_name)):
            failed = [base_name] if against_frozen(base_name, head_exe, target_root) else []
        else:
            failed = [base_name] if against_tree(base_name, head_exe, target_root) else []
    if failed:
        sys.exit(1)


if __name__ == "__main__":
    main()
