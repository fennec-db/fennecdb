#!/bin/sh
# `cargo build` inside an image's build: binaries made from the sources the
# build was given, and held to them before they are copied out.
#
#   RUN --mount=type=cache,id=fennec-image-cargo,target=/work,sharing=locked \
#       tools/image-cargo.sh /built --release -p fennec-server
#
# Run from the build context's copy (the Dockerfiles' /src) with /work a
# cache mount that only this script uses. Every binary the build makes is
# copied into the first argument; the rest are `cargo build`'s.
#
# Why /work keeps a copy of the sources: cargo takes a file for unchanged
# when its mtime is no later than the output built from it, and COPY keeps
# the mtimes the build context had. With target/ in a cache mount every
# build shares, a build from files older on disk than the last build -- a
# worktree made earlier, a branch whose files kept their times -- found
# every output newer than every source and compiled nothing: a branch's
# image carried main's fennec-shard, byte for byte. So the sources are
# copied into /work/src by content (rsync -c, no times kept): a file whose
# bytes changed is written again and takes the time it is written at, every
# other keeps the one it had, and /work/src is a tree edited in place, the
# case cargo's freshness is right about. Rejected: touching every file
# copied, which compiles the whole workspace every build -- none of these
# crates has a dependency of its own for the cache to keep -- and cargo's
# -Zchecksum-freshness, which needs a nightly cargo and rustc.
#
# That also makes the binaries hang on the sources alone, which BuildKit
# takes for granted: a RUN's cache key leaves its cache mounts out, and a
# COPY --from of its output is keyed by that output's content. When stale
# binaries came out of a warm target/ and fresh ones out of an empty, one
# key held two outputs: rebuilt with --no-cache, BuildKit filed the second
# build's COPY layer under the first's content, and a later build making
# the first's binaries again was handed the second's layer -- main's build
# got a branch's fennec-shard though its own build stage held main's. The
# Dockerfiles copy from a path no build before this script wrote, so no
# key filed that way is reached.
#
# And a check that trusts none of that: cargo runs every compile through
# this script (RUSTC_WRAPPER), which, once rustc has succeeded, records the
# sha256 of each file the compile read -- the unit's dep-info, its sources
# and what it include_bytes! alike, and the libraries it was handed
# (--extern), each as cargo named it: a library's .rmeta to a library, its
# .rlib to a binary. Held to its sources alone, a binary whose own outputs
# looked newer than a library compiled since for another binary was taken
# for fresh, every record matching, and linked the library as it had been.
# Not each library's record instead, which is smaller to hash: cargo starts
# a library's dependents on its .rmeta, while its own compile -- and the
# record written after it -- is still running. Cargo counts a unit built
# only once the wrapper has exited 0, so every unit it takes for fresh has
# the record of the compile that made it. After the build every unit of
# the binaries, fresh or compiled now, is held to its record against the
# build context itself: a binary made from other bytes than this build's
# fails the build, naming the files, and the outputs kept in /work are
# emptied so that the next build starts clean.
#
# A workspace crate's build script -- fennec-http's, which gzips fennec
# studio's files (crates/fennec-http/build.rs) -- is compiled and checked as
# any unit, and what it reads when it runs, which cargo tracks by mtime
# alone (its rerun-if-changed), is held too: the script leaves a copy of
# every file it read under its OUT_DIR, in read/<path from the workspace's
# root>, emptying read/ first (a run reruns into the OUT_DIR the run before
# left, whose copy of a file no longer read would be held all the same),
# and each run the build names (its build-script-executed message,
# fresh or run now) is held to the context file by file. A run on other
# bytes fails as a unit compiled from them does; a script that leaves no
# copy, or a crate whose script compiled and never ran, is refused. Not
# followed: files a proc-macro opens itself (its own compile is checked as
# any). Three crates.io crates' build scripts are taken, each by name and
# version (the list below) -- ring's, which compiles its C and assembly,
# libc's and rustls's, which probe the compiler (TLS, fennec-tls,
# docs/design/crates.md#zero-dependencies): each was read, and reads its
# own files, which Cargo.lock's checksum fixes and the registry never
# changes, and the environment, which cargo tracks by value, so the
# context's old mtimes, what this script guards against, never reach its
# run. Its compile is held to its record as any unit's. Any other build
# script is refused, a registry crate's too: a new one is code run at the
# build that no one read.
set -eu

# ---------------------------------------------------------------- wrapper
# Cargo calls `$RUSTC_WRAPPER <rustc> <arguments>`.
if [ -n "${FENNEC_IMAGE_RECORDS:-}" ]; then
    rustc=$1
    "$@" || exit
    shift
    out='' name='' extra='' prev='' externs=''
    for a do
        case $prev in
        --out-dir) out=$a ;;
        --crate-name) name=$a ;;
        -C) case $a in extra-filename=*) extra=${a#extra-filename=} ;; esac ;;
        # name=path, priv:name=path; a bare name is the sysroot's.
        --extern) case $a in *=*) externs="$externs ${a#*=}" ;; esac ;;
        esac
        prev=$a
    done
    # rustc asked what it is (-vV, --print): no unit.
    if [ -z "$out" ] || [ -z "$name" ]; then exit 0; fi
    # A unit is its crate and its directory's hash: Cargo's build-dir
    # (1.100.0 on) gives each a directory of its own,
    # build/<package>/<hash>/out, and its files the extra-filename -<hash>,
    # or none: a binary it copies out, a build script. Another layout --
    # the deps/ of the Cargo before, or the next one -- is refused by name
    # here, where it shows first: the records are keyed by that hash, and
    # read under any other layout the check finds no unit, or the wrong one.
    unit=${out%/out}
    hash=${unit##*/}
    package=${unit%/*}
    ok=''
    case $out in */out) ;; *) hash='' ;; esac
    case ${package%/*} in */build) ;; *) hash='' ;; esac
    case $hash in
    [0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f][0-9a-f])
        case $extra in '' | "-$hash") ok=1 ;; esac
        ;;
    esac
    if [ -z "$ok" ]; then
        met=$("$rustc" -V 2>/dev/null) || met=$rustc
        echo "image-cargo: $name was compiled into $out, extra-filename '$extra'; the check" \
            "reads Cargo's build-dir of 1.100.0, each unit in build/<package>/<16-hex hash>/out" \
            "with the extra-filename -<that hash> or none, and this build's compiler is $met:" \
            "make tools/image-cargo.sh read its layout before building with it" >&2
        exit 1
    fi
    d=$out/$name$extra.d
    # The dep-info's rule for itself names every file the compile read.
    deps=$(awk -v t="$d:" 'index($0, t) == 1 { print substr($0, length(t) + 1); exit }' "$d")
    case $deps in
    '' | *'\ '*)
        echo "image-cargo: cannot read the files $d names" >&2
        exit 1
        ;;
    esac
    record=$FENNEC_IMAGE_RECORDS/$name-$hash
    set -f
    # shellcheck disable=SC2086 # one word a file
    sha256sum $deps $externs > "$record.$$"
    mv -f "$record.$$" "$record"
    exit 0
fi

# ------------------------------------------------------------------ build
if [ $# -lt 1 ]; then
    echo "usage: image-cargo.sh <out dir> <cargo build arguments>" >&2
    exit 2
fi
out=$1
shift
context=$PWD
self=$(cd "$(dirname "$0")" && pwd)/${0##*/}
work=/work
tree=$work/src
target=$work/target
records=$work/records
units=$work/units.json
mkdir -p "$tree" "$target" "$records" "$out"

rsync -rlc --delete "$context/" "$tree/"

# The root Dockerfile passes --locked, as every release build is: a
# Cargo.lock that does not match the manifests fails the build rather than
# being written again. Not forced here: deploy/test/image_cargo.py builds
# workspaces of its own whose lock cargo writes. The paths a panic names
# are this stage's, the same for whoever builds the image -- /work/src,
# which rustc is handed relative, and the image's /usr/local/cargo -- so
# the build takes no remap (docs/design/crates.md#reproducible-builds).
cd "$tree"
CARGO_TARGET_DIR=$target RUSTC_WRAPPER=$self FENNEC_IMAGE_RECORDS=$records \
    cargo build --message-format=json-render-diagnostics "$@" > "$units"

# ------------------------------------------------------------------ check
cd "$context"
fail() {
    printf 'image-cargo: %s\n' "$@" >&2
    rm -rf "$target" "$records"
    echo "image-cargo: the build's outputs in $work were emptied; the next build starts clean" >&2
    exit 1
}
checked=0
bins=''
scripts=''
ran=''
# One line a unit, fresh or compiled now: every one the binaries are made of.
while IFS= read -r m; do
    case $m in
    *'"reason":"build-script-executed"'*)
        package=$(printf '%s\n' "$m" | sed -n 's/.*"package_id":"\([^"]*\)".*/\1/p')
        # crates.io's read only their own files, which Cargo.lock fixes.
        case $package in registry+*) continue ;; esac
        dir=$(printf '%s\n' "$m" | sed -n 's/.*"out_dir":"\([^"]*\)".*/\1/p')
        [ -d "$dir/read" ] || fail "$package's build script left no copy of what it read" \
            "(OUT_DIR/read/<path>): what it reads when it runs cannot be held"
        copies=$(cd "$dir/read" && find . -type f | sed 's|^\./||' | sort)
        [ -n "$copies" ] || fail "$package's build script left no copy of what it read"
        for f in $copies; do
            cmp -s "$dir/read/$f" "$context/$f" ||
                fail "$package's build script ran on other bytes than this build's: $f"
        done
        ran="$ran $package"
        checked=$((checked + 1))
        continue
        ;;
    *'"reason":"compiler-artifact"'*) ;;
    *) continue ;;
    esac
    exe=$(printf '%s\n' "$m" | sed -n 's/.*"executable":"\([^"]*\)".*/\1/p')
    case $m in
    *'"kind":["custom-build"]'*)
        package=$(printf '%s\n' "$m" | sed -n 's/.*"package_id":"\([^"]*\)".*/\1/p')
        # crates.io's, name@version: the scripts read and found to read only
        # their own files and the environment. Bumping one of them (cargo
        # update, a new rustls) means reading its build.rs at the new version
        # and then writing the version here; `cargo metadata
        # --filter-platform x86_64-unknown-linux-musl` lists the packages
        # with a `custom-build` target.
        case $package in
        'registry+https://github.com/rust-lang/crates.io-index#ring@0.17.14' | \
            'registry+https://github.com/rust-lang/crates.io-index#rustls@0.23.46' | \
            'registry+https://github.com/rust-lang/crates.io-index#libc@0.2.189') ;;
        registry+*)
            printf 'image-cargo: %s has a build script no one read at this version:\n' \
                "$package" >&2
            echo "image-cargo: read its build.rs, and if it reads only its own files and the" \
                "environment, add it by name and version in tools/image-cargo.sh." >&2
            exit 1
            ;;
        *)
            # The workspace's: its run is held below, by what it read.
            scripts="$scripts $package"
            ;;
        esac
        # Cargo names the script as it compiled it, in its unit's directory:
        # build/<package>/<hash>/out/build_script_build.
        file=$(printf '%s\n' "$m" | grep -oE '"[^"]*/out/build_script_build"' | head -n 1)
        ;;
    *)
        file=''
        ;;
    esac
    # The crate's name as rustc was handed it (build-script-build's too).
    crate=$(printf '%s\n' "$m" | sed -n 's/.*"target":{[^}]*"name":"\([^"]*\)".*/\1/p' | tr - _)
    if [ -n "$file" ]; then
        :
    elif [ -n "$exe" ]; then
        # A binary is its unit's output, build/<package>/<hash>/out/<crate>,
        # copied out: the one holding its bytes. Not told by its inode, as a
        # hard link out of deps/ was before Cargo's build-dir: the copy may
        # be a file of its own (it is on macOS).
        for f in $(find "${exe%/*}/build" -maxdepth 4 -path '*/out/*' -type f \
            \( -name "$crate" -o -name "$crate-*" \) ! -name '*.*'); do
            if cmp -s "$f" "$exe"; then
                file=$f
                break
            fi
        done
        bins="$bins $exe"
    else
        # A library names its metadata in its unit's out/,
        # lib<crate>-<hash>.rmeta; a proc-macro, which has none, its shared
        # object.
        file=$(printf '%s\n' "$m" | grep -oE '"[^"]*/out/lib[^"/]*\.(rmeta|so|dylib)"' | head -n 1)
    fi
    file=${file#\"}
    file=${file%\"}
    case $file in
    */out/*) ;;
    *) fail "cannot tell which unit this is: $m" ;;
    esac
    # Its crate and its directory's hash, as the wrapper recorded it.
    unit=${file%/out/*}
    unit=$crate-${unit##*/}
    record=$records/$unit
    [ -f "$record" ] || fail "$unit: no record of the files it was compiled from"
    # The record's paths are the tree's; asked of the build context's copy.
    if ! said=$(sed "s|  $tree/|  |" "$record" | sha256sum -c - 2>&1); then
        fail "$unit was compiled from other bytes than this build's:" \
            "$(printf '%s\n' "$said" | grep -v ': OK$')"
    fi
    checked=$((checked + 1))
done < "$units"
[ -n "$bins" ] || fail "cargo built no binary"
for s in $scripts; do
    case " $ran " in
    *" $s "*) ;;
    *) fail "the build script of $s compiled and its run was never held" ;;
    esac
done

# shellcheck disable=SC2086 # one word a binary
cp $bins "$out/"
echo "image-cargo: $checked units held to the files they were compiled from:$bins" >&2
