#!/bin/sh
# A release's two binaries and their symbols, from one build, as release.yml
# makes them on a tag and CI on every change before one:
#
#   tools/symbols.sh VERSION TARGET STAGE DIST
#
# `fennec` on the cli profile and `fennec-server` on release, as every
# release builds them (docs/design/crates.md#profiles), for TARGET. STAGE
# gets the two binaries that ship, DIST
# fennec-vVERSION-TARGET-symbols.tar.xz, the symbols of exactly those
# binaries: what a backtrace's addresses are read against
# (docs/design/crates.md#stripping-and-debug-info).
#
# What ships is what the profile builds -- `strip = true` -- and the symbols
# are what that build's link knows and its strip throws away:
#
#   Linux    built keeping its symbol table (`-C strip=none`), then
#            `objcopy --strip-all`, what the linker's --strip-all writes, the
#            build id aside: the linker hashes its whole output, symbol
#            table included, into those 20 bytes, which tie the binary to
#            `objcopy --only-keep-debug`'s fennec-server.debug.
#   macOS    the same, stripped by the toolchain's rust-objcopy as rustc
#            strips, into a file of the crate's name (the ad-hoc
#            signature's identifier): the profile's build to the byte but
#            LC_UUID and the signature, the link writing no debug map
#            (`-S`, below). The .dSYM is dsymutil's, of the same UUID: the
#            symbol table.
#   Windows  built as it is, the link writing its PDB beside every build
#            (`/DEBUG`, named in the binary by its file name alone, as
#            /PDBALTPATH:%_PDB% tells it); the PDBs are kept, of the
#            binaries' own GUID and age.
#
# The symbol table, never line tables: debug information turned on changes
# the code -- rustc adds a load of its .debug_gdb_scripts section to `main`,
# 8 bytes on aarch64, and the section itself, 34 bytes, allocated -- and
# every function after `main` moved (2.34 MB of the shell's 3.16 MB of code
# differed). Kept by the target's flags, never by the profile: Cargo hashes
# a profile into every crate's symbols, which orders the functions
# (crates/fennec-wasm/size_report.py, `build`).
#
# Then each binary is held to its symbols (tools/strip_check.py --tie: the
# build id, the UUID, the PDB's GUID and age), STAGE to what ships
# (tools/strip_check.py), and on Linux an address of fennec-server::main in
# the shipped binary is read back to its name through the symbols with
# addr2line. RUSTFLAGS, where the caller sets them (the Windows zip's
# +crt-static), are kept, the flag added after them; CARGO_TARGET_DIR is
# where the build goes, as cargo takes it.
#
# The same bytes wherever the tag is built
# (docs/design/crates.md#reproducible-builds): the build is --locked, a
# Cargo.lock that does not match the manifests failing it rather than
# being written again, and takes the release's rustflags for its target
# (tools/reproducible.py rustflags --target), the checkout and CARGO_HOME
# mapped to /fennecdb and /cargo, so a panic's path names no build
# machine's folder, and the Mac's link writing no debug map, whose paths
# reach LC_UUID by their lengths, the Windows link a hash for each time; and the
# archive is packed by the same helper, sorted, owned by no one, dated by
# the commit. The toolchain is the runner's: a Mac build prints its linker
# and SDK, a Windows build its MSVC, so two builds' logs say whether a
# difference is theirs.

set -eu

if [ $# -ne 4 ]; then
    echo "usage: tools/symbols.sh VERSION TARGET STAGE DIST" >&2
    exit 2
fi
version=$1
target=$2
stage=$3
dist=$4
root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"
mkdir -p "$stage" "$dist"
name=fennec-v$version-$target-symbols
out=${CARGO_TARGET_DIR:-target}/$target
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
syms=$work/$name
mkdir -p "$syms"

# Python 3, which on a Windows runner is `python`: its `python3` may be the
# store's stand-in, which runs nothing.
py=
for p in python3 python; do
    if "$p" -c 'import sys; sys.exit(sys.version_info[0] != 3)' 2>/dev/null; then
        py=$p
        break
    fi
done
[ -n "$py" ] || { echo "symbols: no Python 3" >&2; exit 1; }

case $target in
    *-windows-msvc) family=windows ;;
    *-apple-darwin) family=macos ;;
    *-linux-*) family=linux ;;
    *)
        echo "symbols: $target is no target a release builds" >&2
        exit 2
        ;;
esac

# The build, each binary in a cargo run of its own as a release builds it:
# one run unifies its packages' features, which would change the bytes.
# The two at once, each profile holding a lock of its own: one after the
# other they were 3 min 52 s of CI's build job, which waited on them alone
# (2 min 15 s and 1 min 37 s, beside three other builds on four cores).
# The flags go in CARGO_ENCODED_RUSTFLAGS, a path with a space in it one
# flag, which cargo takes before any config's: .cargo/config.toml names
# rustflags for wasm32 alone, no target a release builds here. ring's C
# is compiled with debug information naming its sources, which the
# symbols keep and a Linux build id hashes: the same maps reach the C
# compiler as CFLAGS_<target>, which cc adds to any CFLAGS -- but not
# MSVC's cl, which has no -ffile-prefix-map.
keep='-C strip=none'
cflags=
cvar=CFLAGS_$(echo "$target" | tr - _)
if [ $family != windows ]; then
    cflags=$("$py" tools/reproducible.py cflags)
else
    keep=
fi
# shellcheck disable=SC2086 # two words, or none
CARGO_ENCODED_RUSTFLAGS=$("$py" tools/reproducible.py rustflags --target "$target" $keep)
export CARGO_ENCODED_RUSTFLAGS
build() {
    if [ -n "$cflags" ]; then
        env "$cvar=$cflags" cargo build --locked --profile "$1" --target "$target" -p "$2"
    else
        cargo build --locked --profile "$1" --target "$target" -p "$2"
    fi
}
# rustup installs what rust-toolchain.toml asks for once, here: two cargo
# runs starting at once each tried, and one failed renaming the download.
rustc -V >/dev/null
build cli fennec-cli >"$work/fennec.log" 2>&1 &
cli=$!
build release fennec-server >"$work/fennec-server.log" 2>&1 &
server=$!
failed=
wait $cli || failed="$failed fennec"
wait $server || failed="$failed fennec-server"
cat "$work/fennec.log" "$work/fennec-server.log"
[ -z "$failed" ] || { echo "symbols: did not build:$failed" >&2; exit 1; }

case $family in
    windows)
        cp "$out/cli/fennec.exe" "$out/release/fennec-server.exe" "$stage/"
        cp "$out/cli/fennec.pdb" "$out/release/fennec_server.pdb" "$syms/"
        # The linker's version and the build of each tool behind the
        # executable, as it records them: the same bytes again need the
        # same MSVC, which the log names.
        "$py" tools/reproducible.py msvc "$stage/fennec.exe" "$stage/fennec-server.exe"
        pairs="fennec.exe:fennec.pdb fennec-server.exe:fennec_server.pdb"
        ;;
    macos)
        # LC_BUILD_VERSION records the SDK and the linker's version: the
        # same bytes again need the same Xcode, which the log names.
        echo "symbols: $(ld -v 2>&1 | sed -n 1p), SDK $(xcrun --show-sdk-version), as LC_BUILD_VERSION records them"
        sysroot=$(rustc --print sysroot)
        host=$(rustc -vV | sed -n 's/^host: //p')
        mkdir -p "$work/strip"
        for b in cli/fennec release/fennec-server; do
            # Into a file of the crate's name (fennec_server): the ad-hoc
            # signature rust-objcopy writes again is identified by its
            # file's name, as rustc's own strip of the file it linked is.
            crate=$(echo "${b#*/}" | tr - _)
            DYLD_FALLBACK_LIBRARY_PATH="$sysroot/lib" "$sysroot/lib/rustlib/$host/bin/rust-objcopy" \
                --strip-all "$out/$b" "$work/strip/$crate"
            mv "$work/strip/$crate" "$stage/${b#*/}"
            # The link wrote no debug map (`-S`, tools/reproducible.py):
            # the dSYM holds the symbol table, dsymutil warning that there
            # is no debug information to read. Run from the binary's
            # folder, so the dSYM's relocations name it by its file name
            # alone wherever CARGO_TARGET_DIR is.
            (cd "$out/${b%/*}" && dsymutil -q "${b#*/}" -o "$syms/${b#*/}.dSYM") 2>"$work/dsymutil.log" || {
                cat "$work/dsymutil.log" >&2
                exit 1
            }
            # A debug map's object paths -- the target folder's, the
            # toolchain's -- would reach the UUID by their lengths: none.
            oso=$(nm -ap "$out/$b" | grep -c ' OSO ' || true)
            if [ "$oso" != 0 ]; then
                echo "symbols: ${b#*/}'s link wrote a debug map of $oso objects, whose paths reach its UUID" >&2
                exit 1
            fi
            echo "dsymutil ${b#*/}: the symbol table, no debug map"
        done
        pairs="fennec:fennec.dSYM fennec-server:fennec-server.dSYM"
        ;;
    linux)
        for b in cli/fennec release/fennec-server; do
            objcopy --strip-all "$out/$b" "$stage/${b#*/}"
            objcopy --only-keep-debug "$out/$b" "$syms/${b#*/}.debug"
        done
        pairs="fennec:fennec.debug fennec-server:fennec-server.debug"
        ;;
esac

for pair in $pairs; do
    "$py" tools/strip_check.py --tie "$stage/${pair%%:*}" "$syms/${pair#*:}"
done
"$py" tools/strip_check.py "$stage"

# The binaries the symbols are of, by their SHA-256, for `sha256sum -c` in
# the folder that holds them.
(cd "$stage" && for pair in $pairs; do
    "$py" -c 'import hashlib, sys; print(hashlib.sha256(open(sys.argv[1], "rb").read()).hexdigest() + "  " + sys.argv[1])' "${pair%%:*}"
done) >"$syms/binaries.sha256"

# A backtrace's address read back to its function: fennec-server::main's,
# taken from the build's symbol table, is nothing to the shipped binary and
# its name through the symbols.
if [ $family = linux ] && command -v addr2line >/dev/null 2>&1; then
    addr=$(nm -C --defined-only "$out/release/fennec-server" | awk '$3 == "fennec_server::main" { print $1; exit }')
    [ -n "$addr" ] || { echo "symbols: no fennec_server::main in the build's symbol table" >&2; exit 1; }
    bare=$(addr2line -f -C -e "$stage/fennec-server" "0x$addr" | head -n 1)
    named=$(addr2line -f -C -e "$syms/fennec-server.debug" "0x$addr" | head -n 1)
    echo "0x$addr: [$bare] in the shipped binary alone, [$named] through $name"
    [ "$named" = fennec_server::main ] || { echo "symbols: 0x$addr reads as [$named], not fennec_server::main" >&2; exit 1; }
fi

# One archive, the same bytes from the same files: sorted, owned by no one,
# dated by the commit (SOURCE_DATE_EPOCH, or the commit's own time).
"$py" tools/reproducible.py tar "$dist/$name.tar.xz" "$syms"
echo "$name.tar.xz  $(wc -c <"$dist/$name.tar.xz" | tr -d ' ') bytes"
