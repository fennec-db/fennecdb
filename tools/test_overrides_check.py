#!/usr/bin/env python3
"""tools/overrides_check.py over lock files written here, a few entries
each: the copy an override was written to move, back in the lock file
nested under its parent (Grafana's i18next 19.9.2, the shape `npm ci`
installs and `npm install --package-lock-only` keeps), named with its
place; the copy a parent reaches by the walk up `node_modules`, and through
a dependency's dependency; a copy no rule binds left alone; a parent
written with its version binding that version's copies and the ones its
`.` moved, only; `.`, `$name`
and a caret range read as npm reads them; a spelling the check does not
read refused, never passed; and an entry that binds no copy refused, by
its package.json and its key -- a name the lock file holds nowhere
(examples/dispatch's `tmp` and `uuid`), a parent it holds nowhere or not at
the key's version (the ws entry a newer miniflare left), a child the
parent reaches no copy of.

    python3 tools/test_overrides_check.py
"""

import importlib.util
import json
import pathlib
import tempfile
import unittest

HERE = pathlib.Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("overrides_check", HERE / "overrides_check.py")
oc = importlib.util.module_from_spec(spec)
spec.loader.exec_module(oc)


def lock(**packages):
    return {"packages": {"": {}, **{place.replace(">", "/node_modules/").replace("^", "node_modules/"): entry
                                    for place, entry in packages.items()}}}


def at(version, **dependencies):
    return {"version": version, **({"dependencies": dependencies} if dependencies else {})}


# Grafana's tree in small: `@grafana/i18n` asks i18next 26 and gets the
# root's, `i18next-pseudo` asks 19.
I18N = {"^@grafana/i18n": at("13.2.2", **{"i18next": "^26.3.6", "i18next-pseudo": "^2.2.1"}),
        "^i18next": at("26.4.3"), "^i18next-pseudo": at("2.2.1", i18next="^19.1.0")}
PSEUDO = {"overrides": {"i18next-pseudo": {"i18next": "^26.3.6"}}}


class Ranges(unittest.TestCase):
    def test_an_exact_version_is_itself_alone(self):
        self.assertTrue(oc.satisfies("8.23.1", "8.23.1"))
        self.assertFalse(oc.satisfies("8.23.2", "8.23.1"))
        self.assertTrue(oc.satisfies("5.20261023.3-beta", "5.20261023.3-beta"))

    def test_a_caret_holds_the_leftmost_number_that_is_not_zero(self):
        for version, spec, held in (("26.3.6", "^26.3.6", True), ("26.4.3", "^26.3.6", True),
                                    ("26.3.5", "^26.3.6", False), ("27.0.0", "^26.3.6", False),
                                    ("19.9.2", "^26.3.6", False), ("0.2.9", "^0.2.7", True),
                                    ("0.3.0", "^0.2.7", False), ("0.0.4", "^0.0.3", False),
                                    ("26.4.0-rc.1", "^26.3.6", False)):
            with self.subTest(version=version, spec=spec):
                self.assertIs(oc.satisfies(version, spec), held)

    def test_any_other_spelling_is_not_read(self):
        for spec in (">=26.3.4", "~1.2.3", "26.x", "*", "npm:other@1.0.0", "^26", "latest", ""):
            with self.subTest(spec=spec):
                self.assertIsNone(oc.satisfies("26.4.3", spec))


class Held(unittest.TestCase):
    def errors(self, manifest, packages):
        return oc.check(manifest, lock(**packages))[0]

    def test_the_tree_an_override_made_passes(self):
        self.assertEqual(oc.check(PSEUDO, lock(**I18N)), ([], 1))

    def test_the_copy_the_override_moved_back_under_its_parent_is_named(self):
        errors = self.errors(PSEUDO, {**I18N, "^i18next-pseudo>i18next": at("19.9.2")})
        self.assertEqual(errors, ["`i18next` is 19.9.2 at node_modules/i18next-pseudo/node_modules/i18next, "
                                  "and the override under `i18next-pseudo` asks ^26.3.6"])

    def test_the_copy_a_parent_walks_up_to_is_the_one_held(self):
        hoisted = {"^i18next-pseudo": at("2.2.1", i18next="^19.1.0"), "^i18next": at("19.9.2"),
                   "^@grafana/i18n": at("13.2.2", i18next="^26.3.6"), "^@grafana/i18n>i18next": at("26.4.3")}
        self.assertEqual(len(self.errors(PSEUDO, hoisted)), 1)
        self.assertIn("at node_modules/i18next,", self.errors(PSEUDO, hoisted)[0])

    def test_a_parents_rule_goes_down_its_whole_subtree(self):
        deep = {"^rimraf": at("3.0.2", between="^1.0.0"), "^between": at("1.0.0", glob="^7.1.3"),
                "^between>glob": at("7.2.3"), "^glob": at("14.0.7")}
        self.assertEqual(len(self.errors({"overrides": {"rimraf": {"glob": "14.0.7"}}}, deep)), 1)

    def test_a_copy_no_parent_of_the_rule_reaches_is_left(self):
        beside = {**I18N, "^other": at("1.0.0", i18next="^19.1.0"), "^other>i18next": at("19.9.2")}
        self.assertEqual(self.errors(PSEUDO, beside), [])

    def test_an_entry_at_the_top_binds_every_copy(self):
        packages = {"^basic-ftp": at("6.2.4"), "^deep": at("1.0.0"), "^deep>basic-ftp": at("5.0.5")}
        self.assertEqual(len(self.errors({"overrides": {"basic-ftp": "6.2.4"}}, packages)), 1)

    def test_a_parent_written_with_its_version_binds_that_version(self):
        rule = {"overrides": {"miniflare@5.20261023.3-beta": {"ws": "8.23.1"}}}
        self.assertEqual(len(self.errors(rule, {"^miniflare": at("5.20261023.3-beta", ws="8.21.0"),
                                                "^ws": at("8.21.0")})), 1)
        # Another version's copy, and the ws it reaches, are left alone.
        self.assertEqual(self.errors(rule, {"^miniflare": at("5.20261023.3-beta", ws="8.23.1"),
                                            "^ws": at("8.23.1"),
                                            "^other": at("1.0.0", miniflare="5.20261201.0-beta"),
                                            "^other>miniflare": at("5.20261201.0-beta", ws="8.21.0"),
                                            "^other>miniflare>ws": at("8.21.0")}), [])

    def test_a_dot_is_the_parent_and_a_dollar_the_roots_own_range(self):
        manifest = {"devDependencies": {"glob": "^14.0.6"},
                    "overrides": {"glob": "$glob", "test-exclude": {".": "^7.0.2"}}}
        self.assertEqual(self.errors(manifest, {"^glob": at("14.0.7"), "^test-exclude": at("7.0.2")}), [])
        errors = self.errors(manifest, {"^glob": at("7.2.3"), "^test-exclude": at("6.0.0")})
        self.assertEqual(len(errors), 2)

    def test_a_parent_written_with_its_version_binds_the_copy_its_dot_moved(self):
        # npm 11.19.0's lock file for send 0.18.0, which asks debug 2.6.9:
        # the entry moves that debug to 2.6.8, and npm binds the moved copy
        # by the version `.` gave it (arborist's getNodeRule), so its ms is
        # held too -- 2.1.3 hoisted, no 2.0.0 left beneath it.
        sent = {"^send": at("0.18.0", debug="2.6.9", ms="2.1.3"), "^debug": at("2.6.8", ms="2.0.0"),
                "^ms": at("2.1.3")}
        for dot in ("2.6.8", "$debug"):
            with self.subTest(dot=dot):
                rule = {"dependencies": {"debug": "2.6.8", "send": "0.18.0"},
                        "overrides": {"debug@2.6.9": {".": dot, "ms": "2.1.3"}}}
                self.assertEqual(oc.check(rule, lock(**sent)), ([], 2))
                self.assertEqual(self.errors(rule, {**sent, "^debug>ms": at("2.0.0")}),
                                 ["`ms` is 2.0.0 at node_modules/debug/node_modules/ms, "
                                  "and the override under `debug@2.6.9` asks 2.1.3"])
        # At neither version, the entry binds nothing.
        self.assertEqual(self.errors({"overrides": {"debug@2.6.9": {".": "2.6.8", "ms": "2.1.3"}}},
                                     {**sent, "^debug": at("4.4.1", ms="^2.1.3")}),
                         ["`debug@2.6.9` binds no copy: the lock file holds no `debug` at 2.6.9 nor at 2.6.8"])

    def test_a_scoped_parent_is_read_whole(self):
        rule = {"overrides": {"@typescript-eslint/typescript-estree": {"minimatch": "11.0.10"}}}
        packages = {"^@typescript-eslint/typescript-estree": at("8.38.0", minimatch="^9.0.4"),
                    "^minimatch": at("3.1.5"), "^@typescript-eslint/typescript-estree>minimatch": at("9.0.5")}
        self.assertEqual(len(self.errors(rule, packages)), 1)
        self.assertEqual(oc.named("@scope/name@1.2.3"), ("@scope/name", "1.2.3"))

    def test_a_spelling_it_does_not_read_is_refused(self):
        # Every entry binds a copy here, so the spelling is the one refusal.
        held = {"^ws": at("8.23.1"), "^miniflare": at("5.0.0", ws="^8.23.1"), "^glob": at("14.0.7"),
                "^a": at("1.0.0", b="^1.0.0"), "^b": at("1.0.0")}
        for overrides, said in (({"ws": ">=8.23.0"}, "neither"), ({"miniflare": {"ws": "8.x"}}, "neither"),
                                ({"miniflare@>=5": {"ws": "8.23.1"}}, "neither"), ({"glob": "$glob"}, "neither"),
                                # Read before the copies it binds are looked for: no miniflare is at
                                # 4.0.0, and `~5.0.0` would bind the 5.0.0 the file holds.
                                ({"miniflare@4.0.0": {".": "~5.0.0", "ws": "8.23.1"}}, "neither"),
                                ({"miniflare": {"ws@8.21.0": "8.23.1"}}, "names a version, a spelling"),
                                ({"a": {"b": {"c": "1.0.0"}}}, "a depth this check does not read")):
            with self.subTest(overrides=overrides):
                errors = self.errors({"overrides": overrides}, held)
                self.assertEqual(len(errors), 1)
                self.assertIn(said, errors[0])

    def test_an_entry_the_lock_file_holds_no_copy_of_is_refused(self):
        # examples/dispatch's, copied from the shop's `@lhci/cli` tree.
        manifest = {"overrides": {"tmp": "0.2.7", "uuid": "11.1.1", "i18next-pseudo": {"i18next": "^26.3.6"}}}
        self.assertEqual(self.errors(manifest, I18N), ["`tmp` binds no copy: the lock file holds no `tmp`",
                                                       "`uuid` binds no copy: the lock file holds no `uuid`"])

    def test_a_rule_whose_parent_the_lock_file_holds_nowhere_is_refused(self):
        rule = {"overrides": {"rimraf": {"glob": "14.0.7"}}}
        self.assertEqual(self.errors(rule, {"^glob": at("14.0.7")}),
                         ["`rimraf` binds no copy: the lock file holds no `rimraf`"])
        # The ws entry wrangler 4.171.0 left: its miniflare pins 8.23.1
        # itself, and the miniflare the key names is gone.
        rule = {"overrides": {"miniflare@5.20261023.3-beta": {"ws": "8.23.1"}}}
        self.assertEqual(self.errors(rule, {"^miniflare": at("5.20261201.0-beta", ws="8.23.1"),
                                            "^ws": at("8.23.1")}),
                         ["`miniflare@5.20261023.3-beta` binds no copy: "
                          "the lock file holds no `miniflare` at 5.20261023.3-beta"])

    def test_a_child_its_parent_reaches_no_copy_of_is_refused(self):
        # A glob is in the file, beside the parent, not beneath it.
        rule = {"overrides": {"i18next-pseudo": {"i18next": "^26.3.6", "glob": "14.0.7"}}}
        self.assertEqual(self.errors(rule, {**I18N, "^glob": at("14.0.7")}),
                         ["`glob` under `i18next-pseudo` binds no copy: "
                          "no `i18next-pseudo` the lock file holds reaches one"])

    def test_a_link_is_read_as_what_it_names(self):
        packages = {"^miniflare": {"resolved": "../miniflare", "link": True}, "^ws": at("8.21.0")}
        linked = lock(**packages)
        linked["packages"]["../miniflare"] = at("5.0.0", ws="8.21.0")
        self.assertEqual(len(oc.check({"overrides": {"miniflare": {"ws": "8.23.1"}}}, linked)[0]), 1)


class Files(unittest.TestCase):
    """What CI prints: each refusal by the package.json it is in."""

    def test_a_refusal_names_the_package_json(self):
        with tempfile.TemporaryDirectory() as root:
            root = pathlib.Path(root)
            (root / "dispatch").mkdir()
            (root / "dispatch/package.json").write_text(json.dumps({"overrides": {"tmp": "0.2.7"}}))
            (root / "dispatch/package-lock.json").write_text(json.dumps(lock(**I18N)))
            (root / "bare").mkdir()
            (root / "bare/package.json").write_text(json.dumps({"overrides": {"ws": "8.23.1"}}))
            errors, files, total = oc.read([root / "bare/package.json", root / "dispatch/package.json"], root)
        self.assertEqual(errors, ["bare/package.json: writes overrides beside no package-lock.json to hold them",
                                  "dispatch/package.json: `tmp` binds no copy: the lock file holds no `tmp`"])
        self.assertEqual((files, total), (1, 0))


if __name__ == "__main__":
    unittest.main()
