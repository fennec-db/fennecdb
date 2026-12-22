#!/usr/bin/env python3
"""tools/apt_install.sh against stand-ins for apt-get, sudo and the resolver
in a folder standing in for /: what is asked of the image's mirror, what of
Ubuntu's own and when, each way the first can fail. Every case runs under
/bin/dash, the `sh` of the runners.

    python3 tools/test_apt_install.py
"""

import os
import pathlib
import shutil
import subprocess
import tempfile
import unittest

SCRIPT = pathlib.Path(__file__).resolve().parent / "apt_install.sh"
AZURE = "http://azure.archive.ubuntu.com/ubuntu/\tpriority:1\nhttps://archive.ubuntu.com/ubuntu/\tpriority:2\n"
OWN = AZURE.replace("azure.", "")
SOURCES = "Types: deb\nURIs: http://azure.ports.ubuntu.com/ubuntu-ports/\nSuites: noble\n"

# A line a call in $STATE/calls. A fetch (`--download-only`) or an update is
# refused while $STATE/<fetch|update>-fails names what the lists still say
# ("azure": the mirror; "stale": no update yet), an install so many times as
# $STATE/refusals has lines, and neither of the first two ends while
# $STATE/slow is there and the lists name Azure's mirror.
APT = r"""#!/bin/sh
case "$*" in *--download-only*) call=fetch ;; *" update"*) call=update ;; *) call=install ;; esac
lists="$APT_INSTALL_ROOT/etc/apt"
named=ubuntu
grep -rqs '//azure\.' "$lists" && named=azure
echo "$call $named" >>"$STATE/calls"
echo "$DEBIAN_FRONTEND $*" >"$STATE/last"
[ "$call" != install ] && [ "$named" = azure ] && [ -f "$STATE/slow" ] && exec /bin/sleep 60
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
}
# A Mac has no `timeout`: a clock of perl's there, its exit another's.
if not shutil.which("timeout"):
    STANDINS["timeout"] = '#!/bin/sh\n[ "$1" != -k ] || shift 2\nexec perl -e \'alarm shift; exec @ARGV\' "$@"\n'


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
        (self.lists / "apt-mirrors.txt").write_text(AZURE)
        (self.lists / "sources.list.d/ubuntu.sources").write_text(SOURCES)
        (self.lists / "sources.list.d/microsoft-prod.sources").write_text("URIs: https://packages.microsoft.com/\n")

    def run_it(self, *args, patience="60", status=0):
        env = dict(os.environ, PATH=f"{self.root / 'bin'}{os.pathsep}{os.environ['PATH']}", STATE=str(self.state),
                   APT_INSTALL_ROOT=str(self.root), APT_PATIENCE=patience)
        got = subprocess.run(["/bin/dash", str(SCRIPT), *args], env=env, capture_output=True, text=True, timeout=50)
        self.assertEqual(got.returncode, status, got.stdout + got.stderr)
        return got.stdout + got.stderr

    def calls(self):
        return (self.state / "calls").read_text().splitlines()

    def assertNamed(self, mirrors, sources):
        self.assertEqual((self.lists / "apt-mirrors.txt").read_text(), mirrors)
        self.assertEqual((self.lists / "sources.list.d/ubuntu.sources").read_text(), sources)

    def test_the_images_lists_and_mirror_are_enough(self):
        self.run_it("--no-install-recommends", "brotli", "musl-tools")
        self.assertEqual(self.calls(), ["fetch azure", "install azure"])
        self.assertEqual((self.state / "last").read_text(),
                         "noninteractive -q install -y --no-install-recommends brotli musl-tools\n")
        self.assertNamed(AZURE, SOURCES)

    def test_stale_lists_are_fetched_again_from_the_same_mirror(self):
        # Without the image's Microsoft repository, whose 403 fails an update.
        (self.state / "fetch-fails").write_text("stale")
        self.run_it("brotli")
        self.assertEqual(self.calls(), ["fetch azure", "update azure", "fetch azure", "install azure"])
        self.assertNamed(AZURE, SOURCES)

    def test_a_mirror_that_is_slow_is_given_up(self):
        # Ended at its time and asked nothing more: the clock is one, the
        # update after it given none of its own.
        (self.state / "slow").touch()
        said = self.run_it("brotli", patience="2")
        self.assertEqual(self.calls(), ["fetch azure", "update ubuntu", "install ubuntu"])
        self.assertIn("in 2 s at most", said)
        self.assertNamed(OWN, SOURCES.replace("azure.", ""))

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
                self.assertNamed(OWN, SOURCES.replace("azure.", ""))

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


if __name__ == "__main__":
    unittest.main()
