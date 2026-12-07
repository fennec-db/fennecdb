#!/usr/bin/env python3
"""tools/ci_flakes.py over recorded `gh` answers, no network.

    python3 tools/test_ci_flakes.py
"""

import importlib.util
import json
import os
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
spec = importlib.util.spec_from_file_location("ci_flakes", os.path.join(HERE, "ci_flakes.py"))
cf = importlib.util.module_from_spec(spec)
spec.loader.exec_module(cf)

REPO = "o/r"


def run(id, event, branch, sha, at, conclusion="failure", title="t"):
    return {"databaseId": id, "conclusion": conclusion, "status": "completed", "headSha": sha,
            "headBranch": branch, "createdAt": at, "event": event, "displayTitle": title}


_ids = iter(range(1000, 10**6))


def job(name, conclusion, step=None, step_conclusion="failure", id=None):
    steps = [{"name": "Set up job", "conclusion": "success"}]
    if step:
        steps.append({"name": step, "conclusion": step_conclusion})
    return {"databaseId": id or next(_ids), "name": name, "conclusion": conclusion, "steps": steps}


LIMIT = "The job has exceeded the maximum execution time of 10m0s"
NO_RUNNER = "The job was not acquired by Runner of type hosted even after multiple attempts"
OUTSIDE = "The run was canceled by @someone."


class Recorded:
    """Stands in for cf.gh and cf.gh_lines: answers recorded per request."""

    def __init__(self, runs=None, jobs=None, commits=None, notes=None):
        self.runs, self.jobs, self.commits = runs or {}, jobs or {}, commits or {}
        # job id -> the messages of its check run's annotations; a missing id is a refused call
        self.notes, self.calls = notes or {}, []

    def gh(self, *args):
        self.calls.append(args)
        if args[0] == "api" and args[1].endswith("/annotations"):
            jid = int(args[1].split("/")[-2])
            if jid not in self.notes:
                raise RuntimeError("HTTP 404")
            return [{"message": m, "annotation_level": "failure"} for m in self.notes[jid]]
        if args[0] == "run" and args[1] == "list":
            return self.runs.get(args[args.index("--event") + 1], [])
        if args[0] == "run" and args[1] == "view":
            return {"jobs": self.jobs[int(args[2])]}
        raise AssertionError(args)

    def gh_lines(self, *args):
        sha = args[1].rsplit("/", 1)[1]
        if sha not in self.commits:
            raise RuntimeError("gone")
        parent, files = self.commits[sha]
        if args[-1] == ".parents[0]":
            return [{"sha": parent}]
        return [{"filename": f, "sha": b} for f, b in files.items()]


class Case(unittest.TestCase):
    def setUp(self):
        self.saved = (cf.gh, cf.gh_lines)
        cf._commits.clear()
        cf._kinds.clear()
        cf.jobs_of.__defaults__[0].clear()

    def tearDown(self):
        cf.gh, cf.gh_lines = self.saved

    def use(self, rec):
        cf.gh, cf.gh_lines = rec.gh, rec.gh_lines

    def test_infra_names_not_substrings(self):
        for step in ("Set up job", "Complete job", "Post Run actions/checkout@abc", "Run actions/cache@abc",
                     "Run actions/upload-artifact@abc", "(no step: job-level startup_failure)"):
            self.assertTrue(cf.INFRA.match(step), step)
        for step in ("Both sync runners ran every scenario", "Run cargo test", "Check the cache key",
                     "Upload test reports to the server", "Run make test"):
            self.assertFalse(cf.INFRA.match(step), step)

    def test_every_conclusion_but_success_skipped_cancelled(self):
        jobs = [job("a", "success"), job("b", "skipped"), job("c", "cancelled"),
                job("d", "timed_out", "Run make test", "cancelled"),
                job("e", "startup_failure"), job("f", "failure", "Build")]
        self.use(Recorded(jobs={1: jobs}, notes={jobs[2]["databaseId"]: [OUTSIDE]}))
        got = dict(cf.failed_jobs(REPO, 1))
        self.assertEqual(sorted(got), ["d", "e", "f"])
        self.assertEqual(got["f"], "Build")
        self.assertTrue(got["e"].startswith("(no step"))

    def test_owns(self):
        self.assertTrue(cf.owns("clippy", "crates/fennec-core/src/lib.rs"))
        self.assertFalse(cf.owns("clippy", "crates/fennec-core/README.md"))
        self.assertFalse(cf.owns("clippy", "Cargo.lock"))
        self.assertFalse(cf.owns("clippy", "docs/design/x.rs"))
        self.assertFalse(cf.owns("clippy", "integrations/go/a.go"))
        self.assertTrue(cf.owns("mobile (Swift, iOS, XCFramework)", "integrations/swift/A.swift"))
        self.assertFalse(cf.owns("mobile (Swift, iOS, XCFramework)", "web/fennec.js"))
        self.assertTrue(cf.owns("deploy (systemd units)", "deploy/x.service"))
        self.assertTrue(cf.owns("fmt", ".github/workflows/ci.yml"))

    def merge_group(self, base_b, files_a, files_b):
        runs = {"push": [], "merge_group": [
            run(2, "merge_group", "gh-readonly-queue/main/pr-7-aaa", "bbb", "2026-11-02T00:00:00Z", "success"),
            run(1, "merge_group", "gh-readonly-queue/main/pr-7-aaa", "aaa", "2026-11-01T00:00:00Z")]}
        jobs = {1: [job("clippy", "failure", "Run cargo clippy")], 2: [job("clippy", "success")]}
        cf._commits.clear()
        self.use(Recorded(runs, jobs, {"aaa": ("base1", files_a), "bbb": (base_b, files_b)}))
        return cf.ledger(REPO, 10)[1]

    def test_merge_group_same_blobs_is_unfixed(self):
        rows = self.merge_group("base1", {"crates/a.rs": "1"}, {"crates/a.rs": "1"})
        self.assertEqual(rows[0]["verdict"], "unfixed")

    def test_merge_group_changed_source_is_fixed(self):
        rows = self.merge_group("base1", {"crates/a.rs": "1"}, {"crates/a.rs": "2"})
        self.assertEqual(rows[0]["verdict"], "fixed")

    def test_merge_group_docs_only_change_is_unfixed(self):
        rows = self.merge_group("base1", {"crates/a.rs": "1", "README.md": "1"}, {"crates/a.rs": "1", "README.md": "2"})
        self.assertEqual(rows[0]["verdict"], "unfixed")

    def test_merge_group_base_drift_is_not_credited(self):
        rows = self.merge_group("base2", {"crates/a.rs": "1"}, {"crates/a.rs": "9"})
        self.assertEqual(rows[0]["verdict"], "unfixed")
        rows = self.merge_group("base2", {"crates/a.rs": "1"}, {"crates/a.rs": "9", "crates/b.rs": "1"})
        self.assertEqual(rows[0]["verdict"], "fixed")

    def test_merge_group_without_a_later_run_is_open(self):
        runs = {"push": [], "merge_group": [run(1, "merge_group", "gh-readonly-queue/main/pr-7-aaa", "aaa", "2026-11-01T00:00:00Z")]}
        self.use(Recorded(runs, {1: [job("fmt", "failure", "Run cargo fmt")]}, {"aaa": ("b", {})}))
        self.assertEqual(cf.ledger(REPO, 10)[1][0]["verdict"], "open")

    def push(self, later_files):
        runs = {"merge_group": [], "push": [
            run(2, "push", "main", "bbb", "2026-11-02T00:00:00Z", "success"),
            run(1, "push", "main", "aaa", "2026-11-01T00:00:00Z")]}
        jobs = {1: [job("test (ubuntu-latest)", "timed_out", "Run make test", "cancelled")],
                2: [job("test (ubuntu-latest)", "success")]}
        self.use(Recorded(runs, jobs, {"aaa": ("p", {"crates/a.rs": "1"}), "bbb": ("aaa", later_files)}))
        return cf.ledger(REPO, 10)[1]

    def test_push_timed_out_counts_and_a_shared_unowned_file_does_not_fix(self):
        rows = self.push({"Cargo.lock": "2", "site/content/docs/a.md": "2"})
        self.assertEqual(len(rows), 1)
        self.assertEqual(rows[0]["verdict"], "unfixed")

    def test_push_source_change_fixes(self):
        self.assertEqual(self.push({"crates/b.rs": "2"})[0]["verdict"], "fixed")

    def test_scheduled_run_on_main_is_in_the_ledger(self):
        """main's push run is gone for most commits: its schedule run is the
        view of main, a failure of it listed and a later pass of it counted."""
        runs = {"merge_group": [], "push": [], "schedule": [
            run(2, "schedule", "main", "bbb", "2026-11-02T00:00:00Z", "success"),
            run(1, "schedule", "main", "aaa", "2026-11-01T00:00:00Z")]}
        jobs = {1: [job("test (ubuntu-latest)", "failure", "Run make test")],
                2: [job("test (ubuntu-latest)", "success")]}
        self.use(Recorded(runs, jobs, {"aaa": ("p", {"crates/a.rs": "1"}), "bbb": ("aaa", {"crates/b.rs": "2"})}))
        rows = cf.ledger(REPO, 10)[1]
        self.assertEqual([(r["event"], r["verdict"]) for r in rows], [("schedule", "fixed")])

    def test_over_300_files_read_from_json_lines(self):
        """gh prints one object a line however many pages: 650 files parse."""
        class R:
            returncode = 0
            stdout = "\n".join(json.dumps({"filename": f"f{i}", "sha": str(i)}) for i in range(650)) + "\n"
        import subprocess
        saved = subprocess.run
        subprocess.run = lambda *a, **k: R()
        try:
            self.assertEqual(len(cf.gh_lines("api", "x", "--paginate", "-q", ".files[]")), 650)
        finally:
            subprocess.run = saved

    # --- a run the lander cancelled after a job in it failed ---

    def cancelled_group(self, base_b, files_a, files_b, later_conclusion="success", later_jobs=None):
        """pr-7's first group failed `clippy` and was then cancelled; its second passed (or not)."""
        runs = {"push": [], "merge_group": [
            run(2, "merge_group", "gh-readonly-queue/main/pr-7-aaa", "bbb", "2026-11-02T00:00:00Z", later_conclusion),
            run(1, "merge_group", "gh-readonly-queue/main/pr-7-aaa", "aaa", "2026-11-01T00:00:00Z", "cancelled")]}
        jobs = {1: [job("clippy", "failure", "Run cargo clippy"), job("fmt", "cancelled", "Run cargo fmt", "cancelled")],
                2: later_jobs or [job("clippy", "success")]}
        cf._commits.clear()
        self.use(Recorded(runs, jobs, {"aaa": ("base1", files_a), "bbb": (base_b, files_b)},
                          {jobs[1][1]["databaseId"]: [OUTSIDE]}))
        return cf.ledger(REPO, 10)

    def test_cancelled_group_with_a_failed_job_is_listed_and_fixed_by_a_changed_file(self):
        window, rows, _ = self.cancelled_group("base1", {"crates/a.rs": "1"}, {"crates/a.rs": "2"})
        self.assertEqual([r["databaseId"] for r in window], [2, 1])
        # only the failed job: the cancelled `fmt` is no failure
        self.assertEqual([(r["job"], r["verdict"], r["cancelled"]) for r in rows], [("clippy", "fixed", True)])

    def test_cancelled_group_passing_unchanged_is_unfixed(self):
        rows = self.cancelled_group("base1", {"crates/a.rs": "1"}, {"crates/a.rs": "1"})[1]
        self.assertEqual([r["verdict"] for r in rows], ["unfixed"])

    def test_cancelled_group_without_a_later_run_is_open(self):
        runs = {"push": [], "merge_group": [run(1, "merge_group", "gh-readonly-queue/main/pr-7-aaa", "aaa", "2026-11-01T00:00:00Z", "cancelled")]}
        self.use(Recorded(runs, {1: [job("fmt", "failure", "Run cargo fmt")]}, {"aaa": ("b", {})}))
        self.assertEqual(cf.ledger(REPO, 10)[1][0]["verdict"], "open")

    def test_cancelled_run_without_a_failed_job_is_not_in_the_window(self):
        runs = {"push": [], "merge_group": [
            run(3, "merge_group", "gh-readonly-queue/main/pr-8-ccc", "ccc", "2026-11-03T00:00:00Z", "success"),
            run(2, "merge_group", "gh-readonly-queue/main/pr-7-bbb", "bbb", "2026-11-02T00:00:00Z", "cancelled"),
            run(1, "merge_group", "gh-readonly-queue/main/pr-7-aaa", "aaa", "2026-11-01T00:00:00Z", "success")]}
        jobs = {1: [job("clippy", "success")], 2: [job("clippy", "success"), job("fmt", "cancelled")],
                3: [job("clippy", "success")]}
        self.use(Recorded(runs, jobs))
        window, rows, _ = cf.ledger(REPO, 10)
        self.assertEqual([r["databaseId"] for r in window], [3, 1])
        self.assertEqual(rows, [])
        # and it takes no place of the window's n: n=2 reads past it
        self.assertEqual([r["databaseId"] for r in cf.ledger(REPO, 2)[0]], [3, 1])

    def test_cancelled_run_without_a_failed_job_is_not_a_pass(self):
        """A failure whose only later run is cancelled with no job failed stays open."""
        runs = {"push": [], "merge_group": [
            run(2, "merge_group", "gh-readonly-queue/main/pr-7-aaa", "bbb", "2026-11-02T00:00:00Z", "cancelled"),
            run(1, "merge_group", "gh-readonly-queue/main/pr-7-aaa", "aaa", "2026-11-01T00:00:00Z", "failure")]}
        jobs = {1: [job("clippy", "failure", "Run cargo clippy")], 2: [job("clippy", "success")]}
        self.use(Recorded(runs, jobs, {"aaa": ("b", {"crates/a.rs": "1"}), "bbb": ("b", {"crates/a.rs": "2"})}))
        self.assertEqual(cf.ledger(REPO, 10)[1][0]["verdict"], "open")

    def test_later_run_cancelled_with_the_failed_job_is_not_a_pass(self):
        rows = self.cancelled_group("base1", {"crates/a.rs": "1"}, {"crates/a.rs": "2"},
                                    "cancelled", [job("clippy", "failure", "Run cargo clippy")])[1]
        # both runs failed clippy, and the later one has nothing after it
        self.assertEqual([(r["run"], r["verdict"]) for r in rows], [(2, "open"), (1, "open")])

    def test_later_run_cancelled_after_the_job_passed_is_a_pass_for_that_job(self):
        """`passed_job` reads the job's own conclusion: clippy succeeded before the
        lander cancelled the run over another job, so clippy did pass."""
        rows = self.cancelled_group("base1", {"crates/a.rs": "1"}, {"crates/a.rs": "2"},
                                    "cancelled", [job("clippy", "success"), job("fmt", "failure", "Run cargo fmt")])[1]
        self.assertEqual([(r["job"], r["verdict"]) for r in rows if r["run"] == 1], [("clippy", "fixed")])

    def test_window_stops_at_n_and_reads_no_older_cancelled_run(self):
        runs = {"push": [], "merge_group": [
            run(3, "merge_group", "gh-readonly-queue/main/pr-8-ccc", "ccc", "2026-11-03T00:00:00Z", "success"),
            run(2, "merge_group", "gh-readonly-queue/main/pr-7-bbb", "bbb", "2026-11-02T00:00:00Z", "success"),
            run(1, "merge_group", "gh-readonly-queue/main/pr-7-aaa", "aaa", "2026-11-01T00:00:00Z", "cancelled")]}
        self.use(Recorded(runs, {}))  # a `run view` of run 1 would be a KeyError
        self.assertEqual([r["databaseId"] for r in cf.ledger(REPO, 2)[0]], [3, 2])

    # --- what a cancelled job is, by its check run's annotations ---

    def cancelled_jobs(self, event="merge_group", notes=None, run_conclusion="cancelled"):
        """One run holding a job per annotation; returns (recorded, ids by name)."""
        names = {"hung": [LIMIT, "The operation was canceled."], "never": [NO_RUNNER],
                 "outside": [OUTSIDE, "The operation was canceled."]}
        jobs = [job(n, "cancelled", "Run make test" if n == "hung" else None, "cancelled") for n in names]
        branch = "gh-readonly-queue/main/pr-7-aaa" if event == "merge_group" else "main"
        runs = {"push": [], "merge_group": [], event: [run(1, event, branch, "aaa", "2026-11-01T00:00:00Z", run_conclusion)]}
        ids = {j["name"]: j["databaseId"] for j in jobs}
        rec = Recorded(runs, {1: jobs}, {"aaa": ("b", {"crates/a.rs": "1"})},
                       {ids[n]: m for n, m in names.items()} if notes is None else notes(ids))
        self.use(rec)
        return rec, ids

    def test_a_job_over_its_time_limit_is_a_row_judged_by_the_rules(self):
        rec, ids = self.cancelled_jobs()
        window, rows, notes = cf.ledger(REPO, 10)
        self.assertEqual([r["databaseId"] for r in window], [1])
        self.assertEqual([(r["job"], r["step"], r["limit"], r["verdict"]) for r in rows],
                         [("hung", "Run make test", True, "open")])

    def test_a_job_over_its_limit_is_fixed_by_a_later_pass_with_a_source_change(self):
        runs = {"push": [], "merge_group": [
            run(2, "merge_group", "gh-readonly-queue/main/pr-7-aaa", "bbb", "2026-11-02T00:00:00Z", "success"),
            run(1, "merge_group", "gh-readonly-queue/main/pr-7-aaa", "aaa", "2026-11-01T00:00:00Z", "cancelled")]}
        hung = job("clippy", "cancelled", "Run cargo clippy", "cancelled")
        self.use(Recorded(runs, {1: [hung], 2: [job("clippy", "success")]},
                          {"aaa": ("b", {"crates/a.rs": "1"}), "bbb": ("b", {"crates/a.rs": "1"})},
                          {hung["databaseId"]: [LIMIT]}))
        rows = cf.ledger(REPO, 10)[1]
        self.assertEqual([(r["verdict"], r["limit"]) for r in rows], [("unfixed", True)])

    def test_a_job_never_given_a_runner_is_counted_on_its_own_and_is_no_row(self):
        self.cancelled_jobs()
        notes = cf.ledger(REPO, 10)[2]
        self.assertEqual([(x["job"], x["kind"]) for x in notes], [("never", "no runner")])

    def test_a_job_cancelled_from_outside_is_nothing(self):
        self.cancelled_jobs()
        rows, notes = cf.ledger(REPO, 10)[1:]
        self.assertNotIn("outside", [r["job"] for r in rows] + [x["job"] for x in notes])

    def test_a_cancelled_job_whose_annotations_cannot_be_read_is_unread_not_a_failure(self):
        self.cancelled_jobs(notes=lambda ids: {})
        window, rows, notes = cf.ledger(REPO, 10)
        # nothing says any of them failed: the run is not in the window at all
        self.assertEqual((window, rows), ([], []))
        # but a run that did fail and holds such a job says so
        runs = {"push": [], "merge_group": [run(1, "merge_group", "gh-readonly-queue/main/pr-7-aaa", "aaa", "2026-11-01T00:00:00Z")]}
        gone = job("old", "cancelled", None, "cancelled")
        cf.jobs_of.__defaults__[0].clear()
        self.use(Recorded(runs, {1: [job("fmt", "failure", "Run cargo fmt"), gone]}, {"aaa": ("b", {})}))
        notes = cf.ledger(REPO, 10)[2]
        self.assertEqual([(x["job"], x["kind"]) for x in notes], [("old", "unread")])

    def test_annotations_are_read_for_cancelled_jobs_of_runs_that_did_not_succeed_only(self):
        runs = {"push": [], "merge_group": [
            run(2, "merge_group", "gh-readonly-queue/main/pr-8-bbb", "bbb", "2026-11-02T00:00:00Z", "success"),
            run(1, "merge_group", "gh-readonly-queue/main/pr-7-aaa", "aaa", "2026-11-01T00:00:00Z", "failure")]}
        a, b, c = job("a", "cancelled"), job("b", "cancelled"), job("c", "failure", "Run cargo fmt")
        rec = Recorded(runs, {2: [a], 1: [b, c]}, {"aaa": ("b", {})}, {b["databaseId"]: [OUTSIDE]})
        self.use(rec)
        cf.ledger(REPO, 10)
        asked = [x[1] for x in rec.calls if x[0] == "api"]
        self.assertEqual(asked, [f"repos/{REPO}/check-runs/{b['databaseId']}/annotations"])

    def test_the_summary_says_the_runnerless_jobs_and_the_unread_ones_on_lines_of_their_own(self):
        import contextlib
        import io
        import sys
        runs = {"push": [], "merge_group": [run(1, "merge_group", "gh-readonly-queue/main/pr-7-aaa", "aaa", "2026-11-01T00:00:00Z")]}
        never, gone = job("mobile", "cancelled", None, "cancelled"), job("old", "cancelled")
        hung = job("windows (http)", "cancelled", "Run make test", "cancelled")
        self.use(Recorded(runs, {1: [never, gone, hung]}, {"aaa": ("b", {})},
                          {never["databaseId"]: [NO_RUNNER], hung["databaseId"]: [LIMIT]}))
        for flag in ([], ["--json"]):
            saved, sys.argv = sys.argv, ["ci_flakes", *flag]
            buf = io.StringIO()
            try:
                with contextlib.redirect_stdout(buf):
                    rc = cf.main()
            finally:
                sys.argv = saved
            if flag:
                got = json.loads(buf.getvalue())
                self.assertEqual([r["job"] for r in got["rows"]], ["windows (http)"])
                self.assertEqual([x["job"] for x in got["never_given_a_runner"]], ["mobile"])
                self.assertEqual([x["job"] for x in got["annotations_unread"]], ["old"])
            else:
                text = buf.getvalue()
                self.assertEqual(rc, 1)
                self.assertIn("[ended by its time limit]", text)
                self.assertIn("without a fixing commit 1 (infra steps among them 0)", text)
                self.assertIn("jobs never given a runner 1", text)
                self.assertIn("'mobile'", text.split("jobs never given a runner")[1])
                self.assertIn("annotations could not be read 1", text)

    def test_a_run_never_given_a_runner_alone_does_not_fail_the_exit_code(self):
        import contextlib
        import io
        import sys
        runs = {"push": [], "merge_group": [run(1, "merge_group", "gh-readonly-queue/main/pr-7-aaa", "aaa", "2026-11-01T00:00:00Z")]}
        never = job("mobile", "cancelled", None, "cancelled")
        self.use(Recorded(runs, {1: [job("fmt", "success"), never]}, {"aaa": ("b", {})}, {never["databaseId"]: [NO_RUNNER]}))
        saved, sys.argv = sys.argv, ["ci_flakes"]
        buf = io.StringIO()
        try:
            with contextlib.redirect_stdout(buf):
                rc = cf.main()
        finally:
            sys.argv = saved
        self.assertEqual(rc, 0)
        self.assertIn("jobs never given a runner 1", buf.getvalue())

    def test_a_list_of_runs_that_cannot_be_read_stops_with_exit_2_not_a_traceback(self):
        import contextlib
        import io
        import sys

        class Down(Recorded):
            def gh(self, *args):
                if args[:2] == ("run", "list"):
                    raise RuntimeError("gh run list: HTTP 502")
                return super().gh(*args)
        self.use(Down({"push": [], "merge_group": []}))
        saved, sys.argv = sys.argv, ["ci_flakes"]
        err = io.StringIO()
        try:
            with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(err):
                rc = cf.main()
        finally:
            sys.argv = saved
        self.assertEqual(rc, 2)
        self.assertIn("HTTP 502", err.getvalue())

    def test_a_run_whose_jobs_cannot_be_read_stops_with_its_id_and_exit_2(self):
        import contextlib
        import io
        import sys
        runs = {"push": [], "merge_group": [run(41, "merge_group", "gh-readonly-queue/main/pr-7-aaa", "aaa", "2026-11-01T00:00:00Z")]}

        class Down(Recorded):
            def gh(self, *args):
                if args[:2] == ("run", "view"):
                    raise RuntimeError("gh run view 41: HTTP 502")
                return super().gh(*args)
        self.use(Down(runs))
        saved, sys.argv = sys.argv, ["ci_flakes"]
        out, err = io.StringIO(), io.StringIO()
        try:
            with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
                rc = cf.main()
        finally:
            sys.argv = saved
        self.assertEqual(rc, 2)
        self.assertIn("run 41", err.getvalue())
        self.assertNotIn("Traceback", err.getvalue())

    # --- corrections by hand ---

    def corrected(self, extra=False):
        runs = {"push": [], "merge_group": [
            run(3, "merge_group", "gh-readonly-queue/main/pr-7-bbb", "bbb", "2026-11-03T00:00:00Z", "success"),
            run(2, "merge_group", "gh-readonly-queue/main/pr-7-aaa", "aaa", "2026-11-02T00:00:00Z", "cancelled"),
            run(1, "merge_group", "gh-readonly-queue/main/pr-9-ccc", "ccc", "2026-11-01T00:00:00Z", "failure")]}
        jobs = {3: [job("clippy", "success"), job("fmt", "success")],
                2: [job("clippy", "failure", "Run cargo clippy")],
                1: [job("fmt", "failure", "Run cargo fmt")] if extra else [job("fmt", "success")]}
        cf._commits.clear()
        self.use(Recorded(runs, jobs, {"aaa": ("b", {"crates/a.rs": "1"}), "bbb": ("b", {"crates/a.rs": "1"}),
                                       "ccc": ("b", {"crates/a.rs": "1"})}))
        saved = cf.CORRECTED_BY_HAND
        cf.CORRECTED_BY_HAND = {(2, "clippy"): {"date": "2026-12-07", "who": "the owner",
                                                "fixed_by": "#1", "why": "a race"},
                                (99, "gone"): {"date": "d", "who": "w", "fixed_by": "f", "why": "y"}}
        self.addCleanup(setattr, cf, "CORRECTED_BY_HAND", saved)

    def report(self, extra):
        import contextlib
        import io
        import sys
        out = {}
        for flag in ([], ["--json"]):
            saved = sys.argv
            sys.argv = ["ci_flakes", *flag]
            buf = io.StringIO()
            try:
                with contextlib.redirect_stdout(buf):
                    rc = cf.main()
            finally:
                sys.argv = saved
            out[bool(flag)] = (rc, buf.getvalue())
        return out

    def test_a_row_corrected_by_hand_is_printed_counted_apart_and_exits_0_alone(self):
        self.corrected()
        out = self.report(False)
        rc, text = out[False]
        self.assertEqual(rc, 0)
        self.assertIn("corrected by hand (the owner, 2026-12-07) fixed by #1; a race", text)
        self.assertIn("corrected by hand 1, without a fixing commit 0", text)
        rc, text = out[True]
        self.assertEqual(rc, 0)
        rows = json.loads(text)["rows"]
        self.assertEqual([(r["job"], r["verdict"]) for r in rows], [("clippy", "corrected")])
        self.assertIn("a race", rows[0]["by"])

    def test_an_uncorrected_failure_beside_a_corrected_one_exits_1(self):
        self.corrected(extra=True)
        rc, text = self.report(True)[False]
        self.assertEqual(rc, 1)
        self.assertIn("failed jobs 2, fixed by a commit 0, corrected by hand 1, without a fixing commit 1", text)

    def test_an_entry_matching_nothing_changes_nothing(self):
        self.corrected()
        cf.CORRECTED_BY_HAND = {(99, "gone"): {"date": "d", "who": "w", "fixed_by": "f", "why": "y"}}
        rows = cf.ledger(REPO, 10)[1]
        self.assertEqual([(r["run"], r["verdict"]) for r in rows if r["run"] == 2], [(2, "unfixed")])

    def test_the_table_holds_the_owners_four_entries_only(self):
        self.assertEqual(sorted(cf.CORRECTED_BY_HAND),
                         [(47558659197, "test (ubuntu-latest)"), (47823115806, "test (ubuntu-latest)"),
                          (47827913229, "windows (http)"), (47845073050, "windows (http)")])
        for k, e in cf.CORRECTED_BY_HAND.items():
            self.assertEqual(e["date"], "2026-12-07")
            self.assertTrue(e["who"].startswith("the owner"))
            self.assertTrue(e["fixed_by"] and e["why"])
        self.assertIn("#757", cf.CORRECTED_BY_HAND[(47558659197, "test (ubuntu-latest)")]["fixed_by"])
        self.assertIn("recommendation", cf.CORRECTED_BY_HAND[(47558659197, "test (ubuntu-latest)")]["who"])
        self.assertIn("#784", cf.CORRECTED_BY_HAND[(47845073050, "windows (http)")]["fixed_by"])

    def test_a_5xx_is_asked_again_and_a_4xx_is_not(self):
        import subprocess
        calls = []

        class R:
            def __init__(self, rc, err, out=""):
                self.returncode, self.stderr, self.stdout = rc, err, out
        answers = [R(1, "HTTP 502: Server Error"), R(0, "", "[1]")]
        saved = (subprocess.run, cf.time.sleep)
        subprocess.run = lambda *a, **k: calls.append(a) or answers.pop(0)
        cf.time.sleep = lambda s: None
        try:
            self.assertEqual(cf.gh("x"), [1])
            self.assertEqual(len(calls), 2)
            answers[:] = [R(1, "HTTP 404: Not Found"), R(0, "", "[1]")]
            with self.assertRaises(RuntimeError):
                cf.gh("x")
            self.assertEqual(len(calls), 3)
        finally:
            subprocess.run, cf.time.sleep = saved


if __name__ == "__main__":
    unittest.main()
