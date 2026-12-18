"""Quickstart: create a sandbox, exec, write/read a file, read logs, clean up.

    python sdk/python/examples/quickstart.py [socket]

With a socket argument (or NANOSB_SOCKET) the example connects to a running
helper; otherwise it starts one with ManagedRuntime and stops it at the end.
The image is NANOSB_EXAMPLE_IMAGE (default docker.io/library/alpine:latest).
Runs unchanged on macOS, Linux and Windows.
"""

from __future__ import annotations

import os
import sys
from pathlib import Path

# Use the SDK from this repository when it is not installed.
try:
    import nanosandbox  # noqa: F401
except ImportError:
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from nanosandbox import ManagedRuntime, NanosbError, SandboxClient  # noqa: E402

LANG = "python"


def open_client(argv):
    """Connect to the endpoint from argv[1] / NANOSB_SOCKET, or start a
    ManagedRuntime. Returns (client, runtime or None)."""
    socket_path = argv[1] if len(argv) > 1 else os.environ.get("NANOSB_SOCKET")
    if socket_path:
        try:
            client = SandboxClient.connect(socket_path)
        except OSError as err:
            raise RuntimeError(f"cannot connect to helper at {socket_path}: {err}") from err
        print(f"mode: connect {socket_path}")
        return client, None
    runtime = ManagedRuntime()
    try:
        client = SandboxClient.connect(str(runtime.socket))
    except BaseException:
        runtime.close()
        raise
    print(f"mode: managed {runtime.socket}")
    return client, runtime


def sandbox_exists(client: SandboxClient, name: str) -> bool:
    try:
        client.get(name)
        return True
    except NanosbError as err:
        if err.is_not_found():
            return False
        raise


def print_lines(text: str) -> None:
    for line in text.splitlines():
        print(f"  | {line}")


def run(argv) -> None:
    client, runtime = open_client(argv)
    name = f"example-{LANG}-{os.getpid()}"
    try:
        print(f"protocol: {client.protocol_version()}")
        print(f"capabilities: {','.join(client.capabilities())}")

        image = os.environ.get("NANOSB_EXAMPLE_IMAGE", "docker.io/library/alpine:latest")
        box = client.create(
            {"image": image, "name": name, "cpus": 1, "memory_mb": 512, "detached": True}
        )
        print(f"created {box.name} ({box.state()})")

        result = box.exec("sh", ["-c", f"echo hello from {LANG} SDK; uname -sm"])
        print(f"exec exit={result['exit_code']}")
        print_lines(result.get("stdout", ""))

        content = f"written by the {LANG} SDK\n"
        box.fs_write("/tmp/example.txt", content.encode("utf-8"))
        read_back = box.fs_read_to_string("/tmp/example.txt")
        print(f"fs read: {read_back.strip()}")
        if read_back != content:
            raise RuntimeError(f"fs read mismatch: expected {content!r}, got {read_back!r}")

        lines = box.logs(tail=5)
        print(f"logs: {len(lines)} lines")
        for line in lines:
            print(f"  | {line.get('data', '').rstrip()}")

        box.stop()
        print("stopped")
        box.remove(force=True)
        print("removed")
    finally:
        try:
            if sandbox_exists(client, name):
                client.sandbox(name).remove(force=True)
        except Exception as err:  # cleanup must not hide the original error
            print(f"cleanup: {err}", file=sys.stderr)
        if runtime is not None:
            runtime.close()
    print("OK")


def main() -> int:
    try:
        run(sys.argv)
    except Exception as err:
        print(f"error: {type(err).__name__}: {err}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
