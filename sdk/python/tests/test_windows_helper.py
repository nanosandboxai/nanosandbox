"""Handshake against a real helper endpoint (any OS; on Windows a named pipe).

Opt-in: set NANOSB_HELPER_SOCKET to the endpoint of a running helper, e.g.

    nanosb-runtime serve --socket C:\\Temp\\nb\\helper.sock     (Windows)
    NANOSB_HELPER_SOCKET=C:\\Temp\\nb\\helper.sock python -m unittest sdk/python/tests/test_windows_helper.py

The helper may run with an empty NANOSB_DEPS_DIR: only the hello handshake
and `list` are exercised, which need no VM. The negotiated protocol must be
1.1.0 (set NANOSB_HELPER_PROTOCOL=1.0.0 for an older helper).
"""

import os
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from nanosandbox import SandboxClient  # noqa: E402
from nanosandbox.client import _Conn  # noqa: E402

_ENDPOINT = os.environ.get("NANOSB_HELPER_SOCKET")
# nanosb-runtime negotiates 1.1.0; override for an older helper or the
# conformance harness (which answers 1.0.0).
_PROTOCOL = os.environ.get("NANOSB_HELPER_PROTOCOL", "1.1.0")


@unittest.skipUnless(_ENDPOINT, "set NANOSB_HELPER_SOCKET to a running helper endpoint")
class HelperEndpointTest(unittest.TestCase):
    def test_hello_ok_and_capabilities(self) -> None:
        conn = _Conn(_ENDPOINT)
        try:
            self.assertEqual(conn.hello["type"], "hello_ok")
            self.assertIn(conn.hello["protocol"], ("1.0.0", "1.1.0"))
            self.assertIn("lifecycle", conn.hello.get("capabilities", []))
        finally:
            conn.close()

    def test_client_list(self) -> None:
        client = SandboxClient.connect(_ENDPOINT)
        self.assertIn("lifecycle", client.capabilities())
        self.assertEqual(client.protocol_version(), _PROTOCOL)
        sandboxes = client.list()
        self.assertIsInstance(sandboxes, list)


if __name__ == "__main__":
    unittest.main()
