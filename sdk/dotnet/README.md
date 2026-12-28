# nanosandbox — C#/.NET SDK

A **BCL-only** .NET 8 protocol client for the nanosandbox helper
(`nanosb-protocol` v1.0.0–v1.1.0). It speaks NDJSON over a Unix stream socket
(on Windows: a named pipe, see [Windows](#windows)) using only
the .NET base class library (`System.Net.Sockets` + `System.Text.Json` framing,
with a small `JsonValue` model) — no third-party runtime packages. MSTest is used
for tests only.

The client surface mirrors the other SDKs and the driver contract in
[`sdk/conformance/SPEC.md`](../conformance/SPEC.md). It passes the shared
conformance suite (41/41).

## Requirements

- .NET SDK 8.0+ (targets `net8.0`).

## Install

```bash
dotnet add package Nanosandbox.Sdk
```

## Layout

```
sdk/dotnet/
├── dotnet.csproj                    # net8.0 test project (MSTest) — compiles the SDK + tests
├── README.md
├── nanosandbox/
│   ├── Json.cs                      # JsonValue: minimal JSON value type + parser/serializer
│   ├── Base64.cs                    # Base64 codec
│   ├── Conn.cs                      # NanosbError, Conn (Unix socket / named pipe + NDJSON + hello handshake)
│   ├── WindowsPipe.cs               # Windows endpoint: pipe name, dial, server identity check
│   ├── Client.cs                    # SandboxClient (stateless, dial-per-call)
│   ├── Builders.cs                  # SandboxBuilder, VolumeBuilder
│   ├── Sandbox.cs                   # Sandbox (lifecycle/exec/fs/obs/volumes/secrets/snapshots) + AttachSession
│   └── ManagedRuntime.cs            # locate + spawn nanosb-runtime serve
├── tests/
│   ├── JsonTest.cs                  # unit tests (JSON round-trip)
│   ├── SharedVolumesTest.cs         # host-level and shared volume requests
│   ├── E2ETest.cs                   # opt-in: live smoke test (NANOSB_E2E=1)
│   ├── LiveCorpusTest.cs            # opt-in: the live corpus, one test per case
│   ├── FirstUseTest.cs              # opt-in: download, install, start from an empty home
│   ├── Live.cs                      # support of the live tests + the steps of the live corpus
│   └── LiveSupportTest.cs           # unit tests of Live.cs
├── conformance/
│   ├── conformance.csproj           # exe
│   ├── Run.cs                       # conformance driver
│   └── Driver.cs                    # step dispatch + assert evaluation
└── examples/
    ├── Quickstart/                  # runnable example (Quickstart.csproj + Program.cs)
    └── Docker/                      # runnable Docker example (Docker.csproj + Program.cs)
```

## Quickstart (complete program)

Requires .NET SDK 8.0+; the first run downloads the runtime bundle. In a console
project with the package installed:

```csharp
using System;
using System.Collections.Generic;

using var rt = ManagedRuntime.start();
var client = SandboxClient.connect(rt.Socket);
var box = client.createWith(new SandboxBuilder("library/alpine:latest").withName("demo"));

box.start();
Console.Write(box.exec("echo", new List<string> { "hello from a microVM" }).str("stdout"));
box.remove(true);
```

`remove(true)` stops the sandbox first. `remove(false)` of a sandbox that runs is refused
(`invalid_state`): wait until it has stopped, or try again.

Expected output:

```text
hello from a microVM
```

## Usage

```csharp
using System;
using System.Collections.Generic;

// Connect to the helper socket (performs the hello handshake).
var client = SandboxClient.connect("/path/to/helper.sock");
client.supports("exec"); // true | false

// Create a sandbox with the fluent builder.
var box = client.createWith(new SandboxBuilder("library/alpine:latest")
    .withName("demo").withResources(2, 512).publishTcp(8080, 80).withLabel("team", "sdk"));

// Lifecycle.
box.start();
var state = box.state().str("state"); // "running"

// Buffered exec.
var outv = box.exec("echo", new List<String> { "hi" });
outv.intVal("exit_code"); // 0
outv.str("stdout");       // "hi\n"

// Streamed exec: opening `ok`, then guest frames until `exit`/`error`.
var code = box.execStream(JsonValue.makeObject(), ev => {
    if (ev.str("event") == "stdout") Console.Write(ev.str("data"));
});
// code == 0

// Filesystem.
box.fsWrite("/tmp/x", System.Text.Encoding.UTF8.GetBytes("hello"), false);
var text = box.fsReadToString("/etc/hostname");
var data = box.fsRead("/tmp/x");
box.fsExists("/tmp/x");
box.fsMkdir("/tmp/dir", true);
var stat = box.fsStat("/tmp/dir");
var inner = stat.has("stat") ? stat.get("stat") : stat; // is_dir at inner.boolVal("is_dir")

// Logs (buffered + follow) and metrics (+ stream).
var lines = box.logsWith(10, -1, null).arr("lines");
box.metrics().intVal("disk_used_bytes");
box.metricsStream(100, sample => Console.WriteLine(sample.num("cpu_percent")));

// Volumes, secrets, snapshots.
box.volumeCreate("data", "/host/volumes/data");
box.secretSet("API_KEY", "s3cr3t");
var snap = box.snapshotCreate(null); // dest is optional (null omits it)

// Typed errors.
try {
    client.get("missing");
} catch (NanosbError e) {
    e.errorCode;     // "not_found"
    e.isNotFound();  // true
}
```

Every call dials a fresh connection and re-negotiates the `hello` handshake
(stateless). Streaming verbs (`exec_stream`, `attach`, `logs` with `follow`,
`metrics_stream`, `fs_write_stream`) hold one connection for the stream: an
opening `ok` ack, then frames until the terminal frame (`guest exit/error` or
`event done`).

**Attach sessions:** `sendInput` and `resize` wait for the helper's ack; console output that arrives before it is kept and given out by the next `readEvents`, in order. If the console ends while one of them waits, it fails with code `transport`, and `readEvents` still gives out the rest and then the end. One thread can read while another writes. The kept output has no limit, and an ack that never comes blocks the call: there are no timeouts yet.

**Output size:** `exec` buffers the command's output in the helper: at most 64 MB of stdout and stderr together, past which the call fails. `exec_stream` streams it and has no limit.

## Shared volumes

A shared volume is a disk that the runtime makes and keeps after the sandbox is
gone. Sandboxes attach it by name: one at a time can write to it, and a
read-only one sees the content as of its creation. The helper must advertise
the `shared_volumes` capability.

```csharp
// A 10 GiB volume (whole MiB, from 64 MiB to 1 TiB).
client.volumeCreate(VolumeBuilder.shared("home", 10L << 30).build());

var box = client.createWith(new SandboxBuilder("library/alpine:latest").withName("demo")
    .withVolume("home", "/home/developer")); // read-only: withVolume("home", "/home/developer", true)
box.start();

var saved = client.volumeCheckpoint("home");       // save a version; the sandbox goes on
var versions = client.volumeCheckpoints("home");   // newest first

box.stop(false);                                   // a restore needs a free volume
box.waitUntilStopped(TimeSpan.FromSeconds(30));
client.volumeRestore("home", saved.str("id"));
```

Volume methods of the client; they work on the volumes of the host, without a
sandbox. They return the same `JsonValue` values as the
methods of the sandbox handle.

| Method | Result |
|---|---|
| `volumeCreate(spec)` | makes a volume from a `VolumeBuilder` spec |
| `volumeList()` | every volume of the host |
| `volumeGet(volume)` | one volume |
| `volumeRemove(volume)` | removes a volume that no sandbox uses |
| `volumeCheckpoint(volume)` | saves the present content as a version |
| `volumeCheckpoints(volume)` | the saved versions, newest first |
| `volumeRestore(volume, checkpoint)` | goes back to a version; the present content is saved first |
| `volumeCopy(volume, newName)` | a new shared volume with the present content |

A volume that is in use where it must be free gives `invalid_state`. The volume
methods of the sandbox handle (`volumeCreate`, `volumeList`, `volumeGet`,
`volumeRemove`) are unchanged.

## Examples

Two runnable console projects in `examples/` that reference
`nanosandbox/Nanosandbox.csproj` (they are excluded from `dotnet.csproj` and
are not packed):

- `examples/Quickstart` — create an Alpine sandbox, exec, write/read a file,
  read the last 5 log lines, stop, remove.
- `examples/Docker` — create a sandbox with `docker: {enabled: true}`, wait for
  `dockerd` (`docker info`, every 3 s, up to 180 s), run
  `docker run --rm --network host hello-world`, stop, remove.

macOS / Linux:

```sh
dotnet run --project sdk/dotnet/examples/Quickstart                  # managed helper
dotnet run --project sdk/dotnet/examples/Quickstart -- /path/to/helper.sock
NANOSB_SOCKET=/path/to/helper.sock dotnet run --project sdk/dotnet/examples/Docker
```

Windows (PowerShell):

```powershell
dotnet run --project sdk\dotnet\examples\Quickstart
dotnet run --project sdk\dotnet\examples\Quickstart -- C:\path\to\helper.sock
$env:NANOSB_SOCKET = "C:\path\to\helper.sock"; dotnet run --project sdk\dotnet\examples\Docker
```

Environment:

| Variable | Meaning |
|---|---|
| `NANOSB_SOCKET` | helper endpoint to connect to when no argument is given |
| `NANOSB_EXAMPLE_IMAGE` | quickstart image (default `docker.io/library/alpine:latest`) |
| `NANOSB_DOCKER_IMAGE` | docker image (default `ghcr.io/nanosandboxai/nanosandbox/claude-docker:5f7d67a`) |
| `NANOSB_RUNTIME_BIN`, `NANOSB_HOME`, `NANOSB_VERSION`, `NANOSB_OFFLINE` | `ManagedRuntime` lookup/provisioning (see below) |

With an endpoint (argument or `NANOSB_SOCKET`) the example connects to that
helper (`mode: connect <path>`); otherwise it starts its own helper with
`ManagedRuntime` (`mode: managed <path>`) and stops it at the end. On Windows
the endpoint is the helper's endpoint *path* (for example
`C:\Users\me\AppData\Local\Temp\nanosb-...\helper.sock`), which names its
named pipe. Exit code: `0` on success (last line `OK`), `1` on any failure
(the error is printed to stderr; the sandbox is removed and a managed helper
stopped in every case), `2` when `docker` finds no `docker` capability.

Expected quickstart output (managed mode; capabilities shortened):

```
mode: managed /tmp/nanosb-e2e-123/helper.sock
protocol: 1.1.0
capabilities: lifecycle,exec,fs,logs,...
created example-dotnet-4242 (running)
exec exit=0
  | hello from dotnet SDK
  | Linux x86_64
fs read: written by the dotnet SDK
logs: 0 lines
stopped
removed
OK
```

Expected docker output:

```
mode: managed /tmp/nanosb-e2e-123/helper.sock
protocol: 1.1.0
capabilities: lifecycle,exec,...,docker
created example-docker-dotnet-4242 (running)
dockerd ready after 12 s
docker run exit=0
  |
  | Hello from Docker!
  | This message shows that your installation appears to be working correctly.
  ...
stopped
removed
OK
```

## Managing a real sandbox (`ManagedRuntime`)

`ManagedRuntime.start()` locates and starts the real `nanosb-runtime` helper so
you can boot and manage microVMs without launching it yourself. If the helper is
not installed, `start()` **auto-provisions** it: it runs the shared
`ensure-runtime.sh` provisioner, which downloads the per-platform runtime bundle
(nanosb-runtime + libkrunfw + gvproxy + exec-agent) from the release, verifies
it, and installs it under `$NANOSB_HOME`, pinned to the SDK's release version.
This makes `dotnet add package Nanosandbox.Sdk` the only step needed.

```csharp
using (var rt = ManagedRuntime.start()) {
    var client = SandboxClient.connect(rt.Socket);
var box = client.createWith(new SandboxBuilder("library/alpine:latest").withName("demo").withResources(1, 512));
    Console.WriteLine(box.exec("echo", new List<String> { "hello from a microVM" }).str("stdout"));
}
```

(On Windows: `nanosb-runtime.exe` and `ensure-runtime.ps1`; see [Windows](#windows).)
The helper is found via `NANOSB_RUNTIME_BIN` → `$NANOSB_HOME/bin/nanosb-runtime`
→ `PATH` → the repo `target/debug/nanosb-runtime`. When none exists, the
provisioner is resolved from `NANOSB_PROVISIONER`, then
`scripts/sdk/ensure-runtime.sh` relative to the package/repo, then an embedded
copy shipped with the SDK. Provisioning config is read from the environment:
`NANOSB_HOME` (install root), `NANOSB_VERSION` (version to download; defaults to
the SDK's own version, e.g. `0.4.0`), `NANOSB_RUNTIME_URL` (release base URL),
`NANOSB_RUNTIME_SHA256` (optional bundle checksum), and `NANOSB_OFFLINE=1`
(never download).

The bundle is checked against the sha256 published beside it
(`<bundle>.sha256`), or against `NANOSB_RUNTIME_SHA256` when that is set.
A mismatch installs nothing, and neither does a mirror (`NANOSB_RUNTIME_URL`)
without that file: set `NANOSB_RUNTIME_SHA256` for it.

## Windows

On Windows 11 x64 the SDK works unchanged: an endpoint is still a **path**
(`rt.Socket`, `helper.sock`, the path `nanosb-conformance` prints), and `Conn`
dials the **named pipe** that path maps to
([protocol §2.1](../../docs/protocol/protocol.md#21-windows-endpoint-named-pipe)):

- **Pipe name.** `\\.\pipe\nanosb-<h>`, where `<h>` is the first 16 hex
  characters of the SHA-256 of the normalised path (absolute paths verbatim,
  `/` → `\`, `\\?\` prefix stripped, Unicode full lowercase).
  `WindowsPipe.pipeName(path)` computes it on any OS; the unit tests check every
  vector in `sdk/conformance/windows-endpoint-vectors.json`.
- **Endpoint file.** No file at the path → `SocketException`
  (`AddressNotAvailable`), the same error as a missing Unix socket; the pipe is
  not opened.
- **Dial.** `NamedPipeClientStream` with identification-level impersonation and
  asynchronous I/O (streaming stdin and attach read and write concurrently);
  waits up to 5 s while every pipe instance is busy (`TimeoutException`).
- **Server identity check.** Before the `hello` is written, the client checks
  that the pipe's server runs as the current Windows user (server process
  token user, or — when that is access-denied, e.g. an elevated helper — the
  pipe's owner SID). Otherwise it closes the pipe and throws
  `UnauthorizedAccessException` naming the pipe.
- **`ManagedRuntime`.** Looks for `nanosb-runtime.exe` via
  `NANOSB_RUNTIME_BIN` → `%NANOSB_HOME%\bin` (default
  `%USERPROFILE%\.nanosandbox`) → `PATH` → the repo `target\debug`. When it
  is missing, it runs `ensure-runtime.ps1` (`NANOSB_PROVISIONER`, the repo's
  `scripts\sdk\ensure-runtime.ps1`, or the copy embedded in the SDK) with
  `%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe -NoProfile
  -NonInteractive -ExecutionPolicy Bypass -File`, which downloads and verifies
  `nanosandbox-runtime-windows-amd64.zip` (same `NANOSB_VERSION` pinning and
  knobs as on macOS/Linux). The helper serves on
  `%TEMP%\nanosb-e2e-<id>\helper.sock`; `Dispose()` terminates it and removes
  the directory. No administrator rights are needed.

Tests on Windows (the in-process fake helpers serve a named pipe plus the
endpoint file, so every test runs there too):

```powershell
dotnet test sdk/dotnet
$env:NANOSB_CONFORMANCE_BIN = "target\debug\nanosb-conformance.exe"
dotnet run --project sdk/dotnet/conformance
# Against a running helper (hello, capability "lifecycle", list):
$env:NANOSB_HELPER_SOCKET = "C:\path\to\helper.sock"   # NANOSB_HELPER_PROTOCOL defaults to 1.1.0
dotnet test sdk/dotnet --filter LiveHelperTest
```

## Headless code agents

Run Claude, Codex, or another coding agent in the sandbox instead of Alpine:
see [Headless Code Agents](https://nanosandbox.ai/docs/sdk/agents) and the
shared example in [`../README.md`](../README.md).

## Testing

Unit tests (no VM required):

```bash
dotnet test sdk/dotnet
```

Conformance driver — all 41 scenarios in `sdk/conformance/scenarios/`:

```bash
dotnet run --project sdk/dotnet/conformance
# NANOSB_CONFORMANCE_BIN=/path/to/nanosb-conformance dotnet run --project sdk/dotnet/conformance
```

Live tests (opt-in: `NANOSB_E2E=1`; without it they are skipped, with it a
missing helper or image is a failure): a smoke test through `ManagedRuntime`,
the [live corpus](../conformance/README.md#the-live-corpus) and the first use
from an empty `NANOSB_HOME`. All of them, with the runtime in `NANOSB_HOME`:

```bash
python3 scripts/sdk/live.py dotnet   # needs NANOSB_RUNTIME_BIN and NANOSB_HOME (docs/ci.md)
NANOSB_E2E=1 dotnet test sdk/dotnet --filter LiveCorpusTest   # the corpus only
```

Expected conformance output: `43 passed, 0 failed` (the 41 scenarios,
`builders.json` and `late_error.json`), exit code 0.
