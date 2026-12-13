# nanosandbox — Python SDK

A **stdlib-only** Python protocol client for the nanosandbox helper
(`nanosb-protocol` 1.0.0 / 1.1.0). It speaks NDJSON over a Unix stream socket
(on Windows, a named pipe) using only the standard library (`socket`, `json`,
`base64`; `_winapi` and `ctypes` on Windows) — no third-party dependencies.

The client surface mirrors the Rust reference client
(`crates/client/src/client.rs`) and the driver contract in
[`sdk/conformance/SPEC.md`](../conformance/SPEC.md). It passes the shared
conformance suite (40/40).

## Requirements

- Python 3.9+ (macOS, Linux, or Windows 11 x64)

## Install

```bash
pip install nanosandbox-sdk
```

For local development, install from the repo:

```bash
pip install ./sdk/python          # or: pip install -e ./sdk/python
```

## Quickstart (complete program)

`ManagedRuntime` starts the helper on first use; the first run also downloads
the runtime bundle. Save as `demo.py` and run `python demo.py`:

```python
from nanosandbox import ManagedRuntime, SandboxBuilder, SandboxClient

with ManagedRuntime() as rt:
    client = SandboxClient.connect(str(rt.socket))
    box = client.create_with(
        SandboxBuilder("library/alpine:latest").with_name("demo").with_resources(1, 512)
    )
    box.start()

    print(box.exec("echo", ["hello from a microVM"])["stdout"], end="")

    box.remove(force=True)
```

Expected output:

```text
hello from a microVM
```

## Usage

```python
from nanosandbox import SandboxClient, SandboxBuilder

# Connect to the helper socket (performs the hello handshake).
client = SandboxClient.connect("/path/to/helper.sock")
client.supports("exec")  # True | False

# Create a sandbox with the fluent builder.
spec = (
    SandboxBuilder("library/alpine:latest")
    .with_name("demo")
    .with_resources(2, 512)
    .publish_tcp(8080, 80)
    .with_label("team", "sdk")
    .build()
)
box = client.create(spec)

# Lifecycle.
box.start()
box.state()               # "running"

# Buffered exec.
out = box.exec("echo", ["hi"])          # {"exit_code": 0, "stdout": "hi\n", ...}

# Streamed exec: opening `ok`, then guest frames until `exit`/`error`.
code = box.exec_stream({"command": "echo", "args": ["hi"]},
                       lambda ev: print(ev.get("data"), end="") if ev["event"] == "stdout" else None)

# Filesystem.
box.fs_write("/tmp/x", b"hello")
box.fs_read_to_string("/tmp/x")          # "hello"
box.fs_read("/tmp/x")                    # b"hello"
box.fs_exists("/tmp/x")                  # True
box.fs_mkdir("/tmp/dir", recursive=True)
box.fs_stat("/tmp/dir")["is_dir"]  # True

# Logs (buffered + follow) and metrics (+ stream).
lines = box.logs_with(tail=10, cursor=0, source="stdout")   # list of log lines
box.metrics()["disk_used_bytes"]
box.metrics_stream(100, lambda sample: print(sample["cpu_percent"]))

# Volumes, secrets, snapshots.
box.volume_create("data", "/host/volumes/data")
box.secret_set("API_KEY", "s3cr3t")
snap = box.snapshot_create()

# Typed errors.
from nanosandbox import NanosbError
try:
    client.get("missing")
except NanosbError as e:
    e.code            # "not_found"
    e.is_not_found()  # True
```

Every call dials a fresh connection and re-negotiates the `hello` handshake
(stateless). The client offers protocol `1.0.0`..`1.1.0` and accepts either
answer; `client.protocol_version()` returns the negotiated version. A `1.1.0`
helper can advertise the `docker` / `docker_bridge` capabilities
(`client.supports("docker")`); unknown capabilities are ignored. Streaming verbs (`exec_stream`, `attach`, `logs` with `follow`,
`metrics_stream`, `fs_write_stream`) hold one connection for the stream: an
opening `ok` ack, then frames until the terminal frame (`guest exit/error` or
`event done`).

## Managing a real sandbox (`ManagedRuntime`)

`ManagedRuntime` locates and starts the real `nanosb-runtime` helper so you can
boot and manage microVMs without launching it yourself:

```python
from nanosandbox import ManagedRuntime, SandboxClient

with ManagedRuntime() as rt:
    client = SandboxClient.connect(str(rt.socket))
    box = client.create({"image": "library/alpine:latest", "name": "demo"})
    print(box.exec("echo", ["hello from a microVM"])["stdout"])
```

The helper is found via `NANOSB_RUNTIME_BIN` → `$NANOSB_HOME/bin/nanosb-runtime`
→ `PATH` → the repo `target/debug/nanosb-runtime`.

If the helper is missing, `ManagedRuntime` auto-provisions it: it runs the shared
`ensure-runtime.sh` provisioner (located via `NANOSB_PROVISIONER` → the repo
`scripts/sdk/ensure-runtime.sh`, or an embedded copy shipped with the package),
which downloads, verifies, and installs the runtime into `$NANOSB_HOME`, pinned
to the SDK's release version. So `pip install nanosandbox-sdk` is the only step
needed. Config comes from the environment: `NANOSB_HOME`, `NANOSB_VERSION`
(required to download), `NANOSB_RUNTIME_URL`, `NANOSB_RUNTIME_SHA256`,
`NANOSB_OFFLINE=1` to never download, and `NANOSB_PROVISIONER`.

## Windows

The SDK runs unchanged on Windows 11 x64 with Python 3.9+; no administrator
rights are needed. Endpoints are still filesystem paths (`helper.sock`), so
the same code works on every OS. What differs is the transport
([protocol §2.1](../../docs/protocol/protocol.md)):

- **Named pipe.** An endpoint path maps to `\\.\pipe\nanosb-<h>`, where `<h>`
  is the first 16 hex characters of the SHA-256 of the normalised path
  (`nanosandbox.windows_pipe_name(path)` computes it on any OS). The file at
  the path marks the endpoint as live: when it is missing, `connect` raises
  `FileNotFoundError`, just like a missing Unix socket.
- **Dial.** The pipe is opened with overlapped I/O (`_winapi.CreateFile`,
  `FILE_FLAG_OVERLAPPED`) at identification-level impersonation, so one thread
  can read while another writes (streaming, `attach_session`). While every pipe
  instance is busy the client waits up to 5 s. Socket-style timeouts
  (`settimeout`) raise `socket.timeout`.
- **Server identity check.** Before the first byte is written, the client
  checks via `ctypes` that the process serving the pipe runs as the same
  Windows user (`GetNamedPipeServerProcessId` → process token user). If the
  token cannot be read because access is denied (an elevated server of the
  same user), the pipe's owner SID must be that user. Otherwise the connection
  is closed and a `PermissionError` naming the pipe is raised.
- **`ManagedRuntime`.** Looks for `nanosb-runtime.exe` (`NANOSB_RUNTIME_BIN` →
  `%NANOSB_HOME%\bin` → `PATH` → the repo `target\debug`; `NANOSB_HOME`
  defaults to `%USERPROFILE%\.nanosandbox`). When the helper is missing it runs
  `ensure-runtime.ps1` (`NANOSB_PROVISIONER` → the repo
  `scripts\sdk\ensure-runtime.ps1` → the copy embedded in the package) with
  `%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe -NoProfile
  -NonInteractive -ExecutionPolicy Bypass -File`, which downloads
  `nanosandbox-runtime-windows-amd64.zip` (same `NANOSB_VERSION` pinning and
  env knobs as on macOS/Linux). It then starts `nanosb-runtime.exe serve
  --socket <temp dir>\helper.sock`, waits for the endpoint file, and
  terminates the helper and removes the directory on close.

## Headless code agents

Run Claude, Codex, or another coding agent in the sandbox instead of Alpine:
see [Headless Code Agents](https://nanosandbox.ai/docs/sdk/agents) and the
shared example in [`../README.md`](../README.md).

## Testing

Unit tests (in-process fake helper, no VM; on Windows the fake serves a
named pipe):

```bash
python3 -m unittest discover -s sdk/python/tests
```

Handshake against a running helper (opt-in, any OS; skipped unless
`NANOSB_HELPER_SOCKET` is set):

```bash
nanosb-runtime serve --socket /tmp/nb/helper.sock &
NANOSB_HELPER_SOCKET=/tmp/nb/helper.sock python3 -m unittest sdk/python/tests/test_windows_helper.py
```

Conformance driver — all 40 scenarios in `sdk/conformance/scenarios/`:

```bash
python3 sdk/python/conformance/run.py
# NANOSB_CONFORMANCE_BIN=/path/to/nanosb-conformance python3 sdk/python/conformance/run.py
```

Live microVM E2E (opt-in; needs the helper + libkrun/gvproxy + a cached image):

```bash
NANOSB_E2E=1 python3 sdk/python/tests/test_e2e.py
```

## Layout

```
sdk/python/
├── pyproject.toml              # package metadata
├── nanosandbox/
│   ├── client.py               # NanosbError, Conn, Sandbox, SandboxBuilder, SandboxClient
│   ├── _winpipe.py             # Windows named-pipe transport + pipe name + identity check
│   └── runtime.py              # ManagedRuntime (+ embedded ensure-runtime.sh/.ps1)
├── tests/
│   ├── test_client.py          # unit tests + fake NDJSON helper (Unix socket / named pipe)
│   ├── test_winpipe.py         # pipe-name vectors + identity decision (every OS)
│   ├── test_runtime.py         # ManagedRuntime lookup/provisioning, POSIX + Windows branches
│   ├── test_windows_helper.py  # opt-in handshake against a running helper
│   └── test_e2e.py             # opt-in live microVM smoke
└── conformance/
    └── run.py                  # conformance driver
```