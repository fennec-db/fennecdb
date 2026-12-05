#!/usr/bin/env python3
"""The browser module carries neither of the two pieces of the standard
library its rules keep out (crates/fennec-core/CLAUDE.md, *The browser
module*): CI's test job, once `make wasm wasm-lite wasm-min` has built them.

    python3 tools/module_bytes.py [--libcore RLIB] web/fennec.wasm [MODULE ...]

`core::str::slice_error_fail`, the panic of a `str` sliced off a char
boundary, and the formatting of a `char` and Unicode's tables it brings:
16.5 KB of the module, which slices a `str` with `get` and
`split_at_checked` (docs/design/browser-module.md#one-copy-of-a-generic).
And `core::num::flt2dec`, `{}` on a float: Grisu with Dragon behind it and
Dragon's bignum, 20.8 KB, where the crate writes a float with
`num::f64_into` (docs/design/crates.md#zero-dependencies).

A module that ships has no names -- `strip = true`, and the link's
`--compress-relocations` refuses debug information -- so each is found by
bytes only it puts in the module: the slice panic's messages, and
flt2dec's table of Grisu's cached powers of ten and the path of its
source, which its assertions' panics carry. No code of fennec's holds
them: `num.rs`'s tables are Ryu's, powers of five in 125 bits.
docs/design/browser-module.md#the-modules-bytes-held records a module with
one use of each planted, which its probes found, and the modules without,
which none did. A match names the probes, where the first is, and the
command that names the call that brought it in (`make size-report
WHY=...`, which builds the module with its names).

A probe is a toolchain's wording and layout, and one that moved would
pass a module holding the piece: so the check first finds every probe,
whole, in the wasm32 `libcore` of the compiler rust-toolchain.toml pins
(`--libcore` names another), where each piece's code comes from, and
fails a bump whose standard library no longer holds one -- in the bump's
own pull request, which plants the two again and moves the probe.
"""

import os
import subprocess
import sys
from fractions import Fraction

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
TARGET = "wasm32-unknown-unknown"


def cached_powers():
    """Grisu's table, `core::num::flt2dec::strategy::grisu::CACHED_POW10`:
    `(f, e, k)` for k = -308, -300, ..., 332, f the 64-bit mantissa of 10^k
    with its top bit set, rounded to nearest, and 10^k about f * 2^e."""
    out = []
    for k in range(-308, 333, 8):
        v = Fraction(10) ** k
        e = v.numerator.bit_length() - v.denominator.bit_length() - 64
        while v / Fraction(2) ** e >= 2 ** 64:
            e += 1
        while v / Fraction(2) ** e < 2 ** 63:
            e -= 1
        scaled = v / Fraction(2) ** e
        # No power of ten in the table falls on a half, so how a half
        # would round does not matter.
        assert scaled.denominator != 2
        out.append((round(scaled), e, k))
    return out


def grisu_entry(f, e, k):
    """An entry of the table as the module lays it out: the u64, then the
    two i16s, little-endian."""
    return (f.to_bytes(8, "little") + e.to_bytes(2, "little", signed=True)
            + k.to_bytes(2, "little", signed=True))


GRISU = [grisu_entry(*p) for p in cached_powers()]

# Each piece: what it is, its probes (a name and the bytes, any one of
# which is a match), the command that names what reaches it, and what the
# crate does instead.
PIECES = (
    ("core::str::slice_error_fail, the panic of a `str` sliced off a char boundary",
     # Its messages as 1.100.0 words them: an end inside a char, an end
     # past the text. A `[T]`'s slice panics with messages of its own
     # ("range end index ... out of range for slice"), which the module
     # holds.
     (("its message", [b"is not a char boundary"]),
      ("its message", [b"is out of bounds for string of length"])),
     "make size-report WHY=slice_error_fail",
     "a `str` slices with `get` or `split_at_checked`, saying what it does with None "
     "(docs/design/browser-module.md#one-copy-of-a-generic)"),
    ("core::num::flt2dec, the standard library's `{}` on a float",
     # Its source's path, which its assertions' panics carry (1.100.0 keeps
     # it under core/src/num/imp/, earlier releases under core/src/num/),
     # and Grisu's table, any one of its entries.
     (("its source's path", [b"flt2dec/strategy/"]),
      ("Grisu's cached powers of ten", GRISU)),
     "make size-report WHY=flt2dec",
     "a float is written by `num::f64_into` or `f32_into`"),
)


def found(data):
    """`[(piece, [(probe, found, of, first offset)], command, instead)]`,
    each piece of which `data` holds a probe."""
    out = []
    for piece, probes, command, instead in PIECES:
        hits = []
        for name, needles in probes:
            at = [a for a in (data.find(n) for n in needles) if a >= 0]
            if at:
                hits.append((name, len(at), len(needles), min(at)))
        if hits:
            out.append((piece, hits, command, instead))
    return out


def problems(name, data):
    """What `data`, the module at `name`, carries that it must not."""
    out = []
    for piece, hits, command, instead in found(data):
        said = "; ".join(f"{probe}{f' ({n} of {of})' if of > 1 else ''} at byte {at}"
                         for probe, n, of, at in hits)
        out.append(f"{name}: {piece}, is in it -- {said}. `{command}` names the call that "
                   f"brought it in; {instead}")
    return out


def check(paths):
    """Every problem of the modules at `paths`, a file that cannot be read
    or is no module among them."""
    out = []
    for path in paths:
        try:
            with open(path, "rb") as f:
                data = f.read()
        except OSError as e:
            out.append(f"{path}: {e.strerror}")
            continue
        if not data.startswith(b"\0asm"):
            out.append(f"{path}: not a WebAssembly module")
            continue
        out += problems(path, data)
    return out


def stale(name, data):
    """Each probe `data`, the toolchain's `libcore` at `name`, does not
    hold whole: a probe the standard library no longer puts in a module
    that calls the piece, which the module check would never find."""
    out = []
    for piece, probes, command, _ in PIECES:
        for probe, needles in probes:
            gone = [n for n in needles if n not in data]
            if gone:
                said = (f' "{needles[0].decode()}"' if len(needles) == 1
                        else f" ({len(gone)} of {len(needles)} missing)")
                out.append(f"{name}: {probe}{said} of {piece.split(',')[0]} is not in this "
                           f"toolchain's libcore, so a module calling it would pass. Plant one "
                           f"use, build with `make wasm`, find with `{command}` what the piece "
                           f"puts in the module now, and move the probe in tools/module_bytes.py "
                           f"and docs/design/browser-module.md#the-modules-bytes-held")
    return out


def sysroot():
    """The sysroot of the compiler rust-toolchain.toml pins, found as `make
    wasm` finds it (rustup's own first, as the Makefile prefers its cargo),
    or None."""
    home = os.path.expanduser("~/.cargo/bin/rustc")
    try:
        return subprocess.run([home if os.path.exists(home) else "rustc", "--print", "sysroot"],
                              cwd=REPO, capture_output=True, text=True, check=True).stdout.strip()
    except (OSError, subprocess.CalledProcessError):
        return None


def libcores(root):
    """The wasm32 `libcore` rlibs under the sysroot `root`."""
    lib = os.path.join(root, "lib", "rustlib", TARGET, "lib")
    try:
        names = os.listdir(lib)
    except OSError:
        return []
    return [os.path.join(lib, n) for n in sorted(names)
            if n.startswith("libcore-") and n.endswith(".rlib")]


def toolchain(rlibs):
    """Every probe the `libcore` rlibs at `rlibs` do not hold, a file that
    cannot be read among them; none at all is a problem too."""
    if not rlibs:
        return [f"no {TARGET} libcore under {sysroot() or 'any rustc'} to hold the probes to: "
                f"`rustup target add {TARGET}`, which `make wasm` needs too, or `--libcore RLIB`"]
    out = []
    for path in rlibs:
        try:
            with open(path, "rb") as f:
                out += stale(path, f.read())
        except OSError as e:
            out.append(f"{path}: {e.strerror}")
    return out


def main(argv):
    rlibs = None
    if argv[:1] == ["--libcore"] and len(argv) > 1:
        rlibs, argv = [argv[1]], argv[2:]
    if not argv or any(a.startswith("-") for a in argv):
        sys.exit(__doc__)
    if rlibs is None:
        root = sysroot()
        rlibs = libcores(root) if root else []
    out = toolchain(rlibs) + check(argv)
    for p in out:
        print(f"::error::{p}" if os.environ.get("GITHUB_ACTIONS") else p, file=sys.stderr)
    if not out:
        print(f"{', '.join(argv)}: neither the str slice panic nor the float formatting "
              f"of the standard library, every probe of which {', '.join(rlibs)} holds")
    return 1 if out else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
