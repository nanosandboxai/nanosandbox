"""The first use of the SDK on a computer without the runtime: from an empty
NANOSB_HOME, `ManagedRuntime` downloads the bundle, checks it, installs it and
starts it, and one command runs in a sandbox.

Opt-in like the other live tests. NANOSB_LIVE_BUNDLE_URL is a web server with
`v<version>/nanosandbox-runtime-<os>-<arch>.*` and its `.sha256`, as in a
release; scripts/sdk/live.py builds the bundle and serves it.
"""

from __future__ import annotations

import contextlib
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parent))

import live  # noqa: E402
from nanosandbox.runtime import ManagedRuntime, find_runtime_bin, runtime_bin_name  # noqa: E402


@contextlib.contextmanager
def captured_stderr():
    """What this process and its children write to standard error, once done."""
    said, own = [], os.dup(2)
    with tempfile.TemporaryFile() as file:
        os.dup2(file.fileno(), 2)
        try:
            yield said
        finally:
            os.dup2(own, 2)
            os.close(own)
            file.seek(0)
            said.append(file.read().decode("utf-8", "replace"))


@unittest.skipUnless(live.ENABLED, live.WHY_NOT)
class FirstUseTest(unittest.TestCase):
    def setUp(self) -> None:
        url = os.environ.get("NANOSB_LIVE_BUNDLE_URL")
        self.assertTrue(url, "NANOSB_LIVE_BUNDLE_URL is not set (scripts/sdk/live.py sets it)")
        # Short: the sockets of a sandbox are below it. live.py gives one that
        # it finds again if this program is killed, and removes it.
        self.home = os.environ.get("NANOSB_LIVE_HOME") or tempfile.mkdtemp(prefix="nsb-")
        if self.home != os.environ.get("NANOSB_LIVE_HOME"):
            self.addCleanup(shutil.rmtree, self.home, ignore_errors=True)
        self.assertEqual(os.listdir(self.home), [])
        # live.py shows the helper's log after a failure.
        env = {k: v for k, v in os.environ.items() if not k.startswith("NANOSB_") or k == "NANOSB_HELPER_LOG"}
        env.update(NANOSB_HOME=self.home, NANOSB_RUNTIME_URL=str(url))
        patch = mock.patch.dict(os.environ, env, clear=True)
        patch.start()
        self.addCleanup(patch.stop)
        self.assertIsNone(find_runtime_bin(), "this helper would be used, and nothing installed")

    def test_download_install_start_and_run(self) -> None:
        installed = Path(self.home) / "bin" / runtime_bin_name()
        with mock.patch.dict(os.environ, NANOSB_RUNTIME_SHA256="0" * 64):
            with captured_stderr() as said, self.assertRaises(subprocess.CalledProcessError):
                live.limited("a bundle with the wrong sha256", 120, lambda: ManagedRuntime().close())
        self.assertIn("sha256 mismatch", said[0])
        self.assertFalse(installed.exists(), "a bundle with the wrong sha256 was installed")

        rt = live.limited("install and start", 120, ManagedRuntime)
        try:
            self.assertEqual(Path(rt.binary), installed)
            live.then_clean_up(
                lambda: live.with_logs([live.RUN], "create and exec", live.CREATE_LIMIT, lambda: self.run_one(rt)),
                lambda: live.clean_up(str(rt.socket), live.RUN),
            )
        finally:
            rt.close()

    def run_one(self, rt: ManagedRuntime) -> None:
        client = live.SandboxClient.connect(str(rt.socket))
        box = client.create(
            {"image": live.IMAGE, "name": live.RUN, "cpus": 1, "memory_mb": 256, "detached": True}
        )
        out = live.result_of(box.exec("echo", ["first"]), {})
        self.assertEqual(out, {"exit_code": 0, "stdout": "first\n", "stderr": ""})


if __name__ == "__main__":
    unittest.main()
