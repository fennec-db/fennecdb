#!/usr/bin/env python3
"""The browser module carries neither of the two pieces of the standard
library its rules keep out (crates/fennec-core/CLAUDE.md, *The browser
module*): CI's test job, once `make wasm wasm-lite wasm-min` has built them.

    python3 tools/module_bytes.py web/fennec.wasm [MODULE ...]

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
"""

import os
import sys
from fractions import Fraction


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


def main(argv):
    if not argv or any(a.startswith("-") for a in argv):
        sys.exit(__doc__)
    out = check(argv)
    for p in out:
        print(f"::error::{p}" if os.environ.get("GITHUB_ACTIONS") else p, file=sys.stderr)
    if not out:
        print(f"{', '.join(argv)}: neither the str slice panic nor the float formatting "
              f"of the standard library")
    return 1 if out else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
