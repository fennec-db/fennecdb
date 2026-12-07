#!/usr/bin/env python3
"""hunt-windows-torn (never a pull request): a cut aimed at the shape both
failures' logs held after their last flush -- a write of NTFS's log of
many pages, done, and a write done after it, before the next flush -- by
QEMU's trace of the AHCI commands as the guest sends them (fua.py's events).

    aimlog.py TRACE PIDFILE CUTFILE LIMIT [LO HI MIN]

Reads TRACE from its end as QEMU appends to it. Once a queued write of at
least MIN sectors (64) to [LO, HI) -- the region the runs' logs show NTFS's
log in, 6178904 to 6303063 -- is done (`ncq_finish`), and another queued
write is done after it with no flush sent between, it writes the time to
CUTFILE, kills the PID in PIDFILE with SIGKILL and writes the time again, as
vm.sh does for a cut; a flush sent first starts the wait over. After LIMIT
seconds it does the same, and says the cut came as drawn.
"""

import os
import re
import signal
import sys
import time

NCQ = re.compile(r"process_ncq_command ahci\([^)]*\)\[(\d+)\]\[tag:(\d+)\]: NCQ op 0x([0-9a-f]+) on sectors \[(\d+),(\d+)\]")
FIN = re.compile(r"ncq_finish ahci\([^)]*\)\[(\d+)\]\[tag:(\d+)\]")
CMD = re.compile(r"ide_bus_exec_cmd .*cmd 0x([0-9a-f]+)")


def main():
    trace, pidfile, cutfile, limit = sys.argv[1], sys.argv[2], sys.argv[3], float(sys.argv[4])
    lo, hi, least = (int(x) for x in (sys.argv[5:8] if len(sys.argv) > 7 else (6178000, 6304000, 64)))
    t0 = time.time()
    with open(pidfile) as f:
        pid = int(f.read().split()[0])
    tags, big, why = {}, None, None
    with open(trace, errors="replace") as f:
        f.seek(0, 2)
        buf = ""
        while time.time() - t0 < limit and why is None:
            chunk = f.read()
            if not chunk:
                time.sleep(0.0002)
                continue
            buf += chunk
            *lines, buf = buf.split("\n")
            for line in lines:
                m = NCQ.search(line)
                if m:
                    tags[(m[1], m[2])] = (int(m[3], 16), int(m[4]), int(m[5]) - int(m[4]) + 1)
                    continue
                m = FIN.search(line)
                if m:
                    c = tags.pop((m[1], m[2]), None)
                    if not c or c[0] != 0x61:
                        continue
                    if big is None and lo <= c[1] < hi and c[2] >= least:
                        big = c
                    elif big is not None:
                        why = (f"a write of {big[2]} sectors at {big[1]} done, then one of {c[2]} sectors at {c[1]}, "
                               "no flush sent between")
                        break
                    continue
                m = CMD.search(line)
                if m and int(m[1], 16) in (0xE7, 0xEA):
                    big = None
    with open(cutfile, "w") as out:
        out.write(f"{time.time():.9f}\n")
        try:
            os.kill(pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        out.write(f"{time.time():.9f}\n")
    print(f"aimed at NTFS's log: {why}, killed {time.time() - t0:.3f} s into the wait" if why
          else f"aimed at NTFS's log: no such pair in {limit:.0f} s, the cut came then")


if __name__ == "__main__":
    main()
