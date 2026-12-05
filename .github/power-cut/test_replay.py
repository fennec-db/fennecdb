#!/usr/bin/env python3
"""The replay of a write log held to what it must rebuild (replay.py), over
logs written here in blklogwrites' format.

    python3 .github/power-cut/test_replay.py

A place taken and never written -- zeros where a megabyte's entry was on its
way to the log when QEMU was killed -- with a small write and a flush whole
beyond it: the walk that stopped at the first place not whole (`old_walk`,
replay.py's as it was through run 47445368404) rebuilds the disk as of the
flush before, and the replay now reaches the one beyond, leaving out only
the write that never came. Two such places; one at the log's very end; a
write whole beyond one and no flush after it, which stays dropped; a log
that ends inside its last entry. A data sector that reads as a header,
inside an entry and where the walk would have to guess. A log whose every
entry is whole is replayed as it always was, its summary line and the bytes
on the disk the same, over logs drawn at random. And what the walk refuses,
in words that name the rig: a sector that is neither a header nor zeros
where one is due, a place never written far from the log's end, a count far
past the entries -- and a place never written with a flush beyond it in a
log its caller does not say was served whole (`--served`), a file QEMU
wrote itself, where an entry beyond the place may be a header and part of
its data: walked past, a megabyte's zeros went onto the disk under that
flush. Last, what a pass on the rebuilt disk does not show: a write under a
flush nothing says was answered is replayed. The standard library alone:
ci.yml's fmt job runs it.
"""

import contextlib
import io
import os
import random
import socket
import struct
import sys
import tempfile
import threading
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import replay  # noqa: E402

S = replay.SECTOR
DISK = 4096  # sectors
BLANK = 0xEE  # what the disk holds where nothing was replayed


def superblock(nr):
    return struct.pack("<QQQI", replay.MAGIC, 1, nr, S).ljust(S, b"\0")


def head(sector, n, flags):
    return struct.pack("<QQQQ", sector, n, flags, 0).ljust(S, b"\0")


def data(tag, n):
    """`n` sectors no one would take for a header or for zeros."""
    return bytes([tag]) * (n * S)


def write(sector, n, tag):
    return head(sector, n, 0) + data(tag, n)


FLUSH = head(0, 0, replay.FLUSH)


def never(n):
    """Where an entry of a header and `n - 1` sectors took its place and
    wrote nothing."""
    return bytes(n * S)


def old_walk(path):
    """replay.py's walk and choice as they were before this test: to the
    first entry that is not whole, then up to the last flush. Returns the
    superblock's count, the entries and the index the replay ends before."""
    with open(path, "rb") as f:
        sb = f.read(512)
        magic, version, nr, size = struct.unpack("<QQQI", sb[:28])
        assert magic == replay.MAGIC
        out = []
        at = 1
        while True:
            f.seek(at * size)
            h = f.read(32)
            if len(h) < 32:
                break
            sector, n, flags, _ = struct.unpack("<QQQQ", h)
            if flags & ~15 or (flags == 0 and n == 0):
                break
            out.append((at, sector, n, flags))
            at += 1 + (0 if flags & 4 else n)
    flushes = [i for i, e in enumerate(out) if e[3] & 1]
    return nr, out, flushes[-1] + 1 if flushes else 0


def old_line(nr, es, end):
    kept = [e for e in es[:end] if not e[3] & 4 and e[2]]
    dropped = [e for e in es[end:] if not e[3] & 4 and e[2]]
    mb = lambda xs: sum(e[2] for e in xs) * 512 / 1e6
    return (
        f"REPLAY {len(es)} entries whole in the log (its superblock counted {nr}), {sum(1 for e in es if e[3] & 1)} flushes; "
        f"{len(kept)} writes ({mb(kept):.1f} MB) up to the last flush replayed, "
        f"{len(dropped)} writes ({mb(dropped):.1f} MB) after it dropped, {sum(1 for e in es if e[3] & 4)} discards"
    )


class Disk(threading.Thread):
    """qemu-nbd as replay.py speaks to it, over a disk of `BLANK`."""

    def __init__(self, path):
        super().__init__(daemon=True)
        self.disk = bytearray([BLANK]) * (DISK * S)
        self.flushed = False
        self.listener = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.listener.bind(path)
        self.listener.listen(1)
        self.start()

    def run(self):
        c, _ = self.listener.accept()

        def recv(n):
            b = b""
            while len(b) < n:
                part = c.recv(n - len(b))
                if not part:
                    raise ConnectionError
                b += part
            return b

        try:
            c.sendall(b"NBDMAGIC" + b"IHAVEOPT" + struct.pack(">H", 3))
            recv(4)
            _, _, length = struct.unpack(">8sII", recv(16))
            recv(length)
            c.sendall(struct.pack(">QH", len(self.disk), 1))
            while True:
                _, _, kind, handle, offset, length = struct.unpack(">IHHQQI", recv(28))
                if kind == replay.NBD_CMD_DISC:
                    break
                if kind == replay.NBD_CMD_WRITE:
                    self.disk[offset : offset + length] = recv(length)
                if kind == replay.NBD_CMD_FLUSH:
                    self.flushed = True
                c.sendall(struct.pack(">IIQ", replay.NBD_REPLY, 0, handle))
        except ConnectionError:
            pass
        c.close()
        self.listener.close()


class Replay(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.addCleanup(self.dir.cleanup)
        self.n = 0

    def log(self, *parts, nr=None):
        """A log of `parts` after a superblock counting `nr` entries (the
        parts that are entries, unless named)."""
        if nr is None:
            nr = len(parts)
        self.n += 1
        path = os.path.join(self.dir.name, f"log-{self.n}.bin")
        with open(path, "wb") as f:
            f.write(superblock(nr) + b"".join(parts))
        return path

    def run_replay(self, path, served=False):
        """replay.py's `main` over `path`, told the log was served whole or
        not: (its output, the disk after, its exit status)."""
        sock = os.path.join(self.dir.name, f"nbd-{self.n}-{random.random()}.sock")
        disk = Disk(sock)
        out, status = io.StringIO(), 0
        argv = sys.argv
        sys.argv = ["replay.py", path, sock] + (["--served"] if served else [])
        try:
            with contextlib.redirect_stdout(out):
                replay.main()
        except SystemExit as e:
            status = e.code
        finally:
            sys.argv = argv
        disk.join(10)
        return out.getvalue(), bytes(disk.disk), status

    def held(self, disk, sector, n):
        """The byte every one of `n` sectors at `sector` holds."""
        got = set(disk[sector * S : (sector + n) * S])
        self.assertEqual(len(got), 1, f"sectors {sector} to {sector + n} hold {sorted(got)}")
        return got.pop()

    def test_a_flush_beyond_a_place_never_written_is_reached(self):
        # Run 47445368404's fourth cut as the count reads: 4 entries whole,
        # a megabyte's place taken and nothing there, then the sync log's
        # write and its flush, which the guest saw complete -- the
        # superblock counts them, 7.
        path = self.log(
            write(8, 8, 1), FLUSH, write(64, 16, 2), write(512, 2048, 3),
            never(1 + 2048),
            write(100, 16, 5), FLUSH,
            nr=7,
        )
        nr, es, end = old_walk(path)
        self.assertEqual((nr, len(es), end), (7, 4, 2), "the walk as it was stops at the place and drops the flush beyond it")
        out, disk, status = self.run_replay(path, served=True)
        self.assertEqual(status, 0, out)
        self.assertEqual(self.held(disk, 8, 8), 1)
        self.assertEqual(self.held(disk, 64, 16), 2)
        self.assertEqual(self.held(disk, 512, 2048), 3)
        self.assertEqual(self.held(disk, 100, 16), 5, "the write the guest was answered for, beyond the place")
        self.assertIn(
            "REPLAY 6 entries whole in the log (its superblock counted 7), 2 flushes; "
            "4 writes (1.1 MB) up to the last flush replayed, 0 writes (0.0 MB) after it dropped, 0 discards; "
            "places taken and never written: 1, the first entry 5's; whole entries beyond it: 2, flushes among them: 1",
            out,
        )
        self.assertIn("TAIL log sector 2077: a place taken and never written, 2049 sectors of zeros", out)
        self.assertIn("TAIL log sector 4143: an entry, a flush: the last, the replay ends here", out)
        self.assertTrue(out.rstrip().endswith("REPLAY done"), out)

    def test_two_places_never_written(self):
        path = self.log(
            write(8, 8, 1), FLUSH,
            never(1 + 1024),
            write(64, 8, 2),
            never(1 + 2560),
            write(128, 8, 3), FLUSH,
            write(256, 8, 4),
            nr=8,
        )
        out, disk, status = self.run_replay(path, served=True)
        self.assertEqual(status, 0, out)
        self.assertEqual([self.held(disk, s, 8) for s in (8, 64, 128)], [1, 2, 3])
        self.assertEqual(self.held(disk, 256, 8), BLANK, "a write after the last flush is dropped, whole as it is")
        self.assertIn("3 writes (0.0 MB) up to the last flush replayed, 1 writes (0.0 MB) after it dropped", out)
        self.assertIn("places taken and never written: 2, the first entry 3's; whole entries beyond it: 4, flushes among them: 1", out)

    def test_a_place_never_written_at_the_very_end(self):
        # The file ends where the last whole entry does, or runs on in
        # zeros: either way nothing is beyond the place, and the log reads
        # as one that simply ended.
        for tail in (b"", never(1 + 2048)):
            path = self.log(write(8, 8, 1), FLUSH, write(64, 8, 2), tail, nr=4)
            nr, es, holes, cut, end = replay.plan(path, DISK)
            self.assertEqual((len(es), holes, cut, end), (3, [], None, 2))
            out, disk, status = self.run_replay(path)
            self.assertEqual(status, 0, out)
            self.assertEqual(self.held(disk, 8, 8), 1)
            self.assertEqual(self.held(disk, 64, 8), BLANK)
            self.assertEqual(out.splitlines()[0], old_line(*old_walk(path)))

    def test_a_write_beyond_a_place_and_no_flush_after_it_is_dropped(self):
        # Nothing is replayed that no flush covers: the write beyond the
        # place is whole, and after the last flush.
        path = self.log(write(8, 8, 1), FLUSH, never(1 + 1024), write(64, 8, 2), nr=4)
        out, disk, status = self.run_replay(path, served=True)
        self.assertEqual(status, 0, out)
        self.assertEqual(self.held(disk, 8, 8), 1)
        self.assertEqual(self.held(disk, 64, 8), BLANK)
        self.assertIn("whole entries beyond it: 1, flushes among them: 0", out)

    def test_a_place_never_written_is_a_gap_in_the_file_or_zeros_written(self):
        # A sparse file's gap, never written, reads as the zeros of the
        # tests above: the walk skips either.
        path = os.path.join(self.dir.name, "sparse.bin")
        with open(path, "wb") as f:
            f.write(superblock(5) + write(8, 8, 1) + FLUSH)
            f.seek((1 + 8192) * S, os.SEEK_CUR)
            f.write(write(64, 8, 2) + FLUSH)
        nr, es, holes, cut, end = replay.plan(path, DISK, served=True)
        self.assertEqual([(e[1], e[2], e[3]) for e in es], [(8, 8, 0), (0, 0, 1), (64, 8, 0), (0, 0, 1)])
        self.assertEqual(holes, [(11, 8193, 2)])
        self.assertEqual(end, 4)

    def test_the_log_ends_inside_its_last_entry(self):
        # The kill stopped the entry's write: its header is there and not
        # all its data. It is not whole, and nothing follows it.
        whole = write(8, 8, 1) + FLUSH + write(64, 8, 2) + FLUSH
        path = self.log(whole, (write(128, 64, 3))[: 40 * S], nr=5)
        nr, es, holes, cut, end = replay.plan(path, DISK)
        self.assertEqual((len(es), end, cut), (4, 4, (21, 128, 64, 0)))
        out, disk, status = self.run_replay(path)
        self.assertEqual(status, 0, out)
        self.assertEqual(self.held(disk, 128, 64), BLANK)
        self.assertIn("TAIL log sector 21: the log ends inside this entry, 64 sectors at disk sector 128: dropped", out)

    def test_a_data_sector_that_reads_as_a_header(self):
        # Inside an entry the walk never looks: its data may hold a flush's
        # header, a write's, anything.
        tricky = data(7, 2) + FLUSH + head(900, 4, 0) + data(7, 4)
        path = self.log(write(8, 8, 1), head(64, 8, 0) + tricky, FLUSH, write(256, 8, 4), nr=4)
        nr, es, holes, cut, end = replay.plan(path, DISK)
        self.assertEqual([(e[1], e[2], e[3]) for e in es], [(8, 8, 0), (64, 8, 0), (0, 0, 1), (256, 8, 0)])
        out, disk, status = self.run_replay(path)
        self.assertEqual(status, 0, out)
        self.assertEqual(disk[64 * S : 72 * S], tricky)
        self.assertEqual(self.held(disk, 900, 4), BLANK)
        self.assertEqual(out.splitlines()[0], old_line(*old_walk(path)))

    def test_a_guess_beyond_a_place_is_refused(self):
        # Beyond a place never written the first sector holding a byte must
        # be a header and the chain from it must hold to the log's end. One
        # that reads as a header and leads to what is none is a log this
        # script cannot place: no disk is rebuilt from it, served whole or
        # not. What the chain cannot refuse is a place holding data and no
        # header, one sector of it reading as a header whose chain holds:
        # that no log holds one stands on the order an entry reaches it in,
        # its header before its data or with it (a file's `pwritev`, the
        # server's one write), not on the chain.
        path = self.log(
            write(8, 8, 1), FLUSH, never(1 + 64),
            head(900, 4, 0) + data(7, 4) + data(9, 3) + FLUSH,
            nr=5,
        )
        with self.assertRaises(replay.Unreadable) as e:
            replay.plan(path, DISK, served=True)
        self.assertIn("is neither a header blklogwrites writes nor zeros", str(e.exception))
        out, disk, status = self.run_replay(path, served=True)
        self.assertEqual(status, 1)
        self.assertIn("REPLAY could not rebuild the disk as of its last flush: sector 81 of the log", out)
        self.assertIn("the rig's failure, not the server's; nothing replayed", out)
        self.assertNotIn("REPLAY done", out)
        self.assertEqual(set(disk), {BLANK}, "nothing is replayed from a log read on a guess")

    def test_a_place_never_written_in_a_log_not_served_whole_is_refused(self):
        # A file QEMU wrote itself (Windows' rig): `kill -9` stops an
        # entry's `pwritev` between two pages, so an entry beyond a place
        # never written may be its header, a quarter of its megabyte and
        # zeros, with a write and a flush whole beyond it. Walked past the
        # place, 1 792 sectors of zeros no one wrote went onto the disk
        # under that flush; the walk as it was stopped at the place, a disk
        # older than a flush the guest may have seen complete. Neither is
        # a disk as of a flush: refused, in the rig's words.
        torn = head(500, 2048, 0) + data(6, 256) + bytes(1792 * S)
        path = self.log(write(8, 8, 1), FLUSH, never(1 + 2048), torn, write(300, 4, 3), FLUSH, nr=6)
        self.assertEqual(old_walk(path)[1:], ([(1, 8, 8, 0), (10, 0, 0, 1)], 2))
        with self.assertRaises(replay.Unreadable) as e:
            replay.plan(path, DISK)
        self.assertIn(
            "the place of entry 3, sector 11 of the log, was never written and a flush is among the 3 entries beyond it",
            str(e.exception),
        )
        out, disk, status = self.run_replay(path)
        self.assertEqual(status, 1)
        self.assertIn(
            "REPLAY could not rebuild the disk as of its last flush: the place of entry 3, sector 11 of the log, "
            "was never written and a flush is among the 3 entries beyond it, in a log not said to be served whole (--served)",
            out,
        )
        self.assertIn("the rig's failure, not the server's; nothing replayed", out)
        self.assertNotIn("REPLAY done", out)
        self.assertEqual(set(disk), {BLANK}, "no zeros onto the disk, and no disk short of the flush either")
        # What the word stands for: said of this log it would be false, and
        # the zeros would go out -- the server takes an entry whole or not
        # at all, so no log of its holds this one.
        out, disk, status = self.run_replay(path, served=True)
        self.assertEqual(status, 0, out)
        self.assertEqual(self.held(disk, 756, 1792), 0)
        # The plainest such log, every entry beyond the place whole, is
        # refused too: from the file alone it cannot be told from the one
        # above.
        path = self.log(write(8, 8, 1), FLUSH, never(1 + 1024), write(64, 8, 2), FLUSH, nr=5)
        out, disk, status = self.run_replay(path)
        self.assertEqual(status, 1)
        self.assertIn("the place of entry 3, sector 11 of the log, was never written and a flush is among the 2 entries beyond it", out)
        self.assertEqual(set(disk), {BLANK})

    def test_a_place_and_no_flush_beyond_it_needs_no_word(self):
        # No flush beyond the place: nothing beyond it is replayed whoever
        # wrote the log, torn or whole, and the disk is the one the walk
        # that stopped at the place rebuilt. A write whole beyond it; and
        # only the entry the log ends inside, where the line is the old one
        # too.
        beyond = self.log(write(8, 8, 1), FLUSH, write(64, 8, 2), never(1 + 1024), write(128, 64, 3), nr=5)
        # Asked for every whole entry, the replay would take the write
        # beyond the place: refused of a file, as a flush beyond it is.
        with self.assertRaises(replay.Unreadable) as e:
            replay.plan(beyond, DISK, upto="all")
        self.assertIn("--upto all asks for the 1 entries beyond it", str(e.exception))
        self.assertEqual(replay.plan(beyond, DISK, upto="all", served=True)[4], 4)
        inside = self.log(write(8, 8, 1), FLUSH, write(64, 8, 2), never(1 + 1024), write(128, 64, 3)[: 40 * S], nr=5)
        for served in (False, True):
            for path in (beyond, inside):
                nr, es, holes, cut, end = replay.plan(path, DISK, served=served)
                self.assertEqual((holes, end, end), ([(20, 1025, 3)], 2, old_walk(path)[2]))
                out, disk, status = self.run_replay(path, served=served)
                self.assertEqual(status, 0, out)
                self.assertEqual(self.held(disk, 8, 8), 1)
                self.assertEqual(self.held(disk, 64, 8), BLANK)
                self.assertEqual(self.held(disk, 128, 64), BLANK)
            self.assertEqual(replay.plan(inside, DISK, served=served)[3], (1045, 128, 64, 0))
            self.assertTrue(self.run_replay(inside, served=served)[0].startswith(old_line(*old_walk(inside))))

    def test_the_last_whole_flush_need_not_have_been_answered(self):
        # What a pass on the rebuilt disk does not show. A flush's entry is
        # whole in the log before its superblock is written and before the
        # guest is answered: here the superblock still counts 2, the first
        # flush's, and the second flush's entry is there. The write between
        # them is replayed -- a write whose fsync had not returned when the
        # power went. A server that answered for it before its fsync
        # returned passes on this disk; that it waits is not this rig's to
        # show.
        path = self.log(write(8, 8, 1), FLUSH, write(64, 8, 2), FLUSH, nr=2)
        out, disk, status = self.run_replay(path)
        self.assertEqual(status, 0, out)
        self.assertEqual(self.held(disk, 64, 8), 2)
        self.assertIn("REPLAY 4 entries whole in the log (its superblock counted 2), 2 flushes; 2 writes", out)

    def test_the_arguments(self):
        a = replay.arguments(["log.bin", "nbd.sock"])
        self.assertEqual((a.log, a.socket, a.served, a.upto), ("log.bin", "nbd.sock", False, "flush"))
        a = replay.arguments(["log.bin", "nbd.sock", "--served", "--upto", "all"])
        self.assertEqual((a.served, a.upto), (True, "all"))
        with self.assertRaises(SystemExit), contextlib.redirect_stderr(io.StringIO()):
            replay.arguments(["log.bin", "nbd.sock", "all"])

    def test_what_is_no_header(self):
        ok = head(8, 8, 0)
        self.assertEqual(replay.header(ok, DISK), (8, 8, 0))
        self.assertEqual(replay.header(FLUSH, DISK), (0, 0, replay.FLUSH))
        self.assertEqual(replay.header(head(8, 8, replay.DISCARD), DISK), (8, 8, replay.DISCARD))
        for bad, why in (
            (bytes(S), "zeros"),
            (ok[:-1] + b"\1", "a byte after the header"),
            (struct.pack("<QQQQ", 8, 8, 0, 4096).ljust(S, b"\0"), "a data_len, which blklogwrites never writes"),
            (head(8, 0, 0), "a write of no sector"),
            (head(8, 8, replay.FLUSH), "a flush of sectors"),
            (head(8, 8, replay.FUA), "a flag blklogwrites never writes"),
            (head(8, 8, 16), "a flag outside the format"),
            (head(DISK - 4, 8, 0), "a write past the disk's end"),
            (ok[:100], "a sector cut short"),
        ):
            self.assertIsNone(replay.header(bad, DISK), why)
        self.assertEqual(replay.header(head(DISK - 4, 8, 0)), (DISK - 4, 8, 0), "no disk size given, none held to")

    def test_garbage_where_a_header_is_due_is_refused(self):
        path = self.log(write(8, 8, 1), FLUSH, data(9, 4), write(64, 8, 2), FLUSH, nr=5)
        out, disk, status = self.run_replay(path)
        self.assertEqual(status, 1)
        self.assertIn("could not rebuild the disk as of its last flush: sector 11 of the log", out)
        self.assertEqual(set(disk), {BLANK})

    def test_a_place_never_written_far_from_the_end_is_refused(self):
        # Run 43010736756's log: an entry QEMU failed to log, tens of
        # thousands before the end. No write in flight at a kill.
        after = [write(64, 1, 2)] * (replay.IN_FLIGHT + 1)
        path = self.log(write(8, 8, 1), FLUSH, never(1 + 1024), *after, FLUSH, nr=4 + len(after))
        for served in (True, False):
            with self.assertRaises(replay.Unreadable) as e:
                replay.plan(path, DISK, served=served)
            self.assertIn(f"the place of entry 3 was never written and {len(after) + 1} entries follow it: no write in flight", str(e.exception))
        # One fewer, and they can all have been in flight.
        path = self.log(write(8, 8, 1), FLUSH, never(1 + 1024), *after[2:], FLUSH, nr=2 + len(after))
        self.assertEqual(replay.plan(path, DISK, served=True)[4], len(after) + 1)

    def test_a_count_far_past_the_entries_is_refused(self):
        path = self.log(write(8, 8, 1), FLUSH, nr=2 + replay.IN_FLIGHT + 1)
        out, disk, status = self.run_replay(path)
        self.assertEqual(status, 1)
        self.assertIn(
            f"the log breaks off at entry 2, holds 2 whole, and its superblock counted {3 + replay.IN_FLIGHT}: "
            "a write the log did not take; the rig's failure, not the server's; nothing replayed",
            out,
        )
        self.assertEqual(set(disk), {BLANK})
        # Within what can be in flight, it is the log's tail.
        path = self.log(write(8, 8, 1), FLUSH, nr=2 + replay.IN_FLIGHT)
        self.assertEqual(self.run_replay(path)[2], 0)

    def test_no_superblock_no_replay(self):
        # No flush ever came: the superblock is written at the first.
        path = os.path.join(self.dir.name, "none.bin")
        with open(path, "wb") as f:
            f.write(bytes(S) + write(8, 8, 1))
        out, disk, status = self.run_replay(path)
        self.assertEqual(status, 0, out)
        self.assertEqual(set(disk), {BLANK})
        self.assertIn("REPLAY 0 entries whole in the log (its superblock counted None)", out)

    def test_a_log_with_no_place_unwritten_is_replayed_as_it_was(self):
        # The walk as it was and the walk as it is, over logs drawn at
        # random that hold every entry whole: the same entries, the same
        # line in the summary, the same bytes on the disk.
        rng = random.Random(47445368404)
        for _ in range(40):
            parts, model = [], bytearray([BLANK]) * (DISK * S)
            pending = []
            for _ in range(rng.randrange(1, 60)):
                roll = rng.random()
                if roll < 0.3:
                    parts.append(FLUSH)
                    for sector, n, tag in pending:
                        model[sector * S : (sector + n) * S] = data(tag, n)
                    pending = []
                elif roll < 0.35:
                    parts.append(head(rng.randrange(DISK - 64), rng.randrange(1, 64), replay.DISCARD))
                else:
                    sector, n, tag = rng.randrange(DISK - 64), rng.randrange(1, 64), rng.randrange(1, 200)
                    parts.append(write(sector, n, tag))
                    pending.append((sector, n, tag))
            path = self.log(*parts, nr=len(parts) - rng.randrange(0, 3))
            nr, old, old_end = old_walk(path)
            pnr, es, holes, cut, end = replay.plan(path, DISK)
            self.assertEqual((pnr, es, holes, cut, end), (nr, old, [], None, old_end))
            out, disk, status = self.run_replay(path)
            self.assertEqual(status, 0, out)
            self.assertEqual(out.splitlines()[0], old_line(nr, old, old_end))
            self.assertEqual(disk, bytes(model))


if __name__ == "__main__":
    unittest.main(verbosity=2)
