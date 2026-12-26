#!/usr/bin/env python3
"""Fail unless every job on the Mac mini cleans it (docs/ci.md).

A job of .github/workflows that names the runner label `nanosb-mac` must have
`actions/checkout` as its first step, `./.github/actions/clean-runner` with
`phase: start` as its second, and the same action with `phase: end` as its last,
under `if: always() && ...`, with `continue-on-error: true` and a
`timeout-minutes`, so that it never fails or holds a job. Read line by line (no YAML library): jobs at two
spaces under `jobs:`, as every workflow here is written.

Exit status: 0 when every such job has both, 1 otherwise (one line per problem).
"""
import argparse
import re
import sys
from pathlib import Path

LABEL = "nanosb-mac"
ACTION = "./.github/actions/clean-runner"
GUARD = "always() && hashFiles('.github/actions/clean-runner/action.yml') != ''"


def jobs(text):
    """(name, lines without comment lines) of every job."""
    found, in_jobs = [], False
    for line in text.splitlines():
        if not line.strip() or line.lstrip().startswith("#"):
            continue
        if not line.startswith(" "):
            in_jobs = line.rstrip() == "jobs:"
        elif in_jobs and re.match(r"  [^ ].*:\s*$", line):
            found.append((line.strip()[:-1], []))
        elif in_jobs and found:
            found[-1][1].append(line)
    return found


def steps(lines):
    """The steps of a job, each as {key: value}; `with` keys as `with.key`."""
    out, indent, in_steps, in_with = [], None, False, False
    for line in lines:
        depth = len(line) - len(line.lstrip(" "))
        body = line.strip()
        if depth == 4 and not body.startswith("- "):
            in_steps = body == "steps:"
            continue
        if not in_steps:
            continue
        if body.startswith("- ") and (indent is None or depth == indent):
            indent = depth
            out.append({})
            body, depth, in_with = body[2:], depth + 2, False
        match = re.match(r"([\w-]+):\s*(.*)$", body)
        if not out or not match:
            continue
        key, value = match.group(1), match.group(2).strip().strip("\"'") if match.group(1) != "if" \
            else match.group(2).strip()
        if depth == indent + 2:
            in_with = key == "with"
            out[-1][key] = value
        elif depth == indent + 4 and in_with:
            out[-1][f"with.{key}"] = value
    return out


def job_problems(found):
    out = []

    def is_clean(step, phase):
        return step.get("uses") == ACTION and step.get("with.phase") == phase

    if not found or not found[0].get("uses", "").startswith("actions/checkout@"):
        out.append("its first step is not actions/checkout")
    if len(found) < 2 or not is_clean(found[1], "start") or "if" in found[1]:
        out.append("its second step is not the clean-runner start (phase: start, no `if`)")
    if len(found) < 3 or not is_clean(found[-1], "end"):
        out.append("its last step is not the clean-runner end (phase: end)")
    elif found[-1].get("if", "").replace("${{", "").replace("}}", "").strip() != GUARD:
        out.append(f"its clean-runner end needs `if: {GUARD}`")
    if len(found) >= 3 and is_clean(found[-1], "end"):
        if found[-1].get("continue-on-error") != "true":
            out.append("its clean-runner end needs `continue-on-error: true`")
        if not found[-1].get("timeout-minutes", "").isdigit():
            out.append("its clean-runner end needs `timeout-minutes`")
    return out


def mac_jobs(root: Path):
    for path in sorted((root / ".github/workflows").glob("*.y*ml")):
        for name, lines in jobs(path.read_text()):
            if any(LABEL in line.split(" #")[0] for line in lines):
                yield f"{path.relative_to(root).as_posix()}: {name}", lines


def problems(root: Path) -> list:
    return [f"{where}: {problem}"
            for where, lines in mac_jobs(root) for problem in job_problems(steps(lines))]


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--root", type=Path, default=Path(__file__).resolve().parents[2])
    args = parser.parse_args()
    found = problems(args.root)
    for line in found:
        print(line)
    if found:
        return 1
    print(f"ok   {len(list(mac_jobs(args.root)))} jobs on {LABEL}, each cleans it")
    return 0


if __name__ == "__main__":
    sys.exit(main())
