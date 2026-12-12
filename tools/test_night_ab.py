"""crates/fennec-bench/ycsb/run-ab.sh, a release's night: its plan held to a
golden file, and the script itself run whole on toys -- a repository of two
commits, a `cargo`, a `docker` and benches that write a figure and end --
through its pre-flight, the base's build alone (`--build-base`, which
.github/workflows/night-base.yml runs, its path filter held to the files the
script lays over the base and its step's own script run here as GitHub runs
it, tools/release-bins.sh naming its release and a toy `gh` answering), a run, a run started again, a side that fails, a
stop in the middle, a unit that hangs, a dry run and each refusal.

    python3 tools/test_night_ab.py            the tests
    python3 tools/test_night_ab.py --golden   the plan's golden file rewritten

No build, no Docker and no network: everything the script starts here is a
toy on the PATH, and what it writes is under a temporary directory. The
shell is `sh` -- dash on CI's runners, bash on a Mac -- or NIGHT_SH's."""
import hashlib
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import time
import unittest
import zipfile

import workflow_check

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.dirname(HERE)
SCRIPT = os.path.join("crates", "fennec-bench", "ycsb", "run-ab.sh")
GOLDEN = os.path.join(REPO, "crates", "fennec-bench", "ycsb", "run-ab.plan")
WORKFLOW = os.path.join(REPO, ".github", "workflows", "night-base.yml")
SH = os.environ.get("NIGHT_SH", "sh")
BASE = "e5d5424e" + "0" * 32
CAND = "1a2b3c4d" + "0" * 32


def channel():
    with open(os.path.join(REPO, "rust-toolchain.toml"), encoding="utf-8") as f:
        for line in f:
            if line.startswith("channel"):
                return line.split('"')[1]
    raise AssertionError("no channel in rust-toolchain.toml")


def plan(shell=SH, **env):
    """The plan of a night between two commits no checkout need hold: the
    compiler's pin, which a toolchain bump moves, read as `<pin>`."""
    got = subprocess.run(
        [shell, os.path.join(REPO, SCRIPT), "--plan"], capture_output=True, text=True,
        env={"PATH": os.environ["PATH"], "HOME": "/home/night", "WORK": "/work", "FENNEC_BENCH_MACHINE": "m",
             "AB_BASE_COMMIT": BASE, "AB_CANDIDATE_COMMIT": CAND, "AB_BASE_WIDE": "1", **env})
    if got.returncode != 0:
        raise AssertionError(got.stdout + got.stderr)
    return got.stdout.replace(f"rustc {channel()},", "rustc <pin>,")


class Plan(unittest.TestCase):
    def test_the_plan_is_the_golden_file(self):
        with open(GOLDEN, encoding="utf-8") as f:
            want = f.read()
        self.assertEqual(plan(), want, "the plan changed: python3 tools/test_night_ab.py --golden rewrites "
                         "crates/fennec-bench/ycsb/run-ab.plan, and the change is the pull request's to show")
        if shutil.which("dash"):
            self.assertEqual(plan("dash"), want)

    def test_both_sides_in_turns_three_runs_a_side_and_every_row_through_bench_record(self):
        lines = plan().splitlines()
        self.assertIn(f"night A/B: HEAD ({CAND[:8]}) against v0.2.0 ({BASE[:8]}), 3 runs a side", lines[0])
        self.assertEqual(lines[1], "one compiler builds both sides: rustc <pin>, this tree's rust-toolchain.toml")
        pairs, first = {}, []
        for line in lines:
            if line.startswith("== "):
                unit, run = line[3:].split(", run ")
                pair = pairs.setdefault((unit, int(run.split(" ")[0])), [])
                first.append(line.rsplit(": ", 1)[1].split(" ")[0])
            elif "] base " in line or "] cand " in line:
                pair.append(line.split("] ")[1].split(" ")[0])
            elif "] record $" in line:
                self.assertIn("python3 tools/bench_record.py", line)
                side = "base" if " --base " in line else "cand"
                self.assertRegex(line, rf"--run ab-{CAND[:8]}-{side}-[123] --commit {(BASE if side == 'base' else CAND)[:8]} ")
                pair.append("record-" + side)
            elif "] wait " in line:
                pair.append("wait")
        units = ["ycsb-fennec", "ycsb-server", "ycsb-server-docker", "scale", "beir", "requests", "roundtrip",
                 "replica", "failover"]
        self.assertEqual(list(pairs), [(u, r) for u in units for r in (1, 2, 3)])
        for (unit, run), steps in pairs.items():
            a, b = ("base", "cand") if steps[1] == "base" else ("cand", "base")
            # Each side after a wait, one right after the other, and the
            # rows of both only then: the base's before the candidate's.
            self.assertEqual(steps, ["wait", a, "wait", b, "record-base", "record-cand"], (unit, run))
        # The side that goes first changes from one pair to the next.
        self.assertEqual(first, ["base", "cand"] * 13 + ["base"])
        text = "\n".join(lines)
        # The rivals are measured by no command of the night.
        for rival in ("pg", "mongo", "redis", "sqlite", "pgvector"):
            self.assertNotRegex(text, rf"(--systems|--only) \S*\b{rival}\b")
        self.assertIn("--only fennec", text)
        self.assertIn("FENNECBENCH_PG=host=127.0.0.1 port=1 ", text)
        # A bench that only talks to a server is the candidate's build of
        # it, each side's server under it; one that links the engine is
        # each side's own build.
        for line in lines:
            if "] base " not in line:
                continue
            command = line.split("$ ", 1)[1]
            program = [w for w in command.split(" ") if w.startswith("/work/") and "=" not in w][0]
            if any(u in line for u in ("--systems server", "/scale ", "/roundtrip ")):
                self.assertTrue(program.startswith("/work/cand/target/release/"), line)
                self.assertRegex(command, r"(SERVER=/work/base/target/|--image 'sha256:<of fennecdb-ab(-timing)?:e5d5424e>')")
            else:
                self.assertTrue(program.startswith("/work/base/target/release/"), line)
        # v0.2.0's own ycsb writes the lines of before the schema.
        self.assertIn(f"bench_record.py ycsb --results crates/fennec-bench/results --run ab-{CAND[:8]}-base-1 "
                      f"--commit {BASE[:8]} --machine m --base --wide /work/tmp/ycsb-fennec.base.1.out", text)
        self.assertRegex(lines[-1], r"^  total +\d+ min  \d+\.\d h$")
        self.assertEqual([line.split()[0] for line in lines[-7:-1]],
                         ["ycsb", "scale", "beir", "requests", "roundtrip", "replica"])

    def test_the_sides_the_runs_and_the_families_are_parameters(self):
        text = plan(BASE="v1.0.0", CANDIDATE="v1.1.0", RUNS="1", FAMILIES="beir replica", AB_BASE_WIDE="0")
        self.assertIn("night A/B: v1.1.0 (1a2b3c4d) against v1.0.0 (e5d5424e), 1 runs a side", text)
        self.assertEqual([line[3:] for line in text.splitlines() if line.startswith("== ")],
                         ["beir, run 1 of 1: base first", "replica, run 1 of 1: cand first",
                          "failover, run 1 of 1: base first"])
        self.assertNotIn("--wide", text)
        got = subprocess.run([SH, os.path.join(REPO, SCRIPT), "--plan"], capture_output=True, text=True,
                             env={"PATH": os.environ["PATH"], "HOME": "/home/night", "AB_BASE_COMMIT": BASE,
                                  "AB_CANDIDATE_COMMIT": CAND, "FAMILIES": "ycsb tpcc"})
        self.assertEqual(got.returncode, 2)
        self.assertIn("no family tpcc", got.stderr)

    def test_the_script_passes_the_lint_ci_runs_over_it(self):
        """ci.yml's packaging job runs `shellcheck --shell=sh` over the
        script, and a note fails it as an error does: `a / b * c` in an
        estimate (SC2017) held the pull request that added the script. Where
        shellcheck is installed it is run as that job runs it; everywhere, no
        arithmetic divides by a name or a number and multiplies the quotient."""
        with open(os.path.join(REPO, SCRIPT), encoding="utf-8") as f:
            lines = f.read().splitlines()
        early = [f"{n}: {line.strip()}" for n, line in enumerate(lines, 1)
                 if "$((" in line and re.search(r"/\s*[\w$]+\s*\*", line.split("$((", 1)[1])]
        self.assertEqual(early, [], "SC2017: write a * c / b")
        if shutil.which("shellcheck"):
            got = subprocess.run(["shellcheck", "--shell=sh", os.path.join(REPO, SCRIPT)],
                                 capture_output=True, text=True)
            self.assertEqual(got.returncode, 0, got.stdout + got.stderr)


BENCH = r'''#!/bin/sh
# A bench as the night runs one: a figure where it was told to write it,
# by the side it measured, and a line in the toys' log.
set -eu
name=$TOY_NAME own=$TOY_OWN
case $name in
fennec-server)
    echo "fennec-server toy ($own)"
    exit 0
    ;;
ycsb)
    case ${1:-} in
    probe)
        echo 1.000
        exit 0
        ;;
    cool)
        echo "cool $*" >>"$TOY/cool.log"
        echo 1.001
        exit 0
        ;;
    esac
    ;;
esac
out= system= image= run= prev=
for a in "$@"; do
    case $prev in
    --out) out=$a ;;
    --systems) system=$a ;;
    --image) image=$a ;;
    --run-id) run=$a ;;
    esac
    prev=$a
done
measured=$own
case ${FENNECBENCH_SERVER:-${FENNEC_SERVER:-}} in
*/base/target/*) measured=base ;;
*/cand/target/*) measured=cand ;;
esac
if [ -n "$image" ]; then
    measured=$(cat "$TOY/docker/ids/$(printf '%s' "$image" | tr -d ':')")
fi
unit=$name
[ "$name" = ycsb ] && unit=$name-$system
echo "$unit own=$own measured=$measured tmp=$TMPDIR args=$*" >>"$TOY/bench.log"
: >"$TMPDIR/left-by-the-bench"
v() {
    if [ "$measured" = base ]; then
        echo "$1"
    else
        case " ${TOY_WORSE:-} " in
        *" $unit "*) echo "$3" ;;
        *) echo "$2" ;;
        esac
    fi
}
case " ${TOY_HANG:-} " in
*" $unit:$measured "*)
    sleep 300 &
    echo "$$ $!" >"$TOY/hang.pid"
    wait
    ;;
esac
tab=$(printf '\t')
case $name in
ycsb)
    if [ "$own" = base ] && [ "$system" = fennec ]; then
        # The release before the schema: a line a cell, a column a metric.
        {
            echo "run${tab}system${tab}mode${tab}workload${tab}threads${tab}records${tab}seconds${tab}ops${tab}ops_s${tab}probe${tab}READ_n${tab}READ_p99"
            echo "$run${tab}$system${tab}durable${tab}A${tab}1${tab}1000${tab}30${tab}30000${tab}$(v 1000 1010 900)${tab}1.001${tab}100${tab}$(v 9.5 9.4 12)"
        } >"$out"
    else
        {
            echo "run${tab}commit${tab}machine${tab}date${tab}family${tab}cell${tab}metric${tab}value"
            echo "$run${tab}$FENNEC_BENCH_COMMIT${tab}$FENNEC_BENCH_MACHINE${tab}2026-01-01${tab}ycsb${tab}$system:durable:A:1${tab}ops_s${tab}$(v 1000 1010 900)"
            echo "$run${tab}$FENNEC_BENCH_COMMIT${tab}$FENNEC_BENCH_MACHINE${tab}2026-01-01${tab}ycsb${tab}$system:durable:A:1${tab}READ_p99${tab}$(v 9.5 9.4 12)"
        } >"$out"
    fi
    ;;
scale) echo "vector${tab}scale_1m_128:fennec-server${tab}load_s${tab}$(v 50 49.5 60)" >>"$FENNECBENCH_RECORD" ;;
beir)
    [ -s "$1/corpus.f32" ] || exit 9
    echo "beir${tab}scifact:match_bm25${tab}ndcg10${tab}$(v 0.6618 0.6618 0.5)" >>"$FENNECBENCH_RECORD"
    ;;
requests) echo "requests${tab}http:get_by_id:1_client${tab}p50_us${tab}$(v 22.431 22.007 30)" >>"$FENNECBENCH_RECORD" ;;
roundtrip) echo "requests${tab}fennec-server-docker:read${tab}round_trip_us${tab}$(v 288 285 400)" >>"$FENNECBENCH_RECORD" ;;
replica) echo "replication${tab}replica:visible_after_primary:sync_always${tab}p50_us${tab}$(v 41 40.5 60)" >>"$FENNECBENCH_RECORD" ;;
failover) echo "replication${tab}failover_kill:sync_always${tab}acked_writes_s${tab}$(v 5000 5050 4000)" >>"$FENNECBENCH_RECORD" ;;
esac
case " ${TOY_FAIL:-} " in
*" $unit:$measured "*)
    echo "the toy $unit fails here" >&2
    exit 3
    ;;
esac
'''

CARGO = r'''#!/bin/sh
# `cargo build`: a toy at each path the build would leave a binary at.
set -eu
own=$(basename "$(pwd -P)")
echo "$own|${RUSTUP_TOOLCHAIN:-}|${CARGO_TARGET_DIR:-}|$*|$(head -n 1 crates/fennec-bench/src/http.rs 2>/dev/null || true)" >>"$TOY/cargo.log"
case " ${TOY_CARGO_FAIL:-} " in
*" $own "*) exit 101 ;;
esac
# One step of a side's build, by a word of its arguments, as the compiler
# fails it: lines that name a path and a line, and no commit.
case ${TOY_CARGO_FAIL_AT:-} in
"$own:"*)
    case " $* " in
    *" ${TOY_CARGO_FAIL_AT#*:} "*)
        echo "error[E0061]: this function takes 4 arguments but 3 arguments were supplied" >&2
        echo "   --> crates/fennec-bench/src/bin/requests.rs:1:1" >&2
        exit 101
        ;;
    esac
    ;;
esac
dir=target/release bins= example= package= prev=
for a in "$@"; do
    case $prev in
    -p) package=$a ;;
    --bin) bins="$bins $a" ;;
    --example) example=$a ;;
    --target-dir) dir=$a/release ;;
    esac
    prev=$a
done
toy() {
    mkdir -p "$(dirname "$1")"
    printf '#!/bin/sh\nTOY=%s TOY_OWN=%s TOY_NAME=%s exec sh "%s/bench" "$@"\n' "$TOY" "$own" "$2" "$TOY" >"$1"
    chmod +x "$1"
}
if [ -n "$example" ]; then
    toy "$dir/examples/$example" "$example"
elif [ -n "$bins" ]; then
    for b in $bins; do
        toy "$dir/$b" "$b"
    done
else
    toy "$dir/$package" "$package"
fi
'''

DOCKER = r'''#!/bin/sh
# Docker as the night asks it: images by tag with their labels and the
# user their Dockerfile names, and every call in the toys' log.
set -eu
echo "$*" >>"$TOY/docker.log"
mkdir -p "$TOY/docker/tags" "$TOY/docker/ids" "$TOY/docker/users"
case $1 in
info) echo 8000000000 ;;
run)
    case " $* " in
    *" df -kP "*) printf 'Filesystem 1024-blocks Used Available Capacity Mounted on\noverlay 100000000 1 99999999 1%% /\n' ;;
    esac
    ;;
image)
    [ -f "$TOY/docker/tags/$5" ] || exit 1
    cat "$TOY/docker/tags/$5"
    ;;
build)
    labels= tag= context= file=
    shift
    while [ $# -gt 0 ]; do
        case $1 in
        -q) ;;
        -f)
            file=$2
            shift
            ;;
        --label)
            labels="$labels $2"
            shift
            ;;
        --build-arg) shift ;;
        -t)
            tag=$2
            shift
            ;;
        *) context=$1 ;;
        esac
        shift
    done
    id=sha256:$(printf '%s' "$tag$labels" | git hash-object --stdin)
    echo "$id$labels" >"$TOY/docker/tags/$tag"
    basename "$context" >"$TOY/docker/ids/$(printf '%s' "$id" | tr -d ':')"
    sed -n 's/^USER //p' "${file:-$context/Dockerfile}" >"$TOY/docker/users/$tag"
    echo "$id"
    ;;
volume)
    case $2 in
    inspect) exit 1 ;;
    esac
    ;;
esac
'''

TOYS = {
    "cargo": CARGO,
    "docker": DOCKER,
    "rustup": '#!/bin/sh\ncase "$1 $2" in\n"toolchain list") echo "$TOY_CHANNEL-toy (default)" ;;\nesac\n',
    "rustc": '#!/bin/sh\necho "rustc ${RUSTUP_TOOLCHAIN:-none} (toy)"\n',
    "curl": '#!/bin/sh\necho "$*" >>"$TOY/curl.log"\nwhile [ $# -gt 0 ]; do\n    case $1 in\n    -o)\n'
            '        cp "$TOY/dataset.zip" "$2"\n        shift\n        ;;\n    esac\n    shift\ndone\n',
    "npm": '#!/bin/sh\necho "$*" >>"$TOY/npm.log"\n',
    "node": '#!/bin/sh\nfor f in corpus.f32 corpus.ids queries.f32 queries.ids; do\n    echo toy >"$2/$f"\ndone\n',
    # GitHub's answer to night-base.yml's one question, asked through
    # tools/release-bins.sh: its published releases, as `--json` lists them.
    "gh": '#!/bin/sh\necho "$*" >>"$TOY/gh.log"\nif [ -n "${TOY_GH_FAIL:-}" ]; then\n'
          '    echo "gh: could not reach GitHub" >&2\n    exit 1\nfi\nprintf \'%s\\n\' "${TOY_GH_RELEASES:-[]}"\n',
}

# What the toy repository holds: the script and what it reads of this tree
# as they are, and a stand-in for each file it lays over an export.
COPIED = (SCRIPT, os.path.join("crates", "fennec-bench", "ycsb", "env-check.sh"), "rust-toolchain.toml",
          os.path.join("tools", "bench_record.py"), os.path.join("tools", "bench_compare.py"),
          os.path.join("tools", "release-bins.sh"))
STANDINS = ("Dockerfile", ".dockerignore", "tools/image-cargo.sh", "crates/fennec-bench/Cargo.toml",
            "crates/fennec-bench/src/record.rs", "crates/fennec-bench/src/http.rs",
            "crates/fennec-bench/src/bin/requests.rs", "crates/fennec-bench/src/bin/beir.rs",
            "crates/fennec-bench/src/bin/ycsb.rs", "crates/fennec-http/examples/replica.rs",
            "crates/fennec-server/examples/failover.rs", "crates/fennec-bench/beir/embed.mjs",
            "crates/fennec-bench/beir/package.json", "crates/fennec-bench/beir/package-lock.json")


def matches(pattern, path):
    """A path filter's pattern as GitHub reads the ones the workflow uses:
    `**` any run of characters, `*` any within one directory."""
    regex = "".join(".*" if part == "**" else "[^/]*" if part == "*" else re.escape(part)
                    for part in re.split(r"(\*\*|\*)", pattern))
    return re.fullmatch(regex, path) is not None


class Night(unittest.TestCase):
    """The script on toys, in a repository of two commits: `v0`, whose
    `ycsb` writes the lines of before the schema, and HEAD."""

    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.addCleanup(self.stop_what_hangs)
        # macOS's /tmp is a link: the paths the toys log are the real ones.
        self.t = os.path.realpath(self.tmp.name)
        self.repo, self.toy, self.work = (os.path.join(self.t, d) for d in ("repo", "toy", "work"))
        for d in ("home", "tmp", "toy/bin"):
            os.makedirs(os.path.join(self.t, d))
        for path in COPIED:
            os.makedirs(os.path.dirname(os.path.join(self.repo, path)), exist_ok=True)
            shutil.copy(os.path.join(REPO, path), os.path.join(self.repo, path))
        for path in STANDINS:
            self.write(path, f"// {path} at v0\n")
        # As v0.2.0's Dockerfile and this tree's: the release before runs
        # its server as a user its Dockerfile names, the candidate's
        # becomes one by itself.
        self.write("Dockerfile", "FROM scratch\nUSER 65534:65534\nVOLUME /data\n")
        # The labels the tree's results take (site/build.py's MACHINES),
        # the toys' machine among them.
        self.write("site/build.py", 'MACHINES = {\n    "m": "the toys\' machine",\n}\n')
        # The version tools/release-bins.sh holds the releases it names to.
        self.write("Cargo.toml", '[workspace.package]\nversion = "0.0.1"\n')
        self.git("init", "-q")
        self.commit("the release before")
        self.git("tag", "v0")
        self.write("Dockerfile", "FROM scratch\nENV FENNEC_USER=65534:65534\nVOLUME /data\n")
        self.write("crates/fennec-bench/src/bin/ycsb.rs", '// rows in the schema: "--family"\n')
        self.write("crates/fennec-core/src/lib.rs", "// the candidate's engine\n")
        self.commit("the candidate")
        self.base, self.cand = self.git("rev-parse", "v0"), self.git("rev-parse", "HEAD")
        for name, text in TOYS.items():
            path = os.path.join(self.toy, "bin", name)
            with open(path, "w", encoding="utf-8") as f:
                f.write(text)
            os.chmod(path, 0o755)
        with open(os.path.join(self.toy, "bench"), "w", encoding="utf-8") as f:
            f.write(BENCH)
        with zipfile.ZipFile(os.path.join(self.toy, "dataset.zip"), "w") as z:
            for name in ("corpus.jsonl", "queries.jsonl", "qrels/test.tsv"):
                z.writestr("scifact/" + name, "toy\n")
        with open(os.path.join(self.toy, "dataset.zip"), "rb") as f:
            self.dataset = hashlib.sha256(f.read()).hexdigest()

    def write(self, path, text):
        path = os.path.join(self.repo, path)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "w", encoding="utf-8") as f:
            f.write(text)

    def git(self, *args):
        return subprocess.run(["git", "-C", self.repo, "-c", "user.name=night", "-c", "user.email=night@example.invalid",
                               "-c", "commit.gpgsign=false", "-c", "core.autocrlf=false", *args],
                              check=True, capture_output=True, text=True).stdout.strip()

    def commit(self, message):
        self.git("add", "-A")
        self.git("commit", "-q", "-m", message)

    def env(self, **more):
        env = {
            "PATH": os.path.join(self.toy, "bin") + os.pathsep + os.environ["PATH"],
            "HOME": os.path.join(self.t, "home"), "TMPDIR": os.path.join(self.t, "tmp"),
            "TOY": self.toy, "TOY_CHANNEL": channel(), "WORK": self.work, "BASE": "v0",
            "FAMILIES": "requests replica", "RUNS": "2", "GAP": "0", "QUIET_LOAD": "100000",
            "FENNEC_BENCH_MACHINE": "m", "YCSB_RECORDS": "1000", "SCALE_ROWS": "1024", "FLOOR_KB": "1024",
            "NEED_PREFLIGHT_KB": "1024", "BEIR_SHA256": self.dataset, "BEIR_URL": "https://example.invalid/scifact.zip",
        }
        env.update(more)
        return {k: v for k, v in env.items() if v is not None}

    def night(self, *mode, **env):
        """The script to its end: its status and everything it printed."""
        got = subprocess.run([SH, os.path.join(self.repo, SCRIPT), *mode], env=self.env(**env),
                             stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=600)
        return got.returncode, got.stdout

    def log(self, name):
        try:
            with open(os.path.join(self.toy, name), encoding="utf-8") as f:
                return f.read().splitlines()
        except FileNotFoundError:
            return []

    def turns(self):
        """The benches run, in order: (unit, the side measured)."""
        return [(line.split(" ")[0], line.split("measured=")[1].split(" ")[0]) for line in self.log("bench.log")]

    def rows(self, *path):
        try:
            with open(os.path.join(self.repo, "crates", "fennec-bench", "results", *path), encoding="utf-8") as f:
                return [line.split("\t") for line in f.read().splitlines()[1:]]
        except FileNotFoundError:
            return []

    def stop_what_hangs(self):
        for pid in " ".join(self.log("hang.pid")).split():
            try:
                os.kill(int(pid), signal.SIGKILL)
            except ProcessLookupError:
                pass

    def gone(self, pid):
        try:
            os.kill(pid, 0)
        except ProcessLookupError:
            return True
        # Ended and not yet waited for by whoever took it over.
        state = subprocess.run(["ps", "-o", "stat=", "-p", str(pid)], capture_output=True, text=True).stdout.strip()
        return state == "" or state.startswith("Z")

    def preflight(self, **env):
        status, out = self.night("--preflight", **env)
        self.assertEqual(status, 0, out)
        return out

    def test_the_preflight_builds_both_sides_once_with_one_compiler(self):
        out = self.preflight(FAMILIES="ycsb scale beir requests roundtrip replica")
        pin = channel()
        self.assertIn(f"one compiler builds both sides: rustc {pin}, this tree's rust-toolchain.toml", out)
        self.assertIn("pre-flight: every step of a run can start, with no network", out)
        self.assertEqual(out.splitlines()[-1], "night-ab: END: the pre-flight is whole")
        self.assertNotIn("MISSING", out)
        builds = [line.split("|") for line in self.log("cargo.log")]
        # Both exports, each by the pinned compiler whatever its own file
        # says, into a target directory of its own.
        self.assertEqual({b[0] for b in builds}, {"base", "cand"})
        self.assertEqual({(b[1], b[2]) for b in builds}, {(pin, "")})
        self.assertTrue(all(b[3].startswith("build --release --locked ") for b in builds), builds)
        # Five builds a side, and the base's benches in two: its own
        # `ycsb`, then this tree's.
        self.assertEqual(len(builds), 11)
        for side, commit in (("base", self.base), ("cand", self.cand)):
            export = os.path.join(self.work, side)
            with open(os.path.join(export, ".ab-export"), encoding="utf-8") as f:
                self.assertEqual(f.read().strip(), commit)
            # This tree's recipe over the commit's own, and no checkout.
            self.assertFalse(os.path.exists(os.path.join(export, ".git")))
            with open(os.path.join(export, "rust-toolchain.toml"), encoding="utf-8") as f:
                self.assertIn(pin, f.read())
            self.assertTrue(os.access(os.path.join(export, "target/timing/release/fennec-server"), os.X_OK))
            self.assertEqual(os.path.exists(os.path.join(export, "target/release/scale")), side == "cand")
        # The base keeps its own engine and its own ycsb.
        self.assertFalse(os.path.exists(os.path.join(self.work, "base/crates/fennec-core/src/lib.rs")))
        with open(os.path.join(self.work, "base/crates/fennec-bench/src/bin/ycsb.rs"), encoding="utf-8") as f:
            self.assertNotIn("--family", f.read())
        images = [line for line in self.log("docker.log") if line.startswith("build ")]
        self.assertEqual(len(images), 4)
        for side, commit in (("base", self.base), ("cand", self.cand)):
            for tag, timing in (("fennecdb-ab", ""), ("fennecdb-ab-timing", "--build-arg FEATURES=timing ")):
                self.assertTrue(any(f"--label com.fennecdb.commit={commit} " in line and f"--label com.fennecdb.built={pin}-" in line
                                    and line.endswith(f"{timing}-t {tag}:{commit[:8]} {os.path.join(self.work, side)}")
                                    for line in images), (tag, side, images))
                # Each side's server under the user its own Dockerfile
                # runs it as: this tree's Dockerfile names none, and laid
                # over v0 alone it would run v0's server as root beside a
                # candidate that becomes 65534.
                self.assertEqual(self.log(f"docker/users/{tag}:{commit[:8]}"), ["65534:65534"] if side == "base" else [])
                line = next(line for line in images if f"-t {tag}:{commit[:8]} " in line)
                self.assertIn(f"-f {os.path.join(self.work, 'Dockerfile.' + side)} ", line)
                self.assertEqual("-user-65534:65534 " in line, side == "base", line)
        # Both are this tree's Dockerfile but for that line, and the
        # export's own copy is left as the recipe laid it.
        with open(os.path.join(self.work, "Dockerfile.base"), encoding="utf-8") as f:
            self.assertEqual(f.read(), "FROM scratch\nENV FENNEC_USER=65534:65534\nVOLUME /data\nUSER 65534:65534\n")
        for name in ("Dockerfile.cand", "base/Dockerfile", "cand/Dockerfile"):
            with open(os.path.join(self.work, name), encoding="utf-8") as f:
                self.assertEqual(f.read(), "FROM scratch\nENV FENNEC_USER=65534:65534\nVOLUME /data\n", name)
        said = f", its server as v0's own Dockerfile's USER 65534:65534: no image fennecdb-ab"
        self.assertIn(f"building the image fennecdb-ab:{self.base[:8]}{said}", out)
        self.assertIn(f"building the image fennecdb-ab-timing:{self.base[:8]}{said}", out)
        self.assertIn(f"building the image fennecdb-ab:{self.cand[:8]}: no image", out)
        self.assertEqual(self.log("npm.log"), ["ci --no-audit --no-fund"])
        self.assertTrue(os.path.exists(os.path.join(self.work, "beir/scifact/corpus.f32")))
        self.assertFalse(os.path.exists(os.path.join(self.repo, "crates/fennec-bench/beir/node_modules")))
        # A second pre-flight finds everything and makes nothing.
        before = (self.log("cargo.log"), self.log("docker.log").count, self.log("curl.log"))
        out = self.preflight(FAMILIES="ycsb scale beir requests roundtrip replica")
        self.assertEqual((self.log("cargo.log"), self.log("curl.log")), (before[0], before[2]))
        self.assertEqual(len([line for line in self.log("docker.log") if line.startswith("build ")]), 4)
        self.assertNotIn("building", out)

    def test_the_harness_that_links_the_engine_is_this_trees_on_both_sides(self):
        self.write("crates/fennec-bench/src/bin/requests.rs", "// requests.rs, with FENNECBENCH_RECORD's lines\n")
        self.write("crates/fennec-bench/src/http.rs", "// the candidate's client\n")
        out = self.preflight()
        for side in ("base", "cand"):
            with open(os.path.join(self.work, side, "crates/fennec-bench/src/bin/requests.rs"), encoding="utf-8") as f:
                self.assertIn("FENNECBENCH_RECORD", f.read(), side)
        self.assertIn("this tree's crates/fennec-bench/src/bin/requests.rs over v0's", out)
        # What the benches share is this tree's under this tree's benches
        # and the base's own under the base's `ycsb`, which is written
        # against the base's: `requests` asks its client's file for a
        # start v0.2.0's does not have, and v0.2.0's `ycsb` for one this
        # tree's does not. So the base's bench is built twice, its `ycsb`
        # first, and the export is left with this tree's.
        base = [line.split("|") for line in self.log("cargo.log") if line.startswith("base|")]
        bench = [(b[3], b[4]) for b in base if " -p fennec-bench " in b[3]]
        self.assertEqual(bench, [
            ("build --release --locked -p fennec-bench --bin ycsb", "// crates/fennec-bench/src/http.rs at v0"),
            ("build --release --locked -p fennec-bench --bin requests --bin beir", "// the candidate's client"),
        ])
        cand = [(b[3], b[4]) for b in (line.split("|") for line in self.log("cargo.log") if line.startswith("cand|"))
                if " -p fennec-bench " in b[3]]
        self.assertEqual(cand, [("build --release --locked -p fennec-bench --bin ycsb --bin requests --bin beir "
                                 "--bin scale --bin roundtrip", "// the candidate's client")])
        self.assertIn("this tree's crates/fennec-bench/src/http.rs over v0's", out)
        for side in ("base", "cand"):
            with open(os.path.join(self.work, side, "crates/fennec-bench/src/http.rs"), encoding="utf-8") as f:
                self.assertIn("the candidate's client", f.read(), side)
        # A second pre-flight finds the base built by these files and
        # builds nothing: the file it lays late is where it left it.
        builds = self.log("cargo.log")
        again = self.preflight()
        self.assertEqual(self.log("cargo.log"), builds)
        self.assertNotIn("building", again)
        # The base's own source instead, where it is asked for and writes
        # the lines itself; refused where it does not.
        status, out = self.night("--preflight", BASE_HARNESS="own", WORK=self.work + "-own")
        self.assertEqual(status, 2, out)
        self.assertIn("writes no FENNECBENCH_RECORD line", out)

    def build_base(self, **env):
        """`--build-base` as a CI job runs it: no label for a machine."""
        return self.night("--build-base", **{"FENNEC_BENCH_MACHINE": None, **env})

    def base_builds(self):
        return [line for line in self.log("cargo.log") if line.startswith("base|")]

    def test_build_base_is_the_preflights_own_build_of_the_base_and_nothing_else(self):
        self.write("crates/fennec-bench/src/http.rs", "// the candidate's client\n")
        # The families night-base.yml names: BEIR's among them, whose
        # dataset is no side's.
        status, out = self.build_base(FAMILIES="beir requests replica")
        self.assertEqual(status, 0, out)
        self.assertIn(f"the base alone: v0 ({self.base[:8]}) builds under this tree's files", out)
        self.assertEqual(out.splitlines()[-1], "night-ab: END: the base builds under this tree's files")
        self.assertNotIn("MISSING", out)
        self.assertEqual(out.count("  ok  "), 3, out)
        # The base's five builds, its `ycsb` over its own client and this
        # tree's laid before `requests` and `beir`; nothing of the
        # candidate, no image, no dataset, and no label asked for.
        alone = self.log("cargo.log")
        self.assertEqual(alone, self.base_builds())
        self.assertEqual([(b[3], b[4]) for b in (line.split("|") for line in alone) if " -p fennec-bench " in b[3]], [
            ("build --release --locked -p fennec-bench --bin ycsb", "// crates/fennec-bench/src/http.rs at v0"),
            ("build --release --locked -p fennec-bench --bin requests --bin beir", "// the candidate's client"),
        ])
        self.assertEqual(len(alone), 5)
        self.assertEqual(sorted(os.listdir(self.work)), ["Dockerfile.base", "base"])
        # (Docker is asked one thing, by the cleanup every mode ends with:
        # to remove the container its looks would have run in.)
        self.assertEqual([line for line in self.log("docker.log") if not re.fullmatch(r"rm -f ab-\d+-df", line)], [])
        self.assertEqual((self.log("curl.log"), self.log("npm.log")), ([], []))
        self.assertNotIn("FENNEC_BENCH_MACHINE", out)
        # Again, it finds the base built and builds nothing.
        status, out = self.build_base()
        self.assertEqual((status, self.log("cargo.log")), (0, alone), out)
        self.assertNotIn("building", out)
        # One function made it: the pre-flight after it takes the base as
        # built, by its stamp, and builds the candidate alone.
        self.assertNotIn(f"building v0 ({self.base[:8]})", self.preflight())
        self.assertEqual(self.log("cargo.log")[:5], alone)
        self.assertEqual({line.split("|")[0] for line in self.log("cargo.log")[5:]}, {"cand"})
        # And a pre-flight that starts from nothing builds the base by the
        # same steps, each with the same words, over the same client.
        os.remove(os.path.join(self.toy, "cargo.log"))
        self.preflight(WORK=self.work + "-whole")
        self.assertEqual(self.base_builds(), alone)

    def test_build_base_builds_the_bases_images_where_a_family_runs_in_one(self):
        status, out = self.build_base(FAMILIES="ycsb roundtrip")
        self.assertEqual(status, 0, out)
        # The server with `--features timing` beside the five, and the
        # base's two images, under the user its own Dockerfile names.
        self.assertEqual(len(self.base_builds()), 6)
        self.assertEqual(len(self.log("cargo.log")), 6)
        images = [line for line in self.log("docker.log") if line.startswith("build ")]
        self.assertEqual([line.rsplit(" ", 3)[1:] for line in images],
                         [["-t", f"{tag}:{self.base[:8]}", os.path.join(self.work, "base")]
                          for tag in ("fennecdb-ab", "fennecdb-ab-timing")])
        self.assertEqual(out.count("  ok  "), 7, out)
        self.assertIn(f"ok       its image fennecdb-ab:{self.base[:8]}, run as sha256:", out)
        self.assertEqual(self.log(f"docker/users/fennecdb-ab:{self.base[:8]}"), ["65534:65534"])
        self.assertFalse(os.path.exists(os.path.join(self.work, "cand")))

    def test_a_base_that_does_not_build_is_said_by_the_release_the_step_and_the_files_laid(self):
        self.write("crates/fennec-bench/src/http.rs", "// the candidate's client\n")
        status, out = self.build_base(TOY_CARGO_FAIL_AT="base:requests")
        self.assertEqual(status, 2, out)
        lines = out.splitlines()
        at = lines.index(f"  v0 ({self.base[:8]}) did not build: `cargo build --release --locked -p fennec-bench "
                         f"--bin requests --bin beir` failed in {os.path.join(self.work, 'base')}")
        # The compiler's own lines above it, which name the file and no
        # release; under it every file of this tree's the base was built
        # over, the one laid late among them.
        self.assertEqual(lines[at - 2:at], [
            "error[E0061]: this function takes 4 arguments but 3 arguments were supplied",
            "   --> crates/fennec-bench/src/bin/requests.rs:1:1"])
        self.assertIn("this tree's files over v0's tree there", lines[at + 1])
        laid = [line.strip() for line in lines[at + 2:at + 12]]
        self.assertEqual(laid, [
            "rust-toolchain.toml", "Dockerfile", ".dockerignore", "tools/image-cargo.sh",
            "crates/fennec-bench/src/record.rs", "crates/fennec-bench/src/bin/requests.rs",
            "crates/fennec-bench/src/bin/beir.rs", "crates/fennec-http/examples/replica.rs",
            "crates/fennec-server/examples/failover.rs", "crates/fennec-bench/src/http.rs"])
        self.assertTrue(lines[at + 12].lstrip().startswith("ok "), lines[at + 12])
        # The look says what is missing and sends the reader to those
        # lines, never to a pre-flight: this is the job that stands in
        # for one.
        missing = [line for line in lines if line.startswith("  MISSING  ")]
        self.assertEqual(len(missing), 1, out)
        self.assertRegex(missing[0], r"^  MISSING  its binaries, .*: the lines above say what failed$")
        self.assertNotIn("--preflight", out)
        self.assertIn(f"the base alone: v0 ({self.base[:8]}) does not build under this tree's files", lines[-2])
        self.assertEqual(lines[-1], "night-ab: END: the base does not build under this tree's files")
        self.assertFalse(os.path.exists(os.path.join(self.work, "base", ".ab-built")))
        # The steps after it were not run, and nothing of it counts.
        self.assertEqual([line.split("|")[3].split(" -p ")[1] for line in self.log("cargo.log")],
                         ["fennec-server", "fennec-bench --bin ycsb", "fennec-bench --bin requests --bin beir"])
        # The base's own `ycsb` is built over the base's own client: where
        # it fails, the file laid late is not one of this tree's there.
        status, out = self.build_base(TOY_CARGO_FAIL_AT="base:ycsb", WORK=self.work + "-ycsb")
        self.assertEqual(status, 2, out)
        self.assertIn("did not build: `cargo build --release --locked -p fennec-bench --bin ycsb` failed", out)
        self.assertIn("    crates/fennec-bench/src/bin/requests.rs\n", out)
        self.assertNotIn("    crates/fennec-bench/src/http.rs\n", out)
        # The pre-flight says a side's failed step the same way; the
        # candidate's files are this tree's whole, and none is listed.
        status, out = self.night("--preflight", TOY_CARGO_FAIL_AT="cand:replica", WORK=self.work + "-cand")
        self.assertEqual(status, 2, out)
        self.assertIn(f"  HEAD ({self.cand[:8]}) did not build: `cargo build --release --locked -p fennec-http "
                      "--example replica` failed", out)
        self.assertNotIn("this tree's files over", out)
        self.assertRegex(out, r"(?m)^  MISSING  its binaries, .*: run --preflight where the network may be used$")
        # Once it builds, the same command is green.
        status, out = self.build_base()
        self.assertEqual(status, 0, out)

    def test_build_base_is_refused_without_the_disk_for_one_side(self):
        free = shutil.disk_usage(self.t).free // 1024
        status, out = self.build_base(NEED_PREFLIGHT_KB=str(free * 4))
        self.assertEqual(status, 2, out)
        self.assertRegex(out, r"not enough disk for the base's build and its images: \d+ GB needed, \d+ GB free")
        self.assertEqual(self.log("cargo.log"), [])
        # Half of what both sides need: a disk with room for one.
        status, out = self.build_base(NEED_PREFLIGHT_KB=str(free * 3 // 2))
        self.assertEqual(status, 0, out)

    def laid(self):
        """Every file the script lays over the base, as it lists them
        under a step that failed with all of them laid."""
        status, out = self.build_base(TOY_CARGO_FAIL_AT="base:requests")
        self.assertEqual(status, 2, out)
        lines = out.splitlines()
        at = next(n for n, line in enumerate(lines) if "this tree's files over v0's tree there" in line)
        laid = []
        for line in lines[at + 1:]:
            if not line.startswith("    "):
                break
            laid.append(line.strip())
        return laid

    def test_a_pull_request_changing_what_the_base_is_built_from_or_by_starts_the_job(self):
        """night-base.yml runs `--build-base` on a pull request that changes
        a file the base is built from: its path filter is held to the files
        the script lays over the base, read off the script's own words."""
        with open(WORKFLOW, encoding="utf-8") as f:
            doc = workflow_check.read(f.read())
        paths = [str(p) for p in doc["on"]["pull_request"]["paths"]]
        laid = self.laid()
        self.assertGreaterEqual(len(laid), 10)
        # The image's recipe is built into images alone, which the job
        # does not build (its FAMILIES): the pre-flight's to find.
        images = {"Dockerfile", ".dockerignore", "tools/image-cargo.sh"}
        self.assertLessEqual(images, set(laid))
        builds = [SCRIPT, os.path.join(os.path.dirname(SCRIPT), "env-check.sh"), os.path.relpath(WORKFLOW, REPO),
                  os.path.join("tools", "release-bins.sh")]
        for path in [f for f in laid if f not in images] + builds:
            self.assertTrue(any(matches(p, path) for p in paths),
                            f"{path} is laid over the night's base, or builds it, and no path of night-base.yml's "
                            f"pull_request names it: a change to it is built against the base by no job")
        for path in images:
            self.assertFalse(any(matches(p, path) for p in paths), path)
        self.assertTrue(matches("crates/fennec-bench/src/**", "crates/fennec-bench/src/bin/beir.rs"))
        self.assertFalse(matches("crates/*/examples/replica.rs", "crates/fennec-http/src/examples/replica.rs"))
        # No required check: a merge group never starts it.
        self.assertNotIn("merge_group", doc["on"])
        job = doc["jobs"]["base"]
        runs = "\n".join(str(step.get("run", "")) for step in job["steps"])
        self.assertIn("sh crates/fennec-bench/ycsb/run-ab.sh --build-base", runs)
        # The families it names, where a dispatch names none, run in no
        # image; and every tag is in the checkout, the release's among
        # them, for the script to export.
        families = next(str(step["env"]["FAMILIES"]) for step in job["steps"] if "FAMILIES" in step.get("env", {}))
        self.assertRegex(families, r"^\$\{\{ github\.event\.inputs\.families \|\| '[a-z ]+' \}\}$")
        default = families.split("'")[1].split()
        self.assertEqual(set(default) & {"ycsb", "roundtrip"}, set())
        self.assertIn("requests", default)
        self.assertEqual(str(job["steps"][0]["with"]["fetch-depth"]), "0")

    def job_step(self, asked="", **env):
        """night-base.yml's step that builds the base, its script as the
        workflow holds it, run as GitHub runs it -- a step that names no
        shell is `bash -e {0}`, with no pipefail but its own -- in the toy
        repository, the toy `gh` answering for GitHub: its status, what it
        printed and the summary it wrote."""
        with open(WORKFLOW, encoding="utf-8") as f:
            doc = workflow_check.read(f.read())
        job = doc["jobs"]["base"]
        step = next(s for s in job["steps"] if "--build-base" in str(s.get("run", "")))
        shells = {"": ["bash", "-e"], "bash": ["bash", "--noprofile", "--norc", "-eo", "pipefail"]}
        argv = shells[str(step.get("shell", ""))]
        # Nothing here stands in for a shell named above the step, an
        # expression pasted into the script, or a variable the step names
        # and this run does not give.
        self.assertNotIn("defaults", doc)
        self.assertNotIn("defaults", job)
        self.assertNotIn("${{", str(step["run"]))
        self.assertEqual(sorted(str(k) for k in step["env"]), ["ASKED", "FAMILIES", "GH_TOKEN", "WORK"])
        families = str(step["env"]["FAMILIES"]).split("'")[1]
        runner = os.path.join(self.t, "runner")
        os.makedirs(runner, exist_ok=True)
        script, summary = os.path.join(runner, "step.sh"), os.path.join(runner, "summary.md")
        with open(script, "w", encoding="utf-8") as f:
            f.write(str(step["run"]))
        if os.path.exists(summary):
            os.remove(summary)
        # No BASE but the step's own: the script's default is a release
        # the toy repository does not have.
        got = subprocess.run(
            [*argv, script], cwd=self.repo, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, timeout=600,
            env=self.env(BASE=None, FENNEC_BENCH_MACHINE=None, ASKED=asked, FAMILIES=families, GH_TOKEN="toy",
                         GITHUB_REPOSITORY="toy/night", RUNNER_TEMP=runner, GITHUB_STEP_SUMMARY=summary, **env))
        try:
            with open(summary, encoding="utf-8") as f:
                return got.returncode, got.stdout, f.read().splitlines()
        except FileNotFoundError:
            return got.returncode, got.stdout, []

    def test_the_jobs_step_ends_as_the_build_does_and_its_summary_says_what_failed(self):
        self.write("crates/fennec-bench/src/http.rs", "// the candidate's client\n")
        # The release named as a dispatch names it (the next test holds the
        # one release-bins.sh finds): `v0` is no X.Y.Z, which `latest` takes.
        status, out, summary = self.job_step("v0", TOY_CARGO_FAIL_AT="base:requests")
        # The script's status through the pipe to `tee`, whose own is 0.
        self.assertEqual(status, 2, out)
        self.assertEqual(out.splitlines()[-1], "night-ab: END: the base does not build under this tree's files")
        self.assertEqual((summary[0], summary[1], summary[-1]),
                         ("### The night's base, v0, under this tree's files", "```", "```"))
        # The compiler's error with the file and the line it names, the
        # release and the step under it, the files laid, the look, the end.
        at = summary.index("error[E0061]: this function takes 4 arguments but 3 arguments were supplied")
        self.assertEqual(summary[at + 1], "   --> crates/fennec-bench/src/bin/requests.rs:1:1")
        self.assertIn(f"  v0 ({self.base[:8]}) did not build: `cargo build --release --locked -p fennec-bench "
                      "--bin requests --bin beir` failed in ", summary[at + 2])
        self.assertIn("this tree's files over v0's tree there", summary[at + 3])
        self.assertEqual(summary[at + 4:at + 14], ["    " + path for path in self.laid()])
        self.assertRegex(summary[-4], r"^  MISSING  its binaries, .*: the lines above say what failed$")
        self.assertIn(f"the base alone: v0 ({self.base[:8]}) does not build under this tree's files", summary[-3])
        self.assertEqual(summary[-2], "night-ab: END: the base does not build under this tree's files")
        # Green once it builds, by the same script.
        status, out, summary = self.job_step("v0")
        self.assertEqual(status, 0, out)
        self.assertEqual(summary[-2], "night-ab: END: the base builds under this tree's files")
        self.assertEqual(len([line for line in summary if line.startswith("  ok  ")]), 3, summary)
        self.assertNotIn("MISSING", "\n".join(summary))

    def test_the_jobs_step_builds_compats_release_by_release_bins_or_the_one_a_dispatch_does(self):
        # A pull request names none: tools/release-bins.sh asks GitHub once
        # for the published releases and names the newest by version up to
        # this tree's, compat.yml's rule -- not the one GitHub's Latest is on.
        self.git("tag", "v0.0.0", "v0")
        listed = '[{"tagName": "%s", "isDraft": false, "isPrerelease": false}, ' \
                 '{"tagName": "v0.0.0", "isDraft": false, "isPrerelease": false, "isLatest": true}]'
        status, out, summary = self.job_step(TOY_GH_RELEASES=listed % "v0.0.2")
        self.assertEqual(status, 0, out)
        self.assertEqual(self.log("gh.log"), ["release list -R toy/night --exclude-drafts --exclude-pre-releases "
                                              "--limit 200 --json tagName,isDraft,isPrerelease"])
        # v0.0.2 is above this tree's version.
        self.assertIn(f"the base alone: v0.0.0 ({self.base[:8]}) builds under this tree's files", out)
        self.assertEqual(summary[0], "### The night's base, v0.0.0, under this tree's files")
        self.assertEqual(len(self.log("cargo.log")), 5)
        # A release's own commit is built against the release before it, as
        # compat.yml holds a release's tag to the one before.
        self.git("tag", "v0.0.1", "HEAD")
        status, out, summary = self.job_step(TOY_GH_RELEASES=listed % "v0.0.1")
        self.assertEqual(status, 0, out)
        self.assertIn(f"the base alone: v0.0.0 ({self.base[:8]}) builds under this tree's files", out)
        # A release published since is the one built, whatever GitHub's
        # Latest is on or the script's default names.
        self.write("crates/fennec-core/src/lib.rs", "// the engine after v0.0.1\n")
        self.commit("after the release")
        status, out, summary = self.job_step(TOY_GH_RELEASES=listed % "v0.0.1")
        self.assertEqual(status, 0, out)
        self.assertIn(f"the base alone: v0.0.1 ({self.cand[:8]}) builds under this tree's files", out)
        self.assertEqual(summary[0], "### The night's base, v0.0.1, under this tree's files")
        self.assertEqual(len(self.log("cargo.log")), 10)
        # A dispatch's release is taken as named, and GitHub not asked.
        asked = self.log("gh.log")
        status, out, summary = self.job_step("v0", TOY_GH_FAIL="1")
        self.assertEqual(status, 0, out)
        self.assertIn(f"the base alone: v0 ({self.base[:8]}) builds under this tree's files", out)
        self.assertEqual(self.log("gh.log"), asked)
        # A `gh` that fails fails the step: never read as no release, and
        # nothing built for it; nor is a list with no release up to the tree.
        built = self.log("cargo.log")
        status, out, summary = self.job_step(TOY_GH_FAIL="1")
        self.assertEqual((status, summary), (1, []), out)
        self.assertIn("gh could not list toy/night's releases", out)
        self.assertNotIn("night A/B", out)
        status, out, summary = self.job_step(TOY_GH_RELEASES="[]")
        self.assertEqual((status, summary), (1, []), out)
        self.assertIn("no published release up to this tree's version, 0.0.1", out)
        # And a name that is no release's tag is refused before the script.
        for name in ("main", "v0;true", "0.2.0"):
            status, out, summary = self.job_step(name)
            self.assertEqual((status, summary), (1, []), out)
            self.assertIn(f"\"{name}\" is not a release's tag", out)
        self.assertEqual(self.log("cargo.log"), built)

    def test_a_run_measures_pairs_in_turns_and_records_each_side_under_its_own_commit(self):
        families = "ycsb scale beir requests roundtrip replica"
        self.preflight(FAMILIES=families)
        status, out = self.night(FAMILIES=families)
        self.assertEqual(status, 0, out)
        self.assertEqual(out.splitlines()[-1], "night-ab: END: complete: every cell within its bar")
        units = ["ycsb-fennec", "ycsb-server", "ycsb-server-docker", "scale", "beir", "requests", "roundtrip",
                 "replica", "failover"]
        want, n = [], 0
        for unit in units:
            for _ in (1, 2):
                n += 1
                want += [(unit, side) for side in (("base", "cand") if n % 2 else ("cand", "base"))]
        self.assertEqual(self.turns(), want)
        b, c = self.base[:8], self.cand[:8]
        for family, cells in (("ycsb", 3), ("vector", 1), ("beir", 1), ("requests", 2), ("replication", 2)):
            cand, base = self.rows(family + ".tsv"), self.rows("base", family + ".tsv")
            self.assertEqual({(r[0], r[1], r[2]) for r in cand}, {(f"ab-{c}-cand-{i}", c, "m") for i in (1, 2)}, family)
            self.assertEqual({(r[0], r[1], r[2]) for r in base}, {(f"ab-{c}-base-{i}", b, "m") for i in (1, 2)}, family)
            self.assertEqual(len({r[5] for r in cand}), cells, family)
            self.assertEqual({r[5] for r in cand}, {r[5] for r in base}, family)
            self.assertEqual({r[4] for r in cand + base}, {family})
        # The base's own ycsb wrote the lines of before the schema: rows
        # all the same, under its side's run and commit.
        self.assertIn([f"ab-{c}-base-1", b, "m", self.rows("base", "ycsb.tsv")[0][3], "ycsb", "fennec:durable:A:1",
                       "ops_s", "1000"], self.rows("base", "ycsb.tsv"))
        self.assertIn("1010", [r[7] for r in self.rows("ycsb.tsv") if r[5] == "fennec:durable:A:1"])
        # Each side of a server's cell is that side's server, under the
        # candidate's build of the bench.
        log = self.log("bench.log")
        self.assertEqual({line.split(" ")[1] for line in log if line.startswith(("ycsb-server", "scale", "roundtrip"))},
                         {"own=cand"})
        self.assertEqual({(line.split(" ")[1], line.split(" ")[2]) for line in log
                          if line.startswith(("ycsb-fennec", "beir", "requests", "replica", "failover"))},
                         {("own=base", "measured=base"), ("own=cand", "measured=cand")})
        # One idle speed for every cell of both sides, and the wait for it
        # before each turn.
        self.assertEqual({line.split("--probe-base ")[1].split(" ")[0] for line in log if line.startswith("ycsb")}, {"1.000"})
        self.assertEqual(self.log("cool.log"), ["cool cool 1.000 600"] * len(want))
        # What a bench left in its directory went with it, and the
        # containers by the run's own names.
        self.assertEqual(os.listdir(os.path.join(self.work, "tmp")), [])
        docker = self.log("docker.log")
        removed = [line for line in docker if line.startswith("rm -f ab-") and not line.endswith("-df")]
        self.assertGreaterEqual(len(removed), 4)
        for line in removed:
            self.assertRegex(line, r"^rm -f (ab-\d+)-server \1-server-watch \1-server-look$")
        self.assertTrue(any(line.startswith("volume rm -f ab-") and line.endswith("-data") for line in docker))
        self.assertIn("rm -f fennecrt-server", docker)
        # The comparison the run ends with, over the rows it wrote.
        self.assertIn("12 cells judged, 12 within the bar, 0 past it, 0 missing a run", out)
        # Started again, it measures nothing: no pair is owed.
        status, out = self.night(FAMILIES=families)
        self.assertEqual(status, 0, out)
        self.assertEqual(self.turns(), want)
        self.assertEqual(out.count("nothing owed"), 18)
        self.assertEqual(out.count("night-ab: END"), 1)
        # Another run id owes every pair again: a mark is its run's.
        status, out = self.night(FAMILIES="beir", RUN="second-night", RUNS="1")
        self.assertEqual((status, self.turns()[len(want):]), (0, [("beir", "base"), ("beir", "cand")]), out)
        self.assertIn(["second-night-cand-1", c, "m"], [r[:3] for r in self.rows("beir.tsv")])

    def test_a_pair_one_side_of_which_failed_is_owed_whole_and_measured_again(self):
        self.preflight()
        status, out = self.night(TOY_FAIL="replica:cand")
        self.assertEqual(status, 3, out)
        self.assertIn("replica, run 1: owed, both sides", out)
        self.assertIn("the toy replica fails here", out)
        self.assertEqual(out.splitlines()[-1], "night-ab: END: 2 pairs owed")
        # Neither side's rows of the pairs that failed, the others' whole.
        cells = {(r[0].split("-")[2], r[0].split("-")[3], r[5].split(":")[0])
                 for r in self.rows("replication.tsv") + self.rows("base", "replication.tsv")}
        self.assertEqual(cells, {(side, run, "failover_kill") for side in ("base", "cand") for run in "12"})
        self.assertEqual(os.listdir(os.path.join(self.work, "tmp")), [])
        before = len(self.turns())
        status, out = self.night()
        self.assertEqual(status, 0, out)
        # Both sides of each owed pair, in the turns it had, and nothing else.
        self.assertEqual(self.turns()[before:], [("replica", "base"), ("replica", "cand"), ("replica", "cand"), ("replica", "base")])
        self.assertEqual(len(self.rows("replication.tsv")), 4)
        self.assertEqual(len(self.rows("base", "replication.tsv")), 4)

    def results(self, *path):
        return os.path.join(self.repo, "crates", "fennec-bench", "results", *path)

    def test_a_cell_past_the_bar_ends_the_run_with_1_and_the_table(self):
        self.preflight()
        # The base's runs beside an earlier candidate, on a slower night:
        # read into this night's median they would be the figure the
        # candidate is held to, and its cell within it.
        os.makedirs(self.results("base"))
        with open(self.results("base", "requests.tsv"), "w", encoding="utf-8") as f:
            f.write("run\tcommit\tmachine\tdate\tfamily\tcell\tmetric\tvalue\n" + "".join(
                f"ab-0a0b0c0d-base-{i}\t{self.base[:8]}\tm\t2026-01-01\trequests\thttp:get_by_id:1_client\tp50_us\t40\n"
                for i in (1, 2)))
        status, out = self.night(TOY_WORSE="requests")
        self.assertEqual(status, 1, out)
        self.assertRegex(out, r"requests +http:get_by_id:1_client +p50_us .* FAIL")
        self.assertIn(f"2 runs of {self.base[:8]} under base/ have no mate at {self.cand[:8]} and are not read", out)
        self.assertEqual(out.splitlines()[-1], "night-ab: END: complete: a cell past its bar, the table above")

    def test_a_unit_with_no_row_is_missing_beside_the_unit_it_shares_a_file_with(self):
        self.preflight()
        status, out = self.night()
        self.assertEqual(status, 0, out)
        # The failover's rows gone from both sides, the replica's left in
        # the file: every pair is marked, and the night is not whole.
        for path in (self.results("replication.tsv"), self.results("base", "replication.tsv")):
            with open(path, encoding="utf-8") as f:
                lines = f.read().splitlines(keepends=True)
            self.assertTrue(any("\tfailover_kill:" in line for line in lines))
            with open(path, "w", encoding="utf-8") as f:
                f.write("".join(line for line in lines if "\tfailover_kill:" not in line))
        status, out = self.night()
        self.assertEqual(status, 3, out)
        self.assertEqual(self.turns().count(("failover", "base")), 2)
        self.assertIn("MISSING: no cell of failover (replication.tsv) has 2 runs on both sides", out)
        self.assertNotIn("no cell of replica ", out)
        self.assertEqual(out.splitlines()[-1],
                         "night-ab: END: complete, but the comparison is missing runs, the table above")

    def test_stopped_in_a_unit_it_leaves_nothing_running_and_the_pair_owed(self):
        self.preflight()
        run = subprocess.Popen([SH, os.path.join(self.repo, SCRIPT)], env=self.env(TOY_HANG="replica:base"),
                               stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        self.addCleanup(run.kill)
        until = time.monotonic() + 120
        while not self.log("hang.pid"):
            self.assertIsNone(run.poll(), "the run ended before its unit hung")
            self.assertLess(time.monotonic(), until, "the unit never started")
            time.sleep(0.05)
        pids = [int(p) for p in self.log("hang.pid")[0].split()]
        run.send_signal(signal.SIGTERM)
        out, _ = run.communicate(timeout=120)
        self.assertEqual(run.returncode, 130, out)
        self.assertTrue(out.splitlines()[-1].startswith("night-ab: END: stopped by a signal"), out)
        # The bench and what it started, not only the shell that ran it.
        self.assertTrue(all(self.gone(p) for p in pids), pids)
        self.assertEqual(os.listdir(os.path.join(self.work, "tmp")), [])
        self.assertEqual(self.rows("replication.tsv") + self.rows("base", "replication.tsv"), [])
        marks = os.path.join(self.work, "done", f"ab-{self.cand[:8]}.{self.base[:8]}.{self.cand[:8]}")
        self.assertEqual(sorted(os.listdir(marks)), ["requests.1", "requests.2"])

    def test_a_unit_that_prints_nothing_is_stopped_as_the_environments_failure(self):
        self.preflight()
        status, out = self.night(TOY_HANG="requests:cand", SILENT="2", ENV_EVERY="2", FAMILIES="requests")
        self.assertEqual(status, 3, out)
        self.assertIn("stopped as hung", out)
        self.assertTrue(out.splitlines()[-1].startswith("night-ab: END: the environment's failure, pairs owed"), out)
        self.assertTrue(all(self.gone(int(p)) for p in self.log("hang.pid")[0].split()))
        self.assertEqual(self.rows("requests.tsv") + self.rows("base", "requests.tsv"), [])

    def test_a_dry_run_is_tiny_one_run_a_side_and_writes_no_row_of_the_trees(self):
        families = "ycsb scale beir requests roundtrip replica"
        self.preflight(FAMILIES=families)
        # RESULTS names the tree's all the same: a dry run reads it not.
        settings = {"FAMILIES": families, "RUNS": None, "YCSB_RECORDS": None, "SCALE_ROWS": None, "QUIET_LOAD": None,
                    "RESULTS": os.path.join(self.repo, "crates", "fennec-bench", "results")}
        status, out = self.night("--dry", **settings)
        self.assertEqual(status, 0, out)
        self.assertEqual(out.splitlines()[-1], "night-ab: END: the dry run is whole")
        self.assertEqual(len(self.turns()), 18)
        self.assertFalse(os.path.exists(os.path.join(self.repo, "crates", "fennec-bench", "results")))
        dry = os.path.join(self.work, "dry", "results")
        self.assertEqual(sorted(os.listdir(dry)), ["base", "beir.tsv", "replication.tsv", "requests.tsv", "vector.tsv", "ycsb.tsv"])
        with open(os.path.join(dry, "base", "ycsb.tsv"), encoding="utf-8") as f:
            self.assertEqual({line.split("\t")[0] for line in f.read().splitlines()[1:]}, {f"dry-{self.cand[:8]}-base-1"})
        log = "\n".join(self.log("bench.log"))
        self.assertIn("--records 20000 --seconds 3 --warmup 1 --threads 1,4 --workloads ACE", log)
        self.assertIn("args=20000 32 --only fennec", log)
        self.assertIn("--records 5000 --ops 1000", log)
        # The full night's pairs are all still owed, and a dry run again
        # is whole again.
        self.assertFalse(os.path.exists(os.path.join(self.work, "done")))
        settings["FAMILIES"] = "requests"
        status, out = self.night("--dry", **settings)
        self.assertEqual((status, len(self.turns())), (0, 20), out)
        self.assertEqual(sorted(os.listdir(dry)), ["base", "requests.tsv"])

    def test_no_label_for_the_rows_machine_is_refused_before_anything_starts(self):
        # Unset, empty, not a label, or the host's own name as `hostname -s`
        # or `hostname` prints it (a Mac's `<host>.local`): a run and a dry
        # run refuse at once, nothing made under WORK and nothing built; a
        # run for the tree's results, a label MACHINES does not list too.
        host = subprocess.run(["hostname", "-s"], capture_output=True, text=True).stdout.strip()
        full = subprocess.run(["hostname"], capture_output=True, text=True).stdout.strip()
        unlisted = "'m2' is no label site/build.py's MACHINES lists (m), and crates/fennec-bench/results is the tree's results"
        for mode in ((), ("--dry",)):
            cases = [(None, "is not set"), ("", "is not set"), ("m 1", "holds more than letters, digits, '.', '_' and '-'"),
                     (host.upper(), "is this host's name"), (full, "is this host's name")]
            for machine, why in cases + ([] if mode else [("m2", unlisted)]):
                status, out = self.night(*mode, FENNEC_BENCH_MACHINE=machine)
                self.assertEqual(status, 2, out)
                self.assertIn(f"{why}: set it to a name for the hardware, as results/ycsb.tsv's m1-air", out)
                self.assertTrue(out.rstrip().endswith("nothing was started"), out)
                self.assertFalse(os.path.exists(self.work), out)
                self.assertEqual(os.listdir(os.path.join(self.t, "tmp")), [], out)
                self.assertEqual((self.log("cargo.log"), self.log("bench.log")), ([], []))
        # The pre-flight makes everything all the same and says it last.
        status, out = self.night("--preflight", FENNEC_BENCH_MACHINE=None)
        self.assertEqual(status, 2, out)
        self.assertIn("MISSING  the label every row names the machine by, FENNEC_BENCH_MACHINE=: "
                      "FENNEC_BENCH_MACHINE is not set: set it to a name for the hardware", out)
        self.assertEqual(out.count("MISSING"), 1, out)
        self.assertIn("ok       the label every row names the machine by, FENNEC_BENCH_MACHINE=m", self.preflight())

    def test_refused_before_anything_starts(self):
        # No pre-flight: nothing to run.
        status, out = self.night()
        self.assertEqual(status, 2, out)
        self.assertIn("MISSING  the export of v0", out)
        self.assertIn("the pre-flight failed: nothing was started", out)
        self.assertEqual(out.splitlines()[-1], "night-ab: END: refused: the pre-flight failed, nothing was started")
        self.assertEqual((self.log("cargo.log"), self.log("bench.log")), ([], []))
        self.preflight()
        # The harness changed since: both sides' binaries are another's.
        self.write("crates/fennec-bench/src/bin/requests.rs", "// measured another way\n")
        status, out = self.night()
        self.assertEqual(status, 2, out)
        self.assertEqual(out.count("MISSING  its binaries"), 2, out)
        self.assertIn("built from another commit, compiler or harness", out)
        # The candidate moved: its export is another commit's, the base's
        # still its own.
        self.preflight()
        self.write("crates/fennec-core/src/lib.rs", "// one commit on\n")
        self.commit("the candidate, one commit on")
        status, out = self.night()
        self.assertEqual(status, 2, out)
        self.assertEqual(out.count("MISSING"), 2, out)
        self.assertIn("ok       the export of v0", out)
        self.assertEqual(self.log("bench.log"), [])
        builds = len(self.log("cargo.log"))
        self.preflight()
        self.assertEqual({line.split("|")[0] for line in self.log("cargo.log")[builds:]}, {"cand"})

    def test_an_image_of_another_commit_or_recipe_is_refused(self):
        self.preflight(FAMILIES="ycsb")
        tag = os.path.join(self.toy, "docker", "tags", f"fennecdb-ab:{self.base[:8]}")
        with open(tag, encoding="utf-8") as f:
            mine = f.read()
        with open(tag, "w", encoding="utf-8") as f:
            f.write(mine.replace(self.base, self.cand))
        status, out = self.night(FAMILIES="ycsb")
        self.assertEqual(status, 2, out)
        self.assertIn(f"fennecdb-ab:{self.base[:8]} is labelled for {self.cand}, not {self.base}", out)
        with open(tag, "w", encoding="utf-8") as f:
            f.write(mine.replace("com.fennecdb.built=", "com.fennecdb.built=1.0.0-"))
        status, out = self.night(FAMILIES="ycsb")
        self.assertEqual(status, 2, out)
        self.assertIn("was built by another compiler or recipe", out)
        # One built before its side's user was put back -- the base's
        # server as root -- is no image of this night's either.
        self.assertIn("-user-65534:65534", mine)
        with open(tag, "w", encoding="utf-8") as f:
            f.write(mine.replace("-user-65534:65534", ""))
        status, out = self.night(FAMILIES="ycsb")
        self.assertEqual(status, 2, out)
        self.assertIn("or for another user", out)
        self.assertEqual(self.log("bench.log"), [])

    def test_a_dataset_of_other_bytes_is_not_unpacked(self):
        status, out = self.night("--preflight", FAMILIES="beir", BEIR_SHA256="0" * 64)
        self.assertEqual(status, 2, out)
        self.assertIn(f"scifact.zip is {self.dataset}, not the {'0' * 64} this script holds it to: not unpacked", out)
        self.assertIn("MISSING  BEIR's scifact", out)
        self.assertFalse(os.path.exists(os.path.join(self.work, "beir", "scifact")))
        self.assertEqual(out.splitlines()[-1], "night-ab: END: the pre-flight is not whole")

    def test_a_build_that_fails_is_said_and_nothing_of_it_counts(self):
        status, out = self.night("--preflight", TOY_CARGO_FAIL="base")
        self.assertEqual(status, 2, out)
        self.assertIn("MISSING  its binaries", out)
        self.assertFalse(os.path.exists(os.path.join(self.work, "base", ".ab-built")))


if __name__ == "__main__":
    if sys.argv[1:] == ["--golden"]:
        with open(GOLDEN, "w", encoding="utf-8") as golden:
            golden.write(plan())
        print(f"wrote {os.path.relpath(GOLDEN, REPO)}")
    else:
        unittest.main()
