#!/usr/bin/env python3
"""Fail unless every live suite is in scripts/ci/live-suites.tsv.

A live suite is a Rust test file with #[ignore] tests: one in any `tests/`
directory of the repository, or src/tui/vm_test.rs. The manifest says which
group (runtime, tui, desktop, sdk) runs it on which platforms, or, with group
`none`, why it is not run (docs/ci.md).

Exit status: 0 when the manifest is complete and valid, 1 otherwise (one line
per problem).
"""
import argparse
import os
import sys
from pathlib import Path

MANIFEST = "scripts/ci/live-suites.tsv"
GROUPS = {"runtime", "tui", "desktop", "sdk", "none"}
PLATFORMS = {"macos", "linux", "windows"}
PRUNE = {"target", "node_modules", ".git", ".claude"}
EXTRA = ("src/tui/vm_test.rs",)


def _is_suite(path: Path) -> bool:
    try:
        return "#[ignore" in path.read_text(errors="replace")
    except OSError:
        return False


def find_suites(root: Path) -> set:
    """Repo-relative paths of the live suites under root."""
    found = set()
    for dirpath, dirnames, filenames in os.walk(root):
        rel_dir = Path(dirpath).relative_to(root)
        dirnames[:] = [d for d in dirnames
                       if d not in PRUNE and (rel_dir / d).as_posix() != "runtime/deps"]
        if "tests" not in rel_dir.parts:
            continue
        for name in filenames:
            if name.endswith(".rs") and _is_suite(Path(dirpath) / name):
                found.add((rel_dir / name).as_posix())
    for rel in EXTRA:
        if _is_suite(root / rel):
            found.add(rel)
    return found


def _rows(root: Path):
    for number, line in enumerate((root / MANIFEST).read_text().splitlines(), 1):
        if not line.strip() or line.lstrip().startswith("#"):
            continue
        cols = line.split("\t")
        cols += [""] * (4 - len(cols))
        yield number, [c.strip() for c in cols[:4]]


def problems(root: Path) -> list:
    """Every problem with the manifest, one line each; empty when it is complete."""
    out = []
    listed = set()
    seen = set()
    for number, (path, group, platforms, note) in _rows(root):
        where = f"{MANIFEST}:{number}"
        if group not in GROUPS:
            out.append(f'{path}: unknown group "{group}" ({where})')
            continue
        if (path, group) in seen:
            out.append(f"{path}: listed twice under {group} ({where})")
        seen.add((path, group))
        listed.add(path)
        if group == "none":
            if not note:
                out.append(f"{path}: group none needs a note saying why it is not run")
            if platforms != "-":
                out.append(f'{path}: group none takes platforms "-" ({where})')
        else:
            for p in platforms.split(","):
                if p not in PLATFORMS:
                    out.append(f'{path}: unknown platform "{p}" ({where})')
        if not (root / path).is_file():
            out.append(f"{path}: listed in {MANIFEST} but does not exist")
    for path in sorted(find_suites(root) - listed):
        out.append(f"{path}: has #[ignore] tests but is not in {MANIFEST}")
    return out


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--root", type=Path, default=Path(__file__).resolve().parents[2])
    args = parser.parse_args()
    found = problems(args.root)
    for line in found:
        print(line)
    if found:
        return 1
    print(f"ok   {len(find_suites(args.root))} live suites, all in {MANIFEST}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
