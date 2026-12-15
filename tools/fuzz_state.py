#!/usr/bin/env python3
"""Each fuzz target's runs since its code last changed, read off fuzz.yml's runs.

    tools/fuzz_state.py [--rev REV] [--repo fennec-db/fennecdb] [--need 10000000]

The 1.0 plan asks each target of crates/fennec-fuzz for 10 million runs since
its code last changed, and no finding open (RELEASING.md's 1.0 check 8). This
says, for each target `fennec-fuzz names` lists at REV (default HEAD), how
many it has:

  * A target's code is the sources its run reaches, found here rather than
    listed by hand (`reach`): the fuzzer itself (crates/fennec-fuzz's
    manifest and src/), each workspace crate whose paths (`fennec_http::`)
    an item of targets.rs it reaches names -- from its registry entry,
    through every item named in a body it reached, by name, so a name
    shared with another item only takes in more -- with fennec-core, whose
    prelude the file takes whole, and every crate the fuzzer's other files
    or targets.rs's own `use` lines name; each such crate's manifest,
    build.rs and src/, and those of every workspace crate its manifest
    depends on (optional ones too), and any file a `#[path]` module it
    reaches compiles (fennec-tls's end_point.rs), and the workspace's
    manifest, which says the features each crate is built with and the
    fuzzer's profile. Seeds, tests, benches, examples and docs are not code.
  * Its fingerprint at a commit is the hash of `git ls-tree -r` over those
    paths there, the set REV's reach names (a crate's dependencies are in
    its manifest, so the same manifest at two commits is the same set).
  * It reads every completed run of fuzz.yml and every attempt of each (a
    job run again hides the one before from GitHub's listing unless asked
    for `filter=all`), and keeps each job of a run whose commit is REV or
    behind it -- the weekly run on main, or one dispatched on a commit that
    landed -- and whose target's fingerprint there is REV's: the runs a job
    that passed says it made ("fennec-fuzz: <target>: N runs from seed S"),
    the most of each seed once (one seed's runs are its inputs again, an
    attempt's too), added up.
  * Each job of those runs that failed in its fuzz step, at any code, is
    open until a line of crates/fennec-fuzz/cleared.txt at REV names it
    (`CLEARED`): a finding ("... at run N, its input ... made again by"), or
    a failure saying none -- a process killed past its memory, which a
    leak `detect_leaks=0` lets grow would be, or a runner lost -- alike. A
    maintainer accounts for it -- a finding's input made at the commit its
    run tested (`fennec-fuzz reproduce`) and replayed on REV (`fennec-fuzz
    replay`), a silent failure read in its log -- and names its job there.
    A job that failed before its fuzz step (the checkout, the toolchain)
    ran no fuzzer and is only not counted.

Exit 0 when every target has --need runs and every failed job is cleared, 1
otherwise, 2 when GitHub, git or the ledger could not be read. A job's log
is GitHub's for 90 days: a passing job whose log is gone counts nothing, and
a failed one stays open, unread, till the ledger names it. Standard library,
git and `gh` (authenticated) only; docs/design/conventions.md#fuzzing.
"""
import argparse
import hashlib
import json
import os
import posixpath
import re
import subprocess
import sys
import tomllib

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
FUZZ = "crates/fennec-fuzz"
TARGETS_RS = FUZZ + "/src/targets.rs"
NEED = 10_000_000
# The failed jobs a maintainer has accounted for, read at REV.
CLEARED = FUZZ + "/cleared.txt"
# fuzz.yml's step that builds and runs the fuzzer; a step failing before it
# ran none.
FUZZ_STEP = "Fuzz "

# A top-level item's first line, past its visibility and qualifiers.
ITEM = re.compile(
    r"(?:pub(?:\([a-z]+\))? )?(?:(?:async|unsafe|const|extern(?: \"C\")?) )*"
    r"(fn|static|const|struct|enum|impl|mod|type|trait|use|macro_rules!)\b")
# A name an item's code uses: not a field, a method or a path's later
# segment (`fennec_core::json::parse`, `.image()`), which name no item of
# the file's own.
WORD = re.compile(r"(?<![.:\w])[A-Za-z_]\w*")
CRATE = re.compile(r"\bfennec_([a-z]+)::")
PATH_ATTR = re.compile(r'#\[path = "([^"]+)"\]')
RUNS_LINE = re.compile(r"fennec-fuzz: ([a-z_]+): (\d+) runs from seed (\d+), corpus ")
FINDING_LINE = re.compile(
    r"fennec-fuzz: ([a-z_]+): .* at run (\d+), its input \d+ bytes of fnv ([0-9a-f]+); made again by")
JOB_NAME = re.compile(r"fuzz \(([a-z_]+),")
LEDGER_LINE = re.compile(r"(\d+) ([a-z_]+): (\S.*)")


class Unread(Exception):
    """GitHub or git could not be read: exit 2."""


def git(root, *args, ok=(0,)):
    r = subprocess.run(["git", "-C", root, *args], capture_output=True, text=True)
    if r.returncode not in ok:
        raise Unread(f"git {' '.join(args)}: {r.stderr.strip()}")
    return r


def show(root, rev, path):
    return git(root, "show", f"{rev}:{path}").stdout


def crate_dir(name):
    """`fennec_http` or `fennec-http` -> crates/fennec-http."""
    return "crates/" + name.replace("_", "-")


# ------------------------------------------------------------------ reach

def lex(text):
    """The text with its comments and its literals' contents blanked, lines
    kept, and for each line whether it starts inside a string or a block
    comment: Rust's lexing read as far as an item's bounds and names need."""
    out, flags, i, n = [], [False], 0, len(text)
    state, depth, hashes = None, 0, 0

    def blank(a, b):
        out.append("".join(ch if ch == "\n" else " " for ch in text[a:b]))

    while i < n:
        c = text[i]
        if c == "\n":
            flags.append(state is not None)
            out.append(c)
            i += 1
        elif state == "str":
            # An escape's character skipped, but a newline: it is a line's.
            step = 2 if c == "\\" and text[i + 1:i + 2] != "\n" else 1
            if c == '"':
                state, step = None, 1
                out.append(c)
            else:
                blank(i, i + step)
            i += step
        elif state == "raw":
            if text.startswith('"' + "#" * hashes, i):
                out.append(text[i:i + 1 + hashes])
                state, i = None, i + 1 + hashes
            else:
                blank(i, i + 1)
                i += 1
        elif state == "comment":
            step = 2 if text.startswith(("/*", "*/"), i) else 1
            depth += {"/*": 1, "*/": -1}.get(text[i:i + 2], 0) if step == 2 else 0
            state = None if depth == 0 else state
            blank(i, i + step)
            i += step
        elif text.startswith("//", i):
            j = text.find("\n", i)
            j = n if j < 0 else j
            blank(i, j)
            i = j
        elif text.startswith("/*", i):
            state, depth = "comment", 1
            blank(i, i + 2)
            i += 2
        else:
            raw = re.match(r'b?r(#*)"', text[i:i + 300])
            if raw and (i == 0 or not (text[i - 1].isalnum() or text[i - 1] == "_")):
                state, hashes = "raw", len(raw.group(1))
                out.append(text[i:i + raw.end()])
                i += raw.end()
            elif c == '"':
                state = "str"
                out.append(c)
                i += 1
            elif c == "'":
                # A character, its escape read whole, or else a lifetime.
                ch = re.match(r"'(?:\\(?:u\{[0-9a-fA-F]+\}|x[0-9a-fA-F]{2}|.)|[^\\'\n])'", text[i:i + 12])
                step = ch.end() if ch else 1
                out.append("' '" if ch else c)
                out.append(" " * (step - 3) if ch and step > 3 else "")
                i += step
            else:
                out.append(c)
                i += 1
    return "".join(out), flags


def items_of(text):
    """targets.rs's top-level items: each a dict of the names it answers
    to, its code (comments and literals blanked) and the files its
    `#[path]` names. Its tests are an item too, reached only where code
    names it: a `#[cfg(test)]` stops no reading."""
    code, within = lex(text)
    lines, coded = text.split("\n"), code.split("\n")
    items, attrs = [], []
    for n, line in enumerate(lines, 1):
        if within[n - 1] or not line or line[0] in " \t)]}{" or re.match(r"where\b", line):
            # Inside an item: its body, a string or comment running onto
            # column 0, a signature's end, its `where` or its body's braces.
            if items:
                items[-1]["code"].append(coded[n - 1])
            continue
        if line.startswith("//"):
            continue
        if line.startswith("#[") or line.startswith("#!["):
            attrs.append(line)
            continue
        m = ITEM.match(line)
        if not m:
            raise ValueError(f"{TARGETS_RS}:{n}: a line at column 0 that starts no item: {line!r}")
        kind, head = m.group(1), coded[n - 1].split("{", 1)[0]
        if kind == "impl":
            # Its type's and trait's names, not the paths they are in.
            head = re.sub(r"\b\w+::", "", head)
            names = set(WORD.findall(head)) - {"impl", "for", "pub", "unsafe", "where", "_"}
        elif kind == "use":
            names = set()
        else:
            after = re.sub(r"^mut\s+", "", line[m.end():].strip().lstrip("!").strip())
            w = re.match(r"\w+", after)
            names = {w.group(0)} if w else set()
        paths = {p.group(1) for a in attrs for p in [PATH_ATTR.match(a)] if p}
        items.append({"kind": kind, "names": names, "code": [coded[n - 1]], "paths": paths})
        attrs = []
    for it in items:
        # A path through the file's own module names its item.
        it["code"] = re.sub(r"\b(?:crate::targets|self|super)::", "", "\n".join(it["code"]))
    return items


def reach(text, others=()):
    """Each target's (crates whose paths its code names, files its `#[path]`
    modules compile), from targets.rs's text and the text of the fuzzer's
    other source files, whose crates every target reaches."""
    items = items_of(text)
    by_name = {}
    for it in items:
        for name in it["names"]:
            by_name.setdefault(name, []).append(it)
    everywhere = {"fennec-core"}  # `use fennec_core::prelude::*;`
    for it in items:
        if it["kind"] == "use":
            everywhere |= {"fennec-" + x for x in CRATE.findall(it["code"])}
    for o in others:
        everywhere |= {"fennec-" + x for x in CRATE.findall(lex(o)[0])}
    registry = by_name.get("TARGETS")
    if not registry:
        raise ValueError(f"{TARGETS_RS}: no `TARGETS` registry")
    raw = text[text.index("pub static TARGETS"):]
    names = re.findall(r'\n    Target \{\n        name: "([a-z_]+)",', raw[:raw.index("\n];")])
    entries = re.split(r"\n    Target \{", registry[0]["code"])[1:]
    if len(names) != len(entries):
        raise ValueError(f"{TARGETS_RS}: {len(entries)} registry entries, {len(names)} of them named first")
    out = {}
    for name, entry in zip(names, entries):
        crates = set(everywhere) | {"fennec-" + x for x in CRATE.findall(entry)}
        files = set()
        seen, todo = set(), set(WORD.findall(entry))
        while todo:
            w = todo.pop()
            if w in seen or w not in by_name:
                continue
            seen.add(w)
            for it in by_name[w]:
                crates |= {"fennec-" + x for x in CRATE.findall(it["code"])}
                files |= {posixpath.normpath(posixpath.join(FUZZ, "src", p)) for p in it["paths"]}
                todo |= set(WORD.findall(it["code"])) - seen
        # The fuzzer's own sources are a target's whole; its manifest's
        # dependencies are every target's crates, not this one's.
        out[name] = (crates - {"fennec-fuzz"}, files)
    return out


def depends(root, rev, crates):
    """The crates and every workspace crate their manifests at `rev` depend
    on, optional ones too (a dev-dependency builds no fuzzer)."""
    out, todo = set(), set(crates)
    while todo:
        c = todo.pop()
        if c in out:
            continue
        out.add(c)
        manifest = tomllib.loads(show(root, rev, crate_dir(c) + "/Cargo.toml"))
        tables = [manifest.get("dependencies", {}), manifest.get("build-dependencies", {})]
        for t in manifest.get("target", {}).values():
            tables += [t.get("dependencies", {}), t.get("build-dependencies", {})]
        for t in tables:
            todo |= {d for d in t if d.startswith("fennec-")}
    return out


def code_paths(root, rev):
    """Each target at `rev` and the paths its code is, sorted."""
    text = show(root, rev, TARGETS_RS)
    listed = git(root, "ls-tree", "--name-only", rev, FUZZ + "/src/").stdout.split()
    others = [show(root, rev, p) for p in listed if p.endswith(".rs") and p != TARGETS_RS]
    out = {}
    for target, (crates, files) in reach(text, others).items():
        paths = {"Cargo.toml", FUZZ + "/Cargo.toml", FUZZ + "/src"} | files
        for c in depends(root, rev, crates):
            d = crate_dir(c)
            paths |= {d + "/Cargo.toml", d + "/build.rs", d + "/src"}
        out[target] = sorted(paths)
    return out


_listed = {}


def fingerprint(root, commit, paths):
    """The hash of what those paths hold at `commit`."""
    key = (commit, tuple(paths))
    if key not in _listed:
        listed = git(root, "ls-tree", "-r", "--full-tree", commit, "--", *paths).stdout
        _listed[key] = hashlib.sha256("\n".join(sorted(listed.splitlines())).encode()).hexdigest()[:16]
    return _listed[key]


# ----------------------------------------------------------------- GitHub

def _gh(*args):
    r = subprocess.run(["gh", *args], capture_output=True, text=True)
    if r.returncode != 0:
        raise Unread(f"gh {' '.join(args)}: {r.stderr.strip()}")
    return r.stdout


def gh_json(path, **fields):
    args = ["api", "-X", "GET", path] + [a for k, v in fields.items() for a in ("-f", f"{k}={v}")]
    return json.loads(_gh(*args))


PAGE = 100  # GitHub's most a page


def gh_all(path, key, **fields):
    """Every item of a listing GitHub gives a page at a time."""
    out, page = [], 1
    while True:
        got = gh_json(path, per_page=PAGE, page=page, **fields)
        items = got.get(key, [])
        out += items
        if not items or len(out) >= got.get("total_count", 0):
            return out
        page += 1


def gh_text(path):
    """A job's log, or None where GitHub no longer keeps it."""
    try:
        return _gh("api", path)
    except Unread as e:
        if re.search(r"HTTP 4(04|10)", str(e)):
            return None
        raise


def read_log(text, target):
    """(seed, runs) a passing job said, and its findings' (run, fnv)."""
    said, found = None, []
    for line in (text or "").splitlines():
        m = RUNS_LINE.search(line)
        if m and m.group(1) == target:
            said = (int(m.group(3)), int(m.group(2)))
        m = FINDING_LINE.search(line)
        if m and m.group(1) == target:
            found.append((int(m.group(2)), m.group(3)))
    return said, found


# ------------------------------------------------------------------ state

def cleared(root, rev):
    """The ledger at `rev`: {(job id, target): how it was accounted for}."""
    r = git(root, "show", f"{rev}:{CLEARED}", ok=(0, 128))
    return ledger(r.stdout if r.returncode == 0 else "")


def ledger(text):
    """A ledger's lines read: {(job id, target): how it was accounted for}.
    Its own function so the repository's test reads the file as it stands,
    before its line is committed."""
    out = {}
    for n, line in enumerate(text.splitlines(), 1):
        if not line.strip() or line.startswith("#"):
            continue
        m = LEDGER_LINE.fullmatch(line.strip())
        if not m:
            raise ValueError(f"{CLEARED}:{n}: not `<job id> <target>: how it was accounted for`: {line!r}")
        out[(int(m.group(1)), m.group(2))] = m.group(3)
    return out


def fuzzed(job):
    """Whether a failed job reached its fuzz step: no step before it failed."""
    for step in job.get("steps") or []:
        if step.get("name", "").startswith(FUZZ_STEP):
            return True
        if step.get("conclusion") == "failure":
            return False
    return True


def state(root, repo, rev, need=NEED):
    """Each target's runs at REV's code, the jobs counted and every job that
    failed in its fuzz step, open or cleared."""
    rev = git(root, "rev-parse", "--verify", rev + "^{commit}").stdout.strip()
    paths = code_paths(root, rev)
    at = {t: fingerprint(root, rev, p) for t, p in paths.items()}
    ledger = cleared(root, rev)
    seeds = {t: {} for t in paths}
    counted = {t: [] for t in paths}
    failures, skipped = [], []
    # Every run, never the last few: a failure is open until the ledger
    # names it, however many weeks have run since.
    for run in gh_all(f"repos/{repo}/actions/workflows/fuzz.yml/runs", "workflow_runs", status="completed"):
        sha, rid = run["head_sha"], run["id"]
        anc = git(root, "merge-base", "--is-ancestor", sha, rev, ok=(0, 1, 128)).returncode
        if anc != 0:
            skipped.append(f"run {rid} at {sha[:8]}: {'not behind REV' if anc == 1 else 'not in this clone'}")
            continue
        # Every attempt's jobs: by default GitHub lists the last attempt's
        # alone, and a job run again would hide what the one before found.
        for job in gh_all(f"repos/{repo}/actions/runs/{rid}/jobs", "jobs", filter="all"):
            m = JOB_NAME.match(job.get("name", ""))
            if not m or m.group(1) not in paths:
                continue
            t, jid, conclusion = m.group(1), job["id"], job.get("conclusion")
            same = fingerprint(root, sha, paths[t]) == at[t]
            where = f"run {rid}'s {t}" + (f" (attempt {job['run_attempt']})" if job.get("run_attempt", 1) > 1 else "")
            log = f"repos/{repo}/actions/jobs/{jid}/logs"
            if conclusion == "failure" and fuzzed(job):
                # Open at any code: a finding at earlier code may be at
                # REV's still, and a failure saying none is unexplained.
                f = {"target": t, "job": jid, "run": rid, "attempt": job.get("run_attempt", 1), "sha": sha,
                     "same": same, "url": job.get("html_url", ""), "cleared": ledger.get((jid, t)), "found": None, "log": None}
                if f["cleared"] is None:
                    text = gh_text(log)
                    f["found"] = read_log(text, t)[1] if text is not None else None
                    f["log"] = text is not None
                failures.append(f)
                continue
            if not same:
                continue  # other code's runs count nothing
            if conclusion != "success":
                # Cancelled -- past its timeout among them --, skipped, or
                # failed before its fuzzer ran: no line says its runs.
                skipped.append(f"{where} {conclusion}: nothing counted {job.get('html_url', '')}")
                continue
            text = gh_text(log)
            if text is None:
                skipped.append(f"{where}: its log is gone")
                continue
            said = read_log(text, t)[0]
            if not said:
                skipped.append(f"{where} passed saying no count: its runs not counted {job.get('html_url', '')}")
                continue
            seed, n = said
            seeds[t][seed] = max(n, seeds[t].get(seed, 0))
            if (rid, sha, seed, n) not in counted[t]:  # a passed job an attempt again carries
                counted[t].append((rid, sha, seed, n))
    totals = {t: sum(s.values()) for t, s in seeds.items()}
    return {"rev": rev, "fingerprints": at, "totals": totals, "counted": counted,
            "failures": failures, "skipped": skipped,
            "ok": all(v >= need for v in totals.values()) and all(f["cleared"] for f in failures)}


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--rev", default="HEAD", help="the commit whose code is asked about (HEAD)")
    ap.add_argument("--repo", default="fennec-db/fennecdb")
    ap.add_argument("--need", type=int, default=NEED, help="runs each target needs (10 000 000)")
    a = ap.parse_args(argv)
    try:
        s = state(ROOT, a.repo, a.rev, a.need)
    except (Unread, ValueError) as e:
        print(f"fuzz_state: {e}", file=sys.stderr)
        return 2
    print(f"fuzz targets at {s['rev'][:12]}: runs since each one's code last changed (need {a.need:,})")
    for t, total in s["totals"].items():
        jobs = ", ".join(f"run {rid} seed {seed}: {n:,}" for rid, _, seed, n in s["counted"][t]) or "no run"
        mark = "ok" if total >= a.need else "SHORT"
        print(f"  {t:<19} code {s['fingerprints'][t]}  {total:>12,}  {mark:<5}  {jobs}")
    for f in s["failures"]:
        job = (f"{f['target']} job {f['job']}, run {f['run']}"
               + (f" attempt {f['attempt']}" if f["attempt"] > 1 else "")
               + f" at {f['sha'][:8]} ({'this' if f['same'] else 'earlier'} code)")
        if f["cleared"]:
            print(f"  cleared: {job}: {f['cleared']}")
            continue
        if not f["log"]:
            what = "failed, its log gone"
        elif f["found"]:
            what = "; ".join(f"a finding at run {r}, fnv {fnv}" for r, fnv in f["found"])
        else:
            what = "failed in its fuzz step saying no finding"
        print(f"  OPEN: {job}: {what} {f['url']}")
    for line in s["skipped"]:
        print(f"  not counted: {line}")
    if any(not f["cleared"] for f in s["failures"]):
        print(f"an OPEN job is accounted for and named in {CLEARED} (RELEASING.md's 1.0 check 8): a finding's "
              "input made at the commit its run tested, `fennec-fuzz reproduce`, and replayed on this one, "
              "`fennec-fuzz replay`")
    print("every target has its runs and every failed job is cleared" if s["ok"] else "NOT YET: see the lines above")
    return 0 if s["ok"] else 1


if __name__ == "__main__":
    sys.exit(main())
