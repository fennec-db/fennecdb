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
import threading
import time
import unittest
from unittest import mock

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.dirname(HERE)
sys.path.insert(0, HERE)
import bench_smoke  # noqa: E402

HEAD = "run\tcommit\tmachine\tdate\tfamily\tcell\tmetric\tvalue\n"

# A container published on a host port its source names, in any of Docker's
# spellings -- `-p 55432:5432`, `--publish=0.0.0.0:55432:5432`, an argument
# `"55432:5432"` or `"127.0.0.1:55432:{port}"` -- where host port 0, or none
# (`127.0.0.1::5432`), is one Docker picks.
FIXED_PUBLISH = re.compile(
    r"(?:(?:-p|--publish)[ \t=]+[\"']?|\")"
    r"(?:(?:(?:\d{1,3}\.){3}\d{1,3}|localhost|\[[0-9A-Fa-f:.]*\]):)?"
    r"0*[1-9][0-9]{0,4}:(?:[0-9]{1,5}|\{[^}\"]*\})(?:/(?:tcp|udp))?(?=[\"'\s\\]|$)",
    re.M)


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

    def test_the_containers_a_step_names_are_those_its_bench_starts(self):
        """A name missing would be left up after a stop, holding its port."""
        by = {s.target: s for s in self.steps}
        ycsb = read("crates", "fennec-bench", "src", "bin", "ycsb.rs")
        self.assertIn('format!("fennecycsb-{name}")', ycsb)
        started = {"fennecycsb-" + n for n in re.findall(r'Container::start\("(\w+)"', ycsb)}
        self.assertEqual(set(by["ycsb"].containers), started)
        roundtrip = read("crates", "fennec-bench", "src", "bin", "roundtrip.rs")
        named = set(re.findall(r'const \w+: &str = "(fennecrt-[\w-]+)"', roundtrip))
        self.assertEqual(set(by["roundtrip-bench"].containers), named)

    def test_every_port_is_one_the_system_picks(self):
        """A fixed port, or one found free and handed over, can be another
        socket's on a shared runner (docs/design/conventions.md#ports): no
        bench publishes a container on a host port it names, in any of
        Docker's spellings, none reads a port off a listener of its own but
        `http::Held`, which keeps it, and PostgreSQL's address reaches each
        bench that dials it from `pgvector-up`'s server as Docker published
        it."""
        sources = {}
        for root, _, files in os.walk(os.path.join(REPO, "crates", "fennec-bench")):
            for f in files:
                if f.endswith((".rs", ".sh")):
                    sources[os.path.relpath(os.path.join(root, f), REPO)] = read(root, f)
        for path, text in sources.items():
            for fixed in (FIXED_PUBLISH.search(text),
                          re.search(r"127\.0\.0\.1:[1-9][0-9]*:[0-9]+", text)):
                self.assertIsNone(fixed, f"{path}: a fixed host port, {fixed and fixed.group(0)}")
            self.assertNotIn("free_port", text, path)
            # A port read off a listener and handed over is one found free
            # under another name; the tests' stand-in servers keep theirs.
            code = text.split("\n#[cfg(test)]\nmod tests {")[0]
            if path == os.path.join("crates", "fennec-bench", "src", "http.rs"):
                held = re.search(r"(?ms)^impl Held \{.*?^\}", code)
                code = code[:held.start()] + code[held.end():]
            self.assertFalse("local_addr" in code, f"{path}: a listener's port, outside http::Held")
            if "dbname=fennecbench" in text:
                self.assertIn('env::var("FENNECBENCH_PG")', text, path)
        for s in self.steps:
            if s.pg:
                recipe = re.search(r"(?ms)^%s:.*?(?=^\S|\Z)" % re.escape(s.target), self.makefile)
                self.assertIn("$(BENCH_PG) ", recipe.group(0), s.target)
        # Every target that says it needs `pgvector-up`'s server, the smoke's
        # or not, hands it on: FENNECBENCH_PG to a bench, FENNEC_TEST_PG_URL
        # to an example or a test.
        needing = re.findall(r"(?m)((?:^##.*\n)+)^([\w-]+):.*\n((?:^\t.*\n)*)", self.makefile)
        needing = [(t, r) for c, t, r in needing
                   if "pgvector-up" in c and not t.startswith("pgvector-")]
        self.assertIn("mirror-bench", [t for t, _ in needing])
        for target, recipe in needing:
            self.assertRegex(recipe, r"\$\(BENCH_PG\) |FENNEC_TEST_PG_URL=", target)

    def test_postgresql_comes_up_on_a_port_docker_picks(self):
        runner = bench_smoke.Runner("make", "/out")
        with mock.patch.object(bench_smoke.subprocess, "run",
                               return_value=subprocess.CompletedProcess([], 0, "", "")), \
                mock.patch.object(runner, "call", return_value=(0, "")) as call:
            self.assertEqual(runner.pg_up(), [])
        call.assert_called_once_with(["make", "-s", "pgvector-up", "PG_PORT=0"])
        self.assertTrue(runner.pg_ours)

    def test_the_images_run_by_tag_are_the_ones_the_texts_name(self):
        """The compared systems' images run by a tag, the published
        recipes', not a digest: each is in its bench, and the script's, the
        workflow's and the design file's texts name it; the rest by digest."""
        ycsb = read("crates", "fennec-bench", "src", "bin", "ycsb.rs")
        roundtrip = read("crates", "fennec-bench", "src", "bin", "roundtrip.rs")
        texts = (bench_smoke.__doc__, read(".github", "workflows", "bench-smoke.yml"),
                 read("docs", "design", "benchmarks.md"))
        for image, source in (("postgres:17", ycsb), ("mongo:8", ycsb), ("redis:7", ycsb),
                              ("postgres:17", roundtrip), ("alpine:3", self.makefile)):
            self.assertRegex(source, r'"%s"|FROM %s\\n' % (image, image), image)
            for text in texts:
                self.assertIn("`%s`" % image, text, image)
        self.assertRegex(self.makefile, r"(?m)^PG_IMAGE \?= \S+@sha256:[0-9a-f]{64}$")
        self.assertRegex(ycsb, r'const ALPINE: &str =\s*"alpine@sha256:[0-9a-f]{64}"')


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

    def test_quant_needs_each_mode_whole(self):
        """Its recipe's loop ends with the last mode's status: a mode that
        failed before it shows only as lines missing."""
        expect = {s.target: s for s in bench_smoke.steps("/out")}["quant-bench"].expect

        def mode(m, beams=3):
            return (f"{m:<5} build    0.2 s   heap      3 MB, of it the arena    1.1 MB\n"
                    + "".join(f"      ef {ef:3}   recall 0.99\n" for ef in (100, 200, 400)[:beams])
                    + "      g = one of 1, 4000 rows, ef 100   recall 0.99\n")
        whole = "".join(mode(m) for m in ("none", "int8", "bit"))
        self.assertEqual(bench_smoke.check_output(whole, expect), [])
        for cut in (mode("none", 2) + mode("int8") + mode("bit"),
                    mode("none") + mode("bit"),
                    "error: out of memory\n" * 2 + mode("bit")):
            self.assertNotEqual(bench_smoke.check_output(cut, expect), [], cut)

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

    def stub(self, name, body):
        path = os.path.join(self.dir.name, name)
        with open(path, "w", encoding="utf-8") as f:
            f.write("#!/bin/sh\n" + body)
        os.chmod(path, os.stat(path).st_mode | stat.S_IEXEC)
        return path

    def test_a_stopped_step_leaves_no_container(self):
        """A bench killed runs no `Drop`: what it started in Docker is
        removed by name, and after a step that ended 0, nothing is."""
        calls = os.path.join(self.dir.name, "docker.calls")
        docker = self.stub("docker", 'echo "$*" >> "%s"\n' % calls)
        out = os.path.join(self.dir.name, "out")
        s = bench_smoke.Step("ycsb", "ycsb", containers=["fennecycsb-pg", "fennecycsb-redis"])
        with contextlib.redirect_stdout(io.StringIO()):
            ran = bench_smoke.Runner(self.make, out, docker=docker)
            os.makedirs(out, exist_ok=True)
            ran.step(s)
            self.assertFalse(os.path.exists(calls), "a step that ended 0 removed something")

            runner = bench_smoke.Runner(self.stub("make", "exec sleep 60\n"), out, docker=docker)
            t = threading.Thread(target=runner.step, args=(s,))
            t.start()
            until = time.monotonic() + 30
            while runner.child is None and t.is_alive():
                self.assertLess(time.monotonic(), until, "the step never started")
                time.sleep(0.01)
            runner.stop()
            t.join(30)
            self.assertFalse(t.is_alive())
        with open(calls, encoding="utf-8") as f:
            said = f.read().splitlines()
        self.assertEqual(said, ["rm -f -v fennecycsb-pg fennecycsb-redis",
                                "volume rm -f fennecycsb-pg fennecycsb-redis"])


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


BROWSER_DIR = os.path.join(REPO, "crates", "fennec-bench", "browser")
sys.path.insert(0, BROWSER_DIR)
import serve  # noqa: E402
import speed  # noqa: E402


class BrowserSpeed(unittest.TestCase):
    """`browser-speed`'s harness (crates/fennec-bench/browser/speed.py): the
    cells the smoke asks of it are the ones it writes, a run's rows go under
    their own run id, a failed cell is recorded failed -- one store's
    refusal in its own cells alone -- and a short run's rows never reach the
    committed results; serve.py's `launch` reads a browser before starting
    it, and a harness stopped as the smoke stops a step stops its browser."""

    def test_the_cells_the_smoke_asks_for_are_the_ones_written(self):
        work = read("crates", "fennec-wasm", "workload.mjs")
        names = re.findall(r"^  \['\w+', '(\w+)', ", work, re.M)
        self.assertEqual(len(names), 7)
        written = set(names) | {f"{kind}_{s}" for kind in ("image", "restore") for s in speed.STORES}
        self.assertEqual(set(bench_smoke.BROWSER_CELLS), written)

    def test_each_restore_follows_its_own_image(self):
        steps = speed.plan("short", 2, (1, 3))
        self.assertEqual([s["id"] for s in steps], list(range(len(steps))))
        self.assertEqual([s["run"] for s in steps if s["kind"] == "speed"], [1, 2])
        tail = [(s["kind"], s.get("store"), s.get("mb"), s.get("run")) for s in steps if s["kind"] != "speed"]
        want = [(k, st, mb, r) for mb in (1, 3) for r in (1, 2)
                for k, st in (("image", None), ("restore", "idb"), ("restore", "opfs"))]
        self.assertEqual(tail, want + [("empty", None, None, None)])
        for s in steps:
            if s["kind"] == "restore":
                image = steps[s["image"]]
                self.assertEqual((image["kind"], image["mb"], image["run"]), ("image", s["mb"], s["run"]))

    def results(self, steps, failed=None):
        out = {}
        for s in steps:
            if s["id"] == failed:
                out[s["id"]] = {"error": {"name": "QuotaExceededError", "message": "the quota"}}
            elif s["kind"] == "speed":
                out[s["id"]] = {"result": {"cells": [["near", "1000x128", 0.25]]}}
            elif s["kind"] == "image":
                out[s["id"]] = {"result": {"kept": {"idb": {"ms": 14.0}, "opfs": {"ms": 7.5}}}}
            elif s["kind"] == "restore":
                out[s["id"]] = {"result": {"ms": 9.0}}
            else:
                out[s["id"]] = {"result": {}}
        return out

    def test_a_failed_cell_is_recorded_failed_with_its_error(self):
        steps = speed.plan("short", 1, (1,))
        failed = next(s["id"] for s in steps if s["kind"] == "restore" and s["store"] == "opfs")
        rows, errors = speed.rows_of("chrome_1.2", steps, self.results(steps, failed))
        cell = "chrome_1.2:restore_opfs:1_mb"
        self.assertIn((cell, "failed", "1"), rows[1])
        self.assertIn((cell, "error_QuotaExceededError", "1"), rows[1])
        self.assertNotIn((cell, "ms"), [(c, m) for c, m, _ in rows[1]])
        self.assertEqual(len(errors), 1)
        self.assertIn("the quota", errors[0])
        self.assertIn(("chrome_1.2:restore_idb:1_mb", "ms", "9.0"), rows[1])
        self.assertIn(("chrome_1.2:image_opfs:1_mb", "ms", "7.5"), rows[1])

    def answered(self, steps, image):
        """`steps` handed out by a Turn and answered as a page would, each
        image step with `image`: what was handed out, and the turn."""
        turn, handed = speed.Turn(steps), []
        with contextlib.redirect_stdout(io.StringIO()):
            while True:
                step = turn.posted("/next", {})
                if step["kind"] == "done":
                    return handed, turn
                handed.append((step["kind"], step.get("store")))
                result = {"speed": {"cells": [["near", "1000x128", 0.25]]}, "image": image,
                          "restore": {"ms": 9.0}}.get(step["kind"], {})
                turn.posted("/result", {"id": step["id"], "result": result})

    def test_one_stores_refusal_is_its_own_cells_alone(self):
        """A store that refused its image fails its own image cell, and its
        restore is failed `NoImage` without the page being handed it; the
        other store's image and restore are measured."""
        for refusing, keeping in (("idb", "opfs"), ("opfs", "idb")):
            refusal = {"name": "QuotaExceededError", "message": "the quota\n  at persist"}
            steps = speed.plan("short", 1, (3,))
            handed, turn = self.answered(steps, {"kept": {refusing: {"error": refusal}, keeping: {"ms": 7.5}}})
            self.assertEqual(handed, [("speed", None), ("image", None), ("restore", keeping), ("empty", None)])
            rows, errors = speed.rows_of("chrome_1.2", steps, turn.results)
            cell = "chrome_1.2:{}_{}:3_mb".format
            self.assertEqual(sorted(rows[1]), sorted([
                ("chrome_1.2:near:1000x128", "ms", "0.25"),
                (cell("image", refusing), "failed", "1"),
                (cell("image", refusing), "error_QuotaExceededError", "1"),
                (cell("image", keeping), "ms", "7.5"),
                (cell("restore", refusing), "failed", "1"),
                (cell("restore", refusing), "error_NoImage", "1"),
                (cell("restore", keeping), "ms", "9.0"),
            ]), refusing)
            self.assertEqual(len(errors), 2, errors)
            self.assertTrue(errors[0].startswith(cell("image", refusing) + ": QuotaExceededError: the quota"), errors)
            self.assertIn(f"no image was kept in {refusing}: QuotaExceededError: the quota", errors[1])

    def test_an_image_step_that_failed_whole_runs_no_restore(self):
        """An image step that never answered fails both stores' image cells
        with its error, and both restores `NoImage`, handed to no page."""
        steps = speed.plan("short", 1, (3,))
        turn = speed.Turn(steps)
        with contextlib.redirect_stdout(io.StringIO()):
            for _ in range(2):  # the speed step answered, the image step given up on
                step = turn.posted("/next", {})
                if step["kind"] == "speed":
                    turn.posted("/result", {"id": step["id"], "result": {"cells": []}})
            self.assertEqual(step["kind"], "image")
            turn.fail(step["id"], "NoAnswer", "no answer in 120 s")
        self.assertEqual(turn.posted("/next", {})["kind"], "empty")
        rows, errors = speed.rows_of("firefox_9", steps, turn.results)
        names = {(c.split(":")[1], m) for c, m, _ in rows[1] if m.startswith("error_")}
        self.assertEqual(names, {("image_idb", "error_NoAnswer"), ("image_opfs", "error_NoAnswer"),
                                 ("restore_idb", "error_NoImage"), ("restore_opfs", "error_NoImage")})
        self.assertEqual(len(errors), 4)

    def test_a_browser_is_read_before_it_is_launched(self):
        """`launch` reads every file of the browser's own directory before
        starting it, once a binary (docs/design/conventions.md#browsers),
        and passes over a directory that is not the browser's own."""
        with tempfile.TemporaryDirectory() as d:
            d = os.path.realpath(d)  # as `warm` names its files: macOS's /var is /private/var
            own = os.path.join(d, "chrome-linux64")
            os.makedirs(os.path.join(own, "locales"))
            files = {os.path.join(own, n) for n in ("chrome", "resources.pak", os.path.join("locales", "en-US.pak"))}
            for f in files:
                with open(f, "wb") as out:
                    out.write(b"x" * 3000)
            wrapper = os.path.join(d, "bin", "google-chrome")
            os.makedirs(os.path.dirname(wrapper))
            with open(wrapper, "w", encoding="utf-8") as out:
                out.write(f"#!/bin/sh\nexec {own}/chrome \"$@\"\n")
            for exe in (os.path.join(own, "chrome"), wrapper):
                os.chmod(exe, 0o755)
            order = []

            def recording(path, *args, **kwargs):
                order.append(("read", path))
                return open(path, *args, **kwargs)

            def popen(args, **_):
                order.append(("launch", args[0]))
                return mock.Mock()

            for exe, read in ((os.path.join(own, "chrome"), files), (wrapper, set())):
                order.clear()
                with mock.patch.object(serve, "open", recording, create=True), \
                        mock.patch.object(serve.subprocess, "Popen", popen), \
                        mock.patch.object(serve, "WARMED", set()), \
                        mock.patch.object(serve, "ends_on_signals"), \
                        mock.patch.dict(os.environ, {"CHROME": exe}):
                    serve.launch("http://localhost:1/", d, "chrome")
                    serve.launch("http://localhost:1/", d, "chrome")
                self.assertEqual({p for k, p in order if k == "read"}, read, exe)
                self.assertEqual(order[len(read):], [("launch", exe), ("launch", exe)], exe)

    def test_a_stopped_harness_stops_its_browser(self):
        """A harness stopped as bench_smoke.py stops a step -- SIGTERM to its
        process group -- stops the browser it launched in a session of its
        own, file-bench's (serve.py) and browser-speed's (speed.py's
        `run_browser`) alike: a stand-in that never answers stays up."""
        speed_turn = ("import sys, threading; sys.path.insert(0, sys.argv[1]); import serve, speed\n"
                      "server = serve.Bound(('127.0.0.1', 0), serve.Handler)\n"
                      "threading.Thread(target=server.serve_forever, daemon=True).start()\n"
                      "origin = 'http://localhost:%d' % server.server_address[1]\n"
                      "speed.run_browser(server, origin, 'chrome', speed.plan('short', 1, (1,)), 300)\n")
        for name, args in (("serve.py", [sys.executable, os.path.join(BROWSER_DIR, "serve.py")]),
                           ("speed.py", [sys.executable, "-c", speed_turn, BROWSER_DIR])):
            with tempfile.TemporaryDirectory() as d:
                said = os.path.join(d, "pid")
                standin = os.path.join(d, "chrome")
                with open(standin, "w", encoding="utf-8") as f:
                    f.write(f"#!/bin/sh\necho $$ > {said}.part && mv {said}.part {said}\nexec sleep 3017\n")
                os.chmod(standin, 0o755)
                runner = bench_smoke.Runner("make", d)
                env = {"CHROME": standin, "BROWSER": "chrome"}
                with contextlib.redirect_stdout(io.StringIO()):
                    t = threading.Thread(target=runner.call, args=(args,), kwargs={"env": env})
                    t.start()
                    until = time.monotonic() + 60
                    while not os.path.exists(said):
                        self.assertTrue(t.is_alive(), f"{name} ended before launching")
                        self.assertLess(time.monotonic(), until, f"{name} never launched its browser")
                        time.sleep(0.01)
                    with open(said, encoding="utf-8") as f:
                        pid = int(f.read())
                    runner.stop()
                    t.join(60)
                self.assertFalse(t.is_alive(), name)
                left = subprocess.run(["ps", "-o", "command=", "-p", str(pid)], capture_output=True, text=True)
                if left.stdout.strip() == "sleep 3017":
                    os.kill(pid, 9)  # ours, outliving its harness
                    self.fail(f"{name} stopped, its browser (pid {pid}) left running")

    def test_each_run_is_its_own_run_id(self):
        steps = speed.plan("short", 3, (1,))
        rows, _ = speed.rows_of("firefox_9", steps, self.results(steps))
        with tempfile.TemporaryDirectory() as d, contextlib.redirect_stdout(io.StringIO()):
            speed.record(rows, "b", d)
            lines = [line.split("\t") for line in read(d, "browser.tsv").splitlines()]
        self.assertEqual(lines[0], HEAD.strip().split("\t"))
        runs = {f[0] for f in lines[1:]}
        self.assertEqual(runs, {"b-1", "b-2", "b-3"})
        for run in runs:
            cells = {f[5] for f in lines[1:] if f[0] == run}
            self.assertEqual(len(cells), 5, run)  # near, two images, two restores
        with tempfile.TemporaryDirectory() as d, contextlib.redirect_stdout(io.StringIO()):
            speed.record(speed.rows_of("firefox_9", speed.plan("short", 1, (1,)),
                                       self.results(speed.plan("short", 1, (1,))))[0], "s", d)
            self.assertEqual({f.split("\t")[0] for f in read(d, "browser.tsv").splitlines()[1:]}, {"s"})

    def test_a_short_run_never_records_into_the_committed_results(self):
        for argv in (["--short", "--record", "x"], ["--short", "--record", "x", "--results", speed.RESULTS]):
            with self.assertRaises(SystemExit) as e:
                speed.main(argv)
            self.assertIn("committed results", str(e.exception.code), argv)

    def test_the_full_run_asks_for_its_label_first(self):
        """The tree's results take a line only under a label site/build.py's
        MACHINES lists, and bench_record.py is handed the rows after every
        cell is measured: without one the full run is refused before its
        load check -- which `--quiet-load=-1` fails for every run that
        reaches it -- by default and where --results names the tree's; a
        listed label, or rows going elsewhere, reach the load check."""
        def refusal(machine, *argv):
            env = {k: v for k, v in os.environ.items() if k != "FENNEC_BENCH_MACHINE"}
            if machine is not None:
                env["FENNEC_BENCH_MACHINE"] = machine
            with mock.patch.dict(os.environ, env, clear=True), self.assertRaises(SystemExit) as e:
                speed.main(["--quiet-load=-1", *argv])
            return str(e.exception.code)

        listed = sorted(speed.bench_record.machines())
        self.assertIn("m1-air", listed)
        with tempfile.TemporaryDirectory() as d:
            link = os.path.join(d, "results")
            os.symlink(speed.RESULTS, link)
            for machine in (None, "", "some-laptop"):
                for argv in ([], ["--results", speed.RESULTS], ["--results", link]):
                    said = refusal(machine, *argv)
                    self.assertIn("set FENNEC_BENCH_MACHINE to a label", said, (machine, argv))
                    self.assertIn(f"MACHINES lists ({', '.join(listed)})", said)
                    self.assertIn("No browser was started", said)
                self.assertIn("the one-minute load is", refusal(machine, "--results", d), machine)
            self.assertIn("the one-minute load is", refusal("m1-air"))
            self.assertEqual(os.listdir(d), ["results"])


if __name__ == "__main__":
    unittest.main()
