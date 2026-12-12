#!/usr/bin/env python3
"""tools/reproducible.py over trees made here: the same files packed from
two trees written in another order, an hour of mtimes apart, under other
modes and other owners, are the same bytes as a tarball, an xz tarball and
a zip, and each entry says what the rule says (sorted, owner 0, the
epoch's time, 0755 or 0644, gzip with no name or time); a link refused.
The rustflags a release build takes: the caller's first, the checkout and
CARGO_HOME mapped, the longest last, then its target's linker's flag (a
Mac's no debug map, Windows' /Brepro). `same`: a second build held to the
first file by file. `msvc`: the linker's version and each tool's build
read off a PE written here as link.exe writes one. Last, the callers: each
release build and archive goes through the helper, each release build is
--locked, symbols.sh prints a Windows build's MSVC, and each target a
release builds is built again on another runner of its label and held to
the first.

    python3 tools/test_reproducible.py
"""

import contextlib
import gzip
import hashlib
import importlib.util
import io
import os
import pathlib
import re
import struct
import subprocess
import tarfile
import tempfile
import unittest
import zipfile
from unittest import mock

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parent


def module(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    made = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(made)
    return made


rp = module("reproducible", HERE / "reproducible.py")
wc = module("workflow_check", HERE / "workflow_check.py")

EPOCH = 1765000000
FILES = {"fennec": (b"\x7fELF a binary", True), "README.md": (b"# read me\n", False),
         "collate/und.bin": (b"\0\1\2", False), "LICENSE": (b"MIT\n", False)}


class Case(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.addCleanup(self.dir.cleanup)

    def tree(self, name, order, when, umask_like, exe_mode):
        """FILES under <dir>/<name>/stage, written in `order`, every time
        `when`, plain files `umask_like`, executables `exe_mode`."""
        top = pathlib.Path(self.dir.name) / name / "stage"
        for rel in order:
            data, exe = FILES[rel]
            p = top / rel
            p.parent.mkdir(parents=True, exist_ok=True)
            p.write_bytes(data)
            p.chmod(exe_mode if exe else umask_like)
        for p in [top, *top.rglob("*")]:
            os.utime(p, (when, when))
        return str(top)

    def pack(self, kind, top, out, env=None):
        out = os.path.join(self.dir.name, out)
        when = rp.epoch({"SOURCE_DATE_EPOCH": str(EPOCH)} if env is None else env)
        if kind == "zip":
            rp.pack_zip(out, top, when)
        else:
            rp.pack_tar(out, top, when)
        return pathlib.Path(out).read_bytes()


def owned_by(uid):
    """os.lstat, its files said to be `uid`'s and group `uid`'s."""
    real = os.lstat

    def lstat(path, *a, **k):
        st = real(path, *a, **k)
        return os.stat_result((st.st_mode, st.st_ino, st.st_dev, st.st_nlink, uid, uid,
                               st.st_size, st.st_atime, st.st_mtime, st.st_ctime))
    return mock.patch("os.lstat", lstat)


class Archives(Case):
    def test_the_same_files_are_the_same_bytes(self):
        a = self.tree("a", ["fennec", "README.md", "collate/und.bin", "LICENSE"], 1700000000, 0o644, 0o755)
        b = self.tree("b", ["LICENSE", "collate/und.bin", "README.md", "fennec"], 1700003600, 0o664, 0o700)
        for kind, out in (("tar", "x.tar.gz"), ("tar", "x.tar.xz"), ("zip", "x.zip")):
            with self.subTest(out=out):
                with owned_by(1000):
                    first = self.pack(kind, a, "a-" + out)
                with owned_by(4242):
                    second = self.pack(kind, b, "b-" + out)
                self.assertEqual(first, second)
                # Another epoch is another archive: the time is the epoch's.
                self.assertNotEqual(first, self.pack(kind, a, "c-" + out, {"SOURCE_DATE_EPOCH": str(EPOCH + 2)}))

    def test_each_entry_says_the_rule(self):
        top = self.tree("a", list(FILES), 1700000000, 0o664, 0o700)
        with owned_by(4242):
            data = self.pack("tar", top, "x.tar.gz")
        # gzip: no name (FLG 0), no time (MTIME 0), level 9 (XFL 2).
        self.assertEqual(data[:10], b"\x1f\x8b\x08\x00\x00\x00\x00\x00\x02\xff")
        with tarfile.open(fileobj=io.BytesIO(gzip.decompress(data))) as tar:
            members = tar.getmembers()
        self.assertEqual([m.name for m in members],
                         ["stage", "stage/LICENSE", "stage/README.md", "stage/collate",
                          "stage/collate/und.bin", "stage/fennec"])
        for m in members:
            with self.subTest(name=m.name):
                self.assertEqual((m.uid, m.gid, m.uname, m.gname, m.mtime), (0, 0, "", "", EPOCH))
                want = 0o755 if m.isdir() or m.name.endswith("fennec") else 0o644
                self.assertEqual(m.mode, want)
        with zipfile.ZipFile(io.BytesIO(self.pack("zip", top, "x.zip"))) as z:
            infos = z.infolist()
        self.assertEqual([i.filename for i in infos],
                         ["stage/", "stage/LICENSE", "stage/README.md", "stage/collate/",
                          "stage/collate/und.bin", "stage/fennec"])
        for i in infos:
            with self.subTest(name=i.filename):
                self.assertEqual(i.date_time, (2025, 12, 6, 5, 46, 40))
                want = 0o40755 if i.is_dir() else 0o100755 if i.filename.endswith("fennec") else 0o100644
                self.assertEqual(i.external_attr >> 16, want)

    def test_the_time_is_the_commits_where_no_epoch_is_given(self):
        try:
            ct = subprocess.run(["git", "-C", str(ROOT), "log", "-1", "--format=%ct"], check=True,
                                capture_output=True, text=True).stdout.strip()
        except (OSError, subprocess.CalledProcessError):
            self.skipTest("no git checkout here")
        self.assertEqual(rp.epoch({}), int(ct))
        for bad in ("", "soon", "-1"):
            with self.subTest(bad=bad), self.assertRaises(rp.Refused):
                rp.epoch({"SOURCE_DATE_EPOCH": bad})

    def test_a_link_is_refused_and_nothing_is_left(self):
        top = self.tree("a", list(FILES), 1700000000, 0o644, 0o755)
        os.symlink("README.md", os.path.join(top, "link"))
        with self.assertRaises(rp.Refused) as e:
            self.pack("tar", top, "x.tar.gz")
        self.assertIn("no regular file", str(e.exception))
        self.assertEqual(sorted(os.listdir(self.dir.name)), ["a"])

    def test_main(self):
        top = self.tree("a", list(FILES), 1700000000, 0o644, 0o755)
        err = io.StringIO()
        with contextlib.redirect_stderr(err), mock.patch.dict(os.environ, {"SOURCE_DATE_EPOCH": str(EPOCH)}):
            self.assertEqual(rp.main(["tar", os.path.join(self.dir.name, "x.tar.gz"), top]), 0)
            self.assertEqual(rp.main(["tar", os.path.join(self.dir.name, "x.tgz"), top]), 1)
            self.assertEqual(rp.main(["zip", os.path.join(self.dir.name, "y.zip"), top + "-not"]), 1)
            self.assertEqual(rp.main(["tar"]), 2)
        self.assertIn("is no folder", err.getvalue())


class Rustflags(unittest.TestCase):
    def flags(self, env, extra=()):
        # Paths that resolve to themselves: macOS's /home is a link.
        with mock.patch("os.path.realpath", lambda p: p):
            return rp.rustflags(list(extra), env, "/work/fennecdb").split(rp.SEP)

    def test_the_callers_first_the_paths_mapped_the_extra_last(self):
        got = self.flags({"RUSTFLAGS": " -C  target-feature=+crt-static ", "CARGO_HOME": "/home/u/.cargo"},
                         ["-C", "strip=none"])
        self.assertEqual(got, ["-C", "target-feature=+crt-static",
                               "--remap-path-prefix=/work/fennecdb=/fennecdb",
                               "--remap-path-prefix=/home/u/.cargo=/cargo", "-C", "strip=none"])
        # cargo reads CARGO_ENCODED_RUSTFLAGS before RUSTFLAGS, a space and all.
        got = self.flags({"CARGO_ENCODED_RUSTFLAGS": "-L\x1f/a b", "RUSTFLAGS": "-C x", "CARGO_HOME": "/c"})
        self.assertEqual(got[:2], ["-L", "/a b"])
        self.assertNotIn("x", got)

    def test_the_longest_last_since_the_last_match_wins(self):
        got = self.flags({"CARGO_HOME": "/work/fennecdb/.cargo"})
        self.assertEqual(got, ["--remap-path-prefix=/work/fennecdb=/fennecdb",
                               "--remap-path-prefix=/work/fennecdb/.cargo=/cargo"])

    def test_a_path_through_a_link_is_mapped_as_given_and_as_it_resolves(self):
        with tempfile.TemporaryDirectory() as d:
            real = os.path.join(os.path.realpath(d), "cargo")
            os.mkdir(real)
            os.symlink(real, os.path.join(d, "link"))
            got = rp.rustflags([], {"CARGO_HOME": os.path.join(d, "link")}, d).split(rp.SEP)
        self.assertIn(f"--remap-path-prefix={os.path.join(os.path.abspath(d), 'link')}=/cargo", got)
        self.assertIn(f"--remap-path-prefix={real}=/cargo", got)

    def test_cargo_home_is_the_homes_where_not_set_and_said_once(self):
        with mock.patch.dict(os.environ, {"HOME": "/home/v", "USERPROFILE": "/home/v"}):
            got = self.flags({})
        self.assertIn("--remap-path-prefix=" + os.path.join("/home/v", ".cargo") + "=/cargo", got)
        again = self.flags({"CARGO_ENCODED_RUSTFLAGS": rp.rustflags([], {"CARGO_HOME": "/c"}, "/work/fennecdb"),
                            "CARGO_HOME": "/c"})
        self.assertEqual(len(again), len(set(again)))


class Linker(unittest.TestCase):
    def flags(self, target, env=None, extra=("-C", "strip=none")):
        with mock.patch("os.path.realpath", lambda p: p):
            return rp.rustflags(list(extra), {"CARGO_HOME": "/c"} if env is None else env,
                                "/work/fennecdb", target).split(rp.SEP)

    def test_each_targets_linker_flag_after_the_maps(self):
        maps = ["--remap-path-prefix=/c=/cargo", "--remap-path-prefix=/work/fennecdb=/fennecdb"]
        for target, want in (("aarch64-apple-darwin", ["-Clink-arg=-Wl,-S"]),
                             ("x86_64-apple-darwin", ["-Clink-arg=-Wl,-S"]),
                             ("x86_64-pc-windows-msvc", ["-Clink-arg=/Brepro"]),
                             ("aarch64-pc-windows-msvc", ["-Clink-arg=/Brepro"]),
                             ("x86_64-unknown-linux-musl", []), ("aarch64-unknown-linux-musl", []),
                             (None, [])):
            with self.subTest(target=target):
                self.assertEqual(self.flags(target), maps + want + ["-C", "strip=none"])

    def test_exported_and_asked_again_said_once(self):
        once = rp.SEP.join(self.flags("aarch64-apple-darwin", extra=()))
        again = self.flags("aarch64-apple-darwin", {"CARGO_ENCODED_RUSTFLAGS": once, "CARGO_HOME": "/c"}, ())
        self.assertEqual(rp.SEP.join(again), once)
        # The caller's own first, as windows-zip.sh's +crt-static is.
        got = self.flags("x86_64-pc-windows-msvc", {"RUSTFLAGS": "-C target-feature=+crt-static", "CARGO_HOME": "/c"}, ())
        self.assertEqual(got[:2], ["-C", "target-feature=+crt-static"])
        self.assertEqual(got[-1], "-Clink-arg=/Brepro")

    def test_main_reads_the_target(self):
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err), \
                mock.patch.dict(os.environ, {"CARGO_HOME": "/c", "HOME": "/h"}, clear=True):
            self.assertEqual(rp.main(["rustflags", "--target", "x86_64-apple-darwin", "-C", "strip=none"]), 0)
            self.assertEqual(rp.main(["rustflags", "--target"]), 1)
        self.assertEqual(out.getvalue().split(rp.SEP)[-3:], ["-Clink-arg=-Wl,-S", "-C", "strip=none"])
        self.assertIn("--target names no target", err.getvalue())


class Same(Case):
    def builds(self, again=None):
        """Two flat folders, new each call, of FILES' bytes, each under its
        path with `-` for `/`; `again` changing the second's (None: left
        out)."""
        top = pathlib.Path(tempfile.mkdtemp(dir=self.dir.name))
        first, second, again = top / "first", top / "again", again or {}
        for folder, changes in ((first, {}), (second, again)):
            folder.mkdir()
            for rel, (data, _) in FILES.items():
                name = rel.replace("/", "-")
                data = changes.get(name, data)
                if data is not None:
                    (folder / name).write_bytes(data)
        return str(first), str(second)

    def said(self, first, again):
        lines = []
        return rp.same(first, again, lines.append), lines

    def test_the_same_files_pass_a_line_each(self):
        ok, lines = self.said(*self.builds())
        self.assertTrue(ok)
        self.assertEqual([ln.split()[:2] for ln in lines],
                         [["same", n] for n in sorted(r.replace("/", "-") for r in FILES)])
        self.assertIn(hashlib.sha256(FILES["LICENSE"][0]).hexdigest(), lines[0])

    def test_a_byte_apart_or_a_file_the_first_lacks_fails(self):
        ok, lines = self.said(*self.builds({"fennec": b"\x7fELF a binarz"}))
        self.assertFalse(ok)
        self.assertEqual([ln for ln in lines if not ln.startswith("same")][0].split(":")[0], "DIFFERS fennec")
        first, again = self.builds({"fennec": None})
        os.rename(os.path.join(first, "fennec"), os.path.join(again, "fennec"))
        os.remove(os.path.join(again, "LICENSE"))
        ok, lines = self.said(first, again)
        # The first's LICENSE, not built again, is no matter; the second's
        # fennec, which the first lacks, fails.
        self.assertFalse(ok)
        self.assertEqual([ln.split(":")[0] for ln in lines if not ln.startswith("same")], ["MISSING fennec"])

    def test_nothing_built_again_or_a_folder_is_refused(self):
        first, again = self.builds({n.replace("/", "-"): None for n in FILES})
        with self.assertRaises(rp.Refused) as e:
            self.said(first, again)
        self.assertIn("holds no file", str(e.exception))
        # A folder among the files: the artifacts are flat, and what is in
        # it would be held to nothing.
        first, again = self.builds()
        os.mkdir(os.path.join(again, "dist"))
        with self.assertRaises(rp.Refused) as e:
            self.said(first, again)
        self.assertIn("is no regular file", str(e.exception))
        with self.assertRaises(rp.Refused):
            self.said(first + "-not", again)

    def test_main(self):
        first, again = self.builds({"README.md": None})
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            self.assertEqual(rp.main(["same", first, again]), 0)
            with open(os.path.join(again, "LICENSE"), "ab") as f:
                f.write(b"\n")
            self.assertEqual(rp.main(["same", first, again]), 1)
        self.assertIn("DIFFERS LICENSE", out.getvalue())


class Cflags(unittest.TestCase):
    def test_the_same_maps_for_the_c_compiler(self):
        with mock.patch("os.path.realpath", lambda p: p):
            got = rp.cflags({"CARGO_HOME": "/work/fennecdb/.cargo"}, "/work/fennecdb")
            self.assertEqual(got, "-ffile-prefix-map=/work/fennecdb=/fennecdb "
                                  "-ffile-prefix-map=/work/fennecdb/.cargo=/cargo")
            with self.assertRaises(rp.Refused):
                rp.cflags({"CARGO_HOME": "/home/a b/.cargo"}, "/work/fennecdb")


def windows_exe(linker=(14, 52), tools=((261, 33145, 141), (258, 37029, 1), (1, 0, 162), (260, 36815, 17), (0, 0, 17)),
                key=b"\x9d\x41\x2c\xe7"):
    """A PE32+ as link.exe writes one, as far as `msvc` reads it: the
    MS-DOS header and stub, the Rich header -- `DanS`, three dwords of
    padding, a (product << 16 | build, count) pair a tool, all XORed with
    `key` -- `Rich` and the key, then the PE header and an optional
    header holding the linker's version. `tools` None writes no Rich
    header, as lld-link does not."""
    out = bytearray(b"MZ" + bytes(0x7E))
    if tools is not None:
        plain = b"DanS" + bytes(12) + b"".join(struct.pack("<II", p << 16 | b, n) for p, b, n in tools)
        out += bytes(x ^ key[i % 4] for i, x in enumerate(plain)) + b"Rich" + key
    out += bytes(-len(out) % 8)
    struct.pack_into("<I", out, 0x3C, len(out))
    opt = bytearray(240)
    struct.pack_into("<HBB", opt, 0, 0x20B, *linker)
    return bytes(out) + b"PE\0\0" + struct.pack("<HHIIIHH", 0x8664, 0, 0, 0, 0, 240, 0x22) + bytes(opt)


class Msvc(Case):
    """The MSVC that linked a Windows executable, read off its bytes,
    which tools/symbols.sh prints for each Windows build."""

    def exe(self, data):
        path = os.path.join(self.dir.name, f"x{len(os.listdir(self.dir.name))}.exe")
        with open(path, "wb") as f:
            f.write(data)
        return path

    def test_the_linkers_version_and_each_tools_build(self):
        self.assertEqual(rp.msvc(self.exe(windows_exe())), ("14.52", [33145, 36815, 37029]))
        # Another key, another toolset: the builds are read through the key.
        self.assertEqual(rp.msvc(self.exe(windows_exe((14, 44), ((258, 35207, 1),), key=b"\x01\x02\x03\x04"))),
                         ("14.44", [35207]))
        self.assertEqual(rp.msvc(self.exe(windows_exe(tools=None))), ("14.52", None))

    def test_no_pe_or_a_header_past_the_file_is_refused(self):
        exe = windows_exe()
        rich = exe.index(b"Rich")
        for data, why in ((b"\x7fELF", "no MZ header"), (exe[:0x3E], "the PE header's offset"),
                          (exe.replace(b"PE\0\0", b"PX\0\0"), "no PE signature"),
                          (exe[:rich + 4] + b"\0\0\0\0" + exe[rich + 8:], "no DanS before it")):
            with self.subTest(why=why):
                with self.assertRaises(rp.Refused) as e:
                    rp.msvc(self.exe(data))
                self.assertIn(why, str(e.exception))

    def test_main(self):
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            self.assertEqual(rp.main(["msvc", self.exe(windows_exe()), self.exe(windows_exe(tools=None))]), 0)
        self.assertEqual(out.getvalue(), "msvc x0.exe: link.exe 14.52, its Rich header's tools of builds 33145 36815 37029\n"
                                         "msvc x1.exe: link.exe 14.52, no Rich header\n")
        with contextlib.redirect_stderr(io.StringIO()):
            self.assertEqual(rp.main(["msvc", self.exe(b"MZ")]), 1)
            self.assertEqual(rp.main(["msvc"]), 2)


class Callers(unittest.TestCase):
    """Each release build and archive goes through the helper, the flags and
    the packing never copied, and each release build is --locked."""

    def read(self, rel):
        return (ROOT / rel).read_text(encoding="utf-8")

    def runs(self, workflow, job):
        jobs = wc.read(self.read(".github/workflows/" + workflow))["jobs"]
        return "\n".join(str(s["run"]) for s in wc.steps(jobs[job]) if "run" in s)

    def test_each_place_calls_it(self):
        for text, what in ((self.runs("release.yml", "binaries"), 'tools/reproducible.py tar "dist/${stage}.tar.gz"'),
                           (self.runs("release.yml", "wasm"), "tools/reproducible.py tar"),
                           (self.runs("release.yml", "wasm"), 'make wasm CARGO="cargo --locked"'),
                           (self.read("tools/symbols.sh"), 'tools/reproducible.py rustflags --target "$target"'),
                           (self.read("tools/symbols.sh"), "tools/reproducible.py tar"),
                           (self.read("tools/symbols.sh"), "tools/reproducible.py cflags"),
                           (self.read("tools/symbols.sh"), 'tools/reproducible.py msvc "$stage/fennec.exe" "$stage/fennec-server.exe"'),
                           (self.runs("ci.yml", "build"), "tools/reproducible.py cflags"),
                           (self.read("tools/linux-ffi.sh"), "tools/reproducible.py rustflags"),
                           (self.read("tools/linux-ffi.sh"), "tools/reproducible.py tar"),
                           (self.read("tools/windows-zip.sh"), "tools/reproducible.py zip"),
                           (self.runs("ci.yml", "build"), "tools/reproducible.py rustflags"),
                           (self.runs("ci.yml", "build"), "tools/strip_check.py --same --build-id")):
            with self.subTest(what=what):
                self.assertIn(what, text)
        # No archive a release attaches is packed by hand: tar -c and bsdtar
        # are the old tags' fallback alone.
        for rel in ("tools/symbols.sh", "tools/linux-ffi.sh", "tools/windows-zip.sh"):
            code = "\n".join(ln for ln in self.read(rel).splitlines() if not ln.lstrip().startswith("#"))
            with self.subTest(rel=rel):
                self.assertNotRegex(code, r"\btar (--[a-z-]+=?\S* )*-[a-z]*c|tar\.exe|tarfile")

    def test_each_target_a_release_builds_is_built_again_and_held(self):
        # The targets release.yml builds, its tarballs' and its zips', are
        # reproducible.yml's, each built there by the same scripts and
        # packed by the same line.
        # Each on the runner it is built on there: the runner's toolchain
        # (Xcode, MSVC, musl-gcc) is in the bytes.
        release = wc.read(self.read(".github/workflows/release.yml"))["jobs"]
        built = {t: str(e["os"]) for e in release["binaries"]["strategy"]["matrix"]["include"] for t in str(e["targets"]).split()}
        built |= {str(e["target"]): str(e["os"]) for e in release["windows"]["strategy"]["matrix"]["include"]}
        again = wc.read(self.read(".github/workflows/reproducible.yml"))
        matrix = again["jobs"]["build"]["strategy"]["matrix"]
        self.assertEqual({t: str(e["os"]) for e in matrix["include"] for t in str(e["targets"]).split()}, built)
        self.assertEqual(sorted(str(e["name"]) for e in matrix["include"]), sorted(map(str, matrix["name"])))
        runs = self.runs("reproducible.yml", "build")
        for what in ('sh tools/symbols.sh "$version" "$t" "$stage" "$out"',
                     'python3 tools/reproducible.py tar "$out/$stage.tar.gz" "$stage"',
                     'tools/windows-zip.sh "$version" "$t" dist'):
            with self.subTest(what=what):
                self.assertIn(what, runs)
        self.assertIn("python3 tools/reproducible.py same first again", self.runs("reproducible.yml", "compare"))
        # A change to what builds or packs a release runs it.
        paths = again["on"]["pull_request"]["paths"]
        for rel in ("tools/reproducible.py", "tools/symbols.sh", "tools/windows-zip.sh", ".github/workflows/release.yml",
                    ".github/workflows/reproducible.yml", "rust-toolchain.toml", "Cargo.lock"):
            with self.subTest(path=rel):
                self.assertIn(rel, paths)
        # The release calls it with its tag, and holds what it built to its
        # own before the draft.
        self.assertEqual(str(release["again"]["uses"]), "./.github/workflows/reproducible.yml")
        self.assertIn("python3 tools/reproducible.py same dist again", self.runs("release.yml", "reproduced"))
        self.assertEqual(set(map(str, release["reproduced"]["needs"])), {"binaries", "windows", "again"})
        self.assertIn("reproduced", map(str, release["publish"]["needs"]))

    # A cargo command however the script names cargo, and a make target
    # that runs one, each read with its continuation lines joined and the
    # comments left out.
    CARGO_RUN = re.compile(r'(?:^|[\s(;&|])(?:"\$CARGO"|\$CARGO|cargo)\s+(?:--?\S+\s+)*(?:build|rustc|test|clean)\b')
    MAKE_RUN = re.compile(r"(?:^|[\s(;&|])make (?:wasm|small)\b")

    def test_every_release_build_is_locked(self):
        # Every build of what a release attaches or a package ships: the
        # binaries and their symbols (symbols.sh, Windows' through
        # windows-zip.sh), the C library, the AAR (release.yml's android
        # job, packages.yml's Maven), the XCFrameworks (swift-binary.yml),
        # the module (release.yml's wasm, packages.yml's npm) -- and CI's
        # build job, which builds the release's two again.
        texts = {rel: self.read(rel) for rel in ("tools/symbols.sh", "tools/linux-ffi.sh",
                                                 "integrations/kotlin/build-aar.sh",
                                                 "integrations/swift/build-xcframework.sh")}
        texts["ci.yml build"] = self.runs("ci.yml", "build")
        texts["release.yml wasm"] = self.runs("release.yml", "wasm")
        texts["packages.yml build"] = self.runs("packages.yml", "build")
        for name, text in texts.items():
            lines = [ln for ln in text.replace("\\\n", " ").splitlines()
                     if not ln.lstrip().startswith("#")
                     and (self.CARGO_RUN.search(ln) or self.MAKE_RUN.search(ln))]
            with self.subTest(name=name):
                self.assertTrue(lines)
                for ln in lines:
                    if self.MAKE_RUN.search(ln):
                        self.assertIn('CARGO="cargo --locked"', ln)
                    else:
                        self.assertIn("--locked", ln)
        # The image's build, through tools/image-cargo.sh, which passes
        # the Dockerfile's arguments to cargo.
        image = self.read("Dockerfile").replace("\\\n", " ")
        runs = [ln for ln in image.splitlines() if "tools/image-cargo.sh /built " in ln]
        self.assertEqual(len(runs), 1)
        self.assertIn("/built --locked ", runs[0])


if __name__ == "__main__":
    unittest.main()
