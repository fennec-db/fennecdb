#!/usr/bin/env python3
"""tools/module_bytes.py over small byte fixtures, so that CI builds no
second module: a module holding none of the probes passes; each probe
alone -- the str slice panic's two messages, flt2dec's source path, any
one entry of Grisu's table -- fails it, naming the piece, where it is and
the command that names the call; the table is the standard library's, as
its first and last entries are; a file that is no module or cannot be read
is refused. And the toolchain's `libcore` must hold every probe whole: one
it lost, reworded or moved -- a single message, one entry of the table --
fails the run naming the probe and what to do, as does a sysroot with no
wasm32 `libcore`.

    python3 tools/test_module_bytes.py
"""

import contextlib
import importlib.util
import io
import os
import tempfile
import unittest
from fractions import Fraction
from unittest import mock

HERE = os.path.dirname(os.path.abspath(__file__))
spec = importlib.util.spec_from_file_location("module_bytes", os.path.join(HERE, "module_bytes.py"))
check = importlib.util.module_from_spec(spec)
spec.loader.exec_module(check)

# A module's header and some bytes of no meaning, the panics' messages a
# module holds anyway among them.
CLEAN = (b"\0asm\x01\0\0\0" + bytes(range(256)) * 8
         + b"\x10range end index \xc0\x22 out of range for slice of length \xc0\x00"
         + b"/rustc/0ef1bc386059596dada8fb65b50425aab2ea637a/library/core/src/fmt/mod.rs")


def planted(probe, at=1000):
    return CLEAN[:at] + probe + CLEAN[at:]


# A toolchain's libcore as the check needs it: every needle of every probe.
LIBCORE = CLEAN + b"".join(n for _, probes, _, _ in check.PIECES for _, needles in probes
                           for n in needles)


class Probes(unittest.TestCase):
    def test_a_clean_module_passes(self):
        self.assertEqual(check.found(CLEAN), [])
        self.assertEqual(check.problems("m.wasm", CLEAN), [])

    def test_each_slice_message_alone_is_found(self):
        for message in (b"start byte index \xc0& is not a char boundary; it is inside \xc0\x08",
                        b"end byte index \xc0' is out of bounds for string of length \xc0\x00"):
            why = check.problems("web/fennec.wasm", planted(message))
            self.assertEqual(len(why), 1, why)
            self.assertIn("web/fennec.wasm: core::str::slice_error_fail", why[0])
            self.assertIn("make size-report WHY=slice_error_fail", why[0])
            self.assertIn("`get` or `split_at_checked`", why[0])

    def test_flt2dec_source_path_is_found(self):
        path = b"/rustc/0ef1bc386059596dada8fb65b50425aab2ea637a/library/core/src/num/imp/flt2dec/strategy/grisu.rs"
        why = check.problems("m.wasm", planted(path, 300))
        self.assertEqual(len(why), 1, why)
        self.assertIn("core::num::flt2dec", why[0])
        self.assertIn(f"its source's path at byte {300 + path.index(b'flt2dec/strategy/')}", why[0])
        self.assertIn("make size-report WHY=flt2dec", why[0])
        # Before 1.100.0 the source was under core/src/num/.
        self.assertTrue(check.found(planted(b"library/core/src/num/flt2dec/strategy/dragon.rs")))

    def test_any_one_entry_of_grisus_table_is_found(self):
        for i in (0, 40, len(check.GRISU) - 1):
            why = check.problems("m.wasm", planted(check.GRISU[i], 2000))
            self.assertEqual(len(why), 1, (i, why))
            self.assertIn(f"Grisu's cached powers of ten (1 of 81) at byte 2000", why[0])

    def test_the_whole_table_is_counted(self):
        why = check.problems("m.wasm", planted(b"".join(e + b"\0\0\0\0" for e in check.GRISU)))
        self.assertIn("(81 of 81) at byte 1000", why[0])

    def test_an_entry_is_its_three_fields_not_its_mantissa_alone(self):
        # 10^-308's mantissa without its exponents, as another table of
        # powers of ten (the parser's of the standard library) holds it.
        self.assertEqual(check.found(planted(check.GRISU[0][:8] + b"\0\0\0\0")), [])

    def test_both_pieces_are_named(self):
        data = planted(b"is not a char boundary", 100) + check.GRISU[3]
        self.assertEqual([p[0].split(",")[0] for p in check.found(data)],
                         ["core::str::slice_error_fail", "core::num::flt2dec"])


class Toolchain(unittest.TestCase):
    def test_a_libcore_holding_every_probe_passes(self):
        self.assertEqual(check.stale("libcore.rlib", LIBCORE), [])

    def test_each_probe_it_no_longer_holds_is_named(self):
        for piece, probes, command, _ in check.PIECES:
            for probe, needles in probes:
                # One message reworded, the path moved, one entry of the
                # table laid out otherwise: each alone fails.
                why = check.stale("libcore.rlib", LIBCORE.replace(needles[len(needles) // 2], b"?"))
                self.assertEqual(len(why), 1, (probe, why))
                self.assertIn(f"libcore.rlib: {probe}", why[0])
                self.assertIn(f"of {piece.split(',')[0]} is not in this toolchain's libcore", why[0])
                self.assertIn(f"`{command}`", why[0])
                self.assertIn("tools/module_bytes.py", why[0])

    def test_it_says_which_message_and_how_much_of_the_table(self):
        why = check.stale("l", LIBCORE.replace(b"is not a char boundary", b"is not a char edge"))
        self.assertIn('its message "is not a char boundary" of core::str::slice_error_fail', why[0])
        why = check.stale("l", LIBCORE.replace(check.GRISU[0], b"").replace(check.GRISU[80], b""))
        self.assertIn("Grisu's cached powers of ten (2 of 81 missing) of core::num::flt2dec", why[0])

    def test_libcore_is_found_in_the_sysroot(self):
        with tempfile.TemporaryDirectory() as root:
            self.assertEqual(check.libcores(root), [])
            lib = os.path.join(root, "lib", "rustlib", "wasm32-unknown-unknown", "lib")
            os.makedirs(lib)
            for name in ("libcore-e7a1bef50de0a44d.rmeta", "libcore-e7a1bef50de0a44d.rlib",
                         "liballoc-1.rlib"):
                open(os.path.join(lib, name), "wb").close()
            self.assertEqual(check.libcores(root), [os.path.join(lib, "libcore-e7a1bef50de0a44d.rlib")])


class Table(unittest.TestCase):
    def test_it_is_the_standard_librarys(self):
        powers = check.cached_powers()
        # core::num::flt2dec::strategy::grisu::CACHED_POW10, its first and
        # last entries and its exponents' bounds as the source writes them.
        self.assertEqual(len(powers), 81)
        self.assertEqual(powers[0], (0xe61acf033d1a45df, -1087, -308))
        self.assertEqual(powers[1], (0xab70fe17c79ac6ca, -1060, -300))
        self.assertEqual(powers[-1], (0xeb96bf6ebadf77d9, 1039, 332))
        for f, e, k in powers:
            self.assertEqual(f.bit_length(), 64, k)
            # f * 2^e is 10^k to within half a unit of f.
            self.assertLessEqual(abs(f - Fraction(10) ** k / Fraction(2) ** e), Fraction(1, 2), k)

    def test_an_entry_is_laid_out_little_endian(self):
        self.assertEqual(check.grisu_entry(0xe61acf033d1a45df, -1087, -308),
                         bytes.fromhex("df451a3d03cf1ae6") + (-1087).to_bytes(2, "little", signed=True)
                         + (-308).to_bytes(2, "little", signed=True))


class Files(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.addCleanup(self.dir.cleanup)

    def file(self, name, data):
        path = os.path.join(self.dir.name, name)
        with open(path, "wb") as f:
            f.write(data)
        return path

    def test_each_module_is_read_and_named(self):
        clean, dirty = self.file("a.wasm", CLEAN), self.file("b.wasm", planted(check.GRISU[0]))
        out = check.check([clean, dirty])
        self.assertEqual(len(out), 1, out)
        self.assertTrue(out[0].startswith(f"{dirty}: core::num::flt2dec"), out)
        libcore = self.file("libcore.rlib", LIBCORE)
        with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
            self.assertEqual(check.main(["--libcore", libcore, clean]), 0)
            self.assertEqual(check.main(["--libcore", libcore, clean, dirty]), 1)

    def test_a_libcore_that_lost_a_probe_fails_a_clean_module(self):
        clean = self.file("a.wasm", CLEAN)
        good = self.file("good.rlib", LIBCORE)
        moved = self.file("moved.rlib", LIBCORE.replace(b"flt2dec/strategy/", b"flt2dec/"))
        err = io.StringIO()
        with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(err):
            self.assertEqual(check.main(["--libcore", good, clean]), 0)
            self.assertEqual(check.main(["--libcore", moved, clean]), 1)
        self.assertIn(f'{moved}: its source\'s path "flt2dec/strategy/" of core::num::flt2dec', err.getvalue())

    def test_no_libcore_in_the_sysroot_is_refused(self):
        clean = self.file("a.wasm", CLEAN)
        err = io.StringIO()
        with mock.patch.object(check, "sysroot", lambda: self.dir.name), \
                contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(err):
            self.assertEqual(check.main([clean]), 1)
        self.assertIn(f"no wasm32-unknown-unknown libcore under {self.dir.name}", err.getvalue())

    def test_a_missing_file_and_one_that_is_no_module_are_refused(self):
        out = check.check([os.path.join(self.dir.name, "none.wasm"), self.file("x.wasm", b"text")])
        self.assertEqual(len(out), 2, out)
        self.assertIn("none.wasm: ", out[0])
        self.assertIn("x.wasm: not a WebAssembly module", out[1])


if __name__ == "__main__":
    unittest.main()
