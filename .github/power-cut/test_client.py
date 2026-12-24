#!/usr/bin/env python3
"""The power cut's check held to what it must find (client.py): a cut's
events written as `load` notes them, read back by a `Check` over a server
that answers with the rows the cut left, and the verdict asked.

    python3 .github/power-cut/test_client.py

`--sync 250`'s window, held to a sync's own time in memory (client.py's
`SYNC_OWN`, 200 ms): a syncer that keeps its interval passes, and so does
one whose disk is slow for two syncs, as run 43462058075's was, two syncs
of 190 ms with the cut in the second, and the slowest syncs of #772's
server in memory (pages 314 ms apart, a write handed over 344 ms after its
answer);
one that stopped 3 s before the cut, one that syncs every second, one
every half second, one every 400 ms, one stuck for a second and a half in
the middle, and a node's tick that passed a tenant over, its pages 508 ms
apart, each fail -- the first two the cases PR #627's review found the
window's bound, read from the pages being judged, letting pass (bounds of
3 058 and 1 708 ms; 3 050 and 1 707 here). Run 47650231608's fifth cut, a
sync of 210 ms and the cut 395 ms into the next on the runner's disk, fails
the bounds of memory and passes a rig giving the runner's disk's own,
750 ms, as two syncs of 700 ms do. A gap with no acknowledged write waiting
is no late sync: an early page and an idle second before the writes, as run
47567460066's tenant `d` met them, and the writers idle mid-load, each
pass, and an idle gap is no part of the median; a syncer stuck at the
load's start, after such an idle second, behind a late first page holding
none of the writes, for two slow syncs back to back as run 45788961922's
node met them, and after writes answered while a sync was under way each
fail, and answers carrying no change fail as the rig's. A stall of the
host's reader past a reader's turn, none of its next page's writes sent
after it asked, is taken off the wait it lies in and said: 400 ms as run
47713217506's fifth cut met it, 450 and 1 500 pass, and so does one whose
page came 150 ms after the request, the page's way the server's (360 ms
fails); a tick that passed a tenant over fails beside the turns of 90 ms
that run's other cuts had, and while the reader stalled 300 or 410 ms and
the server held its request, writes sent after it on the page, however
soon it came (98 ms), and passes only inside a stall that outlasted it,
which the events cannot tell apart. A cut with no write in flight fails as
the rig's (under `--sync 250` only if no acknowledged
write was unsynced either), and so does a standby far behind the node;
one at its tip counts what a promotion at the cut would have lost. Under
`--sync 250` a node's standby is held from when a write was on disk, the
first page reaching it: one at the last sync, or a sync behind, passes,
and one lacking what was on disk 2 s before the cut fails. A node's tenant
whose wait passed the window's ceiling names on its `NODE` line which other
tenants' pages stalled over the same instant -- all of them, as at run
47588473610's fourth cut, none, or some -- from their events alone, a
tenant a tick passed over named by its own, its verdict as it was, one
with no write waiting over it not stalled but idle, one whose reader
stalled over it not late; within the bound, and
for a file, there is no such line. Under `--sync always` the `LOST` lines
say when the gone writes were answered against what the cut kept and the
compacts about them: gone from the last compact's answer on, gone while a
compact ran with later ones kept, rewrites taken alone, a spill taken or
kept, and nothing said of a cut that kept every acknowledged write. A
standby's history is held to the node's as the node judges a read sent
after a change of it: run 49443455756's first cut, the standby on the
history the node's open forked from at its change, passes, and so does one
two forks back; one of another lineage, one past the fork point -- whose
change alone passes -- and a node naming no later fork of the lineage
each fail. The standard library alone, as client.py: ci.yml's fmt job runs it.
"""

import argparse
import contextlib
import io
import json
import os
import shutil
import sys
import tempfile
import unittest
from unittest import mock

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import client  # noqa: E402

# A host's clock far from zero, as time.time() reads.
T0 = 1_800_000_000.0
CUT = 1


class Rows:
    """The server after the cut: the rows of each collection it kept."""

    def __init__(self, docs, **others):
        self.docs = docs
        self.others = others

    def every(self, c):
        return list(self.docs if c == "docs" else self.others.get(c, []))


def load(interval, own, until, stop=None, stall=None, slow=None, every=0.004, begin=0.0, pause=None):
    """A cut's events and what the cut kept, for a syncer that sleeps
    `interval` after each sync, takes every write landed by then and hands
    its page over `own` later -- taking none from `stop` seconds into the
    load, none from `stall[0]` to `stall[1]`, and the first sync taking its
    writes from each of `slow`'s seconds in its own time; a sync with nothing
    to take hands no page over. A single put is answered every `every` s from
    `begin` s into the load to the cut, `until` s in, none from `pause[0]`
    to `pause[1]`, each the next change; one more is sent as QEMU is killed,
    and never answered. The cut keeps every write a sync took whose page
    came before it."""
    cut_at = T0 + until
    killed = cut_at + 0.002
    ev = [{"ev": "start", "cut": CUT, "t": T0}]
    acks = []
    n = 0
    t = T0 + begin + every
    while t < cut_at:
        if pause and pause[0] <= t - T0 < pause[1]:
            t = T0 + pause[1]
            continue
        n += 1
        i = CUT * client.BASE + n
        ev.append({"ev": "send", "op": "s", "q": n, "id": i, "t": round(t, 4)})
        ev.append({"ev": "ack", "op": "s", "q": n, "status": 200, "seq": n, "t": round(t + 0.0005, 4)})
        acks.append((t + 0.0005, n, i))
        t += every
    n += 1
    ev.append({"ev": "send", "op": "s", "q": n, "id": CUT * client.BASE + n, "t": round(cut_at + 0.001, 4)})
    kept = []
    taken = 0
    at = prev = T0
    take = T0 + 0.1
    slow = dict(slow or {})
    while True:
        if stall and stall[0] <= take - T0 < stall[1]:
            take = T0 + stall[1]
        due = [k for k in slow if k <= take - T0]
        took = slow.pop(min(due)) if due else own
        if (stop is not None and take - T0 >= stop) or take + took > cut_at:
            break
        at = take + took
        new = [(s, i) for a, s, i in acks if a < take and s > taken]
        if new:
            taken = new[-1][0]
            kept += new
            ev.append(
                {
                    "ev": "durable",
                    "sent": round(prev + 0.002, 4),
                    "at": round(at, 4),
                    "next": taken,
                    "seq": taken,
                    "w": [[s, "docs", i] for s, i in new],
                    "t": round(at, 4),
                }
            )
            prev = at
        take = at + interval
    rows = [{"id": i, "w": "s", "c": CUT, "p": client.text("s", i, n=client.SINGLE_LEN)} for _, i in kept]
    return ev, rows, cut_at, killed


def early(ev, at=0.0255):
    """The reader's first page `at` s into the load, holding none of its
    writes: what was on disk before them, as run 47567460066's first cut
    handed tenant `d` the setup's five changes 25.5 ms in."""
    page = {"ev": "durable", "sent": T0 + 0.0085, "at": T0 + at, "next": 0, "seq": 0, "w": [], "t": T0 + at}
    return ev[:1] + [page] + ev[1:]


def passed_over(at, until=8.0):
    """`load`'s `stall` passing over the syncer's take at or after `at` s
    into the load, as a node's tick passed over a tenant a request held at
    that instant before #772: its next take one interval later, its pages
    two intervals and a sync apart."""
    ev, *_ = load(0.25, 0.008, until)
    take = min(e["at"] - 0.008 for e in ev if e["ev"] == "durable" and e["at"] - 0.008 >= T0 + at) - T0
    return (take - 0.001, take + 0.25)


def reader(ev, cut_at, turn=0.002, stalls=(), way=0.006):
    """`load`'s events as a reader would note them that takes `turn` after
    each page to ask for the next, and `stalls`' (s into the load, how long)
    after the first page from that instant on -- `load`'s pages are the
    server's syncs as it finishes them, its own reader always asking: a sync
    finished while the reader was not asking waits on disk, and comes `way`
    after the request, with any other finished by then, in one page; one
    not yet finished comes as it is."""
    syncs = [e for e in ev if e["ev"] == "durable"]
    out = [e for e in ev if e["ev"] != "durable"]
    stalls = dict(stalls)
    ask = T0 + 0.002
    i = 0
    while i < len(syncs):
        got = [s for s in syncs[i:] if s["at"] <= ask] or syncs[i : i + 1]
        at = ask + way if got[-1]["at"] <= ask else got[-1]["at"]
        if at > cut_at:
            break
        i += len(got)
        w = [x for s in got for x in s["w"]]
        last = got[-1]
        out.append({"ev": "durable", "sent": round(ask, 4), "at": round(at, 4), "next": last["next"], "seq": last["seq"], "w": w, "t": round(at, 4)})
        due = [k for k in stalls if k <= at - T0]
        ask = at + (stalls.pop(min(due)) if due else turn)
    return out


class Cut:
    """A `Check` of one cut, its files in a directory of its own."""

    def __init__(self, test, ev, cut_at, killed, sync_ms=250, name="", others=None, own=client.SYNC_OWN):
        """`name` makes it a node's tenant's, and `others` the events of the
        node's other tenants, by name, written beside its own as their loads
        write them; `own` the sync's own time the rig gives (`--sync-own-ms`)."""
        d = tempfile.mkdtemp(prefix="power-cut-test-")
        test.addCleanup(shutil.rmtree, d)
        with open(os.path.join(d, "token"), "w") as f:
            f.write("t")
        tag = f"-{name}" if name else ""
        with open(os.path.join(d, f"state{tag}.json"), "w") as f:
            json.dump({"docs": {}, "churn": {}, "spill": None, "idem": []}, f)
        for n, events in [(tag, ev)] + [(f"-{n}", e) for n, e in (others or {}).items()]:
            with open(os.path.join(d, f"events-{CUT}{n}.jsonl"), "w") as f:
                for e in events:
                    f.write(json.dumps(e) + "\n")
        args = argparse.Namespace(
            url="http://127.0.0.1:9",
            token_file=os.path.join(d, "token"),
            state=d,
            cut=CUT,
            seed="0",
            label="plain",
            cut_time=f"{cut_at} {killed}",
            commit=False,
            prefix=f"/t/{name}" if name else "",
            name=name,
            ops="",
            sync_ms=sync_ms,
            sync_own_ms=round(own * 1000),
            replica_url="",
        )
        self.check = client.Check(args)
        self.out = io.StringIO()

    def __call__(self, *steps):
        """Runs the check's steps, its printing kept; what it found."""
        with contextlib.redirect_stdout(self.out):
            for step in steps:
                step()
        return self.check.bad

    def window(self, rows):
        self.check.s = Rows(rows)
        return self(self.check.docs, self.check.window)


# The loss bound, in the check's words: 250 ms and two syncs' own time of
# 200, written out as the ceiling's 450 is: read from `loss_bound`, it held
# no number, and a bound of 850 ms in memory passed every test.
LOSS_MS = 650


def has(bad, what):
    return any(what in b for b in bad)


class Window(unittest.TestCase):
    def test_a_syncer_keeping_its_interval_passes(self):
        # 250 ms of sleep and 8 ms of syncing, the cut 13 s in: what it
        # took was answered within the last sync's window.
        ev, rows, cut_at, killed = load(0.25, 0.008, 13.0)
        c = Cut(self, ev, cut_at, killed)
        self.assertEqual(c.window(rows), [], c.out.getvalue())
        lost = sorted(c.check.lost)
        self.assertTrue(lost, "the cut took no acknowledged write")
        self.assertLessEqual(cut_at - lost[0][0], 0.25 + 0.008 * 2)
        self.assertIn("LOST a prefix kept", c.out.getvalue())

    def test_a_syncer_stopped_3_s_before_the_cut_fails(self):
        # The review's first case: the writes gone from 3.0 s before the
        # cut, which the bound read from the pages, 250 + 8 (the last
        # sync) + 2 742 (the one "under way") + 50 = 3 050 ms, let pass.
        ev, rows, cut_at, killed = load(0.25, 0.008, 13.0, stop=10.0)
        last = max(e["at"] for e in ev if e["ev"] == "durable")
        # The cut 3.0 s after the last sync took its writes.
        ev, rows, cut_at, killed = load(0.25, 0.008, last - 0.008 - T0 + 3.0, stop=10.0)
        c = Cut(self, ev, cut_at, killed)
        bad = c.window(rows)
        lost = sorted(c.check.lost)
        self.assertAlmostEqual(cut_at - lost[0][0], 3.0, delta=0.005)
        self.assertTrue(has(bad, f"past the window's {LOSS_MS} ms"), bad)
        self.assertTrue(has(bad, "a late sync") and has(bad, "from the last page to the cut"), bad)

    def test_a_syncer_every_second_fails(self):
        # The review's second case: a second's sleep and 8 ms of syncing,
        # the writes gone from 907 ms before the cut, which the bound read
        # from the pages, 1 707 ms, let pass. Every rule names it: its pages
        # 558 ms past the ceiling, the median, and the loss past the bound.
        ev, rows, cut_at, killed = load(1.0, 0.008, 10.0)
        last = max(e["at"] for e in ev if e["ev"] == "durable")
        # The cut 907 ms after the last sync took its writes.
        ev, rows, cut_at, killed = load(1.0, 0.008, last - 0.008 - T0 + 0.907)
        c = Cut(self, ev, cut_at, killed)
        bad = c.window(rows)
        lost = sorted(c.check.lost)
        self.assertAlmostEqual(cut_at - lost[0][0], 0.907, delta=0.005)
        self.assertTrue(has(bad, f"answered 907 ms before the cut is gone: past the window's {LOSS_MS} ms"), bad)
        self.assertTrue(has(bad, "a late sync: 10 gap(s) past the ceiling of 450 ms, the longest 1008 ms"), bad)
        self.assertTrue(has(bad, "a slowed syncer: its pages came every 1008 ms at the median"), bad)

    def test_a_syncer_every_400_ms_fails(self):
        # Slowed under the ceiling, its pages 408 ms apart, and its losses
        # -- 416 ms at most -- under the bound: the median of its pages
        # fails it at any cut.
        ev, rows, cut_at, killed = load(0.4, 0.008, 9.0)
        c = Cut(self, ev, cut_at, killed)
        bad = c.window(rows)
        self.assertFalse(has(bad, "past the window") or has(bad, "a late sync"), bad)
        self.assertTrue(has(bad, "a slowed syncer: its pages came every 408 ms at the median"), bad)

    def test_a_syncer_every_half_second_fails(self):
        # Pages 508 ms apart: past the ceiling at every gap, and the median.
        ev, rows, cut_at, killed = load(0.5, 0.008, 9.0)
        c = Cut(self, ev, cut_at, killed)
        bad = c.window(rows)
        self.assertFalse(has(bad, "past the window"), bad)
        self.assertTrue(has(bad, "a late sync: 17 gap(s) past the ceiling of 450 ms, the longest 508 ms"), bad)
        self.assertTrue(has(bad, "a slowed syncer: its pages came every 508 ms at the median"), bad)

    def test_a_tick_that_passed_a_tenant_over_fails_the_ceiling(self):
        # What the ceiling is set below: a node's tick that passed over a
        # tenant with writes waiting, as 43 ticks of hunt-sync-disk's eight
        # runs did in memory before #772 (486 to 542 ms) -- its pages two
        # intervals and a sync apart, 508 ms here, its losses within the
        # bound.
        ev, rows, cut_at, killed = load(0.25, 0.008, 8.0, stall=passed_over(4.0))
        c = Cut(self, ev, cut_at, killed)
        bad = c.window(rows)
        self.assertEqual(bad, ["a late sync: 1 gap(s) past the ceiling of 450 ms, the longest 508 ms between pages 16 and 17"], c.out.getvalue())

    def test_the_fixed_servers_slowest_in_memory_passes(self):
        # hunt-node-tick's four runs on #772's server, the images in memory:
        # a tenant's pages 314 ms apart at most and a write handed over
        # 344 ms after its answer at the longest -- a sync of 30 ms, the
        # sleep, then one of 64 ms, a write answered just after the first
        # took its writes waiting through all three.
        ev, rows, cut_at, killed = load(0.25, 0.008, 8.0, slow={4.0: 0.03, 4.1: 0.064})
        c = Cut(self, ev, cut_at, killed)
        self.assertEqual(c.window(rows), [], c.out.getvalue())
        pages = [p["at"] for p in c.check.pages]
        self.assertAlmostEqual(max(y - x for x, y in zip(pages, pages[1:])), 0.314, delta=0.001)
        self.assertAlmostEqual(max(c.check.handover()[0]), 0.344, delta=0.005)

    def test_a_few_slow_syncs_pass(self):
        # The runner's disk, as run 43462058075 met it: syncs of 105 and
        # 177 ms back to back, then on time again; the cut just before the
        # second's page, so that its first loss was answered as long before
        # it as a write then took to be handed over, 532 ms.
        slow = {3.0: 0.105, 3.3: 0.177}
        ev, *_ = load(0.25, 0.008, 6.0, slow=slow)
        pages = [e["at"] for e in ev if e["ev"] == "durable"]
        slowest = next(y for x, y in zip(pages, pages[1:]) if y - x > 0.4)
        ev, rows, cut_at, killed = load(0.25, 0.008, slowest - T0 - 0.001, slow=slow)
        c = Cut(self, ev, cut_at, killed)
        self.assertEqual(c.window(rows), [], c.out.getvalue())
        lost = sorted(c.check.lost)
        self.assertAlmostEqual(cut_at - lost[0][0], 0.531, delta=0.005)

    def run_47650231608_cut_5(self, own=client.SYNC_OWN):
        """Run 47650231608's fifth cut, on the runner's disk: a sync of
        210 ms, the sleep, and the next 395 ms into its own when the cut
        came -- its first loss answered 853 ms before the cut."""
        slow = {12.0: 0.21, 12.3: 0.6}
        ev, *_ = load(0.25, 0.008, 14.0, slow=slow)
        pages = [e["at"] for e in ev if e["ev"] == "durable"]
        first = next(y for x, y in zip(pages, pages[1:]) if y - x > 0.4)
        ev, rows, cut_at, killed = load(0.25, 0.008, first - T0 + 0.25 + 0.395, slow=slow)
        c = Cut(self, ev, cut_at, killed, own=own)
        bad = c.window(rows)
        lost = sorted(c.check.lost)
        self.assertAlmostEqual(cut_at - lost[0][0], 0.855, delta=0.005)
        return c, bad

    def test_run_47650231608s_fifth_cut_on_the_runners_disk_fails_the_memory_bounds(self):
        # Its syncs of 210 and 395 ms or more are the runner's disk's, which
        # the two `--sync 250` guests no longer run on: in memory no sync
        # passed 94 ms of its own. Held to a sync's own time there, its page
        # 460 ms after the one before and its write gone 853 ms before the
        # cut are each a failure.
        c, bad = self.run_47650231608_cut_5()
        self.assertTrue(has(bad, "a late sync: 2 gap(s) past the ceiling of 450 ms, the longest 645 ms from the last page to the cut"), bad)
        self.assertTrue(has(bad, f"answered 853 ms before the cut is gone: past the window's {LOSS_MS} ms"), bad)
        self.assertIn(f"the bound 250 + 2 x 200 (two syncs' own time) = {LOSS_MS} ms", c.out.getvalue())

    def test_a_rig_on_the_runners_disk_is_held_to_its_own(self):
        # The same cut where the rig gives the runner's disk's own time,
        # 750 ms (vm.sh's SYNC_OWN_MS, without which it runs no `--sync
        # <ms>` guest on a disk not in memory): within its ceiling of a
        # second and its loss bound of 1 750 ms.
        c, bad = self.run_47650231608_cut_5(own=0.75)
        self.assertEqual(bad, [], c.out.getvalue())
        self.assertIn("the bound 250 + 2 x 750 (two syncs' own time) = 1750 ms", c.out.getvalue())
        self.assertIn("against a ceiling of 250 + 750 (a sleep and a sync) = 1000 ms", c.out.getvalue())

    def check_args(self, *argv):
        """The arguments `main` hands the check for `check` and `argv`."""
        argv = ["client.py", "check", "--token-file", "t", "--state", "s", *argv]
        with mock.patch.object(sys, "argv", argv), mock.patch.object(client, "Check") as check:
            client.main()
        return check.call_args.args[0]

    def test_a_rig_that_gives_no_own_time_is_held_to_200_ms(self):
        # vm.sh gives none where the images are in memory, so `main`'s
        # default is the bound there: held as the number it is, not read
        # from SYNC_OWN. A time given is taken, and none past 0 refused.
        self.assertEqual(self.check_args("--sync-ms", "250").sync_own_ms, 200)
        self.assertEqual(self.check_args("--sync-ms", "250", "--sync-own-ms", "750").sync_own_ms, 750)
        for bad in ("0", "-200"):
            with self.assertRaises(SystemExit) as e, contextlib.redirect_stderr(io.StringIO()):
                self.check_args("--sync-ms", "250", "--sync-own-ms", bad)
            self.assertEqual(e.exception.code, 2)

    def two_slow_syncs(self, first, second, into, own=client.SYNC_OWN):
        """A sync of `first` s, the sleep, and the cut `into` s into the next,
        of `second`: a write answered just after the first took its writes
        is gone `first`, the sleep and `into` before the cut."""
        slow = {6.0: first, 6.3: second}
        ev, *_ = load(0.25, 0.008, 9.0, slow=slow)
        pages = [e["at"] for e in ev if e["ev"] == "durable"]
        page = next(y for x, y in zip(pages, pages[1:]) if y - x > 0.25 + first - 0.005)
        ev, rows, cut_at, killed = load(0.25, 0.008, page - T0 + 0.25 + into, slow=slow)
        c = Cut(self, ev, cut_at, killed, own=own)
        bad = c.window(rows)
        lost = sorted(c.check.lost)
        self.assertAlmostEqual(cut_at - lost[0][0], first + 0.25 + into, delta=0.005)
        return c, bad

    def test_two_syncs_of_190_ms_the_cut_in_the_second_passes(self):
        # As slow as a sync's own time in memory allows twice: pages 440 ms
        # apart, under the ceiling, and a write answered just after the
        # first took its writes gone 620 ms before the cut, under the bound.
        c, bad = self.two_slow_syncs(0.19, 0.4, 0.18)
        self.assertEqual(bad, [], c.out.getvalue())

    def test_two_syncs_of_700_ms_pass_on_the_runners_disk_alone(self):
        # As slow as the runner's disk's own time allows twice: pages 950 ms
        # apart and a write gone 1.6 s before the cut pass a rig giving
        # 750 ms, and fail one in memory at both bounds.
        c, bad = self.two_slow_syncs(0.7, 0.9, 0.65, own=0.75)
        self.assertEqual(bad, [], c.out.getvalue())
        c, bad = self.two_slow_syncs(0.7, 0.9, 0.65)
        self.assertTrue(has(bad, "past the ceiling of 450 ms") and has(bad, f"past the window's {LOSS_MS} ms"), bad)

    def test_a_write_no_sync_took_fails_the_window_alone(self):
        # What the loss bound holds beside the ceiling: an acknowledged
        # write answered 2 s before the cut that no sync took, the pages
        # coming on time with the writes around it, gone with the cut.
        ev, rows, cut_at, killed = load(0.25, 0.008, 9.0)
        skipped = next(e for e in ev if e["ev"] == "ack" and e["t"] > cut_at - 2.0)
        top = max(e["seq"] for e in ev if e["ev"] == "ack")
        skipped["seq"] = top + 1
        i = CUT * client.BASE + skipped["q"]
        for e in ev:
            if e["ev"] == "durable":
                e["w"] = [w for w in e["w"] if w[2] != i]
        c = Cut(self, ev, cut_at, killed)
        bad = c.window([r for r in rows if r["id"] != i])
        self.assertTrue(has(bad, "an acknowledged write answered 2000 ms before the cut is gone"), bad)
        self.assertTrue(has(bad, f"past the window's {LOSS_MS} ms"), bad)
        self.assertFalse(has(bad, "a late sync") or has(bad, "a slowed syncer"), bad)

    def test_a_syncer_stuck_in_the_middle_fails(self):
        # A sync 1.5 s late 4 s in, then on time again: no write lost past
        # the bound at the cut, and the stall named all the same.
        ev, rows, cut_at, killed = load(0.25, 0.008, 9.0, stall=(4.0, 5.5))
        c = Cut(self, ev, cut_at, killed)
        bad = c.window(rows)
        self.assertFalse(has(bad, "past the window"), bad)
        self.assertTrue(has(bad, "a late sync: 1 gap(s)") and has(bad, "between pages"), bad)

    def test_an_idle_second_after_an_early_page_passes(self):
        # Run 47567460066's first cut, tenant `d`: the reader's first page
        # 25 ms in, holding none of the load's writes, the writers' first
        # write answered a second after it, and the next page 243 ms after
        # that -- pages 1.37 s apart, and no acknowledged write waited
        # through more than a sync of it. A server with nothing to sync
        # hands no page over.
        ev, rows, cut_at, killed = load(0.25, 0.008, 9.0, begin=1.15)
        c = Cut(self, early(ev), cut_at, killed)
        pages = [p["at"] for p in c.check.pages]
        self.assertGreater(pages[1] - pages[0], client.ceiling(0.25))
        self.assertEqual(c.window(rows), [], c.out.getvalue())
        self.assertIn("IDLE 1 gap(s) past the ceiling that no acknowledged write waited through whole", c.out.getvalue())
        self.assertIn("1372 ms between pages 1 and 2, of which one waited 243 ms", c.out.getvalue())

    def test_writers_idle_mid_load_pass(self):
        # No write sent for 1.5 s mid-load, the syncer on time: no page
        # while there is nothing to sync, and no write waited for one.
        ev, rows, cut_at, killed = load(0.25, 0.008, 9.0, pause=(4.0, 5.5))
        c = Cut(self, ev, cut_at, killed)
        pages = [p["at"] for p in c.check.pages]
        self.assertGreater(max(y - x for x, y in zip(pages, pages[1:])), client.ceiling(0.25))
        self.assertEqual(c.window(rows), [], c.out.getvalue())
        self.assertIn("IDLE 1 gap(s)", c.out.getvalue())

    def test_an_idle_gap_is_no_part_of_the_median(self):
        # Run 47567460066's tenant `d` as a cut 3 s into its load would have
        # found it: the early page, the idle second, and five pages, two of
        # them after syncs of 142 and 134 ms. With the idle gap the median
        # of the six gaps is a slow sync's, 384 ms; without it, 258.
        ev, rows, cut_at, killed = load(0.25, 0.008, 3.0, begin=1.15, slow={1.6: 0.142, 2.1: 0.134})
        c = Cut(self, early(ev), cut_at, killed)
        gaps = sorted(y["at"] - x["at"] for x, y in zip(c.check.pages, c.check.pages[1:]))
        self.assertEqual([round(g * 1000) for g in gaps], [258, 258, 258, 384, 392, 1372])
        self.assertEqual(c.window(rows), [], c.out.getvalue())
        self.assertIn("the median 258 ms, against 350", c.out.getvalue())

    def test_answers_without_their_change_hold_nothing(self):
        # A syncer stuck for a second and a half mid-load, and no answer
        # carrying its change: the late-sync rule places no write at a
        # page, so the cut held nothing to it, and fails as the rig's.
        ev, rows, cut_at, killed = load(0.25, 0.008, 9.0, stall=(4.0, 5.5))
        for e in ev:
            if e["ev"] == "ack":
                e["seq"] = None
        c = Cut(self, ev, cut_at, killed)
        bad = c.window(rows)
        self.assertTrue(has(bad, "no acknowledged write was answered with its change"), bad)
        self.assertIn("RIG no acknowledged write was answered with its change", c.out.getvalue())

    def test_a_syncer_stuck_at_the_start_fails(self):
        # The first sync 1.5 s after the first write's answer.
        ev, rows, cut_at, killed = load(0.25, 0.008, 9.0, stall=(0.0, 1.5))
        c = Cut(self, ev, cut_at, killed)
        bad = c.window(rows)
        self.assertTrue(has(bad, "a late sync: 1 gap(s)") and has(bad, "1503 ms from the first acknowledged write to the first page"), bad)

    def test_a_syncer_stuck_after_an_early_page_fails(self):
        # Run 47567460066's shape, the syncer stuck as the writes began: the
        # first write answered 1.15 s in waited 1.65 s for its page, and the
        # idle second before it excuses none of that.
        ev, rows, cut_at, killed = load(0.25, 0.008, 9.0, begin=1.15, stall=(1.0, 2.8))
        c = Cut(self, early(ev), cut_at, killed)
        bad = c.window(rows)
        self.assertTrue(
            has(bad, "a late sync: 1 gap(s)")
            and has(bad, "1654 ms between pages 1 and 2, from the first acknowledged write after page 1"),
            bad,
        )
        # A gap a write waited through past the ceiling is late, not idle.
        self.assertNotIn("IDLE", c.out.getvalue())

    def test_a_late_first_page_holding_no_write_fails(self):
        # The reader's first page 1.61 s into the load, holding none of its
        # writes, and the writes answered from 10 ms in handed over by the
        # next, 260 ms later: they waited through the first stretch too,
        # 1.6 s, though no write of theirs is that page's.
        ev, rows, cut_at, killed = load(0.25, 0.008, 6.0, begin=0.006, stall=(0.0, 1.862))
        c = Cut(self, early(ev, at=1.61), cut_at, killed)
        bad = c.window(rows)
        self.assertTrue(
            has(bad, "a late sync: 1 gap(s)") and has(bad, "1599 ms from the first acknowledged write to the first page"), bad
        )

    def test_two_slow_syncs_back_to_back_on_the_node_fail(self):
        # Run 45788961922's fourth cut, tenant `a`: a sync of half a second,
        # then one of 950 ms -- pages 1.2 s apart, and a write answered just
        # after the first took its writes handed over 1.7 s after its answer.
        # Every write waited from the page before, so the whole gap counts.
        ev, rows, cut_at, killed = load(0.25, 0.008, 22.0, slow={15.0: 0.5, 15.7: 0.95})
        c = Cut(self, ev, cut_at, killed)
        bad = c.window(rows)
        self.assertAlmostEqual(max(c.check.handover()[0]), 1.7, delta=0.005)
        self.assertFalse(has(bad, "past the window"), bad)
        self.assertTrue(has(bad, "a late sync: 2 gap(s) past the ceiling of 450 ms, the longest 1200 ms between pages"), bad)

    def test_a_write_answered_during_a_sync_then_a_stall_fails(self):
        # Writes answered while a 200 ms sync was under way, after it took
        # its writes and before its page; then none for 1.6 s, and the next
        # sync 1.3 s late. Those writes waited for a page through the whole
        # gap, from before the page that began it: no write answered after
        # that page shortens it.
        ev, *_ = load(0.25, 0.008, 6.0, slow={3.0: 0.2})
        page = next(e["at"] for e in ev if e["ev"] == "durable" and e["at"] > T0 + 3.0)
        take = page - 0.2 - T0
        ev, rows, cut_at, killed = load(
            0.25, 0.008, 8.0, slow={3.0: 0.2}, pause=(take + 0.1, take + 1.7), stall=(take + 0.3, take + 1.75)
        )
        c = Cut(self, ev, cut_at, killed)
        bad = c.window(rows)
        self.assertGreater(max(c.check.handover()[0]), 1.7)
        self.assertTrue(has(bad, "a late sync: 1 gap(s)") and has(bad, "1558 ms between pages"), bad)

    def test_a_write_a_page_held_gone_fails(self):
        ev, rows, cut_at, killed = load(0.25, 0.008, 6.0)
        c = Cut(self, ev, cut_at, killed)
        bad = c.window(rows[:-1])
        self.assertTrue(has(bad, "handed over by /_changes as on disk and is gone"), bad)


class Reader(unittest.TestCase):
    """The reader's stall, the host's and not the server's: a turn past
    `READER_TURN` whose next page held no write sent after the request is
    taken off the wait it lies in, and said; a page holding one was synced
    after the reader asked, and its stretch is the server's whole, the turn
    before it costing nothing however soon the page came."""

    def cut(self, turn=0.002, stalls=(), stall=None, way=0.006):
        ev, rows, cut_at, killed = load(0.25, 0.008, 8.0, stall=stall)
        c = Cut(self, reader(ev, cut_at, turn=turn, stalls=stalls, way=way), cut_at, killed)
        return c, c.window(rows), c.out.getvalue()

    def test_a_stalled_readers_long_gap_passes_and_is_said(self):
        # Run 47713217506's fifth cut: the node's four readers stalled 391
        # to 400 ms at one instant, their pages 401 to 406 ms apart, 6 to
        # 11 ms after they asked -- a sync done in the turn waiting on disk.
        # Read less the turn past 100 ms, the stretch is 106 ms; 50 ms more
        # of stall, and one of 1.5 s whose page holds five syncs' writes,
        # read the same, where main's check failed them (456 and 1 506 ms).
        for stall, gap in ((0.4, 406), (0.45, 456), (1.5, 1506)):
            c, bad, out = self.cut(stalls=[(3.9, stall)])
            self.assertEqual(bad, [], out)
            self.assertIn(
                f"the reader's turn {stall * 1000:.0f} ms at most, 1 past 100 ms, 1 of them the reader's stall "
                "(none of the next page's writes sent after it asked)",
                out,
            )
            self.assertIn(
                f"the reader's stall taken off 1 wait(s), at most {stall * 1000 - 100:.0f} ms of the {gap} "
                "between pages 16 and 17 (its turn past 100 ms; the page came 6 ms after the request, its newest "
                "write sent ",
                out,
            )
            self.assertIn("the longest gap 258 ms, between pages", out)
        self.assertEqual(round(len(c.check.pages[16]["w"]) / len(c.check.pages[15]["w"])), 5)

    def test_a_tick_passed_over_beside_the_turns_main_met_fails(self):
        # Main's first run's turns were 81 to 104 ms at most in its first
        # and third cuts, the server holding each request for its sync: a
        # tick that passed the tenant over reads 508 ms as before, nothing
        # taken off. Taking a turn off whole would read 418.
        c, bad, out = self.cut(turn=0.09, stall=passed_over(4.0))
        self.assertEqual(bad, ["a late sync: 1 gap(s) past the ceiling of 450 ms, the longest 508 ms between pages 16 and 17"], out)
        self.assertIn("the reader's turn 90 ms at most, none past 100 ms;", out)
        self.assertIn("; no stall of the reader's taken off;", out)

    def test_a_tick_passed_over_while_the_reader_stalled_fails(self):
        # Both at once: the reader stalled 300 or 410 ms after page 16, and
        # the server, the tick having passed the tenant over, held its
        # request 208 or 98 ms more -- the page holds writes sent after the
        # reader asked, so it was not on disk then, and the 508 ms are the
        # server's however soon it came. Taking the turn past 100 ms off
        # whatever the server did would read 308 and pass; taking it off
        # where the page came within 100 ms of the request, as this check
        # first did, would read 198 at 410 ms and pass.
        for stall in (0.3, 0.41):
            c, bad, out = self.cut(stalls=[(3.9, stall)], stall=passed_over(4.0))
            self.assertEqual(bad, ["a late sync: 1 gap(s) past the ceiling of 450 ms, the longest 508 ms between pages 16 and 17"], out)
            self.assertIn(f"the reader's turn {stall * 1000:.0f} ms at most, 1 past 100 ms, 0 of them the reader's stall", out)
            self.assertIn("; no stall of the reader's taken off;", out)
        page = c.check.pages[16]
        self.assertAlmostEqual(page["at"] - page["sent"], 0.098, places=3)
        self.assertGreater(sum(1 for q, e in c.check.acked.items() if e["seq"] in {w[0] for w in page["w"]} and c.check.sent[q]["t"] > page["sent"]), 20)

    def test_a_page_on_disk_is_the_servers_from_the_request(self):
        # How soon a page on disk came is no evidence of the stall: one
        # that came 150 ms after the reader asked reads 250 ms, its turn
        # past 100 ms taken off and the 150 the server's; one that came
        # 360 ms after reads 460 and fails, the line saying what it took
        # off. Taking the stall off only where the page came within 100 ms
        # of the request failed the first at 550 ms; taking it off to the
        # page's head would pass the second.
        c, bad, out = self.cut(stalls=[(3.9, 0.4)], way=0.15)
        self.assertEqual(bad, [], out)
        self.assertIn("at most 300 ms of the 550 between pages 16 and 17 (its turn past 100 ms; the page came 150 ms after the request", out)
        c, bad, out = self.cut(stalls=[(3.9, 0.4)], way=0.36)
        self.assertEqual(
            bad,
            ["a late sync: 1 gap(s) past the ceiling of 450 ms, the longest 460 ms between pages 16 and 17, less 300 ms of the reader's stall"],
            out,
        )

    def test_a_tick_passed_over_inside_a_longer_stall_reads_as_the_readers(self):
        # What the events cannot tell apart: the late page done inside a
        # stall of 600 ms that outlasted it, on disk when the reader asked,
        # none of its writes sent after -- as a stall over syncs on time
        # would leave it. The check reads the clock from below, and the
        # line says what it took off.
        c, bad, out = self.cut(stalls=[(3.9, 0.6)], stall=passed_over(4.0))
        self.assertEqual(bad, [], out)
        self.assertIn("at most 500 ms of the 606 between pages 16 and 17", out)

    def test_a_stall_is_read_from_the_pages_writes_and_held_to_100_ms(self):
        # A turn of 400 ms: the 300 past 100 are taken off where the page's
        # newest write was sent before the request, or it holds none, however
        # late the page came, and nothing where one was sent after it. The
        # wait's own bounds clip it.
        before = {"at": 0.0}
        self.assertAlmostEqual(client.stall(before, {"sent": 0.4, "at": 0.5}, 0.0, 0.5, 0.39), 0.3)
        self.assertAlmostEqual(client.stall(before, {"sent": 0.4, "at": 0.8}, 0.0, 0.8, 0.39), 0.3)
        self.assertAlmostEqual(client.stall(before, {"sent": 0.4, "at": 0.5}, 0.0, 0.5, None), 0.3)
        self.assertEqual(client.stall(before, {"sent": 0.4, "at": 0.41}, 0.0, 0.41, 0.401), 0.0)
        self.assertAlmostEqual(client.stall(before, {"sent": 0.4, "at": 0.5}, 0.3, 0.5, 0.39), 0.1)
        self.assertEqual(client.READER_TURN, 0.1)
        # A page's newest write by the change it landed as, a compact's
        # answer none, a write no page reached none of theirs.
        pages = [{"next": 10}, {"next": 20}, {"next": 30}]
        sent = {1: {"op": "s", "t": 1.0}, 2: {"op": "s", "t": 1.2}, 3: {"op": "b", "t": 1.5}, 4: {"op": "k", "t": 1.9}, 5: {"op": "s", "t": 2.0}}
        acked = {1: {"seq": 5}, 2: {"seq": 10}, 3: {"seq": 15}, 4: {"seq": 16}, 5: {"seq": 31}}
        self.assertEqual(client.newest(pages, sent, acked), [1.2, 1.5, None])


class Node(unittest.TestCase):
    """The NODE line, a node's tenant's: over the stretch it waited longest
    through, past the ceiling, each other tenant's longest wait for
    a page, read from the events beside its own by the rule its own are
    read by. Run 47588473610's fourth cut stalled all four tenants' syncs at
    one tick, pages 957 to 1 097 ms apart, and the check of `a` failed
    first, the others unjudged."""

    def cut(self, stall=None, others=None, name="a", stop=None):
        """`others`: each other tenant's stall, or its load's arguments."""
        ev, rows, cut_at, killed = load(0.25, 0.008, 8.0, stall=stall, stop=stop)
        kw = {t: s if isinstance(s, dict) else {"stall": s} for t, s in (others or {}).items()}
        c = Cut(self, ev, cut_at, killed, name=name, others={t: load(0.25, 0.008, 8.0, **k)[0] for t, k in kw.items()})
        return c, c.window(rows), c.out.getvalue()

    def test_a_stall_every_tenant_met_at_once_is_the_nodes(self):
        c, bad, out = self.cut(stall=(4.0, 5.2), others={"b": (4.0, 5.2), "c": (4.0, 5.2), "d": (4.0, 5.2)})
        # It judges nothing: the late sync fails the cut as before.
        self.assertTrue(has(bad, "a late sync: 1 gap(s)"), bad)
        self.assertEqual(len(bad), 1, bad)
        self.assertIn("NODE cut 1 plain /t/a: its longest wait 1230 ms between pages 16 and 17, 3.978 to 5.208 s into its load", out)
        self.assertIn("3 of 3 past 350 ms", out)
        self.assertIn("every tenant's syncs late at once", out)

    def test_a_stall_this_tenant_met_alone_is_its_own(self):
        # `b` stalls as long, but two seconds later: no gap of its over `a`'s.
        c, bad, out = self.cut(stall=(4.0, 5.2), others={"b": (6.0, 7.2), "c": None, "d": None})
        self.assertTrue(has(bad, "a late sync: 1 gap(s)"), bad)
        self.assertIn("b 258, c 258, d 258 ms, 0 of 3 past 350 ms", out)
        self.assertIn("this tenant's alone", out)

    def test_a_tenant_a_tick_passed_over_is_named(self):
        # With the ceiling under a passed-over tick's gap, the line is
        # printed for the tenant the tick passed over and names it, the
        # others' syncs on time over its wait: the node's step, as before
        # #772, not the disk's.
        c, bad, out = self.cut(stall=passed_over(4.0), others={"a": None, "c": None, "d": None}, name="b")
        self.assertEqual(bad, ["a late sync: 1 gap(s) past the ceiling of 450 ms, the longest 508 ms between pages 16 and 17"], out)
        self.assertIn("NODE cut 1 plain /t/b: its longest wait 508 ms between pages 16 and 17", out)
        self.assertIn("a 258, c 258, d 258 ms, 0 of 3 past 350 ms (the interval and a median sync's own time): this tenant's alone", out)

    def test_another_tenants_stalled_reader_is_not_late_with_it(self):
        # A tick passed `a` over while `b`'s reader stalled 400 ms, its page
        # on disk when it asked, as run 47713217506's four did at once: `b`'s
        # waits are read as `a`'s are, less the stall, 110 ms at most over
        # `a`'s, no late sync of `b`'s. Read whole, 406 ms would name it.
        ev, rows, cut_at, killed = load(0.25, 0.008, 8.0, stall=passed_over(4.0))
        b = reader(load(0.25, 0.008, 8.0)[0], cut_at, stalls=[(3.9, 0.4)])
        c = Cut(self, ev, cut_at, killed, name="a", others={"b": b, "c": load(0.25, 0.008, 8.0)[0]})
        bad = c.window(rows)
        out = c.out.getvalue()
        self.assertEqual(bad, ["a late sync: 1 gap(s) past the ceiling of 450 ms, the longest 508 ms between pages 16 and 17"], out)
        self.assertIn("b 110, c 258 ms, 0 of 2 past 350 ms (the interval and a median sync's own time): this tenant's alone", out)

    def test_another_tenant_stalled_over_it_is_named(self):
        c, bad, out = self.cut(stall=(4.0, 5.2), others={"b": (6.0, 7.2), "c": (4.0, 5.2), "d": None})
        self.assertIn("1 of 3 past 350 ms", out)
        self.assertIn(": c late with it", out)

    def test_another_tenant_with_no_write_waiting_is_not_late(self):
        # `b` wrote nothing over `a`'s stall and `c` began again inside it,
        # their syncers on time: the gaps between their pages, 1.5 and 1.0 s,
        # are idle, as a tenant's own are (`ceiling`), and only `d`'s
        # stalled sync is late with `a`'s.
        c, bad, out = self.cut(stall=(4.0, 5.2), others={"b": {"pause": (3.75, 5.5)}, "c": {"pause": (3.75, 4.9)}, "d": (4.0, 5.2)})
        self.assertTrue(has(bad, "a late sync: 1 gap(s)"), bad)
        self.assertEqual(len(bad), 1, bad)
        self.assertIn("b 0, c 258, d 1230 ms, 1 of 3 past 350 ms", out)
        self.assertIn(": d late with it", out)

    def test_a_wait_past_the_interval_and_a_median_sync_is_late(self):
        # One sync of `b`'s 150 ms slower than its own: within the loss
        # bound and the ceiling, and a sync late over the same instant.
        c, bad, out = self.cut(stall=(4.0, 5.2), others={"b": {"slow": {4.5: 0.158}}, "c": None, "d": None})
        self.assertIn("b 408, c 258, d 258 ms, 1 of 3 past 350 ms", out)
        self.assertIn(": b late with it", out)

    def test_a_wait_to_the_cut_is_read_too(self):
        # `a`'s syncer and `b`'s and `c`'s stopped 1.5 s before the cut.
        c, bad, out = self.cut(stop=6.5, others={"b": {"stop": 6.5}, "c": {"stop": 6.5}, "d": None})
        self.assertIn("its longest wait 1700 ms from the last page to the cut", out)
        self.assertIn("b 1700, c 1700, d 258 ms, 2 of 3 past 350 ms", out)
        self.assertIn(": b and c late with it", out)

    def test_another_tenants_torn_events_end_no_check(self):
        # `c`'s load was killed in the middle of a line. The line says what
        # it could not read, and the check goes on to its verdict's lines.
        ev, rows, cut_at, killed = load(0.25, 0.008, 8.0, stall=(4.0, 5.2))
        c = Cut(self, ev, cut_at, killed, name="a", others={"c": load(0.25, 0.008, 8.0)[0]})
        with open(os.path.join(c.check.args.state, f"events-{CUT}-c.jsonl"), "a") as f:
            f.write('{"ev": "durable", "sent": 17')
        bad = c.window(rows)
        out = c.out.getvalue()
        self.assertTrue(has(bad, "a late sync: 1 gap(s)"), bad)
        self.assertEqual(len(bad), 1, bad)
        self.assertIn("NODE cut 1 plain /t/a: the other tenants' events not read (JSONDecodeError", out)
        self.assertIn("WINDOW cut 1 plain /t/a", out)

    def test_no_node_line_within_the_bound_nor_for_a_file(self):
        # Its syncs on time, whatever the others met; a file's check reads
        # no other events, a stall of its own or not.
        c, bad, out = self.cut(others={"b": (4.0, 5.2), "c": (4.0, 5.2), "d": None})
        self.assertEqual(bad, [], out)
        self.assertNotIn("NODE", out)
        c, bad, out = self.cut(stall=(4.0, 5.2), name="")
        self.assertTrue(has(bad, "a late sync: 1 gap(s)"), bad)
        self.assertNotIn("NODE", out)


class MidWrite(unittest.TestCase):
    def test_a_cut_with_a_write_in_flight_passes(self):
        ev, _, cut_at, killed = load(0.25, 0.008, 3.0)
        c = Cut(self, ev, cut_at, killed)
        self.assertEqual(c(c.check.describe_load), [])
        self.assertIn("INFLIGHT single puts", c.out.getvalue())

    def test_a_cut_between_writes_fails(self):
        # Every write answered before the kill: the cut landed between
        # them, and held nothing to a write cut short.
        ev, _, cut_at, killed = load(0.25, 0.008, 3.0)
        ev = [e for e in ev if not (e["ev"] == "send" and e["t"] > cut_at)]
        c = Cut(self, ev, cut_at, killed, sync_ms=0)
        bad = c(c.check.describe_load)
        self.assertTrue(has(bad, "landed between writes"), bad)
        self.assertIn("RIG cut 1 landed between writes", c.out.getvalue())

    def test_between_writes_under_sync_always_fails_whatever_was_unsynced(self):
        # Writes answered after the last page, yet `--sync always` has no
        # window: the rule stays as strict as it was.
        ev, _, cut_at, killed = load(0.25, 0.008, 3.0)
        ev = [e for e in ev if not (e["ev"] == "send" and e["t"] > cut_at)]
        c = Cut(self, ev, cut_at, killed, sync_ms=0)
        self.assertGreater(c.check.unsynced(), 0)
        self.assertTrue(has(c(c.check.describe_load), "landed between writes"))

    def test_between_writes_under_sync_ms_with_unsynced_writes_passes(self):
        # The cut held the server to the acknowledged writes no page had
        # covered, which `window` checks.
        ev, _, cut_at, killed = load(0.25, 0.008, 3.0)
        ev = [e for e in ev if not (e["ev"] == "send" and e["t"] > cut_at)]
        c = Cut(self, ev, cut_at, killed)
        self.assertGreater(c.check.unsynced(), 0)
        self.assertEqual(c(c.check.describe_load), [])
        self.assertIn("held to the window all the same", c.out.getvalue())

    def test_between_writes_under_sync_ms_with_none_unsynced_fails(self):
        # Every acknowledged write covered by a page: nothing was held.
        ev, _, cut_at, killed = load(0.25, 0.008, 3.0)
        ev = [e for e in ev if not (e["ev"] == "send" and e["t"] > cut_at)]
        last = max(e["next"] for e in ev if e["ev"] == "durable")
        dropped = {e["q"] for e in ev if e["ev"] == "ack" and e["seq"] > last}
        ev = [e for e in ev if not (e["ev"] == "ack" and e["q"] in dropped)]
        ev = [e for e in ev if not (e["ev"] == "send" and e["q"] in dropped)]
        c = Cut(self, ev, cut_at, killed)
        self.assertEqual(c.check.unsynced(), 0)
        bad = c(c.check.describe_load)
        self.assertTrue(has(bad, "landed between writes"), bad)
        self.assertIn("nor an acknowledged write left for a sync to cover", c.out.getvalue())

    def test_a_write_tried_after_the_kill_is_not_in_flight(self):
        ev, _, cut_at, killed = load(0.25, 0.008, 3.0)
        for e in ev:
            if e["ev"] == "send" and e["t"] > cut_at:
                e["t"] = round(killed + 0.3, 4)
        c = Cut(self, ev, cut_at, killed, sync_ms=0)
        bad = c(c.check.describe_load)
        self.assertTrue(has(bad, "landed between writes"), bad)
        self.assertIn("AFTER single puts", c.out.getvalue())


def always(gone_from, gone_to=None, compacts=((2.0, 2.4), (2.85, None))):
    """A cut under `--sync always` 3 s into a lane of single puts, one
    answered every 10 ms, and `compacts` sent and answered (None: in flight
    at the cut) at their seconds into the load: the events, and the rows the
    cut kept -- every acknowledged write but those answered from `gone_from`
    s to `gone_to` (to the cut if None)."""
    cut_at = T0 + 3.0
    killed = cut_at + 0.002
    ev = [{"ev": "start", "cut": CUT, "t": T0}]
    rows = []
    for n in range(1, 300):
        i = CUT * client.BASE + n
        t = n / 100 + 0.0003
        ev.append({"ev": "send", "op": "s", "q": n, "id": i, "t": round(T0 + t - 0.0003, 4)})
        ev.append({"ev": "ack", "op": "s", "q": n, "status": 200, "seq": None, "t": round(T0 + t, 4)})
        if not (gone_from <= t and (gone_to is None or t < gone_to)):
            rows.append({"id": i, "w": "s", "c": CUT, "p": client.text("s", i, n=client.SINGLE_LEN)})
    n = 300
    ev.append({"ev": "send", "op": "s", "q": n, "id": CUT * client.BASE + n, "t": round(cut_at + 0.001, 4)})
    for k, (sent, done) in enumerate(compacts, 10_001):
        ev.append({"ev": "send", "op": "k", "q": k, "n": k - 10_000, "t": T0 + sent})
        if done is not None:
            ev.append({"ev": "ack", "op": "k", "q": k, "status": 200, "seq": None, "t": T0 + done})
    return ev, rows, cut_at, killed


class Always(unittest.TestCase):
    """Under `--sync always` every acknowledged write gone is a finding, and
    the check says when the gone ones were answered against what the cut
    kept and the compacts about them: the line run 45255618401's fourth cut
    lacked to tell its two readings apart."""

    def check(self, ev, rows, cut_at, killed):
        c = Cut(self, ev, cut_at, killed, sync_ms=0)
        c.check.s = Rows(rows)
        bad = c(c.check.describe_load, c.check.docs, c.check.answered)
        return bad, c.out.getvalue()

    def test_writes_answered_after_a_compact_answered_gone(self):
        # The first reading's shape: everything answered after the last
        # compact's answer gone, everything before it there.
        bad, out = self.check(*always(2.4))
        self.assertEqual(sum("was acknowledged and is gone" in b for b in bad), 60, bad)
        self.assertIn("LOAD the last compact answered before the cut, q=10001: sent 1.000 s and answered 0.600 s before it, 60 writes acknowledged after its answer", out)
        self.assertIn("LOST 60 acknowledged writes gone, answered 600 to 10 ms before the cut", out)
        self.assertIn("LOST no acknowledged write answered after the oldest gone one is there; the last there was answered 610 ms before the cut: docs 10000239", out)
        self.assertIn("LOST compact q=10001 sent 1000 ms before the cut, answered 600 ms before it: 0 gone writes answered while it ran, 60 after its answer", out)
        self.assertIn("LOST compact q=10002 sent 150 ms before the cut, never answered: 15 gone writes answered while it ran, 0 after its answer", out)

    def test_writes_answered_while_a_compact_ran_gone_and_later_ones_kept(self):
        # Gone while the compact in flight ran, and kept after it: not a
        # prefix, which the lines say.
        bad, out = self.check(*always(2.0, 2.4, compacts=((1.9, 2.5),)))
        self.assertEqual(sum("was acknowledged and is gone" in b for b in bad), 40, bad)
        self.assertIn("LOST 40 acknowledged writes gone, answered 1000 to 610 ms before the cut", out)
        self.assertIn("LOST 60 acknowledged writes answered after the oldest gone one are there, the last answered 10 ms before the cut", out)
        self.assertIn("LOST compact q=10001 sent 1100 ms before the cut, answered 500 ms before it: 40 gone writes answered while it ran, 0 after its answer", out)

    def test_rewrites_taken_alone_are_said(self):
        # One churn document rewritten every 10 ms, the cut keeping the
        # version answered with the compact: its 59 later rewrites are gone,
        # a finding on the version it holds, where `gone` is never reached;
        # the version it holds was answered before them.
        cut_at, base = T0 + 3.0, CUT * client.BASE
        ev = [{"ev": "start", "cut": CUT, "t": T0}]
        for n in range(1, 300):
            ev.append({"ev": "send", "op": "c", "q": n, "id": 7, "v": base + n, "t": T0 + n / 100 - 0.0003})
            ev.append({"ev": "ack", "op": "c", "q": n, "status": 200, "seq": None, "t": T0 + n / 100})
        ev.append({"ev": "send", "op": "c", "q": 300, "id": 7, "v": base + 300, "t": cut_at + 0.001})
        ev.append({"ev": "send", "op": "k", "q": 10_001, "n": 1, "t": T0 + 2.0})
        ev.append({"ev": "ack", "op": "k", "q": 10_001, "status": 200, "seq": None, "t": T0 + 2.4})
        c = Cut(self, ev, cut_at, cut_at + 0.002, sync_ms=0)
        c.check.s = Rows([], churn=[{"id": 7, "v": base + 240, "p": client.text("c", 7, base + 240, n=client.CHURN_LEN)}])
        bad = c(c.check.describe_load, c.check.docs, c.check.churn, c.check.answered)
        out = c.out.getvalue()
        self.assertEqual(bad, [f"churn 7 holds version {base + 240}, and only ['{base + 299}', '{base + 300}'] may be there"])
        self.assertIn(f"LOST 59 acknowledged writes gone, answered 590 to 10 ms before the cut: the oldest churn 7 version {base + 241} (q=241)", out)
        self.assertIn(f"LOST no acknowledged write answered after the oldest gone one is there; the last there was answered 600 ms before the cut: churn 7 version {base + 240} (q=240)", out)
        self.assertIn("LOST compact q=10001 sent 1000 ms before the cut, answered 600 ms before it: 0 gone writes answered while it ran, 59 after its answer", out)

    def spills(self, ev, held, *spills):
        """`spills` sent and answered (None: in flight) at their seconds into
        the load, after `ev`'s; the spill's 40 documents at the `held`th."""
        base = CUT * client.BASE
        for n, (sent, done) in enumerate(spills, 1):
            ev.append({"ev": "send", "op": "x", "q": 20_000 + n, "v": base + n, "t": T0 + sent})
            if done is not None:
                ev.append({"ev": "ack", "op": "x", "q": 20_000 + n, "status": 200, "seq": None, "t": T0 + done})
        v = base + held
        return [{"id": i, "v": v, "p": client.text("x", i, v, n=client.SPILL_LEN)} for i in range(1, client.SPILL_DOCS + 1)]

    def test_a_spill_taken_is_said(self):
        ev, rows, cut_at, killed = always(2.4, compacts=())
        spill = self.spills(ev, 1, (1.0, 1.5), (2.0, 2.5), (2.8, None))
        c = Cut(self, ev, cut_at, killed, sync_ms=0)
        c.check.s = Rows(rows, spill=spill)
        bad = c(c.check.describe_load, c.check.docs, c.check.spill, c.check.answered)
        out = c.out.getvalue()
        self.assertTrue(has(bad, "the spill holds version 10000001, and only ['10000002', '10000003'] may be there"), bad)
        self.assertIn("LOST 61 acknowledged writes gone, answered 600 to 10 ms before the cut", out)
        self.assertIn("LOST spill q=20002 sent 1000 ms before the cut, answered 500 ms before it: 11 gone writes answered while it ran, 50 after its answer", out)

    def test_a_spill_kept_after_writes_gone_is_said(self):
        # Not a prefix: the spill answered after the oldest gone write is
        # there.
        ev, rows, cut_at, killed = always(2.4, compacts=())
        spill = self.spills(ev, 2, (1.0, 1.5), (2.0, 2.5), (2.8, None))
        c = Cut(self, ev, cut_at, killed, sync_ms=0)
        c.check.s = Rows(rows, spill=spill)
        c(c.check.describe_load, c.check.docs, c.check.spill, c.check.answered)
        self.assertIn("LOST 1 acknowledged writes answered after the oldest gone one are there, the last answered 500 ms "
                      "before the cut: spill version 10000002 (q=20002)", c.out.getvalue())

    def test_a_cut_that_kept_every_acknowledged_write_says_nothing_lost(self):
        bad, out = self.check(*always(9.0))
        self.assertEqual(bad, [])
        self.assertNotIn("LOST", out)

    def test_answered_is_asked_under_sync_always_only(self):
        # `run` calls it where a write was gone and no window applies.
        ev, rows, cut_at, killed = always(2.4)
        c = Cut(self, ev, cut_at, killed, sync_ms=0)
        c.check.s = Rows(rows)
        c.check.probe = lambda: None
        with contextlib.redirect_stdout(c.out), self.assertRaises(SystemExit):
            c.check.run()
        self.assertIn("LOST 60 acknowledged writes gone", c.out.getvalue())


class Standby(unittest.TestCase):
    def cut(self):
        ev, _, cut_at, killed = load(0.25, 0.008, 5.0, every=0.01)
        return Cut(self, ev, cut_at, killed, sync_ms=0)

    def test_a_standby_at_the_tip_counts_what_a_promotion_would_lose(self):
        c = self.cut()
        tip = max(e["seq"] for e in c.check.acked.values())
        bad = c(lambda: c.check.standby_near(tip - 3, tip + 1))
        self.assertEqual(bad, [])
        out = c.out.getvalue()
        self.assertIn("3 behind the last acknowledged", out)
        self.assertIn("4 behind the node as it came back", out)
        self.assertIn("3 acknowledged writes above it", out)

    def test_a_standby_holding_every_acknowledged_write_would_lose_none(self):
        c = self.cut()
        tip = max(e["seq"] for e in c.check.acked.values())
        self.assertEqual(c(lambda: c.check.standby_near(tip, tip)), [])
        self.assertIn("a promotion at the cut would have lost none", c.out.getvalue())

    def test_writes_answered_with_no_change_hold_the_standby_to_nothing(self):
        c = self.cut()
        for e in c.check.acked.values():
            e.pop("seq")
        bad = c(lambda: c.check.standby_near(0, 0))
        self.assertTrue(has(bad, "with its change"), bad)

    def test_a_standby_far_behind_fails(self):
        # It lacks every write answered in the last 2 s: what it would
        # have been held to of the node's, it never had.
        c = self.cut()
        held = max(e["seq"] for e in c.check.acked.values() if e["t"] < c.check.cut_at - 2.0)
        bad = c(lambda: c.check.standby_near(held, held + 200))
        self.assertTrue(has(bad, "the standby lacked a write the node acknowledged"), bad)
        self.assertIn("RIG the standby lacked", c.out.getvalue())


class StandbySynced(unittest.TestCase):
    """A node under `--sync 250`: a write is answered before it is on disk
    and sent to the standby once a sync covered it, so the standby's lag is
    read from the pages, not the answers."""

    def cut(self):
        ev, _, cut_at, killed = load(0.25, 0.008, 5.0, every=0.01)
        return Cut(self, ev, cut_at, killed)

    def test_a_standby_at_the_last_sync_passes(self):
        # It holds every write the last page reached and none after: the
        # writes it lacks were answered up to 258 ms before the cut, and
        # none was on disk.
        c = self.cut()
        last = c.check.pages[-1]["next"]
        tip = max(e["seq"] for e in c.check.acked.values())
        self.assertGreater(tip, last)
        bad = c(lambda: c.check.standby_near(last, last))
        self.assertEqual(bad, [], c.out.getvalue())
        self.assertIn(f"{tip - last} acknowledged writes above it, 0 of them on the node's disk", c.out.getvalue())

    def test_a_standby_one_sync_behind_passes(self):
        # The last sync's writes still in the node's socket at the cut.
        c = self.cut()
        held = c.check.pages[-2]["next"]
        bad = c(lambda: c.check.standby_near(held, held))
        self.assertEqual(bad, [], c.out.getvalue())
        self.assertIn("of them on the node's disk, the oldest from", c.out.getvalue())

    def test_a_standby_lacking_writes_on_disk_for_2_s_fails(self):
        # The pages reaching the writes it lacks came from 2 s before the
        # cut: the node had them on disk, and the standby did not follow.
        c = self.cut()
        held = max(p["next"] for p in c.check.pages if p["at"] < c.check.cut_at - 2.0)
        bad = c(lambda: c.check.standby_near(held, held))
        self.assertTrue(has(bad, "the standby lacked a write the node acknowledged and had on disk"), bad)


# Run 49443455756's first cut, tenant `a`: the standby on the history the
# node's first start took, the node back on the one its open forked there.
BEFORE, AFTER = 0x85415F592EC79EFD, 0x85415F59DE0D55F3


class Paged(client.Server):
    """A server answering a collection's pages by id and its count, `lost`
    in the count alone."""

    def __init__(self, ids, lost=()):
        super().__init__("http://127.0.0.1:9", "t")
        self.ids, self.lost, self.asked = sorted(ids), lost, []

    def rows(self, q, params=()):
        self.asked.append(q)
        if q == "get docs count":
            return [{"count": len(self.ids)}]
        after = params[0] if " where id > $1 " in q else None
        limit = int(q.rsplit(" ", 1)[1])
        left = [i for i in self.ids if i not in self.lost and (after is None or i > after)]
        return [{"id": i} for i in left[:limit]]


class Every(unittest.TestCase):
    """A collection is read whole in pages, none past the answer's ceiling."""

    def read(self, n, **kw):
        s = Paged(range(1, n + 1), **kw)
        with mock.patch.object(client, "PAGE", 4):
            return [r["id"] for r in s.every("docs")], s.asked

    def test_every_row_is_read_once_whatever_the_last_page_holds(self):
        for n in (0, 1, 3, 4, 5, 8, 11):
            ids, asked = self.read(n)
            self.assertEqual(ids, list(range(1, n + 1)))
            self.assertTrue(all("limit 4" in q or q == "get docs count" for q in asked), asked)

    def test_a_row_no_page_held_ends_the_check(self):
        with self.assertRaisesRegex(SystemExit, "held 8 rows, and its `count` is 9"):
            self.read(9, lost=(6,))


class Primary(client.Server):
    """A node's tenant as it came back, through the requests the check
    sends it: `/_changes`'s head, its rows (none), and a read sent after a
    change of a history, judged as fennec-http's `after` judges it
    (`History::continues`). `lineage` is `(id, from)`, oldest first."""

    def __init__(self, lineage, now):
        super().__init__("http://127.0.0.1:9", "t", prefix="/t/a")
        self.lineage, self.now = lineage, now
        self.asked = []

    def name(self):
        return f"{len(self.lineage)}-{self.lineage[-1][0]:016x}"

    def continues(self, id, seq):
        ids = [i for i, _ in self.lineage]
        if seq > self.now or id not in ids:
            return False
        k = ids.index(id)
        return seq <= (self.lineage[k + 1][1] if k + 1 < len(ids) else self.now)

    def request(self, method, path, body=b"", headers=None, timed=False):
        h = headers or {}
        if path == "/t/a/query":
            return 200, {}, b'{"rows":[]}'
        assert (method, path) == ("GET", "/t/a/_changes?wait=0&limit=1"), (method, path)
        if "Fennec-After" not in h:
            return 200, {"fennec-seq": str(self.now), "fennec-history": self.name()}, b"[]"
        n, of = int(h["Fennec-After"]), h.get("Fennec-History")
        self.asked.append((n, of, h.get("Fennec-Wait")))
        if n <= self.now if of is None else self.continues(int(of.partition("-")[2], 16), n):
            return 200, {}, b"[]"
        return 504, {}, json.dumps({"error": f"change {n} is not in this copy's history", "seq": self.now}).encode()


class ReplicaHistory(unittest.TestCase):
    """The standby's history held to the node's across the fork every power
    cut's open makes (`Database::fork_if_unclean`): its own, or one the
    node's lineage forked from at the standby's change or after it, as the
    node says."""

    def cut(self, lineage, now):
        ev, _, cut_at, killed = load(0.25, 0.008, 5.0, every=0.01)
        c = Cut(self, ev, cut_at, killed, sync_ms=0, name="a")
        c.check.s = Primary(lineage, now)
        return c

    def test_run_49443455756s_first_cut_on_the_history_the_node_forked_from_passes(self):
        # The standby at the node's last change, which the node came back
        # at and forked there: its history the fork's parent.
        c = self.cut([], 0)
        tip = max(e["seq"] for e in c.check.acked.values())
        c.check.s = Primary([(BEFORE, 0), (AFTER, tip)], tip)
        snap = {"seq": tip, "history": f"1-{BEFORE:016x}"} | {k: {} for k in ("docs", "probe", "churn", "spill")}
        with open(client.named(c.check.args, "replica", CUT), "w") as f:
            json.dump(snap | {"idem": []}, f)
        self.assertEqual(c(c.check.replica_before), [], c.out.getvalue())
        self.assertEqual(c.check.s.asked, [(tip, f"1-{BEFORE:016x}", "0")])
        self.assertIn(f"FORK the primary came back on history 2-{AFTER:016x}, forked from the replica's 1-{BEFORE:016x}", c.out.getvalue())

    def test_a_history_further_back_in_the_lineage_passes(self):
        # Two forks since the standby's: a promotion, then the open.
        c = self.cut([(BEFORE, 0), (0x85415F5900000007, 900), (AFTER, 1000)], 1000)
        self.assertEqual(c(lambda: c.check.replica_history(800, f"1-{BEFORE:016x}", f"3-{AFTER:016x}")), [])

    def test_the_same_history_asks_nothing(self):
        c = self.cut([(BEFORE, 0)], 1000)
        self.assertEqual(c(lambda: c.check.replica_history(1000, f"1-{BEFORE:016x}", f"1-{BEFORE:016x}")), [])
        self.assertEqual(c.check.s.asked, [])

    def test_an_unrelated_history_fails(self):
        # Of another lineage: no history the node's ever forked from.
        c = self.cut([(BEFORE, 0), (AFTER, 1000)], 1000)
        bad = c(lambda: c.check.replica_history(1000, "1-0123456789abcdef", f"2-{AFTER:016x}"))
        self.assertTrue(has(bad, "the replica's history 1-0123456789abcdef at change 1000 is not one the primary's"), bad)

    def test_a_standby_past_the_fork_fails(self):
        # Change 1001 of the old history, which the node lost, where its
        # own 1001 is a write after the open: the change alone passes.
        c = self.cut([(BEFORE, 0), (AFTER, 1000)], 1001)
        bad = c(lambda: c.check.replica_history(1001, f"1-{BEFORE:016x}", f"2-{AFTER:016x}"))
        self.assertTrue(has(bad, "at change 1001 is not one the primary's"), bad)
        self.assertEqual(c.check.s.asked, [(1001, f"1-{BEFORE:016x}", "0")])

    def test_a_node_naming_no_later_fork_of_the_lineage_fails(self):
        # It holds the change, and names a history of another lineage.
        c = self.cut([(BEFORE, 0), (0x0123456789ABCDEF, 1000)], 1000)
        bad = c(lambda: c.check.replica_history(1000, f"1-{BEFORE:016x}", "2-0123456789abcdef"))
        self.assertTrue(has(bad, "is no later fork of it"), bad)


    def test_a_node_naming_the_same_term_of_the_lineage_fails(self):
        # It holds the change and names its lineage, but at the standby's
        # own term with another id: a sibling, never a later fork. The
        # term's half of the check (`>`, not `>=`) is what refuses it.
        sibling = 0x85415F5900000042
        c = self.cut([(BEFORE, 0), (sibling, 1000)], 1000)
        bad = c(lambda: c.check.replica_history(1000, f"1-{BEFORE:016x}", f"1-{sibling:016x}"))
        self.assertTrue(has(bad, "is no later fork of it"), bad)

if __name__ == "__main__":
    unittest.main(verbosity=2)
