#!/usr/bin/env python3
"""The guest's clock less the host's (hunt-sync-disk, vm.sh): the closest of
30 round trips over one SSH session, a python in the guest answering each
line with its time.time() and time.monotonic(); the guest's clocks read
within half that round trip of the midpoint. argv: the ssh command's arguments."""
import subprocess
import sys
import time

GUEST = "python3 -u -c 'import sys, time; [print(repr(time.time()), repr(time.monotonic()), flush=True) for _ in sys.stdin]'"
p = subprocess.Popen(["ssh", *sys.argv[1:], GUEST], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, bufsize=1)
best = None
try:
    for _ in range(30):
        t0 = time.time()
        p.stdin.write("x\n")
        p.stdin.flush()
        g, m = map(float, p.stdout.readline().split())
        t1 = time.time()
        if best is None or t1 - t0 < best[0]:
            best = (t1 - t0, g - (t0 + t1) / 2, m - (t0 + t1) / 2)
finally:
    p.stdin.close()
    p.wait(timeout=20)
print(f"guest less host {best[1] * 1000:.2f} ms, round trip {best[0] * 1000:.2f} ms; the guest's monotonic clock less the host's {best[2]:.6f} s")
