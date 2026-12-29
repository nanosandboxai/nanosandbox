# nanosandbox — Ruby SDK

A **stdlib-only** Ruby protocol client for the nanosandbox helper
(`nanosb-protocol` 1.0.0 / 1.1.0). It speaks NDJSON over a Unix stream socket
(on Windows, a named pipe) using only the standard library (`socket`, `json`,
`base64`, `digest`; `fiddle` on Windows).

The client surface mirrors the Python SDK (`sdk/python/nanosandbox/client.py`)
and the driver contract in `sdk/conformance/SPEC.md`.

## Requirements

- Ruby 2.6+ on macOS or Linux (stdlib-only; tested on the system Ruby 2.6.10).
- Windows 11 x64: Ruby 3.3 (RubyInstaller; `fiddle` is part of the standard
  library). No administrator rights are needed.

## Install

```bash
gem install nanosandbox-sdk
```

## Quickstart (complete program)

Requires Ruby 2.6+; the first run downloads the runtime bundle. Save as
`demo.rb` and run `ruby demo.rb`:

```ruby
require "nanosandbox"
require "nanosandbox/runtime"

Nanosandbox::ManagedRuntime.open do |rt|
  client = Nanosandbox::SandboxClient.connect(rt.socket)
  box = client.create(
    Nanosandbox::SandboxBuilder.new("library/alpine:latest").with_name("demo").with_resources(1, 512).build
  )
  box.start

  print box.exec("echo", ["hello from a microVM"])["stdout"]

  box.remove(true)
end
```

`remove(true)` stops the sandbox first. `remove(false)` of a sandbox that runs is refused
(`invalid_state`): wait until it has stopped, or try again.

Expected output:

```text
hello from a microVM
```

## Examples

Two runnable programs live in `examples/`, run from the repository root:

- `quickstart` creates a sandbox, runs `sh -c 'echo hello from ruby SDK; uname -sm'`,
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

macOS / Linux:

```bash
ruby -I sdk/ruby/lib sdk/ruby/examples/quickstart.rb                 # managed helper
ruby -I sdk/ruby/lib sdk/ruby/examples/quickstart.rb /path/to/helper.sock
ruby -I sdk/ruby/lib sdk/ruby/examples/docker.rb /path/to/helper.sock
```

Windows (PowerShell; the endpoint is still a path, mapped to a named pipe):

```powershell
ruby -I sdk\ruby\lib sdk\ruby\examples\quickstart.rb                 # managed helper
ruby -I sdk\ruby\lib sdk\ruby\examples\quickstart.rb C:\path\to\helper.sock
ruby -I sdk\ruby\lib sdk\ruby\examples\docker.rb C:\path\to\helper.sock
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
created example-ruby-12345 (running)
exec exit=0
  | hello from ruby SDK
  | Linux x86_64
fs read: written by the ruby SDK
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
created example-docker-ruby-12345 (running)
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

```ruby
$LOAD_PATH.unshift("sdk/ruby/lib")
require "nanosandbox"
include Nanosandbox

client = SandboxClient.connect("/path/to/helper.sock")
client.supports("exec")            # => true / false

spec = SandboxBuilder.new("alpine:latest")
                     .with_name("demo")
                     .with_resources(2, 512)
                     .publish_tcp(8080, 80)
                     .build
box = client.create(spec)

box.start
box.state                          # => "running"

res = box.exec("echo", ["hi"])
res["exit_code"]                   # => 0

code = box.exec_stream({ "command" => "echo", "args" => ["hi"] }) do |ev|
  $stdout.write(ev["data"]) if ev["event"] == "stdout"
end

box.fs_write("/tmp/x", "hello")
box.fs_read("/tmp/x")              # => "hello"
box.logs_with(10, 0, "stdout")
box.metrics
box.volume_create("data", "/host/volumes/data")
box.secret_set("API_KEY", "s3cr3t")

begin
  client.get("missing")
rescue NanosbError => e
  e.code                           # => "not_found"
end
```

Every call dials a fresh connection and re-negotiates the `hello` handshake
(stateless). The client offers protocol `1.0.0`..`1.1.0` and accepts either
answer; `client.protocol_version` returns the negotiated version (a `1.1.0`
helper can advertise `docker` / `docker_bridge`). Streaming verbs (`exec_stream`, `attach`, `logs` with `follow`,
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

```ruby
require "nanosandbox"
include Nanosandbox

client = SandboxClient.connect("/path/to/helper.sock")
client.supports("shared_volumes")  # => false with an older helper

# Create: 1 GiB (whole MiB, at least 64 MiB).
client.volume_create(VolumeBuilder.shared("home", 1 << 30).build)

# Attach by name; a third argument `true` for a sandbox that only reads.
box = client.create_with(
  SandboxBuilder.new("library/alpine:latest")
                .with_name("demo")
                .mount_volume("home", "/home/developer")
)
box.start
box.fs_write("/home/developer/notes.txt", "hello")

# Save a version while the sandbox runs, and list the versions.
saved = client.volume_checkpoint("home")
client.volume_checkpoints("home").map { |v| v["id"] }  # newest first

# Going back needs a volume that no sandbox uses.
begin
  client.volume_restore("home", saved["id"])
rescue NanosbError => e
  e.code                           # => "invalid_state": still in use
end
box.remove(true)
client.volume_restore("home", saved["id"])
```

| Client method | Returns |
|---|---|
| `volume_create(spec)` | the volume; `spec` comes from `VolumeBuilder` |
| `volume_list()` | every volume of the host |
| `volume_get(volume)` | one volume |
| `volume_remove(volume)` | the `ok` answer; refused while a running sandbox uses it |
| `volume_checkpoint(volume)` | the version that was saved; a running sandbox goes on |
| `volume_checkpoints(volume)` | the saved versions, newest first |
| `volume_restore(volume, checkpoint)` | the volume, back at that version; the present content is saved first |
| `volume_copy(volume, new_name)` | the new volume |

Where the host cannot clone a file (ext4, NTFS), `volume_checkpoint` and
`volume_copy` answer `invalid_state` while a sandbox writes to the volume.

The last four work on shared volumes only. `volume_create`, `volume_list`,
`volume_get` and `volume_remove` also exist on a sandbox handle, as before.

## Managing a real sandbox (`ManagedRuntime`)

`Nanosandbox::ManagedRuntime` locates and starts the real `nanosb-runtime` helper
so you can boot and manage microVMs without launching it yourself. If the helper
is not installed, `ManagedRuntime` auto-provisions it: it runs the shared
`ensure-runtime.sh` provisioner, which downloads the per-platform runtime bundle
(nanosb-runtime + libkrunfw + gvproxy + exec-agent) from the release, verifies
it, and installs it under `$NANOSB_HOME`, pinned to the SDK's release version.
So `gem install nanosandbox-sdk` is the only step needed — the first
`ManagedRuntime.open` downloads and installs the runtime automatically.

```ruby
require "nanosandbox"
require "nanosandbox/runtime"

Nanosandbox::ManagedRuntime.open do |rt|
  client = Nanosandbox::SandboxClient.connect(rt.socket)
  box = client.create("image" => "library/alpine:latest", "name" => "demo")
  puts box.exec("echo", ["hello from a microVM"])["stdout"]
end
```

The helper is found via `NANOSB_RUNTIME_BIN` → `$NANOSB_HOME/bin/nanosb-runtime`
→ `PATH` → the repo `target/debug/nanosb-runtime`. When missing, the provisioner
is located via `NANOSB_PROVISIONER` → the repo `scripts/sdk/ensure-runtime.sh` →
an embedded copy shipped in the gem. Provisioning is configured by env:

| Variable | Description |
|---|---|
| `NANOSB_HOME` | Install root (default `~/.nanosandbox`) |
| `NANOSB_VERSION` | Runtime version to install (defaults to the SDK's own version, e.g. `0.4.0`) |
| `NANOSB_RUNTIME_URL` | Release base URL (default the GitHub release) |
| `NANOSB_RUNTIME_SHA256` | Expected sha256 of the bundle (default: the `<bundle>.sha256` published beside it) |
| `NANOSB_OFFLINE` | `1` = never download (fail if missing) |
| `NANOSB_PROVISIONER` | Explicit path to the provisioner script |

The bundle is checked against the sha256 published beside it
(`<bundle>.sha256`), or against `NANOSB_RUNTIME_SHA256` when that is set.
A mismatch installs nothing, and neither does a mirror (`NANOSB_RUNTIME_URL`)
without that file: set `NANOSB_RUNTIME_SHA256` for it.

## Windows

The SDK runs unchanged on Windows 11 x64. Endpoints are still filesystem
paths (`helper.sock`), so the same code works on every OS; only the transport
differs ([protocol §2.1](../../docs/protocol/protocol.md)):

- **Named pipe.** An endpoint path maps to `\\.\pipe\nanosb-<h>`, where `<h>`
  is the first 16 hex characters of the SHA-256 of the normalised path
  (`Nanosandbox::WinPipe.pipe_name(path)` computes it on any OS). The file at
  the path marks the endpoint as live: when it is missing, connecting raises
  `Errno::ENOENT`, just like a missing Unix socket.
- **Dial.** `Nanosandbox.dial` opens the pipe through Fiddle (`CreateFileW`
  with `FILE_FLAG_OVERLAPPED` at identification-level impersonation). All I/O
  is overlapped, so one thread can read while another writes (attach
  sessions), and `close` from another thread wakes a blocked reader. While
  every pipe instance is busy the client waits up to 5 s (then
  `Errno::ETIMEDOUT`). Blocking waits run in short slices, so `Timeout` and
  `Thread#raise` still interrupt them.
- **Server identity check.** Before the first byte is written, the client
  checks that the process serving the pipe runs as the same Windows user
  (`GetNamedPipeServerProcessId` → process token user). If that token cannot
  be read because access is denied (an elevated server of the same user), the
  pipe's owner SID must be that user. Otherwise the connection is closed and
  `Errno::EACCES` naming the pipe is raised.
- **`ManagedRuntime`.** Looks for `nanosb-runtime.exe` (`NANOSB_RUNTIME_BIN` →
  `%NANOSB_HOME%\bin` → `PATH` → the repo `target\debug`; `NANOSB_HOME`
  defaults to `%USERPROFILE%\.nanosandbox`). When the helper is missing it runs
  `ensure-runtime.ps1` (`NANOSB_PROVISIONER` → the repo
  `scripts\sdk\ensure-runtime.ps1` → the copy embedded in the gem) with
  `%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe -NoProfile
  -NonInteractive -ExecutionPolicy Bypass -File`, which downloads
  `nanosandbox-runtime-windows-amd64.zip` (same `NANOSB_VERSION` pinning and
  env knobs as on macOS/Linux). It then starts `nanosb-runtime.exe serve
  --socket <temp dir>\helper.sock`, waits for the endpoint file, and on close
  terminates the helper (`Process.kill("KILL")`) and removes the directory.

## Headless code agents

Run Claude, Codex, or another coding agent in the sandbox instead of Alpine:
see [Headless Code Agents](https://nanosandbox.ai/docs/sdk/agents) and the
shared example in [`../README.md`](../README.md).

## Testing

Unit tests (minitest, in-process fake helper — a Unix socket, or on Windows a
named pipe served in-process). `test_client.rb` also loads `test_winpipe.rb`
(pipe-name vectors, identity-check decision, pipe stream logic),
`test_runtime.rb` (runtime lookup and provisioning for both OS branches) and
`test_windows_helper.rb`, so one command runs the whole unit suite on every OS:

```bash
ruby -I sdk/ruby/lib sdk/ruby/test/test_client.rb
```

Against a running helper (any OS; skipped unless the variable is set):

```bash
NANOSB_HELPER_SOCKET=/path/to/helper.sock ruby sdk/ruby/test/test_windows_helper.rb
# expects protocol 1.1.0; NANOSB_HELPER_PROTOCOL=1.0.0 for an older helper
```

Conformance driver — runs all 41 scenarios in `sdk/conformance/scenarios/`:

```bash
ruby -I sdk/ruby/lib sdk/ruby/conformance/run.rb
# NANOSB_CONFORMANCE_BIN=/path/to/nanosb-conformance ruby -I sdk/ruby/lib sdk/ruby/conformance/run.rb
```

Expected output: `43 passed, 0 failed` (the 41 scenarios,
`builders.json` and `late_error.json`), exit code 0.

Live tests (opt-in: `NANOSB_E2E=1`; without it they are skipped, with it a
missing helper or image is a failure): a smoke test through `ManagedRuntime`,
the [live corpus](../conformance/README.md#the-live-corpus) and the first use
from an empty `NANOSB_HOME`. All of them, with the runtime in `NANOSB_HOME`:

```bash
python3 scripts/sdk/live.py ruby   # needs NANOSB_RUNTIME_BIN and NANOSB_HOME (docs/ci.md)
NANOSB_E2E=1 ruby sdk/ruby/test/test_live.rb -n test_attach   # one case
```

## Layout

```
sdk/ruby/
├── lib/nanosandbox.rb        # dial, Conn, NanosbError, builders, Sandbox, SandboxClient
├── lib/nanosandbox/winpipe.rb  # Windows named pipes (pipe name, Fiddle I/O, identity check)
├── lib/nanosandbox/runtime.rb  # ManagedRuntime (helper lookup, provisioning)
├── test/test_client.rb       # minitest + fake NDJSON helper (loads the other unit tests)
├── test/test_winpipe.rb      # pipe-name vectors, identity decision, stream logic
├── test/test_runtime.rb      # runtime lookup / provisioner commands, both OSes
├── test/test_windows_helper.rb # opt-in: NANOSB_HELPER_SOCKET handshake + list
├── test/test_e2e.rb          # opt-in: live smoke test (NANOSB_E2E=1)
├── test/test_live.rb         # opt-in: the live corpus, one test per case
├── test/test_first_use.rb    # opt-in: download, install, start from an empty home
├── test/live.rb              # support of the live tests + the steps of the live corpus
├── test/test_live_support.rb # unit tests of live.rb
├── conformance/run.rb        # conformance driver
└── README.md
```