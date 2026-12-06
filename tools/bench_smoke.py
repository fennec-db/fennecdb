#!/usr/bin/env python3
"""`make bench-smoke`: every make target behind a figure the site publishes
(benchmarks.html#reproduce, and `open-bench`), run at a size of seconds, so
that a target that stopped building or running is found the day it does,
not the night a release is measured (docs/design/benchmarks.md#the-smoke-run).

    make bench-smoke                      # every group
    make bench-smoke SMOKE=in-process     # a group: in-process, server, ycsb, wasm
    make bench-smoke SMOKE="beir sweep"   # steps by their target's name
    python3 tools/bench_smoke.py --list

Each step is the target itself, `make <target>` with the variables that
shrink it (a size the Makefile or the bench reads, its default the published
figure's), and holds:

  - its exit status 0, and no panic in what it printed;
  - the results lines it writes, where it writes some (`RECORD=`, `ycsb
    --out`): in the one schema (tools/bench_record.py), of this run, the
    cells it should have measured among them -- the other system's too where
    it compares against one -- and none marked failed, into a directory of
    its own (`--out`, target/bench-smoke unless given), never the committed
    results;
  - `ycsb --verify`'s verdicts: every cell checked, no mismatch;
  - a line its output must hold, where a side it measures is skipped
    without a word otherwise (PostgreSQL's arm, when nothing answers), or
    where its recipe's loop returns only the last turn's status
    (`quant-bench`'s three modes, each to its last line).

No time is held: a runner is shared, and a figure measured small is no
figure. What each step took is printed, and written to <out>/steps.tsv.

The `server` and `ycsb` groups need Docker: the systems compared against run
in containers by the images their recipes name -- `make pgvector-up`'s by
its digest; ycsb's `postgres:17`, `mongo:8` and `redis:7` and roundtrip's
`postgres:17` and strace's `alpine:3` by the tags their published recipes
name, ycsb printing the version each one met -- and the `server` group's
PostgreSQL is `make pgvector-up`'s, started here unless it is running
already and then removed only if it was started here. Every port is one the
system picks, never a fixed one a runner's other sockets may hold
(docs/design/conventions.md#ports): PostgreSQL's here (`PG_PORT=0`), handed
to each bench by its target as Docker published it (`BENCH_PG`), the
benches' servers' and containers' by each bench. Each step runs in a
process group of its own, which a stop of this script stops whole; a bench
killed so runs no `Drop`, so the containers it starts (`containers`) are
removed by name after a step that did not end 0.
"""
import argparse
import os
import re
import shutil
import signal
import subprocess
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.dirname(HERE)
sys.path.insert(0, HERE)
import bench_record  # noqa: E402

SYNTHETIC = "crates/fennec-bench/beir/synthetic"
GROUPS = ("in-process", "server", "ycsb", "wasm")
PANIC = r"panicked at"
# A mode of `quant`, whole: its build line, a line a beam, the filtered set's.
QUANT_MODE = r"(?m)^%s +build .*\n(?: +ef .*\n){3} +g = one of "
OPEN_FILE = "open-5000.fennec"
# `browser-speed`'s cells, each of which every browser it runs must record.
BROWSERS = ("chrome", "firefox")
BROWSER_CELLS = ("build", "near", "filter", "match", "json", "put", "put_json",
                 "image_idb", "image_opfs", "restore_idb", "restore_opfs")


class Step:
    """`make <target> <vars>` in a group, and what its run must leave.

    `records`: the families it appends to under `RECORD`, each with the
    patterns some cell of this run must match; `rows`/`verify`: the files
    `ycsb` writes itself; `expect`: patterns its output must hold;
    `env`: variables a bench reads itself; `pg`: needs `make pgvector-up`'s
    PostgreSQL; `containers`: the names, and their volumes', of what the
    bench starts in Docker and removes itself only as it ends."""

    def __init__(self, target, group, args=(), env=None, records=None, rows=None,
                 verify=None, expect=(), pg=False, containers=()):
        self.target, self.group, self.args = target, group, list(args)
        self.env = env or {}
        self.records = records or {}
        self.rows, self.verify = rows, verify
        self.expect = list(expect)
        self.pg = pg
        self.containers = list(containers)

    @property
    def run(self):
        return "smoke-" + self.target


def steps(out):
    """Every step, at its smoke size. `out` is the run's directory."""
    results = os.path.join(out, "results")
    return [
        # In process: the engine and SQLite beside it, no network.
        Step("concurrency-bench", "in-process"),
        Step("growth-bench", "in-process",
             ["GROWTH_UNIQUE=20000", "GROWTH_TEXT=5000", "GROWTH_VECTORS=2000",
              "GROWTH_VECTORS_768=1000"]),
        Step("search-bench", "in-process", ["SEARCH_ROWS=2000"]),
        Step("fuzzy-bench", "in-process", ["FUZZY_ROWS=2000", "BEIR=" + SYNTHETIC]),
        # The committed synthetic dataset, its dense and sparse vectors
        # beside it: every way of ranking is run, BM25's to SPLADE's fuse.
        Step("beir", "in-process", ["BEIR=" + SYNTHETIC],
             records={"beir": [r"^synthetic:load$", r"^synthetic:match_bm25",
                               r"^synthetic:near_the_graph", r"^synthetic:near_sparse"]}),
        Step("bench", "in-process", ["BENCH_ROWS=2000", "BENCH_DIM=32"]),
        Step("sweep", "in-process", ["SWEEP_ROWS=2000", "SWEEP_DIM=32"]),
        # Its recipe's loop returns the last mode's status alone: each mode
        # must have printed its build, its three beams and its filtered line.
        Step("quant-bench", "in-process", ["QUANT_ROWS=4000", "QUANT_DIM=64"],
             expect=[QUANT_MODE % m for m in ("none", "int8", "bit")]),
        Step("memory", "in-process", ["MEMORY_ROWS=2000", "MEMORY_DIM=32"]),
        Step("open-bench", "in-process",
             ["OPEN_ROWS=5000", "OPEN_FILE=" + os.path.join(out, OPEN_FILE)]),
        Step("small", "in-process"),
        # fennec-server over HTTP, PostgreSQL + pgvector in Docker beside it.
        Step("recon-bench", "server", env={"FENNECBENCH_TRANSFERS": "5000"}),
        Step("requests-bench", "server", pg=True,
             records={"requests": [r"^http:", r"^pg_extended:", r"^pg_simple:"]}),
        Step("load-bench", "server", env={"FENNECBENCH_ROWS": "2000"}, pg=True,
             expect=[r"PostgreSQL, COPY"]),
        Step("compare", "server", ["COMPARE_ROWS=2000", "COMPARE_DIM=32"], pg=True,
             expect=[r"PostgreSQL on disk"]),
        Step("scale-bench", "server",
             ["SCALE_ROWS=2000", "SCALE_DIM=32",
              "SCALE_ARGS=--queries 50 --copy-rows 1000 --http-rows 500"], pg=True,
             records={"vector": [r"^scale_2k_32:fennec-server", r"^scale_2k_32:pgvector"]}),
        Step("roundtrip-bench", "server", ["RT_ARGS=--records 2000 --ops 200"],
             records={"requests": [r"^fennec-server-(native|mac):",
                                   r"^fennec-server-docker:", r"^postgres-docker:"]},
             containers=["fennecrt-server", "fennecrt-pg", "fennecrt-strace"]),
        # YCSB against SQLite in process and PostgreSQL, MongoDB and Redis
        # in containers, every answer checked. No cooling: a probe base no
        # run is slower than, no gaps.
        Step("ycsb", "ycsb",
             ["YCSB_ARGS=--records 2000 --seconds 1 --warmup 0 --threads 1,4"
              " --systems fennec,sqlite,server,pg,mongo,redis --run-id smoke-ycsb"
              " --probe-base 1000000 --gap 0 --turn-gap 0"
              " --out " + os.path.join(results, "ycsb.tsv") +
              " --verify " + os.path.join(out, "verify.tsv")],
             rows=("ycsb", [r"^fennec:", r"^sqlite:", r"^server:", r"^pg:", r"^mongo:",
                            r"^redis:"]),
             verify=os.path.join(out, "verify.tsv"),
             containers=["fennecycsb-pg", "fennecycsb-mongo", "fennecycsb-redis"]),
        # The browser module: its sizes, where its bytes go, its speed.
        Step("wasm-sizes", "wasm", ["ONLY=geo"], expect=[r"`geo`"]),
        Step("size-report", "wasm"),
        Step("wasm-speed", "wasm"),
        Step("wasm-exact-speed", "wasm", env={"ROWS": "1000"}),
        # The same work in real browsers, and a small image kept and
        # restored, every cell once in headless Chrome and Firefox: each
        # browser's every cell recorded, none failed.
        Step("browser-speed", "wasm", ["SHORT=1"],
             records={"browser": [rf"^{b}_[\d.]+:{op}:" for b in BROWSERS for op in BROWSER_CELLS]}),
    ]


# ------------------------------------------------------------------ checks

def check_records(path, run, patterns):
    """What a step appended to `path` under `run`: rows in the schema, a
    cell matching each of `patterns`, none failed. The problems, [] if none."""
    if not os.path.exists(path):
        return [f"{os.path.relpath(path, REPO)}: not written"]
    try:
        # bench_record's reader: the header, the fields, each value a
        # finite number; it exits naming what is wrong.
        bench_record.rows(path)
    except SystemExit as e:
        return [str(e)]
    with open(path, encoding="utf-8") as f:
        lines = [line.split("\t") for line in f.read().splitlines()[1:]]
    mine = [f for f in lines if f[0] == run]
    if not mine:
        return [f"{os.path.basename(path)}: no line of the run {run}"]
    problems = []
    for p in patterns:
        if not any(re.search(p, f[5]) for f in mine):
            problems.append(f"{os.path.basename(path)}: no cell of {run} matches {p}")
    for f in mine:
        if f[6] in ("failed", "env_failed") and float(f[7]) != 0:
            problems.append(f"{os.path.basename(path)}: {f[5]} {f[6]}")
    return problems


def check_verify(path):
    """`ycsb --verify`'s verdicts: some, and no mismatch among them."""
    if not os.path.exists(path):
        return [f"{path}: no verdict written"]
    with open(path, encoding="utf-8") as f:
        text = f.read().splitlines()
    head = text[0].split("\t") if text else []
    if "mismatches" not in head:
        return [f"{path}: no mismatches column"]
    at = head.index("mismatches")
    rows = [line.split("\t") for line in text[1:] if line]
    if not rows:
        return [f"{path}: no cell verified"]
    return [f"{path}: {' '.join(r[1:5])}: {r[at]} mismatches"
            for r in rows if len(r) != len(head) or r[at] != "0"]


def check_output(text, expect):
    """A panic is a failure wherever it was caught; each of `expect` must be
    there."""
    problems = [f"printed a panic: {m.group(0)}..." for m in
                re.finditer(PANIC + r".{0,120}", text)][:3]
    problems += [f"printed nothing matching {p}" for p in expect if not re.search(p, text)]
    return problems


# --------------------------------------------------------------------- run

class Runner:
    def __init__(self, make, out, docker="docker"):
        self.make, self.out, self.docker = make, out, docker
        self.child = None
        self.pg_ours = False

    def stop(self, *_):
        """Stops the step running, its whole process group."""
        child, self.child = self.child, None
        if child and child.poll() is None:
            try:
                os.killpg(child.pid, signal.SIGTERM)
                child.wait(15)
            except (ProcessLookupError, subprocess.TimeoutExpired):
                try:
                    os.killpg(child.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass

    def call(self, args, env=None, log=None):
        """Runs `args` in a process group of its own, its output echoed and
        kept in `log`; its status and output."""
        # Its own handle: `stop` lets go of `self.child` from a signal's
        # handler or another thread while this still reads.
        child = self.child = subprocess.Popen(args, cwd=REPO, env=dict(os.environ, **(env or {})),
                                              stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                              start_new_session=True)
        kept = []
        with open(log or os.devnull, "w", encoding="utf-8") as f:
            for raw in child.stdout:
                line = raw.decode("utf-8", "replace")
                sys.stdout.write(line)
                sys.stdout.flush()
                f.write(line)
                kept.append(line)
        status = child.wait()
        if self.child is child:
            self.child = None
        return status, "".join(kept)

    def remove(self, names):
        """A bench removes its containers in `Drop`, which a kill -- this
        script's stop -- or a `process::exit` never runs: left, they hold
        memory, ports and volumes until the bench's next run. By name, as
        the bench names them, never by a prefix another run's may share."""
        if not names:
            return
        for what in (["rm", "-f", "-v"], ["volume", "rm", "-f"]):
            try:
                subprocess.run([self.docker, *what, *names], cwd=REPO,
                               stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            except OSError:
                return  # no docker here: the step had none to start either

    def pg_up(self):
        """`make pgvector-up`'s PostgreSQL: the one running, or started."""
        running = subprocess.run(["docker", "ps", "-q", "-f", "name=^fennecbench-pg$"],
                                 capture_output=True, text=True)
        if running.returncode != 0:
            return [f"docker: {running.stderr.strip()}"]
        if running.stdout.strip():
            print("== PostgreSQL: the fennecbench-pg running already")
            return []
        # A port Docker picks: the recipe prints it, and each bench's target
        # reads it back.
        status, _ = self.call([self.make, "-s", "pgvector-up", "PG_PORT=0"])
        if status != 0:
            return [f"make pgvector-up ended with {status}"]
        self.pg_ours = True
        return []

    def pg_down(self):
        if self.pg_ours:
            self.call([self.make, "-s", "pgvector-down"])
            self.pg_ours = False

    def step(self, s):
        results = os.path.join(self.out, "results")
        args = [self.make, s.target] + s.args
        if s.records:
            args += ["RECORD=" + s.run, "RECORD_DIR=" + results]
        env = dict(s.env, FENNEC_BENCH_MACHINE="smoke")
        shown = " ".join(f"{k}={v}" for k, v in s.env.items())
        print(f"\n== {s.target}: {(shown + ' ') if shown else ''}{' '.join(args)}", flush=True)
        began = time.monotonic()
        status = None
        try:
            status, text = self.call(args, env, os.path.join(self.out, s.target + ".log"))
        finally:
            if status != 0:
                self.remove(s.containers)
        took = time.monotonic() - began
        problems = [] if status == 0 else [f"ended with {status}"]
        problems += check_output(text, s.expect)
        for family, patterns in s.records.items():
            problems += check_records(os.path.join(results, family + ".tsv"), s.run, patterns)
        if s.rows:
            family, patterns = s.rows
            problems += check_records(os.path.join(results, family + ".tsv"), s.run, patterns)
        if s.verify:
            problems += check_verify(s.verify)
        return took, problems


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("only", nargs="*", help="groups or targets; every step unless given")
    ap.add_argument("--out", default=os.path.join(REPO, "target", "bench-smoke"),
                    help="the run's directory: logs, results, files")
    ap.add_argument("--make", default=os.environ.get("MAKE") or "make")
    ap.add_argument("--list", action="store_true", help="the steps, a line each")
    args = ap.parse_args(argv)
    out = os.path.abspath(args.out)
    every = steps(out)
    if args.list:
        for s in every:
            print(f"{s.group}\t{s.target}\t{' '.join(s.args)}")
        return 0
    names = {s.target for s in every}
    unknown = [o for o in args.only if o not in GROUPS and o not in names]
    if unknown:
        sys.exit(f"no group or step {' '.join(unknown)} (groups: {' '.join(GROUPS)})")
    chosen = [s for s in every if not args.only or s.group in args.only or s.target in args.only]
    # The run's own directory: what an earlier run left in it would pass
    # for this one's lines.
    for d in ("results",):
        shutil.rmtree(os.path.join(out, d), ignore_errors=True)
    for f in ("verify.tsv", "steps.tsv", OPEN_FILE):
        if os.path.exists(os.path.join(out, f)):
            os.remove(os.path.join(out, f))
    os.makedirs(os.path.join(out, "results"), exist_ok=True)

    runner = Runner(args.make, out)

    def stopped(sig, _):
        runner.stop()
        runner.pg_down()
        sys.exit(128 + sig)

    for sig in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP):
        signal.signal(sig, stopped)
    failed = []
    table = []
    try:
        for s in chosen:
            if s.pg and not runner.pg_ours:
                problems = runner.pg_up()
                if problems:
                    failed.append((s.target, problems))
                    table.append((s.target, 0.0, "failed"))
                    continue
            took, problems = runner.step(s)
            table.append((s.target, took, "failed" if problems else "ok"))
            if problems:
                failed.append((s.target, problems))
    finally:
        runner.stop()
        runner.pg_down()
    with open(os.path.join(out, "steps.tsv"), "w", encoding="utf-8") as f:
        f.write("target\tseconds\tverdict\n")
        f.writelines(f"{t}\t{took:.0f}\t{v}\n" for t, took, v in table)
    print("\n== bench smoke: what each step took (no time is held)")
    for t, took, v in table:
        print(f"  {t:<20} {took:>6.0f} s  {v}")
    for t, problems in failed:
        for p in problems:
            print(f"FAILED {t}: {p}", file=sys.stderr)
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
