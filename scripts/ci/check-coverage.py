#!/usr/bin/env python3
"""Fail unless every required file is at 100% line coverage.

Reads one or more `cargo llvm-cov --json` (llvm-cov export) reports and, for
each `--require` path, derives per-line coverage from the report's region
segments (the same rule `llvm-cov show` uses). A required file is matched by
path suffix, so repo-relative paths work with absolute report paths.

Exit status: 0 when every required file is fully covered; 1 when a file has
uncovered lines or is absent from every report; 2 on unreadable input.
"""
import argparse
import json
import sys

# Segment layout: [line, col, count, has_count, is_region_entry, is_gap_region]


def uncovered_lines(segments):
    """Line numbers that are instrumented but never executed."""
    segs = sorted(segments, key=lambda s: (s[0], s[1]))
    by_line = {}
    for s in segs:
        by_line.setdefault(s[0], []).append(s)
    if not by_line:
        return []
    missing = []
    wrapped = None  # last segment starting before the current line
    for line in range(min(by_line), max(by_line) + 1):
        starts = by_line.get(line, [])
        entries = [s for s in starts if s[3] and s[4] and not s[5]]
        mapped = bool(entries) or (wrapped is not None and wrapped[3] and not wrapped[5])
        if mapped:
            count = 0
            if wrapped is not None and wrapped[3] and not wrapped[5]:
                count = wrapped[2]
            for s in entries:
                count = max(count, s[2])
            if count == 0:
                missing.append(line)
        if starts:
            wrapped = starts[-1]
    return missing


def load(paths):
    files = {}
    for path in paths:
        try:
            with open(path) as fh:
                report = json.load(fh)
            for datum in report["data"]:
                for f in datum["files"]:
                    files[f["filename"]] = f["segments"]
        except (OSError, ValueError, KeyError) as err:
            print(f"error: cannot read coverage report {path}: {err}", file=sys.stderr)
            sys.exit(2)
    return files


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--json", nargs="+", required=True, metavar="REPORT",
                    help="llvm-cov export JSON report(s)")
    ap.add_argument("--require", nargs="+", required=True, metavar="PATH",
                    help="source files that must be at 100%% line coverage")
    args = ap.parse_args()

    files = load(args.json)
    failed = False
    for req in args.require:
        match = [n for n in files if n == req or n.endswith("/" + req.lstrip("./"))]
        if not match:
            print(f"{req}: not present in the coverage report")
            failed = True
            continue
        missing = uncovered_lines(files[match[0]])
        if missing:
            print(f"{req}: {len(missing)} uncovered line(s): {', '.join(map(str, missing))}")
            failed = True
        else:
            print(f"{req}: 100% line coverage")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
