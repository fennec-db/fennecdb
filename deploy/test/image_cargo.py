#!/usr/bin/env python3
"""tools/image-cargo.sh -- the build both images' binaries go through --
held to what it is for: binaries made from the sources a build was given,
whatever their mtimes, and a build that fails when they are not.

    python3 deploy/test/image_cargo.py      # make deploy-check runs it

First, both Dockerfiles build their binaries through the script and copy
them from /built: either put back to a plain `cargo build` passed the rest.
Then a workspace of a library, read through include_bytes! from a file
outside itself as fennec-http reads the studio's, and two binaries using it
is built in the Dockerfile's rust image by the script, its /work a volume
of the test's own as the Dockerfiles' is a cache mount:

- a tree whose every file is older than the last build, one of them
  changed, builds the change: with target/ alone in the cache, as the
  images were built before, cargo compiled nothing and a branch's image
  carried main's fennec-shard;
- the same tree again compiles nothing;
- a file changed in the kept tree with an old time, the context changed
  alike -- cargo's freshness lied to, whatever the cause -- fails the
  check, which names the file, and the build after starts clean;
- a build whose library compiles and whose binary does not, then the
  binary fixed, passes the check: a unit is recorded as it is compiled,
  not when the whole build succeeds;
- the library changed and built for one binary alone, then the other's
  outputs made newer than it, as a clock set back between the two builds
  leaves them: that binary, its own sources unchanged, fails the check,
  which names the library it linked;
- a workspace crate's build script that leaves a copy of what it read
  under its OUT_DIR (read/<path>), as fennec-http's does, is taken: a
  file it reads changed in a tree older than the last build runs it
  again, a run kept from other bytes fails naming the file, and a
  script that leaves no copy is refused; a registry crate's is refused
  unless the script names it and its version -- libc's at the version
  Cargo.lock holds is taken, its compile held to its record, and libc's
  at another refused.

Each fails with its part taken out: times kept in the copy (`rsync -t`,
COPY's way), the check, a unit's record kept only once the whole build
has succeeded, or the libraries a compile was handed (--extern) left out
of its record.

Before any of it, on this machine and with no Docker, the wrapper is handed
the compiles of another layout than Cargo 1.100.0's build-dir -- the deps/
of the Cargo before it, a unit directory whose hash is not 16 hex digits,
an extra-filename that is not `-<that hash>` -- and refuses each in words
naming the layout it reads and the compiler it met, so that the next
change of layout fails by name rather than at "cannot tell which unit
this is"; a compile of that layout, with or without the extra-filename,
is recorded.
"""

import os
import shutil
import subprocess
import sys
import tempfile

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
SCRIPT = os.path.join(ROOT, "tools", "image-cargo.sh")
# The build stage's own first layers, so the layer is shared with it: its
# rust image as the Dockerfile names it, the release rust-toolchain.toml
# pins, by digest (tools/toolchain_check.py).
with open(os.path.join(ROOT, "Dockerfile")) as f:
    BASE = "%s\nRUN apk add --no-cache musl-dev rsync\n" % next(
        l.split(" AS ")[0] for l in f.read().splitlines() if l.startswith("FROM rust:"))
# Its own names, so two runs at once remove only their own.
IMAGE = f"fennec-image-cargo-test-{os.getpid()}"
VOLUME = IMAGE
# 2020-01-01: older than any build the test makes.
OLD = 1577836800
# The libc whose build script tools/image-cargo.sh names, as Cargo.lock
# holds it.
LIBC = "0.2.189"


# A workspace crate's build script as fennec-http's is: it reads a file
# outside its crate, writes what it makes into its OUT_DIR, and leaves there
# a copy of each file it read, at its path from the workspace's root, and
# only those: a run empties what the run before left.
READING_SCRIPT = """use std::path::PathBuf;
fn main() {
    let dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let _ = std::fs::remove_dir_all(out.join("read"));
    let word = dir.join("../assets/word.txt");
    println!("cargo:rerun-if-changed={}", word.display());
    println!("cargo:rerun-if-changed=build.rs");
    let body = std::fs::read(&word).unwrap();
    std::fs::write(out.join("word.txt"), &body).unwrap();
    for (from, bytes) in [("assets/word.txt", body), ("d/build.rs", std::fs::read(dir.join("build.rs")).unwrap())] {
        let at = out.join("read").join(from);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(at, bytes).unwrap();
    }
}
"""


def lib(n):
    return ("pub const N: u32 = %d;\n"
            "pub const WORD: &[u8] = include_bytes!(concat!(env!(\"CARGO_MANIFEST_DIR\"), "
            "\"/../assets/word.txt\"));\n" % n)


def main_rs(extra=""):
    return ("fn main() {\n"
            "    println!(\"{} {}\", a::N, String::from_utf8_lossy(a::WORD).trim());\n"
            "%s}\n" % extra)


def write(tree, files):
    for path, body in files.items():
        p = os.path.join(tree, path)
        os.makedirs(os.path.dirname(p), exist_ok=True)
        with open(p, "w") as f:
            f.write(body)


def age(tree):
    """Every file of the tree as old as a worktree made long ago."""
    for d, _, names in os.walk(tree):
        for n in names:
            os.utime(os.path.join(d, n), (OLD, OLD))


def build(tree, package="b"):
    p = subprocess.run(
        ["docker", "run", "--rm", "-v", f"{tree}:/src:ro", "-v", f"{VOLUME}:/work",
         "-v", f"{SCRIPT}:/tools/image-cargo.sh:ro", "-w", "/src", IMAGE,
         "sh", "-c", f"/tools/image-cargo.sh /out --release -p {package} && /out/{package}"],
        capture_output=True, text=True, timeout=600)
    return p.returncode, p.stdout.strip(), p.stderr


def in_volume(command):
    subprocess.run(["docker", "run", "--rm", "-v", f"{VOLUME}:/work", IMAGE, "sh", "-c", command],
                   check=True, capture_output=True, timeout=120)


def held_layouts():
    """The wrapper, handed a stand-in rustc's compiles, refuses another
    layout than build/<package>/<16-hex hash>/out by name, and records
    one of it."""
    top = tempfile.mkdtemp(prefix="image-cargo-layout-")
    try:
        rustc = os.path.join(top, "rustc")
        with open(rustc, "w") as f:
            f.write('#!/bin/sh\ncase $1 in -V) echo "rustc 1.101.0 (a stand-in)" ;; esac\n')
        os.chmod(rustc, 0o755)
        records = os.path.join(top, "records")
        os.makedirs(records)
        source = os.path.join(top, "lib.rs")
        write(top, {"lib.rs": "pub fn a() {}\n"})
        hex16 = "0123456789abcdef"

        def wrap(out, extra):
            os.makedirs(out, exist_ok=True)
            d = f"a{extra or ''}.d"
            write(out, {d: f"{out}/{d}: {source}\n\n{source}:\n"})
            args = [rustc, "--crate-name", "a", "--edition=2021", source, "--out-dir", out]
            if extra is not None:
                args += ["-C", f"extra-filename={extra}"]
            p = subprocess.run(["sh", SCRIPT] + args, env=dict(os.environ, FENNEC_IMAGE_RECORDS=records),
                               capture_output=True, text=True, timeout=60)
            return p.returncode, p.stderr

        target = os.path.join(top, "target", "release")
        for what, out, extra in (
                ("deps/, the layout before Cargo 1.100", os.path.join(target, "deps"), "-" + hex16),
                ("a unit's hash not 16 hex digits", os.path.join(target, "build", "a", "0123", "out"),
                 "-0123"),
                ("a unit outside build/", os.path.join(target, "units", "a", hex16, "out"), "-" + hex16),
                ("an extra-filename not the unit's hash",
                 os.path.join(target, "build", "a", hex16, "out"), "-fedcba9876543210")):
            code, err = wrap(out, extra)
            named = ("build/<package>/<16-hex hash>/out" in err and "rustc 1.101.0 (a stand-in)" in err
                     and f"compiled into {out}," in err)
            expect(f"a compile into {what}", (code, named), (1, True), err)
        for what, extra in (("with its hash as extra-filename", "-" + hex16), ("with none", None)):
            code, err = wrap(os.path.join(target, "build", "a", hex16, "out"), extra)
            kept = os.path.isfile(os.path.join(records, "a-" + hex16))
            expect(f"a compile into build/a/<hash>/out {what}", (code, kept), (0, True), err)
            os.remove(os.path.join(records, "a-" + hex16))
    finally:
        shutil.rmtree(top)


def held_dockerfiles():
    """Each Dockerfile runs the script once and no `cargo build` of its own,
    and copies every binary it installs from /built."""
    for path in ("Dockerfile", "deploy/Dockerfile"):
        with open(os.path.join(ROOT, path)) as f:
            text = f.read().replace("\\\n", " ")
        lines = [l.strip() for l in text.splitlines() if not l.lstrip().startswith("#")]
        runs = [l for l in lines if l.startswith("RUN")]
        through = [l for l in runs if "tools/image-cargo.sh /built " in l]
        plain = [l for l in runs if "cargo build" in l]
        copies = [l for l in lines if l.startswith("COPY --from=build") and "/usr/local/bin" in l]
        if len(through) != 1 or plain or not copies or not all(" /built/" in l for l in copies):
            raise SystemExit(f"image-cargo: {path} does not build through tools/image-cargo.sh "
                             "and copy from /built:\n" + "\n".join(runs + copies))
        print(f"ok  {path}: built through the script, copied from /built")


def expect(what, got, want, err):
    if got != want:
        raise SystemExit(f"image-cargo: {what}: got {got!r}, want {want!r}\n{err}")
    print(f"ok  {what}: {got}")


def main():
    held_layouts()
    held_dockerfiles()
    subprocess.run(["docker", "build", "-q", "-t", IMAGE, "-"], input=BASE, text=True,
                   check=True, capture_output=True, timeout=600)
    subprocess.run(["docker", "volume", "create", VOLUME], check=True, capture_output=True)
    tree = tempfile.mkdtemp(prefix="image-cargo-")
    try:
        write(tree, {
            "Cargo.toml": '[workspace]\nresolver = "2"\nmembers = ["a", "b", "c"]\n',
            "a/Cargo.toml": '[package]\nname = "a"\nversion = "0.1.0"\nedition = "2021"\n',
            "a/src/lib.rs": lib(1),
            "b/Cargo.toml": ('[package]\nname = "b"\nversion = "0.1.0"\nedition = "2021"\n'
                             '[dependencies]\na = { path = "../a" }\n'),
            "b/src/main.rs": main_rs(),
            "c/Cargo.toml": ('[package]\nname = "c"\nversion = "0.1.0"\nedition = "2021"\n'
                             '[dependencies]\na = { path = "../a" }\n'),
            "c/src/main.rs": 'fn main() { println!("c {}", a::N); }\n',
            "assets/word.txt": "one\n",
        })
        code, out, err = build(tree)
        expect("the first build", (code, out), (0, "1 one"), err)

        # Every file older than that build, one changed: the change is built.
        write(tree, {"a/src/lib.rs": lib(2)})
        age(tree)
        code, out, err = build(tree)
        expect("a change in files older than the last build", (code, out), (0, "2 one"), err)

        code, out, err = build(tree)
        expect("the same tree again", (code, out, "Compiling" in err), (0, "2 one", False), err)

        # Cargo's freshness lied to: the kept tree changed with an old time,
        # the context alike, so the copy finds nothing to do.
        write(tree, {"assets/word.txt": "three\n"})
        age(tree)
        in_volume("printf 'three\\n' > /work/src/assets/word.txt && "
                  "touch -t 202001010000 /work/src/assets/word.txt")
        code, out, err = build(tree)
        named = "word.txt: FAILED" in err and "compiled from other bytes" in err
        expect("a unit kept from other bytes", (code, out, named), (1, "", True), err)

        code, out, err = build(tree)
        expect("the build after it", (code, out), (0, "2 three"), err)

        # The library compiles, the binary does not; then the binary is fixed.
        write(tree, {"a/src/lib.rs": lib(4), "b/src/main.rs": main_rs("    nope\n")})
        code, out, err = build(tree)
        expect("a build that fails to compile",
               (code != 0, out, "image-cargo:" in err), (True, "", False), err)
        write(tree, {"b/src/main.rs": main_rs()})
        code, out, err = build(tree)
        expect("its fix", (code, out), (0, "4 three"), err)

        # The library changed and built for c alone; then b's outputs made
        # newer than the library's, so cargo takes b for fresh.
        code, out, err = build(tree, "c")
        expect("the other binary", (code, out), (0, "c 4"), err)
        write(tree, {"a/src/lib.rs": lib(5)})
        code, out, err = build(tree, "c")
        expect("the library changed, built for it alone", (code, out), (0, "c 5"), err)
        # Cargo's build-dir (1.100.0 on): a unit's outputs and fingerprint
        # in build/<package>/<hash>/, a binary's output named for its crate.
        in_volume("touch -d '2030-01-01 00:00:00' /work/target/release/build/b/*/out/b* "
                  "/work/target/release/build/b/*/fingerprint/* /work/target/release/b")
        code, out, err = build(tree)
        named = "compiled from other bytes" in err and ".rlib: FAILED" in err and "/liba-" in err
        expect("a binary kept from another build of its library",
               (code, out, named), (1, "", True), err)
        code, out, err = build(tree)
        expect("the build after it", (code, out), (0, "5 three"), err)

        # A build script. A workspace crate's, reading a file outside its
        # crate as fennec-http's reads the studio's, is taken when it leaves
        # a copy of what it read, its run held to the context file by file;
        # one leaving none is refused. A registry crate's -- libc's, as
        # fennec-tls's ring and rustls have theirs -- is taken at the version
        # the script names, its compile held to its record, and refused at
        # any other. The registry is reached over the network, so these come
        # last.
        write(tree, {
            "Cargo.toml": '[workspace]\nresolver = "2"\nmembers = ["a", "b", "c", "d", "e", "f"]\n',
            "d/Cargo.toml": '[package]\nname = "d"\nversion = "0.1.0"\nedition = "2021"\n',
            "d/build.rs": READING_SCRIPT,
            "d/src/main.rs": ('fn main() { println!("d {}", '
                              'include_str!(concat!(env!("OUT_DIR"), "/word.txt")).trim()); }\n'),
            "e/Cargo.toml": ('[package]\nname = "e"\nversion = "0.1.0"\nedition = "2021"\n'
                             '[dependencies]\nlibc = "=%s"\n' % LIBC),
            "e/src/main.rs": 'fn main() { println!("e {}", unsafe { libc::getpid() } > 0); }\n',
            "f/Cargo.toml": '[package]\nname = "f"\nversion = "0.1.0"\nedition = "2021"\n',
            "f/build.rs": "fn main() {}\n",
            "f/src/main.rs": 'fn main() { println!("f"); }\n',
        })
        code, out, err = build(tree, "d")
        expect("a workspace crate's build script that leaves what it read",
               (code, out), (0, "d three"), err)
        write(tree, {"assets/word.txt": "four\n"})
        age(tree)
        code, out, err = build(tree, "d")
        expect("a file it reads changed in files older than the last build",
               (code, out), (0, "d four"), err)
        # Cargo's freshness lied to: the file the script read changed in the
        # kept tree with an old time, the context alike, so cargo keeps the
        # run made from the bytes before.
        write(tree, {"assets/word.txt": "five\n"})
        age(tree)
        in_volume("printf 'five\\n' > /work/src/assets/word.txt && "
                  "touch -t 202001010000 /work/src/assets/word.txt")
        code, out, err = build(tree, "d")
        named = "ran on other bytes than this build's: assets/word.txt" in err
        expect("a build script's run kept from other bytes", (code, out, named), (1, "", True), err)
        code, out, err = build(tree, "d")
        expect("the build after it", (code, out), (0, "d five"), err)
        code, out, err = build(tree, "f")
        expect("a workspace crate's build script that leaves no copy of what it read",
               (code, out, "left no copy of what it read" in err), (1, "", True), err)
        code, out, err = build(tree, "e")
        expect("a registry crate's build script", (code, out), (0, "e true"), err)
        write(tree, {"e/Cargo.toml": ('[package]\nname = "e"\nversion = "0.1.0"\n'
                                      'edition = "2021"\n[dependencies]\nlibc = "=0.2.188"\n')})
        code, out, err = build(tree, "e")
        expect("a registry crate's build script at a version no one read",
               (code, out, "no one read at this version" in err), (1, "", True), err)
    finally:
        shutil.rmtree(tree)
        subprocess.run(["docker", "volume", "rm", "-f", VOLUME], capture_output=True)
        subprocess.run(["docker", "rmi", IMAGE], capture_output=True)


if __name__ == "__main__":
    sys.exit(main())
