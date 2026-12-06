#!/usr/bin/env python3
"""What a release attaches and the registries are sent, each file held to
its ceiling before anything is published: tools/size-budgets.json's
`assets`, whose `about` says where each figure is from.

    python3 tools/size_check.py --release DIR [--summary FILE]
    python3 tools/size_check.py --of GROUP[,GROUP...] [--some] [--summary FILE] PATH...
    python3 tools/size_check.py --ceilings

The binaries and the browser module are held to their budgets by CI as
they are built (tools/size_budgets.py), and the native library to
integrations/ffi-sizes.md. An asset is an archive of them made on release
day by other steps, and a wrong archive -- debug info left in, a file
packed twice, a directory too many -- is met by a user first. So each file
is held where it is in hand, before the step that publishes it:

    release   release.yml's `sizes` job, over what its builds made, before
              `publish` drafts the release or `image-push` pushes an image
              (`--release DIR`; with `--some` where the run is a branch's
              dispatch for a tag, whose tree may build fewer); and the
              twelve of its archives CI packs on every change as a
              release does, each in the job that packed it (`--some`):
              ci.yml's `windows (release zip)`, a zip and its symbols a
              leg, `linux (C library)`'s two tarballs, the symbols
              `build` packs for x86_64 Linux and `symbols (macOS)` for
              the two Macs, and the mobile jobs' AAR and two XCFramework
              zips
    desktop   desktop.yml's build jobs, each over the download it made,
              before it is kept for the attach jobs (`--some`)
    pypi npm  integrations/packages.sh, over what it packed: CI's
              integrations job on every change, packages.yml's `build`
              before anything is published
    nuget     integrations/dotnet/package.sh, the same two
    maven pub packages.yml's `maven` and `pub`, before their upload, by
              the ceilings of the workflow's own commit

A PATH is a file, or a directory whose files are taken (none below it).
Each file is held by its name to every pattern of the groups named that
matches it (`fnmatch`, case kept), and one past a ceiling fails the run,
naming the file, its bytes and the ceiling.

A file matching no pattern does not fail: a new artifact on release day is
no error. It is printed as unheld, so that the run's summary says what
went out under no ceiling. A checksum (`SHA256SUMS`, `*.checksum`) is no
archive and is listed apart.

A pattern matching no file fails, unless `--some` says the run has only
some of its groups' files in hand (a desktop job makes one download of
five). The patterns are the names the tree's own workflows give their
files -- tools/test_size_check.py holds them to `tools/release-verify.sh
--assets`, one asset a pattern -- so where a group is whole, a pattern with
no file means a file is missing from what is about to be published, or was
renamed and is among the unheld: said only in a green run's log, its
ceiling would be lost in silence. With `--some` a run that holds no file
at all fails, for the same reason: the one file a job made was renamed.
And wherever a file given is unheld, in that run too, the patterns holding
no file are said under the unheld, a line a group (`lost`): that file may
be one of them renamed -- an archive a branch names differently, in its
dispatch for a tag -- and nothing else would name the ceiling it lost. A
run whose files are all held says nothing of the patterns it has no file
for: a desktop job's four.

A ceiling is the entry's measurement and room over it (`ceiling_for`): a
tenth, and never under 16 KiB. Where the entry names a figure CI holds on
every change (`with`: `binaries`, `module`, `library`) the measurement is
first scaled by how far that figure has moved since (`at`), so an archive
of the binaries moves with them and its ceiling is never a release
behind. An entry may instead name the ceiling another check holds
(`ceiling`: the Flutter plugin's, tools/flutter_archive_check.py's).

`--ceilings` prints every ceiling as the tree gives it today.
"""

import fnmatch
import json
import math
import os
import re
import sys
from fractions import Fraction

HERE = os.path.dirname(os.path.abspath(__file__))
FILE = os.path.join(HERE, "size-budgets.json")
LIBRARY = os.path.join(HERE, "..", "integrations", "ffi-sizes.md")

# What a release attaches that is a sum, not an archive: 65 bytes, and a
# line an asset. Listed apart from the unheld, which are what a reader of
# the run's summary is to look at.
CHECKSUMS = ("SHA256SUMS", "*.checksum")

# The room over a measurement. A ceiling is for the wrong archive, which is
# never a little wrong: 0.2.0's Flutter plugin, the library packed under two
# directories and three times in each, was 34.5 MB where it is 13.8. A
# tenth is under any of that and over what moves an archive that is right,
# which is how its figure's bytes compress: the eight archives of the
# binaries 0.1.12 attached, scaled by the binaries' growth to 0.2.0 (+56%),
# came out 1.0% to 1.6% under what 0.2.0 attached
# (docs/design/integrations.md#asset-ceilings). It can err the other way:
# the studio's files embedded as gzip took 1.4% off the binaries and left
# their archives 0.3% larger, the three measured 1.5% to 2.2% over what
# the scaling gives and 7.1% to 7.7% under their ceilings (the same
# section).
ROOM = Fraction(1, 10)
# Never under this: a tenth of the React package's 3.5 KB is 346 bytes, one
# hook's worth, and a package of sources that gained a file would stop a
# release. What goes wrong with one is megabytes: node_modules, a build
# directory, the module packed into a package that only imports it.
FLOOR = 16 * 1024

# integrations/ffi-sizes.md's rows, as integrations/ffi_sizes_check.py
# reads them: the stripped shared library of each target, which CI's mobile
# jobs hold within 1%.
LIBRARY_ROW = re.compile(r"^\| `([^`]+)` \| [\d.]+ MB \((\d+) bytes\) \|$", re.M)


def library_rows(path=LIBRARY):
    with open(path, encoding="utf-8") as f:
        return {target: int(size) for target, size in LIBRARY_ROW.findall(f.read())}


def figures(data, library=LIBRARY):
    """The figures CI holds on every change that an asset's bytes move
    with, each read only where an entry names it: what `fennec` and
    `fennec-server` measure, what a page downloads of the module and the
    client, gzipped, and the native library's nine targets."""
    return {
        "binaries": lambda: data["binaries"]["fennec"]["measured"] + data["binaries"]["fennec-server"]["measured"],
        "module": lambda: (data["browser"]["fennec.wasm"]["gzip"]["measured"]
                           + data["browser"]["client"]["gzip"]["measured"]),
        "library": lambda: sum(library_rows(library).values()),
    }


def ceiling_for(base):
    """The ceiling of an asset standing at `base` bytes: a tenth over it
    and never under 16 KiB, rounded up to a thousand bytes. In fractions:
    a float's tenth of 900 000 is a hair over 90 000, and a thousand bytes
    more of ceiling."""
    base = Fraction(base)
    return math.ceil(max(base * (1 + ROOM), base + FLOOR) / 1000) * 1000


def ceiling(entry, figs):
    """`(ceiling, how)` for an entry: the bytes its file may be, and the
    words a table says it in."""
    if "ceiling" in entry:
        return entry["ceiling"], entry["held"]
    measured = entry["measured"]
    if "with" not in entry:
        return ceiling_for(measured), f"{measured} and room"
    now = figs[entry["with"]]()
    return (ceiling_for(Fraction(measured * now, entry["at"])),
            f"{measured}, `{entry['with']}` at {now / entry['at'] - 1:+.2%} since, and room")


def again(group, pattern, entry, size, figs):
    """What to write for an asset whose bytes are meant."""
    if "ceiling" in entry:
        return f"its ceiling is {entry['held']}, raised there and in this entry"
    write = f'"measured": {size}'
    if "with" in entry:
        write += f', "at": {figs[entry["with"]]()}'
    return f'{write} under "assets" -> "{group}" -> "{pattern}" in tools/size-budgets.json'


def is_checksum(name):
    return any(fnmatch.fnmatchcase(name, p) for p in CHECKSUMS)


def gather(paths):
    """`(files, problems)`: each PATH's files as `(name, bytes)`, a
    directory giving the files in it and none below."""
    files, problems = [], []
    for path in paths:
        if os.path.isdir(path):
            inside = sorted(os.listdir(path))
            found = [os.path.join(path, n) for n in inside if os.path.isfile(os.path.join(path, n))]
            if not found:
                problems.append(f"{path}: a directory with no file in it")
            files += [(os.path.basename(p), os.path.getsize(p)) for p in found]
        elif os.path.isfile(path):
            files.append((os.path.basename(path), os.path.getsize(path)))
        else:
            problems.append(f"{path}: no such file or directory")
    return files, problems


def run(groups, files, figs, some=False):
    """`(rows, unheld, sums, problems)` for `files`, `(name, bytes)` each,
    against `groups`, `{group: {pattern: entry}}`. A row is `(name, bytes,
    ceiling, group, pattern, how)`, one for each pattern holding a file."""
    rows, unheld, sums, problems = [], [], [], []
    matched = set()
    for name, size in files:
        if is_checksum(name):
            sums.append((name, size))
            continue
        holds = [(group, pattern, entry) for group, entries in groups.items()
                 for pattern, entry in entries.items() if fnmatch.fnmatchcase(name, pattern)]
        if not holds:
            unheld.append((name, size))
        # Every pattern that matches holds the file: the lower ceiling is
        # the one it meets first, and neither entry is passed over.
        for group, pattern, entry in holds:
            matched.add((group, pattern))
            most, how = ceiling(entry, figs)
            rows.append((name, size, most, group, pattern, how))
            if size > most:
                problems.append(
                    f"{name}: {size} bytes, {size - most} past its ceiling of {most} (`{pattern}`, "
                    f"{(size - most) / most:+.2%}): read what the file holds before anything else -- debug "
                    f"info, a file twice, a directory too many -- and where the bytes are meant, "
                    f"{again(group, pattern, entry, size, figs)}, in a pull request that says what they buy")
    if some:
        if not rows:
            problems.append("no file given is held by a pattern of " + ", ".join(groups)
                            + ": the file this run made was renamed, or was not made")
    else:
        problems += [f"`{pattern}` ({group}): no file matches it: one is missing from what is about to be "
                     f"published, or was renamed and is unheld"
                     for group, entries in groups.items() for pattern in entries if (group, pattern) not in matched]
    return rows, unheld, sums, problems


def lost(groups, rows, unheld):
    """What an unheld file of a run with `--some` may have been renamed
    from: a line for each group naming its patterns that hold no file,
    and none where every file given is held. A line a group and not a
    pattern: a part of a group leaves most of its patterns without a file
    (a desktop job four of five, a job of CI's twenty or twenty-one of
    twenty-two), and they are read only beside a file that may be one of
    theirs."""
    if not unheld:
        return []
    holding = {(group, pattern) for _, _, _, group, pattern, _ in rows}
    given = len({name for name, *_ in rows}) + len(unheld)
    out = []
    for group, entries in groups.items():
        none = [f"`{pattern}`" for pattern in entries if (group, pattern) not in holding]
        if none:
            out.append(f"`{group}`: {given} file{'' if given == 1 else 's'} given, none held by {', '.join(none)}")
    return out


def table(rows, unheld, sums, losses=()):
    """The run as Markdown: what was held, then what was not, and under
    it what `lost` says the unheld may have been."""
    out = ["| file | bytes | ceiling | room left | held as |", "| --- | ---: | ---: | ---: | --- |"]
    for name, size, most, group, pattern, how in rows:
        out.append(f"| `{name}` | {size} | {most} | {most - size} | `{pattern}` ({group}): {how} |")
    if unheld:
        out += ["", "Unheld, matching no pattern of tools/size-budgets.json's `assets`:", ""]
        out += [f"- `{name}`, {size} bytes" for name, size in unheld]
    if losses:
        out += ["", "An unheld file that is an asset renamed has lost its ceiling, one of these:", ""]
        out += [f"- {line}" for line in losses]
    if sums:
        out += ["", "Checksums, which carry no ceiling: " + ", ".join(f"`{name}` ({size} bytes)" for name, size in sums)]
    return "\n".join(out) + "\n"


def ceilings(groups, figs):
    """Every ceiling as the tree gives it today, as Markdown."""
    out = ["| group | pattern | measured | ceiling | from |", "| --- | --- | ---: | ---: | --- |"]
    for group, entries in groups.items():
        for pattern, entry in entries.items():
            most, how = ceiling(entry, figs)
            out.append(f"| {group} | `{pattern}` | {entry['measured']} | {most} | {how} |")
    return "\n".join(out) + "\n"


def load(path=FILE):
    """`(groups, figs)` of a budgets file: its `assets` but for the
    section's own `about`."""
    with open(path, encoding="utf-8") as f:
        data = json.load(f)
    groups = {name: entries for name, entries in data["assets"].items() if name != "about"}
    return groups, figures(data)


def main(argv):
    names, some, summary, listing, paths = None, False, None, False, []
    args = list(argv)
    while args:
        arg = args.pop(0)
        if arg == "--release" and args:
            names, paths = ["release"], paths + [args.pop(0)]
        elif arg == "--of" and args:
            names = args.pop(0).split(",")
        elif arg == "--some":
            some = True
        elif arg == "--summary" and args:
            summary = args.pop(0)
        elif arg == "--ceilings":
            listing = True
        elif not arg.startswith("-"):
            paths.append(arg)
        else:
            sys.exit(__doc__)
    groups, figs = load()
    if listing and names is None and not paths:
        print(ceilings(groups, figs), end="")
        return 0
    if listing or not names or not paths:
        sys.exit(__doc__)
    unknown = [n for n in names if n not in groups]
    if unknown:
        sys.exit(f"{', '.join(unknown)}: no such group of tools/size-budgets.json's `assets` ({', '.join(groups)})")
    files, problems = gather(paths)
    named = {n: groups[n] for n in names}
    rows, unheld, sums, more = run(named, files, figs, some)
    # Where the group is whole, each pattern with no file has failed the
    # run by its own line already.
    text = table(rows, unheld, sums, lost(named, rows, unheld) if some else ())
    print(text, end="")
    if summary:
        with open(summary, "a", encoding="utf-8") as f:
            f.write(f"What is about to be published ({', '.join(names)}), against its ceilings\n\n{text}\n")
    for p in problems + more:
        print(f"::error::{p}" if os.environ.get("GITHUB_ACTIONS") else p, file=sys.stderr)
    return 1 if problems or more else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
