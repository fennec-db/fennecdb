#!/usr/bin/env python3
"""Writes crates/fennec-bench/beir/synthetic/: a BEIR-shaped dataset of the
project's own, made up here from a seed, for `make beir` to run on without a
download (`make bench-smoke`). It is NOT a benchmark: its nDCG says nothing
about retrieval on real text, and no page quotes it.

    python3 crates/fennec-bench/beir/synthetic.py [<dir>]

BEIR's corpora are other people's text, downloaded where they are measured;
this one is made-up words alone. Ten topics of twelve words each and forty
common words beside them; a document is a topic's words and common ones, a
query three words of a topic, and a document of the query's topic is judged
relevant (1) where it holds one of them, more so (2) where it holds two.

Beside the text, what `embed.mjs` and `splade.mjs` write for a real dataset,
so that every way `beir` ranks is run: the dense vectors (`corpus.f32`,
`queries.f32`, their ids in order) are each word's pseudo-random direction
summed over the text and normalized, 32 dimensions, no model; the sparse
ones (`corpus.sparse`, `queries.sparse`) each word's count at a dimension
its CRC-32 picks among BERT's 30 522. The files are written byte for byte
the same on every run (`tools/test_bench_smoke.py` holds the committed ones
to this script).
"""
import math
import os
import struct
import sys
import zlib

HERE = os.path.dirname(os.path.abspath(__file__))
TOPICS = 10
TOPIC_WORDS = 12
COMMON = 40
DOCS = 100
QUERIES = 20
DIM = 32
VOCAB = 30_522
SYLLABLES = ["ka", "lo", "mi", "nu", "pe", "ra", "si", "to", "vu", "ze",
             "bo", "da", "fi", "gu", "he", "jo"]


class Rng:
    """xorshift64: the same draws in every Python."""

    def __init__(self, seed):
        self.x = seed

    def next(self):
        x = self.x
        x ^= (x << 13) & 0xFFFFFFFFFFFFFFFF
        x ^= x >> 7
        x ^= (x << 17) & 0xFFFFFFFFFFFFFFFF
        self.x = x
        return x

    def below(self, n):
        return self.next() % n

    def unit(self):
        return (self.next() >> 11) / float(1 << 53)


def made_up(rng, seen):
    """A word of three or four syllables no other word is."""
    while True:
        w = "".join(SYLLABLES[rng.below(len(SYLLABLES))] for _ in range(3 + rng.below(2)))
        if w not in seen:
            seen.add(w)
            return w


def direction(word):
    """A word's pseudo-random direction, from its CRC-32."""
    rng = Rng(zlib.crc32(word.encode()) | 1 << 32)
    return [rng.unit() - 0.5 for _ in range(DIM)]


def dense(words):
    v = [0.0] * DIM
    for w in words:
        for i, x in enumerate(direction(w)):
            v[i] += x
    norm = math.sqrt(sum(x * x for x in v)) or 1.0
    return struct.pack("<%df" % DIM, *(x / norm for x in v))


def sparse(words):
    counts = {}
    for w in words:
        d = zlib.crc32(w.encode()) % VOCAB
        counts[d] = counts.get(d, 0) + 1
    ids = sorted(counts)
    return (struct.pack("<I", len(ids)) + struct.pack("<%dI" % len(ids), *ids)
            + struct.pack("<%df" % len(ids), *(float(counts[d]) for d in ids)))


def build():
    """Each file's name and bytes."""
    rng = Rng(0x5EED_BE1F)
    seen = set()
    topics = [[made_up(rng, seen) for _ in range(TOPIC_WORDS)] for _ in range(TOPICS)]
    common = [made_up(rng, seen) for _ in range(COMMON)]
    docs = []
    for i in range(DOCS):
        words = topics[i % TOPICS]
        title = [words[rng.below(TOPIC_WORDS)] for _ in range(3)]
        text = [words[rng.below(TOPIC_WORDS)] if rng.below(5) < 3 else common[rng.below(COMMON)]
                for _ in range(20)]
        docs.append(("d%d" % i, i % TOPICS, title, text))
    queries = []
    for j in range(QUERIES):
        words = topics[j % TOPICS]
        picked = []
        while len(picked) < 3:
            w = words[rng.below(TOPIC_WORDS)]
            if w not in picked:
                picked.append(w)
        queries.append(("q%d" % j, j % TOPICS, picked))

    files = {}
    files["README.md"] = (
        "# A synthetic BEIR-shaped dataset\n\n"
        "Made-up words from a seed, written by `../synthetic.py`, which says how; no\n"
        "one's text and no model's vectors. `make beir BEIR=crates/fennec-bench/beir/synthetic`\n"
        "runs every way of ranking on it for `make bench-smoke`; its nDCG measures\n"
        "nothing and no page quotes it. Regenerate it with the script, never by hand.\n").encode()
    files["corpus.jsonl"] = "".join(
        '{"_id": "%s", "title": "%s", "text": "%s"}\n' % (d, " ".join(title), " ".join(text))
        for d, _, title, text in docs).encode()
    files["queries.jsonl"] = "".join(
        '{"_id": "%s", "text": "%s"}\n' % (q, " ".join(words)) for q, _, words in queries).encode()
    qrels = ["query-id\tcorpus-id\tscore\n"]
    for q, topic, words in queries:
        for d, t, title, text in docs:
            held = sum(1 for w in words if w in title or w in text)
            if t == topic and held:
                qrels.append("%s\t%s\t%d\n" % (q, d, 2 if held >= 2 else 1))
    files["qrels/test.tsv"] = "".join(qrels).encode()
    files["corpus.ids"] = "".join(d + "\n" for d, _, _, _ in docs).encode()
    files["queries.ids"] = "".join(q + "\n" for q, _, _ in queries).encode()
    files["corpus.f32"] = b"".join(dense(title + text) for _, _, title, text in docs)
    files["queries.f32"] = b"".join(dense(words) for _, _, words in queries)
    files["corpus.sparse"] = b"".join(sparse(title + text) for _, _, title, text in docs)
    files["queries.sparse"] = b"".join(sparse(words) for _, _, words in queries)
    return files


def main():
    out = sys.argv[1] if len(sys.argv) > 1 else os.path.join(HERE, "synthetic")
    for name, data in build().items():
        path = os.path.join(out, name)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "wb") as f:
            f.write(data)
    print("wrote %s" % out)


if __name__ == "__main__":
    main()
