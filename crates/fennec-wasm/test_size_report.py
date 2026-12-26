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
only the base has among them; and `--bin` taking a base. And `--all`, a
pull request's one table, over figures and no build: each artifact a row of
its bytes, the base's and the difference; a compressed size's difference
inside 0.3 KB marked as noise and a count of bytes never; a native build's
code beside its file; a build for a triple, the library with `jni` where
ffi-sizes.sh gives it; the package packed in a copy of web/ laid out as the
Makefile's `wasm` leaves it; the studio counted by site/build.py's rule
over either tree, what this tree's build script embeds of it (the one
build here, of that script, where there is a rustc), a base lacking a file
the head adds counted by what it has, and a tree the script does not count
said and left out; both sides built by their own toolchain file, a lane a
profile, as many at once as asked; the module's names kept by a flag and
never by a profile, and the head's module held to the one `make wasm`
builds; the job named in every text as ci.yml names it.

    python3 crates/fennec-wasm/test_size_report.py
"""

import collections
import contextlib
import importlib.util
import io
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import threading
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


MUSL = "x86_64-unknown-linux-musl"


def tree(test, *crates, files=None):
    """A directory, gone with the test, holding a directory a crate named
    and each of `files` (`{path: text or bytes}`)."""
    root = tempfile.mkdtemp()
    test.addCleanup(lambda: shutil.rmtree(root))
    for c in crates:
        os.makedirs(os.path.join(root, "crates", c))
    for path, body in (files or {}).items():
        os.makedirs(os.path.dirname(os.path.join(root, path)), exist_ok=True)
        with open(os.path.join(root, path), "wb") as f:
            f.write(body if isinstance(body, bytes) else body.encode("utf-8"))
    return root


def module(raw, gz, brotli, sha="head"):
    """A module's figures, as `measure` gives them, its code one function."""
    count = lambda: collections.Counter({"fennec_core::engine::open": raw // 2})
    return {"served": b"\0asm" + sha.encode(), "sha": sha, "raw": raw, "gzip": gz, "brotli": brotli,
            "code": raw // 2, "data": raw // 4, "parts": collections.Counter({"fennec_core": raw // 2}),
            "fns": count(), "generics": count(), "copies": collections.Counter({"fennec_core::engine::open": 1})}


def weighing(raw=872_281, gz=361_721, brotli=299_057, fennec=(5_155_792, 2_400_000),
             server=(8_702_800, 4_100_000), library=(3_653_752, 2_000_000), package=(1_406_112, 26),
             studio=76_955):
    """One side of the table: each artifact's figures, a native build's
    `(stripped, code)`."""
    native = lambda pair: {"stripped": pair[0], "code": pair[1]}
    return {"module": {"raw": raw, "gzip": gz, "brotli": brotli},
            "natives": {"fennec": native(fennec), "fennec-server": native(server), "fennec-ffi": native(library)},
            "package": package, "studio": studio}


WHERE = {"fennec": MUSL, "fennec-server": MUSL, "fennec-ffi": "x86_64-unknown-linux-gnu"}


def rows(text):
    """`{artifact: its other cells}` of the one table in `text`."""
    out = {}
    for line in text.splitlines()[2:]:
        cells = [c.strip() for c in line.strip("|").split("|")]
        out[cells[0]] = cells[1:]
    return out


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
        return tree(self, *crates)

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


class Triple(unittest.TestCase):
    def cargo(self):
        seen = []
        return (lambda cmd, env=None, **kw: seen.append(cmd) or types.SimpleNamespace(stdout="")), seen

    def test_a_build_for_a_triple_names_it_and_is_read_from_its_directory(self):
        root = tree(self, "fennec-cli", "fennec-server")
        run, seen = self.cargo()
        self.assertEqual(size.build_native(root, "/t", "fennec", run=run, triple=MUSL), f"/t/{MUSL}/cli/fennec")
        self.assertEqual(seen[0][-2:], ["--target", MUSL])
        self.assertEqual(size.build_native(root, "/t", "fennec", run=run), "/t/cli/fennec")
        self.assertNotIn("--target", seen[1])
        paths, _ = size.build_base(root, "/t", ["fennec-server"], "1.100.0", run, triple=MUSL)
        self.assertEqual(paths, {"fennec-server": f"/t/{MUSL}/release/fennec-server"})
        self.assertEqual(seen[2][-2:], ["--target", MUSL])

    def test_the_library_takes_jni_where_ffi_sizes_sh_gives_it_and_its_tree_declares_it(self):
        declared = "[features]\ndefault = []\njni = []\n"
        root = tree(self, files={"crates/fennec-ffi/Cargo.toml": declared})
        before = tree(self, files={"crates/fennec-ffi/Cargo.toml": "[features]\ndefault = []\n"})
        gnu = "x86_64-unknown-linux-gnu"
        self.assertTrue(size.jni(root, "fennec-ffi", gnu))
        self.assertTrue(size.jni(root, "fennec-ffi", "aarch64-linux-android"))
        self.assertFalse(size.jni(root, "fennec-ffi", "aarch64-apple-darwin"))
        self.assertFalse(size.jni(before, "fennec-ffi", gnu))
        self.assertFalse(size.jni(tree(self), "fennec-ffi", gnu))
        with mock.patch.object(size.sys, "platform", "linux"):
            self.assertTrue(size.jni(root, "fennec-ffi"))
        with mock.patch.object(size.sys, "platform", "darwin"):
            self.assertFalse(size.jni(root, "fennec-ffi"))

        run, seen = self.cargo()
        self.assertEqual(size.build_native(root, "/t", "fennec-ffi", run=run, triple=gnu),
                         f"/t/{gnu}/ffi/libfennec_ffi.so")
        self.assertEqual(seen[0][1], "rustc")
        self.assertEqual(seen[0][-4:], ["--target", gnu, "--features", "jni"])
        # Features named are the build's alone, `jni` among them or not.
        size.build_native(root, "/t", "fennec-ffi", run=run, triple=gnu, features=[])
        self.assertEqual(seen[1][-3:], ["--target", gnu, "--no-default-features"])
        self.assertEqual(size.build_native(root, "/t", "fennec-ffi", run=run, triple="aarch64-apple-darwin"),
                         "/t/aarch64-apple-darwin/ffi/libfennec_ffi.dylib")
        self.assertNotIn("jni", seen[2])


class Weighed(unittest.TestCase):
    MODULE = "the browser module (`fennec.wasm`), "
    LIBRARY = "the native library (`libfennec_ffi.so`), `x86_64-unknown-linux-gnu`, stripped"

    def test_each_artifact_is_a_row_of_its_bytes_the_base_s_and_the_difference(self):
        head = weighing(raw=873_281, gz=362_721, brotli=300_057, fennec=(5_159_888, 2_401_500),
                        server=(8_711_000, 4_102_000), library=(3_657_848, 2_000_900),
                        package=(1_407_112, 27), studio=77_955)
        text = size.weighed(head, weighing(), "main", WHERE)
        self.assertEqual(text.splitlines()[:2], ["| artifact | bytes | `main` | difference | |",
                                                 "| --- | ---: | ---: | ---: | --- |"])
        self.assertEqual(rows(text), {
            self.MODULE + "raw": ["873 281", "872 281", "+1 000", ""],
            self.MODULE + "`gzip -9`": ["362 721", "361 721", "+1 000", ""],
            self.MODULE + "`brotli -q 11`": ["300 057", "299 057", "+1 000", ""],
            f"`fennec`, `{MUSL}`, stripped": ["5 159 888", "5 155 792", "+4 096", "its code +1 500"],
            f"`fennec-server`, `{MUSL}`, stripped": ["8 711 000", "8 702 800", "+8 200", "its code +2 000"],
            self.LIBRARY: ["3 657 848", "3 653 752", "+4 096", "its code +900"],
            "`@fennecdb/web`, unpacked (`npm pack`)": ["1 407 112", "1 406 112", "+1 000", "27 files"],
            "studio's first load, as `fennec-server` sends it": ["77 955", "76 955", "+1 000", ""],
        })

    def test_a_smaller_one_is_a_difference_below_zero_and_the_same_one_is_0(self):
        got = rows(size.weighed(weighing(raw=870_281, server=(8_698_704, 4_098_000)), weighing(), "main", WHERE))
        self.assertEqual(got[self.MODULE + "raw"][2], "-2 000")
        self.assertEqual(got[f"`fennec-server`, `{MUSL}`, stripped"][2:], ["-4 096", "its code -2 000"])
        self.assertEqual(got[f"`fennec`, `{MUSL}`, stripped"][2:], ["0", ""])
        self.assertEqual(got["studio's first load, as `fennec-server` sends it"][2], "0")

    def test_a_compressed_size_inside_0_3_kb_is_noise_and_a_count_of_bytes_never_is(self):
        # 0.3 KB is 307.2 bytes: 307 is inside it, 308 is not.
        head = weighing(raw=872_281 + 46, gz=361_721 + 307, brotli=299_057 - 307,
                        package=(1_406_112 + 46, 26), studio=76_955 + 120)
        got = rows(size.weighed(head, weighing(), "main", WHERE))
        self.assertEqual(got[self.MODULE + "`gzip -9`"][2], "+307, noise")
        self.assertEqual(got[self.MODULE + "`brotli -q 11`"][2], "-307, noise")
        self.assertEqual(got["studio's first load, as `fennec-server` sends it"][2], "+120, noise")
        self.assertEqual(got[self.MODULE + "raw"][2], "+46")
        self.assertEqual(got["`@fennecdb/web`, unpacked (`npm pack`)"][2], "+46")
        past = rows(size.weighed(weighing(gz=361_721 + 308, brotli=299_057 - 308, studio=76_955 + 308),
                                 weighing(), "main", WHERE))
        self.assertEqual([past[k][2] for k in (self.MODULE + "`gzip -9`", self.MODULE + "`brotli -q 11`",
                                              "studio's first load, as `fennec-server` sends it")],
                         ["+308", "-308", "+308"])

    def test_code_that_moved_under_a_page_is_read_beside_a_file_that_did_not(self):
        got = rows(size.weighed(weighing(fennec=(5_155_792, 2_400_212)), weighing(), "main", WHERE))
        self.assertEqual(got[f"`fennec`, `{MUSL}`, stripped"], ["5 155 792", "5 155 792", "0", "its code +212"])
        # A file's bytes are counted, not compressed: 212 of them are no noise.
        got = rows(size.weighed(weighing(fennec=(5_156_004, 2_400_212)), weighing(), "main", WHERE))
        self.assertEqual(got[f"`fennec`, `{MUSL}`, stripped"][2:], ["+212", "its code +212"])

    def test_a_figure_a_side_has_not_is_no_difference(self):
        got = rows(size.weighed(weighing(package=None, brotli=None), weighing(studio=None), "main", WHERE))
        self.assertEqual(got["`@fennecdb/web`, unpacked (`npm pack`)"], ["--", "1 406 112", "--", "no npm here"])
        self.assertEqual(got[self.MODULE + "`brotli -q 11`"], ["--", "299 057", "--", ""])
        self.assertEqual(got["studio's first load, as `fennec-server` sends it"], ["76 955", "--", "--", ""])

    def test_without_a_base_it_is_each_artifact_s_bytes(self):
        text = size.weighed(weighing(), None, None, WHERE)
        self.assertEqual(text.splitlines()[:2], ["| artifact | bytes |", "| --- | ---: |"])
        got = rows(text)
        self.assertEqual(len(got), 8)
        self.assertEqual(got[f"`fennec-server`, `{MUSL}`, stripped"], ["8 702 800"])
        self.assertEqual(got[self.LIBRARY], ["3 653 752"])


class Together(unittest.TestCase):
    def test_one_at_a_time_each_ends_before_the_next_begins(self):
        log = []

        def call(name):
            def run():
                log.append(name + " begins")
                log.append(name + " ends")
                return name.upper()
            return run
        self.assertEqual(size.together({"a": call("a"), "b": call("b"), "c": call("c")}),
                         {"a": "A", "b": "B", "c": "C"})
        self.assertEqual(log, ["a begins", "a ends", "b begins", "b ends", "c begins", "c ends"])

    def test_as_many_as_asked_run_beside_each_other(self):
        # Each call waits for the other to have begun: one at a time, neither would end.
        met = threading.Barrier(2, timeout=30)
        call = lambda name: lambda: (met.wait(), name)[1]
        self.assertEqual(size.together({"a": call("a"), "b": call("b")}, jobs=2), {"a": "a", "b": "b"})

    def test_a_failure_is_raised_and_what_had_not_begun_never_runs(self):
        ran = []

        def fails():
            raise subprocess.CalledProcessError(101, ["cargo"])
        with self.assertRaises(subprocess.CalledProcessError):
            size.together({"a": fails, "b": lambda: ran.append("b")})
        self.assertEqual(ran, [])
        # Beside it, a call that had begun ends before the failure is raised.
        begun, go = threading.Event(), threading.Event()

        def waits():
            begun.set()
            go.wait(30)
            ran.append("b")

        def fails_once_the_other_runs():
            begun.wait(30)
            go.set()
            raise subprocess.CalledProcessError(101, ["cargo"])
        with self.assertRaises(subprocess.CalledProcessError):
            size.together({"a": fails_once_the_other_runs, "b": waits}, jobs=2)
        self.assertEqual(ran, ["b"])


PACKAGE = json.dumps({"name": "web", "version": "1.0.0", "files": ["fennec.js", "fennec.wasm", "collate/"]})


class Package(unittest.TestCase):
    def web(self):
        return tree(self, files={
            "web/package.json": PACKAGE, "web/fennec.js": "export {}\n", "web/fennec.test.js": "// a test\n",
            # What another build left: not this report's module, nor its tables.
            "web/fennec.wasm": b"another build's", "web/fennec-lite.wasm": b"a test build",
            "web/collate/gone.bin": b"x" * 300, "web/node_modules/dep/index.js": "x",
            "web/browser/node_modules/dep/index.js": "x",
            "crates/fennec-core/src/collate/latin.bin": b"l" * 100,
            "crates/fennec-core/src/collate/tr.bin": b"t" * 50,
            "crates/fennec-core/src/collate/layout.rs": "// no table\n",
            "crates/fennec-core/src/tz/zones.bin": b"z" * 70})

    def test_it_is_packed_in_a_copy_laid_out_as_make_wasm_leaves_web(self):
        root, seen = self.web(), {}

        def npm(cmd, cwd=None, **kw):
            seen["cmd"] = cmd
            for at, _, files in os.walk(cwd):
                for f in files:
                    with open(os.path.join(at, f), "rb") as body:
                        seen[os.path.relpath(os.path.join(at, f), cwd)] = body.read()
            return types.SimpleNamespace(stdout=json.dumps([{"unpackedSize": 1234, "entryCount": 6}]))
        with mock.patch.object(size.shutil, "which", lambda tool: "/usr/bin/" + tool):
            self.assertEqual(size.packed(root, b"\0asm the module", run=npm), (1234, 6))
        self.assertEqual(seen.pop("cmd"), ["npm", "pack", "--dry-run", "--json", "--ignore-scripts"])
        self.assertEqual(seen.pop("fennec.wasm"), b"\0asm the module")
        self.assertEqual(sorted(seen), ["collate/latin.bin", "collate/tr.bin", "collate/zones.bin", "fennec.js",
                                        "fennec.test.js", "package.json"])
        # Neither the tree's module nor its tables were written over.
        with open(os.path.join(root, "web", "fennec.wasm"), "rb") as f:
            self.assertEqual(f.read(), b"another build's")
        self.assertEqual(os.listdir(os.path.join(root, "web", "collate")), ["gone.bin"])

    @unittest.skipUnless(shutil.which("npm"), "npm is not installed")
    def test_npm_counts_the_module_given_and_the_tables_with_the_package_s_files(self):
        served = b"\0asm" + b"m" * 996
        unpacked = len(PACKAGE) + len("export {}\n") + len(served) + 100 + 50 + 70
        self.assertEqual(size.packed(self.web(), served), (unpacked, 6))
        self.assertEqual(size.packed(self.web(), served + b"m" * 4096), (unpacked + 4096, 6))

    def test_a_tree_with_no_package_or_a_machine_with_no_npm_has_no_figure(self):
        with mock.patch.object(size.shutil, "which", lambda tool: "/usr/bin/" + tool):
            self.assertIsNone(size.packed(tree(self, files={"web/fennec.js": "x"}), b""))
        with mock.patch.object(size.shutil, "which", lambda tool: None):
            self.assertIsNone(size.packed(self.web(), b""))

    def test_the_tables_copied_are_those_the_makefile_s_wasm_copies(self):
        with open(os.path.join(size.ROOT, "Makefile"), encoding="utf-8") as f:
            recipe = re.search(r"^wasm:.*\n((?:\t.*\n)+)", f.read(), re.M).group(1)
        copied = set(re.findall(r"\bcp (\S+) web/([\w-]+)/", recipe))
        self.assertEqual(copied, set(size.BESIDE))
        self.assertIn("cp $(WASM_OUT) web/fennec.wasm", recipe)


def no_build(*a, **kw):
    raise AssertionError(f"the studio's count ran {a[0]}")


class Studio(unittest.TestCase):
    """The studio's first load is site/build.py's count: what this tree's
    crates/fennec-http/build.rs embeds of the tree named."""

    site = property(lambda self: size.site_build())
    RUSTC = os.path.exists(os.path.expanduser("~/.cargo/bin/rustc")) or shutil.which("rustc")

    def studio(self, **files):
        """A tree holding each file this tree's build script lists as this
        tree has it, and nothing else of this tree -- no build script, as a
        base from before there was one -- then `files` (`{path: bytes}`,
        None for a file it lacks)."""
        held = {}
        for path in self.site.studio_listed()[0].values():
            with open(os.path.join(size.ROOT, path), "rb") as f:
                held[path] = f.read()
        held.update(files)
        return tree(self, files={path: body for path, body in held.items() if body is not None})

    def said(self, root):
        """What `first_load` says of a tree it does not count, nothing
        compiled or run for it."""
        err = io.StringIO()
        with contextlib.redirect_stderr(err), mock.patch.object(self.site.subprocess, "run", no_build):
            self.assertIsNone(size.first_load(root))
        return err.getvalue()

    def test_the_files_counted_are_read_from_this_tree_s_build_script(self):
        listed, sources = self.site.studio_listed()
        self.assertEqual(sources, ["build.rs", "src/gzip/deflate.rs", "src/gzip/inflate.rs"])
        # An entry on one line, and one rustfmt wrapped over five.
        self.assertEqual(listed["index.html"], "studio/index.html")
        self.assertEqual(listed["client.js"], "web/client.js")
        self.assertEqual(listed["plex-mono-400.woff2"], "site/fonts/plex-mono-400-latin.woff2")
        for path in list(listed.values()) + [os.path.join("crates", "fennec-http", s) for s in sources]:
            self.assertTrue(os.path.isfile(os.path.join(size.ROOT, path)), path)

    @unittest.skipUnless(RUSTC, "no rustc here")
    def test_it_is_site_build_py_s_count_over_the_tree_named(self):
        with open(os.path.join(size.ROOT, "studio", "app.js"), "rb") as f:
            app = f.read()
        more = "".join(f"export const more{i} = {i * 7919};\n" for i in range(200)).encode()
        root = self.studio(**{"studio/app.js": app + more, "studio/unlisted.js": b"export const unlisted = 3;\n" * 500})
        walk = lambda: sorted(os.path.join(at, name) for at, dirs, files in os.walk(root) for name in dirs + files)
        before = walk()
        # This tree's is the figure the docs and the budget hold.
        here, there = self.site.studio_sent(size.ROOT), self.site.studio_sent(root)
        self.assertEqual(size.first_load(size.ROOT), self.site.studio_gz_bytes())
        # Another tree's, by this tree's script though it has none: a
        # base's is not the head's figure, and differs by its own files.
        self.assertEqual({name for name in here if here[name] != there[name]}, {"app.js"})
        self.assertGreater(there["app.js"], here["app.js"])
        self.assertEqual(size.first_load(root) - size.first_load(size.ROOT), there["app.js"] - here["app.js"])
        # Nothing was written into the tree counted.
        self.assertEqual(walk(), before)

    def test_a_tree_with_no_studio_has_no_figure(self):
        self.assertIsNone(size.first_load(tree(self, files={"web/client.js": "x"})))

    def test_a_tree_lacking_a_file_its_page_names_is_said_and_has_no_figure(self):
        # A base whose module the pull request moved from studio/ to web/.
        # The mark is no part of a first load: lacking it is not said.
        with open(os.path.join(size.ROOT, "web", "http.js"), "rb") as f:
            moved = f.read()
        root = self.studio(**{"web/http.js": None, "studio/http.js": moved, "site/mark.svg": None})
        self.assertEqual(self.said(root), "studio's first load is not counted: "
                         f"{os.path.realpath(root)} has no web/http.js, where this tree's "
                         "crates/fennec-http/build.rs reads what its page names\n")
        # site/build.py itself refuses such a tree.
        with self.assertRaises(SystemExit):
            self.site.studio_gz_bytes(root)

    def test_this_tree_lacking_any_file_its_script_lists_is_refused(self):
        # Its own tree is the one a server is built from: no build of it
        # reads a file that is not there, whatever the page names.
        root = self.studio(**{"studio/admin.js": None})
        with mock.patch.object(self.site, "REPO", root), mock.patch.object(self.site.subprocess, "run", no_build), \
                self.assertRaises(self.site.Uncounted) as refused:
            self.site.studio_sent(root)
        self.assertEqual(str(refused.exception), f"{os.path.realpath(root)} has no studio/admin.js, "
                         "which this tree's crates/fennec-http/build.rs lists")

    @unittest.skipUnless(RUSTC, "no rustc here")
    def test_a_tree_lacking_a_file_its_page_does_not_name_is_counted_by_what_it_has(self):
        # The base of a pull request that adds a module to the first load,
        # a view fetched as it opens and a font: the row is for that pull
        # request, and its base is counted without the three.
        with open(os.path.join(size.ROOT, "studio", "index.html"), "rb") as f:
            page = f.read()
        named = b'<link rel="modulepreload" href="grid.js">\n'
        self.assertIn(named, page)
        root = self.studio(**{"studio/index.html": page.replace(named, b""), "studio/grid.js": None,
                              "studio/admin.js": None, "site/fonts/plex-mono-500-latin.woff2": None})
        walk = lambda: sorted(os.path.join(at, name) for at, dirs, files in os.walk(root) for name in dirs + files)
        before, err = walk(), io.StringIO()
        with contextlib.redirect_stderr(err):
            head, base = size.first_load(size.ROOT), size.first_load(root)
        self.assertEqual(err.getvalue(), "")
        # What it lacks is no file of its count, and no other file's bytes
        # moved but its page's, a line shorter.
        here, there = self.site.studio_sent(size.ROOT), self.site.studio_sent(root)
        self.assertEqual(set(here) - set(there), {"grid.js", "admin.js", "plex-mono-500.woff2"})
        self.assertEqual({name for name in there if there[name] != here[name]}, {"index.html"})
        # The module the head's page names is the difference: the view and
        # the font are on neither side's first load.
        self.assertEqual(head - base, here["grid.js"] + here["index.html"] - there["index.html"])
        self.assertGreater(here["grid.js"], 1000)
        row = rows(size.weighed(weighing(studio=head), weighing(studio=base), "main", WHERE))
        self.assertEqual(row["studio's first load, as `fennec-server` sends it"],
                         [size.spaced(head), size.spaced(base), "+" + size.spaced(head - base), ""])
        # The stand-ins are the count's own folder's, never the tree's.
        self.assertEqual(walk(), before)

    @unittest.skipUnless(RUSTC, "no rustc here")
    def test_a_count_begun_beside_another_takes_nothing_of_it(self):
        # site/build.py, this file and `--all` count in one checkout: the
        # second count here begins when the first has built its script and
        # laid out its tree, and ends before the first runs it.
        small, large = (self.studio(**{"studio/app.js": f"export const app = {n};\n".encode() * n}) for n in (10, 500))
        run, counted, folders = self.site.subprocess.run, {}, []

        def beside(cmd, **kw):
            if os.path.basename(cmd[0]) == "build-script":
                folders.append(os.path.dirname(cmd[0]))
                if len(folders) == 1:
                    counted[large] = self.site.studio_sent(large)
            return run(cmd, **kw)
        with mock.patch.object(self.site.subprocess, "run", beside):
            counted[small] = self.site.studio_sent(small)
        self.assertEqual(set(counted[small]), set(self.site.studio_listed()[0]))
        self.assertEqual(set(counted[large]), set(counted[small]))
        self.assertEqual({name for name in counted[small] if counted[small][name] != counted[large][name]},
                         {"app.js"})
        self.assertLess(counted[small]["app.js"], counted[large]["app.js"])
        # Each in its own folder, and neither left behind.
        self.assertEqual(len(set(folders)), 2)
        self.assertEqual([folder for folder in folders if os.path.exists(folder)], [])

    def test_a_tree_whose_page_names_a_file_the_script_does_not_list_is_said_and_has_no_figure(self):
        # A base whose module the pull request took out of the studio.
        with open(os.path.join(size.ROOT, "studio", "index.html"), "rb") as f:
            page = f.read()
        root = self.studio(**{"studio/index.html": b'<link rel="modulepreload" href="gone.js">\n' + page,
                              "studio/gone.js": b"export const gone = 1;\n"})
        self.assertEqual(self.said(root), "studio's first load is not counted: "
                         f"studio/index.html of {os.path.realpath(root)} names gone.js, "
                         "which this tree's crates/fennec-http/build.rs does not list\n")

    def test_a_machine_with_no_rustc_has_no_figure_and_the_row_reads_so(self):
        root = self.studio()
        with mock.patch.object(self.site.os.path, "exists", lambda path: False), \
                mock.patch.object(self.site.shutil, "which", lambda tool: None), \
                mock.patch.object(self.site.subprocess, "run", no_build):
            self.assertIsNone(size.first_load(root))
        none = weighing(studio=None)
        row = "studio's first load, as `fennec-server` sends it"
        self.assertEqual(rows(size.weighed(none, weighing(studio=None), "main", WHERE))[row], ["--", "--", "--", ""])
        self.assertEqual(rows(size.weighed(none, weighing(), "main", WHERE))[row], ["--", "76 955", "--", ""])
        self.assertEqual(rows(size.weighed(none, None, None, WHERE))[row], ["--"])


class All(unittest.TestCase):
    """`--all` over stand-ins for every build and measurement: a native
    build's code is 100 bytes in the base's tree and `grown` in the
    head's."""

    def report(self, base="HEAD^1", jobs=1, grown=1600, base_rustc=None, env=None, shipped=None):
        """`(the report, the cargo calls, the module builds)`, each build in
        the order it began; `self.began` is both in one order."""
        calls, lock, self.began = [], threading.Lock(), []

        def run(cmd, cwd=None, env=None, **kw):
            if cmd[0] == "git":
                self.tree = cmd[5] if cmd[1:3] == ["worktree", "add"] else self.tree
                return types.SimpleNamespace(stdout="")
            if cmd[-1] == "-V":
                chain = (env or {}).get("RUSTUP_TOOLCHAIN") or (base_rustc if cwd != size.ROOT and base_rustc
                                                               else "1.100.0")
                return types.SimpleNamespace(stdout=f"rustc {chain} (test)\n")
            with lock:
                calls.append(("head" if cwd == size.ROOT else "base", cmd[cmd.index("-p") + 1],
                              cmd[cmd.index("--target") + 1] if "--target" in cmd else None,
                              env.get("RUSTUP_TOOLCHAIN"), env["CARGO_TARGET_DIR"]))
                self.began.append(calls[-1][:2])
            return types.SimpleNamespace(stdout="")
        head = lambda root: root == size.ROOT
        modules, self.held = [], []

        def measure(root, target, features=None):
            with lock:
                modules.append(("head" if head(root) else "base", target))
                self.began.append((modules[-1][0], "the module"))
            return module(872_281 + (2_000 if head(root) else 0), 361_721, 299_057, modules[-1][0])
        stand_ins = dict(
            measure=measure,
            as_shipped=shipped or (lambda root, target, served: self.held.append(
                ("head" if head(root) else "base", target, served))),
            others=lambda root, target: {"fennec-lite.wasm": (636_357, 266_215, 222_569)},
            measure_native=lambda path, root: measured((OPEN, grown if head(root) else 100)),
            packed=lambda root, served: (1_406_112 + (2_000 if head(root) else 0), 26),
            first_load=lambda root: 76_955,
            host=lambda: "x86_64-unknown-linux-gnu")
        with mock.patch.multiple(size, **stand_ins), mock.patch.dict(os.environ, env or {}):
            text = size.all_report(base, base and "main", MUSL, jobs, run)
        return text, calls, modules

    def test_both_sides_are_built_by_their_own_toolchain_file_the_programs_for_the_triple(self):
        # RUSTUP_TOOLCHAIN in the caller's environment is not the builds'.
        text, calls, modules = self.report(env={"RUSTUP_TOOLCHAIN": "nightly-2026-11-01"})
        out = os.path.join(size.ROOT, "target", "size-report")
        self.assertEqual(sorted(calls), sorted(
            (side, package, triple, None, os.path.join(out, target))
            for side, target in (("head", "native"), ("base", "native-base"))
            for package, triple in (("fennec-cli", MUSL), ("fennec-server", MUSL), ("fennec-ffi", None))))
        self.assertEqual(sorted(modules), [("base", os.path.join(out, "base")), ("head", os.path.join(out, "head"))])
        self.assertIn("## Six artifacts, in bytes, against `main`\n\n"
                      "Built by `rustc 1.100.0 (test)`, `main` by `rustc 1.100.0 (test)`.\n", text)

    def test_a_base_built_by_another_compiler_is_said(self):
        text, _, _ = self.report(base_rustc="1.99.1")
        self.assertIn("Built by `rustc 1.100.0 (test)`, `main` by `rustc 1.99.1 (test)`: the difference is "
                      "the compiler's as well as the code's.\n", text)

    def test_a_change_that_makes_a_binary_bigger_shows_in_its_row_and_in_its_report(self):
        text, _, _ = self.report()
        table = text[text.index("| artifact |"):].split("\n\n")[0]
        got = rows(table)
        self.assertEqual(got[f"`fennec`, `{MUSL}`, stripped"], ["11 600", "10 100", "+1 500", "its code +1 500"])
        self.assertEqual(got[f"`fennec-server`, `{MUSL}`, stripped"][2], "+1 500")
        self.assertEqual(got["the native library (`libfennec_ffi.so`), `x86_64-unknown-linux-gnu`, stripped"][2],
                         "+1 500")
        self.assertEqual(got["the browser module (`fennec.wasm`), raw"], ["874 281", "872 281", "+2 000", ""])
        self.assertEqual(got["`@fennecdb/web`, unpacked (`npm pack`)"][2], "+2 000")
        self.assertEqual(got["studio's first load, as `fennec-server` sends it"][2], "0")
        # Under the table, each build's own report says where: one folded section an artifact built.
        self.assertEqual(text.count("<details><summary>"), 4)
        self.assertEqual(text.count("</details>"), 4)
        server = text[text.index(f"### `fennec-server`, `--profile release`, for `{MUSL}`, against `main`"):]
        self.assertEqual(last_column(server, "| crate |"), {"fennec_core": 1500})
        self.assertIn("### `fennec-ffi`, `--profile ffi`, for `x86_64-unknown-linux-gnu`, against `main`", text)
        self.assertIn("### Without the indexes (`make wasm-lite`), and without any feature, against `main`", text)

    def test_the_base_s_first_load_is_said_to_be_the_head_s_script_s_count(self):
        # The row's label is the head's column: the base's is not what the
        # base's server sends, and the summary is read without the docs.
        text, _, _ = self.report()
        said = ("Studio's first load is counted by this tree's build script (`crates/fennec-http/build.rs`) "
                "over each side's files: `main`'s is not what its own server sends, and a change of how the "
                "files are packed reads 0 in that row and moves `fennec-server`'s. ")
        self.assertIn(said, text[text.index("| artifact |"):text.index("<details>")])
        alone, _, _ = self.report(base=None)
        self.assertNotIn("Studio's first load is counted", alone)

    def test_the_same_builds_are_no_difference(self):
        text, _, _ = self.report(grown=100)
        got = rows(text[text.index("| artifact |"):].split("\n\n")[0])
        self.assertEqual(got[f"`fennec`, `{MUSL}`, stripped"], ["10 100", "10 100", "0", ""])

    def test_builds_beside_each_other_give_the_report_one_at_a_time_gives(self):
        one, calls, _ = self.report(jobs=1)
        # One at a time, the native builds come first, the head's before
        # the base's, then each side's module: begun in that order beside
        # each other, the longest builds are the first to have a core.
        self.assertEqual(self.began, [(side, package) for side in ("head", "base")
                                      for package in ("fennec-cli", "fennec-server", "fennec-ffi")]
                         + [("head", "the module"), ("base", "the module")])
        four, beside, _ = self.report(jobs=4)
        self.assertEqual(four, one)
        self.assertEqual(sorted(beside), sorted(calls))

    def test_the_head_s_module_is_held_to_the_one_make_wasm_builds(self):
        # The table's gzip and brotli are the shipped module's by that, the
        # base's read beside them from the same kind of build: one more
        # build a run, not two.
        for base in ("HEAD^1", None):
            self.report(base=base)
            self.assertEqual(self.held, [("head", os.path.join(size.ROOT, "target", "size-report", "head"),
                                          b"\0asmhead")])

    def test_a_module_that_is_not_the_shipped_one_is_no_report(self):
        refused = SystemExit("size_report.py: the module built with its names is not the one `make wasm` builds")
        for jobs in (1, 4):
            with self.assertRaises(SystemExit) as raised:
                self.report(jobs=jobs, shipped=mock.Mock(side_effect=refused))
            self.assertIs(raised.exception, refused)

    def test_without_a_base_only_this_tree_is_built(self):
        text, calls, modules = self.report(base=None)
        self.assertEqual({c[0] for c in calls}, {"head"})
        self.assertEqual(len(calls), 3)
        self.assertEqual([m[0] for m in modules], ["head"])
        self.assertIn("## Six artifacts, in bytes\n\nBuilt by `rustc 1.100.0 (test)`.\n", text)
        self.assertIn("| artifact | bytes |\n", text)
        self.assertNotIn("noise", text)


class Names(unittest.TestCase):
    """The module's build over a stand-in for cargo, which leaves the file
    a build would."""

    FLAGS = ("RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS")

    def build(self, environment=None, **kw):
        """`(cargo's arguments, the flags and profiles its environment
        names)` of one `build`, in the caller's `environment`."""
        target, seen = tree(self), {}

        def cargo(cmd, cwd=None, env=None, check=None):
            seen.update(cmd=cmd, cwd=cwd, check=check,
                        env={k: v for k, v in env.items() if k in self.FLAGS or k.startswith("CARGO_PROFILE_")})
            os.makedirs(os.path.dirname(os.path.join(env["CARGO_TARGET_DIR"], size.WASM)))
            with open(os.path.join(env["CARGO_TARGET_DIR"], size.WASM), "wb") as f:
                f.write(b"\0asm as built")
        with mock.patch.dict(os.environ), mock.patch.object(size.subprocess, "run", cargo):
            for name in [k for k in os.environ if k in self.FLAGS or k.startswith("CARGO_PROFILE_")]:
                del os.environ[name]
            os.environ.update(environment or {})
            self.assertEqual(size.build("/a/tree", target, **kw), b"\0asm as built")
        self.assertEqual((seen["cmd"][0], seen["cwd"], seen["check"]), (size.CARGO, "/a/tree", True))
        return seen["cmd"][1:], seen["env"]

    def makefile(self):
        """The cargo build the Makefile's `wasm` runs, as arguments."""
        with open(os.path.join(size.ROOT, "Makefile"), encoding="utf-8") as f:
            recipe = re.search(r"^wasm:\n(?:\t@rm .*\n)?\t@\$\(CARGO\) (build .+?) \$\(WASM_FEATURES\)", f.read(), re.M)
        return recipe.group(1).split()

    def test_the_names_are_kept_by_a_flag_after_the_profile_s_and_never_by_a_profile(self):
        # A profile is in the name of every crate's symbols, and a module
        # built by another is laid out otherwise: the shipped one's length,
        # not its gzip or its brotli.
        args, env = self.build()
        self.assertEqual(env, {})
        kept = ["--config", "target.wasm32-unknown-unknown.rustflags=['-Cstrip=debuginfo']"]
        self.assertEqual([a for a in args if a != "-q"], self.makefile() + kept)
        # The list the flag joins is the tree's own, for the triple built.
        with open(os.path.join(size.ROOT, ".cargo", "config.toml"), encoding="utf-8") as f:
            self.assertRegex(f.read(), r"(?m)^\[target\.wasm32-unknown-unknown\]\nrustflags = \[")
        self.assertEqual(args[args.index("--target") + 1], "wasm32-unknown-unknown")

    def test_features_are_built_without_the_defaults_names_and_all(self):
        args, env = self.build(features=["text", "geo"])
        self.assertEqual(args[-5:-2], ["--no-default-features", "--features", "text,geo"])
        self.assertEqual((args[-2], env), ("--config", {}))
        self.assertEqual(self.build(features=[])[0][-5:-2], ["--no-default-features", "--features", ""])

    def test_flags_the_caller_s_environment_has_are_cargo_s_and_the_flag_goes_after_them(self):
        # Cargo reads the environment's in place of every config's, the
        # tree's and a `--config` alike: a flag given there alone would
        # leave the report a module with no names.
        args, env = self.build({"RUSTFLAGS": "-C target-feature=+simd128"})
        self.assertEqual(env, {"RUSTFLAGS": "-C target-feature=+simd128 -Cstrip=debuginfo"})
        self.assertNotIn("--config", args)
        args, env = self.build({"RUSTFLAGS": ""})
        self.assertEqual((env, "--config" in args), ({"RUSTFLAGS": "-Cstrip=debuginfo"}, False))
        # The encoded ones are read before the plain, one flag a field.
        args, env = self.build({"CARGO_ENCODED_RUSTFLAGS": "-C\x1ftarget-feature=+simd128", "RUSTFLAGS": "-g"})
        self.assertEqual(env, {"CARGO_ENCODED_RUSTFLAGS": "-C\x1ftarget-feature=+simd128\x1f-Cstrip=debuginfo",
                               "RUSTFLAGS": "-g"})
        self.assertNotIn("--config", args)
        self.assertEqual(self.build({"CARGO_ENCODED_RUSTFLAGS": ""})[1],
                         {"CARGO_ENCODED_RUSTFLAGS": "-Cstrip=debuginfo"})

    def test_without_its_names_it_is_the_build_the_makefile_s_wasm_runs(self):
        for environment in ({}, {"RUSTFLAGS": "-g"}, {"CARGO_ENCODED_RUSTFLAGS": "-g"}):
            args, env = self.build(environment, names=False)
            self.assertEqual([a for a in args if a != "-q"], self.makefile())
            self.assertEqual(env, environment)

    def test_a_build_with_its_names_that_is_not_the_shipped_module_is_refused(self):
        built = []

        def build(root, target, features=None, names=True):
            built.append((root, target, features, names))
            return b"\0asm the shipped module"
        with mock.patch.object(size, "build", build):
            self.assertIsNone(size.as_shipped("/a/tree", "/a/target", b"\0asm the shipped module"))
            # Its length and other bytes: what another profile's build was.
            with self.assertRaises(SystemExit) as otherwise:
                size.as_shipped("/a/tree", "/a/target", b"\0asm the shipped eludom")
            self.assertIn("6 of its 23 bytes differ", str(otherwise.exception))
            with self.assertRaises(SystemExit) as longer:
                size.as_shipped("/a/tree", "/a/target", b"\0asm the shipped module and more")
            self.assertIn("9 of its 23 bytes differ", str(longer.exception))
        self.assertEqual(built, [("/a/tree", "/a/target", None, False)] * 3)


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


class Main(unittest.TestCase):
    def test_all_is_built_by_no_toolchain_the_caller_s_shell_exports(self):
        # The module's builds take the environment as it is, where a native
        # one is handed its own: `main` takes the variable out before any.
        seen = []
        report = lambda *args, **kw: seen.append(os.environ.get("RUSTUP_TOOLCHAIN", "unset")) or "the report\n"
        with mock.patch.dict(os.environ, {"RUSTUP_TOOLCHAIN": "nightly-2026-11-01"}), \
                mock.patch.object(size, "all_report", report), \
                mock.patch.object(sys, "argv", ["size_report.py", "HEAD^1", "main", "--all"]), \
                contextlib.redirect_stdout(io.StringIO()) as out:
            os.environ.pop("GITHUB_STEP_SUMMARY", None)
            size.main()
        self.assertEqual((seen, out.getvalue()), (["unset"], "the report\n\n"))


class Options(unittest.TestCase):
    def test_a_binary_takes_the_base(self):
        self.assertEqual(size.options(["v0.1.12", "--bin", "fennec-server"]),
                         ("v0.1.12", "v0.1.12", None, None, ["fennec-server"], False, None, 1))
        self.assertEqual(size.options(["--bin", "fennec-server fennec-ffi", "main", "the branch"])[::4],
                         ("main", ["fennec-server", "fennec-ffi"]))
        self.assertEqual(size.options([])[4], [])

    def test_an_unknown_binary_is_refused(self):
        with self.assertRaises(SystemExit):
            size.options(["--bin", "fennec-cli"])

    def test_all_takes_the_base_a_triple_and_a_count_of_builds(self):
        self.assertEqual(size.options(["HEAD^1", "main", "--all", "--target", MUSL, "--jobs", "4"]),
                         ("HEAD^1", "main", None, None, [], True, MUSL, 4))
        self.assertEqual(size.options(["--all"]), (None, None, None, None, [], True, None, 1))
        self.assertEqual(size.options(["--bin", "fennec", "--target", MUSL])[4:], (["fennec"], False, MUSL, 1))

    def test_all_is_what_ships_and_a_triple_is_a_native_build_s(self):
        for args in (["--all", "--bin", "fennec"], ["--all", "--why", "flt2dec"], ["--all", "--features", "text"],
                     ["--all", "--features", ""], ["--target", MUSL], ["--all", "--jobs", "0"],
                     ["--all", "--jobs", "many"]):
            with self.assertRaises(SystemExit, msg=args):
                size.options(args)


class Named(unittest.TestCase):
    def test_every_text_names_the_size_job_as_ci_yml_does(self):
        # A paragraph wraps the name over a line, where a grep for it finds
        # nothing: conventions.md kept the name the job had while it
        # weighed the module alone (#766). A former name is said by the
        # sentence that says until when it was the name, and by no other.
        with open(os.path.join(size.ROOT, ".github", "workflows", "ci.yml"), encoding="utf-8") as f:
            job = re.search(r"^  size:\n    name: (.+)$", f.read(), re.M).group(1)
        texts = subprocess.run(["git", "ls-files", "-z", "*.md", "*.html", "*.yml", "*.py", "*.sh", "Makefile"],
                               cwd=size.ROOT, capture_output=True, text=True, check=True).stdout.split("\0")
        named, former = 0, []
        for path in filter(None, texts):
            with open(os.path.join(size.ROOT, path), encoding="utf-8") as f:
                text = f.read()
            for m in re.finditer(r"`size\s*\(([^`()]*)\)`(\s+until\b)?", text):
                name = f"size ({' '.join(m.group(1).split())})"
                named += name == job
                if name != job and not m.group(2):
                    former.append(f"{path}:{text.count(chr(10), 0, m.start()) + 1}: `{name}`")
        self.assertEqual(former, [], f"the job is `{job}`")
        self.assertGreater(named, 2)


if __name__ == "__main__":
    unittest.main()
