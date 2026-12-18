"""Hello handshake with a running nanosb-runtime.exe (release install test).

Run through scripts/sdk/with-helper.ps1 -WithDeps, which sets
NANOSB_HELPER_SOCKET. Uses the Python SDK's connection from this checkout.
With the WHP support files next to the helper it must advertise the VM verbs,
and with libkrunfw.docker-netfilter beside libkrunfw.dll also docker_bridge
(protocol 1.1.0). A hosted runner has no WHP, but the capability list depends
only on the files, so this holds there too. Prints HELLO_OK.
"""

import os
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[3] / "sdk" / "python"))

from nanosandbox.client import _Conn  # noqa: E402

conn = _Conn(os.environ["NANOSB_HELPER_SOCKET"])
try:
    hello = conn.hello
finally:
    conn.close()
print(hello)
caps = hello.get("capabilities", [])
need = ["lifecycle", "exec", "fs", "networking", "docker", "docker_bridge"]
missing = [c for c in need if c not in caps]
if hello.get("type") != "hello_ok" or hello.get("protocol") != "1.1.0" or missing:
    print(f"hello check failed: protocol {hello.get('protocol')}, missing {missing}")
    sys.exit(1)
print("HELLO_OK")
