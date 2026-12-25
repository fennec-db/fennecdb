#!/usr/bin/env python3
"""tools/release-verify.sh, RELEASING.md's step 6, against stand-ins for
`gh`, `npm` and `curl` that keep a release, its attestations, the
registry's digests and the packages' provenance in a folder, in the
pattern of test_release_latest.py: a release, a candidate and a draft that
verify, and each thing missing or wrong failing it, at the first, naming
it. Then its list of assets, held to what release.yml, swift-binary.yml and
desktop.yml attach and the scripts that name the files. Every case runs
the script under /bin/dash.

    python3 tools/test_release_verify.py
"""

import base64
import hashlib
import importlib.util
import json
import os
import pathlib
import re
import shutil
import subprocess
import tarfile
import tempfile
import textwrap
import unittest
import zipfile

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parent
SCRIPT = HERE / "release-verify.sh"
DASH = "/bin/dash"
IMAGE = "ghcr.io/o/fennec-server"
SLSA = "https://slsa.dev/provenance/v1"
NPM = ("@fennecdb/web", "@fennecdb/react", "@fennecdb/cloudflare", "@fennecdb/langchain")

spec = importlib.util.spec_from_file_location("workflow_check", HERE / "workflow_check.py")
wc = importlib.util.module_from_spec(spec)
spec.loader.exec_module(wc)


def key(text):
    """A URL or a package's spec as a file name, as the stand-ins spell it."""
    return re.sub(r"[^A-Za-z0-9]", "_", text)


# gh as the owner's login meets it. `gh release view TAG -R o/r --json
# isDraft,isPrerelease,assets` answers $STATE/release.json; `gh release
# download TAG -R o/r -D DIR` copies $STATE/files/*; `gh api
# repos/o/r/releases/latest --jq .tag_name` answers $STATE/latest, a 404
# where there is none. `gh attestation verify SUBJECT -R o/r
# --cert-identity https://github.com/o/r/.github/workflows/W@REF --source-ref REF
# [--deny-self-hosted-runners] [--format json --jq Q]` finds the subject's
# digest -- a file's SHA-256, or for oci://IMAGE:REF what $STATE/gh-sees/REF
# names, else $STATE/registry/REF -- among $STATE/attested's lines
# ("digest workflow ref runner"), and fails as gh does where no line has
# that workflow and ref and, with --deny-self-hosted-runners, a GitHub-hosted
# runner. Anything else is not stood in for.
GH = r"""#!/bin/sh
set -eu
case "$1 $2" in
"release view")
    [ "$4 $5 $6 $7" = "-R o/r --json isDraft,isPrerelease,assets" ] || { echo "gh $*: not stood in for" >&2; exit 1; }
    [ -f "$STATE/release.json" ] || { echo "release not found" >&2; exit 1; }
    cat "$STATE/release.json"
    ;;
"release download")
    [ "$4 $5 $6" = "-R o/r -D" ] && [ $# -eq 7 ] || { echo "gh $*: not stood in for" >&2; exit 1; }
    cp "$STATE/files/"* "$7/"
    ;;
"api repos/o/r/releases/latest")
    [ "$3 $4" = "--jq .tag_name" ] || { echo "gh $*: not stood in for" >&2; exit 1; }
    t=$(cat "$STATE/latest" 2>/dev/null || true)
    if [ -z "$t" ]; then
        echo '{"message":"Not Found","status":"404"}'
        echo 'gh: Not Found (HTTP 404)' >&2
        exit 1
    fi
    echo "$t"
    ;;
"attestation verify")
    subject=$3
    shift 3
    repo= id= ref= deny= format= q=
    while [ $# -gt 0 ]; do
        case $1 in
        -R) repo=$2; shift 2 ;;
        --cert-identity) id=$2; shift 2 ;;
        --source-ref) ref=$2; shift 2 ;;
        --deny-self-hosted-runners) deny=1; shift ;;
        --format) format=$2; shift 2 ;;
        --jq | -q) q=$2; shift 2 ;;
        *) echo "gh attestation verify $1: not stood in for" >&2; exit 1 ;;
        esac
    done
    [ "$repo" = o/r ] || { echo "gh attestation verify -R $repo: not the repository" >&2; exit 1; }
    # The identity as a whole, never a prefix: https://github.com/o/r/.github/workflows/W@REF
    case $id in
    https://github.com/o/r/.github/workflows/*@*) ;;
    *) echo "gh attestation verify --cert-identity $id: not stood in for" >&2; exit 1 ;;
    esac
    wf=${id#https://github.com/o/r/.github/workflows/}
    wf=${wf%@*}
    [ "${id##*@}" = "$ref" ] || { echo "gh attestation verify: the identity's ref is not $ref" >&2; exit 1; }
    case $wf in
    *[!A-Za-z0-9.-]*) echo "gh attestation verify: no such workflow $wf" >&2; exit 1 ;;
    esac
    case $subject in
    oci://*)
        r=${subject##*:}
        d=$(cat "$STATE/gh-sees/$r" 2>/dev/null || cat "$STATE/registry/$r")
        d=${d#sha256:}
        ;;
    *)
        if command -v sha256sum >/dev/null 2>&1; then d=$(sha256sum "$subject" | cut -d' ' -f1)
        else d=$(shasum -a 256 "$subject" | cut -d' ' -f1); fi
        ;;
    esac
    touch "$STATE/attested"
    if ! awk -v d="$d" '$1 == d { found = 1 } END { exit !found }' "$STATE/attested"; then
        echo "Error: HTTP 404: Not Found (https://api.github.com/repos/o/r/attestations/sha256:$d?per_page=30&predicate_type=https%3A%2F%2Fslsa.dev%2Fprovenance%2Fv1)" >&2
        exit 1
    fi
    if ! awk -v d="$d" -v w="${wf##*/}" -v r="$ref" -v deny="$deny" \
        '$1 == d && $2 == w && $3 == r && (deny == "" || $4 == "github-hosted") { found = 1 } END { exit !found }' "$STATE/attested"; then
        echo "Error: verifying with issuer \"sigstore.dev\": failed to verify certificate identity: no matching CertificateIdentity found, last error: expected SAN value to match \"$id\", or source ref $ref" >&2
        exit 1
    fi
    if [ "$format" = json ]; then
        printf '[{"verificationResult":{"statement":{"subject":[{"digest":{"sha256":"%s"}}]}}}]\n' "$d" | jq -r "$q"
    else
        echo "Loaded digest sha256:$d"
        echo "The following policy criteria will be enforced: ..."
        echo "✓ Verification succeeded!"
    fi
    ;;
*)
    echo "gh $*: not stood in for" >&2
    exit 1
    ;;
esac
"""

# npm: `npm view PKG@V dist.attestations --json` answers $STATE/npm/<key>,
# nothing where there is no such file (a field npm does not have), a 404
# where $STATE/npm/<key>.missing is; `npm init -y` and `npm install` write
# nothing of note; `npm audit signatures` fails where
# $STATE/npm-audit-fails is.
NPM_STANDIN = r"""#!/bin/sh
set -eu
echo "npm $*" >>"$STATE/npm-calls"
case $1 in
view)
    [ "$3 $4" = "dist.attestations --json" ] || { echo "npm $*: not stood in for" >&2; exit 1; }
    k=$(printf '%s' "$2" | tr -c 'A-Za-z0-9' '_')
    if [ -f "$STATE/npm/$k.missing" ]; then echo "npm error 404 Not Found - GET https://registry.npmjs.org/$2" >&2; exit 1; fi
    if [ -f "$STATE/npm/$k" ]; then cat "$STATE/npm/$k"; fi
    ;;
init) echo '{}' >package.json ;;
install) ;;
audit)
    [ "$2" = signatures ] || { echo "npm $*: not stood in for" >&2; exit 1; }
    if [ -f "$STATE/npm-audit-fails" ]; then
        echo "audited 4 packages"
        echo "1 package has an invalid attestation: @fennecdb/web"
        exit 1
    fi
    echo "audited 4 packages: 4 verified registry signatures, 4 verified attestations"
    ;;
*) echo "npm $*: not stood in for" >&2; exit 1 ;;
esac
"""

# curl: the URL (its last argument) answers $STATE/http/<key>, or with -I
# $STATE/http/<key>.head, and a 404 as `curl -f` fails where there is none.
CURL = r"""#!/bin/sh
set -eu
head= url=
while [ $# -gt 0 ]; do
    case $1 in
    -H) shift 2 ;;
    --*) shift ;;
    -*I*) head=.head; shift ;;
    -*) shift ;;
    *) url=$1; shift ;;
    esac
done
k=$(printf '%s' "$url" | tr -c 'A-Za-z0-9' '_')
if [ ! -f "$STATE/http/$k$head" ]; then
    echo "curl: (22) The requested URL returned error: 404" >&2
    exit 22
fi
cat "$STATE/http/$k$head"
"""


def digest(n):
    return "sha256:" + format(n, "064x")


def swift_ref(version):
    """The one ref swift-binary.yml's run may be on: main for an X.Y.0 and
    its candidates, release/X.Y for a patch and its."""
    major, minor, patch = version.split("-")[0].split(".")
    return "refs/heads/main" if int(patch) == 0 else f"refs/heads/release/{major}.{minor}"


def own_part(sums):
    """SHA256SUMS's lines before the app's, the file release.yml attests."""
    lines = sums.splitlines(True)
    n = next((i for i, line in enumerate(lines) if line.split()[1].lstrip("*").startswith("fennec-studio-")),
             len(lines))
    return "".join(lines[:n])


class ReleaseVerify(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        if not os.access(DASH, os.X_OK):
            raise AssertionError(f"{DASH}, the runners' sh, is what the script is held to, and is not here")

    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.root = pathlib.Path(self.dir.name)
        self.bin = self.root / "bin"
        self.bin.mkdir()
        for name, text in (("gh", GH), ("npm", NPM_STANDIN), ("curl", CURL)):
            (self.bin / name).write_text(text)
            (self.bin / name).chmod(0o755)
        self.state = self.root / "state"

    def tearDown(self):
        self.dir.cleanup()

    def run_it(self, *args, **env):
        e = {k: v for k, v in os.environ.items() if k not in ("GH_TOKEN", "REPO", "IMAGE")}
        e.update(PATH=f"{self.bin}{os.pathsep}{os.environ['PATH']}", STATE=str(self.state), REPO="o/r",
                 IMAGE=IMAGE, TMPDIR=self.dir.name)
        e.update(env)
        return subprocess.run([DASH, str(SCRIPT), *args], env=e, capture_output=True, text=True, timeout=120)

    def listed(self, tag):
        got = self.run_it("--assets", tag)
        self.assertEqual(got.returncode, 0, got.stderr)
        return [tuple(line.split(" ", 1)) for line in got.stdout.splitlines()]

    def http(self, url, body, head=False):
        (self.state / "http").mkdir(exist_ok=True)
        (self.state / "http" / (key(url) + (".head" if head else ""))).write_text(body)

    def attest(self, data, workflow, ref, runner="github-hosted"):
        d = hashlib.sha256(data).hexdigest() if isinstance(data, bytes) else data.removeprefix("sha256:")
        with open(self.state / "attested", "a") as f:
            f.write(f"{d} {workflow} {ref} {runner}\n")

    def given(self, tag, draft=False, prerelease=None, latest="v0.2.0", skip=()):
        """A release that verifies: every asset there, attested by its
        workflow at its ref, SHA256SUMS's lines before the app's attested by
        release.yml at the tag, the image's three tags on the registry and
        attested, npm's four packages and PyPI's files attested by
        packages.yml. `skip` leaves out what a case breaks."""
        if self.state.exists():
            shutil.rmtree(self.state)
        self.state.mkdir()
        version = tag[1:]
        candidate = "-" in version
        assets = [(kind, name) for kind, name in self.listed(tag) if not draft or kind != "desktop"]
        files = self.state / "files"
        files.mkdir()
        sums = []
        for kind, name in assets:
            if name == "SHA256SUMS":
                continue
            data = f"{name} as {kind} built it\n".encode()
            if name.endswith(".checksum"):
                data = (hashlib.sha256((files / name.removesuffix(".checksum")).read_bytes()).hexdigest() + "\n").encode()
            (files / name).write_bytes(data)
            if not name.endswith(".checksum"):
                sums.append(f"{hashlib.sha256(data).hexdigest()}  {name}\n")
            if ("attest", name) in skip:
                continue
            ref = {"release": f"refs/tags/{tag}", "swift": swift_ref(version), "desktop": "refs/heads/main"}[kind]
            self.attest(data, {"release": "release.yml", "swift": "swift-binary.yml",
                               "desktop": "desktop.yml"}[kind], ref)
        self.tag = tag
        self.sums("".join(sums), attest=("attest", "SHA256SUMS") not in skip)
        self.release = {"isDraft": draft, "isPrerelease": candidate if prerelease is None else prerelease,
                        "assets": [{"name": n} for _, n in assets]}
        self.write_release()
        if latest:
            (self.state / "latest").write_text(latest + "\n")
        # The image: the registry's digest for each tag, and attested.
        (self.state / "registry").mkdir()
        self.http("https://ghcr.io/token?scope=repository:o/fennec-server:pull", '{"token":"t"}')
        for n, ref in enumerate((version, f"{version}-amd64", f"{version}-arm64"), 1):
            (self.state / "registry" / ref).write_text(digest(n))
            self.http(f"https://ghcr.io/v2/o/fennec-server/manifests/{ref}",
                      f"HTTP/2 200\r\ncontent-type: x\r\ndocker-content-digest: {digest(n)}\r\n\r\n", head=True)
            if ("image", ref) not in skip:
                self.attest(digest(n), "release.yml", f"refs/tags/{tag}")
        # npm and PyPI.
        (self.state / "npm").mkdir()
        for pkg in NPM:
            self.npm(pkg, version)
        pyversion = re.sub(r"-rc\.(\d+)$", r"rc\1", version)
        names = [f"fennecdb-{pyversion}-py3-none-any.whl", f"fennecdb-{pyversion}.tar.gz"]
        self.http(f"https://pypi.org/pypi/fennecdb/{pyversion}/json",
                  json.dumps({"urls": [{"filename": f} for f in names]}))
        for f in names:
            self.pypi(pyversion, f)

    def write_release(self):
        (self.state / "release.json").write_text(json.dumps(self.release))

    def sums(self, text, attest=True):
        """SHA256SUMS as `text`, its lines before the app's attested by
        release.yml at the tag where `attest`: what the tag's own run wrote,
        right or wrong."""
        (self.state / "files" / "SHA256SUMS").write_text(text)
        if attest:
            self.attest(own_part(text).encode(), "release.yml", f"refs/tags/{self.tag}")

    def not_checked(self, got):
        """The checks a failure names as not made, in order."""
        return [line.removeprefix("not checked: ") for line in got.stderr.splitlines()
                if line.startswith("not checked: ")]

    def npm(self, pkg, version, workflow=".github/workflows/packages.yml", repository="https://github.com/o/r",
            provenance=True):
        spec_ = f"{pkg}@{version}"
        url = f"https://registry.npmjs.org/-/npm/v1/attestations/{pkg.replace('/', '%2f')}@{version}"
        if provenance:
            (self.state / "npm" / key(spec_)).write_text(json.dumps(
                {"url": url, "provenance": {"predicateType": SLSA}}))
        statement = {"predicate": {"buildDefinition": {"externalParameters": {"workflow": {
            "ref": "refs/tags/v" + version, "repository": repository, "path": workflow}}}}}
        payload = base64.b64encode(json.dumps(statement).encode()).decode()
        self.http(url, json.dumps({"attestations": [
            {"predicateType": "https://github.com/npm/attestation/tree/main/specs/publish/v0.1", "bundle": {}},
            {"predicateType": SLSA, "bundle": {"dsseEnvelope": {"payload": payload}}}]}))

    def pypi(self, pyversion, f, workflow="packages.yml", repository="o/r"):
        self.http(f"https://pypi.org/integrity/fennecdb/{pyversion}/{f}/provenance", json.dumps(
            {"version": 1, "attestation_bundles": [{"publisher": {
                "kind": "GitHub", "repository": repository, "workflow": workflow, "environment": "pypi"},
                "attestations": [{}]}]}))

    def assertVerifies(self, got, assets):
        self.assertEqual(got.returncode, 0, got.stdout + got.stderr)
        self.assertNotIn("FAIL", got.stdout + got.stderr)
        self.assertIn(f"holds its {assets} assets, no more", got.stdout)
        return got.stdout

    def assertFails(self, got, *why):
        self.assertEqual(got.returncode, 1, got.stdout + got.stderr)
        fail = [line for line in got.stderr.splitlines() if line.startswith("FAIL ")]
        self.assertEqual(len(fail), 1, got.stderr)
        for w in why:
            self.assertIn(w, fail[0])
        return fail[0]

    # What verifies.

    def test_a_release_verifies(self):
        self.given("v1.0.0")
        out = self.assertVerifies(self.run_it("v1.0.0"), 29)
        for line in ("ok   fennec-v1.0.0-x86_64-unknown-linux-musl.tar.gz: release.yml at refs/tags/v1.0.0",
                     "ok   FennecFFI.xcframework.zip: swift-binary.yml at refs/heads/main",
                     "ok   fennec-studio-v1.0.0-macos-arm64.dmg: desktop.yml at refs/heads/main",
                     f"ok   {IMAGE}:1.0.0 {digest(1)}: release.yml at refs/tags/v1.0.0",
                     f"ok   {IMAGE}:1.0.0-arm64 {digest(3)}: release.yml at refs/tags/v1.0.0",
                     "ok   SHA256SUMS: release.yml at refs/tags/v1.0.0, its 22 lines before the app's",
                     "ok   SHA256SUMS lists 27 assets, each by its sum",
                     "ok   npm @fennecdb/langchain@1.0.0: SLSA provenance, packages.yml at refs/tags/v1.0.0",
                     "ok   npm audit signatures",
                     "ok   PyPI fennecdb-1.0.0.tar.gz: attested, packages.yml of o/r",
                     "ok   v1.0.0 verified"):
            self.assertIn(line, out)
        # One line an asset, SHA256SUMS's its attestation's.
        self.assertEqual(sum(1 for line in out.splitlines() if re.match(r"ok   \S+: \S+\.yml at ", line)), 29)

    def test_a_candidate_verifies_with_its_app(self):
        self.given("v1.0.0-rc.2")
        out = self.assertVerifies(self.run_it("v1.0.0-rc.2"), 29)
        for line in ("ok   v1.0.0-rc.2 is a published pre-release\n",
                     "ok   SHA256SUMS: release.yml at refs/tags/v1.0.0-rc.2, its 22 lines before the app's",
                     "ok   fennec-studio-v1.0.0-rc.2-macos-arm64.dmg: desktop.yml at refs/heads/main",
                     "ok   fennec-studio-v1.0.0-rc.2-linux-arm64.tar.xz: desktop.yml at refs/heads/main",
                     "ok   PyPI fennecdb-1.0.0rc2-py3-none-any.whl"):
            self.assertIn(line, out)

    def test_it_says_whose_app_the_download_page_links(self):
        # The page is moved once the app's files are there, by hand.
        linked = re.search(r'^APP_RELEASE = "(.+)"$', (ROOT / "site" / "build.py").read_text(encoding="utf-8"), re.M).group(1)
        self.given("v99.0.0")
        said = self.assertVerifies(self.run_it("v99.0.0"), 29).splitlines()
        at = next(i for i, line in enumerate(said) if line.startswith("note "))
        self.assertIn(f"the app of release {linked}: APP_RELEASE in site/build.py moves it to 99.0.0,", said[at])
        self.assertEqual(said[at + 1:], [f"     {name} {(self.state / 'files' / name).stat().st_size}"
                                         for kind, name in self.listed("v99.0.0") if kind == "desktop"])
        self.given(f"v{linked}")
        self.assertNotIn("the download page", self.assertVerifies(self.run_it(f"v{linked}"), 29))

    def test_the_candidate_from_before_the_app_verifies_without_it(self):
        self.given("v1.0.0-rc.1")
        out = self.assertVerifies(self.run_it("v1.0.0-rc.1"), 24)
        self.assertIn("ok   v1.0.0-rc.1 is a published pre-release, from before a candidate carried the app\n", out)
        self.assertNotIn("fennec-studio", out)
        self.assertNotIn("the download page", out)

    def test_a_draft_verifies_as_far_as_a_draft_goes(self):
        self.given("v1.0.0", draft=True, latest="")
        out = self.assertVerifies(self.run_it("v1.0.0"), 24)
        self.assertIn("verified as far as a draft goes", out)
        self.assertFalse((self.state / "npm-calls").exists())

    def test_xcframework_at_the_one_ref_its_version_takes(self):
        # main for an X.Y.0 and its candidates, release/X.Y for a patch and
        # its, never the other: a writer may push `release/1.0` with an
        # edited swift-binary.yml, whose run attests whatever it is given.
        cases = (
            ("v1.0.0", "refs/heads/main", True), ("v1.0.0", "refs/heads/release/1.0", False),
            ("v1.4.0", "refs/heads/release/1.4", False),
            ("v1.4.2", "refs/heads/release/1.4", True), ("v1.4.2", "refs/heads/main", False),
            ("v1.4.2", "refs/heads/release/1.3", False),
            ("v1.0.0-rc.2", "refs/heads/main", True), ("v1.0.0-rc.2", "refs/heads/release/1.0", False),
            ("v1.0.1-rc.2", "refs/heads/release/1.0", True), ("v1.0.1-rc.2", "refs/heads/main", False),
        )
        for tag, ref, passes in cases:
            with self.subTest(tag=tag, ref=ref):
                self.given(tag)
                lines = (self.state / "attested").read_text().replace(
                    f"swift-binary.yml {swift_ref(tag[1:])}", f"swift-binary.yml {ref}")
                (self.state / "attested").write_text(lines)
                got = self.run_it(tag)
                if passes:
                    out = self.assertVerifies(got, 29)
                    self.assertIn(f"ok   FennecFFIDynamic.xcframework.zip: swift-binary.yml at {ref}", out)
                else:
                    self.assertFails(got, "FennecFFI.xcframework.zip: no attestation by swift-binary.yml at"
                                     f" {swift_ref(tag[1:])}:")

    # An asset missing or wrong.

    def test_a_missing_attestation(self):
        self.given("v1.0.0", skip=[("attest", "fennecdb_1.0.0-1_arm64.deb")])
        self.assertFails(self.run_it("v1.0.0"), "fennecdb_1.0.0-1_arm64.deb: no attestation by release.yml at"
                         " refs/tags/v1.0.0", "HTTP 404")

    def test_a_wrong_signer(self):
        # A server tarball vouched for by desktop.yml's `attach`, or by a
        # workflow of a branch: each run of the repository can attest.
        for workflow, ref in (("desktop.yml", "refs/heads/main"), ("release.yml", "refs/heads/main"),
                              ("release.yml", "refs/heads/evil"), ("release.yml", "refs/tags/v0.9.9")):
            with self.subTest(workflow=workflow, ref=ref):
                name = "fennec-v1.0.0-x86_64-unknown-linux-musl.tar.gz"
                self.given("v1.0.0", skip=[("attest", name)])
                self.attest((self.state / "files" / name).read_bytes(), workflow, ref)
                self.assertFails(self.run_it("v1.0.0"), f"{name}: no attestation by release.yml at refs/tags/v1.0.0",
                                 "no matching CertificateIdentity")
        # The app attested by release.yml, and the XCFramework by a branch.
        name = "fennec-studio-v1.0.0-linux-x64.tar.xz"
        self.given("v1.0.0", skip=[("attest", name)])
        self.attest((self.state / "files" / name).read_bytes(), "release.yml", "refs/tags/v1.0.0")
        self.assertFails(self.run_it("v1.0.0"), f"{name}: no attestation by desktop.yml at refs/heads/main")
        self.given("v1.0.0", skip=[("attest", "FennecFFI.xcframework.zip")])
        self.attest((self.state / "files" / "FennecFFI.xcframework.zip").read_bytes(), "swift-binary.yml",
                    "refs/heads/topic")
        self.assertFails(self.run_it("v1.0.0"), "FennecFFI.xcframework.zip: no attestation by swift-binary.yml at"
                         " refs/heads/main:")

    def test_a_checksum_naming_another_digest(self):
        name = "FennecFFI.xcframework.zip.checksum"
        self.given("v1.0.0")
        (self.state / "files" / name).write_text("0" * 64 + "\n")
        self.assertFails(self.run_it("v1.0.0"), f"{name} holds [{'0' * 64}], and FennecFFI.xcframework.zip is")

    def test_a_signer_workflow_of_a_longer_name(self):
        # `release.yml-x.yml` at the right ref satisfied a prefix match.
        name = "fennec-v1.0.0-x86_64-unknown-linux-musl.tar.gz"
        self.given("v1.0.0", skip=[("attest", name)])
        self.attest((self.state / "files" / name).read_bytes(), "release.yml-x.yml", "refs/tags/v1.0.0")
        self.assertFails(self.run_it("v1.0.0"), f"{name}: no attestation by release.yml at refs/tags/v1.0.0")

    def test_a_self_hosted_runners_attestation(self):
        name = "fennec-web-v1.0.0.tar.gz"
        self.given("v1.0.0", skip=[("attest", name)])
        self.attest((self.state / "files" / name).read_bytes(), "release.yml", "refs/tags/v1.0.0", "self-hosted")
        self.assertFails(self.run_it("v1.0.0"), f"{name}: no attestation by release.yml")

    def test_an_attestation_of_other_bytes(self):
        # A rebuild attested; the release holds the first build's bytes.
        name = "fennecdb-android-1.0.0.aar"
        self.given("v1.0.0", skip=[("attest", name)])
        self.attest(b"a rebuild", "release.yml", "refs/tags/v1.0.0")
        self.assertFails(self.run_it("v1.0.0"), f"{name}: no attestation by release.yml")

    def test_a_missing_asset(self):
        for name in ("fennec-v1.0.0-aarch64-pc-windows-msvc.zip", "FennecFFI.xcframework.zip.checksum",
                     "fennec-studio-v1.0.0-windows-arm64.zip", "SHA256SUMS"):
            with self.subTest(name=name):
                self.given("v1.0.0")
                self.release["assets"].remove({"name": name})
                self.write_release()
                self.assertFails(self.run_it("v1.0.0"), f"v1.0.0 lacks {name}")
        # Beside one of release.yml's, the app's are named and wait for nothing.
        self.given("v1.0.0-rc.2")
        self.take_out("fennec-web-v1.0.0-rc.2.tar.gz", "fennec-studio-v1.0.0-rc.2-macos-arm64.dmg")
        got = self.run_it("v1.0.0-rc.2")
        self.assertFails(got, "v1.0.0-rc.2 lacks fennec-studio-v1.0.0-rc.2-macos-arm64.dmg, fennec-web-v1.0.0-rc.2.tar.gz,"
                         " which release.yml and desktop.yml attach")
        self.assertIn("SHA256SUMS's attestation", self.not_checked(got))

    def take_out(self, *names):
        """The release and its SHA256SUMS as before those files were there."""
        files = self.state / "files"
        for name in names:
            (files / name).unlink()
        self.release["assets"] = [a for a in self.release["assets"] if a["name"] not in names]
        self.write_release()
        self.sums("".join(line for line in (files / "SHA256SUMS").read_text().splitlines(True) if line.split()[1] not in names))

    def test_a_release_whose_app_is_not_attached_yet(self):
        # Public since step 4, while desktop.yml builds, or waits hours for a
        # Mac: every other file is verified now, and the run fails all the same.
        for tag in ("v1.0.0-rc.2", "v1.0.0"):
            app = [name for kind, name in self.listed(tag) if kind == "desktop"]
            for lacks in (app, app[:1]):
                with self.subTest(tag=tag, lacks=len(lacks)):
                    self.given(tag)
                    self.take_out(*lacks)
                    got = self.run_it(tag)
                    self.assertFails(got, f"{tag} lacks {', '.join(sorted(lacks))}, which desktop.yml attaches (RELEASING.md, step 5):"
                                     " every other check passed")
                    self.assertEqual(self.not_checked(got), [])
                    self.assertNotIn(f"{tag} verified", got.stdout)
                    there = 29 - len(lacks)
                    self.assertIn(f"ok   {tag} holds its {there} assets, no more", got.stdout)
                    self.assertIn(f"ok   SHA256SUMS lists {there - 2} assets, each by its sum", got.stdout)
                    self.assertEqual(sum(1 for line in got.stdout.splitlines() if re.match(r"ok   \S+: \S+\.yml at ", line)), there)
                    for line in ("ok   npm audit signatures", "ok   PyPI fennecdb-", f"ok   {IMAGE}:{tag[1:]}-arm64 "):
                        self.assertIn(line, got.stdout)
        # Nothing wrong with the rest is passed over, and one attached once
        # and gone since is no file still to come.
        name = "fennec-v1.0.0-x86_64-unknown-linux-musl.tar.gz"
        self.given("v1.0.0", skip=[("attest", name)])
        self.take_out(*app)
        self.assertFails(self.run_it("v1.0.0"), f"{name}: no attestation by release.yml at refs/tags/v1.0.0")
        self.given("v1.0.0")
        self.release["assets"].remove({"name": app[0]})
        self.write_release()
        self.assertFails(self.run_it("v1.0.0"), f"v1.0.0 lacks {app[0]}, which SHA256SUMS lists: attached once, and gone")

    def test_an_extra_asset(self):
        self.given("v1.0.0")
        self.release["assets"].append({"name": "fennec-v1.0.0-riscv64-unknown-linux-musl.tar.gz"})
        self.write_release()
        self.assertFails(self.run_it("v1.0.0"), "holds fennec-v1.0.0-riscv64-unknown-linux-musl.tar.gz, which no"
                         " workflow attaches")
        # The app's downloads on the candidate from before one carried them.
        self.given("v1.0.0-rc.1")
        self.release["assets"].append({"name": "fennec-studio-v1.0.0-rc.1-macos-arm64.dmg"})
        self.write_release()
        self.assertFails(self.run_it("v1.0.0-rc.1"), "holds fennec-studio-v1.0.0-rc.1-macos-arm64.dmg")

    def test_a_candidate_that_is_no_pre_release_and_the_reverse(self):
        self.given("v1.0.0-rc.1", prerelease=False)
        self.assertFails(self.run_it("v1.0.0-rc.1"), "v1.0.0-rc.1 is a candidate and its release is no"
                         " pre-release")
        self.given("v1.0.0", prerelease=True)
        self.assertFails(self.run_it("v1.0.0"), "v1.0.0 is a release and is marked a pre-release")

    def test_latest_on_a_candidate(self):
        self.given("v1.0.0-rc.1", latest="v1.0.0-rc.1")
        self.assertFails(self.run_it("v1.0.0-rc.1"), "GitHub's Latest is v1.0.0-rc.1, no X.Y.Z release")

    def test_sha256sums_held_to_the_assets(self):
        # Each written and attested by the tag's run, wrong all the same.
        name = "fennec-ffi-v1.0.0-x86_64-unknown-linux-gnu.tar.gz"
        sums = self.state / "files" / "SHA256SUMS"

        def own(change):
            """`change` to the lines before the app's alone."""
            def apply(t):
                head = own_part(t)
                return change(head) + t[len(head):]
            return apply

        cases = (
            ("a wrong sum", own(lambda t: re.sub(r"^\w+(  " + re.escape(name) + ")", "0" * 64 + r"\1", t,
                                                 flags=re.M)),
             f"SHA256SUMS lists {name} with {'0' * 64}"),
            ("a line missing", own(lambda t: "".join(l for l in t.splitlines(True) if not l.endswith(name + "\n"))),
             f"SHA256SUMS lists no {name}"),
            ("a line twice", own(lambda t: t + next(l for l in t.splitlines(True) if l.endswith(name + "\n"))),
             f"SHA256SUMS lists {name} more than once"),
            ("a line for no asset", own(lambda t: t + "0" * 64 + "  other.tar.gz\n"),
             "SHA256SUMS has 28 lines for 27"),
        )
        for what, change, why in cases:
            with self.subTest(what=what):
                self.given("v1.0.0")
                self.sums(change(sums.read_text()))
                self.assertFails(self.run_it("v1.0.0"), why)

    def test_sha256sums_attested_before_a_sum_is_read(self):
        # Unattested: a release made by a branch's dispatch, or SHA256SUMS
        # replaced by hand. Nothing after it is checked, and it says so.
        self.given("v1.0.0", skip=[("attest", "SHA256SUMS")])
        got = self.run_it("v1.0.0")
        self.assertFails(got, "SHA256SUMS: its 22 lines before the app's are no file release.yml attested at"
                         " refs/tags/v1.0.0, so no sum in it is read", "HTTP 404")
        self.assertEqual(self.not_checked(got), [
            "SHA256SUMS's sums", "each .checksum", "each asset's attestation", "the image's three tags",
            "npm's provenance", "npm audit signatures", "PyPI's attestations"])
        # Attested by another workflow, or at another ref.
        for workflow, ref in (("desktop.yml", "refs/heads/main"), ("release.yml", "refs/heads/main")):
            with self.subTest(workflow=workflow, ref=ref):
                self.given("v1.0.0", skip=[("attest", "SHA256SUMS")])
                text = (self.state / "files" / "SHA256SUMS").read_text()
                self.attest(own_part(text).encode(), workflow, ref)
                self.assertFails(self.run_it("v1.0.0"), "SHA256SUMS: its 22 lines before the app's are no file"
                                 " release.yml attested", "no matching CertificateIdentity")

    def test_two_files_names_swapped(self):
        # Each file is attested by the tag's run, and an attestation names
        # bytes, not a name: swapped, with SHA256SUMS written to match, each
        # verifies alone. The tag's own SHA256SUMS is what refuses it.
        self.given("v1.0.0")
        a, b = (self.state / "files" / f"fennec-v1.0.0-{t}-unknown-linux-musl.tar.gz" for t in ("x86_64", "aarch64"))
        da, db = a.read_bytes(), b.read_bytes()
        a.write_bytes(db)
        b.write_bytes(da)
        sums = self.state / "files" / "SHA256SUMS"
        ha, hb = hashlib.sha256(da).hexdigest(), hashlib.sha256(db).hexdigest()
        self.sums(sums.read_text().replace(ha, "@").replace(hb, ha).replace("@", hb), attest=False)
        self.assertFails(self.run_it("v1.0.0"), "SHA256SUMS: its 22 lines before the app's are no file release.yml"
                         " attested at refs/tags/v1.0.0")

    def test_the_apps_lines_are_held_by_their_files(self):
        # Appended by desktop.yml after the publish and attested by no run:
        # each held to its file, which its own attestation holds.
        name = "fennec-studio-v1.0.0-linux-arm64.tar.xz"
        self.given("v1.0.0")
        sums = self.state / "files" / "SHA256SUMS"
        self.sums(re.sub(r"^\w+(  " + re.escape(name) + ")", "1" * 64 + r"\1", sums.read_text(), flags=re.M),
                  attest=False)
        self.assertFails(self.run_it("v1.0.0"), f"SHA256SUMS lists {name} with {'1' * 64}")
        # One of release.yml's lines after the app's: no run wrote it there.
        self.given("v1.0.0")
        lines = sums.read_text().splitlines(True)
        moved = next(l for l in lines if "fennec-web-v1.0.0.tar.gz" in l)
        self.sums("".join(l for l in lines if l != moved) + moved, attest=False)
        self.assertFails(self.run_it("v1.0.0"), "SHA256SUMS lists fennec-web-v1.0.0.tar.gz after the app's lines")

    def test_a_failure_names_every_check_it_did_not_make(self):
        # Stopped in the attestations: the assets after the one that failed,
        # then every check after.
        self.given("v1.0.0", skip=[("attest", "fennecdb-1.0.0-1.aarch64.rpm")])
        got = self.run_it("v1.0.0")
        self.assertFails(got, "fennecdb-1.0.0-1.aarch64.rpm: no attestation by release.yml")
        self.assertEqual(self.not_checked(got), [
            "the attestations of FennecFFI.xcframework.zip, FennecFFI.xcframework.zip.checksum,"
            " FennecFFIDynamic.xcframework.zip, fennec-studio-v1.0.0-macos-arm64.dmg,"
            " fennec-studio-v1.0.0-windows-x64.zip, fennec-studio-v1.0.0-windows-arm64.zip,"
            " fennec-studio-v1.0.0-linux-x64.tar.xz, fennec-studio-v1.0.0-linux-arm64.tar.xz",
            "the image's three tags", "npm's provenance", "npm audit signatures", "PyPI's attestations"])
        self.assertTrue(got.stderr.rstrip().endswith("not checked: PyPI's attestations"))
        # The image's second tag; npm's second package; the first check.
        self.given("v1.0.0", skip=[("image", "1.0.0-amd64")])
        got = self.run_it("v1.0.0")
        self.assertEqual(self.not_checked(got)[:2], [f"{IMAGE}:1.0.0-arm64", "npm's provenance"])
        self.given("v1.0.0")
        (self.state / "npm" / key("@fennecdb/react@1.0.0")).unlink()
        got = self.run_it("v1.0.0")
        self.assertEqual(self.not_checked(got), [
            "npm's provenance of @fennecdb/cloudflare, @fennecdb/langchain", "npm audit signatures",
            "PyPI's attestations"])
        got = self.run_it("vfoo")
        self.assertEqual(len(self.not_checked(got)), 11)
        # The last check's last file leaves nothing.
        self.given("v1.0.0")
        (self.state / "http" / key("https://pypi.org/integrity/fennecdb/1.0.0/fennecdb-1.0.0.tar.gz/provenance")
         ).unlink()
        got = self.run_it("v1.0.0")
        self.assertFails(got, "PyPI's fennecdb-1.0.0.tar.gz has no attestation")
        self.assertEqual(self.not_checked(got), [])

    # The image.

    def test_the_image_unattested(self):
        for ref in ("1.0.0", "1.0.0-amd64", "1.0.0-arm64"):
            with self.subTest(ref=ref):
                self.given("v1.0.0", skip=[("image", ref)])
                self.assertFails(self.run_it("v1.0.0"), f"{IMAGE}:{ref} (sha256:", "no attestation by release.yml"
                                 " at refs/tags/v1.0.0")

    def test_the_image_not_on_the_registry(self):
        self.given("v1.0.0")
        (self.state / "http" / (key("https://ghcr.io/v2/o/fennec-server/manifests/1.0.0-amd64") + ".head")).unlink()
        self.assertFails(self.run_it("v1.0.0"), f"{IMAGE}:1.0.0-amd64 is not on the registry")

    def test_the_attested_digest_is_not_the_one_served(self):
        # gh found an attested list; the registry serves another for the tag.
        self.given("v1.0.0")
        (self.state / "gh-sees").mkdir()
        (self.state / "gh-sees" / "1.0.0").write_text(digest(9))
        self.attest(digest(9), "release.yml", "refs/tags/v1.0.0")
        self.assertFails(self.run_it("v1.0.0"), f"{IMAGE}:1.0.0: the attestation names [{digest(9)[7:]}], not"
                         f" {digest(1)}")

    # npm and PyPI.

    def test_an_npm_package_without_provenance(self):
        self.given("v1.0.0")
        (self.state / "npm" / key("@fennecdb/cloudflare@1.0.0")).unlink()
        self.assertFails(self.run_it("v1.0.0"), "npm @fennecdb/cloudflare@1.0.0 carries no SLSA provenance")

    def test_an_npm_package_not_published(self):
        self.given("v1.0.0")
        (self.state / "npm" / (key("@fennecdb/react@1.0.0") + ".missing")).write_text("")
        self.assertFails(self.run_it("v1.0.0"), "npm @fennecdb/react@1.0.0 could not be read", "404")

    def test_an_npm_package_from_another_workflow(self):
        for workflow, repository in ((".github/workflows/release.yml", "https://github.com/o/r"),
                                     (".github/workflows/packages.yml", "https://github.com/someone/r")):
            with self.subTest(workflow=workflow, repository=repository):
                self.given("v1.0.0")
                self.npm("@fennecdb/web", "1.0.0", workflow=workflow, repository=repository)
                self.assertFails(self.run_it("v1.0.0"), "npm @fennecdb/web@1.0.0: its provenance names"
                                 f" [{repository} {workflow} refs/tags/v1.0.0]")

    def test_npm_audit_signatures_failing(self):
        self.given("v1.0.0")
        (self.state / "npm-audit-fails").write_text("")
        self.assertFails(self.run_it("v1.0.0"), "npm audit signatures over the four packages",
                         "invalid attestation")

    def test_a_pypi_file_without_attestations(self):
        self.given("v1.0.0")
        (self.state / "http" / key("https://pypi.org/integrity/fennecdb/1.0.0/fennecdb-1.0.0.tar.gz/provenance")
         ).unlink()
        self.assertFails(self.run_it("v1.0.0"), "PyPI's fennecdb-1.0.0.tar.gz has no attestation")

    def test_a_pypi_file_attested_by_another_publisher(self):
        self.given("v1.0.0")
        self.pypi("1.0.0", "fennecdb-1.0.0-py3-none-any.whl", workflow="other.yml")
        self.assertFails(self.run_it("v1.0.0"), "PyPI's fennecdb-1.0.0-py3-none-any.whl: its attestations name no"
                         " publisher packages.yml of o/r")

    def test_no_pypi_release(self):
        self.given("v1.0.0")
        (self.state / "http" / key("https://pypi.org/pypi/fennecdb/1.0.0/json")).unlink()
        self.assertFails(self.run_it("v1.0.0"), "PyPI holds no files of fennecdb 1.0.0")

    def test_the_usage_and_a_tag_that_is_no_release(self):
        for args in ([], ["--assets"], ["a", "b"]):
            got = subprocess.run([DASH, str(SCRIPT), *args], capture_output=True, text=True, timeout=60)
            self.assertEqual(got.returncode, 2)
            self.assertIn("tools/release-verify.sh TAG", got.stderr)
        for tag in ("1.0.0", "v1.0", "vfoo", "v1.0.0;id", "v1.0.0-1", "v1.0.0-beta.1", "v1.0.0-rc.0"):
            with self.subTest(tag=tag):
                self.assertFails(self.run_it(tag), f"{tag} is no release's tag: vX.Y.Z, or vX.Y.Z-rc.N for a"
                                 " candidate, N from 1")


class Assets(unittest.TestCase):
    """The script's list, held to what the workflows attach: release.yml's
    builds' matrices and the names their steps and scripts give the files,
    the XCFramework's three as swift-binary.yml keeps and attests them,
    SHA256SUMS, and the app's five as desktop.yml's attach.sh names them.
    Every job handing `publish` a file (a `dist-*` artifact) is one whose
    names `built` derives: a new one fails here by its name, not as an
    extra asset at the release."""

    # release.yml's jobs whose files' names `built` derives.
    DERIVED = {"binaries", "windows", "linux-ffi", "wasm", "apple", "android", "linux-packages"}

    def uploaders(self, jobs):
        """The jobs uploading an artifact `publish` downloads (`dist-*`)."""
        return sorted(name for name, job in jobs.items()
                      if any(str(s.get("uses", "")).startswith("actions/upload-artifact")
                             and str((s.get("with") or {}).get("name", "")).startswith("dist-")
                             for s in wc.steps(job)))

    def underived(self, jobs):
        return [name for name in self.uploaders(jobs) if name not in self.DERIVED]

    def listed(self, tag):
        got = subprocess.run([DASH, str(SCRIPT), "--assets", tag], capture_output=True, text=True, timeout=60)
        self.assertEqual(got.returncode, 0, got.stderr)
        return {name: kind for kind, name in (line.split(" ", 1) for line in got.stdout.splitlines())}

    def workflow(self, name):
        return wc.read((ROOT / ".github" / "workflows" / name).read_text(encoding="utf-8"))

    def runs(self, job):
        return "\n".join(str(s["run"]) for s in wc.steps(job) if "run" in s)

    def matrix(self, job, key_):
        return [str(e[key_]) for e in job["strategy"]["matrix"]["include"]]

    def text(self, path):
        return (ROOT / path).read_text(encoding="utf-8")

    def built(self, version):
        """Every file release.yml's publish attaches, from the workflows and
        the scripts that name them, each with the workflow that attests it."""
        jobs = self.workflow("release.yml")["jobs"]
        download = [s for s in wc.steps(jobs["publish"]) if str(s.get("uses", "")).startswith("actions/download-artifact")]
        self.assertEqual([str(s["with"]["pattern"]) for s in download], ["dist-*"])
        underived = self.underived(jobs)
        self.assertEqual(underived, [], f"release.yml's {', '.join(underived)} upload a dist-* artifact, which"
                         " `publish` attaches, and no line of this test derives the files' names: derive them"
                         " here and add them to tools/release-verify.sh's list")
        self.assertEqual(set(self.uploaders(jobs)), self.DERIVED)
        want = {}
        binaries = self.runs(jobs["binaries"])
        self.assertIn('stage="fennec-v${version}-${t}"', binaries)
        self.assertIn('tools/reproducible.py tar "dist/${stage}.tar.gz"', binaries)
        for targets in self.matrix(jobs["binaries"], "targets"):
            for t in targets.split():
                want[f"fennec-v{version}-{t}.tar.gz"] = "release"
        # Each target's symbols, beside its tarball or zip: tools/symbols.sh
        # names them, and both builds hand them on.
        symbols = self.text("tools/symbols.sh")
        self.assertIn("name=fennec-v$version-$target-symbols", symbols)
        self.assertIn('"$dist/$name.tar.xz"', symbols)
        self.assertIn('sh tools/symbols.sh "$version" "$t" "$stage" dist', binaries)
        self.assertIn('sh tools/symbols.sh "$version" "$target" "$work/$stage" "$dist"', self.text("tools/windows-zip.sh"))
        for job in ("binaries", "windows"):
            upload = next(s for s in wc.steps(jobs[job]) if str(s.get("uses", "")).startswith("actions/upload-artifact"))
            self.assertIn("dist/*-symbols.tar.xz", str(upload["with"]["path"]).split())
        for t in [t for ts in self.matrix(jobs["binaries"], "targets") for t in ts.split()] + self.matrix(jobs["windows"], "target"):
            want[f"fennec-v{version}-{t}-symbols.tar.xz"] = "release"
        self.assertIn('tools/windows-zip.sh "${TAG#v}" ${{ matrix.target }} dist', self.runs(jobs["windows"]))
        self.assertIn("stage=fennec-v$version-$target", self.text("tools/windows-zip.sh"))
        self.assertIn('tools/reproducible.py zip "$dist/$stage.zip"', self.text("tools/windows-zip.sh"))
        for t in self.matrix(jobs["windows"], "target"):
            want[f"fennec-v{version}-{t}.zip"] = "release"
        self.assertIn('tools/linux-ffi.sh "${TAG#v}" ${{ matrix.target }} dist', self.runs(jobs["linux-ffi"]))
        self.assertIn("stage=fennec-ffi-v$version-$target", self.text("tools/linux-ffi.sh"))
        self.assertIn('"$dist/$stage.tar.gz"', self.text("tools/linux-ffi.sh"))
        for t in self.matrix(jobs["linux-ffi"], "target"):
            want[f"fennec-ffi-v{version}-{t}.tar.gz"] = "release"
        self.assertIn('tools/reproducible.py tar "dist/fennec-web-v${version}.tar.gz"', self.runs(jobs["wasm"]))
        want[f"fennec-web-v{version}.tar.gz"] = "release"
        self.assertIn('"$OUT/fennecdb-android-$version.aar"', self.text("integrations/kotlin/build-aar.sh"))
        want[f"fennecdb-android-{version}.aar"] = "release"
        packages = self.text("tools/linux-packages.sh")
        self.assertIn("deb) file=fennecdb_${version}-1_$arch.deb ;;", packages)
        self.assertIn("rpm) file=fennecdb-$version-1.$triple.rpm ;;", packages)
        triples = dict(re.findall(r"^\s*(amd64|arm64)\) triple=(\w+) ;;", packages, re.M))
        for arch in self.matrix(jobs["linux-packages"], "arch"):
            want[f"fennecdb_{version}-1_{arch}.deb"] = "release"
            want[f"fennecdb-{version}-1.{triples[arch]}.rpm"] = "release"
        # The XCFramework: what `apple` hands on is what swift-binary.yml
        # kept and attests; `publish` sets the three aside while it attests.
        apple = [s for s in wc.steps(jobs["apple"]) if str(s.get("uses", "")).startswith("actions/upload-artifact")]
        names = [pathlib.PurePath(p).name for p in str(apple[0]["with"]["path"]).split()]
        swift = self.workflow("swift-binary.yml")["jobs"]
        kept = [s for s in wc.steps(swift["build"]) if str(s.get("uses", "")).startswith("actions/upload-artifact")]
        paths = [pathlib.PurePath(p) for p in str(kept[0]["with"]["path"]).split()]
        self.assertEqual(names, [p.name for p in paths])
        # Where build-xcframework.sh writes them: a path wrong beside two
        # right ones fails no upload, and the tag stopped at the third.
        self.assertIn('\nOUT="$ROOT/integrations/swift/build"\n', self.text("integrations/swift/build-xcframework.sh"))
        self.assertEqual({str(p.parent) for p in paths}, {"integrations/swift/build"})
        self.assertTrue(any(str(s.get("uses", "")).startswith("actions/attest-build-provenance")
                            for s in wc.steps(swift["pull-request"])))
        publish = self.runs(jobs["publish"])
        self.assertIn("mv dist/" + " dist/".join(names) + " swift/", publish)
        for n in names:
            want[n] = "swift"
        self.assertIn("sha256sum $(ls *.tar.gz *.tar.xz *.zip *.aar *.deb *.rpm 2>/dev/null) > SHA256SUMS", publish)
        # SHA256SUMS attested once written, in the tag's own run alone.
        names = [str(s.get("name", "")) for s in wc.steps(jobs["publish"])]
        attest = next(s for s in wc.steps(jobs["publish"]) if str((s.get("with") or {}).get("subject-path", ""))
                      == "dist/SHA256SUMS")
        self.assertTrue(str(attest["uses"]).startswith("actions/attest-build-provenance@"))
        self.assertEqual(str(attest["if"]), "steps.own.outputs.attest == 'true'")
        self.assertGreater(names.index(str(attest["name"])), names.index("Checksums"))
        self.assertLess(names.index(str(attest["name"])), names.index("Publish"))
        want["SHA256SUMS"] = "sums"
        return want

    def test_a_new_job_handing_publish_a_file_fails_by_name(self):
        jobs = dict(self.workflow("release.yml")["jobs"])
        jobs.update(wc.read(textwrap.dedent("""
            riscv:
              runs-on: ubuntu-latest
              steps:
                - uses: actions/upload-artifact@cf430e030ddbb5b0abf93d22962f4752f3646cd9 # v7.0.2
                  with:
                    name: dist-riscv
                    path: dist/*
            notes:
              runs-on: ubuntu-latest
              steps:
                - uses: actions/upload-artifact@cf430e030ddbb5b0abf93d22962f4752f3646cd9 # v7.0.2
                  with:
                    name: notes
                    path: notes.md
        """)))
        self.assertEqual(self.underived(jobs), ["riscv"])

    def app(self, version):
        attach = self.text("integrations/studio-desktop/scripts/attach.sh")
        bases = re.search(r"^\s*case \$base in\n\s*(.+?)\) ;;", attach, re.M).group(1).split(" | ")
        self.assertIn("name=fennec-studio-v$version-${base#fennec-studio-}", attach)
        desktop = (ROOT / ".github" / "workflows" / "desktop.yml").read_text(encoding="utf-8")
        self.assertIn("sh integrations/studio-desktop/scripts/attach.sh", desktop)
        return {f"fennec-studio-v{version}-{b.removeprefix('fennec-studio-')}": "desktop" for b in bases}

    def test_the_app_is_attached_by_attach_sh_alone(self):
        # Both of desktop.yml's jobs that write a release: under the names
        # the installers and the page look for, each line in SHA256SUMS, never
        # over an asset. `attach` once moved the signed DMG to a name of its
        # own, listed it nowhere and uploaded it with --clobber. One after
        # the other, since both write SHA256SUMS in the same run.
        jobs = self.workflow("desktop.yml")["jobs"]
        writers = {name: job for name, job in jobs.items() if (job.get("permissions") or {}).get("contents") == "write"}
        self.assertEqual(sorted(writers), ["attach", "attach-unsigned"])
        for name, job in writers.items():
            with self.subTest(job=name):
                self.assertIn('sh integrations/studio-desktop/scripts/attach.sh "$RELEASE" ', self.runs(job).splitlines()[-1])
                self.assertNotIn("gh ", self.runs(job))
                self.assertEqual({k: str(v) for k, v in job["concurrency"].items()},
                                 {"group": "desktop-attach-${{ github.event.inputs.release }}", "cancel-in-progress": "false"})

    def test_a_dispatch_builds_all_of_the_app_or_the_half_a_release_lacks(self):
        # Of a run whose Mac job got no runner, or whose Windows job failed,
        # one half is attached, and stays: each half is to be had alone, or
        # the other's download can never be attached.
        doc = self.workflow("desktop.yml")
        asked = doc["on"]["workflow_dispatch"]["inputs"]["systems"]
        jobs, app = doc["jobs"], self.app("1.4.2")
        mac = {name for name in app if "-macos-" in name}
        made = {"app": mac, "other-systems": set(app) - mac}
        self.assertEqual({name: len(files) for name, files in made.items()}, {"app": 1, "other-systems": 4})
        got = {}
        for systems in asked["options"]:
            ran = set()
            for name in made:
                if systems not in re.findall(r"github\.event\.inputs\.systems != '([\w-]+)'", str(jobs[name].get("if", ""))):
                    ran |= made[name]
            got[str(systems)] = ran
        self.assertEqual(got, {"all": set(app), "macos": mac, "windows-linux": set(app) - mac})
        self.assertEqual(str(asked["default"]), "all")
        # And the job that attaches takes what the jobs that ran made.
        wanted = [str(s["if"]) for s in wc.steps(jobs["attach-unsigned"]) if str(s.get("uses", "")).startswith("actions/download-artifact")]
        self.assertEqual(wanted, ["needs.app.result == 'success' && needs.sign.result == 'success' && needs.sign.outputs.signed != 'true'",
                                  "needs.other-systems.result == 'success'"])
        self.assertTrue(str(jobs["attach-unsigned"]["if"]).startswith("${{ !cancelled() && "))

    def test_a_lost_sha256sums_is_put_back_by_the_command_that_is_tried(self):
        # attach.test.ts takes the file out of the log of a run cut off
        # between the delete and the upload, by RELEASING.md's own pattern.
        pattern = re.search(r"--log-failed \| grep -oE '([^']+)' > SHA256SUMS\n", self.text("RELEASING.md")).group(1)
        self.assertIn(f'spawnSync("grep", ["-oE", "{pattern}"]', self.text("integrations/studio-desktop/test/attach.test.ts"))

    def test_the_app_is_attached_to_no_release_verified_without_it(self):
        # With no GITHUB_REPOSITORY, where any other release's run stops
        # before it asks `gh` for anything.
        script = ROOT / "integrations" / "studio-desktop" / "scripts" / "attach.sh"
        for tag in TAKEN:
            got = subprocess.run([DASH, str(script), tag, "fennec-studio-macos-arm64.dmg"], capture_output=True, text=True,
                                 timeout=60, env={"PATH": os.environ["PATH"]})
            self.assertNotEqual(got.returncode, 0)
            self.assertEqual("published before a candidate carried the app" in got.stderr,
                             "desktop" not in self.listed(tag).values(), (tag, got.stderr))

    def test_a_release_is_what_the_workflows_attach(self):
        want = {**self.built("1.4.2"), **self.app("1.4.2")}
        self.assertEqual(self.listed("v1.4.2"), want)
        self.assertEqual(len(want), 29)

    def test_a_candidate_is_too_but_the_one_from_before_the_app(self):
        for version in ("1.0.0-rc.2", "1.0.0-rc.10", "1.1.0-rc.1", "1.0.1-rc.1"):
            self.assertEqual(self.listed(f"v{version}"), {**self.built(version), **self.app(version)})
            self.assertEqual(len(self.listed(f"v{version}")), 29)
        self.assertEqual(self.listed("v1.0.0-rc.1"), self.built("1.0.0-rc.1"))
        self.assertEqual(len(self.listed("v1.0.0-rc.1")), 24)


class TagsSteps(unittest.TestCase):
    """Steps of release.yml that no run but a tag's runs, held here over
    files laid out as their builder lays them out. `apple` asked for the
    plugin's dylib behind a slash, where no zip holds one: v1.0.0-rc.1 would
    have stopped there with nothing published and its tag spent."""

    VERSION = "1.0.0-rc.1"

    def job(self, name):
        text = (ROOT / ".github" / "workflows" / "release.yml").read_text(encoding="utf-8")
        return wc.read(text)["jobs"][name]

    def step(self, job, name):
        return next(str(s["run"]) for s in wc.steps(self.job(job)) if str(s.get("name", "")) == name)

    def zipped(self, path, members):
        with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as z:
            for m in members:
                if m.endswith(".xcframework"):
                    z.writestr(f"{m}/Info.plist", "<plist/>")
                    z.writestr(f"{m}/macos-arm64_x86_64/libother.dylib", "x" * 64)
                else:
                    z.writestr(m, "x" * 64)

    def swift(self):
        """The title swift-binary.yml gives its run for VERSION, and the name
        of the artifact that run keeps."""
        doc = wc.read((ROOT / ".github" / "workflows" / "swift-binary.yml").read_text(encoding="utf-8"))
        kept = next(s for s in wc.steps(doc["jobs"]["build"]) if str(s.get("uses", "")).startswith("actions/upload-artifact"))
        said = [str(t).replace("${{ inputs.version }}", self.VERSION) for t in (doc["run-name"], kept["with"]["name"])]
        self.assertNotIn("${{", "".join(said))
        return said

    def apple(self, dynamic=None, release=None, checksum=None):
        """`apple`'s step over the three files swift-binary.yml keeps, the
        members of the dynamic zip those build-xcframework.sh names, or
        `dynamic`'s (`()`: no such zip): what it printed, its exit code and
        the files it left. `gh` answers the step's own query over a run of
        that workflow and one of another version, and hands over the files
        under the artifact's name alone."""
        script = (ROOT / "integrations/swift/build-xcframework.sh").read_text(encoding="utf-8")
        named = re.search(r'if \$dynamic; then members="([^"]+)"; else members="([^"]+)"; fi', script)
        name = "FennecFFI"
        ours, static = ([m.replace("$NAME", name) for m in g.split()] for g in named.groups())
        self.assertIn("libfennec_ffi.dylib", ours)
        with tempfile.TemporaryDirectory() as d:
            d = pathlib.Path(d)
            (d / "kept").mkdir()
            (d / "bin").mkdir()
            self.zipped(d / "kept/FennecFFI.xcframework.zip", static)
            sum_ = hashlib.sha256((d / "kept/FennecFFI.xcframework.zip").read_bytes()).hexdigest()
            (d / "kept/FennecFFI.xcframework.zip.checksum").write_text(sum_ + "\n")
            if dynamic != ():
                self.zipped(d / "kept/FennecFFIDynamic.xcframework.zip", ours if dynamic is None else dynamic)
            (d / "Package.swift").write_text(f'let release = "{release or self.VERSION}"\n'
                                             f'let checksum = "{checksum or sum_}"\n')
            title, artifact = self.swift()
            (d / "runs.json").write_text(json.dumps([
                {"databaseId": 8, "displayTitle": title.replace(self.VERSION, "9.9.9")},
                {"databaseId": 7, "displayTitle": title}]))
            gh = d / "bin/gh"
            gh.write_text("#!/bin/sh\nset -eu\n"
                          'case "$1 $2" in\n'
                          '"run list") shift 2; of= json= q= ok=\n'
                          '    while [ $# -gt 0 ]; do\n'
                          '      case "$1" in\n'
                          '        --workflow) of=$2 ;; --status) ok=$2 ;; --json) json=$2 ;; -q) q=$2 ;; -R|-L) ;; *) exit 2 ;;\n'
                          '      esac; shift 2\n'
                          '    done\n'
                          '    [ "$of $ok" = "swift-binary.yml success" ]\n'
                          '    # The fields asked for and no other, as gh gives them.\n'
                          '    jq --arg f "$json" \'[.[] | with_entries(select(.key as $k | $f | split(",") | index($k)))]\' "$RUNS" | jq -r "$q" ;;\n'
                          '"run download") [ "$3 $4 $5 $6 $7 $8 $9" = "7 -R o/r -n $ARTIFACT -D dist" ]\n'
                          '    cp "$KEPT"/* dist/ ;;\n'
                          "*) exit 2 ;;\nesac\n")
            gh.chmod(0o755)
            env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
            env.update(TAG=f"v{self.VERSION}", KEPT=str(d / "kept"), RUNS=str(d / "runs.json"), ARTIFACT=artifact,
                       PATH=f"{d / 'bin'}:{env['PATH']}")
            run = self.step("apple", "Find the zip Package.swift names").replace("${{ github.repository }}", "o/r")
            self.assertNotIn("${{", run)
            got = subprocess.run(["bash", "--noprofile", "--norc", "-e", "-c", run], env=env, cwd=d,
                                 capture_output=True, text=True, timeout=60)
            left = sorted(p.name for p in (d / "dist").glob("*")) if (d / "dist").is_dir() else []
            return got.stdout + got.stderr, got.returncode, left

    def test_apple_takes_the_zips_swift_binary_keeps(self):
        said, code, left = self.apple()
        self.assertEqual(code, 0, said)
        self.assertEqual(left, ["FennecFFI.xcframework.zip", "FennecFFI.xcframework.zip.checksum",
                                "FennecFFIDynamic.xcframework.zip"])

    def test_apple_refuses_by_name(self):
        for given, why in (({"dynamic": ["FennecFFI.xcframework"]}, "holds no libfennec_ffi.dylib"),
                           ({"dynamic": ["FennecFFI.xcframework", "lib/libfennec_ffi.dylib"]}, "holds no libfennec_ffi.dylib"),
                           ({"dynamic": ()}, "kept no FennecFFIDynamic.xcframework.zip"),
                           ({"release": "0.2.0"}, "Package.swift names release 0.2.0, not 1.0.0-rc.1"),
                           ({"checksum": "0" * 64}, f"Package.swift names {'0' * 64}")):
            with self.subTest(given=given):
                said, code, _ = self.apple(**given)
                self.assertEqual(code, 1, said)
                self.assertIn(why, said)

    def test_the_bundle_holds_every_file_of_the_npm_package(self):
        # v0.2.0's bundle held no schema.js, which its own README lists.
        packed = {f.rstrip("/") for f in json.loads((ROOT / "web/package.json").read_text(encoding="utf-8"))["files"]}
        with tempfile.TemporaryDirectory() as d:
            d = pathlib.Path(d)
            made = {"fennec.wasm", "collate"}  # `make wasm`'s, stood in for
            for f in (*(f"web/{f}" for f in packed - made), "web/README.md", "LICENSE", "tools/reproducible.py"):
                (d / f).parent.mkdir(parents=True, exist_ok=True)
                shutil.copy(ROOT / f, d / f)
            (d / "bin").mkdir()
            make = d / "bin/make"
            make.write_text("#!/bin/sh\nmkdir -p web/collate && echo x >web/collate/latin.bin && echo x >web/fennec.wasm\n")
            make.chmod(0o755)
            env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
            # The archive's times are a commit's, and this folder is no checkout.
            env.update(TAG=f"v{self.VERSION}", SOURCE_DATE_EPOCH="1", PATH=f"{d / 'bin'}:{env['PATH']}")
            got = subprocess.run(["bash", "--noprofile", "--norc", "-e", "-c", self.step("wasm", "Build")], env=env, cwd=d,
                                 capture_output=True, text=True, timeout=60)
            self.assertEqual(got.returncode, 0, got.stdout + got.stderr)
            # The archive's own names, not the folder's it was made from.
            with tarfile.open(d / f"dist/fennec-web-v{self.VERSION}.tar.gz") as t:
                held = {pathlib.PurePosixPath(m.name) for m in t.getmembers() if m.isfile()}
            self.assertEqual({p.parts[0] for p in held}, {f"fennec-web-v{self.VERSION}"})
            self.assertEqual({p.parts[1] for p in held}, packed | {"README.md", "LICENSE"})
            self.assertIn("collate/latin.bin", {"/".join(p.parts[1:]) for p in held})


AUDIT = "./.github/workflows/audit.yml"
REPRODUCIBLE = "./.github/workflows/reproducible.yml"
STATUS = re.compile(r"\b(always|failure|cancelled)\s*\(")


def waits_for(jobs, name, seen=None):
    """Every job a job waits for, through `needs:`, to the run's start."""
    seen = set() if seen is None else seen
    needs = jobs[name].get("needs", [])
    for n in [str(needs)] if isinstance(needs, str) else [str(x) for x in needs]:
        if n not in seen:
            seen.add(n)
            waits_for(jobs, n, seen)
    return seen


def past_the_audit(doc, sends_nothing=()):
    """The jobs of a workflow that publish -- one holding a write, or one
    naming an environment, where its secrets are -- and could start with the
    audit failed or still running: (job, why). A job in `sends_nothing` is
    passed over. A job waits for the audit where it or a job it waits for
    names `audit` in `needs:`, the one job calling audit.yml, with no `if:`
    on the way that runs a job past a failed one."""
    jobs, found = doc["jobs"], []
    audit = [name for name, job in jobs.items() if str(job.get("uses", "")) == AUDIT]
    if audit != ["audit"]:
        return [("audit", f"the one job calling {AUDIT}: found {audit}")]
    if "needs" in jobs["audit"] or "if" in jobs["audit"]:
        found.append(("audit", "waits for a job or runs on a condition: it starts with the run, always"))
    return found + past_the_gate(doc, "audit", sends_nothing)


def past_the_gate(doc, gate, sends_nothing=()):
    """The jobs of a workflow that publish and could start with the job
    `gate` failed or still running: (job, why), as `past_the_audit` reads
    them."""
    jobs, top, found = doc["jobs"], doc.get("permissions"), []
    for name, job in jobs.items():
        publishes = wc.writes(job["permissions"] if "permissions" in job else top) or "environment" in job
        if not publishes or name in sends_nothing:
            continue
        chain = waits_for(jobs, name)
        if gate not in chain:
            found.append((name, f"does not wait for `{gate}`"))
        for link in sorted(chain | {name}):
            if gate in waits_for(jobs, link) and STATUS.search(str(jobs[link].get("if", ""))):
                found.append((name, f"`{link}` runs past a failed job it waits for (`if: {jobs[link]['if']}`)"))
    return found


# audit.yml's steps that read what a release publishes, by name, each with
# the last line of its `run:`: the step's exit is that line's, the tool
# reading what the ecosystem's own command wrote (npm's is the step's own
# count, held whole by tools/test_osv_check.py).
AUDITED = (
    ("the ignore list", "The ignore list and the audit's own tests", "python3 -I workflow/tools/osv_check.py --ignores"),
    ("npm", "npm audit of each published npm package", 'exit "$failed"'),
    ("Go", "govulncheck of the Go module", 'python3 -I workflow/tools/osv_check.py --govulncheck "$RUNNER_TEMP/govuln.json"'),
    ("NuGet", "FennecDb's NuGet packages, transitive ones included", 'python3 -I workflow/tools/osv_check.py --nuget "$RUNNER_TEMP/nuget.txt"'),
    ("Kotlin and Dart", "Kotlin's and Dart's dependencies by OSV", "python3 -I workflow/tools/osv_check.py"),
)


def audit_lets_through(doc):
    """Where audit.yml's job could end green with an ecosystem unread or
    its step failed: (where, why). GitHub skips a step whose `if:` is
    false, runs a job on past a step under `continue-on-error`, and calls a
    job that failed under it a success; the callers' `needs:` read the job
    alone. So neither the job nor a step carries either key, and each step
    of AUDITED is there once, ending in its line."""
    job = doc["jobs"].get("audit")
    if job is None:
        return [("audit", "no job `audit`")]
    found = [("audit", f"`{k}:` on the job") for k in ("continue-on-error", "if") if k in job]
    steps = wc.steps(job)
    for step in steps:
        name = str(step.get("name") or step.get("uses"))
        found += [(name, f"`{k}:` on the step") for k in ("continue-on-error", "if") if k in step]
    for what, name, last in AUDITED:
        named = [s for s in steps if str(s.get("name")) == name]
        if len(named) != 1:
            found.append((what, f"{len(named)} steps named `{name}`"))
        elif [line.strip() for line in str(named[0].get("run", "")).strip().splitlines()][-1:] != [last]:
            found.append((what, f"`{name}` does not end in `{last}`"))
    return found


class Audit(unittest.TestCase):
    """A release runs the audit of what it publishes before it publishes:
    release.yml at the tag, where nothing is written past a failed audit,
    and packages.yml at the publish, where no registry is sent a package
    past one (docs/design/integrations.md, "Audit of the published
    packages' dependencies"). GitHub skips a job whose `needs:` failed, and
    whatever waits for that one, unless an `if:` says otherwise."""

    # packages.yml's jobs that write or read a secret and send no package:
    # each points at the published release's own files, which hold nothing
    # the audit reads, and the last must not wait at all.
    SENDS_NOTHING = {
        "homebrew": "the formula names the release's binaries by checksum",
        "image-latest": "moves the image's `latest` to a list ghcr.io holds already",
        "github-latest": "takes GitHub's Latest back from a candidate published as one, within its run's minute",
    }

    def workflow(self, name):
        return wc.read((ROOT / ".github" / "workflows" / name).read_text(encoding="utf-8"))

    def changed(self, name, change):
        """A workflow's text read after one change to it, which must apply."""
        text = (ROOT / ".github" / "workflows" / name).read_text(encoding="utf-8")
        old, new = change
        self.assertEqual(text.count(old), 1, (name, old))
        return wc.read(text.replace(old, new))

    def test_release_writes_nothing_before_the_audit(self):
        doc = self.workflow("release.yml")
        self.assertEqual(past_the_audit(doc), [])
        # The four that write, by name: a job renamed or added is read above.
        writers = sorted(n for n, j in doc["jobs"].items() if wc.writes(j.get("permissions", doc.get("permissions"))))
        self.assertEqual(writers, ["image-latest", "image-push", "manifest", "publish"])
        for writer in writers:
            self.assertIn("audit", waits_for(doc["jobs"], writer), writer)
        self.assertEqual({k: str(v) for k, v in doc["jobs"]["audit"]["permissions"].items()}, {"contents": "read"})

    def test_release_writes_nothing_before_it_is_built_the_same_again(self):
        # `reproduced` holds the release's files to another runner's build
        # of them (tools/test_reproducible.py): a difference leaves no
        # draft, no Go tag and no image -- the image's binaries are the
        # Linux tarballs' build.
        doc = self.workflow("release.yml")
        self.assertEqual(past_the_gate(doc, "reproduced"), [])
        self.assertNotIn("if", doc["jobs"]["reproduced"])
        for job, change in (("image-push", ("needs: [image, sizes, audit, reproduced]", "needs: [image, sizes, audit]")),
                            ("publish", ("linux-packages, sizes, audit, reproduced]", "linux-packages, sizes, audit]"))):
            with self.subTest(job=job):
                self.assertEqual(past_the_gate(self.changed("release.yml", change), "reproduced"),
                                 [(job, "does not wait for `reproduced`")])

    def test_packages_sends_no_registry_a_package_before_the_audit(self):
        doc = self.workflow("packages.yml")
        self.assertEqual(past_the_audit(doc, self.SENDS_NOTHING), [])
        self.assertEqual({k: str(v) for k, v in doc["jobs"]["audit"]["with"].items()},
                         {"tag": "${{ github.event.inputs.tag || github.event.release.tag_name }}"})
        self.assertEqual({k: str(v) for k, v in doc["jobs"]["audit"]["permissions"].items()}, {"contents": "read"})
        for name in ("pypi", "npm", "nuget", "maven", "pub"):
            self.assertIn("audit", waits_for(doc["jobs"], name), name)
        # A job let off is one that is there, publishes, and does not wait.
        for name in self.SENDS_NOTHING:
            self.assertIn((name, "does not wait for `audit`"), past_the_audit(doc), name)

    def test_a_job_that_publishes_past_the_audit_is_named(self):
        cases = (
            ("release.yml", ("needs: [image, sizes, audit, reproduced]", "needs: [image, sizes, reproduced]"), (), "image-push"),
            ("release.yml", ("linux-packages, sizes, audit, reproduced]", "linux-packages, sizes, reproduced]"), (), "publish"),
            ("packages.yml", ("    needs: [build, audit]\n    runs-on: ubuntu-latest\n    environment:\n      name: npm",
                              "    needs: build\n    runs-on: ubuntu-latest\n    environment:\n      name: npm"), self.SENDS_NOTHING, "npm"),
            ("packages.yml", ("    name: pub.dev\n    needs: audit\n", "    name: pub.dev\n"), self.SENDS_NOTHING, "pub"),
            ("packages.yml", ("    name: Maven Central\n    needs: audit\n", "    name: Maven Central\n"), self.SENDS_NOTHING, "maven"),
            ("packages.yml", ("    needs: [nuget-pack, audit]", "    needs: nuget-pack"), self.SENDS_NOTHING, "nuget"),
            ("packages.yml", ("    name: PyPI\n    needs: [build, audit]", "    name: PyPI\n    needs: build"), self.SENDS_NOTHING, "pypi"),
        )
        for name, change, let_off, job in cases:
            with self.subTest(workflow=name, job=job):
                got = past_the_audit(self.changed(name, change), let_off)
                self.assertIn((job, "does not wait for `audit`"), got)
        # A job waiting for it and running whatever became of it.
        got = past_the_audit(self.changed("release.yml", ("    name: image (push)\n", "    name: image (push)\n    if: ${{ !cancelled() }}\n")))
        self.assertEqual([job for job, _ in got], ["image-push", "manifest", "image-latest"])
        for _, why in got:
            self.assertEqual(why, "`image-push` runs past a failed job it waits for (`if: ${{ !cancelled() }}`)")
        # A new job that writes, waiting for nothing; and the audit itself
        # gone, renamed, or waiting.
        got = past_the_audit(self.changed("packages.yml", ("\n  build:\n", "\n  crates-io:\n    runs-on: ubuntu-latest\n    permissions:\n"
                                                           "      id-token: write\n    steps:\n      - run: echo\n\n  build:\n")), self.SENDS_NOTHING)
        self.assertEqual(got, [("crates-io", "does not wait for `audit`")])
        for name in ("release.yml", "packages.yml"):
            got = past_the_audit(self.changed(name, (f"    uses: {AUDIT}\n", "    uses: ./.github/workflows/other.yml\n")), self.SENDS_NOTHING)
            self.assertEqual(got, [("audit", f"the one job calling {AUDIT}: found []")], name)
        got = past_the_audit(self.changed("release.yml", (f"    uses: {AUDIT}\n", f"    needs: sizes\n    uses: {AUDIT}\n")))
        self.assertEqual(got, [("audit", "waits for a job or runs on a condition: it starts with the run, always")])

    def test_the_audit_fails_when_a_step_does(self):
        self.assertEqual(audit_lets_through(self.workflow("audit.yml")), [])

    def test_a_step_let_off_or_gone_is_named(self):
        go = "      - name: govulncheck of the Go module\n"
        nuget = "      - name: FennecDb's NuGet packages, transitive ones included\n"
        cases = (
            (("    timeout-minutes: 15\n", "    timeout-minutes: 15\n    continue-on-error: true\n"),
             [("audit", "`continue-on-error:` on the job")]),
            (("    timeout-minutes: 15\n", "    timeout-minutes: 15\n    if: github.event_name != 'workflow_call'\n"),
             [("audit", "`if:` on the job")]),
            ((go, go + "        continue-on-error: true\n"), [("govulncheck of the Go module", "`continue-on-error:` on the step")]),
            ((nuget, nuget + "        if: inputs.tag == ''\n"), [("FennecDb's NuGet packages, transitive ones included", "`if:` on the step")]),
            ((nuget, "      - name: FennecDb's NuGet packages\n"),
             [("NuGet", "0 steps named `FennecDb's NuGet packages, transitive ones included`")]),
            (('--govulncheck "$RUNNER_TEMP/govuln.json"\n', '--govulncheck "$RUNNER_TEMP/govuln.json" || true\n'),
             [("Go", '`govulncheck of the Go module` does not end in `python3 -I workflow/tools/osv_check.py --govulncheck "$RUNNER_TEMP/govuln.json"`')]),
            (('          exit "$failed"\n', '          exit 0\n'),
             [("npm", '`npm audit of each published npm package` does not end in `exit "$failed"`')]),
            (("          python3 -I workflow/tools/osv_check.py\n", "          python3 -I workflow/tools/osv_check.py --self-test\n"),
             [("Kotlin and Dart", "`Kotlin's and Dart's dependencies by OSV` does not end in `python3 -I workflow/tools/osv_check.py`")]),
        )
        for change, want in cases:
            with self.subTest(change=change[1]):
                self.assertEqual(audit_lets_through(self.changed("audit.yml", change)), want)


# The one form a release's tag takes: vX.Y.Z, or vX.Y.Z-rc.N for a
# candidate, N from 1. release.yml's jobs, swift-binary.yml's (the
# version, without its `v`) and perf-release.yml's (its `base`) hold it in
# their first step, before any checkout, where no file of the tree can be
# read, and desktop.yml's before the tag reaches a make variable or an
# asset's name: so each copy of it is held here to this one, and run.
TAG_FORM = r"^v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(-rc\.[1-9][0-9]*)?$"
TAKEN = ("v0.2.0", "v1.0.0", "v1.4.2", "v1.0.0-rc.1", "v1.0.0-rc.10", "v12.34.56-rc.7")
REFUSED = ("v01.0.0", "v1.00.0", "v1.0.00", "v1.0.0-1", "v1.0.0-rc.0", "v1.0.0-rc.01", "v1.0.0-beta.1", "v1.0.0-rc", "v1.0.0-rc.1.2", "v1.0.0-RC.1",
           "v1.0", "1.0.0", "v1.0.0;id", "v1.0.0\nv1.0.0", "v1.0.0-rc.1$(id)", "")
# What a value that is more than one line, or holds a control character, or
# nothing, must meet: grep matches by line and `$` in a shell's pattern is
# the string's end, so each copy is run with these as well.
HOLES = ("{ok}\nversion=$(id)", "version=$(id)\n{ok}", "{ok}\n", "{ok}\r", "\n{ok}", "{ok}\x01", "")
WORDS = "vX.Y.Z, or vX.Y.Z-rc.N for a candidate, N from 1"
# A ref's name as perf-release.yml takes its `head`, to hand git one commit:
# a branch's, a tag's or a commit's, with no character a revision's syntax
# reads, no leading `-` an option would be, and no `..`, a range of two.
REFS = ("main", "v1-p10-release-perf", "release/1.0", "refs/heads/main", "61d67750907b69c5dff935bf51f81677a11fdd2e", "a" * 200)
NO_REFS = ("-main", "--upload-pack=x", ".main", "/main", "main^", "main~1", "main:tools", "main@{1}", "@", "v0.1.4..main",
           "v0.1.4...main", "main topic", "main;id", "main$(id)", "main|id", "a" * 201)
REF_WORDS = "a branch, a tag or a commit, of letters, digits, '.', '_', '/' and '-', never '..'"


class TagForm(unittest.TestCase):
    def workflow(self, name):
        return wc.read((ROOT / ".github" / "workflows" / name).read_text(encoding="utf-8"))

    def bash(self, script, **env):
        e = {k: v for k, v in os.environ.items() if not k.startswith("GITHUB_")}
        e.update(env)
        return subprocess.run(["bash", "--noprofile", "--norc", "-eo", "pipefail", "-c", script], env=e,
                              capture_output=True, text=True, timeout=60)

    def test_the_form(self):
        for tag in TAKEN:
            self.assertTrue(re.fullmatch(TAG_FORM[1:-1], tag), tag)
        for tag in REFUSED:
            self.assertFalse(re.fullmatch(TAG_FORM[1:-1], tag), tag)

    def test_every_release_job_holds_it_first(self):
        jobs = self.workflow("release.yml")["jobs"]
        self.assertGreater(len(jobs), 10)
        for name, job in jobs.items():
            with self.subTest(job=name):
                if "uses" in job:
                    # A job calling a workflow has no step of its own: the
                    # tag goes to audit.yml or reproducible.yml, the two
                    # workflows called, through `with:`, and each of their
                    # jobs holds it first (below).
                    self.assertIn((name, str(job["uses"])), (("audit", AUDIT), ("again", REPRODUCIBLE)))
                    self.assertEqual({k: str(v) for k, v in job["with"].items()},
                                     {"tag": "${{ github.event.inputs.tag || github.ref_name }}"})
                    self.assertNotIn("steps", job)
                    continue
                first = wc.steps(job)[0]
                self.assertEqual(str(first.get("name")), "The tag is a release's")
                run = str(first["run"])
                self.assertIn(f"re='{TAG_FORM}'", run)
                self.assertIn(WORDS, run)
                for tag in TAKEN:
                    got = self.bash(run, TAG=tag)
                    self.assertEqual(got.returncode, 0, (tag, got.stdout, got.stderr))
                for tag in REFUSED:
                    got = self.bash(run, TAG=tag)
                    self.assertEqual(got.returncode, 1, tag)
                    self.assertIn(f"::error::the tag asked for is no release's: {WORDS}", got.stdout)

    def test_the_audit_holds_the_tag_it_is_handed_first(self):
        # audit.yml is called by release.yml and packages.yml with the tag
        # whose packages they publish, and dispatched with one or none. The
        # tag reaches its job as one variable, held in the first step, and
        # the checkout after it, by a tag's ref alone; no tag (a pull
        # request, the weekly run) is the run's own commit, and passes.
        text = (ROOT / ".github" / "workflows" / "audit.yml").read_text(encoding="utf-8")
        named = [line.strip() for line in text.splitlines() if "inputs." in line and not line.lstrip().startswith("#")]
        ref = "${{ inputs.tag != '' && format('refs/tags/{0}', inputs.tag) || '' }}"
        self.assertEqual(named, ["TAG: ${{ inputs.tag }}", f"ref: {ref}"])
        doc = self.workflow("audit.yml")
        for event in ("workflow_call", "workflow_dispatch"):
            self.assertEqual(list(doc["on"][event]["inputs"]), ["tag"], event)
        self.assertEqual(list(doc["jobs"]), ["audit"])
        first, tree, own = wc.steps(doc["jobs"]["audit"])[:3]
        self.assertEqual(str(first.get("name")), "The tag is a release's")
        self.assertEqual({k: str(v) for k, v in first["env"].items()}, {"TAG": "${{ inputs.tag }}"})
        run = str(first["run"])
        self.assertIn(f"re='{TAG_FORM}'", run)
        self.assertIn(WORDS, run)
        for tag in TAKEN + ("",):
            got = self.bash(run, TAG=tag)
            self.assertEqual((got.returncode, got.stdout), (0, ""), (tag, got.stderr))
        for tag in [t for t in REFUSED if t] + [h for ok in TAKEN[:2] for h in HOLES if h for h in [h.replace("{ok}", ok)]]:
            with self.subTest(tag=tag):
                got = self.bash(run, TAG=tag)
                self.assertEqual((got.returncode, got.stdout),
                                 (1, f"::error::the tag asked for is no release's: {WORDS}\n"), tag)
        # The tree audited is the tag's; the tool and its list, under
        # workflow/, are the run's own commit's, whatever the tag.
        self.assertTrue(str(tree["uses"]).startswith("actions/checkout@"))
        self.assertEqual({k: str(v) for k, v in tree["with"].items()}, {"ref": ref, "persist-credentials": "false"})
        self.assertTrue(str(own["uses"]).startswith("actions/checkout@"))
        self.assertEqual({k: str(v) for k, v in own["with"].items()}, {"path": "workflow", "persist-credentials": "false"})

    def test_the_build_again_holds_the_tag_it_is_handed_first(self):
        # reproducible.yml is called by release.yml with its tag, and runs
        # with none on a pull request, weekly and by hand. The tag reaches
        # each job's first step as one variable, held there, and the
        # checkout after it by a tag's ref alone; called with one, only the
        # build `elsewhere` runs, the release's own being the first.
        text = (ROOT / ".github" / "workflows" / "reproducible.yml").read_text(encoding="utf-8")
        named = [line.strip() for line in text.splitlines() if "inputs." in line and not line.lstrip().startswith("#")]
        ref = "${{ inputs.tag != '' && format('refs/tags/{0}', inputs.tag) || '' }}"
        where = "${{ fromJSON(inputs.tag != '' && '[\"elsewhere\"]' || '[\"here\", \"elsewhere\"]') }}"
        self.assertEqual(named, [f"where: {where}", "TAG: ${{ inputs.tag }}", f"ref: {ref}",
                                 "TAG: ${{ inputs.tag }}", "if: inputs.tag == ''"])
        doc = self.workflow("reproducible.yml")
        self.assertEqual(list(doc["on"]["workflow_call"]["inputs"]), ["tag"])
        self.assertNotIn("inputs", doc["on"]["workflow_dispatch"] or {})
        self.assertEqual(list(doc["jobs"]), ["build", "compare"])
        first, checkout = wc.steps(doc["jobs"]["build"])[:2]
        self.assertEqual(str(first.get("name")), "The tag is a release's")
        self.assertEqual({k: str(v) for k, v in first["env"].items()}, {"TAG": "${{ inputs.tag }}"})
        run = str(first["run"])
        self.assertIn(f"re='{TAG_FORM}'", run)
        for tag in TAKEN + ("",):
            got = self.bash(run, TAG=tag)
            self.assertEqual((got.returncode, got.stdout), (0, ""), (tag, got.stderr))
        for tag in [t for t in REFUSED if t]:
            with self.subTest(tag=tag):
                got = self.bash(run, TAG=tag)
                self.assertEqual((got.returncode, got.stdout),
                                 (1, f"::error::the tag asked for is no release's: {WORDS}\n"), tag)
        self.assertTrue(str(checkout["uses"]).startswith("actions/checkout@"))
        self.assertEqual(str(checkout["with"]["ref"]), ref)
        self.assertEqual(str(checkout["with"]["persist-credentials"]), "false")

    def test_swift_binarys_jobs_hold_it_and_the_branch_first(self):
        # The version without its `v`, on the one branch release-verify.sh
        # takes the XCFramework's attestation from.
        jobs = self.workflow("swift-binary.yml")["jobs"]
        for name, branch_env in (("build", ("GITHUB_REF_TYPE", "GITHUB_REF_NAME")),
                                 ("pull-request", ("REF_TYPE", "BASE"))):
            run = str(wc.steps(jobs[name])[0]["run"])
            self.assertIn(f"re='^{TAG_FORM[2:]}'", run)
            self.assertIn(WORDS.replace("v", ""), run)

            def on(version, kind, branch):
                return self.bash(run, VERSION=version, **{branch_env[0]: kind, branch_env[1]: branch})

            for tag in TAKEN:
                with self.subTest(job=name, tag=tag):
                    want = swift_ref(tag[1:]).removeprefix("refs/heads/")
                    self.assertEqual(on(tag[1:], "branch", want).returncode, 0, tag)
                    for other in {"main", "release/1.0", "release/1.4", "topic"} - {want}:
                        got = on(tag[1:], "branch", other)
                        self.assertEqual(got.returncode, 1, (tag, other))
                        self.assertIn(f"XCFramework is built on {want}, the one branch", got.stdout)
                    self.assertEqual(on(tag[1:], "tag", want).returncode, 1, tag)
            # A tag's form without its `v`, and a version with one.
            for version in [r[1:] for r in REFUSED if r.startswith("v")] + ["v1.0.0"]:
                with self.subTest(job=name, version=version):
                    got = on(version, "branch", "main")
                    self.assertEqual(got.returncode, 1, version)
                    self.assertIn("no release's: X.Y.Z, or X.Y.Z-rc.N for a candidate, N from 1", got.stdout)

    def test_perf_release_holds_its_base_and_its_head_first(self):
        # A dispatch's two inputs, typed by whoever dispatches: `base` the
        # tag's one form, `head` a ref's name. Each reaches the job as one
        # variable and nothing else of the workflow names an input; the
        # first step, before the checkout, holds both, and the label's run
        # on a pull request names neither.
        text = (ROOT / ".github" / "workflows" / "perf-release.yml").read_text(encoding="utf-8")
        named = [line.strip() for line in text.splitlines() if "inputs." in line and not line.lstrip().startswith("#")]
        self.assertEqual(named, ["BASE: ${{ inputs.base }}", "HEAD_REF: ${{ inputs.head }}"])
        jobs = self.workflow("perf-release.yml")["jobs"]
        self.assertEqual(list(jobs), ["against"])
        job = jobs["against"]
        self.assertEqual({k: str(v) for k, v in job["env"].items()},
                         {"BASE": "${{ inputs.base }}", "HEAD_REF": "${{ inputs.head }}"})
        first = wc.steps(job)[0]
        self.assertEqual(str(first.get("name")), "The base is a release's tag and the head a ref's name")
        run = str(first["run"])
        self.assertIn(f"re='{TAG_FORM}'", run)

        def on(event, base, head):
            return self.bash(run, GITHUB_EVENT_NAME=event, BASE=base, HEAD_REF=head)

        for tag in TAKEN:
            for event in ("workflow_dispatch", "pull_request"):
                got = on(event, tag, "")
                self.assertEqual((got.returncode, got.stdout), (0, ""), (tag, got.stderr))
        for tag in list(REFUSED) + self.holes("v0.2.0"):
            with self.subTest(base=tag):
                got = on("workflow_dispatch", tag, "")
                self.assertEqual((got.returncode, got.stdout),
                                 (1, f"::error::the base asked for is no release's tag: {WORDS}\n"), tag)
                # The label's run names no base, and takes none but a tag's.
                self.assertEqual(on("pull_request", tag, "").returncode, 0 if tag == "" else 1, tag)
        for ref in REFS + TAKEN + ("",):
            with self.subTest(head=ref):
                got = on("workflow_dispatch", "v0.2.0", ref)
                self.assertEqual((got.returncode, got.stdout), (0, ""), (ref, got.stderr))
        for ref in list(NO_REFS) + self.holes("main")[:-1]:
            for event, base in (("workflow_dispatch", "v0.2.0"), ("pull_request", "")):
                with self.subTest(head=ref, event=event):
                    got = on(event, base, ref)
                    self.assertEqual((got.returncode, got.stdout),
                                     (1, f"::error::the head asked for is no ref's name: {REF_WORDS}\n"), ref)

    def test_perf_release_takes_each_for_one_commit(self):
        # The count's step up to its builds, in a repository of four
        # commits: the base a tag alone -- the newest release's below the
        # tree where none is asked for, never a candidate's -- and the
        # head a tag before origin's branch of its name before a commit,
        # `run` handed that one commit, or none for the tree's own.
        count = self.cut(self.step("perf-release.yml", "against", "perf_gate.py run"), "rustc=$(rustc -V)")
        self.assertIn("re='" + TAG_FORM.replace(r"(-rc\.[1-9][0-9]*)?", "") + "'", count)
        count = count.replace("echo PASSED", 'printf "PASSED %s|%s|%s|%s|%s\\n" "$BASE" "$base" "$head" "$said" "$*"')
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)

        def repo(name, tags):
            """A repository of one commit for each of `tags`, tagged by it
            where it is a name: its path, the commits, and git run in it."""
            where = pathlib.Path(scratch.name) / name
            where.mkdir()

            def git(*args):
                return subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@example.invalid",
                                       "-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false", *args], cwd=where,
                                      check=True, capture_output=True, text=True, timeout=60).stdout.strip()

            git("init", "-q", "-b", "main")
            at = []
            for tag in tags:
                git("commit", "-q", "--allow-empty", "-m", f"commit {len(at)}")
                at.append(git("rev-parse", "HEAD"))
                if tag:
                    git("tag", tag)
            return where, at, git

        def on(where, base="", head="", ref="main"):
            return self.bash(f'cd "$REPO"\n{count}', REPO=str(where), RUNNER_TEMP=scratch.name, BASE=base, HEAD_REF=head,
                             GITHUB_REF_NAME=ref)

        tagged, (a, b, c, d), git = repo("tagged", ("v0.1.0", "v0.2.0", "v0.3.0-rc.1", None))
        git("update-ref", "refs/remotes/origin/topic", a)
        git("update-ref", "refs/remotes/origin/v0.2.0", d)
        for given, want in (
            ({"ref": "718/merge"}, f"v0.2.0|{b}|{d}|718/merge|"),
            ({"base": "v0.1.0"}, f"v0.1.0|{a}|{d}|main|"),
            ({"base": "v0.3.0-rc.1"}, f"v0.3.0-rc.1|{c}|{d}|main|"),
            ({"base": "v0.1.0", "head": "topic"}, f"v0.1.0|{a}|{a}|topic|--head {a}"),
            ({"base": "v0.1.0", "head": "v0.2.0"}, f"v0.1.0|{a}|{b}|v0.2.0|--head {b}"),
            ({"base": "v0.1.0", "head": c}, f"v0.1.0|{a}|{c}|{c}|--head {c}"),
            ({"base": "v0.1.0", "head": c[:12]}, f"v0.1.0|{a}|{c}|{c[:12]}|--head {c}"),
            # A branch's name is a person's too: what the summary says of it.
            ({"base": "v0.1.0", "ref": "a`b$(id) c"}, f"v0.1.0|{a}|{d}|a?b??id??c|"),
        ):
            with self.subTest(given=given):
                got = on(tagged, **given)
                self.assertEqual((got.returncode, got.stdout), (0, f"PASSED {want}\n"), got.stderr)
        git("tag", "v1")
        untagged, _, _ = repo("untagged", (None,))
        for where, given, why in (
            (tagged, {"base": "v9.9.9"}, "this repository has no tag v9.9.9"),
            (tagged, {"base": "main"}, "this repository has no tag main"),
            (tagged, {"base": "v0.1.0", "head": "nothing"}, "this repository has no tag, branch or commit nothing"),
            (tagged, {}, "the newest tag below this tree is no release's"),
            (untagged, {}, "no release's tag is below this tree"),
        ):
            with self.subTest(given=given, why=why):
                got = on(where, **given)
                self.assertEqual((got.returncode, got.stdout), (1, f"::error::{why}\n"), got.stderr)

    def holes(self, ok):
        return [h.replace("{ok}", ok) for h in HOLES]

    def step(self, workflow, job, needle):
        steps = [str(s["run"]) for s in wc.steps(self.workflow(workflow)["jobs"][job]) if needle in str(s.get("run", ""))]
        self.assertEqual(len(steps), 1, (workflow, job, needle))
        return steps[0]

    def cut(self, run, marker):
        """The step up to the line holding marker, where its check ends."""
        lines = run.splitlines()
        at = next(i for i, line in enumerate(lines) if marker in line)
        return "\n".join(lines[:at] + ["echo PASSED"])

    def test_desktops_releases_are_judged_whole(self):
        # The dispatch's input is a make variable's value, a release's name
        # and a concurrency group's: one spelling a release, a candidate's
        # too, whose app is attached as a release's is (RELEASING.md, step
        # 5). `empty_ok`: the two steps where an empty input means this
        # checkout's server and shell.
        # The two attach jobs hand it to attach.sh, which holds its own copy
        # (below).
        self.assertEqual((ROOT / ".github" / "workflows" / "desktop.yml").read_text(encoding="utf-8").count(f"re='{TAG_FORM}'"), 3)
        copies = (
            ("app", "The server to bundle", "RELEASE", self.cut(
                self.step("desktop.yml", "app", 'echo "version=${RELEASE#v}"'), 'if [ -n "$RELEASE" ]; then echo'), True),
            ("other-systems", "The release asked for", "STUDIO_SERVER_RELEASE",
             self.step("desktop.yml", "other-systems", "$STUDIO_SERVER_RELEASE =~") + "\necho PASSED", False),
            ("sign", "The release asked for", "RELEASE",
             self.step("desktop.yml", "sign", 'echo "version=${RELEASE#v}"') + "\necho PASSED", True),
        )
        for job, name, var, run, empty_ok in copies:
            self.assertIn(f"re='{TAG_FORM}'", run, name)
            for ok in TAKEN:
                with self.subTest(copy=name, value=ok):
                    out = tempfile.NamedTemporaryFile("r")
                    got = self.bash(run, **{var: ok, "GITHUB_OUTPUT": out.name})
                    self.assertEqual(got.returncode, 0, (got.stdout, got.stderr))
                    self.assertIn("PASSED", got.stdout)
                    if job in ("app", "sign"):
                        self.assertEqual(out.read(), f"version={ok[1:]}\n", "what `make` is handed, and get-server.sh asks for")
            for value in list(REFUSED) + [v for ok in TAKEN[:4] for v in self.holes(ok)]:
                with self.subTest(copy=name, value=value):
                    out = tempfile.NamedTemporaryFile("r")
                    got = self.bash(run, **{var: value, "GITHUB_OUTPUT": out.name})
                    if value == "" and empty_ok:
                        self.assertEqual(got.returncode, 0, (got.stdout, got.stderr))
                        continue
                    self.assertEqual(got.returncode, 1, (value, got.stdout, got.stderr))
                    self.assertEqual(got.stdout, f"::error::the tag asked for is no release's: {WORDS}\n")
                    self.assertEqual(out.read(), "", "nothing reached $GITHUB_OUTPUT")

    def test_attach_sh_judges_its_release_whole(self):
        script = HERE.parent / "integrations" / "studio-desktop" / "scripts" / "attach.sh"
        self.assertIn(f"grep -Eqx '{TAG_FORM[1:-1]}'", script.read_text(encoding="utf-8"))
        for ok in TAKEN:
            got = subprocess.run([DASH, str(script), ok], capture_output=True, text=True, timeout=60)
            self.assertIn(f"nothing to attach to {ok}:", got.stderr, (ok, got.stderr))
        for value in list(REFUSED) + [v for ok in TAKEN[:4] for v in self.holes(ok)]:
            with self.subTest(value=value):
                got = subprocess.run([DASH, str(script), value], capture_output=True, text=True, timeout=60)
                self.assertEqual(got.returncode, 1)
                self.assertIn(f" is no release's tag: {WORDS}\n", got.stderr)

    def test_packages_homebrew_judges_its_version_whole(self):
        run = self.cut(self.step("packages.yml", "homebrew", "is not a release version"), "The release says what it is")
        for ok in ("0.2.0", "v0.2.0", "v10.20.30"):
            got = self.bash(run, RELEASE_TAG=ok, HOMEBREW_TAP_TOKEN="t")
            self.assertEqual((got.returncode, "PASSED" in got.stdout), (0, True), (ok, got.stdout, got.stderr))
        for value in [v for ok in ("0.2.0", "v0.2.0") for v in self.holes(ok)] + ["v1.0.0-rc.1", "v", "1.0"]:
            with self.subTest(value=value):
                out = tempfile.NamedTemporaryFile("r")
                got = self.bash(run, RELEASE_TAG=value, HOMEBREW_TAP_TOKEN="t", GITHUB_OUTPUT=out.name)
                self.assertNotIn("PASSED", got.stdout)
                self.assertEqual(out.read(), "set=false\n")

    def test_image_latests_version_is_judged_whole(self):
        text = (HERE / "image-latest.sh").read_text(encoding="utf-8")
        block = re.search(r"^nl='\n'\nif ! \{ case \$version in\n(?:.*\n)*?^fi\n", text, re.M)
        self.assertTrue(block)
        for value, ok in [("1.4.2", True), ("0.2.0", True), ("1.0.0-rc.1", False), ("v1.0.0", False), ("", False)] + \
                [(v, False) for v in self.holes("1.4.2")]:
            with self.subTest(value=value):
                script = f'set -eu\nsays() {{ echo "SAYS $*"; }}\nversion=$1\nset -- x "$1"\n{block.group(0)}echo PASSED\n'
                got = subprocess.run([DASH, "-c", script, "sh", value], capture_output=True, text=True, timeout=60)
                self.assertEqual("PASSED" in got.stdout, ok, (value, got.stdout, got.stderr))

    def test_every_digest_and_latest_is_judged_whole(self):
        loop = re.search(r"re='\^sha256[^\n]*\n\s*for d in \"\$list\" \"\$amd\" \"\$arm\"; do\n(?:.*\n)*?\s*done\n",
                         self.step("release.yml", "manifest", "a digest of"))
        self.assertTrue(loop)
        ok = digest(7)
        for position in range(3):
            for value, good in [(ok, True)] + [(h, False) for h in self.holes(ok)] + [("sha256:abc", False)]:
                with self.subTest(position=position, value=value):
                    vals = [ok, ok, ok]
                    vals[position] = value
                    got = self.bash(f'list=$LIST amd=$AMD arm=$ARM IMAGE=i version=v\n{loop.group(0)}echo PASSED',
                                    LIST=vals[0], AMD=vals[1], ARM=vals[2])
                    self.assertEqual(got.returncode == 0, good, (value, got.stdout))

    def test_release_verifys_whole_matches(self):
        text = SCRIPT.read_text(encoding="utf-8")
        helper = re.search(r"^whole\(\) \{\n(?:.*\n)*?^\}\n", text, re.M)
        self.assertTrue(helper)
        uses = re.findall(r"whole '([^']+)' \"\$(\w+)\"", text)
        self.assertEqual(sorted(v for _, v in uses), ["digest", "latest", "tag"])
        valid = {"tag": ("v0.2.0", "v1.0.0-rc.3"), "latest": ("v1.4.2",), "digest": (digest(3),)}
        nl = "nl='\n'\n"
        for pattern, var in uses:
            for ok in valid[var]:
                for value, good in [(ok, True)] + [(h, False) for h in self.holes(ok)]:
                    with self.subTest(var=var, value=value):
                        got = subprocess.run([DASH, "-c", f"{nl}{helper.group(0)}whole '{pattern}' \"$1\"", "sh", value],
                                             capture_output=True, text=True, timeout=60)
                        self.assertEqual(got.returncode == 0, good, (value, got.stderr))

    def test_the_scripts_take_it(self):
        bin_ = tempfile.TemporaryDirectory()
        self.addCleanup(bin_.cleanup)
        gh = pathlib.Path(bin_.name) / "gh"
        gh.write_text("#!/bin/sh\necho 'gh: not stood in for' >&2\nexit 1\n")
        gh.chmod(0o755)
        env = {**os.environ, "PATH": f"{bin_.name}{os.pathsep}{os.environ['PATH']}", "GITHUB_REPOSITORY": "o/r",
               "API_LAG_TRIES": "1", "API_LAG_WAIT": "0"}
        for tag in TAKEN + REFUSED:
            with self.subTest(tag=tag):
                verify = subprocess.run([DASH, str(SCRIPT), "--assets", tag], env=env, capture_output=True,
                                        text=True, timeout=60)
                latest = subprocess.run([DASH, str(HERE / "release-latest.sh"), "npm-tag", tag], env=env,
                                        capture_output=True, text=True, timeout=60)
                if tag in TAKEN:
                    self.assertEqual(verify.returncode, 0, verify.stderr)
                    self.assertNotIn("is no release's tag", latest.stderr)
                elif tag:
                    self.assertIn(f"{tag} is no release's tag: {WORDS}", verify.stderr)
                    self.assertIn(f"{tag} is no release's tag: {WORDS}", latest.stderr)
                    self.assertEqual(latest.returncode, 1)


if __name__ == "__main__":
    unittest.main()
