"""The results schema and what build.py takes from it: a median per
(family, cell, metric), superseded runs left out, a re-measured cell counted
once, and no figure of a page left unheld."""
import os
import tempfile
import unittest

import build
import figures

HEAD = "\t".join(build.RESULTS_COLUMNS)


def row(run, cell, metric, value, family="f"):
    return "\t".join([run, "abc12345", "m", "2026-01-01", family, cell, metric, value])


class Results(unittest.TestCase):
    def medians(self, lines, superseded=()):
        with tempfile.TemporaryDirectory() as d:
            with open(os.path.join(d, "f.tsv"), "w") as f:
                f.write("\n".join([HEAD] + lines) + "\n")
            with open(os.path.join(d, "superseded.tsv"), "w") as f:
                f.write("\n".join(["family\trun\tcell\twhy"] + list(superseded)) + "\n")
            old = build.RESULTS_DIR
            build.RESULTS_DIR = d
            try:
                return build.results_medians()
            finally:
                build.RESULTS_DIR = old

    def test_median_of_runs_upper_middle(self):
        m = self.medians([row("a", "x:1", "ops_s", "10"), row("b", "x:1", "ops_s", "30"),
                          row("c", "x:1", "ops_s", "20"), row("d", "x:1", "ops_s", "40")])
        self.assertEqual(m[("f", "x:1", "ops_s")], 30)

    def test_superseded_run_counts_in_no_median(self):
        m = self.medians([row("a", "sys:1", "v", "1"), row("b", "sys:1", "v", "5")],
                         ["f\ta\tsys\tmeasured again"])
        self.assertEqual(m[("f", "sys:1", "v")], 5)

    def test_an_entry_of_more_fields_names_those_cells_alone(self):
        # A hand run holding two systems' figures under one first field:
        # the one measured again is named with its system, the other's
        # stays; an entry never names a cell by part of a field.
        m = self.medians([row("hand", "scale:ours", "s", "50"), row("hand", "scale:ours:ef100", "us", "140"),
                          row("hand", "scale:theirs", "s", "108"), row("hand", "scale:ourselves", "s", "7"),
                          row("n1", "scale:ours", "s", "40"), row("n1", "scale:ours:ef100", "us", "120")],
                         ["f\thand\tscale:ours\tmeasured by a night"])
        self.assertEqual(m[("f", "scale:ours", "s")], 40)
        self.assertEqual(m[("f", "scale:ours:ef100", "us")], 120)
        self.assertEqual(m[("f", "scale:theirs", "s")], 108)
        self.assertEqual(m[("f", "scale:ourselves", "s")], 7)

    def test_the_rows_under_base_count_in_no_median(self):
        # The release a candidate was measured against: its rows are in
        # results/base/, the same family and cells at another commit, and a
        # page's figure is the candidate's alone.
        with tempfile.TemporaryDirectory() as d:
            os.mkdir(os.path.join(d, "base"))
            for path, values in (("f.tsv", ("110", "120", "130")), (os.path.join("base", "f.tsv"), ("10", "20", "30"))):
                with open(os.path.join(d, path), "w") as f:
                    f.write("\n".join([HEAD] + [row(f"r{i}", "x:1", "ops_s", v) for i, v in enumerate(values)]) + "\n")
            old = build.RESULTS_DIR
            build.RESULTS_DIR = d
            try:
                self.assertEqual(build.results_medians(), {("f", "x:1", "ops_s"): 120})
                self.assertEqual({r["value"] for r in build.result_rows()}, {"110", "120", "130"})
            finally:
                build.RESULTS_DIR = old

    def test_a_failed_runs_cell_counts_in_no_median(self):
        # Run b's cell failed (an old line's `ops_s 0` beside it), run c's
        # was the environment's: neither joins a, d and e's median; a run
        # measured again after its failure counts as its last line.
        m = self.medians([row("a", "x:1", "ops_s", "10"),
                          row("b", "x:1", "ops_s", "0"), row("b", "x:1", "failed", "1"),
                          row("c", "x:1", "env_failed", "1"),
                          row("d", "x:1", "ops_s", "30"), row("d", "x:1", "failed", "0"),
                          row("e", "x:1", "failed", "1"), row("e", "x:1", "ops_s", "20"),
                          row("e", "x:1", "failed", "0")])
        self.assertEqual(m[("f", "x:1", "ops_s")], 20)
        self.assertNotIn(("f", "x:1", "env_failed"), m)
        self.assertEqual(m[("f", "x:1", "failed")], 0)

    def test_a_cell_measured_again_counts_once_as_its_last_line(self):
        m = self.medians([row("a", "x", "v", "1"), row("a", "x", "v", "9"), row("b", "x", "v", "9")])
        self.assertEqual(m[("f", "x", "v")], 9)


class Pages(unittest.TestCase):
    def test_every_figure_of_the_pages_is_held(self):
        self.assertEqual(build.check_claims(), [])

    def test_every_figure_names_a_recorded_row(self):
        medians = build.results_medians()
        for _, _, family, cell, metric, _ in figures.FIGURES:
            self.assertIn((family, cell, metric), medians)


if __name__ == "__main__":
    unittest.main()
