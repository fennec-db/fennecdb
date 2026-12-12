#!/usr/bin/env python3
"""A release's builds and archives the same bytes wherever the tag is
built (docs/design/crates.md#reproducible-builds):

    python3 tools/reproducible.py rustflags [--target TARGET] [FLAG...]
    python3 tools/reproducible.py cflags
    python3 tools/reproducible.py tar OUT DIR
    python3 tools/reproducible.py zip OUT DIR
    python3 tools/reproducible.py same FIRST AGAIN
    python3 tools/reproducible.py msvc EXE...

`rustflags` prints what a release build hands cargo as
CARGO_ENCODED_RUSTFLAGS (flags apart by 0x1f, a path with a space in it
one flag): the caller's own -- CARGO_ENCODED_RUSTFLAGS where it is set,
RUSTFLAGS' words else, as cargo reads them -- then a
--remap-path-prefix for this checkout (to /fennecdb) and for CARGO_HOME
(to /cargo), then each FLAG. A panic's file:line:col is a string in a
stripped binary, and rustc writes the path it read the file at: the
workspace's crates relative to the checkout (cargo runs rustc from it),
the registry's under $CARGO_HOME/registry/src/ -- the build machine's
paths, which made the bytes the builder's. Mapped, a registry crate's file
reads /cargo/registry/src/index.crates.io-<hash>/<crate>-<version>/....
Cargo's own `trim-paths` is not stable in 1.100.0, and a flag in
.cargo/config.toml would reach developers' builds and the perf gate's:
the release's builds alone take these, CI's build job too, which holds
them (docs/design/crates.md#reproducible-builds).

With --target, what that target's linker needs as well, before each FLAG.
An Apple target's link takes `-S`: ld64 writes no debug map, whose object
paths -- the checkout's target folder, the toolchain's under RUSTUP_HOME
-- reach LC_UUID by their lengths, and the signature hashes the page
that holds it; of the map's objects only compiler_builtins' were still
there once rustc had linked, so the dSYM keeps the symbol table and loses
only their line tables. A Windows target's link takes
`/Brepro`: link.exe writes a hash of the output where it wrote the time,
in the COFF header and the debug directory, rustc giving it /DEBUG and
/PDBALTPATH:%_PDB% already.

`cflags` prints the same two maps for a C compiler, `-ffile-prefix-map`,
which GCC and clang read: ring compiles its C with debug information
(`-g3`, Apple's `-gfull`) naming its sources under $CARGO_HOME, which the
binary that ships does not hold but the symbols the release keeps do, and
the linker hashes into a Linux binary's build id. The release's builds
hand it to cc as CFLAGS_<target>, which cc adds to CFLAGS; never to MSVC's
cl, which has no such flag. cc reads the variable by words: a path with a
space in it is refused.

`tar` packs the folder DIR as OUT, `.tar.gz` or `.tar.xz`, the folder's
name its one top entry; `zip` the same as a zip. Whatever the files' times,
owners, modes and the order a directory lists them in, the same files give
the same bytes: entries sorted by name, a folder before what it holds;
owner and group 0, no names; every time SOURCE_DATE_EPOCH, or where that is
not set the commit's (`git log -1 --format=%ct` here, the tag's commit in a
release's checkout); a folder or a file with its owner's x bit 0755, any
other 0644; gzip at level 9 with no name and no time, xz at preset 9, a
zip's entries deflated at 9. A link or any file but a regular one and a
folder is refused, never followed. The compressed bytes are zlib's and
liblzma's of the Python that runs this: a release's are the runner's
(docs/design/crates.md#reproducible-builds).

`same` holds a second build to the first: every file in the folder AGAIN
-- what another runner built from another checkout -- is in FIRST under
its name, the same bytes, a line each with its SHA-256; a file AGAIN
lacks is no matter, as what is held is what that build says it makes,
but an AGAIN with no file in it is refused, as is a FIRST lacking one or
any file differing. reproducible.yml and release.yml's `reproduced` run
it over the artifacts of two runners.

`msvc` prints the MSVC that linked each Windows executable, as its bytes
record it: the linker's version, the optional header's
MajorLinkerVersion and MinorLinkerVersion (Microsoft's *PE Format*), and
the build of every tool the Rich header names -- link.exe's own, the C
compiler's, those of the static C runtime's objects -- which link.exe
writes between the MS-DOS stub and the PE header, undocumented by
Microsoft: each entry a tool's id, its product in the high half and its
build in the low, and a count, every dword XORed with the key after
`Rich`, back to `DanS` and three dwords of padding (Daniel Pistelli,
*Microsoft's Rich Signature (undocumented)*); build 0, no tool's, is left
out. Another toolset is other bytes: tools/symbols.sh prints these for
every Windows build, as it prints a Mac's linker and SDK, so two builds'
logs say whether a difference is the runner's.
"""

import gzip
import hashlib
import io
import lzma
import os
import stat
import subprocess
import sys
import tarfile
import time
import zipfile

ROOT = os.path.dirname(os.path.dirname(os.path.realpath(__file__)))
SEP = "\x1f"


class Refused(Exception):
    pass


# ------------------------------------------------------------- rustflags

def cargo_home(env):
    home = env.get("CARGO_HOME")
    if home:
        return os.path.abspath(home)
    return os.path.join(os.path.expanduser("~"), ".cargo")


def maps(root, home):
    """(path, prefix) for the checkout and CARGO_HOME, each as given and as
    it resolves; the longest last, since rustc, GCC and clang each apply
    the last that matches and CARGO_HOME may lie inside the checkout."""
    pairs = {}
    for path, to in ((root, "/fennecdb"), (home, "/cargo")):
        for p in (os.path.abspath(path), os.path.realpath(path)):
            pairs[p] = to
    return sorted(pairs.items(), key=lambda kv: len(kv[0]))


def remaps(root, home):
    return [f"--remap-path-prefix={p}={to}" for p, to in maps(root, home)]


def cflags(env=None, root=ROOT):
    env = os.environ if env is None else env
    out = []
    for p, to in maps(root, cargo_home(env)):
        if len(p.split()) != 1:
            raise Refused(f"{p!r} has a space in it, and cc reads CFLAGS by words")
        out.append(f"-ffile-prefix-map={p}={to}")
    return " ".join(out)


def linker(target):
    """What a release build of `target` hands its linker, each one flag:
    an Apple target's ld64 no debug map (`-S`), a Windows target's link.exe
    a hash for every time it writes (`/Brepro`), any other nothing."""
    if target is None:
        return []
    if target.endswith("-apple-darwin"):
        return ["-Clink-arg=-Wl,-S"]
    if target.endswith("-windows-msvc"):
        return ["-Clink-arg=/Brepro"]
    return []


def rustflags(extra, env=None, root=ROOT, target=None):
    env = os.environ if env is None else env
    if "CARGO_ENCODED_RUSTFLAGS" in env:
        base = [f for f in env["CARGO_ENCODED_RUSTFLAGS"].split(SEP) if f]
    else:
        base = env.get("RUSTFLAGS", "").split()
    # The caller's first, kept as they were (windows-zip.sh's +crt-static);
    # a remap or a linker's flag they carry already -- this output,
    # exported -- is not said twice.
    ours = remaps(root, cargo_home(env)) + linker(target)
    return SEP.join(base + [f for f in ours if f not in base] + list(extra))


# -------------------------------------------------------------- archives

def epoch(env=None, root=ROOT):
    env = os.environ if env is None else env
    said = env.get("SOURCE_DATE_EPOCH")
    if said is None:
        try:
            said = subprocess.run(["git", "-C", root, "log", "-1", "--format=%ct"], check=True,
                                  capture_output=True, text=True).stdout.strip()
        except (OSError, subprocess.CalledProcessError) as e:
            raise Refused(f"no SOURCE_DATE_EPOCH, and no commit to take its time from ({e})")
    if not said.isdigit():
        raise Refused(f"SOURCE_DATE_EPOCH is {said!r}, not seconds since 1970")
    return int(said)


def entries(top):
    """(name in the archive, path, is a folder, is executable) for the
    folder `top` and everything under it, sorted, each folder before what
    it holds."""
    base = os.path.basename(os.path.normpath(top))
    out = []

    def walk(path, name):
        st = os.lstat(path)
        if stat.S_ISDIR(st.st_mode):
            out.append((name + "/", path, True, True))
            for child in sorted(os.listdir(path)):
                walk(os.path.join(path, child), name + "/" + child)
        elif stat.S_ISREG(st.st_mode):
            out.append((name, path, False, bool(st.st_mode & stat.S_IXUSR)))
        else:
            raise Refused(f"{path} is no regular file or folder: an archive holds none")

    walk(top, base)
    return out


def mode(folder, executable):
    return 0o755 if folder or executable else 0o644


def pack_tar(out, top, when):
    if out.endswith(".tar.gz"):
        def opened(raw):
            return gzip.GzipFile(filename="", mode="wb", compresslevel=9, fileobj=raw, mtime=0)
    elif out.endswith(".tar.xz"):
        def opened(raw):
            return lzma.LZMAFile(raw, "wb", preset=9)
    else:
        raise Refused(f"{out}: a tarball is .tar.gz or .tar.xz")
    listed = entries(top)
    with open(out + ".part", "wb") as raw, opened(raw) as packed, \
            tarfile.open(fileobj=packed, mode="w", format=tarfile.PAX_FORMAT) as tar:
        for name, path, folder, executable in listed:
            info = tarfile.TarInfo(name.rstrip("/"))
            info.type = tarfile.DIRTYPE if folder else tarfile.REGTYPE
            info.mode = mode(folder, executable)
            info.uid = info.gid = 0
            info.uname = info.gname = ""
            info.mtime = when
            if folder:
                tar.addfile(info)
            else:
                with open(path, "rb") as f:
                    data = f.read()
                info.size = len(data)
                tar.addfile(info, io.BytesIO(data))
    os.replace(out + ".part", out)


def pack_zip(out, top, when):
    # A zip's time is the DOS clock's: two-second steps, from 1980.
    t = time.gmtime(max(when, 315532800))
    stamp = (t.tm_year, t.tm_mon, t.tm_mday, t.tm_hour, t.tm_min, t.tm_sec - t.tm_sec % 2)
    listed = entries(top)
    with open(out + ".part", "wb") as raw, zipfile.ZipFile(raw, "w") as z:
        for name, path, folder, executable in listed:
            info = zipfile.ZipInfo(name, stamp)
            info.create_system = 3
            if folder:
                info.external_attr = (stat.S_IFDIR | mode(True, True)) << 16 | 0x10
                z.writestr(info, b"")
            else:
                info.external_attr = (stat.S_IFREG | mode(False, executable)) << 16
                info.compress_type = zipfile.ZIP_DEFLATED
                with open(path, "rb") as f:
                    z.writestr(info, f.read(), compresslevel=9)
    os.replace(out + ".part", out)


# ------------------------------------------------------------------ same

def digest(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def same(first, again, say=print):
    """Whether every file in `again` is in `first`, the same bytes: a line
    each through `say`. A folder in either is refused: the artifacts are
    flat."""
    names = []
    for folder in (first, again):
        if not os.path.isdir(folder):
            raise Refused(f"{folder} is no folder")
    for name in sorted(os.listdir(again)):
        if not stat.S_ISREG(os.lstat(os.path.join(again, name)).st_mode):
            raise Refused(f"{os.path.join(again, name)} is no regular file")
        names.append(name)
    if not names:
        raise Refused(f"{again} holds no file: nothing was built again to hold to the first")
    ok = True
    for name in names:
        built = digest(os.path.join(again, name))
        there = os.path.join(first, name)
        if not os.path.isfile(there):
            say(f"MISSING {name}: built again ({built}), not by the first build")
            ok = False
            continue
        was = digest(there)
        if was == built:
            say(f"same    {name}  {built}  {os.path.getsize(there)} bytes")
        else:
            say(f"DIFFERS {name}: {was} first, {built} again")
            ok = False
    return ok


# ------------------------------------------------------------------ msvc

def msvc(path):
    """(linker version, sorted builds of the Rich header's tools, or None
    where it has none) of the PE executable `path`."""
    with open(path, "rb") as f:
        b = f.read()

    def dword(off, what):
        if off < 0 or off + 4 > len(b):
            raise Refused(f"{path}: {what} at {off} lies past its {len(b)} bytes")
        return b[off:off + 4]

    if b[:2] != b"MZ":
        raise Refused(f"{path} is no PE file: no MZ header")
    lfanew = int.from_bytes(dword(0x3C, "the PE header's offset"), "little")
    if dword(lfanew, "the PE signature") != b"PE\0\0":
        raise Refused(f"{path} is no PE file: no PE signature at {lfanew}")
    opt = dword(lfanew + 24, "the optional header")
    linker = f"{opt[2]}.{opt[3]}"
    rich = b.rfind(b"Rich", 0x40, lfanew - 4)
    if rich < 0:
        return linker, None
    key = dword(rich + 4, "the Rich header's key")

    def plain(off):
        return bytes(x ^ k for x, k in zip(dword(off, "the Rich header"), key))

    start = next((off for off in range(rich - 4, 0x3F, -4) if plain(off) == b"DanS"), None)
    if start is None or (rich - start) % 8:
        raise Refused(f"{path}: a Rich header at {rich} with no DanS before it, a whole number of entries apart")
    builds = {int.from_bytes(plain(off), "little") & 0xFFFF for off in range(start + 16, rich, 8)}
    return linker, sorted(builds - {0})


def main(argv):
    try:
        if argv[:1] == ["rustflags"]:
            rest, target = argv[1:], None
            if rest[:1] == ["--target"]:
                if len(rest) < 2:
                    raise Refused("--target names no target")
                target, rest = rest[1], rest[2:]
            sys.stdout.write(rustflags(rest, target=target))
            return 0
        if argv == ["cflags"]:
            sys.stdout.write(cflags())
            return 0
        if argv[:1] == ["same"] and len(argv) == 3:
            return 0 if same(argv[1], argv[2]) else 1
        if argv[:1] == ["msvc"] and len(argv) > 1:
            for path in argv[1:]:
                linker, builds = msvc(path)
                tools = "no Rich header" if builds is None else "its Rich header's tools of builds " + " ".join(map(str, builds))
                print(f"msvc {os.path.basename(path)}: link.exe {linker}, {tools}")
            return 0
        if argv[:1] in (["tar"], ["zip"]) and len(argv) == 3:
            out, top = argv[1], argv[2]
            if not os.path.isdir(top):
                raise Refused(f"{top} is no folder")
            (pack_tar if argv[0] == "tar" else pack_zip)(out, top, epoch())
            return 0
    except (Refused, OSError) as e:
        print(f"reproducible: {e}", file=sys.stderr)
        return 1
    print(__doc__.split("\n\n")[1], file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
