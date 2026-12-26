#!/usr/bin/env python3
"""Fail unless every live suite is in scripts/ci/live-suites.tsv.

A live suite is any Rust file of the repository with #[ignore] tests (an
integration test file, or a source file with ignored unit tests), and any test
file of the other languages' SDKs (sdk/<language>) that runs only with
NANOSB_E2E=1, outside vendored and build folders. Every one of these SDKs must
have such a file. The manifest says which
group (runtime, tui, desktop, sdk) runs it on which platforms, or, with group
`none`, why it is not run (docs/ci.md).

Exit status: 0 when the manifest is complete and valid, 1 otherwise (one line
per problem).
"""
import argparse
import os
import re
import sys
from pathlib import Path

MANIFEST = "scripts/ci/live-suites.tsv"
GROUPS = {"runtime", "tui", "desktop", "sdk", "none"}
PLATFORMS = {"macos", "linux", "windows"}
PRUNE = {"target", "node_modules", ".git", ".claude"}
SDK_PRUNE = {".gradle", "bin", "obj", "build"}  # below sdk/ only: Rust has src/bin
# The names of the test files of each SDK, as its test tool finds them. Rust is
# not here: its files are found by #[ignore]. A new language must be added.
SDK_TESTS = {
    "python": r"test_\w+\.py",
    "typescript": r"[\w-]+\.test\.mjs",
    "go": r"\w+_test\.go",
    "ruby": r"test_\w+\.rb",
    "java": r"\w+Test\.java",
    "kotlin": r"\w+\.kt",
    "dotnet": r"\w+Test\.cs",
}
NOT_A_LANGUAGE = {"conformance", "rust"}
# A test that is live says so, or uses the live support of its language.
SDK_LIVE = re.compile(r"NANOSB_E2E|\bLiveSupport\b|\bLive(::|\.Only)|\blive\.ENABLED|/live\.mjs\"|\blive\(t\)")
# Go and Kotlin keep parts of the tests in files named like tests; in Kotlin the
# one that starts them asks for NANOSB_E2E.
SDK_HAS_TESTS = {"go": "func Test", "kotlin": "NANOSB_E2E"}


def _is_suite(path: Path, language=None) -> bool:
    try:
        text = path.read_text(errors="replace")
    except OSError:
        return False
    if language is None:
        return "#[ignore" in text
    return bool(SDK_LIVE.search(text)) and SDK_HAS_TESTS.get(language, "") in text


def _sdk_language(rel: Path):
    """The language of a test file of an SDK, None for any other file."""
    if len(rel.parts) < 3 or rel.parts[0] != "sdk":
        return None
    language = rel.parts[1]
    return language if re.fullmatch(SDK_TESTS.get(language, r"(?!)"), rel.name) else None


def find_suites(root: Path) -> set:
    """Repo-relative paths of the live suites under root."""
    found = set()
    for dirpath, dirnames, filenames in os.walk(root):
        rel_dir = Path(dirpath).relative_to(root)
        prune = PRUNE | SDK_PRUNE if rel_dir.parts[:1] == ("sdk",) else PRUNE
        dirnames[:] = [d for d in dirnames
                       if d not in prune and (rel_dir / d).as_posix() != "runtime/deps"]
        for name in filenames:
            language = _sdk_language(rel_dir / name)
            if (language or name.endswith(".rs")) and _is_suite(Path(dirpath) / name, language):
                found.add((rel_dir / name).as_posix())
    return found


def sdk_languages(root: Path) -> list:
    """The folders of sdk/ that are an SDK in another language than Rust."""
    if not (root / "sdk").is_dir():
        return []
    return sorted(d.name for d in (root / "sdk").iterdir() if d.is_dir() and d.name not in NOT_A_LANGUAGE)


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
        what = "#[ignore] tests" if path.endswith(".rs") else "live tests"
        out.append(f"{path}: has {what} but is not in {MANIFEST}")
    for language in sdk_languages(root):
        if not any(path.startswith(f"sdk/{language}/") for path in listed):
            out.append(f"sdk/{language}: no live test in {MANIFEST}")
        if language not in SDK_TESTS:
            out.append(f"sdk/{language}: SDK_TESTS in check-live-suites.py does not know its test files")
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
