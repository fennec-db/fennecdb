#!/usr/bin/env python3
"""tools/apt_install.sh against stand-ins for apt-get, sudo and the resolver
in a folder standing in for /: what is asked of the image's mirror, what of
Ubuntu's own and when, each way the first can fail. Every case runs under
/bin/dash, the `sh` of the runners. Then the repository's workflows: which
install past the script, and which run where it alone changed.

    python3 tools/test_apt_install.py
"""

import os
import pathlib
import shutil
import subprocess
import tempfile
import unittest

import workflow_check

SCRIPT = pathlib.Path(__file__).resolve().parent / "apt_install.sh"
# The lists apt may read, by their path under /etc/apt, `@` what stands in
# front of Ubuntu's own name: a mirror's (the images of 22 December had
# either of MIRRORS), or nothing.
LISTS = {
    "apt-mirrors.txt": "http://@archive.ubuntu.com/ubuntu/\tpriority:1\nhttps://archive.ubuntu.com/ubuntu/\tpriority:2\n",
    "sources.list": "deb http://@archive.ubuntu.com/ubuntu/ noble main # http://@archive.ubuntu.com/\n",
    "sources.list.d/ubuntu.sources": "Types: deb\nURIs: http://@ports.ubuntu.com/ubuntu-ports/\nSuites: noble\n",
}
MIRRORS = ("azure.", "us-west-2.ec2.")

# A line a call in $STATE/calls, with the mirror the lists name, and one in
# $STATE/clocked where a clock stands over it. A fetch (`--download-only`) or
# an update is refused while $STATE/<fetch|update>-fails names what the lists
# still say ("azure": the mirror; "stale": no update yet), an install so many
# times as $STATE/refusals has lines, and neither of the first two ends by
# itself while $STATE/slow is there and the lists name a mirror that is not
# Ubuntu's own: the clock over it does, all of its time gone from $STATE/now.
APT = r"""#!/bin/sh
case "$*" in *--download-only*) call=fetch ;; *" update"*) call=update ;; *) call=install ;; esac
lists="$APT_INSTALL_ROOT/etc/apt"
named=ubuntu
for mirror in azure us-west-2.ec2; do ! grep -Frqs "//$mirror." "$lists" || named=$mirror; done
echo "$call $named" >>"$STATE/calls"
[ -z "${CLOCK:-}" ] || echo "$call $named" >>"$STATE/clocked"
echo "$DEBIAN_FRONTEND $*" >"$STATE/last"
if [ "$call" != install ] && [ "$named" != ubuntu ] && [ -f "$STATE/slow" ]; then
    [ -n "${CLOCK:-}" ] || exec /bin/sleep 60
    echo $(($(cat "$STATE/now") + CLOCK)) >"$STATE/now"
    exit 124
fi
case "$(cat "$STATE/$call-fails" 2>/dev/null)" in
azure) [ "$named" != azure ] || exit 100 ;;
stale) grep -q ^update "$STATE/calls" || exit 100 ;;
esac
if [ "$call" = install ] && [ -s "$STATE/refusals" ]; then
    rest=$(sed 1d "$STATE/refusals")
    printf '%s' "${rest:+$rest
}" >"$STATE/refusals"
    exit 100
fi
[ "$call" != update ] || [ ! -f "$lists/sources.list.d/microsoft-prod.sources" ] || exit 100
exit 0
"""
STANDINS = {
    "apt-get": APT,
    "sudo": '#!/bin/sh\nexec "$@"\n',
    # azure.* resolves unless $STATE/unresolved is there.
    "getent": '#!/bin/sh\ncase "$2" in azure*) [ ! -f "$STATE/unresolved" ] ;; esac\n',
    "sleep": '#!/bin/sh\necho "$1" >>"$STATE/pauses"\n',
    "dig": '#!/bin/sh\nprintf "a.cname.example.\\n192.0.2.7\\n"\n',
    # The time is the test's, so that no case waits for one or races it.
    "date": '#!/bin/sh\ncat "$STATE/now"\n',
    # What is run is told its clock. A Mac has no `timeout`: none there.
    "timeout": '#!/bin/sh\nCLOCK=$1\n[ "$1" != -k ] || CLOCK=$3\nexport CLOCK\n' + (
        f'exec {shutil.which("timeout")} "$@"\n' if shutil.which("timeout") else
        '[ "$1" != -k ] || shift 2\nshift\nexec "$@"\n'),
}
# The jobs whose steps call apt-get themselves, each with its reason.
PERF = "a perf job, whose steps change in a pull request of their own"
OLD_TAG = "checks out the tag asked for, which may be from before the script"
APT_ITSELF = {
    ("ci.yml", "perf-count"): PERF,
    ("ci.yml", "perf-count-arm64"): PERF,
    ("perf-holdout.yml", "pair"): PERF,
    ("perf-holdout.yml", "control"): PERF,
    ("perf-holdout.yml", "arm64-control"): PERF,
    ("perf-holdout.yml", "memory-control"): PERF,
    ("perf-release.yml", "against"): PERF,
    ("release.yml", "binaries"): OLD_TAG,
    ("release.yml", "linux-ffi"): OLD_TAG,
    ("reproducible.yml", "build"): OLD_TAG,
}


class AptInstall(unittest.TestCase):
    def setUp(self):
        d = tempfile.TemporaryDirectory()
        self.addCleanup(d.cleanup)
        self.root = pathlib.Path(d.name)
        self.lists = self.root / "etc/apt"
        self.state = self.root / "state"
        for folder in (self.lists / "sources.list.d", self.state, self.root / "bin"):
            folder.mkdir(parents=True)
        for name, text in STANDINS.items():
            (self.root / "bin" / name).write_text(text)
            (self.root / "bin" / name).chmod(0o755)
        (self.state / "now").write_text("1000\n")
        self.write(MIRRORS[0])
        (self.lists / "sources.list.d/microsoft-prod.sources").write_text("URIs: https://packages.microsoft.com/\n")

    def write(self, mirror):
        for name, text in LISTS.items():
            (self.lists / name).write_text(text.replace("@", mirror))

    def run_it(self, *args, patience="60", status=0):
        env = dict(os.environ, PATH=f"{self.root / 'bin'}{os.pathsep}{os.environ['PATH']}", STATE=str(self.state),
                   APT_INSTALL_ROOT=str(self.root), APT_PATIENCE=patience)
        got = subprocess.run(["/bin/dash", str(SCRIPT), *args], env=env, capture_output=True, text=True, timeout=120)
        self.assertEqual(got.returncode, status, got.stdout + got.stderr)
        # The clock ends dpkg nowhere, and nothing asked of a mirror no other
        # stands behind.
        clocked = self.state / "clocked"
        for call in clocked.read_text().splitlines() if clocked.exists() else []:
            self.assertRegex(call, r"^(fetch|update) (?!ubuntu$)")
        return got.stdout + got.stderr

    def calls(self):
        return (self.state / "calls").read_text().splitlines()

    def assertNamed(self, mirror):
        for name, text in LISTS.items():
            self.assertEqual((self.lists / name).read_text(), text.replace("@", mirror), name)

    def test_the_images_lists_and_mirror_are_enough(self):
        self.run_it("--no-install-recommends", "brotli", "musl-tools")
        self.assertEqual(self.calls(), ["fetch azure", "install azure"])
        self.assertEqual((self.state / "last").read_text(),
                         "noninteractive -q install -y --no-install-recommends brotli musl-tools\n")
        self.assertNamed("azure.")

    def test_stale_lists_are_fetched_again_from_the_same_mirror(self):
        # Without the image's Microsoft repository, whose 403 fails an update.
        (self.state / "fetch-fails").write_text("stale")
        self.run_it("brotli")
        self.assertEqual(self.calls(), ["fetch azure", "update azure", "fetch azure", "install azure"])
        self.assertNamed("azure.")
        self.assertFalse((self.lists / "sources.list.d/microsoft-prod.sources").exists())

    def test_a_mirror_that_is_slow_is_given_up(self):
        # Ended at its time and asked nothing more: the clock is one, the
        # update after it given none of its own.
        for mirror in MIRRORS:
            with self.subTest(mirror=mirror):
                self.setUp()
                self.write(mirror)
                (self.state / "slow").touch()
                said = self.run_it("brotli")
                self.assertEqual(self.calls(), [f"fetch {mirror[:-1]}", "update ubuntu", "install ubuntu"])
                self.assertIn("in 60 s at most", said)
                self.assertNamed("")

    def test_ubuntus_own_mirror_is_given_all_the_steps_time(self):
        # An arm64 runner's lists name no other: a patience already out ends
        # nothing, where there is nowhere to go.
        self.write("")
        self.run_it("brotli", patience="0")
        self.assertEqual(self.calls(), ["fetch ubuntu", "install ubuntu"])

    def test_a_mirror_whose_update_or_packages_fail_is_given_up(self):
        # What the update says is not asked: the packages are.
        for fails in ("fetch", "update"):
            with self.subTest(fails=fails):
                self.setUp()
                (self.state / "fetch-fails").write_text("azure")
                (self.state / f"{fails}-fails").write_text("azure")
                self.run_it("brotli")
                self.assertEqual(self.calls(), ["fetch azure", "update azure", "fetch azure",
                                                "update ubuntu", "install ubuntu"])
                self.assertNamed("")

    def test_ubuntus_own_mirror_is_asked_three_times(self):
        for refusals, status in ((2, 0), (3, 1)):
            with self.subTest(refusals=refusals):
                self.setUp()
                (self.state / "fetch-fails").write_text("azure")
                (self.state / "refusals").write_text("no\n" * refusals)
                self.run_it("brotli", status=status)
                self.assertEqual(self.calls()[3:], ["update ubuntu", "install ubuntu"] * 3)
                self.assertEqual((self.state / "pauses").read_text(), "0\n10\n10\n")

    def test_an_install_that_fails_fails_the_step(self):
        (self.state / "refusals").write_text("no\n")
        self.run_it("brotli", status=100)
        self.assertEqual(self.calls(), ["fetch azure", "install azure"])

    def test_a_mirror_the_resolver_does_not_answer_for_is_written_down(self):
        (self.state / "unresolved").touch()
        self.run_it("brotli")
        self.assertEqual((self.root / "etc/hosts").read_text(),
                         "192.0.2.7 azure.archive.ubuntu.com\n192.0.2.7 azure.ports.ubuntu.com\n")

    def test_no_package_is_the_usage(self):
        self.assertIn("sh tools/apt_install.sh", self.run_it(status=2))


class Workflows(unittest.TestCase):
    """The repository's own, their steps read as tools/workflow_check.py
    reads them: every command a `run:` runs, whatever stands around it."""

    def setUp(self):
        self.docs = {path.name: workflow_check.read(path.read_text(encoding="utf-8"))
                     for path in sorted(workflow_check.WORKFLOWS.glob("*.y*ml"))}

    def jobs_running(self, wanted):
        """The (workflow, job) of each step running a command `wanted` takes."""
        found = set()
        for name, doc in self.docs.items():
            for job_id, job in doc["jobs"].items():
                for step in workflow_check.steps(job):
                    pwsh = workflow_check.shell_of(step, job, doc) in workflow_check.POWERSHELLS
                    commands, _ = workflow_check.scan(str(step.get("run", "")), pwsh)
                    if any(wanted(workflow_check.name_of(words[0]), words[1:]) for words, _ in commands):
                        found.add((name, job_id))
        return found

    def test_a_step_installs_through_the_script(self):
        # A job listed that no longer calls apt-get is a finding too.
        self.assertEqual(self.jobs_running(lambda name, args: name in ("apt", "apt-get") and "install" in args),
                         set(APT_ITSELF))

    def test_a_pull_request_that_changes_the_script_runs_the_workflows_that_use_it(self):
        users = {name for name, _ in self.jobs_running(
            lambda name, args: name == "sh" and args[:1] and args[0].endswith("tools/apt_install.sh"))}
        # One that runs on every pull request (ci.yml), or on none, is not
        # asked; one that filters them names the script in its push's list too.
        held = set()
        for name in users:
            filters = {event: only["paths"] for event, only in self.docs[name]["on"].items()
                       if isinstance(only, dict) and "paths" in only}
            if "pull_request" not in filters:
                continue
            held.add(name)
            for event, paths in filters.items():
                self.assertIn("tools/apt_install.sh", paths, f"{name}: {event}")
        self.assertIn("desktop.yml", held)


if __name__ == "__main__":
    unittest.main()
