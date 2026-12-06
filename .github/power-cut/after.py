#!/usr/bin/env python3
"""hunt (never a pull request): the disk as of the log's last flush, and
the first K whole writes logged after that flush, in the log's order:
which of the writes the guest had in flight at the cut puts back what a
plain disk lost and a lost one did not.

    after.py LOG SOCKET K
"""

import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import replay  # noqa: E402


def main():
    log, sock, k = sys.argv[1], sys.argv[2], int(sys.argv[3])
    nbd = replay.Nbd(sock)
    _, es, holes, cut, end = replay.plan(log, nbd.size // replay.SECTOR, "flush")
    later = [e for e in es[end:] if not e[3] & (replay.FLUSH | replay.DISCARD) and e[2]]
    fd = os.open(log, os.O_RDONLY)
    for at, sector, n, flags in es[:end] + later[:k]:
        if flags & (replay.FLUSH | replay.DISCARD) or not n:
            continue
        at, left, offset = (at + 1) * replay.SECTOR, n * replay.SECTOR, sector * replay.SECTOR
        while left:
            chunk = os.pread(fd, min(left, 8 << 20), at)
            nbd.command(replay.NBD_CMD_WRITE, offset, chunk)
            at, offset, left = at + len(chunk), offset + len(chunk), left - len(chunk)
    os.close(fd)
    nbd.close()
    w = later[min(k, len(later)) - 1] if later and k else None
    print(f"AFTER {min(k, len(later))} of the {len(later)} whole writes after the last flush (entry {end}) replayed"
          + (f", the last {w[2]} sectors at disk sector {w[1]}" if w else ""))


if __name__ == "__main__":
    main()
