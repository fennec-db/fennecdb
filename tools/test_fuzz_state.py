#!/usr/bin/env python3
"""tools/fuzz_state.py over a repository of its own and recorded `gh` answers.

    python3 tools/test_fuzz_state.py
"""

import importlib.util
import os
import re
import subprocess
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
spec = importlib.util.spec_from_file_location("fuzz_state", os.path.join(HERE, "fuzz_state.py"))
fs = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fs)

M = 1_000_000

TARGETS = r'''//! The targets.

use crate::Target;
use fennec_core::prelude::*;

pub static TARGETS: &[Target] = &[
    Target {
        name: "plain",
        about: "fennec_http::read, in words alone",
        max_len: 64,
        smoke: 1,
        seeds: plain_seeds,
        dictionary: &[],
        run: plain,
    },
    Target {
        name: "served",
        about: "a request",
        max_len: 64,
        smoke: 1,
        seeds: plain_seeds,
        dictionary: &[],
        run: served,
    },
    Target {
        name: "cert",
        about: "a certificate",
        max_len: 64,
        smoke: 1,
        seeds: plain_seeds,
        dictionary: &[],
        run: cert,
    },
];

fn plain_seeds() -> Vec<Vec<u8>> {
    vec![b"served".to_vec(), b'"'.to_vec()]
}

/// Names `served` in a comment, in a string and as a method: none is the
/// item, nor is fennec_http::read here code.
fn plain(data: &[u8]) {
    let s = "served(data); fennec_http::read";
    let _ = (data, s, '"');
    data.served();
}

fn served(data: &[u8]) {
    wrapped(data);
}

fn wrapped<D>(data: D)
where
    D: AsRef<[u8]>,
{
    helper(data.as_ref());
}

fn helper(
    data: &[u8],
) {
    let _ = fennec_http::http::read(data);
    let _ = "a string \
going on at column 0";
}

#[cfg(test)]
fn only_in_tests() {}

#[path = "../../fennec-tls/src/end_point.rs"]
mod end_point;

fn cert(data: &[u8]) {
    end_point::walk(data);
}

#[cfg(test)]
mod tests {
    fn plain() {
        fennec_dev::x();
    }
}
'''

TREE = {
    "Cargo.toml": '[workspace]\nmembers = ["crates/*"]\n\n[workspace.dependencies]\n'
                  'fennec-core = { path = "crates/fennec-core", default-features = false }\n',
    "crates/fennec-fuzz/Cargo.toml": '[package]\nname = "fennec-fuzz"\n\n[dependencies]\n'
                                     'fennec-core.workspace = true\nfennec-http.workspace = true\n',
    "crates/fennec-fuzz/src/lib.rs": "pub mod targets;\npub fn quiet() {\n    fennec_core::one_thread();\n}\n",
    "crates/fennec-fuzz/src/main.rs": "fn main() {\n    let _ = fennec_fuzz::targets::TARGETS;\n}\n",
    "crates/fennec-fuzz/src/targets.rs": TARGETS,
    "crates/fennec-fuzz/seeds/plain/a": "seed\n",
    "crates/fennec-core/Cargo.toml": '[package]\nname = "fennec-core"\n\n[dev-dependencies]\n'
                                     'fennec-dev.workspace = true\n',
    "crates/fennec-core/src/lib.rs": "pub fn one_thread() {}\n",
    "crates/fennec-core/tests/t.rs": "#[test]\nfn t() {}\n",
    "crates/fennec-core/CLAUDE.md": "# rules\n",
    "crates/fennec-http/Cargo.toml": '[package]\nname = "fennec-http"\n\n[dependencies]\n'
                                     'fennec-core.workspace = true\n'
                                     'fennec-tls = { workspace = true, optional = true }\n',
    "crates/fennec-http/src/lib.rs": "pub mod http;\n",
    "crates/fennec-tls/Cargo.toml": '[package]\nname = "fennec-tls"\n',
    "crates/fennec-tls/src/lib.rs": "mod end_point;\n",
    "crates/fennec-tls/src/end_point.rs": "pub fn walk(_: &[u8]) {}\n",
    "crates/fennec-dev/Cargo.toml": '[package]\nname = "fennec-dev"\n',
    "crates/fennec-dev/src/lib.rs": "pub fn x() {}\n",
}


class Repo:
    """A git repository of its own, committed a change at a time."""

    def __init__(self, tmp):
        self.root = tmp
        self.git("init", "-q", "-b", "main")

    def git(self, *args):
        return subprocess.run(["git", "-C", self.root, "-c", "user.name=t", "-c", "user.email=t@example.invalid",
                               *args], check=True, capture_output=True, text=True).stdout.strip()

    def commit(self, files, message="c"):
        for path, text in files.items():
            full = os.path.join(self.root, path)
            os.makedirs(os.path.dirname(full), exist_ok=True)
            with open(full, "w") as f:
                f.write(text)
        self.git("add", "-A")
        self.git("commit", "-q", "-m", message)
        return self.git("rev-parse", "HEAD")


def log(target, seed=None, runs=None, finding=None):
    lines = [f"2026-12-13T18:00:00.0000000Z fennec-fuzz: {target}: 12 seeds, 100 of 9000 edges"]
    if runs is not None:
        lines += [f"2026-12-13T18:30:00.0000000Z fennec-fuzz: {target}: done, {runs} runs in 1800.0 s",
                  f"2026-12-13T18:30:00.0000001Z fennec-fuzz: {target}: {runs} runs from seed {seed}, "
                  f"corpus 40 of fingerprint 0123456789abcdef, 900 edges"]
    if finding is not None:
        lines += [f"2026-12-13T18:10:00.0000000Z fennec-fuzz: {target}: a panic at run {finding}, its input 12 "
                  f"bytes of fnv 00ff00ff00ff00ff; made again by",
                  f"2026-12-13T18:10:00.0000001Z     fennec-fuzz reproduce {target} --seed {seed} --start ab "
                  f"--run {finding} --fnv 00ff00ff00ff00ff --kept -"]
    return "\n".join(lines) + "\n"


class Recorded:
    """Stands in for fs.gh_json and fs.gh_text as GitHub answers: runs, their
    jobs and logs, a page at a time, and a run's last attempt alone unless
    asked for `filter=all`."""

    def __init__(self):
        self.runs, self.jobs, self.logs, self.read = [], {}, {}, []
        self._ids = iter(range(100, 10**6))

    def run(self, sha, number, jobs, attempt=1):
        """A run's jobs at an attempt, each (target, conclusion, log), and
        "toolchain" after them where that step failed before the fuzzer's;
        their ids."""
        rid = 9000 + number
        if rid not in self.jobs:
            self.runs.append({"id": rid, "head_sha": sha, "run_number": number})
            self.jobs[rid] = []
        ids = []
        for target, conclusion, text, *failed in jobs:
            jid = next(self._ids)
            before = failed == ["toolchain"]
            steps = [{"name": "Set up job", "conclusion": "success"},
                     {"name": "Install the fuzzer's nightly, pinned to a date",
                      "conclusion": "failure" if before else "success"},
                     {"name": f"Fuzz {target} for 30 minutes and 10 million runs",
                      "conclusion": "skipped" if before else conclusion}]
            self.jobs[rid].append({"id": jid, "name": f"fuzz ({target}, 30 min and 10 million runs under ASan)",
                                   "conclusion": conclusion, "run_attempt": attempt, "steps": steps,
                                   "html_url": f"https://x/job/{jid}"})
            self.logs[jid] = text
            ids.append(jid)
        return ids

    def gh_json(self, path, **fields):
        per, page = int(fields["per_page"]), int(fields["page"])
        if path.endswith("/actions/workflows/fuzz.yml/runs"):
            assert fields["status"] == "completed"
            key, items = "workflow_runs", self.runs
        else:
            m = re.search(r"/actions/runs/(\d+)/jobs$", path)
            assert m, path
            key, items = "jobs", self.jobs[int(m.group(1))]
            if fields.get("filter", "latest") == "latest":
                last = max(j["run_attempt"] for j in items)
                items = [j for j in items if j["run_attempt"] == last]
        return {"total_count": len(items), key: items[(page - 1) * per:page * per]}

    def gh_text(self, path):
        jid = int(re.search(r"/actions/jobs/(\d+)/logs$", path).group(1))
        self.read.append(jid)
        return self.logs[jid]


class Reach(unittest.TestCase):
    def test_a_target_reaches_the_crates_its_items_name_through_every_item_it_calls(self):
        others = [TREE["crates/fennec-fuzz/src/lib.rs"], TREE["crates/fennec-fuzz/src/main.rs"]]
        got = fs.reach(TARGETS, others)
        self.assertEqual(list(got), ["plain", "served", "cert"])
        # A name in a comment, a string or a method's place is no call, nor
        # is a test module's function; the fuzzer's own crate is its
        # sources, never its manifest's dependencies.
        self.assertEqual(got["plain"], ({"fennec-core"}, set()))
        # Three items down, past a `where` and a body's brace at column 0,
        # a signature over three lines and a string running onto column 0.
        self.assertEqual(got["served"], ({"fennec-core", "fennec-http"}, set()))
        # Past a function only tests build, whose attribute ends no reading.
        self.assertEqual(got["cert"], ({"fennec-core"}, {"crates/fennec-tls/src/end_point.rs"}))

    def test_a_line_at_column_0_it_cannot_place_is_refused(self):
        bad = TARGETS.replace("fn cert(data: &[u8]) {", "cert = 1;\nfn cert(data: &[u8]) {")
        with self.assertRaisesRegex(ValueError, r"targets\.rs:\d+: a line at column 0 that starts no item: 'cert = 1;'"):
            fs.reach(bad)

    def test_the_repositorys_targets_are_read_as_fuzz_yml_runs_them(self):
        root = os.path.dirname(HERE)
        with open(os.path.join(root, fs.TARGETS_RS)) as f:
            got = fs.reach(f.read())
        with open(os.path.join(root, ".github/workflows/fuzz.yml")) as f:
            matrix = re.search(r"^\s*target: \[([^\]]*)\]", f.read(), re.M).group(1)
        self.assertEqual(list(got), [t.strip() for t in matrix.split(",")])
        for target, (crates, files) in got.items():
            self.assertIn("fennec-core", crates, target)
            self.assertNotIn("fennec-fuzz", crates, target)
        self.assertEqual(got["certificate"][1], {"crates/fennec-tls/src/end_point.rs"})

    def test_fuzz_yml_runs_each_target_to_the_count_a_release_reads_in_the_step_it_reads(self):
        with open(os.path.join(os.path.dirname(HERE), ".github/workflows/fuzz.yml")) as f:
            text = f.read()
        self.assertIn('--seed $SEED --min-runs $RUNS"', text)
        # Its RUNS: a target's own where it is made in parts, or the count.
        own = re.search(r"\n      RUNS: \$\{\{ matrix\.target == '(\w+)' && '(\d+)' \|\| '(\d+)' \}\}\n", text)
        parts = re.findall(r"\n          - target: (\w+)\n            part: (\d+)", text)
        self.assertEqual({t for t, _ in parts}, {own.group(1)})
        self.assertEqual([int(n) for _, n in parts], list(range(2, len(parts) + 2)))
        self.assertGreaterEqual(int(own.group(2)) * (len(parts) + 1), fs.NEED)
        self.assertEqual(int(own.group(3)), fs.NEED)
        self.assertIn(f"part {{0}} of {len(parts) + 1}:", text)
        # Its jobs' names: read by their target, but for one not asked for.
        name = re.search(r"\n    name: >-\n(.*?)\n    runs-on:", text, re.S).group(1)
        said = re.findall(r"format\('([^']*)'", name)
        self.assertEqual([bool(fs.JOB_NAME.match(s.replace("{0}", "json"))) for s in said], [False, True, True], said)
        self.assertRegex(text, r"\n      - name: " + re.escape(fs.FUZZ_STEP) + r"\$\{\{ matrix\.target \}\}")


class Code(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.repo = Repo(self.tmp.name)
        self.c0 = self.repo.commit(TREE)
        fs._listed.clear()

    def tearDown(self):
        self.tmp.cleanup()

    def prints(self, sha):
        paths = fs.code_paths(self.repo.root, self.c0)
        return {t: fs.fingerprint(self.repo.root, sha, p) for t, p in paths.items()}

    def test_a_crates_manifest_brings_its_dependencies_optional_ones_too_never_a_dev_one(self):
        got = fs.depends(self.repo.root, self.c0, {"fennec-http"})
        self.assertEqual(got, {"fennec-http", "fennec-core", "fennec-tls"})

    def test_a_fingerprint_moves_with_the_code_its_target_reaches_alone(self):
        at0 = self.prints(self.c0)
        self.assertEqual(len(set(at0.values())), 3)
        # Tests, docs and seeds are not code.
        c1 = self.repo.commit({"crates/fennec-core/tests/t.rs": "// another\n",
                               "crates/fennec-core/CLAUDE.md": "# more rules\n",
                               "crates/fennec-fuzz/seeds/plain/b": "another seed\n",
                               "crates/fennec-dev/src/lib.rs": "pub fn x() { let _ = 1; }\n"})
        self.assertEqual(self.prints(c1), at0)
        # The server's code is served's, and no other target's.
        c2 = self.repo.commit({"crates/fennec-http/src/lib.rs": "pub mod http;\npub mod more;\n"})
        at2 = self.prints(c2)
        self.assertEqual((at2["plain"], at2["cert"]), (at0["plain"], at0["cert"]))
        self.assertNotEqual(at2["served"], at0["served"])
        # The file a `#[path]` module compiles, in a crate served's server
        # may take (optional), is cert's and served's.
        c3 = self.repo.commit({"crates/fennec-tls/src/end_point.rs": "pub fn walk(_: &[u8]) { }\n"})
        at3 = self.prints(c3)
        self.assertEqual(at3["plain"], at0["plain"])
        self.assertNotEqual(at3["cert"], at2["cert"])
        self.assertNotEqual(at3["served"], at2["served"])
        # The fuzzer's own sources are every target's.
        c4 = self.repo.commit({"crates/fennec-fuzz/src/lib.rs": "pub mod targets;\n"})
        at4 = self.prints(c4)
        self.assertTrue(all(at4[t] != at3[t] for t in at4))
        # So is the workspace's manifest: the features each crate is built
        # with, and the fuzzer's profile.
        c5 = self.repo.commit({"Cargo.toml": TREE["Cargo.toml"].replace("default-features = false", "")})
        at5 = self.prints(c5)
        self.assertTrue(all(at5[t] != at4[t] for t in at5))


class State(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.repo = Repo(self.tmp.name)
        fs._listed.clear()
        self.saved = (fs.gh_json, fs.gh_text, fs.PAGE)
        self.gh = Recorded()
        fs.gh_json, fs.gh_text = self.gh.gh_json, self.gh.gh_text

    def tearDown(self):
        fs.gh_json, fs.gh_text, fs.PAGE = self.saved
        self.tmp.cleanup()

    def clear(self, *lines):
        """A commit whose ledger names those jobs: no target's code moves."""
        return self.repo.commit({fs.CLEARED: "# cleared\n\n" + "".join(f"{line}\n" for line in lines)})

    @staticmethod
    def open_ones(s):
        return [(f["target"], [r for r, _ in f["found"] or []], f["same"], f["log"])
                for f in s["failures"] if not f["cleared"]]

    def test_a_codes_runs_are_added_up_a_seed_once_and_every_failure_in_its_fuzz_step_is_open(self):
        gh = self.gh
        c0 = self.repo.commit(TREE)
        c1 = self.repo.commit({"crates/fennec-http/src/lib.rs": "pub mod http;\npub mod more;\n"})
        side = self.repo.git("commit-tree", f"{c1}^{{tree}}", "-p", c1, "-m", "a branch's")
        c2 = self.repo.commit({"crates/fennec-core/tests/t.rs": "// another\n"})
        # Newest first, as GitHub lists them. A job failing before its
        # fuzzer ran (the toolchain's step) is only not counted.
        gh.run(c2, 8, [("served", "failure", "", "toolchain")])
        # A job failing in its fuzz step saying no finding -- killed past
        # its memory, say -- counts none of its runs and is open.
        gh.run(c2, 7, [("cert", "failure", log("cert", 7, 7 * M))])
        gh.run(side, 6, [("served", "success", log("served", 6, 9 * M))])
        gh.run(c2, 5, [("served", "success", log("served", 5, 6 * M)),
                       ("plain", "failure", log("plain", 5, finding=77)),
                       # A line of another target's is none of this job's.
                       ("cert", "success", log("plain", 5, 8 * M))])
        gh.run(c1, 4, [("served", "success", log("served", 4, 5 * M)),
                       ("plain", "success", log("plain", 4, 3 * M)),
                       ("cert", "cancelled", log("cert"))])
        # The same seed again: the same inputs, counted once.
        gh.run(c1, 3, [("served", "success", log("served", 4, 4 * M))])
        gh.run(c0, 2, [("served", "success", log("served", 2, 8 * M)),
                       ("plain", "success", log("plain", 2, 2 * M))])
        # At the server's code before: open still, as it may be at c2's.
        gh.run(c0, 1, [("served", "failure", log("served", 1, finding=12))])
        s = fs.state(self.repo.root, "o/r", c2)
        # served: c2's and c1's runs, its code the same since c1's server;
        # never the branch's, nor c0's, the server's code before.
        self.assertEqual(s["totals"], {"plain": 5 * M, "served": 11 * M, "cert": 0})
        self.assertEqual(sorted(n for *_, n in s["counted"]["served"]), [4 * M, 5 * M, 6 * M])
        self.assertEqual(self.open_ones(s), [("cert", [], True, True), ("plain", [77], True, True),
                                             ("served", [12], False, True)])
        self.assertFalse(s["ok"])
        self.assertIn(f"run 9006 at {side[:8]}: not behind REV", s["skipped"])
        self.assertIn("run 9008's served failure: nothing counted", "\n".join(s["skipped"]))
        # A job that passed at other code is never read.
        c0_served = gh.jobs[9002][0]["id"]
        self.assertNotIn(c0_served, gh.read)

    def test_every_target_at_its_count_and_no_failure_open_passes(self):
        c0 = self.repo.commit(TREE)
        self.gh.run(c0, 1, [(t, "success", log(t, 1, 10 * M)) for t in ("plain", "served", "cert")])
        s = fs.state(self.repo.root, "o/r", c0)
        self.assertTrue(s["ok"], s)
        s = fs.state(self.repo.root, "o/r", c0, need=10 * M + 1)
        self.assertFalse(s["ok"])

    def test_a_job_run_again_leaves_what_the_attempt_before_found_open(self):
        c0 = self.repo.commit(TREE)
        # "Re-run failed jobs": the same run's number, so the same seed, and
        # on another runner the finding -- one by the clock -- is not met.
        found, _, _ = self.gh.run(c0, 1, [("plain", "failure", log("plain", 1, finding=136251)),
                                          ("served", "success", log("served", 1, 10 * M)),
                                          ("cert", "success", log("cert", 1, 10 * M))])
        self.gh.run(c0, 1, [(t, "success", log(t, 1, 10 * M)) for t in ("plain", "served", "cert")], attempt=2)
        s = fs.state(self.repo.root, "o/r", c0)
        self.assertEqual(s["totals"], {"plain": 10 * M, "served": 10 * M, "cert": 10 * M})
        self.assertEqual(len(s["counted"]["served"]), 1)
        self.assertEqual(self.open_ones(s), [("plain", [136251], True, True)])
        self.assertEqual(s["failures"][0]["attempt"], 1)
        self.assertFalse(s["ok"])
        c1 = self.clear(f"{found} plain: made at its commit, a wall clock's; replayed clean")
        self.assertTrue(fs.state(self.repo.root, "o/r", c1)["ok"])

    def test_a_failure_saying_no_finding_at_this_code_is_open_till_the_ledger_names_it(self):
        c0 = self.repo.commit(TREE)
        silent, gone = self.gh.run(c0, 3, [("plain", "failure", log("plain", 3, 10 * M)),
                                           ("cert", "failure", None)])
        self.gh.run(c0, 2, [("served", "failure", "", "toolchain")])
        self.gh.run(c0, 1, [(t, "success", log(t, 1, 10 * M)) for t in ("plain", "served", "cert")])
        s = fs.state(self.repo.root, "o/r", c0)
        self.assertEqual(s["totals"], {"plain": 10 * M, "served": 10 * M, "cert": 10 * M})
        # Killed past its memory, say, with no report: the code's, until
        # someone has read it; a log gone says nothing either way.
        self.assertEqual(self.open_ones(s), [("plain", [], True, True), ("cert", [], True, False)])
        self.assertFalse(s["ok"])
        c1 = self.clear(f"{silent} plain: the runner lost, its log says", f"{gone} cert: read before it went")
        s = fs.state(self.repo.root, "o/r", c1)
        self.assertTrue(s["ok"], s)
        self.assertEqual([f["cleared"] for f in s["failures"]],
                         ["the runner lost, its log says", "read before it went"])
        # A cleared job's log is not read again.
        self.assertEqual(self.gh.read.count(silent), 1)
        # A line names a job and its target, both.
        c2 = self.clear(f"{silent} cert: the runner lost", f"{gone} cert: read before it went")
        self.assertFalse(fs.state(self.repo.root, "o/r", c2)["ok"])

    def test_a_finding_at_earlier_code_is_open_however_many_runs_came_after(self):
        fs.PAGE = 5
        c0 = self.repo.commit(TREE)
        found, = self.gh.run(c0, 1, [("plain", "failure", log("plain", 1, finding=136251))])
        c1 = self.repo.commit({"crates/fennec-fuzz/src/lib.rs": "pub mod targets;\n"})
        for n in range(2, 15):
            self.gh.run(c1, n, [(t, "success", log(t, n, M)) for t in ("plain", "served", "cert")])
        self.gh.runs.reverse()  # newest first
        s = fs.state(self.repo.root, "o/r", c1)
        self.assertEqual(s["totals"], {"plain": 13 * M, "served": 13 * M, "cert": 13 * M})
        # Thirteen weekly runs on, past three of GitHub's pages, the
        # finding at code since changed is open: nothing says it was fixed.
        self.assertEqual(self.open_ones(s), [("plain", [136251], False, True)])
        self.assertFalse(s["ok"])
        c2 = self.clear(f"{found} plain: made at c0, replayed clean at c2; fixed by c1, its test plain_136251")
        self.assertTrue(fs.state(self.repo.root, "o/r", c2)["ok"])

    def test_a_ledger_line_it_cannot_read_is_refused(self):
        self.repo.commit(TREE)
        c1 = self.clear("12 plain: fine", "plain 12: the other way round")
        with self.assertRaisesRegex(ValueError, r"cleared\.txt:4: not `<job id> <target>: how"):
            fs.cleared(self.repo.root, c1)
        self.assertEqual(fs.cleared(self.repo.root, self.repo.git("rev-parse", "HEAD~1")), {})

    def test_the_repositorys_ledger_reads_and_names_targets_the_fuzzer_has(self):
        # A line the reader refuses stops a release's check 8 (exit 2), and
        # one naming a target misspelt clears nothing: met in the pull
        # request adding the line, as the file stands, rather than at the tag.
        root = os.path.dirname(HERE)
        with open(os.path.join(root, fs.CLEARED)) as f:
            got = fs.ledger(f.read())
        with open(os.path.join(root, fs.TARGETS_RS)) as f:
            targets = fs.reach(f.read())
        for job, target in got:
            self.assertIn(target, targets, job)
        # The first weekly run's finding, made again and replayed clean.
        self.assertIn((132792926168, "image"), got)


if __name__ == "__main__":
    unittest.main()
