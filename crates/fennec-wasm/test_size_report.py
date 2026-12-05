#!/usr/bin/env python3
"""size_report.py's native report, over small symbol tables and no build:
a binary's code split by crate, module and function from the addresses
`nm` lists; a base's names read as the head's across the rename of
`fenec` to `fennec`; the diff naming new and gone crates and breaking the
largest movers down by module; the pre-rename names a base tree builds;
the base built by the head's pinned release, and by its own toolchain
file, said so, where it does not build with it; the head's compiler
named by the rule its build runs by; a C library's static functions
counted as its own; the files of the tree a build holds whole, and any
held twice; every table's rows summing to its total, a crate or a section
only the base has among them; and `--bin` taking a base.

    python3 crates/fennec-wasm/test_size_report.py
"""

import collections
import importlib.util
import os
import subprocess
import tempfile
import types
import unittest
from unittest import mock

HERE = os.path.dirname(os.path.abspath(__file__))
spec = importlib.util.spec_from_file_location("size_report", os.path.join(HERE, "size_report.py"))
size = importlib.util.module_from_spec(spec)
spec.loader.exec_module(size)

# v0 names, as `nm` lists them on Linux: a crate's disambiguator `s<n>_`,
# then each identifier by its length.
OPEN = "_RNvNtCs1_11fennec_core6engine4open"
OPEN_THEN = "_RNvNtCs1_10fenec_core6engine4open"
HANDLE = "_RNvNtCs2_11fennec_http3api6handle"
HANDLE_THEN = "_RNvNtCs2_10fenec_http3api6handle"
DECODE = "_RNvNtCs1_11fennec_core4wire6decode"
MAIN = "_RNvCs3_6fennec4main"
MAIN_THEN = "_RNvCs3_5fenec4main"
WRITE = "_RNvNtCs4_4core3fmt5write"
CONNECT = "_RNvNtCs5_6rustls6client7connect"
# A function of fenec_core generic over a closure of fenec_http's: its code
# is fenec_core's on both sides of the rename, as it is fennec_core's.
MAP_THEN = "_RINvNtCs1_10fenec_core1x3mapNCNvNtCs2_10fenec_http3api6handle0E"
MAP = "_RINvNtCs1_11fennec_core1x3mapNCNvNtCs2_11fennec_http3api6handle0E"


def table(*sized, start=0x1000):
    """`(symbols, start, size)`: the names laid end to end from `start`."""
    out, at = [], start
    for name, n in sized:
        out.append((at, name))
        at += n
    return out, start, at - start


def measured(*sized, files=None):
    symbols, start, n = table(*sized)
    crates, modules, fns = size.attribute(symbols, start, n)
    return {"file": n + 50_000, "stripped": n + 10_000, "code": n,
            "sections": {".text": n, ".rodata": 4_000}, "crates": crates, "modules": modules, "fns": fns,
            "embedded": files or {}}


def runner(refuse):
    """A stand-in for subprocess.run: records each cargo call's toolchain,
    subcommand and strip setting, fails a build by the toolchain `refuse`
    names, answers `rustc -V` by the toolchain its environment names, and
    does nothing for git."""
    calls = []

    def run(cmd, env=None, **kw):
        if cmd[0] == "git":
            return types.SimpleNamespace(stdout="")
        chain = (env or {}).get("RUSTUP_TOOLCHAIN")
        if cmd[-1] == "-V":
            return types.SimpleNamespace(stdout=f"rustc {chain or 'own'} (test)\n")
        calls.append((chain, cmd[1], {k: v for k, v in env.items() if k.endswith("_STRIP")}))
        if chain is not None and chain == refuse:
            raise subprocess.CalledProcessError(101, cmd)
        return types.SimpleNamespace(stdout="")
    return run, calls


def last_column(text, header):
    """`{row: bytes}`: the first and the last cell of each row of the
    table whose header line starts with `header`."""
    lines = text.splitlines()
    at = next(i for i, line in enumerate(lines) if line.startswith(header))
    rows = {}
    for line in lines[at + 2:]:
        if not line.startswith("|"):
            break
        cells = [c.strip() for c in line.strip("|").split("|")]
        rows[cells[0]] = int(cells[-1].replace(" ", "") or 0)
    return rows


class Attribute(unittest.TestCase):
    def test_each_symbol_is_the_way_to_the_next_and_the_last_to_the_end(self):
        symbols, start, n = table((OPEN, 100), (DECODE, 30), (HANDLE, 70), (WRITE, 9))
        # One before the section and one past it are not its code.
        symbols = [(start - 8, CONNECT)] + symbols + [(start + n, CONNECT)]
        crates, modules, fns = size.attribute(symbols, start, n)
        self.assertEqual(crates, collections.Counter(fennec_core=130, fennec_http=70, core=9))
        self.assertEqual(modules["fennec_core::engine"], 100)
        self.assertEqual(modules["fennec_core::wire"], 30)
        self.assertEqual(modules["core::fmt"], 9)
        self.assertEqual(fns["fennec_core::engine::open"], 100)
        self.assertNotIn("rustls", crates)
        self.assertEqual(sum(crates.values()), n)

    def test_code_before_the_first_symbol_is_no_crate_s_and_the_rows_sum_to_the_section(self):
        symbols, start, n = table((OPEN, 100), (WRITE, 9))
        crates, _, fns = size.attribute([(at + 4, name) for at, name in symbols], start, n + 4)
        self.assertEqual(crates, collections.Counter({"fennec_core": 100, "core": 9, size.NOT_RUST: 4}))
        self.assertEqual(fns["(before the first symbol)"], 4)
        self.assertEqual(sum(crates.values()), n + 4)
        # Where the first symbol starts the section, there is no such row.
        self.assertNotIn(size.NOT_RUST, size.attribute(symbols, start, n)[0])

    def test_unmangled_code_goes_to_its_crate_or_to_none(self):
        symbols, start, n = table(("ring_core_0_17_14__aes_hw_encrypt", 40), ("fenec_open", 8),
                                  ("memcpy", 16))
        crates, _, _ = size.attribute(symbols, start, n)
        self.assertEqual(crates, collections.Counter({"ring": 40, "fennec_ffi": 8, size.NOT_RUST: 16}))

    def test_a_c_library_s_statics_are_its_own_between_its_names(self):
        symbols, start, n = table(
            ("OUTLINED_FUNCTION_0", 4), ("ring_core_0_17_14__x25519_sc_muladd", 40), ("fe_loose_invert", 30),
            ("ChaCha20_512_neon", 20), ("ring_core_0_17_14__chacha20_poly1305_open", 50), ("__udivti3", 6),
            (WRITE, 10), ("main", 7), ("ring_core_0_17_14__sha256_block_data_order_nohw", 9))
        crates, modules, fns = size.attribute(symbols, start, n)
        # The two statics between ring's names are ring's; what comes before
        # its first, after its last or past Rust is no crate's.
        self.assertEqual(crates, collections.Counter({"ring": 149, size.NOT_RUST: 13, "core": 10,
                                                      "(outlined by LLVM)": 4}))
        self.assertEqual(modules["ring"], 149)
        self.assertEqual(fns["fe_loose_invert"], 30)

    def test_a_mach_o_name_loses_its_leading_underscore(self):
        listing = ("0000000100000000 T __mh_execute_header\n"
                   f"0000000100000840 t _{OPEN}\n"
                   f"00000001000008b0 T _{HANDLE}\n"
                   "0000000100004000 S _some_data\n")
        self.assertEqual(size.text_symbols(listing, darwin=True),
                         [(0x100000000, "_mh_execute_header"), (0x100000840, OPEN), (0x1000008b0, HANDLE)])
        self.assertEqual(size.text_symbols(listing.replace("__R", "_R"), darwin=False)[1], (0x100000840, OPEN))

    def test_the_rename_makes_one_row_of_both_names(self):
        then, _, _ = size.attribute(*table((OPEN_THEN, 100), (HANDLE_THEN, 50), (MAIN_THEN, 5), (MAP_THEN, 7)))
        now, modules, fns = size.attribute(*table((OPEN, 120), (HANDLE, 50), (MAIN, 5), (MAP, 7)))
        self.assertEqual(then, collections.Counter(fennec_core=107, fennec_http=50, fennec=5))
        self.assertEqual(set(then), set(now))
        _, then_modules, then_fns = size.attribute(*table((OPEN_THEN, 100), (MAP_THEN, 7)))
        self.assertEqual(set(then_modules), {"fennec_core::engine", "fennec_core::x"})
        self.assertIn("fennec_core::x::map<fennec_http::api::handle::{closure#0}>", then_fns)
        self.assertIn("fennec_core::x::map<fennec_http::api::handle::{closure#0}>", fns)
        # A type's name too, and only the old name.
        self.assertEqual(size.renamed("<fenec_core::FenecError as Fenec>::fennec_x"),
                         "<fennec_core::FennecError as Fennec>::fennec_x")


class Sections(unittest.TestCase):
    def test_mach_o_sections_hold_the_file_s_bytes(self):
        load = ("Section\n  sectname __text\n   segname __TEXT\n      addr 0x0000000100000840\n"
                "      size 0x00000000004a2c00\n    offset 2112\n"
                "Section\n  sectname __const\n   segname __TEXT\n      addr 0x0000000100500000\n"
                "      size 0x0000000000010000\n"
                "Section\n  sectname __bss\n   segname __DATA\n      addr 0x0000000100600000\n"
                "      size 0x0000000000002000\n")
        self.assertEqual(size.macho_sections(load), [("__TEXT,__text", 0x100000840, 0x4a2c00),
                                                     ("__TEXT,__const", 0x100500000, 0x10000)])

    def test_elf_sections_are_those_a_load_maps_with_bytes(self):
        listing = (
            "  [Nr] Name              Type            Address          Off    Size   ES Flg Lk Inf Al\n"
            "  [ 0]                   NULL            0000000000000000 000000 000000 00      0   0  0\n"
            "  [ 1] .rodata           PROGBITS        0000000000200000 000200 01a000 00 AMS  0   0 32\n"
            "  [ 2] .text             PROGBITS        0000000000300000 020000 6a2c31 00  AX  0   0 64\n"
            "  [ 3] .bss              NOBITS          0000000000a00000 6c3000 002000 00  WA  0   0 64\n"
            "  [ 4] .comment          PROGBITS        0000000000000000 6c3000 000040 01  MS  0   0  1\n"
            "  [ 5] .symtab           SYMTAB          0000000000000000 6c3040 0a0000 18     7 900  8\n")
        self.assertEqual(size.elf_sections(listing), [(".rodata", 0x200000, 0x1a000), (".text", 0x300000, 0x6a2c31)])


class Embedded(unittest.TestCase):
    def test_a_named_file_is_counted_where_the_build_holds_it_whole(self):
        root = tempfile.mkdtemp()
        self.addCleanup(lambda: __import__("shutil").rmtree(root))
        for path, body in (("crates/fenec-core/src/latin.bin", b"L" * 100), ("crates/fenec-core/src/test.txt", b"T" * 100),
                           ("crates/fenec-core/src/small.bin", b"S" * 10), ("studio/app.js", b"A" * 200),
                           ("studio/copy.js", b"A" * 200), ("studio/unnamed.js", b"U" * 300)):
            os.makedirs(os.path.dirname(os.path.join(root, path)), exist_ok=True)
            with open(os.path.join(root, path), "wb") as f:
                f.write(body)
        with open(os.path.join(root, "crates/fenec-core/src/lib.rs"), "w") as f:
            f.write('static A: &[u8] = include_bytes!("latin.bin");\n'
                    'static B: &[u8] = include_bytes!("small.bin");\n'
                    'file!("app.js", "studio/app.js", "text/javascript");\n'
                    'file!("copy.js", "studio/copy.js", "text/javascript");\n'
                    '#[cfg(test)] const T: &str = include_str!("test.txt");\n')
        data = b"\0" + b"L" * 100 + b"\1" + b"A" * 200 + b"\2" + b"A" * 200 + b"S" * 10 + b"U" * 300
        # Read as the head names it; a file the same as another counted once;
        # one the build does not hold, one too short and one no source names
        # left out.
        self.assertEqual(size.embedded(root, data), {"crates/fennec-core/src/latin.bin": (100, 1),
                                                     "studio/app.js": (200, 2)})

    def test_the_report_names_what_moved_and_what_is_held_twice(self):
        head = {"studio/app.js": (2048, 1), "crates/fennec-core/src/tz/zones.bin": (1024, 2)}
        base = {"studio/app.js": (1024, 1), "studio/gone.js": (100, 1)}
        text = "\n".join(size.embedded_report(head, base))
        self.assertIn("2, 4.0 KB; the base's 2, 1.1 KB, +2 972 bytes.", text)
        self.assertIn("| `crates/fennec-core/src/tz/zones.bin` | 2.0 | 0.0 | +2 048 |", text)
        self.assertIn("| `studio/app.js` | 2.0 | 1.0 | +1 024 |", text)
        self.assertIn("| `studio/gone.js` | 0.0 | 0.1 | -100 |", text)
        self.assertIn("Held more than once: `crates/fennec-core/src/tz/zones.bin` (2 copies).", text)
        same = "\n".join(size.embedded_report(base, dict(base)))
        self.assertIn("the base's 2, 1.1 KB, the same bytes.", same)
        self.assertNotIn("| file |", same)


class Report(unittest.TestCase):
    def test_against_a_base_it_names_new_and_gone_crates_and_breaks_down_the_movers(self):
        base = measured((OPEN_THEN, 100), (HANDLE_THEN, 50), (WRITE, 20), ("_RNvCs9_3old4gone", 11))
        head = measured((OPEN, 100), (DECODE, 300), (HANDLE, 80), (WRITE, 20), (CONNECT, 1000))
        text = size.native_report("fennec-server", head, base)
        self.assertIn("| fennec_core | 0.4 | 26.7% | 0.1 | +300 |", text)
        self.assertIn("| fennec_http | 0.1 | 5.3% | 0.0 | +30 |", text)
        self.assertNotIn("fenec_", text)
        self.assertIn("New since the base: rustls (+1 000). Gone: old (-11).", text)
        # The movers by module: rustls, fennec_core, fennec_http, old; core did not move.
        self.assertIn("fennec_core, +300 bytes, by module:", text)
        self.assertIn("| `fennec_core::wire` | 0.3 | 0.0 | +300 |", text)
        self.assertNotIn("| `fennec_core::engine` |", text)
        self.assertNotIn("core, +", text.replace("fennec_core, +", ""))
        self.assertIn("| +1 000 | `rustls::client::connect` |", text)
        self.assertIn("| `.text` | 1.5 | 0.2 | +1 319 |", text)
        self.assertIn("| `.rodata` | 3.9 | 3.9 |  |", text)
        self.assertIn("| against the base, bytes | +1 319 | +1 319 |  | +1 319 |", text)

    def test_every_table_sums_to_its_total_with_what_only_the_base_has(self):
        base = measured((OPEN_THEN, 100), ("_RNvCs9_3old4gone", 1500), (WRITE, 20))
        head = measured((OPEN, 300), (WRITE, 20))
        # The base's file has a section the head's has not, and less besides its code.
        base["sections"][".gone"] = 2048
        base["stripped"] = base["code"] + 9_000
        text = size.native_report("fennec-server", head, base)
        stripped, code = head["stripped"] - base["stripped"], head["code"] - base["code"]
        self.assertEqual((stripped, code), (-300, -1300))
        # The stripped file's rest moved the other way from its code.
        self.assertIn("| against the base, bytes | -300 | -1 300 | +1 000 | -1 300 |", text)
        sections = last_column(text, "| section |")
        self.assertEqual(sections["`.gone`"], -2048)
        self.assertEqual(sections["(no section: headers, tables, padding)"], +3048)
        self.assertEqual(sum(sections.values()), stripped)
        crates = last_column(text, "| crate |")
        self.assertEqual(crates, {"old": -1500, "fennec_core": 200, "core": 0})
        self.assertEqual(sum(crates.values()), code)
        self.assertIn("Gone: old (-1 500).", text)
        self.assertIn("old, -1 500 bytes, by module:", text)
        self.assertEqual(last_column(text.split("old, -1 500 bytes, by module:")[1], "| module |"),
                         {"`old`": -1500})

    def test_only_the_largest_movers_are_broken_down(self):
        crates = [f"_RNvNtCs{i}_6crate{i}1m1f" for i in range(8)]
        base = measured(*[(c, 10) for c in crates])
        head = measured(*[(c, 10 + 10 * (i + 1)) for i, c in enumerate(crates)])
        text = size.native_report("fennec", head, base)
        broken = [line for line in text.splitlines() if line.endswith("by module:")]
        self.assertEqual(len(broken), size.MOVERS)
        self.assertEqual(broken[0], "crate7, +80 bytes, by module:")

    def test_without_a_base_it_lists_the_largest(self):
        text = size.native_report("fennec", measured((OPEN, 100), (WRITE, 20)))
        self.assertIn("The 10 largest functions:", text)
        self.assertNotIn("against the base", text)


class Base(unittest.TestCase):
    def tree(self, *crates):
        root = tempfile.mkdtemp()
        self.addCleanup(lambda: __import__("shutil").rmtree(root))
        for c in crates:
            os.makedirs(os.path.join(root, "crates", c))
        return root

    def test_a_tree_before_the_rename_builds_its_fenec_names(self):
        old = self.tree("fenec-cli", "fenec-server", "fenec-ffi")
        self.assertEqual(size.artifact(old, "fennec"), ("fenec-cli", "cli", "fenec"))
        self.assertEqual(size.artifact(old, "fennec-server"), ("fenec-server", "release", "fenec-server"))
        lib = size.artifact(old, "fennec-ffi")
        self.assertEqual(lib[:2], ("fenec-ffi", "ffi"))
        self.assertIn(lib[2], ("libfenec_ffi.dylib", "libfenec_ffi.so"))
        new = self.tree("fennec-cli", "fennec-server")
        self.assertEqual(size.artifact(new, "fennec"), ("fennec-cli", "cli", "fennec"))

    def test_the_pinned_release_is_read_and_stable_is_none(self):
        root = self.tree()
        path = os.path.join(root, "rust-toolchain.toml")
        with open(path, "w") as f:
            f.write('[toolchain]\nchannel = "1.100.0"\ntargets = ["wasm32-unknown-unknown"]\n')
        self.assertEqual(size.pinned(root), "1.100.0")
        with open(path, "w") as f:
            f.write('[toolchain]\nchannel = "stable"\n')
        self.assertIsNone(size.pinned(root))

    def test_the_base_is_built_by_the_head_s_release_with_its_symbols(self):
        tree = self.tree("fenec-cli", "fenec-server")
        run, calls = runner(refuse=None)
        paths, how = size.build_base(tree, "/t", ["fennec-server", "fennec"], "1.100.0", run)
        self.assertEqual(calls, [("1.100.0", "build", {"CARGO_PROFILE_RELEASE_STRIP": "false"}),
                                 ("1.100.0", "build", {"CARGO_PROFILE_CLI_STRIP": "false"})])
        self.assertEqual(paths, {"fennec-server": "/t/release/fenec-server", "fennec": "/t/cli/fenec"})
        self.assertIn("by `rustc 1.100.0 (test)` too", how)
        self.assertIn("one compiler built both sides", how)

    def test_a_base_that_does_not_build_with_it_is_built_by_its_own_and_said_so(self):
        tree = self.tree("fenec-server")
        run, calls = runner(refuse="1.100.0")
        paths, how = size.build_base(tree, "/t", ["fennec-server"], "1.100.0", run)
        self.assertEqual([c[0] for c in calls], ["1.100.0", None])
        self.assertIn("does not build with `rustc 1.100.0 (test)`", how)
        self.assertIn("by its own toolchain file's `rustc own (test)`", how)

    def test_features_build_without_the_defaults(self):
        tree = self.tree("fennec-server")
        seen = []
        run = lambda cmd, env=None, **kw: seen.append(cmd) or types.SimpleNamespace(stdout="rustc x\n")
        size.build_base(tree, "/t", ["fennec-server"], "1.100.0", run, features=[])
        size.build_base(tree, "/t", ["fennec-server"], "1.100.0", run, features=["timing", "tls"])
        size.build_base(tree, "/t", ["fennec-server"], "1.100.0", run)
        builds = [c[1:] for c in seen if c[-1] != "-V"]
        self.assertEqual(builds[0][-1], "--no-default-features")
        self.assertEqual(builds[1][-3:], ["--no-default-features", "--features", "timing,tls"])
        self.assertNotIn("--no-default-features", builds[2])

    def test_the_native_library_is_built_as_its_shared_library(self):
        tree = self.tree("fennec-ffi")
        run, calls = runner(refuse=None)
        size.build_base(tree, "/t", ["fennec-ffi"], "1.100.0", run)
        self.assertEqual(calls, [("1.100.0", "rustc", {"CARGO_PROFILE_FFI_STRIP": "false"})])


class Natives(unittest.TestCase):
    def test_the_head_s_compiler_is_named_by_the_rule_its_build_runs_by(self):
        # A RUSTUP_TOOLCHAIN the caller's shell exports, or rustup sets for a
        # `make` under its proxy: the head is built by its own toolchain
        # file all the same, and the note names that compiler, not the
        # variable's. The fuzzer's dated nightly stands for it:
        # tools/toolchain_check.py reads every toolchain a script names to
        # rustup, this file's too, and takes no `stable`.
        run, calls = runner(refuse=None)
        with mock.patch.dict(os.environ, RUSTUP_TOOLCHAIN="nightly-2026-11-01"), \
                mock.patch.object(size, "measure_native", lambda path, root: measured((OPEN, 100))), \
                mock.patch.object(size, "host", lambda: "aarch64-apple-darwin"), \
                mock.patch.object(size, "pinned", lambda root: "1.100.0"):
            text = size.natives(["fennec-server"], "v0.2.0", "v0.2.0", run=run)
        self.assertEqual([c[0] for c in calls], [None, "1.100.0"])
        self.assertIn("Built for `aarch64-apple-darwin`: the head by `rustc own (test)`, "
                      "`v0.2.0` by `rustc 1.100.0 (test)` too, the head's release named for it: "
                      "one compiler built both sides.", text)


class Options(unittest.TestCase):
    def test_a_binary_takes_the_base(self):
        self.assertEqual(size.options(["v0.1.12", "--bin", "fennec-server"]),
                         ("v0.1.12", "v0.1.12", None, None, ["fennec-server"]))
        self.assertEqual(size.options(["--bin", "fennec-server fennec-ffi", "main", "the branch"])[::4],
                         ("main", ["fennec-server", "fennec-ffi"]))
        self.assertEqual(size.options([])[4], [])

    def test_an_unknown_binary_is_refused(self):
        with self.assertRaises(SystemExit):
            size.options(["--bin", "fennec-cli"])


if __name__ == "__main__":
    unittest.main()
