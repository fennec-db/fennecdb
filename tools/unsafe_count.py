#!/usr/bin/env python3
"""Each crate's unsafe code is where it is allowed, and as much of it as
the table below says: `python3 tools/unsafe_count.py` (`--list` prints
every place that allows it, with the comment saying what for).

docs/design/conventions.md#where-unsafe-code-is-allowed. rustc's
`unsafe_code` lint is denied at the root of every crate's library and
binaries (`#![deny(unsafe_code)]`) and allowed only on the modules and
items that hold unsafe code, each `#[allow(unsafe_code)]` under a comment
saying what the code is for; a crate that holds none forbids it
(`#![forbid(unsafe_code)]`), and so nothing in it can allow it. A new
`unsafe` anywhere else fails to compile -- where a build compiles it. The
compiler sees only the code its `cfg` keeps, and no build CI makes keeps
every one: so this reads every file, whatever its `cfg`, and refuses an
unsafe block, `unsafe fn` or `unsafe impl` of a crate's library or
binaries that no allow reaches -- one around it, or the file's own
`#![allow(unsafe_code)]` -- as a build for an Android phone or Windows'
release would.

And it counts them, crate by crate, tests and examples included, and holds
the count to `COUNTS`: a pull request that adds one, or a place that allows
one, changes its crate's row here in the same diff, so the number is in
the review. The sources are read as `tools/lints_check.py` reads them,
comments and the insides of strings and characters blanked first
(`lints_check.mask`).

CI's fmt job runs it through `tools/test_unsafe_count.py`, whose last case
is this over the repository's files."""

import os
import pathlib
import re
import subprocess
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import lints_check  # noqa: E402

ROOT = pathlib.Path(__file__).resolve().parent.parent

# Each crate's unsafe blocks, `unsafe fn`s and `unsafe impl`s in every `.rs`
# file under crates/<crate>/ -- its library, binaries, unit and integration
# tests and examples -- and the attributes that allow unsafe code in it. A
# change to any of them changes its row.
COUNTS = {
    # crate: (blocks, fns, impls, allows)
    "fennec-abi": (8, 0, 0, 2),
    "fennec-bench": (3, 0, 0, 3),
    "fennec-cli": (11, 0, 0, 2),
    "fennec-core": (118, 18, 12, 34),
    "fennec-ffi": (139, 33, 0, 1),
    "fennec-fuzz": (19, 8, 1, 5),
    "fennec-http": (75, 20, 4, 17),
    "fennec-import": (6, 4, 1, 2),
    "fennec-ql": (0, 0, 0, 0),
    "fennec-server": (23, 0, 0, 3),
    "fennec-shard": (22, 7, 1, 6),
    "fennec-tls": (0, 0, 0, 0),
    "fennec-wasm": (27, 7, 0, 1),
    "fennec-wire": (5, 0, 0, 2),
}

# The crates whose root module is a C ABI -- `#[no_mangle]` exports that
# read the pointers their caller hands them, which the lint refuses too --
# and so allows unsafe code at its root: the only roots that do.
ABI = {"fennec-ffi", "fennec-wasm"}

KINDS = ("blocks", "fns", "impls", "allows")
# After `unsafe`: an `fn` declared, its ABI between them or not; an `fn(`
# with no name is a function pointer's type, which is no unsafe code.
FN = re.compile(r'\s*(?:extern\s*(?:"[^"]*"\s*)?)?fn\s+[A-Za-z_$]')
FN_TYPE = re.compile(r'\s*(?:extern\s*(?:"[^"]*"\s*)?)?fn\s*\(')
LINT_ATTR = re.compile(r"#\s*(!?)\s*\[\s*(allow|deny|forbid|warn)\s*\(([^)\]]*)\)\s*\]")


def sites(code):
    """`(pos, kind)` for each unsafe block, `unsafe fn` and `unsafe impl` of
    masked `code`, and `(pos, None)` for an `unsafe` that is none of them
    nor a function pointer's type: a kind the table has no column for."""
    for m in lints_check.UNSAFE.finditer(code):
        rest = code[m.end():]
        bare = rest.lstrip()
        if bare.startswith("{"):
            yield m.start(), "blocks"
        elif re.match(r"impl\b", bare):
            yield m.start(), "impls"
        elif FN.match(rest):
            yield m.start(), "fns"
        elif not FN_TYPE.match(rest):
            yield m.start(), None


def braces(code):
    """Each `{` of masked `code` by its position, to the position of its `}`."""
    pairs, stack = {}, []
    for k, c in enumerate(code):
        if c == "{":
            stack.append(k)
        elif c == "}" and stack:
            pairs[stack.pop()] = k
    return pairs


def item_end(code, pairs, pos):
    """Where the item or statement starting at `pos` ends: the `}` of its
    first brace at depth 0, or its `;` if one comes first; and that `;`'s
    item, which is a module declared by name when it is `mod x;`."""
    depth = 0
    k = pos
    while k < len(code):
        c = code[k]
        if c in "([":
            depth += 1
        elif c in ")]":
            depth -= 1
        elif depth == 0 and c == "{":
            return pairs.get(k, len(code)), False
        elif depth == 0 and c == ";":
            return k, re.search(r"\bmod\s+[A-Za-z0-9_]+\s*$", code[pos:k]) is not None
        k += 1
    return len(code), False


def lint_attrs(code, lint="unsafe_code"):
    """`(start, end, inner, level)` for each lint attribute naming `lint`."""
    for m in LINT_ATTR.finditer(code):
        if lint in re.split(r"[\s,]+", m.group(3)):
            yield m.start(), m.end(), m.group(1) == "!", m.group(2)


def depth_at(pairs, pos):
    """The innermost brace block holding `pos`, as `(open, close)`, or None."""
    best = None
    for o, c in pairs.items():
        if o < pos < c and (best is None or o > best[0]):
            best = (o, c)
    return best


def allows(src):
    """`(line, scope, comment, problem)` for each attribute allowing unsafe
    code in `src`: the span of masked code it reaches, the comment beside
    it, and what is wrong with it, if anything."""
    code, comments = lints_check.mask(src)
    pairs = braces(code)
    starts = [0] + [m.end() for m in re.finditer("\n", src)]
    lines = src.split("\n")
    out = []
    for start, end, inner, level in lint_attrs(code):
        if level != "allow":
            continue
        line = lints_check.line_of(starts, start)
        problem = None
        if inner:
            block = depth_at(pairs, start)
            scope = (0, len(code)) if block is None else block
        else:
            k = end
            while (a := re.match(r"\s*#\s*\[", code[k:])) is not None:
                depth, j = 0, k + a.end() - 1
                while j < len(code):
                    depth += {"[": 1, "]": -1}.get(code[j], 0)
                    if depth == 0:
                        break
                    j += 1
                k = j + 1
            close, named_mod = item_end(code, pairs, k)
            scope = (start, close)
            if named_mod:
                problem = "allows unsafe code in a module declared by name: write `#![allow(unsafe_code)]` in its file"
        trailing = comments[end:starts[line + 1] if line + 1 < len(starts) else len(src)].strip()
        above = lines[line - 1].strip() if line > 0 else ""
        if trailing.startswith("//"):
            comment = trailing[2:].strip()
        elif above.startswith("//") and not above.startswith(("///", "//!")):
            comment = above[2:].strip()
        else:
            comment = None
            problem = problem or "has no `//` comment on the line above it saying what the unsafe code is for"
        out.append((line + 1, scope, comment, problem))
    return out


def roots(files, crate):
    """The crate's library and binaries' roots among `files`: Cargo takes a
    binary from `src/bin/<name>.rs` and from `src/bin/<name>/main.rs`."""
    pre = f"crates/{crate}/src/"
    return sorted(
        p for p in files
        if p in (pre + "lib.rs", pre + "main.rs") or re.fullmatch(re.escape(pre) + r"bin/[^/]+(?:\.rs|/main\.rs)", p)
    )


def denied(files):
    """The files of the crates' libraries and binaries: every one under a
    `src/`, and every one a `#[path]` there names -- fennec-import's lib
    takes its tests' `held.rs` so."""
    out = {p for p in files if re.match(r"crates/[^/]+/src/", p)}
    for p in sorted(out):
        code, _ = lints_check.mask(files[p])
        for m in re.finditer(r'#\s*\[\s*path\s*=\s*"', code):
            close = files[p].find('"', m.end())
            target = os.path.normpath(os.path.join(os.path.dirname(p), files[p][m.end():close]))
            if target in files:
                out.add(target)
    return out


def check(files, counts, abi):
    """`(problems, totals)`: what is wrong with `files` (path to source),
    held to `counts` and the crates `abi` names; and each crate's counts."""
    problems = []
    totals = {}
    within = denied(files)
    for path in sorted(files):
        if not path.startswith("crates/") or path.count("/") < 2:
            continue
        crate = path.split("/")[1]
        src = files[path]
        row = totals.setdefault(crate, dict.fromkeys(KINDS, 0))
        if "unsafe" not in src:
            continue
        code, _ = lints_check.mask(src)
        starts = [0] + [m.end() for m in re.finditer("\n", src)]
        found = allows(src) if "unsafe_code" in code else []
        row["allows"] += len(found)
        for line, _, _, problem in found:
            if problem:
                problems.append(f"{path}:{line}: an `#[allow(unsafe_code)]` {problem}")
        for pos, kind in sites(code):
            line = lints_check.line_of(starts, pos) + 1
            if kind is None:
                problems.append(
                    f"{path}:{line}: an `unsafe` that is no block, fn or impl: "
                    "tools/unsafe_count.py counts no such kind yet"
                )
                continue
            row[kind] += 1
            if path in within and crate not in abi and not any(a <= pos <= b for _, (a, b), _, _ in found):
                problems.append(
                    f"{path}:{line}: unsafe code no `#[allow(unsafe_code)]` reaches: allow it on "
                    "the module or item that holds it, saying what for "
                    "(docs/design/conventions.md#where-unsafe-code-is-allowed)"
                )
    crates = sorted({p.split("/")[1] for p in files if re.match(r"crates/[^/]+/Cargo\.toml$", p)})
    for crate in crates:
        row = totals.setdefault(crate, dict.fromkeys(KINDS, 0))
        have = tuple(row[k] for k in KINDS)
        want = counts.get(crate)
        if want is None:
            problems.append(f"tools/unsafe_count.py: COUNTS has no row for {crate}, which holds {have}")
        elif have != tuple(want):
            said = ", ".join(f"{k} {w} -> {h}" for k, w, h in zip(KINDS, want, have) if w != h)
            problems.append(f"tools/unsafe_count.py: {crate}'s row is {tuple(want)}, its sources hold {have} ({said})")
        none = want is not None and not any(want[:3])
        for r in roots(files, crate):
            code, _ = lints_check.mask(files[r])
            pairs = braces(code)
            levels = {lv for s, _, inner, lv in lint_attrs(code) if inner and depth_at(pairs, s) is None}
            if none:
                ok, says = "forbid" in levels, "`#![forbid(unsafe_code)]`: the crate holds no unsafe code"
            elif crate in abi and r.endswith("lib.rs"):
                ok, says = "allow" in levels, "`#![allow(unsafe_code)]`: the crate is a C ABI (`ABI`)"
            else:
                ok = "deny" in levels and "allow" not in levels
                says = "`#![deny(unsafe_code)]` and no root-wide allow"
            if not ok:
                problems.append(f"{r}: the crate's root takes {says}")
    for crate in sorted(set(counts) - set(crates)):
        problems.append(f"tools/unsafe_count.py: COUNTS has a row for {crate}, which is no crate")
    return problems, totals


def sources():
    listed = subprocess.run(
        ["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard", "crates"],
        cwd=ROOT, capture_output=True, check=True,
    ).stdout.decode()
    paths = [p for p in listed.split("\0") if p.endswith(".rs") or p.endswith("/Cargo.toml")]
    return {p: (ROOT / p).read_text(encoding="utf-8") for p in paths if (ROOT / p).is_file()}


def main(argv) -> int:
    files = sources()
    if "--list" in argv:
        for path in sorted(files):
            if path.endswith(".rs") and "unsafe_code" in files[path]:
                for line, _, comment, _ in allows(files[path]):
                    print(f"{path}:{line}: {comment}")
        return 0
    problems, totals = check(files, COUNTS, ABI)
    for p in problems:
        print(p, file=sys.stderr)
    if not problems:
        sums = {k: sum(r[k] for r in totals.values()) for k in KINDS}
        print(
            f"{len(COUNTS)} crates: {sums['blocks']} unsafe blocks, {sums['fns']} unsafe fns and "
            f"{sums['impls']} unsafe impls, each where one of {sums['allows']} allows reaches it, "
            "as COUNTS has them"
        )
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
