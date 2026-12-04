"""Tests of tools/osv_check.py's parsing: python3 -I tools/test_osv_check.py"""
import contextlib
import datetime
import io
import json
import os
import re
import sys
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import osv_check as o  # noqa: E402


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

    def npm_report(self, vulnerabilities, total=48, dev=48):
        """A report as npm 11 writes one: its root counted in `prod`, out of `total`."""
        count = {"prod": 1 + total - dev, "dev": dev, "optional": 0, "peer": 0, "peerOptional": 0, "total": total}
        return {"auditReportVersion": 2, "vulnerabilities": vulnerabilities, "metadata": {"vulnerabilities": {}, "dependencies": count}}

    def test_npm_ignore(self):
        rep = self.npm_report({"x": {"via": [{"severity": "high", "title": "t", "url": "https://github.com/advisories/GHSA-aaaa-bbbb-cccc", "source": 1}]}})
        self.assertEqual(len(o.npm_findings(rep, {})), 1)
        self.assertEqual(o.npm_findings(rep, {"GHSA-AAAA-BBBB-CCCC": {}}), [])

    # What npm 11.19.0 wrote, exit 1 as for a finding, with no lockfile and
    # with a registry that did not answer; then what is no report at all.
    NOT_REPORTS = (
        {"error": {"code": "ENOLOCK", "summary": "This command requires an existing lockfile.", "detail": "Try creating one first with: npm i --package-lock-only"}},
        {"message": "request to https://registry.npmjs.org/-/npm/v1/security/advisories/bulk failed, reason: connect ECONNREFUSED", "error": {"summary": "", "detail": ""}},
        {}, [], None,
        {"vulnerabilities": {}},
        {"auditReportVersion": 2, "vulnerabilities": {}},
        {"auditReportVersion": 2, "vulnerabilities": {}, "metadata": {"dependencies": {"total": 1, "dev": 2}}},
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
        self.assertEqual(o.npm_findings(self.npm_report({}), {}), [])

    def run_npm(self, text, *where):
        f = tempfile.NamedTemporaryFile("w", suffix=".json", delete=False)
        f.write(text)
        f.close()
        self.addCleanup(os.unlink, f.name)
        out, argv = io.StringIO(), sys.argv
        sys.argv = ["osv_check.py", "--npm-audit", f.name, *where]
        try:
            with contextlib.redirect_stdout(out):
                code = o.main()
        finally:
            sys.argv = argv
        return code, out.getvalue()

    def test_npm_step_says_what_it_audited(self):
        code, said = self.run_npm(json.dumps(self.npm_report({})), "integrations/react")
        self.assertEqual((code, said), (0, "npm integrations/react: 0 of 48 packages audited (48 dev, left out), 0 high or critical outside the ignore list\n"))
        code, said = self.run_npm(json.dumps(self.npm_report({"x": {"via": [{"severity": "critical", "title": "t", "url": "u"}]}}, total=5, dev=2)), "web")
        self.assertEqual(code, 1)
        self.assertIn("npm web: 3 of 5 packages audited (2 dev, left out), 1 high or critical outside the ignore list\nnpm: x: t (u)\n", said)

    def test_npm_step_fails_on_an_error_report(self):
        for text in [json.dumps(r) for r in self.NOT_REPORTS] + ["", "npm error code ENOLOCK"]:
            code, said = self.run_npm(text, "web")
            self.assertEqual(code, 1, text)
            self.assertIn("audit: npm audit", said, text)
            self.assertNotIn("packages audited", said, text)

    def test_npm_step_names_npms_own_failure(self):
        # The line a red run is read by: npm's code and summary, or its message.
        lockless, unanswered = (self.run_npm(json.dumps(rep), "web")[1] for rep in self.NOT_REPORTS[:2])
        self.assertEqual(lockless, "audit: npm audit wrote no report: ENOLOCK This command requires an existing lockfile.\n")
        self.assertEqual(unanswered, "audit: npm audit wrote no report: request to https://registry.npmjs.org/-/npm/v1/security/advisories/bulk failed, reason: connect ECONNREFUSED\n")

    def test_the_workflow_omits_dev_as_the_line_says(self):
        # npm's report does not record the flags it was made under, and "N
        # dev, left out" is true only of `--omit=dev`: the one `npm audit`
        # whose report the workflow hands over passes it, or the line changes
        # with the step.
        with open(os.path.join(os.path.dirname(HERE), ".github", "workflows", "audit.yml")) as f:
            flags = re.findall(r"npm audit((?: --[\w=-]+)+)", f.read())
        self.assertEqual(flags, [" --omit=dev --json"])


if __name__ == "__main__":
    unittest.main()
