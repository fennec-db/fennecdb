#!/bin/sh
# The Windows release's zip, as release.yml makes it on a tag and CI's
# `windows (release zip)` job makes it on every change before one:
#
#   tools/windows-zip.sh VERSION TARGET DIST
#
# `fennec` on the cli profile and `fennec-server` on release, as every
# release builds them (docs/design/crates.md#profiles), for TARGET --
# x86_64-pc-windows-msvc, aarch64-pc-windows-msvc -- with the C runtime
# linked in (`+crt-static`): a fresh Windows has no Visual C++
# redistributable to lend them, and tools/windows-zip-check.ps1 holds them to
# importing none. Then DIST/fennec-vVERSION-TARGET.zip, holding the folder of
# that name the tarballs hold -- fennec.exe, fennec-server.exe, LICENSE,
# README.md, CONTRIBUTING.md -- and DIST/fennec-vVERSION-TARGET-symbols.tar.xz,
# the PDBs the same link wrote, tied to the two by GUID and age
# (tools/symbols.sh, which builds them). Run from the repository's root
# under the runner's bash (Git for Windows), as the tarballs' build runs
# under a Unix's; docs/design/windows.md, decision 6.

set -eu

if [ $# -ne 3 ]; then
    echo "usage: tools/windows-zip.sh VERSION TARGET DIST" >&2
    exit 2
fi
version=$1
target=$2
dist=$3
case $target in
    *-pc-windows-msvc) ;;
    *)
        echo "windows-zip: $target is not a Windows target" >&2
        exit 2
        ;;
esac

# With --target given, RUSTFLAGS reach the target's code alone, not a build
# script; ring's C is compiled /MT by them, cc reading the feature.
RUSTFLAGS="-C target-feature=+crt-static"
export RUSTFLAGS

stage=fennec-v$version-$target
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/$stage" "$dist"
dist=$(cd "$dist" && pwd)
sh tools/symbols.sh "$version" "$target" "$work/$stage" "$dist"
cp LICENSE README.md CONTRIBUTING.md "$work/$stage/"

# Packed by tools/reproducible.py, as the tarballs are: sorted, every
# entry dated by the commit, 0755 or 0644, deflated at 9 -- the same files,
# the same bytes. Windows' own tar (libarchive's bsdtar), which packed it
# before, has no option for a time: it writes each file's own, as the
# builder's time zone reads it, again in an extra field (0x5455) beside
# its owner's ids (0x7875), in the order the directory lists them. Each
# file's time set by hand, TZ pinned and the names listed, it could be
# made to agree; one helper for every archive keeps nothing of that to get
# right. Python 3 is `python` on a Windows runner, whose `python3` may be
# the store's stand-in, which runs nothing (tools/symbols.sh).
py=
for p in python3 python; do
    if "$p" -c 'import sys; sys.exit(sys.version_info[0] != 3)' 2>/dev/null; then
        py=$p
        break
    fi
done
[ -n "$py" ] || { echo "windows-zip: no Python 3" >&2; exit 1; }
rm -f "$dist/$stage.zip"
"$py" tools/reproducible.py zip "$dist/$stage.zip" "$work/$stage"

echo "$stage.zip  $(wc -c <"$dist/$stage.zip" | tr -d ' ') bytes"
for b in fennec.exe fennec-server.exe; do
    echo "  $b  $(wc -c <"$work/$stage/$b" | tr -d ' ') bytes"
done
