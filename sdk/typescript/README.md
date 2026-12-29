# nanosandbox — TypeScript/Node SDK

A **stdlib-only** Node protocol client for the nanosandbox helper
(`nanosb-protocol` 1.0.0 / 1.1.0). It speaks NDJSON over a Unix stream socket
(a named pipe on Windows) using
only built-in modules (`node:net`, `node:test`, `node:fs`,
`node:child_process`) — no npm dependencies.

The client surface mirrors the Python SDK (`sdk/python/nanosandbox/client.py`)
and the driver contract in `sdk/conformance/SPEC.md`.

## Requirements

- Node.js ≥ 24 (uses `node:net` Unix sockets / named pipes and the `node:test`
  runner).
- macOS, Linux, or Windows 11 x64 (see [Windows](#windows)).
- ESM (`"type": "module"` in `package.json`; sources are `.mjs`).

## Install

```bash
npm install nanosandbox-sdk
```

or vendor the sources directly:

```bash
cp -r sdk/typescript/nanosandbox ./vendor/nanosandbox
```

## Quickstart (complete program)

Requires Node.js 24+ and an ESM package; the first run downloads the runtime
bundle. Save as `demo.mjs` and run `node demo.mjs`:

```javascript
import { ManagedRuntime, SandboxBuilder, SandboxClient } from "nanosandbox-sdk";

const rt = await ManagedRuntime.start();
try {
  const client = await SandboxClient.connect(rt.socket);
  const box = await client.create(
    new SandboxBuilder("library/alpine:latest").withName("demo").withResources(1, 512).build(),
  );
  await box.start();

  const out = await box.exec("echo", ["hello from a microVM"]);
  process.stdout.write(out.stdout);

  await box.remove(true);
} finally {
  await rt.close();
}
```

`remove(true)` stops the sandbox first. `remove(false)` of a sandbox that runs is refused
(`invalid_state`): wait until it has stopped, or try again.

Expected output:

```text
hello from a microVM
```

## Usage

```js
import { SandboxClient, SandboxBuilder } from "nanosandbox-sdk";

// Connect to the helper socket (performs the hello handshake).
const client = await SandboxClient.connect("/path/to/helper.sock");

// Capabilities advertised by the helper.
client.supports("exec"); // true | false

// Create a sandbox with the fluent builder.
const spec = new SandboxBuilder("alpine:latest")
  .withName("demo")
  .withResources(2, 512)
  .publishTcp(8080, 80)
  .withLabel("team", "sdk")
  .build();
const box = await client.create(spec);

// Lifecycle.
await box.start();
const state = await box.state(); // "running"

// Buffered exec.
const result = await box.exec("echo", ["hi"]);
// { exit_code: 0, stdout: "hi\n", stderr: "", duration_ms: 1 }

// Streamed exec: opening `ok`, then guest frames until `exit`/`error`.
const code = await box.execStream({ command: "echo", args: ["hi"] }, (ev) => {
  if (ev.event === "stdout") process.stdout.write(ev.data);
});
// code === 0

// Filesystem.
await box.fsWrite("/tmp/x", Buffer.from("hello"));
const bytes = await box.fsRead("/tmp/x"); // Buffer
const text = await box.fsReadToString("/etc/hostname");

// Logs (buffered and follow).
const lines = await box.logsWith(10, 0, "stdout");
await box.logsFollowWith((line) => console.log(line.data), 10, 0, "stdout");

// Metrics.
const m = await box.metrics();
await box.metricsStream(100, (sample) => console.log(sample.cpu_percent));

// Volumes, secrets, snapshots.
await box.volumeCreate("data", "/host/volumes/data");
await box.secretSet("API_KEY", "s3cr3t");
const snap = await box.snapshotCreate();

// Attach: drive console input/resize and read guest events.
const session = await box.attachSession();
await session.sendInput(Buffer.from("ls\n"));
await session.resize(120, 40);
let ev;
while ((ev = await session.readEvents()) !== null) {
  if (ev.event === "stdout") process.stdout.write(ev.data);
}
session.close();

// Typed errors.
try {
  await client.get("missing");
} catch (e) {
  e.code; // "not_found"
  e.isNotFound(); // true
}
```

Every call dials a fresh connection and re-negotiates the `hello` handshake
(stateless, mirroring the Python SDK). Streaming verbs (`exec_stream`,
`attach`, `logs` with `follow`, `metrics_stream`, `fs_write_stream`) hold one
connection for the duration of the stream: an opening `ok` ack, then frames
until the terminal frame (`guest exit/error` or `event done`).

**Attach sessions:** `sendInput` and `resize` wait for the helper's ack; console output that arrives before it is kept and given out by the next `readEvents`, in order. If the console ends while one of them waits, it fails with code `transport`, and `readEvents` still gives out the rest and then the end. They may overlap: a pending read and a send share the connection. The kept output has no limit, and an ack that never comes blocks the call: there are no timeouts yet.

**Output size:** `exec` buffers the command's output in the helper: at most 64 MB of stdout and stderr together, past which the call fails. `exec_stream` streams it and has no limit.

## Shared volumes

A shared volume is a disk of the host that outlives its sandboxes. The runtime
formats it, attaches it by name and keeps saved versions of it. The helper must
advertise `shared_volumes`.

```js
import { SandboxBuilder, SandboxClient, VolumeBuilder } from "nanosandbox-sdk";

const client = await SandboxClient.connect("/path/to/helper.sock");

// Create: name and size in bytes (whole MiB, at least 64).
await client.volumeCreate(VolumeBuilder.shared("home", 1024 ** 3).build());

// Attach by name; pass `true` as the third argument for read-only.
const box = await client.createWith(
  new SandboxBuilder("library/alpine:latest").withName("demo").mountVolume("home", "/data"),
);
await box.start();

// Save a version while the sandbox runs, and list the versions.
const saved = await client.volumeCheckpoint("home");
for (const v of await client.volumeCheckpoints("home")) console.log(v.id, v.reason);

// Go back: the volume must be free.
await box.stop();
await box.waitUntilStopped();
await client.volumeRestore("home", saved.id);
```

A volume has one writer at a time. A read-only sandbox gets a private copy when
it is created: of the newest version while another sandbox writes, else of the
present content. Each stop of a sandbox that writes saves a version too. Where
the host cannot clone files (ext4, NTFS), a volume can be saved and copied only
while no sandbox writes to it (`invalid_state` otherwise).
Restoring needs a volume that no sandbox uses (`invalid_state` otherwise) and
saves the present content first.

These methods are on the client and need no sandbox. The `volume*` methods of a
sandbox handle stay as they were.

| Method | Returns |
|---|---|
| `volumeCreate(spec)` | the volume |
| `volumeList()` | all volumes of the host |
| `volumeGet(volume)` | the volume |
| `volumeRemove(volume)` | nothing |
| `volumeCheckpoint(volume)` | the saved version (`id`, `created_at_ms`, `reason`, ...) |
| `volumeCheckpoints(volume)` | the saved versions, newest first |
| `volumeRestore(volume, checkpoint)` | the volume |
| `volumeCopy(volume, newName)` | the new volume |

## Managing a real sandbox (`ManagedRuntime`)

`ManagedRuntime.start()` locates and starts the real `nanosb-runtime` helper so
you can boot and manage microVMs without launching it yourself:

```js
import { ManagedRuntime, SandboxClient } from "nanosandbox-sdk";

const rt = await ManagedRuntime.start();
try {
  const client = await SandboxClient.connect(rt.socket);
  const box = await client.create({ image: "library/alpine:latest", name: "demo" });
  console.log((await box.exec("echo", ["hello from a microVM"])).stdout);
} finally {
  await rt.close();
}
```

The helper is found via `NANOSB_RUNTIME_BIN` → `$NANOSB_HOME/bin/nanosb-runtime`
→ `PATH` → the repo `target/debug/nanosb-runtime`.

If the helper is **not** installed, `ManagedRuntime.start()` auto-provisions it:
it runs the shared `ensure-runtime.sh` provisioner (found via `NANOSB_PROVISIONER`
→ `scripts/sdk/ensure-runtime.sh` → an embedded copy), which downloads and
verifies the per-platform runtime bundle into `$NANOSB_HOME`, pinned to the SDK's
release version. Config comes from the environment: `NANOSB_HOME`,
`NANOSB_VERSION` (required to download), `NANOSB_RUNTIME_URL`,
`NANOSB_RUNTIME_SHA256`, `NANOSB_OFFLINE=1` to never download, and
`NANOSB_PROVISIONER`. So `npm install nanosandbox-sdk` is the only setup step
needed.

The bundle is checked against the sha256 published beside it
(`<bundle>.sha256`), or against `NANOSB_RUNTIME_SHA256` when that is set.
A mismatch installs nothing, and neither does a mirror (`NANOSB_RUNTIME_URL`)
without that file: set `NANOSB_RUNTIME_SHA256` for it.

## Windows

On Windows every endpoint is still a **path** (`helper.sock`, `rt.socket`, the
path `nanosb-conformance` prints); the SDK maps it to a named pipe
`\\.\pipe\nanosb-<16 hex>` exactly as `docs/protocol/protocol.md` §2.1
specifies (`windowsPipeName(path)` is exported and pure, so it works on every
OS). Nothing changes in your code.

- **Endpoint file.** A dial fails with `ENOENT` when no file exists at the path,
  like a missing Unix socket, without opening the pipe.
- **Server identity check.** Before the first byte is written the SDK checks
  that the pipe's server runs as the same Windows user (a different user could
  otherwise squat the predictable pipe name and receive your requests). Node
  cannot run this check on its own handle, so the SDK starts the embedded
  `pipe-identity.ps1` checker once per process with
  `%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe -NoProfile
  -NonInteractive -ExecutionPolicy Bypass -File <temp copy>` and asks it once
  per endpoint. The answer is kept while a **pin** — an idle connection to the
  pipe that carries no data — stays open; when the helper exits the pin ends
  and the next dial checks again. The first dial to an endpoint therefore
  costs a few hundred milliseconds (PowerShell start-up); later dials do not.
  Neither the checker nor the pin keeps your process alive. A server owned by
  another user fails with `EACCES` naming the pipe; if PowerShell is missing or
  blocked (e.g. Constrained Language Mode forbids `Add-Type`) the check fails
  closed with `EACCES` and the cause.
- **Busy pipes.** A dial waits up to 5 s while every pipe instance is busy,
  then fails with `ETIMEDOUT`.
- **`ManagedRuntime`** looks for `nanosb-runtime.exe` (`NANOSB_RUNTIME_BIN` →
  `%NANOSB_HOME%\bin` → `PATH` → the repo `target\debug`), with `NANOSB_HOME`
  defaulting to `%USERPROFILE%\.nanosandbox`. When it is missing it runs
  `ensure-runtime.ps1` (`NANOSB_PROVISIONER` → the repo's
  `scripts\sdk\ensure-runtime.ps1` → an embedded copy) with Windows
  PowerShell, which downloads `nanosandbox-runtime-windows-amd64.zip` with the
  same `NANOSB_*` knobs (and the same `NANOSB_VERSION` pin) as on macOS/Linux.
  It then runs `nanosb-runtime.exe serve --socket <temp dir>\helper.sock`,
  waits for the endpoint file and terminates the helper on `close()`. No
  administrator rights are needed.

Tests and the conformance driver run unchanged on Windows; the in-process fake
helpers listen on the pipe name of their temp path and create its endpoint
file. Against a running helper:

```powershell
nanosb-runtime serve --socket C:\Temp\nb\helper.sock
$env:NANOSB_HELPER_SOCKET = "C:\Temp\nb\helper.sock"
node --test sdk/typescript/tests/windows-helper.test.mjs   # prints first vs. cached connect latency
```

## Examples

Two runnable programs live in [`examples/`](examples/). They import the SDK by
relative path (`../nanosandbox/index.mjs`), so they run from a checkout with no
install step; they are not part of the npm package. Run them from the
repository root.

| Example | What it does |
| --- | --- |
| `quickstart.mjs` | creates an Alpine microVM, runs `sh -c`, writes and reads back `/tmp/example.txt`, fetches the last 5 log lines, stops and removes it |
| `docker.mjs` | creates a microVM with Docker enabled, waits up to 180 s for `dockerd` (`docker info` every 3 s), runs `docker run --rm --network host hello-world` |

macOS / Linux:

```bash
node sdk/typescript/examples/quickstart.mjs                            # start a helper with ManagedRuntime
node sdk/typescript/examples/quickstart.mjs ~/.nanosandbox/helper.sock  # or use a running helper
node sdk/typescript/examples/docker.mjs
```

Windows (PowerShell):

```powershell
node sdk\typescript\examples\quickstart.mjs
node sdk\typescript\examples\quickstart.mjs C:\Temp\nb\helper.sock
node sdk\typescript\examples\docker.mjs
```

Environment:

- `NANOSB_SOCKET` — helper endpoint when no argument is given. With neither,
  the example starts its own helper with `ManagedRuntime` (so the
  `NANOSB_RUNTIME_BIN`, `NANOSB_HOME`, `NANOSB_VERSION`, `NANOSB_OFFLINE`, …
  settings above apply) and stops it at the end.
- `NANOSB_EXAMPLE_IMAGE` — quickstart image (default
  `docker.io/library/alpine:latest`).
- `NANOSB_DOCKER_IMAGE` — docker example image (default
  `ghcr.io/nanosandboxai/nanosandbox/claude-docker:5f7d67a`).

Expected output of `quickstart.mjs` (the pid, capabilities, `uname` and log
lines vary):

```text
mode: managed /tmp/nanosb-e2e-XXXXXX/helper.sock
protocol: 1.1.0
capabilities: lifecycle,exec,fs,logs,...
created example-ts-12345 (running)
exec exit=0
  | hello from ts SDK
  | Linux aarch64
fs read: written by the ts SDK
logs: 0 lines
stopped
removed
OK
```

Expected output of `docker.mjs`:

```text
mode: managed /tmp/nanosb-e2e-XXXXXX/helper.sock
protocol: 1.1.0
capabilities: lifecycle,exec,...,docker,docker_bridge
created example-docker-ts-12345 (running)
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
`docker.mjs` prints `docker capability not advertised by this helper` and exits
2 when the helper does not offer Docker.

## Headless code agents

Run Claude, Codex, or another coding agent in the sandbox instead of Alpine:
see [Headless Code Agents](https://nanosandbox.ai/docs/sdk/agents) and the
shared example in [`../README.md`](../README.md).

## Testing

Unit tests exercise the client against an in-process fake NDJSON helper on a
temp Unix socket (on Windows a named pipe), plus the Windows pipe-name
vectors, the identity-check pinning logic and `ManagedRuntime`'s Windows
decisions (all on every OS):

```bash
node --test "sdk/typescript/tests/*.test.mjs"
```

Conformance driver — runs all 41 scenarios in `sdk/conformance/scenarios/`
against the `nanosb-conformance` harness:

```bash
node sdk/typescript/conformance/run.mjs
# NANOSB_CONFORMANCE_BIN=/path/to/nanosb-conformance node sdk/typescript/conformance/run.mjs
# Windows: target\debug\nanosb-conformance.exe is the default
```

Expected output: `43 passed, 0 failed` (the 41 scenarios,
`builders.json` and `late_error.json`), exit code 0.

Live tests (opt-in: `NANOSB_E2E=1`; without it they are skipped, with it a
missing helper or image is a failure): a smoke test through `ManagedRuntime`,
the [live corpus](../conformance/README.md#the-live-corpus) and the first use
from an empty `NANOSB_HOME`. All of them, with the runtime in `NANOSB_HOME`:

```bash
python3 scripts/sdk/live.py typescript   # needs NANOSB_RUNTIME_BIN and NANOSB_HOME (docs/ci.md)
NANOSB_E2E=1 node --test --test-name-pattern=attach sdk/typescript/tests/live.test.mjs   # one case
```

## Layout

```
sdk/typescript/
├── package.json            # ESM, no dependencies
├── README.md
├── nanosandbox/
│   ├── index.mjs           # public entry point
│   ├── client.mjs          # SandboxClient (stateless, dial-per-call)
│   ├── conn.mjs            # NanosbError, Conn, dial, NDJSON line framing
│   ├── winpipe.mjs         # Windows: pipe name, identity check (pinned), dial
│   ├── pipe-identity.mjs   # embedded scripts/sdk/pipe-identity.ps1
│   ├── runtime.mjs         # ManagedRuntime, findRuntimeBin, provisioning
│   ├── ensure-runtime-ps1.mjs # embedded scripts/sdk/ensure-runtime.ps1
│   ├── version.mjs         # SDK version from package.json
│   ├── builders.mjs        # SandboxBuilder, VolumeBuilder
│   ├── sandbox.mjs         # Sandbox (lifecycle/exec/observability) + AttachSession
│   └── sandbox-fs.mjs      # Sandbox fs/storage/secrets/snapshots verbs
├── tests/
│   ├── client.test.mjs     # unit tests + fake NDJSON helper
│   ├── winpipe.test.mjs    # pipe-name vectors, checker, pins, Windows dial
│   ├── runtime.test.mjs    # ManagedRuntime OS decisions, embedded-script sync
│   ├── windows-helper.test.mjs # opt-in: real helper (NANOSB_HELPER_SOCKET)
│   ├── e2e.test.mjs        # opt-in: live smoke test (NANOSB_E2E=1)
│   ├── live.test.mjs       # opt-in: the live corpus, one test per case
│   ├── first-use.test.mjs  # opt-in: download, install, start from an empty home
│   ├── live.mjs            # support of the live tests + the steps of the live corpus
│   ├── live-support.test.mjs # unit tests of live.mjs
│   ├── endpoint.mjs        # test support: serve an endpoint on every OS
│   └── fake-checker.mjs    # test stand-in for pipe-identity.ps1
├── examples/
│   ├── quickstart.mjs      # runnable: create, exec, fs, logs, stop, remove
│   └── docker.mjs          # runnable: Docker-in-VM hello-world
└── conformance/
    └── run.mjs             # conformance driver
```