#!/usr/bin/env python3
"""tools/size_check.py: a file a byte past its ceiling refused by its name,
its bytes and the ceiling, and one at it passed; a file matching no pattern
printed as unheld and passed; a pattern matching no file refused, but where
the run says it has only some, and said there beside an unheld file that
may be its asset renamed, a line a group; a file two patterns match held to
both; an empty directory refused either way; a ceiling moving with the
figure its entry names; the two runs release.yml's `sizes` makes, as it
spells them, over a release's files: the tag's own, whole and by
`release`'s patterns alone, and a branch's dispatch, of a tag's fewer; the
six lines ci.yml's packing jobs run, as it spells them, each a step of the
job that packs its files which nothing skips or passes over, over the
twelve archives they pack, by the names a release gives them; then the
repository's own file: its patterns held to the assets
`tools/release-verify.sh --assets` lists and to the ten packages' files as
the workflows name them, one each, and every entry's measurement under its
own ceiling.

    python3 tools/test_size_check.py
"""

import contextlib
import importlib.util
import io
import json
import os
import shlex
import shutil
import subprocess
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))


def module(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    made = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(made)
    return made


check = module("size_check", os.path.join(HERE, "size_check.py"))
wc = module("workflow_check", os.path.join(HERE, "workflow_check.py"))

# No figure of the tree's: a test's ceilings are its own.
FIGS = {"binaries": lambda: 1_100_000}
GROUPS = {
    "release": {
        "fennec-v*-x86_64-unknown-linux-musl.tar.gz": {"of": "the binaries", "measured": 1_000_000},
        "fennec-web-v*.tar.gz": {"of": "the module", "measured": 500_000},
    },
}
TARBALL, WEB = "fennec-v1.2.3-x86_64-unknown-linux-musl.tar.gz", "fennec-web-v1.2.3.tar.gz"

# What ci.yml's six packing jobs leave where their step looks, in the
# workflow's order: the job, the paths its step is given, and the files
# there for each leg of the job's matrix, as a folder lists them. The names
# are the ones tools/windows-zip.sh, tools/linux-ffi.sh,
# integrations/kotlin/build-aar.sh and
# integrations/swift/build-xcframework.sh gave in main's CI at 74d01f66 (run
# 47655044432: `dist/fennec-v0.2.0-x86_64-pc-windows-msvc.zip` and on), and
# the ones tools/symbols.sh has given the symbols since -- beside the zip in
# the Windows job, alone in the build job's folder, both Macs' in `symbols
# (macOS)`'s (run 47702747611 at b997d143:
# `fennec-v0.2.0-x86_64-pc-windows-msvc-symbols.tar.xz` and on) -- a
# release's version in the workspace's place.
SWIFT = "integrations/swift/build/"
CI_PACKS = [
    ("windows-release", ["dist"], [["dist/fennec-v1.2.3-x86_64-pc-windows-msvc-symbols.tar.xz",
                                    "dist/fennec-v1.2.3-x86_64-pc-windows-msvc.zip"],
                                   ["dist/fennec-v1.2.3-aarch64-pc-windows-msvc-symbols.tar.xz",
                                    "dist/fennec-v1.2.3-aarch64-pc-windows-msvc.zip"]]),
    ("linux-ffi", ["dist"], [["dist/fennec-ffi-v1.2.3-x86_64-unknown-linux-gnu.tar.gz"],
                             ["dist/fennec-ffi-v1.2.3-aarch64-unknown-linux-gnu.tar.gz"]]),
    ("build", ["$RUNNER_TEMP/dist"], [["$RUNNER_TEMP/dist/fennec-v1.2.3-x86_64-unknown-linux-musl-symbols.tar.xz"]]),
    ("symbols-macos", ["dist"], [["dist/fennec-v1.2.3-aarch64-apple-darwin-symbols.tar.xz",
                                 "dist/fennec-v1.2.3-x86_64-apple-darwin-symbols.tar.xz"]]),
    ("mobile-android", ["dist-mobile"], [["dist-mobile/fennecdb-android-1.2.3.aar"]]),
    ("mobile-apple", [SWIFT + "FennecFFI.xcframework.zip", SWIFT + "FennecFFIDynamic.xcframework.zip"],
     [[SWIFT + "FennecFFI.xcframework.zip", SWIFT + "FennecFFI.xcframework.zip.checksum",
       SWIFT + "FennecFFIDynamic.xcframework.zip"]]),
]


def listed(tag):
    """`{asset: kind}` of a release, as tools/release-verify.sh lists it."""
    sh = shutil.which("dash") or shutil.which("sh")
    got = subprocess.run([sh, os.path.join(HERE, "release-verify.sh"), "--assets", tag],
                         capture_output=True, text=True, timeout=60)
    if got.returncode:
        raise AssertionError(got.stderr)
    return {name: kind for kind, name in (line.split(" ", 1) for line in got.stdout.splitlines())}


def asked(workflow):
    """The check's arguments wherever a workflow runs it, a list a line."""
    with open(os.path.join(HERE, "..", ".github", "workflows", workflow), encoding="utf-8") as f:
        return [shlex.split(line.split("size_check.py ", 1)[1]) for line in f
                if "size_check.py --" in line and not line.lstrip().startswith("#")]


def stepped(workflow):
    """`[(job, its mapping, step)]`: the steps of a workflow that run the
    check, each by the job it is in, in the workflow's order."""
    with open(os.path.join(HERE, "..", ".github", "workflows", workflow), encoding="utf-8") as f:
        jobs = wc.read(f.read())["jobs"]
    return [(name, job, step) for name, job in jobs.items() for step in wc.steps(job)
            if "size_check.py --" in str(step.get("run", ""))]


class Ceiling(unittest.TestCase):
    def test_the_room_is_a_tenth_and_never_under_16_kib(self):
        self.assertEqual(check.ceiling_for(1_000_000), 1_100_000)
        self.assertEqual(check.ceiling_for(6_448_843), 7_094_000)
        # Under 163 840 bytes the 16 KiB are the wider: a package of sources.
        self.assertEqual(check.ceiling_for(3_457), 20_000)
        self.assertEqual(check.ceiling_for(163_840), 181_000)
        self.assertEqual(check.ceiling_for(100_000), 117_000)
        # Rounded up to a thousand bytes, never down.
        self.assertEqual(check.ceiling_for(1_000_001), 1_101_000)

    def test_a_ceiling_moves_with_the_figure_its_entry_names(self):
        entry = {"measured": 1_000_000, "with": "binaries", "at": 1_000_000}
        most, how = check.ceiling(entry, FIGS)
        # The binaries a tenth up since, and a tenth of room over that.
        self.assertEqual(most, 1_210_000)
        self.assertIn("`binaries` at +10.00% since", how)
        self.assertEqual(check.ceiling(entry, {"binaries": lambda: 900_000})[0], 990_000)
        # An entry naming none stands where it was measured.
        self.assertEqual(check.ceiling({"measured": 1_000_000}, FIGS)[0], 1_100_000)

    def test_a_figure_is_read_only_where_an_entry_names_it(self):
        def missing():
            raise AssertionError("read")
        self.assertEqual(check.ceiling({"measured": 1_000_000}, {"library": missing})[0], 1_100_000)

    def test_an_entry_held_to_another_checks_figure(self):
        entry = {"measured": 13_809_812, "ceiling": 14_000_000, "held": "the plugin's own check"}
        self.assertEqual(check.ceiling(entry, FIGS), (14_000_000, "the plugin's own check"))


class Run(unittest.TestCase):
    def test_a_file_a_byte_past_its_ceiling_fails_naming_it(self):
        rows, unheld, _, problems = check.run(GROUPS, [(TARBALL, 1_100_001), (WEB, 500_000)], FIGS)
        self.assertEqual(len(rows), 2)
        self.assertEqual(unheld, [])
        self.assertEqual(len(problems), 1)
        self.assertTrue(problems[0].startswith(
            f"{TARBALL}: 1100001 bytes, 1 past its ceiling of 1100000 "
            "(`fennec-v*-x86_64-unknown-linux-musl.tar.gz`, +0.00%)"), problems)
        self.assertIn('"measured": 1100001 under "assets" -> "release" -> '
                      '"fennec-v*-x86_64-unknown-linux-musl.tar.gz" in tools/size-budgets.json', problems[0])
        self.assertIn("what they buy", problems[0])

    def test_a_file_at_its_ceiling_or_under_passes(self):
        for size in (1_100_000, 1_000_000, 1):
            _, _, _, problems = check.run(GROUPS, [(TARBALL, size), (WEB, 550_000)], FIGS)
            self.assertEqual(problems, [], size)

    def test_what_to_write_for_an_entry_that_moves_names_its_figure_today(self):
        groups = {"release": {"fennec-v*.zip": {"measured": 1_000_000, "with": "binaries", "at": 1_000_000}}}
        _, _, _, problems = check.run(groups, [("fennec-v1.zip", 2_000_000)], FIGS)
        self.assertIn("790000 past its ceiling of 1210000", problems[0])
        self.assertIn('"measured": 2000000, "at": 1100000 under', problems[0])

    def test_a_file_matching_no_pattern_is_unheld_and_passes(self):
        files = [(TARBALL, 1_000_000), (WEB, 500_000), ("fennec-v1.2.3-riscv64.tar.gz", 99_000_000)]
        rows, unheld, _, problems = check.run(GROUPS, files, FIGS)
        self.assertEqual(problems, [])
        self.assertEqual(unheld, [("fennec-v1.2.3-riscv64.tar.gz", 99_000_000)])
        self.assertEqual([r[0] for r in rows], [TARBALL, WEB])
        self.assertIn("Unheld, matching no pattern", check.table(rows, unheld, []))
        self.assertIn("- `fennec-v1.2.3-riscv64.tar.gz`, 99000000 bytes", check.table(rows, unheld, []))

    def test_a_pattern_matching_no_file_fails(self):
        # The web bundle renamed: its new name is unheld, and its pattern
        # says that its ceiling holds nothing.
        files = [(TARBALL, 1_000_000), ("fennec-browser-v1.2.3.tar.gz", 500_000)]
        _, unheld, _, problems = check.run(GROUPS, files, FIGS)
        self.assertEqual(unheld, [("fennec-browser-v1.2.3.tar.gz", 500_000)])
        self.assertEqual(problems, ["`fennec-web-v*.tar.gz` (release): no file matches it: one is missing from "
                                    "what is about to be published, or was renamed and is unheld"])

    def test_some_takes_a_group_in_part_and_refuses_a_run_holding_nothing(self):
        _, _, _, problems = check.run(GROUPS, [(WEB, 500_000)], FIGS, some=True)
        self.assertEqual(problems, [])
        _, _, _, problems = check.run(GROUPS, [(WEB, 550_001)], FIGS, some=True)
        self.assertEqual(len(problems), 1)
        self.assertIn("1 past its ceiling of 550000", problems[0])
        # The one file a job made, renamed: nothing was held.
        _, unheld, _, problems = check.run(GROUPS, [("fennec-browser-v1.2.3.tar.gz", 1)], FIGS, some=True)
        self.assertEqual(len(unheld), 1)
        self.assertEqual(problems, ["no file given is held by a pattern of release: the file this run made was "
                                    "renamed, or was not made"])

    def test_with_some_an_unheld_file_has_the_patterns_holding_none_said_a_line_a_group(self):
        # The web bundle renamed on a branch, in its dispatch for a tag: the
        # run passes, and the ceiling that lost its file is named.
        files = [(TARBALL, 1_000_000), ("fennec-browser-v1.2.3.tar.gz", 500_000)]
        rows, unheld, sums, problems = check.run(GROUPS, files, FIGS, some=True)
        self.assertEqual(problems, [])
        said = check.lost(GROUPS, rows, unheld)
        self.assertEqual(said, ["`release`: 2 files given, none held by `fennec-web-v*.tar.gz`"])
        self.assertIn("- `fennec-browser-v1.2.3.tar.gz`, 500000 bytes\n\n"
                      "An unheld file that is an asset renamed has lost its ceiling, one of these:\n\n"
                      "- `release`: 2 files given, none held by `fennec-web-v*.tar.gz`\n",
                      check.table(rows, unheld, sums, said))
        # A line a group whatever the group lacks, and none for a group
        # whose every pattern holds a file; a file two patterns hold is one.
        groups = {"release": GROUPS["release"],
                  "desktop": {"*.dmg": {"measured": 1}, "fennec-studio.*": {"measured": 1}, "*-x64.zip": {"measured": 1},
                              "*-arm64.zip": {"measured": 1}},
                  "nuget": {"*.nupkg": {"measured": 1}}}
        files = [(TARBALL, 1), (WEB, 1), ("FennecDb.1.nupkg", 1), ("fennec-studio.dmg", 1), ("studio.msi", 1)]
        rows, unheld, _, problems = check.run(groups, files, FIGS, some=True)
        self.assertEqual((len(rows), unheld, problems), (5, [("studio.msi", 1)], []))
        self.assertEqual(check.lost(groups, rows, unheld),
                         ["`desktop`: 5 files given, none held by `*-x64.zip`, `*-arm64.zip`"])
        # The one file a job made, renamed: the run fails, and what it was
        # to be held by is said.
        rows, unheld, _, problems = check.run(GROUPS, [("fennec-browser-v1.2.3.tar.gz", 1)], FIGS, some=True)
        self.assertEqual(len(problems), 1)
        self.assertEqual(check.lost(GROUPS, rows, unheld),
                         ["`release`: 1 file given, none held by `fennec-v*-x86_64-unknown-linux-musl.tar.gz`, "
                          "`fennec-web-v*.tar.gz`"])

    def test_with_some_a_run_whose_files_are_all_held_says_nothing_of_the_patterns_without_one(self):
        # A desktop job's one download of five. A checksum beside it is no
        # unheld file.
        rows, unheld, sums, problems = check.run(GROUPS, [(WEB, 500_000), ("SHA256SUMS", 65)], FIGS, some=True)
        self.assertEqual((unheld, problems), ([], []))
        self.assertEqual(check.lost(GROUPS, rows, unheld), [])
        text = check.table(rows, unheld, sums, check.lost(GROUPS, rows, unheld))
        self.assertEqual(text, check.table(rows, unheld, sums))
        self.assertNotIn("none held by", text)
        self.assertNotIn("fennec-v*-x86_64-unknown-linux-musl.tar.gz", text)

    def test_a_file_two_patterns_match_is_held_to_both(self):
        groups = {"release": {"fennec-*.tar.gz": {"measured": 2_000_000},
                              "fennec-web-v*.tar.gz": {"measured": 500_000}}}
        rows, _, _, problems = check.run(groups, [(WEB, 500_000)], FIGS)
        self.assertEqual([(r[4], r[2]) for r in rows], [("fennec-*.tar.gz", 2_200_000), ("fennec-web-v*.tar.gz", 550_000)])
        self.assertEqual(problems, [])
        # Past the lower one alone: the wider pattern, read first, does not let it by.
        _, _, _, problems = check.run(groups, [(WEB, 600_000)], FIGS)
        self.assertEqual(len(problems), 1)
        self.assertIn("50000 past its ceiling of 550000 (`fennec-web-v*.tar.gz`", problems[0])
        # Across two groups named together, too.
        both = {"release": {"fennec-*.tar.gz": {"measured": 2_000_000}}, "pypi": {"*-web-*.tar.gz": {"measured": 1}}}
        _, _, _, problems = check.run(both, [(WEB, 600_000)], FIGS)
        self.assertEqual(len(problems), 1)
        self.assertIn("(`*-web-*.tar.gz`", problems[0])

    def test_a_checksum_carries_no_ceiling_and_is_not_unheld(self):
        files = [(TARBALL, 1), (WEB, 1), ("SHA256SUMS", 1928), ("FennecFFI.xcframework.zip.checksum", 65)]
        rows, unheld, sums, problems = check.run(GROUPS, files, FIGS)
        self.assertEqual((unheld, problems), ([], []))
        self.assertEqual(sums, [("SHA256SUMS", 1928), ("FennecFFI.xcframework.zip.checksum", 65)])
        self.assertIn("Checksums, which carry no ceiling: `SHA256SUMS` (1928 bytes)", check.table(rows, unheld, sums))

    def test_a_name_is_matched_whole_and_by_its_case(self):
        files = [(TARBALL, 1), (WEB, 1), (WEB + ".sig", 1), (WEB.upper(), 1)]
        _, unheld, _, problems = check.run(GROUPS, files, FIGS)
        self.assertEqual([n for n, _ in unheld], [WEB + ".sig", WEB.upper()])
        self.assertEqual(problems, [])

    def test_the_table_names_each_file_its_ceiling_and_its_pattern(self):
        rows, unheld, sums, _ = check.run(GROUPS, [(TARBALL, 1_000_000), (WEB, 500_000)], FIGS)
        self.assertIn(f"| `{WEB}` | 500000 | 550000 | 50000 | `fennec-web-v*.tar.gz` (release): 500000 and room |",
                      check.table(rows, unheld, sums))


class Files(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.addCleanup(self.dir.cleanup)

    def file(self, name, size, under=""):
        os.makedirs(os.path.join(self.dir.name, under), exist_ok=True)
        path = os.path.join(self.dir.name, under, name)
        with open(path, "wb") as f:
            f.write(b"\0" * size)
        return path

    def test_a_directory_gives_its_files_and_none_below(self):
        self.file("b.zip", 2)
        self.file("a.tar.gz", 3)
        self.file("deep.zip", 9, under="unpacked")
        self.assertEqual(check.gather([self.dir.name]), ([("a.tar.gz", 3), ("b.zip", 2)], []))

    def test_a_file_is_taken_by_its_name(self):
        path = self.file("fennecdb-1.2.3.jar", 7, under="com/fennecdb/fennecdb/1.2.3")
        self.assertEqual(check.gather([path]), ([("fennecdb-1.2.3.jar", 7)], []))

    def test_an_empty_directory_and_a_missing_path_are_refused(self):
        files, problems = check.gather([self.dir.name, os.path.join(self.dir.name, "none")])
        self.assertEqual(files, [])
        self.assertEqual(problems, [f"{self.dir.name}: a directory with no file in it",
                                    f"{os.path.join(self.dir.name, 'none')}: no such file or directory"])

    def run_main(self, *args, **env):
        """`(exit, stdout, stderr)` of the check over the repository's file."""
        out, err = io.StringIO(), io.StringIO()
        old = {k: os.environ.get(k) for k in ("GITHUB_ACTIONS", *env)}
        os.environ.pop("GITHUB_ACTIONS", None)
        os.environ.update(env)
        try:
            with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
                try:
                    code = check.main(list(args))
                except SystemExit as e:
                    code = e.code
        finally:
            for k, v in old.items():
                if v is None:
                    os.environ.pop(k, None)
                else:
                    os.environ[k] = v
        return code, out.getvalue(), err.getvalue()

    def test_an_empty_directory_fails_the_run_either_way(self):
        code, _, err = self.run_main("--release", self.dir.name)
        self.assertEqual(code, 1)
        self.assertIn("a directory with no file in it", err)
        self.assertIn("`fennec-web-v*.tar.gz` (release): no file matches it", err)
        code, _, err = self.run_main("--of", "desktop", "--some", self.dir.name)
        self.assertEqual(code, 1)
        self.assertIn("a directory with no file in it", err)
        self.assertIn("no file given is held by a pattern of desktop", err)

    def test_the_run_over_one_download_passes_and_past_its_ceiling_fails(self):
        with open(check.FILE, encoding="utf-8") as f:
            entry = json.load(f)["assets"]["desktop"]["fennec-studio-*macos-arm64.dmg"]
        most = check.ceiling(entry, {})[0]
        path = self.file("fennec-studio-macos-arm64.dmg", 4096)
        summary = os.path.join(self.dir.name, "summary.md")
        code, out, err = self.run_main("--of", "desktop", "--some", "--summary", summary, path)
        self.assertEqual((code, err), (0, ""))
        self.assertIn(f"| `fennec-studio-macos-arm64.dmg` | 4096 | {most} | {most - 4096} |", out)
        with open(summary, encoding="utf-8") as f:
            self.assertIn("What is about to be published (desktop), against its ceilings\n\n| file |", f.read())
        # Sparse, so that a file past a ceiling of megabytes costs a test nothing.
        with open(path, "wb") as f:
            f.truncate(most + 1)
        code, _, err = self.run_main("--of", "desktop", "--some", path, GITHUB_ACTIONS="true")
        self.assertEqual(code, 1)
        self.assertTrue(err.startswith(f"::error::fennec-studio-macos-arm64.dmg: {most + 1} bytes, 1 past its "
                                       f"ceiling of {most} (`fennec-studio-*macos-arm64.dmg`"), err)

    def release(self, tag, but=""):
        """A directory as release.yml's `sizes` downloads it: the files its
        builds hand `publish`, a byte each -- the list's but for the app's,
        which desktop.yml attaches to a published release, and SHA256SUMS,
        which `publish` writes -- less those `but` matches."""
        for name, kind in listed(tag).items():
            if kind in ("release", "swift") and not check.fnmatch.fnmatchcase(name, but):
                self.file(name, 1, under=tag)
        return os.path.join(self.dir.name, tag)

    def sizes(self, own, dist):
        """`(exit, stdout, stderr)` of the check as release.yml's `sizes`
        spells it, in the tag's `own` run or a branch's dispatch for the
        tag, over `dist`: the two lines read from the workflow, so that the
        job runs nothing these tests have not."""
        whole = ["--release", "dist", "--summary", "$GITHUB_STEP_SUMMARY"]
        part = ["--release", "dist", "--some", "--summary", "$GITHUB_STEP_SUMMARY"]
        self.assertEqual(asked("release.yml"), [whole, part])
        put = {"dist": dist, "$GITHUB_STEP_SUMMARY": os.path.join(self.dir.name, "summary.md")}
        return self.run_main(*(put.get(arg, arg) for arg in (whole if own else part)))

    def test_the_tags_own_run_holds_a_whole_release_to_its_own_group_alone(self):
        # A pattern of the app's or a registry's finds no file among these
        # and would stop every release: `--release` names `release` alone.
        groups, figs = check.load()
        for tag in ("v1.2.3", "v1.0.0-rc.2"):
            dist = self.release(tag)
            self.assertEqual(len(os.listdir(dist)), 23, tag)
            code, out, err = self.sizes(True, dist)
            self.assertEqual((code, err), (0, ""), tag)
            self.assertEqual(sum(line.startswith("| `") for line in out.splitlines()), len(groups["release"]), tag)
            self.assertNotIn("Unheld", out)
            self.assertIn("Checksums, which carry no ceiling: `FennecFFI.xcframework.zip.checksum` (1 bytes)", out)
        with open(os.path.join(self.dir.name, "summary.md"), encoding="utf-8") as f:
            self.assertEqual(f.read().count("What is about to be published (release), against its ceilings\n"), 2)
        # One of them a byte past its ceiling: the run stops by its name.
        most = check.ceiling(groups["release"]["fennec-web-v*.tar.gz"], figs)[0]
        with open(os.path.join(dist, "fennec-web-v1.0.0-rc.2.tar.gz"), "wb") as f:
            f.truncate(most + 1)
        code, _, err = self.sizes(True, dist)
        self.assertEqual(code, 1)
        self.assertEqual(len(err.splitlines()), 1, err)
        self.assertTrue(err.startswith(f"fennec-web-v1.0.0-rc.2.tar.gz: {most + 1} bytes, 1 past its ceiling of {most} "
                                       "(`fennec-web-v*.tar.gz`"), err)

    def test_a_branchs_dispatch_takes_a_tags_fewer_files_and_the_tags_own_run_does_not(self):
        # A tag from before the C library's tarballs, as v0.2.0 is: the
        # branch's two patterns for them find nothing, which is no failure
        # of a dispatch for it, and is one of the tag's own run, whose
        # patterns are its own tree's names.
        dist = self.release("v1.2.3", but="fennec-ffi-v*")
        self.assertEqual(len(os.listdir(dist)), 21)
        code, out, err = self.sizes(False, dist)
        self.assertEqual((code, err), (0, ""))
        self.assertEqual(sum(line.startswith("| `") for line in out.splitlines()), 20)
        code, _, err = self.sizes(True, dist)
        self.assertEqual(code, 1)
        self.assertEqual(err.splitlines(), [
            f"`fennec-ffi-v*-{arch}-unknown-linux-gnu.tar.gz` (release): no file matches it: one is missing from "
            "what is about to be published, or was renamed and is unheld" for arch in ("x86_64", "aarch64")])
        # What a dispatch has is held all the same.
        groups, figs = check.load()
        most = check.ceiling(groups["release"]["fennecdb-android-*.aar"], figs)[0]
        with open(os.path.join(dist, "fennecdb-android-1.2.3.aar"), "wb") as f:
            f.truncate(most + 1)
        code, _, err = self.sizes(False, dist)
        self.assertEqual(code, 1)
        self.assertTrue(err.startswith(f"fennecdb-android-1.2.3.aar: {most + 1} bytes, 1 past its ceiling of {most} "), err)

    def test_a_branchs_dispatch_says_the_ceiling_a_renamed_archive_lost_and_the_tags_own_run_fails_on_it(self):
        dist = self.release("v1.2.3", but="fennec-web-v*")
        self.file("fennec-browser-v1.2.3.tar.gz", 1, under="v1.2.3")
        self.assertEqual(len(os.listdir(dist)), 23)
        code, out, err = self.sizes(False, dist)
        self.assertEqual((code, err), (0, ""))
        said = ("- `fennec-browser-v1.2.3.tar.gz`, 1 bytes\n\n"
                "An unheld file that is an asset renamed has lost its ceiling, one of these:\n\n"
                "- `release`: 22 files given, none held by `fennec-web-v*.tar.gz`\n")
        self.assertIn(said, out)
        with open(os.path.join(self.dir.name, "summary.md"), encoding="utf-8") as f:
            self.assertIn(said, f.read())
        # The tag's own run, its group whole: the pattern's own line fails
        # it, and the table does not say it a second time.
        code, out, err = self.sizes(True, dist)
        self.assertEqual(code, 1)
        self.assertIn("- `fennec-browser-v1.2.3.tar.gz`, 1 bytes\n", out)
        self.assertNotIn("none held by", out)
        self.assertEqual(err, "`fennec-web-v*.tar.gz` (release): no file matches it: one is missing from what is "
                              "about to be published, or was renamed and is unheld\n")

    def packed(self, job, leg):
        """`(line, root)`: the check as ci.yml's `job`th packing job spells
        it, its paths under a folder of the test's holding what the job's
        `leg` leaves there, a byte a file."""
        lines = asked("ci.yml")
        self.assertEqual(lines, [["--of", "release", "--some", "--summary", "$GITHUB_STEP_SUMMARY", *paths]
                                 for _, paths, _ in CI_PACKS])
        # Each line in the job that packs what it is given, and the whole of
        # a step that runs. The lines' text does not say so: three of the
        # six are given `dist` and no more, so one moved to another job
        # reads as it did, and a step or a job skipped (`if`) or passed
        # over when it fails (`continue-on-error`) leaves its line as it
        # was and holds nothing.
        steps = stepped("ci.yml")
        self.assertEqual([name for name, _, _ in steps], [name for name, _, _ in CI_PACKS])
        self.assertEqual([shlex.split(str(step["run"]))[2:] for _, _, step in steps], lines)
        self.assertEqual([(name, key) for name, its, step in steps for key in (*its, *step)
                          if key in ("if", "continue-on-error")], [])
        _, paths, legs = CI_PACKS[job]
        root = os.path.join(self.dir.name, f"job-{job}-{leg}")
        for rel in legs[leg]:
            self.file(os.path.basename(rel), 1, under=os.path.join(root, os.path.dirname(rel)))
        put = {"$GITHUB_STEP_SUMMARY": os.path.join(root, "summary.md"), **{p: os.path.join(root, p) for p in paths}}
        return [put.get(arg, arg) for arg in lines[job]], root

    def test_ci_holds_the_twelve_archives_it_packs_each_in_the_job_that_packed_it(self):
        groups, figs = check.load()
        release, held = listed("v1.2.3"), []
        for job, (_, _, legs) in enumerate(CI_PACKS):
            for leg, left in enumerate(legs):
                line, root = self.packed(job, leg)
                code, out, err = self.run_main(*line)
                self.assertEqual((code, err), (0, ""), left)
                rows = [text.split("`")[1] for text in out.splitlines() if text.startswith("| `")]
                # Each of them an asset of a release by this name.
                archives = [os.path.basename(rel) for rel in left if not check.is_checksum(os.path.basename(rel))]
                self.assertEqual(rows, archives, left)
                self.assertEqual([release.get(name) in ("release", "swift") for name in archives],
                                 [True] * len(archives), left)
                self.assertNotIn("Unheld", out)
                self.assertNotIn("none held by", out)
                with open(os.path.join(root, "summary.md"), encoding="utf-8") as f:
                    self.assertIn("What is about to be published (release), against its ceilings\n\n| file |", f.read())
                held += archives
                # One of them a byte past its ceiling stops the job by its name.
                for name in archives:
                    (pattern,) = [p for p in groups["release"] if check.fnmatch.fnmatchcase(name, p)]
                    most = check.ceiling(groups["release"][pattern], figs)[0]
                    (path,) = [os.path.join(root, rel) for rel in left if os.path.basename(rel) == name]
                    with open(path, "wb") as f:
                        f.truncate(most + 1)
                    code, _, err = self.run_main(*line)
                    self.assertEqual(code, 1, name)
                    self.assertTrue(err.startswith(f"{name}: {most + 1} bytes, 1 past its ceiling of {most} "
                                                   f"(`{pattern}`"), err)
                    self.assertEqual(len(err.splitlines()), 1, err)
                    with open(path, "wb") as f:
                        f.truncate(1)
        self.assertEqual(len(held), 12)
        self.assertEqual(len(set(held)), 12)

    def test_an_archive_ci_packs_under_another_name_stops_its_job(self):
        # In a folder the step is given, the one archive its job packs:
        # the file is unheld, nothing is held, and the pattern it left is
        # among those said.
        line, root = self.packed(1, 0)
        os.rename(os.path.join(root, "dist", "fennec-ffi-v1.2.3-x86_64-unknown-linux-gnu.tar.gz"),
                  os.path.join(root, "dist", "fennec-ffi-1.2.3-x86_64-unknown-linux-gnu.tar.gz"))
        code, out, err = self.run_main(*line)
        self.assertEqual(code, 1)
        self.assertEqual(err, "no file given is held by a pattern of release: the file this run made was renamed, "
                              "or was not made\n")
        self.assertIn("- `fennec-ffi-1.2.3-x86_64-unknown-linux-gnu.tar.gz`, 1 bytes\n", out)
        self.assertIn("- `release`: 1 file given, none held by ", out)
        self.assertIn(", `fennec-ffi-v*-x86_64-unknown-linux-gnu.tar.gz`, ", out)
        # By its name, as the XCFramework's zips are given: the name is not there.
        line, root = self.packed(5, 0)
        gone = os.path.join(root, SWIFT + "FennecFFIDynamic.xcframework.zip")
        os.rename(gone, os.path.join(root, SWIFT + "FennecFFI-dynamic.xcframework.zip"))
        code, out, err = self.run_main(*line)
        self.assertEqual(code, 1)
        self.assertEqual(err, f"{gone}: no such file or directory\n")
        self.assertIn("| `FennecFFI.xcframework.zip` | 1 |", out)

    def test_one_of_a_folders_two_archives_under_another_name_is_unheld_beside_the_other_and_said(self):
        # The Windows job's folder holds two since its symbols are packed
        # beside the zip: one renamed is unheld beside the other, held, so
        # the step passes, and the line under the unheld names the pattern
        # it left. What stops that pull request is the name itself, which
        # tools/test_release_verify.py holds tools/windows-zip.sh and
        # tools/symbols.sh to, and the tag's own run, its group whole; the
        # zip's stops its job a step later as well, where
        # tools/windows-zip-check.ps1 takes a zip by the release's name.
        for gone, kept in ((".zip", "-symbols.tar.xz"), ("-symbols.tar.xz", ".zip")):
            line, root = self.packed(0, 0)
            os.rename(os.path.join(root, "dist", "fennec-v1.2.3-x86_64-pc-windows-msvc" + gone),
                      os.path.join(root, "dist", "fennec-1.2.3-x86_64-pc-windows-msvc" + gone))
            code, out, err = self.run_main(*line)
            self.assertEqual((code, err), (0, ""), gone)
            self.assertIn(f"| `fennec-v1.2.3-x86_64-pc-windows-msvc{kept}` | 1 |", out)
            self.assertIn(f"- `fennec-1.2.3-x86_64-pc-windows-msvc{gone}`, 1 bytes\n", out)
            (said,) = [text for text in out.splitlines() if text.startswith("- `release`: ")]
            self.assertTrue(said.startswith("- `release`: 2 files given, none held by "), said)
            self.assertIn(f"`fennec-v*-x86_64-pc-windows-msvc{gone}`", said.split(", "))
            self.assertNotIn(f"`fennec-v*-x86_64-pc-windows-msvc{kept}`", said.split(", "))
            shutil.rmtree(root)

    def test_a_desktop_jobs_one_download_says_nothing_of_the_four_it_did_not_make(self):
        self.file("fennec-studio-windows-x64.zip", 4096)
        code, out, err = self.run_main("--of", "desktop", "--some", self.dir.name)
        self.assertEqual((code, err), (0, ""))
        # The table's two lines of head and the download's row.
        self.assertEqual(len(out.splitlines()), 3, out)
        self.assertTrue(out.splitlines()[2].startswith("| `fennec-studio-windows-x64.zip` | 4096 |"), out)

    def test_a_path_that_is_not_there_fails_a_run_whose_files_pass(self):
        path = self.file("fennec-studio-macos-arm64.dmg", 4096)
        gone = os.path.join(self.dir.name, "none")
        code, out, err = self.run_main("--of", "desktop", "--some", path, gone)
        self.assertEqual(code, 1)
        self.assertIn("| `fennec-studio-macos-arm64.dmg` | 4096 |", out)
        self.assertEqual(err, f"{gone}: no such file or directory\n")

    def test_a_group_the_file_has_not_and_a_run_of_nothing_are_refused(self):
        code, _, _ = self.run_main("--of", "crates", self.dir.name)
        self.assertIn("crates: no such group", code)
        for args in ((), ("--release",), ("--of", "desktop"), ("--ceilings", "--release", self.dir.name), ("--frob",)):
            code, _, _ = self.run_main(*args)
            self.assertEqual(code, check.__doc__, args)

    def test_ceilings_prints_every_entry(self):
        code, out, _ = self.run_main("--ceilings")
        self.assertEqual(code, 0)
        groups, _ = check.load()
        self.assertEqual(len(out.splitlines()), 2 + sum(len(e) for e in groups.values()))
        self.assertIn("| pub | `fennecdb_flutter.tar.gz` | 13809812 | 14900000 | tools/flutter_archive_check.py's "
                      "LIMIT_PACKED |", out)


# The ten packages' files as their workflows have them in hand: packages.sh's
# `npm pack` and `python -m build` (dist-packages/dist), package.sh's `dotnet
# pack`, Gradle's repository under integrations/kotlin/build/repo, and the
# archives packages.yml's `pub` writes with `--to-archive`.
PACKAGES = {
    "pypi": ["fennecdb-1.2.3-py3-none-any.whl", "fennecdb-1.2.3.tar.gz"],
    "npm": ["fennecdb-web-1.2.3.tgz", "fennecdb-react-1.2.3.tgz", "fennecdb-cloudflare-1.2.3.tgz",
            "fennecdb-langchain-1.2.3.tgz"],
    "nuget": ["FennecDb.1.2.3.nupkg"],
    "maven": ["fennecdb-1.2.3.jar", "fennecdb-android-1.2.3.aar"],
    "pub": ["fennecdb.tar.gz", "fennecdb_flutter.tar.gz"],
}


class TheFile(unittest.TestCase):
    def setUp(self):
        self.groups, self.figs = check.load()

    def test_the_groups(self):
        self.assertEqual({g: len(e) for g, e in self.groups.items()},
                         {"release": 22, "desktop": 5, "pypi": 2, "npm": 4, "nuget": 1, "maven": 2, "pub": 2})

    def test_each_asset_of_a_release_is_one_patterns_and_each_pattern_one_assets(self):
        # A release and a candidate, whose version is spelled into the
        # names: the list the workflows attach (tools/test_release_verify.py
        # holds it to them), so an asset renamed there fails here until its
        # pattern follows, and never loses its ceiling at a release.
        group_of = {"release": "release", "swift": "release", "desktop": "desktop"}
        for tag, assets in (("v1.2.3", 29), ("v1.0.0-rc.2", 29), ("v1.0.0-rc.1", 24)):
            names = listed(tag)
            self.assertEqual(len(names), assets, tag)
            held = {}
            for name, kind in names.items():
                holds = [(g, p) for g, e in self.groups.items() if g in ("release", "desktop")
                         for p in e if check.fnmatch.fnmatchcase(name, p)]
                if kind == "sums" or name.endswith(".checksum"):
                    self.assertTrue(check.is_checksum(name), name)
                    self.assertEqual(holds, [], name)
                    continue
                self.assertFalse(check.is_checksum(name), name)
                self.assertEqual(len(holds), 1, f"{name}: held by {holds}")
                self.assertEqual(holds[0][0], group_of[kind], name)
                self.assertNotIn(holds[0], held, f"{name} and {held.get(holds[0])}")
                held[holds[0]] = name
            want = {(g, p) for g in ("release", "desktop") for p in self.groups[g]}
            if tag == "v1.0.0-rc.1":  # Published before a candidate carried the app.
                want = {(g, p) for g, p in want if g == "release"}
            self.assertEqual(set(held), want, tag)

    def test_the_apps_downloads_are_held_by_the_names_their_jobs_give_them(self):
        # desktop.yml's build jobs hold a download before attach.sh gives it
        # the release's name.
        for name in ("fennec-studio-macos-arm64.dmg", "fennec-studio-windows-x64.zip", "fennec-studio-windows-arm64.zip",
                     "fennec-studio-linux-x64.tar.xz", "fennec-studio-linux-arm64.tar.xz"):
            rows, unheld, _, problems = check.run({"desktop": self.groups["desktop"]}, [(name, 1)], self.figs, some=True)
            self.assertEqual((len(rows), unheld, problems), (1, [], []), name)

    def test_each_packages_file_is_one_patterns(self):
        self.assertEqual(sum(len(names) for names in PACKAGES.values()), 11)
        for group, names in PACKAGES.items():
            rows, unheld, _, problems = check.run({group: self.groups[group]}, [(n, 1) for n in names], self.figs)
            self.assertEqual((unheld, problems), ([], []), group)
            self.assertEqual(sorted(r[0] for r in rows), sorted(names), group)
        # PyPI's and npm's are packed into one directory and held together.
        both = {g: self.groups[g] for g in ("pypi", "npm")}
        rows, unheld, _, problems = check.run(both, [(n, 1) for n in PACKAGES["pypi"] + PACKAGES["npm"]], self.figs)
        self.assertEqual((len(rows), unheld, problems), (6, [], []))

    def test_each_entry_passes_its_own_measurement_with_room(self):
        for group, entries in self.groups.items():
            for pattern, entry in entries.items():
                with self.subTest(group=group, pattern=pattern):
                    self.assertTrue(entry["of"])
                    self.assertIsInstance(entry["measured"], int)
                    self.assertEqual("with" in entry, "at" in entry)
                    self.assertEqual("ceiling" in entry, "held" in entry)
                    self.assertFalse("ceiling" in entry and "with" in entry)
                    most, how = check.ceiling(entry, self.figs)
                    self.assertTrue(how)
                    if "with" in entry:
                        self.assertIn(entry["with"], ("binaries", "module", "library"))
                        self.assertGreater(entry["at"], 0)
                        self.assertGreater(most, 0)
                    else:
                        self.assertGreaterEqual(most, entry["measured"])

    def test_the_figures_are_the_ones_ci_holds(self):
        with open(check.FILE, encoding="utf-8") as f:
            data = json.load(f)
        self.assertEqual(self.figs["binaries"](),
                         data["binaries"]["fennec"]["measured"] + data["binaries"]["fennec-server"]["measured"])
        self.assertEqual(self.figs["module"](), data["browser"]["fennec.wasm"]["gzip"]["measured"]
                         + data["browser"]["client"]["gzip"]["measured"])
        ffi = module("ffi_sizes_check", os.path.join(HERE, "..", "integrations", "ffi_sizes_check.py"))
        rows = check.library_rows()
        self.assertEqual(rows, ffi.read(ffi.COMMITTED))
        self.assertEqual(len(rows), 9)
        self.assertEqual(self.figs["library"](), sum(rows.values()))

    def test_the_flutter_plugins_ceiling_is_its_own_checks(self):
        flutter = module("flutter_archive_check", os.path.join(HERE, "flutter_archive_check.py"))
        entry = self.groups["pub"]["fennecdb_flutter.tar.gz"]
        self.assertEqual(entry["ceiling"], flutter.LIMIT_PACKED)
        self.assertLessEqual(entry["measured"], entry["ceiling"])


if __name__ == "__main__":
    unittest.main()
