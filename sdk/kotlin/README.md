# nanosandbox — Kotlin SDK

A **Kotlin** protocol client for the nanosandbox helper (`nanosb-protocol`
1.0.0 / 1.1.0). It is a Kotlin facade over the Java SDK (`sdk/java`): the Java
SDK speaks NDJSON over a Unix stream socket (a named pipe on Windows) using
only the JDK, and the Kotlin
facade (`nanosandbox.kt`) re-exposes its surface with Kotlin-idiomatic naming
and nullable parameters. The conformance driver mirrors
`sdk/java/conformance/Run.java` and the driver contract in
`sdk/conformance/SPEC.md`.

## Requirements

- JDK 21+ (for the runtime).
- Gradle — the committed `./gradlew` wrapper (Gradle 9.8.2) downloads it.
- Kotlin compiler 2.x (`kotlinc`) is only needed for the `build.sh` fallback.

## Install

`ai.nanosandbox:nanosandbox-sdk-kotlin` from Maven Central:

```kotlin
implementation("ai.nanosandbox:nanosandbox-sdk-kotlin:0.4.0")
```

## Layout

```
sdk/kotlin/
├── build.gradle.kts                  # Gradle build + maven-publish (canonical)
├── settings.gradle.kts
├── gradlew, gradle/wrapper/          # Gradle wrapper
├── build.sh                          # no-Gradle fallback: javac + kotlinc -> one jar
├── README.md
├── src/nanosandbox/
│   ├── KtJson.java                   # Java shim: Json factories under Kotlin-resolvable names
│   ├── KotlinClient.kt               # Kotlin facade: stateless client (dial-per-call)
│   └── KotlinSandbox.kt              # Kotlin facade: sandbox handle (lifecycle/exec/fs/obs)
├── src/test/nanosandbox/
│   └── SmokeTest.kt                  # smoke test: KtJson round-trip + facade vs a fake NDJSON helper
├── conformance/
│   └── Run.kt                        # conformance driver (runs all 41 scenarios)
├── e2e/                              # opt-in (NANOSB_E2E=1), real microVMs
│   ├── E2E.kt                        # starts them; the smoke test
│   ├── Live.kt                       # the steps of the live corpus
│   └── FirstUse.kt                   # download, install, start from an empty home
└── examples/
    ├── Quickstart.kt                 # runnable example (gradlew exampleQuickstart)
    └── Docker.kt                     # runnable Docker example (gradlew exampleDocker)
```

### Why `KtJson.java`?

Kotlin cannot call `Json.object()` directly: a Java static method named
`object` breaks the Kotlin compiler's companion-object synthesis for the whole
class, so every static factory on `Json` becomes unresolvable
from Kotlin. `KtJson` re-exposes the factories (`obj`, `arr`, `str`, `bool`,
`num`, `nul`, `parse`) under names Kotlin can resolve; the facade and driver
use those. `Json` is still used as a type throughout.

## Quickstart (complete program)

Requires JDK 21+; the first run downloads the runtime bundle. In your Kotlin/JVM
app with the SDK on the classpath:

```kotlin
import nanosandbox.ManagedRuntime
import nanosandbox.kt.KotlinClient
import nanosandbox.kt.KtJson

fun main() {
    val rt = ManagedRuntime.start()
    try {
        val client = KotlinClient.connect(rt.socket.toString())
        val spec = KtJson.obj()
        spec.set("image", KtJson.str("library/alpine:latest"))
        spec.set("name", KtJson.str("demo"))
        spec.set("cpus", KtJson.num(1))
        spec.set("memory_mb", KtJson.num(512))

        val box = client.create(spec)
        box.start()

        print(box.exec("echo", arrayOf("hello from a microVM")).getStr("stdout"))

        box.remove(true)
    } finally {
        rt.close()
    }
}
```

`remove(true)` stops the sandbox first. `remove(false)` of a sandbox that runs is refused
(`invalid_state`): wait until it has stopped, or try again.

Expected output:

```text
hello from a microVM
```

## Usage

```kotlin
import nanosandbox.kt.KotlinClient
import nanosandbox.kt.KotlinSandbox

// Connect to the helper socket (performs the hello handshake).
val client = KotlinClient.connect("/path/to/helper.sock")

// Capabilities advertised by the helper.
client.supports("exec") // true | false

// Create a sandbox from a spec object (build it with the Java SDK's Json).
val spec = KtJson.obj()
spec.set("image", KtJson.str("alpine:latest"))
spec.set("name", KtJson.str("demo"))
val box = client.create(spec)

// Lifecycle.
box.start()
val state = box.state() // "running"

// Buffered exec.
val result = box.exec("echo", arrayOf("hi"))
// { exit_code: 0, stdout: "hi\n", stderr: "", duration_ms: 1 }

// Streamed exec: opening `ok`, then guest frames until `exit`/`error`.
val code = box.execStream(KtJson.obj()) { ev ->
    if (ev.getStr("event") == "stdout") {
        print(ev.getStr("data"))
    }
}

// Filesystem.
box.fsWrite("/tmp/x", "hello".toByteArray(), false)
val data = box.fsRead("/tmp/x")
val text = box.fsReadToString("/etc/hostname")

// Logs (follow) and metrics (stream).
box.logsFollowWith({ line -> print(line.getStr("data")) }, 10, 0, "stdout")
box.metricsStream(100) { sample -> println(sample.get("cpu_percent").asNumber()) }

// Volumes, secrets, snapshots.
val vol = box.volumeCreate("data", "/host/volumes/data")
box.secretSet("API_KEY", "s3cr3t")
val snap = box.snapshotCreate("")

// Typed errors.
try {
    client.get("missing")
} catch (e: NanosbError) {
    e.code()       // "not_found"
    e.isNotFound() // true
}
```

Every call dials a fresh connection and re-negotiates the `hello` handshake
(stateless, mirroring the Java/Python/Go SDKs). Streaming verbs
(`exec_stream`, `attach`, `logs` with `follow`, `metrics_stream`,
`fs_write_stream`) hold one connection for the duration of the stream: an
opening `ok` ack, then frames until the terminal frame (`guest exit/error` or
`event done`).

**Attach sessions:** `sendInput` and `resize` wait for the helper's ack; console output that arrives before it is kept and given out by the next `readEvents`, in order. If the console ends while one of them waits, it fails with code `transport`, and `readEvents` still gives out the rest and then the end. Call them from one thread at a time. The kept output has no limit, and an ack that never comes blocks the call: there are no timeouts yet.

**Output size:** `exec` buffers the command's output in the helper: at most 64 MB of stdout and stderr together, past which the call fails. `exec_stream` streams it and has no limit.

## Shared volumes

A shared volume is a disk that the runtime makes and keeps after the sandbox is
gone. Sandboxes attach it by name: one at a time can write to it, and a
read-only one sees the content as of its creation. The helper must advertise
the `shared_volumes` capability.

The builders are the Java SDK's; the jar contains them:

```kotlin
import nanosandbox.SandboxBuilder
import nanosandbox.VolumeBuilder

// A 10 GiB volume (whole MiB, from 64 MiB to 1 TiB).
client.volumeCreate(VolumeBuilder.shared("home", 10L shl 30).build())

val box = client.create(SandboxBuilder("library/alpine:latest").withName("demo")
    .withVolume("home", "/home/developer") // read-only: withVolume("home", "/home/developer", true)
    .build())
box.start()

val saved = client.volumeCheckpoint("home")       // save a version; the sandbox goes on
val versions = client.volumeCheckpoints("home")   // newest first

box.stop(false)                                   // a restore needs a free volume
box.waitUntilStopped(Duration.ofSeconds(30))
client.volumeRestore("home", saved.getStr("id"))
```

Volume methods of the client; they work on the volumes of the host, without a
sandbox. They return the same `Json` values as the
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

Two runnable programs in `examples/`, compiled in their own `examples` source
set (not part of the published jar) and run by Gradle tasks:

- `examples/Quickstart.kt` (`exampleQuickstart`) — create an Alpine sandbox,
  exec, write/read a file, read the last 5 log lines, stop, remove.
- `examples/Docker.kt` (`exampleDocker`) — create a sandbox with
  `docker: {enabled: true}`, wait for `dockerd` (`docker info`, every 3 s, up
  to 180 s), run `docker run --rm --network host hello-world`, stop, remove.

The endpoint is passed with Gradle's `--args` (use an absolute path: the task
runs in `sdk/kotlin`) or `NANOSB_SOCKET`. A failing example makes the Gradle
task fail (`finished with non-zero exit value 1`).

macOS / Linux:

```sh
sdk/kotlin/gradlew -p sdk/kotlin --no-daemon -q exampleQuickstart          # managed helper
sdk/kotlin/gradlew -p sdk/kotlin --no-daemon -q exampleQuickstart --args="/path/to/helper.sock"
NANOSB_SOCKET=/path/to/helper.sock sdk/kotlin/gradlew -p sdk/kotlin --no-daemon -q exampleDocker
```

Windows (PowerShell):

```powershell
sdk\kotlin\gradlew.bat -p sdk\kotlin --no-daemon -q exampleQuickstart
sdk\kotlin\gradlew.bat -p sdk\kotlin --no-daemon -q exampleQuickstart --args="C:\path\to\helper.sock"
$env:NANOSB_SOCKET = "C:\path\to\helper.sock"; sdk\kotlin\gradlew.bat -p sdk\kotlin --no-daemon -q exampleDocker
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
created example-kotlin-4242 (running)
exec exit=0
  | hello from kotlin SDK
  | Linux x86_64
fs read: written by the kotlin SDK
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
created example-docker-kotlin-4242 (running)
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

`nanosandbox.ManagedRuntime` (from the Java SDK) locates and starts the real
`nanosb-runtime` helper so you can boot and manage microVMs without launching it
yourself:

```kotlin
val rt = nanosandbox.ManagedRuntime.start()
try {
    val client = KotlinClient.connect(rt.socket.toString())
    val spec = KtJson.obj()
    spec.set("image", KtJson.str("library/alpine:latest"))
    spec.set("name", KtJson.str("demo"))
    val box = client.create(spec)
    println(box.exec("echo", arrayOf("hello from a microVM")).getStr("stdout"))
} finally {
    rt.close()
}
```

The helper is found via `NANOSB_RUNTIME_BIN` → `$NANOSB_HOME/bin/nanosb-runtime`
→ `PATH` → the repo `target/debug/nanosb-runtime`.

If the helper is missing, `ManagedRuntime` auto-provisions it: it runs the shared
`ensure-runtime.sh` provisioner (resolved from `NANOSB_PROVISIONER`, then the
repo `scripts/sdk/ensure-runtime.sh`, then an embedded copy shipped with the
Java SDK the Kotlin facade reuses), which downloads + verifies + installs the
runtime into `$NANOSB_HOME`, pinned to the SDK's release version. Config comes
from the environment: `NANOSB_HOME`, `NANOSB_VERSION` (required to download),
`NANOSB_RUNTIME_URL`, `NANOSB_RUNTIME_SHA256`, `NANOSB_OFFLINE=1` to never
download, and `NANOSB_PROVISIONER`.

The bundle is checked against the sha256 published beside it
(`<bundle>.sha256`), or against `NANOSB_RUNTIME_SHA256` when that is set.
A mismatch installs nothing, and neither does a mirror (`NANOSB_RUNTIME_URL`)
without that file: set `NANOSB_RUNTIME_SHA256` for it.

## Windows

The facade runs on Windows 11 x64 unchanged: it reuses the Java SDK's
transport, so an endpoint path names the named pipe `\\.\pipe\nanosb-<h>`
(`docs/protocol/protocol.md` §2.1, `nanosandbox.WindowsPipe.pipeName`), dialled
with `AsynchronousFileChannel` after the server is verified to run as the
current Windows user. That check runs once per pipe per process through the
embedded `pipe-identity.ps1` (one Windows PowerShell process, started on first
use) and stays valid while a pin connection is open; a foreign or unverifiable
server fails closed with `java.nio.file.AccessDeniedException`. A missing
endpoint fails with `java.net.SocketException`, as on macOS/Linux.
`ManagedRuntime` looks for `nanosb-runtime.exe` (`NANOSB_RUNTIME_BIN` →
`%NANOSB_HOME%\bin`, default `%USERPROFILE%\.nanosandbox` → `PATH` → the repo
`target\debug`) and provisions it with `ensure-runtime.ps1` when missing. The
jar carries both scripts (`nanosandbox/pipe-identity.ps1`,
`nanosandbox/ensure-runtime.ps1`). `KotlinClient.protocolVersion()` reports
the negotiated protocol (`1.0.0` or `1.1.0`).

## Building

The canonical build is Gradle (wrapper committed):

```bash
./gradlew -p sdk/kotlin jar                # -> sdk/kotlin/build/libs/nanosandbox-sdk-kotlin-0.4.0.jar
./gradlew -p sdk/kotlin publishToMavenLocal # installs ai.nanosandbox:nanosandbox-sdk-kotlin:0.4.0
```

The jar is self-contained: the Kotlin facade, the `KtJson` Java shim, and the
Java SDK classes (`sdk/java`) in one artifact. `bash sdk/kotlin/build.sh`
remains as a no-Gradle fallback that produces `sdk/kotlin/nanosandbox-sdk-kotlin.jar`.

## Headless code agents

Run Claude, Codex, or another coding agent in the sandbox instead of Alpine:
see [Headless Code Agents](https://nanosandbox.ai/docs/sdk/agents) and the
shared example in [`../README.md`](../README.md).

## Testing

Smoke test — exercises the `KtJson` shim and the facade against an in-process
fake NDJSON helper on a temp Unix socket and against the same script served by
the `nanosb-conformance` harness (`NANOSB_CONFORMANCE_BIN`, default
`target/debug/nanosb-conformance`). On Windows, where Java cannot serve a
named pipe, the harness (`target\debug\nanosb-conformance.exe`) is required
and serves the fake helper over a pipe. With `NANOSB_HELPER_SOCKET` set it also
checks a running helper (hello, `lifecycle`, `list`; protocol `1.1.0` unless
`NANOSB_HELPER_PROTOCOL` says otherwise) and prints first- vs second-connect
latency:

```bash
./gradlew -p sdk/kotlin smokeTest
# expected: all tests passed, exit code 0
```

Conformance driver — runs all 41 scenarios in `sdk/conformance/scenarios/`
against the `nanosb-conformance` harness:

```bash
cargo build -p nanosb-conformance     # the harness
./gradlew -p sdk/kotlin conformance   # runs the driver from the repository root
```

`conformance` runs from the repository root (the driver resolves
`sdk/conformance/scenarios` and `target/debug/nanosb-conformance`); override the
harness path with `NANOSB_CONFORMANCE_BIN`. Expected output: `43 passed, 0
failed` (the 41 scenarios,
`builders.json` and `late_error.json`), exit code 0.

Live tests (opt-in: `NANOSB_E2E=1`; without it they are skipped, with it a
missing helper or image is a failure): a smoke test through `ManagedRuntime`,
the [live corpus](../conformance/README.md#the-live-corpus) and the first use
from an empty `NANOSB_HOME`. All of them, with the runtime in `NANOSB_HOME`:

```bash
python3 scripts/sdk/live.py kotlin   # needs NANOSB_RUNTIME_BIN and NANOSB_HOME (docs/ci.md)
NANOSB_E2E=1 ./gradlew -p sdk/kotlin e2e --args="corpus"   # the corpus only; also: smoke, first-use
```