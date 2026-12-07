#!/usr/bin/env python3
"""The flake ledger: ci.yml's failures on main and in the merge queue.

    tools/ci_flakes.py [-n 50] [--repo fennec-db/fennecdb] [--json]

Lists the failed jobs of the last N completed ci.yml runs (push to main,
schedule on main and merge_group, in the order they ran), names each one's
failing step, and says whether a later commit fixed it, so that the 1.0
plan's exit criterion -- "0 failures without a fixing commit in the last 50"
-- is a number. Standard library and `gh` (authenticated) only.

"Fixed by a commit" is decided from files, never from a rerun. A file counts
only if it is source: not documentation (*.md, docs/, site/content/), not a
lockfile, and one the failing job's area owns (AREAS below: `fmt` and
`clippy` the crates, `mobile` the bindings, ...), or .github/workflows/ci.yml:
  * a merge_group failure is fixed when the same pull request (the `pr-N` of
    the queue branch) later passed ci.yml with such a file changed: added or
    dropped from the pull request's change, or, when both runs were queued on
    the same base, a different blob. Another base is queue drift, not the
    author's work: the same files over a moved base count unfixed. The same
    blobs passing later is a rerun that passed, which is a flake, whatever
    the cause (infrastructure included).
  * a push or schedule failure is fixed when, up to the first later push or
    schedule run on main that passed the job, a commit on main touched such a file.
  * a failure with no later run to judge by is "open", counted unfixed.
Every job conclusion but success, skipped and cancelled is a failure
(timed_out and startup_failure included). A job's conclusion `cancelled`
covers three things, told apart by the annotations GitHub wrote on its check
run (the owner decided so on 2026-12-07), read for a cancelled job of a run
in the window that did not succeed, one call a job:
  * "The job has exceeded the maximum execution time": ended by its own time
    limit (a job over `timeout-minutes` is recorded `cancelled`, never
    `timed_out`). A failure, judged like any other: a suite that hangs is
    the worst flake there is.
  * "The job was not acquired by Runner ...": never given a runner, nothing
    of the tree ran. Not a failure, but it drops a merge group, so it is
    counted on a line of its own, never among "without a fixing commit".
  * "The run was canceled by @...", or a superseded run: cancelled from
    outside, nothing.
A cancelled job with none of these (an old run whose annotations are gone, an
API refusal) is not a failure and is listed as unread, so that silence is
no reading. A run whose jobs cannot be read after the retries stops the tool
with exit code 2 and the run's id. A pull request that lands inside a train
has no later run of its own (`pr-N`'s queue branch never passes again), so
its failure of this kind stays "open" for ever unless corrected by hand.
A run whose conclusion is
`cancelled` is read by its jobs: the merge queue's lander cancels a dropped
group's run once a required check in it failed, to give the runners back, and
GitHub then records the run as cancelled with that job still `failure`. Such a
run is a failed run, counted by its failed jobs; a cancelled run in which no
job failed is neither in the window nor a later pass. The count that matters is
"unfixed". Per-failure heuristics are printed so a person can overrule them;
infrastructure failures (a step named for the runner's own work: "Set up
job", an action's own `Run actions/...` step, "Post ...") are marked.
"""
import argparse
import json
import re
import subprocess
import sys
import time
from concurrent.futures import ThreadPoolExecutor

NOT_FAILURES = ("success", "skipped", "cancelled", "neutral", None, "")

# What GitHub writes on the check run of a job its conclusion `cancelled`
# does not tell apart.
LIMIT = re.compile(r"exceeded the maximum execution time", re.I)
NO_RUNNER = re.compile(r"was not acquired by Runner", re.I)
OUTSIDE = re.compile(r"(run|workflow) was cancell?ed by |canceling since a higher priority", re.I)

# The runner's and the actions' own steps, never a step of ours: a test step
# named "Both sync runners ran every scenario" is not infrastructure.
INFRA = re.compile(
    r"^(set up job|complete job|initialize containers|stop containers|post .+"
    r"|run actions/[\w.-]+@\S+|\(no step.*)$", re.I)

DOCS = re.compile(r"(\.md$|^docs/|^site/content/|^LICENSE|^README)")
LOCKFILES = re.compile(r"(^|/)(Cargo\.lock|package-lock\.json|yarn\.lock|pnpm-lock\.yaml|go\.sum|Package\.resolved|pubspec\.lock|Gemfile\.lock|poetry\.lock|uv\.lock)$")
CI_FILE = ".github/workflows/ci.yml"
RUST = ("crates/", "Cargo.toml", "rust-toolchain.toml", "Makefile")

# job name prefix -> the paths whose change can fix it. The first match wins;
# the last entry is every other job.
AREAS = [
    (r"^(fmt|clippy|test|build|windows)\b", RUST + ("web/", "tools/")),
    (r"^integrations", RUST + ("web/", "integrations/", "tools/")),
    (r"^examples", RUST + ("web/", "integrations/", "examples/", "tools/")),
    (r"^monitoring", ("integrations/grafana/", "deploy/", "site/highlight.js", "studio/", "tools/")),
    (r"^deploy", RUST + ("deploy/", "tools/")),
    (r"^packaging", RUST + ("tools/", "site/install", "packaging/", "Dockerfile", "deploy/")),
    (r"^mobile", ("crates/fennec-ffi/", "crates/fennec-abi/", "crates/fennec-core/", "integrations/", "tools/", "Makefile")),
    (r"", RUST + ("web/", "integrations/", "tools/", "deploy/", "site/")),
]


# Corrections by hand: (run id, job name) -> what the rule cannot see.
#
# An entry is the OWNER's decision, never this tool's or an agent's: adding
# one needs the owner's word, as a PERF_ACCEPTED entry does for the perf
# gate. A failure so corrected is printed as such with this text, counted on
# its own and left out of "without a fixing commit". An entry naming a run or
# job that is not a failure in the window changes nothing (the window moves)
# and is no error. Keys: "date", "who", "fixed_by", "why".
CORRECTED_BY_HAND = {
    (47823115806, "test (ubuntu-latest)"): {
        "date": "2026-12-07", "who": "the owner",
        "fixed_by": "the pull request of branch release-record-is-its-files (#785)",
        "why": "a test race over a release record's inode number in "
               "archive::tests::a_restore_over_a_file_lets_go_of_it_in_steps, "
               "which no changed file of #781 can show",
    },
    (47827913229, "windows (http)"): {
        "date": "2026-12-07", "who": "the owner",
        "fixed_by": "#784 (ci.yml's dynamic port range)",
        "why": "Windows ran out of dynamic ports, an infrastructure limit "
               "the same files of #781 passed over again",
    },
    (47845073050, "windows (http)"): {
        "date": "2026-12-07", "who": "the owner",
        "fixed_by": "#784 (ci.yml gave the job fifteen minutes), landed in train #787",
        "why": "the job ended by its ten-minute limit after a checkout of "
               "3 min 40 s, every test until then passing; #781 landed inside "
               "the train and has no later run of its own to pass",
    },
    (47558659197, "test (ubuntu-latest)"): {
        "date": "2026-12-07", "who": "the owner, by the recommendation put to them",
        "fixed_by": "#757 (sse: wait 20 s for a wake that must come, not 2 ms)",
        "why": "sse::tests::a_waiting_read_stays_listed_past_an_image gave a "
               "woken read 2 ms to look; #757 is a pull request of its own, "
               "so #754 passing again unchanged reads as a rerun",
    },
}


def owns(job, path):
    """Whether a change to `path` can fix `job`: source, not docs or a lockfile."""
    if path == CI_FILE:
        return True
    if DOCS.search(path) or LOCKFILES.search(path):
        return False
    for pat, prefixes in AREAS:
        if re.search(pat, job, re.I):
            return path.startswith(prefixes)
    return False


def _gh(*args):
    """gh's stdout. A 5xx of GitHub's API is asked again (3 tries): reading the
    jobs of every cancelled run in the window made a 502 on 2026-12-07 likely
    in each run of the tool, and one failed call lost the whole ledger."""
    for attempt in range(3):
        r = subprocess.run(["gh", *args], capture_output=True, text=True)
        if r.returncode == 0:
            return r.stdout
        if attempt == 2 or not re.search(r"HTTP 5\d\d", r.stderr):
            break
        time.sleep(1 + attempt)
    raise RuntimeError(f"gh {' '.join(args)}: {r.stderr.strip()}")


def gh(*args):
    out = _gh(*args)
    return json.loads(out) if out.strip() else None


def gh_lines(*args):
    """gh's output as JSON lines (`-q .files[]` over `--paginate` prints one per element)."""
    return [json.loads(line) for line in _gh(*args).splitlines() if line.strip()]


def runs(repo, event, limit):
    return gh("run", "list", "-R", repo, "-w", "ci.yml", "--event", event,
              "-L", str(limit), "--json",
              "databaseId,conclusion,status,headSha,headBranch,createdAt,event,displayTitle") or []


_commits = {}


def commit_of(repo, sha):
    """(first parent, {path: blob sha}) of a commit, or None if it is gone.

    `--paginate` over `.files[]` prints one JSON object a line however many
    pages there are (a `-q .files` prints one array a page, which no single
    json.loads reads past the API's 300 files)."""
    if sha not in _commits:
        try:
            parents = gh_lines("api", f"repos/{repo}/commits/{sha}", "--paginate", "-q", ".parents[0]")
            files = gh_lines("api", f"repos/{repo}/commits/{sha}", "--paginate", "-q", ".files[]")
            _commits[sha] = (parents[0]["sha"] if parents else None,
                             {f["filename"]: f.get("sha") for f in files})
        except (RuntimeError, TypeError, KeyError, json.JSONDecodeError):
            _commits[sha] = None
    return _commits[sha]


class Unreadable(Exception):
    """GitHub would not tell a run's jobs, even after the retries."""


def jobs_of(repo, run_id, cache={}):
    key = (repo, run_id)
    if key not in cache:
        try:
            cache[key] = gh("run", "view", str(run_id), "-R", repo, "--json", "jobs")["jobs"]
        except (RuntimeError, TypeError, KeyError, json.JSONDecodeError) as e:
            raise Unreadable(f"cannot read the jobs of run {run_id}: {e}") from None
    return cache[key]


_kinds = {}


def cancelled_kind(repo, j):
    """What a job concluded `cancelled` was, by the annotations on its check
    run (a job's databaseId is its check run's id): "limit", "no runner",
    "outside" or "unread" (no annotation says, or the call failed)."""
    key = (repo, j.get("databaseId"))
    if key not in _kinds:
        kind = "unread"
        try:
            notes = gh("api", f"repos/{repo}/check-runs/{j['databaseId']}/annotations") or []
            msgs = [n.get("message") or "" for n in notes]
            for name, pat in (("limit", LIMIT), ("no runner", NO_RUNNER), ("outside", OUTSIDE)):
                if any(pat.search(m) for m in msgs):
                    kind = name
                    break
        except (RuntimeError, TypeError, KeyError, json.JSONDecodeError):
            pass
        _kinds[key] = kind
    return _kinds[key]


def failed_jobs(repo, run_id):
    return [(n, step) for n, step, _ in read_jobs(repo, run_id)[0]]


def read_jobs(repo, run_id):
    """(failed, others): failed is (name, failing step, ended by its limit)
    for every job that failed or hit its time limit; others is (name, kind)
    for the cancelled jobs that were never given a runner or whose
    annotations say nothing."""
    failed, others = [], []
    jobs = jobs_of(repo, run_id)
    # a run the lander cancelled holds some twenty cancelled jobs: their
    # annotations are asked together, not one after the other (274 calls in
    # about 8 minutes one by one on 2026-12-07)
    todo = [j for j in jobs if j["conclusion"] == "cancelled" and (repo, j.get("databaseId")) not in _kinds]
    if len(todo) > 1:
        with ThreadPoolExecutor(8) as pool:
            list(pool.map(lambda j: cancelled_kind(repo, j), todo))
    for j in jobs:
        if j["conclusion"] == "cancelled":
            kind = cancelled_kind(repo, j)
            if kind == "limit":
                steps = [s["name"] for s in j["steps"] if s["conclusion"] == "cancelled"]
                failed.append((j["name"], steps[0] if steps else "(no step: job-level cancelled)", True))
            elif kind in ("no runner", "unread"):
                others.append((j["name"], kind))
            continue
        if j["conclusion"] in NOT_FAILURES:
            continue
        steps = [s["name"] for s in j["steps"] if s["conclusion"] not in NOT_FAILURES]
        failed.append((j["name"], steps[0] if steps else f"(no step: job-level {j['conclusion']})", False))
    return failed, others


def passed_job(repo, run_id, name):
    return {j["name"]: j["conclusion"] for j in jobs_of(repo, run_id)}.get(name) == "success"


def pr_of(branch):
    m = re.search(r"/pr-(\d+)-", branch)
    return m.group(1) if m else None


def merge_group_verdict(repo, r, later, job):
    pr = pr_of(r["headBranch"])
    for x in later:
        if x["event"] == "merge_group" and pr and pr_of(x["headBranch"]) == pr and passed_job(repo, x["databaseId"], job):
            mine, theirs = commit_of(repo, r["headSha"]), commit_of(repo, x["headSha"])
            if mine is None or theirs is None:
                return "unknown", "commit gone"
            (pa, fa), (pb, fb) = mine, theirs
            changed = {p for p in set(fa) ^ set(fb)}
            if pa is not None and pa == pb:
                changed |= {p for p in set(fa) & set(fb) if fa[p] != fb[p]}
            owned = sorted(p for p in changed if owns(job, p))
            if owned:
                return "fixed", f"pr-{pr} changed {owned[0]} (run {x['databaseId']})"
            why = "passed unchanged" if not changed else "passed over a moved base or with docs/lockfiles changed only"
            return "unfixed", f"pr-{pr} {why} (run {x['databaseId']})"
    return "open", ""


def push_verdict(repo, r, later, job):
    owned = []
    for x in later:
        if x["event"] not in ("push", "schedule"):
            continue
        c = commit_of(repo, x["headSha"])
        owned += [p for p in (c[1] if c else {}) if owns(job, p)]
        if passed_job(repo, x["databaseId"], job):
            if owned:
                return "fixed", f"{x['headSha'][:8]} touched {sorted(owned)[0]}"
            return "unfixed", f"passed at {x['headSha'][:8]} with no change the job's area owns"
    return "open", ""


def ledger(repo, n):
    allruns = []
    # ci.yml's push run on main starts only when a lockfile, the toolchain
    # or the workflow changed: its scheduled run is main's whole run.
    for ev in ("push", "schedule", "merge_group"):
        allruns += runs(repo, ev, n * 3)
    # push runs on branches other than main are not the ledger's.
    allruns = [r for r in allruns if r["status"] == "completed"
               and (r["event"] == "merge_group" or r["headBranch"] == "main")]
    allruns.sort(key=lambda r: r["createdAt"], reverse=True)
    # The window is the newest n runs, a cancelled one counting only if a job
    # in it failed (the lander cancels a failed group's run). That is read
    # from its jobs, so only down to the window's end: walking newest first
    # stops at the nth run, and an older cancelled run is never fetched.
    window = []
    for r in allruns:
        if len(window) == n:
            break
        if r["conclusion"] == "cancelled" and not failed_jobs(repo, r["databaseId"]):
            continue
        window.append(r)
    ordered = sorted(window, key=lambda r: r["createdAt"])  # oldest first, for "later"

    rows, notes = [], []
    for r in window:
        if r["conclusion"] == "success":
            continue
        failed, others = read_jobs(repo, r["databaseId"])
        notes += [{"run": r["databaseId"], "event": r["event"], "sha": r["headSha"][:8], "job": n,
                   "kind": k, "title": r["displayTitle"][:60]} for n, k in others]
        later = [x for x in ordered if x["createdAt"] > r["createdAt"]]
        for job, step, limit in failed:
            hand = CORRECTED_BY_HAND.get((r["databaseId"], job))
            if hand:
                verdict = "corrected"
                by = (f"({hand['who']}, {hand['date']}) fixed by "
                      f"{hand['fixed_by']}; {hand['why']}")
            elif r["event"] == "merge_group":
                verdict, by = merge_group_verdict(repo, r, later, job)
            else:
                verdict, by = push_verdict(repo, r, later, job)
            rows.append({"run": r["databaseId"], "event": r["event"], "title": r["displayTitle"][:60],
                         "sha": r["headSha"][:8], "job": job, "step": step,
                         "cancelled": r["conclusion"] == "cancelled", "limit": limit,
                         "infra": bool(INFRA.match(step)), "verdict": verdict, "by": by})
    return window, rows, notes


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("-n", type=int, default=50, help="completed runs to read (default 50)")
    ap.add_argument("--repo", default="fennec-db/fennecdb")
    ap.add_argument("--json", action="store_true")
    a = ap.parse_args()
    try:
        window, rows, notes = ledger(a.repo, a.n)
    except (Unreadable, RuntimeError) as e:
        # RuntimeError: the list of runs itself (or a call outside a run's jobs) failed
        print(f"ci_flakes: {str(e)[:300]}; the ledger is not read (GitHub's API is failing: try again later)",
              file=sys.stderr)
        return 2
    no_runner = [x for x in notes if x["kind"] == "no runner"]
    unread = [x for x in notes if x["kind"] == "unread"]

    if a.json:
        json.dump({"rows": rows, "never_given_a_runner": no_runner, "annotations_unread": unread},
                  sys.stdout, indent=1)
        print()
        return 0
    print(f"{len(window)} completed ci.yml runs (push and schedule on main, merge_group), "
          f"{window[-1]['createdAt'][:10]} to {window[0]['createdAt'][:10]}" if window else "no runs")
    for x in rows:
        print(f"- {x['event']:11} run {x['run']} {x['sha']} {x['job']!r} step {x['step']!r}"
              f"{' [infra]' if x['infra'] else ''}{' [run cancelled after]' if x['cancelled'] else ''}{' [ended by its time limit]' if x['limit'] else ''}: "
              f"{'corrected by hand' if x['verdict'] == 'corrected' else x['verdict']} {x['by']}  ({x['title']})")
    unfixed = [x for x in rows if x["verdict"] in ("unfixed", "open", "unknown")]
    print(f"failed runs {len({x['run'] for x in rows})}, failed jobs {len(rows)}, "
          f"fixed by a commit {sum(x['verdict'] == 'fixed' for x in rows)}, "
          f"corrected by hand {sum(x['verdict'] == 'corrected' for x in rows)}, "
          f"without a fixing commit {len(unfixed)} (infra steps among them {sum(x['infra'] for x in unfixed)})")
    print(f"jobs never given a runner {len(no_runner)} (not failures, but each drops a merge group)"
          + "".join(f"\n  - run {x['run']} {x['sha']} {x['job']!r}" for x in no_runner))
    if unread:
        print(f"cancelled jobs whose annotations could not be read {len(unread)} (judged as not failures): "
              + ", ".join(f"run {x['run']} {x['job']!r}" for x in unread))
    return 1 if unfixed else 0


if __name__ == "__main__":
    sys.exit(main())
