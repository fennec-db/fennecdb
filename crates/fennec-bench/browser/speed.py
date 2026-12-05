#!/usr/bin/env python3
"""How fast the browser module answers in real browsers, and how long a page
takes to get its database back: `make browser-speed`.

    speed.py                          # the full run, recorded: three runs a cell
    speed.py --short                  # every cell once, at a size of seconds
    speed.py --browsers chrome --runs 1 --record r1 --results /tmp/results

Serves the repository with serve.py's server, opens speed.html in each
browser in turn and hands the page one step at a time (POST /next); the step
runs in speed-worker.js, its result comes back (POST /result), and the page
loads itself again for the next step, so that each starts in a fresh page,
its module holding nothing of the step before. The steps, for each browser:

  speed    crates/fennec-wasm/workload.mjs, the work `make wasm-speed` runs
           in Node, once a run: build, near, filter, match, json, put and
           put_json, each its own cell
  image    a database of 32 MB, then of 100 MB (file-bench's rows, image.js),
           built and kept, once a run: `image_idb` is `persist`'s first
           image into IndexedDB, `image_opfs` `openFile`'s into a file of
           the origin private file system, each of the database loaded
  restore  that image brought back from each store, each in a page loaded
           afresh: the clock starts in its worker once `Fennec.open` has
           instantiated an empty module, as `restore` or `openFile` is
           called, and stops when the first query (`get docs count`) has
           answered, its count checked

A cell's row is `browser` family, `<browser>_<version>:<operation>:<size>`,
metric `ms` (tools/bench_record.py's schema, crates/fennec-bench/results/
browser.tsv), each run its own run id -- `<RECORD>-<n>`, or `<RECORD>`
alone for a single run -- so that site/build.py's median takes the three. A
cell that failed is `failed` 1 and `error_<name>` 1 (its message printed),
which no median counts: a 100 MB image a browser cannot keep or restore is
a finding, its cell carrying the error, never a smaller image.

A step that answers nothing within its bound (`--limit`: a hang's, not a
measurement's) or whose browser exits is failed, the browser started again
over the same profile, and the run goes on. The full run refuses to start
while the machine's one-minute load is over --quiet-load (QUIET_LOAD, 1.5):
a figure measured beside someone else's work is theirs. Browsers are found
as serve.py finds them (CHROME_PATH, FIREFOX_PATH, the system's, puppeteer's
cache). Safari is no column yet: serve.py opens it by name, in the user's
own profile and a window nothing here closes, and a step that hangs
cannot be ended and started again; a column of its own needs
safaridriver, as web/browser/run.mjs drives it.
"""
import argparse
import datetime
import os
import re
import statistics
import subprocess
import sys
import tempfile
import threading
import time

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import serve  # noqa: E402

sys.path.insert(0, os.path.join(serve.ROOT, "tools"))
import bench_record  # noqa: E402

PAGE = "crates/fennec-bench/browser/speed.html"
FAMILY = "browser"
RESULTS = os.path.join(serve.ROOT, "crates", "fennec-bench", "results")
# What each form runs: the workload's size (workload.mjs's SIZES), the runs,
# the images in MB and a step's bound in seconds. The full form's bound is a
# 100 MB image built row by row in Firefox with room to spare.
FORMS = {
    "full": {"size": "full", "runs": 3, "mbs": (32, 100), "limit": 900},
    "short": {"size": "short", "runs": 1, "mbs": (1, 3), "limit": 120},
}
STORES = ("idb", "opfs")


def plan(size, runs, mbs):
    """One browser's steps, in the order its page is handed them."""
    steps = [{"kind": "speed", "size": size, "run": r} for r in range(1, runs + 1)]
    for mb in mbs:
        for r in range(1, runs + 1):
            steps.append({"kind": "image", "mb": mb, "mbs": list(mbs), "run": r})
            steps += [{"kind": "restore", "store": s, "mb": mb, "run": r} for s in STORES]
    steps.append({"kind": "empty", "mbs": list(mbs)})
    for i, s in enumerate(steps):
        s["id"] = i
    return steps


def describe(step):
    k = step["kind"]
    if k == "speed":
        return f"speed, {step['size']} size, run {step['run']}"
    if k == "image":
        return f"a {step['mb']} MB image kept in IndexedDB and OPFS, run {step['run']}"
    if k == "restore":
        return f"restore {step['mb']} MB from {step['store']}, run {step['run']}"
    return "the stores emptied"


class Turn:
    """One browser's steps, handed to its page one at a time: `at` is the
    step the page is asked to run, moved on by its answer or a failure."""

    def __init__(self, steps):
        self.steps = steps
        self.at = 0
        self.results = {}
        self.cond = threading.Condition()

    def posted(self, path, body):
        with self.cond:
            if path == "/next":
                return self.steps[self.at] if self.at < len(self.steps) else {"kind": "done"}
            if path == "/progress":
                print(f"      {body.get('msg')}", flush=True)
            elif path == "/result" and body.get("id") == self.at:
                # An answer to a step given up on is dropped: the step
                # after it has been handed out.
                self.results[self.at] = body
                self.at += 1
                self.cond.notify_all()
        return None

    def fail(self, at, name, message):
        with self.cond:
            if self.at == at:
                self.results[at] = {"id": at, "error": {"name": name, "message": message}}
                self.at += 1


def version(which, exe, agent):
    """The browser's version: its binary's `--version`, else the page's
    user agent (Chrome's reduced one, only where its binary would not say)."""
    if exe:
        try:
            said = subprocess.run([exe, "--version"], capture_output=True, text=True, timeout=120).stdout
            m = re.search(r"(\d+(?:\.\d+)+)", said)
            if m:
                return m.group(1)
        except (OSError, subprocess.TimeoutExpired):
            pass
    pattern = r"Firefox/([\d.]+)" if which == "firefox" else r"Chrome/([\d.]+)"
    m = re.search(pattern, agent or "")
    return m.group(1) if m else "unknown"


def load():
    return os.getloadavg()[0]


def run_browser(server, origin, which, steps, limit):
    """Every step in `which`: the results by step id, and the page's agent."""
    turn = Turn(steps)
    server.posted = turn.posted
    url = f"{origin}/{PAGE}"
    proc = None
    launched = False
    agent = None
    with tempfile.TemporaryDirectory(prefix="browser-speed.", ignore_cleanup_errors=True) as profile:
        try:
            while True:
                with turn.cond:
                    at = turn.at
                if at >= len(steps):
                    break
                if not launched:
                    proc = serve.launch(url, profile, which)
                    launched = True
                    if proc is not None:
                        # The browser's exit is an event the wait below
                        # takes, as the page's answer is.
                        def exited(p=proc):
                            p.wait()
                            with turn.cond:
                                turn.cond.notify_all()
                        threading.Thread(target=exited, daemon=True).start()
                step = steps[at]
                print(f"  {which}: {describe(step)} (load {load():.2f})", flush=True)
                began = time.monotonic()
                with turn.cond:
                    turn.cond.wait_for(lambda: turn.at > at or (proc is not None and proc.poll() is not None),
                                       timeout=limit)
                    answered = turn.at > at
                if answered:
                    r = turn.results[at]
                    agent = (r.get("result") or {}).get("agent", agent)
                    said = r["error"]["message"].splitlines()[0] if "error" in r else "done"
                    print(f"    {said} in {time.monotonic() - began:.1f} s", flush=True)
                    continue
                why = (f"the browser exited ({proc.returncode})" if proc is not None and proc.poll() is not None
                       else f"no answer in {limit} s: the page stopped or died")
                print(f"    FAILED: {why}", flush=True)
                turn.fail(at, "NoAnswer", why)
                serve.stop(proc)
                launched = False
        finally:
            serve.stop(proc)
    return turn.results, agent


def rows_of(label, steps, results):
    """The results lines of a browser's steps: `{run: [(cell, metric, value)]}`,
    and what each failed cell said."""
    out, errors = {}, []
    for step in steps:
        r = results.get(step["id"], {})
        if step["kind"] == "speed":
            if "error" not in r:
                for op, size, ms in r["result"]["cells"]:
                    out.setdefault(step["run"], []).append((f"{label}:{op}:{size}", "ms", repr(ms)))
                continue
            cells = [f"{label}:speed:{step['size']}"]
        elif step["kind"] == "image":
            cells = [f"{label}:image_{s}:{step['mb']}_mb" for s in STORES]
            if "error" not in r:
                i = r["result"]
                out.setdefault(step["run"], []).extend(
                    [(cells[0], "ms", repr(i["persisted"])), (cells[1], "ms", repr(i["written"]))])
                continue
        elif step["kind"] == "restore":
            cell = f"{label}:restore_{step['store']}:{step['mb']}_mb"
            if "error" not in r:
                out.setdefault(step["run"], []).append((cell, "ms", repr(r["result"]["ms"])))
                continue
            cells = [cell]
        else:
            if "error" in r:
                errors.append(f"{label}: {describe(step)}: {r['error']['name']}: {r['error']['message']}")
            continue
        name = re.sub(r"\W", "_", r["error"]["name"]) or "Error"
        for cell in cells:
            out.setdefault(step["run"], []).extend([(cell, "failed", "1"), (cell, f"error_{name}", "1")])
            errors.append(f"{cell}: {r['error']['name']}: {r['error']['message']}")
    return out, errors


def report(label, steps, results):
    """What each cell measured, run by run, and the image steps' times."""
    cells = {}
    for step in steps:
        r = results.get(step["id"], {})
        if "error" in r:
            continue
        if step["kind"] == "speed":
            for op, size, ms in r["result"]["cells"]:
                cells.setdefault((op, size), []).append(ms)
        elif step["kind"] == "restore":
            cells.setdefault((f"restore_{step['store']}", f"{step['mb']}_mb"), []).append(r["result"]["ms"])
        elif step["kind"] == "image":
            i = r["result"]
            cells.setdefault(("image_idb", f"{step['mb']}_mb"), []).append(i["persisted"])
            cells.setdefault(("image_opfs", f"{step['mb']}_mb"), []).append(i["written"])
            if step["run"] == 1:
                print(f"  {label}: an image of {i['bytes'] / 1e6:.1f} MB ({i['rows']} rows) built in "
                      f"{i['built']:.0f} ms; the origin then held {i['usage'] / 1e6:.0f} MB of a quota of "
                      f"{i['quota'] / 1e6:.0f} MB")
    print(f"  {'operation':<14}{'size':<14}{'median ms':>11}  runs")
    for (op, size), ms in cells.items():
        runs = ", ".join(f"{m:.3f}" if m < 10 else f"{m:.1f}" for m in ms)
        print(f"  {op:<14}{size:<14}{statistics.median(ms):>11.3f}  {runs}")


def record(by_run, run_id, results_dir):
    """Each run's lines appended under its own run id (bench_record.py)."""
    with tempfile.TemporaryDirectory(prefix="browser-speed-lines.") as d:
        for n, lines in sorted(by_run.items()):
            rid = run_id if len(by_run) == 1 else f"{run_id}-{n}"
            path = os.path.join(d, f"{n}.lines")
            with open(path, "w", encoding="utf-8") as f:
                f.write("".join(f"{FAMILY}\t{c}\t{m}\t{v}\n" for c, m, v in lines))
            bench_record.main(["--run", rid, "--lines", path, "--results", results_dir])


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--short", action="store_true", help="every cell once, at a size of seconds; records only into --results")
    ap.add_argument("--browsers", default="chrome firefox", help="chrome, firefox: space or comma separated")
    ap.add_argument("--runs", type=int, help="runs a cell (3, or 1 with --short)")
    ap.add_argument("--record", help="the run id: the date's by default for the full run; --short records only with it")
    ap.add_argument("--results", help="the results directory, the tree's unless given; --short needs one to record")
    ap.add_argument("--limit", type=int, help="a step's bound in seconds (900, or 120 with --short)")
    ap.add_argument("--quiet-load", type=float, default=float(os.environ.get("QUIET_LOAD") or 1.5),
                    help="the one-minute load above which the full run does not start (QUIET_LOAD)")
    args = ap.parse_args(argv)
    form = dict(FORMS["short" if args.short else "full"])
    form["runs"] = args.runs or form["runs"]
    form["limit"] = args.limit or form["limit"]
    browsers = [b for b in re.split(r"[\s,]+", args.browsers.lower()) if b]
    for b in browsers:
        if b not in ("chrome", "firefox"):
            sys.exit(f"no browser {b}: chrome, firefox (Safari needs safaridriver, which this does not drive)")
    # Where the rows go: the full run's into the tree's results by default,
    # a short run's only into a directory named for them -- a figure
    # measured small is no figure, and the committed file never holds one.
    run_id, results_dir = args.record, args.results
    if args.short:
        if run_id and not results_dir:
            sys.exit("a short run's rows never go to the committed results: name --results (RECORD_DIR)")
        if results_dir and os.path.realpath(results_dir) == os.path.realpath(RESULTS):
            sys.exit("a short run's rows never go to the committed results")
    else:
        run_id = run_id or "browser-" + datetime.datetime.now(datetime.timezone.utc).strftime("%Y%m%dT%H%M")
        results_dir = results_dir or RESULTS
        if load() > args.quiet_load:
            sys.exit(f"the one-minute load is {load():.2f}, over {args.quiet_load}: a figure measured beside "
                     "someone else's work is theirs (QUIET_LOAD= to change the bound)")
    if not os.path.exists(os.path.join(serve.ROOT, "web", "fennec.wasm")):
        sys.exit("no web/fennec.wasm: make wasm")
    executables = {b: serve.executable(b) for b in browsers}

    server = serve.Bound(("127.0.0.1", 0), serve.Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    origin = f"http://localhost:{server.server_address[1]}"
    print(f"serving {origin}/{PAGE}", flush=True)
    steps = plan(form["size"], form["runs"], form["mbs"])
    began = time.monotonic()
    by_run, errors, loads = {}, [], [load()]
    try:
        for which in browsers:
            t = time.monotonic()
            results, agent = run_browser(server, origin, which, steps, form["limit"])
            label = f"{which}_{version(which, executables[which], agent)}"
            print(f"\n{label}, {time.monotonic() - t:.0f} s")
            report(label, steps, results)
            rows, said = rows_of(label, steps, results)
            for n, lines in rows.items():
                by_run.setdefault(n, []).extend(lines)
            errors += said
            loads.append(load())
    finally:
        server.shutdown()
    print(f"\n{form['size']} run, {len(browsers)} browsers, {time.monotonic() - began:.0f} s; "
          f"the one-minute load {min(loads):.2f} to {max(loads):.2f} at the browsers' ends")
    if run_id and results_dir and by_run:
        record(by_run, run_id, results_dir)
    for e in errors:
        print(f"FAILED {e}")
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main())
