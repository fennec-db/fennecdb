#!/usr/bin/env python3
"""A disk whose write cache was lost: the writes QEMU's blklogwrites logged,
replayed up to the last flush its log holds whole.

    replay.py LOG SOCKET [--served] [--upto flush|all]

LOG is the log blklogwrites kept beside the guest's disk from its start
(dm-log-writes' format: a superblock, then an entry a sector, each followed
by the data it wrote). SOCKET is qemu-nbd's, serving an overlay on the disk
as it was when the log began. The whole writes before the last whole flush
entry are written to it, in the order the log holds them, and those after
it are dropped: a disk that honours flushes and loses its volatile cache at
a power cut may come back so. It is one such disk and not the worst of
them ("What a pass does not show", below). `--served`: the log was written
through a server that takes an entry whole or not at all, and only then is
a place never written walked past. The standard library alone.

The log's order (block/blklogwrites.c, `blk_log_writes_co_log` and
`blk_log_writes_co_do_log`, the same from QEMU 8.2 to 10.2): a request does
its write or its flush on the disk first; then it takes its entry's place in
the log, the next sector and the next number, under the driver's lock; then
it writes the entry there, header and data as one write, which yields; a
flush then writes the superblock with the count of places taken by then;
and only then is the guest answered. So a write the guest saw complete
before it asked for a flush is before that flush in the log, whole, and a
flush the guest saw complete is in the log whole. Neither need be before
the first place that is not whole: an entry still on its way to the log
leaves zeros where its header goes, and a flush that took a later place
meanwhile is written, counted and answered beyond it. A walk that stops at
the first such place rebuilds a disk older than a flush the guest saw
complete -- an acknowledged write gone, by the rig's doing
(docs/design/durability.md, "A place taken and not yet written").

What a pass does not show. The disk rebuilt is no older than a flush the
guest saw complete, and it may be newer than any: a flush's entry is whole
in the log before its superblock is written and before the guest is
answered, so the last whole flush need not have been answered; and a
write's place is before a flush's wherever its request on the disk returned
before the flush's did, asked for before it or not. So a write a server
answered before its fdatasync returned is on this disk whenever any flush's
entry follows its own, which under a load flushing every few milliseconds
is nearly always: a check that passes here does not show the server waited
for its fsync. What it holds is the other direction -- an answered write
that no whole flush follows in the log fails it -- and the file system's
and the server's recovery from a disk without its unflushed tail.

So the walk goes on past a place never written, where the next entry's
place is beyond doubt (`--served`, below). An entry's header reaches the
log before its data or with it -- a file's `pwritev` in the buffers' order,
a server's one write -- so a place holds a header or nothing of its entry,
and the first sector after it that holds a byte is the next written entry's
header. Every sector the walk takes for a header must be one as
blklogwrites writes it (`header`), within the disk, and the chain from it
must hold to the log's end: an entry's end, or a last entry the kill cut
short, which is dropped.
Anything else -- a sector that is neither a header nor zeros where one is
due, a place never written further from the end than requests can be in
flight, more of them than a queue holds, a count far past the entries -- is
a log this script cannot place every entry of. It says so (`REPLAY could
not rebuild ...`) and replays nothing: the rig's failure, never the
server's, and never a disk rebuilt on a guess.

The writes left out are those whose places hold nothing: each was still on
its way to the log when QEMU was killed, so the guest never saw it complete
and no flush it asked for covered it. A write after the last whole flush is
dropped as before, whole or not.

What no walk can see is an entry whose header is in the log and whose data
is not all there, with entries after it already written: its zeros read as
data. A file blklogwrites writes itself can hold one -- `kill -9` stops the
`pwritev` between two pages -- and likeliest where it holds a place never
written too: the megabytes in flight at the kill make both. So the Linux
rig hands blklogwrites a log behind a server of its own, which takes an
entry whole or not at all (.github/linux-power-cut/vm.sh, `log_server`),
and says so here (`--served`): there a header in the log has its data, and
a place never written is walked past. Such a log is as long as its export,
and ends where its bytes do. Not told so -- Windows' rig, whose log is
still a file -- the script takes a place never written with a flush whole
beyond it for a log it cannot place, and refuses it in the same words:
stopping at the place rebuilds a disk older than a flush the guest may
have seen complete, and walking on replayed a torn megabyte's zeros under
that flush (3 of 380 kills of a qemu-storage-daemon logging to a file;
durability.md). With no flush beyond the place nothing beyond it is
replayed, and the disk is the one the walk always rebuilt. A torn entry
with no such place before it reads as whole wherever the log is a file,
and is replayed as the zeros it reads as: not covered.

Discards are dropped: QEMU passes none down here (the drive's `discard` is
`ignore`), and a discarded range may read back as it was.
"""

import argparse
import errno
import os
import socket
import struct
import sys

MAGIC = 0x6A736677736872
SECTOR = 512
# How many requests can be in flight at a kill: a disk queue's depth, AHCI's
# 32 and virtio-blk's 256 per queue, of which the Linux guest's -smp 4 may
# run 4 (1 024 in all). Only those can have a place in the log and no entry
# there, so the superblock's count is at most this many past the whole
# entries, there are at most this many places never written, and none is
# further than this many entries from the log's end. A log past any of the
# three lost an entry QEMU failed to log (run 43010736756: its guest saw
# EIO, and 30 050 entries followed the place): not a write in flight, and
# nothing this script can call a disk as of a flush.
IN_FLIGHT = 1024
FLUSH, FUA, DISCARD, MARK = 1, 2, 4, 8
# The entries a run's log of the replay lists, from the log's end back: what
# a failed check is read from (the log itself is gigabytes, and not kept).
LISTED = 48

NBD_REQUEST = 0x25609513
NBD_REPLY = 0x67446698
NBD_CMD_WRITE, NBD_CMD_DISC, NBD_CMD_FLUSH = 1, 2, 3


class Unreadable(Exception):
    """A log the walk cannot place every entry of: the rig's failure."""


def header(b, disk=None):
    """The entry whose header the sector `b` is, as (disk sector, sectors,
    flags), or None. Held to what blklogwrites writes and nothing wider: a
    write or a discard of at least a sector, or a flush of none at sector 0;
    no other flag, no `data_len`, zeros to the sector's end; and within the
    disk, where its size in sectors is given."""
    if len(b) < SECTOR or b[32:SECTOR].count(0) != SECTOR - 32:
        return None
    sector, n, flags, data_len = struct.unpack("<QQQQ", b[:32])
    if data_len:
        return None
    if flags == FLUSH:
        return (0, 0, FLUSH) if sector == 0 and n == 0 else None
    if flags not in (0, DISCARD) or n == 0:
        return None
    if disk is not None and sector + n > disk:
        return None
    return sector, n, flags


def written_from(fd, at, end):
    """The first sector from `at` on that holds a byte, or `end`: where a
    log goes on after a place never written. What was never written is
    skipped by the file system's own map where it keeps one (SEEK_DATA), and
    read through where it does not."""
    pos, stop = at * SECTOR, end * SECTOR
    while pos < stop:
        try:
            pos = os.lseek(fd, pos, os.SEEK_DATA)
        except OSError as e:
            if e.errno == errno.ENXIO:
                return end
        pos -= pos % SECTOR
        if pos >= stop:
            return end
        chunk = os.pread(fd, min(1 << 20, stop - pos), pos)
        if not chunk:
            return end
        rest = chunk.lstrip(b"\0")
        if rest:
            return (pos + len(chunk) - len(rest)) // SECTOR
        pos += len(chunk)
    return end


def scan(path, disk=None):
    """What a log holds: its superblock's count (None where no superblock
    was written -- no flush ever came), its whole entries in the log's order
    as (sector of the entry, disk sector, sectors, flags), the places taken
    and never written as (sector, sectors of zeros, entries before it), and
    the last entry where the log ends inside it. `Unreadable` where an
    entry's place is in doubt."""
    fd = os.open(path, os.O_RDONLY)
    try:
        sb = os.pread(fd, SECTOR, 0)
        if len(sb) < 28:
            return None, [], [], None
        magic, version, nr, size = struct.unpack("<QQQI", sb[:28])
        if magic != MAGIC:
            # No flush ever came: the superblock is written at the first.
            return None, [], [], None
        if version != 1 or size != SECTOR:
            raise Unreadable(f"a log of version {version}, sectors of {size}: not this script's")
        end = os.fstat(fd).st_size // SECTOR
        entries, holes, cut = [], [], None
        at = 1
        while at < end:
            b = os.pread(fd, SECTOR, at * SECTOR)
            h = header(b, disk)
            if h:
                sector, n, flags = h
                span = 1 + (n if flags == 0 else 0)
                if at + span > end:
                    # The kill stopped this entry's write: nothing can
                    # follow what the log ends inside.
                    cut = (at, sector, n, flags)
                    break
                entries.append((at, sector, n, flags))
                at += span
            elif b.count(0) == len(b):
                on = written_from(fd, at, end)
                if on < end:
                    holes.append((at, on - at, len(entries)))
                at = on
            else:
                raise Unreadable(
                    f"sector {at} of the log, where entry {len(entries) + len(holes) + 1} or a later one begins, "
                    "is neither a header blklogwrites writes nor zeros"
                )
        return nr, entries, holes, cut
    finally:
        os.close(fd)


def plan(path, disk=None, upto="flush", served=False):
    """`scan`, held to what a kill can leave, and what of it is replayed:
    (count, entries, holes, cut, the index the replay ends before).
    `served`: the log's writer took each entry whole or not at all, so the
    entries beyond a place never written have their data."""
    nr, es, holes, cut = scan(path, disk)
    if nr is not None and nr > len(es) + IN_FLIGHT:
        at = holes[0][2] if holes else len(es)
        raise Unreadable(
            f"the log breaks off at entry {at}, holds {len(es)} whole, and its superblock counted {nr}: "
            "a write the log did not take"
        )
    if len(holes) > IN_FLIGHT:
        raise Unreadable(f"{len(holes)} places in the log taken and never written, more than requests can be in flight")
    if holes and len(es) - holes[0][2] > IN_FLIGHT:
        raise Unreadable(
            f"the place of entry {holes[0][2] + 1} was never written and {len(es) - holes[0][2]} entries follow it: "
            "no write in flight at the kill, a write the log did not take"
        )
    if upto == "all":
        end = len(es)
    else:
        end = max((i for i, e in enumerate(es) if e[3] & FLUSH), default=-1) + 1
    if holes and not served and end > holes[0][2]:
        # A replay that ends before the place takes nothing beyond it: the
        # disk is the one the walk that stopped there rebuilt.
        at, _, before = holes[0]
        beyond = "a flush is among the" if upto != "all" else "--upto all asks for the"
        raise Unreadable(
            f"the place of entry {before + 1}, sector {at} of the log, was never written and {beyond} "
            f"{len(es) - before} entries beyond it, in a log not said to be served whole (--served): a write among "
            "them may hold its header and not all its data, zeros that read as data"
        )
    return nr, es, holes, cut, end


class Nbd:
    """qemu-nbd's newstyle handshake and simple replies: enough to write."""

    def __init__(self, path):
        self.s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.s.connect(path)
        hello = self.recv(18)
        if hello[:8] != b"NBDMAGIC" or hello[8:16] != b"IHAVEOPT":
            raise SystemExit(f"not a newstyle NBD server: {hello!r}")
        (hflags,) = struct.unpack(">H", hello[16:18])
        no_zeroes = hflags & 2
        self.s.sendall(struct.pack(">I", 1 | no_zeroes))
        # NBD_OPT_EXPORT_NAME, qemu-nbd's default export: the empty name.
        self.s.sendall(b"IHAVEOPT" + struct.pack(">II", 1, 0))
        reply = self.recv(10 if no_zeroes else 134)
        self.size, _ = struct.unpack(">QH", reply[:10])
        self.handle = 0

    def recv(self, n):
        b = b""
        while len(b) < n:
            c = self.s.recv(n - len(b))
            if not c:
                raise SystemExit("the NBD server closed the connection")
            b += c
        return b

    def command(self, kind, offset=0, data=b""):
        self.handle += 1
        self.s.sendall(struct.pack(">IHHQQI", NBD_REQUEST, 0, kind, self.handle, offset, len(data)) + data)
        magic, error, handle = struct.unpack(">IIQ", self.recv(16))
        if magic != NBD_REPLY or handle != self.handle or error:
            raise SystemExit(f"NBD command {kind} at {offset} failed: error {error}")

    def close(self):
        self.command(NBD_CMD_FLUSH)
        self.s.sendall(struct.pack(">IHHQQI", NBD_REQUEST, 0, NBD_CMD_DISC, 0, 0, 0))
        self.s.close()


def summary(nr, es, holes, cut, end):
    """The line a run's summary keeps. A log whose every entry is whole
    reads as it always did; one that ends inside its last entry no longer
    counts that entry, nor its write among the dropped (the walk as it was
    took a header for an entry, its data there or not)."""
    writes = lambda xs: [e for e in xs if not e[3] & DISCARD and e[2]]
    kept, dropped = writes(es[:end]), writes(es[end:])
    flushes = sum(1 for e in es if e[3] & FLUSH)
    discards = sum(1 for e in es if e[3] & DISCARD)
    mb = lambda xs: sum(e[2] for e in xs) * SECTOR / 1e6
    line = (
        f"REPLAY {len(es)} entries whole in the log (its superblock counted {nr}), {flushes} flushes; "
        f"{len(kept)} writes ({mb(kept):.1f} MB) up to the last flush replayed, "
        f"{len(dropped)} writes ({mb(dropped):.1f} MB) after it dropped, {discards} discards"
    )
    if holes:
        first = holes[0][2]
        line += (
            f"; places taken and never written: {len(holes)}, the first entry {first + 1}'s; "
            f"whole entries beyond it: {len(es) - first}, flushes among them: {sum(1 for e in es[first:] if e[3] & FLUSH)}"
        )
    return line


def listing(es, holes, cut, end):
    """The log's last entries and every place never written, a line each:
    what tells a write the guest was answered for from one it was not."""
    items = [(e[0], i, e) for i, e in enumerate(es)] + [(h[0], None, h) for h in holes]
    items.sort(key=lambda x: x[0])
    first = holes[0][2] if holes else len(es)
    out = []
    for k, (at, i, x) in enumerate(items):
        if i is None:
            out.append(f"TAIL log sector {at}: a place taken and never written, {x[1]} sectors of zeros")
            continue
        if k < len(items) - LISTED:
            continue
        _, sector, n, flags = x
        # Past a place never written an entry's number is not known: each
        # place stands for one entry or more.
        name = f"entry {i + 1}" if i < first else "an entry"
        if flags & FLUSH:
            out.append(f"TAIL log sector {at}: {name}, a flush" + (": the last, the replay ends here" if i == end - 1 else ""))
        elif flags & DISCARD:
            out.append(f"TAIL log sector {at}: {name}, a discard of {n} sectors at disk sector {sector}, dropped")
        else:
            out.append(f"TAIL log sector {at}: {name}, a write of {n} sectors at disk sector {sector}, {'replayed' if i < end else 'dropped'}")
    if cut:
        out.append(f"TAIL log sector {cut[0]}: the log ends inside this entry, {cut[2]} sectors at disk sector {cut[1]}: dropped")
    return out


def arguments(argv):
    p = argparse.ArgumentParser(prog="replay.py", description="A write log of blklogwrites replayed up to its last whole flush.")
    p.add_argument("log", help="the log blklogwrites kept")
    p.add_argument("socket", help="qemu-nbd's socket, serving the disk to rebuild")
    p.add_argument(
        "--served",
        action="store_true",
        help="the log was written through a server that takes an entry whole or not at all: "
        "a place never written is walked past, not refused",
    )
    p.add_argument("--upto", choices=("flush", "all"), default="flush", help="where the replay ends: the last whole flush, or the last whole entry")
    return p.parse_args(argv)


def main():
    args = arguments(sys.argv[1:])
    log, sock, upto = args.log, args.socket, args.upto
    nbd = Nbd(sock)
    try:
        nr, es, holes, cut, end = plan(log, nbd.size // SECTOR, upto, args.served)
    except Unreadable as e:
        # On stdout, where the run's log of the replay is kept, and the
        # step fails: no disk is rebuilt from a log read on a guess.
        print(f"REPLAY could not rebuild the disk as of its last flush: {e}; the rig's failure, not the server's; nothing replayed")
        nbd.s.close()
        sys.exit(1)
    print(summary(nr, es, holes, cut, end))
    for line in listing(es, holes, cut, end):
        print(line)
    fd = os.open(log, os.O_RDONLY)
    for at, sector, n, flags in es[:end]:
        if flags & DISCARD or not n:
            continue
        at, left, offset = (at + 1) * SECTOR, n * SECTOR, sector * SECTOR
        while left:
            chunk = os.pread(fd, min(left, 8 << 20), at)
            if not chunk:
                raise SystemExit(f"the log ends inside the entry at byte {at}")
            nbd.command(NBD_CMD_WRITE, offset, chunk)
            at += len(chunk)
            offset += len(chunk)
            left -= len(chunk)
    os.close(fd)
    nbd.close()
    print("REPLAY done")


if __name__ == "__main__":
    main()
