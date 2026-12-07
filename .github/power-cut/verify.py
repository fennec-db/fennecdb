#!/usr/bin/env python3
"""A plain disk held to its write log: whether the image QEMU left at a
`kill -9` holds every write its guest flushed, which is what a cut's check
on that disk takes for granted.

    verify.py held LOG SOCKET [--base SOCKET] [--map FILE]
    verify.py bodies LOG CHECK EVENTS
    verify.py tail LOG OUT

LOG is the log blklogwrites kept of the disk's writes since its boot, read
as replay.py reads it (`scan`, `plan`). `held`: SOCKET is qemu-nbd's,
serving the image as the kill left it, read-only and before anything
booted it; `--base` the disk the logged boot began from, the overlay's
backing, the same way (without it a lost write reads as `other`, below,
and is never missing: the rig always passes it); `--map` `qemu-img map
--output=json` of the image. For each sector the log wrote before its last
whole flush, the last such write is what the image must hold -- unless a
write logged after that flush covers the sector, or the log ends inside one
that does: then the image may hold that one instead, and a sector holding
neither is read as any other that differs. One line says what was held
(`VERIFY HELD` or `VERIFY MISSING`), then a `DIFFER` line for each run of
sectors that differ, at most `LISTED`, then what of the writes logged after
the flush the image holds (`UNFLUSHED`); exit 0 held, 1 missing, 2 a log or
a disk this script cannot read.

What the log's order supports (QEMU 10.2.1, the runner's: block/
blklogwrites.c, block/io.c, hw/ide/ahci.c):

- A request does its write or its flush on the image first and is logged
  after (`blk_log_writes_co_log`: `blk_log_writes_co_do_file`, then
  `blk_log_writes_co_do_log`), and only then is the guest answered. A write
  in the log had returned from qcow2: its data written to the image's file,
  which a `kill -9` of QEMU leaves whole in the host's kernel, and its
  cluster's mapping in qcow2's caches. A flush in the log had flushed the
  image: qcow2's caches written to the file, then `fdatasync`.
- The guest's flushes of the logged disk run one at a time, each holding
  its turn through its flush of the image and its own entry (`bdrv_co_flush`
  waits on `active_flush_req`). So the last flush began its flush of the
  image after the flush before it had its place in the log, and every write
  placed before that one had returned from qcow2 by then: its mapping was
  among what the last flush wrote. Such a write -- two flushes or more after
  it in the log -- is in an image QEMU was killed after, whatever the guest
  asked in what order.
- A write between the last two flushes is held to the same only where it
  returned before the last flush began: where the guest asked for that
  flush with no write outstanding. ATA asks that of a non-queued FLUSH
  CACHE beside queued writes, and Windows' storahci keeps it; QEMU's AHCI
  forwards what it is given and does not enforce it (`handle_cmd`). Each
  `DIFFER` line says how many flushes followed the write it names, which
  tells the one from the other.
- What the log lacks: a write that returned from qcow2 and was not yet
  logged at the kill -- no place taken, or a place never written -- and
  one still on its way to the image. The guest was answered for none of
  them, so they come after the last flush it was answered for, and each can
  leave a sector newer than the log says, never older. So a sector that
  differs is read by what it holds: `earlier`, what an earlier logged write
  of this boot put there; `before`, what the disk the boot began from holds
  there (`--base`); `zeros`; `other`, bytes no logged write left there.
  And a run of the sectors one write owes is read whole: one that holds
  `zeros` or `other` anywhere holds bytes newer than the log, a write in
  flight at the kill landed over it, and its other sectors are that write's
  too, whatever they equal -- a compact rewriting the documents it read
  writes what the disk held before, sector for sector (run 47681556205's
  third cut: 6 sectors `before` amid 3 167 `other`, the stream of 128 KiB
  writes the log goes on with after its flush, carried on past it). A run
  that holds only `earlier` and `before` is what a write that was flushed
  and then lost leaves: `MISSING`. So is a run with a sector the overlay
  does not hold (the map's `depth` 1 or more, or not `present`: read
  through to its backing), whatever its others hold: every write of the
  boot, logged or in flight, went to the overlay, so none landed there, and
  a write before the flush had its cluster mapped by the flush.
- What a kill leaves of the writes logged after the last flush (the
  `UNFLUSHED` lines, a reading beside the verdict): one into a cluster the
  overlay already held is in the file; one that allocated its cluster after
  the flush has that cluster's mapping only in qcow2's caches, which the
  kill takes, and reads through to the backing as if never made, while a
  later write into a held cluster stays. A disk with a volatile cache may
  come back so; a crash of the system alone, or a disk with power-loss
  protection, does not. Runs 47693121692 and 47695812371 failed on such
  disks: each lacked the last 88 sectors of a 128-sector write of NTFS's
  log logged after the flush, in a cluster the overlay did not hold, and
  held writes logged after it -- no disk replay.py rebuilds. A write there
  neither on the image nor beneath the overlay had a write in flight, never
  logged, land over it.

QEMU's AHCI takes no FUA (`process_ncq_command` traces it and goes on), and
blklogwrites logs none -- and Windows asks none: the emulated disk's
IDENTIFY clears words 84 and 87's bit 6, Windows reports its write cache
WriteThroughSupported NotSupported, and twelve logged boots traced on
hunt-windows-torn sent 135 884 queued writes, 28 549 of NTFS's log among
them, none with the bit (docs/design/windows.md#torn-ntfs-log). A write
after the last flush is durable on such a disk only by a later flush,
which the lost disk (replay.py) has none of.

`bodies` says, for the gone writes a failed check names (its `BAD` lines,
the first 40, with EVENTS for a batch's documents), whether each one's text
is in the log, and where: in an entry before the log's last flush, after it
only, or nowhere -- a write the guest never handed its disk before the flush
that answered it, or one it did and the volume did not give back. `tail`
copies the log's last 2 000 entries or last 64 MiB, whichever is more, as a
log of its own (its superblock, then the entries as they lie), what a run
keeps of a log of gigabytes. The standard library alone.
"""

import argparse
import bisect
import hashlib
import json
import mmap
import os
import re
import struct
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import replay  # noqa: E402

S = replay.SECTOR
FLUSH, DISCARD = replay.FLUSH, replay.DISCARD
# The `DIFFER` lines one run's output lists, the runs that differ most
# recently written first; the counts above them are of every one.
LISTED = 200
# A read of the image: qemu-nbd takes up to 32 MiB a request.
CHUNK = 8 << 20
# `tail`: what a run keeps of a log of gigabytes.
TAIL_ENTRIES = 2000
TAIL_BYTES = 64 << 20
NBD_CMD_READ = 0


class Disk(replay.Nbd):
    """qemu-nbd's export, read: replay.Nbd's handshake and simple replies."""

    def read(self, offset, length):
        self.handle += 1
        self.s.sendall(struct.pack(">IHHQQI", replay.NBD_REQUEST, 0, NBD_CMD_READ, self.handle, offset, length))
        magic, error, handle = struct.unpack(">IIQ", self.recv(16))
        if magic != replay.NBD_REPLY or handle != self.handle or error:
            raise Unreadable(f"the disk's read of {length} bytes at {offset} failed: error {error}")
        return self.recv(length)

    def bye(self):
        self.s.sendall(struct.pack(">IHHQQI", replay.NBD_REQUEST, 0, replay.NBD_CMD_DISC, 0, 0, 0))
        self.s.close()


class Unreadable(Exception):
    """A log or a disk this script cannot hold the one to the other by."""


class Ranges:
    """Disjoint sector ranges, sorted: what later writes already cover."""

    def __init__(self):
        self.lo, self.hi = [], []

    def gaps(self, a, b):
        """The parts of [a, b) no range covers."""
        out = []
        i = bisect.bisect_right(self.hi, a)
        while a < b:
            if i == len(self.lo) or self.lo[i] >= b:
                out.append((a, b))
                break
            if self.lo[i] > a:
                out.append((a, self.lo[i]))
            a = max(a, self.hi[i])
            i += 1
        return out

    def add(self, a, b):
        i = bisect.bisect_left(self.hi, a)
        j = bisect.bisect_right(self.lo, b)
        if i < j:
            a, b = min(a, self.lo[i]), max(b, self.hi[j - 1])
        self.lo[i:j] = [a]
        self.hi[i:j] = [b]

    def apart(self, a, b):
        """How many sectors lie between [a, b) and the nearest range, or
        None where there is none."""
        i = bisect.bisect_right(self.lo, a)
        gaps = []
        if i > 0:
            gaps.append(max(a - self.hi[i - 1], 0))
        if i < len(self.lo):
            gaps.append(max(self.lo[i] - b, 0))
        return min(gaps) if gaps else None

    def covers(self, x):
        i = bisect.bisect_right(self.lo, x) - 1
        return i >= 0 and x < self.hi[i]


def owed(es, end):
    """What the image owes the log as of its last flush: pieces of the disk
    as (disk sector, sectors, the entry's index, the log sector its data for
    the piece starts at), each the part of a write no later write before the
    flush covers, sorted by disk sector."""
    later = Ranges()
    pieces = []
    for i in range(end - 1, -1, -1):
        at, sector, n, flags = es[i]
        if flags & (FLUSH | DISCARD) or not n:
            continue
        for a, b in later.gaps(sector, sector + n):
            pieces.append((a, b - a, i, at + 1 + a - sector))
        later.add(sector, sector + n)
    pieces.sort()
    return pieces


def after(es, end, cut):
    """The sectors written again after the last flush: by a whole entry, or
    by the one the log ends inside, whose data is not all there."""
    r = Ranges()
    for at, sector, n, flags in es[end:]:
        if not flags & (FLUSH | DISCARD) and n:
            r.add(sector, sector + n)
    if cut and not cut[3] & (FLUSH | DISCARD) and cut[2]:
        r.add(cut[1], cut[1] + cut[2])
    return r


def unflushed(es, end, cut, logged):
    """The writes logged after the last flush, in the log's order, as (entry
    index, log sector of its data, disk sector, sectors): the entry the log
    ends inside last, as far as its data in the log's `logged` sectors goes."""
    out = [(i, at + 1, sector, n) for i, (at, sector, n, flags) in enumerate(es[end:], end)
           if not flags & (FLUSH | DISCARD) and n]
    if cut and not cut[3] & (FLUSH | DISCARD) and min(cut[2], logged - cut[0] - 1) > 0:
        out.append((len(es), cut[0] + 1, cut[1], min(cut[2], logged - cut[0] - 1)))
    return out


def beneath(extents, x):
    """Whether the map has sector x where the overlay holds nothing: read
    through to its backing (depth 1 or more), or allocated nowhere."""
    i = bisect.bisect_right(extents, (x, float("inf"))) - 1
    return i >= 0 and x < extents[i][1] and (extents[i][2] > 0 or not extents[i][3])


def image(disk, sector, n):
    """The image's sectors [sector, sector + n), in reads qemu-nbd takes."""
    return b"".join(disk.read(a * S, min(n - a + sector, CHUNK // S) * S) for a in range(sector, sector + n, CHUNK // S))


def nth(k):
    """1st, 2nd, 3rd, 4th, 11th, 21st."""
    return f"{k}{'th' if 10 <= k % 100 <= 20 else {1: 'st', 2: 'nd', 3: 'rd'}.get(k % 10, 'th')}"


def runs(sectors):
    """Sorted (sector, entry) pairs as runs of consecutive sectors one entry
    wrote: (first sector, count, entry)."""
    out = []
    for x, i in sectors:
        if out and out[-1][2] == i and out[-1][0] + out[-1][1] == x:
            out[-1][1] += 1
        else:
            out.append([x, 1, i])
    return [tuple(r) for r in out]


def depths(path):
    """`qemu-img map --output=json`'s extents as sorted (start sector, end
    sector, depth, present)."""
    with open(path) as f:
        m = json.load(f)
    return sorted((e["start"] // S, (e["start"] + e["length"]) // S, e["depth"], e.get("present", True)) for e in m)


def depth_of(extents, a, b):
    """The depths over [a, b), as the map gives them: '0', '1', '0 and 1'."""
    i = max(bisect.bisect_right(extents, (a, float("inf"))) - 1, 0)
    seen = []
    while i < len(extents) and extents[i][0] < b:
        lo, hi, d, present = extents[i]
        if hi > a:
            w = str(d) if present else f"{d} (absent)"
            if w not in seen:
                seen.append(w)
        i += 1
    return " and ".join(seen) or "not mapped"


def held(log, disk, base=None, mapped=None, out=print):
    """The image held to the log: 0 held, 1 missing; `Unreadable` raised."""
    try:
        _, es, holes, cut, end = replay.plan(log, disk.size // S, "flush", served=True)
    except replay.Unreadable as e:
        raise Unreadable(str(e))
    writes = [i for i, e in enumerate(es) if not e[3] & (FLUSH | DISCARD) and e[2]]
    flushes = [i for i, e in enumerate(es) if e[3] & FLUSH]
    if not flushes:
        out(f"VERIFY HELD: no flush in the log ({len(es)} entries whole): the image owes it nothing")
        return 0
    extents, unmapped = None, None
    if mapped:
        try:
            extents = depths(mapped)
        except (OSError, ValueError, KeyError, TypeError) as e:
            unmapped = f"MAP the image's map was not read ({type(e).__name__}): its depths are not given"
    pieces = owed(es, end)
    again = after(es, end, cut)
    owed_sectors = sum(p[1] for p in pieces)
    fd = os.open(log, os.O_RDONLY)
    try:
        late = unflushed(es, end, cut, os.fstat(fd).st_size // S)
        # Each sector the writes after the flush wrote: theirs, the latest
        # first, as (entry, the log sector of its bytes there).
        over = {}
        for i, at, sector, n in reversed(late):
            for x in range(n):
                over.setdefault(sector + x, []).append((i, at + x))
        differ, excused = [], 0
        k = 0
        while k < len(pieces):
            # One read of the image for pieces that lie end to end.
            j, top = k, pieces[k][0] + pieces[k][1]
            while j + 1 < len(pieces) and pieces[j + 1][0] == top and (top - pieces[k][0]) * S < CHUNK:
                j += 1
                top += pieces[j][1]
            got = disk.read(pieces[k][0] * S, (top - pieces[k][0]) * S)
            for sector, n, i, at in pieces[k : j + 1]:
                want = os.pread(fd, n * S, at * S)
                if len(want) != n * S:
                    raise Unreadable(f"the log ends inside entry {i + 1}'s data")
                have = got[(sector - pieces[k][0]) * S : (sector - pieces[k][0] + n) * S]
                if want == have:
                    continue
                for x in range(n):
                    mine = have[x * S : (x + 1) * S]
                    if want[x * S : (x + 1) * S] == mine:
                        continue
                    # Written again after the flush: it may hold that write
                    # instead, or what the log has not of the entry it ends
                    # inside. Holding neither -- what the disk held before
                    # the boot, a flushed write's cluster gone -- it is read
                    # as any other sector that differs.
                    if again.covers(sector + x) and (
                        sector + x not in over or any(os.pread(fd, S, d * S) == mine for _, d in over[sector + x])
                    ):
                        excused += 1
                    else:
                        differ.append((sector + x, i, mine))
            k = j + 1
        kinds = classify(differ, es, fd, base)
        # What of each write after the flush the image holds, at the sectors
        # it wrote last.
        unheld = []
        for i, at, sector, n in late:
            last = [x for x in range(n) if over[sector + x][0][0] == i]
            if not last:
                continue
            got, want = image(disk, sector, n), os.pread(fd, n * S, at * S)
            off = [x for x in last if got[x * S : (x + 1) * S] != want[x * S : (x + 1) * S]]
            under = sum(1 for x in off if extents is not None and beneath(extents, sector + x))
            unheld.append((i, sector, n, len(last), len(last) - len(off), under))
    finally:
        os.close(fd)
    # How many flushes follow entry i, and how many writes: what a reader
    # tells a write that raced the last flush from one flushed long before.
    flushes_after = lambda i: len(flushes) - bisect.bisect_right(flushes, i)
    writes_after = lambda i: len(writes) - bisect.bisect_right(writes, i)
    listed = runs([(x, i) for x, i, _ in differ])
    newer = lambda r: any(kinds[r[0] + x] in ("zeros", "other") for x in range(r[1]))
    # A sector the overlay does not hold had no write of this boot land on
    # it, logged or in flight: its run is missing whatever else it holds.
    holds_not = lambda r: sum(1 for x in range(r[1]) if extents is not None and beneath(extents, r[0] + x))
    missing = {r for r in listed if not newer(r) or holds_not(r)}
    gone_under = len([r for r in missing if newer(r)])
    tally = {}
    for k in kinds.values():
        tally[k] = tally.get(k, 0) + 1
    head = (
        f"{len([i for i in writes if i < end])} writes up to the log's last flush (entry {end} of {len(es)} whole, "
        f"{len(flushes)} flushes) leave {owed_sectors} sectors ({owed_sectors * S / 1e6:.1f} MB) the image must hold"
    )
    if differ:
        by = ", ".join(f"{n} {k}" for k, n in sorted(tally.items()))
        firsts = [writes_after(i) + 1 for _, i, _ in differ]
        fl = [flushes_after(i) for _, i, _ in differ]
        head += (
            f"; {len(differ)} differ ({by}) in {len(listed)} runs, last written by the {nth(min(firsts))} to {nth(max(firsts))} write from the "
            f"log's end, {min(fl)} to {max(fl)} flushes after them: {len(listed) - len(missing)} runs hold bytes newer than "
            f"the log, a write in flight at the kill, and {len(missing) - gone_under} only older ones, a flushed write missing"
        )
        if gone_under:
            head += f", and {gone_under} newer in part over sectors the overlay does not hold, missing all the same"
    else:
        head += "; every one is there"
    head += f"; {excused} sectors written again after the flush differ, as they may, holding a write logged after it"
    if holes:
        head += f"; places never written in the log: {len(holes)}"
    if cut:
        head += "; the log ends inside its last entry"
    out(f"VERIFY {'MISSING' if missing else 'HELD'}: {head}")
    if unmapped:
        # The map is a reading beside the verdict: without it, only the
        # bytes a sector holds say what it is.
        out(unmapped)
    # The most recently written first: a loss shows as a run of the last
    # writes before the cut.
    listed.sort(key=lambda r: (-r[2], r[0]))
    for a, n, i in listed[:LISTED]:
        what = sorted({kinds[a + x] for x in range(n)})
        verdict = "missing" if (a, n, i) in missing else "newer than the log"
        if newer((a, n, i)) and holds_not((a, n, i)):
            verdict += f", {holds_not((a, n, i))} of its sectors where the overlay holds nothing"
        line = (
            f"DIFFER disk sector {a} +{n}: last written by entry {i + 1} (the {nth(writes_after(i) + 1)} write from the "
            f"log's end, {flushes_after(i)} flushes after it); the image holds {' and '.join(what)}: {verdict}"
        )
        # Bytes newer than the log's are a write in flight at the kill,
        # never logged: one of a stream the log goes on with after its
        # flush lies beside the writes logged there (run 47679685767's
        # fourth cut: 31 runs of 128 KiB, `other`, 2 408 flushes back).
        gap = again.apart(a, a + n)
        if gap is not None:
            line += f"; {gap} sectors from the nearest write after the flush"
        if extents is not None:
            line += f"; the map's depth there {depth_of(extents, a, a + n)}"
        out(line)
    if len(listed) > LISTED:
        out(f"DIFFER {len(listed) - LISTED} more runs, not listed")
    # What a kill left of the writes after the flush (the module's head):
    # no condition of the verdict, and what tells one disk a volatile cache
    # may leave from another.
    whole = sum(1 for u in unheld if u[4] == u[3])
    none = sum(1 for u in unheld if not u[4])
    line = (
        f"UNFLUSHED {len(unheld)} writes logged after the last flush: {whole} on the image whole, "
        f"{len(unheld) - whole - none} in part, {none} not at all"
    )
    if extents is not None:
        line += f"; {sum(u[5] for u in unheld)} of their sectors not on it where the overlay holds nothing"
    out(line)
    shown = [u for u in unheld if u[4] < u[3]]
    for i, sector, n, last, on, under in sorted(shown, key=lambda u: -u[0])[:LISTED]:
        which = "the entry the log ends inside" if i == len(es) else f"entry {i + 1}, the {nth(writes_after(i) + 1)} write from the log's end"
        line = f"UNFLUSHED disk sector {sector} +{n}: {which}: {on} of the {last} sectors it wrote last on the image"
        if extents is not None:
            line += f", {under} of the rest where the overlay holds nothing"
        out(line)
    if len(shown) > LISTED:
        out(f"UNFLUSHED {len(shown) - LISTED} more writes not whole on the image, not listed")
    return 1 if missing else 0


def classify(differ, es, fd, base):
    """What each sector that differs holds: `earlier`, `before`, `zeros` or
    `other` (the module's head), by sector."""
    kinds = {}
    # The entries that wrote each differing sector before the one it owes,
    # the latest first; one walk of the log, however many sectors differ.
    wanted = {x: (i, have) for x, i, have in differ}
    if wanted:
        lo, hi = min(wanted), max(wanted) + 1
        for j in range(max(i for i, _ in wanted.values()) - 1, -1, -1):
            at, sector, n, flags = es[j]
            if flags & (FLUSH | DISCARD) or not n or sector >= hi or sector + n <= lo:
                continue
            for x in range(max(sector, lo), min(sector + n, hi)):
                w = wanted.get(x)
                if w is None or x in kinds or j >= w[0]:
                    continue
                if os.pread(fd, S, (at + 1 + x - sector) * S) == w[1]:
                    kinds[x] = "earlier"
    for x, (i, have) in wanted.items():
        if x in kinds:
            continue
        if base is not None and base.read(x * S, S) == have:
            kinds[x] = "before"
        elif have.count(0) == S:
            kinds[x] = "zeros"
        else:
            kinds[x] = "other"
    return kinds


GONE = re.compile(r"^BAD (docs|batch|spill version|churn \d+ version) (\d+) was acknowledged and is gone")
HOLDS = re.compile(r"^BAD churn (\d+) holds version \S+, and only \[(.*)\] may be there")


def digest(seed):
    """The digest a load's text is made of, over and over (client.py's
    `text`, which test_replay.py holds this to): its first 64 characters.
    Made here, not imported: the load's file is the load's, and any 64
    characters of a text of 300 or more hold the digest whole wherever a
    write cut it."""
    return hashlib.sha256(repr(seed).encode()).hexdigest().encode()


def named(check, events):
    """The gone writes a check's `BAD` lines name, each as (its name, the
    seeds of the texts it wrote: (kind, id[, version])). A keyed write's is
    a key of a few bytes, and not searched."""
    batches = {}
    with open(events) as f:
        for line in f:
            e = json.loads(line)
            if e.get("ev") == "send" and e.get("op") == "b":
                batches[e["b"]] = e["ids"]
    out = []
    with open(check) as f:
        for line in f:
            m = GONE.match(line)
            if m:
                kind, n = m.group(1), int(m.group(2))
                if kind == "docs":
                    out.append((f"docs {n}", [("s", n)]))
                elif kind == "batch":
                    # Its first document: the batch is one request, and one
                    # search of a log of gigabytes is seconds.
                    out.append((f"batch {n}", [("b", i) for i in batches.get(n, [])[:1]]))
                elif kind == "spill version":
                    out.append((f"spill version {n}", [("x", 1, n)]))
                else:
                    i = int(kind.split()[1])
                    out.append((f"churn {i} version {n}", [("c", i, n)]))
                continue
            m = HOLDS.match(line)
            if m:
                i = int(m.group(1))
                for v in re.findall(r"'(\d+)'", m.group(2)):
                    out.append((f"churn {i} version {v}", [("c", i, int(v))]))
    return out


def bodies(log, check, events, out=print):
    """Where in the log the texts of the gone writes a check names lie."""
    try:
        _, es, holes, cut, end = replay.plan(log, None, "flush", served=True)
    except replay.Unreadable as e:
        raise Unreadable(str(e))
    gone = named(check, events)
    starts = [(at + 1) * S for at, _, n, flags in es]
    flushes = [i for i, e in enumerate(es) if e[3] & FLUSH]
    tally = {"ahead": 0, "after": 0, "nowhere": 0}
    with open(log, "rb") as f:
        if os.fstat(f.fileno()).st_size == 0:
            m = b""
        else:
            m = mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ)
        for what, seeds in gone:
            if not seeds:
                out(f"BODY {what}: its documents are not in the load's events")
                continue
            where = []
            for seed in seeds:
                needle = digest(seed)
                at = m.find(needle)
                while at >= 0:
                    i = bisect.bisect_right(starts, at) - 1
                    if i >= 0 and not es[i][3] & (FLUSH | DISCARD) and at + len(needle) <= starts[i] + es[i][2] * S:
                        where.append(i)
                    at = m.find(needle, at + 1)
            # A text is its digest over and over: one entry, many finds.
            where = sorted(set(where))
            ahead = [i for i in where if i < end]
            if ahead:
                last = max(ahead)
                after_it = len(flushes) - bisect.bisect_right(flushes, last)
                state = "ahead"
                line = f"in {len(ahead)} entries before the log's last flush, the last entry {last + 1} ({after_it} flushes after it)"
                if len(where) > len(ahead):
                    line += f", and in {len(where) - len(ahead)} after it"
            elif where:
                state = "after"
                line = f"after the log's last flush only, in {len(where)} entries from entry {min(where) + 1}"
            else:
                state = "nowhere"
                line = "in no entry of the log"
            tally[state] += 1
            out(f"BODY {what}: {line}")
        if m:
            m.close()
    out(
        f"BODIES of the {len(gone)} gone writes the check names: {tally['ahead']} in the log ahead of its last flush, "
        f"{tally['after']} after it only, {tally['nowhere']} in no entry"
    )
    return 0


def tail(log, dest, out=print):
    """The log's last entries as a log of their own."""
    with open(log, "rb") as f:
        size = os.fstat(f.fileno()).st_size
        sb = f.read(S)
    try:
        _, es, holes, cut = replay.scan(log)
        places = sorted([e[0] for e in es] + [h[0] for h in holes] + ([cut[0]] if cut else []))
    except replay.Unreadable:
        places = []
    end = size // S
    if places:
        k = max(len(places) - TAIL_ENTRIES, 0)
        first = places[k]
        while k > 0 and (end - first) * S < TAIL_BYTES:
            k -= 1
            first = places[k]
        how = f"from entry {k + 1} of the log's {len(places)} places"
    else:
        first = max(1, end - TAIL_BYTES // S)
        how = "its last 64 MiB as they lie: its entries could not be walked"
    with open(log, "rb") as f, open(dest, "wb") as o:
        o.write(sb)
        f.seek(first * S)
        while True:
            b = f.read(CHUNK)
            if not b:
                break
            o.write(b)
    out(f"TAIL kept {(size - first * S) >> 20} MiB of the log's {size >> 20} MiB, {how}, behind its superblock")
    return 0


def arguments(argv):
    p = argparse.ArgumentParser(prog="verify.py", description="A plain disk held to its write log.")
    sub = p.add_subparsers(dest="what", required=True)
    h = sub.add_parser("held", help="the image as the kill left it, held to the log as of its last flush")
    h.add_argument("log")
    h.add_argument("socket", help="qemu-nbd's socket, serving the image read-only")
    h.add_argument("--base", help="qemu-nbd's socket, serving the disk the logged boot began from")
    h.add_argument("--map", help="qemu-img map --output=json of the image")
    b = sub.add_parser("bodies", help="where the texts of the gone writes a check names lie in the log")
    b.add_argument("log")
    b.add_argument("check", help="the failed check's output")
    b.add_argument("events", help="the load's events of the cut")
    t = sub.add_parser("tail", help="the log's last entries as a log of their own")
    t.add_argument("log")
    t.add_argument("dest")
    return p.parse_args(argv)


def main(argv=None):
    a = arguments(sys.argv[1:] if argv is None else argv)
    try:
        if a.what == "held":
            disk = Disk(a.socket)
            base = Disk(a.base) if a.base else None
            try:
                return held(a.log, disk, base, a.map)
            finally:
                disk.bye()
                if base:
                    base.bye()
        if a.what == "bodies":
            return bodies(a.log, a.check, a.events)
        return tail(a.log, a.dest)
    except (Unreadable, OSError, SystemExit) as e:
        # replay.Nbd ends a handshake or a read it cannot make with
        # SystemExit, whose status would read as a disk found missing.
        print(f"VERIFY could not hold the disk to its log: {e}; the rig's failure, not the server's")
        return 2


if __name__ == "__main__":
    sys.exit(main())
