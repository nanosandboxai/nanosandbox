"""Unit tests of live.py, the support of the live tests: no helper, no sandbox."""

from __future__ import annotations

import json
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import live  # noqa: E402


def fail(message: str):
    def step() -> None:
        raise AssertionError(message)

    return step


class LiveSupportTest(unittest.TestCase):
    def test_a_failure_and_a_failed_clean_up_are_both_reported(self) -> None:
        with self.assertRaises(AssertionError) as both:
            live.then_clean_up(fail("the real one"), fail("the other"))
        self.assertEqual(str(both.exception), "the real one\n--- the clean-up failed: the other")
        cleaned = []
        with self.assertRaises(AssertionError) as one:
            live.then_clean_up(fail("the real one"), lambda: cleaned.append(1))
        self.assertEqual((str(one.exception), cleaned), ("the real one", [1]))
        with self.assertRaisesRegex(AssertionError, "^the clean-up failed: the other$"):
            live.then_clean_up(lambda: None, fail("the other"))

    def test_only_the_exact_run_id_is_ours(self) -> None:
        names = ["go1", "go1-a", "go1x", "go10-a", "ago1", "go"]
        self.assertEqual([n for n in names if live.of_run(n, "go1")], ["go1", "go1-a"])

    def test_a_corpus_that_checks_nothing_is_refused(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            with self.assertRaisesRegex(AssertionError, "no cases in"):
                live.cases(folder)
            for steps, why in (
                ([], "x has no steps"),
                ([{"op": "state", "start": "s", "expect": "running"}], "s expects something and is never joined"),
            ):
                (folder / "x.json").write_text(json.dumps({"steps": steps}))
                with self.assertRaisesRegex(AssertionError, why):
                    live.steps_of("x", folder)


if __name__ == "__main__":
    unittest.main()
