# nanosandbox — Python SDK

A **stdlib-only** Python protocol client for the nanosandbox helper
(`nanosb-protocol` 1.0.0 / 1.1.0). It speaks NDJSON over a Unix stream socket
(on Windows, a named pipe) using only the standard library (`socket`, `json`,
`base64`; `_winapi` and `ctypes` on Windows) — no third-party dependencies.

The client surface mirrors the Rust reference client
(`crates/client/src/client.rs`) and the driver contract in
[`sdk/conformance/SPEC.md`](../conformance/SPEC.md). It passes the shared
conformance suite (41/41).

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

`remove(force=True)` stops the sandbox first. Without `force` a sandbox that runs is refused
(`invalid_state`): wait until it has stopped, or try again.

Expected output:

```text
hello from a microVM
```

## Examples

Two runnable programs live in `examples/`, run from the repository root:

- `quickstart` creates a sandbox, runs `sh -c 'echo hello from python SDK; uname -sm'`,
  writes `/tmp/example.txt` and reads it back, reads the last 5 log lines,
  then stops and removes the sandbox.
- `docker` boots a Docker-enabled sandbox (2 vCPU, 3 GiB, 4 GiB Docker data
  disk, user `developer`), waits up to 180 s for `docker info` to succeed, and
  runs `docker run --rm --network host hello-world`.

Both take an optional helper endpoint as their only argument. Given one (or
`NANOSB_SOCKET`), they connect to that running helper; otherwise they start
one with `ManagedRuntime` (same lookup and provisioning as below) and stop it
at the end. They clean up the sandbox even when a step fails, print `OK` last,
and exit 0 on success or non-zero with the error on stderr.

The scripts use the installed `nanosandbox` package, or the one in
`sdk/python` when it is not installed.

macOS / Linux:

```bash
python3 sdk/python/examples/quickstart.py                 # managed helper
python3 sdk/python/examples/quickstart.py /path/to/helper.sock
python3 sdk/python/examples/docker.py /path/to/helper.sock
```

Windows (PowerShell; the endpoint is still a path, mapped to a named pipe):

```powershell
py sdk\python\examples\quickstart.py                      # managed helper
py sdk\python\examples\quickstart.py C:\path\to\helper.sock
py sdk\python\examples\docker.py C:\path\to\helper.sock
```

| Variable | Used by | Meaning |
|---|---|---|
| `NANOSB_SOCKET` | both | Helper endpoint to connect to (the argument wins) |
| `NANOSB_EXAMPLE_IMAGE` | `quickstart` | Image (default `docker.io/library/alpine:latest`) |
| `NANOSB_DOCKER_IMAGE` | `docker` | Image (default `ghcr.io/nanosandboxai/nanosandbox/claude-docker:5f7d67a`) |
| `NANOSB_RUNTIME_BIN`, `NANOSB_HOME`, `NANOSB_VERSION`, ... | both, managed mode | Helper lookup and provisioning (see `ManagedRuntime`) |

Expected `quickstart` output (name suffix is the process id; `mode` shows
`managed <temp dir>/helper.sock` when no endpoint is given; the `uname` line
is `Linux aarch64` on Apple Silicon):

```text
mode: connect /path/to/helper.sock
protocol: 1.1.0
capabilities: lifecycle,exec,fs,logs,...
created example-python-12345 (running)
exec exit=0
  | hello from python SDK
  | Linux x86_64
fs read: written by the python SDK
logs: <n> lines
stopped
removed
OK
```

Expected `docker` output:

```text
mode: connect /path/to/helper.sock
protocol: 1.1.0
capabilities: ...,docker,...
created example-docker-python-12345 (running)
dockerd ready after <n> s
docker run exit=0
  |
  | Hello from Docker!
  | This message shows that your installation appears to be working correctly.
  ...
stopped
removed
OK
```

If the helper does not advertise the `docker` capability, `docker` prints
`docker capability not advertised by this helper` and exits 2.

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

**Attach sessions:** `send_input` and `resize` wait for the helper's ack; console output that arrives before it is kept and given out by the next `read_events`, in order. If the console ends while one of them waits, it fails with code `transport`, and `read_events` still gives out the rest and then the end. One thread can read while another writes. The kept output has no limit, and an ack that never comes blocks the call: there are no timeouts yet.

**Output size:** `exec` buffers the command's output in the helper: at most 64 MB of stdout and stderr together, past which the call fails. `exec_stream` streams it and has no limit.

## Shared volumes

A shared volume is a disk that outlives its sandboxes: the runtime makes and
formats it, a sandbox attaches it by name, and you can save versions of it and
go back to one. One sandbox writes at a time. A read-only sandbox gets its own
copy when it is created: of the disk or, while another sandbox writes, of the
newest version. These calls go to the client and need no running sandbox
([decision](../../docs/decisions/shared-volumes.md)).

```python
from nanosandbox import NanosbError, SandboxBuilder, SandboxClient, VolumeBuilder

client = SandboxClient.connect("/path/to/helper.sock")
client.supports("shared_volumes")        # False with an older helper

# Create: 1 GiB (whole MiB, at least 64 MiB).
client.volume_create(VolumeBuilder.shared("home", 1 << 30).build())

# Attach by name; readonly=True for a sandbox that only reads.
box = client.create_with(
    SandboxBuilder("library/alpine:latest")
    .with_name("demo")
    .mount_volume("home", "/home/developer")
)
box.start()
box.fs_write("/home/developer/notes.txt", b"hello")

# Save a version while the sandbox runs, and list the versions.
saved = client.volume_checkpoint("home")
[v["id"] for v in client.volume_checkpoints("home")]   # newest first

# Going back needs a volume that no sandbox uses.
try:
    client.volume_restore("home", saved["id"])
except NanosbError as e:
    e.code                               # "invalid_state": still in use
box.remove(force=True)
client.volume_restore("home", saved["id"])
```

| Client method | Returns |
|---|---|
| `volume_create(spec)` | the volume; `spec` comes from `VolumeBuilder` |
| `volume_list()` | every volume of the host |
| `volume_get(volume)` | one volume |
| `volume_remove(volume)` | nothing; refused while a running sandbox uses it |
| `volume_checkpoint(volume)` | the version that was saved; a running sandbox goes on |
| `volume_checkpoints(volume)` | the saved versions, newest first |
| `volume_restore(volume, checkpoint)` | the volume, back at that version; the present content is saved first |
| `volume_copy(volume, new_name)` | the new volume |

Where the host cannot clone a file (ext4, NTFS), `volume_checkpoint` and
`volume_copy` answer `invalid_state` while a sandbox writes to the volume.

The last four work on shared volumes only. `volume_create`, `volume_list`,
`volume_get` and `volume_remove` also exist on a sandbox handle, as before.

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

The bundle is checked against the sha256 published beside it
(`<bundle>.sha256`), or against `NANOSB_RUNTIME_SHA256` when that is set.
A mismatch installs nothing, and neither does a mirror (`NANOSB_RUNTIME_URL`)
without that file: set `NANOSB_RUNTIME_SHA256` for it.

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

Conformance driver — all 41 scenarios in `sdk/conformance/scenarios/`:

```bash
python3 sdk/python/conformance/run.py
# NANOSB_CONFORMANCE_BIN=/path/to/nanosb-conformance python3 sdk/python/conformance/run.py
```

Live tests (opt-in: `NANOSB_E2E=1`; without it they are skipped, with it a
missing helper or image is a failure): a smoke test through `ManagedRuntime`,
the [live corpus](../conformance/README.md#the-live-corpus) and the first use
from an empty `NANOSB_HOME`. All of them, with the runtime in `NANOSB_HOME`:

```bash
python3 scripts/sdk/live.py python   # needs NANOSB_RUNTIME_BIN and NANOSB_HOME (docs/ci.md)
NANOSB_E2E=1 python3 -m unittest sdk/python/tests/test_live.py -k attach   # one case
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
│   ├── live.py                 # support of the live tests + the steps of the live corpus
│   ├── test_live_support.py    # unit tests of live.py
│   ├── test_live.py            # opt-in: the live corpus, one test per case
│   ├── test_first_use.py       # opt-in: download, install, start from an empty home
│   └── test_e2e.py             # opt-in: live smoke test
└── conformance/
    └── run.py                  # conformance driver
```