# nanosandbox — Java SDK

A **JDK-only** Java 21 protocol client for the nanosandbox helper
(`nanosb-protocol` 1.0.0 / 1.1.0). It speaks NDJSON over a Unix stream socket
on macOS/Linux and over a named pipe on Windows, using only the JDK
(`java.net.UnixDomainSocketAddress`, `java.nio.channels.SocketChannel`,
`java.nio.channels.AsynchronousFileChannel`, `java.util.Base64`) — no
third-party runtime dependencies. JUnit 5 is used for tests only.

The client surface mirrors the Go SDK (`sdk/go/nanosandbox/`) and the driver
contract in `sdk/conformance/SPEC.md`.

## Requirements

- JDK 21+ (uses `UnixDomainSocketAddress`, `SocketChannel`, and the
  single-file source launcher).
- Maven 3.9+ for the test suite.

## Install

`ai.nanosandbox:nanosandbox-sdk` from Maven Central:

```xml
<dependency>
  <groupId>ai.nanosandbox</groupId>
  <artifactId>nanosandbox-sdk</artifactId>
  <version>0.4.0</version>
</dependency>
```

## Layout

```
sdk/java/
├── pom.xml                          # Java 21, JUnit 5 (test scope only)
├── README.md
├── src/main/java/nanosandbox/
│   ├── Json.java                    # minimal JSON value type + serializer
│   ├── JsonParser.java              # recursive-descent JSON parser
│   ├── NanosbError.java             # typed protocol error
│   ├── Connection.java              # Unix socket / named pipe + NDJSON framing + hello handshake
│   ├── WindowsPipe.java             # Windows: endpoint path -> pipe name, verified dial
│   ├── PipeChannel.java             # Windows: overlapped pipe I/O (AsynchronousFileChannel)
│   ├── PipeIdentity.java            # Windows: pinned server identity check (pipe-identity.ps1)
│   ├── SandboxClient.java           # stateless client (dial-per-call)
│   ├── SandboxBuilder.java          # fluent create-spec builder
│   ├── VolumeBuilder.java           # fluent volume-spec builder (shared volumes)
│   ├── Sandbox.java                 # lifecycle/exec/attach + verb surface
│   ├── SandboxFs.java               # fs/volumes/secrets/snapshots verbs
│   └── SandboxObs.java              # logs/metrics verbs
├── src/main/resources/nanosandbox/
│   ├── pipe-identity.ps1            # copy of scripts/sdk/pipe-identity.ps1 (Windows checker)
│   └── ensure-runtime.ps1           # copy of scripts/sdk/ensure-runtime.ps1 (Windows provisioner)
├── src/test/java/nanosandbox/
│   ├── JsonTest.java                # unit tests + fake NDJSON helper (in-process / harness)
│   ├── HandshakeTest.java           # hello negotiation (1.0.0..1.1.0)
│   ├── SharedVolumesTest.java       # host-level and shared volume requests
│   ├── WindowsPipeTest.java         # pipe-name vectors (every OS)
│   ├── PipeIdentityTest.java        # pinned identity cache + checker protocol
│   ├── ManagedRuntimeTest.java      # helper/provisioner lookup per OS + script sync
│   ├── HelperEndpointTest.java      # opt-in: NANOSB_HELPER_SOCKET against a running helper
│   ├── TestHarness.java             # fake helpers served by nanosb-conformance
│   ├── E2ETest.java                 # opt-in: live smoke test (NANOSB_E2E=1)
│   ├── LiveCorpusTest.java          # opt-in: the live corpus, one test per case
│   ├── FirstUseTest.java            # opt-in: download, install, start from an empty home
│   ├── LiveOps.java                 # the steps of the live corpus
│   ├── LiveSupport.java             # support of the live tests (Kotlin's use it too)
│   └── LiveSupportTest.java         # unit tests of LiveSupport
├── conformance/
│   └── Run.java                     # conformance driver (single-file source launch)
└── examples/
    ├── Quickstart.java              # runnable example (single-file source launch)
    └── Docker.java                  # runnable Docker-in-microVM example
```

## Quickstart (complete program)

Requires JDK 21+; the first run downloads the runtime bundle. Save as
`Demo.java` and run it with the SDK on the classpath:

```java
import nanosandbox.ManagedRuntime;
import nanosandbox.Sandbox;
import nanosandbox.SandboxBuilder;
import nanosandbox.SandboxClient;

public class Demo {
  public static void main(String[] args) throws Exception {
    try (ManagedRuntime rt = ManagedRuntime.start()) {
      SandboxClient client = SandboxClient.connect(rt.socket.toString());
      Sandbox sandbox = client.createWith(
          new SandboxBuilder("library/alpine:latest").withName("demo").withResources(1, 512));
      sandbox.start();

      System.out.print(sandbox.exec("echo", new String[]{"hello from a microVM"}).getStr("stdout"));

      sandbox.remove(true);
    }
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

```java
import nanosandbox.*;

// Connect to the helper socket (performs the hello handshake).
SandboxClient client = SandboxClient.connect("/path/to/helper.sock");

// Capabilities advertised by the helper.
client.supports("exec"); // true | false

// Create a sandbox with the fluent builder.
SandboxBuilder builder = new SandboxBuilder("alpine:latest");
builder.withName("demo").withResources(2, 512).publishTcp(8080, 80).withLabel("team", "sdk");
Sandbox box = client.createWith(builder);

// Lifecycle.
box.start();
String state = box.state(); // "running"

// Buffered exec.
Json result = box.exec("echo", new String[]{"hi"});
// { exit_code: 0, stdout: "hi\n", stderr: "", duration_ms: 1 }

// Streamed exec: opening `ok`, then guest frames until `exit`/`error`.
int code = box.execStream(Json.object(), ev -> {
    if ("stdout".equals(ev.getStr("event"))) {
        System.out.print(ev.getStr("data"));
    }
});
// code === 0

// Filesystem.
box.fsWrite("/tmp/x", "hello".getBytes(), false);
byte[] data = box.fsRead("/tmp/x");
String text = box.fsReadToString("/etc/hostname");

// Logs (buffered and follow).
List<Json> lines = box.logsWith(10, 0, "stdout");
box.logsFollowWith(line -> System.out.print(line.getStr("data")), 10, 0, "stdout");

// Metrics.
Json m = box.metrics();
box.metricsStream(100, sample -> System.out.println(sample.get("cpu_percent").asNumber()));

// Volumes, secrets, snapshots.
Json vol = box.volumeCreate("data", "/host/volumes/data");
box.secretSet("API_KEY", "s3cr3t");
Json snap = box.snapshotCreate("");

// Attach: drive console input/resize and read guest events.
Sandbox.AttachSession session = box.attachSession();
session.sendInput("ls\n");
session.resize(120, 40);
Json ev;
while (!(ev = session.readEvents()).isNull()) {
    System.out.print(ev.getStr("data"));
}
session.close();

// Typed errors.
try {
    client.get("missing");
} catch (NanosbError e) {
    e.code();       // "not_found"
    e.isNotFound(); // true
}
```

Every call dials a fresh connection and re-negotiates the `hello` handshake
(stateless, mirroring the Python and Go SDKs). Streaming verbs (`exec_stream`,
`attach`, `logs` with `follow`, `metrics_stream`, `fs_write_stream`) hold one
connection for the duration of the stream: an opening `ok` ack, then frames
until the terminal frame (`guest exit/error` or `event done`).

**Attach sessions:** `sendInput` and `resize` wait for the helper's ack; console output that arrives before it is kept and given out by the next `readEvents`, in order. If the console ends while one of them waits, it fails with code `transport`, and `readEvents` still gives out the rest and then the end. Call them from one thread at a time. The kept output has no limit, and an ack that never comes blocks the call: there are no timeouts yet.

**Output size:** `exec` buffers the command's output in the helper: at most 64 MB of stdout and stderr together, past which the call fails. `exec_stream` streams it and has no limit.

## Shared volumes

A shared volume is a disk that the runtime makes and keeps after the sandbox is
gone. Sandboxes attach it by name: one at a time can write to it, and a
read-only one sees the content as of its creation. The helper must advertise
the `shared_volumes` capability.

```java
// A 10 GiB volume (whole MiB, from 64 MiB to 1 TiB).
client.volumeCreate(VolumeBuilder.shared("home", 10L << 30).build());

Sandbox box = client.createWith(new SandboxBuilder("library/alpine:latest").withName("demo")
    .withVolume("home", "/home/developer")); // read-only: withVolume("home", "/home/developer", true)
box.start();

Json saved = client.volumeCheckpoint("home");             // save a version; the sandbox goes on
List<Json> versions = client.volumeCheckpoints("home");   // newest first

box.stop(false);                                          // a restore needs a free volume
box.waitUntilStopped(Duration.ofSeconds(30));
client.volumeRestore("home", saved.getStr("id"));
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

Two runnable programs in `examples/`, single-file source launches against the
compiled SDK (the same pattern as `conformance/Run.java`; they are not part of
the Maven sources or the jar):

- `examples/Quickstart.java` — create an Alpine sandbox, exec, write/read a
  file, read the last 5 log lines, stop, remove.
- `examples/Docker.java` — create a sandbox with `docker: {enabled: true}`,
  wait for `dockerd` (`docker info`, every 3 s, up to 180 s), run
  `docker run --rm --network host hello-world`, stop, remove.

macOS / Linux:

```sh
mvn -q -f sdk/java/pom.xml compile
java -cp sdk/java/target/classes sdk/java/examples/Quickstart.java            # managed helper
java -cp sdk/java/target/classes sdk/java/examples/Quickstart.java /path/to/helper.sock
NANOSB_SOCKET=/path/to/helper.sock java -cp sdk/java/target/classes sdk/java/examples/Docker.java
```

Windows (PowerShell):

```powershell
mvn -q -f sdk\java\pom.xml compile
java -cp sdk\java\target\classes sdk\java\examples\Quickstart.java
java -cp sdk\java\target\classes sdk\java\examples\Quickstart.java C:\path\to\helper.sock
$env:NANOSB_SOCKET = "C:\path\to\helper.sock"; java -cp sdk\java\target\classes sdk\java\examples\Docker.java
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
created example-java-4242 (running)
exec exit=0
  | hello from java SDK
  | Linux x86_64
fs read: written by the java SDK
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
created example-docker-java-4242 (running)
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
you can boot and manage microVMs without launching it yourself:

```java
try (ManagedRuntime rt = ManagedRuntime.start()) {
    SandboxClient client = SandboxClient.connect(rt.socket.toString());
    Sandbox box = client.createWith(new SandboxBuilder("library/alpine:latest").withName("demo"));
    System.out.println(box.exec("echo", new String[]{"hello from a microVM"}).getStr("stdout"));
}
```

The helper is found via `NANOSB_RUNTIME_BIN` → `$NANOSB_HOME/bin/nanosb-runtime`
→ `PATH` → the repo `target/debug/nanosb-runtime`.

If the helper is missing, `start()` auto-provisions it by running the
`ensure-runtime.sh` provisioner (resolved from `NANOSB_PROVISIONER`, then the
repo's `scripts/sdk/ensure-runtime.sh`, then an embedded copy shipped with the
SDK), which downloads + verifies + installs the runtime under `$NANOSB_HOME`,
pinned to the SDK's release version. Config env: `NANOSB_HOME`, `NANOSB_VERSION`
(required to download), `NANOSB_RUNTIME_URL`, `NANOSB_OFFLINE`,
`NANOSB_RUNTIME_SHA256`, and `NANOSB_PROVISIONER`.

The bundle is checked against the sha256 published beside it
(`<bundle>.sha256`), or against `NANOSB_RUNTIME_SHA256` when that is set.
A mismatch installs nothing, and neither does a mirror (`NANOSB_RUNTIME_URL`)
without that file: set `NANOSB_RUNTIME_SHA256` for it.

## Windows

On Windows 11 x64 the same API works unchanged: an endpoint path
(`helper.sock`, `rt.socket`, the path `nanosb-conformance` prints) names the
named pipe `\\.\pipe\nanosb-<h>` (`docs/protocol/protocol.md` §2.1;
`WindowsPipe.pipeName(path)` computes it on any OS). `Connection`:

- fails with the same `java.net.SocketException` as a missing Unix socket when
  the endpoint file does not exist;
- opens the pipe with `AsynchronousFileChannel` (overlapped I/O, so a read on
  one thread never blocks a write on another), retrying a busy pipe for up to
  5 s;
- checks, before writing any byte, that the pipe's server runs as the
  **current Windows user**. JDK 21 cannot call the Win32 functions for that,
  so the check runs in the embedded `pipe-identity.ps1` through one Windows
  PowerShell process started on first use (`powershell.exe -NoProfile
  -NonInteractive -ExecutionPolicy Bypass -File …`), **once per pipe per
  process**, kept valid by a *pin* connection that stays open (no data) until
  the helper goes away. The first connection to a helper costs the PowerShell
  start (a few hundred ms); later ones do not. A pipe served by another user,
  or a PowerShell that cannot run (missing, Constrained Language Mode), fails
  closed with `java.nio.file.AccessDeniedException` naming the pipe.

`ManagedRuntime` on Windows looks for `nanosb-runtime.exe` via
`NANOSB_RUNTIME_BIN` → `%NANOSB_HOME%\bin` (default
`%USERPROFILE%\.nanosandbox`) → `PATH` → the repo `target\debug`; when it is
missing it runs `ensure-runtime.ps1` (`NANOSB_PROVISIONER` → the repo
`scripts\sdk\ensure-runtime.ps1` → the embedded copy) with the PowerShell
command line above, which downloads `nanosandbox-runtime-windows-amd64.zip`
pinned to the SDK version. It serves on `<temp dir>\helper.sock` and
terminates the helper on `close()`. No administrator rights are needed.

Hello: the SDK offers `protocol_min` 1.0.0 / `protocol_max` 1.1.0 and accepts
either answer (`SandboxClient.protocolVersion()`); anything else is
`incompatible_version`.

## Headless code agents

Run Claude, Codex, or another coding agent in the sandbox instead of Alpine:
see [Headless Code Agents](https://nanosandbox.ai/docs/sdk/agents) and the
shared example in [`../README.md`](../README.md).

## Testing

Unit tests exercise the client against an in-process fake NDJSON helper on a
temp Unix socket, and the same scripts served by the `nanosb-conformance`
harness (`NANOSB_CONFORMANCE_BIN`, default `target/debug/nanosb-conformance`).
Java has no named-pipe server API, so on Windows the fake helpers are served
by the harness only (`target\debug\nanosb-conformance.exe`, required there):

```bash
mvn -q -f sdk/java/pom.xml test
```

Against a running helper (any OS; on Windows this exercises the pipe dial and
the identity check, and prints first- vs second-connect latency):

```bash
NANOSB_HELPER_SOCKET=/path/to/helper.sock mvn -q -f sdk/java/pom.xml test -Dtest=HelperEndpointTest
# NANOSB_HELPER_PROTOCOL=1.0.0 for the conformance harness or an older helper
```

Conformance driver — runs all 41 scenarios in `sdk/conformance/scenarios/`
against the `nanosb-conformance` harness:

```bash
mvn -q -f sdk/java/pom.xml compile
java -cp sdk/java/target/classes sdk/java/conformance/Run.java
# NANOSB_CONFORMANCE_BIN=/path/to/nanosb-conformance \
#   java -cp sdk/java/target/classes sdk/java/conformance/Run.java
```

Run from the repository root (the driver resolves `sdk/conformance/scenarios`
and `target/debug/nanosb-conformance` relative to the working directory).
Expected output: `43 passed, 0 failed` (the 41 scenarios,
`builders.json` and `late_error.json`), exit code 0.

Live tests (opt-in: `NANOSB_E2E=1`; without it they are skipped, with it a
missing helper or image is a failure): a smoke test through `ManagedRuntime`,
the [live corpus](../conformance/README.md#the-live-corpus) and the first use
from an empty `NANOSB_HOME`. All of them, with the runtime in `NANOSB_HOME`:

```bash
python3 scripts/sdk/live.py java   # needs NANOSB_RUNTIME_BIN and NANOSB_HOME (docs/ci.md)
NANOSB_E2E=1 mvn -f sdk/java/pom.xml test -Dtest=LiveCorpusTest   # the corpus only
```