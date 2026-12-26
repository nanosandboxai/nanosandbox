"""The first use of the SDK on a computer without the runtime: from an empty
NANOSB_HOME, `ManagedRuntime` downloads the bundle, checks it, installs it and
starts it, and one command runs in a sandbox.

Opt-in like the other live tests. NANOSB_LIVE_BUNDLE_URL is a web server with
`v<version>/nanosandbox-runtime-<os>-<arch>.*` and its `.sha256`, as in a
release; scripts/sdk/live.py builds the bundle and serves it.
"""

from __future__ import annotations

import os
import shutil
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))

import live  # noqa: E402
from nanosandbox.runtime import ManagedRuntime, find_runtime_bin, runtime_bin_name  # noqa: E402


@unittest.skipUnless(live.ENABLED, live.WHY_NOT)
class FirstUseTest(unittest.TestCase):
    def setUp(self) -> None:
        url = os.environ.get("NANOSB_LIVE_BUNDLE_URL")
        self.assertTrue(url, "NANOSB_LIVE_BUNDLE_URL is not set (scripts/sdk/live.py sets it)")
        # Short: the sockets of a sandbox are below it.
        self.home = tempfile.mkdtemp(prefix="nsb-")
        self.addCleanup(shutil.rmtree, self.home, ignore_errors=True)
        env = {k: v for k, v in os.environ.items() if not k.startswith("NANOSB_")}
        env.update(NANOSB_HOME=self.home, NANOSB_RUNTIME_URL=str(url))
        patch = mock.patch.dict(os.environ, env, clear=True)
        patch.start()
        self.addCleanup(patch.stop)
        self.assertIsNone(find_runtime_bin(), "this helper would be used, and nothing installed")

    def test_download_install_start_and_run(self) -> None:
        installed = Path(self.home) / "bin" / runtime_bin_name()
        with mock.patch.dict(os.environ, NANOSB_RUNTIME_SHA256="0" * 64):
            with self.assertRaises(Exception):
                live.limited("a bundle with the wrong sha256", 120, lambda: ManagedRuntime().close())
        self.assertFalse(installed.exists(), "a bundle with the wrong sha256 was installed")

        rt = live.limited("install and start", 120, ManagedRuntime)
        try:
            self.assertEqual(Path(rt.binary), installed)
            out = live.limited("create and exec", live.CREATE_LIMIT, lambda: self.run_one(rt))
            self.assertEqual(out, {"exit_code": 0, "stdout": "first\n", "stderr": ""})
        except Exception as err:
            raise AssertionError(f"{err}{live.box_logs(['one'])}") from err
        finally:
            try:
                live.limited("clean up", 60, lambda: live.clean_up(str(rt.socket), "one"))
            finally:
                rt.close()

    @staticmethod
    def run_one(rt: ManagedRuntime) -> dict:
        client = live.SandboxClient.connect(str(rt.socket))
        box = client.create(
            {"image": live.IMAGE, "name": "one", "cpus": 1, "memory_mb": 256, "detached": True}
        )
        return live.result_of(box.exec("echo", ["first"]), {})


if __name__ == "__main__":
    unittest.main()
