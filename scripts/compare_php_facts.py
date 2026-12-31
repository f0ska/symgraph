#!/usr/bin/env python3
"""Compare the PHP facts that two revisions of SymGraph read from the same projects.

Builds the example `php_facts` from a Git revision and from the working tree, runs both on each
project and prints the facts that differ. The files of the projects are only read. With
--console, the facts include those that depend on the container, such as the bus of a dispatch,
and Symfony can refresh its own dev cache. The exit status is 0 when all facts are equal, 1 when
some differ and 2 when the comparison failed.
"""
import argparse
from collections import Counter, defaultdict
import io
import json
from pathlib import Path
import shlex
import shutil
import subprocess
import sys
import tarfile
from tempfile import TemporaryDirectory

ROOT = Path(__file__).resolve().parent.parent
EXAMPLE = "php_facts"
CONTEXT = 60


class Failure(Exception):
    pass


def run(command, cwd):
    result = subprocess.run(command, cwd=cwd, stdout=subprocess.PIPE)
    if result.returncode:
        raise Failure(f"{' '.join(map(str, command[:3]))} failed")
    return result.stdout


def build(tree, target):
    run(["cargo", "build", "--quiet", "--release", "--locked", "--example", EXAMPLE,
         "--target-dir", target], tree)
    return target / "release" / "examples" / EXAMPLE


def build_revision(revision, target, directory):
    """Builds a committed revision, or takes the executable of an earlier comparison."""
    commit = run(["git", "rev-parse", "--verify", "--end-of-options", f"{revision}^{{commit}}"],
                 ROOT).decode().strip()
    executable = target / EXAMPLE / commit
    if executable.exists():
        return executable
    tree = directory / "tree"
    archive = run(["git", "archive", "--format=tar", commit], ROOT)
    with tarfile.open(fileobj=io.BytesIO(archive)) as files:
        files.extractall(tree, filter="data")
    if not (tree / "examples" / f"{EXAMPLE}.rs").exists():
        raise Failure(f"{revision} has no example {EXAMPLE}")
    # In a shared target directory, Cargo can take the crates of the other tree for its own.
    built = build(tree, directory / "target")
    executable.parent.mkdir(parents=True, exist_ok=True)
    partial = executable.with_suffix(".partial")
    shutil.copy2(built, partial)
    partial.replace(executable)
    return executable


def build_both(revision, directory):
    metadata = run(["cargo", "metadata", "--format-version", "1", "--no-deps"], ROOT)
    target = Path(json.loads(metadata)["target_directory"])
    old = build_revision(revision, target, directory)
    new = directory / "new"
    shutil.copy2(build(ROOT, target), new)
    return old, new


def extract(executables, project, console, directory):
    """Runs both executables at the same time and returns their output files and seconds."""
    runs = []
    for side, executable in zip(("old", "new"), executables):
        output = directory / f"{side}.facts"
        with output.open("wb") as stdout:
            runs.append((output, subprocess.Popen(
                [executable, project, *console], stdout=stdout, stderr=subprocess.PIPE, text=True)))
    results = [(output, process.communicate()[1].strip(), process.returncode)
               for output, process in runs]
    for (_, message, status), side in zip(results, ("old", "new")):
        if status:
            raise Failure(f"the {side} revision failed: {message or status}")
    return [(output, message) for output, message, _ in results]


def differences(old, new):
    """Returns the number of old facts, and the lines that only one side has."""
    with old.open(encoding="utf-8") as lines:
        count = Counter(lines)
    total = count.total()
    with new.open(encoding="utf-8") as lines:
        count.subtract(lines)
    gone = [line for line, number in count.items() for _ in range(number)]
    added = [line for line, number in count.items() for _ in range(-number)]
    return total, gone, added


def group(gone, added):
    """Joins the lines about the same thing: kind -> [(place, old values, new values)]."""
    found = {}
    for side, lines in enumerate((gone, added), 1):
        for line in lines:
            kind, place, key, value = line.rstrip("\n").split("\t")
            entry = found.setdefault((kind, key), (place or key, [], []))
            entry[side].append(value)
    kinds = defaultdict(list)
    for (kind, _), entry in found.items():
        kinds[kind].append(entry)
    return kinds


def shorten(old, new):
    """Cuts the text that both values start and end with."""
    limit = min(len(old), len(new))
    start = next((i for i in range(limit) if old[i] != new[i]), limit)
    end = next((i for i in range(limit - start) if old[-1 - i] != new[-1 - i]), limit - start)
    start, end = max(start - CONTEXT, 0), max(end - CONTEXT, 0)

    def cut(value):
        return ("…" if start else "") + value[start:len(value) - end] + ("…" if end else "")
    return cut(old), cut(new)


def report(kinds, limit):
    for kind, entries in sorted(kinds.items()):
        changed = sum(1 for _, old, new in entries if old and new)
        gone = sum(1 for _, old, new in entries if not new)
        print(f"  {kind}: {changed} changed, {gone} gone, {len(entries) - changed - gone} new")
        for place, old, new in sorted(entries)[:limit]:
            print(f"    {place}")
            if len(old) == len(new) == 1:
                old, new = ([value] for value in shorten(old[0], new[0]))
            for sign, values in (("-", old), ("+", new)):
                for value in values:
                    print(f"      {sign} {value}")
        if len(entries) > limit:
            print(f"    … {len(entries) - limit} more, see --limit")


def main():
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--revision", default="HEAD",
                        help="the Git revision to compare the working tree with (default HEAD)")
    parser.add_argument("--limit", type=int, default=10,
                        help="the number of differences to print for each kind (default 10)")
    parser.add_argument("projects", nargs="+", type=Path, metavar="project")
    parser.add_argument("--console", type=shlex.split, default=[], metavar="command",
                        help="the Symfony Console command of the only project, such as "
                             "'php bin/console'")
    options = parser.parse_args()
    if options.console and len(options.projects) > 1:
        parser.error("--console needs exactly one project")
    equal = True
    with TemporaryDirectory(prefix="symgraph-facts-") as directory:
        directory = Path(directory)
        executables = build_both(options.revision, directory)
        for project in options.projects:
            (old, before), (new, after) = extract(
                executables, project.resolve(), options.console, directory)
            total, gone, added = differences(old, new)
            state = "differ" if gone or added else "equal"
            scope = "" if options.console else " without container data"
            print(f"{project}: {state}, {total} facts{scope}, {before} s -> {after} s", flush=True)
            report(group(gone, added), options.limit)
            equal &= not (gone or added)
    return 0 if equal else 1


if __name__ == "__main__":
    try:
        sys.exit(main())
    except Exception as failure:
        print(f"compare_php_facts: {failure}", file=sys.stderr)
        sys.exit(2)
