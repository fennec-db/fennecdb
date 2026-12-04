#!/usr/bin/env python3
"""tools/version.py refuses to move the version past a released version
(from v0.2.0 on) whose fixture set is missing from the working tree or is
not the one its release wrote -- every file the bytes its SHA256SUMS
names, none beside them (RELEASING.md, step 7), its SHA256SUMS the one
its `RELEASES` line pins -- and past one whose tag this clone lacks,
naming `git fetch --tags`; it asks nothing of a version from before
v0.2.0 or of the version a release already has. Its `main` is run as
`make version` runs it, a process in a scratch copy of the tree, so a
merge that drops or moves the gate fails here. And the tree holds every
set it names: v0.2.0's, and each line of `RELEASES` in the compat tests'
walk -- a release's set or a further set of its tag, `<tag>+2` --
whole and pinned: not only the newest, a set deleted beside a later
one's failing too, and a set written again whole, its sums with it,
failing by its pin. Not of this tree's version: between a release's tag
and its set's pull request main holds a version with no set, which only
the next `make version` refuses. And it refuses while any release tagged
from v0.2.0 on, a release candidate aside, has no whole set -- a later
release's set deleted with its `RELEASES` line passes every compat test
-- and a "set" of a README and its sums alone.

And a version is X.Y.Z or a candidate's X.Y.Z-rc.N, the form a release's
tag takes without its `v`, held to the one definition the workflows' copies
are held to; anything else is refused saying which part of it is not that.
A candidate is written into every file a release's number goes into, in
the spelling its ecosystem takes -- PyPI's X.Y.ZrcN, the web client named
in the two npm packages' peer range -- and written over whole by the
version after it, in a scratch copy of those files run as `make version`
runs it; a candidate asks for no fixture set and no tag, with its tag in
the clone or without, and goes past the API baselines' freeze where 1.0.0
is refused -- whatever version this tree holds, the run made again from
the 1.0.0 it wrote. A version of another form is refused where the tool
stands alone, before a file of a tree is read. The scripts a workflow
hands a candidate's version to take it: set-binary.sh writes it, the
XCFramework's bundle carries its three numbers, and packages.sh spells
PyPI's as version.py does. And the site's build takes one: every
`{{version}}` of a page is the tree's version, a candidate's as a
release's, and each claim on such a page reads it as it does at a
release's."""

import ast
import hashlib
import importlib.util
import os
import pathlib
import re
import shutil
import subprocess
import sys
import tempfile
import unittest

HERE = pathlib.Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("version", HERE / "version.py")
version = importlib.util.module_from_spec(spec)
spec.loader.exec_module(version)

SETS = HERE.parent / "crates" / "fennec-core" / "tests" / "compat"


def write_set(d, files):
    d.mkdir(parents=True, exist_ok=True)
    lines = []
    for name, data in sorted(files.items()):
        (d / name).parent.mkdir(parents=True, exist_ok=True)
        (d / name).write_bytes(data)
        lines.append(f"{hashlib.sha256(data).hexdigest()}  {name}")
    (d / "SHA256SUMS").write_text("\n".join(lines) + "\n")


def sums_of(d):
    return hashlib.sha256((d / "SHA256SUMS").read_bytes()).hexdigest()


def write_walk(root, lines):
    """The compat tests' walk with a `RELEASES` line for each (set, tag,
    sums) -- sums None for a line pinning none."""
    walk = root / version.WALK
    walk.parent.mkdir(parents=True, exist_ok=True)
    body = "".join(f'    Writes {{\n        set: "{s}",\n        tag: "{t}",\n'
                   + (f'        sums: "{p}",\n' if p else "") + "    },\n" for s, t, p in lines)
    walk.write_text("pub const RELEASES: &[Writes] = &[\n" + body + "];\n")


def missing_set_reasons():
    released = lambda root, v: v in ("0.2.0", "0.1.12")
    never = lambda root, v: False
    with tempfile.TemporaryDirectory() as d:
        root = pathlib.Path(d)
        why = version.missing_set(root, "0.2.0", "1.0.0", released)
        assert why and "make compat-fixtures V=0.2.0" in why, "a release with no set let through"
        why = version.missing_set(root, "0.2.0", "1.0.0", never)
        assert why and "git fetch --tags" in why, "a version with no tag in this clone let through"
        assert version.missing_set(root, "0.1.12", "0.2.0", released) is None, "a set asked of a release before v0.2.0"
        assert version.missing_set(root, "0.2.0", "0.2.0", released) is None, "a set asked to set the same version"
        s = root / "crates" / "fennec-core" / "tests" / "compat" / "v0.2.0"
        s.mkdir(parents=True)
        (s / "README.md").write_text("# The fixture set\n")
        why = version.missing_set(root, "0.2.0", "1.0.0", released)
        assert why and "SHA256SUMS: missing" in why, "a set with no SHA256SUMS let through"
        write_set(s, {"README.md": b"# The fixture set\n"})
        why = version.missing_set(root, "0.2.0", "1.0.0", released)
        assert why and "no database file beside the release's answers" in why, "a README and its sums let through"
        write_set(s, {"README.md": b"# The fixture set\n", "server.fennec": b"FENECDB\x01", "server.answers": b"{}\n",
                      "archive/history": b"h"})
        why = version.missing_set(root, "0.2.0", "1.0.0", released)
        assert why and "pinning its SHA256SUMS" in why, "a whole set with no line pinning it let through"
        write_walk(root, [("v0.2.0", "v0.2.0", "0" * 64)])
        why = version.missing_set(root, "0.2.0", "1.0.0", released)
        assert why and "not the one its RELEASES line pins" in why, "a set its line does not pin let through"
        write_walk(root, [("v0.2.0", "v0.2.0", sums_of(s))])
        assert version.missing_set(root, "0.2.0", "1.0.0", released) is None, "a whole set refused"
        (s / "server.fennec").write_bytes(b"FENECDB\x02")
        why = version.missing_set(root, "0.2.0", "1.0.0", released)
        assert why and "server.fennec: not the bytes its release wrote" in why, "a file changed let through"
        (s / "server.fennec").write_bytes(b"FENECDB\x01")
        (s / "extra.fennec").write_bytes(b"x")
        why = version.missing_set(root, "0.2.0", "1.0.0", released)
        assert why and "extra.fennec: in no line of SHA256SUMS" in why, "a file beside the set let through"
        (s / "extra.fennec").unlink()
        (s / "archive" / "history").unlink()
        why = version.missing_set(root, "0.2.0", "1.0.0", released)
        assert why and "archive/history: missing" in why, "a file missing let through"


def git(repo, *args):
    subprocess.run(["git", "-C", str(repo), "-c", "user.name=t", "-c", "user.email=t@t", *args],
                   check=True, capture_output=True)


def version_py_refuses_as_a_process():
    """`tools/version.py` run in a scratch copy, a repository of its own:
    refused with no set, refused with no tag, and let through -- its first
    file rewritten -- with a whole set."""
    with tempfile.TemporaryDirectory() as d:
        repo = pathlib.Path(d)
        (repo / "tools").mkdir()
        shutil.copyfile(HERE / "version.py", repo / "tools" / "version.py")
        cargo = '[workspace.package]\nversion = "0.2.0"\n'
        (repo / "Cargo.toml").write_text(cargo)
        git(repo, "init", "-q")
        git(repo, "add", ".")
        git(repo, "commit", "-q", "-m", "a release")
        git(repo, "tag", "v0.2.0")
        env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}

        def run():
            # A minor version: a major one asks api_compat.py for frozen
            # baselines too, which the scratch copy does not hold.
            return subprocess.run([sys.executable, str(repo / "tools" / "version.py"), "0.4.0"],
                                  capture_output=True, text=True, env=env)

        r = run()
        assert r.returncode != 0 and "make compat-fixtures V=0.2.0" in r.stderr, f"no set let through: {r.stderr}"
        assert (repo / "Cargo.toml").read_text() == cargo, "Cargo.toml changed by a refused move"
        git(repo, "tag", "-d", "v0.2.0")
        r = run()
        assert r.returncode != 0 and "git fetch --tags" in r.stderr, f"a clone with no tag let through: {r.stderr}"
        assert (repo / "Cargo.toml").read_text() == cargo, "Cargo.toml changed by a refused move"
        git(repo, "tag", "v0.2.0")
        sets = repo / "crates" / "fennec-core" / "tests" / "compat"
        write_set(sets / "v0.2.0", {"README.md": b"# set\n"})
        r = run()
        assert r.returncode != 0 and "no database file" in r.stderr, f"a README and its sums let through: {r.stderr}"
        write_set(sets / "v0.2.0", {"README.md": b"# set\n", "server.fennec": b"FENECDB\x01", "server.answers": b"{}\n"})
        write_walk(repo, [("v0.2.0", "v0.2.0", sums_of(sets / "v0.2.0"))])
        # The set written again whole, its sums with it: its pin refuses it.
        write_set(sets / "v0.2.0", {"README.md": b"# set, again\n", "server.fennec": b"FENECDB\x01",
                                    "server.answers": b"{}\n"})
        r = run()
        assert r.returncode != 0 and "not the one its RELEASES line pins" in r.stderr, \
            f"a set written again let through: {r.stderr}"
        assert (repo / "Cargo.toml").read_text() == cargo, "Cargo.toml changed by a refused move"
        write_set(sets / "v0.2.0", {"README.md": b"# set\n", "server.fennec": b"FENECDB\x01", "server.answers": b"{}\n"})
        # A later release tagged, its set never written (or deleted with its
        # RELEASES line): refused, a release candidate's tag aside.
        git(repo, "tag", "v0.3.0-rc.1")
        git(repo, "tag", "v0.3.0")
        r = run()
        assert r.returncode != 0 and "v0.3.0 was released (its tag) and has no fixture set" in r.stderr, \
            f"a later release with no set let through: {r.stderr}"
        assert "rc.1" not in r.stderr, f"a release candidate asked for a set: {r.stderr}"
        assert (repo / "Cargo.toml").read_text() == cargo, "Cargo.toml changed by a refused move"
        write_set(sets / "v0.3.0", {"README.md": b"# set\n", "server.fennec": b"FENECDB\x01", "server.answers": b"{}\n"})
        r = run()
        assert r.returncode != 0 and "v0.3.0's fixture set has no line" in r.stderr, \
            f"a later release's set with no line pinning it let through: {r.stderr}"
        write_walk(repo, [("v0.2.0", "v0.2.0", sums_of(sets / "v0.2.0")),
                          ("v0.3.0", "v0.3.0", sums_of(sets / "v0.3.0"))])
        r = run()
        assert 'version = "0.4.0"' in (repo / "Cargo.toml").read_text(), f"a whole set refused: {r.stderr}"


def named_sets_held():
    """A set a `RELEASES` line names, deleted, is found missing -- the
    first one beside a later one's too; a set written again whole, its
    sums with it, is refused by its pin; a further set of a tag (`+2`) is a
    set of its own, pinned as one, and no set is in the tree without its
    line; and the tree's own are whole and pinned."""
    with tempfile.TemporaryDirectory() as d:
        root = pathlib.Path(d)
        sets = (root / version.WALK).parent
        whole = lambda v: {"README.md": v.encode(), "server.fennec": b"FENECDB\x01", "server.answers": b"{}\n"}
        for v in ("v0.2.0", "v0.2.0+2", "v1.0.0"):
            write_set(sets / v, whole(v))
        lines = lambda: [(v, v.split("+")[0], sums_of(sets / v)) for v in ("v0.2.0", "v0.2.0+2", "v1.0.0")]
        write_walk(root, lines())
        assert version.named_sets(root) == ["v0.2.0", "v0.2.0+2", "v1.0.0"], version.named_sets(root)
        assert version.named_sets_problems(root) == [], version.named_sets_problems(root)
        shutil.rmtree(sets / "v0.2.0")
        problems = version.named_sets_problems(root)
        assert any("v0.2.0: missing" in p for p in problems), f"v0.2.0's set deleted beside v1.0.0's: {problems}"
        write_set(sets / "v0.2.0", whole("v0.2.0"))
        assert version.named_sets_problems(root) == [], version.named_sets_problems(root)
        write_set(sets / "v0.2.0+2", whole("v0.2.0+2, written again"))
        problems = version.named_sets_problems(root)
        assert any("v0.2.0+2/SHA256SUMS: not the one its RELEASES line pins" in p for p in problems), \
            f"a further set written again whole let through: {problems}"
        write_set(sets / "v0.2.0+2", whole("v0.2.0+2"))
        write_walk(root, [x for x in lines() if x[0] != "v0.2.0+2"])
        problems = version.named_sets_problems(root)
        assert any("v0.2.0+2: a set no line of RELEASES names" in p for p in problems), \
            f"a set with no line let through: {problems}"
        write_walk(root, [(s, t, None if s == "v1.0.0" else p) for s, t, p in lines()])
        problems = version.named_sets_problems(root)
        assert any("v1.0.0's line pins no SHA256SUMS" in p for p in problems), f"a line pinning nothing: {problems}"
        write_walk(root, [x for x in lines() if x[0] != "v0.2.0"])
        problems = version.named_sets_problems(root)
        assert any("no v0.2.0 line" in p for p in problems), f"v0.2.0's line dropped: {problems}"
        assert any("v0.2.0+2 is a further set of v0.2.0, whose first set has no line" in p for p in problems), \
            f"a further set with no first: {problems}"
    problems = version.named_sets_problems(HERE.parent) + version.sets_of_tags_problems(HERE.parent)
    assert not problems, "\n".join(problems)
    pinned = version.pins(HERE.parent)
    for s in sorted(p for p in SETS.iterdir() if p.is_dir() and p.name in pinned):
        problems = version.set_problems(s, pinned[s.name])
        assert not problems, "\n".join(problems)


def tags_read_from_git():
    """A tag in a repository of its own: `tagged` asks git for it."""
    with tempfile.TemporaryDirectory() as d:
        repo = pathlib.Path(d)
        git(repo, "init", "-q")
        git(repo, "commit", "-q", "--allow-empty", "-m", "a release")
        git(repo, "tag", "v0.2.0")
        assert version.tagged(repo, "0.2.0"), "a tag not found"
        assert not version.tagged(repo, "0.2.1"), "a version never tagged taken as released"
    assert version.current_version(HERE.parent), "the workspace's version"


def assigned(path, *names):
    """The constants a Python file assigns to `names` at its top level,
    read from its text: the file is not run."""
    out = {}
    for node in ast.parse(path.read_text(encoding="utf-8")).body:
        if isinstance(node, ast.Assign) and len(node.targets) == 1 and getattr(node.targets[0], "id", None) in names:
            out[node.targets[0].id] = ast.literal_eval(node.value)
    assert set(out) == set(names), f"{path}: no {sorted(set(names) - set(out))}"
    return out


def the_form_is_a_tags():
    """version.py's form is a release's tag's without its `v`: the text of
    the one definition every workflow's copy is held to
    (tools/test_release_verify.py), taking and refusing what that does."""
    tag = assigned(HERE / "test_release_verify.py", "TAG_FORM", "TAKEN", "REFUSED")
    assert "^v" + version.FORM.pattern + "$" == tag["TAG_FORM"], f"{version.FORM.pattern!r} is not {tag['TAG_FORM']!r}"
    for t in tag["TAKEN"]:
        assert version.parsed(t[1:]) and version.refusal(t[1:]) is None, f"{t[1:]!r} refused"
    # What no tag may be after its `v` is no version, and neither is a
    # version with the `v`.
    refused = [t[1:] for t in tag["REFUSED"] if t.startswith("v")]
    assert len(refused) > 10, refused
    for value in refused + list(tag["TAKEN"]) + ["", "1.0.0\n", "١.٠.٠"]:
        why = version.refusal(value)
        assert version.parsed(value) is None and why, f"{value!r} taken"
        assert f"{value!r} is refused: a version is X.Y.Z, or X.Y.Z-rc.N for a release candidate, N from 1" in why, why
    assert version.parsed("0.2.0") == (0, 2, 0, None) and version.parsed("12.34.56-rc.10") == (12, 34, 56, 10)


def each_refusal_says_why():
    """What is not of the form is refused naming the part that is not."""
    for value, why in (("v1.0.0-rc.1", "without its tag's `v`: 1.0.0-rc.1"),
                       ("01.0.0", "a leading zero"), ("1.0.00-rc.1", "a leading zero"),
                       ("1.0.0+build.5", "build metadata (`+build.5`)"), ("1.0.0-rc.1+b", "build metadata (`+b`)"),
                       ("1.0.0-beta.1", "`-beta.1` is not a candidate's `-rc.N`"),
                       ("1.0.0-rc1", "`-rc1` is not a candidate's `-rc.N`"),
                       ("1.0.0-rc.0", "`-rc.0` is not a candidate's `-rc.N`"),
                       ("1.0.0-rc.01", "`-rc.01` is not a candidate's `-rc.N`"),
                       ("1.0.0-RC.1", "`-RC.1` is not a candidate's `-rc.N`"),
                       ("1.0.0-rc.1.2", "`-rc.1.2` is not a candidate's `-rc.N`"),
                       ("1.0", "not three numbers"), ("", "not three numbers"), ("1.0.0;id", "not three numbers")):
        said = version.refusal(value)
        assert said and why in said, f"{value!r}: {said}"


def another_form_is_refused_before_a_file_is_read():
    """`tools/version.py` alone in a directory -- no Cargo.toml, no fixture
    set, no repository -- refuses a version of another form for its form
    and says nothing else: the refusal comes before the tree is read. Asked
    for a set first, such a version is answered with a set's refusal, or
    with the file that could not be opened. A version of the form, which
    does go on to the tree, shows there is none here."""
    with tempfile.TemporaryDirectory() as d:
        tool = pathlib.Path(d) / "tools" / "version.py"
        tool.parent.mkdir()
        shutil.copyfile(HERE / "version.py", tool)
        env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}

        def run(v):
            return subprocess.run([sys.executable, str(tool), v], capture_output=True, text=True, env=env, cwd=d)

        for bad in ("1.0.0-beta.1", "v1.0.0-rc.1", "1.0.0-rc.0", "01.0.0", "1.0", "1.0.0+b"):
            r = run(bad)
            assert r.returncode != 0 and r.stderr == version.refusal(bad) + "\n" and r.stdout == "", \
                f"{bad}, no tree to read: {r.stdout}{r.stderr}"
        r = run("1.0.0-rc.1")
        assert r.returncode != 0 and "is refused" not in r.stderr and "Cargo.toml" in r.stderr, \
            f"a version of the form read no tree: {r.stderr}"


def each_ecosystems_spelling():
    """PyPI's spelling of a candidate, and the range that holds the web
    client's: a release's are the number and the floor alone."""
    assert version.pep440("1.0.0-rc.1") == "1.0.0rc1" and version.pep440("12.34.56-rc.10") == "12.34.56rc10"
    assert version.pep440("1.0.0") == "1.0.0" and version.pep440("0.2.0") == "0.2.0"
    assert version.peer("1.0.0-rc.1") == " || >=1.0.0-rc.1" and version.peer("1.0.0") == ""


def a_candidate_asks_for_no_set():
    """Moving on from a candidate's version asks for neither its set nor
    its tag, whether the clone has the tag or not; a candidate's tag in a
    clone, its release's beside it or not, asks for no set; and a release
    reached through candidates is still asked for its own."""
    released = lambda root, v: True
    never = lambda root, v: False
    with tempfile.TemporaryDirectory() as d:
        root = pathlib.Path(d)
        for new in ("1.0.0-rc.2", "1.0.0", "1.0.1"):
            for has in (released, never):
                assert version.missing_set(root, "1.0.0-rc.1", new, has) is None, f"a candidate's set or tag asked for {new}"
        why = version.missing_set(root, "1.0.0", "1.1.0-rc.1", never)
        assert why and "refs/tags/v1.0.0)" in why and "git fetch --tags" in why, "a release's tag not asked of a candidate after it"
        why = version.missing_set(root, "1.0.0", "1.1.0-rc.1", released)
        assert why and "make compat-fixtures V=1.0.0" in why, "a release's set not asked of a candidate after it"
        git(root, "init", "-q")
        git(root, "commit", "-q", "--allow-empty", "-m", "a release")
        for tag in ("v0.1.12", "v0.2.0", "v1.0.0-rc.1", "v1.0.0-rc.2", "integrations/go/v1.0.0-rc.1", "v1.0.0-beta.1",
                    "v1.0.0rc1", "v1.1.0-rc.1"):
            git(root, "tag", tag)
        assert version.released_tags(root) == ["0.2.0"], version.released_tags(root)
        whole = {"README.md": b"# set\n", "server.fennec": b"FENECDB\x01", "server.answers": b"{}\n"}
        sets = (root / version.WALK).parent
        write_set(sets / "v0.2.0", whole)
        write_walk(root, [("v0.2.0", "v0.2.0", sums_of(sets / "v0.2.0"))])
        assert version.sets_of_tags_problems(root) == [], version.sets_of_tags_problems(root)
        git(root, "tag", "v1.0.0")
        assert version.released_tags(root) == ["0.2.0", "1.0.0"], version.released_tags(root)
        problems = version.sets_of_tags_problems(root)
        assert len(problems) == 1 and "v1.0.0 was released (its tag) and has no fixture set" in problems[0], problems


def forms(v, py, peer):
    """Every file a version goes into, by its path, each with what says
    `v` there: a text the file holds, or a pattern whose one group is it.
    `py` is PyPI's spelling of `v` and `peer` the range the web client is a
    peer by."""
    said = lambda pattern, want=v: (pattern, want)
    lock = lambda name: [f'  "version": "{v}",\n  "lockfileVersion"', f'      "name": "{name}",\n      "version": "{v}",']
    notes = [f"## {v}\n\nThe release notes: https://github.com/fennec-db/fennecdb/releases/tag/v{v}\n\n"]
    web = said(r'"@fennecdb/web": "(>=[^"]+)"', peer)
    return {
        "Cargo.toml": [f'\nversion = "{v}"\n'] + [f'\nfennec-{c} = {{ version = "{v}", path = ' for c in
                                                  ("core", "ql", "abi", "http", "wire", "import", "tls")],
        "integrations/python/pyproject.toml": [f'\nversion = "{py}"\n'],
        "web/package.json": [f'\n  "version": "{v}",\n'],
        "integrations/react/package.json": [f'\n  "version": "{v}",\n'],
        "integrations/react/package-lock.json": lock("@fennecdb/react"),
        "integrations/cloudflare/package.json": [f'\n  "version": "{v}",\n', web],
        "integrations/cloudflare/package-lock.json": lock("@fennecdb/cloudflare") + [web],
        "integrations/langchain/package.json": [f'\n  "version": "{v}",\n', web],
        "integrations/langchain/package-lock.json": lock("@fennecdb/langchain") + [web],
        "integrations/grafana/package.json": [f'\n  "version": "{v}",\n'],
        "integrations/grafana/package-lock.json": lock("fennecdb-datasource"),
        "README.md": [said(r"ghcr\.io/fennec-db/fennec-server:(\S+)")],
        "integrations/dotnet/FennecDb/FennecDb.csproj": [f"<Version>{v}</Version>"],
        "integrations/kotlin/build.gradle.kts": [f'\n    version = "{v}"\n'],
        "integrations/dart/fennecdb_flutter/android/build.gradle": [f"\nversion '{v}'\n"],
        "integrations/dart/fennecdb/pubspec.yaml": [f"\nversion: {v}\n"],
        "integrations/dart/fennecdb_flutter/pubspec.yaml": [f"\nversion: {v}\n", f"\n  fennecdb: {v}\n"],
        "integrations/dart/fennecdb_flutter/example/pubspec.yaml": [f"\nversion: {v}\n"],
        "integrations/dart/fennecdb_flutter/ios/fennecdb_flutter.podspec": [said(r"\n  s\.version += '([^']+)'\n")],
        "integrations/dart/fennecdb_flutter/macos/fennecdb_flutter.podspec": [said(r"\n  s\.version += '([^']+)'\n")],
        "integrations/dart/fennecdb/CHANGELOG.md": notes,
        "integrations/dart/fennecdb_flutter/CHANGELOG.md": notes,
        "Package.swift": [f'\nlet release = "{v}"\n'],
        "integrations/swift/README.md": [f'.package(url: "https://github.com/fennec-db/fennecdb", from: "{v}")'],
        "examples/web-local/package.json": [f'\n    "@fennecdb/web": "^{v}"'],
        "examples/react/package.json": [f'\n    "@fennecdb/web": "^{v}"', f'\n    "@fennecdb/react": "^{v}"'],
        "examples/node-server/package.json": [f'\n    "@fennecdb/web": "^{v}"'],
        "examples/python/requirements.txt": [said(r"^fennecdb==(\S+)$", py)],
        "examples/go/go.mod": [f"\nrequire github.com/fennec-db/fennecdb/integrations/go v{v}\n"],
        "examples/dotnet/Notes.csproj": [f'<PackageReference Include="FennecDb" Version="{v}" />'],
        "examples/rust/Cargo.toml": [f'\n{c} = {{ git = "https://github.com/fennec-db/fennecdb", tag = "v{v}"'
                                     for c in ("fennec-core", "fennec-ql", "fennec-abi")],
        "examples/swift/Package.swift": [f'.package(url: "https://github.com/fennec-db/fennecdb", from: "{v}")'],
        "examples/kotlin-android/gradle.properties": [f"\nfennecVersion={v}\n"],
        "examples/flutter/pubspec.yaml": [f"\nversion: {v}\n", f"\n  fennecdb: ^{v}\n", f"\n  fennecdb_flutter: ^{v}\n"],
    }


CHANGELOGS = ("integrations/dart/fennecdb/CHANGELOG.md", "integrations/dart/fennecdb_flutter/CHANGELOG.md")
PATHS = tuple(forms("", "", ""))


def a_candidate_is_written_everywhere_and_over(tree=HERE.parent):
    """`tools/version.py` run in a scratch repository holding every file a
    version goes into, as `tree` has them (this tree's): a candidate in
    each, in its ecosystem's spelling, what the Dart changelog held under
    `## Unreleased` its entry; the next candidate over it, with no tag of
    the first; 1.0.0 refused while the API baselines are not frozen,
    nothing written, and written over the candidate whole once they are,
    the candidates' tags in the clone asking for nothing; and the release
    after it asked for 1.0.0's own tag. Then all of it again from the files
    that run left at 1.0.0: the tree holds that version one day, its tag
    and its set with it, and a check that passes only from another version
    fails every pull request for as long as main holds it."""
    with tempfile.TemporaryDirectory() as d:
        repo = pathlib.Path(d)
        for path in PATHS:
            (repo / path).parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(tree / path, repo / path)
        (repo / "tools").mkdir()
        for tool in ("version.py", "api_compat.py"):
            shutil.copyfile(HERE / tool, repo / "tools" / tool)
        frozen = repo / "integrations" / "api-golden" / "frozen.json"
        frozen.parent.mkdir(parents=True)
        frozen.write_text('{\n "frozen": null\n}\n')
        # What moving on from this tree's own version asks: its set and its
        # tag where it is a release's, and v0.2.0's, which every tree names.
        at = version.parsed(version.current_version(repo))
        held = ["0.2.0"] + ([".".join(map(str, at[:3]))] if at and at[3] is None and at[:3] > (0, 2, 0) else [])
        sets = (repo / version.WALK).parent
        for v in held:
            write_set(sets / f"v{v}", {"README.md": b"# set\n", "server.fennec": b"FENECDB\x01", "server.answers": b"{}\n"})
        write_walk(repo, [(f"v{v}", f"v{v}", sums_of(sets / f"v{v}")) for v in held])
        git(repo, "init", "-q")
        git(repo, "add", ".")
        git(repo, "commit", "-q", "-m", "a release")
        for v in held:
            git(repo, "tag", f"v{v}")
        floor = re.search(r'"@fennecdb/web": "(>=[0-9.]+)', (repo / "integrations/cloudflare/package.json").read_text()).group(1)
        env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}

        def run(*args):
            return subprocess.run([sys.executable, str(repo / "tools" / "version.py"), *args],
                                  capture_output=True, text=True, env=env)

        def texts():
            return {path: (repo / path).read_text(encoding="utf-8") for path in PATHS}

        def link(v):
            return f"## {v}\n\nThe release notes: https://github.com/fennec-db/fennecdb/releases/tag/v{v}\n\n"

        def written(v, py, peer):
            for path, wants in forms(v, py, peer).items():
                text = (repo / path).read_text(encoding="utf-8")
                for want in wants:
                    if isinstance(want, tuple):
                        found = re.findall(want[0], text, flags=re.M)
                        assert found == [want[1]], f"{path}: /{want[0]}/ reads {found}, not [{want[1]!r}]"
                    else:
                        assert want in text, f"{path}: no {want!r}"

        def gone(*olds):
            for path, text in texts().items():
                for old in olds:
                    assert path in CHANGELOGS or old not in text, f"{path}: still says {old}"

        # The site holds the README's tag to the workspace's version
        # (site/build.py's claim): its pattern reads a candidate's whole.
        claim = re.search(r'\("README\.md", r"(fennec-server:[^"]+)", "version", 0\)',
                          (HERE.parent / "site" / "build.py").read_text(encoding="utf-8"))
        assert claim, "site/build.py: no claim of the README's image tag"

        before = texts()
        # What a change a user must act on left under `## Unreleased`, up
        # to the entry below it (`changelogs`).
        unreleased = {path: m.group(1) for path in CHANGELOGS
                      for m in [re.search(r"^## Unreleased\n\n((?:.*\n)*?)(?=## )", before[path], flags=re.M)] if m}
        for bad in ("1.0.0-beta.1", "v1.0.0-rc.1", "1.0.0-rc.0", "1.0.0+b"):
            r = run(bad)
            assert r.returncode != 0 and f"{bad!r} is refused: a version is X.Y.Z, or X.Y.Z-rc.N" in r.stderr, \
                f"{bad} taken: {r.stderr}"
        r = run()
        assert r.returncode != 0 and "usage: version.py X.Y.Z | X.Y.Z-rc.N" in r.stderr, r.stderr
        assert texts() == before, "a refused version wrote a file"

        r = run("1.0.0-rc.1")
        assert r.returncode == 0, f"a candidate refused, the baselines not frozen: {r.stderr}"
        assert "pyproject.toml (1.0.0rc1)" in r.stdout, r.stdout
        written("1.0.0-rc.1", "1.0.0rc1", f"{floor} || >=1.0.0-rc.1")
        assert re.findall(claim.group(1), (repo / "README.md").read_text()) == ["1.0.0-rc.1"], "the site reads another tag"
        # The first candidate is the first version to carry what was under
        # `## Unreleased`: its entry, the notes' link first.
        for path, notes in unreleased.items():
            text = (repo / path).read_text(encoding="utf-8")
            assert link("1.0.0-rc.1") + notes in text and "## Unreleased" not in text, f"{path}: its unreleased notes"

        # The next candidate, the first never tagged: nothing asked of it.
        r = run("1.0.0-rc.2")
        assert r.returncode == 0, f"a candidate after one with no tag refused: {r.stderr}"
        written("1.0.0-rc.2", "1.0.0rc2", f"{floor} || >=1.0.0-rc.2")
        gone("1.0.0-rc.1", "1.0.0rc1")

        # 1.0.0 itself waits for the freeze, the candidates' tags in the
        # clone or not.
        for tag in ("v1.0.0-rc.1", "v1.0.0-rc.2", "integrations/go/v1.0.0-rc.2"):
            git(repo, "tag", tag)
        before = texts()
        for v in ("1.0.0", "1.0.1-rc.1", "1.1.0-rc.1"):
            r = run(v)
            assert r.returncode != 0 and f"version {v} refused: freeze the API baselines first" in r.stderr, \
                f"{v} let through, the baselines not frozen: {r.stderr}"
        assert texts() == before, "a version refused for the freeze wrote a file"
        frozen.write_text('{\n "frozen": "1.0"\n}\n')
        r = run("1.0.0")
        assert r.returncode == 0, f"1.0.0 refused, the baselines frozen and its candidates tagged: {r.stderr}"
        assert "rc" not in r.stdout + r.stderr, f"a candidate asked for something: {r.stdout}{r.stderr}"
        written("1.0.0", "1.0.0", floor)
        gone("1.0.0-rc", "1.0.0rc")
        assert re.findall(claim.group(1), (repo / "README.md").read_text()) == ["1.0.0"], "the site reads another tag"
        # The notes stay under the candidate that first carried them, each
        # later entry its notes' link alone, 1.0.0's too.
        for path, notes in unreleased.items():
            text = (repo / path).read_text(encoding="utf-8")
            assert link("1.0.0") + link("1.0.0-rc.2") + link("1.0.0-rc.1") + notes in text, f"{path}: its entries"

        # The release is asked for its own tag: its candidates' are not it.
        # Where the tree itself holds 1.0.0, this repository was given that
        # tag to make its first move, away from it, and it is taken back
        # here: left, it let 1.0.1 through and failed this check.
        if "1.0.0" in held:
            git(repo, "tag", "-d", "v1.0.0")
        r = run("1.0.1")
        assert r.returncode != 0 and "refs/tags/v1.0.0)" in r.stderr and "git fetch --tags" in r.stderr, \
            f"1.0.0 with no tag of its own let through: {r.stderr}"
        if tree == HERE.parent:
            a_candidate_is_written_everywhere_and_over(repo)


def the_sites_build_takes_a_candidate():
    """site/build.py at a candidate's version, the workspace's stood in
    for. The site names the tree's version, a candidate's as a release's
    (RELEASING.md, "1.0"): every `{{version}}` of a page is it. And every
    claim on a page saying `{{version}}` reads the page as it does at this
    tree's version: four read the comparison pages' `fennec.wasm <version>`
    as digits and periods alone, matched nothing at 1.0.0-rc.1, and the
    build CI runs refused the pull request writing a candidate's version."""
    site = HERE.parent / "site"
    sys.path.insert(0, str(site))
    try:
        spec = importlib.util.spec_from_file_location("site_build", site / "build.py")
        build = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(build)
    finally:
        sys.path.remove(str(site))
    claims = build.CLAIMS + build.SIZE_PAGE_CLAIMS + build.YCSB_PAGE_CLAIMS + build.FIGURE_CLAIMS
    says = {rel for rel, *_ in claims
            if (HERE.parent / rel).is_file() and "{{version}}" in (HERE.parent / rel).read_text(encoding="utf-8")}
    assert {"site/content/docs/vs-sqlite.html", "site/content/docs/vs-pglite.html"} <= says, sorted(says)
    facts = {fact for rel, _, fact, _ in claims if rel in says}

    def unread():
        return [p for p in build.claims_against({}, {}, lambda fact: fact in facts) if "nothing matched" in p]

    as_it_is = unread()
    workspace = build.workspace_version
    try:
        for v in ("1.0.0-rc.1", "12.34.56-rc.10", "9.8.7"):
            build.workspace_version = lambda v=v: v
            said = build.filled("fennec-server:{{version}}")
            assert said == f"fennec-server:{v}", f"at {v} a page names {said}"
            now = unread()
            assert now == as_it_is, f"at {v} a claim no longer reads its page: {[p for p in now if p not in as_it_is]}"
    finally:
        build.workspace_version = workspace


def sh(script, *args, shell="sh", **env):
    e = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
    e.update(env)
    return subprocess.run([shell, "-c", script, shell, *args], capture_output=True, text=True, env=e)


def the_scripts_take_a_candidate():
    """What a workflow hands a candidate's version to. swift-binary.yml's
    pull request writes it into Package.swift (set-binary.sh), where
    release.yml's `apple` job reads it back as the tag's; the XCFramework's
    bundle version is its three numbers; and packages.sh spells PyPI's as
    version.py writes it."""
    swift = HERE.parent / "integrations" / "swift"
    with tempfile.TemporaryDirectory() as d:
        root = pathlib.Path(d)
        (root / "integrations" / "swift").mkdir(parents=True)
        script = root / "integrations" / "swift" / "set-binary.sh"
        shutil.copyfile(swift / "set-binary.sh", script)
        shutil.copyfile(HERE.parent / "Package.swift", root / "Package.swift")
        before = (root / "Package.swift").read_text()
        for v, sum_ in (("1.0.0-beta.1", "a" * 64), ("v1.0.0-rc.1", "a" * 64), ("1.0.0-rc.0", "a" * 64),
                        ("01.0.0", "a" * 64), ("1.0.0-rc.1\n", "a" * 64), ("1.0.0-rc.1", "a" * 63), ("1.0.0-rc.1", "A" * 64)):
            r = subprocess.run(["sh", str(script), v, sum_], capture_output=True, text=True)
            assert r.returncode != 0 and "X.Y.Z-rc.N for a candidate" in r.stderr, f"set-binary.sh took {v!r} {sum_}: {r.stderr}"
            assert (root / "Package.swift").read_text() == before, f"set-binary.sh wrote for {v!r}"
        for v, sum_ in (("1.0.0-rc.1", "b" * 64), ("1.0.0-rc.12", "c" * 64), ("1.0.0", "d" * 64)):
            r = subprocess.run(["sh", str(script), v, sum_], capture_output=True, text=True)
            assert r.returncode == 0, f"set-binary.sh refused {v}: {r.stderr}"
            text = (root / "Package.swift").read_text()
            assert f'\nlet release = "{v}"\n' in text and f'\nlet checksum = "{sum_}"\n' in text, f"Package.swift after {v}"
            # release.yml's `apple` job reads the release so, and holds it to the tag.
            r = sh("sed -n 's/^let release = \"\\(.*\\)\"/\\1/p' \"$1\"", str(root / "Package.swift"))
            assert r.stdout == f"{v}\n", f"release.yml reads {r.stdout!r} for {v}"

        line = [x for x in (swift / "build-xcframework.sh").read_text().splitlines() if x.startswith("VERSION=$(sed ")]
        assert len(line) == 1, f"build-xcframework.sh: its VERSION line, {line}"
        for v, bundle in (("1.0.0-rc.1", "1.0.0"), ("12.34.56-rc.10", "12.34.56"), ("0.2.0", "0.2.0"), ("1.0.0", "1.0.0")):
            (root / "Cargo.toml").write_text(f'[workspace.package]\nversion = "{v}"\n\n[workspace.dependencies]\n'
                                             f'fennec-core = {{ version = "{v}", path = "crates/fennec-core" }}\n')
            r = sh(line[0] + '\nprintf "%s" "$VERSION"', ROOT=str(root))
            assert r.stdout == bundle, f"the XCFramework's bundle of {v} says {r.stdout!r}, not {bundle}"

    text = (HERE.parent / "integrations" / "packages.sh").read_text()
    spelling = re.search(r'^case "\$version" in\n(?:.*\n)*?esac\n', text, flags=re.M)
    assert spelling, "packages.sh: no spelling of PyPI's version"
    for v in ("0.2.0", "1.0.0", "1.0.0-rc.1", "12.34.56-rc.10"):
        r = sh(f'version=$1\n{spelling.group(0)}printf "%s" "$pyversion"', v, shell="bash")
        assert r.stdout == version.pep440(v), f"packages.sh spells PyPI's {v} {r.stdout!r}, version.py {version.pep440(v)!r}"
    assert '"$py" != "$pyversion"' in text and 'fennecdb-$pyversion-py3-none-any.whl' in text, \
        "packages.sh holds the Python package to another spelling"


class VersionGate(unittest.TestCase):
    """The same checks under `python3 -m unittest tools/test_version.py`."""

    def test_missing_set_reasons(self):
        missing_set_reasons()

    def test_version_py_refuses_as_a_process(self):
        version_py_refuses_as_a_process()

    def test_named_sets_held(self):
        named_sets_held()

    def test_tags_read_from_git(self):
        tags_read_from_git()

    def test_the_form_is_a_tags(self):
        the_form_is_a_tags()

    def test_each_refusal_says_why(self):
        each_refusal_says_why()

    def test_another_form_is_refused_before_a_file_is_read(self):
        another_form_is_refused_before_a_file_is_read()

    def test_each_ecosystems_spelling(self):
        each_ecosystems_spelling()

    def test_a_candidate_asks_for_no_set(self):
        a_candidate_asks_for_no_set()

    def test_a_candidate_is_written_everywhere_and_over(self):
        a_candidate_is_written_everywhere_and_over()

    def test_the_sites_build_takes_a_candidate(self):
        the_sites_build_takes_a_candidate()

    def test_the_scripts_take_a_candidate(self):
        the_scripts_take_a_candidate()


def main():
    missing_set_reasons()
    version_py_refuses_as_a_process()
    named_sets_held()
    tags_read_from_git()
    the_form_is_a_tags()
    each_refusal_says_why()
    another_form_is_refused_before_a_file_is_read()
    each_ecosystems_spelling()
    a_candidate_asks_for_no_set()
    a_candidate_is_written_everywhere_and_over()
    the_sites_build_takes_a_candidate()
    the_scripts_take_a_candidate()
    print("version.py: a release after one with no whole fixture set, or with no tag in this clone, is refused, "
          "its main run as a process; every set the tree names is whole; a candidate's version is written in "
          "each ecosystem's spelling and over, asks for no set, and goes past the freeze 1.0.0 waits for; the "
          "site's build reads its pages at a candidate's version")


if __name__ == "__main__":
    sys.exit(main())
