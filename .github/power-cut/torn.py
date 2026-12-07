#!/usr/bin/env python3
"""hunt-windows-torn (never a pull request): disks built from a cut's write
log, to place what took the volume back on the plain disks of runs
47693121692 and 47695812371 -- each lacked the last 88 sectors of a write
of NTFS's own log logged after the last flush, where qcow2 lost a new
cluster's mapping at the kill, and held the writes logged after it.

    torn.py pick LOG --map MAP [--cluster SECTORS]
    torn.py build LOG SOCKET SPEC [--map MAP] [--cluster SECTORS]
    torn.py compare LOG MODEL PLAIN [--map MAP] [--base SOCKET]

`pick` lists every write logged after the last flush -- the 4 KiB pages it
writes by their first four bytes (`RCRD` and `RSTR` are NTFS's log), where
it crosses a cluster, the map's depth over it -- and picks the writes of
`RCRD` pages with a later write after them: `PICK` lines, the first and the
last of them that cross a cluster boundary (or of any, where none does).

`build` writes into SOCKET -- qemu-nbd's, serving an overlay on the disk as
of the log's last flush (replay.py's) -- the writes logged after that flush,
in the log's order, as SPEC says:

    model       each only where the plain image's map (--map) holds it,
                depth 0: the plain disk as the log and the map make it
    complete    each whole: every write the guest's disk completed
    tail:E      each whole but log entry E, of which only its sectors before
                its first cluster boundary: the shape qcow2 made
    whole:E     each but entry E
    head:E      each whole but entry E, of which only its sectors from its
                first cluster boundary on
    cut:E       each whole before entry E, of E its sectors before its first
                cluster boundary, and none after it: the disk a disk that
                keeps the order of its writes leaves, power lost inside E
    upto:E      each whole up to entry E and none after it

`compare` reads MODEL (a built model, read-only) and PLAIN (the image the
kill left) over every sector the log wrote after its last flush and says
how many differ, and where: a difference is a write the guest had in flight
that never reached the log, or a model that is not the plain disk.

E is the entry's number as `pick` and verify.py print it (1-based). The
standard library alone.
"""

import argparse
import bisect
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import replay  # noqa: E402
import verify  # noqa: E402

S = replay.SECTOR
FLUSH, DISCARD = replay.FLUSH, replay.DISCARD
PAGE = 8  # sectors: NTFS's log pages are 4 KiB
CHUNK = 8 << 20


def later(log, size=None):
    """The log's entries, the index its last flush ends before, and the
    writes logged after it as (entry index, log sector of its data, disk
    sector, sectors): the entry the log ends inside last, as far as its data
    was logged."""
    _, es, holes, cut, end = replay.plan(log, size, "flush", served=True)
    logged = os.stat(log).st_size // S
    ws = verify.unflushed(es, end, cut, logged)
    beyond = [h for h in holes if h[2] >= end]
    return es, end, ws, beyond


def pages(fd, at, n):
    """The first four bytes of each 4 KiB page of a write's data, as text."""
    out = []
    for p in range(0, n, PAGE):
        b = os.pread(fd, 4, (at + p) * S)
        out.append(b.decode("ascii") if len(b) == 4 and all(0x41 <= c <= 0x5A for c in b) else
                   ("zero" if b == b"\0\0\0\0" else "data"))
    return out


def boundary(sector, n, cluster):
    """The first cluster boundary inside [sector, sector + n), or None."""
    b = (sector // cluster + 1) * cluster
    return b if b < sector + n else None


def kinds(pp):
    """'16 RCRD', '3 RCRD and 1 data'."""
    seen = {}
    for p in pp:
        seen[p] = seen.get(p, 0) + 1
    return " and ".join(f"{v} {k}" for k, v in seen.items())


def pick(log, mapped, cluster, out=print):
    es, end, ws, beyond = later(log)
    extents = verify.depths(mapped) if mapped else None
    fd = os.open(log, os.O_RDONLY)
    rcrd = []
    out(f"TORN {len(ws)} writes logged after the last flush (entry {end} of {len(es)} whole)"
        + (f"; {len(beyond)} places never written among them, the first before entry {beyond[0][2] + 1}" if beyond else ""))
    for k, (i, at, sector, n) in enumerate(ws):
        pp = pages(fd, at, n)
        b = boundary(sector, n, cluster)
        line = (f"TORN write {k + 1} of {len(ws)}: entry {i + 1}, disk sector {sector} +{n}, pages {kinds(pp)}"
                f", {'crosses a cluster boundary at ' + str(b) + ' (' + str(b - sector) + ' sectors before it)' if b else 'in one cluster'}")
        if extents is not None:
            line += f"; the map's depth {verify.depth_of(extents, sector, sector + n)}"
            if b:
                line += f" ({verify.depth_of(extents, sector, b)} before the boundary, {verify.depth_of(extents, b, sector + n)} after)"
        out(line)
        if pp and all(p == "RCRD" for p in pp) and n % PAGE == 0 and k + 1 < len(ws) and i < len(es):
            rcrd.append((i, sector, n, b))
    os.close(fd)
    crossing = [r for r in rcrd if r[3]]
    pool = crossing or rcrd
    chosen = []
    for r in (pool[:1] + pool[-1:]):
        if r not in chosen:
            chosen.append(r)
    out(f"TORN {len(rcrd)} writes of RCRD pages with a later write after them, {len(crossing)} crossing a cluster boundary")
    for i, sector, n, b in chosen:
        out(f"PICK {i + 1} {sector} {n} {b or 0}")
    return 0


def ranges(spec, ws, extents, cluster):
    """What `build` writes of each write after the flush: (entry index, log
    sector of the data, disk sector, sectors) pieces, in the log's order."""
    kind, _, e = spec.partition(":")
    if (kind, bool(e)) not in {("model", False), ("complete", False), ("tail", True), ("whole", True), ("head", True),
                               ("cut", True), ("upto", True)}:
        raise SystemExit(f"torn.py: no spec {spec!r}")
    target = int(e) - 1 if e else None
    out = []
    for i, at, sector, n in ws:
        parts = [(sector, sector + n)]
        if kind in ("cut", "upto") and i > target:
            continue
        if kind == "model":
            parts = []
            for x in range(sector, sector + n):
                if not verify.beneath(extents, x) and covered(extents, x):
                    if parts and parts[-1][1] == x:
                        parts[-1] = (parts[-1][0], x + 1)
                    else:
                        parts.append((x, x + 1))
        elif i == target:
            b = boundary(sector, n, cluster)
            if kind == "whole":
                parts = []
            elif kind in ("tail", "cut"):
                parts = [(sector, b)] if b else [(sector, sector + n)]
            elif kind == "head":
                parts = [(b, sector + n)] if b else [(sector, sector + n)]
        for a, z in parts:
            out.append((i, at + a - sector, a, z - a))
    if target is not None and target not in {w[0] for w in ws}:
        raise SystemExit(f"torn.py: entry {target + 1} is not a write logged after the last flush")
    return out


def covered(extents, x):
    """Whether the map has an extent over sector x at all."""
    j = bisect.bisect_right(extents, (x, float("inf"))) - 1
    return j >= 0 and x < extents[j][1]


def build(log, sock, spec, mapped, cluster, out=print):
    es, end, ws, beyond = later(log)
    extents = verify.depths(mapped) if mapped else None
    if spec == "model" and extents is None:
        raise SystemExit("torn.py: model needs --map")
    pieces = ranges(spec, ws, extents, cluster)
    nbd = replay.Nbd(sock)
    fd = os.open(log, os.O_RDONLY)
    total = 0
    for _, at, sector, n in pieces:
        left, src, dst = n * S, at * S, sector * S
        while left:
            chunk = os.pread(fd, min(left, CHUNK), src)
            nbd.command(replay.NBD_CMD_WRITE, dst, chunk)
            src, dst, left = src + len(chunk), dst + len(chunk), left - len(chunk)
        total += n
    os.close(fd)
    nbd.close()
    owed_all = sum(w[3] for w in ws)
    out(f"BUILT {spec}: {total} of the {owed_all} sectors the {len(ws)} writes after the last flush (entry {end}) "
        f"wrote, in {len(pieces)} pieces, over the disk as of that flush"
        + (f"; {len(beyond)} places never written among them" if beyond else ""))
    return 0


def compare(log, model_sock, plain_sock, mapped, base_sock, out=print):
    es, end, ws, beyond = later(log)
    extents = verify.depths(mapped) if mapped else None
    r = verify.Ranges()
    last = {}
    for i, at, sector, n in ws:
        r.add(sector, sector + n)
    # Which write after the flush wrote each sector last, for the lines.
    for i, at, sector, n in ws:
        for x in range(sector, sector + n):
            last[x] = i
    model, plain = verify.Disk(model_sock), verify.Disk(plain_sock)
    base = verify.Disk(base_sock) if base_sock else None
    differ, total = [], 0
    for a, b in zip(r.lo, r.hi):
        for lo in range(a, b, CHUNK // S):
            hi = min(b, lo + CHUNK // S)
            m = model.read(lo * S, (hi - lo) * S)
            p = plain.read(lo * S, (hi - lo) * S)
            q = base.read(lo * S, (hi - lo) * S) if base else None
            total += hi - lo
            if m == p:
                continue
            for x in range(hi - lo):
                ms, ps = m[x * S:(x + 1) * S], p[x * S:(x + 1) * S]
                if ms != ps:
                    kind = ("zeros" if ps.count(0) == S else
                            "before" if q is not None and ps == q[x * S:(x + 1) * S] else "other")
                    differ.append((lo + x, kind))
    for d in (model, plain) + ((base,) if base else ()):
        d.bye()
    runs = []
    for x, kind in differ:
        if runs and runs[-1][0] + runs[-1][1] == x and runs[-1][2] == kind and last.get(x) == runs[-1][3]:
            runs[-1][1] += 1
        else:
            runs.append([x, 1, kind, last.get(x)])
    out(f"COMPARE the model and the plain image over the {total} sectors {len(ws)} writes after the last flush wrote: "
        f"{len(differ)} differ in {len(runs)} runs")
    for x, k, kind, i in runs[:verify.LISTED]:
        line = f"COMPARE disk sector {x} +{k}: last written after the flush by entry {i + 1}; the plain image holds {kind}"
        if extents is not None:
            line += f"; the map's depth there {verify.depth_of(extents, x, x + k)}"
        out(line)
    return 0


def main(argv=None):
    p = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    sub = p.add_subparsers(dest="cmd", required=True)
    a = sub.add_parser("pick")
    a.add_argument("log")
    a.add_argument("--map")
    a.add_argument("--cluster", type=int, default=128)
    a = sub.add_parser("build")
    a.add_argument("log")
    a.add_argument("socket")
    a.add_argument("spec")
    a.add_argument("--map")
    a.add_argument("--cluster", type=int, default=128)
    a = sub.add_parser("compare")
    a.add_argument("log")
    a.add_argument("model")
    a.add_argument("plain")
    a.add_argument("--map")
    a.add_argument("--base")
    a = p.parse_args(argv)
    if a.cmd == "pick":
        return pick(a.log, a.map, a.cluster)
    if a.cmd == "build":
        return build(a.log, a.socket, a.spec, a.map, a.cluster)
    return compare(a.log, a.model, a.plain, a.map, a.base)


if __name__ == "__main__":
    sys.exit(main())
