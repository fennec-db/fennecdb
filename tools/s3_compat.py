#!/usr/bin/env python3
"""The bucket tests that need no stand-in, run against a real S3-compatible store.

    FENNEC_BUCKET_URL=s3://fennec/compat FENNEC_BUCKET_ENDPOINT=http://127.0.0.1:8333 \\
    AWS_ACCESS_KEY_ID=... AWS_SECRET_ACCESS_KEY=... python3 tools/s3_compat.py

runs, against the store those variables name:

- every test of crates/fennec-server/tests/bucket_home.rs (a server whose home
  is a bucket) and crates/fennec-cli/tests/bucket.rs (the shell over buckets)
  that takes `store()`: the store FENNEC_BUCKET_URL names, the stand-in S3
  server where none is named. Each test there that takes `stand_in()` needs
  one of its faults -- a request hung, `If-None-Match` ignored, a listing in
  R2's order -- which no real store can be told to make, and is left to CI;
- fennec-bucket's crates/fennec-bucket/tests/store.rs, every call of the
  client and a create-only race of eight onto one key, ignored unless asked
  for.

The tests are read from the files, not listed here, so a test that takes
`store()` is run against the store from the day it lands. Each must run and
pass: one that failed or never ran (renamed, a build that failed) is named,
as a GitHub annotation under Actions and in the job's summary, and the exit
is 1. Each test takes a prefix of its own under FENNEC_BUCKET_URL's and
deletes nothing of a line: name a bucket of the run's own (the weekly job's
store goes with its runner).

Every suite is built and run with TLS, as a release is, so an https://
store -- AWS's own, R2's -- is reached at all: fennec-bucket's tests with
its `tls` feature, which none of its defaults turns on (built without it,
an https:// endpoint is refused by name and every test fails without
asking the store), fennec-server's and fennec-cli's with their defaults,
which hold it.

Without FENNEC_BUCKET_URL it refuses (2) -- the tests would pass against the
stand-in and say nothing of a store -- unless `--stand-in` asks for exactly
that, which checks the script. `--list` prints what it would run, `--build`
builds it.

Weekly in .github/workflows/s3-compat.yml against SeaweedFS
(docs/design/durability.md#where-each-guarantee-is-held); held by
tools/test_s3_compat.py.
"""

import os
import re
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))

# (package, test binary, the file its tests are read from, the module a test
# is named under in the binary, whether every test of the file is a real
# store's -- or only those taking `store()` -- and the features it is built
# with beyond its defaults).
SUITES = [
    ("fennec-bucket", "all", "crates/fennec-bucket/tests/store.rs", "store::", True, ["tls"]),
    ("fennec-server", "all", "crates/fennec-server/tests/bucket_home.rs", "bucket_home::", False, []),
    ("fennec-cli", "bucket", "crates/fennec-cli/tests/bucket.rs", "", False, []),
]

# A test may return a `Result`; a `//` after a `:` is a URL's (`"s3://..."`),
# not a comment's: either missed would leave a test out of the run unnamed.
TEST = re.compile(r"^#\[test\]\n(?:#\[[^\n]*\]\n)*fn ([a-z0-9_]+)\(\)[^{\n]*\{\n(.*?)^\}$", re.M | re.S)
STORE = re.compile(r"\bstore\(\)")
COMMENT = re.compile(r"(?<!:)//[^\n]*")
RESULT = re.compile(r"^test (\S+) \.\.\. (ok|FAILED|ignored)\b", re.M)


def real_store_tests(text, every):
    """The tests of a file's text that run against a real store: each, or
    those whose body takes `store()`."""
    return [
        name
        for name, body in TEST.findall(text)
        if every or STORE.search(COMMENT.sub("", body))
    ]


def results(output):
    """Each test libtest's output names, with how it ended."""
    return {name: how for name, how in RESULT.findall(output)}


def verdict(expected, seen):
    """The tests of `expected` that did not pass: (name, why), in order."""
    bad = []
    for name in expected:
        how = seen.get(name)
        if how is None:
            bad.append((name, "did not run"))
        elif how != "ok":
            bad.append((name, how))
    return bad


def plan():
    out = []
    for package, binary, path, module, every, features in SUITES:
        with open(os.path.join(ROOT, path), encoding="utf-8") as f:
            names = [module + n for n in real_store_tests(f.read(), every)]
        if not names:
            sys.exit(f"s3_compat: {path} has no test that runs against a real store")
        out.append((package, binary, names, features))
    return out


def command(cargo, package, binary, features, tail):
    """The cargo command that builds or runs a suite: the build and the run
    name the same features, so the run rebuilds nothing."""
    cmd = [cargo, "test", "-p", package, "--test", binary]
    if features:
        cmd += ["--features", ",".join(features)]
    return cmd + tail


def defaults(package):
    """The default features `package`'s Cargo.toml names."""
    with open(os.path.join(ROOT, "crates", package, "Cargo.toml"), encoding="utf-8") as f:
        text = f.read()
    m = re.search(r"^default\s*=\s*\[([^\]]*)\]", text, re.M)
    return re.findall(r'"([^"]+)"', m.group(1)) if m else []


def escaped(text, property=False):
    """`text` as a workflow command's message, or one of its properties,
    takes it: a test's name holds `::`, which would end the title."""
    text = text.replace("%", "%25").replace("\r", "%0D").replace("\n", "%0A")
    if property:
        text = text.replace(":", "%3A").replace(",", "%2C")
    return text


def annotate(bad, where):
    if os.environ.get("GITHUB_ACTIONS") == "true":
        for name, why in bad:
            title = escaped(f"s3-compat {name}", property=True)
            print(f"::error title={title}::" + escaped(f"{name} {why} against {where}"))


def summary(rows, where):
    path = os.environ.get("GITHUB_STEP_SUMMARY")
    if not path:
        return
    with open(path, "a", encoding="utf-8") as f:
        f.write(f"### The bucket tests against {where}\n\n| Test | Result |\n|---|---|\n")
        for name, how in rows:
            f.write(f"| `{name}` | {how} |\n")
        f.write("\n")


def main(argv):
    stand_in = "--stand-in" in argv
    suites = plan()
    if "--list" in argv:
        for package, binary, names, features in suites:
            with_ = f" --features {','.join(features)}" if features else ""
            for n in names:
                print(f"{package} --test {binary}{with_} {n}")
        return 0
    cargo = os.environ.get("CARGO", "cargo")
    if "--build" in argv:
        # Built as the run builds them, so the run rebuilds nothing.
        for package, binary, names, features in suites:
            cmd = command(cargo, package, binary, features, ["--no-run"])
            print(f"== {' '.join(cmd)}", flush=True)
            if subprocess.run(cmd, cwd=ROOT).returncode != 0:
                # The job builds in a step of its own: its tests are named
                # here, as the run would name them.
                bad = [(n, "did not build") for n in names]
                summary(bad, "a store")
                annotate(bad, "a store")
                return 1
        return 0
    url = os.environ.get("FENNEC_BUCKET_URL", "")
    if not url and not stand_in:
        print(
            "s3_compat: FENNEC_BUCKET_URL names no store; the tests would run against the "
            "stand-in (--stand-in, to check this script)",
            file=sys.stderr,
        )
        return 2
    where = url or "the stand-in"
    if url and os.environ.get("FENNEC_BUCKET_ENDPOINT"):
        where = f"{url} at {os.environ['FENNEC_BUCKET_ENDPOINT']}"
    rows, bad = [], []
    for package, binary, names, features in suites:
        cmd = command(cargo, package, binary, features, ["--", "--exact", "--include-ignored", *names])
        print(f"== {' '.join(cmd)}", flush=True)
        if stand_in and not url:
            # fennec-bucket's store test reads FENNEC_BUCKET_URL alone.
            if package == "fennec-bucket":
                print("   (a real store's alone: not run against the stand-in)")
                continue
        run = subprocess.run(cmd, cwd=ROOT, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        sys.stdout.write(run.stdout)
        seen = results(run.stdout)
        failed = verdict(names, seen)
        bad += failed
        why = dict(failed)
        rows += [(n, why.get(n, "passed")) for n in names]
        if run.returncode != 0 and not failed:
            bad.append((f"{package} --test {binary}", f"exited {run.returncode}"))
    summary(rows, where)
    annotate(bad, where)
    print(f"\n== against {where}:")
    for name, how in rows:
        print(f"   {how:12} {name}")
    if bad:
        print(f"s3_compat: {len(bad)} failed: " + ", ".join(f"{n} ({w})" for n, w in bad), file=sys.stderr)
        return 1
    print(f"s3_compat: {len(rows)} passed")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
