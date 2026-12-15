#!/usr/bin/env python3
"""tools/compat_fixtures.py writes a release's fixture set only with that
release's programs (docs/design/compatibility.md, *Fixture sets*): `write`
holds the directory `build` filled to its MANIFEST.json before any program
of it runs -- every file named there by its SHA-256 and none other, the
tag and its commit, the compiler the tag pins, every file taken from the
tag's tree the tag's own bytes, every program the set needs built, no
path under a home directory anywhere in it, its cargo home and tree
`build`'s own -- and refuses a set named other than its tag or a further
set of it (`<tag>+<n>`, n from 2). Run against a repository of its own
holding a tag, so it needs no tag of this clone's (CI checks out none).
`build`'s cargo home, its own beside the tree, is filled with copies of
the locked crates alone; and every set of the tree is held as `write`
holds a manifest: no home directory, `build`'s own cargo home and tree.
A set holds the times beside each fed server's file from the release that
keeps them on, and none before it."""

import hashlib
import importlib.util
import json
import os
import pathlib
import subprocess
import tempfile
import unittest

HERE = pathlib.Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("compat_fixtures", HERE / "compat_fixtures.py")
cf = importlib.util.module_from_spec(spec)
spec.loader.exec_module(cf)

TAG = "v9.9.9"


def git(repo, *args):
    env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
    return subprocess.run(["git", "-C", str(repo), "-c", "user.name=t", "-c", "user.email=t@t", *args],
                          check=True, capture_output=True, text=True, env=env).stdout


def refused(f, *args):
    """What `f` died saying, or None where it went on."""
    try:
        f(*args)
    except SystemExit as e:
        return str(e.code)
    return None


class Scratch:
    """A repository tagged `TAG` and a directory of programs `build` would
    have made from it, with their manifest; `ROOT` pointed at the
    repository while it lasts."""

    def __enter__(self):
        self.dir = tempfile.TemporaryDirectory()
        d = pathlib.Path(self.dir.name)
        self.repo, self.bins = d / "repo", d / "bins"
        tree = {
            "rust-toolchain.toml": b'[toolchain]\nchannel = "1.99.1"\n',
            "web/fennec.js": b"export const tag = 'v9.9.9'\n",
            "crates/fennec-core/src/tz/zones.bin": b"zones",
            "integrations/cloudflare/index.js": b"export function persist() {}\n",
        }
        for name, data in tree.items():
            (self.repo / name).parent.mkdir(parents=True, exist_ok=True)
            (self.repo / name).write_bytes(data)
        git(self.repo, "init", "-q")
        git(self.repo, "add", ".")
        git(self.repo, "commit", "-q", "-m", "a release")
        git(self.repo, "tag", TAG)
        self.commit = git(self.repo, "rev-parse", "HEAD").strip()
        # A program that says another version: one run past a skipped
        # check refuses in other words than the check's.
        built = {name: b"#!/bin/sh\necho 'fennec 0.0.0'\n" for name in ("fennec-server", "fennec", "compat_writer")}
        built["web/fennec.wasm"] = b"\0asm"
        kept = {"web/fennec.js": tree["web/fennec.js"], "web/collate/zones.bin": b"zones",
                "cloudflare/index.js": tree["integrations/cloudflare/index.js"]}
        for name, data in {**built, **kept}.items():
            (self.bins / name).parent.mkdir(parents=True, exist_ok=True)
            (self.bins / name).write_bytes(data)
            os.chmod(self.bins / name, 0o755)
        self.manifest = {
            "tag": TAG, "commit": self.commit, "toolchain": "1.99.1",
            "rustc": "rustc 1.99.1 (58cf8f9c3 2026-10-13)", "cargo": "cargo 1.99.1 (5f94df478 2026-08-27)",
            "cargo_home": str(cf.cargo_home_of(TAG)), "sdk": "macOS SDK 26.2, ld 1230.1",
            "tree": str(cf.tree_of(TAG) / "src"),
            "built": {"fennec": "build --profile cli --locked --offline -p fennec-cli", "web/fennec.wasm": "make wasm"},
            "files": {name: hashlib.sha256(data).hexdigest() for name, data in {**built, **kept}.items()},
        }
        self.save()
        self.root, cf.ROOT = cf.ROOT, self.repo
        return self

    def save(self):
        (self.bins / "MANIFEST.json").write_text(json.dumps(self.manifest, indent=1))

    def put(self, name, data):
        """`name` in the programs' directory as `data`, the manifest naming
        the new bytes: the manifest whole, the file another one."""
        (self.bins / name).write_bytes(data)
        self.manifest["files"][name] = hashlib.sha256(data).hexdigest()
        self.save()

    def __exit__(self, *exc):
        cf.ROOT = self.root
        self.dir.cleanup()


class Manifest(unittest.TestCase):
    def test_a_whole_directory_is_taken(self):
        with Scratch() as s:
            self.assertEqual(cf.checked(s.bins, TAG)["commit"], s.commit)

    def test_write_refuses_a_program_not_the_manifest_s_before_it_runs(self):
        with Scratch() as s:
            (s.bins / "fennec-server").write_bytes(b"#!/bin/sh\necho 'fennec 9.9.9'\n")
            out = pathlib.Path(s.dir.name) / "sets" / TAG
            why = refused(cf.write, s.bins, out)
            self.assertIn("fennec-server: not the bytes the manifest names", why or "")
            self.assertFalse(out.exists() and any(out.iterdir()), "files written by a refused write")

    def test_each_refusal(self):
        cases = [
            ("a file beside the manifest's", lambda s: (s.bins / "extra").write_bytes(b"x"),
             "extra: not in the manifest"),
            ("a program missing", lambda s: (s.bins / "fennec").unlink(), "fennec: missing"),
            ("the web client not the tag's", lambda s: s.put("web/fennec.js", b"export const tag = 'main'\n"),
             f"web/fennec.js: not {TAG}'s web/fennec.js"),
            ("a collation not the tag's", lambda s: s.put("web/collate/zones.bin", b"other"),
             f"web/collate/zones.bin: not {TAG}'s crates/fennec-core/src/tz/zones.bin"),
            ("the module not the tag's", lambda s: s.put("cloudflare/index.js", b"//\n"),
             f"cloudflare/index.js: not {TAG}'s integrations/cloudflare/index.js"),
            ("another compiler", lambda s: (s.manifest.update(rustc="rustc 1.100.0 (x 2026-11-27)"), s.save()),
             "not the pinned rustc 1.99.1"),
            ("another commit", lambda s: (s.manifest.update(commit="0" * 40), s.save()),
             f"built from commit {'0' * 40}"),
            ("another tag", lambda s: (s.manifest.update(tag="v9.9.8"), s.save()), "built from v9.9.8"),
            ("the writer not built", lambda s: ((s.bins / "compat_writer").unlink(),
                                                s.manifest["files"].pop("compat_writer"), s.save()),
             "compat_writer: not built"),
            # What the programs' digests are its build's alone by.
            *[(f"no {k}", lambda s, k=k: (s.manifest.pop(k), s.save()), f"no `{k}`")
              for k in ("cargo_home", "sdk", "tree")],
            # A set is public: a path under a home directory names its
            # owner, the form v0.2.0's set landed with first -- a command
            # line of `built` too, by the cargo it ran.
            *[(f"{k} {path}", lambda s, k=k, path=path: (s.manifest.update({k: path}), s.save()),
               f"`{k}` names a path under a home directory")
              for k, path in (("cargo_home", "/home/t/.cargo"), ("cargo_home", "/Users/me/.cargo"),
                              ("cargo_home", "/root/.cargo"), ("cargo_home", "/private/var/root/.cargo"),
                              ("cargo_home", "C:\\Users\\t\\.cargo"),
                              ("tree", "/home/t/fennec-compat-build-v9.9.9/src"))],
            ("a command run by a home's cargo",
             lambda s: (s.manifest["built"].update(fennec="/Users/me/.cargo/bin/cargo build --profile cli"),
                        s.save()),
             "`built.fennec` names a path under a home directory"),
            # And anywhere but `build`'s own, nobody's home or not.
            *[(f"{k} elsewhere", lambda s, k=k, path=path: (s.manifest.update({k: path}), s.save()),
               f"`{k}` is {path}, not under {cf.tree_of(TAG)}")
              for k, path in (("cargo_home", "/opt/anything/.cargo"), ("tree", "/var/folders/x/T/tmp1/src"),
                              ("cargo_home", "/tmp/fennec-compat-build-v9.9.8/cargo"))],
        ]
        for what, change, words in cases:
            with self.subTest(what), Scratch() as s:
                change(s)
                why = refused(cf.checked, s.bins, TAG)
                self.assertIn(words, why or "", f"{what}: {why}")

    def test_a_set_is_named_by_its_tag_or_a_further_set_of_it(self):
        with Scratch() as s:
            sets = pathlib.Path(s.dir.name) / "sets"
            for name in ("v9.9.9+1", "v9.9.9+02", "v9.9.9-rc.1", "9.9.9", "v9.9.9+x"):
                why = refused(cf.write, s.bins, sets / name)
                self.assertIn("a set is named by its tag", why or "", f"{name}: {why}")
            # A further set is held to its tag's programs as the first is.
            (s.bins / "fennec").write_bytes(b"changed")
            why = refused(cf.write, s.bins, sets / "v9.9.9+2")
            self.assertIn("fennec: not the bytes the manifest names", why or "")


class CargoHome(unittest.TestCase):
    """`build` builds under a cargo home of its own, at one path beside the
    tree and nobody's, holding copies of what the machine's cache holds of
    the tag's Cargo.lock."""

    LOCK = """version = 4

[[package]]
name = "fennec-core"
version = "0.2.0"

[[package]]
name = "ring"
version = "0.17.14"
source = "registry+https://github.com/rust-lang/crates.io-index"
checksum = "00"

[[package]]
name = "cc"
version = "1.2.0"
source = "registry+https://github.com/rust-lang/crates.io-index"

[[package]]
name = "cc"
version = "1.1.0"
source = "registry+https://github.com/rust-lang/crates.io-index"

[[package]]
name = "windows-sys"
version = "0.59.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
"""

    def test_one_path_beside_the_tree_and_nobody_s(self):
        home = cf.cargo_home_of(TAG)
        self.assertEqual(home, cf.tree_of(TAG) / "cargo")
        self.assertEqual(cf.homes_named({"cargo_home": str(home)}), [])

    def test_filled_with_copies_of_the_locked_crates_alone(self):
        with tempfile.TemporaryDirectory() as d:
            source, home = pathlib.Path(d) / "machine", pathlib.Path(d) / "build" / "cargo"
            index = source / "registry" / "index" / "index.crates.io-1949cf8c6b5b557f"
            cache = source / "registry" / "cache" / "index.crates.io-1949cf8c6b5b557f"
            # windows-sys never fetched on this machine; serde fetched, and
            # not the lock's.
            held = {index / "config.json": b"{}", index / ".cache/ri/ng/ring": b"ring's entry",
                    index / ".cache/2/cc": b"cc's entry", index / ".cache/se/rd/serde": b"serde's entry",
                    cache / "ring-0.17.14.crate": b"ring", cache / "cc-1.2.0.crate": b"cc",
                    cache / "cc-1.1.0.crate": b"cc's older",
                    cache / "serde-1.0.0.crate": b"serde"}
            for p, data in held.items():
                p.parent.mkdir(parents=True, exist_ok=True)
                p.write_bytes(data)
            # cc at two versions: one entry, two crates, and the count the
            # files'.
            self.assertEqual(cf.fill_cargo_home(home, self.LOCK, source), 6)
            made = {p.relative_to(home).as_posix(): p for p in home.rglob("*") if not p.is_dir()}
            mine = "registry/index/index.crates.io-1949cf8c6b5b557f"
            cached = "registry/cache/index.crates.io-1949cf8c6b5b557f"
            self.assertEqual(sorted(made), sorted([f"{mine}/config.json", f"{mine}/.cache/ri/ng/ring",
                                                   f"{mine}/.cache/2/cc", f"{cached}/ring-0.17.14.crate",
                                                   f"{cached}/cc-1.2.0.crate", f"{cached}/cc-1.1.0.crate"]))
            # Copies: what cargo writes beside them stays in the build's home.
            for name, p in made.items():
                self.assertFalse(p.is_symlink(), name)
                self.assertNotEqual(p.stat().st_ino, (source / name).stat().st_ino, name)
                self.assertEqual(p.read_bytes(), (source / name).read_bytes(), name)

    def test_a_source_other_than_crates_io_is_refused(self):
        lock = self.LOCK + '\n[[package]]\nname = "x"\nversion = "1.0.0"\nsource = "git+https://example.com/x#0"\n'
        with tempfile.TemporaryDirectory() as d:
            why = refused(cf.fill_cargo_home, pathlib.Path(d) / "cargo", lock, pathlib.Path(d))
            self.assertIn("x 1.0.0 comes from git+https://example.com/x#0, not crates.io", why or "")

    def test_a_home_is_found_anywhere_a_path_starts(self):
        manifest = {"built": {"a": "make wasm PATH=/home/t/bin", "b": ["x", "C:\\Users\\t\\cargo.exe"]},
                    "inputs": {"/Users/me/x.py": "0", "web/home/x.js": "0", "tools/root/y": "0"},
                    "sdk": "macOS SDK 26.2, ld 1230.1", "tree": "/rootfs/src", "files": {"homes.json": "0"}}
        self.assertEqual(cf.homes_named(manifest), ["built.a", "built.b.1", "inputs./Users/me/x.py"])

    def test_the_index_s_layout(self):
        self.assertEqual([cf.index_entry(n) for n in ("a", "cc", "syn", "ring", "Inflector")],
                         ["1/a", "2/cc", "3/s/syn", "ri/ng/ring", "in/fl/inflector"])


class TheTree(unittest.TestCase):
    """Every set the tree holds, held to what `write` takes of a manifest."""

    def manifests(self):
        manifests = sorted(cf.SETS.glob("v*/MANIFEST.json"))
        self.assertTrue(manifests, f"{cf.SETS}: no set")
        return [(p.relative_to(cf.ROOT), json.loads(p.read_text())) for p in manifests]

    def test_no_set_names_a_home_directory(self):
        """A path under a home directory is a login made public."""
        for name, m in self.manifests():
            named = cf.homes_named(m)
            self.assertEqual(named, [], f"{name}: {named} under a home directory")

    def test_every_set_was_built_in_build_s_own_paths(self):
        """Its cargo home and tree `build`'s for its tag, as a machine of
        either `/tmp` names them."""
        for name, m in self.manifests():
            for k, paths in cf.own_paths(m["tag"]).items():
                self.assertIn(m.get(k), paths, f"{name}: `{k}` not `build`'s own")


class Forms(unittest.TestCase):
    """The README's count reads the set's `RELEASES` line to its element's
    close however rustfmt lays the list out, and no further."""

    LINE = """    set: "{set}",
    tag: "v9.9.9",
    sums: "00",
    kinds: &[1, 2],
    ops: &[1],
    graphs: &[9],
    schema_tags: &[1],
    value_tags: &[0],
    indexes: &[0],
    shapes: SHAPES,
    absent: &[
        (
            "claim: 3 bytes",
            "why",
        ),
    ],"""
    REST = """
const SHAPES: &[&str] = &[
    "front: records",
    "frame: put",
];

impl<'a> Cur<'a> {
    pub fn new(b: &'a [u8]) -> Cur<'a> {
        Cur { b, at: 0, absent: &[("x", "y")] }
    }
}
"""

    def test_one_line_and_several(self):
        one = "pub const RELEASES: &[Writes] = &[Writes {\n" + self.LINE.format(set="v9.9.9") + "\n}];\n" + self.REST
        indent = lambda s: "\n".join("    " + l for l in s.splitlines())
        several = ("pub const RELEASES: &[Writes] = &[\n    Writes {\n" + indent(self.LINE.format(set="v9.9.9"))
                   + "\n    },\n    Writes {\n" + indent(self.LINE.format(set="v9.9.9+2")) + "\n    },\n];\n"
                   + self.REST)
        self.assertEqual(cf.forms("v9.9.9", one), (2, 1, 7))
        self.assertEqual(cf.forms("v9.9.9", several), (2, 1, 7))
        self.assertEqual(cf.forms("v9.9.9+2", several), (2, 1, 7))

    def test_the_tree_s_line(self):
        held, absent, numbers = cf.forms("v0.2.0")
        self.assertGreater(held, 0)
        self.assertGreater(numbers, 0)


class Times(unittest.TestCase):
    """A set holds the times beside each file of a server fed for
    replicas from the release after v0.2.0 on, and none before it: each
    beside its database file (`times_kept`, which `write` asks before the
    set is summed)."""

    def stage(self, *names):
        d = tempfile.TemporaryDirectory()
        self.addCleanup(d.cleanup)
        stage = pathlib.Path(d.name)
        for n in names:
            (stage / n).write_bytes(b"x")
        return stage

    def test_a_release_keeping_times_holds_its_fed_servers(self):
        files = ["server.fennec", "replica.fennec", "promoted.fennec"]
        stage = self.stage(*files, "server.fennec.times", "replica.fennec.times")
        self.assertEqual(cf.times_kept(stage, "v1.0.0"), ["replica.fennec.times", "server.fennec.times"])
        for gone in ("server", "replica"):
            with self.subTest(gone):
                stage = self.stage(*files, f"{'replica' if gone == 'server' else 'server'}.fennec.times")
                why = refused(cf.times_kept, stage, "v1.0.0")
                self.assertIn(f"{gone}.fennec.times: not there", why or "")

    def test_a_release_before_them_holds_none(self):
        self.assertEqual(cf.times_kept(self.stage("server.fennec", "replica.fennec"), "v0.2.0"), [])
        why = refused(cf.times_kept, self.stage("server.fennec", "server.fennec.times"), "v0.2.0")
        self.assertIn("v0.2.0 keeps no times", why or "")

    def test_times_beside_no_database_file_are_refused(self):
        for names in (["server.fennec.times"], ["server.fennec", "server.times"]):
            with self.subTest(names):
                why = refused(cf.times_kept, self.stage(*names), "v1.0.0")
                self.assertIn("times beside no database file", why or "")


if __name__ == "__main__":
    unittest.main(verbosity=2)
