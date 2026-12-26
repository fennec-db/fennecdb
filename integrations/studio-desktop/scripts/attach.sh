#!/bin/sh
# Attaches the app's downloads to a published release and appends each one's
# line to the release's SHA256SUMS, which only grows: desktop.yml's
# attach-unsigned, a job with contents: write and no secret, runs it from main
# with what the build jobs uploaded, its attach with a signed DMG, and
# test/attach.test.ts runs it against a stand-in `gh` that keeps a release in a
# folder.
#
#   scripts/attach.sh vX.Y.Z FILE...
#
# or vX.Y.Z-rc.N, a candidate's. FILE is a download as a build job names it,
# each attached under the release's version:
#
#   fennec-studio-macos-arm64.dmg     -> fennec-studio-vX.Y.Z-macos-arm64.dmg
#   fennec-studio-windows-x64.zip     -> fennec-studio-vX.Y.Z-windows-x64.zip
#   fennec-studio-windows-arm64.zip   -> ...
#   fennec-studio-linux-x64.tar.xz
#   fennec-studio-linux-arm64.tar.xz
#
# SHA256SUMS is the one place install.sh --app and install.ps1 -App learn a
# sum from, and every sum anyone took from it stays: the new file starts
# with every byte of the old (`cmp -n`), has one line more for each file it
# lists anew, and reads back as written. A file of an asset's name already on
# the release is never replaced: one whose SHA-256 is this file's is a
# re-run's and is gone on with, any other fails the run -- before anything
# is written, every file is held to what the release has. GitHub cannot
# write an asset in place, so `--clobber` deletes SHA256SUMS and uploads it,
# and for that moment the release has none: one write for all the files, and
# the new file whole in the log before it, since an upload that fails there
# leaves nothing else that holds it.
#
# GH_TOKEN and GITHUB_REPOSITORY as a workflow sets them; `gh` is the one
# program that reaches GitHub, and nothing downloaded is run.
set -eu

die() {
  echo "::error::$*" >&2
  exit 1
}

release=${1:-}
[ "$#" -gt 0 ] && shift
# A release's tag as release.yml takes it, and as desktop.yml's jobs do
# (tools/test_release_verify.py holds this one to theirs). grep matches line
# by line, so a tag of two lines, one of them a release's, is refused by hand.
nl='
'
case $release in
  *"$nl"*) false ;;
  *) printf '%s\n' "$release" | grep -Eqx 'v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)(-rc\.[1-9][0-9]*)?' ;;
esac || die "$release is no release's tag: vX.Y.Z, or vX.Y.Z-rc.N for a candidate, N from 1"
version=${release#v}
tag=v$version
[ "$#" -gt 0 ] || die "nothing to attach to $tag: the jobs that make the downloads failed or did not run"
# The one release that went out without the app is verified without it.
[ "$tag" != v1.0.0-rc.1 ] || die "$tag was published before a candidate carried the app, and tools/release-verify.sh holds it to the files it went out with: the app comes from v1.0.0-rc.2 on"
repo=${GITHUB_REPOSITORY:?GITHUB_REPOSITORY names the repository}

sha256() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | cut -d' ' -f1; else shasum -a 256 "$1" | cut -d' ' -f1; fi
}

work=$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/attach.XXXXXX")
trap 'rm -rf "$work"' EXIT
mkdir "$work/release" "$work/readback" "$work/out"

have=$(gh release view "$tag" -R "$repo" --json assets -q '.assets[].name')
printf '%s\n' "$have" | grep -qxF SHA256SUMS || die "release $tag has no SHA256SUMS to list the app in: a run cut off as it wrote it leaves none, and that run's log holds it whole (RELEASING.md, step 5)"
gh release download "$tag" -R "$repo" -p SHA256SUMS -D "$work/release"
sums=$work/release/SHA256SUMS

# Every file held to the release before anything is written: named as a
# download is, its asset there already this file or not there at all, its
# line there already with this sum or not there at all.
upload=
lines=
for file in "$@"; do
  base=$(basename "$file")
  case $base in
    fennec-studio-macos-arm64.dmg | fennec-studio-windows-x64.zip | fennec-studio-windows-arm64.zip | fennec-studio-linux-x64.tar.xz | fennec-studio-linux-arm64.tar.xz) ;;
    *) die "$base is not one of the app's downloads" ;;
  esac
  [ -f "$file" ] || die "no $file"
  name=fennec-studio-v$version-${base#fennec-studio-}
  [ ! -e "$work/out/$name" ] || die "$base is named twice"
  cp "$file" "$work/out/$name"
  sum=$(sha256 "$work/out/$name")
  echo "$name: $(wc -c <"$work/out/$name" | tr -d ' ') bytes, SHA-256 $sum"
  if printf '%s\n' "$have" | grep -qxF "$name"; then
    gh release download "$tag" -R "$repo" -p "$name" -D "$work/release"
    [ "$(sha256 "$work/release/$name")" = "$sum" ] || die "release $tag has a $name already, not this one: a release's assets are never replaced (the half it lacks is built and attached alone, desktop.yml's systems: macos or windows-linux)"
    echo "  on the release already, this one"
  else
    upload="$upload $name"
  fi
  listed=$(awk -v n="$name" '{ f = $2; sub(/^\*/, "", f); if (f == n) print $1 }' "$sums")
  if [ -n "$listed" ]; then
    [ "$listed" = "$sum" ] || die "SHA256SUMS lists $name with $listed, not $sum"
    echo "  listed in SHA256SUMS already"
  else
    lines="$lines$sum  $name
"
  fi
done

for name in $upload; do
  gh release upload "$tag" "$work/out/$name" -R "$repo"
done

if [ -z "$lines" ]; then
  echo "SHA256SUMS of $tag lists every one already"
  exit 0
fi
cp "$sums" "$work/out/SHA256SUMS"
[ -z "$(tail -c 1 "$work/out/SHA256SUMS")" ] || echo >>"$work/out/SHA256SUMS"
printf '%s' "$lines" >>"$work/out/SHA256SUMS"
# Its first bytes are the old file's, as many as it had (`head -c`, not
# `cmp -n`, which macOS's cmp fails at the shorter file's end).
old=$(wc -c <"$sums" | tr -d ' ')
head -c "$old" "$work/out/SHA256SUMS" | cmp -s - "$sums" || die "the new SHA256SUMS does not start with the old"
added=$(printf '%s' "$lines" | grep -c .)
[ "$(grep -c . "$work/out/SHA256SUMS")" -eq "$(($(grep -c . "$sums") + added))" ] || die "the new SHA256SUMS is not the old with $added lines more"
echo "SHA256SUMS of $tag, whole, as it is about to be written:"
cat "$work/out/SHA256SUMS"
gh release upload "$tag" "$work/out/SHA256SUMS" --clobber -R "$repo" ||
  die "SHA256SUMS of $tag was not uploaded, and the release may have none now, the old one deleted first: put it back from the lines above (RELEASING.md, step 5), then run this job again"
gh release download "$tag" -R "$repo" -p SHA256SUMS -D "$work/readback"
cmp "$work/out/SHA256SUMS" "$work/readback/SHA256SUMS" || die "SHA256SUMS of $tag does not read back as written"
echo "SHA256SUMS of $tag now ends with:"
tail -n "$added" "$work/readback/SHA256SUMS"
if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
  {
    echo "### Attached to $tag"
    echo
    printf '%s' "$lines" | while read -r sum name; do
      echo "- \`$name\`, $(wc -c <"$work/out/$name" | tr -d ' ') bytes, SHA-256 \`$sum\`"
    done
    echo
    echo "Each listed in the release's SHA256SUMS."
  } >>"$GITHUB_STEP_SUMMARY"
fi
