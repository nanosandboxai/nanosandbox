"""The smoke test: most verbs once, through `ManagedRuntime`, on a real
sandbox. The exact checks are in the live corpus (test_live.py).

Opt-in: without NANOSB_E2E=1 it stays out of the unit run. With it, a missing
helper or image is a failure, never a skip. NANOSB_TEST_IMAGE sets the image.

    NANOSB_E2E=1 python3 -m unittest sdk/python/tests/test_e2e.py
"""

from __future__ import annotations

import os
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

import live  # noqa: E402
from live import SandboxClient  # noqa: E402
from nanosandbox.runtime import ManagedRuntime  # noqa: E402


@unittest.skipUnless(live.ENABLED, live.WHY_NOT)
class LiveE2ETest(unittest.TestCase):
    def test_live_microvm_smoke(self) -> None:
        name = f"pysmoke{os.getpid()}"
        with ManagedRuntime(live.helper_bin()) as rt:
            try:
                live.limited("the smoke test", 180, lambda: self.smoke(rt, name))
            except Exception as err:
                raise AssertionError(f"{err}{live.box_logs([name])}") from err
            finally:
                live.limited("clean up", 60, lambda: live.clean_up(str(rt.socket), name))

    def smoke(self, rt: ManagedRuntime, name: str) -> None:
        client = SandboxClient.connect(str(rt.socket))
        self.assertTrue(client.capabilities())

        sandbox = client.create(
            {"image": live.IMAGE, "name": name, "cpus": 1, "memory_mb": 256, "detached": True}
        )
        self.assertEqual(sandbox.state(), "running")

        info = client.get(name)
        self.assertEqual(info["name"], name)
        self.assertEqual(info["state"], "running")

        out = sandbox.exec("echo", ["hello-from-live"])
        self.assertEqual(out["exit_code"], 0)
        self.assertEqual(out["stdout"].strip(), "hello-from-live")

        sandbox.fs_write("/tmp/live-conformance", b"written-by-live")
        self.assertEqual(sandbox.fs_read_to_string("/tmp/live-conformance"), "written-by-live")
        self.assertTrue(sandbox.fs_exists("/tmp/live-conformance"))
        sandbox.fs_mkdir("/tmp/live-conformance-dir", True)
        stat = sandbox.fs_stat("/tmp/live-conformance-dir")
        self.assertTrue(stat.get("stat", stat).get("is_dir"))

        self.assertTrue(sandbox.logs(10))
        self.assertGreater(sandbox.metrics()["disk_used_bytes"], 0)
        self.assertIn(name, [s["name"] for s in client.list(True)])

        stream_stdout = []
        code = sandbox.exec_stream({"command": "echo", "args": ["hello-stream"]},
                                   lambda ev: stream_stdout.append(ev.get("data", "")) if ev.get("event") == "stdout" else None)
        self.assertEqual(code, 0)
        self.assertEqual("".join(stream_stdout).strip(), "hello-stream")

        sh = sandbox.shell("echo hello-shell")
        self.assertEqual(sh["exit_code"], 0)
        self.assertEqual(sh["stdout"].strip(), "hello-shell")

        session = sandbox.attach_session()
        session.close()

        sandbox.secret_set("LIVE_TOKEN", "s3cr3t")
        secrets = sandbox.secret_list()
        self.assertIn("LIVE_TOKEN", [s["key"] for s in secrets])
        self.assertTrue(all(s.get("value") in (None, "") for s in secrets))
        sandbox.secret_remove("LIVE_TOKEN")

        sandbox.pause()
        self.assertEqual(sandbox.state(), "running")
        sandbox.resume()
        self.assertEqual(sandbox.exec("echo", ["after-resume"])["stdout"].strip(), "after-resume")

        vol = f"{name}-vol"
        sandbox.volume_create(vol, str(rt.dir / "vol-data"))
        self.assertIn(vol, [v["name"] for v in sandbox.volume_list()])
        sandbox.volume_remove(vol)

        snap = sandbox.snapshot_create()
        self.assertIn(snap["id"], [s["id"] for s in client.snapshots()])
        sandbox.snapshot_restore(snap["id"], f"{name}-restored")
        sandbox.snapshot_remove(snap["id"])
        client.sandbox(f"{name}-restored").remove(True)

        sandbox.stop(True)
        client.sandbox(name).remove(True)
        self.assertNotIn(name, [s["name"] for s in client.list(True)])


if __name__ == "__main__":
    unittest.main()