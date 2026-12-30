#!/usr/bin/env python3
"""Sample one Linux SymGraph invocation and print anonymous aggregate JSON."""
import argparse
from collections import Counter
import json
from pathlib import Path
import re
import subprocess
from tempfile import TemporaryFile
import time


def tree_rss(pid):
    pending = [pid]
    visited = set()
    total = 0
    while pending:
        current = pending.pop()
        if current in visited:
            continue
        visited.add(current)
        proc = Path("/proc") / str(current)
        try:
            for task in (proc / "task").iterdir():
                try:
                    pending.extend(map(int, (task / "children").read_text().split()))
                except (FileNotFoundError, ProcessLookupError):
                    continue
            status = (proc / "status").read_text()
        except (FileNotFoundError, ProcessLookupError):
            continue
        match = re.search(r"^VmRSS:\s+(\d+) kB$", status, re.MULTILINE)
        if match:
            total += int(match[1])
    return total


def measure(binary, operation, subject):
    with TemporaryFile() as stdout, TemporaryFile() as stderr:
        start = time.monotonic()
        with subprocess.Popen(
            [binary, "--standalone", "--diagnostics", "--json", operation, subject], stdout=stdout, stderr=stderr
        ) as child:
            peak = 0
            samples = 0
            while child.poll() is None:
                peak = max(peak, tree_rss(child.pid))
                samples += 1
                time.sleep(0.01)
            elapsed = time.monotonic() - start
        stderr.seek(0)
        diagnostics = stderr.read().decode(errors="replace")
        result = {
            "status": child.returncode,
            "wall_seconds": round(elapsed, 6),
            "sampled_tree_rss_kib": peak,
            "samples": samples,
            "phase_seconds": {
                phase: float(seconds) for phase, seconds in re.findall(
                    r"^timing (php|console|graph|query|total) (\d+\.\d+)s$",
                    diagnostics, re.MULTILINE
                )
            },
        }
        if child.returncode == 0:
            result["answer_bytes"] = stdout.tell()
            stdout.seek(0)
            answer = json.load(stdout)
            result["total"] = answer["total"]
            result["unresolved"] = answer["unresolved_count"]
            result["truncated"] = answer["truncated"]
            result["relations"] = dict(Counter(
                fact["relation"] for fact in answer["occurrences"]
            ))
            report = json.loads(next(
                line.removeprefix("diagnostics ") for line in diagnostics.splitlines()
                if line.startswith("diagnostics ")
            ))
            result["coverage"] = [
                {key: coverage[key] for key in ("producer", "counts", "gap_count")}
                for coverage in report["coverage"]
            ]
        else:
            for source in ("PHP:", "debug:container", "debug:event-dispatcher",
                           "unknown subject", "ambiguous subject"):
                if any(line.startswith(source) for line in diagnostics.splitlines()):
                    result["failure"] = source
                    break
        return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=lambda value: str(Path(value).resolve()))
    parser.add_argument("operation", choices=("references", "dependencies", "callers"))
    parser.add_argument("subject")
    args = parser.parse_args()
    print(json.dumps(measure(args.binary, args.operation, args.subject), sort_keys=True))
