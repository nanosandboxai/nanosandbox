"""Python SDK for the nanosandbox protocol helper.

Talks the versioned NDJSON control protocol (nanosb-protocol 1.0.0 / 1.1.0)
over a Unix stream socket, or on Windows over the named pipe the endpoint path
maps to (see ``windows_pipe_name``). Stdlib only.

    from nanosandbox import SandboxClient, SandboxBuilder

    client = SandboxClient.connect("/path/to/helper.sock")
    box = client.create_with(SandboxBuilder("library/alpine:latest").with_name("demo"))
    print(box.exec("echo", ["hi"])["stdout"])
"""

from .client import (
    NanosbError,
    Sandbox,
    SandboxBuilder,
    SandboxClient,
    VolumeBuilder,
    PROTOCOL_MAX,
    PROTOCOL_MIN,
    PROTOCOL_VERSION,
)
from ._winpipe import windows_pipe_name
from .runtime import ManagedRuntime, find_runtime_bin

__all__ = [
    "NanosbError",
    "Sandbox",
    "SandboxBuilder",
    "SandboxClient",
    "VolumeBuilder",
    "ManagedRuntime",
    "find_runtime_bin",
    "PROTOCOL_MAX",
    "PROTOCOL_MIN",
    "PROTOCOL_VERSION",
    "windows_pipe_name",
]
