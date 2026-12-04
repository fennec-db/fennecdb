"""bench_compare.py on synthetic rows: per-commit medians, each side's
spread, the bar, a direction a metric, a verdict a cell, the exit status,
and the reading of a results directory as the pages read it."""
import contextlib
import io
import os
import sys
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
sys.path.insert(0, os.path.join(os.path.dirname(HERE), "site"))

import bench_compare as bc  # noqa: E402

HEAD = "\t".join(bc.COLUMNS)
BASE, CAND = "e5d5424e", "1a2b3c4d"


def row(run, commit, cell, metric, value, family="ycsb"):
    return "\t".join([run, commit, "m", "2026-01-01", family, cell, metric, str(value)])


class Night:
    """A results directory with a base side and a candidate's."""

    def __init__(self, test):
        self.dir = tempfile.TemporaryDirectory()
        test.addCleanup(self.dir.cleanup)
        self.path = self.dir.name
        os.mkdir(os.path.join(self.path, "base"))

    def write(self, name, lines, head=HEAD):
        path = os.path.join(self.path, name)
        new = not os.path.exists(path)
        with open(path, "a", encoding="utf-8") as f:
            f.write("".join(line + "\n" for line in ([head] if new else []) + list(lines)))

    def runs(self, cell, metric, base, cand, family="ycsb"):
        """A cell's runs on both sides, a value a run."""
        self.write(os.path.join("base", family + ".tsv"),
                   [row(f"ab-base-{i}", BASE, cell, metric, v, family) for i, v in enumerate(base, 1)])
        self.write(family + ".tsv",
                   [row(f"ab-cand-{i}", CAND, cell, metric, v, family) for i, v in enumerate(cand, 1)])

    def compare(self, *args, families="ycsb", units="", candidate=CAND):
        """The tool over `families`, holding `units`: none unless given, a
        test's cells being whatever it names them (None: the tool's own)."""
        out, err = io.StringIO(), io.StringIO()
        held = [] if units is None else ["--units", units]
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            status = bc.main(["--base", BASE, "--candidate", candidate, "--results", self.path,
                              "--families", families, *held, *args])
        return status, out.getvalue(), err.getvalue()

    def cells(self, families=("ycsb",), candidate=CAND):
        base, cand, _ = bc.sides(self.path, families, BASE, candidate)
        return {(c.cell, c.metric): c for c in bc.compare(base, cand)}


class Compare(unittest.TestCase):
    def test_a_candidate_within_the_bar_passes(self):
        n = Night(self)
        n.runs("server:durable:A:16", "ops_s", (1000, 1010, 1005), (985, 990, 980))
        status, out, _ = n.compare()
        self.assertEqual(status, 0, out)
        c = n.cells()[("server:durable:A:16", "ops_s")]
        self.assertEqual((c.base, c.cand, c.verdict), (1005, 985, "pass"))
        self.assertAlmostEqual(c.worse, 20 / 1005)
        self.assertAlmostEqual(c.bar, 0.03)
        self.assertIn("1 cells judged, 1 within the bar, 0 past it", out)

    def test_a_candidate_past_the_bar_fails(self):
        n = Night(self)
        n.runs("server:durable:A:16", "ops_s", (1000, 1010, 1005), (950, 955, 945))
        status, out, _ = n.compare()
        self.assertEqual(status, 1)
        c = n.cells()[("server:durable:A:16", "ops_s")]
        self.assertEqual(c.verdict, "FAIL")
        self.assertAlmostEqual(c.worse, 55 / 1005)
        self.assertIn("FAIL", out)
        self.assertIn("server:durable:A:16", out)

    def test_a_spread_wider_than_3_percent_is_the_bar_either_sides(self):
        # The base's runs are 7.7% apart: 5% worse is inside it, 10% not.
        n = Night(self)
        n.runs("fennec:buffered:B:16", "ops_s", (1000, 1080, 1040), (988, 990, 986))
        n.runs("fennec:buffered:C:1", "ops_s", (1000, 1080, 1040), (936, 938, 934))
        # The candidate's own runs 12% apart hold a cell 10% worse too.
        n.runs("fennec:buffered:D:1", "ops_s", (1000, 1002, 1001), (840, 900, 950))
        cells = n.cells()
        b = cells[("fennec:buffered:B:16", "ops_s")]
        self.assertAlmostEqual(b.base_spread, 80 / 1040)
        self.assertAlmostEqual(b.bar, 80 / 1040)
        self.assertEqual(b.verdict, "pass")
        self.assertEqual(cells[("fennec:buffered:C:1", "ops_s")].verdict, "FAIL")
        d = cells[("fennec:buffered:D:1", "ops_s")]
        self.assertAlmostEqual(d.bar, 110 / 900)
        self.assertEqual(d.verdict, "pass")
        self.assertEqual(n.compare()[0], 1)

    def test_a_missing_run_is_missing_and_never_a_pass(self):
        n = Night(self)
        n.runs("server:durable:A:16", "ops_s", (1000, 1010, 1005), (1000, 1010))
        n.runs("server:durable:B:16", "ops_s", (1000, 1010), (1000, 1010, 1005))
        status, out, _ = n.compare()
        self.assertEqual(status, 3)
        self.assertEqual({c.verdict for c in n.cells().values()}, {"MISSING"})
        self.assertIn("2 missing a run", out)
        # Asked for two runs a side, both are held.
        self.assertEqual(n.compare("--runs", "2")[0], 0)

    def test_a_direction_a_metric(self):
        n = Night(self)
        up = (1000, 1000, 1000)
        n.runs("x:1", "ops_s", up, (1060, 1060, 1060))            # more a second: better
        n.runs("x:2", "ops_s", up, (940, 940, 940))               # fewer: worse
        n.runs("x:1", "READ_p99", up, (940, 940, 940))            # a shorter latency: better
        n.runs("x:2", "READ_p99", up, (1060, 1060, 1060))         # a longer one: worse
        n.runs("x:1", "load_s", (50, 50, 50), (53, 53, 53), "vector")
        n.runs("x:1", "ndcg10", (0.66, 0.66, 0.66), (0.62, 0.62, 0.62), "beir")
        n.runs("x:2", "ndcg10", (0.66, 0.66, 0.66), (0.70, 0.70, 0.70), "beir")
        cells = n.cells(("ycsb", "vector", "beir"))
        self.assertEqual({k: c.verdict for k, c in cells.items()}, {
            ("x:1", "ops_s"): "pass", ("x:2", "ops_s"): "FAIL",
            ("x:1", "READ_p99"): "pass", ("x:2", "READ_p99"): "FAIL",
            ("x:1", "load_s"): "FAIL", ("x:1", "ndcg10"): "FAIL", ("x:2", "ndcg10"): "pass"})
        self.assertLess(cells[("x:1", "ops_s")].worse, 0)
        for metric, way in (("ops_s", bc.UP), ("queries_s", bc.UP), ("rows_s", bc.UP), ("acked_writes_s", bc.UP),
                            ("ndcg10", bc.UP), ("recall_pct", bc.UP),
                            ("READ_p50", bc.DOWN), ("UPDATE_p99", bc.DOWN), ("p50_us", bc.DOWN),
                            ("round_trip_us", bc.DOWN), ("p99_ms", bc.DOWN), ("load_s", bc.DOWN),
                            ("applied_s", bc.DOWN), ("memory_mb", bc.DOWN), ("disk_mb", bc.DOWN),
                            ("READ_n", None), ("READ_max", None), ("READ_p95", None), ("p95_us", None),
                            ("records", None), ("seconds", None), ("ops", None), ("probe", None),
                            ("mismatches", None), ("lost_writes", None), ("a_name_no_rule_reads", None)):
            self.assertEqual(bc.direction(metric), way, metric)

    def test_a_metric_with_no_direction_is_shown_and_never_judged(self):
        n = Night(self)
        n.runs("x:1", "ops_s", (1000, 1000, 1000), (1000, 1000, 1000))
        n.runs("x:1", "READ_max", (10, 10, 10), (900, 900, 900))
        n.runs("x:1", "probe", (1.0, 1.0), (1.3,))
        status, out, _ = n.compare()
        self.assertEqual(status, 0)
        self.assertNotIn("READ_max", out)
        self.assertEqual(n.cells()[("x:1", "READ_max")].verdict, "-")
        self.assertIn("READ_max", n.compare("--all")[1])

    def test_only_the_two_commits_rows_are_read_each_from_its_side(self):
        n = Night(self)
        n.runs("x:1", "ops_s", (1000, 1000, 1000), (1000, 1000, 1000))
        # October's runs and a hand row beside the candidate's, a dirty
        # build of its commit, and the candidate's commit under base/.
        n.write("ycsb.tsv", [row("rx1", "0ddc5bfb", "x:1", "ops_s", 10), row("hand", "a02a7b94", "x:1", "ops_s", 10),
                             row("d1", CAND + "-dirty", "x:1", "ops_s", 10)])
        n.write(os.path.join("base", "ycsb.tsv"), [row("stray", CAND, "x:1", "ops_s", 10)])
        c = n.cells()[("x:1", "ops_s")]
        self.assertEqual((c.base, c.base_runs, c.cand, c.cand_runs), (1000, 3, 1000, 3))
        # A full hash names the same rows as the eight digits the rows hold.
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            status = bc.main(["--base", BASE + "0" * 32, "--candidate", CAND + "f" * 32,
                              "--results", n.path, "--families", "ycsb", "--units", ""])
        self.assertEqual(status, 0, out.getvalue())

    def test_a_cell_is_read_as_the_pages_read_it(self):
        n = Night(self)
        n.runs("x:1", "ops_s", (1000, 1000, 1000), (1000, 1000, 1000))
        # Run 1 measured again counts as its last line; run 2's cell failed
        # and counts in none; a superseded run is left out.
        n.write("ycsb.tsv", [row("ab-cand-1", CAND, "x:1", "ops_s", 990),
                             row("ab-cand-2", CAND, "x:1", "failed", 1),
                             row("old", CAND, "x:1", "ops_s", 5)])
        n.write("superseded.tsv", ["ycsb\told\tx\tan earlier night"], head="family\trun\tcell\twhy")
        c = n.cells()[("x:1", "ops_s")]
        self.assertEqual((c.cand_runs, c.cand), (2, 1000))
        self.assertEqual(c.verdict, "MISSING")

    def test_the_reading_is_the_pages_medians_on_this_trees_results(self):
        import build
        rows = []
        for name in sorted(os.listdir(bc.RESULTS)):
            if name.endswith(".tsv") and name != "superseded.tsv":
                rows += bc.read(os.path.join(bc.RESULTS, name))
        mine = {k: bc.median(list(v.values())) for k, v in bc.runs_of(rows, bc.superseded(bc.RESULTS)).items()}
        self.assertEqual(mine, build.results_medians())
        self.assertGreater(len(mine), 1000)

    def test_a_cell_one_side_alone_has(self):
        n = Night(self)
        n.runs("x:1", "ops_s", (1000, 1000, 1000), (1000, 1000, 1000))
        # A method the release before does not parse: nothing to hold it to.
        n.runs("x:new", "ops_s", (), (1000, 1000, 1000))
        self.assertEqual(n.cells()[("x:new", "ops_s")].verdict, "new")
        self.assertEqual(n.compare()[0], 0)
        # One the candidate lost is missing.
        n.runs("x:lost", "ops_s", (1000, 1000, 1000), ())
        self.assertEqual(n.cells()[("x:lost", "ops_s")].verdict, "MISSING")
        self.assertEqual(n.compare()[0], 3)

    def test_the_bases_runs_of_another_night_are_not_read(self):
        """Never the base on one night and the candidate on another: a
        second candidate is held to the base's runs measured beside it, not
        to those beside the first, which would widen the base's spread --
        and the bar -- to the distance between two nights."""
        n = Night(self)
        cell, first, second = "server:durable:A:16", "aaaaaaa1", "bbbbbbb2"
        nights = ((first, (900, 905, 910), (900, 905, 910)), (second, (1000, 1005, 1010), (950, 955, 960)))
        for cand, base_values, cand_values in nights:
            n.write(os.path.join("base", "ycsb.tsv"),
                    [row(f"ab-{cand}-base-{i}", BASE, cell, "ops_s", v) for i, v in enumerate(base_values, 1)])
            n.write("ycsb.tsv",
                    [row(f"ab-{cand}-cand-{i}", cand, cell, "ops_s", v) for i, v in enumerate(cand_values, 1)])
        # Read by commit alone the base is 6 runs 11% apart, and 4.5% worse passes.
        c = n.cells(candidate=second)[(cell, "ops_s")]
        self.assertEqual((c.base, c.base_runs, c.cand, c.verdict), (1005, 3, 955, "FAIL"))
        self.assertAlmostEqual(c.base_spread, 10 / 1005)
        self.assertAlmostEqual(c.bar, 0.03)
        status, out, err = n.compare(candidate=second)
        self.assertEqual(status, 1, out)
        self.assertIn(f"3 runs of {BASE} under base/ have no mate at {second} and are not read", err)
        self.assertIn(f"ab-{first}-base-1, ab-{first}-base-2, ab-{first}-base-3", err)
        # The first candidate's night is still its own.
        c = n.cells(candidate=first)[(cell, "ops_s")]
        self.assertEqual((c.base, c.base_runs, c.cand, c.verdict), (905, 3, 905, "pass"))
        self.assertEqual(n.compare(candidate=first)[0], 0)
        # A run no night named, and the base's half of a pair whose other
        # half was retired, are beside nothing.
        n.write(os.path.join("base", "ycsb.tsv"), [row("stray", BASE, cell, "ops_s", 5000)])
        n.write("superseded.tsv", [f"ycsb\tab-{second}-cand-3\tserver\tits machine was busy"],
                head="family\trun\tcell\twhy")
        c = n.cells(candidate=second)[(cell, "ops_s")]
        self.assertEqual((c.base_runs, c.cand_runs, c.base, c.verdict), (2, 2, 1005, "MISSING"))
        self.assertEqual(bc.mate("ab-1a2b3c4d-base-12"), "ab-1a2b3c4d-cand-12")
        self.assertIsNone(bc.mate("ab-1a2b3c4d-cand-1"))

    def test_a_unit_with_no_cell_is_missing(self):
        """Nine units in five files: a unit neither side measured is a cell
        of neither, and is missing all the same."""
        n = Night(self)
        for family, cell, metric in (("ycsb", "fennec:durable:A:1", "ops_s"),
                                     ("vector", "scale_1m_128:fennec-server", "load_s"),
                                     ("beir", "scifact:match", "ndcg10"),
                                     ("requests", "http:get_by_id:1_client", "p50_us"),
                                     ("replication", "replica:catch_up_100000_128", "applied_s")):
            n.runs(cell, metric, (10, 10, 10), (10, 10, 10), family)
        everything = ",".join(bc.FAMILIES)
        status, out, err = n.compare(families=everything, units=None)
        self.assertEqual(status, 3, out)
        self.assertIn("5 cells judged, 5 within the bar", out)
        self.assertEqual([line.split(" ")[4] for line in err.splitlines()],
                         ["ycsb-server", "ycsb-server-docker", "roundtrip", "failover"])
        self.assertIn("MISSING: no cell of roundtrip (requests.tsv) has 3 runs on both sides", err)
        # The units asked for are the ones held, and their families read.
        self.assertEqual(n.compare(families=everything, units="ycsb-fennec,scale,beir,requests,replica")[0], 0)
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            status = bc.main(["--base", BASE, "--candidate", CAND, "--results", n.path, "--units", "beir,failover"])
        self.assertEqual(status, 3)
        self.assertIn("2 cells judged", out.getvalue())
        self.assertEqual(err.getvalue().count("MISSING"), 1)
        # Each with a cell of its own, the night is whole: a unit's cells
        # are told from its file's others by their leading field.
        for family, cell, metric in (("ycsb", "server:durable:A:1", "ops_s"),
                                     ("ycsb", "server-docker:durable:A:1", "ops_s"),
                                     ("requests", "fennec-server-docker:read", "round_trip_us"),
                                     ("replication", "failover_kill:sync_always", "acked_writes_s")):
            n.runs(cell, metric, (10, 10, 10), (10, 10, 10), family)
        status, out, err = n.compare(families=everything, units=None)
        self.assertEqual((status, err), (0, ""), out)
        # One short of a run on a side is no cell of its unit either.
        n.write("ycsb.tsv", [row("ab-cand-3", CAND, "server-docker:durable:A:1", "failed", 1)])
        status, _, err = n.compare(families=everything, units=None)
        self.assertEqual(status, 3)
        self.assertIn("no cell of ycsb-server-docker", err)
        self.assertEqual([u[0] for u in bc.UNITS],
                         ["ycsb-fennec", "ycsb-server", "ycsb-server-docker", "scale", "beir", "requests", "roundtrip",
                          "replica", "failover"])
        self.assertEqual(bc.FAMILIES, ("ycsb", "vector", "beir", "requests", "replication"))
        with self.assertRaises(SystemExit), contextlib.redirect_stderr(io.StringIO()):
            bc.main(["--base", BASE, "--candidate", CAND, "--results", n.path, "--units", "tpcc"])

    def test_a_base_of_zero(self):
        n = Night(self)
        n.runs("x:1", "lost_window_ms", (0, 0, 0), (0, 0, 0), "replication")
        n.runs("x:2", "lost_window_ms", (0, 0, 0), (4, 4, 4), "replication")
        cells = n.cells(("replication",))
        self.assertEqual(cells[("x:1", "lost_window_ms")].verdict, "pass")
        self.assertEqual(cells[("x:2", "lost_window_ms")].verdict, "FAIL")

    def test_the_medians_middle_and_the_spread(self):
        self.assertEqual(bc.median([3, 1, 2]), 2)
        self.assertEqual(bc.median([4, 1, 3, 2]), 3)
        self.assertAlmostEqual(bc.spread([100, 104, 108]), 8 / 104)
        self.assertEqual(bc.spread([5, 5, 5]), 0)

    def test_the_notes_table_is_a_line_a_cell_with_its_headline(self):
        n = Night(self)
        n.runs("server:durable:A:16", "ops_s", (1000, 1010, 1005), (1100, 1110, 1105))
        n.runs("server:durable:A:16", "READ_p99", (200, 210, 205), (190, 195, 185))
        n.runs("scifact:match_bm25", "ndcg10", (0.6618, 0.6618, 0.6618), (0.6618, 0.6618, 0.6618), "beir")
        n.runs("scifact:match_bm25", "p50_ms", (0.1, 0.1, 0.1), (0.1, 0.1, 0.1), "beir")
        status, out, _ = n.compare("--format", "notes", families="ycsb,beir")
        self.assertEqual(status, 0)
        table = [line for line in out.splitlines() if line.startswith("|")]
        self.assertEqual(table[0], f"| family | cell | metric | {BASE} | {CAND} | change | bar | |")
        self.assertEqual(table[2:], [
            "| beir | `scifact:match_bm25` | ndcg10 | 0.6618 | 0.6618 | +0.0% | 3.0% | pass |",
            "| ycsb | `server:durable:A:16` | ops_s | 1005 | 1105 | +10.0% | 3.0% | pass |"])
        # --format markdown: every judged cell.
        self.assertEqual(len([line for line in n.compare("--format", "markdown", families="ycsb,beir")[1].splitlines()
                              if line.startswith("| ")]), 5)

    def test_the_lines_superseded_owes_name_the_measured_cells_alone(self):
        n = Night(self)
        hand = [row("hand", "0ddc5bfb", cell, metric, v, "vector") for cell, metric, v in (
            ("scale_1m_128:fennec-server", "load_s", 49.6), ("scale_1m_128:fennec-server", "old_metric", 1),
            ("scale_1m_128:fennec-server:ef100", "p50_us", 141), ("scale_1m_128:pgvector", "load_s", 108.5),
            ("load_100000_rows:fennec-server", "rows_s", 19151))]
        n.write("vector.tsv", hand + [row("gone", "0ddc5bfb", "scale_1m_128:fennec-server", "load_s", 60, "vector")])
        n.write("superseded.tsv", ["vector\tgone\tscale_1m_128\tan earlier one"], head="family\trun\tcell\twhy")
        n.runs("scale_1m_128:fennec-server", "load_s", (50, 50, 50), (45, 45, 45), "vector")
        n.runs("scale_1m_128:fennec-server:ef100", "p50_us", (140, 140, 140), (130, 130, 130), "vector")
        n.write("ycsb.tsv", [row("rx1", "58a96cb0", cell, "ops_s", 1) for cell in
                             ("server:durable:A:1", "server:buffered:C:1", "server-docker:durable:A:1", "pg:durable:A:1")])
        n.runs("server:durable:A:1", "ops_s", (1, 1, 1), (1, 1, 1))
        n.runs("server:buffered:C:1", "ops_s", (1, 1, 1), (1, 1, 1))
        status, out, _ = n.compare("--supersede", families="ycsb,vector")
        self.assertEqual(status, 0)
        lines = [line.split("\t")[:3] for line in out.splitlines() if not line.startswith("#")]
        # fennec-server's cells of the hand run, pgvector's beside them and
        # the cell no night measured left counting; the server's of rx1 by
        # its system, the server in Docker's -- not measured here -- left.
        self.assertEqual(lines, [["ycsb", "rx1", "server"], ["vector", "hand", "scale_1m_128:fennec-server"]])
        self.assertIn("# vector\tscale_1m_128:fennec-server\told_metric\t(run hand)", out)
        self.assertTrue(all(line.split("\t")[3].startswith(f"measured again at {CAND}")
                            for line in out.splitlines() if not line.startswith("#")))


if __name__ == "__main__":
    unittest.main()
