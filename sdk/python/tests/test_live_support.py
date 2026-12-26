"""Unit tests of live.py, the support of the live tests: no helper, no sandbox."""

from __future__ import annotations

import json
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import live  # noqa: E402


class LiveSupportTest(unittest.TestCase):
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
