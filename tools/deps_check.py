#!/usr/bin/env python3
"""The zero-dependency rule, held: `python3 tools/deps_check.py`.

docs/design/crates.md#zero-dependencies. Every crate of the workspace but
fennec-tls and fennec-bench names only crates of the workspace, as a
dependency of any kind (normal, build or dev). fennec-tls names rustls and
webpki-roots, ring -- rustls's own, for a channel binding's digests -- and
rcgen to test with, and nothing else: TLS is the one door,
and nothing else comes in by it. What comes in by it is pinned whole, every
crate of its tree by name and version (TLS_TREE), so a rustls feature turned
on or a version moved is a review, never a silent addition. A crate taking
fennec-tls takes it optional, behind a feature named `tls`, so a build
without its default features takes nothing from outside the workspace. And
the browser module and the crates beneath it -- fennec-core, fennec-ql,
fennec-abi, fennec-wasm -- and the native library apps embed, fennec-ffi,
reach nothing from outside the workspace, and not fennec-tls, with every
feature of theirs on. And a crate held to the workspace's crates it names
(WITHIN) names no other: fennec-bucket, the S3 client an archive writes a
bucket with, takes fennec-http alone -- its crypto and its dial -- so that
a binary linking it brings nothing more; fennec-sim, the deterministic
simulator, the four crates it runs. And a crate beneath another (ABOVE)
names it as a dev dependency at most: fennec-archive is above fennec-http,
which only its tests and examples reach. And no crate names fennec-sim (UNNAMED),
by any kind of dependency: built under `--cfg fennec_sim` alone, which every
crate that ships refuses, nothing that ships may reach it
(crates/fennec-sim/CLAUDE.md).

CI's fmt job runs it. `cargo deny` would be a dependency of its own, and
this is the one question asked."""

import json
import subprocess
import sys

# What each exempt crate may name; None, anything (a measurement harness,
# `publish = false`).
EXEMPT = {
    "fennec-tls": {"rustls", "ring", "webpki-roots", "rcgen"},
    "fennec-bench": None,
}
# Never fennec-tls, nor anything from outside the workspace, by any path.
CLOSED = ("fennec-core", "fennec-ql", "fennec-abi", "fennec-wasm", "fennec-ffi")
# The workspace's crates a crate may name as a normal or build dependency,
# and no others; a dev dependency on itself turns its tests' features on.
WITHIN = {
    "fennec-bucket": {"fennec-http"},
    "fennec-sim": {"fennec-core", "fennec-ql", "fennec-abi", "fennec-http"},
}
# A crate above others, which they name as a dev dependency at most (their
# tests' and examples'): fennec-archive follows fennec-http's stream, seals
# with its crypto and writes through its `Objects`, so nothing fennec-http
# or a crate beneath it links reaches the archive (the root CLAUDE.md's
# Architecture: nothing points back up).
ABOVE = {
    "fennec-archive": ("fennec-core", "fennec-ql", "fennec-abi", "fennec-wasm", "fennec-ffi",
                       "fennec-http", "fennec-tls", "fennec-bucket", "fennec-wire"),
}
# The crates no crate may name, by any kind of dependency.
UNNAMED = ("fennec-sim",)

# fennec-tls's whole tree, normal and build edges, as Cargo.lock resolves it
# for the targets the binaries ship for (TLS_TARGETS), the union of what every
# target takes but TLS_ARM_WINDOWS (a target's tree is held to it apart, below).
# The Windows zips' take the same less libc. Its Cargo.toml names three crates
# (ring is rustls's own, named for its digests); these are what they bring,
# and a rustls feature turned on (aws-lc-rs, brotli), a default moved or a `cargo update` changes them without a line of
# any Cargo.toml changing. A difference fails the check: read what came in or
# moved (what it is, who publishes it, its build.rs), then write the list
# again. A build script here that the image's Linux builds run is one
# tools/image-cargo.sh names by version too.
TLS_TREE = {
    "cc@1.4.6",
    "cfg-if@1.0.5",
    "find-msvc-tools@0.1.12",
    "getrandom@0.2.17",
    "libc@0.2.189",
    "log@0.4.34",
    "once_cell@1.21.4",
    "ring@0.17.14",
    "rustls@0.23.46",
    "rustls-pki-types@1.15.1",
    "rustls-webpki@0.103.15",
    "shlex@2.0.1",
    "subtle@2.6.1",
    "untrusted@0.9.0",
    "webpki-roots@1.0.12",
    "zeroize@1.9.0",
}
# What aarch64-pc-windows-msvc's tree adds, ring's windows-sys there --
# Microsoft's declarations of the Windows API, windows-targets and
# windows_aarch64_msvc beneath it, an import library and a build script that
# names its folder to the linker, read at 0.52.6 (docs/design/windows.md,
# decision 6). Allowed on that target alone: on any other, one of them is a
# crate that came in by a target nobody reviewed it for.
TLS_ARM_WINDOWS = {
    "windows-sys@0.52.0",
    "windows-targets@0.52.6",
    "windows_aarch64_msvc@0.52.6",
}
TLS_EXTRA = {"aarch64-pc-windows-msvc": TLS_ARM_WINDOWS}
TLS_TARGETS = (
    "x86_64-unknown-linux-musl",
    "aarch64-apple-darwin",
    "aarch64-linux-android",
    "aarch64-apple-ios",
    "x86_64-pc-windows-msvc",
    "aarch64-pc-windows-msvc",
)


def metadata(*extra):
    out = subprocess.run(
        ["cargo", "metadata", "--format-version", "1", "--all-features", *extra],
        check=True,
        capture_output=True,
        text=True,
    ).stdout
    return json.loads(out)


def tls_tree(meta):
    """The crates from outside the workspace fennec-tls reaches by normal and
    build edges, as name@version."""
    members = set(meta["workspace_members"])
    packages = {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    start = next(i for i in members if packages[i]["name"] == "fennec-tls")
    seen, todo = {start}, [start]
    while todo:
        for d in nodes[todo.pop()]["deps"]:
            if any(k["kind"] in (None, "build") for k in d["dep_kinds"]) and d["pkg"] not in seen:
                seen.add(d["pkg"])
                todo.append(d["pkg"])
    return {f"{packages[i]['name']}@{packages[i]['version']}" for i in seen if i not in members}


def check_tls(trees):
    """Each way fennec-tls's tree differs from TLS_TREE, as a line. `trees`:
    the tree of each target (TLS_TARGETS), held apart, so what one target is
    allowed (TLS_EXTRA) is not allowed on another."""
    errors = []
    everything = TLS_TREE.union(*TLS_EXTRA.values())
    pinned = {t.split("@")[0]: t for t in everything}
    for target, took in sorted(trees.items()):
        allowed = TLS_TREE | TLS_EXTRA.get(target, set())
        for t in sorted(took - allowed):
            name = t.split("@")[0]
            if pinned.get(name) == t:
                was = ", pinned for other targets only"
            else:
                was = f" where TLS_TREE names {pinned[name]}" if name in pinned else ""
            errors.append(
                f"fennec-tls: its tree for {target} takes {t}{was}: review it (what it is, who "
                "publishes it, its build.rs), then update TLS_TREE or TLS_EXTRA in "
                "tools/deps_check.py"
            )
    # Each pinned crate is taken somewhere (its own target, if it has one).
    for t in sorted(everything):
        owners = [g for g, extra in TLS_EXTRA.items() if t in extra]
        looked = {g: trees[g] for g in owners} if owners else trees
        if not any(t in took for took in looked.values()):
            names = {x.split("@")[0] for took in looked.values() for x in took}
            if t.split("@")[0] not in names:
                where = f" for {', '.join(owners)}" if owners else ""
                errors.append(f"fennec-tls: its tree{where} no longer takes {t}: take it off TLS_TREE or TLS_EXTRA")
    return errors


def check(meta):
    """Each breach of the rule, as a line."""
    members = {p["id"]: p for p in meta["packages"] if p["id"] in meta["workspace_members"]}
    names = {p["name"] for p in members.values()}
    by_name = {p["name"]: p for p in members.values()}
    errors = []
    for p in sorted(members.values(), key=lambda p: p["name"]):
        allowed = EXEMPT.get(p["name"], set())
        within = WITHIN.get(p["name"])
        for d in p["dependencies"]:
            kind = d["kind"] or "normal"
            inside = d["source"] is None and d["name"] in names
            if within is not None and inside:
                if kind != "dev" and d["name"] not in within:
                    errors.append(
                        f"{p['name']}: {kind} dependency `{d['name']}`: it takes "
                        f"{', '.join(sorted(within))} alone"
                    )
                if kind == "dev" and d["name"] != p["name"]:
                    errors.append(
                        f"{p['name']}: dev dependency `{d['name']}`: only itself, for its tests' features"
                    )
            if inside and kind != "dev" and p["name"] in ABOVE.get(d["name"], ()):
                errors.append(
                    f"{p['name']}: {kind} dependency `{d['name']}`: it is above "
                    f"{p['name']}, which names it as a dev dependency at most"
                )
            if inside and d["name"] in UNNAMED and d["name"] != p["name"]:
                errors.append(f"{p['name']}: {kind} dependency `{d['name']}`: no crate names it")
            if inside:
                if d["name"] == "fennec-tls" and kind == "normal":
                    tls = p["features"].get("tls", [])
                    if not d["optional"] or not any(
                        f in ("dep:fennec-tls", "fennec-tls") for f in tls
                    ):
                        errors.append(
                            f"{p['name']}: takes fennec-tls other than as an optional "
                            "dependency behind a feature named `tls`"
                        )
                continue
            if allowed is None or d["name"] in allowed:
                continue
            errors.append(
                f"{p['name']}: {kind} dependency `{d['name']}` comes from outside the "
                "workspace (only fennec-tls and fennec-bench take any)"
            )
    # The trees of the closed crates, normal and build edges, any target.
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    for root in CLOSED:
        start = by_name[root]["id"]
        seen, todo, outside = {start}, [start], []
        while todo:
            node = nodes[todo.pop()]
            for d in node["deps"]:
                if not any(k["kind"] in (None, "build") for k in d["dep_kinds"]):
                    continue
                if d["pkg"] in seen:
                    continue
                seen.add(d["pkg"])
                todo.append(d["pkg"])
                dep = members.get(d["pkg"])
                if dep is None:
                    outside.append(d["name"])
                elif dep["name"] == "fennec-tls":
                    errors.append(f"{root}: reaches fennec-tls")
        if outside:
            errors.append(f"{root}: reaches from outside the workspace: {', '.join(sorted(outside))}")
    for name in EXEMPT:
        if name not in names:
            errors.append(f"{name}: exempt, and not in the workspace")
    for name in WITHIN:
        if name not in names:
            errors.append(f"{name}: held to its dependencies, and not in the workspace")
    for name, beneath in ABOVE.items():
        for n in (name, *beneath):
            if n not in names:
                errors.append(f"{n}: in ABOVE, and not in the workspace")
    for name in UNNAMED:
        if name not in names:
            errors.append(f"{name}: named by no crate, and not in the workspace")
    return errors


def main():
    errors = check(metadata())
    trees = {t: tls_tree(metadata("--filter-platform", t)) for t in TLS_TARGETS}
    errors += check_tls(trees)
    for e in errors:
        print(e, file=sys.stderr)
    if errors:
        sys.exit("the zero-dependency rule is broken: docs/design/crates.md#zero-dependencies")
    print("deps_check: only fennec-tls and fennec-bench take dependencies from outside the workspace")


if __name__ == "__main__":
    main()
