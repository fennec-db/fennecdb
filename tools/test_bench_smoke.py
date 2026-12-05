"""bench_smoke.py: every target behind a published figure is a step, each
step shrinks it by a variable something reads, and a step passes only where
it exited 0, wrote its results lines in the schema, verified with no
mismatch and printed no panic. The synthetic BEIR dataset is its
generator's output."""
import contextlib
import io
import os
import re
import stat
import subprocess
import sys
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.dirname(HERE)
sys.path.insert(0, HERE)
import bench_smoke  # noqa: E402

HEAD = "run\tcommit\tmachine\tdate\tfamily\tcell\tmetric\tvalue\n"


def read(*path):
    with open(os.path.join(REPO, *path), encoding="utf-8") as f:
        return f.read()


class Steps(unittest.TestCase):
    def setUp(self):
        self.steps = bench_smoke.steps("/out")
        self.makefile = read("Makefile")

    def test_every_target_the_page_names_is_a_step(self):
        page = read("site", "content", "docs", "benchmarks.html")
        section = page[page.index('id="reproduce"'):]
        section = section[:section.index("</table>")]
        named = set(re.findall(r"<code>make ([a-z0-9-]+)</code>", section)) - {"pgvector-up"}
        self.assertGreater(len(named), 15)
        targets = {s.target for s in self.steps}
        self.assertEqual(named - targets, set(), "a target the page names that no step runs")
        self.assertIn("open-bench", targets)

    def test_every_step_is_a_rule(self):
        for s in self.steps:
            self.assertRegex(self.makefile, r"(?m)^%s:" % re.escape(s.target), s.target)
            self.assertIn(s.group, bench_smoke.GROUPS)

    def test_every_size_is_read(self):
        """A variable no recipe or bench reads would run the step at its
        published size, or not as asked, and pass all the same."""
        sources = ""
        for d in ("crates/fennec-bench/src", "crates/fennec-core/examples", "crates/fennec-wasm"):
            for root, _, files in os.walk(os.path.join(REPO, d)):
                for f in files:
                    if f.endswith((".rs", ".mjs", ".py")):
                        sources += read(root, f)
        for s in self.steps:
            for arg in s.args:
                name = arg.split("=", 1)[0]
                self.assertIn("$(%s)" % name, self.makefile, f"{s.target}: {name}")
            for name in s.env:
                self.assertRegex(sources, r'env::var(_os)?\("%s"\)|process\.env\.%s\b' % (name, name),
                                 f"{s.target}: {name}")

    def test_a_step_comparing_against_another_system_asks_for_its_side(self):
        by = {s.target: s for s in self.steps}
        self.assertTrue(by["compare"].expect)
        self.assertTrue(by["load-bench"].expect)
        self.assertIn(r"^pg_simple:", by["requests-bench"].records["requests"])
        self.assertIn(r"^scale_2k_32:pgvector", by["scale-bench"].records["vector"])
        self.assertIn("--verify", by["ycsb"].args[0])
        self.assertTrue(by["ycsb"].verify)


class Checks(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.addCleanup(self.dir.cleanup)

    def write(self, name, text):
        path = os.path.join(self.dir.name, name)
        with open(path, "w", encoding="utf-8") as f:
            f.write(text)
        return path

    def row(self, run, cell, metric="p50_us", value="12.5"):
        return f"{run}\tabc\tsmoke\t2026-12-05\trequests\t{cell}\t{metric}\t{value}\n"

    def test_records_in_the_schema_with_every_cell_pass(self):
        path = self.write("r.tsv", HEAD + self.row("s", "http:get") + self.row("s", "pg_simple:get"))
        self.assertEqual(bench_smoke.check_records(path, "s", [r"^http:", r"^pg_simple:"]), [])

    def test_records_fail(self):
        good = HEAD + self.row("s", "http:get")
        cases = {
            "no file": None,
            "another header": "run\tcell\tvalue\n" + self.row("s", "http:get"),
            "a value no number": HEAD + self.row("s", "http:get", value="fast"),
            "a field short": HEAD + "s\tabc\tsmoke\trequests\thttp:get\tp50_us\t1\n",
            "only another run's lines": HEAD + self.row("t", "http:get"),
            "a cell missing": good,
            "a cell failed": good + self.row("s", "pg_simple:get", "failed", "1"),
        }
        for why, text in cases.items():
            path = os.path.join(self.dir.name, "missing.tsv") if text is None else self.write("r.tsv", text)
            with contextlib.redirect_stderr(io.StringIO()):
                got = bench_smoke.check_records(path, "s", [r"^http:", r"^pg_simple:"])
            self.assertNotEqual(got, [], why)

    def test_verify(self):
        head = "run\tsystem\tmode\tworkload\tthreads\treads\tscans\tscan_rows\twrites\tmismatches\tundecided\n"
        ok = self.write("v.tsv", head + "s\tpg\tdurable\tA\t1\t10\t0\t0\t10\t0\t3\n")
        self.assertEqual(bench_smoke.check_verify(ok), [])
        bad = self.write("w.tsv", head + "s\tpg\tdurable\tA\t1\t10\t0\t0\t10\t0\t0\n"
                         "s\tredis\tdurable\tA\t4\t10\t0\t0\t10\t2\t0\n")
        self.assertEqual(len(bench_smoke.check_verify(bad)), 1)
        self.assertNotEqual(bench_smoke.check_verify(self.write("e.tsv", head)), [])
        self.assertNotEqual(bench_smoke.check_verify(os.path.join(self.dir.name, "none")), [])

    def test_output(self):
        self.assertEqual(bench_smoke.check_output("PostgreSQL on disk: 1 MB\n", [r"PostgreSQL on disk"]), [])
        self.assertNotEqual(bench_smoke.check_output("(PostgreSQL arm skipped: refused)\n",
                                                     [r"PostgreSQL on disk"]), [])
        self.assertNotEqual(bench_smoke.check_output(
            "thread 'main' panicked at src/main.rs:1:1:\nboom\n", []), [])


class Run(unittest.TestCase):
    """main() over a stand-in for make: a step's status and its lines decide."""

    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.addCleanup(self.dir.cleanup)
        self.make = os.path.join(self.dir.name, "make")
        # Writes a beir line where asked to (RECORD_DIR, RECORD), exits
        # with STUB_STATUS, prints STUB_SAY.
        with open(self.make, "w", encoding="utf-8") as f:
            f.write("#!/bin/sh\n"
                    "dir=; run=\n"
                    "for a in \"$@\"; do case $a in RECORD_DIR=*) dir=${a#*=};; RECORD=*) run=${a#*=};; esac; done\n"
                    "if [ -n \"$STUB_WRITE\" ] && [ -n \"$dir\" ]; then\n"
                    "  printf 'run\\tcommit\\tmachine\\tdate\\tfamily\\tcell\\tmetric\\tvalue\\n' > \"$dir/beir.tsv\"\n"
                    "  for c in load match_bm25 near_the_graph near_sparse_splade; do\n"
                    "    printf '%s\\tabc\\tsmoke\\t2026-12-05\\tbeir\\tsynthetic:%s\\tndcg10\\t0.5\\n' \"$run\" $c >> \"$dir/beir.tsv\"\n"
                    "  done\n"
                    "fi\n"
                    "echo \"${STUB_SAY:-ran $*}\"\n"
                    "exit ${STUB_STATUS:-0}\n")
        os.chmod(self.make, os.stat(self.make).st_mode | stat.S_IEXEC)

    def main(self, *only, **env):
        out = os.path.join(self.dir.name, "out")
        old = dict(os.environ)
        os.environ.update(env)
        try:
            with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
                return bench_smoke.main(list(only) + ["--make", self.make, "--out", out])
        finally:
            os.environ.clear()
            os.environ.update(old)

    def test_a_step_that_exits_0_passes(self):
        self.assertEqual(self.main("sweep"), 0)

    def test_a_step_that_fails_fails(self):
        self.assertEqual(self.main("sweep", STUB_STATUS="2"), 1)

    def test_a_panic_fails(self):
        self.assertEqual(self.main("sweep", STUB_SAY="thread 'main' panicked at x.rs:1:1"), 1)

    def test_a_step_that_records_needs_its_lines(self):
        self.assertEqual(self.main("beir"), 1)
        self.assertEqual(self.main("beir", STUB_WRITE="1"), 0)

    def test_an_unknown_step_is_refused(self):
        with self.assertRaises(SystemExit):
            self.main("no-such-target")


class Synthetic(unittest.TestCase):
    def test_the_committed_dataset_is_its_generators(self):
        script = os.path.join(REPO, "crates", "fennec-bench", "beir", "synthetic.py")
        committed = os.path.join(REPO, "crates", "fennec-bench", "beir", "synthetic")
        with tempfile.TemporaryDirectory() as d:
            subprocess.run([sys.executable, "-I", script, d], check=True, capture_output=True)
            made = sorted(os.path.relpath(os.path.join(r, f), d)
                          for r, _, fs in os.walk(d) for f in fs)
            held = sorted(os.path.relpath(os.path.join(r, f), committed)
                          for r, _, fs in os.walk(committed) for f in fs)
            self.assertEqual(made, held)
            for name in made:
                with open(os.path.join(d, name), "rb") as a, open(os.path.join(committed, name), "rb") as b:
                    self.assertEqual(a.read(), b.read(), name)


if __name__ == "__main__":
    unittest.main()
