#!/usr/bin/env python3
"""Where the browser module's bytes go: `make size-report`, and with
`BASE=<git ref>` what changed against another commit.

The module is built once with its function names kept (target/size-report/).
As served it is those bytes with the custom sections dropped -- identical to
the stripped build, to the byte -- so one build gives both the sizes and the
names. The names are kept by a flag after the profile's own, never by another
profile, which lays the functions out in another order (`build`); `--all`
builds the head's module once more as `make wasm` does and fails unless the
two are one file (`as_shipped`). Each function is attributed to where it is
written: a method to its impl block's module, a closure to its function's,
and an adapter of the standard library that runs a closure -- a `fold`, an
`extend`, a `call_once` -- to that closure's, since it holds the closure
inlined. The rest of the standard library is split by what it is for: float
formatting, the rest of `core::fmt`, Unicode tables, the sort, `HashMap`,
drop glue, the allocator, panics.

The test build without the indexes (`make wasm-lite`) is built too, and
the module with no feature at all, and their sizes listed after, against
the base's. `--features a,b` measures the module built with those alone
(`make size-report FEATURES="text geo"`, FEATURES=none for none), and a
native build too (`BIN=fennec-server FEATURES=none`: the server without TLS).

gzip and brotli move by up to 0.3 KB with nothing but the layout of the bytes
changed -- two lines of comment at the top of engine.rs moved brotli 46 bytes,
through the line numbers the panics carry -- so a delta under that is marked
as noise. The report fails nothing: site/build.py holds the sizes the docs
quote, with the same allowance.

`--bin` reports a native build instead -- `fennec`, `fennec-server`,
`fennec-shard` or the native library `fennec-ffi`, several at once -- with
its symbols kept: its sections, the files of the tree it holds whole
(the collation tables, studio's fonts; studio's other files are in it as
the gzip its build makes, and are not looked for), its code by crate, and
the largest functions. With a base, the base is built in a worktree outside the
repository by the same profile, and by the head's pinned release, so that
one compiler builds both sides (a base from before the pin says `stable`);
one that does not build with it is built by its own toolchain file, and
the report says so. Its names are read as the head's across the rename of
`fenec` to `fennec`. The report adds what moved by crate -- the new and
the gone named -- by module within the crates that moved most, and by
function: docs/design/crates.md#where-the-binaries-bytes-went is that
report from v0.1.12 on. `--target` builds them for another triple
(`TARGET=x86_64-unknown-linux-musl`, the release's Linux tarball).

`--all` is what a pull request is weighed by, CI's size job: one table of
six artifacts in bytes, against the base's and with the difference -- the
module, `fennec` and `fennec-server` (for `--target`), the native library
for this machine, what `npm pack` says @fennecdb/web unpacks to and
studio's first load -- and under it the module's report and each native
build's, as above. Each side is built by its own rust-toolchain.toml, the
native builds too: a pull request moving the pin is weighed with the
compiler it brings. `--jobs N` runs N cargo builds at once, a profile of a
side each (CI: the runner's cores; one at a time unless told).

    make size-report                 # the module as it stands
    make size-report BASE=main       # and against main, built in a worktree
    make size-report WHY=flt2dec     # which of fennec's functions pull that in
    make size-report BIN=fennec-server    # a native binary's code by crate
    make size-report BIN="fennec-server fennec" BASE=v0.1.12   # and since then
    make size-report ALL=1 BASE=main      # the six artifacts in one table
"""

import collections
import concurrent.futures
import contextlib
import functools
import glob
import gzip
import hashlib
import importlib.util
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import warnings

ROOT = os.path.normpath(os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", ".."))
HOME_CARGO = os.path.expanduser("~/.cargo/bin/cargo")
CARGO = os.environ.get("CARGO") or (HOME_CARGO if os.path.exists(HOME_CARGO) else "cargo")
WASM = os.path.join("wasm32-unknown-unknown", "wasm", "fennec_wasm.wasm")
# What gzip and brotli move by with the layout of the code alone, in bytes.
NOISE = 0.3 * 1024
TOP = 10

# The standard library's code by what it is for, first match wins, over the
# path a function is written in. AREAS are what a size change would go after
# by name; the parts after them hold whatever else of it the module uses.
AREAS = [
    ("std: float formatting", r"^core::num::(imp::)?(flt2dec|bignum|diy_float|fmt)|^core::fmt::float"),
    ("std: float parsing", r"^core::num::(imp::)?dec2flt"),
    ("std: core::fmt, the rest", r"^(core|alloc)::fmt"),
    ("std: Unicode tables", r"^core::unicode|::to_(lower|upper)case$|::map_uppercase_sigma$"),
    ("std: sort", r"^core::slice::sort"),
    ("std: HashMap", r"^hashbrown::|^std::collections::hash|^std::hash::random|"
                     r"^core::hash::(sip|BuildHasher)|^std::sys::random"),
    ("std: drop glue", r"^core::ptr::drop_(in_place|glue)"),
    ("std: allocator", r"^dlmalloc::|^std::sys::alloc|^alloc::alloc|^__rustc::__r(dl|ust)_(alloc|dealloc|realloc)"),
    ("std: panics", r"^(core|std)::panicking|^(core|std)::panic|^__rustc::|_fail(_rt)?$|_failed$"),
]
REST = [
    ("std: Vec, String, Box", r"^alloc::"),
    ("std: core, the rest", r"^core::"),
    ("std: std, the rest", r"^std::"),
    ("compiler_builtins, libm", r"^compiler_builtins::"),
]

BASIC = dict(a="i8", b="bool", c="char", d="f64", e="str", f="f32", h="u8", i="isize",
             j="usize", l="i32", m="u32", n="i128", o="u128", s="i16", t="u16", u="()",
             v="...", x="i64", y="u64", z="!", p="_")
B62 = "0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ"


class V0:
    """Rust's v0 symbol names (RFC 2603), as far as this report reads them:
    a path as text -- with its generic arguments, or with them erased so
    that every copy of a generic reads alike -- where its code is written
    (`home`, crate first), and the homes of the closures among its
    arguments."""

    def __init__(self, sym, erase):
        self.s, self.i, self.erase, self.closures = sym, 0, erase, []

    def peek(self):
        return self.s[self.i] if self.i < len(self.s) else ""

    def eat(self, c):
        if self.peek() == c:
            self.i += 1
            return True
        return False

    def take(self):
        c = self.peek()
        if not c:
            raise ValueError("the name ended early")
        self.i += 1
        return c

    def b62(self):
        if self.eat("_"):
            return 0
        n = 0
        while (c := self.take()) != "_":
            n = n * 62 + B62.index(c)
        return n + 1

    def disambiguator(self):
        return self.b62() + 1 if self.eat("s") else 0

    def ident(self):
        self.eat("u")  # punycode, which is read as written
        start = self.i
        if self.take() != "0":
            while self.peek().isdigit():
                self.i += 1
        n = int(self.s[start:self.i])
        self.eat("_")
        name = self.s[self.i:self.i + n]
        if len(name) != n:
            raise ValueError("an identifier past the end")
        self.i += n
        return name

    def backref(self, parse):
        at = self.i - 1
        to = self.b62()
        if to >= at:
            raise ValueError("a reference forwards")
        back, self.i = self.i, to
        try:
            return parse()
        finally:
            self.i = back

    def list(self, parse):
        out = []
        while not self.eat("E"):
            out.append(parse())
        return out

    def path(self):
        """`(text, home)`."""
        c = self.take()
        if c == "C":
            self.disambiguator()
            name = self.ident()
            return name, [name]
        if c == "M":
            self.disambiguator()
            _, home = self.path()
            return f"<{self.type()}>", home
        if c == "X":
            self.disambiguator()
            _, home = self.path()
            ty = self.type()
            return f"<{ty} as {self.path()[0]}>", home
        if c == "Y":
            ty = self.type()
            trait, home = self.path()
            return f"<{ty} as {trait}>", home
        if c == "N":
            ns = self.take()
            inner, home = self.path()
            n = self.disambiguator()
            name = self.ident()
            if ns.isupper():
                kind = {"C": "closure", "S": "shim"}.get(ns, ns)
                if ns == "C":
                    self.closures.append(home)
                return f"{inner}::{{{kind}{':' + name if name else ''}#{n}}}", home
            return (f"{inner}::{name}", home + [name]) if name else (inner, home)
        if c == "I":
            inner, home = self.path()
            args = self.list(self.generic)
            return (inner if self.erase else f"{inner}<{', '.join(args)}>"), home
        if c == "B":
            return self.backref(self.path)
        raise ValueError(f"a path at {c!r}")

    def generic(self):
        if self.eat("L"):
            self.b62()
            return "'_"
        if self.eat("K"):
            return self.const()
        return self.type()

    def type(self):
        c = self.take()
        if c in BASIC:
            return BASIC[c]
        if c in "CMXYNI":
            self.i -= 1
            return self.path()[0]
        if c == "B":
            return self.backref(self.type)
        if c == "A":
            ty = self.type()
            return f"[{ty}; {self.const()}]"
        if c == "S":
            return f"[{self.type()}]"
        if c == "T":
            tys = self.list(self.type)
            return "(" + ", ".join(tys) + ("," if len(tys) == 1 else "") + ")"
        if c in "RQ":
            if self.eat("L"):
                self.b62()
            return ("&" if c == "R" else "&mut ") + self.type()
        if c in "PO":
            return ("*const " if c == "P" else "*mut ") + self.type()
        if c == "F":
            if self.eat("G"):
                self.b62()
            self.eat("U")
            if self.eat("K") and not self.eat("C"):
                self.ident()
            args = self.list(self.type)
            return f"fn({', '.join(args)}) -> {self.type()}"
        if c == "D":
            if self.eat("G"):
                self.b62()
            traits = []
            while not self.eat("E"):
                traits.append(self.path()[0])
                while self.eat("p"):
                    self.ident()
                    self.type()
            if not self.eat("L"):
                raise ValueError("a dyn without its lifetime")
            self.b62()
            return "dyn " + " + ".join(traits)
        raise ValueError(f"a type at {c!r}")

    def const(self):
        c = self.take()
        if c == "p":
            return "_"
        if c == "B":
            return self.backref(self.const)
        if c in BASIC:
            neg = self.eat("n")
            start = self.i
            while self.peek() and self.peek() in "0123456789abcdef":
                self.i += 1
            digits = self.s[start:self.i]
            if not self.eat("_"):
                raise ValueError("a constant without its end")
            return ("-" if neg else "") + str(int(digits or "0", 16))
        if c in "RQ":
            return "&" + self.const()
        if c in "AT":
            return ("[" if c == "A" else "(") + ", ".join(self.list(self.const)) + ("]" if c == "A" else ")")
        if c == "V":
            name = self.path()[0]
            if self.eat("T"):
                self.list(self.const)
            elif self.eat("S"):
                while not self.eat("E"):
                    self.disambiguator()
                    self.ident()
                    self.const()
            elif not self.eat("U"):
                raise ValueError("a constant's fields")
            return name
        raise ValueError(f"a constant at {c!r}")


# Everything was named `fenec` until 2026-10-31 (#424): v0.1.12 and every
# tree before it build `fenec-server` from crates/fenec-server, and its code
# is `fenec_core`'s. A base's names are read as the head's, so that a crate,
# a module and a function are one row on both sides of the rename.
RENAMED = re.compile(r"\b([Ff])enec(?=_|[A-Z]|\b)")


def renamed(text):
    return RENAMED.sub(r"\1ennec", text)


def demangle(name):
    """`(text, erased, home)`: the path with its generic arguments and
    without them, and where the code is attributed. A name that is not v0 --
    fennec-wasm's exports, compiler_builtins' `memcmp` -- is its own text,
    with a home made up to match."""
    if name.startswith("_R"):
        try:
            full = V0(name[2:], erase=False)
            text, home = full.path()
            erased = V0(name[2:], erase=True).path()[0]
            if (full.closures and not renamed(home[0]).startswith("fennec_")
                    and not any(re.search(p, "::".join(home)) for _, p in AREAS)):
                # An adapter -- a `fold`, an `extend`, a closure's `call_once`
                # -- holds the closure it runs inlined: the code is the
                # closure's, fennec's own more often than not.
                home = full.closures[0]
            return text, erased, home
        except (ValueError, IndexError, RecursionError):
            pass
    if name.startswith("fennec_"):
        return name, name, ["fennec_wasm", name]
    return name, name, ["compiler_builtins", name]


def part_of(home):
    if home[0].startswith("fennec_"):
        return "::".join(home[:2]) if len(home) > 2 else home[0]
    path = "::".join(home)
    for label, pattern in AREAS + REST:
        if re.search(pattern, path):
            return label
    return "the rest"


# The builds measured beside the full module, by the features each is
# built with: `make wasm-lite`, a test build no package ships, and the
# smallest module there is, with no feature (`make wasm FEATURES=none
# SCHEMA=0`).
OTHERS = [("fennec-lite.wasm", ["language"]), ("no feature", [])]


def rustc(root):
    """The rustc a build in `root` takes: rustup's, by that tree's
    rust-toolchain.toml -- the base's own in its worktree, so a toolchain
    bump's report weighs the compiler as much as the code."""
    tool = os.path.join(os.path.dirname(CARGO), "rustc") if os.path.dirname(CARGO) else "rustc"
    try:
        return subprocess.run([tool, "-V"], cwd=root, capture_output=True, text=True,
                              check=True).stdout.strip()
    except (OSError, subprocess.CalledProcessError):
        return "an unknown rustc"


# What keeps a module's names: rustc's last `-C strip` is the one it links
# by, and Cargo writes a target's flags after the profile's.
NAMES = "-Cstrip=debuginfo"


def build(root, target, features=None, names=True):
    """The module built with its names, as bytes: its debug information
    stripped, which the link's `--compress-relocations` refuses, and its
    symbols kept. With `features`, built without the default ones; without
    `names`, as `make wasm` builds it.

    The names are kept by a flag and never by the profile
    (`CARGO_PROFILE_WASM_STRIP`): Cargo hashes a profile into the name of
    every crate's symbols and a target's flags not, rustc orders a build's
    functions by those names, and the module of another profile was the
    shipped one's length with 116 408 of its 872 411 bytes elsewhere -- its
    gzip 69 bytes off the docs' and its brotli 37 (#766). Cargo reads
    RUSTFLAGS in place of the tree's .cargo/config.toml, so where the
    caller's environment has one the flag goes after its own."""
    env = dict(os.environ, CARGO_TARGET_DIR=target)
    keep = []
    if names:
        told = next((v for v in ("CARGO_ENCODED_RUSTFLAGS", "RUSTFLAGS") if v in env), None)
        if told:
            env[told] = ("\x1f" if told.startswith("CARGO") else " ").join(filter(None, [env[told], NAMES]))
        else:
            keep = ["--config", f"target.wasm32-unknown-unknown.rustflags=['{NAMES}']"]
    pick = [] if features is None else ["--no-default-features", "--features", ",".join(features)]
    subprocess.run(
        [CARGO, "build", "-q", "-p", "fennec-wasm", "--target", "wasm32-unknown-unknown", "--profile", "wasm"]
        + pick + keep, check=True, cwd=root, env=env,
    )
    with open(os.path.join(target, WASM), "rb") as f:
        return f.read()


def as_shipped(root, target, served):
    """Raises unless `served` -- a build with its names, its custom
    sections dropped -- is the module `make wasm` builds, byte for byte: one
    more build, by the profile alone. It is what makes the report's gzip
    and brotli the test job's and the docs', and what finds a Cargo that
    names a crate's symbols by its flags too, in the pull request that
    brings it."""
    shipped = build(root, target, names=False)
    if shipped != served:
        differ = sum(a != b for a, b in zip(shipped, served)) + abs(len(shipped) - len(served))
        raise SystemExit(f"size_report.py: the module built with its names is not the one `make wasm` builds: "
                         f"{differ} of its {len(shipped)} bytes differ once the custom sections are dropped, so "
                         "its gzip and brotli are another layout's. What keeps the names (`build`) must leave "
                         "every crate's symbols named as the profile alone names them.")


def uleb(b, p):
    r = s = 0
    while True:
        x = b[p]
        p += 1
        r |= (x & 0x7F) << s
        s += 7
        if x < 0x80:
            return r, p


def read(module):
    """`(served, [(name, body bytes)], data section bytes)`: the module as
    served -- every custom section dropped, which is what the linker's strip
    leaves -- and each function's body under its name."""
    pos, served, bodies, names, data = 8, [module[:8]], [], {}, 0
    imports = 0
    while pos < len(module):
        start, sid = pos, module[pos]
        size, pos = uleb(module, pos + 1)
        end = pos + size
        if sid != 0:
            served.append(module[start:end])
        if sid == 2:  # imported functions take the first indices
            n, p = uleb(module, pos)
            for _ in range(n):
                for _ in range(2):
                    ln, p = uleb(module, p)
                    p += ln
                kind, p = module[p], p + 1
                if kind == 0:
                    _, p = uleb(module, p)
                    imports += 1
                elif kind in (1, 2):
                    p += kind == 1
                    flags, p = module[p], p + 1
                    _, p = uleb(module, p)
                    if flags & 1:
                        _, p = uleb(module, p)
                else:
                    p += 2
        elif sid == 10:
            n, p = uleb(module, pos)
            for _ in range(n):
                ln, p = uleb(module, p)
                bodies.append(ln)
                p += ln
        elif sid == 11:
            data = size
        elif sid == 0:
            ln, p = uleb(module, pos)
            if module[p:p + ln] == b"name":
                p += ln
                while p < end:
                    sub = module[p]
                    sl, p = uleb(module, p + 1)
                    if sub == 1:
                        n, q = uleb(module, p)
                        for _ in range(n):
                            idx, q = uleb(module, q)
                            ln, q = uleb(module, q)
                            names[idx] = module[q:q + ln].decode("utf8", "replace")
                            q += ln
                    p += sl
        pos = end
    return b"".join(served), [(names.get(imports + i, "?"), b) for i, b in enumerate(bodies)], data


def sleb(b, p):
    r = s = 0
    while True:
        x = b[p]
        p += 1
        r |= (x & 0x7F) << s
        s += 7
        if x < 0x80:
            return (r - (1 << s) if x & 0x40 else r), p


# Relocation types (the linker's, tool-conventions/Linking.md): a call, a
# function's address in code, one in data, and an address of data.
CALLS = {0}
TAKES = {1, 12, 18}
POINTS = {2, 19, 26}
DATA_AT = {3, 4, 5, 11, 14, 15, 16, 17, 21, 23, 25}
ADDEND = DATA_AT | {8, 9, 22}


def edges(module):
    """`(names, edges)` of a module linked with --emit-relocs: each function
    by index and each piece of data by `("data", name)`, and every edge from
    one to what it calls, takes the address of or points at. A function's
    address is only ever a constant in its code, which the relocations tell
    apart from any other number."""
    sections, pos = {}, 8
    order = []
    while pos < len(module):
        sid = module[pos]
        size, p = uleb(module, pos + 1)
        if sid == 0:
            ln, q = uleb(module, p)
            sections[module[q:q + ln].decode()] = (q + ln, p + size)
        else:
            sections[sid] = (p, p + size)
        order.append(sid)
        pos = p + size
    code_at, _ = sections[10]
    n, p = uleb(module, code_at)
    bodies = []
    for _ in range(n):
        ln, q = uleb(module, p)
        bodies.append((p - code_at, q + ln - code_at))
        p = q + ln
    data_at, _ = sections[11]
    n, p = uleb(module, data_at)
    segments = []
    for _ in range(n):
        flags, p = uleb(module, p)
        if flags == 2:
            _, p = uleb(module, p)
        if flags in (0, 2):
            while module[p] != 0x0B:
                p += 1
            p += 1
        ln, p = uleb(module, p)
        segments.append(p - data_at)
        p += ln

    symbols, names, pieces = [], {}, []
    p, end = sections["linking"]
    _, p = uleb(module, p)
    while p < end:
        kind, (ln, p) = module[p], uleb(module, p + 1)
        stop = p + ln
        if kind == 8:
            n, p = uleb(module, p)
            for _ in range(n):
                sk, (flags, p) = module[p], uleb(module, p + 1)
                if sk in (0, 2, 4, 5):
                    index, p = uleb(module, p)
                    name = None
                    if not flags & 0x10 or flags & 0x40:
                        ln, p = uleb(module, p)
                        name = module[p:p + ln].decode("utf8", "replace")
                        p += ln
                    symbols.append(index if sk == 0 else None)
                    if sk == 0 and name:
                        names.setdefault(index, name)
                elif sk == 1:
                    ln, p = uleb(module, p)
                    name = module[p:p + ln].decode("utf8", "replace")
                    p += ln
                    if not flags & 0x10:
                        seg, p = uleb(module, p)
                        off, p = uleb(module, p)
                        size, p = uleb(module, p)
                        start = segments[seg] + off
                        pieces.append((start, start + size, ("data", name)))
                    symbols.append(("data", name))
                else:
                    _, p = uleb(module, p)
                    symbols.append(None)
        p = stop
    pieces.sort()
    starts = [a for a, _, _ in pieces]

    import bisect

    def piece_at(off):
        i = bisect.bisect_right(starts, off) - 1
        return pieces[i][2] if i >= 0 and off < pieces[i][1] else None

    imports = 0
    if 2 in sections:
        p, _ = sections[2]
        n, p = uleb(module, p)
        for _ in range(n):
            for _ in range(2):
                ln, p = uleb(module, p)
                p += ln
            kind, p = module[p], p + 1
            if kind == 0:
                _, p = uleb(module, p)
                imports += 1
            elif kind in (1, 2):
                p += kind == 1
                flags, p = module[p], p + 1
                _, p = uleb(module, p)
                if flags & 1:
                    _, p = uleb(module, p)
            else:
                p += 2
    body_starts = [a for a, _ in bodies]

    def function_at(off):
        i = bisect.bisect_right(body_starts, off) - 1
        return imports + i if i >= 0 and off < bodies[i][1] else None

    out = collections.defaultdict(set)
    for section, where in (("reloc.CODE", function_at), ("reloc.DATA", piece_at)):
        if section not in sections:
            continue
        p, _ = sections[section]
        _, p = uleb(module, p)
        n, p = uleb(module, p)
        for _ in range(n):
            ty, (off, p) = module[p], uleb(module, p + 1)
            index, p = uleb(module, p)
            if ty in ADDEND:
                _, p = sleb(module, p)
            to = symbols[index] if index < len(symbols) else None
            at = where(off)
            if at is None or to is None:
                continue
            if ty in CALLS | TAKES | POINTS or (ty in DATA_AT and isinstance(to, tuple)):
                out[at].add((to, "calls" if ty in CALLS else "takes the address of" if ty in TAKES
                             else "points at" if ty in POINTS else "reads"))
    return names, out


def why(root, target, pattern):
    """Markdown: the first of fennec's functions on each way to a function
    whose path matches `pattern`, and the way -- what calls what, whose
    address is taken where, which vtable points at it. The module is linked
    with its relocations, in place of `.cargo/config.toml`'s compressed ones,
    which the linker cannot write together: in `CARGO_ENCODED_RUSTFLAGS`,
    which takes the place of every other source -- Cargo joins the target's
    `RUSTFLAGS` variable to the config's list, and the link was handed both."""
    env = dict(os.environ, CARGO_TARGET_DIR=target, CARGO_PROFILE_WASM_STRIP="false",
               CARGO_ENCODED_RUSTFLAGS="\x1f".join(["-C", "target-feature=+simd128", "-C",
                                                    "link-arg=--emit-relocs"]))
    subprocess.run([CARGO, "build", "-q", "-p", "fennec-wasm", "--target", "wasm32-unknown-unknown",
                    "--profile", "wasm"], check=True, cwd=root, env=env)
    with open(os.path.join(target, WASM), "rb") as f:
        names, out = edges(f.read())
    text = {i: demangle(n) for i, n in names.items()}
    label = lambda node: node[1] if isinstance(node, tuple) else text[node][0]
    mine = lambda node: not isinstance(node, tuple) and text[node][2][0].startswith("fennec_")
    targets = [i for i, (t, _, _) in text.items() if re.search(pattern, t)]
    into = collections.defaultdict(list)
    for a, tos in out.items():
        for b, how in tos:
            into[b].append((a, how))
    step, queue, reached = {t: None for t in targets}, collections.deque(targets), []
    while queue:
        node = queue.popleft()
        for a, how in into[node]:
            if a in step:
                continue
            step[a] = (node, how)
            if mine(a):
                reached.append(a)
            else:
                queue.append(a)
    lines = [f"## What reaches `{pattern}`", "",
             f"{len(targets)} functions match; the first of fennec's own on each way to them:", "",
             "| function | the way |", "| --- | --- |"]
    for a in sorted(reached, key=lambda a: label(a)):
        way, node = [], a
        while step[node]:
            node, how = step[node]
            way.append(f"{how} `{short(label(node), 70)}`")
        lines.append(f"| `{short(label(a), 90)}` | {', '.join(way)} |")
    return "\n".join(lines)


def measure(root, target, features=None):
    served, bodies, data = read(build(root, target, features))
    brotli = None
    if shutil.which("brotli"):
        brotli = len(subprocess.run(["brotli", "-c", "-q", "11"], input=served,
                                    stdout=subprocess.PIPE, check=True).stdout)
    fns, generics, copies, parts = (collections.Counter() for _ in range(4))
    for name, size in bodies:
        text, erased, home = demangle(name)
        fns[text] += size
        generics[erased] += size
        copies[erased] += 1
        parts[part_of(home)] += size
    return {
        "served": served,
        "sha": hashlib.sha256(served).hexdigest(),
        "raw": len(served),
        "gzip": len(gzip.compress(served, 9, mtime=0)),
        "brotli": brotli,
        "code": sum(size for _, size in bodies),
        "data": data,
        "parts": parts,
        "fns": fns,
        "generics": generics,
        "copies": copies,
    }


def served_sizes(served):
    """`(raw, gzip, brotli)` of a module as it is served."""
    brotli = None
    if shutil.which("brotli"):
        brotli = len(subprocess.run(["brotli", "-c", "-q", "11"], input=served,
                                    stdout=subprocess.PIPE, check=True).stdout)
    return len(served), len(gzip.compress(served, 9, mtime=0)), brotli


def others(root, target):
    """The other modules' served sizes, by name: `None`s for one the tree
    cannot build, a base from before a feature its features name."""
    out = {}
    for name, features in OTHERS:
        try:
            out[name] = served_sizes(read(build(root, target, features))[0])
        except subprocess.CalledProcessError:
            out[name] = (None, None, None)
    return out


def others_report(head, base=None):
    """Markdown: the other builds, against the base's."""
    out = ["| module | raw | gzip | brotli |" + (" against the base, bytes |" if base else ""),
           "| --- | ---: | ---: | ---: |" + (" ---: |" if base else "")]
    for name, sizes in head.items():
        line = f"| `{name}` | " + " | ".join(kb(n) for n in sizes) + " |"
        if base:
            was = base.get(name, (None, None, None))
            line += " " + ", ".join(signed(None if a is None or b is None else a - b, NOISE if i else 0)
                                    for i, (a, b) in enumerate(zip(sizes, was))) + " |"
        out.append(line)
    return "\n".join(out)


def kb(n):
    return "--" if n is None else f"{n / 1024:.1f}"


def signed(n, noise=0):
    if n is None:
        return "--"
    if n == 0:
        return ""
    s = f"{n:+,}".replace(",", " ")
    return f"{s}, noise" if abs(n) < noise else s


def short(text, width=120):
    return text if len(text) <= width else text[:width - 3] + "..."


def report(head, base=None):
    delta = lambda k, noise=0: signed(None if base is None or head[k] is None or base[k] is None
                                      else head[k] - base[k], noise)
    out = ["| | raw | gzip | brotli | code | data |", "| --- | ---: | ---: | ---: | ---: | ---: |",
           f"| KB | {kb(head['raw'])} | {kb(head['gzip'])} | {kb(head['brotli'])} "
           f"| {kb(head['code'])} | {kb(head['data'])} |"]
    if base and base["sha"] == head["sha"]:
        return "\n".join(out + ["", "The module is the base's, byte for byte."])
    if base:
        out.append(f"| against the base, bytes | {delta('raw')} | {delta('gzip', NOISE)} "
                   f"| {delta('brotli', NOISE)} | {delta('code')} | {delta('data')} |")

    out += ["", "Code by where it is written:", ""]
    out += ["| | KB | share |" + (" against the base, bytes |" if base else ""),
            "| --- | ---: | ---: |" + (" ---: |" if base else "")]

    def row(label, v, was):
        line = f"| {label} | {kb(v)} | {100 * v / head['code']:.1f}% |"
        return line + (f" {signed(v - was)} |" if base else "")

    keys = set(head["parts"]) | set(base["parts"] if base else ())
    for mine in (True, False):
        group = sorted((k for k in keys if k.startswith("fennec") == mine), key=lambda k: -head["parts"].get(k, 0))
        total = lambda m: sum(m["parts"].get(k, 0) for k in group)
        out.append(row("**fennec's own**" if mine else "**the standard library's**",
                       total(head), total(base) if base else 0))
        out += [row(k, head["parts"].get(k, 0), base["parts"].get(k, 0) if base else 0) for k in group]

    if base:
        moved = collections.Counter()
        for f in set(head["fns"]) | set(base["fns"]):
            moved[f] = head["fns"].get(f, 0) - base["fns"].get(f, 0)
        moved = [(f, v) for f, v in sorted(moved.items(), key=lambda kv: -abs(kv[1])) if v][:TOP]
        if moved:
            out += ["", f"The {len(moved)} functions that changed most:", "",
                    "| bytes | function |", "| ---: | --- |"]
            out += [f"| {signed(v)} | `{short(f)}` |" for f, v in moved]
    else:
        out += ["", f"The {TOP} largest functions:", "", "| KB | function |", "| ---: | --- |"]
        out += [f"| {kb(v)} | `{short(f)}` |" for f, v in head["fns"].most_common(TOP)]

    many = [(g, v) for g, v in head["generics"].most_common() if head["copies"][g] > 1][:TOP]
    out += ["", f"The {TOP} generics whose copies weigh most:", "",
            "| KB | copies | generic |" + (" copies against the base |" if base else ""),
            "| ---: | ---: | --- |" + (" ---: |" if base else "")]
    for g, v in many:
        line = f"| {kb(v)} | {head['copies'][g]} | `{short(g)}` |"
        if base:
            line += f" {signed(head['copies'][g] - base['copies'].get(g, 0))} |"
        out.append(line)
    return "\n".join(out)


# A native artifact, its package and the profile it ships with. fennec-ffi is
# the shared library an app links, built as integrations/ffi-sizes.sh builds
# it: `cargo rustc --crate-type cdylib`, the one crate type of its three a
# file of its own ships as.
BINARIES = {"fennec": ("fennec-cli", "cli"), "fennec-server": ("fennec-server", "release"),
            "fennec-shard": ("fennec-shard", "release"), "fennec-ffi": ("fennec-ffi", "ffi")}
LIBRARIES = {"fennec-ffi"}

# Code that no Rust name mangles, by the crate it comes from: ring's C and
# assembly, every name it exports under its version's prefix, and the C ABI
# fennec-ffi exports. A C object's static functions carry no prefix and lie
# among its exported ones: an unmangled name between two of ring's, with no
# Rust between them, is ring's (`fe_loose_invert`, `ChaCha20_512_neon`).
# What LLVM's outliner made of the code built for size -- the shell's
# fennec-http and TLS crates -- is a row of its own, no crate's either; the
# rest -- `main`, the panic personality, the C library on Linux -- is none's.
UNMANGLED = [(re.compile(r"^ring_core_"), "ring", True), (re.compile(r"^fennec_"), "fennec_ffi", False),
             (re.compile(r"^OUTLINED_FUNCTION_\d+$"), "(outlined by LLVM)", False)]
NOT_RUST = "(unmangled)"

# The crates a report breaks down by module: those that moved most.
MOVERS = 5


def artifact(root, name, triple=None):
    """`(package, profile, file)`: what a build in `root` names `name`'s
    package and the file it writes under target/<profile>/ -- by the names
    before the rename in a tree from before it, a shared library's by the
    triple it is built for."""
    package, profile = BINARIES[name]
    if (not os.path.isdir(os.path.join(root, "crates", package))
            and os.path.isdir(os.path.join(root, "crates", package.replace("fennec", "fenec")))):
        package, file = package.replace("fennec", "fenec"), name.replace("fennec", "fenec")
    else:
        file = name
    if name in LIBRARIES:
        apple = "apple" in triple if triple else sys.platform == "darwin"
        file = "lib" + file.replace("-", "_") + (".dylib" if apple else ".so")
    return package, profile, file


def jni(root, package, triple=None):
    """Whether the shared library takes the `jni` feature where none is
    named: on Linux and Android, as integrations/ffi-sizes.sh builds it
    there -- the functions the Kotlin library calls, in the file the docs
    quote (integrations/ffi-sizes.md) -- and in a tree whose package
    declares it."""
    if not ("linux" in triple or "android" in triple if triple else sys.platform.startswith("linux")):
        return False
    try:
        with open(os.path.join(root, "crates", package, "Cargo.toml"), encoding="utf-8") as f:
            return re.search(r"^jni\s*=", f.read(), re.M) is not None
    except OSError:
        return False


def pinned(root):
    """The release `root`'s rust-toolchain.toml names, or None for a channel
    that is not one (`stable`, as every tree before 2026-11-12 says)."""
    try:
        with open(os.path.join(root, "rust-toolchain.toml"), encoding="utf-8") as f:
            m = re.search(r'^channel\s*=\s*"([^"]+)"', f.read(), re.M)
    except OSError:
        return None
    return m.group(1) if m and re.fullmatch(r"\d+\.\d+\.\d+", m.group(1)) else None


def toolchain_env(toolchain, **more):
    """The environment a build by `toolchain` runs in, and the `rustc -V`
    that names it: rustup's RUSTUP_TOOLCHAIN set to it, or else unset, so
    that the tree's own rust-toolchain.toml decides -- not a variable the
    caller's shell exports, or rustup sets for a `make` run under its proxy."""
    env = dict(os.environ, **more)
    if toolchain:
        env["RUSTUP_TOOLCHAIN"] = toolchain
    else:
        env.pop("RUSTUP_TOOLCHAIN", None)
    return env


def compiler(root, toolchain, run=subprocess.run):
    """The rustc a native build in `root` by `toolchain` takes, by the rule
    that build runs by (`toolchain_env`)."""
    tool = os.path.join(os.path.dirname(CARGO), "rustc") if os.path.dirname(CARGO) else "rustc"
    try:
        return run([tool, "-V"], cwd=root, env=toolchain_env(toolchain), capture_output=True, text=True,
                   check=True).stdout.strip()
    except (OSError, subprocess.CalledProcessError):
        return "an unknown rustc"


def build_native(root, target, name, toolchain=None, run=subprocess.run, features=None, triple=None):
    """The path of `name` built in `root` with its symbols kept, by the
    toolchain named or else the tree's own (`toolchain_env`), with
    `features` alone where they are given, and for `triple` where one is
    (this machine's otherwise)."""
    package, profile, file = artifact(root, name, triple)
    env = toolchain_env(toolchain, CARGO_TARGET_DIR=target, **{f"CARGO_PROFILE_{profile.upper()}_STRIP": "false"})
    how = (["rustc", "-q", "-p", package, "--lib", "--profile", profile, "--crate-type", "cdylib"]
           if name in LIBRARIES else ["build", "-q", "-p", package, "--profile", profile])
    if triple:
        how += ["--target", triple]
    if features is not None:
        how += ["--no-default-features"] + (["--features", ",".join(features)] if features else [])
    elif name in LIBRARIES and jni(root, package, triple):
        how += ["--features", "jni"]
    run([CARGO] + how, check=True, cwd=root, env=env)
    return os.path.join(target, triple or "", profile, file)


def build_base(tree, target, names, toolchain, run=subprocess.run, features=None, triple=None):
    """`({name: path}, how)`: the base's builds, by the head's release where
    they build with it, else by the base's own toolchain file -- and the
    words that say which compiler built them."""
    failed = None
    if toolchain:
        try:
            paths = {n: build_native(tree, target, n, toolchain, run, features, triple) for n in names}
            return paths, (f"by `{compiler(tree, toolchain, run)}` too, the head's release named for it: "
                           "one compiler built both sides")
        except subprocess.CalledProcessError:
            failed = compiler(tree, toolchain, run)
    paths = {n: build_native(tree, target, n, None, run, features, triple) for n in names}
    own = compiler(tree, None, run)
    if failed:
        return paths, (f"by its own toolchain file's `{own}`, since it does not build with "
                       f"`{failed}`: the difference is the compiler's as well as the code's")
    return paths, f"by its own toolchain file's `{own}`, the head naming no release"


def text_symbols(listing, darwin):
    """`[(address, name)]` of the code symbols `nm -n --defined-only`
    lists, without the `_` Mach-O puts before every name."""
    out = []
    for line in listing.splitlines():
        parts = line.split(None, 2)
        if len(parts) == 3 and parts[1] in ("t", "T"):
            name = parts[2][1:] if darwin and parts[2].startswith("_") else parts[2]
            out.append((int(parts[0], 16), name))
    return out


def macho_sections(load):
    """`[(name, address, size)]` of the sections `otool -l` lists that hold
    bytes of the file -- not `__bss` and `__common`, which a load zeroes."""
    out = []
    for m in re.finditer(r"sectname (\S+)\n\s+segname (\S+)\n\s+addr (0x[0-9a-f]+)\n\s+size (0x[0-9a-f]+)", load):
        if m.group(1) not in ("__bss", "__common", "__thread_bss"):
            out.append((f"{m.group(2)},{m.group(1)}", int(m.group(3), 16), int(m.group(4), 16)))
    return out


def elf_sections(listing):
    """`[(name, address, size)]` of the sections `readelf -S -W` lists that
    hold bytes of the file: not NOBITS (`.bss`), nor those a load leaves
    out (the symbol table's, which a stripped build has none of)."""
    out = []
    for m in re.finditer(r"\]\s+(\S+)\s+(\S+)\s+([0-9a-f]+)\s+[0-9a-f]+\s+([0-9a-f]+)\s+[0-9a-f]+\s+(\S*)",
                         listing):
        name, kind, addr, size, flags = m.groups()
        if kind != "NOBITS" and "A" in flags:
            out.append((name, int(addr, 16), int(size, 16)))
    return out


def module_of(home):
    return "::".join(home[:2]) if len(home) > 2 else home[0]


def attribute(symbols, start, size):
    """`(crates, modules, fns)`: the code between `start` and `start + size`
    by crate, by module and by function. A Mach-O symbol has no size, so
    each is the way to the next one's address, the last the way to the end
    of the section."""
    inside = [s for s in symbols if start <= s[0] < start + size]
    rows = []
    for i, (at, symbol) in enumerate(inside):
        length = (inside[i + 1][0] if i + 1 < len(inside) else start + size) - at
        if symbol.startswith("_R"):
            text, _, home = demangle(symbol)
            text, home = renamed(text), [renamed(h) for h in home]
            rows.append((text, home[0], module_of(home), length, False))
        else:
            text = renamed(symbol)
            crate, whole = next(((c, w) for pattern, c, w in UNMANGLED if pattern.search(text)), (None, False))
            rows.append((text, crate, crate, length, whole))
    if inside and inside[0][0] > start:  # padding, or code no name marks: no crate's, so the rows sum to the code
        rows.insert(0, ("(before the first symbol)", None, None, inside[0][0] - start, False))
    # An unmangled name with no crate between two of one C library's, no
    # Rust between them, is that library's.
    owner, gap = None, []
    for i, (text, crate, module, length, whole) in enumerate(rows):
        if whole:
            if crate == owner:
                for j in gap:
                    rows[j] = (rows[j][0], crate, crate) + rows[j][3:]
            owner, gap = crate, []
        elif crate is None and owner is not None:
            gap.append(i)
        else:
            owner, gap = None, []
    crates, modules, fns = collections.Counter(), collections.Counter(), collections.Counter()
    for text, crate, module, length, _ in rows:
        crates[crate or NOT_RUST] += length
        modules[module or NOT_RUST] += length
        fns[text] += length
    return crates, modules, fns


# A file shorter than this is not looked for: a few bytes are found by chance.
EMBEDDED_MIN = 64


def embedded(root, data):
    """`{path: (bytes, copies)}`: the files of the tree in `root` that a
    crate's source names -- in `include_bytes!` or `include_str!`, or as a
    path from the repository's root, which fennec-http's build script lists
    studio's files by -- and that the build's bytes `data` hold whole, by
    how many times. A file named but not found is a test's, not built in,
    or built in as another form of itself: a studio file as its gzip."""
    names = set()
    for at, dirs, files in os.walk(os.path.join(root, "crates")):
        dirs[:] = [d for d in dirs if d != "target"]
        for f in files:
            if not f.endswith(".rs"):
                continue
            with open(os.path.join(at, f), encoding="utf-8", errors="replace") as source:
                text = source.read()
            names.update(os.path.join(at, m) for m in re.findall(r'include_(?:bytes|str)!\(\s*"([^"]+)"', text))
            names.update(os.path.join(root, m) for m in re.findall(r'"([\w./-]+\.\w+)"', text))
    out, seen = {}, set()
    for path in sorted(os.path.normpath(n) for n in names):
        if not path.startswith(os.path.join(root, "")) or not os.path.isfile(path):
            continue
        with open(path, "rb") as f:
            body = f.read()
        if len(body) < EMBEDDED_MIN or body in seen:
            continue
        seen.add(body)
        copies = data.count(body)
        if copies:
            out[renamed(os.path.relpath(path, root))] = (len(body), copies)
    return out


def measure_native(path, root):
    """A native build's figures: its file with the symbols kept and
    stripped, its sections, its code by crate, module and function, and
    the files of the tree it was built from that it holds whole."""
    darwin = sys.platform == "darwin"
    listing = subprocess.run(["nm", "-n", "--defined-only", path], capture_output=True, text=True,
                             check=True).stdout
    if darwin:
        load = subprocess.run(["otool", "-l", path], capture_output=True, text=True, check=True).stdout
        sections, code_name = macho_sections(load), "__TEXT,__text"
    else:
        load = subprocess.run(["readelf", "-S", "-W", path], capture_output=True, text=True, check=True).stdout
        sections, code_name = elf_sections(load), ".text"
    _, start, size = next(s for s in sections if s[0] == code_name)
    crates, modules, fns = attribute(text_symbols(listing, darwin), start, size)
    with tempfile.TemporaryDirectory() as tmp:
        copy = os.path.join(tmp, "stripped")
        shutil.copyfile(path, copy)
        subprocess.run(["strip", "-x" if darwin else "--strip-all", copy], check=True,
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        stripped = os.path.getsize(copy)
    with open(path, "rb") as f:
        files = embedded(root, f.read())
    return {"file": os.path.getsize(path), "stripped": stripped, "code": size,
            "sections": {name: n for name, _, n in sections}, "crates": crates, "modules": modules,
            "fns": fns, "embedded": files}


def embedded_report(head, base=None):
    """Markdown lines: the files of the tree a build holds whole, those
    that moved against the base's, and any held more than once."""
    weight = lambda files: sum(n * copies for n, copies in files.values())
    lines = ["", f"Files of the tree it holds whole (`include_bytes!` and the like): {len(head)}, "
                 f"{kb(weight(head))} KB" + (f"; the base's {len(base)}, {kb(weight(base))} KB, "
                                            f"{signed(weight(head) - weight(base)) or 'the same'} bytes"
                                            if base is not None else "")
             + ".", ""]
    if base == head:
        lines.pop()
    elif base is None:
        rows = sorted(head, key=lambda f: -head[f][0] * head[f][1])
        lines += ["| file | KB | copies |", "| --- | ---: | ---: |"]
        lines += [f"| `{f}` | {kb(head[f][0] * head[f][1])} | {head[f][1]} |" for f in rows[:TOP]]
        rest = rows[TOP:]
        if rest:
            lines.append(f"| {len(rest)} more files | {kb(sum(head[f][0] * head[f][1] for f in rest))} | |")
    else:
        moved = lambda f, m: m[f][0] * m[f][1] if f in m else 0
        rows = [(f, moved(f, head) - moved(f, base)) for f in set(head) | set(base)]
        rows = sorted(((f, v) for f, v in rows if v), key=lambda kv: (-abs(kv[1]), kv[0]))
        lines += ["| file | KB | the base, KB | against the base, bytes |", "| --- | ---: | ---: | ---: |"]
        lines += [f"| `{f}` | {kb(moved(f, head))} | {kb(moved(f, base))} | {signed(v)} |" for f, v in rows[:TOP]]
        if len(rows) > TOP:
            lines.append(f"| {len(rows) - TOP} more files | | | {signed(sum(v for _, v in rows[TOP:]))} |")
    twice = [f"`{f}` ({head[f][1]} copies)" for f in sorted(head) if head[f][1] > 1]
    if twice:
        lines += ["", "Held more than once: " + ", ".join(twice) + "."]
    return lines


def native_report(name, head, base=None):
    """Markdown: a native build's sections and code by crate, and against
    a base's what moved -- by crate, by module within the crates that moved
    most, and by function."""
    package, profile = BINARIES[name]
    d = lambda a, b: signed(a - b)
    lines = ["| | stripped | code | the stripped file's rest | symbols kept |",
             "| --- | ---: | ---: | ---: | ---: |"]
    for label, m in (("KB", head),) + ((("the base, KB", base),) if base else ()):
        lines.append(f"| {label} | {kb(m['stripped'])} | {kb(m['code'])} | {kb(m['stripped'] - m['code'])} "
                     f"| {kb(m['file'])} |")
    if base:
        lines.append(f"| against the base, bytes | {d(head['stripped'], base['stripped'])} "
                     f"| {d(head['code'], base['code'])} "
                     f"| {d(head['stripped'] - head['code'], base['stripped'] - base['code'])} "
                     f"| {d(head['file'], base['file'])} |")
    lines += ["", "Stripped by `strip " + ("-x" if sys.platform == "darwin" else "--strip-all")
              + "` from the build that keeps its symbols: the profile's own strip writes within a "
              "fraction of a KB of it.", "", "By section:", "",
              "| section | KB |" + (" the base, KB | against the base, bytes |" if base else ""),
              "| --- | ---: |" + (" ---: | ---: |" if base else "")]
    keys = set(head["sections"]) | set(base["sections"] if base else ())
    for k in sorted(keys, key=lambda k: -max(head["sections"].get(k, 0), base["sections"].get(k, 0) if base else 0)):
        v, was = head["sections"].get(k, 0), base["sections"].get(k, 0) if base else 0
        line = f"| `{k}` | {kb(v)} |"
        lines.append(line + (f" {kb(was)} | {d(v, was)} |" if base else ""))
    # What no section listed holds -- the headers, Mach-O's link-edit data or
    # the sections an ELF load leaves out, padding -- so the rows sum to the file.
    rest = lambda m: m["stripped"] - sum(m["sections"].values())
    lines.append(f"| (no section: headers, tables, padding) | {kb(rest(head))} |"
                 + (f" {kb(rest(base))} | {d(rest(head), rest(base))} |" if base else ""))

    lines += embedded_report(head["embedded"], base["embedded"] if base else None)

    lines += ["", "Code by crate:", "",
              "| crate | KB | share |" + (" the base, KB | against the base, bytes |" if base else ""),
              "| --- | ---: | ---: |" + (" ---: | ---: |" if base else "")]
    keys = set(head["crates"]) | set(base["crates"] if base else ())
    for c in sorted(keys, key=lambda c: (-head["crates"].get(c, 0), -(base["crates"].get(c, 0) if base else 0))):
        v, was = head["crates"].get(c, 0), base["crates"].get(c, 0) if base else 0
        line = f"| {c} | {kb(v)} | {100 * v / head['code']:.1f}% |"
        lines.append(line + (f" {kb(was)} | {d(v, was)} |" if base else ""))
    if not base:
        lines += ["", f"The {TOP} largest functions:", "", "| KB | function |", "| ---: | --- |"]
        lines += [f"| {kb(v)} | `{short(f)}` |" for f, v in head["fns"].most_common(TOP)]
        return "\n".join(lines)

    new = sorted((c for c in head["crates"] if c not in base["crates"]), key=lambda c: -head["crates"][c])
    gone = sorted((c for c in base["crates"] if c not in head["crates"]), key=lambda c: -base["crates"][c])
    lines += ["", "New since the base: " + (", ".join(f"{c} ({signed(head['crates'][c])})" for c in new) or "none")
              + ". Gone: " + (", ".join(f"{c} ({signed(-base['crates'][c])})" for c in gone) or "none") + "."]

    moved = sorted(keys, key=lambda c: -abs(head["crates"].get(c, 0) - base["crates"].get(c, 0)))[:MOVERS]
    moved = [c for c in moved if head["crates"].get(c, 0) != base["crates"].get(c, 0)]
    for c in moved:
        mods = {m for m in set(head["modules"]) | set(base["modules"]) if m == c or m.startswith(c + "::")}
        rows = sorted(((m, head["modules"].get(m, 0) - base["modules"].get(m, 0)) for m in mods),
                      key=lambda kv: -abs(kv[1]))
        rows = [(m, v) for m, v in rows if v]
        lines += ["", f"{c}, {d(head['crates'].get(c, 0), base['crates'].get(c, 0))} bytes, by module:", "",
                  "| module | KB | the base, KB | against the base, bytes |", "| --- | ---: | ---: | ---: |"]
        for m, v in rows[:TOP]:
            lines.append(f"| `{m}` | {kb(head['modules'].get(m, 0))} | {kb(base['modules'].get(m, 0))} | {signed(v)} |")
        if len(rows) > TOP:
            rest = sum(v for _, v in rows[TOP:])
            lines.append(f"| {len(rows) - TOP} more modules | | | {signed(rest)} |")

    fns = collections.Counter()
    for f in set(head["fns"]) | set(base["fns"]):
        fns[f] = head["fns"].get(f, 0) - base["fns"].get(f, 0)
    fns = [(f, v) for f, v in sorted(fns.items(), key=lambda kv: -abs(kv[1])) if v][:TOP]
    if fns:
        lines += ["", f"The {len(fns)} functions that changed most:", "", "| bytes | function |", "| ---: | --- |"]
        lines += [f"| {signed(v)} | `{short(f)}` |" for f, v in fns]
    return "\n".join(lines)


def host():
    tool = os.path.join(os.path.dirname(CARGO), "rustc") if os.path.dirname(CARGO) else "rustc"
    try:
        out = subprocess.run([tool, "-vV"], cwd=ROOT, capture_output=True, text=True, check=True).stdout
        return re.search(r"^host: (\S+)", out, re.M).group(1)
    except (OSError, subprocess.CalledProcessError, AttributeError):
        return "this machine"


@contextlib.contextmanager
def worktree(base_ref, run=subprocess.run):
    """The base's tree, checked out for as long as it is read. Outside the
    repository: Cargo reads the `.cargo/config.toml` of every directory
    above the build, and joins their `rustflags` -- a worktree under
    target/ was built with the head's flags as well."""
    tree = os.path.join(tempfile.mkdtemp(prefix="fennec-size-base-"), "tree")
    run(["git", "worktree", "add", "--detach", "-f", tree, base_ref], check=True, cwd=ROOT,
        stdout=subprocess.DEVNULL)
    try:
        yield tree
    finally:
        run(["git", "worktree", "remove", "--force", tree], cwd=ROOT)
        shutil.rmtree(os.path.dirname(tree), ignore_errors=True)


def natives(names, base_ref=None, called=None, features=None, run=subprocess.run, triple=None):
    """Markdown: each native build named, against the base's if one is
    given. The base is built in a worktree outside the repository, by the
    head's pinned release where it builds with it, every build of one
    report in one target directory; with `features`, each built with those
    alone, and for `triple` where one is given. The head's compiler is
    named by the rule its build runs by."""
    out = os.path.join(ROOT, "target", "size-report")
    head = {n: measure_native(build_native(ROOT, os.path.join(out, "native"), n, run=run, features=features,
                                           triple=triple), ROOT)
            for n in names}
    toolchain = pinned(ROOT)
    note = f"Built for `{triple or host()}`: the head by `{compiler(ROOT, None, run)}`"
    base = {}
    if base_ref:
        with worktree(base_ref, run) as tree:
            paths, how = build_base(tree, os.path.join(out, "native-base"), names, toolchain, run,
                                    features=features, triple=triple)
            base = {n: measure_native(p, tree) for n, p in paths.items()}
            note += f", `{called}` {how}"
    parts = []
    for n in names:
        _, profile = BINARIES[n]
        title = f"## `{n}`, `--profile {profile}`"
        title += "" if features is None else f" with {', '.join(f'`{f}`' for f in features) or 'no feature'}"
        title += f", against `{called}`" if base_ref else ""
        parts.append(title + "\n\n" + note + ".\n\n" + native_report(n, head[n], base.get(n)) + "\n")
    return "\n".join(parts)


# What a pull request is weighed by beside the module, the package and the
# studio (`--all`): the two programs of the release's Linux tarball and the
# native library an app links. No two share a profile, so each is a build
# of its own beside the others (`lanes`).
ALL = ("fennec", "fennec-server", "fennec-ffi")

# What `make wasm` leaves in web/ beside the module for the package's
# `files` to take, as (the files, the directory under web/): the Makefile's
# recipe, which test_size_report.py holds this list to.
BESIDE = [("crates/fennec-core/src/collate/*.bin", "collate"),
          ("crates/fennec-core/src/tz/zones.bin", "collate")]


def packed(root, served, run=subprocess.run):
    """`(bytes, files)`: what `npm pack` says the web package of the tree
    in `root` unpacks to (`unpackedSize`) and how many files it holds, the
    module `served` its fennec.wasm. Packed dry, in a copy of web/ laid out
    as `make wasm` leaves it: neither tree is written to, and a module
    another build left in web/ is not the one counted. None without npm,
    or in a tree with no package."""
    src = os.path.join(root, "web")
    if not shutil.which("npm") or not os.path.isfile(os.path.join(src, "package.json")):
        return None
    with tempfile.TemporaryDirectory(prefix="fennec-size-web-") as tmp:
        web = os.path.join(tmp, "web")
        built = lambda at, names: [n for n in names if n == "node_modules"
                                   or (at == src and (n == "collate" or n.endswith(".wasm")))]
        shutil.copytree(src, web, ignore=built)
        with open(os.path.join(web, "fennec.wasm"), "wb") as f:
            f.write(served)
        for files, to in BESIDE:
            os.makedirs(os.path.join(web, to), exist_ok=True)
            for path in sorted(glob.glob(os.path.join(root, files))):
                shutil.copy(path, os.path.join(web, to))
        listing = run(["npm", "pack", "--dry-run", "--json", "--ignore-scripts"], cwd=web,
                      capture_output=True, text=True, check=True).stdout
    pack = json.loads(listing)[0]
    return pack["unpackedSize"], pack["entryCount"]


@functools.cache
def site_build():
    """site/build.py of this tree, as a module: it holds the docs' figure
    for studio's first load, and the budget's, to one count of it."""
    site = os.path.join(ROOT, "site")
    sys.path.insert(0, site)  # it imports the modules beside it
    try:
        spec = importlib.util.spec_from_file_location("fennec_site_build", os.path.join(site, "build.py"))
        module = importlib.util.module_from_spec(spec)
        # It reads the site's marks as it loads and leaves the files to the
        # collector: under a test's warnings that is a line a file.
        with warnings.catch_warnings():
            warnings.simplefilter("ignore", ResourceWarning)
            spec.loader.exec_module(module)
    finally:
        sys.path.remove(site)
    return module


def first_load(root):
    """fennec studio's first load in the tree in `root`, in bytes: its page
    and each stylesheet and module the page names, each as fennec-server
    sends it, the gzip its build embeds (`studio_gz_bytes`). Counted by the
    head's rule over either tree -- the head's crates/fennec-http/build.rs,
    run over that tree's files -- so a pull request changing the rule is
    not read as one changing the studio. A file the head's script lists
    and a base lacks is no part of the base's count where its page does
    not name it: a pull request adding a file to the studio has a base, and
    a module it adds to the first load is the row's difference. None for a
    tree with no studio, on a machine with no rustc, and for a tree the
    head's script does not count -- one whose page names a file the script
    does not list, or one the tree does not hold where the script reads
    it, as a pull request taking a module out or moving one leaves its
    base: which tree and which file is said on stderr, and that side's
    figure is absent."""
    if not os.path.isfile(os.path.join(root, "studio", "index.html")):
        return None
    site = site_build()
    try:
        return site.studio_gz_bytes(root)
    except site.Uncounted as why:
        print(f"studio's first load is not counted: {why}", file=sys.stderr)
        return None


def spaced(n):
    return "--" if n is None else f"{n:,}".replace(",", " ")


def weighed(head, base, called, where):
    """Markdown: one row an artifact's figure -- its bytes, the base's and
    the difference -- for the module in each compression the docs quote,
    each native build's stripped file (`where` names what it was built
    for), the package and the studio. A compressed size's difference
    inside NOISE is marked as noise; a count of bytes as they are -- the
    module's raw, a file's, the package's -- never is, since nothing moves
    one but a change. A file is laid out a page at a time, so the row of a
    native build says what its code moved by: a change of a few hundred
    bytes is read there, the file's difference 0 or a page."""
    rows = []  # (artifact, bytes, the base's, noise, what else)
    side = lambda m, *keys: functools.reduce(lambda v, k: None if v is None else v.get(k), keys, m)
    for kind, label in (("raw", "raw"), ("gzip", "`gzip -9`"), ("brotli", "`brotli -q 11`")):
        rows.append((f"the browser module (`fennec.wasm`), {label}", side(head, "module", kind),
                     side(base, "module", kind), NOISE if kind != "raw" else 0, ""))
    for name, m in head["natives"].items():
        _, _, file = artifact(ROOT, name, where[name])
        was = side(base, "natives", name)
        code = "" if was is None else signed(m["code"] - was["code"])
        rows.append(((f"the native library (`{file}`)" if name in LIBRARIES else f"`{name}`")
                     + f", `{where[name]}`, stripped", m["stripped"], side(was, "stripped"), 0,
                     f"its code {code}" if code else ""))
    package, was = head["package"], side(base, "package")
    rows.append(("`@fennecdb/web`, unpacked (`npm pack`)", package and package[0], was and was[0], 0,
                 f"{package[1]} files" if package else "no npm here"))
    rows.append(("studio's first load, as `fennec-server` sends it", head["studio"], side(base, "studio"), NOISE,
                 ""))
    out = ["| artifact | bytes |" + (f" `{called}` | difference | |" if base else ""),
           "| --- | ---: |" + (" ---: | ---: | --- |" if base else "")]
    for label, v, was, noise, more in rows:
        line = f"| {label} | {spaced(v)} |"
        if base:
            line += (f" {spaced(was)} | {signed(None if v is None or was is None else v - was, noise) or '0'} "
                     f"| {more} |")
        out.append(line)
    return "\n".join(out)


def lanes(names):
    """`{profile: names}`: the native builds that can run at once. Cargo
    locks a target directory by profile, so two builds on one profile wait
    on each other, and builds on two do not: each profile is a lane, its
    builds one after another."""
    out = {}
    for n in names:
        out.setdefault(BINARIES[n][1], []).append(n)
    return out


def together(tasks, jobs=1):
    """`{key: result}` of each call of `tasks` (`{key: call}`), `jobs` of
    them at a time, begun in the order given; one at a time, each ends
    before the next begins. A failure is raised once the calls then running
    have ended, those not begun never run."""
    if jobs <= 1:
        return {key: call() for key, call in tasks.items()}
    with concurrent.futures.ThreadPoolExecutor(jobs) as pool:
        waiting = {key: pool.submit(call) for key, call in tasks.items()}
        try:
            return {key: w.result() for key, w in waiting.items()}
        except BaseException:
            for w in waiting.values():
                w.cancel()
            raise


def details(summary, text):
    """Markdown a summary page folds away under `summary`."""
    return f"<details><summary>{summary}</summary>\n\n{text}\n\n</details>\n"


def all_report(base_ref=None, called=None, triple=None, jobs=1, run=subprocess.run):
    """Markdown: the six artifacts in one table (`weighed`), against the
    base's if one is given, and under it the module's report and each
    native build's. The programs are built for `triple` where one is
    given, the library for this machine; each side by its own
    rust-toolchain.toml, in the target directories `make size-report` and
    its `BIN=` use; `jobs` builds at a time, a lane each (`lanes`), a
    side's module builds one more. The head's module is held to the one
    `make wasm` builds (`as_shipped`), the thirteenth build."""
    out = os.path.join(ROOT, "target", "size-report")
    here = host()
    where = {n: here if n in LIBRARIES else triple or here for n in ALL}

    def native_side(root, target, names):
        return {n: measure_native(build_native(root, target, n, None, run,
                                               triple=None if n in LIBRARIES else triple), root)
                for n in names}

    def module_side(root, target, held):
        module = measure(root, target)
        if held:
            as_shipped(root, target, module["served"])
        return module, others(root, target)

    with contextlib.ExitStack() as stack:
        sides = [("head", ROOT, "head", "native")]
        if base_ref:
            sides.append(("base", stack.enter_context(worktree(base_ref, run)), "base", "native-base"))
        # The native builds first: each ends in one fat LTO, the longest of
        # the run, and the module's three are done beside the last of them.
        tasks = {(side, profile): functools.partial(native_side, root, os.path.join(out, native), names)
                 for side, root, _, native in sides for profile, names in lanes(ALL).items()}
        tasks.update({(side, "module"): functools.partial(module_side, root, os.path.join(out, wasm), side == "head")
                      for side, root, wasm, _ in sides})
        done = together(tasks, jobs)
        measured, compilers = {}, []
        for side, root, _, _ in sides:
            module, other = done[side, "module"]
            built = {n: m for profile in lanes(ALL) for n, m in done[side, profile].items()}
            measured[side] = {"module": module, "others": other, "natives": {n: built[n] for n in ALL},
                              "package": packed(root, module["served"]), "studio": first_load(root)}
            compilers.append(compiler(root, None, run))
    head, base = measured["head"], measured.get("base")
    with_jni = jni(ROOT, BINARIES["fennec-ffi"][0])
    note = f"Built by `{compilers[0]}`"
    if base:
        note += f", `{called}` by `{compilers[1]}`"
        if compilers[1] != compilers[0]:
            note += ": the difference is the compiler's as well as the code's"
    text = "## Six artifacts, in bytes" + (f", against `{called}`" if base else "") + "\n\n" + note + ".\n\n"
    text += weighed(head, base, called, where) + "\n\n"
    # Not the bytes a budget holds: those are the release's runner's and
    # the profile's own strip, 8 bytes and 12 KB from these on one commit
    # (docs/design/benchmarks.md#a-pull-requests-bytes).
    text += ("A native build's file is stripped by `strip " + ("-x" if sys.platform == "darwin" else "--strip-all")
             + "` from the build that keeps its symbols, on this machine: "
             + ("read its bytes against the base's beside them, a budget's in the build job's summary. It is "
                "laid out a page at a time, so what its code moved by is beside it. " if base else
                "a budget's bytes are the build job's. ")
             + ("The native library is built with `jni`, as `integrations/ffi-sizes.sh` builds the file the "
                "docs quote. " if with_jni else "")
             + ("A compressed size moves by up to 0.3 KB with the layout of the bytes alone, and a difference "
                "inside that is marked as noise. " if base else "")
             # The row's label is the head's column. On the pull request
             # that embedded the files as gzip, the base's read 76 955
             # where its server sent 238 740.
             + ("Studio's first load is counted by this tree's build script (`crates/fennec-http/build.rs`) "
                f"over each side's files: `{called}`'s is not what its own server sends, and a change of how "
                "the files are packed reads 0 in that row and moves `fennec-server`'s. " if base else "")
             + "Nothing here fails: the budgets are the build job's and the test job's "
             "(`tools/size-budgets.json`).\n\n")
    against = f", against `{called}`" if base else ""
    text += details("The browser module: its code by where it is written" + (", and what moved" if base else ""),
                    f"### The browser module{against}\n\n" + report(head["module"], base and base["module"])
                    + f"\n\n### Without the indexes (`make wasm-lite`), and without any feature{against}\n\n"
                    + others_report(head["others"], base and base["others"]))
    for n in ALL:
        summary = f"<code>{n}</code>: its sections and its code by crate" + (", and what moved" if base else "")
        text += "\n" + details(summary, f"### `{n}`, `--profile {BINARIES[n][1]}`, for `{where[n]}`{against}\n\n"
                               + native_report(n, head["natives"][n], base and base["natives"][n]))
    return text


def options(args):
    """`(base, called, why, features, bins, all, triple, jobs)` from the
    command line."""
    args = list(args)
    pattern = features = triple = None
    bins, jobs = [], 1
    everything = "--all" in args
    if everything:
        args.remove("--all")
    if "--target" in args:
        at = args.index("--target")
        triple = args[at + 1] or None
        del args[at:at + 2]
    if "--jobs" in args:
        at = args.index("--jobs")
        if not args[at + 1].isdigit() or int(args[at + 1]) < 1:
            raise SystemExit(f"size_report.py: --jobs takes a count of builds, 1 or more, not {args[at + 1]!r}")
        jobs = int(args[at + 1])
        del args[at:at + 2]
    if "--why" in args:
        at = args.index("--why")
        pattern = args[at + 1]
        del args[at:at + 2]
    if "--features" in args:
        at = args.index("--features")
        features = [f for f in re.split(r"[ ,]+", args[at + 1]) if f]
        del args[at:at + 2]
    if "--bin" in args:
        at = args.index("--bin")
        bins = [b for b in re.split(r"[ ,]+", args[at + 1]) if b]
        del args[at:at + 2]
        unknown = [b for b in bins if b not in BINARIES]
        if unknown:
            raise SystemExit(f"size_report.py: no native build named {', '.join(unknown)}; "
                             f"one of {', '.join(BINARIES)}")
    if everything and (bins or pattern or features is not None):
        raise SystemExit("size_report.py: --all is the six artifacts as they ship; "
                         "it takes no --bin, --why or --features")
    if triple and not (everything or bins):
        raise SystemExit("size_report.py: --target is a native build's, with --bin or --all")
    base_ref = args[0] if args and args[0] else None
    called = args[1] if len(args) > 1 and args[1] else base_ref
    return base_ref, called, pattern, features, bins, everything, triple, jobs


def main():
    """`size_report.py [base] [what to call it] [--all] [--why pattern]
    [--bin names] [--target triple] [--jobs n]`: CI passes the merge's
    first parent, the name of the branch it is and `--all`."""
    base_ref, called, pattern, features, bins, everything, triple, jobs = options(sys.argv[1:])
    out = os.path.join(ROOT, "target", "size-report")
    if everything:
        # Each side by its own rust-toolchain.toml, the module's builds as
        # the native ones (`toolchain_env`): not by a toolchain the caller's
        # shell exports, or rustup sets for a `make` run under its proxy.
        os.environ.pop("RUSTUP_TOOLCHAIN", None)
        text = all_report(base_ref, called, triple, jobs)
    elif bins:
        text = natives(bins, base_ref, called, features, triple=triple)
    elif pattern:
        print(why(ROOT, os.path.join(out, "why"), pattern))
        return
    else:
        text = module_report(out, base_ref, called, features)
    print(text)
    summary = os.environ.get("GITHUB_STEP_SUMMARY")
    if summary:
        with open(summary, "a", encoding="utf-8") as f:
            f.write(text)


def module_report(out, base_ref, called, features):
    """Markdown: the browser module, against the base's if one is given."""
    head = measure(ROOT, os.path.join(out, "head"), features)
    head_others = others(ROOT, os.path.join(out, "head"))
    compilers = f"Built by `{rustc(ROOT)}`"
    base = base_others = None
    if base_ref:
        with worktree(base_ref) as tree:
            base = measure(tree, os.path.join(out, "base"), features)
            base_others = others(tree, os.path.join(out, "base"))
            compilers += f", `{called}` by `{rustc(tree)}`"
    title = "## The browser module" + ("" if features is None else
                                       f" with {', '.join(f'`{f}`' for f in features) or 'no feature'}")
    title += f", against `{called}`" if base_ref else ""
    text = title + "\n\n" + compilers + ".\n\n" + report(head, base) + "\n"
    text += ("\n## Without the indexes (`make wasm-lite`), and without any feature"
             + (f", against `{called}`" if base_ref else "")
             + "\n\n" + others_report(head_others, base_others) + "\n")
    return text


if __name__ == "__main__":
    main()
