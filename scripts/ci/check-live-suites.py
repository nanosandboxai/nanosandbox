#!/usr/bin/env python3
"""Fail unless every live suite is in scripts/ci/live-suites.tsv.

A live suite is any Rust file of the repository with #[ignore] tests (an
integration test file, or a source file with ignored unit tests), and any
source file of the other languages' SDKs (sdk/<language>) that runs only with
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
# The source files of each SDK's language. Every one that is live counts, whatever
# its name: test tools find tests by more names than one (XTest, TestX, XTests,
# a [TestClass] in any file). Rust is not here: its files are found by #[ignore].
SDK_SOURCES = {
    "python": ".py", "typescript": (".mjs", ".js", ".ts", ".mts"), "go": ".go", "ruby": ".rb",
    "java": ".java", "kotlin": (".kt", ".java"), "dotnet": ".cs",
}
NOT_A_LANGUAGE = {"conformance", "rust"}
# Live: it says NANOSB_E2E, or uses the live support of its language.
SDK_LIVE = re.compile(
    r"NANOSB_E2E|\bLiveSupport\b|\bLive(::|\.\w)|\blive\.\w+\(|\blive\.(ENABLED|RUN)\b|/live\.mjs\"|\blive\(t\)")
# Not tests to be run live: parts of the live tests that other files use, and
# the unit tests of these parts.
SDK_SUPPORT = {
    "sdk/python/tests/live.py", "sdk/python/tests/test_live_support.py",
    "sdk/typescript/tests/live.mjs", "sdk/typescript/tests/live-support.test.mjs",
    "sdk/go/e2e/corpus_test.go", "sdk/go/e2e/support_test.go",
    "sdk/ruby/test/live.rb", "sdk/ruby/test/test_live_support.rb",
    "sdk/java/src/test/java/nanosandbox/LiveSupport.java", "sdk/java/src/test/java/nanosandbox/LiveOps.java",
    "sdk/java/src/test/java/nanosandbox/LiveSupportTest.java",
    "sdk/kotlin/e2e/Live.kt", "sdk/kotlin/e2e/FirstUse.kt",
    "sdk/dotnet/tests/Live.cs", "sdk/dotnet/tests/LiveSupportTest.cs",
}


def _is_suite(path: Path, live) -> bool:
    try:
        return bool(live.search(path.read_text(encoding="utf-8", errors="replace")))
    except OSError:
        return False


IGNORED = re.compile(r"#\[ignore")


def _live_mark(rel: Path):
    """What makes this file a live suite, None when it can't be one."""
    if rel.suffix == ".rs":
        return IGNORED
    if len(rel.parts) < 3 or rel.parts[0] != "sdk" or rel.as_posix() in SDK_SUPPORT:
        return None
    return SDK_LIVE if rel.name.endswith(SDK_SOURCES.get(rel.parts[1], ())) else None


def find_suites(root: Path) -> set:
    """Repo-relative paths of the live suites under root."""
    found = set()
    for dirpath, dirnames, filenames in os.walk(root):
        rel_dir = Path(dirpath).relative_to(root)
        prune = PRUNE | SDK_PRUNE if rel_dir.parts[:1] == ("sdk",) else PRUNE
        dirnames[:] = [d for d in dirnames
                       if d not in prune and (rel_dir / d).as_posix() != "runtime/deps"]
        for name in filenames:
            mark = _live_mark(rel_dir / name)
            if mark and _is_suite(Path(dirpath) / name, mark):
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
        if language not in SDK_SOURCES:
            out.append(f"sdk/{language}: SDK_SOURCES in check-live-suites.py does not know its files")
    if (root / "sdk/conformance/live").is_dir():
        out += [f"{path}: in SDK_SUPPORT of check-live-suites.py but does not exist"
                for path in sorted(SDK_SUPPORT) if not (root / path).is_file()]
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
