#!/usr/bin/env python3
"""hunt-windows-torn (never a pull request): what the guest asked of its
disk, from QEMU's trace of the AHCI commands (QEMU 10.2.1's hw/ide/
trace-events: `process_ncq_command_fua` before `process_ncq_command` for a
queued command with its FUA bit, `ncq_finish` when the guest is told it is
done, `ide_bus_exec_cmd` and `ahci_cmd_done` for the commands that are not
queued: the flushes), held to the write log blklogwrites kept of the same
boot. QEMU's AHCI traces the FUA bit and goes on (hw/ide/ahci.c,
`process_ncq_command`); blklogwrites never sees it.

    fua.py TRACE LOG [--excerpt OUT]

Says how many queued writes and reads the guest sent and how many of them
with FUA, by what their pages begin with (`RCRD` and `RSTR` are NTFS's log;
`FILE` its MFT records; `INDX` its indexes), the flushes sent and finished;
then each write logged after the log's last flush with its FUA bit, whether
the guest was told it was done, and the flushes sent after it that the log
does not hold. A write of the log is matched to the queued write of the
same sectors the guest was told of first (`ncq_finish`), the log's order
being the order the image's writes returned in. `--excerpt` keeps the
trace from the last logged flush's command on, the small part a run keeps.
"""

import argparse
import bisect
import os
import re
import sys
from collections import defaultdict, deque

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import replay  # noqa: E402
import torn  # noqa: E402

S = replay.SECTOR
LINE = re.compile(r"^(?:(\S+Z) )?(\w+) (.*)$")
TAG = re.compile(r"\[(\d+)\]\[tag:(\d+)\]")
NCQ = re.compile(r"NCQ op 0x([0-9a-f]+) on sectors \[(\d+),(\d+)\]")
CMD = re.compile(r"cmd 0x([0-9a-f]+)")
PORT = re.compile(r"ahci\([^)]*\)\[(\d+)\]")
WRITE, READ = 0x61, 0x60
FLUSHES = (0xE7, 0xEA)


def parse(path):
    """The trace's commands, in the order the guest sent them: dicts with
    `n` (the trace's line), `t`, `kind` ('ncq' or 'cmd'), and for a queued
    one `op`, `lba`, `count`, `fua`, `done` (its `ncq_finish` line), for one
    that is not `cmd` and `done` (its `ahci_cmd_done` line)."""
    cmds, fua, open_ncq, open_cmd = [], set(), {}, {}
    with open(path, errors="replace") as f:
        for n, raw in enumerate(f):
            m = LINE.match(raw.rstrip("\n"))
            if not m:
                continue
            t, ev, rest = m.groups()
            if ev == "process_ncq_command_fua":
                tg = TAG.search(rest)
                if tg:
                    fua.add((int(tg[1]), int(tg[2])))
            elif ev == "process_ncq_command":
                tg, q = TAG.search(rest), NCQ.search(rest)
                if tg and q:
                    key = (int(tg[1]), int(tg[2]))
                    c = {"n": n, "t": t, "kind": "ncq", "op": int(q[1], 16), "lba": int(q[2]),
                         "count": int(q[3]) - int(q[2]) + 1, "fua": key in fua, "done": None}
                    fua.discard(key)
                    open_ncq[key] = c
                    cmds.append(c)
            elif ev == "ncq_finish":
                tg = TAG.search(rest)
                if tg:
                    c = open_ncq.pop((int(tg[1]), int(tg[2])), None)
                    if c:
                        c["done"] = n
            elif ev == "ide_bus_exec_cmd":
                q = CMD.search(rest)
                if q:
                    c = {"n": n, "t": t, "kind": "cmd", "cmd": int(q[1], 16), "done": None}
                    # One command not queued at a time on a port; the bus's
                    # pointer stands for the port here.
                    open_cmd["bus"] = c
                    cmds.append(c)
            elif ev == "ahci_cmd_done":
                c = open_cmd.pop("bus", None)
                if c:
                    c["done"] = n
    return cmds


def magic(fd, at, n):
    pp = torn.pages(fd, at, n)
    first = pp[0] if pp else "none"
    return first if first in ("RCRD", "RSTR", "FILE", "INDX", "zero") else "other"


def main(argv=None):
    p = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    p.add_argument("trace")
    p.add_argument("log")
    p.add_argument("--excerpt")
    a = p.parse_args(argv)
    cmds = parse(a.trace)
    ncq = [c for c in cmds if c["kind"] == "ncq"]
    writes = [c for c in ncq if c["op"] == WRITE]
    reads = [c for c in ncq if c["op"] == READ]
    other = [c for c in ncq if c["op"] not in (WRITE, READ)]
    flushes = [c for c in cmds if c["kind"] == "cmd" and c["cmd"] in FLUSHES]
    plain = defaultdict(int)
    for c in cmds:
        if c["kind"] == "cmd":
            plain[c["cmd"]] += 1
    print(f"FUA the trace: {len(writes)} queued writes, {sum(c['fua'] for c in writes)} with FUA; "
          f"{len(reads)} queued reads, {sum(c['fua'] for c in reads)} with FUA; {len(other)} other queued commands; "
          f"{len(flushes)} flushes sent, {sum(1 for c in flushes if c['done'] is not None)} finished; "
          "commands not queued: " + ", ".join(f"0x{k:02x} x{v}" for k, v in sorted(plain.items())))

    es, end, ws, beyond = torn.later(a.log)
    # Each logged write matched to a queued write of its sectors, the ones
    # the guest was told of first, then any it was not told of.
    by = defaultdict(deque)
    for c in sorted(writes, key=lambda c: (c["done"] is None, c["done"] if c["done"] is not None else c["n"])):
        by[(c["lba"], c["count"])].append(c)
    fd = os.open(a.log, os.O_RDONLY)
    tally = defaultdict(lambda: [0, 0, 0])  # magic -> [writes, with FUA, not matched]
    matched = {}
    log_flushes = 0
    for idx, (at, sector, n, flags) in enumerate(es):
        if flags & replay.FLUSH:
            log_flushes += 1
            continue
        if flags & replay.DISCARD or not n:
            continue
        k = magic(fd, at + 1, n)
        q = by.get((sector, n))
        c = q.popleft() if q else None
        matched[idx] = c
        tally[k][0] += 1
        if c is None:
            tally[k][2] += 1
        elif c["fua"]:
            tally[k][1] += 1
    print(f"FUA the log: {sum(v[0] for v in tally.values())} writes and {log_flushes} flushes; by their first page: "
          + "; ".join(f"{k} {v[0]} writes, {v[1]} with FUA{', ' + str(v[2]) + ' not found in the trace' if v[2] else ''}"
                      for k, v in sorted(tally.items(), key=lambda kv: -kv[1][0])))
    # The last logged flush is the trace's flush of the same rank.
    last_flush = flushes[log_flushes - 1] if 0 < log_flushes <= len(flushes) else None
    after_cmds = [c for c in flushes[log_flushes:]]
    print(f"FUA after the log's last flush (entry {end}): {len(ws)} writes logged; the trace sent {len(after_cmds)} flushes "
          f"the log does not hold ({sum(1 for c in after_cmds if c['done'] is not None)} of them finished)"
          + (f"; the last logged flush is the trace's line {last_flush['n'] + 1}" if last_flush else ""))
    sent = [w["n"] for w in writes]
    for k, (i, at, sector, n) in enumerate(ws):
        c = matched.get(i)
        pp = torn.pages(fd, at, n)
        if c is None:
            print(f"FUA write {k + 1} of {len(ws)}: entry {i + 1}, disk sector {sector} +{n}, pages {torn.kinds(pp)}: "
                  "no queued write of these sectors in the trace")
            continue
        later_flush = [f for f in after_cmds if f["n"] > c["n"]]
        sent_after = len(sent) - bisect.bisect_right(sent, c["done"] if c["done"] is not None else c["n"])
        print(f"FUA write {k + 1} of {len(ws)}: entry {i + 1}, disk sector {sector} +{n}, pages {torn.kinds(pp)}: "
              f"{'FUA' if c['fua'] else 'no FUA'}, sent at line {c['n'] + 1}, "
              + (f"the guest told it was done at line {c['done'] + 1}" if c["done"] is not None else "the guest never told it was done")
              + f"; {sent_after} queued writes sent after that; {len(later_flush)} flushes sent after it")
    os.close(fd)
    if a.excerpt:
        start = last_flush["n"] if last_flush else 0
        with open(a.trace, errors="replace") as f, open(a.excerpt, "w") as out:
            for n, raw in enumerate(f):
                if n >= start:
                    out.write(raw)
    return 0


if __name__ == "__main__":
    sys.exit(main())
