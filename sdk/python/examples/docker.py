"""Docker in a sandbox: boot a Docker-enabled sandbox and run hello-world.

    python sdk/python/examples/docker.py [socket]

With a socket argument (or NANOSB_SOCKET) the example connects to a running
helper; otherwise it starts one with ManagedRuntime and stops it at the end.
The image is NANOSB_DOCKER_IMAGE (default
ghcr.io/nanosandboxai/nanosandbox/claude-docker:5f7d67a). Exits 2 when the
helper does not advertise the "docker" capability.
"""

from __future__ import annotations

import os
import sys
import time
from pathlib import Path

# Use the SDK from this repository when it is not installed.
try:
    import nanosandbox  # noqa: F401
except ImportError:
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from nanosandbox import ManagedRuntime, NanosbError, SandboxClient  # noqa: E402

LANG = "python"
DEFAULT_IMAGE = "ghcr.io/nanosandboxai/nanosandbox/claude-docker:5f7d67a"
DOCKERD_TIMEOUT_SECS = 180
DOCKERD_POLL_SECS = 3


class CapabilityMissing(Exception):
    pass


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


def wait_for_dockerd(box) -> None:
    start = time.monotonic()
    while True:
        try:
            result = box.exec("docker", ["info"])
            if result["exit_code"] == 0:
                print(f"dockerd ready after {time.monotonic() - start:.0f} s")
                return
            last = result.get("stderr", "").strip()
        except NanosbError as err:  # the guest may still be coming up
            last = str(err)
        if time.monotonic() - start + DOCKERD_POLL_SECS > DOCKERD_TIMEOUT_SECS:
            raise RuntimeError(f"dockerd not ready after {DOCKERD_TIMEOUT_SECS} s: {last}")
        time.sleep(DOCKERD_POLL_SECS)


def run(argv) -> None:
    client, runtime = open_client(argv)
    name = f"example-docker-{LANG}-{os.getpid()}"
    try:
        print(f"protocol: {client.protocol_version()}")
        capabilities = client.capabilities()
        print(f"capabilities: {','.join(capabilities)}")
        if "docker" not in capabilities:
            raise CapabilityMissing()

        image = os.environ.get("NANOSB_DOCKER_IMAGE", DEFAULT_IMAGE)
        box = client.create(
            {
                "image": image,
                "name": name,
                "cpus": 2,
                "memory_mb": 3072,
                "user": "developer",
                "home": "/home/developer",
                "detached": True,
                "docker": {"enabled": True, "data_size_bytes": 4294967296},
            }
        )
        print(f"created {box.name} ({box.state()})")

        wait_for_dockerd(box)

        result = box.exec("docker", ["run", "--rm", "--network", "host", "hello-world"])
        stdout = result.get("stdout", "")
        print(f"docker run exit={result['exit_code']}")
        print_lines(stdout)
        if result["exit_code"] != 0:
            raise RuntimeError(f"docker run failed: {result.get('stderr', '').strip()}")
        if "Hello from Docker!" not in stdout:
            raise RuntimeError("docker run output lacks 'Hello from Docker!'")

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
    except CapabilityMissing:
        print("docker capability not advertised by this helper")
        return 2
    except Exception as err:
        print(f"error: {type(err).__name__}: {err}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
