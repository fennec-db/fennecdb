#!/usr/bin/env python3
"""The load a power cut lands in, and the check after it.

The host's side of the power-cut tests, Windows' and Linux's
(docs/design/windows.md#the-power-cut, docs/design/durability.md#a-power-cut):
the guest's fennec-server reached through QEMU's port forward. The standard
library alone: it runs on the runner beside QEMU, and nothing in it is either
system's.

    client.py setup   --state DIR
    client.py load    --state DIR --cut N --seed S
    client.py check   --state DIR --cut N --label plain|lost [--commit]
    client.py replica --state DIR --cut N --replica-url URL

`load` writes until the server stops answering -- the cut -- with a thread
each: single puts, `/batch`es of 8 with an `Idempotency-Key`'d write between
them, a document written over and over, a `/batch` past 16 MiB (a spill)
written over half a second after the last, and a `compact` a fifth of a
second after the last (`--ops`, a letter a thread: `ssbcxk`).
Every write is logged before it is sent and again once a 2xx answers it, a
line each, flushed: DIR/events-N.jsonl, the host's record of what the server
acknowledged, kept outside the guest.

`check` reads the database back and holds it to that log and to what the
checks before it found (DIR/state.json): every acknowledged write there and
whole; a write in flight at the cut there whole or not at all; a batch, and
a spill, all there or none of it; every acknowledged `Idempotency-Key`
answered again as it was, `Idempotent-Replayed`, never made twice; and a new
write taken. A cut that came with no write in flight landed between writes
and held none of that to a write cut short: it fails as the rig's (`RIG`),
unless the server runs under `--sync <ms>` and an acknowledged write was
still unsynced at the cut: that cut held it to the window (below), and a
write is in flight there for well under a millisecond, so a kill may find
every writer between two writes by chance.
`--commit` makes what it found the state the next cut is held to. The token
is read from --token-file, never printed. Under `--sync always` every
acknowledged write gone is a finding, and the check says when the gone ones
were answered -- how long before the cut, whether one answered after the
oldest is there, and each compact and spill about them, sent and answered
(`LOST`, `Check.answered`) -- and at every cut when the last compact before
it was answered (`LOAD`): run 45255618401's fourth cut said only that 85
were gone (docs/design/windows.md#the-power-cut).

`--sync-ms 250` holds a server under `--sync 250`, which answers a write
before it is on disk, to what that promises instead: a thread more reads
`/_changes` (the server under `--cdc`), which hands a consumer only what an
fsync has covered, and notes each page as it comes. Every write a page held
must be there after the cut; an acknowledged write may be gone only if no
page held it, and only if it was answered within 250 ms and two syncs' own
time of the cut -- a write answered just after a sync took its writes waits
out the rest of that sync, the sleep and the next sync (`loss_bound`); no
acknowledged write may wait for a page more than 250 ms and one sync's own
time past the one before it -- a page comes a sleep and a sync after the
one before (`ceiling`), a stall of the host's reader not counted where the
page it asked for held no write sent after it (`stall`) -- nor at the cut
past the last, an idle stretch, with no write to sync, being no late sync:
both from one fixed number, a sync's own time, which is the disk's under
the guest as much as the server's, so the rig gives its own
(`--sync-own-ms`, `SYNC_OWN` unless given); and the pages a write waited
for whole must come every 250 ms and a median sync's own time
(`SYNC_MEDIAN`) at the median (`Check.window`). None of these numbers is
read from the pages being judged. What the cut kept is a prefix of the
writes, by the change each was answered as.
The load leaves out the spills and the compacts there: its durability is
the syncer's, not a compact's, and a 20 MiB page would hold the reader up
past the next sync.

`--prefix /t/<tenant>` writes to a `--dir` node's tenant, `--name` keeping
its files apart (DIR/state-<name>.json, DIR/events-N-<name>.jsonl). `replica`
reads a replica of it as the cut left it (DIR/replica-N-<name>.json), and
`check --replica-url` holds that to the primary as it came back -- the
replica holds nothing the primary lost, on the primary's history or one the
primary forked from at its change or after it, which the primary is asked
(every power cut forks it: `Check.replica_history`), and was near the tip when the
primary went (`STANDBY_LAG`), the acknowledged writes it lacked counted:
what a promotion at the cut would have lost -- then waits for the replica
to reach the primary and finds the two the same. With `--sync-ms` too, a
node under `--sync <ms>`: each tenant held to its window as a file is. A
tenant whose longest wait for a page passed the ceiling, or whose loss
passed the bound, reads the
other tenants' pages and answers from their events beside its own: a
`NODE` line gives each one's longest wait for a page over the same instant,
by the rule its own are read by, telling a stall every tenant met at once
-- each has a file and a sync thread of its own, so what held them is
beneath them -- from one tenant's own (`Check.node`). It judges
nothing, and is there because a guest's check ends at its first failed
verdict, the tenants after it unjudged.

    python3 test_client.py   # the check's own tests, Check.window's among them
"""

import argparse
import bisect
import hashlib
import http.client
import json
import os
import random
import re
import sys
import threading
import time

SINGLE_LEN = 300
BATCH_LEN = 600
BATCH_SIZE = 8
CHURN_IDS = 256
CHURN_LEN = 2048
# 40 documents of 512 KiB: 20 MiB a block, past SPILL_AT's 16 MiB, so the
# block spills (kind 10) before it lands (kind 11).
SPILL_DOCS = 40
SPILL_LEN = 512 * 1024
# A page of a collection the check reads (`Server.every`): 10 000 of the
# longest rows but a spill's are 20 MiB, and a spill's are 40 in all.
PAGE = 10_000
# Paced so that most cuts land in a compact and many in a spill: a compact
# took 0.03 to 1.4 s and a spill 0.4 to 0.6 s in run 2, whose pauses of
# 0.5 s and 2 s left a compact in flight at three cuts of five and a spill
# at none.
SPILL_EVERY = 0.5
COMPACT_EVERY = 0.2
IDEM_EVERY = 3  # an Idempotency-Key'd write after every third batch
BASE = 10_000_000  # a cut's ids and versions: N * BASE + its own count
# The threads `load` runs, a letter each: single puts (two lanes), batches
# with keyed writes, the rewrites, spills and compacts. Under `--sync <ms>`
# the spills and compacts are left out (the module's docstring).
OPS = "ssbcxk"
OPS_SYNCED = "ssbc"
# `/_changes` pages: as long a wait as the server allows, and as many writes
# a page as it gives, so that a page is one sync's writes.
CHANGES_WAIT_MS = 30_000
CHANGES_LIMIT = 10_000
# `--sync <ms>`'s window is held to fixed numbers, never to what the pages
# being judged show: a bound read from their gaps grew with any stall, and a
# syncer stopped 3 s before the cut, its acknowledged writes lost from 3.0 s
# before it, passed against a bound of 3 058 ms; one syncing every second,
# its writes lost from 907 ms before the cut, against 1 708 ms (#627's
# review; test_client.py holds both, failed).
#
# A sync's own time, `SYNC_OWN`: from the syncer's wake after its sleep to
# its page in the reader's hands -- the writes taken under the write lock,
# the fsync after it (`run_syncer`), the page's way to the reader and the
# reader's turn as long as a turn takes (`READER_TURN`: a stall of the
# host's past it is not the server's, `stall`) -- read on the host as a
# page's arrival less the newest answer among its writes. It is the one
# number both bounds come from: a page comes a sleep and a sync after the
# one before (`ceiling`), and a write answered just after a sync took its
# writes waits out the rest of that sync, the sleep and the next
# (`loss_bound`). It is the disk's under
# the guest as much as the server's -- a guest's fdatasync took up to
# 669 ms with its image on the runner's disk and 37 ms at most with it in
# the host's memory, the same server (docs/design/durability.md, *Whose
# time a sync's is*) -- so a rig gives its own where it calls the check
# (`--sync-own-ms`), and this default is the one main's rigs are measured
# for and given: the two Linux `--sync 250` guests, their data disks in a
# tmpfs on the host, to which linux-power-cut/vm.sh passes no time of its
# own (test_client.py holds the default to its number). 200 ms: a ceiling of
# 450 ms and a loss bound of 650. Over twelve runs of those guests
# (hunt-sync-disk's eight and, for the node, hunt-node-tick's four on #772's
# server), a file's pages came 268 ms apart at most and a node's tenant's
# 314 (283 at p99), and a write was handed over 286 and 344 ms after its
# answer at the longest: the ceiling has 182 and 136 ms of room over the
# gaps -- a sync allowed 200 ms past the interval where the slowest page
# came 18 and 64 ms past it, eleven and three times that -- and the loss
# bound 364 and 306 over the handovers. Below the ceiling stands what it is
# there to find: a tick that passes a node's tenant over puts its pages two
# intervals and a sync apart -- 486 to 542 ms at the 40 such ticks of the
# eight runs before #772, 770 to 784 at the three double ones, every one of
# the 43 past 450 -- and a syncer stopped or stuck, more each second it
# stays. A passed-over tick after a sync 50 ms slower than the one after it
# would read under 450 and pass; the fixed node's gaps, 187 to 314 ms, put a
# swing that wide under one gap in a thousand, and a server that passes
# ticks over did so five times a run. At 250 ms one of the 43 (486 ms) would
# have passed, at 300 all but the three double ones. On the runner's disk
# these bounds fail 8 of 45 single-file loads and 4 of 80 fixed-node tenant
# loads, its fdatasyncs of 456 to 669 ms: a rig there gives the disk's own,
# 750 ms, which vm.sh refuses to run without (SYNC_OWN_MS).
SYNC_OWN = 0.2
# The syncer's period at the median: 250 ms and the median sync's own time,
# allowed 100 ms where ten cuts measured 7 to 9 (pages 257 to 259 ms apart).
# The median is the slowed syncer's check: a few slow syncs leave it where
# it was, and a syncer late at every sync -- every half second, whose
# losses stay under the loss bound -- fails it at every cut. It is taken
# over the gaps an acknowledged write waited through whole: one a write
# began to wait through partway was idle before it, and with a few pages
# before the cut it is the median one -- run 47567460066's tenant `d`, cut
# 2.75 to 2.83 s into its load, would have read 396 ms with its idle gap of
# 1 304 ms and 272 without (`Check.window`).
SYNC_MEDIAN = 0.1
# The reader's turn, `READER_TURN`: from a page's head to the reader's
# request for the next, the page's body read and its writes noted. A sync
# done in it waits on disk to be asked for, so the stretch between the two
# pages counts it, and `SYNC_OWN` holds a turn as long as the kept loads
# made them: over the 19 739 turns of hunt-sync-disk's eight runs and
# hunt-node-tick's four in memory, 16 to 22 ms at the median, 50 at most on
# #772's server and 37 on a file -- 123 at one instant before #772, the
# server then holding the four tenants' requests 125 to 148 ms more for
# their syncs, so that the turn cost nothing. A turn past it is the host
# stalling the reader, not the server: main's first run with these bounds,
# 47713217506, stalled the node's four readers 391 to 400 ms at one instant
# of its fifth cut, their pages coming 401 to 406 ms after the ones before,
# 44 ms under the ceiling (the node's other cuts' turns 28 to 250 ms at
# most, the file's 24 to 27).
# Past 100 ms a turn is taken off the wait it lies in (`stall`) where the
# page after it may have been on disk when the reader asked: none of its
# acknowledged writes sent after the request (`newest`). A write sent after
# it landed after it, so a page holding one was synced after the reader
# asked -- the server held the request, and the stretch is the server's
# whole however long the turn before it. Every page of the kept loads held
# one, sent 46 ms after its request at the least; a tick that passed a
# tenant over while its reader stalled 410 ms, its page coming 98 ms after
# the request, reads 508 ms (test_client.py). How soon a page came is no
# evidence: a page on disk comes as fast as the server answers, and one
# held comes as fast as its sync. What the events cannot tell apart is a
# sync late inside a stall that outlasted it, its page on disk when asked:
# the check reads the clock from below there, and takes the stall off.
# 100 ms, twice the fixed node's longest turn, says how much of a turn the
# lines name the host's, and moves a verdict only for a page that came
# 350 ms after its request: a stretch a stall is taken off reads its first
# 100 ms and the page's way from the request, the server's.
READER_TURN = 0.1


def ceiling(sync, own=SYNC_OWN):
    """The longest an acknowledged write may wait for a page past the page
    before it, or the cut past the last: a page comes a sleep and a sync
    after the one before, `sync` and one sync's own time (`own`). Past
    it a sync came late: a syncer stopped or stuck. A wait counts only while
    an acknowledged write waited through it, from the later of the page
    before and the first acknowledged write that page had not handed over:
    a server with nothing to sync hands no page over, and run 47567460066's
    first cut read tenant `d`'s first two pages 1 304 ms apart, its writers'
    first write answered 1 029 ms after the first page and handed over
    275 ms later (`Check.window`)."""
    return sync + own


def loss_bound(sync, own=SYNC_OWN):
    """How long before the cut an acknowledged write it took may have been
    answered: one landing just after a sync took its writes waits out the
    rest of that sync, the sleep and the whole of the next -- `sync` and two
    syncs' own time (`own`)."""
    return sync + 2 * own

# How far behind the node's tip the standby may be at a cut: it is held to
# the node only as far as it had followed it, so one far behind would pass
# its check for that alone. A durable write is answered once every stream
# keeping up has put it into its socket; a stream that has not within a
# second is let lag, and not waited for until it catches up (`SENT_WAIT`,
# replication.rs). So a standby keeping up lacks at a cut only what the
# guest's sockets held when it went, and one lacking a write answered a
# second before the cut is one the node had stopped waiting for. Its lag is
# how long before the cut the oldest acknowledged write it lacked was on
# the node's disk: answered, under `--sync always`; handed over by a
# `/_changes` page under `--sync <ms>`, where nothing waits for the streams
# and a write is sent once a sync covered it (`Check.standby_near`). Run
# 43438990710's standby was 0 to 51 changes behind the node as it came
# back, the 40 of a spill in flight at the cut among them.
STANDBY_LAG = 1.0
# How long a replica is waited for to reach the primary after a check: four
# waits of `Fennec-Wait`'s 30 s, the most a read may wait.
REPLICA_WAITS = 4
COLLECTIONS = ("docs", "churn", "spill", "idem", "probe")


def text(*seed, n):
    """A document's text, made again from what names it: the check needs no
    copy of what was written."""
    h = hashlib.sha256(repr(seed).encode()).hexdigest()
    return (h * (n // len(h) + 1))[:n]


class Server:
    """One keep-alive connection to the server; a thread each. `prefix` is a
    tenant's path on a `--dir` node, `/t/<tenant>`, or nothing."""

    def __init__(self, url, token, timeout=120, prefix=""):
        host, _, port = url.removeprefix("http://").partition(":")
        self.host, self.port = host, int(port or 80)
        self.token = token
        self.timeout = timeout
        self.prefix = prefix
        self.cx = None

    def request(self, method, path, body=b"", headers=None, timed=False):
        """(status, headers, body), and with `timed` the time the answer's
        head came, before its body was read."""
        if self.cx is None:
            self.cx = http.client.HTTPConnection(self.host, self.port, timeout=self.timeout)
        h = {"Authorization": f"Bearer {self.token}", "Content-Type": "application/json"}
        h.update(headers or {})
        try:
            self.cx.request(method, path, body=body, headers=h)
            r = self.cx.getresponse()
            at = time.time()
            data = r.read()
            out = (r.status, {k.lower(): v for k, v in r.getheaders()}, data)
            return out + (at,) if timed else out
        except BaseException:
            self.cx.close()
            self.cx = None
            raise

    def query(self, q, params=(), headers=None):
        body = json.dumps({"query": q, "params": list(params)}).encode()
        return self.request("POST", self.prefix + "/query", body, headers)

    def batch(self, lines):
        body = "\n".join(json.dumps({"query": q, "params": list(p)}) for q, p in lines).encode()
        return self.request("POST", self.prefix + "/batch", body)

    def rows(self, q, params=()):
        status, _, data = self.query(q, params)
        if status != 200:
            raise SystemExit(f"`{q}` answered {status}: {data[:300]!r}")
        out = json.loads(data)
        return out["rows"] if isinstance(out, dict) else out

    def every(self, c):
        """Every row of collection `c`, in pages by id: whole, five cuts'
        writes pass the ceiling on an answer (`--http-max-answer-bytes`, 256
        MiB), which refuses it 413 (runs 51295927289 and 51457937753, whose
        last cuts were never checked). Held to the collection's own count,
        so a row no page held is a finding."""
        rows = []
        page = self.rows(f"get {c} order id limit {PAGE}")
        while page:
            rows += page
            if len(page) < PAGE:
                break
            page = self.rows(f"get {c} where id > $1 order id limit {PAGE}", (page[-1]["id"],))
        counted = self.rows(f"get {c} count")
        n = counted[0]["count"] if counted else 0
        if n != len(rows):
            raise SystemExit(f"`get {c}` in pages by id held {len(rows)} rows, and its `count` is {n}")
        return rows

    def seq(self):
        """The last change the database holds, on disk or not yet, and its
        history, as `/_changes` answers them: a read's answer carries
        neither. Needs a feed: `--cdc`, or a tenant of a node with
        `--replication-token`."""
        status, h, data = self.request("GET", self.prefix + "/_changes?wait=0&limit=1")
        if status != 200:
            raise SystemExit(f"/_changes answered {status}: {data[:300]!r}")
        return int(h["fennec-seq"]), h.get("fennec-history")

    def holds(self, seq, history):
        """Whether the database holds change `seq` of `history` as it was,
        as it judges a read sent after a write: `Fennec-After` and
        `Fennec-History`, with no wait (fennec-http's `after`,
        `History::continues`), on the route `seq` reads. It does where
        `history` is its own, up to now, or one its lineage forked from at
        `seq` or later -- a promotion, or an open that could not show its
        last writer stopped clean (`Database::fork_if_unclean`), which every
        power cut's is. Neither id names its parent nor where it forked, so
        only the database can say. (status, body): 200 where it holds it,
        504 saying why where it does not."""
        h = {"Fennec-After": str(seq), "Fennec-Wait": "0"}
        if history:
            h["Fennec-History"] = history
        status, _, data = self.request("GET", self.prefix + "/_changes?wait=0&limit=1", headers=h)
        return status, data


def fork(history):
    """`<term>-<id>` as `Fennec-History` writes it: (term, the lineage's
    eight hex digits), or None where it is no such name. The term counts
    the histories of its lineage, one more at each fork, and a fork keeps
    the top half of its lineage's first id (`History::fork_id`)."""
    term, _, id = (history or "").partition("-")
    if not (term.isdigit() and len(id) == 16):
        return None
    return int(term), id[:8]


def token(args):
    with open(args.token_file) as f:
        return f.read().strip()


def named(args, kind, cut=None):
    """A file of the state directory: the state, a cut's events or a cut's
    replica, a tenant's apart by `--name`."""
    name = f"-{args.name}" if args.name else ""
    if kind == "state":
        return os.path.join(args.state, f"state{name}.json")
    if kind == "events":
        return os.path.join(args.state, f"events-{cut}{name}.jsonl")
    return os.path.join(args.state, f"replica-{cut}{name}.json")


def setup(args):
    s = Server(args.url, token(args), prefix=args.prefix)
    for q in (
        "create collection docs (w text, c int, b int, p text)",
        "create collection churn (v int, p text)",
        "create collection spill (v int, p text)",
        "create collection idem (k text, c int)",
        "create collection probe (c int, label text)",
    ):
        status, _, data = s.query(q)
        if status != 200:
            raise SystemExit(f"`{q}` answered {status}: {data[:300]!r}")
    with open(named(args, "state"), "w") as f:
        json.dump({"docs": {}, "churn": {}, "spill": None, "idem": []}, f)
    print(f"SETUP{' ' + args.prefix if args.prefix else ''} collections docs, churn, spill, idem, probe")


class Load:
    def __init__(self, args):
        self.args = args
        self.token = token(args)
        self.cut = args.cut
        self.out = open(named(args, "events", args.cut), "a", buffering=1)
        self.lock = threading.Lock()
        self.q = 0
        self.rng = random.Random(f"{args.seed}-{args.cut}")
        # Under `--sync <ms>` the writers wait for the reader to know where
        # the writes on disk stand, so that it is handed every one of theirs.
        self.ready = threading.Event()
        if not args.sync_ms:
            self.ready.set()
        with open(named(args, "state")) as f:
            self.state = json.load(f)

    def note(self, **kv):
        kv["t"] = round(time.time(), 4)
        line = json.dumps(kv)
        with self.lock:
            self.out.write(line + "\n")
            self.out.flush()

    def next_q(self):
        with self.lock:
            self.q += 1
            return self.q

    def server(self, timeout=120):
        return Server(self.args.url, self.token, timeout=timeout, prefix=self.args.prefix)

    def warm(self, s, op):
        """Opens the thread's connection with a `/_health` before its first
        write. Twice a thread lost its connection at its first request, 2 ms
        after sending it (run 2's cut 1, run 42667944461's cut 5), with the
        threads opening theirs together: QEMU's user-mode network forwards
        the port by accepting on the host first and dialing the guest after,
        so a refusal on the guest's side reaches the client only once it has
        written -- most likely that, though which side reset it was never
        seen. A read cannot have written anything, so a reset here is tried
        again and noted (the check counts them); a connection lost after
        its first answer is still a finding."""
        for attempt in range(1, 6):
            try:
                status, _, _ = s.request("GET", "/_health")
            except (OSError, http.client.HTTPException) as e:
                self.note(ev="warm-retry", op=op, attempt=attempt, what=f"{type(e).__name__}: {e}"[:200])
                time.sleep(0.2 * attempt)
                continue
            if status == 200:
                return True
            self.note(ev="warm-retry", op=op, attempt=attempt, what=f"/_health answered {status}")
            time.sleep(0.2 * attempt)
        self.note(ev="error", op=op, q=0, what="no connection answered /_health in 5 attempts")
        return False

    def run(self, op, send):
        """`send` makes one write and answers (status, headers, body); a 2xx
        is noted as acknowledged, with the change it landed as
        (`Fennec-Seq`), and anything else stops the thread: a refusal before
        the cut is a finding, and after it nothing answers."""
        s = self.server()
        if not self.warm(s, op):
            return
        if not self.ready.wait(120):
            self.note(ev="error", op=op, q=0, what="the /_changes reader had no cursor in 120 s")
            return
        while True:
            q = self.next_q()
            try:
                status, headers, body, fields = send(s, q)
            except (OSError, http.client.HTTPException) as e:
                self.note(ev="error", op=op, q=q, what=f"{type(e).__name__}: {e}"[:200])
                return
            if 200 <= status < 300:
                seq = headers.get("fennec-seq")
                self.note(ev="ack", op=op, q=q, status=status, seq=int(seq) if seq else None, **fields)
            else:
                self.note(ev="fail", op=op, q=q, status=status, body=body[:500].decode("utf-8", "replace"))
                return

    def single(self, lane):
        n = 0

        def send(s, q):
            nonlocal n
            n += 1
            i = self.cut * BASE + lane * 1_000_000 + n
            self.note(ev="send", op="s", q=q, id=i)
            st, h, b = s.query("put docs {id: $1, w: \"s\", c: $2, p: $3}", (i, self.cut, text("s", i, n=SINGLE_LEN)))
            return st, h, b, {}

        self.run("s", send)

    def batches(self):
        n = 0

        def send(s, q):
            nonlocal n
            n += 1
            if n % (IDEM_EVERY + 1) == 0:
                k = f"c{self.cut}-{n}"
                body = {"query": "put idem {k: $1, c: $2}", "params": [k, self.cut]}
                self.note(ev="send", op="i", q=q, k=k)
                st, h, b = s.request("POST", s.prefix + "/query", json.dumps(body).encode(), {"Idempotency-Key": k})
                return st, h, b, {"k": k, "answer": b.decode("utf-8", "replace")}
            bn = self.cut * BASE + n
            ids = [self.cut * BASE + 5_000_000 + n * BATCH_SIZE + j for j in range(BATCH_SIZE)]
            self.note(ev="send", op="b", q=q, b=bn, ids=ids)
            st, h, b = s.batch(
                [("put docs {id: $1, w: \"b\", c: $2, b: $3, p: $4}", (i, self.cut, bn, text("b", i, n=BATCH_LEN))) for i in ids]
            )
            return st, h, b, {}

        self.run("b", send)

    def churn(self):
        n = 0

        def send(s, q):
            nonlocal n
            n += 1
            i = self.rng.randint(1, CHURN_IDS)
            v = self.cut * BASE + n
            self.note(ev="send", op="c", q=q, id=i, v=v)
            st, h, b = s.query("put churn {id: $1, v: $2, p: $3}", (i, v, text("c", i, v, n=CHURN_LEN)))
            return st, h, b, {}

        self.run("c", send)

    def spill(self):
        n = 0

        def send(s, q):
            nonlocal n
            n += 1
            time.sleep(SPILL_EVERY if n > 1 else 1.0)
            v = self.cut * BASE + n
            lines = [("put spill {id: $1, v: $2, p: $3}", (i, v, text("x", i, v, n=SPILL_LEN))) for i in range(1, SPILL_DOCS + 1)]
            self.note(ev="send", op="x", q=q, v=v)
            st, h, b = s.batch(lines)
            return st, h, b, {}

        self.run("x", send)

    def compact(self):
        n = 0

        def send(s, q):
            nonlocal n
            n += 1
            time.sleep(COMPACT_EVERY)
            self.note(ev="send", op="k", q=q, n=n)
            st, h, b = s.query("compact")
            return st, h, b, {}

        self.run("k", send)

    def changes(self):
        """What the server hands a consumer as on disk: `/_changes`, a page
        at a time, each noted with the time its head came (`at`), the change
        it reaches (`next`, its `Fennec-Next`) and the writes in it -- a
        document's id, a rewrite's or a spill's version, a key. A page comes
        once an fsync covered its writes, so the pages are the syncs as the
        server made them. The first request, with no cursor, answers where
        the writes on disk stand before any of the load's."""
        s = self.server(timeout=CHANGES_WAIT_MS / 1000 + 60)
        if not self.warm(s, "d"):
            return
        try:
            status, h, body = s.request("GET", s.prefix + "/_changes?wait=0")
        except (OSError, http.client.HTTPException) as e:
            self.note(ev="error", op="d", q=0, what=f"{type(e).__name__}: {e}"[:200])
            return
        if status != 200:
            self.note(ev="fail", op="d", q=0, status=status, body=body[:500].decode("utf-8", "replace"))
            return
        since = int(h["fennec-next"])
        self.note(ev="cursor", next=since)
        self.ready.set()
        while True:
            sent = time.time()
            path = f"{s.prefix}/_changes?since={since}&limit={CHANGES_LIMIT}&wait={CHANGES_WAIT_MS}"
            try:
                status, h, body, at = s.request("GET", path, timed=True)
            except (OSError, http.client.HTTPException) as e:
                self.note(ev="error", op="d", q=0, what=f"{type(e).__name__}: {e}"[:200])
                return
            if status != 200:
                self.note(ev="fail", op="d", q=0, status=status, body=body[:500].decode("utf-8", "replace"))
                return
            nxt = int(h["fennec-next"])
            if nxt == since:
                continue
            writes = []
            for line in body.split(b"\n"):
                if not line.strip():
                    continue
                c = json.loads(line)
                if c.get("op") != "put":
                    continue
                d = c.get("doc") or {}
                col = c.get("collection")
                if col in ("docs", "probe"):
                    writes.append([c["seq"], col, c.get("id")])
                elif col in ("churn", "spill"):
                    writes.append([c["seq"], col, c.get("id"), d.get("v")])
                elif col == "idem":
                    writes.append([c["seq"], col, d.get("k")])
            self.note(ev="durable", sent=round(sent, 4), at=round(at, 4), next=nxt, seq=int(h.get("fennec-seq", nxt)), w=writes)
            since = nxt

    def start(self):
        workers = []
        lane = 0
        for o in self.args.ops or (OPS_SYNCED if self.args.sync_ms else OPS):
            if o == "s":
                workers.append(threading.Thread(target=self.single, args=(lane,)))
                lane += 1
            else:
                target = {"b": self.batches, "c": self.churn, "x": self.spill, "k": self.compact}.get(o)
                if target is None:
                    raise SystemExit(f"--ops: no thread `{o}`")
                workers.append(threading.Thread(target=target))
        if self.args.sync_ms:
            workers.insert(0, threading.Thread(target=self.changes))
        self.note(ev="start", cut=self.cut)
        for w in workers:
            w.start()
        for w in workers:
            w.join()
        self.note(ev="end", cut=self.cut)


def events(args, cut):
    out = []
    with open(named(args, "events", cut)) as f:
        for line in f:
            line = line.strip()
            if line:
                out.append(json.loads(line))
    return out


def placed(pages, sent, acked):
    """Each acknowledged write's answer and the page that handed it
    over: (the index of the first page reaching the change it landed as,
    or the number of pages if none did, the time of its answer)."""
    nexts = [p["next"] for p in pages]
    for q, e in acked.items():
        seq = e.get("seq")
        if seq is None or sent[q]["op"] == "k":
            continue
        yield bisect.bisect_left(nexts, seq), e["t"]


def waiting(pages, sent, acked):
    """When an acknowledged write began to wait for each page: for page
    k, the earliest answer of a write it or a later page handed over --
    one the page before it had not -- and last, of a write no page had
    handed over at the cut; None where no such write was answered."""
    first = [None] * (len(pages) + 1)
    for k, t in placed(pages, sent, acked):
        if first[k] is None or t < first[k]:
            first[k] = t
    for k in range(len(pages) - 1, -1, -1):
        if first[k + 1] is not None and (first[k] is None or first[k + 1] < first[k]):
            first[k] = first[k + 1]
    return first


def stretched(ats, first, cut):
    """Each stretch a write may wait through for a page -- to the first,
    between two, from the last to the cut, the pages' times `ats` -- as
    (its start, or None for the first; its end; when the first acknowledged
    write that waited through it was answered, from `waiting`; where it
    is; where it is from that write)."""
    if not ats:
        return [(None, cut, first[0], None, "from the first acknowledged write to the cut")]
    out = [(None, ats[0], first[0], None, "from the first acknowledged write to the first page")]
    out += [
        (x, y, first[i], f"between pages {i} and {i + 1}", f"between pages {i} and {i + 1}, from the first acknowledged write after page {i}")
        for i, (x, y) in enumerate(zip(ats, ats[1:]), 1)
    ]
    out.append((ats[-1], cut, first[-1], "from the last page to the cut", "from the first acknowledged write after the last page to the cut"))
    return out


def wait_in(stretch):
    """How long an acknowledged write waited through a stretch for its page,
    from the later of the stretch's start and the first such write's answer
    -- a server with nothing to sync hands no page over -- as (how long,
    where, from, to), or None where no acknowledged write waited through it:
    the wait `ceiling` bounds."""
    start, end, w, whole, after = stretch
    if w is None or w >= end:
        return None
    lo, where = (w, after) if start is None or w > start else (start, whole)
    return (end - lo, where, lo, end)


def newest(pages, sent, acked):
    """When the newest acknowledged write each page handed over was sent,
    by the change it landed as (as `placed` reads it), or None where a page
    handed none over. The host's clock is read just before a write goes out
    and just before the reader asks: a write sent after a page's request
    landed after it, so the page was synced after the reader asked."""
    nexts = [p["next"] for p in pages]
    out = [None] * len(pages)
    for q, e in acked.items():
        seq = e.get("seq")
        if seq is None or sent[q]["op"] == "k":
            continue
        k = bisect.bisect_left(nexts, seq)
        if k < len(pages) and (out[k] is None or sent[q]["t"] > out[k]):
            out[k] = sent[q]["t"]
    return out


def stall(before, page, lo, hi, last):
    """How much of a wait from `lo` to `hi` for `page` was the reader's
    stall, not the server's: of its turn after the page `before`, from that
    page's head to its request for this one, what passed `READER_TURN` --
    where the page may have been on disk when asked for, none of its
    acknowledged writes sent after the request (`last`, the newest one's
    send: `newest`). A page holding one was synced after the reader asked:
    the server held the request, and the turn before it cost nothing."""
    if last is not None and last > page["sent"]:
        return 0.0
    return max(0.0, min(page["sent"], hi) - max(before["at"] + READER_TURN, lo))


def waits(pages, ats, first, last, cut):
    """Each stretch's wait an acknowledged write waited through (`wait_in`),
    less the reader's stall in it (`stall`, `last` from `newest`), as (how
    long, where, from, to, the stall taken off, the index of the page it
    ends at or None): the wait `ceiling` bounds. A stall is read between
    two pages alone: the first request goes out as the cursor comes (0 to
    6 ms after it in every kept load), and the one after the last page has
    no time noted -- a stall there, past the ceiling only if it ran up to
    the cut, counts whole."""
    out = []
    for i, stretch in enumerate(stretched(ats, first, cut)):
        span = wait_in(stretch)
        if span:
            between = 0 < i < len(pages)
            off = stall(pages[i - 1], pages[i], span[2], span[3], last[i]) if between else 0.0
            out.append((span[0] - off, *span[1:], off, i if between else None))
    return out


def by_id(rows):
    return {r["id"]: r for r in rows}


def digest(row):
    """A row as a short digest of its JSON: a replica's snapshot keeps these,
    not its rows, which ran to hundreds of MB over five cuts."""
    return hashlib.sha256(json.dumps(row, sort_keys=True, separators=(",", ":")).encode()).hexdigest()[:16]


def snapshot(s):
    """What the database at `s` holds, collection by collection: a row's
    digest by its id, with its version where it has one; the keys."""
    out = {}
    for c in COLLECTIONS:
        rows = s.every(c)
        if c == "idem":
            out[c] = sorted(r.get("k") for r in rows)
        elif c in ("churn", "spill"):
            out[c] = {str(r["id"]): [r.get("v"), digest(r)] for r in rows}
        else:
            out[c] = {str(r["id"]): digest(r) for r in rows}
    return out


class Check:
    def __init__(self, args):
        self.args = args
        self.tok = token(args)
        self.s = Server(args.url, self.tok, timeout=600, prefix=args.prefix)
        self.bad = []
        with open(named(args, "state")) as f:
            self.state = json.load(f)
        self.ev = events(args, args.cut)
        self.sent = {e["q"]: e for e in self.ev if e["ev"] == "send"}
        self.acked = {e["q"]: e for e in self.ev if e["ev"] == "ack"}
        # The host's clock just before `kill -9` and just after: a write
        # sent before the second may have reached the guest.
        self.cut_at = self.killed = None
        if args.cut_time:
            self.cut_at, self.killed = (float(t) for t in args.cut_time.split())
        # Under `--sync <ms>`: the pages `/_changes` handed over, and what
        # their writes were -- each there after the cut, whatever the
        # answers said.
        self.sync = args.sync_ms / 1000 if args.sync_ms else 0
        # A sync's own time as the rig's disk makes it (`SYNC_OWN`).
        self.own = args.sync_own_ms / 1000
        self.pages = sorted((e for e in self.ev if e["ev"] == "durable"), key=lambda e: e["at"])
        self.on_disk = {"docs": set(), "churn": {}, "spill": None, "idem": set()}
        for p in self.pages:
            for w in p["w"]:
                if w[1] == "docs":
                    self.on_disk["docs"].add(w[2])
                elif w[1] == "churn":
                    self.on_disk["churn"][w[2]] = max(w[3], self.on_disk["churn"].get(w[2], w[3]))
                elif w[1] == "spill":
                    self.on_disk["spill"] = max(w[3], self.on_disk["spill"] or w[3])
                elif w[1] == "idem":
                    self.on_disk["idem"].add(w[2])
        # Acknowledged writes the cut took, which only `--sync <ms>` allows:
        # (when its answer came, the change it landed as, what it was).
        self.lost = []
        # Acknowledged writes the cut kept: (the change it landed as, what).
        self.kept = []
        # Under `--sync always`, the acknowledged writes the cut took -- each
        # a finding, or a rewrite or a spill after the version a finding
        # refused (`took`) -- and those it kept: (when its answer came, q,
        # what), for `answered` to set against the compacts and spills
        # around the cut.
        self.gone_acked = []
        self.kept_acked = []

    def fail(self, what):
        self.bad.append(what)
        if len(self.bad) <= 40:
            print(f"BAD {what}")

    def rig(self, what):
        """A cut that did not test what it was for -- the rig's failure,
        not the server's, and the cut's all the same: it held nothing."""
        self.bad.append(what)
        print(f"RIG {what}")

    def sends(self, op):
        return [e for e in self.sent.values() if e["op"] == op]

    def run(self):
        a = self.args
        print(f"CHECK cut {a.cut} ({a.label}){' ' + a.prefix if a.prefix else ''}")
        for e in self.ev:
            if e["ev"] == "fail":
                self.fail(f"the server refused a write before the cut: {e['op']} {e['status']} {e['body'][:200]}")
            # A connection the server dropped while it ran stops its thread
            # and leaves its write in flight to the end; one lost before its
            # first write is `Load.warm`'s, tried again and counted below.
            elif e["ev"] == "error" and self.cut_at is not None and e["t"] < self.cut_at:
                sent = self.sent.get(e["q"], {})
                self.fail(
                    f"a connection failed {self.cut_at - e['t']:.3f} s before the cut, "
                    f"{e['t'] - sent.get('t', e['t']):.3f} s after its write was sent: {e['op']} q={e['q']} {e['what']}"
                )
        warm = [e for e in self.ev if e["ev"] == "warm-retry"]
        if warm:
            print(f"WARM {len(warm)} first request(s) tried again before any write: " + "; ".join(f"{e['op']} {e['what']}" for e in warm[:6]))
        self.describe_load()
        found = {}
        # A read the server would not answer -- a tenant it could not open
        # among them -- ends the check as a finding, with its verdict.
        try:
            if a.replica_url:
                self.replica_before()
            found["docs"] = self.docs()
            found["churn"] = self.churn()
            found["spill"] = self.spill()
            found["idem"] = self.idem()
            self.probe()
            if self.sync:
                self.window()
            elif self.gone_acked:
                self.answered()
            if a.replica_url:
                self.replica_after()
        except SystemExit as e:
            self.fail(f"the check could not go on: {e}")
        if self.bad:
            print(f"VERDICT cut {a.cut} {a.label}{' ' + a.prefix if a.prefix else ''} FAIL: {len(self.bad)} violations")
            sys.exit(1)
        print(f"VERDICT cut {a.cut} {a.label}{' ' + a.prefix if a.prefix else ''} PASS")
        if a.commit:
            with open(named(a, "state"), "w") as f:
                json.dump(found, f)

    def describe_load(self):
        """What the cut landed in: what was acknowledged, what was in flight,
        and the compacts and spills around it."""
        acks = {}
        for q in self.acked:
            op = self.sent[q]["op"]
            acks[op] = acks.get(op, 0) + 1
        names = {"s": "single puts", "b": "batches", "i": "keyed writes", "c": "rewrites", "x": "spills", "k": "compacts"}
        print("LOAD acknowledged: " + ", ".join(f"{acks.get(o, 0)} {names[o]}" for o in names))
        # Writes acknowledged while a compact was in flight: sent after it was
        # sent, answered before it was.
        spans = []
        for q, e in self.sent.items():
            if e["op"] == "k" and q in self.acked:
                spans.append((e["t"], self.acked[q]["t"]))
        during = 0
        for q, e in self.acked.items():
            if self.sent[q]["op"] in "sbicx":
                t0 = self.sent[q]["t"]
                if any(c0 <= t0 and e["t"] <= c1 for c0, c1 in spans):
                    during += 1
        print(f"LOAD {during} writes sent and acknowledged within a compact")
        for op, what in (("x", f"spills of {SPILL_DOCS * SPILL_LEN >> 20} MiB"), ("k", "compacts")):
            # From its send line, after the pause before it, to its answer.
            ms = [(e["t"] - self.sent[q]["t"]) * 1000 for q, e in self.acked.items() if self.sent[q]["op"] == op]
            if ms:
                print(f"LOAD {what} took {min(ms):.0f} to {max(ms):.0f} ms")
        if self.cut_at is not None:
            first = min(e["t"] for e in self.ev)
            flight = self.in_flight()
            print(f"LOAD the cut came {self.cut_at - first:.2f} s after the load began, {len(flight)} writes in flight")
            for q in sorted(self.sent):
                e = self.sent[q]
                if q in self.acked:
                    continue
                if e["t"] <= self.cut_at:
                    print(f"INFLIGHT {names[e['op']]} q={q}, sent {self.cut_at - e['t']:.3f} s before the cut")
                elif e["t"] <= self.killed:
                    print(f"INFLIGHT {names[e['op']]} q={q}, sent as QEMU was killed")
                else:
                    print(f"AFTER {names[e['op']]} q={q}, tried {e['t'] - self.killed:.3f} s after the cut")
            done = [(self.acked[q]["t"], q) for q in self.acked if self.sent[q]["op"] == "k" and self.acked[q]["t"] <= self.cut_at]
            if done:
                t, q = max(done)
                after = sum(1 for e in self.acked.values() if e["t"] > t and self.sent[e["q"]]["op"] in "sbicx")
                print(
                    f"LOAD the last compact answered before the cut, q={q}: sent {self.cut_at - self.sent[q]['t']:.3f} s "
                    f"and answered {self.cut_at - t:.3f} s before it, {after} writes acknowledged after its answer"
                )
            if not flight:
                # Under `--sync <ms>` a write is in flight for well under a
                # millisecond, so a kill may find every writer between two
                # writes by chance (run 43594792647's first cut); the cut
                # still held the server to the acknowledged writes no sync
                # had covered, which `window` checks. Only a cut holding
                # neither is vacuous.
                unsynced = self.unsynced() if self.sync else 0
                if unsynced:
                    print(
                        f"LOAD between writes, held to the window all the same: "
                        f"{unsynced} acknowledged writes no /_changes page had covered"
                    )
                else:
                    self.rig(
                        f"cut {self.args.cut} landed between writes: none was in flight when QEMU was killed"
                        + (", nor an acknowledged write left for a sync to cover" if self.sync else "")
                        + ", so it held nothing to a write cut short"
                    )

    def unsynced(self):
        """The acknowledged writes no `/_changes` page had covered when the
        cut came: what a cut under `--sync <ms>` holds the server to without
        any write in flight (`window` checks them against its bound)."""
        return self.handover()[1]

    def handover(self):
        """How long each acknowledged write took to reach the disk, from its
        answer to the first page reaching the change it landed as (unsorted),
        and how many no page had reached when the cut came."""
        lags = []
        unsynced = 0
        for k, t in placed(self.pages, self.sent, self.acked):
            if k == len(self.pages):
                unsynced += 1
            else:
                lags.append(max(0.0, self.pages[k]["at"] - t))
        return lags, unsynced

    def in_flight(self):
        """The writes in flight at the cut: sent no later than the host's
        clock after `kill -9`, and never answered -- the INFLIGHT lines. A
        write sent after it (AFTER) found QEMU gone. One sent between the
        clock before the kill and the one after it counts: under `--sync
        250` every write in flight at run 43438990710's cuts was sent
        then, the writes before it all answered."""
        return [q for q, e in self.sent.items() if q not in self.acked and e["t"] <= self.killed]

    def gone(self, e, what, disk):
        """A write of this cut that is not there: a finding, unless the
        server answered it without saying it was on disk (`--sync <ms>`), and
        no `/_changes` page held it -- then a write the cut took, held to the
        window. One never answered may be gone either way, unless a page held
        it."""
        acked = e["q"] in self.acked
        if acked and self.sync:
            a = self.acked[e["q"]]
            self.lost.append((a["t"], a.get("seq"), what))
        if disk:
            self.fail(f"{what} was handed over by /_changes as on disk and is gone")
        elif acked and not self.sync:
            self.fail(f"{what} was acknowledged and is gone")
            self.gone_acked.append((self.acked[e["q"]]["t"], e["q"], what))

    def kept_ack(self, e, what):
        a = self.acked.get(e["q"])
        if a is None:
            return
        self.kept_acked.append((a["t"], e["q"], what))
        if a.get("seq") is not None:
            self.kept.append((a["seq"], what))

    def docs(self):
        committed = {int(k): v for k, v in self.state["docs"].items()}
        rows = by_id(self.s.every("docs"))
        known = dict(committed)
        for i, (w, c, b) in committed.items():
            r = rows.get(i)
            if r is None:
                self.fail(f"docs {i} ({w}, cut {c}) was there after the cut before and is gone")
            else:
                self.whole_doc(i, w, c, b, r)
        acked = flight = landed = whole = lost = 0
        writes = [(e, [e["id"]], "s", None, f"docs {e['id']}") for e in self.sends("s")]
        writes += [(e, e["ids"], "b", e["b"], f"batch {e['b']}") for e in self.sends("b")]
        for e, ids, w, b, what in writes:
            for i in ids:
                known[i] = [w, self.args.cut, b]
            there = [i for i in ids if i in rows]
            disk = any(i in self.on_disk["docs"] for i in ids)
            if e["q"] in self.acked:
                acked += 1
            else:
                flight += 1
            for i in there:
                self.whole_doc(i, w, self.args.cut, b, rows[i])
            if len(there) not in (0, len(ids)):
                self.fail(f"{what} is half there: {len(there)} of {len(ids)}")
            elif not there:
                n = len(self.lost)
                self.gone(e, what, disk)
                lost += len(self.lost) - n
                if w == "b" and e["q"] not in self.acked:
                    print(f"BATCH {b} in flight at the cut: none of it there")
            else:
                self.kept_ack(e, what)
                if e["q"] not in self.acked:
                    landed += 1
                    if w == "b":
                        print(f"BATCH {b} in flight at the cut: all there")
                elif w == "b":
                    whole += 1
        for i in rows:
            if i not in known:
                self.fail(f"docs {i} is there and no write made it")
        print(
            f"DOCS {len(rows)} there: {len(committed)} from the cuts before, all there and whole; "
            f"{acked} acknowledged writes of this cut, {acked - lost} there and whole"
            + (f", {lost} gone with the cut" if self.sync else "")
            + f"; {flight} in flight, {landed} of them there and whole; {whole} acknowledged batches whole"
        )
        return {str(i): known[i] for i in rows if i in known}

    def whole_doc(self, i, w, c, b, r):
        n = SINGLE_LEN if w == "s" else BATCH_LEN
        if r.get("w") != w or r.get("c") != c or r.get("p") != text(w, i, n=n) or (w == "b" and r.get("b") != b):
            self.fail(f"docs {i} is not whole: {json.dumps(r)[:200]}")

    def churn(self):
        """One thread writes the rewrites, one at a time, each version after
        the last: a document holds the last version that must be there -- the
        last acknowledged, or under `--sync <ms>` the last a page held -- or
        one sent after it."""
        last = {int(k): v for k, v in self.state["churn"].items()}
        sent = {}
        for e in sorted(self.sends("c"), key=lambda e: e["q"]):
            sent.setdefault(e["id"], []).append(e)
        rows = by_id(self.s.every("churn"))
        out = {}
        moved = 0
        for i in set(last) | set(sent) | set(rows):
            mine = sent.get(i, [])
            versions = [last.get(i)] + [e["v"] for e in mine]
            floor = 0
            for k, e in enumerate(mine, 1):
                if (e["q"] in self.acked and not self.sync) or e["v"] <= self.on_disk["churn"].get(i, -1):
                    floor = k
            r = rows.get(i)
            v = r.get("v") if r else None
            allowed = versions[floor:]
            if v not in allowed:
                self.fail(f"churn {i} holds version {v}, and only {sorted(map(str, allowed))} may be there")
                self.took(mine, versions, v, f"churn {i}")
                continue
            at = versions.index(v, floor)
            for e in mine[at:]:
                self.gone(e, f"churn {i} version {e['v']}", False)
            if at > 0:
                self.kept_ack(mine[at - 1], f"churn {i} version {v}")
            if r is not None:
                if r.get("p") != text("c", i, v, n=CHURN_LEN):
                    self.fail(f"churn {i} version {v} is not whole")
                out[str(i)] = v
                moved += v != last.get(i)
        print(f"CHURN {len(rows)} documents, each at a version that may be there; {moved} moved this cut")
        return out

    def spill(self):
        """A spill's 40 documents at one version, all there or none: the last
        that must be there, or one sent after it."""
        mine = sorted(self.sends("x"), key=lambda e: e["q"])
        versions = [self.state["spill"]] + [e["v"] for e in mine]
        floor = 0
        for k, e in enumerate(mine, 1):
            if (e["q"] in self.acked and not self.sync) or e["v"] <= (self.on_disk["spill"] or -1):
                floor = k
        allowed = versions[floor:]
        rows = self.s.every("spill")
        held = {r.get("v") for r in rows}
        if rows and len(rows) != SPILL_DOCS:
            self.fail(f"a spill is half there: {len(rows)} of {SPILL_DOCS} documents")
        if len(held) > 1:
            self.fail(f"a spill is half there: its documents hold versions {sorted(held)}")
        v = rows[0].get("v") if rows else None
        if v not in allowed:
            self.fail(f"the spill holds version {v}, and only {sorted(map(str, allowed))} may be there")
            self.took(mine, versions, v, "spill")
        else:
            at = versions.index(v, floor)
            for e in mine[at:]:
                self.gone(e, f"spill version {e['v']}", False)
            if at > 0:
                self.kept_ack(mine[at - 1], f"spill version {v}")
        for r in rows:
            if r.get("p") != text("x", r["id"], r.get("v"), n=SPILL_LEN):
                self.fail(f"spill {r['id']} version {r.get('v')} is not whole")
        print(f"SPILL version {v}, all {len(rows)} documents of {SPILL_LEN >> 10} KiB whole; may be {sorted(map(str, allowed))}")
        return v

    def took(self, mine, versions, v, what):
        """One writer's versions of a document -- a churn document, the
        spill -- held at one older than the last acknowledged: one finding,
        the version refused, and `gone` never reached. Under `--sync always`
        each acknowledged write after the version it holds is one the cut
        took, and the one it holds one it kept, for the `LOST` lines
        (`answered`): run 47655139461's fourth cut took 19 rewrites among
        its 74 writes, and its lines counted 55. A version none of these
        wrote places nothing; none there, the cut took every write."""
        if self.sync or (v is not None and v not in versions):
            return
        at = versions.index(v) if v in versions else 0
        for e in mine[at:]:
            if e["q"] in self.acked:
                self.gone_acked.append((self.acked[e["q"]]["t"], e["q"], f"{what} version {e['v']}"))
        if at > 0:
            self.kept_ack(mine[at - 1], f"{what} version {v}")

    def idem(self):
        committed = set(self.state["idem"])
        mine = self.sends("i")
        acked = [e for e in mine if e["q"] in self.acked]
        flight = [e for e in mine if e["q"] not in self.acked]
        counts = {}
        for r in self.s.every("idem"):
            counts[r.get("k")] = counts.get(r.get("k"), 0) + 1
        for k in committed:
            if counts.get(k, 0) != 1:
                self.fail(f"idem {k} was there after the cut before and is there {counts.get(k, 0)} times")
        there = set()
        for e in mine:
            n = counts.get(e["k"], 0)
            if n > 1:
                self.fail(f"idem {e['k']} is there {n} times")
            elif n == 0:
                self.gone(e, f"keyed write {e['k']}", e["k"] in self.on_disk["idem"])
            else:
                there.add(e["k"])
                self.kept_ack(e, f"keyed write {e['k']}")
        known = committed | {e["k"] for e in mine}
        for k in counts:
            if k not in known:
                self.fail(f"idem {k} is there and no write made it")
        # Each sent again with its key: one there is answered as it was,
        # replayed -- its key's record is in the block its write landed in --
        # and one not there is written now, never replayed.
        replayed = 0
        for e in mine:
            body = {"query": "put idem {k: $1, c: $2}", "params": [e["k"], self.args.cut]}
            st, h, b = self.s.request("POST", self.s.prefix + "/query", json.dumps(body).encode(), {"Idempotency-Key": e["k"]})
            if not 200 <= st < 300:
                self.fail(f"idem {e['k']} sent again answered {st}: {b[:200]!r}")
                continue
            again = h.get("idempotent-replayed") == "true"
            if e["k"] not in there:
                if again:
                    self.fail(f"idem {e['k']} is not there, and sent again it was answered as replayed")
            elif e["q"] in self.acked:
                a = self.acked[e["q"]]
                if not again or st != a["status"] or b.decode() != a["answer"]:
                    self.fail(f"idem {e['k']} was acknowledged and sent again was not replayed: {st} {h.get('idempotent-replayed')} {b[:100]!r}")
                else:
                    replayed += 1
            elif again:
                replayed += 1
        counts = {}
        for r in self.s.every("idem"):
            counts[r.get("k")] = counts.get(r.get("k"), 0) + 1
        for e in mine:
            if counts.get(e["k"], 0) != 1:
                self.fail(f"idem {e['k']} is there {counts.get(e['k'], 0)} times after it was sent again")
        print(
            f"IDEM {len(acked)} acknowledged keys, {len([e for e in acked if e['k'] in there])} there once and replayed; "
            f"{len(flight)} in flight; {replayed} answered Idempotent-Replayed"
        )
        return sorted(committed | {e["k"] for e in mine})

    def answered(self):
        """Under `--sync always`, when the acknowledged writes the cut took
        were answered, against what it kept and the compacts and spills
        about them -- the `LOST` lines. Run 45255618401's fourth cut took 85
        and its check said only that, which left two readings standing:
        writes answered after a compact's swap, in a file the cut un-named,
        and writes answered while the compact in flight wrote its image,
        never handed to the disk (docs/design/windows.md#the-power-cut).
        The host's clock throughout: each answer as it came, the cut just
        before `kill -9`."""
        cut = self.cut_at
        if cut is None or not self.gone_acked:
            return
        gone = sorted(self.gone_acked)
        old, new = gone[0], gone[-1]
        print(
            f"LOST {len(gone)} acknowledged writes gone, answered {(cut - old[0]) * 1000:.0f} to "
            f"{(cut - new[0]) * 1000:.0f} ms before the cut: the oldest {old[2]} (q={old[1]}), the newest {new[2]} (q={new[1]})"
        )
        later = sorted(k for k in self.kept_acked if k[0] > old[0])
        if later:
            print(
                f"LOST {len(later)} acknowledged writes answered after the oldest gone one are there, "
                f"the last answered {(cut - later[-1][0]) * 1000:.0f} ms before the cut: {later[-1][2]} (q={later[-1][1]})"
            )
        else:
            kept = max(self.kept_acked, default=None)
            print(
                "LOST no acknowledged write answered after the oldest gone one is there"
                + (f"; the last there was answered {(cut - kept[0]) * 1000:.0f} ms before the cut: {kept[2]} (q={kept[1]})" if kept else "")
            )
        # Each compact and spill that ran, or was answered, from a second
        # before the oldest gone write: when it was sent and answered, and
        # how many of the gone writes were answered while it ran and after
        # its answer.
        names = {"k": "compact", "x": "spill"}
        for q in sorted(self.sent):
            e = self.sent[q]
            if e["op"] not in names or e["t"] > self.killed:
                continue
            done = self.acked.get(q, {}).get("t")
            if done is not None and done < old[0] - 1.0:
                continue
            during = sum(1 for g in gone if e["t"] <= g[0] and (done is None or g[0] <= done))
            after = sum(1 for g in gone if done is not None and g[0] > done)
            print(
                f"LOST {names[e['op']]} q={q} sent {(cut - e['t']) * 1000:.0f} ms before the cut, "
                + (f"answered {(cut - done) * 1000:.0f} ms before it" if done is not None else "never answered")
                + f": {during} gone writes answered while it ran, {after} after its answer"
            )

    def probe(self):
        i = self.args.cut * 10 + (1 if self.args.label == "plain" else 2)
        st, _, b = self.s.query("put probe {id: $1, c: $2, label: $3}", (i, self.args.cut, self.args.label))
        if st != 200:
            self.fail(f"a new write after the cut was refused: {st} {b[:200]!r}")
            return
        rows = self.s.rows("get probe where id = $1", (i,))
        if len(rows) != 1:
            self.fail(f"a new write after the cut was not read back: {rows}")
        else:
            print("PROBE a new write taken and read back")

    def window(self):
        """`--sync <ms>`'s promise, held to fixed numbers: a write the cut
        took was answered within the sync's window of it, and the syncs
        came. The syncer sleeps `ms` after each sync, then takes what was
        written under the write lock and fsyncs it once the lock is let go
        (`run_syncer`); a write landing just after a sync took its writes
        waits out the rest of that sync, the sleep and the whole of the
        next. So an acknowledged write the cut took was answered no longer
        before it than `ms` and two syncs' own time (`loss_bound`) -- the
        host's clock read before the kill, earlier than the guest's end, and
        at the write's answer, later than its landing, only shorten the span
        measured. And each page came once a sync was done, `ms` and its own
        time after the one before, while a write waited for it: no
        acknowledged write waited for a page more than `ms` and one sync's
        own time (`ceiling`) past the page before it -- or past its own
        answer, if that came later --
        nor at the cut past the last page, or a sync came late; and at the
        median the pages came `ms` and `SYNC_MEDIAN` apart at most, over the
        gaps an acknowledged write waited through whole, or the syncer was
        slowed. A stretch leaves out a stall of the host's reader in it,
        the part of its turn past `READER_TURN` where the page after it may
        have been on disk when it asked, none of its acknowledged writes
        sent after the request (`stall`): the server cannot have been late
        while its page waited for the reader, though it may have been late
        before -- the check reads the clock from below there. A server with
        nothing to sync hands no page over, so a gap
        counts only from the first acknowledged write the page before it had
        not handed over: an idle stretch is no late sync, nor part of the
        median, and a cut none of whose answers carried its change
        (`Fennec-Seq`) held nothing to either, the rig's. Both bounds are
        one number, a sync's own time (`self.own`), and no bound is read
        from the pages: one read from them grew with the stall it was to
        find. What the cut kept is a prefix of the writes: no
        write it took landed before one it kept."""
        a = self.args
        if self.cut_at is None:
            return
        cut = self.cut_at
        ats = [min(p["at"], cut) for p in self.pages]
        if len(ats) < 2:
            self.fail(f"the /_changes reader was handed {len(ats)} page(s): nothing to hold the window to")
            return
        gaps = [y - x for x, y in zip(ats, ats[1:])]
        # Each stretch a write may wait through -- to the first page, between
        # two, from the last to the cut -- counted from the later of its start
        # and the first acknowledged write that waited through it, if any did.
        first = waiting(self.pages, self.sent, self.acked)
        if first[0] is None and any(self.sent[q]["op"] != "k" for q in self.acked):
            self.rig("no acknowledged write was answered with its change (`Fennec-Seq`): nothing to hold the syncs to")
        # (how long, where, from, to, the reader's stall taken off): each
        # stretch's wait and its instant.
        ceil = ceiling(self.sync, self.own)
        bound = loss_bound(self.sync, self.own)
        last = newest(self.pages, self.sent, self.acked)
        spans = waits(self.pages, ats, first, last, cut)
        idle = []
        for start, end, w, whole, _ in stretched(ats, first, cut):
            if start is not None and end - start > ceil and (w is None or (w > start and end - w <= ceil)):
                idle.append((end - start, end - w if w is not None and w < end else 0.0, whole))
        longest = max(spans, default=(0.0, "no acknowledged write waited for a page", None, None, 0.0, None))
        late = [s for s in spans if s[0] > ceil]
        if late:
            self.fail(
                f"a late sync: {len(late)} gap(s) past the ceiling of {ceil * 1000:.0f} ms, "
                f"the longest {longest[0] * 1000:.0f} ms {longest[1]}"
                + (f", less {longest[4] * 1000:.0f} ms of the reader's stall" if longest[4] else "")
            )
        # The median over the gaps a write waited through whole (`SYNC_MEDIAN`),
        # all of them where none was.
        held = [y - x for i, (x, y) in enumerate(zip(ats, ats[1:]), 1) if first[i] is not None and first[i] <= x] or gaps
        med = sorted(held)[len(held) // 2]
        if med > self.sync + SYNC_MEDIAN:
            self.fail(
                f"a slowed syncer: its pages came every {med * 1000:.0f} ms at the median, past "
                f"{(self.sync + SYNC_MEDIAN) * 1000:.0f} ms, {self.sync * 1000:.0f} and a median sync's own time of "
                f"{SYNC_MEDIAN * 1000:.0f} ms at most"
            )
        lags, unsynced = self.handover()
        lags.sort()
        # The reader's turn: from a page's head to its next request, what a
        # sync done meanwhile waited to be seen -- past `READER_TURN`, with
        # none of the next page's writes sent after it asked, the reader's
        # stall.
        turns = [y["sent"] - x["at"] for x, y in zip(self.pages, self.pages[1:])]
        long = [i for i, t in enumerate(turns, 1) if t > READER_TURN]
        on_disk = sum(1 for i in long if last[i] is None or last[i] <= self.pages[i]["sent"])
        if lags:
            print(
                f"SYNCS {len(self.pages)} pages handed over, one every {med * 1000:.0f} ms (median), "
                f"{max(gaps) * 1000:.0f} ms at most, the reader's turn {max(turns) * 1000:.0f} ms at most, "
                + (
                    f"{len(long)} past {READER_TURN * 1000:.0f} ms, {on_disk} of them the reader's stall (none of "
                    "the next page's writes sent after it asked); "
                    if long
                    else f"none past {READER_TURN * 1000:.0f} ms; "
                )
                + f"an acknowledged write handed over {lags[len(lags) // 2] * 1000:.0f} ms after its answer (median), "
                f"{lags[min(len(lags) - 1, len(lags) * 99 // 100)] * 1000:.0f} ms at p99, {lags[-1] * 1000:.0f} ms at most; "
                f"{unsynced} acknowledged writes not handed over before the cut"
            )
        if idle:
            g, waited, where = max(idle)
            print(
                f"IDLE {len(idle)} gap(s) past the ceiling that no acknowledged write waited through whole, "
                f"the longest {g * 1000:.0f} ms {where}, of which one waited {waited * 1000:.0f} ms"
            )
        lost = sorted(self.lost, key=lambda x: x[0])
        span = cut - lost[0][0] if lost else 0.0
        # A wait past the ceiling is a late sync, and a loss past the bound
        # a cut the window fails: either ends the guest's check here.
        if a.name and (longest[0] > ceil or span > bound):
            # The line judges nothing, so nothing of another tenant's file
            # ends this tenant's check: a load killed in the middle of a
            # line leaves it torn, and the lines after this one are the
            # cut's verdict.
            try:
                self.node(longest)
            except (OSError, ValueError, KeyError) as e:
                print(f"NODE cut {a.cut} {a.label} {a.prefix}: the other tenants' events not read ({type(e).__name__}: {e})")
        stalled = [s for s in spans if s[4]]
        most = max(stalled, key=lambda s: s[4], default=None)
        if most:
            page = self.pages[most[5]]
            # How soon the page came on its request, and its newest write's
            # send before the request: what the next stall measures.
            came = (
                f"the page came {(page['at'] - page['sent']) * 1000:.0f} ms after the request, "
                + (
                    f"its newest write sent {(page['sent'] - last[most[5]]) * 1000:.0f} ms before it"
                    if last[most[5]] is not None
                    else "no acknowledged write on it"
                )
            )
        when = f"{span * 1000:.0f} ms before it" if span >= 0 else f"{-span * 1000:.0f} ms after it was noted"
        print(
            f"WINDOW cut {a.cut} {a.label}{' ' + a.prefix if a.prefix else ''}: "
            + (
                f"{len(lost)} acknowledged writes gone with the cut, the first answered {when} ({lost[0][2]})"
                if lost
                else "no acknowledged write gone with the cut"
            )
            + f"; the bound {self.sync * 1000:.0f} + 2 x {self.own * 1000:.0f} (two syncs' own time) = {bound * 1000:.0f} ms"
            + f"; the longest gap {longest[0] * 1000:.0f} ms, {longest[1]}, against a ceiling of "
            + f"{self.sync * 1000:.0f} + {self.own * 1000:.0f} (a sleep and a sync) = {ceil * 1000:.0f} ms"
            + (
                f"; the reader's stall taken off {len(stalled)} wait(s), at most {most[4] * 1000:.0f} ms of the "
                f"{(most[0] + most[4]) * 1000:.0f} {most[1]} (its turn past {READER_TURN * 1000:.0f} ms; {came})"
                if stalled
                else "; no stall of the reader's taken off"
            )
            + f"; the median {med * 1000:.0f} ms, against {(self.sync + SYNC_MEDIAN) * 1000:.0f}"
        )
        if span > bound:
            self.fail(f"an acknowledged write answered {span * 1000:.0f} ms before the cut is gone: past the window's {bound * 1000:.0f} ms ({lost[0][2]})")
        gone = [x for x in lost if x[1] is not None]
        if gone and self.kept:
            first = min(gone, key=lambda x: x[1])
            last = max(self.kept, key=lambda x: x[0])
            if last[0] > first[1]:
                self.fail(
                    f"the cut kept {last[1]} (change {last[0]}) and took {first[2]} (change {first[1]}), which landed before it: "
                    "not a prefix of the writes"
                )
            else:
                print(f"LOST a prefix kept: every acknowledged write gone landed after change {last[0]}, the last kept")

    def node(self, longest):
        """The NODE line: over `longest`, the stretch this tenant waited
        longest through for a page -- (how long, where, from, to) on the
        host's clock -- each other tenant of the node's longest wait for a
        page over it, read from the events its load wrote beside this one's
        by the rule this tenant's own are read by (`wait_in`): from the later
        of the page before and the first acknowledged write that page had
        not handed over. A tenant with no write waiting hands no page over,
        so a raw gap between its pages would read its idle stretch as a
        stalled sync -- run 47567460066's tenant `d`, its first two pages
        1 304 ms apart and its first write answered a second into its load.
        A wait past the interval and a median sync's own time
        (`SYNC_MEDIAN`), longer than pages come at the median, is a sync of
        that tenant's late over the same instant. Each tenant has a file and
        a sync thread of its own, so a stall in every tenant at once was
        held beneath them -- the guest's disk, its journal or the host --
        and one in this tenant alone in its own path. A guest's check ends
        at its first failed verdict, which left run 47588473610's other
        tenants unjudged at the cut that failed; this line is read from
        their events, and judges nothing."""
        a = self.args
        _, where, lo, hi = longest[:4]
        mine = os.path.basename(named(a, "events", a.cut))
        others = {}
        for f in sorted(os.listdir(a.state)):
            m = re.fullmatch(rf"events-{a.cut}-(\w+)\.jsonl", f)
            if not m or f == mine:
                continue
            with open(os.path.join(a.state, f)) as fh:
                ev = [json.loads(line) for line in fh if line.strip()]
            pages = sorted((e for e in ev if e["ev"] == "durable"), key=lambda e: e["at"])
            sent = {e["q"]: e for e in ev if e["ev"] == "send"}
            acked = {e["q"]: e for e in ev if e["ev"] == "ack"}
            ats = [min(p["at"], self.cut_at) for p in pages]
            spans = waits(pages, ats, waiting(pages, sent, acked), newest(pages, sent, acked), self.cut_at)
            others[m[1]] = max((s[0] for s in spans if s[2] < hi and s[3] > lo), default=0.0)
        if not others:
            return
        late = [n for n, g in others.items() if g > self.sync + SYNC_MEDIAN]
        start = next((e["t"] for e in self.ev if e["ev"] == "start"), lo)
        gaps = ", ".join(f"{n} {g * 1000:.0f}" for n, g in others.items())
        if len(late) == len(others):
            said = "every tenant's syncs late at once"
        elif late:
            said = f"{' and '.join(late)} late with it"
        else:
            said = "this tenant's alone"
        print(
            f"NODE cut {a.cut} {a.label} {a.prefix}: its longest wait {longest[0] * 1000:.0f} ms {where}, "
            f"{lo - start:.3f} to {hi - start:.3f} s into its load; the other tenants' longest waits for a page over it "
            f"{gaps} ms, {len(late)} of {len(others)} past {(self.sync + SYNC_MEDIAN) * 1000:.0f} ms (the interval and a "
            f"median sync's own time): {said}"
        )

    def replica_before(self):
        """The replica as the cut left it (`replica`), held to the primary as
        it came back: a primary sends a write once an fsync covered it, so it
        holds every write any replica was sent -- the replica's change no
        later than the primary's, on a history the primary holds it on
        (`replica_history`), each of its documents the primary's or one the
        primary wrote over since."""
        with open(named(self.args, "replica", self.args.cut)) as f:
            snap = json.load(f)
        seq, history = self.s.seq()
        n = len(self.bad)
        if snap["seq"] > seq:
            self.fail(f"the replica held change {snap['seq']}, and the primary came back at {seq}: it lost what it had sent")
        self.replica_history(snap["seq"], snap["history"], history)
        mine = snapshot(self.s)
        for c in ("docs", "probe"):
            for i, d in snap[c].items():
                if mine[c].get(i) != d:
                    self.fail(f"the replica held {c} {i}, which the primary has not as it was: {mine[c].get(i)} against {d}")
        for c in ("churn", "spill"):
            for i, (v, d) in snap[c].items():
                p = mine[c].get(i)
                if p is None or p[0] < v or (p[0] == v and p[1] != d):
                    self.fail(f"the replica held {c} {i} at version {v}, the primary {p and p[0]}")
        keys = set(mine["idem"])
        for k in snap["idem"]:
            if k not in keys:
                self.fail(f"the replica held idem {k}, which the primary has not")
        if len(self.bad) == n:
            print(
                f"REPLICA as the cut left it: change {snap['seq']}, {len(snap['docs'])} documents; "
                f"the primary came back at change {seq} holding every one"
            )
        self.standby_near(snap["seq"], seq)

    def replica_history(self, held, theirs, mine):
        """The replica's history as the cut left it, at change `held`,
        against the primary's as it came back. An open that cannot show its
        last writer stopped clean -- every power cut's -- forks the history
        where the file came back, before anything it writes
        (docs/design/replication.md#a-streams-history), and the replica,
        sent only what an fsync covered, stood at or before that change: it
        goes on across the fork as across a promotion. So its history is
        the primary's, or one the primary's lineage forked from at `held`
        or later -- asked of the primary (`Server.holds`), not read from the
        ids differing -- and the primary's then a later term of the same
        lineage (`fork`). A replica on the root names none: the root is
        every database's, and proves nothing the change does not."""
        if not theirs or theirs == mine:
            return
        status, body = self.s.holds(held, theirs)
        if status != 200:
            self.fail(
                f"the replica's history {theirs} at change {held} is not one the primary's {mine} holds it on: "
                f"{status} {body[:200]!r}"
            )
            return
        t, m = fork(theirs), fork(mine)
        if not (t and m and m[0] > t[0] and m[1] == t[1]):
            self.fail(f"the primary holds change {held} of the replica's history {theirs}, and its own {mine} is no later fork of it")
            return
        print(f"FORK the primary came back on history {mine}, forked from the replica's {theirs} at change {held} or after it")

    def standby_near(self, held, back):
        """The standby against the node's tip at the cut: the acknowledged
        writes above the change it held -- what a promotion at the cut
        would have lost -- counted, and how long before the cut the oldest
        of them was on the node's disk held to `STANDBY_LAG`. The cuts
        before this one's left it at the node's change (`replica_after`),
        so only this cut's writes can be above it. Under `--sync always` a
        write is on disk when it is answered; under `--sync <ms>` it is
        answered first and sent once a sync covered it, so a write is on
        disk from the first `/_changes` page reaching it, and one no page
        had reached at the cut was sent to no standby -- the cut may take it
        from the node too, which `window` holds to its bound."""
        a = self.args
        writes = [e for q, e in self.acked.items() if self.sent[q]["op"] != "k"]
        acked = [(e["t"], e["seq"]) for e in writes if e.get("seq") is not None]
        if writes and not acked:
            self.rig(f"the node answered none of cut {a.cut}'s {len(writes)} writes with its change (`Fennec-Seq`): nothing to hold the standby to")
        above = sorted(x for x in acked if x[1] > held)
        tip = max((s for _, s in acked), default=held)
        if self.sync:
            nexts = [p["next"] for p in self.pages]
            on_disk = [self.pages[k]["at"] for k in (bisect.bisect_left(nexts, s) for _, s in above) if k < len(nexts)]
        else:
            on_disk = [t for t, _ in above]
        lag = max(0.0, self.cut_at - min(on_disk)) if on_disk and self.cut_at is not None else 0.0
        if not above:
            what = "no acknowledged write above it: a promotion at the cut would have lost none"
        elif self.sync:
            what = f"{len(above)} acknowledged writes above it, {len(on_disk)} of them on the node's disk" + (
                f", the oldest from {lag * 1000:.0f} ms before the cut" if on_disk else ""
            ) + ": what a promotion at the cut would have lost"
        else:
            what = (
                f"{len(above)} acknowledged writes above it, the oldest answered {lag * 1000:.0f} ms before the cut: "
                "what a promotion at the cut would have lost"
            )
        print(
            f"STANDBY cut {a.cut} {a.label}{' ' + a.prefix if a.prefix else ''}: held change {held}, "
            f"{max(0, tip - held)} behind the last acknowledged ({tip}) and {max(0, back - held)} behind the node as it came back ({back}); "
            + what
        )
        if lag > STANDBY_LAG:
            self.rig(
                f"the standby lacked a write the node acknowledged and had on disk {lag * 1000:.0f} ms before cut {a.cut}, "
                f"past {STANDBY_LAG * 1000:.0f} ms: so far behind, it held nothing of the node's last {lag:.1f} s to it"
            )

    def replica_after(self):
        """The replica once it has followed the primary to the change the
        check left it at: the same rows, collection by collection."""
        seq, _ = self.s.seq()
        r = Server(self.args.replica_url, self.tok, timeout=60, prefix=self.args.prefix)
        t0 = time.time()
        for _ in range(REPLICA_WAITS):
            st, _, b = r.query("get probe limit 1", headers={"Fennec-After": str(seq), "Fennec-Wait": "30000"})
            if st == 200:
                break
            if st != 504:
                self.fail(f"the replica answered {st} waiting for change {seq}: {b[:200]!r}")
                return
        else:
            self.fail(f"the replica did not reach change {seq} in {time.time() - t0:.0f} s: {b[:200]!r}")
            return
        took = time.time() - t0
        mine, theirs = snapshot(self.s), snapshot(r)
        n = len(self.bad)
        for c in COLLECTIONS:
            if mine[c] != theirs[c]:
                a, b = mine[c], theirs[c]
                self.fail(f"the replica's {c} is not the primary's: {len(b)} rows against {len(a)}, {len(set(a) ^ set(b))} in one alone")
        if len(self.bad) == n:
            print(
                f"REPLICA reached the primary's change {seq} {took:.1f} s after the check asked, "
                f"and holds the same rows: {len(mine['docs'])} documents"
            )


def replica(args):
    """A replica of the tenant as the cut left it, read before the primary
    comes back: its change, its history and its rows' digests."""
    s = Server(args.replica_url, token(args), timeout=600, prefix=args.prefix)
    seq, history = s.seq()
    snap = snapshot(s)
    with open(named(args, "replica", args.cut), "w") as f:
        json.dump({"seq": seq, "history": history} | snap, f)
    print(f"REPLICA {args.prefix} held change {seq} when the primary went: {len(snap['docs'])} documents")


def main():
    p = argparse.ArgumentParser()
    p.add_argument("cmd", choices=["setup", "load", "check", "replica"])
    p.add_argument("--url", default="http://127.0.0.1:8080")
    p.add_argument("--token-file", required=True)
    p.add_argument("--state", required=True)
    p.add_argument("--cut", type=int, default=0)
    p.add_argument("--seed", default="0")
    p.add_argument("--label", default="plain")
    p.add_argument("--cut-time")
    p.add_argument("--commit", action="store_true")
    p.add_argument("--prefix", default="", help="a --dir node's tenant: /t/<tenant>")
    p.add_argument("--name", default="", help="keeps a tenant's state and events apart")
    p.add_argument("--ops", default="", help="the load's threads, a letter each (ssbcxk)")
    p.add_argument("--sync-ms", type=int, default=0, help="the server's --sync <ms>; 0 for always")
    p.add_argument(
        "--sync-own-ms",
        type=int,
        default=round(SYNC_OWN * 1000),
        help="a sync's own time on the rig's disk, both of --sync-ms's bounds from it (SYNC_OWN)",
    )
    p.add_argument("--replica-url", default="", help="a replica of the tenant, held to it")
    a = p.parse_args()
    if a.sync_own_ms <= 0:
        p.error(f"--sync-own-ms is a time past 0, not {a.sync_own_ms}")
    if a.cmd == "setup":
        setup(a)
    elif a.cmd == "load":
        Load(a).start()
    elif a.cmd == "replica":
        replica(a)
    else:
        Check(a).run()


if __name__ == "__main__":
    main()
