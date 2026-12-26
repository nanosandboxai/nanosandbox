"""The shared live corpus, one test for each case (see live.py).

    NANOSB_E2E=1 python3 -m unittest sdk/python/tests/test_live.py
    NANOSB_E2E=1 python3 -m unittest sdk/python/tests/test_live.py -k attach
"""

from __future__ import annotations

import os
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import live  # noqa: E402


@unittest.skipUnless(live.ENABLED, live.WHY_NOT)
class LiveCorpusTest(unittest.TestCase):
    helper: live.Helper

    @classmethod
    def setUpClass(cls) -> None:
        cls.helper = live.Helper()
        cls.run_name = f"py{os.getpid()}"

    @classmethod
    def tearDownClass(cls) -> None:
        try:
            left = live.limited("clean up", 60, lambda: live.clean_up(cls.helper.socket, cls.run_name))
        finally:
            cls.helper.close()
        assert not left, f"left behind: {left}"

    def run_case(self, name: str) -> None:
        with tempfile.TemporaryDirectory(prefix="nsb-live-") as folder:
            prefix = self.run_name
            problem = None
            try:
                client = live.limited("connect", 30, lambda: live.SandboxClient.connect(self.helper.socket))
                live.Case(client, name, prefix, Path(folder)).run()
            except Exception as err:  # noqa: BLE001 - reported below, with the helper's log
                problem = err
            finally:
                live.limited("clean up", 60, lambda: live.clean_up(self.helper.socket, prefix))
            if problem is not None:
                self.fail(f"{name}: {problem}\n--- the helper\n{live.tail(self.helper.log)}")

    def test_only_what_is_listed_is_missing(self) -> None:
        needed = {op for case in live.cases() for op in live.missing_for(case)}
        self.assertEqual(sorted(needed), live.missing_ops())


def _add(name: str) -> None:
    ops = live.missing_for(name)
    if ops:
        print(f"MISSING {name}: this SDK has no {', '.join(ops)}", file=sys.stderr)
        return
    setattr(LiveCorpusTest, f"test_{name}", lambda self: self.run_case(name))


for _case in live.cases():
    _add(_case)


if __name__ == "__main__":
    unittest.main()
