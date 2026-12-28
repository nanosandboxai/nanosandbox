"""The shared live corpus, one test for each case (see live.py).

    NANOSB_E2E=1 python3 -m unittest sdk/python/tests/test_live.py
    NANOSB_E2E=1 python3 -m unittest sdk/python/tests/test_live.py -k attach
"""

from __future__ import annotations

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

    @classmethod
    def tearDownClass(cls) -> None:
        try:
            left = live.clean_up(cls.helper.socket, live.RUN)
        finally:
            cls.helper.close()
        assert not left, f"left behind: {left}"

    def run_case(self, name: str) -> None:
        def case(folder: str) -> None:
            client = live.limited("connect", 30, lambda: live.SandboxClient.connect(self.helper.socket))
            live.Case(client, name, live.RUN, Path(folder)).run()

        with tempfile.TemporaryDirectory(prefix=f"nsb-{live.RUN}-") as folder:
            try:
                live.then_clean_up(lambda: case(folder), lambda: live.clean_up(self.helper.socket, live.RUN))
            except AssertionError as err:
                self.fail(f"{name}: {err}\n--- the helper\n{live.tail(self.helper.log)}")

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
