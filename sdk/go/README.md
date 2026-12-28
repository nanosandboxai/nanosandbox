# nanosandbox — Go SDK

A **stdlib-only** Go protocol client for the nanosandbox helper
(`nanosb-protocol` 1.0.0 / 1.1.0). It speaks NDJSON over a Unix stream socket
(macOS/Linux) or a named pipe (Windows) using only the Go standard library
(`net`, `os`, `syscall`, `encoding/base64`, `fmt`, `errors`) — no third-party
modules. The SDK ships its own minimal RFC 8259 JSON value type
(`nanosandbox/json.go`) rather than `encoding/json`, so the exact wire shape
(ordered keys, explicit `null`, integral numbers) stays under the SDK's control.

The client surface mirrors the Python SDK (`sdk/python/nanosandbox/client.py`)
and the driver contract in `sdk/conformance/SPEC.md`.

## Requirements

- Go ≥ 1.27 (uses `net.Dial("unix", ...)` on macOS/Linux, overlapped named
  pipes through `syscall` + `os.NewFile` on Windows, `os/exec` for
  `ManagedRuntime`, and the `go test` runner).

## Layout

```
sdk/go/
├── go.mod                 # module github.com/nanosandboxai/nanosandbox/sdk/go
├── README.md
├── nanosandbox/
│   ├── json.go            # minimal JSON value type, parser, serializer
│   ├── conn.go            # NanosbError, Conn, NDJSON line framing, hello
│   ├── dial*.go           # Dial (Unix socket / Windows named pipe), WindowsPipeName
│   ├── client.go          # SandboxClient (stateless, dial-per-call)
│   ├── builders.go        # SandboxBuilder, VolumeBuilder
│   ├── sandbox.go         # Sandbox (lifecycle/exec/observability) + AttachSession
│   ├── sandbox_fs.go      # Sandbox fs/storage/secrets/snapshots verbs
│   └── runtime.go         # ManagedRuntime (StartRuntime) + provisioners
├── internal/winpipe/      # pipe name, identity check, Windows pipe dial/listen
├── tests/
│   ├── client_test.go     # unit tests + fake NDJSON helper
│   └── hello_test.go      # handshake, dial, live-helper check
├── e2e/                   # opt-in (NANOSB_E2E=1), real microVMs
│   ├── e2e_test.go        # smoke test
│   ├── live_test.go       # the live corpus, one subtest per case
│   ├── first_use_test.go  # download, install, start from an empty home
│   ├── corpus_test.go     # their support + the steps of the live corpus
│   └── support_test.go    # unit tests of that support
├── examples/
│   ├── quickstart/main.go # runnable: create, exec, fs, logs, stop, remove
│   └── docker/main.go     # runnable: Docker-in-VM hello-world
└── conformance/
    └── run.go             # conformance driver
```

The repo root `go.work` file puts `sdk/go` in a Go workspace so the module is
resolvable from the repository root.

## Install

Requires Go 1.27 or newer and macOS Apple Silicon, Linux x86_64/aarch64 or
Windows 11 x64.

```bash
go get github.com/nanosandboxai/nanosandbox/sdk/go
```

## Quickstart (complete program)

The first run downloads the per-platform runtime bundle. Save this as
`main.go` and run `go run main.go`:

```go
package main

import (
	"fmt"
	"log"
	"time"

	"github.com/nanosandboxai/nanosandbox/sdk/go/nanosandbox"
)

func main() {
	rt, err := nanosandbox.StartRuntime(15 * time.Second)
	if err != nil {
		log.Fatal(err)
	}
	defer rt.Close()

	client, err := nanosandbox.Connect(rt.Socket)
	if err != nil {
		log.Fatal(err)
	}

	box, err := client.CreateWith(
		nanosandbox.NewSandboxBuilder("library/alpine:latest").
			WithName("demo").
			WithResources(1, 512),
	)
	if err != nil {
		log.Fatal(err)
	}
	if err := box.Start(); err != nil {
		log.Fatal(err)
	}

	out, err := box.Exec("echo", []string{"hello from a microVM"})
	if err != nil {
		log.Fatal(err)
	}
	stdout, _ := out.Str("stdout")
	fmt.Print(stdout)

	if err := box.Remove(true); err != nil {
		log.Fatal(err)
	}
}
```

`Remove(true)` stops the sandbox first. `Remove(false)` of a sandbox that runs is refused
(`invalid_state`): wait until it has stopped, or try again.

Expected output:

```text
hello from a microVM
```

## Usage

The snippets below are illustrative fragments (not a complete program); the
Quickstart above is the runnable end-to-end example.

```go
import "github.com/nanosandboxai/nanosandbox/sdk/go/nanosandbox"

// Connect to the helper socket (performs the hello handshake).
client, err := nanosandbox.Connect("/path/to/helper.sock")

// Capabilities advertised by the helper.
client.Supports("exec") // true | false

// Create a sandbox with the fluent builder.
builder := nanosandbox.NewSandboxBuilder("alpine:latest")
builder.WithName("demo")
builder.WithResources(2, 512)
builder.PublishTcp(8080, 80)
builder.WithLabel("team", "sdk")
box, err := client.CreateWith(builder)

// Lifecycle.
err = box.Start()
state, err := box.State() // "running"

// Buffered exec.
result, err := box.Exec("echo", []string{"hi"})
// { exit_code: 0, stdout: "hi\n", stderr: "", duration_ms: 1 }

// Streamed exec: opening `ok`, then guest frames until `exit`/`error`.
req := nanosandbox.JsonParseOr(`{"type":"exec","name":"demo","command":"echo","args":["hi"]}`)
code, err := box.ExecStream(req, func(ev nanosandbox.JsonValue) {
    event, _ := ev.Str("event")
    if event == "stdout" {
        data, _ := ev.Str("data")
        print(data)
    }
})
// code === 0

// Filesystem.
err = box.FsWrite("/tmp/x", []byte("hello"), false)
data, err := box.FsRead("/tmp/x") // []byte
text, err := box.FsReadToString("/etc/hostname")

// Logs (buffered and follow).
lines, err := box.LogsWith(10, 0, "stdout")
err = box.LogsFollowWith(func(line nanosandbox.JsonValue) {
    data, _ := line.Str("data")
    print(data)
}, 10, 0, "stdout")

// Metrics.
m, err := box.Metrics()
err = box.MetricsStream(100, func(sample nanosandbox.JsonValue) {
    cpu, _ := sample.Num("cpu_percent")
    print(cpu)
})

// Volumes, secrets, snapshots.
vol, err := box.VolumeCreate("data", "/host/volumes/data")
err = box.SecretSet("API_KEY", "s3cr3t")
snap, err := box.SnapshotCreate("")

// Attach: drive console input/resize and read guest events.
session, err := box.AttachSession()
err = session.SendInput([]byte("ls\n"))
err = session.Resize(120, 40)
for {
    ev, err := session.ReadEvents()
    if ev.IsNull() {
        break
    }
    data, _ := ev.Str("data")
    print(data)
}
session.Close()

// Typed errors.
_, err = client.Get("missing")
ne, ok := errors.AsType[*nanosandbox.NanosbError](err)
// ne.Code === "not_found"; ne.IsNotFound() === true
```

Every call dials a fresh connection and re-negotiates the `hello` handshake
(stateless, mirroring the Python SDK). Streaming verbs (`exec_stream`,
`attach`, `logs` with `follow`, `metrics_stream`, `fs_write_stream`) hold one
connection for the duration of the stream: an opening `ok` ack, then frames
until the terminal frame (`guest exit/error` or `event done`).

**Attach sessions:** `SendInput` and `Resize` wait for the helper's ack; console output that arrives before it is kept and given out by the next `ReadEvents`, in order. If the console ends while one of them waits, it fails with code `transport`, and `ReadEvents` still gives out the rest and then the end. One goroutine can read while another writes. The kept output has no limit, and an ack that never comes blocks the call: there are no timeouts yet.

**Output size:** `exec` buffers the command's output in the helper: at most 64 MB of stdout and stderr together, past which the call fails. `exec_stream` streams it and has no limit.

## Shared volumes

A shared volume is a disk of the host that outlives its sandboxes. The runtime
formats it, attaches it by name and keeps saved versions of it. The helper must
advertise `shared_volumes`.

```go
// Create: name and size in bytes (whole MiB, at least 64).
_, err = client.VolumeCreate(nanosandbox.NewSharedVolumeBuilder("home", 1<<30).Build())

// Attach by name; the last argument is read-only.
box, err := client.CreateWith(nanosandbox.NewSandboxBuilder("library/alpine:latest").
    WithName("demo").
    MountVolume("home", "/data", false))
err = box.Start()

// Save a version while the sandbox runs, and list the versions.
saved, err := client.VolumeCheckpoint("home")
versions, err := client.VolumeCheckpoints("home")
for _, v := range versions {
    id, _ := v.Str("id")
    fmt.Println(id)
}

// Go back: the volume must be free.
err = box.Stop(false)
_, err = box.WaitUntilStopped(30)
id, _ := saved.Str("id")
_, err = client.VolumeRestore("home", id)
```

A volume has one writer at a time. A read-only sandbox gets a private copy when
it is created: of the newest version while another sandbox writes, else of the
present content. Each stop of a sandbox that writes saves a version too. Where
the host cannot clone files (ext4, NTFS), a volume can be saved and copied only
while no sandbox writes to it (`invalid_state` otherwise).
Restoring needs a volume that no sandbox uses (`invalid_state` otherwise) and
saves the present content first.

These methods are on the client and need no sandbox. The `Volume*` methods of a
`Sandbox` stay as they were. Each one also returns an `error`.

| Method | Returns |
|---|---|
| `VolumeCreate(spec)` | the volume |
| `VolumeList()` | all volumes of the host |
| `VolumeGet(volume)` | the volume |
| `VolumeRemove(volume)` | only the error |
| `VolumeCheckpoint(volume)` | the saved version (`id`, `created_at_ms`, `reason`, ...) |
| `VolumeCheckpoints(volume)` | the saved versions, newest first |
| `VolumeRestore(volume, checkpoint)` | the volume |
| `VolumeCopy(volume, newName)` | the new volume |

## Managing a real sandbox (`ManagedRuntime`)

`StartRuntime` locates and starts the real `nanosb-runtime` helper so you can
boot and manage microVMs without launching it yourself:

```go
rt, err := nanosandbox.StartRuntime(15 * time.Second)
if err != nil {
    log.Fatal(err)
}
defer rt.Close()

client, err := nanosandbox.Connect(rt.Socket)
box, err := client.CreateWith(nanosandbox.NewSandboxBuilder("library/alpine:latest").WithName("demo"))
out, _ := box.Exec("echo", []string{"hello from a microVM"})
```

The helper is found via `NANOSB_RUNTIME_BIN` → `$NANOSB_HOME/bin/nanosb-runtime`
→ `PATH` → the repo `target/debug/nanosb-runtime`.

If the helper is **not** found, `StartRuntime` auto-provisions it: it runs the
shared `ensure-runtime.sh` provisioner (located via `NANOSB_PROVISIONER` → the
repo `scripts/sdk/ensure-runtime.sh`, or an embedded copy shipped with the SDK),
which downloads, verifies, and installs the per-platform runtime bundle under
`$NANOSB_HOME`, pinned to the SDK's release version. Config comes from the
environment: `NANOSB_HOME`, `NANOSB_VERSION` (required to download),
`NANOSB_RUNTIME_URL`, `NANOSB_RUNTIME_SHA256`, `NANOSB_OFFLINE=1` to never
download, and `NANOSB_PROVISIONER`.

The bundle is checked against the sha256 published beside it
(`<bundle>.sha256`), or against `NANOSB_RUNTIME_SHA256` when that is set.
A mismatch installs nothing, and neither does a mirror (`NANOSB_RUNTIME_URL`)
without that file: set `NANOSB_RUNTIME_SHA256` for it.

## Windows

On Windows the SDK API is unchanged: an endpoint is still a filesystem path
(`rt.Socket`, `%USERPROFILE%\.nanosandbox\helper.sock`, the path printed by
`nanosb-conformance`), but it names a **named pipe**
(docs/protocol/protocol.md §2.1):

- `nanosandbox.WindowsPipeName(path)` maps the path to
  `\\.\pipe\nanosb-<16 hex>` (SHA-256 of the normalised, full-Unicode
  lowercased path). It is pure Go and works on every OS.
- `nanosandbox.Dial` (used by every connection) fails with an error satisfying
  `errors.Is(err, fs.ErrNotExist)` when no endpoint file exists, opens the pipe
  with overlapped I/O and identification-level impersonation, waits up to 5 s
  while all instances are busy, and before sending a byte checks that the
  server runs as the **same Windows user** (server process token, or the pipe
  owner when the server runs elevated); otherwise it fails with an error
  satisfying `errors.Is(err, fs.ErrPermission)` that names the pipe.
- The connection is a `net.Conn`: reads and writes from different goroutines
  run concurrently (attach sessions, streaming stdin) and deadlines work.

`StartRuntime` on Windows looks for `nanosb-runtime.exe` via
`NANOSB_RUNTIME_BIN` → `%NANOSB_HOME%\bin` (default
`%USERPROFILE%\.nanosandbox`) → `PATH` → the repo `target\debug`. When it is
missing it runs `ensure-runtime.ps1` (`NANOSB_PROVISIONER` → the repo
`scripts\sdk\ensure-runtime.ps1` → a copy embedded in the SDK) with
`%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe -NoProfile
-NonInteractive -ExecutionPolicy Bypass -File`, with the same `NANOSB_*`
configuration and version pinning, then starts `nanosb-runtime.exe serve
--socket <temp dir>\helper.sock`, waits for the endpoint file and kills the
helper on `Close`. No administrator rights are needed.

## Examples

Two runnable `main` packages live in [`examples/`](examples/). They import the
SDK through this module (`github.com/nanosandboxai/nanosandbox/sdk/go/nanosandbox`),
so they run from a checkout with no extra setup. Run them from the repository
root (the root `go.work` resolves the module), or from `sdk/go` as
`go run ./examples/quickstart`.

| Example | What it does |
| --- | --- |
| `quickstart` | creates an Alpine microVM, runs `sh -c`, writes and reads back `/tmp/example.txt`, fetches the last 5 log lines, stops and removes it |
| `docker` | creates a microVM with Docker enabled, waits up to 180 s for `dockerd` (`docker info` every 3 s), runs `docker run --rm --network host hello-world` |

macOS / Linux:

```bash
go run ./sdk/go/examples/quickstart                            # start a helper with StartRuntime
go run ./sdk/go/examples/quickstart ~/.nanosandbox/helper.sock  # or use a running helper
go run ./sdk/go/examples/docker
```

Windows (PowerShell):

```powershell
go run .\sdk\go\examples\quickstart
go run .\sdk\go\examples\quickstart C:\Temp\nb\helper.sock
go run .\sdk\go\examples\docker
```

Environment:

- `NANOSB_SOCKET` — helper endpoint when no argument is given. With neither,
  the example starts its own helper with `StartRuntime` (so the
  `NANOSB_RUNTIME_BIN`, `NANOSB_HOME`, `NANOSB_VERSION`, `NANOSB_OFFLINE`, …
  settings above apply) and stops it at the end.
- `NANOSB_EXAMPLE_IMAGE` — quickstart image (default
  `docker.io/library/alpine:latest`).
- `NANOSB_DOCKER_IMAGE` — docker example image (default
  `ghcr.io/nanosandboxai/nanosandbox/claude-docker:5f7d67a`).

Expected output of `quickstart` (the pid, capabilities, `uname` and log
lines vary):

```text
mode: managed /tmp/nanosb-e2e-XXXXXX/helper.sock
protocol: 1.1.0
capabilities: lifecycle,exec,fs,logs,...
created example-go-12345 (running)
exec exit=0
  | hello from go SDK
  | Linux aarch64
fs read: written by the go SDK
logs: 0 lines
stopped
removed
OK
```

Expected output of `docker`:

```text
mode: managed /tmp/nanosb-e2e-XXXXXX/helper.sock
protocol: 1.1.0
capabilities: lifecycle,exec,...,docker,docker_bridge
created example-docker-go-12345 (running)
dockerd ready after 12 s
docker run exit=0
  | Hello from Docker!
  | This message shows that your installation appears to be working correctly.
  | ...
stopped
removed
OK
```

Both exit 0 on success and print `error: <message>` with exit code 1 on any
failure; the sandbox is force-removed and a managed helper stopped either way.
`docker` prints `docker capability not advertised by this helper` and exits
2 when the helper does not offer Docker. `go run` reports a non-zero exit of
the program as `exit status N` and itself exits 1; build the example
(`go build -o docker ./sdk/go/examples/docker`) to see the exact exit code.

## Headless code agents

Run Claude, Codex, or another coding agent in the sandbox instead of Alpine:
see [Headless Code Agents](https://nanosandbox.ai/docs/sdk/agents) and the
shared example in [`../README.md`](../README.md).

## Testing

Unit tests exercise the client against an in-process fake NDJSON helper on a
temp Unix socket (on Windows: a named pipe plus its endpoint file). The pipe
name vectors (`sdk/conformance/windows-endpoint-vectors.json`) and the
identity-check decision are tested on every OS:

```bash
go test ./sdk/go/...
```

Conformance driver — runs all 41 scenarios in `sdk/conformance/scenarios/`
against the `nanosb-conformance` harness:

```bash
go run ./sdk/go/conformance/run.go
# NANOSB_CONFORMANCE_BIN=/path/to/nanosb-conformance go run ./sdk/go/conformance/run.go
```

Expected output: `43 passed, 0 failed` (the 41 scenarios,
`builders.json` and `late_error.json`), exit code 0. On Windows the harness
default is `target\debug\nanosb-conformance.exe`.

Live helper check (skipped unless `NANOSB_HELPER_SOCKET` is set): connects,
expects `hello_ok` with `NANOSB_HELPER_PROTOCOL` (default `1.1.0`; the
conformance harness answers `1.0.0`), the `lifecycle` capability, and a working
`list`:

```bash
NANOSB_HELPER_SOCKET=$HOME/.nanosandbox/helper.sock go test ./sdk/go/tests -run TestLiveHelper -v
```

Live tests (opt-in: `NANOSB_E2E=1`; without it they are skipped, with it a
missing helper or image is a failure): a smoke test through `StartRuntime`,
the [live corpus](../conformance/README.md#the-live-corpus) and the first use
from an empty `NANOSB_HOME`. All of them, with the runtime in `NANOSB_HOME`:

```bash
python3 scripts/sdk/live.py go   # needs NANOSB_RUNTIME_BIN and NANOSB_HOME (docs/ci.md)
NANOSB_E2E=1 go test ./sdk/go/e2e -count=1 -run TestLiveCorpus/attach -v   # one case
```