#!/usr/bin/env python3
"""hunt-windows-loss: waits for the next compact the load is answered --
an `ack` of op `k` appended to the cut's events after this starts -- then
`ms` more, and returns, for vm.sh to cut; at most `limit` seconds. Says
what it waited for."""
import sys
import time

path, ms, limit = sys.argv[1], int(sys.argv[2]), float(sys.argv[3])
t0 = time.time()
with open(path) as f:
    f.seek(0, 2)
    buf = ""
    while time.time() - t0 < limit:
        chunk = f.read()
        if not chunk:
            time.sleep(0.001)
            continue
        buf += chunk
        *lines, buf = buf.split("\n")
        for line in lines:
            if '"ev": "ack"' in line and '"op": "k"' in line:
                seen = time.time()
                time.sleep(ms / 1000)
                print(f"a compact answered {seen - t0:.3f} s into the wait, the cut {ms} ms after it")
                sys.exit(0)
print(f"no compact answered in {limit:.0f} s: the cut as drawn")
