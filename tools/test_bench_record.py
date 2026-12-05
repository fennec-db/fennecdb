"""bench_record.py: every way a bench's figures reach a results file is the
one schema, and what is no measurement writes nothing."""
import os
import socket
import subprocess
import sys
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
TOOL = os.path.join(HERE, "bench_record.py")
HEAD = "run\tcommit\tmachine\tdate\tfamily\tcell\tmetric\tvalue"


class Record(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.results = os.path.join(self.dir.name, "results")
        self.addCleanup(self.dir.cleanup)

    def record(self, *args, ok=True):
        got = subprocess.run(
            [sys.executable, TOOL, "--results", self.results, "--commit", "abc12345",
             "--machine", "m", "--date", "2026-01-02", *args],
            capture_output=True, text=True)
        self.assertEqual(got.returncode == 0, ok, got.stdout + got.stderr)
        return got

    def read(self, *path):
        with open(os.path.join(self.results, *path), encoding="utf-8") as f:
            return f.read().splitlines()

    def write(self, name, text):
        path = os.path.join(self.dir.name, name)
        with open(path, "w", encoding="utf-8") as f:
            f.write(text)
        return path

    def test_named_values_are_a_line_each_under_one_header(self):
        self.record("requests", "--run", "n1", "--cell", "docker:read", "round_trip_us=288", "inside_us=23.5")
        self.record("requests", "--run", "n2", "--cell", "docker:read", "round_trip_us=290")
        self.assertEqual(self.read("requests.tsv"), [
            HEAD,
            "n1\tabc12345\tm\t2026-01-02\trequests\tdocker:read\tround_trip_us\t288",
            "n1\tabc12345\tm\t2026-01-02\trequests\tdocker:read\tinside_us\t23.5",
            "n2\tabc12345\tm\t2026-01-02\trequests\tdocker:read\tround_trip_us\t290",
        ])

    def test_a_command_records_what_it_wrote_for_fennecbench_record(self):
        bench = self.write("bench.sh", "#!/bin/sh\n"
                           'printf "requests\\thttp:get_by_id:1_client\\tp50_us\\t22.431\\n" >>"$FENNECBENCH_RECORD"\n'
                           'printf "vector\\tscale_1m_128:fennec-server\\tload_s\\t49.6\\n" >>"$FENNECBENCH_RECORD"\n')
        self.record("--run", "n1", "--", "sh", bench)
        self.assertEqual(self.read("requests.tsv")[1],
                         "n1\tabc12345\tm\t2026-01-02\trequests\thttp:get_by_id:1_client\tp50_us\t22.431")
        self.assertEqual(self.read("vector.tsv")[1],
                         "n1\tabc12345\tm\t2026-01-02\tvector\tscale_1m_128:fennec-server\tload_s\t49.6")

    def test_a_command_that_failed_records_nothing_and_its_status_is_the_calls(self):
        bench = self.write("bench.sh", "#!/bin/sh\n"
                           'printf "requests\\tx\\tv\\t1\\n" >>"$FENNECBENCH_RECORD"\nexit 7\n')
        got = self.record("--run", "n1", "--", "sh", bench, ok=False)
        self.assertEqual(got.returncode, 7)
        self.assertFalse(os.path.exists(self.results))

    def test_a_command_that_wrote_nothing_is_an_error(self):
        # A bench of a tree from before record.rs: its figures only printed.
        got = self.record("--run", "n1", "--", "true", ok=False)
        self.assertIn("recorded nothing", got.stderr)
        self.assertFalse(os.path.exists(self.results))

    def test_the_trees_results_take_a_label_never_the_hosts_name(self):
        # No FENNEC_BENCH_MACHINE (or an empty one) and no --machine: the
        # tree's results, `make <bench> RECORD=<run>`'s, refuse before
        # anything is read, the call naming the variable -- `superseded`,
        # a family no file may be, ends a call without the refusal before
        # it writes there -- and another directory takes the host's name,
        # as a run by hand's.
        env = {k: v for k, v in os.environ.items() if k != "FENNEC_BENCH_MACHINE"}
        for machine in (None, ""):
            if machine is not None:
                env["FENNEC_BENCH_MACHINE"] = machine
            got = subprocess.run([sys.executable, TOOL, "superseded", "--run", "n1", "--cell", "x", "v=1",
                                  "--commit", "abc12345"], env=env, capture_output=True, text=True)
            self.assertEqual(got.returncode, 1, got.stderr)
            self.assertIn("set FENNEC_BENCH_MACHINE (or pass --machine) to a name for the hardware", got.stderr)
            self.assertIn("never this host's name", got.stderr)
            got = subprocess.run([sys.executable, TOOL, "requests", "--run", "n1", "--cell", "x", "v=1",
                                  "--results", self.results, "--commit", "abc12345"],
                                 env=env, capture_output=True, text=True)
            self.assertEqual(got.returncode, 0, got.stderr)
        self.assertEqual({line.split("\t")[2] for line in self.read("requests.tsv")[1:]},
                         {socket.gethostname().split(".")[0]})
        # A label site/build.py's MACHINES does not list -- the host's name
        # as `hostname` prints it, a slip of a listed one -- refused there
        # too, before anything is read; a listed one passes the label to
        # `superseded`'s refusal.
        for machine in (socket.gethostname(), "m1air", "M1-Air"):
            env["FENNEC_BENCH_MACHINE"] = machine
            got = subprocess.run([sys.executable, TOOL, "superseded", "--run", "n1", "--cell", "x", "v=1",
                                  "--commit", "abc12345"], env=env, capture_output=True, text=True)
            self.assertEqual(got.returncode, 1, got.stderr)
            self.assertIn(f"the machine {machine!r} is no label site/build.py's MACHINES lists (", got.stderr)
        env["FENNEC_BENCH_MACHINE"] = "m1-air"
        got = subprocess.run([sys.executable, TOOL, "superseded", "--run", "n1", "--cell", "x", "v=1",
                              "--commit", "abc12345"], env=env, capture_output=True, text=True)
        self.assertEqual(got.returncode, 1, got.stderr)
        self.assertNotIn("MACHINES", got.stderr)
        self.assertIn("superseded", got.stderr)

    def test_the_base_sides_rows_go_under_base(self):
        self.record("vector", "--base", "--run", "ab-base-1", "--cell", "c", "load_s=50")
        self.assertEqual(self.read("base", "vector.tsv")[1].split("\t")[0], "ab-base-1")
        self.assertFalse(os.path.exists(os.path.join(self.results, "vector.tsv")))

    def test_rows_in_the_schema_are_stamped_with_this_calls_run_and_commit(self):
        rows = self.write("cells.tsv", HEAD + "\n"
                          "x\told\tother\t2020-01-01\tycsb\tserver:durable:A:1\tops_s\t3270\n"
                          "x\told\tother\t2020-01-01\tycsb\tserver:durable:A:1\tREAD_p50\t101.5\n")
        self.record("--run", "ab-cand-1", "--rows", rows)
        self.assertEqual(self.read("ycsb.tsv")[1:], [
            "ab-cand-1\tabc12345\tm\t2026-01-02\tycsb\tserver:durable:A:1\tops_s\t3270",
            "ab-cand-1\tabc12345\tm\t2026-01-02\tycsb\tserver:durable:A:1\tREAD_p50\t101.5",
        ])

    def test_wide_lines_become_rows_as_ycsb_itself_writes_them(self):
        # v0.2.0's ycsb: a line a cell, a size line stopping at the probe's
        # column, a column with nothing in it no row.
        head = "run\tsystem\tmode\tworkload\tthreads\trecords\tseconds\tops\tops_s\tprobe\tREAD_n\tREAD_p50\tUPDATE_n\tUPDATE_p50"
        wide = self.write("wide.tsv", head + "\n"
                          "r\tfennec\tdurable\tA\t16\t1000\t30\t600\t20\t1.002\t300\t4.1\t300\t88.0\n"
                          "r\tfennec\tdurable\tC\t1\t1000\t30\t900\t30\t1.000\t900\t2.5\t0\t\n"
                          "r\tfennec\tdurable\tsize-ABCFD\t1\t1000\t0\t123456\t0\t0\n")
        self.record("ycsb", "--base", "--run", "ab-base-1", "--wide", wide)
        got = [tuple(line.split("\t")[5:]) for line in self.read("base", "ycsb.tsv")[1:]]
        self.assertIn(("fennec:durable:A:16", "ops_s", "20"), got)
        self.assertIn(("fennec:durable:A:16", "UPDATE_p50", "88.0"), got)
        self.assertIn(("fennec:durable:C:1", "UPDATE_n", "0"), got)
        self.assertNotIn("UPDATE_p50", [m for c, m, _ in got if c == "fennec:durable:C:1"])
        self.assertEqual([(m, v) for c, m, v in got if c == "fennec:durable:size-ABCFD:1"],
                         [("records", "1000"), ("seconds", "0"), ("ops", "123456"), ("ops_s", "0"), ("probe", "0")])
        self.assertEqual({line.split("\t")[0] for line in self.read("base", "ycsb.tsv")[1:]}, {"ab-base-1"})

    def test_what_is_no_number_or_no_family_is_refused_and_writes_nothing(self):
        for args in (
            ("requests", "--run", "n", "--cell", "c", "v=fast"),
            ("requests", "--run", "n", "--cell", "c", "v=nan"),
            ("superseded", "--run", "n", "--cell", "c", "v=1"),
            ("base", "--run", "n", "--cell", "c", "v=1"),
            ("a/b", "--run", "n", "--cell", "c", "v=1"),
            ("requests", "--run", "n", "v=1"),
            ("--run", "n", "--lines", self.write("bad.lines", "requests\tcell\tmetric\n")),
            ("--run", "n", "--lines", self.write("nan.lines", "requests\tcell\tmetric\tinf\n")),
            ("vector", "--run", "n", "--lines", self.write("other.lines", "requests\tcell\tmetric\t1\n")),
            ("--run", "n", "--rows", self.write("headless.tsv", "a\tb\n")),
            ("--run", "n", "--lines", self.write("ok.lines", "requests\tc\tm\t1\n"), "--", "true"),
        ):
            self.record(*args, ok=False)
        self.assertFalse(os.path.exists(self.results))


if __name__ == "__main__":
    unittest.main()
