#!/usr/bin/env bash
# tools/release-bins.sh's own refusal of a tampered tarball: a release made
# here -- a tarball per target holding two scripts that say their version,
# and its SHA256SUMS -- handed to it through OLD_ASSETS_DIR, once with a
# byte of the tarball's copy flipped and once as it is.
#
#   bash tools/test_release_bins.sh
#
# Flipped, install.sh refuses it by its sum and the script stops, nothing
# written to OUT_DIR. As it is, the sum holds ("Checksum ok") and the
# script goes on to the router, which this clone has no tag to build from:
# it stops there, OUT_DIR still empty -- so the first refusal was the
# flipped byte's, not something else's.
#
# Then `--tag`, the one rule for "the last release" that compat.yml and
# night-base.yml both name theirs by, over a list of releases as `gh release
# list --json tagName,isDraft,isPrerelease` gives one (RELEASES_JSON), in a
# repository of its own whose Cargo.toml says 0.3.0: a draft, a pre-release,
# a release above the tree, a release tagged at HEAD and GitHub's Latest
# flag on an older one each passed over, X.Y.Z compared as numbers; a named
# tag printed as given and a name that is no tag's refused; a `gh` that
# fails, or a list with no release up to the tree, the script's failure,
# never an empty answer. Run by ci.yml's fmt job and by compat.yml before
# the matrix; needs python3, git, tar, gzip and a sha256 tool.

set -euo pipefail

ROOT=$(cd "$(dirname "$0")/.." && pwd)
WORK=$(mktemp -d "${TMPDIR:-/tmp}/fennec-test-release-bins.XXXXXX")
trap 'rm -rf "$WORK"' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

fail() {
    echo "test_release_bins: FAILED: $*" >&2
    exit 1
}

TAG=v9.9.9-test
sum() {
    if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | cut -d' ' -f1; else shasum -a 256 "$1" | cut -d' ' -f1; fi
}
mkdir -p "$WORK/good" "$WORK/tampered" "$WORK/pack"
for target in aarch64-apple-darwin x86_64-apple-darwin x86_64-unknown-linux-musl aarch64-unknown-linux-musl; do
    d=$WORK/pack/fennec-$TAG-$target
    mkdir -p "$d"
    for b in fennec-server fennec; do
        printf '#!/bin/sh\necho "%s %s"\n' "$b" "${TAG#v}" >"$d/$b"
        chmod 755 "$d/$b"
    done
    tar -czf "$WORK/good/fennec-$TAG-$target.tar.gz" -C "$WORK/pack" "fennec-$TAG-$target"
    echo "$(sum "$WORK/good/fennec-$TAG-$target.tar.gz")  fennec-$TAG-$target.tar.gz" >>"$WORK/good/SHA256SUMS"
done
cp "$WORK/good/"* "$WORK/tampered/"
for f in "$WORK/tampered/"*.tar.gz; do
    # One byte in the middle of the copy, xor 1: the sum the release
    # published no longer holds.
    python3 -I -c '
import sys
p = sys.argv[1]
b = bytearray(open(p, "rb").read())
b[len(b) // 2] ^= 1
open(p, "wb").write(bytes(b))
' "$f"
done

run() {
    local assets=$1 out=$2
    OLD_ASSETS_DIR=$assets bash "$ROOT/tools/release-bins.sh" "$TAG" "$out" >"$out.log" 2>&1
}

# Flipped: refused by its sum, nothing installed.
mkdir "$WORK/out-tampered"
if run "$WORK/tampered" "$WORK/out-tampered"; then
    fail "a tampered tarball was taken: $(tr '\n' ' ' <"$WORK/out-tampered.log")"
fi
grep -q 'the checksum of fennec-'"$TAG"'-.*SHA256SUMS says .*nothing was installed' "$WORK/out-tampered.log" ||
    fail "a tampered tarball was refused, but not by its sum: $(tr '\n' ' ' <"$WORK/out-tampered.log")"
grep -q 'nothing installed in' "$WORK/out-tampered.log" ||
    fail "release-bins did not say it installed nothing: $(tr '\n' ' ' <"$WORK/out-tampered.log")"
[ -z "$(ls -A "$WORK/out-tampered")" ] ||
    fail "a tampered tarball left files in OUT_DIR: $(ls -A "$WORK/out-tampered" | tr '\n' ' ')"

# As it is: the sum holds, and it stops at the router, nothing installed.
mkdir "$WORK/out-good"
if run "$WORK/good" "$WORK/out-good"; then
    fail "a release with no tag to build its router from was installed: $(tr '\n' ' ' <"$WORK/out-good.log")"
fi
grep -q 'Checksum ok' "$WORK/out-good.log" ||
    fail "the untampered tarball's sum did not hold: $(tr '\n' ' ' <"$WORK/out-good.log")"
grep -q "this clone has no tag $TAG" "$WORK/out-good.log" ||
    fail "the untampered release stopped elsewhere than at its router: $(tr '\n' ' ' <"$WORK/out-good.log")"
[ -z "$(ls -A "$WORK/out-good")" ] ||
    fail "a release stopped at its router left files in OUT_DIR: $(ls -A "$WORK/out-good" | tr '\n' ' ')"

# `--tag`: the script copied into a repository of its own, so the tags at
# its HEAD are the case's; a `gh` on the PATH that answers from the list
# and notes each call, or fails where TOY_GH_FAIL is set.
R=$WORK/tree
mkdir -p "$R/tools" "$WORK/bin"
cp "$ROOT/tools/release-bins.sh" "$R/tools/release-bins.sh"
printf '[workspace.package]\nversion = "0.3.0"\n' >"$R/Cargo.toml"
g() {
    git -C "$R" -c user.name=t -c user.email=t@example.invalid -c commit.gpgsign=false -c tag.gpgsign=false "$@"
}
g init -q
g add -A
g commit -q -m tree
cat >"$WORK/bin/gh" <<'GH'
#!/bin/sh
echo "$*" >>"$GH_LOG"
[ -z "${TOY_GH_FAIL:-}" ] || { echo "gh: could not reach GitHub" >&2; exit 1; }
cat "$GH_ANSWER"
GH
chmod 755 "$WORK/bin/gh"
# Newest first by date, as gh lists them, GitHub's Latest on v0.2.9:
# isLatest is no field the script asks for, here to be passed over.
cat >"$WORK/releases.json" <<'JSON'
[
  {"tagName": "v0.4.0", "isDraft": false, "isPrerelease": false, "isLatest": false},
  {"tagName": "v0.3.0", "isDraft": false, "isPrerelease": false, "isLatest": false},
  {"tagName": "v0.3.0-rc.1", "isDraft": false, "isPrerelease": true, "isLatest": false},
  {"tagName": "v0.2.11", "isDraft": true, "isPrerelease": false, "isLatest": false},
  {"tagName": "nightly", "isDraft": false, "isPrerelease": false, "isLatest": false},
  {"tagName": "v0.2.9", "isDraft": false, "isPrerelease": false, "isLatest": true},
  {"tagName": "v0.2.10", "isDraft": false, "isPrerelease": false, "isLatest": false},
  {"tagName": "v0.1.0", "isDraft": false, "isPrerelease": false, "isLatest": false}
]
JSON
echo '[{"tagName": "v0.4.0", "isDraft": false, "isPrerelease": false}]' >"$WORK/above.json"
: >"$WORK/gh.log"
# tag NAME [VAR=VALUE ...]: `--tag NAME`'s status, its stdout alone in
# $WORK/tag.out and its stderr in $WORK/tag.err.
tag() {
    local name=$1 status=0
    shift
    env PATH="$WORK/bin:$PATH" GH_LOG="$WORK/gh.log" GH_ANSWER="$WORK/releases.json" GITHUB_REPOSITORY=toy/r "$@" \
        bash "$R/tools/release-bins.sh" --tag "$name" >"$WORK/tag.out" 2>"$WORK/tag.err" || status=$?
    return "$status"
}
said() {
    echo "stdout \"$(tr '\n' '|' <"$WORK/tag.out")\", stderr \"$(tr '\n' ' ' <"$WORK/tag.err")\""
}
expect() {
    local want=$1
    shift
    tag "$@" || fail "--tag $1 failed: $(said)"
    [ "$(cat "$WORK/tag.out")" = "$want" ] || fail "--tag $1 named another release than $want: $(said)"
}

# The newest by version up to the tree's: not v0.4.0, above it, nor v0.2.9,
# which GitHub's Latest is on. From the list, gh never asked.
expect v0.3.0 latest RELEASES_JSON="$WORK/releases.json"
[ ! -s "$WORK/gh.log" ] || fail "--tag latest asked gh with a list in hand: $(cat "$WORK/gh.log")"
# From gh, asked once, for the published releases.
expect v0.3.0 latest
[ "$(cat "$WORK/gh.log")" = "release list -R toy/r --exclude-drafts --exclude-pre-releases --limit 200 --json tagName,isDraft,isPrerelease" ] ||
    fail "--tag latest asked gh another question: $(cat "$WORK/gh.log")"
# A release's own commit: the release before it. Not v0.3.0, tagged here,
# nor its pre-release, the draft v0.2.11 or v0.2.9 (GitHub's Latest, and
# above v0.2.10 as a string): v0.2.10.
g tag v0.3.0
expect v0.2.10 latest RELEASES_JSON="$WORK/releases.json"
# A named tag, printed as given: nothing read, gh never asked.
: >"$WORK/gh.log"
expect v0.1.0 v0.1.0 RELEASES_JSON="$WORK/none.json" TOY_GH_FAIL=1
[ ! -s "$WORK/gh.log" ] || fail "--tag v0.1.0 asked gh: $(cat "$WORK/gh.log")"
# Refusals, each with nothing on stdout: a name that is no tag's, a gh that
# fails, a list that is not there, a list with no release up to the tree.
for name in main 'v0;true' 0.2.0; do
    ! tag "$name" || fail "--tag $name was taken: $(said)"
    grep -q "\"$name\" is not a release's tag" "$WORK/tag.err" || fail "--tag $name refused, but not as no tag: $(said)"
    [ ! -s "$WORK/tag.out" ] || fail "--tag $name printed a release: $(said)"
done
! tag latest TOY_GH_FAIL=1 || fail "a gh that fails was read as an answer: $(said)"
grep -q "gh could not list toy/r's releases" "$WORK/tag.err" || fail "a gh that fails was not said: $(said)"
[ ! -s "$WORK/tag.out" ] || fail "a gh that fails printed a release: $(said)"
! tag latest RELEASES_JSON="$WORK/none.json" || fail "a list that is not there was read: $(said)"
[ ! -s "$WORK/tag.out" ] || fail "a list that is not there printed a release: $(said)"
! tag latest RELEASES_JSON="$WORK/above.json" || fail "a list with no release up to 0.3.0 was taken: $(said)"
grep -q "no published release up to this tree's version, 0.3.0" "$WORK/tag.err" ||
    fail "a list with no release up to the tree was not said: $(said)"
[ ! -s "$WORK/tag.out" ] || fail "a list with no release up to the tree printed one: $(said)"

echo "test_release_bins: ok: a tarball with a byte flipped refused by its sum, nothing installed; the same release untampered past its sum, stopped at its router, nothing installed; --tag latest the newest published release by version up to the tree's, not one tagged at HEAD, whatever GitHub's Latest is on, a named tag as given, each failure with nothing printed"
