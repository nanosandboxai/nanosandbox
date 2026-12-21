# Hello handshake against the installed nanosb-runtime.exe (started by run-helper-checks.ps1).
import os, sys, json
sys.path.insert(0, os.environ["NSB_SDK_PY"])
from nanosandbox.client import _Conn
conn = _Conn(os.environ["NANOSB_HELPER_SOCKET"])
try:
    hello = conn.hello
finally:
    conn.close()
print(json.dumps(hello))
caps = hello.get("capabilities", [])
need = ["lifecycle", "exec", "fs", "logs", "metrics", "networking", "handles", "ephemeral", "secrets",
        "volumes", "snapshots", "pause", "restart", "wait", "docker", "docker_bridge"]
missing = [c for c in need if c not in caps]
print("capabilities:", len(caps), caps)
print("missing:", missing)
sys.exit(1 if missing or hello.get("type") != "hello_ok" else 0)
