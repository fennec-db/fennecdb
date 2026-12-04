#!/usr/bin/env python3
"""Holds a release candidate's measured cells to the release before's: the
judge of a release's night (crates/fennec-bench/ycsb/run-ab.sh,
docs/design/benchmarks.md#the-night).

    tools/bench_compare.py --base e5d5424e --candidate 1a2b3c4d
    tools/bench_compare.py --base e5d5424e --candidate 1a2b3c4d --format notes
    tools/bench_compare.py --base e5d5424e --candidate 1a2b3c4d --supersede

The candidate's rows are the ones at its commit in
crates/fennec-bench/results/<family>.tsv, where the pages' medians read
them; the base's are the ones at its commit in results/base/<family>.tsv,
which no page reads. Both are read as site/build.py reads a results file: a
run's cell measured again counts as its last line, a cell its run marked
`failed` or `env_failed` counts in none, and a run superseded.tsv names
(family, run, the cell's leading fields) is left out.

A base run is read only beside its mate. A night records a pair as
`<run>-base-<n>` and `<run>-cand-<n>`, and `<run>-base-<n>` counts where
`<run>-cand-<n>` is a run at the candidate's commit in the same family's
file, and for no cell superseded.tsv names that mate for. The base's runs
beside another candidate -- the one before a fix, rc.1's under rc.2 -- are
another night's and widen no spread here: never the base on one night and
the candidate on another. How many were left out is said on stderr.

A cell is a `(family, cell, metric)`. Each side's figure is the median of
its runs (the upper of the two middle ones of an even number, as the pages
take it) and its spread is its runs' range over that median. A metric has a
direction -- operations a second, nDCG and recall up; latencies, load time,
memory and disk down (`DIRECTIONS`) -- and the candidate's cell fails when
its median is worse than the base's by more than the bar: the larger of the
two sides' spreads and 3%. A cell with fewer than three runs on a side, or
one the base has and the candidate has not, is `MISSING`; one the candidate
alone has is `new`; a metric with no direction (a count of the run itself, a
worst latency no page states) is shown with `--all` and never judged.

Exit status: 0 every judged cell within its bar and none missing; 1 a cell
past its bar; 3 no cell past its bar but runs missing, a unit the night
owes (`UNITS`) with no cell judged among them: five files hold nine units,
and one with no row on either side is in no cell to be missing.

`--format notes` is the table a release's notes carry: a line a cell, its
headline metric, both medians, the change and the bar. `--supersede` prints
the lines results/superseded.tsv owes once the candidate's rows are in: the
earlier runs of each cell the night measured again -- October's, a `hand`
row -- so that the pages' medians are the candidate's alone, and under them
each figure those runs held for which the candidate has no row.
"""
import argparse
import collections
import math
import os
import re
import sys

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
RESULTS = os.path.join(REPO, "crates", "fennec-bench", "results")
COLUMNS = ("run", "commit", "machine", "date", "family", "cell", "metric", "value")
# The units a release's night must hold, as the pages state them and as
# run-ab.sh names them: the results family a unit's rows are of and what
# the leading field of its cells is. A unit, not a file: YCSB against the
# server shares `ycsb` with YCSB in process, the round trip `requests`
# with the requests, the failover `replication` with the replica, and a
# unit neither side measured is a cell of neither to be found missing.
UNITS = (
    ("ycsb-fennec", "ycsb", r"fennec"),
    ("ycsb-server", "ycsb", r"server"),
    ("ycsb-server-docker", "ycsb", r"server-docker"),
    ("scale", "vector", r"scale_\w+"),
    ("beir", "beir", r"[^:]+"),
    ("requests", "requests", r"http"),
    ("roundtrip", "requests", r"fennec-server-\w+"),
    ("replica", "replication", r"replica"),
    ("failover", "replication", r"failover_kill"),
)
FAMILIES = tuple(collections.OrderedDict((family, None) for _, family, _ in UNITS))
RUNS = 3
BAR = 3.0

UP, DOWN = "up", "down"
# A metric's direction by its name, the first rule that matches: None is a
# metric shown and never judged. A new metric takes a name one of these
# reads, or a rule here.
DIRECTIONS = (
    # Counts of the run itself, the probe, verdicts another check judges.
    (r"^(records|seconds|ops|probe|rate|limit|live|failed|oom|env_failed|mismatches|undecided"
     r"|cg_peak|anon_peak|file_mean|lost_writes|unanswered_writes)$", None),
    # What no page states: a count of operations, one worst latency, a p95.
    (r"(^|_)(n|max|min)$|(^|_)p95(_|$)", None),
    (r"(^|_)(ops|queries|rows|writes|reads|requests)_s$", UP),
    (r"^ndcg\d*$|^recall_pct$", UP),
    (r"(^|_)(us|ms|s)$|(^|_)(p50|p99)$", DOWN),
    (r"(^|_)(mb|kb|bytes)$", DOWN),
)
# A cell's headline in the notes' table: the first of these it has.
HEADLINE = ("ops_s", "queries_s", "ndcg10", "load_s", "round_trip_us", "p50_us", "writes_s", "acked_writes_s",
            "applied_s", "answered_s", "restore_s")

Cell = collections.namedtuple(
    "Cell", "family cell metric direction base base_spread base_runs cand cand_spread cand_runs worse bar verdict")


def direction(metric):
    for pattern, way in DIRECTIONS:
        if re.search(pattern, metric):
            return way
    return None


def read(path):
    """A results file's rows as dicts, in file order; none where there is
    no file."""
    if not os.path.exists(path):
        return []
    with open(path, encoding="utf-8") as f:
        lines = f.read().splitlines()
    if not lines:
        return []
    if tuple(lines[0].split("\t")) != COLUMNS:
        sys.exit(f"{path}: the header is not {' '.join(COLUMNS)}")
    return [dict(zip(COLUMNS, line.split("\t"))) for line in lines[1:]]


def superseded(results):
    """What superseded.tsv names: `(family, run, cell)`, the cell by its
    leading fields."""
    out = set()
    path = os.path.join(results, "superseded.tsv")
    if os.path.exists(path):
        with open(path, encoding="utf-8") as f:
            for line in f.read().splitlines()[1:]:
                family, run, cell = line.split("\t")[:3]
                out.add((family, run, cell))
    return out


def is_superseded(named, family, run, cell):
    fields = cell.split(":")
    return any((family, run, ":".join(fields[:n])) in named for n in range(1, len(fields) + 1))


def same_commit(column, commit):
    """Whether a row's commit is `commit`: a clean build's, one a prefix of
    the other. A `-dirty` build is no commit's."""
    if not commit:
        return True
    if not re.fullmatch(r"[0-9a-f]{7,40}", column):
        return False
    n = min(len(column), len(commit))
    return column[:n] == commit[:n]


def runs_of(rows, named, commit=None):
    """`(family, cell, metric)` to its runs' values, `{run: value}`, as
    site/build.py's `results_medians` counts them: the rows of `commit`
    (every commit's without one), a superseded run's left out, a run's cell
    as its last line, a cell its run failed in none."""
    latest = {}
    for r in rows:
        if not same_commit(r["commit"], commit) or is_superseded(named, r["family"], r["run"], r["cell"]):
            continue
        latest[(r["family"], r["cell"], r["metric"], r["run"])] = r["value"]
    failed = {(family, cell, run) for (family, cell, metric, run), v in latest.items()
              if metric in ("failed", "env_failed") and v.strip() in ("1", "1.0")}
    out = {}
    for (family, cell, metric, run), v in latest.items():
        if (family, cell, run) in failed:
            continue
        try:
            out.setdefault((family, cell, metric), {})[run] = float(v)
        except ValueError:
            pass
    return out


def mate(run):
    """The candidate's run a base run was measured beside, by the ids a
    night gives a pair; None for a run no night named."""
    m = re.fullmatch(r"(.+)-base-(\d+)", run)
    return f"{m.group(1)}-cand-{m.group(2)}" if m else None


def sides(results, families, base, candidate):
    """Both sides' runs as the comparison reads them, and the base's runs
    it leaves out: the ones at its commit with no mate at the candidate's."""
    named = superseded(results)
    base_rows, cand_rows = [], []
    for family in families:
        base_rows += read(os.path.join(results, "base", family + ".tsv"))
        cand_rows += read(os.path.join(results, family + ".tsv"))
    nights = {(r["family"], r["run"]) for r in cand_rows if same_commit(r["commit"], candidate)}
    beside, other = [], set()
    for r in base_rows:
        if not same_commit(r["commit"], base):
            continue
        with_run = mate(r["run"])
        if (r["family"], with_run) not in nights:
            other.add(r["run"])
        elif not is_superseded(named, r["family"], with_run, r["cell"]):
            beside.append(r)
    return runs_of(beside, named, base), runs_of(cand_rows, named, candidate), sorted(other)


def median(values):
    """The upper of the two middle values of an even number, as the pages
    and `ycsb report` take it."""
    return sorted(values)[len(values) // 2]


def spread(values):
    """A side's runs' range over their median: 0.02 is 2%."""
    m = median(values)
    width = max(values) - min(values)
    if width == 0:
        return 0.0
    return width / abs(m) if m else math.inf


def worse_by(way, base, cand):
    """How much worse than the base's median the candidate's is, over the
    base's: 0.05 is 5% worse, a negative number better."""
    delta = base - cand if way == UP else cand - base
    if base == 0:
        return 0.0 if delta <= 0 else math.inf
    return delta / abs(base)


def compare(base, cand, runs=RUNS, bar=BAR / 100):
    """Every `(family, cell, metric)` of either side as a `Cell`, judged
    where its metric has a direction."""
    out = []
    for key in sorted(set(base) | set(cand)):
        family, cell, metric = key
        way = direction(metric)
        b, c = list(base.get(key, {}).values()), list(cand.get(key, {}).values())
        bm, cm = (median(b) if b else None), (median(c) if c else None)
        bs, cs = (spread(b) if b else None), (spread(c) if c else None)
        worse = held = None
        if way is None:
            verdict = "-"
        elif not b:
            verdict = "new"
        elif len(b) < runs or len(c) < runs:
            verdict = "MISSING"
        else:
            worse, held = worse_by(way, bm, cm), max(bs, cs, bar)
            verdict = "FAIL" if worse > held else "pass"
        out.append(Cell(family, cell, metric, way, bm, bs, len(b), cm, cs, len(c), worse, held, verdict))
    return out


def number(x):
    if x is None:
        return "--"
    if float(x).is_integer() or abs(x) >= 10000:
        return f"{x:.0f}"
    return f"{x:.4g}"


def percent(x, signed=False):
    if x is None:
        return "--"
    if math.isinf(x):
        return "inf"
    return f"{x * 100:+.1f}%" if signed else f"{x * 100:.1f}%"


def change(c):
    """The candidate's median against the base's, as a reader of the
    figures sees it: +5% is a larger number, whichever way is better."""
    if c.base is None or c.cand is None:
        return None
    if c.base == 0:
        return 0.0 if c.cand == 0 else math.inf
    return (c.cand - c.base) / abs(c.base)


def text_table(cells):
    head = ("family", "cell", "metric", "better", "base", "spread", "runs", "candidate", "spread", "runs",
            "change", "worse by", "bar", "verdict")
    rows = [head] + [
        (c.family, c.cell, c.metric, c.direction or "-", number(c.base), percent(c.base_spread), str(c.base_runs),
         number(c.cand), percent(c.cand_spread), str(c.cand_runs), percent(change(c), True),
         percent(c.worse, True), percent(c.bar), c.verdict)
        for c in cells]
    widths = [max(len(r[i]) for r in rows) for i in range(len(head))]
    return "\n".join("  ".join(v.ljust(w) for v, w in zip(r, widths)).rstrip() for r in rows)


def markdown_table(cells, base, candidate):
    lines = [f"| family | cell | metric | {base} | {candidate} | change | bar | |",
             "|---|---|---|---:|---:|---:|---:|---|"]
    for c in cells:
        lines.append(f"| {c.family} | `{c.cell}` | {c.metric} | {number(c.base)} | {number(c.cand)} | "
                     f"{percent(change(c), True)} | {percent(c.bar)} | {c.verdict} |")
    return "\n".join(lines)


def headlines(cells):
    """A line a cell for the notes: the first metric of `HEADLINE` the
    cell is judged by, or its first judged metric."""
    by_cell = collections.OrderedDict()
    for c in cells:
        if c.direction is not None:
            by_cell.setdefault((c.family, c.cell), []).append(c)
    out = []
    for judged in by_cell.values():
        named = {c.metric: c for c in judged}
        out.append(next((named[m] for m in HEADLINE if m in named), judged[0]))
    return out


def owed(results, families, candidate, cand):
    """The lines superseded.tsv owes, and the figures left with no row:
    each earlier run of a cell the candidate measured, named by the
    shortest leading fields of the cell that name no cell of that run the
    candidate did not measure."""
    named = superseded(results)
    measured = {(family, cell) for family, cell, _ in cand}
    metrics = set(cand)
    lines, bare = [], []
    for family in families:
        rows = [r for r in read(os.path.join(results, family + ".tsv"))
                if not same_commit(r["commit"], candidate) and not is_superseded(named, family, r["run"], r["cell"])]
        by_run = collections.OrderedDict()
        for r in rows:
            by_run.setdefault(r["run"], collections.OrderedDict())[(r["cell"], r["metric"])] = None
        for run, held in by_run.items():
            cells = list(collections.OrderedDict((cell, None) for cell, _ in held))
            again = [cell for cell in cells if (family, cell) in measured]
            entries = []
            for cell in again:
                fields = cell.split(":")
                for n in range(1, len(fields) + 1):
                    prefix = ":".join(fields[:n])
                    under = [o for o in cells if o == prefix or o.startswith(prefix + ":")]
                    if all((family, o) in measured for o in under):
                        if prefix not in entries:
                            entries.append(prefix)
                        break
            for prefix in entries:
                lines.append(f"{family}\t{run}\t{prefix}\tmeasured again at {candidate} by a release's night")
            for cell, metric in held:
                if (family, cell) in measured and (family, cell, metric) not in metrics:
                    bare.append(f"{family}\t{cell}\t{metric}\t(run {run})")
    return lines, bare


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--base", required=True, help="the commit of the release before, as the rows name it")
    ap.add_argument("--candidate", required=True, help="the candidate's commit")
    ap.add_argument("--results", default=RESULTS, help="the results directory, the tree's unless given")
    ap.add_argument("--units", help="the units held, comma-separated, each owing a cell with the runs on both "
                    "sides: every unit of the families read unless given (" + " ".join(u[0] for u in UNITS) + ")")
    ap.add_argument("--families", help="the results families read, comma-separated: the held units' unless given")
    ap.add_argument("--runs", type=int, default=RUNS, help="the runs a side owes a cell")
    ap.add_argument("--bar", type=float, default=BAR, help="the least bar, in percent")
    ap.add_argument("--format", choices=("text", "markdown", "notes"), default="text")
    ap.add_argument("--all", action="store_true", help="every cell, the passing and the unjudged too")
    ap.add_argument("--supersede", action="store_true", help="print the lines superseded.tsv owes, and stop")
    args = ap.parse_args(argv)
    for name in ("base", "candidate"):
        if not re.fullmatch(r"[0-9a-f]{7,40}", getattr(args, name)):
            ap.error(f"--{name} is a commit as the rows name it, 7 to 40 hex digits")
    families = None if args.families is None else [f for f in args.families.split(",") if f]
    if args.units is None:
        families = list(FAMILIES) if families is None else families
        held = [u for u in UNITS if u[1] in families]
    else:
        names = [u for u in args.units.split(",") if u]
        for name in names:
            if name not in [u[0] for u in UNITS]:
                ap.error(f"--units: no unit {name}: " + " ".join(u[0] for u in UNITS))
        held = [u for u in UNITS if u[0] in names]
        if families is None:
            families = [f for f in FAMILIES if f in [u[1] for u in held]]
    base, cand, other = sides(args.results, families, args.base, args.candidate)
    if args.supersede:
        lines, bare = owed(args.results, families, args.candidate, cand)
        print("\n".join(lines))
        if bare:
            print("# figures the superseded runs held that the candidate has no row for, family, cell, metric:")
            print("\n".join("# " + b for b in bare))
        return 0
    cells = compare(base, cand, args.runs, args.bar / 100)
    judged = [c for c in cells if c.direction is not None]
    failed = [c for c in judged if c.verdict == "FAIL"]
    missing = [c for c in judged if c.verdict == "MISSING"]
    new = [c for c in judged if c.verdict == "new"]
    empty = [(unit, family) for unit, family, leading in held
             if not any(c.family == family and c.verdict in ("pass", "FAIL")
                        and re.fullmatch(leading, c.cell.split(":")[0]) for c in judged)]
    shown = cells if args.all else [c for c in judged if c.verdict in ("FAIL", "MISSING")]
    if args.format == "notes":
        shown = headlines(cells)
    elif args.format == "markdown" and not args.all:
        shown = judged
    summary = (f"{args.candidate} against {args.base}: {len(judged)} cells judged, "
               f"{len(judged) - len(failed) - len(missing) - len(new)} within the bar, {len(failed)} past it, "
               f"{len(missing)} missing a run, {len(new)} new; the bar is the larger of the two sides' "
               f"spreads and {args.bar:g}%, {args.runs} runs a side")
    if args.format == "text":
        print(summary)
        if shown:
            print(text_table(shown))
    else:
        print(summary + ".\n")
        print(markdown_table(shown, args.base, args.candidate))
    if other:
        print(f"{len(other)} runs of {args.base} under base/ have no mate at {args.candidate} and are not read, "
              f"another night's: {', '.join(other[:6])}{' ...' if len(other) > 6 else ''}", file=sys.stderr)
    for unit, family in empty:
        print(f"MISSING: no cell of {unit} ({family}.tsv) has {args.runs} runs on both sides", file=sys.stderr)
    if failed:
        return 1
    if missing or empty:
        return 3
    return 0


if __name__ == "__main__":
    sys.exit(main())
