#!/usr/bin/env python3
"""Appends measured values to a family's results file, in the schema every
bench shares (crates/fennec-bench/results/<family>.tsv: run, commit,
machine, date, family, cell, metric, value, a line a value), which
site/build.py takes the medians of and holds the site's figures to.

    tools/bench_record.py requests --run n1 --cell 'docker:read' \\
        round_trip_us=288 inside_us=23
    tools/bench_record.py --run n1 -- ./target/release/requests
    tools/bench_record.py --run n1 --lines requests.lines
    tools/bench_record.py --run n1 --rows cells.tsv
    tools/bench_record.py ycsb --run n1 --wide ycsb-wide.tsv

A bench target's figures come here rather than being copied by hand into a
page. The first form names them; the second runs a bench with
`FENNECBENCH_RECORD` naming a file and appends the lines it wrote there --
family, cell, metric, value, each value as measured and not as printed
(crates/fennec-bench/src/record.rs) -- and nothing where the command failed
or wrote none: `make requests-bench RECORD=n1` and the other targets that
take RECORD run their bench so. `--lines` appends such a file written
before; `--rows` rows already in the schema (`ycsb --out`'s), their run,
commit, machine and date replaced by this call's; `--wide` the wide lines
`ycsb` wrote before the schema (v0.2.0's: a line a cell, a column a metric),
as `ycsb` itself turns them into rows.

The commit is the tree's HEAD (`-dirty` with uncommitted changes), the
machine `FENNEC_BENCH_MACHINE`, a label for the hardware (`m1-air`), which
the tree's results take alone -- site/build.py's MACHINES lists them -- and
another directory falls back to the host's name for; `--commit`,
`--machine` and `--date` override them -- a build from an export of
another commit has no checkout to ask. `--results` names another directory than the tree's (a
dry run's), and `--base` its `base/`: the rows of the release a candidate
was measured beside, which no page's median reads
(docs/design/benchmarks.md#the-night). A file is only appended to: a run
measured again is a new run id, a replaced one is named in superseded.tsv.
"""
import argparse
import ast
import datetime
import math
import os
import signal
import socket
import subprocess
import sys
import tempfile

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
RESULTS = os.path.join(REPO, "crates", "fennec-bench", "results")
COLUMNS = ("run", "commit", "machine", "date", "family", "cell", "metric", "value")
# What is no family: the files and the directory beside the families'.
RESERVED = ("superseded", "base")


def machines():
    """The labels site/build.py's MACHINES lists, read off its text without
    running it: what a line for the tree's results may name its machine by,
    here and in the scripts that append there (ycsb/env-check.sh's
    `env_machine` asks this). None read, none is listed."""
    try:
        with open(os.path.join(REPO, "site", "build.py"), encoding="utf-8") as f:
            tree = ast.parse(f.read())
    except (OSError, SyntaxError):
        return set()
    for node in tree.body:
        if isinstance(node, ast.Assign) and any(isinstance(t, ast.Name) and t.id == "MACHINES" for t in node.targets):
            return set(ast.literal_eval(node.value))
    return set()


def commit():
    def git(*args):
        return subprocess.run(("git", "-C", REPO) + args, capture_output=True, text=True).stdout.strip()
    sha = git("rev-parse", "--short=8", "HEAD")
    return sha + ("-dirty" if git("status", "--porcelain", "--untracked-files=no") else "")


def read(path):
    """A file's lines."""
    try:
        with open(path, encoding="utf-8") as f:
            return f.read().splitlines()
    except OSError as e:
        sys.exit(f"{path}: {e.strerror}")


def number(what, value):
    """`value` as it was written, once it is a number a median can take."""
    try:
        ok = math.isfinite(float(value))
    except ValueError:
        ok = False
    if not ok:
        sys.exit(f"{what}: {value!r} is not a number")
    return value


def named(args):
    """The first form's values: `metric=value` of one cell."""
    if not args.family or not args.cell:
        sys.exit("values on the command line need a family and --cell")
    out = []
    for item in args.values:
        metric, sep, value = item.partition("=")
        if not sep:
            sys.exit(f"{item!r} is not metric=value")
        out.append((args.family, args.cell, metric, number(metric, value)))
    return out


def lines(path, family=None):
    """What a bench wrote for `FENNECBENCH_RECORD`: family, cell, metric,
    value, a tab between."""
    out = []
    for n, line in enumerate(read(path), 1):
        fields = line.split("\t")
        if len(fields) != 4:
            sys.exit(f"{path}:{n}: not family, cell, metric, value: {line!r}")
        if family and fields[0] != family:
            sys.exit(f"{path}:{n}: a line of {fields[0]}, not of {family}")
        out.append((fields[0], fields[1], fields[2], number(f"{path}:{n}", fields[3])))
    return out


def rows(path, family=None):
    """Rows already in the schema, their family, cell, metric and value."""
    text = read(path)
    if not text or tuple(text[0].split("\t")) != COLUMNS:
        sys.exit(f"{path}: the first line is not {' '.join(COLUMNS)}")
    out = []
    for n, line in enumerate(text[1:], 2):
        fields = line.split("\t")
        if len(fields) != len(COLUMNS):
            sys.exit(f"{path}:{n}: not {len(COLUMNS)} fields: {line!r}")
        if family and fields[4] != family:
            sys.exit(f"{path}:{n}: a row of {fields[4]}, not of {family}")
        out.append((fields[4], fields[5], fields[6], number(f"{path}:{n}", fields[7])))
    return out


def wide(path, family):
    """`ycsb`'s lines of before the schema, as its `append` reads them: the
    cell is `<system>:<mode>:<workload>:<threads>`, each column after the
    thread count a metric, an empty one left out."""
    if not family:
        sys.exit("--wide needs the family its lines are of")
    text = read(path)
    head = text[0].split("\t") if text else []
    if head[:5] != ["run", "system", "mode", "workload", "threads"]:
        sys.exit(f"{path}: the first line is not ycsb's wide header")
    out = []
    for n, line in enumerate(text[1:], 2):
        fields = line.split("\t")
        if len(fields) < 6:
            sys.exit(f"{path}:{n}: no value after the cell: {line!r}")
        cell = ":".join(fields[1:5])
        for name, value in list(zip(head, fields))[5:]:
            if value != "":
                out.append((family, cell, name, number(f"{path}:{n} {name}", value)))
    return out


def ran(command):
    """What `command` wrote for `FENNECBENCH_RECORD`. A command that failed
    recorded nothing, whatever it wrote before it did: its status is this
    call's."""
    with tempfile.TemporaryDirectory(prefix="bench-record.") as d:
        path = os.path.join(d, "lines")
        try:
            child = subprocess.Popen(command, env=dict(os.environ, FENNECBENCH_RECORD=path))
        except OSError as e:
            sys.exit(f"{command[0]}: {e}")
        # A stop of this call is the bench's too: it would go on measuring.
        for sig in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP):
            signal.signal(sig, lambda s, _: child.send_signal(s))
        status = child.wait()
        if status != 0:
            print(f"{command[0]} ended with {status}: nothing recorded", file=sys.stderr)
            sys.exit(status if 0 < status < 126 else 1)
        out = lines(path) if os.path.exists(path) else []
    if not out:
        sys.exit(f"{command[0]} recorded nothing: FENNECBENCH_RECORD is read by the benches of a "
                 "tree with crates/fennec-bench/src/record.rs")
    return out


def main(argv=None):
    argv = sys.argv[1:] if argv is None else argv
    command = None
    if "--" in argv:
        at = argv.index("--")
        argv, command = argv[:at], argv[at + 1:]
        if not command:
            sys.exit("no command after --")
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("family", nargs="?", help="the file's name: results/<family>.tsv")
    ap.add_argument("--run", required=True, help="a run id, new for each measurement")
    ap.add_argument("--cell", help="what was measured, colon-separated parts")
    ap.add_argument("--lines", help="a file of family, cell, metric, value lines a bench wrote")
    ap.add_argument("--rows", help="a file of rows in the schema, stamped again with this run")
    ap.add_argument("--wide", help="a file of ycsb's wide lines of before the schema")
    ap.add_argument("--results", default=RESULTS, help="the results directory, the tree's unless given")
    ap.add_argument("--base", action="store_true",
                    help="the rows of the release a candidate is measured beside: <results>/base/")
    ap.add_argument("--commit", help="the commit measured, where it is not this tree's HEAD")
    ap.add_argument("--machine", default=os.environ.get("FENNEC_BENCH_MACHINE") or None,
                    help="a label for the hardware, FENNEC_BENCH_MACHINE's unless given")
    ap.add_argument("--date", default=datetime.datetime.now(datetime.timezone.utc).date().isoformat())
    ap.add_argument("values", nargs="*", metavar="metric=value")
    args = ap.parse_args(argv)
    trees = os.path.realpath(args.results) == os.path.realpath(RESULTS)
    if args.machine is None:
        # The host's name is its owner's to choose, and the tree's results
        # publish a line's machine with every figure: soak.tsv's and
        # ycsb_larger.tsv's carried one until 2026-12-05.
        if trees:
            sys.exit("no machine label for the tree's results: set FENNEC_BENCH_MACHINE (or pass --machine) to a "
                     "name for the hardware, as results/ycsb.tsv's m1-air, never this host's name -- it is published "
                     "with every figure, and site/build.py refuses one its MACHINES does not list")
        args.machine = socket.gethostname().split(".")[0]
    elif trees and args.machine not in machines():
        # What the build would refuse after the bench, refused before it:
        # `hostname`'s `<host>.local` or a slip of a listed label.
        sys.exit(f"the machine {args.machine!r} is no label site/build.py's MACHINES lists "
                 f"({', '.join(sorted(machines())) or 'none read'}), which the tree's results take alone: set "
                 "FENNEC_BENCH_MACHINE (or pass --machine) to one, or list new hardware there")
    if not args.machine.strip():
        sys.exit("no machine name: set FENNEC_BENCH_MACHINE or pass --machine")
    sources = [s for s in (args.lines, args.rows, args.wide, command, args.values or None) if s]
    if len(sources) != 1:
        sys.exit("one of: metric=value for a --cell, -- <command>, --lines, --rows, --wide")
    if args.lines:
        measured = lines(args.lines, args.family)
    elif args.rows:
        measured = rows(args.rows, args.family)
    elif args.wide:
        measured = wide(args.wide, args.family)
    elif command:
        measured = ran(command)
        if args.family and any(m[0] != args.family for m in measured):
            sys.exit(f"{command[0]} recorded other families than {args.family}")
    else:
        measured = named(args)
    if not measured:
        sys.exit("nothing to record")
    sha = args.commit or commit()
    if not sha.strip():
        sys.exit("no commit: run from a git checkout or pass --commit")
    out = {}
    for family, cell, metric, value in measured:
        if family in RESERVED or "/" in family or not family:
            sys.exit(f"{family!r}: a family is a file's name under results/, not {', '.join(RESERVED)} or a path")
        row = (args.run, sha, args.machine, args.date, family, cell, metric, value)
        if any("\t" in f or "\n" in f or f == "" for f in row):
            sys.exit(f"an empty field, or one holding a tab or a newline: {row!r}")
        out.setdefault(family, []).append(row)
    directory = os.path.join(args.results, "base") if args.base else args.results
    os.makedirs(directory, exist_ok=True)
    for family, family_rows in out.items():
        path = os.path.join(directory, family + ".tsv")
        new = not os.path.exists(path)
        with open(path, "a", encoding="utf-8") as f:
            if new:
                f.write("\t".join(COLUMNS) + "\n")
            f.write("".join("\t".join(row) + "\n" for row in family_rows))
        shown = os.path.relpath(path, REPO) if os.path.abspath(path).startswith(REPO + os.sep) else path
        print(f"{len(family_rows)} lines to {shown}")


if __name__ == "__main__":
    main()
