"""The results schema and what build.py takes from it: a median per
(family, cell, metric), superseded runs left out, a re-measured cell counted
once, and no figure of a page left unheld: the claims hold what they name,
and the sweep finds a measured figure no claim names."""
import inspect
import os
import re
import sys
import tempfile
import unittest

import build
import figures

sys.path.insert(0, os.path.join(build.REPO, "tools"))
import bench_record  # noqa: E402 -- tools/, beside site/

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

    def test_a_lines_machine_is_a_label_the_build_lists_never_a_hosts_name(self):
        # The tree's results: every line's machine is listed.
        self.assertEqual(build.unlabelled_machines(), [])
        # A host's name as macOS makes one, in a family's file, and a label
        # nobody listed in base/'s: each refused by its file and line, the
        # listed ones passing and superseded.tsv, no results file, unread.
        def on(machine):
            return "\t".join(["r1", "abc12345", machine, "2026-01-01", "f", "x:1", "ops_s", "1"])
        with tempfile.TemporaryDirectory() as d:
            os.mkdir(os.path.join(d, "base"))
            for path, lines in (("f.tsv", [on("m1-air"), on("someone-MacBook-Air"), on("hand-measured")]),
                                (os.path.join("base", "f.tsv"), [on("m")]),
                                ("superseded.tsv", ["f\tr1\tx\tmeasured again"])):
                with open(os.path.join(d, path), "w") as f:
                    f.write("\n".join([HEAD] + lines) + "\n")
            old = build.RESULTS_DIR
            build.RESULTS_DIR = d
            try:
                got = [p.replace(d + os.sep, "") for p in build.unlabelled_machines()]
            finally:
                build.RESULTS_DIR = old
        self.assertEqual(got, ["f.tsv:3: the machine 'someone-MacBook-Air' is no label MACHINES lists",
                               os.path.join("base", "f.tsv") + ":2: the machine 'm' is no label MACHINES lists"])
        # Each label says what hardware it names.
        self.assertTrue(all(len(what) > 10 for what in build.MACHINES.values()))
        # The scripts and bench_record.py, which refuse an unlisted label
        # before a run, read the same list off this file's text.
        self.assertEqual(bench_record.machines(), set(build.MACHINES))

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

    def test_what_a_cell_did_on_a_day_is_that_days_runs(self):
        # A superseded day is still a day: its runs' median, each run its
        # last line of the day, a failed run and another day's left out.
        def on(run, date, metric, value):
            return "\t".join([run, "abc12345", "m", date, "ycsb", "pg:buffered:C:1", metric, value])
        lines = [on("r1", "2026-10-05", "ops_s", "3022"), on("r2", "2026-10-05", "ops_s", "3750"),
                 on("r3", "2026-10-05", "ops_s", "3659"), on("r1", "2026-10-05", "ops_s", "3630"),
                 on("r4", "2026-10-05", "ops_s", "9999"), on("r4", "2026-10-05", "failed", "1"),
                 on("rx1", "2026-10-13", "ops_s", "2859")]
        fact = "ycsbwas:2026-10-05:pg:buffered:C:1"
        with tempfile.TemporaryDirectory() as d:
            with open(os.path.join(d, "ycsb.tsv"), "w") as f:
                f.write("\n".join([HEAD] + lines) + "\n")
            with open(os.path.join(d, "superseded.tsv"), "w") as f:
                f.write("family\trun\tcell\twhy\nycsb\tr1\tpg\treplaced\nycsb\tr2\tpg\treplaced\n")
            old, was = build.RESULTS_DIR, figures.YCSB
            build.RESULTS_DIR, figures.YCSB = d, [("a.html", r"(\d+)", fact)]
            try:
                self.assertEqual(build.ycsb_was_facts(), {fact: 3659})
            finally:
                build.RESULTS_DIR, figures.YCSB = old, was


class Pages(unittest.TestCase):
    def test_every_figure_of_the_pages_is_held(self):
        self.assertEqual(build.check_claims(), [])

    def test_every_figure_names_a_recorded_row(self):
        medians = build.results_medians()
        for _, _, family, cell, metric, _ in figures.FIGURES:
            self.assertIn((family, cell, metric), medians)

    def test_no_measured_figure_of_the_pages_is_under_no_claim(self):
        self.assertEqual(build.unheld_figures(), [])

    def test_the_sweep_reads_the_headline_pages(self):
        pages = build.swept_pages()
        for rel in ("README.md", "site/content/index.html", "site/content/docs/benchmarks.html",
                    "site/content/docs/vs-sqlite.html", "site/content/docs/vs-postgres.html",
                    "site/content/docs/vs-pglite.html", "site/hero.js", "site/motion.js"):
            self.assertIn(rel, pages)

    def test_a_build_says_what_the_sweep_read(self):
        # A passing build's log is the record that the sweep ran, over which
        # files and with what counts: the line is made with the problems, and
        # the build prints it.
        problems, line = build.sweep_report()
        self.assertEqual(problems, [])
        said = re.fullmatch(r"figures swept: 0 unheld of (\d+) \((\d+) under a claim, "
                            r"(\d+) named no measurement\) in (.+)", line)
        self.assertTrue(said, line)
        figures_read, claimed, excused = (int(said.group(i)) for i in (1, 2, 3))
        self.assertEqual(figures_read, claimed + excused)
        self.assertGreater(claimed, 200)
        self.assertEqual(said.group(4).split(", "), [os.path.basename(rel) for rel in build.swept_pages()])
        self.assertRegex(inspect.getsource(build.build), r"= sweep_report\(\)\n\s+print\(")

    def test_the_line_counts_a_figure_left_unheld(self):
        tally = {}
        body = "<p>held: 0.022 ms, a lease of 1 s, and 0.09 ms</p>"
        held = [(body.index("0.022"), body.index("0.022") + 5)]
        problems = build.sweep("a.html", body, held, [(r"a lease of 1 s", "a setting")], tally)
        self.assertEqual(len(problems), 1, problems)
        self.assertEqual(tally, {"figures": 3, "claimed": 1, "excused": 1, "unheld": 1})
        build.sweep("b.html", body, [], [], tally)
        self.assertEqual(tally, {"figures": 6, "claimed": 1, "excused": 1, "unheld": 4})

    def test_a_ratio_is_held_to_the_figures_it_is_made_of(self):
        truth = {"a": 3143.0, "b": 3070.0, "c": 3740.0, "d": 291.99}
        old = figures.RATIOS
        figures.RATIOS = [("p", "", "lead_pct", "a", "b"), ("p", "", "times", "c", "d"), ("p", "", "times", "c", "gone")]
        try:
            got = build.ratio_facts(truth)
        finally:
            figures.RATIOS = old
        self.assertEqual(sorted(got), [build.ratio_fact("lead_pct", "a", "b"), build.ratio_fact("times", "c", "d")])
        self.assertAlmostEqual(got[build.ratio_fact("lead_pct", "a", "b")], 2.378, places=3)
        self.assertAlmostEqual(got[build.ratio_fact("times", "c", "d")], 12.809, places=3)

    def test_a_ratio_its_figures_left_behind_is_a_drift(self):
        # vs-pglite.html's sentence, against the module it was written for.
        rel, _, kind, over, under = next(r for r in figures.RATIOS if r[2] == "times")
        fact = build.ratio_fact(kind, over, under)
        problems = build.claims_against({fact: 3740 / 175.0}, {fact: " times"}, lambda f: f == fact)
        self.assertEqual(len(problems), 1, problems)
        self.assertRegex(problems[0], rf"^{rel}:\d+: says \d+ times, it is 21 times$")

    def test_a_share_of_the_code_is_its_part_over_the_code(self):
        sizes, unit = build.size_facts()
        if "sz:code" not in sizes:
            self.skipTest("no crates/fennec-wasm/sizes.json")
        self.assertAlmostEqual(sizes["sz:share:own"] + sizes["sz:share:std"], 100, places=6)
        self.assertAlmostEqual(sizes["sz:share:own:rest"], 100 * sizes["sz:own:rest"] / sizes["sz:code"])
        self.assertEqual(unit["sz:share:std:rest"], "%")

    def test_what_ran_over_data_larger_than_memory_is_named_as_the_results_hold_it(self):
        # A sentence saying what ran over data larger than memory names the
        # workloads results/ycsb_larger.tsv holds, and where it stands beside
        # the six workloads and the four other systems it says the runs were
        # fennecdb's alone: the YCSB page's kicker once called them "the
        # same" as the grid's.
        workloads, systems = set(), set()
        with open(os.path.join(build.RESULTS_DIR, "ycsb_larger.tsv")) as f:
            for line in f.read().splitlines()[1:]:
                cell = line.split("\t")[5].split(":")
                systems.add(cell[0])
                if re.fullmatch(r"[A-F]", cell[2]):
                    workloads.add(cell[2])
        self.assertEqual(systems, {"server-docker", "fennec"})
        *rest, last = sorted(workloads)
        named = f"{', '.join(rest)} and {last}" if rest else last

        def text(rel):
            with open(os.path.join(build.REPO, rel)) as f:
                return " ".join(f.read().split())

        ycsb = text("site/content/docs/benchmarks-ycsb.html")
        kicker = re.search(r'<p class="kicker">(.*?)</p>', ycsb).group(1)
        self.assertIn(f"for fennecdb alone, {named} over data the memory cannot hold", kicker)
        description = re.search(r"description: (.*?) -->", ycsb).group(1)
        self.assertIn("fennecdb as a general database on", description)
        self.assertIn(f", and {named} over live data", description)
        self.assertIn(f"and {named} over live data", text("site/content/docs/benchmarks.html"))
        self.assertIn(f"for fennecdb alone, YCSB's {named} over", text("site/content/docs/vs-postgres.html"))


class Names(unittest.TestCase):
    def test_a_page_loads_hashed_files_and_its_text_keeps_the_names_it_says(self):
        assets = {"fennec.js": "fennec.0123456789.js", "search.js": "search.0123456789.js",
                  "site.js": "site.0123456789.js", "styles.css": "styles.0123456789.css",
                  "fonts/a.woff2": "fonts/a.0123456789.woff2", "images/b.webp": "images/b.0123456789.webp"}
        page = '''<link rel="preload" href="../fonts/a.woff2" as="font">
<link rel="stylesheet" href="./styles.css">
<img alt="b > a" src="../images/b.webp" width="1">
<a href="https://fennecdb.com/fennec.js">the module</a> <a href="./fennec.js">here too</a>
<p>Copy <code>fennec.js</code>, and <code>api/search.js</code> beside it.</p>
<pre>import { Fennec } from &#x27;./fennec.js&#x27;;
&lt;script src=&quot;./site.js&quot;&gt;</pre>
<script src="./site.js" type="module"></script><svg><image href="/images/b.webp"/></svg>'''
        said = build.hashed_names(page, assets)
        for loaded in ('href="../fonts/a.0123456789.woff2"', 'href="./styles.0123456789.css"',
                       'src="../images/b.0123456789.webp"', '<script src="./site.0123456789.js"',
                       '<image href="/images/b.0123456789.webp"/>'):
            self.assertIn(loaded, said)
        for written in ("<code>fennec.js</code>", "<code>api/search.js</code>", "from &#x27;./fennec.js&#x27;",
                        "&lt;script src=&quot;./site.js&quot;&gt;", 'href="https://fennecdb.com/fennec.js"', 'href="./fennec.js"'):
            self.assertIn(written, said)
        self.assertEqual(said.count("0123456789"), 5)

    def test_a_file_a_page_loads_that_was_not_built_is_named(self):
        with tempfile.TemporaryDirectory() as d:
            os.makedirs(os.path.join(d, "docs"))
            os.makedirs(os.path.join(d, "images"))
            for name in ("styles.0123456789.css", "images/b.0123456789.webp"):
                open(os.path.join(d, name), "w").close()
            page = os.path.join(d, "docs", "x.html")
            with open(page, "w") as f:
                f.write('''<link rel="canonical" href="https://fennecdb.com/docs/x"><link rel="stylesheet" href="../styles.0123456789.css">
<link rel="next" href="x"><link rel="prefetch" href="/docs/x"><img srcset="data:image/gif;base64,R0lGODlhAQABAAAAACw= 2x">
<img src="../images/b.0123456789.webp" srcset="../images/b.0123456789.webp 1x, ../images/c.webp 2x"><img src='../images/b.webp'>
<script src="/site.js"></script><a href="../images/gone.webp">a link, the link checker's</a><svg><use href="#mark"/></svg>
<iframe src="../studio/"></iframe><svg><image href="../images/d.webp"/></svg><pre>&lt;img src=&quot;x.png&quot;&gt;</pre>''')
            self.assertEqual(build.missing_files(d, page),
                             ["../images/c.webp", "../images/b.webp", "/site.js", "../studio/", "../images/d.webp"])
            # The 404 page answers at any address, where only a name from the root holds.
            page = os.path.join(d, "404.html")
            with open(page, "w") as f:
                f.write('<link rel="stylesheet" href="./styles.0123456789.css"><link rel="stylesheet" href="/styles.0123456789.css">')
            self.assertEqual(build.missing_files(d, page), ["./styles.0123456789.css"])


class Sweep(unittest.TestCase):
    def said(self, body, markdown=False):
        return [body[a:b] for a, b, _ in build.figures_in(body, markdown)]

    def test_a_number_with_a_unit_is_a_figure(self):
        for text, numbers in (
            ("a commit reaches a subscriber in 0.09 ms at the median", ["0.09"]),
            ("found in 14 µs, 120 µs at two", ["14", "120"]),
            ("<b>149 268/s</b>", ["149 268"]),
            ("<b>18.4 k ops/s</b>", ["18.4"]),
            ("reads at 545 k against", ["545"]),
            ("936 k rows/s and 430 k/s", ["936", "430"]),
            ("syncs, 516 a second from 16 writers", ["516"]),
            ("each user held to 1 000 requests a second", ["1 000"]),
            ("0.0.9, 46 549 bytes; the page", ["46 549"]),
            ("the image is 8.62 MB on amd64", ["8.62"]),
            ("PGlite says under 3MB gzipped", ["3"]),
            ("leads by 2% at one client", ["2"]),
            ("about 21 times the module", ["21"]),
            ("the bytes on the wire 5.25x fewer, a 3× peak", ["5.25", "3"]),
            ("a seed at 50 Mbit", ["50"]),
            ("moved by -14% and +2%", ["14", "2"]),
        ):
            self.assertEqual(self.said(f"<p>{text}</p>"), numbers, text)

    def test_a_unit_is_read_however_it_is_written(self):
        for text, numbers in (
            # over another unit
            ("the archive is read back at 400 MB/s on an M1", ["400"]),
            ("a put costs 3 ms/op, a scan 80 ns/op and 4 µs/row", ["3", "80", "4"]),
            ("needs 300 KB/row at 9 KB/s, 2 GB/h", ["300", "9", "2"]),
            # spelled out
            ("read in 40 milliseconds, 12 microseconds or 3 nanoseconds", ["40", "12", "3"]),
            ("it is 40 percent faster", ["40"]),
            ("it does 2 million reads a second", ["2"]),
            ("ahead by 3 orders of magnitude", ["3"]),
            # one letter against its number
            ("opens in 3s, 0.5s warm", ["3", "0.5"]),
            ("it does 545k reads and 1.2M ops/s", ["545", "1.2"]),
            ("is 10X faster", ["10"]),
            ("took 1200 s and 1 200 s", ["1200", "1 200"]),
            # thousands by a comma
            ("it answers in 1,234 ms", ["1,234"]),
            ("it writes 12,500 rows a second", ["12,500"]),
            # a second, shortened
            ("5000 ops/sec, 5 000 requests/sec, 250 writes per sec", ["5000", "5 000", "250"]),
            ("300 rows/ms and 40 requests a minute", ["300", "40"]),
            # behind a sign
            ("p50=0.16 ms, p99=3.9 ms", ["0.16", "3.9"]),
            ("a run of 252/487/516 ms", ["252", "487", "516"]),
        ):
            self.assertEqual(self.said(f"<p>{text}</p>"), numbers, text)

    def test_numbers_that_share_a_unit_are_each_a_figure(self):
        self.assertEqual(self.said("<b>63.5–79 ms</b> and 1.41-1.70 s"), ["63.5", "79", "1.41", "1.70"])
        self.assertEqual(self.said("(5 to 6 times smaller)"), ["5", "6"])
        self.assertEqual(self.said("<b>252 → 516/s</b>"), ["252", "516"])
        self.assertEqual(self.said("the sync is 165 and 198 KB of them"), ["165", "198"])

    def test_a_score_and_a_figure_set_against_another_have_no_unit(self):
        self.assertEqual(self.said("its nDCG@10 from 0.636 back to 0.663"), ["0.636", "0.663"])
        self.assertEqual(self.said("516 a second from 16 writers against SQLite's 258, and"), ["516", "258"])
        self.assertEqual(self.said("in 0.6 s rather than 2.6 at one rate"), ["0.6", "2.6"])
        self.assertEqual(self.said("against PostgreSQL 17, both in Docker"), [])

    def test_every_number_of_a_numeric_cell_is_a_figure(self):
        row = '<tr><td>writers, 1 / 4 / 16</td><td class="n">252 / 487 / <b>516</b></td><td class="n">not measured</td></tr>'
        self.assertEqual(self.said(row), ["252", "487", "516"])
        self.assertEqual(self.said("<dl><dt>Scenarios, 3 kinds</dt><dd><b>119</b><span>of 4</span></dd></dl>"), ["119"])
        self.assertEqual(self.said('<td class="n">252/487/<b>516</b></td><td class="n">p50=0.16 ms</td>'),
                         ["252", "487", "516", "0.16"])

    def test_a_tag_between_a_number_and_its_unit_hides_neither(self):
        self.assertEqual(self.said("the module is <b>292</b> KB brotli"), ["292"])
        self.assertEqual(self.said("<b>12 ms</b>later and <b>516</b>/s"), ["12", "516"])

    def test_what_is_no_figure(self):
        for text in (
            "checked on 2026-10-02 against version 0.5.8 at 127.0.0.1",
            "x86_64 and x86-64, sha-256, wasm32, f16, 128-dim vectors",
            "at 1, 4 and 16 clients, 100 000 documents of 30 words",
            "1 000 000 × 128 and 100 000 x 128",
            "the 1990s, a 2xx answer, $1 and k1=1.2",
            "the flag <code>--sync 250 ms</code> and <code>@ttl(30 s)</code>",
            "<pre>make ycsb   # 30 s a cell, 5 ms</pre>",
            '<canvas aria-label="from 100 ms up to 5 s"></canvas>',
            "<!-- 12 ms --><script>var t = '0.09 ms';</script><svg><text>5 MB</text></svg>",
        ):
            self.assertEqual(self.said(f"<p>{text}</p>"), [], text)

    def test_a_pages_description_is_read(self):
        page = "<!--\ntitle: t\ndescription: compiles to 353 KB of gzipped WebAssembly\n-->\n<p>none</p><!-- 5 ms -->"
        self.assertEqual(self.said(page), ["353"])

    def test_a_sign_of_less_or_more_is_no_tag(self):
        text = "reads in <1 ms at 545 k a second and a p99 of 3.9 ms, writes >500/s"
        self.assertEqual(self.said(text, markdown=True), ["1", "545", "3.9", "500"])
        self.assertEqual(self.said('<p>a <a href="/x?t=5ms">read</a> in < 1 ms, a write in > 2 ms</p>'), ["1", "2"])
        self.assertEqual(self.said('in 3 ms <img\n width="80%" src="a.png"> and 5 ms', markdown=True), ["3", "5"])

    def test_a_script_is_read_for_what_it_writes(self):
        script = (
            "// 0.6 s in, the terminal types its 3 ms\n"
            "const F = { off: 3.4, type: 3.9 }; /* a cycle of 14 s */\n"
            "const LOG = [[0.6, 17]].map(([t, id]) => [t, `GET /menu/${id}   200   0.022 ms`, P.sand2]);\n"
            "mono(c, 'https://x.example/a took 0.09 ms', 792, 300, { size: 14, alpha: a * 0.5 });\n"
            "c.fillStyle = `rgba(79,224,196,${0.14 * hi})`; // 5 MB\n"
            'mono(c, "waits 5 s at most", 40, y);\n')
        self.assertEqual([script[a:b] for a, b, _ in build.figures_in(script, script=True)], ["0.022", "0.09", "5"])
        problems = build.sweep("site/a.js", script, [(script.index("0.022"), script.index("0.022") + 5)],
                               [(r"waits 5 s at most", "a limit")])
        self.assertEqual(len(problems), 1, problems)
        self.assertTrue(problems[0].startswith("site/a.js:4: 0.09 ms is under no claim"), problems[0])

    def test_markdown_is_read_outside_its_code_and_links(self):
        text = ("| **Size** | 353 KB gzip, `--sync 250 ms` and [10 s](https://x.example/a?t=5ms&b=2%) |\n"
                "```bash\ncurl -m 30 s  # 5 MB\n```\nAt **545 k** operations a\nsecond; glibc 2.34+.")
        self.assertEqual(self.said(text, markdown=True), ["353", "10", "545", "2.34"])

    def test_a_figure_under_no_claim_is_reported_with_its_line(self):
        body = "<p>held: 0.022 ms</p>\n<p>a commit reaches it in 0.09 ms,\nRedis 7.4 beside it</p>"
        held = [(body.index("0.022"), body.index("0.022") + 5)]
        problems = build.sweep("a.html", body, held, [(r"Redis (7\.4) beside", "a version")])
        self.assertEqual(len(problems), 1, problems)
        self.assertTrue(problems[0].startswith("a.html:2: 0.09 ms is under no claim"), problems[0])
        self.assertEqual(build.sweep("a.html", body, held + [(body.index("0.09"), body.index("0.09") + 4)],
                                     [(r"Redis (7\.4) beside", "a version")]), [])

    def test_an_entry_excuses_what_its_group_matches_and_no_more(self):
        body = "<p>each cell 30 s after a 5 s warm-up took 12 ms</p>"
        problems = build.sweep("a.html", body, [], [(r"each cell (30) s after", "a setting")])
        self.assertEqual([p.split(" is under")[0] for p in problems], ["a.html:1: 5 s", "a.html:1: 12 ms"])
        problems = build.sweep("a.html", body, [], [(r"each cell 30 s after a 5 s warm-up", "a setting")])
        self.assertEqual([p.split(" is under")[0] for p in problems], ["a.html:1: 12 ms"])

    def test_a_stale_entry_fails_like_a_stale_claim(self):
        body = "<p>Redis 7.4 beside a read of 0.3 ms</p>"
        held = [(body.index("0.3"), body.index("0.3") + 3)]
        gone = build.sweep("a.html", body, held, [(r"Redis (7\.4)", "a version"), (r"Redis (6\.2)", "a version")])
        self.assertEqual(len(gone), 1, gone)
        self.assertIn("nothing matched", gone[0])
        taken = build.sweep("a.html", body, held, [(r"Redis (7\.4)", "a version"), (r"read of (0\.3) ms", "a setting")])
        self.assertEqual(len(taken), 1, taken)
        self.assertIn("excuses no figure", taken[0])
        silent = build.sweep("a.html", body, held, [(r"Redis (7\.4)", " ")])
        self.assertEqual(len(silent), 1, silent)
        self.assertIn("does not say why", silent[0])

    def test_every_entry_names_a_swept_page_and_says_why(self):
        pages = build.swept_pages()
        for rel, pattern, why in figures.NOT_MEASURED:
            self.assertIn(rel, pages, pattern)
            self.assertGreater(len(why.strip()), 10, pattern)


if __name__ == "__main__":
    unittest.main()
