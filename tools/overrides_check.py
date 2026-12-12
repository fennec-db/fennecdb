#!/usr/bin/env python3
"""An `overrides` entry is what its lock file holds: `python3 tools/overrides_check.py`.

docs/design/integrations.md#audit-of-the-published-packages-dependencies.
`npm ci` holds an override one way: with the entry gone it refuses the lock
file ("Missing: i18next@19.9.2 from lock file"). The other way it holds
nothing. A lock file that keeps the copy an override was written to move --
a merge that took the other side's lock file, an entry written beside a
lock file that already held the copy nested -- passes `npm ci`, which
installs it, and `npm install --package-lock-only` leaves it there (npm
11.19.0 re-resolves no nested copy a lock file already holds for an
override written since), so the vulnerable copy is back with every check
green. So each package.json git tracks is read with the lock file beside
it: a name an override gives a version holds that version in every copy the
entry binds -- every copy in the file for an entry at the top, and under a
parent every copy that parent's dependencies reach, by node's walk up
`node_modules`, as npm hands a parent's rule down its whole subtree; `.`
is the parent itself.

A version is read as written -- exact, `^x.y.z`, or `$name`, the root's own
range for that name -- and any other spelling is refused, never passed
unread. An entry that binds no copy is refused too, naming the package.json
and the entry: a name the lock file holds nowhere, a parent it holds
nowhere (where the key names a version, at that version or the one the
entry's `.` gives, as npm binds a copy by either), or a child no copy of
that parent reaches. It holds nothing back, so it outlives its reason
unseen and says something is still held up: `tmp` and `uuid` in
examples/dispatch, copied from the shop's `@lhci/cli` tree into one that
never held either, and the ws entry under a miniflare wrangler 4.171.0
left behind, taken out by hand.

CI's fmt job runs it, with tools/test_overrides_check.py."""

import json
import pathlib
import re
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
VERSION = re.compile(r"(\d+)\.(\d+)\.(\d+)$")
KINDS = ("dependencies", "optionalDependencies", "peerDependencies")


def satisfies(version, spec):
    """Whether `version` is one `spec` admits; None where the spec is neither
    an exact version nor a caret range. A pre-release is no member of a
    caret range, as in npm."""
    if not spec.startswith("^"):
        return version == spec if re.match(r"\d+\.\d+\.\d+([-+][0-9A-Za-z.+-]+)?$", spec) else None
    low = VERSION.match(spec[1:])
    if low is None:
        return None
    low = tuple(int(n) for n in low.groups())
    got = VERSION.match(version)
    if got is None:
        return False
    got = tuple(int(n) for n in got.groups())
    # The leftmost number that is not zero is the one a caret holds still.
    fixed = next((i for i, n in enumerate(low) if n), 2) + 1
    return got >= low and got[:fixed] == low[:fixed]


def copies(packages, name):
    """Every place the lock file keeps a copy of `name`."""
    return sorted(p for p in packages if p == f"node_modules/{name}" or p.endswith(f"/node_modules/{name}"))


def entry(packages, place):
    """A place's entry and where it is, a link followed to what it names."""
    found = packages[place]
    if found.get("link") and found.get("resolved") in packages:
        return packages[found["resolved"]], found["resolved"]
    return found, place


def resolve(packages, place, name):
    """Where a `require(name)` in the package at `place` lands: the nearest
    `node_modules/<name>` walking up, or None (an optional one left out)."""
    while True:
        at = f"{place}/node_modules/{name}" if place else f"node_modules/{name}"
        if at in packages:
            return at
        if not place:
            return None
        place = place.rpartition("/node_modules/")[0] if "/node_modules/" in place else ""


def reached(packages, start):
    """Every place the package at `start` reaches through its dependencies
    and theirs."""
    seen, todo = set(), [start]
    while todo:
        found, place = entry(packages, todo.pop())
        for kind in KINDS:
            for name in found.get(kind, {}):
                at = resolve(packages, place, name)
                if at is not None and at not in seen:
                    seen.add(at)
                    todo.append(at)
    return seen


def named(key):
    """An override's key as its name and the version it is written for, if
    any: `miniflare@5.20261023.3-beta`, `@scope/name`."""
    name, _, pinned = key[1:].partition("@")
    return key[0] + name, pinned


def check(manifest, lock):
    """What is wrong between a package.json's overrides and its lock file,
    and how many versions the overrides give."""
    packages = lock.get("packages", {})
    errors, count = [], 0

    def unread(written):
        return f"`{written}` is neither an exact version nor a caret range, the two this check reads"

    def own(written):
        """`$name` as the root's own range for that name; any other as written."""
        if written.startswith("$"):
            specs = (manifest.get(kind, {}).get(written[1:]) for kind in ("devDependencies",) + KINDS)
            return next((spec for spec in specs if spec), written)
        return written

    def hold(places, name, written, under=""):
        nonlocal count
        count += 1
        written = own(written)
        if satisfies("0.0.0", written) is None:
            errors.append(f"`{name}`{under}: {unread(written)}")
            return
        for place in places:
            version = entry(packages, place)[0].get("version", "no version")
            if not satisfies(version, written):
                errors.append(f"`{name}` is {version} at {place}, and the override{under} asks {written}")

    for key, rule in manifest.get("overrides", {}).items():
        name, pinned = named(key)
        if isinstance(rule, str):
            bound = copies(packages, name)
            if not bound:
                errors.append(f"`{key}` binds no copy: the lock file holds no `{name}`")
                continue
            hold(bound, name, rule)
            continue
        # npm binds a copy to a keyed entry by the key's version or by the
        # one the entry's `.` gives it (arborist's OverrideSet.getNodeRule):
        # the copy `.` moved is at the second, and its children are held.
        dot = own(rule["."]) if isinstance(rule.get("."), str) else None
        if spelt := next((s for s in (pinned, dot) if s and satisfies("0.0.0", s) is None), None):
            errors.append(f"`{key}`: {unread(spelt)}")
            continue
        versions = [s for s in dict.fromkeys((pinned, dot)) if s] if pinned else []
        parents = [p for p in copies(packages, name)
                   if not versions or any(satisfies(entry(packages, p)[0].get("version", ""), s) for s in versions)]
        if not parents:
            errors.append(f"`{key}` binds no copy: the lock file holds no `{name}`"
                          f"{' at ' + ' nor at '.join(versions) if versions else ''}")
            continue
        beneath = set().union(*(reached(packages, p) for p in parents))
        for child, written in rule.items():
            if not isinstance(written, str):
                errors.append(f"`{key}`: `{child}` holds a rule of its own, a depth this check does not read")
            elif child == ".":
                hold(parents, name, written)
            elif not (bound := [p for p in copies(packages, child) if p in beneath]):
                errors.append(f"`{child}` under `{key}` " + ("names a version, a spelling this check does not read"
                                                             if named(child)[1] else
                                                             f"binds no copy: no `{key}` the lock file holds reaches one"))
            else:
                hold(bound, child, written, f" under `{key}`")
    return errors, count


def tracked():
    """Every package.json git tracks: a checkout's `node_modules` hold
    thousands that are not this repository's."""
    out = subprocess.run(["git", "-C", str(ROOT), "ls-files", "-z", "--", "package.json", "*/package.json"],
                         check=True, capture_output=True).stdout.decode()
    return sorted(ROOT / p for p in out.split("\0") if p)


def read(paths, root=ROOT):
    """Every error of the package.json files at `paths`, each named by its
    path under `root`, and how many files and versions were held."""
    errors, files, total = [], 0, 0
    for path in paths:
        manifest = json.loads(path.read_text(encoding="utf-8"))
        if not manifest.get("overrides"):
            continue
        where = path.relative_to(root)
        lock = path.with_name("package-lock.json")
        if not lock.is_file():
            errors.append(f"{where}: writes overrides beside no package-lock.json to hold them")
            continue
        found, count = check(manifest, json.loads(lock.read_text(encoding="utf-8")))
        errors += [f"{where}: {e}" for e in found]
        files, total = files + 1, total + count
    return errors, files, total


def main():
    errors, files, total = read(tracked())
    for e in errors:
        print(e, file=sys.stderr)
    if errors:
        sys.exit("a lock file holds what an override forbids, an override binds no copy, or one is not read: "
                 "docs/design/integrations.md#audit-of-the-published-packages-dependencies")
    print(f"overrides_check: {total} versions overridden in {files} package.json, each what its lock file holds")


if __name__ == "__main__":
    main()
