"""Tests of tools/osv_check.py's parsing: python3 -I tools/test_osv_check.py"""
import contextlib
import datetime
import io
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import textwrap
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import osv_check as o  # noqa: E402


def npm_step():
    """audit.yml's text, and its npm step's `run:` as it stands there."""
    with open(os.path.join(os.path.dirname(HERE), ".github", "workflows", "audit.yml")) as f:
        text = f.read()
    return text, text.split("      - name: npm audit of each published npm package\n        run: |\n", 1)[1].split("\n      - uses:", 1)[0]


class Gradle(unittest.TestCase):
    def test_parses_all_shipped_configurations(self):
        self.assertEqual(o.maven_deps('api("a:b:1")\nimplementation("c:d:2")\nruntimeOnly("e:f:3")'), [("a:b", "1"), ("c:d", "2"), ("e:f", "3")])

    def test_unparsed_line_fails(self):
        for text in ('implementation(project(":x"))', 'api("a:b")', "implementation(libs.x)", 'compileOnly(group = "a", name = "b")'):
            with self.assertRaises(o.AuditError, msg=text):
                o.maven_deps(text)

    def test_variable_version_fails(self):
        for text in ('api("a:b:$v")', 'api("a:b:${v}")'):
            with self.assertRaises(o.AuditError, msg=text):
                o.maven_deps(text)

    def test_test_dependencies_are_not_audited(self):
        self.assertEqual(o.maven_deps('testImplementation("a:b:1")'), [])


class Pub(unittest.TestCase):
    V = ["0.2.9", "0.3.0", "0.3.7", "0.4.0", "1.0.0", "1.4.2", "2.0.0"]

    def test_caret_on_zero_minor(self):
        self.assertEqual(o.pick_pub(self.V, "^0.3.0"), "0.3.7")
        self.assertEqual(o.pick_pub(self.V, "^0.3"), "0.3.7")

    def test_caret_on_zero_zero(self):
        self.assertEqual(o.pick_pub(["0.0.3", "0.0.4"], "^0.0.3"), "0.0.3")

    def test_caret_on_major(self):
        self.assertEqual(o.pick_pub(self.V, "^1.0.0"), "1.4.2")

    def test_nothing_admitted_fails(self):
        with self.assertRaises(o.AuditError):
            o.pick_pub(self.V, "^3.0.0")


class Ignores(unittest.TestCase):
    def write(self, entries):
        f = tempfile.NamedTemporaryFile("w", suffix=".json", delete=False)
        json.dump({"ignore": entries}, f)
        f.close()
        self.addCleanup(os.unlink, f.name)
        return f.name

    def entry(self, expires):
        return {"id": "GHSA-aaaa-bbbb-cccc", "package": "p", "reason": "r", "expires": expires}

    def test_expired_fails(self):
        with self.assertRaises(o.AuditError):
            o.load_ignores(self.write([self.entry("2026-01-01")]), datetime.date(2026, 2, 1))

    def test_live_entry_is_honoured(self):
        ig = o.load_ignores(self.write([self.entry("2026-12-31")]), datetime.date(2026, 2, 1))
        self.assertTrue(o.ignored(["ghsa-aaaa-bbbb-cccc"], ig))

    def test_missing_field_fails(self):
        with self.assertRaises(o.AuditError):
            o.load_ignores(self.write([{"id": "CVE-2026-0001", "package": "p"}]))

    def test_shipped_list_loads(self):
        o.load_ignores()


class Others(unittest.TestCase):
    def test_nuget_unfetched_data_fails(self):
        self.assertTrue(o.nuget_findings("warning NU1900: Error occurred while getting package vulnerability data", {}))
        self.assertTrue(o.nuget_findings("restored, nothing printed", {}))
        self.assertEqual(o.nuget_findings("The given project `F` has no vulnerable packages given the current sources.", {}), [])

    def npm_report(self, vulnerabilities, total=12, dev=0, peer=12):
        """A report as npm 11 writes one: its root counted in `prod`, out of
        `total`. The default is the tree a user of @fennecdb/langchain
        installs: its peer and the peer's own, nothing dev."""
        count = {"prod": 1 + total - dev - peer, "dev": dev, "optional": 0, "peer": peer, "peerOptional": 0, "total": total}
        return {"auditReportVersion": 2, "vulnerabilities": vulnerabilities, "metadata": {"vulnerabilities": {}, "dependencies": count}}

    def test_npm_ignore(self):
        rep = self.npm_report({"x": {"via": [{"severity": "high", "title": "t", "url": "https://github.com/advisories/GHSA-aaaa-bbbb-cccc", "source": 1}]}})
        self.assertEqual(len(o.npm_findings(rep, {})), 1)
        self.assertEqual(o.npm_findings(rep, {"GHSA-AAAA-BBBB-CCCC": {}}), [])
        self.assertEqual(o.npm_gate(rep, "web", {})[1], 1)
        self.assertEqual(o.npm_gate(rep, "web", {"GHSA-AAAA-BBBB-CCCC": {}}),
                         (["npm web: 12 packages a user installs audited (12 peer), 0 high or critical outside the ignore list"], 0))

    # What npm 11.19.0 wrote, exit 1 as for a finding, with no lockfile and
    # with a registry that did not answer; then what is no report at all.
    NOT_REPORTS = (
        {"error": {"code": "ENOLOCK", "summary": "This command requires an existing lockfile.", "detail": "Try creating one first with: npm i --package-lock-only"}},
        {"message": "request to https://registry.npmjs.org/-/npm/v1/security/advisories/bulk failed, reason: connect ECONNREFUSED", "error": {"summary": "", "detail": ""}},
        {}, [], None,
        {"vulnerabilities": {}},
        {"auditReportVersion": 2, "vulnerabilities": {}},
        {"auditReportVersion": 2, "vulnerabilities": {}, "metadata": {"dependencies": {"total": 1, "dev": 2, "peer": 0}}},
        {"auditReportVersion": 2, "vulnerabilities": {}, "metadata": {"dependencies": {"total": 1, "dev": 0, "peer": 2}}},
        {"auditReportVersion": 2, "vulnerabilities": {}, "metadata": {"dependencies": {"total": 1, "dev": 0}}},
        {"actions": [], "advisories": {}, "metadata": {"vulnerabilities": {"high": 0}, "dependencies": 12}},
    )

    def test_npm_error_report_fails(self):
        # Each report above also lacks a field the check of its shape asks
        # for. These two are whole but for the one key, so only the line that
        # refuses `error` or another version stands between them and a clean
        # answer.
        whole = (dict(self.npm_report({}), error={}), dict(self.npm_report({}), auditReportVersion=3))
        for rep in self.NOT_REPORTS + whole:
            with self.assertRaises(o.AuditError, msg=repr(rep)):
                o.npm_findings(rep, {})
            with self.assertRaises(o.AuditError, msg=repr(rep)):
                o.npm_advisories(rep)
        self.assertEqual(o.npm_findings(self.npm_report({}), {}), [])

    def run_npm(self, text, *where, mode="--npm-audit"):
        f = tempfile.NamedTemporaryFile("w", suffix=".json", delete=False)
        f.write(text)
        f.close()
        self.addCleanup(os.unlink, f.name)
        return self.run_tool(mode, f.name, *where)

    def run_tool(self, *args):
        out, argv = io.StringIO(), sys.argv
        sys.argv = ["osv_check.py", *args]
        try:
            with contextlib.redirect_stdout(out):
                code = o.main()
        finally:
            sys.argv = argv
        return code, out.getvalue()

    def test_npm_step_says_what_it_audited(self):
        code, said = self.run_npm(json.dumps(self.npm_report({})), "integrations/langchain")
        self.assertEqual((code, said), (0, "npm integrations/langchain: 12 packages a user installs audited (12 peer), 0 high or critical outside the ignore list\n"))
        code, said = self.run_npm(json.dumps(self.npm_report({}, total=1, peer=1)), "integrations/react")
        self.assertEqual((code, said), (0, "npm integrations/react: 1 package a user installs audited (1 peer), 0 high or critical outside the ignore list\n"))
        code, said = self.run_npm(json.dumps(self.npm_report({"x": {"via": [{"severity": "critical", "title": "t", "url": "u"}]}}, total=5, peer=2)), "web")
        self.assertEqual((code, said), (1, "npm web: 5 packages a user installs audited (2 peer), 1 high or critical outside the ignore list\nnpm: x: t (u)\n"))

    def test_the_gate_refuses_a_report_of_the_packages_own_lockfile(self):
        # A package's own lockfile flags a peer dev where it is a
        # devDependency too, and `--omit=dev` then leaves it and its tree out
        # (48 of @fennecdb/react's 48, `react` among them): a report counting
        # a dev package is not of what a user installs, whatever it found.
        for rep in (self.npm_report({}, total=48, dev=48, peer=0), self.npm_report({}, total=13, dev=1, peer=12)):
            code, said = self.run_npm(json.dumps(rep), "integrations/react")
            self.assertEqual(code, 1, said)
            self.assertIn("npm integrations/react: not audited: npm audit's report counts ", said)
            self.assertIn(" as dev: the gate reads the tree of what a user installs (--npm-manifest)", said)
            self.assertNotIn("a user installs audited", said)

    def test_npm_step_fails_on_an_error_report(self):
        for text in [json.dumps(r) for r in self.NOT_REPORTS] + ["", "npm error code ENOLOCK"]:
            code, said = self.run_npm(text, "web")
            self.assertEqual(code, 1, text)
            self.assertIn("npm web: not audited: npm audit", said, text)
            self.assertNotIn("a user installs audited", said, text)
        code, said = self.run_tool("--npm-audit", os.path.join(tempfile.gettempdir(), "no-such-audit.json"), "web")
        self.assertEqual(code, 1)
        self.assertIn("npm web: not audited: npm audit wrote no JSON to ", said)

    def test_npm_step_names_npms_own_failure(self):
        # The line a red run is read by: npm's code and summary, or its message.
        lockless, unanswered = (self.run_npm(json.dumps(rep), "web")[1] for rep in self.NOT_REPORTS[:2])
        self.assertEqual(lockless, "npm web: not audited: npm audit wrote no report: ENOLOCK This command requires an existing lockfile.\n")
        self.assertEqual(unanswered, "npm web: not audited: npm audit wrote no report: request to https://registry.npmjs.org/-/npm/v1/security/advisories/bulk failed, reason: connect ECONNREFUSED\n")

    # What npm 11.19.0 wrote to stdout under `npm install --package-lock-only
    # --json`, exit 1, on 2026-12-12: a peer range no version satisfies
    # (`react` `>=999`), a dependency whose peer conflicts with the root's
    # (`react-dom` 18.3.1 beside a peer `react` 17.0.2; its detail cut before
    # the path of the report it names), and `--registry` at a closed local
    # port (after 70 s of its retries).
    UNRESOLVED = (
        ({"error": {"code": "ETARGET", "summary": "No matching version found for react@>=999.",
                    "detail": "In most cases you or one of your dependencies are requesting a package version that doesn't exist."}},
         "ETARGET No matching version found for react@>=999."),
        ({"error": {"code": "ERESOLVE", "summary": "unable to resolve dependency tree",
                    "detail": "While resolving: p@1.0.0\nFound: react@17.0.2\nnode_modules/react\n  peer react@\"17.0.2\" from the root project\n\n"
                              "Could not resolve dependency:\npeer react@\"^18.3.1\" from react-dom@18.3.1\n"}},
         "ERESOLVE unable to resolve dependency tree"),
        ({"error": {"code": "ECONNREFUSED", "summary": "FetchError: request to http://127.0.0.1:9/react failed, reason: connect ECONNREFUSED 127.0.0.1:9",
                    "detail": "If you are behind a proxy, please make sure that the 'proxy' config is set properly.  See: 'npm help config'"}},
         "ECONNREFUSED FetchError: request to http://127.0.0.1:9/react failed, reason: connect ECONNREFUSED 127.0.0.1:9"),
    )

    def test_an_unresolved_tree_is_not_audited_with_npms_reason(self):
        for written, said in self.UNRESOLVED:
            code, out = self.run_npm(json.dumps(written, indent=2), "integrations/react", mode="--npm-unresolved")
            self.assertEqual((code, out), (1, f"npm integrations/react: not audited: npm could not resolve what a user installs: {said}\n"))
        # A summary of several lines is one line here too.
        code, out = self.run_npm(json.dumps({"error": {"code": "E1", "summary": "a\n  b"}}), "web", mode="--npm-unresolved")
        self.assertEqual((code, out), (1, "npm web: not audited: npm could not resolve what a user installs: E1 a b\n"))
        # npm wrote nothing it could be read by: the line says where its own
        # words are, and still fails.
        for text in ("", "{", "[]", "{}", json.dumps({"error": {"code": ""}})):
            code, out = self.run_npm(text, "web", mode="--npm-unresolved")
            self.assertEqual(code, 1, text)
            self.assertRegex(out, r"^npm web: not audited: npm could not resolve what a user installs: it wrote no error as JSON to \S+; its own lines are above\n$")
        code, out = self.run_tool("--npm-unresolved", os.path.join(tempfile.gettempdir(), "no-such-install.json"), "web")
        self.assertEqual(code, 1)
        self.assertIn("it wrote no error as JSON to ", out)

    # --- what a user installs ---------------------------------------------

    def test_a_users_manifest_is_its_dependencies_and_its_peers(self):
        package = {
            "name": "@fennecdb/react", "version": "1.0.0", "main": "index.js", "scripts": {"test": "node --test"},
            "dependencies": {"a": "^1"}, "optionalDependencies": {"b": "^2"},
            "peerDependencies": {"react": ">=18", "@fennecdb/web": ">=0.1.5"},
            "peerDependenciesMeta": {"@fennecdb/web": {"optional": True}},
            "devDependencies": {"jsdom": "^27.0.0", "react": "^19.0.0"}, "overrides": {"a": "1.0.0"},
        }
        self.assertEqual(o.npm_user_manifest(package), {
            "name": "@fennecdb/react", "version": "1.0.0", "dependencies": {"a": "^1"}, "optionalDependencies": {"b": "^2"},
            "peerDependencies": {"react": ">=18", "@fennecdb/web": ">=0.1.5"},
            "peerDependenciesMeta": {"@fennecdb/web": {"optional": True}},
        })
        self.assertEqual(o.npm_user_manifest({"name": "@fennecdb/web", "version": "1.0.0", "files": []}), {"name": "@fennecdb/web", "version": "1.0.0"})
        for bad in ({}, [], None, {"version": "1.0.0"}, {"name": ""}, {"name": "p", "peerDependencies": ["react"]}, {"name": "p", "dependencies": "a"}):
            with self.assertRaises(o.AuditError, msg=repr(bad)):
                o.npm_user_manifest(bad)

    PUBLISHED = ("web", "integrations/react", "integrations/cloudflare", "integrations/langchain")

    def test_the_published_packages_peers_are_in_what_the_gate_resolves(self):
        # The four as they stand: no dev dependency is handed to npm, and
        # every peer is.
        for d in self.PUBLISHED:
            path = os.path.join(os.path.dirname(HERE), d, "package.json")
            with open(path) as f:
                package = json.load(f)
            code, said = self.run_tool("--npm-manifest", path)
            self.assertEqual(code, 0, said)
            user = json.loads(said)
            self.assertNotIn("devDependencies", user)
            self.assertEqual(user.get("peerDependencies"), package.get("peerDependencies"))
            self.assertEqual(user.get("dependencies"), package.get("dependencies"))

    def test_a_manifest_that_is_none_fails(self):
        for text, why in (("", " is no JSON"), ("{", " is no JSON"), ("[]", "no package.json: it names no package")):
            f = tempfile.NamedTemporaryFile("w", suffix=".json", delete=False)
            f.write(text)
            f.close()
            self.addCleanup(os.unlink, f.name)
            # The refusal goes where the step's log is: stdout is the
            # manifest, which audit.yml writes into the tree npm resolves.
            err = io.StringIO()
            with contextlib.redirect_stderr(err):
                code, said = self.run_tool("--npm-manifest", f.name)
            self.assertEqual(code, 1, text)
            self.assertEqual(said, "", "nothing where the manifest goes")
            self.assertIn("audit: ", err.getvalue())
            self.assertIn(why, err.getvalue())

    # --- the dev line -----------------------------------------------------

    # What npm 11.19.0 wrote of @fennecdb/cloudflare's lockfile on 2026-12-07,
    # cut to what is read: one advisory, an object under the package it is
    # of and a name under the two above it.
    WS = {"source": 1251030, "name": "ws", "dependency": "ws", "title": "ws: Memory exhaustion DoS via unbounded automatic pong responses",
          "url": "https://github.com/advisories/GHSA-37g9-w4hg-h9qr", "severity": "high", "range": ">=8.0.0 <8.23.0"}
    WRANGLERS = {
        "miniflare": {"name": "miniflare", "severity": "high", "isDirect": False, "via": ["ws"], "effects": ["wrangler"]},
        "wrangler": {"name": "wrangler", "severity": "high", "isDirect": True, "via": ["miniflare"], "effects": []},
        "ws": {"name": "ws", "severity": "high", "isDirect": False, "via": [WS], "effects": ["miniflare"]},
    }

    def test_the_dev_line_counts_and_fails_nothing(self):
        code, said = self.run_npm(json.dumps(self.npm_report({}, total=48, dev=48, peer=0)), "integrations/react", mode="--npm-audit-dev")
        self.assertEqual((code, said), (0, "npm integrations/react dev: 48 packages of its lockfile audited (48 dev), 0 advisories; fails nothing\n"))
        rep = self.npm_report(self.WRANGLERS, total=91, dev=91, peer=0)
        code, said = self.run_npm(json.dumps(rep), "integrations/cloudflare", mode="--npm-audit-dev")
        self.assertEqual((code, said), (0, (
            "npm integrations/cloudflare dev: 91 packages of its lockfile audited (91 dev), 1 advisory (1 high) in 3 packages; fails nothing\n"
            "npm dev: ws: ws: Memory exhaustion DoS via unbounded automatic pong responses (high, https://github.com/advisories/GHSA-37g9-w4hg-h9qr)\n")))
        # The same report at the gate, were wrangler what a user installs: red.
        code, said = self.run_npm(json.dumps(self.npm_report(self.WRANGLERS, total=91, dev=0, peer=0)), "integrations/cloudflare")
        self.assertEqual(code, 1)
        self.assertIn("91 packages a user installs audited (0 peer), 1 high or critical outside the ignore list\nnpm: ws: ws: Memory exhaustion", said)

    def test_the_dev_line_names_each_advisory_once_the_gravest_first(self):
        low = {"source": 7, "title": "l", "url": "https://github.com/advisories/GHSA-llll-llll-llll", "severity": "low"}
        critical = {"source": 9, "title": "c", "url": "https://github.com/advisories/GHSA-cccc-cccc-cccc", "severity": "critical"}
        moderate = {"source": 8, "title": "m", "url": "https://github.com/advisories/GHSA-mmmm-mmmm-mmmm", "severity": "moderate"}
        rep = self.npm_report({"a": {"via": [low, self.WS, "b"]}, "b": {"via": [critical, self.WS]}, "c": {"via": [moderate]}}, total=3, dev=2, peer=0)
        self.assertEqual(o.npm_dev(rep, "web"), [
            "npm web dev: 3 packages of its lockfile audited (2 dev), 4 advisories (1 critical, 1 high, 1 moderate, 1 low) in 3 packages; fails nothing",
            "npm dev: b: c (critical, https://github.com/advisories/GHSA-cccc-cccc-cccc)",
            "npm dev: a: ws: Memory exhaustion DoS via unbounded automatic pong responses (high, https://github.com/advisories/GHSA-37g9-w4hg-h9qr)",
            "npm dev: c: m (moderate, https://github.com/advisories/GHSA-mmmm-mmmm-mmmm)",
            "npm dev: a: l (low, https://github.com/advisories/GHSA-llll-llll-llll)",
        ])

    def test_the_dev_line_fails_nothing_where_npm_wrote_no_report(self):
        for text in [json.dumps(r) for r in self.NOT_REPORTS] + ["", "npm error code ENOLOCK"]:
            code, said = self.run_npm(text, "web", mode="--npm-audit-dev")
            self.assertEqual(code, 0, text)
            self.assertIn("npm web dev: not audited: npm audit", said, text)
            self.assertTrue(said.endswith("; fails nothing\n"), said)
            self.assertNotIn("of its lockfile audited", said, text)
        # `npm install` failed in the copy, and `npm audit` never ran.
        code, said = self.run_tool("--npm-audit-dev", os.path.join(tempfile.gettempdir(), "no-such-audit.json"), "web")
        self.assertEqual(code, 0)
        self.assertIn("npm web dev: not audited: npm audit wrote no JSON to ", said)

    def test_the_lines_reach_a_jobs_summary(self):
        # Each line indented, which Markdown shows as written: an advisory's
        # title is its author's text, and one line whatever it holds.
        summary = tempfile.NamedTemporaryFile("w", suffix=".md", delete=False)
        summary.close()
        self.addCleanup(os.unlink, summary.name)
        titled = dict(self.WS, title="a `title`\n# of <b>two</b> lines")
        gate = self.npm_report({"ws": {"via": [titled]}}, total=1, peer=1)
        code, said = self.run_npm(json.dumps(gate), "web", "--summary", summary.name)
        self.assertEqual(code, 1)
        code, dev = self.run_npm(json.dumps(self.npm_report({}, total=48, dev=48, peer=0)), "--summary", summary.name, "web", mode="--npm-audit-dev")
        self.assertEqual((code, dev), (0, "npm web dev: 48 packages of its lockfile audited (48 dev), 0 advisories; fails nothing\n"))
        code, unread = self.run_npm("", "web", "--summary", summary.name)
        self.assertEqual((code, unread[:22]), (1, "npm web: not audited: "))
        with open(summary.name) as f:
            self.assertEqual(f.read().splitlines(), [
                "    npm web: 1 package a user installs audited (1 peer), 1 high or critical outside the ignore list",
                "    npm: ws: a `title` # of <b>two</b> lines (https://github.com/advisories/GHSA-37g9-w4hg-h9qr)",
                "    npm web dev: 48 packages of its lockfile audited (48 dev), 0 advisories; fails nothing",
                "    " + unread.strip(),
            ])

    # --- the workflow's step ----------------------------------------------

    STEP = """\
failed=0
for d in web integrations/react integrations/cloudflare integrations/langchain; do
user="$RUNNER_TEMP/audit-$(basename "$d")-user"
dev="$RUNNER_TEMP/audit-$(basename "$d")-dev"
mkdir -p "$user" "$dev"
python3 -I workflow/tools/osv_check.py --npm-manifest "$d/package.json" > "$user/package.json"
if (cd "$user" && npm install --package-lock-only --ignore-scripts --no-audit --no-fund --json > install.json); then
(cd "$user" && npm audit --json > audit.json || true)
python3 -I workflow/tools/osv_check.py --npm-audit "$user/audit.json" "$d" --summary "$GITHUB_STEP_SUMMARY" || failed=1
else
failed=1
python3 -I workflow/tools/osv_check.py --npm-unresolved "$user/install.json" "$d" --summary "$GITHUB_STEP_SUMMARY" || true
fi
cp "$d/package.json" "$dev/"
if [ -f "$d/package-lock.json" ]; then cp "$d/package-lock.json" "$dev/"; fi
(cd "$dev" && npm install --package-lock-only --ignore-scripts --no-audit --no-fund >/dev/null && npm audit --json > audit.json || true)
python3 -I workflow/tools/osv_check.py --npm-audit-dev "$dev/audit.json" "$d" --summary "$GITHUB_STEP_SUMMARY"
done
exit "$failed"
"""

    def test_the_workflow_audits_what_each_line_says(self):
        # npm's report records neither the manifest it was made from nor a
        # flag npm was given. "A user installs" is true only of `npm audit`
        # with no `--omit`, over the tree npm resolves of --npm-manifest's
        # output with no lockfile beside it; "of its lockfile", of the same
        # over the package's own two files; and "fails nothing", of a line
        # whose exit the step does not read. So the step is held whole: a
        # change of it is a change of the lines, and of this.
        text, step = npm_step()
        self.assertEqual([line.strip() for line in step.splitlines() if line.strip()], self.STEP.splitlines())
        self.assertEqual(re.findall(r"npm audit((?: --[\w=-]+)*)", step), [" --json", " --json"])
        # The tool, its tests and the list are the workflow's own commit's,
        # under workflow/: no step runs the audited tree's copy.
        self.assertEqual(re.findall(r"python3 -I (?!workflow/tools/)\S+", text), [])
        self.assertIn("python3 -I workflow/tools/test_osv_check.py", text)


class TheStep(unittest.TestCase):
    """audit.yml's npm step run as a runner runs a `run:` with no `shell:`
    (`bash -e`), over the four published package.json files, with a
    stand-in for npm on PATH: `install` writes a lockfile, or, in the copy
    of what a user of $UNRESOLVED installs, fails as npm 11.19.0 did on a
    peer range no version satisfies; `audit` writes a clean report."""

    NPM = """#!/bin/sh
case "$1 ${PWD##*/}" in
  "install audit-$UNRESOLVED-user")
    echo "npm error code ETARGET" >&2
    printf '%s\\n' "$INSTALL_ERROR"
    exit 1 ;;
  install*) echo '{}' > package-lock.json; echo '{"added": 0}' ;;
  audit*) printf '%s\\n' "$REPORT" ;;
  *) echo "npm stand-in: $*" >&2; exit 2 ;;
esac
"""
    REPORT = {"auditReportVersion": 2, "vulnerabilities": {}, "metadata": {"vulnerabilities": {}, "dependencies": {
        "prod": 1, "dev": 0, "optional": 0, "peer": 0, "peerOptional": 0, "total": 0}}}

    def run_step(self, unresolved):
        step = npm_step()[1]
        root = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, root)
        for d in Others.PUBLISHED:
            os.makedirs(os.path.join(root, d))
            shutil.copy(os.path.join(os.path.dirname(HERE), d, "package.json"), os.path.join(root, d))
        os.makedirs(os.path.join(root, "workflow", "tools"))
        for f in ("osv_check.py", "audit-ignore.json"):
            shutil.copy(os.path.join(HERE, f), os.path.join(root, "workflow", "tools"))
        os.makedirs(os.path.join(root, "bin"))
        os.makedirs(os.path.join(root, "runner"))
        with open(os.path.join(root, "bin", "npm"), "w") as f:
            f.write(self.NPM)
        os.chmod(os.path.join(root, "bin", "npm"), 0o755)
        with open(os.path.join(root, "step.sh"), "w") as f:
            f.write(textwrap.dedent(step))
        summary = os.path.join(root, "summary.md")
        env = {k: v for k, v in os.environ.items() if not k.startswith(("GITHUB_", "RUNNER_", "npm_"))}
        env.update(PATH=os.path.join(root, "bin") + os.pathsep + env.get("PATH", ""), RUNNER_TEMP=os.path.join(root, "runner"),
                   GITHUB_STEP_SUMMARY=summary, UNRESOLVED=unresolved, REPORT=json.dumps(self.REPORT),
                   INSTALL_ERROR=json.dumps(Others.UNRESOLVED[0][0], indent=2))
        got = subprocess.run(["bash", "--noprofile", "--norc", "-e", "step.sh"], cwd=root, env=env, capture_output=True, text=True, timeout=120)
        with open(summary) as f:
            return got, f.read().splitlines()

    def lines(self, unresolved):
        out = []
        for d in Others.PUBLISHED:
            if d.endswith("/" + unresolved):
                out.append(f"npm {d}: not audited: npm could not resolve what a user installs: ETARGET No matching version found for react@>=999.")
            else:
                out.append(f"npm {d}: 0 packages a user installs audited (0 peer), 0 high or critical outside the ignore list")
            out.append(f"npm {d} dev: 0 packages of its lockfile audited (0 dev), 0 advisories; fails nothing")
        return out

    def test_every_package_is_read_and_audited(self):
        got, summary = self.run_step("none")
        self.assertEqual((got.returncode, got.stdout.splitlines()), (0, self.lines("none")), got.stderr)
        self.assertEqual(summary, ["    " + line for line in self.lines("none")])

    def test_a_tree_npm_could_not_resolve_is_named_and_the_next_package_read(self):
        # @fennecdb/react's, the second of four: its gate line is npm's
        # reason, its dev line and the two packages after it are read, and
        # the step fails once they are.
        got, summary = self.run_step("react")
        self.assertEqual(got.returncode, 1, got.stderr)
        self.assertEqual(got.stdout.splitlines(), self.lines("react"))
        self.assertEqual(summary, ["    " + line for line in self.lines("react")])
        self.assertIn("npm error code ETARGET", got.stderr)


if __name__ == "__main__":
    unittest.main()
