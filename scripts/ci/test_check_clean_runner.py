"""Unit tests for check-clean-runner.py."""
import importlib.util
import tempfile
import unittest
from pathlib import Path

_HERE = Path(__file__).resolve().parent
_spec = importlib.util.spec_from_file_location("check_clean_runner", _HERE / "check-clean-runner.py")
mod = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(mod)

CHECKOUT = "      - name: Checkout\n        uses: actions/checkout@v4\n        with:\n          submodules: recursive\n"
START = ("      - name: Clean the runner\n        uses: ./.github/actions/clean-runner\n"
         "        with:\n          phase: start\n")
BUILD = "      - name: Build\n        run: |\n          - cargo build\n"
END = ("      - name: Clean the runner again\n        if: " + mod.GUARD + "\n"
       "        continue-on-error: true\n        timeout-minutes: 15\n"
       "        uses: ./.github/actions/clean-runner\n        with:\n          phase: end\n")


class CheckCleanRunner(unittest.TestCase):
    def check(self, *steps, runs_on="[self-hosted, macOS, ARM64, nanosb-mac]"):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / ".github/workflows").mkdir(parents=True)
            (root / ".github/workflows/w.yml").write_text(
                "name: w\non: push\njobs:\n  build:\n    # comment\n"
                f"    runs-on: {runs_on}\n    steps:\n" + "\n".join(steps))
            return mod.problems(root)

    def test_a_job_with_both_passes(self):
        self.assertEqual(self.check(CHECKOUT, START, BUILD, END), [])

    def test_a_job_elsewhere_is_not_asked(self):
        self.assertEqual(self.check(CHECKOUT, BUILD, runs_on="ubuntu-latest"), [])

    def test_a_block_list_of_labels_is_seen(self):
        found = self.check(CHECKOUT, BUILD, runs_on="\n      - self-hosted\n      - nanosb-mac")
        self.assertEqual(len(found), 2, found)

    def test_no_start(self):
        self.assertEqual(self.check(CHECKOUT, BUILD, END), [
            ".github/workflows/w.yml: build: its second step is not the clean-runner start "
            "(phase: start, no `if`)"])

    def test_no_end_or_a_step_after_it(self):
        for found in (self.check(CHECKOUT, START, BUILD), self.check(CHECKOUT, START, END, BUILD)):
            self.assertEqual(found, [".github/workflows/w.yml: build: its last step is not the "
                                     "clean-runner end (phase: end)"])

    def test_an_end_that_a_failure_would_skip(self):
        found = self.check(CHECKOUT, START, BUILD, END.replace("        if: " + mod.GUARD + "\n", ""))
        self.assertEqual(len(found), 1, found)
        self.assertIn("needs `if: always()", found[0])

    def test_an_end_that_could_fail_or_hold_the_job(self):
        for line, wanted in (("        continue-on-error: true\n", "continue-on-error"),
                             ("        timeout-minutes: 15\n", "timeout-minutes")):
            found = self.check(CHECKOUT, START, BUILD, END.replace(line, ""))
            self.assertEqual(len(found), 1, found)
            self.assertIn(wanted, found[0])

    def test_the_workflows_of_this_repository(self):
        root = _HERE.parents[1]
        self.assertEqual(mod.problems(root), [])
        self.assertGreaterEqual(len(list(mod.mac_jobs(root))), 4)


if __name__ == "__main__":
    unittest.main()
