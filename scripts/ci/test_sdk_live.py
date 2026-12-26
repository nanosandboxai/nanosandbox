"""The live tests of the language SDKs, without a sandbox: the corpus, the list
of missing methods, and scripts/sdk/live.py (run: python3 -m unittest discover
-s scripts/ci -p 'test_*.py')."""
import importlib.util
import json
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
_spec = importlib.util.spec_from_file_location("sdk_live", ROOT / "scripts/sdk/live.py")
live = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(live)

OPS = json.loads((ROOT / "sdk/conformance/live-methods.json").read_text("utf-8"))["ops"]
CASES = {p.stem: json.loads(p.read_text("utf-8")) for p in sorted((ROOT / "sdk/conformance/live").glob("*.json"))}
# Steps of the drivers themselves, not calls of an SDK.
OWN = {"join", "seen", "host_read", "host_write"}
# Where the public methods of each SDK are, and how one is declared.
SOURCES = {
    "python": ("python/nanosandbox/*.py", r"^    def {}\("),
    "typescript": ("typescript/nanosandbox/*.mjs", r"^  async {}\("),
    "go": ("go/nanosandbox/*.go", r"^func \(\w+ \*\w+\) {}\("),
    "ruby": ("ruby/lib/*.rb", r"^    def {}\b"),
    "java": ("java/src/main/java/nanosandbox/*.java", r"^ +public [\w.<>\[\]]+ {}\("),
    "kotlin": ("kotlin/src/nanosandbox/*.kt", r"^    fun {}\("),
    "dotnet": ("dotnet/nanosandbox/*.cs", r"^    public [\w.<>\[\]?]+ {}\("),
}


def spelled(name, language):
    if language in ("python", "ruby"):
        return name
    words = name.split("_")
    head = words[0].capitalize() if language == "go" else words[0]
    return head + "".join(w.capitalize() for w in words[1:])


class LiveCorpus(unittest.TestCase):
    def test_every_step_is_known(self):
        self.assertTrue(CASES)
        used = {step["op"] for case in CASES.values() for step in case["steps"]}
        self.assertEqual(used - OWN, set(OPS), "live/*.json and live-methods.json differ")

    def test_background_steps(self):
        for name, case in CASES.items():
            started = set()
            for step in case["steps"]:
                if step["op"] in ("join", "seen"):
                    self.assertIn(step["of"], started, name)
                if "start" in step:
                    started.add(step["start"])
                self.assertFalse("expect" in step and "error" in step, f"{name}: {step}")

    def test_a_sandbox_stays_small(self):
        for name, case in CASES.items():
            for step in case["steps"]:
                self.assertFalse({"cpus", "memory_mb"} & set(step.get("spec", {})), name)

    def test_the_missing_methods_are_the_listed_ones(self):
        """In both directions: a method that goes away or is added changes the list."""
        self.assertEqual(set(SOURCES), set(live.LANGUAGES))
        for language, (files, declared) in SOURCES.items():
            text = "\n".join(p.read_text("utf-8") for p in sorted((ROOT / "sdk").glob(files)))
            for op, entry in OPS.items():
                name = entry.get("names", {}).get(language) or spelled(entry["method"], language)
                there = bool(re.search(declared.format(name), text, re.M))
                missing = language in entry.get("missing", [])
                with self.subTest(language=language, method=name):
                    self.assertNotEqual(there, missing, "in the SDK" if there else "not in the SDK")


class Runner(unittest.TestCase):
    def test_every_language_has_files_on_every_system(self):
        for platform in ("macos", "linux", "windows"):
            for language in live.LANGUAGES:
                files = live.listed_files(ROOT, language, platform)
                self.assertTrue(files, f"{language} on {platform}")
                for file in files:
                    self.assertTrue((ROOT / "sdk" / language / file).is_file(), file)

    def test_the_command_names_every_listed_file(self):
        for language in set(live.LANGUAGES) - {"go", "kotlin"}:  # they run a folder, a program
            files = live.listed_files(ROOT, language, "linux")
            said = " ".join(live.command(language, files, which=lambda tool: tool))
            for file in files:
                self.assertIn(Path(file).stem, said)

    def test_a_missing_toolchain_fails_and_is_named(self):
        self.assertEqual(live.missing_tools("java", which=lambda tool: None), ["java", "mvn"])
        real, live.missing_tools = live.missing_tools, lambda language: ["mvn"]
        try:
            passed, _, said = live.run("java", ROOT / "sdk", {}, 1)
        finally:
            live.missing_tools = real
        self.assertFalse(passed)
        self.assertEqual(said, "java: not on the PATH: mvn\n")

    def test_a_missing_helper_fails_before_anything_starts(self):
        with tempfile.TemporaryDirectory() as home:
            res = subprocess.run(
                [sys.executable, str(ROOT / "scripts/sdk/live.py"), "--helper", f"{home}/none", "--home", home],
                capture_output=True, text=True)
        self.assertEqual(res.returncode, 2)
        self.assertIn("no helper", res.stderr)


if __name__ == "__main__":
    unittest.main()
