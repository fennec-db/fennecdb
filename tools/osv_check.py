#!/usr/bin/env python3
"""Ask OSV (api.osv.dev) about the runtime dependencies of the Kotlin and Dart
packages packages.yml publishes; any known advisory fails the run. It also
holds the audit's ignore list (tools/audit-ignore.json) and reads the other
audit tools' output against it, so one list covers every ecosystem.

An npm package is audited twice. The gate is what a user of it installs:
its package.json as npm resolves it for them -- its dependencies and its
peers, without its devDependencies or its lockfile, neither of which leaves
the repository (`--npm-manifest`, then `--npm-audit` of that tree's report).
Beside it, the package's own lockfile, dev dependencies and all, is read
on a line that counts its advisories and fails nothing (`--npm-audit-dev`):
a test runner's advisory reaches no user, and the weekly run still shows it.

Neither the Kotlin nor the Dart package keeps a lockfile (pubspec.lock is ignored: a library's
consumers resolve their own), so the check reads what the manifests declare:
Maven coordinates are pinned in the Gradle files, and a Dart constraint is
resolved to the newest version it admits, as a consumer's `pub get` would.

    python3 tools/osv_check.py [--self-test]       # Kotlin and Dart, by OSV
    python3 tools/osv_check.py --ignores           # the list alone: an entry past its expiry fails
    python3 tools/osv_check.py --npm-manifest FILE     # a package.json as a user's install resolves it, to stdout
    python3 tools/osv_check.py --npm-audit FILE [DIR]  # `npm audit --json` of that manifest's tree, DIR's package: the gate
    python3 tools/osv_check.py --npm-audit-dev FILE [DIR]  # `npm audit --json` of DIR's own lockfile: counted, fails nothing
    python3 tools/osv_check.py --npm-unresolved FILE [DIR]  # `npm install --json` that failed on that manifest: the gate's not-audited line
    ... --summary FILE                             # with any of the three: the lines appended to FILE too (a job's summary)
    python3 tools/osv_check.py --govulncheck FILE  # `govulncheck -format json` output
    python3 tools/osv_check.py --nuget FILE        # `dotnet list package --vulnerable` text
"""
import datetime
import json
import os
import re
import sys
import time
import urllib.request

GRADLE = ["integrations/kotlin/fennecdb/build.gradle.kts", "integrations/kotlin/android/build.gradle.kts"]
PUBSPECS = ["integrations/dart/fennecdb/pubspec.yaml", "integrations/dart/fennecdb_flutter/pubspec.yaml"]
IGNORES = os.path.join(os.path.dirname(os.path.abspath(__file__)), "audit-ignore.json")
# Every configuration whose dependency may reach a consumer or its build; a
# line of one that is not read into a coordinate fails rather than goes
# unaudited.
DEP_LINE = re.compile(r"^\s*(?:api|implementation|compileOnly|runtimeOnly)\(", re.M)
MAVEN = re.compile(r'^\s*(?:api|implementation|compileOnly|runtimeOnly)\(\s*"([^":]+):([^":]+):([^"]+)"\s*\)', re.M)
ADVISORY = re.compile(r"\b(GHSA-[0-9a-z]{4}-[0-9a-z]{4}-[0-9a-z]{4}|CVE-\d{4}-\d{4,}|GO-\d{4}-\d{4,}|OSV-[\w-]+)\b", re.I)


class AuditError(Exception):
    pass


def maven_deps(text):
    """The coordinates of the dependency lines; a line that is not one, or
    whose version is a variable, raises: it would otherwise go unaudited."""
    found = MAVEN.findall(text)
    lines = len(DEP_LINE.findall(text))
    if lines != len(found):
        raise AuditError(f"{lines - len(found)} Gradle dependency line(s) not read into a coordinate")
    for g, a, v in found:
        if v.startswith("$"):
            raise AuditError(f"{g}:{a} has a version that is a variable ({v}): audit cannot resolve it")
    return [(f"{g}:{a}", v) for g, a, v in found]


def pub_runtime_deps(text):
    """`name: ^1.2.3` lines of the `dependencies:` block, sdk entries left out."""
    out, inside = [], False
    for line in text.splitlines():
        if re.match(r"^\S", line):
            inside = line.startswith("dependencies:")
            continue
        m = re.match(r"^  ([a-z_0-9]+):\s*([\^>=<0-9][^#\s]*)\s*(?:#.*)?$", line)
        if inside and m:
            out.append((m.group(1), m.group(2)))
    return out


def _retry(call, tries=3, pause=2):
    for i in range(tries):
        try:
            return call()
        except OSError:  # URLError, HTTPError and timeouts are all OSErrors
            if i == tries - 1:
                raise
            time.sleep(pause * (i + 1))


def post(url, body):
    req = urllib.request.Request(url, json.dumps(body).encode(), {"Content-Type": "application/json"})

    def go():
        with urllib.request.urlopen(req, timeout=30) as r:
            return json.load(r)
    return _retry(go)


def get(url):
    def go():
        with urllib.request.urlopen(url, timeout=30) as r:
            return json.load(r)
    return _retry(go)


def vkey(v):
    return tuple(int(p) for p in v.split("+")[0].split("."))


def caret_bounds(constraint):
    """pub's `^`: >=v <next, where next bumps the first non-zero part of
    major.minor.patch (^0.3.1 is <0.4.0, ^0.0.3 is <0.0.4, ^1.2 is <2.0.0)."""
    low = tuple((vkey(constraint[1:]) + (0, 0, 0))[:3])
    i = next((i for i, p in enumerate(low) if p), 2)
    return low, low[:i] + (low[i] + 1,) + (0,) * (2 - i)


def pick_pub(versions, constraint):
    """The newest stable version the constraint admits."""
    if constraint.startswith("^"):
        low, high = caret_bounds(constraint)
        versions = [v for v in versions if low <= (vkey(v) + (0, 0, 0))[:3] < high]
    elif re.match(r"^\d", constraint):
        versions = [constraint]
    if not versions:
        raise AuditError(f"no version admitted by {constraint}")
    return max(versions, key=vkey)


def resolve_pub(name, constraint):
    data = get(f"https://pub.dev/api/packages/{name}")
    return pick_pub([v["version"] for v in data["versions"] if "-" not in v["version"]], constraint)


def vulns(ecosystem, name, version):
    answer = post("https://api.osv.dev/v1/query", {"package": {"ecosystem": ecosystem, "name": name}, "version": version})
    return [(v["id"], v.get("aliases", [])) for v in answer.get("vulns", [])]


def load_ignores(path=IGNORES, today=None):
    """{advisory id: entry}; an entry past its expiry, or one missing a field,
    fails: an ignore is a decision with a date, not a permanent silence."""
    today = today or datetime.date.today()
    with open(path) as f:
        entries = json.load(f).get("ignore", [])
    out = {}
    for e in entries:
        for k in ("id", "package", "reason", "expires"):
            if not e.get(k):
                raise AuditError(f"audit-ignore.json entry {e!r} has no {k}")
        if datetime.date.fromisoformat(e["expires"]) < today:
            raise AuditError(f"audit-ignore.json: {e['id']} ({e['package']}) expired {e['expires']}: fix it or renew with a reason")
        out[e["id"].upper()] = e
    return out


def ignored(ids, ignores):
    return any(i.upper() in ignores for i in ids)


# What of a package.json npm resolves for whoever installs the package: its
# dependencies, its optional ones and its peers -- npm installs a peer that
# is not marked optional, from 7 on. devDependencies never leave the
# repository, and neither does `overrides`, which npm reads at an install's
# root alone: a user's, not ours.
NPM_USER_KEYS = ("name", "version", "dependencies", "optionalDependencies", "peerDependencies", "peerDependenciesMeta")
SEVERITIES = ("critical", "high", "moderate", "low", "info")


def npm_user_manifest(package):
    """A package.json cut to what a user's install resolves (NPM_USER_KEYS).
    The gate audits the tree npm makes of this, with no lockfile: a published
    package carries none, so a user gets the newest version each range
    admits, as the Dart packages' are read here. A peer that is a
    devDependency too (`react`, `@langchain/core`: what the tests run
    against) is a dev edge in the package's own lockfile, which `npm audit
    --omit=dev` left out with its tree; here it is the peer it is to a user."""
    if not isinstance(package, dict) or not isinstance(package.get("name"), str) or not package["name"]:
        raise AuditError("no package.json: it names no package")
    for k in NPM_USER_KEYS[2:]:
        if k in package and not isinstance(package[k], dict):
            raise AuditError(f"{package['name']}'s {k} is no table of names")
    return {k: package[k] for k in NPM_USER_KEYS if k in package}


def npm_said(report):
    """npm's own failure as it writes it in JSON beside its exit, `npm audit`
    always and `npm install` under `--json` -- `{"error": {"code",
    "summary", "detail"}}`, or a `message` -- as one line: its code and
    summary, the detail being the advice of several lines npm prints to the
    log anyway. Empty where it wrote none."""
    if not isinstance(report, dict):
        return ""
    err = report.get("error") if isinstance(report.get("error"), dict) else {}
    return " ".join(" ".join(str(x) for x in (err.get("code"), err.get("summary"), report.get("message")) if x).split())


def npm_unresolved(path, where):
    """The gate's line for a package whose tree npm could not resolve:
    `npm install --package-lock-only --json` exited non-zero over
    --npm-manifest's output -- the registry did not answer, a peer's range
    admits no version, two ranges conflict -- and wrote its reason to `path`.
    Nothing was audited, so the line fails the gate; the step reads the
    next package before it does."""
    try:
        with open(path) as f:
            said = npm_said(json.load(f))
    except (OSError, ValueError):
        said = ""
    return f"npm {where}: not audited: npm could not resolve what a user installs: {said or f'it wrote no error as JSON to {path}; its own lines are above'}"


def npm_audited(report):
    """(packages below the root, those of them dev, those of them peer) by an
    `npm audit --json` report's own count. Raises on anything that is not a
    report: npm writes its own failure as JSON too -- `{"error": {...}}`
    where it found no lockfile, a `message` where the registry did not answer
    -- and exits 1 for it as for a finding, so the step reads the file
    whatever the exit, and a failure, having no `vulnerabilities`, was read
    as a clean report."""
    if not isinstance(report, dict):
        raise AuditError("npm audit wrote no report")
    if "error" in report or report.get("auditReportVersion") != 2:
        raise AuditError(f"npm audit wrote no report: {npm_said(report) or 'not an auditReportVersion 2'}")
    meta = report.get("metadata")
    deps = meta.get("dependencies") if isinstance(meta, dict) else None
    if not isinstance(report.get("vulnerabilities"), dict) or not isinstance(deps, dict):
        raise AuditError("npm audit's report lacks its vulnerabilities or its count of packages")
    total, dev, peer = deps.get("total"), deps.get("dev"), deps.get("peer")
    if any(type(n) is not int for n in (total, dev, peer)) or not 0 <= dev <= total or not 0 <= peer <= total:
        raise AuditError(f"npm audit's report counts {total!r} packages, {dev!r} of them dev, {peer!r} peer")
    return total, dev, peer


def npm_findings(report, ignores):
    """High and critical advisories of an `npm audit --json` report that the
    list does not cover; a report that is not one raises (`npm_audited`).
    Transitive entries (string `via`) are the advisories of another entry, so
    only the objects are read."""
    npm_audited(report)
    bad = []
    for name, v in report["vulnerabilities"].items():
        for via in v.get("via", []):
            if isinstance(via, dict) and via.get("severity") in ("high", "critical"):
                ids = ADVISORY.findall(via.get("url", "")) + [str(via.get("source", ""))]
                if not ignored(ids, ignores):
                    bad.append(f"{name}: {via.get('title')} ({via.get('url')})")
    return bad


def npm_advisories(report):
    """Every advisory of an `npm audit --json` report, whatever its severity
    and whatever the ignore list holds, once each and the gravest first:
    (severity, package, title, url). The same advisory is an object under
    the package it is of and a name under each package that depends on it."""
    npm_audited(report)
    found = {}
    for name, v in report["vulnerabilities"].items():
        for via in v.get("via", []):
            if isinstance(via, dict):
                key = via.get("source") or via.get("url") or (name, via.get("title"))
                found.setdefault(key, (str(via.get("severity")), name, via.get("title"), via.get("url")))
    rank = {s: i for i, s in enumerate(SEVERITIES)}
    return sorted(found.values(), key=lambda a: (rank.get(a[0], len(rank)), a[1], str(a[3])))


def packages(n):
    return f"{n} package{'' if n == 1 else 's'}"


def npm_gate(report, where, ignores):
    """(lines, exit) for the report of the tree a user installs. `npm audit`
    is run on it with no `--omit`, and the report must count no dev package:
    one that does was made from the package's own manifest or lockfile, whose
    peers npm flags dev where they are devDependencies too, and a line saying
    "a user installs" of it would be false."""
    bad = npm_findings(report, ignores)
    total, dev, peer = npm_audited(report)
    if dev:
        raise AuditError(f"npm audit's report counts {packages(dev)} as dev: the gate reads the tree of what a user "
                         "installs (--npm-manifest), which has none; a package's own lockfile is --npm-audit-dev's")
    return ([f"npm {where}: {packages(total)} a user installs audited ({peer} peer), "
             f"{len(bad)} high or critical outside the ignore list"] + [f"npm: {b}" for b in bad], 1 if bad else 0)


def npm_dev(report, where):
    """The lines for the report of a package's own lockfile, dev dependencies
    and all: its advisories counted by severity and named, none held to the
    ignore list, since the line fails nothing."""
    found = npm_advisories(report)
    total, dev, _ = npm_audited(report)
    counted = ""
    if found:
        by = {}
        for severity, *_ in found:
            by[severity] = by.get(severity, 0) + 1
        counted = f" ({', '.join(f'{n} {s}' for s, n in by.items())}) in {packages(len(report['vulnerabilities']))}"
    return ([f"npm {where} dev: {packages(total)} of its lockfile audited ({dev} dev), "
             f"{len(found)} advisor{'y' if len(found) == 1 else 'ies'}{counted}; fails nothing"]
            + [f"npm dev: {name}: {title} ({severity}, {url})" for severity, name, title, url in found])


def say(lines, summary=None):
    """The lines printed, and appended to a job's summary where one is
    named: indented, which Markdown shows as written, an advisory's title
    being someone else's text."""
    for line in lines:
        print(line)
    if summary:
        with open(summary, "a") as f:
            f.writelines("    " + " ".join(line.split()) + "\n" for line in lines)


def govuln_findings(stream, ignores):
    """Called vulnerabilities (a finding with a function in its trace) of
    `govulncheck -format json`, a stream of objects, not covered by the list."""
    dec, i, aliases, bad = json.JSONDecoder(), 0, {}, []
    stream = stream.strip()
    while i < len(stream):
        obj, j = dec.raw_decode(stream, i)
        i = j
        while i < len(stream) and stream[i].isspace():
            i += 1
        if "osv" in obj:
            aliases[obj["osv"]["id"]] = [obj["osv"]["id"]] + obj["osv"].get("aliases", [])
        f = obj.get("finding")
        if f and f.get("trace") and f["trace"][0].get("function"):
            ids = aliases.get(f["osv"], [f["osv"]])
            if not ignored(ids, ignores):
                bad.append(f"{f['osv']} in {f['trace'][0].get('module')}")
    return sorted(set(bad))


def nuget_findings(text, ignores, projects=1):
    """Vulnerable packages of `dotnet list package --vulnerable` not covered by
    the list, and any sign the advisory data was not fetched (NU1900: the
    SDK's warning, exit 0 and a clean-looking text otherwise)."""
    bad = []
    if "NU1900" in text or "Error occurred while getting package vulnerability data" in text:
        bad.append("vulnerability data could not be fetched (NU1900)")
    if text.count("has no vulnerable packages") < projects and "has the following vulnerable packages" not in text:
        bad.append("no project reported 'has no vulnerable packages'")
    if "has the following vulnerable packages" in text:
        for line in text.splitlines():
            if line.strip().startswith(">"):
                ids = ADVISORY.findall(line)
                if not ignored(ids, ignores):
                    bad.append(line.strip())
    return bad


def report(bad, label):
    for b in bad:
        print(f"{label}: {b}")
    return 1 if bad else 0


def self_test():
    ok = 'api("a.b:c:1.8.1")\n    testImplementation("x:y:2")'
    assert maven_deps(ok) == [("a.b:c", "1.8.1")]
    assert maven_deps('runtimeOnly("a:b:1")\ncompileOnly("c:d:2")') == [("a:b", "1"), ("c:d", "2")]
    for bad in ('implementation(project(":x"))', 'api("a:b")', "implementation(libs.foo)", 'api("a:b:$v")', 'api("a:b:${v}")'):
        try:
            maven_deps(bad)
        except AuditError:
            continue
        raise AssertionError(bad)
    assert pub_runtime_deps("dependencies:\n  ffi: ^2.1.0\n  flutter:\n    sdk: flutter\ndev_dependencies:\n  test: ^1\n") == [("ffi", "^2.1.0")]
    vs = ["0.2.9", "0.3.0", "0.3.7", "0.4.0", "1.0.0"]
    assert pick_pub(vs, "^0.3.1") == "0.3.7" and pick_pub(vs, "^0.3") == "0.3.7"
    assert pick_pub(["0.0.3", "0.0.4"], "^0.0.3") == "0.0.3" and pick_pub(vs + ["1.2.0", "2.0.0"], "^1.0.0") == "1.2.0"
    today = datetime.date(2026, 1, 1)
    assert load_ignores(IGNORES, today) is not None
    print("ok")
    return 0


def main():
    args = sys.argv[1:]
    if "--self-test" in args:
        return self_test()
    try:
        ignores = load_ignores()
        if "--ignores" in args:
            print(f"{len(ignores)} ignore entries, none expired")
            return 0
        if "--npm-manifest" in args:
            path = args[args.index("--npm-manifest") + 1]
            try:
                with open(path) as f:
                    package = json.load(f)
            except ValueError:
                raise AuditError(f"{path} is no JSON")
            print(json.dumps(npm_user_manifest(package), indent=2))
            return 0
        for mode in ("--npm-audit", "--npm-audit-dev", "--npm-unresolved"):
            if mode not in args:
                continue
            # A green step says what it read, and the report records neither
            # the manifest it was made from nor a flag npm was given: the
            # gate's line is true of `npm audit --json` over the tree of
            # --npm-manifest's output, the dev line of the same over the
            # package's own lockfile, and test_osv_check.py holds audit.yml's
            # step to both.
            rest = list(args)
            summary = None
            if "--summary" in rest:
                at = rest.index("--summary")
                summary = rest[at + 1]
                del rest[at:at + 2]
            path, *where = rest[rest.index(mode) + 1:]
            where = where[0] if where else path
            if mode == "--npm-unresolved":
                say([npm_unresolved(path, where)], summary)
                return 1
            dev = mode == "--npm-audit-dev"
            try:
                try:
                    with open(path) as f:
                        audit = json.load(f)
                except (OSError, ValueError):
                    raise AuditError(f"npm audit wrote no JSON to {path}")
                lines, code = (npm_dev(audit, where), 0) if dev else npm_gate(audit, where, ignores)
            except AuditError as e:
                # The dev line fails nothing, npm's own failure neither: it
                # says the lockfile went unread, where the weekly run shows it.
                lines, code = ([f"npm {where} dev: not audited: {e}; fails nothing"], 0) if dev \
                    else ([f"npm {where}: not audited: {e}"], 1)
            say(lines, summary)
            return code
        if "--nuget" in args:
            return report(nuget_findings(open(args[args.index("--nuget") + 1]).read(), ignores), "nuget")
        if "--govulncheck" in args:
            return report(govuln_findings(open(args[args.index("--govulncheck") + 1]).read(), ignores), "govulncheck")
        checked, bad = [], []
        for path in GRADLE:
            for name, version in maven_deps(open(path).read()):
                checked.append(("Maven", name, version))
        for path in PUBSPECS:
            for name, constraint in pub_runtime_deps(open(path).read()):
                if name != "fennecdb":  # the sibling package, in this repository
                    checked.append(("Pub", name, resolve_pub(name, constraint)))
    except AuditError as e:
        # --npm-manifest's stdout is the manifest, which the step writes into
        # a file: a refusal printed there was read by nobody, and the step
        # ended with nothing in its log.
        print(f"audit: {e}", file=sys.stderr if "--npm-manifest" in args else sys.stdout)
        return 1
    if not checked:
        print("no dependency found: the manifests' layout changed")
        return 1
    for eco, name, version in sorted(set(checked)):
        found = vulns(eco, name, version)
        shown = [i for i, al in found if not ignored([i] + al, ignores)]
        print(f"{eco} {name} {version}: {', '.join(shown) or 'no known advisory'}" + (" (ignored: %d)" % (len(found) - len(shown)) if len(found) != len(shown) else ""))
        if shown:
            bad.append(name)
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
