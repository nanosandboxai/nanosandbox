"""Unit tests for check-live-suites.py (run: python3 -m unittest discover -s scripts/ci -p 'test_*.py')."""
import importlib.util
import tempfile
import unittest
from pathlib import Path

_HERE = Path(__file__).resolve().parent
_spec = importlib.util.spec_from_file_location("check_live_suites", _HERE / "check-live-suites.py")
mod = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(mod)
find_suites, problems = mod.find_suites, mod.problems

IGNORED = "#[test]\n#[ignore]\nfn live() {}\n"
HEADER = "# path\tgroup\tplatforms\tnote\n"


class CheckLiveSuites(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.root = Path(self._tmp.name)
        (self.root / "scripts/ci").mkdir(parents=True)

    def tearDown(self):
        self._tmp.cleanup()

    def write(self, rel, text):
        p = self.root / rel
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(text)

    def manifest(self, *rows):
        self.write("scripts/ci/live-suites.tsv", HEADER + "".join("\t".join(r) + "\n" for r in rows))

    def test_listed_suite_passes(self):
        self.write("a/tests/x_live.rs", IGNORED)
        self.manifest(("a/tests/x_live.rs", "runtime", "macos,linux", ""))
        self.assertEqual(problems(self.root), [])

    def test_unlisted_suite_is_named(self):
        self.write("a/tests/x_live.rs", IGNORED)
        self.manifest()
        self.assertEqual(problems(self.root), [
            "a/tests/x_live.rs: has #[ignore] tests but is not in scripts/ci/live-suites.tsv"])

    def test_listed_file_that_is_gone(self):
        self.manifest(("a/tests/x_live.rs", "runtime", "linux", ""))
        self.assertEqual(problems(self.root), [
            "a/tests/x_live.rs: listed in scripts/ci/live-suites.tsv but does not exist"])

    def test_not_run_needs_a_reason(self):
        self.write("a/tests/x_live.rs", IGNORED)
        self.manifest(("a/tests/x_live.rs", "none", "-", ""))
        self.assertEqual(problems(self.root), [
            "a/tests/x_live.rs: group none needs a note saying why it is not run"])

    def test_unknown_group_and_platform(self):
        self.write("a/tests/x_live.rs", IGNORED)
        self.manifest(("a/tests/x_live.rs", "cli", "linux", ""))
        self.assertIn('unknown group "cli"', problems(self.root)[0])
        self.manifest(("a/tests/x_live.rs", "runtime", "bsd", ""))
        self.assertIn('unknown platform "bsd"', problems(self.root)[0])

    def test_plain_and_vendored_files_are_ignored(self):
        self.write("tests/plain.rs", "#[test]\nfn t() {}\n")
        self.write("target/tests/y.rs", IGNORED)
        self.write("runtime/deps/z/tests/y.rs", IGNORED)
        self.assertEqual(find_suites(self.root), set())

    def test_ignored_unit_tests_in_src_are_found(self):
        self.write("crate/src/lib.rs", "mod t {\n" + IGNORED + "}\n")
        self.write("crate/src/other.rs", "fn f() {}\n")
        self.assertEqual(find_suites(self.root), {"crate/src/lib.rs"})

    def test_tui_vm_test_is_found_outside_a_tests_dir(self):
        self.write("src/tui/vm_test.rs", IGNORED)
        self.assertEqual(find_suites(self.root), {"src/tui/vm_test.rs"})

    def test_unlisted_sdk_test_is_named_in_every_language(self):
        files = {
            "python": ['@unittest.skipUnless(live.ENABLED, "")', "tests/test_x.py", "tests/x_test.py", "tests/more/x.py"],
            "typescript": ['import { SKIP } from "./live.mjs";', "tests/x.test.mjs", "tests/test-x.mjs", "tests/x.ts"],
            "go": ["func TestX(t *testing.T) { live(t) }", "e2e/x_test.go", "tests/live/x_test.go"],
            "ruby": ["skip Live::WHY_NOT", "test/test_x.rb", "test/x_test.rb", "spec/x_spec.rb"],
            "java": ["LiveSupport.helperBin();", "src/test/java/a/XTest.java", "src/test/java/a/TestX.java",
                     "src/test/java/a/XTests.java", "src/test/java/a/XTestCase.java", "src/test/java/a/XIT.java"],
            "kotlin": ["LiveSupport.cleanUp(s, RUN)", "e2e/X.kt", "src/test/nanosandbox/XTest.kt"],
            "dotnet": ["[TestClass] class X { void T() { Live.CleanUp(s, r); } }", "tests/XTest.cs", "tests/Consoles.cs"],
        }
        self.assertEqual(set(files), set(mod.SDK_SOURCES))
        for language, (text, *names) in files.items():
            for name in names:
                self.write(f"sdk/{language}/{name}", text)
        self.manifest()
        found = problems(self.root)
        for language, (_, *names) in files.items():
            for name in names:
                with self.subTest(language=language, name=name):
                    self.assertIn(
                        f"sdk/{language}/{name}: has live tests but is not in scripts/ci/live-suites.tsv", found)

    def test_other_sdk_files_are_no_suites(self):
        self.write("sdk/python/tests/test_unit.py", "def test(): pass")
        self.write("sdk/python/tests/live.py", 'os.environ["NANOSB_E2E"]')
        self.write("sdk/go/e2e/support_test.go", "func TestLoad(t *testing.T) {} // NANOSB_E2E")
        self.write("sdk/kotlin/README.md", "NANOSB_E2E=1")
        self.write("sdk/java/target/XTest.java", "NANOSB_E2E")
        self.assertEqual(find_suites(self.root), set())

    def test_build_folders_are_left_out_below_sdk_only(self):
        self.write("sdk/dotnet/obj/XTest.cs", "NANOSB_E2E")
        self.write("src/bin/tool.rs", IGNORED)
        self.assertEqual(find_suites(self.root), {"src/bin/tool.rs"})

    def test_a_support_file_that_is_gone(self):
        self.write("sdk/conformance/live/x.json", "{}")
        self.manifest()
        self.assertIn("sdk/python/tests/live.py: in SDK_SUPPORT of check-live-suites.py but does not exist",
                      problems(self.root))

    def test_every_sdk_needs_a_live_test(self):
        self.write("sdk/python/tests/test_live.py", "NANOSB_E2E")
        self.write("sdk/swift/live.swift", "")
        self.write("sdk/rust/src/lib.rs", "")
        self.write("sdk/conformance/README.md", "")
        self.manifest(("sdk/python/tests/test_live.py", "sdk", "linux", ""))
        self.assertEqual(problems(self.root), [
            "sdk/swift: no live test in scripts/ci/live-suites.tsv",
            "sdk/swift: SDK_SOURCES in check-live-suites.py does not know its files"])


if __name__ == "__main__":
    unittest.main()
