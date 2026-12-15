#!/usr/bin/env python3
"""tools/s3_compat.py's choice of tests and its reading of libtest, no store.

    python3 tools/test_s3_compat.py
"""

import contextlib
import importlib.util
import io
import os
import subprocess
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
spec = importlib.util.spec_from_file_location("s3_compat", os.path.join(HERE, "s3_compat.py"))
sc = importlib.util.module_from_spec(spec)
spec.loader.exec_module(sc)

FILE = """\
fn store() -> Store {
    Store::StandIn(stand_in())
}

/// Against a real store where one is named.
#[test]
fn round_trip() {
    let s = store();
    assert!(s.keys().is_empty());
}

#[test]
fn hung() {
    let s = stand_in();
    s.fault(Fault { hang: true });
}

#[test]
#[ignore = "needs a store"]
fn ignored_but_real() {
    let b = store();
    let _ = b;
}

#[test]
fn says_store_in_a_comment_only() {
    // store() is not taken here
    let s = stand_in();
}

#[test]
fn returns_a_result() -> std::io::Result<()> {
    let s = store();
    Ok(())
}

#[test]
fn a_url_before_store_on_its_line() {
    let (url, s) = ("s3://bucket/prefix", store());
}
"""

OUTPUT = """\
running 4 tests
test bucket_home::lost_line_refuses_reads ... ok
listening on: http://127.0.0.1:5000
test bucket_home::restore_after_kill ... FAILED
test bucket_home::handover_loses_nothing ... ignored, needs a store
test bucket_home::other ... ok

failures:
"""


class Choice(unittest.TestCase):
    def test_the_tests_taking_store(self):
        self.assertEqual(
            sc.real_store_tests(FILE, False),
            ["round_trip", "ignored_but_real", "returns_a_result", "a_url_before_store_on_its_line"],
        )

    def test_every_test_of_a_real_stores_file(self):
        self.assertEqual(
            sc.real_store_tests(FILE, True),
            [
                "round_trip",
                "hung",
                "ignored_but_real",
                "says_store_in_a_comment_only",
                "returns_a_result",
                "a_url_before_store_on_its_line",
            ],
        )

    def test_a_helper_is_no_test(self):
        self.assertNotIn("store", sc.real_store_tests(FILE, True))

    def test_the_repositorys_files_each_name_tests(self):
        names = {n for _, _, ns, _ in sc.plan() for n in ns}
        for n in [
            "store::every_call_against_a_real_store",
            "bucket_home::restore_after_kill",
            "archive_verify_restore_prune_over_a_bucket",
            "the_shell_archives_a_nodes_tenants_into_a_bucket",
            "a_root_given_another_node_is_refused_until_told_it_moved",
        ]:
            self.assertIn(n, names)
        # A test needing a fault of the stand-in's is never a real store's.
        self.assertNotIn("bucket_home::holder_cut_off_stops_writing", names)
        self.assertNotIn("store_ignoring_if_none_match_is_refused", names)


class Tls(unittest.TestCase):
    """Every suite reaches an https:// store: built with TLS, by its own
    defaults or by the features the script names, and the build and the run
    name the same. fennec-bucket's store tests were built without it, and
    failed against R2 and S3 without asking them."""

    def test_every_suite_is_built_with_tls(self):
        for package, _, _, features in sc.plan():
            self.assertTrue(
                "tls" in features or "tls" in sc.defaults(package),
                f"{package}: built without tls, it refuses every https:// store",
            )

    def test_fennec_buckets_store_tests_name_the_feature(self):
        bucket = [p for p in sc.plan() if p[0] == "fennec-bucket"]
        self.assertEqual(len(bucket), 1)
        self.assertNotIn("tls", sc.defaults("fennec-bucket"))
        self.assertIn("tls", bucket[0][3])

    def test_the_build_and_the_run_name_the_same_features(self):
        seen = []
        run = sc.subprocess.run
        sc.subprocess.run = lambda cmd, *a, **k: (seen.append(cmd), subprocess.CompletedProcess(cmd, 0, ""))[1]
        # The run's failures, of tests that never ran, go to no job's
        # summary: the step running this file is in one.
        names = ("FENNEC_BUCKET_URL", "GITHUB_ACTIONS", "GITHUB_STEP_SUMMARY")
        kept = {k: os.environ.pop(k, None) for k in names}
        os.environ["FENNEC_BUCKET_URL"] = "s3://b/p"
        try:
            with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
                sc.main(["--build"])
                sc.main([])
        finally:
            sc.subprocess.run = run
            os.environ.pop("FENNEC_BUCKET_URL", None)
            for k, v in kept.items():
                if v is not None:
                    os.environ[k] = v
        built = [c for c in seen if "--no-run" in c]
        ran = [c for c in seen if "--" in c and "--no-run" not in c]
        self.assertEqual(len(built), len(sc.SUITES))
        self.assertEqual(len(ran), len(sc.SUITES))
        for b, r in zip(built, ran):
            self.assertEqual(b[: b.index("--no-run")], r[: r.index("--")])
        bucket = next(c for c in built if "fennec-bucket" in c)
        self.assertEqual(bucket[bucket.index("--features") + 1], "tls")


class Reading(unittest.TestCase):
    def test_results(self):
        self.assertEqual(
            sc.results(OUTPUT),
            {
                "bucket_home::lost_line_refuses_reads": "ok",
                "bucket_home::restore_after_kill": "FAILED",
                "bucket_home::handover_loses_nothing": "ignored",
                "bucket_home::other": "ok",
            },
        )

    def test_each_failure_and_each_test_missing_is_named(self):
        expected = [
            "bucket_home::lost_line_refuses_reads",
            "bucket_home::restore_after_kill",
            "bucket_home::handover_loses_nothing",
            "bucket_home::renamed",
        ]
        self.assertEqual(
            sc.verdict(expected, sc.results(OUTPUT)),
            [
                ("bucket_home::restore_after_kill", "FAILED"),
                ("bucket_home::handover_loses_nothing", "ignored"),
                ("bucket_home::renamed", "did not run"),
            ],
        )

    def test_a_build_that_failed_names_every_test(self):
        self.assertEqual(sc.verdict(["a", "b"], sc.results("error[E0425]\n")), [("a", "did not run"), ("b", "did not run")])


class Annotation(unittest.TestCase):
    def test_a_name_with_colons_stays_in_the_title(self):
        self.assertEqual(
            sc.escaped("s3-compat bucket_home::x, 100%", property=True),
            "s3-compat bucket_home%3A%3Ax%2C 100%25",
        )
        self.assertEqual(sc.escaped("a::b\nc"), "a::b%0Ac")


class Build(unittest.TestCase):
    def test_a_build_that_failed_names_each_of_its_tests(self):
        # The job builds before the run, in a step of its own: a build that
        # fails there names the tests it held, as the run would have.
        kept = {k: os.environ.get(k) for k in ("GITHUB_ACTIONS", "GITHUB_STEP_SUMMARY")}
        run = sc.subprocess.run
        with tempfile.TemporaryDirectory() as d:
            summary = os.path.join(d, "summary.md")
            os.environ["GITHUB_ACTIONS"] = "true"
            os.environ["GITHUB_STEP_SUMMARY"] = summary
            sc.subprocess.run = lambda *a, **k: subprocess.CompletedProcess(a, 101)
            out = io.StringIO()
            try:
                with contextlib.redirect_stdout(out):
                    self.assertEqual(sc.main(["--build"]), 1)
            finally:
                sc.subprocess.run = run
                for k, v in kept.items():
                    if v is None:
                        os.environ.pop(k, None)
                    else:
                        os.environ[k] = v
            with open(summary, encoding="utf-8") as f:
                table = f.read()
        first = sc.plan()[0][2]
        self.assertTrue(first)
        for name in first:
            self.assertIn(f"::error title={sc.escaped(f's3-compat {name}', property=True)}::", out.getvalue())
            self.assertIn(f"| `{name}` | did not build |", table)


class Refusal(unittest.TestCase):
    def test_no_store_named_is_refused(self):
        kept = os.environ.pop("FENNEC_BUCKET_URL", None)
        try:
            self.assertEqual(sc.main([]), 2)
        finally:
            if kept is not None:
                os.environ["FENNEC_BUCKET_URL"] = kept


if __name__ == "__main__":
    unittest.main()
