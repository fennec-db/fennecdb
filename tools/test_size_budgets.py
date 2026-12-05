#!/usr/bin/env python3
"""tools/size_budgets.py: a binary past its budget, more than 1% under it
or more than 1% from the figure the docs quote, refused, and one inside
them passed; a binary built another way held within 1% either way; an
entry no run measures refused; a browser figure a byte past its budget,
further under its measurement than its room, or with a budget its
measurement does not give, refused, and one inside its room either way
passed, the room never under a KB; then the repository's own file, each
entry's measurement inside its own budget.

    python3 tools/test_size_budgets.py
"""

import importlib.util
import json
import os
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
spec = importlib.util.spec_from_file_location("size_budgets", os.path.join(HERE, "size_budgets.py"))
check = importlib.util.module_from_spec(spec)
spec.loader.exec_module(check)

ENTRY = {"measured": 1_000_000, "budget": 1_005_000}


class Judge(unittest.TestCase):
    def test_inside_the_budget_passes(self):
        for size in (1_005_000, 1_000_000, 995_000, 994_950):
            self.assertIsNone(check.judge("fennec", ENTRY, size), size)

    def test_a_byte_past_the_budget_fails_and_says_what_to_write(self):
        why = check.judge("fennec", ENTRY, 1_005_001)
        self.assertIn("1 past its budget of 1005000", why)
        self.assertIn('"measured": 1005001, "budget": 1011000', why)
        self.assertIn("what the bytes buy", why)

    def test_more_than_one_percent_under_the_budget_asks_for_a_measurement(self):
        why = check.judge("fennec", ENTRY, 994_949)
        self.assertIn("more than 1% under its budget", why)
        self.assertIn('"measured": 994949, "budget": 1000000', why)

    def test_a_budget_moved_without_its_measurement_is_refused(self):
        # A pull request that raised the budget alone: the docs quote a
        # figure 2% off what ships.
        entry = {"measured": 1_000_000, "budget": 1_025_000}
        why = check.judge("fennec", entry, 1_020_000)
        self.assertIn("more than 1% from the 1000000 the docs quote", why)

    def test_a_budget_is_half_a_percent_up_to_a_thousand_bytes(self):
        self.assertEqual(check.budget_for(1_000_000), 1_005_000)
        self.assertEqual(check.budget_for(4_852_496), 4_877_000)
        self.assertEqual(check.budget_for(8_174_128), 8_215_000)
        # From about 200 KB up the thousand bytes stay inside the room.
        for size in (200_000, 2_848_432, 9_999_999, 123_456_789):
            self.assertIsNone(check.judge("x", {"measured": size, "budget": check.budget_for(size)}, size), size)


class Near(unittest.TestCase):
    def test_within_one_percent_either_way_passes(self):
        for size in (990_000, 1_010_000, 1_000_000):
            self.assertIsNone(check.judge_near("fennec-server", ENTRY, size), size)

    def test_further_fails_either_way(self):
        for size in (989_999, 1_010_001):
            self.assertIn("built another way", check.judge_near("fennec-server", ENTRY, size))


class Run(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.addCleanup(self.dir.cleanup)

    def binary(self, name, size):
        path = os.path.join(self.dir.name, name)
        with open(path, "wb") as f:
            f.write(b"\0" * size)
        return path

    def test_every_entry_is_measured(self):
        entries = {"a": {"measured": 1000, "budget": 1000}, "b": {"measured": 1000, "budget": 1000}}
        rows, problems = check.run(entries, [("a", self.binary("a", 1000))])
        self.assertEqual(len(rows), 1)
        self.assertEqual(problems, ["b: in tools/size-budgets.json, and this run measured no binary of it"])

    def test_near_measures_one_entry_alone(self):
        entries = {"a": {"measured": 1000, "budget": 1005}, "b": {"measured": 1000, "budget": 1005}}
        _, problems = check.run(entries, [("a", self.binary("a", 1009))], near=True)
        self.assertEqual(problems, [])

    def test_a_name_with_no_entry_and_a_missing_file_are_refused(self):
        entries = {"a": {"measured": 1000, "budget": 1000}}
        _, problems = check.run(entries, [("a", os.path.join(self.dir.name, "none")), ("zz", self.binary("zz", 1))])
        self.assertTrue(problems[0].startswith("a: "), problems)
        self.assertEqual(problems[1], "zz: no entry in tools/size-budgets.json")

    def test_the_table_names_each_binary(self):
        rows, _ = check.run({"a": {"measured": 2048, "budget": 3000}}, [("a", self.binary("a", 2048))])
        text = check.table(rows)
        self.assertIn("| `a` | 2048 | 2 | 3000 | 952 | +0.00% |", text)


BROWSER = {"measured": 299_057, "budget": 301_300}


class Browser(unittest.TestCase):
    def test_the_room_is_three_quarters_of_a_percent_and_never_under_a_kb(self):
        self.assertEqual(check.browser_room(299_057), 2_243)
        self.assertEqual(check.browser_budget_for(299_057), 301_300)
        self.assertEqual(check.browser_room(872_281), 6_543)
        # Under 136 534 bytes the KB is the wider: the client's bundle.
        self.assertEqual(check.browser_room(11_862), 1_024)
        self.assertEqual(check.browser_budget_for(11_862), 12_886)
        self.assertEqual(check.browser_room(136_533), 1_024)
        self.assertEqual(check.browser_room(136_534), 1_025)

    def test_inside_its_room_either_way_passes(self):
        for size in (301_300, 299_057, 296_814):
            self.assertIsNone(check.judge_browser("fennec.wasm", "brotli", BROWSER, size), size)

    def test_a_byte_past_the_budget_names_the_figure_and_what_to_write(self):
        why = check.judge_browser("fennec.wasm", "brotli", BROWSER, 301_301)
        self.assertTrue(why.startswith("fennec.wasm (brotli): 301301 bytes, 1 past its budget of 301300"), why)
        self.assertIn('"measured": 301301, "budget": 303561 under "browser" -> "fennec.wasm" -> '
                      '"brotli" in tools/size-budgets.json', why)
        self.assertIn("what the bytes buy", why)

    def test_a_figure_that_fell_past_its_room_is_measured_again(self):
        why = check.judge_browser("fennec.wasm", "brotli", BROWSER, 296_813)
        self.assertIn("2244 under the 299057 it was measured at, past its room of 2243", why)
        self.assertIn('"measured": 296813, "budget": 299040', why)
        self.assertNotIn("what the bytes buy", why)

    def test_a_small_figure_moves_a_kb_either_way(self):
        entry = {"measured": 11_862, "budget": 12_886}
        for size in (10_838, 11_862, 12_886):
            self.assertIsNone(check.judge_browser("app-client", "brotli", entry, size), size)
        self.assertIn("past its budget", check.judge_browser("app-client", "brotli", entry, 12_887))
        self.assertIn("past its room of 1024", check.judge_browser("app-client", "brotli", entry, 10_837))

    def test_a_budget_moved_without_its_measurement_is_refused(self):
        # A pull request that raised the budget alone, or lowered the
        # measurement alone: either way the pair is not one measurement's.
        for entry in ({"measured": 299_057, "budget": 305_000}, {"measured": 298_000, "budget": 301_300}):
            why = check.judge_browser("fennec.wasm", "brotli", entry, 299_057)
            self.assertIn(f"a budget of {entry['budget']}, where its measurement of {entry['measured']} gives", why)

    def test_every_figure_an_entry_holds_is_measured(self):
        entries = {"studio": {"gzip": {"measured": 76_895, "budget": 77_919}},
                   "app": {"brotli": {"measured": 15_734, "budget": 16_758}}}
        rows, problems = check.run_browser(entries, {("studio", "gzip"): 76_900, ("studio", "raw"): 9,
                                                     ("app", "brotli"): None})
        self.assertEqual([r[0] for r in rows], ["studio (gzip)"])
        self.assertEqual(problems, ["app (brotli): in tools/size-budgets.json, and this run measured no figure of it"])
        _, problems = check.run_browser(entries, {("studio", "gzip"): 78_000, ("app", "brotli"): 15_734})
        self.assertEqual(len(problems), 1)
        self.assertTrue(problems[0].startswith("studio (gzip): 78000 bytes, 81 past its budget"), problems)

    def test_the_table_names_each_figure(self):
        rows, _ = check.run_browser({"client": {"brotli": {"measured": 76_178, "budget": 77_202}}},
                                    {("client", "brotli"): 76_178})
        self.assertIn("| `client (brotli)` | 76178 | 74 | 77202 | 1024 | +0.00% |", check.table(rows, "figure"))


class TheFile(unittest.TestCase):
    def test_each_entry_passes_its_own_measurement(self):
        with open(check.FILE, encoding="utf-8") as f:
            data = json.load(f)
        self.assertTrue(data["binaries"])
        for name, entry in data["binaries"].items():
            self.assertIsInstance(entry["measured"], int, name)
            self.assertIsInstance(entry["budget"], int, name)
            self.assertTrue(entry["build"], name)
            self.assertIsNone(check.judge(name, entry, entry["measured"]), name)
        # The image's figure is fennec-server's (site/build.py).
        self.assertIn("fennec-server", data["binaries"])

    def test_each_browser_figure_passes_its_own_measurement(self):
        with open(check.FILE, encoding="utf-8") as f:
            browser = json.load(f)["browser"]
        # What site/build.py measures, and the compressions the docs quote
        # of each: a figure left out would be held by nothing.
        self.assertEqual({name: [k for k in check.COMPRESSIONS if k in e] for name, e in browser.items()}, {
            "fennec.wasm": ["raw", "gzip", "brotli"],
            "fennec-lite.wasm": ["raw", "gzip", "brotli"],
            "fennec-min.wasm": ["raw", "gzip", "brotli"],
            "client": ["raw", "gzip", "brotli"],
            "app-client": ["raw", "gzip", "brotli"],
            "app": ["brotli"],
            "studio": ["gzip"],
        })
        for name, entry in browser.items():
            self.assertTrue(entry["of"], name)
            for kind in check.COMPRESSIONS:
                if kind in entry:
                    e = entry[kind]
                    self.assertIsInstance(e["measured"], int, name)
                    self.assertEqual(e["budget"], check.browser_budget_for(e["measured"]), (name, kind))
                    self.assertIsNone(check.judge_browser(name, kind, e, e["measured"]), (name, kind))


if __name__ == "__main__":
    unittest.main()
